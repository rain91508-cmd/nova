//! Slice 5 unit tests for LSQv2 pipelines & DTLBProbeV2CL:
//! - `DtlbProbeV2CL`: `(is_sq, tlb_hint)` tracking, VIPT VA probe + PA leg `memory_type`,
//!   PMA+PBMT classification, miss arm keeping entry live (`tlb_walk_done`), 7-field output.
//! - `LoadUnitCL`: shared coalescing kernel (line-membership + bank-conflict split + ordered
//!   reverse enumeration + misaligned fault), scalar s0->s3 pipeline (translate, PA req,
//!   forward hit vs D-Cache hit, RAR `flushAfter` + `include_anchor`, LR `set_reservation`,
//!   AMO `amo_old_value`, NC/MMIO AMO access fault, device-load async fault).
//! - `StoreUnitCL`: cross-line scalar 2-cycle high-first/low-second STA, vector zero-participation
//!   `set_executed`, LL/SC reservation age guard + E1 `snoop_inv` clear + 3-term cacheable SC
//!   verdict, AMO RMW compute (`ADD`, `MIN`, `MAXU`, 32-bit & 64-bit).

use nova::cl::lsq_v2::config::VLENB;
use nova::cl::lsq_v2::dtlb_probe::{
    DtlbMmuResp, DtlbProbeV2CL, DtlbTranslateReq, DtlbTranslateResult, DtlbVaProbePa,
    DtlbVaProbeReq, DtlbVaProbeResp, DTLB_TRANSLATE_REQ_EMPTY, DTLB_TRANSLATE_RESULT_EMPTY,
};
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
    PmaRegion, PmaTable, ASYNC_FAULT_DEVICE_LOAD, CFLOW_BEAT_EMPTY, CMD_LD,
    MEM_TYPE_DEVICE_IO, MEM_TYPE_DEVICE_PBMT_NC, PBMT_NC, PBMT_PMA, VEC_MODE_STRIDED,
    VEC_MODE_UNIT_STRIDE,
};
use nova::cl::types::{FAULT_NONE, MEM_TYPE_CACHEABLE};
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};

// ---- Sink for DtlbProbeV2CL outputs ----

#[cl_component]
pub struct DtlbSinkCL {
    #[state(default = [DTLB_TRANSLATE_REQ_EMPTY; 8])]
    pub mmu_log: [DtlbTranslateReq; 8],
    #[state(default = 0)]
    pub mmu_cnt: usize,
    #[state(default = [DtlbVaProbeReq { tag: 0, vaddr: 0, is_sq: false, tlb_hint: 0 }; 8])]
    pub va_log: [DtlbVaProbeReq; 8],
    #[state(default = 0)]
    pub va_cnt: usize,
    #[state(default = [DtlbVaProbePa { tag: 0, paddr: 0, memory_type: MEM_TYPE_CACHEABLE, is_sq: false, tlb_hint: 0 }; 8])]
    pub pa_log: [DtlbVaProbePa; 8],
    #[state(default = 0)]
    pub pa_cnt: usize,
    #[state(default = [DTLB_TRANSLATE_RESULT_EMPTY; 8])]
    pub res_log: [DtlbTranslateResult; 8],
    #[state(default = 0)]
    pub res_cnt: usize,

    #[pending]
    p_mmu: PendingBatch<DtlbTranslateReq, 8>,
    #[pending]
    p_va: PendingBatch<DtlbVaProbeReq, 8>,
    #[pending]
    p_pa: PendingBatch<DtlbVaProbePa, 8>,
    #[pending]
    p_res: PendingBatch<DtlbTranslateResult, 8>,
}

