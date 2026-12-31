//! FTQ: Fetch Target Queue (v2), converted from `ftq_cl.py`, extended for
//! Phase 1H early-mode tokens, paired slots, confirmation, and provisional cuts
//! (`FTQ_Block_Spec.md` §§3–4).
//!
//! - Each entry is a pair slot holding up to 2 FTs (independent of `LANES` fetch
//!   width, supporting 1/1, 1/2, 2/1, and 2/2).
//! - Lane sidecars store `FtToken` (preserving original offset 0/1 even when B
//!   becomes head), `provisional` state, `TctHintBundle`, and `cancelled_mask`.
//! - `early_insert_pair` grants bounded tokens at S1 (`provisional = true`,
//!   `bb_idx = None`).
//! - `confirm_ft` confirms up to 2 consecutive oldest provisional FTs per cycle,
//!   works when FTQ is full, supports same-edge bypass in `peek_confirmed_head`,
//!   and runs concurrently with appends.
//! - `override_ft` and `retry_ft` apply ordered provisional suffix removal
//!   (FTQ §4.5a) before confirmations and pops, preserving the surviving lane's
//!   original offset and slot generation.

use crate::cl::params::{FTQ_ENTRIES, MAX_FETCH_REQ_PER_CYCLE, MAX_THREADS};
use crate::cl::types::{
    FTQEntry, FTQHeadEntry, FTQInsertReq, FtConfirmBundle, FtOverrideBundle, FtRetryBundle,
    FtToken, PopHeadReq, TctHintBundle, TermKind, FTQ_ENTRY_EMPTY, FT_TOKEN_EMPTY,
    TCT_HINT_BUNDLE_EMPTY,
};
use ratchet::{cl_component, cl_impl, probe, ClTrace, Pending, PendingBatch, ProbeState};

/// One pair entry: up to two FT records, count (1 or 2), popped/cancelled masks,
/// and per-lane early-mode sidecars (token, provisional, TCT hint).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct FTQPairEntry {
    pub fts: [FTQEntry; 2],
    pub tokens: [FtToken; 2],
    pub provisional: [bool; 2],
    pub hints: [TctHintBundle; 2],
    pub count: usize,
    pub popped_mask: u8,
    pub cancelled_mask: u8,
}

pub const FTQ_PAIR_ENTRY_EMPTY: FTQPairEntry = FTQPairEntry {
    fts: [FTQ_ENTRY_EMPTY; 2],
    tokens: [FT_TOKEN_EMPTY; 2],
    provisional: [false; 2],
    hints: [TCT_HINT_BUNDLE_EMPTY; 2],
    count: 0,
    popped_mask: 0,
    cancelled_mask: 0,
};

/// Dual push bundle: one atomic pair entry (`count` is 1 or 2, independent of `LANES`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct FTQPairInsertReq {
    pub tid: usize,
    pub fts: [FTQInsertReq; 2],
    pub count: usize,
}

/// Early-mode provisional pair insert request (FTQ §3.1a).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct FTQEarlyInsertReq {
    pub tid: usize,
    pub fts: [FTQInsertReq; 2],
    pub hints: [TctHintBundle; 2],
    pub count: usize,
}

/// Synchronous token grant returned by `early_insert_pair` (FTQ §3.1a).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct FTQEarlyGrantResp {
    pub granted_count: usize,
    pub tokens: [FtToken; 2],
}

/// Cursor presentation: oldest unconsumed FTs, oldest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct FTQPresentation {
    pub fts: [Option<FTQHeadEntry>; 2],
    pub count: usize,
}

pub const FTQ_PRESENTATION_EMPTY: FTQPresentation = FTQPresentation {
    fts: [None; 2],
    count: 0,
};

/// Extended presentation carrying FT tokens, provisional flags, and TCT hints.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct FTQTokenPresentation {
    pub fts: [Option<FTQHeadEntry>; 2],
    pub tokens: [FtToken; 2],
    pub provisional: [bool; 2],
    pub hints: [TctHintBundle; 2],
    pub count: usize,
}

pub const FTQ_TOKEN_PRESENTATION_EMPTY: FTQTokenPresentation = FTQTokenPresentation {
    fts: [None; 2],
    tokens: [FT_TOKEN_EMPTY; 2],
    provisional: [false; 2],
    hints: [TCT_HINT_BUNDLE_EMPTY; 2],
    count: 0,
};

/// Confirmed head presentation (up to `LANES` consecutive confirmed head FTs,
/// including same-edge confirmation bypass).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct FTQConfirmedHeadView {
    pub fts: [Option<FTQHeadEntry>; 2],
    pub tokens: [FtToken; 2],
    pub count: usize,
}

pub const FTQ_CONFIRMED_HEAD_EMPTY: FTQConfirmedHeadView = FTQConfirmedHeadView {
    fts: [None; 2],
    tokens: [FT_TOKEN_EMPTY; 2],
    count: 0,
};

