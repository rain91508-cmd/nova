//! Block-level tests for FreeList, converted from
//! `o3-block-tests/Rename/test_free_list_cl.py`.

use nova::cl::free_list::FreeList;
use nova::cl::params::{ALLOC_WIDTH, NUM_RENAMEABLE_CLASSES};
use nova::cl::types::{
    CommitFreeListReq, PhysRegId, RenameFreeListReq, RenameFreeListResp, PHYS_REG_ZERO,
};
use ratchet::{bind, Caller, CompHandle, Sim};

const DEFAULT_REGS: [usize; NUM_RENAMEABLE_CLASSES] = [16, 16, 8, 8, 4, 2, 0, 8];
const ZERO_CONSUMED: [usize; NUM_RENAMEABLE_CLASSES] = [0; NUM_RENAMEABLE_CLASSES];

#[derive(Clone)]
struct Io {
    alloc_req: Caller<RenameFreeListReq<ALLOC_WIDTH>, RenameFreeListResp<ALLOC_WIDTH>>,
    free_req: Caller<CommitFreeListReq<ALLOC_WIDTH>, ()>,
    clear_alloc: Caller<(), ()>,
    get_count: Caller<usize, usize>,
    get_head: Caller<usize, usize>,
    get_tail: Caller<usize, usize>,
    is_empty: Caller<usize, bool>,
    get_free_list_entry: Caller<(usize, usize), PhysRegId>,
}

struct Harness {
    sim: Sim,
    _handle: CompHandle<FreeList<16, ALLOC_WIDTH>>,
    io: Io,
}

impl Harness {
    fn new(num_phys_regs: [usize; NUM_RENAMEABLE_CLASSES], seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let handle = sim.add_named(
            "fl",
            FreeList::<16, ALLOC_WIDTH>::construct(num_phys_regs, ZERO_CONSUMED),
        );
        let mut io = Io {
            alloc_req: Caller::unbound(),
            free_req: Caller::unbound(),
            clear_alloc: Caller::unbound(),
            get_count: Caller::unbound(),
            get_head: Caller::unbound(),
            get_tail: Caller::unbound(),
            is_empty: Caller::unbound(),
            get_free_list_entry: Caller::unbound(),
        };
        bind(&mut io.alloc_req, &handle, FreeList::<16, ALLOC_WIDTH>::alloc_req_ref());
        bind(&mut io.free_req, &handle, FreeList::<16, ALLOC_WIDTH>::free_req_ref());
        bind(&mut io.clear_alloc, &handle, FreeList::<16, ALLOC_WIDTH>::clear_alloc_ref());
        bind(&mut io.get_count, &handle, FreeList::<16, ALLOC_WIDTH>::get_count_ref());
        bind(&mut io.get_head, &handle, FreeList::<16, ALLOC_WIDTH>::get_head_ref());
        bind(&mut io.get_tail, &handle, FreeList::<16, ALLOC_WIDTH>::get_tail_ref());
        bind(&mut io.is_empty, &handle, FreeList::<16, ALLOC_WIDTH>::is_empty_ref());
        bind(
            &mut io.get_free_list_entry,
            &handle,
            FreeList::<16, ALLOC_WIDTH>::get_free_list_entry_ref(),
        );
        sim.declare_external(&io.alloc_req);
        sim.declare_external(&io.free_req);
        sim.declare_external(&io.clear_alloc);
        sim.declare_external(&io.get_count);
        sim.declare_external(&io.get_head);
        sim.declare_external(&io.get_tail);
        sim.declare_external(&io.is_empty);
        sim.declare_external(&io.get_free_list_entry);
        sim.elaborate().expect("elaborate FreeList");
        Harness {
            sim,
            _handle: handle,
            io,
        }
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

fn make_fl() -> Harness {
    Harness::new(DEFAULT_REGS, None)
}

fn make_alloc_req(classes: &[usize]) -> RenameFreeListReq<ALLOC_WIDTH> {
    let mut req = RenameFreeListReq::default();
    for (i, &c) in classes.iter().enumerate() {
        req.valid[i] = true;
        req.reg_class[i] = c;
    }
    req
}

fn make_phys_reg(reg_class: usize, index: usize) -> PhysRegId {
    let offsets = [0usize, 16, 32, 40, 48, 52, 54, 54];
    let flat = offsets[reg_class] + index;
    PhysRegId {
        reg_class,
        index,
        flat_index: flat,
    }
}

fn make_free_req(regs: &[PhysRegId]) -> CommitFreeListReq<ALLOC_WIDTH> {
    let mut req = CommitFreeListReq::default();
    for (i, &r) in regs.iter().enumerate() {
        req.valid[i] = true;
        req.phys_reg[i] = r;
    }
    req
}

// ---- TestConstructionAndReset ----

#[test]
fn test_reset_loads_all_phys_regs() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        assert_eq!(io.get_count.call(0), 16);
        for i in 0..16 {
            let reg = io.get_free_list_entry.call((0, i));
            assert_eq!(reg.reg_class, 0);
            assert_eq!(reg.index, i);
        }
        assert_eq!(io.get_count.call(5), 2);
        assert_eq!(io.get_count.call(6), 0);
    });
}

