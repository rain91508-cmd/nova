//! Block-level tests for StorageManager, converted from the source
//! `o3-block-tests/StorageManager/` suite (33 tests, same names).
//!
//! Cycle mapping: calls the source makes between `sim_tick()`s are
//! made inside one `cycle(...)` closure here; the buffered requests
//! apply at the COMMIT starting the next cycle, where the source's
//! post-tick reads land. Same-cycle groupings (two allocs, alloc +
//! insert, push-back + write-entry, duplicate peek-reset) stay in one
//! closure, so per-cycle caps and reservation behavior are exercised
//! as written.

use nova::cl::storage_manager::{FreshEntry, StorageManager};
use ratchet::{bind, Caller, ClTrace, CompHandle, ExternalId, Sim};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct Entry {
    valid: bool,
    tid: u64,
    ghr: u64,
}

impl FreshEntry for Entry {
    const FRESH: Self = Entry {
        valid: false,
        tid: 0,
        ghr: 0,
    };
}

fn entry(ghr: u64) -> Entry {
    Entry {
        valid: true,
        tid: 0,
        ghr,
    }
}

fn entry_tid(tid: u64, ghr: u64) -> Entry {
    Entry {
        valid: true,
        tid,
        ghr,
    }
}

/// Caller handles for every StorageManager interface.
#[derive(Clone)]
struct Io {
    alloc: Caller<(usize, Option<Entry>), usize>,
    insert_after: Caller<(usize, Option<usize>, Option<Entry>), usize>,
    push_back: Caller<usize, Option<usize>>,
    release_head: Caller<usize, ()>,
    squash_to: Caller<(usize, Option<usize>), ()>,
    reset_storage: Caller<Option<usize>, ()>,
    write_entry: Caller<(usize, Entry), ()>,
    pop_front: Caller<usize, ()>,
    peek_advance: Caller<usize, ()>,
    peek_reset: Caller<usize, ()>,
    clear: Caller<usize, ()>,
    get_oldest: Caller<usize, Option<Entry>>,
    get_by_index: Caller<usize, Entry>,
    is_full: Caller<(), bool>,
    is_empty: Caller<usize, bool>,
    head: Caller<usize, Option<usize>>,
    next_ptr: Caller<usize, Option<usize>>,
    tail: Caller<usize, Option<usize>>,
    free_head: Caller<(), Option<usize>>,
    count: Caller<usize, usize>,
    count_entries: Caller<usize, usize>,
    is_reachable: Caller<(usize, usize), bool>,
    peek_front: Caller<usize, Option<Entry>>,
    peek_peek: Caller<usize, Option<Entry>>,
}

impl Io {
    fn alloc(&self, tid: usize, data: Option<Entry>) -> usize {
        self.alloc.call((tid, data))
    }
    fn insert_after(&self, tid: usize, anchor: Option<usize>, data: Option<Entry>) -> usize {
        self.insert_after.call((tid, anchor, data))
    }
    fn push_back(&self, tid: usize) -> Option<usize> {
        self.push_back.call(tid)
    }
    fn release_head(&self, tid: usize) {
        self.release_head.call(tid)
    }
    fn squash_to(&self, tid: usize, anchor: Option<usize>) {
        self.squash_to.call((tid, anchor))
    }
    fn reset_storage(&self, tid: Option<usize>) {
        self.reset_storage.call(tid)
    }
    fn write_entry(&self, idx: usize, data: Entry) {
        self.write_entry.call((idx, data))
    }
    fn pop_front(&self, tid: usize) {
        self.pop_front.call(tid)
    }
    fn pop_front_rdy(&self) -> bool {
        self.pop_front.rdy()
    }
    fn peek_advance(&self, tid: usize) {
        self.peek_advance.call(tid)
    }
    fn peek_reset(&self, tid: usize) {
        // Duplicate re-seat in one cycle: readiness falls once the
        // one-deep buffer holds a request, and the duplicate is
        // dropped — the source drops it in the method body.
        let _ = self.peek_reset.try_call(tid);
    }
    fn clear(&self, tid: usize) {
        self.clear.call(tid)
    }
    fn get_oldest(&self, tid: usize) -> Option<Entry> {
        self.get_oldest.call(tid)
    }
    fn get_by_index(&self, idx: usize) -> Entry {
        self.get_by_index.call(idx)
    }
    fn is_full(&self) -> bool {
        self.is_full.call(())
    }
    fn is_empty(&self, tid: usize) -> bool {
        self.is_empty.call(tid)
    }
    fn head(&self, tid: usize) -> Option<usize> {
        self.head.call(tid)
    }
    fn next_ptr(&self, idx: usize) -> Option<usize> {
        self.next_ptr.call(idx)
    }
    fn tail(&self, tid: usize) -> Option<usize> {
        self.tail.call(tid)
    }
    fn free_head(&self) -> Option<usize> {
        self.free_head.call(())
    }
    fn count(&self, tid: usize) -> usize {
        self.count.call(tid)
    }
    fn count_entries(&self, tid: usize) -> usize {
        self.count_entries.call(tid)
    }
    fn is_reachable(&self, tid: usize, idx: usize) -> bool {
        self.is_reachable.call((tid, idx))
    }
    fn peek_front(&self, tid: usize) -> Option<Entry> {
        self.peek_front.call(tid)
    }
    fn peek_peek(&self, tid: usize) -> Option<Entry> {
        self.peek_peek.call(tid)
    }
}

