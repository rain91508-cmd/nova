//! Block-level tests for RAS (Return Address Stack).

use nova::cl::ras::RAS;
use nova::cl::types::{
    BranchType, RASCommitReq, RASPopReq, RASPopResp, RASPushReq, RASPushResp, RASSquashToReq,
};
use ratchet::{bind, Caller, CompHandle, Sim};

#[derive(Clone)]
struct Io {
    push: Caller<RASPushReq, RASPushResp>,
    pop: Caller<RASPopReq, RASPopResp>,
    squash_to: Caller<RASSquashToReq, ()>,
    commit: Caller<RASCommitReq, ()>,
    ckpt_empty: Caller<usize, bool>,
    ckpt_head: Caller<usize, Option<usize>>,
    ckpt_count: Caller<usize, usize>,
}

struct Harness<const DEPTH: usize = 8, const NT: usize = 1, const HIST: usize = 16> {
    sim: Sim,
    handle: CompHandle<RAS<DEPTH, NT, HIST, true, 4>>,
    io: Io,
}

impl<const DEPTH: usize, const NT: usize, const HIST: usize> Harness<DEPTH, NT, HIST> {
    fn new(seed: Option<u64>) -> Self {
        type R<const D: usize, const T: usize, const H: usize> = RAS<D, T, H, true, 4>;
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let handle = sim.add_named("ras", R::<DEPTH, NT, HIST>::construct());
        let mut io = Io {
            push: Caller::unbound(),
            pop: Caller::unbound(),
            squash_to: Caller::unbound(),
            commit: Caller::unbound(),
            ckpt_empty: Caller::unbound(),
            ckpt_head: Caller::unbound(),
            ckpt_count: Caller::unbound(),
        };
        bind(&mut io.push, &handle, R::<DEPTH, NT, HIST>::push_req_ref());
        bind(&mut io.pop, &handle, R::<DEPTH, NT, HIST>::pop_req_ref());
        bind(
            &mut io.squash_to,
            &handle,
            R::<DEPTH, NT, HIST>::squash_to_req_ref(),
        );
        bind(
            &mut io.commit,
            &handle,
            R::<DEPTH, NT, HIST>::commit_req_ref(),
        );
        bind(
            &mut io.ckpt_empty,
            &handle,
            R::<DEPTH, NT, HIST>::checkpoint_empty_req_ref(),
        );
        bind(
            &mut io.ckpt_head,
            &handle,
            R::<DEPTH, NT, HIST>::checkpoint_head_req_ref(),
        );
        bind(
            &mut io.ckpt_count,
            &handle,
            R::<DEPTH, NT, HIST>::checkpoint_count_ref(),
        );
        sim.declare_external(&io.push);
        sim.declare_external(&io.pop);
        sim.declare_external(&io.squash_to);
        sim.declare_external(&io.commit);
        sim.declare_external(&io.ckpt_empty);
        sim.declare_external(&io.ckpt_head);
        sim.declare_external(&io.ckpt_count);
        sim.elaborate().expect("elaborate RAS");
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

fn push_req(tid: usize, addr: u64) -> RASPushReq {
    RASPushReq {
        valid: true,
        tid,
        return_addr: addr,
    }
}

fn pop_req(tid: usize) -> RASPopReq {
    RASPopReq { valid: true, tid }
}

#[test]
fn test_empty_pop_returns_empty_true() {
    let mut dut = Harness::<8, 1, 16>::new(None);
    dut.cycle(|io| {
        assert!(io.ckpt_empty.call(0));
        let r = io.pop.call(pop_req(0));
        assert!(r.empty);
        assert_eq!(r.target, 0);
    });
}

#[test]
fn test_push_then_pop_lifo_order() {
    let mut dut = Harness::<8, 1, 16>::new(None);
    dut.cycle(|io| {
        io.push.call(push_req(0, 0x1004));
    });
    dut.cycle(|io| {
        io.push.call(push_req(0, 0x2004));
    });
    dut.cycle(|io| {
        let r1 = io.pop.call(pop_req(0));
        assert!(!r1.empty);
        assert_eq!(r1.target, 0x2004);
    });
    dut.cycle(|io| {
        let r2 = io.pop.call(pop_req(0));
        assert!(!r2.empty);
        assert_eq!(r2.target, 0x1004);
    });
    dut.cycle(|io| {
        let r3 = io.pop.call(pop_req(0));
        assert!(r3.empty);
    });
}

#[test]
fn test_same_cycle_push_then_pop_visibility() {
    let mut dut = Harness::<8, 1, 16>::new(None);
    dut.cycle(|io| {
        io.push.call(push_req(0, 0x4004));
        let r = io.pop.call(pop_req(0));
        assert!(!r.empty);
        assert_eq!(r.target, 0x4004);
    });
    dut.tick();
    assert_eq!(dut.handle.borrow().used[0], 0);
    assert_eq!(dut.handle.borrow().tos[0], 0);
}

#[test]
fn test_same_cycle_multiple_pushes_stack_correctly() {
    let mut dut = Harness::<8, 1, 16>::new(None);
    dut.cycle(|io| {
        io.push.call(push_req(0, 0x100));
        io.push.call(push_req(0, 0x200));
        io.push.call(push_req(0, 0x300));
    });
    dut.cycle(|io| {
        assert_eq!(io.ckpt_count.call(0), 3);
        let r = io.pop.call(pop_req(0));
        assert_eq!(r.target, 0x300);
    });
}

#[test]
fn test_squash_to_restores_tos_used_and_truncates_checkpoints() {
    let mut dut = Harness::<8, 1, 16>::new(None);
    let mut ckpt1 = 0;
    dut.cycle(|io| {
        io.push.call(push_req(0, 0x1000));
    });
    dut.cycle(|io| {
        ckpt1 = io.push.call(push_req(0, 0x2000)).bb_idx;
    });
    dut.cycle(|io| {
        io.push.call(push_req(0, 0x3000));
    });
    dut.cycle(|io| {
        assert_eq!(io.ckpt_count.call(0), 3);
        // Squash back to ckpt1 (saved pre-push state before 0x2000: tos=1, used=1).
        io.squash_to.call(RASSquashToReq {
            valid: true,
            tid: 0,
            bb_idx: Some(ckpt1),
        });
    });
    dut.cycle(|io| {
        assert_eq!(io.ckpt_count.call(0), 2);
        let r = io.pop.call(pop_req(0));
        assert!(!r.empty);
        assert_eq!(r.target, 0x1000);
    });
}

#[test]
fn test_squash_to_none_clears_entire_thread_checkpoint_list() {
    let mut dut = Harness::<8, 1, 16>::new(None);
    dut.cycle(|io| {
        io.push.call(push_req(0, 0x1000));
        io.push.call(push_req(0, 0x2000));
    });
    dut.cycle(|io| {
        assert_eq!(io.ckpt_count.call(0), 2);
        io.squash_to.call(RASSquashToReq {
            valid: true,
            tid: 0,
            bb_idx: None,
        });
    });
    dut.cycle(|io| {
        assert!(io.ckpt_empty.call(0));
        assert_eq!(io.ckpt_count.call(0), 0);
        assert_eq!(io.ckpt_head.call(0), None);
    });
}

#[test]
fn test_commit_releases_oldest_checkpoint_only() {
    let mut dut = Harness::<8, 1, 16>::new(None);
    let mut c0 = 0;
    let mut c1 = 0;
    dut.cycle(|io| {
        c0 = io.push.call(push_req(0, 0x1000)).bb_idx;
        c1 = io.push.call(push_req(0, 0x2000)).bb_idx;
    });
    dut.cycle(|io| {
        assert_eq!(io.ckpt_head.call(0), Some(c0));
        io.commit.call(RASCommitReq {
            valid: true,
            tid: 0,
            mispredict: false,
            br_type: BranchType::CallDirect,
            bb_idx: c0,
        });
    });
    dut.cycle(|io| {
        assert_eq!(io.ckpt_head.call(0), Some(c1));
        assert_eq!(io.ckpt_count.call(0), 1);
    });
}

#[test]
fn test_circular_wraparound_and_multi_thread_isolation() {
    let mut dut = Harness::<4, 2, 16>::new(None);
    for i in 0..6u64 {
        dut.cycle(|io| {
            io.push.call(push_req(0, 0x100 + i));
        });
    }
    dut.cycle(|io| {
        io.push.call(push_req(1, 0x999));
    });
    dut.cycle(|io| {
        assert_eq!(io.pop.call(pop_req(0)).target, 0x105);
        assert_eq!(io.pop.call(pop_req(1)).target, 0x999);
    });
}

#[test]
fn test_reset_and_rerun() {
    let mut dut = Harness::<8, 1, 16>::new(None);
    dut.cycle(|io| {
        io.push.call(push_req(0, 0xABCD));
    });
    dut.tick();
    dut.tick_reset();
    dut.cycle(|io| {
        assert!(io.ckpt_empty.call(0));
        assert!(io.pop.call(pop_req(0)).empty);
        io.push.call(push_req(0, 0x1234));
    });
    dut.cycle(|io| {
        assert_eq!(io.pop.call(pop_req(0)).target, 0x1234);
    });
}

#[test]
fn test_schedule_seed_invariance() {
    fn run(seed: Option<u64>) -> Vec<u64> {
        let mut dut = Harness::<8, 1, 16>::new(seed);
        let mut out = Vec::new();
        dut.cycle(|io| {
            io.push.call(push_req(0, 0x1000));
            io.push.call(push_req(0, 0x2000));
            out.push(io.pop.call(pop_req(0)).target);
        });
        dut.cycle(|io| {
            out.push(io.pop.call(pop_req(0)).target);
        });
        out
    }
    assert_eq!(run(None), run(Some(42)));
    assert_eq!(run(None), run(Some(7)));
}

#[test]
fn test_fst_trace_smoke() {
    let mut dut = Harness::<8, 1, 16>::new(None);
    let path = std::env::temp_dir().join("nova_ras_trace.fst");
    dut.sim.trace_fst(&path).expect("trace starts");
    dut.cycle(|io| {
        io.push.call(push_req(0, 0x5555));
    });
    dut.cycle(|io| {
        assert_eq!(io.pop.call(pop_req(0)).target, 0x5555);
    });
    dut.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
