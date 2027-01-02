//! Slice 4 unit tests for LSQv2 store body & vector gathering:
//! - `VectorLsqCL`: `flowNum` (all 7 modes, unit-stride store credit bound, WHOLE EEW=64),
//!   contract validation asserts, §3.4 addressing formulas, `fs_idx` dispatch latch,
//!   `iq_idx` tracking lifecycle (load free-at-accept, store delivery-done, replay relatch, squash).
//! - `MergeBufferCL`: slot + `instr_fault_state` alloc, `vec_exec_context`, out-of-order
//!   `cflow_return_beat` + first-arrival policy fill (`vma`/`vta`/`vstart`), clean completion
//!   slot release + `state_completion_q` arbitration, vacuous & below-`vstart` resume (`squashed=true`),
//!   `fof` partial success (`vl_new` + truncation squash) vs trap at `e_first`, stale `entry_id` filter.
//! - `PhysicalStoreQueueCL`: credit conservation (`free_credits + outstanding == PSQCredits`),
//!   STA release (`nsLsElem - psLsElem`), uniform line+bitmap forwarding (hit / data_invalid /
//!   incomplete / cbo_blocked / type-blocked / intra-uop guard), `set_can_wb` + head-early drain
//!   + `uop_drained` + `eorn` recovery, Nack + entry-driven `tlb_txn` re-issue + deferred RAW fire,
//!   3-stage `settle_record` pulse matching, `redirect_clean` + `cancel_return`.

use ratchet::ProbeVal;
use nova::cl::lsq_v2::config::{LOAD_PORTS, MAX_FLOW_NUM, STORE_INSERT_PORTS, VLENB};
use nova::cl::lsq_v2::merge_buffer::{
    MbAllocSlotReq, MbAllocSlotResp, MbCflowBeatItem, MbCflowFaultItem, MbCreateVecLoadOut,
    MbDropNameBatch, MbDstInitBatch, MbExecContextReq, MbFaultStateFreeReq, MbSquashReq,
    MbVrfWriteBatch, MergeBufferCL, MB_CREATE_VEC_LOAD_EMPTY, MB_DROP_NAME_BATCH_EMPTY,
    MB_DST_INIT_BATCH_EMPTY, MB_FS_IDX_NONE, MB_VRF_WRITE_BATCH_EMPTY,
};
use nova::cl::lsq_v2::psq::{
    PhysicalStoreQueueCL, PsqAsyncFaultOut, PsqDcacheRespIn, PsqDeferredRawOut, PsqDrainPaReq,
    PsqForwardQueryReq, PsqForwardResp, PsqFwdQueryItem, PsqNcScVerdictOut, PsqReissueTlbOut,
    PsqRespPendingOut,
    PsqReserveCreditsReq, PsqReserveItem, PsqSetCanWbReq, PsqSettlePulsesIn, PsqTlbRespIn,
    PsqUopDrainedOut, PsqUopKey, PsqWriteAddrReq, PsqWriteAddrResp, PsqWriteDataReq,
    FWD_OUT_DATA_INVALID, FWD_OUT_HIT, FWD_OUT_INCOMPLETE, PSQ_ASYNC_FAULT_EMPTY,
    PSQ_DEFERRED_RAW_EMPTY, PSQ_DRAIN_PA_REQ_EMPTY, PSQ_FWD_QUERY_ITEM_EMPTY,
    PSQ_NC_SC_VERDICT_EMPTY, PSQ_REISSUE_TLB_EMPTY, PSQ_RESERVE_ITEM_EMPTY, WD_FORM_CFLOW,
};
use nova::cl::lsq_v2::types::{
    BankByteEntry, UopId, VecLsqUop, BANK_BYTE_EMPTY, MEM_TYPE_DEVICE_IO, VEC_LSQ_UOP_EMPTY,
    VEC_MODE_INDEXED, VEC_MODE_SEGMENT, VEC_MODE_SEGMENT_STRIDED, VEC_MODE_STRIDED,
    VEC_MODE_UNIT_STRIDE, VEC_MODE_UNIT_STRIDE_WHOLE,
};
use nova::cl::lsq_v2::vector_lsq::{
    pure as vlsq_pure, VecAcceptUopReq, VecAcceptUopResp, VecFreeLoadReq, VecSquashReq,
    VecStoreDeliveryDoneReq, VectorLsqCL, VLSQ_FS_IDX_NONE,
};
use nova::cl::types::{FaultInfo, CBO_NONE, MEM_TYPE_CACHEABLE};
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};

// ---- Sinks for MergeBuffer and PSQ outbound callers ----

#[cl_component]
pub struct MbSinkCL {
    #[state(default = [MB_VRF_WRITE_BATCH_EMPTY; 8])]
    pub vrf_log: [MbVrfWriteBatch; 8],
    #[state(default = 0)]
    pub vrf_cnt: usize,
    #[state(default = [MB_CREATE_VEC_LOAD_EMPTY; 8])]
    pub create_log: [MbCreateVecLoadOut; 8],
    #[state(default = 0)]
    pub create_cnt: usize,
    #[state(default = [MB_DST_INIT_BATCH_EMPTY; 8])]
    pub dst_init_log: [MbDstInitBatch; 8],
    #[state(default = 0)]
    pub dst_init_cnt: usize,
    #[state(default = [MB_DROP_NAME_BATCH_EMPTY; 4])]
    pub drop_log: [MbDropNameBatch; 4],
    #[state(default = 0)]
    pub drop_cnt: usize,

    #[pending]
    p_vrf: PendingBatch<MbVrfWriteBatch, 4>,
    #[pending]
    p_create: PendingBatch<MbCreateVecLoadOut, 4>,
    #[pending]
    p_dst: PendingBatch<MbDstInitBatch, 4>,
    #[pending]
    p_drop: PendingBatch<MbDropNameBatch, 4>,
}

impl MbSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl MbSinkCL {
    #[callee]
    pub fn recv_vrf(&mut self, r: MbVrfWriteBatch) {
        self.p_vrf.push(r);
    }
    #[callee]
    pub fn recv_create(&mut self, r: MbCreateVecLoadOut) {
        self.p_create.push(r);
    }
    #[callee]
    pub fn recv_dst(&mut self, r: MbDstInitBatch) {
        self.p_dst.push(r);
    }
    #[callee]
    pub fn recv_drop(&mut self, r: MbDropNameBatch) {
        self.p_drop.push(r);
    }
    #[commit]
    pub fn commit_logs(&mut self) {
        for r in self.p_vrf.drain() {
            if self.vrf_cnt < 8 {
                self.vrf_log[self.vrf_cnt] = r;
                self.vrf_cnt += 1;
            }
        }
        for r in self.p_create.drain() {
            if self.create_cnt < 8 {
                self.create_log[self.create_cnt] = r;
                self.create_cnt += 1;
            }
        }
        for r in self.p_dst.drain() {
            if self.dst_init_cnt < 8 {
                self.dst_init_log[self.dst_init_cnt] = r;
                self.dst_init_cnt += 1;
            }
        }
        for r in self.p_drop.drain() {
            if self.drop_cnt < 4 {
                self.drop_log[self.drop_cnt] = r;
                self.drop_cnt += 1;
            }
        }
    }
}

#[cl_component]
pub struct PsqSinkCL {
    #[state(default = [PSQ_DRAIN_PA_REQ_EMPTY; 8])]
    pub drain_log: [PsqDrainPaReq; 8],
    #[state(default = 0)]
    pub drain_cnt: usize,
    #[state(default = [PsqUopDrainedOut { len: 0, items: [PsqUopKey { tid: 0, vsq_pos: 0 }; 1] }; 8])]
    pub drained_log: [PsqUopDrainedOut<1>; 8],
    #[state(default = 0)]
    pub drained_cnt: usize,
    #[state(default = [PSQ_REISSUE_TLB_EMPTY; 4])]
    pub reissue_log: [PsqReissueTlbOut; 4],
    #[state(default = 0)]
    pub reissue_cnt: usize,
    #[state(default = [PSQ_DEFERRED_RAW_EMPTY; 4])]
    pub def_raw_log: [PsqDeferredRawOut; 4],
    #[state(default = 0)]
    pub def_raw_cnt: usize,
    #[state(default = [PSQ_ASYNC_FAULT_EMPTY; 4])]
    pub afault_log: [PsqAsyncFaultOut; 4],
    #[state(default = 0)]
    pub afault_cnt: usize,
    #[state(default = [PSQ_NC_SC_VERDICT_EMPTY; 4])]
    pub ncsc_log: [PsqNcScVerdictOut; 4],
    #[state(default = 0)]
    pub ncsc_cnt: usize,

    #[pending]
    p_drain: PendingBatch<PsqDrainPaReq, 4>,
    #[pending]
    p_drained: PendingBatch<PsqUopDrainedOut<1>, 4>,
    #[pending]
    p_reissue: PendingBatch<PsqReissueTlbOut, 4>,
    #[pending]
    p_def_raw: PendingBatch<PsqDeferredRawOut, 4>,
    #[pending]
    p_afault: PendingBatch<PsqAsyncFaultOut, 4>,
    #[pending]
    p_ncsc: PendingBatch<PsqNcScVerdictOut, 4>,
    #[pending]
    p_resp: PendingBatch<PsqRespPendingOut, 8>,
    #[caller]
    pub ack_c: Caller<usize, ()>,
    #[pending]
    p_ack: PendingBatch<usize, 4>,
}

impl PsqSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl PsqSinkCL {
    #[callee(vis = pipe)]
    pub fn recv_drain(&mut self, r: PsqDrainPaReq) {
        self.p_drain.push(r);
        self.p_ack.push(r.idx);
    }
    #[once]
    pub fn ack_poll(&mut self) {
        for tag in self.p_ack.drain() {
            let _ = self.ack_c.try_call(tag);
        }
    }
    #[callee]
    pub fn recv_drained(&mut self, r: PsqUopDrainedOut<1>) {
        self.p_drained.push(r);
    }
    #[callee]
    pub fn recv_reissue(&mut self, r: PsqReissueTlbOut) {
        self.p_reissue.push(r);
    }
    #[callee]
    pub fn recv_def_raw(&mut self, r: PsqDeferredRawOut) {
        self.p_def_raw.push(r);
    }
    #[callee]
    pub fn recv_afault(&mut self, r: PsqAsyncFaultOut) {
        self.p_afault.push(r);
    }
    #[callee]
    pub fn recv_ncsc(&mut self, r: PsqNcScVerdictOut) {
        self.p_ncsc.push(r);
    }
    #[callee]
    pub fn recv_resp_pending(&mut self, r: PsqRespPendingOut) {
        self.p_resp.push(r);
    }
    #[commit]
    pub fn commit_logs(&mut self) {
        for _ in self.p_resp.drain() {}
        for r in self.p_drain.drain() {
            if self.drain_cnt < 8 {
                self.drain_log[self.drain_cnt] = r;
                self.drain_cnt += 1;
            }
        }
        for r in self.p_drained.drain() {
            if self.drained_cnt < 8 {
                self.drained_log[self.drained_cnt] = r;
                self.drained_cnt += 1;
            }
        }
        for r in self.p_reissue.drain() {
            if self.reissue_cnt < 4 {
                self.reissue_log[self.reissue_cnt] = r;
                self.reissue_cnt += 1;
            }
        }
        for r in self.p_def_raw.drain() {
            if self.def_raw_cnt < 4 {
                self.def_raw_log[self.def_raw_cnt] = r;
                self.def_raw_cnt += 1;
            }
        }
        for r in self.p_afault.drain() {
            if self.afault_cnt < 4 {
                self.afault_log[self.afault_cnt] = r;
                self.afault_cnt += 1;
            }
        }
        for r in self.p_ncsc.drain() {
            if self.ncsc_cnt < 4 {
                self.ncsc_log[self.ncsc_cnt] = r;
                self.ncsc_cnt += 1;
            }
        }
    }
}

// ============================================================================
// 1. VectorLsqCL tests
// ============================================================================

#[test]
fn vector_lsq_flow_num_addressing_and_tracking() {
    // flowNum contract (VLEN=128).
    assert_eq!(vlsq_pure::flow_num(VEC_MODE_UNIT_STRIDE, 32, 32, true), 4);
    assert_eq!(vlsq_pure::flow_num(VEC_MODE_UNIT_STRIDE, 32, 32, false), 2); // cflow bound
    assert_eq!(vlsq_pure::flow_num(VEC_MODE_UNIT_STRIDE_WHOLE, 64, 64, true), 2);
    assert_eq!(vlsq_pure::flow_num(VEC_MODE_STRIDED, 16, 32, false), 4); // widening VLEN/SEW
    assert_eq!(vlsq_pure::flow_num(VEC_MODE_INDEXED, 8, 8, true), 16);
    assert_eq!(vlsq_pure::flow_num(VEC_MODE_SEGMENT, 32, 32, true), 4);

    // Addressing modes (VectorLSQ §3.4).
    assert_eq!(
        vlsq_pure::compute_flow_vaddr(VEC_MODE_UNIT_STRIDE, 0x1000, 0, 0, 32, 32, 8, 0, 0, 1, 2),
        0x1000 + (4 + 2) * 4
    );
    assert_eq!(
        vlsq_pure::compute_flow_vaddr(VEC_MODE_STRIDED, 0x2000, -8, 0, 32, 32, 8, 0, 0, 0, 3),
        0x2000u64.wrapping_sub(24)
    );
    let idx_op: u128 = (0x40u128) | (0x80u128 << 16);
    assert_eq!(
        vlsq_pure::compute_flow_vaddr(VEC_MODE_INDEXED, 0x3000, 0, idx_op, 32, 32, 16, 0, 0, 0, 1),
        0x3080
    );
    assert_eq!(
        vlsq_pure::compute_flow_vaddr(VEC_MODE_SEGMENT_STRIDED, 0x4000, 64, 0, 32, 32, 8, 2, 1, 0, 2),
        0x4000 + 2 * 64 + 4
    );

    // Component lifecycle: sibling-0 & sibling-1 load accept (fs_idx latch) + load free + store delivery_done.
    let mut sim = Sim::new();
    let vlsq = sim.add_named("vlsq", VectorLsqCL::<56, 1>::construct(7));
    let mut acc: Caller<VecAcceptUopReq, VecAcceptUopResp> = Caller::unbound();
    let mut fl: Caller<VecFreeLoadReq, ()> = Caller::unbound();
    let mut sdd: Caller<VecStoreDeliveryDoneReq, ()> = Caller::unbound();
    let mut sq: Caller<VecSquashReq, ()> = Caller::unbound();
    bind(&mut acc, &vlsq, VectorLsqCL::<56, 1>::accept_vec_uop_ref());
    bind(&mut fl, &vlsq, VectorLsqCL::<56, 1>::free_load_on_exec_ref());
    bind(
        &mut sdd,
        &vlsq,
        VectorLsqCL::<56, 1>::set_store_delivery_done_ref(),
    );
    bind(&mut sq, &vlsq, VectorLsqCL::<56, 1>::squash_ref());
    let id_acc = sim.declare_external(&acc);
    let id_fl = sim.declare_external(&fl);
    let id_sdd = sim.declare_external(&sdd);
    let _id_sq = sim.declare_external(&sq);
    sim.elaborate().expect("elaborate VectorLSQ");

    let base_uop = VecLsqUop {
        isvec: true,
        ns_ls_elem: 4,
        vl: 8,
        vstart: 0,
        sew: 32,
        lmul_x8: 16,
        eew: 32,
        idx_eew: 32,
        nf: 0,
        uop_idx: 0,
        field_idx: 0,
        chunk_idx: 0,
        vec_mode: VEC_MODE_UNIT_STRIDE,
        entry_id: 10,
        dest_vec_reg: 5,
        ..VEC_LSQ_UOP_EMPTY
    };

    // Cycle 0: sibling 0 load with fs_idx = 3.
    sim.tick_parts(&mut [(id_acc, &mut || {
        let r = acc.call(VecAcceptUopReq {
            tid: 0,
            rob_idx: 7,
            is_load: true,
            cluster_id: 4,
            iq_local_id: 0,
            uop: base_uop,
            fs_idx: 3,
        });
        assert!(r.accepted && r.fs_idx == 3);
    })]);
    // Cycle 1: sibling 1 load (per-uop rob_idx = base 7 + uop_idx 1)
    // automatically inherits fs_idx = 3 from dispatch latch.
    let mut u1 = base_uop;
    u1.uop_idx = 1;
    u1.chunk_idx = 1;
    u1.entry_id = 11;
    sim.tick_parts(&mut [(id_acc, &mut || {
        let r = acc.call(VecAcceptUopReq {
            tid: 0,
            rob_idx: 8,
            is_load: true,
            cluster_id: 4,
            iq_local_id: 1,
            uop: u1,
            fs_idx: VLSQ_FS_IDX_NONE,
        });
        assert!(r.accepted && r.fs_idx == 3);
    })]);
    // Cycle 2: store uop (UNIT_STRIDE store -> ns_ls_elem = 2) + free load sibling 0.
    let mut st_uop = base_uop;
    st_uop.ns_ls_elem = 2;
    st_uop.entry_id = 20;
    sim.tick_parts(&mut [
        (id_acc, &mut || {
            let r = acc.call(VecAcceptUopReq {
                tid: 0,
                rob_idx: 9,
                is_load: false,
                cluster_id: 4,
                iq_local_id: 2,
                uop: st_uop,
                fs_idx: VLSQ_FS_IDX_NONE,
            });
            assert!(r.accepted);
        }),
        (id_fl, &mut || {
            fl.call(VecFreeLoadReq {
                tid: 0,
                entry_id: 10,
                uop_idx: 0,
            })
        }),
    ]);
    // Cycle 3: free store via set_store_delivery_done.
    sim.tick_parts(&mut [(id_sdd, &mut || {
        sdd.call(VecStoreDeliveryDoneReq {
            tid: 0,
            uop_id: UopId {
                entry_id: 20,
                uop_idx: 0,
            },
        })
    })]);
    sim.tick();
    // Only sibling 1 load remains live.
    assert_eq!(vlsq.borrow().live_track_count(), 1);
}

