//! UVM-style verification of PL2 CHI issue for MakeUnique,
//! Evict and maintenance CMOs (PL2 spec 3.5, 3.8, 5.1-5.2).
//!
//! Standalone PL2 in demand-wire mode with a fake adapter
//! (directed issue forms, ack gating on the final external
//! completion, error/refusal handling, exactly-once), plus
//! the composed CPU over the CHI home model (cbo.zero full
//! overwrite, cbo.clean, cbo.flush on the wire). Coverage
//! bins are sampled from monitor-observed transfers only.

use nova::cl::bac_v2::BACV2;
use nova::cl::o3_cpu::O3Cpu;
use nova::cl::pl2_cache::{
    bind_pl2_service_sink, ExtSnoopResp, PL2AckSinkCL, PL2CacheCL, PL2ServiceSinkCL,
    PermUpgradeGrant, PermUpgradeReq, EXT_SNOOP_RESP_EMPTY,
};
use nova::cl::pl2_chi::{ChiReqOp, CohState};
use nova::cl::pl2_flit::*;
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, L1DPL2LoadReq, L1DPL2LoadResp, L1DPL2StoreReq, L1DPL2StoreResp,
    PL2MemReq, PL2RefillPush, CACHE_LINE_ZERO, CBO_CLEAN, CBO_FLUSH, CBO_INVAL,
    CBO_INVAL_DESTRUCTIVE, CBO_NONE, DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, MEM_TYPE_CACHEABLE,
    PL2_REFILL_PUSH_EMPTY, REG_CLASS_INT,
};
use nova::tb::chi_home::{bind_chi_home, ChiHomeMemCL};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};
use std::collections::BTreeSet;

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

type Dut = PL2CacheCL<8, 2, 16, 8, 4, 4, 8, 2, 4, 32, 2, 4, 1, 1, 1>;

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

sink!(
    LoadRespSink,
    L1DPL2LoadResp,
    L1DPL2LoadResp {space: 0, tid: 0,
        idx: 0,
        is_frag1: false,
        data: 0,
        fault: 0,
        cflow_hint: 0,
        phys_addr: 0,
        size: 0,
        beat_data: DCACHE_BEAT_ZERO,
        bank_map: DCACHE_BANK_MAP_EMPTY,
        use_bank_map: false,
        exok: false
    }
);
sink!(
    StoreRespSink,
    L1DPL2StoreResp,
    L1DPL2StoreResp {tid: 0,
        idx: 0,
        is_frag1: false,
        fault: 0,
        exok: false
    }
);
sink!(PushSink, PL2RefillPush, PL2_REFILL_PUSH_EMPTY);
sink!(CtrlAckSink, CacheCtrlAck, CacheCtrlAck { tag: 0 });
sink!(ExtSnoopRespSink, ExtSnoopResp, EXT_SNOOP_RESP_EMPTY);
sink!(
    PermReqSink,
    PermUpgradeReq,
    PermUpgradeReq {
        space: 0,
        line_addr: 0,
        resident_state: CohState::Invalid,
        upgrade_id: 0,
        make_unique: false
    }
);
sink!(TxnReqSink, WireTxnReq, WIRE_TXN_REQ_EMPTY);
sink!(
    LegacySink,
    PL2MemReq,
    PL2MemReq {
        space: 0,
        id: 0,
        paddr: 0,
        size: 0,
        is_write: false,
        data: CACHE_LINE_ZERO,
        memory_type: 0,
        access_class: 0,
        excl: false,
        chi_order: 0,
        chi_device: false,
        endpoint: 0
    }
);

struct Rig {
    sim: Sim,
    dut: CompHandle<Dut>,
    load_resp: CompHandle<LoadRespSink>,
    store_resp: CompHandle<StoreRespSink>,
    ctrl_ack: CompHandle<CtrlAckSink>,
    perm_req: CompHandle<PermReqSink>,
    txn_req: CompHandle<TxnReqSink>,
    legacy: CompHandle<LegacySink>,
    load_in: Caller<L1DPL2LoadReq, ()>,
    store_in: Caller<L1DPL2StoreReq, ()>,
    grant_in: Caller<PermUpgradeGrant, ()>,
    ctrl_in: Caller<CacheCtrlCmd, ()>,
    done_in: Caller<WireTxnDone, ()>,
    next_idx: usize,
    cov: Cov,
}

