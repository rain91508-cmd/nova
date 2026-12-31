//! IQCL: Issue Queue parent hub composing the 5 per-cluster IQs
//! (`IntIQCL`, `FloatIQCL`, `BranchIQCL`, `VectorIQCL`, `MemIQCL`),
//! converted from `iq_cl.py` (ADR 0033 + ADR 0034 + W4).
//!
//! Architecture:
//! - `IQCL::build(sim, name)` instantiates and registers the 5 cluster IQs
//!   with ADR-0033 global ID bases (`Int=0, Mem=24, Branch=36, Float=44,
//!   Vector=56`) and wires each cluster's `broadcast_wakeup` / `broadcast_nack`
//!   to `IQCL`'s aggregators (`wb_wakeup_agg` / `wb_nack_agg`).
//! - `up_route_completions` (`#[once]`) routes same-cycle `fu_real_complete`
//!   (from FUPool and LSQ), `fu_early_complete`, and `fu_nack` to the producing
//!   cluster.
//! - `up_fanout_wakeup` and `up_fanout_nack` (`#[once]`) fan out aggregated
//!   wakeup / NACK broadcasts to all 5 clusters' `wb_wakeup` / `wb_nack`.
//! - `up_distribute_sre_shadow` (`#[once]`) queries `rob_sre_query` and pushes
//!   the per-thread SRE shadow to all 5 clusters (`vis = bypass` automatically
//!   orders this before every cluster's `up_process`).
//! - `up_bc_contribute` (`#[once]`) aggregates committed free-entry counts from
//!   all 5 clusters and fires `bc_contribution`.
//! - Direct per-cluster dispatch / dependency wiring routes through `IQCL`'s
//!   child `CompHandle`s using `iq::pure::{cluster_for_category, cluster_base,
//!   resolve_global_id}` (exact per-cluster `rdy()`, matching `BTBv2`).

use crate::cl::int_iq::{BranchIQCL, FloatIQCL, IntIQCL, VectorIQCL};
use crate::cl::mem_iq::{MemIQCL, MEM_LANES};
use crate::cl::params::{
    CLUSTER_BASE_BRANCH, CLUSTER_BASE_FLOAT, CLUSTER_BASE_INT, CLUSTER_BASE_MEM,
    CLUSTER_BASE_VECTOR, CLUSTER_BRANCH, CLUSTER_FLOAT, CLUSTER_INT, CLUSTER_MEM, CLUSTER_VECTOR,
    IQ_SIZE_BRANCH, IQ_SIZE_FLOAT, IQ_SIZE_INT, IQ_SIZE_MEM, IQ_SIZE_VECTOR, ISSUE_WIDTH,
    ISSUE_WIDTH_BRANCH, ISSUE_WIDTH_FLOAT, ISSUE_WIDTH_INT, ISSUE_WIDTH_VECTOR, MAX_THREADS,
    MAX_WIDTH, NUM_CLUSTERS,
};
use crate::cl::types::{IQBackwardContrib, IQWakeupMsg, SreThreadShadow};
use ratchet::{bind, cl_component, cl_impl, probe, Caller, CompHandle, ClTrace, Pending, PendingBatch, ProbeState, Sim};

pub const IQ_MAX_BROADCASTS: usize = ISSUE_WIDTH * NUM_CLUSTERS;
pub const IQ_MAX_COMPLETIONS: usize = ISSUE_WIDTH * 2;
pub const IQ_TOTAL_CAP: usize = IQ_SIZE_INT + IQ_SIZE_FLOAT + IQ_SIZE_BRANCH + IQ_SIZE_VECTOR + IQ_SIZE_MEM;

pub type IntCluster<const NT: usize = MAX_THREADS> =
    IntIQCL<IQ_SIZE_INT, CLUSTER_BASE_INT, ISSUE_WIDTH_INT, false, NT>;
pub type FloatCluster<const NT: usize = MAX_THREADS> =
    IntIQCL<IQ_SIZE_FLOAT, CLUSTER_BASE_FLOAT, ISSUE_WIDTH_FLOAT, false, NT>;
pub type BranchCluster<const NT: usize = MAX_THREADS> =
    IntIQCL<IQ_SIZE_BRANCH, CLUSTER_BASE_BRANCH, ISSUE_WIDTH_BRANCH, true, NT>;
pub type VectorCluster<const NT: usize = MAX_THREADS> =
    IntIQCL<IQ_SIZE_VECTOR, CLUSTER_BASE_VECTOR, ISSUE_WIDTH_VECTOR, false, NT>;
// DEV-S5b: one issue slot per operand-read lane (3 load + 2 STA +
// vector load/store + STD data lane).
pub type MemCluster<const NT: usize = MAX_THREADS> =
    MemIQCL<IQ_SIZE_MEM, CLUSTER_BASE_MEM, MEM_LANES, NT>;

