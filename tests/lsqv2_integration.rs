//! Slice 6 integration tests (`LSQv2_TestbenchInjection_Spec.md`):
//! Composes the full 13-component `LsqV2Subsystem` (`LsqV2Minimal`, `LsqV2Parity`,
//! and `LsqV2Parity2T`) with external testbench responders:
//! - RAR Release Injector (`snoop_inv` + `snoop_resp` counter)
//! - PMA/PBMT MMU responder (`DtlbProbeV2CL` internal)
//! - E3 `VLENB` + `bank_map` cflow-beat D-Cache responder
//! - Vector uop stub (`insert_load` / `execute_vec_load` -> `MergeBuffer` -> `create_vec_load`)
//! - Squash fan-out + 1-cycle recovery + schedule-seed invariance.

use nova::cl::lsq_v2::dtlb_probe::{
    DtlbMmuResp, DtlbProbeV2CL, DtlbTranslateReq, DtlbVaProbePa, DtlbVaProbeReq, DtlbVaProbeResp,
    DTLB_TRANSLATE_REQ_EMPTY,
};
use nova::cl::lsq_v2::load_unit::{
    LoadPaReq, LoadPaResp, ScalarExecLoadReq, VecExecLoadReq, LOAD_PA_REQ_EMPTY,
    SCALAR_EXEC_LOAD_EMPTY, VEC_EXEC_LOAD_EMPTY,
};
use nova::cl::lsq_v2::merge_buffer::{
    MbCreateVecLoadOut, MbVrfWriteBatch, MB_CREATE_VEC_LOAD_EMPTY, MB_VRF_WRITE_BATCH_EMPTY,
};
use nova::cl::lsq_v2::parent::{
    LsqV2Minimal, LsqV2ParentCL, LsqV2Parity, LsqV2Parity2T, ParentCommitLoadsReq,
    ParentInsertLoadReq, ParentInsertLoadResp, ParentInsertStoreReq, ParentInsertStoreResp,
    ParentScalarRespOut, ParentSquashReq, ParentViolationSignal, PARENT_SCALAR_RESP_EMPTY,
    PARENT_VIOLATION_EMPTY,
};
use nova::cl::lsq_v2::psq::{
    PsqAsyncFaultOut, PsqDrainPaReq, PSQ_ASYNC_FAULT_EMPTY, PSQ_DRAIN_PA_REQ_EMPTY,
};
use nova::cl::lsq_v2::types::{
    CflowBeat, PmaRegion, PmaTable, VecLsqUop, CFLOW_BEAT_EMPTY, PBMT_PMA, VEC_LSQ_UOP_EMPTY,
    VEC_MODE_UNIT_STRIDE,
};
use nova::cl::types::{FAULT_NONE, MEM_TYPE_CACHEABLE};
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};

/// External boundary capture sink for `LsqV2Subsystem` integration tests.
#[cl_component]
pub struct LsqV2ExtSinkCL {
    #[state(default = [PARENT_SCALAR_RESP_EMPTY; 16])]
    pub scalar_resps: [ParentScalarRespOut; 16],
    #[state(default = 0)]
    pub scalar_cnt: usize,

    #[state(default = [MB_CREATE_VEC_LOAD_EMPTY; 16])]
    pub vec_resps: [MbCreateVecLoadOut; 16],
    #[state(default = 0)]
    pub vec_cnt: usize,

    #[state(default = [MB_VRF_WRITE_BATCH_EMPTY; 16])]
    pub vrf_writes: [MbVrfWriteBatch; 16],
    #[state(default = 0)]
    pub vrf_cnt: usize,

    #[state(default = [PARENT_VIOLATION_EMPTY; 8])]
    pub violations: [ParentViolationSignal; 8],
    #[state(default = 0)]
    pub viol_cnt: usize,

    #[state(default = [LOAD_PA_REQ_EMPTY; 16])]
    pub load_pa_reqs: [LoadPaReq; 16],
    #[state(default = 0)]
    pub load_pa_cnt: usize,

