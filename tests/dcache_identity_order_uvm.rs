//! UVM-style verification of the identity/order slice 1
//! (L1DCache spec 1.1/1.4/1.5/1.8, PL2 spec 1.1/1.2/6.2/6.3):
//! paired prologues carry a nonzero per-hart order position
//! from the one LSQ allocator, comparable across the paired,
//! independent and store streams; the L1D paired demand to
//! PL2 (ordinary and speculative-keep forms) carries that
//! order; order positions exist for `tid >= 4` in the core
//! adapter; a fence order cut includes paired predecessors
//! and holds paired/independent/store successors until
//! `order_done`. Coverage bins are sampled from
//! monitor-observed transfers only, and every demand is
//! scoreboarded exactly once.

use nova::cl::l1dcache::{bind_l1d_snoop_ack_sink, L1DCacheCL, SnoopAckSinkCL};
use nova::cl::lsq_v2::core_adapter::LsqV2CoreBridgeCL;
use nova::cl::lsq_v2::load_unit::{
    LoadPaReq, LoadPaResp, ScalarExecLoadReq, VecExecLoadReq, LOAD_PA_REQ_EMPTY,
    SCALAR_EXEC_LOAD_EMPTY,
};
use nova::cl::lsq_v2::merge_buffer::{
    MbCreateVecLoadOut, MbVrfWriteBatch, MB_CREATE_VEC_LOAD_EMPTY, MB_VRF_WRITE_BATCH_EMPTY,
};
use nova::cl::lsq_v2::parent::{
    LsqV2Minimal, LsqV2ParentCL, ParentCommitLoadsReq, ParentCommitStoresReq,
    ParentInsertLoadReq, ParentInsertLoadResp, ParentInsertStoreReq, ParentInsertStoreResp,
    ParentScalarRespOut, ParentSquashReq, ParentViolationSignal, PARENT_SCALAR_RESP_EMPTY,
    PARENT_VIOLATION_EMPTY,
};
use nova::cl::lsq_v2::psq::{
    PsqAsyncFaultOut, PsqDcacheRespIn, PsqDrainPaReq, PsqUopKey, PSQ_ASYNC_FAULT_EMPTY,
    PSQ_DRAIN_PA_REQ_EMPTY,
};
use nova::cl::lsq_v2::store_unit::{
    ExecStoreDataReq, ScalarExecStoreAddrReq, VecExecStoreReq, EXEC_STORE_DATA_EMPTY,
    SCALAR_EXEC_STORE_ADDR_EMPTY,
};
use nova::cl::lsq_v2::types::{
    DtlbTranslateReq, DtlbTranslateResult, CFLOW_BEAT_EMPTY, DTLB_TRANSLATE_RESULT_EMPTY,
    VEC_LSQ_UOP_EMPTY,
};
use nova::cl::params::MAX_DEST_REGS;
use nova::cl::lsq_v2::vsq::{VsqEntry, VsqEntryRef, VsqHeldDests, VSQ_ENTRY_EMPTY, VSQ_HELD_DESTS_EMPTY};
use nova::cl::pl2_cache::{OrderDone, OrderReq};
use nova::cl::types::{
    CacheCtrlAck, DirectDtlbReq, DirectDtlbResp, EvictNotify, L1DPL2LoadReq, L1DPL2LoadResp,
    L1DPL2StoreReq, LSQInsertStoreReq, LoadDCacheResp, LoadToDCacheReq, PairedLoadContinuation,
    PairedLoadPrologue, PairedLoadResp, PairedLoadStatus, Pl2LookupOffer, Pl2Resolve,
    SQCommitStoresReq, StoreDCacheResp, StoreToDCacheReq, TranslateReq, VMContext,
    DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, DIRECT_DTLB_HIT, FAULT_NONE,
    FUEarlyCompleteMsg, IEWCommitLsqSquash, L1D_PL2_STORE_REQ_EMPTY, LSQExecuteRespBundle,
    LsqBackwardContrib, MEM_TYPE_CACHEABLE, RELEASE_ID_NONE, VM_CONTEXT_M_BARE,
};
use ratchet::ClTrace;
use ratchet::{
    bind, cl_component, cl_impl, Caller, CompHandle, ExternalId, Next, PendingBatch, ProbeVal,
    Sim,
};
use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;

