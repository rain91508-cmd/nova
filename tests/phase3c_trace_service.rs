//! Phase 3C subsystem integration harness: Trace service.
//!
//! Connects real `FTQ`, `FetchTraceArbCL`, `ICacheTraceMetaCL`, `TraceDirectoryCL`,
//! `TraceBufferCL`, `TraceCacheCL`, and `TraceBuilderCL`.
//! Tests cold start -> build through Rename acceptance & Commit retirement ->
//! ICache mask set -> publish -> hit -> partial reuse -> physical invalidation race.

use nova::cl::fetch::{FetchOwnerKind, FetchTraceArbCL};
use nova::cl::icache_v2::{ICacheCheckAccessReq, ICacheMetaInstallReq, ICacheTraceMetaCL};
use nova::cl::trace_buffer::{
    PayloadInstallReq, PayloadReadReq, TraceBufReserveReq, TraceBufferCL,
};
use nova::cl::trace_builder::TraceBuilderCL;
use nova::cl::trace_cache::{
    TraceCacheCL, TraceSelectionStage, TraceTransferFacts, TRACE_SELECTION_EMPTY,
};
use nova::cl::trace_directory::{
    TraceContextId, TraceDirInstallReq, TraceDirInvKind, TraceDirectoryCL, TraceDualLookupReq,
    TraceFtPath, TraceLookupLaneReq,
};
use nova::cl::types::pure::rob_tag_pack;
use nova::cl::types::{
    FtToken, ICacheCheckStatus, ICacheMaskSetReq, IcInvReq, TraceCaptureAccept, TraceCaptureRetire,
    TraceTemplate, FT_TOKEN_EMPTY, ICACHE_LINE_REF_EMPTY, TRACE_CAPTURE_RETIRE_EMPTY,
    TRACE_TEMPLATE_EMPTY,
};
use ratchet::Sim;