#[test]
fn test_reset_head_tail() {
    let mut fl = make_fl();
    let expected_tail = [16, 16, 8, 8, 4, 2, 0];
    fl.cycle(|io| {
        for c in 0..7 {
            assert_eq!(io.get_head.call(c), 0);
            assert_eq!(io.get_tail.call(c), expected_tail[c]);
        }
    });
}

#[test]
fn test_reset_count_matches_phys_regs() {
    let mut fl = make_fl();
    let expected = [16, 16, 8, 8, 4, 2, 0];
    fl.cycle(|io| {
        for c in 0..7 {
            assert_eq!(io.get_count.call(c), expected[c]);
        }
    });
}

// ---- TestAllocation ----

#[test]
fn test_single_alloc() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        let resp = io.alloc_req.call(make_alloc_req(&[0]));
        assert!(resp.valid[0]);
        assert_eq!(resp.phys_reg[0].reg_class, 0);
        assert_eq!(resp.phys_reg[0].index, 0);
    });
    fl.cycle(|io| assert_eq!(io.get_count.call(0), 15));
}

#[test]
fn test_multi_slot_alloc_same_class() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        let resp = io.alloc_req.call(make_alloc_req(&[0, 0, 0]));
        for i in 0..3 {
            assert!(resp.valid[i]);
            assert_eq!(resp.phys_reg[i].index, i);
        }
    });
    fl.cycle(|io| assert_eq!(io.get_count.call(0), 13));
}

#[test]
fn test_per_class_isolation() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        let resp = io.alloc_req.call(make_alloc_req(&[0, 1]));
        assert!(resp.valid[0]);
        assert_eq!(resp.phys_reg[0].reg_class, 0);
        assert!(resp.valid[1]);
        assert_eq!(resp.phys_reg[1].reg_class, 1);
    });
    fl.cycle(|io| {
        assert_eq!(io.get_count.call(0), 15);
        assert_eq!(io.get_count.call(1), 15);
    });
}

#[test]
fn test_alloc_from_empty_class() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        let resp = io.alloc_req.call(make_alloc_req(&[6]));
        assert!(!resp.valid[0]);
    });
}

#[test]
fn test_alloc_advances_head() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        io.alloc_req.call(make_alloc_req(&[0]));
    });
    fl.cycle(|io| {
        assert_eq!(io.get_head.call(0), 1);
        let resp = io.alloc_req.call(make_alloc_req(&[0]));
        assert_eq!(resp.phys_reg[0].index, 1);
    });
    fl.cycle(|io| assert_eq!(io.get_head.call(0), 2));
}

// ---- TestReclamation ----

