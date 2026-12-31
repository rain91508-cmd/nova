//! CommitCL: Commit Stage (CL implementation), converted from `commit_cl.py`
//! (`Commit_Block_Spec.md` §§1-8, ADR-0002 / ADR-0005 / ADR-0008 / ADR-0057).
//!
//! Architecture & invariants:
//! - Per-thread 4-state FSM: `COMMIT_STATUS_RUNNING`, `COMMIT_STATUS_ROB_SQUASHING`,
//!   `COMMIT_STATUS_TRAP_PENDING`, `COMMIT_STATUS_SQUASH_AFTER_PENDING`.
//! - Head-batch retirement (up to `CMT_W` ready non-faulting ROB head entries):
//!   * Updates architectural `RenameMap` (`cmt_rmap_req`), frees overwritten
//!     physical registers + drains the FIP ring buffer (`fip_write`) into
//!     `FreeList` (`cmt_fl_req`).
//!   * Advances `state_pc`, `state_committed_inst_count` (exposed to `CSRFile`
//!     via `instret_count_read` for `minstret`, CL-5), and architectural load/
//!     store/LR/SC perf counters.
//!   * Signals `lsq_commit_loads`, `lsq_commit_stores`, `lsq_non_spec_release`,
//!     and `csr_fp_dirty` (F3: `REG_CLASS_FLOAT`/`REG_CLASS_FFLAGS` dests).
//! - Precise trap handling: latches `TrapUpdateSet` (`mepc`, `mcause`, `mtval`,
//!   `mstatus`, `prv`) from `mtvec` (`csr_read`), waits `trap_latency`, writes
//!   `csr_trap_write`, squashes ROB from head (`boundary_prev = true`), and
//!   redirects frontend to `mtvec`.
//! - Serialize-after (`fence.i` / CSR / `sfence.vma`): Phase 1 retires the
//!   serializing instruction and enters `SquashAfterPending`; Phase 2 flushes
//!   younger instructions, raises `serialize_after_squash` + `fetch_icache_flush`
//!   with the fence scope carried through Fetch to ICache.
//! - ADR-0057 §4 per-source IEW squash slots (`ic_squash_branch` vs.
//!   `ic_squash_lsq`): older wins, recovers static metadata via `rob_find`,
//!   initiates `rob_squash`, acks `lsq_violation_ack` on LSQ squash, and emits
//!   `CommitOutputBus` to `O3Control`.

use crate::cl::params::{ALLOC_WIDTH, COMMIT_WIDTH, MAX_THREADS};
use crate::cl::types::{
    BranchResolve, CommitFreeListReq, CommitOutputBus, CommitRenameMapReq, CommitRenameMapResp, IEWToCommitReq,
    LQCommitLoadsReq, MMUFence, PhysRegId, ROBFindReq, ROBFindResp, ROBReadHeadReq,
    ROBReadHeadResp, ROBRetireReq, ROBRetireResp, ROBSquashReq, ROBSquashResp,
    RenameCommitFIPWriteReq, RenameCommitFIPWriteResp, SQCommitStoresReq, TraceCaptureRetire, TrapUpdateSet,
    COMMIT_STATUS_ROB_SQUASHING, COMMIT_STATUS_RUNNING, COMMIT_STATUS_SQUASH_AFTER_PENDING,
    COMMIT_STATUS_TRAP_PENDING, FIP_WRITE_WIDTH, PHYS_REG_ZERO,
    RMAP_COMMIT_WIDTH, TRAP_UPDATE_EMPTY,
};
use ratchet::{
    cl_component, cl_impl, probe, Caller, ClTrace, Pending, PendingBatch, ProbeState, ProbeVal,
};

use crate::cl::trace_builder::{TraceCaptureRetireBatch, TRACE_CAPTURE_RETIRE_BATCH_EMPTY};
use crate::cl::csr_file::{MISCREG_PRV_KEY, TRAP_IDX_MSTATUS, TRAP_IDX_VCSR, TRAP_IDX_VL, TRAP_IDX_VTYPE};

const CSR_MSTATUS: u32 = 0x300;
const CSR_MEDELEG: u32 = 0x302;
const CSR_MIDELEG: u32 = 0x303;
const CSR_MIE: u32 = 0x304;
const CSR_MTVEC: u32 = 0x305;
const CSR_MIP: u32 = 0x344;
const CSR_STVEC: u32 = 0x105;

#[derive(Clone, Copy, Debug, ClTrace)]
struct CommitStepDelta<const NT: usize, const FIP_DEPTH: usize> {
    status: [u8; NT],
    pc: [u64; NT],
    last_committed_seqnum: [ProbeVal<u64>; NT],
    last_committed_bb_idx: [Option<usize>; NT],
    committed_inst_count: [u64; NT],
    trap_count: [usize; NT],
    trap_pc: [u64; NT],
    trap_updates: [TrapUpdateSet; NT],
    trap_has_rob: [bool; NT],
    trap_rob_idx: [usize; NT],
    trap_rob_gen: [u8; NT],
    trap_alloc_no: [i64; NT],
    trap_bb_idx: [Option<usize>; NT],
    int_pending: [bool; NT],
    int_cause: [u8; NT],
    sq_after_seqnum: [ProbeVal<u64>; NT],
    active_squash_seqnum: [ProbeVal<u64>; NT],
    active_squash_valid: [bool; NT],
    active_squash_rob_gen: [u8; NT],
    active_squash_rob_idx: [usize; NT],
    sq_after_pc: [u64; NT],
    sq_after_rob_idx: [usize; NT],
    sq_after_rob_gen: [u8; NT],
    sq_after_alloc_no: [i64; NT],
    sq_after_bb_idx: [Option<usize>; NT],
    sq_after_fence: [Option<MMUFence>; NT],
    tlbi_squash_pending: [bool; NT],
    tlbi_squash_active: [bool; NT],
    fip_data: [[PhysRegId; FIP_DEPTH]; NT],
    fip_head: [usize; NT],
    fip_tail: [usize; NT],
    fip_count: [usize; NT],
    perf_loads: u64,
    perf_lr: u64,
    perf_stores: u64,
    perf_sc: u64,
}

#[ratchet::cl_pure]
pub mod pure {
    use ratchet::ProbeVal;
    use crate::cl::csr_file::{
        TRAP_IDX_MCAUSE, TRAP_IDX_MEPC, TRAP_IDX_MSTATUS, TRAP_IDX_MTVAL, TRAP_IDX_PRV,
        TRAP_IDX_SCAUSE, TRAP_IDX_SEPC, TRAP_IDX_STVAL, TRAP_IDX_VL, TRAP_IDX_VTYPE,
    };
    use crate::cl::params::{ALLOC_WIDTH, MAX_DEST_REGS};
    use crate::cl::types::{
        BACCommitInfo, BranchType, CommitFreeListReq, CommitOutputBus, CommitRenameMapReq,
        ROBFindResp, ROBHeadInst, ROBReadHeadResp, TrapUpdateSet, COMMIT_RMAP_REQ_EMPTY,
        PHYS_REG_ZERO, REG_CLASS_FFLAGS, ROB_HEAD_INST_EMPTY,
        REG_CLASS_FLOAT, RMAP_COMMIT_WIDTH, TRAP_UPDATE_EMPTY,
    };

