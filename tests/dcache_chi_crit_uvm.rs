//! UVM-style verification of critical-data bypass on CHI
//! fill return (PL2 spec 3.4): a requested sector may
//! deliver before the rest of the line once the complete
//! byte selection, permission, order and applicable error
//! status are final; a later beat that can change the
//! verdict prevents early delivery.
//!
//! Two benches: the wire adapter driven as the peer home
//! would (CompData / DataSepResp / RespSepData ordering,
//! error and Invalid suppression of the bypass event), and
//! standalone PL2 in demand-wire mode with a fake adapter
//! (cycle-directed early waiter return before the second
//! beat, install and push; crossing selection waits;
//! later-beat error faults only the unresolved remainder).

use nova::cl::pl2_cache::{
    bind_pl2_service_sink, ExtSnoopResp, PL2CacheCL, PL2ServiceSinkCL, PermUpgradeReq,
    EXT_SNOOP_RESP_EMPTY,
};
use nova::cl::pl2_chi::{ChiReqOp, CohState};
use nova::cl::pl2_flit::*;
use nova::cl::types::{
    CacheCtrlAck, L1DPL2LoadReq, L1DPL2LoadResp, L1DPL2StoreResp, PL2MemReq, PL2RefillPush,
    CACHE_LINE_ZERO, DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, MEM_TYPE_CACHEABLE,
    PL2_REFILL_PUSH_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};
use std::collections::BTreeSet;

const LOCAL: u16 = 3;
const HOME: u16 = 64;
// Resp codes (CHI-E.b literals): UC = 0b010, SC = 0b001, I = 0.
const RESP_UC: u8 = 0b010;
const RESP_SC: u8 = 0b001;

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

fn line_bytes() -> [u8; 64] {
    let mut line = [0u8; 64];
    for (i, b) in line.iter_mut().enumerate() {
        *b = i as u8;
    }
    line
}

fn read_req(owner: u16, addr: u64) -> WireTxnReq {
    WireTxnReq {
        space: 0,
        op: ChiReqOp::ReadClean,
        line_addr: addr,
        data: [0; 64],
        exp_comp_ack: false,
        qos: 0,
        upgrade_id: 0,
        owner_id: owner,
        owner_valid: true,
        size: 64,
        order: 0,
        mem_attr: 0,
        excl: false,
        tgt_node: 0,
        tgt_valid: false,
    }
}

fn dat(
    op: ChiDatOp,
    txn_id: u16,
    resp: u8,
    err: RespErr,
    beat: usize,
    line: &[u8; 64],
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
        op,
        resp,
        resp_err: err,
        dbid: 0x20,
        data_id: if beat == 0 { 0b00 } else { 0b10 },
        be: u32::MAX,
        data,
    }
    .encode()
    .unwrap()
}

fn rsp(op: ChiRspOp, txn_id: u16, resp: u8, err: RespErr) -> u64 {
    RspFlit {
        qos: 0,
        tgt_node: LOCAL,
        src_node: HOME,
        txn_id,
        op,
        resp,
        resp_err: err,
        dbid: 0x20,
        pcrd_type: 0,
    }
    .encode()
    .unwrap()
}

fn up() -> ChiSnoopWire {
    let mut w = ChiSnoopWire::new(LOCAL, HOME, 8);
    w.activate().unwrap();
    w
}

