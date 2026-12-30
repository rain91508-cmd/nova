//! Phase 2G/2H/2I standalone acceptance tests:
//! - 2G: `RobPerUopCommitCL` (ADR-0011, Rename §§3–4)
//! - 2H: `RenameWideCtrlCL` (ADR-0012, Rename §§1–4)
//! - 2I: `DispatchWideFifoCL` (Dispatch §§1–2)

use nova::cl::dispatch::{
    DispatchDeqLimits, DispatchFifoEnqReq, DispatchFifoEntry, DispatchWideFifoCL,
    DISPATCH_FIFO_ENTRY_EMPTY,
};
use nova::cl::params::{CLUSTER_FLOAT, CLUSTER_INT, CLUSTER_VECTOR};
use nova::cl::rename::{RenameLaneInput, RenameWideCtrlCL, RenameWideOffer};
use nova::cl::rob::{PerUopAllocReq, PerUopCompleteReq, RobPerUopCommitCL};
use nova::cl::types::pure::rob_tag_pack;
use ratchet::Sim;

#[test]
fn phase2g_rob_per_uop_siblings_cut_wrap_stale_completion_and_trap() {
    let mut sim = Sim::new();
    let rob = sim.add(RobPerUopCommitCL::<16, 8>::construct());
    sim.elaborate().unwrap();

    // Allocate 4 uops: inst0 (uop0+uop1), inst1 (uop2), inst2 (uop3).
    assert_eq!(
        rob.borrow_mut().alloc_uops(PerUopAllocReq {
            count: 4,
            is_last_uop: [false, true, true, true, false, false, false, false],
            ckpt_owner_slot: [None; 8],
        }),
        4
    );
    sim.tick();

    // Cut BETWEEN sibling uops (boundary = uop0): discards uop1, uop2, uop3!
    let t0 = rob_tag_pack(0, 0);
    let t1 = rob_tag_pack(0, 1);
    rob.borrow_mut().squash_younger_than(t0);
    sim.tick();
    assert_eq!(rob.borrow().count, 1);

    // Stale completion for squashed t1 is ignored.
    rob.borrow_mut().complete_uop(PerUopCompleteReq {
        valid: true,
        rob_tag: t1,
        fault: false,
        branch_taken: false,
        actual_target: 0,
    });
    sim.tick();
    assert_eq!(rob.borrow().perf_stale_completions_ignored.get(), 1);

    // Complete t0 cleanly and allocate a faulting uop at slot 1 -> precise trap stops after t0!
    rob.borrow_mut().complete_uop(PerUopCompleteReq {
        valid: true,
        rob_tag: t0,
        fault: false,
        branch_taken: false,
        actual_target: 0,
    });
    rob.borrow_mut().alloc_uops(PerUopAllocReq {
        count: 1,
        is_last_uop: [true, false, false, false, false, false, false, false],
        ckpt_owner_slot: [None; 8],
    });
    sim.tick();
    rob.borrow_mut().complete_uop(PerUopCompleteReq {
        valid: true,
        rob_tag: rob_tag_pack(0, 1),
        fault: true,
        branch_taken: false,
        actual_target: 0,
    });
    sim.tick();

    // Commit step 1: retires t0 cleanly, stops before faulting slot 1!
    rob.borrow_mut().step_commit();
    sim.tick();
    assert_eq!(rob.borrow().last_retired_uops, 1);
    assert!(!rob.borrow().last_trap_raised);

    // Commit step 2: raises precise trap at head!
    rob.borrow_mut().step_commit();
    sim.tick();
    assert!(rob.borrow().last_trap_raised);
    assert!(rob.borrow().last_retire_obs[0].fault);

    // Wrap around the 16-entry ring across 20 uops (generation advances 0 -> 1).
    for _ in 0..4 {
        assert_eq!(
            rob.borrow_mut().alloc_uops(PerUopAllocReq {
                count: 5,
                is_last_uop: [true, true, true, true, true, false, false, false],
                ckpt_owner_slot: [None; 8],
            }),
            5
        );
        sim.tick();
        for k in 0..5 {
            let pos = (rob.borrow().head + k) % 16;
            let tag = rob.borrow().entries[pos].rob_tag;
            rob.borrow_mut().complete_uop(PerUopCompleteReq {
                valid: true,
                rob_tag: tag,
                fault: false,
                branch_taken: false,
                actual_target: 0,
            });
        }
        sim.tick();
        rob.borrow_mut().step_commit();
        sim.tick();
        assert_eq!(rob.borrow().last_retired_orig_insts, 5);
    }
    assert_ne!(rob.borrow().tail_gen, 0, "ring wrap must advance ROB generation");
}

