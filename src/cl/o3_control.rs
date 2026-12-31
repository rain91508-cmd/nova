//! O3Control: Composed control subsystem (`RenameCL` + `CommitCL` + `ROBCL` +
//! `RenameMapCL` + `FreeList` + `O3ControlBridgeCL`), converted from
//! `o3_control_cl.py` (`O3_Control_Spec.md` §3, ADR-0002 / ADR-0005 / ADR-0008).
//!
//! Architecture & invariants:
//! - `O3ControlBridgeCL<NT>`:
//!   * Receives `CommitOutputBus<NT>` from `CommitCL::commit_out` and
//!     `IEWBackwardContrib<NT>` from `IEWBridgeCL::bc_out` across registered
//!     `#[pending]` -> `#[commit]` -> `#[state]` boundaries (breaks all §5
//!     cycles across `CommitCL` / `RenameCL` / `FrontendV2` / `IEW`).
//!   * Merges Commit + IEW backward control into `RenameBackwardCtrl<NT>`,
//!     `FrontendBackwardCtrl<NT>`, and `IEWSquashReq`, and drives the
//!     `ROBCL::rob_squash_walk` -> `RenameCL::rob_squash_walk` recovery bridge.
//! - `O3Control::build(...)`: constructs and wires all 6 control-subsystem blocks
//!   inside a `Sim`.

use crate::cl::commit::CommitCL;
use crate::cl::free_list::FreeList;
use crate::cl::params::{
    FrontendBuildPreset, ALLOC_WIDTH, COMMIT_WIDTH, ISSUE_WIDTH_BRANCH, MAX_THREADS, MAX_WIDTH,
    NUM_RENAMEABLE_CLASSES, SQUASH_WIDTH,
};
use crate::cl::rename::RenameCL;
use crate::cl::tlbi_controller::TidSinkCL;
use crate::cl::rename_map::RenameMapCL;
use crate::cl::rob::{ROBCL, ROB_POLICY_DYNAMIC};
use crate::cl::trace_builder::TraceBuilderCL;
use crate::cl::types::{
    BACCommitInfo, BranchType, CommitOutputBus, DispatchBackwardContrib, FrontendBackwardCtrl,
    IEWBackwardContrib, IEWSquashReq, IQBackwardContrib, LsqBackwardContrib,
    RenameBackwardCtrl,
    RenameROBSquashWalkReq, RenameROBSquashWalkResp,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, Pending, Sim, ProbeVal};

#[ratchet::cl_pure]
pub mod pure {
    use ratchet::ProbeVal;
    use crate::cl::params::ISSUE_WIDTH_BRANCH;
    use crate::cl::types::{
        BACBackwardCtrlBus, BACCommitInfo, BranchType, CommitOutputBus, DecodeBackwardCtrl,
        FetchBackwardCtrl, FetchCommitInfo, FrontendBackwardCtrl, IEWBackwardContrib,
        RenameBackwardCtrl,
    };

    pub fn build_rename_bc<const NT: usize>(
        cmt: &CommitOutputBus<NT>,
        iew: &IEWBackwardContrib<NT>,
        has_iew: bool,
    ) -> RenameBackwardCtrl<NT> {
        let mut r = RenameBackwardCtrl {
            rename_squash: cmt.rename_squash,
            trap_squash: cmt.trap_squash,
            squash_seqnum: cmt.squash_seqnum,
            squash_pos: cmt.squash_alloc_no,
            squash_instr_rob_idx: cmt.squash_instr_rob_idx,
            squash_boundary_prev: cmt.squash_boundary_prev,
            rob_alloc_ptr: cmt.rob_alloc_ptr,
            rob_gen: cmt.rob_gen,
            iew_block: [false; NT],
            iew_unblock: [false; NT],
            rob_squashing: cmt.rob_squashing,
            free_rob_entries: cmt.free_rob_entries,
            free_iq_entries: [64; NT],
            free_lq_entries: [32; NT],
            free_sq_entries: [32; NT],
            free_disp_entries: [16; NT],
            rob_empty: cmt.rob_empty,
        };
        if has_iew {
            r.iew_block = iew.dispatch.iew_block;
            r.iew_unblock = iew.dispatch.iew_unblock;
            r.free_disp_entries = iew.dispatch.free_disp_entries;
            r.free_iq_entries = iew.iq.free_iq_entries;
            // LSQ bc_contribution (Parent §3.4) replaces
            // the former hard-coded free counts.
            r.free_lq_entries = iew.lsq.free_lq_entries;
            r.free_sq_entries = iew.lsq.free_sq_entries;
        }
        r
    }

