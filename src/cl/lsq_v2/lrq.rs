//! LSQv2_LoadQueueReplay (LRQ) — per-cflow load physical structure + banked retry scheduler
//! (`docs/spec/block/LSQv2_LoadQueueReplay_SubBlock_Spec.md`).
//!
//! Global shared pool of `LRQ_SZ` entries (parity default 60, minimal 24) with non-prealloc
//! FreeList (`ALLOC_W = MAX_FLOW_NUM`), 15 cause codes (`C_FF`..`C_PSQ_BANK`), direct-decoded
//! `tlb_hint` (no stored `tlb_hint_id`), 1-bit `walk_fault` + per-thread `state_walk_fault_detail`,
//! `mb_link.fs_idx`, W53 `pass_kill_settled` kill-window hold, unified `eff_blocking`/`eff_head_gated`,
//! and 2-cycle banked preselection (`state_reissue_candidate[LOAD_PORTS]`, `state_breaker_candidate`).

use crate::cl::lsq_v2::config::{
    DTLB_PORTS, LOAD_PORTS, MAX_FLOW_NUM, RAR_BANKS, RAW_BANKS, VLENB,
};
use crate::cl::lsq_v2::lq_support::{self, EntryMask, FreeListState, ENTRY_MASK_EMPTY};
use crate::cl::lsq_v2::store_set::MdpWakeupReq;
use crate::cl::lsq_v2::types::{self, BankByteEntry, BANK_BYTE_EMPTY};
use crate::cl::types::{FaultInfo, FAULT_NONE, MEM_TYPE_CACHEABLE};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Next, Pending, PendingBatch};

// ---- Cause codes (15 values, 4 bits, LRQ §0) ----

pub const C_FF: u8 = 0;
pub const C_TM: u8 = 1;
pub const C_MA: u8 = 2;
pub const C_ST: u8 = 3;
pub const C_SMF: u8 = 4;
pub const C_SO: u8 = 5;
pub const C_RAR: u8 = 6;
pub const C_RAW: u8 = 7;
pub const C_KILLED: u8 = 8;
pub const C_DM: u8 = 9;
pub const C_DONE: u8 = 10;
pub const C_AQ: u8 = 11;
/// Snapshot-SMF folded into 4-bit cause (LSQ-69/87, wakes on `is_not_before(resp_frontier, block_ref)`).
pub const C_SMF_SNAP: u8 = 12;
/// Fence-wait folded into 4-bit cause (LSQ-81/86/87, wakes on `!fence_hold.valid || is_not_before(fence_hold.vsq_id, block_ref)`).
pub const C_ST_FENCE: u8 = 13;
/// Immediate fair PSQ bank-read structural retry (`blocking = false`, Class-2 breaker exempt, LSQ-95).
pub const C_PSQ_BANK: u8 = 14;

pub const LRQ_IDX_REFUSED: u32 = u32::MAX;
pub const LRQ_HINT_NONE: u32 = u32::MAX;
pub const LRQ_FS_IDX_NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqUopInfo {
    pub tid: usize,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub lq_idx: u32,
    pub lq_pos: u64,
    pub sq_snap: u32,
    pub sre_id: u32,
    /// Compatibility mirror for LoadUnit until DEV3-S7/S13 resolves PC from ROB; unread by LRQ.
    pub pc: u64,
    pub size: u8,
    pub is_signed: bool,
    pub dest_phys_reg: usize,
    pub isvec: bool,
    pub is_lr: bool,
    pub is_amo_half: bool,
    pub strictly_ordered: bool,
    pub force_virt: bool,
    pub load_execute: bool,
    pub is_frag1: bool,
    pub block_ref_is_strict: bool,
    pub aq_class: bool,
    pub aq_ref_valid: bool,
    pub aq_ref_lq_idx: u32,
    pub ss_dep_valid: bool,
    pub ss_dep_sq_idx: u32,
    pub amo_sq_phys_idx: u32,
    pub amo_std_done: bool,
}

pub const LRQ_UOP_INFO_EMPTY: LrqUopInfo = LrqUopInfo {
    tid: 0,
    rob_idx: 0,
    uop_idx: 0,
    lq_idx: 0,
    lq_pos: 0,
    sq_snap: 0,
    sre_id: 0,
    pc: 0,
    size: 0,
    is_signed: false,
    dest_phys_reg: 0,
    isvec: false,
    is_lr: false,
    is_amo_half: false,
    strictly_ordered: false,
    force_virt: false,
    load_execute: false,
    is_frag1: false,
    block_ref_is_strict: false,
    aq_class: false,
    aq_ref_valid: false,
    aq_ref_lq_idx: 0,
    ss_dep_valid: false,
    ss_dep_sq_idx: 0,
    amo_sq_phys_idx: 0,
    amo_std_done: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct LrqResolvedAddr {
    pub vaddr: u64,
    pub line_paddr: u64,
    pub paddr_valid: bool,
    pub bank_map: [BankByteEntry; VLENB],
    pub vec_reg_byte_mask: u16,
    pub vec_reg_to_bank: [u8; VLENB],
}

pub const LRQ_RESOLVED_ADDR_EMPTY: LrqResolvedAddr = LrqResolvedAddr {
    vaddr: 0,
    line_paddr: 0,
    paddr_valid: false,
    bank_map: [BANK_BYTE_EMPTY; VLENB],
    vec_reg_byte_mask: 0,
    vec_reg_to_bank: [0; VLENB],
};

impl Default for LrqResolvedAddr {
    fn default() -> Self {
        LRQ_RESOLVED_ADDR_EMPTY
    }
}

/// Per-thread detailed walk-fault record (oldest-wins by `lq_idx`, ties by `lrq_idx`, LRQ §2/§3.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqWalkFaultDetail {
    pub valid: bool,
    pub lrq_idx: usize,
    pub lq_idx: u32,
    pub fault_info: FaultInfo,
}

pub const LRQ_WALK_FAULT_DETAIL_EMPTY: LrqWalkFaultDetail = LrqWalkFaultDetail {
    valid: false,
    lrq_idx: 0,
    lq_idx: 0,
    fault_info: FAULT_NONE,
};

/// Identity-only banked preselection register (LRQ §2/§3.3, ~25 bits/bank).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqReissueCandidate {
    pub valid: bool,
    pub lrq_idx: usize,
    pub tid: usize,
    pub lq_idx: u32,
    pub rob_idx: u32,
}

pub const LRQ_REISSUE_CANDIDATE_EMPTY: LrqReissueCandidate = LrqReissueCandidate {
    valid: false,
    lrq_idx: 0,
    tid: 0,
    lq_idx: 0,
    rob_idx: 0,
};

/// Identity-only breaker preselection register (LRQ §2/§3.9, ~26 bits).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqBreakerCandidate {
    pub valid: bool,
    pub lrq_idx: usize,
    pub tid: usize,
    pub lq_idx: u32,
    pub rob_idx: u32,
    pub class: u8,
}

