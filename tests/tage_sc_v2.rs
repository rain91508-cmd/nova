//! Phase 1D standalone acceptance tests for 5-stage `TageScUnitCL` (TAGEv2 §§4.4, 4.6).

use nova::cl::tage_v2::{
    pure::{eval_sc_slot, sc_index},
    PairedTageScReq, ScTrainReq, TageScUnitCL, TAGE_NUM_TABLES,
};
use nova::cl::types::{FtToken, SlotPrediction, SLOT_PRED_EMPTY};
use ratchet::Sim;

fn mk_prov(val: u8) -> SlotPrediction {
    SlotPrediction { value: val, ..SLOT_PRED_EMPTY }
}

fn tok(slot: u8, off: u8, gen: u8) -> FtToken {
    FtToken { valid: true, tid: 0, slot, offset: off, gen }
}

#[test]
fn sc_formula_weak_only_flip_threshold_12_and_training_bypass() {
    // Provider=2 (weak taken): prov_term = 4*(2*2 - 3) = +4.
    // c0=c1=c2=-6 => score = -18 + 4 = -14 (|score| >= 12, opposite) => flips to not-taken!
    let r_flip = eval_sc_slot(2, -6, -6, -6, [0, 1, 2]);
    assert!(r_flip.raw_taken && !r_flip.final_taken && r_flip.flipped && !r_flip.low_margin);
    assert_eq!(r_flip.score, -14);

    // Provider=3 (strong taken): prov_term = +12. Even with c0=c1=c2=-32, strong provider NEVER flips!
    let r_strong = eval_sc_slot(3, -32, -32, -32, [0, 1, 2]);
    assert!(r_strong.raw_taken && r_strong.final_taken && !r_strong.flipped);

    // Low margin: |score| < 12 retains raw direction and sets low_margin=true.
    let r_low = eval_sc_slot(1, 5, 5, 5, [0, 1, 2]); // prov_term = -4, score = +11 (< 12)
    assert!(!r_low.raw_taken && !r_low.final_taken && !r_low.flipped && r_low.low_margin);

    // Train SC via TageScUnitCL until weak-taken (2) flips to not-taken!
    let mut sim = Sim::new();
    let sc = sim.add(TageScUnitCL::<4>::construct());
    sim.elaborate().unwrap();

    let key = 0x1004u64; // slot 2 of 0x1000
    let ghr = 0x5Au64;
    // Train 6 times toward not-taken (even when final pred was right, low_margin trains SC).
    for _ in 0..6 {
        assert!(sc.borrow_mut().train_sc(ScTrainReq {
            valid: true,
            key,
            ghr,
            actual_taken: false,
            final_pred_taken: true,
            sc_participated: true,
            low_margin: true,
        }));
        sim.tick();
    }
    // Check bypass/table value reached -6 in all 3 tables.
    for t in 0..3 {
        let idx = sc_index(key, ghr, t);
        assert_eq!(sc.borrow().read_sc_counter(t, idx), -6);
    }

    // Submit paired request with all 16 A slots + sparse B conditional at disjoint bank 0x2020.
    let mut a_provs = [mk_prov(0); 16];
    a_provs[2] = mk_prov(2); // weak taken at 0x1004 -> SC flips it to NOT taken!
    let req = PairedTageScReq {
        valid: true,
        token_a: tok(0, 0, 1),
        a_window_base: 0x1000,
        a_slot_valid_mask: 0xFFFF, // all 16 absolute A slots
        a_ghr: ghr,
        a_h_i: [0; TAGE_NUM_TABLES],
        b_present: true,
        token_b: tok(0, 1, 1),
        b_window_base: 0x2020, // bit 5 = 1 (disjoint from 0x1000 bit 5 = 0)
        b_cond_valid: true,
        b_cond_slot: 3,
        b_ghr: (ghr << 1) | 1,
        b_h_i: [0; TAGE_NUM_TABLES],
    };
    sc.borrow_mut().submit_s2(req, a_provs, mk_prov(3));
    sim.tick(); // S3 raw ready
    let s3 = sc.borrow().s3_output();
    assert!(s3.valid);
    assert_eq!(s3.a_evidence_mask, 0xFFFF);
    assert_ne!(s3.a_raw_taken_mask & (1 << 2), 0, "raw TAGE says taken");
    assert_eq!(s3.a_final_taken_mask & (1 << 2), 0, "SC flips slot 2 to not-taken");
    assert_ne!(s3.a_sc_flipped_mask & (1 << 2), 0);
    assert!(s3.b_evidence_valid && !s3.b_bank_conflict && s3.b_final_taken);

    // Cancel lane B at S3 -> advance to S4: S4 SC reversal MUST NOT revive cancelled lane B!
    sc.borrow_mut().cancel_s3_lane_b();
    sim.tick();
    let s4 = sc.borrow().s4_output();
    assert!(s4.valid);
    assert!(!s4.b_present && !s4.b_evidence_valid && !s4.token_b.valid);
}

#[test]
fn bank_conflict_and_missing_b_evidence_are_flagged() {
    let mut sim = Sim::new();
    let sc = sim.add(TageScUnitCL::<4>::construct());
    sim.elaborate().unwrap();

    // Same bit-5 bank (0x1000 vs 0x2000) -> b_bank_conflict=true, b_evidence_valid=false.
    let req_conflict = PairedTageScReq {
        valid: true,
        token_a: tok(1, 0, 1),
        a_window_base: 0x1000,
        a_slot_valid_mask: 0x000F,
        a_ghr: 0,
        a_h_i: [0; TAGE_NUM_TABLES],
        b_present: true,
        token_b: tok(1, 1, 1),
        b_window_base: 0x2000,
        b_cond_valid: true,
        b_cond_slot: 1,
        b_ghr: 1,
        b_h_i: [0; TAGE_NUM_TABLES],
    };
    sc.borrow_mut().submit_s2(req_conflict, [mk_prov(1); 16], mk_prov(2));
    sim.tick();
    let s3 = sc.borrow().s3_output();
    assert!(s3.b_bank_conflict && !s3.b_evidence_valid);

    // Unconditional B (b_cond_valid=false) -> no conflict, b_evidence_valid=false (no cond read needed).
    let mut req_no_cond = req_conflict;
    req_no_cond.b_window_base = 0x2020;
    req_no_cond.b_cond_valid = false;
    sc.borrow_mut().submit_s2(req_no_cond, [mk_prov(1); 16], SLOT_PRED_EMPTY);
    sim.tick();
    let s3_nc = sc.borrow().s3_output();
    assert!(!s3_nc.b_bank_conflict && !s3_nc.b_evidence_valid);
}