// ============================================================================
// 2. MergeBufferCL tests
// ============================================================================

#[test]
fn merge_buffer_gather_policy_fill_vacuous_and_fof_truncation() {
    let mut sim = Sim::new();
    let mb = sim.add_named("mb", MergeBufferCL::<8, 24, 1>::construct(7, 7));
    let sink = sim.add_named("mb_sink", MbSinkCL::construct());
    {
        let mut m = mb.borrow_mut();
        bind(&mut m.out_vrf_write, &sink, MbSinkCL::recv_vrf_ref());
        bind(&mut m.out_create_vec_load, &sink, MbSinkCL::recv_create_ref());
        bind(&mut m.out_dst_init, &sink, MbSinkCL::recv_dst_ref());
        bind(&mut m.out_drop_name, &sink, MbSinkCL::recv_drop_ref());
    }

    let mut alloc: Caller<MbAllocSlotReq, MbAllocSlotResp> = Caller::unbound();
    let mut ctx: Caller<MbExecContextReq, ()> = Caller::unbound();
    let mut beat: Caller<MbCflowBeatItem, ()> = Caller::unbound();
    let mut fault: Caller<MbCflowFaultItem, ()> = Caller::unbound();
    let mut fs_free: Caller<MbFaultStateFreeReq, ()> = Caller::unbound();
    let mut sq: Caller<MbSquashReq, ()> = Caller::unbound();
    bind(&mut alloc, &mb, MergeBufferCL::<8, 24, 1>::alloc_slot_ref());
    bind(
        &mut ctx,
        &mb,
        MergeBufferCL::<8, 24, 1>::vec_exec_context_ref(),
    );
    bind(
        &mut beat,
        &mb,
        MergeBufferCL::<8, 24, 1>::cflow_return_beat_ref(),
    );
    bind(
        &mut fault,
        &mb,
        MergeBufferCL::<8, 24, 1>::cflow_return_fault_ref(),
    );
    bind(
        &mut fs_free,
        &mb,
        MergeBufferCL::<8, 24, 1>::fault_state_free_ref(),
    );
    bind(&mut sq, &mb, MergeBufferCL::<8, 24, 1>::squash_ref());
    let id_al = sim.declare_external(&alloc);
    let id_ct = sim.declare_external(&ctx);
    let id_bt = sim.declare_external(&beat);
    let id_fl = sim.declare_external(&fault);
    let id_ff = sim.declare_external(&fs_free);
    let _id_sq = sim.declare_external(&sq);
    sim.elaborate().expect("elaborate MergeBuffer");

    // Cycle 0: Allocate slot for fof vector load (sew=32, vl=4, vstart=0, vta=0 undisturbed, sib_total=1).
    let mut mb_idx = 0u16;
    let mut fs_idx = 0u32;
    sim.tick_parts(&mut [(id_al, &mut || {
        let r = alloc.call(MbAllocSlotReq {
            tid: 0,
            rob_idx: 5,
            uop_idx: 0,
            field_idx: 0,
            chunk_idx: 0,
            seqnum: ProbeVal::new(55),
            dest_vec_reg: 9,
            prev_vec_reg: 9,
            sew: 32,
            eew: 32,
            idx_eew: 0,
            vta: false,
            vl: 4,
            vstart: 0,
            fof: true,
            entry_id: 1,
            lq_pos: 1,
            fs_idx: MB_FS_IDX_NONE,
            sib_total: 1,
        });
        assert!(r.ok);
        mb_idx = r.mb_index;
        fs_idx = r.fs_idx;
    })]);

    // Cycle 1: Deliver vec_exec_context (mask = 0b1111, old_vd = 0xAA everywhere).
    sim.tick_parts(&mut [(id_ct, &mut || {
        ctx.call(MbExecContextReq {
            tid: 0,
            mb_index: mb_idx,
            vma_mask: 0x000F,
            vl: 4,
            vstart: 0,
            override_vl_vstart: true,
        })
    })]);

    // Cycle 2: Deliver beat for element 0 (bytes 0..4 = 0x11) AND fof fault at element 2!
    // Since e_first=0 and fault_elem=2 > 0, partial success requires elements 0 and 1.
    let mut data0 = [0u8; VLENB];
    data0[0] = 0x11;
    data0[1] = 0x22;
    data0[2] = 0x33;
    data0[3] = 0x44;
    sim.tick_parts(&mut [
        (id_bt, &mut || {
            beat.call(MbCflowBeatItem {
                valid: true,
                tid: 0,
                mb_index: mb_idx,
                rob_idx: 5,
                uop_idx: 0,
                entry_id: 1,
                dst_byte_mask: 0x000F,
                data: data0,
            })
        }),
        (id_fl, &mut || {
            fault.call(MbCflowFaultItem {
                valid: true,
                tid: 0,
                mb_index: mb_idx,
                rob_idx: 5,
                uop_idx: 0,
                entry_id: 1,
                fault_elem: 2,
                fault_info: FaultInfo {
                    fault_valid: true,
                    fault_code: 13,
                    fault_addr: 0xDEAD_0000,
                    fault_addr2: 0,
                    fault_inst: 0,
                },
            })
        }),
    ]);

    // Cycle 3: Deliver beat for element 1 (bytes 4..8 = 0x55) -> partial success completes!
    let mut data1 = [0u8; VLENB];
    data1[4] = 0x55;
    data1[5] = 0x66;
    data1[6] = 0x77;
    data1[7] = 0x88;
    sim.tick_parts(&mut [(id_bt, &mut || {
        beat.call(MbCflowBeatItem {
            valid: true,
            tid: 0,
            mb_index: mb_idx,
            rob_idx: 5,
            uop_idx: 0,
            entry_id: 1,
            dst_byte_mask: 0x00F0,
            data: data1,
        })
    })]);

    // Cycle 4-5: Let staged create_vec_load fire and free fault_state via W46.
    sim.tick();
    sim.tick_parts(&mut [(id_ff, &mut || {
        fs_free.call(MbFaultStateFreeReq { tid: 0, fs_idx })
    })]);
    sim.tick();

    let sb = sink.borrow();
    assert_eq!(sb.create_cnt, 1);
    let c = sb.create_log[0];
    assert!(c.valid && !c.fault_info.fault_valid);
    assert!(c.vl_new_valid && c.vl_new == 2);
    assert!(c.emit_trunc_squash); // vta=0 undisturbed -> truncation squash!
    assert_eq!(mb.borrow().mb_free_count(), 8);
}

// ============================================================================
// 3. PhysicalStoreQueueCL tests
// ============================================================================

#[test]
fn psq_credits_forwarding_settle_drain_and_deferred_raw() {
    let mut sim = Sim::new();
    let psq = sim.add_named("psq", PhysicalStoreQueueCL::<16, 8, 32, 1>::construct(7));
    let sink = sim.add_named("psq_sink", PsqSinkCL::construct());
    {
        let mut p = psq.borrow_mut();
        bind(&mut p.out_drain_pa, &sink, PsqSinkCL::recv_drain_ref());
        bind(&mut p.out_uop_drained, &sink, PsqSinkCL::recv_drained_ref());
        bind(&mut p.out_reissue_tlb, &sink, PsqSinkCL::recv_reissue_ref());
        bind(&mut p.out_deferred_raw, &sink, PsqSinkCL::recv_def_raw_ref());
        bind(&mut p.out_async_fault, &sink, PsqSinkCL::recv_afault_ref());
        bind(&mut p.out_nc_sc_verdict, &sink, PsqSinkCL::recv_ncsc_ref());
        bind(&mut p.out_resp_pending, &sink, PsqSinkCL::recv_resp_pending_ref());
        bind(
            &mut sink.borrow_mut().ack_c,
            &psq,
            PhysicalStoreQueueCL::<16, 8, 32, 1>::drain_ack_ref(),
        );
    }

    let mut resv: Caller<PsqReserveCreditsReq, ()> = Caller::unbound();
    let mut waddr: Caller<PsqWriteAddrReq, PsqWriteAddrResp> = Caller::unbound();
    let mut wdata: Caller<PsqWriteDataReq, bool> = Caller::unbound();
    let mut fwd: Caller<PsqForwardQueryReq, ()> = Caller::unbound();
    let mut fwd_r: Caller<usize, PsqForwardResp> = Caller::unbound();
    let mut can_wb: Caller<PsqSetCanWbReq, ()> = Caller::unbound();
    let mut dc_resp: Caller<PsqDcacheRespIn, ()> = Caller::unbound();
    let mut tlb_resp: Caller<PsqTlbRespIn, ()> = Caller::unbound();
    let mut settle: Caller<PsqSettlePulsesIn, ()> = Caller::unbound();

    bind(
        &mut resv,
        &psq,
        PhysicalStoreQueueCL::<16, 8, 32, 1>::reserve_credits_ref(),
    );
    bind(
        &mut waddr,
        &psq,
        PhysicalStoreQueueCL::<16, 8, 32, 1>::write_addr_ref(),
    );
    bind(
        &mut wdata,
        &psq,
        PhysicalStoreQueueCL::<16, 8, 32, 1>::write_data_ref(),
    );
    bind(
        &mut fwd,
        &psq,
        PhysicalStoreQueueCL::<16, 8, 32, 1>::forward_query_ref(),
    );
    bind(
        &mut fwd_r,
        &psq,
        PhysicalStoreQueueCL::<16, 8, 32, 1>::read_forward_resp_ref(),
    );
    bind(
        &mut can_wb,
        &psq,
        PhysicalStoreQueueCL::<16, 8, 32, 1>::set_can_wb_ref(),
    );
    bind(
        &mut dc_resp,
        &psq,
        PhysicalStoreQueueCL::<16, 8, 32, 1>::dcache_store_resp_ref(),
    );
    bind(
        &mut tlb_resp,
        &psq,
        PhysicalStoreQueueCL::<16, 8, 32, 1>::tlb_resp_ref(),
    );
    bind(
        &mut settle,
        &psq,
        PhysicalStoreQueueCL::<16, 8, 32, 1>::settle_pulses_ref(),
    );

    let id_resv = sim.declare_external(&resv);
    let id_wa = sim.declare_external(&waddr);
    let id_wd = sim.declare_external(&wdata);
    let id_fq = sim.declare_external(&fwd);
    let id_fr = sim.declare_external(&fwd_r);
    let id_cw = sim.declare_external(&can_wb);
    let id_dr = sim.declare_external(&dc_resp);
    let id_tr = sim.declare_external(&tlb_resp);
    let id_sp = sim.declare_external(&settle);
    sim.elaborate().expect("elaborate PSQ");

    // Initial credits: PSQ_SZ(16) + ORB_SZ(8) = 24.
    assert_eq!(psq.borrow().free_credits, 24);

    // Cycle 0: Reserve scalar store (vsq_pos=0, vsq_id=0, nsLsElem=2) and Nacked store (vsq_pos=1, vsq_id=1, nsLsElem=2).
    let mut r_items = [PSQ_RESERVE_ITEM_EMPTY; STORE_INSERT_PORTS];
    r_items[0] = PsqReserveItem {
        vsq_id: 0,
        vsq_pos: 0,
        ns_ls_elem: 2,
        ordered: false,
        barrier: false,
        is_release: false,
        lq_snap_pos: 0,
    };
    r_items[1] = PsqReserveItem {
        vsq_id: 1,
        vsq_pos: 1,
        ns_ls_elem: 2,
        ordered: false,
        barrier: false,
        is_release: false,
        lq_snap_pos: 0,
    };
    sim.tick_parts(&mut [(id_resv, &mut || {
        resv.call(PsqReserveCreditsReq {
            tid: 0,
            len: 2,
            items: r_items,
        })
    })]);
    sim.tick();
    assert_eq!(psq.borrow().free_credits, 20); // 24 - 4

    // Cycle 1: STA for store 0 (aligned scalar -> psLsElem=1, releases 1 credit -> free_credits=21)
    // and Nacked STA for store 1 (psLsElem=1, releases 1 credit -> free_credits=22).
    let mut bm = [BANK_BYTE_EMPTY; VLENB];
    for b in 0..4 {
        bm[b] = BankByteEntry {
            present: true,
            bankaddr: 0,
        };
    }
    let mut ps0 = 0u32;
    sim.tick_parts(&mut [(id_wa, &mut || {
        let r0 = waddr.call(PsqWriteAddrReq {
            tid: 0,
            vsq_id: 0,
            vsq_pos: 0,
            ns_ls_elem: 2,
            ps_ls_elem: 1,
            is_release_call: true,
            vaddr: 0x1000,
            line_paddr: 0x8000_1000,
            bank_map: bm,
            bank_to_reg: [0; 16],
            elem_set: [0; MAX_FLOW_NUM],
                bank_to_elem: 0,
            size: 4,
            memory_type: MEM_TYPE_CACHEABLE,
            has_exception: false,
            nack: false,
            cbo_class: CBO_NONE,
            is_sc: false,
            is_atom_w: false,
            force_virt: false,
            priv_mode: 3,
            may_duplicate: false,
        });
        assert!(r0.ok);
        ps0 = r0.ps_idx;

        let r1 = waddr.call(PsqWriteAddrReq {
            tid: 0,
            vsq_id: 1,
            vsq_pos: 1,
            ns_ls_elem: 2,
            ps_ls_elem: 1,
            is_release_call: true,
            vaddr: 0x2000,
            line_paddr: 0,
            bank_map: bm,
            bank_to_reg: [0; 16],
            elem_set: [0; MAX_FLOW_NUM],
                bank_to_elem: 0,
            size: 4,
            memory_type: MEM_TYPE_CACHEABLE,
            has_exception: false,
            nack: true,
            cbo_class: CBO_NONE,
            is_sc: false,
            is_atom_w: false,
            force_virt: false,
            priv_mode: 3,
            may_duplicate: false,
        });
        assert!(r1.ok);
    })]);
    sim.tick();
    assert_eq!(psq.borrow().free_credits, 22); // 20 + 1 + 1

    // Cycle 2: Forward query before write_data -> FWD_OUT_DATA_INVALID!
    // Also deliver write_data for store 0.
    let mut fq_items = [PSQ_FWD_QUERY_ITEM_EMPTY; LOAD_PORTS];
    fq_items[0] = PsqFwdQueryItem {
        valid: true,
        tid: 0,
        slot: 0,
        line_paddr: 0x8000_1000,
        byte_set: 0x0F,
        sq_snap: 2,
        visibility: 2,
        memory_type: MEM_TYPE_CACHEABLE,
        pair_vsq_ref_valid: false,
        pair_vsq_ref: 0,
        lq_idx: 0,
    };
    let mut sdata = [0u8; VLENB];
    sdata[0] = 0xDE;
    sdata[1] = 0xAD;
    sdata[2] = 0xBE;
    sdata[3] = 0xEF;
    sim.tick_parts(&mut [
        (id_fq, &mut || {
            fwd.call(PsqForwardQueryReq {
                len: 1,
                reqs: fq_items,
            })
        }),
        (id_wd, &mut || {
            let nack = wdata.call(PsqWriteDataReq {
                tid: 0,
                form: WD_FORM_CFLOW,
                entry_or_vsq: ps0 as usize,
                vsq_id: 0,
                vsq_pos: 0,
                alloc_gen: 1,
                byte_lanes: 0x0F,
                data: sdata,
                sc_outcome: 0,
                amo_is_capture: false,
                cbo_zero: false,
                is_vec_park: false,
            });
            assert!(!nack);
        }),
    ]);

    // Cycle 3: Previous forward query returned DATA_INVALID; now re-query -> HIT!
    // Also query partial overlap (0xFF vs 0x0F) -> INCOMPLETE, and device query -> MISS.
    let mut r_di = PsqForwardResp::default();
    fq_items[1] = PsqFwdQueryItem {
        valid: true,
        tid: 0,
        slot: 1,
        line_paddr: 0x8000_1000,
        byte_set: 0xFF,
        sq_snap: 2,
        visibility: 2,
        memory_type: MEM_TYPE_CACHEABLE,
        pair_vsq_ref_valid: false,
        pair_vsq_ref: 0,
        lq_idx: 0,
    };
    fq_items[2] = PsqFwdQueryItem {
        valid: true,
        tid: 0,
        slot: 2,
        line_paddr: 0x8000_1000,
        byte_set: 0x0F,
        sq_snap: 2,
        visibility: 2,
        memory_type: MEM_TYPE_DEVICE_IO,
        pair_vsq_ref_valid: false,
        pair_vsq_ref: 0,
        lq_idx: 0,
    };
    sim.tick_parts(&mut [
        (id_fr, &mut || r_di = fwd_r.call(0)),
        (id_fq, &mut || {
            fwd.call(PsqForwardQueryReq {
                len: 3,
                reqs: fq_items,
            })
        }),
    ]);
    assert_eq!(r_di.outcome, FWD_OUT_DATA_INVALID);

    // Cycle 4: Read HIT/INCOMPLETE/MISS responses; deliver STA settle pulse (3 cycles after Cycle 1 STA!)
    // and set_can_wb on store 0.
    let mut r_hit = PsqForwardResp::default();
    let mut r_inc = PsqForwardResp::default();
    sim.tick_parts(&mut [
        (id_fr, &mut || {
            r_hit = fwd_r.call(0);
            r_inc = fwd_r.call(1);
        }),
        (id_sp, &mut || {
            settle.call(PsqSettlePulsesIn {
                sta_pulse: true,
                deferred_pulse: false,
            })
        }),
        (id_cw, &mut || {
            let mut pos = [0u64; 16];
            pos[0] = 0;
            can_wb.call(PsqSetCanWbReq {
                tid: 0,
                len: 1,
                positions: pos,
            })
        }),
    ]);
    assert_eq!(r_hit.outcome, FWD_OUT_HIT);
    assert_eq!(r_hit.data[0], 0xDE);
    assert_eq!(r_hit.data[3], 0xEF);
    assert_eq!(r_inc.outcome, FWD_OUT_INCOMPLETE);

    // Cycle 5-7: Store 0 drains; credit returns at the
    // downstream accept (PSQ section 3.5 pop-on-accept,
    // DEV2-S7), one cycle after the beat. Store 1
    // (Nacked) already emitted out_reissue_tlb!
    sim.tick();
    sim.tick();
    sim.tick();
    sim.tick();
    assert_eq!(psq.borrow().free_credits, 23);
    assert_eq!(sink.borrow().drain_cnt, 1);
    assert_eq!(sink.borrow().drained_cnt, 1);
    assert_eq!(sink.borrow().reissue_cnt, 1);

    // Deliver TLB response for store 1's re-issue -> triggers deferred RAW fire!
    let hint = sink.borrow().reissue_log[0].tlb_hint;
    let beat_tag = sink.borrow().drain_log[0].idx;
    sim.tick_parts(&mut [
        (id_tr, &mut || {
            tlb_resp.call(PsqTlbRespIn {
                tlb_hint: hint,
                line_paddr: 0x8000_2000,
                memory_type: MEM_TYPE_CACHEABLE,
                fault: false,
                nack: false,
            })
        }),
        (id_dr, &mut || {
            dc_resp.call(PsqDcacheRespIn {
                tag_idx: beat_tag,
                fault: 0,
                exok: false,
            })
        }),
    ]);
    sim.tick();
    sim.tick();
    sim.tick();
    assert_eq!(sink.borrow().def_raw_cnt, 1);
    assert_eq!(sink.borrow().def_raw_log[0].line_paddr, 0x8000_2000);
}