struct Cov(BTreeSet<&'static str>);
impl Cov {
    fn hit(&mut self, bin: &'static str) {
        self.0.insert(bin);
    }
    fn close(&self, bins: &[&'static str]) {
        for b in bins {
            assert!(self.0.contains(b), "coverage bin unhit: {b}");
        }
    }
}

macro_rules! sink {
    ($name:ident, $ty:ty, $empty:expr) => {
        #[cl_component]
        struct $name {
            #[state(default = [$empty; 64])]
            pub items: [$ty; 64],
            #[state(default = 0)]
            pub len: usize,
            #[pending]
            pub q: PendingBatch<$ty, 64>,
        }
        impl $name {
            fn construct() -> Self {
                Self::cl_new()
            }
            fn all(&self) -> Vec<$ty> {
                let mut out = self.items[..self.len].to_vec();
                out.extend_from_slice(self.q.as_slice());
                out
            }
        }
        #[cl_impl]
        impl $name {
            #[callee]
            pub fn recv(&mut self, m: $ty) {
                self.q.push(m);
            }
            #[commit]
            pub fn commit(&mut self) {
                for m in self.q.drain() {
                    if self.len < 64 {
                        self.items[self.len] = m;
                        self.len += 1;
                    }
                }
            }
        }
    };
}

sink!(DcLoadSink, LoadToDCacheReq, LoadToDCacheReq {
    lane: 0, space: 0, tid: 0, order: 0, paddr: 0, size: 0, idx: 0, is_frag1: false,
    memory_type: 0, cflow_hint: 0, bank_map: DCACHE_BANK_MAP_EMPTY,
    use_bank_map: false, excl: false
});
sink!(DcStoreSink, StoreToDCacheReq, StoreToDCacheReq {
    space: 0, tid: 0, order: 0, phys_addr: 0, size: 0, data: 0, cbo_type: 0,
    idx: 0, is_frag1: false, memory_type: 0, barrier: false,
    beat_data: DCACHE_BEAT_ZERO, bank_map: DCACHE_BANK_MAP_EMPTY,
    use_bank_map: false, excl: false
});
sink!(OrderReqSink, OrderReq, OrderReq { tid: 0, cut: 0, pred: 0, succ: 0, id: 0 });
sink!(Pl2LoadSink, L1DPL2LoadReq, L1DPL2LoadReq {
    space: 0, tid: 0, order: 0, phys_addr: 0, size: 0, idx: 0, is_frag1: false,
    memory_type: 0, want_refill: false, cflow_hint: 0,
    bank_map: DCACHE_BANK_MAP_EMPTY, use_bank_map: false, excl: false
});
sink!(Pl2StoreSink, L1DPL2StoreReq, L1D_PL2_STORE_REQ_EMPTY);
sink!(PairedStatusSink, PairedLoadStatus, PairedLoadStatus {
    valid: false, lane: 0, tid: 0, idx: 0, is_frag1: false, cflow_hint: 0,
    hit: false, data_on_time: false
});
sink!(PairedRespSink, PairedLoadResp, PairedLoadResp {
    lane: 0, tid: 0, idx: 0, is_frag1: false, cflow_hint: 0, data: 0,
    beat_data: DCACHE_BEAT_ZERO, fault: 0, exok: false, retry: false
});
sink!(LoadRespSink, LoadDCacheResp, LoadDCacheResp {
    tid: 0, idx: 0, is_frag1: false, data: 0, fault: 0, cflow_hint: 0,
    beat_data: DCACHE_BEAT_ZERO, exok: false, retry: false
});
sink!(StoreRespSink, StoreDCacheResp, StoreDCacheResp {
    tid: 0, idx: 0, is_frag1: false, fault: 0, exok: false
});
sink!(AckSink, CacheCtrlAck, CacheCtrlAck { tag: 0 });
sink!(EvictSink, EvictNotify, EvictNotify { space: 0, line_addr: 0, snoop_id: RELEASE_ID_NONE });
sink!(ScalarRespSink, ParentScalarRespOut, PARENT_SCALAR_RESP_EMPTY);
sink!(VecRespSink, MbCreateVecLoadOut, MB_CREATE_VEC_LOAD_EMPTY);
sink!(VrfSink, MbVrfWriteBatch, MB_VRF_WRITE_BATCH_EMPTY);
sink!(ViolSink, ParentViolationSignal, PARENT_VIOLATION_EMPTY);
sink!(LoadPaSink, LoadPaReq, LOAD_PA_REQ_EMPTY);
sink!(StorePaSink, PsqDrainPaReq, PSQ_DRAIN_PA_REQ_EMPTY);
sink!(AsyncFaultSink, PsqAsyncFaultOut, PSQ_ASYNC_FAULT_EMPTY);

/// Stub Parent/VSQ/PSQ neighbours for the adapter rig: inserts
/// accept, lanes are free, every VSQ entry reads as a processed
/// barrier so the fence cut path is reachable, and the stub
/// stands in for the Parent order allocator only at the cut /
/// release seam (preset cut snapshot, recorded releases). The
/// allocator itself is proven on the real Parent below.
#[cl_component]
struct StubParentCL {
    #[state(default = 0)]
    pub cut_value: u64,
    #[state(default = [(0, 0); 16])]
    pub releases: [(usize, usize); 16],
    #[state(default = 0)]
    pub release_len: usize,
    #[pending]
    q_release: PendingBatch<(usize, usize), 16>,
}
impl StubParentCL {
    fn construct() -> Self {
        Self::cl_new()
    }
    fn releases(&self) -> Vec<(usize, usize)> {
        let mut out = self.releases[..self.release_len].to_vec();
        out.extend_from_slice(self.q_release.as_slice());
        out
    }
}
#[cl_impl]
impl StubParentCL {
    #[callee(vis = bypass)]
    pub fn order_cut(&mut self, _tid: usize) -> u64 {
        self.cut_value
    }
    #[callee(vis = bypass)]
    pub fn order_release(&mut self, rel: (usize, usize)) {
        self.q_release.push(rel);
    }
    #[commit]
    pub fn commit(&mut self) {
        for rel in self.q_release.drain() {
            if self.release_len < 16 {
                self.releases[self.release_len] = rel;
                self.release_len += 1;
            }
        }
    }
    #[callee]
    pub fn insert_load(&mut self, _r: ParentInsertLoadReq) -> ParentInsertLoadResp {
        ParentInsertLoadResp { accepted: true, lq_idx: 0, lq_pos: 0 }
    }
    #[callee]
    pub fn insert_store(&mut self, _r: ParentInsertStoreReq) -> ParentInsertStoreResp {
        ParentInsertStoreResp { accepted: true, vsq_id: 0, vsq_pos: 0 }
    }
    #[callee]
    pub fn sta_free(&mut self) -> usize {
        8
    }
    #[callee]
    pub fn ld_free(&mut self) -> usize {
        8
    }
    #[callee]
    pub fn psq_sta_done(&mut self, _k: (usize, u64)) -> bool {
        false
    }
    #[callee]
    pub fn psq_raw_complete(&mut self, _k: PsqUopKey) -> bool {
        true
    }
    #[callee]
    pub fn psq_drained(&mut self, _k: (usize, u64)) -> bool {
        true
    }
    #[callee]
    pub fn vsq_entry_read(&mut self, _r: VsqEntryRef) -> VsqEntry {
        let mut e = VSQ_ENTRY_EMPTY;
        e.allocated = true;
        e.barrier = true;
        e.barrier_processed = true;
        e.executed = true;
        e.retired = true;
        e
    }
    #[callee] pub fn sink_translate(&mut self, _r: TranslateReq) {}
    #[callee] pub fn sink_exec_resp(&mut self, _r: LSQExecuteRespBundle<MAX_DEST_REGS>) {}
    #[callee] pub fn sink_pair(&mut self, _r: (usize, usize)) {}
    #[callee] pub fn sink_early(&mut self, _r: FUEarlyCompleteMsg) {}
    #[callee] pub fn sink_usize(&mut self, _r: usize) {}
    #[callee] pub fn sink_viol(&mut self, _r: IEWCommitLsqSquash) {}
    #[callee] pub fn sink_afault(&mut self, _r: PsqAsyncFaultOut) {}
    #[callee] pub fn sink_bc(&mut self, _r: LsqBackwardContrib<8>) {}
    #[callee] pub fn sbuf_empty(&mut self) -> bool { true }
    #[callee] pub fn sink_exec_load(&mut self, _r: ScalarExecLoadReq) {}
    #[callee] pub fn sink_exec_sta(&mut self, _r: ScalarExecStoreAddrReq) {}
    #[callee] pub fn sink_exec_vec_load(&mut self, _r: VecExecLoadReq) {}
    #[callee] pub fn sink_exec_vec_store(&mut self, _r: VecExecStoreReq) {}
    #[callee] pub fn sink_exec_std(&mut self, _r: ExecStoreDataReq) {}
    #[callee] pub fn sink_cmt_loads(&mut self, _r: ParentCommitLoadsReq) {}
    #[callee] pub fn sink_cmt_stores(&mut self, _r: ParentCommitStoresReq) {}
    #[callee] pub fn sink_non_spec(&mut self, _r: (usize, u32)) {}
    #[callee] pub fn held_dests(&mut self, _tid: usize) -> VsqHeldDests { VSQ_HELD_DESTS_EMPTY }
    #[callee] pub fn dest_rel(&mut self, _r: VsqEntryRef) {}
    #[callee] pub fn sink_dc_load_resp(&mut self, _r: LoadPaResp) {}
    #[callee] pub fn sink_dc_store_resp(&mut self, _r: PsqDcacheRespIn) {}
    #[callee] pub fn sink_dtlb_resp(&mut self, _r: DtlbTranslateResult) {}
    #[callee] pub fn sink_squash(&mut self, _r: ParentSquashReq) {}
    #[callee] pub fn sink_snoop(&mut self, _r: u64) -> bool { false }
    #[callee]
    pub fn csr_vm_read(&mut self, _tid: usize) -> VMContext {
        VM_CONTEXT_M_BARE
    }
}

// ---------------------------------------------------------------- adapter rig

type Bridge = LsqV2CoreBridgeCL<120, 128, 8>;

struct AdapterRig {
    sim: Sim,
    stub: CompHandle<StubParentCL>,
    dc_load: CompHandle<DcLoadSink>,
    dc_store: CompHandle<DcStoreSink>,
    order_req: CompHandle<OrderReqSink>,
    recv_load: Caller<LoadPaReq, ()>,
    recv_store: Caller<PsqDrainPaReq, ()>,
    ins_store: Caller<LSQInsertStoreReq, usize>,
    cmt_stores: Caller<SQCommitStoresReq, ()>,
    order_done: Caller<OrderDone, ()>,
    cov: Cov,
}

impl AdapterRig {
    fn new() -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(7);
        let dut = sim.add_named("bridge", Bridge::construct());
        let stub = sim.add_named("stub", StubParentCL::construct());
        let dc_load = sim.add_named("dc_load", DcLoadSink::construct());
        let dc_store = sim.add_named("dc_store", DcStoreSink::construct());
        let order_req = sim.add_named("order_req", OrderReqSink::construct());
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.dcache_load_req, &dc_load, DcLoadSink::recv_ref());
            bind(&mut d.dcache_store_pa_req, &dc_store, DcStoreSink::recv_ref());
            bind(&mut d.order_req, &order_req, OrderReqSink::recv_ref());
            bind(&mut d.v2_order_cut, &stub, StubParentCL::order_cut_ref());
            bind(&mut d.v2_order_release, &stub, StubParentCL::order_release_ref());
            bind(&mut d.v2_insert_load, &stub, StubParentCL::insert_load_ref());
            bind(&mut d.v2_insert_store, &stub, StubParentCL::insert_store_ref());
            bind(&mut d.v2_su_sta_free, &stub, StubParentCL::sta_free_ref());
            bind(&mut d.v2_lu_ld_free, &stub, StubParentCL::ld_free_ref());
            bind(&mut d.v2_psq_sta_settled, &stub, StubParentCL::psq_sta_done_ref());
            bind(&mut d.v2_psq_raw_settled, &stub, StubParentCL::psq_raw_complete_ref());
            bind(&mut d.v2_psq_drained, &stub, StubParentCL::psq_drained_ref());
            bind(&mut d.v2_vsq_entry_read, &stub, StubParentCL::vsq_entry_read_ref());
            bind(&mut d.csr_vm_read, &stub, StubParentCL::csr_vm_read_ref());
            bind(&mut d.translate_req, &stub, StubParentCL::sink_translate_ref());
            bind(&mut d.lsq_execute_resp, &stub, StubParentCL::sink_exec_resp_ref());
            bind(&mut d.fu_real_complete, &stub, StubParentCL::sink_pair_ref());
            bind(&mut d.fu_early_complete, &stub, StubParentCL::sink_early_ref());
            bind(&mut d.fu_nack, &stub, StubParentCL::sink_pair_ref());
            bind(&mut d.sb_set_reg, &stub, StubParentCL::sink_usize_ref());
            bind(&mut d.lsq_violation_squash, &stub, StubParentCL::sink_viol_ref());
            bind(&mut d.async_fault_record, &stub, StubParentCL::sink_afault_ref());
            bind(&mut d.lsq_tlbi_sync_comp, &stub, StubParentCL::sink_usize_ref());
            bind(&mut d.lsq_bc_out, &stub, StubParentCL::sink_bc_ref());
            bind(&mut d.sbuf_empty_in, &stub, StubParentCL::sbuf_empty_ref());
            bind(&mut d.v2_exec_load, &stub, StubParentCL::sink_exec_load_ref());
            bind(&mut d.v2_exec_store_addr, &stub, StubParentCL::sink_exec_sta_ref());
            bind(&mut d.v2_exec_vec_load, &stub, StubParentCL::sink_exec_vec_load_ref());
            bind(&mut d.v2_exec_vec_store, &stub, StubParentCL::sink_exec_vec_store_ref());
            bind(&mut d.v2_exec_store_data, &stub, StubParentCL::sink_exec_std_ref());
            bind(&mut d.v2_commit_loads, &stub, StubParentCL::sink_cmt_loads_ref());
            bind(&mut d.v2_commit_stores, &stub, StubParentCL::sink_cmt_stores_ref());
            bind(&mut d.v2_non_spec, &stub, StubParentCL::sink_non_spec_ref());
            bind(&mut d.v2_held_dests, &stub, StubParentCL::held_dests_ref());
            bind(&mut d.v2_dest_rel, &stub, StubParentCL::dest_rel_ref());
            bind(&mut d.v2_violation_ack, &stub, StubParentCL::sink_usize_ref());
            bind(&mut d.v2_dc_load_resp, &stub, StubParentCL::sink_dc_load_resp_ref());
            bind(&mut d.v2_dc_store_resp, &stub, StubParentCL::sink_dc_store_resp_ref());
            bind(&mut d.v2_dtlb_resp, &stub, StubParentCL::sink_dtlb_resp_ref());
            bind(&mut d.v2_squash, &stub, StubParentCL::sink_squash_ref());
            bind(&mut d.v2_tlbi_inv, &stub, StubParentCL::sink_usize_ref());
            bind(&mut d.v2_snoop, &stub, StubParentCL::sink_snoop_ref());
        }
        macro_rules! ext {
            ($req:ty, $ret:ty, $callee:ident) => {{
                let mut caller = Caller::<$req, $ret>::unbound();
                bind(&mut caller, &dut, Bridge::$callee());
                sim.declare_external(&caller);
                caller
            }};
        }
        let recv_load = ext!(LoadPaReq, (), v2_recv_load_pa_ref);
        let recv_store = ext!(PsqDrainPaReq, (), v2_recv_store_pa_ref);
        let ins_store = ext!(LSQInsertStoreReq, usize, insert_store_ref);
        let cmt_stores = ext!(SQCommitStoresReq, (), commit_stores_ref);
        let order_done = ext!(OrderDone, (), order_done_in_ref);
        sim.elaborate().expect("elaborate adapter rig");
        AdapterRig {
            sim, stub, dc_load, dc_store, order_req, recv_load, recv_store,
            ins_store, cmt_stores, order_done, cov: Cov(BTreeSet::new()),
        }
    }
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.sim.tick();
        }
    }
    /// Parent-stamped independent load PA into the bridge drain.
    fn send_load(&mut self, tid: usize, idx: usize, order: u64) {
        let c = self.recv_load.clone();
        self.sim.tick_with(move || {
            c.call(LoadPaReq {
                valid: true, paddr: 0x1_0000 + (idx as u64) * 0x1000, size: 8,
                idx, memory_type: MEM_TYPE_CACHEABLE, tid, order, ..LOAD_PA_REQ_EMPTY
            })
        });
    }
    /// Parent-stamped store drain PA into the bridge drain.
    fn send_store(&mut self, tid: usize, idx: usize, order: u64) {
        let c = self.recv_store.clone();
        self.sim.tick_with(move || {
            c.call(PsqDrainPaReq {
                valid: true, tid, phys_addr: 0x2_0000 + (idx as u64) * 0x1000,
                size: 8, idx, memory_type: MEM_TYPE_CACHEABLE, order,
                ..PSQ_DRAIN_PA_REQ_EMPTY
            })
        });
    }
}

