//! StorageManager: fixed-depth linked-list storage with per-thread
//! head/tail pointers, converted from `storage_manager_cl.py`.
//!
//! A global free list and one singly-linked list per thread share the
//! `nxt_ptr` link array; list membership determines ownership, so
//! there are no per-entry valid bits. Allocation pops the free-list
//! head, squash splices a whole chain back onto the free list in O(1),
//! and release/pop/clear/reset push freed entries onto the free-list
//! head in the same order the source does, so index assignment matches
//! cycle for cycle.
//!
//! Timing map: source callee methods only buffer pending requests and
//! the `@update_ff`/`@update_once` pair applies them at the tick. Here
//! each write callee appends to a pending request batch (one batch slot
//! per operation, sized by its per-cycle cap) and the single
//! `#[commit]` block applies the batches in the source's fixed order
//! (cancel push-backs for squashed threads, allocs, push-backs,
//! inserts, write-entries, squashes, release-heads, pop-fronts,
//! peek-advances, peek-resets, clears, resets) at the next COMMIT.
//! A request issued in cycle N is therefore visible to state reads
//! after the COMMIT that starts cycle N+1, exactly as a buffered
//! request is visible after the source's `sim_tick()`. Same-cycle
//! visibility matches too: `is_full`/`count` account for pending
//! reservations, `get_by_index` sees pending alloc/insert data, and
//! head/tail/peek reads see only committed state.
//!
//! Parameterization: the source cfg is runtime values plus an entry
//! factory. Ratchet storage is fixed-size, so depth, thread count, the
//! two mode booleans, and every per-cycle cap are const generics, and
//! the payload is a generic `T: FreshEntry` (the trait's `FRESH` const
//! is the entry factory's fresh entry). Both modes are implemented:
//! squash-at-index (insert/squash, count not maintained) and FTQ mode
//! (count maintained), with or without the request-cursor peek port.
//!
//! Indices are `Option<usize>` everywhere (user ruling, 2026-12-22),
//! replacing the source's `INVALID = -1` sentinel: `None` links are
//! list ends, a `None` insert anchor inserts at the head, a stale
//! anchor is a no-op, and `push_back` returns `None` on failure for
//! direct callers that bypass readiness. The peek cursor is the
//! `PeekCursor` enum (`Unseated` names the head, `Parked` names
//! nothing).
//!
//! Ordering: alloc/insert/push-back reservations peek each other's
//! pending batches, so their relative order is a design decision, not
//! call order. [`StorageManager::declare_schedule`] witnesses
//! alloc < insert_after < push_back < count/is_full/get_by_index;
//! within one operation, sequential calls reserve in call order.
//! Index assignment for same-cycle insert-before-alloc therefore
//! differs from the source (alloc reserves first); list order and all
//! returned-index uses are unaffected.
//!
//! Readiness: exact. Pending requests live in `PendingBatch` slots
//! whose occupancy is control state, so derived `rdy()` includes
//! each operation's per-cycle cap, and the alloc/insert/push-back
//! guards add free capacity net of all three batches' reservations
//! (`free_count > alloc.len() + insert.len() + push.len()`).
//! `try_call` is therefore `None` exactly at cap or capacity
//! exhaustion, with no side effects; mode guards remain exact too
//! (`insert_after`/`squash_to` ready only in squash-at-index mode).
//! Bodies keep the source's defensive behavior for direct callers
//! that bypass readiness (panic on alloc/insert overflow, `None`
//! from `push_back`), and `is_full`/`count` report pending
//! reservations combinationally.
//!
//! Excluded, deliberately: the source's VAND-PAIR instrumentation
//! (`pair_tag`, pair call log, pair snapshot hand-off) is verification
//! apparatus with no functional effect and no in-tree user enabling
//! it, so it is not ported. The `count_entries`/`is_reachable`/
//! `free_head` reads are functional interface (BPU squash logic
//! consumes them), not debug apparatus, and are kept. Request and
//! payload types derive `ClTrace` so FST waveforms flatten.

use ratchet::{cl_component, cl_impl, ClTrace, CompHandle, PendingBatch, Sim, TraceValue};

/// One pending alloc/push-back request. `idx` is reserved at call time.
#[derive(Clone, Copy, ClTrace)]
pub struct AllocReq<T: Copy> {
    tid: usize,
    idx: usize,
    data: Option<T>,
}

/// One pending insert-after request. `idx` is reserved at call time.
#[derive(Clone, Copy, ClTrace)]
pub struct InsertReq<T: Copy> {
    tid: usize,
    anchor: Option<usize>,
    idx: usize,
    data: Option<T>,
}

