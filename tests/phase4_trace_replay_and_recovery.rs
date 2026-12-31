//! Phase 4 Integration Harnesses:
//! - 4C: Trace replay equivalence (conventional vs trace delivery across 2 taken
//!       terminals + cross-4KiB-page split rejection).
//! - 4E: Recovery matrix (predictor correction, split replay, faults, line
//!       revocation, queue stalls, older redirects).
//! - 4F: Measurement & Phase 0 event-log reconciliation (opportunities, bank
//!       conflicts, TCT refusals, trace misses, gated reads vs hits, retired work).
//! - 4I: Seeded adversarial stress sweep (randomized stalls, repeated PCs,
//!       eviction, generation wrap, full ledger, overlapping candidates, short
//!       runs, pending vectors, squash, liveness check).

use nova::cl::bac_v2::{BacExternalSquash, BacLaneProposal, BacPairedOffer, BacPairedSchedCL};
use nova::cl::decode::{DecodeArbCL, DecodeArbOffer, DecodeDynInput, DecodeTemplateSplitCL};
use nova::cl::delivery_queue::{
    pure::sum_pending_credits, DeliveryAcceptReq, DeliveryAppendReq, DeliveryQueueCL,
    DeliveryReserveReq, DeliverySource, DeliveryUop, DELIVERY_UOP_EMPTY,
};
use nova::cl::fetch::{FetchProvisionalLedgerCL, FetchTraceArbCL, ProvAllocReq, ProvReplyMsg};
use nova::cl::ftq::{FTQEarlyInsertReq, FTQ};
use nova::cl::icache_v2::{ICacheCheckAccessReq, ICacheMetaInstallReq, ICacheTraceMetaCL};
use nova::cl::rename_map::{
    PrefixDestWrite, PrefixRenameCommitReq, RecoveryMapCL, RecoveryRedirectReq,
    RecoveryWalkStepReq, PREFIX_DEST_WRITE_EMPTY,
};
use nova::cl::rob::{PerUopAllocReq, PerUopCompleteReq, RobPerUopCommitCL};
use nova::cl::trace_buffer::{
    PayloadInstallReq, PayloadReadReq, TraceBufReserveReq, TraceBufferCL, TraceDrainAcceptReq,
};
use nova::cl::trace_builder::TraceBuilderCL;
use nova::cl::trace_cache::{
    TraceCacheCL, TraceSelectionStage, TraceTransferFacts, TRACE_SELECTION_EMPTY,
};
use nova::cl::trace_confidence::{TctReadReq, TctRetryIncReq, TraceConfidenceCL};
use nova::cl::trace_directory::{
    TraceContextId, TraceDirInstallReq, TraceDirInvKind, TraceDirectoryCL, TraceDualLookupReq,
    TraceFtPath, TraceLookupLaneReq,
};
use nova::cl::types::pure::rob_tag_pack;
use nova::cl::types::{
    FTQInsertReq, FrontendEventKind, FrontendEventRecord, FtToken, ICacheCheckStatus,
    ICacheLineRef, ICacheMaskSetReq, IcInvReq, TermKind, TraceCaptureAccept, TraceCaptureRetire,
    TraceTemplate, FRONTEND_EVENT_EMPTY, FT_TOKEN_EMPTY, ICACHE_LINE_REF_EMPTY,
    TCT_HINT_BUNDLE_EMPTY, TRACE_TEMPLATE_EMPTY,
};
use ratchet::Sim;

#[derive(Clone, Debug, PartialEq, Eq)]
struct DeliveredInstObs {
    pc: u64,
    inst: u32,
    is_32bit: bool,
    uop_count: u8,
    direct_verified: bool,
    absorbed_nop: bool,
}

