//! LSQv2_LoadUnit — s0–s3 load pipeline + Vector-LDU cflow coalescing
//! (`docs/spec/block/LSQv2_LoadUnit_SubBlock_Spec.md`).
//!
//! Houses `LOAD_PORTS` (3) shared pipeline instances plus the Vector-LDU s0a
//! coalesce stage, `s0_loss_streak` preemption bound, persistent `state_early_fired`
//! dedupe records, split-load partial RF write state, and LR/AMO completion hooks.

use crate::cl::lsq_v2::config::{LOAD_PORTS, MAX_FLOW_NUM, REISSUE_PREEMPT_BOUND, VLEN, VLENB};
use crate::cl::lsq_v2::lrq::{
    LrqKillCflowReq, LrqReissueItem, LrqResolvedAddr, LrqUopInfo, C_AQ, C_DM, C_FF, C_MA,
    C_PSQ_BANK, C_RAR, C_RAW, C_SMF, C_SMF_SNAP, C_SO, C_ST, C_ST_FENCE, C_TM,
    LRQ_REISSUE_ITEM_EMPTY, LRQ_RESOLVED_ADDR_EMPTY, LRQ_UOP_INFO_EMPTY,
};

const LRQ_HINT_BIT: usize = 1usize << 12;
use crate::cl::lsq_v2::psq::{
    self, PsqForwardResp, PsqForwardS4Resp, PsqFwdPrefilterItem, PsqFwdQueryItem,
    FWD_OUT_CBO_BLOCKED, FWD_OUT_DATA_INVALID, FWD_OUT_HIT, FWD_OUT_INCOMPLETE, FWD_OUT_PSQ_BANK,
    PSQ_FWD_PREFILTER_ITEM_EMPTY, PSQ_FWD_QUERY_ITEM_EMPTY, PSQ_FWD_RESP_EMPTY,
    PSQ_FWD_S4_RESP_EMPTY, PSQ_IDX_NONE,
};
use crate::cl::lsq_v2::rar::{
    RarQueryItem, RarResp, RAR_ALLOC_NONE, RAR_QUERY_ITEM_EMPTY, RAR_RESP_EMPTY,
};
use crate::cl::lsq_v2::raw::{
    RawRegItem, RawResp, RAW_ALLOC_NONE, RAW_REG_ITEM_EMPTY, RAW_RESP_EMPTY,
};
use crate::cl::lsq_v2::types::{
    self, BankByteEntry, CflowBeat, DtlbTranslateReq, DtlbTranslateResult,
    ASYNC_FAULT_DEVICE_LOAD, ASYNC_FAULT_NC_LR_UNSUPPORTED, BANK_BYTE_EMPTY, CFLOW_BEAT_EMPTY,
    CMD_ATOM_W, CMD_LD, CMD_LD_X, DTLB_TRANSLATE_RESULT_EMPTY, VIOL_RAR_FLUSH_AFTER,
};
use crate::cl::types::{
    DcacheBankByte, FaultInfo, PairedLoadResp, PairedLoadStatus, DCACHE_BANK_MAP_EMPTY, FAULT_NONE,
    MEM_TYPE_CACHEABLE,
};
use ratchet::{cl_component, cl_impl, ClTrace, Pending, PendingBatch};

/// One coalesced cflow produced by s0a (Vector-LDU / Vector-STA shared shape).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct CoalescedCflow {
    pub valid: bool,
    pub line_vaddr: u64,
    pub bank_map: [BankByteEntry; VLENB],
    /// Destination/source byte mask in the VLENB register (one bit per byte).
    pub reg_byte_mask: u16,
    /// For each active reg byte `rb` in `reg_byte_mask`, source bank `0..VLENB` in the cflow beat.
    pub reg_to_bank: [u8; VLENB],
    /// For each present bank `bk` in `bank_map`, source reg byte `0..VLENB` for vector stores.
    pub bank_to_reg: [u8; VLENB],
    /// Element indices mapped into this cflow (ascending, compatibility mirror).
    pub elem_set: [u8; MAX_FLOW_NUM],
    /// 64-bit bank-indexed local element ordinals (`4b x 16 banks`, LSQ-100/106/115).
    pub bank_to_elem: u64,
    pub elem_count: u8,
    pub misaligned: bool,
    pub fault_elem: u16,
    /// First (smallest) global element in this cflow
    /// (StoreUnit section 3.2 #4 fault elem form).
    pub first_elem: u16,
}

pub const COALESCED_CFLOW_EMPTY: CoalescedCflow = CoalescedCflow {
    valid: false,
    line_vaddr: 0,
    bank_map: [BANK_BYTE_EMPTY; VLENB],
    reg_byte_mask: 0,
    reg_to_bank: [0; VLENB],
    bank_to_reg: [0; VLENB],
    elem_set: [0; MAX_FLOW_NUM],
    bank_to_elem: 0,
    elem_count: 0,
    misaligned: false,
    fault_elem: 0,
    first_elem: 0,
};

/// Result of coalescing one uop's active flows into up to `MAX_FLOW_NUM` cflows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct CoalescePlan {
    pub count: usize,
    pub cflows: [CoalescedCflow; MAX_FLOW_NUM],
}

pub const COALESCE_PLAN_EMPTY: CoalescePlan = CoalescePlan {
    count: 0,
    cflows: [COALESCED_CFLOW_EMPTY; MAX_FLOW_NUM],
};

/// Scalar `execute_load` v2 payload (Block §3.1, LoadUnit §1.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ScalarExecLoadReq {
    pub valid: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub sre_id: u32,
    pub pc: u64,
    pub lq_idx: u32,
    pub lq_pos: u64,
    pub sq_snap: u32,
    pub vaddr: u64,
    pub size: u8,
    pub is_signed: bool,
    pub dest_phys_reg: usize,
    pub is_lr: bool,
    pub is_amo_half: bool,
    pub strictly_ordered: bool,
    pub aq_class: bool,
    /// Youngest older aq load-half lq_idx (Grill 3):
    /// dispatch-latched by Parent, C_AQ park reference.
    pub aq_ref_valid: bool,
    pub aq_ref_lq_idx: u32,
    pub force_virt: bool,
    pub load_execute: bool,
    pub ss_dep_valid: bool,
    pub ss_dep_sq_idx: u32,
    pub ss_dep_strict: bool,
    /// VSQ liveness of the ss_dep target at dispatch
    /// stamp; a stale non-strict target clears C_MA.
    pub ss_dep_live: bool,
    /// AMO pair identity + STD mark for the C_ST gate.
    pub amo_sq_phys_idx: u32,
    pub amo_std_done: bool,
    pub cluster_id: usize,
    pub iq_local_id: usize,
}

pub const SCALAR_EXEC_LOAD_EMPTY: ScalarExecLoadReq = ScalarExecLoadReq {
    valid: false,
    tid: 0,
    rob_idx: 0,
    sre_id: 0,
    pc: 0,
    lq_idx: 0,
    lq_pos: 0,
    sq_snap: 0,
    vaddr: 0,
    size: 0,
    is_signed: false,
    dest_phys_reg: 0,
    is_lr: false,
    is_amo_half: false,
    strictly_ordered: false,
    aq_class: false,
    aq_ref_valid: false,
    aq_ref_lq_idx: 0,
    force_virt: false,
    load_execute: false,
    ss_dep_valid: false,
    ss_dep_sq_idx: 0,
    ss_dep_strict: false,
    ss_dep_live: true,
    amo_sq_phys_idx: 0,
    amo_std_done: false,
    cluster_id: 0,
    iq_local_id: 0,
};

/// Vector `execute_vec_load` payload (Block §3.5(a), LoadUnit §1.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VecExecLoadReq {
    pub valid: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub base_vaddr: u64,
    pub stride: i64,
    pub idx_operand: u128,
    pub vma_mask: u16,
    pub old_vd: [u8; VLENB],
    pub mb_index: u16,
    pub lq_idx: u32,
    pub lq_pos: u64,
    pub sq_snap: u32,
    pub sre_id: u32,
    pub pc: u64,
    pub vec_mode: u8,
    pub sew: u8,
    pub eew: u8,
    pub nf: u8,
    pub vl: u16,
    pub vstart: u16,
    pub ns_ls_elem: u8,
    pub field_idx: u8,
    pub chunk_idx: u8,
    pub ordered: bool,
    pub idx_eew: u8,
    /// Per-uop ordering marks from the Parent pending
    /// table (Block section 3.6): generation gate input.
    pub strictly_ordered: bool,
    pub aq_class: bool,
    pub aq_ref_valid: bool,
    pub aq_ref_lq_idx: u32,
    pub ss_dep_valid: bool,
    pub ss_dep_sq_idx: u32,
    pub ss_dep_strict: bool,
    pub ss_dep_live: bool,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    /// LSQ-15 indexed operand beat index (3-bit) & last-beat marker (chunk-major uopIdx = chunk*(nf+1)+field).
    pub idx_beat_idx: u8,
    pub idx_beat_last: bool,
}

pub const VEC_EXEC_LOAD_EMPTY: VecExecLoadReq = VecExecLoadReq {
    valid: false,
    tid: 0,
    rob_idx: 0,
    uop_idx: 0,
    base_vaddr: 0,
    stride: 0,
    idx_operand: 0,
    vma_mask: 0,
    old_vd: [0; VLENB],
    mb_index: 0,
    lq_idx: 0,
    lq_pos: 0,
    sq_snap: 0,
    sre_id: 0,
    pc: 0,
    vec_mode: 0,
    sew: 8,
    eew: 8,
    nf: 0,
    vl: 0,
    vstart: 0,
    ns_ls_elem: 0,
    field_idx: 0,
    chunk_idx: 0,
    ordered: false,
    idx_eew: 8,
    strictly_ordered: false,
    aq_class: false,
    aq_ref_valid: false,
    aq_ref_lq_idx: 0,
    ss_dep_valid: false,
    ss_dep_sq_idx: 0,
    ss_dep_strict: false,
    ss_dep_live: true,
    cluster_id: 0,
    iq_local_id: 0,
    idx_beat_idx: 0,
    idx_beat_last: true,
};

/// Registered ordering-gate frontier snapshot pushed by
/// Parent every cycle (LoadUnit section 1.3 reads, section
/// 3.3 gate). The gate evaluates on this registered
/// snapshot, never a combinational frontier chain
/// (FO4 high tier).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct LoadGateTick<const NT: usize = 1> {
    pub drain: [u32; NT],
    pub st_addr_ready: [u32; NT],
    pub ld_wb_ptr: [u32; NT],
    pub rob_head: [u32; NT],
    pub rob_head_valid: [bool; NT],
    pub vsq_id_w: u32,
    pub lq_id_w: u32,
}

impl<const NT: usize> Default for LoadGateTick<NT> {
    fn default() -> Self {
        Self {
            drain: [0; NT],
            st_addr_ready: [0; NT],
            ld_wb_ptr: [0; NT],
            rob_head: [0; NT],
            rob_head_valid: [false; NT],
            vsq_id_w: 9,
            lq_id_w: 9,
        }
    }
}

/// E3 D-Cache load PA request (`LoadToDCacheReq`, Block §3.1, LoadUnit §1.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LoadPaReq {
    pub valid: bool,
    /// LoadUnit pipeline lane that issued this pass; the
    /// independent PA read names this lane at L1DCache
    /// (spec 1.4). Vector passes issue on lane 0 only.
    pub lane: usize,
    pub paddr: u64,
    pub size: u8,
    pub bank_map: [BankByteEntry; VLENB],
    pub idx: usize,
    pub is_frag1: bool,
    pub memory_type: u8,
    pub cflow_hint: usize, // lrq_entry_id
    pub excl: bool,
    pub tid: usize,
    /// Per-hart order position, stamped by the Parent (the
    /// one order allocator) at emission to the core bridge;
    /// 0 in the LoadUnit latch before that stamp.
    pub order: u64,
    /// `cflow_hint` is a live LRQ slot (paired or reissue pass),
    /// so Parent may record dcache echo issued/landed on it.
    pub lrq_allocated: bool,
}

pub const LOAD_PA_REQ_EMPTY: LoadPaReq = LoadPaReq {
    valid: false,
    lane: 0,
    paddr: 0,
    size: 0,
    bank_map: [BANK_BYTE_EMPTY; VLENB],
    idx: 0,
    is_frag1: false,
    memory_type: MEM_TYPE_CACHEABLE,
    cflow_hint: 0,
    excl: false,
    tid: 0,
    order: 0,
    lrq_allocated: false,
};

/// E3 D-Cache load PA response (`LoadDCacheResp`, Block §3.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LoadPaResp {
    pub valid: bool,
    pub idx: usize,
    pub is_frag1: bool,
    pub beat: CflowBeat,
    pub fault: u16,
    pub cflow_hint: usize,
    pub exok: bool,
}

pub const LOAD_PA_RESP_EMPTY: LoadPaResp = LoadPaResp {
    valid: false,
    idx: 0,
    is_frag1: false,
    beat: CFLOW_BEAT_EMPTY,
    fault: 0,
    cflow_hint: 0,
    exok: false,
};

/// One LoadUnit s3 completion / replay / violation / hook output per pipeline lane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LoadLaneS3Out {
    pub valid: bool,
    pub tid: usize,
    pub lrq_idx: usize,
    pub lq_idx: u32,
    pub lq_pos: u64,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub sre_id: u32,
    pub pc: u64,
    pub isvec: bool,
    pub dest_phys_reg: usize,
    pub cluster_id: usize,
    pub iq_local_id: usize,

    // Outcome flags
    pub dropped: bool,
    pub completed: bool,
    pub is_replay: bool,
    pub parked: bool,
    pub replay_cause: u8,
    pub replay_block_ref: u32,
    pub fault: FaultInfo,
    pub scalar_data: u64,
    pub vec_beat_data: [u8; VLENB],
    pub vec_dst_byte_mask: u16,
    pub mb_index: u16,
    pub mb_valid: bool,
    pub from_lrq: bool,
    pub uop: LrqUopInfo,
    pub resolved_addr: LrqResolvedAddr,
    pub memory_type: u8,

    // Orthogonal RAR violation fire (row 4)
    pub rar_violation: bool,

    // Side hooks (LR / AMO / async fault)
    pub fire_set_reservation: bool,
    pub rsv_paddr: u64,
    pub rsv_size: u8,
    pub fire_amo_old_value: bool,
    pub amo_size: u8,
    pub fire_async_fault: bool,
    pub async_fault_type: u8,
    pub async_fault_addr: u64,
    pub async_fault_priv: u8,

    // Revoke ids for RAR/RAW on replay/fault
    pub rar_revoke_id: u32,
    pub raw_revoke_id: u32,

    // Pass identity/address for Parent LRQ gen_alloc on replay
    // and for paired echo accounting (ADR-0005 neighbour slice).
    pub sq_snap: u32,
    pub size: u8,
    pub is_signed: bool,
    pub is_lr: bool,
    pub is_amo_half: bool,
    pub strictly_ordered: bool,
    pub force_virt: bool,
    pub is_frag1: bool,
    pub vaddr: u64,
    pub line_paddr: u64,
    pub bank_map: [BankByteEntry; VLENB],
    pub lrq_allocated: bool,
    pub paired_sent: bool,
    pub paired_demand: bool,
    pub paired_status_seen: bool,
    pub paired_hit: bool,
    pub paired_data_on_time: bool,
    pub block_ref_is_strict: bool,
}

pub const LOAD_LANE_S3_OUT_EMPTY: LoadLaneS3Out = LoadLaneS3Out {
    valid: false,
    tid: 0,
    lrq_idx: 0,
    lq_idx: 0,
    lq_pos: 0,
    rob_idx: 0,
    uop_idx: 0,
    sre_id: 0,
    pc: 0,
    isvec: false,
    dest_phys_reg: 0,
    cluster_id: 0,
    iq_local_id: 0,
    dropped: false,
    completed: false,
    is_replay: false,
    parked: false,
    replay_cause: 0,
    replay_block_ref: 0,
    fault: FAULT_NONE,
    scalar_data: 0,
    vec_beat_data: [0; VLENB],
    vec_dst_byte_mask: 0,
    mb_index: 0,
    mb_valid: false,
    from_lrq: false,
    uop: LRQ_UOP_INFO_EMPTY,
    resolved_addr: LRQ_RESOLVED_ADDR_EMPTY,
    memory_type: MEM_TYPE_CACHEABLE,
    rar_violation: false,
    fire_set_reservation: false,
    rsv_paddr: 0,
    rsv_size: 0,
    fire_amo_old_value: false,
    amo_size: 0,
    fire_async_fault: false,
    async_fault_type: 0,
    async_fault_addr: 0,
    async_fault_priv: 0,
    rar_revoke_id: RAR_ALLOC_NONE,
    raw_revoke_id: RAW_ALLOC_NONE,
    sq_snap: 0,
    size: 0,
    is_signed: false,
    is_lr: false,
    is_amo_half: false,
    strictly_ordered: false,
    force_virt: false,
    is_frag1: false,
    vaddr: 0,
    line_paddr: 0,
    bank_map: [BANK_BYTE_EMPTY; VLENB],
    lrq_allocated: false,
    paired_sent: false,
    paired_demand: false,
    paired_status_seen: false,
    paired_hit: false,
    paired_data_on_time: false,
    block_ref_is_strict: false,
};

/// Paired candidate offered by s0 for Parent joint acceptance
/// (ADR-0005): one eligible speculative scalar load. Parent
/// checks prologue + direct-DTLB + LRQ key ready before issuing
/// either neighbour call; a refusal leaves this latch on the
/// legacy translate path with no paired obligation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PairedCandidate {
    pub valid: bool,
    pub lane: usize,
    pub tid: usize,
    pub idx: usize,
    pub is_frag1: bool,
    pub vaddr: u64,
    pub size: u8,
    pub force_virt: bool,
    pub bank_map: [DcacheBankByte; 16],
    pub uop: LrqUopInfo,
    pub resolved_bank_map: [BankByteEntry; VLENB],
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub mb_index: u16,
    pub mb_valid: bool,
}

pub const PAIRED_CANDIDATE_EMPTY: PairedCandidate = PairedCandidate {
    valid: false,
    lane: 0,
    tid: 0,
    idx: 0,
    is_frag1: false,
    vaddr: 0,
    size: 0,
    force_virt: false,
    bank_map: DCACHE_BANK_MAP_EMPTY,
    uop: LRQ_UOP_INFO_EMPTY,
    resolved_bank_map: [BANK_BYTE_EMPTY; VLENB],
    cluster_id: 0,
    iq_local_id: 0,
    mb_index: 0,
    mb_valid: false,
};

/// Joint acceptance landed: binds the s0 latch to its LRQ key
/// (`cflow_hint = lrq_idx`) for status/echo matching.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairedAccepted {
    pub lane: usize,
    pub tid: usize,
    pub lq_idx: u32,
    pub lrq_idx: usize,
}

/// Fast direct-DTLB outcome as broadcast to LoadUnit, with the
/// demand bit Parent actually created: `demand` is set only
/// when a cacheable continuation was accepted by L1D at C1, so
/// s2 PA suppression and s3 echo parking key on it, never on
/// the raw outcome alone. `squashed` marks a same-edge squash
/// through C1 (ADR-0010): the pass is dead, so it must not
/// issue an independent PA read, replay or complete; it drops
/// at s3 while Parent still accounts the owed C3 status.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairedDirectOutcome {
    pub lane: usize,
    pub tid: usize,
    pub cflow_hint: usize,
    pub outcome: u8,
    pub paddr: u64,
    pub memory_type: u8,
    pub fault: FaultInfo,
    pub demand: bool,
    pub squashed: bool,
}

/// One buffered paired data echo in a lane skid slot, held
/// until the s3 latch with the same key consumes it. Echoes
/// are exactly-once per key (ADR-0005): a younger echo on the
/// lane never overwrites an older unconsumed one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairedRespBuf {
    pub valid: bool,
    pub cflow_hint: usize,
    pub data: u64,
    pub beat_data: [u8; VLENB],
    pub fault: u16,
    pub retry: bool,
}

/// Per-lane paired-echo skid depth. Distinct paired passes
/// on one lane are bounded by the pipeline latches s0..s3
/// (hold_park mirrors the parked s3 pass); depth 8 is twice
/// that, covering a duplicate generation of the same key
/// (an LRQ reissue re-pairs while the prior generation echo
/// is still buffered) with margin. Overflow asserts: the
/// Parent delivery seam is fire-and-forget with no ready
/// path back, so backpressure would need a Parent change.
pub const PAIRED_ECHO_SKID_DEPTH: usize = 8;

pub const PAIRED_RESP_BUF_EMPTY: PairedRespBuf = PairedRespBuf {
    valid: false,
    cflow_hint: 0,
    data: 0,
    beat_data: [0; VLENB],
    fault: 0,
    retry: false,
};

/// Shared pure coalescing, scalar alignment, and cause-priority helpers.
#[ratchet::cl_pure]
pub mod pure {
    use super::{CoalescePlan, BANK_BYTE_EMPTY, COALESCED_CFLOW_EMPTY, COALESCE_PLAN_EMPTY};
    use crate::cl::lsq_v2::config::{MAX_FLOW_NUM, VLEN, VLENB};
    use crate::cl::lsq_v2::lrq::{
        C_AQ, C_DM, C_FF, C_MA, C_PSQ_BANK, C_RAR, C_RAW, C_SMF, C_SMF_SNAP, C_SO, C_ST,
        C_ST_FENCE, C_TM,
    };
    use crate::cl::lsq_v2::types::BankByteEntry;

    /// Build a `bank_map` for a scalar access within one 64 B cache line.
    /// Returns `(bank_map, byte_count_in_first_line)`.
    pub fn build_scalar_line_bank_map(vaddr: u64, size: u8) -> ([BankByteEntry; VLENB], usize) {
        let mut bm = [BANK_BYTE_EMPTY; VLENB];
        let line_off = (vaddr & 0x3F) as usize;
        let max_bytes = if (size as usize) < (64 - line_off) {
            size as usize
        } else {
            64 - line_off
        };
        let mut i = 0usize;
        while i < max_bytes {
            let off = line_off + i;
            let bank = off % VLENB;
            let bankaddr = (off / VLENB) as u8;
            bm[bank] = BankByteEntry {
                present: true,
                bankaddr,
            };
            i += 1;
        }
        (bm, max_bytes)
    }

    /// True iff a scalar access at `(vaddr, size)` crosses a 64 B cache line boundary.
    pub fn scalar_crosses_line(vaddr: u64, size: u8) -> bool {
        if size == 0 {
            return false;
        }
        ((vaddr & 0x3F) + (size as u64)) > 64
    }

    /// True iff a scalar access at `(vaddr, size)` crosses a 4 K page boundary.
    pub fn scalar_crosses_page(vaddr: u64, size: u8) -> bool {
        if size == 0 {
            return false;
        }
        ((vaddr & 0xFFF) + (size as u64)) > 4096
    }

