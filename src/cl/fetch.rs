//! FetchCL + PerThreadFetchCL: Decoupled front-end Fetch stage (FE-1 slice 1 dual lanes;
//! ADR-0052 D13/D14/D16/D17,
//! #129 persistent I-cache request hold, Q12 fence.i flush), converted from
//! `fetch_cl.py` and `per_thread_fetch_cl.py`.
//!
//! Architecture & invariants:
//! - Per-thread two-stage fetch-window assembler (`AB0`/`AB1`, each holding one
//!   `FT_SIZE` = 32B window + `FetchTargetStamp`) driven by a 2-byte granule pointer
//!   `ptr` (`-1` = un-seated). Handles 16-bit RVC, 32-bit base, and `AB0`->`AB1`
//!   cross-window straddling instructions without a merge register.
//! - Prefetch Data Buffer (PDB) ledger per thread (`PDB_FREE` / `PDB_ALLOCATED` /
//!   `PDB_DATA_VALID` / `PDB_DISCARDED`) tracking outstanding I-cache window requests;
//!   `ftq_pop_head` is raised on stage fill (ADR-0052 D13 ruling 3).
//! - ADR-0052 D17 assembly seal: synchronous fetch faults (I-cache fault or
//!   `misa.C == 0` misaligned fetch) emit one faulting `DynInstFetchDecode` and seal
//!   the thread until squash or reset.
//! - Persistent `#129` I-cache request hold + Q12 `fence.i` `icache_flush` raise.
//! - Commit and Decode squashes cancel a Fetch resteer before cleanup.
//! - Spec Change 7 pull-model drain (`decode_drain_sel` + `get_fd_tid_not_empty`)
//!   assigning monotonically increasing global `seqnum` (starting at 1).

use crate::cl::ftq::{FTQConfirmedHeadView, FTQPresentation, FTQTokenPresentation, PopHeadCountReq};
use crate::cl::trace_directory::{TraceContextId, TraceDualLookupReq, TraceDualLookupResp, TraceLookupLaneReq, TRACE_DUAL_LOOKUP_REQ_EMPTY};
use crate::cl::trace_confidence::{TctRetryIncReq, TctSwitchDecision};
use crate::cl::types::TctFeedbackBundle;
use crate::cl::icache_v2::FetchReqLanes;
use crate::cl::params::{
    CACHE_BLK_SIZE, FETCH_PDB_ENTRIES, FETCH_QUEUE_DEPTH, FT_SIZE, MAX_FETCH_REQ_PER_CYCLE,
    MAX_THREADS, MAX_WIDTH, TRACE_ENABLE_DEFAULT,
};
use crate::cl::types::{
    DecodeDrainSelReq, DecodeSquashToFetchReq, DynInstFetchDecode, FTQHeadEntry, FetchBackwardCtrl,
    FetchResteerReq, FetchTargetStamp, FetchToDecodeReq, FetchToICacheReq, FtToken,
    ICacheCheckStatus, ICacheFlushReq, ICacheLineRef, ICacheToFetchResp, TctHintBundle, TermKind, TraceCtx,
    VMContext, DYN_INST_FD_EMPTY, FETCH_TARGET_STAMP_EMPTY, FETCH_TO_ICACHE_REQ_EMPTY,
    FLUSH_INVALIDATE_ALL, FT_TOKEN_EMPTY, ICACHE_FLUSH_REQ_EMPTY, ICACHE_LINE_REF_ALL,
    ICACHE_LINE_REF_EMPTY,
    TCT_HINT_BUNDLE_EMPTY, VM_CONTEXT_M_BARE,
};
use ratchet::{
    cl_component, cl_impl, probe, Bits, Caller, ClTrace, Pending, PendingBatch, ProbeState, ProbeVal,
};

pub const FETCH_STATUS_RUNNING: u8 = 0;
pub const FETCH_STATUS_IDLE: u8 = 1;
pub const FETCH_STATUS_SQUASHING: u8 = 2;
pub const FETCH_STATUS_TRAP_PENDING: u8 = 5;
pub const FETCH_STATUS_ICACHE_ACCESS_COMPLETE: u8 = 10;

pub const PDB_FREE: u8 = 0;
pub const PDB_ALLOCATED: u8 = 1;
pub const PDB_DATA_VALID: u8 = 2;
pub const PDB_DISCARDED: u8 = 3;
pub const PDB_REISSUE_DATA: u8 = 4;

const WINDOW_GRANULES: usize = FT_SIZE / 2; // 16 granules of 2 bytes

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PdbEntry {
    pub state: u8,
    pub vaddr: u64,
    pub vctx_sig: u64,
    pub vctx: VMContext,
    pub next: usize,
    pub data: Bits<512>,
    pub fault: u16,
    pub fault_addr: u64,
    pub fault_addr2: u64,
    pub fault_inst: u64,
    pub stamp: FetchTargetStamp,
    pub token: FtToken,
    pub trace_hit: bool,
    pub from_trace: bool,
    pub trace_line_ref: ICacheLineRef,
    pub tct_hint: TctHintBundle,
}

