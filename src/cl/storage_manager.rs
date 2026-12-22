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
//! Readiness: mode guards are exact (`insert_after`/`squash_to` are
//! ready only in squash-at-index mode), but per-cycle cap and
//! free-capacity readiness are not reflected in `rdy()`: a Ratchet
//! guard may read state and pending valid/consumed bits, never
//! pending payload, and a batch's occupancy count is payload. The
//! bodies enforce caps and capacity exactly as the source does
//! (panic on alloc/insert overflow, `INVALID` from `push_back`), and
//! `is_full`/`count` report pending reservations combinationally, so
//! a caller that must not over-issue checks those first. Closing
//! this gap needs a Ratchet guard form that can read pending-batch
//! occupancy as control state.
//!
//! Excluded, deliberately: the source's VAND-PAIR instrumentation
//! (`pair_tag`, pair call log, pair snapshot hand-off) is verification
//! apparatus with no functional effect and no in-tree user enabling
//! it, so it is not ported. Debug/trace reads that are part of the
//! interface (`count_entries`, `is_reachable`, `free_head`) are kept.

use ratchet::{cl_component, cl_impl, CompHandle, Pending, Sim};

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

/// A fixed-size batch of pending requests for one operation, capped at
/// `N` per cycle. The callee appends by consume-and-replace; COMMIT
/// applies the batch and clears the count in place.
#[derive(Clone, Copy)]
pub struct Batch<R: Copy, const N: usize> {
    count: usize,
    /// Cycle epoch this batch was accumulated in. COMMIT applies a
    /// batch only in its epoch, then flips the per-batch state epoch;
    /// a stale batch left in the slot is ignored until the next
    /// callee call replaces it. (COMMIT may consume pending slots
    /// but not payload-write them, and the callee is the batch's
    /// unique consumer via consume-and-replace, so clearing is by
    /// epoch, not by writing the slot.)
    epoch: bool,
    reqs: [Option<R>; N],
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
    use super::{AllocReq, Batch, InsertReq, INVALID};

    /// A fresh default entry (the source entry factory).
    pub fn fresh<T: super::FreshEntry>() -> T {
        T::FRESH
    }