#[test]
fn phase2h_rename_wide_ctrl_verified_skip_full_pool_15_elapsed_force_and_busy_save() {
    let mut sim = Sim::new();
    let rn = sim.add(RenameWideCtrlCL::<16>::construct());
    sim.elaborate().unwrap();

    // 1. Verified direct jump/call skips ordinary save (consumes 0 slots), conditional shares snapshot!
    let mut lanes = [RenameLaneInput::default(); 8];
    lanes[0] = RenameLaneInput { valid: true, is_direct_uncond: true, direct_target_verified: true, ..Default::default() };
    lanes[1] = RenameLaneInput { valid: true, is_cond_or_indirect: true, ..Default::default() };
    lanes[2] = RenameLaneInput { valid: true, is_cond_or_indirect: true, ..Default::default() }; // shares snapshot!
    lanes[3] = RenameLaneInput { valid: true, ..Default::default() };
    rn.borrow_mut().offer_group(RenameWideOffer {
        valid: true,
        count: 4,
        lanes,
        rob_free: 8,
        phys_free: 8,
        dispatch_credits: 8,
        ckpt_free_slots: 7,
        save_path_busy: false,
        rob_empty: true,
    });
    sim.tick();
    let d1 = rn.borrow().last_decision;
    assert_eq!(d1.accepted_count, 4);
    assert!(d1.save_triggered && d1.save_lane == 1, "verified direct jump skipped; save at cond lane 1");
    assert_eq!(rn.borrow().elapsed_since_save, 2, "counts accepted suffix after saved lane (lanes 2,3)");

    // 2. Advance elapsed to 15, then with 0 free slots: accept ordinary branch at lane 0, stop before lane 1 (elapsed==16)!
    let mut filler = [RenameLaneInput::default(); 8];
    for i in 0..8 { filler[i].valid = true; }
    rn.borrow_mut().offer_group(RenameWideOffer {
        valid: true,
        count: 8,
        lanes: filler,
        rob_free: 8,
        phys_free: 8,
        dispatch_credits: 8,
        ckpt_free_slots: 0,
        save_path_busy: false,
        rob_empty: false,
    });
    sim.tick(); // elapsed = 10
    rn.borrow_mut().offer_group(RenameWideOffer {
        valid: true,
        count: 5,
        lanes: filler,
        rob_free: 8,
        phys_free: 8,
        dispatch_credits: 8,
        ckpt_free_slots: 0,
        save_path_busy: false,
        rob_empty: false,
    });
    sim.tick(); // elapsed = 15
    assert_eq!(rn.borrow().elapsed_since_save, 15);

    let mut edge_lanes = [RenameLaneInput::default(); 8];
    edge_lanes[0] = RenameLaneInput { valid: true, is_cond_or_indirect: true, ..Default::default() };
    edge_lanes[1] = RenameLaneInput { valid: true, ..Default::default() };
    rn.borrow_mut().offer_group(RenameWideOffer {
        valid: true,
        count: 2,
        lanes: edge_lanes,
        rob_free: 8,
        phys_free: 8,
        dispatch_credits: 8,
        ckpt_free_slots: 0,
        save_path_busy: false,
        rob_empty: false,
    });
    sim.tick();
    let d_edge = rn.borrow().last_decision;
    assert_eq!(d_edge.accepted_count, 1, "accepts ordinary branch at 15, stops before mandatory 16");
    assert!(!d_edge.save_triggered && d_edge.skipped_ordinary_saves == 1 && d_edge.stopped_for_mandatory_ckpt);

    // 3. Recovery forces save; busy save path with free capacity stops before lane 0.
    rn.borrow_mut().mark_recovery_complete();
    sim.tick();
    rn.borrow_mut().offer_group(RenameWideOffer {
        valid: true,
        count: 2,
        lanes: filler,
        rob_free: 8,
        phys_free: 8,
        dispatch_credits: 8,
        ckpt_free_slots: 3,
        save_path_busy: true,
        rob_empty: true,
    });
    sim.tick();
    assert_eq!(rn.borrow().last_decision.accepted_count, 0);
    assert!(rn.borrow().last_decision.stopped_for_busy_save);
    assert!(rn.borrow().force_next_save, "refused save must NOT clear force");
}

