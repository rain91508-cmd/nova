//! Slice 6 integration tests (`LSQv2_TestbenchInjection_Spec.md`):
//! Composes the full 12-component `LsqV2Subsystem` (`LsqV2Minimal`, `LsqV2Parity`,
//! and `LsqV2Parity2T`) with external testbench responders:
//! - RAR Release Injector (`snoop_inv` + `snoop_resp` counter)
//! - Direct data TLB responder on the parent lane port
//! - E3 `VLENB` + `bank_map` cflow-beat D-Cache responder
//! - Vector uop stub (`insert_load` / `execute_vec_load` -> `MergeBuffer` -> `create_vec_load`)
//! - Squash fan-out + 1-cycle recovery + schedule-seed invariance.

use nova::cl::lsq_v2::load_unit::{
    LoadPaReq, LoadPaResp, ScalarExecLoadReq, VecExecLoadReq, LOAD_PA_REQ_EMPTY,
    SCALAR_EXEC_LOAD_EMPTY, VEC_EXEC_LOAD_EMPTY,
};
use nova::cl::lsq_v2::merge_buffer::{
    MbCreateVecLoadOut, MbVrfWriteBatch, MB_CREATE_VEC_LOAD_EMPTY, MB_IDX_NONE,
    MB_VRF_WRITE_BATCH_EMPTY,
};
use nova::cl::lsq_v2::parent::{
    LsqV2Minimal, LsqV2ParentCL, LsqV2Parity, LsqV2Parity2T, ParentCommitLoadsReq,
    ParentCommitStoresReq, ParentInsertLoadReq, ParentInsertLoadResp, ParentInsertStoreReq,
    ParentInsertStoreResp, ParentScalarRespOut, ParentSquashReq, ParentViolationSignal,
    PARENT_SCALAR_RESP_EMPTY, PARENT_VIOLATION_EMPTY,
};
use nova::cl::lsq_v2::psq::{
    PsqAsyncFaultOut, PsqDrainPaReq, PSQ_ASYNC_FAULT_EMPTY, PSQ_DRAIN_PA_REQ_EMPTY,
};
use nova::cl::lsq_v2::store_unit::{
    ExecStoreDataReq, VecExecStoreReq, EXEC_STORE_DATA_EMPTY, VEC_EXEC_STORE_EMPTY,
};
use nova::cl::lsq_v2::types::{
    CflowBeat, DtlbTranslateReq, DtlbTranslateResult, VecLsqUop, CFLOW_BEAT_EMPTY,
    DTLB_TRANSLATE_REQ_EMPTY, VEC_LSQ_UOP_EMPTY, VEC_MODE_UNIT_STRIDE,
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
    #[state(default = [(0, 0); 16])]
    pub kill_rcs: [(usize, usize); 16],
    #[state(default = 0)]
    pub kill_rc_cnt: usize,
    #[state(default = [(0, 0, false); 16])]
    pub store_replays: [(usize, u64, bool); 16],
    #[state(default = 0)]
    pub store_replay_cnt: usize,

    #[state(default = [DTLB_TRANSLATE_REQ_EMPTY; 16])]
    pub mmu_reqs: [DtlbTranslateReq; 16],
    #[state(default = 0)]
    pub mmu_cnt: usize,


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
    p_kill_rc: PendingBatch<(usize, usize), 8>,
    #[pending]
    p_store_replay: PendingBatch<(usize, u64, bool), 8>,
    #[pending]
    p_mmu: PendingBatch<DtlbTranslateReq, 8>,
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
    pub fn recv_kill_rc(&mut self, r: (usize, usize)) {
        self.p_kill_rc.push(r);
    }
    #[callee]
    pub fn recv_store_replay(&mut self, r: (usize, u64, bool)) {
        self.p_store_replay.push(r);
    }
    #[callee]
    pub fn recv_mmu(&mut self, r: DtlbTranslateReq) {
        self.p_mmu.push(r);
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
        for kr in self.p_kill_rc.drain() {
            if self.kill_rc_cnt < 16 {
                self.kill_rcs[self.kill_rc_cnt] = kr;
                self.kill_rc_cnt += 1;
            }
        }
        for sr in self.p_store_replay.drain() {
            if self.store_replay_cnt < 16 {
                self.store_replays[self.store_replay_cnt] = sr;
                self.store_replay_cnt += 1;
            }
        }
        for r in self.p_mmu.drain() {
            if self.mmu_cnt < 16 {
                self.mmu_reqs[self.mmu_cnt] = r;
                self.mmu_cnt += 1;
            }
        }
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
    sink: &ratchet::CompHandle<LsqV2ExtSinkCL>,
) {
    {
        let mut p = parent.borrow_mut();
        bind(
            &mut p.ext_scalar_resp,
            sink,
            LsqV2ExtSinkCL::recv_scalar_ref(),
        );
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
        bind(&mut p.ext_kill_rc, sink, LsqV2ExtSinkCL::recv_kill_rc_ref());
        bind(
            &mut p.ext_store_replay,
            sink,
            LsqV2ExtSinkCL::recv_store_replay_ref(),
        );
    }
    {
        let mut p = parent.borrow_mut();
        bind(&mut p.ext_dtlb_req, sink, LsqV2ExtSinkCL::recv_mmu_ref());
    }
}

#[test]
fn lsqv2_minimal_end_to_end_scalar_load_snoop_and_squash() {
    let mut sim = Sim::new();
    let sub = LsqV2Minimal::build(&mut sim, "lsqv2_min", 7);
    let sink = sim.add_named("ext_sink", LsqV2ExtSinkCL::construct());
    bind_ext_sink(&sub.parent, &sink);

    type ParT = LsqV2ParentCL<24, 32, 16, 8, 1>;
    let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
    let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> = Caller::unbound();
    let mut ex_ld: Caller<ScalarExecLoadReq, ()> = Caller::unbound();
    let mut snoop: Caller<u64, bool> = Caller::unbound();
    let mut mmu_r: Caller<DtlbTranslateResult, ()> = Caller::unbound();
    let mut dc_lr: Caller<LoadPaResp, ()> = Caller::unbound();
    let mut cmt_ld: Caller<ParentCommitLoadsReq, ()> = Caller::unbound();
    let mut sq: Caller<ParentSquashReq, ()> = Caller::unbound();

    bind(&mut ins_ld, &sub.parent, ParT::insert_load_ref());
    bind(&mut ins_st, &sub.parent, ParT::insert_store_ref());
    bind(&mut ex_ld, &sub.parent, ParT::execute_load_ref());
    bind(&mut snoop, &sub.parent, ParT::snoop_inv_ref());
    bind(&mut mmu_r, &sub.parent, ParT::dtlb_result_ref());
    bind(&mut dc_lr, &sub.parent, ParT::dcache_load_resp_ref());
    bind(&mut cmt_ld, &sub.parent, ParT::commit_loads_ref());
    bind(&mut sq, &sub.parent, ParT::ic_squash_ref());

    let id_il = sim.declare_external(&ins_ld);
    let id_is = sim.declare_external(&ins_st);
    let id_el = sim.declare_external(&ex_ld);
    let id_sn = sim.declare_external(&snoop);
    let id_mr = sim.declare_external(&mmu_r);
    let id_dl = sim.declare_external(&dc_lr);
    let id_cl = sim.declare_external(&cmt_ld);
    let id_sq = sim.declare_external(&sq);

    sim.elaborate().expect("elaborate 12-component LsqV2Minimal");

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
            assert!(r.accepted);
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

    // Run until the direct data TLB request arrives, answer it, then answer D-Cache PA req.
    let mut mmu_answered = false;
    let mut pa_answered = false;
    for _ in 0..20 {
        let mmu_cnt = sink.borrow().mmu_cnt;
        let pa_cnt = sink.borrow().load_pa_cnt;
        if !mmu_answered && mmu_cnt > 0 {
            let req = sink.borrow().mmu_reqs[0];
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0x8000_1000,
                    fault: FAULT_NONE,
                    l1_hit: true,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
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
        let sub = LsqV2Parity::build(&mut sim, "lsqv2_p1", 9);
        let sink = sim.add_named("sink_p1", LsqV2ExtSinkCL::construct());
        bind_ext_sink(&sub.parent, &sink);
        sim.elaborate().expect("elaborate LsqV2Parity");
        sim.tick();
        assert_eq!(sub.psq.borrow().free_credits, 80); // 64 + 16
    }

    // Multi-thread Parity tier (VLEN=128, NT=2)
    {
        let mut sim = Sim::new();
        let sub = LsqV2Parity2T::build(&mut sim, "lsqv2_p2", 9);
        let sink = sim.add_named("sink_p2", LsqV2ExtSinkCL::construct());
        bind_ext_sink(&sub.parent, &sink);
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
    let sub = LsqV2Minimal::build(&mut sim, "lsqv2_s2", 7);
    let sink = sim.add_named("sink_s2", LsqV2ExtSinkCL::construct());
    bind_ext_sink(&sub.parent, &sink);

    let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
    let mut ex_vld: Caller<VecExecLoadReq, ()> = Caller::unbound();
    let mut cmt_ld: Caller<ParentCommitLoadsReq, ()> = Caller::unbound();

    bind(
        &mut ins_ld,
        &sub.parent,
        LsqV2ParentCL::<24, 32, 16, 8, 1>::insert_load_ref(),
    );
    bind(
        &mut ex_vld,
        &sub.parent,
        LsqV2ParentCL::<24, 32, 16, 8, 1>::execute_vec_load_ref(),
    );
    bind(
        &mut cmt_ld,
        &sub.parent,
        LsqV2ParentCL::<24, 32, 16, 8, 1>::commit_loads_ref(),
    );

    let id_il = sim.declare_external(&ins_ld);
    let id_ev = sim.declare_external(&ex_vld);
    let id_cl = sim.declare_external(&cmt_ld);
    sim.elaborate().expect("elaborate LsqV2Minimal S2");

    // 1. Same-cycle LMUL=2 vacuous (vl=0) vector load dispatch: uop_idx=0 and uop_idx=1.
    // Per-uop ROB (ADR-0011): sibling rob_idx = base 3 + uop_idx.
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
            load_execute: false,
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
            rob_idx: 4,
            sre_id: 0,
            mem_size: 4,
            is_signed: false,
            is_lr: false,
            is_atomic: false,
            is_acquire: false,
            strictly_ordered: false,
            force_virt: false,
            load_execute: false,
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

    // 3. Execute uop 1 vacuously, then retire both siblings:
    // the Parent auto-fires W46 on commit release of the last
    // sibling (no external fault_state_free callee exists).
    let mut ev1 = ev0;
    ev1.rob_idx = 4;
    ev1.uop_idx = 1;
    ev1.lq_idx = r1.lq_idx;
    ev1.lq_pos = r1.lq_pos;
    sim.tick_parts(&mut [(id_ev, &mut || {
        ex_vld.call(ev1);
    })]);
    for _ in 0..5 {
        sim.tick();
    }
    assert!(
        sub.merge_buffer.borrow().instr_fault_state[fs_idx as usize].valid,
        "fault record must stay live until the last sibling retires"
    );
    sim.tick_parts(&mut [(id_cl, &mut || {
        cmt_ld.call(ParentCommitLoadsReq {
            tid: 0,
            youngest_seqnum: ProbeVal::new(11),
            retire_pos: r1.lq_pos as i64,
            rob_idx: 4,
            commit_priv: 3,
        })
    })]);
    for _ in 0..4 {
        sim.tick();
    }
    assert!(
        !sub.merge_buffer.borrow().instr_fault_state[fs_idx as usize].valid,
        "W46 auto-fire on last-sibling commit must release instr_fault_state entry"
    );
}


#[test]
fn lsqv2_s3_unaligned_vec_load_bank_remap_and_vec_store_opt6_w19b() {
    let mut sim = Sim::new();
    let sub = LsqV2Minimal::build(&mut sim, "lsqv2_s3", 11);
    let sink = sim.add_named("sink_s3", LsqV2ExtSinkCL::construct());
    bind_ext_sink(&sub.parent, &sink);

    type ParT = LsqV2ParentCL<24, 32, 16, 8, 1>;
    let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
    let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> = Caller::unbound();
    let mut ex_vld: Caller<VecExecLoadReq, ()> = Caller::unbound();
    let mut ex_vst: Caller<VecExecStoreReq, ()> = Caller::unbound();
    let mut ex_std: Caller<ExecStoreDataReq, ()> = Caller::unbound();
    let mut mmu_r: Caller<DtlbTranslateResult, ()> = Caller::unbound();
    let mut dc_lr: Caller<LoadPaResp, ()> = Caller::unbound();

    bind(&mut ins_ld, &sub.parent, ParT::insert_load_ref());
    bind(&mut ins_st, &sub.parent, ParT::insert_store_ref());
    bind(&mut ex_vld, &sub.parent, ParT::execute_vec_load_ref());
    bind(&mut ex_vst, &sub.parent, ParT::execute_vec_store_ref());
    bind(&mut ex_std, &sub.parent, ParT::execute_store_data_ref());
    bind(&mut mmu_r, &sub.parent, ParT::dtlb_result_ref());
    bind(&mut dc_lr, &sub.parent, ParT::dcache_load_resp_ref());

    let id_il = sim.declare_external(&ins_ld);
    let id_is = sim.declare_external(&ins_st);
    let id_ev = sim.declare_external(&ex_vld);
    let id_es = sim.declare_external(&ex_vst);
    let id_ed = sim.declare_external(&ex_std);
    let id_mr = sim.declare_external(&mmu_r);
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
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0x8000_1000,
                    fault: FAULT_NONE,
                    l1_hit: true,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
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
    assert!(r_st.accepted);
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
    let mut st_mmu_served = 1usize; // mmu_reqs[0] was the earlier vector load
    for _ in 0..16 {
        let mc = sink.borrow().mmu_cnt;
        if st_mmu_served < mc {
            let req = sink.borrow().mmu_reqs[st_mmu_served];
            st_mmu_served += 1;
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0x8000_2000 | (req.vaddr & 0xFFF),
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else {
            sim.tick();
        }
        if sub.vsq.borrow().entries[0].executed {
            break;
        }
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


#[test]
fn lsqv2_s1_scalar_sta_translate_std_park_and_stlf_hit() {
    use nova::cl::lsq_v2::store_unit::{ScalarExecStoreAddrReq, SCALAR_EXEC_STORE_ADDR_EMPTY};
    let mut sim = Sim::new();
    let sub = LsqV2Minimal::build(&mut sim, "lsqv2_s1_stlf", 16);
    let sink = sim.add_named("ext_sink", LsqV2ExtSinkCL::construct());
    bind_ext_sink(&sub.parent, &sink);

    type Par = LsqV2ParentCL<24, 32, 16, 8, 1>;
    let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
    let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> = Caller::unbound();
    let mut ex_ld: Caller<ScalarExecLoadReq, ()> = Caller::unbound();
    let mut ex_sta: Caller<ScalarExecStoreAddrReq, ()> = Caller::unbound();
    let mut ex_std: Caller<ExecStoreDataReq, ()> = Caller::unbound();
    let mut mmu_r: Caller<DtlbTranslateResult, ()> = Caller::unbound();

    bind(&mut ins_ld, &sub.parent, Par::insert_load_ref());
    bind(&mut ins_st, &sub.parent, Par::insert_store_ref());
    bind(&mut ex_ld, &sub.parent, Par::execute_load_ref());
    bind(&mut ex_sta, &sub.parent, Par::execute_store_addr_ref());
    bind(&mut ex_std, &sub.parent, Par::execute_store_data_ref());
    bind(&mut mmu_r, &sub.parent, Par::dtlb_result_ref());

    let id_il = sim.declare_external(&ins_ld);
    let id_is = sim.declare_external(&ins_st);
    let id_el = sim.declare_external(&ex_ld);
    let id_es = sim.declare_external(&ex_sta);
    let id_ed = sim.declare_external(&ex_std);
    let id_mr = sim.declare_external(&mmu_r);
    sim.elaborate().expect("elaborate S1 STLF test");

    // 1. Dispatch scalar store (vsq_id=0, rob=1) and younger scalar load (rob=2, sq_snap=1).
    let mut r_st = ParentInsertStoreResp::default();
    let mut r_ld = ParentInsertLoadResp::default();
    sim.tick_parts(&mut [(id_is, &mut || {
        r_st = ins_st.call(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(10),
            pc: 0x8000_0100,
            rob_idx: 1,
            mem_size: 4,
            ..ParentInsertStoreReq::default()
        });
    })]);
    assert!(r_st.accepted);
    sim.tick_parts(&mut [(id_il, &mut || {
        r_ld = ins_ld.call(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(11),
            pc: 0x8000_0104,
            rob_idx: 2,
            sre_id: 0,
            mem_size: 4,
            is_signed: true,
            dest_phys_reg: 12,
            ..ParentInsertLoadReq::default()
        });
    })]);
    assert!(r_ld.accepted);

    // 2. Deliver scalar STD *before* STA (tests WD_FORM_PARK -> scatter at write_addr).
    sim.tick_parts(&mut [(id_ed, &mut || {
        ex_std.call(ExecStoreDataReq {
            valid: true,
            is_vec: false,
            tid: 0,
            vsq_id: r_st.vsq_id,
            vsq_pos: r_st.vsq_pos,
            uop_idx: 0,
            scalar_data: 0xDEAD_BEEF,
            vec_value: [0; 16],
            is_cross_line: false,
            cbo_zero: false,
        });
    })]);

    // 3. Issue scalar STA at non-identity VA 0x1000_0004 (translates to PA 0x8000_2004).
    sim.tick_parts(&mut [(id_es, &mut || {
        ex_sta.call(ScalarExecStoreAddrReq {
            valid: true,
            tid: 0,
            vsq_id: r_st.vsq_id,
            vsq_pos: r_st.vsq_pos,
            vaddr: 0x1000_0004,
            size: 4,
            rob_idx: 1,
            pc: 0x8000_0100,
            ..SCALAR_EXEC_STORE_ADDR_EMPTY
        });
    })]);

    let mut mmu_idx = 0usize;
    for _ in 0..16 {
        let mc = sink.borrow().mmu_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            assert!(req.is_sq && req.vaddr == 0x1000_0004);
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0x8000_2004,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else {
            sim.tick();
        }
        if sub.vsq.borrow().entries[0].executed && sink.borrow().scalar_cnt >= 1 {
            break;
        }
    }
    assert!(sub.vsq.borrow().entries[0].executed, "scalar STA must mark VSQ executed");
    assert_eq!(sink.borrow().scalar_cnt, 1, "scalar STA must emit ext_scalar_resp");
    assert!(!sink.borrow().scalar_resps[0].fault.fault_valid);
    {
        let psq_b = sub.psq.borrow();
        let slot = psq_b.uop_meta[0].link_head as usize;
        assert_eq!(psq_b.entries[slot].line_paddr, 0x8000_2004);
        assert!(psq_b.entries[slot].data_valid, "parked scalar STD must scatter at write_addr");
    }

    // 4. Issue scalar load to same VA 0x1000_0004 -> PA 0x8000_2004 -> must complete via W3 PSQ STLF hit!
    sim.tick_parts(&mut [(id_el, &mut || {
        ex_ld.call(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 2,
            sre_id: 0,
            pc: 0x8000_0104,
            lq_idx: r_ld.lq_idx,
            lq_pos: r_ld.lq_pos,
            sq_snap: r_st.vsq_id + 1,
            vaddr: 0x1000_0004,
            size: 4,
            is_signed: true,
            dest_phys_reg: 12,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
    })]);
    for _ in 0..20 {
        let mc = sink.borrow().mmu_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0x8000_2004,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else {
            sim.tick();
        }
        if sink.borrow().scalar_cnt >= 2 {
            break;
        }
    }
    assert_eq!(sink.borrow().scalar_cnt, 2, "scalar load must complete via STLF hit");
    let ld_resp = sink.borrow().scalar_resps[1];
    assert_eq!(ld_resp.dest_phys_reg, 12);
    assert_eq!(ld_resp.data, 0xFFFF_FFFF_DEAD_BEEFu64, "sign-extended 32-bit STLF data");
}

#[test]
fn lsqv2_s1_scalar_cross_line_split_load_and_store_fault() {
    use nova::cl::lsq_v2::store_unit::{ScalarExecStoreAddrReq, SCALAR_EXEC_STORE_ADDR_EMPTY};
    let mut sim = Sim::new();
    use nova::cl::types::FaultInfo;
    let sub = LsqV2Minimal::build(&mut sim, "lsqv2_s1_split", 16);
    let sink = sim.add_named("ext_sink", LsqV2ExtSinkCL::construct());
    bind_ext_sink(&sub.parent, &sink);

    type Par = LsqV2ParentCL<24, 32, 16, 8, 1>;
    let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
    let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> = Caller::unbound();
    let mut ex_ld: Caller<ScalarExecLoadReq, ()> = Caller::unbound();
    let mut ex_sta: Caller<ScalarExecStoreAddrReq, ()> = Caller::unbound();
    let mut mmu_r: Caller<DtlbTranslateResult, ()> = Caller::unbound();
    let mut dc_lr: Caller<LoadPaResp, ()> = Caller::unbound();

    bind(&mut ins_ld, &sub.parent, Par::insert_load_ref());
    bind(&mut ins_st, &sub.parent, Par::insert_store_ref());
    bind(&mut ex_ld, &sub.parent, Par::execute_load_ref());
    bind(&mut ex_sta, &sub.parent, Par::execute_store_addr_ref());
    bind(&mut mmu_r, &sub.parent, Par::dtlb_result_ref());
    bind(&mut dc_lr, &sub.parent, Par::dcache_load_resp_ref());

    let id_il = sim.declare_external(&ins_ld);
    let id_is = sim.declare_external(&ins_st);
    let id_el = sim.declare_external(&ex_ld);
    let id_es = sim.declare_external(&ex_sta);
    let id_mr = sim.declare_external(&mmu_r);
    let id_dl = sim.declare_external(&dc_lr);
    sim.elaborate().expect("elaborate S1 split-load + store-fault test");

    // 1. Cross-line 4B signed load at VA 0x103E -> lo (2B @ 0x103E: 0x34, 0x12) + hi (2B @ 0x1040: 0xCD, 0xAB)
    //    Merged 32-bit value = 0xABCD_1234 -> sign-extended 64-bit = 0xFFFF_FFFF_ABCD_1234.
    let mut r_ld = ParentInsertLoadResp::default();
    sim.tick_parts(&mut [(id_il, &mut || {
        r_ld = ins_ld.call(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(1),
            pc: 0x8000_0200,
            rob_idx: 1,
            sre_id: 0,
            mem_size: 4,
            is_signed: true,
            dest_phys_reg: 9,
            ..ParentInsertLoadReq::default()
        });
    })]);
    assert!(r_ld.accepted);
    sim.tick_parts(&mut [(id_el, &mut || {
        ex_ld.call(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 1,
            sre_id: 0,
            pc: 0x8000_0200,
            lq_idx: r_ld.lq_idx,
            lq_pos: r_ld.lq_pos,
            sq_snap: 0,
            vaddr: 0x103E,
            size: 4,
            is_signed: true,
            dest_phys_reg: 9,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
    })]);

    let mut mmu_idx = 0usize;
    let mut pa_idx = 0usize;
    for _ in 0..24 {
        let mc = sink.borrow().mmu_cnt;
        let pc = sink.borrow().load_pa_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            let pa = 0x8000_0000 | (req.vaddr & 0xFFFF);
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: pa,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else if pa_idx < pc {
            let preq = sink.borrow().load_pa_reqs[pa_idx];
            pa_idx += 1;
            let mut beat = CFLOW_BEAT_EMPTY;
            if !preq.is_frag1 {
                // lo @ 0x3E (banks 14, 15)
                beat.data[14] = 0x34;
                beat.data[15] = 0x12;
            } else {
                // hi @ 0x40 (banks 0, 1)
                beat.data[0] = 0xCD;
                beat.data[1] = 0xAB;
            }
            sim.tick_parts(&mut [(id_dl, &mut || {
                dc_lr.call(LoadPaResp {
                    valid: true,
                    idx: preq.idx,
                    is_frag1: preq.is_frag1,
                    beat,
                    fault: 0,
                    cflow_hint: preq.cflow_hint,
                    exok: false,
                })
            })]);
        } else {
            sim.tick();
        }
        if sink.borrow().scalar_cnt >= 1 {
            break;
        }
    }
    assert_eq!(mmu_idx, 2, "split load must issue two DTLB translations (lo + hi)");
    assert_eq!(pa_idx, 2, "split load must issue two D-Cache PA reads (lo + hi)");
    assert_eq!(sink.borrow().scalar_cnt, 1, "split load must emit exactly one merged ext_scalar_resp");
    assert_eq!(sink.borrow().scalar_resps[0].data, 0xFFFF_FFFF_ABCD_1234u64);

    // 2. Scalar store translation fault (Store page fault = 15) propagates to VSQ + ext_scalar_resp.
    let mut r_st = ParentInsertStoreResp::default();
    sim.tick_parts(&mut [(id_is, &mut || {
        r_st = ins_st.call(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(2),
            pc: 0x8000_0204,
            rob_idx: 2,
            mem_size: 8,
            ..ParentInsertStoreReq::default()
        });
    })]);
    assert!(r_st.accepted);
    sim.tick_parts(&mut [(id_es, &mut || {
        ex_sta.call(ScalarExecStoreAddrReq {
            valid: true,
            tid: 0,
            vsq_id: r_st.vsq_id,
            vsq_pos: r_st.vsq_pos,
            vaddr: 0xDEAD_0000,
            size: 8,
            rob_idx: 2,
            pc: 0x8000_0204,
            ..SCALAR_EXEC_STORE_ADDR_EMPTY
        });
    })]);
    for _ in 0..16 {
        let mc = sink.borrow().mmu_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0,
                    fault: FaultInfo {
                        fault_valid: true,
                        fault_code: 15,
                        fault_addr: 0xDEAD_0000,
                        fault_addr2: 0,
                        fault_inst: 0,
                    },
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else {
            sim.tick();
        }
        if sink.borrow().scalar_cnt >= 2 {
            break;
        }
    }
    assert_eq!(sink.borrow().scalar_cnt, 2);
    let st_resp = sink.borrow().scalar_resps[1];
    assert!(st_resp.fault.fault_valid && st_resp.fault.fault_code == 15 && st_resp.fault.fault_addr == 0xDEAD_0000);
    assert!(sub.vsq.borrow().entries[0].executed && sub.vsq.borrow().entries[0].fault.valid);
}


#[test]
fn lsqv2_s2_lr_sc_amo_rmw_and_non_spec_head_gate() {
    use nova::cl::lsq_v2::store_unit::{
        ScalarExecStoreAddrReq, AMO_OP_ADD, SCALAR_EXEC_STORE_ADDR_EMPTY,
    };
    let mut sim = Sim::new();
    let sub = LsqV2Minimal::build(&mut sim, "lsqv2_s2", 16);
    let sink = sim.add_named("ext_sink", LsqV2ExtSinkCL::construct());
    bind_ext_sink(&sub.parent, &sink);

    type Par = LsqV2ParentCL<24, 32, 16, 8, 1>;
    let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
    let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> = Caller::unbound();
    let mut ex_ld: Caller<ScalarExecLoadReq, ()> = Caller::unbound();
    let mut ex_sta: Caller<ScalarExecStoreAddrReq, ()> = Caller::unbound();
    let mut ex_std: Caller<ExecStoreDataReq, ()> = Caller::unbound();
    let mut non_spec: Caller<(usize, u32), ()> = Caller::unbound();
    let mut mmu_r: Caller<DtlbTranslateResult, ()> = Caller::unbound();
    let mut dc_lr: Caller<LoadPaResp, ()> = Caller::unbound();
    let mut cmt_st: Caller<ParentCommitStoresReq, ()> = Caller::unbound();
    let mut dc_st: Caller<nova::cl::lsq_v2::psq::PsqDcacheRespIn, ()> = Caller::unbound();

    bind(&mut ins_ld, &sub.parent, Par::insert_load_ref());
    bind(&mut ins_st, &sub.parent, Par::insert_store_ref());
    bind(&mut ex_ld, &sub.parent, Par::execute_load_ref());
    bind(&mut ex_sta, &sub.parent, Par::execute_store_addr_ref());
    bind(&mut ex_std, &sub.parent, Par::execute_store_data_ref());
    bind(&mut non_spec, &sub.parent, Par::non_spec_inst_ready_ref());
    bind(&mut mmu_r, &sub.parent, Par::dtlb_result_ref());
    bind(&mut dc_lr, &sub.parent, Par::dcache_load_resp_ref());
    bind(&mut cmt_st, &sub.parent, Par::commit_stores_ref());
    bind(&mut dc_st, &sub.parent, Par::dcache_store_resp_ref());

    let id_il = sim.declare_external(&ins_ld);
    let id_is = sim.declare_external(&ins_st);
    let id_el = sim.declare_external(&ex_ld);
    let id_es = sim.declare_external(&ex_sta);
    let id_ed = sim.declare_external(&ex_std);
    let id_ns = sim.declare_external(&non_spec);
    let id_mr = sim.declare_external(&mmu_r);
    let id_dl = sim.declare_external(&dc_lr);
    let id_cs = sim.declare_external(&cmt_st);
    let id_ds = sim.declare_external(&dc_st);
    sim.elaborate().expect("elaborate S2 test");

    let mut mmu_idx = 0usize;
    let mut pa_idx = 0usize;

    // 1. Cacheable LR.D (rob=1, VA 0x1000 -> PA 0x8000_1000) sets reservation.
    let mut r_lr = ParentInsertLoadResp::default();
    sim.tick_parts(&mut [(id_il, &mut || {
        r_lr = ins_ld.call(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(1),
            pc: 0x8000_0000,
            rob_idx: 1,
            sre_id: 0,
            mem_size: 8,
            is_lr: true,
            dest_phys_reg: 5,
            ..ParentInsertLoadReq::default()
        });
    })]);
    sim.tick_parts(&mut [(id_el, &mut || {
        ex_ld.call(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 1,
            sre_id: 0,
            pc: 0x8000_0000,
            lq_idx: r_lr.lq_idx,
            lq_pos: r_lr.lq_pos,
            sq_snap: 0,
            vaddr: 0x1000,
            size: 8,
            is_lr: true,
            dest_phys_reg: 5,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
    })]);
    for _ in 0..20 {
        let mc = sink.borrow().mmu_cnt;
        let pc = sink.borrow().load_pa_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0x8000_1000,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else if pa_idx < pc {
            let preq = sink.borrow().load_pa_reqs[pa_idx];
            pa_idx += 1;
            let mut beat = CFLOW_BEAT_EMPTY;
            beat.data[0] = 0x77;
            sim.tick_parts(&mut [(id_dl, &mut || {
                dc_lr.call(LoadPaResp {
                    valid: true,
                    idx: preq.idx,
                    is_frag1: false,
                    beat,
                    fault: 0,
                    cflow_hint: preq.cflow_hint,
                    exok: true,
                })
            })]);
        } else {
            sim.tick();
        }
        if sink.borrow().scalar_cnt >= 1 {
            break;
        }
    }
    assert_eq!(sink.borrow().scalar_cnt, 1);
    assert_eq!(sink.borrow().scalar_resps[0].data, 0x77);
    assert!(sub.store_unit.borrow().state_rsv[0].valid, "LR.D must set reservation");

    // 2. Cacheable SC.D (rob=2, VA 0x1000 -> PA 0x8000_1000) + non_spec_inst_ready(2) -> rd=0 (success) & clears rsv.
    let mut r_sc = ParentInsertStoreResp::default();
    sim.tick_parts(&mut [(id_is, &mut || {
        r_sc = ins_st.call(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(2),
            pc: 0x8000_0004,
            rob_idx: 2,
            mem_size: 8,
            is_sc: true,
            dest_phys_reg: 6,
            ..ParentInsertStoreReq::default()
        });
    })]);
    sim.tick_parts(&mut [
        (id_es, &mut || {
            ex_sta.call(ScalarExecStoreAddrReq {
                valid: true,
                tid: 0,
                vsq_id: r_sc.vsq_id,
                vsq_pos: r_sc.vsq_pos,
                vaddr: 0x1000,
                size: 8,
                rob_idx: 2,
                pc: 0x8000_0004,
                is_sc: true,
                ..SCALAR_EXEC_STORE_ADDR_EMPTY
            });
        }),
        (id_ed, &mut || {
            ex_std.call(ExecStoreDataReq {
                valid: true,
                is_vec: false,
                tid: 0,
                vsq_id: r_sc.vsq_id,
                vsq_pos: r_sc.vsq_pos,
                uop_idx: 0,
                scalar_data: 0x99,
                vec_value: [0; 16],
                is_cross_line: false,
                cbo_zero: false,
            });
        }),
    ]);
    for _ in 0..16 {
        let mc = sink.borrow().mmu_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0x8000_1000,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else {
            sim.tick_parts(&mut [(id_ns, &mut || non_spec.call((0, 2)))]);
        }
        if sink.borrow().scalar_cnt >= 2 {
            break;
        }
    }
    assert_eq!(sink.borrow().scalar_cnt, 2, "SC.D must emit ext_scalar_resp after non_spec_inst_ready");
    assert_eq!(sink.borrow().scalar_resps[1].dest_phys_reg, 6);
    assert_eq!(sink.borrow().scalar_resps[1].data, 0, "SC.D with valid matching reservation must succeed (rd=0)");
    assert!(!sub.store_unit.borrow().state_rsv[0].valid, "SC.D must clear reservation");
    assert!(sub.vsq.borrow().entries[0].executed, "SC.D must mark VSQ executed");

    // 3. AMOADD.D (rob=3, old=32, rs2=10 -> PSQ resolved value=42 + VSQ executed).
    let mut r_amo_st = ParentInsertStoreResp::default();
    let mut r_amo_ld = ParentInsertLoadResp::default();
    sim.tick_parts(&mut [
        (id_is, &mut || {
            r_amo_st = ins_st.call(ParentInsertStoreReq {
                tid: 0,
                seqnum: ProbeVal::new(3),
                pc: 0x8000_0008,
                rob_idx: 3,
                mem_size: 8,
                is_atomic: true,
                amo_op: AMO_OP_ADD,
                amo_pair_lq_idx: 1,
                dest_phys_reg: 7,
                ..ParentInsertStoreReq::default()
            });
        }),
        (id_il, &mut || {
            r_amo_ld = ins_ld.call(ParentInsertLoadReq {
                tid: 0,
                seqnum: ProbeVal::new(3),
                pc: 0x8000_0008,
                rob_idx: 3,
                sre_id: 1,
                mem_size: 8,
                is_atomic: true,
                amo_sq_phys_idx: 1,
                dest_phys_reg: 7,
                ..ParentInsertLoadReq::default()
            });
        }),
    ]);
    // Commit and drain the older SC store: the aq AMO
    // load half waits C_ST for strictly older drain
    // (DEV2-S6).
    sim.tick_parts(&mut [(id_cs, &mut || {
        let mut rh = [0u32; 8];
        rh[0] = 2;
        cmt_st.call(ParentCommitStoresReq {
            tid: 0,
            youngest_seqnum: ProbeVal::new(2),
            retire_pos: 10,
            rob_head_len: 1,
            rob_heads: rh,
        });
    })]);
    let mut spa_idx = 0usize;
    for _ in 0..40 {
        let sc = sink.borrow().store_pa_cnt;
        if spa_idx < sc {
            let req = sink.borrow().store_pa_reqs[spa_idx];
            spa_idx += 1;
            sim.tick_parts(&mut [(id_ds, &mut || {
                dc_st.call(nova::cl::lsq_v2::psq::PsqDcacheRespIn {
                    tag_idx: req.idx,
                    fault: 0,
                    exok: false,
                })
            })]);
        } else {
            sim.tick();
        }
    }
    sim.tick_parts(&mut [
        (id_es, &mut || {
            ex_sta.call(ScalarExecStoreAddrReq {
                valid: true,
                tid: 0,
                vsq_id: r_amo_st.vsq_id,
                vsq_pos: r_amo_st.vsq_pos,
                vaddr: 0x2000,
                size: 8,
                rob_idx: 3,
                pc: 0x8000_0008,
                is_atomic: true,
                ..SCALAR_EXEC_STORE_ADDR_EMPTY
            });
        }),
        (id_ed, &mut || {
            ex_std.call(ExecStoreDataReq {
                valid: true,
                is_vec: false,
                tid: 0,
                vsq_id: r_amo_st.vsq_id,
                vsq_pos: r_amo_st.vsq_pos,
                uop_idx: 0,
                scalar_data: 10,
                vec_value: [0; 16],
                is_cross_line: false,
                cbo_zero: false,
            });
        }),
    ]);
    // Serve AMO STA translation first so PSQ entry holds rs2=10 before AMO load completes.
    for _ in 0..10 {
        let mc = sink.borrow().mmu_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0x8000_2000,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else {
            sim.tick();
        }
        if sub.psq.borrow().is_sta_done((0, r_amo_st.vsq_pos)) {
            break;
        }
    }
    sim.tick_parts(&mut [(id_el, &mut || {
        ex_ld.call(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 3,
            sre_id: 1,
            pc: 0x8000_0008,
            lq_idx: r_amo_ld.lq_idx,
            lq_pos: r_amo_ld.lq_pos,
            sq_snap: r_amo_st.vsq_id,
            vaddr: 0x2000,
            size: 8,
            is_amo_half: true,
            dest_phys_reg: 7,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
    })]);
    for _ in 0..20 {
        let mc = sink.borrow().mmu_cnt;
        let pc = sink.borrow().load_pa_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0x8000_2000,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else if pa_idx < pc {
            let preq = sink.borrow().load_pa_reqs[pa_idx];
            pa_idx += 1;
            let mut beat = CFLOW_BEAT_EMPTY;
            beat.data[0] = 32;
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
        } else {
            sim.tick();
        }
        if sub.vsq.borrow().entries[1].executed {
            break;
        }
    }
    assert!(sub.vsq.borrow().entries[1].executed, "AMOADD.D must mark VSQ executed after RMW");
    {
        let psq_b = sub.psq.borrow();
        let slot = psq_b.uop_meta[1].link_head as usize;
        assert!(
            psq_b.entries[slot].data_valid,
            "AMO resolution must set PSQ data_valid"
        );
        assert_eq!(
            psq_b.entries[slot].data[0], 42,
            "AMOADD(32, 10) must write 42 into PSQ"
        );
    }

    // Commit and drain the AMO store half so ld_wb_ptr
    // passes the aq reference before the younger SO load
    // (DEV2-S6 C_AQ).
    sim.tick_parts(&mut [(id_ns, &mut || non_spec.call((0, 3)))]);
    sim.tick_parts(&mut [(id_cs, &mut || {
        let mut rh = [0u32; 8];
        rh[0] = 3;
        cmt_st.call(ParentCommitStoresReq {
            tid: 0,
            youngest_seqnum: ProbeVal::new(3),
            retire_pos: 10,
            rob_head_len: 1,
            rob_heads: rh,
        });
    })]);
    for _ in 0..60 {
        let sc = sink.borrow().store_pa_cnt;
        if spa_idx < sc {
            let req = sink.borrow().store_pa_reqs[spa_idx];
            spa_idx += 1;
            sim.tick_parts(&mut [(id_ds, &mut || {
                dc_st.call(nova::cl::lsq_v2::psq::PsqDcacheRespIn {
                    tag_idx: req.idx,
                    fault: 0,
                    exok: false,
                })
            })]);
        } else {
            sim.tick();
        }
    }

    // 4. Strictly-ordered load (rob=4) must hold at s2 until non_spec_inst_ready(4) arrives (B-4).
    let mut r_so = ParentInsertLoadResp::default();
    sim.tick_parts(&mut [(id_il, &mut || {
        r_so = ins_ld.call(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(4),
            pc: 0x8000_000C,
            rob_idx: 4,
            sre_id: 2,
            mem_size: 4,
            strictly_ordered: true,
            dest_phys_reg: 8,
            ..ParentInsertLoadReq::default()
        });
    })]);
    sim.tick_parts(&mut [(id_el, &mut || {
        ex_ld.call(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 4,
            sre_id: 2,
            pc: 0x8000_000C,
            lq_idx: r_so.lq_idx,
            lq_pos: r_so.lq_pos,
            sq_snap: 0,
            vaddr: 0x3000,
            size: 4,
            strictly_ordered: true,
            dest_phys_reg: 8,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
    })]);
    let pa_before = sink.borrow().load_pa_cnt;
    for _ in 0..8 {
        let mc = sink.borrow().mmu_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0x8000_3000,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else {
            sim.tick();
        }
    }
    assert_eq!(
        sink.borrow().load_pa_cnt,
        pa_before,
        "strictly_ordered load must NOT issue PA read before non_spec_inst_ready"
    );
    sim.tick_parts(&mut [(id_ns, &mut || non_spec.call((0, 4)))]);
    for _ in 0..24 {
        sim.tick();
        if sink.borrow().load_pa_cnt > pa_before {
            break;
        }
    }
    assert_eq!(
        sink.borrow().load_pa_cnt,
        pa_before + 1,
        "strictly_ordered load must issue PA read after non_spec_inst_ready"
    );

    // 5. FENCE placeholder (rob=5) -> non_spec_inst_ready(5) sets barrier_processed.
    let mut r_f = ParentInsertStoreResp::default();
    sim.tick_parts(&mut [(id_is, &mut || {
        r_f = ins_st.call(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(5),
            pc: 0x8000_0010,
            rob_idx: 5,
            barrier: true,
            is_fence: true,
            ..ParentInsertStoreReq::default()
        });
    })]);
    sim.tick();
    sim.tick_parts(&mut [(id_ns, &mut || non_spec.call((0, 5)))]);
    sim.tick();
    sim.tick();
    assert!(sub.vsq.borrow().entries[r_f.vsq_pos as usize].barrier_processed);
}

#[test]
fn lsqv2_s3_misaligned_atomic_access_fault_and_cbo_inval_flush() {
    use nova::cl::lsq_v2::parent::ParentCommitStoresReq;
    use nova::cl::lsq_v2::store_unit::{ScalarExecStoreAddrReq, SCALAR_EXEC_STORE_ADDR_EMPTY};
    use nova::cl::lsq_v2::types::CMD_CBO_M;
    use nova::cl::types::{CBO_FLUSH, CBO_INVAL};
    let mut sim = Sim::new();
    let sub = LsqV2Minimal::build(&mut sim, "lsqv2_s3_ca3", 16);
    let sink = sim.add_named("ext_sink", LsqV2ExtSinkCL::construct());
    bind_ext_sink(&sub.parent, &sink);

    type Par = LsqV2ParentCL<24, 32, 16, 8, 1>;
    let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
    let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> = Caller::unbound();
    let mut ex_ld: Caller<ScalarExecLoadReq, ()> = Caller::unbound();
    let mut ex_sta: Caller<ScalarExecStoreAddrReq, ()> = Caller::unbound();
    let mut cmt_st: Caller<ParentCommitStoresReq, ()> = Caller::unbound();
    let mut squash: Caller<ParentSquashReq, ()> = Caller::unbound();
    let mut mmu_r: Caller<DtlbTranslateResult, ()> = Caller::unbound();

    bind(&mut ins_ld, &sub.parent, Par::insert_load_ref());
    bind(&mut ins_st, &sub.parent, Par::insert_store_ref());
    bind(&mut ex_ld, &sub.parent, Par::execute_load_ref());
    bind(&mut ex_sta, &sub.parent, Par::execute_store_addr_ref());
    bind(&mut cmt_st, &sub.parent, Par::commit_stores_ref());
    bind(&mut squash, &sub.parent, Par::ic_squash_ref());
    bind(&mut mmu_r, &sub.parent, Par::dtlb_result_ref());

    let id_il = sim.declare_external(&ins_ld);
    let id_is = sim.declare_external(&ins_st);
    let id_el = sim.declare_external(&ex_ld);
    let id_es = sim.declare_external(&ex_sta);
    let id_cs = sim.declare_external(&cmt_st);
    let id_sq = sim.declare_external(&squash);
    let id_mr = sim.declare_external(&mmu_r);
    sim.elaborate().expect("elaborate S3 CA-3 test");

    // 1. Misaligned LR.W @ 0x1002 -> Access Fault 5; misaligned AMO.W load half @ 0x1006 -> Access Fault 7.
    let mut r_lr = ParentInsertLoadResp::default();
    let mut r_amo = ParentInsertLoadResp::default();
    sim.tick_parts(&mut [(id_il, &mut || {
        r_lr = ins_ld.call(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(1),
            pc: 0x8000_0000,
            rob_idx: 1,
            sre_id: 0,
            mem_size: 4,
            is_lr: true,
            ..ParentInsertLoadReq::default()
        });
        r_amo = ins_ld.call(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(2),
            pc: 0x8000_0004,
            rob_idx: 2,
            sre_id: 1,
            mem_size: 4,
            is_atomic: true,
            ..ParentInsertLoadReq::default()
        });
    })]);
    sim.tick_parts(&mut [(id_el, &mut || {
        ex_ld.call(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 1,
            lq_idx: r_lr.lq_idx,
            lq_pos: r_lr.lq_pos,
            vaddr: 0x1002,
            size: 4,
            is_lr: true,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
        ex_ld.call(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 2,
            lq_idx: r_amo.lq_idx,
            lq_pos: r_amo.lq_pos,
            vaddr: 0x1006,
            size: 4,
            is_amo_half: true,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
    })]);
    for _ in 0..8 {
        sim.tick();
        if sink.borrow().scalar_cnt >= 2 {
            break;
        }
    }
    assert_eq!(sink.borrow().scalar_cnt, 2);
    assert_eq!(sink.borrow().scalar_resps[0].fault.fault_code, 5, "misaligned LR must raise Load Access Fault (5)");
    assert_eq!(sink.borrow().scalar_resps[0].fault.fault_addr, 0x1002);
    assert_eq!(sink.borrow().scalar_resps[1].fault.fault_code, 7, "misaligned AMO must raise Store/AMO Access Fault (7)");
    assert_eq!(sink.borrow().scalar_resps[1].fault.fault_addr, 0x1006);

    // 2. Misaligned SC.W @ 0x100A -> Access Fault 7.
    let mut r_sc = ParentInsertStoreResp::default();
    sim.tick_parts(&mut [(id_is, &mut || {
        r_sc = ins_st.call(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(3),
            pc: 0x8000_0008,
            rob_idx: 3,
            mem_size: 4,
            is_sc: true,
            ..ParentInsertStoreReq::default()
        });
    })]);
    sim.tick_parts(&mut [(id_es, &mut || {
        ex_sta.call(ScalarExecStoreAddrReq {
            valid: true,
            tid: 0,
            vsq_id: r_sc.vsq_id,
            vsq_pos: r_sc.vsq_pos,
            vaddr: 0x100A,
            size: 4,
            rob_idx: 3,
            is_sc: true,
            ..SCALAR_EXEC_STORE_ADDR_EMPTY
        });
    })]);
    for _ in 0..6 {
        sim.tick();
        if sink.borrow().scalar_cnt >= 3 {
            break;
        }
    }
    assert_eq!(sink.borrow().scalar_cnt, 3);
    assert_eq!(sink.borrow().scalar_resps[2].fault.fault_code, 7, "misaligned SC must raise Store/AMO Access Fault (7)");

    // Squash the faulting SC (as Commit does on trap) before dispatching cbo.inval.
    sim.tick_parts(&mut [(id_sq, &mut || {
        squash.call(ParentSquashReq {
            tid: 0,
            boundary_rob_idx: 3,
            vsq_snap_pos: r_sc.vsq_pos,
            lq_snap_pos: 2,
            include_inst: true,
        });
    })]);
    sim.tick();
    sim.tick();

    // 3. cbo.inval issues CMD_CBO_M (3) on DTLB and promotes to CBO_FLUSH on PSQ drain.
    let mut r_cbo = ParentInsertStoreResp::default();
    sim.tick_parts(&mut [(id_is, &mut || {
        r_cbo = ins_st.call(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(4),
            pc: 0x8000_000C,
            rob_idx: 4,
            mem_size: 64,
            is_cbo: true,
            cbo_type: CBO_INVAL,
            ..ParentInsertStoreReq::default()
        });
    })]);
    sim.tick_parts(&mut [(id_es, &mut || {
        ex_sta.call(ScalarExecStoreAddrReq {
            valid: true,
            tid: 0,
            vsq_id: r_cbo.vsq_id,
            vsq_pos: r_cbo.vsq_pos,
            vaddr: 0x4000,
            size: 64,
            rob_idx: 4,
            is_cbo: true,
            cbo_class: CBO_INVAL,
            ..SCALAR_EXEC_STORE_ADDR_EMPTY
        });
    })]);
    let mut mmu_idx = 0usize;
    let mut saw_cbo_cmd = false;
    for _ in 0..16 {
        let mc = sink.borrow().mmu_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            if req.cmd == CMD_CBO_M {
                saw_cbo_cmd = true;
            }
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0x8000_4000,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else {
            sim.tick();
        }
        if sink.borrow().scalar_cnt >= 4 {
            break;
        }
    }
    assert!(saw_cbo_cmd, "cbo.inval must issue CMD_CBO_M (3) on DTLB");

    // Commit rob=4 (cbo.inval) so PSQ drains cbo.inval -> CBO_FLUSH.
    let mut rh = [0u32; 8];
    rh[0] = 4;
    for _ in 0..12 {
        sim.tick_parts(&mut [(id_cs, &mut || {
            cmt_st.call(ParentCommitStoresReq {
                tid: 0,
                youngest_seqnum: ProbeVal::new(4),
                retire_pos: 10,
                rob_head_len: 1,
                rob_heads: rh,
            });
        })]);
        if sink.borrow().store_pa_cnt >= 1 {
            break;
        }
    }
    assert_eq!(sink.borrow().store_pa_cnt, 1, "cbo.inval must drain onto ext_dcache_store_pa");
    assert_eq!(
        sink.borrow().store_pa_reqs[0].cbo_type,
        CBO_FLUSH,
        "cbo.inval must promote to CBO_FLUSH on PSQ drain (CA-3)"
    );
}


#[test]
fn lsqv2_s4_redir_kill_raw_violation_and_kill_rc() {
    use nova::cl::lsq_v2::store_unit::{ScalarExecStoreAddrReq, SCALAR_EXEC_STORE_ADDR_EMPTY};
    use nova::cl::lsq_v2::types::VIOL_RAW_NUKE;
    let mut sim = Sim::new();
    let sub = LsqV2Minimal::build(&mut sim, "lsqv2_s4", 16);
    let sink = sim.add_named("ext_sink", LsqV2ExtSinkCL::construct());
    bind_ext_sink(&sub.parent, &sink);

    type Par = LsqV2ParentCL<24, 32, 16, 8, 1>;
    let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
    let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> = Caller::unbound();
    let mut ex_ld: Caller<ScalarExecLoadReq, ()> = Caller::unbound();
    let mut ex_sta: Caller<ScalarExecStoreAddrReq, ()> = Caller::unbound();
    let mut squash: Caller<ParentSquashReq, ()> = Caller::unbound();
    let mut v_ack: Caller<usize, ()> = Caller::unbound();
    let mut mmu_r: Caller<DtlbTranslateResult, ()> = Caller::unbound();
    let mut dc_lr: Caller<LoadPaResp, ()> = Caller::unbound();

    bind(&mut ins_ld, &sub.parent, Par::insert_load_ref());
    bind(&mut ins_st, &sub.parent, Par::insert_store_ref());
    bind(&mut ex_ld, &sub.parent, Par::execute_load_ref());
    bind(&mut ex_sta, &sub.parent, Par::execute_store_addr_ref());
    bind(&mut squash, &sub.parent, Par::ic_squash_ref());
    bind(&mut v_ack, &sub.parent, Par::violation_ack_ref());
    bind(&mut mmu_r, &sub.parent, Par::dtlb_result_ref());
    bind(&mut dc_lr, &sub.parent, Par::dcache_load_resp_ref());

    let id_il = sim.declare_external(&ins_ld);
    let id_is = sim.declare_external(&ins_st);
    let id_el = sim.declare_external(&ex_ld);
    let id_es = sim.declare_external(&ex_sta);
    let id_sq = sim.declare_external(&squash);
    let id_va = sim.declare_external(&v_ack);
    let id_mr = sim.declare_external(&mmu_r);
    let id_dl = sim.declare_external(&dc_lr);
    sim.elaborate().expect("elaborate S4 test");

    // 1. In-flight scalar load (rob=1, cluster=4, iq_local=7) squashed before completion
    //    -> B-1 c_lu_redir kills pass AND CA-1 ext_kill_rc emits (4, 7).
    let mut r_ld0 = ParentInsertLoadResp::default();
    sim.tick_parts(&mut [(id_il, &mut || {
        r_ld0 = ins_ld.call(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(1),
            pc: 0x8000_0000,
            rob_idx: 1,
            sre_id: 0,
            mem_size: 8,
            cluster_id: 4,
            iq_local_id: 7,
            ..ParentInsertLoadReq::default()
        });
    })]);
    sim.tick_parts(&mut [(id_el, &mut || {
        ex_ld.call(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 1,
            sre_id: 0,
            pc: 0x8000_0000,
            lq_idx: r_ld0.lq_idx,
            lq_pos: r_ld0.lq_pos,
            sq_snap: 0,
            vaddr: 0x5000,
            size: 8,
            cluster_id: 4,
            iq_local_id: 7,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
    })]);
    sim.tick();
    sim.tick_parts(&mut [(id_sq, &mut || {
        squash.call(ParentSquashReq {
            tid: 0,
            boundary_rob_idx: 1,
            vsq_snap_pos: 0,
            lq_snap_pos: r_ld0.lq_pos,
            include_inst: true,
        });
    })]);
    sim.tick();
    sim.tick();
    assert_eq!(sink.borrow().kill_rc_cnt, 1, "squashed in-flight load must emit ext_kill_rc (CA-1)");
    assert_eq!(sink.borrow().kill_rcs[0], (4, 7));

    // 2. RAW violation: older store (rob=2) unresolved while younger load (rob=3) executes at PA 0x8000_6000;
    //    then older store STA lands at PA 0x8000_6000 -> W3 RAW::register + W4 site-1 RAW::store_addr_writeback
    //    must fire VIOL_RAW_NUKE on ext_violation!
    let mut r_st = ParentInsertStoreResp::default();
    let mut r_ld1 = ParentInsertLoadResp::default();
    sim.tick_parts(&mut [(id_is, &mut || {
        r_st = ins_st.call(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(2),
            pc: 0x8000_0010,
            rob_idx: 2,
            mem_size: 8,
            ..ParentInsertStoreReq::default()
        });
    })]);
    sim.tick_parts(&mut [(id_il, &mut || {
        r_ld1 = ins_ld.call(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(3),
            pc: 0x8000_0014,
            rob_idx: 3,
            sre_id: 1,
            mem_size: 8,
            dest_phys_reg: 10,
            ..ParentInsertLoadReq::default()
        });
    })]);
    sim.tick_parts(&mut [(id_el, &mut || {
        ex_ld.call(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 3,
            sre_id: 1,
            pc: 0x8000_0014,
            lq_idx: r_ld1.lq_idx,
            lq_pos: r_ld1.lq_pos,
            sq_snap: r_st.vsq_id + 1,
            vaddr: 0x6000,
            size: 8,
            dest_phys_reg: 10,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
    })]);
    let mut mmu_idx = sink.borrow().mmu_cnt;
    let mut pa_idx = sink.borrow().load_pa_cnt;
    for _ in 0..20 {
        let mc = sink.borrow().mmu_cnt;
        let pc = sink.borrow().load_pa_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0x8000_6000,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else if pa_idx < pc {
            let preq = sink.borrow().load_pa_reqs[pa_idx];
            pa_idx += 1;
            sim.tick_parts(&mut [(id_dl, &mut || {
                dc_lr.call(LoadPaResp {
                    valid: true,
                    idx: preq.idx,
                    is_frag1: false,
                    beat: CFLOW_BEAT_EMPTY,
                    fault: 0,
                    cflow_hint: preq.cflow_hint,
                    exok: false,
                })
            })]);
        } else {
            sim.tick();
        }
        if sink.borrow().scalar_cnt >= 1 {
            break;
        }
    }
    assert_eq!(sink.borrow().scalar_cnt, 1, "speculative younger load must complete");

    // Advance 2 cycles so RAW CAM write delay (num_w_delay = 2) settles, then issue older store STA to 0x8000_6000.
    sim.tick();
    sim.tick();
    sim.tick_parts(&mut [(id_es, &mut || {
        ex_sta.call(ScalarExecStoreAddrReq {
            valid: true,
            tid: 0,
            vsq_id: r_st.vsq_id,
            vsq_pos: r_st.vsq_pos,
            vaddr: 0x6000,
            size: 8,
            rob_idx: 2,
            pc: 0x8000_0010,
            ..SCALAR_EXEC_STORE_ADDR_EMPTY
        });
    })]);
    for _ in 0..24 {
        let mc = sink.borrow().mmu_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0x8000_6000,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else {
            sim.tick();
        }
        if sink.borrow().viol_cnt >= 1 {
            break;
        }
    }
    assert!(sink.borrow().viol_cnt >= 1, "older store STA overlapping younger speculative load must fire VIOL_RAW_NUKE");
    let v = sink.borrow().violations[0];
    assert_eq!(v.kind, VIOL_RAW_NUKE);
    assert_eq!(v.load_rob_idx, 3);
    assert_eq!(v.load_pc, 0x8000_0014);
    sim.tick_parts(&mut [(id_va, &mut || v_ack.call(0))]);
    sim.tick();
    assert!(!sub.parent.borrow().state_violation_hold[0].active);
}


