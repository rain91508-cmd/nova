//! Phase 1K standalone acceptance tests for `TraceConfidenceCL` (BACv2 §6.2b).

use nova::cl::trace_confidence::{
    pure::tct_index, TctReadReq, TctRetryIncReq, TraceConfidenceCL,
};
use nova::cl::types::TctFeedbackBundle;
use ratchet::Sim;

#[test]
fn tct_index_bank_conflict_and_missing_hint() {
    let mut sim = Sim::new();
    let tct = sim.add(TraceConfidenceCL::<512, 1, 2, 16, 4>::construct(true));
    sim.elaborate().unwrap();

    // Bit 5 selects index bit 4 (bank).
    let pc_bank0 = 0x1000u64; // bit5 = 0
    let pc_bank0_b = 0x2000u64; // bit5 = 0 -> bank conflict with A
    let pc_bank1_b = 0x2020u64; // bit5 = 1 -> separate bank

    assert_eq!((tct_index::<512>(pc_bank0) >> 4) & 1, 0);
    assert_eq!((tct_index::<512>(pc_bank0_b) >> 4) & 1, 0);
    assert_eq!((tct_index::<512>(pc_bank1_b) >> 4) & 1, 1);

    // Same bank => A wins, B gets no hint & b_bank_conflict=true.
    let r_conflict = tct.borrow_mut().read_hints(TctReadReq {
        tid: 0,
        a_valid: true,
        a_start_pc: pc_bank0,
        b_valid: true,
        b_start_pc: pc_bank0_b,
    });
    assert!(r_conflict.a_hint_valid);
    assert!(r_conflict.a_prefer_trace); // reset 2 -> prefer trace
    assert!(!r_conflict.b_hint_valid);
    assert!(r_conflict.b_bank_conflict);

    // Missing hint permits switch under rule 2.
    let dec_missing = tct.borrow_mut().decide_entry(0, false, 0, false, 0);
    assert!(dec_missing.permit_trace);
    assert!(!dec_missing.advance_retry);

    // Opposite banks => both A and B receive hints.
    let r_ok = tct.borrow_mut().read_hints(TctReadReq {
        tid: 0,
        a_valid: true,
        a_start_pc: pc_bank0,
        b_valid: true,
        b_start_pc: pc_bank1_b,
    });
    assert!(r_ok.a_hint_valid && r_ok.b_hint_valid && !r_ok.b_bank_conflict);
}

#[test]
fn tct_saturation_scalar_override_16th_trial_and_alias() {
    let mut sim = Sim::new();
    let tct = sim.add(TraceConfidenceCL::<512, 1, 1, 16, 4>::construct(true));
    sim.elaborate().unwrap();

    let pc = 0x1040u64;
    let idx = tct_index::<512>(pc) as u16;
    // Different PC with identical index (untagged alias shares counter/retry).
    let alias_pc = pc ^ (1u64 << 19);
    assert_eq!(tct_index::<512>(alias_pc) as u16, idx);

    // Two penalties drop confidence 2 -> 1 -> 0 (and third saturates at 0).
    for _ in 0..3 {
        tct.borrow_mut().push_feedback(TctFeedbackBundle {
            valid: true,
            tid: 0,
            index: idx,
            reward: false,
            clear_retry: false,
        });
        sim.tick(); // enqueues
        sim.tick(); // applies 1
    }
    assert_eq!(tct.borrow().confidence[0][idx as usize], 0);

    // Alias sees low confidence (prefer_trace = false).
    let h = tct.borrow_mut().read_hints(TctReadReq {
        tid: 0,
        a_valid: true,
        a_start_pc: alias_pc,
        b_valid: false,
        b_start_pc: 0,
    });
    assert!(h.a_hint_valid && !h.a_prefer_trace);

    // Rule 3: 8 validated scalar instructions in bank 0 override low confidence.
    let ov = tct.borrow_mut().decide_entry(0, true, idx, false, 8);
    assert!(ov.permit_trace && ov.is_scalar_override && !ov.advance_retry);

    // Rules 4 & 5: 15 refusals, then 16th opportunity permits one trial and clears retry.
    for opp in 1..=16 {
        let dec = tct.borrow_mut().decide_entry(0, true, idx, false, 4);
        assert!(dec.advance_retry);
        if opp < 16 {
            assert!(!dec.permit_trace && !dec.is_trial, "opp {opp} must refuse");
        } else {
            assert!(dec.permit_trace && dec.is_trial, "16th opp must permit trial");
        }
        tct.borrow_mut().record_retry_opportunity(TctRetryIncReq {
            valid: true,
            tid: 0,
            index: idx,
        });
        sim.tick();
    }
    assert_eq!(tct.borrow().retry[0][idx as usize], 0);
}

#[test]
fn tct_fifo_overflow_ordering_and_context_reset() {
    let mut sim = Sim::new();
    let tct = sim.add(TraceConfidenceCL::<512, 1, 1, 16, 4>::construct(true));
    sim.elaborate().unwrap();

    let idx = 7u16;
    // Set retry to 5 first.
    for _ in 0..5 {
        tct.borrow_mut().record_retry_opportunity(TctRetryIncReq {
            valid: true,
            tid: 0,
            index: idx,
        });
        sim.tick();
    }
    assert_eq!(tct.borrow().retry[0][idx as usize], 5);

    // Enqueue a reward with clear_retry=true, then on the next cycle apply it alongside
    // a younger retry increment: older clear_retry (5->0) must run before younger inc (0->1).
    tct.borrow_mut().push_feedback(TctFeedbackBundle {
        valid: true,
        tid: 0,
        index: idx,
        reward: true,
        clear_retry: true,
    });
    sim.tick(); // enqueued into FIFO
    tct.borrow_mut().record_retry_opportunity(TctRetryIncReq {
        valid: true,
        tid: 0,
        index: idx,
    });
    sim.tick(); // FIFO pops & clears retry -> 0, then younger inc -> 1
    assert_eq!(tct.borrow().confidence[0][idx as usize], 3); // saturated 2->3
    assert_eq!(tct.borrow().retry[0][idx as usize], 1);

    // Fill FIFO (depth 4) + overflow 1 newest entry => perf_feedback_dropped increments.
    for _ in 0..4 {
        tct.borrow_mut().push_feedback(TctFeedbackBundle {
            valid: true,
            tid: 0,
            index: idx,
            reward: false,
            clear_retry: false,
        });
    }
    sim.tick(); // 4 enqueued (FIFO full)
    // Push 2 more while 1 drains -> net +1 overflow => 1 dropped.
    for _ in 0..2 {
        tct.borrow_mut().push_feedback(TctFeedbackBundle {
            valid: true,
            tid: 0,
            index: idx,
            reward: false,
            clear_retry: false,
        });
    }
    sim.tick();
    assert_eq!(tct.borrow().perf_feedback_dropped.get(), 1);

    // Context reset restores cold state (confidence=2, retry=0) and drops queued feedback.
    tct.borrow_mut().context_reset(0);
    sim.tick();
    assert_eq!(tct.borrow().confidence[0][idx as usize], 2);
    assert_eq!(tct.borrow().retry[0][idx as usize], 0);
    // Ticking again applies nothing (FIFO was cleared).
    sim.tick();
    assert_eq!(tct.borrow().confidence[0][idx as usize], 2);
}