pub const PDB_ENTRY_EMPTY: PdbEntry = PdbEntry {
    state: PDB_FREE,
    vaddr: 0,
    vctx_sig: 0,
    vctx: VM_CONTEXT_M_BARE,
    next: 0,
    data: Bits::<512>::ZERO,
    fault: 0,
    fault_addr: 0,
    fault_addr2: 0,
    fault_inst: 0,
    stamp: FETCH_TARGET_STAMP_EMPTY,
    token: FT_TOKEN_EMPTY,
    trace_hit: false,
    from_trace: false,
    trace_line_ref: ICACHE_LINE_REF_EMPTY,
    tct_hint: TCT_HINT_BUNDLE_EMPTY,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct AssembleStage {
    pub valid: bool,
    pub pc: u64,
    pub data: Bits<512>,
    pub fault: u16,
    pub fault_addr: u64,
    pub fault_addr2: u64,
    pub fault_inst: u64,
    pub stamp: FetchTargetStamp,
    pub from_trace: bool,
    pub line_ref: ICacheLineRef,
    pub trace_ctx: TraceCtx,
}

pub const ASSEMBLE_STAGE_EMPTY: AssembleStage = AssembleStage {
    valid: false,
    pc: 0,
    data: Bits::<512>::ZERO,
    fault: 0,
    fault_addr: 0,
    fault_addr2: 0,
    fault_inst: 0,
    stamp: FETCH_TARGET_STAMP_EMPTY,
    from_trace: false,
    line_ref: ICACHE_LINE_REF_EMPTY,
    trace_ctx: crate::cl::types::TRACE_CTX_EMPTY,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct ResteerOperands {
    tid: usize,
    pc: u64,
    addend: u64,
    bb_idx: Option<usize>,
    clear_key: Option<u64>,
    cause_slot: Option<usize>,
}

#[derive(Clone, Copy, Debug, ClTrace)]
struct FetchStepDelta<const NT: usize, const FQ_CAP: usize, const PDB_CAP: usize> {
    seq_num_counter: ProbeVal<u64>,
    rr_ptr: usize,
    held_drain_len: usize,
    status: [u8; NT],
    ptr: [i32; NT],
    assembly_sealed: [bool; NT],
    peek_rearm: [bool; NT],
    in_trace_mode: [bool; NT],
    interrupt_pending: [bool; NT],
    trap_pending: [bool; NT],
    stages: [[AssembleStage; 2]; NT],
    pdb: [[PdbEntry; PDB_CAP]; NT],
    pdb_head: [usize; NT],
    pdb_tail: [usize; NT],
    pdb_count: [usize; NT],
    pdb_free_head: [usize; NT],
    fq_data: [[DynInstFetchDecode; FQ_CAP]; NT],
    fq_head: [usize; NT],
    fq_count: [usize; NT],
    resteer: Option<ResteerOperands>,
    held_icache_req_count: usize,
    held_icache_reqs: [FetchToICacheReq; 2],
    held_flush_valid: bool,
    held_flush: ICacheFlushReq,
    perf_pdb_allocs: u64,
    perf_ab_fills: u64,
    perf_straddle_emitted: u64,
    perf_fault_seal_cycles: u64,
    perf_check_only_sent: u64,
    perf_check_hits: u64,
    perf_check_misses: u64,
    perf_line_ref_revokes: u64,
}

#[derive(Clone, Copy)]
struct WalkCandidate {
    opcode: u32,
    size: u8,
    key_slot: usize,
    branch_type: crate::cl::types::BranchType,
    is_call: bool,
    is_return: bool,
    addend: Option<u64>,
    clear: bool,
    fault: u64,
    straddled: bool,
    wait: bool,
    replay: bool,
    stop: bool,
}

const WALK_CANDIDATE_EMPTY: WalkCandidate = WalkCandidate {
    opcode: 0,
    size: 2,
    key_slot: 0,
    branch_type: crate::cl::types::BranchType::NoBranch,
    is_call: false,
    is_return: false,
    addend: None,
    clear: false,
    fault: 0,
    straddled: false,
    wait: false,
    replay: false,
    stop: false,
};

#[ratchet::cl_pure]
pub mod pure {
    use super::{
        AssembleStage, PdbEntry, WalkCandidate, PDB_ENTRY_EMPTY, WALK_CANDIDATE_EMPTY,
        WINDOW_GRANULES,
    };
    use crate::cl::params::FT_SIZE;
    use crate::cl::types::{
        BranchType, DynInstFetchDecode, FTQHeadEntry, FetchTargetStamp, FetchToICacheReq, TermKind, VMContext,
        DYN_INST_FD_EMPTY, FETCH_TARGET_STAMP_EMPTY, FETCH_TO_ICACHE_REQ_EMPTY,
    };
    use ratchet::Bits;

    /// Narrow RV64 control pre-decode. The addend is present only for direct control.
    pub fn predecode_control(mach: u32) -> (BranchType, bool, bool, Option<u64>) {
        let rd = mach.wrapping_shr(7) & 0x1f;
        let rs1 = mach.wrapping_shr(15) & 0x1f;
        let funct3 = mach.wrapping_shr(12) & 7;
        if mach & 3 == 3 {
            let call = rd == 1 || rd == 5;
            let rs1_link = rs1 == 1 || rs1 == 5;
            match mach & 0x7f {
                0x6f => {
                    let kind = if call { BranchType::CallDirect } else { BranchType::DirectUncond };
                    return (kind, call, false, Some(crate::cl::decode::pure::extract_jal_imm(mach) as u64));
                }
                0x63 if funct3 < 2 || funct3 >= 4 => {
                    return (BranchType::DirectCond, false, false, Some(crate::cl::decode::pure::extract_branch_imm(mach) as u64));
                }
                0x67 if funct3 == 0 => {
                    let ret = rs1_link && (!call || rd != rs1);
                    let kind = if ret {
                        BranchType::Return
                    } else if call {
                        BranchType::CallIndirect
                    } else {
                        BranchType::IndirectUncond
                    };
                    return (kind, call, ret, None);
                }
                _ => {}
            }
        } else {
            match (mach & 3, mach.wrapping_shr(13) & 7) {
                (1, 5) => {
                    return (BranchType::DirectUncond, false, false, Some(crate::cl::decode::pure::extract_c_j_imm(mach) as u64));
                }
                (1, 6 | 7) => {
                    return (BranchType::DirectCond, false, false, Some(crate::cl::decode::pure::extract_c_bnez_imm(mach) as u64));
                }
                (2, 4) if rd != 0 && mach & 0x7c == 0 => {
                    let call = mach & 0x1000 != 0;
                    let ret = rd == 5 || (!call && rd == 1);
                    let kind = if ret {
                        BranchType::Return
                    } else if call {
                        BranchType::CallIndirect
                    } else {
                        BranchType::IndirectUncond
                    };
                    return (kind, call, ret, None);
                }
                _ => {}
            }
        }
        (BranchType::NoBranch, false, false, None)
    }

    /// Prefix of unary transforms. A narrow preceding parcel forces the
    /// next position to be a start. A wide one flips the preceding start.
    pub fn instruction_starts(wide: u16, first: usize) -> u16 {
        let all_slots = u16::MAX;
        let mut zero = all_slots.wrapping_shl(first as u32);
        let mut one = (zero & !wide.wrapping_shl(1)) | 1u16.wrapping_shl(first as u32);
        let mut distance = 1;
        while distance < WINDOW_GRANULES {
            let active = all_slots.wrapping_shl(distance as u32);
            let prior_zero = zero.wrapping_shl(distance as u32);
            let prior_one = one.wrapping_shl(distance as u32);
            let next_zero = (zero & !active) | (((one & prior_zero) | (zero & !prior_zero)) & active);
            one = (one & !active) | (((one & prior_one) | (zero & !prior_one)) & active);
            zero = next_zero;
            distance = distance.wrapping_mul(2);
        }
        zero
    }

    pub(super) fn walk_candidate(
        ab0: AssembleStage,
        ab1: AssembleStage,
        term: usize,
        g: usize,
        compressed: bool,
    ) -> WalkCandidate {
        let mut out = WALK_CANDIDATE_EMPTY;
        out.key_slot = g;
        let pc = ab0.pc.wrapping_add((g as u64).wrapping_mul(2));
        if !compressed && pc & 3 == 2 {
            out.fault = crate::cl::types::FAULT_MISALIGNED_FETCH;
            out.stop = true;
            return out;
        }

        let low = read_hw(ab0.data, g);
        out.opcode = low as u32;
        if low & 3 == 3 {
            out.size = 4;
            if ab0.stamp.term_kind == TermKind::Taken && g == term {
                out.replay = true;
                out.stop = true;
                out.clear = true;
                return out;
            }
            let upper = g.wrapping_add(1);
            let high = if upper < WINDOW_GRANULES {
                out.key_slot = upper;
                read_hw(ab0.data, upper)
            } else {
                if !ab1.valid || !ab1.stamp.valid || ab1.pc != pc.wrapping_add(2)
                    || ab1.stamp.start_pc != ab1.pc
                {
                    out.wait = true;
                    out.stop = true;
                    return out;
                }
                out.key_slot = 0;
                out.straddled = true;
                if ab1.fault != 0 {
                    out.fault = ab1.fault as u64;
                    out.stop = true;
                    return out;
                }
                read_hw(ab1.data, 0)
            };
            out.opcode |= (high as u32).wrapping_shl(16);
        }
        let stamp = if out.straddled { ab1.stamp } else { ab0.stamp };
        let boundary = if out.straddled { terminal_granule(&stamp) } else { term };
        let exit = stamp.term_kind == TermKind::Taken && out.key_slot == boundary;
        let member = stamp.slots_valid.wrapping_shr(out.key_slot as u32) & 1 != 0;
        let (branch_type, call, ret, immediate) = predecode_control(out.opcode);
        out.branch_type = branch_type;
        out.is_call = call;
        out.is_return = ret;
        if exit && branch_type == BranchType::NoBranch {
            out.addend = Some(out.size as u64);
            out.clear = true;
        } else if !member && !exit {
            out.addend = immediate;
        }
        out.stop = out.straddled || out.key_slot >= term || out.addend.is_some();
        out
    }

    pub(super) fn free_pdb_entry(next: usize) -> PdbEntry {
        PdbEntry { next, ..PDB_ENTRY_EMPTY }
    }

    pub fn window_base_of(vaddr: u64) -> u64 {
        let mask = (FT_SIZE as u64).wrapping_sub(1);
        vaddr & !mask
    }

    pub fn stamp_from_ftq(e: &FTQHeadEntry) -> FetchTargetStamp {
        let mut s = FETCH_TARGET_STAMP_EMPTY;
        s.valid = true;
        s.start_pc = e.start_pc;
        s.end_pc = e.end_pc;
        s.bb_idx = match e.ft_bb_idx {
            Some(v) => Some(v as u8),
            None => None,
        };
        s.window_base = e.window_base;
        s.slots_valid = e.slots_valid;
        s.pred_target = e.pred_target;
        s.pred_target_valid = e.pred_target_valid;
        s.is_branch = e.is_branch;
        s.term_kind = e.term_kind;
        s.term_slot = e.term_slot;
        s
    }

    pub fn read_hw(data: Bits<512>, granule: usize) -> u16 {
        let bit_shift = granule.wrapping_mul(16);
        let shifted = data >> bit_shift;
        (shifted.to_u64() & 0xFFFF) as u16
    }

    pub fn vm_ctx_sig(vctx: &VMContext) -> u64 {
        let flags: u64 = (vctx.cur_priv as u64)
            | ((vctx.mprv as u64) << 4)
            | ((vctx.mpp as u64) << 5)
            | ((vctx.sum as u64) << 8)
            | ((vctx.mxr as u64) << 9)
            | ((vctx.v as u64) << 10)
            | ((vctx.force_virt as u64) << 11)
            | ((vctx.size as u64) << 12)
            | ((vctx.menvcfg_pbmt as u64) << 20)
            | ((vctx.henvcfg_pbmt as u64) << 21);
        let mut h = flags ^ vctx.satp.rotate_left(7);
        h ^= vctx.vsatp.rotate_left(17);
        h ^= vctx.hgatp.rotate_left(29);
        h ^= vctx.tcsr_gen.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h
    }

    pub fn build_icache_req(
        vaddr: u64,
        tid: usize,
        txn_id: u16,
        vctx: &VMContext,
    ) -> FetchToICacheReq {
        let mut r = FETCH_TO_ICACHE_REQ_EMPTY;
        r.valid = true;
        r.vaddr = vaddr;
        r.size = FT_SIZE;
        r.tid = tid;
        r.txn_id = txn_id;
        r.cur_priv = vctx.cur_priv;
        r.satp = vctx.satp;
        r.mxr = vctx.mxr;
        r.sum = vctx.sum;
        r.v = vctx.v;
        r.force_virt = vctx.force_virt;
        r.vsatp = vctx.vsatp;
        r.hgatp = vctx.hgatp;
        r.hade_m = vctx.hade_m;
        r.hade_h = vctx.hade_h;
        r.menvcfg_pbmt = vctx.menvcfg_pbmt;
        r.henvcfg_pbmt = vctx.henvcfg_pbmt;
        r
    }

    pub fn build_inst(
        tid: usize,
        pc: u64,
        mach: u32,
        inst_size: u8,
        stamp: &FetchTargetStamp,
        is_terminal: bool,
    ) -> DynInstFetchDecode {
        let mut d = DYN_INST_FD_EMPTY;
        d.tid = tid;
        d.pc = pc;
        d.inst_size = inst_size;
        d.static_opcode = mach;
        d.bb_idx = stamp.bb_idx;
        d.ftq_is_branch = stamp.is_branch;
        let taken = is_terminal && stamp.term_kind != TermKind::NoTerminal && stamp.pred_target_valid;
        d.pred_taken = taken;
        d.pred_pc = if taken {
            stamp.pred_target
        } else {
            pc.wrapping_add(inst_size as u64)
        };
        d
    }

    pub fn build_fault_inst(
        tid: usize,
        pc: u64,
        fault: u64,
        fault_addr: u64,
        fault_addr2: u64,
        fault_inst: u64,
        stamp: &FetchTargetStamp,
    ) -> DynInstFetchDecode {
        let mut d = DYN_INST_FD_EMPTY;
        d.tid = tid;
        d.pc = pc;
        d.pred_pc = pc.wrapping_add(4);
        d.inst_size = 4;
        d.bb_idx = stamp.bb_idx;
        d.fault = fault;
        d.ftq_is_branch = stamp.is_branch;
        d.fault_addr = fault_addr;
        d.fault_addr2 = fault_addr2;
        d.fault_inst = fault_inst;
        d
    }

    pub fn terminal_granule(stamp: &FetchTargetStamp) -> usize {
        if let Some(slot) = stamp.term_slot {
            slot as usize
        } else {
            // Older fall-through entries carry their boundary only in end_pc.
            let bytes = stamp.end_pc.wrapping_sub(stamp.window_base);
            if bytes >= 2 && bytes <= FT_SIZE as u64 {
                (bytes as usize).wrapping_shr(1).wrapping_sub(1)
            } else {
                let granules = WINDOW_GRANULES;
                granules.wrapping_sub(1)
            }
        }
    }

    pub fn start_granule(stamp: &FetchTargetStamp, stage_pc: u64) -> i32 {
        if stamp.start_pc >= stage_pc {
            let g = stamp.start_pc.wrapping_sub(stage_pc).wrapping_shr(1) as usize;
            if g < WINDOW_GRANULES {
                g as i32
            } else {
                0
            }
        } else {
            0
        }
    }
}

#[cl_component]
pub struct FetchCL<
    const NT: usize = MAX_THREADS,
    const W: usize = MAX_WIDTH,
    const FQ_CAP: usize = FETCH_QUEUE_DEPTH,
    const PDB_CAP: usize = FETCH_PDB_ENTRIES,
    const LANES: usize = MAX_FETCH_REQ_PER_CYCLE,
    const TRACE_ENABLE: bool = TRACE_ENABLE_DEFAULT,
> {
    // Global state.
    #[state(default = ProbeVal::new(1))]
    pub state_seq_num_counter: ProbeVal<u64>,
    #[state(default = 0)]
    pub state_rr_ptr: usize,
    #[state(default = 0)]
    state_held_drain_len: usize,

    // Per-thread fetch FSM, ADR-0052 D16 pointer, D17 assembly seal, AB0/AB1 stages, PDB, FQ.
    #[state(default = [FETCH_STATUS_IDLE; NT])]
    pub state_status: [u8; NT],
    #[state(default = [-1; NT])]
    pub state_ptr: [i32; NT],
    #[state(default = [false; NT])]
    pub state_assembly_sealed: [bool; NT],
    #[state(default = [false; NT])]
    pub state_peek_rearm: [bool; NT],
    /// FE-7 (C12): only requests issued after entering trace mode may set `check_only`.
    #[state(default = [false; NT])]
    pub state_in_trace_mode: [bool; NT],
    #[state(default = [false; NT])]
    pub state_interrupt_pending: [bool; NT],
    #[state(default = [false; NT])]
    pub state_trap_pending: [bool; NT],

    #[state(default = [[ASSEMBLE_STAGE_EMPTY; 2]; NT])]
    pub state_stages: [[AssembleStage; 2]; NT],
    #[state(default = [Self::RESET_PDB; NT])]
    pub state_pdb: [[PdbEntry; PDB_CAP]; NT],
    #[state(default = [0; NT])]
    pub state_pdb_head: [usize; NT],
    #[state(default = [0; NT])]
    pub state_pdb_tail: [usize; NT],
    #[state(default = [0; NT])]
    pub state_pdb_count: [usize; NT],
    #[state(default = [0; NT])]
    state_pdb_free_head: [usize; NT],

    #[state(default = [[DYN_INST_FD_EMPTY; FQ_CAP]; NT])]
    state_fq_data: [[DynInstFetchDecode; FQ_CAP]; NT],
    #[state(default = [0; NT])]
    state_fq_head: [usize; NT],
    #[state(default = [0; NT])]
    pub state_fq_count: [usize; NT],
    #[state(default = None)]
    state_resteer: Option<ResteerOperands>,

    // Persistent #129 I-cache request hold: one pending slot per request
    // lane (FE-1), oldest first, plus Q12 fence.i flush hold.
    #[state(default = 0)]
    pub state_held_icache_req_count: usize,
    #[state(default = [FETCH_TO_ICACHE_REQ_EMPTY; 2])]
    pub state_held_icache_reqs: [FetchToICacheReq; 2],
    #[state(default = false)]
    pub state_held_flush_valid: bool,
    #[state(default = ICACHE_FLUSH_REQ_EMPTY)]
    pub state_held_flush: ICacheFlushReq,

    // ADR-0052 D15 / D9.4 perf counters.
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_pdb_allocs: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_ab_fills: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_straddle_emitted: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_fault_seal_cycles: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_check_only_sent: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_check_hits: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_check_misses: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_line_ref_revokes: ProbeState<u64>,

    // Layer-1 pending inputs.
    #[pending(vis = bypass)]
    pending_icache_resps: PendingBatch<ICacheToFetchResp, 4>,
    #[pending(vis = bypass)]
    pending_bc: Pending<FetchBackwardCtrl<NT>>,
    #[pending]
    pending_decode_squash: Pending<DecodeSquashToFetchReq>,
    #[state(default = None)]
    state_decode_squash: Option<DecodeSquashToFetchReq>,
    #[pending(vis = bypass)]
    pending_clear_states: PendingBatch<usize, NT>,
    #[pending(vis = bypass)]
    pending_decode_drain: Pending<DecodeDrainSelReq>,
    /// ICache trace revocations (ICache spec 4.8b fanout):
    /// staged references naming a dead line clear before use.
    /// Registered, not bypass: Fetch already calls the ICache
    /// in the same once phase, so a bypass input would close a
    /// combinational loop. The check-hit usability gate covers
    /// the delivery cycle; staged refs clear the next cycle.
    #[pending]
    pending_trace_revokes: PendingBatch<ICacheLineRef, 4>,

    // Staged commit delta.
    #[pending]
    next_step: Pending<FetchStepDelta<NT, FQ_CAP, PDB_CAP>>,

    // Caller outputs.
    #[caller]
    pub fetch_to_decode: Caller<FetchToDecodeReq<W, NT>, ()>,
    #[caller]
    pub bac_resteer: Caller<FetchResteerReq, ()>,
    #[caller]
    pub icache_req: Caller<FetchReqLanes, usize>,
    #[caller]
    pub icache_flush: Caller<ICacheFlushReq, ()>,
    #[caller]
    pub ftq_pop_head: Caller<PopHeadCountReq, ()>,
    #[caller]
    pub ftq_peek_peek: Caller<usize, Option<FTQHeadEntry>>,
    #[caller]
    pub ftq_peek_pair: Caller<usize, FTQPresentation>,
    #[caller]
    pub ftq_peek_pair_tokens: Caller<usize, FTQTokenPresentation>,
    #[caller]
    pub ftq_peek_confirmed_head: Caller<usize, FTQConfirmedHeadView>,
    #[caller]
    pub ftq_removed_tokens: Caller<(), ([FtToken; 16], usize)>,
    #[caller]
    pub ftq_peek_valid: Caller<usize, bool>,
    #[caller]
    pub ftq_peek_advance: Caller<(usize, usize), ()>,
    #[caller]
    pub ftq_peek_reset: Caller<usize, ()>,
    #[caller]
    pub csr_read: Caller<(usize, u32), u64>,
    #[caller]
    pub csr_vm_read: Caller<usize, VMContext>,
    #[caller]
    pub trace_dir_lookup: Vec<Caller<TraceDualLookupReq, TraceDualLookupResp>>,
    #[caller]
    pub trace_buf_read: Vec<Caller<(usize, u64), Bits<512>>>,
    #[caller]
    pub trace_dir_inv_all: Vec<Caller<(), ()>>,
    #[caller]
    pub trace_dir_inv_line: Vec<Caller<ICacheLineRef, ()>>,
    #[caller]
    pub trace_cache_inv_line: Vec<Caller<ICacheLineRef, ()>>,
    #[caller]
    pub trace_cache_cancel: Vec<Caller<usize, ()>>,
    #[caller]
    pub tct_feedback: Vec<Caller<TctFeedbackBundle, ()>>,
    #[caller]
    pub tct_retry_inc: Vec<Caller<TctRetryIncReq, ()>>,
    #[caller]
    pub tct_decide: Vec<Caller<(usize, bool, u16, bool, usize), TctSwitchDecision>>,
}

impl<
        const NT: usize,
        const W: usize,
        const FQ_CAP: usize,
        const PDB_CAP: usize,
        const LANES: usize,
        const TRACE_ENABLE: bool,
    > FetchCL<NT, W, FQ_CAP, PDB_CAP, LANES, TRACE_ENABLE>
{
    // Free and live entries use the same next link. PDB_CAP ends the free list.
    const RESET_PDB: [PdbEntry; PDB_CAP] = {
        let mut slots = [PDB_ENTRY_EMPTY; PDB_CAP];
        let mut slot = 0;
        while slot < PDB_CAP {
            slots[slot].next = slot + 1;
            slot += 1;
        }
        slots
    };

    pub fn construct() -> Self {
        assert!(NT >= 1 && W >= 1 && FQ_CAP >= W && FQ_CAP.is_power_of_two());
        assert!(FT_SIZE <= CACHE_BLK_SIZE);
        assert!(PDB_CAP > 0 && NT <= u16::MAX as usize / PDB_CAP);
        assert!(
            LANES == 1 || LANES == 2,
            "Fetch maxFetchReqPerCycle ({LANES}) must be 1 or 2"
        );
        let mut f = Self::cl_new();
        if TRACE_ENABLE {
            f.trace_dir_lookup = vec![Caller::unbound()];
            f.trace_buf_read = vec![Caller::unbound()];
            f.trace_dir_inv_all = vec![Caller::unbound()];
            f.trace_dir_inv_line = vec![Caller::unbound()];
            f.trace_cache_inv_line = vec![Caller::unbound()];
            f.trace_cache_cancel = vec![Caller::unbound()];
            f.tct_feedback = vec![Caller::unbound()];
            f.tct_retry_inc = vec![Caller::unbound()];
            f.tct_decide = vec![Caller::unbound()];
        }
        f
    }
}

#[cl_impl]
impl<
        const NT: usize,
        const W: usize,
        const FQ_CAP: usize,
        const PDB_CAP: usize,
        const LANES: usize,
        const TRACE_ENABLE: bool,
    > FetchCL<NT, W, FQ_CAP, PDB_CAP, LANES, TRACE_ENABLE>
{
    #[callee(vis = bypass)]
    pub fn icache_resp(&mut self, resp: ICacheToFetchResp) {
        if resp.valid {
            self.pending_icache_resps.push(resp);
        }
    }

    /// F6 second response lane; ready only in the dual-request
    /// form. Pushes the same batch after lane 0, so batch order
    /// is ring order and derived ready gives per-lane backpressure.
    #[callee(rdy = LANES == 2, vis = bypass)]
    pub fn icache_resp2(&mut self, resp: ICacheToFetchResp) {
        if resp.valid {
            self.pending_icache_resps.push(resp);
        }
    }

    /// Trace revocation from the ICache fanout (ICache spec
    /// 4.8b). The broadcast sentinel clears every staged ref.
    #[callee]
    pub fn trace_revoke_in(&mut self, lref: ICacheLineRef) {
        if lref.valid {
            self.pending_trace_revokes.push(lref);
        }
    }

    #[callee(rdy = !self.pending_bc.valid(), vis = bypass)]
    pub fn backward_ctrl(&mut self, req: FetchBackwardCtrl<NT>) {
        self.pending_bc.set(req);
    }

    #[callee]
    pub fn decode_squash_to_fetch(&mut self, req: DecodeSquashToFetchReq) {
        self.pending_decode_squash.set(req);
    }

    #[callee(rdy = !self.pending_decode_drain.valid(), vis = bypass)]
    pub fn decode_drain_sel(&mut self, req: DecodeDrainSelReq) {
        self.pending_decode_drain.set(req);
    }

    #[callee(vis = bypass)]
    pub fn clear_states(&mut self, tid: usize) {
        assert!(tid < NT, "Fetch clear_states must name a thread");
        self.pending_clear_states.push(tid);
    }

    /// Combinational query for Decode's pull-model bootstrap.
    #[callee]
    pub fn get_fd_tid_not_empty(&self, tid: usize) -> bool {
        if tid < NT {
            self.state_fq_count[tid] > 0
        } else {
            false
        }
    }

    #[once]
    pub fn up_dispatch(&mut self) {
        let mut seq_ctr = self.state_seq_num_counter;
        let mut rr_ptr = self.state_rr_ptr;
        let mut held_drain_len = self.state_held_drain_len;
        let mut status = self.state_status;
        let mut ptr = self.state_ptr;
        let mut sealed = self.state_assembly_sealed;
        let mut peek_rearm = self.state_peek_rearm;
        let mut in_trace_mode = self.state_in_trace_mode;
        let mut int_pend = self.state_interrupt_pending;
        let mut trap_pend = self.state_trap_pending;
        let mut stages = self.state_stages;
        let mut pdb = self.state_pdb;
        let mut pdb_head = self.state_pdb_head;
        let mut pdb_tail = self.state_pdb_tail;
        let mut pdb_count = self.state_pdb_count;
        let mut pdb_free_head = self.state_pdb_free_head;
        let mut fq_data = self.state_fq_data;
        let mut fq_head = self.state_fq_head;
        let mut fq_count = self.state_fq_count;
        let mut held_ic_count = self.state_held_icache_req_count;
        let mut held_ics = self.state_held_icache_reqs;
        let mut held_fl_valid = self.state_held_flush_valid;
        let mut held_fl = self.state_held_flush;
        let mut perf_allocs = 0u64; // probe delta (commit folds via probe!)
        let mut perf_fills = 0u64; // probe delta (commit folds via probe!)
        let mut perf_straddles = 0u64; // probe delta (commit folds via probe!)
        let mut perf_fault_seal_cycles = 0u64; // probe delta (commit folds via probe!)
        let mut perf_check_only_sent = 0u64;
        let mut perf_check_hits = 0u64;
        let mut perf_check_misses = 0u64;
        let mut perf_line_ref_revokes = 0u64;

        let mut squashed_tid = [false; NT];
        let mut resteered_tid = [false; NT];
        let mut cleared_tid = [false; NT];
        for tid in self.pending_clear_states.drain() {
            cleared_tid[tid] = true;
        }
        let mut resteer = None;

        // ---- Step 1: Commit squash (Priority 2) & Q12 fence.i flush ----
        if let Some(bc) = self.pending_bc.try_consume() {
            let mut t = 0;
            while t < NT {
                let ci = bc.commit_info[t];
                if ci.squash {
                    squashed_tid[t] = true;
                }
                if ci.icache_flush && TRACE_ENABLE {
                    in_trace_mode[t] = false;
                    let tc_port = 0usize;
                    if self.trace_dir_inv_all[tc_port].rdy() {
                        self.trace_dir_inv_all[tc_port].call(());
                    }
                    if self.trace_cache_cancel[tc_port].rdy() {
                        self.trace_cache_cancel[tc_port].call(t);
                    }
                }
                if ci.icache_flush && !held_fl_valid {
                    let mut fl = ICACHE_FLUSH_REQ_EMPTY;
                    fl.valid = true;
                    fl.flush_type = FLUSH_INVALIDATE_ALL;
                    fl.tid = t;
                    // Flatten the commit fence bundle onto the
                    // ICache flush port (ICache spec 3.5): the
                    // port form is the MMU form plus one, and
                    // form 0 names no fence.
                    if let Some(fence) = ci.icache_fence {
                        fl.fence_form = fence.form.wrapping_add(1);
                        fl.fence_scope_addr = fence.scope.addr;
                        fl.fence_scope_asid = fence.scope.asid;
                        fl.fence_scope_vmid = fence.scope.vmid;
                    }
                    held_fl = fl;
                    held_fl_valid = true;
                }
                if ci.interrupt_pending {
                    int_pend[t] = true;
                }
                if ci.clear_interrupt {
                    int_pend[t] = false;
                }
                trap_pend[t] = ci.trap_pending;
                t += 1;
            }
        }

        // ---- Step 2: Decode squash (Priority 4, skipped if Commit squash already fired) ----
        if let Some(ds) = self.state_decode_squash {
            if ds.valid && ds.tid < NT && !squashed_tid[ds.tid]
                && status[ds.tid] != FETCH_STATUS_SQUASHING && !trap_pend[ds.tid]
            {
                let t = ds.tid;
                squashed_tid[t] = true;
            }
        }

        if let Some(cause) = self.state_resteer {
            let tid = cause.tid;
            if !squashed_tid[tid] && !cleared_tid[tid] {
                let next_pc = cause.pc.wrapping_add(cause.addend);
                if let Some(slot) = cause.cause_slot {
                    fq_data[tid][slot].pred_pc = next_pc;
                }
                self.bac_resteer.call(FetchResteerReq {
                    tid,
                    next_pc,
                    bb_idx: cause.bb_idx,
                    replay: cause.cause_slot.is_none(),
                    clear_key: cause.clear_key,
                });
                resteered_tid[tid] = true;
            }
        }

        // All redirects detach the live ledger before a response can claim it.
        // A Fetch redirect retains the queue prefix and its completed cause.
        let mut tid = 0;
        while tid < NT {
            if squashed_tid[tid] || resteered_tid[tid] || cleared_tid[tid] {
                if squashed_tid[tid] || resteered_tid[tid] {
                    status[tid] = FETCH_STATUS_SQUASHING;
                    ptr[tid] = -1;
                }
                sealed[tid] = false;
                peek_rearm[tid] = true;
                in_trace_mode[tid] = false;
                stages[tid] = [ASSEMBLE_STAGE_EMPTY; 2];
                if squashed_tid[tid] {
                    fq_head[tid] = 0;
                    fq_count[tid] = 0;
                }
                let mut slot = pdb_head[tid];
                let mut left = pdb_count[tid];
                while left > 0 {
                    let next = pdb[tid][slot].next;
                    if pdb[tid][slot].state == PDB_ALLOCATED {
                        pdb[tid][slot].state = PDB_DISCARDED;
                    } else {
                        pdb[tid][slot] = pure::free_pdb_entry(pdb_free_head[tid]);
                        pdb_free_head[tid] = slot;
                    }
                    slot = next;
                    left -= 1;
                }
                // Unsent pending-slot requests of this thread free at squash.
                let mut kept = [FETCH_TO_ICACHE_REQ_EMPTY; 2];
                let mut kept_count = 0usize;
                let mut hi = 0;
                while hi < held_ic_count {
                    let held = held_ics[hi];
                    if held.tid == tid {
                        let slot = (held.txn_id as usize) % PDB_CAP;
                        pdb[tid][slot] = pure::free_pdb_entry(pdb_free_head[tid]);
                        pdb_free_head[tid] = slot;
                    } else {
                        kept[kept_count] = held;
                        kept_count += 1;
                    }
                    hi += 1;
                }
                held_ics = kept;
                held_ic_count = kept_count;
                pdb_head[tid] = 0;
                pdb_tail[tid] = 0;
                pdb_count[tid] = 0;
            }
            tid += 1;
        }

        // ---- Step 2b: Trace revocations clear staged references
        // before any response or assembly can use them. A PDB
        // entry whose staged ref dies keeps its state; the
        // check-hit gate then fails and reissues data.
        for dead in self.pending_trace_revokes.drain() {
            let all = dead == ICACHE_LINE_REF_ALL;
            let mut t = 0;
            while t < NT {
                let mut slot = 0;
                while slot < PDB_CAP {
                    if pdb[t][slot].trace_line_ref.valid
                        && (all || pdb[t][slot].trace_line_ref == dead)
                    {
                        pdb[t][slot].trace_line_ref = ICACHE_LINE_REF_EMPTY;
                        perf_line_ref_revokes =
                            perf_line_ref_revokes.wrapping_add(1);
                    }
                    slot += 1;
                }
                let mut st = 0;
                while st < 2 {
                    if stages[t][st].line_ref.valid
                        && (all || stages[t][st].line_ref == dead)
                    {
                        stages[t][st].line_ref = ICACHE_LINE_REF_EMPTY;
                    }
                    st += 1;
                }
                t += 1;
            }
        }

        // ---- Step 3: Process incoming I-cache responses ----
        for resp in self.pending_icache_resps.drain() {
            let index = resp.txn_id as usize;
            let rtid = index / PDB_CAP;
            let mut held_match = false;
            let mut hi = 0;
            while hi < held_ic_count {
                if held_ics[hi].txn_id == resp.txn_id {
                    held_match = true;
                }
                hi += 1;
            }
            if rtid >= NT || held_match {
                continue;
            }
            let slot = index % PDB_CAP;
            if pdb[rtid][slot].state == PDB_ALLOCATED {
                if resp.fault != 0 || resp.check_status == ICacheCheckStatus::Fault {
                    in_trace_mode[rtid] = false;
                    pdb[rtid][slot].state = PDB_DATA_VALID;
                    pdb[rtid][slot].trace_hit = false;
                    pdb[rtid][slot].trace_line_ref = ICACHE_LINE_REF_EMPTY;
                    pdb[rtid][slot].data = resp.data;
                    pdb[rtid][slot].fault = resp.fault;
                    pdb[rtid][slot].fault_addr = resp.fault_addr;
                    pdb[rtid][slot].fault_addr2 = resp.fault_addr2;
                    pdb[rtid][slot].fault_inst = resp.fault_inst;
                } else if TRACE_ENABLE && pdb[rtid][slot].trace_hit && resp.check_status == ICacheCheckStatus::CheckHit {
                    let tc_port = 0usize;
                    let staged_lref = pdb[rtid][slot].trace_line_ref;
                    // ICache spec 4.8b: a check hit requires a valid
                    // staged ref and a valid response ref naming the
                    // same live installation. An invalid ref on
                    // either side is not a check hit.
                    let lref_ok = staged_lref.valid
                        && resp.line_ref.valid
                        && resp.line_ref_usable
                        && staged_lref == resp.line_ref;
                    let hint = pdb[rtid][slot].tct_hint;
                    if lref_ok {
                        perf_check_hits = perf_check_hits.wrapping_add(1);
                        if hint.valid && self.tct_feedback[tc_port].rdy() {
                            self.tct_feedback[tc_port].call(TctFeedbackBundle {
                                valid: true,
                                tid: rtid as u8,
                                index: hint.index,
                                reward: true,
                                clear_retry: true,
                            });
                        }
                        pdb[rtid][slot].state = PDB_DATA_VALID;
                        pdb[rtid][slot].trace_hit = false;
                        pdb[rtid][slot].from_trace = true;
                        pdb[rtid][slot].trace_line_ref = resp.line_ref;
                        pdb[rtid][slot].fault = 0;
                        if slot == pdb_head[rtid] && status[rtid] == FETCH_STATUS_RUNNING {
                            status[rtid] = FETCH_STATUS_ICACHE_ACCESS_COMPLETE;
                        }
                    } else {
                        perf_line_ref_revokes = perf_line_ref_revokes.wrapping_add(1);
                        if self.trace_dir_inv_line[tc_port].rdy() {
                            self.trace_dir_inv_line[tc_port].call(staged_lref);
                        }
                        if self.trace_cache_inv_line[tc_port].rdy() {
                            self.trace_cache_inv_line[tc_port].call(staged_lref);
                        }
                        if hint.valid && self.tct_feedback[tc_port].rdy() {
                            self.tct_feedback[tc_port].call(TctFeedbackBundle {
                                valid: true,
                                tid: rtid as u8,
                                index: hint.index,
                                reward: false,
                                clear_retry: false,
                            });
                        }
                        in_trace_mode[rtid] = false;
                        pdb[rtid][slot].state = PDB_REISSUE_DATA;
                        pdb[rtid][slot].trace_hit = false;
                        pdb[rtid][slot].trace_line_ref = ICACHE_LINE_REF_EMPTY;
                    }
                } else if TRACE_ENABLE && resp.check_status == ICacheCheckStatus::CheckMiss {
                    let tc_port = 0usize;
                    perf_check_misses = perf_check_misses.wrapping_add(1);
                    let staged_lref = pdb[rtid][slot].trace_line_ref;
                    if staged_lref.valid && self.trace_dir_inv_line[tc_port].rdy() {
                        self.trace_dir_inv_line[tc_port].call(staged_lref);
                        perf_line_ref_revokes = perf_line_ref_revokes.wrapping_add(1);
                    }
                    if staged_lref.valid && self.trace_cache_inv_line[tc_port].rdy() {
                        self.trace_cache_inv_line[tc_port].call(staged_lref);
                    }
                    let hint = pdb[rtid][slot].tct_hint;
                    if hint.valid && self.tct_feedback[tc_port].rdy() {
                        self.tct_feedback[tc_port].call(TctFeedbackBundle {
                            valid: true,
                            tid: rtid as u8,
                            index: hint.index,
                            reward: false,
                            clear_retry: false,
                        });
                    }
                    in_trace_mode[rtid] = false;
                    pdb[rtid][slot].state = PDB_REISSUE_DATA;
                    pdb[rtid][slot].trace_hit = false;
                    pdb[rtid][slot].trace_line_ref = ICACHE_LINE_REF_EMPTY;
                } else {
                    // Mask registration is the trace builder's
                    // publication step (ICache spec 4.8b), not a
                    // Fetch data-response side effect. A reference
                    // marked unusable is never carried into capture.
                    pdb[rtid][slot].state = PDB_DATA_VALID;
                    pdb[rtid][slot].trace_hit = false;
                    pdb[rtid][slot].trace_line_ref = if resp.line_ref_usable {
                        resp.line_ref
                    } else {
                        ICACHE_LINE_REF_EMPTY
                    };
                    pdb[rtid][slot].data = resp.data;
                    pdb[rtid][slot].fault = 0;
                    pdb[rtid][slot].fault_addr = resp.fault_addr;
                    pdb[rtid][slot].fault_addr2 = resp.fault_addr2;
                    pdb[rtid][slot].fault_inst = resp.fault_inst;
                    if slot == pdb_head[rtid] && status[rtid] == FETCH_STATUS_RUNNING {
                        status[rtid] = FETCH_STATUS_ICACHE_ACCESS_COMPLETE;
                    }
                }
            } else if pdb[rtid][slot].state == PDB_DISCARDED {
                pdb[rtid][slot] = pure::free_pdb_entry(pdb_free_head[rtid]);
                pdb_free_head[rtid] = slot;
            }
        }

        // ---- Step 4: Per-thread status and assembly ----
        // FE-1: the walk extends across AB0 -> AB1 past a taken terminal
        // while lane budget (fetch width) and queue space remain. AB1 fault
        // surfaces only after the AB0 prefix queues (it is handled when AB1
        // shifts into AB0); an AB1 resteer candidate is taken only after the
        // AB0 prefix is in the queue. The oldest suspect wins: a resteer or
        // fault in AB0 stops the walk before AB1.
        let mut walk_granted = false;
        let mut used_head = [false; NT];
        let mut used_successor = [false; NT];
        let mut consumed_tail = [false; NT];
        let mut ptr_after_shift: [Option<i32>; NT] = [None; NT];
        let mut ti = 0;
        while ti < NT {
            let tid = ti;
            ti += 1;
            if squashed_tid[tid] || resteered_tid[tid] || cleared_tid[tid] {
                continue;
            }
            if status[tid] == FETCH_STATUS_SQUASHING {
                status[tid] = FETCH_STATUS_RUNNING;
            }
            if trap_pend[tid] {
                status[tid] = FETCH_STATUS_TRAP_PENDING;
            } else if self.state_status[tid] == FETCH_STATUS_ICACHE_ACCESS_COMPLETE
                || (status[tid] == FETCH_STATUS_TRAP_PENDING
                    && (!sealed[tid] || self.state_trap_pending[tid]))
            {
                status[tid] = FETCH_STATUS_RUNNING;
            }

            // The first eligible thread owns the walk for this cycle.
            let ab0 = stages[tid][0];
            if !ab0.valid || !ab0.stamp.valid {
                continue;
            }
            if sealed[tid] {
                perf_fault_seal_cycles = perf_fault_seal_cycles.wrapping_add(1);
                continue;
            }
            if walk_granted || fq_count[tid] == FQ_CAP {
                continue;
            }
            walk_granted = true;
            if ptr[tid] < 0 {
                ptr[tid] = pure::start_granule(&ab0.stamp, ab0.pc);
            }
            let misa_c = if self.csr_read.rdy() {
                (self.csr_read.call((tid, 0x301)).wrapping_shr(2) & 1) as u8
            } else {
                1
            };
            let mut accepted_total = 0usize;
            let mut stage_idx = 0usize;
            while stage_idx < LANES {
                let cur = stages[tid][stage_idx];
                let nxt = if stage_idx == 0 {
                    stages[tid][1]
                } else {
                    ASSEMBLE_STAGE_EMPTY
                };
                if stage_idx > 0 {
                    // Cross-boundary continuation needs AB0 fully used, no
                    // older suspect, budget and queue space remaining.
                    if !used_head[tid] || sealed[tid] || resteer.is_some()
                        || accepted_total >= W || fq_count[tid] >= FQ_CAP
                        || !cur.valid || !cur.stamp.valid
                    {
                        break;
                    }
                    if cur.fault != 0 {
                        // AB1 fault defers until AB1 shifts into AB0, after
                        // the AB0 prefix has queued.
                        break;
                    }
                }
                let term = pure::terminal_granule(&cur.stamp);
                let stage_ptr = if stage_idx == 0 {
                    ptr[tid]
                } else {
                    pure::start_granule(&cur.stamp, cur.pc)
                };
                if cur.fault != 0 {
                    // Stage fault (AB0 only; AB1 deferred above).
                    let pc = cur.pc.wrapping_add((stage_ptr as u64).wrapping_mul(2));
                    let tail = fq_head[tid].wrapping_add(fq_count[tid]) % FQ_CAP;
                    fq_data[tid][tail] = pure::build_fault_inst(
                        tid,
                        pc,
                        cur.fault as u64,
                        pc,
                        cur.fault_addr2,
                        cur.fault_inst,
                        &cur.stamp,
                    );
                    fq_count[tid] = fq_count[tid].wrapping_add(1);
                    sealed[tid] = true;
                    status[tid] = FETCH_STATUS_TRAP_PENDING;
                    used_head[tid] = true;
                    break;
                }
                let first = stage_ptr as usize;
                if first > term || first >= WINDOW_GRANULES {
                    if stage_idx == 0 {
                        used_head[tid] = true;
                    } else {
                        used_successor[tid] = true;
                    }
                    stage_idx += 1;
                    continue;
                }

                let mut wide = 0u16;
                let mut granule = 0;
                while granule < WINDOW_GRANULES {
                    wide |= ((pure::read_hw(cur.data, granule) & 3 == 3) as u16)
                        .wrapping_shl(granule as u32);
                    granule += 1;
                }
                let all_slots = u16::MAX;
                let window_last = 15u32;
                let in_window = all_slots.wrapping_shr(window_last.saturating_sub(term as u32));
                let starts = pure::instruction_starts(wide, first) & in_window;

                // Candidate classification has no dependency on a younger or older lane.
                let mut candidates = [WALK_CANDIDATE_EMPTY; WINDOW_GRANULES];
                let mut stops = 0u16;
                granule = 0;
                while granule < WINDOW_GRANULES {
                    let bit = 1u16.wrapping_shl(granule as u32);
                    if granule.wrapping_add(1) < WINDOW_GRANULES || starts & bit != 0 {
                        let c = pure::walk_candidate(cur, nxt, term, granule, misa_c != 0);
                        candidates[granule] = c;
                        stops |= (c.stop as u16).wrapping_shl(granule as u32);
                    }
                    granule += 1;
                }

                let stop = (starts & stops).trailing_zeros();
                let through_stop = if stop < 16 {
                    all_slots.wrapping_shr(window_last.wrapping_sub(stop))
                } else {
                    u16::MAX
                };
                let offered = starts & through_stop;
                let queue_capacity = FQ_CAP;
                let room = queue_capacity.wrapping_sub(fq_count[tid]);
                let width_left = W.wrapping_sub(accepted_total);
                let budget = if room < width_left { room } else { width_left };
                let tail = fq_head[tid].wrapping_add(fq_count[tid]) % FQ_CAP;
                let mut accepted = 0u16;
                granule = 0;
                while granule < WINDOW_GRANULES {
                    let bit = 1u16.wrapping_shl(granule as u32);
                    let rank = (starts & bit.wrapping_sub(1)).count_ones() as usize;
                    if offered & bit != 0 && rank < budget {
                        let c = candidates[granule];
                        let pc = cur.pc.wrapping_add((granule as u64).wrapping_mul(2));
                        let stamp = if c.straddled { nxt.stamp } else { cur.stamp };
                        let slot = tail.wrapping_add(rank) % FQ_CAP;
                        if !c.wait && !c.replay {
                            let mut inst = if c.fault != 0 {
                                let fault_addr = if c.straddled { nxt.pc } else { pc };
                                pure::build_fault_inst(
                                    tid, pc, c.fault, fault_addr,
                                    if c.straddled { nxt.fault_addr2 } else { 0 },
                                    if c.straddled { nxt.fault_inst } else { 0 },
                                    &stamp,
                                )
                            } else {
                                let boundary = pure::terminal_granule(&stamp);
                                let exit = stamp.term_kind == TermKind::Taken && c.key_slot == boundary;
                                pure::build_inst(tid, pc, c.opcode, c.size, &stamp, exit)
                            };
                            inst.branch_type = c.branch_type;
                            inst.is_branch = c.branch_type != crate::cl::types::BranchType::NoBranch;
                            inst.is_call = c.is_call;
                            inst.is_return = c.is_return;
                            inst.from_trace = cur.from_trace;
                            inst.line_ref = cur.line_ref;
                            inst.trace_ctx = cur.trace_ctx;
                            inst.is_uncond = inst.is_branch
                                && c.branch_type != crate::cl::types::BranchType::DirectCond;
                            if c.addend.is_some() {
                                inst.pred_taken = !c.clear;
                            }
                            fq_data[tid][slot] = inst;
                            accepted |= bit;
                        }
                    }
                    granule += 1;
                }
                let accepted_n = accepted.count_ones() as usize;
                fq_count[tid] = fq_count[tid].wrapping_add(accepted_n);
                accepted_total = accepted_total.wrapping_add(accepted_n);

                let mut resteer_taken = false;
                if stop < WINDOW_GRANULES as u32 {
                    let c = candidates[stop as usize];
                    let older = starts & 1u16.wrapping_shl(stop).wrapping_sub(1);
                    let rank = older.count_ones() as usize;
                    if rank < budget && (c.replay || c.addend.is_some()) {
                        let pc = cur.pc.wrapping_add((stop as u64).wrapping_mul(2));
                        let stamp = if c.straddled { nxt.stamp } else { cur.stamp };
                        let clear_key = if c.replay {
                            Some(pc)
                        } else if c.clear {
                            Some(stamp.window_base.wrapping_add((c.key_slot as u64).wrapping_mul(2)))
                        } else {
                            None
                        };
                        resteer = Some(ResteerOperands {
                            tid,
                            pc,
                            addend: match c.addend { Some(n) => n, None => 0 },
                            bb_idx: match stamp.bb_idx {
                                Some(row) => Some(row as usize),
                                None => None,
                            },
                            clear_key,
                            cause_slot: if c.replay {
                                None
                            } else {
                                Some(tail.wrapping_add(rank) % FQ_CAP)
                            },
                        });
                        resteer_taken = true;
                    }
                }
                if resteer_taken {
                    // Oldest suspect wins; do not walk the successor stage.
                    if accepted != 0 {
                        let last = 15usize.wrapping_sub(accepted.leading_zeros() as usize);
                        if stage_idx == 0 {
                            ptr[tid] = last as i32;
                        } else {
                            ptr_after_shift[tid] = Some(last as i32);
                        }
                    }
                    break;
                }

                if accepted != 0 {
                    let last = 15usize.wrapping_sub(accepted.leading_zeros() as usize);
                    let c = candidates[last];
                    let next = c.key_slot.wrapping_add(1);
                    if c.fault != 0 {
                        sealed[tid] = true;
                        status[tid] = FETCH_STATUS_TRAP_PENDING;
                        if stage_idx == 0 {
                            used_head[tid] = true;
                            used_successor[tid] = c.straddled;
                        } else {
                            used_successor[tid] = true;
                        }
                        break;
                    } else if c.straddled {
                        perf_straddles = perf_straddles.wrapping_add(1);
                        used_head[tid] = true;
                        used_successor[tid] = pure::terminal_granule(&nxt.stamp) == 0;
                        consumed_tail[tid] = true;
                        break;
                    } else if next > term || next >= WINDOW_GRANULES {
                        if stage_idx == 0 {
                            used_head[tid] = true;
                        } else {
                            used_successor[tid] = true;
                        }
                        stage_idx += 1;
                        continue;
                    } else {
                        if stage_idx == 0 {
                            ptr[tid] = next as i32;
                        } else {
                            // Partial AB1 walk: AB1 shifts into AB0 and the
                            // pointer resumes inside it.
                            ptr_after_shift[tid] = Some(next as i32);
                        }
                        break;
                    }
                } else {
                    // Nothing accepted: a wait candidate is a straddle past
                    // this stage edge. At the AB1 edge this stalls one cycle
                    // for shift and fill; at AB0 it waits for the AB1 fill.
                    if stop < WINDOW_GRANULES as u32 && candidates[stop as usize].wait {
                        if stage_idx > 0 {
                            ptr_after_shift[tid] = Some(stop as i32);
                        }
                    }
                    break;
                }
            }
        }

        // ---- Step 4b: Reconcile Early-FTQ removed provisional tokens ----
        if self.ftq_removed_tokens.rdy() {
            let (rem_toks, rem_cnt) = self.ftq_removed_tokens.call(());
            if rem_cnt > 0 {
                let mut tid = 0usize;
                while tid < NT {
                    if !squashed_tid[tid] && !resteered_tid[tid] && !cleared_tid[tid] && pdb_count[tid] > 0 {
                        let mut prev = PDB_CAP;
                        let mut curr = pdb_head[tid];
                        let mut remaining = pdb_count[tid];
                        while remaining > 0 {
                            remaining = remaining.wrapping_sub(1);
                            let ent = pdb[tid][curr];
                            let next = ent.next;
                            let mut removed = false;
                            if ent.token.valid {
                                let mut ri = 0usize;
                                while ri < rem_cnt {
                                    if rem_toks[ri] == ent.token {
                                        removed = true;
                                        break;
                                    }
                                    ri = ri.wrapping_add(1);
                                }
                            }
                            if removed {
                                if prev == PDB_CAP {
                                    pdb_head[tid] = next;
                                } else {
                                    pdb[tid][prev].next = next;
                                }
                                if curr == pdb_tail[tid] {
                                    pdb_tail[tid] = if prev == PDB_CAP { 0 } else { prev };
                                }
                                pdb_count[tid] = pdb_count[tid].wrapping_sub(1);
                                if ent.state == PDB_ALLOCATED {
                                    pdb[tid][curr].state = PDB_DISCARDED;
                                    pdb[tid][curr].token = FT_TOKEN_EMPTY;
                                } else {
                                    pdb[tid][curr] = pure::free_pdb_entry(pdb_free_head[tid]);
                                    pdb_free_head[tid] = curr;
                                }
                            } else {
                                prev = curr;
                            }
                            curr = next;
                        }
                    }
                    tid = tid.wrapping_add(1);
                }
            }
        }

        // ---- Step 5: Requests and fills have independent grants ----
        // FE-1 dual scheduler: one grant serves all threads; both lanes
        // belong to the granted thread. The presentation pair is offered as
        // one lane bundle; acceptance is a prefix. A refused younger FT
        // stays at the cursor and pairs with its successor next cycle
        // (phase recovery inside the FTQ). When the cache port is not
        // ready, accepted FTs stand in the per-lane pending slots instead
        // and re-present unchanged until accepted.
        let mut request_granted = false;
        if TRACE_ENABLE && held_ic_count == 0 && self.icache_req.rdy() {
            let mut rti = 0usize;
            while rti < NT && !request_granted {
                let rtid = rr_ptr.wrapping_add(rti) % NT;
                rti = rti.wrapping_add(1);
                if squashed_tid[rtid] || resteered_tid[rtid] || cleared_tid[rtid] {
                    continue;
                }
                let mut re_lanes = FetchReqLanes {
                    reqs: [FETCH_TO_ICACHE_REQ_EMPTY; 2],
                    count: 0,
                };
                let mut re_slots = [PDB_CAP; 2];
                let mut cur = pdb_head[rtid];
                let mut left = pdb_count[rtid];
                while left > 0 && re_lanes.count < LANES {
                    if pdb[rtid][cur].state == PDB_REISSUE_DATA {
                        let txn_id = rtid.wrapping_mul(PDB_CAP).wrapping_add(cur) as u16;
                        re_lanes.reqs[re_lanes.count] =
                            pure::build_icache_req(pdb[rtid][cur].vaddr, rtid, txn_id, &pdb[rtid][cur].vctx);
                        re_slots[re_lanes.count] = cur;
                        re_lanes.count = re_lanes.count.wrapping_add(1);
                    }
                    cur = pdb[rtid][cur].next;
                    left = left.wrapping_sub(1);
                }
                if re_lanes.count > 0 {
                    let n = self.icache_req.call(re_lanes);
                    let accepted = if n > re_lanes.count { re_lanes.count } else { n };
                    let mut ri = 0usize;
                    while ri < accepted {
                        let rslot = re_slots[ri];
                        pdb[rtid][rslot].state = PDB_ALLOCATED;
                        pdb[rtid][rslot].trace_hit = false;
                        ri = ri.wrapping_add(1);
                    }
                    if accepted > 0 {
                        request_granted = true;
                    }
                }
            }
        }
        let mut ti = 0;
        while ti < NT {
            let tid = rr_ptr.wrapping_add(ti) % NT;
            ti += 1;
            if request_granted
                || squashed_tid[tid] || resteered_tid[tid] || cleared_tid[tid]
            {
                continue;
            }
            if held_ic_count > 0 || int_pend[tid] || status[tid] == FETCH_STATUS_TRAP_PENDING {
                continue;
            }
            if peek_rearm[tid] {
                let presented = self.ftq_peek_valid.call(tid);
                if self.ftq_peek_reset.try_call(tid).is_some() && presented {
                    peek_rearm[tid] = false;
                }
                continue;
            }
            if !self.ftq_peek_valid.call(tid) {
                continue;
            }
            if status[tid] == FETCH_STATUS_IDLE {
                status[tid] = FETCH_STATUS_RUNNING;
            }
            if !self.ftq_peek_advance.rdy() || !self.ftq_peek_pair_tokens.rdy() {
                continue;
            }
            let presentation = self.ftq_peek_pair_tokens.call(tid);
            if presentation.count == 0 {
                continue;
            }
            // Candidate lanes bounded by presentation, lane parameter, and
            // free ledger entries (ledger stays 8 per thread).
            let mut free_slots = [PDB_CAP; 2];
            let mut free_n = 0usize;
            let mut slot = pdb_free_head[tid];
            while free_n < LANES && slot != PDB_CAP {
                free_slots[free_n] = slot;
                free_n += 1;
                slot = pdb[tid][slot].next;
            }
            let mut candidate = presentation.count;
            if candidate > LANES {
                candidate = LANES;
            }
            if candidate > free_n {
                candidate = free_n;
            }
            if candidate == 0 {
                continue;
            }
            let vctx = if self.csr_vm_read.rdy() {
                self.csr_vm_read.call(tid)
            } else {
                VM_CONTEXT_M_BARE
            };
            let ctx_sig = if TRACE_ENABLE { pure::vm_ctx_sig(&vctx) } else { 0 };
            let mut lanes = FetchReqLanes {
                reqs: [FETCH_TO_ICACHE_REQ_EMPTY; 2],
                count: 0,
            };
            let mut stamps = [FETCH_TARGET_STAMP_EMPTY; 2];
            let mut vaddrs = [0u64; 2];
            let mut trace_hit = [false; 2];
            let mut trace_data = [Bits::<512>::ZERO; 2];
            let mut trace_lref = [ICACHE_LINE_REF_EMPTY; 2];
            let mut tct_hints = [TCT_HINT_BUNDLE_EMPTY; 2];
            let mut lane_trace_enter = [false; 2];
            let mut lane_trace_exit = [false; 2];
            let mut li = 0;
            while li < candidate {
                let entry = presentation.fts[li].expect("presented FT");
                let stamp = pure::stamp_from_ftq(&entry);
                let vaddr = pure::window_base_of(stamp.start_pc);
                let txn_id = tid.wrapping_mul(PDB_CAP).wrapping_add(free_slots[li]) as u16;
                stamps[li] = stamp;
                vaddrs[li] = vaddr;
                let mut req = pure::build_icache_req(vaddr, tid, txn_id, &vctx);
                if TRACE_ENABLE {
                    let tc_port = 0usize;
                    let hint = presentation.hints[li];
                    tct_hints[li] = hint;
                    let overridden_hint = !hint.valid && hint.token.valid;
                    if !overridden_hint {
                        let tctx = TraceContextId {
                            priv_mode: vctx.cur_priv,
                            virt: vctx.v,
                            satp: vctx.satp,
                            vsatp: vctx.vsatp,
                            hgatp: vctx.hgatp,
                            perm_bits: 0,
                        };
                        let mut dreq = TRACE_DUAL_LOOKUP_REQ_EMPTY;
                        dreq.lanes[0] = TraceLookupLaneReq {
                            valid: true,
                            tid: tid as u8,
                            start_pc: stamp.start_pc,
                            ctx: tctx,
                            ft_token: presentation.tokens[li],
                            known_ft_count: 1,
                            known_successors: [0; 4],
                        };
                        let dresp = self.trace_dir_lookup[tc_port].call(dreq);
                        let tr = dresp.lanes[0];
                        if tr.hit {
                            if in_trace_mode[tid] {
                                // FE-7/FE-8: established trace mode reads TraceBufferCL payload & issues check_only.
                                req.check_only = true;
                                trace_hit[li] = true;
                                trace_data[li] = self.trace_buf_read[tc_port]
                                    .call((tr.entry_idx as usize, stamp.start_pc));
                                trace_lref[li] = tr.line_ref0;
                            } else {
                                // BACv2 6.2b: eligibility needs an available
                                // prefix (this hit); preference gates only
                                // the ownership switch, with retry trial.
                                // C12: cold entry keeps check_only=false.
                                let permit = if self.tct_decide[tc_port].rdy() {
                                    let d = self.tct_decide[tc_port].call((
                                        tid,
                                        hint.valid,
                                        hint.index,
                                        hint.prefer_trace,
                                        0,
                                    ));
                                    if d.advance_retry && self.tct_retry_inc[tc_port].rdy() {
                                        self.tct_retry_inc[tc_port].call(TctRetryIncReq {
                                            valid: true,
                                            tid,
                                            index: hint.index,
                                        });
                                    }
                                    d.permit_trace
                                } else {
                                    true
                                };
                                if permit {
                                    lane_trace_enter[li] = true;
                                } else {
                                    lane_trace_exit[li] = true;
                                }
                            }
                        } else {
                            // A lookup miss is neither a refusal nor a
                            // negative update (BACv2 6.2b); cold misses
                            // must not train confidence down before
                            // first publish.
                            lane_trace_exit[li] = true;
                        }
                    } else {
                        lane_trace_exit[li] = true;
                    }
                }
                lanes.reqs[lanes.count] = req;
                lanes.count += 1;
                li += 1;
            }
            // Acceptance prefix: all candidate lanes (normal or check_only) go through icache_req.
            let port_ready = lanes.count == 0 || self.icache_req.rdy();
            let accepted = if lanes.count == 0 {
                0
            } else if port_ready {
                let n = self.icache_req.call(lanes);
                if n > lanes.count { lanes.count } else { n }
            } else {
                lanes.count
            };
            if accepted == 0 {
                continue;
            }
            request_granted = true;
            self.ftq_peek_advance.call((tid, accepted));
            let mut li = 0;
            while li < accepted {
                if lane_trace_exit[li] {
                    in_trace_mode[tid] = false;
                } else if lane_trace_enter[li] {
                    in_trace_mode[tid] = true;
                }
                if trace_hit[li] {
                    perf_check_only_sent = perf_check_only_sent.wrapping_add(1);
                }
                let slot = free_slots[li];
                pdb_free_head[tid] = pdb[tid][slot].next;
                pdb[tid][slot] = PdbEntry {
                    state: PDB_ALLOCATED,
                    next: 0,
                    vaddr: vaddrs[li],
                    vctx_sig: ctx_sig,
                    vctx,
                    data: if trace_hit[li] { trace_data[li] } else { Bits::<512>::ZERO },
                    fault: 0,
                    fault_addr: 0,
                    fault_addr2: 0,
                    fault_inst: 0,
                    stamp: stamps[li],
                    token: presentation.tokens[li],
                    trace_hit: trace_hit[li],
                    from_trace: false,
                    trace_line_ref: trace_lref[li],
                    tct_hint: tct_hints[li],
                };
                if pdb_count[tid] == 0 {
                    pdb_head[tid] = slot;
                } else {
                    pdb[tid][pdb_tail[tid]].next = slot;
                }
                pdb_tail[tid] = slot;
                pdb_count[tid] = pdb_count[tid].wrapping_add(1);
                perf_allocs = perf_allocs.wrapping_add(1);
                li += 1;
            }
            if !port_ready && lanes.count > 0 {
                // Port was not ready at grant: stand in pending slots.
                held_ics = lanes.reqs;
                held_ic_count = lanes.count;
            }
        }

        // Dual fill: up to LANES oldest DataValid ledger entries fill
        // empty-or-used stages in order, including both stages in the cycle
        // the walk consumes both. One pop-by-count per fill beat.
        let mut fill_granted = false;
        let mut ti = 0;
        while ti < NT {
            let tid = rr_ptr.wrapping_add(ti) % NT;
            ti += 1;
            if squashed_tid[tid] || resteered_tid[tid] || cleared_tid[tid] {
                continue;
            }
            let ab0 = stages[tid][0];
            let ab1 = stages[tid][1];
            let shift = (!ab0.valid || used_head[tid]) && ab1.valid && !used_successor[tid];
            // Destination stages in fill order after shift/used clearing.
            let mut dests = [2usize; 2];
            let mut dest_n = 0usize;
            if shift {
                dests[0] = 1;
                dest_n = 1;
            } else {
                if !ab0.valid || used_head[tid] {
                    dests[dest_n] = 0;
                    dest_n += 1;
                }
                if !ab1.valid || used_successor[tid] {
                    dests[dest_n] = 1;
                    dest_n += 1;
                }
            }
            if dest_n > LANES {
                dest_n = LANES;
            }

            if shift {
                stages[tid][0] = ab1;
                ptr[tid] = if let Some(p) = ptr_after_shift[tid] {
                    p
                } else if consumed_tail[tid] {
                    1
                } else {
                    pure::start_granule(&ab1.stamp, ab1.pc)
                };
                stages[tid][1] = ASSEMBLE_STAGE_EMPTY;
            } else {
                if used_head[tid] {
                    stages[tid][0] = ASSEMBLE_STAGE_EMPTY;
                    ptr[tid] = -1;
                }
                if used_successor[tid] {
                    stages[tid][1] = ASSEMBLE_STAGE_EMPTY;
                }
            }

            if fill_granted || dest_n == 0 || pdb_count[tid] == 0 {
                continue;
            }
            // Collect fillable head entries: DataValid at cycle entry AND confirmed in FTQ.
            let conf = self.ftq_peek_confirmed_head.call(tid);
            let mut fill_slots = [PDB_CAP; 2];
            let mut fill_n = 0usize;
            let mut head = pdb_head[tid];
            while fill_n < dest_n && fill_n < pdb_count[tid] && fill_n < conf.count {
                if self.state_pdb[tid][head].state != PDB_DATA_VALID
                    || pdb[tid][head].state != PDB_DATA_VALID
                {
                    break;
                }
                if pdb[tid][head].token.valid && pdb[tid][head].token != conf.tokens[fill_n] {
                    break;
                }
                if let Some(ce) = conf.fts[fill_n] {
                    pdb[tid][head].stamp = pure::stamp_from_ftq(&ce);
                }
                fill_slots[fill_n] = head;
                fill_n += 1;
                head = pdb[tid][head].next;
            }
            if fill_n == 0 {
                continue;
            }
            let mut end_pcs = [0u64; 2];
            let mut fi = 0;
            while fi < fill_n {
                end_pcs[fi] = pdb[tid][fill_slots[fi]].stamp.end_pc;
                fi += 1;
            }
            if self.ftq_pop_head.try_call(PopHeadCountReq {
                tid,
                count: fill_n,
                ft_end_pcs: end_pcs,
            }).is_some() {
                let mut fi = 0;
                while fi < fill_n {
                    let slot = fill_slots[fi];
                    let ent = pdb[tid][slot];
                    let dest = dests[fi];
                    stages[tid][dest] = AssembleStage {
                        valid: true,
                        pc: ent.vaddr,
                        data: ent.data,
                        fault: ent.fault,
                        fault_addr: ent.fault_addr,
                        fault_addr2: ent.fault_addr2,
                        fault_inst: ent.fault_inst,
                        stamp: ent.stamp,
                        from_trace: ent.from_trace,
                        line_ref: ent.trace_line_ref,
                        trace_ctx: TraceCtx {
                            priv_mode: ent.vctx.cur_priv,
                            virt: ent.vctx.v,
                            satp: ent.vctx.satp,
                            vsatp: ent.vctx.vsatp,
                            hgatp: ent.vctx.hgatp,
                            perm_bits: 0,
                        },
                    };
                    pdb[tid][slot] = pure::free_pdb_entry(pdb_free_head[tid]);
                    pdb_free_head[tid] = slot;
                    pdb_head[tid] = ent.next;
                    pdb_count[tid] = pdb_count[tid].wrapping_sub(1);
                    perf_fills = perf_fills.wrapping_add(1);
                    if dest == 0 {
                        ptr[tid] = pure::start_granule(&ent.stamp, ent.vaddr);
                    }
                    fi += 1;
                }
                fill_granted = true;
            }
        }

        if NT > 1 {
            rr_ptr = rr_ptr.wrapping_add(1) % NT;
        }

        // ---- Step 6: Drain only the cycle-entry queue prefix ----
        if self.pending_decode_drain.valid() {
            let dreq = self.pending_decode_drain.peek();
            let dtid = dreq.tid_sel;
            if dreq.tid_sel_valid && dtid < NT && !squashed_tid[dtid] {
                let entry_count = self.state_fq_count[dtid];
                let size = if held_drain_len > 0 {
                    held_drain_len
                } else if entry_count < W {
                    entry_count
                } else {
                    W
                };
                if size > 0 && !self.fetch_to_decode.rdy() {
                    held_drain_len = size;
                } else {
                    self.pending_decode_drain.consume();
                    held_drain_len = 0;
                }
                if size > 0 && held_drain_len == 0 {
                    let mut out = FetchToDecodeReq::<W, NT> {
                        valid: [false; W],
                        insts: [DYN_INST_FD_EMPTY; W],
                        size: 0,
                        tid_not_empty: [false; NT],
                    };
                    let mut n = 0usize;
                    while n < size {
                        let mut inst = fq_data[dtid][fq_head[dtid]];
                        fq_head[dtid] = fq_head[dtid].wrapping_add(1) % FQ_CAP;
                        fq_count[dtid] = fq_count[dtid].wrapping_sub(1);
                        inst.seqnum = seq_ctr;
                        seq_ctr = seq_ctr.wrapping_add(1);
                        out.insts[n] = inst;
                        out.valid[n] = true;
                        n = n.wrapping_add(1);
                    }
                    out.size = n;
                    let mut k = 0;
                    while k < NT {
                        out.tid_not_empty[k] = fq_count[k] > 0;
                        k += 1;
                    }
                    self.fetch_to_decode.call(out);
                }
            } else {
                self.pending_decode_drain.consume();
                held_drain_len = 0;
            }
        }

        // ---- Step 7: Dispatch persistent #129 I-cache req & Q12 fence.i flush ----
        if held_ic_count > 0 && self.icache_req.rdy() {
            let lanes = FetchReqLanes { reqs: held_ics, count: held_ic_count };
            let accepted = self.icache_req.call(lanes);
            let accepted = if accepted > held_ic_count { held_ic_count } else { accepted };
            // Refused younger lanes stay in their pending slots, in order.
            let mut kept = [FETCH_TO_ICACHE_REQ_EMPTY; 2];
            let mut ki = 0;
            while accepted + ki < held_ic_count {
                kept[ki] = held_ics[accepted + ki];
                ki += 1;
            }
            held_ics = kept;
            held_ic_count -= accepted;
        }
        if held_fl_valid && self.icache_flush.rdy() {
            self.icache_flush.call(held_fl);
            held_fl_valid = false;
            held_fl = ICACHE_FLUSH_REQ_EMPTY;
        }

        self.next_step.set(FetchStepDelta {
            seq_num_counter: seq_ctr,
            rr_ptr,
            held_drain_len,
            status,
            ptr,
            assembly_sealed: sealed,
            peek_rearm,
            in_trace_mode,
            interrupt_pending: int_pend,
            trap_pending: trap_pend,
            stages,
            pdb,
            pdb_head,
            pdb_tail,
            pdb_count,
            pdb_free_head,
            fq_data,
            fq_head,
            fq_count,
            resteer,
            held_icache_req_count: held_ic_count,
            held_icache_reqs: held_ics,
            held_flush_valid: held_fl_valid,
            held_flush: held_fl,
            perf_pdb_allocs: perf_allocs,
            perf_ab_fills: perf_fills,
            perf_straddle_emitted: perf_straddles,
            perf_fault_seal_cycles,
            perf_check_only_sent,
            perf_check_hits,
            perf_check_misses,
            perf_line_ref_revokes,
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        self.state_decode_squash = self.pending_decode_squash.try_consume();
        if let Some(d) = self.next_step.try_consume() {
            self.state_seq_num_counter = d.seq_num_counter;
            self.state_rr_ptr = d.rr_ptr;
            self.state_held_drain_len = d.held_drain_len;
            self.state_status = d.status;
            self.state_ptr = d.ptr;
            self.state_assembly_sealed = d.assembly_sealed;
            self.state_peek_rearm = d.peek_rearm;
            self.state_in_trace_mode = d.in_trace_mode;
            self.state_interrupt_pending = d.interrupt_pending;
            self.state_trap_pending = d.trap_pending;
            self.state_stages = d.stages;
            self.state_pdb = d.pdb;
            self.state_pdb_head = d.pdb_head;
            self.state_pdb_tail = d.pdb_tail;
            self.state_pdb_count = d.pdb_count;
            self.state_pdb_free_head = d.pdb_free_head;
            self.state_fq_data = d.fq_data;
            self.state_fq_head = d.fq_head;
            self.state_fq_count = d.fq_count;
            self.state_resteer = d.resteer;
            self.state_held_icache_req_count = d.held_icache_req_count;
            self.state_held_icache_reqs = d.held_icache_reqs;
            self.state_held_flush_valid = d.held_flush_valid;
            self.state_held_flush = d.held_flush;
            probe!(self.state_perf_pdb_allocs += d.perf_pdb_allocs);
            probe!(self.state_perf_ab_fills += d.perf_ab_fills);
            probe!(self.state_perf_straddle_emitted += d.perf_straddle_emitted);
            probe!(self.state_perf_fault_seal_cycles += d.perf_fault_seal_cycles);
            probe!(self.state_perf_check_only_sent += d.perf_check_only_sent);
            probe!(self.state_perf_check_hits += d.perf_check_hits);
            probe!(self.state_perf_check_misses += d.perf_check_misses);
            probe!(self.state_perf_line_ref_revokes += d.perf_line_ref_revokes);
        }
    }
}

// ---- Phase 1I: Ordinary Fetch Provisional Ledger & Confirmation Binding (Fetch §§3–5, 4.2a) ----
// - Tracks provisional window requests keyed by `(FtToken, txn_id)`.
// - Supports arbitrary dual-service reversed replies, first-lane-only acceptance,
//   override keeping reusable bytes when window_base/context still match,
//   discarded entries holding txn_id until single response drains (stale faults
//   never wake walk or set seal), and gating assembly/fill strictly on confirmation.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub enum ProvLedgerState {
    #[default]
    Free,
    Allocated,
    DataValid,
    Discarded,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct ProvLedgerEntry {
    pub state: ProvLedgerState,
    pub token: crate::cl::types::FtToken,
    pub txn_id: u16,
    pub window_base: u64,
    pub confirmed: bool,
    pub bb_idx: Option<u16>,
    pub fault: bool,
    pub data_word: u64,
    pub straddle_split: bool,
}

pub const PROV_LEDGER_ENTRY_EMPTY: ProvLedgerEntry = ProvLedgerEntry {
    state: ProvLedgerState::Free,
    token: crate::cl::types::FT_TOKEN_EMPTY,
    txn_id: 0,
    window_base: 0,
    confirmed: false,
    bb_idx: None,
    fault: false,
    data_word: 0,
    straddle_split: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct ProvAllocReq {
    pub token: crate::cl::types::FtToken,
    pub window_base: u64,
    pub straddle_split: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct ProvReplyMsg {
    pub txn_id: u16,
    pub fault: bool,
    pub data_word: u64,
}

#[cl_component]
pub struct FetchProvisionalLedgerCL<const DEPTH: usize = 8, const DECODE_W: usize = 4> {
    #[state(default = [PROV_LEDGER_ENTRY_EMPTY; DEPTH])]
    pub entries: [ProvLedgerEntry; DEPTH],
    #[state(default = 0)]
    pub head: usize,
    #[state(default = 0)]
    pub count: usize,
    #[state(default = 1)]
    pub next_txn_id: u16,
    #[state(default = 0)]
    pub last_assembled_count: usize,
    #[state(default = false)]
    pub fault_surfaced: bool,
    #[state(default = false)]
    pub false_terminal_at_split: bool,

    #[probe(state, layer = "perf", default = 0)]
    pub perf_stale_faults_dropped: ratchet::ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_reused_bytes_on_override: ratchet::ProbeState<u64>,

    #[pending(vis = bypass)]
    pending_alloc: ratchet::PendingBatch<ProvAllocReq, 2>,
    #[pending(vis = bypass)]
    pending_reply: ratchet::PendingBatch<ProvReplyMsg, 2>,
    #[pending(vis = bypass)]
    pending_confirm: ratchet::PendingBatch<(crate::cl::types::FtToken, u16), 2>,
    #[pending(vis = bypass)]
    pending_override: ratchet::Pending<(crate::cl::types::FtToken, u64)>,
    #[pending(vis = bypass)]
    pending_cancel_suffix: ratchet::Pending<(crate::cl::types::FtToken, bool)>,
    #[pending(vis = bypass)]
    pending_try_assemble: ratchet::Pending<bool>,
}

impl<const DEPTH: usize, const DECODE_W: usize> FetchProvisionalLedgerCL<DEPTH, DECODE_W> {
    pub fn construct() -> Self {
        assert!(DEPTH >= 2 && DECODE_W >= 1 && DECODE_W <= 8);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const DEPTH: usize, const DECODE_W: usize> FetchProvisionalLedgerCL<DEPTH, DECODE_W> {
    #[callee(vis = bypass)]
    pub fn alloc_lane(&mut self, req: ProvAllocReq) -> Option<u16> {
        let mut live_or_disc = 0usize;
        let mut i = 0usize;
        while i < DEPTH {
            if self.entries[i].state != ProvLedgerState::Free {
                live_or_disc = live_or_disc.wrapping_add(1);
            }
            i = i.wrapping_add(1);
        }
        if live_or_disc.wrapping_add(self.pending_alloc.len()) >= DEPTH {
            return None;
        }
        let tid = self.next_txn_id.wrapping_add(self.pending_alloc.len() as u16);
        self.pending_alloc.push(req);
        Some(tid)
    }

    #[callee(vis = bypass)]
    pub fn receive_reply(&mut self, msg: ProvReplyMsg) {
        self.pending_reply.push(msg);
    }

    #[callee(vis = bypass)]
    pub fn bind_confirm(&mut self, token: crate::cl::types::FtToken, bb_idx: u16) {
        self.pending_confirm.push((token, bb_idx));
    }

    /// Override prediction on `token`; reuses buffered bytes if `new_window_base` matches.
    #[callee(vis = bypass)]
    pub fn apply_override(&mut self, token: crate::cl::types::FtToken, new_window_base: u64) {
        self.pending_override.set((token, new_window_base));
    }

    /// Detach cancelled suffix from `token` (`inclusive=true` for retry).
    #[callee(vis = bypass)]
    pub fn cancel_suffix(&mut self, token: crate::cl::types::FtToken, inclusive: bool) {
        self.pending_cancel_suffix.set((token, inclusive));
    }

    /// Attempt to assemble up to 2 ready confirmed head FTs (respects DECODE_W & confirmation gate).
    #[callee(vis = bypass)]
    pub fn try_assemble(&mut self) {
        self.pending_try_assemble.set(true);
    }

    #[commit]
    pub fn commit(&mut self) {
        self.last_assembled_count = 0;
        self.fault_surfaced = false;
        self.false_terminal_at_split = false;

        // 1. Apply provisional suffix cancel BEFORE responses (Fetch §4.2a).
        if let Some((tok, inclusive)) = self.pending_cancel_suffix.try_consume() {
            let mut found = false;
            let mut i = 0usize;
            while i < self.count {
                let pos = (self.head.wrapping_add(i)) % DEPTH;
                if self.entries[pos].token == tok
                    && self.entries[pos].state != ProvLedgerState::Free
                    && self.entries[pos].state != ProvLedgerState::Discarded
                {
                    found = true;
                    if !inclusive {
                        i = i.wrapping_add(1);
                        continue;
                    }
                }
                if found {
                    match self.entries[pos].state {
                        ProvLedgerState::Allocated => {
                            // Sent entry stays Discarded until its single response drains (no txn_id reuse).
                            self.entries[pos].state = ProvLedgerState::Discarded;
                            self.entries[pos].confirmed = false;
                        }
                        ProvLedgerState::DataValid => {
                            self.entries[pos] = PROV_LEDGER_ENTRY_EMPTY;
                        }
                        _ => {}
                    }
                }
                i = i.wrapping_add(1);
            }
        }

        // 2. Override check: reuse bytes if window_base still matches.
        if let Some((tok, new_wb)) = self.pending_override.try_consume() {
            let mut i = 0usize;
            while i < DEPTH {
                if self.entries[i].token == tok
                    && (self.entries[i].state == ProvLedgerState::Allocated
                        || self.entries[i].state == ProvLedgerState::DataValid)
                {
                    if self.entries[i].window_base == new_wb {
                        probe!(self.perf_reused_bytes_on_override += 1);
                    } else {
                        self.entries[i].state = ProvLedgerState::Discarded;
                    }
                }
                i = i.wrapping_add(1);
            }
        }

        // 3. Process replies (supports reversed replies; discarded fault drops silently).
        for rep in self.pending_reply.drain() {
            let mut i = 0usize;
            while i < DEPTH {
                if self.entries[i].txn_id == rep.txn_id {
                    match self.entries[i].state {
                        ProvLedgerState::Allocated => {
                            self.entries[i].state = ProvLedgerState::DataValid;
                            self.entries[i].fault = rep.fault;
                            self.entries[i].data_word = rep.data_word;
                        }
                        ProvLedgerState::Discarded => {
                            if rep.fault {
                                probe!(self.perf_stale_faults_dropped += 1);
                            }
                            // Single response drained -> free slot now!
                            self.entries[i] = PROV_LEDGER_ENTRY_EMPTY;
                        }
                        _ => {}
                    }
                    break;
                }
                i = i.wrapping_add(1);
            }
        }

        // 4. Bind confirmations.
        for (tok, bb_idx) in self.pending_confirm.drain() {
            let mut i = 0usize;
            while i < DEPTH {
                if self.entries[i].token == tok
                    && (self.entries[i].state == ProvLedgerState::Allocated
                        || self.entries[i].state == ProvLedgerState::DataValid)
                {
                    self.entries[i].confirmed = true;
                    self.entries[i].bb_idx = Some(bb_idx);
                    break;
                }
                i = i.wrapping_add(1);
            }
        }

        // 5. Try assemble head prefix (strictly gated on confirmed && DataValid).
        if self.pending_try_assemble.try_consume().unwrap_or(false) {
            let mut assembled = 0usize;
            while assembled < 2 && self.count > 0 {
                let h = self.head;
                let e = self.entries[h];
                if e.state == ProvLedgerState::Free {
                    self.head = (h.wrapping_add(1)) % DEPTH;
                    self.count = self.count.wrapping_sub(1);
                    continue;
                }
                if e.state == ProvLedgerState::DataValid && e.confirmed {
                    if e.fault {
                        self.fault_surfaced = true;
                        self.entries[h] = PROV_LEDGER_ENTRY_EMPTY;
                        self.head = (h.wrapping_add(1)) % DEPTH;
                        self.count = self.count.wrapping_sub(1);
                        break;
                    }
                    if e.straddle_split {
                        self.false_terminal_at_split = true;
                    }
                    self.entries[h] = PROV_LEDGER_ENTRY_EMPTY;
                    self.head = (h.wrapping_add(1)) % DEPTH;
                    self.count = self.count.wrapping_sub(1);
                    assembled = assembled.wrapping_add(1);
                } else {
                    // Unconfirmed or still waiting for data -> STOP (no assembly before confirmation).
                    break;
                }
            }
            self.last_assembled_count = assembled;
        }

        // 6. Allocate new provisional lanes.
        for req in self.pending_alloc.drain() {
            let pos = (self.head.wrapping_add(self.count)) % DEPTH;
            if self.entries[pos].state == ProvLedgerState::Free && self.count < DEPTH {
                let tid = self.next_txn_id;
                self.next_txn_id = if tid == u16::MAX { 1 } else { tid.wrapping_add(1) };
                self.entries[pos] = ProvLedgerEntry {
                    state: ProvLedgerState::Allocated,
                    token: req.token,
                    txn_id: tid,
                    window_base: req.window_base,
                    confirmed: false,
                    bb_idx: None,
                    fault: false,
                    data_word: 0,
                    straddle_split: req.straddle_split,
                };
                self.count = self.count.wrapping_add(1);
            }
        }
    }
}

// ---- Phase 2C: Fetch Trace Arbitration & Check-Only Reissue (Fetch §§4.2a, 4.4a, 4.6) ----
// Joins final FT stamps and ICache/TraceCache access results, picks one owner per
// instruction (ordinary vs trace), gates new `check_only` reads ONLY after entering
// trace mode, allows a definitive tag miss to request ordinary data before S5, and
// reissues missing bytes on the existing ledger owner even with a parked cursor or
// full ledger.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub enum FetchOwnerKind {
    #[default]
    None,
    Ordinary,
    Trace,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct FetchTraceSlot {
    pub valid: bool,
    pub token: crate::cl::types::FtToken,
    pub check_only_sent: bool,
    pub check_drained: bool,
    pub data_ready: bool,
    pub pending_data_reissue: bool,
    pub fault: bool,
    pub confirmed: bool,
    pub trace_hit_ready: bool,
    pub trace_definite_miss: bool,
    pub owner: FetchOwnerKind,
}

pub const FETCH_TRACE_SLOT_EMPTY: FetchTraceSlot = FetchTraceSlot {
    valid: false,
    token: crate::cl::types::FT_TOKEN_EMPTY,
    check_only_sent: false,
    check_drained: false,
    data_ready: false,
    pending_data_reissue: false,
    fault: false,
    confirmed: false,
    trace_hit_ready: false,
    trace_definite_miss: false,
    owner: FetchOwnerKind::None,
};

#[cl_component]
pub struct FetchTraceArbCL<const DEPTH: usize = 8> {
    #[state(default = [FETCH_TRACE_SLOT_EMPTY; DEPTH])]
    pub slots: [FetchTraceSlot; DEPTH],
    #[state(default = 0)]
    pub head: usize,
    #[state(default = 0)]
    pub count: usize,
    /// Only new requests AFTER entering trace mode can set `icache_req_check_only`.
    #[state(default = false)]
    pub in_trace_mode: bool,
    #[state(default = false)]
    pub cursor_parked: bool,
    #[state(default = false)]
    pub last_reissue_fired: bool,
    #[state(default = FetchOwnerKind::None)]
    pub last_transfer_owner: FetchOwnerKind,

    #[probe(state, layer = "perf", default = 0)]
    pub perf_check_only_issued: ratchet::ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_data_reissues: ratchet::ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_trace_transfers: ratchet::ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_ord_transfers: ratchet::ProbeState<u64>,

    #[pending(vis = bypass)]
    pending_alloc: ratchet::Pending<crate::cl::types::FtToken>,
    #[pending(vis = bypass)]
    pending_set_trace_mode: ratchet::Pending<bool>,
    #[pending(vis = bypass)]
    pending_set_parked: ratchet::Pending<bool>,
    #[pending(vis = bypass)]
    pending_access_event: ratchet::Pending<(crate::cl::types::FtToken, bool, bool, bool, bool, bool)>,
    #[pending(vis = bypass)]
    pending_confirm: ratchet::Pending<crate::cl::types::FtToken>,
    #[pending(vis = bypass)]
    pending_step_arb: ratchet::Pending<bool>,
    #[pending(vis = bypass)]
    pending_squash: ratchet::Pending<bool>,
}

impl<const DEPTH: usize> FetchTraceArbCL<DEPTH> {
    pub fn construct() -> Self {
        assert!(DEPTH >= 2);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const DEPTH: usize> FetchTraceArbCL<DEPTH> {
    #[callee(vis = bypass)]
    pub fn alloc_entry(&mut self, token: crate::cl::types::FtToken) -> bool {
        if self.count >= DEPTH {
            return false;
        }
        self.pending_alloc.set(token);
        true
    }

    #[callee(vis = bypass)]
    pub fn set_trace_mode(&mut self, enabled: bool) {
        self.pending_set_trace_mode.set(enabled);
    }

    #[callee(vis = bypass)]
    pub fn set_cursor_parked(&mut self, parked: bool) {
        self.pending_set_parked.set(parked);
    }

    /// Report access/lookup progress for `token`:
    /// `(check_drained, data_ready, fault, trace_hit_ready, trace_definite_miss)`.
    #[callee(vis = bypass)]
    pub fn report_access(
        &mut self,
        token: crate::cl::types::FtToken,
        check_drained: bool,
        data_ready: bool,
        fault: bool,
        trace_hit_ready: bool,
        trace_definite_miss: bool,
    ) {
        self.pending_access_event
            .set((token, check_drained, data_ready, fault, trace_hit_ready, trace_definite_miss));
    }

    #[callee(vis = bypass)]
    pub fn confirm_token(&mut self, token: crate::cl::types::FtToken) {
        self.pending_confirm.set(token);
    }

    #[callee(vis = bypass)]
    pub fn step_arbiter(&mut self) {
        self.pending_step_arb.set(true);
    }

    #[callee(vis = bypass)]
    pub fn squash(&mut self) {
        self.pending_squash.set(true);
    }

    #[commit]
    pub fn commit(&mut self) {
        self.last_reissue_fired = false;
        self.last_transfer_owner = FetchOwnerKind::None;

        if self.pending_squash.try_consume().unwrap_or(false) {
            self.slots = [FETCH_TRACE_SLOT_EMPTY; DEPTH];
            self.head = 0;
            self.count = 0;
            self.in_trace_mode = false;
            return;
        }

        if let Some(tm) = self.pending_set_trace_mode.try_consume() {
            self.in_trace_mode = tm;
        }
        if let Some(pk) = self.pending_set_parked.try_consume() {
            self.cursor_parked = pk;
        }

        // 1. Allocate new entry (gates check_only strictly on `in_trace_mode`).
        if let Some(tok) = self.pending_alloc.try_consume() {
            if self.count < DEPTH {
                let pos = (self.head.wrapping_add(self.count)) % DEPTH;
                self.slots[pos] = FetchTraceSlot {
                    valid: true,
                    token: tok,
                    check_only_sent: self.in_trace_mode,
                    check_drained: false,
                    data_ready: false,
                    pending_data_reissue: false,
                    fault: false,
                    confirmed: false,
                    trace_hit_ready: false,
                    trace_definite_miss: false,
                    owner: FetchOwnerKind::None,
                };
                self.count = self.count.wrapping_add(1);
                if self.in_trace_mode {
                    probe!(self.perf_check_only_issued += 1);
                }
            }
        }

        // 2. Apply access/lookup progress.
        if let Some((tok, chk_dr, data_rdy, fault, tr_hit, tr_miss)) =
            self.pending_access_event.try_consume()
        {
            let mut i = 0usize;
            while i < self.count {
                let pos = (self.head.wrapping_add(i)) % DEPTH;
                if self.slots[pos].valid && self.slots[pos].token == tok {
                    if chk_dr {
                        self.slots[pos].check_drained = true;
                    }
                    if data_rdy {
                        self.slots[pos].data_ready = true;
                        self.slots[pos].pending_data_reissue = false;
                    }
                    if fault {
                        self.slots[pos].fault = true;
                        // Fault cancels pending data reissue bit and takes ordinary path.
                        self.slots[pos].pending_data_reissue = false;
                    }
                    if tr_hit {
                        self.slots[pos].trace_hit_ready = true;
                    }
                    if tr_miss {
                        self.slots[pos].trace_definite_miss = true;
                        // Definitive tag miss on a check-only slot sets pending_data_reissue even before S5!
                        if self.slots[pos].check_only_sent && !self.slots[pos].data_ready && !self.slots[pos].fault {
                            self.slots[pos].pending_data_reissue = true;
                        }
                    }
                    break;
                }
                i = i.wrapping_add(1);
            }
        }

        // 3. Apply confirmation.
        if let Some(ctok) = self.pending_confirm.try_consume() {
            let mut i = 0usize;
            while i < self.count {
                let pos = (self.head.wrapping_add(i)) % DEPTH;
                if self.slots[pos].valid && self.slots[pos].token == ctok {
                    self.slots[pos].confirmed = true;
                    break;
                }
                i = i.wrapping_add(1);
            }
        }

        // 4. Step arbiter: reissue missing bytes (works even with parked cursor & full ledger)
        //    and transfer oldest confirmed ready owner (fault -> ordinary; else trace if hit; else ordinary).
        if self.pending_step_arb.try_consume().unwrap_or(false) && self.count > 0 {
            let h = self.head;
            // Reissue check on existing owner (ignores `cursor_parked` and full ledger!).
            if self.slots[h].pending_data_reissue && self.slots[h].check_drained && !self.slots[h].fault {
                self.slots[h].pending_data_reissue = false;
                self.slots[h].check_only_sent = false;
                self.last_reissue_fired = true;
                probe!(self.perf_data_reissues += 1);
            } else if self.slots[h].confirmed {
                if self.slots[h].fault {
                    self.last_transfer_owner = FetchOwnerKind::Ordinary;
                    self.slots[h] = FETCH_TRACE_SLOT_EMPTY;
                    self.head = (h.wrapping_add(1)) % DEPTH;
                    self.count = self.count.wrapping_sub(1);
                    probe!(self.perf_ord_transfers += 1);
                } else if self.slots[h].trace_hit_ready {
                    self.last_transfer_owner = FetchOwnerKind::Trace;
                    self.slots[h] = FETCH_TRACE_SLOT_EMPTY;
                    self.head = (h.wrapping_add(1)) % DEPTH;
                    self.count = self.count.wrapping_sub(1);
                    probe!(self.perf_trace_transfers += 1);
                } else if self.slots[h].data_ready {
                    self.last_transfer_owner = FetchOwnerKind::Ordinary;
                    self.slots[h] = FETCH_TRACE_SLOT_EMPTY;
                    self.head = (h.wrapping_add(1)) % DEPTH;
                    self.count = self.count.wrapping_sub(1);
                    probe!(self.perf_ord_transfers += 1);
                }
            }
        }
    }
}