/// One pending write-entry request.
#[derive(Clone, Copy, ClTrace)]
pub struct WriteReq<T: Copy> {
    idx: usize,
    data: T,
}

/// One pending squash-to request.
#[derive(Clone, Copy, ClTrace)]
pub struct SquashReq {
    tid: usize,
    anchor: Option<usize>,
}

/// One pending per-thread request (release/pop/clear/peek ops).
#[derive(Clone, Copy, ClTrace)]
pub struct TidReq {
    tid: usize,
}

/// One pending reset request; `None` resets all threads.
#[derive(Clone, Copy, ClTrace)]
pub struct ResetReq {
    tid: Option<usize>,
}

/// Payload fresh-entry value: the source entry factory, as a const.
/// Payload types implement this with their default entry; primitive
/// integer/bool payloads are covered below.
pub trait FreshEntry: Copy + TraceValue + 'static {
    const FRESH: Self;
}

macro_rules! fresh_primitive {
    ($($t:ty),*) => {
        $(impl FreshEntry for $t {
            const FRESH: Self = 0 as $t;
        })*
    };
}
fresh_primitive!(u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize);
impl FreshEntry for bool {
    const FRESH: Self = false;
}

/// Request-cursor (peek port) position per thread. `Unseated`
/// names the head; `Parked` (advanced past the tail) names nothing.
/// Struct-variant form: payload-variant construction is a call in
/// CL bodies and rejected by purity checking.
#[derive(Clone, Copy, PartialEq, Eq, ClTrace)]
pub enum PeekCursor {
    Unseated,
    At { idx: usize },
    Parked,
}

#[cl_component]
pub struct StorageManager<
    T: FreshEntry,
    const DEPTH: usize,
    const NUM_THREADS: usize,
    const SUPPORT_SQUASH_AT_IDX: bool,
    const ENABLE_PEEK_PORT: bool,
    const MAX_ALLOCS: usize,
    const MAX_INSERTS: usize,
    const MAX_SQUASHES: usize,
    const MAX_RELEASES: usize,
    const MAX_POPS: usize,
    const MAX_CLEARS: usize,
    const MAX_RESETS: usize,
    const MAX_WRITE_ENTRIES: usize,
    const MAX_PEEK_ADVANCES: usize,
> {
    /// Payload SRAM.
    #[state(default = [T::FRESH; DEPTH])]
    data: [T; DEPTH],
    /// Link SRAM, shared by per-thread lists and the free list.
    /// Reset value is all-`None`; `construct` and the first COMMIT
    /// after a reset tick install the initial free-list links
    /// (0 -> 1 -> ... -> DEPTH-1), which no state default can spell
    /// for generic DEPTH.
    #[state(default = [None; DEPTH])]
    nxt_ptr: [Option<usize>; DEPTH],
    /// True only between a reset tick and the next COMMIT, which
    /// installs the initial free list. Construction clears it.
    #[state(default = true)]
    boot: bool,
    #[state(default = [None; NUM_THREADS])]
    head: [Option<usize>; NUM_THREADS],
    #[state(default = [None; NUM_THREADS])]
    tail: [Option<usize>; NUM_THREADS],
    /// Entry count per thread; maintained only when
    /// `SUPPORT_SQUASH_AT_IDX` is false (FTQ mode).
    #[state(default = [0; NUM_THREADS])]
    count: [usize; NUM_THREADS],
    // Reset value `None`; the boot COMMIT installs `Some(0)`
    // (a `Some(..)` call is not a spellable state default).
    #[state(default = None)]
    free_head: Option<usize>,
    #[state(default = DEPTH)]
    free_count: usize,
    /// Request-cursor (peek port) position per thread.
    #[state(default = [PeekCursor::Unseated; NUM_THREADS])]
    peek_cursor: [PeekCursor; NUM_THREADS],

    #[pending]
    alloc_req: PendingBatch<AllocReq<T>, MAX_ALLOCS>,
    #[pending]
    push_req: PendingBatch<AllocReq<T>, MAX_ALLOCS>,
    #[pending]
    insert_req: PendingBatch<InsertReq<T>, MAX_INSERTS>,
    #[pending(vis = bypass)]
    write_req: PendingBatch<WriteReq<T>, MAX_WRITE_ENTRIES>,
    #[pending(vis = bypass)]
    squash_req: PendingBatch<SquashReq, MAX_SQUASHES>,
    #[pending(vis = bypass)]
    release_req: PendingBatch<TidReq, MAX_RELEASES>,
    #[pending(vis = bypass)]
    pop_req: PendingBatch<TidReq, MAX_POPS>,
    #[pending(vis = bypass)]
    clear_req: PendingBatch<TidReq, MAX_CLEARS>,
    #[pending(vis = bypass)]
    reset_req: PendingBatch<ResetReq, MAX_RESETS>,
    #[pending(vis = bypass)]
    peek_advance_req: PendingBatch<TidReq, MAX_PEEK_ADVANCES>,
    #[pending(vis = bypass)]
    peek_reset_req: PendingBatch<TidReq, MAX_PEEK_ADVANCES>,
}