/// S6 (`LSQ-6`): Cross-domain vector-store -> scalar-load live STLF through `PSQ::forward_query`
/// without draining to D-Cache (verifies DEV-03 conservative drain gate retirement).
#[test]
fn lsqv2_s6_cross_domain_vec_store_to_scalar_load_stlf() {
    use nova::cl::lsq_v2::store_unit::{VecExecStoreReq, VEC_EXEC_STORE_EMPTY};
    let mut sim = Sim::new();
    let sub = LsqV2Minimal::build(&mut sim, "lsqv2_s6_xdom", 16);
    let sink = sim.add_named("ext_sink", LsqV2ExtSinkCL::construct());
    bind_ext_sink(&sub.parent, &sink);

    type Par = LsqV2ParentCL<24, 32, 16, 8, 1>;
    let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
    let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> = Caller::unbound();
    let mut ex_ld: Caller<ScalarExecLoadReq, ()> = Caller::unbound();
    let mut ex_vst: Caller<VecExecStoreReq, ()> = Caller::unbound();
    let mut ex_std: Caller<ExecStoreDataReq, ()> = Caller::unbound();
    let mut mmu_r: Caller<DtlbTranslateResult, ()> = Caller::unbound();

    bind(&mut ins_ld, &sub.parent, Par::insert_load_ref());
    bind(&mut ins_st, &sub.parent, Par::insert_store_ref());
    bind(&mut ex_ld, &sub.parent, Par::execute_load_ref());
    bind(&mut ex_vst, &sub.parent, Par::execute_vec_store_ref());
    bind(&mut ex_std, &sub.parent, Par::execute_store_data_ref());
    bind(&mut mmu_r, &sub.parent, Par::dtlb_result_ref());

    let id_il = sim.declare_external(&ins_ld);
    let id_is = sim.declare_external(&ins_st);
    let id_el = sim.declare_external(&ex_ld);
    let id_ev = sim.declare_external(&ex_vst);
    let id_ed = sim.declare_external(&ex_std);
    let id_mr = sim.declare_external(&mmu_r);
    sim.elaborate().expect("elaborate S6 cross-domain STLF test");

    // 1. Dispatch vector store (vse32.v, rob=1, vsq_id=0) and younger scalar load (lwu, rob=2, sq_snap=1).
    let mut vst_uop = VEC_LSQ_UOP_EMPTY;
    vst_uop.isvec = true;
    vst_uop.ns_ls_elem = 2;
    vst_uop.vl = 4;
    vst_uop.sew = 32;
    vst_uop.eew = 32;
    vst_uop.vec_mode = VEC_MODE_UNIT_STRIDE;

    let mut r_st = ParentInsertStoreResp::default();
    let mut r_ld = ParentInsertLoadResp::default();
    sim.tick_parts(&mut [(id_is, &mut || {
        r_st = ins_st.call(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(100),
            pc: 0x8000_0200,
            rob_idx: 1,
            mem_size: 4,
            vec_uop: vst_uop,
            ..ParentInsertStoreReq::default()
        });
    })]);
    assert!(r_st.accepted);
    sim.tick_parts(&mut [(id_il, &mut || {
        r_ld = ins_ld.call(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(101),
            pc: 0x8000_0204,
            rob_idx: 2,
            sre_id: 0,
            mem_size: 4,
            is_signed: false,
            dest_phys_reg: 14,
            ..ParentInsertLoadReq::default()
        });
    })]);
    assert!(r_ld.accepted);

    // 2. Execute vector store (4 x u32 at 0x8000_4000) + STD data without committing/draining to D-Cache.
    let mut vec_bytes = [0u8; 16];
    vec_bytes[0..4].copy_from_slice(&0x1122_3344u32.to_le_bytes());
    vec_bytes[4..8].copy_from_slice(&0x5566_7788u32.to_le_bytes());
    vec_bytes[8..12].copy_from_slice(&0x99AA_BBCCu32.to_le_bytes());
    vec_bytes[12..16].copy_from_slice(&0xDDEE_FF00u32.to_le_bytes());

    sim.tick_parts(&mut [
        (id_ed, &mut || {
            ex_std.call(ExecStoreDataReq {
                valid: true,
                is_vec: true,
                tid: 0,
                vsq_id: r_st.vsq_id,
                vsq_pos: r_st.vsq_pos,
                uop_idx: 0,
                scalar_data: 0,
                vec_value: vec_bytes,
                is_cross_line: false,
                cbo_zero: false,
            });
        }),
        (id_ev, &mut || {
            ex_vst.call(VecExecStoreReq {
                valid: true,
                tid: 0,
                rob_idx: 1,
                uop_idx: 0,
                vsq_id: r_st.vsq_id,
                vsq_pos: r_st.vsq_pos,
                base_vaddr: 0x8000_4000,
                vec_mode: VEC_MODE_UNIT_STRIDE,
                sew: 32,
                eew: 32,
                nf: 0,
                vl: 4,
                vstart: 0,
                ns_ls_elem: 2,
                vma_mask: 0xF,
                ..VEC_EXEC_STORE_EMPTY
            });
        }),
    ]);

    let mut mmu_idx = 0usize;
    for _ in 0..20 {
        let mc = sink.borrow().mmu_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: req.vaddr,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else {
            sim.tick();
        }
        let lh = sub.psq.borrow().uop_meta[0].link_head as usize;
        if lh < 16 && sub.psq.borrow().entries[lh].data_valid {
            break;
        }
    }
    let lh = sub.psq.borrow().uop_meta[0].link_head as usize;
    assert!(lh < 16 && sub.psq.borrow().entries[lh].data_valid, "vector store must populate PSQ data_valid");
    assert_eq!(sink.borrow().store_pa_cnt, 0, "uncommitted vector store must NOT drain to D-Cache");

    // 3. Execute younger scalar load reading element 1 (offset +4 -> 0x5566_7788) with NO D-Cache load resp.
    let before_sc = sink.borrow().scalar_cnt;
    sim.tick_parts(&mut [(id_el, &mut || {
        ex_ld.call(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 2,
            sre_id: 0,
            pc: 0x8000_0204,
            lq_idx: r_ld.lq_idx,
            lq_pos: r_ld.lq_pos,
            sq_snap: r_st.vsq_id + 1,
            vaddr: 0x8000_4004,
            size: 4,
            is_signed: false,
            dest_phys_reg: 14,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
    })]);

    for _ in 0..20 {
        let mc = sink.borrow().mmu_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: req.vaddr,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else {
            sim.tick();
        }
        if sink.borrow().scalar_cnt > before_sc {
            break;
        }
    }
    assert!(sink.borrow().scalar_cnt > before_sc, "scalar load must complete via live PSQ STLF from uncommitted vector store");
    let resp = sink.borrow().scalar_resps[before_sc];
    assert!(!resp.is_store && !resp.fault.fault_valid);
    assert_eq!(resp.data, 0x5566_7788, "scalar load must forward exact element-1 bytes from uncommitted vse32.v");
}