#[test]
fn lsqv2_eew_ne_sew_and_indexed_sub_uop_geometry() {
    use nova::cl::lsq_v2::load_unit::pure::coalesce_vec_flows;
    use nova::cl::lsq_v2::merge_buffer::{pure as mb_pure, MB_SLOT_EMPTY};
    use nova::cl::lsq_v2::vector_lsq::pure as vlsq_pure;

    // 1. Widening EEW < SEW (vle32.v under SEW=64), FC-1(a)
    // SEW-lane dest: VLEN/SEW=2 flows/chunk, flow e at
    // byte e*8, EEW bytes low in the SEW lane.
    assert_eq!(vlsq_pure::flow_num(VEC_MODE_UNIT_STRIDE, 32, 64, true), 2);
    let plan_u = coalesce_vec_flows(
        VEC_MODE_UNIT_STRIDE, 0x1000, 0, 0, 0xFFFF, 64, 32, 0, 0, 2, 0, 0, 0, false,
    );
    assert_eq!(plan_u.count, 1);
    assert_eq!(plan_u.cflows[0].reg_byte_mask, 0x0F0F); // lanes 0,8 low 4B each

    let mut slot = MB_SLOT_EMPTY;
    slot.sew = 64;
    slot.eew = 32;
    slot.idx_eew = 0;
    slot.vl = 2;
    let sm1 = mb_pure::compute_static_mask(&slot, 0xFFFF, 2, 0);
    assert_eq!(sm1, 0x0003);
    assert_eq!(mb_pure::expected_byte_mask(sm1, 4), 0x00FF);

    // 2. Indexed idx_eew < eew (vluxei32.v under SEW=64, LMUL=2): chunk 1 reads index lanes 2..3.
    let idx_op: u128 = 0x0000_0008u128
        | (0x0000_0010u128 << 32)
        | (0x0000_0018u128 << 64)
        | (0x0000_0020u128 << 96);
    assert_eq!(
        vlsq_pure::compute_flow_vaddr(VEC_MODE_INDEXED, 0x2000, 0, idx_op, 64, 64, 32, 0, 0, 1, 0),
        0x2018
    );
    assert_eq!(
        vlsq_pure::compute_flow_vaddr(VEC_MODE_INDEXED, 0x2000, 0, idx_op, 64, 64, 32, 0, 0, 1, 1),
        0x2020
    );

    // 3. Indexed idx_eew > eew (vluxei32.v under SEW=8, LMUL=1): 4 flows/uop, chunk 1 targets local lanes 4..7.
    assert_eq!(vlsq_pure::elem_flow_count_with_idx(VEC_MODE_INDEXED, 8, 8, 32), 4);
    assert_eq!(vlsq_pure::flow_num_with_idx(VEC_MODE_INDEXED, 8, 8, 32, true), 4);
    let idx_op_cf: u128 = 0x1u128 | (0x2u128 << 32) | (0x3u128 << 64) | (0x4u128 << 96);
    let plan_i = coalesce_vec_flows(
        VEC_MODE_INDEXED, 0x3000, 0, idx_op_cf, 0x000F, 8, 8, 32, 0, 8, 0, 0, 1, false,
    );
    assert_eq!(plan_i.count, 1);
    assert_eq!(plan_i.cflows[0].reg_byte_mask, 0x00F0); // bytes 4..7 of vd

    let mut islot = MB_SLOT_EMPTY;
    islot.sew = 8;
    islot.eew = 8;
    islot.idx_eew = 32;
    islot.chunk_idx = 1;
    islot.vl = 8;
    let sm2 = mb_pure::compute_static_mask(&islot, 0x000F, 8, 0);
    assert_eq!(sm2, 0x00F0);
    assert_eq!(mb_pure::expected_byte_mask(sm2, 1), 0x00F0);
}

#[test]
fn psq_redirect_clean_blocks_late_cflow_entry_leak() {
    use nova::cl::lsq_v2::psq::{
        PhysicalStoreQueueCL, PsqRedirectCleanReq, PsqReserveCreditsReq, PsqReserveItem,
        PsqUopKey, PsqWriteAddrReq, PsqWriteAddrResp, PSQ_RESERVE_ITEM_EMPTY,
    };
    use nova::cl::lsq_v2::types::BANK_BYTE_EMPTY;

    let mut sim = Sim::new();
    let psq = sim.add_named("psq_leak", PhysicalStoreQueueCL::<16, 8, 32, 1>::construct(7));
    let sink = sim.add_named("psq_leak_sink", PsqSinkCL::construct());
    {
        let mut p = psq.borrow_mut();
        bind(&mut p.out_drain_pa, &sink, PsqSinkCL::recv_drain_ref());
        bind(&mut p.out_uop_drained, &sink, PsqSinkCL::recv_drained_ref());
        bind(&mut p.out_reissue_tlb, &sink, PsqSinkCL::recv_reissue_ref());
        bind(&mut p.out_deferred_raw, &sink, PsqSinkCL::recv_def_raw_ref());
        bind(&mut p.out_async_fault, &sink, PsqSinkCL::recv_afault_ref());
        bind(&mut p.out_nc_sc_verdict, &sink, PsqSinkCL::recv_ncsc_ref());
        bind(&mut p.out_resp_pending, &sink, PsqSinkCL::recv_resp_pending_ref());
        bind(
            &mut sink.borrow_mut().ack_c,
            &psq,
            PhysicalStoreQueueCL::<16, 8, 32, 1>::drain_ack_ref(),
        );
    }

    let mut resv: Caller<PsqReserveCreditsReq, ()> = Caller::unbound();
    let mut waddr: Caller<PsqWriteAddrReq, PsqWriteAddrResp> = Caller::unbound();
    let mut redir: Caller<PsqRedirectCleanReq, ()> = Caller::unbound();
    let mut cret: Caller<PsqUopKey, ()> = Caller::unbound();

    bind(&mut resv, &psq, PhysicalStoreQueueCL::<16, 8, 32, 1>::reserve_credits_ref());
    bind(&mut waddr, &psq, PhysicalStoreQueueCL::<16, 8, 32, 1>::write_addr_ref());
    bind(&mut redir, &psq, PhysicalStoreQueueCL::<16, 8, 32, 1>::redirect_clean_ref());
    bind(&mut cret, &psq, PhysicalStoreQueueCL::<16, 8, 32, 1>::cancel_return_ref());

    let id_resv = sim.declare_external(&resv);
    let id_wa = sim.declare_external(&waddr);
    let id_rc = sim.declare_external(&redir);
    let id_cr = sim.declare_external(&cret);
    sim.elaborate().expect("elaborate PSQ");

    // Reserve a 2-cflow vector store at vsq_pos=5.
    sim.tick_parts(&mut [(id_resv, &mut || {
        let mut items = [PSQ_RESERVE_ITEM_EMPTY; STORE_INSERT_PORTS];
        items[0] = PsqReserveItem { vsq_id: 0, vsq_pos: 0, ns_ls_elem: 2, ordered: false, barrier: false, is_release: false, lq_snap_pos: 0 };
        resv.call(PsqReserveCreditsReq { tid: 0, len: 1, items });
    })]);
    sim.tick();
    assert_eq!(psq.borrow().free_credits, 22);

    // Cflow 0 arrives, then redirect_clean squashes vsq_pos >= 5 on the next cycle.
    let mut bm = [BANK_BYTE_EMPTY; 16];
    bm[0].present = true;
    let mut wa_ok0 = false;
    sim.tick_parts(&mut [(id_wa, &mut || {
        let r = waddr.call(PsqWriteAddrReq {
            tid: 0, vsq_id: 0, vsq_pos: 0, ns_ls_elem: 2, ps_ls_elem: 2, is_release_call: true,
            vaddr: 0x1000, line_paddr: 0x1000, bank_map: bm, bank_to_reg: [0; 16], elem_set: [0; 16],
                bank_to_elem: 0,
            size: 8, memory_type: MEM_TYPE_CACHEABLE, has_exception: false, nack: false,
            cbo_class: 0, is_sc: false, is_atom_w: false, force_virt: false, priv_mode: 3,
            may_duplicate: false,
        });
        wa_ok0 = r.ok;
    })]);
    sim.tick();
    assert!(wa_ok0);
    assert_eq!(psq.borrow().stores_in_flight, 1);

    sim.tick_parts(&mut [(id_rc, &mut || {
        redir.call(PsqRedirectCleanReq { tid: 0, vsq_snap_pos: 0 });
    })]);
    sim.tick();
    assert_eq!(psq.borrow().stores_in_flight, 0);

    // Late cflow 1 arrives from StoreUnit.sta_s1 before cancel_return: MUST be rejected!
    let mut wa_ok1 = true;
    sim.tick_parts(&mut [(id_wa, &mut || {
        let r = waddr.call(PsqWriteAddrReq {
            tid: 0, vsq_id: 0, vsq_pos: 0, ns_ls_elem: 2, ps_ls_elem: 2, is_release_call: false,
            vaddr: 0x1040, line_paddr: 0x1040, bank_map: bm, bank_to_reg: [0; 16], elem_set: [0; 16],
                bank_to_elem: 0,
            size: 8, memory_type: MEM_TYPE_CACHEABLE, has_exception: false, nack: false,
            cbo_class: 0, is_sc: false, is_atom_w: false, force_virt: false, priv_mode: 3,
            may_duplicate: false,
        });
        wa_ok1 = r.ok;
    })]);
    sim.tick();
    assert!(!wa_ok1, "late cflow after redirect_clean must not allocate a PSQ entry");

    // cancel_return pays remaining 1 credit and clears meta; zero entries leaked.
    sim.tick_parts(&mut [(id_cr, &mut || {
        cret.call(PsqUopKey { tid: 0, vsq_pos: 0 });
    })]);
    sim.tick();
    assert_eq!(psq.borrow().stores_in_flight, 0);
    assert_eq!(psq.borrow().free_credits, 24);
    assert_eq!(psq.borrow().free_slot_count(), 16);
}