    pub fn empty_output_bus<const NT: usize>() -> CommitOutputBus<NT> {
        CommitOutputBus {
            train_presentation: [None; crate::cl::params::ISSUE_WIDTH_BRANCH],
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

    pub fn empty_free_list_req() -> CommitFreeListReq<ALLOC_WIDTH> {
        CommitFreeListReq {
            valid: [false; ALLOC_WIDTH],
            phys_reg: [PHYS_REG_ZERO; ALLOC_WIDTH],
        }
    }

    pub fn branch_type_from_u8(v: u8) -> BranchType {
        match v {
            1 => BranchType::Return,
            2 => BranchType::CallDirect,
            3 => BranchType::CallIndirect,
            4 => BranchType::DirectCond,
            5 => BranchType::DirectUncond,
            6 => BranchType::IndirectCond,
            7 => BranchType::IndirectUncond,
            _ => BranchType::NoBranch,
        }
    }

    pub fn inst_writes_vec(inst: &ROBHeadInst) -> bool {
        let mut d = 0;
        while d < inst.num_dests && d < MAX_DEST_REGS {
            if inst.flat_dest_reg[d].reg_class == crate::cl::types::REG_CLASS_VEC {
                return true;
            }
            d += 1;
        }
        false
    }

    pub fn inst_writes_fp(inst: &ROBHeadInst) -> bool {
        let mut d = 0;
        while d < inst.num_dests && d < MAX_DEST_REGS {
            let rc = inst.flat_dest_reg[d].reg_class;
            if rc == REG_CLASS_FLOAT || rc == REG_CLASS_FFLAGS {
                return true;
            }
            d += 1;
        }
        false
    }

    /// Build `TrapUpdateSet` for a return-from-trap (MRET/SRET) carried on the ROB head.
    pub fn build_return_updates(head: &ROBHeadInst) -> TrapUpdateSet {
        let mut u = TRAP_UPDATE_EMPTY;
        if let Some(mstatus) = head.trap_mstatus {
            u.values[TRAP_IDX_MSTATUS] = mstatus;
            u.present[TRAP_IDX_MSTATUS] = true;
        }
        if let Some(prv) = head.trap_prv {
            u.values[TRAP_IDX_PRV] = prv;
            u.present[TRAP_IDX_PRV] = true;
        }
        if let Some(vl) = head.trap_vl {
            u.values[TRAP_IDX_VL] = vl;
            u.present[TRAP_IDX_VL] = true;
        }
        if let Some(vtype) = head.trap_vtype {
            u.values[TRAP_IDX_VTYPE] = vtype;
            u.present[TRAP_IDX_VTYPE] = true;
        }
        u
    }

    /// Core-side RISC-V interrupt eligibility & priority encoder (matches
    /// `pymtl3/o3/commit_cl.py::_compute_eligible_interrupt`).
    /// Returns the highest-priority eligible interrupt cause code, or 0 if none.
    pub fn compute_eligible_interrupt(
        mip: u64,
        mie: u64,
        mstatus: u64,
        mideleg: u64,
        cur_priv: u8,
    ) -> u8 {
        let raw = mip & mie;
        let eligible = if cur_priv == 3 {
            if ((mstatus.wrapping_shr(3)) & 1) != 0 {
                raw & !mideleg
            } else {
                0
            }
        } else if cur_priv == 1 {
            let s_en = if ((mstatus.wrapping_shr(1)) & 1) != 0 {
                raw & mideleg
            } else {
                0
            };
            (raw & !mideleg) | s_en
        } else {
            raw
        };
        if eligible == 0 {
            return 0;
        }
        if (eligible & (1u64.wrapping_shl(11))) != 0 {
            11
        } else if (eligible & (1u64.wrapping_shl(3))) != 0 {
            3
        } else if (eligible & (1u64.wrapping_shl(7))) != 0 {
            7
        } else if (eligible & (1u64.wrapping_shl(9))) != 0 {
            9
        } else if (eligible & (1u64.wrapping_shl(1))) != 0 {
            1
        } else if (eligible & (1u64.wrapping_shl(5))) != 0 {
            5
        } else if (eligible & (1u64.wrapping_shl(12))) != 0 {
            12
        } else {
            0
        }
    }

    /// Build trap/interrupt CSR update set + target PC via Sail-generated `compute_trap_entry`.
    pub fn build_trap_entry(
        cause_code: u8,
        is_interrupt: bool,
        trap_pc: u64,
        trap_val: u64,
        cur_priv: u8,
        cur_mstatus: u64,
        medeleg: u64,
        mideleg: u64,
        mtvec: u64,
        stvec: u64,
    ) -> (TrapUpdateSet, u64) {
        let sail_priv = match cur_priv {
            0 => crate::isa::pure::Priv::PrivU,
            1 => crate::isa::pure::Priv::PrivS,
            _ => crate::isa::pure::Priv::PrivM,
        };
        let en = crate::isa::pure::default_enables(1, true);
        let mut sys = crate::isa::pure::sys_state_zero(en, sail_priv);
        sys.mstatus = crate::isa::pure::Mstatus { bits: cur_mstatus };
        sys.medeleg = crate::isa::pure::Medeleg { bits: medeleg };
        sys.mideleg.bits = mideleg;
        sys.mtvec = crate::isa::pure::Mtvec { bits: mtvec };
        sys.stvec = crate::isa::pure::Mtvec { bits: stvec };

        let eff = crate::isa::pure::compute_trap_entry(
            cause_code,
            is_interrupt,
            trap_pc,
            trap_val,
            sys,
        );
        let mut u = TRAP_UPDATE_EMPTY;
        u.values[TRAP_IDX_MSTATUS] = eff.delta.mstatus.bits;
        u.present[TRAP_IDX_MSTATUS] = true;
        if eff.is_supervisor {
            u.values[TRAP_IDX_SEPC] = eff.delta.sepc;
            u.present[TRAP_IDX_SEPC] = true;
            u.values[TRAP_IDX_SCAUSE] = eff.delta.scause.bits;
            u.present[TRAP_IDX_SCAUSE] = true;
            u.values[TRAP_IDX_STVAL] = eff.delta.stval;
            u.present[TRAP_IDX_STVAL] = true;
            u.values[TRAP_IDX_PRV] = 1;
            u.present[TRAP_IDX_PRV] = true;
        } else {
            u.values[TRAP_IDX_MEPC] = eff.delta.mepc;
            u.present[TRAP_IDX_MEPC] = true;
            u.values[TRAP_IDX_MCAUSE] = eff.delta.mcause.bits;
            u.present[TRAP_IDX_MCAUSE] = true;
            u.values[TRAP_IDX_MTVAL] = eff.delta.mtval;
            u.present[TRAP_IDX_MTVAL] = true;
            u.values[TRAP_IDX_PRV] = 3;
            u.present[TRAP_IDX_PRV] = true;
        }
        (u, eff.target)
    }

    pub fn append_rmap_dests(req: &mut CommitRenameMapReq, inst: &ROBHeadInst) {
        let mut d = 0;
        while d < inst.num_dests && d < MAX_DEST_REGS {
            if inst.allocated_new[d] && req.count < RMAP_COMMIT_WIDTH {
                let k = req.count;
                req.arch_reg[k] = inst.flat_dest_reg[d];
                req.phys_reg[k] = inst.phys_dest_reg[d];
                req.is_commit[k] = true;
                req.count = k.wrapping_add(1);
                req.valid = true;
            }
            d += 1;
        }
    }

    pub fn empty_rmap_req() -> CommitRenameMapReq {
        COMMIT_RMAP_REQ_EMPTY
    }

    pub fn empty_rob_find_resp() -> ROBFindResp {
        ROBFindResp {
            found: false,
            inst: ROB_HEAD_INST_EMPTY,
        }
    }

    pub fn empty_rob_read_head_resp<const CMT_W: usize, const NT: usize>(
    ) -> ROBReadHeadResp<CMT_W, NT> {
        ROBReadHeadResp {
            head_inst: ROB_HEAD_INST_EMPTY,
            head_valid: false,
            head_ready: false,
            head_batch_insts: [ROB_HEAD_INST_EMPTY; CMT_W],
            head_batch_valid: [false; CMT_W],
            head_valid_per_thread: [false; NT],
            head_ready_per_thread: [false; NT],
            free_entries_per_thread: [0; NT],
            is_empty_per_thread: [false; NT],
            entries_changed: [false; NT],
            youngest_seqnum: [ProbeVal::new(0); NT],
            done_squashing_per_thread: [true; NT],
            alloc_ptr_per_thread: [0; NT],
            gen_per_thread: [0; NT],
            alloc_count_per_thread: [0; NT],
            max_entries_per_thread: [0; NT],
            last_retired_alloc_no_per_thread: [-1; NT],
            can_commit: false,
        }
    }
}

#[cl_component]
pub struct CommitCL<
    const CMT_W: usize = COMMIT_WIDTH,
    const NT: usize = MAX_THREADS,
    const FIP_DEPTH: usize = 32,
> {
    #[state(default = [COMMIT_STATUS_RUNNING; NT])]
    pub state_commit_status: [u8; NT],
    #[state(default = [0; NT])]
    pub state_pc: [u64; NT],
    #[state(default = [ProbeVal::new(0); NT])]
    pub state_last_committed_seqnum: [ProbeVal<u64>; NT],
    #[state(default = [None; NT])]
    pub state_last_committed_bb_idx: [Option<usize>; NT],
    #[state(default = [0; NT])]
    pub state_committed_inst_count: [u64; NT],

    // Trap pipeline state.
    #[state(default = [0; NT])]
    pub state_trap_count: [usize; NT],
    #[state(default = [0; NT])]
    pub state_trap_pc: [u64; NT],
    #[state(default = [TRAP_UPDATE_EMPTY; NT])]
    pub state_trap_updates: [TrapUpdateSet; NT],
    #[state(default = [false; NT])]
    state_trap_has_rob: [bool; NT],
    #[state(default = [0; NT])]
    state_trap_rob_idx: [usize; NT],
    #[state(default = [0; NT])]
    state_trap_rob_gen: [u8; NT],
    #[state(default = [0; NT])]
    state_trap_alloc_no: [i64; NT],
    #[state(default = [None; NT])]
    state_trap_bb_idx: [Option<usize>; NT],
    /// Registered 1-cycle interrupt eligibility latch (matches PyMTL3 `_state_interrupt`).
    #[state(default = [false; NT])]
    pub state_int_pending: [bool; NT],
    #[state(default = [0; NT])]
    pub state_int_cause: [u8; NT],

    // SquashAfter (serialize_after) Phase 1 -> Phase 2 latches.
    #[state(default = [ProbeVal::new(0); NT])]
    state_sq_after_seqnum: [ProbeVal<u64>; NT],
    #[state(default = [ProbeVal::new(!0u64); NT])]
    state_active_squash_seqnum: [ProbeVal<u64>; NT],
    #[state(default = [false; NT])]
    state_active_squash_valid: [bool; NT],
    #[state(default = [0; NT])]
    state_active_squash_rob_gen: [u8; NT],
    #[state(default = [0; NT])]
    state_active_squash_rob_idx: [usize; NT],
    #[state(default = [0; NT])]
    state_sq_after_pc: [u64; NT],
    #[state(default = [0; NT])]
    state_sq_after_rob_idx: [usize; NT],
    #[state(default = [0; NT])]
    state_sq_after_rob_gen: [u8; NT],
    #[state(default = [0; NT])]
    state_sq_after_alloc_no: [i64; NT],
    #[state(default = [None; NT])]
    state_sq_after_bb_idx: [Option<usize>; NT],
    #[state(default = [None; NT])]
    state_sq_after_fence: [Option<MMUFence>; NT],
    #[state(default = [false; NT])]
    pub state_tlbi_squash_pending: [bool; NT],
    #[state(default = [false; NT])]
    pub state_tlbi_squash_active: [bool; NT],

    // FIP ring buffer (ADR 0002).
    #[state(default = [[PHYS_REG_ZERO; FIP_DEPTH]; NT])]
    state_fip_data: [[PhysRegId; FIP_DEPTH]; NT],
    #[state(default = [0; NT])]
    state_fip_head: [usize; NT],
    #[state(default = [0; NT])]
    state_fip_tail: [usize; NT],
    #[state(default = [0; NT])]
    pub state_fip_count: [usize; NT],

    // Architectural perf counters.
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_loads: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_lr: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_stores: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_sc: ProbeState<u64>,

    // Layer-1 pending inputs.
    #[pending(vis = bypass)]
    pending_iew_req: Pending<IEWToCommitReq<NT>>,
    #[pending(vis = bypass)]
    pending_fip_write: Pending<RenameCommitFIPWriteReq>,
    #[pending(vis = bypass)]
    pending_tlbi_squash: PendingBatch<usize, 4>,

    // Staged commit delta.
    #[pending]
    next_step: Pending<CommitStepDelta<NT, FIP_DEPTH>>,

    // Outbound Caller ports.
    #[caller]
    pub rob_read_head: Caller<ROBReadHeadReq, ROBReadHeadResp<CMT_W, NT>>,
    #[caller]
    pub rob_retire: Caller<ROBRetireReq, ROBRetireResp>,
    #[caller]
    pub rob_squash: Caller<ROBSquashReq, ROBSquashResp<NT>>,
    #[caller]
    pub rob_find: Caller<ROBFindReq, ROBFindResp>,
    #[caller]
    pub cmt_rmap_req: Caller<(CommitRenameMapReq, usize), CommitRenameMapResp>,
    #[caller]
    pub cmt_fl_req: Caller<CommitFreeListReq<ALLOC_WIDTH>, ()>,
    #[caller]
    pub csr_read: Caller<(usize, u32), u64>,
    #[caller]
    pub csr_trap_write: Caller<(usize, TrapUpdateSet), ()>,
    #[caller]
    pub csr_fp_dirty: Caller<usize, ()>,
    #[caller]
    pub lsq_commit_loads: Caller<LQCommitLoadsReq, ()>,
    #[caller]
    pub lsq_commit_stores: Caller<SQCommitStoresReq, ()>,
    #[caller]
    pub lsq_non_spec_release: Caller<usize, ()>,
    #[caller]
    pub lsq_violation_ack: Caller<usize, ()>,
    #[caller]
    pub commit_out: Caller<CommitOutputBus<NT>, ()>,
    /// TLBI squash-done report to the controller, by thread.
    #[caller]
    pub tlbi_squash_done: Caller<usize, ()>,
    /// C13a (FE-9, ADR-0011): optional retirement observation port to `TraceBuilderCL`.
    #[caller]
    pub trace_capture_retire: Vec<Caller<TraceCaptureRetireBatch, ()>>,
    /// C13a (FE-9): optional thread squash port to `TraceBuilderCL`.
    #[caller]
    pub trace_capture_squash: Vec<Caller<usize, ()>>,

    pub trap_latency: usize,
}

impl<const CMT_W: usize, const NT: usize, const FIP_DEPTH: usize> CommitCL<CMT_W, NT, FIP_DEPTH> {
    pub fn construct(trap_latency: usize) -> Self {
        assert!(CMT_W >= 1 && NT >= 1 && FIP_DEPTH >= FIP_WRITE_WIDTH);
        Self::cl_new(trap_latency)
    }

    /// Enable optional C13a `trace_capture_retire` and `trace_capture_squash` caller ports before `sim.add_named`.
    pub fn enable_trace_capture(&mut self) {
        self.trace_capture_retire = vec![Caller::unbound()];
        self.trace_capture_squash = vec![Caller::unbound()];
    }
}

#[cl_impl]
impl<const CMT_W: usize, const NT: usize, const FIP_DEPTH: usize> CommitCL<CMT_W, NT, FIP_DEPTH> {
    /// CL-5 mapped-read channel for CSRFile `minstret`.
    #[callee]
    pub fn instret_count_read(&self, tid: usize) -> Option<u64> {
        if tid < NT {
            Some(self.state_committed_inst_count[tid])
        } else {
            None
        }
    }

    #[callee(rdy = !self.pending_iew_req.valid(), vis = bypass)]
    pub fn iew_from(&mut self, req: IEWToCommitReq<NT>) {
        self.pending_iew_req.set(req);
    }

    /// Rename -> Commit FIP write (ADR 0002).
    #[callee(rdy = !self.pending_fip_write.valid(), vis = bypass)]
    pub fn fip_write(&mut self, req: RenameCommitFIPWriteReq) -> RenameCommitFIPWriteResp {
        let tid = if req.tid < NT { req.tid } else { 0 };
        let full = self.state_fip_count[tid].wrapping_add(FIP_WRITE_WIDTH) > FIP_DEPTH;
        if !full {
            self.pending_fip_write.set(req);
        }
        RenameCommitFIPWriteResp { fip_full: full }
    }

    /// TLBI controller squash trigger for tid (MMU spec 4.14).
    #[callee(vis = bypass)]
    pub fn tlbi_squash(&mut self, tid: usize) {
        assert!(tid < NT, "CommitCL tlbi_squash tid out of range");
        self.pending_tlbi_squash.push(tid);
    }

    #[once]
    pub fn up_commit(&mut self) {
        let mut status = self.state_commit_status;
        let mut pc = self.state_pc;
        let mut last_seq = self.state_last_committed_seqnum;
        let mut last_bb = self.state_last_committed_bb_idx;
        let mut inst_cnt = self.state_committed_inst_count;
        let mut trap_cnt = self.state_trap_count;
        let mut trap_pc = self.state_trap_pc;
        let mut trap_upd = self.state_trap_updates;
        let mut trap_has_rob = self.state_trap_has_rob;
        let mut trap_ridx = self.state_trap_rob_idx;
        let mut trap_rgen = self.state_trap_rob_gen;
        let mut trap_ano = self.state_trap_alloc_no;
        let mut trap_bb = self.state_trap_bb_idx;
        let mut int_pending = self.state_int_pending;
        let mut int_cause = self.state_int_cause;
        let mut sq_seq = self.state_sq_after_seqnum;
        let mut active_sq_seq = self.state_active_squash_seqnum;
        let mut active_sq_valid = self.state_active_squash_valid;
        let mut active_sq_gen = self.state_active_squash_rob_gen;
        let mut active_sq_idx = self.state_active_squash_rob_idx;
        let mut out_sq_valid = [false; NT];
        let mut out_sq_gen = [0u8; NT];
        let mut out_sq_idx = [0usize; NT];
        let mut sq_pc = self.state_sq_after_pc;
        let mut sq_ridx = self.state_sq_after_rob_idx;
        let mut sq_rgen = self.state_sq_after_rob_gen;
        let mut sq_ano = self.state_sq_after_alloc_no;
        let mut sq_bb = self.state_sq_after_bb_idx;
        let mut sq_fence = self.state_sq_after_fence;
        let mut tlbi_pending = self.state_tlbi_squash_pending;
        let mut tlbi_active = self.state_tlbi_squash_active;
        for tid in self.pending_tlbi_squash.drain() {
            if tid < NT {
                tlbi_pending[tid] = true;
            }
        }
        let mut fip_data = self.state_fip_data;
        let mut fip_head = self.state_fip_head;
        let mut fip_tail = self.state_fip_tail;
        let mut fip_cnt = self.state_fip_count;
        let mut perf_ld = 0u64; // probe delta (commit folds via probe!)
        let mut perf_lr = 0u64; // probe delta (commit folds via probe!)
        let mut perf_st = 0u64; // probe delta (commit folds via probe!)
        let mut perf_sc = 0u64; // probe delta (commit folds via probe!)
        let mut trace_ret_batch = TRACE_CAPTURE_RETIRE_BATCH_EMPTY;

        // 0. Enqueue any Rename FIP write into the per-thread ring buffer.
        if let Some(fw) = self.pending_fip_write.try_consume() {
            if fw.tid < NT {
                let t = fw.tid;
                let mut i = 0;
                while i < FIP_WRITE_WIDTH {
                    if fw.valid[i] && fip_cnt[t] < FIP_DEPTH {
                        fip_data[t][fip_tail[t]] = fw.phys_reg[i];
                        fip_tail[t] = fip_tail[t].wrapping_add(1) % FIP_DEPTH;
                        fip_cnt[t] = fip_cnt[t].wrapping_add(1);
                    }
                    i += 1;
                }
            }
        }

        let iew_opt = self.pending_iew_req.try_consume();
        let mut out = pure::empty_output_bus::<NT>();
        let mut thread_max_e = [crate::cl::params::ROB_PARTITION_SIZE; NT];

        let mut tid = 0;
        while tid < NT {
            let head_resp = if self.rob_read_head.rdy() {
                self.rob_read_head.call(ROBReadHeadReq { tid })
            } else {
                pure::empty_rob_read_head_resp::<CMT_W, NT>()
            };
            out.free_rob_entries[tid] = head_resp.free_entries_per_thread[tid];
            let max_e = if head_resp.max_entries_per_thread[tid] > 0 {
                head_resp.max_entries_per_thread[tid]
            } else {
                crate::cl::params::ROB_PARTITION_SIZE
            };
            thread_max_e[tid] = max_e;
            out.rob_empty[tid] = head_resp.is_empty_per_thread[tid];
            out.rob_alloc_ptr[tid] = head_resp.alloc_ptr_per_thread[tid];
            out.rob_gen[tid] = head_resp.gen_per_thread[tid];

            let mut fl_req = pure::empty_free_list_req();
            let mut fl_n = 0usize;

            // --- Case B: TrapPending ---
            if status[tid] == COMMIT_STATUS_TRAP_PENDING {
                int_pending[tid] = false;
                int_cause[tid] = 0;
                if trap_cnt[tid] > 0 {
                    trap_cnt[tid] = trap_cnt[tid].wrapping_sub(1);
                } else {
                    if self.csr_trap_write.rdy() {
                        self.csr_trap_write.call((tid, trap_upd[tid]));
                    }
                    if self.rob_squash.rdy() {
                        let _ = self.rob_squash.call(ROBSquashReq {
                            tid,
                            seqnum: ProbeVal::new(0),
                            bc_thread_exiting: false,
                            rob_idx: if trap_has_rob[tid] {
                                Some(trap_ridx[tid])
                            } else {
                                None
                            },
                            boundary_prev: trap_has_rob[tid],
                        });
                    }
                    pc[tid] = trap_pc[tid];
                    status[tid] = COMMIT_STATUS_ROB_SQUASHING;
                    active_sq_seq[tid] = ProbeVal::new(0);
                    if trap_has_rob[tid] {
                        let (pg, pi) = crate::cl::types::pure::rob_tag_prev(trap_rgen[tid], trap_ridx[tid], max_e);
                        active_sq_valid[tid] = true;
                        active_sq_gen[tid] = pg;
                        active_sq_idx[tid] = pi;
                        out_sq_valid[tid] = true;
                        out_sq_gen[tid] = pg;
                        out_sq_idx[tid] = pi;
                        out.squash_alloc_no[tid] = trap_ano[tid].wrapping_sub(1);
                        out.squash_instr_rob_idx[tid] = trap_ridx[tid] as i32;
                        out.squash_boundary_prev[tid] = true;
                    } else {
                        active_sq_valid[tid] = false;
                        out_sq_valid[tid] = false;
                        out.squash_alloc_no[tid] = trap_ano[tid];
                        out.squash_instr_rob_idx[tid] = -1;
                        out.squash_boundary_prev[tid] = false;
                    }
                    out.trap_squash[tid] = true;
                    out.rename_squash[tid] = true;
                    out.fetch_squash[tid] = true;
                    out.decode_squash[tid] = true;
                    out.rob_squashing[tid] = true;
                    out.squash_tail_pos[tid] = head_resp.alloc_count_per_thread[tid].wrapping_sub(1);
                    out.bac_commit[tid].squash = true;
                    out.bac_commit[tid].pc = trap_pc[tid];
                    out.bac_commit[tid].bb_idx = trap_bb[tid];
                }
            }
            // --- Case C: SquashAfterPending (Phase 2) ---
            // The serialize_after instruction already committed in Phase 1, so every
            // remaining ROB entry is strictly younger and arch_map is already exact.
            // Pass `rob_idx: None` / `trap_squash: true` so ROBCL uses
            // `state_last_retired_alloc_no` (immune to full-ring tail wrap onto sq_ridx)
            // and RenameCL restores directly from arch_map.
            else if status[tid] == COMMIT_STATUS_SQUASH_AFTER_PENDING {
                int_pending[tid] = false;
                int_cause[tid] = 0;
                if self.rob_squash.rdy() {
                    let _ = self.rob_squash.call(ROBSquashReq {
                        tid,
                        seqnum: sq_seq[tid],
                        bc_thread_exiting: false,
                        rob_idx: None,
                        boundary_prev: false,
                    });
                }
                // True fence form and scope only; a non-fence
                // serialize presents no MMU fence (spec 3.5).
                out.fetch_icache_fence[tid] = sq_fence[tid];
                pc[tid] = sq_pc[tid];
                status[tid] = COMMIT_STATUS_ROB_SQUASHING;
                active_sq_seq[tid] = sq_seq[tid];
                active_sq_valid[tid] = true;
                active_sq_gen[tid] = sq_rgen[tid];
                active_sq_idx[tid] = sq_ridx[tid];
                out_sq_valid[tid] = true;
                out_sq_gen[tid] = sq_rgen[tid];
                out_sq_idx[tid] = sq_ridx[tid];
                out.trap_squash[tid] = true;
                out.rename_squash[tid] = true;
                out.fetch_squash[tid] = true;
                out.fetch_icache_flush[tid] = true;
                out.decode_squash[tid] = true;
                out.rob_squashing[tid] = true;
                out.squash_seqnum[tid] = sq_seq[tid];
                out.squash_alloc_no[tid] = sq_ano[tid];
                out.squash_tail_pos[tid] = head_resp.alloc_count_per_thread[tid].wrapping_sub(1);
                out.squash_instr_rob_idx[tid] = -1;
                out.squash_boundary_prev[tid] = false;
                out.bac_commit[tid].squash = true;
                out.bac_commit[tid].pc = sq_pc[tid];
                out.bac_commit[tid].bb_idx = sq_bb[tid];
                out.bac_commit[tid].serialize_after_squash = true;
            }
            // --- Case TLBI: external invalidation squash trigger ---
            // Squash every uncommitted instruction of the thread and
            // restart fetch at the commit PC. An empty ROB completes
            // vacuously through the same squash-done report. The
            // trigger holds while a trap or serialize squash runs.
            else if status[tid] == COMMIT_STATUS_RUNNING && tlbi_pending[tid] {
                int_pending[tid] = false;
                int_cause[tid] = 0;
                tlbi_pending[tid] = false;
                tlbi_active[tid] = true;
                if self.rob_squash.rdy() {
                    let _ = self.rob_squash.call(ROBSquashReq {
                        tid,
                        seqnum: last_seq[tid],
                        bc_thread_exiting: false,
                        rob_idx: None,
                        boundary_prev: false,
                    });
                }
                status[tid] = COMMIT_STATUS_ROB_SQUASHING;
                active_sq_seq[tid] = last_seq[tid];
                active_sq_valid[tid] = true;
                active_sq_gen[tid] = head_resp.gen_per_thread[tid];
                active_sq_idx[tid] = head_resp.alloc_ptr_per_thread[tid];
                out_sq_valid[tid] = true;
                out_sq_gen[tid] = head_resp.gen_per_thread[tid];
                out_sq_idx[tid] = head_resp.alloc_ptr_per_thread[tid];
                out.trap_squash[tid] = true;
                out.rename_squash[tid] = true;
                out.fetch_squash[tid] = true;
                out.decode_squash[tid] = true;
                out.rob_squashing[tid] = true;
                out.squash_seqnum[tid] = last_seq[tid];
                out.squash_alloc_no[tid] =
                    head_resp.last_retired_alloc_no_per_thread[tid];
                out.squash_tail_pos[tid] =
                    head_resp.alloc_count_per_thread[tid].wrapping_sub(1);
                out.squash_instr_rob_idx[tid] = -1;
                out.squash_boundary_prev[tid] = false;
                out.bac_commit[tid].squash = true;
                out.bac_commit[tid].pc = pc[tid];
                out.bac_commit[tid].bb_idx = last_bb[tid];
            }
            // --- Case A/D: ROBSquashing or Running ---
            else {
                let was_squashing = status[tid] == COMMIT_STATUS_ROB_SQUASHING;
                if was_squashing {
                    int_pending[tid] = false;
                    int_cause[tid] = 0;
                    out.rob_squashing[tid] = true;
                    if head_resp.done_squashing_per_thread[tid] {
                        status[tid] = COMMIT_STATUS_RUNNING;
                        out.rob_squashing[tid] = false;
                        active_sq_seq[tid] = ProbeVal::new(!0u64);
                        active_sq_valid[tid] = false;
                        if tlbi_active[tid] {
                            tlbi_active[tid] = false;
                            if self.tlbi_squash_done.rdy() {
                                self.tlbi_squash_done.call(tid);
                            }
                        }
                    }
                }
                // D1: Check ADR-0057 per-source IEW squash slots (branch vs. LSQ; older wins).
                // Runs in both Running and ROBSquashing so a live older branch/LSQ squash
                // supersedes an in-progress younger squash walk (matches pymtl3/o3/commit_cl.py).
                let mut enacted_iew_sq = false;
                if let Some(ref iew) = iew_opt {
                    let br = iew.ic_squash_branch[tid];
                    let lsq = iew.ic_squash_lsq[tid];
                    let pick_lsq = if lsq.valid && br.valid {
                        crate::cl::types::pure::rob_tag_older(
                            lsq.rob_gen,
                            lsq.rob_idx,
                            br.rob_gen,
                            br.rob_idx,
                            max_e,
                        )
                    } else {
                        lsq.valid
                    };
                    if pick_lsq {
                        let fresp = if self.rob_find.rdy() {
                            self.rob_find.call(ROBFindReq {
                                tid,
                                seqnum: lsq.seqnum,
                                rob_idx: lsq.rob_idx,
                                rob_gen: lsq.rob_gen,
                            })
                        } else {
                            pure::empty_rob_find_resp()
                        };
                        let inc = lsq.boundary_prev;
                        let cand_bnd = if inc {
                            lsq.seqnum.wrapping_sub(1)
                        } else {
                            lsq.seqnum
                        };
                        let (cand_gen, cand_idx) = if inc {
                            crate::cl::types::pure::rob_tag_prev(lsq.rob_gen, lsq.rob_idx, max_e)
                        } else {
                            (lsq.rob_gen, lsq.rob_idx)
                        };
                        let older_ok = !was_squashing
                            || !active_sq_valid[tid]
                            || crate::cl::types::pure::rob_tag_older(
                                cand_gen,
                                cand_idx,
                                active_sq_gen[tid],
                                active_sq_idx[tid],
                                max_e,
                            );
                        if older_ok && fresp.found && fresp.inst.rob_gen == lsq.rob_gen && fresp.inst.status != 2 {
                            if self.rob_squash.rdy() {
                                let _ = self.rob_squash.call(ROBSquashReq {
                                    tid,
                                    seqnum: lsq.seqnum,
                                    bc_thread_exiting: false,
                                    rob_idx: Some(lsq.rob_idx),
                                    boundary_prev: inc,
                                });
                            }
                            if self.lsq_violation_ack.rdy() {
                                self.lsq_violation_ack.call(tid);
                            }
                            pc[tid] = lsq.next_pc;
                            status[tid] = COMMIT_STATUS_ROB_SQUASHING;
                            active_sq_seq[tid] = cand_bnd;
                            active_sq_valid[tid] = true;
                            active_sq_gen[tid] = cand_gen;
                            active_sq_idx[tid] = cand_idx;
                            out_sq_valid[tid] = true;
                            out_sq_gen[tid] = cand_gen;
                            out_sq_idx[tid] = cand_idx;
                            out.rename_squash[tid] = true;
                            out.fetch_squash[tid] = true;
                            out.decode_squash[tid] = true;
                            out.rob_squashing[tid] = true;
                            out.squash_seqnum[tid] = if inc {
                                lsq.seqnum.wrapping_sub(1)
                            } else {
                                lsq.seqnum
                            };
                            out.squash_alloc_no[tid] = if inc {
                                fresp.inst.alloc_no.wrapping_sub(1)
                            } else {
                                fresp.inst.alloc_no
                            };
                            out.squash_tail_pos[tid] = head_resp.alloc_count_per_thread[tid].wrapping_sub(1);
                            out.squash_instr_rob_idx[tid] = lsq.rob_idx as i32;
                            out.squash_boundary_prev[tid] = inc;
                            out.bac_commit[tid].squash = true;
                            out.bac_commit[tid].pc = lsq.next_pc;
                            out.bac_commit[tid].bb_idx = match fresp.inst.bb_idx {
                                Some(b) => Some(b as usize),
                                None => None,
                            };
                            enacted_iew_sq = true;
                        } else if self.lsq_violation_ack.rdy() {
                            self.lsq_violation_ack.call(tid);
                        }
                    } else if br.valid {
                        if lsq.valid && self.lsq_violation_ack.rdy() {
                            self.lsq_violation_ack.call(tid);
                        }
                        let fresp = if self.rob_find.rdy() {
                            self.rob_find.call(ROBFindReq {
                                tid,
                                seqnum: br.seqnum,
                                rob_idx: br.rob_idx,
                                rob_gen: br.rob_gen,
                            })
                        } else {
                            pure::empty_rob_find_resp()
                        };
                        let older_ok = !was_squashing
                            || !active_sq_valid[tid]
                            || crate::cl::types::pure::rob_tag_older(
                                br.rob_gen,
                                br.rob_idx,
                                active_sq_gen[tid],
                                active_sq_idx[tid],
                                max_e,
                            );
                        if older_ok && fresp.found && fresp.inst.rob_gen == br.rob_gen && fresp.inst.status != 2 {
                            if self.rob_squash.rdy() {
                                let _ = self.rob_squash.call(ROBSquashReq {
                                    tid,
                                    seqnum: br.seqnum,
                                    bc_thread_exiting: false,
                                    rob_idx: Some(br.rob_idx),
                                    boundary_prev: false,
                                });
                            }
                            pc[tid] = br.next_pc;
                            status[tid] = COMMIT_STATUS_ROB_SQUASHING;
                            active_sq_seq[tid] = br.seqnum;
                            active_sq_valid[tid] = true;
                            active_sq_gen[tid] = br.rob_gen;
                            active_sq_idx[tid] = br.rob_idx;
                            out_sq_valid[tid] = true;
                            out_sq_gen[tid] = br.rob_gen;
                            out_sq_idx[tid] = br.rob_idx;
                            out.rename_squash[tid] = true;
                            out.fetch_squash[tid] = true;
                            out.decode_squash[tid] = true;
                            out.rob_squashing[tid] = true;
                            out.squash_seqnum[tid] = br.seqnum;
                            out.squash_alloc_no[tid] = fresp.inst.alloc_no;
                            out.squash_tail_pos[tid] = head_resp.alloc_count_per_thread[tid].wrapping_sub(1);
                            out.squash_instr_rob_idx[tid] = br.rob_idx as i32;
                            out.squash_boundary_prev[tid] = false;
                            out.bac_commit[tid].squash = true;
                            out.bac_commit[tid].mispredict = true;
                            out.bac_commit[tid].pc = br.next_pc;
                            out.bac_commit[tid].misp_pc = fresp.inst.pc;
                            out.bac_commit[tid].branch_taken = br.branch_taken;
                            out.bac_commit[tid].misp_branch_type =
                                pure::branch_type_from_u8(fresp.inst.branch_type);
                            out.bac_commit[tid].misp_is_uncond = fresp.inst.is_uncond;
                            out.bac_commit[tid].misp_inst_size_bytes = fresp.inst.inst_size;
                            out.bac_commit[tid].bb_idx = match fresp.inst.bb_idx {
                                Some(b) => Some(b as usize),
                                None => None,
                            };
                            enacted_iew_sq = true;
                        }
                    }
                }

                // D2: Normal ROB head-batch retirement (up to CMT_W instructions).
                // Note: an eligible interrupt must also be taken when the ROB is empty
                // (e.g., right after a serialize_after CSR write that enabled MIE), because
                // FetchCL pauses new requests while `fetch_interrupt_pending` is asserted.
                let mut took_interrupt = false;
                let head_is_squashed = head_resp.head_valid && head_resp.head_inst.status == 2;
                if !was_squashing && !enacted_iew_sq && !head_is_squashed && self.state_int_pending[tid] {
                    let cur_priv = if self.csr_read.rdy() {
                        self.csr_read.call((tid, MISCREG_PRV_KEY)) as u8
                    } else {
                        3
                    };
                    let cur_mstatus = if self.csr_read.rdy() {
                        self.csr_read.call((tid, CSR_MSTATUS))
                    } else {
                        0
                    };
                    let medeleg = if self.csr_read.rdy() {
                        self.csr_read.call((tid, CSR_MEDELEG))
                    } else {
                        0
                    };
                    let mideleg = if self.csr_read.rdy() {
                        self.csr_read.call((tid, CSR_MIDELEG))
                    } else {
                        0
                    };
                    let mtvec = if self.csr_read.rdy() {
                        self.csr_read.call((tid, CSR_MTVEC))
                    } else {
                        0
                    };
                    let stvec = if self.csr_read.rdy() {
                        self.csr_read.call((tid, CSR_STVEC))
                    } else {
                        0
                    };
                    let epc = if head_resp.head_valid {
                        head_resp.head_inst.pc
                    } else {
                        pc[tid]
                    };
                    let (tu, target_pc) = pure::build_trap_entry(
                        self.state_int_cause[tid],
                        true,
                        epc,
                        0,
                        cur_priv,
                        cur_mstatus,
                        medeleg,
                        mideleg,
                        mtvec,
                        stvec,
                    );
                    trap_upd[tid] = tu;
                    trap_pc[tid] = target_pc;
                    if head_resp.head_valid {
                        let h0 = head_resp.head_inst;
                        trap_has_rob[tid] = true;
                        trap_ridx[tid] = h0.rob_idx;
                        trap_rgen[tid] = h0.rob_gen;
                        trap_ano[tid] = h0.alloc_no;
                        trap_bb[tid] = match h0.bb_idx {
                            Some(b) => Some(b as usize),
                            None => None,
                        };
                    } else {
                        trap_has_rob[tid] = false;
                        trap_ridx[tid] = 0;
                        trap_rgen[tid] = 0;
                        trap_ano[tid] = head_resp.last_retired_alloc_no_per_thread[tid];
                        trap_bb[tid] = last_bb[tid];
                    }
                    trap_cnt[tid] = self.trap_latency;
                    status[tid] = COMMIT_STATUS_TRAP_PENDING;
                    int_pending[tid] = false;
                    int_cause[tid] = 0;
                    took_interrupt = true;
                } else if !was_squashing && !enacted_iew_sq && head_resp.head_valid {
                    let h0 = head_resp.head_inst;
                    if h0.status == 2 {
                        // Drain squashed head entries without counting toward minstret.
                        if self.rob_retire.rdy() {
                            let _ = self.rob_retire.call(ROBRetireReq {
                                tid,
                                count: CMT_W,
                                squashed_only: true,
                            });
                        }
                    } else if (h0.strictly_ordered || h0.is_load || h0.is_sc) && !h0.can_commit && self.lsq_non_spec_release.rdy() {
                        self.lsq_non_spec_release.call(h0.rob_idx);
                    } else if h0.can_commit && h0.fault.fault_valid {
                        // Precise trap or return-from-trap (fault_code == 0) at ROB head.
                        if h0.fault.fault_code == 0 {
                            trap_upd[tid] = pure::build_return_updates(&h0);
                            trap_pc[tid] = h0.fault.fault_addr;
                        } else {
                            let cur_priv = if self.csr_read.rdy() {
                                self.csr_read.call((tid, MISCREG_PRV_KEY)) as u8
                            } else {
                                3
                            };
                            let cur_mstatus = if self.csr_read.rdy() {
                                self.csr_read.call((tid, CSR_MSTATUS))
                            } else {
                                0
                            };
                            let medeleg = if self.csr_read.rdy() {
                                self.csr_read.call((tid, CSR_MEDELEG))
                            } else {
                                0
                            };
                            let mideleg = if self.csr_read.rdy() {
                                self.csr_read.call((tid, CSR_MIDELEG))
                            } else {
                                0
                            };
                            let mtvec = if self.csr_read.rdy() {
                                self.csr_read.call((tid, CSR_MTVEC))
                            } else {
                                0
                            };
                            let stvec = if self.csr_read.rdy() {
                                self.csr_read.call((tid, CSR_STVEC))
                            } else {
                                0
                            };
                            let (tu, target_pc) = pure::build_trap_entry(
                                h0.fault.fault_code as u8,
                                false,
                                h0.pc,
                                h0.fault.fault_addr,
                                cur_priv,
                                cur_mstatus,
                                medeleg,
                                mideleg,
                                mtvec,
                                stvec,
                            );
                            trap_upd[tid] = tu;
                            trap_pc[tid] = target_pc;
                        }
                        trap_has_rob[tid] = true;
                        trap_ridx[tid] = h0.rob_idx;
                        trap_rgen[tid] = h0.rob_gen;
                        trap_ano[tid] = h0.alloc_no;
                        trap_bb[tid] = match h0.bb_idx {
                            Some(b) => Some(b as usize),
                            None => None,
                        };
                        trap_cnt[tid] = self.trap_latency;
                        status[tid] = COMMIT_STATUS_TRAP_PENDING;
                    } else if h0.can_commit {
                        let mut rmap_req = pure::empty_rmap_req();
                        let mut retire_cnt = 0usize;
                        let mut max_load_ano: Option<i64> = None;
                        let mut any_fp = false;
                        let mut any_vec = false;
                        let mut norm_tu = TRAP_UPDATE_EMPTY;
                        let mut any_norm_tu = false;
                        let mut hit_ser_after = false;
                        let mut last_inst = h0;

                        let mut i = 0;
                        while i < CMT_W {
                            if !head_resp.head_batch_valid[i] {
                                break;
                            }
                            let inst = head_resp.head_batch_insts[i];
                            if inst.status == 2 || !inst.can_commit || inst.fault.fault_valid {
                                break;
                            }
                            pure::append_rmap_dests(&mut rmap_req, &inst);
                            if pure::inst_writes_fp(&inst) {
                                any_fp = true;
                            }
                            if pure::inst_writes_vec(&inst) {
                                any_vec = true;
                            }
                            if let Some(m) = inst.trap_mstatus {
                                norm_tu.values[TRAP_IDX_MSTATUS] = m;
                                norm_tu.present[TRAP_IDX_MSTATUS] = true;
                                any_norm_tu = true;
                            }
                            if let Some(v) = inst.trap_vl {
                                norm_tu.values[TRAP_IDX_VL] = v;
                                norm_tu.present[TRAP_IDX_VL] = true;
                                any_norm_tu = true;
                            }
                            if let Some(vt) = inst.trap_vtype {
                                norm_tu.values[TRAP_IDX_VTYPE] = vt;
                                norm_tu.present[TRAP_IDX_VTYPE] = true;
                                any_norm_tu = true;
                            }
                            if let Some(vc) = inst.trap_vcsr {
                                norm_tu.values[TRAP_IDX_VCSR] = if (vc & 0x8) != 0 {
                                    vc
                                } else if norm_tu.present[TRAP_IDX_VCSR] {
                                    norm_tu.values[TRAP_IDX_VCSR] | (vc & 0x1)
                                } else {
                                    vc
                                };
                                norm_tu.present[TRAP_IDX_VCSR] = true;
                                any_norm_tu = true;
                            }
                            if inst.is_load {
                                perf_ld = perf_ld.wrapping_add(1);
                                if inst.is_lr {
                                    perf_lr = perf_lr.wrapping_add(1);
                                }
                                max_load_ano = Some(inst.alloc_no);
                            }
                            if inst.is_store {
                                perf_st = perf_st.wrapping_add(1);
                                if inst.is_sc {
                                    perf_sc = perf_sc.wrapping_add(1);
                                }
                            }
                            if !self.trace_capture_retire.is_empty() && trace_ret_batch.count < 8 {
                                trace_ret_batch.items[trace_ret_batch.count] = TraceCaptureRetire {
                                    valid: true,
                                    tid: tid as u8,
                                    rob_tag: inst.rob_idx as u16,
                                    is_last_uop: inst.is_last_uop,
                                    success: true,
                                    fault: false,
                                    branch_taken: false,
                                    actual_target: inst.pc.wrapping_add(inst.inst_size as u64),
                                };
                                trace_ret_batch.count = trace_ret_batch.count.wrapping_add(1);
                            }
                            last_inst = inst;
                            retire_cnt = retire_cnt.wrapping_add(1);
                            if inst.serialize_after {
                                hit_ser_after = true;
                                break;
                            }
                            i += 1;
                        }

                        if retire_cnt > 0 {
                            let mut freed_ckpt_mask = 0u64;
                            if self.rob_retire.rdy() {
                                let ret_resp = self.rob_retire.call(ROBRetireReq {
                                    tid,
                                    count: retire_cnt,
                                    squashed_only: false,
                                });
                                freed_ckpt_mask = ret_resp.freed_ckpt_mask;
                            }
                            rmap_req.freed_ckpt_mask = freed_ckpt_mask;
                            if (rmap_req.valid || freed_ckpt_mask != 0) && self.cmt_rmap_req.rdy() {
                                let rm_resp = self.cmt_rmap_req.call((rmap_req, tid));
                                if rmap_req.valid {
                                    let mut k = 0;
                                    while k < rmap_req.count && k < RMAP_COMMIT_WIDTH {
                                        if fl_n < ALLOC_WIDTH {
                                            fl_req.valid[fl_n] = true;
                                            fl_req.phys_reg[fl_n] = rm_resp.old_phys_reg[k];
                                            fl_n = fl_n.wrapping_add(1);
                                        }
                                        k += 1;
                                    }
                                }
                            }
                            if any_vec && !norm_tu.present[TRAP_IDX_MSTATUS] && self.csr_read.rdy() {
                                let cur_m = self.csr_read.call((tid, CSR_MSTATUS));
                                norm_tu.values[TRAP_IDX_MSTATUS] = cur_m | 0x600u64 | (1u64 << 63);
                                norm_tu.present[TRAP_IDX_MSTATUS] = true;
                                any_norm_tu = true;
                            }
                            if any_fp && self.csr_fp_dirty.rdy() {
                                self.csr_fp_dirty.call(tid);
                            }
                            if any_norm_tu && self.csr_trap_write.rdy() {
                                self.csr_trap_write.call((tid, norm_tu));
                            }
                            if let Some(lano) = max_load_ano {
                                if self.lsq_commit_loads.rdy() {
                                    self.lsq_commit_loads.call(LQCommitLoadsReq {
                                        tid,
                                        up_to_alloc_no: lano,
                                    });
                                }
                            }
                            if self.lsq_commit_stores.rdy() {
                                self.lsq_commit_stores.call(SQCommitStoresReq {
                                    tid,
                                    up_to_alloc_no: last_inst.alloc_no,
                                });
                            }
                            let mut arch_retire_cnt = 0u64;
                            let mut ri = 0usize;
                            while ri < retire_cnt && ri < CMT_W {
                                if head_resp.head_batch_insts[ri].is_last_uop {
                                    arch_retire_cnt = arch_retire_cnt.wrapping_add(1);
                                }
                                ri += 1;
                            }
                            let next_pc = if last_inst.is_last_uop {
                                last_inst.pc.wrapping_add(last_inst.inst_size as u64)
                            } else {
                                last_inst.pc
                            };
                            pc[tid] = next_pc;
                            last_seq[tid] = last_inst.seqnum;
                            inst_cnt[tid] = inst_cnt[tid].wrapping_add(arch_retire_cnt);
                            let cmt_bb = match last_inst.bb_idx {
                                Some(b) => Some(b as usize),
                                None => None,
                            };
                            out.bac_commit[tid].commit_bb_idx = cmt_bb;
                            if cmt_bb.is_some() {
                                last_bb[tid] = cmt_bb;
                            }

                            if hit_ser_after {
                                sq_seq[tid] = last_inst.seqnum;
                                sq_pc[tid] = next_pc;
                                sq_ridx[tid] = last_inst.rob_idx;
                                sq_rgen[tid] = last_inst.rob_gen;
                                sq_ano[tid] = last_inst.alloc_no;
                                sq_bb[tid] = match last_inst.bb_idx {
                                    Some(b) => Some(b as usize),
                                    None => None,
                                };
                                sq_fence[tid] = last_inst.mmu_fence;
                                status[tid] = COMMIT_STATUS_SQUASH_AFTER_PENDING;
                            }
                        }
                    }
                }

                // D3: Refresh registered 1-cycle interrupt eligibility latch for next cycle.
                if !enacted_iew_sq && !took_interrupt && status[tid] == COMMIT_STATUS_RUNNING {
                    if self.csr_read.rdy() {
                        let mip = self.csr_read.call((tid, CSR_MIP));
                        let mie = self.csr_read.call((tid, CSR_MIE));
                        let mstatus = self.csr_read.call((tid, CSR_MSTATUS));
                        let mideleg = self.csr_read.call((tid, CSR_MIDELEG));
                        let cur_priv = self.csr_read.call((tid, MISCREG_PRV_KEY)) as u8;
                        let cause = pure::compute_eligible_interrupt(
                            mip, mie, mstatus, mideleg, cur_priv,
                        );
                        int_pending[tid] = cause != 0;
                        int_cause[tid] = cause;
                    }
                } else {
                    int_pending[tid] = false;
                    int_cause[tid] = 0;
                }
            }

            // Drain FIP ring buffer into remaining FreeList free slots.
            while fl_n < ALLOC_WIDTH && fip_cnt[tid] > 0 {
                fl_req.valid[fl_n] = true;
                fl_req.phys_reg[fl_n] = fip_data[tid][fip_head[tid]];
                fip_head[tid] = fip_head[tid].wrapping_add(1) % FIP_DEPTH;
                fip_cnt[tid] = fip_cnt[tid].wrapping_sub(1);
                fl_n = fl_n.wrapping_add(1);
            }
            if fl_n > 0 && self.cmt_fl_req.rdy() {
                self.cmt_fl_req.call(fl_req);
            }

            out.fetch_interrupt_pending[tid] = int_pending[tid];
            out.fetch_trap_pending[tid] = status[tid] == COMMIT_STATUS_TRAP_PENDING;
            out.commit_pc[tid] = pc[tid];
            out.last_committed_seqnum[tid] = last_seq[tid];
            tid += 1;
        }

        if let Some(iew) = iew_opt {
            let mut slot = 0;
            while slot < crate::cl::params::ISSUE_WIDTH_BRANCH {
                if let Some(event) = iew.branch_resolves[slot] {
                    let tid = event.tid;
                    let max_e = thread_max_e[tid];
                    let entry = self.rob_find.call(ROBFindReq {
                        tid,
                        seqnum: event.seqnum,
                        rob_idx: event.rob_idx,
                        rob_gen: event.rob_gen,
                    });
                    if entry.found && entry.inst.rob_gen == event.rob_gen && entry.inst.status != 2
                        && !entry.inst.fault.fault_valid
                        && (!out.rob_squashing[tid]
                            || (out_sq_valid[tid]
                                && crate::cl::types::pure::rob_tag_older_or_eq(
                                    event.rob_gen,
                                    event.rob_idx,
                                    out_sq_gen[tid],
                                    out_sq_idx[tid],
                                    max_e,
                                ))
                            || (!out.fetch_squash[tid]
                                && active_sq_valid[tid]
                                && crate::cl::types::pure::rob_tag_older_or_eq(
                                    event.rob_gen,
                                    event.rob_idx,
                                    active_sq_gen[tid],
                                    active_sq_idx[tid],
                                    max_e,
                                )))
                    {
                        let inst = entry.inst;
                        let kind = pure::branch_type_from_u8(inst.branch_type);
                        let squash = out.bac_commit[tid].squash;
                        if kind != crate::cl::types::BranchType::NoBranch
                            && (!squash || inst.alloc_no <= out.squash_alloc_no[tid])
                        {
                            let Some(row) = inst.bb_idx else {
                                panic!("Commit branch resolve has no row anchor");
                            };
                            let resolve = BranchResolve {
                                tid,
                                rob_idx: event.rob_idx,
                                alloc_no: inst.alloc_no,
                                bb_idx: row as usize,
                                pc: inst.pc,
                                inst_size: (inst.inst_size == 4) as u8,
                                taken: event.taken,
                                target: event.target,
                                branch_type: kind,
                                is_uncond: inst.is_uncond,
                                mispredict: event.mispredict,
                            };
                            if squash && out.bac_commit[tid].mispredict
                                && inst.alloc_no == out.squash_alloc_no[tid]
                            {
                                out.train_companion[tid] = Some(resolve);
                            } else {
                                out.train_presentation[slot] = Some(resolve);
                            }
                        }
                    }
                }
                slot += 1;
            }
        }

        if self.commit_out.rdy() {
            self.commit_out.call(out);
        }
        if !self.trace_capture_retire.is_empty() && trace_ret_batch.count > 0 {
            let ret_port = 0usize;
            if self.trace_capture_retire[ret_port].rdy() {
                self.trace_capture_retire[ret_port].call(trace_ret_batch);
            }
        }
        if !self.trace_capture_squash.is_empty() {
            let mut sq_tid_opt: Option<usize> = None;
            let mut st = 0usize;
            while st < NT {
                if out.fetch_squash[st] || out.bac_commit[st].squash {
                    sq_tid_opt = Some(st);
                    break;
                }
                st = st.wrapping_add(1);
            }
            if let Some(sq_t) = sq_tid_opt {
                let sq_port = 0usize;
                if self.trace_capture_squash[sq_port].rdy() {
                    self.trace_capture_squash[sq_port].call(sq_t);
                }
            }
        }

        self.next_step.set(CommitStepDelta {
            status,
            pc,
            last_committed_seqnum: last_seq,
            last_committed_bb_idx: last_bb,
            committed_inst_count: inst_cnt,
            trap_count: trap_cnt,
            trap_pc,
            trap_updates: trap_upd,
            trap_has_rob,
            trap_rob_idx: trap_ridx,
            trap_rob_gen: trap_rgen,
            trap_alloc_no: trap_ano,
            trap_bb_idx: trap_bb,
            int_pending,
            int_cause,
            sq_after_seqnum: sq_seq,
            active_squash_seqnum: active_sq_seq,
            active_squash_valid: active_sq_valid,
            active_squash_rob_gen: active_sq_gen,
            active_squash_rob_idx: active_sq_idx,
            sq_after_pc: sq_pc,
            sq_after_rob_idx: sq_ridx,
            sq_after_rob_gen: sq_rgen,
            sq_after_alloc_no: sq_ano,
            sq_after_bb_idx: sq_bb,
            sq_after_fence: sq_fence,
            tlbi_squash_pending: tlbi_pending,
            tlbi_squash_active: tlbi_active,
            fip_data,
            fip_head,
            fip_tail,
            fip_count: fip_cnt,
            perf_loads: perf_ld,
            perf_lr,
            perf_stores: perf_st,
            perf_sc,
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        if let Some(d) = self.next_step.try_consume() {
            self.state_commit_status = d.status;
            self.state_pc = d.pc;
            self.state_last_committed_seqnum = d.last_committed_seqnum;
            self.state_last_committed_bb_idx = d.last_committed_bb_idx;
            self.state_committed_inst_count = d.committed_inst_count;
            self.state_trap_count = d.trap_count;
            self.state_trap_pc = d.trap_pc;
            self.state_trap_updates = d.trap_updates;
            self.state_trap_has_rob = d.trap_has_rob;
            self.state_trap_rob_idx = d.trap_rob_idx;
            self.state_trap_rob_gen = d.trap_rob_gen;
            self.state_trap_alloc_no = d.trap_alloc_no;
            self.state_trap_bb_idx = d.trap_bb_idx;
            self.state_int_pending = d.int_pending;
            self.state_int_cause = d.int_cause;
            self.state_sq_after_seqnum = d.sq_after_seqnum;
            self.state_active_squash_seqnum = d.active_squash_seqnum;
            self.state_active_squash_valid = d.active_squash_valid;
            self.state_active_squash_rob_gen = d.active_squash_rob_gen;
            self.state_active_squash_rob_idx = d.active_squash_rob_idx;
            self.state_sq_after_pc = d.sq_after_pc;
            self.state_sq_after_rob_idx = d.sq_after_rob_idx;
            self.state_sq_after_rob_gen = d.sq_after_rob_gen;
            self.state_sq_after_alloc_no = d.sq_after_alloc_no;
            self.state_sq_after_bb_idx = d.sq_after_bb_idx;
            self.state_sq_after_fence = d.sq_after_fence;
            self.state_tlbi_squash_pending = d.tlbi_squash_pending;
            self.state_tlbi_squash_active = d.tlbi_squash_active;
            self.state_fip_data = d.fip_data;
            self.state_fip_head = d.fip_head;
            self.state_fip_tail = d.fip_tail;
            self.state_fip_count = d.fip_count;
            probe!(self.state_perf_loads += d.perf_loads);
            probe!(self.state_perf_lr += d.perf_lr);
            probe!(self.state_perf_stores += d.perf_stores);
            probe!(self.state_perf_sc += d.perf_sc);
        }
    }
}
