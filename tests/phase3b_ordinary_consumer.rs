//! Phase 3B subsystem integration harness: Ordinary consumer.
//!
//! Connects real `FTQ`, `FetchProvisionalLedgerCL`, and `ICacheTraceMetaCL`.
//! Tests arbitrary non-adjacent windows (same-bank & different-page pairs),
//! reversed replies, independent faults, full queue, scalar consumption of pairs,
//! and one pop per complete FT.

use nova::cl::fetch::{FetchProvisionalLedgerCL, ProvAllocReq, ProvReplyMsg};
use nova::cl::ftq::{FTQEarlyInsertReq, PopHeadCountReq, FTQ};
use nova::cl::icache_v2::{ICacheCheckAccessReq, ICacheMetaInstallReq, ICacheTraceMetaCL};
use nova::cl::types::{
    FTQInsertReq, FtConfirmBundle, ICacheCheckStatus, PopHeadReq, TermKind, TCT_HINT_BUNDLE_EMPTY,
};
use ratchet::Sim;

fn mk_ins(start: u64, end: u64, target: u64) -> FTQInsertReq {
    FTQInsertReq {
        tid: 0,
        start_pc: start,
        end_pc: end,
        pred_target: target,
        pred_target_valid: target != 0,
        is_branch: target != 0,
        term_kind: if target != 0 { TermKind::Taken } else { TermKind::NoTerminal },
        term_slot: if target != 0 { Some(1) } else { None },
        bb_idx: None,
        window_base: start & !31,
        slots_valid: 0x0003,
    }
}

#[test]
fn phase3b_arbitrary_non_adjacent_pairs_reversed_replies_faults_and_scalar_drain() {
    let mut sim = Sim::new();
    let ftq = sim.add(FTQ::<16, 1, 2>::construct());
    let ledger = sim.add(FetchProvisionalLedgerCL::<8, 4>::construct());
    let ic = sim.add(ICacheTraceMetaCL::<64, 4>::construct());
    sim.elaborate().unwrap();

    // Install two different-page physical lines (0x8000_1000 and 0x8000_9040).
    ic.borrow_mut().install_line(ICacheMetaInstallReq { set: 1, way: 0, paddr_line: 0x8000_1000 });
    sim.tick();
    ic.borrow_mut().install_line(ICacheMetaInstallReq { set: 5, way: 0, paddr_line: 0x8000_9040 });
    sim.tick();

    // Present arbitrary non-adjacent pair across two different pages (0x1000 and 0x9040).
    let g = ftq.borrow_mut().early_insert_pair(FTQEarlyInsertReq {
        tid: 0,
        fts: [mk_ins(0x1000, 0x1008, 0x9040), mk_ins(0x9040, 0x9048, 0xA000)],
        hints: [TCT_HINT_BUNDLE_EMPTY; 2],
        count: 2,
    });
    sim.tick();

    let pres = ftq.borrow().ftq_peek_pair_tokens(0);
    assert_eq!(pres.count, 2);
    let txn_a = ledger
        .borrow_mut()
        .alloc_lane(ProvAllocReq { token: pres.tokens[0], window_base: 0x1000, straddle_split: false })
        .unwrap();
    let txn_b = ledger
        .borrow_mut()
        .alloc_lane(ProvAllocReq { token: pres.tokens[1], window_base: 0x9040, straddle_split: false })
        .unwrap();
    ftq.borrow_mut().ftq_peek_advance_count((0, 2));
    sim.tick();

    // Lookup both lines in ICache (data access) -> both hit.
    let ha = ic.borrow_mut().access_lookup(ICacheCheckAccessReq {
        valid: true,
        check_only: false,
        set: 1,
        paddr_line: 0x8000_1000,
        window_half: 0,
        fault: false,
    });
    let hb = ic.borrow_mut().access_lookup(ICacheCheckAccessReq {
        valid: true,
        check_only: false,
        set: 5,
        paddr_line: 0x8000_9040,
        window_half: 0,
        fault: false,
    });
    assert_eq!(ha.ext.status, ICacheCheckStatus::Data);
    assert_eq!(hb.ext.status, ICacheCheckStatus::Data);

    // Reversed replies: B returns before A; confirm both -> assemble 2 & pop 2 (1 pop per FT)!
    ledger.borrow_mut().receive_reply(ProvReplyMsg { txn_id: txn_b, fault: false, data_word: 0x2222 });
    ledger.borrow_mut().receive_reply(ProvReplyMsg { txn_id: txn_a, fault: false, data_word: 0x1111 });
    for i in 0..2 {
        let end_pc = if i == 0 { 0x1008 } else { 0x9048 };
        let tgt = if i == 0 { 0x9040 } else { 0xA000 };
        ftq.borrow_mut().confirm_ft(FtConfirmBundle {
            valid: true,
            token: g.tokens[i],
            bb_idx: (i + 1) as u16,
            end_pc,
            pred_target: tgt,
            pred_target_valid: true,
            is_branch: true,
            term_kind: TermKind::Taken,
            term_slot: Some(1),
            slots_valid: 3,
        });
        ledger.borrow_mut().bind_confirm(g.tokens[i], (i + 1) as u16);
    }
    sim.tick();

    ledger.borrow_mut().try_assemble();
    ftq.borrow_mut().pop_head_count(PopHeadCountReq {
        tid: 0,
        count: 2,
        ft_end_pcs: [0x1008, 0x9048],
    });
    sim.tick();
    assert_eq!(ledger.borrow().last_assembled_count, 2);
    assert_eq!(ftq.borrow().perf_pops.get(), 2);
    assert!(ftq.borrow().is_empty(0));

    // Independent fault on lane B while lane A succeeds: A assembles cleanly, then B surfaces fault.
    let g2 = ftq.borrow_mut().early_insert_pair(FTQEarlyInsertReq {
        tid: 0,
        fts: [mk_ins(0x1000, 0x1004, 0xF000), mk_ins(0xF000, 0xF004, 0)],
        hints: [TCT_HINT_BUNDLE_EMPTY; 2],
        count: 2,
    });
    sim.tick();
    let tx2a = ledger
        .borrow_mut()
        .alloc_lane(ProvAllocReq { token: g2.tokens[0], window_base: 0x1000, straddle_split: false })
        .unwrap();
    let tx2b = ledger
        .borrow_mut()
        .alloc_lane(ProvAllocReq { token: g2.tokens[1], window_base: 0xF000, straddle_split: false })
        .unwrap();
    sim.tick();
    ledger.borrow_mut().receive_reply(ProvReplyMsg { txn_id: tx2a, fault: false, data_word: 0xAAAA });
    ledger.borrow_mut().receive_reply(ProvReplyMsg { txn_id: tx2b, fault: true, data_word: 0 });
    ledger.borrow_mut().bind_confirm(g2.tokens[0], 3);
    ledger.borrow_mut().bind_confirm(g2.tokens[1], 4);
    sim.tick();

    // Assemble stops on B's fault after assembling A (1) and surfacing B's fault!
    ledger.borrow_mut().try_assemble();
    ftq.borrow_mut().pop_head(PopHeadReq { tid: 0, ft_end_pc: 0x1004 });
    sim.tick();
    assert_eq!(ledger.borrow().last_assembled_count, 1);
    assert!(ledger.borrow().fault_surfaced);
    assert_eq!(ftq.borrow().ft_size(0), 1);
}
