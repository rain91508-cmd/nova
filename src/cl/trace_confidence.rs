//! Trace Confidence Table (TCT) — BACv2 §6.2b.
//!
//! Phase 1K standalone hardware block (`TraceConfidenceCL`):
//! - Per-thread untagged 512-entry (default) table of 2-bit saturating confidence
//!   (reset 2, prefer trace at 2..=3) and retry counters (reset 0, period 16).
//! - Leader read (lane A) beside S1, optional lane B read (`READ_LANES == 2`)
//!   with bank selection on index bit 4 (A wins bank conflict -> B gets no hint).
//! - Pure ownership decision helper implementing BACv2 §6.2b rules 1–5 (including
//!   8 validated scalar instruction override and 16th-trial retry clear).
//! - Per-thread ordered feedback FIFO (depth 4, applies <= 1 record/cycle,
//!   older retry clear before younger increment, overflow discards newest and
//!   counts loss, context change/reset restores cold state).

use crate::cl::params::{
    MAX_THREADS, RENAME_WIDTH, TCT_ENTRIES, TCT_FEEDBACK_DEPTH, TCT_RETRY_PERIOD,
};
use crate::cl::types::{TctFeedbackBundle, TCT_FEEDBACK_BUNDLE_EMPTY};
use ratchet::{cl_component, cl_impl, probe, ClTrace, Pending, PendingBatch, ProbeState};

/// S1 TCT read request (lane A required, optional lane B).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TctReadReq {
    pub tid: usize,
    pub a_valid: bool,
    pub a_start_pc: u64,
    pub b_valid: bool,
    pub b_start_pc: u64,
}

/// Synchronous TCT hint read response (reads registered state; never stalls).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TctReadResp {
    pub a_hint_valid: bool,
    pub a_index: u16,
    pub a_prefer_trace: bool,
    pub b_hint_valid: bool,
    pub b_index: u16,
    pub b_prefer_trace: bool,
    pub b_bank_conflict: bool,
}

pub const TCT_READ_RESP_EMPTY: TctReadResp = TctReadResp {
    a_hint_valid: false,
    a_index: 0,
    a_prefer_trace: false,
    b_hint_valid: false,
    b_index: 0,
    b_prefer_trace: false,
    b_bank_conflict: false,
};

/// Ownership switch decision outcome (BACv2 §6.2b rules 1–5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TctSwitchDecision {
    pub permit_trace: bool,
    pub is_trial: bool,
    pub is_scalar_override: bool,
    pub advance_retry: bool,
}

/// Retry-increment event submitted once per refused eligible original start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TctRetryIncReq {
    pub valid: bool,
    pub tid: usize,
    pub index: u16,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::TctSwitchDecision;

    /// BACv2 §6.2b index hash:
    /// `w = log2(ENTRIES)`, `x = ((pc >> 1) ^ (pc >> (w + 1))) mod ENTRIES`,
    /// `index = x with bit 4 replaced by pc[5]`.
    pub fn tct_index<const ENTRIES: usize>(start_pc: u64) -> usize {
        let mut e = ENTRIES;
        let mut w = 0u32;
        while e > 1 {
            e = e.wrapping_shr(1);
            w = w.wrapping_add(1);
        }
        let mask = (ENTRIES - 1) as u64;
        let x = (start_pc.wrapping_shr(1) ^ start_pc.wrapping_shr(w.wrapping_add(1))) & mask;
        let bit5 = (start_pc.wrapping_shr(5)) & 1;
        let idx = (x & !(1u64.wrapping_shl(4))) | bit5.wrapping_shl(4);
        idx as usize
    }

    pub fn sat2_update(cur: u8, reward: bool) -> u8 {
        if reward {
            if cur < 3 { cur.wrapping_add(1) } else { 3 }
        } else if cur > 0 {
            cur.wrapping_sub(1)
        } else {
            0
        }
    }

    /// Evaluate BACv2 §6.2b rules 1–5 for an eligible start outside trace mode.
    pub fn evaluate_entry(
        tct_enable: bool,
        hint_valid: bool,
        prefer_trace: bool,
        validated_scalar_bank0: usize,
        rename_width: usize,
        cur_retry: u8,
        retry_period: usize,
    ) -> TctSwitchDecision {
        // Rule 1: TCT disabled -> permit without feedback.
        if !tct_enable {
            return TctSwitchDecision {
                permit_trace: true,
                is_trial: false,
                is_scalar_override: false,
                advance_retry: false,
            };
        }
        // Rule 2: No hint or confidence favors trace (2 or 3) -> permit.
        if !hint_valid || prefer_trace {
            return TctSwitchDecision {
                permit_trace: true,
                is_trial: false,
                is_scalar_override: false,
                advance_retry: false,
            };
        }
        // Rule 3: First bank already has renameWidth contiguous validated scalar insts.
        if validated_scalar_bank0 >= rename_width {
            return TctSwitchDecision {
                permit_trace: true,
                is_trial: false,
                is_scalar_override: true,
                advance_retry: false,
            };
        }
        // Rules 4 & 5: Increment retry once; at retry_period permit one trial & clear.
        let next_retry = (cur_retry as usize).wrapping_add(1);
        if next_retry >= retry_period {
            TctSwitchDecision {
                permit_trace: true,
                is_trial: true,
                is_scalar_override: false,
                advance_retry: true,
            }
        } else {
            TctSwitchDecision {
                permit_trace: false,
                is_trial: false,
                is_scalar_override: false,
                advance_retry: true,
            }
        }
    }
}

