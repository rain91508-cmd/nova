//! StorageManager: fixed-depth linked-list storage with per-thread
//! head/tail pointers, converted from `storage_manager_cl.py`
//! (`StorageManagerCfg` + `StorageManagerCL`).
//!
//! A global free list and one singly-linked list per thread share the
//! `state_nxt_ptr` link array; list membership determines ownership, so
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
//! two mode booleans, and every per-cycle cap are const generics, the
//! payload is a generic `T: FreshEntry` (the trait's `FRESH` const is
//! the entry factory's fresh entry), and `StorageManagerCfg` is kept
//! as a plain
//! config record that `construct` checks against the const generics.
//! Both modes are implemented: squash-at-index (insert/squash, count
//! not maintained) and FTQ mode (count maintained), with or without
//! the request-cursor peek port.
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
//! (`state_free_count > alloc.len() + insert.len() + push.len()`).
//! `try_call` is therefore `None` exactly at cap or capacity
//! exhaustion, with no side effects; mode guards remain exact too
//! (`insert_after`/`squash_to` ready only in squash-at-index mode).
//! Bodies keep the source's defensive behavior for direct callers
//! that bypass readiness (panic on alloc/insert overflow,
//! `INVALID` from `push_back`), and `is_full`/`count` report
//! pending reservations combinationally.
//!
//! Excluded, deliberately: the source's VAND-PAIR instrumentation
//! (`pair_tag`, pair call log, pair snapshot hand-off) is verification
//! apparatus with no functional effect and no in-tree user enabling
//! it, so it is not ported. Debug/trace reads that are part of the
//! interface (`count_entries`, `is_reachable`, `free_head`) are kept.

use ratchet::{cl_component, cl_impl, CompHandle, PendingBatch, Sim};

/// Sentinel for empty linked-list pointers, as in the source.
pub const INVALID: i32 = -1;

/// Configuration record mirroring the source `StorageManagerCfg`.
/// The authoritative values are the const generics on
/// [`StorageManager`]; `construct` asserts this record matches them,
/// so a call site states its configuration in both forms and cannot
/// silently drift.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StorageManagerCfg {
    pub depth: usize,
    pub num_threads: usize,
    pub support_squash_at_idx: bool,
    pub max_allocs_per_cycle: usize,
    pub max_inserts_per_cycle: usize,
    pub max_squashes_per_cycle: usize,
    pub max_releases_per_cycle: usize,
    pub max_pops_per_cycle: usize,
    pub max_clears_per_cycle: usize,
    pub max_resets_per_cycle: usize,
    pub max_write_entries_per_cycle: usize,
    pub enable_peek_port: bool,
    pub max_peek_advances: usize,
}

impl Default for StorageManagerCfg {
    fn default() -> Self {
        StorageManagerCfg {
            depth: 8,
            num_threads: 1,
            support_squash_at_idx: true,
            max_allocs_per_cycle: 1,
            max_inserts_per_cycle: 1,
            max_squashes_per_cycle: 1,
            max_releases_per_cycle: 1,
            max_pops_per_cycle: 1,
            max_clears_per_cycle: 1,
            max_resets_per_cycle: 1,
            max_write_entries_per_cycle: 1,
            enable_peek_port: false,
            max_peek_advances: 1,
        }
    }
}

/// One pending alloc/push-back request. `idx` is reserved at call time.
#[derive(Clone, Copy)]
pub struct AllocReq<T: Copy> {
    tid: usize,
    idx: i32,
    data: Option<T>,
}

/// One pending insert-after request. `idx` is reserved at call time.
#[derive(Clone, Copy)]
pub struct InsertReq<T: Copy> {
    tid: usize,
    anchor: i32,
    idx: i32,
    data: Option<T>,
}

/// One pending write-entry request.
#[derive(Clone, Copy)]
pub struct WriteReq<T: Copy> {
    idx: i32,
    data: T,
}

/// One pending squash-to request.
#[derive(Clone, Copy)]
pub struct SquashReq {
    tid: usize,
    anchor: i32,
}

/// One pending per-thread request (release/pop/clear/peek ops).
#[derive(Clone, Copy)]
pub struct TidReq {
    tid: usize,
}