impl Rig {
    fn new() -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(7);
        let dut = sim.add_named("pl2", Dut::construct_demand_wire());
        let svc = sim.add_named("svc", PL2ServiceSinkCL::construct());
        bind_pl2_service_sink(&dut, &svc);
        let ack_sink = sim.add_named("ack_sink", PL2AckSinkCL::construct());
        bind(
            &mut svc.borrow_mut().perm_upgrade_grant_out,
            &ack_sink,
            PL2AckSinkCL::perm_upgrade_grant_in_ref(),
        );
        let load_resp = sim.add_named("load_resp", LoadRespSink::construct());
        let store_resp = sim.add_named("store_resp", StoreRespSink::construct());
        let push = sim.add_named("push", PushSink::construct());
        let ctrl_ack = sim.add_named("ctrl_ack", CtrlAckSink::construct());
        let ext_resp = sim.add_named("ext_resp", ExtSnoopRespSink::construct());
        let perm_req = sim.add_named("perm_req", PermReqSink::construct());
        let txn_req = sim.add_named("txn_req", TxnReqSink::construct());
        let legacy = sim.add_named("legacy", LegacySink::construct());
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.l1d_pl2_load_resp, &load_resp, LoadRespSink::recv_ref());
            bind(
                &mut d.l1d_pl2_store_resp,
                &store_resp,
                StoreRespSink::recv_ref(),
            );
            bind(&mut d.pl2_refill_push, &push, PushSink::recv_ref());
            bind(&mut d.pl2_mem_req, &legacy, LegacySink::recv_ref());
            bind(&mut d.chi_txn_req, &txn_req, TxnReqSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &ctrl_ack, CtrlAckSink::recv_ref());
            bind(
                &mut d.ext_snoop_resp,
                &ext_resp,
                ExtSnoopRespSink::recv_ref(),
            );
            bind(&mut d.perm_upgrade_req, &perm_req, PermReqSink::recv_ref());
        }
        macro_rules! ext {
            ($ty:ty, $callee:expr) => {{
                let mut caller = Caller::<$ty, ()>::unbound();
                bind(&mut caller, &dut, $callee);
                sim.declare_external(&caller);
                caller
            }};
        }
        let load_in = ext!(L1DPL2LoadReq, Dut::l1d_pl2_load_req_ref());
        let store_in = ext!(L1DPL2StoreReq, Dut::l1d_pl2_store_req_ref());
        let grant_in = ext!(PermUpgradeGrant, Dut::perm_upgrade_grant_ref());
        let ctrl_in = ext!(CacheCtrlCmd, Dut::cache_ctrl_cmd_ref());
        let done_in = ext!(WireTxnDone, Dut::chi_txn_done_ref());
        sim.elaborate().expect("elaborate demand-wire PL2");
        Rig {
            sim,
            dut,
            load_resp,
            store_resp,
            ctrl_ack,
            perm_req,
            txn_req,
            legacy,
            load_in,
            store_in,
            grant_in,
            ctrl_in,
            done_in,
            next_idx: 1,
            cov: Cov(BTreeSet::new()),
        }
    }

    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.sim.tick();
        }
    }
    fn state(&self, line: u64) -> CohState {
        self.dut.borrow().peek_coh_state(line)
    }
    fn reqs(&self) -> Vec<WireTxnReq> {
        self.txn_req.borrow().all()
    }
    fn ops(&self) -> Vec<ChiReqOp> {
        self.reqs().into_iter().map(|r| r.op).collect()
    }
    fn wait_req(&mut self, n: usize) -> WireTxnReq {
        for _ in 0..400 {
            let reqs = self.reqs();
            if reqs.len() > n {
                let req = reqs[n];
                assert!(req.owner_valid, "demand owner identity present");
                return req;
            }
            self.sim.tick();
        }
        panic!("demand request {n} timeout, have {:?}", self.reqs());
    }
    fn complete(&mut self, req: WireTxnReq, state: CohState, err: RespErr, data: [u8; 64]) {
        let c = self.done_in.clone();
        self.sim.tick_with(|| {
            c.call(WireTxnDone {
                space: 0,
                txn_id: 0,
                upgrade_id: 0,
                owner_id: req.owner_id,
                owner_valid: true,
                op: req.op,
                line_addr: req.line_addr,
                size: req.size,
                state,
                dirty_transfer: matches!(state, CohState::SharedDirty | CohState::UniqueDirty),
                resp_err: err,
                data_valid: matches!(
                    req.op,
                    ChiReqOp::ReadClean | ChiReqOp::ReadUnique | ChiReqOp::ReadNoSnp
                ),
                line_data: data,
                dbid_valid: false,
                dbid: 0,
                read_receipt: false,
            })
        });
        self.ticks(2);
    }
    fn load(&mut self, addr: u64) -> usize {
        let idx = self.next_idx;
        self.next_idx += 1;
        let c = self.load_in.clone();
        self.sim.tick_with(|| {
            c.call(L1DPL2LoadReq {space: 0, tid: 0, order: 0,
                phys_addr: addr,
                size: 8,
                idx,
                is_frag1: false,
                memory_type: MEM_TYPE_CACHEABLE,
                want_refill: false,
                cflow_hint: 0,
                bank_map: DCACHE_BANK_MAP_EMPTY,
                use_bank_map: false,
                excl: false,
            })
        });
        idx
    }
    fn wait_load(&mut self, idx: usize) -> L1DPL2LoadResp {
        for _ in 0..400 {
            let found = self
                .load_resp
                .borrow()
                .all()
                .into_iter()
                .find(|r| r.idx == idx);
            if let Some(r) = found {
                self.ticks(2);
                return r;
            }
            self.sim.tick();
        }
        panic!("load {idx} timeout");
    }
    fn drain(&mut self, line: u64, mask: u64, byte: u8) {
        let c = self.store_in.clone();
        self.sim.tick_with(|| {
            c.call(L1DPL2StoreReq {
                phys_addr: line,
                size: 64,
                data: 0,
                cbo_type: CBO_NONE,
                idx: 0,
                is_frag1: false,
                memory_type: MEM_TYPE_CACHEABLE,
                line_data: [byte; 64],
                line_mask: mask,
                ..L1DPL2StoreReq::default()
            })
        });
        self.ticks(4);
    }
    fn fill(&mut self, line: u64, state: CohState, byte: u8) {
        let n = self.reqs().len();
        let idx = self.load(line);
        let req = self.wait_req(n);
        assert_eq!((req.op, req.line_addr), (ChiReqOp::ReadClean, line));
        self.complete(req, state, RespErr::Ok, [byte; 64]);
        let resp = self.wait_load(idx);
        assert_eq!(resp.fault, 0);
    }
    fn ctrl(&mut self, op: u8, line: u64, tag: u16) {
        let c = self.ctrl_in.clone();
        self.sim.tick_with(|| {
            c.call(CacheCtrlCmd {
                space: 0,
                op,
                line_addr: line,
                tag,
            })
        });
    }
    fn acks(&self) -> Vec<u16> {
        self.ctrl_ack.borrow().all().into_iter().map(|a| a.tag).collect()
    }
    fn wait_ack(&mut self, tag: u16) {
        for _ in 0..400 {
            if self.acks().contains(&tag) {
                return;
            }
            self.sim.tick();
        }
        panic!("ack {tag:#x} timeout, have {:?}", self.acks());
    }
    fn store_cbo(&mut self, op: u8, line: u64) -> usize {
        let idx = self.next_idx;
        self.next_idx += 1;
        let c = self.store_in.clone();
        self.sim.tick_with(|| {
            c.call(L1DPL2StoreReq {
                phys_addr: line,
                size: 64,
                data: 0,
                cbo_type: op,
                idx,
                is_frag1: false,
                memory_type: MEM_TYPE_CACHEABLE,
                line_data: CACHE_LINE_ZERO,
                line_mask: 0,
                ..L1DPL2StoreReq::default()
            })
        });
        idx
    }
    fn wait_store(&mut self, idx: usize) -> L1DPL2StoreResp {
        for _ in 0..400 {
            let found = self
                .store_resp
                .borrow()
                .all()
                .into_iter()
                .find(|r| r.idx == idx);
            if let Some(r) = found {
                self.ticks(2);
                return r;
            }
            self.sim.tick();
        }
        panic!("store {idx} timeout");
    }
    fn perm_reqs(&self, line: u64) -> Vec<PermUpgradeReq> {
        self.perm_req
            .borrow()
            .all()
            .into_iter()
            .filter(|r| r.line_addr == line)
            .collect()
    }
    fn wait_perm(&mut self, line: u64) -> PermUpgradeReq {
        for _ in 0..400 {
            let reqs = self.perm_reqs(line);
            if !reqs.is_empty() {
                return reqs[reqs.len() - 1];
            }
            self.sim.tick();
        }
        panic!("perm req {line:#x} timeout");
    }
    fn grant(&mut self, req: PermUpgradeReq, state: CohState) {
        let c = self.grant_in.clone();
        self.sim.tick_with(|| {
            c.call(PermUpgradeGrant {
                space: 0,
                line_addr: req.line_addr,
                granted_state: state,
                upgrade_id: req.upgrade_id,
            })
        });
        self.ticks(4);
    }
}

