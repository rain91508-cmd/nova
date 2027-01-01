//! LSQv2_PhysicalStoreQueue (PSQ) — store body, credit accounting (`free_credits` + `eorn`),
//! STA cflow allocation, STD routing + data-only park, uniform line+bitmap forwarding,
//! replay search + replay-free, `tlb_txn` table + deferred RAW fire, 3-stage `settle_record`,
//! and head-early per-uop drain engine (`docs/spec/block/LSQv2_PhysicalStoreQueue_SubBlock_Spec.md`).

use crate::cl::lsq_v2::config::{
    DCACHE_WRITE_PORTS, DEFERRED_FIRE_PORTS, LOAD_PORTS, MAX_FLOW_NUM, STORE_ADDR_PORTS,
    STORE_DATA_PORTS, STORE_INSERT_PORTS, TLB_TXN_SLOTS, VLENB, VSTORE_ADDR_PORTS,
    VSTORE_DATA_PORTS,
};
use crate::cl::lsq_v2::lq_support::{self, FreeListState, ENTRY_MASK_EMPTY};
use crate::cl::lsq_v2::types::{
    self, BankByteEntry, CflowBeat, ASYNC_FAULT_NC_STORE_COMP, BANK_BYTE_EMPTY, CFLOW_BEAT_EMPTY,
    CMD_ATOM_W, CMD_CBO_M, CMD_ST,
};
use crate::cl::types::{CBO_FLUSH, CBO_INVAL, CBO_NONE, CBO_ZERO, MEM_TYPE_CACHEABLE};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Next, Pending, PendingBatch};

pub const PSQ_IDX_NONE: u32 = u32::MAX;
pub const PSQ_TLB_TXN_NONE: u32 = u32::MAX;

// `write_data` explicit 2-bit form tag (PSQ §1.1, §3.2).
pub const WD_FORM_CFLOW: u8 = 0;
pub const WD_FORM_RESOLVE: u8 = 1;
pub const WD_FORM_PARK: u8 = 2;
pub const WD_FORM_VEC_UOP: u8 = 3;

// SC / AMO entry states (PSQ §2).
pub const SC_STATE_PENDING: u8 = 0;
pub const SC_STATE_SUCCEEDED: u8 = 1;
pub const SC_STATE_FAILED: u8 = 2;

pub const AMO_STATE_NONE: u8 = 0;
pub const AMO_STATE_PENDING: u8 = 1;
pub const AMO_STATE_RESOLVED: u8 = 2;

// Forwarding outcomes (PSQ §1.2, §3.3).
pub const FWD_OUT_MISS: u8 = 0;
pub const FWD_OUT_HIT: u8 = 1;
pub const FWD_OUT_DATA_INVALID: u8 = 2;
pub const FWD_OUT_INCOMPLETE: u8 = 3;
pub const FWD_OUT_CBO_BLOCKED: u8 = 4;

pub const PSQ_STA_PORTS: usize = STORE_ADDR_PORTS + VSTORE_ADDR_PORTS; // 3
pub const PSQ_STD_PORTS: usize = STORE_DATA_PORTS + VSTORE_DATA_PORTS; // 3

/// One physical PSQ cflow entry (PSQ §2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PsqEntry {
    pub allocated: bool,
    pub data_only: bool,
    pub tid: usize,
    pub vsq_id: u32,
    pub vsq_pos: u64,
    pub link_next: u32,
    pub vaddr: u64,
    pub line_paddr: u64,
    pub bank_map: [BankByteEntry; VLENB],
    pub bank_to_reg: [u8; VLENB],
    pub byte_present: u64,
    pub size: u8,
    pub data: [u8; VLENB],
    /// Element set stored during address-ready -> data-ready tenancy (PSQ §2).
    pub elem_set: [u8; MAX_FLOW_NUM],
    pub memory_type: u8,
    pub fault_priv: u8,
    pub cbo_class: u8,
    pub deferred_fired: bool,
    pub deferred_pending: bool,
    pub addr_valid: bool,
    pub no_valid_translation: bool,
    pub data_valid: bool,
    pub has_exception: bool,
    pub data_arrived: bool,
    pub is_sc: bool,
    pub sc_state: u8,
    pub force_virt: bool,
    pub is_atom_w: bool,
    pub amo_state: u8,
    pub in_flight: bool,
    pub raw_check_settled: bool,
    pub alloc_gen: u8, // 3-bit generation counter
    pub cancel_marked: bool,
}

pub const PSQ_ENTRY_EMPTY: PsqEntry = PsqEntry {
    allocated: false,
    data_only: false,
    tid: 0,
    vsq_id: 0,
    vsq_pos: 0,
    link_next: PSQ_IDX_NONE,
    vaddr: 0,
    line_paddr: 0,
    bank_map: [BANK_BYTE_EMPTY; VLENB],
    bank_to_reg: [0; VLENB],
    byte_present: 0,
    size: 0,
    data: [0; VLENB],
    elem_set: [0; MAX_FLOW_NUM],
    memory_type: MEM_TYPE_CACHEABLE,
    fault_priv: 0,
    cbo_class: CBO_NONE,
    deferred_fired: false,
    deferred_pending: false,
    addr_valid: false,
    no_valid_translation: false,
    data_valid: false,
    has_exception: false,
    data_arrived: false,
    is_sc: false,
    sc_state: SC_STATE_PENDING,
    force_virt: false,
    is_atom_w: false,
    amo_state: AMO_STATE_NONE,
    in_flight: false,
    raw_check_settled: false,
    alloc_gen: 0,
    cancel_marked: false,
};

/// Per-VSQ-slot PSQ-owned metadata (indexed by `tid * vsq_pt + (vsq_pos % vsq_pt)`, PSQ §2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqUopMeta {
    pub live: bool,
    pub vsq_id: u32,
    pub vsq_pos: u64,
    pub ns_ls_elem_resv: u8,
    pub ps_ls_elem_latched: u8,
    pub addr_arrived_cnt: u8,
    pub sta_done: bool,
    /// Zero-participation declared on the W19 release edge
    /// (PSQ §3.0): the uop forms no cflows, `sta_done` and
    /// `link_head` stay unset, and the §3.8 settled test
    /// excludes it from every frontier fold. This latch is
    /// the declaration record that distinguishes a settled
    /// zero-participation uop from a pre-STA uop.
    pub zero_part: bool,
    /// Cancel-marked by `redirect_clean` (PSQ §3.7): the
    /// frontier folds skip the entry (Parent §3.4 skip
    /// term) while `sq_empty` keeps it a candidate until
    /// physical free. Distinct from `replay_freed`, whose
    /// victim awaits re-STA and holds the folds.
    pub cancelled: bool,
    pub replay_freed: bool,
    pub can_wb: bool,
    pub ordered: bool,
    pub barrier: bool,
    /// Rl drain gate latch (section 3.5, VSQ section 3.6
    /// rule 7): release entry drains only when the load
    /// writeback position reaches the dispatch frontier.
    pub is_release: bool,
    pub lq_snap_pos: u64,
    pub link_head: u32,
    pub link_tail: u32,
}

pub const PSQ_UOP_META_EMPTY: PsqUopMeta = PsqUopMeta {
    live: false,
    vsq_id: 0,
    vsq_pos: 0,
    ns_ls_elem_resv: 0,
    ps_ls_elem_latched: 0,
    addr_arrived_cnt: 0,
    sta_done: false,
    zero_part: false,
    cancelled: false,
    replay_freed: false,
    can_wb: false,
    ordered: false,
    barrier: false,
    is_release: false,
    lq_snap_pos: 0,
    link_head: PSQ_IDX_NONE,
    link_tail: PSQ_IDX_NONE,
};

/// One slot in the 16-entry global store TLB transaction table (PSQ §2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TlbTxnSlot {
    pub pending: bool,
    pub entry_driven: bool,
    pub tid: usize,
    pub vsq_id: u32,
    pub ps_idx: usize,
}

pub const TLB_TXN_SLOT_EMPTY: TlbTxnSlot = TlbTxnSlot {
    pending: false,
    entry_driven: false,
    tid: 0,
    vsq_id: 0,
    ps_idx: 0,
};

/// One record in the global outstanding-beat table (PSQ §2, §3.5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct OutstandingBeat {
    pub valid: bool,
    pub tid: usize,
    pub vsq_id: u32,
    pub vsq_pos: u64,
    pub nc_sc: bool,
    pub paddr: u64,
    pub fault_priv: u8,
    /// Drain-issue identity: accept pops this entry
    /// (section 3.5 pop-on-accept).
    pub ps_idx: usize,
    pub alloc_gen: u8,
}

pub const OUTSTANDING_BEAT_EMPTY: OutstandingBeat = OutstandingBeat {
    valid: false,
    tid: 0,
    vsq_id: 0,
    vsq_pos: 0,
    nc_sc: false,
    paddr: 0,
    fault_priv: 0,
    ps_idx: 0,
    alloc_gen: 0,
};

/// One `(slot, alloc_gen)` pair in the 3-stage `settle_record` delay lines (PSQ §2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SettlePair {
    pub valid: bool,
    pub slot: usize,
    pub alloc_gen: u8,
}

pub const SETTLE_PAIR_EMPTY: SettlePair = SettlePair {
    valid: false,
    slot: 0,
    alloc_gen: 0,
};

// ---- Callee request/response types (PSQ §1.1, §1.2) ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqReserveItem {
    pub vsq_id: u32,
    pub vsq_pos: u64,
    pub ns_ls_elem: u8,
    pub ordered: bool,
    pub barrier: bool,
    pub is_release: bool,
    pub lq_snap_pos: u64,
}