/// Gap 1: Verify `LsqV2ParentCL` NSQ credit parking and round-robin promotion when PSQ credits
/// exhaust and subsequently free upon store STA credit release (`ns_ls_elem - ps_ls_elem`).
#[test]
fn lsqv2_gap1_nsq_credit_parking_and_repromotion() {
    use nova::cl::lsq_v2::store_unit::{ScalarExecStoreAddrReq, SCALAR_EXEC_STORE_ADDR_EMPTY};
    let mut sim = Sim::new();
    // Minimal PSQ credits = PSQSize + ORBSize = 16 + 8 = 24 (PSQ spec §2/§3.0);
    // each scalar store reserves ns_ls_elem=2 credits at dispatch.
    let sub = LsqV2Minimal::build(&mut sim, "lsqv2_gap1_nsq", 16);
    let sink = sim.add_named("ext_sink", LsqV2ExtSinkCL::construct());
    bind_ext_sink(&sub.parent, &sink);

    type Par = LsqV2ParentCL<24, 32, 16, 8, 1>;
    let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> = Caller::unbound();
    let mut ex_sta: Caller<ScalarExecStoreAddrReq, ()> = Caller::unbound();
    let mut mmu_r: Caller<DtlbTranslateResult, ()> = Caller::unbound();

    bind(&mut ins_st, &sub.parent, Par::insert_store_ref());
    bind(&mut ex_sta, &sub.parent, Par::execute_store_addr_ref());
    bind(&mut mmu_r, &sub.parent, Par::dtlb_result_ref());

    let id_is = sim.declare_external(&ins_st);
    let id_es = sim.declare_external(&ex_sta);
    let id_mr = sim.declare_external(&mmu_r);
    sim.elaborate().expect("elaborate Gap 1 NSQ test");

    // 1. Dispatch 13 scalar stores (each needs 2 credits; 24 credits total).
    // Stores 0..11 reserve credits immediately; Store 12 parks in NSQ.
    let mut resps = [ParentInsertStoreResp::default(); 13];
    for i in 0..13usize {
        sim.tick_parts(&mut [(id_is, &mut || {
            resps[i] = ins_st.call(ParentInsertStoreReq {
                tid: 0,
                seqnum: ProbeVal::new(10 + i as u64),
                pc: 0x8000_1000 + (i as u64) * 4,
                rob_idx: (i as u32) + 1,
                mem_size: 8,
                ..ParentInsertStoreReq::default()
            });
        })]);
        assert!(resps[i].accepted, "store {i} must be accepted");
    }
    sim.tick();
    assert!(sub.parent.borrow().state_nsq[12].valid && sub.parent.borrow().state_nsq[12].parked,
        "13th scalar store must be parked in NSQ when all 24 PSQ credits are reserved");
    assert_eq!(sub.psq.borrow().free_credits, 0);

    // 2. Execute STA for stores 0 and 1 (each is aligned -> ps_ls_elem=1 -> releases 1 credit each = 2 credits total).
    // Once 2 credits are freed, Parent's NSQ promotion loop must promote Store 12 and emit ext_store_replay(0, 12).
    let mut mmu_idx = 0usize;
    for i in 0..2usize {
        sim.tick_parts(&mut [(id_es, &mut || {
            ex_sta.call(ScalarExecStoreAddrReq {
                valid: true,
                tid: 0,
                vsq_id: resps[i].vsq_id,
                vsq_pos: resps[i].vsq_pos,
                vaddr: 0x8000_3000 + (i as u64) * 8,
                size: 8,
                rob_idx: (i as u32) + 1,
                pc: 0x8000_1000 + (i as u64) * 4,
                ..SCALAR_EXEC_STORE_ADDR_EMPTY
            });
        })]);
    }
    for _ in 0..24 {
        let mc = sink.borrow().mmu_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: req.vaddr,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else {
            sim.tick();
        }
        if sink.borrow().store_replay_cnt > 0 {
            break;
        }
    }
    assert!(!sub.parent.borrow().state_nsq[12].parked, "Store 12 must be promoted out of NSQ once 2 credits free");
    assert!(sink.borrow().store_replay_cnt >= 1, "NSQ promotion must emit ext_store_replay");
    assert_eq!(sink.borrow().store_replays[0], (0, 12, true), "ext_store_replay must name promoted store (tid=0, vsq_pos=12)");
}