#[test]
fn wire_crit_event_eligibility() {
    let mut cov = Cov(BTreeSet::new());
    let line = line_bytes();

    // CompData upper beat first: verdict final with the
    // beat, bypass event names only the received beat, no
    // completion until the lower beat lands; exactly one
    // event and one completion.
    let mut w = up();
    let id = w.issue_txn(read_req(7, 0x2000)).unwrap();
    assert!(w.pop_tx_req().is_some());
    w.rx_dat(dat(ChiDatOp::CompData, id, RESP_UC, RespErr::Ok, 1, &line))
        .unwrap();
    let crit = w.pop_crit().expect("crit event on first CompData beat");
    assert_eq!((crit.owner_id, crit.op, crit.line_addr), (7, ChiReqOp::ReadClean, 0x2000));
    assert_eq!(crit.beat_mask, 0b10);
    assert_eq!(crit.state, CohState::UniqueClean);
    assert_eq!(&crit.line_data[32..40], &line[32..40]);
    assert!(w.pop_crit().is_none(), "one crit event");
    assert!(w.pop_completion().is_none(), "line incomplete");
    w.rx_dat(dat(ChiDatOp::CompData, id, RESP_UC, RespErr::Ok, 0, &line))
        .unwrap();
    assert!(w.pop_crit().is_none(), "completion covers the full line");
    let done = w.pop_completion().expect("completion");
    assert_eq!(done.line_data, line);
    assert!(w.pop_completion().is_none(), "exactly once");
    cov.hit("compdata_first_beat_crit");

    // DataSepResp ahead of RespSepData: permission/error
    // not final, no event; the separate response makes the
    // received beat deliverable.
    let mut w = up();
    let id = w.issue_txn(read_req(8, 0x3000)).unwrap();
    assert!(w.pop_tx_req().is_some());
    w.rx_dat(dat(ChiDatOp::DataSepResp, id, RESP_SC, RespErr::Ok, 0, &line))
        .unwrap();
    assert!(w.pop_crit().is_none(), "no verdict before RespSepData");
    w.rx_rsp(rsp(ChiRspOp::RespSepData, id, RESP_SC, RespErr::Ok))
        .unwrap();
    let crit = w.pop_crit().expect("crit once RespSepData lands");
    assert_eq!(crit.beat_mask, 0b01);
    assert_eq!(crit.state, CohState::SharedClean);
    w.rx_dat(dat(ChiDatOp::DataSepResp, id, RESP_SC, RespErr::Ok, 1, &line))
        .unwrap();
    assert!(w.pop_completion().is_some());
    cov.hit("datasepresp_waits_respresp");

    // RespSepData first, then a data beat: event on the beat.
    let mut w = up();
    let id = w.issue_txn(read_req(9, 0x4000)).unwrap();
    assert!(w.pop_tx_req().is_some());
    w.rx_rsp(rsp(ChiRspOp::RespSepData, id, RESP_UC, RespErr::Ok))
        .unwrap();
    assert!(w.pop_crit().is_none(), "no data yet");
    w.rx_dat(dat(ChiDatOp::DataSepResp, id, RESP_UC, RespErr::Ok, 1, &line))
        .unwrap();
    assert_eq!(w.pop_crit().expect("crit").beat_mask, 0b10);
    cov.hit("respresp_first_crit_on_beat");

    // Error on the first beat: no data delivery, ever; the
    // completion carries the error.
    let mut w = up();
    let id = w.issue_txn(read_req(10, 0x5000)).unwrap();
    assert!(w.pop_tx_req().is_some());
    w.rx_dat(dat(
        ChiDatOp::CompData,
        id,
        RESP_UC,
        RespErr::DataError,
        0,
        &line,
    ))
    .unwrap();
    assert!(w.pop_crit().is_none(), "no crit on error beat");
    w.rx_dat(dat(ChiDatOp::CompData, id, RESP_UC, RespErr::Ok, 1, &line))
        .unwrap();
    assert!(w.pop_crit().is_none());
    assert_eq!(w.pop_completion().expect("done").resp_err, RespErr::DataError);
    cov.hit("error_beat_no_crit");

    // RespSepData error with good data beats: no event.
    let mut w = up();
    let id = w.issue_txn(read_req(11, 0x6000)).unwrap();
    assert!(w.pop_tx_req().is_some());
    w.rx_rsp(rsp(
        ChiRspOp::RespSepData,
        id,
        RESP_UC,
        RespErr::NonDataError,
    ))
    .unwrap();
    w.rx_dat(dat(ChiDatOp::DataSepResp, id, RESP_UC, RespErr::Ok, 0, &line))
        .unwrap();
    assert!(w.pop_crit().is_none(), "no crit on error verdict");
    cov.hit("error_resp_no_crit");

    // Invalid return grants no copy: no event.
    let mut w = up();
    let id = w.issue_txn(read_req(12, 0x7000)).unwrap();
    assert!(w.pop_tx_req().is_some());
    w.rx_dat(dat(ChiDatOp::CompData, id, 0, RespErr::Ok, 0, &line))
        .unwrap();
    assert!(w.pop_crit().is_none(), "no crit on Invalid");
    cov.hit("invalid_no_crit");

    cov.close(&[
        "compdata_first_beat_crit",
        "datasepresp_waits_respresp",
        "respresp_first_crit_on_beat",
        "error_beat_no_crit",
        "error_resp_no_crit",
        "invalid_no_crit",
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
            #[allow(dead_code)]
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
        make_unique: false,
        line_addr: 0,
        resident_state: CohState::Invalid,
        upgrade_id: 0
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
    push: CompHandle<PushSink>,
    txn_req: CompHandle<TxnReqSink>,
    load_in: Caller<L1DPL2LoadReq, ()>,
    crit_in: Caller<WireCritBeat, ()>,
    done_in: Caller<WireTxnDone, ()>,
    next_idx: usize,
}

impl Rig {
    fn new() -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(5);
        let dut = sim.add_named("pl2", Dut::construct_demand_wire());
        let svc = sim.add_named("svc", PL2ServiceSinkCL::construct());
        bind_pl2_service_sink(&dut, &svc);
        let load_resp = sim.add_named("load_resp", LoadRespSink::construct());
        let store_resp = sim.add_named("store_resp", StoreRespSink::construct());
        let push = sim.add_named("push", PushSink::construct());
        let txn_req = sim.add_named("txn_req", TxnReqSink::construct());
        let legacy = sim.add_named("legacy", LegacySink::construct());
        let ctrl_ack = sim.add_named("ctrl_ack", CtrlAckSink::construct());
        let ext_resp = sim.add_named("ext_resp", ExtSnoopRespSink::construct());
        let perm_req = sim.add_named("perm_req", PermReqSink::construct());
        let ack = sim.add_named(
            "ack",
            nova::cl::pl2_cache::PL2AckSinkCL::construct(),
        );
        bind(
            &mut svc.borrow_mut().perm_upgrade_grant_out,
            &ack,
            nova::cl::pl2_cache::PL2AckSinkCL::perm_upgrade_grant_in_ref(),
        );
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
        let crit_in = ext!(WireCritBeat, Dut::chi_crit_beat_ref());
        let done_in = ext!(WireTxnDone, Dut::chi_txn_done_ref());
        sim.elaborate().expect("elaborate demand-wire PL2");
        Rig {
            sim,
            dut,
            load_resp,
            push,
            txn_req,
            load_in,
            crit_in,
            done_in,
            next_idx: 1,
        }
    }

    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.sim.tick();
        }
    }
    fn resps(&self) -> Vec<L1DPL2LoadResp> {
        self.load_resp.borrow().all()
    }
    fn pushes(&self) -> Vec<PL2RefillPush> {
        self.push.borrow().all()
    }
    fn load(&mut self, addr: u64, size: u8, want_refill: bool) -> usize {
        let idx = self.next_idx;
        self.next_idx += 1;
        let c = self.load_in.clone();
        self.sim.tick_with(|| {
            c.call(L1DPL2LoadReq {space: 0, tid: 0, order: 0,
                phys_addr: addr,
                size,
                idx,
                is_frag1: false,
                memory_type: MEM_TYPE_CACHEABLE,
                want_refill,
                cflow_hint: 0,
                bank_map: DCACHE_BANK_MAP_EMPTY,
                use_bank_map: false,
                excl: false,
            })
        });
        idx
    }
    fn wait_req(&mut self) -> WireTxnReq {
        for _ in 0..400 {
            let reqs = self.txn_req.borrow().all();
            if let Some(req) = reqs.first() {
                assert_eq!(req.op, ChiReqOp::ReadClean);
                assert!(req.owner_valid);
                return *req;
            }
            self.sim.tick();
        }
        panic!("demand request timeout");
    }
    fn crit(&mut self, req: WireTxnReq, beat_mask: u8, line: [u8; 64]) {
        let c = self.crit_in.clone();
        self.sim.tick_with(|| {
            c.call(WireCritBeat {
                space: 0,
                owner_id: req.owner_id,
                op: req.op,
                line_addr: req.line_addr,
                beat_mask,
                state: CohState::UniqueClean,
                dirty_transfer: false,
                line_data: line,
            })
        });
    }
    fn complete(&mut self, req: WireTxnReq, err: RespErr, line: [u8; 64]) {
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
                state: if err == RespErr::Ok {
                    CohState::UniqueClean
                } else {
                    CohState::Invalid
                },
                dirty_transfer: false,
                resp_err: err,
                data_valid: true,
                line_data: line,
                dbid_valid: false,
                dbid: 0,
                read_receipt: false,
            })
        });
    }
}

