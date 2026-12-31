//! Phase 1P standalone acceptance tests for `RecoveryMapCL` (Rename §§2–3.1, ADR-0012).

use nova::cl::rename_map::{
    PrefixDestWrite, PrefixRenameCommitReq, PrefixRetireReq, RecoveryMapCL, RecoveryRedirectReq,
    RecoveryWalkStepReq, PREFIX_DEST_WRITE_EMPTY,
};
use nova::cl::types::pure::rob_tag_pack;
use ratchet::Sim;

fn wr(lane: u8, arch_reg: u8, new_phys: u16, old_phys: u16, rob_tag: u16) -> PrefixDestWrite {
    PrefixDestWrite { valid: true, lane, arch_reg, new_phys, old_phys, rob_tag }
}

#[test]
fn two_writes_same_reg_opposite_sides_of_link_dest_and_empty_replay() {
    let mut sim = Sim::new();
    let rm = sim.add(RecoveryMapCL::<8, 32, 1>::construct());
    sim.elaborate().unwrap();

    // Group: lane 0 writes x1->p40, lane 1 (link dest / save_lane) writes x1->p41,
    // lane 2 (younger) overwrites x1->p42.
    let tag1 = rob_tag_pack(0, 1);
    let mut req = PrefixRenameCommitReq::default();
    req.valid = true;
    req.tid = 0;
    req.count = 3;
    req.writes[0] = wr(0, 1, 40, 1, rob_tag_pack(0, 0));
    req.writes[1] = wr(1, 1, 41, 40, tag1);
    req.writes[2] = wr(2, 1, 42, 41, rob_tag_pack(0, 2));
    req.save_valid = true;
    req.save_slot = 1;
    req.save_lane = 1;
    req.save_owner_tag = tag1;
    rm.borrow_mut().apply_rename_group(req);
    sim.tick();

    // spec_map has younger write (p42), but slot 1 is still pending (not yet visible).
    assert_eq!(rm.borrow().spec_map[0][1], 42);
    assert!(!rm.borrow().ckpt_meta[1].valid);
    assert_eq!(rm.borrow().usable_free_slots(), 6);

    // Next tick publishes pending save to slot 1 with EXACT prefix value p41 (not p42!).
    sim.tick();
    assert!(rm.borrow().ckpt_meta[1].valid);
    assert_eq!(rm.borrow().ckpt_maps[1][1], 41);

    // Redirect to tag1 with 0 surviving younger entries (empty replay) -> completes immediately!
    rm.borrow_mut().trigger_redirect(RecoveryRedirectReq {
        valid: true,
        tid: 0,
        is_fault: false,
        boundary_tag: tag1,
        tail_tag: rob_tag_pack(0, 3),
        fwd_total_steps: 0,
        bwd_total_steps: 0,
    });
    sim.tick();
    assert_eq!(rm.borrow().spec_map[0][1], 41);
    assert!(!rm.borrow().last_restore_used_committed[0]);
    assert_eq!(rm.borrow().last_restore_slot[0], Some(1));
    assert!(rm.borrow().can_resume_rename(0));
}