#[ratchet::cl_pure]
pub mod pure {
    use crate::cl::params::{
        CLUSTER_BASE_BRANCH, CLUSTER_BASE_FLOAT, CLUSTER_BASE_INT, CLUSTER_BASE_MEM,
        CLUSTER_BASE_VECTOR, CLUSTER_BRANCH, CLUSTER_FLOAT, CLUSTER_INT, CLUSTER_MEM,
        CLUSTER_VECTOR,
    };
    use crate::cl::types::InstCategory;

    /// Map `InstCategory` to its target IQ cluster ID (ADR 0033 §2 + ADR 0040 + IQ-STALL-1).
    pub fn cluster_for_category(cat: InstCategory) -> usize {
        match cat {
            InstCategory::Branch
            | InstCategory::JumpJal
            | InstCategory::JumpJalr
            | InstCategory::JumpCj
            | InstCategory::JumpCjr
            | InstCategory::SystemPriv => CLUSTER_BRANCH,
            InstCategory::FpuRr
            | InstCategory::FpuRi
            | InstCategory::FpuFma
            | InstCategory::FpuCompare
            | InstCategory::FpuFloatToInt
            | InstCategory::FpuIntToFloat
            | InstCategory::FpuFli => CLUSTER_FLOAT,
            InstCategory::VecAluVv | InstCategory::VecExtractToScalar => CLUSTER_VECTOR,
            InstCategory::LsuIntLoad
            | InstCategory::LsuIntStore
            | InstCategory::LsuFloatLoad
            | InstCategory::LsuFloatStore
            | InstCategory::LsuAtomic
            | InstCategory::LsuLrSc
            | InstCategory::VecLsuUnitStrideLoad
            | InstCategory::VecLsuUnitStrideStore => CLUSTER_MEM,
            // Int ALU, CSR, Fence, Vsetvl, Zcmp, PseudoOp, Unknown -> CLUSTER_INT.
            _ => CLUSTER_INT,
        }
    }

    /// ADR 0033 §1 global ID base for `cluster_id`.
    pub fn cluster_base(cluster_id: usize) -> usize {
        if cluster_id == CLUSTER_INT {
            CLUSTER_BASE_INT
        } else if cluster_id == CLUSTER_FLOAT {
            CLUSTER_BASE_FLOAT
        } else if cluster_id == CLUSTER_BRANCH {
            CLUSTER_BASE_BRANCH
        } else if cluster_id == CLUSTER_VECTOR {
            CLUSTER_BASE_VECTOR
        } else if cluster_id == CLUSTER_MEM {
            CLUSTER_BASE_MEM
        } else {
            CLUSTER_BASE_INT
        }
    }

    /// ADR 0033 §1: resolve a 0..63 global IQ ID to `(cluster_id, local_idx)`.
    pub fn resolve_global_id(global_id: usize) -> Option<(usize, usize)> {
        if global_id < CLUSTER_BASE_MEM {
            Some((CLUSTER_INT, global_id.wrapping_sub(CLUSTER_BASE_INT)))
        } else if global_id < CLUSTER_BASE_BRANCH {
            Some((CLUSTER_MEM, global_id.wrapping_sub(CLUSTER_BASE_MEM)))
        } else if global_id < CLUSTER_BASE_FLOAT {
            Some((CLUSTER_BRANCH, global_id.wrapping_sub(CLUSTER_BASE_BRANCH)))
        } else if global_id < CLUSTER_BASE_VECTOR {
            Some((CLUSTER_FLOAT, global_id.wrapping_sub(CLUSTER_BASE_FLOAT)))
        } else if global_id < 64 {
            Some((CLUSTER_VECTOR, global_id.wrapping_sub(CLUSTER_BASE_VECTOR)))
        } else {
            None
        }
    }

    use super::{
        IssueAdmitBatchReq, IssueAdmitBatchResp, IssueAdmissionLimits, IssueAdmittedLane,
        ISSUE_ADMIT_BATCH_RESP_EMPTY, MAX_SRC_REGS, MAX_WIDTH, NUM_CLUSTERS,
    };