type Sm<
    const D: usize,
    const NT: usize,
    const SQUASH: bool,
    const PEEK: bool,
    const ALLOCS: usize,
    const INSERTS: usize,
    const SQUASHES: usize,
    const RELEASES: usize,
    const POPS: usize,
    const CLEARS: usize,
    const RESETS: usize,
    const WRITES: usize,
    const PEEK_ADV: usize,
> = StorageManager<
    Entry,
    D,
    NT,
    SQUASH,
    PEEK,
    ALLOCS,
    INSERTS,
    SQUASHES,
    RELEASES,
    POPS,
    CLEARS,
    RESETS,
    WRITES,
    PEEK_ADV,
>;

#[allow(dead_code)]
struct Harness<
    const D: usize,
    const NT: usize,
    const SQUASH: bool,
    const PEEK: bool,
    const ALLOCS: usize,
    const INSERTS: usize,
    const SQUASHES: usize,
    const RELEASES: usize,
    const POPS: usize,
    const CLEARS: usize,
    const RESETS: usize,
    const WRITES: usize,
    const PEEK_ADV: usize,
> {
    sim: Sim,
    handle: CompHandle<
        Sm<
            D,
            NT,
            SQUASH,
            PEEK,
            ALLOCS,
            INSERTS,
            SQUASHES,
            RELEASES,
            POPS,
            CLEARS,
            RESETS,
            WRITES,
            PEEK_ADV,
        >,
    >,
    io: Io,
    externals: Vec<ExternalId>,
}

impl<
        const D: usize,
        const NT: usize,
        const SQUASH: bool,
        const PEEK: bool,
        const ALLOCS: usize,
        const INSERTS: usize,
        const SQUASHES: usize,
        const RELEASES: usize,
        const POPS: usize,
        const CLEARS: usize,
        const RESETS: usize,
        const WRITES: usize,
        const PEEK_ADV: usize,
    >
    Harness<
        D,
        NT,
        SQUASH,
        PEEK,
        ALLOCS,
        INSERTS,
        SQUASHES,
        RELEASES,
        POPS,
        CLEARS,
        RESETS,
        WRITES,
        PEEK_ADV,
    >
{
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let handle = sim.add_named(
            "sm",
            Sm::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::construct(),
        );
        type S<
            const D: usize,
            const NT: usize,
            const SQUASH: bool,
            const PEEK: bool,
            const ALLOCS: usize,
            const INSERTS: usize,
            const SQUASHES: usize,
            const RELEASES: usize,
            const POPS: usize,
            const CLEARS: usize,
            const RESETS: usize,
            const WRITES: usize,
            const PEEK_ADV: usize,
        > = Sm<
            D,
            NT,
            SQUASH,
            PEEK,
            ALLOCS,
            INSERTS,
            SQUASHES,
            RELEASES,
            POPS,
            CLEARS,
            RESETS,
            WRITES,
            PEEK_ADV,
        >;
        let mut io = Io {
            alloc: Caller::unbound(),
            insert_after: Caller::unbound(),
            push_back: Caller::unbound(),
            release_head: Caller::unbound(),
            squash_to: Caller::unbound(),
            reset_storage: Caller::unbound(),
            write_entry: Caller::unbound(),
            pop_front: Caller::unbound(),
            peek_advance: Caller::unbound(),
            peek_reset: Caller::unbound(),
            clear: Caller::unbound(),
            get_oldest: Caller::unbound(),
            get_by_index: Caller::unbound(),
            is_full: Caller::unbound(),
            is_empty: Caller::unbound(),
            head: Caller::unbound(),
            next_ptr: Caller::unbound(),
            tail: Caller::unbound(),
            free_head: Caller::unbound(),
            count: Caller::unbound(),
            count_entries: Caller::unbound(),
            is_reachable: Caller::unbound(),
            peek_front: Caller::unbound(),
            peek_peek: Caller::unbound(),
        };
        bind(
            &mut io.alloc,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::alloc_ref(),
        );
        bind(
            &mut io.insert_after,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::insert_after_ref(),
        );
        bind(
            &mut io.push_back,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::push_back_ref(),
        );
        bind(
            &mut io.release_head,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::release_head_ref(),
        );
        bind(
            &mut io.squash_to,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::squash_to_ref(),
        );
        bind(
            &mut io.reset_storage,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::reset_storage_ref(),
        );
        bind(
            &mut io.write_entry,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::write_entry_ref(),
        );
        bind(
            &mut io.pop_front,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::pop_front_ref(),
        );
        bind(
            &mut io.peek_advance,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::peek_advance_ref(),
        );
        bind(
            &mut io.peek_reset,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::peek_reset_ref(),
        );
        bind(
            &mut io.clear,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::clear_ref(),
        );
        bind(
            &mut io.get_oldest,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::get_oldest_ref(),
        );
        bind(
            &mut io.get_by_index,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::get_by_index_ref(),
        );
        bind(
            &mut io.is_full,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::is_full_ref(),
        );
        bind(
            &mut io.is_empty,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::is_empty_ref(),
        );
        bind(
            &mut io.head,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::head_ref(),
        );
        bind(
            &mut io.next_ptr,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::next_ptr_ref(),
        );
        bind(
            &mut io.tail,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::tail_ref(),
        );
        bind(
            &mut io.free_head,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::free_head_ref(),
        );
        bind(
            &mut io.count,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::count_ref(),
        );
        bind(
            &mut io.count_entries,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::count_entries_ref(),
        );
        bind(
            &mut io.is_reachable,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::is_reachable_ref(),
        );
        bind(
            &mut io.peek_front,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::peek_front_ref(),
        );
        bind(
            &mut io.peek_peek,
            &handle,
            S::<
                D,
                NT,
                SQUASH,
                PEEK,
                ALLOCS,
                INSERTS,
                SQUASHES,
                RELEASES,
                POPS,
                CLEARS,
                RESETS,
                WRITES,
                PEEK_ADV,
            >::peek_peek_ref(),
        );
        let externals = vec![
            sim.declare_external(&io.alloc),
            sim.declare_external(&io.insert_after),
            sim.declare_external(&io.push_back),
            sim.declare_external(&io.release_head),
            sim.declare_external(&io.squash_to),
            sim.declare_external(&io.reset_storage),
            sim.declare_external(&io.write_entry),
            sim.declare_external(&io.pop_front),
            sim.declare_external(&io.peek_advance),
            sim.declare_external(&io.peek_reset),
            sim.declare_external(&io.clear),
            sim.declare_external(&io.get_oldest),
            sim.declare_external(&io.get_by_index),
            sim.declare_external(&io.is_full),
            sim.declare_external(&io.is_empty),
            sim.declare_external(&io.head),
            sim.declare_external(&io.next_ptr),
            sim.declare_external(&io.tail),
            sim.declare_external(&io.free_head),
            sim.declare_external(&io.count),
            sim.declare_external(&io.count_entries),
            sim.declare_external(&io.is_reachable),
            sim.declare_external(&io.peek_front),
            sim.declare_external(&io.peek_peek),
        ];
        S::<
            D,
            NT,
            SQUASH,
            PEEK,
            ALLOCS,
            INSERTS,
            SQUASHES,
            RELEASES,
            POPS,
            CLEARS,
            RESETS,
            WRITES,
            PEEK_ADV,
        >::declare_schedule(&mut sim, &handle);
        sim.elaborate().expect("elaborate StorageManager");
        Harness {
            sim,
            handle,
            io,
            externals,
        }
    }

    /// One cycle: COMMIT applies last cycle's buffered requests,
    /// then the closure issues this cycle's calls in order.
    fn cycle(&mut self, f: impl FnOnce(&Io)) {
        let io = self.io.clone();
        let mut f = Some(f);
        self.sim.tick_with(|| {
            if let Some(f) = f.take() {
                f(&io);
            }
        });
    }

    fn tick(&mut self) {
        self.sim.tick();
    }

    fn tick_reset(&mut self) {
        self.sim.tick_reset();
    }
}