    pub fn build_frontend_bc<const NT: usize>(
        cmt: &CommitOutputBus<NT>,
    ) -> FrontendBackwardCtrl<NT> {
        let mut fetch_ci = [FetchCommitInfo {
            squash: false,
            pc: 0,
            interrupt_pending: false,
            clear_interrupt: false,
            trap_pending: false,
            icache_flush: false,
            icache_fence: None,
        }; NT];
        let mut squash_alloc_no = [None; NT];
        let mut t = 0;
        while t < NT {
            if cmt.bac_commit[t].squash {
                squash_alloc_no[t] = Some(cmt.squash_alloc_no[t]);
            }
            fetch_ci[t].squash = cmt.fetch_squash[t];
            fetch_ci[t].pc = cmt.commit_pc[t];
            fetch_ci[t].interrupt_pending = cmt.fetch_interrupt_pending[t];
            fetch_ci[t].clear_interrupt = !cmt.fetch_interrupt_pending[t];
            fetch_ci[t].trap_pending = cmt.fetch_trap_pending[t];
            fetch_ci[t].icache_flush = cmt.fetch_icache_flush[t];
            fetch_ci[t].icache_fence = cmt.fetch_icache_fence[t];
            t += 1;
        }
        FrontendBackwardCtrl {
            fetch: FetchBackwardCtrl {
                commit_info: fetch_ci,
            },
            decode: DecodeBackwardCtrl {
                rename_block: [false; NT],
                rename_unblock: [false; NT],
                commit_squash: cmt.decode_squash,
            },
            bac: BACBackwardCtrlBus {
                train_presentation: cmt.train_presentation,
                train_companion: cmt.train_companion,
                squash_alloc_no,
                commit: cmt.bac_commit,
                dec_bpu_squash: false,
                dec_bpu_tid: 0,
                dec_bpu_next_pc: 0,
                dec_bpu_branch_mispredict: false,
                dec_bpu_branch_taken: false,
                dec_bpu_bb_idx: None,
                dec_bpu_inst_size: 1,
                dec_bpu_pc: 0,
                dec_bpu_branch_type: BranchType::NoBranch,
                dec_bpu_is_uncond: false,
            },
        }
    }

    pub fn empty_commit_bus<const NT: usize>() -> CommitOutputBus<NT> {
        CommitOutputBus {
            train_presentation: [None; ISSUE_WIDTH_BRANCH],
            train_companion: [None; NT],
            bac_commit: [BACCommitInfo {
                squash: false,
                pc: 0,
                mispredict: false,
                misp_pc: 0,
                branch_taken: false,
                misp_branch_type: BranchType::NoBranch,
                misp_is_uncond: false,
                misp_inst_size_bytes: 4,
                bb_idx: None,
                commit_bb_idx: None,
                serialize_after_squash: false,
            }; NT],
            fetch_squash: [false; NT],
            fetch_interrupt_pending: [false; NT],
            fetch_trap_pending: [false; NT],
            fetch_icache_flush: [false; NT],
            fetch_icache_fence: [None; NT],
            decode_squash: [false; NT],
            rename_squash: [false; NT],
            trap_squash: [false; NT],
            squash_seqnum: [ProbeVal::new(0); NT],
            squash_alloc_no: [0; NT],
            squash_tail_pos: [-1; NT],
            squash_instr_rob_idx: [-1; NT],
            squash_boundary_prev: [false; NT],
            rob_alloc_ptr: [0; NT],
            rob_gen: [0; NT],
            rob_squashing: [false; NT],
            free_rob_entries: [0; NT],
            rob_empty: [true; NT],
            commit_pc: [0; NT],
            last_committed_seqnum: [ProbeVal::new(0); NT],
        }
    }
}

