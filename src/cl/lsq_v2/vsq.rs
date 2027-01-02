//! LSQv2_VirtualStoreQueue (VSQ) — per-uop store program-order ledger and
//! barrier placeholders (`docs/spec/block/LSQv2_VirtualStoreQueue_SubBlock_Spec.md`).
//!
//! Static partitioning: `VSQ_SZ` total entries partitioned into `NT` partitions
//! of `VSQ_SZ / NT` entries each. `enq_ptr`, `retire_ptr`, and `dealloc_ptr`
//! are monotone extended `u64` counters; `VSQIdW = ceil_log2(VSQ_SZ / NT) + 2`.

use crate::cl::lsq_v2::config::{
    MAX_DATA_UOPS, MAX_FLOW_NUM, STORE_ADDR_PORTS, STORE_INSERT_PORTS, UOP_NUM_MAX, VSQ_WALK_CHUNK,
};
use crate::cl::lsq_v2::types;
use crate::cl::types::{FaultInfo, FAULT_NONE};
use ratchet::{
    cl_component, cl_impl, probe, Caller, ClTrace, Next, Pending, PendingBatch, ProbeState, ProbeVal};

pub const VSQ_LINK_NONE: u32 = u32::MAX;
pub const VSQ_EXEC_MAX: usize = 5;
pub const VSQ_RETIRE_HEADS_MAX: usize = 8;
pub const VSQ_CAN_WB_MAX: usize = 16;
pub const VSQ_FREE_NOTIFY_MAX: usize = 16;

/// Per-uop fault record latched by `set_executed` (VSQ §1.1, §2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct VsqFaultRec {
    pub valid: bool,
    pub elem: u16,
    pub fault_info: FaultInfo,
}

pub const VSQ_FAULT_NONE: VsqFaultRec = VsqFaultRec {
    valid: false,
    elem: 0,
    fault_info: FAULT_NONE,
};

impl Default for VsqFaultRec {
    fn default() -> Self {
        VSQ_FAULT_NONE
    }
}

/// One VSQ entry (22-field carve per VSQ §2, §3.1 #2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct VsqEntry {
    // 12 admission fields (written at enq_alloc):
    pub allocated: bool,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub ns_ls_elem: u8,
    pub barrier: bool,
    pub is_fence: bool,
    pub is_sc: bool,
    pub is_atomic: bool,
    pub amo_op: u8,
    pub amo_pair_lq_idx: u32,
    pub force_virt: bool,
    pub chunk_idx: u8,
    pub sew: u8,
    pub ordered: bool,
    pub nf: u8,
    pub fence_need_ld: bool,
    pub fence_need_st: bool,
    pub dest_phys_reg: usize,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    /// Rl gate latch (section 3.6 rule 7): release bit and
    /// dispatch load-allocation frontier, latched at
    /// enq_alloc; PSQ section 3.5 owns the drain gate.
    pub is_release: bool,
    pub lq_snap: u32,

    // 10 lifecycle fields (cleared at enq_alloc):
    pub barrier_processed: bool,
    pub can_wb: bool,
    pub executed: bool,
    pub fault: bool,
    pub link_head: u32,
    pub marked: bool,
    pub retired: bool,
    pub resp_pending: bool,
    pub resp_sealed: bool,
    pub validated: bool,
    pub sc_verdict_pending: bool,
    pub dest_release_pending: bool,

    // Internal FREE/DEALLOC trigger (a)/(b) tracking (cleared at enq_alloc):
    pub drained_armed: bool,
    pub zero_participation: bool,
}