impl DtlbSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl DtlbSinkCL {
    #[callee]
    pub fn recv_mmu(&mut self, r: DtlbTranslateReq) {
        self.p_mmu.push(r);
    }
    #[callee]
    pub fn recv_va(&mut self, r: DtlbVaProbeReq) {
        self.p_va.push(r);
    }
    #[callee]
    pub fn recv_pa(&mut self, r: DtlbVaProbePa) {
        self.p_pa.push(r);
    }
    #[callee]
    pub fn recv_res(&mut self, r: DtlbTranslateResult) {
        self.p_res.push(r);
    }
    #[commit]
    pub fn commit_logs(&mut self) {
        for r in self.p_mmu.drain() {
            if self.mmu_cnt < 8 {
                self.mmu_log[self.mmu_cnt] = r;
                self.mmu_cnt += 1;
            }
        }
        for r in self.p_va.drain() {
            if self.va_cnt < 8 {
                self.va_log[self.va_cnt] = r;
                self.va_cnt += 1;
            }
        }
        for r in self.p_pa.drain() {
            if self.pa_cnt < 8 {
                self.pa_log[self.pa_cnt] = r;
                self.pa_cnt += 1;
            }
        }
        for r in self.p_res.drain() {
            if self.res_cnt < 8 {
                self.res_log[self.res_cnt] = r;
                self.res_cnt += 1;
            }
        }
    }
}

// ============================================================================
// 1. DtlbProbeV2CL tests
// ============================================================================

