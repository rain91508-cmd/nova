//! Phase 1G standalone acceptance tests for `HistoryScalarTargetCL` (CPredv2 §§4.2–4.4, IndirectPred §4.1).

use nova::cl::gshare_v2::{HistoryFinalizeReq, HistoryScalarTargetCL, IndirectExposeCheck};
use ratchet::Sim;

#[test]
fn two_new_bbs_vs_open_row_one_checkpoint_replay_and_exposed_indirect() {
    let mut sim = Sim::new();
    let hs = sim.add(HistoryScalarTargetCL::<1, 64>::construct());
    sim.elaborate().unwrap();

    // Lookahead advance then rollback restores exact pre-FT GHR.
    hs.borrow_mut().advance_lookahead(0, 2, 0b11);
    sim.tick();
    assert_eq!(hs.borrow().lookahead_ghr[0], 0b11);
    hs.borrow_mut().rollback_lookahead(0, 0b01);
    sim.tick();
    assert_eq!(hs.borrow().lookahead_ghr[0], 0b01);

    // Two new BBs allocate 2 distinct rows/checkpoints.
    hs.borrow_mut().finalize_group(HistoryFinalizeReq {
        tid: 0,
        lane_count: 2,
        lane_new_bb: [true, true],
        lane_cond_bits: [1, 0],
        lane_cond_count: [1, 1],
    });
    sim.tick();
    assert_eq!(hs.borrow().last_finalized_count, 2);
    assert_eq!(hs.borrow().last_rows_allocated, 2);
    assert_eq!(hs.borrow().front_ghr[0], 0b10);

    // Open row reuse: A opens a sequential row (lane_new_bb=false -> alloc 1), B reuses it (alloc 0).
    hs.borrow_mut().finalize_group(HistoryFinalizeReq {
        tid: 0,
        lane_count: 2,
        lane_new_bb: [false, false],
        lane_cond_bits: [0, 0],
        lane_cond_count: [0, 0],
    });
    sim.tick();
    assert_eq!(hs.borrow().last_finalized_count, 2);
    assert_eq!(hs.borrow().last_rows_allocated, 1);

    // One remaining checkpoint + two new BBs: finalizes A (1 row), stalls B!
    hs.borrow_mut().set_free_ckpts(0, 1);
    sim.tick();
    hs.borrow_mut().finalize_group(HistoryFinalizeReq {
        tid: 0,
        lane_count: 2,
        lane_new_bb: [true, true],
        lane_cond_bits: [1, 1],
        lane_cond_count: [1, 1],
    });
    sim.tick();
    assert_eq!(hs.borrow().last_finalized_count, 1);
    assert_eq!(hs.borrow().last_rows_allocated, 1);
    assert!(hs.borrow().last_b_stalled);

    // Newly exposed indirect with no target -> needs scalar lookup + demotes to fallthrough.
    let ind = hs.borrow_mut().check_exposed_indirect(IndirectExposeCheck {
        is_indirect: true,
        target_known: false,
        predicted_target: 0,
        fallthrough_pc: 0x2004,
    });
    assert!(ind.needs_scalar_lookup && ind.demoted_to_fallthrough && ind.effective_target == 0x2004);
}
