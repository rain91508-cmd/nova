//! Phase 2E standalone acceptance test for `TraceBuilderCL` (TraceCache §4, Rename §4):
//! - Repeated PC cannot substitute for ROB tag identity.
//! - Overlapping demand-miss candidate + same-cycle dual seal (`PendingBatch<(usize, usize), 2>`).
//! - Partial vector retirement (requires ALL micro-ops of split instruction to retire).
//! - Overflow drop without stalling (`perf_overflow_drops`).
//! - Mask failure cancels installation (`perf_mask_fail_cancels`).
//! - Line invalidation during installation wins and cancels candidate (`perf_inv_cancels`).

use nova::cl::trace_builder::TraceBuilderCL;
use nova::cl::types::pure::rob_tag_pack;
use nova::cl::types::{
    ICacheLineRef, TraceCaptureAccept, TraceCaptureRetire, TraceTemplate, FT_TOKEN_EMPTY,
    TRACE_TEMPLATE_EMPTY,
};
use ratchet::Sim;

fn line_ref(set: u16, way: u8, gen: u8) -> ICacheLineRef {
    ICacheLineRef { valid: true, set, way, gen }
}

fn accept_uop(
    pc: u64,
    rob_tag: u16,
    is_first_uop: bool,
    is_last_uop: bool,
    lref: ICacheLineRef,
) -> TraceCaptureAccept {
    TraceCaptureAccept {
        valid: true,
        tid: 0,
        is_first_uop,
        is_last_uop,
        from_trace: false,
        rob_tag,
        orig_pc: pc,
        ft_token: FT_TOKEN_EMPTY,
        line_ref: lref,
        template: TraceTemplate { inst: 0x0010_0093, is_32bit: true, ..TRACE_TEMPLATE_EMPTY },
    }
}

fn retire_uop(rob_tag: u16, is_last_uop: bool, fault: bool) -> TraceCaptureRetire {
    TraceCaptureRetire {
        valid: true,
        tid: 0,
        rob_tag,
        is_last_uop,
        success: !fault,
        fault,
        branch_taken: false,
        actual_target: 0,
    }
}

#[test]
fn trace_builder_rob_identity_overlap_dual_seal_vector_split_mask_fail_and_inv_race() {
    let mut sim = Sim::new();
    let bld = sim.add(TraceBuilderCL::<32, 1>::construct());
    sim.elaborate().unwrap();

    let lr0 = line_ref(1, 0, 1);
    let lr1 = line_ref(2, 0, 1);

    // 1. Primary candidate starts at 0x1000 (uop tag 1), then overlapping demand-miss
    //    candidate starts at 0x1004 (split 2-uop vector instruction: tags 2 and 3).
    bld.borrow_mut().capture_accept(accept_uop(0x1000, rob_tag_pack(0, 1), true, true, lr0));
    sim.tick();

    bld.borrow_mut().start_demand_miss_cand(0, 0x1004);
    sim.tick();
    bld.borrow_mut().capture_accept(accept_uop(0x1004, rob_tag_pack(0, 2), true, false, lr0));
    bld.borrow_mut().capture_accept(accept_uop(0x1004, rob_tag_pack(0, 3), false, true, lr0));
    // Same-cycle dual seal of both candidate 0 and overlapping candidate 1!
    bld.borrow_mut().seal_candidate(0, 0);
    bld.borrow_mut().seal_candidate(0, 1);
    sim.tick();
    assert!(bld.borrow().cands[0][0].sealed && bld.borrow().cands[0][1].sealed);

    // 2. Repeated PC with WRONG ROB tag must NOT retire slot 0!
    bld.borrow_mut().observe_retire(retire_uop(rob_tag_pack(0, 9), true, false));
    sim.tick();
    assert!(!bld.borrow().cands[0][0].awaiting_mask_ack);

    // 3. Retire tag 1 + first half of split vector (tag 2): still NOT ready until tag 3 retires!
    bld.borrow_mut().observe_retire(retire_uop(rob_tag_pack(0, 1), true, false));
    bld.borrow_mut().observe_retire(retire_uop(rob_tag_pack(0, 2), false, false));
    sim.tick();
    assert!(!bld.borrow().cands[0][0].awaiting_mask_ack);
    assert!(!bld.borrow().cands[0][1].awaiting_mask_ack);

    // 4. Retire second half of split vector (tag 3): BOTH candidates become awaiting_mask_ack!
    bld.borrow_mut().observe_retire(retire_uop(rob_tag_pack(0, 3), true, false));
    sim.tick();
    assert!(bld.borrow().cands[0][0].awaiting_mask_ack);
    assert!(bld.borrow().cands[0][1].awaiting_mask_ack);

    // 5. Candidate 0 publishes on accepted mask ack; candidate 1 is cancelled by mask failure!
    bld.borrow_mut().complete_mask_ack(0, 0, true);
    sim.tick();
    assert!(bld.borrow().last_published[0].valid);
    assert_eq!(bld.borrow().last_published[0].start_pc, 0x1000);
    assert_eq!(bld.borrow().perf_published.get(), 1);

    bld.borrow_mut().complete_mask_ack(0, 1, false);
    sim.tick();
    assert!(!bld.borrow().last_published[0].valid);
    assert_eq!(bld.borrow().perf_mask_fail_cancels.get(), 1);
    assert_eq!(bld.borrow().cap_count[0], 0, "capture ring reclaimed cleanly");

    // 6. Line invalidation wins over same-edge mask ack!
    bld.borrow_mut().capture_accept(accept_uop(0x2000, rob_tag_pack(0, 10), true, true, lr1));
    bld.borrow_mut().seal_candidate(0, 0);
    sim.tick();
    bld.borrow_mut().observe_retire(retire_uop(rob_tag_pack(0, 10), true, false));
    sim.tick();
    assert!(bld.borrow().cands[0][0].awaiting_mask_ack);
    bld.borrow_mut().invalidate_line(lr1);
    bld.borrow_mut().complete_mask_ack(0, 0, true);
    sim.tick();
    assert!(!bld.borrow().last_published[0].valid, "invalidation must win over mask ack");
    assert_eq!(bld.borrow().perf_inv_cancels.get(), 1);

    // 7. Capture overflow drops without stalling (2 candidates x 16 entries = 32, then 4 overflow drops).
    for batch in 0..4usize {
        for j in 0..4usize {
            let idx = batch * 4 + j;
            bld.borrow_mut().capture_accept(accept_uop(
                0x3000 + (idx as u64) * 4,
                rob_tag_pack(1, idx),
                true,
                true,
                lr0,
            ));
        }
        sim.tick();
    }
    bld.borrow_mut().start_demand_miss_cand(0, 0x3040);
    sim.tick();
    for batch in 4..9usize {
        for j in 0..4usize {
            let idx = batch * 4 + j;
            bld.borrow_mut().capture_accept(accept_uop(
                0x3000 + (idx as u64) * 4,
                rob_tag_pack(1, idx % 32),
                true,
                true,
                lr0,
            ));
        }
        sim.tick();
    }
    assert_eq!(bld.borrow().cap_count[0], 32);
    assert_eq!(bld.borrow().perf_overflow_drops.get(), 4);
}