/// One pending reset request; `None` resets all threads.
#[derive(Clone, Copy)]
pub struct ResetReq {
    tid: Option<usize>,
}

/// Payload fresh-entry value: the source entry factory, as a const.
/// Payload types implement this with their default entry; primitive
/// integer/bool payloads are covered below.
pub trait FreshEntry: Copy + 'static {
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

#[ratchet::cl_pure]
pub mod pure {
    /// A fresh default entry (the source entry factory).
    pub fn fresh<T: super::FreshEntry>() -> T {
        T::FRESH
    }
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
    /// Payload SRAM. Fresh entries are `T::default()`.
    #[state(default = [T::FRESH; DEPTH])]
    pub state_data: [T; DEPTH],
    /// Link SRAM, shared by per-thread lists and the free list.
    /// Reset value is all-INVALID; `construct` and the first COMMIT
    /// after a reset tick install the initial free-list links
    /// (0 -> 1 -> ... -> DEPTH-1), which no state default can spell
    /// for generic DEPTH.
    #[state(default = [INVALID; DEPTH])]
    pub state_nxt_ptr: [i32; DEPTH],
    /// True only between a reset tick and the next COMMIT, which
    /// installs the initial free list. Construction clears it.
    #[state(default = true)]
    pub state_boot: bool,
    #[state(default = [INVALID; NUM_THREADS])]
    pub state_head: [i32; NUM_THREADS],
    #[state(default = [INVALID; NUM_THREADS])]
    pub state_tail: [i32; NUM_THREADS],
    /// Entry count per thread; maintained only when
    /// `SUPPORT_SQUASH_AT_IDX` is false (FTQ mode).
    #[state(default = [0; NUM_THREADS])]
    pub state_count: [usize; NUM_THREADS],
    #[state(default = 0)]
    pub state_free_head: i32,
    #[state(default = DEPTH)]
    pub state_free_count: usize,
    /// Request-cursor (peek port) position per thread.
    #[state(default = [INVALID; NUM_THREADS])]
    pub state_peek_head: [i32; NUM_THREADS],
    /// Cursor parked past the tail: names nothing, distinct from
    /// never-seated (`INVALID` and not parked), which names the head.
    #[state(default = [false; NUM_THREADS])]
    pub state_peek_parked: [bool; NUM_THREADS],

    #[pending]
    pub alloc_req: PendingBatch<AllocReq<T>, MAX_ALLOCS>,
    #[pending]
    pub push_req: PendingBatch<AllocReq<T>, MAX_ALLOCS>,
    #[pending]
    pub insert_req: PendingBatch<InsertReq<T>, MAX_INSERTS>,
    #[pending(vis = bypass)]
    pub write_req: PendingBatch<WriteReq<T>, MAX_WRITE_ENTRIES>,
    #[pending(vis = bypass)]
    pub squash_req: PendingBatch<SquashReq, MAX_SQUASHES>,
    #[pending(vis = bypass)]
    pub release_req: PendingBatch<TidReq, MAX_RELEASES>,
    #[pending(vis = bypass)]
    pub pop_req: PendingBatch<TidReq, MAX_POPS>,
    #[pending(vis = bypass)]
    pub clear_req: PendingBatch<TidReq, MAX_CLEARS>,
    #[pending(vis = bypass)]
    pub reset_req: PendingBatch<ResetReq, MAX_RESETS>,
    #[pending(vis = bypass)]
    pub peek_advance_req: PendingBatch<TidReq, MAX_PEEK_ADVANCES>,
    #[pending(vis = bypass)]
    pub peek_reset_req: PendingBatch<TidReq, MAX_PEEK_ADVANCES>,

    /// Configuration record, checked against the const generics.
    pub cfg: StorageManagerCfg,
}