#[test]
fn adapter_order_tid_ge4_fence_cut_and_successor_hold() {
    let mut r = AdapterRig::new();
    // Parent-stamped predecessors for tid 5 (>= 4): a paired
    // position 1 never drains through the bridge, then the
    // independent load (2) and store (3) drains forward their
    // stamps unchanged, each exactly once. An unrelated hart
    // carries its own sequence from 1.
    r.send_load(5, 1, 2);
    r.ticks(3);
    let loads = r.dc_load.borrow().all();
    assert_eq!(loads.len(), 1, "independent load exactly once");
    assert_eq!((loads[0].tid, loads[0].order), (5, 2));
    r.cov.hit("independent_tid_ge4");
    r.send_store(5, 1, 3);
    r.ticks(3);
    let stores = r.dc_store.borrow().all();
    assert_eq!(stores.len(), 1, "store exactly once");
    assert_eq!((stores[0].tid, stores[0].order), (5, 3));
    r.cov.hit("store_tid_ge4");
    r.send_load(6, 1, 1);
    r.ticks(3);
    let loads = r.dc_load.borrow().all();
    assert_eq!(loads.len(), 2);
    assert_eq!((loads[1].tid, loads[1].order), (6, 1), "per-hart sequence");
    r.cov.hit("per_hart_sequence");

    // Fence for tid 5: the Parent snapshot cut is 4, covering
    // a paired predecessor at 4 that never drained here, so
    // the bridge high-water mark (3) lags the cut. The cut
    // issues exactly once with the snapshot value.
    r.stub.borrow_mut().cut_value = 4;
    let c = r.ins_store.clone();
    r.sim.tick_with(move || {
        c.call(LSQInsertStoreReq {
            seqnum: ProbeVal::new(910), tid: 5, pc: 0x8000_4000, rob_idx: 10,
            rob_gen: 0, alloc_no: 10, dispatch_slot: 0, is_atomic: false,
            mem_size: 0, is_sc: false, is_release: false, is_acquire: false, barrier: true,
            is_fence_store: true, cache_maintenance: false, cbo_type: 0,
            force_virt: false, dest_phys_reg: 0, dest_valid: false, amo_op: 0,
            vec_uop: VEC_LSQ_UOP_EMPTY, cluster_id: 4, iq_local_id: 1,
        });
    });
    r.ticks(2);
    let c = r.cmt_stores.clone();
    r.sim.tick_with(move || {
        c.call(SQCommitStoresReq { tid: 5, up_to_alloc_no: 10 })
    });
    r.ticks(3);
    let cuts = r.order_req.borrow().all();
    assert_eq!(cuts.len(), 1, "one fence cut exactly once");
    assert_eq!((cuts[0].tid, cuts[0].cut, cuts[0].id), (5, 4, 4),
        "cut includes paired predecessors");
    r.cov.hit("fence_cut_tid_ge4");

    // While the cut is live the unrelated hart still drains;
    // tid 5 independent/store successors (stamped after the
    // cut) are held at the bridge drain.
    r.send_load(6, 2, 2);
    r.ticks(3);
    let loads = r.dc_load.borrow().all();
    assert_eq!(loads.len(), 3, "unrelated hart proceeds during live cut");
    assert_eq!((loads[2].tid, loads[2].order), (6, 2));
    r.cov.hit("unrelated_proceeds");
    r.send_load(5, 2, 5);
    r.send_store(5, 2, 6);
    r.ticks(4);
    assert_eq!(r.dc_load.borrow().all().len(), 3, "independent successor held");
    assert_eq!(r.dc_store.borrow().all().len(), 1, "store successor held");
    assert!(r.stub.borrow().releases().is_empty(), "no release before order_done");
    r.cov.hit("drain_successors_held");

    // order_done for the snapshot id releases exactly the held
    // successors, each once, and forwards exactly one release
    // to the Parent allocator.
    let c = r.order_done.clone();
    r.sim.tick_with(move || c.call(OrderDone { tid: 5, id: 4 }));
    r.ticks(4);
    let loads = r.dc_load.borrow().all();
    let stores = r.dc_store.borrow().all();
    assert_eq!(loads.len(), 4, "held load released exactly once");
    assert_eq!(stores.len(), 2, "held store released exactly once");
    assert_eq!((loads[3].tid, loads[3].order), (5, 5));
    assert_eq!((stores[1].tid, stores[1].order), (5, 6));
    assert_eq!(r.stub.borrow().releases(), vec![(5, 4)],
        "one release forwarded to Parent");
    r.cov.hit("successors_released");
    r.cov.close(&[
        "independent_tid_ge4", "store_tid_ge4", "per_hart_sequence",
        "fence_cut_tid_ge4", "unrelated_proceeds", "drain_successors_held",
        "successors_released",
    ]);
}

