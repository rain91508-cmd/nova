//! Phase 1M standalone acceptance tests for `TraceBufferCL` (TraceCache §§2.2, 3.1, 3.3).

use nova::cl::trace_buffer::{
    PayloadInstallReq, PayloadReadReq, TraceBufCancelReserveReq, TraceBufCancelSuffixReq,
    TraceBufReserveReq, TraceBufferCL, TraceDrainAcceptReq, TraceValidateRowReq,
};
use nova::cl::types::{
    FtToken, TraceOperand, TraceTemplate, TRACE_OPERAND_ABSENT, TRACE_OPERAND_FFLAGS,
    TRACE_TEMPLATE_EMPTY,
};
use ratchet::Sim;

fn mk_tpl(inst: u32, cat: u8, controls: u16, ft_ord: u8, hw_off: u8) -> TraceTemplate {
    TraceTemplate {
        inst,
        srcs: [
            TraceOperand { class: 0, index: 1 },
            TraceOperand { class: 1, index: 2 },
            TRACE_OPERAND_FFLAGS,
            TRACE_OPERAND_ABSENT,
        ],
        dests: [TraceOperand { class: 2, index: 3 }, TRACE_OPERAND_ABSENT],
        op_class: 12,
        category: cat,
        special_class: 2,
        ft_ordinal: ft_ord,
        halfword_offset: hw_off,
        is_32bit: true,
        src_count: 3,
        dest_count: 1,
        controls,
    }
}

fn check_row_credits(tb: &TraceBufferCL<128, 4, 1>) {
    let total = tb.free_rows[0] + tb.reserved_rows[0] + tb.occupied[0] + tb.pending_return[0];
    assert_eq!(total, 4, "trace buffer row credit conservation violated");
}

#[test]
fn roundtrip_templates_dual_read_delayed_bank2_and_two_row_drain_cap() {
    let mut sim = Sim::new();
    let tb = sim.add(TraceBufferCL::<128, 4, 1>::construct());
    sim.elaborate().unwrap();

    // Install entry 5 (version 3) with 4 templates in bank 0 and 3 in bank 1 (all template classes).
    let mut b0 = [TRACE_TEMPLATE_EMPTY; 8];
    let mut b1 = [TRACE_TEMPLATE_EMPTY; 8];
    b0[0] = mk_tpl(0x0000_0063, 1, 0x3A5, 0, 0); // control transfer
    b0[1] = mk_tpl(0x0000_2083, 2, 0x054, 0, 2); // scalar memory
    b0[2] = mk_tpl(0x0200_0057, 3, 0x02F, 1, 0); // vector compute
    b0[3] = mk_tpl(0x0200_0007, 4, 0x1B2, 1, 2); // vector memory
    b1[0] = mk_tpl(0x0010_0093, 0, 0x000, 1, 4); // other eligible
    b1[1] = mk_tpl(0x0020_0113, 0, 0x000, 2, 0);
    b1[2] = mk_tpl(0x0030_0193, 0, 0x000, 2, 2);

    tb.borrow_mut().install_payload(PayloadInstallReq {
        entry_idx: 5,
        version: 3,
        bank0_count: 4,
        bank0: b0,
        bank1_count: 3,
        bank1: b1,
    });
    sim.tick();

    // Reserve 2 rows and read bank 0 first, then delay bank 1 to a later cycle.
    tb.borrow_mut().reserve_rows(TraceBufReserveReq { tid: 0, rows: 2 });
    sim.tick();
    check_row_credits(&tb.borrow());

    let tok = FtToken { valid: true, tid: 0, slot: 1, offset: 0, gen: 1 };
    tb.borrow_mut().read_payload(PayloadReadReq {
        tid: 0,
        entry_idx: 5,
        expected_version: 3,
        read_bank0: true,
        read_bank1: false,
        ft_token: tok,
        validated_bank0: 4,
        validated_bank1: 0,
    });
    sim.tick();
    assert_eq!(tb.borrow().occupied[0], 1);
    assert_eq!(tb.borrow().reserved_rows[0], 1);
    check_row_credits(&tb.borrow());

    // Delayed second bank read with matching version 3.
    assert!(tb.borrow_mut().check_read_version(5, 3));
    tb.borrow_mut().read_payload(PayloadReadReq {
        tid: 0,
        entry_idx: 5,
        expected_version: 3,
        read_bank0: false,
        read_bank1: true,
        ft_token: tok,
        validated_bank0: 0,
        validated_bank1: 3,
    });
    sim.tick();
    assert_eq!(tb.borrow().occupied[0], 2);

    // Install a third row (entry 6, 2 templates) so 3 rows are occupied -> third row MUST wait!
    let mut c0 = [TRACE_TEMPLATE_EMPTY; 8];
    c0[0] = mk_tpl(0x0040_0213, 0, 0, 0, 0);
    c0[1] = mk_tpl(0x0050_0293, 0, 0, 0, 2);
    tb.borrow_mut().install_payload(PayloadInstallReq {
        entry_idx: 6,
        version: 1,
        bank0_count: 2,
        bank0: c0,
        bank1_count: 0,
        bank1: [TRACE_TEMPLATE_EMPTY; 8],
    });
    tb.borrow_mut().reserve_rows(TraceBufReserveReq { tid: 0, rows: 1 });
    sim.tick();
    tb.borrow_mut().read_payload(PayloadReadReq {
        tid: 0,
        entry_idx: 6,
        expected_version: 1,
        read_bank0: true,
        read_bank1: false,
        ft_token: tok,
        validated_bank0: 2,
        validated_bank1: 0,
    });
    sim.tick();
    assert_eq!(tb.borrow().occupied[0], 3);

    // Drain view combines row 0 (4) + row 1 (3) = 7 templates; row 2 waits even though 7 < 8!
    let dv = tb.borrow_mut().peek_drain(0);
    assert_eq!(dv.count, 7);
    assert_eq!(dv.from_second_row_count, 3);
    assert_eq!(dv.templates[0], b0[0]);
    assert_eq!(dv.templates[3], b0[3]);
    assert_eq!(dv.templates[4], b1[0]);
    assert_eq!(dv.templates[6], b1[2]);

    // Partial accept of 5 templates: pops row 0 (4) and consumes 1 from row 1.
    tb.borrow_mut().accept_drain(TraceDrainAcceptReq { tid: 0, count: 5 });
    sim.tick();
    assert_eq!(tb.borrow().occupied[0], 2);
    assert_eq!(tb.borrow().pending_return[0], 1, "freed row credit returns next cycle");
    check_row_credits(&tb.borrow());
    sim.tick();
    assert_eq!(tb.borrow().free_rows[0], 2);
    check_row_credits(&tb.borrow());
}