#[test]
fn make_unique_full_overwrite_miss_shared_and_refusals() {
    let mut h = Rig::new();

    // Full-overwrite miss: MakeUnique (unique without data),
    // no install before the returned state grants Unique.
    let n = h.reqs().len();
    h.drain(0x1000, u64::MAX, 0xA5);
    let req = h.wait_req(n);
    assert_eq!((req.op, req.line_addr, req.size), (ChiReqOp::MakeUnique, 0x1000, 64));
    h.ticks(10);
    assert_eq!(h.state(0x1000), CohState::Invalid, "no fabricated grant");
    h.complete(req, CohState::UniqueClean, RespErr::Ok, CACHE_LINE_ZERO);
    h.ticks(10);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);
    let idx = h.load(0x1000);
    assert_eq!(h.wait_load(idx).data & 0xFF, 0xA5, "held payload installed");
    assert_eq!(h.ops().iter().filter(|op| **op == ChiReqOp::MakeUnique).count(), 1);
    h.cov.hit("makeunique_miss");

    // Partial-overwrite miss keeps ReadUnique (data needed).
    let n = h.reqs().len();
    h.drain(0x2000, 1, 0xB1);
    let req = h.wait_req(n);
    assert_eq!(req.op, ChiReqOp::ReadUnique);
    h.complete(req, CohState::UniqueClean, RespErr::Ok, [0x20; 64]);
    h.ticks(10);
    assert_eq!(h.state(0x2000), CohState::UniqueDirty);
    h.cov.hit("readunique_partial");

    // Full overwrite of a Shared resident presents the
    // MakeUnique form of the permission seam; a partial
    // write presents CleanUnique.
    h.fill(0x3000, CohState::SharedClean, 0x30);
    h.drain(0x3000, u64::MAX, 0xC3);
    let preq = h.wait_perm(0x3000);
    assert!(preq.make_unique, "full overwrite selects MakeUnique: {preq:?}");
    assert_eq!(preq.resident_state, CohState::SharedClean);
    h.grant(preq, CohState::UniqueClean);
    h.ticks(10);
    assert_eq!(h.state(0x3000), CohState::UniqueDirty);
    let idx = h.load(0x3000);
    assert_eq!(h.wait_load(idx).data & 0xFF, 0xC3);
    h.cov.hit("makeunique_shared");

    h.fill(0x4000, CohState::SharedClean, 0x40);
    h.drain(0x4000, 1, 0xC4);
    let preq = h.wait_perm(0x4000);
    assert!(!preq.make_unique, "partial write keeps CleanUnique: {preq:?}");
    h.grant(preq, CohState::UniqueClean);
    h.ticks(10);
    assert_eq!(h.state(0x4000), CohState::UniqueDirty);
    h.cov.hit("cleanunique_partial");

    // Error completion: no install, exactly once.
    let n = h.reqs().len();
    h.drain(0x5000, u64::MAX, 0xD5);
    let req = h.wait_req(n);
    assert_eq!(req.op, ChiReqOp::MakeUnique);
    h.complete(req, CohState::Invalid, RespErr::NonDataError, CACHE_LINE_ZERO);
    h.ticks(20);
    assert_eq!(h.state(0x5000), CohState::Invalid, "error installs nothing");
    assert_eq!(h.reqs().len(), n + 1, "exactly one issue");
    h.cov.hit("makeunique_error");

    // Shared return: held bytes preserved as SharedDirty,
    // never a fabricated Unique.
    let n = h.reqs().len();
    h.drain(0x6000, u64::MAX, 0xD6);
    let req = h.wait_req(n);
    assert_eq!(req.op, ChiReqOp::MakeUnique);
    h.complete(req, CohState::SharedClean, RespErr::Ok, CACHE_LINE_ZERO);
    h.ticks(10);
    assert_eq!(h.state(0x6000), CohState::SharedDirty);
    let idx = h.load(0x6000);
    assert_eq!(h.wait_load(idx).data & 0xFF, 0xD6);
    h.cov.hit("makeunique_shared_return");

    assert_eq!(h.legacy.borrow().all().len(), 0);
    h.cov.close(&[
        "makeunique_miss",
        "readunique_partial",
        "makeunique_shared",
        "cleanunique_partial",
        "makeunique_error",
        "makeunique_shared_return",
    ]);
}

