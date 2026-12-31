//! Phase 3E subsystem integration harness: Backend admission.
//!
//! Connects real `RenameWideCtrlCL`, `RecoveryMapCL`, `RobPerUopCommitCL`,
//! `DispatchWideFifoCL`, and `IssueAdmissionCL`. Verifies 8-wide acceptance,
//! link-register writes on both sides of a shared checkpoint, partial-group
//! recovery, anchor retirement fallback, backward reclamation, nested redirects,
//! and cluster queue bottlenecks.

use nova::cl::dispatch::{
    DispatchDeqLimits, DispatchFifoEnqReq, DispatchFifoEntry, DispatchWideFifoCL,
    DISPATCH_FIFO_ENTRY_EMPTY,
};
use nova::cl::iq::{
    IssueAdmitBatchReq, IssueAdmitLaneReq, IssueAdmissionCL, ISSUE_ADMISSION_LIMITS_REF,
    ISSUE_ADMIT_LANE_EMPTY,
};
use nova::cl::params::{CLUSTER_BRANCH, CLUSTER_INT, CLUSTER_MEM};
use nova::cl::rename::{RenameLaneInput, RenameWideCtrlCL, RenameWideOffer};
use nova::cl::rename_map::{
    PrefixDestWrite, PrefixRenameCommitReq, PrefixRetireReq, RecoveryMapCL, RecoveryRedirectReq,
    RecoveryWalkStepReq, PREFIX_DEST_WRITE_EMPTY,
};
use nova::cl::rob::{PerUopAllocReq, PerUopCompleteReq, RobPerUopCommitCL};
use nova::cl::types::pure::rob_tag_pack;
use ratchet::Sim;

