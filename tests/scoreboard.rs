//! Block-level tests for Scoreboard, converted from
//! `o3-block-tests/Scoreboard/` (`test_scoreboard_cl.py`,
//! `test_scoreboard_cl_adr0033.py`, `test_scoreboard_adr0057.py`).

use nova::cl::params::{
    MAX_DEST_REGS, MAX_MISC_REGS, MAX_SRC_REGS, MAX_WIDTH, NUM_PHYS_CC_REGS, NUM_PHYS_FFLAGS_REGS,
    NUM_PHYS_FLOAT_REGS, NUM_PHYS_INT_REGS, NUM_PHYS_MAT_REGS, NUM_PHYS_REGS,
    NUM_PHYS_VEC_ELEM_REGS, NUM_PHYS_VEC_PRED_REGS, NUM_PHYS_VEC_REGS, SB_PENDING_SQ_SET_SIZE,
    SB_PENDING_UNSET_SIZE, SB_PENDING_WB_SET_SIZE, SQUASH_WIDTH,
};
use nova::cl::scoreboard::Scoreboard;
use nova::cl::types::{
    PhysRegId, RenameScoreboardQueryReq, RenameScoreboardQueryResp, RenameScoreboardSetReq,
    RenameScoreboardUnsetReq, REG_CLASS_INT, REG_CLASS_MISC,
};
use ratchet::{bind, Caller, CompHandle, Sim};

type Sb = Scoreboard<
    NUM_PHYS_REGS,
    SB_PENDING_UNSET_SIZE,
    SB_PENDING_SQ_SET_SIZE,
    { MAX_WIDTH * MAX_SRC_REGS },
    SB_PENDING_WB_SET_SIZE,
>;

#[derive(Clone)]
struct Io {
    unset_req: Caller<RenameScoreboardUnsetReq<SB_PENDING_UNSET_SIZE>, ()>,
    set_req: Caller<RenameScoreboardSetReq<SB_PENDING_SQ_SET_SIZE>, ()>,
    query_req: Caller<
        RenameScoreboardQueryReq<{ MAX_WIDTH * MAX_SRC_REGS }>,
        RenameScoreboardQueryResp<{ MAX_WIDTH * MAX_SRC_REGS }>,
    >,
    insert_ready: Caller<usize, bool>,
    wb_set_req: Caller<usize, ()>,
    wb_set_req_from_lsq: Caller<usize, ()>,
    set_producer: Caller<(usize, usize, u16), ()>,
    get_producer: Caller<usize, (bool, usize, u16)>,
    sb_reset: Caller<(), ()>,
}

struct Harness {
    sim: Sim,
    handle: CompHandle<Sb>,
    io: Io,
}

impl Harness {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let handle = sim.add_named("sb", Sb::construct_default());
        let mut io = Io {
            unset_req: Caller::unbound(),
            set_req: Caller::unbound(),
            query_req: Caller::unbound(),
            insert_ready: Caller::unbound(),
            wb_set_req: Caller::unbound(),
            wb_set_req_from_lsq: Caller::unbound(),
            set_producer: Caller::unbound(),
            get_producer: Caller::unbound(),
            sb_reset: Caller::unbound(),
        };
        bind(&mut io.unset_req, &handle, Sb::unset_req_ref());
        bind(&mut io.set_req, &handle, Sb::set_req_ref());
        bind(&mut io.query_req, &handle, Sb::query_req_ref());
        bind(&mut io.insert_ready, &handle, Sb::insert_ready_ref(0));
        bind(&mut io.wb_set_req, &handle, Sb::wb_set_req_ref());
        bind(
            &mut io.wb_set_req_from_lsq,
            &handle,
            Sb::wb_set_req_from_lsq_ref(),
        );
        bind(&mut io.set_producer, &handle, Sb::set_producer_ref());
        bind(&mut io.get_producer, &handle, Sb::get_producer_ref());
        bind(&mut io.sb_reset, &handle, Sb::sb_reset_ref());