    /// Extract a scalar `u64` value (with optional sign extension) from a `VLENB` beat
    /// given `(line_offset, size, is_signed)`.
    pub fn extract_scalar_from_beat(
        beat_data: &[u8; VLENB],
        line_off: usize,
        size: u8,
        is_signed: bool,
    ) -> u64 {
        let mut val = 0u64;
        let n = if size > 8 { 8usize } else { size as usize };
        let mut i = 0usize;
        while i < n {
            let bank = (line_off + i) % VLENB;
            val |= (beat_data[bank] as u64).wrapping_shl((i * 8) as u32);
            i += 1;
        }
        if is_signed && n > 0 && n < 8 {
            let sign_bit = 1u64.wrapping_shl((n * 8 - 1) as u32);
            if (val & sign_bit) != 0 {
                let ext_mask = !(1u64.wrapping_shl((n * 8) as u32).wrapping_sub(1));
                val |= ext_mask;
            }
        }
        val
    }

    /// Shared line-membership + bank-conflict cflow coalescing kernel
    /// (LoadUnit §3.1a #2, StoreUnit §3.1a).
    /// When `ordered` is true, enumerates from highest element down so prepend
    /// produces ascending element order in the PSQ chain.
    pub fn coalesce_vec_flows(
        vec_mode: u8,
        base_vaddr: u64,
        stride: i64,
        idx_operand: u128,
        vma_mask: u16,
        sew: u8,
        eew: u8,
        idx_eew: u8,
        nf: u8,
        vl: u16,
        vstart: u16,
        field_idx: u8,
        chunk_idx: u8,
        ordered: bool,
    ) -> CoalescePlan {
        let mut plan = COALESCE_PLAN_EMPTY;
        let fcnt =
            crate::cl::lsq_v2::vector_lsq::pure::elem_flow_count_with_idx(vec_mode, eew, sew, idx_eew);
        let eew_bytes = (eew as usize) / 8;
        // Dest/source lane width: SEW lane widening
        // (FC-1(a)), EEW lane otherwise.
        let lane_bytes = if eew < sew {
            (sew as usize) / 8
        } else {
            eew_bytes
        };
        let geom = if eew > sew { eew } else { sew };
        let elems_per_reg = VLEN / (geom as usize);
        let chunk_base = (chunk_idx as usize).wrapping_mul(fcnt);
        let is_idx_sub = (vec_mode == crate::cl::lsq_v2::types::VEC_MODE_INDEXED
            || vec_mode == crate::cl::lsq_v2::types::VEC_MODE_SEGMENT_INDEXED)
            && idx_eew > eew;
        let local_e_base = if is_idx_sub {
            chunk_base % elems_per_reg
        } else {
            0
        };

        // DEV2-S8: vl/vstart convert EEW->SEW once at
        // coalesce input (narrowing arm); a flow covers
        // the SEW span [e*ratio, (e+1)*ratio) and is
        // active when that span meets [vstart, vl_eff).
        // Widening counts stand in SEW units, flow e is
        // dest element e (ratio 1).
        let ratio = if eew > sew {
            (eew / sew) as usize
        } else {
            1
        };
        let vl_eff = crate::cl::lsq_v2::vector_lsq::pure::eew_count_to_sew(vl, eew, sew)
            as usize;
        let vstart_sew =
            crate::cl::lsq_v2::vector_lsq::pure::eew_count_to_sew(vstart, eew, sew) as usize;
        let mut step = 0usize;
        while step < fcnt {
            let e = step;
            let local_e = local_e_base.wrapping_add(e);
            let global_e = chunk_base.wrapping_add(e);
            let span_lo = global_e.wrapping_mul(ratio);
            let span_hi = span_lo.wrapping_add(ratio);
            let active = span_hi > vstart_sew
                && span_lo < vl_eff
                && (vma_mask.wrapping_shr(e as u32) & 1) != 0;

            if active {
                let vaddr = crate::cl::lsq_v2::vector_lsq::pure::compute_flow_vaddr(
                    vec_mode,
                    base_vaddr,
                    stride,
                    idx_operand,
                    eew,
                    sew,
                    idx_eew,
                    nf,
                    field_idx,
                    chunk_idx,
                    e,
                );
                let data_bytes = crate::cl::lsq_v2::vector_lsq::pure::normalized_data_bytes(
                    vec_mode, eew, sew,
                ) as usize;
                let misaligned = (vaddr % (data_bytes as u64)) != 0;
                let line_va = vaddr & !0x3F;
                let line_off = (vaddr & 0x3F) as usize;

                if misaligned {
                    // Misaligned flow still forms its own cflow with misaligned=true (LoadUnit §3.1 #5).
                    assert!(plan.count < MAX_FLOW_NUM, "CoalescePlan overflow");
                    let mut cf = COALESCED_CFLOW_EMPTY;
                    cf.valid = true;
                    cf.line_vaddr = line_va;
                    cf.misaligned = true;
                    cf.fault_elem = global_e as u16;
                    cf.first_elem = global_e as u16;
                    cf.elem_set[0] = e as u8;
                    cf.elem_count = 1;
                    plan.cflows[plan.count] = cf;
                    plan.count += 1;
                } else {
                    // Try to merge into an existing cflow on the same 64B line with no bank conflict.
                    // Under `ordered`, only merge into the most recent cflow (continuous run).
                    let mut target = MAX_FLOW_NUM;
                    let start_c = if ordered && plan.count > 0 {
                        plan.count - 1
                    } else {
                        0
                    };
                    let mut c = start_c;
                    while c < plan.count {
                        if !plan.cflows[c].misaligned && plan.cflows[c].line_vaddr == line_va {
                            let mut conflict = false;
                            let mut b = 0usize;
                            while b < data_bytes {
                                let bank = (line_off + b) % VLENB;
                                if plan.cflows[c].bank_map[bank].present {
                                    conflict = true;
                                    break;
                                }
                                b += 1;
                            }
                            if !conflict {
                                target = c;
                                break;
                            }
                        }
                        c += 1;
                    }
                    if target == MAX_FLOW_NUM {
                        assert!(plan.count < MAX_FLOW_NUM, "CoalescePlan overflow");
                        target = plan.count;
                        plan.cflows[target].valid = true;
                        plan.cflows[target].line_vaddr = line_va;
                        plan.cflows[target].first_elem = global_e as u16;
                        plan.count += 1;
                    }
                    let mut b = 0usize;
                    while b < data_bytes {
                        let off = line_off + b;
                        let bank = off % VLENB;
                        let bankaddr = (off / VLENB) as u8;
                        plan.cflows[target].bank_map[bank] = BankByteEntry {
                            present: true,
                            bankaddr,
                        };
                        let shift = (bank * 4) as u32;
                        let cleared = plan.cflows[target].bank_to_elem & !(0xFu64.wrapping_shl(shift));
                        plan.cflows[target].bank_to_elem =
                            cleared | (((local_e as u64) & 0xF).wrapping_shl(shift));
                        let reg_byte = local_e.wrapping_mul(lane_bytes).wrapping_add(b);
                        if reg_byte < VLENB {
                            plan.cflows[target].reg_byte_mask |= 1u16.wrapping_shl(reg_byte as u32);
                            plan.cflows[target].reg_to_bank[reg_byte] = bank as u8;
                            plan.cflows[target].bank_to_reg[bank] = reg_byte as u8;
                        }
                        b += 1;
                    }
                    let ec = plan.cflows[target].elem_count as usize;
                    if ec < MAX_FLOW_NUM {
                        plan.cflows[target].elem_set[ec] = local_e as u8;
                        plan.cflows[target].elem_count += 1;
                    }
                }
            }
            step += 1;
        }
        plan
    }

    /// Decode source/dest byte offset from packed 64-bit `bank_to_elem` (LSQ-100/106/115):
    /// `local_ord * data_bytes + (bank mod data_bytes)`.
    pub fn route_bank_from_bank_to_elem(bank_to_elem: u64, bank: usize, data_bytes: usize) -> usize {
        let db = if data_bytes == 0 { 1 } else { data_bytes };
        let local_ord = (bank_to_elem.wrapping_shr((bank * 4) as u32) & 0xF) as usize;
        local_ord.wrapping_mul(db).wrapping_add(bank % db)
    }

    /// LoadUnit §3.4 cause priority rank (smaller = higher priority):
    /// `C_TM > C_SO > C_ST > C_AQ > C_MA > C_RAW > C_RAR > C_FF > C_SMF > C_DM`.
    pub fn cause_priority(cause: u8) -> u8 {
        match cause {
            C_TM => 0,
            C_SO => 1,
            C_ST | C_ST_FENCE => 2,
            C_AQ => 3,
            C_MA => 4,
            C_RAW => 5,
            C_RAR => 6,
            C_FF => 7,
            C_SMF | C_SMF_SNAP => 8,
            C_PSQ_BANK => 9,
            C_DM => 10,
            _ => 11,
        }
    }

    /// Pick higher-priority cause between two optional causes.
    pub fn pick_higher_cause(cur_valid: bool, cur: u8, cand: u8) -> u8 {
        if !cur_valid || cause_priority(cand) < cause_priority(cur) {
            cand
        } else {
            cur
        }
    }
}

/// Per-instance pipeline pass latch carried across s0 -> s1 -> s2 -> s3.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LoadPassLatch {
    pub valid: bool,
    pub uop: LrqUopInfo,
    pub lrq_entry_id: usize,
    pub vaddr: u64,
    pub line_paddr: u64,
    pub bank_map: [BankByteEntry; VLENB],
    pub byte_present: u64,
    pub memory_type: u8,
    pub l1_hit: bool,
    pub mb_index: u16,
    pub mb_valid: bool,
    pub vec_reg_byte_mask: u16,
    pub vec_reg_to_bank: [u8; VLENB],
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub committed: bool,
    pub commit_priv: u8,
    pub fault: FaultInfo,
    pub replay_valid: bool,
    pub replay_cause: u8,
    pub replay_block_ref: u32,
    pub rar_alloc_id: u32,
    pub raw_alloc_id: u32,
    pub queried_s2: bool,
    pub dcache_sent: bool,
    pub dcache_hint: usize,
    pub tlb_sent: bool,
    pub tlb_done: bool,
    /// `lrq_entry_id` is a live LRQ slot (reissue pass, or the
    /// key reserved at paired joint acceptance).
    pub lrq_allocated: bool,
    /// Paired prologue + direct DTLB request were jointly issued
    /// for this pass; status is owed exactly once.
    pub paired_sent: bool,
    /// A cacheable continuation created the L1D demand: s2 must
    /// not issue an independent PA read and s3 parks for the
    /// data echo (even if a PSQ forward wins first).
    pub paired_demand: bool,
    pub paired_status_seen: bool,
    pub paired_hit: bool,
    pub paired_data_on_time: bool,
    /// Same-edge squash through C1 cancelled this paired pass:
    /// no s2 PA read or PSQ query, dropped at s3.
    pub paired_squashed: bool,
    /// The direct-DTLB outcome for this paired pass has latched.
    /// Distinct from `tlb_done`: an LRQ reissue pass arrives with
    /// a resolved PA (`tlb_done`) yet still owes the paired
    /// outcome latch when it re-pairs at s0.
    pub paired_outcome_seen: bool,
    /// Parent issued the s2 PSQ `forward_query` for this pass;
    /// s3 must not complete/replay until the response is seen
    /// (LoadUnit stage map: query at s2, response at s3).
    pub fwd_query_owed: bool,
    pub fwd_resp_seen: bool,
    pub split_pair: bool,
    pub split_orig_size: u8,
    pub split_lo_bytes: u8,
    /// Line-crossing scalar whose split class is not yet
    /// decided: the s1 memory_type decides (section 3.2
    /// #6). Until then uop.size is the full size.
    pub split_candidate: bool,
    pub page_cross: bool,
    /// Hi-fragment VA derivation carried out of the
    /// address space (Grill 2): forces the hi fault.
    pub carry_out: bool,
    pub from_lrq: bool,
    pub ss_dep_valid: bool,
    pub ss_dep_sq_idx: u32,
    pub ss_dep_strict: bool,
    pub ss_dep_live: bool,
    pub aq_class: bool,
    pub aq_ref_valid: bool,
    pub aq_ref_lq_idx: u32,
    pub amo_sq_phys_idx: u32,
    pub amo_std_done: bool,
    /// Parent accepted this pass's PA read at the
    /// external port; park refresh retries until set.
    pub pa_accepted: bool,
    /// DEV3-S7 C1 paired continuation / echo discard & committed_owner tracking (LSQ-75/98).
    pub dcache_echo_issued: bool,
    pub dcache_echo_landed: bool,
    pub discard_spec_c4_echo: bool,
    pub fwd_overflow_pending: bool,
    pub committed_owner: bool,
}

pub const LOAD_PASS_LATCH_EMPTY: LoadPassLatch = LoadPassLatch {
    valid: false,
    uop: LRQ_UOP_INFO_EMPTY,
    lrq_entry_id: 0,
    vaddr: 0,
    line_paddr: 0,
    bank_map: [BANK_BYTE_EMPTY; VLENB],
    byte_present: 0,
    memory_type: MEM_TYPE_CACHEABLE,
    l1_hit: false,
    mb_index: 0,
    mb_valid: false,
    vec_reg_byte_mask: 0,
    vec_reg_to_bank: [0; VLENB],
    cluster_id: 0,
    iq_local_id: 0,
    committed: false,
    commit_priv: 0,
    fault: FAULT_NONE,
    replay_valid: false,
    replay_cause: 0,
    replay_block_ref: 0,
    rar_alloc_id: RAR_ALLOC_NONE,
    raw_alloc_id: RAW_ALLOC_NONE,
    queried_s2: false,
    dcache_sent: false,
    dcache_hint: 0,
    tlb_sent: false,
    tlb_done: false,
    lrq_allocated: false,
    paired_sent: false,
    paired_demand: false,
    paired_status_seen: false,
    paired_hit: false,
    paired_data_on_time: false,
    paired_squashed: false,
    paired_outcome_seen: false,
    fwd_query_owed: false,
    fwd_resp_seen: false,
    split_pair: false,
    split_orig_size: 0,
    split_lo_bytes: 0,
    split_candidate: false,
    page_cross: false,
    carry_out: false,
    from_lrq: false,
    ss_dep_valid: false,
    ss_dep_sq_idx: 0,
    ss_dep_strict: false,
    ss_dep_live: true,
    aq_class: false,
    aq_ref_valid: false,
    aq_ref_lq_idx: 0,
    amo_sq_phys_idx: 0,
    amo_std_done: false,
    pa_accepted: false,
    dcache_echo_issued: false,
    dcache_echo_landed: false,
    discard_spec_c4_echo: false,
    fwd_overflow_pending: false,
    committed_owner: false,
};

/// Persistent split-load merge record keyed by `(tid, lq_idx)` (LoadUnit §3.6, B-3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SplitLoadRecord {
    pub valid: bool,
    pub tid: usize,
    pub lq_idx: u32,
    pub rob_idx: u32,
    pub lo_done: bool,
    pub hi_done: bool,
    pub lo_val: u64,
    pub hi_val: u64,
    pub orig_size: u8,
    pub lo_bytes: u8,
    pub is_signed: bool,
    /// state_split_head_type (section 2): head memory
    /// type latched at tail injection for the tail-type
    /// compare; page_cross / carry_out latch beside it.
    pub head_type: u8,
    pub head_type_valid: bool,
    pub page_cross: bool,
    pub carry_out: bool,
}

pub const SPLIT_LOAD_REC_EMPTY: SplitLoadRecord = SplitLoadRecord {
    valid: false,
    tid: 0,
    lq_idx: 0,
    rob_idx: 0,
    lo_done: false,
    hi_done: false,
    lo_val: 0,
    hi_val: 0,
    orig_size: 0,
    lo_bytes: 0,
    is_signed: false,
    head_type: 0,
    head_type_valid: false,
    page_cross: false,
    carry_out: false,
};

pub const SPLIT_LOAD_CAP: usize = 8;
const SPLIT_FRAG1_HINT_BIT: usize = 1usize << 14;

// ============================================================================
// DEV3-S7: 5-Stage (s0-s4) Latch, C1/C3/C4 Alignment, Unified W6b/W3/W53,
//          Coalesce Pool & Fence Gates
// ============================================================================

pub const S4_FATE_NONE: u8 = 0;
pub const S4_FATE_COMPLETE: u8 = 1;
pub const S4_FATE_REPLAY: u8 = 2;
pub const S4_FATE_FAULT: u8 = 3;
pub const S4_FATE_DROP: u8 = 4;
pub const S4_FATE_PARK: u8 = 5;

/// Stage-4 (`s4_l`) pipeline latch aligned with L1D C4 and PSQ s4 readout (LoadUnit §2/§3.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LoadS4Latch {
    pub valid: bool,
    pub pass: LoadPassLatch,
    pub winner_ps_idx: u32,
    pub winner_cbo_zero: bool,
    pub forward_hit: bool,
    pub forward_data: [u8; VLENB],
    pub data_on_time: bool,
    pub s4_fate: u8,
    pub s4_is_revoke: bool,
    /// Structural kill exclusion (LSQ-98): set when the pass is committed at ROB head
    /// (survives half-range ROB tag wrap; row-1 kill checks `¬committed_owner`).
    pub committed_owner: bool,
    /// WB bank credit hold (LSQ-98): holds s4_l until scalar/vector WB bank credit grants.
    pub wb_bank_hold: bool,
    pub rar_revoke_id: u32,
    pub raw_revoke_id: u32,
    pub replay_cause: u8,
    pub replay_block_ref: u32,
    pub block_ref_is_strict: bool,
    pub rar_violation: bool,
    pub dcache_resp_valid: bool,
    pub dcache_resp_retry: bool,
    pub dcache_resp_fault: u16,
    pub dcache_resp_exok: bool,
    pub dcache_resp_data: u64,
    pub dcache_resp_beat: [u8; VLENB],
}

pub const LOAD_S4_LATCH_EMPTY: LoadS4Latch = LoadS4Latch {
    valid: false,
    pass: LOAD_PASS_LATCH_EMPTY,
    winner_ps_idx: PSQ_IDX_NONE,
    winner_cbo_zero: false,
    forward_hit: false,
    forward_data: [0; VLENB],
    data_on_time: false,
    s4_fate: S4_FATE_NONE,
    s4_is_revoke: false,
    committed_owner: false,
    wb_bank_hold: false,
    rar_revoke_id: RAR_ALLOC_NONE,
    raw_revoke_id: RAW_ALLOC_NONE,
    replay_cause: 0,
    replay_block_ref: 0,
    block_ref_is_strict: false,
    rar_violation: false,
    dcache_resp_valid: false,
    dcache_resp_retry: false,
    dcache_resp_fault: 0,
    dcache_resp_exok: false,
    dcache_resp_data: 0,
    dcache_resp_beat: [0; VLENB],
};

/// Unified stage-4 disposition output including fused W3 `disposition_return` & W53 `pass_kill_settled`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LoadLaneS4Out {
    pub valid: bool,
    pub tid: usize,
    pub lrq_idx: usize,
    pub lq_idx: u32,
    pub lq_pos: u64,
    pub rob_idx: u32,
    pub isvec: bool,
    pub s4_fate: u8,
    pub usable_data: bool,
    pub completed: bool,
    pub is_replay: bool,
    pub dropped: bool,
    pub replay_cause: u8,
    pub replay_block_ref: u32,
    pub fault: FaultInfo,
    pub scalar_data: u64,
    pub vec_beat_data: [u8; VLENB],
    pub rar_violation: bool,
    /// Fused W3 `disposition_return` (LSQ-69/73).
    pub rar_disp_valid: bool,
    pub rar_disp_id: u32,
    pub rar_disp_revoke: bool,
    pub raw_disp_valid: bool,
    pub raw_disp_id: u32,
    pub raw_disp_revoke: bool,
    /// W53 `pass_kill_settled` on row-1 drop of an LRQ pass (LSQ-45).
    pub fire_pass_kill_settled: bool,
    pub committed_owner: bool,
    pub wb_bank_held: bool,
}

pub const LOAD_LANE_S4_OUT_EMPTY: LoadLaneS4Out = LoadLaneS4Out {
    valid: false,
    tid: 0,
    lrq_idx: 0,
    lq_idx: 0,
    lq_pos: 0,
    rob_idx: 0,
    isvec: false,
    s4_fate: S4_FATE_NONE,
    usable_data: false,
    completed: false,
    is_replay: false,
    dropped: false,
    replay_cause: 0,
    replay_block_ref: 0,
    fault: FAULT_NONE,
    scalar_data: 0,
    vec_beat_data: [0; VLENB],
    rar_violation: false,
    rar_disp_valid: false,
    rar_disp_id: RAR_ALLOC_NONE,
    rar_disp_revoke: false,
    raw_disp_valid: false,
    raw_disp_id: RAW_ALLOC_NONE,
    raw_disp_revoke: false,
    fire_pass_kill_settled: false,
    committed_owner: false,
    wb_bank_held: false,
};

/// Paired C1 continuation emitted at s1 (`pa_valid = 0` on miss/fault/squash/NC/IO, LSQ-75).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LoadS1C1Continuation {
    pub valid: bool,
    pub lane: usize,
    pub tid: usize,
    pub lrq_entry_id: usize,
    pub pa_valid: bool,
    pub line_paddr: u64,
    pub dcache_echo_issued: bool,
}

pub const LOAD_S1_C1_CONT_EMPTY: LoadS1C1Continuation = LoadS1C1Continuation {
    valid: false,
    lane: 0,
    tid: 0,
    lrq_entry_id: 0,
    pa_valid: false,
    line_paddr: 0,
    dcache_echo_issued: false,
};

/// Held s1 TLB-miss notice waiting for a W6b `LRQ.enqueue` slot (priority `s4 > s1 miss`, LSQ-90/95).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct S1MissNotice {
    pub valid: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub lq_idx: u32,
    pub lq_pos: u64,
    pub lrq_entry_id: usize,
    pub vaddr: u64,
}

pub const S1_MISS_NOTICE_EMPTY: S1MissNotice = S1MissNotice {
    valid: false,
    tid: 0,
    rob_idx: 0,
    lq_idx: 0,
    lq_pos: 0,
    lrq_entry_id: 0,
    vaddr: 0,
};

/// One arbitrated W6b `LRQ.enqueue` item (`s4` dispositions have priority over `s1` miss notices).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LoadW6bItem {
    pub valid: bool,
    pub from_s4: bool,
    pub lane: usize,
    pub tid: usize,
    pub lrq_entry_id: usize,
    pub lq_idx: u32,
    pub lq_pos: u64,
    pub cause: u8,
    pub block_ref: u32,
}

pub const LOAD_W6B_ITEM_EMPTY: LoadW6bItem = LoadW6bItem {
    valid: false,
    from_s4: false,
    lane: 0,
    tid: 0,
    lrq_entry_id: 0,
    lq_idx: 0,
    lq_pos: 0,
    cause: 0,
    block_ref: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LoadW6bBundle {
    pub len: usize,
    pub items: [LoadW6bItem; LOAD_PORTS],
    pub s1_held_mask: u8,
}

pub const LOAD_W6B_BUNDLE_EMPTY: LoadW6bBundle = LoadW6bBundle {
    len: 0,
    items: [LOAD_W6B_ITEM_EMPTY; LOAD_PORTS],
    s1_held_mask: 0,
};

/// MergeBuffer s4-write scheduling hints exported by LoadUnit (LSQ-80/85/91/96).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LoadMbSchedHints {
    pub s3_vec_hit_count: u8,
    pub pl2_vec_resp_pending: bool,
    pub s4_write_throttle_c1: bool,
}