#[test]
fn dtlb_probe_v2_pma_pbmt_vipt_probe_and_walk_done() {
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

    let mut sim = Sim::new();
    let dtlb = sim.add_named("dtlb", DtlbProbeV2CL::<1>::construct(pma));
    let sink = sim.add_named("dtlb_sink", DtlbSinkCL::construct());
    {
        let mut d = dtlb.borrow_mut();
        bind(&mut d.out_mmu_req, &sink, DtlbSinkCL::recv_mmu_ref());
        bind(&mut d.out_va_probe_req, &sink, DtlbSinkCL::recv_va_ref());
        bind(&mut d.out_va_probe_pa, &sink, DtlbSinkCL::recv_pa_ref());
        bind(
            &mut d.out_translate_result,
            &sink,
            DtlbSinkCL::recv_res_ref(),
        );
    }

    let mut req: Caller<DtlbTranslateReq, ()> = Caller::unbound();
    let mut mresp: Caller<DtlbMmuResp, ()> = Caller::unbound();
    let mut presp: Caller<DtlbVaProbeResp, ()> = Caller::unbound();
    let mut done: Caller<usize, bool> = Caller::unbound();
    bind(&mut req, &dtlb, DtlbProbeV2CL::<1>::translate_req_ref());
    bind(&mut mresp, &dtlb, DtlbProbeV2CL::<1>::dtlb_resp_ref());
    bind(
        &mut presp,
        &dtlb,
        DtlbProbeV2CL::<1>::dcache_va_probe_resp_ref(),
    );
    bind(&mut done, &dtlb, DtlbProbeV2CL::<1>::tlb_walk_done_ref());

    let id_req = sim.declare_external(&req);
    let id_mr = sim.declare_external(&mresp);
    let id_pr = sim.declare_external(&presp);
    let id_dn = sim.declare_external(&done);
    sim.elaborate().expect("elaborate DtlbProbeV2CL");

    // Cycle 0: Issue two load translates with SAME tag=1 but distinct tlb_hint=3 and 4.
    sim.tick_parts(&mut [(id_req, &mut || {
        req.call(DtlbTranslateReq {
            tag: 1,
            vaddr: 0x4000_0040,
            tid: 0,
            cmd: CMD_LD,
            tlb_hint: 3,
            force_virt: false,
            is_sq: false,
        });
        req.call(DtlbTranslateReq {
            tag: 1,
            vaddr: 0x4000_0080,
            tid: 0,
            cmd: CMD_LD,
            tlb_hint: 4,
            force_virt: false,
            is_sq: false,
        });
    })]);
    sim.tick();
    assert!(!dtlb.borrow().tlb_walk_done(0));

    // Cycle 2: Deliver MMU hit (PBMT_PMA -> deviceIo) for hint 3 and PBMT_NC (-> devicePbmtNc) for hint 4,
    // plus VA probe responses for both.
    sim.tick_parts(&mut [
        (id_mr, &mut || {
            mresp.call(DtlbMmuResp {
                tag: 1,
                is_sq: false,
                tlb_hint: 3,
                paddr: 0x4000_0040,
                fault: FAULT_NONE,
                miss: false,
                pbmt: PBMT_PMA,
            });
            mresp.call(DtlbMmuResp {
                tag: 1,
                is_sq: false,
                tlb_hint: 4,
                paddr: 0x4000_0080,
                fault: FAULT_NONE,
                miss: false,
                pbmt: PBMT_NC,
            });
        }),
        (id_pr, &mut || {
            presp.call(DtlbVaProbeResp {
                tag: 1,
                is_sq: false,
                tlb_hint: 3,
                hit: false,
                data: 0,
            });
            presp.call(DtlbVaProbeResp {
                tag: 1,
                is_sq: false,
                tlb_hint: 4,
                hit: true,
                data: 0x1234,
            });
        }),
    ]);
    sim.tick();
    sim.tick();

    let mut is_done = false;
    sim.tick_parts(&mut [(id_dn, &mut || is_done = done.call(0))]);
    assert!(is_done);

    let sb = sink.borrow();
    assert_eq!(sb.va_cnt, 2); // L1 probe fired regardless of device memory_type!
    assert_eq!(sb.pa_cnt, 2);
    assert_eq!(sb.res_cnt, 2);
    assert_eq!(sb.res_log[0].memory_type, MEM_TYPE_DEVICE_IO);
    assert_eq!(sb.res_log[1].memory_type, MEM_TYPE_DEVICE_PBMT_NC);
    assert!(sb.res_log[1].l1_hit);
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
    let mut rar_r: Caller<(usize, RarResp), ()> = Caller::unbound();
    let mut fwd_r: Caller<(usize, PsqForwardResp), ()> = Caller::unbound();
    let mut dc_r: Caller<LoadPaResp, ()> = Caller::unbound();
    let mut s3_r: Caller<usize, LoadLaneS3Out> = Caller::unbound();
    let mut ns_head: Caller<(usize, u32), ()> = Caller::unbound();

    bind(&mut ex, &lu, LoadUnitCL::<1>::execute_load_ref());
    bind(&mut tlb, &lu, LoadUnitCL::<1>::deliver_tlb_result_ref());
    bind(&mut rar_r, &lu, LoadUnitCL::<1>::deliver_rar_resp_ref());
    bind(&mut fwd_r, &lu, LoadUnitCL::<1>::deliver_fwd_resp_ref());
    bind(&mut dc_r, &lu, LoadUnitCL::<1>::deliver_dcache_resp_ref());
    bind(&mut s3_r, &lu, LoadUnitCL::<1>::read_s3_out_ref());
    bind(&mut ns_head, &lu, LoadUnitCL::<1>::notify_non_spec_head_ref());

    let id_ex = sim.declare_external(&ex);
    let id_tlb = sim.declare_external(&tlb);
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
    // Tick 2 COMMIT: s0_l -> s1_l; Tick 2 ONCE: deliver TLB results + ROB-head release for device load (rob=3)!
    sim.tick_parts(&mut [
        (id_ns, &mut || ns_head.call((0, 3))),
        (id_tlb, &mut || {
        tlb.call(DtlbTranslateResult {
            tag: 1,
            paddr: 0x8000_1000,
            fault: FAULT_NONE,
            l1_hit: true,
            l1_data: 0,
            memory_type: MEM_TYPE_CACHEABLE,
            tlb_hint: 1,
            is_sq: false,
            miss: false,
        });
        tlb.call(DtlbTranslateResult {
            tag: 2,
            paddr: 0x8000_1004,
            fault: FAULT_NONE,
            l1_hit: true,
            l1_data: 0,
            memory_type: MEM_TYPE_CACHEABLE,
            tlb_hint: 2,
            is_sq: false,
            miss: false,
        });
        tlb.call(DtlbTranslateResult {
            tag: 3,
            paddr: 0x4000_0000,
            fault: FAULT_NONE,
            l1_hit: false,
            l1_data: 0,
            memory_type: MEM_TYPE_DEVICE_IO,
            tlb_hint: 3,
            is_sq: false,
            miss: false,
        });
        }),
    ]);
    sim.tick(); // Tick 3 COMMIT: s1_l + TLB -> s2_l

    // Tick 4 COMMIT: s2_l -> s3_l; Tick 4 ONCE: deliver s3 responses for Tick 5 s3 evaluation!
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
                    include_anchor: false,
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
                },
            ))
        }),
    ]);
    // Tick 5 COMMIT: s3_l evaluates into s3_out; Tick 5 ONCE: read s3_out!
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
    assert!(o0.rar_violation && !o0.rar_include_anchor);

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
                line_off: 0,
                old_data: 100,
                rs2_data: 23,
                amo_op: AMO_OP_ADD,
                size: 8,
            })
        }),
    ]);

    // Cycle 1: Cycle 0 commits -> high line @ 0x1040 enters sta_s0[0]; zero_part_fired=true; amo_res=123;
    // younger LR at 0x8000_2000 (rob=8) wins over late older LR at 0x8000_3000 (rob=5). Deliver DTLB translate for high line (hint=1 -> PA 0x8000_1040).
    sim.tick_parts(&mut [
        (id_ts, &mut || tlb_sent.call((0, 1))),
        (id_tr, &mut || {
            tlb_res.call(DtlbTranslateResult {
                tag: 1,
                is_sq: true,
                tlb_hint: 1,
                paddr: 0x8000_1040,
                memory_type: MEM_TYPE_CACHEABLE,
                l1_hit: false,
                l1_data: 0,
                fault: FAULT_NONE,
                miss: false,
            })
        }),
    ]);
    assert!(su.borrow().zero_part_fired);
    assert!(su.borrow().amo_res_valid && su.borrow().amo_res_value == 123);

    let mut sc_ok = ScPollResp::default();
    let mut hi_s1 = StaPassLatch {
        valid: false,
        ..su.borrow().read_sta_s1(0)
    };
    // Cycle 2: high line is in sta_s1[0], low line @ 0x103E is in sta_s0[0]; deliver DTLB translate for low line (hint=2 -> PA 0x8000_103E).
    sim.tick_parts(&mut [
        (id_ev, &mut || {
            sc_ok = sc_eval.call(ScPollReq {
                tid: 0,
                paddr: 0x8000_2004,
                memory_type: MEM_TYPE_CACHEABLE,
                rob_idx: 9,
            });
        }),
        (id_s1, &mut || hi_s1 = s1_r.call(0)),
        (id_sn, &mut || snoop.call(0x8000_2000)),
        (id_ts, &mut || tlb_sent.call((0, 2))),
        (id_tr, &mut || {
            tlb_res.call(DtlbTranslateResult {
                tag: 1,
                is_sq: true,
                tlb_hint: 2,
                paddr: 0x8000_103E,
                memory_type: MEM_TYPE_CACHEABLE,
                l1_hit: false,
                l1_data: 0,
                fault: FAULT_NONE,
                miss: false,
            })
        }),
    ]);
    assert!(sc_ok.is_cacheable && sc_ok.sc_outcome == SC_STATE_SUCCEEDED && sc_ok.rd_val == 0);
    assert!(
        hi_s1.valid
            && hi_s1.vaddr == 0x1040
            && hi_s1.line_paddr == 0x8000_1040
            && hi_s1.is_release_call
            && !hi_s1.is_last_cflow
    );

    // Cycle 3: sta_s1[0] has LOW line @ 0x103E (translated PA 0x8000_103E, is_last_cflow=true), and reservation is cleared -> SC fails!
    let mut lo_s1 = hi_s1;
    let mut sc_fail = ScPollResp::default();
    sim.tick_parts(&mut [
        (id_s1, &mut || lo_s1 = s1_r.call(0)),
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
        lo_s1.valid
            && lo_s1.vaddr == 0x103E
            && lo_s1.line_paddr == 0x8000_103E
            && !lo_s1.is_release_call
            && lo_s1.is_last_cflow
    );
    assert!(sc_fail.sc_outcome == SC_STATE_FAILED && sc_fail.rd_val == 1);
}