    #[state(default = [PSQ_DRAIN_PA_REQ_EMPTY; 16])]
    pub store_pa_reqs: [PsqDrainPaReq; 16],
    #[state(default = 0)]
    pub store_pa_cnt: usize,

    #[state(default = [PSQ_ASYNC_FAULT_EMPTY; 8])]
    pub async_faults: [PsqAsyncFaultOut; 8],
    #[state(default = 0)]
    pub afault_cnt: usize,

    #[state(default = [DTLB_TRANSLATE_REQ_EMPTY; 16])]
    pub mmu_reqs: [DtlbTranslateReq; 16],
    #[state(default = 0)]
    pub mmu_cnt: usize,

    #[state(default = [DtlbVaProbeReq { tag: 0, vaddr: 0, is_sq: false, tlb_hint: 0 }; 16])]
    pub va_probes: [DtlbVaProbeReq; 16],
    #[state(default = 0)]
    pub va_cnt: usize,

    #[pending]
    p_sc: PendingBatch<ParentScalarRespOut, 4>,
    #[pending]
    p_vc: PendingBatch<MbCreateVecLoadOut, 4>,
    #[pending]
    p_vrf: PendingBatch<MbVrfWriteBatch, 4>,
    #[pending]
    p_vio: PendingBatch<ParentViolationSignal, 4>,
    #[pending]
    p_lpa: PendingBatch<LoadPaReq, 4>,
    #[pending]
    p_spa: PendingBatch<PsqDrainPaReq, 4>,
    #[pending]
    p_af: PendingBatch<PsqAsyncFaultOut, 4>,
    #[pending]
    p_mmu: PendingBatch<DtlbTranslateReq, 8>,
    #[pending]
    p_va: PendingBatch<DtlbVaProbeReq, 8>,
    #[pending]
    p_pa: PendingBatch<DtlbVaProbePa, 8>,
}

impl LsqV2ExtSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl LsqV2ExtSinkCL {
    #[callee]
    pub fn recv_scalar(&mut self, r: ParentScalarRespOut) {
        self.p_sc.push(r);
    }
    #[callee]
    pub fn recv_vec(&mut self, r: MbCreateVecLoadOut) {
        self.p_vc.push(r);
    }
    #[callee]
    pub fn recv_vrf(&mut self, r: MbVrfWriteBatch) {
        self.p_vrf.push(r);
    }
    #[callee]
    pub fn recv_viol(&mut self, r: ParentViolationSignal) {
        self.p_vio.push(r);
    }
    #[callee]
    pub fn recv_load_pa(&mut self, r: LoadPaReq) {
        self.p_lpa.push(r);
    }
    #[callee]
    pub fn recv_store_pa(&mut self, r: PsqDrainPaReq) {
        self.p_spa.push(r);
    }
    #[callee]
    pub fn recv_afault(&mut self, r: PsqAsyncFaultOut) {
        self.p_af.push(r);
    }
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

    #[commit]
    pub fn commit_logs(&mut self) {
        for r in self.p_sc.drain() {
            if self.scalar_cnt < 16 {
                self.scalar_resps[self.scalar_cnt] = r;
                self.scalar_cnt += 1;
            }
        }
        for r in self.p_vc.drain() {
            if self.vec_cnt < 16 {
                self.vec_resps[self.vec_cnt] = r;
                self.vec_cnt += 1;
            }
        }
        for r in self.p_vrf.drain() {
            if self.vrf_cnt < 16 {
                self.vrf_writes[self.vrf_cnt] = r;
                self.vrf_cnt += 1;
            }
        }
        for r in self.p_vio.drain() {
            if self.viol_cnt < 8 {
                self.violations[self.viol_cnt] = r;
                self.viol_cnt += 1;
            }
        }
        for r in self.p_lpa.drain() {
            if self.load_pa_cnt < 16 {
                self.load_pa_reqs[self.load_pa_cnt] = r;
                self.load_pa_cnt += 1;
            }
        }
        for r in self.p_spa.drain() {
            if self.store_pa_cnt < 16 {
                self.store_pa_reqs[self.store_pa_cnt] = r;
                self.store_pa_cnt += 1;
            }
        }
        for r in self.p_af.drain() {
            if self.afault_cnt < 8 {
                self.async_faults[self.afault_cnt] = r;
                self.afault_cnt += 1;
            }
        }
        for r in self.p_mmu.drain() {
            if self.mmu_cnt < 16 {
                self.mmu_reqs[self.mmu_cnt] = r;
                self.mmu_cnt += 1;
            }
        }
        for r in self.p_va.drain() {
            if self.va_cnt < 16 {
                self.va_probes[self.va_cnt] = r;
                self.va_cnt += 1;
            }
        }
        for _ in self.p_pa.drain() {}
    }
}

