//! FTQ: Fetch Target Queue (v2), converted from `ftq_cl.py`.
//!
//! FE-1 slice 1: each entry is a pair entry holding up to
//! `MAX_FETCH_REQ_PER_CYCLE` FTs (1 in the single-request form, 2 in the
//! dual-request form) with a count field. Push is atomic (ready needs one
//! free entry); the BAC producer still inserts count-1 entries. The FTQ
//! internally presents the oldest up-to-`LANES` unconsumed FTs across entry
//! boundaries: the request cursor is an entry index plus a half offset, and
//! per-entry popped masks track partial pops. Advance and pop take counts;
//! an entry frees when all its FTs have popped. Fetch holds no FT copy.
//! Per-thread linked-list queue in a shared fixed-depth SRAM, 2-state status
//! FSM (`Valid` / `Invalid`), C-01 pending-inclusive fullness, ADR-0052 D13
//! unconditional `pop_head`, D15 pairing counters, D16 terminal-no-target
//! witness, and F-72.1 squash-flush `bb_idx` bitmask record.

use crate::cl::params::{FTQ_ENTRIES, MAX_FETCH_REQ_PER_CYCLE, MAX_THREADS};
use crate::cl::types::{
    FTQEntry, FTQHeadEntry, FTQInsertReq, PopHeadReq, TermKind, FTQ_ENTRY_EMPTY,
};
use ratchet::{cl_component, cl_impl, probe, ClTrace, Pending, PendingBatch, ProbeState};

/// One pair entry: up to two FT records, a count (1 or 2), and the mask of
/// halves already popped. In the single-request form count is always 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct FTQPairEntry {
    pub fts: [FTQEntry; 2],
    pub count: usize,
    pub popped_mask: u8,
}

pub const FTQ_PAIR_ENTRY_EMPTY: FTQPairEntry = FTQPairEntry {
    fts: [FTQ_ENTRY_EMPTY; 2],
    count: 0,
    popped_mask: 0,
};

/// Dual push bundle: one atomic pair entry. `count` is 1 or 2 and never
/// exceeds the FTQ lane parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct FTQPairInsertReq {
    pub tid: usize,
    pub fts: [FTQInsertReq; 2],
    pub count: usize,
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

