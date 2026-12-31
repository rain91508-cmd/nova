//! Phase 1O standalone acceptance tests for `DeliveryQueueCL` (Decode §§3–4).

use nova::cl::delivery_queue::{
    pure::sum_pending_credits, DeliveryAcceptReq, DeliveryAppendReq, DeliveryCancelReserveReq,
    DeliveryQueueCL, DeliveryReserveReq, DeliverySource, DeliverySquashReq, DeliveryUop,
    DELIVERY_UOP_EMPTY,
};
use ratchet::Sim;

fn mk_uop(pc: u64, is_last: bool) -> DeliveryUop {
    DeliveryUop {
        valid: true,
        source: DeliverySource::Ordinary,
        pc,
        inst: 0x13,
        is_first_uop: true,
        is_last_uop: is_last,
        serializing: false,
        serial_precond_done: false,
        bb_idx: 1,
        tct_index: 0,
    }
}

fn check_conservation(dq: &DeliveryQueueCL<24, 8, 2, 1, 8>) {
    let total = dq.free_credits[0]
        + dq.reserved_ord[0]
        + dq.reserved_trace[0]
        + dq.occupied[0]
        + sum_pending_credits(&dq.credit_pipe[0]);
    assert_eq!(total, 24, "credit conservation violated");
}

#[test]
fn next_cycle_head_two_cycle_credit_return_mixed_source_and_partial_accept() {
    let mut sim = Sim::new();
    let dq = sim.add(DeliveryQueueCL::<24, 8, 2, 1, 8>::construct());
    sim.elaborate().unwrap();

    // Reserve 4 ordinary + 4 trace positions.
    dq.borrow_mut().reserve(DeliveryReserveReq {
        tid: 0,
        source: DeliverySource::Ordinary,
        count: 4,
    });
    dq.borrow_mut().reserve(DeliveryReserveReq {
        tid: 0,
        source: DeliverySource::Trace,
        count: 4,
    });
    sim.tick();
    assert_eq!(dq.borrow().free_credits[0], 16);
    check_conservation(&dq.borrow());

    // Append 3 ordinary uops (leaving 1 reserved_ord). Not visible until next cycle!
    let mut app_ord = DeliveryAppendReq::<8>::default();
    app_ord.tid = 0;
    app_ord.source = DeliverySource::Ordinary;
    app_ord.count = 3;
    app_ord.uops[0] = mk_uop(0x1000, true);
    app_ord.uops[1] = mk_uop(0x1004, true);
    app_ord.uops[2] = mk_uop(0x1008, true);
    dq.borrow_mut().append(app_ord);
    assert_eq!(dq.borrow_mut().peek_head(0).count, 0, "append must appear next cycle");
    sim.tick();
    check_conservation(&dq.borrow());

    // Append 4 trace uops on next cycle => mixed-source head view shows 7 uops!
    let mut app_tr = DeliveryAppendReq::<8>::default();
    app_tr.tid = 0;
    app_tr.source = DeliverySource::Trace;
    app_tr.count = 4;
    app_tr.start_tct_index = 42;
    for i in 0..4 {
        app_tr.uops[i] = mk_uop(0x2000 + (i as u64) * 4, true);
    }
    dq.borrow_mut().append(app_tr);
    sim.tick();

    let hv = dq.borrow_mut().peek_head(0);
    assert_eq!(hv.count, 7);
    assert_eq!(hv.uops[0].source, DeliverySource::Ordinary);
    assert_eq!(hv.uops[2].pc, 0x1008);
    assert_eq!(hv.uops[3].source, DeliverySource::Trace);
    assert_eq!(hv.uops[6].pc, 0x200c);
    check_conservation(&dq.borrow());

    // Cancel unused 1 ordinary reservation -> returns credit once.
    dq.borrow_mut().cancel_reserve(DeliveryCancelReserveReq {
        tid: 0,
        source: DeliverySource::Ordinary,
        count: 1,
    });
    sim.tick();
    assert_eq!(dq.borrow().free_credits[0], 17);
    check_conservation(&dq.borrow());

    // Partial acceptance of 5 uops at cycle t: 2 uops remain; credits return at t+2!
    dq.borrow_mut().accept_prefix(DeliveryAcceptReq { tid: 0, count: 5 });
    sim.tick(); // cycle t+1: still in credit_pipe, not yet free
    assert_eq!(dq.borrow().occupied[0], 2);
    assert_eq!(dq.borrow().free_credits[0], 17, "credit must NOT return in 1 cycle");
    assert_eq!(dq.borrow_mut().peek_head(0).uops[0].pc, 0x2008);
    check_conservation(&dq.borrow());

    sim.tick(); // cycle t+2: still shifting through delay=2 pipe (slot 1 -> slot 0 -> free on next tick)
    // Wait: at tick(t) accept puts into pipe[1], tick(t+1) shifts pipe[1]->pipe[0], tick(t+2) returns pipe[0] to free.
    assert_eq!(dq.borrow().free_credits[0], 17);
    sim.tick(); // credit now available at t+2 after dequeue commit
    assert_eq!(dq.borrow().free_credits[0], 22);
    check_conservation(&dq.borrow());
}