/// Gap 2: Verify end-to-end StoreSet loop: real RAW violation -> Parent W7 `c_ss_viol` training ->
/// `check_inst` latched into `PendingLqRecord` -> stamped onto `ScalarExecLoadReq` ->
/// `C_MA` replay in `LoadUnitCL`/`LRQ` -> `StoreSet::mark_store_addr_ready` (`mdp_wakeup`) wake.
#[test]
fn lsqv2_gap2_storeset_prediction_cma_hold_and_mdp_wake() {
    use nova::cl::lsq_v2::lrq::C_MA;
    use nova::cl::lsq_v2::parent::ParentSquashReq;
    use nova::cl::lsq_v2::store_unit::{ScalarExecStoreAddrReq, SCALAR_EXEC_STORE_ADDR_EMPTY};
    let mut sim = Sim::new();
    let sub = LsqV2Minimal::build(&mut sim, "lsqv2_gap2_ss", 16);
    let sink = sim.add_named("ext_sink", LsqV2ExtSinkCL::construct());
    bind_ext_sink(&sub.parent, &sink);

    type Par = LsqV2ParentCL<24, 32, 16, 8, 1>;
    let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
    let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> = Caller::unbound();
    let mut ex_ld: Caller<ScalarExecLoadReq, ()> = Caller::unbound();
    let mut ex_sta: Caller<ScalarExecStoreAddrReq, ()> = Caller::unbound();
    let mut ex_std: Caller<ExecStoreDataReq, ()> = Caller::unbound();
    let mut mmu_r: Caller<DtlbTranslateResult, ()> = Caller::unbound();
    let mut dc_lr: Caller<LoadPaResp, ()> = Caller::unbound();
    let mut v_ack: Caller<usize, ()> = Caller::unbound();
    let mut squash: Caller<ParentSquashReq, ()> = Caller::unbound();

    bind(&mut ins_ld, &sub.parent, Par::insert_load_ref());
    bind(&mut ins_st, &sub.parent, Par::insert_store_ref());
    bind(&mut ex_ld, &sub.parent, Par::execute_load_ref());
    bind(&mut ex_sta, &sub.parent, Par::execute_store_addr_ref());
    bind(&mut ex_std, &sub.parent, Par::execute_store_data_ref());
    bind(&mut mmu_r, &sub.parent, Par::dtlb_result_ref());
    bind(&mut dc_lr, &sub.parent, Par::dcache_load_resp_ref());
    bind(&mut v_ack, &sub.parent, Par::violation_ack_ref());
    bind(&mut squash, &sub.parent, Par::ic_squash_ref());

    let id_il = sim.declare_external(&ins_ld);
    let id_is = sim.declare_external(&ins_st);
    let id_el = sim.declare_external(&ex_ld);
    let id_es = sim.declare_external(&ex_sta);
    let id_ed = sim.declare_external(&ex_std);
    let id_mr = sim.declare_external(&mmu_r);
    let id_dl = sim.declare_external(&dc_lr);
    let id_va = sim.declare_external(&v_ack);
    let id_sq = sim.declare_external(&squash);
    sim.elaborate().expect("elaborate Gap 2 StoreSet test");

    let store_pc = 0x8000_2000u64;
    let load_pc = 0x8000_2004u64;

    // 1. Trigger a real RAW violation between Store A (rob=1, store_pc) and Load A (rob=2, load_pc)
    //    at PA 0x8000_6000 -> Parent W7 trains StoreSetV2CL::ssit for (store_pc, load_pc).
    let mut r_st0 = ParentInsertStoreResp::default();
    let mut r_ld0 = ParentInsertLoadResp::default();
    sim.tick_parts(&mut [(id_is, &mut || {
        r_st0 = ins_st.call(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(1),
            pc: store_pc,
            rob_idx: 1,
            mem_size: 4,
            ..ParentInsertStoreReq::default()
        });
    })]);
    assert!(r_st0.accepted);
    sim.tick_parts(&mut [(id_il, &mut || {
        r_ld0 = ins_ld.call(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(2),
            pc: load_pc,
            rob_idx: 2,
            sre_id: 0,
            mem_size: 4,
            is_signed: false,
            dest_phys_reg: 17,
            ..ParentInsertLoadReq::default()
        });
    })]);
    assert!(r_ld0.accepted);
    sim.tick_parts(&mut [(id_el, &mut || {
        ex_ld.call(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 2,
            sre_id: 0,
            pc: load_pc,
            lq_idx: r_ld0.lq_idx,
            lq_pos: r_ld0.lq_pos,
            sq_snap: r_st0.vsq_id + 1,
            vaddr: 0x8000_6000,
            size: 4,
            is_signed: false,
            dest_phys_reg: 17,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
    })]);
    let mut mmu_idx = 0usize;
    let mut dc_idx = 0usize;
    for _ in 0..16 {
        let mc = sink.borrow().mmu_cnt;
        let pc = sink.borrow().load_pa_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0x8000_6000,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else if dc_idx < pc {
            let lreq = sink.borrow().load_pa_reqs[dc_idx];
            dc_idx += 1;
            sim.tick_parts(&mut [(id_dl, &mut || {
                dc_lr.call(LoadPaResp {
                    valid: true,
                    idx: lreq.idx,
                    is_frag1: lreq.is_frag1,
                    beat: CFLOW_BEAT_EMPTY,
                    fault: 0,
                    cflow_hint: lreq.cflow_hint,
                    exok: false,
                })
            })]);
        } else {
            sim.tick();
        }
        if sink.borrow().scalar_cnt >= 1 {
            break;
        }
    }
    assert!(sink.borrow().scalar_cnt >= 1, "speculative Load A must complete before Store A STA");

    // Store A STA lands at same PA -> triggers RAW nuke + W7 StoreSet training!
    sim.tick_parts(&mut [(id_es, &mut || {
        ex_sta.call(ScalarExecStoreAddrReq {
            valid: true,
            tid: 0,
            vsq_id: r_st0.vsq_id,
            vsq_pos: r_st0.vsq_pos,
            vaddr: 0x8000_6000,
            size: 4,
            rob_idx: 1,
            pc: store_pc,
            ..SCALAR_EXEC_STORE_ADDR_EMPTY
        });
    })]);
    for _ in 0..20 {
        let mc = sink.borrow().mmu_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0x8000_6000,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else {
            sim.tick();
        }
        if sink.borrow().viol_cnt >= 1 {
            break;
        }
    }
    assert!(sink.borrow().viol_cnt >= 1, "Store A STA overlapping Load A must fire VIOL_RAW_NUKE");
    // Ack violation and squash Load A (rob=2) while W7 training lands in StoreSetV2CL::ssit.
    sim.tick_parts(&mut [
        (id_va, &mut || v_ack.call(0)),
        (id_sq, &mut || {
            squash.call(ParentSquashReq {
                tid: 0,
                boundary_rob_idx: 2,
                vsq_snap_pos: r_st0.vsq_pos + 1,
                lq_snap_pos: r_ld0.lq_pos,
                include_inst: true,
            });
        }),
    ]);
    sim.tick();
    sim.tick();

    // 2. Dispatch Store B (same store_pc -> populates LFST) then younger Load B (same load_pc -> hits SSIT+LFST).
    let mut r_st1 = ParentInsertStoreResp::default();
    let mut r_ld1 = ParentInsertLoadResp::default();
    sim.tick_parts(&mut [(id_is, &mut || {
        r_st1 = ins_st.call(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(3),
            pc: store_pc,
            rob_idx: 3,
            mem_size: 4,
            ..ParentInsertStoreReq::default()
        });
    })]);
    assert!(r_st1.accepted);
    sim.tick();
    sim.tick_parts(&mut [(id_il, &mut || {
        r_ld1 = ins_ld.call(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(4),
            pc: load_pc,
            rob_idx: 4,
            sre_id: 0,
            mem_size: 4,
            is_signed: false,
            dest_phys_reg: 18,
            ..ParentInsertLoadReq::default()
        });
    })]);
    assert!(r_ld1.accepted);
    sim.tick();

    {
        let p = sub.parent.borrow();
        let rec = p.state_pending_lq[r_ld1.lq_pos as usize % 24];
        assert!(rec.valid && rec.ss_dep_valid, "PendingLqRecord must latch StoreSet ss_dep_valid");
        assert_eq!(rec.ss_dep_sq_idx, r_st1.vsq_id, "ss_dep_sq_idx must point to Store B");
    }

    // 3. Execute Load B BEFORE Store B STA -> must replay into LRQ under C_MA.
    let sc_before_b = sink.borrow().scalar_cnt;
    sim.tick_parts(&mut [(id_el, &mut || {
        ex_ld.call(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 4,
            sre_id: 0,
            pc: load_pc,
            lq_idx: r_ld1.lq_idx,
            lq_pos: r_ld1.lq_pos,
            sq_snap: r_st1.vsq_id + 1,
            vaddr: 0x8000_5000,
            size: 4,
            is_signed: false,
            dest_phys_reg: 18,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
    })]);

    let mut saw_c_ma = false;
    for _ in 0..16 {
        let mc = sink.borrow().mmu_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: req.vaddr,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else {
            sim.tick();
        }
        let lrq_b = sub.lrq.borrow();
        if lrq_b.entries.iter().any(|e| e.allocated && e.cause == C_MA && e.block_ref == r_st1.vsq_id) {
            saw_c_ma = true;
            break;
        }
    }
    assert!(saw_c_ma, "Load B must replay into LRQ with C_MA waiting on Store B");
    assert_eq!(sink.borrow().scalar_cnt, sc_before_b, "Load B must remain held until Store B STA completes");

    // 4. Execute Store B STA + STD -> mark_store_addr_ready wakes Load B -> completes!
    sim.tick_parts(&mut [
        (id_ed, &mut || {
            ex_std.call(ExecStoreDataReq {
                valid: true,
                is_vec: false,
                tid: 0,
                vsq_id: r_st1.vsq_id,
                vsq_pos: r_st1.vsq_pos,
                uop_idx: 0,
                scalar_data: 0x1234_5678,
                vec_value: [0; 16],
                is_cross_line: false,
                cbo_zero: false,
            });
        }),
        (id_es, &mut || {
            ex_sta.call(ScalarExecStoreAddrReq {
                valid: true,
                tid: 0,
                vsq_id: r_st1.vsq_id,
                vsq_pos: r_st1.vsq_pos,
                vaddr: 0x8000_5080,
                size: 4,
                rob_idx: 3,
                pc: store_pc,
                ..SCALAR_EXEC_STORE_ADDR_EMPTY
            });
        }),
    ]);

    let mut load_done = false;
    for _ in 0..32 {
        let mc = sink.borrow().mmu_cnt;
        let pc = sink.borrow().load_pa_cnt;
        if mmu_idx < mc {
            let req = sink.borrow().mmu_reqs[mmu_idx];
            mmu_idx += 1;
            sim.tick_parts(&mut [(id_mr, &mut || {
                mmu_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: req.vaddr,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
        } else if dc_idx < pc {
            let lreq = sink.borrow().load_pa_reqs[dc_idx];
            dc_idx += 1;
            let mut beat = CFLOW_BEAT_EMPTY;
            beat.data[0..4].copy_from_slice(&0xCAFE_BABEu32.to_le_bytes());
            sim.tick_parts(&mut [(id_dl, &mut || {
                dc_lr.call(LoadPaResp {
                    valid: true,
                    idx: lreq.idx,
                    is_frag1: lreq.is_frag1,
                    beat,
                    fault: 0,
                    cflow_hint: lreq.cflow_hint,
                    exok: false,
                })
            })]);
        } else {
            sim.tick();
        }
        let s_b = sink.borrow();
        if (sc_before_b..s_b.scalar_cnt).any(|k| !s_b.scalar_resps[k].is_store && s_b.scalar_resps[k].data == 0xCAFE_BABE) {
            load_done = true;
            break;
        }
    }
    assert!(load_done, "Load B must wake from C_MA after Store B STA and complete with D-Cache data");
}
