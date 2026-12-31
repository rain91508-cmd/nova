//! Phase 1C standalone acceptance tests for `PairPredictCL` (BPredUnitv2 §6.6b).

use nova::cl::pair_predict::{
    PairDescriptor, PairPredictCL, PairPredictQuery, PairTrainFeedback, PAIR_DESCRIPTOR_EMPTY,
};
use nova::cl::types::BtbOwnerRef;
use ratchet::Sim;

fn make_desc() -> PairDescriptor {
    PairDescriptor {
        valid: true,
        tid: 0,
        owner: BtbOwnerRef { valid: true, set: 2, way: 1, gen: 5 },
        expected_a_start: 0x1000,
        expected_a_target: 0x20a0, // bit 5 differs: 0x1000 (bit5=0) vs 0x20a0 (bit5=1)
        a_member_mask: 0b0000_0000_0000_0010,
        a_cond_count: 1,
        a_cond_taken_bits: 1,
        a_has_direct_call: false,
        b_start: 0x20a0,
        b_has_cond: true,
        b_cond_key: 0x20a2,
        b_taken_target: 0x3400,
        b_taken_target_valid: true,
        b_nontaken_tail_complete: true,
        b_has_direct_call: false,
        b_has_forbidden_ctrl: false,
        group_inst_count: 4,
        ..PAIR_DESCRIPTOR_EMPTY
    }
}

fn make_query(desc: PairDescriptor) -> PairPredictQuery {
    PairPredictQuery {
        valid: true,
        tid: 0,
        a_start: 0x1000,
        a_target: 0x20a0,
        a_target_valid: true,
        a_member_mask: 0b0000_0000_0000_0010,
        pre_a_ghr: 0x15,
        is_replay: false,
        desc,
    }
}

#[test]
fn requires_pair_score_3_and_strong_b_counter_0_or_3() {
    let mut sim = Sim::new();
    let pp = sim.add(PairPredictCL::<1>::construct());
    sim.elaborate().unwrap();

    let q = make_query(make_desc());

    // Cold: pair_conf=0, b_dir=1 => rejected, but indices and owner are retained.
    let d0 = pp.borrow_mut().query(q);
    assert!(!d0.admit_b);
    assert_eq!(d0.pair_conf_score, 0);
    assert_eq!(d0.b_dir_score, 1);
    assert_eq!(d0.owner, q.desc.owner);

    // Train suppressed attempts 3 times with B taken => pair_conf reaches 3, b_dir reaches 3.
    for step in 0..3 {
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
            b_had_cond: true,
            b_actual_taken: true,
            candidate_correct: true,
        });
        sim.tick();
        let d = pp.borrow_mut().query(q);
        if step < 2 {
            assert!(!d.admit_b, "should not admit before score 3 (step {step})");
        } else {
            assert!(d.admit_b, "must admit at pair_conf=3 and b_dir=3");
            assert!(d.b_pred_taken);
            assert_eq!(d.b_target, 0x3400);
        }
    }

    // One not-taken outcome moves b_dir 3 -> 2 (weak) => must reject even though pair_conf==3.
    pp.borrow_mut().train(PairTrainFeedback {
        valid: true,
        tid: 0,
        squashed: false,
        a_survived: true,
        owner_live: true,
        had_descriptor: true,
        suppressed_attempt: false,
        pair_conf_idx: d0.pair_conf_idx,
        b_dir_idx: d0.b_dir_idx,
        b_had_cond: true,
        b_actual_taken: false,
        candidate_correct: true,
    });
    sim.tick();
    let d_weak = pp.borrow_mut().query(q);
    assert_eq!(d_weak.pair_conf_score, 3);
    assert_eq!(d_weak.b_dir_score, 2);
    assert!(!d_weak.admit_b, "weak B counter 2 must reject");

    // Two more not-taken outcomes move b_dir 2 -> 0 (strong not-taken) => admit non-taken B!
    for _ in 0..2 {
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
            b_had_cond: true,
            b_actual_taken: false,
            candidate_correct: true,
        });
        sim.tick();
    }
    let d_nt = pp.borrow_mut().query(q);
    assert_eq!(d_nt.b_dir_score, 0);
    assert!(d_nt.admit_b, "strong not-taken B (0) with complete tail must admit");
    assert!(!d_nt.b_pred_taken);
    assert_eq!(d_nt.b_target, 0);

    // Incomplete non-taken tail must reject when b_dir==0.
    let mut bad_tail = make_desc();
    bad_tail.b_nontaken_tail_complete = false;
    assert!(!pp.borrow_mut().query(make_query(bad_tail)).admit_b);
}