#[test]
fn test_single_free() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        io.alloc_req.call(make_alloc_req(&[0]));
    });
    fl.cycle(|io| {
        assert_eq!(io.get_count.call(0), 15);
        io.free_req.call(make_free_req(&[make_phys_reg(0, 99)]));
    });
    fl.cycle(|io| assert_eq!(io.get_count.call(0), 16));
}

#[test]
fn test_free_then_alloc_fifo_order() {
    let mut fl = make_fl();
    for _ in 0..16 {
        fl.cycle(|io| {
            io.alloc_req.call(make_alloc_req(&[0]));
        });
    }
    fl.cycle(|io| {
        assert_eq!(io.get_count.call(0), 0);
        io.free_req
            .call(make_free_req(&[make_phys_reg(0, 100), make_phys_reg(0, 101)]));
    });
    fl.cycle(|io| {
        let resp = io.alloc_req.call(make_alloc_req(&[0]));
        assert!(resp.valid[0]);
        assert_eq!(resp.phys_reg[0].index, 100);
    });
    fl.cycle(|io| {
        let resp = io.alloc_req.call(make_alloc_req(&[0]));
        assert_eq!(resp.phys_reg[0].index, 101);
    });
}

#[test]
fn test_free_cc_class_is_noop() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        io.free_req.call(make_free_req(&[make_phys_reg(6, 0)]));
    });
    fl.cycle(|io| assert_eq!(io.get_count.call(6), 0));
}

// ---- TestAllocFreeSameCycle ----

#[test]
fn test_alloc_does_not_see_same_cycle_free() {
    let mut fl = make_fl();
    for _ in 0..16 {
        fl.cycle(|io| {
            io.alloc_req.call(make_alloc_req(&[0]));
        });
    }
    fl.cycle(|io| {
        assert_eq!(io.get_count.call(0), 0);
        let resp = io.alloc_req.call(make_alloc_req(&[0]));
        assert!(!resp.valid[0]);
        io.free_req.call(make_free_req(&[make_phys_reg(0, 50)]));
    });
    fl.cycle(|io| {
        let resp = io.alloc_req.call(make_alloc_req(&[0]));
        assert!(resp.valid[0]);
    });
}

// ---- TestCapacitySignals ----

#[test]
fn test_empty_flag_when_class_empty() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        let resp = io.alloc_req.call(make_alloc_req(&[6]));
        assert!(resp.empty[6]);
    });
}

#[test]
fn test_empty_flag_false_when_class_has_regs() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        let resp = io.alloc_req.call(make_alloc_req(&[0]));
        assert!(!resp.empty[0]);
    });
}

#[test]
fn test_empty_flag_after_draining_class() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        let resp = io.alloc_req.call(make_alloc_req(&[5, 5]));
        assert!(resp.empty[5]);
    });
    fl.cycle(|io| {
        assert_eq!(io.get_count.call(5), 0);
        let resp = io.alloc_req.call(make_alloc_req(&[5]));
        assert!(resp.empty[5]);
    });
}

// ---- TestSameCycleMultiAlloc ----

#[test]
fn test_multiple_allocs_in_order() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        let resp = io.alloc_req.call(make_alloc_req(&[0, 0, 0, 0]));
        for i in 0..4 {
            assert!(resp.valid[i]);
            assert_eq!(resp.phys_reg[i].index, i);
        }
    });
    fl.cycle(|io| {
        assert_eq!(io.get_count.call(0), 12);
        assert_eq!(io.get_head.call(0), 4);
    });
}

#[test]
fn test_mixed_class_multi_alloc() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        let resp = io.alloc_req.call(make_alloc_req(&[0, 1, 5]));
        assert!(resp.valid[0]);
        assert_eq!(resp.phys_reg[0].reg_class, 0);
        assert!(resp.valid[1]);
        assert_eq!(resp.phys_reg[1].reg_class, 1);
        assert!(resp.valid[2]);
        assert_eq!(resp.phys_reg[2].reg_class, 5);
    });
    fl.cycle(|io| {
        assert_eq!(io.get_count.call(0), 15);
        assert_eq!(io.get_count.call(1), 15);
        assert_eq!(io.get_count.call(5), 1);
    });
}

