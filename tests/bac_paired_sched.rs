//! Phase 1A standalone acceptance tests for `BacPairedSchedCL` (BACv2 §§3, 6.2a, 7).

use nova::cl::bac_v2::{
    BacExternalSquash, BacLaneProposal, BacPairedOffer, BacPairedSchedCL,
};
use nova::cl::types::{
    FtConfirmBundle, FtOverrideBundle, FtRetryBundle, FtToken, TermKind, FT_TOKEN_EMPTY,
};
use ratchet::Sim;

fn tok(slot: u8, off: u8, gen: u8) -> FtToken {
    FtToken { valid: true, tid: 0, slot, offset: off, gen }
}

fn lane(start: u64, end: u64, taken: bool, target: u64) -> BacLaneProposal {
    BacLaneProposal {
        valid: true,
        start_pc: start,
        end_pc: end,
        pred_taken: taken,
        pred_target: target,
        pred_target_valid: target != 0,
    }
}

#[test]
fn accept_two_taken_refuse_b_block_all_zero_target_demote_and_override() {
    let mut sim = Sim::new();
    let bac = sim.add(BacPairedSchedCL::<1>::construct());
    sim.elaborate().unwrap();

    bac.borrow_mut().set_pc(0, 0x1000);
    sim.tick();

    // 1. Accept two taken targets in one cycle: A (0x1000->0x20a0) + B (0x20a0->0x3400).
    let t0a = tok(0, 0, 1);
    let t0b = tok(0, 1, 1);
    bac.borrow_mut().offer_s1(BacPairedOffer {
        tid: 0,
        ftq_has_slot: true,
        transport_free_windows: 10,
        lane_a: lane(0x1000, 0x1004, true, 0x20a0),
        lane_b: lane(0x20a0, 0x20a4, true, 0x3400),
        tokens: [t0a, t0b],
    });
    sim.tick();
    assert_eq!(bac.borrow().last_granted[0], 2);
    assert_eq!(bac.borrow().lookahead_pc[0], 0x3400);
    assert_eq!(bac.borrow().in_flight_count[0], 2);

    // 2. Refuse B (only 1 transport window free): admits A alone, next lookahead = A's target.
    bac.borrow_mut().offer_s1(BacPairedOffer {
        tid: 0,
        ftq_has_slot: true,
        transport_free_windows: 1,
        lane_a: lane(0x3400, 0x3404, true, 0x3820),
        lane_b: lane(0x3820, 0x3824, true, 0x4000),
        tokens: [tok(1, 0, 1), tok(1, 1, 1)],
    });
    sim.tick();
    assert_eq!(bac.borrow().last_granted[0], 1);
    assert_eq!(bac.borrow().last_tokens[0][1], FT_TOKEN_EMPTY, "no orphan B");
    assert_eq!(bac.borrow().lookahead_pc[0], 0x3820);

    // 3. Block all (FTQ full): grants 0, lookahead_pc stays 0x3820, confirm STILL advances bac_pc!
    bac.borrow_mut().offer_s1(BacPairedOffer {
        tid: 0,
        ftq_has_slot: false,
        transport_free_windows: 4,
        lane_a: lane(0x3820, 0x3824, true, 0x5000),
        lane_b: BacLaneProposal::default(),
        tokens: [tok(2, 0, 1), FT_TOKEN_EMPTY],
    });
    bac.borrow_mut().submit_confirm(FtConfirmBundle {
        valid: true,
        token: t0a,
        bb_idx: 1,
        end_pc: 0x1004,
        pred_target: 0x20a0,
        pred_target_valid: true,
        is_branch: true,
        term_kind: TermKind::Taken,
        term_slot: Some(1),
        slots_valid: 3,
    });
    sim.tick();
    assert_eq!(bac.borrow().last_granted[0], 0);
    assert_eq!(bac.borrow().lookahead_pc[0], 0x3820, "no skipped PC on refusal");
    assert_eq!(bac.borrow().bac_pc[0], 0x20a0, "confirm advances bac_pc even in FTQFull");

    // 4. Zero-target redirect demotes to fall-through end_pc (0x3824).
    let mut bad_a = lane(0x3820, 0x3824, true, 0);
    bad_a.pred_target_valid = true; // even if valid bit mistakenly set, target==0 demotes!
    bac.borrow_mut().offer_s1(BacPairedOffer {
        tid: 0,
        ftq_has_slot: true,
        transport_free_windows: 4,
        lane_a: bad_a,
        lane_b: BacLaneProposal::default(),
        tokens: [tok(2, 0, 1), FT_TOKEN_EMPTY],
    });
    sim.tick();
    assert_eq!(bac.borrow().last_granted[0], 1);
    assert_eq!(bac.borrow().lookahead_pc[0], 0x3824, "zero target demoted to fallthrough");

    // 5. Override A (stage 4 beats stage 3 for same token) updates lookahead_pc and blocks same-cycle S1.
    let t2 = tok(2, 0, 1);
    bac.borrow_mut().submit_override(FtOverrideBundle {
        valid: true,
        token: t2,
        stage: 3,
        end_pc: 0x3824,
        pred_target: 0x6000,
        pred_target_valid: true,
        term_kind: TermKind::Taken,
        term_slot: Some(1),
        slots_valid: 3,
        new_successor: 0x6000,
    });
    bac.borrow_mut().submit_override(FtOverrideBundle {
        valid: true,
        token: t2,
        stage: 4,
        end_pc: 0x3824,
        pred_target: 0x7000,
        pred_target_valid: true,
        term_kind: TermKind::Taken,
        term_slot: Some(1),
        slots_valid: 3,
        new_successor: 0x7000,
    });
    bac.borrow_mut().offer_s1(BacPairedOffer {
        tid: 0,
        ftq_has_slot: true,
        transport_free_windows: 4,
        lane_a: lane(0x3824, 0x3828, false, 0),
        lane_b: BacLaneProposal::default(),
        tokens: [tok(3, 0, 1), FT_TOKEN_EMPTY],
    });
    sim.tick();
    assert_eq!(bac.borrow().last_granted[0], 0, "no new S1 grant on cut");
    assert_eq!(bac.borrow().lookahead_pc[0], 0x7000, "later stage 4 override wins");
}