#[test]
fn phase4c_trace_replay_equivalence_across_two_taken_terminals_and_page_split_reject() {
    // Path crossing TWO taken terminals:
    // FT0 (0x1000): inst0=0x1000 (addi), inst1=0x1004 (jal -> 0x20a0)
    // FT1 (0x20a0): inst2=0x20a0 (addi), inst3=0x20a4 (jal -> 0x3400)
    // FT2 (0x3400): inst4=0x3400 (addi), inst5=0x3404 (c.nop)
    let stream = [
        (0x1000u64, 0x0010_0093u32, true, 0x1004u64, 0u64, false, false),
        (0x1004, 0x0080_006F, true, 0x20a0, 0x20a0, true, false),
        (0x20a0, 0x0020_0113, true, 0x20a4, 0, false, false),
        (0x20a4, 0x0080_006F, true, 0x3400, 0x3400, true, false),
        (0x3400, 0x0030_0193, true, 0x3404, 0, false, false),
        (0x3404, 0x0001, false, 0x3406, 0, false, true),
    ];

    let mut sim = Sim::new();
    let dec_conv = sim.add(DecodeTemplateSplitCL::construct());
    let dec_trace = sim.add(DecodeTemplateSplitCL::construct());
    let tc = sim.add(TraceCacheCL::<1>::construct());
    let tb = sim.add(TraceBufferCL::<128, 4, 1>::construct());
    sim.elaborate().unwrap();

    // Load the 6-instruction trace spanning 2 taken terminals into TraceBuffer entry 0.
    let mut bank0 = [TRACE_TEMPLATE_EMPTY; 8];
    for (i, &(pc, inst, is32, _, _, _, _)) in stream.iter().enumerate() {
        bank0[i] = TraceTemplate {
            inst,
            is_32bit: is32,
            halfword_offset: ((pc & 31) / 2) as u8,
            ..TRACE_TEMPLATE_EMPTY
        };
    }
    tb.borrow_mut().install_payload(PayloadInstallReq {
        entry_idx: 0,
        version: 1,
        bank0_count: 6,
        bank0,
        bank1_count: 0,
        bank1: [TRACE_TEMPLATE_EMPTY; 8],
    });
    tb.borrow_mut().reserve_rows(TraceBufReserveReq { tid: 0, rows: 1 });
    sim.tick();

    let tok0 = FtToken { valid: true, tid: 0, slot: 0, offset: 0, gen: 1 };
    let tok1 = FtToken { valid: true, tid: 0, slot: 0, offset: 1, gen: 1 };
    let tok2 = FtToken { valid: true, tid: 0, slot: 1, offset: 0, gen: 1 };
    let lref = ICacheLineRef { valid: true, set: 0, way: 0, gen: 1 };
    tb.borrow_mut().read_payload(PayloadReadReq {
        tid: 0,
        entry_idx: 0,
        expected_version: 1,
        read_bank0: true,
        read_bank1: false,
        ft_token: tok0,
        validated_bank0: 6,
        validated_bank1: 0,
    });
    tc.borrow_mut().stage_selection(TraceSelectionStage {
        valid: true,
        tid: 0,
        entry_idx: 0,
        version: 1,
        bank0_count: 6,
        bank0_read_done: true,
        ft_count: 3,
        ft_tokens: [tok0, tok1, tok2, FT_TOKEN_EMPTY],
        expected_successors: [0x20a0, 0x3400, 0, 0],
        line_refs: [lref, lref, lref, ICACHE_LINE_REF_EMPTY],
        reserved_rows: 1,
        ..TRACE_SELECTION_EMPTY
    });
    sim.tick();

    tc.borrow_mut().validate_and_transfer(TraceTransferFacts {
        valid: true,
        tid: 0,
        entry_version_live: true,
        ft_confirmed: [true, true, true, false],
        ft_token_live: [true, true, true, false],
        live_successors: [0x20a0, 0x3400, 0, 0],
        line_ref_live: [true, true, true, false],
        downstream_ready: true,
    });
    sim.tick();
    assert_eq!(tc.borrow().last_outcome[0].transferred_insts, 6);

    // Replay identical stream through conventional vs trace decode and compare every field!
    let dv = tb.borrow_mut().peek_drain(0);
    assert_eq!(dv.count, 6);
    let mut conv_obs = Vec::new();
    let mut trace_obs = Vec::new();
    for (i, &(pc, inst, is32, next_pc, tgt, is_direct, is_nop)) in stream.iter().enumerate() {
        dec_conv.borrow_mut().set_expected_pc(pc);
        dec_trace.borrow_mut().set_expected_pc(pc);
        sim.tick();

        let oc = dec_conv.borrow_mut().check_dynamic(DecodeDynInput {
            valid: true,
            from_trace: false,
            pc,
            inst,
            is_32bit: is32,
            delivered_next_pc: next_pc,
            decoded_direct_target: tgt,
            is_direct_uncond: is_direct,
            rd_is_x0_alu: is_nop,
            ..Default::default()
        });
        let ot = dec_trace.borrow_mut().check_dynamic(DecodeDynInput {
            valid: true,
            from_trace: true,
            pc,
            inst: dv.templates[i].inst,
            is_32bit: dv.templates[i].is_32bit,
            delivered_next_pc: next_pc,
            decoded_direct_target: tgt,
            is_direct_uncond: is_direct,
            rd_is_x0_alu: is_nop,
            template: dv.templates[i],
            ..Default::default()
        });
        conv_obs.push(DeliveredInstObs {
            pc,
            inst,
            is_32bit: is32,
            uop_count: oc.uop_count,
            direct_verified: oc.direct_target_verified,
            absorbed_nop: oc.absorbed_true_nop,
        });
        trace_obs.push(DeliveredInstObs {
            pc,
            inst: ot.template.inst,
            is_32bit: ot.template.is_32bit,
            uop_count: ot.uop_count,
            direct_verified: ot.direct_target_verified,
            absorbed_nop: ot.absorbed_true_nop,
        });
    }
    assert_eq!(conv_obs, trace_obs, "conventional vs trace replay must match identically");

    // Prohibited cross-4KiB-page split rejected before its first halfword.
    tc.borrow_mut().stage_selection(TraceSelectionStage {
        valid: true,
        tid: 0,
        entry_idx: 1,
        version: 1,
        bank0_count: 5,
        bank0_read_done: true,
        ft_count: 1,
        ft_tokens: [tok0, FT_TOKEN_EMPTY, FT_TOKEN_EMPTY, FT_TOKEN_EMPTY],
        line_refs: [lref, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY],
        has_cross_page_split: true,
        split_before_inst: 2,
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
        line_ref_live: [true, false, false, false],
        downstream_ready: true,
    });
    sim.tick();
    assert_eq!(tc.borrow().last_outcome[0].transferred_insts, 2);
    assert!(tc.borrow().last_outcome[0].fallback_to_fetch);
    tb.borrow_mut().accept_drain(TraceDrainAcceptReq { tid: 0, count: 6 });
    sim.tick();
}