    pub fn evaluate_admission(
        req: IssueAdmitBatchReq,
        limits: IssueAdmissionLimits,
    ) -> IssueAdmitBatchResp {
        let mut resp = ISSUE_ADMIT_BATCH_RESP_EMPTY;
        let max_in = if req.count < limits.total_width {
            req.count
        } else {
            limits.total_width
        };
        let lim = if max_in < MAX_WIDTH { max_in } else { MAX_WIDTH };

        let mut used = [0usize; NUM_CLUSTERS];
        let mut mem_started = false;

        let mut i = 0usize;
        while i < lim {
            let ln = req.lanes[i];
            if !ln.valid || ln.cluster >= NUM_CLUSTERS {
                break;
            }
            let c = ln.cluster;
            let free = req.free_slots[c].saturating_sub(used[c]);
            let cap = limits.per_cluster[c].saturating_sub(used[c]);

            // Dispatch §2: A memory batch requires at least two free slots at its start.
            if c == CLUSTER_MEM && !mem_started {
                if req.free_slots[CLUSTER_MEM] < 2 {
                    break;
                }
                mem_started = true;
            }

            let reserve_slots = if c == CLUSTER_MEM && (ln.is_scalar_store || ln.is_vector_store) {
                2usize
            } else {
                1usize
            };

            if free < reserve_slots || cap < reserve_slots {
                // Oldest blocked lane stops younger lanes!
                break;
            }

            let actual_slots = if c == CLUSTER_MEM && ln.is_vector_store && ln.vector_store_single_slot {
                resp.mem_surplus_returned = resp.mem_surplus_returned.wrapping_add(1);
                1usize
            } else {
                reserve_slots
            };

            // Refresh source readiness: latest older producer in THIS batch wins over scoreboard.
            let mut src_ready = ln.sb_src_ready;
            let mut src_prod_tag = ln.sb_src_prod_tag;
            let sc = (ln.src_count as usize).min(MAX_SRC_REGS);
            let mut s = 0usize;
            while s < sc {
                let sp = ln.src_phys[s];
                let mut older_match: Option<u16> = None;
                let mut j = 0usize;
                while j < i {
                    let prev = req.lanes[j];
                    if prev.valid && prev.has_dest && prev.dest_phys == sp {
                        older_match = Some(prev.rob_tag);
                    }
                    j = j.wrapping_add(1);
                }
                if let Some(ptag) = older_match {
                    src_ready[s] = false;
                    src_prod_tag[s] = ptag;
                }
                s = s.wrapping_add(1);
            }

            used[c] = used[c].wrapping_add(actual_slots);
            resp.lanes[i] = IssueAdmittedLane {
                valid: true,
                cluster: c,
                slots_allocated: actual_slots as u8,
                rob_tag: ln.rob_tag,
                src_ready,
                src_prod_tag,
            };
            resp.accepted_count = resp.accepted_count.wrapping_add(1);
            i = i.wrapping_add(1);
        }

        resp.cluster_writes = used;
        resp
    }
}

#[cl_component]
pub struct IQCL<const NT: usize = MAX_THREADS> {
    // Completion / NACK routing buffers (`vis = bypass` for same-cycle fanout).
    // Ports 0..2 on fu_real/fu_early allow FUPool (0) and LSQ (1) to bind independently.
    #[pending(vis = bypass)]
    pending_fu_real: [PendingBatch<(usize, usize), IQ_MAX_COMPLETIONS>; 2],
    #[pending(vis = bypass)]
    pending_fu_early: [PendingBatch<(usize, usize), ISSUE_WIDTH>; 2],
    #[pending(vis = bypass)]
    pending_fu_nack: PendingBatch<(usize, usize), IQ_MAX_COMPLETIONS>,

    // Aggregated wakeup / NACK broadcasts from the 5 child clusters (family 0..5).
    #[pending(vis = bypass)]
    pending_broadcasts: [PendingBatch<IQWakeupMsg, ISSUE_WIDTH>; NUM_CLUSTERS],
    #[pending(vis = bypass)]
    pending_nack_broadcasts: [PendingBatch<IQWakeupMsg, ISSUE_WIDTH>; NUM_CLUSTERS],

    // Internal fanout callers to the 5 clusters (indexed by CLUSTER_* 0..4).
    #[caller]
    pub fu_real_complete_fanout: [Caller<usize, ()>; NUM_CLUSTERS],
    #[caller]
    pub fu_early_complete_fanout: [Caller<usize, ()>; NUM_CLUSTERS],
    #[caller]
    pub fu_nack_fanout: [Caller<usize, ()>; NUM_CLUSTERS],
    #[caller]
    pub wb_wakeup_fanout: [Caller<IQWakeupMsg, ()>; NUM_CLUSTERS],
    #[caller]
    pub wb_nack_fanout: [Caller<IQWakeupMsg, ()>; NUM_CLUSTERS],
    #[caller]
    pub set_sre_shadow_fanout: [Caller<(usize, SreThreadShadow), ()>; NUM_CLUSTERS],
    #[caller]
    pub free_count_queries: [Caller<(), usize>; NUM_CLUSTERS],

    // External callers (wired by IEWCL or testbench).
    #[caller]
    pub rob_sre_query: Caller<(), [SreThreadShadow; NT]>,
    #[caller]
    pub bc_contribution: Caller<IQBackwardContrib<NT>, ()>,