#[test]
fn pl2_crit_early_return_before_install() {
    let mut cov = Cov(BTreeSet::new());
    let line = line_bytes();
    let mut r = Rig::new();
    // Two waiters on one line: beat 0 and beat 1 selections.
    let i0 = r.load(0x2000, 8, true);
    let i1 = r.load(0x2028, 8, false);
    let req = r.wait_req();
    assert_eq!(r.txn_req.borrow().all().len(), 1, "one acquisition");
    r.ticks(4);
    assert!(r.resps().is_empty(), "no data before any beat");

    // Critical beat 0 lands; the beat-0 waiter returns
    // within two cycles, before the second beat, the
    // install and the refill push.
    r.crit(req, 0b01, line);
    let mut early_at = None;
    for t in 0..4 {
        r.sim.tick();
        if !r.resps().is_empty() {
            early_at = Some(t);
            break;
        }
    }
    let early_at = early_at.expect("early response after crit beat");
    assert!(early_at <= 1, "crit return edge, got +{early_at}");
    let resps = r.resps();
    assert_eq!(resps.len(), 1, "only the covered waiter");
    assert_eq!(resps[0].idx, i0);
    assert_eq!(resps[0].fault, 0);
    assert_eq!(resps[0].data, u64::from_le_bytes(line[0..8].try_into().unwrap()));
    assert!(r.pushes().is_empty(), "push waits for full line");
    assert_eq!(
        r.dut.borrow().peek_coh_state(0x2000),
        CohState::Invalid,
        "no install from a partial line"
    );
    cov.hit("early_covered_waiter");

    // Holding the second beat: no duplicate, no push.
    r.ticks(6);
    assert_eq!(r.dut.borrow().state_crit_early_count.get(), 1);
    assert_eq!(r.resps().len(), 1, "exactly once early");
    assert!(r.pushes().is_empty());

    // Full line lands: remaining waiter, install, push.
    r.complete(req, RespErr::Ok, line);
    r.ticks(8);
    let resps = r.resps();
    assert_eq!(resps.len(), 2, "exactly once each");
    let second = resps.iter().find(|x| x.idx == i1).expect("beat1 waiter");
    assert_eq!(second.fault, 0);
    assert_eq!(
        second.data,
        u64::from_le_bytes(line[40..48].try_into().unwrap())
    );
    assert_eq!(r.pushes().len(), 1, "one refill push after install");
    assert_eq!(r.pushes()[0].line_data, line);
    assert_eq!(r.dut.borrow().peek_coh_state(0x2000), CohState::UniqueClean);
    cov.hit("settle_after_early");

    cov.close(&["early_covered_waiter", "settle_after_early"]);
}