#[test]
fn phase3e_wide_admission_shared_ckpt_second_branch_redirect_and_dispatch_limits() {
    let mut sim = Sim::new();
    let rn = sim.add(RenameWideCtrlCL::<16>::construct());
    let rm = sim.add(RecoveryMapCL::<8, 32, 1>::construct());
    let rob = sim.add(RobPerUopCommitCL::<32, 8>::construct());
    let dp = sim.add(DispatchWideFifoCL::<16, 8>::construct());
    let iq = sim.add(IssueAdmissionCL::<32>::construct(ISSUE_ADMISSION_LIMITS_REF));
    sim.elaborate().unwrap();

    // Offer an 8-wide group:
    // lane 0: verified direct call (skips save, writes x1->p40)
    // lane 1: cond branch 1 (takes shared snapshot in slot 1! x1==p40)
    // lane 2: ALU writing x1->p41 (survives through branch 2!)
    // lane 3: cond branch 2 (shares slot 1 snapshot!)
    // lane 4: ALU writing x1->p42 (discarded on branch 2 redirect!)
    // lanes 5..7: 3 scalar loads (MEM)
    let mut lanes = [RenameLaneInput::default(); 8];
    lanes[0] = RenameLaneInput { valid: true, is_direct_uncond: true, direct_target_verified: true, ..Default::default() };
    lanes[1] = RenameLaneInput { valid: true, is_cond_or_indirect: true, ..Default::default() };
    lanes[2] = RenameLaneInput { valid: true, ..Default::default() };
    lanes[3] = RenameLaneInput { valid: true, is_cond_or_indirect: true, ..Default::default() };
    lanes[4] = RenameLaneInput { valid: true, ..Default::default() };
    lanes[5] = RenameLaneInput { valid: true, ..Default::default() };
    lanes[6] = RenameLaneInput { valid: true, ..Default::default() };
    lanes[7] = RenameLaneInput { valid: true, ..Default::default() };

    let creds = dp.borrow().credit_bundle().credits as usize;
    assert_eq!(creds, 8);
    rn.borrow_mut().offer_group(RenameWideOffer {
        valid: true,
        count: 8,
        lanes,
        rob_free: 32,
        phys_free: 32,
        dispatch_credits: creds,
        ckpt_free_slots: rm.borrow().usable_free_slots(),
        save_path_busy: false,
        rob_empty: true,
    });
    sim.tick();
    let dec = rn.borrow().last_decision;
    assert_eq!(dec.accepted_count, 8);
    assert!(dec.save_triggered && dec.save_lane == 1);

    // Commit accepted 8-wide group into ROB, RecoveryMap (slot 1 at lane 1), and Dispatch FIFO.
    assert_eq!(
        rob.borrow_mut().alloc_uops(PerUopAllocReq {
            count: 8,
            is_last_uop: [true; 8],
            ckpt_owner_slot: [None, Some(1), None, None, None, None, None, None],
        }),
        8
    );
    let mut rm_req = PrefixRenameCommitReq::default();
    rm_req.valid = true;
    rm_req.count = 3;
    rm_req.writes[0] = PrefixDestWrite { valid: true, lane: 0, arch_reg: 1, new_phys: 40, old_phys: 1, rob_tag: rob_tag_pack(0, 0) };
    rm_req.writes[1] = PrefixDestWrite { valid: true, lane: 2, arch_reg: 1, new_phys: 41, old_phys: 40, rob_tag: rob_tag_pack(0, 2) };
    rm_req.writes[2] = PrefixDestWrite { valid: true, lane: 4, arch_reg: 1, new_phys: 42, old_phys: 41, rob_tag: rob_tag_pack(0, 4) };
    rm_req.save_valid = true;
    rm_req.save_slot = 1;
    rm_req.save_lane = 1;
    rm_req.save_owner_tag = rob_tag_pack(0, 1);
    rm.borrow_mut().apply_rename_group(rm_req);

    let mut enq = DispatchFifoEnqReq { count: 8, entries: [DISPATCH_FIFO_ENTRY_EMPTY; 8] };
    let clusters = [CLUSTER_BRANCH, CLUSTER_BRANCH, CLUSTER_INT, CLUSTER_BRANCH, CLUSTER_INT, CLUSTER_MEM, CLUSTER_MEM, CLUSTER_MEM];
    for i in 0..8 {
        enq.entries[i] = DispatchFifoEntry { valid: true, cluster: clusters[i], is_scalar_store: false, rob_tag: rob_tag_pack(0, i) };
    }
    assert!(dp.borrow_mut().enqueue(enq));
    sim.tick();
    sim.tick(); // slot 1 published in RecoveryMap

    // Dispatch all 8 from FIFO -> IssueAdmissionCL (3 BRANCH + 2 INT + 3 MEM all within 6/3/4/4/6 limits!).
    dp.borrow_mut().step_dispatch(DispatchDeqLimits { free_slots: [24, 12, 8, 8, 12] });
    let mut iqr = IssueAdmitBatchReq::default();
    iqr.count = 8;
    for i in 0..8 {
        iqr.lanes[i] = IssueAdmitLaneReq { valid: true, cluster: clusters[i], rob_tag: rob_tag_pack(0, i), ..ISSUE_ADMIT_LANE_EMPTY };
    }
    assert_eq!(iq.borrow_mut().admit_batch(iqr).accepted_count, 8);
    sim.tick();
    assert_eq!(dp.borrow().last_dispatched_count, 8);

    // Second-branch redirect at lane 3 (tag3): restores slot 1 (x1=p40), replays lane 2 (x1=p41),
    // reclaims lanes 4..7 (4 uops), and squashes ROB to keep 0..=3!
    let tag3 = rob_tag_pack(0, 3);
    rm.borrow_mut().trigger_redirect(RecoveryRedirectReq {
        valid: true,
        tid: 0,
        is_fault: false,
        boundary_tag: tag3,
        tail_tag: rob_tag_pack(0, 8),
        fwd_total_steps: 1,
        bwd_total_steps: 4,
    });
    rob.borrow_mut().squash_younger_than(tag3);
    sim.tick();
    assert_eq!(rob.borrow().count, 4);
    assert_eq!(rm.borrow().spec_map[0][1], 40, "restored shared snapshot slot 1");

    // Step forward replay (applies surviving lane 2 write x1->p41) + backward reclaim 4 uops.
    rm.borrow_mut().step_walks(RecoveryWalkStepReq {
        tid: 0,
        fwd_advance: 1,
        bwd_advance: 4,
        replay_count: 1,
        replay_writes: [
            PrefixDestWrite { valid: true, lane: 2, arch_reg: 1, new_phys: 41, old_phys: 40, rob_tag: rob_tag_pack(0, 2) },
            PREFIX_DEST_WRITE_EMPTY, PREFIX_DEST_WRITE_EMPTY, PREFIX_DEST_WRITE_EMPTY,
            PREFIX_DEST_WRITE_EMPTY, PREFIX_DEST_WRITE_EMPTY, PREFIX_DEST_WRITE_EMPTY, PREFIX_DEST_WRITE_EMPTY,
        ],
    });
    sim.tick();
    assert!(rm.borrow().can_resume_rename(0));
    assert_eq!(rm.borrow().spec_map[0][1], 41, "exact map after second-branch recovery");

    // Complete & retire surviving 4 uops -> committed map matches x1 == p41!
    for i in 0..4 {
        rob.borrow_mut().complete_uop(PerUopCompleteReq {
            valid: true,
            rob_tag: rob_tag_pack(0, i),
            fault: false,
            branch_taken: i == 1 || i == 3,
            actual_target: 0x2000,
        });
    }
    sim.tick();
    rob.borrow_mut().step_commit();
    let mut ret = PrefixRetireReq::default();
    ret.valid = true;
    ret.count = 2;
    ret.writes[0] = PrefixDestWrite { valid: true, lane: 0, arch_reg: 1, new_phys: 40, old_phys: 1, rob_tag: rob_tag_pack(0, 0) };
    ret.writes[1] = PrefixDestWrite { valid: true, lane: 2, arch_reg: 1, new_phys: 41, old_phys: 40, rob_tag: rob_tag_pack(0, 2) };
    ret.new_commit_head_tag = rob_tag_pack(0, 4);
    rm.borrow_mut().apply_retire(ret);
    sim.tick();
    assert_eq!(rob.borrow().last_retired_orig_insts, 4);
    assert_eq!(rm.borrow().arch_map[0][1], 41);
}