impl<
        T: FreshEntry,
        const DEPTH: usize,
        const NUM_THREADS: usize,
        const SUPPORT_SQUASH_AT_IDX: bool,
        const ENABLE_PEEK_PORT: bool,
        const MAX_ALLOCS: usize,
        const MAX_INSERTS: usize,
        const MAX_SQUASHES: usize,
        const MAX_RELEASES: usize,
        const MAX_POPS: usize,
        const MAX_CLEARS: usize,
        const MAX_RESETS: usize,
        const MAX_WRITE_ENTRIES: usize,
        const MAX_PEEK_ADVANCES: usize,
    >
    StorageManager<
        T,
        DEPTH,
        NUM_THREADS,
        SUPPORT_SQUASH_AT_IDX,
        ENABLE_PEEK_PORT,
        MAX_ALLOCS,
        MAX_INSERTS,
        MAX_SQUASHES,
        MAX_RELEASES,
        MAX_POPS,
        MAX_CLEARS,
        MAX_RESETS,
        MAX_WRITE_ENTRIES,
        MAX_PEEK_ADVANCES,
    >
{
    pub fn construct() -> Self {
        assert!(
            DEPTH.is_power_of_two(),
            "StorageManager depth must be a power of 2, got {DEPTH}"
        );
        assert!(NUM_THREADS >= 1, "StorageManager num_threads must be >= 1");
        assert!(MAX_ALLOCS >= 1, "max_allocs_per_cycle must be >= 1");
        assert!(MAX_RELEASES >= 1, "max_releases_per_cycle must be >= 1");
        assert!(MAX_POPS >= 1, "max_pops_per_cycle must be >= 1");
        assert!(MAX_CLEARS >= 1, "max_clears_per_cycle must be >= 1");
        assert!(MAX_RESETS >= 1, "max_resets_per_cycle must be >= 1");
        assert!(
            MAX_WRITE_ENTRIES >= 1,
            "max_write_entries_per_cycle must be >= 1"
        );
        assert!(MAX_PEEK_ADVANCES >= 1, "max_peek_advances must be >= 1");
        let mut s = Self::cl_new();
        let mut i = 0;
        while i + 1 < DEPTH {
            s.nxt_ptr[i] = Some(i + 1);
            i += 1;
        }
        s.free_head = Some(0);
        s.boot = false;
        s
    }

    /// Witness the reservation/read ordering (see module docs).
    /// Requires alloc, insert_after, push_back, count, is_full, and
    /// get_by_index to each have a calling action in this design;
    /// a design calling only a subset should witness the subset it
    /// calls with `Sim::order_before` directly.
    pub fn declare_schedule(sim: &mut Sim, handle: &CompHandle<Self>) {
        let id = handle.id();
        sim.order_before(id, "alloc", id, "insert_after");
        sim.order_before(id, "insert_after", id, "push_back");
        sim.order_before(id, "push_back", id, "count");
        sim.order_before(id, "push_back", id, "is_full");
        sim.order_before(id, "insert_after", id, "get_by_index");
    }
}

