//! FTQ: Fetch Target Queue (v2), converted from `ftq_cl.py`.
//!
//! Per-thread linked-list queue in a shared fixed-depth SRAM with a 2nd
//! independent request-cursor peek port (`ftq_peek_*`), 2-state status FSM
//! (`Valid` / `Invalid`), C-01 pending-inclusive fullness, ADR-0052 D13
//! unconditional `pop_head`, D15 pairing counters, D16 terminal-no-target
//! witness, and F-72.1 squash-flush `bb_idx` bitmask record.

use crate::cl::params::{FTQ_ENTRIES, MAX_THREADS};
use crate::cl::storage_manager::PeekCursor;
use crate::cl::types::{
    FTQEntry, FTQHeadEntry, FTQInsertReq, PopHeadReq, TermKind, FTQ_ENTRY_EMPTY,
};
use ratchet::{cl_component, cl_impl, probe, Pending, PendingBatch, ProbeState};

#[ratchet::cl_pure]
pub mod pure {
    use crate::cl::types::{FTQEntry, FTQHeadEntry};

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
pub struct FTQ<const ENTRIES: usize = FTQ_ENTRIES, const NUM_THREADS: usize = MAX_THREADS> {
    // Embedded per-thread linked-list SRAM + peek cursor.
    #[state(default = [FTQ_ENTRY_EMPTY; ENTRIES])]
    pub entries: [FTQEntry; ENTRIES],
    #[state(default = [None; ENTRIES])]
    nxt_ptr: [Option<usize>; ENTRIES],
    #[state(default = [None; NUM_THREADS])]
    head: [Option<usize>; NUM_THREADS],
    #[state(default = [None; NUM_THREADS])]
    tail: [Option<usize>; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub count: [usize; NUM_THREADS],
    #[state(default = None)]
    free_head: Option<usize>,
    #[state(default = ENTRIES)]
    pub free_count: usize,
    #[state(default = [PeekCursor::Unseated; NUM_THREADS])]
    peek_cursor: [PeekCursor; NUM_THREADS],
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

    // ADR-0052 D15 / D16 / F-03 accounting counters.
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
    pending_insert: Pending<FTQInsertReq>,
    #[pending]
    pending_pop: Pending<PopHeadReq>,
    #[pending]
    pending_squash: PendingBatch<usize, 4>,
    #[pending]
    pending_reset_state: PendingBatch<usize, 4>,
    #[pending]
    pending_invalidate: PendingBatch<usize, 4>,
    #[pending]
    pending_peek_advance: PendingBatch<usize, 4>,
    #[pending]
    pending_peek_reset: PendingBatch<usize, 4>,
}

impl<const ENTRIES: usize, const NUM_THREADS: usize> FTQ<ENTRIES, NUM_THREADS> {
    pub fn construct() -> Self {
        assert!(
            ENTRIES.is_power_of_two(),
            "FTQ entries ({ENTRIES}) must be a power of 2"
        );
        assert!(NUM_THREADS >= 1, "FTQ num_threads must be >= 1");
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
impl<const ENTRIES: usize, const NUM_THREADS: usize> FTQ<ENTRIES, NUM_THREADS> {
    // ---- Combinational read queries ----

    /// C-01 pending-inclusive fullness (excludes pending pops because capacity
    /// opens on the cycle after a pop commits).
    #[callee]
    pub fn is_full(&self, tid: usize) -> bool {
        let mut n = self.count[tid];
        if self.pending_insert.valid() && self.pending_insert.peek().tid == tid {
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
    pub fn is_empty(&self, tid: usize) -> bool {
        self.count[tid] == 0
    }

    /// Committed F-72.1 squash-flush record: `(distinct bb_idx mask, seq)`.
    #[callee]
    pub fn get_sq_flush(&self, tid: usize) -> (u128, u64) {
        (self.sq_flush_bits[tid], self.sq_flush_seq[tid])
    }

    /// Return the `bb_idx` of the queued entry covering `pc` (`start_pc <= pc < end_pc`).
    #[callee]
    pub fn bb_idx_covering_pc(&self, tid: usize, pc: u64) -> Option<usize> {
        let mut rem = self.count[tid];
        let mut idx = self.head[tid];
        let mut step = 0;
        while step < ENTRIES {
            if rem == 0 {
                break;
            }
            let Some(i) = idx else {
                break;
            };
            let e = self.entries[i];
            if e.valid && pc >= e.start_pc && pc < e.end_pc {
                return e.bb_idx;
            }
            idx = self.nxt_ptr[i];
            rem -= 1;
            step += 1;
        }
        None
    }

    /// Committed head entry view (0-cycle from committed SRAM, no head cache).
    #[callee]
    pub fn peek_head(&self, tid: usize) -> Option<FTQHeadEntry> {
        let idx = self.head[tid]?;
        Some(pure::entry_to_head(self.entries[idx]))
    }

    /// Request-cursor peek port read (0-cycle from committed SRAM).
    #[callee]
    pub fn ftq_peek_peek(&self, tid: usize) -> Option<FTQHeadEntry> {
        let idx = match self.peek_cursor[tid] {
            PeekCursor::Parked => return None,
            PeekCursor::At { idx } => Some(idx),
            PeekCursor::Unseated => self.head[tid],
        }?;
        Some(pure::entry_to_head(self.entries[idx]))
    }

    #[callee]
    pub fn ftq_peek_valid(&self, tid: usize) -> bool {
        match self.peek_cursor[tid] {
            PeekCursor::Parked => false,
            PeekCursor::At { .. } => true,
            PeekCursor::Unseated => self.head[tid].is_some(),
        }
    }

    // ---- Write / control callees ----

    /// Insert a fetch target (live BAC -> FTQ port; `vis = bypass` for C-01).
    #[callee(rdy = self.free_count > 0, vis = bypass)]
    pub fn bac_to_ftq(&mut self, req: FTQInsertReq) {
        self.pending_insert.set(req);
    }

    /// Unconditional head pop from Fetch (ADR-0052 D13).
    #[callee]
    pub fn pop_head(&mut self, req: PopHeadReq) {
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
        self.pending_peek_advance.push(tid);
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
                self.entries[i] = FTQ_ENTRY_EMPTY;
                i += 1;
            }
            let mut t = 0;
            while t < NUM_THREADS {
                self.head[t] = None;
                self.tail[t] = None;
                self.count[t] = 0;
                self.peek_cursor[t] = PeekCursor::Unseated;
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
                    // F-72.1: capture distinct bb_idx bitmask of all discarded entries.
                    let mut flush_bits = 0u128;
                    let mut curr = self.head[tid];
                    let mut step = 0;
                    while step < ENTRIES {
                        let Some(i) = curr else {
                            break;
                        };
                        if let Some(bb) = self.entries[i].bb_idx {
                            if bb < 128 {
                                flush_bits |= 1u128.wrapping_shl(bb as u32);
                            }
                        }
                        curr = self.nxt_ptr[i];
                        step += 1;
                    }
                    self.sq_flush_bits[tid] = flush_bits;
                    self.sq_flush_seq[tid] += 1;
                }
                probe!(self.perf_cleared += self.count[tid] as u64);
                // Free the whole per-thread chain.
                let mut curr = self.head[tid];
                let mut step = 0;
                while step < ENTRIES {
                    let Some(i) = curr else {
                        break;
                    };
                    curr = self.nxt_ptr[i];
                    self.nxt_ptr[i] = self.free_head;
                    self.free_head = Some(i);
                    self.free_count += 1;
                    self.entries[i] = FTQ_ENTRY_EMPTY;
                    step += 1;
                }
                self.head[tid] = None;
                self.tail[tid] = None;
                self.count[tid] = 0;
                self.peek_cursor[tid] = PeekCursor::Unseated;
                self.status_valid[tid] = true;
            }
            tid += 1;
        }

        // 2. Process pop_head (suppressed if thread squashed/reset this cycle).
        let mut pop_reseat = [false; NUM_THREADS];
        if let Some(pop) = self.pending_pop.try_consume() {
            let t = pop.tid;
            if squash_seen[t] || reset_seen[t] {
                probe!(self.perf_pops_suppressed += 1);
            } else if let Some(idx) = self.head[t] {
                if pop.ft_end_pc != 0 && self.entries[idx].end_pc != pop.ft_end_pc {
                    probe!(self.perf_pop_name_mismatch += 1);
                }
                self.head[t] = self.nxt_ptr[idx];
                if self.head[t].is_none() {
                    self.tail[t] = None;
                }
                self.nxt_ptr[idx] = self.free_head;
                self.free_head = Some(idx);
                self.free_count += 1;
                self.entries[idx] = FTQ_ENTRY_EMPTY;
                self.count[t] -= 1;
                probe!(self.perf_pops += 1);

                let cursor_on_popped = match self.peek_cursor[t] {
                    PeekCursor::At { idx: cur } => cur == idx,
                    _ => false,
                };
                if cursor_on_popped {
                    self.peek_cursor[t] = match self.head[t] {
                        Some(h) => PeekCursor::At { idx: h },
                        None => PeekCursor::Unseated,
                    };
                    pop_reseat[t] = true;
                }
            } else {
                probe!(self.perf_pops_dropped += 1);
            }
        }

        // 3. Process insert (dropped on INVALID status or same-cycle squash/reset).
        if let Some(req) = self.pending_insert.try_consume() {
            let t = req.tid;
            if self.status_valid[t] && !squash_seen[t] && !reset_seen[t] {
                if let Some(idx) = self.free_head {
                    self.free_head = self.nxt_ptr[idx];
                    self.free_count -= 1;
                    self.nxt_ptr[idx] = None;
                    if req.term_kind == TermKind::Taken && !req.pred_target_valid {
                        probe!(self.perf_term_no_target += 1);
                    }
                    self.entries[idx] = FTQEntry {
                        tid: req.tid,
                        start_pc: req.start_pc,
                        end_pc: req.end_pc,
                        pred_target: req.pred_target,
                        pred_target_valid: req.pred_target_valid,
                        is_branch: req.is_branch,
                        term_kind: req.term_kind,
                        term_slot: req.term_slot,
                        bb_idx: req.bb_idx,
                        valid: true,
                        window_base: req.window_base,
                        slots_valid: req.slots_valid,
                    };
                    match self.tail[t] {
                        Some(tail) => self.nxt_ptr[tail] = Some(idx),
                        None => self.head[t] = Some(idx),
                    }
                    self.tail[t] = Some(idx);
                    if self.peek_cursor[t] == PeekCursor::Parked {
                        self.peek_cursor[t] = PeekCursor::At { idx };
                    }
                    self.count[t] += 1;
                    probe!(self.perf_inserts += 1);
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

        // 5. Process peek_advance (skipped if pop already reseated cursor).
        for t in self.pending_peek_advance.drain() {
            if t < NUM_THREADS && !pop_reseat[t] && !squash_seen[t] && !reset_seen[t] {
                let next = match self.peek_cursor[t] {
                    PeekCursor::Parked => None,
                    PeekCursor::Unseated => match self.head[t] {
                        Some(h) => Some(self.nxt_ptr[h]),
                        None => Some(None),
                    },
                    PeekCursor::At { idx: cur } => Some(self.nxt_ptr[cur]),
                };
                if let Some(n) = next {
                    self.peek_cursor[t] = match n {
                        Some(idx) => PeekCursor::At { idx },
                        None => PeekCursor::Parked,
                    };
                }
            }
        }

        // 6. Process peek_reset (re-seat on current head).
        for t in self.pending_peek_reset.drain() {
            if t < NUM_THREADS {
                self.peek_cursor[t] = match self.head[t] {
                    Some(h) => PeekCursor::At { idx: h },
                    None => PeekCursor::Unseated,
                };
            }
        }
    }
}