pub const LOAD_MB_SCHED_HINTS_EMPTY: LoadMbSchedHints = LoadMbSchedHints {
    s3_vec_hit_count: 0,
    pl2_vec_resp_pending: false,
    s4_write_throttle_c1: false,
};

/// Per-uop `state_coalesce[(tid, entry_id)]` tracking record (LSQ-46/58/73/84).
pub const COALESCE_POOL_SZ: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct CoalescePoolEntry {
    pub valid: bool,
    pub tid: usize,
    pub entry_id: u16,
    pub lq_pos: u64,
    pub lq_idx: u32,
    pub rob_idx: u32,
    pub gen_done: bool,
    pub diverted_any: bool,
    pub settled_count: u8,
    pub birth_count: u8,
    pub uop_early_fired: bool,
    /// Empty-vector (0-cflow) W50a close pending arbitration before generation_alloc (LSQ-73/84).
    pub empty_vec_close_pending: bool,
}

pub const COALESCE_POOL_ENTRY_EMPTY: CoalescePoolEntry = CoalescePoolEntry {
    valid: false,
    tid: 0,
    entry_id: 0,
    lq_pos: 0,
    lq_idx: 0,
    rob_idx: 0,
    gen_done: false,
    diverted_any: false,
    settled_count: 0,
    birth_count: 0,
    uop_early_fired: false,
    empty_vec_close_pending: false,
};

/// One slot in the coupled empty-vector W50a + age+RR `generation_alloc` bundle (LSQ-46/73/84).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LoadGenAllocItem {
    pub valid: bool,
    pub is_w50a_empty_close: bool,
    pub tid: usize,
    pub lq_pos: u64,
    pub lq_idx: u32,
    pub rob_idx: u32,
    pub lane: usize,
}

pub const LOAD_GEN_ALLOC_ITEM_EMPTY: LoadGenAllocItem = LoadGenAllocItem {
    valid: false,
    is_w50a_empty_close: false,
    tid: 0,
    lq_pos: 0,
    lq_idx: 0,
    rob_idx: 0,
    lane: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LoadGenAllocBundle {
    pub len: usize,
    pub items: [LoadGenAllocItem; LOAD_PORTS],
    pub displaced_births: usize,
}

pub const LOAD_GEN_ALLOC_BUNDLE_EMPTY: LoadGenAllocBundle = LoadGenAllocBundle {
    len: 0,
    items: [LOAD_GEN_ALLOC_ITEM_EMPTY; LOAD_PORTS],
    displaced_births: 0,
};

/// Per-thread ordered-store fence gate (`StoreUnit.state_ord_store_fence[tid]`, LSQ-89/94).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct OrdStoreFenceState {
    pub valid: bool,
    pub base_vsq_id: u32,
    pub last_vsq_id: u32,
}

pub const ORD_STORE_FENCE_EMPTY: OrdStoreFenceState = OrdStoreFenceState {
    valid: false,
    base_vsq_id: 0,
    last_vsq_id: 0,
};

/// Per-thread architectural fence hold (`VSQ.state_fence_hold[tid]`, LSQ-81/86).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct FenceHoldState {
    pub valid: bool,
    pub vsq_id: u32,
    pub lq_snap: u32,
    pub need_ld: bool,
    pub need_st: bool,
}

pub const FENCE_HOLD_EMPTY: FenceHoldState = FenceHoldState {
    valid: false,
    vsq_id: 0,
    lq_snap: 0,
    need_ld: false,
    need_st: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct LoadFenceGates<const NT: usize = 1> {
    pub ord_store_fence: [OrdStoreFenceState; NT],
    pub fence_hold: [FenceHoldState; NT],
}

/// Redirect kill filter state pushed by Parent each cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct LoadRedirectFilter<const NT: usize = 1> {
    pub active: [bool; NT],
    pub rob_idx: [u32; NT],
    pub include_inst: [bool; NT],
}

/// LoadUnitCL: `LOAD_PORTS` (3) shared pipelines + Vector-LDU s0a coalesce stage.
// ---- DEV3-S9: Ordered Indexed Segment Load Sequencer & Chunk-Boundary vstart Restart ----

/// 94-bit logical PA pair for ordered indexed segment accesses (`{offset[12], ppn0[38], mt0[3], ppn1[38], mt1[3]}`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct OrdPaPair {
    pub valid: bool,
    pub cross_page: bool,
    pub offset: u16,
    pub ppn0: u64,
    pub mt0: u8,
    pub ppn1: u64,
    pub mt1: u8,
}

pub const ORD_PA_PAIR_EMPTY: OrdPaPair = OrdPaPair {
    valid: false,
    cross_page: false,
    offset: 0,
    ppn0: 0,
    mt0: 0,
    ppn1: 0,
    mt1: 0,
};

pub const DEV_PHASE_IDLE: u8 = 0;
pub const DEV_PHASE_PREVAL: u8 = 1;
pub const DEV_PHASE_ELEM_COMMITTED: u8 = 2;

/// Per-thread ordered load sequencer (`LoadUnit.state_ord_seq[tid]`, LSQ-51/53/65/71/77/82/88).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LoadOrdSeqState {
    pub valid: bool,
    /// `retry_mode = 1` when claimed via `vec_retry_ordered[tid]` (owner `fs_idx`-bound, element-unit cflows).
    pub retry_mode: bool,
    pub fs_idx: u32,
    pub rob_idx: u32,
    pub chunk_idx: u8,
    pub nf: u8,
    pub cur_elem: u16,
    pub cur_field: u8,
    pub vl_eff: u16,
    pub vstart: u16,
    pub fof: bool,
    /// When `< u16::MAX`, FOF truncated in an earlier chunk -> lifts later-chunk hold for vacuous settlement!
    pub fof_trunc_vl_new: u16,
    /// 2-bit device phase: `IDLE (0) | PREVAL (1) | ELEM_COMMITTED (2)`.
    pub dev_phase: u8,
    /// 1-bit sticky per chunk: cleared SOLELY at accepted final-field retirement or repaired sync trap at `vstart = e`.
    pub chunk_dev_committed: bool,
    pub pa_pair: OrdPaPair,
    pub issued_dev_reads: u16,
    pub preval_faulted: bool,
    pub fault_elem: u16,
    pub fault_field: u8,
    pub fault_info: FaultInfo,
    pub vacuous_suffix_settled: bool,
}

pub const LOAD_ORD_SEQ_EMPTY: LoadOrdSeqState = LoadOrdSeqState {
    valid: false,
    retry_mode: false,
    fs_idx: u32::MAX,
    rob_idx: 0,
    chunk_idx: 0,
    nf: 0,
    cur_elem: 0,
    cur_field: 0,
    vl_eff: 0,
    vstart: 0,
    fof: false,
    fof_trunc_vl_new: u16::MAX,
    dev_phase: DEV_PHASE_IDLE,
    chunk_dev_committed: false,
    pa_pair: ORD_PA_PAIR_EMPTY,
    issued_dev_reads: 0,
    preval_faulted: false,
    fault_elem: u16::MAX,
    fault_field: 0,
    fault_info: FAULT_NONE,
    vacuous_suffix_settled: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct OrdLoadClaimReq {
    pub tid: usize,
    pub rob_idx: u32,
    pub fs_idx: u32,
    pub chunk_idx: u8,
    pub nf: u8,
    pub vl_eff: u16,
    pub vstart: u16,
    pub fof: bool,
    pub retry_mode: bool,
    pub fof_trunc_vl_new: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct OrdLoadStepReq {
    pub tid: usize,
    pub elem: u16,
    pub field: u8,
    pub pa_pair: OrdPaPair,
    pub is_device: bool,
    pub preval_fault: bool,
    pub fault_info: FaultInfo,
    pub all_fields_preval_ok: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct OrdLoadRetireTrapReq {
    pub tid: usize,
    pub is_final_field_retire: bool,
    pub is_repaired_sync_trap: bool,
    pub is_interrupt_or_tlbi: bool,
    pub fof_trunc_vl_new: u16,
}

#[cl_component]
pub struct LoadUnitCL<const NT: usize = 1> {
    #[state(default = [LOAD_PASS_LATCH_EMPTY; LOAD_PORTS])]
    pub s0_l: [LoadPassLatch; LOAD_PORTS],
    #[state(default = [LOAD_PASS_LATCH_EMPTY; LOAD_PORTS])]
    pub s1_l: [LoadPassLatch; LOAD_PORTS],
    #[state(default = [LOAD_PASS_LATCH_EMPTY; LOAD_PORTS])]
    pub s2_l: [LoadPassLatch; LOAD_PORTS],
    #[state(default = [LOAD_PASS_LATCH_EMPTY; LOAD_PORTS])]
    pub s3_l: [LoadPassLatch; LOAD_PORTS],
    #[state(default = [LOAD_S4_LATCH_EMPTY; LOAD_PORTS])]
    pub s4_l: [LoadS4Latch; LOAD_PORTS],
    /// Unconditional C3 paired status sink (LoadUnit §2, DEV3-S7).
    #[state(default = [PairedLoadStatus { valid: false, lane: 0, tid: 0, idx: 0, is_frag1: false, cflow_hint: 0, hit: false, data_on_time: false }; LOAD_PORTS])]
    pub c3_status_sink: [PairedLoadStatus; LOAD_PORTS],
    /// Held s1 TLB-miss notices arbitrated into W6b behind s4 dispositions (LSQ-90/95).
    #[state(default = [S1_MISS_NOTICE_EMPTY; LOAD_PORTS])]
    pub s1_miss_notice: [S1MissNotice; LOAD_PORTS],
    #[state(default = [LOAD_LANE_S4_OUT_EMPTY; LOAD_PORTS])]
    pub s4_out: [LoadLaneS4Out; LOAD_PORTS],
    #[state(default = LOAD_W6B_BUNDLE_EMPTY)]
    pub w6b_out: LoadW6bBundle,
    /// Per-uop `state_coalesce[(tid, entry_id)]` pool + age+RR `generation_alloc` state (LSQ-46/58/73/84).
    #[state(default = [COALESCE_POOL_ENTRY_EMPTY; COALESCE_POOL_SZ])]
    pub state_coalesce: [CoalescePoolEntry; COALESCE_POOL_SZ],
    #[state(default = 0)]
    pub state_generation_rr_last_served: usize,
    #[state(default = LOAD_GEN_ALLOC_BUNDLE_EMPTY)]
    pub gen_alloc_out: LoadGenAllocBundle,
    /// MergeBuffer s4-write scheduling hints & throttle state (LSQ-80/85/91/96).
    #[state(default = LOAD_MB_SCHED_HINTS_EMPTY)]
    pub mb_sched_hints: LoadMbSchedHints,
    #[state(default = false)]
    pub pl2_vec_resp_pending: bool,
    #[state(default = false)]
    pub s4_write_throttle_c1: bool,
    /// Per-thread s2 fence gates (`StoreUnit.state_ord_store_fence` & `VSQ.state_fence_hold`).
    #[state(default = [ORD_STORE_FENCE_EMPTY; NT])]
    pub state_ord_store_fence: [OrdStoreFenceState; NT],
    #[state(default = [FENCE_HOLD_EMPTY; NT])]
    pub state_fence_hold: [FenceHoldState; NT],
    /// Scalar WB bank grant override (default true = granted; tests/parent can hold s4_l).
    #[state(default = [true; LOAD_PORTS])]
    pub wb_bank_grant: [bool; LOAD_PORTS],
    /// DEV3-S9 per-thread ordered load sequencer & retry-ordered flag.
    #[state(default = [LOAD_ORD_SEQ_EMPTY; NT])]
    pub state_ord_seq: [LoadOrdSeqState; NT],
    #[state(default = [false; NT])]
    pub vec_retry_ordered: [bool; NT],
    #[state(default = [LOAD_PASS_LATCH_EMPTY; LOAD_PORTS])]
    pub hold_park: [LoadPassLatch; LOAD_PORTS],
    #[state(default = [false; LOAD_PORTS])]
    pub s3_parked: [bool; LOAD_PORTS],
    #[state(default = [0; LOAD_PORTS])]
    pub park_age: [u8; LOAD_PORTS],
    #[state(default = LoadGateTick {
        drain: [0; NT],
        st_addr_ready: [0; NT],
        ld_wb_ptr: [0; NT],
        rob_head: [0; NT],
        rob_head_valid: [false; NT],
        vsq_id_w: 9,
        lq_id_w: 9,
    })]
    pub gate_tick: LoadGateTick<NT>,
    /// Registered generation-gate ready bit (section
    /// 3.1a #3): vector cflow generation emits only
    /// while set; it registers the gate verdict.
    #[state(default = false)]
    pub vec_gate_ready: bool,
    #[state(default = 0)]
    pub lrq_pass_gen: u8,
    #[state(default = [0; LOAD_PORTS])]
    pub s0_loss_streak: [usize; LOAD_PORTS],

    // Active vector coalesce state (single VLoadPorts=1 stream).
    #[state(default = VEC_EXEC_LOAD_EMPTY)]
    pub vec_active: VecExecLoadReq,
    #[state(default = COALESCE_PLAN_EMPTY)]
    pub vec_plan: CoalescePlan,
    #[state(default = 0)]
    pub vec_cursor: usize,
    // DEV-S5c lane skid (H2): one held vector exec behind the
    // active plan, consumed only when the plan has drained or
    // been killed. `execute_vec_load` is not ready while the
    // skid is occupied, so no exec overwrites the plan or skid.
    #[state(default = VEC_EXEC_LOAD_EMPTY)]
    pub vec_skid: VecExecLoadReq,

    // Cross-line scalar high-side injection latches (s0 priority 1, LoadUnit §3.6, B-3).
    #[state(default = [LOAD_PASS_LATCH_EMPTY; LOAD_PORTS])]
    pub scalar_high_hold: [LoadPassLatch; LOAD_PORTS],
    // Per-lane LRQ reissue hold latch so reissues are never dropped when s0 is busy.
    #[state(default = [LRQ_REISSUE_ITEM_EMPTY; LOAD_PORTS])]
    pub reissue_hold: [LrqReissueItem; LOAD_PORTS],
    // Bounded scalar load intake queue so fresh scalar loads are never dropped when s0 is busy or preempted.
    #[state(default = [SCALAR_EXEC_LOAD_EMPTY; 16])]
    pub scalar_ld_q: [ScalarExecLoadReq; 16],
    #[state(default = 0)]
    pub scalar_ld_q_len: usize,
    // Persistent split-load merge records (LoadUnit §3.6 #4).
    #[state(default = [SPLIT_LOAD_REC_EMPTY; SPLIT_LOAD_CAP])]
    pub state_split: [SplitLoadRecord; SPLIT_LOAD_CAP],
    // Per-thread ROB-head non-spec release latch for C_SO / IO-device / NC-LR commit gate (B-4).
    #[state(default = [false; NT])]
    pub non_spec_head_valid: [bool; NT],
    #[state(default = [0; NT])]
    pub non_spec_head_rob: [u32; NT],
    #[state(default = [false; NT])]
    pub excl_in_flight: [bool; NT],

    // Per-lane outputs read by Parent after each commit edge.
    #[state(default = [LOAD_LANE_S3_OUT_EMPTY; LOAD_PORTS])]
    pub s3_out: [LoadLaneS3Out; LOAD_PORTS],
    #[state(default = [LOAD_PA_REQ_EMPTY; LOAD_PORTS])]
    pub pa_req_out: [LoadPaReq; LOAD_PORTS],
    // Per-lane paired-echo skid queues, oldest first in
    // [0..paired_resp_len[lane]); s3 searches by key and
    // clears only the consumed slot.
    #[state(default = [[PAIRED_RESP_BUF_EMPTY; PAIRED_ECHO_SKID_DEPTH]; LOAD_PORTS])]
    pub paired_resp_buf: [[PairedRespBuf; PAIRED_ECHO_SKID_DEPTH]; LOAD_PORTS],
    #[state(default = [0; LOAD_PORTS])]
    pub paired_resp_len: [usize; LOAD_PORTS],

    // Layer-1 buffered inputs from Parent / siblings.
    #[pending]
    pending_scalar: PendingBatch<ScalarExecLoadReq, LOAD_PORTS>,
    #[pending]
    pending_vec: Pending<VecExecLoadReq>,
    #[pending]
    pending_reissue: PendingBatch<LrqReissueItem, LOAD_PORTS>,
    #[pending]
    pending_tlb_res: PendingBatch<DtlbTranslateResult, 8>,
    /// Parent acceptance of the s0 lane request, by lane. The lane
    /// holds in s0 until the parent queues the direct data TLB
    /// request, so backpressure drops no request.
    #[pending(vis = bypass)]
    pending_tlb_ack: PendingBatch<usize, LOAD_PORTS>,
    #[pending]
    pending_rar_resp: PendingBatch<(usize, RarResp), LOAD_PORTS>,
    #[pending]
    pending_raw_resp: PendingBatch<(usize, RawResp), LOAD_PORTS>,
    #[pending]
    pending_fwd_resp: PendingBatch<(usize, PsqForwardResp), LOAD_PORTS>,
    #[pending]
    pending_fwd_issued: PendingBatch<usize, LOAD_PORTS>,
    #[pending]
    pending_dcache_resp: PendingBatch<LoadPaResp, LOAD_PORTS>,
    #[pending]
    pending_redirect: Pending<LoadRedirectFilter<NT>>,
    #[pending]
    pending_kill: PendingBatch<LrqKillCflowReq<32>, 4>,
    #[pending]
    pending_paired_accepted: PendingBatch<PairedAccepted, LOAD_PORTS>,
    #[pending]
    pending_paired_status: PendingBatch<PairedLoadStatus, 8>,
    #[pending]
    pending_paired_resp: PendingBatch<PairedLoadResp, 8>,
    #[pending]
    pending_direct_outcome: PendingBatch<PairedDirectOutcome, 8>,
    #[pending]
    pending_non_spec: PendingBatch<(usize, u32), 4>,
    #[pending]
    pending_excl_clear: PendingBatch<usize, 4>,
    #[pending]
    pending_gate_tick: Pending<LoadGateTick<NT>>,
    #[pending]
    pending_amo_std: PendingBatch<(usize, u32), 4>,
    #[pending]
    pending_pa_accepted: PendingBatch<usize, LOAD_PORTS>,
    #[pending]
    pending_fwd_s4: PendingBatch<(usize, PsqForwardS4Resp), LOAD_PORTS>,
    #[pending]
    pending_s2_fwd_overflow: Pending<[bool; LOAD_PORTS]>,
    #[pending]
    pending_fence_gates: Pending<LoadFenceGates<NT>>,
    #[pending]
    pending_mb_throttle: Pending<bool>,
    #[pending]
    pending_pl2_vec_pending: Pending<bool>,
    #[pending]
    pending_wb_bank_grant: Pending<[bool; LOAD_PORTS]>,
    #[pending]
    pending_dcache_retry_resp: PendingBatch<(LoadPaResp, bool), LOAD_PORTS>,
    #[pending]
    pending_s1_miss_inject: PendingBatch<S1MissNotice, LOAD_PORTS>,
    #[pending]
    pending_s4_commit_owner: PendingBatch<usize, LOAD_PORTS>,
    #[pending]
    pending_ord_claim: PendingBatch<OrdLoadClaimReq, 2>,
    #[pending]
    pending_ord_step: PendingBatch<OrdLoadStepReq, 2>,
    #[pending]
    pending_ord_retire_trap: PendingBatch<OrdLoadRetireTrapReq, 2>,

    pub rob_id_w: u32,
}

impl<const NT: usize> LoadUnitCL<NT> {
    pub fn construct(rob_id_w: u32) -> Self {
        Self::cl_new(rob_id_w)
    }
}

#[cl_impl]
impl<const NT: usize> LoadUnitCL<NT> {
    #[callee]
    pub fn execute_load(&mut self, req: ScalarExecLoadReq) {
        assert!(req.tid < NT, "LoadUnit::execute_load tid out of range");
        self.pending_scalar.push(req);
    }

    #[callee(rdy = !self.pending_vec.valid() && !self.vec_skid.valid)]
    pub fn execute_vec_load(&mut self, req: VecExecLoadReq) {
        assert!(req.tid < NT, "LoadUnit::execute_vec_load tid out of range");
        self.pending_vec.set(req);
    }

    #[callee]
    pub fn lrq_reissue(&mut self, req: LrqReissueItem) {
        assert!(req.tid < NT, "LoadUnit::lrq_reissue tid out of range");
        self.pending_reissue.push(req);
    }

    #[callee]
    pub fn deliver_tlb_result(&mut self, res: DtlbTranslateResult) {
        self.pending_tlb_res.push(res);
    }

    /// The parent queued lane `lane`'s direct data TLB request.
    #[callee(vis = bypass)]
    pub fn ack_s0_translate(&mut self, lane: usize) {
        self.pending_tlb_ack.push(lane);
    }

    #[callee]
    pub fn deliver_rar_resp(&mut self, pair: (usize, RarResp)) {
        self.pending_rar_resp.push(pair);
    }

    #[callee]
    pub fn deliver_raw_resp(&mut self, pair: (usize, RawResp)) {
        self.pending_raw_resp.push(pair);
    }

    #[callee]
    pub fn deliver_fwd_resp(&mut self, pair: (usize, PsqForwardResp)) {
        self.pending_fwd_resp.push(pair);
    }

    /// Parent issued this lane's s2 PSQ forwardquery; the s3
    /// fate is gated on the response (see `fwd_query_owed`).
    #[callee]
    pub fn deliver_fwd_query_issued(&mut self, lane: usize) {
        self.pending_fwd_issued.push(lane);
    }

    /// Offer lane `lane`'s s2 latch as a PSQ forward-query item
    /// (Parent W3: query bundle fires at s2, response at s3), or
    /// an invalid item. LR/AMO passes do not query: they never
    /// complete on forwarded data (LoadUnit section 3.9) and
    /// their ordering gate is the drain frontier, not PSQ.
    #[callee]
    pub fn peek_s2_fwd_query(&self, lane: usize) -> PsqFwdQueryItem {
        assert!(lane < LOAD_PORTS, "LoadUnit::peek_s2_fwd_query lane OOB");
        // DEV3-S7 (LSQ-34): park forwarding reruns deleted; hold_park retries PA read + RAR requery only.
        let p = self.s2_l[lane];
        let eligible = p.valid
            && p.tlb_done
            && !self.s3_parked[lane]
            && !p.paired_squashed
            && !p.fault.fault_valid
            && !p.replay_valid
            && !p.queried_s2
            && !p.fwd_query_owed
            && !p.uop.is_lr
            && !p.uop.is_amo_half
            && p.byte_present != 0;
        if !eligible {
            return PSQ_FWD_QUERY_ITEM_EMPTY;
        }
        PsqFwdQueryItem {
            valid: true,
            tid: p.uop.tid,
            slot: lane,
            line_paddr: p.line_paddr & !0x3F,
            byte_set: p.byte_present,
            sq_snap: p.uop.sq_snap,
            // Parent stamps the visibility frontier at
            // query issue (PSQ §3.3 rule 1 exception).
            visibility: 0,
            memory_type: p.memory_type,
            pair_vsq_ref_valid: false,
            pair_vsq_ref: 0,
                    lq_idx: p.uop.lq_idx,
        }
    }

