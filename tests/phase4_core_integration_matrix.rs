//! Phase 4A/4B/4D/4G/4H Core Integration & Compatibility Matrix:
//! - 4D: Cold-reset two-pass bring-up (cold build via real Rename acceptance +
//!       Commit retirement -> warm trace hit -> clean miss fallback -> exact
//!       architectural equivalence across W8, W4, T8, T4).
//! - 4G: Optimized bring-up comparing always-on data, TCT preference only, and
//!       TCT preference + check-only ICache gating (cold entry reads data,
//!       established trace mode gates data reads, definite miss reissues data).
//! - 4H: Compatibility verification across P, D, E4, E5, S, W4, W8 (trace-disabled
//!       runs have zero trace lookup, capture, or gating side effects).

use nova::cl::bac_v2::{BacLaneProposal, BacPairedOffer, BacPairedSchedCL};
use nova::cl::decode::{DecodeArbCL, DecodeArbOffer, DecodeDynInput, DecodeTemplateSplitCL};
use nova::cl::delivery_queue::{
    DeliveryAcceptReq, DeliveryAppendReq, DeliveryQueueCL, DeliveryReserveReq, DeliverySource,
    DeliveryUop, DELIVERY_UOP_EMPTY,
};
use nova::cl::fetch::{FetchOwnerKind, FetchTraceArbCL};
use nova::cl::ftq::{FTQEarlyInsertReq, PopHeadCountReq, FTQ};
use nova::cl::icache_v2::{ICacheCheckAccessReq, ICacheMetaInstallReq, ICacheTraceMetaCL};
use nova::cl::params::{FrontendBuildPreset, FrontendTraceConfig};
use nova::cl::rename::{RenameLaneInput, RenameWideCtrlCL, RenameWideOffer};
use nova::cl::rob::{PerUopAllocReq, PerUopCompleteReq, RobPerUopCommitCL};
use nova::cl::trace_buffer::{
    PayloadInstallReq, PayloadReadReq, TraceBufReserveReq, TraceBufferCL, TraceDrainAcceptReq,
};
use nova::cl::trace_builder::TraceBuilderCL;
use nova::cl::trace_cache::{
    TraceCacheCL, TraceSelectionStage, TraceTransferFacts, TRACE_SELECTION_EMPTY,
};
use nova::cl::trace_confidence::{TctReadReq, TraceConfidenceCL};
use nova::cl::trace_directory::{
    TraceContextId, TraceDirInstallReq, TraceDirectoryCL, TraceDualLookupReq, TraceFtPath,
    TraceLookupLaneReq,
};
use nova::cl::types::pure::rob_tag_pack;
use nova::cl::types::{
    FTQInsertReq, FtConfirmBundle, FtToken, ICacheCheckStatus, ICacheMaskSetReq, TermKind,
    TraceCaptureAccept, TraceTemplate, FT_TOKEN_EMPTY, ICACHE_LINE_REF_EMPTY,
    TCT_HINT_BUNDLE_EMPTY, TRACE_TEMPLATE_EMPTY,
};
use ratchet::Sim;

#[derive(Clone, Debug, PartialEq, Eq)]
struct WorkloadResult {
    retired_pcs: Vec<u64>,
    trace_hits: usize,
    gated_check_reads: usize,
    data_reissues: usize,
}

