//! LSQv2_LoadQueueReplay (LRQ) — per-cflow load physical structure + banked retry scheduler
//! (`docs/spec/block/LSQv2_LoadQueueReplay_SubBlock_Spec.md`).
//!
//! Global shared pool of `LRQ_SZ` entries with non-prealloc FreeList (`ALLOC_W = MAX_FLOW_NUM`),
//! 11 cause codes (`C_FF`..`C_DONE`), banked selection (`bank = lrq_idx % LOAD_PORTS`),
//! Stage-1 per-thread oldest by `lq_idx` + Stage-2 cross-thread work-conserving round-robin,
//! echo holds (`echo_pending`, `tlb_echo_pending`), `C_DONE` complete-held, `C_KILLED` squash
//! with `kill_cflow` & `lq_free_edge`, and §3.9 LRQ-full squash-breaker.

use crate::cl::lsq_v2::config::{DTLB_PORTS, LOAD_PORTS, MAX_FLOW_NUM, VLENB};
use crate::cl::lsq_v2::lq_support::{self, EntryMask, FreeListState, ENTRY_MASK_EMPTY};
use crate::cl::lsq_v2::store_set::MdpWakeupReq;
use crate::cl::lsq_v2::types::{self, BankByteEntry, BANK_BYTE_EMPTY};
use crate::cl::types::{FaultInfo, FAULT_NONE, MEM_TYPE_CACHEABLE};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Next, Pending, PendingBatch};

// ---- Cause codes (11 values, 4 bits, LRQ §0) ----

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

pub const LRQ_IDX_REFUSED: u32 = u32::MAX;
pub const LRQ_HINT_NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LrqUopInfo {
    pub tid: usize,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub lq_idx: u32,
    pub lq_pos: u64,
    pub sq_snap: u32,
    pub sre_id: u32,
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
    /// DEV2-S6 ordering marks carried on the entry so a
    /// wake re-issue re-evaluates the full s2 gate
    /// (LoadUnit section 3.3): aq_class / aq_ref /
    /// ss_dep, plus the AMO pair identity and STD mark
    /// for the C_ST wake (amo_std_done).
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
    pub cause: u8,
    pub blocking: bool,
    pub block_ref: u32,
    pub tlb_hint_id: u32,
    pub walk_fault: FaultInfo,
    pub echo_pending: bool,
    pub tlb_echo_pending: bool,
    /// Selection visibility guard: set on any event flipping an entry toward
    /// candidacy in this pass so step (4) skips it until next pass (LRQ §4).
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
    cause: C_FF,
    blocking: false,
    block_ref: 0,
    tlb_hint_id: LRQ_HINT_NONE,
    walk_fault: FAULT_NONE,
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
    pub rob_head: [u32; NT],
    pub ld_wb_ptr: [u32; NT],
    pub sq_empty: [bool; NT],
    pub rar_full: bool,
    pub raw_full: bool,
    pub dcache_load_pa_rdy: [bool; LOAD_PORTS],
    /// Optional mask of entries whose VSQ `block_ref` failed liveness gate (`!allocated || marked`).
    pub stale_block_ref_mask: EntryMask,
}