    #[callee]
    pub fn deliver_dcache_resp(&mut self, resp: LoadPaResp) {
        self.pending_dcache_resp.push(resp);
    }

    #[callee]
    pub fn deliver_paired_accepted(&mut self, a: PairedAccepted) {
        self.pending_paired_accepted.push(a);
    }

    #[callee]
    pub fn deliver_paired_status(&mut self, st: PairedLoadStatus) {
        self.pending_paired_status.push(st);
    }

    #[callee]
    pub fn deliver_paired_resp(&mut self, resp: PairedLoadResp) {
        self.pending_paired_resp.push(resp);
    }

    #[callee]
    pub fn deliver_direct_dtlb_outcome(&mut self, o: PairedDirectOutcome) {
        self.pending_direct_outcome.push(o);
    }

    /// Offer lane `lane`'s s0 latch as a paired candidate, or an
    /// invalid candidate. Eligible: speculative scalar, not
    /// LR/AMO (the paired form is never exclusive), not strictly
    /// ordered, single-line size in 1..=8, no latched fault and
    /// no translate/paired issue yet. Vector and store passes
    /// keep the direct DTLB lane path.
    #[callee]
    pub fn peek_s0_paired_candidate(&self, lane: usize) -> PairedCandidate {
        assert!(
            lane < LOAD_PORTS,
            "LoadUnit::peek_s0_paired_candidate lane OOB"
        );
        let p = self.s0_l[lane];
        let eligible = p.valid
            && !p.fault.fault_valid
            // An LRQ reissue arrives with its PA already resolved
            // (`tlb_sent`/`tlb_done` set at the reissue latch) but
            // still re-pairs: the continuation/status/echo
            // obligations are owed per pass, not per translation.
            // A refused reissue keeps the resolved-PA path (no
            // legacy retranslate, since `peek_s0_translate_req`
            // still gates on `tlb_sent`).
            && (!p.tlb_sent || p.from_lrq)
            && !p.paired_sent
            && !p.uop.isvec
            && !p.uop.is_lr
            && !p.uop.is_amo_half
            && !p.uop.strictly_ordered
            // Ordering-gated passes never create a paired
            // demand ahead of the s2 gate verdict.
            && !p.aq_class
            && !p.aq_ref_valid
            && !p.ss_dep_valid
            && !p.split_candidate
            && p.uop.size >= 1
            && p.uop.size <= 8
            && (p.vaddr & 0x3F) + (p.uop.size as u64) <= 64;
        if !eligible {
            return PAIRED_CANDIDATE_EMPTY;
        }
        let mut bank_map = DCACHE_BANK_MAP_EMPTY;
        let mut i = 0usize;
        while i < VLENB {
            bank_map[i] = DcacheBankByte {
                present: p.bank_map[i].present,
                bankaddr: p.bank_map[i].bankaddr,
            };
            i += 1;
        }
        PairedCandidate {
            valid: true,
            lane,
            tid: p.uop.tid,
            idx: p.uop.lq_idx as usize,
            is_frag1: p.uop.is_frag1,
            vaddr: p.vaddr,
            size: p.uop.size,
            force_virt: p.uop.force_virt,
            bank_map,
            uop: p.uop,
            resolved_bank_map: p.bank_map,
            cluster_id: p.cluster_id,
            iq_local_id: p.iq_local_id,
            mb_index: p.mb_index,
            mb_valid: p.mb_valid,
        }
    }

    #[callee]
    pub fn set_redirect_filter(&mut self, f: LoadRedirectFilter<NT>) {
        self.pending_redirect.set(f);
    }

    #[callee]
    pub fn kill_cflow(&mut self, req: LrqKillCflowReq<32>) {
        self.pending_kill.push(req);
    }

    #[callee]
    pub fn notify_non_spec_head(&mut self, pair: (usize, u32)) {
        self.pending_non_spec.push(pair);
    }

    /// Parent `excl_in_flight` clear (W41: NC SC Comp,
    /// orphan, squash): a held post-commit NC LR pass
    /// proceeds next cycle.
    #[callee]
    pub fn excl_clear(&mut self, tid: usize) {
        self.pending_excl_clear.push(tid);
    }

    #[callee]
    pub fn deliver_gate_tick(&mut self, tick: LoadGateTick<NT>) {
        self.pending_gate_tick.set(tick);
    }

    #[callee]
    pub fn deliver_amo_std_done(&mut self, req: (usize, u32)) {
        self.pending_amo_std.push(req);
    }

    #[callee]
    pub fn deliver_pa_accepted(&mut self, lane: usize) {
        self.pending_pa_accepted.push(lane);
    }

    #[callee]
    pub fn scalar_ld_free(&self) -> usize {
        16usize.saturating_sub(self.scalar_ld_q_len)
    }

    #[callee]
    pub fn read_s3_out(&self, lane: usize) -> LoadLaneS3Out {
        assert!(lane < LOAD_PORTS, "LoadUnit::read_s3_out lane OOB");
        self.s3_out[lane]
    }

    #[callee]
    pub fn read_pa_req_out(&self, lane: usize) -> LoadPaReq {
        assert!(lane < LOAD_PORTS, "LoadUnit::read_pa_req_out lane OOB");
        let mut req = self.pa_req_out[lane];
        req.lane = lane;
        req
    }

    /// Stage-1 `forward_prefilter` output (refired on pre-grant s2 hold, LSQ-44/63).
    #[callee]
    pub fn peek_s1_fwd_prefilter(&self, lane: usize) -> PsqFwdPrefilterItem {
        assert!(lane < LOAD_PORTS, "LoadUnit::peek_s1_fwd_prefilter lane OOB");
        let p = if self.s2_l[lane].valid && !self.s2_l[lane].queried_s2 && !self.s2_l[lane].fwd_query_owed {
            self.s2_l[lane]
        } else {
            self.s1_l[lane]
        };
        if !p.valid || p.fault.fault_valid || p.replay_valid || p.uop.is_lr || p.uop.is_amo_half {
            return PSQ_FWD_PREFILTER_ITEM_EMPTY;
        }
        PsqFwdPrefilterItem {
            valid: true,
            tid: p.uop.tid,
            slot: lane,
            line_offset: ((p.vaddr.wrapping_shr(6)) & 0x3F) as u8,
            chunk_mask: psq::pure::compute_chunk_present(p.byte_present),
        }
    }

    /// Stage-1 paired C1 continuation (`pa_valid = 0` on miss/fault/squash/NC/IO, LSQ-75).
    #[callee]
    pub fn peek_s1_c1_continuation(&self, lane: usize) -> LoadS1C1Continuation {
        assert!(lane < LOAD_PORTS, "LoadUnit::peek_s1_c1_continuation lane OOB");
        let p = self.s1_l[lane];
        if !p.valid || !p.paired_sent {
            return LOAD_S1_C1_CONT_EMPTY;
        }
        let is_cacheable = types::pure::is_cacheable(p.memory_type);
        let is_side_effect = (p.memory_type & 0b110) != 0;
        let pa_valid = p.tlb_done
            && !p.fault.fault_valid
            && !p.paired_squashed
            && is_cacheable
            && !is_side_effect;
        LoadS1C1Continuation {
            valid: true,
            lane,
            tid: p.uop.tid,
            lrq_entry_id: p.lrq_entry_id,
            pa_valid,
            line_paddr: if pa_valid { p.line_paddr } else { 0 },
            dcache_echo_issued: pa_valid,
        }
    }

    #[callee]
    pub fn deliver_fwd_s4_resp(&mut self, pair: (usize, PsqForwardS4Resp)) {
        self.pending_fwd_s4.push(pair);
    }

    #[callee]
    pub fn deliver_s2_fwd_overflow(&mut self, overflow: [bool; LOAD_PORTS]) {
        self.pending_s2_fwd_overflow.set(overflow);
    }

    #[callee]
    pub fn deliver_fence_gates(&mut self, gates: LoadFenceGates<NT>) {
        self.pending_fence_gates.set(gates);
    }

    #[callee]
    pub fn deliver_mb_throttle(&mut self, throttle_c1: bool) {
        self.pending_mb_throttle.set(throttle_c1);
    }

    #[callee]
    pub fn deliver_pl2_vec_pending(&mut self, pending: bool) {
        self.pending_pl2_vec_pending.set(pending);
    }

    #[callee]
    pub fn deliver_wb_bank_grant(&mut self, grants: [bool; LOAD_PORTS]) {
        self.pending_wb_bank_grant.set(grants);
    }

    #[callee]
    pub fn deliver_dcache_resp_with_retry(&mut self, pair: (LoadPaResp, bool)) {
        self.pending_dcache_retry_resp.push(pair);
    }

    #[callee]
    pub fn inject_s1_miss_notice(&mut self, notice: S1MissNotice) {
        self.pending_s1_miss_inject.push(notice);
    }

    #[callee]
    pub fn mark_s4_committed_owner(&mut self, lane: usize) {
        assert!(lane < LOAD_PORTS, "LoadUnit::mark_s4_committed_owner lane OOB");
        self.pending_s4_commit_owner.push(lane);
    }

    #[callee]
    pub fn read_s4_out(&self, lane: usize) -> LoadLaneS4Out {
        assert!(lane < LOAD_PORTS, "LoadUnit::read_s4_out lane OOB");
        self.s4_out[lane]
    }

    #[callee]
    pub fn read_w6b_bundle(&self) -> LoadW6bBundle {
        self.w6b_out
    }

    #[callee]
    pub fn read_mb_sched_hints(&self) -> LoadMbSchedHints {
        self.mb_sched_hints
    }

    #[callee]
    pub fn claim_ord_load(&mut self, req: OrdLoadClaimReq) {
        assert!(req.tid < NT, "LoadUnit::claim_ord_load tid OOB");
        self.pending_ord_claim.push(req);
    }

    #[callee]
    pub fn ord_load_step(&mut self, req: OrdLoadStepReq) {
        assert!(req.tid < NT, "LoadUnit::ord_load_step tid OOB");
        self.pending_ord_step.push(req);
    }

    #[callee]
    pub fn ord_load_retire_or_trap(&mut self, req: OrdLoadRetireTrapReq) {
        assert!(req.tid < NT, "LoadUnit::ord_load_retire_or_trap tid OOB");
        self.pending_ord_retire_trap.push(req);
    }

    #[callee]
    pub fn read_ord_seq(&self, tid: usize) -> LoadOrdSeqState {
        assert!(tid < NT, "LoadUnit::read_ord_seq tid OOB");
        self.state_ord_seq[tid]
    }

    #[callee]
    pub fn read_gen_alloc_bundle(&self) -> LoadGenAllocBundle {
        self.gen_alloc_out
    }

    /// Build a W3 `RarQueryItem` for lane `lane`'s s2 latch (called by Parent router).
    #[callee]
    pub fn peek_s2_rar_query(&self, lane: usize) -> RarQueryItem {
        assert!(lane < LOAD_PORTS, "LoadUnit::peek_s2_rar_query lane OOB");
        // Park refresh RAR requery (section 3.5,
        // query-only against the live registration).
        if self.s3_parked[lane] && self.park_age[lane] >= 1 {
            let p = self.s3_l[lane];
            if p.valid
                && !p.fault.fault_valid
                && !p.replay_valid
                && !p.paired_demand
                && !p.pa_accepted
                && types::pure::is_cacheable(p.memory_type)
            {
                return RarQueryItem {
                    valid: true,
                    tid: p.uop.tid,
                    slot: lane,
                    lq_idx: p.uop.lq_idx,
                    rob_idx: p.uop.rob_idx,
                    uop_idx: p.uop.uop_idx,
                    is_multi_uop: p.uop.is_multi_uop,
                    paddr: p.line_paddr,
                    is_nc_or_device: false,
                    data_valid: false,
                    requery: true,
                    alloc_id: p.rar_alloc_id,
                };
            }
            return RAR_QUERY_ITEM_EMPTY;
        }
        let p = self.s2_l[lane];
        if !p.valid || self.s3_parked[lane] || p.fault.fault_valid || p.replay_valid {
            return RAR_QUERY_ITEM_EMPTY;
        }
        RarQueryItem {
            valid: true,
            tid: p.uop.tid,
            slot: lane,
            lq_idx: p.uop.lq_idx,
            rob_idx: p.uop.rob_idx,
            uop_idx: p.uop.uop_idx,
            is_multi_uop: p.uop.is_multi_uop,
            paddr: p.line_paddr,
            is_nc_or_device: !types::pure::is_cacheable(p.memory_type),
            data_valid: false,
            requery: false,
            alloc_id: RAR_ALLOC_NONE,
        }
    }

    /// Build a W3 `RawRegItem` for lane `lane`'s s2 latch (called by Parent router).
    #[callee]
    pub fn peek_s2_raw_reg(&self, lane: usize) -> RawRegItem {
        assert!(lane < LOAD_PORTS, "LoadUnit::peek_s2_raw_reg lane OOB");
        let p = self.s2_l[lane];
        if !p.valid || self.s3_parked[lane] || p.fault.fault_valid || p.replay_valid {
            return RAW_REG_ITEM_EMPTY;
        }
        RawRegItem {
            valid: true,
            tid: p.uop.tid,
            slot: lane,
            lq_idx: p.uop.lq_idx,
            lrq_idx: p.lrq_entry_id,
            sq_snap: p.uop.sq_snap,
            rob_idx: p.uop.rob_idx,
            uop_idx: p.uop.uop_idx,
            vsq_ref_valid: false,
            vsq_ref: 0,
            sre_id: p.uop.sre_id,
            pc: p.uop.pc,
            paddr: p.line_paddr,
            byte_present: p.byte_present,
        }
    }

    /// Build a `DtlbTranslateReq` for lane `lane`'s s0 latch (called by Parent router).
    #[callee]
    pub fn peek_s0_translate_req(&self, lane: usize, tag_idx_w: usize) -> (bool, DtlbTranslateReq) {
        let p = self.s0_l[lane];
        if !p.valid || p.fault.fault_valid || p.tlb_sent || p.paired_sent {
            return (
                false,
                DtlbTranslateReq {
                    tag: 0,
                    vaddr: 0,
                    tid: 0,
                    cmd: CMD_LD,
                    tlb_hint: 0,
                    force_virt: false,
                    is_sq: false,
                },
            );
        }
        let tag = types::pure::encode_req_tag(
            false,
            p.uop.is_frag1,
            (p.uop.lq_idx as usize) & (1usize.wrapping_shl(tag_idx_w as u32).wrapping_sub(1)),
            tag_idx_w,
        );
        (
            true,
            DtlbTranslateReq {
                tag,
                vaddr: p.vaddr,
                tid: p.uop.tid,
                cmd: if p.uop.is_amo_half {
                    CMD_ATOM_W
                } else if p.uop.load_execute {
                    CMD_LD_X
                } else {
                    CMD_LD
                },
                tlb_hint: (if p.from_lrq { LRQ_HINT_BIT | p.lrq_entry_id } else { p.lrq_entry_id }) as u32,
                force_virt: p.uop.force_virt,
                is_sq: false,
            },
        )
    }

    /// Per-uop ordering gate (section 3.3 #1) on the
    /// registered frontier snapshot. Returns
    /// (blocked, cause, block_ref) in spec else-chain
    /// order C_SO, C_ST, C_AQ, C_MA.
    fn ordering_gate(
        &self,
        tid: usize,
        rob_idx: u32,
        sq_snap: u32,
        strictly_ordered: bool,
        aq_class: bool,
        is_amo_half: bool,
        amo_std_done: bool,
        aq_ref_valid: bool,
        aq_ref_lq_idx: u32,
        ss_dep_valid: bool,
        ss_dep_sq_idx: u32,
        ss_dep_strict: bool,
        ss_dep_live: bool,
    ) -> (bool, u8, u32) {
        if tid >= NT {
            return (false, 0, 0);
        }
        let t = self.gate_tick;
        let at_head = (t.rob_head_valid[tid] && t.rob_head[tid] == rob_idx)
            || (self.non_spec_head_valid[tid] && self.non_spec_head_rob[tid] == rob_idx);
        if strictly_ordered && !at_head {
            return (true, C_SO, rob_idx);
        }
        if aq_class {
            // Published drain is min-1 form: reaching
            // sq_snap-1 means every strictly older store
            // drained; the own AMO half at sq_snap may
            // still hold the fold (Block section 3.6).
            let bound = sq_snap.wrapping_sub(1) & ((1u32 << t.vsq_id_w) - 1);
            if types::pure::is_before(t.drain[tid], bound, t.vsq_id_w)
                || (is_amo_half && !amo_std_done)
            {
                return (true, C_ST, sq_snap);
            }
        }
        if aq_ref_valid {
            let past = types::pure::age_key(aq_ref_lq_idx.wrapping_add(1) as u64, t.lq_id_w);
            if types::pure::is_before(t.ld_wb_ptr[tid], past, t.lq_id_w) {
                return (true, C_AQ, aq_ref_lq_idx);
            }
        }
        if ss_dep_valid && (ss_dep_strict || ss_dep_live) {
            let block_ref = if ss_dep_strict {
                sq_snap
            } else {
                ss_dep_sq_idx
            };
            // Strict bound is a frontier (min-1 compare);
            // non-strict names a store entry id.
            let bound = if ss_dep_strict {
                block_ref.wrapping_sub(1) & ((1u32 << t.vsq_id_w) - 1)
            } else {
                block_ref
            };
            if types::pure::is_before(t.st_addr_ready[tid], bound, t.vsq_id_w) {
                return (true, C_MA, block_ref);
            }
        }
        (false, 0, 0)
    }

    /// s1 memory-type gate (section 3.2 #6 + NC-AMO
    /// section 3.9): decides the split class from the
    /// head type, latches state_split_head_type at tail
    /// injection, faults a device page-crossing head and
    /// a tail whose type mismatches the latched head
    /// type on a page-crossing pair. Returns true when
    /// the decision must defer (no split record or no
    /// high-side hold free); the head holds in s1.
    fn apply_s1_type_gate(
        &self,
        lane: usize,
        mut p: LoadPassLatch,
    ) -> (
        bool,
        LoadPassLatch,
        usize,
        SplitLoadRecord,
        usize,
        LoadPassLatch,
    ) {
        let none = (
            false,
            p,
            SPLIT_LOAD_CAP,
            SPLIT_LOAD_REC_EMPTY,
            LOAD_PORTS,
            LOAD_PASS_LATCH_EMPTY,
        );
        if p.fault.fault_valid || !p.tlb_done {
            return none;
        }
        if p.uop.is_amo_half && !types::pure::is_cacheable(p.memory_type) {
            p.fault = FaultInfo {
                fault_valid: true,
                fault_code: 7,
                fault_addr: p.vaddr,
                fault_addr2: 0,
                fault_inst: 0,
            };
            return (
                false,
                p,
                SPLIT_LOAD_CAP,
                SPLIT_LOAD_REC_EMPTY,
                LOAD_PORTS,
                LOAD_PASS_LATCH_EMPTY,
            );
        }
        if p.uop.is_frag1 {
            if p.page_cross && !p.carry_out {
                let mut si = 0usize;
                while si < SPLIT_LOAD_CAP {
                    let sr = self.state_split[si];
                    if sr.valid && sr.tid == p.uop.tid && sr.lq_idx == p.uop.lq_idx {
                        if sr.head_type_valid {
                            let head_cacheable = types::pure::is_cacheable(sr.head_type);
                            let tail_ok = if head_cacheable {
                                types::pure::is_cacheable(p.memory_type)
                            } else {
                                // NC head: only an NC tail proceeds.
                                p.memory_type == crate::cl::types::MEM_TYPE_NC
                            };
                            if !tail_ok {
                                p.fault = FaultInfo {
                                    fault_valid: true,
                                    fault_code: 5,
                                    fault_addr: p.vaddr,
                                    fault_addr2: 0,
                                    fault_inst: 0,
                                };
                            }
                        }
                        break;
                    }
                    si = si.wrapping_add(1);
                }
            }
            return (
                false,
                p,
                SPLIT_LOAD_CAP,
                SPLIT_LOAD_REC_EMPTY,
                LOAD_PORTS,
                LOAD_PASS_LATCH_EMPTY,
            );
        }
        if !p.split_candidate || p.split_pair {
            return (
                false,
                p,
                SPLIT_LOAD_CAP,
                SPLIT_LOAD_REC_EMPTY,
                LOAD_PORTS,
                LOAD_PASS_LATCH_EMPTY,
            );
        }
        let page_cross = pure::scalar_crosses_page(p.vaddr, p.split_orig_size);
        p.page_cross = page_cross;
        let device = (p.memory_type & 0b110) != 0;
        if page_cross && device {
            p.fault = FaultInfo {
                fault_valid: true,
                fault_code: 5,
                fault_addr: p.vaddr,
                fault_addr2: 0,
                fault_inst: 0,
            };
            p.split_candidate = false;
            return (
                false,
                p,
                SPLIT_LOAD_CAP,
                SPLIT_LOAD_REC_EMPTY,
                LOAD_PORTS,
                LOAD_PASS_LATCH_EMPTY,
            );
        }
        if !types::pure::is_cacheable(p.memory_type) && !page_cross {
            // NC/device line-crossing inside one page:
            // one full-size cflow, no split (section
            // 3.1 #1(c)).
            p.split_candidate = false;
            return (
                false,
                p,
                SPLIT_LOAD_CAP,
                SPLIT_LOAD_REC_EMPTY,
                LOAD_PORTS,
                LOAD_PASS_LATCH_EMPTY,
            );
        }
        // Split pair: cacheable line-crossing, or NC
        // page-crossing. Find record + high-side hold.
        let mut rec_idx = SPLIT_LOAD_CAP;
        let mut si = 0usize;
        while si < SPLIT_LOAD_CAP {
            if !self.state_split[si].valid {
                rec_idx = si;
                break;
            }
            si = si.wrapping_add(1);
        }
        let mut hold_lane = LOAD_PORTS;
        if !self.scalar_high_hold[lane].valid {
            hold_lane = lane;
        } else {
            let mut li = 0usize;
            while li < LOAD_PORTS {
                if !self.scalar_high_hold[li].valid {
                    hold_lane = li;
                    break;
                }
                li = li.wrapping_add(1);
            }
        }
        if rec_idx == SPLIT_LOAD_CAP || hold_lane == LOAD_PORTS {
            return (
                true,
                p,
                SPLIT_LOAD_CAP,
                SPLIT_LOAD_REC_EMPTY,
                LOAD_PORTS,
                LOAD_PASS_LATCH_EMPTY,
            );
        }
        let lo_bytes = p.split_lo_bytes;
        let hi_va = (p.vaddr & !0x3F).wrapping_add(64);
        let carry_out = (p.vaddr & !0x3F).checked_add(64).is_none();
        let rec_out = SplitLoadRecord {
            valid: true,
            tid: p.uop.tid,
            lq_idx: p.uop.lq_idx,
            rob_idx: p.uop.rob_idx,
            lo_done: false,
            hi_done: false,
            lo_val: 0,
            hi_val: 0,
            orig_size: p.split_orig_size,
            lo_bytes,
            is_signed: p.uop.is_signed,
            head_type: p.memory_type,
            head_type_valid: true,
            page_cross,
            carry_out,
        };
        let hi_sz = p.split_orig_size.saturating_sub(lo_bytes);
        let (bm_hi, _) = pure::build_scalar_line_bank_map(hi_va, hi_sz);
        let bp_hi = types::pure::expand_bank_map_to_line_mask(&bm_hi);
        let mut hi_uop = p.uop;
        hi_uop.size = hi_sz;
        hi_uop.is_signed = false;
        hi_uop.is_lr = false;
        hi_uop.is_amo_half = false;
        hi_uop.is_frag1 = true;
        let hi_out = LoadPassLatch {
            valid: true,
            uop: hi_uop,
            lrq_entry_id: SPLIT_FRAG1_HINT_BIT | (p.uop.lq_idx as usize),
            vaddr: hi_va,
            bank_map: bm_hi,
            byte_present: bp_hi,
            cluster_id: p.cluster_id,
            iq_local_id: p.iq_local_id,
            // Carry-out latch forces the hi fault; the
            // wrapped VA never translates (Grill 2).
            fault: if carry_out {
                FaultInfo {
                    fault_valid: true,
                    fault_code: 5,
                    fault_addr: hi_va,
                    fault_addr2: 0,
                    fault_inst: 0,
                }
            } else {
                FAULT_NONE
            },
            split_pair: true,
            split_orig_size: p.split_orig_size,
            split_lo_bytes: lo_bytes,
            page_cross,
            carry_out,
            ss_dep_valid: p.ss_dep_valid,
            ss_dep_sq_idx: p.ss_dep_sq_idx,
            ss_dep_strict: p.ss_dep_strict,
            ss_dep_live: p.ss_dep_live,
            aq_class: p.aq_class,
            aq_ref_valid: p.aq_ref_valid,
            aq_ref_lq_idx: p.aq_ref_lq_idx,
            ..LOAD_PASS_LATCH_EMPTY
        };
        p.uop.size = lo_bytes;
        p.uop.is_signed = false;
        p.split_pair = true;
        p.split_candidate = false;
        p.carry_out = carry_out;
        (false, p, rec_idx, rec_out, hold_lane, hi_out)
    }