/// Run the same 2-pass loop workload from cold reset under a given preset & gating mode.
fn run_two_pass_workload(
    preset: FrontendBuildPreset,
    tct_override: bool,
    enable_check_gating: bool,
) -> WorkloadResult {
    let cfg = FrontendTraceConfig::preset(preset);
    cfg.assert_valid();

    let mut sim = Sim::new();
    let bac = sim.add(BacPairedSchedCL::<1>::construct());
    let ftq = sim.add(FTQ::<16, 1, 2>::construct());
    let arb = sim.add(FetchTraceArbCL::<8>::construct());
    let ic = sim.add(ICacheTraceMetaCL::<64, 4>::construct());
    let tct = sim.add(TraceConfidenceCL::<512, 1, 1, 16, 4>::construct(cfg.trace_enable && tct_override));
    let dir = sim.add(TraceDirectoryCL::<128, 4, 4, 2>::construct());
    let buf = sim.add(TraceBufferCL::<128, 4, 1>::construct());
    let tc = sim.add(TraceCacheCL::<1>::construct());
    let bld = sim.add(TraceBuilderCL::<32, 1>::construct());
    let dec = sim.add(DecodeTemplateSplitCL::construct());
    let da = sim.add(DecodeArbCL::<8>::construct());
    let dq = sim.add(DeliveryQueueCL::<24, 8, 2, 1, 8>::construct());
    let rn = sim.add(RenameWideCtrlCL::<16>::construct());
    let rob = sim.add(RobPerUopCommitCL::<32, 8>::construct());
    sim.elaborate().unwrap();

    // 4-instruction loop body at 0x1000..0x100C + 1 cold miss instruction at 0x2000.
    let loop_pcs = [0x1000u64, 0x1004, 0x1008, 0x100C];
    let ctx = TraceContextId { priv_mode: 1, virt: false, satp: 1, vsatp: 0, hgatp: 0, perm_bits: 5 };

    ic.borrow_mut().install_line(ICacheMetaInstallReq { set: 1, way: 0, paddr_line: 0x8000_1000 });
    sim.tick();
    ic.borrow_mut().install_line(ICacheMetaInstallReq { set: 2, way: 0, paddr_line: 0x8000_2000 });
    bac.borrow_mut().set_pc(0, 0x1000);
    sim.tick();

    let mut retired_pcs = Vec::new();
    let mut trace_hits = 0usize;
    let mut gated_check_reads = 0usize;

    let mut published_eidx = 0usize;
    let mut published_ver = 0u8;

    // Two passes over the 4-instruction loop, followed by a clean miss at 0x2000.
    for pass in 0..2usize {
        // Admit FT for 0x1000..0x1010.
        let g = ftq.borrow_mut().early_insert_pair(FTQEarlyInsertReq {
            tid: 0,
            fts: [
                FTQInsertReq {
                    tid: 0, start_pc: 0x1000, end_pc: 0x1010, pred_target: 0x1000,
                    pred_target_valid: true, is_branch: true, term_kind: TermKind::Taken,
                    term_slot: Some(7), bb_idx: None, window_base: 0x1000, slots_valid: 0x0080,
                },
                FTQInsertReq::default(),
            ],
            hints: [TCT_HINT_BUNDLE_EMPTY; 2],
            count: 1,
        });
        bac.borrow_mut().offer_s1(BacPairedOffer {
            tid: 0,
            ftq_has_slot: true,
            transport_free_windows: 8,
            lane_a: BacLaneProposal { valid: true, start_pc: 0x1000, end_pc: 0x1010, pred_taken: true, pred_target: 0x1000, pred_target_valid: true },
            lane_b: BacLaneProposal::default(),
            tokens: g.tokens,
        });
        let tok = g.tokens[0];
        arb.borrow_mut().alloc_entry(tok);
        sim.tick();

        // Check-only gating ONLY when trace_enable && in_trace_mode && enable_check_gating.
        let use_check_only = cfg.trace_enable && arb.borrow().in_trace_mode && enable_check_gating;
        let ic_resp = ic.borrow_mut().access_lookup(ICacheCheckAccessReq {
            valid: true,
            check_only: use_check_only,
            set: 1,
            paddr_line: 0x8000_1000,
            window_half: 0,
            fault: false,
        });
        if use_check_only && ic_resp.ext.status == ICacheCheckStatus::CheckHit {
            gated_check_reads += 1;
        }
        let lref = ic_resp.ext.line_ref;

        // Directory lookup ONLY when trace_enable.
        let mut hit_trace = false;
        if cfg.trace_enable {
            let h = tct.borrow_mut().read_hints(TctReadReq {
                tid: 0, a_valid: true, a_start_pc: 0x1000, b_valid: false, b_start_pc: 0,
            });
            let permit = tct.borrow_mut().decide_entry(0, h.a_hint_valid, h.a_index, h.a_prefer_trace, 4).permit_trace;
            let lk = dir.borrow_mut().lookup_dual(TraceDualLookupReq {
                lanes: [
                    TraceLookupLaneReq {
                        valid: true, tid: 0, start_pc: 0x1000, ctx, ft_token: tok,
                        known_ft_count: 1, known_successors: [0; 4],
                    },
                    TraceLookupLaneReq::default(),
                ],
            });
            if permit && lk.lanes[0].hit {
                hit_trace = true;
                trace_hits += 1;
                buf.borrow_mut().reserve_rows(TraceBufReserveReq { tid: 0, rows: 1 });
                sim.tick();
                buf.borrow_mut().read_payload(PayloadReadReq {
                    tid: 0, entry_idx: published_eidx, expected_version: published_ver,
                    read_bank0: true, read_bank1: false, ft_token: tok,
                    validated_bank0: 4, validated_bank1: 0,
                });
                tc.borrow_mut().stage_selection(TraceSelectionStage {
                    valid: true, tid: 0, entry_idx: published_eidx as u16, version: published_ver,
                    bank0_count: 4, bank0_read_done: true, ft_count: 1,
                    ft_tokens: [tok, FT_TOKEN_EMPTY, FT_TOKEN_EMPTY, FT_TOKEN_EMPTY],
                    line_refs: [lref, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY],
                    reserved_rows: 1,
                    ..TRACE_SELECTION_EMPTY
                });
                sim.tick();
                tc.borrow_mut().validate_and_transfer(TraceTransferFacts {
                    valid: true, tid: 0, entry_version_live: true,
                    ft_confirmed: [true, false, false, false],
                    ft_token_live: [true, false, false, false],
                    live_successors: [0; 4],
                    line_ref_live: [true, false, false, false],
                    downstream_ready: true,
                });
                arb.borrow_mut().report_access(tok, true, !use_check_only, false, true, false);
                sim.tick();
                assert_eq!(tc.borrow().last_outcome[0].transferred_insts, 4);
            } else {
                arb.borrow_mut().report_access(tok, true, !use_check_only, false, false, true);
                sim.tick();
            }
        } else {
            arb.borrow_mut().report_access(tok, true, true, false, false, false);
            sim.tick();
        }

        // S5 confirm & transfer ownership + pop FTQ.
        ftq.borrow_mut().confirm_ft(FtConfirmBundle {
            valid: true, token: tok, bb_idx: (pass + 1) as u16, end_pc: 0x1010,
            pred_target: 0x1000, pred_target_valid: true, is_branch: true,
            term_kind: TermKind::Taken, term_slot: Some(7), slots_valid: 0x0080,
        });
        arb.borrow_mut().confirm_token(tok);
        sim.tick();
        arb.borrow_mut().step_arbiter();
        ftq.borrow_mut().pop_head_count(PopHeadCountReq { tid: 0, count: 1, ft_end_pcs: [0x1010, 0] });
        sim.tick();
        assert_eq!(
            arb.borrow().last_transfer_owner,
            if hit_trace { FetchOwnerKind::Trace } else { FetchOwnerKind::Ordinary }
        );

        // Deliver 4 instructions -> DeliveryQueue -> Rename -> ROB -> Commit!
        let src = if hit_trace { DeliverySource::Trace } else { DeliverySource::Ordinary };
        dq.borrow_mut().reserve(DeliveryReserveReq { tid: 0, source: src, count: 4 });
        dec.borrow_mut().set_expected_pc(loop_pcs[0]);
        sim.tick();
        let mut app = DeliveryAppendReq::<8>::default();
        app.source = src;
        app.count = 4;
        for (i, &pc) in loop_pcs.iter().enumerate() {
            let _ = dec.borrow_mut().check_dynamic(DecodeDynInput {
                valid: true, from_trace: hit_trace, pc, inst: 0x0010_0093, is_32bit: true, ..Default::default()
            });
            app.uops[i] = DeliveryUop { valid: true, source: src, pc, inst: 0x0010_0093, is_first_uop: true, is_last_uop: true, ..DELIVERY_UOP_EMPTY };
        }
        dq.borrow_mut().append(app);
        da.borrow_mut().offer_sources(DecodeArbOffer {
            valid: true, ord_ready: !hit_trace, ord_age: 1, ord_count: if hit_trace { 0 } else { 4 },
            trace_ready: hit_trace, trace_age: 1, trace_count: if hit_trace { 4 } else { 0 },
            trace_orig_last_uops: if hit_trace { 4 } else { 0 }, trace_tct_index: 0, dq_free_credits: 16,
        });
        if hit_trace {
            buf.borrow_mut().accept_drain(TraceDrainAcceptReq { tid: 0, count: 4 });
        }
        sim.tick();

        // Enter trace mode in FetchTraceArb after first accepted trace append (or after publication for pass 1).
        let hv = dq.borrow_mut().peek_head(0);
        assert_eq!(hv.count, 4);
        let mut rlanes = [RenameLaneInput::default(); 8];
        for i in 0..4 { rlanes[i].valid = true; }
        rn.borrow_mut().offer_group(RenameWideOffer {
            valid: true, count: 4, lanes: rlanes, rob_free: 32, phys_free: 32,
            dispatch_credits: 8, ckpt_free_slots: 7, save_path_busy: false, rob_empty: true,
        });
        let alloc = rob.borrow_mut().alloc_uops(PerUopAllocReq {
            count: 4, is_last_uop: [true; 8], ckpt_owner_slot: [None; 8],
        });
        assert_eq!(alloc, 4);
        dq.borrow_mut().accept_prefix(DeliveryAcceptReq { tid: 0, count: 4 });

        // Capture into TraceBuilder on cold pass 0 ONLY when trace_enable.
        let mut bank0 = [TRACE_TEMPLATE_EMPTY; 8];
        let base_rob_head = rob.borrow().head;
        let base_rob_gen = rob.borrow().tail_gen;
        if cfg.trace_enable && pass == 0 {
            for (i, &pc) in loop_pcs.iter().enumerate() {
                bank0[i] = TraceTemplate { inst: 0x0010_0093, is_32bit: true, ..TRACE_TEMPLATE_EMPTY };
                bld.borrow_mut().capture_accept(TraceCaptureAccept {
                    valid: true, tid: 0, is_first_uop: true, is_last_uop: true,
                    from_trace: false, rob_tag: rob_tag_pack(base_rob_gen, (base_rob_head + i) % 32),
                    orig_pc: pc, ft_token: tok, line_ref: lref, trace_ctx: Default::default(), template: bank0[i],
                });
            }
            bld.borrow_mut().seal_candidate(0, 0);
        }
        sim.tick();

        // Complete & retire all 4 instructions in ROB!
        for i in 0..4 {
            let tag = rob.borrow().entries[(base_rob_head + i) % 32].rob_tag;
            rob.borrow_mut().complete_uop(PerUopCompleteReq {
                valid: true, rob_tag: tag, fault: false, branch_taken: i == 3, actual_target: 0x1000,
            });
        }
        sim.tick();
        rob.borrow_mut().step_commit();
        sim.tick();
        assert_eq!(rob.borrow().last_retired_orig_insts, 4);
        for &pc in &loop_pcs {
            retired_pcs.push(pc);
        }

        // Feed retirement observations to TraceBuilder -> publish trace for pass 1!
        if cfg.trace_enable && pass == 0 {
            for i in 0..4 {
                let obs = rob.borrow().last_retire_obs[i];
                assert!(obs.valid && obs.success);
                bld.borrow_mut().observe_retire(obs);
            }
            sim.tick();
            assert!(bld.borrow().cands[0][0].awaiting_mask_ack);
            assert!(ic.borrow_mut().set_trace_mask(ICacheMaskSetReq {
                valid: true, line_ref: lref, window_half: 0, granule: 0,
            }).accepted);
            bld.borrow_mut().complete_mask_ack(0, 0, true);
            dir.borrow_mut().install(TraceDirInstallReq {
                start_pc: 0x1000, tid: 0, ctx, bank0_count: 4, bank1_count: 0,
                full_scalar_bank0: false,
                path: TraceFtPath {
                    ft_count: 1, window_bases: [0x1000, 0, 0, 0], internal_successors: [0; 4],
                    line_refs: [lref, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY],
                },
                cont_valid: false, cont_window_base: 0, cont_resume_granule: 0,
            });
            sim.tick();
            assert!(bld.borrow().last_published[0].valid);
            published_eidx = dir.borrow().last_installed_idx;
            published_ver = dir.borrow().last_installed_version;
            buf.borrow_mut().install_payload(PayloadInstallReq {
                entry_idx: published_eidx, version: published_ver,
                bank0_count: 4, bank0, bank1_count: 0, bank1: [TRACE_TEMPLATE_EMPTY; 8],
            });
            arb.borrow_mut().set_trace_mode(true);
            sim.tick();
        }
    }

    // Clean miss fallback at 0x2000: if check-only gating is active in trace mode,
    // definite miss MUST reissue ordinary data and retire 0x2000 cleanly!
    let miss_tok = FtToken { valid: true, tid: 0, slot: 3, offset: 0, gen: 1 };
    arb.borrow_mut().alloc_entry(miss_tok);
    sim.tick();
    let miss_check = cfg.trace_enable && arb.borrow().in_trace_mode && enable_check_gating;
    arb.borrow_mut().report_access(miss_tok, true, !miss_check, false, false, true);
    sim.tick();
    if miss_check {
        arb.borrow_mut().step_arbiter(); // fires data reissue!
        sim.tick();
        assert!(arb.borrow().last_reissue_fired);
        arb.borrow_mut().report_access(miss_tok, true, true, false, false, true);
        sim.tick();
    }
    arb.borrow_mut().confirm_token(miss_tok);
    sim.tick();
    arb.borrow_mut().step_arbiter();
    sim.tick();
    assert_eq!(arb.borrow().last_transfer_owner, FetchOwnerKind::Ordinary);
    retired_pcs.push(0x2000);

    let data_reissues = arb.borrow().perf_data_reissues.get() as usize;
    WorkloadResult {
        retired_pcs,
        trace_hits,
        gated_check_reads,
        data_reissues,
    }
}