/// Default caps (all 1), squash mode, no peek port.
fn make<const D: usize, const NT: usize>() -> Harness<D, NT, true, false, 1, 1, 1, 1, 1, 1, 1, 1, 1>
{
    Harness::new(None)
}

fn make_alloc2<const D: usize, const NT: usize>(
) -> Harness<D, NT, true, false, 2, 1, 1, 1, 1, 1, 1, 1, 1> {
    Harness::new(None)
}

fn make_release2<const D: usize, const NT: usize>(
) -> Harness<D, NT, true, false, 1, 1, 1, 2, 1, 1, 1, 1, 1> {
    Harness::new(None)
}

fn make_squash2<const D: usize, const NT: usize>(
) -> Harness<D, NT, true, false, 1, 1, 2, 1, 1, 1, 1, 1, 1> {
    Harness::new(None)
}

/// Request-cursor configuration: peek port on, squash mode default.
fn make_peek() -> Harness<8, 1, true, true, 1, 1, 1, 1, 1, 1, 1, 1, 1> {
    Harness::new(None)
}

// ---- Basic alloc/release ----

#[test]
fn test_alloc_returns_index() {
    let mut sm = make::<64, 1>();
    let mut idx = 0;
    sm.cycle(|io| idx = io.alloc(0, None));
    sm.cycle(|io| {
        assert_ne!(io.head(0), None);
    });
}

#[test]
#[should_panic(expected = "rdy() == false")] // exact guard fires before body assert
fn test_alloc_until_full() {
    let mut sm = make::<4, 1>();
    for _ in 0..4 {
        let mut idx = 0;
        sm.cycle(|io| idx = io.alloc(0, None));
    }
    sm.cycle(|io| {
        io.alloc(0, None);
    });
}

#[test]
fn test_release_head_fifo() {
    let mut sm = make_release2::<4, 1>();
    sm.cycle(|io| {
        io.alloc(0, None);
    });
    sm.cycle(|io| {
        io.alloc(0, None);
    });
    sm.cycle(|io| {
        assert_ne!(io.head(0), None);
        io.release_head(0);
        io.release_head(0);
    });
    sm.cycle(|io| assert_eq!(io.head(0), None));
}