    // Child cluster handles (construct/bind/routing only — never touched in CL bodies).
    pub int_iq: CompHandle<IntCluster<NT>>,
    pub float_iq: CompHandle<FloatCluster<NT>>,
    pub branch_iq: CompHandle<BranchCluster<NT>>,
    pub vector_iq: CompHandle<VectorCluster<NT>>,
    pub mem_iq: CompHandle<MemCluster<NT>>,
}

impl<const NT: usize> IQCL<NT> {
    /// Instantiate `IQCL` and its 5 child cluster IQs on `sim` and wire all
    /// internal fanout + wakeup/NACK aggregation links.
    pub fn build(sim: &mut Sim, name: &str) -> CompHandle<Self> {
        let int_iq = sim.add_named(&format!("{name}.int_iq"), IntCluster::<NT>::construct());
        let float_iq = sim.add_named(&format!("{name}.float_iq"), FloatCluster::<NT>::construct());
        let branch_iq = sim.add_named(
            &format!("{name}.branch_iq"),
            BranchCluster::<NT>::construct(),
        );
        let vector_iq = sim.add_named(
            &format!("{name}.vector_iq"),
            VectorCluster::<NT>::construct(),
        );
        let mem_iq = sim.add_named(&format!("{name}.mem_iq"), MemCluster::<NT>::construct());

        // Also keep aliases accessible to prove FloatIQCL/BranchIQCL/VectorIQCL compile cleanly.
        let _ = (
            core::any::type_name::<FloatIQCL<NT>>(),
            core::any::type_name::<BranchIQCL<NT>>(),
            core::any::type_name::<VectorIQCL<NT>>(),
        );

        let parent = sim.add_named(
            name,
            Self::cl_new(
                int_iq.clone(),
                float_iq.clone(),
                branch_iq.clone(),
                vector_iq.clone(),
                mem_iq.clone(),
            ),
        );

        // Wire child broadcast_wakeup / broadcast_nack -> parent family aggregators.
        {
            let mut c = int_iq.borrow_mut();
            bind(&mut c.broadcast_wakeup, &parent, Self::wb_wakeup_agg_ref(CLUSTER_INT));
            bind(&mut c.broadcast_nack, &parent, Self::wb_nack_agg_ref(CLUSTER_INT));
        }
        {
            let mut c = float_iq.borrow_mut();
            bind(&mut c.broadcast_wakeup, &parent, Self::wb_wakeup_agg_ref(CLUSTER_FLOAT));
            bind(&mut c.broadcast_nack, &parent, Self::wb_nack_agg_ref(CLUSTER_FLOAT));
        }
        {
            let mut c = branch_iq.borrow_mut();
            bind(&mut c.broadcast_wakeup, &parent, Self::wb_wakeup_agg_ref(CLUSTER_BRANCH));
            bind(&mut c.broadcast_nack, &parent, Self::wb_nack_agg_ref(CLUSTER_BRANCH));
        }
        {
            let mut c = vector_iq.borrow_mut();
            bind(&mut c.broadcast_wakeup, &parent, Self::wb_wakeup_agg_ref(CLUSTER_VECTOR));
            bind(&mut c.broadcast_nack, &parent, Self::wb_nack_agg_ref(CLUSTER_VECTOR));
        }
        {
            let mut c = mem_iq.borrow_mut();
            bind(&mut c.broadcast_wakeup, &parent, Self::wb_wakeup_agg_ref(CLUSTER_MEM));
            bind(&mut c.broadcast_nack, &parent, Self::wb_nack_agg_ref(CLUSTER_MEM));
        }

        // Wire parent fanout callers -> each child cluster's callees.
        {
            let mut p = parent.borrow_mut();
            // CLUSTER_INT = 0
            bind(
                &mut p.fu_real_complete_fanout[CLUSTER_INT],
                &int_iq,
                IntCluster::<NT>::fu_real_complete_ref(),
            );
            bind(
                &mut p.fu_early_complete_fanout[CLUSTER_INT],
                &int_iq,
                IntCluster::<NT>::fu_early_complete_ref(),
            );
            bind(
                &mut p.fu_nack_fanout[CLUSTER_INT],
                &int_iq,
                IntCluster::<NT>::fu_nack_ref(),
            );
            bind(
                &mut p.wb_wakeup_fanout[CLUSTER_INT],
                &int_iq,
                IntCluster::<NT>::wb_wakeup_ref(),
            );
            bind(
                &mut p.wb_nack_fanout[CLUSTER_INT],
                &int_iq,
                IntCluster::<NT>::wb_nack_ref(),
            );
            bind(
                &mut p.set_sre_shadow_fanout[CLUSTER_INT],
                &int_iq,
                IntCluster::<NT>::set_sre_shadow_ref(),
            );
            bind(
                &mut p.free_count_queries[CLUSTER_INT],
                &int_iq,
                IntCluster::<NT>::free_count_ref(),
            );

            // CLUSTER_FLOAT = 1
            bind(
                &mut p.fu_real_complete_fanout[CLUSTER_FLOAT],
                &float_iq,
                FloatCluster::<NT>::fu_real_complete_ref(),
            );
            bind(
                &mut p.fu_early_complete_fanout[CLUSTER_FLOAT],
                &float_iq,
                FloatCluster::<NT>::fu_early_complete_ref(),
            );
            bind(
                &mut p.fu_nack_fanout[CLUSTER_FLOAT],
                &float_iq,
                FloatCluster::<NT>::fu_nack_ref(),
            );
            bind(
                &mut p.wb_wakeup_fanout[CLUSTER_FLOAT],
                &float_iq,
                FloatCluster::<NT>::wb_wakeup_ref(),
            );
            bind(
                &mut p.wb_nack_fanout[CLUSTER_FLOAT],
                &float_iq,
                FloatCluster::<NT>::wb_nack_ref(),
            );
            bind(
                &mut p.set_sre_shadow_fanout[CLUSTER_FLOAT],
                &float_iq,
                FloatCluster::<NT>::set_sre_shadow_ref(),
            );
            bind(
                &mut p.free_count_queries[CLUSTER_FLOAT],
                &float_iq,
                FloatCluster::<NT>::free_count_ref(),
            );

            // CLUSTER_BRANCH = 2
            bind(
                &mut p.fu_real_complete_fanout[CLUSTER_BRANCH],
                &branch_iq,
                BranchCluster::<NT>::fu_real_complete_ref(),
            );
            bind(
                &mut p.fu_early_complete_fanout[CLUSTER_BRANCH],
                &branch_iq,
                BranchCluster::<NT>::fu_early_complete_ref(),
            );
            bind(
                &mut p.fu_nack_fanout[CLUSTER_BRANCH],
                &branch_iq,
                BranchCluster::<NT>::fu_nack_ref(),
            );
            bind(
                &mut p.wb_wakeup_fanout[CLUSTER_BRANCH],
                &branch_iq,
                BranchCluster::<NT>::wb_wakeup_ref(),
            );
            bind(
                &mut p.wb_nack_fanout[CLUSTER_BRANCH],
                &branch_iq,
                BranchCluster::<NT>::wb_nack_ref(),
            );
            bind(
                &mut p.set_sre_shadow_fanout[CLUSTER_BRANCH],
                &branch_iq,
                BranchCluster::<NT>::set_sre_shadow_ref(),
            );
            bind(
                &mut p.free_count_queries[CLUSTER_BRANCH],
                &branch_iq,
                BranchCluster::<NT>::free_count_ref(),
            );

            // CLUSTER_VECTOR = 3
            bind(
                &mut p.fu_real_complete_fanout[CLUSTER_VECTOR],
                &vector_iq,
                VectorCluster::<NT>::fu_real_complete_ref(),
            );
            bind(
                &mut p.fu_early_complete_fanout[CLUSTER_VECTOR],
                &vector_iq,
                VectorCluster::<NT>::fu_early_complete_ref(),
            );
            bind(
                &mut p.fu_nack_fanout[CLUSTER_VECTOR],
                &vector_iq,
                VectorCluster::<NT>::fu_nack_ref(),
            );
            bind(
                &mut p.wb_wakeup_fanout[CLUSTER_VECTOR],
                &vector_iq,
                VectorCluster::<NT>::wb_wakeup_ref(),
            );
            bind(
                &mut p.wb_nack_fanout[CLUSTER_VECTOR],
                &vector_iq,
                VectorCluster::<NT>::wb_nack_ref(),
            );
            bind(
                &mut p.set_sre_shadow_fanout[CLUSTER_VECTOR],
                &vector_iq,
                VectorCluster::<NT>::set_sre_shadow_ref(),
            );
            bind(
                &mut p.free_count_queries[CLUSTER_VECTOR],
                &vector_iq,
                VectorCluster::<NT>::free_count_ref(),
            );

            // CLUSTER_MEM = 4
            bind(
                &mut p.fu_real_complete_fanout[CLUSTER_MEM],
                &mem_iq,
                MemCluster::<NT>::fu_real_complete_ref(),
            );
            bind(
                &mut p.fu_early_complete_fanout[CLUSTER_MEM],
                &mem_iq,
                MemCluster::<NT>::fu_early_complete_ref(),
            );
            bind(
                &mut p.fu_nack_fanout[CLUSTER_MEM],
                &mem_iq,
                MemCluster::<NT>::fu_nack_ref(),
            );
            bind(
                &mut p.wb_wakeup_fanout[CLUSTER_MEM],
                &mem_iq,
                MemCluster::<NT>::wb_wakeup_ref(),
            );
            bind(
                &mut p.wb_nack_fanout[CLUSTER_MEM],
                &mem_iq,
                MemCluster::<NT>::wb_nack_ref(),
            );
            bind(
                &mut p.set_sre_shadow_fanout[CLUSTER_MEM],
                &mem_iq,
                MemCluster::<NT>::set_sre_shadow_ref(),
            );
            bind(
                &mut p.free_count_queries[CLUSTER_MEM],
                &mem_iq,
                MemCluster::<NT>::free_count_ref(),
            );
        }

        parent
    }
}

