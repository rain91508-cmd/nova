//! Phase 1N standalone acceptance tests for `DecodeTemplateSplitCL` (Decode §§1–2.1).

use nova::cl::decode::{DecodeDynInput, DecodeTemplateSplitCL};
use ratchet::Sim;

#[test]
fn both_sources_continuity_before_mispredict_target_verify_nop_and_live_vector_expansion() {
    let mut sim = Sim::new();
    let dec = sim.add(DecodeTemplateSplitCL::construct());
    sim.elaborate().unwrap();

    dec.borrow_mut().set_expected_pc(0x1000);
    dec.borrow_mut().update_vec_state(8, 0x1);
    sim.tick();

    // 1. Direct unconditional jump verified identically for ordinary & trace sources.
    for from_trace in [false, true] {
        let out = dec.borrow_mut().check_dynamic(DecodeDynInput {
            valid: true,
            from_trace,
            pc: 0x1000,
            inst: 0x0080_006F,
            is_32bit: true,
            delivered_next_pc: 0x1008,
            decoded_direct_target: 0x1008,
            is_direct_uncond: true,
            ..Default::default()
        });
        assert!(out.trace_eligible);
        assert!(out.direct_target_verified && !out.early_mispredict);
        assert_eq!(out.last2_key, 0x1002);
    }

    // 2. Discontinuity MUST precede early mispredict!
    let disc = dec.borrow_mut().check_dynamic(DecodeDynInput {
        valid: true,
        from_trace: true,
        pc: 0x1004, // != expected 0x1000
        inst: 0x0080_006F,
        is_32bit: true,
        delivered_next_pc: 0x9999, // would be mispredict if checked first
        decoded_direct_target: 0x100C,
        is_direct_uncond: true,
        ..Default::default()
    });
    assert!(disc.continuity_discontinuity && !disc.early_mispredict);

    // 3. True no-op absorbed (uop_count == 0), compressed last2_key == pc.
    let nop = dec.borrow_mut().check_dynamic(DecodeDynInput {
        valid: true,
        from_trace: false,
        pc: 0x1000,
        inst: 0x0001, // c.nop
        is_32bit: false,
        rd_is_x0_alu: true,
        ..Default::default()
    });
    assert!(nop.absorbed_true_nop && nop.uop_count == 0 && nop.last2_key == 0x1000);

    // 4. Unsupported forms (vsetvl, fence, fault) route through ordinary service (trace_eligible=false).
    let vset = dec.borrow_mut().check_dynamic(DecodeDynInput {
        valid: true,
        pc: 0x1000,
        is_vsetvl: true,
        ..Default::default()
    });
    assert!(!vset.trace_eligible);

    // 5. Live vector state expansion & stall retention + squash cancellation.
    let v_out = dec.borrow_mut().check_dynamic(DecodeDynInput {
        valid: true,
        from_trace: true,
        pc: 0x1000,
        is_32bit: true,
        is_vector: true,
        vector_uops: 4,
        ..Default::default()
    });
    assert_eq!(v_out.uop_count, 4);

    dec.borrow_mut().start_vector_expansion(0x1000, 4);
    sim.tick();
    dec.borrow_mut().accept_vector_uops(2);
    sim.tick();
    assert!(dec.borrow().vec_exp_active && dec.borrow().vec_exp_idx == 2);

    // Interrupt/squash clears expansion state.
    dec.borrow_mut().squash();
    sim.tick();
    assert!(!dec.borrow().vec_exp_active && dec.borrow().vec_exp_idx == 0);
}