#[test]
fn test_is_full_and_empty() {
    let mut sm = make::<2, 1>();
    sm.cycle(|io| {
        assert!(io.is_empty(0));
        io.alloc(0, None);
    });
    sm.cycle(|io| {
        io.alloc(0, None);
    });
    sm.cycle(|io| {
        assert!(io.is_full());
        io.release_head(0);
    });
    sm.cycle(|io| assert!(!io.is_full()));
}

#[test]
fn test_get_oldest_returns_head() {
    let mut sm = make::<4, 1>();
    sm.cycle(|io| {
        io.alloc(0, Some(entry(42)));
    });
    sm.cycle(|io| {
        io.alloc(0, Some(entry(99)));
    });
    sm.cycle(|io| {
        let e = io.get_oldest(0).expect("oldest entry");
        assert_eq!(e.ghr, 42);
    });
}

#[test]
fn test_get_by_index() {
    let mut sm = make::<4, 1>();
    let mut idx = 0;
    sm.cycle(|io| idx = io.alloc(0, Some(entry(77))));
    sm.cycle(|io| assert_eq!(io.get_by_index(idx).ghr, 77));
}

// ---- Squash ----

#[test]
fn test_squash_to_bulk() {
    let mut sm = make_squash2::<8, 1>();
    let mut indices = Vec::new();
    for i in 0..5 {
        let mut idx = 0;
        sm.cycle(|io| idx = io.alloc(0, Some(entry(i))));
        indices.push(idx);
    }
    sm.cycle(|io| io.squash_to(0, Some(indices[2])));
    sm.cycle(|io| {
        assert_eq!(io.get_oldest(0).expect("oldest").ghr, 0);
        assert_eq!(io.tail(0), Some(indices[2]));
        assert_ne!(io.free_head(), None);
    });
}

#[test]
fn test_squash_to_head_keeps_all() {
    let mut sm = make::<4, 1>();
    let mut indices = Vec::new();
    for _ in 0..3 {
        let mut idx = 0;
        sm.cycle(|io| idx = io.alloc(0, None));
        indices.push(idx);
    }
    sm.cycle(|io| io.squash_to(0, Some(indices[2])));
    sm.cycle(|io| assert_eq!(io.tail(0), Some(indices[2])));
}

#[test]
#[should_panic(expected = "not reachable")]
fn test_squash_to_invalid_anchor_asserts() {
    let mut sm = make::<4, 1>();
    sm.cycle(|io| {
        io.alloc(0, None);
    });
    // Anchor 99 is out of range; the assertion is deferred to COMMIT.
    sm.cycle(|io| io.squash_to(0, Some(99)));
    sm.tick();
}

// ---- Multi-thread ----

#[test]
fn test_multi_thread_isolation() {
    let mut sm = make::<4, 2>();
    sm.cycle(|io| {
        io.alloc(0, None);
    });
    sm.cycle(|io| {
        io.alloc(0, None);
    });
    sm.cycle(|io| {
        io.alloc(1, None);
    });
    sm.cycle(|io| {
        assert_ne!(io.head(0), None);
        assert_ne!(io.head(1), None);
    });
}

#[test]
fn test_thread_independent_heads() {
    let mut sm = make::<4, 2>();
    sm.cycle(|io| {
        io.alloc(0, Some(entry_tid(0, 10)));
    });
    sm.cycle(|io| {
        io.alloc(1, Some(entry_tid(1, 20)));
    });
    sm.cycle(|io| {
        assert_eq!(io.get_oldest(0).expect("tid0 oldest").ghr, 10);
        assert_eq!(io.get_oldest(1).expect("tid1 oldest").ghr, 20);
    });
}

#[test]
fn test_thread_reset_isolated() {
    let mut sm = make::<4, 2>();
    sm.cycle(|io| {
        io.alloc(0, None);
    });
    sm.cycle(|io| {
        io.alloc(1, None);
    });
    sm.cycle(|io| io.reset_storage(Some(0)));
    sm.cycle(|io| {
        assert_eq!(io.head(0), None);
        assert_ne!(io.head(1), None);
    });
}

// ---- Reset ----

#[test]
fn test_reset_clears_all() {
    let mut sm = make::<4, 2>();
    sm.cycle(|io| {
        io.alloc(0, None);
    });
    sm.cycle(|io| {
        io.alloc(1, None);
    });
    sm.cycle(|io| io.reset_storage(None));
    sm.cycle(|io| {
        assert_eq!(io.head(0), None);
        assert_eq!(io.head(1), None);
    });
}

#[test]
fn test_reset_tid_none() {
    let mut sm = make::<4, 1>();
    sm.cycle(|io| {
        io.alloc(0, None);
    });
    sm.cycle(|io| io.reset_storage(None));
    sm.cycle(|io| assert_eq!(io.head(0), None));
}

// ---- Power-of-two constraint ----

#[test]
#[should_panic(expected = "power of 2")]
fn test_non_power_of_two_raises() {
    let _sm = StorageManager::<Entry, 3, 1, true, false, 1, 1, 1, 1, 1, 1, 1, 1, 1>::construct();
}

#[test]
fn test_power_of_two_ok() {
    // Depth is the DEPTH const generic; construction succeeding at
    // depth 8 (and the pow2 assert above) is the check.
    let mut sm = make::<8, 1>();
    sm.cycle(|io| assert!(io.is_empty(0)));
}