#[test]
fn store_unit_squash_reclaims_vstd_and_decode_allows_gt8_indexed_seg_uops() {
    use nova::cl::decode::pure::vec_lsu_split_plan;
    use nova::cl::lsq_v2::store_unit::{
        ExecStoreDataReq, StoreSquashReq, StoreUnitCL, EXEC_STORE_DATA_EMPTY,
    };
    use nova::isa::pure::Tag;

    // Bucket B: vloxseg8ei64 at SEW=32, LMUL=1 -> fields=8, data_regs=1 (8<=8 legal), idx_regs=2 -> 16 uops.
    let vt_e32_m1 = 2u64 << 3;
    let (ill, uops, ch, is_idx) = vec_lsu_split_plan(Tag::TagVloxseg, 8, 8, vt_e32_m1);
    assert!(!ill && is_idx && ch == 2 && uops == 16);
    // vloxseg8ei64 at SEW=32, LMUL=2 -> fields*data_regs = 16 > 8 (illegal).
    let vt_e32_m2 = (2u64 << 3) | 1;
    let (ill2, _, _, _) = vec_lsu_split_plan(Tag::TagVloxseg, 8, 8, vt_e32_m2);
    assert!(ill2);

    // Bucket A: repeatedly dispatching vector store data then squashing must not overflow VSTD_CAP (8).
    let mut sim = Sim::new();
    let su = sim.add_named("su_vstd_sq", StoreUnitCL::<1>::construct(6, 6));
    let mut std_c: Caller<ExecStoreDataReq, ()> = Caller::unbound();
    let mut sq_c: Caller<StoreSquashReq, ()> = Caller::unbound();
    bind(&mut std_c, &su, StoreUnitCL::<1>::execute_store_data_ref());
    bind(&mut sq_c, &su, StoreUnitCL::<1>::squash_ref());
    let id_std = sim.declare_external(&std_c);
    let id_sq = sim.declare_external(&sq_c);
    sim.elaborate().expect("elaborate StoreUnit");

    for k in 0u64..12u64 {
        sim.tick_parts(&mut [(id_std, &mut || {
            let mut req = EXEC_STORE_DATA_EMPTY;
            req.valid = true;
            req.is_vec = true;
            req.tid = 0;
            req.vsq_id = k as u32;
            req.vsq_pos = k;
            req.uop_idx = 0;
            std_c.call(req);
        })]);
        sim.tick_parts(&mut [(id_sq, &mut || {
            sq_c.call(StoreSquashReq {
                tid: 0,
                boundary_rob_idx: 0,
                vsq_snap_pos: k,
                include_inst: true,
            });
        })]);
    }
    sim.tick();
    assert_eq!(su.borrow().vstd.iter().filter(|r| r.valid).count(), 0);
}


// ============================================================================
// DEV3-S5: PSQ Exclusive Frontiers, Dual Planes, Chunked Cleanup & Banking
// ============================================================================

#[test]
fn dev3_s5_psq_exclusive_f_amo_trace_dual_planes_and_banked_write_budget() {
    use nova::cl::lsq_v2::psq::{
        PhysicalStoreQueueCL, PsqDcacheRespIn, PsqDrainPaReq, PsqReserveCreditsReq,
        PsqReserveItem, PsqSetCanWbReq, PsqSettlePulsesIn, PsqUopKey, PsqVsqWalkHints,
        PsqWriteAddrReq, PsqWriteAddrResp, PsqWriteDataReq, PSQ_RESERVE_ITEM_EMPTY,
        WD_FORM_CFLOW,
    };
    use nova::cl::lsq_v2::types::pure::{age_key, is_after, is_not_before};

    // Parity-banked PSQ<64, 16, 128, 1> (2 banks of 32 slots, 3W/bank budget, 4-bit alloc_gen).
    let mut sim = Sim::new();
    let psq = sim.add(PhysicalStoreQueueCL::<64, 16, 128, 1>::construct(9));
    let sink = sim.add(PsqSinkCL::construct());
    {
        let mut p = psq.borrow_mut();
        bind(&mut p.out_drain_pa, &sink, PsqSinkCL::recv_drain_ref());
        bind(&mut p.out_uop_drained, &sink, PsqSinkCL::recv_drained_ref());
        bind(&mut p.out_reissue_tlb, &sink, PsqSinkCL::recv_reissue_ref());
        bind(&mut p.out_deferred_raw, &sink, PsqSinkCL::recv_def_raw_ref());
        bind(&mut p.out_async_fault, &sink, PsqSinkCL::recv_afault_ref());
        bind(&mut p.out_nc_sc_verdict, &sink, PsqSinkCL::recv_ncsc_ref());
        bind(&mut p.out_resp_pending, &sink, PsqSinkCL::recv_resp_pending_ref());
    }
    bind(
        &mut sink.borrow_mut().ack_c,
        &psq,
        PhysicalStoreQueueCL::<64, 16, 128, 1>::drain_ack_ref(),
    );

    let mut resv: Caller<PsqReserveCreditsReq, ()> = Caller::unbound();
    let mut waddr: Caller<PsqWriteAddrReq, PsqWriteAddrResp> = Caller::unbound();
    let mut wdata: Caller<PsqWriteDataReq, bool> = Caller::unbound();
    let mut can_wb: Caller<PsqSetCanWbReq, ()> = Caller::unbound();
    let mut dc_resp: Caller<PsqDcacheRespIn, ()> = Caller::unbound();
    let mut settle: Caller<PsqSettlePulsesIn, ()> = Caller::unbound();
    let mut hints: Caller<PsqVsqWalkHints<1>, ()> = Caller::unbound();
    let mut zpart: Caller<PsqUopKey, ()> = Caller::unbound();

    bind(&mut resv, &psq, PhysicalStoreQueueCL::<64, 16, 128, 1>::reserve_credits_ref());
    bind(&mut waddr, &psq, PhysicalStoreQueueCL::<64, 16, 128, 1>::write_addr_ref());
    bind(&mut wdata, &psq, PhysicalStoreQueueCL::<64, 16, 128, 1>::write_data_ref());
    bind(&mut can_wb, &psq, PhysicalStoreQueueCL::<64, 16, 128, 1>::set_can_wb_ref());
    bind(&mut dc_resp, &psq, PhysicalStoreQueueCL::<64, 16, 128, 1>::dcache_store_resp_ref());
    bind(&mut settle, &psq, PhysicalStoreQueueCL::<64, 16, 128, 1>::settle_pulses_ref());
    bind(&mut hints, &psq, PhysicalStoreQueueCL::<64, 16, 128, 1>::update_vsq_walk_hints_ref());
    bind(&mut zpart, &psq, PhysicalStoreQueueCL::<64, 16, 128, 1>::zero_participation_release_ref());

    let id_r = sim.declare_external(&resv);
    let id_wa = sim.declare_external(&waddr);
    let id_wd = sim.declare_external(&wdata);
    let id_cw = sim.declare_external(&can_wb);
    let id_dr = sim.declare_external(&dc_resp);
    let id_st = sim.declare_external(&settle);
    let id_h = sim.declare_external(&hints);
    let id_zp = sim.declare_external(&zpart);
    sim.elaborate().expect("elaborate PSQ64 DEV3-S5");

    // 1. Exclusive F AMO self-exclusion worked trace (PSQ §3.8 / LSQ-49):
    //    Reserve positions 0..10 as zero-part (settled) and position 10 as AMO store half (holder).
    for pos in 0..10u64 {
        let mut items = [PSQ_RESERVE_ITEM_EMPTY; STORE_INSERT_PORTS];
        items[0] = PsqReserveItem { vsq_id: age_key(pos, 9), vsq_pos: pos, ns_ls_elem: 1, ..PSQ_RESERVE_ITEM_EMPTY };
        sim.tick_parts(&mut [(id_r, &mut || resv.call(PsqReserveCreditsReq { tid: 0, len: 1, items }))]);
        sim.tick_parts(&mut [(id_zp, &mut || zpart.call(PsqUopKey { tid: 0, vsq_pos: pos }))]);
    }
    let mut items10 = [PSQ_RESERVE_ITEM_EMPTY; STORE_INSERT_PORTS];
    items10[0] = PsqReserveItem { vsq_id: age_key(10, 9), vsq_pos: 10, ns_ls_elem: 2, ..PSQ_RESERVE_ITEM_EMPTY };
    sim.tick_parts(&mut [(id_r, &mut || resv.call(PsqReserveCreditsReq { tid: 0, len: 1, items: items10 }))]);
    sim.tick();

    let fr = psq.borrow().frontiers_read((0, 11));
    assert_eq!(fr.drain_pos, 10);
    assert_eq!(fr.drain, 10, "exclusive F publishes holder 10 directly (no min-1)");
    // Snapshot form for AMO load half (sq_snap = 10): is_not_before(10, 10) = true (no self-wait!).
    assert!(is_not_before(fr.drain, 10, 9));
    // Named-store form for pos 10: is_after(10, 10) = false until pos 10 drains!
    assert!(!is_after(fr.drain, 10, 9));

    // Verify stored chunked walk pointer matches exclusive F = 10 (10 <= PsqWalkChunk=16).
    assert_eq!(psq.borrow().state_frontier_drain[0], 10);

    // 2. Write addr + data + settle for pos 10 -> summary counters & 3 decoded ready flags!
    let mut bm = [BANK_BYTE_EMPTY; VLENB];
    bm[0] = BankByteEntry { present: true, bankaddr: 0 };
    let mut wa_r = PsqWriteAddrResp::default();
    sim.tick_parts(&mut [(id_wa, &mut || {
        wa_r = waddr.call(PsqWriteAddrReq {
            tid: 0, vsq_id: 10, vsq_pos: 10, ns_ls_elem: 2, ps_ls_elem: 1, is_release_call: true,
            vaddr: 0x8000_0000, line_paddr: 0x8000_0000, bank_map: bm, bank_to_reg: [0; VLENB],
            elem_set: [0; MAX_FLOW_NUM], bank_to_elem: 0, size: 1, memory_type: MEM_TYPE_CACHEABLE,
            has_exception: false, nack: false, cbo_class: CBO_NONE, is_sc: false, is_atom_w: false,
            force_virt: false, priv_mode: 3,
            may_duplicate: false,
        });
    })]);
    assert!(wa_r.ok && !wa_r.bank_stalled);
    sim.tick_parts(&mut [(id_wd, &mut || {
        assert!(!wdata.call(PsqWriteDataReq {
            tid: 0, form: WD_FORM_CFLOW, entry_or_vsq: wa_r.ps_idx as usize,
            vsq_id: 10, vsq_pos: 10, alloc_gen: wa_r.alloc_gen, byte_lanes: 1,
            data: [0xAB; VLENB], sc_outcome: 0, amo_is_capture: false, cbo_zero: false,
            is_vec_park: false,
        }));
    })]);
    sim.tick();
    sim.tick_parts(&mut [(id_st, &mut || settle.call(PsqSettlePulsesIn { sta_pulse: true, deferred_pulse: false }))]);
    sim.tick();
    let m10 = psq.borrow().uop_meta[10];
    assert!(m10.addr_rdy && m10.data_rdy && m10.raw_rdy, "all 3 decoded ready flags must be set");
    assert_eq!((m10.valid_addr_cnt, m10.data_valid_cnt, m10.raw_settled_cnt), (1, 1, 1));

    // 3. Drain pos 10 -> beats_accepted increments on accept, resp_sealed sets, beats_responded increments on resp!
    let mut cw_pos = [0u64; 16];
    cw_pos[0] = 10;
    sim.tick_parts(&mut [(id_cw, &mut || can_wb.call(PsqSetCanWbReq { tid: 0, len: 1, positions: cw_pos }))]);
    for _ in 0..4 { sim.tick(); }
    assert_eq!(psq.borrow().beats_accepted[10], 1);
    assert_eq!(psq.borrow().beats_responded[10], 0);
    assert!(psq.borrow().resp_sealed[10]);
    assert!(!psq.borrow().is_resp_complete((0, 10)));
    assert_eq!(psq.borrow().frontiers_read((0, 11)).resp_frontier_pos, 10);

    let tag = sink.borrow().drain_log[0].idx;
    sim.tick_parts(&mut [(id_dr, &mut || dc_resp.call(PsqDcacheRespIn { tag_idx: tag, fault: 0, exok: false }))]);
    sim.tick();
    assert_eq!(psq.borrow().beats_responded[10], 1);
    assert!(psq.borrow().is_resp_complete((0, 10)));
    assert_eq!(psq.borrow().frontiers_read((0, 11)).resp_frontier_pos, 11);

    // 4. O(1) marked-range jump + dealloc clamp via update_vsq_walk_hints!
    sim.tick_parts(&mut [(id_h, &mut || hints.call(PsqVsqWalkHints {
        dealloc_ptr: [11], enq_ptr: [11], marked_valid: [false], marked_lo: [0], marked_hi: [0],
    }))]);
    sim.tick();
    assert_eq!(psq.borrow().state_frontier_resp[0], 11);
    let _ = PsqDrainPaReq::default();
}