    /// First non-reserved free-list entry, or `INVALID`. Reservation
    /// batches are passed by value: pure helpers may not read pending
    /// storage, so the callee peeks its batches at the call site.
    pub fn find_free<T: Copy, const D: usize, const A: usize, const I: usize>(
        free_head: i32,
        nxt_ptr: [i32; D],
        alloc: Batch<AllocReq<T>, A>,
        insert: Batch<InsertReq<T>, I>,
        push: Batch<AllocReq<T>, A>,
    ) -> i32 {
        let mut curr = free_head;
        let mut steps = 0;
        while steps < D {
            if curr == INVALID {
                return INVALID;
            }
            let mut reserved = false;
            let mut i = 0;
            while i < alloc.count {
                if alloc.reqs[i].unwrap().idx == curr {
                    reserved = true;
                }
                i += 1;
            }
            let mut i = 0;
            while i < insert.count {
                if insert.reqs[i].unwrap().idx == curr {
                    reserved = true;
                }
                i += 1;
            }
            let mut i = 0;
            while i < push.count {
                if push.reqs[i].unwrap().idx == curr {
                    reserved = true;
                }
                i += 1;
            }
            if !reserved {
                return curr;
            }
            curr = nxt_ptr[curr as usize];
            steps += 1;
        }
        INVALID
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
    /// Per-batch applied-epoch toggles (see `Batch::epoch`).
    #[state(default = false)]
    pub state_alloc_epoch: bool,
    #[state(default = false)]
    pub state_push_epoch: bool,
    #[state(default = false)]
    pub state_insert_epoch: bool,
    #[state(default = false)]
    pub state_write_epoch: bool,
    #[state(default = false)]
    pub state_squash_epoch: bool,
    #[state(default = false)]
    pub state_release_epoch: bool,
    #[state(default = false)]
    pub state_pop_epoch: bool,
    #[state(default = false)]
    pub state_clear_epoch: bool,
    #[state(default = false)]
    pub state_reset_epoch: bool,
    #[state(default = false)]
    pub state_peek_advance_epoch: bool,
    #[state(default = false)]
    pub state_peek_reset_epoch: bool,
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
    pub alloc_req: Pending<Batch<AllocReq<T>, MAX_ALLOCS>>,
    #[pending]
    pub push_req: Pending<Batch<AllocReq<T>, MAX_ALLOCS>>,
    #[pending]
    pub insert_req: Pending<Batch<InsertReq<T>, MAX_INSERTS>>,
    #[pending(vis = bypass)]
    pub write_req: Pending<Batch<WriteReq<T>, MAX_WRITE_ENTRIES>>,
    #[pending(vis = bypass)]
    pub squash_req: Pending<Batch<SquashReq, MAX_SQUASHES>>,
    #[pending(vis = bypass)]
    pub release_req: Pending<Batch<TidReq, MAX_RELEASES>>,
    #[pending(vis = bypass)]
    pub pop_req: Pending<Batch<TidReq, MAX_POPS>>,
    #[pending(vis = bypass)]
    pub clear_req: Pending<Batch<TidReq, MAX_CLEARS>>,
    #[pending(vis = bypass)]
    pub reset_req: Pending<Batch<ResetReq, MAX_RESETS>>,
    #[pending(vis = bypass)]
    pub peek_advance_req: Pending<Batch<TidReq, MAX_PEEK_ADVANCES>>,
    #[pending(vis = bypass)]
    pub peek_reset_req: Pending<Batch<TidReq, MAX_PEEK_ADVANCES>>,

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
        if self.alloc_req.valid() && self.alloc_req.peek().epoch == self.state_alloc_epoch {
            let batch = self.alloc_req.peek();
            let mut i = 0;
            while i < batch.count {
                let req = batch.reqs[i].unwrap();
                if req.idx == idx && req.data.is_some() {
                    return req.data.unwrap();
                }
                i += 1;
            }
        }
        if self.insert_req.valid() && self.insert_req.peek().epoch == self.state_insert_epoch {
            let batch = self.insert_req.peek();
            let mut i = 0;
            while i < batch.count {
                let req = batch.reqs[i].unwrap();
                if req.idx == idx && req.data.is_some() {
                    return req.data.unwrap();
                }
                i += 1;
            }
        }
        self.state_data[idx as usize]
    }