#[cl_component]
pub struct TraceConfidenceCL<
    const ENTRIES: usize = TCT_ENTRIES,
    const NUM_THREADS: usize = MAX_THREADS,
    const READ_LANES: usize = 1,
    const RETRY_PERIOD: usize = TCT_RETRY_PERIOD,
    const FEEDBACK_DEPTH: usize = TCT_FEEDBACK_DEPTH,
> {
    pub tct_enable: bool,

    /// Per-thread 2-bit confidence counters (reset = 2, prefer trace at >= 2).
    #[state(default = [[2; ENTRIES]; NUM_THREADS])]
    pub confidence: [[u8; ENTRIES]; NUM_THREADS],
    /// Per-thread retry counters (reset = 0).
    #[state(default = [[0; ENTRIES]; NUM_THREADS])]
    pub retry: [[u8; ENTRIES]; NUM_THREADS],

    /// Per-thread ordered feedback FIFO (depth FEEDBACK_DEPTH).
    #[state(default = [[TCT_FEEDBACK_BUNDLE_EMPTY; FEEDBACK_DEPTH]; NUM_THREADS])]
    fb_fifo: [[TctFeedbackBundle; FEEDBACK_DEPTH]; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    fb_head: [usize; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    fb_count: [usize; NUM_THREADS],

    #[probe(state, layer = "perf", default = 0)]
    pub perf_feedback_applied: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_feedback_dropped: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_bank_conflicts: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_trials: ProbeState<u64>,

    #[pending(vis = bypass)]
    pending_feedback: PendingBatch<TctFeedbackBundle, 4>,
    #[pending(vis = bypass)]
    pending_retry_inc: PendingBatch<TctRetryIncReq, 2>,
    #[pending(vis = bypass)]
    pending_ctx_reset: Pending<usize>,
}

impl<
    const ENTRIES: usize,
    const NUM_THREADS: usize,
    const READ_LANES: usize,
    const RETRY_PERIOD: usize,
    const FEEDBACK_DEPTH: usize,
> TraceConfidenceCL<ENTRIES, NUM_THREADS, READ_LANES, RETRY_PERIOD, FEEDBACK_DEPTH>
{
    pub fn construct(tct_enable: bool) -> Self {
        assert!(ENTRIES >= 32 && ENTRIES.is_power_of_two());
        assert!(NUM_THREADS >= 1 && NUM_THREADS.is_power_of_two());
        assert!(READ_LANES == 1 || READ_LANES == 2);
        assert!(RETRY_PERIOD >= 1 && RETRY_PERIOD <= 255);
        assert!(FEEDBACK_DEPTH >= 1);
        Self::cl_new(tct_enable)
    }
}

#[cl_impl]
impl<
    const ENTRIES: usize,
    const NUM_THREADS: usize,
    const READ_LANES: usize,
    const RETRY_PERIOD: usize,
    const FEEDBACK_DEPTH: usize,
> TraceConfidenceCL<ENTRIES, NUM_THREADS, READ_LANES, RETRY_PERIOD, FEEDBACK_DEPTH>
{
    /// Read registered confidence hints for A (and optional B when READ_LANES == 2).
    #[callee(vis = bypass)]
    pub fn read_hints(&mut self, req: TctReadReq) -> TctReadResp {
        let tid = req.tid % NUM_THREADS;
        let mut resp = TCT_READ_RESP_EMPTY;
        if !self.tct_enable {
            return resp;
        }
        let mut a_bank = 2usize;
        if req.a_valid {
            let idx = pure::tct_index::<ENTRIES>(req.a_start_pc);
            a_bank = (idx.wrapping_shr(4)) & 1;
            resp.a_hint_valid = true;
            resp.a_index = idx as u16;
            resp.a_prefer_trace = self.confidence[tid][idx] >= 2;
        }
        if READ_LANES == 2 && req.b_valid {
            let b_idx = pure::tct_index::<ENTRIES>(req.b_start_pc);
            let b_bank = (b_idx.wrapping_shr(4)) & 1;
            if req.a_valid && b_bank == a_bank {
                // Index bit 4 bank conflict: A wins, B gets no hint.
                resp.b_bank_conflict = true;
            } else {
                resp.b_hint_valid = true;
                resp.b_index = b_idx as u16;
                resp.b_prefer_trace = self.confidence[tid][b_idx] >= 2;
            }
        }
        resp
    }

    /// Evaluate ownership decision for an eligible start outside trace mode.
    #[callee(vis = bypass)]
    pub fn decide_entry(
        &mut self,
        tid: usize,
        hint_valid: bool,
        index: u16,
        prefer_trace: bool,
        validated_scalar_bank0: usize,
    ) -> TctSwitchDecision {
        let t = tid % NUM_THREADS;
        let mask = ENTRIES - 1;
        let idx = (index as usize) & mask;
        let cur_retry = self.retry[t][idx];
        pure::evaluate_entry(
            self.tct_enable,
            hint_valid,
            prefer_trace,
            validated_scalar_bank0,
            RENAME_WIDTH,
            cur_retry,
            RETRY_PERIOD,
        )
    }

    /// Enqueue an ordered delivery observation (never stalls; overflow drops newest).
    #[callee(vis = bypass)]
    pub fn push_feedback(&mut self, fb: TctFeedbackBundle) {
        self.pending_feedback.push(fb);
    }

    /// Advance retry counter once for a refused eligible original start (or clear on trial).
    #[callee(vis = bypass)]
    pub fn record_retry_opportunity(&mut self, req: TctRetryIncReq) {
        self.pending_retry_inc.push(req);
    }

    /// Context change or reset: discard queued feedback and restore cold table state.
    #[callee(vis = bypass)]
    pub fn context_reset(&mut self, tid: usize) {
        self.pending_ctx_reset.set(tid);
    }

    #[commit]
    pub fn apply(&mut self) {
        let reset_tid = self.pending_ctx_reset.try_consume().map(|t| t % NUM_THREADS);
        if let Some(rtid) = reset_tid {
            let mut i = 0usize;
            while i < ENTRIES {
                self.confidence[rtid][i] = 2;
                self.retry[rtid][i] = 0;
                i = i.wrapping_add(1);
            }
            self.fb_head[rtid] = 0;
            self.fb_count[rtid] = 0;
            let mut f = 0usize;
            while f < FEEDBACK_DEPTH {
                self.fb_fifo[rtid][f] = TCT_FEEDBACK_BUNDLE_EMPTY;
                f = f.wrapping_add(1);
            }
        }

        let mask = ENTRIES - 1;

        // 1. Apply at most one older queued feedback record per thread FIRST
        //    (older retry clear precedes younger retry increment).
        let mut t = 0usize;
        while t < NUM_THREADS {
            if self.fb_count[t] > 0 {
                let h = self.fb_head[t];
                let rec = self.fb_fifo[t][h];
                self.fb_fifo[t][h] = TCT_FEEDBACK_BUNDLE_EMPTY;
                self.fb_head[t] = (h.wrapping_add(1)) % FEEDBACK_DEPTH;
                self.fb_count[t] = self.fb_count[t].wrapping_sub(1);
                if rec.valid {
                    let idx = (rec.index as usize) & mask;
                    self.confidence[t][idx] = pure::sat2_update(self.confidence[t][idx], rec.reward);
                    if rec.clear_retry {
                        self.retry[t][idx] = 0;
                    }
                    probe!(self.perf_feedback_applied += 1);
                }
            }
            t = t.wrapping_add(1);
        }

        // 2. Apply younger retry increments (wrapping to 0 on RETRY_PERIOD trial).
        for r in self.pending_retry_inc.drain() {
            if !r.valid {
                continue;
            }
            let rt = r.tid % NUM_THREADS;
            if Some(rt) == reset_tid {
                continue;
            }
            let idx = (r.index as usize) & mask;
            let next = (self.retry[rt][idx] as usize).wrapping_add(1);
            if next >= RETRY_PERIOD {
                self.retry[rt][idx] = 0;
                probe!(self.perf_trials += 1);
            } else {
                self.retry[rt][idx] = next as u8;
            }
        }

        // 3. Enqueue newly arrived feedback records (overflow discards newest & counts loss).
        for fb in self.pending_feedback.drain() {
            if !fb.valid {
                continue;
            }
            let ft = (fb.tid as usize) % NUM_THREADS;
            if Some(ft) == reset_tid {
                continue;
            }
            if self.fb_count[ft] < FEEDBACK_DEPTH {
                let tail = (self.fb_head[ft].wrapping_add(self.fb_count[ft])) % FEEDBACK_DEPTH;
                self.fb_fifo[ft][tail] = fb;
                self.fb_count[ft] = self.fb_count[ft].wrapping_add(1);
            } else {
                probe!(self.perf_feedback_dropped += 1);
            }
        }
    }
}