#[test]
fn c13a_live_batched_capture_auto_seal_and_retire_publish() {
    use nova::cl::trace_builder::{
        TRACE_CAPTURE_ACCEPT_BATCH_EMPTY,
        TRACE_CAPTURE_RETIRE_BATCH_EMPTY,
    };
    use nova::cl::types::{TraceCaptureAccept, TraceCaptureRetire, TraceTemplate, FT_TOKEN_EMPTY, TRACE_TEMPLATE_EMPTY};

    let mut sim = Sim::new();
    let bld = sim.add_named("tb_live", TraceBuilderCL::<32, 1>::construct_live());
    sim.elaborate().expect("elaborate live TraceBuilderCL");

    let mut tpl_branch = TRACE_TEMPLATE_EMPTY;
    tpl_branch.inst = 0x0000_8067;
    tpl_branch.controls = 0x1; // control boundary triggers auto-seal

    let mut acc_batch = TRACE_CAPTURE_ACCEPT_BATCH_EMPTY;
    acc_batch.items[0] = TraceCaptureAccept {
        valid: true,
        tid: 0,
        is_first_uop: true,
        is_last_uop: true,
        from_trace: false,
        rob_tag: 10,
        orig_pc: 0x8000_1000,
        ft_token: FT_TOKEN_EMPTY,
        line_ref: line_ref(1, 0, 2),
        template: TRACE_TEMPLATE_EMPTY,
    };
    acc_batch.items[1] = TraceCaptureAccept {
        valid: true,
        tid: 0,
        is_first_uop: true,
        is_last_uop: true,
        from_trace: false,
        rob_tag: 11,
        orig_pc: 0x8000_1004,
        ft_token: FT_TOKEN_EMPTY,
        line_ref: line_ref(1, 0, 2),
        template: tpl_branch,
    };
    acc_batch.count = 2;

    bld.borrow_mut().capture_accept_batch(acc_batch);
    sim.tick();
    assert_eq!(bld.borrow().cap_count[0], 2);
    assert!(!bld.borrow().last_published[0].valid);

    let mut ret_batch = TRACE_CAPTURE_RETIRE_BATCH_EMPTY;
    ret_batch.items[0] = TraceCaptureRetire {
        valid: true,
        tid: 0,
        rob_tag: 10,
        is_last_uop: true,
        success: true,
        fault: false,
        branch_taken: false,
        actual_target: 0x8000_1004,
    };
    ret_batch.items[1] = TraceCaptureRetire {
        valid: true,
        tid: 0,
        rob_tag: 11,
        is_last_uop: true,
        success: true,
        fault: false,
        branch_taken: true,
        actual_target: 0x8000_2000,
    };
    ret_batch.count = 2;

    bld.borrow_mut().observe_retire_batch(ret_batch);
    sim.tick();
    let pub_ev = bld.borrow().last_published[0];
    assert!(pub_ev.valid, "live TraceBuilderCL must auto-publish sealed candidate on retirement");
    assert_eq!(pub_ev.start_pc, 0x8000_1000);
    assert_eq!(pub_ev.inst_count, 2);
    assert_eq!(bld.borrow().perf_published.get(), 1);
    let _ = TraceTemplate::default();
}