#[test]
fn pl2_crit_crossing_selection_and_later_error() {
    let mut cov = Cov(BTreeSet::new());
    let line = line_bytes();

    // Selection crossing the beat boundary waits for the
    // full line even though its first bytes arrived.
    let mut r = Rig::new();
    let ix = r.load(0x201c, 8, false);
    let req = r.wait_req();
    r.ticks(4);
    r.crit(req, 0b01, line);
    r.ticks(6);
    assert!(r.resps().is_empty(), "crossing selection not covered");
    assert_eq!(r.dut.borrow().state_crit_early_count.get(), 0);
    r.complete(req, RespErr::Ok, line);
    r.ticks(8);
    let resps = r.resps();
    assert_eq!(resps.len(), 1);
    assert_eq!(resps[0].idx, ix);
    assert_eq!(
        resps[0].data,
        u64::from_le_bytes(line[28..36].try_into().unwrap())
    );
    cov.hit("crossing_waits");

    // Later beat errors: the early waiter keeps its good
    // sector exactly once; the unresolved waiter faults
    // with no data, nothing installs or pushes.
    let mut r = Rig::new();
    let i0 = r.load(0x3000, 8, true);
    let i1 = r.load(0x3028, 8, false);
    let req = r.wait_req();
    r.ticks(4);
    r.crit(req, 0b01, line);
    r.ticks(4);
    let resps = r.resps();
    assert_eq!(resps.len(), 1, "early waiter delivered");
    assert_eq!((resps[0].idx, resps[0].fault), (i0, 0));
    r.complete(req, RespErr::DataError, line);
    r.ticks(8);
    let resps = r.resps();
    assert_eq!(resps.len(), 2, "no second response to early waiter");
    let faulted = resps.iter().find(|x| x.idx == i1).expect("faulted waiter");
    assert_eq!(faulted.fault, 1);
    assert_eq!(faulted.data, 0, "no data on error");
    assert!(r.pushes().is_empty(), "no push on error");
    assert_eq!(r.dut.borrow().peek_coh_state(0x3000), CohState::Invalid);
    cov.hit("later_error_faults_remainder");

    cov.close(&["crossing_waits", "later_error_faults_remainder"]);
}