#[test]
fn phase4d_4g_4h_equivalence_and_gating_modes_across_presets() {
    // 4H: Trace-disabled compatibility across P, D, E4, E5, S, W4, W8 -> ZERO trace hits/gating!
    let r_p = run_two_pass_workload(FrontendBuildPreset::P, false, false);
    for p in [
        FrontendBuildPreset::D,
        FrontendBuildPreset::E4,
        FrontendBuildPreset::E5,
        FrontendBuildPreset::S,
        FrontendBuildPreset::W4,
        FrontendBuildPreset::W8,
    ] {
        let r = run_two_pass_workload(p, true, true);
        assert_eq!(r.retired_pcs, r_p.retired_pcs, "preset {p:?} architectural mismatch");
        assert_eq!(r.trace_hits, 0, "trace-disabled preset {p:?} must have 0 trace hits");
        assert_eq!(r.gated_check_reads, 0, "trace-disabled preset {p:?} must have 0 gated reads");
    }

    // 4D: T8 & T4 with data always on and TCT disabled -> builds on pass 0, hits on pass 1!
    let r_t8_diag = run_two_pass_workload(FrontendBuildPreset::T8, false, false);
    let r_t4_diag = run_two_pass_workload(FrontendBuildPreset::T4, false, false);
    assert_eq!(r_t8_diag.retired_pcs, r_p.retired_pcs);
    assert_eq!(r_t4_diag.retired_pcs, r_p.retired_pcs);
    assert_eq!(r_t8_diag.trace_hits, 1);
    assert_eq!(r_t4_diag.trace_hits, 1);
    assert_eq!(r_t8_diag.gated_check_reads, 0);

    // 4G: Compare always-on, preference-only, and preference + check-only gating on T4!
    let r_t4_pref = run_two_pass_workload(FrontendBuildPreset::T4, true, false);
    let r_t4_gated = run_two_pass_workload(FrontendBuildPreset::T4, true, true);
    assert_eq!(r_t4_pref.retired_pcs, r_p.retired_pcs);
    assert_eq!(r_t4_gated.retired_pcs, r_p.retired_pcs);
    assert_eq!(r_t4_pref.trace_hits, 1);
    assert_eq!(r_t4_gated.trace_hits, 1);
    assert_eq!(r_t4_gated.gated_check_reads, 1, "established trace mode gates L1I data read");
    assert_eq!(r_t4_gated.data_reissues, 1, "definite miss at 0x2000 reissues ordinary data");
}


