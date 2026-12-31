//! IEW: Issue / Execute / Writeback execution subsystem (`DispatchCL` + `IQCL`
//! + 5 cluster IQs + 5 `ReadOperand` clusters + `FUPoolCL` + `WriteBack` +
//! `LSQParentCL` + `LQCoreCL` + `SQStoreCL` + `StoreSet` + `PhysRegFile` +
//! `Scoreboard` + `CSRFile` + `IEWBridgeCL` + `IEWAdapterCL`), converted from
//! `iew_cl.py` (`IEW_Block_Spec.md`, ADR-0010 / ADR-0011 / ADR-0033 / ADR-0057).
//!
//! Architecture & invariants:
//! - `IEWBridgeCL<NT>`:
//!   * Fans out `IEWSquashReq` to `DispatchCL`, all 5 `ReadOperand` clusters,
//!     `FUPoolCL`, `WriteBack` (`ic_squash` + `ic_rob_squash_hold`), and
//!     `LSQParentCL`.
//!   * Holds ADR-0057 §4 per-source branch-squash slot (`state_slot_branch`),
//!     exposes `wb_report_query` / `wb_mispredict_handler` / `wb_resolve_handler`
//!     to `WriteBack`, and emits `IEWToCommitReq<NT>` to `CommitCL`.
//!   * Aggregates `DispatchBackwardContrib<NT>` + `IQBackwardContrib<NT>` into
//!     `IEWBackwardContrib<NT>`.
//! - `IEWAdapterCL`:
//!   * Strict Ratchet §3 unique-call-site fan-in / protocol adapter for
//!     `DispatchCL::iq_set_dependency`, `FUPoolCL::fu_early_complete`,
//!     `ReadOperandMemCL::execute_store_data`, `LQCoreCL`/`SQStoreCL`
//!     `lsq_execute_resp` & `sb_set_reg`, `RO[0..5]`/`LQ`/`SQ` `fu_real_complete`,
//!     and `SQStoreCL::clear_lfst`.
//! - `IEW::build(...)`: constructs and wires all 19 execution blocks into a `Sim`.

use crate::cl::csr_file::CSRFile;
use crate::cl::dispatch::DispatchCL;
use crate::cl::fu_pool::FUPoolCL;
use crate::cl::tlbi_controller::TidSinkCL;
use crate::cl::iq::{self, BranchCluster, FloatCluster, IntCluster, MemCluster, VectorCluster, IQCL};
use crate::cl::lsq_v2::config::{
    PARITY_MERGE_BUFFER_SIZE, PARITY_ORB_SIZE, PARITY_PSQ_SIZE, PARITY_VLQ_SIZE, PARITY_VSQ_SIZE,
};
use crate::cl::lsq_v2::core_adapter::{LsqV2Core, LsqV2CoreBridgeCL, CORE_LQ_SZ, CORE_SQ_SZ};
use crate::cl::lsq_v2::merge_buffer::MergeBufferCL;
use crate::cl::lsq_v2::psq::PhysicalStoreQueueCL;
use crate::cl::params::{
    CLUSTER_BRANCH, CLUSTER_FLOAT, CLUSTER_INT, CLUSTER_MEM, CLUSTER_VECTOR, MAX_DEST_REGS,
    ISSUE_WIDTH_BRANCH, MAX_THREADS, MAX_WIDTH, NUM_CLUSTERS, NUM_PHYS_FFLAGS_REGS, NUM_PHYS_INT_REGS,
    WRITE_PORTS_FFLAGS,
};
use crate::cl::phys_reg_file::PhysRegFile;
use crate::cl::read_operand::{
    ReadOperandBranchCL, ReadOperandFloatCL, ReadOperandIntCL, ReadOperandMemCL,
    ReadOperandVectorCL,
};
use crate::cl::scoreboard::Scoreboard;

use crate::cl::types::{
    DispatchBackwardContrib, DispatchSquashReq, FUEarlyCompleteMsg, FUPoolSquashReq,
    IEWBackwardContrib, IEWCommitBranchSquash, IEWCommitLsqSquash, IEWSquashReq, IEWToCommitReq,
    IQBackwardContrib, IQDepReq, LSQExecVecLoadReq, LSQExecVecStoreReq, LSQExecuteRespBundle,
    LsqBackwardContrib,
    LSQSquashReq, ROSquashReq,
    SQSetStoreDataReq, WBMispredictEvent, WBReportQuery, WBResolveEvent, IEW_CMT_BRANCH_SQ_EMPTY,
    IEW_CMT_LSQ_SQ_EMPTY, LSQ_EXEC_RESP_EMPTY,
};
use crate::cl::write_back::{WbSquashReq, WriteBack};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, Pending, PendingBatch, Sim, ProbeVal};

#[ratchet::cl_pure]
pub mod pure {
    use crate::cl::params::ISSUE_WIDTH_BRANCH;
    use crate::cl::types::{
        DispatchBackwardContrib, IEWBackwardContrib, IEWToCommitReq, IQBackwardContrib,
        LsqBackwardContrib,
        IEW_CMT_BRANCH_SQ_EMPTY, IEW_CMT_LSQ_SQ_EMPTY,
    };

    pub fn empty_iew_to_commit<const NT: usize>() -> IEWToCommitReq<NT> {
        IEWToCommitReq {
            branch_resolves: [None; ISSUE_WIDTH_BRANCH],
            ic_squash_branch: [IEW_CMT_BRANCH_SQ_EMPTY; NT],
            ic_squash_lsq: [IEW_CMT_LSQ_SQ_EMPTY; NT],
        }
    }

    pub fn empty_bc<const NT: usize>() -> IEWBackwardContrib<NT> {
        IEWBackwardContrib {
            dispatch: DispatchBackwardContrib {
                iew_block: [false; NT],
                iew_unblock: [false; NT],
                free_disp_entries: [16; NT],
            },
            iq: IQBackwardContrib {
                used_iq: [false; NT],
                free_iq_entries: [0; NT],
            },
            lsq: LsqBackwardContrib {
                free_lq_entries: [32; NT],
                free_sq_entries: [32; NT],
                iew_has_stores_to_wb: [false; NT],
            },
        }
    }
}