// ---------------------------------------------------------------- Parent rig

type ParT = LsqV2ParentCL<24, 32, 16, 8, 1>;

/// Identity cacheable hit the cycle after the direct request.
#[cl_component]
struct OrderDirectResponderCL {
    #[state(default = [DirectDtlbResp {
        lane: 0, tid: 0, idx: 0, is_frag1: false, cflow_hint: 0,
        outcome: DIRECT_DTLB_HIT, paddr: 0, memory_type: MEM_TYPE_CACHEABLE,
        fault: FAULT_NONE
    }; 8])]
    staged: [DirectDtlbResp; 8],
    #[state(default = 0)]
    staged_len: usize,
    #[pending]
    pending_req: PendingBatch<DirectDtlbReq, 8>,
    #[caller]
    pub out_resp: Caller<DirectDtlbResp, ()>,
}
impl OrderDirectResponderCL {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl OrderDirectResponderCL {
    #[callee]
    pub fn recv_req(&mut self, req: DirectDtlbReq) {
        self.pending_req.push(req);
    }
    #[once]
    pub fn up_emit(&mut self) {
        let mut i = 0usize;
        while i < self.staged_len {
            let _ = self.out_resp.try_call(self.staged[i]);
            i += 1;
        }
    }
    #[commit]
    pub fn commit(&mut self) {
        self.staged_len = 0;
        for req in self.pending_req.drain() {
            if self.staged_len < 8 {
                self.staged[self.staged_len] = DirectDtlbResp {
                    lane: req.lane,
                    tid: req.tid,
                    idx: req.idx,
                    is_frag1: req.is_frag1,
                    cflow_hint: req.cflow_hint,
                    outcome: DIRECT_DTLB_HIT,
                    paddr: req.vaddr,
                    memory_type: MEM_TYPE_CACHEABLE,
                    fault: FAULT_NONE,
                };
                self.staged_len += 1;
            }
        }
    }
}

/// Identity responder on the MMU direct lane (legacy path).
#[cl_component]
struct OrderMmuResponderCL {
    #[state(default = [DTLB_TRANSLATE_RESULT_EMPTY; 8])]
    staged: [DtlbTranslateResult; 8],
    #[state(default = 0)]
    staged_len: usize,
    #[pending]
    pending_req: PendingBatch<DtlbTranslateReq, 8>,
    #[caller]
    pub out_resp: Caller<DtlbTranslateResult, ()>,
}
impl OrderMmuResponderCL {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl OrderMmuResponderCL {
    #[callee]
    pub fn recv_req(&mut self, req: DtlbTranslateReq) {
        self.pending_req.push(req);
    }
    #[once]
    pub fn up_emit(&mut self) {
        let mut i = 0usize;
        while i < self.staged_len {
            let _ = self.out_resp.try_call(self.staged[i]);
            i += 1;
        }
    }
    #[commit]
    pub fn commit(&mut self) {
        self.staged_len = 0;
        for req in self.pending_req.drain() {
            if self.staged_len < 8 {
                self.staged[self.staged_len] = DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    paddr: req.vaddr,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                    tlb_hint: req.tlb_hint,
                    is_sq: req.is_sq,
                };
                self.staged_len += 1;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct OrderDemand {
    valid: bool,
    lane: usize,
    tid: usize,
    idx: usize,
    is_frag1: bool,
    cflow_hint: usize,
    data: u64,
    status_delay: usize,
    echo_delay: usize,
    status_sent: bool,
    echo_sent: bool,
}
const ORDER_DEMAND_EMPTY: OrderDemand = OrderDemand {
    valid: false,
    lane: 0,
    tid: 0,
    idx: 0,
    is_frag1: false,
    cflow_hint: 0,
    data: 0,
    status_delay: 0,
    echo_delay: 0,
    status_sent: false,
    echo_sent: false,
};

/// TB paired neighbour: records every prologue (the monitor
/// observation for order), answers hit/on-time status, then
/// the data echo a few cycles later.
#[cl_component]
struct OrderNeighbourCL {
    #[state(default = [PairedLoadPrologue {
        lane: 0, tid: 0, order: 0, idx: 0, is_frag1: false, cflow_hint: 0,
        vaddr: 0, size: 0, use_bank_map: false, bank_map: DCACHE_BANK_MAP_EMPTY
    }; 16])]
    pub prologues: [PairedLoadPrologue; 16],
    #[state(default = 0)]
    pub prologue_len: usize,
    #[state(default = [ORDER_DEMAND_EMPTY; 8])]
    demands: [OrderDemand; 8],
    #[next]
    demands_next: Next<[OrderDemand; 8]>,
    #[pending]
    pending_pro: PendingBatch<PairedLoadPrologue, 8>,
    #[pending]
    pending_cont: PendingBatch<PairedLoadContinuation, 8>,
    #[caller]
    pub out_status: Caller<PairedLoadStatus, ()>,
    #[caller]
    pub out_resp: Caller<PairedLoadResp, ()>,
}
impl OrderNeighbourCL {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl OrderNeighbourCL {
    #[callee]
    pub fn recv_prologue(&mut self, msg: PairedLoadPrologue) {
        self.pending_pro.push(msg);
    }
    #[callee]
    pub fn recv_continuation(&mut self, msg: PairedLoadContinuation) {
        self.pending_cont.push(msg);
    }
    #[once]
    pub fn up_emit(&mut self) {
        let mut next = self.demands;
        let mut i = 0usize;
        while i < 8 {
            let d = next[i];
            if d.valid && !d.status_sent {
                if d.status_delay == 0 {
                    let _ = self.out_status.try_call(PairedLoadStatus {
                        valid: true,
                        lane: d.lane,
                        tid: d.tid,
                        idx: d.idx,
                        is_frag1: d.is_frag1,
                        cflow_hint: d.cflow_hint,
                        hit: true,
                        data_on_time: true,
                    });
                    next[i].status_sent = true;
                } else {
                    next[i].status_delay = d.status_delay - 1;
                }
            }
            if d.valid && d.status_sent && !d.echo_sent {
                if d.echo_delay == 0 {
                    let mut beat = [0u8; 16];
                    let mut bi = 0usize;
                    while bi < 8 {
                        beat[bi] = (d.data >> (bi * 8)) as u8;
                        bi += 1;
                    }
                    let _ = self.out_resp.try_call(PairedLoadResp {
                        lane: d.lane,
                        tid: d.tid,
                        idx: d.idx,
                        is_frag1: d.is_frag1,
                        cflow_hint: d.cflow_hint,
                        data: d.data,
                        beat_data: beat,
                        fault: 0,
                        exok: false,
                        retry: false,
                    });
                    next[i].echo_sent = true;
                } else {
                    next[i].echo_delay = d.echo_delay - 1;
                }
            }
            if next[i].status_sent && next[i].echo_sent {
                next[i] = ORDER_DEMAND_EMPTY;
            }
            i += 1;
        }
        self.demands_next.set(next);
    }
    #[commit]
    pub fn commit(&mut self) {
        for pro in self.pending_pro.drain() {
            if self.prologue_len < 16 {
                self.prologues[self.prologue_len] = pro;
                self.prologue_len += 1;
            }
            let mut slot = 0usize;
            while slot < 8 && self.demands[slot].valid {
                slot += 1;
            }
            assert!(slot < 8, "neighbour demand overflow");
            self.demands[slot] = OrderDemand {
                valid: true,
                lane: pro.lane,
                tid: pro.tid,
                idx: pro.idx,
                is_frag1: pro.is_frag1,
                cflow_hint: pro.cflow_hint,
                data: 0x1000 + pro.idx as u64,
                status_delay: 1,
                echo_delay: 2,
                ..ORDER_DEMAND_EMPTY
            };
        }
        for _cont in self.pending_cont.drain() {}
    }
}

struct ParentRig {
    sim: Sim,
    _sub: LsqV2Minimal,
    neighbour: CompHandle<OrderNeighbourCL>,
    scalar: CompHandle<ScalarRespSink>,
    load_pa: CompHandle<LoadPaSink>,
    store_pa: CompHandle<StorePaSink>,
    ins_ld: (ExternalId, Caller<ParentInsertLoadReq, ParentInsertLoadResp>),
    ex_ld: (ExternalId, Caller<ScalarExecLoadReq, ()>),
    ins_st: (ExternalId, Caller<ParentInsertStoreReq, ParentInsertStoreResp>),
    ex_sta: (ExternalId, Caller<ScalarExecStoreAddrReq, ()>),
    ex_std: (ExternalId, Caller<ExecStoreDataReq, ()>),
    cmt_st: (ExternalId, Caller<ParentCommitStoresReq, ()>),
    cut: (ExternalId, Caller<usize, u64>),
    release: (ExternalId, Caller<(usize, usize), ()>),
    dc_ld_resp: (ExternalId, Caller<LoadPaResp, ()>),
    dc_st_resp: (ExternalId, Caller<PsqDcacheRespIn, ()>),
    cov: Cov,
}

impl ParentRig {
    fn new() -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(11);
        // Responders first: their once emits before Parent.
        let direct = sim.add_named("direct_dtlb", OrderDirectResponderCL::construct());
        let mmu = sim.add_named("mmu_resp", OrderMmuResponderCL::construct());
        let neighbour = sim.add_named("neighbour", OrderNeighbourCL::construct());
        let scalar = sim.add_named("scalar_sink", ScalarRespSink::construct());
        let vec_sink = sim.add_named("vec_sink", VecRespSink::construct());
        let vrf_sink = sim.add_named("vrf_sink", VrfSink::construct());
        let viol_sink = sim.add_named("viol_sink", ViolSink::construct());
        let load_pa = sim.add_named("load_pa_sink", LoadPaSink::construct());
        let store_pa = sim.add_named("store_pa_sink", StorePaSink::construct());
        let afault_sink = sim.add_named("afault_sink", AsyncFaultSink::construct());
        let sub = LsqV2Minimal::build(&mut sim, "lsq", 7);
        {
            let mut p = sub.parent.borrow_mut();
            bind(&mut p.ext_scalar_resp, &scalar, ScalarRespSink::recv_ref());
            bind(&mut p.ext_vec_resp, &vec_sink, VecRespSink::recv_ref());
            bind(&mut p.ext_vrf_write, &vrf_sink, VrfSink::recv_ref());
            bind(&mut p.ext_violation, &viol_sink, ViolSink::recv_ref());
            bind(&mut p.ext_dcache_load_pa, &load_pa, LoadPaSink::recv_ref());
            bind(&mut p.ext_dcache_store_pa, &store_pa, StorePaSink::recv_ref());
            bind(&mut p.ext_async_fault, &afault_sink, AsyncFaultSink::recv_ref());
            bind(&mut p.ext_paired_prologue, &neighbour, OrderNeighbourCL::recv_prologue_ref());
            bind(&mut p.ext_paired_continuation, &neighbour, OrderNeighbourCL::recv_continuation_ref());
            bind(&mut p.ext_direct_dtlb_req, &direct, OrderDirectResponderCL::recv_req_ref());
            bind(&mut p.ext_dtlb_req, &mmu, OrderMmuResponderCL::recv_req_ref());
        }
        bind(&mut neighbour.borrow_mut().out_status, &sub.parent, ParT::paired_status_ref());
        bind(&mut neighbour.borrow_mut().out_resp, &sub.parent, ParT::paired_resp_ref());
        bind(&mut direct.borrow_mut().out_resp, &sub.parent, ParT::direct_dtlb_resp_ref());
        bind(&mut mmu.borrow_mut().out_resp, &sub.parent, ParT::dtlb_result_ref());
        macro_rules! ext {
            ($req:ty, $ret:ty, $callee:ident) => {{
                let mut caller = Caller::<$req, $ret>::unbound();
                bind(&mut caller, &sub.parent, ParT::$callee());
                let id = sim.declare_external(&caller);
                (id, caller)
            }};
        }
        let ins_ld = ext!(ParentInsertLoadReq, ParentInsertLoadResp, insert_load_ref);
        let ex_ld = ext!(ScalarExecLoadReq, (), execute_load_ref);
        let ins_st = ext!(ParentInsertStoreReq, ParentInsertStoreResp, insert_store_ref);
        let ex_sta = ext!(ScalarExecStoreAddrReq, (), execute_store_addr_ref);
        let ex_std = ext!(ExecStoreDataReq, (), execute_store_data_ref);
        let cmt_st = ext!(ParentCommitStoresReq, (), commit_stores_ref);
        let cut = ext!(usize, u64, order_cut_ref);
        let release = ext!((usize, usize), (), order_release_ref);
        let dc_ld_resp = ext!(LoadPaResp, (), dcache_load_resp_ref);
        let dc_st_resp = ext!(PsqDcacheRespIn, (), dcache_store_resp_ref);
        sim.elaborate().expect("elaborate Parent rig");
        ParentRig {
            sim, _sub: sub, neighbour, scalar, load_pa, store_pa,
            ins_ld, ex_ld, ins_st, ex_sta, ex_std, cmt_st, cut, release,
            dc_ld_resp, dc_st_resp, cov: Cov(BTreeSet::new()),
        }
    }
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.sim.tick();
        }
    }
    fn scalar_seen(&self, rob: u32) -> bool {
        self.scalar.borrow().all().iter().any(|r| r.valid && r.rob_idx == rob)
    }
    fn wait_scalar(&mut self, rob: u32) {
        for _ in 0..200 {
            if self.scalar_seen(rob) {
                return;
            }
            self.sim.tick();
        }
        panic!("timeout scalar rob {rob}");
    }
    fn insert_exec_load(&mut self, rob: u32, vaddr: u64) {
        let out = Rc::new(Cell::new(ParentInsertLoadResp::default()));
        let o2 = out.clone();
        let (id, caller) = (self.ins_ld.0, self.ins_ld.1.clone());
        self.sim.tick_parts(&mut [(id, &mut || {
            o2.set(caller.call(ParentInsertLoadReq {
                tid: 0,
                seqnum: ProbeVal::new(rob as u64),
                pc: 0x8000_0000 + (rob as u64) * 4,
                rob_idx: rob,
                sre_id: rob,
                mem_size: 4,
                dest_phys_reg: 10 + rob as usize,
                ..ParentInsertLoadReq::default()
            }));
        })]);
        let ins = out.get();
        assert!(ins.accepted, "insert load rob {rob}");
        let (id, caller) = (self.ex_ld.0, self.ex_ld.1.clone());
        self.sim.tick_parts(&mut [(id, &mut || {
            caller.call(ScalarExecLoadReq {
                valid: true,
                tid: 0,
                rob_idx: rob,
                sre_id: rob,
                pc: 0x8000_0000 + (rob as u64) * 4,
                lq_idx: ins.lq_idx,
                lq_pos: ins.lq_pos,
                vaddr,
                size: 4,
                dest_phys_reg: 10 + rob as usize,
                ..SCALAR_EXEC_LOAD_EMPTY
            });
        })]);
    }
    /// One paired load: exactly one new prologue, completed.
    fn paired_load(&mut self, rob: u32, vaddr: u64) -> PairedLoadPrologue {
        let before = self.neighbour.borrow().prologue_len;
        self.insert_exec_load(rob, vaddr);
        for _ in 0..200 {
            if self.neighbour.borrow().prologue_len > before {
                break;
            }
            self.sim.tick();
        }
        let n = self.neighbour.borrow();
        assert_eq!(n.prologue_len, before + 1, "one prologue exactly once rob {rob}");
        let pro = n.prologues[before];
        drop(n);
        self.wait_scalar(rob);
        self.ticks(3);
        pro
    }
    /// One load that must not issue paired: it takes the legacy
    /// independent PA path, exactly one PA request, completed
    /// by the TB DCache response.
    fn independent_load(&mut self, rob: u32, vaddr: u64) -> LoadPaReq {
        let pro_before = self.neighbour.borrow().prologue_len;
        let pa_before = self.load_pa.borrow().all().len();
        self.insert_exec_load(rob, vaddr);
        for _ in 0..200 {
            if self.load_pa.borrow().all().len() > pa_before {
                break;
            }
            self.sim.tick();
        }
        assert_eq!(self.neighbour.borrow().prologue_len, pro_before,
            "no paired prologue while cut live rob {rob}");
        let reqs = self.load_pa.borrow().all();
        assert_eq!(reqs.len(), pa_before + 1, "one independent PA exactly once");
        let req = reqs[pa_before];
        let (id, caller) = (self.dc_ld_resp.0, self.dc_ld_resp.1.clone());
        self.sim.tick_parts(&mut [(id, &mut || {
            let mut beat = CFLOW_BEAT_EMPTY;
            beat.data[0] = 0x5A;
            caller.call(LoadPaResp {
                valid: true,
                idx: req.idx,
                is_frag1: req.is_frag1,
                beat,
                fault: 0,
                cflow_hint: req.cflow_hint,
                exok: false,
            });
        })]);
        self.wait_scalar(rob);
        self.ticks(3);
        req
    }
    /// One ordinary store drained to the DCache PA seam.
    fn store(&mut self, rob: u32, vaddr: u64) -> PsqDrainPaReq {
        let pa_before = self.store_pa.borrow().all().len();
        let out = Rc::new(Cell::new(ParentInsertStoreResp::default()));
        let o2 = out.clone();
        let (id, caller) = (self.ins_st.0, self.ins_st.1.clone());
        self.sim.tick_parts(&mut [(id, &mut || {
            o2.set(caller.call(ParentInsertStoreReq {
                tid: 0,
                seqnum: ProbeVal::new(100 + rob as u64),
                pc: 0x8000_1000 + (rob as u64) * 4,
                rob_idx: rob,
                mem_size: 8,
                ..ParentInsertStoreReq::default()
            }));
        })]);
        let ins = out.get();
        assert!(ins.accepted, "insert store rob {rob}");
        let (id, caller) = (self.ex_sta.0, self.ex_sta.1.clone());
        self.sim.tick_parts(&mut [(id, &mut || {
            caller.call(ScalarExecStoreAddrReq {
                valid: true,
                tid: 0,
                vsq_id: ins.vsq_id,
                vsq_pos: ins.vsq_pos,
                vaddr,
                size: 8,
                rob_idx: rob,
                pc: 0x8000_1000 + (rob as u64) * 4,
                ..SCALAR_EXEC_STORE_ADDR_EMPTY
            });
        })]);
        let (id, caller) = (self.ex_std.0, self.ex_std.1.clone());
        self.sim.tick_parts(&mut [(id, &mut || {
            caller.call(ExecStoreDataReq {
                valid: true,
                tid: 0,
                vsq_id: ins.vsq_id,
                vsq_pos: ins.vsq_pos,
                scalar_data: 0x1122_3344_5566_7788,
                ..EXEC_STORE_DATA_EMPTY
            });
        })]);
        for _ in 0..200 {
            if self.store_pa.borrow().all().len() > pa_before {
                break;
            }
            let (id, caller) = (self.cmt_st.0, self.cmt_st.1.clone());
            self.sim.tick_parts(&mut [(id, &mut || {
                let mut rh = [0u32; 8];
                rh[0] = rob;
                caller.call(ParentCommitStoresReq {
                    tid: 0,
                    youngest_seqnum: ProbeVal::new(100 + rob as u64),
                    retire_pos: 10,
                    rob_head_len: 1,
                    rob_heads: rh,
                });
            })]);
        }
        let reqs = self.store_pa.borrow().all();
        assert_eq!(reqs.len(), pa_before + 1, "one store drain exactly once");
        let req = reqs[pa_before];
        let (id, caller) = (self.dc_st_resp.0, self.dc_st_resp.1.clone());
        self.sim.tick_parts(&mut [(id, &mut || {
            caller.call(PsqDcacheRespIn { tag_idx: req.idx, fault: 0, exok: false });
        })]);
        self.ticks(3);
        assert_eq!(self.store_pa.borrow().all().len(), pa_before + 1,
            "store drain stays exactly once");
        req
    }
    fn order_cut(&mut self, tid: usize) -> u64 {
        let out = Rc::new(Cell::new(u64::MAX));
        let o2 = out.clone();
        let (id, caller) = (self.cut.0, self.cut.1.clone());
        self.sim.tick_parts(&mut [(id, &mut || o2.set(caller.call(tid)))]);
        out.get()
    }
    fn order_release(&mut self, tid: usize, id_cut: usize) {
        let (id, caller) = (self.release.0, self.release.1.clone());
        self.sim.tick_parts(&mut [(id, &mut || caller.call((tid, id_cut)))]);
        self.ticks(2);
    }
}

