//! Phase 2D standalone acceptance tests for `TraceCacheCL` (TraceCache §§3, 5).

use nova::cl::trace_cache::{
    TraceCacheCL, TraceSelectionStage, TraceTransferFacts, TRACE_SELECTION_EMPTY,
};
use nova::cl::types::{FtToken, ICacheLineRef, FT_TOKEN_EMPTY, ICACHE_LINE_REF_EMPTY};
use ratchet::Sim;

fn tok(slot: u8, off: u8, gen: u8) -> FtToken {
    FtToken { valid: true, tid: 0, slot, offset: off, gen }
}

#[test]
fn deliver_valid_a_reject_b_delay_bank2_internal_cut_page_split_and_edge_revoke() {
    let mut sim = Sim::new();
    let tc = sim.add(TraceCacheCL::<1>::construct());
    sim.elaborate().unwrap();

    let lref0 = ICacheLineRef { valid: true, set: 1, way: 0, gen: 2 };
    let lref1 = ICacheLineRef { valid: true, set: 2, way: 1, gen: 3 };

    // 1. Deliver valid A and reject B on changed path (live_successors[0] != expected).
    tc.borrow_mut().stage_selection(TraceSelectionStage {
        valid: true,
        tid: 0,
        entry_idx: 4,
        version: 1,
        bank0_count: 8,
        bank1_count: 4,
        bank0_read_done: true,
        bank1_read_done: true,
        ft_count: 2,
        ft_tokens: [tok(0, 0, 1), tok(0, 1, 1), FT_TOKEN_EMPTY, FT_TOKEN_EMPTY],
        expected_successors: [0x20a0, 0, 0, 0],
        line_refs: [lref0, lref1, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY],
        reserved_rows: 2,
        ..TRACE_SELECTION_EMPTY
    });
    sim.tick();

    // Downstream stall retains reservations & staged selection.
    tc.borrow_mut().validate_and_transfer(TraceTransferFacts {
        valid: true,
        tid: 0,
        entry_version_live: true,
        ft_confirmed: [true, true, false, false],
        ft_token_live: [true, true, false, false],
        live_successors: [0x9999, 0, 0, 0],
        line_ref_live: [true, true, false, false],
        downstream_ready: false,
    });
    sim.tick();
    assert!(tc.borrow().staged[0].valid && tc.borrow().held_reservations[0] == 2);

    // Now downstream ready, but successor changed (0x9999 != 0x20a0): delivers A (1 FT), rejects B (fallback=true).
    tc.borrow_mut().validate_and_transfer(TraceTransferFacts {
        valid: true,
        tid: 0,
        entry_version_live: true,
        ft_confirmed: [true, true, false, false],
        ft_token_live: [true, true, false, false],
        live_successors: [0x9999, 0, 0, 0],
        line_ref_live: [true, true, false, false],
        downstream_ready: true,
    });
    sim.tick();
    let o1 = tc.borrow().last_outcome[0];
    assert!(o1.valid && o1.transferred_fts == 1 && o1.fallback_to_fetch);

    // 2. Delay bank 2 + restart inside FT (internal cut continuation) + cross cache line.
    tc.borrow_mut().stage_selection(TraceSelectionStage {
        valid: true,
        tid: 0,
        entry_idx: 5,
        version: 2,
        bank0_count: 8,
        bank1_count: 6,
        bank0_read_done: true,
        bank1_read_done: false, // bank 2 delayed!
        ft_count: 2,
        ft_tokens: [tok(1, 0, 1), tok(1, 1, 1), FT_TOKEN_EMPTY, FT_TOKEN_EMPTY],
        expected_successors: [0x20a0, 0, 0, 0],
        line_refs: [lref0, lref1, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY],
        cont_valid: true,
        cont_window_base: 0x20a0,
        cont_resume_granule: 6,
        reserved_rows: 2,
        ..TRACE_SELECTION_EMPTY
    });
    sim.tick();
    tc.borrow_mut().validate_and_transfer(TraceTransferFacts {
        valid: true,
        tid: 0,
        entry_version_live: true,
        ft_confirmed: [true, true, false, false],
        ft_token_live: [true, true, false, false],
        live_successors: [0x20a0, 0, 0, 0],
        line_ref_live: [true, true, false, false],
        downstream_ready: true,
    });
    sim.tick();
    assert!(tc.borrow().last_outcome[0].suffix_staged, "delayed bank 2 keeps suffix staged");

    // Complete bank 2 read -> transfers full 14 insts & signals restart inside FT at granule 6!
    tc.borrow_mut().complete_bank2_read(0);
    sim.tick();
    tc.borrow_mut().validate_and_transfer(TraceTransferFacts {
        valid: true,
        tid: 0,
        entry_version_live: true,
        ft_confirmed: [true, true, false, false],
        ft_token_live: [true, true, false, false],
        live_successors: [0x20a0, 0, 0, 0],
        line_ref_live: [true, true, false, false],
        downstream_ready: true,
    });
    sim.tick();
    let o2 = tc.borrow().last_outcome[0];
    assert_eq!(o2.transferred_insts, 14);
    assert!(o2.restart_inside_ft && o2.resume_granule == 6 && o2.cont_issued);

    // 3. Reject cross-page split before its first halfword (split_before_inst = 3).
    tc.borrow_mut().stage_selection(TraceSelectionStage {
        valid: true,
        tid: 0,
        entry_idx: 6,
        version: 1,
        bank0_count: 6,
        bank0_read_done: true,
        ft_count: 1,
        ft_tokens: [tok(2, 0, 1), FT_TOKEN_EMPTY, FT_TOKEN_EMPTY, FT_TOKEN_EMPTY],
        line_refs: [lref0, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY],
        has_cross_page_split: true,
        split_before_inst: 3,
        reserved_rows: 1,
        ..TRACE_SELECTION_EMPTY
    });
    sim.tick();
    tc.borrow_mut().validate_and_transfer(TraceTransferFacts {
        valid: true,
        tid: 0,
        entry_version_live: true,
        ft_confirmed: [true, false, false, false],
        ft_token_live: [true, false, false, false],
        live_successors: [0; 4],
        line_ref_live: [true, false, false, false],
        downstream_ready: true,
    });
    sim.tick();
    let o3 = tc.borrow().last_outcome[0];
    assert_eq!(o3.transferred_insts, 3);
    assert!(o3.fallback_to_fetch);
    assert_eq!(tc.borrow().perf_page_split_rejects.get(), 1);

    // 4. Revoke dependency on the transfer edge -> invalidation wins!
    tc.borrow_mut().stage_selection(TraceSelectionStage {
        valid: true,
        tid: 0,
        entry_idx: 7,
        version: 1,
        bank0_count: 8,
        bank0_read_done: true,
        ft_count: 1,
        ft_tokens: [tok(3, 0, 1), FT_TOKEN_EMPTY, FT_TOKEN_EMPTY, FT_TOKEN_EMPTY],
        line_refs: [lref0, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY],
        reserved_rows: 1,
        ..TRACE_SELECTION_EMPTY
    });
    sim.tick();
    tc.borrow_mut().invalidate_line(lref0);
    tc.borrow_mut().validate_and_transfer(TraceTransferFacts {
        valid: true,
        tid: 0,
        entry_version_live: true,
        ft_confirmed: [true, false, false, false],
        ft_token_live: [true, false, false, false],
        live_successors: [0; 4],
        line_ref_live: [true, false, false, false],
        downstream_ready: true,
    });
    sim.tick();
    let o4 = tc.borrow().last_outcome[0];
    assert!(o4.revoked_on_edge && o4.transferred_fts == 0 && o4.fallback_to_fetch);
    assert_eq!(tc.borrow().perf_edge_revocations.get(), 1);
}

