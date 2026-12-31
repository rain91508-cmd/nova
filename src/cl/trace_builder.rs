//! Trace builder, retirement capture and publication (TraceCache §4, Rename §4).
//!
//! Phase 2E standalone hardware block (`TraceBuilderCL`):
//! - Registered capture tap taking original templates at accepted Rename from either
//!   source (`from_trace` or ordinary).
//! - 32 shared capture positions per thread + primary candidate + 1 overlapping
//!   demand-miss candidate (`CANDS = 2`).
//! - Tracks exact `(tid, rob_tag)` identity for every accepted micro-op (a repeated
//!   PC can never substitute for ROB tag identity).
//! - Requires successful ordered retirement of ALL represented micro-ops (including
//!   all micro-ops of a split vector instruction) and live ICache line references +
//!   accepted ICache mask update before publication.
//! - Never stalls Fetch, Rename, or Commit: overflow drops work and counts missed
//!   opportunities; fault, squash, capture gap, mask failure, or line invalidation
//!   during installation cancels affected candidates cleanly.

use crate::cl::params::{MAX_THREADS, RENAME_WIDTH, TRACE_CAPTURE_SIZE};
use crate::cl::trace_buffer::{PayloadInstallReq, PAYLOAD_INSTALL_REQ_EMPTY};
use crate::cl::trace_directory::{TraceDirInstallReq, TRACE_DIR_INSTALL_REQ_EMPTY};
use crate::cl::types::{
    ICacheLineRef, TraceCaptureAccept, TraceCaptureRetire, TraceTemplate, ICACHE_LINE_REF_EMPTY,
    TRACE_CAPTURE_ACCEPT_EMPTY, TRACE_CAPTURE_RETIRE_EMPTY,
    ROB_TAG_NONE, TRACE_TEMPLATE_EMPTY,
};
use ratchet::{cl_component, cl_impl, probe, Caller, ClTrace, Pending, PendingBatch, ProbeState};

pub const TRACE_BUILDER_CANDS: usize = 2; // 1 primary + 1 overlapping demand-miss candidate

/// One captured original instruction slot in the 32-entry shared capture ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct CaptureSlot {
    pub valid: bool,
    pub orig_pc: u64,
    pub first_rob_tag: u16,
    pub last_rob_tag: u16,
    pub expected_uops: u8,
    pub retired_uops: u8,
    pub closed_by_last_uop: bool,
    pub retired_ok: bool,
    pub line_ref: ICacheLineRef,
    pub template: TraceTemplate,
    pub ref_count: u8,
}

pub const CAPTURE_SLOT_EMPTY: CaptureSlot = CaptureSlot {
    valid: false,
    orig_pc: 0,
    first_rob_tag: ROB_TAG_NONE,
    last_rob_tag: ROB_TAG_NONE,
    expected_uops: 0,
    retired_uops: 0,
    closed_by_last_uop: false,
    retired_ok: false,
    line_ref: ICACHE_LINE_REF_EMPTY,
    template: TRACE_TEMPLATE_EMPTY,
    ref_count: 0,
};

/// Active trace build candidate referencing a contiguous range in capture storage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct BuildCandidate {
    pub valid: bool,
    pub is_demand_miss: bool,
    pub start_pc: u64,
    pub start_idx: u8,
    pub len: u8,
    pub sealed: bool,
    pub ready_to_publish: bool,
    pub awaiting_mask_ack: bool,
}

pub const BUILD_CANDIDATE_EMPTY: BuildCandidate = BuildCandidate {
    valid: false,
    is_demand_miss: false,
    start_pc: 0,
    start_idx: 0,
    len: 0,
    sealed: false,
    ready_to_publish: false,
    awaiting_mask_ack: false,
};

/// Published trace summary emitted on successful installation.
/// Batched accepted-Rename micro-ops for live `RenameCL -> TraceBuilderCL` capture (C13a).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceCaptureAcceptBatch {
    pub items: [TraceCaptureAccept; 8],
    pub count: usize,
}

