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
    MbCreateVecLoadOut, MbFaultStateFreeReq, MbVrfWriteBatch, MB_CREATE_VEC_LOAD_EMPTY,
    MB_IDX_NONE, MB_VRF_WRITE_BATCH_EMPTY,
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
use nova::cl::lsq_v2::store_unit::{
    ExecStoreDataReq, VecExecStoreReq, EXEC_STORE_DATA_EMPTY, VEC_EXEC_STORE_EMPTY,
};
use nova::cl::lsq_v2::types::{
    CflowBeat, PmaRegion, PmaTable, VecLsqUop, CFLOW_BEAT_EMPTY, PBMT_PMA, VEC_LSQ_UOP_EMPTY,
    VEC_MODE_UNIT_STRIDE,
};
use nova::cl::types::{FAULT_NONE, MEM_TYPE_CACHEABLE};
use ratchet::ProbeVal;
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
                seqnum: ProbeVal::new(1),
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
                seqnum: ProbeVal::new(2),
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
    assert_eq!(sub.parent.borrow().snoop_seen_count.get(), 1);

    // Commit load 0 and squash younger store (rob 2) -> verify 1-cycle recovery clears cleanly.
    sim.tick_parts(&mut [
        (id_cl, &mut || {
            cmt_ld.call(ParentCommitLoadsReq {
                tid: 0,
                youngest_seqnum: ProbeVal::new(1),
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


#[test]
fn lsqv2_s2_same_cycle_vec_load_dispatch_vacuous_exec_and_w46_free() {
    let mut sim = Sim::new();
    let sub = LsqV2Minimal::build(&mut sim, "lsqv2_s2", 7, PmaTable::default_all_cacheable());
    let sink = sim.add_named("sink_s2", LsqV2ExtSinkCL::construct());
    bind_ext_sink(&sub.parent, &sub.dtlb_probe, &sink);

    let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
    let mut ex_vld: Caller<VecExecLoadReq, ()> = Caller::unbound();
    let mut fs_free: Caller<MbFaultStateFreeReq, ()> = Caller::unbound();

    bind(&mut ins_ld, &sub.parent, LsqV2ParentCL::<24, 32, 16, 8, 1>::insert_load_ref());
    bind(&mut ex_vld, &sub.parent, LsqV2ParentCL::<24, 32, 16, 8, 1>::execute_vec_load_ref());
    bind(&mut fs_free, &sub.parent, LsqV2ParentCL::<24, 32, 16, 8, 1>::fault_state_free_ref());

    let id_il = sim.declare_external(&ins_ld);
    let id_ev = sim.declare_external(&ex_vld);
    let id_ff = sim.declare_external(&fs_free);
    sim.elaborate().expect("elaborate LsqV2Minimal S2");

    // 1. Same-cycle LMUL=2 vacuous (vl=0) vector load dispatch: uop_idx=0 and uop_idx=1.
    let mut vu0 = VEC_LSQ_UOP_EMPTY;
    vu0.isvec = true;
    vu0.ns_ls_elem = 4; // VLEN=128 / SEW=32
    vu0.vl = 0;
    vu0.vstart = 0;
    vu0.sew = 32;
    vu0.lmul_x8 = 16;
    vu0.eew = 32;
    vu0.vec_mode = VEC_MODE_UNIT_STRIDE;
    vu0.vta = true;
    vu0.vma = true;
    vu0.uop_idx = 0;
    vu0.chunk_idx = 0;
    vu0.dest_vec_reg = 40;

    let mut vu1 = vu0;
    vu1.uop_idx = 1;
    vu1.chunk_idx = 1;
    vu1.dest_vec_reg = 41;

    let mut r0 = ParentInsertLoadResp::default();
    let mut r1 = ParentInsertLoadResp::default();
    sim.tick_parts(&mut [(id_il, &mut || {
        r0 = ins_ld.call(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(10),
            pc: 0x8000_1000,
            rob_idx: 3,
            sre_id: 0,
            mem_size: 4,
            is_signed: false,
            is_lr: false,
            is_atomic: false,
            is_acquire: false,
            strictly_ordered: false,
            force_virt: false,
            dest_phys_reg: 40,
            cluster_id: 4,
            iq_local_id: 1,
            amo_sq_phys_idx: 0,
            vec_uop: vu0,
            sib_total: 2,
        });
        r1 = ins_ld.call(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(11),
            pc: 0x8000_1000,
            rob_idx: 3,
            sre_id: 0,
            mem_size: 4,
            is_signed: false,
            is_lr: false,
            is_atomic: false,
            is_acquire: false,
            strictly_ordered: false,
            force_virt: false,
            dest_phys_reg: 41,
            cluster_id: 4,
            iq_local_id: 2,
            amo_sq_phys_idx: 0,
            vec_uop: vu1,
            sib_total: 2,
        });
    })]);
    assert!(r0.accepted && r1.accepted);
    assert_ne!(r0.lq_idx, r1.lq_idx);
    sim.tick();

    // Verify MergeBuffer allocated 2 distinct slots sharing 1 fs_idx with sib_dispatched == 2,
    // and VectorLSQ latched both iq_track entries.
    let (mb0, mb1, fs_idx) = {
        let mb = sub.merge_buffer.borrow();
        let mut s0 = None;
        let mut s1 = None;
        for (i, sl) in mb.slots.iter().enumerate() {
            if sl.valid && sl.uop_idx == 0 {
                s0 = Some((i as u16, sl.fs_idx, sl.entry_id));
            } else if sl.valid && sl.uop_idx == 1 {
                s1 = Some((i as u16, sl.fs_idx, sl.entry_id));
            }
        }
        let (i0, f0, e0) = s0.expect("uop 0 MB slot allocated");
        let (i1, f1, e1) = s1.expect("uop 1 MB slot allocated");
        assert_ne!(i0, i1, "same-cycle vector load uops must get distinct mb_index");
        assert_eq!(f0, f1, "same-cycle siblings must share one fs_idx");
        assert_eq!(e0, r0.lq_idx);
        assert_eq!(e1, r1.lq_idx);
        assert!(mb.instr_fault_state[f0 as usize].valid);
        assert_eq!(mb.instr_fault_state[f0 as usize].sib_expected, 2);
        assert_eq!(mb.instr_fault_state[f0 as usize].sib_dispatched, 2);
        (i0, i1, f0)
    };
    assert_eq!(sub.vector_lsq.borrow().live_track_count(), 2);
    assert_eq!(sub.parent.borrow().state_pending_lq[0].mb_index, mb0);
    assert_eq!(sub.parent.borrow().state_pending_lq[1].mb_index, mb1);

    // 2. Execute uop 0 with mb_index = MB_IDX_NONE (resolved by Parent from state_pending_lq).
    // Since vl == 0 (vacuous), W2a vec_exec_context triggers policy fill -> ext_vrf_write,
    // ext_vec_resp, and W5 VLQ committed mark.
    let mut ev0 = VEC_EXEC_LOAD_EMPTY;
    ev0.valid = true;
    ev0.tid = 0;
    ev0.rob_idx = 3;
    ev0.uop_idx = 0;
    ev0.lq_idx = r0.lq_idx;
    ev0.mb_index = MB_IDX_NONE;
    ev0.vec_mode = VEC_MODE_UNIT_STRIDE;
    ev0.eew = 32;
    ev0.sew = 32;
    ev0.vma_mask = 0xFFFF;
    ev0.old_vd = [0xAA; 16];
    sim.tick_parts(&mut [(id_ev, &mut || {
        ex_vld.call(ev0);
    })]);
    // Pump pipeline cycles for MergeBuffer vacuous fill -> Parent W5 + ext_vec_resp.
    for _ in 0..5 {
        sim.tick();
    }
    assert!(sink.borrow().vrf_cnt >= 1, "vacuous load must emit vrf_partial_write");
    assert!(sink.borrow().vec_cnt >= 1, "vacuous load must emit ext_vec_resp");
    assert_eq!(sink.borrow().vec_resps[0].seqnum.probe_value(), 10);
    assert_eq!(sink.borrow().vec_resps[0].entry_id, r0.lq_idx);
    assert!(
        sub.vlq.borrow().entries[0].committed,
        "Parent W5 must mark VLQ entry committed on ext_vec_resp"
    );
    assert_eq!(
        sub.vector_lsq.borrow().live_track_count(),
        1,
        "free_load_on_exec must release uop 0 from VectorLSQ iq_track"
    );

    // 3. W46 fault_state_free releases instr_fault_state[fs_idx].
    sim.tick_parts(&mut [(id_ff, &mut || {
        fs_free.call(MbFaultStateFreeReq { tid: 0, fs_idx });
    })]);
    sim.tick();
    assert!(
        !sub.merge_buffer.borrow().instr_fault_state[fs_idx as usize].valid,
        "W46 fault_state_free must release instr_fault_state entry"
    );
}


#[test]
fn lsqv2_s3_unaligned_vec_load_bank_remap_and_vec_store_opt6_w19b() {
    let mut sim = Sim::new();
    let sub = LsqV2Minimal::build(&mut sim, "lsqv2_s3", 11, PmaTable::default_all_cacheable());
    let sink = sim.add_named("sink_s3", LsqV2ExtSinkCL::construct());
    bind_ext_sink(&sub.parent, &sub.dtlb_probe, &sink);

    type ParT = LsqV2ParentCL<24, 32, 16, 8, 1>;
    let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
    let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> = Caller::unbound();
    let mut ex_vld: Caller<VecExecLoadReq, ()> = Caller::unbound();
    let mut ex_vst: Caller<VecExecStoreReq, ()> = Caller::unbound();
    let mut ex_std: Caller<ExecStoreDataReq, ()> = Caller::unbound();
    let mut mmu_r: Caller<DtlbMmuResp, ()> = Caller::unbound();
    let mut va_r: Caller<DtlbVaProbeResp, ()> = Caller::unbound();
    let mut dc_lr: Caller<LoadPaResp, ()> = Caller::unbound();

    bind(&mut ins_ld, &sub.parent, ParT::insert_load_ref());
    bind(&mut ins_st, &sub.parent, ParT::insert_store_ref());
    bind(&mut ex_vld, &sub.parent, ParT::execute_vec_load_ref());
    bind(&mut ex_vst, &sub.parent, ParT::execute_vec_store_ref());
    bind(&mut ex_std, &sub.parent, ParT::execute_store_data_ref());
    bind(&mut mmu_r, &sub.dtlb_probe, DtlbProbeV2CL::<1>::dtlb_resp_ref());
    bind(&mut va_r, &sub.dtlb_probe, DtlbProbeV2CL::<1>::dcache_va_probe_resp_ref());
    bind(&mut dc_lr, &sub.parent, ParT::dcache_load_resp_ref());

    let id_il = sim.declare_external(&ins_ld);
    let id_is = sim.declare_external(&ins_st);
    let id_ev = sim.declare_external(&ex_vld);
    let id_es = sim.declare_external(&ex_vst);
    let id_ed = sim.declare_external(&ex_std);
    let id_mr = sim.declare_external(&mmu_r);
    let id_vr = sim.declare_external(&va_r);
    let id_dl = sim.declare_external(&dc_lr);
    sim.elaborate().expect("elaborate LsqV2Minimal S3");

    // 1. Unaligned vle32.v at base_vaddr=0x1004 (16B across banks 4..15 + 0..3 -> 1 cflow).
    let mut vld_uop = VEC_LSQ_UOP_EMPTY;
    vld_uop.isvec = true;
    vld_uop.ns_ls_elem = 4;
    vld_uop.vl = 4;
    vld_uop.sew = 32;
    vld_uop.eew = 32;
    vld_uop.vec_mode = VEC_MODE_UNIT_STRIDE;
    vld_uop.dest_vec_reg = 48;

    let mut r_ld = ParentInsertLoadResp::default();
    sim.tick_parts(&mut [(id_il, &mut || {
        r_ld = ins_ld.call(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(20),
            pc: 0x8000_2000,
            rob_idx: 1,
            sre_id: 0,
            mem_size: 4,
            dest_phys_reg: 48,
            vec_uop: vld_uop,
            sib_total: 1,
            ..ParentInsertLoadReq::default()
        });
    })]);
    assert!(r_ld.accepted);
    sim.tick();

    let mut ev = VEC_EXEC_LOAD_EMPTY;
    ev.valid = true;
    ev.tid = 0;
    ev.rob_idx = 1;
    ev.uop_idx = 0;
    ev.lq_idx = r_ld.lq_idx;
    ev.lq_pos = r_ld.lq_pos;
    ev.mb_index = MB_IDX_NONE;
    ev.base_vaddr = 0x1004;
    ev.vma_mask = 0xF;
    ev.vec_mode = VEC_MODE_UNIT_STRIDE;
    ev.sew = 32;
    ev.eew = 32;
    ev.vl = 4;
    sim.tick_parts(&mut [(id_ev, &mut || {
        ex_vld.call(ev);
    })]);

    let mut mmu_done = false;
    let mut dc_done = false;
    for _ in 0..20 {
        let mc = sink.borrow().mmu_cnt;
        let pc = sink.borrow().load_pa_cnt;
        if !mmu_done && mc > 0 {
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
            mmu_done = true;
        } else if !dc_done && pc > 0 {
            let preq = sink.borrow().load_pa_reqs[0];
            // Place reg byte rb into bank (4 + rb) % 16, with value 0xA0 + rb.
            let mut beat = CFLOW_BEAT_EMPTY;
            for rb in 0..16usize {
                beat.data[(4 + rb) % 16] = (0xA0 + rb) as u8;
            }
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
            dc_done = true;
        } else {
            sim.tick();
        }
        if sink.borrow().vec_cnt > 0 {
            break;
        }
    }
    assert!(mmu_done && dc_done);
    assert_eq!(sink.borrow().vec_cnt, 1);
    assert!(sink.borrow().vrf_cnt >= 1);
    let vrf_w = sink.borrow().vrf_writes[0].writes[0];
    assert_eq!(vrf_w.dest_vec_reg, 48);
    assert_eq!(vrf_w.byte_enable, 0xFFFF);
    for rb in 0..16usize {
        assert_eq!(
            vrf_w.data[rb],
            (0xA0 + rb) as u8,
            "reg byte {rb} must be remapped from bank {}",
            (4 + rb) % 16
        );
    }

    // 2. OPT-6 vse32.v (ns_ls_elem=2, base_vaddr=0x2004, vl=4 -> 1 cflow -> releases 1 credit).
    let credits_before = sub.psq.borrow().free_credits;
    let mut vst_uop = VEC_LSQ_UOP_EMPTY;
    vst_uop.isvec = true;
    vst_uop.ns_ls_elem = 2; // OPT-6
    vst_uop.vl = 4;
    vst_uop.sew = 32;
    vst_uop.eew = 32;
    vst_uop.vec_mode = VEC_MODE_UNIT_STRIDE;

    let mut r_st = ParentInsertStoreResp::default();
    sim.tick_parts(&mut [(id_is, &mut || {
        r_st = ins_st.call(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(21),
            pc: 0x8000_2004,
            rob_idx: 2,
            mem_size: 4,
            vec_uop: vst_uop,
            ..ParentInsertStoreReq::default()
        });
    })]);
    assert!(r_st.accepted && !r_st.parked_in_nsq);
    sim.tick();
    assert_eq!(sub.psq.borrow().free_credits, credits_before - 2);
    assert_eq!(sub.vector_lsq.borrow().live_track_count(), 1);

    // Send VStd first, then VecExecStoreReq -> PSQ scatters into banks (4+rb)%16, releases 1 credit,
    // marks VSQ executed, and fires W19b set_store_delivery_done.
    let mut vs_bytes = [0u8; 16];
    for rb in 0..16usize {
        vs_bytes[rb] = (0x50 + rb) as u8;
    }
    sim.tick_parts(&mut [(id_ed, &mut || {
        let mut sd = EXEC_STORE_DATA_EMPTY;
        sd.valid = true;
        sd.tid = 0;
        sd.vsq_id = r_st.vsq_id;
        sd.vsq_pos = r_st.vsq_pos;
        sd.uop_idx = 0;
        sd.is_vec = true;
        sd.vec_value = vs_bytes;
        ex_std.call(sd);
    })]);
    sim.tick_parts(&mut [(id_es, &mut || {
        let mut es = VEC_EXEC_STORE_EMPTY;
        es.valid = true;
        es.tid = 0;
        es.rob_idx = 2;
        es.uop_idx = 0;
        es.vsq_id = r_st.vsq_id;
        es.vsq_pos = r_st.vsq_pos;
        es.base_vaddr = 0x2004;
        es.vma_mask = 0xF;
        es.vec_mode = VEC_MODE_UNIT_STRIDE;
        es.sew = 32;
        es.eew = 32;
        es.vl = 4;
        es.ns_ls_elem = 2;
        ex_vst.call(es);
    })]);
    for _ in 0..5 {
        sim.tick();
    }
    assert_eq!(
        sub.psq.borrow().free_credits,
        credits_before - 1,
        "OPT-6 ns=2, ps=1 must release 1 credit"
    );
    assert!(sub.vsq.borrow().entries[0].executed, "VSQ must be marked executed");
    assert_eq!(
        sub.vector_lsq.borrow().live_track_count(),
        0,
        "W19b set_store_delivery_done must release VectorLSQ store tracking"
    );
    // Verify PSQ entry has data_valid and scattered bytes at bank (4 + rb) % 16.
    let psq_b = sub.psq.borrow();
    let e_slot = psq_b.uop_meta[0].link_head as usize;
    assert!(psq_b.entries[e_slot].data_valid);
    for rb in 0..16usize {
        assert_eq!(psq_b.entries[e_slot].data[(4 + rb) % 16], (0x50 + rb) as u8);
    }
    drop(psq_b);

    // 3. Zero-participation vector store (vl=0, ns_ls_elem=2) -> releases all 2 credits + W19b.
    let credits_pre_zp = sub.psq.borrow().free_credits;
    let mut zp_uop = vst_uop;
    zp_uop.vl = 0;
    let mut r_zp = ParentInsertStoreResp::default();
    sim.tick_parts(&mut [(id_is, &mut || {
        r_zp = ins_st.call(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(22),
            pc: 0x8000_2008,
            rob_idx: 3,
            mem_size: 4,
            vec_uop: zp_uop,
            ..ParentInsertStoreReq::default()
        });
    })]);
    assert!(r_zp.accepted);
    sim.tick();
    assert_eq!(sub.psq.borrow().free_credits, credits_pre_zp - 2);
    sim.tick_parts(&mut [(id_es, &mut || {
        let mut es = VEC_EXEC_STORE_EMPTY;
        es.valid = true;
        es.tid = 0;
        es.rob_idx = 3;
        es.uop_idx = 0;
        es.vsq_id = r_zp.vsq_id;
        es.vsq_pos = r_zp.vsq_pos;
        es.base_vaddr = 0x2000;
        es.vma_mask = 0xF;
        es.vec_mode = VEC_MODE_UNIT_STRIDE;
        es.sew = 32;
        es.eew = 32;
        es.vl = 0;
        es.ns_ls_elem = 2;
        ex_vst.call(es);
    })]);
    for _ in 0..4 {
        sim.tick();
    }
    assert_eq!(
        sub.psq.borrow().free_credits,
        credits_pre_zp,
        "zero-part vector store must release all ns_ls_elem credits"
    );
    assert!(sub.vsq.borrow().entries[1].executed);
    assert_eq!(sub.vector_lsq.borrow().live_track_count(), 0);
}
