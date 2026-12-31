//! Phase 1H standalone acceptance tests for `FTQ` early-mode tokens, paired slots,
//! independent 2/1 & 1/2 widths, confirmation bypass, full-queue confirm, and cuts
//! (`FTQ_Block_Spec.md` §§3–4).

use nova::cl::ftq::{FTQEarlyInsertReq, FTQPairInsertReq, PopHeadCountReq, FTQ};
use nova::cl::types::{
    FTQInsertReq, FtConfirmBundle, FtOverrideBundle, FtRetryBundle, PopHeadReq, TctHintBundle,
    TermKind, FT_TOKEN_EMPTY, TCT_HINT_BUNDLE_EMPTY,
};
use ratchet::Sim;

fn mk_ins(start: u64, end: u64, target: u64, bb_idx: Option<usize>) -> FTQInsertReq {
    FTQInsertReq {
        tid: 0,
        start_pc: start,
        end_pc: end,
        pred_target: target,
        pred_target_valid: target != 0,
        is_branch: target != 0,
        term_kind: if target != 0 {
            TermKind::Taken
        } else {
            TermKind::NoTerminal
        },
        term_slot: if target != 0 { Some(1) } else { None },
        bb_idx,
        window_base: start & !31,
        slots_valid: 0x0003,
    }
}

#[test]
fn width_2_1_b_as_head_retains_offset_1_and_width_1_2_cross_slot_peek() {
    // 2/1: paired insert (2 FTs/slot), scalar fetch (LANES = 1).
    let mut sim = Sim::new();
    let ftq = sim.add(FTQ::<16, 1, 1>::construct());
    sim.elaborate().unwrap();

    let g = ftq.borrow_mut().early_insert_pair(FTQEarlyInsertReq {
        tid: 0,
        fts: [
            mk_ins(0x1000, 0x1004, 0x20a0, None),
            mk_ins(0x20a0, 0x20a4, 0x3400, None),
        ],
        hints: [
            TctHintBundle { valid: true, token: FT_TOKEN_EMPTY, index: 11, prefer_trace: true },
            TctHintBundle { valid: true, token: FT_TOKEN_EMPTY, index: 22, prefer_trace: false },
        ],
        count: 2,
    });
    assert_eq!(g.granted_count, 2);
    assert_eq!(g.tokens[0].offset, 0);
    assert_eq!(g.tokens[1].offset, 1);
    sim.tick();

    // Confirm A only; B stays provisional.
    ftq.borrow_mut().confirm_ft(FtConfirmBundle {
        valid: true,
        token: g.tokens[0],
        bb_idx: 3,
        end_pc: 0x1004,
        pred_target: 0x20a0,
        pred_target_valid: true,
        is_branch: true,
        term_kind: TermKind::Taken,
        term_slot: Some(1),
        slots_valid: 0x0003,
    });
    // Same-edge bypass in peek_confirmed_head: sees confirmed A, stops before provisional B.
    let ch = ftq.borrow().peek_confirmed_head(0);
    assert_eq!(ch.count, 1);
    assert_eq!(ch.tokens[0], g.tokens[0]);
    assert_eq!(ch.fts[0].unwrap().ft_bb_idx, Some(3));
    sim.tick();

    // Pop A alone -> B becomes head in lane 0 while RETAINING original offset == 1!
    ftq.borrow_mut().pop_head(PopHeadReq { tid: 0, ft_end_pc: 0x1004 });
    sim.tick();
    assert_eq!(ftq.borrow().ft_size(0), 1);
    let pt = ftq.borrow().ftq_peek_pair_tokens(0);
    assert_eq!(pt.count, 1);
    assert_eq!(pt.tokens[0], g.tokens[1]);
    assert_eq!(pt.tokens[0].offset, 1, "surviving B must retain offset 1 as head");
    assert!(pt.provisional[0]);
    assert_eq!(pt.hints[0].index, 22);

    // 1/2: scalar insert (1 FT/slot), dual fetch (LANES = 2) -> cross-slot peek sees both.
    let mut sim2 = Sim::new();
    let ftq2 = sim2.add(FTQ::<16, 1, 2>::construct());
    sim2.elaborate().unwrap();

    ftq2.borrow_mut().bac_to_ftq(mk_ins(0x4000, 0x4008, 0x4020, Some(1)));
    sim2.tick();
    ftq2.borrow_mut().bac_to_ftq(mk_ins(0x4020, 0x4028, 0x4040, Some(2)));
    sim2.tick();

    let p2 = ftq2.borrow().ftq_peek_pair_tokens(0);
    assert_eq!(p2.count, 2);
    assert_eq!(p2.fts[0].unwrap().start_pc, 0x4000);
    assert_eq!(p2.fts[1].unwrap().start_pc, 0x4020);
    assert_ne!(p2.tokens[0].slot, p2.tokens[1].slot);
}

