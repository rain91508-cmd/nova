//! Phase 1Q standalone acceptance tests for `IssueAdmissionCL` (Dispatch §2).

use nova::cl::iq::{
    GenWakeupEvent, IssueAdmitBatchReq, IssueAdmitLaneReq, IssueAdmissionCL,
    ISSUE_ADMISSION_LIMITS_REF, ISSUE_ADMIT_LANE_EMPTY,
};
use nova::cl::params::{
    CLUSTER_BRANCH, CLUSTER_FLOAT, CLUSTER_INT, CLUSTER_MEM, CLUSTER_VECTOR,
};
use nova::cl::types::pure::rob_tag_pack;
use ratchet::Sim;

fn mk_lane(cluster: usize, rob_tag: u16) -> IssueAdmitLaneReq {
    IssueAdmitLaneReq {
        valid: true,
        cluster,
        rob_tag,
        ..ISSUE_ADMIT_LANE_EMPTY
    }
}

#[test]
fn saturate_each_cluster_separately_and_combined_8_wide_limit() {
    let mut sim = Sim::new();
    let adm = sim.add(IssueAdmissionCL::<32>::construct(ISSUE_ADMISSION_LIMITS_REF));
    sim.elaborate().unwrap();

    // Test each cluster saturation individually: INT=6, BRANCH=3, FP=4, VEC=4, MEM=6.
    for (cluster, expected_limit) in [
        (CLUSTER_INT, 6usize),
        (CLUSTER_BRANCH, 3),
        (CLUSTER_FLOAT, 4),
        (CLUSTER_VECTOR, 4),
        (CLUSTER_MEM, 6),
    ] {
        let mut req = IssueAdmitBatchReq::default();
        req.count = 8;
        for i in 0..8 {
            req.lanes[i] = mk_lane(cluster, rob_tag_pack(0, i));
        }
        let resp = adm.borrow_mut().admit_batch(req);
        assert_eq!(
            resp.accepted_count, expected_limit,
            "cluster {cluster} must saturate at {expected_limit}"
        );
        assert_eq!(resp.cluster_writes[cluster], expected_limit);
        sim.tick();
    }

    // Combined destinations (4 INT + 2 BRANCH + 2 FP = 8) => all 8 admitted in 1 cycle!
    let mut comb = IssueAdmitBatchReq::default();
    comb.count = 8;
    for i in 0..4 {
        comb.lanes[i] = mk_lane(CLUSTER_INT, rob_tag_pack(1, i));
    }
    comb.lanes[4] = mk_lane(CLUSTER_BRANCH, rob_tag_pack(1, 4));
    comb.lanes[5] = mk_lane(CLUSTER_BRANCH, rob_tag_pack(1, 5));
    comb.lanes[6] = mk_lane(CLUSTER_FLOAT, rob_tag_pack(1, 6));
    comb.lanes[7] = mk_lane(CLUSTER_FLOAT, rob_tag_pack(1, 7));
    let r_comb = adm.borrow_mut().admit_batch(comb);
    assert_eq!(r_comb.accepted_count, 8);
    assert_eq!(r_comb.cluster_writes[CLUSTER_INT], 4);
    assert_eq!(r_comb.cluster_writes[CLUSTER_BRANCH], 2);
    assert_eq!(r_comb.cluster_writes[CLUSTER_FLOAT], 2);
    sim.tick();

    // Blocked oldest lane stops younger lanes even if younger cluster has plenty of room!
    let mut blk = IssueAdmitBatchReq::default();
    blk.count = 4;
    blk.free_slots[CLUSTER_BRANCH] = 0; // oldest lane is BRANCH with 0 free slots
    blk.lanes[0] = mk_lane(CLUSTER_BRANCH, rob_tag_pack(2, 0));
    blk.lanes[1] = mk_lane(CLUSTER_INT, rob_tag_pack(2, 1));
    blk.lanes[2] = mk_lane(CLUSTER_INT, rob_tag_pack(2, 2));
    blk.lanes[3] = mk_lane(CLUSTER_INT, rob_tag_pack(2, 3));
    assert_eq!(adm.borrow_mut().admit_batch(blk).accepted_count, 0);
}