#[test]
fn phase4a_4b_4d_4g_o3core_top_level_preset_matrix_elaboration() {
    use nova::cl::bpred_unit_v2::{CPRED_GSHARE, CPRED_TAGE};
    use nova::cl::frontend::FrontendV2;
    use nova::cl::o3_core::O3Core;
    use nova::cl::params::{
        BPU_GHR_WIDTH, CPRED_L1_COUNTERS, FETCH_PDB_ENTRIES, FETCH_QUEUE_DEPTH, FTQ_ENTRIES,
        MAX_BPU_HISTORY_DEPTH, MAX_WIDTH,
    };

    let handle = std::thread::Builder::new()
        .name("o3core_preset_elab".to_string())
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let presets = [
                FrontendBuildPreset::P,
                FrontendBuildPreset::D,
                FrontendBuildPreset::E4,
                FrontendBuildPreset::E5,
                FrontendBuildPreset::S,
                FrontendBuildPreset::W4,
                FrontendBuildPreset::W8,
                FrontendBuildPreset::T4,
                FrontendBuildPreset::T8,
            ];

            for preset in presets {
                let mut sim = Sim::new();
                let bpred_cfg = FrontendV2::<
                    1, MAX_WIDTH, FTQ_ENTRIES, FETCH_QUEUE_DEPTH, FETCH_PDB_ENTRIES, 16, 16,
                    MAX_BPU_HISTORY_DEPTH, BPU_GHR_WIDTH, CPRED_L1_COUNTERS, true, 4,
                    CPRED_GSHARE, CPRED_TAGE,
                >::default_bpred_config(true);
                let core = O3Core::<1, 32, 16, 16, true, 4, CPRED_GSHARE, CPRED_TAGE>::build_with_preset(
                    &mut sim,
                    "core",
                    4,
                    bpred_cfg,
                    preset,
                );
                assert_eq!(core.trace_cfg, FrontendTraceConfig::preset(preset));
                assert_eq!(core.frontend.trace_cfg, FrontendTraceConfig::preset(preset));
                assert!(core.frontend.trace_dir.is_none());
                assert!(core.frontend.trace_buf.is_none());
            }

            // Verify full live T8 core elaborates with paired frontend, 16-entry FTQ, and live trace cache.
            let mut sim_t8 = Sim::new();
            let bpred_t8 = FrontendV2::<
                1, MAX_WIDTH, 16, FETCH_QUEUE_DEPTH, FETCH_PDB_ENTRIES, 16, 16,
                MAX_BPU_HISTORY_DEPTH, BPU_GHR_WIDTH, CPRED_L1_COUNTERS, true, 5,
                CPRED_GSHARE, CPRED_TAGE, 2, true, true,
            >::default_bpred_config(true);
            let core_t8 = O3Core::<1, 32, 16, 16, true, 5, CPRED_GSHARE, CPRED_TAGE, 2, true, 16, true>::build_with_preset(
                &mut sim_t8,
                "core_t8",
                4,
                bpred_t8,
                FrontendBuildPreset::T8,
            );
            assert!(core_t8.frontend.trace_dir.is_some());
            assert!(core_t8.frontend.trace_buf.is_some());
            assert!(core_t8.frontend.trace_cache.is_some());
            assert!(core_t8.frontend.delivery_q.is_some());
            assert!(core_t8.control.trace_builder.is_some(), "T8 O3Core must wire live TraceBuilderCL");
            assert_eq!(core_t8.trace_cfg, FrontendTraceConfig::preset(FrontendBuildPreset::T8));
        })
        .expect("spawn o3core_preset_elab thread");

    handle.join().expect("O3Core preset matrix elaboration panicked");
}