/// Source-name alias.
pub type StorageManagerCL<
    T,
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
> = StorageManager<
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
>;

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
    pub fn construct(cfg: StorageManagerCfg) -> Self {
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
        assert_eq!(cfg.depth, DEPTH, "cfg.depth must match DEPTH");
        assert_eq!(
            cfg.num_threads, NUM_THREADS,
            "cfg.num_threads must match NUM_THREADS"
        );
        assert_eq!(
            cfg.support_squash_at_idx, SUPPORT_SQUASH_AT_IDX,
            "cfg.support_squash_at_idx must match SUPPORT_SQUASH_AT_IDX"
        );
        assert_eq!(
            cfg.enable_peek_port, ENABLE_PEEK_PORT,
            "cfg.enable_peek_port must match ENABLE_PEEK_PORT"
        );
        assert_eq!(cfg.max_allocs_per_cycle, MAX_ALLOCS);
        assert_eq!(cfg.max_inserts_per_cycle, MAX_INSERTS);
        assert_eq!(cfg.max_squashes_per_cycle, MAX_SQUASHES);
        assert_eq!(cfg.max_releases_per_cycle, MAX_RELEASES);
        assert_eq!(cfg.max_pops_per_cycle, MAX_POPS);
        assert_eq!(cfg.max_clears_per_cycle, MAX_CLEARS);
        assert_eq!(cfg.max_resets_per_cycle, MAX_RESETS);
        assert_eq!(cfg.max_write_entries_per_cycle, MAX_WRITE_ENTRIES);
        assert_eq!(cfg.max_peek_advances, MAX_PEEK_ADVANCES);
        let mut s = Self::cl_new(cfg);
        let mut i = 0;
        while i + 1 < DEPTH {
            s.state_nxt_ptr[i] = (i + 1) as i32;
            i += 1;
        }
        s.state_boot = false;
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

    fn reachable(&self, tid: usize, idx: i32) -> bool {
        let mut curr = self.state_head[tid];
        let mut steps = 0;
        while steps < DEPTH {
            if curr == INVALID {
                return false;
            }
            if curr == idx {
                return true;
            }
            curr = self.state_nxt_ptr[curr as usize];
            steps += 1;
        }
        false
    }

    /// First non-reserved free-list entry, or `INVALID`. Reservation
    /// batches are read via `as_slice()` (entry reads are body-only).
    fn find_free(&self) -> i32 {
        let mut curr = self.state_free_head;
        let mut steps = 0;
        while steps < DEPTH {
            if curr == INVALID {
                return INVALID;
            }
            let mut reserved = false;
            for req in self.alloc_req.as_slice() {
                if req.idx == curr {
                    reserved = true;
                }
            }
            for req in self.insert_req.as_slice() {
                if req.idx == curr {
                    reserved = true;
                }
            }
            for req in self.push_req.as_slice() {
                if req.idx == curr {
                    reserved = true;
                }
            }
            if !reserved {
                return curr;
            }
            curr = self.state_nxt_ptr[curr as usize];
            steps += 1;
        }
        INVALID
    }

    // ---- read interfaces (combinational, committed state) ----

    #[callee]
    pub fn get_oldest(&self, tid: usize) -> Option<T> {
        let idx = self.state_head[tid];
        if idx == INVALID {
            None
        } else {
            Some(self.state_data[idx as usize])
        }
    }

    #[callee]
    pub fn get_by_index(&self, idx: i32) -> T {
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
        self.state_data[idx as usize]
    }

    #[callee]
    pub fn is_full(&self) -> bool {
        let reserved = self.alloc_req.len() + self.insert_req.len() + self.push_req.len();
        self.state_free_count <= reserved
    }

    #[callee]
    pub fn is_empty(&self, tid: usize) -> bool {
        self.state_head[tid] == INVALID
    }

    #[callee]
    pub fn head(&self, tid: usize) -> i32 {
        self.state_head[tid]
    }

    #[callee]
    pub fn next_ptr(&self, idx: i32) -> i32 {
        self.state_nxt_ptr[idx as usize]
    }

    #[callee]
    pub fn tail(&self, tid: usize) -> i32 {
        self.state_tail[tid]
    }

    #[callee]
    pub fn free_head(&self) -> i32 {
        self.state_free_head
    }

    #[callee]
    pub fn depth(&self) -> usize {
        DEPTH
    }

    /// FTQ mode only; includes pending alloc/push-back reservations.
    #[callee]
    pub fn count(&self, tid: usize) -> usize {
        assert!(
            !SUPPORT_SQUASH_AT_IDX,
            "count is not available when support_squash_at_idx is true \
             (BPU mode); use count_entries for debug/trace"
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
        self.state_count[tid] + pending
    }

    /// Debug/trace entry count by list walk.
    #[callee]
    pub fn count_entries(&self, tid: usize) -> usize {
        let mut cnt = 0;
        let mut curr = self.state_head[tid];
        let mut steps = 0;
        while steps < DEPTH {
            if curr == INVALID {
                break;
            }
            cnt += 1;
            curr = self.state_nxt_ptr[curr as usize];
            steps += 1;
        }
        cnt
    }

    #[callee]
    pub fn is_reachable(&self, tid: usize, idx: i32) -> bool {
        self.reachable(tid, idx)
    }

    #[callee]
    pub fn peek_front(&self, tid: usize) -> Option<T> {
        let idx = self.state_head[tid];
        if idx == INVALID {
            None
        } else {
            Some(self.state_data[idx as usize])
        }
    }

    /// Request-cursor read: a parked cursor names nothing; a
    /// never-seated cursor names the head.
    #[callee]
    pub fn peek_peek(&self, tid: usize) -> Option<T> {
        if !ENABLE_PEEK_PORT {
            return None;
        }
        if self.state_peek_parked[tid] {
            return None;
        }
        let mut idx = self.state_peek_head[tid];
        if idx == INVALID {
            idx = self.state_head[tid];
            if idx == INVALID {
                return None;
            }
        }
        Some(self.state_data[idx as usize])
    }

    // ---- write interfaces (buffered; applied at COMMIT) ----

    /// Reserve a free entry at tid's tail; returns its index.
    /// Ready only below the per-cycle cap (derived) and with free
    /// capacity net of alloc/insert/push-back reservations (guard).
    /// Panics if called with no free entry, as in the source.
    #[callee(rdy = self.alloc_req.len() < MAX_ALLOCS
                   && self.state_free_count
                   > self.alloc_req.len() + self.insert_req.len() + self.push_req.len())]
    pub fn alloc(&mut self, tid: usize, data: Option<T>) -> i32 {
        let free_idx = self.find_free();
        assert!(
            free_idx != INVALID,
            "StorageManager: no free entries (depth={DEPTH})"
        );
        self.alloc_req.push(AllocReq {
            tid,
            idx: free_idx,
            data,
        });
        free_idx
    }

    /// Reserve a free entry and splice it after `anchor`
    /// (`INVALID` anchor inserts at the head). BPU mode only.
    /// Ready only in squash-at-index mode, below the per-cycle cap
    /// (derived), and with free capacity net of reservations.
    #[callee(rdy = SUPPORT_SQUASH_AT_IDX
                   && self.insert_req.len() < MAX_INSERTS
                   && self.state_free_count
                   > self.alloc_req.len() + self.insert_req.len() + self.push_req.len())]
    pub fn insert_after(&mut self, tid: usize, anchor: i32, data: Option<T>) -> i32 {
        assert!(
            SUPPORT_SQUASH_AT_IDX,
            "insert_after is only available when support_squash_at_idx is true"
        );
        let free_idx = self.find_free();
        assert!(
            free_idx != INVALID,
            "StorageManager: no free entries (depth={DEPTH})"
        );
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
    /// caller never sees failure; the body still returns `INVALID`
    /// if called with no free entry, preserving the source behavior
    /// for direct callers.
    #[callee(rdy = self.push_req.len() < MAX_ALLOCS
                   && self.state_free_count
                   > self.alloc_req.len() + self.insert_req.len() + self.push_req.len())]
    pub fn push_back(&mut self, tid: usize) -> i32 {
        let free_idx = self.find_free();
        if free_idx == INVALID {
            return INVALID;
        }
        self.push_req.push(AllocReq {
            tid,
            idx: free_idx,
            data: None,
        });
        free_idx
    }

    #[callee(rdy = self.release_req.len() < MAX_RELEASES)]
    pub fn release_head(&mut self, tid: usize) {
        self.release_req.push(TidReq { tid });
    }

    /// Free every entry younger than `anchor`. BPU mode only.
    /// A stale in-range anchor is a no-op; an out-of-range anchor
    /// panics at COMMIT, as in the source.
    #[callee(rdy = SUPPORT_SQUASH_AT_IDX && self.squash_req.len() < MAX_SQUASHES)]
    pub fn squash_to(&mut self, tid: usize, anchor: i32) {
        assert!(
            SUPPORT_SQUASH_AT_IDX,
            "squash_to is only available when support_squash_at_idx is true"
        );
        self.squash_req.push(SquashReq { tid, anchor });
    }

    /// Buffer a reset of one thread, or all threads for `None`.
    #[callee(rdy = self.reset_req.len() < MAX_RESETS)]
    pub fn reset_storage(&mut self, tid: Option<usize>) {
        self.reset_req.push(ResetReq { tid });
    }

    #[callee(rdy = self.write_req.len() < MAX_WRITE_ENTRIES)]
    pub fn write_entry(&mut self, idx: i32, data: T) {
        self.write_req.push(WriteReq { idx, data });
    }

    #[callee(rdy = self.pop_req.len() < MAX_POPS)]
    pub fn pop_front(&mut self, tid: usize) {
        self.pop_req.push(TidReq { tid });
    }

    #[callee(rdy = self.peek_advance_req.len() < MAX_PEEK_ADVANCES)]
    pub fn peek_advance(&mut self, tid: usize) {
        self.peek_advance_req.push(TidReq { tid });
    }

    /// Re-seat the cursor on the head. Idempotent per thread: a
    /// duplicate request in the same cycle is dropped, not stacked.
    #[callee(rdy = self.peek_reset_req.len() < MAX_PEEK_ADVANCES)]
    pub fn peek_reset(&mut self, tid: usize) {
        for req in self.peek_reset_req.as_slice() {
            if req.tid == tid {
                return;
            }
        }
        self.peek_reset_req.push(TidReq { tid });
    }

    #[callee(rdy = self.clear_req.len() < MAX_CLEARS)]
    pub fn clear(&mut self, tid: usize) {
        self.clear_req.push(TidReq { tid });
    }

    // ---- COMMIT: apply pending batches in the source's fixed order ----

    #[commit]
    pub fn up_commit(&mut self) {
        if self.state_boot {
            // First COMMIT after a reset tick: install the initial
            // free list (state defaults cannot spell it generically).
            let mut i = 0;
            while i < DEPTH {
                self.state_nxt_ptr[i] = if i + 1 < DEPTH {
                    (i + 1) as i32
                } else {
                    INVALID
                };
                self.state_data[i] = pure::fresh::<T>();
                i += 1;
            }
            let mut t = 0;
            while t < NUM_THREADS {
                self.state_head[t] = INVALID;
                self.state_tail[t] = INVALID;
                self.state_count[t] = 0;
                self.state_peek_head[t] = INVALID;
                self.state_peek_parked[t] = false;
                t += 1;
            }
            self.state_free_head = 0;
            self.state_free_count = DEPTH;
            self.state_boot = false;
        }
        // Drain every batch up front into fixed arrays; the steps
        // below apply them in the source's fixed order and cross-read
        // each other's requests (squash cancels push-backs, alloc and
        // insert skip each other's reservations).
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
        let mut write_reqs = [None; MAX_WRITE_ENTRIES];
        let mut write_count = 0;
        for req in self.write_req.drain() {
            write_reqs[write_count] = Some(req);
            write_count += 1;
        }
        let mut squash_reqs = [None; MAX_SQUASHES];
        let mut squash_count = 0;
        for req in self.squash_req.drain() {
            squash_reqs[squash_count] = Some(req);
            squash_count += 1;
        }
        let mut release_reqs = [None; MAX_RELEASES];
        let mut release_count = 0;
        for req in self.release_req.drain() {
            release_reqs[release_count] = Some(req);
            release_count += 1;
        }
        let mut pop_reqs = [None; MAX_POPS];
        let mut pop_count = 0;
        for req in self.pop_req.drain() {
            pop_reqs[pop_count] = Some(req);
            pop_count += 1;
        }
        let mut peek_advance_reqs = [None; MAX_PEEK_ADVANCES];
        let mut peek_advance_count = 0;
        for req in self.peek_advance_req.drain() {
            peek_advance_reqs[peek_advance_count] = Some(req);
            peek_advance_count += 1;
        }
        let mut peek_reset_reqs = [None; MAX_PEEK_ADVANCES];
        let mut peek_reset_count = 0;
        for req in self.peek_reset_req.drain() {
            peek_reset_reqs[peek_reset_count] = Some(req);
            peek_reset_count += 1;
        }
        let mut clear_reqs = [None; MAX_CLEARS];
        let mut clear_count = 0;
        for req in self.clear_req.drain() {
            clear_reqs[clear_count] = Some(req);
            clear_count += 1;
        }
        let mut reset_reqs = [None; MAX_RESETS];
        let mut reset_count = 0;
        for req in self.reset_req.drain() {
            reset_reqs[reset_count] = Some(req);
            reset_count += 1;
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
                if self.state_free_head == INVALID {
                    break;
                }
                let mut reserved_by_insert = false;
                let mut j = 0;
                while j < insert_count {
                    if insert_reqs[j].unwrap().idx == self.state_free_head {
                        reserved_by_insert = true;
                    }
                    j += 1;
                }
                if !reserved_by_insert {
                    break;
                }
                self.state_free_head = self.state_nxt_ptr[self.state_free_head as usize];
                steps += 1;
            }
            assert!(
                req.idx == self.state_free_head,
                "alloc: expected free_head={}, got {}",
                self.state_free_head,
                req.idx
            );
            self.state_free_head = self.state_nxt_ptr[req.idx as usize];
            self.state_free_count -= 1;
            if req.data.is_some() {
                self.state_data[req.idx as usize] = req.data.unwrap();
            }
            self.state_nxt_ptr[req.idx as usize] = INVALID;
            if self.state_head[req.tid] != INVALID {
                let tail = self.state_tail[req.tid];
                self.state_nxt_ptr[tail as usize] = req.idx;
            } else {
                self.state_head[req.tid] = req.idx;
            }
            self.state_tail[req.tid] = req.idx;
            if ENABLE_PEEK_PORT && self.state_peek_parked[req.tid] {
                self.state_peek_head[req.tid] = req.idx;
                self.state_peek_parked[req.tid] = false;
            }
            if !SUPPORT_SQUASH_AT_IDX {
                self.state_count[req.tid] += 1;
            }
            i += 1;
        }

        // Step 1b: push-backs (append at tail).
        let mut i = 0;
        while i < push_count {
            if push_reqs[i].is_some() {
                let req = push_reqs[i].unwrap();
                assert!(
                    req.idx == self.state_free_head,
                    "push_back: expected free_head={}, got {}",
                    self.state_free_head,
                    req.idx
                );
                self.state_free_head = self.state_nxt_ptr[req.idx as usize];
                self.state_free_count -= 1;
                if req.data.is_some() {
                    self.state_data[req.idx as usize] = req.data.unwrap();
                }
                self.state_nxt_ptr[req.idx as usize] = INVALID;
                if self.state_head[req.tid] != INVALID {
                    let tail = self.state_tail[req.tid];
                    self.state_nxt_ptr[tail as usize] = req.idx;
                } else {
                    self.state_head[req.tid] = req.idx;
                }
                self.state_tail[req.tid] = req.idx;
                if ENABLE_PEEK_PORT && self.state_peek_parked[req.tid] {
                    self.state_peek_head[req.tid] = req.idx;
                    self.state_peek_parked[req.tid] = false;
                }
                if !SUPPORT_SQUASH_AT_IDX {
                    self.state_count[req.tid] += 1;
                }
            }
            i += 1;
        }

        // Step 2: inserts (splice after anchor; tolerant anchor
        // inserts at the head).
        let mut i = 0;
        while i < insert_count {
            let req = insert_reqs[i].unwrap();
            // Entries reserved by later inserts are still in the free
            // chain; skip them so this reservation matches the head.
            let mut j = 0;
            while j < insert_count {
                if j > i && insert_reqs[j].unwrap().idx == self.state_free_head {
                    self.state_free_head = self.state_nxt_ptr[self.state_free_head as usize];
                }
                j += 1;
            }
            // Pop from the free list only if still the head; an alloc
            // processed above may already have skipped past it.
            if self.state_free_head == req.idx {
                self.state_free_head = self.state_nxt_ptr[req.idx as usize];
            }
            self.state_free_count -= 1;
            if req.data.is_some() {
                self.state_data[req.idx as usize] = req.data.unwrap();
            }
            let mut anchor_ok = false;
            if req.anchor != INVALID && self.state_head[req.tid] != INVALID {
                let mut curr = self.state_head[req.tid];
                let mut steps = 0;
                while steps < DEPTH {
                    if curr == INVALID {
                        break;
                    }
                    if curr == req.anchor {
                        anchor_ok = true;
                        break;
                    }
                    curr = self.state_nxt_ptr[curr as usize];
                    steps += 1;
                }
            }
            if !anchor_ok {
                let old_head = self.state_head[req.tid];
                self.state_nxt_ptr[req.idx as usize] = old_head;
                self.state_head[req.tid] = req.idx;
                if self.state_tail[req.tid] == INVALID {
                    self.state_tail[req.tid] = req.idx;
                }
            } else {
                let old_next = self.state_nxt_ptr[req.anchor as usize];
                self.state_nxt_ptr[req.idx as usize] = old_next;
                self.state_nxt_ptr[req.anchor as usize] = req.idx;
                if self.state_tail[req.tid] == req.anchor {
                    self.state_tail[req.tid] = req.idx;
                }
            }
            if !SUPPORT_SQUASH_AT_IDX {
                self.state_count[req.tid] += 1;
            }
            i += 1;
        }

        // Step 2b: write-entries.
        let mut i = 0;
        while i < write_count {
            let req = write_reqs[i].unwrap();
            self.state_data[req.idx as usize] = req.data;
            i += 1;
        }

        // Step 3: squashes (free everything younger than the anchor).
        let mut i = 0;
        while i < squash_count {
            let req = squash_reqs[i].unwrap();
            if self.state_head[req.tid] != INVALID && req.anchor != INVALID {
                if req.anchor < 0 || req.anchor >= DEPTH as i32 {
                    assert!(
                        self.reachable(req.tid, req.anchor),
                        "squash_to: anchor_idx={} not reachable from head[{}]={}",
                        req.anchor,
                        req.tid,
                        self.state_head[req.tid]
                    );
                } else if self.reachable(req.tid, req.anchor) {
                    let saved_next = self.state_nxt_ptr[req.anchor as usize];
                    if saved_next != INVALID {
                        let old_tail = self.state_tail[req.tid];
                        // Count the freed chain for free_count.
                        let mut freed = 0;
                        let mut curr = saved_next;
                        let mut steps = 0;
                        while steps < DEPTH {
                            if curr == INVALID {
                                break;
                            }
                            freed += 1;
                            curr = self.state_nxt_ptr[curr as usize];
                            steps += 1;
                        }
                        self.state_tail[req.tid] = req.anchor;
                        self.state_nxt_ptr[req.anchor as usize] = INVALID;
                        self.state_nxt_ptr[old_tail as usize] = self.state_free_head;
                        self.state_free_head = saved_next;
                        self.state_free_count += freed;
                    }
                }
            }
            i += 1;
        }

        // Step 4: release-heads.
        let mut i = 0;
        while i < release_count {
            let tid = release_reqs[i].unwrap().tid;
            if self.state_head[tid] != INVALID {
                let old = self.state_head[tid];
                self.state_head[tid] = self.state_nxt_ptr[old as usize];
                self.state_nxt_ptr[old as usize] = self.state_free_head;
                self.state_free_head = old;
                self.state_free_count += 1;
                self.state_data[old as usize] = pure::fresh::<T>();
                if self.state_head[tid] == INVALID {
                    self.state_tail[tid] = INVALID;
                }
                if !SUPPORT_SQUASH_AT_IDX {
                    self.state_count[tid] -= 1;
                }
            }
            i += 1;
        }

        // Step 5: pop-fronts. The pop is not coupled to the request
        // cursor; a cursor sitting on the popped entry follows it to
        // the new head and suppresses a same-cycle advance.
        let mut pop_reseat = [false; NUM_THREADS];
        let mut i = 0;
        while i < pop_count {
            let tid = pop_reqs[i].unwrap().tid;
            if self.state_head[tid] != INVALID {
                let idx = self.state_head[tid];
                self.state_head[tid] = self.state_nxt_ptr[idx as usize];
                if self.state_head[tid] == INVALID {
                    self.state_tail[tid] = INVALID;
                }
                self.state_nxt_ptr[idx as usize] = self.state_free_head;
                self.state_free_head = idx;
                self.state_free_count += 1;
                self.state_data[idx as usize] = pure::fresh::<T>();
                if !SUPPORT_SQUASH_AT_IDX {
                    self.state_count[tid] -= 1;
                }
                if ENABLE_PEEK_PORT && self.state_peek_head[tid] == idx {
                    self.state_peek_head[tid] = self.state_head[tid];
                    self.state_peek_parked[tid] = false;
                    pop_reseat[tid] = true;
                }
            }
            i += 1;
        }

        // Step 5b: peek-advances.
        if ENABLE_PEEK_PORT {
            let mut i = 0;
            while i < peek_advance_count {
                let tid = peek_advance_reqs[i].unwrap().tid;
                if !pop_reseat[tid] && !self.state_peek_parked[tid] {
                    if self.state_peek_head[tid] == INVALID {
                        let h = self.state_head[tid];
                        if h != INVALID {
                            self.state_peek_head[tid] = self.state_nxt_ptr[h as usize];
                        }
                    } else {
                        let cur = self.state_peek_head[tid];
                        self.state_peek_head[tid] = self.state_nxt_ptr[cur as usize];
                    }
                    if self.state_peek_head[tid] == INVALID {
                        self.state_peek_parked[tid] = true;
                    }
                }
                i += 1;
            }
        }

        // Step 5c: peek-resets (re-seat on the head).
        if ENABLE_PEEK_PORT {
            let mut i = 0;
            while i < peek_reset_count {
                let tid = peek_reset_reqs[i].unwrap().tid;
                self.state_peek_head[tid] = self.state_head[tid];
                self.state_peek_parked[tid] = false;
                i += 1;
            }
        }

        // Step 6: clears (free the whole per-thread list).
        let mut i = 0;
        while i < clear_count {
            let tid = clear_reqs[i].unwrap().tid;
            let mut idx = self.state_head[tid];
            let mut steps = 0;
            while steps < DEPTH {
                if idx == INVALID {
                    break;
                }
                let next_idx = self.state_nxt_ptr[idx as usize];
                self.state_nxt_ptr[idx as usize] = self.state_free_head;
                self.state_free_head = idx;
                self.state_free_count += 1;
                self.state_data[idx as usize] = pure::fresh::<T>();
                idx = next_idx;
                steps += 1;
            }
            self.state_head[tid] = INVALID;
            self.state_tail[tid] = INVALID;
            if !SUPPORT_SQUASH_AT_IDX {
                self.state_count[tid] = 0;
            }
            if ENABLE_PEEK_PORT {
                self.state_peek_head[tid] = INVALID;
                self.state_peek_parked[tid] = false;
            }
            i += 1;
        }

        // Step 7: resets (one thread, or all for None).
        let mut i = 0;
        while i < reset_count {
            let req = reset_reqs[i].unwrap();
            let mut t = 0;
            while t < NUM_THREADS {
                if req.tid.is_none() || req.tid.unwrap() == t {
                    let mut curr = self.state_head[t];
                    let mut steps = 0;
                    while steps < DEPTH {
                        if curr == INVALID {
                            break;
                        }
                        let next_curr = self.state_nxt_ptr[curr as usize];
                        self.state_nxt_ptr[curr as usize] = self.state_free_head;
                        self.state_free_head = curr;
                        self.state_free_count += 1;
                        self.state_data[curr as usize] = pure::fresh::<T>();
                        curr = next_curr;
                        steps += 1;
                    }
                    self.state_head[t] = INVALID;
                    self.state_tail[t] = INVALID;
                    if !SUPPORT_SQUASH_AT_IDX {
                        self.state_count[t] = 0;
                    }
                    if ENABLE_PEEK_PORT {
                        self.state_peek_head[t] = INVALID;
                        self.state_peek_parked[t] = false;
                    }
                }
                t += 1;
            }
            i += 1;
        }
    }
}
