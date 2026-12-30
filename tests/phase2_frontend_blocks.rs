//! Phase 2A/2B/2C/2F standalone acceptance tests:
//! - 2A: `BpuEarlyPairedCtrlCL` (BPredUnitv2 §§4.6a, 6.6a–b)
//! - 2B: `BacPreferencePortCL` (BACv2 §6.2b)
//! - 2C: `FetchTraceArbCL` (Fetch §§4.2a, 4.4a, 4.6)
//! - 2F: `DecodeArbCL` (Decode §§2–4)

use nova::cl::bac_v2::{BacPrefRegisterReq, BacPreferencePortCL};
use nova::cl::bpred_unit_v2::{BpuEarlyGroupInput, BpuEarlyLaneStage, BpuEarlyPairedCtrlCL};
use nova::cl::decode::{DecodeArbCL, DecodeArbOffer};
use nova::cl::fetch::{FetchOwnerKind, FetchTraceArbCL};
use nova::cl::types::FtToken;
use ratchet::Sim;

fn tok(slot: u8, off: u8, gen: u8) -> FtToken {
    FtToken { valid: true, tid: 0, slot, offset: off, gen }
}

#[test]
fn phase2a_bpu_early_paired_s3_s4_s5_call_retry_sc_no_revive_and_row_alloc() {
    let mut sim = Sim::new();
    let bpu = sim.add(BpuEarlyPairedCtrlCL::<1>::construct());
    sim.elaborate().unwrap();

    let ta = tok(0, 0, 1);
    let tb = tok(0, 1, 1);
    let lane_a = BpuEarlyLaneStage {
        valid: true,
        killed: false,
        token: ta,
        start_pc: 0x1000,
        end_pc: 0x1004,
        target: 0x20a0,
        target_valid: true,
        is_call: true,
        ends_bb: true,
        evidence_complete: true,
        pred_mismatch: false,
    };
    let mut lane_b = BpuEarlyLaneStage {
        valid: true,
        killed: false,
        token: tb,
        start_pc: 0x20a0,
        end_pc: 0x20a4,
        target: 0x3400,
        target_valid: true,
        is_call: true, // 2nd call -> S3 must retry B alone!
        ends_bb: true,
        evidence_complete: true,
        pred_mismatch: false,
    };

    // S3: correction adds a 2nd call -> retry B alone, retain A.
    bpu.borrow_mut().step_group(BpuEarlyGroupInput {
        valid: true,
        tid: 0,
        stage: 3,
        lane_a,
        lane_b,
        free_bb_rows: 4,
        open_row_idx: None,
    });
    sim.tick();
    assert!(bpu.borrow().last_out[0].retry_b_alone && !bpu.borrow().last_out[0].override_a);

    // S4: SC reversal tries to present B again -> MUST NOT revive killed B token!
    lane_b.is_call = false;
    bpu.borrow_mut().step_group(BpuEarlyGroupInput {
        valid: true,
        tid: 0,
        stage: 4,
        lane_a,
        lane_b,
        free_bb_rows: 4,
        open_row_idx: None,
    });
    sim.tick();
    assert!(!bpu.borrow().last_out[0].retry_b_alone);

    // S5 with 1 free row and 2 new BBs -> confirms A alone, holds B!
    bpu.borrow_mut().step_group(BpuEarlyGroupInput {
        valid: true,
        tid: 0,
        stage: 5,
        lane_a,
        lane_b,
        free_bb_rows: 1,
        open_row_idx: None,
    });
    sim.tick();
    let o5 = bpu.borrow().last_out[0];
    assert_eq!(o5.confirmed_count, 1);
    assert_eq!(o5.confirmed_tokens[0], ta);
    assert!(o5.held_b && bpu.borrow().b_held_for_s5[0]);

    // S5 with 2 free rows and 2 new BBs -> confirms both A and B with 2 distinct rows!
    bpu.borrow_mut().step_group(BpuEarlyGroupInput {
        valid: true,
        tid: 0,
        stage: 5,
        lane_a,
        lane_b,
        free_bb_rows: 2,
        open_row_idx: None,
    });
    sim.tick();
    let o5p = bpu.borrow().last_out[0];
    assert_eq!(o5p.confirmed_count, 2);
    assert_eq!(o5p.rows_allocated, 2);
    assert_ne!(o5p.confirmed_rows[0], o5p.confirmed_rows[1]);
}