#[test]
fn rejects_structural_violations_and_stale_or_squashed_feedback() {
    let mut sim = Sim::new();
    let pp = sim.add(PairPredictCL::<1>::construct());
    sim.elaborate().unwrap();

    let mut uncond_desc = make_desc();
    uncond_desc.b_has_cond = false;
    let q = make_query(uncond_desc);
    let d0 = pp.borrow_mut().query(q);

    // Stale owner, squashed, and !a_survived feedback must all be ignored.
    for (squashed, a_survived, owner_live) in [
        (true, true, true),
        (false, false, true),
        (false, true, false),
    ] {
        pp.borrow_mut().train(PairTrainFeedback {
            valid: true,
            tid: 0,
            squashed,
            a_survived,
            owner_live,
            had_descriptor: true,
            suppressed_attempt: false,
            pair_conf_idx: d0.pair_conf_idx,
            b_dir_idx: d0.b_dir_idx,
            b_had_cond: false,
            b_actual_taken: true,
            candidate_correct: true,
        });
        sim.tick();
    }
    assert_eq!(pp.borrow_mut().query(q).pair_conf_score, 0);

    // Descriptor-less initial training (had_descriptor=false) still trains when A survives.
    for _ in 0..3 {
        pp.borrow_mut().train(PairTrainFeedback {
            valid: true,
            tid: 0,
            squashed: false,
            a_survived: true,
            owner_live: false,
            had_descriptor: false,
            suppressed_attempt: true,
            pair_conf_idx: d0.pair_conf_idx,
            b_dir_idx: d0.b_dir_idx,
            b_had_cond: false,
            b_actual_taken: true,
            candidate_correct: true,
        });
        sim.tick();
    }
    assert!(pp.borrow_mut().query(q).admit_b);

    // Two direct calls => reject.
    let mut two_calls = uncond_desc;
    two_calls.a_has_direct_call = true;
    two_calls.b_has_direct_call = true;
    assert!(!pp.borrow_mut().query(make_query(two_calls)).admit_b);

    // Single direct call in either A or B => allowed.
    let mut one_call = uncond_desc;
    one_call.b_has_direct_call = true;
    assert!(pp.borrow_mut().query(make_query(one_call)).admit_b);

    // Same-bank B (bit 5 matches A's 0x1000) => reject.
    let mut same_bank = uncond_desc;
    same_bank.expected_a_target = 0x2080;
    same_bank.b_start = 0x2080;
    let mut q_sb = make_query(same_bank);
    q_sb.a_target = 0x2080;
    assert!(!pp.borrow_mut().query(q_sb).admit_b);

    // Exceeds MaxWidth (9 insts) => reject.
    let mut too_big = uncond_desc;
    too_big.group_inst_count = 9;
    assert!(!pp.borrow_mut().query(make_query(too_big)).admit_b);

    // Replay => reject.
    let mut q_rep = q;
    q_rep.is_replay = true;
    assert!(!pp.borrow_mut().query(q_rep).admit_b);

    // Reset clears pair_conf back to 0.
    pp.borrow_mut().reset_thread(0);
    sim.tick();
    assert!(!pp.borrow_mut().query(q).admit_b);
    assert_eq!(pp.borrow_mut().query(q).pair_conf_score, 0);
}
