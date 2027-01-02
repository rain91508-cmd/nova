//! Slice 5 unit tests for LSQv2 pipelines:
//! - Direct data TLB lane types and PMA+PBMT classification. The
//!   queue connects directly to the data TLB; parent lane
//!   queueing and tracking tests live in `tests/mmu_b63.rs`.
//! - `LoadUnitCL`: shared coalescing kernel (line-membership + bank-conflict split + ordered
//!   reverse enumeration + misaligned fault), scalar s0->s3 pipeline (translate, PA req,
//!   forward hit vs D-Cache hit, RAR `flushAfter` (exclusive boundary, no anchor
//!   qualifier carriage), LR `set_reservation`,
//!   AMO `amo_old_value`, NC/MMIO AMO access fault, device-load async fault).
//! - `StoreUnitCL`: cross-line scalar 2-cycle low-first/high-second STA (StoreUnit §3.6 #2), vector zero-participation
//!   `set_executed`, LL/SC reservation age guard + E1 `snoop_inv` clear + 3-term cacheable SC
//!   verdict, AMO RMW compute (`ADD`, `MIN`, `MAXU`, 32-bit & 64-bit).

use nova::cl::lsq_v2::config::VLENB;
use nova::cl::lsq_v2::load_unit::{
    pure as lu_pure, LoadLaneS3Out, LoadPaResp, LoadUnitCL, ScalarExecLoadReq,
    SCALAR_EXEC_LOAD_EMPTY,
};
use nova::cl::lsq_v2::psq::{
    PsqForwardResp, FWD_OUT_HIT, SC_STATE_FAILED, SC_STATE_SUCCEEDED,
};
use nova::cl::lsq_v2::rar::{RarResp, RAR_RESP_EMPTY};
use nova::cl::lsq_v2::store_unit::{
    pure as su_pure, AmoOldValueReq, ScPollReq, ScPollResp, ScalarExecStoreAddrReq,
    SetReservationReq, StaPassLatch, StoreUnitCL, VecExecStoreReq, AMO_OP_ADD, AMO_OP_MAXU,
    AMO_OP_MIN, SCALAR_EXEC_STORE_ADDR_EMPTY, VEC_EXEC_STORE_EMPTY,
};
use nova::cl::lsq_v2::types::{
    pure as lsq_types, DtlbTranslateResult, PmaRegion, PmaTable, ASYNC_FAULT_DEVICE_LOAD,
    CFLOW_BEAT_EMPTY, MEM_TYPE_DEVICE_IO, MEM_TYPE_DEVICE_PBMT_NC, PBMT_NC, PBMT_PMA,
    VEC_MODE_STRIDED, VEC_MODE_UNIT_STRIDE,
};
use nova::cl::types::{FAULT_NONE, MEM_TYPE_CACHEABLE};
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};

// ============================================================================
// 1. Direct data TLB classification
// ============================================================================

#[test]
fn direct_dtlb_classify_mem_type_pma_pbmt() {
    // Classification semantics stay with the LSQ type helpers;
    // the MMU returns the classified memory_type on the direct
    // result (MMU spec section 3.2). A device region with PBMT
    // PMA classifies as device IO, and with PBMT NC as device
    // PBMT NC.
    let pma = PmaTable::from_slice(&[
        PmaRegion {
            valid: true,
            base: 0,
            size: 0,
            is_device_region: false,
            cacheable: true,
        },
        PmaRegion {
            valid: true,
            base: 0x4000_0000,
            size: 0x1000,
            is_device_region: true,
            cacheable: false,
        },
    ]);
    assert_eq!(
        lsq_types::classify_mem_type(&pma, 0x4000_0040, PBMT_PMA),
        MEM_TYPE_DEVICE_IO
    );
    assert_eq!(
        lsq_types::classify_mem_type(&pma, 0x4000_0080, PBMT_NC),
        MEM_TYPE_DEVICE_PBMT_NC
    );
    assert_eq!(
        lsq_types::classify_mem_type(&pma, 0x8000_0000, PBMT_PMA),
        MEM_TYPE_CACHEABLE
    );
}

// ============================================================================
// 2. LoadUnitCL coalescing + s0->s3 pipeline tests
// ============================================================================

