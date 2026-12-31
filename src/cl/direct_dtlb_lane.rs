//! Composed paired-load direct DTLB lane adapter (ADR-0005,
//! L1DCache sections 1.1/1.3/1.4): bridge-side readiness for the
//! `DirectDtlbReq`/`DirectDtlbResp` interface the LSQ Parent
//! joint router already issues, without touching `MMUCL` (the
//! MMU slice owns fixed translation lanes inside the MMU).
//!
//! Contract:
//! - Joint acceptance: `ready()` is the direct-ready leg of the
//!   Parent C0 check. A refusal (`accept` error / not ready)
//!   creates no translation or cache obligation.
//! - `accept` at C0 returns the `TranslateReq` to present to the
//!   MMU. `DirectDtlbReq` carries no translation context, so the
//!   bridge supplies `DirectDtlbContext` (MMU spec 3.1: context
//!   rides each request); the adapter fabricates none of it.
//! - Fast slot: a result delivered through `on_result` before
//!   `deadline()` is the C1 result to the LSQ (`Hit`/`Fault`). At the
//!   deadline every still-pending fast slot emits exactly one
//!   `FastMiss`; the walk and its echo stay live and the slot is
//!   NOT freed.
//! - Late result: the first result after `FastMiss` is the final
//!   walk outcome (`Hit`/`Fault`), delivered once; it must never
//!   consume a continuation slot (Parent enforces that side).
//! - Identity: the MMU `tag` encodes slot+generation, so a stale
//!   or duplicate result for a reused slot is dropped and
//!   counted, never delivered to a younger request.
//!
//! Composed wiring (`DirectDtlbLaneCL` below, bound in
//! `O3Cpu::build`): the Parent direct request and the legacy
//! bridge translation stream merge here, off the registered
//! bridge queues, so a DTLB hit answers at C1 (MMU spec section
//! 5: accept C0, hit response C1) and the Parent drives the
//! reserved-lane continuation in that same cycle. Context is
//! read per request from the CSR file (`read_vm_context`, the
//! same source the LSQ bridge uses for legacy translation) and
//! the squash epoch from the LSQ core bridge; nothing is
//! fabricated. Three of the seven MMU data lanes are reserved
//! for direct load presentation: legacy (store, vector, PSQ
//! reissue and refused-load fallback) presentation is capped
//! at four in flight, direct requests present first, and the
//! direct tag space (`DIRECT_TAG_BIT`) is disjoint from the
//! legacy tag space, so a store or vector result can never be
//! delivered as a direct outcome or the reverse. A slot whose
//! result has not arrived at the C1 deadline emits exactly one
//! `FastMiss` (continuation `pa_valid = 0`); the late final
//! result then delivers once and never drives a continuation
//! (Parent enforces that side). Joint refusal is the direct
//! callee ready: a full tracker refuses at C0 and creates no
//! translation or cache obligation. Fence and external-TLBI
//! notices route through the lane before the MMU: translated
//! work the MMU epoch-kills (it answers nobody) is re-presented
//! by the lane under the new generation, so direct slots and
//! the legacy in-flight cap never leak; identity work, whose
//! answers continue across the epoch, is not re-presented.

use crate::cl::types::{
    DirectDtlbReq, DirectDtlbResp, MMUFence, TranslateReq, TranslateResult, VMContext,
    DIRECT_DTLB_FAST_MISS, DIRECT_DTLB_FAULT, DIRECT_DTLB_HIT, FAULT_NONE,
    MMU_CMD_LD, MMU_CMD_LD_X, TRANSLATE_REQ_EMPTY, TRANSLATE_RESULT_EMPTY,
};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Next, Pending, PendingBatch};

/// Direct-lane tag identity bit. Legacy LSQ translation tags
/// stay below bit 16 (`V2_TAG_BIT` form in the core bridge);
/// direct tags carry this bit plus a 16-bit generation and the
/// tracker slot, so the two result streams demultiplex exactly
/// and a stale generation is distinguishable after slot reuse.
pub const DIRECT_TAG_BIT: usize = 1usize << 24;
/// Direct tracker capacity: accepted paired loads whose final
/// translation has not landed. A full tracker is the C0 joint
/// refusal; the load then keeps the legacy translate path.
pub const DIRECT_LANE_SLOTS: usize = 12;
/// Reserved direct presentation lanes (the three load ports of
/// the seven MMU data lanes, ADR-0005 fixed load-side lanes).
pub const DIRECT_RESERVED_LANES: usize = 3;
/// Legacy translation in-flight cap: the remaining four MMU
/// data lanes (store, vector, PSQ reissue, fallback).
pub const LEGACY_DTLB_INFLIGHT_CAP: usize = 4;
const LEGACY_Q_DEPTH: usize = 16;

fn direct_tag(slot: usize, generation: u64) -> usize {
    DIRECT_TAG_BIT | (((generation & 0xFFFF) as usize) << 8) | (slot & 0xFF)
}