/// Pop by count: `count` oldest FTs (1 or 2), end-PC report per fill.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PopHeadCountReq {
    pub tid: usize,
    pub count: usize,
    pub ft_end_pcs: [u64; 2],
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{
        FTQConfirmedHeadView, FTQPairEntry, FTQPresentation, FTQTokenPresentation,
        FTQ_CONFIRMED_HEAD_EMPTY, FTQ_TOKEN_PRESENTATION_EMPTY,
    };
    use crate::cl::types::{FTQEntry, FTQHeadEntry, FtConfirmBundle};

    pub fn lane_live(e: &FTQPairEntry, h: usize) -> bool {
        let bit = 1u8.wrapping_shl(h as u32);
        h < e.count && ((e.popped_mask | e.cancelled_mask) & bit) == 0
    }

    pub fn ft_count<const ENTRIES: usize>(
        entries: &[FTQPairEntry; ENTRIES],
        nxt_ptr: &[Option<usize>; ENTRIES],
        head: Option<usize>,
    ) -> usize {
        let mut total = 0usize;
        let mut idx = head;
        let mut step = 0;
        while step < ENTRIES {
            let Some(i) = idx else { break };
            let e = entries[i];
            let mut h = 0usize;
            while h < e.count {
                if lane_live(&e, h) {
                    total = total.wrapping_add(1);
                }
                h = h.wrapping_add(1);
            }
            idx = nxt_ptr[i];
            step = step.wrapping_add(1);
        }
        total
    }

    pub fn presentation_with_tokens<const ENTRIES: usize>(
        entries: &[FTQPairEntry; ENTRIES],
        nxt_ptr: &[Option<usize>; ENTRIES],
        seat: Option<(usize, usize)>,
        lanes: usize,
    ) -> FTQTokenPresentation {
        let mut out = FTQ_TOKEN_PRESENTATION_EMPTY;
        let Some((mut idx, mut off)) = seat else {
            return out;
        };
        let mut step = 0;
        while out.count < lanes && step <= ENTRIES {
            let e = entries[idx];
            while off < e.count && out.count < lanes {
                if lane_live(&e, off) {
                    let c = out.count;
                    out.fts[c] = Some(entry_to_head(e.fts[off]));
                    out.tokens[c] = e.tokens[off];
                    out.provisional[c] = e.provisional[off];
                    out.hints[c] = e.hints[off];
                    out.count = c.wrapping_add(1);
                }
                off = off.wrapping_add(1);
            }
            if out.count >= lanes {
                break;
            }
            match nxt_ptr[idx] {
                Some(n) => {
                    idx = n;
                    off = 0;
                }
                None => break,
            }
            step = step.wrapping_add(1);
        }
        out
    }

    pub fn presentation<const ENTRIES: usize>(
        entries: &[FTQPairEntry; ENTRIES],
        nxt_ptr: &[Option<usize>; ENTRIES],
        seat: Option<(usize, usize)>,
        lanes: usize,
    ) -> FTQPresentation {
        let tp = presentation_with_tokens(entries, nxt_ptr, seat, lanes);
        FTQPresentation {
            fts: tp.fts,
            count: tp.count,
        }
    }

    pub fn confirmed_head_view<const ENTRIES: usize>(
        entries: &[FTQPairEntry; ENTRIES],
        nxt_ptr: &[Option<usize>; ENTRIES],
        head: Option<usize>,
        lanes: usize,
        confirms: &[FtConfirmBundle; 2],
        confirm_len: usize,
    ) -> FTQConfirmedHeadView {
        let mut out = FTQ_CONFIRMED_HEAD_EMPTY;
        let mut idx = head;
        let mut step = 0usize;
        while out.count < lanes && step <= ENTRIES {
            let Some(i) = idx else { break };
            let e = entries[i];
            let mut h = 0usize;
            while h < e.count && out.count < lanes {
                if lane_live(&e, h) {
                    if !e.provisional[h] {
                        let c = out.count;
                        out.fts[c] = Some(entry_to_head(e.fts[h]));
                        out.tokens[c] = e.tokens[h];
                        out.count = c.wrapping_add(1);
                    } else {
                        // Same-edge confirmation bypass (FTQ §3.3a).
                        let mut matched: Option<FtConfirmBundle> = None;
                        let mut ci = 0usize;
                        while ci < confirm_len {
                            let cb = confirms[ci];
                            if cb.valid && cb.token == e.tokens[h] {
                                matched = Some(cb);
                                break;
                            }
                            ci = ci.wrapping_add(1);
                        }
                        if let Some(cb) = matched {
                            let mut he = entry_to_head(e.fts[h]);
                            he.ft_bb_idx = Some(cb.bb_idx as usize);
                            he.end_pc = cb.end_pc;
                            he.pred_target = cb.pred_target;
                            he.pred_target_valid = cb.pred_target_valid;
                            he.is_branch = cb.is_branch;
                            he.term_kind = cb.term_kind;
                            he.term_slot = cb.term_slot;
                            he.slots_valid = cb.slots_valid;
                            let c = out.count;
                            out.fts[c] = Some(he);
                            out.tokens[c] = e.tokens[h];
                            out.count = c.wrapping_add(1);
                        } else {
                            // Unconfirmed provisional FT blocks younger confirmed-head presentation.
                            return out;
                        }
                    }
                }
                h = h.wrapping_add(1);
            }
            idx = nxt_ptr[i];
            step = step.wrapping_add(1);
        }
        out
    }

    pub fn entry_to_head(e: FTQEntry) -> FTQHeadEntry {
        FTQHeadEntry {
            ft_bb_idx: e.bb_idx,
            start_pc: e.start_pc,
            end_pc: e.end_pc,
            pred_target: e.pred_target,
            pred_target_valid: e.pred_target_valid,
            is_branch: e.is_branch,
            term_kind: e.term_kind,
            term_slot: e.term_slot,
            window_base: e.window_base,
            slots_valid: e.slots_valid,
        }
    }

    pub fn next_slot_gen(cur: u8) -> u8 {
        let g = cur.wrapping_add(1);
        if g == 0 { 1 } else { g }
    }
}

#[cl_component]
pub struct FTQ<
    const ENTRIES: usize = FTQ_ENTRIES,
    const NUM_THREADS: usize = MAX_THREADS,
    const LANES: usize = MAX_FETCH_REQ_PER_CYCLE,