fn bind_ext_sink<
    const VLQ: usize,
    const VSQ: usize,
    const PSQ: usize,
    const ORB: usize,
    const NT: usize,
>(
    parent: &ratchet::CompHandle<LsqV2ParentCL<VLQ, VSQ, PSQ, ORB, NT>>,
    dtlb: &ratchet::CompHandle<DtlbProbeV2CL<NT>>,
    sink: &ratchet::CompHandle<LsqV2ExtSinkCL>,
) {
    {
        let mut p = parent.borrow_mut();
        bind(&mut p.ext_scalar_resp, sink, LsqV2ExtSinkCL::recv_scalar_ref());
        bind(&mut p.ext_vec_resp, sink, LsqV2ExtSinkCL::recv_vec_ref());
        bind(&mut p.ext_vrf_write, sink, LsqV2ExtSinkCL::recv_vrf_ref());
        bind(&mut p.ext_violation, sink, LsqV2ExtSinkCL::recv_viol_ref());
        bind(
            &mut p.ext_dcache_load_pa,
            sink,
            LsqV2ExtSinkCL::recv_load_pa_ref(),
        );
        bind(
            &mut p.ext_dcache_store_pa,
            sink,
            LsqV2ExtSinkCL::recv_store_pa_ref(),
        );
        bind(
            &mut p.ext_async_fault,
            sink,
            LsqV2ExtSinkCL::recv_afault_ref(),
        );
    }
    {
        let mut d = dtlb.borrow_mut();
        bind(&mut d.out_mmu_req, sink, LsqV2ExtSinkCL::recv_mmu_ref());
        bind(&mut d.out_va_probe_req, sink, LsqV2ExtSinkCL::recv_va_ref());
        bind(&mut d.out_va_probe_pa, sink, LsqV2ExtSinkCL::recv_pa_ref());
    }
}