pub const PSQ_RESERVE_ITEM_EMPTY: PsqReserveItem = PsqReserveItem {
    vsq_id: 0,
    vsq_pos: 0,
    ns_ls_elem: 0,
    ordered: false,
    barrier: false,
    is_release: false,
    lq_snap_pos: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqReserveCreditsReq {
    pub tid: usize,
    pub len: usize,
    pub items: [PsqReserveItem; STORE_INSERT_PORTS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqAllocTlbTxnReq {
    pub tid: usize,
    pub vsq_id: u32,
    pub is_frag1: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqWriteAddrReq {
    pub tid: usize,
    pub vsq_id: u32,
    pub vsq_pos: u64,
    pub ns_ls_elem: u8,
    /// Actual cflow count for this uop (`psLsElem`), latched on `is_release_call`.
    pub ps_ls_elem: u8,
    /// True on the one call that triggers STA release + `sta_done` + `psLsElem_latched`.
    pub is_release_call: bool,
    pub vaddr: u64,
    pub line_paddr: u64,
    pub bank_map: [BankByteEntry; VLENB],
    pub bank_to_reg: [u8; VLENB],
    pub elem_set: [u8; MAX_FLOW_NUM],
    pub size: u8,
    pub memory_type: u8,
    pub has_exception: bool,
    pub nack: bool,
    pub cbo_class: u8,
    pub is_sc: bool,
    pub is_atom_w: bool,
    pub force_virt: bool,
    pub priv_mode: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqWriteAddrResp {
    pub ok: bool,
    pub ps_idx: u32,
    pub free_list_empty: bool,
    /// Allocation generation the reserved slot takes at commit;
    /// per-cflow/resolve `write_data` presents it back so a
    /// stale write onto a recycled slot drops (DEV2 (2)).
    pub alloc_gen: u8,
    /// Park-reused allocation (StoreUnit section 3.1a):
    /// parked bytes consumed in place, entry takes no
    /// element-set write; the set returns here for the
    /// vstd reuse latch.
    pub park_reused: bool,
    pub reuse_elem_set: [u8; MAX_FLOW_NUM],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqWriteDataReq {
    pub tid: usize,
    pub form: u8,
    /// `ps_idx` for `WD_FORM_CFLOW`/`WD_FORM_RESOLVE`; `vsq_pos` for `WD_FORM_PARK`/`WD_FORM_VEC_UOP`.
    pub entry_or_vsq: usize,
    pub vsq_id: u32,
    /// Owner incarnation: cflow/resolve writes land only on an
    /// entry whose `vsq_pos` and `alloc_gen` both match.
    pub vsq_pos: u64,
    pub alloc_gen: u8,
    pub byte_lanes: u16,
    pub data: [u8; VLENB],
    pub sc_outcome: u8,
    pub amo_is_capture: bool,
    pub cbo_zero: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqReplaySearchReq {
    pub tid: usize,
    pub waiting_vsq_pos: u64,
    pub waiting_vsq_id: u32,
    /// True if triggered by a Nacked early-form park (cancels park instead of W34 self-replay).
    pub from_park: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqReplaySearchResp {
    pub found: bool,
    pub victim_vsq_id: u32,
    pub victim_vsq_pos: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqFwdQueryItem {
    pub valid: bool,
    pub tid: usize,
    pub slot: usize,
    pub line_paddr: u64,
    pub byte_set: u64,
    pub sq_snap: u32,
    /// Published visibility frontier key for `tid` at query
    /// issue (Parent stamps it; PSQ §3.3 rule 1 exception).
    /// Min-1 form: the holding entry key is `visibility + 1`
    /// in ring age-key space.
    pub visibility: u32,
    pub memory_type: u8,
    pub pair_vsq_ref_valid: bool,
    pub pair_vsq_ref: u32,
}

pub const PSQ_FWD_QUERY_ITEM_EMPTY: PsqFwdQueryItem = PsqFwdQueryItem {
    valid: false,
    tid: 0,
    slot: 0,
    line_paddr: 0,
    byte_set: 0,
    sq_snap: 0,
    visibility: 0,
    memory_type: MEM_TYPE_CACHEABLE,
    pair_vsq_ref_valid: false,
    pair_vsq_ref: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqForwardQueryReq {
    pub len: usize,
    pub reqs: [PsqFwdQueryItem; LOAD_PORTS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqForwardResp {
    pub valid: bool,
    pub outcome: u8,
    pub data: [u8; VLENB],
    pub mask: u64,
    pub block_ref: u32,
}

pub const PSQ_FWD_RESP_EMPTY: PsqForwardResp = PsqForwardResp {
    valid: false,
    outcome: FWD_OUT_MISS,
    data: [0; VLENB],
    mask: 0,
    block_ref: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqSetCanWbReq {
    pub tid: usize,
    pub len: usize,
    pub positions: [u64; 16],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqRedirectCleanReq {
    pub tid: usize,
    pub vsq_snap_pos: u64,
}

pub const PSQ_REDIRECT_CLEAN_EMPTY: PsqRedirectCleanReq = PsqRedirectCleanReq {
    tid: 0,
    vsq_snap_pos: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqUopKey {
    pub tid: usize,
    pub vsq_pos: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqDcacheRespIn {
    pub tag_idx: usize,
    pub fault: u16,
    pub exok: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqTlbRespIn {
    pub tlb_hint: u32,
    pub line_paddr: u64,
    pub memory_type: u8,
    pub fault: bool,
    pub nack: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqSettlePulsesIn {
    pub sta_pulse: bool,
    pub deferred_pulse: bool,
}

// ---- Outbound caller payloads (PSQ §1.3, §3.5, §3.9) ----

/// E3 store PA drain request (`dcache_store_pa_req`, Block §3.1, PSQ §1.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqDrainPaReq {
    pub valid: bool,
    pub tid: usize,
    pub vsq_pos: u64,
    pub phys_addr: u64,
    pub size: u8,
    pub beat: CflowBeat,
    pub cbo_type: u8,
    pub idx: usize, // outstanding_beats tag
    pub is_frag1: bool,
    pub memory_type: u8,
    pub excl: bool,
    pub barrier: bool,
    /// Per-hart order position, stamped by the Parent (the
    /// one order allocator) at emission to the core bridge;
    /// 0 in the PSQ latch before that stamp.
    pub order: u64,
}

pub const PSQ_DRAIN_PA_REQ_EMPTY: PsqDrainPaReq = PsqDrainPaReq {
    valid: false,
    tid: 0,
    vsq_pos: 0,
    phys_addr: 0,
    size: 0,
    beat: CFLOW_BEAT_EMPTY,
    cbo_type: CBO_NONE,
    idx: 0,
    is_frag1: false,
    memory_type: MEM_TYPE_CACHEABLE,
    excl: false,
    barrier: false,
    order: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PsqUopDrainedOut<const NT: usize = 1> {
    pub len: usize,
    pub items: [PsqUopKey; NT],
}

/// W36/W37 `resp_pending` set/clear event (Parent §1.2b):
/// set on each accepted drain beat, clear at the entry's
/// last outstanding response (PSQ §3.5). Parent routes it
/// to VSQ `set_resp_pending` / `clear_resp_pending`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqRespPendingOut {
    pub valid: bool,
    pub tid: usize,
    pub vsq_pos: u64,
    pub set: bool,
}

pub const PSQ_RESP_PENDING_EMPTY: PsqRespPendingOut = PsqRespPendingOut {
    valid: false,
    tid: 0,
    vsq_pos: 0,
    set: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PsqRespPendingQueue {
    pub len: usize,
    pub items: [PsqRespPendingOut; 8],
}

pub const PSQ_RESP_PENDING_QUEUE_EMPTY: PsqRespPendingQueue = PsqRespPendingQueue {
    len: 0,
    items: [PSQ_RESP_PENDING_EMPTY; 8],
};

/// DEV2-S3 staged-output skid depth: producer rate is
/// 1/cycle per channel and the emit rate is 1/cycle, so the
/// queue absorbs a downstream stall burst; producers block
/// (reissue/drain) or assert (fault/verdict) at full, never
/// overwrite an unsent payload.
pub const PSQ_STAGED_Q_DEPTH: usize = 8;

macro_rules! psq_staged_queue {
    ($name:ident, $empty:ident, $item:ty, $item_empty:expr) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
        pub struct $name {
            pub len: usize,
            pub items: [$item; PSQ_STAGED_Q_DEPTH],
        }
        pub const $empty: $name = $name {
            len: 0,
            items: [$item_empty; PSQ_STAGED_Q_DEPTH],
        };
    };
}
psq_staged_queue!(PsqDrainPaQueue, PSQ_DRAIN_PA_QUEUE_EMPTY, PsqDrainPaReq, PSQ_DRAIN_PA_REQ_EMPTY);
psq_staged_queue!(PsqReissueQueue, PSQ_REISSUE_QUEUE_EMPTY, PsqReissueTlbOut, PSQ_REISSUE_TLB_EMPTY);
psq_staged_queue!(PsqDeferredQueue, PSQ_DEFERRED_QUEUE_EMPTY, PsqDeferredRawOut, PSQ_DEFERRED_RAW_EMPTY);
psq_staged_queue!(PsqAsyncFaultQueue, PSQ_ASYNC_FAULT_QUEUE_EMPTY, PsqAsyncFaultOut, PSQ_ASYNC_FAULT_EMPTY);
psq_staged_queue!(PsqNcScQueue, PSQ_NC_SC_QUEUE_EMPTY, PsqNcScVerdictOut, PSQ_NC_SC_VERDICT_EMPTY);

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PsqUopDrainedQueue<const NT: usize = 1> {
    pub len: usize,
    pub items: [PsqUopDrainedOut<NT>; 4],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqReissueTlbOut {
    pub valid: bool,
    pub tid: usize,
    pub vsq_id: u32,
    pub vaddr: u64,
    pub cmd: u8,
    pub tlb_hint: u32,
    pub force_virt: bool,
}

pub const PSQ_REISSUE_TLB_EMPTY: PsqReissueTlbOut = PsqReissueTlbOut {
    valid: false,
    tid: 0,
    vsq_id: 0,
    vaddr: 0,
    cmd: CMD_ST,
    tlb_hint: PSQ_TLB_TXN_NONE,
    force_virt: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqDeferredRawOut {
    pub valid: bool,
    pub tid: usize,
    pub vsq_id: u32,
    pub line_paddr: u64,
    pub byte_present: u64,
}

pub const PSQ_DEFERRED_RAW_EMPTY: PsqDeferredRawOut = PsqDeferredRawOut {
    valid: false,
    tid: 0,
    vsq_id: 0,
    line_paddr: 0,
    byte_present: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqAsyncFaultOut {
    pub valid: bool,
    pub tid: usize,
    pub fault_type: u8,
    pub addr: u64,
    pub priv_mode: u8,
}

pub const PSQ_ASYNC_FAULT_EMPTY: PsqAsyncFaultOut = PsqAsyncFaultOut {
    valid: false,
    tid: 0,
    fault_type: ASYNC_FAULT_NC_STORE_COMP,
    addr: 0,
    priv_mode: 0,
};

/// Live head PSQ entry snapshot for Parent SC verdict poll & AMO RMW resolution (S2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqFrontiers {
    pub st_addr_ready: u32,
    pub data_ready: u32,
    pub drain: u32,
    pub visibility: u32,
    /// Oldest holding position per fold, or the tip when
    /// no entry holds. The published key is the min-1
    /// form `age_key(hold_pos - 1)`, or `age_key(tip)`
    /// when no entry holds (the passed-everything
    /// sentinel consumers test with `is_not_before`).
    pub st_addr_ready_pos: u64,
    pub data_ready_pos: u64,
    pub drain_pos: u64,
    pub visibility_pos: u64,
    pub tip_pos: u64,
    pub sq_empty: bool,
    /// Oldest VSQ position holding `retire_ready`
    /// (PSQ §3.8), or the tip when no entry holds it.
    /// Positions below it are retire-ready.
    pub retire_ready_pos: u64,
    /// Oldest VSQ position holding `psq_cmt_ptr`
    /// (PSQ §3.8 full-residency fold), or the tip.
    pub psq_cmt_ptr: u64,
    /// canWB-marked, not-yet-drained uops of this tid
    /// (Parent §2 `state_stores_to_wb` count form).
    pub stores_to_wb: usize,
}

pub const PSQ_FRONTIERS_EMPTY: PsqFrontiers = PsqFrontiers {
    st_addr_ready: 0,
    data_ready: 0,
    drain: 0,
    visibility: 0,
    st_addr_ready_pos: 0,
    data_ready_pos: 0,
    drain_pos: 0,
    visibility_pos: 0,
    tip_pos: 0,
    sq_empty: true,
    retire_ready_pos: 0,
    psq_cmt_ptr: 0,
    stores_to_wb: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqUopEntryInfo {
    pub valid: bool,
    pub ps_idx: usize,
    pub alloc_gen: u8,
    pub addr_valid: bool,
    pub data_arrived: bool,
    pub line_paddr: u64,
    pub memory_type: u8,
    pub size: u8,
    pub rs2_data: u64,
    pub is_sc: bool,
    pub is_atom_w: bool,
}

pub const PSQ_UOP_ENTRY_INFO_EMPTY: PsqUopEntryInfo = PsqUopEntryInfo {
    valid: false,
    ps_idx: 0,
    alloc_gen: 0,
    addr_valid: false,
    data_arrived: false,
    line_paddr: 0,
    memory_type: MEM_TYPE_CACHEABLE,
    size: 0,
    rs2_data: 0,
    is_sc: false,
    is_atom_w: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqNcScVerdictOut {
    pub valid: bool,
    pub tid: usize,
    pub vsq_pos: u64,
    pub exok: bool,
}

pub const PSQ_NC_SC_VERDICT_EMPTY: PsqNcScVerdictOut = PsqNcScVerdictOut {
    valid: false,
    tid: 0,
    vsq_pos: 0,
    exok: false,
};

/// PhysicalStoreQueueCL: `PSQ_SZ` physical cflow entries, `VSQ_SZ` uop metadata slots, `NT` threads.
/// One chain node for per-cflow STD routing (StoreUnit
/// section 3.5 #2): link order, entry identity and the
/// byte routing maps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PsqChainItem {
    pub ps_idx: usize,
    pub alloc_gen: u8,
    pub bank_map: [BankByteEntry; VLENB],
    pub bank_to_reg: [u8; VLENB],
}

pub const PSQ_CHAIN_ITEM_EMPTY: PsqChainItem = PsqChainItem {
    ps_idx: 0,
    alloc_gen: 0,
    bank_map: [BANK_BYTE_EMPTY; VLENB],
    bank_to_reg: [0; VLENB],
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PsqChainOut {
    pub len: usize,
    pub items: [PsqChainItem; MAX_FLOW_NUM],
}

pub const PSQ_CHAIN_OUT_EMPTY: PsqChainOut = PsqChainOut {
    len: 0,
    items: [PSQ_CHAIN_ITEM_EMPTY; MAX_FLOW_NUM],
};

#[cl_component]
pub struct PhysicalStoreQueueCL<
    const PSQ_SZ: usize = 16,
    const ORB_SZ: usize = 8,
    const VSQ_SZ: usize = 32,
    const NT: usize = 1,
> {
    #[state(default = [PSQ_ENTRY_EMPTY; PSQ_SZ])]
    pub entries: [PsqEntry; PSQ_SZ],
    #[state(default = [PSQ_UOP_META_EMPTY; VSQ_SZ])]
    pub uop_meta: [PsqUopMeta; VSQ_SZ],
    #[state(default = FreeListState {
        list: [0; PSQ_SZ],
        head: 0,
        tail: 0,
        count: 0,
        reg_count: 0,
        free_mask: ENTRY_MASK_EMPTY,
        allocated: ENTRY_MASK_EMPTY,
        boot: true,
    })]
    pub free_list: FreeListState<PSQ_SZ>,

    // Credit accounting & over-reserve cap (PSQ §2, §3.0).
    #[state(default = 0)]
    pub free_credits: usize,
    #[state(default = [0; NT])]
    pub outstanding_credits: [usize; NT],
    #[state(default = 0)]
    pub eorn: usize,
    #[state(default = [0; NT])]
    pub psq_resv_ptr: [u64; NT],
    #[state(default = true)]
    boot: bool,

    // TLB transaction table (16 slots global) & outstanding beats (`PSQ_SZ` slots).
    #[state(default = [TLB_TXN_SLOT_EMPTY; TLB_TXN_SLOTS])]
    pub tlb_txn: [TlbTxnSlot; TLB_TXN_SLOTS],
    /// tlb_txn allocation cursor: allocation scans from here,
    /// so a just-freed slot is the last reused and a stale
    /// duplicate answer cannot alias the next incarnation.
    #[state(default = 0)]
    pub tlb_txn_cursor: usize,
    #[state(default = [OUTSTANDING_BEAT_EMPTY; PSQ_SZ])]
    pub outstanding_beats: [OutstandingBeat; PSQ_SZ],

    // settle_record delay lines (PSQ section 2): two 3-stage
    // lines, STA and deferred RAW. A pair pushed at the
    // presenting write_addr / deferred fire leaves after the
    // third stage (fire + 3).
    #[state(default = [[SETTLE_PAIR_EMPTY; PSQ_STA_PORTS]; 3])]
    pub settle_sta_pipe: [[SettlePair; PSQ_STA_PORTS]; 3],
    /// Deferred settle pairs held FIFO until the RAW
    /// deferred pulse (DEV2-S3): the merged presentation may
    /// queue in Parent, so a fixed delay line would settle
    /// the wrong pair; pulses arrive in presentation order.
    #[state(default = [SETTLE_PAIR_EMPTY; 8])]
    pub settle_def_q: [SettlePair; 8],
    #[state(default = 0)]
    pub settle_def_q_len: usize,
    /// Entry-driven re-issue round-robin thread cursor
    /// (PSQ section 3.9 arbitration form).
    #[state(default = 0)]
    pub reissue_rr_tid: usize,


    // Forwarding response buffer (s2 -> s3) & drain RR state.
    #[state(default = [PSQ_FWD_RESP_EMPTY; LOAD_PORTS])]
    pub fwd_resp_buf: [PsqForwardResp; LOAD_PORTS],
    #[state(default = 0)]
    pub drain_rr_last: usize,
    /// Registered load-writeback position per thread for
    /// the rl drain gate (section 3.5); Parent pushes the
    /// VLQ position every cycle, gate reads the register.
    #[state(default = [0; NT])]
    pub ld_wb_pos: [u64; NT],
    #[state(default = 0)]
    pub stores_in_flight: usize,

    // Staged outbound notifications emitted in #[once]
    // (DEV2-S3 skid queues: never overwrite unsent).
    #[state(default = PSQ_DRAIN_PA_QUEUE_EMPTY)]
    staged_drain_pa: PsqDrainPaQueue,
    #[next]
    staged_drain_pa_next: Next<PsqDrainPaQueue>,

    #[state(default = PsqUopDrainedQueue { len: 0, items: [PsqUopDrainedOut { len: 0, items: [PsqUopKey { tid: 0, vsq_pos: 0 }; NT] }; 4] })]
    staged_uop_drained: PsqUopDrainedQueue<NT>,
    #[next]
    staged_uop_drained_next: Next<PsqUopDrainedQueue<NT>>,

    #[state(default = PSQ_REISSUE_QUEUE_EMPTY)]
    staged_reissue_tlb: PsqReissueQueue,
    #[next]
    staged_reissue_tlb_next: Next<PsqReissueQueue>,

    #[state(default = PSQ_DEFERRED_QUEUE_EMPTY)]
    staged_deferred_raw: PsqDeferredQueue,
    #[next]
    staged_deferred_raw_next: Next<PsqDeferredQueue>,

    #[state(default = PSQ_ASYNC_FAULT_QUEUE_EMPTY)]
    staged_async_fault: PsqAsyncFaultQueue,
    #[next]
    staged_async_fault_next: Next<PsqAsyncFaultQueue>,

    #[state(default = PSQ_NC_SC_QUEUE_EMPTY)]
    staged_nc_sc_verdict: PsqNcScQueue,
    #[next]
    staged_nc_sc_verdict_next: Next<PsqNcScQueue>,

    /// Queued W36/W37 events, emitted in order in `#[once]`
    /// (never overwritten unsent; drain rate bounds fill).
    #[state(default = PSQ_RESP_PENDING_QUEUE_EMPTY)]
    staged_resp_pending: PsqRespPendingQueue,
    #[next]
    staged_resp_pending_next: Next<PsqRespPendingQueue>,

    // Layer-1 buffered callee inputs.
    #[pending]
    pending_reserve: PendingBatch<PsqReserveCreditsReq, 8>,
    #[pending(vis = bypass)]
    pending_waddr: PendingBatch<(PsqWriteAddrReq, usize), PSQ_STA_PORTS>,
    #[pending]
    pending_wdata: PendingBatch<(PsqWriteDataReq, usize), PSQ_STD_PORTS>,
    #[pending]
    pending_fwd: Pending<PsqForwardQueryReq>,
    #[pending]
    pending_can_wb: PendingBatch<PsqSetCanWbReq, 4>,
    #[pending]
    pending_redirect: PendingBatch<PsqRedirectCleanReq, 4>,
    #[pending]
    // Width matches the VSQ free-notify burst
    // (VSQ_FREE_NOTIFY_MAX = 16): Parent order 8c fires one
    // cancel_return per FREE/DEALLOC in the same cycle, and a
    // narrower batch silently drops the tail of a bulk squash
    // async-free, leaving stale meta pinning the frontier.
    pending_cancel_return: PendingBatch<PsqUopKey, 16>,
    #[pending]
    pending_zero_part: PendingBatch<PsqUopKey, 4>,
    #[pending]
    pending_w1a_clear: PendingBatch<PsqUopKey, STORE_INSERT_PORTS>,
    #[pending]
    pending_dcache_resp: PendingBatch<PsqDcacheRespIn, 4>,
    #[pending]
    pending_tlb_resp: PendingBatch<PsqTlbRespIn, 8>,
    #[pending]
    pending_settle: Pending<PsqSettlePulsesIn>,
    #[pending]
    pending_replay_search: Pending<PsqReplaySearchReq>,
    #[pending]
    pending_alloc_txn: PendingBatch<(usize, PsqAllocTlbTxnReq), PSQ_STA_PORTS>,
    #[pending]
    pending_ld_wb: PendingBatch<(usize, u64), 4>,
    #[pending]
    pending_drain_ack: PendingBatch<usize, 4>,

    #[caller]
    pub out_drain_pa: Caller<PsqDrainPaReq, ()>,
    #[caller]
    pub out_uop_drained: Caller<PsqUopDrainedOut<NT>, ()>,
    #[caller]
    pub out_reissue_tlb: Caller<PsqReissueTlbOut, ()>,
    #[caller]
    pub out_deferred_raw: Caller<PsqDeferredRawOut, ()>,
    #[caller]
    pub out_async_fault: Caller<PsqAsyncFaultOut, ()>,
    #[caller]
    pub out_nc_sc_verdict: Caller<PsqNcScVerdictOut, ()>,
    #[caller]
    pub out_resp_pending: Caller<PsqRespPendingOut, ()>,

    pub vsq_id_w: u32,
}

impl<const PSQ_SZ: usize, const ORB_SZ: usize, const VSQ_SZ: usize, const NT: usize>
    PhysicalStoreQueueCL<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>
{
    pub fn construct(vsq_id_w: u32) -> Self {
        assert!(VSQ_SZ % NT == 0, "PSQ: VSQ_SZ must divide evenly by NT");
        let mut s = Self::cl_new(vsq_id_w);
        s.free_list = FreeListState::initialized();
        s.free_credits = PSQ_SZ + ORB_SZ;
        s.eorn = ORB_SZ;
        s.boot = false;
        s
    }
}

#[cl_impl]
impl<const PSQ_SZ: usize, const ORB_SZ: usize, const VSQ_SZ: usize, const NT: usize>
    PhysicalStoreQueueCL<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>
{
    fn vsq_pt(&self) -> usize {
        VSQ_SZ / NT
    }

    fn meta_idx(&self, tid: usize, vsq_pos: u64) -> usize {
        let pt = self.vsq_pt();
        tid * pt + ((vsq_pos as usize) % pt)
    }

    fn cur_free_credits(&self) -> usize {
        if self.boot {
            PSQ_SZ + ORB_SZ
        } else {
            self.free_credits
        }
    }

    fn cur_eorn(&self) -> usize {
        if self.boot {
            ORB_SZ
        } else {
            self.eorn
        }
    }

    fn push_resp_pending(&mut self, tid: usize, vsq_pos: u64, set: bool) {
        assert!(
            self.staged_resp_pending.len < 8,
            "PSQ resp_pending event queue overflow: W36/W37 event would be lost"
        );
        let i = self.staged_resp_pending.len;
        self.staged_resp_pending.items[i] = PsqRespPendingOut {
            valid: true,
            tid,
            vsq_pos,
            set,
        };
        self.staged_resp_pending.len += 1;
    }

    fn find_free_tlb_txn(&self, skip_count: usize) -> Option<usize> {
        let mut seen = 0usize;
        let mut n = 0;
        while n < TLB_TXN_SLOTS {
            let i = (self.tlb_txn_cursor + n) % TLB_TXN_SLOTS;
            if !self.tlb_txn[i].pending {
                if seen == skip_count {
                    return Some(i);
                }
                seen += 1;
            }
            n += 1;
        }
        None
    }

    /// True iff a marked entry wants an entry-driven re-issue
    /// slot and holds none yet (PSQ section 3.9). Fresh
    /// `alloc_tlb_txn` is the lower allocation class: it
    /// reserves this slot ahead of its own allocation, so a
    /// same-cycle re-issue is served first (PSQ section 2).
    fn reissue_wants_txn(&self) -> bool {
        let mut e_i = 0;
        while e_i < PSQ_SZ {
            let e = self.entries[e_i];
            if e.allocated && !e.cancel_marked && e.no_valid_translation {
                let mut already_pend = false;
                let mut t_i = 0;
                while t_i < TLB_TXN_SLOTS {
                    if self.tlb_txn[t_i].pending
                        && self.tlb_txn[t_i].entry_driven
                        && self.tlb_txn[t_i].ps_idx == e_i
                    {
                        already_pend = true;
                        break;
                    }
                    t_i += 1;
                }
                if !already_pend {
                    return true;
                }
            }
            e_i += 1;
        }
        false
    }

    fn find_free_beat_tag(&self) -> Option<usize> {
        let mut i = 0;
        while i < PSQ_SZ {
            if !self.outstanding_beats[i].valid {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    // ---- CalleeIfcCL (PSQ §1.1) ----

    #[callee]
    pub fn reserve_credits(&mut self, req: PsqReserveCreditsReq) {
        assert!(req.tid < NT, "PSQ::reserve_credits tid out of range");
        assert!(req.len <= STORE_INSERT_PORTS, "PSQ::reserve_credits len overflow");
        self.pending_reserve.push(req);
    }

    #[callee]
    pub fn alloc_tlb_txn(&mut self, req: PsqAllocTlbTxnReq) -> u32 {
        assert!(req.tid < NT, "PSQ::alloc_tlb_txn tid out of range");
        // Entry-driven priority: skip the slot a pending
        // re-issue will take this cycle, beside the fresh
        // reservations already made this cycle.
        let already = self.pending_alloc_txn.len()
            + if self.reissue_wants_txn() { 1 } else { 0 };
        match self.find_free_tlb_txn(already) {
            Some(slot) => {
                self.pending_alloc_txn.push((slot, req));
                slot as u32
            }
            None => PSQ_TLB_TXN_NONE,
        }
    }

    #[callee]
    pub fn write_addr(&mut self, req: PsqWriteAddrReq) -> PsqWriteAddrResp {
        assert!(req.tid < NT, "PSQ::write_addr tid out of range");
        let pt = self.vsq_pt();
        let mi = req.tid * pt + ((req.vsq_pos as usize) % pt);
        if !self.uop_meta[mi].live
            || self.uop_meta[mi].vsq_pos != req.vsq_pos
            || self.uop_meta[mi].replay_freed
        {
            return PsqWriteAddrResp {
                ok: false,
                ps_idx: PSQ_IDX_NONE,
                free_list_empty: false,
                alloc_gen: 0,
                park_reused: false,
                reuse_elem_set: [0; MAX_FLOW_NUM],
            };
        }
        // Reserve-on-preview (PSQ section 3.1 preview/confirm,
        // DEV2 (2)): park reservations count beside write_addr
        // previews, the returned ps_idx is the slot commit
        // allocates, and a dropped reservation frees its slot
        // at commit instead of shifting later allocations.
        let prior = {
            let mut n = self.pending_waddr.len();
            for (_, slot) in self.pending_wdata.iter() {
                if *slot < PSQ_SZ {
                    n += 1;
                }
            }
            n
        };
        if !lq_support::pure::fl_can_allocate(&self.free_list, 0, prior, false, MAX_FLOW_NUM) {
            return PsqWriteAddrResp {
                ok: false,
                ps_idx: PSQ_IDX_NONE,
                free_list_empty: true,
                alloc_gen: 0,
                park_reused: false,
                reuse_elem_set: [0; MAX_FLOW_NUM],
            };
        }
        let slot = lq_support::pure::fl_allocate_slot(&self.free_list, 0, prior);
        let alloc_gen = (self.entries[slot].alloc_gen.wrapping_add(1)) & 0x7;
        // Park-reuse preview (StoreUnit section 3.1a): the
        // first cflow of a uop with a resident data-only
        // park consumes it in place.
        let mut park_reused = false;
        if self.uop_meta[mi].addr_arrived_cnt == 0 {
            let mut pi = 0usize;
            while pi < PSQ_SZ {
                let pe = self.entries[pi];
                if pe.allocated && pe.data_only && pe.tid == req.tid && pe.vsq_pos == req.vsq_pos {
                    park_reused = true;
                    break;
                }
                pi += 1;
            }
        }
        self.pending_waddr.push((req, slot));
        PsqWriteAddrResp {
            ok: true,
            ps_idx: slot as u32,
            free_list_empty: false,
            alloc_gen,
            park_reused,
            reuse_elem_set: if park_reused {
                req.elem_set
            } else {
                [0; MAX_FLOW_NUM]
            },
        }
    }

    /// Returns `nack: bool` (early-form park only; cflow/resolve always return `false`).
    #[callee]
    pub fn write_data(&mut self, req: PsqWriteDataReq) -> bool {
        assert!(req.tid < NT, "PSQ::write_data tid out of range");
        let mut reserved = PSQ_SZ;
        if req.form == WD_FORM_PARK {
            // Reserve a park slot at preview only when commit
            // will need one: live owner, chain not complete,
            // no park entry resident yet. Overcommit Nacks
            // here (PSQ section 3.2), never silently at commit.
            let pt = self.vsq_pt();
            let mi = req.tid * pt + (req.entry_or_vsq % pt);
            let m = self.uop_meta[mi];
            let chain_complete =
                (m.sta_done || m.zero_part) && m.addr_arrived_cnt >= m.ps_ls_elem_latched;
            let mut park_resident = false;
            let mut pi = 0usize;
            while pi < PSQ_SZ {
                let pe = self.entries[pi];
                if pe.allocated
                    && pe.data_only
                    && pe.tid == req.tid
                    && pe.vsq_pos == req.entry_or_vsq as u64
                {
                    park_resident = true;
                    break;
                }
                pi += 1;
            }
            if m.live
                && m.vsq_pos == req.entry_or_vsq as u64
                && !m.replay_freed
                && !chain_complete
                && !park_resident
            {
                let prior = {
            let mut n = self.pending_waddr.len();
            for (_, slot) in self.pending_wdata.iter() {
                if *slot < PSQ_SZ {
                    n += 1;
                }
            }
            n
        };
                if !lq_support::pure::fl_can_allocate(
                    &self.free_list,
                    0,
                    prior,
                    false,
                    MAX_FLOW_NUM,
                ) {
                    return true; // Nacked early park (PSQ section 3.2)
                }
                reserved = lq_support::pure::fl_allocate_slot(&self.free_list, 0, prior);
            }
        }
        self.pending_wdata.push((req, reserved));
        false
    }

    /// Combinational single-cycle victim selection (PSQ §3.1) + stages replay-free in commit.
    #[callee]
    pub fn replay_search(&mut self, req: PsqReplaySearchReq) -> PsqReplaySearchResp {
        assert!(req.tid < NT, "PSQ::replay_search tid out of range");
        let pt = self.vsq_pt();
        let mut best_found = false;
        let mut best_pos = 0u64;
        let mut best_id = 0u32;

        // Scan youngest-first in (waiting_vsq_pos,
        // psq_resv_ptr[tid]] (PSQ §3.1): W itself is not a
        // victim; the empty arm self-replays W. A data-only
        // park is eligible by its own entry, with no chain
        // to test; the canWB term is vacuous for a park.
        let mut p = self.psq_resv_ptr[req.tid];
        while p > req.waiting_vsq_pos + 1 {
            let cand_pos = p - 1;
            let mi = req.tid * pt + ((cand_pos as usize) % pt);
            let m = self.uop_meta[mi];
            let mut has_park = false;
            let mut pi = 0usize;
            while pi < PSQ_SZ {
                let pe = self.entries[pi];
                if pe.allocated && pe.data_only && pe.tid == req.tid && pe.vsq_pos == cand_pos {
                    has_park = true;
                    break;
                }
                pi += 1;
            }
            if m.live
                && m.vsq_pos == cand_pos
                && !m.can_wb
                && (m.link_head != PSQ_IDX_NONE || has_park)
            {
                best_found = true;
                best_pos = cand_pos;
                best_id = m.vsq_id;
                break;
            }
            p -= 1;
        }
        self.pending_replay_search.set(req);
        PsqReplaySearchResp {
            found: best_found,
            victim_vsq_id: best_id,
            victim_vsq_pos: best_pos,
        }
    }

    #[callee]
    pub fn forward_query(&mut self, req: PsqForwardQueryReq) {
        assert!(req.len <= LOAD_PORTS, "PSQ::forward_query len exceeds LOAD_PORTS");
        self.pending_fwd.set(req);
    }

    #[callee]
    pub fn set_can_wb(&mut self, req: PsqSetCanWbReq) {
        assert!(req.tid < NT, "PSQ::set_can_wb tid out of range");
        assert!(
            !self.pending_can_wb.is_full(),
            "PSQ::set_can_wb batch overflow: canWB edge would be lost"
        );
        self.pending_can_wb.push(req);
    }

    #[callee]
    pub fn redirect_clean(&mut self, req: PsqRedirectCleanReq) {
        assert!(req.tid < NT, "PSQ::redirect_clean tid out of range");
        assert!(
            !self.pending_redirect.is_full(),
            "PSQ::redirect_clean batch overflow: redirect would be lost"
        );
        self.pending_redirect.push(req);
    }

    #[callee]
    pub fn cancel_return(&mut self, req: PsqUopKey) {
        assert!(req.tid < NT, "PSQ::cancel_return tid out of range");
        // Fail loud, never drop: a lost cancel_return leaks
        // credits and pins the frontier (Parent order 8c).
        assert!(
            !self.pending_cancel_return.is_full(),
            "PSQ::cancel_return listener batch overflow: free edge would be lost"
        );
        self.pending_cancel_return.push(req);
    }

    #[callee]
    pub fn zero_participation_release(&mut self, req: PsqUopKey) {
        assert!(req.tid < NT, "PSQ::zero_participation_release tid out of range");
        self.pending_zero_part.push(req);
    }

    #[callee]
    pub fn w1a_alloc_clear(&mut self, req: PsqUopKey) {
        assert!(req.tid < NT, "PSQ::w1a_alloc_clear tid out of range");
        self.pending_w1a_clear.push(req);
    }

    #[callee]
    pub fn dcache_store_resp(&mut self, req: PsqDcacheRespIn) {
        self.pending_dcache_resp.push(req);
    }

    #[callee]
    pub fn tlb_resp(&mut self, req: PsqTlbRespIn) {
        self.pending_tlb_resp.push(req);
    }

    #[callee]
    pub fn settle_pulses(&mut self, req: PsqSettlePulsesIn) {
        self.pending_settle.set(req);
    }

    // ---- Combinational reads (PSQ §1.2) ----

    #[callee]
    pub fn peek_drain_pa(&self) -> PsqDrainPaReq {
        if self.staged_drain_pa.len > 0 {
            self.staged_drain_pa.items[0]
        } else {
            PSQ_DRAIN_PA_REQ_EMPTY
        }
    }

    #[callee]
    pub fn read_forward_resp(&self, slot: usize) -> PsqForwardResp {
        assert!(slot < LOAD_PORTS, "PSQ::read_forward_resp slot out of range");
        self.fwd_resp_buf[slot]
    }

    #[callee]
    pub fn read_uop_entry_info(&self, key: (usize, u64)) -> PsqUopEntryInfo {
        let (tid, vsq_pos) = key;
        if tid >= NT {
            return PSQ_UOP_ENTRY_INFO_EMPTY;
        }
        let pt = self.vsq_pt();
        let mi = tid.wrapping_mul(pt).wrapping_add((vsq_pos as usize).wrapping_rem(pt));
        if !self.uop_meta[mi].live || self.uop_meta[mi].vsq_pos != vsq_pos {
            return PSQ_UOP_ENTRY_INFO_EMPTY;
        }
        let head = self.uop_meta[mi].link_head;
        if head == PSQ_IDX_NONE || (head as usize) >= PSQ_SZ {
            return PSQ_UOP_ENTRY_INFO_EMPTY;
        }
        let ps_idx = head as usize;
        let e = self.entries[ps_idx];
        if !e.allocated || e.cancel_marked {
            return PSQ_UOP_ENTRY_INFO_EMPTY;
        }
        let line_off = (e.line_paddr & 0x3F) as usize;
        let n = if e.size > 8 { 8usize } else { e.size as usize };
        let mut rs2_val = 0u64;
        let mut i = 0usize;
        while i < n {
            let bk = (line_off + i) % VLENB;
            rs2_val |= (e.data[bk] as u64).wrapping_shl((i * 8) as u32);
            i = i.wrapping_add(1);
        }
        PsqUopEntryInfo {
            valid: true,
            ps_idx,
            alloc_gen: e.alloc_gen,
            addr_valid: e.addr_valid,
            data_arrived: e.data_arrived,
            line_paddr: e.line_paddr,
            memory_type: e.memory_type,
            size: e.size,
            rs2_data: rs2_val,
            is_sc: e.is_sc,
            is_atom_w: e.is_atom_w,
        }
    }

    #[callee]
    pub fn is_sta_done(&self, key: (usize, u64)) -> bool {
        let (tid, vsq_pos) = key;
        if tid >= NT {
            return false;
        }
        let pt = self.vsq_pt();
        let mi = tid.wrapping_mul(pt).wrapping_add((vsq_pos as usize).wrapping_rem(pt));
        self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == vsq_pos && self.uop_meta[mi].sta_done
    }

    /// Chain-completeness query for STD park-first form selection
    /// (StoreUnit §3.3 #1 scalar / §3.5 #2 vector): true only when
    /// STA has released and every cflow has arrived
    /// (`addr_arrived_cnt >= ps_ls_elem_latched`). `sta_done` alone
    /// precedes full residency on a multi-cflow uop (PSQ §3.1), so
    /// an STD keyed on it scatters over a partial chain and the
    /// unarrived cflows never receive data. A declared
    /// zero-participation uop is vacuously complete (0 of 0
    /// cflows unarrived, PSQ §3.0): its STD scatters over the
    /// empty chain and never parks. This is not the
    /// `cflow-resident` fact, whose `sta_done` conjunct stays
    /// false for a zero-participation uop (§1.2).
    #[callee]
    pub fn is_chain_complete(&self, key: (usize, u64)) -> bool {
        let (tid, vsq_pos) = key;
        if tid >= NT {
            return false;
        }
        let pt = self.vsq_pt();
        let mi = tid.wrapping_mul(pt).wrapping_add((vsq_pos as usize).wrapping_rem(pt));
        let m = &self.uop_meta[mi];
        m.live
            && m.vsq_pos == vsq_pos
            && (m.sta_done || m.zero_part)
            && m.addr_arrived_cnt >= m.ps_ls_elem_latched
    }

    /// Rl gate frontier push (section 3.5): Parent routes
    /// the VLQ load-writeback position every cycle.
    #[callee]
    pub fn ld_wb_tick(&mut self, tick: (usize, u64)) {
        self.pending_ld_wb.push(tick);
    }

    /// Drain accept (section 3.5): the downstream consumer
    /// accepted the beat with this outstanding tag; the
    /// entry pops and its credit returns at the accept.
    #[callee]
    pub fn drain_ack(&mut self, tag: usize) {
        assert!(
            !self.pending_drain_ack.is_full(),
            "PSQ::drain_ack batch overflow: accept would be lost"
        );
        self.pending_drain_ack.push(tag);
    }

    /// Chain nodes in link order for per-cflow STD routing.
    #[callee]
    pub fn read_chain(&self, key: (usize, u64)) -> PsqChainOut {
        let (tid, vsq_pos) = key;
        let mut out = PSQ_CHAIN_OUT_EMPTY;
        if tid >= NT {
            return out;
        }
        let pt = self.vsq_pt();
        let mi = tid.wrapping_mul(pt).wrapping_add((vsq_pos as usize).wrapping_rem(pt));
        let m = self.uop_meta[mi];
        if !m.live || m.vsq_pos != vsq_pos {
            return out;
        }
        let mut cur = m.link_head;
        let mut hops = 0usize;
        while cur != PSQ_IDX_NONE && hops < PSQ_SZ && out.len < MAX_FLOW_NUM {
            let eid = cur as usize;
            if eid >= PSQ_SZ {
                break;
            }
            let e = self.entries[eid];
            if e.allocated && !e.data_only && e.tid == tid && e.vsq_pos == vsq_pos {
                out.items[out.len] = PsqChainItem {
                    ps_idx: eid,
                    alloc_gen: e.alloc_gen,
                    bank_map: e.bank_map,
                    bank_to_reg: e.bank_to_reg,
                };
                out.len += 1;
            }
            cur = e.link_next;
            hops += 1;
        }
        out
    }

    /// Bridge settled query for the core adapter: the STA plan
    /// needs no (re-)presentation because STA released
    /// (`sta_done`) or zero-participation was declared (W19,
    /// PSQ §3.0, which sets neither `sta_done` nor
    /// `link_head`). Replay suppression keys on this, never
    /// on `sta_done` alone.
    #[callee]
    pub fn is_sta_settled_ext(&self, key: (usize, u64)) -> bool {
        let (tid, vsq_pos) = key;
        if tid >= NT {
            return false;
        }
        let pt = self.vsq_pt();
        let mi = tid.wrapping_mul(pt).wrapping_add((vsq_pos as usize).wrapping_rem(pt));
        let m = &self.uop_meta[mi];
        m.live && m.vsq_pos == vsq_pos && (m.sta_done || m.zero_part)
    }

    #[callee]
    pub fn is_uop_globally_drained(&self, key: (usize, u64)) -> bool {
        let (tid, vsq_pos) = key;
        if tid >= NT {
            return true;
        }
        let pt = self.vsq_pt();
        let mi = tid.wrapping_mul(pt).wrapping_add((vsq_pos as usize).wrapping_rem(pt));
        if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == vsq_pos {
            if !self.uop_meta[mi].can_wb
                || !self.uop_meta[mi].sta_done
                || self.uop_meta[mi].addr_arrived_cnt < self.uop_meta[mi].ps_ls_elem_latched
                || self.uop_meta[mi].link_head != PSQ_IDX_NONE
            {
                return false;
            }
        }
        let mut i = 0usize;
        while i < PSQ_SZ {
            let ob = self.outstanding_beats[i];
            if ob.valid && ob.tid == tid && ob.vsq_pos == vsq_pos {
                return false;
            }
            i = i.wrapping_add(1);
        }
        true
    }

    #[callee]
    pub fn free_credits_read(&self) -> usize {
        self.cur_free_credits()
    }

    #[callee]
    pub fn free_credits_read_ext(&self) -> usize {
        self.cur_free_credits()
    }

    #[callee]
    pub fn eorn_read(&self) -> usize {
        self.cur_eorn()
    }

    #[callee]
    pub fn outstanding_credits_read(&self, tid: usize) -> usize {
        assert!(tid < NT, "PSQ::outstanding_credits_read tid out of range");
        self.outstanding_credits[tid]
    }

    #[callee]
    pub fn stores_in_flight_read(&self) -> usize {
        self.stores_in_flight
    }

    /// Compute live per-thread PSQ frontiers (PSQ §3.8):
    /// prefix folds over live metas in VSQ order. Each
    /// fold's value is its oldest holding entry (min),
    /// published min-1; settled (drained / zero-participation),
    /// placeholder, and cancel-marked entries hold no fold.
    #[callee]
    pub fn frontiers_read(&self, key: (usize, u64)) -> PsqFrontiers {
        let (tid, tip_pos) = key;
        if tid >= NT {
            return PSQ_FRONTIERS_EMPTY;
        }
        let pt = self.vsq_pt();
        let w = self.vsq_id_w;
        let tip = if tip_pos > self.psq_resv_ptr[tid] {
            tip_pos
        } else {
            self.psq_resv_ptr[tid]
        };
        let mut any_live = false;
        let mut hold_addr = u64::MAX;
        let mut hold_data = u64::MAX;
        let mut hold_drain = u64::MAX;
        let mut hold_vis = u64::MAX;
        let mut hold_retire = u64::MAX;
        let mut hold_cmt = u64::MAX;
        let mut stores_to_wb = 0usize;
        let mut k = 0usize;
        while k < pt {
            let m = self.uop_meta[tid * pt + k];
            if m.live {
                let drained_form = m.sta_done && m.link_head == PSQ_IDX_NONE;
                let settled = drained_form || (m.zero_part && m.link_head == PSQ_IDX_NONE);
                let placeholder = m.barrier && m.ns_ls_elem_resv == 0;
                if !settled && !placeholder {
                    // Cancel-marked stays an sq_empty
                    // candidate until physical free.
                    any_live = true;
                }
                if m.can_wb && m.link_head != PSQ_IDX_NONE && !m.cancelled {
                    stores_to_wb += 1;
                }
                if !m.cancelled {
                    let mut has_unaddr = !settled && !m.sta_done;
                    let mut has_undata = !settled && !m.sta_done;
                    let has_undrain = !settled && (m.link_head != PSQ_IDX_NONE || !m.sta_done);
                    let mut has_unvis = !settled && !m.sta_done;
                    let mut resident = m.sta_done && m.addr_arrived_cnt == m.ps_ls_elem_latched;
                    let mut raw_complete = resident;
                    let mut cur = m.link_head;
                    let mut hops = 0usize;
                    while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
                        let e = self.entries[cur as usize];
                        if !e.allocated || e.cancel_marked || e.no_valid_translation {
                            resident = false;
                        }
                        if !e.allocated || e.cancel_marked {
                            raw_complete = false;
                        } else if !e.has_exception && !e.raw_check_settled {
                            raw_complete = false;
                        }
                        if e.allocated && !e.cancel_marked && !e.has_exception {
                            if !e.addr_valid {
                                has_unaddr = true;
                            }
                            if !e.data_valid {
                                has_undata = true;
                            }
                            if !e.raw_check_settled {
                                has_unvis = true;
                            }
                        }
                        cur = e.link_next;
                        hops += 1;
                    }
                    if hops != m.ps_ls_elem_latched as usize {
                        resident = false;
                        raw_complete = false;
                    }
                    if !placeholder && !settled {
                        if !m.can_wb && !(resident && raw_complete) && m.vsq_pos < hold_retire {
                            hold_retire = m.vsq_pos;
                        }
                        if !(resident && raw_complete) && m.vsq_pos < hold_cmt {
                            hold_cmt = m.vsq_pos;
                        }
                    }
                    if has_unaddr && m.vsq_pos < hold_addr {
                        hold_addr = m.vsq_pos;
                    }
                    if has_undata && m.vsq_pos < hold_data {
                        hold_data = m.vsq_pos;
                    }
                    if has_undrain && m.vsq_pos < hold_drain {
                        hold_drain = m.vsq_pos;
                    }
                    if has_unvis && m.vsq_pos < hold_vis {
                        hold_vis = m.vsq_pos;
                    }
                }
            }
            k += 1;
        }
        // Outstanding beats are drained (accept-completion):
        // they hold no drain/visibility fold; resp_frontier
        // (VSQ) tracks their responses for fence/CBO gates.
        let mut oi = 0usize;
        while oi < PSQ_SZ {
            let ob = self.outstanding_beats[oi];
            if ob.valid && ob.tid == tid {
                any_live = true;
            }
            oi = oi.wrapping_add(1);
        }
        PsqFrontiers {
            st_addr_ready: if hold_addr == u64::MAX {
                types::pure::age_key(tip, w)
            } else {
                types::pure::age_key(hold_addr.wrapping_sub(1), w)
            },
            data_ready: if hold_data == u64::MAX {
                types::pure::age_key(tip, w)
            } else {
                types::pure::age_key(hold_data.wrapping_sub(1), w)
            },
            drain: if hold_drain == u64::MAX {
                types::pure::age_key(tip, w)
            } else {
                types::pure::age_key(hold_drain.wrapping_sub(1), w)
            },
            visibility: if hold_vis == u64::MAX {
                types::pure::age_key(tip, w)
            } else {
                types::pure::age_key(hold_vis.wrapping_sub(1), w)
            },
            st_addr_ready_pos: if hold_addr == u64::MAX { tip } else { hold_addr },
            data_ready_pos: if hold_data == u64::MAX { tip } else { hold_data },
            drain_pos: if hold_drain == u64::MAX { tip } else { hold_drain },
            visibility_pos: if hold_vis == u64::MAX { tip } else { hold_vis },
            tip_pos: tip,
            sq_empty: !any_live,
            retire_ready_pos: if hold_retire == u64::MAX {
                tip
            } else {
                hold_retire
            },
            psq_cmt_ptr: if hold_cmt == u64::MAX { tip } else { hold_cmt },
            stores_to_wb,
        }
    }

    /// Per-uop `cflow-resident` fact (PSQ §1.2).
    #[callee]
    pub fn is_cflow_resident(&self, req: PsqUopKey) -> bool {
        let mi = self.meta_idx(req.tid, req.vsq_pos);
        let m = self.uop_meta[mi];
        if !m.live || m.vsq_pos != req.vsq_pos || !m.sta_done {
            return false;
        }
        if m.addr_arrived_cnt != m.ps_ls_elem_latched {
            return false;
        }
        let mut cur = m.link_head;
        let mut hops = 0usize;
        while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
            let e = self.entries[cur as usize];
            if !e.allocated || e.no_valid_translation || e.cancel_marked {
                return false;
            }
            cur = e.link_next;
            hops += 1;
        }
        hops == (m.ps_ls_elem_latched as usize)
    }

    /// Per-uop `raw_check_complete` fact (PSQ §1.2, §3.4).
    #[callee]
    pub fn is_raw_check_complete(&self, req: PsqUopKey) -> bool {
        let mi = self.meta_idx(req.tid, req.vsq_pos);
        let m = self.uop_meta[mi];
        if !m.live || m.vsq_pos != req.vsq_pos || !m.sta_done {
            return false;
        }
        if m.addr_arrived_cnt != m.ps_ls_elem_latched {
            return false;
        }
        let mut cur = m.link_head;
        let mut hops = 0usize;
        while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
            let e = self.entries[cur as usize];
            if !e.allocated || e.cancel_marked {
                return false;
            }
            if !e.has_exception && !e.raw_check_settled {
                return false;
            }
            cur = e.link_next;
            hops += 1;
        }
        hops == (m.ps_ls_elem_latched as usize)
    }

    /// Bridge settled form of `raw_check_complete` for the
    /// core adapter store-response gate: a declared
    /// zero-participation uop has no address to check, so
    /// the check is vacuously settled (the §1.2 fact itself
    /// keeps its `sta_done` conjunct and reads false).
    #[callee]
    pub fn is_raw_settled_ext(&self, req: PsqUopKey) -> bool {
        let mi = self.meta_idx(req.tid, req.vsq_pos);
        let m = self.uop_meta[mi];
        if m.live && m.vsq_pos == req.vsq_pos && m.zero_part {
            return true;
        }
        if !m.live || m.vsq_pos != req.vsq_pos || !m.sta_done {
            return false;
        }
        if m.addr_arrived_cnt != m.ps_ls_elem_latched {
            return false;
        }
        let mut cur = m.link_head;
        let mut hops = 0usize;
        while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
            let e = self.entries[cur as usize];
            if !e.allocated || e.cancel_marked {
                return false;
            }
            if !e.has_exception && !e.raw_check_settled {
                return false;
            }
            cur = e.link_next;
            hops += 1;
        }
        hops == (m.ps_ls_elem_latched as usize)
    }

    // ---- ONCE: emit staged outbound calls ----

    #[once]
    pub fn up_emit(&mut self) {
        // DEV2-S3: each staged channel emits its oldest
        // queued payload; an unsent payload holds its slot
        // and producers queue behind it, never overwrite.
        if self.staged_drain_pa.len > 0
            && self.out_drain_pa.try_call(self.staged_drain_pa.items[0]).is_some()
        {
            let mut rest = PSQ_DRAIN_PA_QUEUE_EMPTY;
            let mut i = 1usize;
            while i < self.staged_drain_pa.len {
                rest.items[i - 1] = self.staged_drain_pa.items[i];
                i += 1;
            }
            rest.len = self.staged_drain_pa.len - 1;
            self.staged_drain_pa_next.set(rest);
        }
        if self.staged_uop_drained.len > 0
            && self.out_uop_drained.try_call(self.staged_uop_drained.items[0]).is_some()
        {
            let mut rest = PsqUopDrainedQueue {
                len: 0,
                items: [PsqUopDrainedOut {
                    len: 0,
                    items: [PsqUopKey { tid: 0, vsq_pos: 0 }; NT],
                }; 4],
            };
            let mut i = 1usize;
            while i < self.staged_uop_drained.len {
                rest.items[i - 1] = self.staged_uop_drained.items[i];
                i += 1;
            }
            rest.len = self.staged_uop_drained.len - 1;
            self.staged_uop_drained_next.set(rest);
        }
        if self.staged_reissue_tlb.len > 0
            && self.out_reissue_tlb.try_call(self.staged_reissue_tlb.items[0]).is_some()
        {
            let mut rest = PSQ_REISSUE_QUEUE_EMPTY;
            let mut i = 1usize;
            while i < self.staged_reissue_tlb.len {
                rest.items[i - 1] = self.staged_reissue_tlb.items[i];
                i += 1;
            }
            rest.len = self.staged_reissue_tlb.len - 1;
            self.staged_reissue_tlb_next.set(rest);
        }
        if self.staged_deferred_raw.len > 0
            && self.out_deferred_raw.try_call(self.staged_deferred_raw.items[0]).is_some()
        {
            let mut rest = PSQ_DEFERRED_QUEUE_EMPTY;
            let mut i = 1usize;
            while i < self.staged_deferred_raw.len {
                rest.items[i - 1] = self.staged_deferred_raw.items[i];
                i += 1;
            }
            rest.len = self.staged_deferred_raw.len - 1;
            self.staged_deferred_raw_next.set(rest);
        }
        if self.staged_async_fault.len > 0
            && self.out_async_fault.try_call(self.staged_async_fault.items[0]).is_some()
        {
            let mut rest = PSQ_ASYNC_FAULT_QUEUE_EMPTY;
            let mut i = 1usize;
            while i < self.staged_async_fault.len {
                rest.items[i - 1] = self.staged_async_fault.items[i];
                i += 1;
            }
            rest.len = self.staged_async_fault.len - 1;
            self.staged_async_fault_next.set(rest);
        }
        if self.staged_nc_sc_verdict.len > 0
            && self.out_nc_sc_verdict.try_call(self.staged_nc_sc_verdict.items[0]).is_some()
        {
            let mut rest = PSQ_NC_SC_QUEUE_EMPTY;
            let mut i = 1usize;
            while i < self.staged_nc_sc_verdict.len {
                rest.items[i - 1] = self.staged_nc_sc_verdict.items[i];
                i += 1;
            }
            rest.len = self.staged_nc_sc_verdict.len - 1;
            self.staged_nc_sc_verdict_next.set(rest);
        }
        if self.staged_resp_pending.len > 0 {
            let mut sent = 0usize;
            while sent < self.staged_resp_pending.len
                && self
                    .out_resp_pending
                    .try_call(self.staged_resp_pending.items[sent])
                    .is_some()
            {
                sent += 1;
            }
            if sent > 0 {
                let mut rest = PSQ_RESP_PENDING_QUEUE_EMPTY;
                let mut i = 0usize;
                while sent + i < self.staged_resp_pending.len {
                    rest.items[i] = self.staged_resp_pending.items[sent + i];
                    i += 1;
                }
                rest.len = i;
                self.staged_resp_pending_next.set(rest);
            }
        }
    }

    // ---- COMMIT ----

    #[commit]
    pub fn commit_state(&mut self) {
        lq_support::pure::fl_ensure_init(&mut self.free_list);
        if self.boot {
            self.free_credits = PSQ_SZ + ORB_SZ;
            self.eorn = ORB_SZ;
            self.boot = false;
        }

        let pt = self.vsq_pt();
        let mut free_mask = ENTRY_MASK_EMPTY;
        let mut alloc_confirmed = 0usize;

        // Clear previous cycle's forward response buffer.
        let mut f_s = 0;
        while f_s < LOAD_PORTS {
            self.fwd_resp_buf[f_s] = PSQ_FWD_RESP_EMPTY;
            f_s += 1;
        }

        // 0. Clock the 3-stage settle_record delay lines and apply RAW settle pulses (§2).
        let settle_in = self.pending_settle.try_consume().unwrap_or(PsqSettlePulsesIn {
            sta_pulse: false,
            deferred_pulse: false,
        });
        let sta_leaving = self.settle_sta_pipe[2];
        self.settle_sta_pipe[2] = self.settle_sta_pipe[1];
        self.settle_sta_pipe[1] = self.settle_sta_pipe[0];
        self.settle_sta_pipe[0] = [SETTLE_PAIR_EMPTY; PSQ_STA_PORTS];


        if settle_in.sta_pulse {
            let mut k = 0;
            while k < PSQ_STA_PORTS {
                let sp = sta_leaving[k];
                if sp.valid
                    && sp.slot < PSQ_SZ
                    && self.entries[sp.slot].allocated
                    && !self.entries[sp.slot].cancel_marked
                    && self.entries[sp.slot].alloc_gen == sp.alloc_gen
                {
                    self.entries[sp.slot].raw_check_settled = true;
                }
                k += 1;
            }
        }
        if settle_in.deferred_pulse && self.settle_def_q_len > 0 {
            // Oldest held pair settles (DEV2-S3 FIFO form).
            let sp = self.settle_def_q[0];
            let mut qi = 1usize;
            while qi < self.settle_def_q_len {
                self.settle_def_q[qi - 1] = self.settle_def_q[qi];
                qi += 1;
            }
            self.settle_def_q_len -= 1;
            if sp.valid
                && sp.slot < PSQ_SZ
                && self.entries[sp.slot].allocated
                && !self.entries[sp.slot].cancel_marked
                && self.entries[sp.slot].alloc_gen == sp.alloc_gen
            {
                self.entries[sp.slot].raw_check_settled = true;
            }
        }

        // 1. W1a allocation clear listener (born-clean before promotion, PSQ §1.1).
        for wk in self.pending_w1a_clear.drain() {
            let mi = wk.tid * pt + ((wk.vsq_pos as usize) % pt);
            // Incarnation check: a clear for a dead occupant of
            // this meta slot never clears the live meta.
            if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == wk.vsq_pos {
                self.uop_meta[mi] = PSQ_UOP_META_EMPTY;
            }
        }

        // 2. redirect_clean mark & frontier re-base (PSQ §3.7).
        // Batched: every redirect presented this cycle applies;
        // the list also gates step-12 write_addr drops.
        let mut redirs = [PSQ_REDIRECT_CLEAN_EMPTY; 4];
        let mut redir_len = 0usize;
        for rc in self.pending_redirect.drain() {
            redirs[redir_len] = rc;
            redir_len += 1;
        }
        let mut redir_i = 0usize;
        while redir_i < redir_len {
            let rc = redirs[redir_i];
            redir_i += 1;
            // Re-base reservation pointer by I19 min-rule.
            if rc.vsq_snap_pos < self.psq_resv_ptr[rc.tid] {
                self.psq_resv_ptr[rc.tid] = rc.vsq_snap_pos;
            }
            let mut i = 0;
            while i < PSQ_SZ {
                let e = self.entries[i];
                if e.allocated && e.tid == rc.tid && e.vsq_pos >= rc.vsq_snap_pos {
                    let mi = rc.tid * pt + ((e.vsq_pos as usize) % pt);
                    if e.in_flight {
                        // Beat already issued downstream
                        // (section 3.5 pop-on-accept): the
                        // accept pops it; cancel must not
                        // free or double-pay its credit.
                        i += 1;
                        continue;
                    }
                    assert!(
                        !self.uop_meta[mi].can_wb,
                        "PSQ::redirect_clean attempted to cancel a canWB entry"
                    );
                    self.entries[i].allocated = false;
                    self.entries[i].addr_valid = false;
                    self.entries[i].data_valid = false;
                    self.entries[i].has_exception = false;
                    self.entries[i].no_valid_translation = false;
                    self.entries[i].in_flight = false;
                    self.entries[i].cancel_marked = true;
                    free_mask = crate::cl::lsq_v2::lq_support::pure::mask_set(free_mask, i);
                    // Per-entry cancel free pays 1 credit (except data-only park, §3.0, §3.7).
                    if !e.data_only && self.uop_meta[mi].ns_ls_elem_resv > 0 {
                        self.uop_meta[mi].ns_ls_elem_resv -= 1;
                        self.free_credits += 1;
                        self.outstanding_credits[rc.tid] -= 1;
                    }
                    // Void settle_record pairs for this slot.
                    let mut stg = 0;
                    while stg < 3 {
                        let mut p = 0;
                        while p < PSQ_STA_PORTS {
                            if self.settle_sta_pipe[stg][p].valid
                                && self.settle_sta_pipe[stg][p].slot == i
                            {
                                self.settle_sta_pipe[stg][p] = SETTLE_PAIR_EMPTY;
                            }
                            p += 1;
                        }
                        stg += 1;
                    }
                    // Held deferred settle pairs for this
                    // slot stay in the FIFO: the RAW pulse
                    // still arrives and the apply arm drops
                    // it on cancel_marked/alloc_gen, keeping
                    // pulse-to-pair order exact.
                    self.entries[i].deferred_pending = false;

                }
                i += 1;
            }
            // Clear sta_done & link_head and mark replay_freed on canceled meta records
            // so in-flight STA cflows from StoreUnit.sta_s1 arriving before cancel_return
            // cannot allocate orphaned PSQ entries.
            let mut m_i = 0;
            while m_i < pt {
                let mi = rc.tid * pt + m_i;
                if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos >= rc.vsq_snap_pos {
                    self.uop_meta[mi].cancelled = true;
                    self.uop_meta[mi].sta_done = false;
                    self.uop_meta[mi].addr_arrived_cnt = 0;
                    self.uop_meta[mi].replay_freed = true;
                    self.uop_meta[mi].link_head = PSQ_IDX_NONE;
                    self.uop_meta[mi].link_tail = PSQ_IDX_NONE;
                }
                m_i += 1;
            }
        }

        // 3. Forward query evaluation against committed state (PSQ §3.3).
        if let Some(fq) = self.pending_fwd.try_consume() {
            let mut q_i = 0;
            while q_i < fq.len {
                let q = fq.reqs[q_i];
                if q.valid {
                    let q_line = q.line_paddr & !0x3F;
                    let q_cacheable = types::pure::is_cacheable(q.memory_type);
                    let q_side_effect = (q.memory_type & 0b110) != 0;

                    let mut best_found = false;
                    let mut best_idx = 0usize;
                    let mut best_class = 0u8; // 1=blocker, 2=supplier, 3=type_blocked
                    let mut best_full_cover_cnt = 0usize;

                    let mut i = 0;
                    while i < PSQ_SZ {
                        let e = self.entries[i];
                        let in_win = e.allocated
                            && !e.data_only
                            && !e.cancel_marked
                            && !e.has_exception
                            && !(e.is_sc && e.sc_state == SC_STATE_FAILED)
                            && !e.no_valid_translation
                            && e.addr_valid
                            && e.tid == q.tid
                            && types::pure::is_before(e.vsq_id, q.sq_snap, self.vsq_id_w)
                            && !(q.pair_vsq_ref_valid && q.pair_vsq_ref == e.vsq_id);
                        if in_win && (e.line_paddr & !0x3F) == q_line && (e.byte_present & q.byte_set) != 0
                        {
                            // Type gate classifies first: a
                            // non-cacheable pair is type-blocked
                            // whatever the CBO class; the blocker
                            // arm is cacheable maintenance only.
                            // A failed SC is in no class and
                            // falls through to older entries.
                            let cls = if !(q_cacheable && types::pure::is_cacheable(e.memory_type)) {
                                3u8 // type-blocked
                            } else if e.cbo_class != CBO_NONE && e.cbo_class != CBO_ZERO {
                                1u8 // non-zero CBO blocker
                            } else {
                                2u8 // supplier
                            };

                            if !best_found
                                || types::pure::is_after(
                                    e.vsq_id,
                                    self.entries[best_idx].vsq_id,
                                    self.vsq_id_w,
                                )
                            {
                                best_found = true;
                                best_idx = i;
                                best_class = cls;
                                best_full_cover_cnt = if cls == 2 && (e.byte_present & q.byte_set) == q.byte_set {
                                    1
                                } else {
                                    0
                                };
                            } else if e.vsq_id == self.entries[best_idx].vsq_id
                                && cls == 2
                                && (e.byte_present & q.byte_set) == q.byte_set
                            {
                                best_full_cover_cnt += 1;
                            }
                        }
                        i += 1;
                    }

                    let mut ob_found = false;
                    let mut ob_block_ref = 0u32;
                    if !best_found {
                        let mut oi = 0usize;
                        while oi < PSQ_SZ {
                            let ob = self.outstanding_beats[oi];
                            if ob.valid
                                && ob.tid == q.tid
                                && (ob.paddr & !0x3F) == q_line
                                && types::pure::is_before(ob.vsq_id, q.sq_snap, self.vsq_id_w)
                                && !(q.pair_vsq_ref_valid && q.pair_vsq_ref == ob.vsq_id)
                            {
                                if !ob_found
                                    || types::pure::is_after(ob.vsq_id, ob_block_ref, self.vsq_id_w)
                                {
                                    ob_found = true;
                                    ob_block_ref = ob.vsq_id;
                                }
                            }
                            oi = oi.wrapping_add(1);
                        }
                    }

                    // Rule 1 exception guard (PSQ §3.3): a
                    // drained store in (visibility, sq_snap)
                    // whose beat is no longer outstanding.
                    // Its RAW fire already passed, so no
                    // future fire protects this load, and
                    // its beat may not be visible to the PA
                    // read yet. A merely pre-STA older store
                    // does not guard: the load completes
                    // speculatively and RAW registration
                    // (visibility before sq_snap) catches
                    // its future STA fire.
                    let mut drained_in_window = false;
                    if !best_found
                        && !ob_found
                        && types::pure::is_before(q.visibility, q.sq_snap, self.vsq_id_w)
                    {
                        let mut mi = q.tid * pt;
                        while mi < (q.tid + 1) * pt {
                            let m = self.uop_meta[mi];
                            if m.live
                                && m.sta_done
                                && !m.zero_part
                                && !m.cancelled
                                && m.link_head == PSQ_IDX_NONE
                                && types::pure::is_after(m.vsq_id, q.visibility, self.vsq_id_w)
                                && types::pure::is_before(m.vsq_id, q.sq_snap, self.vsq_id_w)
                                && !(q.pair_vsq_ref_valid && q.pair_vsq_ref == m.vsq_id)
                            {
                                drained_in_window = true;
                                break;
                            }
                            mi += 1;
                        }
                    }

                    self.fwd_resp_buf[q.slot] = if !best_found && ob_found {
                        PsqForwardResp {
                            valid: true,
                            outcome: FWD_OUT_INCOMPLETE,
                            data: [0; VLENB],
                            mask: 0,
                            block_ref: ob_block_ref,
                        }
                    } else if !best_found && drained_in_window {
                        // Rule 1 exception (PSQ §3.3): no
                        // candidate, no outstanding beat, a
                        // drained store in the window, and
                        // the visibility frontier still lags
                        // sq_snap. The drained store left the
                        // PSQ before its beat is visible to
                        // the PA read (committed fast drain
                        // breaks the RAW N-1 residence
                        // assumption); a miss would read
                        // stale. Incomplete (LRQ C_SMF) with
                        // block_ref = the frontier holder key
                        // (published frontier is min-1 form,
                        // holder = visibility + 1 in ring
                        // space): the load replays after the
                        // frontier passes the holder and
                        // re-queries. Frontier compare plus
                        // meta scan, off the candidate/hit
                        // path.
                        PsqForwardResp {
                            valid: true,
                            outcome: FWD_OUT_INCOMPLETE,
                            data: [0; VLENB],
                            mask: 0,
                            block_ref: q.visibility.wrapping_add(1)
                                & 1u32
                                    .wrapping_shl(self.vsq_id_w)
                                    .wrapping_sub(1),
                        }
                    } else if !best_found {
                        PsqForwardResp {
                            valid: true,
                            outcome: FWD_OUT_MISS,
                            data: [0; VLENB],
                            mask: 0,
                            block_ref: 0,
                        }
                    } else {
                        let win = self.entries[best_idx];
                        if best_class == 1 {
                            PsqForwardResp {
                                valid: true,
                                outcome: FWD_OUT_CBO_BLOCKED,
                                data: [0; VLENB],
                                mask: 0,
                                block_ref: win.vsq_id,
                            }
                        } else if best_class == 3 {
                            PsqForwardResp {
                                valid: true,
                                outcome: if q_side_effect {
                                    FWD_OUT_MISS
                                } else {
                                    FWD_OUT_INCOMPLETE
                                },
                                data: [0; VLENB],
                                mask: 0,
                                block_ref: win.vsq_id,
                            }
                        } else {
                            // Supplier arm
                            let full_cover = (win.byte_present & q.byte_set) == q.byte_set
                                && best_full_cover_cnt == 1;
                            let sc_pending = win.is_sc && win.sc_state == SC_STATE_PENDING;
                            let sc_failed = win.is_sc && win.sc_state == SC_STATE_FAILED;
                            if sc_failed {
                                PsqForwardResp {
                                    valid: true,
                                    outcome: FWD_OUT_MISS,
                                    data: [0; VLENB],
                                    mask: 0,
                                    block_ref: 0,
                                }
                            } else if !full_cover {
                                PsqForwardResp {
                                    valid: true,
                                    outcome: FWD_OUT_INCOMPLETE,
                                    data: [0; VLENB],
                                    mask: 0,
                                    block_ref: win.vsq_id,
                                }
                            } else if win.cbo_class == CBO_ZERO {
                                PsqForwardResp {
                                    valid: true,
                                    outcome: FWD_OUT_HIT,
                                    data: [0; VLENB],
                                    mask: q.byte_set,
                                    block_ref: win.vsq_id,
                                }
                            } else if win.data_valid && !sc_pending {
                                PsqForwardResp {
                                    valid: true,
                                    outcome: FWD_OUT_HIT,
                                    data: win.data,
                                    mask: q.byte_set,
                                    block_ref: win.vsq_id,
                                }
                            } else {
                                PsqForwardResp {
                                    valid: true,
                                    outcome: FWD_OUT_DATA_INVALID,
                                    data: [0; VLENB],
                                    mask: 0,
                                    block_ref: win.vsq_id,
                                }
                            }
                        }
                    };
                }
                q_i += 1;
            }
        }

        // 4. Consume D-Cache store responses (PSQ §3.5).
        for dr in self.pending_dcache_resp.drain() {
            if dr.tag_idx < PSQ_SZ && self.outstanding_beats[dr.tag_idx].valid {
                let ob = self.outstanding_beats[dr.tag_idx];
                self.outstanding_beats[dr.tag_idx] = OUTSTANDING_BEAT_EMPTY;
                if dr.fault != 0 {
                    assert!(
                        self.staged_async_fault.len < PSQ_STAGED_Q_DEPTH,
                        "PSQ async_fault skid overflow: fault would be lost"
                    );
                    let qi = self.staged_async_fault.len;
                    self.staged_async_fault.items[qi] = PsqAsyncFaultOut {
                        valid: true,
                        tid: ob.tid,
                        fault_type: ASYNC_FAULT_NC_STORE_COMP,
                        addr: ob.paddr,
                        priv_mode: ob.fault_priv,
                    };
                    self.staged_async_fault.len += 1;
                }
                if ob.nc_sc {
                    assert!(
                        self.staged_nc_sc_verdict.len < PSQ_STAGED_Q_DEPTH,
                        "PSQ nc_sc_verdict skid overflow: verdict would be lost"
                    );
                    let qi = self.staged_nc_sc_verdict.len;
                    self.staged_nc_sc_verdict.items[qi] = PsqNcScVerdictOut {
                        valid: true,
                        tid: ob.tid,
                        vsq_pos: ob.vsq_pos,
                        exok: dr.exok,
                    };
                    self.staged_nc_sc_verdict.len += 1;
                }
                // W37: clear resp_pending at the entry's
                // last outstanding response.
                let mut still_out = false;
                let mut oi = 0usize;
                while oi < PSQ_SZ {
                    let o = self.outstanding_beats[oi];
                    if o.valid && o.tid == ob.tid && o.vsq_pos == ob.vsq_pos {
                        still_out = true;
                        break;
                    }
                    oi += 1;
                }
                if !still_out {
                    self.push_resp_pending(ob.tid, ob.vsq_pos, false);
                }
            }
        }

        // 5. Consume TLB responses (match-and-drop tlb_txn slot, §3.9 deferred RAW fire).
        for tr in self.pending_tlb_resp.drain() {
            let h = tr.tlb_hint as usize;
            if h < TLB_TXN_SLOTS && self.tlb_txn[h].pending {
                let txn = self.tlb_txn[h];
                // Every answer match-and-drops its slot. A
                // Nack answer leaves the entry marked and
                // retryable: the re-issue below takes a fresh
                // slot (PSQ section 3.9, DEV2-S5).
                self.tlb_txn[h] = TLB_TXN_SLOT_EMPTY;
                if txn.entry_driven && txn.ps_idx < PSQ_SZ {
                    let e = self.entries[txn.ps_idx];
                    if e.allocated && !e.cancel_marked && e.no_valid_translation && !tr.nack {
                        self.entries[txn.ps_idx].no_valid_translation = false;
                        if tr.fault {
                            self.entries[txn.ps_idx].has_exception = true;
                        } else {
                            self.entries[txn.ps_idx].line_paddr = tr.line_paddr;
                            self.entries[txn.ps_idx].memory_type = tr.memory_type;
                            self.entries[txn.ps_idx].addr_valid = true;
                            if !e.deferred_fired {
                                // Pending-fire membership
                                // (PSQ §3.9): arbitration below
                                // fires at most
                                // DeferredFirePorts per cycle;
                                // a burst drains multi-cycle,
                                // never collapses.
                                self.entries[txn.ps_idx].deferred_pending = true;
                            }
                        }
                    }
                }
            }
        }

        // 5b. Deferred RAW fire arbitration (PSQ §3.9):
        // oldest pending fire (VSQ position age) fires at
        // most DeferredFirePorts per cycle into the staged
        // skid; a full skid holds the fire pending.
        {
            let mut fired = 0usize;
            while fired < DEFERRED_FIRE_PORTS
                && self.staged_deferred_raw.len < PSQ_STAGED_Q_DEPTH
                && self.settle_def_q_len < 8
            {
                let mut best = PSQ_SZ;
                let mut best_pos = u64::MAX;
                let mut i = 0usize;
                while i < PSQ_SZ {
                    let e = self.entries[i];
                    if e.allocated
                        && !e.cancel_marked
                        && e.deferred_pending
                        && e.vsq_pos < best_pos
                    {
                        best = i;
                        best_pos = e.vsq_pos;
                    }
                    i += 1;
                }
                if best >= PSQ_SZ {
                    break;
                }
                let e = self.entries[best];
                self.entries[best].deferred_pending = false;
                self.entries[best].deferred_fired = true;
                let qi = self.staged_deferred_raw.len;
                self.staged_deferred_raw.items[qi] = PsqDeferredRawOut {
                    valid: true,
                    tid: e.tid,
                    vsq_id: e.vsq_id,
                    line_paddr: e.line_paddr,
                    byte_present: e.byte_present,
                };
                self.staged_deferred_raw.len += 1;
                self.settle_def_q[self.settle_def_q_len] = SettlePair {
                    valid: true,
                    slot: best,
                    alloc_gen: e.alloc_gen,
                };
                self.settle_def_q_len += 1;
                fired += 1;
            }
        }

        // 6. Entry-driven re-translation issue (PSQ sections
        // 2/3.9, DEV2-S5): oldest entry first — per thread in
        // VSQ order, a thread's cflows in link-list order,
        // across threads round-robin. One re-issue per cycle
        // on the dedicated retry lane. Allocation skips slots
        // reserved by same-cycle fresh alloc_tlb_txn calls;
        // fresh allocation in turn reserves for this class.
        {
            let mut best = PSQ_SZ;
            let mut best_rank = (usize::MAX, u64::MAX, usize::MAX);
            let mut e_i = 0;
            while e_i < PSQ_SZ {
                let e = self.entries[e_i];
                if e.allocated && !e.cancel_marked && e.no_valid_translation {
                    let mut already_pend = false;
                    let mut t_i = 0;
                    while t_i < TLB_TXN_SLOTS {
                        if self.tlb_txn[t_i].pending
                            && self.tlb_txn[t_i].entry_driven
                            && self.tlb_txn[t_i].ps_idx == e_i
                        {
                            already_pend = true;
                            break;
                        }
                        t_i += 1;
                    }
                    if !already_pend {
                        // Link-list order inside the uop.
                        let pt = self.vsq_pt();
                        let mi = e.tid * pt + ((e.vsq_pos as usize) % pt);
                        let mut link_idx = 0usize;
                        if mi < self.uop_meta.len() {
                            let mut cur = self.uop_meta[mi].link_head;
                            let mut hops = 0usize;
                            while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
                                if cur as usize == e_i {
                                    link_idx = hops;
                                    break;
                                }
                                if (cur as usize) < PSQ_SZ {
                                    cur = self.entries[cur as usize].link_next;
                                } else {
                                    break;
                                }
                                hops += 1;
                            }
                        }
                        let tid_rank = if NT > 0 {
                            (e.tid + NT - (self.reissue_rr_tid % NT)) % NT
                        } else {
                            0
                        };
                        let rank = (tid_rank, e.vsq_pos, link_idx);
                        if rank < best_rank {
                            best_rank = rank;
                            best = e_i;
                        }
                    }
                }
                e_i += 1;
            }
            if best < PSQ_SZ && self.staged_reissue_tlb.len < PSQ_STAGED_Q_DEPTH {
                // First free slot not reserved by a pending
                // fresh allocation this cycle.
                let mut slot_found = TLB_TXN_SLOTS;
                let mut s_n = 0;
                while s_n < TLB_TXN_SLOTS {
                    let s_i = (self.tlb_txn_cursor + s_n) % TLB_TXN_SLOTS;
                    if !self.tlb_txn[s_i].pending {
                        let mut reserved = false;
                        for (rs, _) in self.pending_alloc_txn.iter() {
                            if *rs == s_i {
                                reserved = true;
                            }
                        }
                        if !reserved {
                            slot_found = s_i;
                            break;
                        }
                    }
                    s_n += 1;
                }
                if slot_found < TLB_TXN_SLOTS {
                    let e = self.entries[best];
                    self.tlb_txn[slot_found] = TlbTxnSlot {
                        pending: true,
                        entry_driven: true,
                        tid: e.tid,
                        vsq_id: e.vsq_id,
                        ps_idx: best,
                    };
                    let qi = self.staged_reissue_tlb.len;
                    self.staged_reissue_tlb.items[qi] = PsqReissueTlbOut {
                        valid: true,
                        tid: e.tid,
                        vsq_id: e.vsq_id,
                        vaddr: e.vaddr,
                        cmd: if e.is_atom_w {
                            CMD_ATOM_W
                        } else if e.cbo_class != CBO_NONE && e.cbo_class != CBO_ZERO {
                            CMD_CBO_M
                        } else {
                            CMD_ST
                        },
                        tlb_hint: slot_found as u32,
                        force_virt: e.force_virt,
                    };
                    self.staged_reissue_tlb.len += 1;
                    self.tlb_txn_cursor = (slot_found + 1) % TLB_TXN_SLOTS;
                    if NT > 0 {
                        self.reissue_rr_tid = (e.tid + 1) % NT;
                    }
                }
            }
        }

        // Commit fresh StoreUnit alloc_tlb_txn reservations.
        for (slot, at) in self.pending_alloc_txn.drain() {
            if slot < TLB_TXN_SLOTS {
                self.tlb_txn_cursor = (slot + 1) % TLB_TXN_SLOTS;
                self.tlb_txn[slot] = TlbTxnSlot {
                    pending: true,
                    entry_driven: false,
                    tid: at.tid,
                    vsq_id: at.vsq_id,
                    ps_idx: 0,
                };
            }
        }

        // 7. set_can_wb ingress (PSQ §3.4). Batched: a second
        // batch in the same cycle never overwrites the first.
        for cw in self.pending_can_wb.drain() {
            let mut k = 0;
            while k < cw.len {
                let mi = cw.tid * pt + ((cw.positions[k] as usize) % pt);
                if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == cw.positions[k] {
                    self.uop_meta[mi].can_wb = true;
                }
                k += 1;
            }
        }

        // 7b. Rl frontier register + drain accepts (section
        // 3.5): accept pops the entry, returns its credit
        // and sets resp_pending; issue alone moves nothing.
        for (tid, pos) in self.pending_ld_wb.drain() {
            if tid < NT && pos > self.ld_wb_pos[tid] {
                self.ld_wb_pos[tid] = pos;
            }
        }
        for tag in self.pending_drain_ack.drain() {
            if tag < PSQ_SZ && self.outstanding_beats[tag].valid {
                let ob = self.outstanding_beats[tag];
                let eid = ob.ps_idx;
                if eid < PSQ_SZ {
                    let e = self.entries[eid];
                    if e.allocated
                        && e.in_flight
                        && e.alloc_gen == ob.alloc_gen
                        && e.vsq_pos == ob.vsq_pos
                        && e.tid == ob.tid
                    {
                        let mi = ob.tid * pt + ((ob.vsq_pos as usize) % pt);
                        // Unlink (unordered drain may pop a
                        // non-head node first).
                        if self.uop_meta[mi].link_head as usize == eid {
                            self.uop_meta[mi].link_head = e.link_next;
                            if e.link_next == PSQ_IDX_NONE {
                                self.uop_meta[mi].link_tail = PSQ_IDX_NONE;
                            }
                        } else {
                            let mut cur = self.uop_meta[mi].link_head;
                            let mut hops = 0usize;
                            while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
                                let ci = cur as usize;
                                if ci >= PSQ_SZ {
                                    break;
                                }
                                if self.entries[ci].link_next as usize == eid {
                                    self.entries[ci].link_next = e.link_next;
                                    if e.link_next == PSQ_IDX_NONE {
                                        self.uop_meta[mi].link_tail = cur;
                                    }
                                    break;
                                }
                                cur = self.entries[ci].link_next;
                                hops += 1;
                            }
                        }
                        self.entries[eid].allocated = false;
                        self.entries[eid].addr_valid = false;
                        self.entries[eid].data_valid = false;
                        self.entries[eid].in_flight = false;
                        free_mask = crate::cl::lsq_v2::lq_support::pure::mask_set(free_mask, eid);
                        if self.uop_meta[mi].ns_ls_elem_resv > 0 {
                            self.uop_meta[mi].ns_ls_elem_resv -= 1;
                            self.free_credits += 1;
                            self.outstanding_credits[ob.tid] -= 1;
                        }
                        if self.eorn < ORB_SZ {
                            self.eorn += 1;
                        }
                        self.push_resp_pending(ob.tid, ob.vsq_pos, true);
                        let all_arrived = self.uop_meta[mi].sta_done
                            && self.uop_meta[mi].addr_arrived_cnt
                                >= self.uop_meta[mi].ps_ls_elem_latched;
                        if self.uop_meta[mi].link_head == PSQ_IDX_NONE && all_arrived {
                            assert!(
                                self.staged_uop_drained.len < 4,
                                "PSQ uop_drained skid overflow: drained edge would be lost"
                            );
                            let mut out = PsqUopDrainedOut {
                                len: 1,
                                items: [PsqUopKey { tid: 0, vsq_pos: 0 }; NT],
                            };
                            out.items[0] = PsqUopKey {
                                tid: ob.tid,
                                vsq_pos: ob.vsq_pos,
                            };
                            let qi = self.staged_uop_drained.len;
                            self.staged_uop_drained.items[qi] = out;
                            self.staged_uop_drained.len += 1;
                        }
                    }
                }
            }
        }

        // 8. Drain engine (PSQ section 3.5: at most
        // DcacheWritePorts beats/cycle, work-conserving RR;
        // cursor defers Nacked/limbo nodes and considers
        // the next uop, a data-not-arrived head stalls its
        // thread, ordered uops drain in link order, an
        // rl entry parks until ld_wb reaches lq_snap and
        // younger stores keep program order behind it).
        let _ = DCACHE_WRITE_PORTS;
        let mut uop_drained_out = PsqUopDrainedOut {
            len: 0,
            items: [PsqUopKey { tid: 0, vsq_pos: 0 }; NT],
        };
        let mut drained_this_cycle = false;
        let mut step = 1;
        while step <= NT && !drained_this_cycle {
            let t = (self.drain_rr_last + step) % NT;
            // Candidate canWB uops in VSQ program order.
            let mut last_pos: Option<u64> = None;
            let mut cand_guard = 0usize;
            while !drained_this_cycle && cand_guard <= pt {
                cand_guard += 1;
                let mut best_mi = VSQ_SZ;
                let mut best_pos = u64::MAX;
                let mut m_i = 0;
                while m_i < pt {
                    let mi = t * pt + m_i;
                    let m = self.uop_meta[mi];
                    if m.live
                        && m.can_wb
                        && m.link_head != PSQ_IDX_NONE
                        && m.vsq_pos < best_pos
                        && (last_pos.is_none() || m.vsq_pos > last_pos.unwrap())
                    {
                        best_pos = m.vsq_pos;
                        best_mi = mi;
                    }
                    m_i += 1;
                }
                if best_mi >= VSQ_SZ {
                    break;
                }
                last_pos = Some(best_pos);
                let meta = self.uop_meta[best_mi];
                // Rl gate: parks in PSQ, thread order held.
                if meta.is_release && self.ld_wb_pos[t] < meta.lq_snap_pos {
                    break;
                }
                // Node selection: ordered head only; unordered
                // first eligible node in link order.
                let mut node_idx = PSQ_SZ;
                let mut head_idx = PSQ_SZ;
                let mut cur = meta.link_head;
                let mut hops = 0usize;
                while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
                    let ci = cur as usize;
                    if ci >= PSQ_SZ {
                        break;
                    }
                    if head_idx == PSQ_SZ {
                        head_idx = ci;
                    }
                    let e = self.entries[ci];
                    let all_valid = e.addr_valid && e.data_valid;
                    let sc_failed = e.is_sc && e.sc_state == SC_STATE_FAILED;
                    let nc_sc_ready = e.is_sc
                        && !types::pure::is_cacheable(e.memory_type)
                        && e.addr_valid
                        && e.data_arrived
                        && e.sc_state == SC_STATE_PENDING;
                    let eligible = e.allocated
                        && !e.cancel_marked
                        && !e.in_flight
                        && !e.no_valid_translation
                        && (all_valid || e.has_exception || sc_failed || nc_sc_ready);
                    if eligible {
                        node_idx = ci;
                        break;
                    }
                    if meta.ordered {
                        break;
                    }
                    cur = e.link_next;
                    hops += 1;
                }
                if node_idx >= PSQ_SZ {
                    // No eligible node: Nacked/limbo head
                    // defers to the next uop; a data-not-
                    // arrived head stalls the thread.
                    let head = self.entries[head_idx];
                    let data_stall = head.allocated
                        && head.addr_valid
                        && !head.data_valid
                        && !head.has_exception
                        && !(head.is_sc && head.sc_state == SC_STATE_FAILED);
                    if data_stall {
                        break;
                    }
                    continue;
                }
                let e = self.entries[node_idx];
                let sc_failed = e.is_sc && e.sc_state == SC_STATE_FAILED;
                let nc_sc_ready = e.is_sc
                    && !types::pure::is_cacheable(e.memory_type)
                    && e.addr_valid
                    && e.data_arrived
                    && e.sc_state == SC_STATE_PENDING;
                // Any NC SC beat is exclusive (section 3.5),
                // also when data_valid already released it.
                let nc_sc_excl = e.is_sc
                    && !types::pure::is_cacheable(e.memory_type);
                let is_noop_pop = e.has_exception || sc_failed;
                let can_issue = self.staged_drain_pa.len < PSQ_STAGED_Q_DEPTH
                    && self.staged_uop_drained.len < 4
                    && (is_noop_pop || self.find_free_beat_tag().is_some());
                if !can_issue {
                    break;
                }
                if is_noop_pop {
                    // No beat: pop at once, credit returns.
                    let next_link = e.link_next;
                    if meta.link_head as usize == node_idx {
                        self.uop_meta[best_mi].link_head = next_link;
                        if next_link == PSQ_IDX_NONE {
                            self.uop_meta[best_mi].link_tail = PSQ_IDX_NONE;
                        }
                    } else {
                        let mut cur2 = meta.link_head;
                        let mut hops2 = 0usize;
                        while cur2 != PSQ_IDX_NONE && hops2 < PSQ_SZ {
                            let ci = cur2 as usize;
                            if ci >= PSQ_SZ {
                                break;
                            }
                            if self.entries[ci].link_next as usize == node_idx {
                                self.entries[ci].link_next = next_link;
                                if next_link == PSQ_IDX_NONE {
                                    self.uop_meta[best_mi].link_tail = cur2;
                                }
                                break;
                            }
                            cur2 = self.entries[ci].link_next;
                            hops2 += 1;
                        }
                    }
                    self.entries[node_idx].allocated = false;
                    self.entries[node_idx].addr_valid = false;
                    self.entries[node_idx].data_valid = false;
                    self.entries[node_idx].in_flight = false;
                    free_mask = crate::cl::lsq_v2::lq_support::pure::mask_set(free_mask, node_idx);
                    if self.uop_meta[best_mi].ns_ls_elem_resv > 0 {
                        self.uop_meta[best_mi].ns_ls_elem_resv -= 1;
                        self.free_credits += 1;
                        self.outstanding_credits[t] -= 1;
                    }
                    if self.eorn < ORB_SZ {
                        self.eorn += 1;
                    }
                    let all_arrived = self.uop_meta[best_mi].sta_done
                        && self.uop_meta[best_mi].addr_arrived_cnt
                            >= self.uop_meta[best_mi].ps_ls_elem_latched;
                    if self.uop_meta[best_mi].link_head == PSQ_IDX_NONE
                        && all_arrived
                        && uop_drained_out.len < NT
                    {
                        uop_drained_out.items[uop_drained_out.len] = PsqUopKey {
                            tid: t,
                            vsq_pos: meta.vsq_pos,
                        };
                        uop_drained_out.len += 1;
                    }
                } else {
                    // Issue: entry stays resident in_flight
                    // until the downstream accept pops it.
                    let tag = self.find_free_beat_tag().expect("beat tag");
                    self.outstanding_beats[tag] = OutstandingBeat {
                        valid: true,
                        tid: t,
                        vsq_id: e.vsq_id,
                        vsq_pos: e.vsq_pos,
                        nc_sc: nc_sc_excl,
                        paddr: e.line_paddr,
                        fault_priv: e.fault_priv,
                        ps_idx: node_idx,
                        alloc_gen: e.alloc_gen,
                    };
                    self.entries[node_idx].in_flight = true;
                    let beat_data = if e.cbo_class == CBO_ZERO {
                        [0u8; VLENB]
                    } else {
                        e.data
                    };
                    let qi = self.staged_drain_pa.len;
                    self.staged_drain_pa.items[qi] = PsqDrainPaReq {
                        valid: true,
                        tid: t,
                        vsq_pos: e.vsq_pos,
                        phys_addr: e.line_paddr & !0x3F,
                        size: e.size,
                        beat: CflowBeat {
                            data: beat_data,
                            bank_map: e.bank_map,
                        },
                        cbo_type: if e.cbo_class == CBO_INVAL {
                            CBO_FLUSH
                        } else {
                            e.cbo_class
                        },
                        idx: tag,
                        is_frag1: false,
                        memory_type: e.memory_type,
                        excl: nc_sc_excl,
                        barrier: meta.barrier,
                        order: 0,
                    };
                    self.staged_drain_pa.len += 1;
                }
                self.drain_rr_last = t;
                drained_this_cycle = true;
            }
            step += 1;
        }
        if uop_drained_out.len > 0 {
            assert!(
                self.staged_uop_drained.len < 4,
                "PSQ uop_drained skid overflow: drained edge would be lost"
            );
            let qi = self.staged_uop_drained.len;
            self.staged_uop_drained.items[qi] = uop_drained_out;
            self.staged_uop_drained.len += 1;
        }

        // 9. Zero-participation W19 release & cancel_return remainder payment (§3.0, §3.7).
        for zp in self.pending_zero_part.drain() {
            let mi = zp.tid * pt + ((zp.vsq_pos as usize) % pt);
            if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == zp.vsq_pos {
                // The release sets neither sta_done nor
                // link_head (§3.0): the uop has no arrival to
                // complete and no chain to head. The zero_part
                // latch records the declaration for the §3.8
                // settled test.
                assert!(
                    !self.uop_meta[mi].sta_done
                        && self.uop_meta[mi].link_head == PSQ_IDX_NONE,
                    "PSQ::zero_participation_release on a uop with STA arrival"
                );
                let rem = self.uop_meta[mi].ns_ls_elem_resv as usize;
                self.uop_meta[mi].ns_ls_elem_resv = 0;
                self.uop_meta[mi].ps_ls_elem_latched = 0;
                self.uop_meta[mi].zero_part = true;
                self.free_credits += rem;
                self.outstanding_credits[zp.tid] -= rem;
                // A data-only park resident from an STD that
                // preceded coalesce has no cflow to scatter
                // to: it frees on the declaration edge.
                let mut pi = 0usize;
                while pi < PSQ_SZ {
                    let pe = self.entries[pi];
                    if pe.allocated && pe.data_only && pe.tid == zp.tid && pe.vsq_pos == zp.vsq_pos
                    {
                        self.entries[pi] = PSQ_ENTRY_EMPTY;
                        free_mask = crate::cl::lsq_v2::lq_support::pure::mask_set(free_mask, pi);
                    }
                    pi = pi.wrapping_add(1);
                }
            }
        }
        for cr in self.pending_cancel_return.drain() {
            let mi = cr.tid * pt + ((cr.vsq_pos as usize) % pt);
            if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == cr.vsq_pos {
                if !self.uop_meta[mi].can_wb {
                    let mut cur = self.uop_meta[mi].link_head;
                    let mut hops = 0usize;
                    while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
                        let idx = cur as usize;
                        cur = self.entries[idx].link_next;
                        if self.entries[idx].allocated {
                            self.entries[idx].allocated = false;
                            self.entries[idx].addr_valid = false;
                            self.entries[idx].data_valid = false;
                            self.entries[idx].in_flight = false;
                            self.entries[idx].cancel_marked = true;
                            free_mask = crate::cl::lsq_v2::lq_support::pure::mask_set(free_mask, idx);
                        }
                        hops = hops.wrapping_add(1);
                    }
                    self.uop_meta[mi].link_head = PSQ_IDX_NONE;
                    self.uop_meta[mi].link_tail = PSQ_IDX_NONE;
                    // Also free any pre-STA data_only park entry for this cancelled uop.
                    let mut pi = 0usize;
                    while pi < PSQ_SZ {
                        let pe = self.entries[pi];
                        if pe.allocated && pe.data_only && pe.tid == cr.tid && pe.vsq_pos == cr.vsq_pos {
                            self.entries[pi] = PSQ_ENTRY_EMPTY;
                            free_mask = crate::cl::lsq_v2::lq_support::pure::mask_set(free_mask, pi);
                        }
                        pi = pi.wrapping_add(1);
                    }
                }
                let rem = self.uop_meta[mi].ns_ls_elem_resv as usize;
                self.uop_meta[mi].ns_ls_elem_resv = 0;
                self.free_credits += rem;
                self.outstanding_credits[cr.tid] -= rem;
                self.uop_meta[mi].live = false;
            }
        }

        // 10. Replay search execution (victim replay-free or self-replay + eorn debit, §3.0, §3.1).
        if let Some(rs) = self.pending_replay_search.try_consume() {
            let mut victim_mi = VSQ_SZ;
            let mut p = self.psq_resv_ptr[rs.tid];
            while p > rs.waiting_vsq_pos + 1 {
                let cand_pos = p - 1;
                let mi = rs.tid * pt + ((cand_pos as usize) % pt);
                let m = self.uop_meta[mi];
                let mut has_park = false;
                let mut pi = 0usize;
                while pi < PSQ_SZ {
                    let pe = self.entries[pi];
                    if pe.allocated && pe.data_only && pe.tid == rs.tid && pe.vsq_pos == cand_pos {
                        has_park = true;
                        break;
                    }
                    pi += 1;
                }
                if m.live
                    && m.vsq_pos == cand_pos
                    && !m.can_wb
                    && (m.link_head != PSQ_IDX_NONE || has_park)
                {
                    victim_mi = mi;
                    break;
                }
                p -= 1;
            }
            let mut target_pos = if victim_mi < VSQ_SZ {
                self.uop_meta[victim_mi].vsq_pos
            } else {
                rs.waiting_vsq_pos
            };
            // Retreat floor (PSQ §3.1): retreat stops at
            // psq_cmt_ptr; a draining entry (canWB with an
            // outstanding beat) sits below the floor and is
            // excluded by construction. Floor form here:
            // one past the youngest draining position.
            let mut floor_pos = 0u64;
            let mut oi = 0usize;
            while oi < PSQ_SZ {
                let ob = self.outstanding_beats[oi];
                if ob.valid && ob.tid == rs.tid && ob.vsq_pos + 1 > floor_pos {
                    floor_pos = ob.vsq_pos + 1;
                }
                oi += 1;
            }
            assert!(
                rs.waiting_vsq_pos + 1 >= floor_pos,
                "PSQ::replay_search window assert: W below psq_cmt_ptr floor"
            );
            if target_pos < floor_pos {
                target_pos = floor_pos;
            }
            // Retreat psq_resv_ptr & debit eorn for canceled uops in [target_pos, old_resv_ptr).
            let old_resv = self.psq_resv_ptr[rs.tid];
            let mut debit = 0usize;
            let mut cur_p = target_pos;
            while cur_p < old_resv {
                let mi = rs.tid * pt + ((cur_p as usize) % pt);
                let m = self.uop_meta[mi];
                // Window cancel (PSQ §3.1): every
                // non-draining granted entry in the retreat
                // range cancels, canWB included; draining
                // entries are below the floor above.
                if m.live && m.vsq_pos == cur_p {
                    let rem = m.ns_ls_elem_resv as usize;
                    debit += rem;
                    // Free all PSQ entries in chain.
                    let mut node = m.link_head;
                    let mut hops = 0usize;
                    while node != PSQ_IDX_NONE && hops < PSQ_SZ {
                        let nxt = self.entries[node as usize].link_next;
                        if self.entries[node as usize].allocated {
                            self.entries[node as usize].allocated = false;
                            free_mask = crate::cl::lsq_v2::lq_support::pure::mask_set(free_mask, node as usize);
                        }
                        node = nxt;
                        hops += 1;
                    }
                    // Data-only park in range frees its slot
                    // only; no credit moves for the park.
                    let mut pi = 0usize;
                    while pi < PSQ_SZ {
                        let pe = self.entries[pi];
                        if pe.allocated && pe.data_only && pe.tid == rs.tid && pe.vsq_pos == cur_p {
                            self.entries[pi].allocated = false;
                            free_mask = crate::cl::lsq_v2::lq_support::pure::mask_set(free_mask, pi);
                        }
                        pi += 1;
                    }
                    self.free_credits += rem;
                    self.outstanding_credits[rs.tid] -= rem;
                    self.uop_meta[mi].ns_ls_elem_resv = 0;
                    self.uop_meta[mi].link_head = PSQ_IDX_NONE;
                    self.uop_meta[mi].link_tail = PSQ_IDX_NONE;
                    self.uop_meta[mi].sta_done = false;
                    self.uop_meta[mi].can_wb = false;
                    self.uop_meta[mi].addr_arrived_cnt = 0;
                    self.uop_meta[mi].replay_freed = true;
                }
                cur_p += 1;
            }
            self.psq_resv_ptr[rs.tid] = target_pos;
            self.eorn = self.eorn.saturating_sub(debit);
        }

        // 11. reserve_credits (dispatch admission & NSQ promotion, §3.0).
        for rc in self.pending_reserve.drain() {
            let mut k = 0;
            while k < rc.len {
                let it = rc.items[k];
                let take = it.ns_ls_elem as usize;
                assert!(
                    self.free_credits >= take,
                    "PSQ::reserve_credits drove free_credits below zero"
                );
                self.free_credits -= take;
                self.outstanding_credits[rc.tid] += take;
                let mi = rc.tid * pt + ((it.vsq_pos as usize) % pt);
                assert!(
                    !self.uop_meta[mi].live || self.uop_meta[mi].vsq_pos == it.vsq_pos,
                    "PSQ::reserve_credits meta slot live for a different incarnation"
                );
                self.uop_meta[mi] = PsqUopMeta {
                    live: true,
                    vsq_id: it.vsq_id,
                    vsq_pos: it.vsq_pos,
                    ns_ls_elem_resv: it.ns_ls_elem,
                    ps_ls_elem_latched: 0,
                    addr_arrived_cnt: 0,
                    sta_done: false,
                    zero_part: false,
                    cancelled: false,
                    replay_freed: false,
                    can_wb: false,
                    ordered: it.ordered,
                    barrier: it.barrier,
                    is_release: it.is_release,
                    lq_snap_pos: it.lq_snap_pos,
                    link_head: PSQ_IDX_NONE,
                    link_tail: PSQ_IDX_NONE,
                };
                if it.vsq_pos + 1 > self.psq_resv_ptr[rc.tid] {
                    self.psq_resv_ptr[rc.tid] = it.vsq_pos + 1;
                }
                k += 1;
            }
        }

        // 12. write_addr STA allocation + STA credit release + settle_record push (§3.1).
        let mut sta_pipe_idx = 0usize;
        for (wa, slot) in self.pending_waddr.drain() {
            // Confirm counts every preview reservation; a
            // dropped write frees its reserved slot through
            // free_mask (rare case, one-cycle return) instead
            // of shifting the slots preview already returned.
            alloc_confirmed += 1;
            let mut redirected = false;
            let mut r_i = 0usize;
            while r_i < redir_len {
                let rc = redirs[r_i];
                if wa.tid == rc.tid && wa.vsq_pos >= rc.vsq_snap_pos {
                    redirected = true;
                }
                r_i += 1;
            }
            if redirected {
                free_mask = crate::cl::lsq_v2::lq_support::pure::mask_set(free_mask, slot);
                continue; // Drop write_addr for same-cycle redirected uop
            }
            let mi = wa.tid * pt + ((wa.vsq_pos as usize) % pt);
            if !self.uop_meta[mi].live
                || self.uop_meta[mi].vsq_pos != wa.vsq_pos
                || self.uop_meta[mi].replay_freed
                || self.uop_meta[mi].zero_part
            {
                free_mask = crate::cl::lsq_v2::lq_support::pure::mask_set(free_mask, slot);
                continue; // Drop write_addr for canceled/replay_freed/zero-part uop (§3.1)
            }
            // Check for a pre-STA WD_FORM_PARK entry for this uop (StoreUnit §3.3 #1, B-7).
            let mut park_idx = PSQ_SZ;
            let mut pi = 0usize;
            while pi < PSQ_SZ {
                let pe = self.entries[pi];
                if pe.allocated && pe.data_only && pe.tid == wa.tid && pe.vsq_pos == wa.vsq_pos {
                    park_idx = pi;
                    break;
                }
                pi = pi.wrapping_add(1);
            }
            let mut init_data = [0u8; VLENB];
            let mut init_data_arrived = false;
            let mut init_data_valid = false;
            let mut init_amo_state = AMO_STATE_NONE;
            if park_idx < PSQ_SZ {
                let pdata = self.entries[park_idx].data;
                let mut b = 0usize;
                while b < VLENB {
                    if wa.bank_map[b].present {
                        let rb = (wa.bank_to_reg[b] as usize) & (VLENB - 1);
                        init_data[b] = pdata[rb];
                    }
                    b = b.wrapping_add(1);
                }
                init_data_arrived = true;
                if wa.is_atom_w {
                    init_amo_state = AMO_STATE_PENDING;
                } else if !wa.is_sc {
                    init_data_valid = true;
                }
            } else if wa.cbo_class != CBO_NONE {
                // CBO ops carry a marker write with no STD operand (Block §6.2, §6.5).
                init_data_arrived = true;
                init_data_valid = true;
            }

            let new_gen = (self.entries[slot].alloc_gen.wrapping_add(1)) & 0x7;
            // All-ones byte_present is clean/flush/inval
            // only; cbo.zero carries its footprint
            // (StoreUnit section 3.2 #1b).
            let bp = if wa.cbo_class != CBO_NONE && wa.cbo_class != CBO_ZERO {
                u64::MAX
            } else {
                types::pure::expand_bank_map_to_line_mask(&wa.bank_map)
            };

            self.entries[slot] = PsqEntry {
                allocated: true,
                data_only: false,
                tid: wa.tid,
                vsq_id: wa.vsq_id,
                vsq_pos: wa.vsq_pos,
                link_next: PSQ_IDX_NONE,
                vaddr: wa.vaddr,
                line_paddr: wa.line_paddr,
                bank_map: wa.bank_map,
                bank_to_reg: wa.bank_to_reg,
                byte_present: bp,
                size: wa.size,
                data: init_data,
                elem_set: if park_idx < PSQ_SZ
                    && self.uop_meta[mi].addr_arrived_cnt == 0
                {
                    [0; MAX_FLOW_NUM]
                } else {
                    wa.elem_set
                },
                memory_type: wa.memory_type,
                fault_priv: wa.priv_mode,
                cbo_class: wa.cbo_class,
                deferred_fired: false,
    deferred_pending: false,
                addr_valid: !wa.nack && !wa.has_exception,
                no_valid_translation: wa.nack,
                data_valid: init_data_valid,
                has_exception: wa.has_exception,
                data_arrived: init_data_arrived,
                is_sc: wa.is_sc,
                sc_state: SC_STATE_PENDING,
                force_virt: wa.force_virt,
                is_atom_w: wa.is_atom_w,
                amo_state: init_amo_state,
                in_flight: false,
                raw_check_settled: false,
                alloc_gen: new_gen,
                cancel_marked: false,
            };
            if self.uop_meta[mi].link_head == PSQ_IDX_NONE {
                self.uop_meta[mi].link_head = slot as u32;
                self.uop_meta[mi].link_tail = slot as u32;
            } else {
                let old_tail = self.uop_meta[mi].link_tail as usize;
                self.entries[old_tail].link_next = slot as u32;
                self.uop_meta[mi].link_tail = slot as u32;
            }
            self.uop_meta[mi].addr_arrived_cnt += 1;

            if wa.is_release_call {
                assert!(
                    !self.uop_meta[mi].sta_done,
                    "PSQ::write_addr duplicate STA release call for same uop"
                );
                assert!(
                    wa.ps_ls_elem <= wa.ns_ls_elem,
                    "PSQ::write_addr psLsElem > nsLsElem"
                );
                let delta = (wa.ns_ls_elem - wa.ps_ls_elem) as usize;
                self.uop_meta[mi].ps_ls_elem_latched = wa.ps_ls_elem;
                self.uop_meta[mi].sta_done = true;
                if delta > 0 {
                    assert!(
                        (self.uop_meta[mi].ns_ls_elem_resv as usize) >= delta,
                        "PSQ::write_addr release exceeds outstanding counter"
                    );
                    self.uop_meta[mi].ns_ls_elem_resv -= delta as u8;
                    self.free_credits += delta;
                    self.outstanding_credits[wa.tid] -= delta;
                }
            }

            if park_idx < PSQ_SZ
                && self.uop_meta[mi].sta_done
                && self.uop_meta[mi].addr_arrived_cnt >= self.uop_meta[mi].ps_ls_elem_latched
            {
                self.entries[park_idx] = PSQ_ENTRY_EMPTY;
                free_mask = crate::cl::lsq_v2::lq_support::pure::mask_set(free_mask, park_idx);
            }

            // The presenting write_addr pushes its STA settle
            // pair on every arm, nack and fault included
            // (PSQ sections 2/3.1, DEV2-S5 Q8 remainder): the
            // RAW check presented nothing for a Nack, and the
            // pair settles the elapsed term only.
            if sta_pipe_idx < PSQ_STA_PORTS {
                self.settle_sta_pipe[0][sta_pipe_idx] = SettlePair {
                    valid: true,
                    slot,
                    alloc_gen: new_gen,
                };
                sta_pipe_idx += 1;
            }
        }

        // 13. write_data (cflow / resolve / park forms, PSQ §3.2).
        for (wd, reserved) in self.pending_wdata.drain() {
            if reserved < PSQ_SZ {
                alloc_confirmed += 1;
            }
            if wd.form == WD_FORM_PARK {
                let mi = wd.tid.wrapping_mul(pt).wrapping_add(wd.entry_or_vsq.wrapping_rem(pt));
                let vsq_pos_u64 = wd.entry_or_vsq as u64;
                if !self.uop_meta[mi].live
                    || self.uop_meta[mi].vsq_pos != vsq_pos_u64
                    || self.uop_meta[mi].replay_freed
                {
                    if reserved < PSQ_SZ {
                        free_mask = crate::cl::lsq_v2::lq_support::pure::mask_set(free_mask, reserved);
                    }
                    continue;
                }
                // Park-first (StoreUnit §3.3 #1 / §3.5 #2, PSQ §3.2):
                // a null or partial chain parks the whole value. The
                // arrived prefix also scatters now; the retained park
                // entry supplies each later `write_addr` (step 12
                // frees it once the chain completes). Scattering
                // without retaining loses the unarrived cflows' data.
                let chain_complete = (self.uop_meta[mi].sta_done || self.uop_meta[mi].zero_part)
                    && self.uop_meta[mi].addr_arrived_cnt
                        >= self.uop_meta[mi].ps_ls_elem_latched;
                if self.uop_meta[mi].link_head != PSQ_IDX_NONE {
                    let mut cur = self.uop_meta[mi].link_head;
                    let mut hops = 0usize;
                    while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
                        let eid = cur as usize;
                        if eid < PSQ_SZ
                            && self.entries[eid].allocated
                            && !self.entries[eid].cancel_marked
                            && self.entries[eid].tid == wd.tid
                            && self.entries[eid].vsq_pos == vsq_pos_u64
                        {
                            let mut b = 0usize;
                            while b < VLENB {
                                if self.entries[eid].bank_map[b].present {
                                    let rb = (self.entries[eid].bank_to_reg[b] as usize) & (VLENB - 1);
                                    self.entries[eid].data[b] =
                                        if wd.cbo_zero { 0 } else { wd.data[rb] };
                                }
                                b = b.wrapping_add(1);
                            }
                            self.entries[eid].data_arrived = true;
                            if wd.amo_is_capture || self.entries[eid].is_atom_w {
                                self.entries[eid].amo_state = AMO_STATE_PENDING;
                            } else if self.entries[eid].is_sc
                                && self.entries[eid].sc_state == SC_STATE_PENDING
                            {
                                // Hold data_valid off until SC verdict resolves (§3.2).
                            } else {
                                self.entries[eid].data_valid = true;
                            }
                        }
                        cur = if eid < PSQ_SZ { self.entries[eid].link_next } else { PSQ_IDX_NONE };
                        hops = hops.wrapping_add(1);
                    }
                }
                if chain_complete {
                    if reserved < PSQ_SZ {
                        free_mask = crate::cl::lsq_v2::lq_support::pure::mask_set(free_mask, reserved);
                    }
                } else {
                    // Null/partial chain: update existing park slot or allocate if free.
                    let mut existing = PSQ_SZ;
                    let mut pi = 0usize;
                    while pi < PSQ_SZ {
                        let pe = self.entries[pi];
                        if pe.allocated && pe.data_only && pe.tid == wd.tid && pe.vsq_pos == vsq_pos_u64 {
                            existing = pi;
                            break;
                        }
                        pi = pi.wrapping_add(1);
                    }
                    if existing < PSQ_SZ {
                        self.entries[existing].data =
                            if wd.cbo_zero { [0u8; VLENB] } else { wd.data };
                        self.entries[existing].data_arrived = true;
                        if wd.amo_is_capture {
                            // Capture park: rs2 held,
                            // data_valid stays off (PSQ 3.2).
                            self.entries[existing].amo_state = AMO_STATE_PENDING;
                            self.entries[existing].data_valid = false;
                        }
                        if reserved < PSQ_SZ {
                            free_mask = crate::cl::lsq_v2::lq_support::pure::mask_set(free_mask, reserved);
                        }
                    } else {
                        // The slot was reserved at preview; an
                        // accepted park is never dropped here.
                        assert!(
                            reserved < PSQ_SZ,
                            "PSQ::write_data park accepted without a reserved slot"
                        );
                        let slot = reserved;
                        self.entries[slot] = PsqEntry {
                            allocated: true,
                            data_only: true,
                            tid: wd.tid,
                            vsq_id: wd.vsq_id,
                            vsq_pos: vsq_pos_u64,
                            data: if wd.cbo_zero { [0u8; VLENB] } else { wd.data },
                            data_arrived: true,
                            amo_state: if wd.amo_is_capture {
                                AMO_STATE_PENDING
                            } else {
                                AMO_STATE_NONE
                            },
                            ..PSQ_ENTRY_EMPTY
                        };
                    }
                }
            } else if wd.form == WD_FORM_VEC_UOP {
                let mi = wd.tid.wrapping_mul(pt).wrapping_add(wd.entry_or_vsq.wrapping_rem(pt));
                if self.uop_meta[mi].live
                    && self.uop_meta[mi].vsq_pos == wd.entry_or_vsq as u64
                    && !self.uop_meta[mi].replay_freed
                {
                    let mut cur = self.uop_meta[mi].link_head;
                    let mut hops = 0usize;
                    while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
                        let eid = cur as usize;
                        if eid < PSQ_SZ
                            && self.entries[eid].allocated
                            && !self.entries[eid].cancel_marked
                            && self.entries[eid].tid == wd.tid
                            && self.entries[eid].vsq_pos == wd.entry_or_vsq as u64
                        {
                            let mut b = 0usize;
                            while b < VLENB {
                                if self.entries[eid].bank_map[b].present {
                                    let rb = (self.entries[eid].bank_to_reg[b] as usize) & (VLENB - 1);
                                    self.entries[eid].data[b] =
                                        if wd.cbo_zero { 0 } else { wd.data[rb] };
                                }
                                b = b.wrapping_add(1);
                            }
                            self.entries[eid].data_arrived = true;
                            if wd.amo_is_capture || self.entries[eid].is_atom_w {
                                self.entries[eid].amo_state = AMO_STATE_PENDING;
                            } else if self.entries[eid].is_sc
                                && self.entries[eid].sc_state == SC_STATE_PENDING
                            {
                                // Hold data_valid off until SC verdict resolves (§3.2).
                            } else {
                                self.entries[eid].data_valid = true;
                            }
                        }
                        cur = if eid < PSQ_SZ { self.entries[eid].link_next } else { PSQ_IDX_NONE };
                        hops = hops.wrapping_add(1);
                    }
                }
            } else if wd.form == WD_FORM_RESOLVE {
                let eid = wd.entry_or_vsq;
                if eid >= PSQ_SZ
                    || !self.entries[eid].allocated
                    || self.entries[eid].data_only
                    || self.entries[eid].tid != wd.tid
                    || self.entries[eid].vsq_pos != wd.vsq_pos
                    || self.entries[eid].alloc_gen != wd.alloc_gen
                {
                    continue; // Stale incarnation drops, never resolves a recycled slot.
                }
                if !self.entries[eid].cancel_marked {
                    self.entries[eid].sc_state = wd.sc_outcome;
                    self.entries[eid].data_valid = true;
                }
            } else {
                // WD_FORM_CFLOW
                let eid = wd.entry_or_vsq;
                if eid >= PSQ_SZ
                    || !self.entries[eid].allocated
                    || self.entries[eid].data_only
                    || self.entries[eid].tid != wd.tid
                    || self.entries[eid].vsq_pos != wd.vsq_pos
                    || self.entries[eid].alloc_gen != wd.alloc_gen
                {
                    continue; // Stale incarnation drops, never overwrites a recycled slot.
                }
                if !self.entries[eid].cancel_marked {
                    if wd.cbo_zero {
                        self.entries[eid].data = [0u8; VLENB];
                        self.entries[eid].data_arrived = true;
                        self.entries[eid].data_valid = true;
                    } else {
                        let mut b = 0usize;
                        while b < VLENB {
                            if (wd.byte_lanes.wrapping_shr(b as u32) & 1) != 0 {
                                self.entries[eid].data[b] = wd.data[b];
                            }
                            b += 1;
                        }
                        self.entries[eid].data_arrived = true;
                        if wd.amo_is_capture {
                            self.entries[eid].amo_state = AMO_STATE_PENDING;
                            // dataValid held off until RMW resolution write (§3.2).
                        } else if self.entries[eid].is_sc
                            && self.entries[eid].sc_state == SC_STATE_PENDING
                        {
                            // SC operand write holds off dataValid until resolve write (§3.2).
                        } else {
                            if self.entries[eid].amo_state == AMO_STATE_PENDING {
                                self.entries[eid].amo_state = AMO_STATE_RESOLVED;
                            }
                            self.entries[eid].data_valid = true;
                        }
                    }
                }
            }
        }

        // Empty-queue eorn reset (PSQ §3.0).
        let mut total_out = 0usize;
        let mut t_o = 0;
        while t_o < NT {
            total_out += self.outstanding_credits[t_o];
            t_o += 1;
        }
        if total_out == 0 {
            self.eorn = ORB_SZ;
        }

        // Recompute stores_in_flight (allocated cflow entries, never reserved credits).
        let mut live_cnt = 0usize;
        let mut j = 0;
        while j < PSQ_SZ {
            if self.entries[j].allocated && !self.entries[j].data_only {
                live_cnt += 1;
            }
            j += 1;
        }
        self.stores_in_flight = live_cnt;

        // Commit FreeList.
        lq_support::pure::fl_commit_step(
            &mut self.free_list,
            alloc_confirmed,
            free_mask,
            MAX_FLOW_NUM,
        );
    }
}
