//! Phase 3A subsystem integration harness: Two-taken producer.
//!
//! Connects real `BacPairedSchedCL`, `LookaheadPairedBtbCL`, `PairPredictCL`,
//! `TageScUnitCL`, `PairedTransportCL`, `BpuEarlyPairedCtrlCL`, `RAS`, and `FTQ`.
//! Exercises the retained 3A two-taken trace from the implementation plan:
//! - Direct A at `0x1000` targeting B at `0x20a0` (window bases differ in bit 5),
//!   direct B targeting `0x3400`.
//! - S1: 1 grant for A+B, 1 FTQ pair slot, distinct offsets, next lookahead `0x3400`.
//! - S2-S4: TAGE-SC full A + sparse B; uncovered conditional B -> retain A, replay B alone.
//! - S5: 1 free BB row confirms A alone and holds B; 2 free rows confirm both with distinct rows.
//! - Consumer: S mode drains 1/cycle; W8 mode pops 2 in 1 cycle.
//! - Forwarded return address via early-mode RAS pending call + same-cycle finalize.

use nova::cl::bac_v2::{BacLaneProposal, BacPairedOffer, BacPairedSchedCL};
use nova::cl::bpred_unit_v2::transport::{
    PairedLaneTransport, PairedTransportCL, PairedTransportGroup, TransportDrainReq,
    PAIRED_LANE_TRANSPORT_EMPTY,
};
use nova::cl::bpred_unit_v2::{BpuEarlyGroupInput, BpuEarlyLaneStage, BpuEarlyPairedCtrlCL};
use nova::cl::btb_v2::{LookaheadPairedBtbCL, PairedBtbLearnReq, PairedBtbLookupReq};
use nova::cl::ftq::{FTQEarlyInsertReq, PopHeadCountReq, FTQ};
use nova::cl::pair_predict::{
    PairDescriptor, PairPredictCL, PairPredictQuery, PairTrainFeedback, PAIR_DESCRIPTOR_EMPTY,
};
use nova::cl::ras::{
    pure::return_addr_from_key, RasPendingEffect, RasPendingFinalizeReq, RasPendingKind, RAS,
};
use nova::cl::tage_v2::{PairedTageScReq, TageScUnitCL, TAGE_NUM_TABLES};
use nova::cl::types::{
    FTQInsertReq, FtConfirmBundle, RASPushReq, SlotPrediction, TermKind, BTB_OWNER_REF_EMPTY,
    SLOT_PRED_EMPTY, TCT_HINT_BUNDLE_EMPTY,
};
use ratchet::Sim;