#[test]
fn owner_retirement_committed_fallback_stale_pending_save_and_second_redirect() {
    let mut sim = Sim::new();
    let rm = sim.add(RecoveryMapCL::<8, 32, 1>::construct());
    sim.elaborate().unwrap();

    // Save slot 1 at tag(0, 2), writing x5->p50.
    let tag2 = rob_tag_pack(0, 2);
    let mut r1 = PrefixRenameCommitReq::default();
    r1.valid = true;
    r1.tid = 0;
    r1.count = 1;
    r1.writes[0] = wr(0, 5, 50, 5, tag2);
    r1.save_valid = true;
    r1.save_slot = 1;
    r1.save_lane = 0;
    r1.save_owner_tag = tag2;
    rm.borrow_mut().apply_rename_group(r1);
    sim.tick();
    sim.tick(); // slot 1 published
    assert!(rm.borrow().ckpt_meta[1].valid);

    // Stage a pending save in slot 2 at tag(0, 5), then immediately redirect to tag(0, 3)
    // on the same cycle -> pending save in slot 2 is STALE and must be dropped!
    let tag5 = rob_tag_pack(0, 5);
    let mut r2 = PrefixRenameCommitReq::default();
    r2.valid = true;
    r2.tid = 0;
    r2.count = 1;
    r2.writes[0] = wr(0, 6, 60, 6, tag5);
    r2.save_valid = true;
    r2.save_slot = 2;
    r2.save_lane = 0;
    r2.save_owner_tag = tag5;
    rm.borrow_mut().apply_rename_group(r2);
    sim.tick();

    // Simultaneously retire tag2 (owner of slot 1!) and redirect to tag(0, 3):
    // - slot 1 owner retires => excluded; falls back to committed map (x5=p50)!
    // - pending save slot 2 (owner tag5 > tag3) => dropped as stale!
    let mut ret = PrefixRetireReq::default();
    ret.valid = true;
    ret.tid = 0;
    ret.count = 1;
    ret.writes[0] = wr(0, 5, 50, 5, tag2);
    ret.new_commit_head_tag = rob_tag_pack(0, 3);
    rm.borrow_mut().apply_retire(ret);
    rm.borrow_mut().trigger_redirect(RecoveryRedirectReq {
        valid: true,
        tid: 0,
        is_fault: false,
        boundary_tag: rob_tag_pack(0, 3),
        tail_tag: rob_tag_pack(0, 6),
        fwd_total_steps: 2,
        bwd_total_steps: 3,
    });
    sim.tick();
    assert!(rm.borrow().last_restore_used_committed[0]);
    assert_eq!(rm.borrow().spec_map[0][5], 50);
    assert!(!rm.borrow().ckpt_meta[1].valid);
    assert!(!rm.borrow().ckpt_meta[2].valid);
    assert_eq!(rm.borrow().perf_stale_saves_dropped.get(), 1);
    assert!(!rm.borrow().can_resume_rename(0));

    // Advance forward walk by 1 while backward walk stalls (0) -> independent progress!
    rm.borrow_mut().step_walks(RecoveryWalkStepReq {
        tid: 0,
        fwd_advance: 1,
        bwd_advance: 0,
        replay_count: 1,
        replay_writes: [
            wr(0, 7, 70, 7, rob_tag_pack(0, 3)),
            PREFIX_DEST_WRITE_EMPTY,
            PREFIX_DEST_WRITE_EMPTY,
            PREFIX_DEST_WRITE_EMPTY,
            PREFIX_DEST_WRITE_EMPTY,
            PREFIX_DEST_WRITE_EMPTY,
            PREFIX_DEST_WRITE_EMPTY,
            PREFIX_DEST_WRITE_EMPTY,
        ],
    });
    sim.tick();
    assert_eq!(rm.borrow().fwd_remaining[0], 1);
    assert_eq!(rm.borrow().bwd_remaining[0], 3);
    assert_eq!(rm.borrow().spec_map[0][7], 70);

    // Second older fault redirect supersedes obsolete walks without double-freeing.
    rm.borrow_mut().trigger_redirect(RecoveryRedirectReq {
        valid: true,
        tid: 0,
        is_fault: true,
        boundary_tag: rob_tag_pack(0, 2),
        tail_tag: rob_tag_pack(0, 3),
        fwd_total_steps: 0,
        bwd_total_steps: 1,
    });
    sim.tick();
    assert_eq!(rm.borrow().fwd_remaining[0], 0);
    assert_eq!(rm.borrow().bwd_remaining[0], 1);
    assert_eq!(rm.borrow().spec_map[0][7], 7, "fault redirect restored committed map");

    // Finish backward walk -> Rename can resume!
    rm.borrow_mut().step_walks(RecoveryWalkStepReq {
        tid: 0,
        fwd_advance: 0,
        bwd_advance: 1,
        replay_count: 0,
        replay_writes: [PREFIX_DEST_WRITE_EMPTY; 8],
    });
    sim.tick();
    assert!(rm.borrow().can_resume_rename(0));
    assert_eq!(rm.borrow().total_bwd_reclaimed[0], 1);
}