#[cl_impl]
impl<const NT: usize> IQCL<NT> {
    #[callee(family, vis = bypass)]
    pub fn fu_real_complete(&mut self, port: usize, cluster_id: usize, iq_local_id: usize) {
        if cluster_id < NUM_CLUSTERS {
            self.pending_fu_real[port].push((cluster_id, iq_local_id));
        }
    }

    #[callee(family, vis = bypass)]
    pub fn fu_early_complete(&mut self, port: usize, cluster_id: usize, iq_local_id: usize) {
        if cluster_id < NUM_CLUSTERS {
            self.pending_fu_early[port].push((cluster_id, iq_local_id));
        }
    }

    #[callee(vis = bypass)]
    pub fn fu_nack(&mut self, cluster_id: usize, iq_local_id: usize) {
        if cluster_id < NUM_CLUSTERS {
            self.pending_fu_nack.push((cluster_id, iq_local_id));
        }
    }

    #[callee(family, vis = bypass)]
    pub fn wb_wakeup_agg(&mut self, cluster: usize, msg: IQWakeupMsg) {
        self.pending_broadcasts[cluster].push(msg);
    }

    #[callee(family, vis = bypass)]
    pub fn wb_nack_agg(&mut self, cluster: usize, msg: IQWakeupMsg) {
        self.pending_nack_broadcasts[cluster].push(msg);
    }