    #[callee]
    pub fn is_full(&self) -> bool {
        let mut reserved = 0;
        if self.alloc_req.valid() && self.alloc_req.peek().epoch == self.state_alloc_epoch {
            reserved += self.alloc_req.peek().count;
        }
        if self.insert_req.valid() && self.insert_req.peek().epoch == self.state_insert_epoch {
            reserved += self.insert_req.peek().count;
        }
        if self.push_req.valid() && self.push_req.peek().epoch == self.state_push_epoch {
            reserved += self.push_req.peek().count;
        }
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
        if self.alloc_req.valid() && self.alloc_req.peek().epoch == self.state_alloc_epoch {
            let batch = self.alloc_req.peek();
            let mut i = 0;
            while i < batch.count {
                if batch.reqs[i].unwrap().tid == tid {
                    pending += 1;
                }
                i += 1;
            }
        }
        if self.push_req.valid() && self.push_req.peek().epoch == self.state_push_epoch {
            let batch = self.push_req.peek();
            let mut i = 0;
            while i < batch.count {
                if batch.reqs[i].unwrap().tid == tid {
                    pending += 1;
                }
                i += 1;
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
    /// Panics if no free entry or the per-cycle cap is reached.
    #[callee]
    pub fn alloc(&mut self, tid: usize, data: Option<T>) -> i32 {
        let free_idx = pure::find_free(
            self.state_free_head,
            self.state_nxt_ptr,
            if self.alloc_req.valid() && self.alloc_req.peek().epoch == self.state_alloc_epoch {
                self.alloc_req.peek()
            } else {
                Batch {
                    count: 0,
                    epoch: false,
                    reqs: [None; MAX_ALLOCS],
                }
            },
            if self.insert_req.valid() && self.insert_req.peek().epoch == self.state_insert_epoch {
                self.insert_req.peek()
            } else {
                Batch {
                    count: 0,
                    epoch: false,
                    reqs: [None; MAX_INSERTS],
                }
            },
            if self.push_req.valid() && self.push_req.peek().epoch == self.state_push_epoch {
                self.push_req.peek()
            } else {
                Batch {
                    count: 0,
                    epoch: false,
                    reqs: [None; MAX_ALLOCS],
                }
            },
        );
        assert!(
            free_idx != INVALID,
            "StorageManager: no free entries (depth={DEPTH})"
        );
        let old_batch = self.alloc_req.try_consume();
        let mut batch = old_batch.unwrap_or(Batch {
            count: 0,
            epoch: false,
            reqs: [None; MAX_ALLOCS],
        });
        if batch.epoch != self.state_alloc_epoch {
            batch = Batch {
                count: 0,
                epoch: self.state_alloc_epoch,
                reqs: [None; MAX_ALLOCS],
            };
        }
        assert!(
            batch.count < MAX_ALLOCS,
            "StorageManager: alloc buffer full (max_allocs_per_cycle={MAX_ALLOCS})"
        );
        batch.reqs[batch.count] = Some(AllocReq {
            tid,
            idx: free_idx,
            data,
        });
        batch.count += 1;
        self.alloc_req.set(batch);
        free_idx
    }

    /// Reserve a free entry and splice it after `anchor`
    /// (`INVALID` anchor inserts at the head). BPU mode only.
    #[callee(rdy = SUPPORT_SQUASH_AT_IDX)]
    pub fn insert_after(&mut self, tid: usize, anchor: i32, data: Option<T>) -> i32 {
        assert!(
            SUPPORT_SQUASH_AT_IDX,
            "insert_after is only available when support_squash_at_idx is true"
        );
        let free_idx = pure::find_free(
            self.state_free_head,
            self.state_nxt_ptr,
            if self.alloc_req.valid() && self.alloc_req.peek().epoch == self.state_alloc_epoch {
                self.alloc_req.peek()
            } else {
                Batch {
                    count: 0,
                    epoch: false,
                    reqs: [None; MAX_ALLOCS],
                }
            },
            if self.insert_req.valid() && self.insert_req.peek().epoch == self.state_insert_epoch {
                self.insert_req.peek()
            } else {
                Batch {
                    count: 0,
                    epoch: false,
                    reqs: [None; MAX_INSERTS],
                }
            },
            if self.push_req.valid() && self.push_req.peek().epoch == self.state_push_epoch {
                self.push_req.peek()
            } else {
                Batch {
                    count: 0,
                    epoch: false,
                    reqs: [None; MAX_ALLOCS],
                }
            },
        );
        assert!(
            free_idx != INVALID,
            "StorageManager: no free entries (depth={DEPTH})"
        );
        let old_batch = self.insert_req.try_consume();
        let mut batch = old_batch.unwrap_or(Batch {
            count: 0,
            epoch: false,
            reqs: [None; MAX_INSERTS],
        });
        if batch.epoch != self.state_insert_epoch {
            batch = Batch {
                count: 0,
                epoch: self.state_insert_epoch,
                reqs: [None; MAX_INSERTS],
            };
        }
        assert!(
            batch.count < MAX_INSERTS,
            "StorageManager: insert buffer full (max_inserts_per_cycle={MAX_INSERTS})"
        );
        batch.reqs[batch.count] = Some(InsertReq {
            tid,
            anchor,
            idx: free_idx,
            data,
        });
        batch.count += 1;
        self.insert_req.set(batch);
        free_idx
    }

    /// Allocate at tid's tail without data (write via `write_entry`).
    /// Returns `INVALID` if no free entry or the cap is reached.
    #[callee]
    pub fn push_back(&mut self, tid: usize) -> i32 {
        let free_idx = pure::find_free(
            self.state_free_head,
            self.state_nxt_ptr,
            if self.alloc_req.valid() && self.alloc_req.peek().epoch == self.state_alloc_epoch {
                self.alloc_req.peek()
            } else {
                Batch {
                    count: 0,
                    epoch: false,
                    reqs: [None; MAX_ALLOCS],
                }
            },
            if self.insert_req.valid() && self.insert_req.peek().epoch == self.state_insert_epoch {
                self.insert_req.peek()
            } else {
                Batch {
                    count: 0,
                    epoch: false,
                    reqs: [None; MAX_INSERTS],
                }
            },
            if self.push_req.valid() && self.push_req.peek().epoch == self.state_push_epoch {
                self.push_req.peek()
            } else {
                Batch {
                    count: 0,
                    epoch: false,
                    reqs: [None; MAX_ALLOCS],
                }
            },
        );
        if free_idx == INVALID {
            return INVALID;
        }
        let old_batch = self.push_req.try_consume();
        let mut batch = old_batch.unwrap_or(Batch {
            count: 0,
            epoch: false,
            reqs: [None; MAX_ALLOCS],
        });
        if batch.epoch != self.state_push_epoch {
            batch = Batch {
                count: 0,
                epoch: self.state_push_epoch,
                reqs: [None; MAX_ALLOCS],
            };
        }
        if batch.count >= MAX_ALLOCS {
            self.push_req.set(batch);
            return INVALID;
        }
        batch.reqs[batch.count] = Some(AllocReq {
            tid,
            idx: free_idx,
            data: None,
        });
        batch.count += 1;
        self.push_req.set(batch);
        free_idx
    }

    #[callee]
    pub fn release_head(&mut self, tid: usize) {
        let old_batch = self.release_req.try_consume();
        let mut batch = old_batch.unwrap_or(Batch {
            count: 0,
            epoch: false,
            reqs: [None; MAX_RELEASES],
        });
        if batch.epoch != self.state_release_epoch {
            batch = Batch {
                count: 0,
                epoch: self.state_release_epoch,
                reqs: [None; MAX_RELEASES],
            };
        }
        assert!(
            batch.count < MAX_RELEASES,
            "StorageManager: release_head buffer full (max_releases_per_cycle={MAX_RELEASES})"
        );
        batch.reqs[batch.count] = Some(TidReq { tid });
        batch.count += 1;
        self.release_req.set(batch);
    }

    /// Free every entry younger than `anchor`. BPU mode only.
    /// A stale in-range anchor is a no-op; an out-of-range anchor
    /// panics at COMMIT, as in the source.
    #[callee(rdy = SUPPORT_SQUASH_AT_IDX)]
    pub fn squash_to(&mut self, tid: usize, anchor: i32) {
        assert!(
            SUPPORT_SQUASH_AT_IDX,
            "squash_to is only available when support_squash_at_idx is true"
        );
        let old_batch = self.squash_req.try_consume();
        let mut batch = old_batch.unwrap_or(Batch {
            count: 0,
            epoch: false,
            reqs: [None; MAX_SQUASHES],
        });
        if batch.epoch != self.state_squash_epoch {
            batch = Batch {
                count: 0,
                epoch: self.state_squash_epoch,
                reqs: [None; MAX_SQUASHES],
            };
        }
        assert!(
            batch.count < MAX_SQUASHES,
            "StorageManager: squash buffer full (max_squashes_per_cycle={MAX_SQUASHES})"
        );
        batch.reqs[batch.count] = Some(SquashReq { tid, anchor });
        batch.count += 1;
        self.squash_req.set(batch);
    }

    /// Buffer a reset of one thread, or all threads for `None`.
    #[callee]
    pub fn reset_storage(&mut self, tid: Option<usize>) {
        let old_batch = self.reset_req.try_consume();
        let mut batch = old_batch.unwrap_or(Batch {
            count: 0,
            epoch: false,
            reqs: [None; MAX_RESETS],
        });
        if batch.epoch != self.state_reset_epoch {
            batch = Batch {
                count: 0,
                epoch: self.state_reset_epoch,
                reqs: [None; MAX_RESETS],
            };
        }
        assert!(
            batch.count < MAX_RESETS,
            "StorageManager: reset buffer full (max_resets_per_cycle={MAX_RESETS})"
        );
        batch.reqs[batch.count] = Some(ResetReq { tid });
        batch.count += 1;
        self.reset_req.set(batch);
    }

    #[callee]
    pub fn write_entry(&mut self, idx: i32, data: T) {
        let old_batch = self.write_req.try_consume();
        let mut batch = old_batch.unwrap_or(Batch {
            count: 0,
            epoch: false,
            reqs: [None; MAX_WRITE_ENTRIES],
        });
        if batch.epoch != self.state_write_epoch {
            batch = Batch {
                count: 0,
                epoch: self.state_write_epoch,
                reqs: [None; MAX_WRITE_ENTRIES],
            };
        }
        assert!(
            batch.count < MAX_WRITE_ENTRIES,
            "StorageManager: write_entry buffer full (max {MAX_WRITE_ENTRIES} per cycle)"
        );
        batch.reqs[batch.count] = Some(WriteReq { idx, data });
        batch.count += 1;
        self.write_req.set(batch);
    }

    #[callee]
    pub fn pop_front(&mut self, tid: usize) {
        let old_batch = self.pop_req.try_consume();
        let mut batch = old_batch.unwrap_or(Batch {
            count: 0,
            epoch: false,
            reqs: [None; MAX_POPS],
        });
        if batch.epoch != self.state_pop_epoch {
            batch = Batch {
                count: 0,
                epoch: self.state_pop_epoch,
                reqs: [None; MAX_POPS],
            };
        }
        assert!(
            batch.count < MAX_POPS,
            "StorageManager: pop buffer full (max_pops_per_cycle={MAX_POPS})"
        );
        batch.reqs[batch.count] = Some(TidReq { tid });
        batch.count += 1;
        self.pop_req.set(batch);
    }

    #[callee]
    pub fn peek_advance(&mut self, tid: usize) {
        let old_batch = self.peek_advance_req.try_consume();
        let mut batch = old_batch.unwrap_or(Batch {
            count: 0,
            epoch: false,
            reqs: [None; MAX_PEEK_ADVANCES],
        });
        if batch.epoch != self.state_peek_advance_epoch {
            batch = Batch {
                count: 0,
                epoch: self.state_peek_advance_epoch,
                reqs: [None; MAX_PEEK_ADVANCES],
            };
        }
        assert!(
            batch.count < MAX_PEEK_ADVANCES,
            "StorageManager: peek-advance buffer full (max_peek_advances={MAX_PEEK_ADVANCES})"
        );
        batch.reqs[batch.count] = Some(TidReq { tid });
        batch.count += 1;
        self.peek_advance_req.set(batch);
    }

    /// Re-seat the cursor on the head. Idempotent per thread: a
    /// duplicate request in the same cycle is dropped, not stacked.
    #[callee]
    pub fn peek_reset(&mut self, tid: usize) {
        let old_batch = self.peek_reset_req.try_consume();
        let mut batch = old_batch.unwrap_or(Batch {
            count: 0,
            epoch: false,
            reqs: [None; MAX_PEEK_ADVANCES],
        });
        if batch.epoch != self.state_peek_reset_epoch {
            batch = Batch {
                count: 0,
                epoch: self.state_peek_reset_epoch,
                reqs: [None; MAX_PEEK_ADVANCES],
            };
        }
        let mut i = 0;
        while i < batch.count {
            if batch.reqs[i].unwrap().tid == tid {
                self.peek_reset_req.set(batch);
                return;
            }
            i += 1;
        }
        assert!(
            batch.count < MAX_PEEK_ADVANCES,
            "StorageManager: peek-reset buffer full (max_peek_advances={MAX_PEEK_ADVANCES})"
        );
        batch.reqs[batch.count] = Some(TidReq { tid });
        batch.count += 1;
        self.peek_reset_req.set(batch);
    }

    #[callee]
    pub fn clear(&mut self, tid: usize) {
        let old_batch = self.clear_req.try_consume();
        let mut batch = old_batch.unwrap_or(Batch {
            count: 0,
            epoch: false,
            reqs: [None; MAX_CLEARS],
        });
        if batch.epoch != self.state_clear_epoch {
            batch = Batch {
                count: 0,
                epoch: self.state_clear_epoch,
                reqs: [None; MAX_CLEARS],
            };
        }
        assert!(
            batch.count < MAX_CLEARS,
            "StorageManager: clear buffer full (max_clears_per_cycle={MAX_CLEARS})"
        );
        batch.reqs[batch.count] = Some(TidReq { tid });
        batch.count += 1;
        self.clear_req.set(batch);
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
        let alloc_batch =
            if self.alloc_req.valid() && self.alloc_req.peek().epoch == self.state_alloc_epoch {
                self.alloc_req.peek()
            } else {
                Batch {
                    count: 0,
                    epoch: false,
                    reqs: [None; MAX_ALLOCS],
                }
            };
        let mut push_batch =
            if self.push_req.valid() && self.push_req.peek().epoch == self.state_push_epoch {
                self.push_req.peek()
            } else {
                Batch {
                    count: 0,
                    epoch: false,
                    reqs: [None; MAX_ALLOCS],
                }
            };
        let insert_batch =
            if self.insert_req.valid() && self.insert_req.peek().epoch == self.state_insert_epoch {
                self.insert_req.peek()
            } else {
                Batch {
                    count: 0,
                    epoch: false,
                    reqs: [None; MAX_INSERTS],
                }
            };
        let write_batch =
            if self.write_req.valid() && self.write_req.peek().epoch == self.state_write_epoch {
                self.write_req.peek()
            } else {
                Batch {
                    count: 0,
                    epoch: false,
                    reqs: [None; MAX_WRITE_ENTRIES],
                }
            };
        let squash_batch =
            if self.squash_req.valid() && self.squash_req.peek().epoch == self.state_squash_epoch {
                self.squash_req.peek()
            } else {
                Batch {
                    count: 0,
                    epoch: false,
                    reqs: [None; MAX_SQUASHES],
                }
            };
        let release_batch = if self.release_req.valid()
            && self.release_req.peek().epoch == self.state_release_epoch
        {
            self.release_req.peek()
        } else {
            Batch {
                count: 0,
                epoch: false,
                reqs: [None; MAX_RELEASES],
            }
        };
        let pop_batch = if self.pop_req.valid() && self.pop_req.peek().epoch == self.state_pop_epoch
        {
            self.pop_req.peek()
        } else {
            Batch {
                count: 0,
                epoch: false,
                reqs: [None; MAX_POPS],
            }
        };
        let peek_advance_batch = if self.peek_advance_req.valid()
            && self.peek_advance_req.peek().epoch == self.state_peek_advance_epoch
        {
            self.peek_advance_req.peek()
        } else {
            Batch {
                count: 0,
                epoch: false,
                reqs: [None; MAX_PEEK_ADVANCES],
            }
        };
        let peek_reset_batch = if self.peek_reset_req.valid()
            && self.peek_reset_req.peek().epoch == self.state_peek_reset_epoch
        {
            self.peek_reset_req.peek()
        } else {
            Batch {
                count: 0,
                epoch: false,
                reqs: [None; MAX_PEEK_ADVANCES],
            }
        };
        let clear_batch =
            if self.clear_req.valid() && self.clear_req.peek().epoch == self.state_clear_epoch {
                self.clear_req.peek()
            } else {
                Batch {
                    count: 0,
                    epoch: false,
                    reqs: [None; MAX_CLEARS],
                }
            };
        let reset_batch =
            if self.reset_req.valid() && self.reset_req.peek().epoch == self.state_reset_epoch {
                self.reset_req.peek()
            } else {
                Batch {
                    count: 0,
                    epoch: false,
                    reqs: [None; MAX_RESETS],
                }
            };

        // Step 0a: cancel pending push-backs for squashed threads.
        let mut si = 0;
        while si < squash_batch.count {
            let squashed_tid = squash_batch.reqs[si].unwrap().tid;
            let mut bi = 0;
            while bi < push_batch.count {
                if push_batch.reqs[bi].is_some() && push_batch.reqs[bi].unwrap().tid == squashed_tid
                {
                    push_batch.reqs[bi] = None;
                }
                bi += 1;
            }
            si += 1;
        }

        // Step 1: allocs (append at tail).
        let mut i = 0;
        while i < alloc_batch.count {
            let req = alloc_batch.reqs[i].unwrap();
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
                while j < insert_batch.count {
                    if insert_batch.reqs[j].unwrap().idx == self.state_free_head {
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
        while i < push_batch.count {
            if push_batch.reqs[i].is_some() {
                let req = push_batch.reqs[i].unwrap();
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
        while i < insert_batch.count {
            let req = insert_batch.reqs[i].unwrap();
            // Entries reserved by later inserts are still in the free
            // chain; skip them so this reservation matches the head.
            let mut j = 0;
            while j < insert_batch.count {
                if j > i && insert_batch.reqs[j].unwrap().idx == self.state_free_head {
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
        while i < write_batch.count {
            let req = write_batch.reqs[i].unwrap();
            self.state_data[req.idx as usize] = req.data;
            i += 1;
        }

        // Step 3: squashes (free everything younger than the anchor).
        let mut i = 0;
        while i < squash_batch.count {
            let req = squash_batch.reqs[i].unwrap();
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
        while i < release_batch.count {
            let tid = release_batch.reqs[i].unwrap().tid;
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
        while i < pop_batch.count {
            let tid = pop_batch.reqs[i].unwrap().tid;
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
            while i < peek_advance_batch.count {
                let tid = peek_advance_batch.reqs[i].unwrap().tid;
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
            while i < peek_reset_batch.count {
                let tid = peek_reset_batch.reqs[i].unwrap().tid;
                self.state_peek_head[tid] = self.state_head[tid];
                self.state_peek_parked[tid] = false;
                i += 1;
            }
        }

        // Step 6: clears (free the whole per-thread list).
        let mut i = 0;
        while i < clear_batch.count {
            let tid = clear_batch.reqs[i].unwrap().tid;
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
        while i < reset_batch.count {
            let req = reset_batch.reqs[i].unwrap();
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

        // Mark the applied batches stale by flipping their epochs;
        // the slots keep the old batch until the next callee call
        // replaces it (see Batch::epoch).
        if self.alloc_req.valid() && self.alloc_req.peek().epoch == self.state_alloc_epoch {
            self.state_alloc_epoch = !self.state_alloc_epoch;
        }
        if self.insert_req.valid() && self.insert_req.peek().epoch == self.state_insert_epoch {
            self.state_insert_epoch = !self.state_insert_epoch;
        }
        if self.push_req.valid() && self.push_req.peek().epoch == self.state_push_epoch {
            self.state_push_epoch = !self.state_push_epoch;
        }
        if self.release_req.valid() && self.release_req.peek().epoch == self.state_release_epoch {
            self.state_release_epoch = !self.state_release_epoch;
        }
        if self.squash_req.valid() && self.squash_req.peek().epoch == self.state_squash_epoch {
            self.state_squash_epoch = !self.state_squash_epoch;
        }
        if self.reset_req.valid() && self.reset_req.peek().epoch == self.state_reset_epoch {
            self.state_reset_epoch = !self.state_reset_epoch;
        }
        if self.write_req.valid() && self.write_req.peek().epoch == self.state_write_epoch {
            self.state_write_epoch = !self.state_write_epoch;
        }
        if self.pop_req.valid() && self.pop_req.peek().epoch == self.state_pop_epoch {
            self.state_pop_epoch = !self.state_pop_epoch;
        }
        if self.peek_advance_req.valid()
            && self.peek_advance_req.peek().epoch == self.state_peek_advance_epoch
        {
            self.state_peek_advance_epoch = !self.state_peek_advance_epoch;
        }
        if self.peek_reset_req.valid()
            && self.peek_reset_req.peek().epoch == self.state_peek_reset_epoch
        {
            self.state_peek_reset_epoch = !self.state_peek_reset_epoch;
        }
        if self.clear_req.valid() && self.clear_req.peek().epoch == self.state_clear_epoch {
            self.state_clear_epoch = !self.state_clear_epoch;
        }
    }
}