        sim.declare_external(&io.unset_req);
        sim.declare_external(&io.set_req);
        sim.declare_external(&io.query_req);
        sim.declare_external(&io.insert_ready);
        sim.declare_external(&io.wb_set_req);
        sim.declare_external(&io.wb_set_req_from_lsq);
        sim.declare_external(&io.set_producer);
        sim.declare_external(&io.get_producer);
        sim.declare_external(&io.sb_reset);
        sim.elaborate().expect("elaborate Scoreboard");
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

fn make_sb() -> Harness {
    Harness::new(None)
}

fn mk_phys(flat: usize) -> PhysRegId {
    PhysRegId {
        reg_class: REG_CLASS_INT,
        index: flat,
        flat_index: flat,
    }
}

fn unset_one(flat: usize) -> RenameScoreboardUnsetReq<SB_PENDING_UNSET_SIZE> {
    let mut r = RenameScoreboardUnsetReq::default();
    r.valid[0] = true;
    r.phys_reg[0] = mk_phys(flat);
    r
}

fn unset_many(flats: &[usize]) -> RenameScoreboardUnsetReq<SB_PENDING_UNSET_SIZE> {
    let mut r = RenameScoreboardUnsetReq::default();
    for (i, &f) in flats.iter().enumerate() {
        r.valid[i] = true;
        r.phys_reg[i] = mk_phys(f);
    }
    r
}

fn sq_set_one(flat: usize) -> RenameScoreboardSetReq<SB_PENDING_SQ_SET_SIZE> {
    let mut r = RenameScoreboardSetReq::default();
    r.valid[0] = true;
    r.phys_reg[0] = mk_phys(flat);
    r
}

fn query_many(flats: &[usize]) -> RenameScoreboardQueryReq<{ MAX_WIDTH * MAX_SRC_REGS }> {
    let mut r = RenameScoreboardQueryReq::default();
    for (i, &f) in flats.iter().enumerate() {
        r.valid[i] = true;
        r.phys_reg[i] = mk_phys(f);
    }
    r
}

// ---- Reset ----

#[test]
fn test_after_reset_all_bits_ready() {
    let dut = make_sb();
    assert!(dut.handle.borrow().reg_scoreboard.iter().all(|&b| b));
}

#[test]
fn test_reset_clears_all_pending() {
    let mut dut = make_sb();
    dut.cycle(|io| {
        io.unset_req.call(unset_one(10));
        io.wb_set_req.call(20);
        io.set_req.call(sq_set_one(30));
    });
    dut.tick_reset();
    dut.tick();
    assert!(dut.handle.borrow().reg_scoreboard.iter().all(|&b| b));
}

// ---- Unset / Set / Bypass ----

#[test]
fn test_unset_visible_next_cycle_not_same_cycle() {
    let mut dut = make_sb();
    dut.cycle(|io| {
        io.unset_req.call(unset_one(10));
    });
    assert!(dut.handle.borrow().reg_scoreboard[10]);
    dut.tick();
    assert!(!dut.handle.borrow().reg_scoreboard[10]);
}

#[test]
fn test_set_visible_next_cycle() {
    let mut dut = make_sb();
    dut.cycle(|io| io.unset_req.call(unset_one(10)));
    dut.tick();
    assert!(!dut.handle.borrow().reg_scoreboard[10]);
    dut.cycle(|io| io.wb_set_req.call(10));
    dut.tick();
    assert!(dut.handle.borrow().reg_scoreboard[10]);
}

#[test]
fn test_squash_set_same_cycle_getreg_bypass() {
    let mut dut = make_sb();
    dut.cycle(|io| io.unset_req.call(unset_one(10)));
    dut.tick();
    assert!(!dut.handle.borrow().reg_scoreboard[10]);
    dut.cycle(|io| {
        io.set_req.call(sq_set_one(10));
        let resp = io.query_req.call(query_many(&[10]));
        assert!(resp.ready[0]);
    });
    dut.tick();
    assert!(dut.handle.borrow().reg_scoreboard[10]);
}

#[test]
fn test_earlier_unset_makes_getreg_return_0_same_cycle() {
    let mut dut = make_sb();
    dut.cycle(|io| {
        io.unset_req.call(unset_one(10));
        let resp = io.query_req.call(query_many(&[10]));
        assert!(!resp.ready[0]);
    });
}

#[test]
fn test_getreg_does_not_see_wb_set_same_cycle() {
    let mut dut = make_sb();
    dut.cycle(|io| io.unset_req.call(unset_one(10)));
    dut.tick();
    dut.cycle(|io| {
        io.wb_set_req.call(10);
        let resp = io.query_req.call(query_many(&[10]));
        assert!(!resp.ready[0]);
    });
    dut.tick();
    assert!(dut.handle.borrow().reg_scoreboard[10]);
}

#[test]
fn test_insert_ready_does_not_bypass_squash_but_bypasses_unset() {
    let mut dut = make_sb();
    dut.cycle(|io| io.unset_req.call(unset_one(10)));
    dut.tick();
    // Squash-set bypasses query_req, NOT insert_ready.
    dut.cycle(|io| {
        io.set_req.call(sq_set_one(10));
        assert!(io.query_req.call(query_many(&[10])).ready[0]);
        assert!(!io.insert_ready.call(10));
    });
    // Same-cycle unset blocks insert_ready.
    dut.cycle(|io| {
        io.unset_req.call(unset_one(11));
        assert!(!io.insert_ready.call(11));
    });
}

// ---- isAlwaysReady (Misc) ----

#[test]
fn test_misc_reg_always_ready_after_unset() {
    let mut dut = make_sb();
    let misc_base = dut.handle.borrow().misc_base;
    let mut req = RenameScoreboardUnsetReq::default();
    req.valid[0] = true;
    req.phys_reg[0] = PhysRegId {
        reg_class: REG_CLASS_MISC,
        index: 0,
        flat_index: misc_base,
    };
    dut.cycle(|io| io.unset_req.call(req));
    dut.tick();
    assert!(dut.handle.borrow().reg_scoreboard[misc_base]);
}

#[test]
fn test_misc_reg_getreg_returns_1() {
    let mut dut = make_sb();
    let misc_base = dut.handle.borrow().misc_base;
    dut.cycle(|io| {
        let resp = io.query_req.call(query_many(&[misc_base]));
        assert!(resp.ready[0]);
    });
}

#[test]
fn test_misc_reg_setreg_noop() {
    let mut dut = make_sb();
    let misc_base = dut.handle.borrow().misc_base;
    dut.cycle(|io| io.wb_set_req.call(misc_base));
    dut.tick();
    assert!(dut.handle.borrow().reg_scoreboard[misc_base]);
}

// ---- Priority arbitration (squash > unset > wb) ----

#[test]
fn test_squash_overrides_unset() {
    let mut dut = make_sb();
    dut.cycle(|io| {
        io.unset_req.call(unset_one(10));
        io.set_req.call(sq_set_one(10));
    });
    dut.tick();
    assert!(dut.handle.borrow().reg_scoreboard[10]);
}

#[test]
fn test_unset_overrides_wb() {
    let mut dut = make_sb();
    dut.cycle(|io| io.unset_req.call(unset_one(10)));
    dut.tick();
    assert!(!dut.handle.borrow().reg_scoreboard[10]);
    dut.cycle(|io| {
        io.unset_req.call(unset_one(10));
        io.wb_set_req.call(10);
    });
    dut.tick();
    assert!(!dut.handle.borrow().reg_scoreboard[10]);
}

#[test]
fn test_multiple_getreg_calls_same_cycle() {
    let mut dut = make_sb();
    dut.cycle(|io| io.unset_req.call(unset_one(10)));
    dut.tick();
    dut.cycle(|io| {
        let resp = io.query_req.call(query_many(&[10, 11, 10]));
        assert!(!resp.ready[0]);
        assert!(resp.ready[1]);
        assert!(!resp.ready[2]);
    });
}

#[test]
fn test_unset_then_set_lifecycle() {
    let mut dut = make_sb();
    assert!(dut.handle.borrow().reg_scoreboard[10]);
    dut.cycle(|io| io.unset_req.call(unset_one(10)));
    dut.tick();
    assert!(!dut.handle.borrow().reg_scoreboard[10]);
    dut.cycle(|io| io.wb_set_req.call(10));
    dut.tick();
    assert!(dut.handle.borrow().reg_scoreboard[10]);
}

#[test]
fn test_squash_recovery_reverses_busy_to_ready() {
    let mut dut = make_sb();
    dut.cycle(|io| io.unset_req.call(unset_one(10)));
    dut.tick();
    assert!(!dut.handle.borrow().reg_scoreboard[10]);
    dut.cycle(|io| io.set_req.call(sq_set_one(10)));
    dut.tick();
    assert!(dut.handle.borrow().reg_scoreboard[10]);
}

// ---- sb_reset explicit pulse ----

#[test]
fn test_sb_reset_valid_sets_all_bits_to_1() {
    let mut dut = make_sb();
    dut.cycle(|io| io.unset_req.call(unset_many(&[10, 11])));
    dut.tick();
    assert!(!dut.handle.borrow().reg_scoreboard[10]);
    assert!(!dut.handle.borrow().reg_scoreboard[11]);
    dut.cycle(|io| {
        assert!(io.sb_reset.rdy());
        io.sb_reset.call(());
        assert!(!io.sb_reset.rdy());
    });
    dut.tick();
    assert!(dut.handle.borrow().reg_scoreboard.iter().all(|&b| b));
}

#[test]
fn test_sb_reset_clears_all_pending_buffers() {
    let mut dut = make_sb();
    dut.cycle(|io| {
        io.unset_req.call(unset_one(10));
        io.wb_set_req.call(20);
        io.set_req.call(sq_set_one(30));
        io.sb_reset.call(());
    });
    dut.tick();
    assert!(dut.handle.borrow().reg_scoreboard[10]);
    assert!(dut.handle.borrow().reg_scoreboard.iter().all(|&b| b));
}

#[test]
fn test_design_params() {
    let expected_ren = NUM_PHYS_INT_REGS
        + NUM_PHYS_FLOAT_REGS
        + NUM_PHYS_VEC_REGS
        + NUM_PHYS_VEC_ELEM_REGS
        + NUM_PHYS_VEC_PRED_REGS
        + NUM_PHYS_MAT_REGS
        + NUM_PHYS_CC_REGS
        + NUM_PHYS_FFLAGS_REGS;
    let dut = make_sb();
    assert_eq!(dut.handle.borrow().misc_base, expected_ren);
    assert_eq!(NUM_PHYS_REGS, expected_ren + MAX_MISC_REGS);
    assert_eq!(SB_PENDING_UNSET_SIZE, MAX_WIDTH * MAX_DEST_REGS);
    assert_eq!(SB_PENDING_SQ_SET_SIZE, SQUASH_WIDTH * MAX_DEST_REGS);
}

// ---- ADR 0033: set_producer / get_producer ----

#[test]
fn test_state_producer_id_all_zero_after_reset() {
    let dut = make_sb();
    assert!(dut.handle.borrow().producer_id.iter().all(|&p| p == 0));
}

#[test]
fn test_set_producer_visible_next_cycle() {
    let mut dut = make_sb();
    dut.cycle(|io| io.set_producer.call((10, 5, 1)));
    assert_eq!(dut.handle.borrow().producer_id[10], 0);
    dut.tick();
    assert_eq!(dut.handle.borrow().producer_id[10], 5);
}

#[test]
fn test_set_producer_overwrites_previous() {
    let mut dut = make_sb();
    dut.cycle(|io| io.set_producer.call((10, 5, 1)));
    dut.tick();
    assert_eq!(dut.handle.borrow().producer_id[10], 5);
    dut.cycle(|io| io.set_producer.call((10, 30, 1)));
    dut.tick();
    assert_eq!(dut.handle.borrow().producer_id[10], 30);
}

#[test]
fn test_get_producer_returns_ready_after_reset() {
    let mut dut = make_sb();
    dut.cycle(|io| {
        let mut e = 0;
        while e < NUM_PHYS_REGS {
            let (ready, _, _) = io.get_producer.call(e);
            assert!(ready);
            e += 37;
        }
    });
}

#[test]
fn test_get_producer_returns_committed_value_when_not_ready() {
    let mut dut = make_sb();
    dut.cycle(|io| io.unset_req.call(unset_one(10)));
    dut.cycle(|io| io.set_producer.call((10, 7, 1)));
    dut.cycle(|io| {
        let (ready, pid, _) = io.get_producer.call(10);
        assert!(!ready);
        assert_eq!(pid, 7);
    });
}

#[test]
fn test_get_producer_same_cycle_bypass() {
    let mut dut = make_sb();
    dut.cycle(|io| io.unset_req.call(unset_one(10)));
    dut.cycle(|io| {
        io.set_producer.call((10, 7, 1));
        let (ready, pid, _) = io.get_producer.call(10);
        assert!(!ready);
        assert_eq!(pid, 7);
    });
}

#[test]
fn test_get_producer_bypass_overrides_stale_state() {
    let mut dut = make_sb();
    dut.cycle(|io| io.unset_req.call(unset_one(10)));
    dut.cycle(|io| io.set_producer.call((10, 5, 1)));
    dut.cycle(|io| {
        io.set_producer.call((10, 99, 1));
        let (ready, pid, _) = io.get_producer.call(10);
        assert!(!ready);
        assert_eq!(pid, 99);
    });
}

#[test]
fn test_get_producer_global_id_zero_is_valid_when_not_ready() {
    let mut dut = make_sb();
    dut.cycle(|io| io.unset_req.call(unset_one(10)));
    dut.cycle(|io| io.set_producer.call((10, 0, 1)));
    dut.cycle(|io| {
        let (ready, pid, _) = io.get_producer.call(10);
        assert!(!ready);
        assert_eq!(pid, 0);
    });
}

#[test]
fn test_wb_set_req_clears_producer_id() {
    let mut dut = make_sb();
    dut.cycle(|io| io.set_producer.call((20, 15, 1)));
    dut.tick();
    assert_eq!(dut.handle.borrow().producer_id[20], 15);
    dut.cycle(|io| io.wb_set_req.call(20));
    dut.tick();
    assert_eq!(dut.handle.borrow().producer_id[20], 0);
    assert!(dut.handle.borrow().reg_scoreboard[20]);
}

#[test]
fn test_set_reg_squash_clears_producer_id() {
    let mut dut = make_sb();
    dut.cycle(|io| io.set_producer.call((30, 12, 1)));
    dut.tick();
    assert_eq!(dut.handle.borrow().producer_id[30], 12);
    dut.cycle(|io| io.set_req.call(sq_set_one(30)));
    dut.tick();
    assert_eq!(dut.handle.borrow().producer_id[30], 0);
    assert!(dut.handle.borrow().reg_scoreboard[30]);
}

#[test]
fn test_unset_reg_preserves_producer_id() {
    let mut dut = make_sb();
    dut.cycle(|io| io.set_producer.call((10, 8, 1)));
    dut.tick();
    assert_eq!(dut.handle.borrow().producer_id[10], 8);
    dut.cycle(|io| io.unset_req.call(unset_one(10)));
    dut.tick();
    assert!(!dut.handle.borrow().reg_scoreboard[10]);
    assert_eq!(dut.handle.borrow().producer_id[10], 8);
}

#[test]
fn test_sim_reset_clears_producer_id() {
    let mut dut = make_sb();
    dut.cycle(|io| {
        io.set_producer.call((10, 5, 1));
        io.set_producer.call((20, 10, 1));
    });
    dut.tick();
    assert_eq!(dut.handle.borrow().producer_id[10], 5);
    dut.tick_reset();
    assert!(dut.handle.borrow().producer_id.iter().all(|&p| p == 0));
}

#[test]
fn test_sb_reset_clears_producer_id() {
    let mut dut = make_sb();
    dut.cycle(|io| io.set_producer.call((15, 3, 1)));
    dut.tick();
    assert_eq!(dut.handle.borrow().producer_id[15], 3);
    dut.cycle(|io| io.sb_reset.call(()));
    dut.tick();
    assert_eq!(dut.handle.borrow().producer_id[15], 0);
}

// ---- ADR-0057 §7: per-class production-peak burst ----

#[test]
fn test_int_burst_at_production_peak_accepted() {
    let mut dut = make_sb();
    let peak = dut.handle.borrow().wb_peak_per_class[0];
    assert_eq!(peak, 12);
    dut.cycle(|io| io.unset_req.call(unset_many(&[10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21])));
    dut.cycle(|io| {
        for i in 0..peak {
            io.wb_set_req.call(10 + i);
        }
    });
    dut.tick();
    let b = dut.handle.borrow();
    for i in 0..peak {
        assert!(b.reg_scoreboard[10 + i]);
    }
}

#[test]
#[should_panic(expected = "production peak")]
fn test_burst_beyond_peak_raises_not_silent() {
    let mut dut = make_sb();
    let peak = dut.handle.borrow().wb_peak_per_class[0];
    dut.cycle(|io| {
        for i in 0..=peak {
            io.wb_set_req.call(10 + i);
        }
    });
}

#[test]
fn test_int_burst_does_not_touch_float_partition() {
    let mut dut = make_sb();
    let peak = dut.handle.borrow().wb_peak_per_class[0];
    dut.cycle(|io| io.unset_req.call(unset_one(266)));
    dut.cycle(|io| {
        for i in 0..peak {
            io.wb_set_req.call(10 + i);
        }
        io.wb_set_req.call(266);
    });
    dut.tick();
    assert!(dut.handle.borrow().reg_scoreboard[266]);
}

// ---- Ratchet checklist extras ----

#[test]
fn test_schedule_seed_invariance() {
    fn run(seed: Option<u64>) -> Vec<(bool, usize, u16)> {
        let mut dut = Harness::new(seed);
        let mut trace = Vec::new();
        dut.cycle(|io| {
            io.unset_req.call(unset_one(10));
            io.set_producer.call((10, 7, 1));
            trace.push(io.get_producer.call(10));
        });
        dut.cycle(|io| {
            trace.push(io.get_producer.call(10));
            io.wb_set_req_from_lsq.call(10);
        });
        dut.cycle(|io| {
            trace.push(io.get_producer.call(10));
        });
        trace
    }
    assert_eq!(run(None), run(Some(42)));
    assert_eq!(run(None), run(Some(7)));
}

#[test]
fn test_fst_trace_smoke() {
    let mut dut = make_sb();
    let path = std::env::temp_dir().join("nova_scoreboard_trace.fst");
    dut.sim.trace_fst(&path).expect("trace starts");
    dut.cycle(|io| {
        io.unset_req.call(unset_one(10));
        io.set_producer.call((10, 3, 1));
    });
    dut.tick();
    dut.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