#[test]
fn parent_allocator_paired_independent_store_comparable() {
    let mut r = ParentRig::new();
    // Paired predecessor: nonzero order from the Parent
    // allocator, and no independent PA for the paired demand.
    let pro1 = r.paired_load(1, 0x4000);
    assert_ne!(pro1.order, 0, "paired order nonzero");
    assert_eq!(r.load_pa.borrow().all().len(), 0, "paired demand has no independent PA");
    r.cov.hit("paired_nonzero");
    // Store successor in emission order: same allocator, so
    // its stamp is comparable and greater.
    let st = r.store(2, 0x5000);
    assert!(st.order > pro1.order, "store order after paired: {} > {}", st.order, pro1.order);
    r.cov.hit("store_after_paired");
    // Fence cut snapshot includes both predecessors.
    let cut = r.order_cut(0);
    assert!(cut >= st.order && cut >= pro1.order,
        "cut {cut} includes paired {} and store {}", pro1.order, st.order);
    r.cov.hit("cut_includes_predecessors");
    // Paired successor while the cut is live: no prologue
    // issues; the load takes the legacy independent path with
    // a stamp after the cut (held at the bridge drain in the
    // composed core until order_done).
    let ind = r.independent_load(3, 0x6000);
    assert!(ind.order > cut, "independent successor after cut: {} > {cut}", ind.order);
    assert_eq!(r.neighbour.borrow().prologue_len, 1, "paired successor held");
    r.cov.hit("paired_successor_held");
    // Release resumes paired issue with a later position.
    r.order_release(0, cut as usize);
    let pro2 = r.paired_load(4, 0x7000);
    assert!(pro2.order > ind.order,
        "paired resumes after release: {} > {}", pro2.order, ind.order);
    assert_eq!(r.neighbour.borrow().prologue_len, 2, "two prologues exactly once each");
    assert_eq!(r.load_pa.borrow().all().len(), 1, "one independent PA exactly once");
    assert_eq!(r.store_pa.borrow().all().len(), 1, "one store drain exactly once");
    r.cov.hit("paired_resumes");
    r.cov.close(&[
        "paired_nonzero", "store_after_paired", "cut_includes_predecessors",
        "paired_successor_held", "paired_resumes",
    ]);
}

