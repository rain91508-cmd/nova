//! DCache spec slice D verification: PTE A/D CAS snoop atomicity
//! (PL2 spec 3.6 + 5.4 PTE-update race) and composed paired MMU
//! lane interface readiness (ADR-0005 DirectDtlb Hit/Fault/
//! FastMiss). UVM-style: directed scenarios, exactly-once
//! counters, op coverage closure asserted at the end.

use nova::cl::direct_dtlb_lane::*;
use nova::cl::pl2_chi::*;
use nova::cl::types::{
    DirectDtlbReq, FaultInfo, TranslateResult, DIRECT_DTLB_FAST_MISS, DIRECT_DTLB_FAULT,
    DIRECT_DTLB_HIT, FAULT_NONE, MEM_TYPE_CACHEABLE, MEM_TYPE_NC,
};

type Dut = Pl2Chi<4, 2, 16, 4, 3>;

fn key(addr: u64) -> LineKey {
    LineKey::from_pa(0, addr)
}

fn snoop(op: SnoopOp, addr: u64, txn: u16) -> SnoopReq {
    SnoopReq {
        src_node: 7,
        snoop_txn: txn,
        op,
        key: key(addr),
        ret_to_src: true,
        fwd: None,
        prefer_unique_grant: false,
        do_not_go_to_sd: false,
        prerequisite_drain_pending: false,
    }
}

/// Drive a snoop to completion (acks + finalize with sink).
fn complete_snoop(dut: &mut Dut, plan: SnoopPlan) {
    if plan.backinv_i {
        dut.ack_snoop_backinv(plan.slot, L1Kind::Instruction)
            .unwrap();
    }
    if plan.backinv_d {
        dut.ack_snoop_backinv(plan.slot, L1Kind::Data).unwrap();
    }
    if plan.release_event {
        dut.ack_release_event(plan.slot).unwrap();
    }
    dut.finalize_snoop(plan.slot, true).unwrap();
}

const PTE_ADDR: u64 = 0x1_0040; // line 0x1_0000, offset 0x40
const PTE: u64 = 0x0000_0000_0008_001F; // V|R|W|X|U, A/D clear (bits 6,7 = 0)

fn cas_req(id: usize) -> PteCasReq {
    PteCasReq {
        id,
        paddr: PTE_ADDR,
        expected_pte: PTE,
        new_pte: PTE | 0xC0,
    }
}

#[test]
fn cas_success_mismatch_and_faults() {
    let mut dut = Dut::new();
    dut.dir
        .install(key(PTE_ADDR), CohState::UniqueClean)
        .unwrap();
    // Success: compare+write one step, line becomes UniqueDirty.
    let s = dut.cas_submit(0, cas_req(1)).unwrap();
    dut.cas_grant_unique(s).unwrap();
    assert_eq!(dut.cas_state(s).unwrap(), PteCasState::Excluded);
    assert_eq!(
        dut.cas_atomic_step(s, PTE).unwrap(),
        PteCasOutcome::Success {
            new_pte: PTE | 0xC0
        }
    );
    assert_eq!(dut.dir.resident_state(key(PTE_ADDR)), CohState::UniqueDirty);
    assert_eq!(
        dut.cas_retire(s).unwrap(),
        PteCasOutcome::Success {
            new_pte: PTE | 0xC0
        }
    );
    assert_eq!(dut.cas_retire(s), Err(ChiError::UnknownCas), "exactly once");

    // Mismatch: success=0/fault=0, no write, state unchanged.
    let s = dut.cas_submit(0, cas_req(2)).unwrap();
    dut.cas_grant_unique(s).unwrap();
    assert_eq!(
        dut.cas_atomic_step(s, PTE | 0x40).unwrap(),
        PteCasOutcome::Mismatch
    );
    dut.cas_retire(s).unwrap();

    // Non-A/D change and unaligned: immediate Fault, no grant needed.
    let bad = PteCasReq {
        new_pte: PTE | 0xC0 | 0x100,
        ..cas_req(3)
    };
    let s = dut.cas_submit(0, bad).unwrap();
    assert_eq!(dut.cas_retire(s).unwrap(), PteCasOutcome::Fault);
    let unaligned = PteCasReq {
        paddr: PTE_ADDR + 4,
        ..cas_req(4)
    };
    let s = dut.cas_submit(0, unaligned).unwrap();
    assert_eq!(dut.cas_retire(s).unwrap(), PteCasOutcome::Fault);

    // Queue depth 2, one engine: third refused; second not head.
    let a = dut.cas_submit(0, cas_req(5)).unwrap();
    let b = dut.cas_submit(0, cas_req(6)).unwrap();
    assert_eq!(dut.cas_submit(0, cas_req(7)), Err(ChiError::CasQueueFull));
    assert_eq!(dut.cas_grant_unique(b), Err(ChiError::CasNotHead));
    dut.cas_grant_unique(a).unwrap();
    dut.cas_atomic_step(a, PTE).unwrap();
    dut.cas_retire(a).unwrap();
    dut.cas_grant_unique(b).unwrap();
    dut.cas_atomic_step(b, PTE).unwrap();
    dut.cas_retire(b).unwrap();
}

