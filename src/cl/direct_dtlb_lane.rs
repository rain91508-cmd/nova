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
//! Named composed-wiring blockers (not papered over here):
//! - Context source: the bridge must supply per-request context
//!   (privilege, satp/vsatp/hgatp, SUM/MXR, hade, PBMTE) for the
//!   request's tid; `DirectDtlbReq` alone cannot drive MMUCL.
//! - C1 guarantee: current MMUCL has one pending data-request
//!   slot shared with the MMU direct lane (B63) and a queued response
//!   path, so a fixed C1 hit is not guaranteed under contention.
//!   ADR-0005 requires fixed load-side lanes or prologue
//!   rejection; that reservation is MMU-slice work. Until then
//!   this adapter stays correct (FastMiss + replay) but the
//!   paired continuation would rarely fire in composition.
//! - Contention with store/vector translation on the shared MMU
//!   data port needs an arbitration ruling at wiring time.

use crate::cl::types::{
    DirectDtlbReq, DirectDtlbResp, TranslateReq, TranslateResult, DIRECT_DTLB_FAST_MISS,
    DIRECT_DTLB_FAULT, DIRECT_DTLB_HIT, FAULT_NONE, MMU_CMD_LD,
};

/// Translation context the bridge supplies per request (MMU
/// spec 3.1 fields absent from `DirectDtlbReq`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirectDtlbContext {
    pub cur_priv: u8,
    pub mprv: bool,
    pub mpp: u8,
    pub sum: bool,
    pub mxr: bool,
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
        // Generation in high bits; slot recoverable, stale
        // generations distinguishable after slot reuse.
        ((generation as usize) << 8) | (slot & 0xFF)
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
            cmd: MMU_CMD_LD,
            epoch: ctx.epoch,
            tlb_hint: req.cflow_hint as u64,
            force_virt: req.force_virt,
            size: req.size,
            cur_priv: ctx.cur_priv,
            mprv: ctx.mprv,
            mpp: ctx.mpp,
            sum: ctx.sum,
            mxr: ctx.mxr,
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
        let slot = result.tag & 0xFF;
        let generation = (result.tag >> 8) as u64;
        let s = self.slots.get(slot).copied()?;
        if !s.valid || s.generation != generation {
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