#[test]
fn cmo_maintenance_forms_ack_gating_and_errors() {
    let mut h = Rig::new();

    // Absent CLEAN: CleanShared issues (absent copy does not
    // suppress it), ack gated on its completion.
    let n = h.reqs().len();
    h.ctrl(CBO_CLEAN, 0x1000, 0x11);
    let req = h.wait_req(n);
    assert_eq!((req.op, req.line_addr), (ChiReqOp::CleanShared, 0x1000));
    h.ticks(10);
    assert!(h.acks().is_empty(), "ack waits for CMO completion");
    h.complete(req, CohState::SharedClean, RespErr::Ok, CACHE_LINE_ZERO);
    h.wait_ack(0x11);
    assert_eq!(h.state(0x1000), CohState::Invalid, "no copy fabricated");
    h.cov.hit("cmo_absent_clean");

    // Absent FLUSH on the store channel: CleanInvalid, store
    // response gated on completion.
    let n = h.reqs().len();
    let idx = h.store_cbo(CBO_FLUSH, 0x2000);
    let req = h.wait_req(n);
    assert_eq!((req.op, req.line_addr), (ChiReqOp::CleanInvalid, 0x2000));
    h.complete(req, CohState::Invalid, RespErr::Ok, CACHE_LINE_ZERO);
    assert_eq!(h.wait_store(idx).fault, 0);
    h.cov.hit("cmo_absent_flush");

    // Clean resident FLUSH: CleanInvalid directly, no copyback.
    h.fill(0x3000, CohState::UniqueClean, 0x30);
    let n = h.reqs().len();
    h.ctrl(CBO_FLUSH, 0x3000, 0x12);
    let req = h.wait_req(n);
    assert_eq!(req.op, ChiReqOp::CleanInvalid);
    h.complete(req, CohState::Invalid, RespErr::Ok, CACHE_LINE_ZERO);
    h.wait_ack(0x12);
    assert_eq!(h.state(0x3000), CohState::Invalid);
    h.cov.hit("cmo_clean_flush");

    // Dirty CLEAN: WriteCleanFull first, CleanShared follows
    // from the same record, ack after the CMO, copy retained
    // at the returned Shared state.
    h.fill(0x4000, CohState::UniqueClean, 0x40);
    h.drain(0x4000, 1, 0xD4);
    assert_eq!(h.state(0x4000), CohState::UniqueDirty);
    let n = h.reqs().len();
    h.ctrl(CBO_CLEAN, 0x4000, 0x13);
    let req = h.wait_req(n);
    assert_eq!((req.op, req.data[0]), (ChiReqOp::WriteCleanFull, 0xD4));
    h.complete(req, CohState::UniqueClean, RespErr::Ok, CACHE_LINE_ZERO);
    let req = h.wait_req(n + 1);
    assert_eq!(req.op, ChiReqOp::CleanShared, "CMO follows local copyback");
    h.ticks(10);
    assert!(!h.acks().contains(&0x13), "ack waits for the CMO");
    h.complete(req, CohState::SharedClean, RespErr::Ok, CACHE_LINE_ZERO);
    h.wait_ack(0x13);
    assert_eq!(h.state(0x4000), CohState::SharedClean);
    h.cov.hit("cmo_dirty_clean");

    // Dirty FLUSH: WriteBackFull then CleanInvalid.
    h.fill(0x5000, CohState::UniqueClean, 0x50);
    h.drain(0x5000, 1, 0xD5);
    let n = h.reqs().len();
    h.ctrl(CBO_FLUSH, 0x5000, 0x14);
    let req = h.wait_req(n);
    assert_eq!((req.op, req.data[0]), (ChiReqOp::WriteBackFull, 0xD5));
    h.complete(req, CohState::Invalid, RespErr::Ok, CACHE_LINE_ZERO);
    let req = h.wait_req(n + 1);
    assert_eq!(req.op, ChiReqOp::CleanInvalid);
    h.complete(req, CohState::Invalid, RespErr::Ok, CACHE_LINE_ZERO);
    h.wait_ack(0x14);
    assert_eq!(h.state(0x5000), CohState::Invalid);
    h.cov.hit("cmo_dirty_flush");

    // Plain INVAL on a dirty line: flush semantics, never
    // MakeInvalid.
    h.fill(0x6000, CohState::UniqueClean, 0x60);
    h.drain(0x6000, 1, 0xD6);
    let n = h.reqs().len();
    h.ctrl(CBO_INVAL, 0x6000, 0x15);
    let req = h.wait_req(n);
    assert_eq!(req.op, ChiReqOp::WriteBackFull);
    h.complete(req, CohState::Invalid, RespErr::Ok, CACHE_LINE_ZERO);
    let req = h.wait_req(n + 1);
    assert_eq!(req.op, ChiReqOp::CleanInvalid);
    h.complete(req, CohState::Invalid, RespErr::Ok, CACHE_LINE_ZERO);
    h.wait_ack(0x15);
    assert_eq!(h.state(0x6000), CohState::Invalid);
    h.cov.hit("cmo_inval_flush_semantics");

    // Destructive INVAL: MakeInvalid only, dirty copy
    // discarded with no copyback data phase.
    h.fill(0x7000, CohState::UniqueClean, 0x70);
    h.drain(0x7000, 1, 0xD7);
    assert_eq!(h.state(0x7000), CohState::UniqueDirty);
    let n = h.reqs().len();
    h.ctrl(CBO_INVAL_DESTRUCTIVE, 0x7000, 0x16);
    let req = h.wait_req(n);
    assert_eq!((req.op, req.line_addr), (ChiReqOp::MakeInvalid, 0x7000));
    h.complete(req, CohState::Invalid, RespErr::Ok, CACHE_LINE_ZERO);
    h.wait_ack(0x16);
    h.ticks(10);
    assert_eq!(h.reqs().len(), n + 1, "no copyback for destructive inval");
    assert_eq!(h.state(0x7000), CohState::Invalid);
    h.cov.hit("cmo_makeinvalid");

    // CMO error: ack still releases exactly once; a
    // store-channel maintenance faults its response.
    let n = h.reqs().len();
    h.ctrl(CBO_CLEAN, 0x8000, 0x17);
    let req = h.wait_req(n);
    assert_eq!(req.op, ChiReqOp::CleanShared);
    h.complete(req, CohState::Invalid, RespErr::NonDataError, CACHE_LINE_ZERO);
    h.wait_ack(0x17);
    assert_eq!(h.acks().iter().filter(|t| **t == 0x17).count(), 1);
    h.cov.hit("cmo_error_ack");

    let n = h.reqs().len();
    let idx = h.store_cbo(CBO_FLUSH, 0x9000);
    let req = h.wait_req(n);
    assert_eq!(req.op, ChiReqOp::CleanInvalid);
    h.complete(req, CohState::Invalid, RespErr::NonDataError, CACHE_LINE_ZERO);
    assert_eq!(h.wait_store(idx).fault, 1, "CMO error faults the store response");
    h.cov.hit("cmo_error_fault");

    // Failed copyback suppresses the CMO: no CleanShared
    // after a faulted WriteCleanFull, dirty restored.
    h.fill(0xA000, CohState::UniqueClean, 0xA0);
    h.drain(0xA000, 1, 0xDA);
    let n = h.reqs().len();
    h.ctrl(CBO_CLEAN, 0xA000, 0x18);
    let req = h.wait_req(n);
    assert_eq!(req.op, ChiReqOp::WriteCleanFull);
    h.complete(req, CohState::Invalid, RespErr::NonDataError, CACHE_LINE_ZERO);
    h.wait_ack(0x18);
    h.ticks(20);
    assert_eq!(h.reqs().len(), n + 1, "no CMO after failed copyback");
    assert_eq!(h.state(0xA000), CohState::UniqueDirty);
    h.cov.hit("cmo_suppressed_on_copyback_error");

    assert_eq!(h.legacy.borrow().all().len(), 0);
    h.cov.close(&[
        "cmo_absent_clean",
        "cmo_absent_flush",
        "cmo_clean_flush",
        "cmo_dirty_clean",
        "cmo_dirty_flush",
        "cmo_inval_flush_semantics",
        "cmo_makeinvalid",
        "cmo_error_ack",
        "cmo_error_fault",
        "cmo_suppressed_on_copyback_error",
    ]);
}