// ---- Pending allocs ----

#[test]
fn test_alloc_reserves_but_does_not_write() {
    let mut sm = make::<4, 1>();
    let mut idx = 0;
    sm.cycle(|io| {
        idx = io.alloc(0, Some(entry(42)));
        // Reserved but not yet in the linked list; the pending data
        // is same-cycle visible by index (replaces the source's
        // private _is_reserved check).
        assert_eq!(io.head(0), None);
        assert_eq!(io.get_by_index(idx).ghr, 42);
    });
    sm.cycle(|io| {
        assert_ne!(io.head(0), None);
        assert_eq!(io.get_by_index(idx).ghr, 42);
    });
}

#[test]
fn test_alloc_prevents_double_reservation() {
    let mut sm = make_alloc2::<4, 1>();
    let mut idx0 = 0;
    let mut idx1 = 0;
    sm.cycle(|io| {
        idx0 = io.alloc(0, None);
        idx1 = io.alloc(0, None);
        assert_ne!(idx0, idx1);
    });
    sm.cycle(|io| assert_ne!(io.head(0), None));
}

#[test]
fn test_is_full_accounts_for_reserved() {
    let mut sm = make_alloc2::<2, 1>();
    sm.cycle(|io| {
        io.alloc(0, None);
        io.alloc(0, None);
        assert!(io.is_full(), "reserved entries count toward capacity");
    });
    sm.cycle(|io| assert!(io.is_full(), "still full after commit"));
}

#[test]
fn test_reset_clears_pending() {
    let mut sm = make_alloc2::<4, 1>();
    sm.cycle(|io| {
        io.alloc(0, None);
        io.alloc(0, None);
        io.reset_storage(None);
    });
    // Replaces the source's private _pending_pa_count check.
    sm.cycle(|io| {
        assert_eq!(io.head(0), None);
        assert!(io.is_empty(0));
    });
}

// ---- Insert-after ----

#[test]
fn test_insert_after_mid_list() {
    let mut sm = make::<8, 1>();
    let mut idx_a = 0;
    let mut idx_b = 0;
    let mut idx_new = 0;
    sm.cycle(|io| idx_a = io.alloc(0, Some(entry(1))));
    sm.cycle(|io| idx_b = io.alloc(0, Some(entry(3))));
    sm.cycle(|io| {
        assert_eq!(io.head(0), Some(idx_a));
        assert_eq!(io.tail(0), Some(idx_b));
        assert_eq!(io.next_ptr(idx_a), Some(idx_b));
        assert_eq!(io.next_ptr(idx_b), None);
        idx_new = io.insert_after(0, Some(idx_a), Some(entry(2)));
    });
    sm.cycle(|io| {
        assert_eq!(io.next_ptr(idx_a), Some(idx_new));
        assert_eq!(io.next_ptr(idx_new), Some(idx_b));
        assert_eq!(io.next_ptr(idx_b), None);
        assert_eq!(io.tail(0), Some(idx_b));
        assert_eq!(io.get_oldest(0).expect("oldest").ghr, 1);
        assert_eq!(io.get_by_index(idx_new).ghr, 2);
        assert_eq!(io.get_by_index(idx_b).ghr, 3);
    });
}

#[test]
fn test_insert_after_tail() {
    let mut sm = make::<8, 1>();
    let mut idx_a = 0;
    let mut idx_b = 0;
    let mut idx_new = 0;
    sm.cycle(|io| idx_a = io.alloc(0, Some(entry(1))));
    sm.cycle(|io| idx_b = io.alloc(0, Some(entry(2))));
    sm.cycle(|io| idx_new = io.insert_after(0, Some(idx_b), Some(entry(3))));
    sm.cycle(|io| {
        assert_eq!(io.next_ptr(idx_a), Some(idx_b));
        assert_eq!(io.next_ptr(idx_b), Some(idx_new));
        assert_eq!(io.next_ptr(idx_new), None);
        assert_eq!(io.tail(0), Some(idx_new));
    });
}

#[test]
fn test_insert_after_head_as_new_head() {
    let mut sm = make::<8, 1>();
    let mut idx_existing = 0;
    let mut idx_new = 0;
    sm.cycle(|io| idx_existing = io.alloc(0, Some(entry(2))));
    sm.cycle(|io| idx_new = io.insert_after(0, None, Some(entry(1))));
    sm.cycle(|io| {
        assert_eq!(io.head(0), Some(idx_new));
        assert_eq!(io.next_ptr(idx_new), Some(idx_existing));
        assert_eq!(io.next_ptr(idx_existing), None);
        assert_eq!(io.get_oldest(0).expect("oldest").ghr, 1);
    });
}

#[test]
fn test_insert_after_empty_list() {
    let mut sm = make::<8, 1>();
    let mut idx_new = 0;
    sm.cycle(|io| {
        assert_eq!(io.head(0), None);
        idx_new = io.insert_after(0, None, Some(entry(42)));
    });
    sm.cycle(|io| {
        assert_eq!(io.head(0), Some(idx_new));
        assert_eq!(io.tail(0), Some(idx_new));
        assert_eq!(io.next_ptr(idx_new), None);
        assert_eq!(io.get_oldest(0).expect("oldest").ghr, 42);
    });
}