#[test]
fn phase2b_bac_preference_port_late_override_and_original_index_preserved() {
    let mut sim = Sim::new();
    let pref = sim.add(BacPreferencePortCL::<16>::construct());
    sim.elaborate().unwrap();

    let t0 = tok(0, 0, 1);
    let t1 = tok(1, 0, 1);
    // Late hint for t1 is discarded without stalling.
    pref.borrow_mut().register_hint(BacPrefRegisterReq {
        valid: true,
        tid: 0,
        token: t1,
        orig_start_pc: 0x2000,
        tct_index: 55,
        prefer_trace: true,
        arrived_late: true,
    });
    // On-time hint for t0 registered with index 33.
    pref.borrow_mut().register_hint(BacPrefRegisterReq {
        valid: true,
        tid: 0,
        token: t0,
        orig_start_pc: 0x1000,
        tct_index: 33,
        prefer_trace: true,
        arrived_late: false,
    });
    sim.tick();
    assert_eq!(pref.borrow().perf_late_hints_discarded.get(), 1);
    assert!(pref.borrow().lookup_hint(t0).valid);
    assert!(!pref.borrow().lookup_hint(t1).valid);

    // Override clears hint on t0, but delivery observation still keys on original index 33!
    pref.borrow_mut().notify_override(t0);
    sim.tick();
    assert!(!pref.borrow().lookup_hint(t0).valid);
    pref.borrow_mut().emit_observation(t0, true, true);
    sim.tick();
    assert_eq!(pref.borrow().feedback_out_count, 1);
    assert_eq!(pref.borrow().feedback_out_q[0].index, 33);
}

#[test]
fn phase2c_fetch_trace_arb_check_miss_reissue_on_parked_full_ledger_and_fault_override() {
    let mut sim = Sim::new();
    let arb = sim.add(FetchTraceArbCL::<2>::construct());
    sim.elaborate().unwrap();

    // Enter trace mode, fill 2-entry ledger completely, and park cursor.
    arb.borrow_mut().set_trace_mode(true);
    arb.borrow_mut().set_cursor_parked(true);
    sim.tick();

    let t0 = tok(0, 0, 1);
    let t1 = tok(1, 0, 1);
    assert!(arb.borrow_mut().alloc_entry(t0));
    sim.tick();
    assert!(arb.borrow_mut().alloc_entry(t1));
    sim.tick();
    assert_eq!(arb.borrow().count, 2, "ledger is now FULL");
    assert_eq!(arb.borrow().perf_check_only_issued.get(), 2);

    // Definitive tag miss on unconfirmed t0 (before S5!) sets pending_data_reissue;
    // once check drains, reissue fires EVEN WITH parked cursor & full ledger!
    arb.borrow_mut().report_access(t0, true, false, false, false, true);
    sim.tick();
    arb.borrow_mut().step_arbiter();
    sim.tick();
    assert!(arb.borrow().last_reissue_fired);
    assert_eq!(arb.borrow().perf_data_reissues.get(), 1);

    // Reissued data arrives + S5 confirms -> transfers to Ordinary owner.
    arb.borrow_mut().report_access(t0, true, true, false, false, true);
    arb.borrow_mut().confirm_token(t0);
    sim.tick();
    arb.borrow_mut().step_arbiter();
    sim.tick();
    assert_eq!(arb.borrow().last_transfer_owner, FetchOwnerKind::Ordinary);

    // Slot t1 gets a fault -> cancels any reissue and transfers to Ordinary on confirm.
    arb.borrow_mut().report_access(t1, true, false, true, true, false);
    arb.borrow_mut().confirm_token(t1);
    sim.tick();
    arb.borrow_mut().step_arbiter();
    sim.tick();
    assert_eq!(arb.borrow().last_transfer_owner, FetchOwnerKind::Ordinary);
}

#[test]
fn phase2f_decode_arb_oldest_source_wins_seamless_switch_and_squash_preserves_earned() {
    let mut sim = Sim::new();
    let da = sim.add(DecodeArbCL::<8>::construct());
    sim.elaborate().unwrap();

    // Older ordinary (age 1) beats younger ready trace (age 2).
    da.borrow_mut().offer_sources(DecodeArbOffer {
        valid: true,
        ord_ready: true,
        ord_age: 1,
        ord_count: 4,
        trace_ready: true,
        trace_age: 2,
        trace_count: 8,
        trace_orig_last_uops: 8,
        trace_tct_index: 12,
        dq_free_credits: 16,
    });
    sim.tick();
    assert!(da.borrow().last_result.selected_ord && !da.borrow().last_result.selected_trace);

    // Next cycle: trace is oldest -> switches seamlessly without draining queue, earns 1 reward at 8 originals!
    da.borrow_mut().offer_sources(DecodeArbOffer {
        valid: true,
        ord_ready: true,
        ord_age: 5,
        ord_count: 4,
        trace_ready: true,
        trace_age: 2,
        trace_count: 8,
        trace_orig_last_uops: 8,
        trace_tct_index: 12,
        dq_free_credits: 12,
    });
    sim.tick();
    let r = da.borrow().last_result;
    assert!(r.selected_trace && r.emitted_feedback.valid && r.emitted_feedback.reward);
    assert_eq!(da.borrow().earned_rewards, 1);

    // Later squash preserves the already earned reward!
    da.borrow_mut().squash();
    sim.tick();
    assert_eq!(da.borrow().earned_rewards, 1);
    assert_eq!(da.borrow().earned_penalties, 0);
}