#[cl_component]
pub struct IEWBridgeCL<const NT: usize = MAX_THREADS> {
    // ADR-0057 §4 per-source branch/LSQ squash slots.
    #[state(default = [IEW_CMT_BRANCH_SQ_EMPTY; NT])]
    pub state_slot_branch: [IEWCommitBranchSquash; NT],
    #[state(default = [IEW_CMT_LSQ_SQ_EMPTY; NT])]
    pub state_slot_lsq: [IEWCommitLsqSquash; NT],

    // Registered backward-control aggregation (no vis = bypass -> zero §5 cycles).
    #[state(default = false)]
    state_disp_bc_valid: bool,
    #[state(default = DispatchBackwardContrib { iew_block: [false; NT], iew_unblock: [false; NT], free_disp_entries: [16; NT] })]
    state_disp_bc: DispatchBackwardContrib<NT>,
    #[state(default = false)]
    state_iq_bc_valid: bool,
    #[state(default = IQBackwardContrib { used_iq: [false; NT], free_iq_entries: [0; NT] })]
    state_iq_bc: IQBackwardContrib<NT>,
    #[state(default = false)]
    state_lsq_bc_valid: bool,
    #[state(default = LsqBackwardContrib { free_lq_entries: [32; NT], free_sq_entries: [32; NT], iew_has_stores_to_wb: [false; NT] })]
    state_lsq_bc: LsqBackwardContrib<NT>,

    // Layer-1 pending inputs.
    #[pending(vis = bypass)]
    pending_squash: Pending<IEWSquashReq>,
    #[pending]
    pending_mispredict: PendingBatch<WBMispredictEvent, 4>,
    #[pending]
    pending_lsq_viol: PendingBatch<IEWCommitLsqSquash, 4>,
    #[pending]
    pending_resolve: PendingBatch<WBResolveEvent, { ISSUE_WIDTH_BRANCH }>,
    #[state(default = [None; ISSUE_WIDTH_BRANCH])]
    state_branch_resolves: [Option<WBResolveEvent>; ISSUE_WIDTH_BRANCH],
    #[pending]
    pending_disp_bc: Pending<DispatchBackwardContrib<NT>>,
    #[pending]
    pending_iq_bc: Pending<IQBackwardContrib<NT>>,
    #[pending]
    pending_lsq_bc: Pending<LsqBackwardContrib<NT>>,

    // Squash fanout callers.
    #[caller]
    pub sq_dispatch: Caller<DispatchSquashReq, ()>,
    #[caller]
    pub sq_ro: [Caller<ROSquashReq, ()>; NUM_CLUSTERS],
    #[caller]
    pub sq_fu_pool: Caller<FUPoolSquashReq, ()>,
    #[caller]
    pub sq_wb: Caller<WbSquashReq, ()>,
    #[caller]
    pub sq_wb_hold: Caller<(usize, bool), ()>,
    #[caller]
    pub sq_lsq: Caller<LSQSquashReq, ()>,

    // Outbound to Commit / O3Control.
    #[caller]
    pub iew_to_commit: Caller<IEWToCommitReq<NT>, ()>,
    #[caller]
    pub bc_out: Caller<IEWBackwardContrib<NT>, ()>,
}

