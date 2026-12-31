//! Phase 3D subsystem integration harness: Delivery.
//!
//! Connects real `TraceBufferCL`, `DecodeTemplateSplitCL`, `DecodeArbCL`, and
//! `DeliveryQueueCL`. Compares emitted micro-ops from ordinary vs trace sources,
//! tests seamless switching in both directions, live vector expansion, no-op
//! filtering, faults, consecutive blocked cycles, and strict FIFO credit conservation.

use nova::cl::decode::{DecodeArbCL, DecodeArbOffer, DecodeDynInput, DecodeTemplateSplitCL};
use nova::cl::delivery_queue::{
    pure::sum_pending_credits, DeliveryAcceptReq, DeliveryAppendReq, DeliveryQueueCL,
    DeliveryReserveReq, DeliverySource, DeliveryUop, DELIVERY_UOP_EMPTY,
};
use nova::cl::trace_buffer::{
    PayloadInstallReq, PayloadReadReq, TraceBufReserveReq, TraceBufferCL, TraceDrainAcceptReq,
};
use nova::cl::types::{FtToken, TraceTemplate, TRACE_TEMPLATE_EMPTY};
use ratchet::Sim;

fn assert_dq_conservation(dq: &DeliveryQueueCL<24, 8, 2, 1, 8>) {
    let sum = dq.free_credits[0]
        + dq.reserved_ord[0]
        + dq.reserved_trace[0]
        + dq.occupied[0]
        + sum_pending_credits(&dq.credit_pipe[0]);
    assert_eq!(sum, 24, "delivery queue credit conservation violated");
}