#[test]
fn test_alloc_more_than_available() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        let resp = io.alloc_req.call(make_alloc_req(&[5, 5, 5]));
        assert!(resp.valid[0]);
        assert!(resp.valid[1]);
        assert!(!resp.valid[2]);
    });
    fl.cycle(|io| assert_eq!(io.get_count.call(5), 0));
}

#[test]
fn test_circular_buffer_wrapping() {
    let mut fl = Harness::new([4, 16, 8, 8, 4, 2, 0, 8], None);
    fl.cycle(|io| {
        io.alloc_req.call(make_alloc_req(&[0, 0, 0, 0]));
    });
    fl.cycle(|io| {
        assert_eq!(io.get_count.call(0), 0);
        assert_eq!(io.get_head.call(0), 0);
        io.free_req
            .call(make_free_req(&[make_phys_reg(0, 10), make_phys_reg(0, 11)]));
    });
    fl.cycle(|io| {
        assert_eq!(io.get_count.call(0), 2);
        assert_eq!(io.get_tail.call(0), 2);
        let resp = io.alloc_req.call(make_alloc_req(&[0, 0]));
        assert!(resp.valid[0]);
        assert_eq!(resp.phys_reg[0].index, 10);
        assert!(resp.valid[1]);
        assert_eq!(resp.phys_reg[1].index, 11);
    });
}

#[test]
fn test_circular_buffer_wraparound() {
    let mut fl = Harness::new([4, 16, 8, 8, 4, 2, 0, 8], None);
    fl.cycle(|io| {
        assert_eq!(io.get_tail.call(0), 4);
        io.alloc_req.call(make_alloc_req(&[0, 0, 0, 0]));
    });
    fl.cycle(|io| {
        assert_eq!(io.get_count.call(0), 0);
        assert_eq!(io.get_head.call(0), 0);
        io.free_req.call(make_free_req(&[
            make_phys_reg(0, 10),
            make_phys_reg(0, 11),
            make_phys_reg(0, 12),
            make_phys_reg(0, 13),
        ]));
    });
    fl.cycle(|io| {
        assert_eq!(io.get_count.call(0), 4);
        assert_eq!(io.get_tail.call(0), 0);
        let resp = io.alloc_req.call(make_alloc_req(&[0, 0]));
        assert!(resp.valid[0]);
        assert_eq!(resp.phys_reg[0].index, 10);
        assert!(resp.valid[1]);
        assert_eq!(resp.phys_reg[1].index, 11);
    });
}

// ---- TestBugFixes ----

#[test]
fn test_count_single_write_alloc_and_free_same_cycle() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        let prev_count = io.get_count.call(0);
        assert_eq!(prev_count, 16);
        let resp = io.alloc_req.call(make_alloc_req(&[0, 0]));
        assert!(resp.valid[0]);
        assert!(resp.valid[1]);
        io.free_req.call(make_free_req(&[make_phys_reg(0, 200)]));
    });
    fl.cycle(|io| assert_eq!(io.get_count.call(0), 15));
}

#[test]
fn test_alloc_empty_class_returns_invalid() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        let resp = io.alloc_req.call(make_alloc_req(&[6]));
        assert!(!resp.valid[0]);
    });
    fl.cycle(|io| {
        let resp = io.alloc_req.call(make_alloc_req(&[5, 5]));
        assert!(resp.valid[0]);
        assert!(resp.valid[1]);
    });
    fl.cycle(|io| {
        assert_eq!(io.get_count.call(5), 0);
        let resp = io.alloc_req.call(make_alloc_req(&[5]));
        assert!(!resp.valid[0]);
    });
}