#[cl_impl]
impl<
        T: FreshEntry,
        const DEPTH: usize,
        const NUM_THREADS: usize,
        const SUPPORT_SQUASH_AT_IDX: bool,
        const ENABLE_PEEK_PORT: bool,
        const MAX_ALLOCS: usize,
        const MAX_INSERTS: usize,
        const MAX_SQUASHES: usize,
        const MAX_RELEASES: usize,
        const MAX_POPS: usize,
        const MAX_CLEARS: usize,
        const MAX_RESETS: usize,
        const MAX_WRITE_ENTRIES: usize,
        const MAX_PEEK_ADVANCES: usize,
    >
    StorageManager<
        T,
        DEPTH,
        NUM_THREADS,
        SUPPORT_SQUASH_AT_IDX,
        ENABLE_PEEK_PORT,
        MAX_ALLOCS,
        MAX_INSERTS,
        MAX_SQUASHES,
        MAX_RELEASES,
        MAX_POPS,
        MAX_CLEARS,
        MAX_RESETS,
        MAX_WRITE_ENTRIES,
        MAX_PEEK_ADVANCES,
    >
{
    // ---- pure helpers (state reads only) ----

    fn reachable(&self, tid: usize, idx: usize) -> bool {
        let mut curr = self.head[tid];
        let mut steps = 0;
        while steps < DEPTH {
            match curr {
                None => return false,
                Some(c) if c == idx => return true,
                Some(c) => curr = self.nxt_ptr[c],
            }
            steps += 1;
        }
        false
    }

    /// Head entry data, shared by `get_oldest`/`peek_front`.
    fn oldest(&self, tid: usize) -> Option<T> {
        match self.head[tid] {
            None => None,
            Some(idx) => Some(self.data[idx]),
        }
    }

    /// First non-reserved free-list entry, or `None`. Reservation
    /// batches are read via `as_slice()` (entry reads are body-only).
    fn find_free(&self) -> Option<usize> {
        let mut curr = self.free_head;
        let mut steps = 0;
        while steps < DEPTH {
            let idx = curr?;
            let mut reserved = false;
            for req in self.alloc_req.as_slice() {
                if req.idx == idx {
                    reserved = true;
                }
            }
            for req in self.insert_req.as_slice() {
                if req.idx == idx {
                    reserved = true;
                }
            }
            for req in self.push_req.as_slice() {
                if req.idx == idx {
                    reserved = true;
                }
            }
            if !reserved {
                return Some(idx);
            }
            curr = self.nxt_ptr[idx];
            steps += 1;
        }
        None
    }

    // ---- read interfaces (combinational, committed state) ----

    #[callee]
    pub fn get_oldest(&self, tid: usize) -> Option<T> {
        self.oldest(tid)
    }

    #[callee]
    pub fn get_by_index(&self, idx: usize) -> T {
        // Same-cycle visibility of pending alloc/insert data.
        for req in self.alloc_req.as_slice() {
            if req.idx == idx && req.data.is_some() {
                return req.data.unwrap();
            }
        }
        for req in self.insert_req.as_slice() {
            if req.idx == idx && req.data.is_some() {
                return req.data.unwrap();
            }
        }
        self.data[idx]
    }

    #[callee]
    pub fn is_full(&self) -> bool {
        let reserved = self.alloc_req.len() + self.insert_req.len() + self.push_req.len();
        self.free_count <= reserved
    }

    #[callee]
    pub fn is_empty(&self, tid: usize) -> bool {
        self.head[tid].is_none()
    }

    #[callee]
    pub fn head(&self, tid: usize) -> Option<usize> {
        self.head[tid]
    }

    #[callee]
    pub fn next_ptr(&self, idx: usize) -> Option<usize> {
        self.nxt_ptr[idx]
    }

    #[callee]
    pub fn tail(&self, tid: usize) -> Option<usize> {
        self.tail[tid]
    }

    #[callee]
    pub fn free_head(&self) -> Option<usize> {
        self.free_head
    }

    /// FTQ mode only; includes pending alloc/push-back reservations.
    #[callee]
    pub fn count(&self, tid: usize) -> usize {
        assert!(
            !SUPPORT_SQUASH_AT_IDX,
            "count is not available when support_squash_at_idx is true \
             (BPU mode); use count_entries"
        );
        let mut pending = 0;
        for req in self.alloc_req.as_slice() {
            if req.tid == tid {
                pending += 1;
            }
        }
        for req in self.push_req.as_slice() {
            if req.tid == tid {
                pending += 1;
            }
        }
        self.count[tid] + pending
    }

    /// Entry count by list walk (functional: BPU squash logic
    /// consumes this in squash-at-index mode, where `count` is not
    /// maintained).
    #[callee]
    pub fn count_entries(&self, tid: usize) -> usize {
        let mut cnt = 0;
        let mut curr = self.head[tid];
        let mut steps = 0;
        while steps < DEPTH {
            match curr {
                None => break,
                Some(c) => {
                    cnt += 1;
                    curr = self.nxt_ptr[c];
                }
            }
            steps += 1;
        }
        cnt
    }

    #[callee]
    pub fn is_reachable(&self, tid: usize, idx: usize) -> bool {
        self.reachable(tid, idx)
    }

    #[callee]
    pub fn peek_front(&self, tid: usize) -> Option<T> {
        self.oldest(tid)
    }

    /// Request-cursor read: a parked cursor names nothing; a
    /// never-seated cursor names the head.
    #[callee]
    pub fn peek_peek(&self, tid: usize) -> Option<T> {
        if !ENABLE_PEEK_PORT {
            return None;
        }
        let idx = match self.peek_cursor[tid] {
            PeekCursor::Parked => return None,
            PeekCursor::At { idx } => Some(idx),
            PeekCursor::Unseated => self.head[tid],
        }?;
        Some(self.data[idx])
    }

    // ---- write interfaces (buffered; applied at COMMIT) ----

    /// Reserve a free entry at tid's tail; returns its index.
    /// Ready only below the per-cycle cap (derived) and with free
    /// capacity net of alloc/insert/push-back reservations (guard).
    /// Panics if called with no free entry, as in the source.
    #[callee(rdy = self.free_count
                   > self.alloc_req.len() + self.insert_req.len() + self.push_req.len())]
    pub fn alloc(&mut self, tid: usize, data: Option<T>) -> usize {
        let free_idx = match self.find_free() {
            Some(idx) => idx,
            None => panic!("StorageManager: no free entries (depth={DEPTH})"),
        };
        self.alloc_req.push(AllocReq {
            tid,
            idx: free_idx,
            data,
        });
        free_idx
    }

    /// Reserve a free entry and splice it after `anchor`
    /// (`None` anchor inserts at the head). BPU mode only.
    /// Ready only in squash-at-index mode, below the per-cycle cap
    /// (derived), and with free capacity net of reservations.
    #[callee(rdy = SUPPORT_SQUASH_AT_IDX
                   && self.free_count
                   > self.alloc_req.len() + self.insert_req.len() + self.push_req.len())]
    pub fn insert_after(&mut self, tid: usize, anchor: Option<usize>, data: Option<T>) -> usize {
        assert!(
            SUPPORT_SQUASH_AT_IDX,
            "insert_after is only available when support_squash_at_idx is true"
        );
        let free_idx = match self.find_free() {
            Some(idx) => idx,
            None => panic!("StorageManager: no free entries (depth={DEPTH})"),
        };
        self.insert_req.push(InsertReq {
            tid,
            anchor,
            idx: free_idx,
            data,
        });
        free_idx
    }

    /// Allocate at tid's tail without data (write via `write_entry`).
    /// Ready only below the per-cycle cap (derived) and with free
    /// capacity net of reservations (guard), so a readiness-respecting
    /// caller never sees failure; the body still returns `None`
    /// if called with no free entry, preserving the source behavior
    /// for direct callers.
    #[callee(rdy = self.free_count
                   > self.alloc_req.len() + self.insert_req.len() + self.push_req.len())]
    pub fn push_back(&mut self, tid: usize) -> Option<usize> {
        let free_idx = self.find_free()?;
        self.push_req.push(AllocReq {
            tid,
            idx: free_idx,
            data: None,
        });
        Some(free_idx)
    }

    #[callee]
    pub fn release_head(&mut self, tid: usize) {
        self.release_req.push(TidReq { tid });
    }

    /// Free every entry younger than `anchor`. BPU mode only.
    /// A stale in-range anchor is a no-op; an out-of-range anchor
    /// panics at COMMIT, as in the source.
    #[callee(rdy = SUPPORT_SQUASH_AT_IDX)]
    pub fn squash_to(&mut self, tid: usize, anchor: Option<usize>) {
        assert!(
            SUPPORT_SQUASH_AT_IDX,
            "squash_to is only available when support_squash_at_idx is true"
        );
        self.squash_req.push(SquashReq { tid, anchor });
    }

    /// Buffer a reset of one thread, or all threads for `None`.
    #[callee]
    pub fn reset_storage(&mut self, tid: Option<usize>) {
        self.reset_req.push(ResetReq { tid });
    }

    #[callee]
    pub fn write_entry(&mut self, idx: usize, data: T) {
        self.write_req.push(WriteReq { idx, data });
    }

    #[callee]
    pub fn pop_front(&mut self, tid: usize) {
        self.pop_req.push(TidReq { tid });
    }

    #[callee]
    pub fn peek_advance(&mut self, tid: usize) {
        self.peek_advance_req.push(TidReq { tid });
    }

    /// Re-seat the cursor on the head. Idempotent per thread: a
    /// duplicate request in the same cycle is dropped, not stacked.
    #[callee]
    pub fn peek_reset(&mut self, tid: usize) {
        for req in self.peek_reset_req.as_slice() {
            if req.tid == tid {
                return;
            }
        }
        self.peek_reset_req.push(TidReq { tid });
    }

    #[callee]
    pub fn clear(&mut self, tid: usize) {
        self.clear_req.push(TidReq { tid });
    }

    // ---- COMMIT: apply pending batches in the source's fixed order ----

    #[commit]
    pub fn commit(&mut self) {
        if self.boot {
            // First COMMIT after a reset tick: install the initial
            // free list (state defaults cannot spell it generically).
            let mut i = 0;
            while i < DEPTH {
                self.nxt_ptr[i] = if i + 1 < DEPTH { Some(i + 1) } else { None };
                self.data[i] = T::FRESH;
                i += 1;
            }
            let mut t = 0;
            while t < NUM_THREADS {
                self.head[t] = None;
                self.tail[t] = None;
                self.count[t] = 0;
                self.peek_cursor[t] = PeekCursor::Unseated;
                t += 1;
            }
            self.free_head = Some(0);
            self.free_count = DEPTH;
            self.boot = false;
        }
        // The alloc/push/insert/squash batches cross-read each
        // other's requests (squash cancels push-backs, alloc and
        // insert skip each other's reservations), so those four
        // drain up front into fixed arrays. The remaining batches
        // drain directly at their step below; no callee runs during
        // COMMIT, so drain timing is unobservable.
        let mut alloc_reqs = [None; MAX_ALLOCS];
        let mut alloc_count = 0;
        for req in self.alloc_req.drain() {
            alloc_reqs[alloc_count] = Some(req);
            alloc_count += 1;
        }
        let mut push_reqs = [None; MAX_ALLOCS];
        let mut push_count = 0;
        for req in self.push_req.drain() {
            push_reqs[push_count] = Some(req);
            push_count += 1;
        }
        let mut insert_reqs = [None; MAX_INSERTS];
        let mut insert_count = 0;
        for req in self.insert_req.drain() {
            insert_reqs[insert_count] = Some(req);
            insert_count += 1;
        }
        let mut squash_reqs = [None; MAX_SQUASHES];
        let mut squash_count = 0;
        for req in self.squash_req.drain() {
            squash_reqs[squash_count] = Some(req);
            squash_count += 1;
        }

        // Step 0a: cancel pending push-backs for squashed threads.
        let mut si = 0;
        while si < squash_count {
            let squashed_tid = squash_reqs[si].unwrap().tid;
            let mut bi = 0;
            while bi < push_count {
                if push_reqs[bi].is_some() && push_reqs[bi].unwrap().tid == squashed_tid {
                    push_reqs[bi] = None;
                }
                bi += 1;
            }
            si += 1;
        }

        // Step 1: allocs (append at tail).
        let mut i = 0;
        while i < alloc_count {
            let req = alloc_reqs[i].unwrap();
            // An insert may have reserved the free head before this
            // alloc in reservation order; skip insert-reserved entries
            // so the popped entry matches the reservation.
            let mut steps = 0;
            while steps < DEPTH {
                let Some(free_idx) = self.free_head else {
                    break;
                };
                let mut reserved_by_insert = false;
                let mut j = 0;
                while j < insert_count {
                    if insert_reqs[j].unwrap().idx == free_idx {
                        reserved_by_insert = true;
                    }
                    j += 1;
                }
                if !reserved_by_insert {
                    break;
                }
                self.free_head = self.nxt_ptr[free_idx];
                steps += 1;
            }
            assert!(
                Some(req.idx) == self.free_head,
                "alloc: expected free_head={:?}, got {}",
                self.free_head,
                req.idx
            );
            self.free_head = self.nxt_ptr[req.idx];
            self.free_count -= 1;
            if req.data.is_some() {
                self.data[req.idx] = req.data.unwrap();
            }
            self.nxt_ptr[req.idx] = None;
            match self.tail[req.tid] {
                Some(tail) => self.nxt_ptr[tail] = Some(req.idx),
                None => self.head[req.tid] = Some(req.idx),
            }
            self.tail[req.tid] = Some(req.idx);
            if ENABLE_PEEK_PORT && self.peek_cursor[req.tid] == PeekCursor::Parked {
                self.peek_cursor[req.tid] = PeekCursor::At { idx: req.idx };
            }
            if !SUPPORT_SQUASH_AT_IDX {
                self.count[req.tid] += 1;
            }
            i += 1;
        }

        // Step 1b: push-backs (append at tail).
        let mut i = 0;
        while i < push_count {
            if push_reqs[i].is_some() {
                let req = push_reqs[i].unwrap();
                assert!(
                    Some(req.idx) == self.free_head,
                    "push_back: expected free_head={:?}, got {}",
                    self.free_head,
                    req.idx
                );
                self.free_head = self.nxt_ptr[req.idx];
                self.free_count -= 1;
                if req.data.is_some() {
                    self.data[req.idx] = req.data.unwrap();
                }
                self.nxt_ptr[req.idx] = None;
                match self.tail[req.tid] {
                    Some(tail) => self.nxt_ptr[tail] = Some(req.idx),
                    None => self.head[req.tid] = Some(req.idx),
                }
                self.tail[req.tid] = Some(req.idx);
                if ENABLE_PEEK_PORT && self.peek_cursor[req.tid] == PeekCursor::Parked {
                    self.peek_cursor[req.tid] = PeekCursor::At { idx: req.idx };
                }
                if !SUPPORT_SQUASH_AT_IDX {
                    self.count[req.tid] += 1;
                }
            }
            i += 1;
        }

        // Step 2: inserts (splice after anchor; `None` or stale
        // anchor inserts at the head).
        let mut i = 0;
        while i < insert_count {
            let req = insert_reqs[i].unwrap();
            // Entries reserved by later inserts are still in the free
            // chain; skip them so this reservation matches the head.
            let mut j = 0;
            while j < insert_count {
                if j > i && Some(insert_reqs[j].unwrap().idx) == self.free_head {
                    let free_idx = self.free_head.unwrap();
                    self.free_head = self.nxt_ptr[free_idx];
                }
                j += 1;
            }
            // Pop from the free list only if still the head; an alloc
            // processed above may already have skipped past it.
            if self.free_head == Some(req.idx) {
                self.free_head = self.nxt_ptr[req.idx];
            }
            self.free_count -= 1;
            if req.data.is_some() {
                self.data[req.idx] = req.data.unwrap();
            }
            let anchor_ok = match req.anchor {
                Some(anchor) => self.reachable(req.tid, anchor),
                None => false,
            };
            if !anchor_ok {
                self.nxt_ptr[req.idx] = self.head[req.tid];
                self.head[req.tid] = Some(req.idx);
                if self.tail[req.tid].is_none() {
                    self.tail[req.tid] = Some(req.idx);
                }
            } else {
                let anchor = req.anchor.unwrap();
                self.nxt_ptr[req.idx] = self.nxt_ptr[anchor];
                self.nxt_ptr[anchor] = Some(req.idx);
                if self.tail[req.tid] == Some(anchor) {
                    self.tail[req.tid] = Some(req.idx);
                }
            }
            if !SUPPORT_SQUASH_AT_IDX {
                self.count[req.tid] += 1;
            }
            i += 1;
        }

        // Step 2b: write-entries.
        for req in self.write_req.drain() {
            self.data[req.idx] = req.data;
        }

        // Step 3: squashes (free everything younger than the anchor).
        let mut i = 0;
        while i < squash_count {
            let req = squash_reqs[i].unwrap();
            if self.head[req.tid].is_some() && req.anchor.is_some() {
                let anchor = req.anchor.unwrap();
                if anchor >= DEPTH {
                    assert!(
                        self.reachable(req.tid, anchor),
                        "squash_to: anchor_idx={} not reachable from head[{}]={:?}",
                        anchor,
                        req.tid,
                        self.head[req.tid]
                    );
                } else if self.reachable(req.tid, anchor) {
                    let saved_next = self.nxt_ptr[anchor];
                    if saved_next.is_some() {
                        let old_tail = self.tail[req.tid].unwrap();
                        // Count the freed chain for free_count.
                        let mut freed = 0;
                        let mut curr = saved_next;
                        let mut steps = 0;
                        while steps < DEPTH {
                            match curr {
                                None => break,
                                Some(c) => {
                                    freed += 1;
                                    curr = self.nxt_ptr[c];
                                }
                            }
                            steps += 1;
                        }
                        self.tail[req.tid] = Some(anchor);
                        self.nxt_ptr[anchor] = None;
                        self.nxt_ptr[old_tail] = self.free_head;
                        self.free_head = saved_next;
                        self.free_count += freed;
                    }
                }
            }
            i += 1;
        }

        // Step 4: release-heads.
        for req in self.release_req.drain() {
            let tid = req.tid;
            if let Some(old) = self.head[tid] {
                self.head[tid] = self.nxt_ptr[old];
                self.nxt_ptr[old] = self.free_head;
                self.free_head = Some(old);
                self.free_count += 1;
                self.data[old] = T::FRESH;
                if self.head[tid].is_none() {
                    self.tail[tid] = None;
                }
                if !SUPPORT_SQUASH_AT_IDX {
                    self.count[tid] -= 1;
                }
            }
        }

        // Step 5: pop-fronts. The pop is not coupled to the request
        // cursor; a cursor sitting on the popped entry follows it to
        // the new head and suppresses a same-cycle advance.
        let mut pop_reseat = [false; NUM_THREADS];
        for req in self.pop_req.drain() {
            let tid = req.tid;
            if let Some(idx) = self.head[tid] {
                self.head[tid] = self.nxt_ptr[idx];
                if self.head[tid].is_none() {
                    self.tail[tid] = None;
                }
                self.nxt_ptr[idx] = self.free_head;
                self.free_head = Some(idx);
                self.free_count += 1;
                self.data[idx] = T::FRESH;
                if !SUPPORT_SQUASH_AT_IDX {
                    self.count[tid] -= 1;
                }
                let cursor_on_popped = match self.peek_cursor[tid] {
                    PeekCursor::At { idx: cur } => cur == idx,
                    _ => false,
                };
                if ENABLE_PEEK_PORT && cursor_on_popped {
                    self.peek_cursor[tid] = match self.head[tid] {
                        Some(head) => PeekCursor::At { idx: head },
                        None => PeekCursor::Unseated,
                    };
                    pop_reseat[tid] = true;
                }
            }
        }

        // Step 5b: peek-advances.
        if ENABLE_PEEK_PORT {
            for req in self.peek_advance_req.drain() {
                let tid = req.tid;
                if !pop_reseat[tid] {
                    let next = match self.peek_cursor[tid] {
                        PeekCursor::Parked => None,
                        PeekCursor::Unseated => match self.head[tid] {
                            Some(head) => Some(self.nxt_ptr[head]),
                            None => Some(None),
                        },
                        PeekCursor::At { idx: cur } => Some(self.nxt_ptr[cur]),
                    };
                    if let Some(next) = next {
                        self.peek_cursor[tid] = match next {
                            Some(idx) => PeekCursor::At { idx },
                            None => PeekCursor::Parked,
                        };
                    }
                }
            }
        }

        // Step 5c: peek-resets (re-seat on the head).
        if ENABLE_PEEK_PORT {
            for req in self.peek_reset_req.drain() {
                let tid = req.tid;
                self.peek_cursor[tid] = match self.head[tid] {
                    Some(head) => PeekCursor::At { idx: head },
                    None => PeekCursor::Unseated,
                };
            }
        }

        // Step 6: clears (free the whole per-thread list).
        for req in self.clear_req.drain() {
            let tid = req.tid;
            let mut idx = self.head[tid];
            let mut steps = 0;
            while steps < DEPTH {
                let Some(entry) = idx else {
                    break;
                };
                idx = self.nxt_ptr[entry];
                self.nxt_ptr[entry] = self.free_head;
                self.free_head = Some(entry);
                self.free_count += 1;
                self.data[entry] = T::FRESH;
                steps += 1;
            }
            self.head[tid] = None;
            self.tail[tid] = None;
            if !SUPPORT_SQUASH_AT_IDX {
                self.count[tid] = 0;
            }
            if ENABLE_PEEK_PORT {
                self.peek_cursor[tid] = PeekCursor::Unseated;
            }
        }

        // Step 7: resets (one thread, or all for None).
        for req in self.reset_req.drain() {
            let mut t = 0;
            while t < NUM_THREADS {
                if req.tid.is_none() || req.tid.unwrap() == t {
                    let mut curr = self.head[t];
                    let mut steps = 0;
                    while steps < DEPTH {
                        let Some(entry) = curr else {
                            break;
                        };
                        curr = self.nxt_ptr[entry];
                        self.nxt_ptr[entry] = self.free_head;
                        self.free_head = Some(entry);
                        self.free_count += 1;
                        self.data[entry] = T::FRESH;
                        steps += 1;
                    }
                    self.head[t] = None;
                    self.tail[t] = None;
                    if !SUPPORT_SQUASH_AT_IDX {
                        self.count[t] = 0;
                    }
                    if ENABLE_PEEK_PORT {
                        self.peek_cursor[t] = PeekCursor::Unseated;
                    }
                }
                t += 1;
            }
        }
    }
}