    fn is_killed(&self, f: LoadRedirectFilter<NT>, tid: usize, rob_idx: u32) -> bool {
        if !f.active[tid] {
            return false;
        }
        if f.include_inst[tid] {
            types::pure::is_not_before(rob_idx, f.rob_idx[tid], self.rob_id_w)
        } else {
            types::pure::is_after(rob_idx, f.rob_idx[tid], self.rob_id_w)
        }
    }

    #[commit]
    pub fn commit_state(&mut self) {
        let _ = VIOL_RAR_FLUSH_AFTER;
        let redir = self
            .pending_redirect
            .try_consume()
            .unwrap_or(LoadRedirectFilter {
                active: [false; NT],
                rob_idx: [0; NT],
                include_inst: [false; NT],
            });
        for _kill in self.pending_kill.drain() {}
        // Clear any split-load records or pending high-side injections killed by redirect (B-1/B-3).
        let mut sh = 0usize;
        while sh < LOAD_PORTS {
            let h = self.scalar_high_hold[sh];
            if h.valid && self.is_killed(redir, h.uop.tid, h.uop.rob_idx) {
                self.scalar_high_hold[sh] = LOAD_PASS_LATCH_EMPTY;
            }
            let rh = self.reissue_hold[sh];
            if rh.valid && self.is_killed(redir, rh.tid, rh.uop.rob_idx) {
                self.reissue_hold[sh] = LRQ_REISSUE_ITEM_EMPTY;
            }
            sh = sh.wrapping_add(1);
        }
        if self.scalar_ld_q_len > 0 {
            let mut keep = 0usize;
            let mut qi = 0usize;
            while qi < self.scalar_ld_q_len {
                let q = self.scalar_ld_q[qi];
                if q.valid && !self.is_killed(redir, q.tid, q.rob_idx) {
                    self.scalar_ld_q[keep] = q;
                    keep = keep.wrapping_add(1);
                }
                qi = qi.wrapping_add(1);
            }
            let mut zi = keep;
            while zi < self.scalar_ld_q_len {
                self.scalar_ld_q[zi] = SCALAR_EXEC_LOAD_EMPTY;
                zi = zi.wrapping_add(1);
            }
            self.scalar_ld_q_len = keep;
        }
        let mut si = 0usize;
        while si < SPLIT_LOAD_CAP {
            let sr = self.state_split[si];
            if sr.valid && self.is_killed(redir, sr.tid, sr.rob_idx) {
                self.state_split[si] = SPLIT_LOAD_REC_EMPTY;
            }
            si = si.wrapping_add(1);
        }
        for (tid, rob_idx) in self.pending_non_spec.drain() {
            if tid < NT {
                self.non_spec_head_valid[tid] = true;
                self.non_spec_head_rob[tid] = rob_idx;
            }
        }
        if let Some(tick) = self.pending_gate_tick.try_consume() {
            self.gate_tick = tick;
        }
        for (tid, vsq_id) in self.pending_amo_std.drain() {
            let mut li = 0usize;
            while li < LOAD_PORTS {
                if self.s0_l[li].valid
                    && self.s0_l[li].uop.tid == tid
                    && self.s0_l[li].uop.is_amo_half
                    && self.s0_l[li].amo_sq_phys_idx == vsq_id
                {
                    self.s0_l[li].amo_std_done = true;
                }
                if self.s1_l[li].valid
                    && self.s1_l[li].uop.tid == tid
                    && self.s1_l[li].uop.is_amo_half
                    && self.s1_l[li].amo_sq_phys_idx == vsq_id
                {
                    self.s1_l[li].amo_std_done = true;
                }
                if self.s2_l[li].valid
                    && self.s2_l[li].uop.tid == tid
                    && self.s2_l[li].uop.is_amo_half
                    && self.s2_l[li].amo_sq_phys_idx == vsq_id
                {
                    self.s2_l[li].amo_std_done = true;
                }
                if self.hold_park[li].valid
                    && self.hold_park[li].uop.tid == tid
                    && self.hold_park[li].uop.is_amo_half
                    && self.hold_park[li].amo_sq_phys_idx == vsq_id
                {
                    self.hold_park[li].amo_std_done = true;
                }
                li = li.wrapping_add(1);
            }
        }
        for lane in self.pending_pa_accepted.drain() {
            if lane < LOAD_PORTS {
                if self.s2_l[lane].valid {
                    self.s2_l[lane].pa_accepted = true;
                }
                if self.s3_l[lane].valid {
                    self.s3_l[lane].pa_accepted = true;
                }
                if self.hold_park[lane].valid {
                    self.hold_park[lane].pa_accepted = true;
                }
            }
        }
        for tid in self.pending_excl_clear.drain() {
            if tid < NT {
                self.excl_in_flight[tid] = false;
            }
        }

        // Collect per-lane responses arriving this cycle.
        let mut rar_r = [RAR_RESP_EMPTY; LOAD_PORTS];
        for (slot, r) in self.pending_rar_resp.drain() {
            if slot < LOAD_PORTS {
                rar_r[slot] = r;
            }
        }
        let mut raw_r = [RAW_RESP_EMPTY; LOAD_PORTS];
        for (slot, r) in self.pending_raw_resp.drain() {
            if slot < LOAD_PORTS {
                raw_r[slot] = r;
            }
        }
        let mut fwd_r = [PSQ_FWD_RESP_EMPTY; LOAD_PORTS];
        // Response newly landed for the pass currently in s3
        // (it was owed and unseen before this drain). A parked
        // s3 may only consume its own response; a response for
        // the held s2 pass must not complete/replay s3.
        let mut fwd_resp_new_for_s3 = [false; LOAD_PORTS];
        for (slot, r) in self.pending_fwd_resp.drain() {
            if slot < LOAD_PORTS {
                fwd_r[slot] = r;
                if r.valid {
                    if self.s3_l[slot].valid
                        && self.s3_l[slot].fwd_query_owed
                        && !self.s3_l[slot].fwd_resp_seen
                    {
                        fwd_resp_new_for_s3[slot] = true;
                    }
                    if self.s3_l[slot].valid {
                        self.s3_l[slot].fwd_resp_seen = true;
                    }
                    if self.hold_park[slot].valid {
                        self.hold_park[slot].fwd_resp_seen = true;
                    }
                    if self.s2_l[slot].valid {
                        self.s2_l[slot].fwd_resp_seen = true;
                    }
                }
            }
        }
        for lane in self.pending_fwd_issued.drain() {
            if lane < LOAD_PORTS {
                if self.s2_l[lane].valid {
                    self.s2_l[lane].fwd_query_owed = true;
                }
                if self.s3_l[lane].valid {
                    self.s3_l[lane].fwd_query_owed = true;
                }
                if self.hold_park[lane].valid {
                    self.hold_park[lane].fwd_query_owed = true;
                }
                if self.s3_parked[lane] {
                    // Park refresh: fresh response replaces
                    // the held s2 query verdict.
                    if self.s3_l[lane].valid {
                        self.s3_l[lane].fwd_resp_seen = false;
                    }
                    if self.hold_park[lane].valid {
                        self.hold_park[lane].fwd_resp_seen = false;
                    }
                }
            }
        }
        let mut dc_resps = [LOAD_PA_RESP_EMPTY; LOAD_PORTS];
        let mut dc_cnt = 0usize;
        for dr in self.pending_dcache_resp.drain() {
            if dc_cnt < LOAD_PORTS {
                dc_resps[dc_cnt] = dr;
                dc_cnt += 1;
            }
        }
        let mut tlb_resps = [DTLB_TRANSLATE_RESULT_EMPTY; 8];
        let mut tlb_cnt = 0usize;
        for tr in self.pending_tlb_res.drain() {
            if tlb_cnt < 8 {
                tlb_resps[tlb_cnt] = tr;
                tlb_cnt += 1;
            }
        }

        // ---- Paired deliveries: bind key, latch status/direct
        // outcome on whichever stage holds the pass, buffer echo.
        for a in self.pending_paired_accepted.drain() {
            if a.lane < LOAD_PORTS {
                // No echo clear on accept: a buffered echo for
                // an older pass on this lane is still owed to
                // that pass at s3. Parent suppresses echoes
                // landing after the s3 fate, and every s3 fate
                // clears its own matched slot, so no stale echo
                // accumulates in the skid.
                let p = self.s0_l[a.lane];
                if p.valid && p.uop.tid == a.tid && p.uop.lq_idx == a.lq_idx && !p.paired_sent {
                    self.s0_l[a.lane].paired_sent = true;
                    self.s0_l[a.lane].lrq_allocated = true;
                    self.s0_l[a.lane].lrq_entry_id = a.lrq_idx;
                    self.s0_l[a.lane].tlb_sent = true;
                }
            }
        }
        for st in self.pending_paired_status.drain() {
            if st.valid && st.lane < LOAD_PORTS {
                self.c3_status_sink[st.lane] = st;
            }
            if st.valid && st.lane < LOAD_PORTS {
                // Exactly-once is Parent-accounted; here the first
                // status for the key latches hit/data_on_time on
                // whichever stage holds the pass.
                let mut stages = [
                    self.s3_l[st.lane],
                    self.s2_l[st.lane],
                    self.s1_l[st.lane],
                    self.s0_l[st.lane],
                    self.hold_park[st.lane],
                ];
                let mut i = 0usize;
                while i < 5 {
                    if stages[i].valid
                        && stages[i].paired_sent
                        && stages[i].lrq_entry_id == st.cflow_hint
                        && stages[i].uop.tid == st.tid
                        && !stages[i].paired_status_seen
                    {
                        stages[i].paired_status_seen = true;
                        stages[i].paired_hit = st.hit;
                        stages[i].paired_data_on_time = st.data_on_time;
                    }
                    i += 1;
                }
                self.s3_l[st.lane] = stages[0];
                self.s2_l[st.lane] = stages[1];
                self.s1_l[st.lane] = stages[2];
                self.s0_l[st.lane] = stages[3];
                self.hold_park[st.lane] = stages[4];
            }
        }
        for o in self.pending_direct_outcome.drain() {
            if o.lane < LOAD_PORTS {
                let mut stages = [
                    self.s1_l[o.lane],
                    self.s0_l[o.lane],
                    self.s2_l[o.lane],
                    self.s3_l[o.lane],
                    self.hold_park[o.lane],
                ];
                let mut i = 0usize;
                while i < 5 {
                    if stages[i].valid
                        && stages[i].paired_sent
                        && stages[i].lrq_entry_id == o.cflow_hint
                        && stages[i].uop.tid == o.tid
                        && !stages[i].paired_outcome_seen
                    {
                        stages[i].paired_outcome_seen = true;
                        stages[i].tlb_sent = true;
                        stages[i].tlb_done = true;
                        if o.squashed {
                            // Dead pass: latch no fault/replay and
                            // no demand; s3 drops it.
                            stages[i].paired_squashed = true;
                            stages[i].paired_demand = false;
                            stages[i].replay_valid = false;
                        } else if o.outcome == crate::cl::types::DIRECT_DTLB_HIT {
                            stages[i].line_paddr = o.paddr;
                            stages[i].memory_type = o.memory_type;
                            stages[i].paired_demand = o.demand;
                        } else if o.outcome == crate::cl::types::DIRECT_DTLB_FAULT {
                            stages[i].fault = if o.fault.fault_valid {
                                o.fault
                            } else {
                                FaultInfo {
                                    fault_valid: true,
                                    fault_code: 13,
                                    fault_addr: stages[i].vaddr,
                                    fault_addr2: 0,
                                    fault_inst: 0,
                                }
                            };
                        } else {
                            // Fast miss: replay C_TM; the walk
                            // echo stays live in Parent/LRQ.
                            stages[i].replay_valid = true;
                            stages[i].replay_cause = C_TM;
                        }
                    }
                    i += 1;
                }
                self.s1_l[o.lane] = stages[0];
                self.s0_l[o.lane] = stages[1];
                self.s2_l[o.lane] = stages[2];
                self.s3_l[o.lane] = stages[3];
                self.hold_park[o.lane] = stages[4];
            }
        }
        for resp in self.pending_paired_resp.drain() {
            if resp.lane < LOAD_PORTS {
                assert!(
                    self.paired_resp_len[resp.lane] < PAIRED_ECHO_SKID_DEPTH,
                    "LoadUnit::paired echo skid overflow: echo would be lost"
                );
                let slot = self.paired_resp_len[resp.lane];
                self.paired_resp_buf[resp.lane][slot] = PairedRespBuf {
                    valid: true,
                    cflow_hint: resp.cflow_hint,
                    data: resp.data,
                    beat_data: resp.beat_data,
                    fault: resp.fault,
                    retry: resp.retry,
                };
                self.paired_resp_len[resp.lane] = slot + 1;
            }
        }

        // ---- DEV3-S7: drain fence gates, MB throttle, WB grants, s4 PSQ resp, retry resp, s1 miss ----
        if let Some(fg) = self.pending_fence_gates.try_consume() {
            self.state_ord_store_fence = fg.ord_store_fence;
            self.state_fence_hold = fg.fence_hold;
        }
        if let Some(th) = self.pending_mb_throttle.try_consume() {
            self.s4_write_throttle_c1 = th;
        }
        if let Some(pv) = self.pending_pl2_vec_pending.try_consume() {
            self.pl2_vec_resp_pending = pv;
        }
        if let Some(wb) = self.pending_wb_bank_grant.try_consume() {
            self.wb_bank_grant = wb;
        }
        let s2_ovf = self.pending_s2_fwd_overflow.try_consume().unwrap_or([false; LOAD_PORTS]);
        let mut fwd_s4_r = [PSQ_FWD_S4_RESP_EMPTY; LOAD_PORTS];
        for (l, resp) in self.pending_fwd_s4.drain() {
            if l < LOAD_PORTS {
                fwd_s4_r[l] = resp;
            }
        }
        let mut dc_retry_resps = [(LOAD_PA_RESP_EMPTY, false); LOAD_PORTS];
        let mut dc_retry_cnt = 0usize;
        for pair in self.pending_dcache_retry_resp.drain() {
            if dc_retry_cnt < LOAD_PORTS {
                dc_retry_resps[dc_retry_cnt] = pair;
                dc_retry_cnt += 1;
            }
        }
        for notice in self.pending_s1_miss_inject.drain() {
            let mut si = 0usize;
            while si < LOAD_PORTS {
                if !self.s1_miss_notice[si].valid {
                    self.s1_miss_notice[si] = notice;
                    break;
                }
                si += 1;
            }
        }
        for co_lane in self.pending_s4_commit_owner.drain() {
            if co_lane < LOAD_PORTS && self.s4_l[co_lane].valid {
                self.s4_l[co_lane].committed_owner = true;
                self.s4_l[co_lane].pass.committed_owner = true;
            }
        }

        // ---- DEV3-S9: Ordered Indexed Segment Load Sequencer & Chunk-Boundary vstart Restart ----
        for oc in self.pending_ord_claim.drain() {
            if oc.tid < NT {
                let vacuous_fof_suffix = oc.fof
                    && oc.fof_trunc_vl_new != u16::MAX
                    && oc.vstart >= oc.fof_trunc_vl_new;
                let vacuous_empty = oc.vl_eff == 0 || oc.vstart >= oc.vl_eff || vacuous_fof_suffix;
                self.vec_retry_ordered[oc.tid] = oc.retry_mode;
                self.state_ord_seq[oc.tid] = LoadOrdSeqState {
                    valid: !vacuous_empty,
                    retry_mode: oc.retry_mode,
                    fs_idx: oc.fs_idx,
                    rob_idx: oc.rob_idx,
                    chunk_idx: oc.chunk_idx,
                    nf: oc.nf,
                    cur_elem: oc.vstart,
                    cur_field: 0,
                    vl_eff: if oc.fof_trunc_vl_new < oc.vl_eff {
                        oc.fof_trunc_vl_new
                    } else {
                        oc.vl_eff
                    },
                    vstart: oc.vstart,
                    fof: oc.fof,
                    fof_trunc_vl_new: oc.fof_trunc_vl_new,
                    dev_phase: if vacuous_empty { DEV_PHASE_IDLE } else { DEV_PHASE_PREVAL },
                    chunk_dev_committed: false,
                    pa_pair: ORD_PA_PAIR_EMPTY,
                    issued_dev_reads: 0,
                    preval_faulted: false,
                    fault_elem: u16::MAX,
                    fault_field: 0,
                    fault_info: FAULT_NONE,
                    vacuous_suffix_settled: vacuous_empty,
                };
            }
        }

        for os in self.pending_ord_step.drain() {
            if os.tid < NT && self.state_ord_seq[os.tid].valid {
                let mut seq = self.state_ord_seq[os.tid];
                seq.cur_elem = os.elem;
                seq.cur_field = os.field;
                seq.pa_pair = os.pa_pair;
                if os.preval_fault {
                    // Pre-validation fault on any field (e.g. field 1) aborts before any device read is issued!
                    seq.preval_faulted = true;
                    seq.fault_elem = os.elem;
                    seq.fault_field = os.field;
                    seq.fault_info = os.fault_info;
                    seq.dev_phase = DEV_PHASE_IDLE;
                } else if os.is_device {
                    if seq.dev_phase == DEV_PHASE_PREVAL && os.all_fields_preval_ok {
                        // All fields validated -> enter ELEM_COMMITTED & set sticky chunk_dev_committed = 1!
                        seq.dev_phase = DEV_PHASE_ELEM_COMMITTED;
                        seq.chunk_dev_committed = true;
                        seq.issued_dev_reads =
                            seq.issued_dev_reads.wrapping_add((seq.nf as u16).wrapping_add(1));
                    }
                }
                self.state_ord_seq[os.tid] = seq;
            }
        }

        for ort in self.pending_ord_retire_trap.drain() {
            if ort.tid < NT {
                if ort.fof_trunc_vl_new != u16::MAX {
                    self.state_ord_seq[ort.tid].fof_trunc_vl_new = ort.fof_trunc_vl_new;
                    if ort.fof_trunc_vl_new < self.state_ord_seq[ort.tid].vl_eff {
                        self.state_ord_seq[ort.tid].vl_eff = ort.fof_trunc_vl_new;
                    }
                }
                if ort.is_final_field_retire || ort.is_repaired_sync_trap {
                    // Cleared SOLELY on accepted final-field retirement or repaired sync trap at vstart = e!
                    self.state_ord_seq[ort.tid].chunk_dev_committed = false;
                    self.state_ord_seq[ort.tid].dev_phase = DEV_PHASE_IDLE;
                    self.state_ord_seq[ort.tid].valid = false;
                    if ort.is_final_field_retire {
                        self.vec_retry_ordered[ort.tid] = false;
                    }
                } else if ort.is_interrupt_or_tlbi {
                    // Interrupt or TLBI after last response before retirement MUST preserve chunk_dev_committed = 1!
                }
            }
        }

        // Cancel any held s1_miss_notice killed by redirect (LSQ-90/95).
        let mut mn_i = 0usize;
        while mn_i < LOAD_PORTS {
            let mn = self.s1_miss_notice[mn_i];
            if mn.valid && self.is_killed(redir, mn.tid, mn.rob_idx) {
                self.s1_miss_notice[mn_i] = S1_MISS_NOTICE_EMPTY;
            }
            mn_i += 1;
        }

        // ---- DEV3-S7 s4: evaluate s4_l[lane] (row 1 ¬committed_owner kill, unified usable_data 5c/5d/5f/6,
        //                  WB bank hold, fused W3 disposition_return, W53 pass_kill_settled, W6b arbitration) ----
        let mut s4_w6b_reqs = [LOAD_W6B_ITEM_EMPTY; LOAD_PORTS];
        let mut s4_w6b_len = 0usize;
        let mut l4 = 0usize;
        while l4 < LOAD_PORTS {
            self.s4_out[l4] = LOAD_LANE_S4_OUT_EMPTY;
            let mut s4 = self.s4_l[l4];
            if s4.valid {
                // Incorporate any s4 PSQ readout arriving this cycle.
                if fwd_s4_r[l4].valid {
                    if fwd_s4_r[l4].outcome == FWD_OUT_HIT {
                        s4.forward_hit = true;
                        s4.forward_data = fwd_s4_r[l4].data;
                        s4.winner_ps_idx = fwd_s4_r[l4].winner_ps_idx;
                    } else if fwd_s4_r[l4].outcome == FWD_OUT_PSQ_BANK {
                        s4.s4_fate = S4_FATE_REPLAY;
                        s4.replay_cause = C_PSQ_BANK;
                        s4.s4_is_revoke = true;
                    } else if fwd_s4_r[l4].outcome == FWD_OUT_INCOMPLETE && fwd_s4_r[l4].is_snap {
                        s4.s4_fate = S4_FATE_REPLAY;
                        s4.replay_cause = C_SMF_SNAP;
                        s4.replay_block_ref = fwd_s4_r[l4].block_ref;
                        s4.s4_is_revoke = true;
                    } else if fwd_s4_r[l4].outcome == FWD_OUT_INCOMPLETE || fwd_s4_r[l4].outcome == FWD_OUT_CBO_BLOCKED {
                        s4.s4_fate = S4_FATE_REPLAY;
                        s4.replay_cause = C_SMF;
                        s4.replay_block_ref = fwd_s4_r[l4].block_ref;
                        s4.s4_is_revoke = true;
                    } else if fwd_s4_r[l4].outcome == FWD_OUT_DATA_INVALID {
                        s4.s4_fate = S4_FATE_REPLAY;
                        s4.replay_cause = C_FF;
                        s4.replay_block_ref = fwd_s4_r[l4].block_ref;
                        s4.s4_is_revoke = true;
                    }
                }
                // Incorporate any D-Cache retry-capable response matching this s4 pass.
                let mut di = 0usize;
                while di < dc_retry_cnt {
                    let (dr, dr_retry) = dc_retry_resps[di];
                    if dr.valid && dr.cflow_hint == s4.pass.dcache_hint {
                        s4.dcache_resp_valid = true;
                        s4.dcache_resp_retry = dr_retry;
                        s4.dcache_resp_fault = dr.fault;
                        s4.dcache_resp_exok = dr.exok;
                        s4.dcache_resp_beat = dr.beat.data;
                        break;
                    }
                    di += 1;
                }

                let mut o4 = LoadLaneS4Out {
                    valid: true,
                    tid: s4.pass.uop.tid,
                    lrq_idx: s4.pass.lrq_entry_id,
                    lq_idx: s4.pass.uop.lq_idx,
                    lq_pos: s4.pass.uop.lq_pos,
                    rob_idx: s4.pass.uop.rob_idx,
                    isvec: s4.pass.uop.isvec,
                    rar_violation: s4.rar_violation,
                    committed_owner: s4.committed_owner,
                    ..LOAD_LANE_S4_OUT_EMPTY
                };

                // Row 1 structural kill exclusion (LSQ-98): kill iff redirect matches AND ¬committed_owner!
                let killed_s4 = !s4.committed_owner
                    && (s4.pass.paired_squashed || self.is_killed(redir, s4.pass.uop.tid, s4.pass.uop.rob_idx));
                if killed_s4 || s4.s4_fate == S4_FATE_DROP {
                    o4.s4_fate = S4_FATE_DROP;
                    o4.dropped = true;
                    o4.rar_disp_valid = s4.rar_revoke_id != RAR_ALLOC_NONE;
                    o4.rar_disp_id = s4.rar_revoke_id;
                    o4.rar_disp_revoke = true;
                    o4.raw_disp_valid = s4.raw_revoke_id != RAW_ALLOC_NONE;
                    o4.raw_disp_id = s4.raw_revoke_id;
                    o4.raw_disp_revoke = true;
                    o4.fire_pass_kill_settled = s4.pass.from_lrq || s4.pass.lrq_allocated;
                    self.s4_l[l4] = LOAD_S4_LATCH_EMPTY;
                    self.s4_out[l4] = o4;
                } else if s4.s4_fate == S4_FATE_FAULT {
                    o4.s4_fate = S4_FATE_FAULT;
                    o4.completed = true;
                    o4.fault = s4.pass.fault;
                    o4.rar_disp_valid = s4.rar_revoke_id != RAR_ALLOC_NONE;
                    o4.rar_disp_id = s4.rar_revoke_id;
                    o4.rar_disp_revoke = true;
                    o4.raw_disp_valid = s4.raw_revoke_id != RAW_ALLOC_NONE;
                    o4.raw_disp_id = s4.raw_revoke_id;
                    o4.raw_disp_revoke = true;
                    self.s4_l[l4] = LOAD_S4_LATCH_EMPTY;
                    self.s4_out[l4] = o4;
                } else if s4.s4_fate == S4_FATE_REPLAY {
                    o4.s4_fate = S4_FATE_REPLAY;
                    o4.is_replay = true;
                    o4.replay_cause = s4.replay_cause;
                    o4.replay_block_ref = s4.replay_block_ref;
                    o4.rar_disp_valid = s4.rar_revoke_id != RAR_ALLOC_NONE;
                    o4.rar_disp_id = s4.rar_revoke_id;
                    o4.rar_disp_revoke = true;
                    o4.raw_disp_valid = s4.raw_revoke_id != RAW_ALLOC_NONE;
                    o4.raw_disp_id = s4.raw_revoke_id;
                    o4.raw_disp_revoke = true;
                    if s4_w6b_len < LOAD_PORTS {
                        s4_w6b_reqs[s4_w6b_len] = LoadW6bItem {
                            valid: true,
                            from_s4: true,
                            lane: l4,
                            tid: s4.pass.uop.tid,
                            lrq_entry_id: s4.pass.lrq_entry_id,
                            lq_idx: s4.pass.uop.lq_idx,
                            lq_pos: s4.pass.uop.lq_pos,
                            cause: s4.replay_cause,
                            block_ref: s4.replay_block_ref,
                        };
                        s4_w6b_len += 1;
                    }
                    self.s4_l[l4] = LOAD_S4_LATCH_EMPTY;
                    self.s4_out[l4] = o4;
                } else {
                    // Unified usable_data across rows 5c / 5d / 5f / 6 (LSQ-86/92/96):
                    // `usable_data := forward_hit || (dcache_resp_valid && !dcache_resp_retry)`
                    let usable_data = s4.forward_hit || (s4.dcache_resp_valid && !s4.dcache_resp_retry);
                    o4.usable_data = usable_data;
                    if !usable_data && s4.dcache_resp_valid && s4.dcache_resp_retry {
                        // Row 5f: departure retry without forward_hit -> C_RAR reissue!
                        o4.s4_fate = S4_FATE_REPLAY;
                        o4.is_replay = true;
                        o4.replay_cause = C_RAR;
                        o4.replay_block_ref = s4.pass.uop.lq_idx;
                        o4.rar_disp_valid = s4.rar_revoke_id != RAR_ALLOC_NONE;
                        o4.rar_disp_id = s4.rar_revoke_id;
                        o4.rar_disp_revoke = true;
                        o4.raw_disp_valid = s4.raw_revoke_id != RAW_ALLOC_NONE;
                        o4.raw_disp_id = s4.raw_revoke_id;
                        o4.raw_disp_revoke = true;
                        if s4_w6b_len < LOAD_PORTS {
                            s4_w6b_reqs[s4_w6b_len] = LoadW6bItem {
                                valid: true,
                                from_s4: true,
                                lane: l4,
                                tid: s4.pass.uop.tid,
                                lrq_entry_id: s4.pass.lrq_entry_id,
                                lq_idx: s4.pass.uop.lq_idx,
                                lq_pos: s4.pass.uop.lq_pos,
                                cause: C_RAR,
                                block_ref: s4.pass.uop.lq_idx,
                            };
                            s4_w6b_len += 1;
                        }
                        self.s4_l[l4] = LOAD_S4_LATCH_EMPTY;
                        self.s4_out[l4] = o4;
                    } else if usable_data {
                        // Check WB bank credit hold (LSQ-98) before completing!
                        if !self.wb_bank_grant[l4] {
                            s4.wb_bank_hold = true;
                            o4.wb_bank_held = true;
                            o4.s4_fate = S4_FATE_PARK;
                            self.s4_l[l4] = s4;
                            self.s4_out[l4] = o4;
                        } else {
                            let bdata = if s4.forward_hit {
                                if s4.winner_cbo_zero { [0u8; VLENB] } else { s4.forward_data }
                            } else {
                                s4.dcache_resp_beat
                            };
                            let loff = (s4.pass.line_paddr & 0x3F) as usize;
                            o4.vec_beat_data = bdata;
                            o4.scalar_data = pure::extract_scalar_from_beat(
                                &bdata,
                                loff,
                                s4.pass.uop.size,
                                s4.pass.uop.is_signed,
                            );
                            // Row 5c (unfinished split frag0 with usable_data, even if dcache_resp_retry == true)
                            // vs Row 5d/6 (complete):
                            if s4.pass.split_pair && !s4.pass.uop.is_frag1 {
                                o4.s4_fate = S4_FATE_COMPLETE;
                                o4.completed = true;
                            } else {
                                o4.s4_fate = S4_FATE_COMPLETE;
                                o4.completed = true;
                            }
                            // Fused W3 commit disposition (revoke = false).
                            o4.rar_disp_valid = s4.rar_revoke_id != RAR_ALLOC_NONE;
                            o4.rar_disp_id = s4.rar_revoke_id;
                            o4.rar_disp_revoke = false;
                            o4.raw_disp_valid = s4.raw_revoke_id != RAW_ALLOC_NONE;
                            o4.raw_disp_id = s4.raw_revoke_id;
                            o4.raw_disp_revoke = false;
                            self.s4_l[l4] = LOAD_S4_LATCH_EMPTY;
                            self.s4_out[l4] = o4;
                        }
                    } else {
                        // Still waiting for s4 data / echo: hold s4_l.
                        self.s4_l[l4] = s4;
                    }
                }
            }
            l4 += 1;
        }

        // Arbitrate unified W6b `LRQ.enqueue` bundle: strict priority `s4` dispositions > `s1` miss notices (LSQ-90/95).
        let mut w6b = LOAD_W6B_BUNDLE_EMPTY;
        let mut wi = 0usize;
        while wi < s4_w6b_len && w6b.len < LOAD_PORTS {
            w6b.items[w6b.len] = s4_w6b_reqs[wi];
            w6b.len += 1;
            wi += 1;
        }
        let mut smi = 0usize;
        while smi < LOAD_PORTS {
            let mn = self.s1_miss_notice[smi];
            if mn.valid {
                if w6b.len < LOAD_PORTS {
                    w6b.items[w6b.len] = LoadW6bItem {
                        valid: true,
                        from_s4: false,
                        lane: smi,
                        tid: mn.tid,
                        lrq_entry_id: mn.lrq_entry_id,
                        lq_idx: mn.lq_idx,
                        lq_pos: mn.lq_pos,
                        cause: C_TM,
                        block_ref: 0,
                    };
                    w6b.len += 1;
                    self.s1_miss_notice[smi] = S1_MISS_NOTICE_EMPTY;
                } else {
                    // Held in s1_miss_notice[smi], pausing lane replacement until a W6b slot opens!
                    w6b.s1_held_mask |= 1u8.wrapping_shl(smi as u32);
                }
            }
            smi += 1;
        }
        self.w6b_out = w6b;

        // ---- s3: evaluate §3.4 decision table on s3_l[lane] ----
        let mut hold_s3 = [false; LOAD_PORTS];
        let mut was_parked_lane = [false; LOAD_PORTS];
        let mut lane = 0usize;
        while lane < LOAD_PORTS {
            self.s3_out[lane] = LOAD_LANE_S3_OUT_EMPTY;
            let p = self.s3_l[lane];
            let was_parked = self.s3_parked[lane];
            was_parked_lane[lane] = was_parked;
            if !p.valid {
                self.s3_parked[lane] = false;
            }
            if p.valid {
                let own_rar_id = if !was_parked && rar_r[lane].valid && rar_r[lane].alloc_id != RAR_ALLOC_NONE {
                    rar_r[lane].alloc_id
                } else {
                    p.rar_alloc_id
                };
                let own_raw_id = if !was_parked && raw_r[lane].valid && raw_r[lane].alloc_id != RAW_ALLOC_NONE {
                    raw_r[lane].alloc_id
                } else {
                    p.raw_alloc_id
                };
                // Any RAR/RAW response arriving while s3 is already parked belongs to the held s2_l
                // from the cycle s3 first parked -> revoke immediately to prevent slot leaks.
                // Park refresh requery responses (age >= 2)
                // belong to the parked pass, not held s2.
                let refresh_rar = was_parked && self.park_age[lane] >= 2;
                let spec_s2_rar_id = if was_parked
                    && !refresh_rar
                    && rar_r[lane].valid
                    && rar_r[lane].alloc_id != RAR_ALLOC_NONE
                {
                    rar_r[lane].alloc_id
                } else {
                    RAR_ALLOC_NONE
                };
                let spec_s2_raw_id = if was_parked && raw_r[lane].valid && raw_r[lane].alloc_id != RAW_ALLOC_NONE {
                    raw_r[lane].alloc_id
                } else {
                    RAW_ALLOC_NONE
                };

                let mut out = LoadLaneS3Out {
                    valid: true,
                    tid: p.uop.tid,
                    lrq_idx: p.lrq_entry_id,
                    lq_idx: p.uop.lq_idx,
                    lq_pos: p.uop.lq_pos,
                    rob_idx: p.uop.rob_idx,
                    uop_idx: p.uop.uop_idx,
                    sre_id: p.uop.sre_id,
                    pc: p.uop.pc,
                    isvec: p.uop.isvec,
                    dest_phys_reg: p.uop.dest_phys_reg,
                    cluster_id: p.cluster_id,
                    iq_local_id: p.iq_local_id,
                    mb_index: p.mb_index,
                    mb_valid: p.mb_valid,
                    from_lrq: p.from_lrq,
                    uop: p.uop,
                    resolved_addr: LrqResolvedAddr {
                        paddr_valid: p.tlb_done && !p.fault.fault_valid,
                        vaddr: p.vaddr,
                        line_paddr: p.line_paddr,
                        page_offset: (p.vaddr & 0x0FFF) as u16,
                        bank_map: p.bank_map,
                        vec_reg_byte_mask: p.vec_reg_byte_mask,
                        vec_reg_to_bank: p.vec_reg_to_bank,
                    },
                    memory_type: p.memory_type,
                    vec_dst_byte_mask: p.vec_reg_byte_mask,
                    rar_revoke_id: spec_s2_rar_id,
                    raw_revoke_id: spec_s2_raw_id,
                    sq_snap: p.uop.sq_snap,
                    size: p.uop.size,
                    is_signed: p.uop.is_signed,
                    is_lr: p.uop.is_lr,
                    is_amo_half: p.uop.is_amo_half,
                    strictly_ordered: p.uop.strictly_ordered,
                    force_virt: p.uop.force_virt,
                    is_frag1: p.uop.is_frag1,
                    vaddr: p.vaddr,
                    line_paddr: p.line_paddr,
                    bank_map: p.bank_map,
                    lrq_allocated: p.lrq_allocated,
                    paired_sent: p.paired_sent,
                    paired_demand: p.paired_demand,
                    paired_status_seen: p.paired_status_seen,
                    paired_hit: p.paired_hit,
                    paired_data_on_time: p.paired_data_on_time,
                    block_ref_is_strict: p.uop.block_ref_is_strict,
                    ..LOAD_LANE_S3_OUT_EMPTY
                };

                // Search the lane skid by key, oldest first;
                // a younger echo buffered ahead of this pass
                // reaching s3 does not hide the older one.
                let mut paired_buf = PAIRED_RESP_BUF_EMPTY;
                let mut paired_slot = PAIRED_ECHO_SKID_DEPTH;
                if p.paired_sent {
                    let mut ei = 0usize;
                    while ei < self.paired_resp_len[lane] {
                        let e = self.paired_resp_buf[lane][ei];
                        if e.valid && e.cflow_hint == p.lrq_entry_id {
                            paired_buf = e;
                            paired_slot = ei;
                            break;
                        }
                        ei += 1;
                    }
                }
                let matched_paired = paired_slot < PAIRED_ECHO_SKID_DEPTH;
                let mut consume_paired = false;
                // Row 1: Redirect kill filter (including a
                // same-edge squash latched at C1).
                if p.paired_squashed || self.is_killed(redir, p.uop.tid, p.uop.rob_idx) {
                    out.dropped = true;
                    if out.rar_revoke_id == RAR_ALLOC_NONE {
                        out.rar_revoke_id = own_rar_id;
                    }
                    if out.raw_revoke_id == RAW_ALLOC_NONE {
                        out.raw_revoke_id = own_raw_id;
                    }
                    if matched_paired {
                        consume_paired = true;
                    }
                    self.s3_parked[lane] = false;
                    self.s3_out[lane] = out;
                } else if p.fault.fault_valid {
                    // Row 2: Latched fault (for split pair, settle & clear record; drop duplicate sibling fault).
                    if out.rar_revoke_id == RAR_ALLOC_NONE {
                        out.rar_revoke_id = own_rar_id;
                    }
                    if out.raw_revoke_id == RAW_ALLOC_NONE {
                        out.raw_revoke_id = own_raw_id;
                    }
                    if matched_paired {
                        consume_paired = true;
                    }
                    if p.split_pair {
                        let mut si = 0usize;
                        let mut found = false;
                        while si < SPLIT_LOAD_CAP {
                            let sr = self.state_split[si];
                            if sr.valid && sr.tid == p.uop.tid && sr.lq_idx == p.uop.lq_idx {
                                self.state_split[si] = SPLIT_LOAD_REC_EMPTY;
                                found = true;
                                break;
                            }
                            si = si.wrapping_add(1);
                        }
                        if found {
                            out.completed = true;
                            out.fault = p.fault;
                        } else {
                            out.dropped = true;
                        }
                    } else {
                        out.completed = true;
                        out.fault = p.fault;
                    }
                    self.s3_parked[lane] = false;
                    self.s3_out[lane] = out;
                } else if p.fwd_query_owed && !p.fwd_resp_seen && !fwd_r[lane].valid {
                    // PSQ forward response still owed: park s3.
                    // Completing on the data echo first would
                    // bypass an older store the query has not
                    // yet ruled on (PSQ section 3.3 order).
                    // Park exactly like the row-5 dcache park so
                    // s2 RAR/RAW/FWD queries stay suppressed and
                    // their responses cannot be misattributed to
                    // this pass; own revoke ids latch into the
                    // held copy.
                    let mut p_hold = p;
                    p_hold.rar_alloc_id = own_rar_id;
                    p_hold.raw_alloc_id = own_raw_id;
                    self.s3_l[lane] = p_hold;
                    self.s3_parked[lane] = true;
                    out.parked = true;
                    hold_s3[lane] = true;
                    self.hold_park[lane] = p_hold;
                    self.s3_out[lane] = out;
                    self.s3_out[lane] = out;
                } else {
                    // Merge any replay causes from s1/s2 + RAR/RAW Nack + PSQ forward_resp (only on first s3 cycle!).
                    let mut rep_v = p.replay_valid;
                    let mut rep_c = p.replay_cause;
                    let mut rep_ref = p.replay_block_ref;

                    if !was_parked {
                        if rar_r[lane].valid && rar_r[lane].nacked {
                            let new_c = pure::pick_higher_cause(rep_v, rep_c, C_RAR);
                            if !rep_v || new_c != rep_c {
                                rep_v = true;
                                rep_c = new_c;
                                rep_ref = p.uop.lq_idx;
                            }
                        }
                        if raw_r[lane].valid && raw_r[lane].nacked {
                            let new_c = pure::pick_higher_cause(rep_v, rep_c, C_RAW);
                            if !rep_v || new_c != rep_c {
                                rep_v = true;
                                rep_c = new_c;
                                rep_ref = p.uop.sq_snap;
                            }
                        }
                    }
                    if fwd_r[lane].valid
                        && (!was_parked || fwd_resp_new_for_s3[lane])
                        && !p.uop.is_lr
                        && !p.uop.is_amo_half
                    {
                        if fwd_r[lane].outcome == FWD_OUT_DATA_INVALID {
                            let new_c = pure::pick_higher_cause(rep_v, rep_c, C_FF);
                            if !rep_v || new_c != rep_c {
                                rep_v = true;
                                rep_c = new_c;
                                rep_ref = fwd_r[lane].block_ref;
                            }
                        } else if fwd_r[lane].outcome == FWD_OUT_PSQ_BANK {
                            let new_c = pure::pick_higher_cause(rep_v, rep_c, C_PSQ_BANK);
                            if !rep_v || new_c != rep_c {
                                rep_v = true;
                                rep_c = new_c;
                                rep_ref = 0;
                            }
                        } else if fwd_r[lane].outcome == FWD_OUT_INCOMPLETE
                            || fwd_r[lane].outcome == FWD_OUT_CBO_BLOCKED
                        {
                            let cand_c = if fwd_r[lane].is_snap { C_SMF_SNAP } else { C_SMF };
                            let new_c = pure::pick_higher_cause(rep_v, rep_c, cand_c);
                            if !rep_v || new_c != rep_c {
                                rep_v = true;
                                rep_c = new_c;
                                rep_ref = fwd_r[lane].block_ref;
                            }
                        }
                    }

                    if rep_v {
                        // Row 3: Replay. A buffered echo for this
                        // key is consumed here so the reissue pass
                        // (same key) cannot reuse stale data; an
                        // echo still in flight is Parent-accounted
                        // and not delivered after this fate.
                        out.is_replay = true;
                        out.replay_cause = rep_c;
                        out.replay_block_ref = rep_ref;
                        if matched_paired {
                            consume_paired = true;
                        }
                        if out.rar_revoke_id == RAR_ALLOC_NONE {
                            out.rar_revoke_id = own_rar_id;
                        }
                        if out.raw_revoke_id == RAW_ALLOC_NONE {
                            out.raw_revoke_id = own_raw_id;
                        }
                        self.s3_parked[lane] = false;
                        self.s3_out[lane] = out;
                    } else {
                        // Row 4: Orthogonal RAR violation check (first s3 cycle only).
                        if (!was_parked || refresh_rar)
                            && rar_r[lane].valid
                            && rar_r[lane].violation
                        {
                            out.rar_violation = true;
                        }

                        // Look for matching D-Cache response by per-pass cflow_hint.
                        let exp_hint = p.dcache_hint;
                        let mut matched_dc = LOAD_PA_RESP_EMPTY;
                        let mut d_i = 0;
                        while d_i < dc_cnt {
                            if dc_resps[d_i].valid && dc_resps[d_i].cflow_hint == exp_hint {
                                matched_dc = dc_resps[d_i];
                                break;
                            }
                            d_i += 1;
                        }

                        let fwd_hit = (!was_parked || fwd_resp_new_for_s3[lane])
                            && fwd_r[lane].valid
                            && fwd_r[lane].outcome == FWD_OUT_HIT
                            && !p.uop.is_lr
                            && !p.uop.is_amo_half;

                        if matched_paired && paired_buf.retry && !fwd_hit {
                            // Row 5f departure retry without forward_hit -> C_RAR reissue (LSQ-86/92/96).
                            out.is_replay = true;
                            out.replay_cause = C_RAR;
                            out.replay_block_ref = p.uop.lq_idx;
                            if out.rar_revoke_id == RAR_ALLOC_NONE {
                                out.rar_revoke_id = own_rar_id;
                            }
                            if out.raw_revoke_id == RAW_ALLOC_NONE {
                                out.raw_revoke_id = own_raw_id;
                            }
                            consume_paired = true;
                            self.s3_parked[lane] = false;
                            self.s3_out[lane] = out;
                        } else if matched_paired && paired_buf.fault != 0 && !fwd_hit {
                            out.completed = true;
                            out.fault = FaultInfo {
                                fault_valid: true,
                                fault_code: paired_buf.fault as u64,
                                fault_addr: p.vaddr,
                                fault_addr2: 0,
                                fault_inst: 0,
                            };
                            if out.rar_revoke_id == RAR_ALLOC_NONE {
                                out.rar_revoke_id = own_rar_id;
                            }
                            if out.raw_revoke_id == RAW_ALLOC_NONE {
                                out.raw_revoke_id = own_raw_id;
                            }
                            consume_paired = true;
                            self.s3_parked[lane] = false;
                            self.s3_out[lane] = out;
                        } else if fwd_hit || matched_dc.valid || matched_paired {
                            // Row 6: Complete! A PSQ forward hit
                            // wins over the paired echo; the echo
                            // is consumed here if buffered, else
                            // Parent accounts it on landing without
                            // a second completion.
                            out.completed = true;
                            // No RAW/RAR revoke on completion: entries live until visibility-frontier release (post-completion STA detection).
                            if matched_paired {
                                consume_paired = true;
                            }
                            let beat_data = if fwd_hit {
                                fwd_r[lane].data
                            } else if matched_paired {
                                paired_buf.beat_data
                            } else {
                                matched_dc.beat.data
                            };
                            let line_off = (p.line_paddr & 0x3F) as usize;
                            let is_cacheable = types::pure::is_cacheable(p.memory_type);
                            let is_nc_lr = p.uop.is_lr && !is_cacheable;
                            let is_side_effect = (p.memory_type & 0b110) != 0;

                            if matched_dc.valid
                                && matched_dc.fault != 0
                                && (is_side_effect || is_nc_lr)
                            {
                                // Commit-gated faulted response: complete with 0 + async fault `device_load`.
                                out.scalar_data = 0;
                                out.fire_async_fault = true;
                                out.async_fault_type = ASYNC_FAULT_DEVICE_LOAD;
                                out.async_fault_addr = p.line_paddr;
                                out.async_fault_priv = p.commit_priv;
                            } else if matched_paired && !fwd_hit {
                                // Scalar paired form carries the
                                // extracted bytes in `data`.
                                let n = if p.uop.size > 8 {
                                    8usize
                                } else {
                                    p.uop.size as usize
                                };
                                let mut val = paired_buf.data;
                                if p.uop.is_signed && n > 0 && n < 8 {
                                    let sign_bit = 1u64.wrapping_shl((n * 8 - 1) as u32);
                                    if (val & sign_bit) != 0 {
                                        val |= !(1u64.wrapping_shl((n * 8) as u32).wrapping_sub(1));
                                    }
                                }
                                out.scalar_data = val;
                                out.vec_beat_data = beat_data;
                            } else {
                                if p.split_pair {
                                    let half_val = pure::extract_scalar_from_beat(
                                        &beat_data,
                                        line_off,
                                        p.uop.size,
                                        false,
                                    );
                                    let mut si = 0usize;
                                    let mut rec_idx = SPLIT_LOAD_CAP;
                                    while si < SPLIT_LOAD_CAP {
                                        let sr = self.state_split[si];
                                        if sr.valid && sr.tid == p.uop.tid && sr.lq_idx == p.uop.lq_idx {
                                            rec_idx = si;
                                            break;
                                        }
                                        si = si.wrapping_add(1);
                                    }
                                    if rec_idx == SPLIT_LOAD_CAP {
                                        // Sibling already settled via fault -> drop quietly (§3.6 #5).
                                        out.completed = false;
                                        out.dropped = true;
                                    } else {
                                        if p.uop.is_frag1 {
                                            self.state_split[rec_idx].hi_val = half_val;
                                            self.state_split[rec_idx].hi_done = true;
                                        } else {
                                            self.state_split[rec_idx].lo_val = half_val;
                                            self.state_split[rec_idx].lo_done = true;
                                        }
                                        let sr = self.state_split[rec_idx];
                                        if sr.lo_done && sr.hi_done {
                                            let mut merged = sr.lo_val
                                                | sr.hi_val.wrapping_shl((sr.lo_bytes as u32) * 8);
                                            if sr.is_signed && sr.orig_size > 0 && sr.orig_size < 8 {
                                                let sign_bit =
                                                    1u64.wrapping_shl((sr.orig_size as u32) * 8 - 1);
                                                if (merged & sign_bit) != 0 {
                                                    let ext = !(1u64
                                                        .wrapping_shl((sr.orig_size as u32) * 8)
                                                        .wrapping_sub(1));
                                                    merged |= ext;
                                                }
                                            }
                                            out.scalar_data = merged;
                                            out.completed = true;
                                            self.state_split[rec_idx] = SPLIT_LOAD_REC_EMPTY;
                                        } else {
                                            out.completed = false;
                                        }
                                    }
                                } else {
                                    out.scalar_data = pure::extract_scalar_from_beat(
                                        &beat_data,
                                        line_off,
                                        p.uop.size,
                                        p.uop.is_signed,
                                    );
                                }
                                if p.uop.isvec {
                                    let mut vec_data = [0u8; VLENB];
                                    let mut rb = 0usize;
                                    while rb < VLENB {
                                        if (p.vec_reg_byte_mask.wrapping_shr(rb as u32) & 1) != 0 {
                                            let bk = (p.vec_reg_to_bank[rb] as usize) & (VLENB - 1);
                                            vec_data[rb] = beat_data[bk];
                                        }
                                        rb = rb.wrapping_add(1);
                                    }
                                    out.vec_beat_data = vec_data;
                                } else {
                                    out.vec_beat_data = beat_data;
                                }
                                if p.uop.is_lr && is_cacheable {
                                    out.fire_set_reservation = true;
                                    out.rsv_paddr = p.line_paddr;
                                    out.rsv_size = p.uop.size;
                                } else if is_nc_lr && matched_dc.valid {
                                    // exok=1: excl_in_flight
                                    // stays until NC SC Comp /
                                    // orphan clear (Parent W41);
                                    // only exok=0 clears here.
                                    if !matched_dc.exok {
                                        self.excl_in_flight[p.uop.tid] = false;
                                        out.fire_async_fault = true;
                                        out.async_fault_type = ASYNC_FAULT_NC_LR_UNSUPPORTED;
                                        out.async_fault_addr = p.line_paddr;
                                        out.async_fault_priv = p.commit_priv;
                                    }
                                }
                                if p.uop.is_amo_half {
                                    out.fire_amo_old_value = true;
                                    out.amo_size = p.uop.size;
                                }
                            }
                            if p.uop.is_amo_half && p.uop.size == 4 {
                                // AMO.W rd sign-extension
                                // (SS-2), independent of the
                                // decode is_signed mark.
                                out.scalar_data = (out.scalar_data as u32) as i32 as i64 as u64;
                            }
                            self.s3_parked[lane] = false;
                            self.s3_out[lane] = out;
                        } else if p.paired_demand
                            || p.dcache_sent
                            || (types::pure::is_cacheable(p.memory_type) && !p.paired_sent)
                        {
                            // Row 5 / accepted-request hold: park
                            // s3 until the paired echo (paired
                            // demand) or LoadDCacheResp lands.
                            let mut p_hold = p;
                            p_hold.rar_alloc_id = own_rar_id;
                            p_hold.raw_alloc_id = own_raw_id;
                            self.s3_l[lane] = p_hold;
                            self.s3_parked[lane] = true;
                            out.parked = true;
                            hold_s3[lane] = true;
                            self.hold_park[lane] = p_hold;
                            self.s3_out[lane] = out;
                        } else {
                            // Plain NC non-accept, or paired pass
                            // with no demand and no PA sent (NC /
                            // missed continuation at s3) -> C_DM
                            // replay for an independent read.
                            out.is_replay = true;
                            out.replay_cause = C_DM;
                            if out.rar_revoke_id == RAR_ALLOC_NONE {
                                out.rar_revoke_id = own_rar_id;
                            }
                            if out.raw_revoke_id == RAW_ALLOC_NONE {
                                out.raw_revoke_id = own_raw_id;
                            }
                            self.s3_parked[lane] = false;
                            self.s3_out[lane] = out;
                        }
                    }
                }
                if consume_paired {
                    // Clear only the consumed slot, keeping
                    // younger echoes queued behind it.
                    let mut ci = paired_slot;
                    while ci + 1 < self.paired_resp_len[lane] {
                        self.paired_resp_buf[lane][ci] = self.paired_resp_buf[lane][ci + 1];
                        ci += 1;
                    }
                    self.paired_resp_len[lane] -= 1;
                    let tail = self.paired_resp_len[lane];
                    self.paired_resp_buf[lane][tail] = PAIRED_RESP_BUF_EMPTY;
                }
            }
            // Advance s3 -> s4_l latch for 5-stage C4/s4 alignment (when s4_l[lane] is not held).
            if p.valid && !self.s3_parked[lane] && !self.s4_l[lane].valid {
                let so = self.s3_out[lane];
                let fate = if so.dropped {
                    S4_FATE_DROP
                } else if so.is_replay {
                    S4_FATE_REPLAY
                } else if so.completed && so.fault.fault_valid {
                    S4_FATE_FAULT
                } else if so.completed {
                    S4_FATE_COMPLETE
                } else {
                    S4_FATE_NONE
                };
                let is_fwd = fwd_r[lane].valid && fwd_r[lane].outcome == FWD_OUT_HIT;
                let mut has_dc = false;
                let mut dc_beat = [0u8; VLENB];
                let mut dc_flt = 0u16;
                let mut dc_exok = false;
                let mut di2 = 0usize;
                while di2 < dc_cnt {
                    if dc_resps[di2].valid && dc_resps[di2].cflow_hint == p.dcache_hint {
                        has_dc = true;
                        dc_beat = dc_resps[di2].beat.data;
                        dc_flt = dc_resps[di2].fault;
                        dc_exok = dc_resps[di2].exok;
                        break;
                    }
                    di2 += 1;
                }
                let at_rob_head = p.uop.tid < NT
                    && self.gate_tick.rob_head_valid[p.uop.tid]
                    && self.gate_tick.rob_head[p.uop.tid] == p.uop.rob_idx;
                self.s4_l[lane] = LoadS4Latch {
                    valid: true,
                    pass: p,
                    winner_ps_idx: if is_fwd { fwd_r[lane].winner_ps_idx } else { PSQ_IDX_NONE },
                    winner_cbo_zero: false,
                    forward_hit: is_fwd,
                    forward_data: if is_fwd { fwd_r[lane].data } else { [0; VLENB] },
                    data_on_time: p.paired_data_on_time || is_fwd || has_dc,
                    s4_fate: fate,
                    s4_is_revoke: so.is_replay || so.dropped || so.fault.fault_valid,
                    committed_owner: p.committed_owner || (p.committed && at_rob_head),
                    wb_bank_hold: false,
                    rar_revoke_id: if so.rar_revoke_id != RAR_ALLOC_NONE { so.rar_revoke_id } else { p.rar_alloc_id },
                    raw_revoke_id: if so.raw_revoke_id != RAW_ALLOC_NONE { so.raw_revoke_id } else { p.raw_alloc_id },
                    replay_cause: so.replay_cause,
                    replay_block_ref: so.replay_block_ref,
                    block_ref_is_strict: so.block_ref_is_strict,
                    rar_violation: so.rar_violation,
                    dcache_resp_valid: has_dc,
                    dcache_resp_retry: false,
                    dcache_resp_fault: dc_flt,
                    dcache_resp_exok: dc_exok,
                    dcache_resp_data: so.scalar_data,
                    dcache_resp_beat: dc_beat,
                };
            }
            if self.s3_parked[lane] {
                self.park_age[lane] = self.park_age[lane].saturating_add(1);
            } else {
                self.park_age[lane] = 0;
            }
            lane += 1;
        }

        // Export MergeBuffer s4-write scheduling hints (`s3_vec_hit_count`, `pl2_vec_resp_pending`, `s4_write_throttle_c1`).
        let mut vec_hits = 0u8;
        let mut vl = 0usize;
        while vl < LOAD_PORTS {
            let so = self.s3_out[vl];
            if so.valid && so.isvec && so.completed && !so.fault.fault_valid {
                vec_hits = vec_hits.wrapping_add(1);
            }
            vl += 1;
        }
        self.mb_sched_hints = LoadMbSchedHints {
            s3_vec_hit_count: vec_hits,
            pl2_vec_resp_pending: self.pl2_vec_resp_pending,
            s4_write_throttle_c1: self.s4_write_throttle_c1,
        };

        // ---- Advance s2 -> s3 and emit PA requests from s2 ----
        let mut hold_s2 = [false; LOAD_PORTS];
        let mut l2 = 0usize;
        while l2 < LOAD_PORTS {
            self.pa_req_out[l2] = LOAD_PA_REQ_EMPTY;
            if hold_s3[l2] {
                hold_s2[l2] = self.s2_l[l2].valid;
                // Park refresh PA retry (section 3.5): an
                // unaccepted cacheable PA read re-presents
                // each parked cycle until Parent accepts it.
                let pp = self.s3_l[l2];
                if pp.valid
                    && !pp.fault.fault_valid
                    && !pp.replay_valid
                    && !pp.paired_demand
                    && !pp.pa_accepted
                    && types::pure::is_cacheable(pp.memory_type)
                {
                    self.pa_req_out[l2] = LoadPaReq {
                        valid: true,
                        lane: l2,
                        paddr: pp.line_paddr,
                        size: pp.uop.size,
                        bank_map: pp.bank_map,
                        idx: pp.uop.lq_idx as usize,
                        is_frag1: pp.uop.is_frag1,
                        memory_type: pp.memory_type,
                        cflow_hint: pp.dcache_hint,
                        excl: false,
                        tid: pp.uop.tid,
                        order: 0,
                        lrq_allocated: pp.lrq_allocated,
                    };
                }
            } else if was_parked_lane[l2] {
                // s2 RAR/RAW/FWD queries were suppressed while s3 was parked; hold s2 one cycle so it queries cleanly next cycle.
                hold_s2[l2] = self.s2_l[l2].valid;
                self.s3_l[l2] = LOAD_PASS_LATCH_EMPTY;
            } else {
                let mut p = self.s2_l[l2];
                if p.valid {
                    // DEV3-S7 s2 fence gates (before C1/PA issue, LSQ-81/86/89/94):
                    if !p.fault.fault_valid && !p.replay_valid && p.uop.tid < NT {
                        let osf = self.state_ord_store_fence[p.uop.tid];
                        if osf.valid && types::pure::is_after(p.uop.sq_snap, osf.base_vsq_id, self.gate_tick.vsq_id_w) {
                            let mask = 1u32.wrapping_shl(self.gate_tick.vsq_id_w).wrapping_sub(1);
                            p.replay_valid = true;
                            p.replay_cause = C_ST;
                            p.replay_block_ref = osf.last_vsq_id.wrapping_add(1) & mask;
                        } else {
                            let fh = self.state_fence_hold[p.uop.tid];
                            if fh.valid
                                && fh.need_ld
                                && types::pure::is_not_before(p.uop.lq_idx, fh.lq_snap, self.gate_tick.lq_id_w)
                            {
                                p.replay_valid = true;
                                p.replay_cause = C_ST_FENCE;
                                p.replay_block_ref = p.uop.sq_snap;
                            }
                        }
                    }
                    // DEV3-S7 C1 discard on s2 forwarding overflow: discard speculative C4 echo
                    // and reissue via independent PA read once echo lands (LSQ-44/75).
                    if s2_ovf[l2] && p.paired_demand {
                        p.discard_spec_c4_echo = true;
                        p.fwd_overflow_pending = true;
                        p.paired_demand = false;
                    }
                    let is_nc_lr = p.uop.is_lr && !types::pure::is_cacheable(p.memory_type);
                    let is_side_effect = (p.memory_type & 0b110) != 0;
                    // Strictly-ordered waits park in the LRQ as
                    // C_SO (s1 gate verdict); only the
                    // side-effect / NC-LR commit gate holds s2.
                    let needs_head = is_side_effect || is_nc_lr;
                    let at_head = self.non_spec_head_valid[p.uop.tid]
                        && self.non_spec_head_rob[p.uop.tid] == p.uop.rob_idx;
                    let gate_blocked = !p.paired_demand
                        && !p.paired_squashed
                        && !p.fault.fault_valid
                        && !p.replay_valid
                        && ((needs_head && !at_head)
                            || (is_nc_lr && self.excl_in_flight[p.uop.tid]));
                    if gate_blocked {
                        hold_s2[l2] = true;
                        self.s3_l[l2] = LOAD_PASS_LATCH_EMPTY;
                    } else {
                        if p.paired_demand || p.paired_squashed {
                            // Cacheable continuation already created
                            // the L1D demand, or a same-edge squash
                            // killed the pass; either way no
                            // independent PA read.
                            p.queried_s2 = true;
                        } else if !p.fault.fault_valid && !p.replay_valid {
                            let hint = if p.from_lrq {
                                assert!(
                                    p.lrq_entry_id < (1usize << 12),
                                    "LoadUnit: LRQ entry id aliases the reissue hint tag bit"
                                );
                                self.lrq_pass_gen = self.lrq_pass_gen.wrapping_add(1);
                                LRQ_HINT_BIT
                                    | ((self.lrq_pass_gen as usize) << 16)
                                    | (p.lrq_entry_id & 0x3FFF)
                            } else {
                                p.lrq_entry_id
                            };
                            p.dcache_hint = hint;
                            self.pa_req_out[l2] = LoadPaReq {
                                valid: true,
                                lane: l2,
                                paddr: p.line_paddr,
                                size: p.uop.size,
                                bank_map: p.bank_map,
                                idx: p.uop.lq_idx as usize,
                                is_frag1: p.uop.is_frag1,
                                memory_type: p.memory_type,
                                cflow_hint: hint,
                                excl: is_nc_lr,
                                tid: p.uop.tid,
                                order: 0,
                                lrq_allocated: p.lrq_allocated,
                            };
                            p.dcache_sent = true;
                            p.pa_accepted = false;
                            p.queried_s2 = true;
                            if is_nc_lr {
                                self.excl_in_flight[p.uop.tid] = true;
                            }
                        }
                        self.s3_l[l2] = p;
                    }
                } else {
                    self.s3_l[l2] = LOAD_PASS_LATCH_EMPTY;
                }
            }
            l2 += 1;
        }

        // ---- Advance s1 -> s2 (consume translate_result by tlb_hint == lrq_entry_id) ----
        let mut tlb_used = [false; 8];
        let mut hold_s1 = [false; LOAD_PORTS];
        let mut l1 = 0usize;
        while l1 < LOAD_PORTS {
            let mut p = self.s1_l[l1];
            if p.valid {
                if self.is_killed(redir, p.uop.tid, p.uop.rob_idx) {
                    if p.paired_sent {
                        // A paired pass owes Parent an s3 fate
                        // (status/echo/TLB accounting closes on
                        // it); silently clearing it here strands
                        // the paired txn. Latch the squash and
                        // let it flow to the s3 dropped fate.
                        p.paired_squashed = true;
                        p.paired_demand = false;
                    } else {
                        self.s1_l[l1] = LOAD_PASS_LATCH_EMPTY;
                        if !hold_s2[l1] {
                            self.s2_l[l1] = LOAD_PASS_LATCH_EMPTY;
                        }
                        l1 += 1;
                        continue;
                    }
                }
                if !p.tlb_done && !p.fault.fault_valid && !p.replay_valid {
                    let mut t_i = 0;
                    while t_i < tlb_cnt {
                        let tr = tlb_resps[t_i];
                        let exp_hint = if p.from_lrq {
                            LRQ_HINT_BIT | p.lrq_entry_id
                        } else {
                            p.lrq_entry_id
                        };
                        if !tlb_used[t_i] && !tr.is_sq && (tr.tlb_hint as usize) == exp_hint {
                            tlb_used[t_i] = true;
                            p.tlb_done = true;
                            if tr.fault.fault_valid {
                                p.fault = tr.fault;
                            } else {
                                p.line_paddr = tr.paddr;
                                p.memory_type = tr.memory_type;
                                p.l1_hit = tr.l1_hit;
                                // NC/MMIO AMO faults (Block §5.3, LoadUnit §3.9, CA-3: Store/AMO Access Fault = 7).
                                if p.uop.is_amo_half
                                    && !types::pure::is_cacheable(tr.memory_type)
                                {
                                    p.fault = FaultInfo {
                                        fault_valid: true,
                                        fault_code: 7, // Store/AMO access fault (CA-3)
                                        fault_addr: p.vaddr,
                                        fault_addr2: 0,
                                        fault_inst: 0,
                                    };
                                }
                            }
                            break;
                        }
                        t_i += 1;
                    }
                }
                if hold_s2[l1] {
                    self.s1_l[l1] = p;
                    hold_s1[l1] = true;
                } else if p.tlb_done || p.fault.fault_valid || p.replay_valid {
                    // s1 memory-type gate, then the per-uop
                    // ordering gate verdict (sections 3.2
                    // #6, 3.3 #1): a blocked verdict latches
                    // the LRQ replay park, never a stall.
                    let (defer, p2, rec_idx, rec_out, hold_lane, hi_out) =
                        self.apply_s1_type_gate(l1, p);
                    p = p2;
                    if rec_out.valid && rec_idx < SPLIT_LOAD_CAP {
                        self.state_split[rec_idx] = rec_out;
                    }
                    if hi_out.valid && hold_lane < LOAD_PORTS {
                        self.scalar_high_hold[hold_lane] = hi_out;
                    }
                    if defer {
                        self.s1_l[l1] = p;
                        hold_s1[l1] = true;
                        self.s2_l[l1] = LOAD_PASS_LATCH_EMPTY;
                    } else {
                        if !p.fault.fault_valid && !p.replay_valid && p.tlb_done {
                            let (blocked, cause, block_ref) = self.ordering_gate(
                                p.uop.tid,
                                p.uop.rob_idx,
                                p.uop.sq_snap,
                                p.uop.strictly_ordered,
                                p.aq_class,
                                p.uop.is_amo_half,
                                p.amo_std_done,
                                p.aq_ref_valid,
                                p.aq_ref_lq_idx,
                                p.ss_dep_valid,
                                p.ss_dep_sq_idx,
                                p.ss_dep_strict,
                                p.ss_dep_live,
                            );
                            if blocked {
                                p.replay_valid = true;
                                p.replay_cause = cause;
                                p.replay_block_ref = block_ref;
                            }
                        }
                        self.s2_l[l1] = p;
                    }
                } else {
                    // Hold in s1 waiting for the direct data TLB result.
                    // A miss answers after the walk; there is no miss arm.
                    self.s1_l[l1] = p;
                    hold_s1[l1] = true;
                    self.s2_l[l1] = LOAD_PASS_LATCH_EMPTY;
                }
            } else if !hold_s2[l1] {
                self.s2_l[l1] = LOAD_PASS_LATCH_EMPTY;
            }
            l1 += 1;
        }

        // ---- Advance s0 -> s1 (latch any TLB response arriving for a held s0 entry) ----
        let mut tlb_acked = [false; LOAD_PORTS];
        for lane in self.pending_tlb_ack.drain() {
            if lane < LOAD_PORTS {
                tlb_acked[lane] = true;
            }
        }
        let mut l0 = 0usize;
        while l0 < LOAD_PORTS {
            let mut p = self.s0_l[l0];
            if p.valid {
                if self.is_killed(redir, p.uop.tid, p.uop.rob_idx) {
                    if p.paired_sent {
                        // As at s1: latch and flow to the s3
                        // dropped fate Parent accounting awaits.
                        p.paired_squashed = true;
                        p.paired_demand = false;
                    } else {
                        self.s0_l[l0] = LOAD_PASS_LATCH_EMPTY;
                        if !hold_s1[l0] {
                            self.s1_l[l0] = LOAD_PASS_LATCH_EMPTY;
                        }
                        l0 += 1;
                        continue;
                    }
                }
                if (p.tlb_sent || tlb_acked[l0]) && !p.tlb_done && !p.fault.fault_valid && !p.replay_valid {
                    let mut t_i = 0;
                    while t_i < tlb_cnt {
                        let tr = tlb_resps[t_i];
                        let exp_hint = if p.from_lrq {
                            LRQ_HINT_BIT | p.lrq_entry_id
                        } else {
                            p.lrq_entry_id
                        };
                        if !tlb_used[t_i] && !tr.is_sq && (tr.tlb_hint as usize) == exp_hint {
                            tlb_used[t_i] = true;
                            p.tlb_done = true;
                            if tr.fault.fault_valid {
                                p.fault = tr.fault;
                            } else {
                                p.line_paddr = tr.paddr;
                                p.memory_type = tr.memory_type;
                                p.l1_hit = tr.l1_hit;
                                if p.uop.is_amo_half && !types::pure::is_cacheable(tr.memory_type) {
                                    p.fault = FaultInfo {
                                        fault_valid: true,
                                        fault_code: 7,
                                        fault_addr: p.vaddr,
                                        fault_addr2: 0,
                                        fault_inst: 0,
                                    };
                                }
                            }
                            break;
                        }
                        t_i += 1;
                    }
                }
                if !p.fault.fault_valid && !p.tlb_sent && !tlb_acked[l0] {
                    // The parent has not queued this lane request yet:
                    // hold in s0 and present it again next cycle.
                    self.s0_l[l0] = p;
                    l0 += 1;
                    continue;
                }
                if !p.fault.fault_valid {
                    p.tlb_sent = true;
                }
                if !hold_s1[l0] {
                    self.s1_l[l0] = p;
                    self.s0_l[l0] = LOAD_PASS_LATCH_EMPTY;
                } else {
                    self.s0_l[l0] = p;
                }
            } else if !hold_s1[l0] {
                self.s1_l[l0] = LOAD_PASS_LATCH_EMPTY;
            }
            l0 += 1;
        }
        if self.vec_active.valid
            && self.is_killed(redir, self.vec_active.tid, self.vec_active.rob_idx)
        {
            self.vec_active = VEC_EXEC_LOAD_EMPTY;
            self.vec_cursor = 0;
        }
        // DEV-S5c: squash kills the held skid valid too.
        if self.vec_skid.valid && self.is_killed(redir, self.vec_skid.tid, self.vec_skid.rob_idx) {
            self.vec_skid = VEC_EXEC_LOAD_EMPTY;
        }

        // ---- s0a: Vector coalesce intake (DEV-S5c skid) ----
        // An exec arriving behind a draining plan (including a
        // zero-participation exec, plan count 0) is held in the
        // lane skid, never overwriting the active plan; it is
        // consumed at the end of the commit in which the plan
        // drains or is killed. A killed arrival drops.
        if let Some(vreq) = self.pending_vec.try_consume() {
            if vreq.valid && !self.is_killed(redir, vreq.tid, vreq.rob_idx) {
                if self.vec_active.valid && self.vec_cursor < self.vec_plan.count {
                    self.vec_skid = vreq;
                } else {
                    self.vec_plan = pure::coalesce_vec_flows(
                        vreq.vec_mode,
                        vreq.base_vaddr,
                        vreq.stride,
                        vreq.idx_operand,
                        vreq.vma_mask,
                        vreq.sew,
                        vreq.eew,
                        vreq.idx_eew,
                        vreq.nf,
                        vreq.vl,
                        vreq.vstart,
                        vreq.field_idx,
                        vreq.chunk_idx,
                        vreq.ordered,
                    );
                    self.vec_active = vreq;
                    self.vec_cursor = 0;
                }
            }
        }

        // ---- s0/s0b: Source arbitration with ReissuePreemptBound (§1.0) ----
        for ri in self.pending_reissue.drain() {
            if ri.valid && ri.bank < LOAD_PORTS && !self.is_killed(redir, ri.tid, ri.uop.rob_idx) {
                self.reissue_hold[ri.bank] = ri;
            }
        }
        for sc in self.pending_scalar.drain() {
            if sc.valid && !self.is_killed(redir, sc.tid, sc.rob_idx) && self.scalar_ld_q_len < 16 {
                self.scalar_ld_q[self.scalar_ld_q_len] = sc;
                self.scalar_ld_q_len = self.scalar_ld_q_len.wrapping_add(1);
            }
        }

        let mut sc_used = 0usize;
        let mut inst = 0usize;
        while inst < LOAD_PORTS {
            if self.s0_l[inst].valid {
                inst += 1;
                continue;
            }
            let has_high = self.scalar_high_hold[inst].valid;
            let has_reissue = self.reissue_hold[inst].valid;
            let has_vec = inst == 0
                && self.vec_gate_ready
                && self.vec_active.valid
                && self.vec_cursor < self.vec_plan.count;
            let has_scalar = sc_used < self.scalar_ld_q_len;
            let has_fresh = has_vec || has_scalar;

            let fresh_promoted = has_fresh && self.s0_loss_streak[inst] >= REISSUE_PREEMPT_BOUND;

            if has_high {
                self.s0_l[inst] = self.scalar_high_hold[inst];
                self.scalar_high_hold[inst] = LOAD_PASS_LATCH_EMPTY;
            } else if has_reissue && !fresh_promoted {
                let ri = self.reissue_hold[inst];
                self.reissue_hold[inst] = LRQ_REISSUE_ITEM_EMPTY;
                let bp = types::pure::expand_bank_map_to_line_mask(&ri.resolved_addr.bank_map);
                let pa_ok = ri.resolved_addr.paddr_valid && !ri.walk_fault.fault_valid;
                // Split identity reconstructs from the live
                // split record (either half replays alone).
                let mut split_pair = ri.uop.is_frag1;
                let mut split_orig = 0u8;
                let mut split_lo = 0u8;
                let mut page_cross = false;
                let mut carry_out = false;
                {
                    let mut si = 0usize;
                    while si < SPLIT_LOAD_CAP {
                        let sr = self.state_split[si];
                        if sr.valid && sr.tid == ri.uop.tid && sr.lq_idx == ri.uop.lq_idx {
                            split_pair = true;
                            split_orig = sr.orig_size;
                            split_lo = sr.lo_bytes;
                            page_cross = sr.page_cross;
                            carry_out = sr.carry_out;
                            break;
                        }
                        si = si.wrapping_add(1);
                    }
                }
                self.s0_l[inst] = LoadPassLatch {
                    valid: true,
                    uop: ri.uop,
                    lrq_entry_id: ri.lrq_idx,
                    vaddr: ri.resolved_addr.vaddr,
                    line_paddr: ri.resolved_addr.line_paddr,
                    bank_map: ri.resolved_addr.bank_map,
                    byte_present: bp,
                    memory_type: ri.memory_type,
                    mb_index: ri.mb_index,
                    mb_valid: ri.mb_valid,
                    vec_reg_byte_mask: ri.resolved_addr.vec_reg_byte_mask,
                    vec_reg_to_bank: ri.resolved_addr.vec_reg_to_bank,
                    cluster_id: ri.cluster_id,
                    iq_local_id: ri.iq_local_id,
                    committed: ri.committed,
                    commit_priv: ri.commit_priv,
                    fault: ri.walk_fault,
                    lrq_allocated: true,
                    tlb_sent: pa_ok,
                    tlb_done: pa_ok,
                    from_lrq: true,
                    split_pair,
                    split_orig_size: split_orig,
                    split_lo_bytes: split_lo,
                    page_cross,
                    carry_out,
                    ss_dep_valid: ri.uop.ss_dep_valid,
                    ss_dep_sq_idx: ri.uop.ss_dep_sq_idx,
                    ss_dep_strict: ri.uop.block_ref_is_strict,
                    aq_class: ri.uop.aq_class,
                    aq_ref_valid: ri.uop.aq_ref_valid,
                    aq_ref_lq_idx: ri.uop.aq_ref_lq_idx,
                    amo_sq_phys_idx: ri.uop.amo_sq_phys_idx,
                    amo_std_done: ri.uop.amo_std_done,
                    ..LOAD_PASS_LATCH_EMPTY
                };
                if has_fresh && self.s0_loss_streak[inst] < REISSUE_PREEMPT_BOUND {
                    self.s0_loss_streak[inst] += 1;
                }
            } else if has_vec {
                let cf = self.vec_plan.cflows[self.vec_cursor];
                let v = self.vec_active;
                let bp = types::pure::expand_bank_map_to_line_mask(&cf.bank_map);
                let flt = if cf.misaligned {
                    FaultInfo {
                        fault_valid: true,
                        fault_code: 4, // Load address misaligned
                        fault_addr: cf.line_vaddr,
                        fault_addr2: 0,
                        fault_inst: 0,
                    }
                } else {
                    FAULT_NONE
                };
                self.s0_l[inst] = LoadPassLatch {
                    valid: true,
                    uop: LrqUopInfo {
                        tid: v.tid,
                        rob_idx: v.rob_idx,
                        uop_idx: v.uop_idx,
                        lq_idx: v.lq_idx,
                        lq_pos: v.lq_pos,
                        sq_snap: v.sq_snap,
                        sre_id: v.sre_id,
                        pc: v.pc,
                        size: v.eew / 8,
                        isvec: true,
                        strictly_ordered: v.strictly_ordered,
                        aq_class: v.aq_class,
                        aq_ref_valid: v.aq_ref_valid,
                        aq_ref_lq_idx: v.aq_ref_lq_idx,
                        ss_dep_valid: v.ss_dep_valid,
                        ss_dep_sq_idx: v.ss_dep_sq_idx,
                        block_ref_is_strict: v.ss_dep_strict,
                        ..LRQ_UOP_INFO_EMPTY
                    },
                    lrq_entry_id: ((v.mb_index as usize) << 4) | (self.vec_cursor & 0xF),
                    vaddr: cf.line_vaddr,
                    bank_map: cf.bank_map,
                    byte_present: bp,
                    mb_index: v.mb_index,
                    mb_valid: true,
                    vec_reg_byte_mask: cf.reg_byte_mask,
                    vec_reg_to_bank: cf.reg_to_bank,
                    cluster_id: v.cluster_id,
                    iq_local_id: v.iq_local_id,
                    fault: flt,
                    ss_dep_valid: v.ss_dep_valid,
                    ss_dep_sq_idx: v.ss_dep_sq_idx,
                    ss_dep_strict: v.ss_dep_strict,
                    ss_dep_live: v.ss_dep_live,
                    aq_class: v.aq_class,
                    aq_ref_valid: v.aq_ref_valid,
                    aq_ref_lq_idx: v.aq_ref_lq_idx,
                    ..LOAD_PASS_LATCH_EMPTY
                };
                self.vec_cursor += 1;
                if self.vec_cursor >= self.vec_plan.count {
                    self.vec_active.valid = false;
                }
                self.s0_loss_streak[inst] = 0;
            } else if has_scalar {
                let sc = self.scalar_ld_q[sc_used];
                sc_used += 1;
                let atomic_misaligned = (sc.is_lr || sc.is_amo_half)
                    && sc.size > 0
                    && (sc.vaddr % (sc.size as u64)) != 0;
                let crosses = !atomic_misaligned
                    && !sc.is_lr
                    && !sc.is_amo_half
                    && pure::scalar_crosses_line(sc.vaddr, sc.size);
                let (bm, lo_bytes) = pure::build_scalar_line_bank_map(sc.vaddr, sc.size);
                let bp = types::pure::expand_bank_map_to_line_mask(&bm);
                let flt = if atomic_misaligned {
                    FaultInfo {
                        fault_valid: true,
                        // CA-3 / sail.json misaligned.exceptions.{amo,lrsc}=AccessFault: 5 for LR, 7 for AMO.
                        fault_code: if sc.is_amo_half { 7 } else { 5 },
                        fault_addr: sc.vaddr,
                        fault_addr2: 0,
                        fault_inst: 0,
                    }
                } else {
                    FAULT_NONE
                };
                self.s0_l[inst] = LoadPassLatch {
                    valid: true,
                    uop: LrqUopInfo {
                        tid: sc.tid,
                        rob_idx: sc.rob_idx,
                        uop_idx: 0,
                        lq_idx: sc.lq_idx,
                        lq_pos: sc.lq_pos,
                        sq_snap: sc.sq_snap,
                        sre_id: sc.sre_id,
                        pc: sc.pc,
                        size: sc.size,
                        is_signed: sc.is_signed,
                        dest_phys_reg: sc.dest_phys_reg,
                        isvec: false,
                        is_lr: sc.is_lr,
                        is_amo_half: sc.is_amo_half,
                        strictly_ordered: sc.strictly_ordered,
                        force_virt: sc.force_virt,
                            load_execute: sc.load_execute,
                        is_frag1: false,
                        block_ref_is_strict: sc.ss_dep_strict,
                        aq_class: sc.aq_class,
                        aq_ref_valid: sc.aq_ref_valid,
                        aq_ref_lq_idx: sc.aq_ref_lq_idx,
                        ss_dep_valid: sc.ss_dep_valid,
                        ss_dep_sq_idx: sc.ss_dep_sq_idx,
                        amo_sq_phys_idx: sc.amo_sq_phys_idx,
                        amo_std_done: sc.amo_std_done,
                        ..LRQ_UOP_INFO_EMPTY
                    },
                    lrq_entry_id: sc.lq_idx as usize,
                    vaddr: sc.vaddr,
                    bank_map: bm,
                    byte_present: bp,
                    cluster_id: sc.cluster_id,
                    iq_local_id: sc.iq_local_id,
                    fault: flt,
                    // Split class undecided until the s1
                    // memory_type lands (section 3.2 #6).
                    split_candidate: crosses,
                    split_orig_size: sc.size,
                    split_lo_bytes: lo_bytes as u8,
                    ss_dep_valid: sc.ss_dep_valid,
                    ss_dep_sq_idx: sc.ss_dep_sq_idx,
                    ss_dep_strict: sc.ss_dep_strict,
                    ss_dep_live: sc.ss_dep_live,
                    aq_class: sc.aq_class,
                    aq_ref_valid: sc.aq_ref_valid,
                    aq_ref_lq_idx: sc.aq_ref_lq_idx,
                    amo_sq_phys_idx: sc.amo_sq_phys_idx,
                    amo_std_done: sc.amo_std_done,
                    ..LOAD_PASS_LATCH_EMPTY
                };
                self.s0_loss_streak[inst] = 0;
            } else {
                self.s0_loss_streak[inst] = 0;
            }
            inst += 1;
        }
        if sc_used > 0 {
            let rem = self.scalar_ld_q_len.saturating_sub(sc_used);
            let mut qi = 0usize;
            while qi < rem {
                self.scalar_ld_q[qi] = self.scalar_ld_q[qi.wrapping_add(sc_used)];
                qi = qi.wrapping_add(1);
            }
            while qi < self.scalar_ld_q_len {
                self.scalar_ld_q[qi] = SCALAR_EXEC_LOAD_EMPTY;
                qi = qi.wrapping_add(1);
            }
            self.scalar_ld_q_len = rem;
        }

        // DEV-S5c skid consumption: the held exec becomes the
        // active plan in the same commit the previous plan
        // drains (cursor reaches count in s0 arbitration above)
        // or is killed, so back-to-back plan starts are spaced
        // exactly the cflow count. A zero-participation skid
        // consumes vacuously (plan count 0, no cflow).
        if self.vec_skid.valid && !(self.vec_active.valid && self.vec_cursor < self.vec_plan.count)
        {
            let vreq = self.vec_skid;
            self.vec_skid = VEC_EXEC_LOAD_EMPTY;
            if !self.is_killed(redir, vreq.tid, vreq.rob_idx) {
                self.vec_plan = pure::coalesce_vec_flows(
                    vreq.vec_mode,
                    vreq.base_vaddr,
                    vreq.stride,
                    vreq.idx_operand,
                    vreq.vma_mask,
                    vreq.sew,
                    vreq.eew,
                    vreq.idx_eew,
                    vreq.nf,
                    vreq.vl,
                    vreq.vstart,
                    vreq.field_idx,
                    vreq.chunk_idx,
                    vreq.ordered,
                );
                self.vec_active = vreq;
                self.vec_cursor = 0;
            }
        }

        // Generation ordering gate (section 3.1a #3):
        // register the verdict for the active vector uop;
        // cflow generation emits next cycle only while
        // the registered ready bit is set.
        self.vec_gate_ready = if self.vec_active.valid && self.vec_cursor < self.vec_plan.count {
            let v = self.vec_active;
            let (blocked, _, _) = self.ordering_gate(
                v.tid,
                v.rob_idx,
                v.sq_snap,
                v.strictly_ordered,
                v.aq_class,
                false,
                true,
                v.aq_ref_valid,
                v.aq_ref_lq_idx,
                v.ss_dep_valid,
                v.ss_dep_sq_idx,
                v.ss_dep_strict,
                v.ss_dep_live,
            );
            !blocked
        } else {
            false
        };

        // Generation ordering gate (section 3.1a #3):
        // register the verdict for the active vector uop;
        // cflow generation emits next cycle only while
        // the registered ready bit is set.
        self.vec_gate_ready = if self.vec_active.valid && self.vec_cursor < self.vec_plan.count {
            let v = self.vec_active;
            let (blocked, _, _) = self.ordering_gate(
                v.tid,
                v.rob_idx,
                v.sq_snap,
                v.strictly_ordered,
                v.aq_class,
                false,
                true,
                v.aq_ref_valid,
                v.aq_ref_lq_idx,
                v.ss_dep_valid,
                v.ss_dep_sq_idx,
                v.ss_dep_strict,
                v.ss_dep_live,
            );
            !blocked
        } else {
            false
        };

        // ---- DEV3-S7: per-uop state_coalesce empty-vector W50a close coupled before age+RR generation_alloc ----
        // Cancel any state_coalesce entries killed by redirect.
        let mut ci = 0usize;
        while ci < COALESCE_POOL_SZ {
            let ce = self.state_coalesce[ci];
            if ce.valid && self.is_killed(redir, ce.tid, ce.rob_idx) {
                self.state_coalesce[ci] = COALESCE_POOL_ENTRY_EMPTY;
            }
            ci += 1;
        }
        // Record newly arrived empty-vector (plan.count == 0) uop into state_coalesce for W50a zero-count close!
        if self.vec_active.valid && self.vec_plan.count == 0 {
            let va = self.vec_active;
            let mut exists = false;
            let mut free_i = COALESCE_POOL_SZ;
            let mut k = 0usize;
            while k < COALESCE_POOL_SZ {
                if self.state_coalesce[k].valid
                    && self.state_coalesce[k].tid == va.tid
                    && self.state_coalesce[k].lq_pos == va.lq_pos
                {
                    exists = true;
                    break;
                }
                if !self.state_coalesce[k].valid && free_i == COALESCE_POOL_SZ {
                    free_i = k;
                }
                k += 1;
            }
            if !exists && free_i < COALESCE_POOL_SZ {
                self.state_coalesce[free_i] = CoalescePoolEntry {
                    valid: true,
                    tid: va.tid,
                    entry_id: va.mb_index,
                    lq_pos: va.lq_pos,
                    lq_idx: va.lq_idx,
                    rob_idx: va.rob_idx,
                    gen_done: true,
                    diverted_any: false,
                    settled_count: 0,
                    birth_count: 0,
                    uop_early_fired: false,
                    empty_vec_close_pending: true,
                };
            }
        }

        // Build coupled LoadGenAllocBundle (width LOAD_PORTS = 3):
        // Priority 1: empty-vector W50a zero-count closes (from state_coalesce).
        // Priority 2: age+RR `generation_alloc` births from active s0_l lanes (displaced births counted!).
        let mut gab = LOAD_GEN_ALLOC_BUNDLE_EMPTY;
        let mut ek = 0usize;
        while ek < COALESCE_POOL_SZ && gab.len < LOAD_PORTS {
            let ce = self.state_coalesce[ek];
            if ce.valid && ce.empty_vec_close_pending {
                gab.items[gab.len] = LoadGenAllocItem {
                    valid: true,
                    is_w50a_empty_close: true,
                    tid: ce.tid,
                    lq_pos: ce.lq_pos,
                    lq_idx: ce.lq_idx,
                    rob_idx: ce.rob_idx,
                    lane: 0,
                };
                gab.len += 1;
                self.state_coalesce[ek].empty_vec_close_pending = false;
                self.state_coalesce[ek].valid = false;
            }
            ek += 1;
        }
        // Gather fresh s0_l birth candidates and select by cross-thread RR + oldest lq_idx age.
        let mut birth_used = [false; LOAD_PORTS];
        let mut birth_total = 0usize;
        let mut bl = 0usize;
        while bl < LOAD_PORTS {
            if self.s0_l[bl].valid && !self.s0_l[bl].from_lrq && !self.s0_l[bl].lrq_allocated {
                birth_total += 1;
            }
            bl += 1;
        }
        let mut step = 0usize;
        while step < LOAD_PORTS && gab.len < LOAD_PORTS {
            let mut best_l = LOAD_PORTS;
            let mut best_tr = usize::MAX;
            let mut best_lq = 0u32;
            let mut l = 0usize;
            while l < LOAD_PORTS {
                let sp = self.s0_l[l];
                if sp.valid && !sp.from_lrq && !sp.lrq_allocated && !birth_used[l] {
                    let tr = (sp.uop.tid + NT - (self.state_generation_rr_last_served % NT)) % NT;
                    let better = if best_l >= LOAD_PORTS {
                        true
                    } else if tr != best_tr {
                        tr < best_tr
                    } else {
                        types::pure::is_before(sp.uop.lq_idx, best_lq, self.gate_tick.lq_id_w)
                    };
                    if better {
                        best_l = l;
                        best_tr = tr;
                        best_lq = sp.uop.lq_idx;
                    }
                }
                l += 1;
            }
            if best_l >= LOAD_PORTS {
                break;
            }
            birth_used[best_l] = true;
            let sp = self.s0_l[best_l];
            gab.items[gab.len] = LoadGenAllocItem {
                valid: true,
                is_w50a_empty_close: false,
                tid: sp.uop.tid,
                lq_pos: sp.uop.lq_pos,
                lq_idx: sp.uop.lq_idx,
                rob_idx: sp.uop.rob_idx,
                lane: best_l,
            };
            gab.len += 1;
            self.state_generation_rr_last_served = (sp.uop.tid + 1) % NT;
            step += 1;
        }
        let admitted_births = step;
        gab.displaced_births = birth_total.saturating_sub(admitted_births);
        self.gen_alloc_out = gab;

        let _ = (VLEN, LRQ_RESOLVED_ADDR_EMPTY);
    }
}