#[test]
fn cas_snoop_before_atomic_point_forces_restart() {
    let mut dut = Dut::new();
    dut.dir
        .install(key(PTE_ADDR), CohState::UniqueDirty)
        .unwrap();
    dut.dir.mark_fill(key(PTE_ADDR), L1Kind::Data).unwrap();
    let s = dut.cas_submit(0, cas_req(1)).unwrap();
    // Snoop while acquiring (no exclusion held): proceeds,
    // restart-marks the CAS. Grant refused while snoop live.
    let plan = dut
        .begin_snoop(snoop(SnoopOp::Unique, PTE_ADDR, 1))
        .unwrap();
    assert!(dut.cas_restart_pending(s).unwrap());
    assert_eq!(dut.cas_grant_unique(s), Err(ChiError::CasSnoopLive));
    assert_eq!(dut.cas_atomic_step(s, PTE), Err(ChiError::CasNotExcluded));
    complete_snoop(&mut dut, plan);
    assert_eq!(dut.dir.resident_state(key(PTE_ADDR)), CohState::Invalid);
    // No Unique permission: grant refused until re-acquired.
    assert_eq!(dut.cas_grant_unique(s), Err(ChiError::CasNoUnique));
    // Re-acquire; fresh PTE changed under the snoop (A set by the
    // other hart): compare against fresh data -> Mismatch, the
    // stale expected value must not be written over it.
    dut.dir
        .install(key(PTE_ADDR), CohState::UniqueClean)
        .unwrap();
    dut.cas_grant_unique(s).unwrap();
    assert!(!dut.cas_restart_pending(s).unwrap());
    assert_eq!(
        dut.cas_atomic_step(s, PTE | 0x40).unwrap(),
        PteCasOutcome::Mismatch
    );
    dut.cas_retire(s).unwrap();
    assert_eq!(dut.cas_restarts, 1);

    // Restart then success when fresh PTE still equals expected.
    let s = dut.cas_submit(0, cas_req(2)).unwrap();
    let plan = dut
        .begin_snoop(snoop(SnoopOp::Shared, PTE_ADDR, 2))
        .unwrap();
    assert!(dut.cas_restart_pending(s).unwrap(), "downgrade restarts");
    complete_snoop(&mut dut, plan);
    dut.dir
        .install(key(PTE_ADDR), CohState::UniqueClean)
        .unwrap();
    dut.cas_grant_unique(s).unwrap();
    assert_eq!(
        dut.cas_atomic_step(s, PTE).unwrap(),
        PteCasOutcome::Success {
            new_pte: PTE | 0xC0
        }
    );
    dut.cas_retire(s).unwrap();
}