#[test]
fn boundary_replay_runs_alone_survives_retry_and_releases_on_confirm() {
    let mut sim = Sim::new();
    let bac = sim.add(BacPairedSchedCL::<1>::construct());
    sim.elaborate().unwrap();

    // External boundary replay sets suppress_start=true at 0x9000.
    bac.borrow_mut().external_squash(BacExternalSquash {
        valid: true,
        tid: 0,
        redirect_pc: 0x9000,
        is_boundary_replay: true,
    });
    sim.tick();
    assert!(bac.borrow().suppress_start[0]);
    assert_eq!(bac.borrow().lookahead_pc[0], 0x9000);

    // Offer A+B during boundary replay -> MUST admit A alone and set replay_blocking=true.
    let trep = tok(0, 0, 2);
    bac.borrow_mut().offer_s1(BacPairedOffer {
        tid: 0,
        ftq_has_slot: true,
        transport_free_windows: 10,
        lane_a: lane(0x9000, 0x9008, true, 0x90a0),
        lane_b: lane(0x90a0, 0x90a4, true, 0x9100),
        tokens: [trep, tok(0, 1, 2)],
    });
    sim.tick();
    assert_eq!(bac.borrow().last_granted[0], 1, "replay runs alone");
    assert!(bac.borrow().replay_blocking[0]);

    // Younger issue is blocked while replay_blocking is active.
    bac.borrow_mut().offer_s1(BacPairedOffer {
        tid: 0,
        ftq_has_slot: true,
        transport_free_windows: 8,
        lane_a: lane(0x90a0, 0x90a4, false, 0),
        lane_b: BacLaneProposal::default(),
        tokens: [tok(1, 0, 2), FT_TOKEN_EMPTY],
    });
    sim.tick();
    assert_eq!(bac.borrow().last_granted[0], 0, "replay blocks younger issue");

    // Retry preserves suppress_start=true and restores 0x9000.
    bac.borrow_mut().submit_retry(FtRetryBundle {
        valid: true,
        token: trep,
        stage: 3,
        orig_start_pc: 0x9000,
        suppress_start: true,
    });
    sim.tick();
    assert!(bac.borrow().suppress_start[0]);
    assert!(!bac.borrow().replay_blocking[0]);
    assert_eq!(bac.borrow().lookahead_pc[0], 0x9000);

    // Re-issue replay, then confirm -> releases replay_blocking and clears suppress_start.
    let trep2 = tok(2, 0, 2);
    bac.borrow_mut().offer_s1(BacPairedOffer {
        tid: 0,
        ftq_has_slot: true,
        transport_free_windows: 8,
        lane_a: lane(0x9000, 0x9008, false, 0),
        lane_b: BacLaneProposal::default(),
        tokens: [trep2, FT_TOKEN_EMPTY],
    });
    sim.tick();
    assert!(bac.borrow().replay_blocking[0]);

    bac.borrow_mut().submit_confirm(FtConfirmBundle {
        valid: true,
        token: trep2,
        bb_idx: 5,
        end_pc: 0x9008,
        pred_target: 0,
        pred_target_valid: false,
        is_branch: false,
        term_kind: TermKind::NoTerminal,
        term_slot: None,
        slots_valid: 0,
    });
    sim.tick();
    assert!(!bac.borrow().replay_blocking[0]);
    assert!(!bac.borrow().suppress_start[0]);
    assert_eq!(bac.borrow().bac_pc[0], 0x9008);
}