#[test]
fn evict_clean_victim_drop() {
    let mut h = Rig::new();
    // Same set (8 sets): 0x0000, 0x0200, 0x0400.
    h.fill(0x0000, CohState::UniqueClean, 0x10);
    h.fill(0x0200, CohState::SharedClean, 0x20);

    // Third line into the set: the clean victim (UniqueClean
    // or SharedClean) leaves with exactly one Evict; the
    // install and load complete without waiting for it.
    let n = h.reqs().len();
    let idx = h.load(0x0400);
    let fill = h.wait_req(n);
    assert_eq!((fill.op, fill.line_addr), (ChiReqOp::ReadClean, 0x0400));
    h.complete(fill, CohState::UniqueClean, RespErr::Ok, [0x40; 64]);
    let evict = h.wait_req(n + 1);
    assert_eq!(evict.op, ChiReqOp::Evict, "clean victim drop: {evict:?}");
    assert!(evict.line_addr == 0x0000 || evict.line_addr == 0x0200);
    assert_ne!(evict.owner_id, fill.owner_id, "distinct identities");
    let resp = h.wait_load(idx);
    assert_eq!(resp.fault, 0);
    assert_eq!(h.state(0x0400), CohState::UniqueClean);
    assert_eq!(h.state(evict.line_addr), CohState::Invalid);
    h.complete(evict, CohState::Invalid, RespErr::Ok, CACHE_LINE_ZERO);
    h.ticks(20);
    assert_eq!(
        h.ops().iter().filter(|op| **op == ChiReqOp::Evict).count(),
        1,
        "exactly one Evict"
    );
    h.cov.hit("evict_clean_victim");

    // Dirty victims still copy back, never Evict.
    let other = if evict.line_addr == 0x0000 { 0x0200 } else { 0x0000 };
    h.drain(other, 1, 0xDD);
    h.ticks(20);
    if h.state(other) == CohState::SharedClean {
        // The surviving victim is the SharedClean copy: its
        // write upgrades before it can dirty.
        let preq = h.wait_perm(other);
        h.grant(preq, CohState::UniqueClean);
        h.ticks(20);
    }
    assert_eq!(h.state(other), CohState::UniqueDirty);
    h.drain(0x0400, 1, 0xDE);
    h.ticks(20);
    assert_eq!(h.state(0x0400), CohState::UniqueDirty);
    let n = h.reqs().len();
    let idx = h.load(0x0600);
    let fill = h.wait_req(n);
    assert_eq!(fill.op, ChiReqOp::ReadClean);
    h.complete(fill, CohState::UniqueClean, RespErr::Ok, [0x60; 64]);
    let wb = h.wait_req(n + 1);
    assert_eq!(wb.op, ChiReqOp::WriteBackFull, "dirty victim copyback: {wb:?}");
    h.complete(wb, CohState::Invalid, RespErr::Ok, CACHE_LINE_ZERO);
    assert_eq!(h.wait_load(idx).fault, 0);
    h.cov.hit("dirty_victim_writeback");

    assert_eq!(h.legacy.borrow().all().len(), 0);
    h.cov.close(&["evict_clean_victim", "dirty_victim_writeback"]);
}