#[test]
fn phase3a_two_taken_producer_s1_to_s5_s_and_w8_drain_and_ras_forward() {
    let mut sim = Sim::new();
    let bac = sim.add(BacPairedSchedCL::<1>::construct());
    let btb = sim.add(LookaheadPairedBtbCL::<64, 2>::construct());
    let pp = sim.add(PairPredictCL::<1>::construct());
    let tage = sim.add(TageScUnitCL::<4>::construct());
    let tr = sim.add(PairedTransportCL::<1, 5, 10>::construct());
    let bpu = sim.add(BpuEarlyPairedCtrlCL::<1>::construct());
    let ras = sim.add(RAS::<32, 1, 64, true, 4>::construct());
    let ftq = sim.add(FTQ::<16, 1, 2>::construct());
    sim.elaborate().unwrap();

    // Seed lookahead descriptor (prior leader 0x0f00 -> A=0x1000 -> B=0x20a0 -> 0x3400)
    // and train pair confidence to score 3.
    let desc = PairDescriptor {
        valid: true,
        tid: 0,
        owner: BTB_OWNER_REF_EMPTY,
        expected_a_start: 0x1000,
        expected_a_target: 0x20a0,
        a_member_mask: 0x0002,
        a_cond_count: 0,
        a_cond_taken_bits: 0,
        a_has_direct_call: true,
        b_start: 0x20a0,
        b_has_cond: false,
        b_cond_key: 0,
        b_taken_target: 0x3400,
        b_taken_target_valid: true,
        b_nontaken_tail_complete: true,
        b_has_direct_call: false,
        b_has_forbidden_ctrl: false,
        group_inst_count: 2,
        ..PAIR_DESCRIPTOR_EMPTY
    };
    btb.borrow_mut().learn_descriptor(PairedBtbLearnReq {
        valid: true,
        leader_pc: 0x0f00,
        expected_owner: BTB_OWNER_REF_EMPTY,
        desc,
    });
    sim.tick();

    btb.borrow_mut().read_leader_for_next(0x0f00);
    sim.tick();
    assert!(btb.borrow().reg_candidate_valid);

    let btb_r = btb.borrow_mut().check_candidate(PairedBtbLookupReq {
        valid: true,
        tid: 0,
        a_start: 0x1000,
        a_target: 0x20a0,
        a_member_mask: 0x0002,
        is_split: false,
    });
    assert!(btb_r.candidate_hit && btb_r.desc.b_start == 0x20a0 && btb_r.desc.b_taken_target == 0x3400);

    let pq = PairPredictQuery {
        valid: true,
        tid: 0,
        a_start: 0x1000,
        a_target: 0x20a0,
        a_target_valid: true,
        a_member_mask: 0x0002,
        pre_a_ghr: 0x5,
        is_replay: false,
        desc: btb_r.desc,
    };
    let d0 = pp.borrow_mut().query(pq);
    for _ in 0..3 {
        pp.borrow_mut().train(PairTrainFeedback {
            valid: true,
            tid: 0,
            squashed: false,
            a_survived: true,
            owner_live: true,
            had_descriptor: true,
            suppressed_attempt: true,
            pair_conf_idx: d0.pair_conf_idx,
            b_dir_idx: d0.b_dir_idx,
            b_had_cond: false,
            b_actual_taken: true,
            candidate_correct: true,
        });
        sim.tick();
    }
    let pp_r = pp.borrow_mut().query(pq);
    assert!(pp_r.admit_b && pp_r.b_target == 0x3400);

    // S1: Admit A+B into 1 FTQ pair slot + BAC + Transport + early-mode RAS pending call.
    let g = ftq.borrow_mut().early_insert_pair(FTQEarlyInsertReq {
        tid: 0,
        fts: [
            FTQInsertReq {
                tid: 0, start_pc: 0x1000, end_pc: 0x1004, pred_target: 0x20a0,
                pred_target_valid: true, is_branch: true, term_kind: TermKind::Taken,
                term_slot: Some(1), bb_idx: None, window_base: 0x1000, slots_valid: 0x0002,
            },
            FTQInsertReq {
                tid: 0, start_pc: 0x20a0, end_pc: 0x20a4, pred_target: 0x3400,
                pred_target_valid: true, is_branch: true, term_kind: TermKind::Taken,
                term_slot: Some(1), bb_idx: None, window_base: 0x20a0, slots_valid: 0x0002,
            },
        ],
        hints: [TCT_HINT_BUNDLE_EMPTY; 2],
        count: 2,
    });
    assert_eq!(g.granted_count, 2);
    assert_ne!(g.tokens[0].offset, g.tokens[1].offset);

    bac.borrow_mut().set_pc(0, 0x1000);
    sim.tick();
    bac.borrow_mut().offer_s1(BacPairedOffer {
        tid: 0,
        ftq_has_slot: true,
        transport_free_windows: 10,
        lane_a: BacLaneProposal {
            valid: true, start_pc: 0x1000, end_pc: 0x1004,
            pred_taken: true, pred_target: 0x20a0, pred_target_valid: true,
        },
        lane_b: BacLaneProposal {
            valid: true, start_pc: 0x20a0, end_pc: 0x20a4,
            pred_taken: true, pred_target: 0x3400, pred_target_valid: true,
        },
        tokens: g.tokens,
    });
    assert!(tr.borrow_mut().admit_group(PairedTransportGroup {
        valid: true,
        tid: 0,
        age: 0,
        count: 2,
        lanes: [
            PairedLaneTransport {
                valid: true, drained: false, token: g.tokens[0],
                start_pc: 0x1000, window_base: 0x1000, pre_ft_ghr: 0x5,
                ..PAIRED_LANE_TRANSPORT_EMPTY
            },
            PairedLaneTransport {
                valid: true, drained: false, token: g.tokens[1],
                start_pc: 0x20a0, window_base: 0x20a0, pre_ft_ghr: 0xB,
                ..PAIRED_LANE_TRANSPORT_EMPTY
            },
        ],
    }));
    ras.borrow_mut().enqueue_pending_effect(RasPendingEffect {
        valid: true,
        tid: 0,
        token: g.tokens[0],
        kind: RasPendingKind::DirectCall,
        return_addr: return_addr_from_key(0x1002),
    });
    sim.tick();
    assert_eq!(bac.borrow().last_granted[0], 2);
    assert_eq!(bac.borrow().lookahead_pc[0], 0x3400);
    let fwd = ras.borrow_mut().forward_return(0);
    assert!(fwd.valid && fwd.forwarded && fwd.target == 0x1004);

    // S2-S4: TAGE-SC full A + sparse B; uncovered conditional B -> retain A, replay B alone.
    let mut a_provs = [SlotPrediction { value: 0, ..SLOT_PRED_EMPTY }; 16];
    a_provs[1] = SlotPrediction { value: 3, ..SLOT_PRED_EMPTY };
    tage.borrow_mut().submit_s2(
        PairedTageScReq {
            valid: true,
            token_a: g.tokens[0],
            a_window_base: 0x1000,
            a_slot_valid_mask: 0x0002,
            a_ghr: 0x5,
            a_h_i: [0; TAGE_NUM_TABLES],
            b_present: true,
            token_b: g.tokens[1],
            b_window_base: 0x20a0,
            b_cond_valid: false,
            b_cond_slot: 0,
            b_ghr: 0xB,
            b_h_i: [0; TAGE_NUM_TABLES],
        },
        a_provs,
        SLOT_PRED_EMPTY,
    );
    sim.tick();
    let s3 = tage.borrow().s3_output();
    assert!(s3.valid && s3.token_a == g.tokens[0]);

    let lane_a = BpuEarlyLaneStage {
        valid: true, killed: false, token: g.tokens[0], start_pc: 0x1000, end_pc: 0x1004,
        target: 0x20a0, target_valid: true, is_call: true, ends_bb: true,
        evidence_complete: true, pred_mismatch: false,
    };
    let lane_b_uncov = BpuEarlyLaneStage {
        valid: true, killed: false, token: g.tokens[1], start_pc: 0x20a0, end_pc: 0x20a4,
        target: 0x3400, target_valid: true, is_call: false, ends_bb: true,
        evidence_complete: false, pred_mismatch: false,
    };
    bpu.borrow_mut().step_group(BpuEarlyGroupInput {
        valid: true, tid: 0, stage: 3, lane_a, lane_b: lane_b_uncov,
        free_bb_rows: 4, open_row_idx: None,
    });
    sim.tick();
    assert!(bpu.borrow().last_out[0].retry_b_alone && !bpu.borrow().last_out[0].override_a);

    // S5: 1 free BB row confirms A alone and holds B; 2 free rows confirm both with distinct rows.
    let lane_b_ok = BpuEarlyLaneStage { evidence_complete: true, ..lane_b_uncov };
    bpu.borrow_mut().step_group(BpuEarlyGroupInput {
        valid: true, tid: 0, stage: 5, lane_a, lane_b: lane_b_ok,
        free_bb_rows: 1, open_row_idx: None,
    });
    sim.tick();
    assert_eq!(bpu.borrow().last_out[0].confirmed_count, 1);
    assert!(bpu.borrow().last_out[0].held_b);
    tr.borrow_mut().drain_head_lanes(TransportDrainReq { tid: 0, count: 1 });
    sim.tick();
    assert_eq!(tr.borrow().window_count[0], 1);

    bpu.borrow_mut().step_group(BpuEarlyGroupInput {
        valid: true, tid: 0, stage: 5, lane_a, lane_b: lane_b_ok,
        free_bb_rows: 2, open_row_idx: None,
    });
    tr.borrow_mut().drain_head_lanes(TransportDrainReq { tid: 0, count: 1 });
    sim.tick();
    assert_eq!(bpu.borrow().last_out[0].confirmed_count, 2);
    assert_eq!(bpu.borrow().last_out[0].rows_allocated, 2);
    assert_eq!(tr.borrow().group_count[0], 0);

    // Confirm both tokens in FTQ + same-cycle RAS finalize + W8 dual pop in 1 cycle!
    ftq.borrow_mut().confirm_ft(FtConfirmBundle {
        valid: true, token: g.tokens[0], bb_idx: 1, end_pc: 0x1004,
        pred_target: 0x20a0, pred_target_valid: true, is_branch: true,
        term_kind: TermKind::Taken, term_slot: Some(1), slots_valid: 0x0002,
    });
    ras.borrow_mut().push_req(RASPushReq { valid: true, tid: 0, return_addr: 0x1004 });
    ras.borrow_mut().finalize_pending_effect(RasPendingFinalizeReq { tid: 0, token: g.tokens[0] });
    sim.tick();
    assert_eq!(ras.borrow().pend_count[0], 0);
    assert_eq!(ras.borrow().used[0], 1);

    ftq.borrow_mut().confirm_ft(FtConfirmBundle {
        valid: true, token: g.tokens[1], bb_idx: 2, end_pc: 0x20a4,
        pred_target: 0x3400, pred_target_valid: true, is_branch: true,
        term_kind: TermKind::Taken, term_slot: Some(1), slots_valid: 0x0002,
    });
    sim.tick();

    ftq.borrow_mut().pop_head_count(PopHeadCountReq {
        tid: 0, count: 2, ft_end_pcs: [0x1004, 0x20a4],
    });
    sim.tick();
    assert_eq!(ftq.borrow().count[0], 0);
}