#[test]
fn phase2i_dispatch_fifo_partial_credits_next_cycle_visibility_fp_vec_pressure_and_squash() {
    let mut sim = Sim::new();
    let dp = sim.add(DispatchWideFifoCL::<16, 8>::construct());
    sim.elaborate().unwrap();

    // Initially 16 free -> advertises min(16, 8) = 8 credits, not blocked.
    let c0 = dp.borrow().credit_bundle();
    assert_eq!(c0.credits, 8);
    assert!(!c0.blocked);

    // Enqueue 6 entries (4 FP + 2 VEC) and step_dispatch in SAME cycle:
    // arriving entries are NOT eligible until next cycle!
    let mut enq = DispatchFifoEnqReq { count: 6, entries: [DISPATCH_FIFO_ENTRY_EMPTY; 8] };
    for i in 0..4 {
        enq.entries[i] = DispatchFifoEntry { valid: true, cluster: CLUSTER_FLOAT, is_scalar_store: false, rob_tag: i as u16 };
    }
    for i in 4..6 {
        enq.entries[i] = DispatchFifoEntry { valid: true, cluster: CLUSTER_VECTOR, is_scalar_store: false, rob_tag: i as u16 };
    }
    assert!(dp.borrow_mut().enqueue(enq));
    dp.borrow_mut().step_dispatch(DispatchDeqLimits { free_slots: [24, 12, 8, 8, 12] });
    sim.tick();
    assert_eq!(dp.borrow().last_dispatched_count, 0, "arriving record becomes eligible next cycle");
    assert_eq!(dp.borrow().count, 6);

    // Next cycle: FP has 4 free, VEC has 1 free -> dispatches 5 (4 FP + 1 VEC), retains blocked 2nd VEC!
    dp.borrow_mut().step_dispatch(DispatchDeqLimits { free_slots: [24, 4, 8, 1, 12] });
    sim.tick();
    assert_eq!(dp.borrow().last_dispatched_count, 5);
    assert_eq!(dp.borrow().count, 1);

    // Squash before IQ writes discards remaining queued entry & arriving bundle.
    let mut enq2 = DispatchFifoEnqReq { count: 2, entries: [DISPATCH_FIFO_ENTRY_EMPTY; 8] };
    enq2.entries[0] = DispatchFifoEntry { valid: true, cluster: CLUSTER_INT, is_scalar_store: false, rob_tag: 10 };
    enq2.entries[1] = DispatchFifoEntry { valid: true, cluster: CLUSTER_INT, is_scalar_store: false, rob_tag: 11 };
    assert!(dp.borrow_mut().enqueue(enq2));
    dp.borrow_mut().squash_keep(0);
    sim.tick();
    assert_eq!(dp.borrow().count, 0);
    assert_eq!(dp.borrow().credit_bundle().credits, 8);
}