#[test]
fn version_mismatch_cancel_reserve_and_suffix_cancel_preserve_credits() {
    let mut sim = Sim::new();
    let tb = sim.add(TraceBufferCL::<128, 4, 1>::construct());
    sim.elaborate().unwrap();

    let mut b0 = [TRACE_TEMPLATE_EMPTY; 8];
    b0[0] = mk_tpl(0x13, 0, 0, 0, 0);
    b0[1] = mk_tpl(0x93, 0, 0, 0, 2);
    tb.borrow_mut().install_payload(PayloadInstallReq {
        entry_idx: 10,
        version: 7,
        bank0_count: 2,
        bank0: b0,
        bank1_count: 2,
        bank1: b0,
    });
    tb.borrow_mut().reserve_rows(TraceBufReserveReq { tid: 0, rows: 3 });
    sim.tick();
    check_row_credits(&tb.borrow());

    // Cancel 1 unused reservation -> returns next cycle.
    tb.borrow_mut().cancel_reserve(TraceBufCancelReserveReq { tid: 0, rows: 1 });
    sim.tick();
    assert_eq!(tb.borrow().reserved_rows[0], 2);
    assert_eq!(tb.borrow().pending_return[0], 1);
    check_row_credits(&tb.borrow());
    sim.tick();
    assert_eq!(tb.borrow().free_rows[0], 2);

    // Dual read with WRONG version (6 != 7) -> writes 0 rows, releases 2 reserved rows next cycle.
    tb.borrow_mut().read_payload(PayloadReadReq {
        tid: 0,
        entry_idx: 10,
        expected_version: 6,
        read_bank0: true,
        read_bank1: true,
        ft_token: FtToken::default(),
        validated_bank0: 2,
        validated_bank1: 2,
    });
    sim.tick();
    assert_eq!(tb.borrow().occupied[0], 0);
    assert_eq!(tb.borrow().perf_version_mismatches.get(), 1);
    sim.tick();
    assert_eq!(tb.borrow().free_rows[0], 4);
    check_row_credits(&tb.borrow());

    // Dual read with live version 7, then cancel suffix keeping 1 row trimmed to 1 template.
    tb.borrow_mut().reserve_rows(TraceBufReserveReq { tid: 0, rows: 2 });
    sim.tick();
    tb.borrow_mut().read_payload(PayloadReadReq {
        tid: 0,
        entry_idx: 10,
        expected_version: 7,
        read_bank0: true,
        read_bank1: true,
        ft_token: FtToken::default(),
        validated_bank0: 1,
        validated_bank1: 2,
    });
    sim.tick();
    // Validate row 0 up to 2, then cancel row 1 and trim row 0 to 1.
    tb.borrow_mut().validate_row(TraceValidateRowReq { tid: 0, row_rel: 0, validated_prefix: 2 });
    sim.tick();
    assert_eq!(tb.borrow_mut().peek_drain(0).count, 4);

    tb.borrow_mut().cancel_suffix(TraceBufCancelSuffixReq {
        tid: 0,
        keep_rows: 1,
        trim_tail_count: Some(1),
    });
    sim.tick();
    assert_eq!(tb.borrow().occupied[0], 1);
    assert_eq!(tb.borrow_mut().peek_drain(0).count, 1);
    sim.tick();
    assert_eq!(tb.borrow().free_rows[0], 3);
    check_row_credits(&tb.borrow());
}