#[test]
fn full_queue_confirmation_two_confirms_with_concurrent_append_and_stale_ignored() {
    let mut sim = Sim::new();
    let ftq = sim.add(FTQ::<4, 1, 2>::construct());
    sim.elaborate().unwrap();

    // Fill all 4 pair slots (8 provisional FTs).
    let mut toks = Vec::new();
    for i in 0u64..4 {
        let base = 0x1000 + i * 0x100;
        let g = ftq.borrow_mut().early_insert_pair(FTQEarlyInsertReq {
            tid: 0,
            fts: [
                mk_ins(base, base + 4, base + 0x20, None),
                mk_ins(base + 0x20, base + 0x24, base + 0x100, None),
            ],
            hints: [TCT_HINT_BUNDLE_EMPTY; 2],
            count: 2,
        });
        assert_eq!(g.granted_count, 2);
        toks.push(g.tokens[0]);
        toks.push(g.tokens[1]);
        sim.tick();
    }
    assert!(ftq.borrow().is_full(0));

    // Confirm both FTs of slot 0 while FTQ is FULL!
    ftq.borrow_mut().confirm_ft(FtConfirmBundle {
        valid: true,
        token: toks[0],
        bb_idx: 10,
        end_pc: 0x1004,
        pred_target: 0x1020,
        pred_target_valid: true,
        is_branch: true,
        term_kind: TermKind::Taken,
        term_slot: Some(1),
        slots_valid: 3,
    });
    ftq.borrow_mut().confirm_ft(FtConfirmBundle {
        valid: true,
        token: toks[1],
        bb_idx: 11,
        end_pc: 0x1024,
        pred_target: 0x1100,
        pred_target_valid: true,
        is_branch: true,
        term_kind: TermKind::Taken,
        term_slot: Some(1),
        slots_valid: 3,
    });
    // Same-edge bypass shows both confirmed FTs even before tick.
    let ch = ftq.borrow().peek_confirmed_head(0);
    assert_eq!(ch.count, 2);
    assert_eq!(ch.fts[0].unwrap().ft_bb_idx, Some(10));
    assert_eq!(ch.fts[1].unwrap().ft_bb_idx, Some(11));
    sim.tick();
    assert_eq!(ftq.borrow().perf_confirmations.get(), 2);

    // Pop slot 0 (frees 1 slot), then concurrently confirm slot 1's 2 FTs + append slot 4!
    ftq.borrow_mut().pop_head_count(PopHeadCountReq {
        tid: 0,
        count: 2,
        ft_end_pcs: [0x1004, 0x1024],
    });
    sim.tick();
    assert!(!ftq.borrow().is_full(0));

    // Stale confirmation for already-popped toks[0] must be ignored.
    ftq.borrow_mut().confirm_ft(FtConfirmBundle {
        valid: true,
        token: toks[0],
        bb_idx: 99,
        end_pc: 0x1004,
        pred_target: 0,
        pred_target_valid: false,
        is_branch: false,
        term_kind: TermKind::NoTerminal,
        term_slot: None,
        slots_valid: 0,
    });
    sim.tick();
    assert_eq!(ftq.borrow().perf_confirmations_ignored.get(), 1);

    // Concurrent two confirmations + new pair append in the same cycle.
    ftq.borrow_mut().confirm_ft(FtConfirmBundle {
        valid: true,
        token: toks[2],
        bb_idx: 12,
        end_pc: 0x1104,
        pred_target: 0x1120,
        pred_target_valid: true,
        is_branch: true,
        term_kind: TermKind::Taken,
        term_slot: Some(1),
        slots_valid: 3,
    });
    ftq.borrow_mut().confirm_ft(FtConfirmBundle {
        valid: true,
        token: toks[3],
        bb_idx: 13,
        end_pc: 0x1124,
        pred_target: 0x1200,
        pred_target_valid: true,
        is_branch: true,
        term_kind: TermKind::Taken,
        term_slot: Some(1),
        slots_valid: 3,
    });
    ftq.borrow_mut().bac_to_ftq_pair(FTQPairInsertReq {
        tid: 0,
        fts: [
            mk_ins(0x5000, 0x5004, 0x5020, Some(20)),
            mk_ins(0x5020, 0x5024, 0x5040, Some(21)),
        ],
        count: 2,
    });
    sim.tick();
    assert_eq!(ftq.borrow().perf_confirmations.get(), 4);
    assert!(ftq.borrow().is_full(0));
}