pub const LRQ_BREAKER_CANDIDATE_EMPTY: LrqBreakerCandidate = LrqBreakerCandidate {
    valid: false,
    lrq_idx: 0,
    tid: 0,
    lq_idx: 0,
    rob_idx: 0,
    class: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqEntry {
    pub allocated: bool,
    pub scheduled: bool,
    pub pass_in_flight: bool,
    pub committed: bool,
    pub commit_priv: u8,
    pub release_owed: bool,
    pub uop: LrqUopInfo,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub resolved_addr: LrqResolvedAddr,
    pub memory_type: u8,
    pub mb_index: u16,
    pub mb_valid: bool,
    /// MergeBuffer fault-record index carried on `mb_link` (LSQ-33, LRQ §2).
    pub mb_fs_idx: u32,
    pub cause: u8,
    pub blocking: bool,
    pub block_ref: u32,
    /// 1-bit walk-fault marker (detail lives in per-thread `state_walk_fault_detail[tid]`, LSQ-87).
    pub walk_fault: bool,
    pub echo_pending: bool,
    pub tlb_echo_pending: bool,
    /// Selection visibility guard: set on any step-(0)/(2) event flipping an entry toward candidacy.
    pub newly_ready_this_pass: bool,
}

pub const LRQ_ENTRY_EMPTY: LrqEntry = LrqEntry {
    allocated: false,
    scheduled: false,
    pass_in_flight: false,
    committed: false,
    commit_priv: 0,
    release_owed: false,
    uop: LRQ_UOP_INFO_EMPTY,
    cluster_id: 0,
    iq_local_id: 0,
    resolved_addr: LRQ_RESOLVED_ADDR_EMPTY,
    memory_type: MEM_TYPE_CACHEABLE,
    mb_index: 0,
    mb_valid: false,
    mb_fs_idx: LRQ_FS_IDX_NONE,
    cause: C_FF,
    blocking: false,
    block_ref: 0,
    walk_fault: false,
    echo_pending: false,
    tlb_echo_pending: false,
    newly_ready_this_pass: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqGenItem {
    pub valid: bool,
    pub tid: usize,
    pub uop: LrqUopInfo,
    pub cause: u8,
    pub block_ref: u32,
    pub resolved_addr: LrqResolvedAddr,
    pub memory_type: u8,
    pub already_replay: bool,
    pub mb_index: u16,
    pub mb_valid: bool,
    pub mb_fs_idx: u32,
    pub cluster_id: usize,
    pub iq_local_id: usize,
}

pub const LRQ_GEN_ITEM_EMPTY: LrqGenItem = LrqGenItem {
    valid: false,
    tid: 0,
    uop: LRQ_UOP_INFO_EMPTY,
    cause: C_FF,
    block_ref: 0,
    resolved_addr: LRQ_RESOLVED_ADDR_EMPTY,
    memory_type: MEM_TYPE_CACHEABLE,
    already_replay: false,
    mb_index: 0,
    mb_valid: false,
    mb_fs_idx: LRQ_FS_IDX_NONE,
    cluster_id: 0,
    iq_local_id: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqGenAllocReq {
    pub len: usize,
    pub items: [LrqGenItem; MAX_FLOW_NUM],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqGenAllocResp {
    pub accepted_len: usize,
    pub lrq_ids: [u32; MAX_FLOW_NUM],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqEnqueueItem {
    pub valid: bool,
    pub tid: usize,
    pub lrq_idx: usize,
    pub is_replay: bool,
    pub cause: u8,
    pub block_ref: u32,
    pub block_ref_is_strict: bool,
}

pub const LRQ_ENQUEUE_ITEM_EMPTY: LrqEnqueueItem = LrqEnqueueItem {
    valid: false,
    tid: 0,
    lrq_idx: 0,
    is_replay: false,
    cause: C_FF,
    block_ref: 0,
    block_ref_is_strict: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqEnqueueReq {
    pub len: usize,
    pub items: [LrqEnqueueItem; LOAD_PORTS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqWriteAddrItem {
    pub valid: bool,
    pub tid: usize,
    pub lrq_idx: usize,
    pub line_paddr: u64,
    pub memory_type: u8,
}

pub const LRQ_WRITE_ADDR_ITEM_EMPTY: LrqWriteAddrItem = LrqWriteAddrItem {
    valid: false,
    tid: 0,
    lrq_idx: 0,
    line_paddr: 0,
    memory_type: MEM_TYPE_CACHEABLE,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqWriteAddrReq {
    pub len: usize,
    pub items: [LrqWriteAddrItem; LOAD_PORTS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqEchoItem {
    pub tid: usize,
    pub lrq_idx: usize,
}

pub const LRQ_ECHO_ITEM_EMPTY: LrqEchoItem = LrqEchoItem { tid: 0, lrq_idx: 0 };

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct LrqEchoBatch<const CAP: usize> {
    pub len: usize,
    pub items: [LrqEchoItem; CAP],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqTlbWakeItem {
    pub valid: bool,
    pub tlb_hint: u32,
    pub walk_fault: FaultInfo,
}

pub const LRQ_TLB_WAKE_ITEM_EMPTY: LrqTlbWakeItem = LrqTlbWakeItem {
    valid: false,
    tlb_hint: LRQ_HINT_NONE,
    walk_fault: FAULT_NONE,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqTlbWakeReq {
    pub len: usize,
    pub items: [LrqTlbWakeItem; DTLB_PORTS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqSquashReq {
    pub tid: usize,
    pub lq_snap: u32,
    pub include_inst: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqReplayKillReq {
    pub tid: usize,
    pub lq_idx: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqCommitRetireReq {
    pub tid: usize,
    pub rob_idx: u32,
    pub commit_priv: u8,
}

/// Polled status frontiers fed into LRQ every cycle (LRQ §1.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct LrqStatusTick<const NT: usize = 1> {
    pub st_addr_ready: [u32; NT],
    pub drain: [u32; NT],
    pub visibility: [u32; NT],
    pub data_ready: [u32; NT],
    /// `resp_frontier` for `C_SMF_SNAP` wake (LSQ-69).
    pub resp_frontier: [u32; NT],
    pub rob_head: [u32; NT],
    pub ld_wb_ptr: [u32; NT],
    pub sq_empty: [bool; NT],
    /// Per-thread `state_fence_hold` for `C_ST_FENCE` wake (LSQ-81/86).
    pub fence_hold_valid: [bool; NT],
    pub fence_hold_vsq_id: [u32; NT],
    /// Per-thread `ELEM_COMMITTED` ordered-device grant (LSQ-78/82).
    pub ord_dev_grant_valid: [bool; NT],
    pub ord_dev_lrq_idx: [usize; NT],
    pub rar_full: bool,
    pub raw_full: bool,
    pub rar_bank_full: [bool; RAR_BANKS],
    pub raw_bank_full: [bool; RAW_BANKS],
    pub dcache_load_pa_rdy: [bool; LOAD_PORTS],
    /// Bitmask of LoadUnit s0 banks busy (s0 arbitration loss -> hold preselected candidate, LRQ §3.3).
    pub s0_busy_mask: u8,
    /// Optional mask of entries whose VSQ `block_ref` failed liveness gate (`!allocated || marked`).
    pub stale_block_ref_mask: EntryMask,
}

impl<const NT: usize> LrqStatusTick<NT> {
    pub const fn empty() -> Self {
        Self {
            st_addr_ready: [0; NT],
            drain: [0; NT],
            visibility: [0; NT],
            data_ready: [0; NT],
            resp_frontier: [0; NT],
            rob_head: [0; NT],
            ld_wb_ptr: [0; NT],
            sq_empty: [true; NT],
            fence_hold_valid: [false; NT],
            fence_hold_vsq_id: [0; NT],
            ord_dev_grant_valid: [false; NT],
            ord_dev_lrq_idx: [0; NT],
            rar_full: false,
            raw_full: false,
            rar_bank_full: [false; RAR_BANKS],
            raw_bank_full: [false; RAW_BANKS],
            dcache_load_pa_rdy: [true; LOAD_PORTS],
            s0_busy_mask: 0,
            stale_block_ref_mask: ENTRY_MASK_EMPTY,
        }
    }
}

/// Stale-target probe for the Parent status tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqStaleTarget {
    pub allocated: bool,
    pub tid: usize,
    pub cause: u8,
    pub block_ref: u32,
    pub block_ref_is_strict: bool,
}

/// Banked re-issue output to LoadUnit instance `bank` s0 (LRQ §1.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqReissueItem {
    pub valid: bool,
    pub bank: usize,
    pub tid: usize,
    pub lrq_idx: usize,
    pub uop: LrqUopInfo,
    pub resolved_addr: LrqResolvedAddr,
    pub memory_type: u8,
    pub mb_index: u16,
    pub mb_valid: bool,
    pub mb_fs_idx: u32,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub walk_fault: FaultInfo,
    pub committed: bool,
    pub commit_priv: u8,
    pub release_owed: bool,
}

pub const LRQ_REISSUE_ITEM_EMPTY: LrqReissueItem = LrqReissueItem {
    valid: false,
    bank: 0,
    tid: 0,
    lrq_idx: 0,
    uop: LRQ_UOP_INFO_EMPTY,
    resolved_addr: LRQ_RESOLVED_ADDR_EMPTY,
    memory_type: MEM_TYPE_CACHEABLE,
    mb_index: 0,
    mb_valid: false,
    mb_fs_idx: LRQ_FS_IDX_NONE,
    cluster_id: 0,
    iq_local_id: 0,
    walk_fault: FAULT_NONE,
    committed: false,
    commit_priv: 0,
    release_owed: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqReissueOut {
    pub items: [LrqReissueItem; LOAD_PORTS],
}

pub const LRQ_REISSUE_OUT_EMPTY: LrqReissueOut = LrqReissueOut {
    items: [LRQ_REISSUE_ITEM_EMPTY; LOAD_PORTS],
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqKillItem {
    pub tid: usize,
    pub lrq_idx: usize,
    pub lq_idx: u32,
    pub uop_idx: u8,
    pub isvec: bool,
    pub cluster_id: usize,
    pub iq_local_id: usize,
}

pub const LRQ_KILL_ITEM_EMPTY: LrqKillItem = LrqKillItem {
    tid: 0,
    lrq_idx: 0,
    lq_idx: 0,
    uop_idx: 0,
    isvec: false,
    cluster_id: 0,
    iq_local_id: 0,
};

/// Kill notification to LoadUnit (LRQ §1.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct LrqKillCflowReq<const CAP: usize = 32> {
    pub tid: usize,
    pub len: usize,
    pub kills: [LrqKillItem; CAP],
}

/// Breaker signal fired to parent W8 when LRQ is full and head-stalled (LRQ §3.9).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqBreakerOut {
    pub valid: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub sre_id: u32,
    pub lq_idx: u32,
}

pub const LRQ_BREAKER_OUT_EMPTY: LrqBreakerOut = LrqBreakerOut {
    valid: false,
    tid: 0,
    rob_idx: 0,
    sre_id: 0,
    lq_idx: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqFreeEdgeItem {
    pub tid: usize,
    pub lq_pos: u64,
}

pub const LRQ_FREE_EDGE_ITEM_EMPTY: LrqFreeEdgeItem = LrqFreeEdgeItem { tid: 0, lq_pos: 0 };

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct LrqFreeEdgeOut {
    pub len: usize,
    pub items: [LrqFreeEdgeItem; 128],
}

impl Default for LrqFreeEdgeOut {
    fn default() -> Self {
        LRQ_FREE_EDGE_OUT_EMPTY
    }
}

pub const LRQ_FREE_EDGE_OUT_EMPTY: LrqFreeEdgeOut = LrqFreeEdgeOut {
    len: 0,
    items: [LRQ_FREE_EDGE_ITEM_EMPTY; 128],
};

#[cl_component]
pub struct LoadQueueReplayCL<const LRQ_SZ: usize = 24, const NT: usize = 1> {
    #[state(default = [LRQ_ENTRY_EMPTY; LRQ_SZ])]
    pub entries: [LrqEntry; LRQ_SZ],
    #[state(default = FreeListState {
        list: [0; LRQ_SZ],
        head: 0,
        tail: 0,
        count: 0,
        reg_count: 0,
        free_mask: ENTRY_MASK_EMPTY,
        allocated: ENTRY_MASK_EMPTY,
        boot: true,
    })]
    pub free_list: FreeListState<LRQ_SZ>,

    // Per-thread walk-fault detail record (oldest-wins, LSQ-87, LRQ §2).
    #[state(default = [LRQ_WALK_FAULT_DETAIL_EMPTY; NT])]
    pub state_walk_fault_detail: [LrqWalkFaultDetail; NT],

    // Banked preselection registers + breaker preselection register (LSQ-39, LRQ §2/§3.3/§3.9).
    #[state(default = [LRQ_REISSUE_CANDIDATE_EMPTY; LOAD_PORTS])]
    pub state_reissue_candidate: [LrqReissueCandidate; LOAD_PORTS],
    #[state(default = LRQ_BREAKER_CANDIDATE_EMPTY)]
    pub state_breaker_candidate: LrqBreakerCandidate,

    // Per-bank cross-thread RR state & breaker state (LRQ §2).
    #[state(default = [0; LOAD_PORTS])]
    pub rr_last_served: [usize; LOAD_PORTS],
    #[state(default = 0)]
    pub breaker_last_victim: usize,
    #[state(default = false)]
    pub breaker_pending_valid: bool,
    #[state(default = 0)]
    pub breaker_pending_tid: usize,
    #[state(default = 0)]
    pub breaker_pending_rob_idx: u32,
    #[state(default = 0)]
    pub breaker_pending_lq_idx: u32,

    /// Enables strict W53 `pass_kill_settled` kill-window hold (LSQ-45; default false until DEV3-S7).
    #[state(default = false)]
    pub kill_settlement_enable: bool,

    // Cached status frontiers from last status tick.
    #[state(default = LrqStatusTick {
        st_addr_ready: [0; NT],
        drain: [0; NT],
        visibility: [0; NT],
        data_ready: [0; NT],
        resp_frontier: [0; NT],
        rob_head: [0; NT],
        ld_wb_ptr: [0; NT],
        sq_empty: [true; NT],
        fence_hold_valid: [false; NT],
        fence_hold_vsq_id: [0; NT],
        ord_dev_grant_valid: [false; NT],
        ord_dev_lrq_idx: [0; NT],
        rar_full: false,
        raw_full: false,
        rar_bank_full: [false; RAR_BANKS],
        raw_bank_full: [false; RAW_BANKS],
        dcache_load_pa_rdy: [true; LOAD_PORTS],
        s0_busy_mask: 0,
        stale_block_ref_mask: ENTRY_MASK_EMPTY,
    })]
    pub last_status: LrqStatusTick<NT>,

    // Staged outbound notifications committed in #[commit] and emitted in #[once].
    #[state(default = LRQ_REISSUE_OUT_EMPTY)]
    staged_reissue: LrqReissueOut,
    #[next]
    staged_reissue_next: Next<LrqReissueOut>,

    #[state(default = LrqKillCflowReq { tid: 0, len: 0, kills: [LRQ_KILL_ITEM_EMPTY; 32] })]
    staged_kill: LrqKillCflowReq<32>,
    #[next]
    staged_kill_next: Next<LrqKillCflowReq<32>>,

    #[state(default = LRQ_BREAKER_OUT_EMPTY)]
    pub staged_breaker: LrqBreakerOut,
    #[next]
    staged_breaker_next: Next<LrqBreakerOut>,

    #[state(default = LRQ_FREE_EDGE_OUT_EMPTY)]
    staged_free_edge: LrqFreeEdgeOut,
    #[next]
    staged_free_edge_next: Next<LrqFreeEdgeOut>,

    // Layer-1 buffered inputs.
    #[pending]
    pending_gen: Pending<LrqGenAllocReq>,
    #[pending]
    pending_gen_stalled: Pending<[bool; NT]>,
    #[pending]
    pending_enq: Pending<LrqEnqueueReq>,
    #[pending]
    pending_waddr: Pending<LrqWriteAddrReq>,
    #[pending]
    pending_dc_iss: Pending<LrqEchoBatch<LOAD_PORTS>>,
    #[pending]
    pending_dc_land: Pending<LrqEchoBatch<LOAD_PORTS>>,
    #[pending]
    pending_tlb_iss: Pending<LrqEchoBatch<LOAD_PORTS>>,
    #[pending]
    pending_tlb_land: Pending<LrqEchoBatch<DTLB_PORTS>>,
    #[pending]
    pending_pass_kill_settled: Pending<LrqEchoBatch<LOAD_PORTS>>,
    #[pending]
    pending_tlb_wake: Pending<LrqTlbWakeReq>,
    #[pending]
    pending_mdp_wake: PendingBatch<MdpWakeupReq, 4>,
    #[pending]
    pending_squash: Pending<LrqSquashReq>,
    #[pending]
    pending_replay_kill: PendingBatch<LrqReplayKillReq, 4>,
    #[pending]
    pending_commit_retire: PendingBatch<LrqCommitRetireReq, 4>,
    #[pending]
    pending_status: Pending<LrqStatusTick<NT>>,
    #[pending]
    pending_amo_std: PendingBatch<(usize, u32), 4>,

    #[caller]
    pub out_reissue: Caller<LrqReissueOut, ()>,
    #[caller]
    pub out_kill_cflow: Caller<LrqKillCflowReq<32>, ()>,
    #[caller]
    pub out_breaker: Caller<LrqBreakerOut, ()>,
    #[caller]
    pub out_free_edge: Caller<LrqFreeEdgeOut, ()>,

    pub lq_id_w: u32,
    pub vsq_id_w: u32,
}

impl<const LRQ_SZ: usize, const NT: usize> LoadQueueReplayCL<LRQ_SZ, NT> {
    pub fn construct(lq_id_w: u32, vsq_id_w: u32) -> Self {
        let mut s = Self::cl_new(lq_id_w, vsq_id_w);
        s.free_list = FreeListState::initialized();
        s
    }

    pub fn construct_with_kill_settlement(lq_id_w: u32, vsq_id_w: u32) -> Self {
        let mut s = Self::construct(lq_id_w, vsq_id_w);
        s.kill_settlement_enable = true;
        s
    }
}

#[cl_impl]
impl<const LRQ_SZ: usize, const NT: usize> LoadQueueReplayCL<LRQ_SZ, NT> {
    fn is_side_effect(&self, mem_type: u8) -> bool {
        (mem_type & 0b110) != 0
    }

    fn is_commit_gated_entry(&self, e: LrqEntry, st: LrqStatusTick<NT>) -> bool {
        if !e.resolved_addr.paddr_valid {
            return false;
        }
        let se = self.is_side_effect(e.memory_type);
        let nc_lr = e.uop.is_lr && !types::pure::is_cacheable(e.memory_type);
        if se {
            !e.committed || types::pure::is_before(st.drain[e.uop.tid], e.uop.sq_snap, self.vsq_id_w)
        } else if nc_lr {
            !e.committed
        } else {
            false
        }
    }

    fn is_walk_fault_gated(&self, e: LrqEntry, idx: usize) -> bool {
        if !e.walk_fault {
            return false;
        }
        let fd = self.state_walk_fault_detail[e.uop.tid];
        !(fd.valid && fd.lrq_idx == idx)
    }

    fn is_ord_dev_granted(&self, tid: usize, idx: usize, st: LrqStatusTick<NT>) -> bool {
        st.ord_dev_grant_valid[tid] && st.ord_dev_lrq_idx[tid] == idx
    }

    fn eval_cause_blocking(&self, e: LrqEntry, st: LrqStatusTick<NT>, idx: usize) -> bool {
        let tid = e.uop.tid;
        let stale = lq_support::pure::mask_get(st.stale_block_ref_mask, idx);
        let vsq_mask = 1u32.wrapping_shl(self.vsq_id_w).wrapping_sub(1);
        match e.cause {
            C_FF => {
                if stale || st.sq_empty[tid] {
                    false
                } else {
                    types::pure::is_before(st.data_ready[tid], e.block_ref, self.vsq_id_w)
                }
            }
            C_TM => e.blocking, // direct-decoded pulse-cleared only
            C_MA => {
                if (!e.uop.block_ref_is_strict && stale) || st.sq_empty[tid] {
                    false
                } else {
                    let bound = if e.uop.block_ref_is_strict {
                        e.block_ref.wrapping_sub(1) & vsq_mask
                    } else {
                        e.block_ref
                    };
                    types::pure::is_before(st.st_addr_ready[tid], bound, self.vsq_id_w)
                }
            }
            C_ST => {
                // AMO-DRAIN (`block_ref = sq_snap`) or ordered-store (`block_ref = ord_last_vsq_id + 1`).
                // Exempt from liveness gate (frontier bound).
                let ref_val = if e.block_ref != 0 { e.block_ref } else { e.uop.sq_snap };
                let bound = ref_val.wrapping_sub(1) & vsq_mask;
                (!st.sq_empty[tid] && types::pure::is_before(st.drain[tid], bound, self.vsq_id_w))
                    || (e.uop.is_amo_half && !e.uop.amo_std_done)
            }
            C_ST_FENCE => {
                // Cause-muxed fence wake (LSQ-81/86): wakes on `!fence_hold.valid || is_not_before(fence_hold.vsq_id, block_ref)`.
                // Exempt from liveness gate; handles F1 -> F2 same-edge replacement.
                st.fence_hold_valid[tid]
                    && types::pure::is_before(st.fence_hold_vsq_id[tid], e.block_ref, self.vsq_id_w)
            }
            C_AQ => {
                let past = types::pure::age_key(e.block_ref.wrapping_add(1) as u64, self.lq_id_w);
                types::pure::is_before(st.ld_wb_ptr[tid], past, self.lq_id_w)
            }
            C_SMF => {
                if stale {
                    false
                } else {
                    let drain_ok =
                        types::pure::is_not_before(st.drain[tid], e.block_ref, self.vsq_id_w);
                    let vis_ok =
                        types::pure::is_not_before(st.visibility[tid], e.block_ref, self.vsq_id_w);
                    !(drain_ok || vis_ok)
                }
            }
            C_SMF_SNAP => {
                // Snapshot-SMF wake (LSQ-69): `is_not_before(resp_frontier, block_ref)`. Exempt from liveness gate.
                types::pure::is_before(st.resp_frontier[tid], e.block_ref, self.vsq_id_w)
            }
            C_SO => e.uop.rob_idx != st.rob_head[tid],
            C_RAR => {
                let is_oldest =
                    !types::pure::is_after(e.uop.lq_idx, st.ld_wb_ptr[tid], self.lq_id_w);
                let bank_full = if e.resolved_addr.paddr_valid {
                    let b = (lq_support::pure::gen_partial_paddr_rar(e.resolved_addr.line_paddr)
                        as usize)
                        & (RAR_BANKS - 1);
                    st.rar_full || st.rar_bank_full[b]
                } else {
                    st.rar_full
                };
                bank_full && !is_oldest
            }
            C_RAW => {
                let vis_ok =
                    types::pure::is_not_before(st.visibility[tid], e.uop.sq_snap, self.vsq_id_w);
                let bank_full = if e.resolved_addr.paddr_valid {
                    let k = lq_support::pure::gen_partial_paddr_raw(e.resolved_addr.line_paddr);
                    let b = (k.wrapping_shr(2) as usize) & (RAW_BANKS - 1);
                    st.raw_full || st.raw_bank_full[b]
                } else {
                    st.raw_full
                };
                bank_full && !vis_ok
            }
            C_DM | C_PSQ_BANK => false,
            _ => true,
        }
    }

    fn entry_is_candidate(
        &self,
        e: LrqEntry,
        idx: usize,
        bank: usize,
        st: LrqStatusTick<NT>,
        check_newly_ready: bool,
    ) -> bool {
        if !e.allocated || e.scheduled || e.pass_in_flight {
            return false;
        }
        if e.cause == C_KILLED || e.cause == C_DONE {
            return false;
        }
        if e.echo_pending || e.tlb_echo_pending {
            return false;
        }
        if check_newly_ready && e.newly_ready_this_pass {
            return false;
        }
        let ord_grant = self.is_ord_dev_granted(e.uop.tid, idx, st);
        let eff_blocking = e.blocking && !(e.cause == C_SO && ord_grant);
        let eff_head_gated = self.is_commit_gated_entry(e, st) && !ord_grant;
        let ready_gated = e.cause == C_DM && !st.dcache_load_pa_rdy[bank];
        let wf_gated = self.is_walk_fault_gated(e, idx);
        !eff_blocking && !eff_head_gated && !ready_gated && !wf_gated
    }



    // ---- CalleeIfcCL (LRQ §1.1) ----

    /// Combined partial-accept birth edge with positional verdicts (LRQ §3.1, §3.8, LSQ-46).
    #[callee]
    pub fn generation_alloc(&mut self, req: LrqGenAllocReq) -> LrqGenAllocResp {
        assert!(
            req.len <= MAX_FLOW_NUM,
            "LRQ::generation_alloc k > MaxFlowNum is a caller contract violation"
        );
        let free_cnt = lq_support::pure::fl_free_count(&self.free_list);
        let accept = if req.len < free_cnt { req.len } else { free_cnt };
        let mut resp = LrqGenAllocResp {
            accepted_len: accept,
            lrq_ids: [LRQ_IDX_REFUSED; MAX_FLOW_NUM],
        };
        let mut i = 0;
        while i < accept {
            resp.lrq_ids[i] = lq_support::pure::fl_allocate_slot(&self.free_list, i, 0) as u32;
            i += 1;
        }
        if accept > 0 {
            let mut trimmed = req;
            trimmed.len = accept;
            self.pending_gen.set(trimmed);
        }
        let mut gen_stalled = [false; NT];
        let mut r_i = accept;
        while r_i < req.len {
            let it = req.items[r_i];
            if it.valid && it.tid < NT {
                gen_stalled[it.tid] = true;
            }
            r_i += 1;
        }
        self.pending_gen_stalled.set(gen_stalled);
        resp
    }

    #[callee]
    pub fn enqueue(&mut self, req: LrqEnqueueReq) {
        assert!(req.len <= LOAD_PORTS, "LRQ::enqueue len exceeds LOAD_PORTS");
        self.pending_enq.set(req);
    }

    #[callee]
    pub fn write_resolved_addr(&mut self, req: LrqWriteAddrReq) {
        assert!(req.len <= LOAD_PORTS, "LRQ::write_resolved_addr len exceeds LOAD_PORTS");
        self.pending_waddr.set(req);
    }

    #[callee]
    pub fn resident(&self, req: (usize, u64)) -> bool {
        let (tid, lq_pos) = req;
        let mut i = 0;
        while i < LRQ_SZ {
            let e = self.entries[i];
            if e.allocated && e.uop.tid == tid && e.uop.lq_pos == lq_pos {
                return true;
            }
            i += 1;
        }
        false
    }

    #[callee]
    pub fn any_resident(&self, tid: usize) -> bool {
        let mut i = 0;
        while i < LRQ_SZ {
            let e = self.entries[i];
            if e.allocated && e.uop.tid == tid {
                return true;
            }
            i += 1;
        }
        false
    }

    #[callee]
    pub fn dcache_echo_issued(&mut self, req: LrqEchoBatch<LOAD_PORTS>) {
        self.pending_dc_iss.set(req);
    }

    #[callee]
    pub fn dcache_echo_landed(&mut self, req: LrqEchoBatch<LOAD_PORTS>) {
        self.pending_dc_land.set(req);
    }

    #[callee]
    pub fn tlb_echo_issued(&mut self, req: LrqEchoBatch<LOAD_PORTS>) {
        self.pending_tlb_iss.set(req);
    }

    #[callee]
    pub fn tlb_echo_landed(&mut self, req: LrqEchoBatch<DTLB_PORTS>) {
        self.pending_tlb_land.set(req);
    }

    /// W53 `pass_kill_settled` edge from LoadUnit lane drop (LSQ-45, LRQ §1.1/§3.5).
    #[callee]
    pub fn pass_kill_settled(&mut self, req: LrqEchoBatch<LOAD_PORTS>) {
        self.pending_pass_kill_settled.set(req);
    }

    #[callee]
    pub fn tlb_wake_pulse(&mut self, req: LrqTlbWakeReq) {
        self.pending_tlb_wake.set(req);
    }

    #[callee]
    pub fn mdp_wakeup(&mut self, req: MdpWakeupReq) {
        self.pending_mdp_wake.push(req);
    }

    #[callee]
    pub fn squash_cancel(&mut self, req: LrqSquashReq) {
        assert!(req.tid < NT, "LRQ::squash_cancel tid out of range");
        self.pending_squash.set(req);
    }

    #[callee]
    pub fn replay_kill(&mut self, req: LrqReplayKillReq) {
        assert!(req.tid < NT, "LRQ::replay_kill tid out of range");
        self.pending_replay_kill.push(req);
    }

    #[callee]
    pub fn mark_committed_retire(&mut self, req: LrqCommitRetireReq) {
        assert!(req.tid < NT, "LRQ::mark_committed_retire tid out of range");
        self.pending_commit_retire.push(req);
    }

    #[callee]
    pub fn update_status(&mut self, req: LrqStatusTick<NT>) {
        self.pending_status.set(req);
    }

    #[callee]
    pub fn mark_amo_std_done(&mut self, req: (usize, u32)) {
        self.pending_amo_std.push(req);
    }

    // ---- Combinational reads (LRQ §1.2) ----

    #[callee]
    pub fn free_count(&self) -> usize {
        lq_support::pure::fl_free_count(&self.free_list)
    }

    #[callee]
    pub fn walk_fault_detail(&self, tid: usize) -> LrqWalkFaultDetail {
        assert!(tid < NT, "LRQ::walk_fault_detail tid out of range");
        self.state_walk_fault_detail[tid]
    }

    #[callee]
    pub fn stale_target(&self, idx: usize) -> LrqStaleTarget {
        if idx >= LRQ_SZ {
            return LrqStaleTarget {
                allocated: false,
                tid: 0,
                cause: 0,
                block_ref: 0,
                block_ref_is_strict: false,
            };
        }
        let e = self.entries[idx];
        LrqStaleTarget {
            allocated: e.allocated,
            tid: e.uop.tid,
            cause: e.cause,
            block_ref: e.block_ref,
            block_ref_is_strict: e.uop.block_ref_is_strict,
        }
    }

    // ---- ONCE: emit staged outputs ----

    #[once]
    pub fn up_emit(&mut self) {
        let mut any_reissue = false;
        let mut b = 0;
        while b < LOAD_PORTS {
            if self.staged_reissue.items[b].valid {
                any_reissue = true;
            }
            b += 1;
        }
        if any_reissue && self.out_reissue.try_call(self.staged_reissue).is_some() {
            self.staged_reissue_next.set(LRQ_REISSUE_OUT_EMPTY);
        }
        if self.staged_kill.len > 0 && self.out_kill_cflow.try_call(self.staged_kill).is_some() {
            self.staged_kill_next.set(LrqKillCflowReq {
                tid: 0,
                len: 0,
                kills: [LRQ_KILL_ITEM_EMPTY; 32],
            });
        }
        if self.staged_breaker.valid && self.out_breaker.try_call(self.staged_breaker).is_some() {
            self.staged_breaker_next.set(LRQ_BREAKER_OUT_EMPTY);
        }
        if self.staged_free_edge.len > 0
            && self.out_free_edge.try_call(self.staged_free_edge).is_some()
        {
            self.staged_free_edge_next.set(LRQ_FREE_EDGE_OUT_EMPTY);
        }
    }

    // ---- COMMIT: LRQ §4 intra-pass order (0 -> 1 -> 2 -> 3 -> 4a/4b -> 5 -> 5b -> 6) ----

    #[commit]
    pub fn commit_state(&mut self) {
        lq_support::pure::fl_ensure_init(&mut self.free_list);

        let st = match self.pending_status.try_consume() {
            Some(s) => {
                self.last_status = s;
                s
            }
            None => self.last_status,
        };

        let mut i = 0;
        while i < LRQ_SZ {
            self.entries[i].newly_ready_this_pass = false;
            i += 1;
        }

        for (tid, vsq_id) in self.pending_amo_std.drain() {
            let mut j = 0;
            while j < LRQ_SZ {
                let e = self.entries[j];
                if e.allocated
                    && e.uop.tid == tid
                    && e.uop.is_amo_half
                    && e.uop.amo_sq_phys_idx == vsq_id
                {
                    self.entries[j].uop.amo_std_done = true;
                }
                j += 1;
            }
        }

        // ---- Step (0): Head-of-pass events ----
        // 0a. Echo sets first (so same-cycle settlement & C_TM wake see issued echoes).
        if let Some(b) = self.pending_dc_iss.try_consume() {
            let mut k = 0;
            while k < b.len {
                let it = b.items[k];
                assert!(it.lrq_idx < LRQ_SZ, "LRQ::dcache_echo_issued idx OOB");
                if self.entries[it.lrq_idx].allocated {
                    assert!(
                        self.entries[it.lrq_idx].uop.tid == it.tid,
                        "LRQ::dcache_echo_issued tid mismatch"
                    );
                    self.entries[it.lrq_idx].echo_pending = true;
                }
                k += 1;
            }
        }
        if let Some(b) = self.pending_tlb_iss.try_consume() {
            let mut k = 0;
            while k < b.len {
                let it = b.items[k];
                assert!(it.lrq_idx < LRQ_SZ, "LRQ::tlb_echo_issued idx OOB");
                if self.entries[it.lrq_idx].allocated {
                    assert!(
                        self.entries[it.lrq_idx].uop.tid == it.tid,
                        "LRQ::tlb_echo_issued tid mismatch"
                    );
                    self.entries[it.lrq_idx].tlb_echo_pending = true;
                }
                k += 1;
            }
        }

        // 0b. Direct-decoded C_TM wake pulse BEFORE tlb_echo_landed clears tlb_echo_pending (LSQ-87).
        // Rejects tlb_hint >= LRQ_SZ; gated on allocated && tlb_echo_pending && cause == C_TM.
        if let Some(tw) = self.pending_tlb_wake.try_consume() {
            let mut k = 0;
            while k < tw.len {
                let it = tw.items[k];
                if it.valid && (it.tlb_hint as usize) < LRQ_SZ {
                    let idx = it.tlb_hint as usize;
                    let e = self.entries[idx];
                    if e.allocated && e.tlb_echo_pending && e.cause == C_TM {
                        self.entries[idx].blocking = false;
                        self.entries[idx].newly_ready_this_pass = true;
                        if it.walk_fault.fault_valid {
                            self.entries[idx].walk_fault = true;
                            let tid = e.uop.tid;
                            let cur = self.state_walk_fault_detail[tid];
                            let older = !cur.valid
                                || types::pure::is_before(e.uop.lq_idx, cur.lq_idx, self.lq_id_w)
                                || (e.uop.lq_idx == cur.lq_idx && idx < cur.lrq_idx);
                            if older {
                                self.state_walk_fault_detail[tid] = LrqWalkFaultDetail {
                                    valid: true,
                                    lrq_idx: idx,
                                    lq_idx: e.uop.lq_idx,
                                    fault_info: it.walk_fault,
                                };
                            }
                        }
                    }
                }
                k += 1;
            }
        }

        // 0c. Echo clears (dcache_echo_landed, tlb_echo_landed).
        if let Some(b) = self.pending_dc_land.try_consume() {
            let mut k = 0;
            while k < b.len {
                let it = b.items[k];
                assert!(it.lrq_idx < LRQ_SZ, "LRQ::dcache_echo_landed idx OOB");
                if self.entries[it.lrq_idx].allocated {
                    self.entries[it.lrq_idx].echo_pending = false;
                }
                k += 1;
            }
        }
        if let Some(b) = self.pending_tlb_land.try_consume() {
            let mut k = 0;
            while k < b.len {
                let it = b.items[k];
                assert!(it.lrq_idx < LRQ_SZ, "LRQ::tlb_echo_landed idx OOB");
                if self.entries[it.lrq_idx].allocated {
                    self.entries[it.lrq_idx].tlb_echo_pending = false;
                }
                k += 1;
            }
        }

        // 0d. W53 pass_kill_settled AFTER echo sets & clears (LSQ-45, LRQ §1.1/§3.5).
        if let Some(ks) = self.pending_pass_kill_settled.try_consume() {
            let mut k = 0;
            while k < ks.len {
                let it = ks.items[k];
                if it.lrq_idx < LRQ_SZ {
                    let e = self.entries[it.lrq_idx];
                    if e.allocated && e.cause == C_KILLED && e.uop.tid == it.tid {
                        self.entries[it.lrq_idx].scheduled = false;
                        self.entries[it.lrq_idx].pass_in_flight = false;
                    }
                }
                k += 1;
            }
        }

        // 0e. write_resolved_addr, mdp_wakeup, commit_retire.
        if let Some(wa) = self.pending_waddr.try_consume() {
            let mut k = 0;
            while k < wa.len {
                let it = wa.items[k];
                if it.valid && it.lrq_idx < LRQ_SZ && self.entries[it.lrq_idx].allocated {
                    assert!(
                        self.entries[it.lrq_idx].uop.tid == it.tid,
                        "LRQ::write_resolved_addr tid mismatch"
                    );
                    self.entries[it.lrq_idx].resolved_addr.line_paddr = it.line_paddr;
                    self.entries[it.lrq_idx].resolved_addr.paddr_valid = true;
                    self.entries[it.lrq_idx].memory_type = it.memory_type;
                    let se = self.is_side_effect(it.memory_type);
                    let nc_lr = self.entries[it.lrq_idx].uop.is_lr
                        && !types::pure::is_cacheable(it.memory_type);
                    if se || nc_lr {
                        self.entries[it.lrq_idx].scheduled = false;
                        self.entries[it.lrq_idx].blocking = false;
                        self.entries[it.lrq_idx].newly_ready_this_pass = true;
                    }
                }
                k += 1;
            }
        }
        for mw in self.pending_mdp_wake.drain() {
            let mut k = 0;
            while k < mw.len {
                let it = mw.items[k];
                let mut e_i = 0;
                while e_i < LRQ_SZ {
                    let e = self.entries[e_i];
                    if e.allocated
                        && e.cause == C_MA
                        && e.blocking
                        && e.uop.tid == it.tid
                        && e.block_ref == it.vsq_id
                    {
                        self.entries[e_i].blocking = false;
                        self.entries[e_i].newly_ready_this_pass = true;
                    }
                    e_i += 1;
                }
                k += 1;
            }
        }
        for cr in self.pending_commit_retire.drain() {
            let mut e_i = 0;
            while e_i < LRQ_SZ {
                let e = self.entries[e_i];
                if e.allocated && e.uop.tid == cr.tid && e.uop.rob_idx == cr.rob_idx {
                    self.entries[e_i].committed = true;
                    self.entries[e_i].commit_priv = cr.commit_priv;
                    self.entries[e_i].newly_ready_this_pass = true;
                }
                e_i += 1;
            }
        }

        // ---- Step (1): Kills and frees (squash_cancel, replay_kill, post-hold frees) ----
        let mut free_mask = ENTRY_MASK_EMPTY;
        let mut kill_out = LrqKillCflowReq {
            tid: 0,
            len: 0,
            kills: [LRQ_KILL_ITEM_EMPTY; 32],
        };
        let mut freed_lqs_len = 0usize;
        let mut freed_lqs = [LRQ_FREE_EDGE_ITEM_EMPTY; 128];

        let sq_opt = self.pending_squash.try_consume();
        if let Some(sq) = sq_opt {
            kill_out.tid = sq.tid;
            if self.breaker_pending_valid
                && self.breaker_pending_tid == sq.tid
                && types::pure::is_not_before(self.breaker_pending_lq_idx, sq.lq_snap, self.lq_id_w)
            {
                self.breaker_pending_valid = false;
            }
            // Clear walk_fault_detail if owner is in squashed range.
            if self.state_walk_fault_detail[sq.tid].valid
                && types::pure::is_not_before(
                    self.state_walk_fault_detail[sq.tid].lq_idx,
                    sq.lq_snap,
                    self.lq_id_w,
                )
            {
                self.state_walk_fault_detail[sq.tid] = LRQ_WALK_FAULT_DETAIL_EMPTY;
            }

            let mut e_i = 0;
            while e_i < LRQ_SZ {
                let e = self.entries[e_i];
                if e.allocated
                    && e.uop.tid == sq.tid
                    && e.cause != C_DONE
                    && types::pure::is_not_before(e.uop.lq_idx, sq.lq_snap, self.lq_id_w)
                {
                    let already_killed = e.cause == C_KILLED;
                    self.entries[e_i].cause = C_KILLED;
                    if !self.kill_settlement_enable {
                        self.entries[e_i].scheduled = false;
                        self.entries[e_i].pass_in_flight = false;
                    }
                    if !already_killed && kill_out.len < 32 {
                        kill_out.kills[kill_out.len] = LrqKillItem {
                            tid: e.uop.tid,
                            lrq_idx: e_i,
                            lq_idx: e.uop.lq_idx,
                            uop_idx: e.uop.uop_idx,
                            isvec: e.uop.isvec,
                            cluster_id: e.cluster_id,
                            iq_local_id: e.iq_local_id,
                        };
                        kill_out.len += 1;
                    }
                }
                e_i += 1;
            }
        }

        for rk in self.pending_replay_kill.drain() {
            let mut e_i = 0;
            while e_i < LRQ_SZ {
                let e = self.entries[e_i];
                if e.allocated
                    && e.uop.tid == rk.tid
                    && e.uop.lq_idx == rk.lq_idx
                    && e.cause != C_DONE
                    && e.cause != C_KILLED
                {
                    let in_flight = e.scheduled || e.pass_in_flight;
                    self.entries[e_i].cause = C_KILLED;
                    if !self.kill_settlement_enable {
                        self.entries[e_i].scheduled = false;
                        self.entries[e_i].pass_in_flight = false;
                    }
                    if self.state_walk_fault_detail[rk.tid].valid
                        && self.state_walk_fault_detail[rk.tid].lrq_idx == e_i
                    {
                        self.state_walk_fault_detail[rk.tid] = LRQ_WALK_FAULT_DETAIL_EMPTY;
                        let mut wf_i = 0;
                        while wf_i < LRQ_SZ {
                            if self.entries[wf_i].allocated
                                && self.entries[wf_i].uop.tid == rk.tid
                                && self.entries[wf_i].walk_fault
                            {
                                self.entries[wf_i].walk_fault = false;
                            }
                            wf_i += 1;
                        }
                    }
                    if in_flight && kill_out.len < 32 {
                        kill_out.tid = rk.tid;
                        kill_out.kills[kill_out.len] = LrqKillItem {
                            tid: e.uop.tid,
                            lrq_idx: e_i,
                            lq_idx: e.uop.lq_idx,
                            uop_idx: e.uop.uop_idx,
                            isvec: e.uop.isvec,
                            cluster_id: e.cluster_id,
                            iq_local_id: e.iq_local_id,
                        };
                        kill_out.len += 1;
                    }
                }
                e_i += 1;
            }
        }

        // Physical free of C_KILLED or C_DONE entries whose echo AND pass holds are all clear (LRQ §3.5).
        let mut e_i = 0;
        while e_i < LRQ_SZ {
            let e = self.entries[e_i];
            if e.allocated
                && (e.cause == C_KILLED || e.cause == C_DONE)
                && !e.echo_pending
                && !e.tlb_echo_pending
                && !e.scheduled
                && !e.pass_in_flight
            {
                let tid = e.uop.tid;
                let lq_pos = e.uop.lq_pos;
                self.entries[e_i].allocated = false;
                self.entries[e_i].walk_fault = false;
                free_mask = lq_support::pure::mask_set(free_mask, e_i);
                if freed_lqs_len < 128 {
                    freed_lqs[freed_lqs_len] = LrqFreeEdgeItem { tid, lq_pos };
                    freed_lqs_len += 1;
                }
            }
            e_i += 1;
        }

        // ---- Step (2): s3 enqueue fates ----
        if let Some(enq) = self.pending_enq.try_consume() {
            let mut k = 0;
            while k < enq.len {
                let it = enq.items[k];
                if it.valid {
                    assert!(it.lrq_idx < LRQ_SZ, "LRQ::enqueue lrq_idx OOB");
                    let e = self.entries[it.lrq_idx];
                    if e.allocated && e.cause != C_KILLED && e.cause != C_DONE {
                        assert!(e.uop.tid == it.tid, "LRQ::enqueue tid mismatch");
                        self.entries[it.lrq_idx].scheduled = false;
                        self.entries[it.lrq_idx].pass_in_flight = false;
                        if !it.is_replay {
                            if self.entries[it.lrq_idx].echo_pending
                                || self.entries[it.lrq_idx].tlb_echo_pending
                            {
                                self.entries[it.lrq_idx].cause = C_DONE;
                            } else {
                                let tid = e.uop.tid;
                                let lq_pos = e.uop.lq_pos;
                                self.entries[it.lrq_idx].allocated = false;
                                self.entries[it.lrq_idx].walk_fault = false;
                                free_mask = lq_support::pure::mask_set(free_mask, it.lrq_idx);
                                if freed_lqs_len < 128 {
                                    freed_lqs[freed_lqs_len] = LrqFreeEdgeItem { tid, lq_pos };
                                    freed_lqs_len += 1;
                                }
                            }
                        } else {
                            self.entries[it.lrq_idx].cause = it.cause;
                            self.entries[it.lrq_idx].block_ref = it.block_ref;
                            self.entries[it.lrq_idx].uop.block_ref_is_strict =
                                it.block_ref_is_strict;
                            if it.cause == C_TM {
                                self.entries[it.lrq_idx].blocking =
                                    self.entries[it.lrq_idx].tlb_echo_pending;
                            } else {
                                let updated = self.entries[it.lrq_idx];
                                self.entries[it.lrq_idx].blocking =
                                    self.eval_cause_blocking(updated, st, it.lrq_idx);
                            }
                            self.entries[it.lrq_idx].newly_ready_this_pass = true;
                        }
                    }
                }
                k += 1;
            }
        }

        // Emit lq_free_edge for each (tid, lq_pos) with no remaining allocated LRQ entries.
        let mut fe_out = LRQ_FREE_EDGE_OUT_EMPTY;
        let mut f_i = 0;
        while f_i < freed_lqs_len {
            let cand = freed_lqs[f_i];
            let mut still_has = false;
            let mut scan = 0;
            while scan < LRQ_SZ {
                let e = self.entries[scan];
                if e.allocated && e.uop.tid == cand.tid && e.uop.lq_pos == cand.lq_pos {
                    still_has = true;
                    break;
                }
                scan += 1;
            }
            if !still_has {
                let mut dup = false;
                let mut d = 0;
                while d < fe_out.len {
                    if fe_out.items[d] == cand {
                        dup = true;
                        break;
                    }
                    d += 1;
                }
                if !dup && fe_out.len < 128 {
                    fe_out.items[fe_out.len] = cand;
                    fe_out.len += 1;
                }
            }
            f_i += 1;
        }
        if fe_out.len > 0 {
            let mut fi = 0;
            while fi < fe_out.len {
                assert!(
                    self.staged_free_edge.len < 128,
                    "LRQ free-edge staged overflow: edge would be lost"
                );
                let at = self.staged_free_edge.len;
                self.staged_free_edge.items[at] = fe_out.items[fi];
                self.staged_free_edge.len += 1;
                fi += 1;
            }
        }
        if kill_out.len > 0 {
            self.staged_kill = kill_out;
        }

        // ---- Step (3): Blocking evaluation (frontier poll; winner & non-winner alike latch wake) ----
        let mut e_i = 0;
        while e_i < LRQ_SZ {
            let e = self.entries[e_i];
            if e.allocated
                && e.blocking
                && e.cause != C_TM
                && e.cause != C_KILLED
                && e.cause != C_DONE
            {
                if !self.eval_cause_blocking(e, st, e_i) {
                    self.entries[e_i].blocking = false;
                }
            }
            e_i += 1;
        }

        // ---- Step (4a): Fire recheck of preselected banked candidates -> reissue_out (LRQ §3.3) ----
        let mut reissue_out = LRQ_REISSUE_OUT_EMPTY;
        let mut bank_held = [false; LOAD_PORTS];
        let mut fired_idx = [LRQ_SZ; LOAD_PORTS];
        let mut bank = 0;
        while bank < LOAD_PORTS {
            let cand_reg = self.state_reissue_candidate[bank];
            if cand_reg.valid {
                let idx = cand_reg.lrq_idx;
                let e = self.entries[idx];
                let id_match = e.uop.tid == cand_reg.tid
                    && e.uop.lq_idx == cand_reg.lq_idx
                    && e.uop.rob_idx == cand_reg.rob_idx;
                let still_ok = id_match && self.entry_is_candidate(e, idx, bank, st, false);
                if !still_ok {
                    // Stale drop (including C_DM ready fall): idle bank this cycle, no RR update.
                    self.state_reissue_candidate[bank] = LRQ_REISSUE_CANDIDATE_EMPTY;
                } else if (st.s0_busy_mask.wrapping_shr(bank as u32) & 1) != 0 {
                    // LoadUnit s0 arbitration loss: hold candidate registered, no pass_in_flight/RR write.
                    bank_held[bank] = true;
                } else {
                    // Accepted fire!
                    let wf_info = if e.walk_fault {
                        let info = self.state_walk_fault_detail[e.uop.tid].fault_info;
                        self.state_walk_fault_detail[e.uop.tid] = LRQ_WALK_FAULT_DETAIL_EMPTY;
                        let mut wf_i = 0;
                        while wf_i < LRQ_SZ {
                            if self.entries[wf_i].allocated
                                && self.entries[wf_i].uop.tid == e.uop.tid
                                && self.entries[wf_i].walk_fault
                            {
                                self.entries[wf_i].walk_fault = false;
                            }
                            wf_i += 1;
                        }
                        info
                    } else {
                        FAULT_NONE
                    };
                    self.rr_last_served[bank] = e.uop.tid;
                    self.entries[idx].pass_in_flight = true;
                    self.state_reissue_candidate[bank] = LRQ_REISSUE_CANDIDATE_EMPTY;
                    fired_idx[bank] = idx;
                    let w = self.entries[idx];
                    reissue_out.items[bank] = LrqReissueItem {
                        valid: true,
                        bank,
                        tid: w.uop.tid,
                        lrq_idx: idx,
                        uop: w.uop,
                        resolved_addr: w.resolved_addr,
                        memory_type: w.memory_type,
                        mb_index: w.mb_index,
                        mb_valid: w.mb_valid,
                        mb_fs_idx: w.mb_fs_idx,
                        cluster_id: w.cluster_id,
                        iq_local_id: w.iq_local_id,
                        walk_fault: wf_info,
                        committed: w.committed,
                        commit_priv: w.commit_priv,
                        release_owed: w.release_owed,
                    };
                }
            }
            bank += 1;
        }
        self.staged_reissue = reissue_out;

        // ---- Step (4b): Banked preselection scan for next cycle (excludes firing lrq_idx & held banks) ----
        let mut bank2 = 0;
        while bank2 < LOAD_PORTS {
            if !bank_held[bank2] {
                let mut best_valid = [false; NT];
                let mut best_idx = [0usize; NT];
                let mut idx = bank2;
                while idx < LRQ_SZ {
                    if idx != fired_idx[bank2] {
                        let e = self.entries[idx];
                        if self.entry_is_candidate(e, idx, bank2, st, true) {
                            let t = e.uop.tid;
                            if !best_valid[t]
                                || types::pure::is_before(
                                    e.uop.lq_idx,
                                    self.entries[best_idx[t]].uop.lq_idx,
                                    self.lq_id_w,
                                )
                            {
                                best_valid[t] = true;
                                best_idx[t] = idx;
                            }
                        }
                    }
                    idx += LOAD_PORTS;
                }

                let mut picked_tid = NT;
                let mut step = 1;
                while step <= NT {
                    let t = (self.rr_last_served[bank2] + step) % NT;
                    if best_valid[t] {
                        picked_tid = t;
                        break;
                    }
                    step += 1;
                }

                if picked_tid < NT {
                    let win_idx = best_idx[picked_tid];
                    let w = self.entries[win_idx];
                    self.state_reissue_candidate[bank2] = LrqReissueCandidate {
                        valid: true,
                        lrq_idx: win_idx,
                        tid: w.uop.tid,
                        lq_idx: w.uop.lq_idx,
                        rob_idx: w.uop.rob_idx,
                    };
                }
            }
            bank2 += 1;
        }

        // ---- Step (5): generation_alloc (LRQ §3.1) ----
        let mut alloc_confirmed = 0usize;
        if let Some(gen) = self.pending_gen.try_consume() {
            let mut g_i = 0;
            while g_i < gen.len {
                let it = gen.items[g_i];
                if it.valid {
                    let slot =
                        lq_support::pure::fl_allocate_slot(&self.free_list, 0, alloc_confirmed);
                    alloc_confirmed += 1;
                    assert!(
                        !self.entries[slot].allocated,
                        "LRQ: FreeList returned already-allocated slot"
                    );
                    let mut ent = LrqEntry {
                        allocated: true,
                        scheduled: !it.already_replay,
                        pass_in_flight: false,
                        committed: false,
                        commit_priv: 0,
                        release_owed: false,
                        uop: it.uop,
                        cluster_id: it.cluster_id,
                        iq_local_id: it.iq_local_id,
                        resolved_addr: it.resolved_addr,
                        memory_type: it.memory_type,
                        mb_index: it.mb_index,
                        mb_valid: it.mb_valid,
                        mb_fs_idx: it.mb_fs_idx,
                        cause: it.cause,
                        blocking: false,
                        block_ref: it.block_ref,
                        walk_fault: false,
                        echo_pending: false,
                        tlb_echo_pending: false,
                        newly_ready_this_pass: it.already_replay,
                    };
                    if it.already_replay && it.cause != C_TM {
                        ent.blocking = self.eval_cause_blocking(ent, st, slot);
                    }
                    self.entries[slot] = ent;
                }
                g_i += 1;
            }
        }

        // ---- Step (5b): §3.9 LRQ-full squash-breaker (preselect + fire) ----
        let gen_stalled = self
            .pending_gen_stalled
            .try_consume()
            .unwrap_or([false; NT]);

        // Fire preselected breaker candidate if still valid and queue still full.
        if self.state_breaker_candidate.valid {
            let bc = self.state_breaker_candidate;
            self.state_breaker_candidate = LRQ_BREAKER_CANDIDATE_EMPTY;
            let e = self.entries[bc.lrq_idx];
            let still_valid = !self.breaker_pending_valid
                && lq_support::pure::fl_free_count(&self.free_list) == 0
                && e.allocated
                && e.uop.tid == bc.tid
                && e.uop.lq_idx == bc.lq_idx
                && e.uop.rob_idx == bc.rob_idx
                && e.uop.rob_idx != st.rob_head[bc.tid]
                && e.cause != C_KILLED
                && e.cause != C_DONE;
            if still_valid {
                self.breaker_last_victim = bc.tid;
                self.breaker_pending_valid = true;
                self.breaker_pending_tid = bc.tid;
                self.breaker_pending_rob_idx = e.uop.rob_idx;
                self.breaker_pending_lq_idx = e.uop.lq_idx;
                self.staged_breaker = LrqBreakerOut {
                    valid: true,
                    tid: bc.tid,
                    rob_idx: e.uop.rob_idx,
                    sre_id: e.uop.sre_id,
                    lq_idx: e.uop.lq_idx,
                };
            }
        } else if !self.breaker_pending_valid
            && lq_support::pure::fl_free_count(&self.free_list) == 0
        {
            let mut found_cand = false;
            let mut step = 1;
            while step <= NT && !found_cand {
                let t = (self.breaker_last_victim + step) % NT;
                if gen_stalled[t] {
                    // Class 1: oldest uncommitted IO/device entry not at rob_head.
                    let mut c1_found = false;
                    let mut c1_idx = 0usize;
                    let mut j = 0;
                    while j < LRQ_SZ {
                        let e = self.entries[j];
                        if e.allocated
                            && e.uop.tid == t
                            && e.cause != C_KILLED
                            && e.cause != C_DONE
                            && e.resolved_addr.paddr_valid
                            && self.is_side_effect(e.memory_type)
                            && !e.committed
                            && e.uop.rob_idx != st.rob_head[t]
                        {
                            if !c1_found
                                || types::pure::is_before(
                                    e.uop.lq_idx,
                                    self.entries[c1_idx].uop.lq_idx,
                                    self.lq_id_w,
                                )
                            {
                                c1_found = true;
                                c1_idx = j;
                            }
                        }
                        j += 1;
                    }

                    // Class 2: oldest blocking waiter not at rob_head (excludes C_DM and C_PSQ_BANK).
                    let mut c2_found = false;
                    let mut c2_idx = 0usize;
                    if !c1_found {
                        let mut j2 = 0;
                        while j2 < LRQ_SZ {
                            let e = self.entries[j2];
                            if e.allocated
                                && e.uop.tid == t
                                && e.blocking
                                && e.cause != C_KILLED
                                && e.cause != C_DONE
                                && e.cause != C_DM
                                && e.cause != C_PSQ_BANK
                                && e.uop.rob_idx != st.rob_head[t]
                            {
                                if !c2_found
                                    || types::pure::is_before(
                                        e.uop.lq_idx,
                                        self.entries[c2_idx].uop.lq_idx,
                                        self.lq_id_w,
                                    )
                                {
                                    c2_found = true;
                                    c2_idx = j2;
                                }
                            }
                            j2 += 1;
                        }
                    }

                    if c1_found || c2_found {
                        let v_idx = if c1_found { c1_idx } else { c2_idx };
                        let v = self.entries[v_idx];
                        self.state_breaker_candidate = LrqBreakerCandidate {
                            valid: true,
                            lrq_idx: v_idx,
                            tid: t,
                            lq_idx: v.uop.lq_idx,
                            rob_idx: v.uop.rob_idx,
                            class: if c1_found { 1 } else { 2 },
                        };
                        found_cand = true;
                    }
                }
                step += 1;
            }
        }

        // ---- Step (6): Commit FreeList ----
        lq_support::pure::fl_commit_step(
            &mut self.free_list,
            alloc_confirmed,
            free_mask,
            MAX_FLOW_NUM,
        );
    }
}