#[test]
fn dev3_s5_psq_detached_cursor_16node_victim_self_replay_credit_conservation_and_window_cancel() {
    use nova::cl::lsq_v2::psq::{
        PhysicalStoreQueueCL, PsqPresearchS0Req, PsqReplaySearchReq, PsqReplaySearchResp,
        PsqReserveCreditsReq, PsqReserveItem, PsqWriteAddrReq, PsqWriteAddrResp,
        PSQ_RESERVE_ITEM_EMPTY,
    };

    // PSQ<32, 16, 64, 1>: 32 physical slots (2 banks x 16), 48 total credits.
    let mut sim = Sim::new();
    let psq = sim.add(PhysicalStoreQueueCL::<32, 16, 64, 1>::construct(8));
    let sink = sim.add(PsqSinkCL::construct());
    {
        let mut p = psq.borrow_mut();
        bind(&mut p.out_drain_pa, &sink, PsqSinkCL::recv_drain_ref());
        bind(&mut p.out_uop_drained, &sink, PsqSinkCL::recv_drained_ref());
        bind(&mut p.out_reissue_tlb, &sink, PsqSinkCL::recv_reissue_ref());
        bind(&mut p.out_deferred_raw, &sink, PsqSinkCL::recv_def_raw_ref());
        bind(&mut p.out_async_fault, &sink, PsqSinkCL::recv_afault_ref());
        bind(&mut p.out_nc_sc_verdict, &sink, PsqSinkCL::recv_ncsc_ref());
        bind(&mut p.out_resp_pending, &sink, PsqSinkCL::recv_resp_pending_ref());
    }
    bind(
        &mut sink.borrow_mut().ack_c,
        &psq,
        PhysicalStoreQueueCL::<32, 16, 64, 1>::drain_ack_ref(),
    );

    let mut resv: Caller<PsqReserveCreditsReq, ()> = Caller::unbound();
    let mut waddr: Caller<PsqWriteAddrReq, PsqWriteAddrResp> = Caller::unbound();
    let mut ps0: Caller<PsqPresearchS0Req, ()> = Caller::unbound();
    let mut rsearch: Caller<PsqReplaySearchReq, PsqReplaySearchResp> = Caller::unbound();

    bind(&mut resv, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::reserve_credits_ref());
    bind(&mut waddr, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::write_addr_ref());
    bind(&mut ps0, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::replay_presearch_s0_ref());
    bind(&mut rsearch, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::replay_search_ref());

    let id_r = sim.declare_external(&resv);
    let id_wa = sim.declare_external(&waddr);
    let id_ps0 = sim.declare_external(&ps0);
    let id_rs = sim.declare_external(&rsearch);
    sim.elaborate().expect("elaborate PSQ32 detached cursor");

    let check_invariant = |p: &PhysicalStoreQueueCL<32, 16, 64, 1>| {
        assert_eq!(
            p.outstanding_credits[0] + p.detached_debt + p.free_credits,
            48,
            "credit conservation violated: out={} debt={} free={}",
            p.outstanding_credits[0], p.detached_debt, p.free_credits
        );
    };

    // Reserve W=pos 0 (16 credits), victim V=pos 1 (16 credits), younger Y=pos 2 (4 credits).
    let mut items = [PSQ_RESERVE_ITEM_EMPTY; STORE_INSERT_PORTS];
    items[0] = PsqReserveItem { vsq_id: 0, vsq_pos: 0, ns_ls_elem: 16, ..PSQ_RESERVE_ITEM_EMPTY };
    items[1] = PsqReserveItem { vsq_id: 1, vsq_pos: 1, ns_ls_elem: 16, ..PSQ_RESERVE_ITEM_EMPTY };
    items[2] = PsqReserveItem { vsq_id: 2, vsq_pos: 2, ns_ls_elem: 4, ..PSQ_RESERVE_ITEM_EMPTY };
    sim.tick_parts(&mut [(id_r, &mut || resv.call(PsqReserveCreditsReq { tid: 0, len: 3, items }))]);
    sim.tick();
    check_invariant(&psq.borrow());

    // Allocate 16 cflows for W (pos 0) and 16 cflows for V (pos 1) -> fills all 32 physical slots!
    let mut bm = [BANK_BYTE_EMPTY; VLENB];
    bm[0] = BankByteEntry { present: true, bankaddr: 0 };
    for owner in 0..2u64 {
        for c in 0..16u8 {
            sim.tick_parts(&mut [(id_wa, &mut || {
                let r = waddr.call(PsqWriteAddrReq {
                    tid: 0, vsq_id: owner as u32, vsq_pos: owner, ns_ls_elem: 16, ps_ls_elem: 16,
                    is_release_call: c == 0, vaddr: 0x8000_0000 + ((c as u64) << 6),
                    line_paddr: 0x8000_0000 + ((c as u64) << 6), bank_map: bm, bank_to_reg: [0; VLENB],
                    elem_set: [0; MAX_FLOW_NUM], bank_to_elem: 0, size: 1, memory_type: MEM_TYPE_CACHEABLE,
                    has_exception: false, nack: false, cbo_class: CBO_NONE, is_sc: false, is_atom_w: false,
                    force_virt: false, priv_mode: 3,
                    may_duplicate: false,
                });
                assert!(r.ok, "alloc owner={owner} c={c} failed");
            })]);
        }
    }
    sim.tick();
    assert_eq!(psq.borrow().free_slot_count(), 0);
    check_invariant(&psq.borrow());

    // Run s0 presearch + s1 replay_search for W=0 -> selects 16-node victim V=1!
    // Immediate free frees 4 nodes (PsqCleanNodesPerCycle=4), detaches 12 nodes onto detached_free_cursor,
    // and broadcasts pos 2 into state_window_cancel!
    sim.tick_parts(&mut [(id_ps0, &mut || ps0.call(PsqPresearchS0Req { tid: 0, waiting_vsq_pos: 0, remaining_cflows: 1 }))]);
    sim.tick();
    let mut rs_resp = PsqReplaySearchResp::default();
    sim.tick_parts(&mut [(id_rs, &mut || {
        rs_resp = rsearch.call(PsqReplaySearchReq { tid: 0, waiting_vsq_pos: 0, waiting_vsq_id: 0, from_park: false });
    })]);
    assert!(rs_resp.found && rs_resp.victim_vsq_pos == 1 && !rs_resp.interlocked);
    sim.tick();
    assert!(psq.borrow().detached_free_cursor.valid, "12-node tail must detach onto detached_free_cursor");
    assert_eq!(psq.borrow().detached_debt, 12);
    check_invariant(&psq.borrow());

    // Second search while detached_free_cursor is active MUST interlock!
    let mut il_resp = PsqReplaySearchResp::default();
    sim.tick_parts(&mut [(id_rs, &mut || {
        il_resp = rsearch.call(PsqReplaySearchReq { tid: 0, waiting_vsq_pos: 0, waiting_vsq_id: 0, from_park: false });
    })]);
    assert!(il_resp.interlocked, "second replay search must interlock while detached_free_cursor is valid");

    // Step 4 cycles -> detached_free_cursor drains 4 nodes/cycle (12 -> 8 -> 4 -> 0), then window_cancel drains pos 2!
    for _ in 0..5 {
        sim.tick();
        check_invariant(&psq.borrow());
    }
    assert!(!psq.borrow().detached_free_cursor.valid);
    assert_eq!(psq.borrow().detached_debt, 0);
    assert!(!psq.borrow().state_window_cancel[0].valid, "window_cancel must complete for pos 2");

    // Now run empty-search self-replay on 16-node W=0 -> frees 4 immediately, detaches 12 onto detached_free_cursor!
    sim.tick_parts(&mut [(id_rs, &mut || {
        rs_resp = rsearch.call(PsqReplaySearchReq { tid: 0, waiting_vsq_pos: 0, waiting_vsq_id: 0, from_park: false });
    })]);
    assert!(!rs_resp.found && !rs_resp.interlocked);
    sim.tick();
    assert!(psq.borrow().detached_free_cursor.valid && psq.borrow().detached_debt == 12);
    check_invariant(&psq.borrow());
    for _ in 0..4 {
        sim.tick();
        check_invariant(&psq.borrow());
    }
    assert!(!psq.borrow().detached_free_cursor.valid);
    assert_eq!(psq.borrow().free_credits, 48, "all 48 credits restored with zero leak");
    assert_eq!(psq.borrow().free_slot_count(), 32, "all 32 banked slots restored");
}


// ============================================================================
// DEV3-S6: PSQ Staged Forwarding (s1-s4), 2R3W Bank Schedule & -7.9 Kbit Area
// ============================================================================

#[test]
fn dev3_s6_area_compression_bankaddr_304_and_xor_fold_100k() {
    use nova::cl::lsq_v2::psq::pure as psq_pure;
    use nova::cl::lsq_v2::types::pure::expand_bank_map_to_line_mask;

    // 1. 304-case derived bankaddr equivalence (PSQ §2, LSQ-87, -2,048b):
    //    For every valid single-byte-per-bank pattern, expand(derive(bp)) == bp and every bankaddr matches!
    let mut cases = 0usize;
    // All 64 single-byte patterns + 16*15=240 two-bank patterns = 304 cases.
    for bit in 0..64usize {
        let bp = 1u64 << bit;
        let bm = psq_pure::derive_bank_map_from_byte_present(bp);
        assert_eq!(expand_bank_map_to_line_mask(&bm), bp);
        let bank = bit % VLENB;
        assert!(bm[bank].present && bm[bank].bankaddr == (bit / VLENB) as u8);
        cases += 1;
    }
    for b0 in 0..VLENB {
        for b1 in 0..VLENB {
            if b0 == b1 { continue; }
            let a0 = (b0 + b1) & 3;
            let a1 = (b0 * 3 + b1) & 3;
            let bp = (1u64 << (b0 + VLENB * a0)) | (1u64 << (b1 + VLENB * a1));
            let bm = psq_pure::derive_bank_map_from_byte_present(bp);
            assert_eq!(expand_bank_map_to_line_mask(&bm), bp);
            assert!(bm[b0].present && bm[b0].bankaddr == a0 as u8);
            assert!(bm[b1].present && bm[b1].bankaddr == a1 as u8);
            cases += 1;
        }
    }
    assert_eq!(cases, 304);

    // 2. 100,000-case XOR-folded PA reconstruction (PSQ §2/§3.5, LSQ-87/93, -640b):
    let pa_mask: u64 = (1u64 << 50) - 1;
    let mut rng: u64 = 0x1234_5678_9ABC_DEF1;
    for _ in 0..100_000usize {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        let pa = rng & pa_mask;
        let ppn = pa >> 12;
        let po = (pa & 0x0FFF) as u16;
        let h = psq_pure::compute_fwd_hash(ppn);
        let hi = psq_pure::split_ppn_hi(ppn);
        let rec = psq_pure::reconstruct_paddr(hi, po, h);
        assert_eq!(rec, pa, "XOR-fold reconstruction mismatch for pa={pa:#x}");
    }
}

