//! Interleaved 24-entry Decode-to-Rename delivery FIFO (Decode §§3–4).
//!
//! Phase 1O standalone hardware block (`DeliveryQueueCL`):
//! - Packed FIFO of `DEPTH = 24` positions per thread interleaved over
//!   `WIDTH = 8` banks (`bank = pos % WIDTH`, advance mod `DEPTH`).
//! - Strict credit conservation: `free + reserved + occupied + sum(credit_pipe) == DEPTH`.
//! - Reservations cannot consume pending return credits; a cancelled reservation
//!   returns its credit exactly once.
//! - Dequeue at cycle `t` returns credit at `t + CREDIT_DELAY` (default 2).
//! - One append source per cycle (ordinary or trace); new appends become visible
//!   at the registered head in the next cycle.
//! - Head presentation crosses prior appends and mixed sources up to `WIDTH`.
//! - Partial acceptance retains the suffix; squash trims suffix and cancels
//!   affected reservations/observations without negative feedback or double return.
//! - Decode §4 delivery observation: tracks `in_trace_mode`, `obs_index`, and
//!   accepted original instruction count (`is_last_uop`) up to `TCT_THRESHOLD` (8),
//!   emitting at most one reward or early-exit penalty per trace run.

use crate::cl::params::{
    DELIVERY_CREDIT_DELAY, DELIVERY_QUEUE_DEPTH, MAX_THREADS, RENAME_WIDTH, TCT_THRESHOLD,
};
use crate::cl::types::{TctFeedbackBundle, TCT_FEEDBACK_BUNDLE_EMPTY};
use ratchet::{cl_component, cl_impl, probe, ClTrace, Pending, PendingBatch, ProbeState};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub enum DeliverySource {
    #[default]
    Ordinary,
    Trace,
}

/// One expanded micro-op position stored in the delivery queue.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DeliveryUop {
    pub valid: bool,
    pub source: DeliverySource,
    pub pc: u64,
    pub inst: u32,
    pub is_first_uop: bool,
    pub is_last_uop: bool,
    pub serializing: bool,
    pub serial_precond_done: bool,
    pub bb_idx: u16,
    pub tct_index: u16,
}

pub const DELIVERY_UOP_EMPTY: DeliveryUop = DeliveryUop {
    valid: false,
    source: DeliverySource::Ordinary,
    pc: 0,
    inst: 0,
    is_first_uop: false,
    is_last_uop: false,
    serializing: false,
    serial_precond_done: false,
    bb_idx: 0,
    tct_index: 0,
};

/// Reserve positions for a source before launching an append.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DeliveryReserveReq {
    pub tid: usize,
    pub source: DeliverySource,
    pub count: usize,
}

/// Cancel an unused reservation (returns credit once).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DeliveryCancelReserveReq {
    pub tid: usize,
    pub source: DeliverySource,
    pub count: usize,
}

/// Single-source append bundle (consumes reserved credits of that source).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct DeliveryAppendReq<const W: usize = RENAME_WIDTH> {
    pub tid: usize,
    pub source: DeliverySource,
    pub count: usize,
    /// TCT index of original trace start (meaningful when `source == Trace`).
    pub start_tct_index: u16,
    pub uops: [DeliveryUop; W],
}

impl<const W: usize> Default for DeliveryAppendReq<W> {
    fn default() -> Self {
        Self {
            tid: 0,
            source: DeliverySource::Ordinary,
            count: 0,
            start_tct_index: 0,
            uops: [DELIVERY_UOP_EMPTY; W],
        }
    }
}

/// Registered head presentation to Rename (up to `W` consecutive micro-ops).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct DeliveryHeadView<const W: usize = RENAME_WIDTH> {
    pub count: usize,
    pub uops: [DeliveryUop; W],
}

/// Rename acceptance of the oldest `count` presented head micro-ops.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DeliveryAcceptReq {
    pub tid: usize,
    pub count: usize,
}

/// Squash suffix of thread `tid`, keeping the oldest `keep_occupied` entries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DeliverySquashReq {
    pub tid: usize,
    pub keep_occupied: usize,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{DeliveryHeadView, DeliveryUop, DELIVERY_UOP_EMPTY};

    pub fn head_view<const DEPTH: usize, const W: usize>(
        ring: &[DeliveryUop; DEPTH],
        head: usize,
        occupied: usize,
    ) -> DeliveryHeadView<W> {
        let mut out = DeliveryHeadView {
            count: 0,
            uops: [DELIVERY_UOP_EMPTY; W],
        };
        let n = if occupied < W { occupied } else { W };
        let mut i = 0usize;
        while i < n {
            let pos = (head.wrapping_add(i)) % DEPTH;
            out.uops[i] = ring[pos];
            i = i.wrapping_add(1);
        }
        out.count = n;
        out
    }

    pub fn sum_pending_credits<const DELAY: usize>(pipe: &[usize; DELAY]) -> usize {
        let mut s = 0usize;
        let mut i = 0usize;
        while i < DELAY {
            s = s.wrapping_add(pipe[i]);
            i = i.wrapping_add(1);
        }
        s
    }
}