#[test]
fn composed_cpu_makeunique_and_cmo_on_wire() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let mut cov = Cov(BTreeSet::new());
            let mut sim = Sim::new();
            sim.set_sched_seed(42);
            let cpu: O3Cpu<1, 32, 16, 16> = O3Cpu::build(&mut sim, "cpu", 1, false);
            let mut home_init = ChiHomeMemCL::construct();
            // Allocating reads return SharedClean, so the
            // data line is a Shared resident when cbo.zero
            // overwrites it in full: the upgrade must take
            // the MakeUnique form on TXREQ.
            home_init.read_resp = 0b001;
            // lui x3,2 (0x2000); ld x4,0(x3); cbo.zero 0(x3);
            // ld x4,0(x3); cbo.clean 0(x3); cbo.flush 0(x3);
            // ld x5,0(x3); jal x0,0. CBO funct12: zero=4,
            // clean=1, flush=2; rs1=x3, funct3=2, rd=0,
            // opcode=0x0f.
            let cbo = |funct12: u32| (funct12 << 20) | (3 << 15) | (2 << 12) | 0x0f;
            home_init.write_word(0x1000, 0x0000_21b7);
            home_init.write_word(0x1004, 0x0001_a203);
            home_init.write_word(0x1008, cbo(4));
            home_init.write_word(0x100c, 0x0001_a203);
            home_init.write_word(0x1010, cbo(1));
            home_init.write_word(0x1014, cbo(2));
            home_init.write_word(0x1018, 0x0001_a283);
            home_init.write_word(0x101c, 0x0000_006f);
            for i in 8..32 {
                home_init.write_word(0x1000 + i * 4, 0x0000_0013);
            }
            home_init.write_u64(0x2000, 0xDEAD_BEEF);
            let home = sim.add_named("home", home_init);
            bind_chi_home(&cpu.snoop_port, &home);
            let mut set_pc: Caller<(usize, u64), ()> = Caller::unbound();
            bind(&mut set_pc, &cpu.core.frontend.bac, BACV2::<1>::set_pc_ref());
            sim.declare_external(&set_pc);
            sim.elaborate().expect("elaborate composed cpu + home");

            let sp = set_pc.clone();
            sim.tick_with(|| sp.call((0, 0x1000)));
            for _ in 0..600 {
                sim.tick();
            }
            let (x4, x5) = {
                let rm = cpu.core.control.rename_map.borrow();
                let prf = cpu.core.iew.prf.borrow();
                (
                    prf.read_reg(0, rm.state_arch_map[0][REG_CLASS_INT][4]),
                    prf.read_reg(0, rm.state_arch_map[0][REG_CLASS_INT][5]),
                )
            };
            assert_eq!(x4, 0, "cbo.zero full overwrite reads zero");
            assert_eq!(x5, 0, "reload after cbo.flush reads cleaned zero");
            let reqs = home.borrow().req_flits();
            let has = |op: ChiReqOp| {
                reqs.iter().any(|r| r.op() == Some(op) && r.addr == 0x2000)
            };
            assert!(has(ChiReqOp::MakeUnique), "cbo.zero MakeUnique: {reqs:?}");
            assert!(has(ChiReqOp::CleanShared), "cbo.clean CleanShared: {reqs:?}");
            assert!(has(ChiReqOp::CleanInvalid), "cbo.flush CleanInvalid: {reqs:?}");
            assert_eq!(
                cpu.pl2_legacy_mem_sink.borrow().state_req_count,
                0,
                "legacy port silent in composition"
            );
            cov.hit("composed_makeunique_cmo");
            cov.close(&["composed_makeunique_cmo"]);
        })
        .expect("spawn");
    handle.join().expect("thread panicked");
}