// ICache spec 4.8b rows T8/T11, transfer leg: every source
// reference is rechecked before transfer. A dead second
// reference revokes the whole transfer (no partial prefix
// becomes usable), a revocation staged in the same cycle as
// the selection wins, and a revocation with no validation
// that cycle clears the staged selection.
#[test]
fn t8_t11_transfer_recheck_dead_ref_and_same_cycle_revoke_win() {
    let mut sim = Sim::new();
    let tc = sim.add(TraceCacheCL::<1>::construct());
    sim.elaborate().unwrap();
    let lref0 = ICacheLineRef { valid: true, set: 1, way: 0, gen: 2 };
    let lref1 = ICacheLineRef { valid: true, set: 2, way: 1, gen: 3 };
    let stage = |tc: &ratchet::CompHandle<TraceCacheCL<1>>, idx: u16| {
        tc.borrow_mut().stage_selection(TraceSelectionStage {
            valid: true,
            tid: 0,
            entry_idx: idx,
            version: 1,
            bank0_count: 8,
            bank1_count: 4,
            bank0_read_done: true,
            bank1_read_done: true,
            ft_count: 2,
            ft_tokens: [tok(0, 0, 1), tok(0, 1, 1), FT_TOKEN_EMPTY, FT_TOKEN_EMPTY],
            expected_successors: [0x20a0, 0, 0, 0],
            line_refs: [lref0, lref1, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY],
            reserved_rows: 2,
            ..TRACE_SELECTION_EMPTY
        });
    };
    let facts = |live: [bool; 4]| TraceTransferFacts {
        valid: true,
        tid: 0,
        entry_version_live: true,
        ft_confirmed: [true, true, false, false],
        ft_token_live: [true, true, false, false],
        live_successors: [0x20a0, 0, 0, 0],
        line_ref_live: live,
        downstream_ready: true,
    };

    // Dead second reference at transfer recheck: whole transfer
    // loses, even though the first FT alone is live.
    stage(&tc, 4);
    sim.tick();
    tc.borrow_mut().validate_and_transfer(facts([true, false, false, false]));
    sim.tick();
    let o = tc.borrow().last_outcome[0];
    assert!(o.valid && o.revoked_on_edge && o.transferred_fts == 0 && o.fallback_to_fetch);
    assert!(!tc.borrow().staged[0].valid);

    // Revocation in the same cycle the selection stages wins:
    // a later validation with stale live facts transfers nothing.
    stage(&tc, 5);
    tc.borrow_mut().invalidate_line_ext(lref1);
    sim.tick();
    assert!(!tc.borrow().staged[0].valid, "same-cycle revocation clears the staged selection");
    tc.borrow_mut().validate_and_transfer(facts([true, true, false, false]));
    sim.tick();
    assert_eq!(tc.borrow().last_outcome[0].transferred_fts, 0);

    // Revocation with no validation that cycle clears staged work.
    stage(&tc, 6);
    sim.tick();
    assert!(tc.borrow().staged[0].valid);
    tc.borrow_mut().invalidate_line_ext(lref0);
    sim.tick();
    assert!(!tc.borrow().staged[0].valid);
    assert!(tc.borrow().last_outcome[0].revoked_on_edge);
}
