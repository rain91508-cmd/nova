//! Block-level tests for StoreSet, converted from
//! `o3-block-tests/StoreSet/test_store_set_cl.py`.

use nova::cl::params::{LFST_SIZE, SQ_SIZE, SSIT_SIZE, STORE_SET_CLEAR_PERIOD};
use nova::cl::store_set::{
    ClearLfstReq, PopulateLfstReq, StoreSet, StoreSetPrediction, StoreSetSquashReq, ViolationReq,
};
use ratchet::{bind, Caller, CompHandle, Sim};
use std::collections::HashSet;

#[derive(Clone)]
struct Io {
    check_inst: Caller<u64, StoreSetPrediction>,
    query_ssit_idx: Caller<u64, usize>,
    violation: Caller<ViolationReq, ()>,
    populate_lfst: Caller<PopulateLfstReq, ()>,
    clear_lfst: Caller<ClearLfstReq, ()>,
    squash: Caller<StoreSetSquashReq, ()>,
}

struct Harness {
    sim: Sim,
    handle: CompHandle<StoreSet<SSIT_SIZE, LFST_SIZE, SQ_SIZE, SQ_SIZE>>,
    io: Io,
}

impl Harness {
    fn new(clear_period: u64, seed: Option<u64>) -> Self {
        type Ss = StoreSet<SSIT_SIZE, LFST_SIZE, SQ_SIZE, SQ_SIZE>;
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let handle = sim.add_named("ss", Ss::construct_default(clear_period));
        let mut io = Io {
            check_inst: Caller::unbound(),
            query_ssit_idx: Caller::unbound(),
            violation: Caller::unbound(),
            populate_lfst: Caller::unbound(),
            clear_lfst: Caller::unbound(),
            squash: Caller::unbound(),
        };
        bind(&mut io.check_inst, &handle, Ss::check_inst_ref());
        bind(&mut io.query_ssit_idx, &handle, Ss::query_ssit_idx_ref());
        bind(&mut io.violation, &handle, Ss::violation_ref());
        bind(&mut io.populate_lfst, &handle, Ss::populate_lfst_ref());
        bind(&mut io.clear_lfst, &handle, Ss::clear_lfst_ref());
        bind(&mut io.squash, &handle, Ss::squash_ref());
        sim.declare_external(&io.check_inst);
        sim.declare_external(&io.query_ssit_idx);
        sim.declare_external(&io.violation);
        sim.declare_external(&io.populate_lfst);
        sim.declare_external(&io.clear_lfst);
        sim.declare_external(&io.squash);
        sim.elaborate().expect("elaborate StoreSet");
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

    fn storelist(&self) -> HashSet<usize> {
        let b = self.handle.borrow();
        (0..SQ_SIZE).filter(|&i| b.store_list_valid[i]).collect()
    }
}

fn make_ss() -> Harness {
    Harness::new(STORE_SET_CLEAR_PERIOD, None)
}

// ---- TestReset ----

#[test]
fn test_ssit_all_invalid_after_reset() {
    let dut = make_ss();
    assert!(dut.handle.borrow().ssit_valid.iter().all(|&v| !v));
}

#[test]
fn test_lfst_all_invalid_after_reset() {
    let dut = make_ss();
    assert!(dut.handle.borrow().valid_lfst.iter().all(|&v| !v));
}

#[test]
fn test_storelist_empty_after_reset() {
    let dut = make_ss();
    assert!(dut.storelist().is_empty());
}

#[test]
fn test_clearcounter_zero_after_reset() {
    let dut = make_ss();
    assert_eq!(dut.handle.borrow().clear_counter, 0);
}

// ---- TestCheckInst ----

#[test]
fn test_check_inst_no_prediction_after_reset() {
    let mut dut = make_ss();
    dut.cycle(|io| {
        let p = io.check_inst.call(0x1000);
        assert!(!p.valid);
        assert_eq!(p.ssid, 0);
        assert_eq!(p.sq_idx, 0);
    });
}

#[test]
fn test_check_inst_no_prediction_after_training_only() {
    let mut dut = make_ss();
    dut.cycle(|io| {
        io.violation.call(ViolationReq {
            store_pc: 0x2000,
            load_pc: 0x1000,
        });
    });
    dut.cycle(|io| {
        let p = io.check_inst.call(0x1000);
        assert!(!p.valid);
        assert_ne!(p.ssid, 0, "ssid should be non-zero after violation training");
        assert_eq!(p.sq_idx, 0);
    });
}

#[test]
fn test_check_inst_returns_producer_after_training() {
    let mut dut = make_ss();
    dut.cycle(|io| {
        io.violation.call(ViolationReq {
            store_pc: 0x2000,
            load_pc: 0x1000,
        });
    });
    let mut ssid = 0;
    dut.cycle(|io| {
        let p = io.check_inst.call(0x2000);
        ssid = p.ssid;
        io.populate_lfst.call(PopulateLfstReq { ssid, sq_idx: 2 });
    });
    dut.cycle(|io| {
        let p = io.check_inst.call(0x1000);
        assert!(p.valid);
        assert_eq!(p.ssid, ssid);
        assert_eq!(p.sq_idx, 2);
    });
}

// ---- TestViolation ----

#[test]
fn test_violation_callee_ifc_exists() {
    let mut dut = make_ss();
    dut.cycle(|io| assert!(io.violation.rdy()));
}

#[test]
fn test_violation_sets_ssit_entries() {
    let mut dut = make_ss();
    let mut ld_idx = 0;
    let mut st_idx = 0;
    dut.cycle(|io| {
        ld_idx = io.query_ssit_idx.call(0x1000);
        st_idx = io.query_ssit_idx.call(0x2000);
        io.violation.call(ViolationReq {
            store_pc: 0x2000,
            load_pc: 0x1000,
        });
    });
    dut.tick();
    let b = dut.handle.borrow();
    assert!(b.ssit_valid[ld_idx]);
    assert!(b.ssit_valid[st_idx]);
    assert_eq!(b.ssit_ssid[ld_idx], b.ssit_ssid[st_idx]);
}

#[test]
fn test_violation_increments_clear_counter() {
    let mut dut = make_ss();
    dut.cycle(|io| {
        io.violation.call(ViolationReq {
            store_pc: 0x2000,
            load_pc: 0x1000,
        });
    });
    dut.tick();
    assert_eq!(dut.handle.borrow().clear_counter, 1);
}

#[test]
fn test_violation_two_distinct_storesets() {
    let mut dut = make_ss();
    let mut idx1 = 0;
    let mut idx2 = 0;
    dut.cycle(|io| {
        idx1 = io.query_ssit_idx.call(0x1400);
        idx2 = io.query_ssit_idx.call(0x1800);
        io.violation.call(ViolationReq {
            store_pc: 0x2400,
            load_pc: 0x1400,
        });
    });
    dut.cycle(|io| {
        io.violation.call(ViolationReq {
            store_pc: 0x2800,
            load_pc: 0x1800,
        });
    });
    dut.tick();
    let b = dut.handle.borrow();
    assert!(b.ssit_valid[idx1]);
    assert!(b.ssit_valid[idx2]);
}

// ---- TestPopulateLfst ----

#[test]
fn test_populate_lfst_callee_ifc_exists() {
    let mut dut = make_ss();
    dut.cycle(|io| assert!(io.populate_lfst.rdy()));
}

#[test]
fn test_populate_lfst_updates_lfst() {
    let mut dut = make_ss();
    dut.cycle(|io| {
        io.violation.call(ViolationReq {
            store_pc: 0x2000,
            load_pc: 0x1000,
        });
    });
    let mut ssid = 0;
    dut.cycle(|io| {
        ssid = io.check_inst.call(0x2000).ssid;
        io.populate_lfst.call(PopulateLfstReq { ssid, sq_idx: 2 });
    });
    dut.tick();
    assert!(dut.handle.borrow().valid_lfst[ssid]);
    assert_eq!(dut.handle.borrow().lfst[ssid], 2);
    assert!(dut.storelist().contains(&2));
}

#[test]
fn test_populate_lfst_accumulates_multiple() {
    let mut dut = make_ss();
    dut.cycle(|io| {
        io.violation.call(ViolationReq {
            store_pc: 0x2000,
            load_pc: 0x1000,
        });
    });
    let mut ssid = 0;
    dut.cycle(|io| {
        ssid = io.check_inst.call(0x2000).ssid;
        io.populate_lfst.call(PopulateLfstReq { ssid, sq_idx: 0 });
    });
    dut.cycle(|io| {
        io.populate_lfst.call(PopulateLfstReq { ssid, sq_idx: 1 });
    });
    dut.tick();
    let sl = dut.storelist();
    assert!(sl.contains(&0));
    assert!(sl.contains(&1));
    assert_eq!(dut.handle.borrow().lfst[ssid], 1);
}

// ---- TestSquash ----

#[test]
fn test_squash_callee_ifc_exists() {
    let mut dut = make_ss();
    dut.cycle(|io| assert!(io.squash.rdy()));
}

#[test]
fn test_squash_invalidates_younger_stores() {
    let mut dut = make_ss();
    dut.cycle(|io| {
        io.violation.call(ViolationReq {
            store_pc: 0x2000,
            load_pc: 0x1000,
        });
    });
    let mut ssid = 0;
    dut.cycle(|io| {
        ssid = io.check_inst.call(0x2000).ssid;
        io.populate_lfst.call(PopulateLfstReq { ssid, sq_idx: 0 });
    });
    dut.cycle(|io| {
        io.populate_lfst.call(PopulateLfstReq { ssid, sq_idx: 1 });
    });
    dut.cycle(|io| {
        io.squash.call(StoreSetSquashReq {
            sq_base: 0,
            tail_local: 2,
            first_off: Some(0),
            last_off: Some(0),
            tid: 0,
        });
    });
    dut.tick();
    let sl = dut.storelist();
    assert!(sl.contains(&0));
    assert!(!sl.contains(&1));
    assert_eq!(dut.handle.borrow().lfst[ssid], 0);
}

#[test]
fn test_squash_noop_when_no_younger_stores() {
    let mut dut = make_ss();
    dut.cycle(|io| {
        io.violation.call(ViolationReq {
            store_pc: 0x2000,
            load_pc: 0x1000,
        });
    });
    let mut ssid = 0;
    dut.cycle(|io| {
        ssid = io.check_inst.call(0x2000).ssid;
        io.populate_lfst.call(PopulateLfstReq { ssid, sq_idx: 0 });
    });
    dut.cycle(|io| {
        io.squash.call(StoreSetSquashReq {
            sq_base: 0,
            tail_local: 1,
            first_off: None,
            last_off: None,
            tid: 0,
        });
    });
    dut.tick();
    assert!(dut.storelist().contains(&0));
    assert_eq!(dut.handle.borrow().lfst[ssid], 0);
}

#[test]
fn test_squash_invalidates_lfst_when_no_survivors() {
    let mut dut = make_ss();
    dut.cycle(|io| {
        io.violation.call(ViolationReq {
            store_pc: 0x2000,
            load_pc: 0x1000,
        });
    });
    let mut ssid = 0;
    dut.cycle(|io| {
        ssid = io.check_inst.call(0x2000).ssid;
        io.populate_lfst.call(PopulateLfstReq { ssid, sq_idx: 0 });
    });
    dut.cycle(|io| {
        io.squash.call(StoreSetSquashReq {
            sq_base: 0,
            tail_local: 1,
            first_off: Some(0),
            last_off: Some(0),
            tid: 0,
        });
    });
    dut.tick();
    assert!(!dut.storelist().contains(&0));
    assert!(!dut.handle.borrow().valid_lfst[ssid]);
}

#[test]
fn test_squash_recompute_positional_youngest_survivor() {
    let mut dut = make_ss();
    dut.cycle(|io| {
        io.violation.call(ViolationReq {
            store_pc: 0x2000,
            load_pc: 0x1000,
        });
    });
    let mut ssid = 0;
    dut.cycle(|io| {
        ssid = io.check_inst.call(0x2000).ssid;
    });
    for sq_idx in [0usize, 5, 9] {
        dut.cycle(|io| {
            io.populate_lfst.call(PopulateLfstReq { ssid, sq_idx });
        });
    }
    dut.cycle(|io| {
        io.squash.call(StoreSetSquashReq {
            sq_base: 0,
            tail_local: 10,
            first_off: Some(0),
            last_off: Some(2),
            tid: 0,
        });
    });
    dut.tick();
    let sl = dut.storelist();
    assert!(!sl.contains(&9));
    assert!(sl.contains(&5));
    assert!(sl.contains(&0));
    assert_eq!(dut.handle.borrow().lfst[ssid], 5);
    assert!(dut.handle.borrow().valid_lfst[ssid]);
}

#[test]
fn test_squash_recompute_wraparound() {
    let mut dut = make_ss();
    dut.cycle(|io| {
        io.violation.call(ViolationReq {
            store_pc: 0x2000,
            load_pc: 0x1000,
        });
    });
    let mut ssid = 0;
    dut.cycle(|io| {
        ssid = io.check_inst.call(0x2000).ssid;
    });
    for sq_idx in [20usize, 31] {
        dut.cycle(|io| {
            io.populate_lfst.call(PopulateLfstReq { ssid, sq_idx });
        });
    }
    dut.cycle(|io| {
        io.squash.call(StoreSetSquashReq {
            sq_base: 0,
            tail_local: 1,
            first_off: Some(0),
            last_off: Some(1),
            tid: 0,
        });
    });
    dut.tick();
    let sl = dut.storelist();
    assert!(!sl.contains(&31));
    assert!(sl.contains(&20));
    assert_eq!(dut.handle.borrow().lfst[ssid], 20);
}

#[test]
fn test_squash_recompute_multi_ssid() {
    let mut dut = make_ss();
    dut.cycle(|io| {
        io.violation.call(ViolationReq {
            store_pc: 0x2000,
            load_pc: 0x1000,
        });
    });
    let mut ssid_x = 0;
    dut.cycle(|io| {
        ssid_x = io.check_inst.call(0x2000).ssid;
        io.violation.call(ViolationReq {
            store_pc: 0x2800,
            load_pc: 0x1800,
        });
    });
    let mut ssid_z = 0;
    dut.cycle(|io| {
        ssid_z = io.check_inst.call(0x2800).ssid;
    });
    assert_ne!(ssid_x, ssid_z);
    for (sq_idx, ssid) in [(0, ssid_x), (3, ssid_z), (9, ssid_x), (12, ssid_z)] {
        dut.cycle(|io| {
            io.populate_lfst.call(PopulateLfstReq { ssid, sq_idx });
        });
    }
    dut.cycle(|io| {
        io.squash.call(StoreSetSquashReq {
            sq_base: 0,
            tail_local: 13,
            first_off: Some(0),
            last_off: Some(3),
            tid: 0,
        });
    });
    dut.tick();
    let sl = dut.storelist();
    assert!(!sl.contains(&9));
    assert!(!sl.contains(&12));
    assert_eq!(dut.handle.borrow().lfst[ssid_x], 0);
    assert_eq!(dut.handle.borrow().lfst[ssid_z], 3);
}

// ---- TestClearCounter ----

#[test]
fn test_ssit_cleared_at_threshold() {
    let mut dut = Harness::new(2, None);
    dut.cycle(|io| {
        io.violation.call(ViolationReq {
            store_pc: 0x2000,
            load_pc: 0x1000,
        });
    });
    dut.tick();
    assert_eq!(dut.handle.borrow().clear_counter, 1);
    dut.cycle(|io| {
        io.violation.call(ViolationReq {
            store_pc: 0x3000,
            load_pc: 0x4000,
        });
    });
    dut.tick();
    assert_eq!(dut.handle.borrow().clear_counter, 0);
    assert!(dut.handle.borrow().ssit_valid.iter().all(|&v| !v));
}

// ---- Extras: clear_lfst, reset-and-rerun, seed invariance, FST ----

#[test]
fn test_clear_lfst_guards_younger_store() {
    let mut dut = make_ss();
    dut.cycle(|io| {
        io.violation.call(ViolationReq {
            store_pc: 0x2000,
            load_pc: 0x1000,
        });
    });
    let mut ssid = 0;
    dut.cycle(|io| {
        ssid = io.check_inst.call(0x2000).ssid;
        io.populate_lfst.call(PopulateLfstReq { ssid, sq_idx: 1 });
    });
    dut.cycle(|io| {
        io.populate_lfst.call(PopulateLfstReq { ssid, sq_idx: 2 });
    });
    // Clearing older sq_idx=1 removes storeList[1] but must keep LFST[ssid]==2.
    dut.cycle(|io| {
        io.clear_lfst.call(ClearLfstReq { ssid, sq_idx: 1 });
    });
    dut.tick();
    assert!(!dut.storelist().contains(&1));
    assert!(dut.handle.borrow().valid_lfst[ssid]);
    assert_eq!(dut.handle.borrow().lfst[ssid], 2);
    // Clearing current sq_idx=2 invalidates LFST[ssid].
    dut.cycle(|io| {
        io.clear_lfst.call(ClearLfstReq { ssid, sq_idx: 2 });
    });
    dut.tick();
    assert!(!dut.handle.borrow().valid_lfst[ssid]);
}

#[test]
fn test_reset_and_rerun() {
    let mut dut = make_ss();
    dut.cycle(|io| {
        io.violation.call(ViolationReq {
            store_pc: 0x2000,
            load_pc: 0x1000,
        });
    });
    dut.tick();
    assert_eq!(dut.handle.borrow().clear_counter, 1);
    dut.tick_reset();
    assert_eq!(dut.handle.borrow().clear_counter, 0);
    assert!(dut.handle.borrow().ssit_valid.iter().all(|&v| !v));
}

#[test]
fn test_schedule_seed_invariance() {
    fn run(seed: Option<u64>) -> Vec<usize> {
        let mut dut = Harness::new(STORE_SET_CLEAR_PERIOD, seed);
        let mut out = Vec::new();
        dut.cycle(|io| {
            io.violation.call(ViolationReq {
                store_pc: 0x2000,
                load_pc: 0x1000,
            });
        });
        let mut ssid = 0;
        dut.cycle(|io| {
            ssid = io.check_inst.call(0x1000).ssid;
            out.push(ssid);
            io.populate_lfst.call(PopulateLfstReq { ssid, sq_idx: 4 });
        });
        dut.cycle(|io| {
            let p = io.check_inst.call(0x1000);
            out.push(p.valid as usize);
            out.push(p.sq_idx);
        });
        out
    }
    assert_eq!(run(None), run(Some(42)));
    assert_eq!(run(None), run(Some(7)));
}

#[test]
fn test_fst_trace_smoke() {
    let mut dut = make_ss();
    let path = std::env::temp_dir().join("nova_store_set_trace.fst");
    dut.sim.trace_fst(&path).expect("trace starts");
    dut.cycle(|io| {
        io.violation.call(ViolationReq {
            store_pc: 0x2000,
            load_pc: 0x1000,
        });
    });
    dut.tick();
    dut.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