#[test]
fn test_insert_after_preserves_other_thread() {
    let mut sm = make::<8, 2>();
    let mut idx_t0 = 0;
    let mut idx_t1 = 0;
    let mut idx_new = 0;
    sm.cycle(|io| idx_t0 = io.alloc(0, Some(entry_tid(0, 10))));
    sm.cycle(|io| idx_t1 = io.alloc(1, Some(entry_tid(1, 20))));
    sm.cycle(|io| idx_new = io.insert_after(0, Some(idx_t0), Some(entry_tid(0, 15))));
    sm.cycle(|io| {
        assert_ne!(io.head(0), None);
        assert_ne!(io.head(1), None);
        assert_eq!(io.next_ptr(idx_t0), Some(idx_new));
        assert_eq!(io.next_ptr(idx_t1), None);
        assert_eq!(io.tail(1), Some(idx_t1));
    });
}

#[test]
#[should_panic(expected = "rdy() == false")] // exact guard fires before body assert
fn test_insert_after_no_capacity() {
    let mut sm = make::<2, 1>();
    let mut idx_a = 0;
    sm.cycle(|io| idx_a = io.alloc(0, None));
    sm.cycle(|io| {
        io.alloc(0, None);
    });
    sm.cycle(|io| {
        assert!(io.is_full());
        io.insert_after(0, Some(idx_a), None);
    });
}

#[test]
fn test_insert_after_reserves_but_does_not_write() {
    let mut sm = make::<4, 1>();
    let mut idx_a = 0;
    let mut idx_new = 0;
    sm.cycle(|io| idx_a = io.alloc(0, Some(entry(1))));
    sm.cycle(|io| {
        idx_new = io.insert_after(0, Some(idx_a), Some(entry(99)));
        // Reserved but not in the list yet; pending data is
        // same-cycle visible by index (replaces _is_reserved).
        assert_eq!(io.next_ptr(idx_a), None);
        assert_eq!(io.get_by_index(idx_new).ghr, 99);
    });
    sm.cycle(|io| {
        assert_eq!(io.next_ptr(idx_a), Some(idx_new));
        assert_eq!(io.next_ptr(idx_new), None);
        assert_eq!(io.get_by_index(idx_new).ghr, 99);
    });
}

#[test]
fn test_insert_after_combined_with_alloc() {
    let mut sm = make::<8, 1>();
    let mut idx_a = 0;
    let mut idx_c = 0;
    let mut idx_d = 0;
    let mut idx_b = 0;
    sm.cycle(|io| idx_a = io.alloc(0, Some(entry(1))));
    sm.cycle(|io| idx_c = io.alloc(0, Some(entry(3))));
    sm.cycle(|io| {
        assert_eq!(io.next_ptr(idx_a), Some(idx_c));
        idx_d = io.alloc(0, Some(entry(4)));
        idx_b = io.insert_after(0, Some(idx_a), Some(entry(2)));
    });
    sm.cycle(|io| {
        // A -> B -> C -> D
        assert_eq!(io.head(0), Some(idx_a));
        assert_eq!(io.tail(0), Some(idx_d));
        assert_eq!(io.next_ptr(idx_a), Some(idx_b));
        assert_eq!(io.next_ptr(idx_b), Some(idx_c));
        assert_eq!(io.next_ptr(idx_c), Some(idx_d));
        assert_eq!(io.next_ptr(idx_d), None);
        assert_eq!(io.get_oldest(0).expect("oldest").ghr, 1);
        assert_eq!(io.get_by_index(idx_b).ghr, 2);
        assert_eq!(io.get_by_index(idx_c).ghr, 3);
    });
}

// ---- Request cursor (peek port) ----

fn chain(sm: &mut Harness<8, 1, true, true, 1, 1, 1, 1, 1, 1, 1, 1, 1>, n: u64) -> Vec<usize> {
    let mut idxs = Vec::new();
    for k in 0..n {
        let mut idx = 0;
        sm.cycle(|io| {
            idx = io.push_back(0).expect("push_back index");
            io.write_entry(idx, entry(k + 1));
        });
        idxs.push(idx);
    }
    idxs
}

#[test]
fn test_a_pop_whose_entry_is_the_cursor_fires() {
    let mut sm = make_peek();
    let idxs = chain(&mut sm, 2);
    let (a, b) = (idxs[0], idxs[1]);
    sm.cycle(|io| io.peek_reset(0));
    sm.cycle(|io| {
        assert!(io.peek_peek(0).is_some());
        assert_eq!(io.head(0), Some(a));
        assert!(io.pop_front_rdy());
        io.pop_front(0);
    });
    sm.cycle(|io| assert_eq!(io.head(0), Some(b), "the pop was dropped"));
}

#[test]
fn test_the_cursor_follows_a_pop_that_takes_it() {
    let mut sm = make_peek();
    let idxs = chain(&mut sm, 3);
    let (b, c) = (idxs[1], idxs[2]);
    sm.cycle(|io| io.peek_reset(0));
    sm.cycle(|io| {
        assert_eq!(io.peek_peek(0).expect("cursor").ghr, 1);
        io.pop_front(0);
    });
    sm.cycle(|io| {
        assert_eq!(io.head(0), Some(b));
        assert_eq!(io.peek_peek(0).expect("cursor").ghr, 2);
        io.peek_advance(0);
    });
    sm.cycle(|io| assert_eq!(io.peek_peek(0), Some(io.get_by_index(c))));
}