/// Pop by count: `count` oldest FTs (1 or 2), end-PC report per fill.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PopHeadCountReq {
    pub tid: usize,
    pub count: usize,
    pub ft_end_pcs: [u64; 2],
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{FTQPairEntry, FTQPresentation, FTQ_PRESENTATION_EMPTY};
    use crate::cl::types::{FTQEntry, FTQHeadEntry};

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
            total += entries[i].count;
            idx = nxt_ptr[i];
            step += 1;
        }
        total
    }

    pub fn presentation<const ENTRIES: usize>(
        entries: &[FTQPairEntry; ENTRIES],
        nxt_ptr: &[Option<usize>; ENTRIES],
        seat: Option<(usize, usize)>,
        lanes: usize,
    ) -> FTQPresentation {
        let mut out = FTQ_PRESENTATION_EMPTY;
        let Some((mut idx, mut off)) = seat else {
            return out;
        };
        let mut step = 0;
        while out.count < lanes && step <= ENTRIES {
            let e = entries[idx];
            while off < e.count && out.count < lanes {
                out.fts[out.count] = Some(entry_to_head(e.fts[off]));
                out.count += 1;
                off += 1;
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
            step += 1;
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
}

#[cl_component]
pub struct FTQ<
    const ENTRIES: usize = FTQ_ENTRIES,
    const NUM_THREADS: usize = MAX_THREADS,
    const LANES: usize = MAX_FETCH_REQ_PER_CYCLE,
> {
    // Embedded per-thread linked-list SRAM of pair entries + request cursor
    // (entry index plus half offset; parked names no FT).
    #[state(default = [FTQ_PAIR_ENTRY_EMPTY; ENTRIES])]
    pub entries: [FTQPairEntry; ENTRIES],
    #[state(default = [None; ENTRIES])]
    nxt_ptr: [Option<usize>; ENTRIES],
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

    // ADR-0052 D15 / D16 / F-03 accounting counters (FT counts).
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

    // Pending buffers. `pending_insert` is `vis = bypass` so C-01 `is_full`
    // and `num_free_entries` are pending-inclusive in the same cycle.
    #[pending(vis = bypass)]
    pending_insert: Pending<FTQPairInsertReq>,
    #[pending(vis = bypass)]
    pending_pair_insert: Pending<FTQPairInsertReq>,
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

    /// C-01 pending-inclusive fullness (excludes pending pops because capacity
    /// opens on the cycle after a pop commits).
    #[callee]
    pub fn is_full(&self, tid: usize) -> bool {
        let mut n = self.count[tid];
        if self.pending_insert.valid() && self.pending_insert.peek().tid == tid {
            n += 1;
        }
        if self.pending_pair_insert.valid() && self.pending_pair_insert.peek().tid == tid {
            n += 1;
        }
        n >= ENTRIES
    }

    /// Capacity at the launch boundary. The same-cycle insert reports its
    /// effective fullness through `is_full` after the prediction answers.
    #[callee]
    pub fn window_space(&self, tid: usize) -> bool {
        self.free_count > 0 && self.count[tid] < ENTRIES
    }

    /// Committed capacity used when BAC reserves a finalized window.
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

    /// Complement of pending-inclusive `is_full`.
    #[callee]
    pub fn num_free_entries(&self, tid: usize) -> usize {
        let mut n = self.count[tid];
        if self.pending_insert.valid() && self.pending_insert.peek().tid == tid {
            n += 1;
        }
        if self.pending_pair_insert.valid() && self.pending_pair_insert.peek().tid == tid {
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

    /// Pair-entry count.
    #[callee]
    pub fn size(&self, tid: usize) -> usize {
        self.count[tid]
    }

    /// FT count across all pair entries of the thread.
    #[callee]
    pub fn ft_size(&self, tid: usize) -> usize {
        pure::ft_count(&self.entries, &self.nxt_ptr, self.head[tid])
    }

    #[callee]
    pub fn is_empty(&self, tid: usize) -> bool {
        self.count[tid] == 0
    }

    /// Committed F-72.1 squash-flush record: `(distinct bb_idx mask, seq)`.
    #[callee]
    pub fn get_sq_flush(&self, tid: usize) -> (u128, u64) {
        (self.sq_flush_bits[tid], self.sq_flush_seq[tid])
    }

    /// Return the `bb_idx` of the queued FT covering `pc`
    /// (`start_pc <= pc < end_pc`), scanning both halves of each pair entry.
    #[callee]
    pub fn bb_idx_covering_pc(&self, tid: usize, pc: u64) -> Option<usize> {
        let mut idx = self.head[tid];
        let mut step = 0;
        while step < ENTRIES {
            let Some(i) = idx else { break };
            let e = self.entries[i];
            let mut h = 0;
            while h < e.count {
                let ft = e.fts[h];
                if ft.valid && pc >= ft.start_pc && pc < ft.end_pc {
                    return ft.bb_idx;
                }
                h += 1;
            }
            idx = self.nxt_ptr[i];
            step += 1;
        }
        None
    }

    /// Oldest unpopped FT of the head entry (0-cycle from committed SRAM).
    #[callee]
    pub fn peek_head(&self, tid: usize) -> Option<FTQHeadEntry> {
        let idx = self.head[tid]?;
        let e = self.entries[idx];
        let mut h = 0;
        while h < e.count {
            if e.popped_mask & (1u8 << h) == 0 {
                return Some(pure::entry_to_head(e.fts[h]));
            }
            h += 1;
        }
        None
    }

    /// Internal two-FT presentation across entry boundaries, oldest first.
    /// Count is at most `LANES`.
    #[callee]
    pub fn ftq_peek_pair(&self, tid: usize) -> FTQPresentation {
        let seat = if self.cursor_parked[tid] {
            None
        } else if self.cursor_seated[tid] {
            self.cursor_idx[tid].map(|i| (i, self.cursor_off[tid]))
        } else {
            self.head[tid].map(|i| (i, 0))
        };
        pure::presentation(&self.entries, &self.nxt_ptr, seat, LANES)
    }

    /// Request-cursor peek port read: oldest presented FT.
    #[callee]
    pub fn ftq_peek_peek(&self, tid: usize) -> Option<FTQHeadEntry> {
        let seat = if self.cursor_parked[tid] {
            None
        } else if self.cursor_seated[tid] {
            self.cursor_idx[tid].map(|i| (i, self.cursor_off[tid]))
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
            self.cursor_idx[tid].map(|i| (i, self.cursor_off[tid]))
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
            self.cursor_idx[tid].map(|i| (i, self.cursor_off[tid]))
        } else {
            self.head[tid].map(|i| (i, 0))
        };
        pure::presentation(&self.entries, &self.nxt_ptr, seat, LANES).count
    }

    // ---- Write / control callees ----

    /// Insert one FT as a count-1 pair entry (live BAC -> FTQ port;
    /// `vis = bypass` for C-01).
    #[callee(rdy = self.free_count > 0, vis = bypass)]
    pub fn bac_to_ftq(&mut self, req: FTQInsertReq) {
        self.pending_insert.set(FTQPairInsertReq {
            tid: req.tid,
            fts: [req, req],
            count: 1,
        });
    }

    /// Atomic dual push: one pair entry, ready on one free entry.
    #[callee(rdy = self.free_count > 0, vis = bypass)]
    pub fn bac_to_ftq_pair(&mut self, req: FTQPairInsertReq) {
        assert!(
            req.count >= 1 && req.count <= LANES,
            "FTQ pair insert count ({}) must be in 1..={LANES}",
            req.count
        );
        self.pending_pair_insert.set(req);
    }

    /// Unconditional head pop of one FT from Fetch (ADR-0052 D13).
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

    /// Unconditional pop of the `count` oldest FTs. The pop may span a
    /// pair-entry boundary; an entry frees when all its FTs have popped.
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

    /// Advance the cursor by `count` accepted FTs (0..=presented count).
    #[callee]
    pub fn ftq_peek_advance_count(&mut self, req: (usize, usize)) {
        self.pending_peek_advance.push(req);
    }

    #[callee]
    pub fn ftq_peek_reset(&mut self, tid: usize) {
        self.pending_peek_reset.push(tid);
    }

    // ---- COMMIT: priority reset_state/squash > pop_head > insert > invalidate ----

    #[commit]
    pub fn commit(&mut self) {
        if self.boot {
            let mut i = 0;
            while i < ENTRIES {
                self.nxt_ptr[i] = if i + 1 < ENTRIES { Some(i + 1) } else { None };
                self.entries[i] = FTQ_PAIR_ENTRY_EMPTY;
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
            self.boot = false;
        }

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
                    // F-72.1: capture distinct bb_idx bitmask of all
                    // discarded FTs, both halves of each pair entry.
                    let mut flush_bits = 0u128;
                    let mut curr = self.head[tid];
                    let mut step = 0;
                    while step < ENTRIES {
                        let Some(i) = curr else { break };
                        let e = self.entries[i];
                        let mut h = 0;
                        while h < e.count {
                            if let Some(bb) = e.fts[h].bb_idx {
                                if bb < 128 {
                                    flush_bits |= 1u128.wrapping_shl(bb as u32);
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
                // Free the whole per-thread chain.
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
                        if e.popped_mask & (1u8 << h) == 0 {
                            if pop.ft_end_pcs[report] != 0
                                && e.fts[h].end_pc != pop.ft_end_pcs[report]
                            {
                                probe!(self.perf_pop_name_mismatch += 1);
                            }
                            self.entries[idx].popped_mask |= 1u8 << h;
                            left -= 1;
                            report += 1;
                            probe!(self.perf_pops += 1);
                        }
                        h += 1;
                    }
                    let e = self.entries[idx];
                    let full_mask = ((1u16 << e.count) - 1) as u8;
                    if e.popped_mask & full_mask == full_mask {
                        // Entry frees when all its FTs have popped.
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
                            // Cursor was inside the freed entry: re-seat on
                            // the new head (its FTs are unconsumed or the
                            // advance below repositions it).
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

        // 3. Process insert (dropped on INVALID status or same-cycle squash/reset).
        // Single and pair push share one entry allocation; both in one
        // cycle is a producer protocol violation.
        let insert_req = match (
            self.pending_insert.try_consume(),
            self.pending_pair_insert.try_consume(),
        ) {
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
            (Some(_), Some(_)) => {
                panic!("FTQ: single and pair push in one cycle")
            }
        };
        if let Some(req) = insert_req {
            let t = req.tid;
            if self.status_valid[t] && !squash_seen[t] && !reset_seen[t] {
                if let Some(idx) = self.free_head {
                    self.free_head = self.nxt_ptr[idx];
                    self.free_count -= 1;
                    self.nxt_ptr[idx] = None;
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

        // 4. Process invalidate (unless thread was squashed/reset this cycle).
        for t in self.pending_invalidate.drain() {
            if t < NUM_THREADS && !squash_seen[t] && !reset_seen[t] {
                self.status_valid[t] = false;
            }
        }

        // 5. Process peek_advance by count (skipped if pop reseated cursor
        //    in the same cycle, preserving the single-form priority).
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
                            off += 1;
                            left -= 1;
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
                    if parked {
                        self.cursor_idx[t] = None;
                        self.cursor_off[t] = 0;
                        self.cursor_seated[t] = false;
                        self.cursor_parked[t] = true;
                    } else if off >= self.entries[idx].count {
                        // Advanced past the last FT of this entry.
                        match self.nxt_ptr[idx] {
                            Some(nx) => {
                                self.cursor_idx[t] = Some(nx);
                                self.cursor_off[t] = 0;
                                self.cursor_seated[t] = true;
                                self.cursor_parked[t] = false;
                            }
                            None => {
                                self.cursor_idx[t] = None;
                                self.cursor_off[t] = 0;
                                self.cursor_seated[t] = false;
                                self.cursor_parked[t] = true;
                            }
                        }
                    } else {
                        self.cursor_idx[t] = Some(idx);
                        self.cursor_off[t] = off;
                        self.cursor_seated[t] = true;
                        self.cursor_parked[t] = false;
                    }
                } else if self.head[t].is_none() && !self.cursor_parked[t] {
                    // Advance on an empty queue parks the cursor (single-form
                    // behavior: Unseated with no head advances to Parked).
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