pub const VSQ_ENTRY_EMPTY: VsqEntry = VsqEntry {
    allocated: false,
    rob_idx: 0,
    uop_idx: 0,
    ns_ls_elem: 0,
    barrier: false,
    is_fence: false,
    is_sc: false,
    is_atomic: false,
    amo_op: 0,
    amo_pair_lq_idx: 0,
    force_virt: false,
    chunk_idx: 0,
    sew: 0,
    ordered: false,
    nf: 0,
    fence_need_ld: false,
    fence_need_st: false,
    dest_phys_reg: 0,
    cluster_id: 0,
    iq_local_id: 0,
    is_release: false,
    lq_snap: 0,
    barrier_processed: false,
    can_wb: false,
    executed: false,
    fault: false,
    link_head: VSQ_LINK_NONE,
    marked: false,
    retired: false,
    resp_pending: false,
    resp_sealed: false,
    validated: false,
    sc_verdict_pending: false,
    dest_release_pending: false,
    drained_armed: false,
    zero_participation: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqEnqItem {
    pub tid: usize,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub ns_ls_elem: u8,
    pub barrier: bool,
    /// True for FENCE placeholder (requires `resp_frontier` past it to free);
    /// false for aq-load placeholder or normal store.
    pub is_fence: bool,
    pub is_sc: bool,
    pub is_atomic: bool,
    pub amo_op: u8,
    pub amo_pair_lq_idx: u32,
    pub force_virt: bool,
    pub chunk_idx: u8,
    pub sew: u8,
    pub ordered: bool,
    pub nf: u8,
    pub fence_need_ld: bool,
    pub fence_need_st: bool,
    pub dest_phys_reg: usize,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub is_release: bool,
    pub lq_snap: u32,
}

pub const VSQ_ENQ_ITEM_EMPTY: VsqEnqItem = VsqEnqItem {
    tid: 0,
    rob_idx: 0,
    uop_idx: 0,
    ns_ls_elem: 0,
    barrier: false,
    is_fence: false,
    is_sc: false,
    is_atomic: false,
    amo_op: 0,
    amo_pair_lq_idx: 0,
    force_virt: false,
    chunk_idx: 0,
    sew: 0,
    ordered: false,
    nf: 0,
    fence_need_ld: false,
    fence_need_st: false,
    dest_phys_reg: 0,
    cluster_id: 0,
    iq_local_id: 0,
    is_release: false,
    lq_snap: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqFaultDetail {
    pub valid: bool,
    pub vsq_pos: u64,
    pub rob_idx: u32,
    pub elem: u16,
    pub fault_info: FaultInfo,
}

pub const VSQ_FAULT_DETAIL_EMPTY: VsqFaultDetail = VsqFaultDetail {
    valid: false,
    vsq_pos: 0,
    rob_idx: 0,
    elem: 0,
    fault_info: FAULT_NONE,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqFenceHold {
    pub valid: bool,
    pub vsq_id: u32,
    pub vsq_pos: u64,
    pub lq_snap: u32,
    pub need_ld: bool,
    pub need_st: bool,
}

pub const VSQ_FENCE_HOLD_EMPTY: VsqFenceHold = VsqFenceHold {
    valid: false,
    vsq_id: 0,
    vsq_pos: 0,
    lq_snap: 0,
    need_ld: false,
    need_st: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqChunkAuth {
    pub valid: bool,
    pub base_pos: u64,
    pub nf: u8,
}

pub const VSQ_CHUNK_AUTH_EMPTY: VsqChunkAuth = VsqChunkAuth {
    valid: false,
    base_pos: 0,
    nf: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqMarkedRange {
    pub valid: bool,
    pub start_pos: u64,
    pub end_pos: u64,
}

pub const VSQ_MARKED_RANGE_EMPTY: VsqMarkedRange = VsqMarkedRange {
    valid: false,
    start_pos: 0,
    end_pos: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqChunkValidated {
    pub valid: bool,
    pub base_pos: u64,
    pub count: usize,
    pub fault_mask: u8,
}

pub const VSQ_CHUNK_VALIDATED_NONE: VsqChunkValidated = VsqChunkValidated {
    valid: false,
    base_pos: 0,
    count: 0,
    fault_mask: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqSetValidatedReq {
    pub tid: usize,
    pub chunk: VsqChunkValidated,
    pub scalar_len: usize,
    pub scalar_pos: [u64; STORE_ADDR_PORTS],
    pub scalar_fault: [bool; STORE_ADDR_PORTS],
    /// Optional oldest fault detail offer from validation probe (VSQ §1.1, §2).
    pub fault_detail_valid: bool,
    pub fault_pos: u64,
    pub fault_elem: u16,
    pub fault_info: FaultInfo,
}

/// Result of VSQ ROB-keyed / SC-pending lookup for Parent nonSpecInstReady & SC verdict poll (S2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqRobLookupResp {
    pub found: bool,
    pub pos: u64,
    pub vsq_id: u32,
    pub rob_idx: u32,
    pub ns_ls_elem: u8,
    pub barrier: bool,
    pub is_fence: bool,
    pub is_sc: bool,
    pub is_atomic: bool,
    pub amo_op: u8,
    pub dest_phys_reg: usize,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub barrier_processed: bool,
    pub sc_verdict_pending: bool,
    pub executed: bool,
    pub dest_release_pending: bool,
}

pub const VSQ_ROB_LOOKUP_EMPTY: VsqRobLookupResp = VsqRobLookupResp {
    found: false,
    pos: 0,
    vsq_id: 0,
    rob_idx: 0,
    ns_ls_elem: 0,
    barrier: false,
    is_fence: false,
    is_sc: false,
    is_atomic: false,
    amo_op: 0,
    dest_phys_reg: 0,
    cluster_id: 0,
    iq_local_id: 0,
    barrier_processed: false,
    sc_verdict_pending: false,
    executed: false,
    dest_release_pending: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqEnqAllocReq {
    pub tid: usize,
    pub len: usize,
    pub items: [VsqEnqItem; STORE_INSERT_PORTS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqEnqAllocResp {
    pub accepted: bool,
    pub len: usize,
    pub vsq_ids: [u32; STORE_INSERT_PORTS],
    pub positions: [u64; STORE_INSERT_PORTS],
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct VsqRetireWalkReq {
    pub tid: usize,
    pub youngest_seqnum: ProbeVal<u64>,
    /// Advisory assertion watermark (`-1` is a hard raise per VSQ §1.1).
    pub retire_pos: i64,
    /// Retiring head ROB indices for this cycle (at most commit width).
    pub rob_head_len: usize,
    pub rob_heads: [u32; VSQ_RETIRE_HEADS_MAX],
    /// Parent-published `retire_ready` frontier (monotone extended position).
    pub retire_ready_pos: u64,
    /// Parent-published `resp_frontier` (monotone extended position, for FENCE).
    pub resp_frontier_pos: u64,
    /// ROB-head key for the trap/head grant (VSQ §3.2
    /// #1b/#3); 0 when no head is published.
    pub rob_head: u32,
    /// Oldest NSQ-parked sibling position (head-grant
    /// blocked uop), or `u64::MAX` when none is blocked.
    pub blocked_pos: u64,
    /// Parent-published `data_ready` hold position
    /// (trap-grant data condition, PSQ §3.4).
    pub data_ready_pos: u64,
    /// Parent-published `ld_wb_pos` for FENCE `need_ld` release (VSQ §3.6 rule 8).
    pub ld_wb_pos: u64,
}

pub const VSQ_RETIRE_WALK_EMPTY: VsqRetireWalkReq = VsqRetireWalkReq {
    tid: 0,
    youngest_seqnum: ProbeVal::new(0),
    retire_pos: 0,
    rob_head_len: 0,
    rob_heads: [0; VSQ_RETIRE_HEADS_MAX],
    retire_ready_pos: 0,
    resp_frontier_pos: 0,
    rob_head: 0,
    blocked_pos: u64::MAX,
    data_ready_pos: 0,
    ld_wb_pos: u64::MAX,
};

/// Barrier hold positions for the Parent frontier fold
/// (PSQ §3.8): oldest live unmarked entry in each arm,
/// or `u64::MAX` when the arm holds nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqBarrierHold {
    /// Oldest barrier entry with `barrier_processed` clear
    /// (st_addr_ready / visibility hold).
    pub bp_pos: u64,
    /// Oldest barrier placeholder with
    /// `barrier_processed` clear (drain hold).
    pub placeholder_pos: u64,
    /// Oldest FENCE placeholder `resp_frontier` has not
    /// passed (drain / visibility fence arm).
    pub fence_resp_pos: u64,
}

/// One NC SC held dest (Parent §3.4 `nc_sc_held_dests`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqHeldDest {
    pub valid: bool,
    pub pos: u64,
    pub dest_phys_reg: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqHeldDests {
    pub len: usize,
    pub items: [VsqHeldDest; 4],
}

pub const VSQ_HELD_DESTS_EMPTY: VsqHeldDests = VsqHeldDests {
    len: 0,
    items: [VsqHeldDest {
        valid: false,
        pos: 0,
        dest_phys_reg: 0,
    }; 4],
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqCancelAfterReq {
    pub tid: usize,
    pub boundary_rob_idx: u32,
    pub vsq_snap: u64,
    pub include: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqEntryRef {
    pub tid: usize,
    pub pos: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqExecItem {
    pub tid: usize,
    pub pos: u64,
    pub uop_idx: u8,
    pub zero_participation: bool,
    pub fault: VsqFaultRec,
}

pub const VSQ_EXEC_ITEM_EMPTY: VsqExecItem = VsqExecItem {
    tid: 0,
    pos: 0,
    uop_idx: 0,
    zero_participation: false,
    fault: VSQ_FAULT_NONE,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqSetExecutedReq {
    pub tid: usize,
    pub len: usize,
    pub items: [VsqExecItem; VSQ_EXEC_MAX],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqLinkUpdateReq {
    pub tid: usize,
    pub pos: u64,
    pub link_head: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqRecoveringReq {
    pub tid: usize,
    pub recovering: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct VsqGrantReq {
    pub tid: usize,
    pub len: usize,
    pub positions: [u64; UOP_NUM_MAX],
}

impl Default for VsqGrantReq {
    fn default() -> Self {
        Self {
            tid: 0,
            len: 0,
            positions: [0; UOP_NUM_MAX],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqSetCanWbReq {
    pub tid: usize,
    pub len: usize,
    pub vsq_ids: [u32; VSQ_CAN_WB_MAX],
    pub positions: [u64; VSQ_CAN_WB_MAX],
}

pub const VSQ_SET_CAN_WB_EMPTY: VsqSetCanWbReq = VsqSetCanWbReq {
    tid: 0,
    len: 0,
    vsq_ids: [0; VSQ_CAN_WB_MAX],
    positions: [0; VSQ_CAN_WB_MAX],
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqRedirectCleanReq {
    pub valid: bool,
    pub tid: usize,
    pub boundary_rob_idx: u32,
    pub vsq_snap: u64,
    pub include: bool,
}

pub const VSQ_REDIRECT_CLEAN_EMPTY: VsqRedirectCleanReq = VsqRedirectCleanReq {
    valid: false,
    tid: 0,
    boundary_rob_idx: 0,
    vsq_snap: 0,
    include: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqFreeNotifyItem {
    pub tid: usize,
    pub vsq_id: u32,
    pub pos: u64,
    pub rob_idx: u32,
    /// AMO store half (DEV2-S4 W38): the free edge releases
    /// the paired load half's `amo_hold`.
    pub is_atomic: bool,
    pub amo_pair_lq_idx: u32,
}

pub const VSQ_FREE_NOTIFY_ITEM_EMPTY: VsqFreeNotifyItem = VsqFreeNotifyItem {
    tid: 0,
    vsq_id: 0,
    pos: 0,
    rob_idx: 0,
    is_atomic: false,
    amo_pair_lq_idx: 0,
};

/// Consumed commit heads (DEV2-S4): rob heads the retire
/// walk / grant / marked skip consumed this pass. Parent
/// clears its latched heads on this edge, so a recycled
/// rob_idx never inherits a stale head.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqConsumedHeadsReq {
    pub tid: usize,
    pub len: usize,
    pub rob_heads: [u32; 16],
}

pub const VSQ_CONSUMED_HEADS_EMPTY: VsqConsumedHeadsReq = VsqConsumedHeadsReq {
    tid: 0,
    len: 0,
    rob_heads: [0; 16],
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqFreeNotifyReq {
    pub len: usize,
    pub items: [VsqFreeNotifyItem; VSQ_FREE_NOTIFY_MAX],
}

pub const VSQ_FREE_NOTIFY_EMPTY: VsqFreeNotifyReq = VsqFreeNotifyReq {
    len: 0,
    items: [VSQ_FREE_NOTIFY_ITEM_EMPTY; VSQ_FREE_NOTIFY_MAX],
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqIdLookupReq {
    pub tid: usize,
    pub rob_idx: u32,
    pub uop_idx: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqIdLookupResp {
    pub found: bool,
    pub vsq_id: u32,
    pub pos: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VsqAgeQuery {
    pub a: u32,
    pub b: u32,
}

/// Pure helpers for VSQ trap `vstart` computation (VSQ §3.2 #3).
#[ratchet::cl_pure]
pub mod pure {
    use crate::cl::lsq_v2::config::VLEN;

    /// Whole-array stateful-probe update helpers (probe! targets are
    /// whole fields; per-thread element updates fold through here).
    pub fn arr_inc_u64<const NT: usize>(mut a: [u64; NT], i: usize) -> [u64; NT] {
        a[i] = a[i].wrapping_add(1);
        a
    }

    pub fn arr_set_usize<const NT: usize>(mut a: [usize; NT], i: usize, v: usize) -> [usize; NT] {
        a[i] = v;
        a
    }

    /// Compute store trap `vstart = max(incoming_vstart, chunk_idx * (VLEN / data_bits))` (VSQ §3.2 #3, LSQ-72).
    pub fn store_trap_vstart_floor(incoming_vstart: u16, chunk_idx: u8, data_bits: u8) -> u16 {
        assert!(
            data_bits == 8 || data_bits == 16 || data_bits == 32 || data_bits == 64,
            "VSQ store_trap_vstart: invalid data_bits"
        );
        let chunk_base = (chunk_idx as u16) * ((VLEN / (data_bits as usize)) as u16);
        if incoming_vstart > chunk_base {
            incoming_vstart
        } else {
            chunk_base
        }
    }

    /// Compute store trap `vstart = chunk_idx * (VLEN / sew)` (VSQ §3.2 #3).
    pub fn store_trap_vstart(chunk_idx: u8, sew: u8) -> u16 {
        store_trap_vstart_floor(0, chunk_idx, sew)
    }
}

/// VirtualStoreQueueCL: `VSQ_SZ` total entries statically partitioned across `NT` threads.
#[cl_component]
pub struct VirtualStoreQueueCL<const VSQ_SZ: usize = 32, const NT: usize = 1> {
    #[state(default = [VSQ_ENTRY_EMPTY; VSQ_SZ])]
    pub entries: [VsqEntry; VSQ_SZ],
    #[state(default = [0; NT])]
    pub enq_ptr: [u64; NT],
    #[state(default = [0; NT])]
    pub retire_ptr: [u64; NT],
    #[state(default = [0; NT])]
    pub dealloc_ptr: [u64; NT],
    #[state(default = [false; NT])]
    pub recovering: [bool; NT],
    #[state(default = [0; NT])]
    pub last_resp_frontier: [u64; NT],
    #[state(default = [VSQ_FAULT_DETAIL_EMPTY; NT])]
    pub state_fault_detail: [VsqFaultDetail; NT],
    #[state(default = [VSQ_FENCE_HOLD_EMPTY; NT])]
    pub state_fence_hold: [VsqFenceHold; NT],
    #[state(default = [VSQ_CHUNK_AUTH_EMPTY; NT])]
    pub state_chunk_auth: [VsqChunkAuth; NT],
    #[state(default = [VSQ_MARKED_RANGE_EMPTY; NT])]
    pub state_marked_range: [VsqMarkedRange; NT],

    // Observability counters (VSQ §3.4).
    #[probe(state, layer = "perf", default = [0; NT])]
    pub retire_per_cycle: ProbeState<[usize; NT]>,
    #[probe(state, layer = "perf", default = [0; NT])]
    pub dealloc_per_cycle: ProbeState<[usize; NT]>,
    #[probe(state, layer = "perf", default = [0; NT])]
    pub cancel_count_total: ProbeState<[u64; NT]>,
    #[probe(state, layer = "perf", default = [0; NT])]
    pub retire_hold_check_pending: ProbeState<[u64; NT]>,

    // Staged outbound notifications committed in #[commit] and fired in #[once].
    #[state(default = VSQ_SET_CAN_WB_EMPTY)]
    staged_can_wb: VsqSetCanWbReq,
    #[next]
    staged_can_wb_next: Next<VsqSetCanWbReq>,
    #[state(default = VSQ_REDIRECT_CLEAN_EMPTY)]
    staged_redirect: VsqRedirectCleanReq,
    #[next]
    staged_redirect_next: Next<VsqRedirectCleanReq>,
    // Skid queues behind the staged emit slots (DEV2 (5)):
    // a producer batch never overwrites an unsent staged
    // batch; it skids here and refills the slot on drain.
    #[state(default = [VSQ_SET_CAN_WB_EMPTY; 4])]
    skid_can_wb: [VsqSetCanWbReq; 4],
    #[state(default = 0)]
    skid_can_wb_len: usize,
    #[state(default = [VSQ_REDIRECT_CLEAN_EMPTY; 4])]
    skid_redirect: [VsqRedirectCleanReq; 4],
    #[state(default = 0)]
    skid_redirect_len: usize,
    #[state(default = VSQ_FREE_NOTIFY_EMPTY)]
    staged_free_notify: VsqFreeNotifyReq,
    #[next]
    staged_free_notify_next: Next<VsqFreeNotifyReq>,
    #[state(default = VSQ_CONSUMED_HEADS_EMPTY)]
    staged_consumed: VsqConsumedHeadsReq,
    #[next]
    staged_consumed_next: Next<VsqConsumedHeadsReq>,
    #[state(default = [VSQ_CONSUMED_HEADS_EMPTY; 4])]
    skid_consumed: [VsqConsumedHeadsReq; 4],
    #[state(default = 0)]
    skid_consumed_len: usize,

    // Layer-1 buffered callee inputs.
    #[pending]
    pending_enq: PendingBatch<VsqEnqAllocReq, 4>,
    #[pending]
    pending_retire: PendingBatch<VsqRetireWalkReq, 4>,
    #[pending]
    pending_cancel: Pending<VsqCancelAfterReq>,
    #[pending]
    pending_exec: Pending<VsqSetExecutedReq>,
    #[pending]
    pending_barrier_proc: PendingBatch<VsqEntryRef, 4>,
    #[pending]
    pending_sc_pend_set: PendingBatch<VsqEntryRef, 4>,
    #[pending]
    pending_sc_pend_clr: PendingBatch<VsqEntryRef, 4>,
    #[pending]
    pending_dest_rel_mark: PendingBatch<VsqEntryRef, 4>,
    #[pending]
    pending_resp_set: PendingBatch<VsqEntryRef, 4>,
    #[pending]
    pending_resp_clr: PendingBatch<VsqEntryRef, 8>,
    #[pending]
    pending_uop_drained: PendingBatch<VsqEntryRef, 8>,
    #[pending]
    pending_link_update: PendingBatch<VsqLinkUpdateReq, 8>,
    #[pending]
    pending_grant: Pending<VsqGrantReq>,
    #[pending]
    pending_recovering: PendingBatch<VsqRecoveringReq, 4>,
    #[pending]
    pending_validated: PendingBatch<VsqSetValidatedReq, 4>,

    // Outbound callers (VSQ §1.2, §3.2).
    #[caller]
    pub out_set_can_wb: Caller<VsqSetCanWbReq, ()>,
    #[caller]
    pub out_redirect_clean: Caller<VsqRedirectCleanReq, ()>,
    #[caller]
    pub out_free_notify: Caller<VsqFreeNotifyReq, ()>,
    #[caller]
    pub out_consumed_heads: Caller<VsqConsumedHeadsReq, ()>,
}

impl<const VSQ_SZ: usize, const NT: usize> VirtualStoreQueueCL<VSQ_SZ, NT> {
    pub fn construct() -> Self {
        assert!(NT >= 1 && NT.is_power_of_two(), "VSQ: NT must be power of two");
        assert!(
            VSQ_SZ % NT == 0 && VSQ_SZ >= NT,
            "VSQ: VSQ_SZ ({VSQ_SZ}) must divide evenly by NT ({NT})"
        );
        Self::cl_new()
    }
}

#[cl_impl]
impl<const VSQ_SZ: usize, const NT: usize> VirtualStoreQueueCL<VSQ_SZ, NT> {
    fn pt(&self) -> usize {
        VSQ_SZ / NT
    }

    fn vsq_id_w(&self) -> u32 {
        (types::pure::ceil_log2(VSQ_SZ / NT) + 2) as u32
    }

    fn slot_idx(&self, tid: usize, pos: u64) -> usize {
        let pt = self.pt();
        tid * pt + ((pos as usize) % pt)
    }

    // ---- CalleeIfcCL (VSQ §1.1) ----

    #[callee]
    pub fn enq_alloc(&mut self, req: VsqEnqAllocReq) -> VsqEnqAllocResp {
        assert!(req.tid < NT, "VSQ::enq_alloc tid out of range");
        assert!(
            req.len <= STORE_INSERT_PORTS,
            "VSQ::enq_alloc len exceeds STORE_INSERT_PORTS"
        );
        let used = (self.enq_ptr[req.tid] - self.dealloc_ptr[req.tid]) as usize;
        let free = self.pt() - used;
        let mut has_fence = false;
        let mut fi = 0;
        while fi < req.len {
            if req.items[fi].is_fence {
                has_fence = true;
            }
            fi += 1;
        }
        if self.recovering[req.tid] || free < req.len || (has_fence && self.state_fence_hold[req.tid].valid) {
            return VsqEnqAllocResp {
                accepted: false,
                len: 0,
                vsq_ids: [0; STORE_INSERT_PORTS],
                positions: [0; STORE_INSERT_PORTS],
            };
        }
        let mut resp = VsqEnqAllocResp {
            accepted: true,
            len: req.len,
            vsq_ids: [0; STORE_INSERT_PORTS],
            positions: [0; STORE_INSERT_PORTS],
        };
        let base_pos = self.enq_ptr[req.tid];
        let w = self.vsq_id_w();
        let mut i = 0;
        while i < req.len {
            let item = req.items[i];
            assert!(item.tid == req.tid, "VSQ::enq_alloc element.tid != req.tid");
            assert!(
                (item.ns_ls_elem as usize) <= MAX_FLOW_NUM,
                "VSQ::enq_alloc nsLsElem exceeds MaxFlowNum"
            );
            if item.ns_ls_elem == 0 {
                assert!(item.barrier, "VSQ::enq_alloc nsLsElem==0 only allowed for placeholders");
            }
            let p = base_pos + i as u64;
            resp.positions[i] = p;
            resp.vsq_ids[i] = types::pure::age_key(p, w);
            i += 1;
        }
        if req.len > 0 {
            assert!(
            !self.pending_enq.is_full(),
            "VSQ::enq_alloc batch overflow: per-tid enq would be lost"
        );
        self.pending_enq.push(req);
        }
        resp
    }

    #[callee]
    pub fn retire_walk(&mut self, req: VsqRetireWalkReq) {
        assert!(req.tid < NT, "VSQ::retire_walk tid out of range");
        assert!(req.retire_pos >= 0, "VSQ::retire_walk retire_pos == -1 is a hard raise");
        self.pending_retire.push(req);
    }

    #[callee]
    pub fn cancel_after(&mut self, req: VsqCancelAfterReq) {
        assert!(req.tid < NT, "VSQ::cancel_after tid out of range");
        self.pending_cancel.set(req);
    }

    #[callee]
    pub fn set_executed(&mut self, req: VsqSetExecutedReq) {
        assert!(req.tid < NT, "VSQ::set_executed tid out of range");
        assert!(req.len <= VSQ_EXEC_MAX, "VSQ::set_executed len exceeds 5");
        self.pending_exec.set(req);
    }

    #[callee]
    pub fn set_barrier_processed(&mut self, req: VsqEntryRef) {
        assert!(req.tid < NT, "VSQ::set_barrier_processed tid out of range");
        self.pending_barrier_proc.push(req);
    }

    #[callee]
    pub fn set_sc_verdict_pending(&mut self, req: VsqEntryRef) {
        assert!(req.tid < NT, "VSQ::set_sc_verdict_pending tid out of range");
        self.pending_sc_pend_set.push(req);
    }

    #[callee]
    pub fn clear_sc_verdict_pending(&mut self, req: VsqEntryRef) {
        assert!(req.tid < NT, "VSQ::clear_sc_verdict_pending tid out of range");
        self.pending_sc_pend_clr.push(req);
    }

    #[callee]
    pub fn mark_dest_release_pending(&mut self, req: VsqEntryRef) {
        assert!(req.tid < NT, "VSQ::mark_dest_release_pending tid out of range");
        self.pending_dest_rel_mark.push(req);
    }

    #[callee]
    pub fn set_resp_pending(&mut self, req: VsqEntryRef) {
        assert!(req.tid < NT, "VSQ::set_resp_pending tid out of range");
        self.pending_resp_set.push(req);
    }

    #[callee]
    pub fn clear_resp_pending(&mut self, req: VsqEntryRef) {
        assert!(req.tid < NT, "VSQ::clear_resp_pending tid out of range");
        self.pending_resp_clr.push(req);
    }

    #[callee]
    pub fn uop_drained(&mut self, req: VsqEntryRef) {
        assert!(req.tid < NT, "VSQ::uop_drained tid out of range");
        self.pending_uop_drained.push(req);
    }

    #[callee]
    pub fn update_link_head(&mut self, req: VsqLinkUpdateReq) {
        assert!(req.tid < NT, "VSQ::update_link_head tid out of range");
        self.pending_link_update.push(req);
    }

    #[callee]
    pub fn apply_grant(&mut self, req: VsqGrantReq) {
        assert!(req.tid < NT, "VSQ::apply_grant tid out of range");
        assert!(req.len <= UOP_NUM_MAX, "VSQ::apply_grant len overflow");
        let _ = MAX_DATA_UOPS;
        self.pending_grant.set(req);
    }

    #[callee]
    pub fn set_recovering(&mut self, req: VsqRecoveringReq) {
        assert!(req.tid < NT, "VSQ::set_recovering tid out of range");
        self.pending_recovering.push(req);
    }

    #[callee]
    pub fn set_validated(&mut self, req: VsqSetValidatedReq) {
        assert!(req.tid < NT, "VSQ::set_validated tid out of range");
        self.pending_validated.push(req);
    }

    #[callee]
    pub fn fault_detail(&self, tid: usize) -> VsqFaultDetail {
        assert!(tid < NT, "VSQ::fault_detail tid out of range");
        self.state_fault_detail[tid]
    }

    #[callee]
    pub fn fence_hold(&self, tid: usize) -> VsqFenceHold {
        assert!(tid < NT, "VSQ::fence_hold tid out of range");
        self.state_fence_hold[tid]
    }

    #[callee]
    pub fn chunk_auth(&self, tid: usize) -> VsqChunkAuth {
        assert!(tid < NT, "VSQ::chunk_auth tid out of range");
        self.state_chunk_auth[tid]
    }

    #[callee]
    pub fn marked_range(&self, tid: usize) -> VsqMarkedRange {
        assert!(tid < NT, "VSQ::marked_range tid out of range");
        self.state_marked_range[tid]
    }

    // ---- Combinational reads (VSQ §1.3) ----

    #[callee]
    pub fn vsq_free(&self, tid: usize) -> usize {
        assert!(tid < NT, "VSQ::vsq_free tid out of range");
        let used = (self.enq_ptr[tid] - self.dealloc_ptr[tid]) as usize;
        self.pt() - used
    }

    #[callee]
    pub fn empty(&self, tid: usize) -> bool {
        assert!(tid < NT, "VSQ::empty tid out of range");
        self.enq_ptr[tid] == self.dealloc_ptr[tid]
    }

    #[callee]
    pub fn is_recovering(&self, tid: usize) -> bool {
        assert!(tid < NT, "VSQ::is_recovering tid out of range");
        self.recovering[tid]
    }

    #[callee]
    pub fn enq_pos(&self, tid: usize) -> u64 {
        assert!(tid < NT, "VSQ::enq_pos tid out of range");
        self.enq_ptr[tid]
    }

    #[callee]
    pub fn retire_pos_ptr(&self, tid: usize) -> u64 {
        assert!(tid < NT, "VSQ::retire_pos_ptr tid out of range");
        self.retire_ptr[tid]
    }

    #[callee]
    pub fn dealloc_pos_ptr(&self, tid: usize) -> u64 {
        assert!(tid < NT, "VSQ::dealloc_pos_ptr tid out of range");
        self.dealloc_ptr[tid]
    }

    /// Liveness gate (VSQ §3.3b): true iff entry is `allocated && !marked`.
    #[callee]
    pub fn entry_live(&self, req: VsqEntryRef) -> bool {
        assert!(req.tid < NT, "VSQ::entry_live tid out of range");
        if req.pos < self.dealloc_ptr[req.tid] || req.pos >= self.enq_ptr[req.tid] {
            return false;
        }
        let idx = self.slot_idx(req.tid, req.pos);
        self.entries[idx].allocated && !self.entries[idx].marked
    }

    /// `resp_frontier` position (PSQ §3.8): oldest live
    /// entry with `resp_pending` set, as the last passed
    /// position (`min - 1`, wrapping at 0); the enqueue tip
    /// minus one when no entry holds it. Parent publishes
    /// it and the retire walk latches it for the FENCE
    /// free gate.
    #[callee]
    pub fn resp_frontier_pos(&self, tid: usize) -> u64 {
        assert!(tid < NT, "VSQ::resp_frontier_pos tid out of range");
        let pt = self.pt();
        let mut p = self.dealloc_ptr[tid];
        while p < self.enq_ptr[tid] {
            let idx = tid * pt + ((p as usize) % pt);
            let e = self.entries[idx];
            if e.allocated && e.resp_pending {
                return p.wrapping_sub(1);
            }
            p += 1;
        }
        self.enq_ptr[tid].wrapping_sub(1)
    }

    /// Barrier hold scan (PSQ §3.8, VSQ §3.6): the Parent
    /// folds these positions into the published
    /// st_addr_ready / drain / visibility frontiers.
    #[callee]
    pub fn barrier_hold(&self, key: (usize, u64)) -> VsqBarrierHold {
        let (tid, resp_frontier_pos) = key;
        let mut hold = VsqBarrierHold {
            bp_pos: u64::MAX,
            placeholder_pos: u64::MAX,
            fence_resp_pos: u64::MAX,
        };
        if tid >= NT {
            return hold;
        }
        let pt = self.pt();
        let mut p = self.dealloc_ptr[tid];
        while p < self.enq_ptr[tid] {
            let idx = tid * pt + ((p as usize) % pt);
            let e = self.entries[idx];
            if e.allocated && !e.marked && e.barrier {
                if !e.barrier_processed {
                    if hold.bp_pos == u64::MAX {
                        hold.bp_pos = p;
                    }
                    if e.ns_ls_elem == 0 && hold.placeholder_pos == u64::MAX {
                        hold.placeholder_pos = p;
                    }
                }
                if e.is_fence && e.ns_ls_elem == 0 && resp_frontier_pos < p
                    && hold.fence_resp_pos == u64::MAX
                {
                    hold.fence_resp_pos = p;
                }
            }
            p += 1;
        }
        hold
    }

    /// NC SC held-dest list (Parent §3.4): unverdicted
    /// `sc_verdict_pending` entries and their dest regs,
    /// oldest first, capped at the batch width.
    #[callee]
    pub fn held_dests(&self, tid: usize) -> VsqHeldDests {
        let mut out = VSQ_HELD_DESTS_EMPTY;
        if tid >= NT {
            return out;
        }
        let pt = self.pt();
        let mut p = self.dealloc_ptr[tid];
        while p < self.enq_ptr[tid] && out.len < 4 {
            let idx = tid * pt + ((p as usize) % pt);
            let e = self.entries[idx];
            if e.allocated && !e.marked && e.sc_verdict_pending {
                out.items[out.len] = VsqHeldDest {
                    valid: true,
                    pos: p,
                    dest_phys_reg: e.dest_phys_reg,
                };
                out.len += 1;
            }
            p += 1;
        }
        out
    }

    #[callee]
    pub fn entry_read(&self, req: VsqEntryRef) -> VsqEntry {
        assert!(req.tid < NT, "VSQ::entry_read tid out of range");
        let idx = self.slot_idx(req.tid, req.pos);
        self.entries[idx]
    }

    /// Find live VSQ entry matching `(tid, rob_idx)` for `non_spec_inst_ready` & AMO pairing (S2).
    #[callee]
    pub fn find_by_rob(&self, key: (usize, u32)) -> VsqRobLookupResp {
        let (tid, rob_idx) = key;
        if tid >= NT {
            return VSQ_ROB_LOOKUP_EMPTY;
        }
        let w = self.vsq_id_w();
        let mut p = self.dealloc_ptr[tid];
        while p < self.enq_ptr[tid] {
            let idx = self.slot_idx(tid, p);
            let e = self.entries[idx];
            if e.allocated && !e.marked && e.rob_idx == rob_idx {
                return VsqRobLookupResp {
                    found: true,
                    pos: p,
                    vsq_id: types::pure::age_key(p, w),
                    rob_idx: e.rob_idx,
                    ns_ls_elem: e.ns_ls_elem,
                    barrier: e.barrier,
                    is_fence: e.is_fence,
                    is_sc: e.is_sc,
                    is_atomic: e.is_atomic,
                    amo_op: e.amo_op,
                    dest_phys_reg: e.dest_phys_reg,
                    cluster_id: e.cluster_id,
                    iq_local_id: e.iq_local_id,
                    barrier_processed: e.barrier_processed,
                    sc_verdict_pending: e.sc_verdict_pending,
                    executed: e.executed,
                    dest_release_pending: e.dest_release_pending,
                };
            }
            p = p.wrapping_add(1);
        }
        VSQ_ROB_LOOKUP_EMPTY
    }

    /// Return oldest live VSQ entry for `tid` with `sc_verdict_pending == true` (Parent §3.4, S2).
    #[callee]
    pub fn oldest_sc_pending(&self, tid: usize) -> VsqRobLookupResp {
        if tid >= NT {
            return VSQ_ROB_LOOKUP_EMPTY;
        }
        let w = self.vsq_id_w();
        let mut p = self.dealloc_ptr[tid];
        while p < self.enq_ptr[tid] {
            let idx = self.slot_idx(tid, p);
            let e = self.entries[idx];
            if e.allocated && !e.marked && e.sc_verdict_pending {
                return VsqRobLookupResp {
                    found: true,
                    pos: p,
                    vsq_id: types::pure::age_key(p, w),
                    rob_idx: e.rob_idx,
                    ns_ls_elem: e.ns_ls_elem,
                    barrier: e.barrier,
                    is_fence: e.is_fence,
                    is_sc: e.is_sc,
                    is_atomic: e.is_atomic,
                    amo_op: e.amo_op,
                    dest_phys_reg: e.dest_phys_reg,
                    cluster_id: e.cluster_id,
                    iq_local_id: e.iq_local_id,
                    barrier_processed: e.barrier_processed,
                    sc_verdict_pending: e.sc_verdict_pending,
                    executed: e.executed,
                    dest_release_pending: e.dest_release_pending,
                };
            }
            p = p.wrapping_add(1);
        }
        VSQ_ROB_LOOKUP_EMPTY
    }

    /// Combinational age relation `is_before(a, b)` over `VSQIdW` (VSQ §1.3).
    #[callee]
    pub fn age_matrix(&self, q: VsqAgeQuery) -> bool {
        types::pure::is_before(q.a, q.b, self.vsq_id_w())
    }

    /// Resolve `(tid, rob_idx, uop_idx) -> vsq_id` (VSQ §1.3).
    #[callee]
    pub fn vsq_id_of(&self, q: VsqIdLookupReq) -> VsqIdLookupResp {
        assert!(q.tid < NT, "VSQ::vsq_id_of tid out of range");
        let pt = self.pt();
        let w = self.vsq_id_w();
        let mut p = self.dealloc_ptr[q.tid];
        while p < self.enq_ptr[q.tid] {
            let idx = q.tid * pt + ((p as usize) % pt);
            let e = self.entries[idx];
            if e.allocated && !e.marked && e.rob_idx == q.rob_idx && e.uop_idx == q.uop_idx {
                return VsqIdLookupResp {
                    found: true,
                    vsq_id: types::pure::age_key(p, w),
                    pos: p,
                };
            }
            p += 1;
        }
        VsqIdLookupResp {
            found: false,
            vsq_id: 0,
            pos: 0,
        }
    }

    // ---- ONCE: emit staged outbound calls ----

    #[once]
    pub fn up_emit(&mut self) {
        if self.staged_can_wb.len > 0 {
            if self.out_set_can_wb.try_call(self.staged_can_wb).is_some() {
                self.staged_can_wb_next.set(VSQ_SET_CAN_WB_EMPTY);
            }
        }
        if self.staged_redirect.valid {
            if self.out_redirect_clean.try_call(self.staged_redirect).is_some() {
                self.staged_redirect_next.set(VSQ_REDIRECT_CLEAN_EMPTY);
            }
        }
        if self.staged_free_notify.len > 0 {
            if self.out_free_notify.try_call(self.staged_free_notify).is_some() {
                self.staged_free_notify_next.set(VSQ_FREE_NOTIFY_EMPTY);
            }
        }
        if self.staged_consumed.len > 0 {
            if self.out_consumed_heads.try_call(self.staged_consumed).is_some() {
                self.staged_consumed_next.set(VSQ_CONSUMED_HEADS_EMPTY);
            }
        }
    }

    // ---- COMMIT: intra-pass order (VSQ §4.1: 1 cancel -> 2 retire -> 2a dealloc -> 3 enq) ----

    #[commit]
    pub fn commit_state(&mut self) {
        // Refill emit slots drained by up_emit from the skids,
        // oldest first, before this cycle's producers stage.
        if self.staged_can_wb.len == 0 && self.skid_can_wb_len > 0 {
            self.staged_can_wb = self.skid_can_wb[0];
            let mut i = 1;
            while i < self.skid_can_wb_len {
                self.skid_can_wb[i - 1] = self.skid_can_wb[i];
                i += 1;
            }
            self.skid_can_wb_len -= 1;
        }
        if !self.staged_redirect.valid && self.skid_redirect_len > 0 {
            self.staged_redirect = self.skid_redirect[0];
            let mut i = 1;
            while i < self.skid_redirect_len {
                self.skid_redirect[i - 1] = self.skid_redirect[i];
                i += 1;
            }
            self.skid_redirect_len -= 1;
        }
        if self.staged_consumed.len == 0 && self.skid_consumed_len > 0 {
            self.staged_consumed = self.skid_consumed[0];
            let mut i = 1;
            while i < self.skid_consumed_len {
                self.skid_consumed[i - 1] = self.skid_consumed[i];
                i += 1;
            }
            self.skid_consumed_len -= 1;
        }
        let pt = self.pt();
        let w = self.vsq_id_w();

        probe!(self.retire_per_cycle = [0; NT]);
        probe!(self.dealloc_per_cycle = [0; NT]);

        // DEV2-S4 intra-pass order (VSQ §4.1): cancel,
        // retire, dealloc, enq. Walk-visible side updates
        // (executed, barrier, dest-release, link) apply
        // after enq and read next cycle (§4.2); dealloc-
        // pacing updates (resp/sc/drained) apply at step
        // 2a, which consumes this cycle's drained edge.
        // Consumed commit heads collect here and stage at
        // pass end (Parent latch clear, DEV2-S4).
        let mut consumed_rob = [[0u32; 64]; NT];
        let mut consumed_len = [0usize; NT];

        // Step 1: pending_cancel_after (one-cycle mark, forward-only, never touches canWB).
        let mut fresh_cancel_active = [false; NT];
        let mut fresh_cancel_start = [0u64; NT];
        let mut fresh_cancel_end = [0u64; NT];
        if let Some(c) = self.pending_cancel.try_consume() {
            let tid = c.tid;
            // Cancel safe arm (DEV2-S4): a boundary below
            // the retire pointer marks zero retired
            // entries; retired canWB entries are never
            // touched (VSQ §3.3). The canWB assert below
            // then guards only the unretired range.
            let start = if c.vsq_snap > self.retire_ptr[tid] {
                c.vsq_snap
            } else {
                self.retire_ptr[tid]
            };
            let end = self.enq_ptr[tid];
            if start < end {
                fresh_cancel_active[tid] = true;
                fresh_cancel_start[tid] = start;
                fresh_cancel_end[tid] = end;
                let mut p = start;
                while p < end {
                    let idx = tid * pt + ((p as usize) % pt);
                    assert!(
                        !self.entries[idx].can_wb,
                        "VSQ::cancel_after attempted to cancel a canWB entry (I4)"
                    );
                    if self.entries[idx].allocated && !self.entries[idx].marked {
                        self.entries[idx].marked = true;
                        probe!(
                            self.cancel_count_total =
                                pure::arr_inc_u64(self.cancel_count_total, tid)
                        );
                    }
                    p += 1;
                }
                let mr = self.state_marked_range[tid];
                if !mr.valid {
                    self.state_marked_range[tid] = VsqMarkedRange {
                        valid: true,
                        start_pos: start,
                        end_pos: end,
                    };
                } else if start <= mr.end_pos && end >= mr.start_pos {
                    self.state_marked_range[tid] = VsqMarkedRange {
                        valid: true,
                        start_pos: if start < mr.start_pos { start } else { mr.start_pos },
                        end_pos: if end > mr.end_pos { end } else { mr.end_pos },
                    };
                }
                if self.state_fault_detail[tid].valid && self.state_fault_detail[tid].vsq_pos >= start {
                    self.state_fault_detail[tid] = VSQ_FAULT_DETAIL_EMPTY;
                }
                if self.state_fence_hold[tid].valid && self.state_fence_hold[tid].vsq_pos >= start {
                    self.state_fence_hold[tid] = VSQ_FENCE_HOLD_EMPTY;
                }
            }
            // Stage, never overwrite an unsent redirect (DEV2 (5)).
            {
                let req = VsqRedirectCleanReq {
                    valid: true,
                    tid,
                    boundary_rob_idx: c.boundary_rob_idx,
                    vsq_snap: c.vsq_snap,
                    include: c.include,
                };
                if !self.staged_redirect.valid && self.skid_redirect_len == 0 {
                    self.staged_redirect = req;
                } else {
                    assert!(
                        self.skid_redirect_len < 4,
                        "VSQ::redirect_clean skid overflow: redirect would be lost"
                    );
                    self.skid_redirect[self.skid_redirect_len] = req;
                    self.skid_redirect_len += 1;
                }
            }
        }

        // Step 2: Marked-entry skip (runs every pass without needing a commit event, VSQ §4.1)
        // + pending_retire_walk + head/trap grants.
        let mut tid_skip = 0;
        while tid_skip < NT {
            let mr = self.state_marked_range[tid_skip];
            if mr.valid && self.retire_ptr[tid_skip] >= mr.start_pos && self.retire_ptr[tid_skip] < mr.end_pos {
                let jump_end = if mr.end_pos <= self.enq_ptr[tid_skip] { mr.end_pos } else { self.enq_ptr[tid_skip] };
                let mut jp = self.retire_ptr[tid_skip];
                while jp < jump_end {
                    let idx = tid_skip * pt + ((jp as usize) % pt);
                    if consumed_len[tid_skip] < 64 {
                        consumed_rob[tid_skip][consumed_len[tid_skip]] =
                            self.entries[idx].rob_idx;
                        consumed_len[tid_skip] += 1;
                    }
                    jp += 1;
                }
                self.retire_ptr[tid_skip] = jump_end;
            }
            let mut skip_steps = 0usize;
            while self.retire_ptr[tid_skip] < self.enq_ptr[tid_skip] && skip_steps < VSQ_WALK_CHUNK {
                let p = self.retire_ptr[tid_skip];
                let idx = tid_skip * pt + ((p as usize) % pt);
                if self.entries[idx].marked {
                    if consumed_len[tid_skip] < 64 {
                        consumed_rob[tid_skip][consumed_len[tid_skip]] =
                            self.entries[idx].rob_idx;
                        consumed_len[tid_skip] += 1;
                    }
                    self.retire_ptr[tid_skip] += 1;
                    skip_steps += 1;
                } else {
                    break;
                }
            }
            tid_skip += 1;
        }

        let mut can_wb_batch = VSQ_SET_CAN_WB_EMPTY;

        if let Some(g) = self.pending_grant.try_consume() {
            let tid = g.tid;
            can_wb_batch.tid = tid;
            let mut i = 0;
            while i < g.len {
                let p = g.positions[i];
                if p >= self.dealloc_ptr[tid] && p < self.enq_ptr[tid] {
                    let idx = tid * pt + ((p as usize) % pt);
                    if self.entries[idx].allocated && !self.entries[idx].marked {
                        self.entries[idx].can_wb = true;
                        self.entries[idx].retired = true;
                        if consumed_len[tid] < 64 {
                            consumed_rob[tid][consumed_len[tid]] =
                                self.entries[idx].rob_idx;
                            consumed_len[tid] += 1;
                        }
                        // DEV2-S3: a grant wider than the
                        // batch flushes into the skid and
                        // drains multi-cycle; positions past
                        // 16 are never dropped.
                        if can_wb_batch.len >= VSQ_CAN_WB_MAX {
                            if self.staged_can_wb.len == 0 && self.skid_can_wb_len == 0 {
                                self.staged_can_wb = can_wb_batch;
                            } else {
                                assert!(
                                    self.skid_can_wb_len < 4,
                                    "VSQ::set_can_wb skid overflow: canWB batch would be lost"
                                );
                                self.skid_can_wb[self.skid_can_wb_len] = can_wb_batch;
                                self.skid_can_wb_len += 1;
                            }
                            can_wb_batch = VSQ_SET_CAN_WB_EMPTY;
                            can_wb_batch.tid = tid;
                        }
                        can_wb_batch.vsq_ids[can_wb_batch.len] = types::pure::age_key(p, w);
                        can_wb_batch.positions[can_wb_batch.len] = p;
                        can_wb_batch.len += 1;
                        if p == self.retire_ptr[tid] {
                            self.retire_ptr[tid] += 1;
                        }
                    }
                }
                i += 1;
            }
        }

        // Trap/head grant producer (VSQ §3.2 #1b head
        // grant, #3 trap grant): scan the retire prefix;
        // ready siblings below a faulting sibling (trap,
        // data condition met) or below an NSQ-blocked
        // sibling of the ROB-head instruction (head) take
        // canWB early through the same batch apply_grant
        // feeds. An unprocessed placeholder stops the scan.
        // DEV2-S3: one retire walk per thread per cycle;
        // every presented walk processes, none collapses
        // on a single pending slot.
        let mut walks = [VSQ_RETIRE_WALK_EMPTY; 4];
        let mut walk_len = 0usize;
        for rw in self.pending_retire.drain() {
            if walk_len < 4 {
                walks[walk_len] = rw;
                walk_len += 1;
            }
        }
        let mut walk_i = 0usize;
        while walk_i < walk_len {
            let rw = walks[walk_i];
            walk_i += 1;
            {
            let tid = rw.tid;
            if tid < NT {
                let mut grant_pos = [0u64; UOP_NUM_MAX];
                let mut grant_len = 0usize;
                let mut ph_pos = [0u64; UOP_NUM_MAX];
                let mut ph_len = 0usize;
                let mut first_rob = 0u32;
                let mut last_chunk = 0u8;
                let mut last_pos = 0u64;
                let mut stop_pos = u64::MAX;
                let mut stop_fault = false;
                let mut stop_chunk = 0u8;
                let mut stop_rob = 0u32;
                let mut p = self.retire_ptr[tid];
                while p < self.enq_ptr[tid] {
                    let idx = tid * pt + ((p as usize) % pt);
                    let e = self.entries[idx];
                    if e.marked {
                        p += 1;
                        continue;
                    }
                    if e.barrier && e.ns_ls_elem == 0 {
                        if e.barrier_processed && ph_len < UOP_NUM_MAX {
                            ph_pos[ph_len] = p;
                            ph_len += 1;
                            p += 1;
                            continue;
                        }
                        stop_pos = p;
                        break;
                    }
                    // Conjunct 5 (VSQ §3.2 #1b): segment store (nf > 0) requires all nf+1
                    // chunk siblings validated && !fault (or already authorized via state_chunk_auth).
                    let mut chunk_ok = true;
                    if e.nf > 0 {
                        let cnt = (e.nf as usize) + 1;
                        assert!(cnt <= MAX_DATA_UOPS, "VSQ: segment field count exceeds MAX_DATA_UOPS (8)");
                        let field_idx = (e.uop_idx as usize) % cnt;
                        let cbase = p - (field_idx as u64);
                        let ca = self.state_chunk_auth[tid];
                        let already_auth = ca.valid && cbase == ca.base_pos && e.nf == ca.nf;
                        if !already_auth {
                            if cbase + (cnt as u64) > self.enq_ptr[tid] {
                                chunk_ok = false;
                            } else {
                                let mut si = 0usize;
                                while si < cnt {
                                    let sp = cbase + (si as u64);
                                    let sidx = tid * pt + ((sp as usize) % pt);
                                    let se = self.entries[sidx];
                                    if !se.allocated || se.marked || !se.validated || se.fault {
                                        chunk_ok = false;
                                        break;
                                    }
                                    si += 1;
                                }
                            }
                        }
                    }
                    let ready = e.allocated
                        && !e.retired
                        && e.executed
                        && !e.fault
                        && !e.zero_participation
                        && chunk_ok
                        && p < rw.retire_ready_pos;
                    if ready && grant_len < UOP_NUM_MAX {
                        if grant_len == 0 {
                            first_rob = e.rob_idx;
                        }
                        last_chunk = e.chunk_idx;
                        last_pos = p;
                        grant_pos[grant_len] = p;
                        grant_len += 1;
                        p += 1;
                        continue;
                    }
                    stop_pos = p;
                    stop_fault = e.fault && e.executed;
                    stop_chunk = e.chunk_idx;
                    stop_rob = e.rob_idx;
                    break;
                }
                let trap_grant = grant_len > 0
                    && stop_fault
                    && stop_chunk > last_chunk
                    && last_pos < rw.data_ready_pos
                    && (first_rob == rw.rob_head || stop_rob == rw.rob_head);
                let head_grant = grant_len > 0
                    && rw.blocked_pos != u64::MAX
                    && stop_pos <= rw.blocked_pos
                    && first_rob == rw.rob_head;
                if trap_grant || head_grant {
                    if can_wb_batch.len > 0 && can_wb_batch.tid != tid {
                        if self.staged_can_wb.len == 0 && self.skid_can_wb_len == 0 {
                            self.staged_can_wb = can_wb_batch;
                        } else {
                            assert!(
                                self.skid_can_wb_len < 4,
                                "VSQ::set_can_wb skid overflow: canWB batch would be lost"
                            );
                            self.skid_can_wb[self.skid_can_wb_len] = can_wb_batch;
                            self.skid_can_wb_len += 1;
                        }
                        can_wb_batch = VSQ_SET_CAN_WB_EMPTY;
                    }
                    can_wb_batch.tid = tid;
                    let mut i = 0usize;
                    while i < ph_len {
                        let idx = tid * pt + ((ph_pos[i] as usize) % pt);
                        self.entries[idx].retired = true;
                        if consumed_len[tid] < 64 {
                            consumed_rob[tid][consumed_len[tid]] =
                                self.entries[idx].rob_idx;
                            consumed_len[tid] += 1;
                        }
                        i += 1;
                    }
                    let mut i = 0usize;
                    while i < grant_len {
                        let gp = grant_pos[i];
                        let idx = tid * pt + ((gp as usize) % pt);
                        self.entries[idx].can_wb = true;
                        self.entries[idx].retired = true;
                        if self.entries[idx].nf > 0 {
                            let cnt = (self.entries[idx].nf as usize) + 1;
                            let field_idx = (self.entries[idx].uop_idx as usize) % cnt;
                            let cbase = gp - (field_idx as u64);
                            self.state_chunk_auth[tid] = VsqChunkAuth {
                                valid: true,
                                base_pos: cbase,
                                nf: self.entries[idx].nf,
                            };
                        }
                        if consumed_len[tid] < 64 {
                            consumed_rob[tid][consumed_len[tid]] =
                                self.entries[idx].rob_idx;
                            consumed_len[tid] += 1;
                        }
                        if can_wb_batch.len >= VSQ_CAN_WB_MAX {
                            if self.staged_can_wb.len == 0 && self.skid_can_wb_len == 0 {
                                self.staged_can_wb = can_wb_batch;
                            } else {
                                assert!(
                                    self.skid_can_wb_len < 4,
                                    "VSQ::set_can_wb skid overflow: canWB batch would be lost"
                                );
                                self.skid_can_wb[self.skid_can_wb_len] = can_wb_batch;
                                self.skid_can_wb_len += 1;
                            }
                            can_wb_batch = VSQ_SET_CAN_WB_EMPTY;
                            can_wb_batch.tid = tid;
                        }
                        can_wb_batch.vsq_ids[can_wb_batch.len] =
                            types::pure::age_key(gp, w);
                        can_wb_batch.positions[can_wb_batch.len] = gp;
                        can_wb_batch.len += 1;
                        i += 1;
                    }
                    // Advance retire_ptr over granted prefix
                    // and processed placeholders, skipping marks.
                    while self.retire_ptr[tid] <= last_pos {
                        self.retire_ptr[tid] += 1;
                    }
                }
            }
        }

            {
            let tid = rw.tid;
            self.last_resp_frontier[tid] = rw.resp_frontier_pos;
            if can_wb_batch.len > 0 && can_wb_batch.tid != tid {
                {
                    // Stage, never overwrite an unsent batch (DEV2 (5)).
                    if can_wb_batch.len > 0 {
                        if self.staged_can_wb.len == 0 && self.skid_can_wb_len == 0 {
                            self.staged_can_wb = can_wb_batch;
                        } else {
                            assert!(
                                self.skid_can_wb_len < 4,
                                "VSQ::set_can_wb skid overflow: canWB batch would be lost"
                            );
                            self.skid_can_wb[self.skid_can_wb_len] = can_wb_batch;
                            self.skid_can_wb_len += 1;
                        }
                    }
                }
                can_wb_batch = VSQ_SET_CAN_WB_EMPTY;
            }
            can_wb_batch.tid = tid;
            let mut retired_cnt = 0usize;
            let mut walk_steps = 0usize;
            if self.state_fence_hold[tid].valid {
                let fh = self.state_fence_hold[tid];
                let ld_ok = !fh.need_ld || (rw.ld_wb_pos >= fh.lq_snap as u64);
                let st_ok = !fh.need_st || (rw.resp_frontier_pos >= fh.vsq_pos);
                if ld_ok && st_ok {
                    self.state_fence_hold[tid] = VSQ_FENCE_HOLD_EMPTY;
                }
            }
            while self.retire_ptr[tid] < self.enq_ptr[tid] && walk_steps < VSQ_WALK_CHUNK {
                let mr = self.state_marked_range[tid];
                if mr.valid && self.retire_ptr[tid] >= mr.start_pos && self.retire_ptr[tid] < mr.end_pos {
                    let jump_end = if mr.end_pos <= self.enq_ptr[tid] { mr.end_pos } else { self.enq_ptr[tid] };
                    self.retire_ptr[tid] = jump_end;
                    continue;
                }
                walk_steps += 1;
                let p = self.retire_ptr[tid];
                let idx = tid * pt + ((p as usize) % pt);
                let e = self.entries[idx];
                if e.marked {
                    self.retire_ptr[tid] += 1;
                    continue;
                }
                assert!(e.allocated, "VSQ::retire_walk met unallocated hole at head");
                assert!(!e.retired, "VSQ::retire_walk met already-retired entry at head");
                // Batch full: stop the walk here; the entry
                // retires next pass. Marking it canWB while
                // dropping its position would lose the edge.
                if can_wb_batch.len >= VSQ_CAN_WB_MAX {
                    break;
                }

                // Check if entry's rob_idx is in this cycle's retiring heads.
                let mut in_heads = false;
                let mut h = 0;
                while h < rw.rob_head_len {
                    if rw.rob_heads[h] == e.rob_idx {
                        in_heads = true;
                        break;
                    }
                    h += 1;
                }
                if !in_heads {
                    break;
                }

                // Placeholders retire on barrier_processed alone; normal stores require
                // executed && retire_ready (or zero_participation carve-out) && no fault.
                let is_placeholder = e.barrier && e.ns_ls_elem == 0;
                if is_placeholder {
                    if !e.barrier_processed {
                        break;
                    }
                    self.entries[idx].retired = true;
                    if consumed_len[tid] < 64 {
                        consumed_rob[tid][consumed_len[tid]] = e.rob_idx;
                        consumed_len[tid] += 1;
                    }
                    self.retire_ptr[tid] += 1;
                    retired_cnt += 1;
                } else {
                    if e.fault || !e.executed {
                        break;
                    }
                    if e.nf > 0 {
                        let cnt = (e.nf as usize) + 1;
                        let field_idx = (e.uop_idx as usize) % cnt;
                        let cbase = p - (field_idx as u64);
                        let ca = self.state_chunk_auth[tid];
                        let already_auth = ca.valid && cbase == ca.base_pos && e.nf == ca.nf;
                        if !already_auth {
                            let mut all_val = cbase + (cnt as u64) <= self.enq_ptr[tid];
                            let mut si = 0usize;
                            while all_val && si < cnt {
                                let sp = cbase + (si as u64);
                                let sidx = tid * pt + ((sp as usize) % pt);
                                let se = self.entries[sidx];
                                if !se.allocated || se.marked || !se.validated || se.fault {
                                    all_val = false;
                                }
                                si += 1;
                            }
                            if !all_val {
                                break;
                            }
                        }
                    }
                    let ready_ok = e.zero_participation || (p < rw.retire_ready_pos);
                    if !ready_ok {
                        probe!(
                            self.retire_hold_check_pending =
                                pure::arr_inc_u64(self.retire_hold_check_pending, tid)
                        );
                        break;
                    }
                    self.entries[idx].retired = true;
                    if consumed_len[tid] < 64 {
                        consumed_rob[tid][consumed_len[tid]] = e.rob_idx;
                        consumed_len[tid] += 1;
                    }
                    if !e.zero_participation {
                        self.entries[idx].can_wb = true;
                        if e.nf > 0 {
                            let cnt = (e.nf as usize) + 1;
                            let field_idx = (e.uop_idx as usize) % cnt;
                            let cbase = p - (field_idx as u64);
                            self.state_chunk_auth[tid] = VsqChunkAuth {
                                valid: true,
                                base_pos: cbase,
                                nf: e.nf,
                            };
                        }
                        if can_wb_batch.len < VSQ_CAN_WB_MAX {
                            can_wb_batch.vsq_ids[can_wb_batch.len] = types::pure::age_key(p, w);
                            can_wb_batch.positions[can_wb_batch.len] = p;
                            can_wb_batch.len += 1;
                        }
                    }
                    self.retire_ptr[tid] += 1;
                    retired_cnt += 1;
                }
            }
            if self.state_chunk_auth[tid].valid {
                let ca = self.state_chunk_auth[tid];
                if self.retire_ptr[tid] >= ca.base_pos + (ca.nf as u64) + 1 {
                    self.state_chunk_auth[tid] = VSQ_CHUNK_AUTH_EMPTY;
                }
            }
            probe!(
                self.retire_per_cycle =
                    pure::arr_set_usize(self.retire_per_cycle, tid, retired_cnt)
            );
        }
        }

        {
                    // Stage, never overwrite an unsent batch (DEV2 (5)).
                    if can_wb_batch.len > 0 {
                        if self.staged_can_wb.len == 0 && self.skid_can_wb_len == 0 {
                            self.staged_can_wb = can_wb_batch;
                        } else {
                            assert!(
                                self.skid_can_wb_len < 4,
                                "VSQ::set_can_wb skid overflow: canWB batch would be lost"
                            );
                            self.skid_can_wb[self.skid_can_wb_len] = can_wb_batch;
                            self.skid_can_wb_len += 1;
                        }
                    }
                }

        // Step 2a pacing side updates: setter guards
        // allocated and not marked plus window;
        // cancel-hole setters drop (DEV2-S4).
        for s in self.pending_sc_pend_set.drain() {
            if s.pos >= self.dealloc_ptr[s.tid] && s.pos < self.enq_ptr[s.tid] {
                let idx = s.tid * pt + ((s.pos as usize) % pt);
                if self.entries[idx].allocated && !self.entries[idx].marked {
                    self.entries[idx].sc_verdict_pending = true;
                }
            }
        }
        for s in self.pending_sc_pend_clr.drain() {
            if s.pos >= self.dealloc_ptr[s.tid] && s.pos < self.enq_ptr[s.tid] {
                let idx = s.tid * pt + ((s.pos as usize) % pt);
                if self.entries[idx].allocated && !self.entries[idx].marked {
                    self.entries[idx].sc_verdict_pending = false;
                }
            }
        }
        for r in self.pending_resp_set.drain() {
            if r.pos >= self.dealloc_ptr[r.tid] && r.pos < self.enq_ptr[r.tid] {
                let idx = r.tid * pt + ((r.pos as usize) % pt);
                if self.entries[idx].allocated && !self.entries[idx].marked {
                    self.entries[idx].resp_pending = true;
                }
            }
        }
        for r in self.pending_resp_clr.drain() {
            if r.pos >= self.dealloc_ptr[r.tid] && r.pos < self.enq_ptr[r.tid] {
                let idx = r.tid * pt + ((r.pos as usize) % pt);
                if self.entries[idx].allocated && !self.entries[idx].marked {
                    self.entries[idx].resp_pending = false;
                }
            }
        }
        for d in self.pending_uop_drained.drain() {
            if d.pos >= self.dealloc_ptr[d.tid] && d.pos < self.enq_ptr[d.tid] {
                let idx = d.tid * pt + ((d.pos as usize) % pt);
                if self.entries[idx].allocated && !self.entries[idx].marked {
                    self.entries[idx].drained_armed = true;
                    self.entries[idx].resp_sealed = true;
                }
            }
        }

        // Step 2a: Separate FREE/DEALLOC step (VSQ §3.2 #1a).
        let mut free_notify = VSQ_FREE_NOTIFY_EMPTY;
        // An unsent staged notify (downstream batch full)
        // holds dealloc: overwriting it would lose free edges.
        let notify_blocked = self.staged_free_notify.len > 0;
        let mut tid_d = 0;
        while tid_d < NT {
            let mut dealloc_cnt = 0usize;
            while self.dealloc_ptr[tid_d] < self.retire_ptr[tid_d] {
                let p = self.dealloc_ptr[tid_d];
                let idx = tid_d * pt + ((p as usize) % pt);
                let e = self.entries[idx];
                let fresh_cancel = fresh_cancel_active[tid_d]
                    && p >= fresh_cancel_start[tid_d]
                    && p < fresh_cancel_end[tid_d];
                let can_free = if e.marked {
                    // Landing (c): cancel-marked async physical free (never in mark pass).
                    !fresh_cancel && !e.resp_pending
                } else if e.barrier && e.ns_ls_elem == 0 {
                    // Trigger (b) placeholder: retired + barrier_processed (+ resp_frontier for FENCE).
                    let fence_ok = !e.is_fence || (self.last_resp_frontier[tid_d] >= p);
                    e.retired && e.barrier_processed && fence_ok
                } else if e.zero_participation {
                    // Trigger (b) zero-participation store: retired, link-less.
                    e.retired
                } else {
                    // Trigger (a) drainable store: uop_drained armed + resp_sealed + resp_pending clear + sc_verdict_pending clear.
                    e.drained_armed && e.resp_sealed && !e.resp_pending && !e.sc_verdict_pending
                };
                if !can_free {
                    break;
                }
                // Lossless free edge: dealloc advances only
                // when the notify batch has room, so every
                // FREE/DEALLOC fires its listeners (Parent
                // order 8b/8c) even in a bulk squash burst
                // wider than one batch; the remainder frees
                // next pass.
                if notify_blocked || free_notify.len >= VSQ_FREE_NOTIFY_MAX || dealloc_cnt >= VSQ_WALK_CHUNK {
                    break;
                }
                self.entries[idx].allocated = false;
                self.dealloc_ptr[tid_d] += 1;
                dealloc_cnt += 1;
                if free_notify.len < VSQ_FREE_NOTIFY_MAX {
                    free_notify.items[free_notify.len] = VsqFreeNotifyItem {
                        tid: tid_d,
                        vsq_id: types::pure::age_key(p, w),
                        pos: p,
                        rob_idx: e.rob_idx,
                        is_atomic: e.is_atomic,
                        amo_pair_lq_idx: e.amo_pair_lq_idx,
                    };
                    free_notify.len += 1;
                }
            }
            if self.state_marked_range[tid_d].valid
                && self.dealloc_ptr[tid_d] >= self.state_marked_range[tid_d].end_pos
            {
                self.state_marked_range[tid_d] = VSQ_MARKED_RANGE_EMPTY;
            }
            assert!(
                self.dealloc_ptr[tid_d] <= self.retire_ptr[tid_d],
                "VSQ invariant violated: dealloc_ptr > retire_ptr"
            );
            probe!(
                self.dealloc_per_cycle =
                    pure::arr_set_usize(self.dealloc_per_cycle, tid_d, dealloc_cnt)
            );
            tid_d += 1;
        }
        if free_notify.len > 0 {
            self.staged_free_notify = free_notify;
        }

        // Step 3: pending_enq_alloc (22-field carve, VSQ
        // §3.1 #2), one batch per tid (DEV2-S4).
        for enq in self.pending_enq.drain() {
            let tid = enq.tid;
            let mut i = 0;
            while i < enq.len {
                let item = enq.items[i];
                let p = self.enq_ptr[tid];
                let idx = tid * pt + ((p as usize) % pt);
                assert!(
                    !self.entries[idx].allocated,
                    "VSQ::enq_alloc target slot already allocated"
                );
                self.entries[idx] = VsqEntry {
                    allocated: true,
                    rob_idx: item.rob_idx,
                    uop_idx: item.uop_idx,
                    ns_ls_elem: item.ns_ls_elem,
                    barrier: item.barrier,
                    is_fence: item.is_fence,
                    is_sc: item.is_sc,
                    is_atomic: item.is_atomic,
                    amo_op: item.amo_op,
                    amo_pair_lq_idx: item.amo_pair_lq_idx,
                    force_virt: item.force_virt,
                    chunk_idx: item.chunk_idx,
                    sew: item.sew,
                    ordered: item.ordered,
                    nf: item.nf,
                    fence_need_ld: item.fence_need_ld,
                    fence_need_st: item.fence_need_st,
                    dest_phys_reg: item.dest_phys_reg,
                    cluster_id: item.cluster_id,
                    iq_local_id: item.iq_local_id,
                    is_release: item.is_release,
                    lq_snap: item.lq_snap,
                    barrier_processed: false,
                    can_wb: false,
                    executed: false,
                    fault: false,
                    link_head: VSQ_LINK_NONE,
                    marked: false,
                    retired: false,
                    resp_pending: false,
                    resp_sealed: item.ns_ls_elem == 0,
                    validated: false,
                    sc_verdict_pending: false,
                    dest_release_pending: false,
                    drained_armed: false,
                    zero_participation: false,
                };
                if item.is_fence {
                    self.state_fence_hold[tid] = VsqFenceHold {
                        valid: true,
                        vsq_id: types::pure::age_key(p, w),
                        vsq_pos: p,
                        lq_snap: item.lq_snap,
                        need_ld: item.fence_need_ld,
                        need_st: item.fence_need_st,
                    };
                }
                self.enq_ptr[tid] += 1;
                i += 1;
            }
        }

        // Walk-visible side updates, visible next
        // cycle (VSQ §4.2); same setter guards.
        if let Some(ex) = self.pending_exec.try_consume() {
            let mut i = 0;
            while i < ex.len {
                let item = ex.items[i];
                assert!(item.tid == ex.tid, "VSQ::set_executed element.tid != req.tid");
                if item.pos >= self.dealloc_ptr[item.tid] && item.pos < self.enq_ptr[item.tid] {
                    let idx = item.tid * pt + ((item.pos as usize) % pt);
                    if self.entries[idx].allocated && !self.entries[idx].marked {
                        assert!(
                            self.entries[idx].uop_idx == item.uop_idx,
                            "VSQ::set_executed uop_idx mismatch"
                        );
                        self.entries[idx].executed = true;
                        self.entries[idx].zero_participation = item.zero_participation;
                        if item.zero_participation {
                            self.entries[idx].resp_sealed = true;
                        }
                        if item.fault.valid {
                            self.entries[idx].fault = true;
                            let fd = self.state_fault_detail[item.tid];
                            if !fd.valid || item.pos < fd.vsq_pos {
                                self.state_fault_detail[item.tid] = VsqFaultDetail {
                                    valid: true,
                                    vsq_pos: item.pos,
                                    rob_idx: self.entries[idx].rob_idx,
                                    elem: item.fault.elem,
                                    fault_info: item.fault.fault_info,
                                };
                            }
                        } else {
                            self.entries[idx].validated = true;
                        }
                    }
                }
                i += 1;
            }
        }
        for bp in self.pending_barrier_proc.drain() {
            if bp.pos >= self.dealloc_ptr[bp.tid] && bp.pos < self.enq_ptr[bp.tid] {
                let idx = bp.tid * pt + ((bp.pos as usize) % pt);
                if self.entries[idx].allocated && !self.entries[idx].marked {
                    self.entries[idx].barrier_processed = true;
                self.entries[idx].executed = true;
                }
            }
        }
        for m in self.pending_dest_rel_mark.drain() {
            if m.pos >= self.dealloc_ptr[m.tid] && m.pos < self.enq_ptr[m.tid] {
                let idx = m.tid * pt + ((m.pos as usize) % pt);
                if self.entries[idx].allocated && !self.entries[idx].marked {
                    self.entries[idx].dest_release_pending = true;
                }
            }
        }
        for lu in self.pending_link_update.drain() {
            if lu.pos >= self.dealloc_ptr[lu.tid] && lu.pos < self.enq_ptr[lu.tid] {
                let idx = lu.tid * pt + ((lu.pos as usize) % pt);
                if self.entries[idx].allocated && !self.entries[idx].marked {
                    self.entries[idx].link_head = lu.link_head;
                }
            }
        }
        for v in self.pending_validated.drain() {
            let tid = v.tid;
            if v.chunk.valid {
                let mut ci = 0usize;
                while ci < v.chunk.count {
                    let p = v.chunk.base_pos + ci as u64;
                    if p >= self.dealloc_ptr[tid] && p < self.enq_ptr[tid] {
                        let idx = tid * pt + ((p as usize) % pt);
                        if self.entries[idx].allocated && !self.entries[idx].marked {
                            if (v.chunk.fault_mask.wrapping_shr(ci as u32) & 1) != 0 {
                                self.entries[idx].fault = true;
                            } else {
                                self.entries[idx].validated = true;
                            }
                        }
                    }
                    ci += 1;
                }
            }
            let mut si = 0usize;
            while si < v.scalar_len && si < STORE_ADDR_PORTS {
                let p = v.scalar_pos[si];
                if p >= self.dealloc_ptr[tid] && p < self.enq_ptr[tid] {
                    let idx = tid * pt + ((p as usize) % pt);
                    if self.entries[idx].allocated && !self.entries[idx].marked {
                        if v.scalar_fault[si] {
                            self.entries[idx].fault = true;
                        } else {
                            self.entries[idx].validated = true;
                        }
                    }
                }
                si += 1;
            }
            if v.fault_detail_valid && v.fault_pos >= self.dealloc_ptr[tid] && v.fault_pos < self.enq_ptr[tid] {
                let idx = tid * pt + ((v.fault_pos as usize) % pt);
                if self.entries[idx].allocated && !self.entries[idx].marked {
                    let fd = self.state_fault_detail[tid];
                    if !fd.valid || v.fault_pos < fd.vsq_pos {
                        self.state_fault_detail[tid] = VsqFaultDetail {
                            valid: true,
                            vsq_pos: v.fault_pos,
                            rob_idx: self.entries[idx].rob_idx,
                            elem: v.fault_elem,
                            fault_info: v.fault_info,
                        };
                    }
                }
            }
        }
        for rec in self.pending_recovering.drain() {
            self.recovering[rec.tid] = rec.recovering;
        }


        // Stage consumed heads in 16-wide batches behind
        // the emit slot; never overwrite an unsent batch.
        let mut ct = 0usize;
        while ct < NT {
            let mut off = 0usize;
            while off < consumed_len[ct] {
                let mut batch = VSQ_CONSUMED_HEADS_EMPTY;
                batch.tid = ct;
                while batch.len < 16 && off < consumed_len[ct] {
                    batch.rob_heads[batch.len] = consumed_rob[ct][off];
                    batch.len += 1;
                    off += 1;
                }
                if self.staged_consumed.len == 0 && self.skid_consumed_len == 0 {
                    self.staged_consumed = batch;
                } else {
                    assert!(
                        self.skid_consumed_len < 4,
                        "VSQ consumed-heads skid overflow: latch clear would be lost"
                    );
                    self.skid_consumed[self.skid_consumed_len] = batch;
                    self.skid_consumed_len += 1;
                }
            }
            ct += 1;
        }
    }
}