// ---------------------------------------------------------------- L1D rig

/// Recording speculative-lookup sink: captures or refuses the
/// C1 offer per construction, records offer/resolve orders.
#[cl_component]
struct SpecRecCL {
    pub capture: bool,
    #[state(default = [Pl2LookupOffer {
        space: 0, lane: 0, generation: 0, tid: 0, order: 0, phys_addr: 0,
        size: 0, idx: 0, is_frag1: false, cflow_hint: 0,
        bank_map: DCACHE_BANK_MAP_EMPTY, use_bank_map: false,
        memory_type: 0, want_refill: false
    }; 16])]
    pub offers: [Pl2LookupOffer; 16],
    #[state(default = 0)]
    pub offer_len: usize,
    #[state(default = [Pl2Resolve {
        space: 0, lane: 0, generation: 0, keep: false, tid: 0, order: 0,
        phys_addr: 0, size: 0, idx: 0, is_frag1: false, cflow_hint: 0,
        bank_map: DCACHE_BANK_MAP_EMPTY, use_bank_map: false, want_refill: false
    }; 16])]
    pub resolves: [Pl2Resolve; 16],
    #[state(default = 0)]
    pub resolve_len: usize,
    #[pending]
    q_offer: PendingBatch<Pl2LookupOffer, 16>,
    #[pending]
    q_resolve: PendingBatch<Pl2Resolve, 16>,
}
impl SpecRecCL {
    fn construct(capture: bool) -> Self {
        Self::cl_new(capture)
    }
}
#[cl_impl]
impl SpecRecCL {
    #[callee(vis = bypass)]
    pub fn pl2_lookup_in(&mut self, offer: Pl2LookupOffer) -> bool {
        self.q_offer.push(offer);
        self.capture
    }
    #[callee(vis = bypass)]
    pub fn pl2_resolve_in(&mut self, resolve: Pl2Resolve) {
        self.q_resolve.push(resolve);
    }
    #[commit]
    pub fn commit(&mut self) {
        for o in self.q_offer.drain() {
            if self.offer_len < 16 {
                self.offers[self.offer_len] = o;
                self.offer_len += 1;
            }
        }
        for o in self.q_resolve.drain() {
            if self.resolve_len < 16 {
                self.resolves[self.resolve_len] = o;
                self.resolve_len += 1;
            }
        }
    }
}

