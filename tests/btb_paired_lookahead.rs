//! Phase 1B standalone acceptance tests for `LookaheadPairedBtbCL` (BTBv2 §§2, 4.2a–4.4).

use nova::cl::btb_v2::{
    BtbRefillEntry, LookaheadPairedBtbCL, PairedBtbLearnReq, PairedBtbLookupReq,
};
use nova::cl::pair_predict::{PairDescriptor, PAIR_DESCRIPTOR_EMPTY};
use nova::cl::types::BTB_OWNER_REF_EMPTY;
use ratchet::Sim;

fn mk_desc(a_start: u64, a_target: u64, mask: u16) -> PairDescriptor {
    PairDescriptor {
        valid: true,
        tid: 0,
        owner: BTB_OWNER_REF_EMPTY,
        expected_a_start: a_start,
        expected_a_target: a_target,
        a_member_mask: mask,
        b_start: a_target,
        b_taken_target: a_target + 0x100,
        b_taken_target_valid: true,
        b_nontaken_tail_complete: true,
        group_inst_count: 4,
        ..PAIR_DESCRIPTOR_EMPTY
    }
}

#[test]
fn consecutive_pair_hits_stall_hold_stale_owner_split_prefix_and_refill_backpressure() {
    let mut sim = Sim::new();
    let btb = sim.add(LookaheadPairedBtbCL::<64, 2>::construct());
    sim.elaborate().unwrap();

    // Learn pair 1 from leader 0x0800 -> A=0x1000 -> B=0x20a0 (disjoint bit 5).
    btb.borrow_mut().learn_descriptor(PairedBtbLearnReq {
        valid: true,
        leader_pc: 0x0800,
        expected_owner: BTB_OWNER_REF_EMPTY,
        desc: mk_desc(0x1000, 0x20a0, 0x0002),
    });
    sim.tick();

    // Stage candidate from leader 0x0800.
    btb.borrow_mut().read_leader_for_next(0x0800);
    sim.tick();
    assert!(btb.borrow().reg_candidate_valid);
    let owner1 = btb.borrow().reg_candidate.owner;

    // Hold candidate across a stall cycle (no new read_leader_for_next) -> still valid & hits!
    sim.tick();
    let h1 = btb.borrow_mut().check_candidate(PairedBtbLookupReq {
        valid: true,
        tid: 0,
        a_start: 0x1000,
        a_target: 0x20a0,
        a_member_mask: 0x0002,
        is_split: false,
    });
    assert!(h1.candidate_hit && h1.desc.b_start == 0x20a0);

    // Wrong A prefix mask => miss.
    assert!(!btb.borrow_mut().check_candidate(PairedBtbLookupReq {
        valid: true,
        tid: 0,
        a_start: 0x1000,
        a_target: 0x20a0,
        a_member_mask: 0x0006,
        is_split: false,
    }).candidate_hit);

    // Split instruction => rejected.
    assert!(!btb.borrow_mut().check_candidate(PairedBtbLookupReq {
        valid: true,
        tid: 0,
        a_start: 0x1000,
        a_target: 0x20a0,
        a_member_mask: 0x0002,
        is_split: true,
    }).candidate_hit);

    // Evict owner -> invalidates registered candidate and rejects delayed stale-owner learn!
    btb.borrow_mut().evict_owner(owner1.set as usize, owner1.way as usize);
    sim.tick();
    assert!(!btb.borrow().reg_candidate_valid);

    btb.borrow_mut().learn_descriptor(PairedBtbLearnReq {
        valid: true,
        leader_pc: 0x0800,
        expected_owner: owner1, // stale generation!
        desc: mk_desc(0x1000, 0x20a0, 0x0002),
    });
    sim.tick();
    assert_eq!(btb.borrow().perf_stale_owner_rejects.get(), 1);

    // Same-bank B (0x1000 vs 0x2080, both bit 5 = 0) => same_bank_rejected = true.
    btb.borrow_mut().learn_descriptor(PairedBtbLearnReq {
        valid: true,
        leader_pc: 0x0900,
        expected_owner: BTB_OWNER_REF_EMPTY,
        desc: mk_desc(0x1000, 0x2080, 0x0002),
    });
    sim.tick();
    btb.borrow_mut().read_leader_for_next(0x0900);
    sim.tick();
    let sb = btb.borrow_mut().check_candidate(PairedBtbLookupReq {
        valid: true,
        tid: 0,
        a_start: 0x1000,
        a_target: 0x2080,
        a_member_mask: 0x0002,
        is_split: false,
    });
    assert!(!sb.candidate_hit && sb.same_bank_rejected);

    // Backpressure dual refills without loss (depth 4: push 2+2=4, 5th returns false, drain 2 -> push succeeds).
    assert!(btb.borrow_mut().push_refill(BtbRefillEntry { valid: true, window_base: 0x1000, bank: 0 }));
    assert!(btb.borrow_mut().push_refill(BtbRefillEntry { valid: true, window_base: 0x2020, bank: 1 }));
    sim.tick();
    assert!(btb.borrow_mut().push_refill(BtbRefillEntry { valid: true, window_base: 0x3000, bank: 0 }));
    assert!(btb.borrow_mut().push_refill(BtbRefillEntry { valid: true, window_base: 0x4020, bank: 1 }));
    sim.tick();
    assert_eq!(btb.borrow().refill_count, 4);
    assert!(!btb.borrow_mut().push_refill(BtbRefillEntry { valid: true, window_base: 0x5000, bank: 0 }));
    btb.borrow_mut().drain_refills(2);
    sim.tick();
    assert_eq!(btb.borrow().refill_count, 2);
    assert!(btb.borrow_mut().push_refill(BtbRefillEntry { valid: true, window_base: 0x5000, bank: 0 }));
}