pub const TRACE_CAPTURE_ACCEPT_BATCH_EMPTY: TraceCaptureAcceptBatch = TraceCaptureAcceptBatch {
    items: [TRACE_CAPTURE_ACCEPT_EMPTY; 8],
    count: 0,
};

/// Batched Commit retirement observations for live `CommitCL -> TraceBuilderCL` (C13a, ADR-0011).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceCaptureRetireBatch {
    pub items: [TraceCaptureRetire; 8],
    pub count: usize,
}

pub const TRACE_CAPTURE_RETIRE_BATCH_EMPTY: TraceCaptureRetireBatch = TraceCaptureRetireBatch {
    items: [TRACE_CAPTURE_RETIRE_EMPTY; 8],
    count: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PublishedTraceEvent {
    pub valid: bool,
    pub start_pc: u64,
    pub inst_count: u8,
    pub line_ref0: ICacheLineRef,
}

pub const PUBLISHED_TRACE_EMPTY: PublishedTraceEvent = PublishedTraceEvent {
    valid: false,
    start_pc: 0,
    inst_count: 0,
    line_ref0: ICACHE_LINE_REF_EMPTY,
};

#[cl_component]
pub struct TraceBuilderCL<
    const CAP_SIZE: usize = TRACE_CAPTURE_SIZE,
    const NT: usize = MAX_THREADS,
> {
    #[state(default = [[CAPTURE_SLOT_EMPTY; CAP_SIZE]; NT])]
    pub capture: [[CaptureSlot; CAP_SIZE]; NT],
    #[state(default = [0; NT])]
    pub cap_head: [usize; NT],
    #[state(default = [0; NT])]
    pub cap_count: [usize; NT],
    #[state(default = [[BUILD_CANDIDATE_EMPTY; TRACE_BUILDER_CANDS]; NT])]
    pub cands: [[BuildCandidate; TRACE_BUILDER_CANDS]; NT],
    #[state(default = [PUBLISHED_TRACE_EMPTY; NT])]
    pub last_published: [PublishedTraceEvent; NT],

    #[probe(state, layer = "perf", default = 0)]
    pub perf_published: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_overflow_drops: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_missed_demand_cands: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_mask_fail_cancels: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_inv_cancels: ProbeState<u64>,

    /// When true (live `O3Core` via `construct_live()`), automatically seals
    /// primary candidates at control/length boundaries and publishes on retirement.
    #[state(default = false)]
    pub live_auto_publish: bool,
    #[state(default = false)]
    state_pub_valid: bool,
    #[state(default = TRACE_DIR_INSTALL_REQ_EMPTY)]
    state_pub_dir: TraceDirInstallReq,
    #[state(default = PAYLOAD_INSTALL_REQ_EMPTY)]
    state_pub_buf: PayloadInstallReq<RENAME_WIDTH>,

    #[pending(vis = bypass)]
    pending_accept: PendingBatch<TraceCaptureAccept, 8>,
    #[pending(vis = bypass)]
    pending_retire: PendingBatch<TraceCaptureRetire, 8>,
    #[pending(vis = bypass)]
    pending_demand_start: Pending<(usize, u64)>,
    #[pending(vis = bypass)]
    pending_seal_cand: PendingBatch<(usize, usize), 2>,
    #[pending(vis = bypass)]
    pending_mask_ack: Pending<(usize, usize, bool)>,
    #[pending(vis = bypass)]
    pending_inv_line: PendingBatch<ICacheLineRef, 2>,
    #[pending(vis = bypass)]
    pending_squash: Pending<usize>,
    #[pending]
    pending_pub_sent: Pending<bool>,

    /// Optional live publish ports (`O3Core` C13b: `TraceBuilderCL -> TraceDirectoryCL + TraceBufferCL`).
    #[caller]
    pub dir_install: Vec<Caller<TraceDirInstallReq, (usize, u8)>>,
    #[caller]
    pub buf_install: Vec<Caller<PayloadInstallReq<RENAME_WIDTH>, ()>>,
}

impl<const CAP_SIZE: usize, const NT: usize> TraceBuilderCL<CAP_SIZE, NT> {
    pub fn construct() -> Self {
        assert!(CAP_SIZE >= 16 && NT >= 1 && NT.is_power_of_two());
        Self::cl_new()
    }

    /// Construct for live `O3Core` wiring with automatic candidate sealing and publication.
    pub fn construct_live() -> Self {
        let mut s = Self::construct();
        s.live_auto_publish = true;
        s
    }

    /// Enable live `TraceDirectoryCL` + `TraceBufferCL` publish ports for `O3Core` (C13b).
    pub fn enable_live_publish_ports(&mut self) {
        self.live_auto_publish = true;
        if self.dir_install.is_empty() {
            self.dir_install = vec![Caller::unbound()];
        }
        if self.buf_install.is_empty() {
            self.buf_install = vec![Caller::unbound()];
        }
    }
}

#[cl_impl]
impl<const CAP_SIZE: usize, const NT: usize> TraceBuilderCL<CAP_SIZE, NT> {
    /// Capture an accepted Rename micro-op (never stalls Rename; overflow drops work).
    #[callee(vis = bypass)]
    pub fn capture_accept(&mut self, rec: TraceCaptureAccept) {
        if rec.valid {
            self.pending_accept.push(rec);
        }
    }

    /// Batched Rename acceptance capture for live `O3Core` (C13a; never stalls Rename).
    #[callee(vis = bypass)]
    pub fn capture_accept_batch(&mut self, batch: TraceCaptureAcceptBatch) {
        let lim = if batch.count > 8 { 8 } else { batch.count };
        let mut bi = 0usize;
        while bi < lim {
            if batch.items[bi].valid && self.pending_accept.len() < 8 {
                self.pending_accept.push(batch.items[bi]);
            }
            bi = bi.wrapping_add(1);
        }
    }

    /// Observe micro-op retirement from Commit (never stalls Commit).
    #[callee(vis = bypass)]
    pub fn observe_retire(&mut self, ret: TraceCaptureRetire) {
        if ret.valid {
            self.pending_retire.push(ret);
        }
    }

    /// Batched Commit retirement observation for live `O3Core` (C13a, ADR-0011; never stalls Commit).
    #[callee(vis = bypass)]
    pub fn observe_retire_batch(&mut self, batch: TraceCaptureRetireBatch) {
        let lim = if batch.count > 8 { 8 } else { batch.count };
        let mut bi = 0usize;
        while bi < lim {
            if batch.items[bi].valid && self.pending_retire.len() < 8 {
                self.pending_retire.push(batch.items[bi]);
            }
            bi = bi.wrapping_add(1);
        }
    }

    /// Start an overlapping demand-miss candidate at `start_pc` (merges identical starts).
    #[callee(vis = bypass)]
    pub fn start_demand_miss_cand(&mut self, tid: usize, start_pc: u64) {
        self.pending_demand_start.set((tid, start_pc));
    }

    /// Seal candidate `cand_idx` so it publishes once all its represented micro-ops retire.
    #[callee(vis = bypass)]
    pub fn seal_candidate(&mut self, tid: usize, cand_idx: usize) {
        self.pending_seal_cand.push((tid, cand_idx));
    }

    /// ICache mask-set ack for publication (`accepted == false` cancels installation).
    #[callee(vis = bypass)]
    pub fn complete_mask_ack(&mut self, tid: usize, cand_idx: usize, accepted: bool) {
        self.pending_mask_ack.set((tid, cand_idx, accepted));
    }

    /// Physical line invalidation (cancels affected candidates & pending installations).
    #[callee(vis = bypass)]
    pub fn invalidate_line(&mut self, lref: ICacheLineRef) {
        if lref.valid {
            self.pending_inv_line.push(lref);
        }
    }

    #[callee(vis = bypass)]
    pub fn squash_thread(&mut self, tid: usize) {
        self.pending_squash.set(tid);
    }


    /// Publish a retired trace candidate into `TraceDirectoryCL` and `TraceBufferCL` (C13b).
    #[once]
    pub fn up_publish(&mut self) {
        if self.state_pub_valid && !self.dir_install.is_empty() && !self.buf_install.is_empty() {
            let p = 0usize;
            if self.dir_install[p].rdy() && self.buf_install[p].rdy() {
                let (eidx, ver) = self.dir_install[p].call(self.state_pub_dir);
                let mut buf_req = self.state_pub_buf;
                buf_req.entry_idx = eidx;
                buf_req.version = ver;
                self.buf_install[p].call(buf_req);
                self.pending_pub_sent.set(true);
            }
        }
    }

    #[commit]
    pub fn apply(&mut self) {
        if self.pending_pub_sent.try_consume().unwrap_or(false) {
            self.state_pub_valid = false;
        }
        let mut t = 0usize;
        while t < NT {
            self.last_published[t] = PUBLISHED_TRACE_EMPTY;
            t = t.wrapping_add(1);
        }

        // 0. Collect line invalidations (always win over publication on the same edge).
        let mut inv_refs = [ICACHE_LINE_REF_EMPTY; 2];
        let mut inv_cnt = 0usize;
        for lr in self.pending_inv_line.drain() {
            if inv_cnt < 2 {
                inv_refs[inv_cnt] = lr;
                inv_cnt = inv_cnt.wrapping_add(1);
            }
        }

        // 1. Squash cancels active candidates & clears capture for thread.
        let sq_tid = self.pending_squash.try_consume().map(|x| x % NT);
        if let Some(st) = sq_tid {
            let mut ci = 0usize;
            while ci < TRACE_BUILDER_CANDS {
                self.cands[st][ci] = BUILD_CANDIDATE_EMPTY;
                ci = ci.wrapping_add(1);
            }
            let mut i = 0usize;
            while i < CAP_SIZE {
                self.capture[st][i] = CAPTURE_SLOT_EMPTY;
                i = i.wrapping_add(1);
            }
            self.cap_head[st] = 0;
            self.cap_count[st] = 0;
        }

        // 2. Apply line invalidations to any candidate referencing that line.
        if inv_cnt > 0 {
            let mut tid = 0usize;
            while tid < NT {
                let mut ci = 0usize;
                while ci < TRACE_BUILDER_CANDS {
                    let c = self.cands[tid][ci];
                    if c.valid {
                        let mut hit = false;
                        let mut k = 0usize;
                        while k < (c.len as usize) {
                            let idx = ((c.start_idx as usize).wrapping_add(k)) % CAP_SIZE;
                            let sl = self.capture[tid][idx];
                            let mut ii = 0usize;
                            while ii < inv_cnt {
                                if sl.valid && sl.line_ref.valid && sl.line_ref == inv_refs[ii] {
                                    hit = true;
                                }
                                ii = ii.wrapping_add(1);
                            }
                            k = k.wrapping_add(1);
                        }
                        if hit {
                            {
                            let rc = self.cands[tid][ci];
                            if rc.valid {
                                let mut rk = 0usize;
                                while rk < (rc.len as usize) {
                                    let ridx = ((rc.start_idx as usize).wrapping_add(rk)) % CAP_SIZE;
                                    if self.capture[tid][ridx].valid && self.capture[tid][ridx].ref_count > 0 {
                                        self.capture[tid][ridx].ref_count = self.capture[tid][ridx].ref_count.wrapping_sub(1);
                                        if self.capture[tid][ridx].ref_count == 0 {
                                            self.capture[tid][ridx] = CAPTURE_SLOT_EMPTY;
                                        }
                                    }
                                    rk = rk.wrapping_add(1);
                                }
                                self.cands[tid][ci] = BUILD_CANDIDATE_EMPTY;
                                while self.cap_count[tid] > 0 && !self.capture[tid][self.cap_head[tid]].valid {
                                    self.cap_head[tid] = (self.cap_head[tid].wrapping_add(1)) % CAP_SIZE;
                                    self.cap_count[tid] = self.cap_count[tid].wrapping_sub(1);
                                }
                            }
                        }
                            probe!(self.perf_inv_cancels += 1);
                        }
                    }
                    ci = ci.wrapping_add(1);
                }
                tid = tid.wrapping_add(1);
            }
        }

        // 3. Process ICache mask-set acks (accept -> publish; reject -> cancel installation).
        if let Some((mt, mci, accepted)) = self.pending_mask_ack.try_consume() {
            let mt = mt % NT;
            if Some(mt) != sq_tid && mci < TRACE_BUILDER_CANDS && self.cands[mt][mci].valid {
                if self.cands[mt][mci].awaiting_mask_ack {
                    if accepted {
                        let c = self.cands[mt][mci];
                        let s0 = self.capture[mt][c.start_idx as usize];
                        self.last_published[mt] = PublishedTraceEvent {
                            valid: true,
                            start_pc: c.start_pc,
                            inst_count: c.len,
                            line_ref0: s0.line_ref,
                        };
                        probe!(self.perf_published += 1);
                        {
                            let rc = self.cands[mt][mci];
                            if rc.valid {
                                let mut rk = 0usize;
                                while rk < (rc.len as usize) {
                                    let ridx = ((rc.start_idx as usize).wrapping_add(rk)) % CAP_SIZE;
                                    if self.capture[mt][ridx].valid && self.capture[mt][ridx].ref_count > 0 {
                                        self.capture[mt][ridx].ref_count = self.capture[mt][ridx].ref_count.wrapping_sub(1);
                                        if self.capture[mt][ridx].ref_count == 0 {
                                            self.capture[mt][ridx] = CAPTURE_SLOT_EMPTY;
                                        }
                                    }
                                    rk = rk.wrapping_add(1);
                                }
                                self.cands[mt][mci] = BUILD_CANDIDATE_EMPTY;
                                while self.cap_count[mt] > 0 && !self.capture[mt][self.cap_head[mt]].valid {
                                    self.cap_head[mt] = (self.cap_head[mt].wrapping_add(1)) % CAP_SIZE;
                                    self.cap_count[mt] = self.cap_count[mt].wrapping_sub(1);
                                }
                            }
                        }
                    } else {
                        {
                            let rc = self.cands[mt][mci];
                            if rc.valid {
                                let mut rk = 0usize;
                                while rk < (rc.len as usize) {
                                    let ridx = ((rc.start_idx as usize).wrapping_add(rk)) % CAP_SIZE;
                                    if self.capture[mt][ridx].valid && self.capture[mt][ridx].ref_count > 0 {
                                        self.capture[mt][ridx].ref_count = self.capture[mt][ridx].ref_count.wrapping_sub(1);
                                        if self.capture[mt][ridx].ref_count == 0 {
                                            self.capture[mt][ridx] = CAPTURE_SLOT_EMPTY;
                                        }
                                    }
                                    rk = rk.wrapping_add(1);
                                }
                                self.cands[mt][mci] = BUILD_CANDIDATE_EMPTY;
                                while self.cap_count[mt] > 0 && !self.capture[mt][self.cap_head[mt]].valid {
                                    self.cap_head[mt] = (self.cap_head[mt].wrapping_add(1)) % CAP_SIZE;
                                    self.cap_count[mt] = self.cap_count[mt].wrapping_sub(1);
                                }
                            }
                        }
                        probe!(self.perf_mask_fail_cancels += 1);
                    }
                }
            }
        }

        // 4. Process overlapping demand-miss start request (merge identical starts; drop if busy).
        if let Some((dt, spc)) = self.pending_demand_start.try_consume() {
            let dt = dt % NT;
            if Some(dt) != sq_tid {
                let mut merged = false;
                let mut ci = 0usize;
                while ci < TRACE_BUILDER_CANDS {
                    if self.cands[dt][ci].valid && !self.cands[dt][ci].sealed && self.cands[dt][ci].start_pc == spc {
                        merged = true;
                        break;
                    }
                    ci = ci.wrapping_add(1);
                }
                if !merged {
                    if !self.cands[dt][1].valid {
                        let tail = (self.cap_head[dt].wrapping_add(self.cap_count[dt])) % CAP_SIZE;
                        self.cands[dt][1] = BuildCandidate {
                            valid: true,
                            is_demand_miss: true,
                            start_pc: spc,
                            start_idx: tail as u8,
                            len: 0,
                            sealed: false,
                            ready_to_publish: false,
                            awaiting_mask_ack: false,
                        };
                    } else {
                        probe!(self.perf_missed_demand_cands += 1);
                    }
                }
            }
        }

        // 5. Process accepted Rename micro-ops (never stalls; overflow drops work).
        for acc in self.pending_accept.drain() {
            let at = (acc.tid as usize) % NT;
            if Some(at) == sq_tid {
                continue;
            }
            if acc.is_first_uop {
                if self.cap_count[at] >= CAP_SIZE {
                    probe!(self.perf_overflow_drops += 1);
                    continue;
                }
                let pos = (self.cap_head[at].wrapping_add(self.cap_count[at])) % CAP_SIZE;
                // Auto-start primary candidate if idle.
                if !self.cands[at][0].valid {
                    self.cands[at][0] = BuildCandidate {
                        valid: true,
                        is_demand_miss: false,
                        start_pc: acc.orig_pc,
                        start_idx: pos as u8,
                        len: 0,
                        sealed: false,
                        ready_to_publish: false,
                        awaiting_mask_ack: false,
                    };
                }
                let mut refs = 0u8;
                let mut ci = 0usize;
                while ci < TRACE_BUILDER_CANDS {
                    if self.cands[at][ci].valid && !self.cands[at][ci].sealed && self.cands[at][ci].len < 16 {
                        if self.cands[at][ci].len == 0 {
                            self.cands[at][ci].start_idx = pos as u8;
                        }
                        self.cands[at][ci].len = self.cands[at][ci].len.wrapping_add(1);
                        refs = refs.wrapping_add(1);
                        if self.live_auto_publish
                            && (self.cands[at][ci].len >= 16 || (acc.template.controls & 0x3) != 0)
                        {
                            self.cands[at][ci].sealed = true;
                        }
                    }
                    ci = ci.wrapping_add(1);
                }
                if refs > 0 {
                    self.capture[at][pos] = CaptureSlot {
                        valid: true,
                        orig_pc: acc.orig_pc,
                        first_rob_tag: acc.rob_tag,
                        last_rob_tag: if acc.is_last_uop { acc.rob_tag } else { ROB_TAG_NONE },
                        expected_uops: 1,
                        retired_uops: 0,
                        closed_by_last_uop: acc.is_last_uop,
                        retired_ok: false,
                        line_ref: acc.line_ref,
                        template: acc.template,
                        ref_count: refs,
                    };
                    self.cap_count[at] = self.cap_count[at].wrapping_add(1);
                }
            } else if self.cap_count[at] > 0 {
                // Continuation micro-op of a split (vector) instruction: extends the newest open slot.
                let last_pos =
                    (self.cap_head[at].wrapping_add(self.cap_count[at].wrapping_sub(1))) % CAP_SIZE;
                if self.capture[at][last_pos].valid && !self.capture[at][last_pos].closed_by_last_uop {
                    self.capture[at][last_pos].expected_uops =
                        self.capture[at][last_pos].expected_uops.wrapping_add(1);
                    if acc.is_last_uop {
                        self.capture[at][last_pos].last_rob_tag = acc.rob_tag;
                        self.capture[at][last_pos].closed_by_last_uop = true;
                    }
                }
            }
        }

        // 6. Seal requests.
        for (st, sci) in self.pending_seal_cand.drain() {
            let st = st % NT;
            if Some(st) != sq_tid && sci < TRACE_BUILDER_CANDS && self.cands[st][sci].valid {
                self.cands[st][sci].sealed = true;
            }
        }

        // 7. Process retirement observations (matched STRICTLY by ROB tag, never by PC alone).
        for ret in self.pending_retire.drain() {
            let rt = (ret.tid as usize) % NT;
            if Some(rt) == sq_tid {
                continue;
            }
            let mut k = 0usize;
            while k < self.cap_count[rt] {
                let pos = (self.cap_head[rt].wrapping_add(k)) % CAP_SIZE;
                let sl = self.capture[rt][pos];
                if sl.valid && !sl.retired_ok {
                    // Match first_rob_tag, intermediate sequential tags, or last_rob_tag.
                    let tag_matches = sl.first_rob_tag == ret.rob_tag
                        || (sl.closed_by_last_uop && sl.last_rob_tag == ret.rob_tag)
                        || (sl.expected_uops > 1
                            && sl.retired_uops < sl.expected_uops
                            && ret.rob_tag != ROB_TAG_NONE
                            && ret.rob_tag == sl.first_rob_tag.wrapping_add(sl.retired_uops as u16));
                    if tag_matches {
                        if ret.fault || !ret.success {
                            // Fault cancels all candidates covering this slot.
                            let mut ci = 0usize;
                            while ci < TRACE_BUILDER_CANDS {
                                if self.cands[rt][ci].valid {
                                    {
                            let rc = self.cands[rt][ci];
                            if rc.valid {
                                let mut rk = 0usize;
                                while rk < (rc.len as usize) {
                                    let ridx = ((rc.start_idx as usize).wrapping_add(rk)) % CAP_SIZE;
                                    if self.capture[rt][ridx].valid && self.capture[rt][ridx].ref_count > 0 {
                                        self.capture[rt][ridx].ref_count = self.capture[rt][ridx].ref_count.wrapping_sub(1);
                                        if self.capture[rt][ridx].ref_count == 0 {
                                            self.capture[rt][ridx] = CAPTURE_SLOT_EMPTY;
                                        }
                                    }
                                    rk = rk.wrapping_add(1);
                                }
                                self.cands[rt][ci] = BUILD_CANDIDATE_EMPTY;
                                while self.cap_count[rt] > 0 && !self.capture[rt][self.cap_head[rt]].valid {
                                    self.cap_head[rt] = (self.cap_head[rt].wrapping_add(1)) % CAP_SIZE;
                                    self.cap_count[rt] = self.cap_count[rt].wrapping_sub(1);
                                }
                            }
                        }
                                }
                                ci = ci.wrapping_add(1);
                            }
                        } else {
                            self.capture[rt][pos].retired_uops =
                                self.capture[rt][pos].retired_uops.wrapping_add(1);
                            if ret.is_last_uop
                                && sl.closed_by_last_uop
                                && sl.last_rob_tag == ret.rob_tag
                                && self.capture[rt][pos].retired_uops >= sl.expected_uops
                            {
                                self.capture[rt][pos].retired_ok = true;
                            }
                        }
                        break;
                    }
                }
                k = k.wrapping_add(1);
            }
        }

        // 8. Check sealed candidates: ready to request ICache mask ack iff ALL slots retired_ok.
        let mut tid = 0usize;
        while tid < NT {
            let mut ci = 0usize;
            while ci < TRACE_BUILDER_CANDS {
                let c = self.cands[tid][ci];
                if c.valid && c.sealed && c.len > 0 && !c.awaiting_mask_ack {
                    let mut all_ok = true;
                    let mut k = 0usize;
                    while k < (c.len as usize) {
                        let pos = ((c.start_idx as usize).wrapping_add(k)) % CAP_SIZE;
                        if !self.capture[tid][pos].valid || !self.capture[tid][pos].retired_ok {
                            all_ok = false;
                            break;
                        }
                        k = k.wrapping_add(1);
                    }
                    if all_ok {
                        if self.live_auto_publish {
                            let s0 = self.capture[tid][c.start_idx as usize];
                            self.last_published[tid] = PublishedTraceEvent {
                                valid: true,
                                start_pc: c.start_pc,
                                inst_count: c.len,
                                line_ref0: s0.line_ref,
                            };
                            let total = c.len as usize;
                            let b0_n = if total < RENAME_WIDTH { total } else { RENAME_WIDTH };
                            let b1_n = if total > RENAME_WIDTH {
                                let rem = total.wrapping_sub(RENAME_WIDTH);
                                if rem < RENAME_WIDTH { rem } else { RENAME_WIDTH }
                            } else {
                                0
                            };
                            let mut dir_req = TRACE_DIR_INSTALL_REQ_EMPTY;
                            dir_req.start_pc = c.start_pc;
                            dir_req.tid = tid as u8;
                            dir_req.bank0_count = b0_n as u8;
                            dir_req.bank1_count = b1_n as u8;
                            dir_req.full_scalar_bank0 = b0_n == RENAME_WIDTH;
                            dir_req.path.ft_count = 1;
                            dir_req.path.line_refs[0] = s0.line_ref;
                            let mut buf_req = PAYLOAD_INSTALL_REQ_EMPTY;
                            buf_req.bank0_count = b0_n as u8;
                            buf_req.bank1_count = b1_n as u8;
                            let mut pk = 0usize;
                            while pk < b0_n {
                                let pidx = ((c.start_idx as usize).wrapping_add(pk)) % CAP_SIZE;
                                buf_req.bank0[pk] = self.capture[tid][pidx].template;
                                pk = pk.wrapping_add(1);
                            }
                            let mut pk1 = 0usize;
                            while pk1 < b1_n {
                                let pidx = ((c.start_idx as usize).wrapping_add(RENAME_WIDTH).wrapping_add(pk1)) % CAP_SIZE;
                                buf_req.bank1[pk1] = self.capture[tid][pidx].template;
                                pk1 = pk1.wrapping_add(1);
                            }
                            self.state_pub_valid = true;
                            self.state_pub_dir = dir_req;
                            self.state_pub_buf = buf_req;
                            probe!(self.perf_published += 1);
                            let mut rk = 0usize;
                            while rk < (c.len as usize) {
                                let ridx = ((c.start_idx as usize).wrapping_add(rk)) % CAP_SIZE;
                                if self.capture[tid][ridx].valid && self.capture[tid][ridx].ref_count > 0 {
                                    self.capture[tid][ridx].ref_count =
                                        self.capture[tid][ridx].ref_count.wrapping_sub(1);
                                    if self.capture[tid][ridx].ref_count == 0 {
                                        self.capture[tid][ridx] = CAPTURE_SLOT_EMPTY;
                                    }
                                }
                                rk = rk.wrapping_add(1);
                            }
                            self.cands[tid][ci] = BUILD_CANDIDATE_EMPTY;
                            while self.cap_count[tid] > 0
                                && !self.capture[tid][self.cap_head[tid]].valid
                            {
                                self.cap_head[tid] =
                                    (self.cap_head[tid].wrapping_add(1)) % CAP_SIZE;
                                self.cap_count[tid] = self.cap_count[tid].wrapping_sub(1);
                            }
                        } else {
                            self.cands[tid][ci].ready_to_publish = true;
                            self.cands[tid][ci].awaiting_mask_ack = true;
                        }
                    }
                }
                ci = ci.wrapping_add(1);
            }
            tid = tid.wrapping_add(1);
        }
    }
}