type L1d = L1DCacheCL<4, 2, 2, 8, 4, 2>;

struct L1dRig {
    sim: Sim,
    pl2_load: CompHandle<Pl2LoadSink>,
    paired_resp: CompHandle<PairedRespSink>,
    spec: CompHandle<SpecRecCL>,
    pro_in: Caller<PairedLoadPrologue, ()>,
    cont_in: Caller<PairedLoadContinuation, ()>,
    pl2_resp_in: Caller<L1DPL2LoadResp, ()>,
    cov: Cov,
}

impl L1dRig {
    fn new(capture: bool) -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(5);
        let dut = sim.add_named("l1d", L1d::construct());
        let snoop_ack = sim.add_named("snoop_ack", SnoopAckSinkCL::construct());
        bind_l1d_snoop_ack_sink(&dut, &snoop_ack);
        let pl2_load = sim.add_named("pl2_load", Pl2LoadSink::construct());
        let pl2_store = sim.add_named("pl2_store", Pl2StoreSink::construct());
        let paired_status = sim.add_named("paired_status", PairedStatusSink::construct());
        let paired_resp = sim.add_named("paired_resp", PairedRespSink::construct());
        let load_resp = sim.add_named("load_resp", LoadRespSink::construct());
        let store_resp = sim.add_named("store_resp", StoreRespSink::construct());
        let ack = sim.add_named("ack", AckSink::construct());
        let evict = sim.add_named("evict", EvictSink::construct());
        let spec = sim.add_named("spec", SpecRecCL::construct(capture));
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.l1d_pl2_load_req, &pl2_load, Pl2LoadSink::recv_ref());
            bind(&mut d.l1d_pl2_store_req, &pl2_store, Pl2StoreSink::recv_ref());
            bind(&mut d.lsq_dcache_paired_status, &paired_status, PairedStatusSink::recv_ref());
            bind(&mut d.lsq_dcache_paired_load_resp, &paired_resp, PairedRespSink::recv_ref());
            bind(&mut d.lsq_dcache_load_resp, &load_resp, LoadRespSink::recv_ref());
            bind(&mut d.lsq_dcache_store_resp, &store_resp, StoreRespSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &ack, AckSink::recv_ref());
            bind(&mut d.evict_notify, &evict, EvictSink::recv_ref());
            bind(&mut d.pl2_lookup, &spec, SpecRecCL::pl2_lookup_in_ref());
            bind(&mut d.pl2_resolve, &spec, SpecRecCL::pl2_resolve_in_ref());
        }
        macro_rules! ext {
            ($req:ty, $callee:ident) => {{
                let mut caller = Caller::<$req, ()>::unbound();
                bind(&mut caller, &dut, L1d::$callee());
                sim.declare_external(&caller);
                caller
            }};
        }
        let pro_in = ext!(PairedLoadPrologue, lsq_dcache_paired_prologue_ref);
        let cont_in = ext!(PairedLoadContinuation, lsq_dcache_paired_continuation_ref);
        let pl2_resp_in = ext!(L1DPL2LoadResp, l1d_pl2_load_resp_ref);
        sim.elaborate().expect("elaborate L1D rig");
        L1dRig { sim, pl2_load, paired_resp, spec, pro_in, cont_in, pl2_resp_in, cov: Cov(BTreeSet::new()) }
    }
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.sim.tick();
        }
    }
    /// One paired group: prologue at C0, continuation at C1.
    fn paired(&mut self, tid: usize, order: u64, idx: usize, addr: u64) {
        let p = PairedLoadPrologue {
            lane: 0, tid, order, idx, is_frag1: false, cflow_hint: idx,
            vaddr: addr, size: 8, use_bank_map: false,
            bank_map: DCACHE_BANK_MAP_EMPTY,
        };
        let c = self.pro_in.clone();
        self.sim.tick_with(move || c.call(p));
        let cont = PairedLoadContinuation {
            space: 0, lane: 0, tid, cflow_hint: idx, pa_valid: true,
            paddr: addr, memory_type: MEM_TYPE_CACHEABLE,
        };
        let c = self.cont_in.clone();
        self.sim.tick_with(move || c.call(cont));
        self.ticks(6);
    }
}