#[cl_component]
pub struct DeliveryQueueCL<
    const DEPTH: usize = DELIVERY_QUEUE_DEPTH,
    const WIDTH: usize = RENAME_WIDTH,
    const CREDIT_DELAY: usize = DELIVERY_CREDIT_DELAY,
    const NUM_THREADS: usize = MAX_THREADS,
    const THRESHOLD: usize = TCT_THRESHOLD,
> {
    /// Interleaved ring buffer per thread (`bank = pos % WIDTH`).
    #[state(default = [[DELIVERY_UOP_EMPTY; DEPTH]; NUM_THREADS])]
    pub ring: [[DeliveryUop; DEPTH]; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub head: [usize; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub occupied: [usize; NUM_THREADS],

    /// Credit accounting: `free + reserved_ord + reserved_trace + occupied + sum(credit_pipe) == DEPTH`.
    #[state(default = [DEPTH; NUM_THREADS])]
    pub free_credits: [usize; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub reserved_ord: [usize; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub reserved_trace: [usize; NUM_THREADS],
    /// Credit return delay pipe: slot 0 returns at end of next commit, slot `CREDIT_DELAY-1` is newest.
    #[state(default = [[0; CREDIT_DELAY]; NUM_THREADS])]
    pub credit_pipe: [[usize; CREDIT_DELAY]; NUM_THREADS],

    /// Decode §4 delivery observation state per thread.
    #[state(default = [false; NUM_THREADS])]
    pub in_trace_mode: [bool; NUM_THREADS],
    #[state(default = [false; NUM_THREADS])]
    pub obs_active: [bool; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub obs_index: [u16; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub obs_orig_count: [usize; NUM_THREADS],
    /// Last emitted TCT feedback (cleared on consume or next cycle).
    #[state(default = [TCT_FEEDBACK_BUNDLE_EMPTY; NUM_THREADS])]
    pub last_feedback: [TctFeedbackBundle; NUM_THREADS],

    #[probe(state, layer = "perf", default = 0)]
    pub perf_appends_ord: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_appends_trace: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_accepted_uops: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_tct_rewards: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_tct_penalties: ProbeState<u64>,

    #[pending(vis = bypass)]
    pending_reserve: PendingBatch<DeliveryReserveReq, 2>,
    #[pending(vis = bypass)]
    pending_cancel_reserve: PendingBatch<DeliveryCancelReserveReq, 2>,
    /// Single-source append slot: enforces at most one append source per cycle.
    #[pending(vis = bypass)]
    pending_append: Pending<DeliveryAppendReq<WIDTH>>,
    #[pending(vis = bypass)]
    pending_accept: Pending<DeliveryAcceptReq>,
    #[pending(vis = bypass)]
    pending_squash: PendingBatch<DeliverySquashReq, 2>,
}

impl<
    const DEPTH: usize,
    const WIDTH: usize,
    const CREDIT_DELAY: usize,
    const NUM_THREADS: usize,
    const THRESHOLD: usize,
> DeliveryQueueCL<DEPTH, WIDTH, CREDIT_DELAY, NUM_THREADS, THRESHOLD>
{
    pub fn construct() -> Self {
        assert!(WIDTH >= 1 && DEPTH >= WIDTH && DEPTH % WIDTH == 0);
        assert!(CREDIT_DELAY >= 1);
        assert!(NUM_THREADS >= 1 && NUM_THREADS.is_power_of_two());
        assert!(THRESHOLD >= 1);
        Self::cl_new()
    }
}

#[cl_impl]
impl<
    const DEPTH: usize,
    const WIDTH: usize,
    const CREDIT_DELAY: usize,
    const NUM_THREADS: usize,
    const THRESHOLD: usize,
> DeliveryQueueCL<DEPTH, WIDTH, CREDIT_DELAY, NUM_THREADS, THRESHOLD>
{
    /// Pure read of the registered head view (up to `WIDTH` consecutive micro-ops).
    #[callee(vis = bypass)]
    pub fn peek_head(&mut self, tid: usize) -> DeliveryHeadView<WIDTH> {
        let t = tid % NUM_THREADS;
        pure::head_view::<DEPTH, WIDTH>(&self.ring[t], self.head[t], self.occupied[t])
    }

    /// Available append credits (excludes pending return credits in flight).
    #[callee(vis = bypass)]
    pub fn available_credits(&mut self, tid: usize) -> usize {
        self.free_credits[tid % NUM_THREADS]
    }

    /// Reserve positions before launching an append.
    #[callee(vis = bypass)]
    pub fn reserve(&mut self, req: DeliveryReserveReq) {
        self.pending_reserve.push(req);
    }

    /// Cancel an unused reservation (returns credit once).
    #[callee(vis = bypass)]
    pub fn cancel_reserve(&mut self, req: DeliveryCancelReserveReq) {
        self.pending_cancel_reserve.push(req);
    }

    /// Single-source append (rdy enforces at most one append per cycle).
    #[callee(vis = bypass)]
    pub fn append(&mut self, req: DeliveryAppendReq<WIDTH>) {
        self.pending_append.set(req);
    }

    /// Rename accepts oldest `count` presented micro-ops.
    #[callee(vis = bypass)]
    pub fn accept_prefix(&mut self, req: DeliveryAcceptReq) {
        self.pending_accept.set(req);
    }

    /// Squash suffix of thread `tid`, keeping oldest `keep_occupied` entries.
    #[callee(vis = bypass)]
    pub fn squash(&mut self, req: DeliverySquashReq) {
        self.pending_squash.push(req);
    }

    #[commit]
    pub fn apply(&mut self) {
        // Clear previous cycle's emitted feedback pulse.
        let mut tc = 0usize;
        while tc < NUM_THREADS {
            self.last_feedback[tc] = TCT_FEEDBACK_BUNDLE_EMPTY;
            tc = tc.wrapping_add(1);
        }

        // 0. Advance credit return delay pipe: slot 0 returns to free_credits now.
        let mut tp = 0usize;
        while tp < NUM_THREADS {
            let returning = self.credit_pipe[tp][0];
            self.free_credits[tp] = self.free_credits[tp].wrapping_add(returning);
            let mut k = 0usize;
            while k + 1 < CREDIT_DELAY {
                self.credit_pipe[tp][k] = self.credit_pipe[tp][k + 1];
                k = k.wrapping_add(1);
            }
            self.credit_pipe[tp][CREDIT_DELAY - 1] = 0;
            tp = tp.wrapping_add(1);
        }

        // 1. Apply squash BEFORE append or acceptance (Decode §3.1).
        let mut squashed_tid = [false; NUM_THREADS];
        for sq in self.pending_squash.drain() {
            let t = sq.tid % NUM_THREADS;
            squashed_tid[t] = true;
            let keep = if sq.keep_occupied < self.occupied[t] {
                sq.keep_occupied
            } else {
                self.occupied[t]
            };
            let dropped = self.occupied[t].wrapping_sub(keep);
            let mut d = 0usize;
            while d < dropped {
                let pos = (self.head[t].wrapping_add(keep).wrapping_add(d)) % DEPTH;
                self.ring[t][pos] = DELIVERY_UOP_EMPTY;
                d = d.wrapping_add(1);
            }
            self.occupied[t] = keep;
            // Cancel reserved credits and return dropped + reserved credits once.
            let res_total = self.reserved_ord[t].wrapping_add(self.reserved_trace[t]);
            self.reserved_ord[t] = 0;
            self.reserved_trace[t] = 0;
            self.free_credits[t] = self.free_credits[t]
                .wrapping_add(dropped)
                .wrapping_add(res_total);
            // Cancellation ends affected trace run without negative observation (Decode §4).
            self.in_trace_mode[t] = false;
            self.obs_active[t] = false;
            self.obs_orig_count[t] = 0;
        }

        // 2. Process reservation cancellations (skipped for squashed threads since already freed).
        for cr in self.pending_cancel_reserve.drain() {
            let t = cr.tid % NUM_THREADS;
            if squashed_tid[t] {
                continue;
            }
            match cr.source {
                DeliverySource::Ordinary => {
                    let c = if cr.count < self.reserved_ord[t] {
                        cr.count
                    } else {
                        self.reserved_ord[t]
                    };
                    self.reserved_ord[t] = self.reserved_ord[t].wrapping_sub(c);
                    self.free_credits[t] = self.free_credits[t].wrapping_add(c);
                }
                DeliverySource::Trace => {
                    let c = if cr.count < self.reserved_trace[t] {
                        cr.count
                    } else {
                        self.reserved_trace[t]
                    };
                    self.reserved_trace[t] = self.reserved_trace[t].wrapping_sub(c);
                    self.free_credits[t] = self.free_credits[t].wrapping_add(c);
                }
            }
        }

        // 3. Process Rename prefix acceptance (schedules credit return at t + CREDIT_DELAY).
        if let Some(acc) = self.pending_accept.try_consume() {
            let t = acc.tid % NUM_THREADS;
            if !squashed_tid[t] && acc.count > 0 {
                let max_acc = if self.occupied[t] < WIDTH {
                    self.occupied[t]
                } else {
                    WIDTH
                };
                let n = if acc.count < max_acc { acc.count } else { max_acc };
                let mut i = 0usize;
                while i < n {
                    let pos = (self.head[t].wrapping_add(i)) % DEPTH;
                    self.ring[t][pos] = DELIVERY_UOP_EMPTY;
                    i = i.wrapping_add(1);
                }
                self.head[t] = (self.head[t].wrapping_add(n)) % DEPTH;
                self.occupied[t] = self.occupied[t].wrapping_sub(n);
                self.credit_pipe[t][CREDIT_DELAY - 1] =
                    self.credit_pipe[t][CREDIT_DELAY - 1].wrapping_add(n);
                probe!(self.perf_accepted_uops += n as u64);
            }
        }

        // 4. Process single-source append (consumes reserved credits of that source).
        if let Some(app) = self.pending_append.try_consume() {
            let t = app.tid % NUM_THREADS;
            if !squashed_tid[t] && app.count > 0 {
                let n = if app.count <= WIDTH { app.count } else { WIDTH };
                let avail_res = match app.source {
                    DeliverySource::Ordinary => self.reserved_ord[t],
                    DeliverySource::Trace => self.reserved_trace[t],
                };
                if avail_res >= n && self.occupied[t].wrapping_add(n) <= DEPTH {
                    let base = (self.head[t].wrapping_add(self.occupied[t])) % DEPTH;
                    let mut orig_completed = 0usize;
                    let mut i = 0usize;
                    while i < n {
                        let pos = (base.wrapping_add(i)) % DEPTH;
                        let mut u = app.uops[i];
                        u.valid = true;
                        u.source = app.source;
                        self.ring[t][pos] = u;
                        if u.is_last_uop {
                            orig_completed = orig_completed.wrapping_add(1);
                        }
                        i = i.wrapping_add(1);
                    }
                    self.occupied[t] = self.occupied[t].wrapping_add(n);
                    match app.source {
                        DeliverySource::Ordinary => {
                            self.reserved_ord[t] = self.reserved_ord[t].wrapping_sub(n);
                            probe!(self.perf_appends_ord += 1);
                            // Genuine return to ordinary delivery ends trace run.
                            if self.in_trace_mode[t] {
                                self.in_trace_mode[t] = false;
                                if self.obs_active[t] {
                                    self.last_feedback[t] = TctFeedbackBundle {
                                        valid: true,
                                        tid: t as u8,
                                        index: self.obs_index[t],
                                        reward: false,
                                        clear_retry: false,
                                    };
                                    self.obs_active[t] = false;
                                    self.obs_orig_count[t] = 0;
                                    probe!(self.perf_tct_penalties += 1);
                                }
                            }
                        }
                        DeliverySource::Trace => {
                            self.reserved_trace[t] = self.reserved_trace[t].wrapping_sub(n);
                            probe!(self.perf_appends_trace += 1);
                            if !self.in_trace_mode[t] {
                                self.in_trace_mode[t] = true;
                                self.obs_active[t] = true;
                                self.obs_index[t] = app.start_tct_index;
                                self.obs_orig_count[t] = 0;
                            }
                            if self.obs_active[t] && orig_completed > 0 {
                                let sum = self.obs_orig_count[t].wrapping_add(orig_completed);
                                let sat = if sum >= THRESHOLD { THRESHOLD } else { sum };
                                self.obs_orig_count[t] = sat;
                                if sat >= THRESHOLD {
                                    self.last_feedback[t] = TctFeedbackBundle {
                                        valid: true,
                                        tid: t as u8,
                                        index: self.obs_index[t],
                                        reward: true,
                                        clear_retry: true,
                                    };
                                    self.obs_active[t] = false;
                                    probe!(self.perf_tct_rewards += 1);
                                }
                            }
                        }
                    }
                }
            }
        }

        // 5. Process new reservations (cannot consume pending return credits).
        for res in self.pending_reserve.drain() {
            let t = res.tid % NUM_THREADS;
            if squashed_tid[t] || res.count == 0 {
                continue;
            }
            if self.free_credits[t] >= res.count {
                self.free_credits[t] = self.free_credits[t].wrapping_sub(res.count);
                match res.source {
                    DeliverySource::Ordinary => {
                        self.reserved_ord[t] = self.reserved_ord[t].wrapping_add(res.count);
                    }
                    DeliverySource::Trace => {
                        self.reserved_trace[t] = self.reserved_trace[t].wrapping_add(res.count);
                    }
                }
            }
        }
    }
}