    /// Route same-cycle completion / early-ack / NACK signals to producing clusters.
    #[once]
    pub fn up_route_completions(&mut self) {
        let mut p = 0;
        while p < 2 {
            for (cid, lid) in self.pending_fu_real[p].drain() {
                self.fu_real_complete_fanout[cid].call(lid);
            }
            for (cid, lid) in self.pending_fu_early[p].drain() {
                self.fu_early_complete_fanout[cid].call(lid);
            }
            p += 1;
        }
        for (cid, lid) in self.pending_fu_nack.drain() {
            self.fu_nack_fanout[cid].call(lid);
        }
    }

    /// Fan out aggregated wakeup broadcasts to all 5 clusters.
    #[once]
    pub fn up_fanout_wakeup(&mut self) {
        let mut src = 0;
        while src < NUM_CLUSTERS {
            for msg in self.pending_broadcasts[src].drain() {
                let mut ci = 0;
                while ci < NUM_CLUSTERS {
                    self.wb_wakeup_fanout[ci].call(msg);
                    ci += 1;
                }
            }
            src += 1;
        }
    }

    /// Fan out aggregated NACK broadcasts to all 5 clusters.
    #[once]
    pub fn up_fanout_nack(&mut self) {
        let mut src = 0;
        while src < NUM_CLUSTERS {
            for msg in self.pending_nack_broadcasts[src].drain() {
                let mut ci = 0;
                while ci < NUM_CLUSTERS {
                    self.wb_nack_fanout[ci].call(msg);
                    ci += 1;
                }
            }
            src += 1;
        }
    }

    /// ADR 0034 §2: query ROB SRE shadow and distribute to all 5 clusters.
    #[once]
    pub fn up_distribute_sre_shadow(&mut self) {
        let shadow_all = self.rob_sre_query.call(());
        let mut tid = 0;
        while tid < NT {
            let sh = shadow_all[tid];
            let mut ci = 0;
            while ci < NUM_CLUSTERS {
                self.set_sre_shadow_fanout[ci].call((tid, sh));
                ci += 1;
            }
            tid += 1;
        }
    }

    /// W4: aggregate free IQ entry count across all 5 clusters and fire `bc_contribution`.
    #[once]
    pub fn up_bc_contribute(&mut self) {
        let mut total_free = 0usize;
        let mut ci = 0;
        while ci < NUM_CLUSTERS {
            total_free = total_free.wrapping_add(self.free_count_queries[ci].call(()));
            ci += 1;
        }
        let any_used = total_free < IQ_TOTAL_CAP;
        let mut contrib = IQBackwardContrib {
            free_iq_entries: [0; NT],
            used_iq: [false; NT],
        };
        contrib.free_iq_entries[0] = total_free;
        contrib.used_iq[0] = any_used;
        self.bc_contribution.call(contrib);
    }
}

