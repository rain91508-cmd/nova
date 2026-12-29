//! Block-level tests for FTQ (v2), converted from `o3-block-tests/FTQ/`.

use nova::cl::ftq::FTQ;
use nova::cl::params::{FTQ_ENTRIES, FT_SIZE, FT_SIZE_SLOTS};
use nova::cl::types::{FTQHeadEntry, FTQInsertReq, PopHeadReq, TermKind};
use ratchet::{bind, Caller, CompHandle, Sim};

#[derive(Clone)]
struct Io {
    insert: Caller<FTQInsertReq, ()>,
    pop_head: Caller<PopHeadReq, ()>,
    squash: Caller<usize, ()>,
    reset_state: Caller<usize, ()>,
    invalidate: Caller<usize, ()>,
    is_full: Caller<usize, bool>,
    num_free: Caller<usize, usize>,
    is_ready: Caller<usize, bool>,
    is_head_ready: Caller<usize, bool>,
    size: Caller<usize, usize>,
    is_empty: Caller<usize, bool>,
    get_sq_flush: Caller<usize, (u128, u64)>,
    bb_idx_covering_pc: Caller<(usize, u64), Option<usize>>,
    peek_head: Caller<usize, Option<FTQHeadEntry>>,
    peek_peek: Caller<usize, Option<FTQHeadEntry>>,
    peek_valid: Caller<usize, bool>,
    peek_advance: Caller<usize, ()>,
    peek_reset: Caller<usize, ()>,
}

struct Harness<const N: usize = FTQ_ENTRIES, const NT: usize = 1> {
    sim: Sim,
    handle: CompHandle<FTQ<N, NT>>,
    io: Io,
}