#[test]
fn scalar_store_pair_vector_store_surplus_same_batch_producer_and_stale_wakeup() {
    let mut sim = Sim::new();
    let adm = sim.add(IssueAdmissionCL::<32>::construct(ISSUE_ADMISSION_LIMITS_REF));
    sim.elaborate().unwrap();

    // Atomic scalar store pair (2 slots) + vector store single-slot surplus return (+1 surplus).
    let mut st_req = IssueAdmitBatchReq::default();
    st_req.count = 4;
    st_req.free_slots[CLUSTER_MEM] = 5;
    st_req.lanes[0] = IssueAdmitLaneReq {
        valid: true,
        cluster: CLUSTER_MEM,
        is_scalar_store: true,
        rob_tag: rob_tag_pack(0, 0),
        ..ISSUE_ADMIT_LANE_EMPTY
    };
    st_req.lanes[1] = IssueAdmitLaneReq {
        valid: true,
        cluster: CLUSTER_MEM,
        is_vector_store: true,
        vector_store_single_slot: true,
        rob_tag: rob_tag_pack(0, 1),
        ..ISSUE_ADMIT_LANE_EMPTY
    };
    // 2 + 1 = 3 used, 2 free remaining -> scalar store at lane 2 fits atomically (total 5)!
    st_req.lanes[2] = IssueAdmitLaneReq {
        valid: true,
        cluster: CLUSTER_MEM,
        is_scalar_store: true,
        rob_tag: rob_tag_pack(0, 2),
        ..ISSUE_ADMIT_LANE_EMPTY
    };
    // Lane 3 load cannot fit (0 free).
    st_req.lanes[3] = mk_lane(CLUSTER_MEM, rob_tag_pack(0, 3));

    let st_resp = adm.borrow_mut().admit_batch(st_req);
    assert_eq!(st_resp.accepted_count, 3);
    assert_eq!(st_resp.cluster_writes[CLUSTER_MEM], 5);
    assert_eq!(st_resp.mem_surplus_returned, 1);
    assert_eq!(st_resp.lanes[0].slots_allocated, 2);
    assert_eq!(st_resp.lanes[1].slots_allocated, 1);
    assert_eq!(st_resp.lanes[2].slots_allocated, 2);
    sim.tick();

    // Same-batch producer ordering + generation-checked wakeup (stale wakeup rejected).
    let mut dep = IssueAdmitBatchReq::default();
    dep.count = 3;
    let p0_tag = rob_tag_pack(1, 0);
    let p1_tag = rob_tag_pack(1, 1);
    let c_tag = rob_tag_pack(1, 2);
    // Two producers of phys reg 40 in same batch -> consumer MUST bind to LATEST older (p1_tag)!
    dep.lanes[0] = IssueAdmitLaneReq {
        valid: true,
        cluster: CLUSTER_INT,
        rob_tag: p0_tag,
        has_dest: true,
        dest_phys: 40,
        ..ISSUE_ADMIT_LANE_EMPTY
    };
    dep.lanes[1] = IssueAdmitLaneReq {
        valid: true,
        cluster: CLUSTER_INT,
        rob_tag: p1_tag,
        has_dest: true,
        dest_phys: 40,
        ..ISSUE_ADMIT_LANE_EMPTY
    };
    dep.lanes[2] = IssueAdmitLaneReq {
        valid: true,
        cluster: CLUSTER_INT,
        rob_tag: c_tag,
        src_count: 1,
        src_phys: [40, 0, 0, 0],
        sb_src_ready: [true, true, true, true],
        ..ISSUE_ADMIT_LANE_EMPTY
    };
    let dr = adm.borrow_mut().admit_batch(dep);
    assert_eq!(dr.accepted_count, 3);
    assert!(!dr.lanes[2].src_ready[0]);
    assert_eq!(dr.lanes[2].src_prod_tag[0], p1_tag);
    sim.tick();

    // Stale wakeup with wrong ROB generation (gen 0 instead of gen 1) must be ignored!
    adm.borrow_mut().send_wakeup(GenWakeupEvent {
        valid: true,
        dest_phys: 40,
        producer_rob_tag: rob_tag_pack(0, 1),
    });
    sim.tick();
    assert_eq!(adm.borrow().perf_stale_wakeups_ignored.get(), 1);
    assert!(!adm.borrow().tracked[5].src_ready[0]);

    // Matching generation wakeup (p1_tag) wakes consumer!
    adm.borrow_mut().send_wakeup(GenWakeupEvent {
        valid: true,
        dest_phys: 40,
        producer_rob_tag: p1_tag,
    });
    sim.tick();
    assert_eq!(adm.borrow().perf_wakeups_applied.get(), 1);
    assert!(adm.borrow().tracked[5].src_ready[0]);
}
