//! UVM-style verification of PL2 demand miss / writeback /
//! NC migration to the CHI wire (PL2 spec 3.9, 5.1-5.2,
//! 6.1-6.3).
//!
//! Three benches: the wire adapter driven as the peer home
//! would (exact NoSnp forms, shape refusals, out-of-span beat
//! refusal, owner-identity echo); standalone PL2 in demand-
//! wire mode with a fake adapter (MSHR-correlated fill
//! install from the returned Resp state, exactly-once under
//! duplicate completion, fill error/Invalid fault with no
//! install, victim WriteBackFull before the refill,
//! retained-clean WriteCleanFull success and error dirty
//! restoration, NC exact/partitioned/device/exclusive
//! transfers); and the composed CPU, where the CHI wire is
//! the sole external memory interface and the legacy sink
//! count stays zero. Coverage bins are sampled from
//! monitor-observed transfers only.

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
    PL2MemReq, PL2RefillPush, CACHE_LINE_ZERO, CBO_CLEAN, CBO_NONE, DCACHE_BANK_MAP_EMPTY,
    DCACHE_BEAT_ZERO, MEM_TYPE_CACHEABLE, MEM_TYPE_IO, MEM_TYPE_NC, PL2_REFILL_PUSH_EMPTY,
    REG_CLASS_INT,
};
use nova::tb::chi_home::{bind_chi_home, ChiHomeMemCL};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};
use std::collections::BTreeSet;

const LOCAL: u16 = 3;
const HOME: u16 = 64;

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

fn txn(op: ChiReqOp, addr: u64) -> WireTxnReq {
    WireTxnReq {
        space: 0,
        op,
        line_addr: addr,
        data: [0; 64],
        exp_comp_ack: false,
        qos: 0,
        upgrade_id: 0,
        owner_id: 0,
        owner_valid: false,
        size: 64,
        order: 0,
        mem_attr: 0,
        excl: false,
        tgt_node: 0,
        tgt_valid: false,
    }
}

fn rsp_err(op: ChiRspOp, txn_id: u16, resp: u8, err: RespErr, dbid: u16) -> u64 {
    RspFlit {
        qos: 0,
        tgt_node: LOCAL,
        src_node: HOME,
        txn_id,
        op,
        resp,
        resp_err: err,
        dbid,
        pcrd_type: 0,
    }
    .encode()
    .unwrap()
}

fn dat_beat(
    txn_id: u16,
    resp: u8,
    err: RespErr,
    data_id: u8,
    line: &[u8; 64],
    beat: usize,
) -> [u64; 6] {
    let mut data = [0u64; 4];
    for wi in 0..4 {
        let off = beat * 32 + wi * 8;
        data[wi] = u64::from_le_bytes(line[off..off + 8].try_into().unwrap());
    }
    DatFlit {
        qos: 0,
        tgt_node: LOCAL,
        src_node: HOME,
        txn_id,
        op: ChiDatOp::CompData,
        resp,
        resp_err: err,
        dbid: 0x20,
        data_id,
        be: u32::MAX,
        data,
    }
    .encode()
    .unwrap()
}

// ------------------------------------------------------------------
// Wire adapter: exact NoSnp forms (6.1-6.3)
// ------------------------------------------------------------------