> {
    // Embedded per-thread linked-list SRAM of pair entries + request cursor.
    #[state(default = [FTQ_PAIR_ENTRY_EMPTY; ENTRIES])]
    pub entries: [FTQPairEntry; ENTRIES],
    #[state(default = [None; ENTRIES])]
    nxt_ptr: [Option<usize>; ENTRIES],
    #[state(default = [1; ENTRIES])]
    pub slot_gen: [u8; ENTRIES],
    #[state(default = [None; NUM_THREADS])]
    head: [Option<usize>; NUM_THREADS],
    #[state(default = [None; NUM_THREADS])]
    tail: [Option<usize>; NUM_THREADS],
    /// Pair-entry count per thread (capacity accounting).
    #[state(default = [0; NUM_THREADS])]
    pub count: [usize; NUM_THREADS],
    #[state(default = None)]
    free_head: Option<usize>,
    #[state(default = ENTRIES)]
    pub free_count: usize,
    #[state(default = [None; NUM_THREADS])]
    cursor_idx: [Option<usize>; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    cursor_off: [usize; NUM_THREADS],
    #[state(default = [false; NUM_THREADS])]
    cursor_parked: [bool; NUM_THREADS],
    #[state(default = [false; NUM_THREADS])]
    cursor_seated: [bool; NUM_THREADS],
    #[state(default = true)]
    boot: bool,

    // 2-state per-thread status: true = VALID (1), false = INVALID (0).
    #[state(default = [true; NUM_THREADS])]
    pub status_valid: [bool; NUM_THREADS],

    // F-72.1 squash-flush record: distinct bb_idx bitmask + monotonic seq.
    #[state(default = [0; NUM_THREADS])]
    pub sq_flush_bits: [u128; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub sq_flush_seq: [u64; NUM_THREADS],

    // Phase 1H: tokens removed by the most recent provisional cut (Fetch notification).
    #[state(default = [FT_TOKEN_EMPTY; 16])]
    pub last_removed_tokens: [FtToken; 16],
    #[state(default = 0)]
    pub last_removed_count: usize,

    // ADR-0052 D15 / D16 / F-03 + Phase 1H accounting counters.
    #[probe(state, layer = "perf", default = 0)]
    pub perf_inserts: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_pops: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_pops_suppressed: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_pops_dropped: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_cleared: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_inserts_refused: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_inserts_dropped_control: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_pop_name_mismatch: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_term_no_target: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_confirmations: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_confirmations_ignored: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_provisional_cuts: ProbeState<u64>,

    // Pending buffers.
    #[pending(vis = bypass)]
    pending_insert: Pending<FTQPairInsertReq>,
    #[pending(vis = bypass)]
    pending_pair_insert: Pending<FTQPairInsertReq>,
    #[pending(vis = bypass)]
    pending_early_insert: Pending<(FTQEarlyInsertReq, [FtToken; 2])>,
    #[pending(vis = bypass)]
    pending_confirm: PendingBatch<FtConfirmBundle, 2>,
    #[pending(vis = bypass)]
    pending_override: Pending<FtOverrideBundle>,
    #[pending(vis = bypass)]
    pending_retry: Pending<FtRetryBundle>,
    #[pending]
    pending_pop: Pending<PopHeadCountReq>,
    #[pending]
    pending_squash: PendingBatch<usize, 4>,
    #[pending]
    pending_reset_state: PendingBatch<usize, 4>,
    #[pending]
    pending_invalidate: PendingBatch<usize, 4>,
    #[pending]
    pending_peek_advance: PendingBatch<(usize, usize), 4>,
    #[pending]
    pending_peek_reset: PendingBatch<usize, 4>,
}

impl<const ENTRIES: usize, const NUM_THREADS: usize, const LANES: usize>
    FTQ<ENTRIES, NUM_THREADS, LANES>
{
    pub fn construct() -> Self {
        assert!(
            ENTRIES.is_power_of_two(),
            "FTQ entries ({ENTRIES}) must be a power of 2"
        );
        assert!(NUM_THREADS >= 1, "FTQ num_threads must be >= 1");
        assert!(
            LANES == 1 || LANES == 2,
            "FTQ maxFetchReqPerCycle ({LANES}) must be 1 or 2"
        );
        let mut s = Self::cl_new();
        let mut i = 0;
        while i + 1 < ENTRIES {
            s.nxt_ptr[i] = Some(i + 1);
            i += 1;
        }
        s.free_head = Some(0);
        s.boot = false;
        s
    }
}

#[cl_impl]
impl<const ENTRIES: usize, const NUM_THREADS: usize, const LANES: usize>
    FTQ<ENTRIES, NUM_THREADS, LANES>
{
    // ---- Combinational read queries ----

    /// C-01 pending-inclusive fullness (excludes pending pops).
    #[callee]
    pub fn is_full(&self, tid: usize) -> bool {
        let mut n = self.count[tid];
        if self.pending_insert.valid() && self.pending_insert.peek().tid == tid {
            n += 1;
        }
        if self.pending_pair_insert.valid() && self.pending_pair_insert.peek().tid == tid {
            n += 1;
        }
        if self.pending_early_insert.valid() && self.pending_early_insert.peek().0.tid == tid {
            n += 1;
        }
        n >= ENTRIES
    }

    #[callee]
    pub fn window_space(&self, tid: usize) -> bool {
        self.free_count > 0 && self.count[tid] < ENTRIES
    }

    #[callee]
    pub fn window_capacity(&self, tid: usize) -> usize {
        let entries = ENTRIES;
        let thread_space = entries.wrapping_sub(self.count[tid]);
        if self.free_count < thread_space {
            self.free_count
        } else {
            thread_space
        }
    }

    #[callee]
    pub fn num_free_entries(&self, tid: usize) -> usize {
        let mut n = self.count[tid];
        if self.pending_insert.valid() && self.pending_insert.peek().tid == tid {
            n += 1;
        }
        if self.pending_pair_insert.valid() && self.pending_pair_insert.peek().tid == tid {
            n += 1;
        }
        if self.pending_early_insert.valid() && self.pending_early_insert.peek().0.tid == tid {
            n += 1;
        }
        if n >= ENTRIES {
            0
        } else {
            ENTRIES - n
        }
    }

    #[callee]
    pub fn is_ready(&self, tid: usize) -> bool {
        self.status_valid[tid]
    }

    #[callee]
    pub fn is_head_ready(&self, tid: usize) -> bool {
        self.status_valid[tid] && self.count[tid] > 0
    }

    #[callee]
    pub fn size(&self, tid: usize) -> usize {
        self.count[tid]
    }

    #[callee]
    pub fn ft_size(&self, tid: usize) -> usize {
        pure::ft_count(&self.entries, &self.nxt_ptr, self.head[tid])
    }

    #[callee]
    pub fn is_empty(&self, tid: usize) -> bool {
        self.count[tid] == 0
    }

    #[callee]
    pub fn get_sq_flush(&self, tid: usize) -> (u128, u64) {
        (self.sq_flush_bits[tid], self.sq_flush_seq[tid])
    }

    /// FTQ §4.6: tests only live confirmed FTs in list order.
    #[callee]
    pub fn bb_idx_covering_pc(&self, tid: usize, pc: u64) -> Option<usize> {
        let mut idx = self.head[tid];
        let mut step = 0;
        while step < ENTRIES {
            let Some(i) = idx else { break };
            let e = self.entries[i];
            let mut h = 0;
            while h < e.count {
                if pure::lane_live(&e, h) && !e.provisional[h] {
                    let ft = e.fts[h];
                    if ft.valid && pc >= ft.start_pc && pc < ft.end_pc {
                        return ft.bb_idx;
                    }
                }
                h += 1;
            }
            idx = self.nxt_ptr[i];
            step += 1;
        }
        None
    }

    /// Oldest unpopped live FT of the head entry (0-cycle from committed SRAM).
    #[callee]
    pub fn peek_head(&self, tid: usize) -> Option<FTQHeadEntry> {
        let idx = self.head[tid]?;
        let e = self.entries[idx];
        let mut h = 0;
        while h < e.count {
            if pure::lane_live(&e, h) {
                return Some(pure::entry_to_head(e.fts[h]));
            }
            h += 1;
        }
        None
    }

    /// Confirmed head presentation (FTQ §3.3a): up to `LANES` consecutive confirmed
    /// head FTs (even across slots), bypassing same-cycle `confirm_ft` bundles.
    #[callee]
    pub fn peek_confirmed_head(&self, tid: usize) -> FTQConfirmedHeadView {
        let mut confirms = [crate::cl::types::FT_CONFIRM_BUNDLE_EMPTY; 2];
        let mut clen = 0usize;
        for cb in self.pending_confirm.as_slice() {
            if clen < 2 {
                confirms[clen] = *cb;
                clen = clen.wrapping_add(1);
            }
        }
        pure::confirmed_head_view(
            &self.entries,
            &self.nxt_ptr,
            self.head[tid],
            LANES,
            &confirms,
            clen,
        )
    }

    /// Cursor presentation with tokens, provisional flags, and TCT hints.
    /// Committed-only confirmed head view (no same-cycle `confirm_ft` bypass; avoids
    /// `BACV2 <-> FetchCL` §5 combinational cycles when Fetch calls `bac_resteer`).
    #[callee]
    pub fn peek_confirmed_head_committed(&self, tid: usize) -> FTQConfirmedHeadView {
        let confirms = [crate::cl::types::FT_CONFIRM_BUNDLE_EMPTY; 2];
        pure::confirmed_head_view(
            &self.entries,
            &self.nxt_ptr,
            self.head[tid],
            LANES,
            &confirms,
            0,
        )
    }

    /// Tokens removed by `override_ft` or `retry_ft` on the previous commit edge.
    #[callee]
    pub fn get_removed_tokens(&self) -> ([FtToken; 16], usize) {
        (self.last_removed_tokens, self.last_removed_count)
    }

    #[callee]
    pub fn ftq_peek_pair_tokens(&self, tid: usize) -> FTQTokenPresentation {
        let seat = if self.cursor_parked[tid] {
            None
        } else if self.cursor_seated[tid] {
            match self.cursor_idx[tid] {
                Some(i) => Some((i, self.cursor_off[tid])),
                None => None,
            }
        } else {
            self.head[tid].map(|i| (i, 0))
        };
        pure::presentation_with_tokens(&self.entries, &self.nxt_ptr, seat, LANES)
    }

    #[callee]
    pub fn ftq_peek_pair(&self, tid: usize) -> FTQPresentation {
        let seat = if self.cursor_parked[tid] {
            None
        } else if self.cursor_seated[tid] {
            match self.cursor_idx[tid] {
                Some(i) => Some((i, self.cursor_off[tid])),
                None => None,
            }
        } else {
            self.head[tid].map(|i| (i, 0))
        };
        pure::presentation(&self.entries, &self.nxt_ptr, seat, LANES)
    }

    #[callee]
    pub fn ftq_peek_peek(&self, tid: usize) -> Option<FTQHeadEntry> {
        let seat = if self.cursor_parked[tid] {
            None
        } else if self.cursor_seated[tid] {
            match self.cursor_idx[tid] {
                Some(i) => Some((i, self.cursor_off[tid])),
                None => None,
            }
        } else {
            self.head[tid].map(|i| (i, 0))
        };
        pure::presentation(&self.entries, &self.nxt_ptr, seat, LANES).fts[0]
    }

    #[callee]
    pub fn ftq_peek_valid(&self, tid: usize) -> bool {
        let seat = if self.cursor_parked[tid] {
            None
        } else if self.cursor_seated[tid] {
            match self.cursor_idx[tid] {
                Some(i) => Some((i, self.cursor_off[tid])),
                None => None,
            }
        } else {
            self.head[tid].map(|i| (i, 0))
        };
        pure::presentation(&self.entries, &self.nxt_ptr, seat, LANES).count > 0
    }

    #[callee]
    pub fn ftq_peek_count(&self, tid: usize) -> usize {
        let seat = if self.cursor_parked[tid] {
            None
        } else if self.cursor_seated[tid] {
            match self.cursor_idx[tid] {
                Some(i) => Some((i, self.cursor_off[tid])),
                None => None,
            }
        } else {
            self.head[tid].map(|i| (i, 0))
        };
        pure::presentation(&self.entries, &self.nxt_ptr, seat, LANES).count
    }

    // ---- Write / control callees ----

    /// Insert one FT as a count-1 pair entry (confirmed, parity path).
    #[callee(rdy = self.free_count > 0, vis = bypass)]
    pub fn bac_to_ftq(&mut self, req: FTQInsertReq) {
        self.pending_insert.set(FTQPairInsertReq {
            tid: req.tid,
            fts: [req, req],
            count: 1,
        });
    }

    /// Atomic pair push (1 or 2 FTs independent of `LANES` fetch width).
    #[callee(rdy = self.free_count > 0, vis = bypass)]
    pub fn bac_to_ftq_pair(&mut self, req: FTQPairInsertReq) {
        assert!(
            req.count >= 1 && req.count <= 2,
            "FTQ pair insert count ({}) must be 1 or 2",
            req.count
        );
        self.pending_pair_insert.set(req);
    }

    /// Phase 1H (FTQ §3.1a): Early provisional pair insert. Grants one free slot
    /// and returns bounded `FtToken`s (slot, original offset 0/1, next generation).
    #[callee(rdy = self.free_count > 0, vis = bypass)]
    pub fn early_insert_pair(&mut self, req: FTQEarlyInsertReq) -> FTQEarlyGrantResp {
        assert!(
            req.count >= 1 && req.count <= 2,
            "FTQ early insert count ({}) must be 1 or 2",
            req.count
        );
        let Some(slot_idx) = self.free_head else {
            return FTQEarlyGrantResp {
                granted_count: 0,
                tokens: [FT_TOKEN_EMPTY; 2],
            };
        };
        let gen = pure::next_slot_gen(self.slot_gen[slot_idx]);
        let mut tokens = [FT_TOKEN_EMPTY; 2];
        let mut h = 0usize;
        while h < req.count {
            tokens[h] = FtToken {
                valid: true,
                tid: req.tid as u8,
                slot: slot_idx as u8,
                offset: h as u8,
                gen,
            };
            h = h.wrapping_add(1);
        }
        self.pending_early_insert.set((req, tokens));
        FTQEarlyGrantResp {
            granted_count: req.count,
            tokens,
        }
    }

    /// Phase 1H (FTQ §3.3a): Confirm up to 2 oldest provisional FTs per cycle.
    /// Consumes no insert credit — a full FTQ can always confirm!
    #[callee(vis = bypass)]
    pub fn confirm_ft(&mut self, bundle: FtConfirmBundle) {
        self.pending_confirm.push(bundle);
    }

    /// Phase 1H (FTQ §4.5a): Override a live provisional FT and cut its younger suffix.
    #[callee(vis = bypass)]
    pub fn override_ft(&mut self, ov: FtOverrideBundle) {
        self.pending_override.set(ov);
    }

    /// Phase 1H (FTQ §4.5a): Retry a live provisional FT (cuts named FT and younger suffix).
    #[callee(vis = bypass)]
    pub fn retry_ft(&mut self, rt: FtRetryBundle) {
        self.pending_retry.set(rt);
    }

    #[callee]
    pub fn pop_head(&mut self, req: PopHeadReq) {
        assert!(
            self.head[req.tid].is_some(),
            "FTQ.pop_head: thread {} has no head (D13 unconditional pop)",
            req.tid
        );
        self.pending_pop.set(PopHeadCountReq {
            tid: req.tid,
            count: 1,
            ft_end_pcs: [req.ft_end_pc, 0],
        });
    }

    #[callee]
    pub fn pop_head_count(&mut self, req: PopHeadCountReq) {
        assert!(
            req.count >= 1 && req.count <= LANES,
            "FTQ pop count ({}) must be in 1..={LANES}",
            req.count
        );
        assert!(
            self.head[req.tid].is_some(),
            "FTQ.pop_head: thread {} has no head (D13 unconditional pop)",
            req.tid
        );
        self.pending_pop.set(req);
    }

    #[callee]
    pub fn squash(&mut self, tid: usize) {
        self.pending_squash.push(tid);
    }

    #[callee]
    pub fn reset_state(&mut self, tid: usize) {
        self.pending_reset_state.push(tid);
    }

    #[callee]
    pub fn invalidate(&mut self, tid: usize) {
        self.pending_invalidate.push(tid);
    }

    #[callee]
    pub fn ftq_peek_advance(&mut self, tid: usize) {
        self.pending_peek_advance.push((tid, 1));
    }

    #[callee]
    pub fn ftq_peek_advance_count(&mut self, req: (usize, usize)) {
        self.pending_peek_advance.push(req);
    }

    #[callee]
    pub fn ftq_peek_reset(&mut self, tid: usize) {
        self.pending_peek_reset.push(tid);
    }

    // ---- COMMIT: reset/squash > provisional cut > confirm > pop > insert > invalidate > cursor ----

    #[commit]
    pub fn commit(&mut self) {
        if self.boot {
            let mut i = 0;
            while i < ENTRIES {
                self.nxt_ptr[i] = if i + 1 < ENTRIES { Some(i + 1) } else { None };
                self.entries[i] = FTQ_PAIR_ENTRY_EMPTY;
                self.slot_gen[i] = 1;
                i += 1;
            }
            let mut t = 0;
            while t < NUM_THREADS {
                self.head[t] = None;
                self.tail[t] = None;
                self.count[t] = 0;
                self.cursor_idx[t] = None;
                self.cursor_off[t] = 0;
                self.cursor_parked[t] = false;
                self.cursor_seated[t] = false;
                self.status_valid[t] = true;
                self.sq_flush_bits[t] = 0;
                self.sq_flush_seq[t] = 0;
                t += 1;
            }
            self.free_head = Some(0);
            self.free_count = ENTRIES;
            self.last_removed_tokens = [FT_TOKEN_EMPTY; 16];
            self.last_removed_count = 0;
            self.boot = false;
        }

        self.last_removed_tokens = [FT_TOKEN_EMPTY; 16];
        self.last_removed_count = 0;

        // 1. Control signals: squash & reset_state.
        let mut squash_seen = [false; NUM_THREADS];
        let mut reset_seen = [false; NUM_THREADS];
        for tid in self.pending_squash.drain() {
            if tid < NUM_THREADS {
                squash_seen[tid] = true;
            }
        }
        for tid in self.pending_reset_state.drain() {
            if tid < NUM_THREADS {
                reset_seen[tid] = true;
            }
        }

        let mut tid = 0;
        while tid < NUM_THREADS {
            if squash_seen[tid] || reset_seen[tid] {
                if squash_seen[tid] {
                    // F-72.1: capture distinct bb_idx bitmask of confirmed discarded FTs.
                    let mut flush_bits = 0u128;
                    let mut curr = self.head[tid];
                    let mut step = 0;
                    while step < ENTRIES {
                        let Some(i) = curr else { break };
                        let e = self.entries[i];
                        let mut h = 0;
                        while h < e.count {
                            if pure::lane_live(&e, h) && !e.provisional[h] {
                                if let Some(bb) = e.fts[h].bb_idx {
                                    if bb < 128 {
                                        flush_bits |= 1u128.wrapping_shl(bb as u32);
                                    }
                                }
                            }
                            h += 1;
                        }
                        curr = self.nxt_ptr[i];
                        step += 1;
                    }
                    self.sq_flush_bits[tid] = flush_bits;
                    self.sq_flush_seq[tid] += 1;
                }
                probe!(self.perf_cleared += pure::ft_count(&self.entries, &self.nxt_ptr, self.head[tid]) as u64);
                let mut curr = self.head[tid];
                let mut step = 0;
                while step < ENTRIES {
                    let Some(i) = curr else { break };
                    curr = self.nxt_ptr[i];
                    self.nxt_ptr[i] = self.free_head;
                    self.free_head = Some(i);
                    self.free_count += 1;
                    self.entries[i] = FTQ_PAIR_ENTRY_EMPTY;
                    step += 1;
                }
                self.head[tid] = None;
                self.tail[tid] = None;
                self.count[tid] = 0;
                self.cursor_idx[tid] = None;
                self.cursor_off[tid] = 0;
                self.cursor_parked[tid] = false;
                self.cursor_seated[tid] = false;
                self.status_valid[tid] = true;
            }
            tid += 1;
        }

        // 1b. Provisional suffix removal: override or retry (FTQ §4.5a).
        let mut cut_seen = [false; NUM_THREADS];
        let ov_opt = self.pending_override.try_consume();
        let rt_opt = self.pending_retry.try_consume();
        // If both arrive, retry takes precedence only if valid (in practice BAC selects oldest).
        let cut_req: Option<(FtToken, bool, Option<FtOverrideBundle>)> = match (ov_opt, rt_opt) {
            (Some(ov), None) if ov.valid => Some((ov.token, false, Some(ov))),
            (None, Some(rt)) if rt.valid => Some((rt.token, true, None)),
            (Some(ov), Some(rt)) => {
                if rt.valid {
                    Some((rt.token, true, None))
                } else if ov.valid {
                    Some((ov.token, false, Some(ov)))
                } else {
                    None
                }
            }
            _ => None,
        };

        if let Some((target_tok, inclusive, ov_bundle)) = cut_req {
            let t = (target_tok.tid as usize) % NUM_THREADS;
            if !squash_seen[t] && !reset_seen[t] && target_tok.valid {
                // Locate target_tok in thread t's list; must be live and provisional.
                let mut prev: Option<usize> = None;
                let mut curr = self.head[t];
                let mut found: Option<(Option<usize>, usize, usize)> = None;
                let mut step = 0usize;
                while step < ENTRIES {
                    let Some(idx) = curr else { break };
                    let e = self.entries[idx];
                    let mut h = 0usize;
                    while h < e.count {
                        if pure::lane_live(&e, h)
                            && e.provisional[h]
                            && e.tokens[h] == target_tok
                        {
                            found = Some((prev, idx, h));
                            break;
                        }
                        h = h.wrapping_add(1);
                    }
                    if found.is_some() {
                        break;
                    }
                    prev = Some(idx);
                    curr = self.nxt_ptr[idx];
                    step = step.wrapping_add(1);
                }

                if let Some((prev_slot, slot_idx, lane_h)) = found {
                    cut_seen[t] = true;
                    probe!(self.perf_provisional_cuts += 1);

                    // Apply override replacement facts if !inclusive.
                    if let Some(ov) = ov_bundle {
                        self.entries[slot_idx].fts[lane_h].end_pc = ov.end_pc;
                        self.entries[slot_idx].fts[lane_h].pred_target = ov.pred_target;
                        self.entries[slot_idx].fts[lane_h].pred_target_valid = ov.pred_target_valid;
                        self.entries[slot_idx].fts[lane_h].term_kind = ov.term_kind;
                        self.entries[slot_idx].fts[lane_h].term_slot = ov.term_slot;
                        self.entries[slot_idx].fts[lane_h].slots_valid = ov.slots_valid;
                        // BACv2 §6.2b: override clears hint validity & trace preference
                        // while preserving original token and TCT index.
                        self.entries[slot_idx].hints[lane_h].valid = false;
                        self.entries[slot_idx].hints[lane_h].prefer_trace = false;
                    }

                    // Cancel lanes in `slot_idx` starting at `start_h`.
                    let start_h = if inclusive { lane_h } else { lane_h.wrapping_add(1) };
                    let e_cnt = self.entries[slot_idx].count;
                    let mut ch = start_h;
                    while ch < e_cnt {
                        if pure::lane_live(&self.entries[slot_idx], ch) {
                            if self.last_removed_count < 16 {
                                self.last_removed_tokens[self.last_removed_count] =
                                    self.entries[slot_idx].tokens[ch];
                                self.last_removed_count = self.last_removed_count.wrapping_add(1);
                            }
                            self.entries[slot_idx].cancelled_mask |= 1u8.wrapping_shl(ch as u32);
                            self.entries[slot_idx].hints[ch] = TCT_HINT_BUNDLE_EMPTY;
                            self.entries[slot_idx].provisional[ch] = false;
                        }
                        ch = ch.wrapping_add(1);
                    }

                    // Free all strictly younger slots after `slot_idx`.
                    let mut y = self.nxt_ptr[slot_idx];
                    self.nxt_ptr[slot_idx] = None;
                    let mut ystep = 0usize;
                    while ystep < ENTRIES {
                        let Some(yi) = y else { break };
                        let ye = self.entries[yi];
                        let mut yh = 0usize;
                        while yh < ye.count {
                            if pure::lane_live(&ye, yh) && self.last_removed_count < 16 {
                                self.last_removed_tokens[self.last_removed_count] = ye.tokens[yh];
                                self.last_removed_count = self.last_removed_count.wrapping_add(1);
                            }
                            yh = yh.wrapping_add(1);
                        }
                        y = self.nxt_ptr[yi];
                        self.nxt_ptr[yi] = self.free_head;
                        self.free_head = Some(yi);
                        self.free_count += 1;
                        self.entries[yi] = FTQ_PAIR_ENTRY_EMPTY;
                        self.count[t] -= 1;
                        ystep = ystep.wrapping_add(1);
                    }

                    // Check if `slot_idx` itself is now completely empty.
                    let full_mask = ((1u16.wrapping_shl(e_cnt as u32)).wrapping_sub(1)) as u8;
                    let dead_mask =
                        self.entries[slot_idx].popped_mask | self.entries[slot_idx].cancelled_mask;
                    if (dead_mask & full_mask) == full_mask {
                        match prev_slot {
                            Some(p) => {
                                self.nxt_ptr[p] = None;
                                self.tail[t] = Some(p);
                            }
                            None => {
                                self.head[t] = None;
                                self.tail[t] = None;
                            }
                        }
                        self.nxt_ptr[slot_idx] = self.free_head;
                        self.free_head = Some(slot_idx);
                        self.free_count += 1;
                        self.entries[slot_idx] = FTQ_PAIR_ENTRY_EMPTY;
                        self.count[t] -= 1;
                    } else {
                        self.tail[t] = Some(slot_idx);
                    }

                    // Repair cursor if it pointed to a cut/freed slot.
                    if self.head[t].is_none() {
                        self.cursor_idx[t] = None;
                        self.cursor_off[t] = 0;
                        self.cursor_seated[t] = false;
                        self.cursor_parked[t] = false;
                    } else if self.cursor_seated[t] {
                        let mut still_present = false;
                        let mut ci = self.head[t];
                        let mut cs = 0usize;
                        while cs < ENTRIES {
                            let Some(i) = ci else { break };
                            if Some(i) == self.cursor_idx[t]
                                && pure::lane_live(&self.entries[i], self.cursor_off[t])
                            {
                                still_present = true;
                                break;
                            }
                            ci = self.nxt_ptr[i];
                            cs = cs.wrapping_add(1);
                        }
                        if !still_present {
                            self.cursor_idx[t] = None;
                            self.cursor_off[t] = 0;
                            self.cursor_seated[t] = false;
                            self.cursor_parked[t] = true;
                        }
                    }
                }
            }
        }

        // 1c. Apply up to 2 confirmations for consecutive oldest provisional FTs (FTQ §3.3a).
        //     Works even when FTQ is full and concurrently with appends!
        for cb in self.pending_confirm.drain() {
            if !cb.valid || !cb.token.valid {
                continue;
            }
            let t = (cb.token.tid as usize) % NUM_THREADS;
            if squash_seen[t] || reset_seen[t] {
                probe!(self.perf_confirmations_ignored += 1);
                continue;
            }
            // Find the oldest live provisional FT of thread t.
            let mut oldest_prov: Option<(usize, usize)> = None;
            let mut ci = self.head[t];
            let mut cs = 0usize;
            while cs < ENTRIES {
                let Some(i) = ci else { break };
                let e = self.entries[i];
                let mut h = 0usize;
                while h < e.count {
                    if pure::lane_live(&e, h) && e.provisional[h] {
                        oldest_prov = Some((i, h));
                        break;
                    }
                    h = h.wrapping_add(1);
                }
                if oldest_prov.is_some() {
                    break;
                }
                ci = self.nxt_ptr[i];
                cs = cs.wrapping_add(1);
            }
            if let Some((slot_i, lane_h)) = oldest_prov {
                if self.entries[slot_i].tokens[lane_h] == cb.token {
                    self.entries[slot_i].fts[lane_h].bb_idx = Some(cb.bb_idx as usize);
                    self.entries[slot_i].fts[lane_h].end_pc = cb.end_pc;
                    self.entries[slot_i].fts[lane_h].pred_target = cb.pred_target;
                    self.entries[slot_i].fts[lane_h].pred_target_valid = cb.pred_target_valid;
                    self.entries[slot_i].fts[lane_h].is_branch = cb.is_branch;
                    self.entries[slot_i].fts[lane_h].term_kind = cb.term_kind;
                    self.entries[slot_i].fts[lane_h].term_slot = cb.term_slot;
                    self.entries[slot_i].fts[lane_h].slots_valid = cb.slots_valid;
                    self.entries[slot_i].provisional[lane_h] = false;
                    probe!(self.perf_confirmations += 1);
                } else {
                    probe!(self.perf_confirmations_ignored += 1);
                }
            } else {
                probe!(self.perf_confirmations_ignored += 1);
            }
        }

        // 2. Process pop by count (suppressed if squashed/reset this cycle).
        let mut pop_reseat = [false; NUM_THREADS];
        if let Some(pop) = self.pending_pop.try_consume() {
            let t = pop.tid;
            if squash_seen[t] || reset_seen[t] {
                probe!(self.perf_pops_suppressed += 1);
            } else if self.head[t].is_some() {
                let mut left = pop.count;
                let mut report = 0usize;
                let mut step = 0;
                while left > 0 && step <= ENTRIES {
                    let Some(idx) = self.head[t] else { break };
                    let e = self.entries[idx];
                    let mut h = 0;
                    while h < e.count && left > 0 {
                        if pure::lane_live(&e, h) {
                            if pop.ft_end_pcs[report] != 0
                                && e.fts[h].end_pc != pop.ft_end_pcs[report]
                            {
                                probe!(self.perf_pop_name_mismatch += 1);
                            }
                            self.entries[idx].popped_mask |= 1u8.wrapping_shl(h as u32);
                            left -= 1;
                            report += 1;
                            probe!(self.perf_pops += 1);
                        }
                        h += 1;
                    }
                    let e = self.entries[idx];
                    let full_mask = (1u16.wrapping_shl(e.count as u32).wrapping_sub(1)) as u8;
                    if (e.popped_mask | e.cancelled_mask) & full_mask == full_mask {
                        let cursor_on_freed = self.cursor_seated[t]
                            && self.cursor_idx[t] == Some(idx);
                        self.head[t] = self.nxt_ptr[idx];
                        if self.head[t].is_none() {
                            self.tail[t] = None;
                        }
                        self.nxt_ptr[idx] = self.free_head;
                        self.free_head = Some(idx);
                        self.free_count += 1;
                        self.entries[idx] = FTQ_PAIR_ENTRY_EMPTY;
                        self.count[t] -= 1;
                        if cursor_on_freed {
                            match self.head[t] {
                                Some(hd) => {
                                    self.cursor_idx[t] = Some(hd);
                                    self.cursor_off[t] = 0;
                                    self.cursor_seated[t] = true;
                                    self.cursor_parked[t] = false;
                                }
                                None => {
                                    self.cursor_idx[t] = None;
                                    self.cursor_off[t] = 0;
                                    self.cursor_seated[t] = false;
                                    self.cursor_parked[t] = false;
                                }
                            }
                            pop_reseat[t] = true;
                        }
                    } else {
                        break;
                    }
                    step += 1;
                }
                if left > 0 {
                    probe!(self.perf_pops_dropped += left as u64);
                }
            } else {
                probe!(self.perf_pops_dropped += 1);
            }
        }

        // 3. Process insert (normal or early provisional; dropped on INVALID/squash/reset/cut).
        let normal_req = match (
            self.pending_insert.try_consume(),
            self.pending_pair_insert.try_consume(),
        ) {
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
            (Some(_), Some(_)) => panic!("FTQ: single and pair push in one cycle"),
        };
        let early_req = self.pending_early_insert.try_consume();

        if let Some((ereq, granted_toks)) = early_req {
            let t = ereq.tid;
            if self.status_valid[t] && !squash_seen[t] && !reset_seen[t] && !cut_seen[t] {
                // Unlink the exact slot promised by `early_insert_pair` (Step 1b/2 may have
                // pushed freed slots onto `free_head` ahead of it).
                let promised = granted_toks[0].slot as usize;
                let mut found_idx: Option<usize> = None;
                let mut fprev: Option<usize> = None;
                let mut fcurr = self.free_head;
                let mut fstep = 0usize;
                while fstep < ENTRIES {
                    let Some(fi) = fcurr else { break };
                    if fi == promised {
                        match fprev {
                            Some(p) => self.nxt_ptr[p] = self.nxt_ptr[fi],
                            None => self.free_head = self.nxt_ptr[fi],
                        }
                        found_idx = Some(fi);
                        break;
                    }
                    fprev = Some(fi);
                    fcurr = self.nxt_ptr[fi];
                    fstep = fstep.wrapping_add(1);
                }
                if let Some(idx) = found_idx {
                    self.free_count -= 1;
                    self.nxt_ptr[idx] = None;
                    let gen = granted_toks[0].gen;
                    self.slot_gen[idx] = gen;
                    let mut pair = FTQ_PAIR_ENTRY_EMPTY;
                    pair.count = ereq.count;
                    let mut h = 0;
                    while h < ereq.count {
                        let r = ereq.fts[h];
                        if r.term_kind == TermKind::Taken && !r.pred_target_valid {
                            probe!(self.perf_term_no_target += 1);
                        }
                        pair.fts[h] = FTQEntry {
                            tid: r.tid,
                            start_pc: r.start_pc,
                            end_pc: r.end_pc,
                            pred_target: r.pred_target,
                            pred_target_valid: r.pred_target_valid,
                            is_branch: r.is_branch,
                            term_kind: r.term_kind,
                            term_slot: r.term_slot,
                            bb_idx: None, // Early mode clears row validity until confirmation.
                            valid: true,
                            window_base: r.window_base,
                            slots_valid: r.slots_valid,
                        };
                        pair.tokens[h] = granted_toks[h];
                        pair.provisional[h] = true;
                        // Attach hint only if valid and matches this token.
                        if ereq.hints[h].valid {
                            let mut hb = ereq.hints[h];
                            hb.token = granted_toks[h];
                            pair.hints[h] = hb;
                        }
                        h += 1;
                    }
                    self.entries[idx] = pair;
                    match self.tail[t] {
                        Some(tail) => self.nxt_ptr[tail] = Some(idx),
                        None => self.head[t] = Some(idx),
                    }
                    self.tail[t] = Some(idx);
                    if self.cursor_parked[t] {
                        self.cursor_idx[t] = Some(idx);
                        self.cursor_off[t] = 0;
                        self.cursor_seated[t] = true;
                        self.cursor_parked[t] = false;
                    }
                    self.count[t] += 1;
                    probe!(self.perf_inserts += ereq.count as u64);
                } else {
                    probe!(self.perf_inserts_refused += 1);
                }
            } else {
                probe!(self.perf_inserts_dropped_control += 1);
            }
        } else if let Some(req) = normal_req {
            let t = req.tid;
            if self.status_valid[t] && !squash_seen[t] && !reset_seen[t] {
                if let Some(idx) = self.free_head {
                    self.free_head = self.nxt_ptr[idx];
                    self.free_count -= 1;
                    self.nxt_ptr[idx] = None;
                    let gen = pure::next_slot_gen(self.slot_gen[idx]);
                    self.slot_gen[idx] = gen;
                    let mut pair = FTQ_PAIR_ENTRY_EMPTY;
                    pair.count = req.count;
                    let mut h = 0;
                    while h < req.count {
                        let r = req.fts[h];
                        if r.term_kind == TermKind::Taken && !r.pred_target_valid {
                            probe!(self.perf_term_no_target += 1);
                        }
                        pair.fts[h] = FTQEntry {
                            tid: r.tid,
                            start_pc: r.start_pc,
                            end_pc: r.end_pc,
                            pred_target: r.pred_target,
                            pred_target_valid: r.pred_target_valid,
                            is_branch: r.is_branch,
                            term_kind: r.term_kind,
                            term_slot: r.term_slot,
                            bb_idx: r.bb_idx,
                            valid: true,
                            window_base: r.window_base,
                            slots_valid: r.slots_valid,
                        };
                        pair.tokens[h] = FtToken {
                            valid: true,
                            tid: r.tid as u8,
                            slot: idx as u8,
                            offset: h as u8,
                            gen,
                        };
                        pair.provisional[h] = false;
                        h += 1;
                    }
                    self.entries[idx] = pair;
                    match self.tail[t] {
                        Some(tail) => self.nxt_ptr[tail] = Some(idx),
                        None => self.head[t] = Some(idx),
                    }
                    self.tail[t] = Some(idx);
                    if self.cursor_parked[t] {
                        self.cursor_idx[t] = Some(idx);
                        self.cursor_off[t] = 0;
                        self.cursor_seated[t] = true;
                        self.cursor_parked[t] = false;
                    }
                    self.count[t] += 1;
                    probe!(self.perf_inserts += req.count as u64);
                } else {
                    probe!(self.perf_inserts_refused += 1);
                }
            } else {
                probe!(self.perf_inserts_dropped_control += 1);
            }
        }

        // 4. Process invalidate.
        for t in self.pending_invalidate.drain() {
            if t < NUM_THREADS && !squash_seen[t] && !reset_seen[t] {
                self.status_valid[t] = false;
            }
        }

        // 5. Process peek_advance by count (skips popped/cancelled lanes).
        for (t, n) in self.pending_peek_advance.drain() {
            if t < NUM_THREADS && n > 0 && !pop_reseat[t] && !squash_seen[t] && !reset_seen[t] {
                let seat = if self.cursor_parked[t] {
                    None
                } else if self.cursor_seated[t] {
                    self.cursor_idx[t].map(|i| (i, self.cursor_off[t]))
                } else {
                    self.head[t].map(|i| (i, 0))
                };
                if let Some((mut idx, mut off)) = seat {
                    let mut left = n;
                    let mut step = 0;
                    let mut parked = false;
                    while left > 0 && step <= ENTRIES {
                        let e = self.entries[idx];
                        while off < e.count && left > 0 {
                            if pure::lane_live(&e, off) {
                                left -= 1;
                            }
                            off += 1;
                        }
                        if left == 0 {
                            break;
                        }
                        match self.nxt_ptr[idx] {
                            Some(nx) => {
                                idx = nx;
                                off = 0;
                            }
                            None => {
                                parked = true;
                                break;
                            }
                        }
                        step += 1;
                    }
                    // Skip past any cancelled/popped lanes at the landing position.
                    if !parked {
                        let mut skip_step = 0usize;
                        while skip_step <= ENTRIES {
                            let e = self.entries[idx];
                            while off < e.count && !pure::lane_live(&e, off) {
                                off += 1;
                            }
                            if off < e.count {
                                break;
                            }
                            match self.nxt_ptr[idx] {
                                Some(nx) => {
                                    idx = nx;
                                    off = 0;
                                }
                                None => {
                                    parked = true;
                                    break;
                                }
                            }
                            skip_step += 1;
                        }
                    }
                    if parked {
                        self.cursor_idx[t] = None;
                        self.cursor_off[t] = 0;
                        self.cursor_seated[t] = false;
                        self.cursor_parked[t] = true;
                    } else {
                        self.cursor_idx[t] = Some(idx);
                        self.cursor_off[t] = off;
                        self.cursor_seated[t] = true;
                        self.cursor_parked[t] = false;
                    }
                } else if self.head[t].is_none() && !self.cursor_parked[t] {
                    self.cursor_parked[t] = true;
                    self.cursor_seated[t] = false;
                }
            }
        }

        // 6. Process peek_reset (re-seat on current head).
        for t in self.pending_peek_reset.drain() {
            if t < NUM_THREADS {
                match self.head[t] {
                    Some(h) => {
                        self.cursor_idx[t] = Some(h);
                        self.cursor_off[t] = 0;
                        self.cursor_seated[t] = true;
                        self.cursor_parked[t] = false;
                    }
                    None => {
                        self.cursor_idx[t] = None;
                        self.cursor_off[t] = 0;
                        self.cursor_seated[t] = false;
                        self.cursor_parked[t] = false;
                    }
                }
            }
        }
    }
}