#[test]
fn test_a_pop_ahead_of_the_cursor_leaves_the_cursor_alone() {
    let mut sm = make_peek();
    let idxs = chain(&mut sm, 3);
    let c = idxs[2];
    sm.cycle(|io| io.peek_reset(0));
    sm.cycle(|io| io.peek_advance(0));
    sm.cycle(|io| io.peek_advance(0));
    sm.cycle(|io| {
        assert_eq!(io.peek_peek(0), Some(io.get_by_index(c)));
        io.pop_front(0);
    });
    sm.cycle(|io| assert_eq!(io.peek_peek(0), Some(io.get_by_index(c))));
}

#[test]
fn test_a_second_peek_reset_for_a_thread_is_dropped_not_stacked() {
    let mut sm = make_peek();
    chain(&mut sm, 2);
    sm.cycle(|io| {
        io.peek_reset(0);
        io.peek_reset(0); // must not raise
    });
    sm.cycle(|io| {
        assert_eq!(io.peek_peek(0), io.peek_front(0));
        assert_eq!(io.peek_peek(0).expect("cursor").ghr, 1);
    });
}

#[test]
fn test_a_peek_reset_seats_the_cursor_on_the_head() {
    let mut sm = make_peek();
    let a = chain(&mut sm, 3)[0];
    sm.cycle(|io| io.peek_advance(0));
    sm.cycle(|io| io.peek_advance(0));
    sm.cycle(|io| {
        assert_ne!(io.peek_peek(0), io.peek_front(0));
        assert_eq!(io.peek_peek(0).expect("cursor").ghr, 3);
        io.peek_reset(0);
    });
    sm.cycle(|io| {
        assert_eq!(io.head(0), Some(a));
        assert_eq!(io.peek_peek(0), io.peek_front(0));
        assert_eq!(io.peek_peek(0).expect("cursor").ghr, 1);
    });
}

// ---- Ratchet checklist extras (not in the source suite) ----

#[test]
fn test_schedule_seed_invariance() {
    fn run(seed: Option<u64>) -> Vec<i64> {
        let mut sm: Harness<8, 1, true, false, 1, 1, 1, 1, 1, 1, 1, 1, 1> = Harness::new(seed);
        let mut trace = Vec::new();
        let mut a = 0;
        let mut c = 0;
        sm.cycle(|io| a = io.alloc(0, Some(entry(1))));
        sm.cycle(|io| c = io.alloc(0, Some(entry(3))));
        let mut b = 0;
        sm.cycle(|io| b = io.insert_after(0, Some(a), Some(entry(2))));
        sm.cycle(|io| {
            trace.push(io.head(0).map(|i| i as i64).unwrap_or(-1));
            trace.push(io.next_ptr(a).map(|i| i as i64).unwrap_or(-1));
            trace.push(io.next_ptr(b).map(|i| i as i64).unwrap_or(-1));
            trace.push(io.tail(0).map(|i| i as i64).unwrap_or(-1));
            trace.push(io.get_by_index(b).ghr as i64);
            trace.push(io.count_entries(0) as i64);
            assert!(io.is_reachable(0, c));
            io.squash_to(0, Some(b));
        });
        sm.cycle(|io| {
            trace.push(io.tail(0).map(|i| i as i64).unwrap_or(-1));
            trace.push(io.count_entries(0) as i64);
            trace.push(io.free_head().map(|i| i as i64).unwrap_or(-1));
        });
        trace
    }
    assert_eq!(run(None), run(Some(42)));
    assert_eq!(run(None), run(Some(7)));
}

#[test]
fn test_reset_and_rerun() {
    let mut sm = make::<4, 1>();
    sm.cycle(|io| {
        io.alloc(0, Some(entry(42)));
    });
    sm.cycle(|io| assert_ne!(io.head(0), None));
    sm.tick_reset();
    let mut idx = 0;
    sm.cycle(|io| {
        assert_eq!(io.head(0), None);
        idx = io.alloc(0, Some(entry(42)));
        assert_eq!(idx, 0, "free list reinstalled by reset");
    });
    sm.cycle(|io| {
        assert_eq!(io.head(0), Some(0));
        assert_eq!(io.get_oldest(0).expect("oldest").ghr, 42);
    });
}

#[test]
fn test_ftq_mode_count_and_clear() {
    // Live FTQ configuration shape: squash-at-idx off (count
    // maintained), peek port on, write cap 2. Not in the source
    // suite, which exercises push/pop only in squash mode.
    let mut sm: Harness<8, 1, false, true, 1, 1, 1, 1, 1, 1, 1, 2, 1> = Harness::new(None);
    let mut a = 0;
    let mut b = 0;
    sm.cycle(|io| {
        a = io.push_back(0).expect("push_back index");
        io.write_entry(a, entry(1));
        assert_eq!(io.count(0), 1, "count includes pending push-back");
    });
    sm.cycle(|io| {
        b = io.push_back(0).expect("push_back index");
        io.write_entry(b, entry(2));
    });
    sm.cycle(|io| {
        assert_eq!(io.count(0), 2);
        assert_eq!(io.peek_front(0).expect("front").ghr, 1);
        io.pop_front(0);
    });
    sm.cycle(|io| {
        assert_eq!(io.count(0), 1);
        assert_eq!(io.head(0), Some(b));
        assert_eq!(io.peek_front(0).expect("front").ghr, 2);
        io.clear(0);
    });
    sm.cycle(|io| {
        assert_eq!(io.count(0), 0);
        assert!(io.is_empty(0));
        assert_eq!(io.peek_peek(0), None);
    });
}