#[test]
fn wire_nc_exact_forms_and_refusals() {
    let mut cov = Cov(BTreeSet::new());
    let mut w = ChiSnoopWire::new(LOCAL, HOME, 4);
    w.activate().unwrap();

    // Malformed shapes refuse as BadFlit, no identity spent:
    // non-power-of-two size, WriteNoSnpFull not a full line,
    // NC attributes beyond Device, span crossing a line.
    let mut bad = txn(ChiReqOp::ReadNoSnp, 0x3000);
    bad.size = 3;
    assert_eq!(w.issue_txn(bad), Err(WireError::BadFlit));
    let mut bad = txn(ChiReqOp::WriteNoSnpFull, 0x3000);
    bad.size = 32;
    assert_eq!(w.issue_txn(bad), Err(WireError::BadFlit));
    let mut bad = txn(ChiReqOp::ReadNoSnp, 0x3000);
    bad.size = 4;
    bad.mem_attr = 0b10000;
    assert_eq!(w.issue_txn(bad), Err(WireError::BadFlit));
    let mut bad = txn(ChiReqOp::ReadNoSnp, 0x303c);
    bad.size = 8;
    assert_eq!(w.issue_txn(bad), Err(WireError::BadFlit));
    assert_eq!(w.live_txns(), 0);
    cov.hit("nc_shape_refused");

    // Exact device exclusive read: address, Size, Order,
    // MemAttr Device and Excl ride the flit; the completion
    // echoes the owner identity and presents span-relative
    // data with the ExOk verdict.
    let mut req = txn(ChiReqOp::ReadNoSnp, 0x3004);
    req.size = 4;
    req.order = 0b11;
    req.mem_attr = MEM_ATTR_DEVICE;
    req.excl = true;
    req.owner_id = 7;
    req.owner_valid = true;
    let id = w.issue_txn(req).expect("issue");
    let flit = ReqFlit::decode(w.pop_tx_req().unwrap()).unwrap();
    assert_eq!(flit.opcode, 0x04, "ReadNoSnp opcode");
    assert_eq!(flit.addr, 0x3004);
    assert_eq!(flit.size, 2, "4-byte exact size");
    assert_eq!(flit.order, 0b11, "endpoint order");
    assert_eq!(flit.mem_attr, MEM_ATTR_DEVICE);
    assert!(flit.excl);
    assert!(!flit.exp_comp_ack);
    cov.hit("readnosnp_exact_flit");

    // A beat outside the exact span widens the transfer and
    // is refused; the transaction is retained.
    let mut line = [0u8; 64];
    line[4..8].copy_from_slice(&0x1122_3344u32.to_le_bytes());
    assert_eq!(
        w.rx_dat(dat_beat(id, 0, RespErr::ExOk, 0b10, &line, 1)),
        Err(WireError::ProtocolError)
    );
    assert_eq!(w.live_txns(), 1);
    cov.hit("out_of_span_beat_refused");

    w.rx_dat(dat_beat(id, 0, RespErr::ExOk, 0b00, &line, 0))
        .unwrap();
    let done = w.pop_completion().expect("completion");
    assert_eq!((done.owner_id, done.owner_valid), (7, true));
    assert_eq!(
        (done.op, done.line_addr, done.size),
        (ChiReqOp::ReadNoSnp, 0x3004, 4)
    );
    assert_eq!(done.resp_err, RespErr::ExOk);
    assert_eq!(&done.line_data[0..4], &[0x44, 0x33, 0x22, 0x11]);
    assert!(w.pop_completion().is_none(), "exactly once");
    cov.hit("readnosnp_exok_owner_echo");

    // Exact partial write: DBID phase drives one
    // NonCopyBackWrData beat with exact byte enables and the
    // span payload in its line lanes; Comp carries ExOk.
    let mut req = txn(ChiReqOp::WriteNoSnpPtl, 0x3004);
    req.size = 4;
    req.order = 0b11;
    req.mem_attr = MEM_ATTR_DEVICE;
    req.excl = true;
    req.owner_id = 8;
    req.owner_valid = true;
    req.data[0..4].copy_from_slice(&0xAABB_CCDDu32.to_le_bytes());
    let id = w.issue_txn(req).expect("issue");
    let flit = ReqFlit::decode(w.pop_tx_req().unwrap()).unwrap();
    assert_eq!(flit.opcode, 0x1C, "WriteNoSnpPtl opcode");
    assert_eq!((flit.addr, flit.size, flit.order), (0x3004, 2, 0b11));
    w.rx_rsp(rsp_err(ChiRspOp::DBIDRespOrd, id, 0, RespErr::Ok, 0x55))
        .unwrap();
    let beat = DatFlit::decode(w.pop_tx_dat().expect("write beat")).unwrap();
    assert_eq!(beat.op, ChiDatOp::NonCopyBackWrData);
    assert_eq!(beat.txn_id, 0x55, "data phase to DBID");
    assert_eq!(beat.be, 0b1111 << 4, "exact byte enables");
    assert_eq!(beat.data[0], 0xAABB_CCDD_0000_0000);
    assert!(w.pop_tx_dat().is_none(), "one touched beat only");
    w.rx_rsp(rsp_err(ChiRspOp::Comp, id, 0, RespErr::ExOk, 0x55))
        .unwrap();
    let done = w.pop_completion().expect("completion");
    assert_eq!((done.owner_id, done.resp_err), (8, RespErr::ExOk));
    cov.hit("writenosnp_ptl_exact_be");

    // Full-line NC write and a faulted NC read.
    let mut req = txn(ChiReqOp::WriteNoSnpFull, 0x4000);
    req.owner_id = 9;
    req.owner_valid = true;
    req.data = [0x5A; 64];
    let id = w.issue_txn(req).expect("issue");
    let flit = ReqFlit::decode(w.pop_tx_req().unwrap()).unwrap();
    assert_eq!(flit.opcode, 0x1D, "WriteNoSnpFull opcode");
    assert_eq!(flit.size, 6);
    w.rx_rsp(rsp_err(ChiRspOp::DBIDResp, id, 0, RespErr::Ok, 0x56))
        .unwrap();
    assert!(w.pop_tx_dat().is_some());
    assert!(w.pop_tx_dat().is_some());
    w.rx_rsp(rsp_err(ChiRspOp::Comp, id, 0, RespErr::NonDataError, 0x56))
        .unwrap();
    let done = w.pop_completion().expect("completion");
    assert_eq!(done.resp_err, RespErr::NonDataError);
    cov.hit("writenosnp_full_error");

    cov.close(&[
        "nc_shape_refused",
        "readnosnp_exact_flit",
        "out_of_span_beat_refused",
        "readnosnp_exok_owner_echo",
        "writenosnp_ptl_exact_be",
        "writenosnp_full_error",
    ]);
}