#[test]
fn dev3_s6_staged_fwd_2r3w_bank_arb_coalesce_drain_deny_and_vstd_prefetch() {
    use nova::cl::lsq_v2::psq::{
        PhysicalStoreQueueCL, PsqForwardQueryReq, PsqForwardS4Resp, PsqFwdPrefilterItem,
        PsqFwdPrefilterReq, PsqFwdQueryItem, PsqReserveCreditsReq, PsqReserveItem, PsqSetCanWbReq,
        PsqVstdPrefetchReq, PsqWriteAddrReq, PsqWriteAddrResp, PsqWriteDataReq,
        FWD_OUT_HIT, FWD_OUT_INCOMPLETE, FWD_OUT_PSQ_BANK, PSQ_FWD_PREFILTER_ITEM_EMPTY,
        PSQ_FWD_QUERY_ITEM_EMPTY, PSQ_RESERVE_ITEM_EMPTY, WD_FORM_CFLOW, WD_FORM_PARK,
    };

    let mut sim = Sim::new();
    let psq = sim.add(PhysicalStoreQueueCL::<32, 16, 64, 1>::construct(8));
    let sink = sim.add(PsqSinkCL::construct());
    {
        let mut p = psq.borrow_mut();
        bind(&mut p.out_drain_pa, &sink, PsqSinkCL::recv_drain_ref());
        bind(&mut p.out_uop_drained, &sink, PsqSinkCL::recv_drained_ref());
        bind(&mut p.out_reissue_tlb, &sink, PsqSinkCL::recv_reissue_ref());
        bind(&mut p.out_deferred_raw, &sink, PsqSinkCL::recv_def_raw_ref());
        bind(&mut p.out_async_fault, &sink, PsqSinkCL::recv_afault_ref());
        bind(&mut p.out_nc_sc_verdict, &sink, PsqSinkCL::recv_ncsc_ref());
        bind(&mut p.out_resp_pending, &sink, PsqSinkCL::recv_resp_pending_ref());
        bind(&mut sink.borrow_mut().ack_c, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::drain_ack_ref());
    }

    let mut resv: Caller<PsqReserveCreditsReq, ()> = Caller::unbound();
    let mut waddr: Caller<PsqWriteAddrReq, PsqWriteAddrResp> = Caller::unbound();
    let mut wdata: Caller<PsqWriteDataReq, bool> = Caller::unbound();
    let mut pf_c: Caller<PsqFwdPrefilterReq, ()> = Caller::unbound();
    let mut fqs_c: Caller<PsqForwardQueryReq, [bool; LOAD_PORTS]> = Caller::unbound();
    let mut s4_c: Caller<usize, PsqForwardS4Resp> = Caller::unbound();
    let mut cw_c: Caller<PsqSetCanWbReq, ()> = Caller::unbound();
    let mut vp_c: Caller<PsqVstdPrefetchReq, ()> = Caller::unbound();

    bind(&mut resv, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::reserve_credits_ref());
    bind(&mut waddr, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::write_addr_ref());
    bind(&mut wdata, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::write_data_ref());
    bind(&mut pf_c, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::forward_prefilter_ref());
    bind(&mut fqs_c, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::forward_query_staged_ref());
    bind(&mut s4_c, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::read_forward_s4_ref());
    bind(&mut cw_c, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::set_can_wb_ref());
    bind(&mut vp_c, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::request_vstd_prefetch_ref());

    let id_r = sim.declare_external(&resv);
    let id_wa = sim.declare_external(&waddr);
    let id_wd = sim.declare_external(&wdata);
    let id_pf = sim.declare_external(&pf_c);
    let id_fq = sim.declare_external(&fqs_c);
    let id_s4 = sim.declare_external(&s4_c);
    let id_cw = sim.declare_external(&cw_c);
    let id_vp = sim.declare_external(&vp_c);
    sim.elaborate().expect("elaborate PSQ32 DEV3-S6");

    // Reserve 8 stores (pos 0..7) so bank 0 gets slots 0, 2, 4 (all even slots -> same bank 0!).
    let mut items = [PSQ_RESERVE_ITEM_EMPTY; STORE_INSERT_PORTS];
    for pos in 0..8u64 {
        items[0] = PsqReserveItem { vsq_id: pos as u32, vsq_pos: pos, ns_ls_elem: 2, ..PSQ_RESERVE_ITEM_EMPTY };
        sim.tick_parts(&mut [(id_r, &mut || resv.call(PsqReserveCreditsReq { tid: 0, len: 1, items }))]);
    }
    let mut bm = [BANK_BYTE_EMPTY; VLENB];
    bm[0] = BankByteEntry { present: true, bankaddr: 0 };
    let mut slots = [0usize; 6];
    let mut gens = [0u8; 6];
    for pos in 0..6u64 {
        let addr = 0x8000_0000 + (pos << 6);
        let mut r = PsqWriteAddrResp::default();
        sim.tick_parts(&mut [(id_wa, &mut || {
            r = waddr.call(PsqWriteAddrReq {
                tid: 0, vsq_id: pos as u32, vsq_pos: pos, ns_ls_elem: 2, ps_ls_elem: 1,
                is_release_call: true, vaddr: addr, line_paddr: addr, bank_map: bm,
                bank_to_reg: [0; VLENB], elem_set: [pos as u8 + 1; MAX_FLOW_NUM], bank_to_elem: 0, size: 1,
                memory_type: MEM_TYPE_CACHEABLE, has_exception: false, nack: false,
                cbo_class: CBO_NONE, is_sc: false, is_atom_w: false, force_virt: false,
                priv_mode: 3, may_duplicate: false,
            });
        })]);
        assert!(r.ok);
        slots[pos as usize] = r.ps_idx as usize;
        gens[pos as usize] = r.alloc_gen;
        let mut d = [0u8; VLENB];
        d[0] = 0xA0 + pos as u8;
        sim.tick_parts(&mut [(id_wd, &mut || {
            assert!(!wdata.call(PsqWriteDataReq {
                tid: 0, form: WD_FORM_CFLOW, entry_or_vsq: slots[pos as usize],
                vsq_id: pos as u32, vsq_pos: pos, alloc_gen: gens[pos as usize],
                byte_lanes: 1, data: d, sc_outcome: 0, amo_is_capture: false,
                cbo_zero: false, is_vec_park: false,
            }));
        })]);
    }
    sim.tick();
    // Verify bank rotation put pos 0, 2, 4 in bank 0!
    assert_eq!(slots[0] & 1, 0);
    assert_eq!(slots[2] & 1, 0);
    assert_eq!(slots[4] & 1, 0);

    // 1. 3 distinct same-bank s3 winners (slots[0], slots[2], slots[4]) with 2R/bank ->
    //    oldest two (lq_idx 1, 2) HIT at s4, youngest (lq_idx 3) gets FWD_OUT_PSQ_BANK (C_PSQ_BANK)!
    let mut pfs = [PSQ_FWD_PREFILTER_ITEM_EMPTY; LOAD_PORTS];
    pfs[0] = PsqFwdPrefilterItem { valid: true, tid: 0, slot: 0, line_offset: 0, chunk_mask: 1 };
    pfs[1] = PsqFwdPrefilterItem { valid: true, tid: 0, slot: 1, line_offset: 2, chunk_mask: 1 };
    pfs[2] = PsqFwdPrefilterItem { valid: true, tid: 0, slot: 2, line_offset: 4, chunk_mask: 1 };
    sim.tick_parts(&mut [(id_pf, &mut || pf_c.call(PsqFwdPrefilterReq { len: 3, reqs: pfs }))]);

    let mut fqs = [PSQ_FWD_QUERY_ITEM_EMPTY; LOAD_PORTS];
    fqs[0] = PsqFwdQueryItem { valid: true, tid: 0, slot: 0, line_paddr: 0x8000_0000, byte_set: 1, sq_snap: 6, visibility: 0, memory_type: MEM_TYPE_CACHEABLE, pair_vsq_ref_valid: false, pair_vsq_ref: 0, lq_idx: 1 };
    fqs[1] = PsqFwdQueryItem { valid: true, tid: 0, slot: 1, line_paddr: 0x8000_0080, byte_set: 1, sq_snap: 6, visibility: 0, memory_type: MEM_TYPE_CACHEABLE, pair_vsq_ref_valid: false, pair_vsq_ref: 0, lq_idx: 2 };
    fqs[2] = PsqFwdQueryItem { valid: true, tid: 0, slot: 2, line_paddr: 0x8000_0100, byte_set: 1, sq_snap: 6, visibility: 0, memory_type: MEM_TYPE_CACHEABLE, pair_vsq_ref_valid: false, pair_vsq_ref: 0, lq_idx: 3 };
    let mut ovf = [false; LOAD_PORTS];
    sim.tick_parts(&mut [(id_fq, &mut || ovf = fqs_c.call(PsqForwardQueryReq { len: 3, reqs: fqs }))]);
    assert!(!ovf[0] && !ovf[1] && !ovf[2]);
    sim.tick(); // s3 verify + pre-pin 2R3W bank arbiter
    sim.tick(); // s4 direct-indexed winner readout + winner_pin release
    let mut r0 = PsqForwardS4Resp::default();
    let mut r1 = PsqForwardS4Resp::default();
    let mut r2 = PsqForwardS4Resp::default();
    sim.tick_parts(&mut [(id_s4, &mut || { r0 = s4_c.call(0); r1 = s4_c.call(1); r2 = s4_c.call(2); })]);
    assert_eq!(r0.outcome, FWD_OUT_HIT);
    assert_eq!(r0.data[0], 0xA0);
    assert_eq!(r1.outcome, FWD_OUT_HIT);
    assert_eq!(r1.data[0], 0xA2);
    assert_eq!(r2.outcome, FWD_OUT_PSQ_BANK);
    assert!(r2.is_psq_bank);

    // 2. Identical-winner coalescing: all 3 lanes hit slots[0] (bank 0) -> ALL 3 HIT (1 bank port)!
    for l in 0..3 {
        pfs[l] = PsqFwdPrefilterItem { valid: true, tid: 0, slot: l, line_offset: 0, chunk_mask: 1 };
        fqs[l] = PsqFwdQueryItem { valid: true, tid: 0, slot: l, line_paddr: 0x8000_0000, byte_set: 1, sq_snap: 6, visibility: 0, memory_type: MEM_TYPE_CACHEABLE, pair_vsq_ref_valid: false, pair_vsq_ref: 0, lq_idx: l as u32 + 1 };
    }
    sim.tick_parts(&mut [(id_pf, &mut || pf_c.call(PsqFwdPrefilterReq { len: 3, reqs: pfs }))]);
    sim.tick_parts(&mut [(id_fq, &mut || { let _ = fqs_c.call(PsqForwardQueryReq { len: 3, reqs: fqs }); })]);
    sim.tick();
    sim.tick();
    sim.tick_parts(&mut [(id_s4, &mut || { r0 = s4_c.call(0); r1 = s4_c.call(1); r2 = s4_c.call(2); })]);
    assert!(r0.outcome == FWD_OUT_HIT && r1.outcome == FWD_OUT_HIT && r2.outcome == FWD_OUT_HIT, "identical winners must coalesce onto 1 bank port");

    // 3. 1-cycle-ahead VStd elem_set prefetch on idle bank 0 port -> captures elem_set!
    sim.tick_parts(&mut [(id_vp, &mut || vp_c.call(PsqVstdPrefetchReq {
        valid: true, tid: 0, vsq_pos: 2, ps_idx: slots[2], alloc_gen: gens[2],
    }))]);
    sim.tick();
    let vl = psq.borrow().read_vstd_latch();
    assert!(vl.valid && vl.ps_idx == slots[2] && vl.elem_set[0] == 3);

    // 4. Gated raw vector park write (is_vec_park = true, LSQ-99): raw bytes NOT written to PSQ.data!
    sim.tick_parts(&mut [(id_wd, &mut || {
        assert!(!wdata.call(PsqWriteDataReq {
            tid: 0, form: WD_FORM_PARK, entry_or_vsq: 7, vsq_id: 7, vsq_pos: 7, alloc_gen: 0,
            byte_lanes: 0xFFFF, data: [0xEE; VLENB], sc_outcome: 0, amo_is_capture: false,
            cbo_zero: false, is_vec_park: true,
        }));
    })]);
    sim.tick();
    let park_slot = psq.borrow().entries.iter().position(|e| e.allocated && e.data_only && e.vsq_pos == 7).expect("vec park");
    assert_eq!(psq.borrow().entries[park_slot].data[0], 0, "raw vector park write must be gated off (LSQ-99)");

    // 5. may_duplicate incomplete arm (LSQ-55): pos 6 has ps_ls_elem=2, 1 cflow arrived -> returns FWD_OUT_INCOMPLETE!
    let mut r6 = PsqWriteAddrResp::default();
    sim.tick_parts(&mut [(id_wa, &mut || {
        r6 = waddr.call(PsqWriteAddrReq {
            tid: 0, vsq_id: 6, vsq_pos: 6, ns_ls_elem: 2, ps_ls_elem: 2, is_release_call: true,
            vaddr: 0x8000_0300, line_paddr: 0x8000_0300, bank_map: bm, bank_to_reg: [0; VLENB],
            elem_set: [0; MAX_FLOW_NUM], bank_to_elem: 0, size: 1, memory_type: MEM_TYPE_CACHEABLE,
            has_exception: false, nack: false, cbo_class: CBO_NONE, is_sc: false, is_atom_w: false,
            force_virt: false, priv_mode: 3, may_duplicate: true,
        });
        assert!(r6.ok);
    })]);
    let s6 = r6.ps_idx as usize;
    let g6 = r6.alloc_gen;
    sim.tick_parts(&mut [(id_wd, &mut || {
        assert!(!wdata.call(PsqWriteDataReq {
            tid: 0, form: WD_FORM_CFLOW, entry_or_vsq: s6, vsq_id: 6, vsq_pos: 6, alloc_gen: g6,
            byte_lanes: 1, data: [0x77; VLENB], sc_outcome: 0, amo_is_capture: false,
            cbo_zero: false, is_vec_park: false,
        }));
    })]);
    sim.tick();
    fqs[0] = PsqFwdQueryItem { valid: true, tid: 0, slot: 0, line_paddr: 0x8000_0300, byte_set: 1, sq_snap: 7, visibility: 0, memory_type: MEM_TYPE_CACHEABLE, pair_vsq_ref_valid: false, pair_vsq_ref: 0, lq_idx: 10 };
    sim.tick_parts(&mut [(id_fq, &mut || { let _ = fqs_c.call(PsqForwardQueryReq { len: 1, reqs: fqs }); })]);
    sim.tick();
    sim.tick();
    sim.tick_parts(&mut [(id_s4, &mut || r0 = s4_c.call(0))]);
    assert_eq!(r0.outcome, FWD_OUT_INCOMPLETE, "may_duplicate with unarrived sibling must return incomplete");
    let _ = id_cw;
}


// ============================================================================
// DEV3-S8: MergeBuffer Normalized Geometry, On-Demand Fill, Same-Cycle Beat
//          Merge, Owner Squash-Clear, FOF Durability & Post-Free Retry Fault
// ============================================================================

#[test]
fn dev3_s8_mb_ondemand_fill_beat_merge_squash_clear_and_post_free_retry_fault() {
    use nova::cl::lsq_v2::load_unit::LoadMbSchedHints;
    use nova::cl::lsq_v2::merge_buffer::{
        MbAllocSlotReq, MbAllocSlotResp, MbCflowBeatItem, MbExecContextReq, MbRetryFaultReq,
        MbSquashReq, MbVrfFillReadOut, MbVrfFillResp, MergeBufferCL, MB_FS_IDX_NONE,
    };

    let mut sim = Sim::new();
    let mb = sim.add_named("mb_s8", MergeBufferCL::<8, 24, 1>::construct(7, 7));
    let sink = sim.add_named("mb_s8_sink", MbSinkCL::construct());
    {
        let mut m = mb.borrow_mut();
        bind(&mut m.out_vrf_write, &sink, MbSinkCL::recv_vrf_ref());
        bind(&mut m.out_create_vec_load, &sink, MbSinkCL::recv_create_ref());
        bind(&mut m.out_dst_init, &sink, MbSinkCL::recv_dst_ref());
        bind(&mut m.out_drop_name, &sink, MbSinkCL::recv_drop_ref());
    }

    let mut alloc: Caller<MbAllocSlotReq, MbAllocSlotResp> = Caller::unbound();
    let mut ctx: Caller<MbExecContextReq, ()> = Caller::unbound();
    let mut beat: Caller<MbCflowBeatItem, ()> = Caller::unbound();
    let mut retry_f: Caller<MbRetryFaultReq, ()> = Caller::unbound();
    let mut fill_r: Caller<(), MbVrfFillReadOut> = Caller::unbound();
    let mut fill_resp: Caller<MbVrfFillResp, ()> = Caller::unbound();
    let mut hints: Caller<LoadMbSchedHints, ()> = Caller::unbound();
    let mut th_r: Caller<(), bool> = Caller::unbound();
    let mut sq: Caller<MbSquashReq, ()> = Caller::unbound();

    bind(&mut alloc, &mb, MergeBufferCL::<8, 24, 1>::alloc_slot_ref());
    bind(&mut ctx, &mb, MergeBufferCL::<8, 24, 1>::vec_exec_context_ref());
    bind(&mut beat, &mb, MergeBufferCL::<8, 24, 1>::cflow_return_beat_ref());
    bind(&mut retry_f, &mb, MergeBufferCL::<8, 24, 1>::set_retry_fault_ref());
    bind(&mut fill_r, &mb, MergeBufferCL::<8, 24, 1>::read_vrf_fill_read_ref());
    bind(&mut fill_resp, &mb, MergeBufferCL::<8, 24, 1>::deliver_vrf_fill_resp_ref());
    bind(&mut hints, &mb, MergeBufferCL::<8, 24, 1>::deliver_lu_sched_hints_ref());
    bind(&mut th_r, &mb, MergeBufferCL::<8, 24, 1>::read_s4_write_throttle_c1_ref());
    bind(&mut sq, &mb, MergeBufferCL::<8, 24, 1>::squash_ref());

    let id_al = sim.declare_external(&alloc);
    let id_ct = sim.declare_external(&ctx);
    let id_bt = sim.declare_external(&beat);
    let id_rf = sim.declare_external(&retry_f);
    let id_fr = sim.declare_external(&fill_r);
    let id_fp = sim.declare_external(&fill_resp);
    let id_hn = sim.declare_external(&hints);
    let id_th = sim.declare_external(&th_r);
    let id_sq = sim.declare_external(&sq);
    sim.elaborate().expect("elaborate MergeBuffer DEV3-S8");

    // 1. Allocate slot with prev_vec_reg (3) != dest_vec_reg (9) -> triggers on-demand vrf_fill_read!
    let mut r = MbAllocSlotResp::default();
    sim.tick_parts(&mut [(id_al, &mut || {
        r = alloc.call(MbAllocSlotReq {
            tid: 0, rob_idx: 10, uop_idx: 0, field_idx: 0, chunk_idx: 0,
            seqnum: ProbeVal::new(100), dest_vec_reg: 9, prev_vec_reg: 3,
            sew: 32, eew: 32, idx_eew: 0, vta: false, vl: 2, vstart: 0,
            fof: false, entry_id: 7, lq_pos: 7, fs_idx: MB_FS_IDX_NONE, sib_total: 1,
        });
        assert!(r.ok);
    })]);
    // Provide vec_exec_context + saturated s3_vec_hit_count=3 + pl2_vec_resp_pending=true -> asserts s4_write_throttle_c1!
    sim.tick_parts(&mut [
        (id_ct, &mut || ctx.call(MbExecContextReq {
            tid: 0, mb_index: r.mb_index, vma_mask: 0x0003, vl: 2, vstart: 0, override_vl_vstart: true,
        })),
        (id_hn, &mut || hints.call(LoadMbSchedHints {
            s3_vec_hit_count: 3, pl2_vec_resp_pending: true, s4_write_throttle_c1: false,
        })),
    ]);
    let mut th = false;
    let mut fr_out = MbVrfFillReadOut::default();
    sim.tick_parts(&mut [
        (id_th, &mut || th = th_r.call(())),
        (id_fr, &mut || fr_out = fill_r.call(())),
        (id_hn, &mut || hints.call(LoadMbSchedHints {
            s3_vec_hit_count: 1, pl2_vec_resp_pending: false, s4_write_throttle_c1: false,
        })),
    ]);
    assert!(th, "s4_write_throttle_c1 must assert when fill is owed under 3 fast hits + PL2");
    assert!(!fr_out.valid, "fill read must defer while 3 fast hits saturate VRF write budget");

    // Next cycle with s3_vec_hit_count=1 -> vrf_fill_read issues for prev_vec_reg=3!
    sim.tick_parts(&mut [(id_fr, &mut || fr_out = fill_r.call(()))]);
    assert!(fr_out.valid && fr_out.prev_vec_reg == 3 && fr_out.dest_vec_reg == 9);

    // 2. Deliver fill response + TWO same-cycle beats for the SAME slot -> DEV2-S9 same-cycle beat merge into 1 VRF write!
    let mut b0 = [0u8; VLENB];
    b0[0..4].copy_from_slice(&[0x11, 0x22, 0x33, 0x44]);
    let mut b1 = [0u8; VLENB];
    b1[4..8].copy_from_slice(&[0x55, 0x66, 0x77, 0x88]);
    sim.tick_parts(&mut [
        (id_fp, &mut || fill_resp.call(MbVrfFillResp {
            valid: true, tid: 0, mb_index: r.mb_index, entry_id: 7, old_vd: [0xEE; VLENB],
        })),
        (id_bt, &mut || {
            beat.call(MbCflowBeatItem {
                valid: true, tid: 0, mb_index: r.mb_index, rob_idx: 10, uop_idx: 0,
                entry_id: 7, dst_byte_mask: 0x000F, data: b0,
            });
            beat.call(MbCflowBeatItem {
                valid: true, tid: 0, mb_index: r.mb_index, rob_idx: 10, uop_idx: 0,
                entry_id: 7, dst_byte_mask: 0x00F0, data: b1,
            });
        }),
    ]);
    sim.tick();
    sim.tick();
    assert_eq!(mb.borrow().mb_free_count(), 8, "slot must complete & free once fill + merged beats arrive");
    // Verify both beats merged into a single VRF write (only 2 writes total: fill + 1 merged beat write, or 1 merged)!
    let sb = sink.borrow();
    assert!(sb.vrf_cnt >= 1 && sb.vrf_log[0].len <= 2, "same-cycle beats must merge into one VRF partial write");
    drop(sb);

    // 3. Direct-indexed set_retry_fault works POST-SLOT-FREE on live instr_fault_state[fs_idx]!
    sim.tick_parts(&mut [(id_rf, &mut || retry_f.call(MbRetryFaultReq {
        tid: 0, fs_idx: r.fs_idx, rob_idx: 10, uop_idx: 0, fault_elem: 1,
        fault_info: FaultInfo { fault_valid: true, fault_code: 5, fault_addr: 0x4000, fault_addr2: 0, fault_inst: 0 },
    }))]);
    sim.tick();
    assert!(mb.borrow().instr_fault_state[r.fs_idx as usize].has_retry_fault);
    assert_eq!(mb.borrow().instr_fault_state[r.fs_idx as usize].vl_new, 1);
    assert!(mb.borrow().state_fault_detail[0].valid && mb.borrow().state_fault_detail[0].fault_info.fault_code == 5);

    // 4. DEV2-S9 owner squash-clear of staged_vrf_writes:
    sim.tick_parts(&mut [(id_al, &mut || {
        r = alloc.call(MbAllocSlotReq {
            tid: 0, rob_idx: 20, uop_idx: 0, field_idx: 0, chunk_idx: 0,
            seqnum: ProbeVal::new(200), dest_vec_reg: 12, prev_vec_reg: 12,
            sew: 32, eew: 32, idx_eew: 0, vta: true, vl: 4, vstart: 0,
            fof: false, entry_id: 9, lq_pos: 9, fs_idx: MB_FS_IDX_NONE, sib_total: 1,
        });
    })]);
    sim.tick_parts(&mut [(id_ct, &mut || ctx.call(MbExecContextReq {
        tid: 0, mb_index: r.mb_index, vma_mask: 0x000F, vl: 4, vstart: 0, override_vl_vstart: true,
    }))]);
    sim.tick_parts(&mut [(id_bt, &mut || beat.call(MbCflowBeatItem {
        valid: true, tid: 0, mb_index: r.mb_index, rob_idx: 20, uop_idx: 0,
        entry_id: 9, dst_byte_mask: 0x000F, data: b0,
    }))]);
    // Immediately squash rob_idx >= 20 -> staged_vrf_writes for rob_idx 20 is cleared!
    sim.tick_parts(&mut [(id_sq, &mut || sq.call(MbSquashReq {
        tid: 0, boundary_rob_idx: 20, include_inst: true,
    }))]);
    sim.tick();
    assert_eq!(mb.borrow().staged_vrf_writes.len, 0, "owner squash must clear staged_vrf_writes");
}