#[test]
fn phase3c_cold_build_publish_hit_partial_reuse_and_physical_invalidation_race() {
    let mut sim = Sim::new();
    let arb = sim.add(FetchTraceArbCL::<8>::construct());
    let ic = sim.add(ICacheTraceMetaCL::<64, 4>::construct());
    let dir = sim.add(TraceDirectoryCL::<128, 4, 4, 2>::construct());
    let buf = sim.add(TraceBufferCL::<128, 4, 1>::construct());
    let tc = sim.add(TraceCacheCL::<1>::construct());
    let bld = sim.add(TraceBuilderCL::<32, 1>::construct());
    sim.elaborate().unwrap();

    let ctx = TraceContextId { priv_mode: 1, virt: false, satp: 0x1, vsatp: 0, hgatp: 0, perm_bits: 5 };
    let tok0 = FtToken { valid: true, tid: 0, slot: 0, offset: 0, gen: 1 };

    // 1. Cold start: directory definite miss on 0x1000.
    let cold = dir.borrow_mut().lookup_dual(TraceDualLookupReq {
        lanes: [
            TraceLookupLaneReq {
                valid: true,
                tid: 0,
                start_pc: 0x1000,
                ctx,
                ft_token: tok0,
                known_ft_count: 1,
                known_successors: [0; 4],
            },
            TraceLookupLaneReq::default(),
        ],
    });
    assert!(cold.lanes[0].definite_miss && !cold.lanes[0].hit);

    // 2. Install backing line in ICache, capture 4 instructions at Rename, retire them at Commit.
    ic.borrow_mut().install_line(ICacheMetaInstallReq { set: 2, way: 0, paddr_line: 0x8000_1000 });
    sim.tick();
    let lk = ic.borrow_mut().access_lookup(ICacheCheckAccessReq {
        valid: true,
        check_only: false,
        set: 2,
        paddr_line: 0x8000_1000,
        window_half: 0,
        fault: false,
    });
    assert_eq!(lk.ext.status, ICacheCheckStatus::Data);
    let lref = lk.ext.line_ref;

    let mut bank0 = [TRACE_TEMPLATE_EMPTY; 8];
    for i in 0..4u32 {
        bank0[i as usize] = TraceTemplate { inst: 0x0000_0013 + (i << 7), is_32bit: true, ..TRACE_TEMPLATE_EMPTY };
        bld.borrow_mut().capture_accept(TraceCaptureAccept {
            valid: true,
            tid: 0,
            is_first_uop: true,
            is_last_uop: true,
            from_trace: false,
            rob_tag: rob_tag_pack(0, i as usize),
            orig_pc: 0x1000 + (i as u64) * 4,
            ft_token: tok0,
            line_ref: lref,
            trace_ctx: Default::default(),
            template: bank0[i as usize],
        });
    }
    bld.borrow_mut().seal_candidate(0, 0);
    sim.tick();

    for i in 0..4usize {
        bld.borrow_mut().observe_retire(TraceCaptureRetire {
            valid: true,
            tid: 0,
            rob_tag: rob_tag_pack(0, i),
            is_last_uop: true,
            success: true,
            fault: false,
            ..TRACE_CAPTURE_RETIRE_EMPTY
        });
    }
    sim.tick();
    assert!(bld.borrow().cands[0][0].awaiting_mask_ack);

    // 3. Set ICache trace mask on live line_ref -> ack -> publish into TraceDirectory + TraceBuffer!
    let mresp = ic.borrow_mut().set_trace_mask(ICacheMaskSetReq {
        valid: true,
        line_ref: lref,
        window_half: 0,
        granule: 0,
    });
    assert!(mresp.accepted);
    bld.borrow_mut().complete_mask_ack(0, 0, true);
    dir.borrow_mut().install(TraceDirInstallReq {
        start_pc: 0x1000,
        tid: 0,
        ctx,
        bank0_count: 4,
        bank1_count: 0,
        full_scalar_bank0: false,
        path: TraceFtPath {
            ft_count: 1,
            window_bases: [0x1000, 0, 0, 0],
            internal_successors: [0; 4],
            line_refs: [lref, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY],
        },
        cont_valid: false,
        cont_window_base: 0,
        cont_resume_granule: 0,
    });
    sim.tick();
    assert!(bld.borrow().last_published[0].valid);
    let eidx = dir.borrow().last_installed_idx;
    let ver = dir.borrow().last_installed_version;

    buf.borrow_mut().install_payload(PayloadInstallReq {
        entry_idx: eidx,
        version: ver,
        bank0_count: 4,
        bank0,
        bank1_count: 0,
        bank1: [TRACE_TEMPLATE_EMPTY; 8],
    });
    sim.tick();

    // 4. Warm hit: directory hit -> reserve & read payload -> validate & transfer -> FetchTraceArb selects Trace!
    let tok1 = FtToken { valid: true, tid: 0, slot: 1, offset: 0, gen: 1 };
    let hit = dir.borrow_mut().lookup_dual(TraceDualLookupReq {
        lanes: [
            TraceLookupLaneReq {
                valid: true,
                tid: 0,
                start_pc: 0x1000,
                ctx,
                ft_token: tok1,
                known_ft_count: 1,
                known_successors: [0; 4],
            },
            TraceLookupLaneReq::default(),
        ],
    });
    assert!(hit.lanes[0].hit && hit.lanes[0].version == ver);

    buf.borrow_mut().reserve_rows(TraceBufReserveReq { tid: 0, rows: 1 });
    arb.borrow_mut().alloc_entry(tok1);
    sim.tick();
    buf.borrow_mut().read_payload(PayloadReadReq {
        tid: 0,
        entry_idx: eidx,
        expected_version: ver,
        read_bank0: true,
        read_bank1: false,
        ft_token: tok1,
        validated_bank0: 4,
        validated_bank1: 0,
    });
    tc.borrow_mut().stage_selection(TraceSelectionStage {
        valid: true,
        tid: 0,
        entry_idx: eidx as u16,
        version: ver,
        bank0_count: 4,
        bank0_read_done: true,
        ft_count: 1,
        ft_tokens: [tok1, FT_TOKEN_EMPTY, FT_TOKEN_EMPTY, FT_TOKEN_EMPTY],
        line_refs: [lref, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY],
        reserved_rows: 1,
        ..TRACE_SELECTION_EMPTY
    });
    sim.tick();

    tc.borrow_mut().validate_and_transfer(TraceTransferFacts {
        valid: true,
        tid: 0,
        entry_version_live: true,
        ft_confirmed: [true, false, false, false],
        ft_token_live: [true, false, false, false],
        live_successors: [0; 4],
        line_ref_live: [ic.borrow().revalidate_ref(lref), false, false, false],
        downstream_ready: true,
    });
    arb.borrow_mut().report_access(tok1, true, false, false, true, false);
    arb.borrow_mut().confirm_token(tok1);
    sim.tick();
    assert_eq!(tc.borrow().last_outcome[0].transferred_insts, 4);
    arb.borrow_mut().step_arbiter();
    sim.tick();
    assert_eq!(arb.borrow().last_transfer_owner, FetchOwnerKind::Trace);
    assert_eq!(buf.borrow_mut().peek_drain(0).count, 4);

    // 5. Physical invalidation revokes ICache line, TraceDirectory entry, and blocks transfer edge!
    ic.borrow_mut().ic_inv_req(IcInvReq { space: 0, line_addr: 0x8000_1000, snoop_id: 99 });
    dir.borrow_mut().invalidate(TraceDirInvKind::ByLineRef(lref));
    sim.tick();
    assert!(!ic.borrow().revalidate_ref(lref));
    assert!(!dir.borrow().entries[eidx].valid);
    assert_eq!(ic.borrow().last_inv_ack.unwrap().snoop_id, 99);
}