/// Stale-target probe for the Parent status tick: the
/// entry's wait target identity, from which the Parent
/// computes `stale_block_ref_mask` (LRQ §3.2 liveness
/// gate) against VSQ allocated/marked state.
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

    // Cached status frontiers from last status tick.
    #[state(default = LrqStatusTick {
        st_addr_ready: [0; NT],
        drain: [0; NT],
        visibility: [0; NT],
        data_ready: [0; NT],
        rob_head: [0; NT],
        ld_wb_ptr: [0; NT],
        sq_empty: [true; NT],
        rar_full: false,
        raw_full: false,
        dcache_load_pa_rdy: [true; LOAD_PORTS],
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
    // Stalled-thread bitmap for §3.9 breaker detection, derived
    // in `generation_alloc` from the refused tail: a thread is
    // stalled when its generation is held by `free_count == 0`
    // (§3.9). Detection and selection are the LRQ's (Parent
    // §3.5); no status-tick input carries this, because
    // `free_count` and the refusal are both LRQ-internal
    // (§1.2 lists no such read). Layer-1 buffer only: consumed
    // by the same pass's detection step, never latched, so a
    // source that stops presenting cannot fire the breaker.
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

    fn eval_cause_blocking(&self, e: LrqEntry, st: LrqStatusTick<NT>, idx: usize) -> bool {
        let tid = e.uop.tid;
        let stale = lq_support::pure::mask_get(st.stale_block_ref_mask, idx);
        match e.cause {
            C_FF => {
                if stale || st.sq_empty[tid] {
                    false
                } else {
                    types::pure::is_before(st.data_ready[tid], e.block_ref, self.vsq_id_w)
                }
            }
            C_TM => e.blocking, // pulse-cleared only, never frontier-polled
            C_MA => {
                if (!e.uop.block_ref_is_strict && stale) || st.sq_empty[tid] {
                    false
                } else {
                    // Strict block_ref is the sq_snap
                    // frontier bound (min-1 compare);
                    // non-strict names a store entry.
                    let bound = if e.uop.block_ref_is_strict {
                        e.block_ref.wrapping_sub(1) & ((1u32 << self.vsq_id_w) - 1)
                    } else {
                        e.block_ref
                    };
                    types::pure::is_before(st.st_addr_ready[tid], bound, self.vsq_id_w)
                }
            }
            C_ST => {
                // AMO-DRAIN plus STD gate (LoadUnit
                // section 3.3 #1): both must clear.
                // Published drain is min-1 form, so the
                // sq_snap frontier bound compares at
                // sq_snap-1; sq_empty is the LRQ wake
                // disjunct for the drain arm.
                let bound = e.uop.sq_snap.wrapping_sub(1) & ((1u32 << self.vsq_id_w) - 1);
                (!st.sq_empty[tid] && types::pure::is_before(st.drain[tid], bound, self.vsq_id_w))
                    || (e.uop.is_amo_half && !e.uop.amo_std_done)
            }
            C_AQ => {
                // Wake when ld_wb_ptr passes the aq
                // reference (LRQ section 3.2); block_ref is
                // in LQIdW space, exempt from liveness.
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
            C_SO => e.uop.rob_idx != st.rob_head[tid],
            C_RAR => {
                let is_oldest =
                    !types::pure::is_after(e.uop.lq_idx, st.ld_wb_ptr[tid], self.lq_id_w);
                st.rar_full && !is_oldest
            }
            C_RAW => {
                let vis_ok =
                    types::pure::is_not_before(st.visibility[tid], e.uop.sq_snap, self.vsq_id_w);
                st.raw_full && !vis_ok
            }
            C_DM => false,
            _ => true,
        }
    }

    // ---- CalleeIfcCL (LRQ §1.1) ----

    /// Combined partial-accept birth edge (LRQ §3.1, §3.8).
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
        // Refused tail = generation held by `free_count == 0`
        // for those threads (§3.9 stalled-thread event). The
        // sources hold and re-present (§3.1, §3.8), so a
        // persistent jam re-presents the refusal every cycle
        // until detection fires or a slot frees.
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

        /// LRQ residency query (DEV2-S4): true while any entry
    /// for `(tid, lq_pos)` is allocated, echo-held entries
    /// included. Parent squash delivers the vacuous
    /// `lq_free_edge` only when this reads false.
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

    /// Any-resident query for the TLBI sync condition
    /// (Block §6.7): true while the tid holds any LRQ entry.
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

    /// AMO STD accept mark (Parent section 3.7): the
    /// entry whose pair identity matches takes
    /// amo_std_done, clearing its C_ST STD arm.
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

    // ---- COMMIT: LRQ §4 intra-pass order (0 -> 1 -> 2 -> 3 -> 4 -> 5 -> 6) ----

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

        // Reset per-pass newly-ready guard before Step (0).
        let mut i = 0;
        while i < LRQ_SZ {
            self.entries[i].newly_ready_this_pass = false;
            i += 1;
        }

        for (tid, vsq_id) in self.pending_amo_std.drain() {
            let mut i = 0;
            while i < LRQ_SZ {
                let e = self.entries[i];
                if e.allocated
                    && e.uop.tid == tid
                    && e.uop.is_amo_half
                    && e.uop.amo_sq_phys_idx == vsq_id
                {
                    self.entries[i].uop.amo_std_done = true;
                }
                i += 1;
            }
        }

        // ---- Step (0): Head-of-pass events ----
        // Echo sets/clears, write_resolved_addr, C_TM hint pulses, mdp_wakeup, commit_retire.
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
                        // Divert to commit-gated pending state; selectable from next pass (LRQ §3.3, §4).
                        self.entries[it.lrq_idx].scheduled = false;
                        self.entries[it.lrq_idx].blocking = false;
                        self.entries[it.lrq_idx].newly_ready_this_pass = true;
                    }
                }
                k += 1;
            }
        }
        if let Some(tw) = self.pending_tlb_wake.try_consume() {
            let mut k = 0;
            while k < tw.len {
                let it = tw.items[k];
                if it.valid && (it.tlb_hint as usize) < LRQ_SZ {
                    let idx = it.tlb_hint as usize;
                    if self.entries[idx].allocated
                        && self.entries[idx].cause == C_TM
                        && self.entries[idx].tlb_hint_id == it.tlb_hint
                    {
                        self.entries[idx].blocking = false;
                        self.entries[idx].newly_ready_this_pass = true;
                        if it.walk_fault.fault_valid {
                            self.entries[idx].walk_fault = it.walk_fault;
                        }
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

        // ---- Step (1): Kills and frees (squash_cancel, replay_kill, post-echo frees) ----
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
            // Clear covering breaker_pending (LRQ §3.5).
            if self.breaker_pending_valid
                && self.breaker_pending_tid == sq.tid
                && types::pure::is_not_before(self.breaker_pending_lq_idx, sq.lq_snap, self.lq_id_w)
            {
                self.breaker_pending_valid = false;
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
                    self.entries[e_i].scheduled = false;
                    self.entries[e_i].pass_in_flight = false;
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
                if e.allocated && e.uop.tid == rk.tid && e.uop.lq_idx == rk.lq_idx {
                    let in_flight = e.scheduled || e.pass_in_flight;
                    self.entries[e_i].cause = C_KILLED;
                    self.entries[e_i].scheduled = false;
                    self.entries[e_i].pass_in_flight = false;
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

        // Physical free of C_KILLED or C_DONE entries whose echo holds are both clear.
        let mut e_i = 0;
        while e_i < LRQ_SZ {
            let e = self.entries[e_i];
            if e.allocated
                && (e.cause == C_KILLED || e.cause == C_DONE)
                && !e.echo_pending
                && !e.tlb_echo_pending
            {
                let tid = e.uop.tid;
                let lq_pos = e.uop.lq_pos;
                self.entries[e_i].allocated = false;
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
                            // Complete: free immediately unless echo_pending holds it as C_DONE.
                            if self.entries[it.lrq_idx].echo_pending
                                || self.entries[it.lrq_idx].tlb_echo_pending
                            {
                                self.entries[it.lrq_idx].cause = C_DONE;
                            } else {
                                let tid = e.uop.tid;
                                let lq_pos = e.uop.lq_pos;
                                self.entries[it.lrq_idx].allocated = false;
                                free_mask = lq_support::pure::mask_set(free_mask, it.lrq_idx);
                                if freed_lqs_len < 128 {
                                    freed_lqs[freed_lqs_len] = LrqFreeEdgeItem { tid, lq_pos };
                                    freed_lqs_len += 1;
                                }
                            }
                        } else {
                            // Replay reuse: rewrite cause, block_ref, tlb_hint_id, initial blocking.
                            self.entries[it.lrq_idx].cause = it.cause;
                            self.entries[it.lrq_idx].block_ref = it.block_ref;
                            self.entries[it.lrq_idx].uop.block_ref_is_strict =
                                it.block_ref_is_strict;
                            if it.cause == C_TM {
                                self.entries[it.lrq_idx].tlb_hint_id = it.lrq_idx as u32;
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

        // Emit lq_free_edge for each (tid, lq_pos) that has no remaining allocated LRQ entries.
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
            // Merge behind an unsent staged batch, never
            // overwrite it (DEV2-S4 echo hold: a lost edge
            // wedges the VLQ hole).
            let mut f_i = 0;
            while f_i < fe_out.len {
                assert!(
                    self.staged_free_edge.len < 128,
                    "LRQ free-edge staged overflow: edge would be lost"
                );
                let at = self.staged_free_edge.len;
                self.staged_free_edge.items[at] = fe_out.items[f_i];
                self.staged_free_edge.len += 1;
                f_i += 1;
            }
        }
        if kill_out.len > 0 {
            self.staged_kill = kill_out;
        }

        // ---- Step (3): Blocking evaluation (frontier poll; newly cleared waits until next pass) ----
        let mut e_i = 0;
        while e_i < LRQ_SZ {
            let e = self.entries[e_i];
            if e.allocated && e.blocking && e.cause != C_TM && e.cause != C_KILLED && e.cause != C_DONE
            {
                if !self.eval_cause_blocking(e, st, e_i) {
                    self.entries[e_i].blocking = false;
                    self.entries[e_i].newly_ready_this_pass = true;
                }
            }
            e_i += 1;
        }

        // ---- Step (4): Banked selection -> reissue_out (LRQ §3.3) ----
        let mut reissue_out = LRQ_REISSUE_OUT_EMPTY;
        let mut bank = 0;
        while bank < LOAD_PORTS {
            // Stage 1: per-thread oldest candidate in this bank.
            let mut best_valid = [false; NT];
            let mut best_idx = [0usize; NT];
            let mut idx = bank;
            while idx < LRQ_SZ {
                let e = self.entries[idx];
                let ready_gated = e.cause == C_DM && !st.dcache_load_pa_rdy[bank];
                let head_gated = self.is_commit_gated_entry(e, st);
                let cand = e.allocated
                    && !e.scheduled
                    && !e.blocking
                    && !e.pass_in_flight
                    && !head_gated
                    && !ready_gated
                    && e.cause != C_KILLED
                    && e.cause != C_DONE
                    && !e.newly_ready_this_pass;
                if cand {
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
                idx += LOAD_PORTS;
            }

            // Stage 2: work-conserving cross-thread round-robin starting after rr_last_served[bank].
            let mut picked_tid = NT;
            let mut step = 1;
            while step <= NT {
                let t = (self.rr_last_served[bank] + step) % NT;
                if best_valid[t] {
                    picked_tid = t;
                    break;
                }
                step += 1;
            }

            if picked_tid < NT {
                let win_idx = best_idx[picked_tid];
                self.rr_last_served[bank] = picked_tid;
                self.entries[win_idx].pass_in_flight = true;
                let w = self.entries[win_idx];
                reissue_out.items[bank] = LrqReissueItem {
                    valid: true,
                    bank,
                    tid: w.uop.tid,
                    lrq_idx: win_idx,
                    uop: w.uop,
                    resolved_addr: w.resolved_addr,
                    memory_type: w.memory_type,
                    mb_index: w.mb_index,
                    mb_valid: w.mb_valid,
                    cluster_id: w.cluster_id,
                    iq_local_id: w.iq_local_id,
                    walk_fault: w.walk_fault,
                    committed: w.committed,
                    commit_priv: w.commit_priv,
                    release_owed: w.release_owed,
                };
            }
            bank += 1;
        }
        self.staged_reissue = reissue_out;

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
                        cause: it.cause,
                        blocking: false,
                        block_ref: it.block_ref,
                        tlb_hint_id: if it.already_replay && it.cause == C_TM {
                            slot as u32
                        } else {
                            LRQ_HINT_NONE
                        },
                        walk_fault: FAULT_NONE,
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

        // ---- Step (5b): §3.9 LRQ-full squash-breaker detection ----
        // Consumed every pass, fired or not: the bitmap names
        // this cycle's refused generation only.
        let gen_stalled = self
            .pending_gen_stalled
            .try_consume()
            .unwrap_or([false; NT]);
        if !self.breaker_pending_valid
            && lq_support::pure::fl_free_count(&self.free_list) == 0
        {
            let mut fired = false;
            let mut step = 1;
            while step <= NT && !fired {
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

                    // Class 2: oldest blocking waiter not at rob_head (excludes C_DM).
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
                        self.breaker_last_victim = t;
                        self.breaker_pending_valid = true;
                        self.breaker_pending_tid = t;
                        self.breaker_pending_rob_idx = v.uop.rob_idx;
                        self.breaker_pending_lq_idx = v.uop.lq_idx;
                        self.staged_breaker = LrqBreakerOut {
                            valid: true,
                            tid: t,
                            rob_idx: v.uop.rob_idx,
                            sre_id: v.uop.sre_id,
                            lq_idx: v.uop.lq_idx,
                        };
                        fired = true;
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
