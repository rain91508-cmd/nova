//! Phase 1I standalone acceptance tests for `FetchProvisionalLedgerCL` (Fetch §§3–5, 4.2a).

use nova::cl::fetch::{FetchProvisionalLedgerCL, ProvAllocReq, ProvReplyMsg};
use nova::cl::types::FtToken;
use ratchet::Sim;

fn tok(slot: u8, off: u8, gen: u8) -> FtToken {
    FtToken { valid: true, tid: 0, slot, offset: off, gen }
}

#[test]
fn reversed_replies_no_assembly_before_confirm_override_reuse_and_stale_fault_drop() {
    let mut sim = Sim::new();
    let fl = sim.add(FetchProvisionalLedgerCL::<8, 4>::construct());
    sim.elaborate().unwrap();

    // Allocate A and B in one cycle.
    let ta = tok(0, 0, 1);
    let tb = tok(0, 1, 1);
    let txn_a = fl.borrow_mut().alloc_lane(ProvAllocReq { token: ta, window_base: 0x1000, straddle_split: false }).unwrap();
    let txn_b = fl.borrow_mut().alloc_lane(ProvAllocReq { token: tb, window_base: 0x20a0, straddle_split: false }).unwrap();
    sim.tick();

    // Reversed replies: B arrives before A, both unconfirmed -> try_assemble MUST assemble 0!
    fl.borrow_mut().receive_reply(ProvReplyMsg { txn_id: txn_b, fault: false, data_word: 0xBBBB });
    fl.borrow_mut().receive_reply(ProvReplyMsg { txn_id: txn_a, fault: false, data_word: 0xAAAA });
    sim.tick();

    fl.borrow_mut().try_assemble();
    sim.tick();
    assert_eq!(fl.borrow().last_assembled_count, 0, "no assembly before confirmation");

    // Override A with same window_base -> reuses buffered bytes!
    fl.borrow_mut().apply_override(ta, 0x1000);
    sim.tick();
    assert_eq!(fl.borrow().perf_reused_bytes_on_override.get(), 1);

    // Confirm A alone -> assembles 1 (A), leaves B unconfirmed.
    fl.borrow_mut().bind_confirm(ta, 7);
    sim.tick();
    fl.borrow_mut().try_assemble();
    sim.tick();
    assert_eq!(fl.borrow().last_assembled_count, 1);

    // Allocate C (sent, no reply yet), then cancel suffix from C (inclusive) -> Discarded.
    let tc = tok(1, 0, 1);
    let txn_c = fl.borrow_mut().alloc_lane(ProvAllocReq { token: tc, window_base: 0x3000, straddle_split: false }).unwrap();
    sim.tick();
    fl.borrow_mut().cancel_suffix(tc, true);
    sim.tick();

    // Late fault arrives for discarded C -> dropped silently, never surfaces fault!
    fl.borrow_mut().receive_reply(ProvReplyMsg { txn_id: txn_c, fault: true, data_word: 0 });
    sim.tick();
    assert_eq!(fl.borrow().perf_stale_faults_dropped.get(), 1);
    assert!(!fl.borrow().fault_surfaced);

    // Confirm B and assemble it cleanly.
    fl.borrow_mut().bind_confirm(tb, 8);
    sim.tick();
    fl.borrow_mut().try_assemble();
    sim.tick();
    assert_eq!(fl.borrow().last_assembled_count, 1);
}