#[test]
fn load_unit_coalescing_bank_conflict_and_s0_to_s3_pipeline() {
    // 2a. Unit-stride 4x32b elements in one 64B line -> coalesces into 1 cflow!
    let p1 = lu_pure::coalesce_vec_flows(
        VEC_MODE_UNIT_STRIDE,
        0x1000,
        0,
        0,
        0x000F,
        32,
        32,
        32,
        0,
        4,
        0,
        0,
        0,
        false,
    );
    assert_eq!(p1.count, 1);
    assert_eq!(p1.cflows[0].elem_count, 4);

    // 2b. Strided with stride=16 (same bank 0..3 inside one 64B line!) -> bank conflict splits into 4 cflows!
    let p2 = lu_pure::coalesce_vec_flows(
        VEC_MODE_STRIDED,
        0x1000,
        16,
        0,
        0x000F,
        32,
        32,
        32,
        0,
        4,
        0,
        0,
        0,
        false,
    );
    assert_eq!(p2.count, 4);

    // 2c. Scalar s0 -> s1 -> s2 -> s3 pipeline test:
    //     - Lane 0: cacheable LR completing via D-Cache + RAR violation (fires set_reservation + rar_violation)
    //     - Lane 1: cacheable load completing via PSQ forward hit
    //     - Lane 2: device load with faulted D-Cache resp -> async fault `device_load`, data = 0
    let mut sim = Sim::new();
    let lu = sim.add_named("lu", LoadUnitCL::<1>::construct(7));
    let mut ex: Caller<ScalarExecLoadReq, ()> = Caller::unbound();
    let mut tlb: Caller<DtlbTranslateResult, ()> = Caller::unbound();
    let mut ack: Caller<usize, ()> = Caller::unbound();
    let mut rar_r: Caller<(usize, RarResp), ()> = Caller::unbound();
    let mut fwd_r: Caller<(usize, PsqForwardResp), ()> = Caller::unbound();
    let mut dc_r: Caller<LoadPaResp, ()> = Caller::unbound();
    let mut s3_r: Caller<usize, LoadLaneS3Out> = Caller::unbound();
    let mut ns_head: Caller<(usize, u32), ()> = Caller::unbound();

    bind(&mut ex, &lu, LoadUnitCL::<1>::execute_load_ref());
    bind(&mut tlb, &lu, LoadUnitCL::<1>::deliver_tlb_result_ref());
    bind(&mut ack, &lu, LoadUnitCL::<1>::ack_s0_translate_ref());
    bind(&mut rar_r, &lu, LoadUnitCL::<1>::deliver_rar_resp_ref());
    bind(&mut fwd_r, &lu, LoadUnitCL::<1>::deliver_fwd_resp_ref());
    bind(&mut dc_r, &lu, LoadUnitCL::<1>::deliver_dcache_resp_ref());
    bind(&mut s3_r, &lu, LoadUnitCL::<1>::read_s3_out_ref());
    bind(&mut ns_head, &lu, LoadUnitCL::<1>::notify_non_spec_head_ref());

    let id_ex = sim.declare_external(&ex);
    let id_tlb = sim.declare_external(&tlb);
    let id_ack = sim.declare_external(&ack);
    let id_rar = sim.declare_external(&rar_r);
    let id_fwd = sim.declare_external(&fwd_r);
    let id_dc = sim.declare_external(&dc_r);
    let id_s3 = sim.declare_external(&s3_r);
    let id_ns = sim.declare_external(&ns_head);
    sim.elaborate().expect("elaborate LoadUnitCL");

    // Cycle 0: Issue 3 scalar loads into s0.
    sim.tick_parts(&mut [(id_ex, &mut || {
        ex.call(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 1,
            lq_idx: 1,
            vaddr: 0x1000,
            size: 4,
            is_lr: true,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
        ex.call(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 2,
            lq_idx: 2,
            vaddr: 0x1004,
            size: 4,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
        ex.call(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 3,
            lq_idx: 3,
            vaddr: 0x4000_0000,
            size: 4,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
    })]);
    // Tick 1 COMMIT: Cycle 0 inputs enter s0_l.
    sim.tick();
    // Tick 2: parent ack queues the lane requests (direct DTLB) and the
    // ROB-head release for the device load (rob=3) is delivered;
    // TLB results are delivered for the s1_l -> s2_l advance.
    sim.tick_parts(&mut [
        (id_ack, &mut || {
            ack.call(0);
            ack.call(1);
            ack.call(2);
        }),
        (id_ns, &mut || ns_head.call((0, 3))),
        (id_tlb, &mut || {
        tlb.call(DtlbTranslateResult {
                    nack: false,
            tag: 1,
            paddr: 0x8000_1000,
            fault: FAULT_NONE,
            l1_hit: true,
            l1_data: 0,
            memory_type: MEM_TYPE_CACHEABLE,
            tlb_hint: 1,
            is_sq: false,
        });
        tlb.call(DtlbTranslateResult {
                    nack: false,
            tag: 2,
            paddr: 0x8000_1004,
            fault: FAULT_NONE,
            l1_hit: true,
            l1_data: 0,
            memory_type: MEM_TYPE_CACHEABLE,
            tlb_hint: 2,
            is_sq: false,
        });
        tlb.call(DtlbTranslateResult {
                    nack: false,
            tag: 3,
            paddr: 0x4000_0000,
            fault: FAULT_NONE,
            l1_hit: false,
            l1_data: 0,
            memory_type: MEM_TYPE_DEVICE_IO,
            tlb_hint: 3,
            is_sq: false,
        });
        }),
    ]);
    sim.tick(); // Tick 3 COMMIT: ack + TLB latch, s0_l -> s1_l
    sim.tick(); // Tick 4 COMMIT: s1_l -> s2_l

    // Tick 5 COMMIT: s2_l -> s3_l; Tick 5 ONCE: deliver s3 responses for Tick 6 s3 evaluation!
    let mut b0 = CFLOW_BEAT_EMPTY;
    b0.data[0] = 0x78;
    b0.data[1] = 0x56;
    b0.data[2] = 0x34;
    b0.data[3] = 0x12;

    let mut f1 = [0u8; VLENB];
    f1[4] = 0xEF;
    f1[5] = 0xBE;
    f1[6] = 0xAD;
    f1[7] = 0xDE;

    sim.tick_parts(&mut [
        (id_dc, &mut || {
            dc_r.call(LoadPaResp {
                valid: true,
                idx: 1,
                is_frag1: false,
                beat: b0,
                fault: 0,
                cflow_hint: 1,
                exok: false,
            });
            dc_r.call(LoadPaResp {
                valid: true,
                idx: 3,
                is_frag1: false,
                beat: CFLOW_BEAT_EMPTY,
                fault: 1, // external device read fault
                cflow_hint: 3,
                exok: false,
            });
        }),
        (id_rar, &mut || {
            rar_r.call((
                0,
                RarResp {
                    valid: true,
                    violation: true,
                    ..RAR_RESP_EMPTY
                },
            ))
        }),
        (id_fwd, &mut || {
            fwd_r.call((
                1,
                PsqForwardResp {
                    valid: true,
                    outcome: FWD_OUT_HIT,
                    data: f1,
                    mask: 0xF0,
                    block_ref: 0,
                    is_snap: false,
                    is_psq_bank: false,
                    winner_ps_idx: 0,
                },
            ))
        }),
    ]);
    // Tick 6 COMMIT: s3_l evaluates into s3_out; Tick 6 ONCE: read s3_out!
    let mut o0 = LoadLaneS3Out::default();
    let mut o1 = LoadLaneS3Out::default();
    let mut o2 = LoadLaneS3Out::default();
    sim.tick_parts(&mut [(id_s3, &mut || {
        o0 = s3_r.call(0);
        o1 = s3_r.call(1);
        o2 = s3_r.call(2);
    })]);

    assert!(o0.completed && o0.scalar_data == 0x1234_5678);
    assert!(o0.fire_set_reservation && o0.rsv_paddr == 0x8000_1000);
    assert!(o0.rar_violation);

    assert!(o1.completed && o1.scalar_data == 0xDEAD_BEEF);

    assert!(o2.completed && o2.scalar_data == 0);
    assert!(o2.fire_async_fault && o2.async_fault_type == ASYNC_FAULT_DEVICE_LOAD);
}

// ============================================================================
// 3. StoreUnitCL tests (cross-line STA, zero-part, LL/SC rsv + snoop, AMO RMW)
// ============================================================================

#[test]
fn store_unit_cross_line_zero_part_llsc_snoop_and_amo_rmw() {
    // Pure AMO RMW checks.
    assert_eq!(su_pure::compute_amo_rmw(AMO_OP_ADD, 10, 25, 8), 35);
    assert_eq!(
        su_pure::compute_amo_rmw(AMO_OP_MIN, (-5i32) as u32 as u64, 3, 4),
        (-5i32) as u32 as u64
    );
    assert_eq!(su_pure::compute_amo_rmw(AMO_OP_MAXU, 10, 99, 8), 99);

    let mut sim = Sim::new();
    let su = sim.add_named("su", StoreUnitCL::<1>::construct_default(7));

    let mut sta_sc: Caller<ScalarExecStoreAddrReq, ()> = Caller::unbound();
    let mut sta_vec: Caller<VecExecStoreReq, ()> = Caller::unbound();
    let mut set_rsv: Caller<SetReservationReq, ()> = Caller::unbound();
    let mut snoop: Caller<u64, ()> = Caller::unbound();
    let mut sc_eval: Caller<ScPollReq, ScPollResp> = Caller::unbound();
    let mut amo: Caller<AmoOldValueReq, ()> = Caller::unbound();
    let mut s1_r: Caller<usize, StaPassLatch> = Caller::unbound();
    let mut tlb_sent: Caller<(usize, u32), ()> = Caller::unbound();
    let mut tlb_res: Caller<DtlbTranslateResult, ()> = Caller::unbound();

    bind(&mut sta_sc, &su, StoreUnitCL::<1>::execute_store_addr_ref());
    bind(&mut sta_vec, &su, StoreUnitCL::<1>::execute_vec_store_ref());
    bind(&mut set_rsv, &su, StoreUnitCL::<1>::set_reservation_ref());
    bind(&mut snoop, &su, StoreUnitCL::<1>::snoop_inv_ref());
    bind(&mut sc_eval, &su, StoreUnitCL::<1>::eval_sc_verdict_ref());
    bind(&mut amo, &su, StoreUnitCL::<1>::amo_old_value_ref());
    bind(&mut s1_r, &su, StoreUnitCL::<1>::read_sta_s1_ref());
    bind(&mut tlb_sent, &su, StoreUnitCL::<1>::mark_s0_tlb_sent_ref());
    bind(&mut tlb_res, &su, StoreUnitCL::<1>::deliver_tlb_result_ref());

    let id_sc = sim.declare_external(&sta_sc);
    let id_vc = sim.declare_external(&sta_vec);
    let id_rsv = sim.declare_external(&set_rsv);
    let id_sn = sim.declare_external(&snoop);
    let id_ev = sim.declare_external(&sc_eval);
    let id_amo = sim.declare_external(&amo);
    let id_s1 = sim.declare_external(&s1_r);
    let id_ts = sim.declare_external(&tlb_sent);
    let id_tr = sim.declare_external(&tlb_res);
    sim.elaborate().expect("elaborate StoreUnitCL");

    // Cycle 0:
    // - Cross-line scalar store at 0x103E (size=4 -> 2 bytes low @ 0x103E, 2 bytes high @ 0x1040).
    // - Zero-participation vector store (vl = 0).
    // - Set reservation at 0x8000_2000 (rob=5), and younger LR at 0x8000_3000 (rob=8) -> younger MUST be ignored!
    // - AMO old value: ADD(100, 23) = 123.
    sim.tick_parts(&mut [
        (id_sc, &mut || {
            sta_sc.call(ScalarExecStoreAddrReq {
                valid: true,
                tid: 0,
                vsq_id: 1,
                vsq_pos: 1,
                vaddr: 0x103E,
                size: 4,
                rob_idx: 2,
                ..SCALAR_EXEC_STORE_ADDR_EMPTY
            })
        }),
        (id_vc, &mut || {
            sta_vec.call(VecExecStoreReq {
                valid: true,
                tid: 0,
                rob_idx: 3,
                uop_idx: 0,
                vsq_id: 2,
                vsq_pos: 2,
                vec_mode: VEC_MODE_UNIT_STRIDE,
                sew: 32,
                eew: 32,
                vl: 0,
                vstart: 0,
                ns_ls_elem: 2,
                ..VEC_EXEC_STORE_EMPTY
            })
        }),
        (id_rsv, &mut || {
            // Younger LR (rob=8) wins over late older LR (rob=5) per RISC-V Zalrsc (sc_pairs_latest_lrr).
            set_rsv.call(SetReservationReq {
                tid: 0,
                paddr: 0x8000_2000,
                size: 8,
                rob_idx: 8,
            });
            set_rsv.call(SetReservationReq {
                tid: 0,
                paddr: 0x8000_3000,
                size: 8,
                rob_idx: 5,
            });
        }),
        (id_amo, &mut || {
            amo.call(AmoOldValueReq {
                tid: 0,
                sq_phys_idx: 4,
                vsq_pos: 4,
                ps_idx: 0,
                alloc_gen: 0,
                line_off: 0,
                old_data: 100,
                rs2_data: 23,
                amo_op: AMO_OP_ADD,
                size: 8,
            })
        }),
    ]);

    // Cycle 1: Cycle 0 commits -> low line @ 0x103E enters sta_s0[0] (low first, §3.6 #2);
    // zero_part_fired=true; amo_res=123; younger LR at 0x8000_2000 (rob=8) wins over late older
    // LR at 0x8000_3000 (rob=5). Deliver DTLB translate for low line (hint=1 -> PA 0x8000_103E).
    sim.tick_parts(&mut [
        (id_ts, &mut || tlb_sent.call((0, 1))),
        (id_tr, &mut || {
            tlb_res.call(DtlbTranslateResult {
                    nack: false,
                tag: 1,
                is_sq: true,
                tlb_hint: 1,
                paddr: 0x8000_103E,
                memory_type: MEM_TYPE_CACHEABLE,
                l1_hit: false,
                l1_data: 0,
                fault: FAULT_NONE,
            })
        }),
    ]);
    assert!(su.borrow().zero_part_fired);
    assert!(su.borrow().amo_res_valid && su.borrow().amo_res_value == 123);

    let mut sc_ok = ScPollResp::default();
    let mut lo_s1 = StaPassLatch {
        valid: false,
        ..su.borrow().read_sta_s1(0)
    };
    // Cycle 2: low line is in sta_s1[0], high line @ 0x1040 is in sta_s0[0]; deliver DTLB translate for high line (hint=2 -> PA 0x8000_1040).
    sim.tick_parts(&mut [
        (id_ev, &mut || {
            sc_ok = sc_eval.call(ScPollReq {
                tid: 0,
                paddr: 0x8000_2004,
                memory_type: MEM_TYPE_CACHEABLE,
                rob_idx: 9,
            });
        }),
        (id_s1, &mut || lo_s1 = s1_r.call(0)),
        (id_sn, &mut || snoop.call(0x8000_2000)),
        (id_ts, &mut || tlb_sent.call((0, 2))),
        (id_tr, &mut || {
            tlb_res.call(DtlbTranslateResult {
                    nack: false,
                tag: 1,
                is_sq: true,
                tlb_hint: 2,
                paddr: 0x8000_1040,
                memory_type: MEM_TYPE_CACHEABLE,
                l1_hit: false,
                l1_data: 0,
                fault: FAULT_NONE,
            })
        }),
    ]);
    assert!(sc_ok.is_cacheable && sc_ok.sc_outcome == SC_STATE_SUCCEEDED && sc_ok.rd_val == 0);
    assert!(
        lo_s1.valid
            && lo_s1.vaddr == 0x103E
            && lo_s1.line_paddr == 0x8000_103E
            && lo_s1.is_release_call
            && !lo_s1.is_last_cflow
    );

    // Cycle 3: sta_s1[0] has HIGH line @ 0x1040 (translated PA 0x8000_1040, is_last_cflow=true), and reservation is cleared -> SC fails!
    let mut hi_s1 = lo_s1;
    let mut sc_fail = ScPollResp::default();
    sim.tick_parts(&mut [
        (id_s1, &mut || hi_s1 = s1_r.call(0)),
        (id_ev, &mut || {
            sc_fail = sc_eval.call(ScPollReq {
                tid: 0,
                paddr: 0x8000_2004,
                memory_type: MEM_TYPE_CACHEABLE,
                rob_idx: 9,
            })
        }),
    ]);
    assert!(
        hi_s1.valid
            && hi_s1.vaddr == 0x1040
            && hi_s1.line_paddr == 0x8000_1040
            && !hi_s1.is_release_call
            && hi_s1.is_last_cflow
    );
    assert!(sc_fail.sc_outcome == SC_STATE_FAILED && sc_fail.rd_val == 1);
}


// ============================================================================
// 4. DEV3-S7: LoadUnit 5-stage (s0-s4), unified s4 usable_data/W6b/W3/W53,
//             committed_owner kill exclusion, WB bank hold & LSQ-34 park check
// ============================================================================

#[test]
fn dev3_s7_loadunit_5stage_s4_usable_data_row5f_committed_owner_and_w6b_priority() {
    use nova::cl::lsq_v2::config::LOAD_PORTS;
    use nova::cl::lsq_v2::load_unit::{
        LoadLaneS4Out, LoadRedirectFilter, LoadUnitCL, LoadW6bBundle, S1MissNotice,
        LOAD_S4_LATCH_EMPTY, S4_FATE_COMPLETE, S4_FATE_DROP, S4_FATE_NONE, S4_FATE_PARK,
        S4_FATE_REPLAY,
    };
    use nova::cl::lsq_v2::lrq::{C_RAR, C_SMF, C_TM};
    use nova::cl::lsq_v2::psq::{PsqForwardS4Resp, FWD_OUT_HIT, PSQ_IDX_NONE};
    use nova::cl::types::PairedLoadStatus;

    let mut sim = Sim::new();
    let lu = sim.add_named("lu_s7", LoadUnitCL::<1>::construct(7));

    let mut redir_c: Caller<LoadRedirectFilter<1>, ()> = Caller::unbound();
    let mut s4_fwd_c: Caller<(usize, PsqForwardS4Resp), ()> = Caller::unbound();
    let mut dc_retry_c: Caller<(LoadPaResp, bool), ()> = Caller::unbound();
    let mut s1_miss_c: Caller<S1MissNotice, ()> = Caller::unbound();
    let mut wb_grant_c: Caller<[bool; LOAD_PORTS], ()> = Caller::unbound();
    let mut pstat_c: Caller<PairedLoadStatus, ()> = Caller::unbound();
    let mut s4_out_c: Caller<usize, LoadLaneS4Out> = Caller::unbound();
    let mut w6b_c: Caller<(), LoadW6bBundle> = Caller::unbound();

    bind(&mut redir_c, &lu, LoadUnitCL::<1>::set_redirect_filter_ref());
    bind(&mut s4_fwd_c, &lu, LoadUnitCL::<1>::deliver_fwd_s4_resp_ref());
    bind(&mut dc_retry_c, &lu, LoadUnitCL::<1>::deliver_dcache_resp_with_retry_ref());
    bind(&mut s1_miss_c, &lu, LoadUnitCL::<1>::inject_s1_miss_notice_ref());
    bind(&mut wb_grant_c, &lu, LoadUnitCL::<1>::deliver_wb_bank_grant_ref());
    bind(&mut pstat_c, &lu, LoadUnitCL::<1>::deliver_paired_status_ref());
    bind(&mut s4_out_c, &lu, LoadUnitCL::<1>::read_s4_out_ref());
    bind(&mut w6b_c, &lu, LoadUnitCL::<1>::read_w6b_bundle_ref());

    let id_rd = sim.declare_external(&redir_c);
    let id_f4 = sim.declare_external(&s4_fwd_c);
    let id_dr = sim.declare_external(&dc_retry_c);
    let id_sm = sim.declare_external(&s1_miss_c);
    let id_wb = sim.declare_external(&wb_grant_c);
    let id_ps = sim.declare_external(&pstat_c);
    let id_o4 = sim.declare_external(&s4_out_c);
    let id_w6 = sim.declare_external(&w6b_c);
    sim.elaborate().expect("elaborate LoadUnit DEV3-S7");

    // Test 1: Unconditional c3_status_sink + unified usable_data across rows 5c & 5f:
    //   Lane 0: unfinished split frag0 with forward_hit=true AND dcache_resp_retry=true -> usable_data=true (row 5c completes!).
    //   Lane 1: forward_hit=false AND dcache_resp_retry=true -> usable_data=false (row 5f C_RAR reissue + fused W3 revoke!).
    {
        let mut l = lu.borrow_mut();
        let mut s0 = LOAD_S4_LATCH_EMPTY;
        s0.valid = true;
        s0.pass.valid = true;
        s0.pass.uop.tid = 0;
        s0.pass.uop.lq_idx = 10;
        s0.pass.uop.size = 4;
        s0.pass.line_paddr = 0x8000_0000;
        s0.pass.dcache_hint = 10;
        s0.pass.split_pair = true;
        s0.pass.uop.is_frag1 = false;
        s0.rar_revoke_id = 3;
        s0.raw_revoke_id = 4;
        l.s4_l[0] = s0;

        let mut s1 = LOAD_S4_LATCH_EMPTY;
        s1.valid = true;
        s1.pass.valid = true;
        s1.pass.uop.tid = 0;
        s1.pass.uop.lq_idx = 11;
        s1.pass.uop.size = 4;
        s1.pass.line_paddr = 0x8000_0040;
        s1.pass.dcache_hint = 11;
        s1.rar_revoke_id = 5;
        s1.raw_revoke_id = 6;
        l.s4_l[1] = s1;
    }

    let mut f0 = [0u8; VLENB];
    f0[0] = 0x44;
    f0[1] = 0x33;
    f0[2] = 0x22;
    f0[3] = 0x11;
    sim.tick_parts(&mut [
        (id_f4, &mut || {
            s4_fwd_c.call((
                0,
                PsqForwardS4Resp {
                    valid: true,
                    outcome: FWD_OUT_HIT,
                    data: f0,
                    mask: 0xF,
                    block_ref: 0,
                    is_snap: false,
                    is_psq_bank: false,
                    winner_ps_idx: 2,
                },
            ))
        }),
        (id_dr, &mut || {
            dc_retry_c.call((
                LoadPaResp {
                    valid: true,
                    idx: 10,
                    is_frag1: false,
                    beat: CFLOW_BEAT_EMPTY,
                    fault: 0,
                    cflow_hint: 10,
                    exok: false,
                },
                true,
            ));
            dc_retry_c.call((
                LoadPaResp {
                    valid: true,
                    idx: 11,
                    is_frag1: false,
                    beat: CFLOW_BEAT_EMPTY,
                    fault: 0,
                    cflow_hint: 11,
                    exok: false,
                },
                true,
            ));
        }),
        (id_ps, &mut || {
            pstat_c.call(PairedLoadStatus {
                valid: true,
                lane: 0,
                tid: 0,
                idx: 10,
                is_frag1: false,
                cflow_hint: 10,
                hit: true,
                data_on_time: true,
            })
        }),
    ]);

    let mut o0 = LoadLaneS4Out::default();
    let mut o1 = LoadLaneS4Out::default();
    sim.tick_parts(&mut [(id_o4, &mut || {
        o0 = s4_out_c.call(0);
        o1 = s4_out_c.call(1);
    })]);
    assert!(lu.borrow().c3_status_sink[0].valid && lu.borrow().c3_status_sink[0].hit);
    assert!(o0.usable_data && o0.completed && o0.scalar_data == 0x1122_3344);
    assert!(o0.rar_disp_valid && !o0.rar_disp_revoke && o0.rar_disp_id == 3);
    assert!(!o1.usable_data && o1.is_replay && o1.replay_cause == C_RAR);
    assert!(o1.rar_disp_valid && o1.rar_disp_revoke && o1.rar_disp_id == 5);
    assert!(o1.raw_disp_valid && o1.raw_disp_revoke && o1.raw_disp_id == 6);

    // Test 2: committed_owner == 1 survives half-range ROB tag wrap redirect (row-1 ¬committed_owner kill),
    //         while non-committed LRQ pass drops and fires W53 pass_kill_settled!
    //         Also test WB bank hold (grant=false -> holds s4_l, then grant=true completes).
    {
        let mut l = lu.borrow_mut();
        let mut sc = LOAD_S4_LATCH_EMPTY;
        sc.valid = true;
        sc.pass.valid = true;
        sc.pass.uop.tid = 0;
        sc.pass.uop.rob_idx = 100; // younger than redirect rob_idx=50
        sc.pass.uop.size = 4;
        sc.pass.line_paddr = 0x8000_0000;
        sc.committed_owner = true;
        l.s4_l[0] = sc;

        let mut sk = LOAD_S4_LATCH_EMPTY;
        sk.valid = true;
        sk.pass.valid = true;
        sk.pass.uop.tid = 0;
        sk.pass.uop.rob_idx = 101;
        sk.pass.from_lrq = true;
        sk.pass.lrq_allocated = true;
        sk.committed_owner = false;
        l.s4_l[1] = sk;
    }
    sim.tick_parts(&mut [
        (id_f4, &mut || {
            s4_fwd_c.call((
                0,
                PsqForwardS4Resp {
                    valid: true,
                    outcome: FWD_OUT_HIT,
                    data: f0,
                    mask: 0xF,
                    block_ref: 0,
                    is_snap: false,
                    is_psq_bank: false,
                    winner_ps_idx: 2,
                },
            ))
        }),
        (id_wb, &mut || wb_grant_c.call([false, true, true])),
        (id_rd, &mut || {
            redir_c.call(LoadRedirectFilter {
                active: [true],
                rob_idx: [50],
                include_inst: [true],
            })
        }),
    ]);
    sim.tick_parts(&mut [(id_o4, &mut || {
        o0 = s4_out_c.call(0);
        o1 = s4_out_c.call(1);
    })]);
    assert!(o0.committed_owner && o0.wb_bank_held && o0.s4_fate == S4_FATE_PARK, "committed_owner must survive redirect and respect WB bank hold");
    assert!(o1.dropped && o1.s4_fate == S4_FATE_DROP && o1.fire_pass_kill_settled, "uncommitted LRQ pass must drop and fire W53 pass_kill_settled");

    // Release WB bank grant -> committed_owner completes cleanly!
    sim.tick_parts(&mut [(id_wb, &mut || wb_grant_c.call([true, true, true]))]);
    sim.tick_parts(&mut [(id_o4, &mut || o0 = s4_out_c.call(0))]);
    assert!(o0.completed && o0.s4_fate == S4_FATE_COMPLETE && o0.scalar_data == 0x1122_3344);

    // Test 3: 3 s4 replay dispositions + 1 s1 miss notice -> W6b selects all 3 s4 (s4 > s1 miss),
    //         holds s1_miss_notice (s1_held_mask == 1), then covering redirect clears held s1 notice!
    sim.tick_parts(&mut [(id_sm, &mut || {
        s1_miss_c.call(S1MissNotice {
            valid: true,
            tid: 0,
            rob_idx: 40,
            lq_idx: 30,
            lq_pos: 30,
            lrq_entry_id: 7,
            vaddr: 0x9000_0000,
        })
    })]);
    {
        let mut l = lu.borrow_mut();
        for lane in 0..LOAD_PORTS {
            let mut sr = LOAD_S4_LATCH_EMPTY;
            sr.valid = true;
            sr.pass.valid = true;
            sr.pass.uop.tid = 0;
            sr.pass.uop.lq_idx = 20 + lane as u32;
            sr.pass.uop.rob_idx = 10 + lane as u32;
            sr.s4_fate = S4_FATE_REPLAY;
            sr.replay_cause = C_SMF;
            l.s4_l[lane] = sr;
        }
    }
    let mut w6 = LoadW6bBundle::default();
    sim.tick_parts(&mut [
        (id_w6, &mut || w6 = w6b_c.call(())),
        (id_rd, &mut || {
            redir_c.call(LoadRedirectFilter {
                active: [true],
                rob_idx: [35],
                include_inst: [true],
            })
        }),
    ]);
    assert_eq!(w6.len, LOAD_PORTS);
    assert!(w6.items[0].from_s4 && w6.items[1].from_s4 && w6.items[2].from_s4);
    assert_eq!(w6.s1_held_mask, 1, "s1 miss notice must hold when all 3 W6b slots go to s4");

    // Covering redirect cancels held s1 miss notice before it can enqueue!
    sim.tick_parts(&mut [(id_w6, &mut || w6 = w6b_c.call(()))]);
    assert_eq!(w6.len, 0, "redirect must cancel held s1 miss notice");
    let _ = (C_TM, S4_FATE_NONE, PSQ_IDX_NONE);
}