// ------------------------------------------------------------------
// Standalone PL2 in demand-wire mode, fake adapter
// ------------------------------------------------------------------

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
    L1DPL2LoadResp { space: 0,tid: 0,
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
        sim.set_sched_seed(5);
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
            bind(
                &mut d.l1d_pl2_load_resp,
                &load_resp,
                LoadRespSink::recv_ref(),
            );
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
    fn legacy_count(&self) -> usize {
        self.legacy.borrow().all().len()
    }
    fn reqs(&self) -> Vec<WireTxnReq> {
        self.txn_req.borrow().all()
    }
    /// Wait for the (n+1)-th demand request; scoreboard its
    /// owner identity.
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
    fn load(&mut self, addr: u64, size: u8, memory_type: u8, excl: bool) -> usize {
        let idx = self.next_idx;
        self.next_idx += 1;
        let c = self.load_in.clone();
        self.sim.tick_with(|| {
            c.call(L1DPL2LoadReq { space: 0,tid: 0, order: 0,
                phys_addr: addr,
                size,
                idx,
                is_frag1: false,
                memory_type,
                want_refill: false,
                cflow_hint: 0,
                bank_map: DCACHE_BANK_MAP_EMPTY,
                use_bank_map: false,
                excl,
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
    fn drain_byte(&mut self, addr: u64, val: u8) {
        let c = self.store_in.clone();
        let mut line_data = CACHE_LINE_ZERO;
        line_data[(addr & 63) as usize] = val;
        self.sim.tick_with(|| {
            c.call(L1DPL2StoreReq {
                space: 0,
                phys_addr: addr & !63,
                size: 64,
                data: 0,
                cbo_type: CBO_NONE,
                idx: 0,
                is_frag1: false,
                memory_type: MEM_TYPE_CACHEABLE,
                line_data,
                line_mask: 1u64 << (addr & 63),
                ..L1DPL2StoreReq::default()
            })
        });
        self.ticks(4);
    }
    fn scalar_store(
        &mut self,
        addr: u64,
        size: u8,
        data: u64,
        memory_type: u8,
        excl: bool,
    ) -> usize {
        let idx = self.next_idx;
        self.next_idx += 1;
        let c = self.store_in.clone();
        self.sim.tick_with(|| {
            c.call(L1DPL2StoreReq {
                space: 0,
                phys_addr: addr,
                size,
                data,
                cbo_type: CBO_NONE,
                idx,
                is_frag1: false,
                memory_type,
                line_data: CACHE_LINE_ZERO,
                line_mask: 0,
                excl,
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
    /// Load-miss fill through the wire with the given
    /// returned state; returns the load response.
    fn fill(&mut self, line: u64, state: CohState, byte: u8) -> L1DPL2LoadResp {
        let n = self.reqs().len();
        let idx = self.load(line, 8, MEM_TYPE_CACHEABLE, false);
        let req = self.wait_req(n);
        assert_eq!(
            (req.op, req.line_addr, req.size),
            (ChiReqOp::ReadClean, line, 64)
        );
        self.complete(req, state, RespErr::Ok, [byte; 64]);
        self.wait_load(idx)
    }
}

#[test]
fn pl2_demand_fill_returned_state_and_exactly_once() {
    let mut h = Rig::new();

    // Load miss: ReadClean, SharedClean return installs
    // Shared (never opcode-derived Unique), data delivered.
    let resp = h.fill(0x1000, CohState::SharedClean, 0xA5);
    assert_eq!(resp.fault, 0);
    assert_eq!(resp.data, 0xA5A5_A5A5_A5A5_A5A5);
    assert_eq!(h.state(0x1000), CohState::SharedClean);
    h.cov.hit("fill_shared_install");

    // Duplicate completion for the retired owner is ignored:
    // no reinstall, no second load response.
    let req = h.reqs()[0];
    let loads_before = h.load_resp.borrow().all().len();
    h.complete(req, CohState::UniqueClean, RespErr::Ok, [0xFF; 64]);
    h.ticks(10);
    assert_eq!(h.load_resp.borrow().all().len(), loads_before);
    assert_eq!(h.state(0x1000), CohState::SharedClean);
    h.cov.hit("duplicate_completion_ignored");

    // Store drain to the Shared resident takes the
    // CleanUnique seam, not a demand transaction.
    h.drain_byte(0x1000, 0x5A);
    for _ in 0..200 {
        if !h.perm_req.borrow().all().is_empty() {
            break;
        }
        h.sim.tick();
    }
    let perm = h.perm_req.borrow().all()[0];
    assert_eq!(perm.line_addr, 0x1000);
    let c = h.grant_in.clone();
    h.sim.tick_with(|| {
        c.call(PermUpgradeGrant {
            space: 0,
            line_addr: 0x1000,
            granted_state: CohState::UniqueClean,
            upgrade_id: perm.upgrade_id,
        })
    });
    h.ticks(20);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);
    h.cov.hit("shared_store_cleanunique_seam");

    // Scalar store miss: ReadUnique merge fill; a
    // SharedDirty return keeps the merged copy SharedDirty
    // (dirty obligation retained, later write upgrades).
    let n = h.reqs().len();
    let idx = h.scalar_store(0x2000, 8, 0x1122_3344_5566_7788, MEM_TYPE_CACHEABLE, false);
    let req = h.wait_req(n);
    assert_eq!((req.op, req.line_addr), (ChiReqOp::ReadUnique, 0x2000));
    h.complete(req, CohState::SharedDirty, RespErr::Ok, [0x11; 64]);
    let resp = h.wait_store(idx);
    assert_eq!(resp.fault, 0);
    assert_eq!(h.state(0x2000), CohState::SharedDirty);
    h.cov.hit("store_merge_readunique_sd");

    assert_eq!(h.legacy_count(), 0, "no legacy demand traffic");
    h.cov.hit("legacy_silent");
    h.cov.close(&[
        "fill_shared_install",
        "duplicate_completion_ignored",
        "shared_store_cleanunique_seam",
        "store_merge_readunique_sd",
        "legacy_silent",
    ]);
}

#[test]
fn pl2_fill_error_and_invalid_return_fault_without_install() {
    let mut h = Rig::new();

    // DataError fill: demand faults once, nothing installs.
    let idx = h.load(0x1000, 8, MEM_TYPE_CACHEABLE, false);
    let req = h.wait_req(0);
    h.complete(req, CohState::Invalid, RespErr::DataError, [0xEE; 64]);
    let resp = h.wait_load(idx);
    assert_ne!(resp.fault, 0, "fill error faults the demand");
    assert_eq!(resp.data, 0, "fault data never delivered");
    assert_eq!(h.state(0x1000), CohState::Invalid);
    h.cov.hit("fill_data_error");

    // Invalid return without an error code is also a fill
    // fault (no permission was granted), still no install.
    let idx = h.load(0x1000, 8, MEM_TYPE_CACHEABLE, false);
    let req = h.wait_req(1);
    h.complete(req, CohState::Invalid, RespErr::Ok, [0xEE; 64]);
    let resp = h.wait_load(idx);
    assert_ne!(resp.fault, 0);
    assert_eq!(h.state(0x1000), CohState::Invalid);
    h.cov.hit("fill_invalid_return");

    // A later good fill installs normally.
    let resp = h.fill(0x1000, CohState::UniqueClean, 0x3C);
    assert_eq!(resp.fault, 0);
    assert_eq!(h.state(0x1000), CohState::UniqueClean);
    assert_eq!(h.legacy_count(), 0);
    h.cov.close(&["fill_data_error", "fill_invalid_return"]);
}

#[test]
fn pl2_victim_writeback_full_distinct_identity() {
    let mut h = Rig::new();
    // Same set (8 sets): 0x0000, 0x0200, 0x0400.
    h.fill(0x0000, CohState::UniqueClean, 0x10);
    h.drain_byte(0x0000, 0xD0);
    h.fill(0x0200, CohState::UniqueClean, 0x20);
    h.drain_byte(0x0200, 0xD2);
    assert_eq!(h.state(0x0000), CohState::UniqueDirty);
    assert_eq!(h.state(0x0200), CohState::UniqueDirty);

    // Third line into the set: the refill ReadClean issues
    // under its own identity; at install the dirty victim
    // leaves as WriteBackFull carrying its merged byte
    // under a distinct identity (5.2), and the load
    // completes after the copyback retires.
    let n = h.reqs().len();
    let idx = h.load(0x0400, 8, MEM_TYPE_CACHEABLE, false);
    let fill = h.wait_req(n);
    assert_eq!((fill.op, fill.line_addr), (ChiReqOp::ReadClean, 0x0400));
    h.complete(fill, CohState::UniqueClean, RespErr::Ok, [0x40; 64]);
    let wb = h.wait_req(n + 1);
    assert_eq!(wb.op, ChiReqOp::WriteBackFull, "victim copyback: {wb:?}");
    assert!(wb.line_addr == 0x0000 || wb.line_addr == 0x0200);
    assert_ne!(wb.owner_id, fill.owner_id, "distinct identities");
    let expect_byte = if wb.line_addr == 0x0000 { 0xD0 } else { 0xD2 };
    assert_eq!(wb.data[0], expect_byte, "merged victim byte on the wire");
    h.complete(wb, CohState::Invalid, RespErr::Ok, CACHE_LINE_ZERO);
    let resp = h.wait_load(idx);
    assert_eq!(resp.fault, 0);
    assert_eq!(h.state(0x0400), CohState::UniqueClean);
    assert_eq!(h.state(wb.line_addr), CohState::Invalid);
    assert_eq!(h.legacy_count(), 0);
    h.cov.hit("victim_writeback_full");
    h.cov.close(&["victim_writeback_full"]);
}

#[test]
fn pl2_clean_retain_write_clean_full_and_error_restores_dirty() {
    let mut h = Rig::new();
    h.fill(0x1000, CohState::UniqueClean, 0x10);
    h.drain_byte(0x1000, 0xD1);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);

    // CLEAN retains the copy: WriteCleanFull propagates the
    // dirty bytes, then CleanShared follows for the
    // maintenance scope (spec 3.8); the ack waits for the
    // CMO and the copy is retained at its returned state.
    let n = h.reqs().len();
    let c = h.ctrl_in.clone();
    h.sim.tick_with(|| {
        c.call(CacheCtrlCmd {
            space: 0,
            op: CBO_CLEAN,
            line_addr: 0x1000,
            tag: 0x42,
        })
    });
    let req = h.wait_req(n);
    assert_eq!((req.op, req.line_addr), (ChiReqOp::WriteCleanFull, 0x1000));
    assert_eq!(req.data[0], 0xD1);
    h.complete(req, CohState::UniqueClean, RespErr::Ok, CACHE_LINE_ZERO);
    let req = h.wait_req(n + 1);
    assert_eq!((req.op, req.line_addr), (ChiReqOp::CleanShared, 0x1000));
    h.ticks(10);
    assert!(h.ctrl_ack.borrow().all().is_empty(), "ack waits for the CMO");
    h.complete(req, CohState::SharedClean, RespErr::Ok, CACHE_LINE_ZERO);
    for _ in 0..200 {
        if !h.ctrl_ack.borrow().all().is_empty() {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(h.ctrl_ack.borrow().all()[0].tag, 0x42);
    assert_eq!(h.state(0x1000), CohState::SharedClean);
    h.cov.hit("clean_retain_success");

    // Dirty again (the retained copy is Shared after the
    // CMO, so the write upgrades first); a faulted clean
    // cannot certify the copy: the dirty obligation is
    // restored on the resident.
    h.drain_byte(0x1000, 0xD2);
    for _ in 0..200 {
        if !h.perm_req.borrow().all().is_empty() {
            break;
        }
        h.sim.tick();
    }
    let preq = h.perm_req.borrow().all()[0];
    assert!(!preq.make_unique, "partial write upgrades via CleanUnique");
    let c = h.grant_in.clone();
    h.sim.tick_with(|| {
        c.call(PermUpgradeGrant {
            space: preq.space,
            line_addr: preq.line_addr,
            granted_state: CohState::UniqueClean,
            upgrade_id: preq.upgrade_id,
        })
    });
    h.ticks(10);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);
    let n = h.reqs().len();
    let c = h.ctrl_in.clone();
    h.sim.tick_with(|| {
        c.call(CacheCtrlCmd {
            space: 0,
            op: CBO_CLEAN,
            line_addr: 0x1000,
            tag: 0x43,
        })
    });
    let req = h.wait_req(n);
    assert_eq!(req.op, ChiReqOp::WriteCleanFull);
    h.complete(
        req,
        CohState::Invalid,
        RespErr::NonDataError,
        CACHE_LINE_ZERO,
    );
    h.ticks(30);
    assert_eq!(
        h.state(0x1000),
        CohState::UniqueDirty,
        "failed clean retains the dirty obligation"
    );
    assert_eq!(h.legacy_count(), 0);
    h.cov.hit("clean_error_dirty_restored");
    h.cov
        .close(&["clean_retain_success", "clean_error_dirty_restored"]);
}

#[test]
fn pl2_nc_exact_partition_device_and_exclusive() {
    let mut h = Rig::new();

    // Normal NC scalar: exact ReadNoSnp, no Device, order 0.
    let idx = h.load(0x3004, 4, MEM_TYPE_NC, false);
    let req = h.wait_req(0);
    assert_eq!(
        (
            req.op,
            req.line_addr,
            req.size,
            req.order,
            req.mem_attr,
            req.excl
        ),
        (ChiReqOp::ReadNoSnp, 0x3004, 4, 0, 0, false)
    );
    let mut data = CACHE_LINE_ZERO;
    data[0..4].copy_from_slice(&0x1122_3344u32.to_le_bytes());
    h.complete(req, CohState::Invalid, RespErr::Ok, data);
    let resp = h.wait_load(idx);
    assert_eq!((resp.fault, resp.data), (0, 0x1122_3344));
    h.cov.hit("nc_scalar_exact");

    // Normal NC store: exact WriteNoSnpPtl, span payload.
    let idx = h.scalar_store(0x3008, 4, 0xAABB_CCDD, MEM_TYPE_NC, false);
    let req = h.wait_req(1);
    assert_eq!(
        (req.op, req.line_addr, req.size),
        (ChiReqOp::WriteNoSnpPtl, 0x3008, 4)
    );
    assert_eq!(&req.data[0..4], &[0xDD, 0xCC, 0xBB, 0xAA]);
    h.complete(req, CohState::Invalid, RespErr::Ok, CACHE_LINE_ZERO);
    assert_eq!(h.wait_store(idx).fault, 0);
    h.cov.hit("nc_store_exact");

    // Normal NC 3-byte span partitions into legal exact
    // transfers (2 + 1) and assembles one result.
    let idx = h.load(0x3010, 3, MEM_TYPE_NC, false);
    let req = h.wait_req(2);
    assert_eq!(
        (req.op, req.line_addr, req.size),
        (ChiReqOp::ReadNoSnp, 0x3010, 2)
    );
    let mut data = CACHE_LINE_ZERO;
    data[0..2].copy_from_slice(&[0x11, 0x22]);
    h.complete(req, CohState::Invalid, RespErr::Ok, data);
    let req = h.wait_req(3);
    assert_eq!(
        (req.op, req.line_addr, req.size),
        (ChiReqOp::ReadNoSnp, 0x3012, 1)
    );
    let mut data = CACHE_LINE_ZERO;
    data[0] = 0x33;
    h.complete(req, CohState::Invalid, RespErr::Ok, data);
    let resp = h.wait_load(idx);
    assert_eq!((resp.fault, resp.data), (0, 0x33_2211));
    h.cov.hit("nc_partition_assembled");

    // Device NC: one exact endpoint-ordered transfer with
    // the Device attribute.
    let idx = h.load(0x5004, 4, MEM_TYPE_IO, false);
    let req = h.wait_req(4);
    assert_eq!(
        (req.op, req.line_addr, req.size, req.order, req.mem_attr),
        (ChiReqOp::ReadNoSnp, 0x5004, 4, 0b11, MEM_ATTR_DEVICE)
    );
    let mut data = CACHE_LINE_ZERO;
    data[0..4].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
    h.complete(req, CohState::Invalid, RespErr::Ok, data);
    assert_eq!(h.wait_load(idx).data, 0xDEAD_BEEF);
    h.cov.hit("nc_device_exact");

    // Device span that is not one legal transfer faults
    // before issue: no request crosses the wire.
    let n = h.reqs().len();
    let idx = h.load(0x5010, 3, MEM_TYPE_IO, false);
    let resp = h.wait_load(idx);
    assert_ne!(resp.fault, 0, "illegal device shape faults");
    h.ticks(10);
    assert_eq!(h.reqs().len(), n, "faulted before issue");
    h.cov.hit("nc_device_shape_fault");

    // Exclusive NC pair: registration and store verdicts
    // ride RespErr ExOk into exok.
    let idx = h.load(0x6000, 4, MEM_TYPE_NC, true);
    let req = h.wait_req(n);
    assert_eq!((req.op, req.excl), (ChiReqOp::ReadNoSnp, true));
    let mut data = CACHE_LINE_ZERO;
    data[0..4].copy_from_slice(&7u32.to_le_bytes());
    h.complete(req, CohState::Invalid, RespErr::ExOk, data);
    let resp = h.wait_load(idx);
    assert_eq!((resp.fault, resp.exok, resp.data), (0, true, 7));
    let idx = h.scalar_store(0x6000, 4, 8, MEM_TYPE_NC, true);
    let req = h.wait_req(n + 1);
    assert_eq!((req.op, req.excl), (ChiReqOp::WriteNoSnpPtl, true));
    h.complete(req, CohState::Invalid, RespErr::ExOk, CACHE_LINE_ZERO);
    let resp = h.wait_store(idx);
    assert_eq!((resp.fault, resp.exok), (0, true));
    h.cov.hit("nc_exclusive_exok");

    // NC error completes the demand with a fault, once.
    let idx = h.load(0x7000, 4, MEM_TYPE_NC, false);
    let req = h.wait_req(n + 2);
    h.complete(req, CohState::Invalid, RespErr::DataError, CACHE_LINE_ZERO);
    let resp = h.wait_load(idx);
    assert_ne!(resp.fault, 0);
    assert_eq!(h.legacy_count(), 0);
    h.cov.hit("nc_error_fault");
    h.cov.close(&[
        "nc_scalar_exact",
        "nc_store_exact",
        "nc_partition_assembled",
        "nc_device_exact",
        "nc_device_shape_fault",
        "nc_exclusive_exok",
        "nc_error_fault",
    ]);
}

// ------------------------------------------------------------------
// Composed CPU: sole external wire
// ------------------------------------------------------------------

#[test]
fn composed_cpu_demand_wire_sole_external() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let mut cov = Cov(BTreeSet::new());
            let mut sim = Sim::new();
            sim.set_sched_seed(42);
            let cpu: O3Cpu<1, 32, 16, 16> = O3Cpu::build(&mut sim, "cpu", 1, false);
            let mut home_init = ChiHomeMemCL::construct();
            // lui x3,2; ld x4,0(x3); addi x5,x0,77; sd x5,0(x3);
            // ld x6,0(x3); jal x0,0
            home_init.write_word(0x1000, 0x0000_21b7);
            home_init.write_word(0x1004, 0x0001_8203);
            home_init.write_word(0x1008, 0x04d0_0293);
            home_init.write_word(0x100c, 0x0051_b023);
            home_init.write_word(0x1010, 0x0001_b303);
            home_init.write_word(0x1014, 0x0000_006f);
            for i in 6..32 {
                home_init.write_word(0x1000 + i * 4, 0x0000_0013);
            }
            home_init.write_u64(0x2000, 42);
            let home = sim.add_named("home", home_init);
            bind_chi_home(&cpu.snoop_port, &home);
            let mut set_pc: Caller<(usize, u64), ()> = Caller::unbound();
            bind(
                &mut set_pc,
                &cpu.core.frontend.bac,
                BACV2::<1>::set_pc_ref(),
            );
            sim.declare_external(&set_pc);
            sim.elaborate().expect("elaborate composed cpu + home");

            let sp = set_pc.clone();
            sim.tick_with(|| sp.call((0, 0x1000)));
            for _ in 0..400 {
                sim.tick();
            }
            let (x4, x6) = {
                let rm = cpu.core.control.rename_map.borrow();
                let prf = cpu.core.iew.prf.borrow();
                (
                    prf.read_reg(0, rm.state_arch_map[0][REG_CLASS_INT][4]),
                    prf.read_reg(0, rm.state_arch_map[0][REG_CLASS_INT][6]),
                )
            };
            assert_eq!(x4, 42, "demand load fill over the wire");
            assert_eq!(x6, 77, "store then load through PL2");
            let reqs = home.borrow().req_flits();
            assert!(
                reqs.iter()
                    .any(|r| r.op() == Some(ChiReqOp::ReadClean) && r.addr == 0x1000),
                "fetch fill ReadClean: {reqs:?}"
            );
            assert!(
                reqs.iter()
                    .any(|r| r.op() == Some(ChiReqOp::ReadClean) && r.addr == 0x2000),
                "data fill ReadClean: {reqs:?}"
            );
            assert_eq!(
                cpu.pl2_legacy_mem_sink.borrow().state_req_count,
                0,
                "legacy port silent in composition"
            );
            cov.hit("composed_sole_wire");
            cov.close(&["composed_sole_wire"]);
        })
        .expect("spawn");
    handle.join().expect("thread panicked");
}