// ============================================================================
// DEV3-S9: Ordered Indexed Segments (Load & Store), Chunk-Boundary vstart
//          Restart, Store Fence, vstd_credits, PSQ ord_bypass & reuse_elem_mask
// ============================================================================

#[test]
fn dev3_s9_ordered_load_preval_device_fof_suffix_and_store_fence_ord_bypass() {
    use nova::cl::lsq_v2::load_unit::{
        LoadOrdSeqState, LoadUnitCL, OrdLoadClaimReq, OrdLoadRetireTrapReq, OrdLoadStepReq,
        OrdPaPair, DEV_PHASE_ELEM_COMMITTED, DEV_PHASE_IDLE,
    };
    use nova::cl::lsq_v2::psq::{PhysicalStoreQueueCL, PsqFrontiers, PsqOrdBypassReq};
    use nova::cl::lsq_v2::store_unit::{
        OrdStoreClaimReq, OrdStoreFenceReq, OrdStoreSeqState, StoreOrdFenceState, StoreUnitCL,
    };
    use nova::cl::lsq_v2::types::MEM_TYPE_DEVICE_IO;
    use nova::cl::types::{FaultInfo, FAULT_NONE};

    let mut sim = Sim::new();
    let lu = sim.add_named("lu_s9", LoadUnitCL::<2>::construct(7));
    let su = sim.add_named("su_s9", StoreUnitCL::<2>::construct_default(7));
    let psq = sim.add_named("psq_s9", PhysicalStoreQueueCL::<16, 24, 2>::construct(7));
    let psq_sink = sim.add_named("psq_sink_s9", PsqSinkCL::construct());
    {
        let mut p = psq.borrow_mut();
        bind(&mut p.out_drain_pa, &psq_sink, PsqSinkCL::recv_drain_ref());
        bind(&mut p.out_uop_drained, &psq_sink, PsqSinkCL::recv_drained_ref());
        bind(&mut p.out_reissue_tlb, &psq_sink, PsqSinkCL::recv_reissue_ref());
        bind(&mut p.out_deferred_raw, &psq_sink, PsqSinkCL::recv_def_raw_ref());
        bind(&mut p.out_async_fault, &psq_sink, PsqSinkCL::recv_afault_ref());
        bind(&mut p.out_nc_sc_verdict, &psq_sink, PsqSinkCL::recv_ncsc_ref());
        bind(&mut p.out_resp_pending, &psq_sink, PsqSinkCL::recv_resp_pending_ref());
        bind(&mut psq_sink.borrow_mut().ack_c, &psq, PhysicalStoreQueueCL::<16, 24, 2>::drain_ack_ref());
    }

    let mut lu_claim: Caller<OrdLoadClaimReq, ()> = Caller::unbound();
    let mut lu_step: Caller<OrdLoadStepReq, ()> = Caller::unbound();
    let mut lu_rt: Caller<OrdLoadRetireTrapReq, ()> = Caller::unbound();
    let mut lu_rd: Caller<usize, LoadOrdSeqState> = Caller::unbound();

    let mut su_fence: Caller<OrdStoreFenceReq, bool> = Caller::unbound();
    let mut su_claim: Caller<OrdStoreClaimReq, ()> = Caller::unbound();
    let mut su_done: Caller<usize, ()> = Caller::unbound();
    let mut su_frd: Caller<usize, StoreOrdFenceState> = Caller::unbound();
    let mut su_srd: Caller<(), OrdStoreSeqState> = Caller::unbound();
    let mut su_crd: Caller<(), usize> = Caller::unbound();

    let mut psq_ob: Caller<PsqOrdBypassReq, bool> = Caller::unbound();
    let mut psq_ack: Caller<usize, ()> = Caller::unbound();
    let mut psq_fr: Caller<(usize, u64), PsqFrontiers> = Caller::unbound();

    bind(&mut lu_claim, &lu, LoadUnitCL::<2>::claim_ord_load_ref());
    bind(&mut lu_step, &lu, LoadUnitCL::<2>::ord_load_step_ref());
    bind(&mut lu_rt, &lu, LoadUnitCL::<2>::ord_load_retire_or_trap_ref());
    bind(&mut lu_rd, &lu, LoadUnitCL::<2>::read_ord_seq_ref());

    bind(&mut su_fence, &su, StoreUnitCL::<2>::set_ord_store_fence_ref());
    bind(&mut su_claim, &su, StoreUnitCL::<2>::claim_ord_store_seq_ref());
    bind(&mut su_done, &su, StoreUnitCL::<2>::complete_ord_store_drain_ref());
    bind(&mut su_frd, &su, StoreUnitCL::<2>::read_ord_store_fence_ref());
    bind(&mut su_srd, &su, StoreUnitCL::<2>::read_ord_store_seq_ref());
    bind(&mut su_crd, &su, StoreUnitCL::<2>::read_vstd_credits_ref());

    bind(&mut psq_ob, &psq, PhysicalStoreQueueCL::<16, 24, 2>::submit_ord_bypass_ref());
    bind(&mut psq_ack, &psq, PhysicalStoreQueueCL::<16, 24, 2>::ack_ord_bypass_ref());
    bind(&mut psq_fr, &psq, PhysicalStoreQueueCL::<16, 24, 2>::frontiers_read_ref());

    let id_lc = sim.declare_external(&lu_claim);
    let id_ls = sim.declare_external(&lu_step);
    let id_lr = sim.declare_external(&lu_rt);
    let id_ld = sim.declare_external(&lu_rd);
    let id_sf = sim.declare_external(&su_fence);
    let id_sc = sim.declare_external(&su_claim);
    let id_sd = sim.declare_external(&su_done);
    let id_sfr = sim.declare_external(&su_frd);
    let id_ssr = sim.declare_external(&su_srd);
    let id_scr = sim.declare_external(&su_crd);
    let id_po = sim.declare_external(&psq_ob);
    let id_pa = sim.declare_external(&psq_ack);
    let id_pf = sim.declare_external(&psq_fr);
    sim.elaborate().expect("elaborate DEV3-S9");

    // 1. vloxseg device pre-validation fault on field 1 -> 0 device reads issued!
    let dev_pa = OrdPaPair {
        valid: true, cross_page: false, offset: 0x100, ppn0: 0x1000, mt0: MEM_TYPE_DEVICE_IO, ppn1: 0, mt1: 0,
    };
    sim.tick_parts(&mut [(id_lc, &mut || lu_claim.call(OrdLoadClaimReq {
        tid: 0, rob_idx: 10, fs_idx: 1, chunk_idx: 0, nf: 1, vl_eff: 4, vstart: 0,
        fof: false, retry_mode: false, fof_trunc_vl_new: u16::MAX,
    }))]);
    sim.tick_parts(&mut [(id_ls, &mut || lu_step.call(OrdLoadStepReq {
        tid: 0, elem: 0, field: 1, pa_pair: dev_pa, is_device: true, preval_fault: true,
        fault_info: FaultInfo { fault_valid: true, fault_code: 5, fault_addr: 0x1000_0104, fault_addr2: 0, fault_inst: 0 },
        all_fields_preval_ok: false,
    }))]);
    let mut seq0 = LoadOrdSeqState::default();
    sim.tick_parts(&mut [(id_ld, &mut || seq0 = lu_rd.call(0))]);
    assert!(seq0.preval_faulted && seq0.fault_field == 1 && seq0.issued_dev_reads == 0 && !seq0.chunk_dev_committed,
        "preval fault on field 1 must abort with 0 device reads");

    // 2. Device element commits -> ELEM_COMMITTED & sticky chunk_dev_committed = 1;
    //    interrupt/TLBI preserves chunk_dev_committed = 1; final-field retire clears it!
    sim.tick_parts(&mut [(id_lc, &mut || lu_claim.call(OrdLoadClaimReq {
        tid: 0, rob_idx: 11, fs_idx: 2, chunk_idx: 0, nf: 1, vl_eff: 4, vstart: 0,
        fof: false, retry_mode: true, fof_trunc_vl_new: u16::MAX,
    }))]);
    sim.tick_parts(&mut [(id_ls, &mut || lu_step.call(OrdLoadStepReq {
        tid: 0, elem: 0, field: 1, pa_pair: dev_pa, is_device: true, preval_fault: false,
        fault_info: FAULT_NONE, all_fields_preval_ok: true,
    }))]);
    sim.tick_parts(&mut [(id_lr, &mut || lu_rt.call(OrdLoadRetireTrapReq {
        tid: 0, is_final_field_retire: false, is_repaired_sync_trap: false,
        is_interrupt_or_tlbi: true, fof_trunc_vl_new: u16::MAX,
    }))]);
    sim.tick_parts(&mut [(id_ld, &mut || seq0 = lu_rd.call(0))]);
    assert!(seq0.dev_phase == DEV_PHASE_ELEM_COMMITTED && seq0.chunk_dev_committed && seq0.issued_dev_reads == 2,
        "interrupt/TLBI must preserve sticky chunk_dev_committed=1");
    sim.tick_parts(&mut [(id_lr, &mut || lu_rt.call(OrdLoadRetireTrapReq {
        tid: 0, is_final_field_retire: true, is_repaired_sync_trap: false,
        is_interrupt_or_tlbi: false, fof_trunc_vl_new: u16::MAX,
    }))]);
    sim.tick_parts(&mut [(id_ld, &mut || seq0 = lu_rd.call(0))]);
    assert!(!seq0.chunk_dev_committed && seq0.dev_phase == DEV_PHASE_IDLE && !seq0.valid);

    // 3. 2-chunk restarted FOF load truncating in chunk 0 (vl_new=2) -> chunk 1 (vstart=4) settles vacuously with 0 accesses!
    sim.tick_parts(&mut [(id_lc, &mut || lu_claim.call(OrdLoadClaimReq {
        tid: 1, rob_idx: 20, fs_idx: 3, chunk_idx: 1, nf: 0, vl_eff: 8, vstart: 4,
        fof: true, retry_mode: true, fof_trunc_vl_new: 2,
    }))]);
    let mut seq1 = LoadOrdSeqState::default();
    sim.tick_parts(&mut [(id_ld, &mut || seq1 = lu_rd.call(1))]);
    assert!(seq1.vacuous_suffix_settled && !seq1.valid && seq1.issued_dev_reads == 0);

    // 4. Empty vsoxseg (vl=0 or all masked) clears dispatch-latched state_ord_store_fence & returns vstd_credits!
    let mut f_ok = false;
    sim.tick_parts(&mut [(id_sf, &mut || f_ok = su_fence.call(OrdStoreFenceReq {
        tid: 0, base_vsq_id: 4, last_vsq_id: 7, rob_idx: 30, vstd_credit_need: 4,
    }))]);
    assert!(f_ok);
    let mut f0 = StoreOrdFenceState::default();
    let mut cred = 0usize;
    sim.tick_parts(&mut [
        (id_sfr, &mut || f0 = su_frd.call(0)),
        (id_scr, &mut || cred = su_crd.call(())),
    ]);
    assert!(f0.valid && f0.base_vsq_id == 4 && f0.last_vsq_id == 7 && cred == 4);

    // Claim with active_mask == 0 (all-masked empty vsoxseg) -> clears fence & restores vstd_credits == 8!
    sim.tick_parts(&mut [(id_sc, &mut || su_claim.call(OrdStoreClaimReq {
        tid: 0, rob_idx: 30, base_vsq_id: 4, last_vsq_id: 7, nf: 3, vl: 4, vstart: 0,
        active_mask: 0, pa_pairs: [nova::cl::lsq_v2::load_unit::ORD_PA_PAIR_EMPTY; 16],
    }))]);
    sim.tick_parts(&mut [
        (id_sfr, &mut || f0 = su_frd.call(0)),
        (id_scr, &mut || cred = su_crd.call(())),
    ]);
    assert!(!f0.valid && cred == 8, "empty vsoxseg must clear fence and return vstd_credits");

    // 5. PSQ §3.5a ord_bypass: draining sets frontiers.ord_bypass_draining=true without changing stores_to_wb!
    let mut ob_ok = false;
    sim.tick_parts(&mut [(id_po, &mut || ob_ok = psq_ob.call(PsqOrdBypassReq {
        valid: true, tid: 0, vsq_id: 5, line_paddr: 0x8000_1000, byte_mask: 0x000F,
        data: [0x5A; 16], memory_type: 0, is_last_beat: true,
    }))]);
    assert!(ob_ok);
    let mut fr = PsqFrontiers::default();
    sim.tick_parts(&mut [(id_pf, &mut || fr = psq_fr.call((0, 0)))]);
    assert!(fr.ord_bypass_draining && fr.stores_to_wb == 0, "ord_bypass DRAINING must be visible in frontiers");
    sim.tick_parts(&mut [(id_pa, &mut || psq_ack.call(0))]);
    sim.tick_parts(&mut [(id_pf, &mut || fr = psq_fr.call((0, 0)))]);
    assert!(!fr.ord_bypass_draining && fr.stores_to_wb == 0);
    let _ = (id_sd, id_ssr, OrdStoreSeqState::default());
}

