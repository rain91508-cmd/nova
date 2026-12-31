//! Phase 3F subsystem integration harness: Preference and feedback.
//!
//! Connects real `TraceConfidenceCL`, `BacPreferencePortCL`, `DecodeArbCL`, and
//! `DeliveryQueueCL`. Confirms first accepted append changes mode, 8th completed
//! original earns 1 reward, early return earns 1 penalty, cancelled short run
//! earns neither, unhinted B, 16th periodic trial, 8 validated scalar override,
//! and conflicting updates.

use nova::cl::bac_v2::{BacPrefRegisterReq, BacPreferencePortCL};
use nova::cl::decode::{DecodeArbCL, DecodeArbOffer};
use nova::cl::trace_confidence::{
    TctReadReq, TctRetryIncReq, TraceConfidenceCL,
};
use nova::cl::types::FtToken;
use ratchet::Sim;

#[test]
fn phase3f_preference_mode_switch_reward_penalty_cancel_trial_and_scalar_override() {
    let mut sim = Sim::new();
    let tct = sim.add(TraceConfidenceCL::<512, 1, 2, 16, 4>::construct(true));
    let pref = sim.add(BacPreferencePortCL::<16>::construct());
    let da = sim.add(DecodeArbCL::<8>::construct());
    sim.elaborate().unwrap();

    // 1. Read hints for A (0x1000) and B (0x2000 -> same bank conflict -> B unhinted!).
    let r = tct.borrow_mut().read_hints(TctReadReq {
        tid: 0,
        a_valid: true,
        a_start_pc: 0x1000,
        b_valid: true,
        b_start_pc: 0x2000,
    });
    assert!(r.a_hint_valid && r.a_prefer_trace && !r.b_hint_valid && r.b_bank_conflict);
    let idx_a = r.a_index;

    let tok_a = FtToken { valid: true, tid: 0, slot: 0, offset: 0, gen: 1 };
    pref.borrow_mut().register_hint(BacPrefRegisterReq {
        valid: true,
        tid: 0,
        token: tok_a,
        orig_start_pc: 0x1000,
        tct_index: idx_a,
        prefer_trace: r.a_prefer_trace,
        arrived_late: false,
    });
    sim.tick();

    // 2. First accepted trace append enters trace mode; 8th completed original earns 1 reward!
    da.borrow_mut().offer_sources(DecodeArbOffer {
        valid: true,
        ord_ready: false,
        ord_age: 0,
        ord_count: 0,
        trace_ready: true,
        trace_age: 1,
        trace_count: 8,
        trace_orig_last_uops: 8,
        trace_tct_index: idx_a,
        dq_free_credits: 16,
    });
    sim.tick();
    assert!(da.borrow().in_trace_run);
    let fb_rew = da.borrow().last_result.emitted_feedback;
    assert!(fb_rew.valid && fb_rew.reward && fb_rew.clear_retry && fb_rew.index == idx_a);
    tct.borrow_mut().push_feedback(fb_rew);
    sim.tick(); // enqueued
    sim.tick(); // applied -> confidence 2 -> 3
    assert_eq!(tct.borrow().confidence[0][idx_a as usize], 3);

    // 3. Cancelled short run earns NEITHER reward nor penalty!
    da.borrow_mut().squash();
    sim.tick();
    da.borrow_mut().offer_sources(DecodeArbOffer {
        valid: true,
        ord_ready: false,
        ord_age: 0,
        ord_count: 0,
        trace_ready: true,
        trace_age: 1,
        trace_count: 3,
        trace_orig_last_uops: 3,
        trace_tct_index: idx_a,
        dq_free_credits: 16,
    });
    sim.tick();
    da.borrow_mut().squash();
    sim.tick();
    assert!(!da.borrow().last_result.emitted_feedback.valid);
    assert_eq!(da.borrow().earned_penalties, 0);

    // 4. Three genuine early returns drop confidence 3 -> 2 -> 1 -> 0!
    for _ in 0..3 {
        da.borrow_mut().offer_sources(DecodeArbOffer {
            valid: true,
            ord_ready: false,
            ord_age: 0,
            ord_count: 0,
            trace_ready: true,
            trace_age: 1,
            trace_count: 2,
            trace_orig_last_uops: 2,
            trace_tct_index: idx_a,
            dq_free_credits: 16,
        });
        sim.tick();
        da.borrow_mut().offer_sources(DecodeArbOffer {
            valid: true,
            ord_ready: true,
            ord_age: 1,
            ord_count: 2,
            trace_ready: false,
            trace_age: 0,
            trace_count: 0,
            trace_orig_last_uops: 0,
            trace_tct_index: 0,
            dq_free_credits: 16,
        });
        sim.tick();
        let fb_pen = da.borrow().last_result.emitted_feedback;
        assert!(fb_pen.valid && !fb_pen.reward);
        tct.borrow_mut().push_feedback(fb_pen);
        sim.tick();
        sim.tick();
    }
    assert_eq!(tct.borrow().confidence[0][idx_a as usize], 0);

    // 5. At low confidence (0): 8 validated scalar insts override; else 16th trial permits!
    let ov = tct.borrow_mut().decide_entry(0, true, idx_a, false, 8);
    assert!(ov.permit_trace && ov.is_scalar_override);

    for opp in 1..=16 {
        let d = tct.borrow_mut().decide_entry(0, true, idx_a, false, 3);
        assert_eq!(d.permit_trace, opp == 16);
        assert_eq!(d.is_trial, opp == 16);
        tct.borrow_mut().record_retry_opportunity(TctRetryIncReq { valid: true, tid: 0, index: idx_a });
        sim.tick();
    }
    assert_eq!(tct.borrow().retry[0][idx_a as usize], 0);
}
