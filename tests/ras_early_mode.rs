//! Phase 1F standalone acceptance tests for `RAS` early-mode pending calls (RAS §4.1a).

use nova::cl::ras::{
    pure::{can_admit_group_calls, is_paired_direct_call_rd, return_addr_from_key},
    RasPendingCancelReq, RasPendingEffect, RasPendingFinalizeReq, RasPendingKind, RAS,
};
use nova::cl::types::{FtToken, RASPushReq, RASSquashToReq};
use ratchet::Sim;

fn tok(slot: u8, off: u8, gen: u8) -> FtToken {
    FtToken { valid: true, tid: 0, slot, offset: off, gen }
}

#[test]
fn a_call_b_call_two_calls_serialized_and_same_cycle_finalize_forward() {
    assert!(is_paired_direct_call_rd(1));
    assert!(is_paired_direct_call_rd(5));
    assert!(!is_paired_direct_call_rd(6));
    assert!(can_admit_group_calls(true, false));
    assert!(can_admit_group_calls(false, true));
    assert!(!can_admit_group_calls(true, true));
    assert_eq!(return_addr_from_key(0x1002), 0x1004);

    let mut sim = Sim::new();
    let ras = sim.add(RAS::<32, 1, 64, true, 4>::construct());
    sim.elaborate().unwrap();

    // Empty stack -> empty response.
    let f0 = ras.borrow_mut().forward_return(0);
    assert!(f0.empty && !f0.valid && !f0.hold_unresolved);

    // Lane A direct call (key 0x1002 -> ret 0x1004) enters pending queue.
    let t_a = tok(0, 0, 1);
    ras.borrow_mut().enqueue_pending_effect(RasPendingEffect {
        valid: true,
        tid: 0,
        token: t_a,
        kind: RasPendingKind::DirectCall,
        return_addr: return_addr_from_key(0x1002),
    });
    sim.tick();

    // Scalar return forwards 0x1004 without mutating stack/checkpoints.
    let f_a = ras.borrow_mut().forward_return(0);
    assert!(f_a.valid && f_a.forwarded && f_a.target == 0x1004);
    assert_eq!(ras.borrow().used[0], 0);
    assert_eq!(ras.borrow().ckpt_free_count, 64);

    // Younger lane B direct call (key 0x20a2 -> ret 0x20a4) becomes youngest -> forwards 0x20a4.
    let t_b = tok(1, 1, 1);
    ras.borrow_mut().enqueue_pending_effect(RasPendingEffect {
        valid: true,
        tid: 0,
        token: t_b,
        kind: RasPendingKind::DirectCall,
        return_addr: return_addr_from_key(0x20a2),
    });
    sim.tick();
    let f_b = ras.borrow_mut().forward_return(0);
    assert!(f_b.valid && f_b.forwarded && f_b.target == 0x20a4);

    // Cancel B (inclusive) -> recomputed top returns to A (0x1004).
    ras.borrow_mut().cancel_pending_from(RasPendingCancelReq {
        tid: 0,
        token: t_b,
        inclusive: true,
    });
    sim.tick();
    assert_eq!(ras.borrow_mut().forward_return(0).target, 0x1004);

    // Same-cycle finalize of A (push_req + finalize_pending_effect) + return lookup in same cycle:
    // push_req pushes 0x1004 ONCE; forward_return sees 0x1004 during same cycle and after commit.
    ras.borrow_mut().push_req(RASPushReq { valid: true, tid: 0, return_addr: 0x1004 });
    ras.borrow_mut().finalize_pending_effect(RasPendingFinalizeReq { tid: 0, token: t_a });
    let f_same = ras.borrow_mut().forward_return(0);
    assert!(f_same.valid && f_same.forwarded && f_same.target == 0x1004);
    sim.tick();

    // After commit: pending queue is empty, stack has exactly 1 push (0x1004), peek_tos returns it.
    assert_eq!(ras.borrow().pend_count[0], 0);
    assert_eq!(ras.borrow().used[0], 1);
    let f_stack = ras.borrow_mut().forward_return(0);
    assert!(f_stack.valid && !f_stack.forwarded && f_stack.target == 0x1004);
}

#[test]
fn unresolved_top_holds_squash_clears_and_ring_wraps() {
    let mut sim = Sim::new();
    let ras = sim.add(RAS::<32, 1, 64, true, 4>::construct());
    sim.elaborate().unwrap();

    // Push a base return address onto the stack.
    let ckpt0 = ras.borrow_mut().push_req(RASPushReq { valid: true, tid: 0, return_addr: 0x8000 });
    sim.tick();

    // Enqueue a pending Return (or IndirectCall) -> younger return MUST hold_unresolved!
    let t_ret = tok(2, 0, 1);
    ras.borrow_mut().enqueue_pending_effect(RasPendingEffect {
        valid: true,
        tid: 0,
        token: t_ret,
        kind: RasPendingKind::Return,
        return_addr: 0,
    });
    sim.tick();
    let f_hold = ras.borrow_mut().forward_return(0);
    assert!(f_hold.hold_unresolved && !f_hold.valid);

    // Squash clears all pending effects and restores checkpoint.
    ras.borrow_mut().squash_to_req(RASSquashToReq {
        valid: true,
        tid: 0,
        bb_idx: Some(ckpt0.bb_idx),
    });
    sim.tick();
    assert_eq!(ras.borrow().pend_count[0], 0);
    assert_eq!(ras.borrow().used[0], 0);

    // Wrap the 16-entry pending ring 24 times (enqueue + finalize) to verify circular indexing.
    for i in 0u8..24 {
        let t = tok(i % 16, 0, (i / 16) + 1);
        let addr = 0x4000u64 + (i as u64) * 4;
        ras.borrow_mut().enqueue_pending_effect(RasPendingEffect {
            valid: true,
            tid: 0,
            token: t,
            kind: RasPendingKind::DirectCall,
            return_addr: addr,
        });
        sim.tick();
        assert_eq!(ras.borrow_mut().forward_return(0).target, addr);
        ras.borrow_mut().finalize_pending_effect(RasPendingFinalizeReq { tid: 0, token: t });
        sim.tick();
    }
    assert_eq!(ras.borrow().pend_count[0], 0);
}