#[test]
fn cas_snoop_during_exclusion_deferred_then_sees_write() {
    let mut dut = Dut::new();
    dut.dir
        .install(key(PTE_ADDR), CohState::UniqueClean)
        .unwrap();
    let s = dut.cas_submit(0, cas_req(1)).unwrap();
    dut.cas_grant_unique(s).unwrap();
    // Snoop inside the exclusion: deferred, consumes no slot,
    // issues no release event.
    let events_before = dut.release_events_issued;
    assert_eq!(
        dut.begin_snoop(snoop(SnoopOp::Unique, PTE_ADDR, 1)),
        Err(ChiError::CasExcluded)
    );
    assert_eq!(dut.release_events_issued, events_before);
    assert_eq!(dut.snoop_intake_credit(), 4, "no slot consumed");
    // Atomic step completes; retried snoop orders after the
    // write and data selection patches a stale supplied word.
    dut.cas_atomic_step(s, PTE).unwrap();
    dut.cas_retire(s).unwrap();
    let plan = dut
        .begin_snoop(snoop(SnoopOp::Unique, PTE_ADDR, 1))
        .unwrap();
    assert_eq!(
        dut.snoop_pte_word(plan.slot, PTE_ADDR, PTE).unwrap(),
        PTE | 0xC0,
        "completed write precedes snoop data selection"
    );
    // Other offsets / lines are not patched.
    assert_eq!(
        dut.snoop_pte_word(plan.slot, PTE_ADDR + 8, 0x1234).unwrap(),
        0x1234
    );
    complete_snoop(&mut dut, plan);
    assert_eq!(dut.cas_snoops_deferred, 1);
}

#[test]
fn cas_non_restarting_snoops_and_other_lines() {
    let mut dut = Dut::new();
    dut.dir
        .install(key(PTE_ADDR), CohState::UniqueDirty)
        .unwrap();
    let s = dut.cas_submit(0, cas_req(1)).unwrap();
    // Query and stash-decline leave permission untouched.
    for (op, txn) in [(SnoopOp::Query, 1), (SnoopOp::StashUnique, 2)] {
        let plan = dut.begin_snoop(snoop(op, PTE_ADDR, txn)).unwrap();
        assert!(
            !dut.cas_restart_pending(s).unwrap(),
            "{op:?} must not restart"
        );
        complete_snoop(&mut dut, plan);
    }
    // SnpOnce retaining Unique (dirty responsibility transfers,
    // data unchanged) does not restart.
    let plan = dut.begin_snoop(snoop(SnoopOp::Once, PTE_ADDR, 3)).unwrap();
    assert!(!dut.cas_restart_pending(s).unwrap());
    complete_snoop(&mut dut, plan);
    // Snoop on another line does not restart.
    dut.dir
        .install(key(0x2_0000), CohState::UniqueDirty)
        .unwrap();
    let plan = dut
        .begin_snoop(snoop(SnoopOp::Unique, 0x2_0000, 4))
        .unwrap();
    assert!(!dut.cas_restart_pending(s).unwrap());
    complete_snoop(&mut dut, plan);
    assert_eq!(dut.cas_restarts, 0);
    // CAS still completes against the untouched PTE.
    dut.cas_grant_unique(s).unwrap();
    assert_eq!(
        dut.cas_atomic_step(s, PTE).unwrap(),
        PteCasOutcome::Success {
            new_pte: PTE | 0xC0
        }
    );
    dut.cas_retire(s).unwrap();
}

// ------------------------------------------------------------ MMU lane

fn direct_req(lane: usize, vaddr: u64) -> DirectDtlbReq {
    DirectDtlbReq {
        lane,
        tid: 0,
        idx: lane,
        is_frag1: false,
        cflow_hint: 10 + lane,
        vaddr,
        size: 8,
        force_virt: false,
        load_execute: false,
    }
}

fn ctx() -> DirectDtlbContext {
    DirectDtlbContext {
        cur_priv: 1,
        satp: 0x8000_0000_0000_1234,
        epoch: 9,
        ..Default::default()
    }
}

fn result(tag: usize, paddr: u64, fault_code: u64) -> TranslateResult {
    TranslateResult {
        tag,
        paddr,
        fault: if fault_code == 0 {
            FAULT_NONE
        } else {
            FaultInfo {
                fault_valid: true,
                fault_code,
                fault_addr: 0x4000,
                fault_addr2: 0,
                fault_inst: 0,
            }
        },
        l1_hit: false,
        l1_data: 0,
        memory_type: MEM_TYPE_CACHEABLE,
        epoch: 9,
        tlb_hint: 0,
    }
}