impl<const N: usize, const NT: usize> Harness<N, NT> {
    fn new(seed: Option<u64>) -> Self {
        type F<const E: usize, const T: usize> = FTQ<E, T>;
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let handle = sim.add_named("ftq", F::<N, NT>::construct());
        let mut io = Io {
            insert: Caller::unbound(),
            pop_head: Caller::unbound(),
            squash: Caller::unbound(),
            reset_state: Caller::unbound(),
            invalidate: Caller::unbound(),
            is_full: Caller::unbound(),
            num_free: Caller::unbound(),
            is_ready: Caller::unbound(),
            is_head_ready: Caller::unbound(),
            size: Caller::unbound(),
            is_empty: Caller::unbound(),
            get_sq_flush: Caller::unbound(),
            bb_idx_covering_pc: Caller::unbound(),
            peek_head: Caller::unbound(),
            peek_peek: Caller::unbound(),
            peek_valid: Caller::unbound(),
            peek_advance: Caller::unbound(),
            peek_reset: Caller::unbound(),
        };
        bind(&mut io.insert, &handle, F::<N, NT>::bac_to_ftq_ref());
        bind(&mut io.pop_head, &handle, F::<N, NT>::pop_head_ref());
        bind(&mut io.squash, &handle, F::<N, NT>::squash_ref());
        bind(&mut io.reset_state, &handle, F::<N, NT>::reset_state_ref());
        bind(&mut io.invalidate, &handle, F::<N, NT>::invalidate_ref());
        bind(&mut io.is_full, &handle, F::<N, NT>::is_full_ref());
        bind(&mut io.num_free, &handle, F::<N, NT>::num_free_entries_ref());
        bind(&mut io.is_ready, &handle, F::<N, NT>::is_ready_ref());
        bind(
            &mut io.is_head_ready,
            &handle,
            F::<N, NT>::is_head_ready_ref(),
        );
        bind(&mut io.size, &handle, F::<N, NT>::size_ref());
        bind(&mut io.is_empty, &handle, F::<N, NT>::is_empty_ref());
        bind(
            &mut io.get_sq_flush,
            &handle,
            F::<N, NT>::get_sq_flush_ref(),
        );
        bind(
            &mut io.bb_idx_covering_pc,
            &handle,
            F::<N, NT>::bb_idx_covering_pc_ref(),
        );
        bind(&mut io.peek_head, &handle, F::<N, NT>::peek_head_ref());
        bind(&mut io.peek_peek, &handle, F::<N, NT>::ftq_peek_peek_ref());
        bind(&mut io.peek_valid, &handle, F::<N, NT>::ftq_peek_valid_ref());
        bind(
            &mut io.peek_advance,
            &handle,
            F::<N, NT>::ftq_peek_advance_ref(),
        );
        bind(&mut io.peek_reset, &handle, F::<N, NT>::ftq_peek_reset_ref());

        sim.declare_external(&io.insert);
        sim.declare_external(&io.pop_head);
        sim.declare_external(&io.squash);
        sim.declare_external(&io.reset_state);
        sim.declare_external(&io.invalidate);
        sim.declare_external(&io.is_full);
        sim.declare_external(&io.num_free);
        sim.declare_external(&io.is_ready);
        sim.declare_external(&io.is_head_ready);
        sim.declare_external(&io.size);
        sim.declare_external(&io.is_empty);
        sim.declare_external(&io.get_sq_flush);
        sim.declare_external(&io.bb_idx_covering_pc);
        sim.declare_external(&io.peek_head);
        sim.declare_external(&io.peek_peek);
        sim.declare_external(&io.peek_valid);
        sim.declare_external(&io.peek_advance);
        sim.declare_external(&io.peek_reset);
        sim.elaborate().expect("elaborate FTQ");
        Harness { sim, handle, io }
    }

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

fn mk_req(start_pc: u64, end_pc: u64, bb_idx: Option<usize>) -> FTQInsertReq {
    FTQInsertReq {
        tid: 0,
        start_pc,
        end_pc,
        pred_target: 0,
        pred_target_valid: false,
        is_branch: false,
        term_kind: TermKind::NoTerminal,
        term_slot: None,
        bb_idx,
        window_base: start_pc & !(FT_SIZE as u64 - 1),
        slots_valid: 0,
    }
}

fn fill(dut: &mut Harness<8, 1>, n: usize) {
    for i in 0..n {
        let start = 0x1000 + (0x20 * i as u64);
        dut.cycle(|io| {
            io.insert.call(mk_req(start, start + 0x20, Some(i)));
        });
    }
}

// ---- C-01 pending-inclusive fullness ----

#[test]
fn test_pending_insert_counts_as_full_before_edge() {
    let mut dut = Harness::<8, 1>::new(None);
    fill(&mut dut, 7);
    dut.cycle(|io| {
        assert!(!io.is_full.call(0));
        assert_eq!(io.num_free.call(0), 1);
        io.insert.call(mk_req(0x10E0, 0x1100, Some(7)));
        assert!(io.is_full.call(0));
        assert_eq!(io.num_free.call(0), 0);
    });
}

#[test]
fn test_pending_pop_makes_room_only_after_commit() {
    let mut dut = Harness::<8, 1>::new(None);
    fill(&mut dut, 8);
    dut.cycle(|io| {
        assert!(io.is_full.call(0));
        assert!(!io.insert.rdy());
        io.pop_head.call(PopHeadReq {
            tid: 0,
            ft_end_pc: 0,
        });
        assert!(io.is_full.call(0));
        assert_eq!(io.num_free.call(0), 0);
        assert!(!io.insert.rdy());
    });
    dut.cycle(|io| {
        assert_eq!(io.size.call(0), 7);
        assert!(!io.is_full.call(0));
        assert!(io.insert.rdy());
        io.insert.call(mk_req(0x1100, 0x1120, Some(8)));
    });
    dut.tick();
    let b = dut.handle.borrow();
    assert_eq!(b.count[0], 8);
    assert_eq!(b.perf_inserts.get(), 9);
    assert_eq!(b.perf_inserts_refused.get(), 0);
}

#[test]
fn test_control_drop_counted_separately_from_capacity_refusal() {
    let mut dut = Harness::<8, 1>::new(None);
    dut.cycle(|io| {
        io.insert.call(mk_req(0x1100, 0x1120, Some(1)));
        io.squash.call(0);
    });
    dut.tick();
    let b = dut.handle.borrow();
    assert_eq!(b.perf_inserts_dropped_control.get(), 1);
    assert_eq!(b.perf_inserts_refused.get(), 0);
    assert_eq!(b.perf_inserts.get(), 0);
    assert_eq!(b.count[0], 0);
}

// ---- v2 Delta window fields & no bb_idx inheritance ----

#[test]
fn test_window_base_and_absolute_slots_valid_round_trip() {
    let mut dut = Harness::<8, 1>::new(None);
    let wbase = 0x3000u64;
    let slots_valid = (1u16 << 10) | (1u16 << 12) | (1u16 << 15);
    let mut req = mk_req(wbase + 0x14, wbase + FT_SIZE as u64, Some(42));
    req.window_base = wbase;
    req.slots_valid = slots_valid;
    dut.cycle(|io| io.insert.call(req));
    dut.cycle(|io| {
        let h = io.peek_head.call(0).expect("head present");
        assert_eq!(h.window_base, wbase);
        assert_eq!(h.slots_valid, slots_valid);
        assert_eq!(h.ft_bb_idx, Some(42));
    });
}

#[test]
fn test_no_bb_idx_inheritance_and_duplicate_bb_idx_legal() {
    let mut dut = Harness::<8, 1>::new(None);
    let mut r1 = mk_req(0x1000, 0x1008, Some(7));
    r1.is_branch = false;
    let mut r2 = mk_req(0x1008, 0x1010, Some(7));
    r2.is_branch = true;
    let mut r3 = mk_req(0x1010, 0x1020, None);
    r3.is_branch = false;

    dut.cycle(|io| io.insert.call(r1));
    dut.cycle(|io| io.insert.call(r2));
    dut.cycle(|io| io.insert.call(r3));
    dut.cycle(|io| {
        assert_eq!(io.size.call(0), 3);
        let h = io.peek_head.call(0).unwrap();
        assert_eq!(h.ft_bb_idx, Some(7));
        assert!(!h.is_branch);
        io.pop_head.call(PopHeadReq { tid: 0, ft_end_pc: 0x1008 });
    });
    dut.cycle(|io| {
        let h = io.peek_head.call(0).unwrap();
        assert_eq!(h.ft_bb_idx, Some(7));
        assert!(h.is_branch);
        io.pop_head.call(PopHeadReq { tid: 0, ft_end_pc: 0x1010 });
    });
    dut.cycle(|io| {
        let h = io.peek_head.call(0).unwrap();
        assert_eq!(h.ft_bb_idx, None);
    });
}

#[test]
fn test_all_not_taken_edge_ft_and_term_no_target_witness() {
    let mut dut = Harness::<8, 1>::new(None);
    let mut nt_edge = mk_req(0x8000, 0x8020, Some(77));
    nt_edge.is_branch = true;
    nt_edge.pred_target = 0;
    nt_edge.term_kind = TermKind::NoTerminal;
    nt_edge.term_slot = Some((FT_SIZE_SLOTS - 1) as u8);
    dut.cycle(|io| io.insert.call(nt_edge));
    dut.cycle(|io| {
        let h = io.peek_head.call(0).unwrap();
        assert!(h.is_branch);
        assert_eq!(h.pred_target, 0);
        assert_eq!(h.term_kind, TermKind::NoTerminal);
        assert_eq!(h.term_slot, Some(15));
    });
    assert_eq!(dut.handle.borrow().perf_term_no_target.get(), 0);
}

#[test]
fn test_same_cycle_pop_and_insert_and_pairing_residual() {
    let mut dut = Harness::<8, 1>::new(None);
    dut.cycle(|io| io.insert.call(mk_req(0x1000, 0x1008, Some(55))));
    dut.cycle(|io| {
        io.pop_head.call(PopHeadReq {
            tid: 0,
            ft_end_pc: 0x1008,
        });
        io.insert.call(mk_req(0x1008, 0x1010, Some(66)));
    });
    dut.cycle(|io| {
        let h = io.peek_head.call(0).unwrap();
        assert_eq!(h.ft_bb_idx, Some(66));
        assert_eq!(io.size.call(0), 1);
    });
    let b = dut.handle.borrow();
    let residual = b.perf_inserts.get() as i64 - b.perf_pops.get() as i64 - b.perf_cleared.get() as i64 - b.count[0] as i64;
    assert_eq!(residual, 0);
}

// ---- F-72.1 squash-flush record & bb_idx_covering_pc & peek cursor ----

#[test]
fn test_squash_flush_record_captures_distinct_bb_idx_bits() {
    let mut dut = Harness::<8, 1>::new(None);
    dut.cycle(|io| io.insert.call(mk_req(0x1000, 0x1010, Some(3))));
    dut.cycle(|io| io.insert.call(mk_req(0x1010, 0x1020, Some(3))));
    dut.cycle(|io| io.insert.call(mk_req(0x1020, 0x1030, Some(9))));
    dut.cycle(|io| {
        assert_eq!(io.bb_idx_covering_pc.call((0, 0x1014)), Some(3));
        assert_eq!(io.bb_idx_covering_pc.call((0, 0x1020)), Some(9));
        assert_eq!(io.bb_idx_covering_pc.call((0, 0x1030)), None);
        io.squash.call(0);
    });
    dut.cycle(|io| {
        assert!(io.is_empty.call(0));
        let (bits, seq) = io.get_sq_flush.call(0);
        assert_eq!(bits, (1u128 << 3) | (1u128 << 9));
        assert_eq!(seq, 1);
    });
    let b = dut.handle.borrow();
    assert_eq!(b.perf_cleared.get(), 3);
    assert_eq!(b.perf_inserts.get() - b.perf_pops.get() - b.perf_cleared.get(), 0);
}

#[test]
fn test_peek_cursor_independent_advance_and_reset() {
    let mut dut = Harness::<8, 1>::new(None);
    dut.cycle(|io| io.insert.call(mk_req(0x1000, 0x1020, Some(1))));
    dut.cycle(|io| io.insert.call(mk_req(0x1020, 0x1040, Some(2))));
    dut.cycle(|io| {
        assert!(io.peek_valid.call(0));
        assert_eq!(io.peek_peek.call(0).unwrap().start_pc, 0x1000);
        io.peek_advance.call(0);
    });
    dut.cycle(|io| {
        assert_eq!(io.peek_peek.call(0).unwrap().start_pc, 0x1020);
        // Head is still 0x1000!
        assert_eq!(io.peek_head.call(0).unwrap().start_pc, 0x1000);
        io.peek_reset.call(0);
    });
    dut.cycle(|io| {
        assert_eq!(io.peek_peek.call(0).unwrap().start_pc, 0x1000);
    });
}

#[test]
fn test_invalidate_gates_inserts_until_reset_state() {
    let mut dut = Harness::<8, 1>::new(None);
    dut.cycle(|io| io.invalidate.call(0));
    dut.cycle(|io| {
        assert!(!io.is_ready.call(0));
        io.insert.call(mk_req(0x1000, 0x1020, Some(1)));
    });
    dut.cycle(|io| {
        assert!(io.is_empty.call(0));
        io.reset_state.call(0);
    });
    dut.cycle(|io| {
        assert!(io.is_ready.call(0));
        io.insert.call(mk_req(0x1000, 0x1020, Some(2)));
    });
    dut.cycle(|io| {
        assert_eq!(io.size.call(0), 1);
    });
}

#[test]
fn test_pop_suppressed_on_same_cycle_squash() {
    let mut dut = Harness::<8, 1>::new(None);
    dut.cycle(|io| io.insert.call(mk_req(0x1000, 0x1020, Some(1))));
    dut.cycle(|io| {
        io.pop_head.call(PopHeadReq {
            tid: 0,
            ft_end_pc: 0x1020,
        });
        io.squash.call(0);
    });
    dut.tick();
    let b = dut.handle.borrow();
    assert_eq!(b.perf_pops.get(), 0);
    assert_eq!(b.perf_pops_suppressed.get(), 1);
    assert_eq!(b.perf_cleared.get(), 1);
}

#[test]
fn test_reset_and_rerun() {
    let mut dut = Harness::<8, 1>::new(None);
    fill(&mut dut, 3);
    dut.tick_reset();
    dut.cycle(|io| {
        assert!(io.is_empty.call(0));
        assert!(io.is_ready.call(0));
        io.insert.call(mk_req(0x2000, 0x2020, Some(5)));
    });
    dut.cycle(|io| {
        assert_eq!(io.peek_head.call(0).unwrap().ft_bb_idx, Some(5));
    });
}

#[test]
fn test_schedule_seed_invariance() {
    fn run(seed: Option<u64>) -> Vec<Option<usize>> {
        let mut dut = Harness::<8, 1>::new(seed);
        let mut out = Vec::new();
        dut.cycle(|io| {
            io.insert.call(mk_req(0x1000, 0x1020, Some(10)));
            let _ = io.is_full.call(0);
        });
        dut.cycle(|io| {
            out.push(io.peek_head.call(0).and_then(|e| e.ft_bb_idx));
            io.pop_head.call(PopHeadReq { tid: 0, ft_end_pc: 0x1020 });
            io.insert.call(mk_req(0x1020, 0x1040, Some(11)));
        });
        dut.cycle(|io| {
            out.push(io.peek_head.call(0).and_then(|e| e.ft_bb_idx));
        });
        out
    }
    assert_eq!(run(None), run(Some(42)));
    assert_eq!(run(None), run(Some(7)));
}

#[test]
fn test_fst_trace_smoke() {
    let mut dut = Harness::<8, 1>::new(None);
    let path = std::env::temp_dir().join("nova_ftq_trace.fst");
    dut.sim.trace_fst(&path).expect("trace starts");
    dut.cycle(|io| io.insert.call(mk_req(0x1000, 0x1020, Some(1))));
    dut.tick();
    dut.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