/// Translation context the bridge supplies per request (MMU
/// spec 3.1 fields absent from `DirectDtlbReq`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirectDtlbContext {
    pub cur_priv: u8,
    pub mprv: bool,
    pub mpp: u8,
    pub sum: bool,
    pub mxr: bool,
    pub vs_sum: bool,
    pub vs_mxr: bool,
    pub spvp: bool,
    pub mpv: bool,
    pub v: bool,
    pub satp: u64,
    pub vsatp: u64,
    pub hgatp: u64,
    pub hade_m: bool,
    pub hade_h: bool,
    pub menvcfg_pbmt: bool,
    pub henvcfg_pbmt: bool,
    pub epoch: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectLaneError {
    /// No free slot: joint acceptance must refuse at C0.
    NotReady,
}

#[derive(Clone, Copy, Debug)]
struct LaneSlot {
    valid: bool,
    req: DirectDtlbReq,
    generation: u64,
    fast_missed: bool,
}

const LANE_SLOT_EMPTY: LaneSlot = LaneSlot {
    valid: false,
    req: DirectDtlbReq {
        lane: 0,
        tid: 0,
        idx: 0,
        is_frag1: false,
        cflow_hint: 0,
        vaddr: 0,
        size: 0,
        force_virt: false,
        load_execute: false,
    },
    generation: 0,
    fast_missed: false,
};

/// Fixed-capacity direct lane (default 3 load lanes, ADR-0005
/// acceptance groups). No allocation; synthesizable subset.
#[derive(Clone, Debug)]
pub struct DirectDtlbLane<const N: usize = 3> {
    slots: [LaneSlot; N],
    next_generation: u64,
    pub accepted: u64,
    pub fast_hits: u64,
    pub fast_faults: u64,
    pub fast_misses: u64,
    pub late_results: u64,
    pub stale_dropped: u64,
}

impl<const N: usize> Default for DirectDtlbLane<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> DirectDtlbLane<N> {
    pub fn new() -> Self {
        assert!(N >= 1);
        DirectDtlbLane {
            slots: [LANE_SLOT_EMPTY; N],
            next_generation: 1,
            accepted: 0,
            fast_hits: 0,
            fast_faults: 0,
            fast_misses: 0,
            late_results: 0,
            stale_dropped: 0,
        }
    }

    /// Direct-ready leg of Parent joint acceptance at C0.
    pub fn ready(&self) -> bool {
        self.slots.iter().any(|s| !s.valid)
    }

    pub fn live(&self) -> usize {
        self.slots.iter().filter(|s| s.valid).count()
    }

    fn tag(slot: usize, generation: u64) -> usize {
        direct_tag(slot, generation)
    }

    /// Accept at C0 and return the MMU request to present.
    /// Load class only: paired loads are the sole users; store
    /// and vector translation keep their own paths.
    pub fn accept(
        &mut self,
        req: DirectDtlbReq,
        ctx: DirectDtlbContext,
    ) -> Result<TranslateReq, DirectLaneError> {
        let slot = self
            .slots
            .iter()
            .position(|s| !s.valid)
            .ok_or(DirectLaneError::NotReady)?;
        let generation = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1);
        self.slots[slot] = LaneSlot {
            valid: true,
            req,
            generation,
            fast_missed: false,
        };
        self.accepted += 1;
        Ok(TranslateReq {
            tag: Self::tag(slot, generation),
            vaddr: req.vaddr,
            tid: req.tid,
            cmd: if req.load_execute { MMU_CMD_LD_X } else { MMU_CMD_LD },
            epoch: ctx.epoch,
            tlb_hint: req.cflow_hint as u64,
            force_virt: req.force_virt,
            size: req.size,
            cur_priv: ctx.cur_priv,
            mprv: ctx.mprv,
            mpp: ctx.mpp,
            sum: ctx.sum,
            mxr: ctx.mxr,
            vs_sum: ctx.vs_sum,
            vs_mxr: ctx.vs_mxr,
            spvp: ctx.spvp,
            mpv: ctx.mpv,
            v: ctx.v,
            satp: ctx.satp,
            vsatp: ctx.vsatp,
            hgatp: ctx.hgatp,
            hade_m: ctx.hade_m,
            hade_h: ctx.hade_h,
            menvcfg_pbmt: ctx.menvcfg_pbmt,
            henvcfg_pbmt: ctx.henvcfg_pbmt,
        })
    }

    fn resp(
        req: DirectDtlbReq,
        outcome: u8,
        paddr: u64,
        memory_type: u8,
        fault: crate::cl::types::FaultInfo,
    ) -> DirectDtlbResp {
        DirectDtlbResp {
            lane: req.lane,
            tid: req.tid,
            idx: req.idx,
            is_frag1: req.is_frag1,
            cflow_hint: req.cflow_hint,
            outcome,
            paddr,
            memory_type,
            fault,
        }
    }

    /// Deliver an MMU result. Returns the LSQ-bound response, or
    /// `None` for a stale/duplicate result (dropped, counted).
    /// A final outcome frees the slot exactly once.
    pub fn on_result(&mut self, result: TranslateResult) -> Option<DirectDtlbResp> {
        if result.tag & DIRECT_TAG_BIT == 0 {
            self.stale_dropped += 1;
            return None;
        }
        let slot = result.tag & 0xFF;
        let generation = ((result.tag >> 8) & 0xFFFF) as u64;
        let s = self.slots.get(slot).copied()?;
        if !s.valid || (s.generation & 0xFFFF) != generation {
            self.stale_dropped += 1;
            return None;
        }
        self.slots[slot].valid = false;
        let (outcome, paddr) = if result.fault.fault_valid {
            (DIRECT_DTLB_FAULT, 0)
        } else {
            (DIRECT_DTLB_HIT, result.paddr)
        };
        if s.fast_missed {
            self.late_results += 1;
        } else if outcome == DIRECT_DTLB_HIT {
            self.fast_hits += 1;
        } else {
            self.fast_faults += 1;
        }
        Some(Self::resp(
            s.req,
            outcome,
            paddr,
            result.memory_type,
            result.fault,
        ))
    }

    /// C1 deadline: emit one FastMiss per pending fast slot.
    /// Slots stay live for the late walk result. Calling again
    /// emits nothing for already-missed slots (exactly once).
    pub fn deadline(&mut self) -> [Option<DirectDtlbResp>; N] {
        let mut out = [None; N];
        for (i, s) in self.slots.iter_mut().enumerate() {
            if s.valid && !s.fast_missed {
                s.fast_missed = true;
                self.fast_misses += 1;
                out[i] = Some(Self::resp(
                    s.req,
                    DIRECT_DTLB_FAST_MISS,
                    0,
                    crate::cl::types::MEM_TYPE_CACHEABLE,
                    FAULT_NONE,
                ));
            }
        }
        out
    }
}