#[test]
fn tct_threshold_reached_once_early_exit_penalty_and_squash_no_penalty() {
    let mut sim = Sim::new();
    let dq = sim.add(DeliveryQueueCL::<24, 8, 2, 1, 8>::construct());
    sim.elaborate().unwrap();

    // Reserve 16 trace positions.
    dq.borrow_mut().reserve(DeliveryReserveReq {
        tid: 0,
        source: DeliverySource::Trace,
        count: 16,
    });
    sim.tick();

    // Append 5 trace uops where only 4 are last_uop (1 expanded 2-uop vector inst).
    let mut a1 = DeliveryAppendReq::<8>::default();
    a1.tid = 0;
    a1.source = DeliverySource::Trace;
    a1.start_tct_index = 99;
    a1.count = 5;
    a1.uops[0] = mk_uop(0x1000, false); // intermediate uop -> +0
    a1.uops[1] = mk_uop(0x1000, true);  // +1
    a1.uops[2] = mk_uop(0x1004, true);  // +2
    a1.uops[3] = mk_uop(0x1008, true);  // +3
    a1.uops[4] = mk_uop(0x100c, true);  // +4
    dq.borrow_mut().append(a1);
    sim.tick();
    assert!(!dq.borrow().last_feedback[0].valid);
    assert_eq!(dq.borrow().obs_orig_count[0], 4);

    // Append 5 more last_uops => crosses threshold 8 -> emits exactly ONE reward & closes obs.
    let mut a2 = DeliveryAppendReq::<8>::default();
    a2.tid = 0;
    a2.source = DeliverySource::Trace;
    a2.start_tct_index = 99;
    a2.count = 5;
    for i in 0..5 {
        a2.uops[i] = mk_uop(0x1010 + (i as u64) * 4, true);
    }
    dq.borrow_mut().append(a2);
    sim.tick();
    let fb = dq.borrow().last_feedback[0];
    assert!(fb.valid && fb.reward && fb.clear_retry && fb.index == 99);
    assert!(!dq.borrow().obs_active[0]);

    // Further trace appends in the same run must NOT emit a second reward.
    let mut a3 = DeliveryAppendReq::<8>::default();
    a3.tid = 0;
    a3.source = DeliverySource::Trace;
    a3.start_tct_index = 99;
    a3.count = 4;
    for i in 0..4 {
        a3.uops[i] = mk_uop(0x1030 + (i as u64) * 4, true);
    }
    dq.borrow_mut().append(a3);
    sim.tick();
    assert!(!dq.borrow().last_feedback[0].valid);
    assert_eq!(dq.borrow().perf_tct_rewards.get(), 1);

    // Squash clears queue & reservations, returns credits once, emits NO penalty.
    dq.borrow_mut().squash(DeliverySquashReq { tid: 0, keep_occupied: 0 });
    sim.tick();
    assert_eq!(dq.borrow().occupied[0], 0);
    assert_eq!(dq.borrow().free_credits[0], 24);
    assert!(!dq.borrow().last_feedback[0].valid);
    assert_eq!(dq.borrow().perf_tct_penalties.get(), 0);
    check_conservation(&dq.borrow());

    // Start a short trace run (3 originals) then genuine return to ordinary => 1 penalty.
    dq.borrow_mut().reserve(DeliveryReserveReq {
        tid: 0,
        source: DeliverySource::Trace,
        count: 3,
    });
    dq.borrow_mut().reserve(DeliveryReserveReq {
        tid: 0,
        source: DeliverySource::Ordinary,
        count: 2,
    });
    sim.tick();

    let mut short_tr = DeliveryAppendReq::<8>::default();
    short_tr.tid = 0;
    short_tr.source = DeliverySource::Trace;
    short_tr.start_tct_index = 77;
    short_tr.count = 3;
    for i in 0..3 {
        short_tr.uops[i] = mk_uop(0x3000 + (i as u64) * 4, true);
    }
    dq.borrow_mut().append(short_tr);
    sim.tick();
    assert!(dq.borrow().obs_active[0]);

    let mut ord_ret = DeliveryAppendReq::<8>::default();
    ord_ret.tid = 0;
    ord_ret.source = DeliverySource::Ordinary;
    ord_ret.count = 2;
    ord_ret.uops[0] = mk_uop(0x4000, true);
    ord_ret.uops[1] = mk_uop(0x4004, true);
    dq.borrow_mut().append(ord_ret);
    sim.tick();
    let pen = dq.borrow().last_feedback[0];
    assert!(pen.valid && !pen.reward && !pen.clear_retry && pen.index == 77);
    assert_eq!(dq.borrow().perf_tct_penalties.get(), 1);
    let _ = DELIVERY_UOP_EMPTY;
    check_conservation(&dq.borrow());
}