#[test]
fn direct_lane_hit_fault_fastmiss_late() {
    let mut lane = DirectDtlbLane::<3>::new();
    assert!(lane.ready());
    // Context rides into the MMU request; key fields echo.
    let treq = lane.accept(direct_req(0, 0x4000), ctx()).unwrap();
    assert_eq!(treq.satp, ctx().satp);
    assert_eq!(treq.cur_priv, 1);
    assert_eq!(treq.epoch, 9);
    assert_eq!(treq.cmd, 0, "load class");
    let resp = lane.on_result(result(treq.tag, 0x8_4000, 0)).unwrap();
    assert_eq!(resp.outcome, DIRECT_DTLB_HIT);
    assert_eq!(resp.paddr, 0x8_4000);
    assert_eq!(resp.cflow_hint, 10);
    assert_eq!(lane.live(), 0);
    // Duplicate result dropped and counted.
    assert!(lane.on_result(result(treq.tag, 0x8_4000, 0)).is_none());
    assert_eq!(lane.stale_dropped, 1);

    // Fast fault.
    let treq = lane.accept(direct_req(1, 0x4000), ctx()).unwrap();
    let resp = lane.on_result(result(treq.tag, 0, 13)).unwrap();
    assert_eq!(resp.outcome, DIRECT_DTLB_FAULT);
    assert_eq!(resp.fault.fault_code, 13);
    assert_eq!(resp.paddr, 0);

    // FastMiss at deadline exactly once; slot stays live; late
    // walk hit is the final outcome and frees the slot.
    let treq = lane.accept(direct_req(2, 0x5000), ctx()).unwrap();
    let out = lane.deadline();
    let miss = out.iter().flatten().next().unwrap();
    assert_eq!(miss.outcome, DIRECT_DTLB_FAST_MISS);
    assert_eq!(miss.cflow_hint, 12);
    assert!(
        lane.deadline().iter().all(|o| o.is_none()),
        "FastMiss exactly once"
    );
    assert_eq!(lane.live(), 1, "echo stays live after FastMiss");
    let resp = lane.on_result(result(treq.tag, 0x9_5000, 0)).unwrap();
    assert_eq!(resp.outcome, DIRECT_DTLB_HIT);
    assert_eq!(lane.live(), 0);
    assert_eq!(lane.fast_misses, 1);
    assert_eq!(lane.late_results, 1);

    // FastMiss then late fault; NC memory type preserved.
    let treq = lane.accept(direct_req(0, 0x6000), ctx()).unwrap();
    lane.deadline();
    let mut r = result(treq.tag, 0, 5);
    r.memory_type = MEM_TYPE_NC;
    let resp = lane.on_result(r).unwrap();
    assert_eq!(resp.outcome, DIRECT_DTLB_FAULT);
    assert_eq!(resp.memory_type, MEM_TYPE_NC);
}

#[test]
fn direct_lane_capacity_and_stale_generation() {
    let mut lane = DirectDtlbLane::<3>::new();
    let mut tags = Vec::new();
    for i in 0..3 {
        tags.push(
            lane.accept(direct_req(i, 0x4000 + (i as u64) * 0x1000), ctx())
                .unwrap()
                .tag,
        );
    }
    assert!(!lane.ready(), "joint acceptance must refuse when full");
    assert_eq!(
        lane.accept(direct_req(0, 0x7000), ctx()),
        Err(DirectLaneError::NotReady)
    );
    // Mixed outcomes in one group: hit, FastMiss, hit.
    assert_eq!(
        lane.on_result(result(tags[0], 0x1_4000, 0))
            .unwrap()
            .outcome,
        DIRECT_DTLB_HIT
    );
    assert_eq!(
        lane.on_result(result(tags[2], 0x1_6000, 0))
            .unwrap()
            .outcome,
        DIRECT_DTLB_HIT
    );
    let out = lane.deadline();
    assert_eq!(out.iter().flatten().count(), 1);
    // Slot reuse: stale tag for the freed slot cannot deliver.
    let treq = lane.accept(direct_req(0, 0x8000), ctx()).unwrap();
    assert!(lane.on_result(result(tags[0], 0xDEAD, 0)).is_none());
    assert_eq!(
        lane.on_result(result(treq.tag, 0x1_8000, 0)).unwrap().paddr,
        0x1_8000
    );
    // Late result for the missed lane still lands.
    assert_eq!(
        lane.on_result(result(tags[1], 0x1_5000, 0))
            .unwrap()
            .outcome,
        DIRECT_DTLB_HIT
    );
    assert_eq!(lane.live(), 0);
    assert_eq!(lane.accepted, 4, "refused accept creates no obligation");
}