impl<const NT: usize> IEWBridgeCL<NT> {
    pub fn construct() -> Self {
        assert!(NT >= 1);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const NT: usize> IEWBridgeCL<NT> {
    #[callee(rdy = !self.pending_squash.valid(), vis = bypass)]
    pub fn ic_squash(&mut self, req: IEWSquashReq) {
        self.pending_squash.set(req);
    }

    #[callee]
    pub fn wb_report_query(&self, q: WBReportQuery) -> bool {
        if q.tid >= NT {
            return false;
        }
        if q.need_corrective && self.state_slot_branch[q.tid].valid {
            return false;
        }
        true
    }

    #[callee]
    pub fn wb_mispredict_handler(&mut self, ev: WBMispredictEvent) {
        self.pending_mispredict.push(ev);
    }

    #[callee]
    pub fn lsq_violation_handler(&mut self, ev: IEWCommitLsqSquash) {
        self.pending_lsq_viol.push(ev);
    }

    #[callee]
    pub fn wb_resolve_handler(&mut self, ev: WBResolveEvent) {
        self.pending_resolve.push(ev);
    }

    #[callee]
    pub fn dispatch_bc_in(&mut self, bc: DispatchBackwardContrib<NT>) {
        self.pending_disp_bc.set(bc);
    }

    #[callee]
    pub fn iq_bc_in(&mut self, bc: IQBackwardContrib<NT>) {
        self.pending_iq_bc.set(bc);
    }

    #[callee]
    pub fn lsq_bc_in(&mut self, bc: LsqBackwardContrib<NT>) {
        self.pending_lsq_bc.set(bc);
    }

    #[once]
    pub fn up_tick(&mut self) {
        // 1. Squash fanout.
        if let Some(sq) = self.pending_squash.try_consume() {
            if self.sq_wb_hold.rdy() {
                self.sq_wb_hold.call((sq.tid, sq.rob_squashing));
            }
            if sq.squash {
                if self.sq_dispatch.rdy() {
                    self.sq_dispatch.call(DispatchSquashReq {
                        tid: sq.tid,
                        seqnum: sq.seqnum,
                        boundary_pos: sq.boundary_pos,
                    });
                }
                let ro_sq = ROSquashReq {
                    tid: sq.tid,
                    boundary_pos: sq.boundary_pos,
                };
                let mut c = 0;
                while c < NUM_CLUSTERS {
                    if self.sq_ro[c].rdy() {
                        self.sq_ro[c].call(ro_sq);
                    }
                    c += 1;
                }
                let max_sn_pos_i64 = if sq.tail_pos >= 0 {
                    Some(sq.tail_pos)
                } else {
                    None
                };
                let max_sn_pos_u64 = if sq.tail_pos >= 0 {
                    Some(sq.tail_pos as u64)
                } else {
                    Some(0)
                };
                if self.sq_fu_pool.rdy() {
                    self.sq_fu_pool.call(FUPoolSquashReq {
                        tid: sq.tid,
                        seqnum: sq.seqnum,
                        boundary_pos: sq.boundary_pos,
                        max_sn_pos: max_sn_pos_i64,
                    });
                }
                if self.sq_wb.rdy() {
                    self.sq_wb.call(WbSquashReq {
                        tid: sq.tid,
                        seqnum: sq.seqnum,
                        max_seqnum: ProbeVal::new(!0u64),
                        boundary_pos: if sq.boundary_pos >= 0 {
                            Some(sq.boundary_pos as u64)
                        } else {
                            Some(0)
                        },
                        max_sn_pos: max_sn_pos_u64,
                    });
                }
                if self.sq_lsq.rdy() {
                    self.sq_lsq.call(LSQSquashReq {
                        tid: sq.tid,
                        boundary_alloc_no: sq.boundary_pos,
                    });
                }
            }
        }

        // 2. Emit IEWToCommitReq whenever any per-source squash slot is valid.
        let mut any_slot = false;
        let mut t = 0;
        while t < NT {
            if self.state_slot_branch[t].valid || self.state_slot_lsq[t].valid {
                any_slot = true;
            }
            t += 1;
        }
        if (any_slot || self.state_branch_resolves[0].is_some()) && self.iew_to_commit.rdy() {
            let mut req = pure::empty_iew_to_commit::<NT>();
            req.branch_resolves = self.state_branch_resolves;
            req.ic_squash_branch = self.state_slot_branch;
            req.ic_squash_lsq = self.state_slot_lsq;
            self.iew_to_commit.call(req);
        }

        // 3. Forward aggregated backward control contribution.
        if (self.state_disp_bc_valid || self.state_iq_bc_valid || self.state_lsq_bc_valid)
            && self.bc_out.rdy()
        {
            let mut bc = pure::empty_bc::<NT>();
            if self.state_disp_bc_valid {
                bc.dispatch = self.state_disp_bc;
            }
            if self.state_iq_bc_valid {
                bc.iq = self.state_iq_bc;
            }
            if self.state_lsq_bc_valid {
                bc.lsq = self.state_lsq_bc;
            }
            self.bc_out.call(bc);
        }
    }

    #[commit]
    pub fn commit(&mut self) {
        let mut t = 0;
        while t < NT {
            self.state_slot_branch[t] = IEW_CMT_BRANCH_SQ_EMPTY;
            self.state_slot_lsq[t] = IEW_CMT_LSQ_SQ_EMPTY;
            t += 1;
        }
        for ev in self.pending_lsq_viol.drain() {
            if ev.valid && ev.tid < NT {
                let cur = self.state_slot_lsq[ev.tid];
                if !cur.valid
                    || crate::cl::types::pure::rob_tag_older(
                        ev.rob_gen,
                        ev.rob_idx,
                        cur.rob_gen,
                        cur.rob_idx,
                        crate::cl::params::ROB_PARTITION_SIZE,
                    )
                {
                    self.state_slot_lsq[ev.tid] = ev;
                }
            }
        }
        for ev in self.pending_mispredict.drain() {
            if ev.tid < NT {
                let cur = self.state_slot_branch[ev.tid];
                if !cur.valid
                    || crate::cl::types::pure::rob_tag_older(
                        ev.rob_gen,
                        ev.rob_idx,
                        cur.rob_gen,
                        cur.rob_idx,
                        crate::cl::params::ROB_PARTITION_SIZE,
                    )
                {
                    self.state_slot_branch[ev.tid] = IEWCommitBranchSquash {
                        valid: true,
                        seqnum: ev.seqnum,
                        tid: ev.tid,
                        next_pc: ev.actual_target,
                        branch_taken: ev.branch_taken,
                        rob_idx: ev.rob_idx,
                        rob_gen: ev.rob_gen,
                        sre_id: match ev.sre_id {
                            Some(s) => s as i8,
                            None => -1,
                        },
                    };
                }
            }
        }
        self.state_branch_resolves = [None; ISSUE_WIDTH_BRANCH];
        let mut slot = 0;
        for resolve in self.pending_resolve.drain() {
            self.state_branch_resolves[slot] = Some(resolve);
            slot += 1;
        }

        self.state_disp_bc_valid = false;
        if let Some(d) = self.pending_disp_bc.try_consume() {
            self.state_disp_bc_valid = true;
            self.state_disp_bc = d;
        }
        self.state_iq_bc_valid = false;
        if let Some(q) = self.pending_iq_bc.try_consume() {
            self.state_iq_bc_valid = true;
            self.state_iq_bc = q;
        }
        self.state_lsq_bc_valid = false;
        if let Some(q) = self.pending_lsq_bc.try_consume() {
            self.state_lsq_bc_valid = true;
            self.state_lsq_bc = q;
        }
    }
}

/// Acyclic Ratchet §3 fan-in & protocol adapter inside IEW.
/// Family ports give every producer (`RO[0..5]`, `LQ`, `SQ`, `FUPool`,
/// `Dispatch`) a strictly unique call site. Feedback/completion paths are
/// registered across `#[commit]` -> `#[state]` to guarantee zero §5 cycles.
#[cl_component]
pub struct IEWAdapterCL {
    // Registered completion / forwarding queues (written in #[commit], drained in #[once]).
    #[state(default = [(0, 0); 16])]
    state_fu_early: [(usize, usize); 16],
    #[state(default = 0)]
    state_fu_early_len: usize,
    #[state(default = [(0, 0); 32])]
    state_real_comp: [(usize, usize); 32],
    #[state(default = 0)]
    state_real_comp_len: usize,
    #[state(default = [(0, 0); 4])]
    state_std_data: [(usize, u64); 4],
    #[state(default = 0)]
    state_std_data_len: usize,
    #[state(default = [LSQ_EXEC_RESP_EMPTY; 16])]
    state_lsq_resp: [LSQExecuteRespBundle<MAX_DEST_REGS>; 16],
    #[state(default = 0)]
    state_lsq_resp_len: usize,
    #[state(default = [0; 16])]
    state_sb_lsq: [usize; 16],
    #[state(default = 0)]
    state_sb_lsq_len: usize,


    // Purely forward Dispatch -> IQ dep path (acyclic, vis = bypass).
    #[pending(vis = bypass)]
    pending_iq_dep: PendingBatch<IQDepReq, 48>,

    // Registered incoming batches (NO vis = bypass -> breaks all §5 cycles).
    #[pending]
    pending_fu_early: [PendingBatch<FUEarlyCompleteMsg, 8>; 2],
    #[pending]
    pending_std_data: PendingBatch<(usize, u64, usize), 4>,
    #[pending]
    pending_lsq_resp: [PendingBatch<LSQExecuteRespBundle<MAX_DEST_REGS>, 16>; 2],
    #[pending]
    pending_real_comp: [PendingBatch<(usize, usize), 16>; 7],
    #[pending]
    pending_sb_lsq: [PendingBatch<usize, 16>; 2],
    #[pending]
    next_drained: Pending<[usize; 5]>,


    #[caller]
    pub iq_add_consumer: [Caller<(usize, usize), ()>; NUM_CLUSTERS],
    #[caller]
    pub iq_inc_src_count: [Caller<(usize, usize, u16), ()>; NUM_CLUSTERS],
    #[caller]
    pub iq_fu_early: Caller<(usize, usize), ()>,
    #[caller]
    pub iq_fu_real: Caller<(usize, usize), ()>,
    #[caller]
    pub lsq_exec_store_data: Caller<SQSetStoreDataReq, ()>,
    #[caller]
    pub wb_lsq_resp: Caller<LSQExecuteRespBundle<MAX_DEST_REGS>, ()>,
    #[caller]
    pub sb_set_lsq: Caller<usize, ()>,

}

impl IEWAdapterCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl IEWAdapterCL {
    #[callee(vis = bypass)]
    pub fn iq_set_dependency(&mut self, req: IQDepReq) {
        self.pending_iq_dep.push(req);
    }

    /// Family 0 = FUPoolCL, 1 = LQCoreCL.
    #[callee(family)]
    pub fn fu_early_complete(&mut self, port: usize, msg: FUEarlyCompleteMsg) {
        if port < 2 {
            self.pending_fu_early[port].push(msg);
        }
    }

    #[callee]
    pub fn vec_load_sink(&mut self, _req: LSQExecVecLoadReq) {}

    #[callee]
    pub fn vec_store_sink(&mut self, _req: LSQExecVecStoreReq) {}

    #[callee]
    pub fn store_complete_notify_sink(&mut self, _seq: u64) {}

    /// DEV-S5c STD lane ready: queue room for the held STD
    /// valid (pending batch + registered queue below capacity).
    #[callee(rdy = self.pending_std_data.len() + self.state_std_data_len < 4)]
    pub fn ro_execute_store_data(&mut self, msg: (usize, u64, usize)) {
        self.pending_std_data.push(msg);
    }

    /// Family 0 = LQCoreCL, 1 = SQStoreCL.
    #[callee(family)]
    pub fn lsq_execute_resp_in(&mut self, port: usize, resp: LSQExecuteRespBundle<MAX_DEST_REGS>) {
        if port < 2 {
            self.pending_lsq_resp[port].push(resp);
        }
    }

    /// Family 0..4 = ReadOperand[0..5] direct-complete, 5 = LQCoreCL, 6 = SQStoreCL.
    #[callee(family)]
    pub fn real_complete_in(&mut self, port: usize, msg: (usize, usize)) {
        if port < 7 {
            self.pending_real_comp[port].push(msg);
        }
    }

    /// Family 0 = LQCoreCL, 1 = SQStoreCL.
    #[callee(family)]
    pub fn sb_set_lsq_in(&mut self, port: usize, flat_index: usize) {
        if port < 2 {
            self.pending_sb_lsq[port].push(flat_index);
        }
    }



    #[once]
    pub fn up_route(&mut self) {
        for dep in self.pending_iq_dep.drain() {
            if let Some((pcid, plocal)) = iq::pure::resolve_global_id(dep.producer_gid) {
                if pcid < NUM_CLUSTERS && self.iq_add_consumer[pcid].rdy() {
                    self.iq_add_consumer[pcid].call((plocal, dep.consumer_gid));
                }
            }
            if let Some((ccid, clocal)) = iq::pure::resolve_global_id(dep.consumer_gid) {
                if ccid < NUM_CLUSTERS && self.iq_inc_src_count[ccid].rdy() {
                    self.iq_inc_src_count[ccid].call((clocal, dep.producer_gid, dep.producer_tag));
                }
            }
        }
        let mut i = 0;
        while i < self.state_fu_early_len && self.iq_fu_early.rdy() {
            self.iq_fu_early.call(self.state_fu_early[i]);
            i += 1;
        }
        let mut j = 0;
        while j < self.state_real_comp_len && self.iq_fu_real.rdy() {
            self.iq_fu_real.call(self.state_real_comp[j]);
            j += 1;
        }
        let mut k = 0;
        while k < self.state_std_data_len && self.lsq_exec_store_data.rdy() {
            let (idx, data) = self.state_std_data[k];
            self.lsq_exec_store_data.call(SQSetStoreDataReq { idx, data });
            k += 1;
        }
        let mut m = 0;
        while m < self.state_lsq_resp_len && self.wb_lsq_resp.rdy() {
            self.wb_lsq_resp.call(self.state_lsq_resp[m]);
            m += 1;
        }
        let mut s = 0;
        while s < self.state_sb_lsq_len && self.sb_set_lsq.rdy() {
            self.sb_set_lsq.call(self.state_sb_lsq[s]);
            s += 1;
        }
        self.next_drained.set([i, j, k, m, s]);
    }

    #[commit]
    pub fn commit(&mut self) {
        let drained = match self.next_drained.try_consume() {
            Some(d) => d,
            None => [0; 5],
        };

        // Preserve any undrained entries under downstream backpressure (FIFO shift).
        let rem0 = self.state_fu_early_len.saturating_sub(drained[0]);
        let mut r = 0;
        while r < rem0 {
            self.state_fu_early[r] = self.state_fu_early[r.wrapping_add(drained[0])];
            r += 1;
        }
        self.state_fu_early_len = rem0;
        let mut ep = 0;
        while ep < 2 {
            for ec in self.pending_fu_early[ep].drain() {
                if self.state_fu_early_len < 16 {
                    self.state_fu_early[self.state_fu_early_len] = (ec.cluster_id, ec.iq_local_id);
                    self.state_fu_early_len = self.state_fu_early_len.wrapping_add(1);
                }
            }
            ep += 1;
        }

        let rem1 = self.state_real_comp_len.saturating_sub(drained[1]);
        let mut r = 0;
        while r < rem1 {
            self.state_real_comp[r] = self.state_real_comp[r.wrapping_add(drained[1])];
            r += 1;
        }
        self.state_real_comp_len = rem1;
        let mut rp = 0;
        while rp < 7 {
            for msg in self.pending_real_comp[rp].drain() {
                if self.state_real_comp_len < 32 {
                    self.state_real_comp[self.state_real_comp_len] = msg;
                    self.state_real_comp_len = self.state_real_comp_len.wrapping_add(1);
                }
            }
            rp += 1;
        }

        let rem2 = self.state_std_data_len.saturating_sub(drained[2]);
        let mut r = 0;
        while r < rem2 {
            self.state_std_data[r] = self.state_std_data[r.wrapping_add(drained[2])];
            r += 1;
        }
        self.state_std_data_len = rem2;
        for (sq_idx, data, _tid) in self.pending_std_data.drain() {
            if self.state_std_data_len < 4 {
                self.state_std_data[self.state_std_data_len] = (sq_idx, data);
                self.state_std_data_len = self.state_std_data_len.wrapping_add(1);
            }
        }

        let rem3 = self.state_lsq_resp_len.saturating_sub(drained[3]);
        let mut r = 0;
        while r < rem3 {
            self.state_lsq_resp[r] = self.state_lsq_resp[r.wrapping_add(drained[3])];
            r += 1;
        }
        self.state_lsq_resp_len = rem3;

        let rem4 = self.state_sb_lsq_len.saturating_sub(drained[4]);
        let mut r = 0;
        while r < rem4 {
            self.state_sb_lsq[r] = self.state_sb_lsq[r.wrapping_add(drained[4])];
            r += 1;
        }
        self.state_sb_lsq_len = rem4;

        let mut q = 0;
        while q < 2 {
            for resp in self.pending_lsq_resp[q].drain() {
                if self.state_lsq_resp_len < 16 {
                    self.state_lsq_resp[self.state_lsq_resp_len] = resp;
                    self.state_lsq_resp_len = self.state_lsq_resp_len.wrapping_add(1);
                }
            }
            for flat in self.pending_sb_lsq[q].drain() {
                if self.state_sb_lsq_len < 16 {
                    self.state_sb_lsq[self.state_sb_lsq_len] = flat;
                    self.state_sb_lsq_len = self.state_sb_lsq_len.wrapping_add(1);
                }
            }
            q += 1;
        }
    }
}

/// Composed 19-component IEW execution subsystem handles.
pub struct IEW<const NT: usize = 1, const LQ_SZ: usize = 16, const SQ_SZ: usize = 16> {
    pub bridge: CompHandle<IEWBridgeCL<NT>>,
    pub adapter: CompHandle<IEWAdapterCL>,
    pub dispatch: CompHandle<DispatchCL<NT, MAX_WIDTH, { 2 * MAX_WIDTH }>>,
    pub iq: CompHandle<IQCL<NT>>,
    pub ro_int: CompHandle<ReadOperandIntCL>,
    pub ro_float: CompHandle<ReadOperandFloatCL>,
    pub ro_branch: CompHandle<ReadOperandBranchCL>,
    pub ro_vector: CompHandle<ReadOperandVectorCL>,
    pub ro_mem: CompHandle<ReadOperandMemCL>,
    pub fu_pool: CompHandle<FUPoolCL>,
    pub write_back: CompHandle<WriteBack<MAX_WIDTH, NT>>,
    pub lsq: CompHandle<LsqV2CoreBridgeCL<CORE_LQ_SZ, CORE_SQ_SZ, NT>>,
    pub lsq_v2: LsqV2Core<NT>,
    pub prf: CompHandle<PhysRegFile<NUM_PHYS_INT_REGS>>,
    pub scoreboard: CompHandle<Scoreboard>,
    pub csr_file: CompHandle<CSRFile<NT, NUM_PHYS_FFLAGS_REGS, WRITE_PORTS_FFLAGS>>,
    pub tlbi_sink: CompHandle<TidSinkCL>,
}

impl<const NT: usize, const LQ_SZ: usize, const SQ_SZ: usize> IEW<NT, LQ_SZ, SQ_SZ> {
    pub fn build(sim: &mut Sim, prefix: &str) -> Self {
        type BridgeT<const N: usize> = IEWBridgeCL<N>;
        type DispT<const N: usize> = DispatchCL<N, MAX_WIDTH, { 2 * MAX_WIDTH }>;
        type IqT<const N: usize> = IQCL<N>;
        type WbT<const N: usize> = WriteBack<MAX_WIDTH, N>;
        type LsqT<const N: usize> = LsqV2CoreBridgeCL<CORE_LQ_SZ, CORE_SQ_SZ, N>;
        type PrfT = PhysRegFile<NUM_PHYS_INT_REGS>;
        type CsrT<const N: usize> = CSRFile<N, NUM_PHYS_FFLAGS_REGS, WRITE_PORTS_FFLAGS>;

        let bridge = sim.add_named(&format!("{prefix}_bridge"), BridgeT::<NT>::construct());
        let adapter = sim.add_named(&format!("{prefix}_adapter"), IEWAdapterCL::construct());
        let dispatch = sim.add_named(&format!("{prefix}_dispatch"), DispT::<NT>::construct());
        let iq = IqT::<NT>::build(sim, &format!("{prefix}_iq"));
        let ro_int = sim.add_named(&format!("{prefix}_ro_int"), ReadOperandIntCL::construct());
        let ro_float = sim.add_named(&format!("{prefix}_ro_float"), ReadOperandFloatCL::construct());
        let ro_branch =
            sim.add_named(&format!("{prefix}_ro_branch"), ReadOperandBranchCL::construct());
        let ro_vector =
            sim.add_named(&format!("{prefix}_ro_vector"), ReadOperandVectorCL::construct());
        let ro_mem = sim.add_named(&format!("{prefix}_ro_mem"), ReadOperandMemCL::construct());
        let fu_pool = sim.add_named(&format!("{prefix}_fu_pool"), FUPoolCL::construct());
        let write_back =
            sim.add_named(&format!("{prefix}_write_back"), WbT::<NT>::construct_default());
        let lsq_v2 = LsqV2Core::<NT>::build(sim, &format!("{prefix}_lsq_v2"));
        let lsq = lsq_v2.bridge.clone();
        let tlbi_sink = sim.add_named(
            &format!("{prefix}_tlbi_sink"),
            TidSinkCL::construct(),
        );
        let prf = sim.add_named(&format!("{prefix}_prf"), PrfT::construct());
        let scoreboard = sim.add_named(&format!("{prefix}_sb"), Scoreboard::construct_default());
        let csr_file =
            sim.add_named(&format!("{prefix}_csr"), CsrT::<NT>::construct_default());

        let (int_iq, float_iq, branch_iq, vector_iq, mem_iq) = {
            let q = iq.borrow();
            (
                q.int_iq.clone(),
                q.float_iq.clone(),
                q.branch_iq.clone(),
                q.vector_iq.clone(),
                q.mem_iq.clone(),
            )
        };

        // 1. Dispatch -> 5 IQ clusters, LSQ, Scoreboard, Adapter, Bridge.
        {
            let mut d = dispatch.borrow_mut();
            bind(&mut d.iq_dispatch[CLUSTER_INT], &int_iq, IntCluster::<NT>::iq_dispatch_ref());
            bind(&mut d.iq_dispatch[CLUSTER_FLOAT], &float_iq, FloatCluster::<NT>::iq_dispatch_ref());
            bind(&mut d.iq_dispatch[CLUSTER_BRANCH], &branch_iq, BranchCluster::<NT>::iq_dispatch_ref());
            bind(&mut d.iq_dispatch[CLUSTER_VECTOR], &vector_iq, VectorCluster::<NT>::iq_dispatch_ref());
            bind(&mut d.iq_dispatch[CLUSTER_MEM], &mem_iq, MemCluster::<NT>::iq_dispatch_ref());
            bind(&mut d.iq_free_count[CLUSTER_INT], &int_iq, IntCluster::<NT>::free_count_dispatch_ref());
            bind(&mut d.iq_free_count[CLUSTER_FLOAT], &float_iq, FloatCluster::<NT>::free_count_dispatch_ref());
            bind(&mut d.iq_free_count[CLUSTER_BRANCH], &branch_iq, BranchCluster::<NT>::free_count_dispatch_ref());
            bind(&mut d.iq_free_count[CLUSTER_VECTOR], &vector_iq, VectorCluster::<NT>::free_count_dispatch_ref());
            bind(&mut d.iq_free_count[CLUSTER_MEM], &mem_iq, MemCluster::<NT>::free_count_dispatch_ref());
            bind(&mut d.lsq_insert_load, &lsq, LsqT::<NT>::insert_load_ref());
            bind(&mut d.lsq_insert_store, &lsq, LsqT::<NT>::insert_store_ref());
            // DEV-S6: dispatch free counts are combinational
            // leaf reads in the dispatch cycle; no adapter
            // sampled shadow or resync bubble.
            bind(
                &mut d.lsq_mb_free,
                &lsq_v2.sub.merge_buffer,
                MergeBufferCL::<PARITY_MERGE_BUFFER_SIZE, PARITY_VLQ_SIZE, NT>::mb_free_count_ref(),
            );
            bind(
                &mut d.lsq_psq_free,
                &lsq_v2.sub.psq,
                PhysicalStoreQueueCL::<PARITY_PSQ_SIZE, PARITY_ORB_SIZE, PARITY_VSQ_SIZE, NT>::free_credits_read_ext_ref(),
            );
            bind(&mut d.sb_set_producer, &scoreboard, Scoreboard::set_producer_ref());
            bind(&mut d.sb_get_producer, &scoreboard, Scoreboard::get_producer_ref());
            bind(&mut d.iq_set_dependency, &adapter, IEWAdapterCL::iq_set_dependency_ref());
            bind(&mut d.bc_contribution, &bridge, BridgeT::<NT>::dispatch_bc_in_ref());
        }

        // 2. IQ clusters -> ReadOperand[5] & IQCL -> Bridge.
        bind(&mut int_iq.borrow_mut().iq_issue, &ro_int, ReadOperandIntCL::from_iq_ref());
        bind(&mut float_iq.borrow_mut().iq_issue, &ro_float, ReadOperandFloatCL::from_iq_ref());
        bind(&mut branch_iq.borrow_mut().iq_issue, &ro_branch, ReadOperandBranchCL::from_iq_ref());
        bind(&mut vector_iq.borrow_mut().iq_issue, &ro_vector, ReadOperandVectorCL::from_iq_ref());
        // DEV-S5b: MemIQ issue lane L binds ReadOperandMem lane L.
        for lane in 0..crate::cl::mem_iq::MEM_LANES {
            bind(
                &mut mem_iq.borrow_mut().iq_issue[lane],
                &ro_mem,
                ReadOperandMemCL::from_iq_ref(lane),
            );
        }
        bind(&mut iq.borrow_mut().bc_contribution, &bridge, BridgeT::<NT>::iq_bc_in_ref());
        bind(&mut lsq.borrow_mut().lsq_bc_out, &bridge, BridgeT::<NT>::lsq_bc_in_ref());

        // 3. ReadOperand[0..4] -> PRF, WriteBack, CSR, FUPool, Adapter.
        {
            let mut r = ro_int.borrow_mut();
            bind(&mut r.rf_read, &prf, PrfT::read_reg_ref(0));
            bind(&mut r.bypass_query, &write_back, WbT::<NT>::bypass_query_ref(0));
            bind(&mut r.fflags_read, &csr_file, CsrT::<NT>::fflags_read_ref(0));
            bind(&mut r.csr_read, &csr_file, CsrT::<NT>::read_ref(0));
            bind(&mut r.read_triggers, &csr_file, CsrT::<NT>::read_triggers_ref(0));
            bind(&mut r.fu_operand, &fu_pool, FUPoolCL::fu_operand_ref(CLUSTER_INT));
            bind(&mut r.ro_inst_issued, &write_back, WbT::<NT>::ro_inst_issued_ref(0));
            bind(&mut r.direct_complete, &write_back, WbT::<NT>::direct_complete_ref(0));
            bind(&mut r.completion_done, &adapter, IEWAdapterCL::real_complete_in_ref(0));
        }
        {
            let mut r = ro_float.borrow_mut();
            bind(&mut r.rf_read, &prf, PrfT::read_reg_ref(1));
            bind(&mut r.bypass_query, &write_back, WbT::<NT>::bypass_query_ref(1));
            bind(&mut r.fflags_read, &csr_file, CsrT::<NT>::fflags_read_ref(1));
            bind(&mut r.csr_read, &csr_file, CsrT::<NT>::read_ref(1));
            bind(&mut r.read_triggers, &csr_file, CsrT::<NT>::read_triggers_ref(1));
            bind(&mut r.fu_operand, &fu_pool, FUPoolCL::fu_operand_ref(CLUSTER_FLOAT));
            bind(&mut r.ro_inst_issued, &write_back, WbT::<NT>::ro_inst_issued_ref(1));
            bind(&mut r.direct_complete, &write_back, WbT::<NT>::direct_complete_ref(1));
            bind(&mut r.completion_done, &adapter, IEWAdapterCL::real_complete_in_ref(1));
        }
        {
            let mut r = ro_branch.borrow_mut();
            bind(&mut r.rf_read, &prf, PrfT::read_reg_ref(2));
            bind(&mut r.bypass_query, &write_back, WbT::<NT>::bypass_query_ref(2));
            bind(&mut r.fflags_read, &csr_file, CsrT::<NT>::fflags_read_ref(2));
            bind(&mut r.csr_read, &csr_file, CsrT::<NT>::read_ref(2));
            bind(&mut r.read_triggers, &csr_file, CsrT::<NT>::read_triggers_ref(2));
            bind(&mut r.fu_operand, &fu_pool, FUPoolCL::fu_operand_ref(CLUSTER_BRANCH));
            bind(&mut r.ro_inst_issued, &write_back, WbT::<NT>::ro_inst_issued_ref(2));
            bind(&mut r.direct_complete, &write_back, WbT::<NT>::direct_complete_ref(2));
            bind(&mut r.completion_done, &adapter, IEWAdapterCL::real_complete_in_ref(2));
        }
        {
            let mut r = ro_vector.borrow_mut();
            bind(&mut r.rf_read, &prf, PrfT::read_reg_ref(3));
            bind(&mut r.bypass_query, &write_back, WbT::<NT>::bypass_query_ref(3));
            bind(&mut r.fflags_read, &csr_file, CsrT::<NT>::fflags_read_ref(3));
            bind(&mut r.csr_read, &csr_file, CsrT::<NT>::read_ref(3));
            bind(&mut r.read_triggers, &csr_file, CsrT::<NT>::read_triggers_ref(3));
            bind(&mut r.fu_operand, &fu_pool, FUPoolCL::fu_operand_ref(CLUSTER_VECTOR));
            bind(&mut r.ro_inst_issued, &write_back, WbT::<NT>::ro_inst_issued_ref(3));
            bind(&mut r.direct_complete, &write_back, WbT::<NT>::direct_complete_ref(3));
            bind(&mut r.completion_done, &adapter, IEWAdapterCL::real_complete_in_ref(3));
        }
        {
            let mut r = ro_mem.borrow_mut();
            // DEV-S5b: per-lane RF read port + bypass query caller
            // (family ports 4..4+MEM_LANES; other clusters use 0..4).
            for lane in 0..crate::cl::mem_iq::MEM_LANES {
                bind(&mut r.rf_read[lane], &prf, PrfT::read_reg_ref(4 + lane));
                bind(
                    &mut r.bypass_query[lane],
                    &write_back,
                    WbT::<NT>::bypass_query_ref(4 + lane),
                );
            }
            bind(&mut r.fflags_read, &csr_file, CsrT::<NT>::fflags_read_ref(4));
            bind(&mut r.csr_read, &csr_file, CsrT::<NT>::read_ref(4));
            bind(&mut r.read_triggers, &csr_file, CsrT::<NT>::read_triggers_ref(4));
            // DEV-S5c per-lane FU operand valid/ready; STD lane
            // binds the same family port but never fires (STD
            // routes to the adapter queue below).
            for lane in 0..crate::cl::mem_iq::MEM_LANES {
                bind(
                    &mut r.fu_operand[lane],
                    &fu_pool,
                    FUPoolCL::fu_operand_lane_ref(lane),
                );
            }
            bind(&mut r.ro_inst_issued, &write_back, WbT::<NT>::ro_inst_issued_ref(4));
            bind(&mut r.direct_complete, &write_back, WbT::<NT>::direct_complete_ref(4));
            bind(&mut r.completion_done, &adapter, IEWAdapterCL::real_complete_in_ref(4));
            bind(&mut r.execute_store_data, &adapter, IEWAdapterCL::ro_execute_store_data_ref());
            // DEV-S5c registered lane-ready driver + LSQ skid
            // occupancy query.
            bind(
                &mut r.set_lane_ready,
                &mem_iq,
                MemCluster::<NT>::set_lane_ready_ref(),
            );
            bind(&mut r.lsq_lane_ready, &lsq, LsqT::<NT>::lane_skid_ready_ref());
        }

        // 4. FUPool -> WriteBack, LSQ, IQCL(0), Adapter, Scoreboard.
        {
            let mut f = fu_pool.borrow_mut();
            bind(&mut f.fu_complete, &write_back, WbT::<NT>::fu_complete_ref());
            bind(&mut f.fu_complete_lsq_load, &lsq, LsqT::<NT>::execute_load_ref());
            bind(&mut f.fu_complete_lsq_store, &lsq, LsqT::<NT>::execute_store_ref());
            bind(&mut f.fu_complete_lsq_vec_load, &lsq, LsqT::<NT>::execute_vec_load_ref());
            bind(&mut f.fu_complete_lsq_vec_store, &lsq, LsqT::<NT>::execute_vec_store_ref());
            bind(&mut f.fu_real_complete, &iq, IqT::<NT>::fu_real_complete_ref(0));
            bind(&mut f.fu_early_complete, &adapter, IEWAdapterCL::fu_early_complete_ref(0));
            bind(&mut f.sb_set_reg, &scoreboard, Scoreboard::wb_set_req_ref());
        }

        // 5. WriteBack -> PRF, CSRFile, Bridge.
        {
            let mut wb = write_back.borrow_mut();
            for (i, c) in wb.rf_write_int.iter_mut().enumerate() {
                bind(c, &prf, PrfT::write_reg_int_ref(i));
            }
            for (i, c) in wb.rf_write_float.iter_mut().enumerate() {
                bind(c, &prf, PrfT::write_reg_float_ref(i));
            }
            for (i, c) in wb.rf_write_vec.iter_mut().enumerate() {
                bind(c, &prf, PrfT::write_reg_vec_ref(i));
            }
            for (i, c) in wb.rf_write_vecelem.iter_mut().enumerate() {
                bind(c, &prf, PrfT::write_reg_vecelem_ref(i));
            }
            for (i, c) in wb.rf_write_vecpred.iter_mut().enumerate() {
                bind(c, &prf, PrfT::write_reg_vecpred_ref(i));
            }
            for (i, c) in wb.rf_write_mat.iter_mut().enumerate() {
                bind(c, &prf, PrfT::write_reg_mat_ref(i));
            }
            for (i, c) in wb.rf_write_cc.iter_mut().enumerate() {
                bind(c, &prf, PrfT::write_reg_cc_ref(i));
            }
            for (i, c) in wb.fflags_write.iter_mut().enumerate() {
                bind(c, &csr_file, CsrT::<NT>::fflags_write_ref(i));
            }
            bind(&mut wb.wb_csr_write, &csr_file, CsrT::<NT>::write_ref());
            bind(&mut wb.wb_mispredict_handler, &bridge, BridgeT::<NT>::wb_mispredict_handler_ref());
            bind(&mut wb.wb_resolve_handler, &bridge, BridgeT::<NT>::wb_resolve_handler_ref());
            bind(&mut wb.wb_report_query, &bridge, BridgeT::<NT>::wb_report_query_ref());
        }

        // 6. LSQv2CoreBridge <-> CSRFile, IQCL, Adapter, Bridge.
        {
            let mut p = lsq.borrow_mut();
            bind(&mut p.csr_vm_read, &csr_file, CsrT::<NT>::read_vm_context_ref(0));
            bind(&mut p.lsq_execute_resp, &adapter, IEWAdapterCL::lsq_execute_resp_in_ref(0));
            bind(&mut p.fu_real_complete, &adapter, IEWAdapterCL::real_complete_in_ref(5));
            bind(&mut p.fu_early_complete, &adapter, IEWAdapterCL::fu_early_complete_ref(1));
            bind(&mut p.fu_nack, &iq, IqT::<NT>::fu_nack_ref());
            bind(&mut p.sb_set_reg, &adapter, IEWAdapterCL::sb_set_lsq_in_ref(0));
            bind(&mut p.lsq_violation_squash, &bridge, BridgeT::<NT>::lsq_violation_handler_ref());
            // Default sink; the composed core rebinds to the
            // TLBI controller (last bind wins).
            bind(&mut p.lsq_tlbi_sync_comp, &tlbi_sink, TidSinkCL::recv_ref());
        }

        // 7. Bridge squash fanout & Adapter routes.
        {
            let mut br = bridge.borrow_mut();
            bind(&mut br.sq_dispatch, &dispatch, DispT::<NT>::ic_squash_ref());
            bind(&mut br.sq_ro[CLUSTER_INT], &ro_int, ReadOperandIntCL::ic_squash_ref());
            bind(&mut br.sq_ro[CLUSTER_FLOAT], &ro_float, ReadOperandFloatCL::ic_squash_ref());
            bind(&mut br.sq_ro[CLUSTER_BRANCH], &ro_branch, ReadOperandBranchCL::ic_squash_ref());
            bind(&mut br.sq_ro[CLUSTER_VECTOR], &ro_vector, ReadOperandVectorCL::ic_squash_ref());
            bind(&mut br.sq_ro[CLUSTER_MEM], &ro_mem, ReadOperandMemCL::ic_squash_ref());
            bind(&mut br.sq_fu_pool, &fu_pool, FUPoolCL::ic_squash_ref());
            bind(&mut br.sq_wb, &write_back, WbT::<NT>::ic_squash_ref());
            bind(&mut br.sq_wb_hold, &write_back, WbT::<NT>::ic_rob_squash_hold_ref());
            bind(&mut br.sq_lsq, &lsq, LsqT::<NT>::squash_ref());
        }
        {
            let mut ad = adapter.borrow_mut();
            bind(&mut ad.iq_add_consumer[CLUSTER_INT], &int_iq, IntCluster::<NT>::add_consumer_ref());
            bind(&mut ad.iq_add_consumer[CLUSTER_FLOAT], &float_iq, FloatCluster::<NT>::add_consumer_ref());
            bind(&mut ad.iq_add_consumer[CLUSTER_BRANCH], &branch_iq, BranchCluster::<NT>::add_consumer_ref());
            bind(&mut ad.iq_add_consumer[CLUSTER_VECTOR], &vector_iq, VectorCluster::<NT>::add_consumer_ref());
            bind(&mut ad.iq_add_consumer[CLUSTER_MEM], &mem_iq, MemCluster::<NT>::add_consumer_ref());
            bind(&mut ad.iq_inc_src_count[CLUSTER_INT], &int_iq, IntCluster::<NT>::increment_src_count_ref());
            bind(&mut ad.iq_inc_src_count[CLUSTER_FLOAT], &float_iq, FloatCluster::<NT>::increment_src_count_ref());
            bind(&mut ad.iq_inc_src_count[CLUSTER_BRANCH], &branch_iq, BranchCluster::<NT>::increment_src_count_ref());
            bind(&mut ad.iq_inc_src_count[CLUSTER_VECTOR], &vector_iq, VectorCluster::<NT>::increment_src_count_ref());
            bind(&mut ad.iq_inc_src_count[CLUSTER_MEM], &mem_iq, MemCluster::<NT>::increment_src_count_ref());
            bind(&mut ad.iq_fu_early, &iq, IqT::<NT>::fu_early_complete_ref(0));
            bind(&mut ad.iq_fu_real, &iq, IqT::<NT>::fu_real_complete_ref(1));
            bind(&mut ad.lsq_exec_store_data, &lsq, LsqT::<NT>::execute_store_data_ref());
            bind(&mut ad.wb_lsq_resp, &write_back, WbT::<NT>::lsq_execute_resp_ref());
            bind(&mut ad.sb_set_lsq, &scoreboard, Scoreboard::wb_set_req_from_lsq_ref());
        }

        Self {
            bridge,
            adapter,
            dispatch,
            iq,
            ro_int,
            ro_float,
            ro_branch,
            ro_vector,
            ro_mem,
            fu_pool,
            write_back,
            lsq,
            lsq_v2,
            prf,
            scoreboard,
            csr_file,
            tlbi_sink,
        }
    }
}