#[test]
fn test_free_pushes_to_correct_class() {
    let mut fl = make_fl();
    for _ in 0..8 {
        fl.cycle(|io| {
            io.alloc_req.call(make_alloc_req(&[3]));
        });
    }
    fl.cycle(|io| {
        assert_eq!(io.get_count.call(3), 0);
        assert_eq!(io.get_count.call(0), 16);
        io.free_req.call(make_free_req(&[make_phys_reg(3, 99)]));
    });
    fl.cycle(|io| {
        assert_eq!(io.get_count.call(3), 1);
        assert_eq!(io.get_count.call(0), 16);
        let resp = io.alloc_req.call(make_alloc_req(&[3]));
        assert!(resp.valid[0]);
        assert_eq!(resp.phys_reg[0].reg_class, 3);
        assert_eq!(resp.phys_reg[0].index, 99);
    });
}

// ---- Extra: clear_alloc, double-free guard, reset-and-rerun, seed invariance, FST ----

#[test]
fn test_clear_alloc_undoes_pending_alloc_keeps_free() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        let resp = io.alloc_req.call(make_alloc_req(&[0, 0]));
        assert!(resp.valid[0]);
        assert!(resp.valid[1]);
        io.clear_alloc.call(());
    });
    fl.cycle(|io| {
        assert_eq!(io.get_count.call(0), 16);
        assert_eq!(io.get_head.call(0), 0);
    });
}

#[test]
#[should_panic(expected = "DOUBLE-FREE DETECTED")]
fn test_double_free_panics() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        io.alloc_req.call(make_alloc_req(&[0, 0]));
    });
    fl.cycle(|io| {
        let dup = make_phys_reg(0, 0);
        io.free_req.call(make_free_req(&[dup, dup]));
    });
    fl.tick();
}

#[test]
fn test_reset_and_rerun() {
    let mut fl = make_fl();
    fl.cycle(|io| {
        io.alloc_req.call(make_alloc_req(&[0, 0, 0]));
    });
    fl.cycle(|io| assert_eq!(io.get_count.call(0), 13));
    fl.tick_reset();
    fl.cycle(|io| {
        assert_eq!(io.get_count.call(0), 16);
        assert_eq!(io.get_head.call(0), 0);
        assert_eq!(io.get_tail.call(0), 16);
        let resp = io.alloc_req.call(make_alloc_req(&[0]));
        assert_eq!(resp.phys_reg[0], PHYS_REG_ZERO);
    });
}

#[test]
fn test_schedule_seed_invariance() {
    fn run(seed: Option<u64>) -> Vec<usize> {
        let mut fl = Harness::new(DEFAULT_REGS, seed);
        let mut trace = Vec::new();
        fl.cycle(|io| {
            let r = io.alloc_req.call(make_alloc_req(&[0, 1, 5]));
            trace.push(r.phys_reg[0].flat_index);
            trace.push(r.phys_reg[1].flat_index);
            trace.push(r.phys_reg[2].flat_index);
        });
        fl.cycle(|io| {
            trace.push(io.get_count.call(0));
            io.free_req.call(make_free_req(&[make_phys_reg(0, 0)]));
            let r = io.alloc_req.call(make_alloc_req(&[0]));
            trace.push(r.phys_reg[0].index);
        });
        fl.cycle(|io| {
            trace.push(io.get_count.call(0));
            trace.push(io.get_head.call(0));
            trace.push(io.get_tail.call(0));
        });
        trace
    }
    assert_eq!(run(None), run(Some(42)));
    assert_eq!(run(None), run(Some(7)));
}

#[test]
fn test_fst_trace_smoke() {
    let mut fl = make_fl();
    let path = std::env::temp_dir().join("nova_free_list_trace.fst");
    fl.sim.trace_fst(&path).expect("trace starts");
    fl.cycle(|io| {
        io.alloc_req.call(make_alloc_req(&[0]));
    });
    fl.cycle(|io| assert_eq!(io.get_count.call(0), 15));
    fl.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