// ---------------------------------------------------------------------
// Composed direct DTLB lane (`DirectDtlbLaneCL`)
//
// Two `once` actions keep the fast path combinationally acyclic:
// `up_req` consumes Parent direct requests (bypass) and legacy
// bridge requests, reads CSR context + squash epoch, and presents
// to the MMU in the acceptance cycle; `up_resp` consumes MMU
// results (bypass), delivers direct outcomes to the Parent in the
// response cycle (C1 for a hit), forwards legacy results to the
// registered bridge queue, and emits the C1 `FastMiss` deadline
// for slots still pending. Slot state merges in `commit` from
// the two actions' disjoint deltas (allocations and presentation
// from `up_req`; frees and deadline marks from `up_resp`).

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct DirectSlot {
    valid: bool,
    req: DirectDtlbReq,
    treq: TranslateReq,
    generation: u64,
    presented: bool,
    deadline_pending: bool,
    fast_missed: bool,
    /// Lane fence/TLBI kill generations at last presentation.
    /// A translated slot presented under an older generation
    /// was epoch-killed by the MMU and re-presents.
    kill_epoch: u64,
    tlbi_epoch: u64,
}

const DIRECT_SLOT_EMPTY: DirectSlot = DirectSlot {
    valid: false,
    req: DirectDtlbReq {
        lane: 0,
        tid: 0,
        idx: 0,
        is_frag1: false,
        cflow_hint: 0,
        vaddr: 0,
        size: 0,
        force_virt: false,
        load_execute: false,
    },
    treq: TRANSLATE_REQ_EMPTY,
    generation: 0,
    presented: false,
    deadline_pending: false,
    fast_missed: false,
    kill_epoch: 0,
    tlbi_epoch: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct AllocDelta {
    slots: [DirectSlot; DIRECT_LANE_SLOTS],
    mask: u16,
    alloc_count: usize,
    presented_count: usize,
    legacy_presented: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct RespDelta {
    slots: [DirectSlot; DIRECT_LANE_SLOTS],
    mask: u16,
    fast_hits: usize,
    fast_faults: usize,
    fast_misses: usize,
    late_results: usize,
    stale_dropped: usize,
    legacy_results: usize,
    legacy_remove_mask: u8,
    fence_kill: bool,
    tlbi_kill_mask: u64,
    kill_represent: usize,
}

impl Default for AllocDelta {
    fn default() -> Self {
        AllocDelta {
            slots: [DIRECT_SLOT_EMPTY; DIRECT_LANE_SLOTS],
            mask: 0,
            alloc_count: 0,
            presented_count: 0,
            legacy_presented: 0,
        }
    }
}

impl Default for RespDelta {
    fn default() -> Self {
        RespDelta {
            slots: [DIRECT_SLOT_EMPTY; DIRECT_LANE_SLOTS],
            mask: 0,
            fast_hits: 0,
            fast_faults: 0,
            fast_misses: 0,
            late_results: 0,
            stale_dropped: 0,
            legacy_results: 0,
            legacy_remove_mask: 0,
            fence_kill: false,
            tlbi_kill_mask: 0,
            kill_represent: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct LegacyInflight {
    valid: bool,
    treq: TranslateReq,
    kill_epoch: u64,
    tlbi_epoch: u64,
}

const LEGACY_INFLIGHT_EMPTY: LegacyInflight = LegacyInflight {
    valid: false,
    treq: TRANSLATE_REQ_EMPTY,
    kill_epoch: 0,
    tlbi_epoch: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct LegacyQueue {
    data: [TranslateReq; LEGACY_Q_DEPTH],
    head: usize,
    count: usize,
}

const LEGACY_QUEUE_EMPTY: LegacyQueue = LegacyQueue {
    data: [TRANSLATE_REQ_EMPTY; LEGACY_Q_DEPTH],
    head: 0,
    count: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct LegacyResultQueue {
    data: [TranslateResult; LEGACY_Q_DEPTH],
    head: usize,
    count: usize,
}

const LEGACY_RESULT_QUEUE_EMPTY: LegacyResultQueue = LegacyResultQueue {
    data: [TRANSLATE_RESULT_EMPTY; LEGACY_Q_DEPTH],
    head: 0,
    count: 0,
};

#[cl_component]
pub struct DirectDtlbLaneCL<const NT: usize = 1> {
    #[state(default = [DIRECT_SLOT_EMPTY; DIRECT_LANE_SLOTS])]
    pub state_slots: [DirectSlot; DIRECT_LANE_SLOTS],
    #[state(default = 1)]
    state_next_generation: u64,
    /// Free tracker slots, maintained in `commit` for the
    /// joint-acceptance ready guard.
    #[state(default = DIRECT_LANE_SLOTS)]
    pub state_free_count: usize,
    #[state(default = LEGACY_QUEUE_EMPTY)]
    legacy_q: LegacyQueue,
    #[state(default = LEGACY_RESULT_QUEUE_EMPTY)]
    legacy_result_q: LegacyResultQueue,
    #[state(default = 0)]
    pub state_legacy_inflight: usize,
    /// Presented legacy requests, for epoch-kill re-presentation
    /// and exact in-flight accounting. Capacity is the cap.
    #[state(default = [LEGACY_INFLIGHT_EMPTY; LEGACY_DTLB_INFLIGHT_CAP])]
    legacy_inflight_table: [LegacyInflight; LEGACY_DTLB_INFLIGHT_CAP],
    /// Kill generations: incremented in `commit` when a fence /
    /// TLBI notice is forwarded to the MMU. Work presented
    /// under an older generation re-presents next cycle.
    #[state(default = 0)]
    pub state_fence_kill_epoch: u64,
    #[state(default = [0; NT])]
    pub state_tlbi_kill_epoch: [u64; NT],
    #[state(default = false)]
    fence_hold_valid: bool,
    #[state(default = MMUFence { form: 0, scope: crate::cl::types::MMUFenceScope { addr: None, asid: None, vmid: None } })]
    fence_hold: MMUFence,

    // Exactly-once counters (observation; no control use).
    #[state(default = 0)]
    pub state_accepted: u64,
    #[state(default = 0)]
    pub state_presented: u64,
    #[state(default = 0)]
    pub state_fast_hits: u64,
    #[state(default = 0)]
    pub state_fast_faults: u64,
    #[state(default = 0)]
    pub state_fast_misses: u64,
    #[state(default = 0)]
    pub state_late_results: u64,
    #[state(default = 0)]
    pub state_stale_dropped: u64,
    #[state(default = 0)]
    pub state_legacy_presented: u64,
    #[state(default = 0)]
    pub state_legacy_results: u64,
    #[state(default = 0)]
    pub state_kill_represent: u64,

    #[pending(vis = bypass)]
    pending_direct_req: PendingBatch<DirectDtlbReq, DIRECT_RESERVED_LANES>,
    #[pending(vis = bypass)]
    pending_legacy_req: PendingBatch<TranslateReq, 8>,
    #[pending(vis = bypass)]
    pending_result: PendingBatch<TranslateResult, 8>,
    #[pending(vis = bypass)]
    pending_fence: Pending<MMUFence>,
    #[pending(vis = bypass)]
    pending_tlbi: PendingBatch<usize, 4>,
    #[pending]
    alloc_delta: Pending<AllocDelta>,
    #[pending]
    resp_delta: Pending<RespDelta>,
    #[next]
    legacy_q_next: Next<LegacyQueue>,
    #[next]
    legacy_result_q_next: Next<LegacyResultQueue>,
    #[next]
    legacy_inflight_table_next: Next<[LegacyInflight; LEGACY_DTLB_INFLIGHT_CAP]>,
    #[next]
    fence_hold_valid_next: Next<bool>,
    #[next]
    fence_hold_next: Next<MMUFence>,

    /// Per-request translation context from the CSR file, the
    /// same source legacy LSQ translation reads.
    #[caller]
    pub csr_vm_read: Caller<usize, VMContext>,
    /// Per-thread squash epoch from the LSQ core bridge, the
    /// same epoch legacy translation stamps.
    #[caller]
    pub epoch_read: Caller<usize, u64>,
    #[caller]
    pub mmu_translate_req: Caller<TranslateReq, ()>,
    #[caller]
    pub parent_direct_resp: Caller<DirectDtlbResp, ()>,
    /// Legacy results into the registered bridge queue.
    #[caller]
    pub legacy_result_out: Caller<TranslateResult, ()>,
    /// Fence/TLBI notices forwarded to the MMU in the cycle
    /// the lane records the kill generation.
    #[caller]
    pub mmu_fence_out: Caller<MMUFence, ()>,
    #[caller]
    pub mmu_tlbi_out: Caller<usize, ()>,
}

impl<const NT: usize> DirectDtlbLaneCL<NT> {
    pub fn construct() -> Self {
        assert!(NT >= 1, "DirectDtlbLaneCL: NT must be >= 1");
        Self::cl_new()
    }

    fn free_slots(&self) -> usize {
        self.state_slots.iter().filter(|s| !s.valid).count()
    }

    pub fn live_slots(&self) -> usize {
        DIRECT_LANE_SLOTS - self.free_slots()
    }
}

#[cl_impl]
impl<const NT: usize> DirectDtlbLaneCL<NT> {
    /// Direct-ready leg of Parent joint acceptance at C0: a
    /// tracker slot must be free for this request on top of the
    /// requests already accepted this cycle. Refusal creates no
    /// obligation on either neighbour.
    #[callee(
        rdy = self.state_free_count > self.pending_direct_req.len()
            && self.pending_direct_req.len() < DIRECT_RESERVED_LANES,
        vis = bypass
    )]
    pub fn direct_req_in(&mut self, req: DirectDtlbReq) {
        self.pending_direct_req.push(req);
    }

    /// Legacy translation intake from the bridge queue. Ready
    /// only with queue room, so the bridge holds under
    /// backpressure and no request drops.
    #[callee(
        rdy = LEGACY_Q_DEPTH - self.legacy_q.count > self.pending_legacy_req.len()
            && self.pending_legacy_req.len() < 8,
        vis = bypass
    )]
    pub fn legacy_req_in(&mut self, req: TranslateReq) {
        self.pending_legacy_req.push(req);
    }

    /// MMU result intake: up to seven data-lane answers in one
    /// cycle (MMU spec section 5), direct and legacy demixed by
    /// tag identity in `up_resp`.
    #[callee(rdy = self.pending_result.len() < 8, vis = bypass)]
    pub fn result_in(&mut self, resp: TranslateResult) {
        self.pending_result.push(resp);
    }

    /// Fence notice intake: held until the MMU accepts it, so
    /// the kill generation is recorded in the forwarding cycle
    /// and no presentation slips between notice and kill.
    #[callee(
        rdy = !self.pending_fence.valid() && !self.fence_hold_valid,
        vis = bypass
    )]
    pub fn fence_in(&mut self, fence: MMUFence) {
        self.pending_fence.set(fence);
    }

    /// External TLBI notice intake, forwarded same cycle.
    #[callee(rdy = self.pending_tlbi.len() < 4, vis = bypass)]
    pub fn tlbi_in(&mut self, tid: usize) {
        assert!(tid < NT, "DirectDtlbLaneCL: tlbi tid {} out of range", tid);
        self.pending_tlbi.push(tid);
    }

    #[once]
    pub fn up_req(&mut self) {
        let mut slots = self.state_slots;
        let mut mask = 0u16;
        let mut alloc_count = 0usize;
        let mut presented_count = 0usize;
        let mut new_slots = [usize::MAX; DIRECT_RESERVED_LANES];
        let mut new_len = 0usize;

        for req in self.pending_direct_req.iter() {
            assert!(
                req.tid < NT,
                "DirectDtlbLaneCL: direct req tid {} out of range",
                req.tid
            );
            let mut slot = 0usize;
            while slot < DIRECT_LANE_SLOTS && slots[slot].valid {
                slot += 1;
            }
            assert!(
                slot < DIRECT_LANE_SLOTS,
                "DirectDtlbLaneCL: direct req accepted with a full tracker"
            );
            let generation = self
                .state_next_generation
                .wrapping_add(alloc_count as u64);
            // Real per-thread context, read in the acceptance
            // cycle from the same sources legacy translation
            // uses: CSR VM context plus the LSQ squash epoch.
            let vctx = self.csr_vm_read.call(req.tid);
            let epoch = self.epoch_read.call(req.tid);
            // Clamp size so PMA checks never cross a cache line,
            // as the legacy bridge form does.
            let line_rem = 64u64.wrapping_sub(req.vaddr & 63u64);
            let req_sz = if line_rem < (req.size as u64) {
                line_rem as u8
            } else {
                req.size
            };
            let treq = TranslateReq {
                tag: DIRECT_TAG_BIT | (((generation & 0xFFFF) as usize) << 8) | (slot & 0xFF),
                vaddr: req.vaddr,
                tid: req.tid,
                cmd: if req.load_execute { MMU_CMD_LD_X } else { MMU_CMD_LD },
                epoch,
                tlb_hint: req.cflow_hint as u64,
                force_virt: req.force_virt,
                size: req_sz,
                cur_priv: vctx.cur_priv,
                mprv: vctx.mprv,
                mpp: vctx.mpp,
                sum: vctx.sum,
                mxr: vctx.mxr,
                vs_sum: vctx.vs_sum,
                vs_mxr: vctx.vs_mxr,
                spvp: vctx.spvp,
                mpv: vctx.mpv,
                v: vctx.v,
                satp: vctx.satp,
                vsatp: vctx.vsatp,
                hgatp: vctx.hgatp,
                hade_m: vctx.hade_m,
                hade_h: vctx.hade_h,
                menvcfg_pbmt: vctx.menvcfg_pbmt,
                henvcfg_pbmt: vctx.henvcfg_pbmt,
            };
            slots[slot] = DirectSlot {
                valid: true,
                req: *req,
                treq,
                generation: generation & 0xFFFF,
                presented: false,
                deadline_pending: true,
                fast_missed: false,
                kill_epoch: self.state_fence_kill_epoch,
                tlbi_epoch: self.state_tlbi_kill_epoch[req.tid],
            };
            mask |= 1u16 << slot;
            alloc_count += 1;
            if new_len < DIRECT_RESERVED_LANES {
                new_slots[new_len] = slot;
                new_len += 1;
            }
        }

        // Reserved lanes present first: new direct requests (C1
        // deadline), then direct retries whose presentation was
        // refused by a full MMU hold queue, then legacy under
        // its in-flight cap. A refused presentation keeps the
        // slot live and retries next cycle; the C1 deadline
        // still fires `FastMiss` from `up_resp`.
        let mut ni = 0usize;
        while ni < new_len {
            let slot = new_slots[ni];
            ni += 1;
            if self.mmu_translate_req.try_call(slots[slot].treq).is_some() {
                slots[slot].presented = true;
                slots[slot].kill_epoch = self.state_fence_kill_epoch;
                slots[slot].tlbi_epoch =
                    self.state_tlbi_kill_epoch[slots[slot].req.tid];
                presented_count += 1;
            }
        }
        // Retries: never-presented slots, plus translated slots
        // presented under an older kill generation. The MMU
        // epoch-kills the latter and answers nobody, so the
        // lane re-presents under the new generation; identity
        // answers continue across the epoch and never retry.
        // New and retry presentation together stay inside the
        // reserved lanes in one cycle (MMU spec section 3.8):
        // a killed tracker re-presents over later cycles, in
        // slot order, and never takes a legacy lane.
        let mut slot = 0usize;
        while slot < DIRECT_LANE_SLOTS {
            if slots[slot].valid {
                let mut is_new = false;
                let mut k = 0usize;
                while k < new_len {
                    if new_slots[k] == slot {
                        is_new = true;
                    }
                    k += 1;
                }
                let treq = slots[slot].treq;
                let satp_mode = treq.satp.wrapping_shr(60) & 0xF;
                let forced = crate::cl::mmu::pure::d_forced(&treq);
                let vs_active = ((treq.vsatp.wrapping_shr(60) & 0xF) == 8)
                    || ((treq.hgatp.wrapping_shr(60) & 0xF) == 8);
                let eff_priv = crate::cl::mmu::pure::d_eff_priv(&treq);
                let bare = eff_priv == 3;
                let identity =
                    (forced && !vs_active) || (!forced && (bare || satp_mode == 0));
                let killed = slots[slot].presented
                    && !identity
                    && (slots[slot].kill_epoch < self.state_fence_kill_epoch
                        || slots[slot].tlbi_epoch
                            < self.state_tlbi_kill_epoch[slots[slot].req.tid]);
                if !is_new
                    && presented_count < DIRECT_RESERVED_LANES
                    && (!slots[slot].presented || killed)
                    && self.mmu_translate_req.try_call(treq).is_some()
                {
                    slots[slot].presented = true;
                    slots[slot].kill_epoch = self.state_fence_kill_epoch;
                    slots[slot].tlbi_epoch =
                        self.state_tlbi_kill_epoch[slots[slot].req.tid];
                    mask |= 1u16 << slot;
                    presented_count += 1;
                }
            }
            slot += 1;
        }

        let mut q = self.legacy_q;
        for req in self.pending_legacy_req.iter() {
            assert!(
                q.count < LEGACY_Q_DEPTH,
                "DirectDtlbLaneCL: legacy req accepted with a full queue"
            );
            let tail = (q.head + q.count) % LEGACY_Q_DEPTH;
            q.data[tail] = *req;
            q.count += 1;
        }
        // Legacy epoch-kill re-presentation first: translated
        // in-flight work presented under an older kill
        // generation was answered by nobody and presents again
        // under the new generation, still inside the cap.
        let mut inflight = self.legacy_inflight_table;
        let mut legacy_presented = 0usize;
        let mut li = 0usize;
        while li < LEGACY_DTLB_INFLIGHT_CAP {
            if inflight[li].valid {
                let treq = inflight[li].treq;
                let satp_mode = treq.satp.wrapping_shr(60) & 0xF;
                let forced = crate::cl::mmu::pure::d_forced(&treq);
                let vs_active = ((treq.vsatp.wrapping_shr(60) & 0xF) == 8)
                    || ((treq.hgatp.wrapping_shr(60) & 0xF) == 8);
                let eff_priv = crate::cl::mmu::pure::d_eff_priv(&treq);
                let bare = eff_priv == 3;
                let identity =
                    (forced && !vs_active) || (!forced && (bare || satp_mode == 0));
                let tlbi_epoch = if treq.tid < NT {
                    self.state_tlbi_kill_epoch[treq.tid]
                } else {
                    0
                };
                if !identity
                    && (inflight[li].kill_epoch < self.state_fence_kill_epoch
                        || inflight[li].tlbi_epoch < tlbi_epoch)
                    && self.mmu_translate_req.try_call(treq).is_some()
                {
                    inflight[li].kill_epoch = self.state_fence_kill_epoch;
                    inflight[li].tlbi_epoch = tlbi_epoch;
                    legacy_presented += 1;
                }
            }
            li += 1;
        }
        while q.count > 0 {
            let mut free_at = LEGACY_DTLB_INFLIGHT_CAP;
            let mut fi = 0usize;
            while fi < LEGACY_DTLB_INFLIGHT_CAP {
                if !inflight[fi].valid {
                    free_at = fi;
                    break;
                }
                fi += 1;
            }
            if free_at >= LEGACY_DTLB_INFLIGHT_CAP {
                break;
            }
            let req = q.data[q.head];
            if self.mmu_translate_req.try_call(req).is_none() {
                break;
            }
            inflight[free_at] = LegacyInflight {
                valid: true,
                treq: req,
                kill_epoch: self.state_fence_kill_epoch,
                tlbi_epoch: if req.tid < NT {
                    self.state_tlbi_kill_epoch[req.tid]
                } else {
                    0
                },
            };
            q.head = (q.head + 1) % LEGACY_Q_DEPTH;
            q.count -= 1;
            legacy_presented += 1;
        }
        self.legacy_inflight_table_next.set(inflight);
        self.legacy_q_next.set(q);
        self.alloc_delta.set(AllocDelta {
            slots,
            mask,
            alloc_count,
            presented_count,
            legacy_presented,
        });
    }

    #[once]
    pub fn up_resp(&mut self) {
        let mut slots = self.state_slots;
        let mut delta = RespDelta {
            slots,
            mask: 0,
            fast_hits: 0,
            fast_faults: 0,
            fast_misses: 0,
            late_results: 0,
            stale_dropped: 0,
            legacy_results: 0,
            legacy_remove_mask: 0,
            fence_kill: false,
            tlbi_kill_mask: 0,
            kill_represent: 0,
        };
        let mut rq = self.legacy_result_q;

        for result in self.pending_result.iter() {
            if result.tag & DIRECT_TAG_BIT != 0 {
                let slot = result.tag & 0xFF;
                let generation = ((result.tag >> 8) & 0xFFFF) as u64;
                if slot >= DIRECT_LANE_SLOTS
                    || !slots[slot].valid
                    || slots[slot].generation != generation
                {
                    // Stale or duplicate answer for a reused
                    // slot: dropped and counted, never delivered
                    // to a younger request.
                    delta.stale_dropped += 1;
                    continue;
                }
                let s = slots[slot];
                slots[slot].valid = false;
                slots[slot].deadline_pending = false;
                delta.mask |= 1u16 << slot;
                let (outcome, paddr) = if result.fault.fault_valid {
                    (DIRECT_DTLB_FAULT, 0)
                } else {
                    (DIRECT_DTLB_HIT, result.paddr)
                };
                if s.fast_missed {
                    delta.late_results += 1;
                } else if outcome == DIRECT_DTLB_HIT {
                    delta.fast_hits += 1;
                } else {
                    delta.fast_faults += 1;
                }
                let sent = self.parent_direct_resp.try_call(DirectDtlbResp {
                    lane: s.req.lane,
                    tid: s.req.tid,
                    idx: s.req.idx,
                    is_frag1: s.req.is_frag1,
                    cflow_hint: s.req.cflow_hint,
                    outcome,
                    paddr,
                    memory_type: result.memory_type,
                    fault: result.fault,
                });
                assert!(
                    sent.is_some(),
                    "DirectDtlbLaneCL: Parent direct resp refused a final outcome"
                );
            } else {
                delta.legacy_results += 1;
                // Retire the in-flight entry this result answers.
                // A result delivered in the fence-forwarding
                // cycle retires here, so the kill generation
                // recorded below never re-presents it.
                let mut li = 0usize;
                while li < LEGACY_DTLB_INFLIGHT_CAP {
                    if self.legacy_inflight_table[li].valid
                        && self.legacy_inflight_table[li].treq.tag == result.tag
                        && delta.legacy_remove_mask & (1u8 << li) == 0
                    {
                        delta.legacy_remove_mask |= 1u8 << li;
                        break;
                    }
                    li += 1;
                }
                assert!(
                    rq.count < LEGACY_Q_DEPTH,
                    "DirectDtlbLaneCL: legacy result queue overflow"
                );
                let tail = (rq.head + rq.count) % LEGACY_Q_DEPTH;
                rq.data[tail] = *result;
                rq.count += 1;
            }
        }

        // C1 deadline: every slot accepted last cycle whose
        // final result has not arrived emits exactly one
        // `FastMiss`; the slot stays live for the late result.
        let mut slot = 0usize;
        while slot < DIRECT_LANE_SLOTS {
            if slots[slot].valid && slots[slot].deadline_pending {
                let s = slots[slot];
                slots[slot].deadline_pending = false;
                slots[slot].fast_missed = true;
                delta.mask |= 1u16 << slot;
                delta.fast_misses += 1;
                let sent = self.parent_direct_resp.try_call(DirectDtlbResp {
                    lane: s.req.lane,
                    tid: s.req.tid,
                    idx: s.req.idx,
                    is_frag1: s.req.is_frag1,
                    cflow_hint: s.req.cflow_hint,
                    outcome: DIRECT_DTLB_FAST_MISS,
                    paddr: 0,
                    memory_type: crate::cl::types::MEM_TYPE_CACHEABLE,
                    fault: FAULT_NONE,
                });
                assert!(
                    sent.is_some(),
                    "DirectDtlbLaneCL: Parent direct resp refused a fast miss"
                );
            }
            slot += 1;
        }

        // Fence/TLBI forwarding: the kill generation is
        // recorded in the same cycle the MMU accepts the
        // notice. A fence the MMU refuses (sweep active) is
        // held and retried; TLBI notices always forward.
        // Results above were delivered first, so work answered
        // in this cycle is never re-presented.
        let mut hold_valid = self.fence_hold_valid;
        let mut hold = self.fence_hold;
        if !hold_valid && self.pending_fence.valid() {
            hold = self.pending_fence.peek();
            hold_valid = true;
        }
        if hold_valid && self.mmu_fence_out.try_call(hold).is_some() {
            hold_valid = false;
            delta.fence_kill = true;
            delta.kill_represent += 1;
        }
        self.fence_hold_valid_next.set(hold_valid);
        self.fence_hold_next.set(hold);
        for tid in self.pending_tlbi.iter() {
            if *tid < NT && self.mmu_tlbi_out.try_call(*tid).is_some() {
                delta.tlbi_kill_mask |= 1u64 << *tid;
                delta.kill_represent += 1;
            }
        }

        // Legacy results drain into the registered bridge queue
        // under its backpressure; held results keep order.
        while rq.count > 0 {
            let result = rq.data[rq.head];
            if self.legacy_result_out.try_call(result).is_none() {
                break;
            }
            rq.head = (rq.head + 1) % LEGACY_Q_DEPTH;
            rq.count -= 1;
        }
        self.legacy_result_q_next.set(rq);
        delta.slots = slots;
        self.resp_delta.set(delta);
    }

    #[commit]
    pub fn commit(&mut self) {
        let alloc = self.alloc_delta.try_consume().unwrap_or_default();
        let resp = self.resp_delta.try_consume().unwrap_or_default();
        let mut slot = 0usize;
        while slot < DIRECT_LANE_SLOTS {
            let bit = 1u16 << slot;
            if resp.mask & bit != 0 {
                self.state_slots[slot] = resp.slots[slot];
            }
            if alloc.mask & bit != 0 {
                if resp.mask & bit != 0 {
                    // Response side wins: a freed slot stays
                    // freed even if a retry presented this
                    // cycle; a live slot takes the presentation
                    // flags and kill generations.
                    if self.state_slots[slot].valid {
                        self.state_slots[slot].presented = alloc.slots[slot].presented;
                        self.state_slots[slot].kill_epoch = alloc.slots[slot].kill_epoch;
                        self.state_slots[slot].tlbi_epoch = alloc.slots[slot].tlbi_epoch;
                    }
                } else {
                    self.state_slots[slot] = alloc.slots[slot];
                }
            }
            slot += 1;
        }
        self.state_next_generation = self
            .state_next_generation
            .wrapping_add(alloc.alloc_count as u64);
        self.state_accepted += alloc.alloc_count as u64;
        self.state_presented += alloc.presented_count as u64;
        self.state_fast_hits += resp.fast_hits as u64;
        self.state_fast_faults += resp.fast_faults as u64;
        self.state_fast_misses += resp.fast_misses as u64;
        self.state_late_results += resp.late_results as u64;
        self.state_stale_dropped += resp.stale_dropped as u64;
        self.state_legacy_presented += alloc.legacy_presented as u64;
        self.state_legacy_results += resp.legacy_results as u64;
        self.state_kill_represent += resp.kill_represent as u64;
        if resp.fence_kill {
            self.state_fence_kill_epoch = self.state_fence_kill_epoch.wrapping_add(1);
        }
        let mut t = 0usize;
        while t < NT && t < 64 {
            if resp.tlbi_kill_mask & (1u64 << t) != 0 {
                self.state_tlbi_kill_epoch[t] =
                    self.state_tlbi_kill_epoch[t].wrapping_add(1);
            }
            t += 1;
        }
        // In-flight table next-state was applied before commit;
        // retire answered entries and recount exactly.
        let mut li = 0usize;
        let mut inflight = 0usize;
        while li < LEGACY_DTLB_INFLIGHT_CAP {
            if resp.legacy_remove_mask & (1u8 << li) != 0 {
                self.legacy_inflight_table[li] = LEGACY_INFLIGHT_EMPTY;
            }
            if self.legacy_inflight_table[li].valid {
                inflight += 1;
            }
            li += 1;
        }
        self.state_legacy_inflight = inflight;
        let mut live = 0usize;
        let mut i = 0usize;
        while i < DIRECT_LANE_SLOTS {
            if self.state_slots[i].valid {
                live += 1;
            }
            i += 1;
        }
        self.state_free_count = DIRECT_LANE_SLOTS - live;
        for _ in self.pending_direct_req.drain() {}
        for _ in self.pending_legacy_req.drain() {}
        for _ in self.pending_result.drain() {}
        if self.pending_fence.valid() {
            let _ = self.pending_fence.try_consume();
        }
        for _ in self.pending_tlbi.drain() {}
    }
}