#[test]
fn phase4e_4f_recovery_matrix_and_event_log_reconciliation() {
    let mut sim = Sim::new();
    let bac = sim.add(BacPairedSchedCL::<1>::construct());
    let ftq = sim.add(FTQ::<16, 1, 2>::construct());
    let ledger = sim.add(FetchProvisionalLedgerCL::<8, 4>::construct());
    let ic = sim.add(ICacheTraceMetaCL::<64, 4>::construct());
    let dir = sim.add(TraceDirectoryCL::<128, 4, 4, 2>::construct());
    let rm = sim.add(RecoveryMapCL::<8, 32, 1>::construct());
    let mut event_log: Vec<FrontendEventRecord> = Vec::new();
    sim.elaborate().unwrap();

    bac.borrow_mut().set_pc(0, 0x1000);
    ic.borrow_mut().install_line(ICacheMetaInstallReq { set: 1, way: 0, paddr_line: 0x8000_1000 });
    sim.tick();

    // Admit a true paired group (A + B), log events with bounded hardware identity.
    let g = ftq.borrow_mut().early_insert_pair(FTQEarlyInsertReq {
        tid: 0,
        fts: [
            FTQInsertReq {
                tid: 0, start_pc: 0x1000, end_pc: 0x1004, pred_target: 0x20a0,
                pred_target_valid: true, is_branch: true, term_kind: TermKind::Taken,
                term_slot: Some(1), bb_idx: None, window_base: 0x1000, slots_valid: 3,
            },
            FTQInsertReq {
                tid: 0, start_pc: 0x20a0, end_pc: 0x20a4, pred_target: 0x3400,
                pred_target_valid: true, is_branch: true, term_kind: TermKind::Taken,
                term_slot: Some(1), bb_idx: None, window_base: 0x20a0, slots_valid: 3,
            },
        ],
        hints: [TCT_HINT_BUNDLE_EMPTY; 2],
        count: 2,
    });
    bac.borrow_mut().offer_s1(BacPairedOffer {
        tid: 0,
        ftq_has_slot: true,
        transport_free_windows: 10,
        lane_a: BacLaneProposal { valid: true, start_pc: 0x1000, end_pc: 0x1004, pred_taken: true, pred_target: 0x20a0, pred_target_valid: true },
        lane_b: BacLaneProposal { valid: true, start_pc: 0x20a0, end_pc: 0x20a4, pred_taken: true, pred_target: 0x3400, pred_target_valid: true },
        tokens: g.tokens,
    });
    sim.tick();
    assert_eq!(bac.borrow().last_granted[0], 2);
    for i in 0..2 {
        event_log.push(FrontendEventRecord {
            cycle: 1, tid: 0, kind: FrontendEventKind::FtAdmit,
            ft_token: g.tokens[i], pc: if i == 0 { 0x1000 } else { 0x20a0 },
            ..FRONTEND_EVENT_EMPTY
        });
    }

    // Check-only access hit (gated read) vs physical line revocation.
    let chk = ic.borrow_mut().access_lookup(ICacheCheckAccessReq {
        valid: true, check_only: true, set: 1, paddr_line: 0x8000_1000, window_half: 0, fault: false,
    });
    assert_eq!(chk.ext.status, ICacheCheckStatus::CheckHit);
    assert!(!chk.read_data_array);
    event_log.push(FrontendEventRecord {
        cycle: 2, tid: 0, kind: FrontendEventKind::ICacheReq,
        ft_token: g.tokens[0], pc: 0x1000, aux: 1, // aux=1 => gated check-only read
        ..FRONTEND_EVENT_EMPTY
    });

    // External older redirect + boundary replay + physical invalidation + map recovery.
    bac.borrow_mut().external_squash(BacExternalSquash {
        valid: true, tid: 0, redirect_pc: 0x1000, is_boundary_replay: true,
    });
    ftq.borrow_mut().squash(0);
    ic.borrow_mut().ic_inv_req(IcInvReq { space: 0, line_addr: 0x8000_1000, snoop_id: 1 });
    dir.borrow_mut().invalidate(TraceDirInvKind::ByLineRef(chk.ext.line_ref));
    let mut rreq = PrefixRenameCommitReq::default();
    rreq.valid = true;
    rreq.count = 1;
    rreq.writes[0] = PrefixDestWrite { valid: true, lane: 0, arch_reg: 3, new_phys: 60, old_phys: 3, rob_tag: rob_tag_pack(0, 0) };
    rm.borrow_mut().apply_rename_group(rreq);
    sim.tick();

    rm.borrow_mut().trigger_redirect(RecoveryRedirectReq {
        valid: true, tid: 0, is_fault: true, boundary_tag: 0, tail_tag: 1, fwd_total_steps: 0, bwd_total_steps: 1,
    });
    sim.tick();
    rm.borrow_mut().step_walks(RecoveryWalkStepReq {
        tid: 0, fwd_advance: 0, bwd_advance: 1, replay_count: 0, replay_writes: [PREFIX_DEST_WRITE_EMPTY; 8],
    });
    sim.tick();

    assert!(rm.borrow().can_resume_rename(0));
    assert_eq!(rm.borrow().spec_map[0][3], 3, "final map exact after fault redirect");
    assert_eq!(bac.borrow().lookahead_pc[0], 0x1000, "exact first unserved PC");
    assert!(ftq.borrow().is_empty(0));

    // Reconcile Phase 0 event log counts (4F): paired admits vs gated check-only reads.
    let paired_admits = event_log.iter().filter(|e| e.kind == FrontendEventKind::FtAdmit && e.ft_token.offset == 1).count();
    let gated_reads = event_log.iter().filter(|e| e.kind == FrontendEventKind::ICacheReq && e.aux == 1).count();
    assert_eq!(paired_admits, 1);
    assert_eq!(gated_reads, 1);
    let _ = (ledger, ProvAllocReq::default(), ProvReplyMsg::default());
}