#[test]
fn dev3_s9b_bank_to_elem_nbank_steering_5tier_arb_and_vstd_credit_ledger() {
    use nova::cl::lsq_v2::config::{MAX_DATA_UOPS, MAX_INDEX_BEATS};
    use nova::cl::lsq_v2::load_unit::pure::{coalesce_vec_flows, route_bank_from_bank_to_elem};
    use nova::cl::lsq_v2::psq::pure::{psq_arb_5tier_bank, psq_steered_grant_capacity};
    use nova::cl::lsq_v2::types::{VEC_MODE_INDEXED};
    use nova::cl::lsq_v2::vector_lsq::{
        VectorLsqCL, VstdCreditEvent, VstdCreditLedgerState, VSTD_EV_CLAIM_NORM, VSTD_EV_CLAIM_ORD,
        VSTD_EV_FREE_PROMISED, VSTD_EV_REACQ_ORD, VSTD_EV_REVOKE_NORM_SWEEP, VSTD_EV_REVOKE_ORD,
        VSTD_EV_SQUASH_SWEEP_CLIP,
    };

    assert_eq!(MAX_DATA_UOPS, 8);
    assert_eq!(MAX_INDEX_BEATS, 64);

    // 1. LSQ-100/106/115/140: unordered indexed byte permutation [0, 2, 1] preserved in 64b bank_to_elem!
    //    Offsets: elem0->0, elem1->2, elem2->1 (idx_eew=8, sew=8, vl=3).
    let idx_op: u128 = 0u128 | (2u128 << 8) | (1u128 << 16);
    let plan = coalesce_vec_flows(
        VEC_MODE_INDEXED, 0x1000, 0, idx_op, 0x0007, 8, 8, 8, 0, 3, 0, 0, 0, false,
    );
    assert_eq!(plan.count, 1);
    let b2e = plan.cflows[0].bank_to_elem;
    assert_eq!(route_bank_from_bank_to_elem(b2e, 0, 1), 0);
    assert_eq!(route_bank_from_bank_to_elem(b2e, 2, 1), 1);
    assert_eq!(route_bank_from_bank_to_elem(b2e, 1, 1), 2);

    // 2. LSQ-116: PsqBanks=4 residual steering capacity for free_rows=(0,0,1,0).
    assert_eq!(psq_steered_grant_capacity(&[0, 0, 1, 0], &[0, 0, 0, 0], 2, 4), 1);
    assert_eq!(psq_steered_grant_capacity(&[2, 2, 2, 2], &[2, 1, 0, 2], 2, 4), 3);

    // 3. LSQ-122/129/134: 5-tier write-grant arbitration with contested vstd_write_aged vs pair_write_aged.
    let (g_res, g_v0, g_p0, _, _, _, turn1) = psq_arb_5tier_bank(2, 1, true, true, 1, 1, 1, false);
    assert_eq!((g_res, g_v0, g_p0, turn1), (1, true, false, true));
    let (_, g_v1, g_p1, _, _, _, turn2) = psq_arb_5tier_bank(2, 1, true, true, 1, 1, 1, turn1);
    assert_eq!((g_v1, g_p1, turn2), (false, true, false));

    // 4. LSQ-123/129/134/139/144/149: 4-bit vstd_free_credits ledger + surviving-G partial squash clip.
    let mut sim = Sim::new();
    let vlsq = sim.add_named("vlsq_s9b", VectorLsqCL::<32, 2>::construct(7));
    let mut ev_c: Caller<VstdCreditEvent, ()> = Caller::unbound();
    let mut can_c: Caller<(usize, bool, u8), bool> = Caller::unbound();
    let mut rd_c: Caller<usize, VstdCreditLedgerState> = Caller::unbound();
    let mut owed_c: Caller<(usize, usize), bool> = Caller::unbound();
    bind(&mut ev_c, &vlsq, VectorLsqCL::<32, 2>::submit_vstd_credit_event_ref());
    bind(&mut can_c, &vlsq, VectorLsqCL::<32, 2>::can_dispatch_vec_store_ref());
    bind(&mut rd_c, &vlsq, VectorLsqCL::<32, 2>::read_vstd_ledger_ref());
    bind(&mut owed_c, &vlsq, VectorLsqCL::<32, 2>::is_vstd_owed_ref());
    let id_ev = sim.declare_external(&ev_c);
    let id_can = sim.declare_external(&can_c);
    let id_rd = sim.declare_external(&rd_c);
    let id_ow = sim.declare_external(&owed_c);
    sim.elaborate().expect("elaborate DEV3-S9b VLSQ");

    // Ordered group G claims 6 credits; two younger ordinary stores Y1, Y2 claim 1 each -> free=0.
    sim.tick_parts(&mut [(id_ev, &mut || {
        ev_c.call(VstdCreditEvent { kind: VSTD_EV_CLAIM_ORD, tid: 0, vsq_slot: 1, count: 6, sweep_active: false });
        ev_c.call(VstdCreditEvent { kind: VSTD_EV_CLAIM_NORM, tid: 0, vsq_slot: 2, count: 1, sweep_active: false });
        ev_c.call(VstdCreditEvent { kind: VSTD_EV_CLAIM_NORM, tid: 0, vsq_slot: 3, count: 1, sweep_active: false });
    })]);
    // Revoke G (6->free, ord_vstd_revoked=true) and start sweep revoking Y1 (slot 2 -> vstd_owed=1, sweep_active=true).
    sim.tick_parts(&mut [(id_ev, &mut || {
        ev_c.call(VstdCreditEvent { kind: VSTD_EV_REVOKE_ORD, tid: 0, vsq_slot: 1, count: 6, sweep_active: true });
        ev_c.call(VstdCreditEvent { kind: VSTD_EV_REVOKE_NORM_SWEEP, tid: 0, vsq_slot: 2, count: 1, sweep_active: true });
    })]);
    // Younger partial squash while G survives (LSQ-149): sweep stays active, younger tid-0 dispatch stays blocked, tid-1 unblocked!
    sim.tick_parts(&mut [(id_ev, &mut || {
        ev_c.call(VstdCreditEvent { kind: VSTD_EV_SQUASH_SWEEP_CLIP, tid: 0, vsq_slot: 0, count: 0, sweep_active: true });
    })]);
    let mut can0 = true;
    let mut can1 = false;
    let mut l0 = VstdCreditLedgerState::default();
    let mut ow2 = false;
    sim.tick_parts(&mut [
        (id_can, &mut || { can0 = can_c.call((0, false, 0)); can1 = can_c.call((1, false, 0)); }),
        (id_rd, &mut || l0 = rd_c.call(0)),
        (id_ow, &mut || ow2 = owed_c.call((0, 2))),
    ]);
    assert!(!can0 && can1 && l0.ord_vstd_revoked && l0.retreat_sweep_active && l0.free_credits == 7 && ow2);

    // Idempotent free of already-owed Y1 (0 credit change) + atomic reacquisition of G (6 credits) + sweep end.
    sim.tick_parts(&mut [(id_ev, &mut || {
        ev_c.call(VstdCreditEvent { kind: VSTD_EV_FREE_PROMISED, tid: 0, vsq_slot: 2, count: 1, sweep_active: false });
        ev_c.call(VstdCreditEvent { kind: VSTD_EV_REACQ_ORD, tid: 0, vsq_slot: 1, count: 6, sweep_active: false });
        ev_c.call(VstdCreditEvent { kind: VSTD_EV_SQUASH_SWEEP_CLIP, tid: 0, vsq_slot: 0, count: 0, sweep_active: false });
    })]);
    sim.tick_parts(&mut [
        (id_rd, &mut || l0 = rd_c.call(0)),
        (id_ow, &mut || ow2 = owed_c.call((0, 2))),
    ]);
    assert!(!l0.ord_vstd_revoked && !l0.retreat_sweep_active && l0.free_credits == 1 && !ow2);
}


#[test]
fn dev3_s9b_bank_to_elem_nbank_psq_5tier_and_vstd_ledger() {
    use nova::cl::lsq_v2::load_unit::pure::{coalesce_vec_flows, route_bank_from_bank_to_elem};
    use nova::cl::lsq_v2::psq::pure::{psq_arb_5tier_bank, psq_steered_grant_capacity};
    use nova::cl::lsq_v2::types::VEC_MODE_INDEXED;
    use nova::cl::lsq_v2::vector_lsq::{
        VectorLsqCL, VstdCreditEvent, VstdCreditLedgerState, VSTD_EV_CLAIM_NORM, VSTD_EV_CLAIM_ORD,
        VSTD_EV_FREE_PROMISED, VSTD_EV_REACQ_ORD, VSTD_EV_REVOKE_NORM_SWEEP, VSTD_EV_REVOKE_ORD,
        VSTD_EV_SQUASH_SWEEP_CLIP,
    };

    // 1. LSQ-100/106/115: Unordered indexed byte permutations [0,1,2] vs [0,2,1] preserve exact bank_to_elem!
    let idx_021: u128 = (0u128) | (2u128 << 8) | (1u128 << 16);
    let plan = coalesce_vec_flows(
        VEC_MODE_INDEXED, 0x1000, 0, idx_021, 0x7, 8, 8, 8, 0, 3, 0, 0, 0, false,
    );
    assert_eq!(plan.count, 1);
    let b2e = plan.cflows[0].bank_to_elem;
    assert_eq!(route_bank_from_bank_to_elem(b2e, 0, 1), 0);
    assert_eq!(route_bank_from_bank_to_elem(b2e, 2, 1), 1);
    assert_eq!(route_bank_from_bank_to_elem(b2e, 1, 1), 2);

    // Unequal widths: SEW=32 (data_bytes=4), idx_eew=64 -> normalized data_bytes=4 alignment & routing!
    let idx_64: u128 = (4u128) | (8u128 << 64);
    let plan32 = coalesce_vec_flows(
        VEC_MODE_INDEXED, 0x2000, 0, idx_64, 0x3, 32, 8, 64, 0, 2, 0, 0, 0, false,
    );
    assert_eq!(plan32.count, 1);
    let b2e32 = plan32.cflows[0].bank_to_elem;
    assert_eq!(route_bank_from_bank_to_elem(b2e32, 4, 4), 0);
    assert_eq!(route_bank_from_bank_to_elem(b2e32, 7, 4), 3);
    assert_eq!(route_bank_from_bank_to_elem(b2e32, 8, 4), 4);
    assert_eq!(route_bank_from_bank_to_elem(b2e32, 11, 4), 7);

    // 2. LSQ-116/122/129/134: PsqBanks=4 (0,0,1,0) steering & 5-tier write matrix with contested protected_turn!
    assert_eq!(psq_steered_grant_capacity(&[0, 0, 1, 0], &[0, 0, 0, 0], 2, 4), 1);
    assert_eq!(psq_steered_grant_capacity(&[2, 2, 2, 2], &[2, 1, 0, 2], 2, 4), 3);
    let (gr, gv, gp, gwa, gc, gpk, nt1) = psq_arb_5tier_bank(2, 1, true, true, 1, 1, 1, false);
    assert_eq!((gr, gv, gp, gwa, gc, gpk, nt1), (1, true, false, 0, 0, 0, true));
    let (gr2, gv2, gp2, _, _, _, nt2) = psq_arb_5tier_bank(2, 1, true, true, 1, 1, 1, nt1);
    assert_eq!((gr2, gv2, gp2, nt2), (1, false, true, false));

    // 3. LSQ-123/129/134/139/144/149: 4b vstd_free_credits ledger, ord_vstd_revoked backpressure,
    //    surviving-G partial squash clip, and idempotent vstd_owed conservation!
    let mut sim = Sim::new();
    let vlsq = sim.add_named("vlsq_s9b", VectorLsqCL::<32, 2>::construct(8));
    let mut ev_c: Caller<VstdCreditEvent, ()> = Caller::unbound();
    let mut can_c: Caller<(usize, bool, u8), bool> = Caller::unbound();
    let mut rd_c: Caller<usize, VstdCreditLedgerState> = Caller::unbound();
    let mut owed_c: Caller<(usize, usize), bool> = Caller::unbound();
    bind(&mut ev_c, &vlsq, VectorLsqCL::<32, 2>::submit_vstd_credit_event_ref());
    bind(&mut can_c, &vlsq, VectorLsqCL::<32, 2>::can_dispatch_vec_store_ref());
    bind(&mut rd_c, &vlsq, VectorLsqCL::<32, 2>::read_vstd_ledger_ref());
    bind(&mut owed_c, &vlsq, VectorLsqCL::<32, 2>::is_vstd_owed_ref());
    let id_ev = sim.declare_external(&ev_c);
    let id_can = sim.declare_external(&can_c);
    let id_rd = sim.declare_external(&rd_c);
    let id_ow = sim.declare_external(&owed_c);
    sim.elaborate().expect("elaborate DEV3-S9b VectorLSQ");

    // Claim 6-credit ordered group G + 2 younger ordinary stores (slots 10, 11) -> 0 free credits.
    sim.tick_parts(&mut [(id_ev, &mut || {
        ev_c.call(VstdCreditEvent { kind: VSTD_EV_CLAIM_ORD, tid: 0, vsq_slot: 4, count: 6, sweep_active: false });
        ev_c.call(VstdCreditEvent { kind: VSTD_EV_CLAIM_NORM, tid: 0, vsq_slot: 10, count: 1, sweep_active: false });
        ev_c.call(VstdCreditEvent { kind: VSTD_EV_CLAIM_NORM, tid: 0, vsq_slot: 11, count: 1, sweep_active: false });
    })]);
    // Revoke G (6 credits) + sweep slot 10 (1 credit, sweep still active).
    sim.tick_parts(&mut [(id_ev, &mut || {
        ev_c.call(VstdCreditEvent { kind: VSTD_EV_REVOKE_ORD, tid: 0, vsq_slot: 4, count: 6, sweep_active: true });
        ev_c.call(VstdCreditEvent { kind: VSTD_EV_REVOKE_NORM_SWEEP, tid: 0, vsq_slot: 10, count: 1, sweep_active: true });
    })]);
    let mut can0 = true;
    let mut can1 = false;
    let mut st0 = VstdCreditLedgerState::default();
    let mut ow10 = false;
    sim.tick_parts(&mut [
        (id_can, &mut || { can0 = can_c.call((0, false, 0)); can1 = can_c.call((1, false, 0)); }),
        (id_rd, &mut || st0 = rd_c.call(0)),
        (id_ow, &mut || ow10 = owed_c.call((0, 10))),
    ]);
    assert!(!can0 && can1, "LSQ-139: younger same-thread vector store blocked while other thread unblocked");
    assert!(st0.ord_vstd_revoked && st0.retreat_sweep_active && st0.free_credits == 7 && ow10);

    // LSQ-149: younger partial squash where G survives (count=0) keeps sweep_active=true;
    // idempotent FREE_PROMISED on owed slot 10 clears vstd_owed with 0 double-refund!
    sim.tick_parts(&mut [(id_ev, &mut || {
        ev_c.call(VstdCreditEvent { kind: VSTD_EV_SQUASH_SWEEP_CLIP, tid: 0, vsq_slot: 0, count: 0, sweep_active: true });
        ev_c.call(VstdCreditEvent { kind: VSTD_EV_FREE_PROMISED, tid: 0, vsq_slot: 10, count: 1, sweep_active: true });
    })]);
    sim.tick_parts(&mut [
        (id_rd, &mut || st0 = rd_c.call(0)),
        (id_ow, &mut || ow10 = owed_c.call((0, 10))),
    ]);
    assert!(st0.ord_vstd_revoked && st0.retreat_sweep_active && st0.free_credits == 7 && !ow10);

    // Finish sweep (slot 11) and re-acquire G (6 credits) -> back to 2 free, 6 promised!
    sim.tick_parts(&mut [(id_ev, &mut || {
        ev_c.call(VstdCreditEvent { kind: VSTD_EV_REVOKE_NORM_SWEEP, tid: 0, vsq_slot: 11, count: 1, sweep_active: false });
        ev_c.call(VstdCreditEvent { kind: VSTD_EV_REACQ_ORD, tid: 0, vsq_slot: 4, count: 6, sweep_active: false });
    })]);
    sim.tick_parts(&mut [(id_rd, &mut || st0 = rd_c.call(0))]);
    assert!(!st0.ord_vstd_revoked && !st0.retreat_sweep_active && st0.free_credits == 2 && st0.promised_unbound == 6);
}