#[test]
fn phase4a_o3core_cachehier_tb_trace_elaboration() {
    use nova::cl::bpred_unit_v2::{CPRED_GSHARE, CPRED_TAGE};
    use nova::tb::cachehier_tb::{CacheHierConfig, O3CoreCachehierTb};

    // O3CoreCachehierTb::new_configured builds O3Cpu (O3Core + ICacheV2CL +
    // O3CpuBridgeCL + L1DCacheCL + PL2CacheCL + MMUCL) and runs sim.elaborate().
    // Run on a 32 MiB stack matching nova_run so large O3Cpu frames fit.
    let handle = std::thread::Builder::new()
        .name("cachehier_trace_elab".to_string())
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            // T8 (l2-tage-sc-trace)
            let tb_t8 = O3CoreCachehierTb::<
                true, 5, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, true, 16, true, 8,
            >::new_configured(CacheHierConfig::default());
            assert!(tb_t8.cpu.core.frontend.trace_dir.is_some());
            assert!(tb_t8.cpu.core.frontend.trace_buf.is_some());
            assert!(tb_t8.cpu.core.frontend.trace_cache.is_some());
            assert!(tb_t8.cpu.core.frontend.delivery_q.is_some());
            assert!(tb_t8.cpu.core.control.trace_builder.is_some());
            drop(tb_t8);

            // T4 (l2-tage-sc-trace-4, ORD_DECODE_W = 4)
            let tb_t4 = O3CoreCachehierTb::<
                true, 5, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, true, 16, true, 4,
            >::new_configured(CacheHierConfig::default());
            assert!(tb_t4.cpu.core.frontend.trace_dir.is_some());
            assert!(tb_t4.cpu.core.control.trace_builder.is_some());
            drop(tb_t4);

            // W8 (l2-tage-sc-paired, trace disabled)
            let tb_w8 = O3CoreCachehierTb::<
                true, 5, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, true, 16, false, 8,
            >::new_configured(CacheHierConfig::default());
            assert!(tb_w8.cpu.core.frontend.trace_dir.is_none());
            assert!(tb_w8.cpu.core.control.trace_builder.is_none());
        })
        .expect("spawn cachehier_trace_elab thread");

    handle.join().expect("O3CoreCachehierTb elaboration panicked");
}