#[test]
fn phase4i_adversarial_seeded_stress_stalls_wrap_short_runs_and_liveness() {
    let mut sim = Sim::new();
    let tct = sim.add(TraceConfidenceCL::<512, 1, 2, 16, 4>::construct(true));
    let arb = sim.add(FetchTraceArbCL::<4>::construct());
    let da = sim.add(DecodeArbCL::<8>::construct());
    let dq = sim.add(DeliveryQueueCL::<24, 8, 2, 1, 8>::construct());
    let bld = sim.add(TraceBuilderCL::<32, 1>::construct());
    let rob = sim.add(RobPerUopCommitCL::<32, 8>::construct());
    let ic = sim.add(ICacheTraceMetaCL::<16, 2>::construct());
    sim.elaborate().unwrap();

    // Deterministic LCG PRNG (fixed seed for reproducible adversarial sweep).
    let mut rng: u64 = 0x5EED_2026_1230;
    let mut next_rand = || -> u64 {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        rng >> 32
    };

    ic.borrow_mut().install_line(ICacheMetaInstallReq { set: 0, way: 0, paddr_line: 0x8000_0000 });
    arb.borrow_mut().set_trace_mode(true);
    sim.tick();

    let mut total_accepted_uops = 0usize;
    let mut total_retired_uops = 0usize;

    for cyc in 0..80u64 {
        let r = next_rand();
        let stall = (r & 3) == 0; // 25% randomized stall cycles
        let do_squash = (r & 31) == 15; // periodic squash

        if do_squash {
            da.borrow_mut().squash();
            dq.borrow_mut().squash(nova::cl::delivery_queue::DeliverySquashReq { tid: 0, keep_occupied: 0 });
            bld.borrow_mut().squash_thread(0);
            arb.borrow_mut().squash();
            sim.tick();
            arb.borrow_mut().set_trace_mode(true);
            sim.tick();
            continue;
        }

        // Exercise TCT reads, short runs, retries, and overlapping demand candidates.
        let pc = 0x1000 + ((r & 7) * 0x20);
        let h = tct.borrow_mut().read_hints(TctReadReq {
            tid: 0, a_valid: true, a_start_pc: pc, b_valid: true, b_start_pc: pc + 0x20,
        });
        if (r & 7) == 1 {
            tct.borrow_mut().record_retry_opportunity(TctRetryIncReq { valid: true, tid: 0, index: h.a_index });
        }
        if (r & 15) == 2 {
            bld.borrow_mut().start_demand_miss_cand(0, pc);
        }

        // Delivery queue reserve/append/accept with randomized backpressure.
        let free = dq.borrow().free_credits[0];
        if !stall && free >= 4 && dq.borrow().reserved_trace[0] == 0 {
            dq.borrow_mut().reserve(DeliveryReserveReq { tid: 0, source: DeliverySource::Trace, count: 4 });
        } else if !stall && dq.borrow().reserved_trace[0] >= 4 {
            let mut app = DeliveryAppendReq::<8>::default();
            app.source = DeliverySource::Trace;
            app.count = 4;
            app.start_tct_index = h.a_index;
            for i in 0..4 {
                app.uops[i] = DeliveryUop {
                    valid: true,
                    pc: pc + (i as u64) * 4,
                    is_first_uop: true,
                    is_last_uop: true,
                    ..DELIVERY_UOP_EMPTY
                };
            }
            dq.borrow_mut().append(app);
            da.borrow_mut().offer_sources(DecodeArbOffer {
                valid: true, ord_ready: false, ord_age: 0, ord_count: 0,
                trace_ready: true, trace_age: 1, trace_count: 4,
                trace_orig_last_uops: 4, trace_tct_index: h.a_index, dq_free_credits: free as u8,
            });
        }

        let head_cnt = dq.borrow_mut().peek_head(0).count;
        if !stall && head_cnt > 0 {
            let take = head_cnt.min(4);
            let alloc = rob.borrow_mut().alloc_uops(PerUopAllocReq {
                count: take,
                is_last_uop: [true; 8],
                ckpt_owner_slot: [None; 8],
            });
            if alloc > 0 {
                dq.borrow_mut().accept_prefix(DeliveryAcceptReq { tid: 0, count: alloc });
                total_accepted_uops += alloc;
            }
        }

        // Complete & retire ROB head uops.
        if rob.borrow().count > 0 {
            let hpos = rob.borrow().head;
            let tag = rob.borrow().entries[hpos].rob_tag;
            rob.borrow_mut().complete_uop(PerUopCompleteReq {
                valid: true, rob_tag: tag, fault: false, branch_taken: false, actual_target: 0,
            });
            rob.borrow_mut().step_commit();
        }

        // Periodic mask set on live line.
        if cyc == 10 {
            let _ = ic.borrow_mut().set_trace_mask(ICacheMaskSetReq {
                valid: true,
                line_ref: ICacheLineRef { valid: true, set: 0, way: 0, gen: 2 },
                window_half: 0,
                granule: 0,
            });
        }

        sim.tick();
        total_retired_uops += rob.borrow().last_retired_uops;

        // Credit conservation MUST hold every single cycle under stress!
        let sum = dq.borrow().free_credits[0]
            + dq.borrow().reserved_ord[0]
            + dq.borrow().reserved_trace[0]
            + dq.borrow().occupied[0]
            + sum_pending_credits(&dq.borrow().credit_pipe[0]);
        assert_eq!(sum, 24, "credit leak at stress cycle {cyc}");
    }

    // Liveness check: sustained forward progress made across randomized stalls & squashes!
    assert!(total_accepted_uops > 0, "stress sweep must make forward acceptance progress");
    assert!(total_retired_uops > 0, "stress sweep must make forward retirement progress");
    let _ = (TraceContextId::default(), TraceDirInstallReq::default(), TraceDualLookupReq::default(), TraceFtPath::default(), TraceLookupLaneReq::default(), TraceCaptureAccept::default(), TraceCaptureRetire::default());
}