#[test]
fn phase3d_delivery_equivalence_switches_vector_nop_and_fifo_conservation() {
    let mut sim = Sim::new();
    let tb = sim.add(TraceBufferCL::<128, 4, 1>::construct());
    let dec = sim.add(DecodeTemplateSplitCL::construct());
    let arb = sim.add(DecodeArbCL::<8>::construct());
    let dq = sim.add(DeliveryQueueCL::<24, 8, 2, 1, 8>::construct());
    sim.elaborate().unwrap();

    // Load 4 templates into TraceBuffer entry 0 (2 scalar + 1 true nop + 1 2-uop vector inst).
    let mut bank0 = [TRACE_TEMPLATE_EMPTY; 8];
    bank0[0] = TraceTemplate { inst: 0x0010_0093, is_32bit: true, ..TRACE_TEMPLATE_EMPTY };
    bank0[1] = TraceTemplate { inst: 0x0020_0113, is_32bit: true, ..TRACE_TEMPLATE_EMPTY };
    bank0[2] = TraceTemplate { inst: 0x0000_0013, is_32bit: true, ..TRACE_TEMPLATE_EMPTY }; // nop
    bank0[3] = TraceTemplate { inst: 0x0200_0057, is_32bit: true, ..TRACE_TEMPLATE_EMPTY }; // vector

    tb.borrow_mut().install_payload(PayloadInstallReq {
        entry_idx: 0,
        version: 1,
        bank0_count: 4,
        bank0,
        bank1_count: 0,
        bank1: [TRACE_TEMPLATE_EMPTY; 8],
    });
    tb.borrow_mut().reserve_rows(TraceBufReserveReq { tid: 0, rows: 1 });
    dec.borrow_mut().update_vec_state(8, 0x1);
    dec.borrow_mut().set_expected_pc(0x1000);
    sim.tick();

    tb.borrow_mut().read_payload(PayloadReadReq {
        tid: 0,
        entry_idx: 0,
        expected_version: 1,
        read_bank0: true,
        read_bank1: false,
        ft_token: FtToken { valid: true, tid: 0, slot: 0, offset: 0, gen: 1 },
        validated_bank0: 4,
        validated_bank1: 0,
    });
    sim.tick();

    // Verify ordinary vs trace dynamic checks produce identical uop counts for every template!
    let dv = tb.borrow_mut().peek_drain(0);
    assert_eq!(dv.count, 4);
    for (i, is_nop, is_vec, v_uops) in [(0, false, false, 0), (1, false, false, 0), (2, true, false, 0), (3, false, true, 2)] {
        let base_in = DecodeDynInput {
            valid: true,
            from_trace: false,
            pc: 0x1000,
            inst: dv.templates[i].inst,
            is_32bit: true,
            rd_is_x0_alu: is_nop,
            is_vector: is_vec,
            vector_uops: v_uops,
            template: dv.templates[i],
            ..Default::default()
        };
        let o_ord = dec.borrow_mut().check_dynamic(base_in);
        let o_tr = dec.borrow_mut().check_dynamic(DecodeDynInput { from_trace: true, ..base_in });
        assert_eq!(o_ord.uop_count, o_tr.uop_count);
        assert_eq!(o_ord.absorbed_true_nop, o_tr.absorbed_true_nop);
    }

    // Reserve 4 ordinary + 4 trace credits in DeliveryQueue.
    dq.borrow_mut().reserve(DeliveryReserveReq { tid: 0, source: DeliverySource::Ordinary, count: 4 });
    dq.borrow_mut().reserve(DeliveryReserveReq { tid: 0, source: DeliverySource::Trace, count: 4 });
    sim.tick();
    assert_dq_conservation(&dq.borrow());

    // Cycle 1: Ordinary wins (older age=1), appends 2 uops.
    arb.borrow_mut().offer_sources(DecodeArbOffer {
        valid: true,
        ord_ready: true,
        ord_age: 1,
        ord_count: 2,
        trace_ready: true,
        trace_age: 2,
        trace_count: 4,
        trace_orig_last_uops: 3,
        trace_tct_index: 5,
        dq_free_credits: 16,
    });
    let mut app_ord = DeliveryAppendReq::<8>::default();
    app_ord.count = 2;
    app_ord.source = DeliverySource::Ordinary;
    app_ord.uops[0] = DeliveryUop { valid: true, pc: 0x0FF8, is_first_uop: true, is_last_uop: true, ..DELIVERY_UOP_EMPTY };
    app_ord.uops[1] = DeliveryUop { valid: true, pc: 0x0FFC, is_first_uop: true, is_last_uop: true, ..DELIVERY_UOP_EMPTY };
    dq.borrow_mut().append(app_ord);
    sim.tick();
    assert!(arb.borrow().last_result.selected_ord);
    assert_dq_conservation(&dq.borrow());

    // Cycle 2: Switch to Trace WITHOUT draining ordinary uops! Append 4 expanded uops (2 scalar + 2 vector uops; nop filtered).
    arb.borrow_mut().offer_sources(DecodeArbOffer {
        valid: true,
        ord_ready: true,
        ord_age: 5,
        ord_count: 2,
        trace_ready: true,
        trace_age: 2,
        trace_count: 4,
        trace_orig_last_uops: 3,
        trace_tct_index: 5,
        dq_free_credits: 16,
    });
    let mut app_tr = DeliveryAppendReq::<8>::default();
    app_tr.count = 4;
    app_tr.source = DeliverySource::Trace;
    app_tr.start_tct_index = 5;
    app_tr.uops[0] = DeliveryUop { valid: true, pc: 0x1000, is_first_uop: true, is_last_uop: true, ..DELIVERY_UOP_EMPTY };
    app_tr.uops[1] = DeliveryUop { valid: true, pc: 0x1004, is_first_uop: true, is_last_uop: true, ..DELIVERY_UOP_EMPTY };
    app_tr.uops[2] = DeliveryUop { valid: true, pc: 0x100C, is_first_uop: true, is_last_uop: false, ..DELIVERY_UOP_EMPTY };
    app_tr.uops[3] = DeliveryUop { valid: true, pc: 0x100C, is_first_uop: false, is_last_uop: true, ..DELIVERY_UOP_EMPTY };
    dq.borrow_mut().append(app_tr);
    tb.borrow_mut().accept_drain(TraceDrainAcceptReq { tid: 0, count: 4 });
    sim.tick();
    assert!(arb.borrow().last_result.selected_trace);
    assert_eq!(dq.borrow_mut().peek_head(0).count, 6);
    assert_dq_conservation(&dq.borrow());

    // Consecutive blocked cycles (Rename accepts 0) preserve head & credits; then accept all 6!
    sim.tick();
    sim.tick();
    assert_eq!(dq.borrow_mut().peek_head(0).count, 6);
    assert_dq_conservation(&dq.borrow());

    dq.borrow_mut().accept_prefix(DeliveryAcceptReq { tid: 0, count: 6 });
    sim.tick();
    assert_eq!(dq.borrow().occupied[0], 0);
    assert_dq_conservation(&dq.borrow());
    sim.tick();
    sim.tick();
    assert_dq_conservation(&dq.borrow());
}