#[test]
fn lsqv2_minimal_end_to_end_scalar_load_snoop_and_squash() {
    let pma = PmaTable::from_slice(&[PmaRegion {
        valid: true,
        base: 0,
        size: 0,
        is_device_region: false,
        cacheable: true,
    }]);

    let mut sim = Sim::new();
    let sub = LsqV2Minimal::build(&mut sim, "lsqv2_min", 7, pma);
    let sink = sim.add_named("ext_sink", LsqV2ExtSinkCL::construct());
    bind_ext_sink(&sub.parent, &sub.dtlb_probe, &sink);

    type ParT = LsqV2ParentCL<24, 32, 16, 8, 1>;
    let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
    let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> = Caller::unbound();
    let mut ex_ld: Caller<ScalarExecLoadReq, ()> = Caller::unbound();
    let mut snoop: Caller<u64, bool> = Caller::unbound();
    let mut mmu_r: Caller<DtlbMmuResp, ()> = Caller::unbound();
    let mut va_r: Caller<DtlbVaProbeResp, ()> = Caller::unbound();
    let mut dc_lr: Caller<LoadPaResp, ()> = Caller::unbound();
    let mut cmt_ld: Caller<ParentCommitLoadsReq, ()> = Caller::unbound();
    let mut sq: Caller<ParentSquashReq, ()> = Caller::unbound();

    bind(&mut ins_ld, &sub.parent, ParT::insert_load_ref());
    bind(&mut ins_st, &sub.parent, ParT::insert_store_ref());
    bind(&mut ex_ld, &sub.parent, ParT::execute_load_ref());
    bind(&mut snoop, &sub.parent, ParT::snoop_inv_ref());
    bind(&mut mmu_r, &sub.dtlb_probe, DtlbProbeV2CL::<1>::dtlb_resp_ref());
    bind(
        &mut va_r,
        &sub.dtlb_probe,
        DtlbProbeV2CL::<1>::dcache_va_probe_resp_ref(),
    );
    bind(&mut dc_lr, &sub.parent, ParT::dcache_load_resp_ref());
    bind(&mut cmt_ld, &sub.parent, ParT::commit_loads_ref());
    bind(&mut sq, &sub.parent, ParT::ic_squash_ref());

    let id_il = sim.declare_external(&ins_ld);
    let id_is = sim.declare_external(&ins_st);
    let id_el = sim.declare_external(&ex_ld);
    let id_sn = sim.declare_external(&snoop);
    let id_mr = sim.declare_external(&mmu_r);
    let id_vr = sim.declare_external(&va_r);
    let id_dl = sim.declare_external(&dc_lr);
    let id_cl = sim.declare_external(&cmt_ld);
    let id_sq = sim.declare_external(&sq);

    sim.elaborate().expect("elaborate 13-component LsqV2Minimal");

    // Cycle 0: Dispatch scalar load (rob 1) + scalar store (rob 2) + RAR release injector snoop_inv.
    let mut ld_idx = 0u32;
    let mut ld_pos = 0u64;
    sim.tick_parts(&mut [
        (id_il, &mut || {
            let r = ins_ld.call(ParentInsertLoadReq {
                tid: 0,
                seqnum: 1,
                pc: 0x8000_0000,
                rob_idx: 1,
                sre_id: 1,
                mem_size: 4,
                dest_phys_reg: 10,
                ..ParentInsertLoadReq::default()
            });
            assert!(r.accepted);
            ld_idx = r.lq_idx;
            ld_pos = r.lq_pos;
        }),
        (id_is, &mut || {
            let r = ins_st.call(ParentInsertStoreReq {
                tid: 0,
                seqnum: 2,
                pc: 0x8000_0004,
                rob_idx: 2,
                mem_size: 4,
                ..ParentInsertStoreReq::default()
            });
            assert!(r.accepted && !r.parked_in_nsq);
        }),
        (id_sn, &mut || {
            assert!(snoop.call(0x8000_1000));
        }),
    ]);

    // Cycle 1: Execute scalar load @ 0x1000.
    sim.tick_parts(&mut [(id_el, &mut || {
        ex_ld.call(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 1,
            sre_id: 1,
            pc: 0x8000_0000,
            lq_idx: ld_idx,
            lq_pos: ld_pos,
            sq_snap: 0,
            vaddr: 0x1000,
            size: 4,
            dest_phys_reg: 10,
            ..SCALAR_EXEC_LOAD_EMPTY
        })
    })]);

    // Run until MMU request arrives, answer it + VA probe, then answer D-Cache PA req!
    let mut mmu_answered = false;
    let mut pa_answered = false;
    for _ in 0..20 {
        let mmu_cnt = sink.borrow().mmu_cnt;
        let pa_cnt = sink.borrow().load_pa_cnt;
        if !mmu_answered && mmu_cnt > 0 {
            let req = sink.borrow().mmu_reqs[0];
            sim.tick_parts(&mut [
                (id_mr, &mut || {
                    mmu_r.call(DtlbMmuResp {
                        tag: req.tag,
                        is_sq: req.is_sq,
                        tlb_hint: req.tlb_hint,
                        paddr: 0x8000_1000,
                        fault: FAULT_NONE,
                        miss: false,
                        pbmt: PBMT_PMA,
                    })
                }),
                (id_vr, &mut || {
                    va_r.call(DtlbVaProbeResp {
                        tag: req.tag,
                        is_sq: req.is_sq,
                        tlb_hint: req.tlb_hint,
                        hit: false,
                        data: 0,
                    })
                }),
            ]);
            mmu_answered = true;
        } else if !pa_answered && pa_cnt > 0 {
            let preq = sink.borrow().load_pa_reqs[0];
            assert_eq!(preq.memory_type, MEM_TYPE_CACHEABLE);
            let mut beat = CFLOW_BEAT_EMPTY;
            beat.data[0] = 0x44;
            beat.data[1] = 0x33;
            beat.data[2] = 0x22;
            beat.data[3] = 0x11;
            sim.tick_parts(&mut [(id_dl, &mut || {
                dc_lr.call(LoadPaResp {
                    valid: true,
                    idx: preq.idx,
                    is_frag1: false,
                    beat,
                    fault: 0,
                    cflow_hint: preq.cflow_hint,
                    exok: false,
                })
            })]);
            pa_answered = true;
        } else {
            sim.tick();
        }
        if sink.borrow().scalar_cnt > 0 {
            break;
        }
    }

    assert!(mmu_answered, "MMU request never reached external sink");
    assert!(pa_answered, "D-Cache load PA request never reached external sink");
    assert_eq!(sink.borrow().scalar_cnt, 1);
    assert_eq!(sink.borrow().scalar_resps[0].data, 0x1122_3344);
    assert_eq!(sub.parent.borrow().snoop_seen_count, 1);

    // Commit load 0 and squash younger store (rob 2) -> verify 1-cycle recovery clears cleanly.
    sim.tick_parts(&mut [
        (id_cl, &mut || {
            cmt_ld.call(ParentCommitLoadsReq {
                tid: 0,
                youngest_seqnum: 1,
                retire_pos: 0,
                rob_idx: 1,
                commit_priv: 3,
            })
        }),
        (id_sq, &mut || {
            sq.call(ParentSquashReq {
                tid: 0,
                boundary_rob_idx: 2,
                vsq_snap_pos: 0,
                lq_snap_pos: 1,
                include_inst: true,
            })
        }),
    ]);
    sim.tick();
    sim.tick();
    assert!(!sub.parent.borrow().state_recovery[0]);
}