#[cl_component]
pub struct O3ControlBridgeCL<const NT: usize = MAX_THREADS> {
    #[state(default = false)]
    state_cmt_valid: bool,
    #[state(default = [false; NT])]
    state_prev_rob_squashing: [bool; NT],
    #[state(default = [false; NT])]
    state_walk_active: [bool; NT],
    #[state(default = CommitOutputBus {
        train_presentation: [None; ISSUE_WIDTH_BRANCH],
        train_companion: [None; NT],
        bac_commit: [BACCommitInfo {
            squash: false,
            pc: 0,
            mispredict: false,
            misp_pc: 0,
            branch_taken: false,
            misp_branch_type: BranchType::NoBranch,
            misp_is_uncond: false,
            misp_inst_size_bytes: 4,
            bb_idx: None,
            commit_bb_idx: None,
            serialize_after_squash: false,
        }; NT],
        fetch_squash: [false; NT],
        fetch_interrupt_pending: [false; NT],
        fetch_trap_pending: [false; NT],
        fetch_icache_flush: [false; NT],
        fetch_icache_fence: [None; NT],
        decode_squash: [false; NT],
        rename_squash: [false; NT],
        trap_squash: [false; NT],
        squash_seqnum: [ProbeVal::new(0); NT],
        squash_alloc_no: [0; NT],
        squash_tail_pos: [-1; NT],
        squash_instr_rob_idx: [-1; NT],
        squash_boundary_prev: [false; NT],
        rob_alloc_ptr: [0; NT],
        rob_gen: [0; NT],
        rob_squashing: [false; NT],
        free_rob_entries: [0; NT],
        rob_empty: [true; NT],
        commit_pc: [0; NT],
        last_committed_seqnum: [ProbeVal::new(0); NT],
    })]
    state_cmt: CommitOutputBus<NT>,

    #[state(default = false)]
    state_iew_valid: bool,
    #[state(default = IEWBackwardContrib {
        dispatch: DispatchBackwardContrib { iew_block: [false; NT], iew_unblock: [false; NT], free_disp_entries: [16; NT] },
        iq: IQBackwardContrib { used_iq: [false; NT], free_iq_entries: [64; NT] },
        lsq: LsqBackwardContrib { free_lq_entries: [32; NT], free_sq_entries: [32; NT], iew_has_stores_to_wb: [false; NT] },
    })]
    state_iew: IEWBackwardContrib<NT>,

    // Registered inputs (no vis = bypass -> breaks all §5 cycles).
    #[pending]
    pending_cmt: Pending<CommitOutputBus<NT>>,
    #[pending]
    pending_iew: Pending<IEWBackwardContrib<NT>>,
    #[pending]
    pending_walk_active: Pending<[bool; NT]>,

    // Outbound forwarders.
    #[caller]
    pub call_rename_bc: Caller<RenameBackwardCtrl<NT>, ()>,
    #[caller]
    pub call_fe_bc: Caller<FrontendBackwardCtrl<NT>, ()>,
    #[caller]
    pub call_iew_squash: Caller<IEWSquashReq, ()>,
    #[caller]
    pub call_rob_squash_walk: Caller<RenameROBSquashWalkReq, RenameROBSquashWalkResp<SQUASH_WIDTH>>,
    #[caller]
    pub call_rename_squash_walk: Caller<RenameROBSquashWalkResp<SQUASH_WIDTH>, ()>,
}