// ---- Phase 1Q: Configurable Issue Admission & Readiness Refresh (Dispatch §2) ----
// Enforces configurable cluster write limits (default 6/3/4/4/6 for
// INT/BRANCH/FP/VEC/MEM), MAX_WIDTH (8) total input records, oldest-blocked-lane
// prefix stop, atomic 2-slot scalar store reservation, vector store 2-slot
// reservation with 1-slot surplus return, same-batch producer ordering before
// scoreboard lookup, and generation-checked wakeup (stale wakeups ignored).

use crate::cl::params::{
    BRANCH_INSERT_WIDTH, FP_INSERT_WIDTH, INT_INSERT_WIDTH, MAX_SRC_REGS, MEM_INSERT_WIDTH,
    VECTOR_INSERT_WIDTH,
};
use crate::cl::types::ROB_TAG_NONE;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct IssueAdmissionLimits {
    pub total_width: usize,
    /// Indexed by `CLUSTER_INT`, `CLUSTER_FLOAT`, `CLUSTER_BRANCH`, `CLUSTER_VECTOR`, `CLUSTER_MEM`.
    pub per_cluster: [usize; NUM_CLUSTERS],
}

pub const ISSUE_ADMISSION_LIMITS_REF: IssueAdmissionLimits = IssueAdmissionLimits {
    total_width: MAX_WIDTH,
    per_cluster: [
        INT_INSERT_WIDTH,    // CLUSTER_INT = 0 -> 6
        FP_INSERT_WIDTH,     // CLUSTER_FLOAT = 1 -> 4
        BRANCH_INSERT_WIDTH, // CLUSTER_BRANCH = 2 -> 3
        VECTOR_INSERT_WIDTH, // CLUSTER_VECTOR = 3 -> 4
        MEM_INSERT_WIDTH,    // CLUSTER_MEM = 4 -> 6
    ],
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct IssueAdmitLaneReq {
    pub valid: bool,
    pub cluster: usize,
    pub is_scalar_store: bool,
    pub is_vector_store: bool,
    /// True if vector store uses a single mem IQ slot (returns 1 surplus slot).
    pub vector_store_single_slot: bool,
    pub rob_tag: u16,
    pub dest_phys: u16,
    pub has_dest: bool,
    pub src_count: u8,
    pub src_phys: [u16; MAX_SRC_REGS],
    /// Scoreboard-reported readiness & producer ROB tag before same-batch refresh.
    pub sb_src_ready: [bool; MAX_SRC_REGS],
    pub sb_src_prod_tag: [u16; MAX_SRC_REGS],
}

pub const ISSUE_ADMIT_LANE_EMPTY: IssueAdmitLaneReq = IssueAdmitLaneReq {
    valid: false,
    cluster: CLUSTER_INT,
    is_scalar_store: false,
    is_vector_store: false,
    vector_store_single_slot: false,
    rob_tag: ROB_TAG_NONE,
    dest_phys: 0,
    has_dest: false,
    src_count: 0,
    src_phys: [0; MAX_SRC_REGS],
    sb_src_ready: [true; MAX_SRC_REGS],
    sb_src_prod_tag: [ROB_TAG_NONE; MAX_SRC_REGS],
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct IssueAdmitBatchReq {
    pub count: usize,
    pub lanes: [IssueAdmitLaneReq; MAX_WIDTH],
    pub free_slots: [usize; NUM_CLUSTERS],
}

impl Default for IssueAdmitBatchReq {
    fn default() -> Self {
        Self {
            count: 0,
            lanes: [ISSUE_ADMIT_LANE_EMPTY; MAX_WIDTH],
            free_slots: [24, 12, 8, 8, 12],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct IssueAdmittedLane {
    pub valid: bool,
    pub cluster: usize,
    pub slots_allocated: u8,
    pub rob_tag: u16,
    pub src_ready: [bool; MAX_SRC_REGS],
    pub src_prod_tag: [u16; MAX_SRC_REGS],
}

pub const ISSUE_ADMITTED_LANE_EMPTY: IssueAdmittedLane = IssueAdmittedLane {
    valid: false,
    cluster: CLUSTER_INT,
    slots_allocated: 0,
    rob_tag: ROB_TAG_NONE,
    src_ready: [true; MAX_SRC_REGS],
    src_prod_tag: [ROB_TAG_NONE; MAX_SRC_REGS],
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct IssueAdmitBatchResp {
    pub accepted_count: usize,
    pub cluster_writes: [usize; NUM_CLUSTERS],
    pub mem_surplus_returned: usize,
    pub lanes: [IssueAdmittedLane; MAX_WIDTH],
}

pub const ISSUE_ADMIT_BATCH_RESP_EMPTY: IssueAdmitBatchResp = IssueAdmitBatchResp {
    accepted_count: 0,
    cluster_writes: [0; NUM_CLUSTERS],
    mem_surplus_returned: 0,
    lanes: [ISSUE_ADMITTED_LANE_EMPTY; MAX_WIDTH],
};

/// Generation-checked wakeup event (Dispatch §2.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct GenWakeupEvent {
    pub valid: bool,
    pub dest_phys: u16,
    pub producer_rob_tag: u16,
}


/// Phase 1Q standalone issue admission & generation-checked wakeup tracker (`IssueAdmissionCL`).
#[cl_component]
pub struct IssueAdmissionCL<const TRACKED: usize = 32> {
    pub limits: IssueAdmissionLimits,

    /// Tracked waiting entries to verify generation-checked wakeup rejection.
    #[state(default = [ISSUE_ADMITTED_LANE_EMPTY; TRACKED])]
    pub tracked: [IssueAdmittedLane; TRACKED],
    #[state(default = 0)]
    pub tracked_count: usize,

    #[probe(state, layer = "perf", default = 0)]
    pub perf_admitted_total: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_wakeups_applied: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_stale_wakeups_ignored: ProbeState<u64>,

    #[pending(vis = bypass)]
    pending_batch: Pending<IssueAdmitBatchResp>,
    #[pending(vis = bypass)]
    pending_wakeup: PendingBatch<GenWakeupEvent, 4>,
    #[pending(vis = bypass)]
    pending_cancel_tag: PendingBatch<u16, 4>,
}

impl<const TRACKED: usize> IssueAdmissionCL<TRACKED> {
    pub fn construct(limits: IssueAdmissionLimits) -> Self {
        assert!(limits.total_width >= 1 && limits.total_width <= MAX_WIDTH);
        assert!(limits.per_cluster[CLUSTER_MEM] >= 2);
        Self::cl_new(limits)
    }
}

#[cl_impl]
impl<const TRACKED: usize> IssueAdmissionCL<TRACKED> {
    /// Admit oldest-first prefix under configured limits & return per-lane readiness.
    #[callee(vis = bypass)]
    pub fn admit_batch(&mut self, req: IssueAdmitBatchReq) -> IssueAdmitBatchResp {
        let resp = pure::evaluate_admission(req, self.limits);
        if resp.accepted_count > 0 {
            self.pending_batch.set(resp);
        }
        resp
    }

    #[callee(vis = bypass)]
    pub fn send_wakeup(&mut self, ev: GenWakeupEvent) {
        if ev.valid {
            self.pending_wakeup.push(ev);
        }
    }

    #[callee(vis = bypass)]
    pub fn cancel_producer_tag(&mut self, rob_tag: u16) {
        self.pending_cancel_tag.push(rob_tag);
    }

    #[commit]
    pub fn apply(&mut self) {
        // 1. Invalidate cancelled producer entries.
        for ctag in self.pending_cancel_tag.drain() {
            let mut i = 0usize;
            while i < self.tracked_count {
                if self.tracked[i].valid && self.tracked[i].rob_tag == ctag {
                    self.tracked[i].valid = false;
                }
                i = i.wrapping_add(1);
            }
        }

        // 2. Append newly admitted entries.
        if let Some(batch) = self.pending_batch.try_consume() {
            let mut i = 0usize;
            while i < batch.accepted_count {
                if self.tracked_count < TRACKED {
                    self.tracked[self.tracked_count] = batch.lanes[i];
                    self.tracked_count = self.tracked_count.wrapping_add(1);
                }
                i = i.wrapping_add(1);
            }
            probe!(self.perf_admitted_total += batch.accepted_count as u64);
        }

        // 3. Apply generation-checked wakeups (only exact `producer_rob_tag` matches wake a source!).
        for ev in self.pending_wakeup.drain() {
            let mut matched_any = false;
            let mut i = 0usize;
            while i < self.tracked_count {
                if self.tracked[i].valid {
                    let mut s = 0usize;
                    while s < MAX_SRC_REGS {
                        if !self.tracked[i].src_ready[s]
                            && self.tracked[i].src_prod_tag[s] == ev.producer_rob_tag
                        {
                            self.tracked[i].src_ready[s] = true;
                            matched_any = true;
                        }
                        s = s.wrapping_add(1);
                    }
                }
                i = i.wrapping_add(1);
            }
            if matched_any {
                probe!(self.perf_wakeups_applied += 1);
            } else {
                probe!(self.perf_stale_wakeups_ignored += 1);
            }
        }
    }
}
