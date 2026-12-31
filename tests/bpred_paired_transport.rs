//! Phase 1E standalone acceptance tests for `PairedTransportCL` (BPredUnitv2 §§2, 4.6a, 6.6a).

use nova::cl::bpred_unit_v2::transport::{
    PairedLaneTransport, PairedTransportCL, PairedTransportGroup, TransportCancelReq,
    TransportDrainReq, TransportStageReply, PAIRED_LANE_TRANSPORT_EMPTY,
};
use nova::cl::types::FtToken;
use ratchet::Sim;

fn tok(slot: u8, off: u8, gen: u8) -> FtToken {
    FtToken { valid: true, tid: 0, slot, offset: off, gen }
}

fn mk_lane(token: FtToken, start_pc: u64, ghr: u64) -> PairedLaneTransport {
    PairedLaneTransport {
        valid: true,
        drained: false,
        token,
        start_pc,
        window_base: start_pc & !31,
        pre_ft_ghr: ghr,
        ..PAIRED_LANE_TRANSPORT_EMPTY
    }
}

#[test]
fn stall_full_pipe_drain_a_keep_b_recycle_after_b_and_cancel_with_late_producer() {
    let mut sim = Sim::new();
    let tr = sim.add(PairedTransportCL::<1, 5, 10>::construct());
    sim.elaborate().unwrap();

    // Fill all 5 groups (10 windows).
    for g in 0u8..5 {
        let base = 0x1000 + (g as u64) * 0x100;
        let grp = PairedTransportGroup {
            valid: true,
            tid: 0,
            age: 0,
            count: 2,
            lanes: [
                mk_lane(tok(g, 0, 1), base, g as u64),
                mk_lane(tok(g, 1, 1), base + 0x20, ((g as u64) << 1) | 1),
            ],
        };
        assert!(tr.borrow_mut().admit_group(grp));
        sim.tick();
    }
    assert_eq!(tr.borrow().group_count[0], 5);
    assert_eq!(tr.borrow().window_count[0], 10);
    assert!(!tr.borrow().can_admit(0, 1), "full pipe must stall admission");

    // Drain lane A alone from head group 0 -> window_count drops 10->9, group_count STAYS 5 (B retained)!
    tr.borrow_mut().drain_head_lanes(TransportDrainReq { tid: 0, count: 1 });
    sim.tick();
    assert_eq!(tr.borrow().window_count[0], 9);
    assert_eq!(tr.borrow().group_count[0], 5, "group slot must not recycle while B is held");
    let hg = tr.borrow().head_group(0).unwrap();
    assert!(hg.lanes[0].drained && !hg.lanes[1].drained);
    assert!(!tr.borrow().can_admit(0, 1), "group_count still 5 -> still stalled");

    // Drain lane B -> group 0 recycles! group_count drops 5->4, window_count 9->8.
    tr.borrow_mut().drain_head_lanes(TransportDrainReq { tid: 0, count: 1 });
    sim.tick();
    assert_eq!(tr.borrow().group_count[0], 4);
    assert_eq!(tr.borrow().window_count[0], 8);
    assert!(tr.borrow().can_admit(0, 2));

    // Cancel suffix after group 1 lane A (non-inclusive override on tok(1,0,1)):
    // removes group 1 lane B + groups 2, 3, 4 (7 windows) -> leaves only group 1 lane A (1 group, 1 window).
    tr.borrow_mut().cancel_suffix(TransportCancelReq {
        valid: true,
        tid: 0,
        token: tok(1, 0, 1),
        inclusive: false,
    });
    sim.tick();
    assert_eq!(tr.borrow().group_count[0], 1);
    assert_eq!(tr.borrow().window_count[0], 1);

    // Late producer sends a reply for cancelled tok(2, 0, 1) and a live reply for tok(1, 0, 1).
    tr.borrow_mut().apply_stage_reply(TransportStageReply {
        valid: true,
        token: tok(2, 0, 1),
        stage: 3,
        evidence_mask: 0xFFFF,
    });
    tr.borrow_mut().apply_stage_reply(TransportStageReply {
        valid: true,
        token: tok(1, 0, 1),
        stage: 4,
        evidence_mask: 0x00FF,
    });
    sim.tick();
    assert_eq!(tr.borrow().perf_stale_replies_ignored.get(), 1);
    let hg2 = tr.borrow().head_group(0).unwrap();
    assert!(hg2.lanes[0].result_valid && hg2.lanes[0].result_stage == 4);
    assert_eq!(hg2.lanes[0].evidence_mask, 0x00FF);
}
