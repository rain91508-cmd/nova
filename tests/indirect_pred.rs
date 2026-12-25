//! Block-level tests for SimpleIndirectPredictor.

use nova::cl::indirect_pred::SimpleIndirectPredictor;
use nova::cl::types::{
    BranchType, IPredCommitReq, IPredCorrectReq, IPredLookupReq, IPredLookupResp,
    IPredSpecUpdateReq, IPredSquashToReq,
};
use ratchet::{bind, Caller, CompHandle, Sim};

#[derive(Clone)]
struct Io {
    lookup: Caller<IPredLookupReq, IPredLookupResp>,
    spec_update: Caller<IPredSpecUpdateReq, ()>,
    correct: Caller<IPredCorrectReq, ()>,
    squash_to: Caller<IPredSquashToReq, ()>,
    commit: Caller<IPredCommitReq, ()>,
    ckpt_empty: Caller<usize, bool>,
    ckpt_head: Caller<usize, Option<usize>>,
    ckpt_count: Caller<usize, usize>,
}

struct Harness<const SETS: usize = 16, const ASSOC: usize = 4, const NT: usize = 1> {
    sim: Sim,
    handle: CompHandle<SimpleIndirectPredictor<SETS, ASSOC, NT, 16>>,
    io: Io,
}

impl<const SETS: usize, const ASSOC: usize, const NT: usize> Harness<SETS, ASSOC, NT> {
    fn new(seed: Option<u64>) -> Self {
        type Ip<const S: usize, const A: usize, const T: usize> =
            SimpleIndirectPredictor<S, A, T, 16>;
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let handle = sim.add_named("ipred", Ip::<SETS, ASSOC, NT>::construct_default());
        let mut io = Io {
            lookup: Caller::unbound(),
            spec_update: Caller::unbound(),
            correct: Caller::unbound(),
            squash_to: Caller::unbound(),
            commit: Caller::unbound(),
            ckpt_empty: Caller::unbound(),
            ckpt_head: Caller::unbound(),
            ckpt_count: Caller::unbound(),
        };
        bind(
            &mut io.lookup,
            &handle,
            Ip::<SETS, ASSOC, NT>::lookup_req_ref(),
        );
        bind(
            &mut io.spec_update,
            &handle,
            Ip::<SETS, ASSOC, NT>::spec_update_req_ref(),
        );
        bind(
            &mut io.correct,
            &handle,
            Ip::<SETS, ASSOC, NT>::correct_req_ref(),
        );
        bind(
            &mut io.squash_to,
            &handle,
            Ip::<SETS, ASSOC, NT>::squash_to_req_ref(),
        );
        bind(
            &mut io.commit,
            &handle,
            Ip::<SETS, ASSOC, NT>::commit_req_ref(),
        );
        bind(
            &mut io.ckpt_empty,
            &handle,
            Ip::<SETS, ASSOC, NT>::checkpoint_empty_req_ref(),
        );
        bind(
            &mut io.ckpt_head,
            &handle,
            Ip::<SETS, ASSOC, NT>::checkpoint_head_req_ref(),
        );
        bind(
            &mut io.ckpt_count,
            &handle,
            Ip::<SETS, ASSOC, NT>::checkpoint_count_ref(),
        );
        sim.declare_external(&io.lookup);
        sim.declare_external(&io.spec_update);
        sim.declare_external(&io.correct);
        sim.declare_external(&io.squash_to);
        sim.declare_external(&io.commit);
        sim.declare_external(&io.ckpt_empty);
        sim.declare_external(&io.ckpt_head);
        sim.declare_external(&io.ckpt_count);
        sim.elaborate().expect("elaborate SimpleIndirectPredictor");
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

#[test]
fn test_cold_lookup_misses_and_allocates_checkpoint() {
    let mut dut = Harness::<16, 4, 1>::new(None);
    dut.cycle(|io| {
        let r = io.lookup.call(IPredLookupReq {
            valid: true,
            pc: 0x1000,
            tid: 0,
        });
        assert!(!r.hit);
        assert_eq!(r.target, 0);
    });
    dut.cycle(|io| {
        assert!(!io.ckpt_empty.call(0));
        assert_eq!(io.ckpt_count.call(0), 1);
    });
}

#[test]
fn test_correct_installs_target_and_updates_histories() {
    let mut dut = Harness::<16, 4, 1>::new(None);
    let mut idx = 0;
    dut.cycle(|io| {
        idx = io
            .lookup
            .call(IPredLookupReq {
                valid: true,
                pc: 0x1000,
                tid: 0,
            })
            .bb_idx;
    });
    dut.cycle(|io| {
        io.correct.call(IPredCorrectReq {
            valid: true,
            pc: 0x1000,
            tid: 0,
            taken: true,
            target: 0x5000,
            br_type: BranchType::IndirectUncond,
            bb_idx: idx,
        });
    });
    dut.tick();
    assert_eq!(dut.handle.borrow().ghr[0], 1);
    // Rewind history back to 0 via squash_to so we query the exact set where 0x5000 installed.
    dut.cycle(|io| {
        io.squash_to.call(IPredSquashToReq {
            valid: true,
            tid: 0,
            bb_idx: Some(idx),
        });
    });
    dut.cycle(|io| {
        let r = io.lookup.call(IPredLookupReq {
            valid: true,
            pc: 0x1000,
            tid: 0,
        });
        assert!(r.hit);
        assert_eq!(r.target, 0x5000);
    });
}

#[test]
fn test_spec_update_and_squash_to_restore() {
    let mut dut = Harness::<16, 4, 1>::new(None);
    let mut c0 = 0;
    dut.cycle(|io| {
        c0 = io
            .lookup
            .call(IPredLookupReq {
                valid: true,
                pc: 0x2000,
                tid: 0,
            })
            .bb_idx;
        io.spec_update.call(IPredSpecUpdateReq {
            valid: true,
            pc: 0x2000,
            tid: 0,
            taken: true,
            target: 0x3005,
            br_type: BranchType::IndirectUncond,
            bb_idx: c0,
        });
    });
    dut.tick();
    assert_eq!(dut.handle.borrow().ghr[0], 1);
    assert_eq!(dut.handle.borrow().path_hist[0], 5);
    dut.cycle(|io| {
        io.lookup.call(IPredLookupReq {
            valid: true,
            pc: 0x3004,
            tid: 0,
        });
    });
    dut.cycle(|io| {
        assert_eq!(io.ckpt_count.call(0), 2);
        io.squash_to.call(IPredSquashToReq {
            valid: true,
            tid: 0,
            bb_idx: Some(c0),
        });
    });
    dut.cycle(|io| {
        assert_eq!(io.ckpt_count.call(0), 1);
    });
    assert_eq!(dut.handle.borrow().ghr[0], 0);
    assert_eq!(dut.handle.borrow().path_hist[0], 0);
}

#[test]
fn test_squash_to_none_clears_all_checkpoints_and_commit_releases_head() {
    let mut dut = Harness::<16, 4, 1>::new(None);
    let mut c0 = 0;
    let mut c1 = 0;
    dut.cycle(|io| {
        c0 = io
            .lookup
            .call(IPredLookupReq {
                valid: true,
                pc: 0x100,
                tid: 0,
            })
            .bb_idx;
        c1 = io
            .lookup
            .call(IPredLookupReq {
                valid: true,
                pc: 0x200,
                tid: 0,
            })
            .bb_idx;
    });
    dut.cycle(|io| {
        assert_eq!(io.ckpt_head.call(0), Some(c0));
        io.commit.call(IPredCommitReq {
            valid: true,
            tid: 0,
            bb_idx: c0,
        });
    });
    dut.cycle(|io| {
        assert_eq!(io.ckpt_head.call(0), Some(c1));
        io.squash_to.call(IPredSquashToReq {
            valid: true,
            tid: 0,
            bb_idx: None,
        });
    });
    dut.cycle(|io| {
        assert!(io.ckpt_empty.call(0));
    });
}

#[test]
fn test_lru_eviction_in_two_way_set() {
    let mut dut = Harness::<1, 2, 1>::new(None);
    // 1 set, 2 ways: install 3 distinct tags with taken=false so ghr stays 0.
    for (pc, tgt) in [(0x10u64, 0xA000u64), (0x20, 0xB000), (0x30, 0xC000)] {
        let mut idx = 0;
        dut.cycle(|io| {
            idx = io
                .lookup
                .call(IPredLookupReq {
                    valid: true,
                    pc,
                    tid: 0,
                })
                .bb_idx;
        });
        dut.cycle(|io| {
            io.correct.call(IPredCorrectReq {
                valid: true,
                pc,
                tid: 0,
                taken: false,
                target: tgt,
                br_type: BranchType::IndirectUncond,
                bb_idx: idx,
            });
        });
    }
    dut.cycle(|io| {
        assert!(!io.lookup.call(IPredLookupReq { valid: true, pc: 0x10, tid: 0 }).hit);
        let r2 = io.lookup.call(IPredLookupReq { valid: true, pc: 0x20, tid: 0 });
        assert!(r2.hit && r2.target == 0xB000);
        let r3 = io.lookup.call(IPredLookupReq { valid: true, pc: 0x30, tid: 0 });
        assert!(r3.hit && r3.target == 0xC000);
    });
}

#[test]
fn test_reset_and_rerun() {
    let mut dut = Harness::<16, 4, 1>::new(None);
    dut.cycle(|io| {
        io.spec_update.call(IPredSpecUpdateReq {
            valid: true,
            pc: 0x1000,
            tid: 0,
            taken: true,
            target: 0x2007,
            br_type: BranchType::IndirectUncond,
            bb_idx: 0,
        });
    });
    dut.tick();
    assert_eq!(dut.handle.borrow().ghr[0], 1);
    dut.tick_reset();
    assert_eq!(dut.handle.borrow().ghr[0], 0);
    assert_eq!(dut.handle.borrow().path_hist[0], 0);
}

#[test]
fn test_schedule_seed_invariance() {
    fn run(seed: Option<u64>) -> (bool, u64, u64) {
        let mut dut = Harness::<16, 4, 1>::new(seed);
        let mut idx = 0;
        dut.cycle(|io| {
            idx = io
                .lookup
                .call(IPredLookupReq {
                    valid: true,
                    pc: 0x1000,
                    tid: 0,
                })
                .bb_idx;
        });
        dut.cycle(|io| {
            io.correct.call(IPredCorrectReq {
                valid: true,
                pc: 0x1000,
                tid: 0,
                taken: false,
                target: 0x4321,
                br_type: BranchType::IndirectUncond,
                bb_idx: idx,
            });
        });
        let mut hit_tgt = (false, 0);
        dut.cycle(|io| {
            let r = io.lookup.call(IPredLookupReq {
                valid: true,
                pc: 0x1000,
                tid: 0,
            });
            hit_tgt = (r.hit, r.target);
        });
        let g = dut.handle.borrow().ghr[0]; (hit_tgt.0, hit_tgt.1, g)
    }
    assert_eq!(run(None), run(Some(42)));
    assert_eq!(run(None), run(Some(7)));
}

#[test]
fn test_fst_trace_smoke() {
    let mut dut = Harness::<16, 4, 1>::new(None);
    let path = std::env::temp_dir().join("nova_ipred_trace.fst");
    dut.sim.trace_fst(&path).expect("trace starts");
    dut.cycle(|io| {
        io.lookup.call(IPredLookupReq {
            valid: true,
            pc: 0x1000,
            tid: 0,
        });
    });
    dut.tick();
    dut.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