#[test]
fn test_alloc_cap_eight_same_cycle() {
    // Checkpoint stores allocate up to 8 entries in one cycle.
    let mut sm: Harness<32, 1, true, false, 8, 1, 1, 1, 1, 1, 1, 1, 1> = Harness::new(None);
    let mut idxs = Vec::new();
    sm.cycle(|io| {
        for _ in 0..8 {
            idxs.push(io.alloc(0, None));
        }
    });
    let mut sorted = idxs.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), 8, "eight distinct reservations");
    sm.cycle(|io| {
        assert_eq!(io.count_entries(0), 8);
        assert!(!io.is_full());
    });
}

#[test]
fn test_write_entries_cap_two_last_wins() {
    let mut sm: Harness<8, 1, true, false, 1, 1, 1, 1, 1, 1, 1, 2, 1> = Harness::new(None);
    let mut idx = 0;
    sm.cycle(|io| idx = io.alloc(0, Some(entry(1))));
    sm.cycle(|io| {
        io.write_entry(idx, entry(2));
        io.write_entry(idx, entry(3));
        assert_eq!(
            io.get_by_index(idx).ghr,
            1,
            "write-entry is not same-cycle visible"
        );
    });
    sm.cycle(|io| assert_eq!(io.get_by_index(idx).ghr, 3));
}

// ---- PendingBatch readiness exactness (Ratchet ruling A) ----

#[test]
fn test_rdy_false_at_alloc_cap_try_call_no_side_effect() {
    // Alloc cap 2: after two same-cycle allocs, rdy falls and
    // try_call is None with no side effect (no third reservation).
    let mut sm = make_alloc2::<8, 1>();
    sm.cycle(|io| {
        assert!(io.alloc.rdy());
        io.alloc(0, None);
        assert!(io.alloc.rdy());
        io.alloc(0, None);
        assert!(!io.alloc.rdy(), "rdy false at per-cycle alloc cap");
        assert_eq!(io.alloc.try_call((0, None)), None);
    });
    sm.cycle(|io| {
        assert_eq!(io.count_entries(0), 2, "try_call at cap reserved nothing");
        assert!(io.alloc.rdy(), "rdy true again after COMMIT drains");
    });
}

#[test]
fn test_rdy_false_when_reservations_exhaust_free_capacity() {
    // Depth 2, alloc cap 2: one alloc + one insert reserve both
    // entries, so alloc rdy falls on capacity (batch len 1 < cap 2),
    // as do insert_after and push_back.
    let mut sm = make_alloc2::<2, 1>();
    let mut idx = 0;
    sm.cycle(|io| {
        idx = io.alloc(0, None);
        io.insert_after(0, Some(idx), None);
        assert!(io.is_full());
        assert!(!io.alloc.rdy(), "capacity exhausted by reservations");
        assert!(!io.insert_after.rdy());
        assert!(!io.push_back.rdy());
        assert_eq!(io.alloc.try_call((0, None)), None);
        assert_eq!(io.push_back.try_call(0), None);
    });
    sm.cycle(|io| {
        assert_eq!(io.count_entries(0), 2, "no extra reservation landed");
        assert!(!io.alloc.rdy(), "still full after drain: committed full");
        io.release_head(0);
    });
    sm.cycle(|io| {
        assert!(io.alloc.rdy(), "capacity back after release applies");
    });
}

#[test]
fn test_rdy_true_again_after_tick_drains_cap() {
    // Alloc cap 1: second same-cycle alloc is not ready; after the
    // tick drains the batch, readiness returns.
    let mut sm = make::<8, 1>();
    sm.cycle(|io| {
        io.alloc(0, None);
        assert!(!io.alloc.rdy());
        assert_eq!(io.alloc.try_call((0, None)), None);
    });
    sm.cycle(|io| {
        assert!(io.alloc.rdy());
        io.alloc(0, None);
        assert!(!io.alloc.rdy());
    });
    sm.cycle(|io| assert_eq!(io.count_entries(0), 2));
}

#[test]
fn test_fst_trace_smoke() {
    // FST waveform dumping (Ratchet skill §10): state, batch
    // entries, and interface signals flatten via ClTrace derives.
    let mut sm = make::<8, 1>();
    let path = std::env::temp_dir().join("nova_storage_manager_trace.fst");
    sm.sim.trace_fst(&path).expect("trace starts");
    sm.cycle(|io| {
        io.alloc(0, Some(entry(42)));
    });
    sm.cycle(|io| {
        assert_eq!(io.get_oldest(0).expect("oldest").ghr, 42);
    });
    sm.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst file readable");
    assert!(bytes.len() > 100, "fst non-trivial: {} bytes", bytes.len());
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("sm"), "component scope in fst");
    assert!(text.contains("alloc"), "interface signals in fst");
    let _ = std::fs::remove_file(&path);
}