impl<const NT: usize> O3ControlBridgeCL<NT> {
    pub fn construct() -> Self {
        assert!(NT >= 1);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const NT: usize> O3ControlBridgeCL<NT> {
    #[callee(rdy = !self.pending_cmt.valid())]
    pub fn commit_out_in(&mut self, bus: CommitOutputBus<NT>) {
        self.pending_cmt.set(bus);
    }

    #[callee(rdy = !self.pending_iew.valid())]
    pub fn iew_bc_in(&mut self, bc: IEWBackwardContrib<NT>) {
        self.pending_iew.set(bc);
    }

    #[once]
    pub fn up_dispatch(&mut self) {
        if !self.state_cmt_valid && !self.state_iew_valid {
            return;
        }
        let cmt = if self.state_cmt_valid {
            self.state_cmt
        } else {
            pure::empty_commit_bus::<NT>()
        };

        let ren_bc = pure::build_rename_bc(&cmt, &self.state_iew, self.state_iew_valid);
        if self.call_rename_bc.rdy() {
            self.call_rename_bc.call(ren_bc);
        }

        if self.state_cmt_valid {
            let fe_bc = pure::build_frontend_bc(&cmt);
            if self.call_fe_bc.rdy() {
                self.call_fe_bc.call(fe_bc);
            }

            let mut next_walk_active = self.state_walk_active;
            let mut t = 0;
            while t < NT {
                if cmt.rename_squash[t] || cmt.rob_squashing[t] || self.state_prev_rob_squashing[t]
                {
                    if self.call_iew_squash.rdy() {
                        self.call_iew_squash.call(IEWSquashReq {
                            tid: t,
                            squash: cmt.rename_squash[t],
                            seqnum: cmt.squash_seqnum[t],
                            boundary_pos: cmt.squash_alloc_no[t],
                            tail_pos: cmt.squash_tail_pos[t],
                            rob_squashing: cmt.rob_squashing[t],
                        });
                    }
                }
                if cmt.rename_squash[t] || cmt.rob_squashing[t] || self.state_walk_active[t] {
                    if self.call_rob_squash_walk.rdy() {
                        let start_rob_idx = if cmt.squash_instr_rob_idx[t] >= 0 {
                            Some(cmt.squash_instr_rob_idx[t] as usize)
                        } else {
                            None
                        };
                        let wresp = self.call_rob_squash_walk.call(RenameROBSquashWalkReq {
                            walk_req: cmt.rename_squash[t],
                            tid: t,
                            start_seqnum: cmt.squash_seqnum[t],
                            start_rob_idx,
                            boundary_prev: cmt.squash_boundary_prev[t],
                            ckpt_seqnum: cmt.squash_seqnum[t],
                            cmt_fip_full: false,
                        });
                        if self.call_rename_squash_walk.rdy() {
                            self.call_rename_squash_walk.call(wresp);
                        }
                        next_walk_active[t] =
                            !(wresp.replay_walk_done && wresp.free_walk_done) || wresp.abort;
                    }
                }
                t += 1;
            }
            self.pending_walk_active.set(next_walk_active);
        }
    }

    #[commit]
    pub fn commit(&mut self) {
        self.state_prev_rob_squashing = if self.state_cmt_valid {
            self.state_cmt.rob_squashing
        } else {
            [false; NT]
        };
        self.state_cmt_valid = false;
        if let Some(c) = self.pending_cmt.try_consume() {
            self.state_cmt_valid = true;
            self.state_cmt = c;
        }
        self.state_iew_valid = false;
        if let Some(i) = self.pending_iew.try_consume() {
            self.state_iew_valid = true;
            self.state_iew = i;
        }
        if let Some(wa) = self.pending_walk_active.try_consume() {
            self.state_walk_active = wa;
        }
    }
}

/// Composed 6-component O3Control subsystem handles.
pub struct O3Control<
    const NT: usize = 1,
    const ROB_SZ: usize = 32,
    const CMT_W: usize = COMMIT_WIDTH,
    const NUM_CKPT: usize = 8,
    const MAX_PHYS: usize = 64,
> {
    pub bridge: CompHandle<O3ControlBridgeCL<NT>>,
    pub rename: CompHandle<RenameCL<NT, 16, NUM_CKPT, ROB_SZ>>,
    pub commit: CompHandle<CommitCL<CMT_W, NT, 32>>,
    pub rob: CompHandle<ROBCL<ROB_SZ, NT, MAX_WIDTH, CMT_W, SQUASH_WIDTH, NUM_CKPT>>,
    pub rename_map: CompHandle<RenameMapCL<NT, NUM_CKPT, 32, ROB_SZ>>,
    pub free_list: CompHandle<FreeList<MAX_PHYS, ALLOC_WIDTH>>,
    pub tlbi_sink: CompHandle<TidSinkCL>,
    pub trace_builder: Option<CompHandle<TraceBuilderCL<32, NT>>>,
}

impl<
        const NT: usize,
        const ROB_SZ: usize,
        const CMT_W: usize,
        const NUM_CKPT: usize,
        const MAX_PHYS: usize,
    > O3Control<NT, ROB_SZ, CMT_W, NUM_CKPT, MAX_PHYS>
{
    pub fn build(
        sim: &mut Sim,
        prefix: &str,
        trap_latency: usize,
        num_phys_regs: [usize; NUM_RENAMEABLE_CLASSES],
        num_arch_regs: [usize; NUM_RENAMEABLE_CLASSES],
    ) -> Self {
        Self::build_with_preset(
            sim,
            prefix,
            trap_latency,
            num_phys_regs,
            num_arch_regs,
            FrontendBuildPreset::P,
        )
    }

    pub fn build_with_preset(
        sim: &mut Sim,
        prefix: &str,
        trap_latency: usize,
        num_phys_regs: [usize; NUM_RENAMEABLE_CLASSES],
        num_arch_regs: [usize; NUM_RENAMEABLE_CLASSES],
        preset: FrontendBuildPreset,
    ) -> Self {
        let trace_enable = crate::cl::params::FrontendTraceConfig::preset(preset).trace_enable;
        Self::build_with_trace_enable(
            sim,
            prefix,
            trap_latency,
            num_phys_regs,
            num_arch_regs,
            trace_enable,
        )
    }

    pub fn build_with_trace_enable(
        sim: &mut Sim,
        prefix: &str,
        trap_latency: usize,
        num_phys_regs: [usize; NUM_RENAMEABLE_CLASSES],
        num_arch_regs: [usize; NUM_RENAMEABLE_CLASSES],
        trace_enable: bool,
    ) -> Self {
        type BridgeT<const N: usize> = O3ControlBridgeCL<N>;
        type RenT<const N: usize, const CK: usize, const R: usize> = RenameCL<N, 16, CK, R>;
        type CmtT<const CW: usize, const N: usize> = CommitCL<CW, N, 32>;
        type RobT<const R: usize, const N: usize, const CW: usize, const CK: usize> =
            ROBCL<R, N, MAX_WIDTH, CW, SQUASH_WIDTH, CK>;
        type RmapT<const N: usize, const CK: usize, const R: usize> = RenameMapCL<N, CK, 32, R>;
        type FlT<const P: usize> = FreeList<P, ALLOC_WIDTH>;

        let bridge = sim.add_named(&format!("{prefix}_bridge"), BridgeT::<NT>::construct());
        let mut ren_comp = RenT::<NT, NUM_CKPT, ROB_SZ>::construct();
        let mut cmt_comp = CmtT::<CMT_W, NT>::construct(trap_latency);
        if trace_enable {
            ren_comp.enable_trace_capture();
            cmt_comp.enable_trace_capture();
        }
        let rename = sim.add_named(&format!("{prefix}_rename"), ren_comp);
        let commit = sim.add_named(&format!("{prefix}_commit"), cmt_comp);
        let trace_builder = if trace_enable {
            let mut tb_comp = TraceBuilderCL::<32, NT>::construct_live();
            tb_comp.enable_live_publish_ports();
            // Mask producer port exists from construction so the
            // caller field registers with the component; the
            // composition binds it to its ICache authority.
            tb_comp.enable_icache_mask_port();
            Some(sim.add_named(&format!("{prefix}_trace_builder"), tb_comp))
        } else {
            None
        };
        let rob = sim.add_named(
            &format!("{prefix}_rob"),
            RobT::<ROB_SZ, NT, CMT_W, NUM_CKPT>::construct(ROB_POLICY_DYNAMIC, ROB_SZ / 2),
        );
        let rename_map = sim.add_named(
            &format!("{prefix}_rmap"),
            RmapT::<NT, NUM_CKPT, ROB_SZ>::construct(num_phys_regs, num_arch_regs),
        );
        let free_list = sim.add_named(
            &format!("{prefix}_fl"),
            FlT::<MAX_PHYS>::construct(num_phys_regs, num_arch_regs),
        );
        let tlbi_sink = sim.add_named(
            &format!("{prefix}_tlbi_sink"),
            TidSinkCL::construct(),
        );

        // 1. Rename <-> ROB, RenameMap, FreeList, Commit.
        {
            let mut r = rename.borrow_mut();
            bind(&mut r.rob_insert, &rob, RobT::<ROB_SZ, NT, CMT_W, NUM_CKPT>::rob_insert_ref());
            bind(&mut r.rob_ckpt_save, &rob, RobT::<ROB_SZ, NT, CMT_W, NUM_CKPT>::rob_ckpt_save_ref());
            bind(&mut r.rob_ckpt_restore, &rob, RobT::<ROB_SZ, NT, CMT_W, NUM_CKPT>::rob_ckpt_restore_ref());
            bind(&mut r.cmt_fip_write, &commit, CmtT::<CMT_W, NT>::fip_write_ref());
            bind(&mut r.fl_alloc, &free_list, FlT::<MAX_PHYS>::alloc_req_ref());
            bind(&mut r.fl_clear_alloc, &free_list, FlT::<MAX_PHYS>::clear_alloc_ref());
            bind(&mut r.rmap_rename_bundle, &rename_map, RmapT::<NT, NUM_CKPT, ROB_SZ>::rename_bundle_ref());
            bind(&mut r.rmap_set_req, &rename_map, RmapT::<NT, NUM_CKPT, ROB_SZ>::set_req_ref());
            bind(&mut r.rmap_clear_bypass, &rename_map, RmapT::<NT, NUM_CKPT, ROB_SZ>::clear_bypass_ref());
            bind(&mut r.rmap_ckpt_save, &rename_map, RmapT::<NT, NUM_CKPT, ROB_SZ>::checkpoint_save_ref());
            bind(&mut r.rmap_ckpt_free_mask, &rename_map, RmapT::<NT, NUM_CKPT, ROB_SZ>::ckpt_free_mask_ref());
            bind(&mut r.rmap_ckpt_restore, &rename_map, RmapT::<NT, NUM_CKPT, ROB_SZ>::checkpoint_restore_ref());
            bind(&mut r.rmap_arch_restore, &rename_map, RmapT::<NT, NUM_CKPT, ROB_SZ>::arch_map_restore_ref());
            if let Some(ref tb) = trace_builder {
                bind(
                    &mut r.trace_capture_accept[0],
                    tb,
                    TraceBuilderCL::<32, NT>::capture_accept_batch_ref(),
                );
            }
        }

        // 2. Commit <-> ROB, RenameMap, FreeList, Bridge.
        {
            let mut c = commit.borrow_mut();
            bind(&mut c.rob_read_head, &rob, RobT::<ROB_SZ, NT, CMT_W, NUM_CKPT>::rob_read_head_ref());
            bind(&mut c.rob_retire, &rob, RobT::<ROB_SZ, NT, CMT_W, NUM_CKPT>::rob_retire_ref());
            bind(&mut c.rob_squash, &rob, RobT::<ROB_SZ, NT, CMT_W, NUM_CKPT>::rob_squash_ref());
            bind(&mut c.rob_find, &rob, RobT::<ROB_SZ, NT, CMT_W, NUM_CKPT>::rob_peek_ref());
            bind(&mut c.cmt_rmap_req, &rename_map, RmapT::<NT, NUM_CKPT, ROB_SZ>::commit_set_req_ref());
            bind(&mut c.cmt_fl_req, &free_list, FlT::<MAX_PHYS>::free_req_ref());
            bind(&mut c.commit_out, &bridge, BridgeT::<NT>::commit_out_in_ref());
            // Default sink; the composed core rebinds to the
            // TLBI controller (last bind wins).
            bind(&mut c.tlbi_squash_done, &tlbi_sink, TidSinkCL::recv_ref());
            if let Some(ref tb) = trace_builder {
                bind(
                    &mut c.trace_capture_retire[0],
                    tb,
                    TraceBuilderCL::<32, NT>::observe_retire_batch_ref(),
                );
                bind(
                    &mut c.trace_capture_squash[0],
                    tb,
                    TraceBuilderCL::<32, NT>::squash_thread_ref(),
                );
            }
        }

        // 3. Bridge <-> Rename & ROB squash walk.
        {
            let mut br = bridge.borrow_mut();
            bind(&mut br.call_rename_bc, &rename, RenT::<NT, NUM_CKPT, ROB_SZ>::backward_ctrl_ref());
            bind(
                &mut br.call_rob_squash_walk,
                &rob,
                RobT::<ROB_SZ, NT, CMT_W, NUM_CKPT>::rob_squash_walk_ref(),
            );
            bind(
                &mut br.call_rename_squash_walk,
                &rename,
                RenT::<NT, NUM_CKPT, ROB_SZ>::rob_squash_walk_ref(),
            );
        }

        Self {
            bridge,
            rename,
            commit,
            rob,
            rename_map,
            free_list,
            tlbi_sink,
            trace_builder,
        }
    }
}