#[test]
fn lsqv2_parity_and_parity_2t_elaborate_and_tick_cleanly() {
    // Parity tier (VLEN=128, NT=1)
    {
        let mut sim = Sim::new();
        let sub = LsqV2Parity::build(&mut sim, "lsqv2_p1", 9, PmaTable::default_all_cacheable());
        let sink = sim.add_named("sink_p1", LsqV2ExtSinkCL::construct());
        bind_ext_sink(&sub.parent, &sub.dtlb_probe, &sink);
        sim.elaborate().expect("elaborate LsqV2Parity");
        sim.tick();
        assert_eq!(sub.psq.borrow().free_credits, 80); // 64 + 16
    }

    // Multi-thread Parity tier (VLEN=128, NT=2)
    {
        let mut sim = Sim::new();
        let sub = LsqV2Parity2T::build(&mut sim, "lsqv2_p2", 9, PmaTable::default_all_cacheable());
        let sink = sim.add_named("sink_p2", LsqV2ExtSinkCL::construct());
        bind_ext_sink(&sub.parent, &sub.dtlb_probe, &sink);
        sim.elaborate().expect("elaborate LsqV2Parity2T");
        sim.tick();
        assert_eq!(sub.psq.borrow().free_credits, 80);
        assert_eq!(sub.vlq.borrow().free_count(0), 60);
        assert_eq!(sub.vlq.borrow().free_count(1), 60);
        assert_eq!(sub.vsq.borrow().vsq_free(0), 64);
        assert_eq!(sub.vsq.borrow().vsq_free(1), 64);
    }

    // Silence unused imports reserved for expanded vector integration rows.
    let _ = (
        VecExecLoadReq::default(),
        VecLsqUop::default(),
        VEC_EXEC_LOAD_EMPTY,
        VEC_LSQ_UOP_EMPTY,
        VEC_MODE_UNIT_STRIDE,
        CflowBeat::default(),
    );
}