#[test]
fn provisional_override_and_retry_cuts_preserve_surviving_lane_and_clear_hints() {
    let mut sim = Sim::new();
    let ftq = sim.add(FTQ::<16, 1, 2>::construct());
    sim.elaborate().unwrap();

    let g0 = ftq.borrow_mut().early_insert_pair(FTQEarlyInsertReq {
        tid: 0,
        fts: [
            mk_ins(0x1000, 0x1004, 0x20a0, None),
            mk_ins(0x20a0, 0x20a4, 0x3400, None),
        ],
        hints: [
            TctHintBundle { valid: true, token: FT_TOKEN_EMPTY, index: 5, prefer_trace: true },
            TctHintBundle { valid: true, token: FT_TOKEN_EMPTY, index: 6, prefer_trace: true },
        ],
        count: 2,
    });
    sim.tick();
    let g1 = ftq.borrow_mut().early_insert_pair(FTQEarlyInsertReq {
        tid: 0,
        fts: [mk_ins(0x3400, 0x3408, 0, None), mk_ins(0, 0, 0, None)],
        hints: [TCT_HINT_BUNDLE_EMPTY; 2],
        count: 1,
    });
    sim.tick();
    assert_eq!(ftq.borrow().ft_size(0), 3);

    // Override g0[0]: updates g0[0], clears its hint, removes g0[1] and g1[0].
    ftq.borrow_mut().override_ft(FtOverrideBundle {
        valid: true,
        token: g0.tokens[0],
        stage: 3,
        end_pc: 0x1008,
        pred_target: 0x4000,
        pred_target_valid: true,
        term_kind: TermKind::Taken,
        term_slot: Some(3),
        slots_valid: 0x000F,
        new_successor: 0x4000,
    });
    sim.tick();
    assert_eq!(ftq.borrow().ft_size(0), 1);
    assert_eq!(ftq.borrow().last_removed_count, 2);
    assert_eq!(ftq.borrow().last_removed_tokens[0], g0.tokens[1]);
    assert_eq!(ftq.borrow().last_removed_tokens[1], g1.tokens[0]);

    let p = ftq.borrow().ftq_peek_pair_tokens(0);
    assert_eq!(p.count, 1);
    assert_eq!(p.tokens[0], g0.tokens[0]);
    assert_eq!(p.fts[0].unwrap().pred_target, 0x4000);
    assert!(!p.hints[0].valid, "override must clear affected hint");
    assert!(!p.hints[0].prefer_trace, "override must clear trace preference");
    assert_eq!(p.hints[0].token, g0.tokens[0], "override must preserve original FT token");
    assert_eq!(p.hints[0].index, 5, "override must preserve original TCT index");

    // Retry g0[0]: removes g0[0] too -> queue becomes empty, free_count restored.
    ftq.borrow_mut().retry_ft(FtRetryBundle {
        valid: true,
        token: g0.tokens[0],
        stage: 4,
        orig_start_pc: 0x1000,
        suppress_start: false,
    });
    sim.tick();
    assert!(ftq.borrow().is_empty(0));
    assert_eq!(ftq.borrow().free_count, 16);
    assert_eq!(ftq.borrow().last_removed_count, 1);
    assert_eq!(ftq.borrow().last_removed_tokens[0], g0.tokens[0]);
}