#[test]
fn l1d_paired_order_to_pl2_ordinary_and_keep() {
    // Ordinary form (capture refused): the §1.8 demand
    // carries the prologue order, exactly once, monotonic.
    let mut r = L1dRig::new(false);
    r.paired(5, 7, 3, 0x1_0000);
    let reqs = r.pl2_load.borrow().all();
    assert_eq!(reqs.len(), 1, "paired PL2 demand exactly once");
    assert_eq!((reqs[0].tid, reqs[0].order, reqs[0].idx), (5, 7, 3));
    r.cov.hit("paired_order_ordinary");
    {
        let spec = r.spec.borrow();
        assert_eq!(spec.offer_len, 1);
        assert_eq!(spec.offers[0].order, 7, "offer carries prologue order");
        assert_eq!(spec.resolve_len, 0, "refused capture resolves never");
    }
    r.cov.hit("offer_order");
    // PL2 response echoes exactly once to the paired lane.
    let c = r.pl2_resp_in.clone();
    r.sim.tick_with(move || {
        c.call(L1DPL2LoadResp {
            space: 0, tid: 5, idx: 3, data: 0x1234, phys_addr: 0x1_0000,
            size: 8, cflow_hint: 3, ..L1DPL2LoadResp::default()
        })
    });
    r.ticks(6);
    let resp = r.paired_resp.borrow().all();
    assert_eq!(resp.len(), 1, "paired echo exactly once");
    assert_eq!((resp[0].tid, resp[0].idx, resp[0].data), (5, 3, 0x1234));
    r.cov.hit("paired_echo_once");
    // A second paired demand keeps monotonic order.
    r.paired(5, 8, 4, 0x1_1000);
    let reqs = r.pl2_load.borrow().all();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[1].order, 8);
    assert!(reqs[1].order > reqs[0].order && reqs[0].order != 0);
    r.cov.hit("paired_order_monotonic");
    r.cov.close(&["paired_order_ordinary", "offer_order", "paired_echo_once", "paired_order_monotonic"]);

    // Speculative-keep form: offer and resolve carry the
    // order and no ordinary demand follows the keep.
    let mut r = L1dRig::new(true);
    r.paired(6, 9, 5, 0x1_2000);
    {
        let spec = r.spec.borrow();
        assert_eq!(spec.offer_len, 1);
        assert_eq!((spec.offers[0].tid, spec.offers[0].order), (6, 9));
        assert_eq!(spec.resolve_len, 1, "one resolve exactly once");
        assert!(spec.resolves[0].keep, "live miss keeps");
        assert_eq!(spec.resolves[0].order, 9, "keep carries prologue order");
    }
    assert_eq!(r.pl2_load.borrow().all().len(), 0, "keep excludes ordinary demand");
    r.cov.hit("paired_order_keep");
    r.cov.close(&["paired_order_keep"]);
}
