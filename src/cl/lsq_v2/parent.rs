//! LSQv2_LSQParentCL — top-level LSQ parent, router, NSQ, pending table,
//! violation class-pending arbiter, 6-frontier status publisher, direct
//! data TLB lane owner, and `LsqV2Subsystem` composer
//! (`docs/spec/block/LSQv2_LSQParentCL_SubBlock_Spec.md`). The lanes
//! connect directly to the data TLB (MMU spec sections 1 and 6):
//! each requester edge (3 load, 2 STA, 1 vector STA, 1 entry-driven
//! retry) has a dedicated lane with no parent queue and no
//! arbitration (Parent section 1.2a row 19, DEV2-S5), and results
//! fan out to LoadUnit and PSQ by `tlb_hint`.

use crate::cl::lsq_v2::config::DEPENDENT_BROADCAST_WIDTH;
use crate::cl::lsq_v2::config::{
    DTLB_PORTS, LOAD_INSERT_PORTS, LOAD_PORTS, MAX_FLOW_NUM, P0_SLOTS, STORE_INSERT_PORTS, VLENB,
};
use crate::cl::lsq_v2::load_unit::{
    LoadGateTick, LoadLaneS3Out, LoadPaReq, LoadPaResp, LoadRedirectFilter, LoadUnitCL,
    PairedAccepted, PairedCandidate, PairedDirectOutcome, ScalarExecLoadReq, VecExecLoadReq,
    LOAD_PA_REQ_EMPTY, PAIRED_CANDIDATE_EMPTY, VEC_EXEC_LOAD_EMPTY,
};
use crate::cl::lsq_v2::lrq::{
    LoadQueueReplayCL, LrqBreakerOut, LrqCommitRetireReq, LrqEchoBatch, LrqEchoItem,
    LrqEnqueueItem, LrqEnqueueReq, LrqFreeEdgeOut, LrqGenAllocReq, LrqGenAllocResp, LrqGenItem,
    LrqKillCflowReq, LrqReissueItem, LrqReissueOut, LrqResolvedAddr, LrqSquashReq, LrqStaleTarget,
    LrqStatusTick, LrqTlbWakeItem, LrqTlbWakeReq, LrqWriteAddrItem, LrqWriteAddrReq, C_FF, C_MA,
    C_SMF, LRQ_ECHO_ITEM_EMPTY, LRQ_ENQUEUE_ITEM_EMPTY, LRQ_GEN_ITEM_EMPTY,
    LRQ_RESOLVED_ADDR_EMPTY, LRQ_TLB_WAKE_ITEM_EMPTY, LRQ_WRITE_ADDR_ITEM_EMPTY,
};
use crate::cl::lsq_v2::merge_buffer::{
    MbAllocSlotReq, MbAllocSlotResp, MbCflowBeatItem, MbCflowFaultItem, MbCreateVecLoadOut,
    MbDropNameBatch, MbDstInitBatch, MbExecContextReq, MbFaultStateFreeReq, MbSquashReq,
    MbVrfWriteBatch, MergeBufferCL, MB_CREATE_VEC_LOAD_EMPTY, MB_FS_IDX_NONE, MB_IDX_NONE,
    MB_VRF_WRITE_BATCH_EMPTY,
};
use crate::cl::lsq_v2::psq::{
    PhysicalStoreQueueCL, PsqAllocTlbTxnReq, PsqAsyncFaultOut, PsqDcacheRespIn, PsqDeferredRawOut,
    PsqDrainPaReq, PsqForwardQueryReq, PsqForwardResp, PsqFrontiers, PsqFwdQueryItem,
    PsqNcScVerdictOut, PsqRedirectCleanReq, PsqReissueTlbOut, PsqReplaySearchReq,
    PsqReplaySearchResp, PsqReserveCreditsReq, PsqReserveItem, PsqRespPendingOut, PsqSetCanWbReq,
    PsqSettlePulsesIn, PsqTlbRespIn, PsqUopDrainedOut, PsqUopEntryInfo, PsqUopKey, PsqWriteAddrReq,
    PsqWriteAddrResp, PsqWriteDataReq, PSQ_ASYNC_FAULT_EMPTY, PSQ_DRAIN_PA_REQ_EMPTY,
    PSQ_FWD_QUERY_ITEM_EMPTY, PSQ_RESERVE_ITEM_EMPTY, PSQ_TLB_TXN_NONE, WD_FORM_CFLOW,
    WD_FORM_PARK, WD_FORM_RESOLVE,
};
use crate::cl::lsq_v2::rar::{
    LoadQueueRarCL, RarAllocAndQueryReq, RarFrontierTick, RarQueryItem, RarResp, RarRevokeItem,
    RarRevokeReq, RarSquashReq, RarStaleTarget, RAR_ALLOC_NONE, RAR_QUERY_ITEM_EMPTY,
    RAR_REVOKE_ITEM_EMPTY,
};
use crate::cl::lsq_v2::raw::{
    LoadQueueRawCL, RawFrontierTick, RawP3Output, RawRegItem, RawRegisterReq, RawResp,
    RawRevokeItem, RawRevokeReq, RawSquashReq, RawStoreSlot, RawStoreWritebackReq,
    RAW_ALLOC_NONE, RAW_CHAN_DEFERRED, RAW_CHAN_STA, RAW_REG_ITEM_EMPTY, RAW_REVOKE_ITEM_EMPTY,
    RAW_STORE_SLOT_EMPTY,
};
use crate::cl::lsq_v2::store_set::{
    MdpWakeupReq, SsAddrReadyItem, SsAllocItem, SsAllocStoreReq, SsCheckReq, SsCheckResp,
    SsMarkAddrReadyReq, SsSquashReq, SsStoreKey, SsViolationReq, StoreSetV2CL,
    SS_ADDR_READY_ITEM_EMPTY, SS_ALLOC_ITEM_EMPTY,
};
use crate::cl::lsq_v2::store_unit::{
    AmoOldValueReq, AmoResOut, ExecStoreDataReq, ScPollReq, ScPollResp, ScalarExecStoreAddrReq,
    SetReservationReq, StaPassLatch, StoreSquashReq, StoreUnitCL, VecExecStoreReq,
    VstdDeliveredReq, ZeroPartEvent, STA_LANES, VEC_EXEC_STORE_EMPTY,
};
use crate::cl::lsq_v2::types::{
    self, DtlbTranslateReq, DtlbTranslateResult, UopId, VecLsqUop, ASYNC_FAULT_NC_LR_UNSUPPORTED,
    ASYNC_FAULT_NC_STORE_COMP,
    CMD_ATOM_W, CMD_ST, DTLB_TRANSLATE_REQ_EMPTY, VEC_LSQ_UOP_EMPTY, VIOL_BREAKER,
    VIOL_RAR_FLUSH_AFTER, VIOL_RAW_NUKE,
};
use crate::cl::lsq_v2::vector_lsq::{
    VecAcceptUopReq, VecAcceptUopResp, VecFreeLoadReq, VecSquashReq, VecStoreDeliveryDoneReq,
    VectorLsqCL, VLSQ_FS_IDX_NONE,
};
use crate::cl::lsq_v2::vlq::{
    VirtualLoadQueueCL, VlqCancelAfterReq, VlqEnqAllocReq, VlqEnqAllocResp, VlqEnqItem,
    VlqEntryRef, VlqMarkCommittedReq, VlqMarkItem, VlqRecoveringReq, VlqRetirePosReq,
    VLQ_ENQ_ITEM_EMPTY, VLQ_FS_IDX_INVALID, VLQ_MARK_ITEM_EMPTY,
};
use crate::cl::lsq_v2::vsq::{
    VirtualStoreQueueCL, VsqBarrierHold, VsqCancelAfterReq, VsqConsumedHeadsReq, VsqEnqAllocReq,
    VsqEnqAllocResp, VsqEnqItem, VsqEntryRef, VsqExecItem, VsqFaultRec, VsqFreeNotifyReq,
    VsqHeldDests, VsqRedirectCleanReq, VsqRetireWalkReq, VsqRobLookupResp, VsqSetCanWbReq,
    VsqSetExecutedReq, VSQ_ENQ_ITEM_EMPTY, VSQ_EXEC_ITEM_EMPTY, VSQ_EXEC_MAX, VSQ_FAULT_NONE,
    VSQ_HELD_DESTS_EMPTY, VSQ_RETIRE_HEADS_MAX,
};
use crate::cl::types::{
    DirectDtlbReq, DirectDtlbResp, FaultInfo, PairedLoadContinuation, PairedLoadPrologue,
    PairedLoadResp, PairedLoadStatus, Pl2ReturnHint, DIRECT_DTLB_FAST_MISS, DIRECT_DTLB_FAULT,
    DIRECT_DTLB_HIT, FAULT_NONE, MEM_TYPE_CACHEABLE,
};
use ratchet::{
    bind, cl_component, cl_impl, probe, Caller, ClTrace, CompHandle, Next, Pending, PendingBatch,
    ProbeState, ProbeVal, Sim,
};

/// Outstanding direct data TLB requests the parent tracks for
/// `tlb_walk_done`: the lanes-in-flight bound. The lane count
/// (`DTLB_PORTS` = 7) bounds the presentation rate, not the
/// outstanding population — a walk holds its request for many
/// cycles while every lane presents again, so the tracker is
/// sized to the in-flight population (four peak cycles), and
/// lane admission holds in the producer (load/STA s0, PSQ
/// re-issue) when the tracker is full. No parent queue exists
/// (DEV2-S5): a lane presents in the cycle its producer
/// presents, while the downstream ready level holds.
pub const DTLB_TRACKER_DEPTH: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct DtlbTrackerEntry {
    valid: bool,
    is_sq: bool,
    tlb_hint: u32,
    tid: usize,
    /// Incarnation identity beside the `(is_sq, tlb_hint)` key:
    /// a recycled hint from a new incarnation (different tag,
    /// vaddr, or cmd) takes its own entry, and a result frees
    /// only the entry whose tag it echoes, oldest first.
    tag: usize,
    vaddr: u64,
    cmd: u8,
    force_virt: bool,
    gen: u64,
}

const DTLB_TRACKER_EMPTY: DtlbTrackerEntry = DtlbTrackerEntry {
    valid: false,
    is_sq: false,
    tlb_hint: 0,
    tid: 0,
    tag: 0,
    vaddr: 0,
    cmd: 0,
    force_virt: false,
    gen: 0,
};

/// One cycle of direct data TLB lane presentations and result
/// frees, staged in `up_route` and applied at the cycle edge.
/// `sent` holds at most one request per dedicated lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct ParentDtlbDelta {
    sent: [DtlbTranslateReq; DTLB_PORTS],
    sent_len: usize,
    res: [(bool, u32, usize); DTLB_PORTS],
    res_len: usize,
    /// The retry-lane skid accepted a request this cycle (or
    /// presented its held request): the next skid state.
    retry_hold: DtlbTranslateReq,
    retry_hold_valid: bool,
    retry_hold_dirty: bool,
}

const PARENT_DTLB_DELTA_EMPTY: ParentDtlbDelta = ParentDtlbDelta {
    sent: [DTLB_TRANSLATE_REQ_EMPTY; DTLB_PORTS],
    sent_len: 0,
    res: [(false, 0, 0); DTLB_PORTS],
    res_len: 0,
    retry_hold: DTLB_TRANSLATE_REQ_EMPTY,
    retry_hold_valid: false,
    retry_hold_dirty: false,
};

// ---- External parent-boundary request/response structs (Block §3.1) ----

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct ParentInsertLoadReq {
    pub tid: usize,
    pub seqnum: ProbeVal<u64>,
    pub pc: u64,
    pub rob_idx: u32,
    pub sre_id: u32,
    pub mem_size: u8,
    pub is_signed: bool,
    pub is_lr: bool,
    pub is_atomic: bool,
    pub is_acquire: bool,
    pub strictly_ordered: bool,
    pub force_virt: bool,
    pub load_execute: bool,
    pub dest_phys_reg: usize,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub amo_sq_phys_idx: u32,
    pub vec_uop: VecLsqUop,
    pub sib_total: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ParentInsertLoadResp {
    pub accepted: bool,
    pub lq_idx: u32,
    pub lq_pos: u64,
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct ParentInsertStoreReq {
    pub tid: usize,
    pub seqnum: ProbeVal<u64>,
    pub pc: u64,
    pub rob_idx: u32,
    pub mem_size: u8,
    pub is_sc: bool,
    pub is_atomic: bool,
    pub is_release: bool,
    pub is_acquire: bool,
    /// Dispatch-latched load-allocation frontier position
    /// (VSQ section 3.6 rule 7); Parent stamps it at
    /// insert, the caller value is ignored.
    pub lq_snap_pos: u64,
    pub is_cbo: bool,
    pub cbo_type: u8,
    pub barrier: bool,
    pub is_fence: bool,
    pub amo_op: u8,
    pub amo_pair_lq_idx: u32,
    pub force_virt: bool,
    pub dest_phys_reg: usize,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub vec_uop: VecLsqUop,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ParentInsertStoreResp {
    pub accepted: bool,
    pub vsq_id: u32,
    pub vsq_pos: u64,
    // No parked response: admission is evaluated in the
    // Parent routing pass on the combinational PSQ
    // `free_credits` (Parent §0/§3.1 #2), and a callee body
    // makes no interface calls, so a synchronous parked
    // response could only read a sampled shadow (C-M1).
    // The NSQ holder state is the admission truth.
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct ParentCommitLoadsReq {
    pub tid: usize,
    pub youngest_seqnum: ProbeVal<u64>,
    pub retire_pos: i64,
    pub rob_idx: u32,
    pub commit_priv: u8,
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct ParentCommitStoresReq {
    pub tid: usize,
    pub youngest_seqnum: ProbeVal<u64>,
    pub retire_pos: i64,
    pub rob_head_len: usize,
    pub rob_heads: [u32; VSQ_RETIRE_HEADS_MAX],
}

pub const PARENT_COMMIT_STORES_EMPTY: ParentCommitStoresReq = ParentCommitStoresReq {
    tid: 0,
    youngest_seqnum: ProbeVal::new(0),
    retire_pos: 0,
    rob_head_len: 0,
    rob_heads: [0; VSQ_RETIRE_HEADS_MAX],
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ParentSquashReq {
    pub tid: usize,
    pub boundary_rob_idx: u32,
    pub vsq_snap_pos: u64,
    pub lq_snap_pos: u64,
    pub include_inst: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ParentViolationSignal {
    pub valid: bool,
    pub tid: usize,
    pub kind: u8, // VIOL_RAW_NUKE | VIOL_RAR_FLUSH_AFTER | VIOL_BREAKER
    pub load_rob_idx: u32,
    pub load_sre_id: u32,
    pub load_pc: u64,
    /// Squash-boundary form, set by kind (Parent §3.5): true
    /// for `raw_nuke` / `breaker` (boundary is the predecessor,
    /// anchor squashed inclusive); false for `rar_flush_after`
    /// (exclusive `flushAfter`, anchor preserved).
    pub boundary_prev: bool,
}

pub const PARENT_VIOLATION_EMPTY: ParentViolationSignal = ParentViolationSignal {
    valid: false,
    tid: 0,
    kind: VIOL_RAW_NUKE,
    load_rob_idx: 0,
    load_sre_id: 0,
    load_pc: 0,
    boundary_prev: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ParentScalarRespOut {
    pub valid: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub dest_phys_reg: usize,
    pub data: u64,
    pub fault: FaultInfo,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub is_store: bool,
    pub is_sc: bool,
}

pub const PARENT_SCALAR_RESP_EMPTY: ParentScalarRespOut = ParentScalarRespOut {
    valid: false,
    tid: 0,
    rob_idx: 0,
    dest_phys_reg: 0,
    data: 0,
    fault: FAULT_NONE,
    cluster_id: 0,
    iq_local_id: 0,
    is_store: false,
    is_sc: false,
};

/// Store replay notification emitted when `PSQ::replay_search` frees a victim or self-replays (PSQ §3.1, B-7).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ParentStoreReplayOut {
    pub valid: bool,
    pub tid: usize,
    pub from_vsq_pos: u64,
    pub retry_waiting: bool,
    pub waiting_vsq_pos: u64,
}

pub const PARENT_STORE_REPLAY_EMPTY: ParentStoreReplayOut = ParentStoreReplayOut {
    valid: false,
    tid: 0,
    from_vsq_pos: 0,
    retry_waiting: false,
    waiting_vsq_pos: 0,
};

/// Parent-owned NSQ holder entry (Parent §2, §3.6).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct NsqEntry {
    pub valid: bool,
    pub parked: bool,
    pub tid: usize,
    pub vsq_id: u32,
    pub vsq_pos: u64,
    pub rob_idx: u32,
    pub ns_ls_elem: u8,
    pub ordered: bool,
    pub barrier: bool,
    pub is_release: bool,
    pub lq_snap_pos: u64,
}

pub const NSQ_ENTRY_EMPTY: NsqEntry = NsqEntry {
    valid: false,
    parked: false,
    tid: 0,
    vsq_id: 0,
    vsq_pos: 0,
    rob_idx: 0,
    ns_ls_elem: 0,
    ordered: false,
    barrier: false,
    is_release: false,
    lq_snap_pos: 0,
};

/// Parent-owned dispatch-latched pending load record (Parent §2, §3.7).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PendingLqRecord {
    pub valid: bool,
    pub tid: usize,
    pub lq_idx: u32,
    pub lq_pos: u64,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub sq_snap: u32,
    pub ss_dep_valid: bool,
    pub ss_dep_sq_idx: u32,
    pub ss_dep_strict: bool,
    pub aq_class: bool,
    /// Youngest older aq load-half lq_idx latched at
    /// insert (Grill 3); C_AQ park reference.
    pub aq_ref_valid: bool,
    pub aq_ref_lq_idx: u32,
    pub strictly_ordered: bool,
    pub pc: u64,
    pub is_vector_uop: bool,
    pub amo_sq_phys_idx: u32,
    pub mb_index: u16,
    pub fs_idx: u32,
    /// Fault-record owner bit (Parent W46): true on the last
    /// sibling's record (`uop_idx + 1 == sib_total` at the latch),
    /// promoted to the last surviving sibling on a partial
    /// squash. Exactly one live record per fault record carries
    /// it; its commit release fires the W46 free.
    pub fs_owner: bool,
    pub amo_std_done: bool,
    pub force_virt: bool,
    pub load_execute: bool,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub executed: bool,
    pub completed: bool,
}

pub const PENDING_LQ_EMPTY: PendingLqRecord = PendingLqRecord {
    valid: false,
    tid: 0,
    lq_idx: 0,
    lq_pos: 0,
    rob_idx: 0,
    uop_idx: 0,
    sq_snap: 0,
    ss_dep_valid: false,
    ss_dep_sq_idx: 0,
    ss_dep_strict: false,
    aq_class: false,
    aq_ref_valid: false,
    aq_ref_lq_idx: 0,
    strictly_ordered: false,
    pc: 0,
    is_vector_uop: false,
    amo_sq_phys_idx: 0,
    mb_index: 0,
    fs_idx: MB_FS_IDX_NONE,
    fs_owner: false,
    amo_std_done: false,
    force_virt: false,
    load_execute: false,
    cluster_id: 0,
    iq_local_id: 0,
    executed: false,
    completed: false,
};

/// Owed `lq_free_edge` (DEV2-S4): a cancelled load whose
/// echo obligation stood at squash (LRQ residency, paired
/// echo, or DTLB tracker) frees on the edge only when the
/// obligation clears; the Parent holds the owed edge here,
/// indexed by VLQ slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct OwedFreeEdge {
    pub valid: bool,
    pub tid: usize,
    pub lq_pos: u64,
}

pub const OWED_FREE_EDGE_EMPTY: OwedFreeEdge = OwedFreeEdge {
    valid: false,
    tid: 0,
    lq_pos: 0,
};

/// Per-thread sticky violation arbiter state (Parent §2, §3.5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ViolationHold {
    pub active: bool,
    pub payload: ParentViolationSignal,
    pub raw_pending: bool,
    pub rar_pending: bool,
    pub raw_held: ParentViolationSignal,
    /// StoreSet training operand for the held RAW loser,
    /// trained when it presents (Parent §3.5 rule 4).
    pub raw_held_store_vsq_id: u32,
    pub rar_held: ParentViolationSignal,
    /// DEV2-S3: breaker queues behind the active payload,
    /// never overwrites it.
    pub breaker_held: ParentViolationSignal,
}

pub const VIOLATION_HOLD_EMPTY: ViolationHold = ViolationHold {
    active: false,
    payload: PARENT_VIOLATION_EMPTY,
    raw_pending: false,
    rar_pending: false,
    raw_held: PARENT_VIOLATION_EMPTY,
    raw_held_store_vsq_id: 0,
    rar_held: PARENT_VIOLATION_EMPTY,
    breaker_held: PARENT_VIOLATION_EMPTY,
};

/// DEV2-S3 Parent staged skid queues (depth 4).
macro_rules! parent_staged_queue {
    ($name:ident, $empty:ident, $item:ty, $item_empty:expr) => {
        #[derive(Clone, Copy, Debug, ClTrace)]
        pub struct $name {
            pub len: usize,
            pub items: [$item; 4],
        }
        pub const $empty: $name = $name {
            len: 0,
            items: [$item_empty; 4],
        };
    };
}
parent_staged_queue!(ParentStorePaQueue, PARENT_STORE_PA_QUEUE_EMPTY, PsqDrainPaReq, PSQ_DRAIN_PA_REQ_EMPTY);
parent_staged_queue!(ParentVecRespQueue, PARENT_VEC_RESP_QUEUE_EMPTY, MbCreateVecLoadOut, MB_CREATE_VEC_LOAD_EMPTY);
parent_staged_queue!(ParentVrfWriteQueue, PARENT_VRF_WRITE_QUEUE_EMPTY, MbVrfWriteBatch, MB_VRF_WRITE_BATCH_EMPTY);
parent_staged_queue!(ParentAsyncFaultQueue, PARENT_ASYNC_FAULT_QUEUE_EMPTY, PsqAsyncFaultOut, PSQ_ASYNC_FAULT_EMPTY);

/// Owed StoreSet W7 training carrier (Parent §2, §3.5 rule 4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct InsVecMeta {
    pub mb_index: [u16; LOAD_INSERT_PORTS],
    pub fs_idx: [u32; LOAD_INSERT_PORTS],
    pub ss_dep_valid: [bool; LOAD_INSERT_PORTS],
    pub ss_dep_sq_idx: [u32; LOAD_INSERT_PORTS],
    pub ss_dep_strict: [bool; LOAD_INSERT_PORTS],
    pub len: usize,
}

/// Latched backward-bus free-count snapshot (Parent §2
/// `state_free_lq`/`state_free_sq`): early indication only.
/// Admission never reads it (Parent §3.1 #2/#3 combinational).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct BcFreeSnapshot<const NT: usize = 1> {
    pub vlq_free: [usize; NT],
    pub vsq_free: [usize; NT],
}

const INS_VEC_META_EMPTY: InsVecMeta = InsVecMeta {
    mb_index: [MB_IDX_NONE; LOAD_INSERT_PORTS],
    fs_idx: [MB_FS_IDX_NONE; LOAD_INSERT_PORTS],
    ss_dep_valid: [false; LOAD_INSERT_PORTS],
    ss_dep_sq_idx: [0; LOAD_INSERT_PORTS],
    ss_dep_strict: [false; LOAD_INSERT_PORTS],
    len: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TrainHold {
    pub owed: bool,
    pub store_vsq_id: u32,
    pub load_pc: u64,
}

pub const TRAIN_HOLD_EMPTY: TrainHold = TrainHold {
    owed: false,
    store_vsq_id: 0,
    load_pc: 0,
};

/// Published 6-frontier status snapshot per thread (Parent §3.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PublishedFrontiers {
    pub st_addr_ready: u32,
    pub drain: u32,
    pub visibility: u32,
    pub retire_ready: u32,
    pub data_ready: u32,
    pub resp_frontier: u32,
    pub psq_cmt_ptr: u64,
    pub sq_empty: bool,
    pub free_lq: usize,
    pub free_sq: usize,
    pub has_stores_to_wb: bool,
}

pub const PUBLISHED_FRONTIERS_EMPTY: PublishedFrontiers = PublishedFrontiers {
    st_addr_ready: 0,
    drain: 0,
    visibility: 0,
    retire_ready: 0,
    data_ready: 0,
    resp_frontier: 0,
    psq_cmt_ptr: 0,
    sq_empty: true,
    free_lq: 0,
    free_sq: 0,
    has_stores_to_wb: false,
};

/// Backward-control contribution filled every cycle
/// (Parent §3.4, Block §3.1): rename free-entry counts
/// plus the IEW stores-to-writeback predicate in its
/// count form (`state_stores_to_wb > 0 ∨ ¬sbuf_empty`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ParentBcContribution<const NT: usize = 1> {
    pub free_lq_entries: [usize; NT],
    pub free_sq_entries: [usize; NT],
    pub iew_has_stores_to_wb: [bool; NT],
}

pub const PARENT_BC_EMPTY: ParentBcContribution<1> = ParentBcContribution {
    free_lq_entries: [0],
    free_sq_entries: [0],
    iew_has_stores_to_wb: [false],
};

impl<const NT: usize> Default for ParentBcContribution<NT> {
    fn default() -> Self {
        ParentBcContribution {
            free_lq_entries: [0; NT],
            free_sq_entries: [0; NT],
            iew_has_stores_to_wb: [false; NT],
        }
    }
}


/// One paired transaction key held by Parent from joint
/// acceptance until the last owed obligation lands (ADR-0005):
/// C3 status, translation echo (fast result or late walk) and
/// data echo (paired demand or independent PA read) are distinct
/// obligations; the s3 fate alone does not close the key, so a
/// PSQ-forward win still consumes its echo exactly once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairedTxn {
    pub valid: bool,
    pub lane: usize,
    pub tid: usize,
    pub cflow_hint: usize,
    pub lq_idx: u32,
    /// Dispatch position of the load: the same-edge squash
    /// test at C1 compares it against `lq_snap_pos`
    /// (ADR-0010, L1DCache section 3.3).
    pub lq_pos: u64,
    pub age: usize,
    pub direct_awaiting_fast: bool,
    pub walk_awaiting: bool,
    pub demand: bool,
    pub status_seen: bool,
    pub echo_owed: bool,
    pub echo_landed: bool,
    pub tlb_owed: bool,
    pub tlb_landed: bool,
    pub fate_done: bool,
    pub fate_replay: bool,
    /// Wakeup correction (LoadUnit section 3.8, ADR-0005):
    /// blind early pop, cancelled by a not-on-time status
    /// before the pop, NACKed by one after it.
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub rob_idx: u32,
    pub wake_age: usize,
    pub early_fired: bool,
    pub nack_fired: bool,
    pub wake_cancelled: bool,
    pub status_hit: bool,
    pub status_data_on_time: bool,
    /// PL2 return hint (PL2 spec 4.2): armed on a verified-hit
    /// hint with sufficient lead, fired as a second early pop
    /// at `pl2_hint_edge - PL2_HINT_LEAD`. A hint never
    /// completes the load or releases its identity.
    pub pl2_hint_armed: bool,
    pub pl2_hint_fired: bool,
    pub pl2_hint_edge: u64,
}

pub const PAIRED_TXN_EMPTY: PairedTxn = PairedTxn {
    valid: false,
    lane: 0,
    tid: 0,
    cflow_hint: 0,
    lq_idx: 0,
    lq_pos: 0,
    age: 0,
    direct_awaiting_fast: false,
    walk_awaiting: false,
    demand: false,
    status_seen: false,
    echo_owed: false,
    echo_landed: false,
    tlb_owed: false,
    tlb_landed: false,
    fate_done: false,
    fate_replay: false,
    cluster_id: 0,
    iq_local_id: 0,
    rob_idx: 0,
    wake_age: 0,
    early_fired: false,
    nack_fired: false,
    wake_cancelled: false,
    status_hit: false,
    status_data_on_time: false,
    pl2_hint_armed: false,
    pl2_hint_fired: false,
    pl2_hint_edge: 0,
};

/// Wakeup signal kinds on `ext_wakeup` (LoadUnit section 3.8).
pub const WAKE_EARLY: u8 = 0;
pub const WAKE_NACK: u8 = 1;
pub const WAKE_REAL: u8 = 2;

/// PL2 return-hint lead (PL2 spec 4.2): the hint early pop
/// fires this many edges before the hinted LSQ result edge,
/// the same lead the blind pop uses against the L1 result
/// (`L1_HIT_LAT - ISS_LAT` at the Parent boundary; the bridge
/// queue supplies the remaining issue latency).
pub const PL2_HINT_LEAD: u64 = 2;

/// One wakeup-correction signal for a paired scalar load.
/// `WAKE_EARLY` is the blind pop; `WAKE_NACK` retracts it when
/// the C3 status says the data is not on time (or the pass
/// replays); `WAKE_REAL` settles an early whose pass was
/// dropped/killed with no scalar response. A completing pass
/// settles through `ext_scalar_resp` instead.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ParentWakeupOut {
    pub valid: bool,
    pub kind: u8,
    pub tid: usize,
    pub rob_idx: u32,
    pub cluster_id: usize,
    pub iq_local_id: usize,
}

pub const PARENT_WAKEUP_EMPTY: ParentWakeupOut = ParentWakeupOut {
    valid: false,
    kind: WAKE_EARLY,
    tid: 0,
    rob_idx: 0,
    cluster_id: 0,
    iq_local_id: 0,
};

/// Staged LRQ s3 fate: enqueued the cycle after it is recorded
/// (and after a same-cycle `generation_alloc` has committed).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct StagedEnqueue {
    pub valid: bool,
    pub tid: usize,
    pub lrq_idx: usize,
    pub is_replay: bool,
    pub cause: u8,
    pub block_ref: u32,
    pub block_ref_is_strict: bool,
}

pub const STAGED_ENQUEUE_EMPTY: StagedEnqueue = StagedEnqueue {
    valid: false,
    tid: 0,
    lrq_idx: 0,
    is_replay: false,
    cause: 0,
    block_ref: 0,
    block_ref_is_strict: false,
};

/// Replay generation request refused by a full LRQ, retried on
/// later cycles; its fate enqueue follows allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct StagedGen {
    pub valid: bool,
    pub item: LrqGenItem,
    pub cause: u8,
    pub block_ref: u32,
    pub block_ref_is_strict: bool,
}

pub const STAGED_GEN_EMPTY: StagedGen = StagedGen {
    valid: false,
    item: LRQ_GEN_ITEM_EMPTY,
    cause: 0,
    block_ref: 0,
    block_ref_is_strict: false,
};

/// Parent paired accounting: transaction keys, staged LRQ
/// echo/write-addr/enqueue/generation queues (LRQ inputs are
/// single-set batches, so excess events carry to later cycles
/// in order) and exactly-once counters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PairedAccounting {
    pub txns: [PairedTxn; 16],
    pub enqueue_q: [StagedEnqueue; 16],
    pub enqueue_len: usize,
    pub gen_q: [StagedGen; 8],
    pub gen_len: usize,
    pub dc_iss_q: [LrqEchoItem; 16],
    pub dc_iss_len: usize,
    pub dc_land_q: [LrqEchoItem; 16],
    pub dc_land_len: usize,
    pub tlb_iss_q: [LrqEchoItem; 16],
    pub tlb_iss_len: usize,
    pub tlb_land_q: [LrqEchoItem; 16],
    pub tlb_land_len: usize,
    pub waddr_q: [LrqWriteAddrItem; 8],
    pub waddr_len: usize,
    pub wake_q: [LrqTlbWakeItem; 8],
    pub wake_len: usize,
    pub dc_outstanding: [LrqEchoItem; 16],
    pub dc_outstanding_len: usize,
    pub issued: usize,
    pub refused: usize,
    pub status_seen: usize,
    pub echo_landed: usize,
    pub late_walk: usize,
    pub deadline_miss: usize,
    pub duplicate_dropped: usize,
    pub wake_early: usize,
    pub wake_nack: usize,
    pub wake_cancelled: usize,
    /// PL2 return-hint consumption (PL2 spec 4.2): hints
    /// processed, early pops fired from a hint, hints
    /// suppressed (late, duplicate, earlier wakeup live, or
    /// no live paired key), and slips NACKed after a hint pop.
    pub hint_seen: usize,
    pub hint_fired: usize,
    pub hint_suppressed: usize,
    pub hint_slip: usize,
    /// Fast direct results cancelled by a squash through the
    /// C1 edge (same-edge squash wins over a translation hit).
    pub squash_cancelled: usize,
    pub fwd_queries: usize,
    pub fwd_resps: usize,
}

pub const PAIRED_ACCOUNTING_EMPTY: PairedAccounting = PairedAccounting {
    txns: [PAIRED_TXN_EMPTY; 16],
    enqueue_q: [STAGED_ENQUEUE_EMPTY; 16],
    enqueue_len: 0,
    gen_q: [STAGED_GEN_EMPTY; 8],
    gen_len: 0,
    dc_iss_q: [LRQ_ECHO_ITEM_EMPTY; 16],
    dc_iss_len: 0,
    dc_land_q: [LRQ_ECHO_ITEM_EMPTY; 16],
    dc_land_len: 0,
    tlb_iss_q: [LRQ_ECHO_ITEM_EMPTY; 16],
    tlb_iss_len: 0,
    tlb_land_q: [LRQ_ECHO_ITEM_EMPTY; 16],
    tlb_land_len: 0,
    waddr_q: [LRQ_WRITE_ADDR_ITEM_EMPTY; 8],
    waddr_len: 0,
    wake_q: [LRQ_TLB_WAKE_ITEM_EMPTY; 8],
    wake_len: 0,
    dc_outstanding: [LRQ_ECHO_ITEM_EMPTY; 16],
    dc_outstanding_len: 0,
    issued: 0,
    refused: 0,
    status_seen: 0,
    echo_landed: 0,
    late_walk: 0,
    deadline_miss: 0,
    duplicate_dropped: 0,
    wake_early: 0,
    wake_nack: 0,
    wake_cancelled: 0,
    hint_seen: 0,
    hint_fired: 0,
    hint_suppressed: 0,
    hint_slip: 0,
    squash_cancelled: 0,
    fwd_queries: 0,
    fwd_resps: 0,
};

/// Default paired-neighbour sink bound by `LsqV2Subsystem::build`:
/// never ready, so joint acceptance refuses and scalar loads keep
/// the legacy translate path until the composed neighbours
/// (L1D paired ports + direct DTLB) are bound in its place.
pub const PAIRED_STATUS_EMPTY: PairedLoadStatus = PairedLoadStatus {
    valid: false,
    lane: 0,
    tid: 0,
    idx: 0,
    is_frag1: false,
    cflow_hint: 0,
    hit: false,
    data_on_time: false,
};
pub const PAIRED_RESP_EMPTY: PairedLoadResp = PairedLoadResp {
    lane: 0,
    tid: 0,
    idx: 0,
    is_frag1: false,
    cflow_hint: 0,
    data: 0,
    beat_data: [0; 16],
    fault: 0,
    exok: false,
    retry: false,
};

#[cl_component]
pub struct PairedNeighbourSinkCL<const NT: usize = 1> {}

impl<const NT: usize> PairedNeighbourSinkCL<NT> {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl<const NT: usize> PairedNeighbourSinkCL<NT> {
    /// Default bc sink: contribution dropped until the
    /// composed IEW bridge is bound in its place.
    #[callee]
    pub fn recv_bc(&mut self, _msg: ParentBcContribution<NT>) {}
    #[callee]
    pub fn recv_lsq_bc(&mut self, _msg: crate::cl::types::LsqBackwardContrib<NT>) {}
    /// Testbench sbuf tie: empty when no Sbuffer is
    /// composed (TestbenchInjection §3.2).
    #[callee]
    pub fn sbuf_empty(&self) -> bool {
        true
    }
    #[callee(rdy = false)]
    pub fn recv_prologue(&mut self, _msg: PairedLoadPrologue) {}
    #[callee(rdy = false)]
    pub fn recv_continuation(&mut self, _msg: PairedLoadContinuation) {}
    #[callee(rdy = false)]
    pub fn recv_direct_req(&mut self, _msg: DirectDtlbReq) {}
    #[callee]
    pub fn recv_wakeup(&mut self, _msg: ParentWakeupOut) {}
    #[callee]
    pub fn recv_kill_rc(&mut self, _msg: (usize, usize)) {}
    #[callee]
    pub fn recv_store_replay(&mut self, _msg: (usize, u64, bool)) {}
    /// Default dest-release sink: dropped until the
    /// composed Commit deferred-free FIFO is bound.
    #[callee]
    pub fn recv_dest_release(&mut self, _msg: (usize, usize)) {}
}

/// `LSQv2ParentCL`: owns all external Block §3 ports, NSQ, pending table,
/// violation class-pending arbiter, and 6-frontier status publication.
#[cl_component]
pub struct LsqV2ParentCL<
    const VLQ_SZ: usize = 24,
    const VSQ_SZ: usize = 32,
    const PSQ_SZ: usize = 16,
    const ORB_SZ: usize = 8,
    const NT: usize = 1,
> {
    // ---- Parent §2 state ----
    #[state(default = [false; NT])]
    pub state_recovery: [bool; NT],
    #[state(default = [0; NT])]
    pub state_vlq_enq_ptr: [u64; NT],
    #[state(default = [0; NT])]
    pub state_vsq_enq_ptr: [u64; NT],
    #[state(default = [0; NT])]
    pub state_free_lq: [usize; NT],
    #[state(default = [0; NT])]
    pub state_free_sq: [usize; NT],
    /// W46 free retention queue: frees generated by commit
    /// release / squash-no-survivor wait here until delivered to
    /// MergeBuffer at the batch rate (4/cycle), so a commit
    /// burst wider than the batch loses no free. Depth VLQ_SZ
    /// bounds it: each queued entry names a distinct still-valid
    /// fault record. Circular buffer, head + len.
    /// Exact fault-record free count: both edges are
    /// Parent-initiated (sibling-0 alloc at insert, W46 free
    /// delivery), so the count is exact at every insert
    /// cycle, unlike a sampled child count. A full table
    /// NACKs the whole dispatch (MergeBuffer §1.1).
    #[state(default = 0)]
    pub state_fs_free_count: usize,
    #[state(default = [MbFaultStateFreeReq { tid: 0, fs_idx: MB_FS_IDX_NONE }; VLQ_SZ])]
    pub state_fs_free_q: [MbFaultStateFreeReq; VLQ_SZ],
    #[state(default = 0)]
    pub state_fs_free_q_head: usize,
    #[state(default = 0)]
    pub state_fs_free_q_len: usize,
    #[state(default = true)]
    boot: bool,

    #[state(default = [NSQ_ENTRY_EMPTY; VSQ_SZ])]
    pub state_nsq: [NsqEntry; VSQ_SZ],
    #[state(default = 0)]
    pub nsq_rr_last: usize,

    #[state(default = [PENDING_LQ_EMPTY; VLQ_SZ])]
    pub state_pending_lq: [PendingLqRecord; VLQ_SZ],

    #[state(default = [OWED_FREE_EDGE_EMPTY; VLQ_SZ])]
    pub state_owed_free_edge: [OwedFreeEdge; VLQ_SZ],
    #[pending]
    next_owed_set: PendingBatch<OwedFreeEdge, 160>,
    #[pending]
    next_owed_clear: PendingBatch<OwedFreeEdge, 160>,
    #[pending]
    next_tlbi_sync_set: PendingBatch<usize, 4>,

    #[state(default = [false; NT])]
    pub state_redirect_active: [bool; NT],
    #[state(default = [0; NT])]
    pub state_redirect_rob_idx: [u32; NT],
    #[state(default = [false; NT])]
    pub state_redirect_include: [bool; NT],

    #[state(default = [false; NT])]
    pub excl_in_flight: [bool; NT],
    #[state(default = [0; NT])]
    pub excl_lr_rob_idx: [u32; NT],
    #[state(default = [false; NT])]
    pub excl_lr_resp_landed: [bool; NT],
    /// NC LR `sq_snap` age key for the orphan clear
    /// (Parent W41: landed ∧ drain not before snap).
    #[state(default = [0; NT])]
    pub excl_lr_sq_snap: [u32; NT],
    /// Published NC SC held-dest list per tid (Parent
    /// §3.4), refreshed in the frontier poll.
    #[state(default = [VSQ_HELD_DESTS_EMPTY; NT])]
    pub state_held_dests: [VsqHeldDests; NT],
    #[state(default = [false; NT])]
    pub excl_lu_clear_owed: [bool; NT],

    #[state(default = [VIOLATION_HOLD_EMPTY; NT])]
    pub state_violation_hold: [ViolationHold; NT],
    /// Owed W7 training queue per thread (DEV2-S3): a
    /// presentation while a prior training call is still
    /// owed queues, never overwrites. Depth 4 bounds the
    /// ack-rate presentation burst against the shared
    /// 1/cycle training call.
    #[state(default = [[TRAIN_HOLD_EMPTY; 4]; NT])]
    pub state_train_hold: [[TrainHold; 4]; NT],
    #[state(default = [0; NT])]
    pub state_train_len: [usize; NT],
    #[state(default = 0)]
    pub state_train_turn: usize,

    #[state(default = [PUBLISHED_FRONTIERS_EMPTY; NT])]
    pub published: [PublishedFrontiers; NT],

    #[next]
    published_next: Next<[PublishedFrontiers; NT]>,

    /// ROB head slot per tid, latched from the composed
    /// non-spec head notification (the same signal
    /// LoadUnit latches for its head gate); published to
    /// LRQ C_SO / breaker head-sparing (Parent §3.4).
    #[state(default = [0u32; NT])]
    pub state_rob_head: [u32; NT],
    #[state(default = [false; NT])]
    pub state_rob_head_valid: [bool; NT],
    #[state(default = [false; NT])]
    pub state_last_aq_valid: [bool; NT],
    #[state(default = [0; NT])]
    pub state_last_aq_lq_idx: [u32; NT],
    #[state(default = [0; NT])]
    pub state_ld_wb: [u32; NT],
    #[next]
    state_ld_wb_next: Next<[u32; NT]>,

    /// Latched commit-store heads per tid: the retire
    /// walk re-runs every cycle against the current
    /// retire/resp frontiers (Parent §3.3 re-run form),
    /// so an early commit event is not lost while
    /// `retire_ready` holds.
    #[state(default = [PARENT_COMMIT_STORES_EMPTY; NT])]
    pub state_cmt_heads: [ParentCommitStoresReq; NT],

    #[state(default = [false; NT])]
    pub state_cmt_valid: [bool; NT],

    /// LRQ/RAR capacities, set by the subsystem composer;
    /// bounds for the stale-mask probe scans.
    #[state(default = 0usize)]
    pub lrq_sz: usize,

    #[state(default = 0usize)]
    pub rar_sz: usize,

    #[state(default = PAIRED_ACCOUNTING_EMPTY)]
    pub paired_acct: PairedAccounting,
    #[next]
    paired_acct_next: Next<PairedAccounting>,

    /// The one per-hart order allocator (PL2 spec 1.2/6.2):
    /// the Parent stamps every paired prologue, independent
    /// PA read and store drain at emission, so positions are
    /// comparable across the three streams. Positions start
    /// at 1; 0 means unordered. The core bridge tracks the
    /// stamped positions, owns fence-cut issue and the
    /// independent/store successor hold, and snapshots the
    /// cut through `order_cut`; the Parent holds paired
    /// successors while a cut is live.
    #[state(default = [1; NT])]
    pub order_next: [u64; NT],
    #[next]
    order_next_next: Next<[u64; NT]>,
    #[state(default = [false; NT])]
    pub order_live: [bool; NT],
    #[state(default = [0; NT])]
    pub order_live_id: [usize; NT],
    /// Cut-live set from the bridge `order_cut` call this
    /// cycle. Bypass visibility orders the bridge once
    /// before this once, so a paired candidate in the cut
    /// cycle is already a held successor and every stamp of
    /// the cycle is after the cut.
    #[pending(vis = bypass)]
    pending_order_live_set: PendingBatch<(usize, u64), NT>,
    /// Cut release forwarded by the bridge after
    /// `order_done`; same bypass ordering as the set.
    #[pending(vis = bypass)]
    pending_order_release: PendingBatch<(usize, usize), NT>,

    /// Lanes with a PSQ forward query issued last cycle whose
    /// registered response is read and delivered this cycle.
    #[state(default = [false; LOAD_PORTS])]
    pub fwd_resp_pending: [bool; LOAD_PORTS],
    #[next]
    fwd_resp_pending_next: Next<[bool; LOAD_PORTS]>,

    #[state(default = [false; NT])]
    pub tlbi_pending: [bool; NT],
    #[state(default = [false; NT])]
    pub tlbi_sync_comp_out: [bool; NT],
    #[state(default = [false; NT])]
    pub tlbi_squash_seen: [bool; NT],

    #[probe(state, layer = "perf", default = 0)]
    pub snoop_seen_count: ProbeState<u64>,

    // Staged outbound external signals emitted in #[once].
    #[state(default = [PARENT_SCALAR_RESP_EMPTY; LOAD_PORTS])]
    staged_scalar_resp: [ParentScalarRespOut; LOAD_PORTS],
    #[next]
    staged_scalar_resp_next: Next<[ParentScalarRespOut; LOAD_PORTS]>,

    #[state(default = [LOAD_PA_REQ_EMPTY; LOAD_PORTS])]
    staged_load_pa: [LoadPaReq; LOAD_PORTS],
    #[next]
    staged_load_pa_next: Next<[LoadPaReq; LOAD_PORTS]>,

    /// DEV2-S3 staged skid queues (depth 4): an unsent
    /// payload holds the head, producers queue behind it.
    #[state(default = PARENT_STORE_PA_QUEUE_EMPTY)]
    staged_store_pa: ParentStorePaQueue,
    #[next]
    staged_store_pa_next: Next<ParentStorePaQueue>,

    #[state(default = PARENT_VEC_RESP_QUEUE_EMPTY)]
    staged_vec_resp: ParentVecRespQueue,
    #[next]
    staged_vec_resp_next: Next<ParentVecRespQueue>,

    #[state(default = PARENT_VRF_WRITE_QUEUE_EMPTY)]
    staged_vrf_write: ParentVrfWriteQueue,
    #[next]
    staged_vrf_write_next: Next<ParentVrfWriteQueue>,

    #[state(default = [MB_FS_IDX_NONE; NT])]
    pub state_fs_idx_latch: [u32; NT],
    #[state(default = [0; NT])]
    pub state_fs_base_rob_latch: [u32; NT],
    #[pending]
    next_ins_vec_meta: Pending<InsVecMeta>,
    #[pending]
    next_bc_free: Pending<BcFreeSnapshot<NT>>,
    #[pending]
    next_rar_viol: Pending<ParentViolationSignal>,
    #[pending]
    next_completed_lq: PendingBatch<(usize, u64), 4>,
    #[pending]
    next_nsq_park: PendingBatch<(usize, u64), 4>,
    #[pending]
    next_nsq_promote: PendingBatch<(usize, usize), 4>,
    #[pending]
    next_ins_store_resv: PendingBatch<(usize, u64), STORE_INSERT_PORTS>,
    /// AMO STD accept marks (Parent §3.7): (tid, vsq_id).
    #[pending]
    next_amo_std_done: PendingBatch<(usize, u32), 4>,
    /// excl_in_flight producer events (Parent W41):
    /// set (tid, rob_idx, sq_snap), landed tid, clear tid.
    #[pending]
    next_excl_set: PendingBatch<(usize, u32, u32), 4>,
    #[pending]
    next_excl_landed: PendingBatch<usize, 4>,
    #[pending]
    next_excl_clear: PendingBatch<usize, 4>,
    /// LoadUnit excl_clear forwards owed next once.
    #[pending]
    next_excl_lu_clear: PendingBatch<usize, 4>,
    #[pending]
    next_held_dests: Pending<[VsqHeldDests; NT]>,
    #[pending]
    next_excl_lu_sent: PendingBatch<usize, 4>,

    #[state(default = PARENT_ASYNC_FAULT_QUEUE_EMPTY)]
    staged_async_fault: ParentAsyncFaultQueue,
    #[next]
    staged_async_fault_next: Next<ParentAsyncFaultQueue>,

    /// DEV2-S3 deferred RAW excess queue: site-3 items
    /// that did not fit the merged c_raw_wb call wait here
    /// oldest-first, never dropped.
    #[state(default = [PsqDeferredRawOut { valid: false, tid: 0, vsq_id: 0, line_paddr: 0, byte_present: 0 }; 8])]
    state_def_q: [PsqDeferredRawOut; 8],
    #[state(default = 0)]
    state_def_len: usize,
    #[pending]
    next_def_excess: Pending<([PsqDeferredRawOut; 8], usize)>,

    // DEV-S5c lane skid (H2): one held vector exec per vector
    // lane at the LSQ entry, forwarded to LoadUnit/StoreUnit
    // only when that unit's skid accepts; the exec callees are
    // not ready while the skid (or its intake pending) is
    // occupied, so a held valid is never overwritten. Squash
    // kills the held valid.
    #[state(default = VEC_EXEC_LOAD_EMPTY)]
    pub state_vec_ld_skid: VecExecLoadReq,
    #[state(default = VEC_EXEC_STORE_EMPTY)]
    pub state_vec_st_skid: VecExecStoreReq,
    /// Forwarded this cycle: (from_skid, tid, lq_pos, cluster, iq).
    #[pending]
    next_vec_ld_forwarded: Pending<(bool, usize, u64, usize, usize)>,
    /// Forwarded this cycle: from_skid.
    #[pending]
    next_vec_st_forwarded: Pending<bool>,

    // ---- Layer-1 external CalleeIfcCL buffers ----
    #[pending(vis = bypass)]
    pending_ins_load: PendingBatch<ParentInsertLoadReq, LOAD_INSERT_PORTS>,
    #[pending(vis = bypass)]
    pending_ins_store: PendingBatch<ParentInsertStoreReq, STORE_INSERT_PORTS>,
    #[pending(vis = bypass)]
    pending_exec_load: PendingBatch<ScalarExecLoadReq, LOAD_PORTS>,
    #[pending(vis = bypass)]
    pending_exec_vec_load: Pending<VecExecLoadReq>,
    #[pending(vis = bypass)]
    pending_exec_sta: PendingBatch<ScalarExecStoreAddrReq, 2>,
    #[pending(vis = bypass)]
    pending_exec_vec_sta: Pending<VecExecStoreReq>,
    #[pending(vis = bypass)]
    pending_exec_std: PendingBatch<ExecStoreDataReq, 3>,
    #[pending(vis = bypass)]
    pending_cmt_loads: PendingBatch<ParentCommitLoadsReq, 4>,
    #[pending(vis = bypass)]
    pending_cmt_stores: PendingBatch<ParentCommitStoresReq, 4>,
    #[pending(vis = bypass)]
    pending_non_spec: PendingBatch<(usize, u32), 4>,
    #[pending(vis = bypass)]
    pending_squash: Pending<ParentSquashReq>,
    /// W46 frees delivered to MergeBuffer in this cycle's
    /// `#[once]` pass; `commit_state` pops them from the
    /// retention queue before appending newly generated frees.
    #[pending]
    next_fs_free_delivered: Pending<usize>,
    #[pending]
    pending_viol_ack: PendingBatch<usize, 4>,
    #[pending]
    pending_tlbi: Pending<usize>,
    #[pending(vis = bypass)]
    pending_snoop: Pending<u64>,
    #[pending(vis = bypass)]
    pending_dc_load_resp: PendingBatch<LoadPaResp, LOAD_PORTS>,
    #[pending(vis = bypass)]
    pending_dc_store_resp: PendingBatch<PsqDcacheRespIn, 4>,
    // Status/echo are registered (commit -> state queue ->
    // next-cycle router): L1D emits them from its process once
    // while the router reads the prologue ready, so a bypass
    // path would close a combinational cycle. The s3 park
    // absorbs the extra cycle; the direct result stays bypass
    // because the C1 continuation deadline needs it.
    #[pending]
    pending_paired_status: PendingBatch<PairedLoadStatus, 8>,
    #[pending]
    pending_paired_resp: PendingBatch<PairedLoadResp, 8>,
    #[state(default = [PAIRED_STATUS_EMPTY; 8])]
    paired_status_q: [PairedLoadStatus; 8],
    #[state(default = 0)]
    paired_status_q_len: usize,
    #[state(default = [PAIRED_RESP_EMPTY; 8])]
    paired_resp_q: [PairedLoadResp; 8],
    #[state(default = 0)]
    paired_resp_q_len: usize,
    /// Common cycle counter (PL2 spec 7.2): starts at zero
    /// with the PL2 counter and increments every commit, so a
    /// hint `expected_edge` compares directly against it. The
    /// comparison window stays below half the modulus.
    #[state(default = 0)]
    pub state_cycle: u64,
    /// PL2 return hints are registered like status/echo: PL2
    /// emits from its once, the router consumes next cycle.
    #[pending]
    pending_pl2_hint: PendingBatch<Pl2ReturnHint, 8>,
    #[state(default = [Pl2ReturnHint { lane: 0, tid: 0, idx: 0, is_frag1: false, cflow_hint: 0, expected_edge: 0 }; 8])]
    pl2_hint_q: [Pl2ReturnHint; 8],
    #[state(default = 0)]
    pl2_hint_q_len: usize,
    // Batch covers a full MMU answer cycle (seven lanes) plus
    // same-cycle C1 fast-miss deadlines for the load lanes.
    #[pending(vis = bypass)]
    pending_direct_resp: PendingBatch<DirectDtlbResp, 16>,

    // ---- Child feedback buffers (breaks all §5 cycles) ----
    #[pending(vis = bypass)]
    fb_vsq_can_wb: PendingBatch<VsqSetCanWbReq, 4>,
    #[pending(vis = bypass)]
    fb_vsq_redirect: PendingBatch<VsqRedirectCleanReq, 4>,
    #[pending(vis = bypass)]
    fb_vsq_free: PendingBatch<VsqFreeNotifyReq, 4>,
    #[pending(vis = bypass)]
    fb_vsq_consumed: PendingBatch<VsqConsumedHeadsReq, 4>,
    #[pending(vis = bypass)]
    fb_raw_p3: PendingBatch<RawP3Output<NT>, 4>,
    #[pending(vis = bypass)]
    fb_lrq_reissue: PendingBatch<LrqReissueOut, 4>,
    #[pending(vis = bypass)]
    fb_lrq_kill: PendingBatch<LrqKillCflowReq<32>, 4>,
    #[pending(vis = bypass)]
    fb_lrq_breaker: PendingBatch<LrqBreakerOut, 4>,
    #[pending(vis = bypass)]
    fb_lrq_fe: PendingBatch<LrqFreeEdgeOut, 4>,
    #[pending(vis = bypass)]
    fb_psq_drain: PendingBatch<PsqDrainPaReq, 4>,
    #[pending(vis = bypass)]
    fb_psq_uop_drained: PendingBatch<PsqUopDrainedOut<NT>, 4>,
    #[pending(vis = bypass)]
    fb_psq_reissue_tlb: PendingBatch<PsqReissueTlbOut, 4>,
    #[pending(vis = bypass)]
    fb_psq_def_raw: PendingBatch<PsqDeferredRawOut, 4>,
    #[pending(vis = bypass)]
    fb_psq_afault: PendingBatch<PsqAsyncFaultOut, 4>,
    #[pending(vis = bypass)]
    fb_psq_ncsc: PendingBatch<PsqNcScVerdictOut, 4>,
    #[pending(vis = bypass)]
    fb_psq_resp_pending: PendingBatch<PsqRespPendingOut, 8>,
    #[pending(vis = bypass)]
    pending_dest_rel_mark: PendingBatch<VsqEntryRef, 4>,
    #[pending(vis = bypass)]
    fb_mb_vrf: PendingBatch<MbVrfWriteBatch, 4>,
    #[pending(vis = bypass)]
    fb_mb_create: PendingBatch<MbCreateVecLoadOut, 4>,
    #[pending(vis = bypass)]
    fb_mb_dst_init: PendingBatch<MbDstInitBatch, 4>,
    #[pending(vis = bypass)]
    fb_mb_drop: PendingBatch<MbDropNameBatch, 4>,
    #[pending(vis = bypass)]
    fb_ss_wakeup: PendingBatch<MdpWakeupReq, 4>,
    #[pending(vis = bypass)]
    fb_dtlb_res: PendingBatch<DtlbTranslateResult, 8>,

    // Direct data TLB dedicated lanes and outstanding tracker.
    // No queue: each lane presents same-cycle while the
    // downstream ready holds; producers hold in s0 / PSQ
    // otherwise. The retry lane carries a 1-deep presentation
    // skid (its producer is entry-driven, with no s0 latch to
    // hold in). The tracker keys on (is_sq, tlb_hint) with an
    // incarnation identity beside the key.
    #[state(default = [DTLB_TRACKER_EMPTY; DTLB_TRACKER_DEPTH])]
    dtlb_tracker: [DtlbTrackerEntry; DTLB_TRACKER_DEPTH],
    #[state(default = 0)]
    dtlb_tracker_count: usize,
    #[state(default = 0)]
    dtlb_tracker_gen: u64,
    #[state(default = DTLB_TRANSLATE_REQ_EMPTY)]
    dtlb_retry_hold: DtlbTranslateReq,
    #[state(default = false)]
    dtlb_retry_hold_valid: bool,
    #[pending]
    next_dtlb_delta: Pending<ParentDtlbDelta>,

    // ---- Internal child callers ----
    #[caller]
    pub c_vlq_enq: Caller<VlqEnqAllocReq, VlqEnqAllocResp>,
    #[caller]
    pub c_vlq_mark: Caller<VlqMarkCommittedReq, ()>,
    #[caller]
    pub c_vlq_cancel: Caller<VlqCancelAfterReq, ()>,
    #[caller]
    pub c_vlq_retire: Caller<VlqRetirePosReq, ()>,
    #[caller]
    pub c_vlq_fe: Caller<VlqEntryRef, ()>,
    #[caller]
    pub c_vlq_dst_init: Caller<VlqEntryRef, ()>,
    #[caller]
    pub c_vlq_amo: Caller<VlqEntryRef, ()>,
    #[caller]
    pub c_vlq_rec: Caller<VlqRecoveringReq, ()>,
    #[caller]
    pub c_vlq_free: Caller<usize, usize>,
    #[caller]
    pub c_vlq_ld_wb: Caller<usize, u32>,
    #[caller]
    pub c_vlq_ld_wb_pos: Caller<usize, u64>,
    #[caller]
    pub c_vlq_entry_alloc: Caller<VlqEntryRef, bool>,

    #[caller]
    pub c_vsq_enq: Caller<VsqEnqAllocReq, VsqEnqAllocResp>,
    #[caller]
    pub c_vsq_retire: Caller<VsqRetireWalkReq, ()>,
    #[caller]
    pub c_vsq_cancel: Caller<VsqCancelAfterReq, ()>,
    #[caller]
    pub c_vsq_exec: Caller<VsqSetExecutedReq, ()>,
    #[caller]
    pub c_vsq_drained: Caller<VsqEntryRef, ()>,
    #[caller]
    pub c_vsq_free: Caller<usize, usize>,
    #[caller]
    pub c_vsq_barrier_proc: Caller<VsqEntryRef, ()>,
    #[caller]
    pub c_vsq_sc_pend_set: Caller<VsqEntryRef, ()>,
    #[caller]
    pub c_vsq_sc_pend_clr: Caller<VsqEntryRef, ()>,
    #[caller]
    pub c_vsq_find_rob: Caller<(usize, u32), VsqRobLookupResp>,
    #[caller]
    pub c_vsq_sc_pend: Caller<usize, VsqRobLookupResp>,
    #[caller]
    pub c_vsq_entry_live: Caller<VsqEntryRef, bool>,
    #[caller]
    pub c_vsq_resp_frontier: Caller<usize, u64>,
    #[caller]
    pub c_vsq_resp_set: Caller<VsqEntryRef, ()>,
    #[caller]
    pub c_vsq_resp_clr: Caller<VsqEntryRef, ()>,
    #[caller]
    pub c_vsq_dest_rel: Caller<VsqEntryRef, ()>,
    #[caller]
    pub c_vsq_barrier_hold: Caller<(usize, u64), VsqBarrierHold>,
    #[caller]
    pub c_vsq_held_dests: Caller<usize, VsqHeldDests>,

    #[caller]
    pub c_ss_check: Caller<SsCheckReq, SsCheckResp>,
    #[caller]
    pub c_ss_alloc: Caller<SsAllocStoreReq, ()>,
    #[caller]
    pub c_ss_viol: Caller<SsViolationReq, ()>,
    #[caller]
    pub c_ss_squash: Caller<SsSquashReq, ()>,
    #[caller]
    pub c_ss_free: Caller<SsStoreKey, ()>,
    #[caller]
    pub c_ss_addr_ready: Caller<SsMarkAddrReadyReq, ()>,

    #[caller]
    pub c_rar_alloc: Caller<RarAllocAndQueryReq<NT>, ()>,
    #[caller]
    pub c_rar_resp: Caller<usize, RarResp>,
    #[caller]
    pub c_rar_release: Caller<u64, ()>,
    #[caller]
    pub c_rar_squash: Caller<RarSquashReq, ()>,
    #[caller]
    pub c_rar_frontier: Caller<RarFrontierTick<NT>, ()>,
    #[caller]
    pub c_rar_revoke: Caller<RarRevokeReq, ()>,
    #[caller]
    pub c_raw_reg: Caller<RawRegisterReq<NT>, ()>,
    #[caller]
    pub c_raw_resp: Caller<usize, RawResp>,
    #[caller]
    pub c_raw_wb: Caller<RawStoreWritebackReq, ()>,
    #[caller]
    pub c_raw_squash: Caller<RawSquashReq, ()>,
    #[caller]
    pub c_raw_frontier: Caller<RawFrontierTick<NT>, ()>,
    #[caller]
    pub c_raw_revoke: Caller<RawRevokeReq, ()>,
    #[caller]
    pub c_rar_full: Caller<(), bool>,
    #[caller]
    pub c_raw_full: Caller<(), bool>,
    #[caller]
    pub c_rar_stale: Caller<usize, RarStaleTarget>,
    #[caller]
    pub c_lrq_stale: Caller<usize, LrqStaleTarget>,

    #[caller]
    pub c_lrq_gen_alloc: Caller<LrqGenAllocReq, LrqGenAllocResp>,
    #[caller]
    pub c_lrq_enq: Caller<LrqEnqueueReq, ()>,
    #[caller]
    pub c_lrq_status: Caller<LrqStatusTick<NT>, ()>,
    #[caller]
    pub c_lrq_amo_std: Caller<(usize, u32), ()>,
    #[caller]
    pub c_lrq_squash: Caller<LrqSquashReq, ()>,
    #[caller]
    pub c_lrq_mdp: Caller<MdpWakeupReq, ()>,
    #[caller]
    pub c_lrq_tlb_wake: Caller<LrqTlbWakeReq, ()>,
    #[caller]
    pub c_lrq_cmt: Caller<LrqCommitRetireReq, ()>,
    #[caller]
    pub c_lrq_write_addr: Caller<LrqWriteAddrReq, ()>,
    #[caller]
    pub c_lrq_dc_echo_issued: Caller<LrqEchoBatch<LOAD_PORTS>, ()>,
    #[caller]
    pub c_lrq_dc_echo_landed: Caller<LrqEchoBatch<LOAD_PORTS>, ()>,
    #[caller]
    pub c_lrq_tlb_echo_issued: Caller<LrqEchoBatch<LOAD_PORTS>, ()>,
    #[caller]
    pub c_lrq_tlb_echo_landed: Caller<LrqEchoBatch<DTLB_PORTS>, ()>,
    #[caller]
    pub c_lrq_resident: Caller<(usize, u64), bool>,
    #[caller]
    pub c_lrq_any_resident: Caller<usize, bool>,

    #[caller]
    pub c_psq_resv: Caller<PsqReserveCreditsReq, ()>,
    #[caller]
    pub c_psq_waddr: Caller<PsqWriteAddrReq, PsqWriteAddrResp>,
    #[caller]
    pub c_psq_wdata: Caller<PsqWriteDataReq, bool>,
    #[caller]
    pub c_psq_can_wb: Caller<PsqSetCanWbReq, ()>,
    #[caller]
    pub c_psq_redirect: Caller<PsqRedirectCleanReq, ()>,
    #[caller]
    pub c_psq_cancel_ret: Caller<PsqUopKey, ()>,
    #[caller]
    pub c_psq_dc_resp: Caller<PsqDcacheRespIn, ()>,
    #[caller]
    pub c_psq_tlb_resp: Caller<PsqTlbRespIn, ()>,
    #[caller]
    pub c_psq_settle: Caller<PsqSettlePulsesIn, ()>,
    #[caller]
    pub c_psq_zero_part: Caller<PsqUopKey, ()>,
    #[caller]
    pub c_psq_is_chain_complete: Caller<(usize, u64), bool>,
    #[caller]
    pub c_psq_free_credits: Caller<(), usize>,
    #[caller]
    pub c_psq_outstanding: Caller<usize, usize>,
    #[caller]
    pub c_psq_frontiers: Caller<(usize, u64), PsqFrontiers>,
    #[caller]
    pub c_psq_drain_pa: Caller<(), PsqDrainPaReq>,
    #[caller]
    pub c_psq_alloc_txn: Caller<PsqAllocTlbTxnReq, u32>,
    #[caller]
    pub c_psq_fwd_resp: Caller<usize, PsqForwardResp>,
    #[caller]
    pub c_psq_uop_info: Caller<(usize, u64), PsqUopEntryInfo>,
    #[caller]
    pub c_psq_replay_search: Caller<PsqReplaySearchReq, PsqReplaySearchResp>,
    #[caller]
    pub c_psq_eorn: Caller<(), usize>,
    #[caller]
    pub c_psq_ld_wb: Caller<(usize, u64), ()>,
    #[caller]
    pub c_psq_drain_ack: Caller<usize, ()>,
    #[caller]
    pub c_psq_chain: Caller<(usize, u64), crate::cl::lsq_v2::psq::PsqChainOut>,

    #[caller]
    pub c_mb_alloc: Caller<MbAllocSlotReq, MbAllocSlotResp>,
    #[caller]
    pub c_mb_ctx: Caller<MbExecContextReq, ()>,
    #[caller]
    pub c_mb_beat: Caller<MbCflowBeatItem, ()>,
    #[caller]
    pub c_mb_fault: Caller<MbCflowFaultItem, ()>,
    #[caller]
    pub c_mb_squash: Caller<MbSquashReq, ()>,
    #[caller]
    pub c_mb_fs_free: Caller<MbFaultStateFreeReq, ()>,

    #[caller]
    pub c_vlsq_acc: Caller<VecAcceptUopReq, VecAcceptUopResp>,
    #[caller]
    pub c_vlsq_fl: Caller<VecFreeLoadReq, ()>,
    #[caller]
    pub c_vlsq_sdd: Caller<VecStoreDeliveryDoneReq, ()>,
    #[caller]
    pub c_vlsq_squash: Caller<VecSquashReq, ()>,

    #[caller]
    pub c_lu_tlb_ack: Caller<usize, ()>,

    #[caller]
    pub c_lu_exec: Caller<ScalarExecLoadReq, ()>,
    #[caller]
    pub c_lu_exec_vec: Caller<VecExecLoadReq, ()>,
    #[caller]
    pub c_lu_reissue: Caller<LrqReissueItem, ()>,
    #[caller]
    pub c_lu_tlb_res: Caller<DtlbTranslateResult, ()>,
    #[caller]
    pub c_lu_dc_resp: Caller<LoadPaResp, ()>,
    #[caller]
    pub c_lu_redir: Caller<LoadRedirectFilter<NT>, ()>,
    #[caller]
    pub c_lu_kill: Caller<LrqKillCflowReq<32>, ()>,
    #[caller]
    pub c_lu_s3_out: Caller<usize, LoadLaneS3Out>,
    #[caller]
    pub c_lu_pa_out: Caller<usize, LoadPaReq>,
    #[caller]
    pub c_lu_s0_tlb: Caller<(usize, usize), (bool, DtlbTranslateReq)>,
    #[caller]
    pub c_lu_paired_candidate: Caller<usize, PairedCandidate>,
    #[caller]
    pub c_lu_paired_accepted: Caller<PairedAccepted, ()>,
    #[caller]
    pub c_lu_paired_status: Caller<PairedLoadStatus, ()>,
    #[caller]
    pub c_lu_paired_resp: Caller<PairedLoadResp, ()>,
    #[caller]
    pub c_lu_direct_outcome: Caller<PairedDirectOutcome, ()>,
    #[caller]
    pub c_lu_fwd_query: Caller<usize, PsqFwdQueryItem>,
    #[caller]
    pub c_lu_fwd_issued: Caller<usize, ()>,
    #[caller]
    pub c_lu_fwd_resp: Caller<(usize, PsqForwardResp), ()>,
    #[caller]
    pub c_psq_fwd_query: Caller<PsqForwardQueryReq, ()>,
    #[caller]
    pub c_lu_non_spec: Caller<(usize, u32), ()>,
    #[caller]
    pub c_lu_gate_tick: Caller<LoadGateTick<NT>, ()>,
    #[caller]
    pub c_lu_amo_std: Caller<(usize, u32), ()>,
    #[caller]
    pub c_lu_pa_accepted: Caller<usize, ()>,
    #[caller]
    pub c_lu_excl_clear: Caller<usize, ()>,
    #[caller]
    pub c_lu_s2_rar: Caller<usize, RarQueryItem>,
    #[caller]
    pub c_lu_s2_raw: Caller<usize, RawRegItem>,
    #[caller]
    pub c_lu_rar_resp: Caller<(usize, RarResp), ()>,
    #[caller]
    pub c_lu_raw_resp: Caller<(usize, RawResp), ()>,

    #[caller]
    pub c_su_sta: Caller<ScalarExecStoreAddrReq, ()>,
    #[caller]
    pub c_su_sta_vec: Caller<VecExecStoreReq, ()>,
    #[caller]
    pub c_su_std: Caller<ExecStoreDataReq, ()>,
    #[caller]
    pub c_su_set_rsv: Caller<SetReservationReq, ()>,
    #[caller]
    pub c_su_snoop: Caller<u64, ()>,
    #[caller]
    pub c_su_amo: Caller<AmoOldValueReq, ()>,
    #[caller]
    pub c_su_squash: Caller<StoreSquashReq, ()>,
    #[caller]
    pub c_su_sta_s1: Caller<usize, StaPassLatch>,
    #[caller]
    pub c_su_zero_part: Caller<(), ZeroPartEvent>,
    #[caller]
    pub c_su_vstd: Caller<
        (usize, u32, u8, u64),
        (bool, [u8; VLENB], u16, u16, bool, u64),
    >,
    #[caller]
    pub c_su_fault_latch: Caller<(usize, u64), (bool, u16, FaultInfo)>,
    #[caller]
    pub c_su_vstd_delivered: Caller<VstdDeliveredReq, ()>,
    #[caller]
    pub c_su_s0_tlb: Caller<(usize, usize), (bool, DtlbTranslateReq)>,
    #[caller]
    pub c_su_tlb_sent: Caller<(usize, u32), ()>,
    #[caller]
    pub c_su_tlb_res: Caller<DtlbTranslateResult, ()>,
    #[caller]
    pub c_su_eval_sc: Caller<ScPollReq, ScPollResp>,
    #[caller]
    pub c_su_clear_rsv: Caller<usize, ()>,
    #[caller]
    pub c_su_amo_res: Caller<(), AmoResOut>,

    // ---- External outbound callers (Block §3.1) ----
    #[caller]
    pub ext_scalar_resp: Caller<ParentScalarRespOut, ()>,
    #[caller]
    pub ext_vec_resp: Caller<MbCreateVecLoadOut, ()>,
    #[caller]
    pub ext_vrf_write: Caller<MbVrfWriteBatch, ()>,
    #[caller]
    pub ext_violation: Caller<ParentViolationSignal, ()>,
    #[caller]
    pub ext_dcache_load_pa: Caller<LoadPaReq, ()>,
    #[caller]
    pub ext_dcache_store_pa: Caller<PsqDrainPaReq, ()>,
    #[caller]
    pub ext_async_fault: Caller<PsqAsyncFaultOut, ()>,
    /// Paired prologue to L1D (spec 1.1), jointly issued with
    /// `ext_direct_dtlb_req`; the subsystem default sink is
    /// never ready, the composed CPU binds L1D and the direct
    /// DTLB lane in its place.
    #[caller]
    pub ext_paired_prologue: Caller<PairedLoadPrologue, ()>,
    /// Paired PA continuation to L1D (spec 1.4) at C1.
    #[caller]
    pub ext_paired_continuation: Caller<PairedLoadContinuation, ()>,
    /// Direct DTLB fast-lane request (ADR-0005 Q2).
    #[caller]
    pub ext_direct_dtlb_req: Caller<DirectDtlbReq, ()>,
    /// Wakeup correction signals (LoadUnit section 3.8);
    /// bound to the neighbour sink until the composed bridge
    /// routes them to IQ `fu_early_complete`/`fu_nack`.
    #[caller]
    pub ext_wakeup: Caller<ParentWakeupOut, ()>,
    /// Direct data TLB lane requests to the MMU (MMU spec 3.1).
    #[caller]
    pub ext_dtlb_req: Caller<DtlbTranslateReq, ()>,
    #[caller]
    pub ext_kill_rc: Caller<(usize, usize), ()>,
    #[caller]
    pub ext_store_replay: Caller<(usize, u64, bool), ()>,
    /// Backward-control contribution, filled every cycle
    /// (Parent §3.4).
    #[caller]
    pub ext_bc_contribution: Caller<ParentBcContribution<NT>, ()>,
    /// L1D Sbuffer-empty status (L1DCache §1.17);
    /// testbench tie is 1 when no Sbuffer is composed
    /// (TestbenchInjection §3.2).
    #[caller]
    pub ext_sbuf_empty: Caller<(), bool>,
    /// NC SC dest-release push (Parent W48): (tid,
    /// dest_phys_reg) to Commit deferred-free FIFO.
    #[caller]
    pub ext_dest_release_push: Caller<(usize, usize), ()>,

    pub lq_id_w: u32,
    pub vsq_id_w: u32,
    pub rob_id_w: u32,
    pub req_tag_idx_w: usize,
}

impl<
        const VLQ_SZ: usize,
        const VSQ_SZ: usize,
        const PSQ_SZ: usize,
        const ORB_SZ: usize,
        const NT: usize,
    > LsqV2ParentCL<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>
{
    pub fn construct(lq_id_w: u32, vsq_id_w: u32, rob_id_w: u32, req_tag_idx_w: usize) -> Self {
        let mut s = Self::cl_new(lq_id_w, vsq_id_w, rob_id_w, req_tag_idx_w);
        let vlq_pt = VLQ_SZ / NT;
        let vsq_pt = VSQ_SZ / NT;
        let mut t = 0;
        while t < NT {
            s.state_free_lq[t] = vlq_pt;
            s.state_free_sq[t] = vsq_pt;
            t += 1;
        }
        s.state_fs_free_count = VLQ_SZ;
        s.boot = false;
        s
    }
}

#[cl_impl]
impl<
        const VLQ_SZ: usize,
        const VSQ_SZ: usize,
        const PSQ_SZ: usize,
        const ORB_SZ: usize,
        const NT: usize,
    > LsqV2ParentCL<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>
{
    /// Admission for one dedicated-lane presentation this
    /// cycle. `reserve` keeps a tracker slot for a pending
    /// retry-lane request (entry-driven priority). An exact
    /// re-presentation of a tracked incarnation (same key,
    /// tag, vaddr, cmd) reuses its entry; a recycled
    /// `(is_sq, tlb_hint)` key from a new incarnation takes a
    /// fresh entry, so the older result can never free the
    /// newer request (P7 incarnation check).
    fn dtlb_admit_ok(
        &self,
        delta: &ParentDtlbDelta,
        req: DtlbTranslateReq,
        reserve: usize,
    ) -> bool {
        if delta.sent_len >= DTLB_PORTS {
            return false;
        }
        let mut i = 0;
        while i < DTLB_TRACKER_DEPTH {
            let e = self.dtlb_tracker[i];
            if e.valid
                && e.is_sq == req.is_sq
                && e.tlb_hint == req.tlb_hint
                && e.tid == req.tid
                && e.tag == req.tag
                && e.vaddr == req.vaddr
                && e.cmd == req.cmd
                && e.force_virt == req.force_virt
            {
                return true;
            }
            i += 1;
        }
        let mut new_keys = 0usize;
        let mut j = 0;
        while j < delta.sent_len {
            let e = delta.sent[j];
            if e.is_sq == req.is_sq
                && e.tlb_hint == req.tlb_hint
                && e.tid == req.tid
                && e.tag == req.tag
                && e.vaddr == req.vaddr
                && e.cmd == req.cmd
                && e.force_virt == req.force_virt
            {
                return true;
            }
            let mut seen = false;
            let mut k = 0;
            while k < DTLB_TRACKER_DEPTH {
                let te = self.dtlb_tracker[k];
                if te.valid
                    && te.is_sq == e.is_sq
                    && te.tlb_hint == e.tlb_hint
                    && te.tid == e.tid
                    && te.tag == e.tag
                    && te.vaddr == e.vaddr
                    && te.cmd == e.cmd
                    && te.force_virt == e.force_virt
                {
                    seen = true;
                }
                k += 1;
            }
            let mut m = 0;
            while m < j {
                let pe = delta.sent[m];
                if pe.is_sq == e.is_sq
                    && pe.tlb_hint == e.tlb_hint
                    && pe.tid == e.tid
                    && pe.tag == e.tag
                    && pe.vaddr == e.vaddr
                    && pe.cmd == e.cmd
                    && pe.force_virt == e.force_virt
                {
                    seen = true;
                }
                m += 1;
            }
            if !seen {
                new_keys += 1;
            }
            j += 1;
        }
        self.dtlb_tracker_count + new_keys + reserve < DTLB_TRACKER_DEPTH
    }

    /// Indexed NSQ walk (DEV2-S4 CAM removal): holders are
    /// slot-indexed by position; walks visit the live
    /// window positions in order, never the whole array
    /// associatively.
    fn nsq_window_start(&self, tid: usize) -> u64 {
        let pt = (VSQ_SZ / NT) as u64;
        if self.state_vsq_enq_ptr[tid] > pt {
            self.state_vsq_enq_ptr[tid] - pt
        } else {
            0
        }
    }

    fn has_parked_nsq_head(&self, tid: usize) -> bool {
        let pt = VSQ_SZ / NT;
        let mut pos = self.nsq_window_start(tid);
        while pos < self.state_vsq_enq_ptr[tid] {
            let n = self.state_nsq[tid * pt + ((pos as usize) % pt)];
            if n.valid && n.parked && n.tid == tid && n.vsq_pos == pos {
                return true;
            }
            pos += 1;
        }
        false
    }

    fn has_global_credit_blocked_head(&self, avail: usize) -> bool {
        let mut t = 0;
        while t < NT {
            let mut oldest_pos = u64::MAX;
            let mut oldest_need = 0usize;
            let mut found = false;
            let pt = VSQ_SZ / NT;
            let mut pos = self.nsq_window_start(t);
            while pos < self.state_vsq_enq_ptr[t] {
                let n = self.state_nsq[t * pt + ((pos as usize) % pt)];
                if n.valid && n.parked && n.tid == t && n.vsq_pos == pos && pos < oldest_pos {
                    oldest_pos = pos;
                    oldest_need = n.ns_ls_elem as usize;
                    found = true;
                }
                pos += 1;
            }
            if found && avail < oldest_need {
                return true;
            }
            t += 1;
        }
        false
    }

    /// Floor-reserve check (Parent §3.1 #2): post-take `avail` must cover every other
    /// thread's unmet `MaxFlowNum` floor. Outstanding is the
    /// PSQ-owned per-thread counter, read combinationally.
    fn floor_reserve_ok(&self, tid: usize, avail_after: usize, outstanding: [usize; NT]) -> bool {
        let mut other_unmet = 0usize;
        let mut t = 0;
        while t < NT {
            if t != tid && outstanding[t] < MAX_FLOW_NUM {
                other_unmet += MAX_FLOW_NUM - outstanding[t];
            }
            t += 1;
        }
        avail_after >= other_unmet
    }

    /// Echo obligation for one cancelled load (DEV2-S4):
    /// LRQ residency, a paired transaction with echo/TLB
    /// owed or fate outstanding, or a DTLB tracker entry
    /// for the load (fresh hint is the load age key; a
    /// reissue hint carries the LRQ bit and is taken
    /// conservatively for the tid).
    fn echo_obligation(
        &self,
        acct: &PairedAccounting,
        tid: usize,
        lq_pos: u64,
        lrq_resident: bool,
    ) -> bool {
        if lrq_resident {
            return true;
        }
        let mut i = 0usize;
        while i < 16 {
            let t = acct.txns[i];
            if t.valid
                && t.tid == tid
                && t.lq_pos == lq_pos
                && ((t.echo_owed && !t.echo_landed)
                    || (t.tlb_owed && !t.tlb_landed)
                    || !t.fate_done)
            {
                return true;
            }
            i += 1;
        }
        let hint = types::pure::age_key(lq_pos, self.lq_id_w);
        let mut j = 0usize;
        while j < DTLB_TRACKER_DEPTH {
            let e = self.dtlb_tracker[j];
            if e.valid && !e.is_sq && e.tid == tid && (e.tlb_hint == hint || e.tlb_hint & (1 << 12) != 0) {
                return true;
            }
            j += 1;
        }
        false
    }

    /// Store credit take for one insert request (Parent §3.1 #1/#2).
    #[callee]
    pub fn insert_load(&mut self, req: ParentInsertLoadReq) -> ParentInsertLoadResp {
        assert!(req.tid < NT, "LSQv2Parent::insert_load tid out of range");
        let pending_cnt = self.pending_ins_load.len();
        let mut pending_vec_cnt = 0usize;
        let mut pending_sib0_cnt = 0usize;
        for pl in self.pending_ins_load.iter() {
            if pl.vec_uop.isvec {
                pending_vec_cnt = pending_vec_cnt.wrapping_add(1);
                if pl.vec_uop.uop_idx == 0 {
                    pending_sib0_cnt = pending_sib0_cnt.wrapping_add(1);
                }
            }
        }
        let need_mb = req.vec_uop.isvec;
        // Sibling 0 allocates the fault record: a full table
        // NACKs the whole dispatch (MergeBuffer §1.1), gated
        // on the exact Parent-owned free count so `alloc_slot`
        // cannot return ok:false for an accepted dispatch.
        // MergeBuffer-slot and VLQ room are not gated here:
        // dispatch reads `mb_free_count` combinationally, and
        // a callee body makes no interface calls, so any
        // Parent-side gate could only read a sampled shadow
        // and false-reject in the freeing cycle (C-M1). The
        // routing-pass `alloc_slot` is authoritative; an
        // over-capacity insert past the dispatch broadcast is
        // a hard raise there (Parent §3.1 #3).
        let need_fs = need_mb && req.vec_uop.uop_idx == 0;
        // VLQ insert room (Parent §3.1 #2): the Parent-owned
        // free shadow less this cycle's pending inserts of
        // the same tid; a full VLQ NACKs, never overwrites.
        let mut pending_tid_cnt = 0usize;
        for pl in self.pending_ins_load.iter() {
            if pl.tid == req.tid {
                pending_tid_cnt = pending_tid_cnt.wrapping_add(1);
            }
        }
        if self.state_recovery[req.tid]
            || pending_cnt >= LOAD_INSERT_PORTS
            || self.state_free_lq[req.tid] <= pending_tid_cnt
            || (need_fs && self.state_fs_free_count <= pending_sib0_cnt)
        {
            return ParentInsertLoadResp {
                accepted: false,
                lq_idx: 0,
                lq_pos: 0,
            };
        }
        let pos = self.state_vlq_enq_ptr[req.tid] + (pending_tid_cnt as u64);
        let lq_idx = types::pure::age_key(pos, self.lq_id_w);
        self.pending_ins_load.push(req);
        ParentInsertLoadResp {
            accepted: true,
            lq_idx,
            lq_pos: pos,
        }
    }

    #[callee]
    pub fn insert_store(&mut self, mut req: ParentInsertStoreReq) -> ParentInsertStoreResp {
        assert!(req.tid < NT, "LSQv2Parent::insert_store tid out of range");
        let pending_cnt = self.pending_ins_store.len();
        // No VSQ/credit gate here (C-M1): dispatch reads the
        // combinational counts, and credit admission is the
        // routing pass conjunction on the live PSQ
        // `free_credits` (Parent §0/§3.1 #2). A callee-side
        // gate or parked response could only read a sampled
        // shadow and disagree with admission.
        // VSQ insert room (Parent §3.1 #2; NSQ holder room
        // is the same bound, holder indexed pos % pt): a
        // full VSQ NACKs, never overwrites a live holder.
        let mut pending_tid_cnt = 0usize;
        for ps in self.pending_ins_store.iter() {
            if ps.tid == req.tid {
                pending_tid_cnt = pending_tid_cnt.wrapping_add(1);
            }
        }
        if self.state_recovery[req.tid]
            || pending_cnt >= STORE_INSERT_PORTS
            || self.state_free_sq[req.tid] <= pending_tid_cnt
        {
            return ParentInsertStoreResp {
                accepted: false,
                vsq_id: 0,
                vsq_pos: 0,
            };
        }
        let pos = self.state_vsq_enq_ptr[req.tid] + (pending_tid_cnt as u64);
        let vsq_id = types::pure::age_key(pos, self.vsq_id_w);
        // Dispatch latch (VSQ section 3.6 rule 7): load
        // allocation frontier including same-cycle load
        // inserts already presented this cycle.
        let mut pending_ld_cnt = 0u64;
        for pl in self.pending_ins_load.iter() {
            if pl.tid == req.tid {
                pending_ld_cnt += 1;
            }
        }
        req.lq_snap_pos = self.state_vlq_enq_ptr[req.tid] + pending_ld_cnt;
        self.pending_ins_store.push(req);
        ParentInsertStoreResp {
            accepted: true,
            vsq_id,
            vsq_pos: pos,
        }
    }

    #[callee(rdy = self.pending_exec_load.len() < LOAD_PORTS)]
    pub fn execute_load(&mut self, req: ScalarExecLoadReq) {
        self.pending_exec_load.push(req);
    }

    #[callee(rdy = !self.pending_exec_vec_load.valid() && !self.state_vec_ld_skid.valid)]
    pub fn execute_vec_load(&mut self, req: VecExecLoadReq) {
        self.pending_exec_vec_load.set(req);
    }

    #[callee(rdy = self.pending_exec_sta.len() < 2)]
    pub fn execute_store_addr(&mut self, req: ScalarExecStoreAddrReq) {
        self.pending_exec_sta.push(req);
    }

    #[callee(rdy = !self.pending_exec_vec_sta.valid() && !self.state_vec_st_skid.valid)]
    pub fn execute_vec_store(&mut self, req: VecExecStoreReq) {
        self.pending_exec_vec_sta.set(req);
    }

    #[callee(rdy = self.pending_exec_std.len() < 3)]
    pub fn execute_store_data(&mut self, req: ExecStoreDataReq) {
        self.pending_exec_std.push(req);
    }

    #[callee]
    pub fn commit_loads(&mut self, req: ParentCommitLoadsReq) {
        self.pending_cmt_loads.push(req);
    }

    #[callee]
    pub fn commit_stores(&mut self, req: ParentCommitStoresReq) {
        self.pending_cmt_stores.push(req);
    }

    #[callee]
    pub fn non_spec_inst_ready(&mut self, pair: (usize, u32)) {
        self.pending_non_spec.push(pair);
    }

    #[callee]
    pub fn ic_squash(&mut self, req: ParentSquashReq) {
        assert!(req.tid < NT, "LSQv2Parent::ic_squash tid out of range");
        self.pending_squash.set(req);
    }

    #[callee]
    pub fn violation_ack(&mut self, tid: usize) {
        assert!(tid < NT, "LSQv2Parent::violation_ack tid out of range");
        self.pending_viol_ack.push(tid);
    }

    #[callee(rdy = !self.pending_tlbi.valid())]
    pub fn tlbi_inv(&mut self, tid: usize) {
        assert!(tid < NT, "LSQv2Parent::tlbi_inv tid out of range");
        self.pending_tlbi.set(tid);
    }

    /// E1 snoop/release input with same-cycle combinational `snoop_resp = true` (Block §3.1, §3.2).
    #[callee]
    pub fn snoop_inv(&mut self, addr: u64) -> bool {
        self.pending_snoop.set(addr);
        true
    }

    #[callee]
    pub fn dcache_load_resp(&mut self, resp: LoadPaResp) {
        self.pending_dc_load_resp.push(resp);
    }

    #[callee]
    pub fn dcache_store_resp(&mut self, resp: PsqDcacheRespIn) {
        self.pending_dc_store_resp.push(resp);
    }

    /// Paired status slot (spec 1.3): fixed C3 slot, consumed
    /// unconditionally — always ready, never back-pressured.
    #[callee(rdy = true)]
    pub fn paired_status(&mut self, st: PairedLoadStatus) {
        self.pending_paired_status.push(st);
    }

    /// Paired data echo (spec 1.6): one per cacheable demand.
    #[callee]
    pub fn paired_resp(&mut self, resp: PairedLoadResp) {
        self.pending_paired_resp.push(resp);
    }

    /// PL2 return hint (PL2 spec 1.1/4.2): optional pulse,
    /// always ready and never back-pressured; a dropped or
    /// suppressed hint has no architectural effect.
    #[callee(rdy = true)]
    pub fn pl2_return_hint(&mut self, hint: Pl2ReturnHint) {
        self.pending_pl2_hint.push(hint);
    }

    /// Direct DTLB result: fast outcome at C1, or the late walk
    /// result after a fast miss.
    #[callee]
    pub fn direct_dtlb_resp(&mut self, resp: DirectDtlbResp) {
        self.pending_direct_resp.push(resp);
    }

    // ---- Combinational status reads (Block §3.1, Parent §3.4) ----

    #[callee]
    pub fn read_published(&self, tid: usize) -> PublishedFrontiers {
        assert!(tid < NT, "LSQv2Parent::read_published tid out of range");
        self.published[tid]
    }

    #[callee]
    pub fn read_violation(&self, tid: usize) -> ParentViolationSignal {
        assert!(tid < NT, "LSQv2Parent::read_violation tid out of range");
        if self.state_violation_hold[tid].active {
            self.state_violation_hold[tid].payload
        } else {
            PARENT_VIOLATION_EMPTY
        }
    }

    #[callee]
    pub fn tlbi_sync_comp(&self, tid: usize) -> bool {
        assert!(tid < NT, "LSQv2Parent::tlbi_sync_comp tid out of range");
        self.tlbi_sync_comp_out[tid]
    }

    // ---- Internal child feedback callees ----

    #[callee]
    pub fn fb_recv_vsq_can_wb(&mut self, r: VsqSetCanWbReq) {
        self.fb_vsq_can_wb.push(r);
    }
    #[callee]
    pub fn fb_recv_vsq_redirect(&mut self, r: VsqRedirectCleanReq) {
        self.fb_vsq_redirect.push(r);
    }
    #[callee]
    pub fn fb_recv_vsq_free(&mut self, r: VsqFreeNotifyReq) {
        self.fb_vsq_free.push(r);
    }
    #[callee]
    pub fn fb_recv_vsq_consumed(&mut self, r: VsqConsumedHeadsReq) {
        self.fb_vsq_consumed.push(r);
    }
    #[callee]
    pub fn fb_recv_raw_p3(&mut self, r: RawP3Output<NT>) {
        self.fb_raw_p3.push(r);
    }
    #[callee]
    pub fn fb_recv_lrq_reissue(&mut self, r: LrqReissueOut) {
        self.fb_lrq_reissue.push(r);
    }
    #[callee]
    pub fn fb_recv_lrq_kill(&mut self, r: LrqKillCflowReq<32>) {
        self.fb_lrq_kill.push(r);
    }
    #[callee]
    pub fn fb_recv_lrq_breaker(&mut self, r: LrqBreakerOut) {
        self.fb_lrq_breaker.push(r);
    }
    #[callee]
    pub fn fb_recv_lrq_fe(&mut self, r: LrqFreeEdgeOut) {
        self.fb_lrq_fe.push(r);
    }
    #[callee]
    pub fn fb_recv_psq_drain(&mut self, r: PsqDrainPaReq) {
        self.fb_psq_drain.push(r);
    }
    #[callee]
    pub fn fb_recv_psq_uop_drained(&mut self, r: PsqUopDrainedOut<NT>) {
        self.fb_psq_uop_drained.push(r);
    }
    /// Store reissue admission: ready only while the retry
    /// lane skid is empty, so PSQ holds its staged request
    /// under backpressure and no accepted re-issue drops.
    #[callee(rdy = !self.dtlb_retry_hold_valid && self.fb_psq_reissue_tlb.len() < 1)]
    pub fn fb_recv_psq_reissue_tlb(&mut self, r: PsqReissueTlbOut) {
        self.fb_psq_reissue_tlb.push(r);
    }
    #[callee]
    pub fn fb_recv_psq_def_raw(&mut self, r: PsqDeferredRawOut) {
        self.fb_psq_def_raw.push(r);
    }
    #[callee]
    pub fn fb_recv_psq_afault(&mut self, r: PsqAsyncFaultOut) {
        self.fb_psq_afault.push(r);
    }
    #[callee]
    pub fn fb_recv_psq_ncsc(&mut self, r: PsqNcScVerdictOut) {
        self.fb_psq_ncsc.push(r);
    }
    #[callee]
    pub fn fb_recv_psq_resp_pending(&mut self, r: PsqRespPendingOut) {
        self.fb_psq_resp_pending.push(r);
    }
    /// W47 dest-release mark from Commit (overwriter of an
    /// NC SC held dest); forwarded to VSQ in the router.
    #[callee]
    pub fn mark_dest_release_pending(&mut self, req: VsqEntryRef) {
        self.pending_dest_rel_mark.push(req);
    }
    /// Published NC SC held-dest list (Parent §3.4).
    #[callee]
    pub fn nc_sc_held_dests(&self, tid: usize) -> VsqHeldDests {
        if tid < NT {
            self.state_held_dests[tid]
        } else {
            VSQ_HELD_DESTS_EMPTY
        }
    }
    #[callee]
    pub fn fb_recv_mb_vrf(&mut self, r: MbVrfWriteBatch) {
        self.fb_mb_vrf.push(r);
    }
    #[callee]
    pub fn fb_recv_mb_create(&mut self, r: MbCreateVecLoadOut) {
        self.fb_mb_create.push(r);
    }
    #[callee]
    pub fn fb_recv_mb_dst_init(&mut self, r: MbDstInitBatch) {
        self.fb_mb_dst_init.push(r);
    }
    #[callee]
    pub fn fb_recv_mb_drop(&mut self, r: MbDropNameBatch) {
        self.fb_mb_drop.push(r);
    }
    #[callee]
    pub fn fb_recv_ss_wakeup(&mut self, r: MdpWakeupReq) {
        self.fb_ss_wakeup.push(r);
    }
    /// Direct data TLB result from the MMU (MMU spec section 3.2).
    /// Ready while the result batch has room; the MMU holds the
    /// response under backpressure and no result drops.
    #[callee(rdy = self.fb_dtlb_res.len() < 8)]
    pub fn dtlb_result(&mut self, r: DtlbTranslateResult) {
        self.fb_dtlb_res.push(r);
    }

    // ---- Paired accounting helpers (ADR-0005 neighbour slice) ----

    fn acct_find_txn(&self, acct: &PairedAccounting, tid: usize, cflow_hint: usize) -> usize {
        let mut i = 0usize;
        while i < 16 {
            if acct.txns[i].valid
                && acct.txns[i].tid == tid
                && acct.txns[i].cflow_hint == cflow_hint
            {
                return i;
            }
            i += 1;
        }
        16
    }

    fn acct_push_echo(&self, q: &mut [LrqEchoItem; 16], len: &mut usize, it: LrqEchoItem) {
        if *len < 16 {
            q[*len] = it;
            *len += 1;
        }
    }

    fn acct_push_enqueue(&self, acct: &mut PairedAccounting, it: StagedEnqueue) {
        if acct.enqueue_len < 16 {
            acct.enqueue_q[acct.enqueue_len] = it;
            acct.enqueue_len += 1;
        }
    }

    fn acct_dc_issued(&self, acct: &mut PairedAccounting, tid: usize, lrq_idx: usize) {
        let it = LrqEchoItem { tid, lrq_idx };
        self.acct_push_echo(&mut acct.dc_iss_q, &mut acct.dc_iss_len, it);
        self.acct_push_echo(&mut acct.dc_outstanding, &mut acct.dc_outstanding_len, it);
    }

    fn acct_dc_landed(&self, acct: &mut PairedAccounting, tid: usize, lrq_idx: usize) {
        self.acct_push_echo(
            &mut acct.dc_land_q,
            &mut acct.dc_land_len,
            LrqEchoItem { tid, lrq_idx },
        );
        let mut i = 0usize;
        while i < acct.dc_outstanding_len {
            if acct.dc_outstanding[i].lrq_idx == lrq_idx {
                let mut j = i;
                while j + 1 < acct.dc_outstanding_len {
                    acct.dc_outstanding[j] = acct.dc_outstanding[j + 1];
                    j += 1;
                }
                acct.dc_outstanding_len -= 1;
                break;
            }
            i += 1;
        }
    }

    fn acct_push_waddr(
        &self,
        acct: &mut PairedAccounting,
        tid: usize,
        lrq_idx: usize,
        paddr: u64,
        memory_type: u8,
    ) {
        if acct.waddr_len < 8 {
            acct.waddr_q[acct.waddr_len] = LrqWriteAddrItem {
                valid: true,
                tid,
                lrq_idx,
                line_paddr: paddr & !0x3F,
                memory_type,
                is_sequenced: false,
            };
            acct.waddr_len += 1;
        }
    }

    fn acct_push_wake(
        &self,
        acct: &mut PairedAccounting,
        cflow_hint: usize,
        walk_fault: FaultInfo,
    ) {
        if acct.wake_len < 8 {
            acct.wake_q[acct.wake_len] = LrqTlbWakeItem {
                valid: true,
                tlb_hint: cflow_hint as u32,
                walk_fault,
            };
            acct.wake_len += 1;
        }
    }

    /// True iff no direct data TLB request for `tid` is
    /// outstanding in the parent tracker.
    #[callee]
    pub fn tlb_walk_done(&self, tid: usize) -> bool {
        assert!(tid < NT, "LsqV2Parent::tlb_walk_done tid out of range");
        let mut i = 0;
        while i < DTLB_TRACKER_DEPTH {
            if self.dtlb_tracker[i].valid && self.dtlb_tracker[i].tid == tid {
                return false;
            }
            i += 1;
        }
        true
    }

    // ---- ONCE: fire staged external outputs & forward child-to-child routes ----

    /// Fence order-cut snapshot (PL2 spec 6.3), called by
    /// the core bridge in its once when the fence placeholder
    /// is processed: returns the last allocated position for
    /// `tid` (every predecessor stamp through the previous
    /// cycle, paired included) and marks the cut live so
    /// paired successors are refused from this cycle until
    /// the bridge forwards the `order_done` release.
    #[callee(vis = bypass)]
    pub fn order_cut(&mut self, tid: usize) -> u64 {
        assert!(tid < NT, "LsqV2Parent order_cut tid out of range");
        if self.order_live[tid] {
            return self.order_live_id[tid] as u64;
        }
        let cut = self.order_next[tid].wrapping_sub(1);
        self.pending_order_live_set.push((tid, cut));
        cut
    }

    /// Fence order-cut release forwarded by the bridge after
    /// PL2 `order_done` for `(tid, id)`.
    #[callee(vis = bypass)]
    pub fn order_release(&mut self, rel: (usize, usize)) {
        self.pending_order_release.push(rel);
    }

    #[once]
    pub fn up_route(&mut self) {
        // excl_in_flight LoadUnit clear forwards owed from
        // SC Comp / orphan / squash (Parent W41).
        {
            let mut et = 0usize;
            while et < NT {
                if self.excl_lu_clear_owed[et]
                    && self.c_lu_excl_clear.try_call(et).is_some()
                {
                    self.next_excl_lu_sent.push(et);
                }
                et = et.wrapping_add(1);
            }
        }
        // W36/W37 resp_pending producer events PSQ -> VSQ.
        for rp in self.fb_psq_resp_pending.iter() {
            if rp.valid {
                let req = VsqEntryRef {
                    tid: rp.tid,
                    pos: rp.vsq_pos,
                };
                if rp.set {
                    assert!(self.c_vsq_resp_set.try_call(req).is_some(), "DEV2-S3 exactly-once: c_vsq_resp_set refused a payload (callee capacity below producer rate)");
                } else {
                    assert!(self.c_vsq_resp_clr.try_call(req).is_some(), "DEV2-S3 exactly-once: c_vsq_resp_clr refused a payload (callee capacity below producer rate)");
                }
            }
        }
        // W47 dest-release marks Commit -> VSQ.
        for dr in self.pending_dest_rel_mark.iter() {
            assert!(self.c_vsq_dest_rel.try_call(*dr).is_some(), "DEV2-S3 exactly-once: c_vsq_dest_rel refused a payload (callee capacity below producer rate)");
        }
        // Order allocator working copy; committed via Next
        // at the end of this route pass. The effective live
        // set folds this cycle's bridge cut/release edges.
        let mut ord_next = self.order_next;
        let mut ord_live = self.order_live;
        let mut ord_live_id = self.order_live_id;
        for (tid, id) in self.pending_order_release.iter() {
            if *tid < NT && ord_live[*tid] && ord_live_id[*tid] == *id {
                ord_live[*tid] = false;
            }
        }
        for (tid, cut) in self.pending_order_live_set.iter() {
            if *tid < NT {
                ord_live[*tid] = true;
                ord_live_id[*tid] = *cut as usize;
            }
        }
        // Paired accounting working copy; committed via Next at
        // the end of this route pass.
        let mut acct = self.paired_acct;
        // Staged LRQ fates / tlb-echo-issued recorded in earlier
        // cycles drain now; events recorded this cycle wait, so
        // a generation_alloc and its fate enqueue never land in
        // the same LRQ commit, and tlb_echo_issued lands after
        // the LRQ entry exists.
        let mut enqueue_send = [STAGED_ENQUEUE_EMPTY; LOAD_PORTS];
        let mut enqueue_send_len = 0usize;
        while enqueue_send_len < LOAD_PORTS && acct.enqueue_len > 0 {
            enqueue_send[enqueue_send_len] = acct.enqueue_q[0];
            enqueue_send_len += 1;
            let mut j = 0usize;
            while j + 1 < acct.enqueue_len {
                acct.enqueue_q[j] = acct.enqueue_q[j + 1];
                j += 1;
            }
            acct.enqueue_len -= 1;
        }
        let mut tlb_iss_send = [LRQ_ECHO_ITEM_EMPTY; LOAD_PORTS];
        let mut tlb_iss_send_len = 0usize;
        while tlb_iss_send_len < LOAD_PORTS && acct.tlb_iss_len > 0 {
            tlb_iss_send[tlb_iss_send_len] = acct.tlb_iss_q[0];
            tlb_iss_send_len += 1;
            let mut j = 0usize;
            while j + 1 < acct.tlb_iss_len {
                acct.tlb_iss_q[j] = acct.tlb_iss_q[j + 1];
                j += 1;
            }
            acct.tlb_iss_len -= 1;
        }

        // Direct-DTLB deadline: a fast result is due in the cycle
        // after joint issue (C1 continuation). Later than that
        // the cache slot is cancelled, LoadUnit replays C_TM and
        // the result, when it lands, is the late walk result.
        let mut ti = 0usize;
        while ti < 16 {
            if acct.txns[ti].valid && acct.txns[ti].direct_awaiting_fast {
                acct.txns[ti].age += 1;
                if acct.txns[ti].age > 1 {
                    acct.txns[ti].direct_awaiting_fast = false;
                    acct.txns[ti].walk_awaiting = true;
                    acct.deadline_miss += 1;
                    let txn = acct.txns[ti];
                    assert!(self.c_lu_direct_outcome.try_call(PairedDirectOutcome {
                        lane: txn.lane,
                        tid: txn.tid,
                        cflow_hint: txn.cflow_hint,
                        outcome: DIRECT_DTLB_FAST_MISS,
                        paddr: 0,
                        memory_type: MEM_TYPE_CACHEABLE,
                        fault: FAULT_NONE,
                        demand: false,
                        squashed: false,
                    }).is_some(), "DEV2-S3 exactly-once: c_lu_direct_outcome refused a payload (callee capacity below producer rate)");
                }
            }
            ti += 1;
        }

        // Direct DTLB results: fast broadcast (continuation +
        // LoadUnit outcome from the same result) or late walk
        // (wake + write_addr only, never a continuation).
        for resp in self.pending_direct_resp.iter() {
            let idx = self.acct_find_txn(&acct, resp.tid, resp.cflow_hint);
            if idx >= 16 {
                acct.duplicate_dropped += 1;
                continue;
            }
            if acct.txns[idx].direct_awaiting_fast {
                acct.txns[idx].direct_awaiting_fast = false;
                let txn = acct.txns[idx];
                let hit = resp.outcome == DIRECT_DTLB_HIT;
                // Same-edge squash wins over a translation hit
                // (ADR-0010, L1DCache section 3.3): a squash
                // through the C1 edge clears `pa_valid`, so no
                // demand and no data echo are owed. The C3
                // status and the translation-landed accounting
                // below stay owed exactly once.
                let squashed = self.pending_squash.valid()
                    && self.pending_squash.peek().tid == resp.tid
                    && txn.lq_pos >= self.pending_squash.peek().lq_snap_pos;
                if squashed {
                    acct.squash_cancelled += 1;
                }
                let mut cont_sent = false;
                if self.ext_paired_continuation.rdy() {
                    cont_sent = self
                        .ext_paired_continuation
                        .try_call(PairedLoadContinuation {
                            space: 0,
                            lane: txn.lane,
                            tid: resp.tid,
                            cflow_hint: resp.cflow_hint,
                            pa_valid: hit && !squashed,
                            paddr: resp.paddr,
                            memory_type: resp.memory_type,
                        })
                        .is_some();
                }
                let demand = hit
                    && !squashed
                    && cont_sent
                    && crate::cl::lsq_v2::types::pure::is_cacheable(resp.memory_type);
                acct.txns[idx].demand = demand;
                if demand {
                    acct.txns[idx].echo_owed = true;
                    self.acct_dc_issued(&mut acct, resp.tid, resp.cflow_hint);
                }
                if resp.outcome == DIRECT_DTLB_FAST_MISS {
                    acct.txns[idx].walk_awaiting = true;
                } else {
                    acct.txns[idx].tlb_landed = true;
                    self.acct_push_echo(
                        &mut acct.tlb_land_q,
                        &mut acct.tlb_land_len,
                        LrqEchoItem {
                            tid: resp.tid,
                            lrq_idx: resp.cflow_hint,
                        },
                    );
                    if hit {
                        self.acct_push_waddr(
                            &mut acct,
                            resp.tid,
                            resp.cflow_hint,
                            resp.paddr,
                            resp.memory_type,
                        );
                    }
                }
                assert!(self.c_lu_direct_outcome.try_call(PairedDirectOutcome {
                    lane: txn.lane,
                    tid: resp.tid,
                    cflow_hint: resp.cflow_hint,
                    outcome: resp.outcome,
                    paddr: resp.paddr,
                    memory_type: resp.memory_type,
                    fault: resp.fault,
                    demand,
                    squashed,
                }).is_some(), "DEV2-S3 exactly-once: c_lu_direct_outcome refused a payload (callee capacity below producer rate)");
            } else if acct.txns[idx].walk_awaiting && resp.outcome != DIRECT_DTLB_FAST_MISS {
                acct.txns[idx].walk_awaiting = false;
                acct.txns[idx].tlb_landed = true;
                acct.late_walk += 1;
                self.acct_push_echo(
                    &mut acct.tlb_land_q,
                    &mut acct.tlb_land_len,
                    LrqEchoItem {
                        tid: resp.tid,
                        lrq_idx: resp.cflow_hint,
                    },
                );
                if resp.outcome == DIRECT_DTLB_HIT {
                    self.acct_push_waddr(
                        &mut acct,
                        resp.tid,
                        resp.cflow_hint,
                        resp.paddr,
                        resp.memory_type,
                    );
                }
                let walk_fault = if resp.outcome == DIRECT_DTLB_FAULT {
                    resp.fault
                } else {
                    FAULT_NONE
                };
                self.acct_push_wake(&mut acct, resp.cflow_hint, walk_fault);
            } else {
                acct.duplicate_dropped += 1;
            }
        }

        // Paired status slots: exactly once per key; a status
        // landing after the s3 fate is accounted, not delivered
        // to a later pass reusing the key.
        let mut st_i = 0usize;
        while st_i < self.paired_status_q_len {
            let st = &self.paired_status_q[st_i];
            st_i += 1;
            let idx = self.acct_find_txn(&acct, st.tid, st.cflow_hint);
            if idx >= 16 || acct.txns[idx].status_seen {
                acct.duplicate_dropped += 1;
                continue;
            }
            acct.txns[idx].status_seen = true;
            acct.txns[idx].status_hit = st.hit;
            acct.txns[idx].status_data_on_time = st.data_on_time;
            acct.status_seen += 1;
            // Wakeup correction: a status that does not promise
            // on-time data cancels the blind early pop if it has
            // not fired, and NACKs it if it has (LoadUnit 3.8).
            if !st.data_on_time
                && !acct.txns[idx].wake_cancelled
                && !acct.txns[idx].pl2_hint_fired
            {
                if acct.txns[idx].early_fired && !acct.txns[idx].nack_fired {
                    acct.txns[idx].nack_fired = true;
                    acct.wake_nack += 1;
                    let txn = acct.txns[idx];
                    assert!(self.ext_wakeup.try_call(ParentWakeupOut {
                        valid: true,
                        kind: WAKE_NACK,
                        tid: txn.tid,
                        rob_idx: txn.rob_idx,
                        cluster_id: txn.cluster_id,
                        iq_local_id: txn.iq_local_id,
                    }).is_some(), "DEV2-S3 exactly-once: ext_wakeup refused a payload (callee capacity below producer rate)");
                } else if !acct.txns[idx].early_fired {
                    acct.txns[idx].wake_cancelled = true;
                    acct.wake_cancelled += 1;
                }
            }
            if !acct.txns[idx].fate_done {
                assert!(self.c_lu_paired_status.try_call(*st).is_some(), "DEV2-S3 exactly-once: c_lu_paired_status refused a payload (callee capacity below producer rate)");
            }
        }

        // Paired data echoes: exactly once per demand; an echo
        // landing after a PSQ-forward win (or replay/dropped
        // fate) is accounted and consumed here, with no second
        // LoadUnit completion.
        let mut resp_i = 0usize;
        while resp_i < self.paired_resp_q_len {
            let resp = &self.paired_resp_q[resp_i];
            resp_i += 1;
            let idx = self.acct_find_txn(&acct, resp.tid, resp.cflow_hint);
            if idx >= 16 || !acct.txns[idx].echo_owed || acct.txns[idx].echo_landed {
                acct.duplicate_dropped += 1;
                continue;
            }
            acct.txns[idx].echo_landed = true;
            acct.echo_landed += 1;
            self.acct_dc_landed(&mut acct, resp.tid, resp.cflow_hint);
            if !acct.txns[idx].fate_done {
                assert!(self.c_lu_paired_resp.try_call(*resp).is_some(), "DEV2-S3 exactly-once: c_lu_paired_resp refused a payload (callee capacity below producer rate)");
            }
        }

        // Direct data TLB dedicated lanes (DEV2-S5): no parent
        // queue, no arbitration. Each producer lane presents
        // in its own cycle slot below while the downstream
        // ready level holds; otherwise the producer holds
        // (load/STA in s0, re-issue in PSQ / the retry skid).
        // The retry lane presents first: entry-driven priority
        // over fresh lanes under downstream backpressure.
        let mut dtlb_delta = PARENT_DTLB_DELTA_EMPTY;
        if self.dtlb_retry_hold_valid
            && self.ext_dtlb_req.rdy()
            && self.dtlb_admit_ok(&dtlb_delta, self.dtlb_retry_hold, 0)
        {
            let req = self.dtlb_retry_hold;
            { self.ext_dtlb_req.call(req); dtlb_delta.sent[dtlb_delta.sent_len] = req; dtlb_delta.sent_len += 1; }
            dtlb_delta.retry_hold_valid = false;
            dtlb_delta.retry_hold_dirty = true;
        }
        // Tracker reserve for a retry request that is held or
        // arriving this cycle: fresh lanes never take its slot.
        let retry_reserve = if (self.dtlb_retry_hold_valid && !dtlb_delta.retry_hold_dirty)
            || self.fb_psq_reissue_tlb.len() > 0
        {
            1
        } else {
            0
        };

        // 1. Emit staged external scalar/vector/PA/violation/async-fault outputs.
        let mut l = 0;
        let mut any_sc = false;
        while l < LOAD_PORTS {
            if self.staged_scalar_resp[l].valid {
                assert!(self.ext_scalar_resp.try_call(self.staged_scalar_resp[l]).is_some(), "DEV2-S3 exactly-once: ext_scalar_resp refused a payload (callee capacity below producer rate)");
                any_sc = true;
            }
            l += 1;
        }
        if any_sc {
            self.staged_scalar_resp_next
                .set([PARENT_SCALAR_RESP_EMPTY; LOAD_PORTS]);
        }

        let mut lp = 0;
        let mut any_lp = false;
        while lp < LOAD_PORTS {
            if self.staged_load_pa[lp].valid {
                let mut req = self.staged_load_pa[lp];
                req.lane = lp;
                if req.tid < NT && self.ext_dcache_load_pa.rdy() {
                    req.order = ord_next[req.tid];
                    ord_next[req.tid] = ord_next[req.tid].wrapping_add(1);
                }
                assert!(self.ext_dcache_load_pa.try_call(req).is_some(), "DEV2-S3 exactly-once: ext_dcache_load_pa refused a payload (callee capacity below producer rate)");
                any_lp = true;
            }
            lp += 1;
        }
        if any_lp {
            self.staged_load_pa_next
                .set([LOAD_PA_REQ_EMPTY; LOAD_PORTS]);
        }

        // DEV2-S3: store PA emits oldest-first from the
        // skid queue fed by fb_psq_drain; the poll path is
        // gone, so an unready consumer holds the beat.
        if self.staged_store_pa.len > 0 {
            let mut req = self.staged_store_pa.items[0];
            if req.tid < NT && self.ext_dcache_store_pa.rdy() {
                req.order = ord_next[req.tid];
                ord_next[req.tid] = ord_next[req.tid].wrapping_add(1);
            }
            if self.ext_dcache_store_pa.try_call(req).is_some() {
                // Accept pops the PSQ entry (PSQ section 3.5).
                assert!(self.c_psq_drain_ack.try_call(req.idx).is_some(), "DEV2-S3 exactly-once: c_psq_drain_ack refused a payload (callee capacity below producer rate)");
                let mut rest = PARENT_STORE_PA_QUEUE_EMPTY;
                let mut i = 1usize;
                while i < self.staged_store_pa.len {
                    rest.items[i - 1] = self.staged_store_pa.items[i];
                    i += 1;
                }
                rest.len = self.staged_store_pa.len - 1;
                self.staged_store_pa_next.set(rest);
            }
        }
        if self.staged_vec_resp.len > 0 {
            let vr = self.staged_vec_resp.items[0];
            let mut live_in_lq = false;
            let mut pj = 0usize;
            while pj < VLQ_SZ {
                let rec = self.state_pending_lq[pj];
                if rec.valid && rec.tid == vr.tid && rec.lq_pos == vr.lq_pos {
                    live_in_lq = true;
                    break;
                }
                pj = pj.wrapping_add(1);
            }
            let sq_now = self.pending_squash.valid()
                && self.pending_squash.peek().tid == vr.tid
                && vr.lq_pos >= self.pending_squash.peek().lq_snap_pos;
            if !live_in_lq || sq_now {
                // Note: if live_in_lq && sq_now, the pending_squash loop below emits the single CA-1 ext_kill_rc.
                {
                    let mut rest = PARENT_VEC_RESP_QUEUE_EMPTY;
                    let mut i = 1usize;
                    while i < self.staged_vec_resp.len {
                        rest.items[i - 1] = self.staged_vec_resp.items[i];
                        i += 1;
                    }
                    rest.len = self.staged_vec_resp.len - 1;
                    self.staged_vec_resp_next.set(rest);
                }
            } else if self.ext_vec_resp.try_call(vr).is_some() {
                let mut marks = [VLQ_MARK_ITEM_EMPTY; 4];
                marks[0] = VlqMarkItem {
                    tid: vr.tid,
                    pos: vr.lq_pos,
                    rob_idx: vr.rob_idx,
                    fault_echo_hold: false,
                    debug_paddr: 0,
                };
                assert!(self.c_vlq_mark.try_call(VlqMarkCommittedReq {
                    tid: vr.tid,
                    len: 1,
                    marks,
                }).is_some(), "DEV2-S3 exactly-once: c_vlq_mark refused a payload (callee capacity below producer rate)");
                self.next_completed_lq.push((vr.tid, vr.lq_pos));
                {
                    let mut rest = PARENT_VEC_RESP_QUEUE_EMPTY;
                    let mut i = 1usize;
                    while i < self.staged_vec_resp.len {
                        rest.items[i - 1] = self.staged_vec_resp.items[i];
                        i += 1;
                    }
                    rest.len = self.staged_vec_resp.len - 1;
                    self.staged_vec_resp_next.set(rest);
                }
            }
        }
        if self.staged_vrf_write.len > 0 {
            if self.ext_vrf_write.try_call(self.staged_vrf_write.items[0]).is_some() {
                let mut rest = PARENT_VRF_WRITE_QUEUE_EMPTY;
                let mut i = 1usize;
                while i < self.staged_vrf_write.len {
                    rest.items[i - 1] = self.staged_vrf_write.items[i];
                    i += 1;
                }
                rest.len = self.staged_vrf_write.len - 1;
                self.staged_vrf_write_next.set(rest);
            }
        }
        if self.staged_async_fault.len > 0 {
            if self
                .ext_async_fault
                .try_call(self.staged_async_fault.items[0])
                .is_some()
            {
                let mut rest = PARENT_ASYNC_FAULT_QUEUE_EMPTY;
                let mut i = 1usize;
                while i < self.staged_async_fault.len {
                    rest.items[i - 1] = self.staged_async_fault.items[i];
                    i += 1;
                }
                rest.len = self.staged_async_fault.len - 1;
                self.staged_async_fault_next.set(rest);
            }
        }

        // Emit sticky violation signals per thread. The
        // payload re-presents every cycle until ack, so a
        // not-ready consumer loses nothing (DEV2-S3
        // disposition: sticky re-presentation).
        let mut t = 0;
        while t < NT {
            if self.state_violation_hold[t].active {
                let _ = self
                    .ext_violation
                    .try_call(self.state_violation_hold[t].payload);
            }
            t += 1;
        }

        // PL2 return-hint consumption (PL2 spec 4.2). A hint
        // arms a second early pop for a paired load whose L1
        // status was not on time: it fires at
        // `expected_edge - PL2_HINT_LEAD` on the common cycle
        // counter. The LSQ suppresses the pop when the hint
        // arrives late (lead already spent, or the edge is in
        // the past half-window), when an earlier wakeup is
        // still live (fired and not NACKed), on a duplicate,
        // or when no live paired key matches; a hint never
        // completes the load or releases its identity.
        let now = self.state_cycle;
        let mut hi = 0usize;
        while hi < self.pl2_hint_q_len {
            let hint = self.pl2_hint_q[hi];
            hi += 1;
            acct.hint_seen += 1;
            let idx = self.acct_find_txn(&acct, hint.tid, hint.cflow_hint);
            let lead = hint.expected_edge.wrapping_sub(now);
            if idx >= 16
                || acct.txns[idx].lane != hint.lane
                || acct.txns[idx].lq_idx as usize != hint.idx
                || acct.txns[idx].fate_done
                || acct.txns[idx].echo_landed
                || acct.txns[idx].pl2_hint_armed
                || acct.txns[idx].pl2_hint_fired
                || (acct.txns[idx].early_fired && !acct.txns[idx].nack_fired)
                || lead < PL2_HINT_LEAD
                || lead >= (1u64 << 63)
            {
                acct.hint_suppressed += 1;
                continue;
            }
            acct.txns[idx].pl2_hint_armed = true;
            acct.txns[idx].pl2_hint_edge = hint.expected_edge;
        }
        // Lane-block guard (LoadUnit 3.8 invariant): a paired
        // pass behind an older same-lane pass whose s3 fate
        // has not settled cannot complete at the blind-pop
        // promise (the older pass parks the lane at s3, and
        // the younger pass holds in s2), so no early pop may
        // stand for it: consumers read operands
        // unconditionally at early + ISS_LAT + 1. The pop is
        // cancelled, never NACKed after the fact; the
        // consumer wakes on the real completion instead.
        let mut lane_blocked = [false; 16];
        let mut bi = 0usize;
        while bi < 16 {
            if acct.txns[bi].valid && !acct.txns[bi].fate_done {
                let mut bj = 0usize;
                while bj < 16 {
                    if bj != bi
                        && acct.txns[bj].valid
                        && !acct.txns[bj].fate_done
                        && acct.txns[bj].lane == acct.txns[bi].lane
                        && acct.txns[bj].wake_age > acct.txns[bi].wake_age
                    {
                        lane_blocked[bi] = true;
                    }
                    bj += 1;
                }
            }
            bi += 1;
        }

        // Armed hint pops and slips. The pop re-arms the NACK
        // path (`nack_fired` clears) so a slip after the pop
        // retracts it exactly once; the echo path (bridge
        // queue, L1D overlay, registered Parent intake) gets
        // grace edges past `expected_edge` before a slip is
        // declared, so an on-time return never false-slips. Replay/drop fates settle through the s3
        // path below and close the key, so they never reach
        // the slip check with a live key.
        let mut hwi = 0usize;
        while hwi < 16 {
            let txn = acct.txns[hwi];
            if txn.valid && txn.pl2_hint_armed && !txn.fate_done && !txn.echo_landed {
                let lead = txn.pl2_hint_edge.wrapping_sub(now);
                if lead == PL2_HINT_LEAD && lane_blocked[hwi] {
                    acct.txns[hwi].pl2_hint_armed = false;
                    acct.txns[hwi].wake_cancelled = true;
                    acct.wake_cancelled += 1;
                    acct.hint_suppressed += 1;
                } else if lead == PL2_HINT_LEAD {
                    acct.txns[hwi].pl2_hint_armed = false;
                    acct.txns[hwi].pl2_hint_fired = true;
                    acct.txns[hwi].early_fired = true;
                    acct.txns[hwi].nack_fired = false;
                    acct.wake_early += 1;
                    acct.hint_fired += 1;
                    assert!(self.ext_wakeup.try_call(ParentWakeupOut {
                        valid: true,
                        kind: WAKE_EARLY,
                        tid: txn.tid,
                        rob_idx: txn.rob_idx,
                        cluster_id: txn.cluster_id,
                        iq_local_id: txn.iq_local_id,
                    }).is_some(), "DEV2-S3 exactly-once: ext_wakeup refused a payload (callee capacity below producer rate)");
                }
            } else if txn.valid
                && txn.pl2_hint_fired
                && !txn.nack_fired
                && !txn.fate_done
                && !txn.echo_landed
                && now.wrapping_sub(txn.pl2_hint_edge) >= 4
                && now.wrapping_sub(txn.pl2_hint_edge) < (1u64 << 63)
            {
                acct.txns[hwi].nack_fired = true;
                acct.wake_nack += 1;
                acct.hint_slip += 1;
                assert!(self.ext_wakeup.try_call(ParentWakeupOut {
                    valid: true,
                    kind: WAKE_NACK,
                    tid: txn.tid,
                    rob_idx: txn.rob_idx,
                    cluster_id: txn.cluster_id,
                    iq_local_id: txn.iq_local_id,
                }).is_some(), "DEV2-S3 exactly-once: ext_wakeup refused a payload (callee capacity below producer rate)");
            }
            hwi += 1;
        }

        // Wakeup blind early pop (LoadUnit 3.8): L1 shift
        // register pops at issue + L1_HIT_LAT - ISS_LAT. The
        // paired fast data lands at C4 and ISS_LAT = 2, so the
        // pop is 2 cycles after joint issue, blind to hit; the
        // C3 status correction above cancels or NACKs it.
        let mut wi = 0usize;
        while wi < 16 {
            if acct.txns[wi].valid && !acct.txns[wi].fate_done {
                acct.txns[wi].wake_age += 1;
                if acct.txns[wi].wake_age == 2
                    && lane_blocked[wi]
                    && !acct.txns[wi].early_fired
                    && !acct.txns[wi].wake_cancelled
                {
                    acct.txns[wi].wake_cancelled = true;
                    acct.wake_cancelled += 1;
                }
                if acct.txns[wi].wake_age == 2
                    && !lane_blocked[wi]
                    && !acct.txns[wi].early_fired
                    && !acct.txns[wi].pl2_hint_armed
                    && !acct.txns[wi].pl2_hint_fired
                    && !acct.txns[wi].wake_cancelled
                    && !(acct.txns[wi].status_seen && !acct.txns[wi].status_data_on_time)
                {
                    acct.txns[wi].early_fired = true;
                    acct.wake_early += 1;
                    let txn = acct.txns[wi];
                    assert!(self.ext_wakeup.try_call(ParentWakeupOut {
                        valid: true,
                        kind: WAKE_EARLY,
                        tid: txn.tid,
                        rob_idx: txn.rob_idx,
                        cluster_id: txn.cluster_id,
                        iq_local_id: txn.iq_local_id,
                    }).is_some(), "DEV2-S3 exactly-once: ext_wakeup refused a payload (callee capacity below producer rate)");
                }
            }
            wi += 1;
        }

        // PSQ forward query through Parent (LoadUnit stage map,
        // Parent W3): deliver last cycle's registered responses
        // to LoadUnit s3, then issue this cycle's s2 query
        // bundle. The LoadUnit fate gate holds completion until
        // the response lands, so an echo cannot bypass an older
        // store the query has not ruled on.
        let mut fwd_pending_next = [false; LOAD_PORTS];
        let mut fl = 0usize;
        while fl < LOAD_PORTS {
            if self.fwd_resp_pending[fl] {
                let resp = self.c_psq_fwd_resp.call(fl);
                if resp.valid {
                    acct.fwd_resps += 1;
                    assert!(self.c_lu_fwd_resp.try_call((fl, resp)).is_some(), "DEV2-S3 exactly-once: c_lu_fwd_resp refused a payload (callee capacity below producer rate)");
                }
            }
            fl += 1;
        }
        let mut fwd_reqs = [PSQ_FWD_QUERY_ITEM_EMPTY; LOAD_PORTS];
        let mut fwd_len = 0usize;
        // Visibility frontier stamp per tid, computed once
        // per cycle on first query (same fold as `vis_f`
        // below: PSQ visibility hold min barrier/fence arm,
        // published min-1, tip when no holder). PSQ §3.3
        // rule 1 exception consumes it at query evaluation.
        let mut vis_stamp = [0u32; NT];
        let mut vis_stamp_valid = [false; NT];
        let mut ql = 0usize;
        while ql < LOAD_PORTS {
            let mut item = self.c_lu_fwd_query.call(ql);
            if item.valid {
                if !vis_stamp_valid[item.tid] {
                    let resp_pos = self.c_vsq_resp_frontier.call(item.tid);
                    let pf = self
                        .c_psq_frontiers
                        .call((item.tid, self.state_vsq_enq_ptr[item.tid]));
                    let bh = self
                        .c_vsq_barrier_hold
                        .call((item.tid, resp_pos));
                    let vis_arm = if bh.bp_pos < bh.fence_resp_pos {
                        bh.bp_pos
                    } else {
                        bh.fence_resp_pos
                    };
                    let h = if vis_arm < pf.visibility_pos {
                        vis_arm
                    } else {
                        pf.visibility_pos
                    };
                    vis_stamp[item.tid] = if h >= pf.tip_pos {
                        types::pure::age_key(pf.tip_pos, self.vsq_id_w)
                    } else {
                        types::pure::age_key(h.wrapping_sub(1), self.vsq_id_w)
                    };
                    vis_stamp_valid[item.tid] = true;
                }
                item.visibility = vis_stamp[item.tid];
                fwd_reqs[fwd_len] = item;
                fwd_len += 1;
                fwd_pending_next[ql] = true;
                acct.fwd_queries += 1;
                assert!(self.c_lu_fwd_issued.try_call(ql).is_some(), "DEV2-S3 exactly-once: c_lu_fwd_issued refused a payload (callee capacity below producer rate)");
            }
            ql += 1;
        }
        if fwd_len > 0 {
            assert!(self.c_psq_fwd_query.try_call(PsqForwardQueryReq {
                len: fwd_len,
                reqs: fwd_reqs,
            }).is_some(), "DEV2-S3 exactly-once: c_psq_fwd_query refused a payload (callee capacity below producer rate)");
        }
        self.fwd_resp_pending_next.set(fwd_pending_next);

        // 2. Poll LoadUnit lanes: paired candidates (s0), PA
        // requests (s2) and s3 fates. Joint acceptance is
        // ready-check-all-then-issue per candidate: prologue,
        // direct-DTLB and LRQ key are all checked before either
        // neighbour call, so a refusal creates no prologue,
        // translation, status or echo obligation and the pass
        // keeps the legacy translate path. Store/vector passes
        // are never candidates and keep the direct DTLB lane.
        let mut candidates = [PAIRED_CANDIDATE_EMPTY; LOAD_PORTS];
        let mut translate_reqs = [DTLB_TRANSLATE_REQ_EMPTY; LOAD_PORTS];
        let mut has_translate = [false; LOAD_PORTS];
        let mut paired_issued_lane = [false; LOAD_PORTS];
        // Replay generation requests collected from s3 fates.
        let mut replay_gen = [STAGED_GEN_EMPTY; LOAD_PORTS];
        let mut replay_gen_len = 0usize;
        // 2. Poll LoadUnit lanes: s2 W3 (RAR/RAW; PSQ forward
        // query issued above), s3 responses, and s2 PA requests.
        let mut rar_items = [RAR_QUERY_ITEM_EMPTY; LOAD_PORTS];
        let mut rar_len = 0usize;
        let mut raw_items = [RAW_REG_ITEM_EMPTY; LOAD_PORTS];
        let mut raw_len = 0usize;
        let mut rar_rev_items = [RAR_REVOKE_ITEM_EMPTY; LOAD_PORTS];
        let mut rar_rev_len = 0usize;
        let mut raw_rev_items = [RAW_REVOKE_ITEM_EMPTY; LOAD_PORTS];
        let mut raw_rev_len = 0usize;
        let mut rar_viol_out = PARENT_VIOLATION_EMPTY;
        // Exactly-once completion settlement per load uop
        // (VLQ §3.2 duplicate mark is a hard raise): a
        // duplicate generation pass of an already-completed
        // lq_pos must not re-respond or re-mark. Cross-cycle
        // duplicates read rec.completed; same-cycle lane
        // duplicates read this pass-local set.
        let mut settled_this_pass = [(0usize, 0u64); LOAD_PORTS];
        let mut settled_len = 0usize;
        let mut lane = 0;
        while lane < LOAD_PORTS {
            candidates[lane] = self.c_lu_paired_candidate.call(lane);
            let (has_tr, tr) = self.c_lu_s0_tlb.call((lane, self.req_tag_idx_w));
            has_translate[lane] = has_tr;
            translate_reqs[lane] = tr;
            let rq = self.c_lu_s2_rar.call(lane);
            if rq.valid && rar_len < LOAD_PORTS {
                rar_items[rar_len] = rq;
                rar_len = rar_len.wrapping_add(1);
            }
            let wq = self.c_lu_s2_raw.call(lane);
            if wq.valid && raw_len < LOAD_PORTS {
                raw_items[raw_len] = wq;
                raw_len = raw_len.wrapping_add(1);
            }
            let rr = self.c_rar_resp.call(lane);
            if rr.valid {
                assert!(self.c_lu_rar_resp.try_call((lane, rr)).is_some(), "DEV2-S3 exactly-once: c_lu_rar_resp refused a payload (callee capacity below producer rate)");
            }
            let wr = self.c_raw_resp.call(lane);
            if wr.valid {
                assert!(self.c_lu_raw_resp.try_call((lane, wr)).is_some(), "DEV2-S3 exactly-once: c_lu_raw_resp refused a payload (callee capacity below producer rate)");
            }
            let mut pa_req = self.c_lu_pa_out.call(lane);
            if pa_req.valid {
                // Independent PA read (legacy, NC paired, or
                // reissue): echo issued on acceptance when the
                // key is a live LRQ slot. A reissue pass carries
                // the generation-tagged hint (LRQ_HINT_BIT |
                // gen << 16 | entry); echo accounting keys on
                // the bare LRQ entry.
                let pa_lrq_idx = if pa_req.cflow_hint & (1usize << 12) != 0 {
                    pa_req.cflow_hint & 0xFFF
                } else {
                    pa_req.cflow_hint
                };
                if pa_req.tid < NT && self.ext_dcache_load_pa.rdy() {
                    pa_req.order = ord_next[pa_req.tid];
                    ord_next[pa_req.tid] = ord_next[pa_req.tid].wrapping_add(1);
                }
                let pa_accepted = self.ext_dcache_load_pa.try_call(pa_req).is_some();
                if pa_accepted {
                    assert!(self.c_lu_pa_accepted.try_call(lane).is_some(), "DEV2-S3 exactly-once: c_lu_pa_accepted refused a payload (callee capacity below producer rate)");
                }
                if pa_accepted && pa_req.excl && pa_req.tid < NT {
                    // excl_in_flight set at NC LR post-commit
                    // read issue (Parent W41); rob/sq_snap from
                    // the pending record.
                    let mut pj = 0usize;
                    while pj < VLQ_SZ {
                        let rec = self.state_pending_lq[pj];
                        if rec.valid && rec.tid == pa_req.tid && rec.lq_idx == pa_req.idx as u32 {
                            self.next_excl_set.push((pa_req.tid, rec.rob_idx, rec.sq_snap));
                            break;
                        }
                        pj = pj.wrapping_add(1);
                    }
                }
                if pa_accepted && pa_req.lrq_allocated {
                    self.acct_dc_issued(&mut acct, pa_req.tid, pa_lrq_idx);
                    let idx = self.acct_find_txn(&acct, pa_req.tid, pa_lrq_idx);
                    if idx < 16 {
                        acct.txns[idx].echo_owed = true;
                    }
                }
            }
            let s3 = self.c_lu_s3_out.call(lane);
            let mut s3_live = false;
            if s3.valid && !s3.dropped {
                let sq_kill_s3 = self.pending_squash.valid()
                    && self.pending_squash.peek().tid == s3.tid
                    && s3.lq_pos >= self.pending_squash.peek().lq_snap_pos;
                if !sq_kill_s3 {
                    let mut pj = 0usize;
                    while pj < VLQ_SZ {
                        let rec = self.state_pending_lq[pj];
                        if rec.valid
                            && rec.tid == s3.tid
                            && rec.lq_pos == s3.lq_pos
                            && !rec.completed
                        {
                            let mut dup = false;
                            let mut d = 0usize;
                            while d < settled_len {
                                if settled_this_pass[d] == (s3.tid, s3.lq_pos) {
                                    dup = true;
                                    break;
                                }
                                d += 1;
                            }
                            s3_live = !dup;
                            break;
                        }
                        pj = pj.wrapping_add(1);
                    }
                }
            }
            if s3.valid && !s3.parked && (s3.completed || s3.is_replay || s3.dropped) {
                // s3 fate: paired key stays open until its last
                // obligation lands; LRQ fate enqueues next cycle
                // (complete frees / C_DONE holds on echo, replay
                // rewrites cause). A fresh replay first needs a
                // generation_alloc key, batched with paired
                // candidates in the joint router below and
                // retried if the LRQ refuses it.
                if s3.paired_sent {
                    let idx = self.acct_find_txn(&acct, s3.tid, s3.lrq_idx);
                    if idx < 16 {
                        acct.txns[idx].fate_done = true;
                        acct.txns[idx].fate_replay = s3.is_replay;
                        // Wakeup settlement: replay retracts a
                        // fired early with NACK; a dropped pass
                        // settles it with a compensating REAL
                        // (no scalar response follows). Completion
                        // settles through ext_scalar_resp.
                        if acct.txns[idx].early_fired && !acct.txns[idx].nack_fired {
                            if s3.is_replay {
                                acct.txns[idx].nack_fired = true;
                                acct.wake_nack += 1;
                                let txn = acct.txns[idx];
                                assert!(self.ext_wakeup.try_call(ParentWakeupOut {
                                    valid: true,
                                    kind: WAKE_NACK,
                                    tid: txn.tid,
                                    rob_idx: txn.rob_idx,
                                    cluster_id: txn.cluster_id,
                                    iq_local_id: txn.iq_local_id,
                                }).is_some(), "DEV2-S3 exactly-once: ext_wakeup refused a payload (callee capacity below producer rate)");
                            } else if s3.dropped {
                                let txn = acct.txns[idx];
                                assert!(self.ext_wakeup.try_call(ParentWakeupOut {
                                    valid: true,
                                    kind: WAKE_REAL,
                                    tid: txn.tid,
                                    rob_idx: txn.rob_idx,
                                    cluster_id: txn.cluster_id,
                                    iq_local_id: txn.iq_local_id,
                                }).is_some(), "DEV2-S3 exactly-once: ext_wakeup refused a payload (callee capacity below producer rate)");
                            }
                        }
                    }
                }
                if s3.lrq_allocated || s3.from_lrq {
                    self.acct_push_enqueue(
                        &mut acct,
                        StagedEnqueue {
                            valid: true,
                            tid: s3.tid,
                            lrq_idx: s3.lrq_idx,
                            is_replay: s3.is_replay,
                            cause: s3.replay_cause,
                            block_ref: s3.replay_block_ref,
                            block_ref_is_strict: s3.block_ref_is_strict,
                        },
                    );
                } else if s3.is_replay && s3_live && replay_gen_len < LOAD_PORTS {
                    replay_gen[replay_gen_len] = StagedGen {
                        valid: true,
                        item: LrqGenItem {
                            valid: true,
                            tid: s3.tid,
                            uop: s3.uop,
                            cause: s3.replay_cause,
                            block_ref: s3.replay_block_ref,
                            resolved_addr: s3.resolved_addr,
                            memory_type: s3.memory_type,
                            already_replay: true,
                            mb_index: s3.mb_index,
                            mb_valid: s3.mb_valid,
                            mb_fs_idx: crate::cl::lsq_v2::lrq::LRQ_FS_IDX_NONE,
                            route_slice: 0,
                            cluster_id: s3.cluster_id,
                            iq_local_id: s3.iq_local_id,
                        },
                        cause: s3.replay_cause,
                        block_ref: s3.replay_block_ref,
                        block_ref_is_strict: s3.block_ref_is_strict,
                    };
                    replay_gen_len += 1;
                }
            }
            if s3.valid {
                if s3.rar_revoke_id != RAR_ALLOC_NONE && rar_rev_len < LOAD_PORTS {
                    rar_rev_items[rar_rev_len] = RarRevokeItem {
                        tid: s3.tid,
                        entry_id: s3.rar_revoke_id as usize,
                    };
                    rar_rev_len = rar_rev_len.wrapping_add(1);
                }
                if s3.raw_revoke_id != RAW_ALLOC_NONE && raw_rev_len < LOAD_PORTS {
                    raw_rev_items[raw_rev_len] = RawRevokeItem {
                        tid: s3.tid,
                        entry_id: s3.raw_revoke_id as usize,
                    };
                    raw_rev_len = raw_rev_len.wrapping_add(1);
                }
            }
            if s3.valid
                && !s3.dropped
                && s3_live
                && s3.rar_violation
                && (!rar_viol_out.valid
                    || (s3.tid == rar_viol_out.tid
                        && types::pure::is_before(
                            s3.rob_idx,
                            rar_viol_out.load_rob_idx,
                            self.rob_id_w,
                        )))
            {
                rar_viol_out = ParentViolationSignal {
                    valid: true,
                    tid: s3.tid,
                    kind: VIOL_RAR_FLUSH_AFTER,
                    load_rob_idx: s3.rob_idx,
                    load_sre_id: s3.sre_id,
                    load_pc: s3.pc,
                    // RAR is always the exclusive flushAfter arm
                    // per-uop (RAR §3.4, Block I14).
                    boundary_prev: false,
                };
            }
            if s3.valid && s3.completed && !s3.dropped {
                if s3_live {
                    if !s3.isvec {
                        assert!(self.ext_scalar_resp.try_call(ParentScalarRespOut {
                            valid: true,
                            tid: s3.tid,
                            rob_idx: s3.rob_idx,
                            dest_phys_reg: s3.dest_phys_reg,
                            data: s3.scalar_data,
                            fault: s3.fault,
                            cluster_id: s3.cluster_id,
                            iq_local_id: s3.iq_local_id,
                            is_store: false,
                            is_sc: false,
                        }).is_some(), "DEV2-S3 exactly-once: ext_scalar_resp refused a payload (callee capacity below producer rate)");
                        // DEV2-S4 W38: amo_hold releases at
                        // the store half's VSQ drain-free
                        // edge, not at load s3 (fault arm
                        // included: a faulting AMO frees by
                        // squash).
                        let mut marks = [VLQ_MARK_ITEM_EMPTY; 4];
                        marks[0] = VlqMarkItem {
                            tid: s3.tid,
                            pos: s3.lq_pos,
                            rob_idx: s3.rob_idx,
                            fault_echo_hold: false,
                            debug_paddr: 0,
                        };
                        assert!(self.c_vlq_mark.try_call(VlqMarkCommittedReq {
                            tid: s3.tid,
                            len: 1,
                            marks,
                        }).is_some(), "DEV2-S3 exactly-once: c_vlq_mark refused a payload (callee capacity below producer rate)");
                        self.next_completed_lq.push((s3.tid, s3.lq_pos));
                        if settled_len < LOAD_PORTS {
                            settled_this_pass[settled_len] = (s3.tid, s3.lq_pos);
                            settled_len += 1;
                        }
                    } else if s3.fault.fault_valid {
                        assert!(self.c_mb_fault.try_call(MbCflowFaultItem {
                            valid: true,
                            tid: s3.tid,
                            mb_index: s3.mb_index,
                            rob_idx: s3.rob_idx,
                            uop_idx: s3.uop_idx,
                            entry_id: s3.lq_idx,
                            fault_elem: 0,
                            fault_info: s3.fault,
                        }).is_some(), "DEV2-S3 exactly-once: c_mb_fault refused a payload (callee capacity below producer rate)");
                    } else {
                        assert!(self.c_mb_beat.try_call(MbCflowBeatItem {
                            valid: true,
                            tid: s3.tid,
                            mb_index: s3.mb_index,
                            rob_idx: s3.rob_idx,
                            uop_idx: s3.uop_idx,
                            entry_id: s3.lq_idx,
                            dst_byte_mask: s3.vec_dst_byte_mask,
                            data: s3.vec_beat_data,
                        }).is_some(), "DEV2-S3 exactly-once: c_mb_beat refused a payload (callee capacity below producer rate)");
                    }
                    if s3.fire_set_reservation {
                        assert!(self.c_su_set_rsv.try_call(SetReservationReq {
                            tid: s3.tid,
                            paddr: s3.rsv_paddr,
                            size: s3.rsv_size,
                            rob_idx: s3.rob_idx,
                        }).is_some(), "DEV2-S3 exactly-once: c_su_set_rsv refused a payload (callee capacity below producer rate)");
                    }
                    if s3.fire_amo_old_value {
                        // W18: deliver AMO old value to StoreUnit to compute RMW (S2 / G3-AMO).
                        let vq = self.c_vsq_find_rob.call((s3.tid, s3.rob_idx));
                        if vq.found {
                            let pi = self.c_psq_uop_info.call((s3.tid, vq.pos));
                            if pi.valid {
                                assert!(self.c_su_amo.try_call(AmoOldValueReq {
                                    tid: s3.tid,
                                    sq_phys_idx: vq.vsq_id,
                                    vsq_pos: vq.pos,
                                    ps_idx: pi.ps_idx,
                                    alloc_gen: pi.alloc_gen,
                                    line_off: (pi.line_paddr & 0x3F) as usize,
                                    old_data: s3.scalar_data,
                                    rs2_data: pi.rs2_data,
                                    amo_op: vq.amo_op,
                                    size: s3.amo_size,
                                }).is_some(), "DEV2-S3 exactly-once: c_su_amo refused a payload (callee capacity below producer rate)");
                            }
                        }
                    }
                    if s3.fire_async_fault
                        && s3.async_fault_type == ASYNC_FAULT_NC_LR_UNSUPPORTED
                        && s3.tid < NT
                    {
                        // NC LR exok=0: resp landed, excl clears.
                        self.next_excl_landed.push(s3.tid);
                        self.next_excl_clear.push(s3.tid);
                        self.next_excl_lu_clear.push(s3.tid);
                    }
                    if s3.completed
                        && s3.tid < NT
                        && self.excl_in_flight[s3.tid]
                        && self.excl_lr_rob_idx[s3.tid] == s3.rob_idx
                    {
                        // NC LR exok=1 resp landed; excl stays
                        // until SC Comp / orphan (Parent W41).
                        self.next_excl_landed.push(s3.tid);
                    }
                    if s3.fire_async_fault {
                        assert!(self.ext_async_fault.try_call(PsqAsyncFaultOut {
                            valid: true,
                            tid: s3.tid,
                            fault_type: s3.async_fault_type,
                            addr: s3.async_fault_addr,
                            priv_mode: s3.async_fault_priv,
                        }).is_some(), "DEV2-S3 exactly-once: ext_async_fault refused a payload (callee capacity below producer rate)");
                    }
                }
            }
            lane += 1;
        }
        // Poll live VLQ ld_wb_ptr and PSQ frontiers every cycle for RAR, RAW, and LRQ.
        // The same poll fills the Parent §3.4 publication
        // table and the every-cycle bc_contribution; the
        // table registers one cycle behind the facts.
        let mut ld_wb = [0u32; NT];
        let mut st_ar = [0u32; NT];
        let mut dr_f = [0u32; NT];
        let mut dr_dv = [0u32; NT];
        let mut vis_f = [0u32; NT];
        let mut sq_emp = [true; NT];
        let mut retire_ready_pos = [0u64; NT];
        let mut data_ready_pos = [0u64; NT];
        let mut resp_frontier_pos = [0u64; NT];
        let mut held_next = [VSQ_HELD_DESTS_EMPTY; NT];
        let sbuf_empty = self.ext_sbuf_empty.try_call(()).unwrap_or(true);
        let free_credits = self.c_psq_free_credits.call(());
        let mut pub_next = [PUBLISHED_FRONTIERS_EMPTY; NT];
        let mut bc = ParentBcContribution::<NT> {
            free_lq_entries: [0; NT],
            free_sq_entries: [0; NT],
            iew_has_stores_to_wb: [false; NT],
        };
        let mut ft_i = 0usize;
        while ft_i < NT {
            ld_wb[ft_i] = self.c_vlq_ld_wb.call(ft_i);
            // Rl drain gate frontier (PSQ section 3.5).
            assert!(self.c_psq_ld_wb.try_call((
                ft_i,
                self.c_vlq_ld_wb_pos.call(ft_i),
            )).is_some(), "DEV2-S3 exactly-once: c_psq_ld_wb refused a payload (callee capacity below producer rate)");
            resp_frontier_pos[ft_i] = self.c_vsq_resp_frontier.call(ft_i);
            let pf = self.c_psq_frontiers.call((ft_i, self.state_vsq_enq_ptr[ft_i]));
            // Barrier/placeholder/fence arms fold into the
            // PSQ prefix folds in position space (PSQ §3.8);
            // published key is min-1, tip when no holder.
            let bh = self
                .c_vsq_barrier_hold
                .call((ft_i, resp_frontier_pos[ft_i]));
            held_next[ft_i] = self.c_vsq_held_dests.call(ft_i);
            let tip = pf.tip_pos;
            let drain_arm = if bh.placeholder_pos < bh.fence_resp_pos {
                bh.placeholder_pos
            } else {
                bh.fence_resp_pos
            };
            let vis_arm = if bh.bp_pos < bh.fence_resp_pos {
                bh.bp_pos
            } else {
                bh.fence_resp_pos
            };
            {
                let h = if bh.bp_pos < pf.st_addr_ready_pos {
                    bh.bp_pos
                } else {
                    pf.st_addr_ready_pos
                };
                st_ar[ft_i] = if h >= tip {
                    types::pure::age_key(tip, self.vsq_id_w)
                } else {
                    types::pure::age_key(h.wrapping_sub(1), self.vsq_id_w)
                };
                let h = if drain_arm < pf.drain_pos {
                    drain_arm
                } else {
                    pf.drain_pos
                };
                dr_f[ft_i] = if h >= tip {
                    types::pure::age_key(tip, self.vsq_id_w)
                } else {
                    types::pure::age_key(h.wrapping_sub(1), self.vsq_id_w)
                };
                let h = if vis_arm < pf.visibility_pos {
                    vis_arm
                } else {
                    pf.visibility_pos
                };
                vis_f[ft_i] = if h >= tip {
                    types::pure::age_key(tip, self.vsq_id_w)
                } else {
                    types::pure::age_key(h.wrapping_sub(1), self.vsq_id_w)
                };
            }
            dr_dv[ft_i] = pf.data_ready;
            sq_emp[ft_i] = pf.sq_empty && bh.placeholder_pos == u64::MAX;
            retire_ready_pos[ft_i] = pf.retire_ready_pos;
            data_ready_pos[ft_i] = pf.data_ready_pos;
            // excl orphan clear (Parent W41): resp landed and
            // drain frontier not before the LR sq_snap.
            if self.excl_in_flight[ft_i]
                && self.excl_lr_resp_landed[ft_i]
                && types::pure::is_not_before(dr_f[ft_i], self.excl_lr_sq_snap[ft_i], self.vsq_id_w)
            {
                self.next_excl_clear.push(ft_i);
                self.next_excl_lu_clear.push(ft_i);
            }
            let vsq_free = self.c_vsq_free.call(ft_i);
            let free_sq = if vsq_free < free_credits {
                vsq_free
            } else {
                free_credits
            };
            pub_next[ft_i] = PublishedFrontiers {
                st_addr_ready: st_ar[ft_i],
                drain: dr_f[ft_i],
                visibility: vis_f[ft_i],
                retire_ready: types::pure::age_key(
                    pf.retire_ready_pos.wrapping_sub(1),
                    self.vsq_id_w,
                ),
                data_ready: pf.data_ready,
                resp_frontier: types::pure::age_key(resp_frontier_pos[ft_i], self.vsq_id_w),
                psq_cmt_ptr: pf.psq_cmt_ptr,
                sq_empty: sq_emp[ft_i],
                free_lq: self.state_free_lq[ft_i],
                free_sq,
                // bc count form (Parent §3.4): canWB stores
                // with live PSQ entries, or sbuffer non-empty.
                has_stores_to_wb: pf.stores_to_wb > 0 || pf.ord_bypass_draining || !sbuf_empty,
            };
            bc.free_lq_entries[ft_i] = self.state_free_lq[ft_i];
            bc.free_sq_entries[ft_i] = free_sq;
            bc.iew_has_stores_to_wb[ft_i] = pf.stores_to_wb > 0 || pf.ord_bypass_draining || !sbuf_empty;
            ft_i = ft_i.wrapping_add(1);
        }
        self.published_next.set(pub_next);
        self.next_held_dests.set(held_next);
        assert!(self.ext_bc_contribution.try_call(bc).is_some(), "DEV2-S3 exactly-once: ext_bc_contribution refused a payload (callee capacity below producer rate)");
        // Stale-target liveness masks (LRQ §3.2, RAR
        // §3.3 #4): probe each waiter's target identity,
        // reconstruct its queue position from the age key
        // against the enqueue tip, and read the target's
        // allocated/marked state combinationally.
        let mut lrq_stale = crate::cl::lsq_v2::lq_support::ENTRY_MASK_EMPTY;
        let mut li = 0usize;
        while li < self.lrq_sz {
            let t = self.c_lrq_stale.call(li);
            if t.allocated
                && t.tid < NT
                && (t.cause == C_FF
                    || t.cause == C_SMF
                    || (t.cause == C_MA && !t.block_ref_is_strict))
            {
                let pos = types::pure::pos_for_age_key(
                    self.state_vsq_enq_ptr[t.tid],
                    t.block_ref,
                    self.vsq_id_w,
                );
                if !self.c_vsq_entry_live.call(VsqEntryRef { tid: t.tid, pos }) {
                    lrq_stale = crate::cl::lsq_v2::lq_support::pure::mask_set(lrq_stale, li);
                }
            }
            li += 1;
        }
        let mut rar_stale = crate::cl::lsq_v2::lq_support::ENTRY_MASK_EMPTY;
        let mut ri = 0usize;
        while ri < self.rar_sz {
            let t = self.c_rar_stale.call(ri);
            if t.allocated && t.tid < NT {
                let pos = types::pure::pos_for_age_key(
                    self.state_vlq_enq_ptr[t.tid],
                    t.lq_idx,
                    self.lq_id_w,
                );
                if !self.c_vlq_entry_alloc.call(VlqEntryRef { tid: t.tid, pos }) {
                    rar_stale = crate::cl::lsq_v2::lq_support::pure::mask_set(rar_stale, ri);
                }
            }
            ri += 1;
        }
        assert!(self.c_rar_frontier.try_call(RarFrontierTick {
            ld_wb_ptr: ld_wb,
            stale_mask: rar_stale,
        }).is_some(), "DEV2-S3 exactly-once: c_rar_frontier refused a payload (callee capacity below producer rate)");
        assert!(self.c_raw_frontier.try_call(RawFrontierTick {
            visibility_frontier: vis_f,
        }).is_some(), "DEV2-S3 exactly-once: c_raw_frontier refused a payload (callee capacity below producer rate)");
        if rar_rev_len > 0 {
            assert!(self.c_rar_revoke.try_call(RarRevokeReq {
                len: rar_rev_len,
                items: rar_rev_items,
            }).is_some(), "DEV2-S3 exactly-once: c_rar_revoke refused a payload (callee capacity below producer rate)");
        }
        if raw_rev_len > 0 {
            assert!(self.c_raw_revoke.try_call(RawRevokeReq {
                len: raw_rev_len,
                items: raw_rev_items,
            }).is_some(), "DEV2-S3 exactly-once: c_raw_revoke refused a payload (callee capacity below producer rate)");
        }
        if rar_len > 0 {
            assert!(self.c_rar_alloc.try_call(RarAllocAndQueryReq {
                len: rar_len,
                reqs: rar_items,
                ld_wb_ptr: ld_wb,
            }).is_some(), "DEV2-S3 exactly-once: c_rar_alloc refused a payload (callee capacity below producer rate)");
        }
        if raw_len > 0 {
            assert!(self.c_raw_reg.try_call(RawRegisterReq {
                len: raw_len,
                reqs: raw_items,
                visibility_frontier: vis_f,
            }).is_some(), "DEV2-S3 exactly-once: c_raw_reg refused a payload (callee capacity below producer rate)");
        }
        assert!(self.c_lrq_status.try_call(LrqStatusTick {
            st_addr_ready: st_ar,
            drain: dr_f,
            visibility: vis_f,
            data_ready: dr_dv,
            rob_head: self.state_rob_head,
            ld_wb_ptr: ld_wb,
            sq_empty: sq_emp,
            rar_full: self.c_rar_full.call(()),
            raw_full: self.c_raw_full.call(()),
            // The composed Parent boundary carries one
            // load-PA port; its ready is every bank's
            // C_DM ready (LRQ §1.2 port-ready form).
            resp_frontier: [0; NT],
            fence_hold_valid: [false; NT],
            fence_hold_vsq_id: [0; NT],
            ord_dev_grant_valid: [false; NT],
            ord_dev_lrq_idx: [0; NT],
            rar_bank_full: [false; crate::cl::lsq_v2::config::RAR_BANKS],
            raw_bank_full: [false; crate::cl::lsq_v2::config::RAW_BANKS],
            dcache_load_pa_rdy: [self.ext_dcache_load_pa.rdy(); LOAD_PORTS],
            s0_busy_mask: 0,
            stale_block_ref_mask: lrq_stale,
        }).is_some(), "DEV2-S3 exactly-once: c_lrq_status refused a payload (callee capacity below producer rate)");
        if rar_viol_out.valid {
            self.next_rar_viol.set(rar_viol_out);
        }
        // Registered ordering-gate snapshot for LoadUnit
        // (section 3.3): same frontier poll, one register
        // stage inside LoadUnit before the gate verdict.
        self.state_ld_wb_next.set(ld_wb);
        assert!(self.c_lu_gate_tick.try_call(LoadGateTick {
            drain: dr_f,
            st_addr_ready: st_ar,
            ld_wb_ptr: ld_wb,
            rob_head: self.state_rob_head,
            rob_head_valid: self.state_rob_head_valid,
            vsq_id_w: self.vsq_id_w,
            lq_id_w: self.lq_id_w,
        }).is_some(), "DEV2-S3 exactly-once: c_lu_gate_tick refused a payload (callee capacity below producer rate)");

        // 2b. Poll StoreUnit STA s0 translate_req -> PSQ
        // alloc_tlb_txn (W27) -> dedicated STA lane (2 scalar
        // + 1 vector, DEV2-S5). Admission and the downstream
        // ready level are checked before alloc_tlb_txn, whose
        // call reserves the PSQ txn slot; without lane room
        // the STA latch holds in s0 and presents again next
        // cycle. A tracker slot stays reserved for a pending
        // retry-lane request.
        let mut sl = 0usize;
        while sl < STA_LANES {
            let (has_st_tr, mut str_req) = self.c_su_s0_tlb.call((sl, self.req_tag_idx_w));
            // Admission keys on a sentinel hint: the real
            // tlb_txn hint is allocated only after admission,
            // so no exact-incarnation reuse can alias here.
            let mut admit_req = str_req;
            admit_req.tlb_hint = u32::MAX;
            if has_st_tr
                && self.ext_dtlb_req.rdy()
                && self.dtlb_admit_ok(&dtlb_delta, admit_req, retry_reserve)
            {
                let hint = self.c_psq_alloc_txn.call(PsqAllocTlbTxnReq {
                    tid: str_req.tid,
                    vsq_id: str_req.tag as u32,
                    is_frag1: false,
                });
                if hint != PSQ_TLB_TXN_NONE {
                    str_req.tlb_hint = hint;
{ self.ext_dtlb_req.call(str_req); dtlb_delta.sent[dtlb_delta.sent_len] = str_req; dtlb_delta.sent_len += 1; }
                    assert!(self.c_su_tlb_sent.try_call((sl, hint)).is_some(), "DEV2-S3 exactly-once: c_su_tlb_sent refused a payload (callee capacity below producer rate)");
                }
            }
            sl = sl.wrapping_add(1);
        }

        // Joint router: one generation_alloc batch for ready
        // candidates (deadline-bound, first) plus staged/current
        // replay generation (retried if refused).
        let mut cand_order = [0u64; LOAD_PORTS];
        let mut gen_items = [LRQ_GEN_ITEM_EMPTY; MAX_FLOW_NUM];
        let mut gen_is_candidate = [false; MAX_FLOW_NUM];
        let mut gen_lane = [0usize; MAX_FLOW_NUM];
        let mut gen_fate = [STAGED_GEN_EMPTY; MAX_FLOW_NUM];
        let mut gen_len = 0usize;
        let mut free_txns = 0usize;
        let mut fi = 0usize;
        while fi < 16 {
            if !acct.txns[fi].valid {
                free_txns += 1;
            }
            fi += 1;
        }
        let mut cl = 0usize;
        while cl < LOAD_PORTS {
            let cand = candidates[cl];
            if cand.valid {
                // Stamp from the one order allocator before
                // the LRQ key reservation, only when joint
                // acceptance can fire. While a fence order
                // cut is live for the hart, refuse the
                // candidate (legacy translate below): its
                // independent PA read is stamped after the
                // cut and held at the bridge drain until
                // `order_done`, so no paired successor issues
                // ahead of the cut. A stamp whose joint issue
                // then refuses burns one position; the gap
                // carries no obligation.
                let alloc_order = if self.ext_paired_prologue.rdy()
                    && self.ext_direct_dtlb_req.rdy()
                    && free_txns > 0
                    && gen_len < MAX_FLOW_NUM
                    && cand.tid < NT
                    && !ord_live[cand.tid]
                {
                    let o = ord_next[cand.tid];
                    ord_next[cand.tid] = o.wrapping_add(1);
                    o
                } else {
                    0
                };
                if alloc_order != 0 {
                    cand_order[cl] = alloc_order;
                    gen_items[gen_len] = LrqGenItem {
                        valid: true,
                        tid: cand.tid,
                        uop: cand.uop,
                        cause: crate::cl::lsq_v2::lrq::C_DM,
                        block_ref: 0,
                        resolved_addr: LrqResolvedAddr {
                            vaddr: cand.vaddr,
                            line_paddr: 0,
                            paddr_valid: false,
                            bank_map: cand.resolved_bank_map,
                            ..LRQ_RESOLVED_ADDR_EMPTY
                        },
                        memory_type: MEM_TYPE_CACHEABLE,
                        already_replay: false,
                        mb_index: cand.mb_index,
                        mb_valid: cand.mb_valid,
                        mb_fs_idx: crate::cl::lsq_v2::lrq::LRQ_FS_IDX_NONE,
                        route_slice: 0,
                        cluster_id: cand.cluster_id,
                        iq_local_id: cand.iq_local_id,
                    };
                    gen_is_candidate[gen_len] = true;
                    gen_lane[gen_len] = cl;
                    gen_len += 1;
                    free_txns -= 1;
                } else {
                    acct.refused += 1;
                }
            }
            cl += 1;
        }
        // Staged replay generation first, then current fates.
        let staged_gen = acct.gen_q;
        let staged_gen_len = acct.gen_len;
        acct.gen_q = [STAGED_GEN_EMPTY; 8];
        acct.gen_len = 0;
        let mut sg = 0usize;
        while sg < staged_gen_len && gen_len < MAX_FLOW_NUM {
            gen_items[gen_len] = staged_gen[sg].item;
            gen_fate[gen_len] = staged_gen[sg];
            gen_len += 1;
            sg += 1;
        }
        while sg < staged_gen_len {
            if acct.gen_len < 8 {
                acct.gen_q[acct.gen_len] = staged_gen[sg];
                acct.gen_len += 1;
            }
            sg += 1;
        }
        let mut rg = 0usize;
        while rg < replay_gen_len && gen_len < MAX_FLOW_NUM {
            gen_items[gen_len] = replay_gen[rg].item;
            gen_fate[gen_len] = replay_gen[rg];
            gen_len += 1;
            rg += 1;
        }
        while rg < replay_gen_len {
            if acct.gen_len < 8 {
                acct.gen_q[acct.gen_len] = replay_gen[rg];
                acct.gen_len += 1;
            }
            rg += 1;
        }
        if gen_len > 0 {
            let gen_resp = self.c_lrq_gen_alloc.call(LrqGenAllocReq {
                len: gen_len,
                items: gen_items,
            });
            let mut gi = 0usize;
            while gi < gen_len {
                if gi < gen_resp.accepted_len {
                    let lrq_idx = gen_resp.lrq_ids[gi] as usize;
                    if gen_is_candidate[gi] {
                        let cand = candidates[gen_lane[gi]];
                        // Recheck both neighbours immediately
                        // before issuing either call.
                        if self.ext_paired_prologue.rdy() && self.ext_direct_dtlb_req.rdy() {
                            let pro_ok = self
                                .ext_paired_prologue
                                .try_call(PairedLoadPrologue {
                                    lane: cand.lane,
                                    tid: cand.tid,
                                    order: cand_order[gen_lane[gi]],
                                    idx: cand.idx,
                                    is_frag1: cand.is_frag1,
                                    cflow_hint: lrq_idx,
                                    vaddr: cand.vaddr,
                                    size: cand.size,
                                    // Real byte selection: the
                                    // candidate bank map names
                                    // exactly the scalar bytes
                                    // (spec 3.1 mapped form), so
                                    // the paired demand, PL2
                                    // offer and beat echo all
                                    // carry the same selection
                                    // the independent PA form
                                    // already uses.
                                    use_bank_map: true,
                                    bank_map: cand.bank_map,
                                })
                                .is_some();
                            let dir_ok = pro_ok
                                && self
                                    .ext_direct_dtlb_req
                                    .try_call(DirectDtlbReq {
                                        lane: cand.lane,
                                        tid: cand.tid,
                                        idx: cand.idx,
                                        is_frag1: cand.is_frag1,
                                        cflow_hint: lrq_idx,
                                        vaddr: cand.vaddr,
                                        size: cand.size,
                                        force_virt: cand.force_virt,
                                        load_execute: cand.uop.load_execute,
                                    })
                                    .is_some();
                            if dir_ok {
                                paired_issued_lane[cand.lane] = true;
                                acct.issued += 1;
                                let mut slot = 0usize;
                                while slot < 16 && acct.txns[slot].valid {
                                    slot += 1;
                                }
                                if slot < 16 {
                                    acct.txns[slot] = PairedTxn {
                                        valid: true,
                                        lane: cand.lane,
                                        tid: cand.tid,
                                        cflow_hint: lrq_idx,
                                        lq_idx: cand.uop.lq_idx,
                                        lq_pos: cand.uop.lq_pos,
                                        age: 0,
                                        direct_awaiting_fast: true,
                                        walk_awaiting: false,
                                        demand: false,
                                        status_seen: false,
                                        echo_owed: false,
                                        echo_landed: false,
                                        tlb_owed: true,
                                        tlb_landed: false,
                                        fate_done: false,
                                        fate_replay: false,
                                        cluster_id: cand.cluster_id,
                                        iq_local_id: cand.iq_local_id,
                                        rob_idx: cand.uop.rob_idx,
                                        wake_age: 0,
                                        early_fired: false,
                                        nack_fired: false,
                                        wake_cancelled: false,
                                        status_hit: false,
                                        status_data_on_time: false,
                                        pl2_hint_armed: false,
                                        pl2_hint_fired: false,
                                        pl2_hint_edge: 0,
                                    };
                                }
                                self.acct_push_echo(
                                    &mut acct.tlb_iss_q,
                                    &mut acct.tlb_iss_len,
                                    LrqEchoItem {
                                        tid: cand.tid,
                                        lrq_idx,
                                    },
                                );
                                assert!(self.c_lu_paired_accepted.try_call(PairedAccepted {
                                    lane: cand.lane,
                                    tid: cand.tid,
                                    lq_idx: cand.uop.lq_idx,
                                    lrq_idx,
                                }).is_some(), "DEV2-S3 exactly-once: c_lu_paired_accepted refused a payload (callee capacity below producer rate)");
                            } else {
                                // Neighbour ready dropped after key
                                // reservation: free the key, no
                                // paired obligation was created
                                // beyond a prologue the direct
                                // side refused is impossible by
                                // the recheck; fall back legacy.
                                acct.refused += 1;
                                self.acct_push_enqueue(
                                    &mut acct,
                                    StagedEnqueue {
                                        valid: true,
                                        tid: cand.tid,
                                        lrq_idx,
                                        is_replay: false,
                                        cause: 0,
                                        block_ref: 0,
                                        block_ref_is_strict: false,
                                    },
                                );
                            }
                        } else {
                            acct.refused += 1;
                            self.acct_push_enqueue(
                                &mut acct,
                                StagedEnqueue {
                                    valid: true,
                                    tid: cand.tid,
                                    lrq_idx,
                                    is_replay: false,
                                    cause: 0,
                                    block_ref: 0,
                                    block_ref_is_strict: false,
                                },
                            );
                        }
                    } else {
                        // Replay key allocated; fate enqueues
                        // next cycle, after allocation commits.
                        self.acct_push_enqueue(
                            &mut acct,
                            StagedEnqueue {
                                valid: true,
                                tid: gen_fate[gi].item.tid,
                                lrq_idx,
                                is_replay: true,
                                cause: gen_fate[gi].cause,
                                block_ref: gen_fate[gi].block_ref,
                                block_ref_is_strict: gen_fate[gi].block_ref_is_strict,
                            },
                        );
                    }
                } else if gen_is_candidate[gi] {
                    // LRQ full: refusal, legacy translate below.
                    acct.refused += 1;
                } else if acct.gen_len < 8 {
                    acct.gen_q[acct.gen_len] = gen_fate[gi];
                    acct.gen_len += 1;
                }
                gi += 1;
            }
        }
        // Legacy translate for every lane not jointly issued:
        // present on the lane's dedicated DTLB lane while the
        // downstream ready level and tracker room hold,
        // reserving a tracker slot for a pending retry; the
        // ack releases the lane from s0. Without room the lane
        // holds in s0 and presents again next cycle. No
        // request drops, and a jointly issued lane never also
        // presents a legacy request.
        let mut tl = 0usize;
        while tl < LOAD_PORTS {
            if has_translate[tl] && !paired_issued_lane[tl] {
                let tr = translate_reqs[tl];
if self.ext_dtlb_req.rdy()
                    && self.dtlb_admit_ok(&dtlb_delta, tr, retry_reserve)
                {
                    { self.ext_dtlb_req.call(tr); dtlb_delta.sent[dtlb_delta.sent_len] = tr; dtlb_delta.sent_len += 1; }
                    assert!(self.c_lu_tlb_ack.try_call(tl).is_some(), "DEV2-S3 exactly-once: c_lu_tlb_ack refused a payload (callee capacity below producer rate)");
                }
            }
            tl += 1;
        }

        // 3. Forward buffered external execute / snoop / response / commit / squash edges to children.
        // Note: all child callees are Layer-1 buffered, so calling them in #[once] is cycle-free.
        if self.pending_snoop.valid() {
            let pa = self.pending_snoop.peek();
            assert!(self.c_rar_release.try_call(pa).is_some(), "DEV2-S3 exactly-once: c_rar_release refused a payload (callee capacity below producer rate)");
            assert!(self.c_su_snoop.try_call(pa).is_some(), "DEV2-S3 exactly-once: c_su_snoop refused a payload (callee capacity below producer rate)");
        }
        if self.pending_squash.valid() {
            let sq = self.pending_squash.peek();
            // B-1: Push LoadRedirectFilter to LoadUnitCL on squash (Parent §3.2 order 3b).
            let mut r_act = [false; NT];
            let mut r_rob = [0u32; NT];
            let mut r_inc = [false; NT];
            if sq.tid < NT {
                r_act[sq.tid] = true;
                r_rob[sq.tid] = sq.boundary_rob_idx;
                r_inc[sq.tid] = sq.include_inst;
            }
            assert!(self.c_lu_redir.try_call(LoadRedirectFilter {
                active: r_act,
                rob_idx: r_rob,
                include_inst: r_inc,
            }).is_some(), "DEV2-S3 exactly-once: c_lu_redir refused a payload (callee capacity below producer rate)");
            assert!(self.c_vlq_cancel.try_call(VlqCancelAfterReq {
                tid: sq.tid,
                boundary_rob_idx: sq.boundary_rob_idx,
                boundary_pos: sq.lq_snap_pos,
                include_inst: sq.include_inst,
            }).is_some(), "DEV2-S3 exactly-once: c_vlq_cancel refused a payload (callee capacity below producer rate)");
            // Echo hold (DEV2-S4): the vacuous free edge
            // fires only for a cancelled load with no echo
            // obligation; a resident/echo-owed load frees
            // on the LRQ edge, with the owed edge held
            // here until the obligation clears. Indexed
            // position walk, no whole-window scan.
            let vlq_pt_sq = VLQ_SZ / NT;
            let mut pj = sq.lq_snap_pos;
            while pj < self.state_vlq_enq_ptr[sq.tid] {
                let rec = self.state_pending_lq[sq.tid * vlq_pt_sq + ((pj as usize) % vlq_pt_sq)];
                if rec.valid && rec.tid == sq.tid && rec.lq_pos == pj {
                    if self.echo_obligation(
                        &acct,
                        rec.tid,
                        rec.lq_pos,
                        self.c_lrq_resident
                            .try_call((rec.tid, rec.lq_pos))
                            .unwrap_or(false),
                    ) {
                        self.next_owed_set.push(OwedFreeEdge {
                            valid: true,
                            tid: rec.tid,
                            lq_pos: rec.lq_pos,
                        });
                    } else {
                        assert!(self.c_vlq_fe.try_call(VlqEntryRef {
                            tid: rec.tid,
                            pos: rec.lq_pos,
                        }).is_some(), "DEV2-S3 exactly-once: c_vlq_fe refused a payload (callee capacity below producer rate)");
                    }
                    // CA-1: Unconditional MemIQ kill compensation for squashed in-flight loads.
                    if rec.executed && !rec.completed {
                        assert!(self.ext_kill_rc.try_call((rec.cluster_id, rec.iq_local_id)).is_some(), "DEV2-S3 exactly-once: ext_kill_rc refused a payload (callee capacity below producer rate)");
                    }
                }
                pj += 1;
            }
            assert!(self.c_vsq_cancel.try_call(VsqCancelAfterReq {
                tid: sq.tid,
                boundary_rob_idx: sq.boundary_rob_idx,
                vsq_snap: sq.vsq_snap_pos,
                include: sq.include_inst,
            }).is_some(), "DEV2-S3 exactly-once: c_vsq_cancel refused a payload (callee capacity below producer rate)");
            assert!(self.c_psq_redirect.try_call(PsqRedirectCleanReq {
                tid: sq.tid,
                vsq_snap_pos: sq.vsq_snap_pos,
            }).is_some(), "DEV2-S3 exactly-once: c_psq_redirect refused a payload (callee capacity below producer rate)");
            assert!(self.c_rar_squash.try_call(RarSquashReq {
                tid: sq.tid,
                boundary_rob_idx: sq.boundary_rob_idx,
                include_inst: sq.include_inst,
            }).is_some(), "DEV2-S3 exactly-once: c_rar_squash refused a payload (callee capacity below producer rate)");
            assert!(self.c_raw_squash.try_call(RawSquashReq {
                tid: sq.tid,
                boundary_rob_idx: sq.boundary_rob_idx,
                include_inst: sq.include_inst,
            }).is_some(), "DEV2-S3 exactly-once: c_raw_squash refused a payload (callee capacity below producer rate)");
            assert!(self.c_lrq_squash.try_call(LrqSquashReq {
                tid: sq.tid,
                lq_snap: types::pure::age_key(sq.lq_snap_pos, self.lq_id_w),
                include_inst: sq.include_inst,
            }).is_some(), "DEV2-S3 exactly-once: c_lrq_squash refused a payload (callee capacity below producer rate)");
            assert!(self.c_mb_squash.try_call(MbSquashReq {
                tid: sq.tid,
                boundary_rob_idx: sq.boundary_rob_idx,
                include_inst: sq.include_inst,
            }).is_some(), "DEV2-S3 exactly-once: c_mb_squash refused a payload (callee capacity below producer rate)");
            assert!(self.c_vlsq_squash.try_call(VecSquashReq {
                tid: sq.tid,
                boundary_rob_idx: sq.boundary_rob_idx,
                include_inst: sq.include_inst,
            }).is_some(), "DEV2-S3 exactly-once: c_vlsq_squash refused a payload (callee capacity below producer rate)");
            assert!(self.c_ss_squash.try_call(SsSquashReq {
                tid: sq.tid,
                squashed_sq_idx: types::pure::age_key(sq.vsq_snap_pos, self.vsq_id_w),
                include: sq.include_inst,
            }).is_some(), "DEV2-S3 exactly-once: c_ss_squash refused a payload (callee capacity below producer rate)");
            assert!(self.c_su_squash.try_call(StoreSquashReq {
                tid: sq.tid,
                boundary_rob_idx: sq.boundary_rob_idx,
                vsq_snap_pos: sq.vsq_snap_pos,
                include_inst: sq.include_inst,
            }).is_some(), "DEV2-S3 exactly-once: c_su_squash refused a payload (callee capacity below producer rate)");
        }

        // Owed free edges fire when the echo obligation
        // clears (DEV2-S4); the LRQ edge may race it, the
        // VLQ edge set is idempotent.
        {
            let vlq_pt_owed = VLQ_SZ / NT;
            let mut ot = 0usize;
            while ot < NT {
                let start = if self.state_vlq_enq_ptr[ot] > vlq_pt_owed as u64 {
                    self.state_vlq_enq_ptr[ot] - vlq_pt_owed as u64
                } else {
                    0
                };
                let mut op = start;
                while op < self.state_vlq_enq_ptr[ot] {
                    let owed = self.state_owed_free_edge[ot * vlq_pt_owed + ((op as usize) % vlq_pt_owed)];
                    if owed.valid && owed.tid == ot && owed.lq_pos == op {
                        if !self.echo_obligation(
                            &acct,
                            ot,
                            op,
                            self.c_lrq_resident.try_call((ot, op)).unwrap_or(false),
                        ) {
                            assert!(
                                self.c_vlq_fe
                                    .try_call(VlqEntryRef { tid: ot, pos: op })
                                    .is_some(),
                                "DEV2-S4 exactly-once: owed c_vlq_fe refused a payload"
                            );
                            self.next_owed_clear.push(owed);
                        }
                    }
                    op += 1;
                }
                ot += 1;
            }
        }

        // TLBI sync, authoritative in Parent (DEV2-S4,
        // Block §6.7): sync completes when the tid holds
        // no uncommitted entry and no response echo for a
        // squashed entry stands. Retired-but-undrained
        // stores hold no NSQ holder (cmt-pass release) and
        // do not block; with nothing uncommitted, sync
        // completes without a squash.
        {
            let mut tt = 0usize;
            while tt < NT {
                if self.tlbi_pending[tt] && !self.tlbi_sync_comp_out[tt] {
                    let mut blocked = false;
                    let vlq_pt_t = VLQ_SZ / NT;
                    let vstart = if self.state_vlq_enq_ptr[tt] > vlq_pt_t as u64 {
                        self.state_vlq_enq_ptr[tt] - vlq_pt_t as u64
                    } else {
                        0
                    };
                    let mut vp = vstart;
                    while vp < self.state_vlq_enq_ptr[tt] {
                        let slot = tt * vlq_pt_t + ((vp as usize) % vlq_pt_t);
                        let rec = self.state_pending_lq[slot];
                        if rec.valid && rec.tid == tt && rec.lq_pos == vp {
                            blocked = true;
                        }
                        let owed = self.state_owed_free_edge[slot];
                        if owed.valid && owed.tid == tt && owed.lq_pos == vp {
                            blocked = true;
                        }
                        vp += 1;
                    }
                    let mut np = self.nsq_window_start(tt);
                    while np < self.state_vsq_enq_ptr[tt] {
                        let n = self.state_nsq[tt * (VSQ_SZ / NT) + ((np as usize) % (VSQ_SZ / NT))];
                        if n.valid && n.tid == tt && n.vsq_pos == np {
                            blocked = true;
                        }
                        np += 1;
                    }
                    for ins in self.pending_ins_load.iter() {
                        if ins.tid == tt {
                            blocked = true;
                        }
                    }
                    for ins in self.pending_ins_store.iter() {
                        if ins.tid == tt {
                            blocked = true;
                        }
                    }
                    let mut ti = 0usize;
                    while ti < 16 {
                        let t = acct.txns[ti];
                        if t.valid
                            && t.tid == tt
                            && ((t.echo_owed && !t.echo_landed)
                                || (t.tlb_owed && !t.tlb_landed)
                                || !t.fate_done)
                        {
                            blocked = true;
                        }
                        ti += 1;
                    }
                    let mut tj = 0usize;
                    while tj < DTLB_TRACKER_DEPTH {
                        let e = self.dtlb_tracker[tj];
                        if e.valid && e.tid == tt {
                            blocked = true;
                        }
                        tj += 1;
                    }
                    if let Some(resident) = self.c_lrq_any_resident.try_call(tt) {
                        if resident {
                            blocked = true;
                        }
                    }
                    if !blocked {
                        self.next_tlbi_sync_set.push(tt);
                    }
                }
                tt += 1;
            }
        }

        // Forward child feedback notifications to their sibling targets.
        for cw in self.fb_vsq_can_wb.iter() {
            let mut pos = [0u64; 16];
            let mut k = 0;
            while k < cw.len && k < 16 {
                pos[k] = cw.positions[k];
                k += 1;
            }
            assert!(self.c_psq_can_wb.try_call(PsqSetCanWbReq {
                tid: cw.tid,
                len: cw.len,
                positions: pos,
            }).is_some(), "DEV2-S3 exactly-once: c_psq_can_wb refused a payload (callee capacity below producer rate)");
        }
        for fr in self.fb_vsq_free.iter() {
            let mut k = 0;
            while k < fr.len {
                let it = fr.items[k];
                // Fail loud, never drop: try_call returns None
                // when the listener batch is full, and a lost
                // free edge leaks credits / stale records
                // (orders 8b/8c, VSQ pacing bounds the burst
                // to one notify batch per pass).
                assert!(
                    self.c_ss_free
                        .try_call(SsStoreKey {
                            tid: it.tid,
                            vsq_id: it.vsq_id,
                        })
                        .is_some(),
                    "Parent order 8b free_store dropped: listener not ready"
                );
                assert!(
                    self.c_psq_cancel_ret
                        .try_call(PsqUopKey {
                            tid: it.tid,
                            vsq_pos: it.pos,
                        })
                        .is_some(),
                    "Parent order 8c cancel_return dropped: listener not ready"
                );
                // W38 (DEV2-S4): VSQ entry free by drain
                // releases the AMO load half's amo_hold.
                // The pair key is the load age key; the
                // held entry bounds enq-pos to the VLQ
                // window, so the position recovers exactly.
                if it.is_atomic {
                    let enq = self.state_vlq_enq_ptr[it.tid];
                    let mask = (1u32 << self.lq_id_w) - 1;
                    let delta = types::pure::age_key(enq, self.lq_id_w)
                        .wrapping_sub(it.amo_pair_lq_idx)
                        & mask;
                    if delta > 0 && (delta as usize) <= VLQ_SZ / NT {
                        assert!(self.c_vlq_amo.try_call(VlqEntryRef {
                            tid: it.tid,
                            pos: enq - delta as u64,
                        }).is_some(), "DEV2-S4 exactly-once: c_vlq_amo refused a payload");
                    }
                }
                k += 1;
            }
        }
        for dr in self.fb_psq_uop_drained.iter() {
            let mut k = 0;
            while k < dr.len {
                assert!(self.c_vsq_drained.try_call(VsqEntryRef {
                    tid: dr.items[k].tid,
                    pos: dr.items[k].vsq_pos,
                }).is_some(), "DEV2-S3 exactly-once: c_vsq_drained refused a payload (callee capacity below producer rate)");
                k += 1;
            }
        }
        let mut any_sta_p = false;
        let mut any_def_p = false;
        for p3 in self.fb_raw_p3.iter() {
            if p3.settle_sta_pulse {
                any_sta_p = true;
            }
            if p3.settle_deferred_pulse {
                any_def_p = true;
            }
        }
        if any_sta_p || any_def_p {
            assert!(self.c_psq_settle.try_call(PsqSettlePulsesIn {
                sta_pulse: any_sta_p,
                deferred_pulse: any_def_p,
            }).is_some(), "DEV2-S3 exactly-once: c_psq_settle refused a payload (callee capacity below producer rate)");
        }
        for rt in self.fb_psq_reissue_tlb.iter() {
            if rt.valid {
                let tag = types::pure::encode_req_tag(
                    true,
                    false,
                    (rt.vsq_id as usize)
                        & 1usize
                            .wrapping_shl(self.req_tag_idx_w as u32)
                            .wrapping_sub(1),
                    self.req_tag_idx_w,
                );
                let req = DtlbTranslateReq {
                    tag,
                    vaddr: rt.vaddr,
                    tid: rt.tid,
                    cmd: rt.cmd,
                    tlb_hint: rt.tlb_hint,
                    force_virt: rt.force_virt,
                    is_sq: true,
                };
                // Dedicated retry lane: present same-cycle
                // while downstream ready and tracker room
                // hold; otherwise the 1-deep lane skid holds
                // the request (the feedback callee admitted it
                // only with the skid empty).
                if self.ext_dtlb_req.rdy()
                    && self.dtlb_admit_ok(&dtlb_delta, req, 0)
                {
                    { self.ext_dtlb_req.call(req); dtlb_delta.sent[dtlb_delta.sent_len] = req; dtlb_delta.sent_len += 1; }
                } else {
                    assert!(
                        !self.dtlb_retry_hold_valid || dtlb_delta.retry_hold_dirty,
                        "accepted store reissue lost its retry lane skid"
                    );
                    dtlb_delta.retry_hold = req;
                    dtlb_delta.retry_hold_valid = true;
                    dtlb_delta.retry_hold_dirty = true;
                }
            }
        }
        for ri in self.fb_lrq_reissue.iter() {
            let mut b = 0;
            while b < LOAD_PORTS {
                if ri.items[b].valid {
                    assert!(self.c_lu_reissue.try_call(ri.items[b]).is_some(), "DEV2-S3 exactly-once: c_lu_reissue refused a payload (callee capacity below producer rate)");
                }
                b += 1;
            }
        }
        for kl in self.fb_lrq_kill.iter() {
            if kl.len > 0 {
                assert!(self.c_lu_kill.try_call(*kl).is_some(), "DEV2-S3 exactly-once: c_lu_kill refused a payload (callee capacity below producer rate)");
            }
        }
        for fe in self.fb_lrq_fe.iter() {
            let mut k = 0;
            while k < fe.len {
                assert!(self.c_vlq_fe.try_call(VlqEntryRef {
                    tid: fe.items[k].tid,
                    pos: fe.items[k].lq_pos,
                }).is_some(), "DEV2-S3 exactly-once: c_vlq_fe refused a payload (callee capacity below producer rate)");
                k += 1;
            }
        }
        for di in self.fb_mb_dst_init.iter() {
            let mut k = 0;
            while k < di.len {
                assert!(self.c_vlq_dst_init.try_call(VlqEntryRef {
                    tid: di.items[k].tid,
                    pos: di.items[k].lq_pos,
                }).is_some(), "DEV2-S3 exactly-once: c_vlq_dst_init refused a payload (callee capacity below producer rate)");
                k += 1;
            }
        }
        for wk in self.fb_ss_wakeup.iter() {
            assert!(self.c_lrq_mdp.try_call(*wk).is_some(), "DEV2-S3 exactly-once: c_lrq_mdp refused a payload (callee capacity below producer rate)");
        }
        for tr in self.fb_dtlb_res.iter() {
            if dtlb_delta.res_len < DTLB_PORTS {
                dtlb_delta.res[dtlb_delta.res_len] = (tr.is_sq, tr.tlb_hint, tr.tag);
                dtlb_delta.res_len += 1;
            }
            if !tr.is_sq {
                assert!(self.c_lu_tlb_res.try_call(*tr).is_some(), "DEV2-S3 exactly-once: c_lu_tlb_res refused a payload (callee capacity below producer rate)");
                // A direct-lane result is always final (no miss
                // arm: a walk answers in the same result, fault
                // included), so every load result wakes its LRQ
                // entry. The wake rides the batched accounting
                // queue drained below, never a second direct
                // call: the LRQ wake input is single-set.
                // A reissue pass names its LRQ entry with the
                // hint bit set; the wake keys on the bare entry.
                let wake_hint = if tr.tlb_hint & (1u32 << 12) != 0 {
                    (tr.tlb_hint & 0xFFF) as usize
                } else {
                    tr.tlb_hint as usize
                };
                self.acct_push_wake(&mut acct, wake_hint, tr.fault);
            } else {
                assert!(self.c_su_tlb_res.try_call(*tr).is_some(), "DEV2-S3 exactly-once: c_su_tlb_res refused a payload (callee capacity below producer rate)");
                assert!(self.c_psq_tlb_resp.try_call(PsqTlbRespIn {
                    tlb_hint: tr.tlb_hint,
                    line_paddr: tr.paddr,
                    memory_type: tr.memory_type,
                    fault: tr.fault.fault_valid,
                    nack: tr.nack,
                }).is_some(), "DEV2-S3 exactly-once: c_psq_tlb_resp refused a payload (callee capacity below producer rate)");
            }
        }

        // Forward external execute & D-Cache responses to LoadUnit / StoreUnit / PSQ.
        for ex in self.pending_exec_load.iter() {
            let mut ex_fwd = *ex;
            if ex_fwd.valid && ex_fwd.tid < NT {
                let mut pj = 0usize;
                while pj < VLQ_SZ {
                    let rec = self.state_pending_lq[pj];
                    if rec.valid && rec.tid == ex_fwd.tid && rec.lq_pos == ex_fwd.lq_pos {
                        // Dispatch-latched ordering marks are
                        // authoritative (Parent section 3.7);
                        // the s2 gate compares frontiers and
                        // ss_dep liveness itself.
                        ex_fwd.aq_class = rec.aq_class;
                        ex_fwd.aq_ref_valid = rec.aq_ref_valid;
                        ex_fwd.aq_ref_lq_idx = rec.aq_ref_lq_idx;
                        ex_fwd.amo_sq_phys_idx = rec.amo_sq_phys_idx;
                        ex_fwd.amo_std_done = rec.amo_std_done;
                        if rec.ss_dep_valid {
                            ex_fwd.ss_dep_valid = true;
                            ex_fwd.ss_dep_sq_idx = rec.ss_dep_sq_idx;
                            ex_fwd.ss_dep_strict = rec.ss_dep_strict;
                            let pos = types::pure::pos_for_age_key(
                                self.state_vsq_enq_ptr[ex_fwd.tid],
                                rec.ss_dep_sq_idx,
                                self.vsq_id_w,
                            );
                            ex_fwd.ss_dep_live = self.c_vsq_entry_live.call(VsqEntryRef {
                                tid: ex_fwd.tid,
                                pos,
                            });
                        }
                        break;
                    }
                    pj = pj.wrapping_add(1);
                }
            }
            assert!(self.c_lu_exec.try_call(ex_fwd).is_some(), "DEV2-S3 exactly-once: c_lu_exec refused a payload (callee capacity below producer rate)");
        }
        // W46 delivery: drain the retention queue at the
        // MergeBuffer batch rate (4/cycle). Only successful
        // calls pop; the rest stay queued for later cycles, so
        // no free is lost to a discarded try_call.
        {
            let mut delivered = 0usize;
            while delivered < 4 && delivered < self.state_fs_free_q_len {
                let idx = (self.state_fs_free_q_head + delivered) % VLQ_SZ;
                if self.c_mb_fs_free.try_call(self.state_fs_free_q[idx]).is_some() {
                    delivered += 1;
                } else {
                    break;
                }
            }
            self.next_fs_free_delivered.set(delivered);
        }
        // DEV-S5c: forward the vector load lane skid (or a
        // same-cycle arrival when the skid is empty, preserving
        // intake latency) only when LoadUnit accepts; otherwise
        // the valid is held in the skid. A same-cycle squash
        // covering the held valid suppresses the forward and
        // commit kills it. Context/free fire exactly once, on
        // the accepted forward.
        {
            let from_skid = self.state_vec_ld_skid.valid;
            let src = if from_skid {
                Some(self.state_vec_ld_skid)
            } else if self.pending_exec_vec_load.valid() {
                Some(self.pending_exec_vec_load.peek())
            } else {
                None
            };
            if let Some(mut v) = src {
                let squashed = self.pending_squash.valid() && {
                    let sq = self.pending_squash.peek();
                    v.tid == sq.tid
                        && (v.lq_pos >= sq.lq_snap_pos
                            || if sq.include_inst {
                                types::pure::is_not_before(
                                    v.rob_idx,
                                    sq.boundary_rob_idx,
                                    self.rob_id_w,
                                )
                            } else {
                                types::pure::is_after(v.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                            })
                };
                {
                    let mut j = 0;
                    while j < VLQ_SZ {
                        let rec = self.state_pending_lq[j];
                        if rec.valid && rec.tid == v.tid && rec.lq_idx == v.lq_idx {
                            if v.mb_index == MB_IDX_NONE {
                                v.mb_index = rec.mb_index;
                            }
                            // Per-uop ordering marks for the
                            // generation gate (Block 3.6).
                            v.strictly_ordered = rec.strictly_ordered;
                            v.aq_class = rec.aq_class;
                            v.aq_ref_valid = rec.aq_ref_valid;
                            v.aq_ref_lq_idx = rec.aq_ref_lq_idx;
                            if rec.ss_dep_valid {
                                v.ss_dep_valid = true;
                                v.ss_dep_sq_idx = rec.ss_dep_sq_idx;
                                v.ss_dep_strict = rec.ss_dep_strict;
                                let pos = types::pure::pos_for_age_key(
                                    self.state_vsq_enq_ptr[v.tid],
                                    rec.ss_dep_sq_idx,
                                    self.vsq_id_w,
                                );
                                v.ss_dep_live =
                                    self.c_vsq_entry_live.call(VsqEntryRef { tid: v.tid, pos });
                            }
                            break;
                        }
                        j = j.wrapping_add(1);
                    }
                }
                if !squashed
                    && v.mb_index != MB_IDX_NONE
                    && self.c_lu_exec_vec.try_call(v).is_some()
                {
                    assert!(self.c_mb_ctx.try_call(MbExecContextReq {
                        tid: v.tid,
                        mb_index: v.mb_index,
                        vma_mask: v.vma_mask,
                        vl: v.vl,
                        vstart: v.vstart,
                        override_vl_vstart: false,
                    }).is_some(), "DEV2-S3 exactly-once: c_mb_ctx refused a payload (callee capacity below producer rate)");
                    assert!(self.c_vlsq_fl.try_call(VecFreeLoadReq {
                        tid: v.tid,
                        entry_id: v.lq_idx,
                        uop_idx: v.uop_idx,
                    }).is_some(), "DEV2-S3 exactly-once: c_vlsq_fl refused a payload (callee capacity below producer rate)");
                    self.next_vec_ld_forwarded.set((
                        from_skid,
                        v.tid,
                        v.lq_pos,
                        v.cluster_id,
                        v.iq_local_id,
                    ));
                }
            }
        }
        for sta in self.pending_exec_sta.iter() {
            assert!(self.c_su_sta.try_call(*sta).is_some(), "DEV2-S3 exactly-once: c_su_sta refused a payload (callee capacity below producer rate)");
        }
        // DEV-S5c: vector store lane skid, same form as load.
        {
            let from_skid = self.state_vec_st_skid.valid;
            let src = if from_skid {
                Some(self.state_vec_st_skid)
            } else if self.pending_exec_vec_sta.valid() {
                Some(self.pending_exec_vec_sta.peek())
            } else {
                None
            };
            if let Some(v) = src {
                let squashed = self.pending_squash.valid() && {
                    let sq = self.pending_squash.peek();
                    v.tid == sq.tid
                        && (v.vsq_pos >= sq.vsq_snap_pos
                            || if sq.include_inst {
                                types::pure::is_not_before(
                                    v.rob_idx,
                                    sq.boundary_rob_idx,
                                    self.rob_id_w,
                                )
                            } else {
                                types::pure::is_after(v.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                            })
                };
                if !squashed && self.c_su_sta_vec.try_call(v).is_some() {
                    self.next_vec_st_forwarded.set(from_skid);
                }
            }
        }
        let mut replay_search_fired = false;
        let mut replay_retreat_valid = false;
        let mut replay_retreat_tid = 0usize;
        let mut replay_retreat_pos = 0u64;
        for std in self.pending_exec_std.iter() {
            assert!(self.c_su_std.try_call(*std).is_some(), "DEV2-S3 exactly-once: c_su_std refused a payload (callee capacity below producer rate)");
            if std.valid && std.is_vec {
                // Park-first on a null/partial chain (StoreUnit
                // §3.5 #2): completeness, not sta_done alone.
                let chain_complete =
                    self.c_psq_is_chain_complete.call((std.tid, std.vsq_pos));
                // One authoritative vse data route (StoreUnit
                // section 3.5 #2/#3): per-cflow CFLOW writes
                // gated by delivered_mask on a complete
                // chain; the park form only converts STD-
                // before-STA and marks no bit at accept --
                // each write_addr park consumption marks its
                // cflow bit. Once per cflow by the mask.
                let (_has_vstd, _vs_val, delivered_mask, expected_mask, _sd, _reuse) = self
                    .c_su_vstd
                    .call((std.tid, std.vsq_id, std.uop_idx, std.vsq_pos));
                let form = if chain_complete { WD_FORM_CFLOW } else { WD_FORM_PARK };
                let mut nacked = false;
                if expected_mask != 0 && delivered_mask & expected_mask == expected_mask {
                    // Re-STD after per-cflow delivery: no
                    // overwrite; only the sta_done free gate.
                    if chain_complete {
                        assert!(self.c_su_vstd_delivered.try_call(VstdDeliveredReq {
                            tid: std.tid,
                            vsq_id: std.vsq_id,
                            uop_idx: std.uop_idx,
                            vsq_pos: std.vsq_pos,
                            mask: 0,
                            sta_done: true,
                            reuse_bank_to_elem: 0,
                            reuse_valid: false,
                        }).is_some(), "DEV2-S3 exactly-once: c_su_vstd_delivered refused a payload (callee capacity below producer rate)");
                    }
                } else if chain_complete {
                    let chain = self.c_psq_chain.call((std.tid, std.vsq_pos));
                    let mut chain_bits = 0u16;
                    let mut ci = 0usize;
                    while ci < chain.len {
                        let bit = 1u16.wrapping_shl(ci as u32);
                        chain_bits |= bit;
                        if delivered_mask & bit == 0 {
                            let item = chain.items[ci];
                            // CFLOW beat is bank-placed by the
                            // caller (bank_to_reg routing).
                            let mut beat_data = [0u8; VLENB];
                            let mut blanes = 0u16;
                            let mut b = 0usize;
                            while b < VLENB {
                                if item.bank_map[b].present {
                                    let rb = (item.bank_to_reg[b] as usize) & (VLENB - 1);
                                    beat_data[b] = std.vec_value[rb];
                                    blanes |= 1u16.wrapping_shl(b as u32);
                                }
                                b += 1;
                            }
                            let n = self.c_psq_wdata.call(PsqWriteDataReq {
                                tid: std.tid,
                                form: WD_FORM_CFLOW,
                                entry_or_vsq: item.ps_idx,
                                vsq_id: std.vsq_id,
                                vsq_pos: std.vsq_pos,
                                alloc_gen: item.alloc_gen,
                                byte_lanes: blanes,
                                data: beat_data,
                                sc_outcome: 0,
                                amo_is_capture: false,
                                cbo_zero: false,
                            is_vec_park: false,
                            });
                            if n {
                                nacked = true;
                            }
                        }
                        ci += 1;
                    }
                    if !nacked {
                        assert!(self.c_su_vstd_delivered.try_call(VstdDeliveredReq {
                            tid: std.tid,
                            vsq_id: std.vsq_id,
                            uop_idx: std.uop_idx,
                            vsq_pos: std.vsq_pos,
                            mask: chain_bits,
                            sta_done: true,
                            reuse_bank_to_elem: 0,
                            reuse_valid: false,
                        }).is_some(), "DEV2-S3 exactly-once: c_su_vstd_delivered refused a payload (callee capacity below producer rate)");
                    }
                } else {
                    nacked = self.c_psq_wdata.call(PsqWriteDataReq {
                        tid: std.tid,
                        form: WD_FORM_PARK,
                        entry_or_vsq: std.vsq_pos as usize,
                        vsq_id: std.vsq_id,
                        vsq_pos: std.vsq_pos,
                        alloc_gen: 0,
                        byte_lanes: 0xFFFF,
                        data: std.vec_value,
                        sc_outcome: 0,
                        amo_is_capture: false,
                        cbo_zero: false,
                            is_vec_park: false,
                    });
                }
                if nacked && form == WD_FORM_PARK && !replay_search_fired {
                    let rsr = self.c_psq_replay_search.call(PsqReplaySearchReq {
                        tid: std.tid,
                        waiting_vsq_pos: std.vsq_pos,
                        waiting_vsq_id: std.vsq_id,
                        from_park: true,
                    });
                    replay_search_fired = true;
                    let target_pos = if rsr.found { rsr.victim_vsq_pos } else { std.vsq_pos };
                    replay_retreat_valid = true;
                    replay_retreat_tid = std.tid;
                    replay_retreat_pos = target_pos;
                    self.next_nsq_park.push((std.tid, target_pos));
                    if rsr.found {
                        assert!(self.ext_store_replay.try_call((std.tid, std.vsq_pos, false)).is_some(), "DEV2-S3 exactly-once: ext_store_replay refused a payload (callee capacity below producer rate)");
                    }
                }
                // Delivery-done needs sta_acked (VectorLSQ §3.3
                // #3); on a partial chain the last-cflow STA arm
                // below fires it when the VStd record is present.
                if chain_complete {
                    assert!(self.c_vlsq_sdd.try_call(VecStoreDeliveryDoneReq {
                        tid: std.tid,
                        uop_id: UopId {
                            entry_id: std.vsq_id,
                            uop_idx: std.uop_idx,
                        },
                    }).is_some(), "DEV2-S3 exactly-once: c_vlsq_sdd refused a payload (callee capacity below producer rate)");
                }
            } else if std.valid && !std.is_vec {
                // Scalar STD -> PSQ scatter on a complete chain, or
                // WD_FORM_PARK on a null/partial chain (StoreUnit
                // §3.3 #1 park-first; G1-STD / B-7).
                let chain_complete = self.c_psq_is_chain_complete.call((std.tid, std.vsq_pos));
                let form = if chain_complete {
                    WD_FORM_CFLOW
                } else {
                    WD_FORM_PARK
                };
                // AMO rs2 capture identity: a pending AMO
                // load half paired to this STD (same
                // identity as amo_std_done).
                let mut amo_capture = false;
                {
                    let mut pj = 0usize;
                    while pj < VLQ_SZ {
                        let rec = self.state_pending_lq[pj];
                        if rec.valid && rec.tid == std.tid && rec.amo_sq_phys_idx == std.vsq_id {
                            amo_capture = true;
                            break;
                        }
                        pj = pj.wrapping_add(1);
                    }
                }
                let mut sc_bytes = [0u8; VLENB];
                let mut bi = 0usize;
                while bi < 8 {
                    sc_bytes[bi] = (std.scalar_data.wrapping_shr((bi as u32) * 8) & 0xFF) as u8;
                    bi = bi.wrapping_add(1);
                }
                let nacked = if chain_complete {
                    // Per-cflow route (StoreUnit section 3.5
                    // #2): one CFLOW write per chain node.
                    let chain = self.c_psq_chain.call((std.tid, std.vsq_pos));
                    let mut any_nack = false;
                    let mut ci = 0usize;
                    while ci < chain.len {
                        let item = chain.items[ci];
                        let mut beat_data = [0u8; VLENB];
                        let mut blanes = 0u16;
                        let mut b = 0usize;
                        while b < VLENB {
                            if item.bank_map[b].present {
                                let rb = (item.bank_to_reg[b] as usize) & 7;
                                beat_data[b] = sc_bytes[rb];
                                blanes |= 1u16.wrapping_shl(b as u32);
                            }
                            b += 1;
                        }
                        let n = self.c_psq_wdata.call(PsqWriteDataReq {
                            tid: std.tid,
                            form: WD_FORM_CFLOW,
                            entry_or_vsq: item.ps_idx,
                            vsq_id: std.vsq_id,
                            vsq_pos: std.vsq_pos,
                            alloc_gen: item.alloc_gen,
                            byte_lanes: blanes,
                            data: beat_data,
                            sc_outcome: 0,
                            amo_is_capture: amo_capture,
                            cbo_zero: std.cbo_zero,
                            is_vec_park: false,
                        });
                        if n {
                            any_nack = true;
                        }
                        ci += 1;
                    }
                    any_nack
                } else {
                    self.c_psq_wdata.call(PsqWriteDataReq {
                        tid: std.tid,
                        form,
                        entry_or_vsq: std.vsq_pos as usize,
                        vsq_id: std.vsq_id,
                        vsq_pos: std.vsq_pos,
                        alloc_gen: 0,
                        byte_lanes: 0x00FF,
                        data: sc_bytes,
                        sc_outcome: 0,
                        amo_is_capture: amo_capture,
                        cbo_zero: std.cbo_zero,
                            is_vec_park: false,
                    })
                };
                if !nacked {
                    // AMO STD accept mark (Parent §3.7): the
                    // pending record whose amo_sq_phys_idx
                    // matches takes amo_std_done in commit.
                    self.next_amo_std_done.push((std.tid, std.vsq_id));
                    assert!(self.c_lu_amo_std.try_call((std.tid, std.vsq_id)).is_some(), "DEV2-S3 exactly-once: c_lu_amo_std refused a payload (callee capacity below producer rate)");
                    assert!(self.c_lrq_amo_std.try_call((std.tid, std.vsq_id)).is_some(), "DEV2-S3 exactly-once: c_lrq_amo_std refused a payload (callee capacity below producer rate)");
                }
                if nacked && form == WD_FORM_PARK && !replay_search_fired {
                    let rsr = self.c_psq_replay_search.call(PsqReplaySearchReq {
                        tid: std.tid,
                        waiting_vsq_pos: std.vsq_pos,
                        waiting_vsq_id: std.vsq_id,
                        from_park: true,
                    });
                    replay_search_fired = true;
                    let target_pos = if rsr.found { rsr.victim_vsq_pos } else { std.vsq_pos };
                    replay_retreat_valid = true;
                    replay_retreat_tid = std.tid;
                    replay_retreat_pos = target_pos;
                    self.next_nsq_park.push((std.tid, target_pos));
                    if rsr.found {
                        assert!(self.ext_store_replay.try_call((std.tid, std.vsq_pos, false)).is_some(), "DEV2-S3 exactly-once: ext_store_replay refused a payload (callee capacity below producer rate)");
                    }
                }
            }
        }

        // Batch VSQ set_executed notifications from zero-participation + STA s1 lanes into one call.
        let mut vsq_exec_items = [VSQ_EXEC_ITEM_EMPTY; VSQ_EXEC_MAX];
        let mut vsq_exec_cnt = 0usize;
        let mut vsq_exec_tid = 0usize;

        // S2: Non-speculative release (Parent §3.3): route ROB-head release to VSQ placeholder / SC / LoadUnit.
        for (ns_tid, ns_rob) in self.pending_non_spec.iter() {
            assert!(self.c_lu_non_spec.try_call((*ns_tid, *ns_rob)).is_some(), "DEV2-S3 exactly-once: c_lu_non_spec refused a payload (callee capacity below producer rate)");
            let vq = self.c_vsq_find_rob.call((*ns_tid, *ns_rob));
            if vq.found {
                if vq.barrier && !vq.barrier_processed {
                    assert!(self.c_vsq_barrier_proc.try_call(VsqEntryRef {
                        tid: *ns_tid,
                        pos: vq.pos,
                    }).is_some(), "DEV2-S3 exactly-once: c_vsq_barrier_proc refused a payload (callee capacity below producer rate)");
                } else if vq.is_sc && !vq.sc_verdict_pending && !vq.executed {
                    assert!(self.c_vsq_sc_pend_set.try_call(VsqEntryRef {
                        tid: *ns_tid,
                        pos: vq.pos,
                    }).is_some(), "DEV2-S3 exactly-once: c_vsq_sc_pend_set refused a payload (callee capacity below producer rate)");
                }
            }
        }

        // S2: Poll StoreUnit AMO RMW result -> PSQ resolution write_data + VSQ set_executed (StoreUnit §3.3 #3).
        let amo_r = self.c_su_amo_res.call(());
        if amo_r.valid {
            let mut beat = [0u8; VLENB];
            let mut blanes = 0u16;
            let n = if amo_r.size > 8 { 8usize } else { amo_r.size as usize };
            let mut bi = 0usize;
            while bi < n {
                let bk = (amo_r.line_off + bi) % VLENB;
                beat[bk] = (amo_r.value.wrapping_shr((bi as u32) * 8) & 0xFF) as u8;
                blanes |= 1u16.wrapping_shl(bk as u32);
                bi = bi.wrapping_add(1);
            }
            assert!(self.c_psq_wdata.try_call(PsqWriteDataReq {
                tid: amo_r.tid,
                form: WD_FORM_CFLOW,
                entry_or_vsq: amo_r.ps_idx,
                vsq_id: amo_r.vsq_id,
                vsq_pos: amo_r.vsq_pos,
                alloc_gen: amo_r.alloc_gen,
                byte_lanes: blanes,
                data: beat,
                sc_outcome: 0,
                amo_is_capture: false,
                cbo_zero: false,
                            is_vec_park: false,
            }).is_some(), "DEV2-S3 exactly-once: c_psq_wdata refused a payload (callee capacity below producer rate)");
            if vsq_exec_cnt < VSQ_EXEC_MAX {
                vsq_exec_tid = amo_r.tid;
                vsq_exec_items[vsq_exec_cnt] = VsqExecItem {
                    tid: amo_r.tid,
                    pos: amo_r.vsq_pos,
                    uop_idx: 0,
                    zero_participation: false,
                    fault: VSQ_FAULT_NONE,
                };
                vsq_exec_cnt = vsq_exec_cnt.wrapping_add(1);
            }
        }

        // S2: Poll cacheable / NC SC verdict (StoreUnit §3.4 #2, Parent §3.3).
        let mut sc_t = 0usize;
        while sc_t < NT {
            let sc = self.c_vsq_sc_pend.call(sc_t);
            if sc.found {
                let pi = self.c_psq_uop_info.call((sc_t, sc.pos));
                if pi.valid && pi.addr_valid {
                    let ev = self.c_su_eval_sc.call(ScPollReq {
                        tid: sc_t,
                        paddr: pi.line_paddr,
                        memory_type: pi.memory_type,
                        rob_idx: sc.rob_idx,
                    });
                    if ev.is_cacheable {
                        assert!(self.c_psq_wdata.try_call(PsqWriteDataReq {
                            tid: sc_t,
                            form: WD_FORM_RESOLVE,
                            entry_or_vsq: pi.ps_idx,
                            vsq_id: sc.vsq_id,
                            vsq_pos: sc.pos,
                            alloc_gen: pi.alloc_gen,
                            byte_lanes: 0,
                            data: [0; VLENB],
                            sc_outcome: ev.sc_outcome,
                            amo_is_capture: false,
                            cbo_zero: false,
                            is_vec_park: false,
                        }).is_some(), "DEV2-S3 exactly-once: c_psq_wdata refused a payload (callee capacity below producer rate)");
                        assert!(self.c_su_clear_rsv.try_call(sc_t).is_some(), "DEV2-S3 exactly-once: c_su_clear_rsv refused a payload (callee capacity below producer rate)");
                        assert!(self.c_vsq_sc_pend_clr.try_call(VsqEntryRef {
                            tid: sc_t,
                            pos: sc.pos,
                        }).is_some(), "DEV2-S3 exactly-once: c_vsq_sc_pend_clr refused a payload (callee capacity below producer rate)");
                        if vsq_exec_cnt < VSQ_EXEC_MAX {
                            vsq_exec_tid = sc_t;
                            vsq_exec_items[vsq_exec_cnt] = VsqExecItem {
                                tid: sc_t,
                                pos: sc.pos,
                                uop_idx: 0,
                                zero_participation: false,
                                fault: VSQ_FAULT_NONE,
                            };
                            vsq_exec_cnt = vsq_exec_cnt.wrapping_add(1);
                        }
                        assert!(self.ext_scalar_resp.try_call(ParentScalarRespOut {
                            valid: true,
                            tid: sc_t,
                            rob_idx: sc.rob_idx,
                            dest_phys_reg: sc.dest_phys_reg,
                            data: ev.rd_val as u64,
                            fault: FAULT_NONE,
                            cluster_id: sc.cluster_id,
                            iq_local_id: sc.iq_local_id,
                            is_store: true,
                            is_sc: true,
                        }).is_some(), "DEV2-S3 exactly-once: ext_scalar_resp refused a payload (callee capacity below producer rate)");
                    } else if !sc.executed && vsq_exec_cnt < VSQ_EXEC_MAX {
                        // NC SC: fire set_executed once; verdict lands asynchronously on fb_psq_ncsc.
                        vsq_exec_tid = sc_t;
                        vsq_exec_items[vsq_exec_cnt] = VsqExecItem {
                            tid: sc_t,
                            pos: sc.pos,
                            uop_idx: 0,
                            zero_participation: false,
                            fault: VSQ_FAULT_NONE,
                        };
                        vsq_exec_cnt = vsq_exec_cnt.wrapping_add(1);
                    }
                }
            }
            sc_t = sc_t.wrapping_add(1);
        }
        // S2: NC SC asynchronous verdict delivery (W42).
        for nc in self.fb_psq_ncsc.iter() {
            if nc.valid {
                // NC SC Comp clears excl_in_flight (W41).
                if nc.tid < NT && self.excl_in_flight[nc.tid] {
                    self.next_excl_clear.push(nc.tid);
                    self.next_excl_lu_clear.push(nc.tid);
                }
                let sc = self.c_vsq_sc_pend.call(nc.tid);
                if sc.found && sc.pos == nc.vsq_pos {
                    // Dest-release hold (StoreUnit section
                    // 3.4 #2, W48): a marked held dest pushes
                    // to Commit at the async verdict.
                    if sc.dest_release_pending {
                        assert!(self.ext_dest_release_push.try_call((
                            nc.tid,
                            sc.dest_phys_reg,
                        )).is_some(), "DEV2-S3 exactly-once: ext_dest_release_push refused a payload (callee capacity below producer rate)");
                    }
                    assert!(self.c_vsq_sc_pend_clr.try_call(VsqEntryRef {
                        tid: nc.tid,
                        pos: nc.vsq_pos,
                    }).is_some(), "DEV2-S3 exactly-once: c_vsq_sc_pend_clr refused a payload (callee capacity below producer rate)");
                    assert!(self.ext_scalar_resp.try_call(ParentScalarRespOut {
                        valid: true,
                        tid: nc.tid,
                        rob_idx: sc.rob_idx,
                        dest_phys_reg: sc.dest_phys_reg,
                        data: if nc.exok { 0 } else { 1 },
                        fault: FAULT_NONE,
                        cluster_id: sc.cluster_id,
                        iq_local_id: sc.iq_local_id,
                        is_store: true,
                        is_sc: true,
                    }).is_some(), "DEV2-S3 exactly-once: ext_scalar_resp refused a payload (callee capacity below producer rate)");
                }
            }
        }

        // Poll StoreUnit zero-participation vector store completions (StoreUnit §3.1a, W19b).
        let zp = self.c_su_zero_part.call(());
        if zp.valid {
            assert!(self.c_psq_zero_part.try_call(PsqUopKey {
                tid: zp.tid,
                vsq_pos: zp.vsq_pos,
            }).is_some(), "DEV2-S3 exactly-once: c_psq_zero_part refused a payload (callee capacity below producer rate)");
            if vsq_exec_cnt < VSQ_EXEC_MAX {
                vsq_exec_tid = zp.tid;
                vsq_exec_items[vsq_exec_cnt] = VsqExecItem {
                    tid: zp.tid,
                    pos: zp.vsq_pos,
                    uop_idx: zp.uop_id.uop_idx,
                    zero_participation: true,
                    fault: VSQ_FAULT_NONE,
                };
                vsq_exec_cnt = vsq_exec_cnt.wrapping_add(1);
            }
            assert!(self.c_vlsq_sdd.try_call(VecStoreDeliveryDoneReq {
                tid: zp.tid,
                uop_id: zp.uop_id,
            }).is_some(), "DEV2-S3 exactly-once: c_vlsq_sdd refused a payload (callee capacity below producer rate)");
        }

        // Poll StoreUnit STA s1 lanes -> PSQ write_addr + W4 site-1 RAW / StoreSet (+ VStd / VSQ set_executed).
        let mut sta_raw_slots = [RAW_STORE_SLOT_EMPTY; P0_SLOTS];
        let mut sta_raw_cnt = 0usize;
        let mut ss_ready_marks = [SS_ADDR_READY_ITEM_EMPTY; DEPENDENT_BROADCAST_WIDTH];
        let mut ss_ready_cnt = 0usize;
        let mut s_lane = 0usize;
        while s_lane < STA_LANES {
            let st = self.c_su_sta_s1.call(s_lane);
            if st.valid {
                let wr = self.c_psq_waddr.call(PsqWriteAddrReq {
                    tid: st.tid,
                    vsq_id: st.vsq_id,
                    vsq_pos: st.vsq_pos,
                    ns_ls_elem: st.ns_ls_elem,
                    ps_ls_elem: st.ps_ls_elem,
                    is_release_call: st.is_release_call,
                    vaddr: st.vaddr,
                    line_paddr: st.line_paddr,
                    bank_map: st.bank_map,
                    bank_to_reg: st.bank_to_reg,
                    elem_set: st.elem_set,
                    bank_to_elem: st.bank_to_elem,
                    size: st.size,
                    memory_type: st.memory_type,
                    has_exception: st.fault.fault_valid,
                    nack: st.nack,
                    cbo_class: st.cbo_class,
                    is_sc: st.is_sc,
                    is_atom_w: st.is_atomic,
                    force_virt: st.force_virt,
                    priv_mode: st.priv_mode,
                    may_duplicate: false,
                });
                if !wr.ok && wr.free_list_empty && !replay_search_fired {
                    let rsr = self.c_psq_replay_search.call(PsqReplaySearchReq {
                        tid: st.tid,
                        waiting_vsq_pos: st.vsq_pos,
                        waiting_vsq_id: st.vsq_id,
                        from_park: false,
                    });
                    replay_search_fired = true;
                    let target_pos = if rsr.found { rsr.victim_vsq_pos } else { st.vsq_pos };
                    replay_retreat_valid = true;
                    replay_retreat_tid = st.tid;
                    replay_retreat_pos = target_pos;
                    self.next_nsq_park.push((st.tid, target_pos));
                    if rsr.found {
                        assert!(self.ext_store_replay.try_call((st.tid, st.vsq_pos, false)).is_some(), "DEV2-S3 exactly-once: ext_store_replay refused a payload (callee capacity below producer rate)");
                    }
                }
                if wr.ok && !st.fault.fault_valid && !st.nack {
                    // G0-W4 site-1: RAW::store_addr_writeback (per-cflow) + StoreSet::mark_store_addr_ready (per-uop).
                    if sta_raw_cnt < P0_SLOTS {
                        sta_raw_slots[sta_raw_cnt] = RawStoreSlot {
                            valid: true,
                            tid: st.tid,
                            vsq_id: st.vsq_id,
                            paddr: st.line_paddr,
                            byte_present: if st.cbo_class != crate::cl::types::CBO_NONE
                                && st.cbo_class != crate::cl::types::CBO_ZERO
                            {
                                u64::MAX
                            } else {
                                types::pure::expand_bank_map_to_line_mask(&st.bank_map)
                            },
                            channel: RAW_CHAN_STA,
                        };
                        sta_raw_cnt = sta_raw_cnt.wrapping_add(1);
                    }
                    if st.is_last_cflow && ss_ready_cnt < DEPENDENT_BROADCAST_WIDTH {
                        ss_ready_marks[ss_ready_cnt] = SsAddrReadyItem {
                            tid: st.tid,
                            vsq_id: st.vsq_id,
                        };
                        ss_ready_cnt = ss_ready_cnt.wrapping_add(1);
                    }
                }
                if !st.is_vec && wr.ok {
                    // Scalar STA s1 -> VSQ::set_executed (W19) + ext_scalar_resp (G2-STA-VSQ).
                    if (st.is_last_cflow || st.fault.fault_valid) && !st.nack {
                        if (!st.is_sc && !st.is_atomic) || st.fault.fault_valid {
                            if vsq_exec_cnt < VSQ_EXEC_MAX {
                                vsq_exec_tid = st.tid;
                                vsq_exec_items[vsq_exec_cnt] = VsqExecItem {
                                    tid: st.tid,
                                    pos: st.vsq_pos,
                                    uop_idx: 0,
                                    zero_participation: false,
                                    fault: VsqFaultRec {
                                        valid: st.fault.fault_valid,
                                        elem: 0,
                                        fault_info: st.fault,
                                    },
                                };
                                vsq_exec_cnt = vsq_exec_cnt.wrapping_add(1);
                            }
                            assert!(self.ext_scalar_resp.try_call(ParentScalarRespOut {
                                valid: true,
                                tid: st.tid,
                                rob_idx: st.rob_idx,
                                dest_phys_reg: 0,
                                data: 0,
                                fault: st.fault,
                                cluster_id: st.cluster_id,
                                iq_local_id: st.iq_local_id,
                                is_store: true,
                                is_sc: st.is_sc,
                            }).is_some(), "DEV2-S3 exactly-once: ext_scalar_resp refused a payload (callee capacity below producer rate)");
                        }
                    }
                } else if st.is_vec && wr.ok {
                    let (has_vstd, vs_val, delivered_mask, _exp, _sd, _reuse) = self
                        .c_su_vstd
                        .call((st.tid, st.vsq_id, st.uop_idx, st.vsq_pos));
                    let cflow_bit: u16 = 1u16.wrapping_shl(st.cflow_idx as u32);
                    if wr.park_reused {
                        // Park consumption delivered this
                        // cflow (StoreUnit section 3.5 #2);
                        // elem_set returns to the VStd record.
                        assert!(self.c_su_vstd_delivered.try_call(VstdDeliveredReq {
                            tid: st.tid,
                            vsq_id: st.vsq_id,
                            uop_idx: st.uop_idx,
                            vsq_pos: st.vsq_pos,
                            mask: cflow_bit,
                            sta_done: false,
                            reuse_bank_to_elem: wr.reuse_bank_to_elem,
                            reuse_valid: true,
                        }).is_some(), "DEV2-S3 exactly-once: c_su_vstd_delivered refused a payload (callee capacity below producer rate)");
                    } else if has_vstd && (delivered_mask & cflow_bit) == 0 {
                        let mut beat_data = [0u8; VLENB];
                        let mut blanes = 0u16;
                        let mut b = 0usize;
                        while b < VLENB {
                            if st.bank_map[b].present {
                                let rb = (st.bank_to_reg[b] as usize) & (VLENB - 1);
                                beat_data[b] = vs_val[rb];
                                blanes |= 1u16.wrapping_shl(b as u32);
                            }
                            b = b.wrapping_add(1);
                        }
                        assert!(self.c_psq_wdata.try_call(PsqWriteDataReq {
                            tid: st.tid,
                            form: WD_FORM_CFLOW,
                            entry_or_vsq: wr.ps_idx as usize,
                            vsq_id: st.vsq_id,
                            vsq_pos: st.vsq_pos,
                            alloc_gen: wr.alloc_gen,
                            byte_lanes: blanes,
                            data: beat_data,
                            sc_outcome: 0,
                            amo_is_capture: false,
                            cbo_zero: false,
                            is_vec_park: false,
                        }).is_some(), "DEV2-S3 exactly-once: c_psq_wdata refused a payload (callee capacity below producer rate)");
                        assert!(self.c_su_vstd_delivered.try_call(VstdDeliveredReq {
                            tid: st.tid,
                            vsq_id: st.vsq_id,
                            uop_idx: st.uop_idx,
                            vsq_pos: st.vsq_pos,
                            mask: cflow_bit,
                            sta_done: false,
                            reuse_bank_to_elem: 0,
                            reuse_valid: false,
                        }).is_some(), "DEV2-S3 exactly-once: c_su_vstd_delivered refused a payload (callee capacity below producer rate)");
                    }
                    if st.is_last_cflow && !st.nack {
                        // Smallest-element fault_latch wins
                        // over the last cflow fault (StoreUnit
                        // section 3.4 #1).
                        let (latch_valid, latch_elem, latch_fault) =
                            self.c_su_fault_latch.call((st.tid, st.vsq_pos));
                        let (f_valid, f_elem, f_info) = if latch_valid
                            && (!st.fault.fault_valid || latch_elem <= st.fault_elem)
                        {
                            (true, latch_elem, latch_fault)
                        } else {
                            (st.fault.fault_valid, st.fault_elem, st.fault)
                        };
                        if vsq_exec_cnt < VSQ_EXEC_MAX {
                            vsq_exec_tid = st.tid;
                            vsq_exec_items[vsq_exec_cnt] = VsqExecItem {
                                tid: st.tid,
                                pos: st.vsq_pos,
                                uop_idx: st.uop_idx,
                                zero_participation: false,
                                fault: VsqFaultRec {
                                    valid: f_valid,
                                    elem: f_elem,
                                    fault_info: f_info,
                                },
                            };
                            vsq_exec_cnt = vsq_exec_cnt.wrapping_add(1);
                        }
                        if has_vstd {
                            assert!(self.c_vlsq_sdd.try_call(VecStoreDeliveryDoneReq {
                                tid: st.tid,
                                uop_id: UopId {
                                    entry_id: st.vsq_id,
                                    uop_idx: st.uop_idx,
                                },
                            }).is_some(), "DEV2-S3 exactly-once: c_vlsq_sdd refused a payload (callee capacity below producer rate)");
                        }
                    }
                }
            }
            s_lane = s_lane.wrapping_add(1);
        }
        {
            // DEV2-S3 merged site-1/site-3 call (Parent
            // W4b): STA slots first, deferred oldest-first
            // fills the rest of P0; excess deferred queues
            // in state, never dropped. One call per cycle.
            assert!(
                sta_raw_cnt <= P0_SLOTS,
                "LSQv2Parent: STA slots exceed P0 width"
            );
            let mut def_cand = [PsqDeferredRawOut {
                valid: false,
                tid: 0,
                vsq_id: 0,
                line_paddr: 0,
                byte_present: 0,
            }; 12];
            let mut def_len = 0usize;
            let mut qi = 0usize;
            while qi < self.state_def_len {
                def_cand[def_len] = self.state_def_q[qi];
                def_len += 1;
                qi += 1;
            }
            for def in self.fb_psq_def_raw.iter() {
                if def.valid && def_len < 12 {
                    def_cand[def_len] = *def;
                    def_len += 1;
                }
            }
            let mut merged_cnt = sta_raw_cnt;
            let mut di = 0usize;
            while di < def_len && merged_cnt < P0_SLOTS {
                let def = def_cand[di];
                sta_raw_slots[merged_cnt] = RawStoreSlot {
                    valid: true,
                    tid: def.tid,
                    vsq_id: def.vsq_id,
                    paddr: def.line_paddr,
                    byte_present: def.byte_present,
                    channel: RAW_CHAN_DEFERRED,
                };
                merged_cnt += 1;
                di += 1;
            }
            if merged_cnt > 0 {
                assert!(
                    self.c_raw_wb
                        .try_call(RawStoreWritebackReq {
                            len: merged_cnt,
                            stores: sta_raw_slots,
                        })
                        .is_some(),
                    "LSQv2Parent: merged c_raw_wb refused: RAW pending slot occupied"
                );
            }
            let mut excess = [PsqDeferredRawOut {
                valid: false,
                tid: 0,
                vsq_id: 0,
                line_paddr: 0,
                byte_present: 0,
            }; 8];
            let mut excess_len = 0usize;
            while di < def_len {
                assert!(
                    excess_len < 8,
                    "LSQv2Parent: deferred excess queue overflow"
                );
                excess[excess_len] = def_cand[di];
                excess_len += 1;
                di += 1;
            }
            self.next_def_excess.set((excess, excess_len));
        }
        if ss_ready_cnt > 0 {
            assert!(self.c_ss_addr_ready.try_call(SsMarkAddrReadyReq {
                len: ss_ready_cnt,
                marks: ss_ready_marks,
            }).is_some(), "DEV2-S3 exactly-once: c_ss_addr_ready refused a payload (callee capacity below producer rate)");
        }
        if vsq_exec_cnt > 0 {
            assert!(self.c_vsq_exec.try_call(VsqSetExecutedReq {
                tid: vsq_exec_tid,
                len: vsq_exec_cnt,
                items: vsq_exec_items,
            }).is_some(), "DEV2-S3 exactly-once: c_vsq_exec refused a payload (callee capacity below producer rate)");
        }
        for dlr in self.pending_dc_load_resp.iter() {
            // Independent-PA echo landed, exactly once against
            // the outstanding issued key. The response echoes
            // the generation-tagged reissue hint verbatim;
            // accounting keys on the bare LRQ entry, while
            // LoadUnit still receives the verbatim hint.
            let dlr_lrq_idx = if dlr.cflow_hint & (1usize << 12) != 0 {
                dlr.cflow_hint & 0xFFF
            } else {
                dlr.cflow_hint
            };
            let mut oi = 0usize;
            let mut outstanding_tid = 0usize;
            let mut was_outstanding = false;
            while oi < acct.dc_outstanding_len {
                if acct.dc_outstanding[oi].lrq_idx == dlr_lrq_idx {
                    outstanding_tid = acct.dc_outstanding[oi].tid;
                    was_outstanding = true;
                    break;
                }
                oi += 1;
            }
            if was_outstanding {
                self.acct_dc_landed(&mut acct, outstanding_tid, dlr_lrq_idx);
                let idx = self.acct_find_txn(&acct, outstanding_tid, dlr_lrq_idx);
                if idx < 16 && acct.txns[idx].echo_owed && !acct.txns[idx].echo_landed {
                    acct.txns[idx].echo_landed = true;
                    acct.echo_landed += 1;
                }
            }
            assert!(self.c_lu_dc_resp.try_call(*dlr).is_some(), "DEV2-S3 exactly-once: c_lu_dc_resp refused a payload (callee capacity below producer rate)");
        }
        for dsr in self.pending_dc_store_resp.iter() {
            assert!(self.c_psq_dc_resp.try_call(*dsr).is_some(), "DEV2-S3 exactly-once: c_psq_dc_resp refused a payload (callee capacity below producer rate)");
        }
        for cl in self.pending_cmt_loads.iter() {
            assert!(self.c_vlq_retire.try_call(VlqRetirePosReq {
                tid: cl.tid,
                youngest_seqnum: cl.youngest_seqnum,
                retire_pos: cl.retire_pos,
            }).is_some(), "DEV2-S3 exactly-once: c_vlq_retire refused a payload (callee capacity below producer rate)");
            assert!(self.c_lrq_cmt.try_call(LrqCommitRetireReq {
                tid: cl.tid,
                rob_idx: cl.rob_idx,
                commit_priv: cl.commit_priv,
            }).is_some(), "DEV2-S3 exactly-once: c_lrq_cmt refused a payload (callee capacity below producer rate)");
        }
        // Retire walk re-runs every cycle from the latched
        // commit heads against the current retire/resp
        // frontiers (Parent §3.3 re-run form): a commit
        // event that arrives while `retire_ready` holds is
        // not lost, and re-presentation is idempotent
        // because the VSQ retire pointer only advances
        // over matching heads.
        {
            // Presented every cycle: the trap/head grant
            // (VSQ §3.2 #1b/#3) must fire precisely when
            // commit is blocked or faulting, with no latched
            // commit heads. Blocked position is the oldest
            // NSQ-parked sibling of the tid.
            let mut cw_tid = 0usize;
            while cw_tid < NT {
                let cs = self.state_cmt_heads[cw_tid];
                let mut blocked_pos = u64::MAX;
                let mut ni = 0usize;
                while ni < VSQ_SZ {
                    let n = self.state_nsq[ni];
                    if n.valid && n.parked && n.tid == cw_tid && n.vsq_pos < blocked_pos {
                        blocked_pos = n.vsq_pos;
                    }
                    ni = ni.wrapping_add(1);
                }
                assert!(self.c_vsq_retire.try_call(VsqRetireWalkReq {
                    tid: cw_tid,
                    youngest_seqnum: cs.youngest_seqnum,
                    retire_pos: if self.state_cmt_valid[cw_tid] {
                        cs.retire_pos
                    } else {
                        0
                    },
                    rob_head_len: if self.state_cmt_valid[cw_tid] {
                        cs.rob_head_len
                    } else {
                        0
                    },
                    rob_heads: cs.rob_heads,
                    retire_ready_pos: retire_ready_pos[cw_tid],
                    resp_frontier_pos: resp_frontier_pos[cw_tid],
                    rob_head: self.state_rob_head[cw_tid],
                    blocked_pos,
                    data_ready_pos: data_ready_pos[cw_tid],
                    ld_wb_pos: self.c_vlq_ld_wb_pos.call(cw_tid),
                }).is_some(), "DEV2-S3 exactly-once: c_vsq_retire refused a payload (callee capacity below producer rate)");
                cw_tid += 1;
            }
        }

        // Forward buffered dispatch inserts to VLQ / VSQ / PSQ / StoreSet / MergeBuffer / VectorLSQ.
        if !self.pending_ins_load.is_empty() {
            // Per-tid insert routing (DEV2-S4): positions
            // and VLQ batches are per tid; vec_meta keeps
            // global admission order.
            let mut vlq_items = [[VLQ_ENQ_ITEM_EMPTY; LOAD_INSERT_PORTS]; NT];
            let mut vlq_len = [0usize; NT];
            let mut vec_meta = INS_VEC_META_EMPTY;
            let mut cur_fs = self.state_fs_idx_latch;
            let mut cur_fs_rob = self.state_fs_base_rob_latch;
            let mut cnt = 0usize;
            for il in self.pending_ins_load.iter() {
                let lq_pos = self.state_vlq_enq_ptr[il.tid].wrapping_add(vlq_len[il.tid] as u64);
                let lq_idx = types::pure::age_key(lq_pos, self.lq_id_w);
                // B-5 / Gap 2: Query StoreSetV2CL at load dispatch and latch MDP dependency.
                let ss_chk = self.c_ss_check.call(SsCheckReq {
                    tid: il.tid,
                    pc: il.pc,
                });
                let (ss_v, ss_sq, ss_strict) = if ss_chk.ssit_hit && ss_chk.strict {
                    let vsq_tip = self.state_vsq_enq_ptr[il.tid];
                    if vsq_tip > 0 {
                        (
                            true,
                            types::pure::age_key(vsq_tip.wrapping_sub(1), self.vsq_id_w),
                            true,
                        )
                    } else {
                        (false, 0, false)
                    }
                } else if ss_chk.ssit_hit && ss_chk.lfst_valid {
                    (true, ss_chk.producer_sq_idx, false)
                } else {
                    (false, 0, false)
                };
                let mut fs_idx = VLQ_FS_IDX_INVALID;
                let mut mb_idx = MB_IDX_NONE;
                if il.vec_uop.isvec {
                    let in_fs = if il.vec_uop.uop_idx == 0 {
                        MB_FS_IDX_NONE
                    } else if cur_fs[il.tid] != MB_FS_IDX_NONE
                        && types::pure::age_key(
                            (il.rob_idx as u64)
                                .wrapping_sub(cur_fs_rob[il.tid] as u64),
                            self.rob_id_w,
                        ) == il.vec_uop.uop_idx as u32
                    {
                        // Ring-distance form: base + uop_idx
                        // in extended-key space mismatches
                        // when the sibling straddles the
                        // 2-bit rob_gen wrap.
                        cur_fs[il.tid]
                    } else {
                        MB_FS_IDX_NONE
                    };
                    let mut stamped_uop = il.vec_uop;
                    stamped_uop.entry_id = lq_idx;
                    let mb_r = self.c_mb_alloc.call(MbAllocSlotReq {
                        tid: il.tid,
                        rob_idx: il.rob_idx,
                        uop_idx: stamped_uop.uop_idx,
                        field_idx: stamped_uop.field_idx,
                        chunk_idx: stamped_uop.chunk_idx,
                        seqnum: il.seqnum,
                        dest_vec_reg: stamped_uop.dest_vec_reg,
                        prev_vec_reg: stamped_uop.dest_vec_reg,
                        sew: stamped_uop.sew,
                        eew: stamped_uop.eew,
                        idx_eew: stamped_uop.idx_eew,
                        vta: stamped_uop.vta,
                        vl: stamped_uop.vl,
                        vstart: stamped_uop.vstart,
                        fof: stamped_uop.fof,
                        entry_id: lq_idx,
                        lq_pos,
                        fs_idx: in_fs,
                        sib_total: il.sib_total,
                    });
                    assert!(
                        mb_r.ok,
                        "LSQv2Parent: alloc_slot ok:false past admission gate (dispatch would vanish)"
                    );
                    if mb_r.ok {
                        fs_idx = mb_r.fs_idx;
                        mb_idx = mb_r.mb_index;
                        if stamped_uop.uop_idx == 0 {
                            cur_fs[il.tid] = fs_idx;
                            cur_fs_rob[il.tid] = il.rob_idx;
                        }
                        assert!(self.c_vlsq_acc.try_call(VecAcceptUopReq {
                            tid: il.tid,
                            rob_idx: il.rob_idx,
                            is_load: true,
                            cluster_id: il.cluster_id,
                            iq_local_id: il.iq_local_id,
                            uop: stamped_uop,
                            fs_idx,
                        }).is_some(), "DEV2-S3 exactly-once: c_vlsq_acc refused a payload (callee capacity below producer rate)");
                    }
                }
                if cnt < LOAD_INSERT_PORTS {
                    vec_meta.mb_index[cnt] = mb_idx;
                    vec_meta.fs_idx[cnt] = fs_idx;
                    vec_meta.ss_dep_valid[cnt] = ss_v;
                    vec_meta.ss_dep_sq_idx[cnt] = ss_sq;
                    vec_meta.ss_dep_strict[cnt] = ss_strict;
                }
                vlq_items[il.tid][vlq_len[il.tid]] = VlqEnqItem {
                    tid: il.tid,
                    rob_idx: il.rob_idx,
                    isvec: il.vec_uop.isvec,
                    is_amo: il.is_atomic,
                    fs_idx,
                    ..crate::cl::lsq_v2::vlq::VLQ_ENQ_ITEM_EMPTY
                };
                vlq_len[il.tid] += 1;
                cnt = cnt.wrapping_add(1);
            }
            vec_meta.len = cnt;
            self.next_ins_vec_meta.set(vec_meta);
            let mut lt = 0usize;
            while lt < NT {
                if vlq_len[lt] > 0 {
                    assert!(self.c_vlq_enq.try_call(VlqEnqAllocReq {
                        tid: lt,
                        len: vlq_len[lt],
                        items: vlq_items[lt],
                    }).is_some(), "DEV2-S3 exactly-once: c_vlq_enq refused a payload (callee capacity below producer rate)");
                }
                lt += 1;
            }
        }

        let mut avail = self.c_psq_free_credits.call(());
        // eorn threshold (Parent §3.1 #2, PSQ §3.0):
        // post-take free credits stay at or above
        // IORN - eorn, IORN = ORBSize.
        let eorn = self.c_psq_eorn.call(());
        let eorn_floor = if eorn < ORB_SZ { ORB_SZ - eorn } else { 0 };
        let mut outstanding = [0usize; NT];
        let mut ot = 0;
        while ot < NT {
            outstanding[ot] = self.c_psq_outstanding.call(ot);
            ot += 1;
        }
        // Dispatch admissions first, NSQ promotion second
        // against the remaining avail (Parent §3.1 #2).
        if !self.pending_ins_store.is_empty() {
            let mut vsq_items = [[VSQ_ENQ_ITEM_EMPTY; STORE_INSERT_PORTS]; NT];
            let mut ss_items = [[SS_ALLOC_ITEM_EMPTY; STORE_INSERT_PORTS]; NT];
            let mut resv_items = [[PSQ_RESERVE_ITEM_EMPTY; STORE_INSERT_PORTS]; NT];
            let mut cnt_tid = [0usize; NT];
            let mut resv_cnt = [0usize; NT];
            let mut parked_tid = [false; NT];

            for is in self.pending_ins_store.iter() {
                let pos = self.state_vsq_enq_ptr[is.tid] + (cnt_tid[is.tid] as u64);
                let vsq_id = types::pure::age_key(pos, self.vsq_id_w);
                let ns_elem = if is.barrier && !is.is_release && !is.is_atomic && !is.is_cbo {
                    0u8
                } else if is.vec_uop.isvec {
                    is.vec_uop.ns_ls_elem
                } else {
                    2u8
                };
                vsq_items[is.tid][cnt_tid[is.tid]] = VsqEnqItem {
                    tid: is.tid,
                    rob_idx: is.rob_idx,
                    uop_idx: is.vec_uop.uop_idx,
                    ns_ls_elem: ns_elem,
                    barrier: is.barrier,
                    is_fence: is.is_fence,
                    is_sc: is.is_sc,
                    is_atomic: is.is_atomic,
                    amo_op: is.amo_op,
                    amo_pair_lq_idx: is.amo_pair_lq_idx,
                    force_virt: is.force_virt,
                    chunk_idx: is.vec_uop.chunk_idx,
                    sew: is.vec_uop.sew,
                    ordered: is.vec_uop.ordered,
                    nf: is.vec_uop.nf,
                    fence_need_ld: is.is_fence,
                    fence_need_st: is.is_fence,
                    dest_phys_reg: is.dest_phys_reg,
                    cluster_id: is.cluster_id,
                    iq_local_id: is.iq_local_id,
                    is_release: is.is_release,
                    lq_snap: types::pure::age_key(is.lq_snap_pos, self.lq_id_w),
                };
                ss_items[is.tid][cnt_tid[is.tid]] = SsAllocItem {
                    tid: is.tid,
                    pc: is.pc,
                    vsq_id,
                    rob_idx: is.rob_idx,
                    is_vector_uop: is.vec_uop.isvec,
                };
                let take = ns_elem as usize;
                if take > 0
                    && !parked_tid[is.tid]
                    && !self.has_parked_nsq_head(is.tid)
                    && avail >= take
                    && avail - take >= eorn_floor
                    && !self.has_global_credit_blocked_head(avail)
                    && self.floor_reserve_ok(is.tid, avail - take, outstanding)
                {
                    avail -= take;
                    resv_items[is.tid][resv_cnt[is.tid]] = PsqReserveItem {
                        vsq_id,
                        vsq_pos: pos,
                        ns_ls_elem: ns_elem,
                        ordered: is.vec_uop.ordered,
                        barrier: is.barrier,
                        is_release: is.is_release,
                        lq_snap_pos: is.lq_snap_pos,
                    };
                    resv_cnt[is.tid] += 1;
                    self.next_ins_store_resv.push((is.tid, pos));
                } else if take > 0 {
                    parked_tid[is.tid] = true;
                }
                if is.vec_uop.isvec {
                    let mut stamped_uop = is.vec_uop;
                    stamped_uop.entry_id = vsq_id;
                    assert!(self.c_vlsq_acc.try_call(VecAcceptUopReq {
                        tid: is.tid,
                        rob_idx: is.rob_idx,
                        is_load: false,
                        cluster_id: is.cluster_id,
                        iq_local_id: is.iq_local_id,
                        uop: stamped_uop,
                        fs_idx: VLSQ_FS_IDX_NONE,
                    }).is_some(), "DEV2-S3 exactly-once: c_vlsq_acc refused a payload (callee capacity below producer rate)");
                }
                cnt_tid[is.tid] += 1;
            }
            let mut st_t = 0usize;
            while st_t < NT {
                if cnt_tid[st_t] > 0 {
                    assert!(self.c_vsq_enq.try_call(VsqEnqAllocReq {
                        tid: st_t,
                        len: cnt_tid[st_t],
                        items: vsq_items[st_t],
                    }).is_some(), "DEV2-S3 exactly-once: c_vsq_enq refused a payload (callee capacity below producer rate)");
                    assert!(self.c_ss_alloc.try_call(SsAllocStoreReq {
                        tid: st_t,
                        len: cnt_tid[st_t],
                        items: ss_items[st_t],
                    }).is_some(), "DEV2-S3 exactly-once: c_ss_alloc refused a payload (callee capacity below producer rate)");
                }
                if resv_cnt[st_t] > 0 {
                    assert!(self.c_psq_resv.try_call(PsqReserveCreditsReq {
                        tid: st_t,
                        len: resv_cnt[st_t],
                        items: resv_items[st_t],
                    }).is_some(), "DEV2-S3 exactly-once: c_psq_resv refused a payload (callee capacity below producer rate)");
                }
                st_t += 1;
            }
        }

        // NSQ credit promotion (Parent §3.6, round-robin
        // across threads, 1 uop/cycle). DEV2-S4: a replay
        // search does not suppress promotion; only a
        // candidate inside this cycle's retreat range
        // waits, since the retreat re-parks it and a
        // same-cycle reserve would double-count.
        {
            let mut step = 1usize;
            while step <= NT {
                let t_cand = (self.nsq_rr_last + step) % NT;
                let sq_t = self.pending_squash.valid() && self.pending_squash.peek().tid == t_cand;
                if !sq_t {
                    let mut best_slot = VSQ_SZ;
                    let mut best_pos = u64::MAX;
                    let vsq_pt_p = VSQ_SZ / NT;
                    let mut np = self.nsq_window_start(t_cand);
                    while np < self.state_vsq_enq_ptr[t_cand] {
                        let slot = t_cand * vsq_pt_p + ((np as usize) % vsq_pt_p);
                        let n = self.state_nsq[slot];
                        if n.valid && n.parked && n.tid == t_cand && n.vsq_pos == np && np < best_pos {
                            best_pos = np;
                            best_slot = slot;
                        }
                        np += 1;
                    }
                    if replay_retreat_valid
                        && replay_retreat_tid == t_cand
                        && best_pos >= replay_retreat_pos
                    {
                        best_slot = VSQ_SZ;
                    }
                    if best_slot < VSQ_SZ {
                        let n = self.state_nsq[best_slot];
                        let need = n.ns_ls_elem as usize;
                        if need > 0
                            && avail >= need
                            && avail - need >= eorn_floor
                            && self.floor_reserve_ok(t_cand, avail - need, outstanding)
                        {
                            avail -= need;
                            let mut p_items = [PSQ_RESERVE_ITEM_EMPTY; STORE_INSERT_PORTS];
                            p_items[0] = PsqReserveItem {
                                vsq_id: n.vsq_id,
                                vsq_pos: n.vsq_pos,
                                ns_ls_elem: n.ns_ls_elem,
                                ordered: n.ordered,
                                barrier: n.barrier,
                                is_release: n.is_release,
                                lq_snap_pos: n.lq_snap_pos,
                            };
                            assert!(self.c_psq_resv.try_call(PsqReserveCreditsReq {
                                tid: t_cand,
                                len: 1,
                                items: p_items,
                            }).is_some(), "DEV2-S3 exactly-once: c_psq_resv refused a payload (callee capacity below producer rate)");
                            self.next_nsq_promote.push((best_slot, t_cand));
                            assert!(self.ext_store_replay.try_call((t_cand, n.vsq_pos, true)).is_some(), "DEV2-S3 exactly-once: ext_store_replay refused a payload (callee capacity below producer rate)");
                            break;
                        }
                    }
                }
                step = step.wrapping_add(1);
            }
        }
        let _ = avail;
        // Send W7 StoreSet training call (at most 1/cycle, alternating threads, Parent §3.5 rule 4).
        let mut step = 1;
        while step <= NT {
            let t_cand = (self.state_train_turn + step) % NT;
            if self.state_train_len[t_cand] > 0 && self.state_train_hold[t_cand][0].owed {
                let th = self.state_train_hold[t_cand][0];
                assert!(self.c_ss_viol.try_call(SsViolationReq {
                    tid: t_cand,
                    store_vsq_id: th.store_vsq_id,
                    load_pc: th.load_pc,
                }).is_some(), "DEV2-S3 exactly-once: c_ss_viol refused a payload (callee capacity below producer rate)");
                break;
            }
            step += 1;
        }

        // Latch the backward-bus free-count snapshot (Parent
        // §2 early indication only; admission reads child
        // state combinationally and never this snapshot).
        let mut vf = [0usize; NT];
        let mut sf = [0usize; NT];
        let mut ft = 0usize;
        while ft < NT {
            vf[ft] = self.c_vlq_free.call(ft);
            sf[ft] = self.c_vsq_free.call(ft);
            ft = ft.wrapping_add(1);
        }
        self.next_bc_free.set(BcFreeSnapshot {
            vlq_free: vf,
            vsq_free: sf,
        });

        // Emit batched LRQ echo/write-addr/wake/enqueue calls.
        // Each LRQ input is single-set per cycle; excess queued
        // events carry in order to later cycles, and a landed
        // event never overtakes its issued event.
        if enqueue_send_len > 0 {
            let mut items = [LRQ_ENQUEUE_ITEM_EMPTY; LOAD_PORTS];
            let mut i = 0usize;
            while i < enqueue_send_len {
                items[i] = LrqEnqueueItem {
                    valid: true,
                    tid: enqueue_send[i].tid,
                    lrq_idx: enqueue_send[i].lrq_idx,
                    is_replay: enqueue_send[i].is_replay,
                    cause: enqueue_send[i].cause,
                    block_ref: enqueue_send[i].block_ref,
                    block_ref_is_strict: enqueue_send[i].block_ref_is_strict,
                };
                i += 1;
            }
            assert!(self.c_lrq_enq.try_call(LrqEnqueueReq {
                len: enqueue_send_len,
                items,
            }).is_some(), "DEV2-S3 exactly-once: c_lrq_enq refused a payload (callee capacity below producer rate)");
        }
        if tlb_iss_send_len > 0 {
            assert!(self.c_lrq_tlb_echo_issued.try_call(LrqEchoBatch {
                len: tlb_iss_send_len,
                items: tlb_iss_send,
            }).is_some(), "DEV2-S3 exactly-once: c_lrq_tlb_echo_issued refused a payload (callee capacity below producer rate)");
        }
        // dcache echo issued, then landed (blocked keys carry).
        {
            let mut items = [LRQ_ECHO_ITEM_EMPTY; LOAD_PORTS];
            let mut n = 0usize;
            while n < LOAD_PORTS && acct.dc_iss_len > 0 {
                items[n] = acct.dc_iss_q[0];
                n += 1;
                let mut j = 0usize;
                while j + 1 < acct.dc_iss_len {
                    acct.dc_iss_q[j] = acct.dc_iss_q[j + 1];
                    j += 1;
                }
                acct.dc_iss_len -= 1;
            }
            if n > 0 {
                let _ = self
                    .c_lrq_dc_echo_issued
                    .try_call(LrqEchoBatch { len: n, items });
            }
            let mut items = [LRQ_ECHO_ITEM_EMPTY; LOAD_PORTS];
            let mut n = 0usize;
            let mut kept = [LRQ_ECHO_ITEM_EMPTY; 16];
            let mut kept_len = 0usize;
            let mut i = 0usize;
            while i < acct.dc_land_len {
                let it = acct.dc_land_q[i];
                let mut blocked = false;
                let mut j = 0usize;
                while j < acct.dc_iss_len {
                    if acct.dc_iss_q[j].lrq_idx == it.lrq_idx {
                        blocked = true;
                    }
                    j += 1;
                }
                if !blocked && n < LOAD_PORTS {
                    items[n] = it;
                    n += 1;
                } else if kept_len < 16 {
                    kept[kept_len] = it;
                    kept_len += 1;
                }
                i += 1;
            }
            acct.dc_land_q = kept;
            acct.dc_land_len = kept_len;
            if n > 0 {
                let _ = self
                    .c_lrq_dc_echo_landed
                    .try_call(LrqEchoBatch { len: n, items });
            }
        }
        // tlb echo landed (batch width DTLB_PORTS).
        {
            let mut items = [LRQ_ECHO_ITEM_EMPTY; DTLB_PORTS];
            let mut n = 0usize;
            let mut kept = [LRQ_ECHO_ITEM_EMPTY; 16];
            let mut kept_len = 0usize;
            let mut i = 0usize;
            while i < acct.tlb_land_len {
                let it = acct.tlb_land_q[i];
                let mut blocked = false;
                let mut j = 0usize;
                while j < acct.tlb_iss_len {
                    if acct.tlb_iss_q[j].lrq_idx == it.lrq_idx {
                        blocked = true;
                    }
                    j += 1;
                }
                if !blocked && n < DTLB_PORTS {
                    items[n] = it;
                    n += 1;
                } else if kept_len < 16 {
                    kept[kept_len] = it;
                    kept_len += 1;
                }
                i += 1;
            }
            acct.tlb_land_q = kept;
            acct.tlb_land_len = kept_len;
            if n > 0 {
                let _ = self
                    .c_lrq_tlb_echo_landed
                    .try_call(LrqEchoBatch { len: n, items });
            }
        }
        if acct.waddr_len > 0 {
            let mut items = [LRQ_WRITE_ADDR_ITEM_EMPTY; LOAD_PORTS];
            let mut n = 0usize;
            while n < LOAD_PORTS && acct.waddr_len > 0 {
                items[n] = acct.waddr_q[0];
                n += 1;
                let mut j = 0usize;
                while j + 1 < acct.waddr_len {
                    acct.waddr_q[j] = acct.waddr_q[j + 1];
                    j += 1;
                }
                acct.waddr_len -= 1;
            }
            let _ = self
                .c_lrq_write_addr
                .try_call(LrqWriteAddrReq { len: n, items });
        }
        if acct.wake_len > 0 {
            let mut items = [LRQ_TLB_WAKE_ITEM_EMPTY; DTLB_PORTS];
            let mut n = 0usize;
            while n < DTLB_PORTS && acct.wake_len > 0 {
                items[n] = acct.wake_q[0];
                n += 1;
                let mut j = 0usize;
                while j + 1 < acct.wake_len {
                    acct.wake_q[j] = acct.wake_q[j + 1];
                    j += 1;
                }
                acct.wake_len -= 1;
            }
            let _ = self
                .c_lrq_tlb_wake
                .try_call(LrqTlbWakeReq { len: n, items });
        }

        // Close keys whose last obligation has landed.
        let mut ci = 0usize;
        while ci < 16 {
            let txn = acct.txns[ci];
            if txn.valid
                && txn.status_seen
                && txn.fate_done
                && (!txn.echo_owed || txn.echo_landed)
                && (!txn.tlb_owed || txn.tlb_landed)
                && !txn.direct_awaiting_fast
                && !txn.walk_awaiting
            {
                acct.txns[ci] = PAIRED_TXN_EMPTY;
            }
            ci += 1;
        }
        self.paired_acct_next.set(acct);
        self.order_next_next.set(ord_next);
        self.next_dtlb_delta.set(dtlb_delta);

        // Silence unused helper callers reserved for full core wiring.
        let _ = (
            self.c_vlq_rec.rdy(),
            self.c_vlq_free.rdy(),
            self.c_vsq_exec.rdy(),
            self.c_vsq_free.rdy(),
            self.c_ss_check.rdy(),
            self.c_lrq_enq.rdy(),
            self.c_psq_waddr.rdy(),
            self.c_psq_wdata.rdy(),
            self.c_vlsq_sdd.rdy(),
            self.c_lu_redir.rdy(),
            self.c_su_amo.rdy(),
            LRQ_ENQUEUE_ITEM_EMPTY,
            VSQ_EXEC_ITEM_EMPTY,
            VSQ_FAULT_NONE,
            VEC_LSQ_UOP_EMPTY,
            WD_FORM_CFLOW,
            CMD_ST,
            CMD_ATOM_W,
            ASYNC_FAULT_NC_STORE_COMP,
            MEM_TYPE_CACHEABLE,
            VLENB,
        );
    }

    // ---- COMMIT: update parent-owned state (NSQ, pending table, violation arbiter) ----

    #[commit]
    pub fn commit_state(&mut self) {
        // Fence order-cut live set/release edges from the
        // bridge (the once pass already folded them into its
        // effective live set for this cycle).
        for (tid, id) in self.pending_order_release.drain() {
            if tid < NT && self.order_live[tid] && self.order_live_id[tid] == id {
                self.order_live[tid] = false;
            }
        }
        for (tid, cut) in self.pending_order_live_set.drain() {
            if tid < NT {
                self.order_live[tid] = true;
                self.order_live_id[tid] = cut as usize;
            }
        }
        let vlq_pt = VLQ_SZ / NT;
        let vsq_pt = VSQ_SZ / NT;

        if self.boot {
            let mut t = 0;
            while t < NT {
                self.state_free_lq[t] = vlq_pt;
                self.state_free_sq[t] = vsq_pt;
                t += 1;
            }
            self.state_fs_free_count = VLQ_SZ;
            self.boot = false;
        }

        // excl_in_flight producer applies (Parent W41) and
        // held-dest publication refresh.
        for (tid, rob_idx, sq_snap) in self.next_excl_set.drain() {
            if tid < NT {
                self.excl_in_flight[tid] = true;
                self.excl_lr_rob_idx[tid] = rob_idx;
                self.excl_lr_sq_snap[tid] = sq_snap;
                self.excl_lr_resp_landed[tid] = false;
            }
        }
        for tid in self.next_excl_landed.drain() {
            if tid < NT {
                self.excl_lr_resp_landed[tid] = true;
            }
        }
        for tid in self.next_excl_clear.drain() {
            if tid < NT {
                self.excl_in_flight[tid] = false;
                self.excl_lr_resp_landed[tid] = false;
            }
        }
        for tid in self.next_excl_lu_clear.drain() {
            if tid < NT {
                self.excl_lu_clear_owed[tid] = true;
            }
        }
        for tid in self.next_excl_lu_sent.drain() {
            if tid < NT {
                self.excl_lu_clear_owed[tid] = false;
            }
        }
        if let Some(held) = self.next_held_dests.try_consume() {
            self.state_held_dests = held;
        }
        // AMO STD accept marks (Parent §3.7): pending
        // record, in-flight LoadUnit pass, and parked LRQ
        // entry all take the mark.
        for (tid, vsq_id) in self.next_amo_std_done.drain() {
            let mut pj = 0usize;
            while pj < VLQ_SZ {
                let rec = self.state_pending_lq[pj];
                if rec.valid && rec.tid == tid && rec.amo_sq_phys_idx == vsq_id {
                    self.state_pending_lq[pj].amo_std_done = true;
                }
                pj = pj.wrapping_add(1);
            }
        }

        // Direct data TLB lane tracker movement: presented
        // lanes take tracker entries, results free only their
        // own incarnation, and the retry skid state lands.
        if let Some(d) = self.next_dtlb_delta.try_consume() {
            if d.retry_hold_dirty {
                self.dtlb_retry_hold = d.retry_hold;
                self.dtlb_retry_hold_valid = d.retry_hold_valid;
            }
            // Free answered incarnations first: a same-cycle
            // reuse of a key must not be freed by the older
            // result. A result frees the oldest entry whose
            // key and echoed tag match; an unmatched result
            // (stale duplicate) frees nothing.
            let mut r = 0;
            while r < d.res_len {
                let (is_sq, hint, tag) = d.res[r];
                let mut best = DTLB_TRACKER_DEPTH;
                let mut best_gen = u64::MAX;
                let mut i = 0;
                while i < DTLB_TRACKER_DEPTH {
                    let te = self.dtlb_tracker[i];
                    if te.valid
                        && te.is_sq == is_sq
                        && te.tlb_hint == hint
                        && te.tag == tag
                        && te.gen < best_gen
                    {
                        best = i;
                        best_gen = te.gen;
                    }
                    i += 1;
                }
                if best < DTLB_TRACKER_DEPTH {
                    self.dtlb_tracker[best] = DTLB_TRACKER_EMPTY;
                    self.dtlb_tracker_count -= 1;
                }
                r += 1;
            }
            let mut e = 0;
            while e < d.sent_len {
                let req = d.sent[e];
                // Exact incarnation already tracked: reuse.
                // A recycled key with a different identity
                // allocates its own entry (P7).
                let mut slot = DTLB_TRACKER_DEPTH;
                let mut exact = false;
                let mut i = 0;
                while i < DTLB_TRACKER_DEPTH {
                    let te = self.dtlb_tracker[i];
                    if te.valid
                        && te.is_sq == req.is_sq
                        && te.tlb_hint == req.tlb_hint
                        && te.tid == req.tid
                        && te.tag == req.tag
                        && te.vaddr == req.vaddr
                        && te.cmd == req.cmd
                        && te.force_virt == req.force_virt
                    {
                        slot = i;
                        exact = true;
                        break;
                    }
                    if !te.valid && slot == DTLB_TRACKER_DEPTH {
                        slot = i;
                    }
                    i += 1;
                }
                assert!(
                    slot < DTLB_TRACKER_DEPTH,
                    "direct lane tracker overflow past admission"
                );
                if !exact {
                    self.dtlb_tracker_count += 1;
                    self.dtlb_tracker_gen = self.dtlb_tracker_gen.wrapping_add(1);
                    self.dtlb_tracker[slot] = DtlbTrackerEntry {
                        valid: true,
                        is_sq: req.is_sq,
                        tlb_hint: req.tlb_hint,
                        tid: req.tid,
                        tag: req.tag,
                        vaddr: req.vaddr,
                        cmd: req.cmd,
                        force_virt: req.force_virt,
                        gen: self.dtlb_tracker_gen,
                    };
                }
                e += 1;
            }
        }

        // Pop W46 frees delivered in this cycle's #[once] pass
        // from the retention queue head, before the squash /
        // commit generation sites below append new frees.
        if let Some(delivered) = self.next_fs_free_delivered.try_consume() {
            assert!(
                delivered <= self.state_fs_free_q_len,
                "LSQv2Parent: fs free queue pop past len"
            );
            if VLQ_SZ > 0 {
                self.state_fs_free_q_head =
                    (self.state_fs_free_q_head + delivered) % VLQ_SZ;
            }
            self.state_fs_free_q_len -= delivered;
            self.state_fs_free_count += delivered;
        }

        // Clear 1-cycle recovery state (Parent §4.2: marks land in 1 pass, recovering clears next cycle).
        let mut t_r = 0;
        while t_r < NT {
            self.state_recovery[t_r] = false;
            self.state_redirect_active[t_r] = false;
            t_r += 1;
        }

        // Drain external snoop counter.
        if self.pending_snoop.try_consume().is_some() {
            probe!(self.snoop_seen_count += 1);
        }

        // Drain violation acks (sticky+ack, Parent §3.5).
        for tid in self.pending_viol_ack.drain() {
            let mut h = self.state_violation_hold[tid];
            if h.active {
                if h.payload.kind == VIOL_RAW_NUKE {
                    h.raw_pending = false;
                } else if h.payload.kind == VIOL_RAR_FLUSH_AFTER {
                    h.rar_pending = false;
                }
                h.active = false;
                h.payload = PARENT_VIOLATION_EMPTY;
                // Promote held loser: RAW, then RAR, then
                // breaker (DEV2-S3 queue behind active).
                if h.raw_held.valid {
                    h.active = true;
                    h.payload = h.raw_held;
                    h.raw_pending = true;
                    h.raw_held = PARENT_VIOLATION_EMPTY;
                    // Held RAW trains on presentation
                    // (Parent §3.5 rule 4).
                    assert!(
                        self.state_train_len[tid] < 4,
                        "LSQv2Parent: W7 training queue overflow"
                    );
                    let ti = self.state_train_len[tid];
                    self.state_train_hold[tid][ti] = TrainHold {
                        owed: true,
                        store_vsq_id: h.raw_held_store_vsq_id,
                        load_pc: h.payload.load_pc,
                    };
                    self.state_train_len[tid] += 1;
                } else if h.rar_held.valid {
                    h.active = true;
                    h.payload = h.rar_held;
                    h.rar_pending = true;
                    h.rar_held = PARENT_VIOLATION_EMPTY;
                } else if h.breaker_held.valid {
                    h.active = true;
                    h.payload = h.breaker_held;
                    h.breaker_held = PARENT_VIOLATION_EMPTY;
                }
                self.state_violation_hold[tid] = h;
            }
        }

        // Advance W7 owed training turn if a training call was owed.
        let mut step_tr = 1;
        while step_tr <= NT {
            let tc = (self.state_train_turn + step_tr) % NT;
            if self.state_train_len[tc] > 0 && self.state_train_hold[tc][0].owed {
                let mut qi = 1usize;
                while qi < self.state_train_len[tc] {
                    self.state_train_hold[tc][qi - 1] = self.state_train_hold[tc][qi];
                    qi += 1;
                }
                self.state_train_len[tc] -= 1;
                self.state_train_turn = tc;
                break;
            }
            step_tr += 1;
        }

        // Process squash: mark recovery, drop NSQ suffix (order 7b), clear pending table (order 7c).
        if let Some(sq) = self.pending_squash.try_consume() {
            if self.tlbi_pending[sq.tid] {
                self.tlbi_squash_seen[sq.tid] = true;
            }
            self.state_recovery[sq.tid] = true;
            // Clear the fs_idx dispatch latch only when
            // sibling 0 itself is squashed (the instruction
            // refetches from sibling 0). A squash younger
            // than sibling 0 leaves surviving siblings to
            // dispatch against the latch; clearing it
            // strands them with an invalid fs_idx.
            let fs_base_squashed = if sq.include_inst {
                types::pure::is_not_before(
                    self.state_fs_base_rob_latch[sq.tid],
                    sq.boundary_rob_idx,
                    self.rob_id_w,
                )
            } else {
                types::pure::is_after(
                    self.state_fs_base_rob_latch[sq.tid],
                    sq.boundary_rob_idx,
                    self.rob_id_w,
                )
            };
            if fs_base_squashed {
                self.state_fs_idx_latch[sq.tid] = MB_FS_IDX_NONE;
                self.state_fs_base_rob_latch[sq.tid] = 0;
            }
            if sq.tid < NT && self.excl_in_flight[sq.tid] {
                let lr_rob = self.excl_lr_rob_idx[sq.tid];
                let squashed = if sq.include_inst {
                    types::pure::is_not_before(lr_rob, sq.boundary_rob_idx, self.rob_id_w)
                } else {
                    types::pure::is_after(lr_rob, sq.boundary_rob_idx, self.rob_id_w)
                };
                if squashed {
                    self.excl_in_flight[sq.tid] = false;
                    self.excl_lr_resp_landed[sq.tid] = false;
                    self.excl_lu_clear_owed[sq.tid] = true;
                }
            }
            self.state_redirect_active[sq.tid] = true;
            self.state_redirect_rob_idx[sq.tid] = sq.boundary_rob_idx;
            self.state_redirect_include[sq.tid] = sq.include_inst;
            // Latched commit heads in the squashed range
            // must not re-present to the retire walk.
            if sq.tid < NT && self.state_cmt_valid[sq.tid] {
                let cur = self.state_cmt_heads[sq.tid];
                let mut kept = cur;
                kept.rob_head_len = 0;
                let mut hi = 0usize;
                while hi < cur.rob_head_len {
                    let head = cur.rob_heads[hi];
                    let squashed = if sq.include_inst {
                        types::pure::is_not_before(head, sq.boundary_rob_idx, self.rob_id_w)
                    } else {
                        types::pure::is_after(head, sq.boundary_rob_idx, self.rob_id_w)
                    };
                    if !squashed {
                        kept.rob_heads[kept.rob_head_len] = head;
                        kept.rob_head_len += 1;
                    }
                    hi += 1;
                }
                self.state_cmt_heads[sq.tid] = kept;
                self.state_cmt_valid[sq.tid] = kept.rob_head_len > 0;
            }

            // Order 7b: NSQ suffix truncate (indexed walk).
            let mut i = sq.vsq_snap_pos;
            while i < self.state_vsq_enq_ptr[sq.tid] {
                let slot = sq.tid * vsq_pt + ((i as usize) % vsq_pt);
                if self.state_nsq[slot].valid
                    && self.state_nsq[slot].tid == sq.tid
                    && self.state_nsq[slot].vsq_pos == i
                {
                    self.state_nsq[slot] = NSQ_ENTRY_EMPTY;
                }
                i += 1;
            }
            // W46 squash arm (Parent W46): single-pass
            // collect-reduce over fault-record groups, keyed
            // directly by fs_idx. A group with no surviving
            // sibling queues exactly one free. A group whose
            // owner is killed (or was never dispatched: in-order
            // dispatch puts it past this boundary) promotes its
            // last surviving sibling to owner, so the commit
            // release of that sibling fires the free.
            {
                let mut grp_any = [false; VLQ_SZ];
                let mut grp_surv = [false; VLQ_SZ];
                let mut grp_surv_owner = [false; VLQ_SZ];
                let mut grp_surv_slot = [VLQ_SZ; VLQ_SZ];
                let mut j = 0;
                while j < VLQ_SZ {
                    let rec = self.state_pending_lq[j];
                    if rec.valid
                        && rec.tid == sq.tid
                        && rec.is_vector_uop
                        && (rec.fs_idx as usize) < VLQ_SZ
                    {
                        let fs = rec.fs_idx as usize;
                        grp_any[fs] = true;
                        let killed = if sq.include_inst {
                            types::pure::is_not_before(
                                rec.rob_idx,
                                sq.boundary_rob_idx,
                                self.rob_id_w,
                            )
                        } else {
                            types::pure::is_after(rec.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                        } || rec.lq_pos >= sq.lq_snap_pos;
                        if !killed {
                            grp_surv[fs] = true;
                            if rec.fs_owner {
                                grp_surv_owner[fs] = true;
                            }
                            if grp_surv_slot[fs] >= VLQ_SZ
                                || rec.uop_idx
                                    > self.state_pending_lq[grp_surv_slot[fs]].uop_idx
                            {
                                grp_surv_slot[fs] = j;
                            }
                        }
                    }
                    j += 1;
                }
                let mut fs = 0;
                while fs < VLQ_SZ {
                    if grp_any[fs] {
                        if !grp_surv[fs] {
                            assert!(
                                self.state_fs_free_q_len < VLQ_SZ,
                                "LSQv2Parent: fs free queue overflow"
                            );
                            let idx = (self.state_fs_free_q_head
                                + self.state_fs_free_q_len)
                                % VLQ_SZ;
                            self.state_fs_free_q[idx] = MbFaultStateFreeReq {
                                tid: sq.tid,
                                fs_idx: fs as u32,
                            };
                            self.state_fs_free_q_len += 1;
                        } else if !grp_surv_owner[fs] {
                            let slot = grp_surv_slot[fs];
                            self.state_pending_lq[slot].fs_owner = true;
                        }
                    }
                    fs += 1;
                }
            }
            // Order 7c: Pending table clear in one pass.
            let mut j = 0;
            while j < VLQ_SZ {
                let rec = self.state_pending_lq[j];
                if rec.valid && rec.tid == sq.tid {
                    let killed = if sq.include_inst {
                        types::pure::is_not_before(rec.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    } else {
                        types::pure::is_after(rec.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    };
                    if killed || rec.lq_pos >= sq.lq_snap_pos {
                        self.state_pending_lq[j] = PENDING_LQ_EMPTY;
                    }
                }
                j += 1;
            }
            {
                let mut w = 0usize;
                let mut r = 0usize;
                while r < self.staged_vec_resp.len {
                    let v = self.staged_vec_resp.items[r];
                    if !(v.valid && v.tid == sq.tid && v.lq_pos >= sq.lq_snap_pos) {
                        self.staged_vec_resp.items[w] = v;
                        w += 1;
                    }
                    r += 1;
                }
                self.staged_vec_resp.len = w;
            }
            // DEV-S5c: squash kills held lane skid valids (and a
            // same-cycle arrival), releasing the lane.
            {
                let v = self.state_vec_ld_skid;
                if v.valid
                    && v.tid == sq.tid
                    && (v.lq_pos >= sq.lq_snap_pos
                        || if sq.include_inst {
                            types::pure::is_not_before(
                                v.rob_idx,
                                sq.boundary_rob_idx,
                                self.rob_id_w,
                            )
                        } else {
                            types::pure::is_after(v.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                        })
                {
                    self.state_vec_ld_skid = VEC_EXEC_LOAD_EMPTY;
                }
                if self.pending_exec_vec_load.valid() {
                    let v = self.pending_exec_vec_load.peek();
                    if v.valid
                        && v.tid == sq.tid
                        && (v.lq_pos >= sq.lq_snap_pos
                            || if sq.include_inst {
                                types::pure::is_not_before(
                                    v.rob_idx,
                                    sq.boundary_rob_idx,
                                    self.rob_id_w,
                                )
                            } else {
                                types::pure::is_after(v.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                            })
                    {
                        let _ = self.pending_exec_vec_load.try_consume();
                    }
                }
                let v = self.state_vec_st_skid;
                if v.valid
                    && v.tid == sq.tid
                    && (v.vsq_pos >= sq.vsq_snap_pos
                        || if sq.include_inst {
                            types::pure::is_not_before(
                                v.rob_idx,
                                sq.boundary_rob_idx,
                                self.rob_id_w,
                            )
                        } else {
                            types::pure::is_after(v.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                        })
                {
                    self.state_vec_st_skid = VEC_EXEC_STORE_EMPTY;
                }
                if self.pending_exec_vec_sta.valid() {
                    let v = self.pending_exec_vec_sta.peek();
                    if v.valid
                        && v.tid == sq.tid
                        && (v.vsq_pos >= sq.vsq_snap_pos
                            || if sq.include_inst {
                                types::pure::is_not_before(
                                    v.rob_idx,
                                    sq.boundary_rob_idx,
                                    self.rob_id_w,
                                )
                            } else {
                                types::pure::is_after(v.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                            })
                    {
                        let _ = self.pending_exec_vec_sta.try_consume();
                    }
                }
            }
        }

        // Process RAW P3 nuke feedback into per-thread violation arbiter (Parent §3.5).
        for p3 in self.fb_raw_p3.drain() {
            let mut t = 0;
            while t < NT {
                let nk = p3.nuke[t];
                if nk.valid {
                    let sig = ParentViolationSignal {
                        valid: true,
                        tid: t,
                        kind: VIOL_RAW_NUKE,
                        load_rob_idx: nk.load_rob_idx,
                        load_sre_id: nk.load_sre_id,
                        load_pc: nk.load_pc,
                        boundary_prev: true,
                    };
                    let mut h = self.state_violation_hold[t];
                    if !h.active {
                        h.active = true;
                        h.payload = sig;
                        h.raw_pending = true;
                        assert!(
                            self.state_train_len[t] < 4,
                            "LSQv2Parent: W7 training queue overflow"
                        );
                        let ti = self.state_train_len[t];
                        self.state_train_hold[t][ti] = TrainHold {
                            owed: true,
                            store_vsq_id: nk.store_vsq_id,
                            load_pc: nk.load_pc,
                        };
                        self.state_train_len[t] += 1;
                    } else if h.payload.kind == VIOL_RAW_NUKE {
                        // Drop if covered (pending anchor older-or-equal), else hold oldest-wins.
                        let covered = !types::pure::is_before(
                            nk.load_rob_idx,
                            h.payload.load_rob_idx,
                            self.rob_id_w,
                        );
                        if !covered
                            && (!h.raw_held.valid
                                || types::pure::is_before(
                                    nk.load_rob_idx,
                                    h.raw_held.load_rob_idx,
                                    self.rob_id_w,
                                ))
                        {
                            h.raw_held = sig;
                            h.raw_held_store_vsq_id = nk.store_vsq_id;
                        }
                    } else if h.payload.kind == VIOL_RAR_FLUSH_AFTER {
                        // RAW beats RAR: preempt RAR into rar_held (never dropped!).
                        if !h.rar_held.valid
                            || types::pure::is_before(
                                h.payload.load_rob_idx,
                                h.rar_held.load_rob_idx,
                                self.rob_id_w,
                            )
                        {
                            h.rar_held = h.payload;
                        }
                        h.payload = sig;
                        h.raw_pending = true;
                        assert!(
                            self.state_train_len[t] < 4,
                            "LSQv2Parent: W7 training queue overflow"
                        );
                        let ti = self.state_train_len[t];
                        self.state_train_hold[t][ti] = TrainHold {
                            owed: true,
                            store_vsq_id: nk.store_vsq_id,
                            load_pc: nk.load_pc,
                        };
                        self.state_train_len[t] += 1;
                    } else {
                        // Breaker active: RAW queues behind
                        // it (DEV2-S3), oldest-wins.
                        if !h.raw_held.valid
                            || types::pure::is_before(
                                nk.load_rob_idx,
                                h.raw_held.load_rob_idx,
                                self.rob_id_w,
                            )
                        {
                            h.raw_held = sig;
                            h.raw_held_store_vsq_id = nk.store_vsq_id;
                        }
                    }
                    self.state_violation_hold[t] = h;
                }
                t += 1;
            }
        }

        // Process LoadUnit s3 RAR violation feedback (RAW beats RAR per Parent §3.5).
        if let Some(rv) = self.next_rar_viol.try_consume() {
            if rv.valid && rv.tid < NT {
                let mut h = self.state_violation_hold[rv.tid];
                if !h.active {
                    h.active = true;
                    h.payload = rv;
                    h.rar_pending = true;
                } else if h.payload.kind == VIOL_RAR_FLUSH_AFTER {
                    // Covered by older-or-equal anchor drops;
                    // uncovered older holds (Parent §3.5).
                    let covered = !types::pure::is_before(
                        rv.load_rob_idx,
                        h.payload.load_rob_idx,
                        self.rob_id_w,
                    );
                    if !covered
                        && (!h.rar_held.valid
                            || types::pure::is_before(
                                rv.load_rob_idx,
                                h.rar_held.load_rob_idx,
                                self.rob_id_w,
                            ))
                    {
                        h.rar_held = rv;
                    }
                } else {
                    // RAW or breaker active: RAR holds,
                    // oldest-wins, never dropped.
                    if !h.rar_held.valid
                        || types::pure::is_before(
                            rv.load_rob_idx,
                            h.rar_held.load_rob_idx,
                            self.rob_id_w,
                        )
                    {
                        h.rar_held = rv;
                    }
                }
                self.state_violation_hold[rv.tid] = h;
            }
        }
        for (c_tid, c_pos) in self.next_completed_lq.drain() {
            let mut pj = 0usize;
            while pj < VLQ_SZ {
                if self.state_pending_lq[pj].valid
                    && self.state_pending_lq[pj].tid == c_tid
                    && self.state_pending_lq[pj].lq_pos == c_pos
                {
                    self.state_pending_lq[pj].completed = true;
                    break;
                }
                pj = pj.wrapping_add(1);
            }
        }

        // Process LRQ breaker feedback (exempt from violation class-pending & non-training, §3.5 rule 6).
        for br in self.fb_lrq_breaker.drain() {
            if br.valid && br.tid < NT {
                let sig = ParentViolationSignal {
                    valid: true,
                    tid: br.tid,
                    kind: VIOL_BREAKER,
                    load_rob_idx: br.rob_idx,
                    load_sre_id: br.sre_id,
                    load_pc: 0,
                    boundary_prev: true,
                };
                let mut h = self.state_violation_hold[br.tid];
                if !h.active {
                    h.active = true;
                    h.payload = sig;
                } else if !h.breaker_held.valid
                    || types::pure::is_before(
                        sig.load_rob_idx,
                        h.breaker_held.load_rob_idx,
                        self.rob_id_w,
                    )
                {
                    // Queues behind the active payload,
                    // oldest-wins (DEV2-S3).
                    h.breaker_held = sig;
                }
                self.state_violation_hold[br.tid] = h;
            }
        }

        // Stage PSQ drain PA / async fault & MergeBuffer
        // outputs into skid queues (DEV2-S3).
        for dp in self.fb_psq_drain.drain() {
            if dp.valid {
                assert!(
                    self.staged_store_pa.len < 4,
                    "LSQv2Parent: store PA skid overflow: drain beat would be lost"
                );
                self.staged_store_pa.items[self.staged_store_pa.len] = dp;
                self.staged_store_pa.len += 1;
            }
        }
        for af in self.fb_psq_afault.drain() {
            if af.valid {
                assert!(
                    self.staged_async_fault.len < 4,
                    "LSQv2Parent: async fault skid overflow"
                );
                self.staged_async_fault.items[self.staged_async_fault.len] = af;
                self.staged_async_fault.len += 1;
            }
        }
        for mc in self.fb_mb_create.drain() {
            if mc.valid {
                let mut live = false;
                let mut pj = 0usize;
                while pj < VLQ_SZ {
                    let rec = self.state_pending_lq[pj];
                    if rec.valid
                        && rec.tid == mc.tid
                        && rec.lq_pos == mc.lq_pos
                        && !rec.completed
                    {
                        live = true;
                        self.state_pending_lq[pj].completed = true;
                        break;
                    }
                    pj = pj.wrapping_add(1);
                }
                if live {
                    assert!(
                        self.staged_vec_resp.len < 4,
                        "LSQv2Parent: vec resp skid overflow"
                    );
                    self.staged_vec_resp.items[self.staged_vec_resp.len] = mc;
                    self.staged_vec_resp.len += 1;
                }
            }
        }
        for mv in self.fb_mb_vrf.drain() {
            if mv.len > 0 {
                assert!(
                    self.staged_vrf_write.len < 4,
                    "LSQv2Parent: VRF write skid overflow"
                );
                self.staged_vrf_write.items[self.staged_vrf_write.len] = mv;
                self.staged_vrf_write.len += 1;
            }
        }

        if let Some((excess, excess_len)) = self.next_def_excess.try_consume() {
            self.state_def_q = excess;
            self.state_def_len = excess_len;
        }
        // Drain remaining feedback queues.
        for _ in self.fb_vsq_can_wb.drain() {}
        for _ in self.fb_vsq_redirect.drain() {}
        for fr in self.fb_vsq_free.drain() {
            let mut k = 0usize;
            while k < fr.len {
                let it = fr.items[k];
                let slot = it
                    .tid
                    .wrapping_mul(vsq_pt)
                    .wrapping_add((it.pos as usize).wrapping_rem(vsq_pt));
                if slot < VSQ_SZ
                    && self.state_nsq[slot].valid
                    && self.state_nsq[slot].tid == it.tid
                    && self.state_nsq[slot].vsq_pos == it.pos
                {
                    self.state_nsq[slot] = NSQ_ENTRY_EMPTY;
                }
                k = k.wrapping_add(1);
            }
        }
        for _ in self.fb_lrq_reissue.drain() {}
        for _ in self.fb_lrq_kill.drain() {}
        for _ in self.fb_lrq_fe.drain() {}
        for _ in self.fb_psq_uop_drained.drain() {}
        for _ in self.fb_psq_reissue_tlb.drain() {}
        for _ in self.fb_psq_def_raw.drain() {}
        for _ in self.fb_psq_ncsc.drain() {}
        for _ in self.fb_psq_resp_pending.drain() {}
        for _ in self.pending_dest_rel_mark.drain() {}
        for _ in self.fb_mb_dst_init.drain() {}
        for _ in self.fb_mb_drop.drain() {}
        for _ in self.fb_ss_wakeup.drain() {}
        for _ in self.fb_dtlb_res.drain() {}

        // Advance enqueue pointers & latch pending_lq / NSQ holders from accepted inserts.
        let ins_meta = match self.next_ins_vec_meta.try_consume() {
            Some(m) => m,
            None => INS_VEC_META_EMPTY,
        };
        let mut ins_i = 0usize;
        let mut ld_ins_cnt = [0usize; NT];
        for il in self.pending_ins_load.drain() {
            let pos = self.state_vlq_enq_ptr[il.tid];
            let lq_idx = types::pure::age_key(pos, self.lq_id_w);
            let slot = il
                .tid
                .wrapping_mul(vlq_pt)
                .wrapping_add((pos as usize).wrapping_rem(vlq_pt));
            let mb_idx = if ins_i < ins_meta.len {
                ins_meta.mb_index[ins_i]
            } else {
                MB_IDX_NONE
            };
            let fs_idx = if ins_i < ins_meta.len {
                ins_meta.fs_idx[ins_i]
            } else {
                MB_FS_IDX_NONE
            };
            if il.vec_uop.isvec && il.vec_uop.uop_idx == 0 && fs_idx != MB_FS_IDX_NONE {
                self.state_fs_idx_latch[il.tid] = fs_idx;
                self.state_fs_base_rob_latch[il.tid] = il.rob_idx;
            }
            self.state_pending_lq[slot] = PendingLqRecord {
                valid: true,
                tid: il.tid,
                lq_idx,
                lq_pos: pos,
                rob_idx: il.rob_idx,
                uop_idx: il.vec_uop.uop_idx,
                sq_snap: {
                    // Pre-own-reserve frontier (Parent §3.7):
                    // enq tip plus same-cycle older stores;
                    // own AMO/aq half (equal rob) and younger
                    // stores excluded. Stored, never recomputed.
                    let mut older = 0u64;
                    for ps in self.pending_ins_store.iter() {
                        if ps.tid == il.tid
                            && types::pure::is_before(ps.rob_idx, il.rob_idx, self.rob_id_w)
                        {
                            older = older.wrapping_add(1);
                        }
                    }
                    types::pure::age_key(
                        self.state_vsq_enq_ptr[il.tid].wrapping_add(older),
                        self.vsq_id_w,
                    )
                },
                ss_dep_valid: if ins_i < ins_meta.len { ins_meta.ss_dep_valid[ins_i] } else { false },
                ss_dep_sq_idx: if ins_i < ins_meta.len { ins_meta.ss_dep_sq_idx[ins_i] } else { 0 },
                ss_dep_strict: if ins_i < ins_meta.len { ins_meta.ss_dep_strict[ins_i] } else { false },
                aq_class: il.is_atomic || il.is_acquire,
                aq_ref_valid: self.state_last_aq_valid[il.tid]
                    && types::pure::is_before(
                        self.state_ld_wb[il.tid],
                        types::pure::age_key(
                            self.state_last_aq_lq_idx[il.tid].wrapping_add(1) as u64,
                            self.lq_id_w,
                        ),
                        self.lq_id_w,
                    ),
                aq_ref_lq_idx: self.state_last_aq_lq_idx[il.tid],
                strictly_ordered: il.strictly_ordered,
                pc: il.pc,
                is_vector_uop: il.vec_uop.isvec,
                amo_sq_phys_idx: il.amo_sq_phys_idx,
                mb_index: mb_idx,
                fs_idx,
                fs_owner: il.vec_uop.isvec
                    && fs_idx != MB_FS_IDX_NONE
                    && il.sib_total > 0
                    && il.vec_uop.uop_idx.wrapping_add(1) == il.sib_total,
                amo_std_done: false,
                force_virt: il.force_virt,
                load_execute: il.load_execute,
                cluster_id: il.cluster_id,
                iq_local_id: il.iq_local_id,
                executed: false,
                completed: false,
            };
            self.state_vlq_enq_ptr[il.tid] = pos.wrapping_add(1);
            if il.is_atomic || il.is_acquire {
                // Youngest older aq reference for younger
                // loads (Grill 3), in insert order.
                self.state_last_aq_valid[il.tid] = true;
                self.state_last_aq_lq_idx[il.tid] = lq_idx;
            }
            ld_ins_cnt[il.tid] = ld_ins_cnt[il.tid].wrapping_add(1);
            if il.vec_uop.isvec && il.vec_uop.uop_idx == 0 {
                self.state_fs_free_count = self.state_fs_free_count.saturating_sub(1);
            }
            ins_i = ins_i.wrapping_add(1);
        }
        // Apply NSQ promotions & replay-search parks from up_route.
        for (slot, t_cand) in self.next_nsq_promote.drain() {
            if slot < VSQ_SZ && self.state_nsq[slot].valid && self.state_nsq[slot].tid == t_cand {
                self.state_nsq[slot].parked = false;
                self.nsq_rr_last = t_cand;
            }
        }
        for (p_tid, target_pos) in self.next_nsq_park.drain() {
            let mut np = target_pos;
            while np < self.state_vsq_enq_ptr[p_tid] {
                let slot = p_tid * vsq_pt + ((np as usize) % vsq_pt);
                if self.state_nsq[slot].valid
                    && self.state_nsq[slot].tid == p_tid
                    && self.state_nsq[slot].vsq_pos == np
                {
                    self.state_nsq[slot].parked = true;
                }
                np += 1;
            }
        }
        let mut resv_pairs = [(0usize, u64::MAX); STORE_INSERT_PORTS];
        let mut resv_pair_len = 0usize;
        for pair in self.next_ins_store_resv.drain() {
            if resv_pair_len < STORE_INSERT_PORTS {
                resv_pairs[resv_pair_len] = pair;
                resv_pair_len = resv_pair_len.wrapping_add(1);
            }
        }

        let mut st_ins_cnt = [0usize; NT];

        for is in self.pending_ins_store.drain() {
            let pos = self.state_vsq_enq_ptr[is.tid];
            let vsq_id = types::pure::age_key(pos, self.vsq_id_w);
            let ns_elem = if is.barrier && !is.is_release && !is.is_atomic && !is.is_cbo {
                0u8
            } else if is.vec_uop.isvec {
                is.vec_uop.ns_ls_elem
            } else {
                2u8
            };
            if ns_elem > 0 {
                let slot = is.tid * vsq_pt + ((pos as usize) % vsq_pt);
                let mut was_reserved = false;
                let mut ri = 0usize;
                while ri < resv_pair_len {
                    if resv_pairs[ri].0 == is.tid && resv_pairs[ri].1 == pos {
                        was_reserved = true;
                        break;
                    }
                    ri = ri.wrapping_add(1);
                }
                self.state_nsq[slot] = NsqEntry {
                    valid: true,
                    parked: !was_reserved,
                    tid: is.tid,
                    vsq_id,
                    vsq_pos: pos,
                    rob_idx: is.rob_idx,
                    ns_ls_elem: ns_elem,
                    ordered: is.vec_uop.ordered,
                    barrier: is.barrier,
                    is_release: is.is_release,
                    lq_snap_pos: is.lq_snap_pos,
                };
            }
            self.state_vsq_enq_ptr[is.tid] = pos.wrapping_add(1);
            st_ins_cnt[is.tid] = st_ins_cnt[is.tid].wrapping_add(1);
        }
        // NSQ release on psq_cmt_ptr pass (DEV2-S4,
        // Parent §3.6 rule 6): an admitted holder drops
        // once the commit frontier passes its position;
        // the VSQ-free clear stays as the squash/cancel
        // backstop. Parked holders hold the frontier and
        // are never passed.
        {
            let mut rt = 0usize;
            while rt < NT {
                let cmt = self.published[rt].psq_cmt_ptr;
                let mut rp = self.nsq_window_start(rt);
                while rp < self.state_vsq_enq_ptr[rt] && rp < cmt {
                    let slot = rt * vsq_pt + ((rp as usize) % vsq_pt);
                    let n = self.state_nsq[slot];
                    if n.valid && !n.parked && n.tid == rt && n.vsq_pos == rp {
                        self.state_nsq[slot] = NSQ_ENTRY_EMPTY;
                    }
                    rp += 1;
                }
                rt += 1;
            }
        }
        if let Some(fs) = self.next_bc_free.try_consume() {
            let mut ft = 0usize;
            while ft < NT {
                self.state_free_lq[ft] = fs.vlq_free[ft].saturating_sub(ld_ins_cnt[ft]);
                self.state_free_sq[ft] = fs.vsq_free[ft].saturating_sub(st_ins_cnt[ft]);
                ft = ft.wrapping_add(1);
            }
        }

        // Drain remaining external buffers.
        for ex in self.pending_exec_load.drain() {
            let mut pj = 0usize;
            while pj < VLQ_SZ {
                if self.state_pending_lq[pj].valid
                    && self.state_pending_lq[pj].tid == ex.tid
                    && self.state_pending_lq[pj].lq_pos == ex.lq_pos
                {
                    self.state_pending_lq[pj].executed = true;
                    self.state_pending_lq[pj].cluster_id = ex.cluster_id;
                    self.state_pending_lq[pj].iq_local_id = ex.iq_local_id;
                    break;
                }
                pj = pj.wrapping_add(1);
            }
        }
        // DEV-S5c skid commit: a forwarded valid clears its
        // source and marks the pending-table entry executed; an
        // unforwarded arrival moves into the skid (held until
        // LoadUnit accepts or squash kills it).
        {
            let fwd = self.next_vec_ld_forwarded.try_consume();
            if let Some((from_skid, tid, lq_pos, cluster_id, iq_local_id)) = fwd {
                if from_skid {
                    self.state_vec_ld_skid = VEC_EXEC_LOAD_EMPTY;
                }
                let mut pj = 0usize;
                while pj < VLQ_SZ {
                    if self.state_pending_lq[pj].valid
                        && self.state_pending_lq[pj].tid == tid
                        && self.state_pending_lq[pj].lq_pos == lq_pos
                    {
                        self.state_pending_lq[pj].executed = true;
                        self.state_pending_lq[pj].cluster_id = cluster_id;
                        self.state_pending_lq[pj].iq_local_id = iq_local_id;
                        break;
                    }
                    pj = pj.wrapping_add(1);
                }
            }
            let forwarded_arrival = if let Some((false, ..)) = fwd { true } else { false };
            if forwarded_arrival {
                let _ = self.pending_exec_vec_load.try_consume();
            } else if !self.state_vec_ld_skid.valid {
                if let Some(ev) = self.pending_exec_vec_load.try_consume() {
                    self.state_vec_ld_skid = ev;
                }
            }
        }
        for _ in self.pending_exec_sta.drain() {}
        {
            let fwd = self.next_vec_st_forwarded.try_consume();
            if let Some(true) = fwd {
                self.state_vec_st_skid = VEC_EXEC_STORE_EMPTY;
            }
            if let Some(false) = fwd {
                let _ = self.pending_exec_vec_sta.try_consume();
            } else if !self.state_vec_st_skid.valid {
                if let Some(ev) = self.pending_exec_vec_sta.try_consume() {
                    self.state_vec_st_skid = ev;
                }
            }
        }
        for _ in self.pending_exec_std.drain() {}
        for cl in self.pending_cmt_loads.drain() {
            if cl.retire_pos >= 0 {
                // W46 commit arm: queue one free per fault
                // record whose owner (last surviving sibling)
                // the retire watermark covers. The record clear
                // below makes the fire exactly-once: a repeated
                // watermark finds no owner record.
                let mut pj = 0usize;
                while pj < VLQ_SZ {
                    let rec = self.state_pending_lq[pj];
                    if rec.valid
                        && rec.tid == cl.tid
                        && rec.fs_owner
                        && (rec.fs_idx as usize) < VLQ_SZ
                        && (rec.lq_pos as i64) <= cl.retire_pos
                    {
                        assert!(
                            self.state_fs_free_q_len < VLQ_SZ,
                            "LSQv2Parent: fs free queue overflow"
                        );
                        let idx = (self.state_fs_free_q_head
                            + self.state_fs_free_q_len)
                            % VLQ_SZ;
                        self.state_fs_free_q[idx] = MbFaultStateFreeReq {
                            tid: rec.tid,
                            fs_idx: rec.fs_idx,
                        };
                        self.state_fs_free_q_len += 1;
                    }
                    pj = pj.wrapping_add(1);
                }
                let mut pj = 0usize;
                while pj < VLQ_SZ {
                    let rec = self.state_pending_lq[pj];
                    if rec.valid && rec.tid == cl.tid && (rec.lq_pos as i64) <= cl.retire_pos {
                        self.state_pending_lq[pj] = PENDING_LQ_EMPTY;
                    }
                    pj = pj.wrapping_add(1);
                }
            }
        }
        // Latched heads clear on retire (DEV2-S4): VSQ
        // consumed-heads feedback removes each consumed
        // rob from the latch before new heads merge, so a
        // recycled rob_idx inherits no stale head.
        for ch in self.fb_vsq_consumed.drain() {
            if ch.tid < NT && self.state_cmt_valid[ch.tid] {
                let cur = self.state_cmt_heads[ch.tid];
                let mut kept = cur;
                kept.rob_head_len = 0;
                let mut hi = 0usize;
                while hi < cur.rob_head_len {
                    let head = cur.rob_heads[hi];
                    let mut consumed = false;
                    let mut ci = 0usize;
                    while ci < ch.len {
                        if ch.rob_heads[ci] == head {
                            consumed = true;
                        }
                        ci += 1;
                    }
                    if !consumed {
                        kept.rob_heads[kept.rob_head_len] = head;
                        kept.rob_head_len += 1;
                    }
                    hi += 1;
                }
                self.state_cmt_heads[ch.tid] = kept;
                self.state_cmt_valid[ch.tid] = kept.rob_head_len > 0;
            }
        }
        for cs in self.pending_cmt_stores.drain() {
            if cs.tid < NT {
                // DEV2-S3: same-cycle batches union into the
                // latch; no head is overwritten. Past the
                // latch width the newest batch replaces and
                // the producer re-presents unretired heads
                // next cycle (commit-head backpressure).
                let cur = self.state_cmt_heads[cs.tid];
                let mut merged = cs;
                let mut k = 0usize;
                while k < cur.rob_head_len {
                    let h = cur.rob_heads[k];
                    let mut present = false;
                    let mut j = 0usize;
                    while j < merged.rob_head_len {
                        if merged.rob_heads[j] == h {
                            present = true;
                        }
                        j += 1;
                    }
                    if !present && merged.rob_head_len < VSQ_RETIRE_HEADS_MAX {
                        merged.rob_heads[merged.rob_head_len] = h;
                        merged.rob_head_len += 1;
                    }
                    k += 1;
                }
                self.state_cmt_heads[cs.tid] = merged;
                self.state_cmt_valid[cs.tid] = merged.rob_head_len > 0;
            }
        }
        for (tid, rob_idx) in self.pending_non_spec.drain() {
            if tid < NT {
                self.state_rob_head[tid] = rob_idx;
                self.state_rob_head_valid[tid] = true;
            }
        }
        if let Some(tid) = self.pending_tlbi.try_consume() {
            // Notice only: sync never asserts here. The
            // authoritative condition evaluates in the
            // route pass (DEV2-S4, Block §6.7) and lands
            // through next_tlbi_sync_set below. A duplicate
            // notice while one is pending coalesces: it
            // never resets squash-seen (DEV2-S3).
            if !self.tlbi_pending[tid] {
                self.tlbi_pending[tid] = true;
                self.tlbi_sync_comp_out[tid] = false;
                self.tlbi_squash_seen[tid] = false;
            }
        }
        for tid in self.next_tlbi_sync_set.drain() {
            if tid < NT && self.tlbi_pending[tid] {
                self.tlbi_pending[tid] = false;
                self.tlbi_sync_comp_out[tid] = true;
            }
        }
        // Owed free-edge state (DEV2-S4).
        for owed in self.next_owed_set.drain() {
            if owed.tid < NT {
                let slot = owed.tid * vlq_pt + ((owed.lq_pos as usize) % vlq_pt);
                self.state_owed_free_edge[slot] = owed;
            }
        }
        for owed in self.next_owed_clear.drain() {
            if owed.tid < NT {
                let slot = owed.tid * vlq_pt + ((owed.lq_pos as usize) % vlq_pt);
                if self.state_owed_free_edge[slot].lq_pos == owed.lq_pos {
                    self.state_owed_free_edge[slot] = OWED_FREE_EDGE_EMPTY;
                }
            }
        }
        for _ in self.pending_dc_load_resp.drain() {}
        for _ in self.pending_dc_store_resp.drain() {}
        self.paired_status_q_len = 0;
        for st in self.pending_paired_status.drain() {
            if self.paired_status_q_len < 8 {
                self.paired_status_q[self.paired_status_q_len] = st;
                self.paired_status_q_len += 1;
            }
        }
        self.paired_resp_q_len = 0;
        for resp in self.pending_paired_resp.drain() {
            if self.paired_resp_q_len < 8 {
                self.paired_resp_q[self.paired_resp_q_len] = resp;
                self.paired_resp_q_len += 1;
            }
        }
        for _ in self.pending_direct_resp.drain() {}
        self.pl2_hint_q_len = 0;
        for hint in self.pending_pl2_hint.drain() {
            if self.pl2_hint_q_len < 8 {
                self.pl2_hint_q[self.pl2_hint_q_len] = hint;
                self.pl2_hint_q_len += 1;
            }
        }
        self.state_cycle = self.state_cycle.wrapping_add(1);
    }
}

/// Complete LSQv2 subsystem composition handle. The parent owns
/// the direct data TLB lanes; no translation block stands
/// between the queue and the MMU.
pub struct LsqV2Subsystem<
    const VLQ_SZ: usize = 24,
    const VSQ_SZ: usize = 32,
    const PSQ_SZ: usize = 16,
    const ORB_SZ: usize = 8,
    const LRQ_SZ: usize = 24,
    const RAR_SZ: usize = 24,
    const RAW_SZ: usize = 12,
    const MB_SZ: usize = 8,
    const TRACK_CAP: usize = 56,
    const NT: usize = 1,
> {
    pub parent: CompHandle<LsqV2ParentCL<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>>,
    pub vlq: CompHandle<VirtualLoadQueueCL<VLQ_SZ, NT>>,
    pub vsq: CompHandle<VirtualStoreQueueCL<VSQ_SZ, NT>>,
    pub store_set: CompHandle<StoreSetV2CL<VSQ_SZ, NT>>,
    pub rar: CompHandle<LoadQueueRarCL<RAR_SZ, NT>>,
    pub raw: CompHandle<LoadQueueRawCL<RAW_SZ, NT>>,
    pub lrq: CompHandle<LoadQueueReplayCL<LRQ_SZ, NT>>,
    pub psq: CompHandle<PhysicalStoreQueueCL<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>>,
    pub merge_buffer: CompHandle<MergeBufferCL<MB_SZ, VLQ_SZ, NT>>,
    pub vector_lsq: CompHandle<VectorLsqCL<TRACK_CAP, NT>>,
    pub load_unit: CompHandle<LoadUnitCL<NT>>,
    pub store_unit: CompHandle<StoreUnitCL<NT>>,
    /// Never-ready paired-neighbour sink bound at build; the
    /// composed neighbours rebind Parent's paired ext callers.
    pub paired_neighbour_sink: CompHandle<PairedNeighbourSinkCL<NT>>,
}

/// Minimal parity tier (`MinimalLsqV2Config`, Block §2.4).
pub type LsqV2Minimal = LsqV2Subsystem<24, 32, 16, 8, 24, 24, 12, 8, 56, 1>;
/// Full VLEN=128 Parity tier (Block §2.2).
pub type LsqV2Parity = LsqV2Subsystem<120, 128, 64, 16, 120, 96, 56, 16, 248, 1>;
/// Multi-thread `NT = 2` Parity tier (Block §2.4a).
pub type LsqV2Parity2T = LsqV2Subsystem<120, 128, 64, 16, 120, 96, 56, 16, 248, 2>;

impl<
        const VLQ_SZ: usize,
        const VSQ_SZ: usize,
        const PSQ_SZ: usize,
        const ORB_SZ: usize,
        const LRQ_SZ: usize,
        const RAR_SZ: usize,
        const RAW_SZ: usize,
        const MB_SZ: usize,
        const TRACK_CAP: usize,
        const NT: usize,
    > LsqV2Subsystem<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, LRQ_SZ, RAR_SZ, RAW_SZ, MB_SZ, TRACK_CAP, NT>
{
    pub fn build(sim: &mut Sim, prefix: &str, rob_id_w: u32) -> Self {
        let vlq_pt = VLQ_SZ / NT;
        let vsq_pt = VSQ_SZ / NT;
        let lq_id_w = (crate::cl::lsq_v2::config::ceil_log2(vlq_pt) + 2) as u32;
        let vsq_id_w = (crate::cl::lsq_v2::config::ceil_log2(vsq_pt) + 2) as u32;
        let max_pt = if vlq_pt > vsq_pt { vlq_pt } else { vsq_pt };
        let req_tag_idx_w = crate::cl::lsq_v2::config::ceil_log2(max_pt);

        type ParT<
            const VLQ: usize,
            const VSQ: usize,
            const PSQ: usize,
            const ORB: usize,
            const N: usize,
        > = LsqV2ParentCL<VLQ, VSQ, PSQ, ORB, N>;

        let parent = sim.add_named(
            &format!("{prefix}.parent"),
            ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::construct(
                lq_id_w,
                vsq_id_w,
                rob_id_w,
                req_tag_idx_w,
            ),
        );
        parent.borrow_mut().lrq_sz = LRQ_SZ;
        parent.borrow_mut().rar_sz = RAR_SZ;
        let vlq = sim.add_named(
            &format!("{prefix}.vlq"),
            VirtualLoadQueueCL::<VLQ_SZ, NT>::construct(),
        );
        let vsq = sim.add_named(
            &format!("{prefix}.vsq"),
            VirtualStoreQueueCL::<VSQ_SZ, NT>::construct(),
        );
        let store_set = sim.add_named(
            &format!("{prefix}.store_set"),
            StoreSetV2CL::<VSQ_SZ, NT>::construct_default(),
        );
        let rar = sim.add_named(
            &format!("{prefix}.rar"),
            LoadQueueRarCL::<RAR_SZ, NT>::construct(lq_id_w, rob_id_w, true),
        );
        let raw = sim.add_named(
            &format!("{prefix}.raw"),
            LoadQueueRawCL::<RAW_SZ, NT>::construct(vsq_id_w, rob_id_w),
        );
        let lrq = sim.add_named(
            &format!("{prefix}.lrq"),
            LoadQueueReplayCL::<LRQ_SZ, NT>::construct(lq_id_w, vsq_id_w),
        );
        let psq = sim.add_named(
            &format!("{prefix}.psq"),
            PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::construct(vsq_id_w),
        );
        let merge_buffer = sim.add_named(
            &format!("{prefix}.merge_buffer"),
            MergeBufferCL::<MB_SZ, VLQ_SZ, NT>::construct(rob_id_w, lq_id_w),
        );
        let vector_lsq = sim.add_named(
            &format!("{prefix}.vector_lsq"),
            VectorLsqCL::<TRACK_CAP, NT>::construct(rob_id_w),
        );
        let load_unit = sim.add_named(
            &format!("{prefix}.load_unit"),
            LoadUnitCL::<NT>::construct(rob_id_w),
        );
        let store_unit = sim.add_named(
            &format!("{prefix}.store_unit"),
            StoreUnitCL::<NT>::construct_default(rob_id_w),
        );
        let paired_neighbour_sink = sim.add_named(
            &format!("{prefix}.paired_neighbour_sink"),
            PairedNeighbourSinkCL::construct(),
        );

        // Bind Parent -> Child callers.
        {
            let mut p = parent.borrow_mut();
            bind(
                &mut p.c_vlq_enq,
                &vlq,
                VirtualLoadQueueCL::<VLQ_SZ, NT>::enq_alloc_ref(),
            );
            bind(
                &mut p.c_vlq_mark,
                &vlq,
                VirtualLoadQueueCL::<VLQ_SZ, NT>::mark_committed_ref(),
            );
            bind(
                &mut p.c_vlq_cancel,
                &vlq,
                VirtualLoadQueueCL::<VLQ_SZ, NT>::cancel_after_ref(),
            );
            bind(
                &mut p.c_vlq_retire,
                &vlq,
                VirtualLoadQueueCL::<VLQ_SZ, NT>::pop_by_retire_pos_ref(),
            );
            bind(
                &mut p.c_vlq_fe,
                &vlq,
                VirtualLoadQueueCL::<VLQ_SZ, NT>::deliver_lq_free_edge_ref(),
            );
            bind(
                &mut p.c_vlq_dst_init,
                &vlq,
                VirtualLoadQueueCL::<VLQ_SZ, NT>::dst_initialised_set_ref(),
            );
            bind(
                &mut p.c_vlq_rec,
                &vlq,
                VirtualLoadQueueCL::<VLQ_SZ, NT>::set_recovering_ref(),
            );
            bind(
                &mut p.c_vlq_free,
                &vlq,
                VirtualLoadQueueCL::<VLQ_SZ, NT>::free_count_ref(),
            );

            bind(
                &mut p.c_vsq_enq,
                &vsq,
                VirtualStoreQueueCL::<VSQ_SZ, NT>::enq_alloc_ref(),
            );
            bind(
                &mut p.c_vsq_retire,
                &vsq,
                VirtualStoreQueueCL::<VSQ_SZ, NT>::retire_walk_ref(),
            );
            bind(
                &mut p.c_vsq_cancel,
                &vsq,
                VirtualStoreQueueCL::<VSQ_SZ, NT>::cancel_after_ref(),
            );
            bind(
                &mut p.c_vsq_exec,
                &vsq,
                VirtualStoreQueueCL::<VSQ_SZ, NT>::set_executed_ref(),
            );
            bind(
                &mut p.c_vsq_drained,
                &vsq,
                VirtualStoreQueueCL::<VSQ_SZ, NT>::uop_drained_ref(),
            );
            bind(
                &mut p.c_vsq_free,
                &vsq,
                VirtualStoreQueueCL::<VSQ_SZ, NT>::vsq_free_ref(),
            );

            bind(
                &mut p.c_ss_check,
                &store_set,
                StoreSetV2CL::<VSQ_SZ, NT>::check_inst_ref(),
            );
            bind(
                &mut p.c_ss_alloc,
                &store_set,
                StoreSetV2CL::<VSQ_SZ, NT>::alloc_store_ref(),
            );
            bind(
                &mut p.c_ss_viol,
                &store_set,
                StoreSetV2CL::<VSQ_SZ, NT>::violation_ref(),
            );
            bind(
                &mut p.c_ss_squash,
                &store_set,
                StoreSetV2CL::<VSQ_SZ, NT>::squash_ref(),
            );
            bind(
                &mut p.c_ss_free,
                &store_set,
                StoreSetV2CL::<VSQ_SZ, NT>::free_store_ref(),
            );

            bind(
                &mut p.c_rar_release,
                &rar,
                LoadQueueRarCL::<RAR_SZ, NT>::release_ref(),
            );
            bind(
                &mut p.c_rar_squash,
                &rar,
                LoadQueueRarCL::<RAR_SZ, NT>::squash_cancel_ref(),
            );
            bind(
                &mut p.c_raw_wb,
                &raw,
                LoadQueueRawCL::<RAW_SZ, NT>::store_addr_writeback_ref(),
            );
            bind(
                &mut p.c_raw_squash,
                &raw,
                LoadQueueRawCL::<RAW_SZ, NT>::squash_cancel_ref(),
            );

            bind(
                &mut p.c_lrq_enq,
                &lrq,
                LoadQueueReplayCL::<LRQ_SZ, NT>::enqueue_ref(),
            );
            bind(
                &mut p.c_lrq_squash,
                &lrq,
                LoadQueueReplayCL::<LRQ_SZ, NT>::squash_cancel_ref(),
            );
            bind(
                &mut p.c_lrq_mdp,
                &lrq,
                LoadQueueReplayCL::<LRQ_SZ, NT>::mdp_wakeup_ref(),
            );
            bind(
                &mut p.c_lrq_tlb_wake,
                &lrq,
                LoadQueueReplayCL::<LRQ_SZ, NT>::tlb_wake_pulse_ref(),
            );
            bind(
                &mut p.c_lrq_cmt,
                &lrq,
                LoadQueueReplayCL::<LRQ_SZ, NT>::mark_committed_retire_ref(),
            );
            bind(
                &mut p.c_lrq_gen_alloc,
                &lrq,
                LoadQueueReplayCL::<LRQ_SZ, NT>::generation_alloc_ref(),
            );
            bind(
                &mut p.c_lrq_write_addr,
                &lrq,
                LoadQueueReplayCL::<LRQ_SZ, NT>::write_resolved_addr_ref(),
            );
            bind(
                &mut p.c_lrq_dc_echo_issued,
                &lrq,
                LoadQueueReplayCL::<LRQ_SZ, NT>::dcache_echo_issued_ref(),
            );
            bind(
                &mut p.c_lrq_dc_echo_landed,
                &lrq,
                LoadQueueReplayCL::<LRQ_SZ, NT>::dcache_echo_landed_ref(),
            );
            bind(
                &mut p.c_lrq_tlb_echo_issued,
                &lrq,
                LoadQueueReplayCL::<LRQ_SZ, NT>::tlb_echo_issued_ref(),
            );
            bind(
                &mut p.c_lrq_tlb_echo_landed,
                &lrq,
                LoadQueueReplayCL::<LRQ_SZ, NT>::tlb_echo_landed_ref(),
            );
            bind(
                &mut p.c_lrq_resident,
                &lrq,
                LoadQueueReplayCL::<LRQ_SZ, NT>::resident_ref(),
            );
            bind(
                &mut p.c_lrq_any_resident,
                &lrq,
                LoadQueueReplayCL::<LRQ_SZ, NT>::any_resident_ref(),
            );

            bind(
                &mut p.c_psq_resv,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::reserve_credits_ref(),
            );
            bind(
                &mut p.c_psq_waddr,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::write_addr_ref(),
            );
            bind(
                &mut p.c_psq_wdata,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::write_data_ref(),
            );
            bind(
                &mut p.c_psq_can_wb,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::set_can_wb_ref(),
            );
            bind(
                &mut p.c_psq_redirect,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::redirect_clean_ref(),
            );
            bind(
                &mut p.c_psq_cancel_ret,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::cancel_return_ref(),
            );
            bind(
                &mut p.c_psq_dc_resp,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::dcache_store_resp_ref(),
            );
            bind(
                &mut p.c_psq_tlb_resp,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::tlb_resp_ref(),
            );
            bind(
                &mut p.c_psq_settle,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::settle_pulses_ref(),
            );
            bind(
                &mut p.c_psq_zero_part,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::zero_participation_release_ref(
                ),
            );
            bind(
                &mut p.c_psq_is_chain_complete,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::is_chain_complete_ref(),
            );
            bind(
                &mut p.c_psq_free_credits,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::free_credits_read_ref(),
            );
            bind(
                &mut p.c_psq_outstanding,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::outstanding_credits_read_ref(),
            );

            bind(
                &mut p.c_mb_alloc,
                &merge_buffer,
                MergeBufferCL::<MB_SZ, VLQ_SZ, NT>::alloc_slot_ref(),
            );
            bind(
                &mut p.c_mb_ctx,
                &merge_buffer,
                MergeBufferCL::<MB_SZ, VLQ_SZ, NT>::vec_exec_context_ref(),
            );
            bind(
                &mut p.c_mb_beat,
                &merge_buffer,
                MergeBufferCL::<MB_SZ, VLQ_SZ, NT>::cflow_return_beat_ref(),
            );
            bind(
                &mut p.c_mb_fault,
                &merge_buffer,
                MergeBufferCL::<MB_SZ, VLQ_SZ, NT>::cflow_return_fault_ref(),
            );
            bind(
                &mut p.c_mb_squash,
                &merge_buffer,
                MergeBufferCL::<MB_SZ, VLQ_SZ, NT>::squash_ref(),
            );
            bind(
                &mut p.c_mb_fs_free,
                &merge_buffer,
                MergeBufferCL::<MB_SZ, VLQ_SZ, NT>::fault_state_free_ref(),
            );

            bind(
                &mut p.c_vlsq_acc,
                &vector_lsq,
                VectorLsqCL::<TRACK_CAP, NT>::accept_vec_uop_ref(),
            );
            bind(
                &mut p.c_vlsq_fl,
                &vector_lsq,
                VectorLsqCL::<TRACK_CAP, NT>::free_load_on_exec_ref(),
            );
            bind(
                &mut p.c_vlsq_sdd,
                &vector_lsq,
                VectorLsqCL::<TRACK_CAP, NT>::set_store_delivery_done_ref(),
            );
            bind(
                &mut p.c_vlsq_squash,
                &vector_lsq,
                VectorLsqCL::<TRACK_CAP, NT>::squash_ref(),
            );

            bind(
                &mut p.c_lu_exec,
                &load_unit,
                LoadUnitCL::<NT>::execute_load_ref(),
            );
            bind(
                &mut p.c_lu_exec_vec,
                &load_unit,
                LoadUnitCL::<NT>::execute_vec_load_ref(),
            );
            bind(
                &mut p.c_lu_reissue,
                &load_unit,
                LoadUnitCL::<NT>::lrq_reissue_ref(),
            );
            bind(
                &mut p.c_lu_tlb_res,
                &load_unit,
                LoadUnitCL::<NT>::deliver_tlb_result_ref(),
            );
            bind(
                &mut p.c_lu_tlb_ack,
                &load_unit,
                LoadUnitCL::<NT>::ack_s0_translate_ref(),
            );
            bind(
                &mut p.c_lu_dc_resp,
                &load_unit,
                LoadUnitCL::<NT>::deliver_dcache_resp_ref(),
            );
            bind(
                &mut p.c_lu_redir,
                &load_unit,
                LoadUnitCL::<NT>::set_redirect_filter_ref(),
            );
            bind(
                &mut p.c_lu_kill,
                &load_unit,
                LoadUnitCL::<NT>::kill_cflow_ref(),
            );
            bind(
                &mut p.c_lu_s3_out,
                &load_unit,
                LoadUnitCL::<NT>::read_s3_out_ref(),
            );
            bind(
                &mut p.c_lu_pa_out,
                &load_unit,
                LoadUnitCL::<NT>::read_pa_req_out_ref(),
            );
            bind(
                &mut p.c_lu_s0_tlb,
                &load_unit,
                LoadUnitCL::<NT>::peek_s0_translate_req_ref(),
            );
            bind(
                &mut p.c_lu_paired_candidate,
                &load_unit,
                LoadUnitCL::<NT>::peek_s0_paired_candidate_ref(),
            );
            bind(
                &mut p.c_lu_paired_accepted,
                &load_unit,
                LoadUnitCL::<NT>::deliver_paired_accepted_ref(),
            );
            bind(
                &mut p.c_lu_paired_status,
                &load_unit,
                LoadUnitCL::<NT>::deliver_paired_status_ref(),
            );
            bind(
                &mut p.c_lu_paired_resp,
                &load_unit,
                LoadUnitCL::<NT>::deliver_paired_resp_ref(),
            );
            bind(
                &mut p.c_lu_direct_outcome,
                &load_unit,
                LoadUnitCL::<NT>::deliver_direct_dtlb_outcome_ref(),
            );
            bind(
                &mut p.c_lu_fwd_query,
                &load_unit,
                LoadUnitCL::<NT>::peek_s2_fwd_query_ref(),
            );
            bind(
                &mut p.c_lu_fwd_issued,
                &load_unit,
                LoadUnitCL::<NT>::deliver_fwd_query_issued_ref(),
            );
            bind(
                &mut p.c_lu_fwd_resp,
                &load_unit,
                LoadUnitCL::<NT>::deliver_fwd_resp_ref(),
            );
            bind(
                &mut p.c_psq_fwd_query,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::forward_query_ref(),
            );
            bind(
                &mut p.c_psq_fwd_resp,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::read_forward_resp_ref(),
            );
            bind(
                &mut p.ext_wakeup,
                &paired_neighbour_sink,
                PairedNeighbourSinkCL::<NT>::recv_wakeup_ref(),
            );
            bind(
                &mut p.ext_kill_rc,
                &paired_neighbour_sink,
                PairedNeighbourSinkCL::<NT>::recv_kill_rc_ref(),
            );
            bind(
                &mut p.ext_store_replay,
                &paired_neighbour_sink,
                PairedNeighbourSinkCL::<NT>::recv_store_replay_ref(),
            );
            bind(
                &mut p.ext_paired_prologue,
                &paired_neighbour_sink,
                PairedNeighbourSinkCL::<NT>::recv_prologue_ref(),
            );
            bind(
                &mut p.ext_paired_continuation,
                &paired_neighbour_sink,
                PairedNeighbourSinkCL::<NT>::recv_continuation_ref(),
            );
            bind(
                &mut p.ext_direct_dtlb_req,
                &paired_neighbour_sink,
                PairedNeighbourSinkCL::<NT>::recv_direct_req_ref(),
            );
            bind(
                &mut p.ext_bc_contribution,
                &paired_neighbour_sink,
                PairedNeighbourSinkCL::<NT>::recv_bc_ref(),
            );
            bind(
                &mut p.ext_sbuf_empty,
                &paired_neighbour_sink,
                PairedNeighbourSinkCL::<NT>::sbuf_empty_ref(),
            );
            bind(
                &mut p.ext_dest_release_push,
                &paired_neighbour_sink,
                PairedNeighbourSinkCL::<NT>::recv_dest_release_ref(),
            );

            bind(
                &mut p.c_su_sta,
                &store_unit,
                StoreUnitCL::<NT>::execute_store_addr_ref(),
            );
            bind(
                &mut p.c_su_sta_vec,
                &store_unit,
                StoreUnitCL::<NT>::execute_vec_store_ref(),
            );
            bind(
                &mut p.c_su_std,
                &store_unit,
                StoreUnitCL::<NT>::execute_store_data_ref(),
            );
            bind(
                &mut p.c_su_set_rsv,
                &store_unit,
                StoreUnitCL::<NT>::set_reservation_ref(),
            );
            bind(
                &mut p.c_su_snoop,
                &store_unit,
                StoreUnitCL::<NT>::snoop_inv_ref(),
            );
            bind(
                &mut p.c_su_sta_s1,
                &store_unit,
                StoreUnitCL::<NT>::read_sta_s1_ref(),
            );
            bind(
                &mut p.c_su_zero_part,
                &store_unit,
                StoreUnitCL::<NT>::read_zero_part_ref(),
            );
            bind(
                &mut p.c_su_vstd,
                &store_unit,
                StoreUnitCL::<NT>::read_vstd_for_uop_ref(),
            );
            bind(
                &mut p.c_su_fault_latch,
                &store_unit,
                StoreUnitCL::<NT>::read_fault_latch_ref(),
            );
            bind(
                &mut p.c_su_vstd_delivered,
                &store_unit,
                StoreUnitCL::<NT>::mark_vstd_delivered_ref(),
            );
            bind(
                &mut p.c_su_amo,
                &store_unit,
                StoreUnitCL::<NT>::amo_old_value_ref(),
            );
            bind(
                &mut p.c_su_squash,
                &store_unit,
                StoreUnitCL::<NT>::squash_ref(),
            );
            bind(
                &mut p.c_lrq_status,
                &lrq,
                LoadQueueReplayCL::<LRQ_SZ, NT>::update_status_ref(),
            );
            bind(
                &mut p.c_lrq_amo_std,
                &lrq,
                LoadQueueReplayCL::<LRQ_SZ, NT>::mark_amo_std_done_ref(),
            );
            bind(
                &mut p.c_lu_gate_tick,
                &load_unit,
                LoadUnitCL::<NT>::deliver_gate_tick_ref(),
            );
            bind(
                &mut p.c_lu_amo_std,
                &load_unit,
                LoadUnitCL::<NT>::deliver_amo_std_done_ref(),
            );
            bind(
                &mut p.c_lu_pa_accepted,
                &load_unit,
                LoadUnitCL::<NT>::deliver_pa_accepted_ref(),
            );
            bind(
                &mut p.c_lrq_stale,
                &lrq,
                LoadQueueReplayCL::<LRQ_SZ, NT>::stale_target_ref(),
            );
            bind(
                &mut p.c_rar_full,
                &rar,
                LoadQueueRarCL::<RAR_SZ, NT>::rar_full_ref(),
            );
            bind(
                &mut p.c_raw_full,
                &raw,
                LoadQueueRawCL::<RAW_SZ, NT>::raw_full_ref(),
            );
            bind(
                &mut p.c_rar_stale,
                &rar,
                LoadQueueRarCL::<RAR_SZ, NT>::stale_target_ref(),
            );
            bind(
                &mut p.c_vsq_entry_live,
                &vsq,
                VirtualStoreQueueCL::<VSQ_SZ, NT>::entry_live_ref(),
            );
            bind(
                &mut p.c_vsq_resp_frontier,
                &vsq,
                VirtualStoreQueueCL::<VSQ_SZ, NT>::resp_frontier_pos_ref(),
            );
            bind(
                &mut p.c_vsq_resp_set,
                &vsq,
                VirtualStoreQueueCL::<VSQ_SZ, NT>::set_resp_pending_ref(),
            );
            bind(
                &mut p.c_vsq_resp_clr,
                &vsq,
                VirtualStoreQueueCL::<VSQ_SZ, NT>::clear_resp_pending_ref(),
            );
            bind(
                &mut p.c_vsq_dest_rel,
                &vsq,
                VirtualStoreQueueCL::<VSQ_SZ, NT>::mark_dest_release_pending_ref(),
            );
            bind(
                &mut p.c_vsq_barrier_hold,
                &vsq,
                VirtualStoreQueueCL::<VSQ_SZ, NT>::barrier_hold_ref(),
            );
            bind(
                &mut p.c_vsq_held_dests,
                &vsq,
                VirtualStoreQueueCL::<VSQ_SZ, NT>::held_dests_ref(),
            );
            bind(
                &mut p.c_psq_eorn,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::eorn_read_ref(),
            );
            bind(
                &mut p.c_psq_ld_wb,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::ld_wb_tick_ref(),
            );
            bind(
                &mut p.c_psq_drain_ack,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::drain_ack_ref(),
            );
            bind(
                &mut p.c_psq_chain,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::read_chain_ref(),
            );
            bind(
                &mut p.c_lu_excl_clear,
                &load_unit,
                LoadUnitCL::<NT>::excl_clear_ref(),
            );
            bind(
                &mut p.c_vlq_entry_alloc,
                &vlq,
                VirtualLoadQueueCL::<VLQ_SZ, NT>::entry_allocated_ref(),
            );
            bind(
                &mut p.c_lu_non_spec,
                &load_unit,
                LoadUnitCL::<NT>::notify_non_spec_head_ref(),
            );
            bind(
                &mut p.c_lu_s2_rar,
                &load_unit,
                LoadUnitCL::<NT>::peek_s2_rar_query_ref(),
            );
            bind(
                &mut p.c_lu_s2_raw,
                &load_unit,
                LoadUnitCL::<NT>::peek_s2_raw_reg_ref(),
            );
            bind(
                &mut p.c_lu_rar_resp,
                &load_unit,
                LoadUnitCL::<NT>::deliver_rar_resp_ref(),
            );
            bind(
                &mut p.c_lu_raw_resp,
                &load_unit,
                LoadUnitCL::<NT>::deliver_raw_resp_ref(),
            );
            bind(
                &mut p.c_psq_alloc_txn,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::alloc_tlb_txn_ref(),
            );
            bind(
                &mut p.c_psq_drain_pa,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::peek_drain_pa_ref(),
            );
            bind(
                &mut p.c_psq_frontiers,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::frontiers_read_ref(),
            );
            bind(
                &mut p.c_psq_uop_info,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::read_uop_entry_info_ref(),
            );
            bind(
                &mut p.c_psq_replay_search,
                &psq,
                PhysicalStoreQueueCL::<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>::replay_search_ref(),
            );
            bind(
                &mut p.c_rar_alloc,
                &rar,
                LoadQueueRarCL::<RAR_SZ, NT>::alloc_and_query_ref(),
            );
            bind(
                &mut p.c_rar_frontier,
                &rar,
                LoadQueueRarCL::<RAR_SZ, NT>::update_frontier_ref(),
            );
            bind(
                &mut p.c_rar_resp,
                &rar,
                LoadQueueRarCL::<RAR_SZ, NT>::read_resp_ref(),
            );
            bind(
                &mut p.c_rar_revoke,
                &rar,
                LoadQueueRarCL::<RAR_SZ, NT>::revoke_ref(),
            );
            bind(
                &mut p.c_raw_frontier,
                &raw,
                LoadQueueRawCL::<RAW_SZ, NT>::update_frontier_ref(),
            );
            bind(
                &mut p.c_raw_reg,
                &raw,
                LoadQueueRawCL::<RAW_SZ, NT>::register_ref(),
            );
            bind(
                &mut p.c_raw_resp,
                &raw,
                LoadQueueRawCL::<RAW_SZ, NT>::read_resp_ref(),
            );
            bind(
                &mut p.c_raw_revoke,
                &raw,
                LoadQueueRawCL::<RAW_SZ, NT>::revoke_ref(),
            );
            bind(
                &mut p.c_ss_addr_ready,
                &store_set,
                StoreSetV2CL::<VSQ_SZ, NT>::mark_store_addr_ready_ref(),
            );
            bind(
                &mut p.c_vlq_amo,
                &vlq,
                VirtualLoadQueueCL::<VLQ_SZ, NT>::release_amo_hold_ref(),
            );
            bind(
                &mut p.c_vlq_ld_wb,
                &vlq,
                VirtualLoadQueueCL::<VLQ_SZ, NT>::ld_wb_ptr_ref(),
            );
            bind(
                &mut p.c_vlq_ld_wb_pos,
                &vlq,
                VirtualLoadQueueCL::<VLQ_SZ, NT>::ld_wb_pos_ref(),
            );
            bind(
                &mut p.c_vsq_barrier_proc,
                &vsq,
                VirtualStoreQueueCL::<VSQ_SZ, NT>::set_barrier_processed_ref(),
            );
            bind(
                &mut p.c_vsq_find_rob,
                &vsq,
                VirtualStoreQueueCL::<VSQ_SZ, NT>::find_by_rob_ref(),
            );
            bind(
                &mut p.c_vsq_sc_pend,
                &vsq,
                VirtualStoreQueueCL::<VSQ_SZ, NT>::oldest_sc_pending_ref(),
            );
            bind(
                &mut p.c_vsq_sc_pend_clr,
                &vsq,
                VirtualStoreQueueCL::<VSQ_SZ, NT>::clear_sc_verdict_pending_ref(),
            );
            bind(
                &mut p.c_vsq_sc_pend_set,
                &vsq,
                VirtualStoreQueueCL::<VSQ_SZ, NT>::set_sc_verdict_pending_ref(),
            );
            bind(
                &mut p.c_su_amo_res,
                &store_unit,
                StoreUnitCL::<NT>::read_amo_res_ref(),
            );
            bind(
                &mut p.c_su_clear_rsv,
                &store_unit,
                StoreUnitCL::<NT>::clear_reservation_ref(),
            );
            bind(
                &mut p.c_su_eval_sc,
                &store_unit,
                StoreUnitCL::<NT>::eval_sc_verdict_ref(),
            );
            bind(
                &mut p.c_su_s0_tlb,
                &store_unit,
                StoreUnitCL::<NT>::peek_s0_translate_req_ref(),
            );
            bind(
                &mut p.c_su_tlb_sent,
                &store_unit,
                StoreUnitCL::<NT>::mark_s0_tlb_sent_ref(),
            );
            bind(
                &mut p.c_su_tlb_res,
                &store_unit,
                StoreUnitCL::<NT>::deliver_tlb_result_ref(),
            );
        }

        // Bind Child -> Parent feedback callers (all buffered on Parent -> zero §5 cycles).
        {
            let mut v = vsq.borrow_mut();
            bind(
                &mut v.out_set_can_wb,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_vsq_can_wb_ref(),
            );
            bind(
                &mut v.out_redirect_clean,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_vsq_redirect_ref(),
            );
            bind(
                &mut v.out_free_notify,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_vsq_free_ref(),
            );
            bind(
                &mut v.out_consumed_heads,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_vsq_consumed_ref(),
            );
        }
        bind(
            &mut store_set.borrow_mut().out_mdp_wakeup,
            &parent,
            ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_ss_wakeup_ref(),
        );
        bind(
            &mut raw.borrow_mut().out_p3,
            &parent,
            ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_raw_p3_ref(),
        );
        {
            let mut l = lrq.borrow_mut();
            bind(
                &mut l.out_reissue,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_lrq_reissue_ref(),
            );
            bind(
                &mut l.out_kill_cflow,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_lrq_kill_ref(),
            );
            bind(
                &mut l.out_breaker,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_lrq_breaker_ref(),
            );
            bind(
                &mut l.out_free_edge,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_lrq_fe_ref(),
            );
        }
        {
            let mut p = psq.borrow_mut();
            bind(
                &mut p.out_drain_pa,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_psq_drain_ref(),
            );
            bind(
                &mut p.out_uop_drained,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_psq_uop_drained_ref(),
            );
            bind(
                &mut p.out_reissue_tlb,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_psq_reissue_tlb_ref(),
            );
            bind(
                &mut p.out_deferred_raw,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_psq_def_raw_ref(),
            );
            bind(
                &mut p.out_async_fault,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_psq_afault_ref(),
            );
            bind(
                &mut p.out_nc_sc_verdict,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_psq_ncsc_ref(),
            );
            bind(
                &mut p.out_resp_pending,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_psq_resp_pending_ref(),
            );
        }
        {
            let mut m = merge_buffer.borrow_mut();
            bind(
                &mut m.out_vrf_write,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_mb_vrf_ref(),
            );
            bind(
                &mut m.out_create_vec_load,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_mb_create_ref(),
            );
            bind(
                &mut m.out_dst_init,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_mb_dst_init_ref(),
            );
            bind(
                &mut m.out_drop_name,
                &parent,
                ParT::<VLQ_SZ, VSQ_SZ, PSQ_SZ, ORB_SZ, NT>::fb_recv_mb_drop_ref(),
            );
        }
        Self {
            parent,
            vlq,
            vsq,
            store_set,
            rar,
            raw,
            lrq,
            psq,
            merge_buffer,
            vector_lsq,
            load_unit,
            store_unit,
            paired_neighbour_sink,
        }
    }
}
