//! UVM-style verification of the CHI link deactivation
//! handshake (PL2 spec 5.1 link controller, 6.4 warm
//! shutdown): `Down -> Active -> Deactivating -> Down`.
//!
//! Adapter scenarios drive `ChiSnoopWire` as the peer home
//! would; the port scenario drives `SnoopPortCL` standalone
//! and observes the state/complete ports, including the
//! warm-shutdown sequence (deactivate requests PL2
//! quiescence while the link stays `Active`; PL2 done
//! deactivates the wire). The PL2 sequencer itself is
//! verified in `dcache_b3_warmshutdown_uvm`. Resp codes:
//! I=0b000, UC=0b010.

use nova::cl::o3_cpu::{ChiWireSinkCL, SnoopPortCL};
use nova::cl::pl2_cache::{
    ExtDvmReq, ExtDvmResp, ExtSnoopReq, PermUpdate, PermUpgradeGrant, EXT_SNOOP_REQ_EMPTY,
    PERM_UPDATE_EMPTY, PERM_UPGRADE_GRANT_EMPTY,
};
use nova::cl::pl2_chi::{ChiReqOp, CohState, SnoopOp, TxChannel};
use nova::cl::pl2_flit::*;
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};
use std::collections::BTreeSet;

const LOCAL: u16 = 3;
const HOME: u16 = 64;

fn up(cap: u8) -> ChiSnoopWire {
    let mut w = ChiSnoopWire::new(LOCAL, HOME, cap);
    w.activate().unwrap();
    w
}

fn snp(op: SnoopOp, addr: u64, txn: u16, ret: bool) -> [u64; 2] {
    SnpFlit {
        ns: false,
        qos: 0,
        tgt_node: LOCAL,
        src_node: HOME,
        txn_id: txn,
        opcode: op.opcode(false).expect("non-forward form exists"),
        addr,
        ret_to_src: ret,
        fwd_node: 0,
        fwd_txn: 0,
        do_not_go_to_sd: false,
    }
    .encode()
    .unwrap()
}

fn snoop_resp(id: u16, data: Option<u8>, fin: CohState, dirty: bool) -> WireSnoopResp {
    WireSnoopResp {
        snoop_id: id,
        data_valid: data.is_some(),
        line_data: [data.unwrap_or(0); 64],
        final_state: fin,
        dirty_transfer: dirty,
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

fn rsp(op: ChiRspOp, txn_id: u16, resp: u8) -> u64 {
    RspFlit {
        qos: 0,
        tgt_node: LOCAL,
        src_node: HOME,
        txn_id,
        op,
        resp,
        resp_err: RespErr::Ok,
        dbid: 0,
        pcrd_type: 0,
    }
    .encode()
    .unwrap()
}

fn dat(op: ChiDatOp, txn_id: u16, resp: u8, data_id: u8, byte: u8) -> [u64; 6] {
    let word = u64::from_le_bytes([byte; 8]);
    DatFlit {
        qos: 0,
        tgt_node: LOCAL,
        src_node: HOME,
        txn_id,
        op,
        resp,
        resp_err: RespErr::Ok,
        dbid: 7,
        data_id,
        be: u32::MAX,
        data: [word; 4],
    }
    .encode()
    .unwrap()
}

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

#[test]
fn deactivate_idle_completes_idempotent_and_owed_flush_gates() {
    let mut cov = Cov(BTreeSet::new());
    let mut w = ChiSnoopWire::new(LOCAL, HOME, 4);
    assert_eq!(w.link_state(), LinkState::Down);
    // Deactivate in Down is idempotent and counts nothing.
    w.deactivate().unwrap();
    assert_eq!(w.link_deactivate_requests, 0);
    assert_eq!(w.link_deactivations_completed, 0);
    cov.hit("deactivate_down_idempotent");

    w.activate().unwrap();
    assert_eq!(w.link_state(), LinkState::Active);
    assert!(w.link_up());
    // Idle deactivation completes immediately.
    w.deactivate().unwrap();
    assert_eq!(w.link_state(), LinkState::Down);
    assert!(!w.link_up());
    assert_eq!(w.link_deactivate_requests, 1);
    assert_eq!(w.link_deactivations_completed, 1);
    w.deactivate().unwrap();
    assert_eq!(w.link_deactivations_completed, 1, "no duplicate completion");
    cov.hit("deactivate_idle_completes");

    // Owed credit returns gate completion: a refused snoop
    // leaves one owed pulse, so the link drains in
    // Deactivating until the platform flushes it.
    w.activate().unwrap();
    let mut wrong = SnpFlit::decode(snp(SnoopOp::Query, 0x1000, 1, false)).unwrap();
    wrong.tgt_node = 9;
    assert_eq!(
        w.rx_snp(wrong.encode().unwrap()),
        Err(WireError::WrongTarget)
    );
    assert_eq!(w.credit_returns_owed(), 1);
    w.deactivate().unwrap();
    assert_eq!(w.link_state(), LinkState::Deactivating);
    assert_eq!(w.link_deactivations_completed, 1);
    assert_eq!(w.take_rx_snp_credit_returns(), 1);
    assert_eq!(w.link_state(), LinkState::Down);
    assert_eq!(w.link_deactivations_completed, 2);
    cov.hit("owed_flush_gates_completion");

    cov.close(&[
        "deactivate_down_idempotent",
        "deactivate_idle_completes",
        "owed_flush_gates_completion",
    ]);
}

#[test]
fn deactivate_live_txn_drains_new_issue_refused() {
    let mut cov = Cov(BTreeSet::new());
    let mut w = up(4);
    let id = w.issue_txn(txn(ChiReqOp::CleanUnique, 0x2000)).unwrap();
    assert!(w.pop_tx_req().is_some());
    assert_eq!(w.tx_credit(TxChannel::Req), 3);

    // The request is accepted into Deactivating, not refused.
    w.deactivate().unwrap();
    assert_eq!(w.link_state(), LinkState::Deactivating);
    assert!(w.link_up(), "still draining, not down");
    // Duplicate request is already-in-progress, counted.
    assert_eq!(w.deactivate(), Err(WireError::LinkBusy));
    assert_eq!(w.link_deactivate_refused, 1);
    assert_eq!(w.link_deactivate_requests, 1);
    cov.hit("deactivate_duplicate_in_progress");

    // Configure and activate are refused while deactivating.
    assert_eq!(w.configure(5, HOME, 2), Err(WireError::LinkBusy));
    assert_eq!(w.activate(), Err(WireError::LinkBusy));
    assert_eq!(w.link_activate_refused, 1);
    assert_eq!(w.link_state(), LinkState::Deactivating);
    cov.hit("configure_activate_refused_deactivating");

    // No new offers: issue is backpressure, counted, and
    // consumes no slot or identity.
    let errors = w.proto_errors;
    assert_eq!(
        w.issue_txn(txn(ChiReqOp::CleanUnique, 0x3000)),
        Err(WireError::LinkDeactivating)
    );
    assert_eq!(w.deactivating_refused, 1);
    assert_eq!(w.live_txns(), 1);
    assert_eq!(
        w.proto_errors, errors,
        "backpressure is not a protocol error"
    );
    cov.hit("new_issue_refused_deactivating");

    // The live transaction's response is accepted and drains.
    w.rx_rsp(rsp(ChiRspOp::Comp, id, 0b010)).unwrap();
    assert_eq!(
        w.link_state(),
        LinkState::Deactivating,
        "done queue holds it"
    );
    let done = w.pop_completion().expect("completion drains");
    assert_eq!(done.txn_id, id);
    assert_eq!(done.state, CohState::UniqueClean);
    assert_eq!(
        w.link_state(),
        LinkState::Deactivating,
        "owed RXRSP credit return still unflushed"
    );
    assert_eq!(w.take_rx_rsp_credit_returns(), 1);
    assert_eq!(w.link_state(), LinkState::Down);
    assert_eq!(w.link_deactivations_completed, 1);
    cov.hit("live_txn_drains_to_down");

    cov.close(&[
        "deactivate_duplicate_in_progress",
        "configure_activate_refused_deactivating",
        "new_issue_refused_deactivating",
        "live_txn_drains_to_down",
    ]);
}

#[test]
fn deactivate_live_snoop_completion_drains() {
    let mut cov = Cov(BTreeSet::new());
    let mut w = up(4);
    let req = w.rx_snp(snp(SnoopOp::Query, 0x2000, 7, false)).unwrap();
    w.deactivate().unwrap();
    assert_eq!(w.link_state(), LinkState::Deactivating);

    // Snoop service for the accepted snoop continues: its
    // completion encodes and sends during the drain.
    w.on_snoop_resp(snoop_resp(req.snoop_id, None, CohState::Invalid, false))
        .unwrap();
    assert_eq!(w.live_snoops(), 0);
    assert_eq!(w.link_state(), LinkState::Deactivating, "TXRSP queued");
    let r = RspFlit::decode(w.pop_tx_rsp().expect("snoop response drains")).unwrap();
    assert_eq!((r.tgt_node, r.txn_id), (HOME, 7));
    assert_eq!(
        w.link_state(),
        LinkState::Deactivating,
        "owed RXSNP credit return still unflushed"
    );
    assert_eq!(w.take_rx_snp_credit_returns(), 1);
    assert_eq!(w.link_state(), LinkState::Down);
    assert_eq!(w.link_deactivations_completed, 1);
    cov.hit("live_snoop_drains_to_down");
    cov.close(&["live_snoop_drains_to_down"]);
}

#[test]
fn deactivating_rx_rules_new_snoop_refused_live_data_accepted() {
    let mut cov = Cov(BTreeSet::new());
    let mut w = up(4);
    let id = w.issue_txn(txn(ChiReqOp::ReadClean, 0x2000)).unwrap();
    assert!(w.pop_tx_req().is_some());
    w.deactivate().unwrap();
    assert_eq!(w.link_state(), LinkState::Deactivating);

    // A new RXSNP would create a new obligation: refused
    // counted, arrival credit returned (pool whole, one
    // pulse owed), no slot allocated.
    let errors = w.proto_errors;
    assert_eq!(
        w.rx_snp(snp(SnoopOp::Query, 0x3000, 9, false)),
        Err(WireError::LinkDeactivating)
    );
    assert_eq!(w.proto_errors, errors + 1);
    assert_eq!(w.deactivating_refused, 1);
    assert_eq!(w.live_snoops(), 0);
    assert_eq!(w.rx_snp_credit(), 4, "refusal returned its credit");
    assert_eq!(w.take_rx_snp_credit_returns(), 1);
    assert_eq!(w.link_state(), LinkState::Deactivating, "live txn remains");
    cov.hit("new_rxsnp_refused_credit_returned");

    // CompData beats for the live transaction are accepted
    // during Deactivating and assemble the fill.
    w.rx_dat(dat(ChiDatOp::CompData, id, 0b010, 0b00, 0xA0))
        .unwrap();
    w.rx_dat(dat(ChiDatOp::CompData, id, 0b010, 0b10, 0xB0))
        .unwrap();
    assert_eq!(w.rx_dat_accepted, 2);
    assert_eq!(w.take_rx_dat_credit_returns(), 2);
    let done = w.pop_completion().expect("fill completion drains");
    assert!(done.data_valid);
    assert_eq!(done.line_data[0], 0xA0);
    assert_eq!(done.line_data[32], 0xB0);
    assert_eq!(w.link_state(), LinkState::Down);
    assert_eq!(w.link_deactivations_completed, 1);
    cov.hit("live_rxdat_accepted_deactivating");

    cov.close(&[
        "new_rxsnp_refused_credit_returned",
        "live_rxdat_accepted_deactivating",
    ]);
}

#[test]
fn activate_only_from_down_restores_credits() {
    let mut cov = Cov(BTreeSet::new());
    let mut w = up(2);
    let id = w.issue_txn(txn(ChiReqOp::CleanUnique, 0x2000)).unwrap();
    assert!(w.pop_tx_req().is_some());
    assert_eq!(w.tx_credit(TxChannel::Req), 1);

    // Activate while Active is refused counted and does not
    // reset the credit bank under live traffic.
    assert_eq!(w.activate(), Err(WireError::LinkBusy));
    assert_eq!(w.link_activate_refused, 1);
    assert_eq!(w.tx_credit(TxChannel::Req), 1, "credits untouched");
    assert_eq!(w.link_state(), LinkState::Active);
    cov.hit("activate_refused_active");

    w.deactivate().unwrap();
    assert_eq!(w.activate(), Err(WireError::LinkBusy));
    assert_eq!(w.link_activate_refused, 2);
    assert_eq!(w.link_state(), LinkState::Deactivating);
    cov.hit("activate_refused_deactivating");

    w.rx_rsp(rsp(ChiRspOp::Comp, id, 0b010)).unwrap();
    assert_eq!(w.take_rx_rsp_credit_returns(), 1);
    assert!(w.pop_completion().is_some());
    assert_eq!(w.link_state(), LinkState::Down);

    // Activation from Down restores every pool to the cap
    // with nothing owed, and traffic flows again. No live
    // identity survived Down, so the reset strands nothing.
    w.activate().unwrap();
    assert_eq!(w.link_activations, 2);
    for ch in [TxChannel::Req, TxChannel::Rsp, TxChannel::Dat] {
        assert_eq!(w.tx_credit(ch), 2, "TX pool restored to cap");
    }
    assert_eq!(w.rx_snp_credit(), 2);
    assert_eq!(w.rx_rsp_credit(), 2);
    assert_eq!(w.rx_dat_credit(), 2);
    assert_eq!(w.credit_returns_owed(), 0);
    assert_eq!(w.live_snoops() + w.live_txns(), 0);
    let id2 = w.issue_txn(txn(ChiReqOp::CleanUnique, 0x2000)).unwrap();
    assert!(w.pop_tx_req().is_some());
    w.rx_rsp(rsp(ChiRspOp::Comp, id2, 0b010)).unwrap();
    assert!(w.pop_completion().is_some());
    cov.hit("activate_from_down_restores_credits");

    cov.close(&[
        "activate_refused_active",
        "activate_refused_deactivating",
        "activate_from_down_restores_credits",
    ]);
}

#[test]
fn channel_independence_stalled_txdat_does_not_block_txrsp_drain() {
    let mut cov = Cov(BTreeSet::new());
    // Cap 1: every channel pool is one deep.
    let mut w = up(1);
    let a = w.rx_snp(snp(SnoopOp::Unique, 0x2000, 7, true)).unwrap();
    w.on_snoop_resp(snoop_resp(a.snoop_id, Some(0x5A), CohState::Invalid, true))
        .unwrap();
    assert_eq!(w.tx_dat_pending(), 2);
    assert!(w.pop_tx_dat().is_some(), "first beat sends");
    assert_eq!(w.tx_credit(TxChannel::Dat), 0);
    let b = w.rx_snp(snp(SnoopOp::Query, 0x3000, 8, false)).unwrap();
    w.on_snoop_resp(snoop_resp(b.snoop_id, None, CohState::Invalid, false))
        .unwrap();
    assert_eq!(w.tx_rsp_pending(), 1);

    w.deactivate().unwrap();
    assert_eq!(w.link_state(), LinkState::Deactivating);
    // TXDAT is credit-stalled; TXRSP drains anyway.
    assert!(w.pop_tx_dat().is_none(), "held by its own pool");
    let r = RspFlit::decode(w.pop_tx_rsp().expect("TXRSP drains past stalled TXDAT")).unwrap();
    assert_eq!(r.txn_id, 8);
    assert_eq!(w.take_rx_snp_credit_returns(), 2);
    assert_eq!(
        w.link_state(),
        LinkState::Deactivating,
        "one DAT beat remains"
    );
    cov.hit("txrsp_drains_past_stalled_txdat");

    // An RXDAT LCrdReturn during Deactivating replenishes
    // the TXDAT pool and releases the held beat.
    w.rx_dat(DatFlit::lcrd_return(HOME, LOCAL).encode().unwrap())
        .unwrap();
    assert_eq!(w.tx_credit(TxChannel::Dat), 1);
    assert!(w.pop_tx_dat().is_some(), "held beat drains");
    assert_eq!(w.link_state(), LinkState::Deactivating, "owed RXDAT pulse");
    assert_eq!(w.take_rx_dat_credit_returns(), 1);
    assert_eq!(w.link_state(), LinkState::Down);
    assert_eq!(w.link_deactivations_completed, 1);
    cov.hit("lcrd_return_feeds_drain");

    cov.close(&["txrsp_drains_past_stalled_txdat", "lcrd_return_feeds_drain"]);
}

macro_rules! port_sink {
    ($name:ident, $ty:ty, $empty:expr) => {
        #[cl_component]
        struct $name {
            #[state(default = [$empty; 16])]
            pub items: [$ty; 16],
            #[state(default = 0)]
            pub len: usize,
            #[pending]
            pub q: PendingBatch<$ty, 16>,
        }
        impl $name {
            fn construct() -> Self {
                Self::cl_new()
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
                    if self.len < 16 {
                        self.items[self.len] = m;
                        self.len = self.len.wrapping_add(1);
                    }
                }
            }
        }
    };
}
port_sink!(SnoopReqSink, ExtSnoopReq, EXT_SNOOP_REQ_EMPTY);
port_sink!(GrantSink, PermUpgradeGrant, PERM_UPGRADE_GRANT_EMPTY);
port_sink!(UpdateSink, PermUpdate, PERM_UPDATE_EMPTY);
port_sink!(DoneSink, WireTxnDone, WIRE_TXN_DONE_EMPTY);
port_sink!(CritSink, WireCritBeat, WIRE_CRIT_BEAT_EMPTY);
// Sinks for the DVM and NC-endpoint callers the integrated
// port also carries; this suite drives neither.
port_sink!(
    DvmReqSink,
    ExtDvmReq,
    ExtDvmReq {
        dvm_id: 0,
        op: 0,
        part: 0,
        tid: 0,
        addr: 0
    }
);
port_sink!(DvmRespLogSink, ExtDvmResp, ExtDvmResp { dvm_id: 0, op: 0 });
port_sink!(
    EndpointCfgSink,
    EndpointRange,
    EndpointRange {
        base: 0,
        limit: 0,
        space: 0,
        home_node: 0,
        order_domain: 0,
        max_width: 0,
        snoopable: false,
        excl_supported: false,
        force_endpoint_order: false
    }
);

#[test]
fn snoop_port_deactivate_request_state_and_complete_observation() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let mut cov = Cov(BTreeSet::new());
            let mut sim = Sim::new();
            sim.set_sched_seed(42);
            let sp = sim.add_named("snoop_port", SnoopPortCL::construct());
            let sink = sim.add_named("chi_wire_sink", ChiWireSinkCL::construct());
            let req_sink = sim.add_named("req_sink", SnoopReqSink::construct());
            let grant_sink = sim.add_named("grant_sink", GrantSink::construct());
            let update_sink = sim.add_named("update_sink", UpdateSink::construct());
            let done_sink = sim.add_named("done_sink", DoneSink::construct());
            let crit_sink = sim.add_named("crit_sink", CritSink::construct());
            let dvm_req_sink = sim.add_named("dvm_req_sink", DvmReqSink::construct());
            let dvm_log_sink = sim.add_named("dvm_log_sink", DvmRespLogSink::construct());
            let endpoint_sink = sim.add_named("endpoint_sink", EndpointCfgSink::construct());
            {
                let mut p = sp.borrow_mut();
                bind(&mut p.tx_req_out, &sink, ChiWireSinkCL::tx_req_in_ref());
                bind(&mut p.tx_rsp_out, &sink, ChiWireSinkCL::tx_rsp_in_ref());
                bind(&mut p.tx_dat_out, &sink, ChiWireSinkCL::tx_dat_in_ref());
                bind(
                    &mut p.rx_snp_credit_out,
                    &sink,
                    ChiWireSinkCL::credit_in_ref(),
                );
                bind(
                    &mut p.rx_rsp_credit_out,
                    &sink,
                    ChiWireSinkCL::credit_rsp_in_ref(),
                );
                bind(
                    &mut p.rx_dat_credit_out,
                    &sink,
                    ChiWireSinkCL::credit_dat_in_ref(),
                );
                bind(
                    &mut p.link_state_out,
                    &sink,
                    ChiWireSinkCL::link_state_in_ref(),
                );
                bind(
                    &mut p.ext_snoop_req_out,
                    &req_sink,
                    SnoopReqSink::recv_ref(),
                );
                bind(
                    &mut p.perm_upgrade_grant_out,
                    &grant_sink,
                    GrantSink::recv_ref(),
                );
                bind(&mut p.perm_update_out, &update_sink, UpdateSink::recv_ref());
                bind(&mut p.demand_txn_done_out, &done_sink, DoneSink::recv_ref());
                bind(&mut p.demand_crit_out, &crit_sink, CritSink::recv_ref());
                bind(
                    &mut p.ext_dvm_req_out,
                    &dvm_req_sink,
                    DvmReqSink::recv_ref(),
                );
                bind(
                    &mut p.ext_dvm_resp_log_out,
                    &dvm_log_sink,
                    DvmRespLogSink::recv_ref(),
                );
                bind(
                    &mut p.endpoint_cfg_out,
                    &endpoint_sink,
                    EndpointCfgSink::recv_ref(),
                );
                bind(
                    &mut p.warm_shutdown_req_out,
                    &sink,
                    ChiWireSinkCL::warm_shutdown_req_in_ref(),
                );
                bind(
                    &mut p.warm_shutdown_resume_out,
                    &sink,
                    ChiWireSinkCL::warm_shutdown_resume_in_ref(),
                );
            }
            macro_rules! ext {
                ($ty:ty, $callee:expr) => {{
                    let mut caller = Caller::<$ty, ()>::unbound();
                    bind(&mut caller, &sp, $callee);
                    sim.declare_external(&caller);
                    caller
                }};
            }
            let config_in = ext!((u16, u16, u8), SnoopPortCL::chi_config_in_ref());
            let link_in = ext!(bool, SnoopPortCL::chi_link_cmd_in_ref());
            let txn_in = ext!(WireTxnReq, SnoopPortCL::chi_txn_req_in_ref());
            let rsp_in = ext!(u64, SnoopPortCL::rx_rsp_in_ref());
            let ws_done_in = ext!((), SnoopPortCL::warm_shutdown_done_in_ref());
            sim.elaborate().expect("elaborate snoop port");

            let c = config_in.clone();
            sim.tick_with(|| c.call((LOCAL, HOME, 2)));
            let l = link_in.clone();
            sim.tick_with(|| l.call(true));
            for _ in 0..5 {
                sim.tick();
            }
            assert_eq!(sp.borrow().state_link_state, LinkState::Active);
            assert_eq!(sink.borrow().state_link_state, LinkState::Active);
            cov.hit("port_activate_observed");

            // One live transaction on TXREQ.
            let t = txn_in.clone();
            sim.tick_with(|| t.call(txn(ChiReqOp::CleanUnique, 0x2000)));
            for _ in 0..20 {
                sim.tick();
                if sink.borrow().state_tx_req_count == 1 {
                    break;
                }
            }
            assert_eq!(sink.borrow().state_tx_req_count, 1);
            let id = ReqFlit::decode(sink.borrow().state_last_tx_req)
                .unwrap()
                .txn_id;

            // Deactivate request: warm shutdown first -- PL2
            // quiescence is requested, the link stays Active
            // for copyback/snoop service, nothing deactivates
            // yet. A duplicate deactivate and an activate
            // during the shutdown refuse counted.
            let l = link_in.clone();
            sim.tick_with(|| l.call(false));
            for _ in 0..5 {
                sim.tick();
            }
            assert!(sp.borrow().state_ws_pending);
            assert_eq!(sink.borrow().state_ws_req_count, 1);
            assert_eq!(sp.borrow().state_link_state, LinkState::Active);
            assert_eq!(sp.borrow().state_link_deactivations_completed, 0);
            let l = link_in.clone();
            sim.tick_with(|| l.call(false));
            let l = link_in.clone();
            sim.tick_with(|| l.call(true));
            for _ in 0..5 {
                sim.tick();
            }
            assert_eq!(sp.borrow().state_ws_refused_count, 2);
            assert_eq!(sink.borrow().state_ws_req_count, 1, "no second sequence");
            assert_eq!(sp.borrow().state_link_state, LinkState::Active);
            cov.hit("port_warm_shutdown_pending");

            // A new generic offer during the shutdown is held
            // in the stash: no second TXREQ escapes.
            let t = txn_in.clone();
            sim.tick_with(|| t.call(txn(ChiReqOp::CleanUnique, 0x3000)));
            for _ in 0..10 {
                sim.tick();
            }
            assert_eq!(sink.borrow().state_tx_req_count, 1, "offer held");
            cov.hit("port_offer_held_deactivating");

            // PL2 done deactivates the wire: Deactivating is
            // observed on the state field and the sink, not
            // yet complete while the transaction is live.
            let d = ws_done_in.clone();
            sim.tick_with(|| d.call(()));
            for _ in 0..5 {
                sim.tick();
            }
            assert!(!sp.borrow().state_ws_pending);
            assert_eq!(sp.borrow().state_ws_done_count, 1);
            assert_eq!(sp.borrow().state_link_state, LinkState::Deactivating);
            assert_eq!(sink.borrow().state_link_state, LinkState::Deactivating);
            assert_eq!(sp.borrow().state_link_deactivations_completed, 0);
            assert_eq!(sink.borrow().state_link_deactivation_count, 0);
            cov.hit("port_deactivating_observed");

            // The live response drains the link to Down;
            // completion is counted at the port and the sink.
            let r = rsp_in.clone();
            let comp = rsp(ChiRspOp::Comp, id, 0b010);
            sim.tick_with(|| r.call(comp));
            for _ in 0..20 {
                sim.tick();
                if sp.borrow().state_link_state == LinkState::Down {
                    break;
                }
            }
            assert_eq!(sp.borrow().state_link_state, LinkState::Down);
            assert_eq!(sp.borrow().state_link_deactivations_completed, 1);
            assert_eq!(sink.borrow().state_link_state, LinkState::Down);
            assert_eq!(sink.borrow().state_link_deactivation_count, 1);
            assert_eq!(sink.borrow().state_tx_req_count, 1, "held offer still held");
            cov.hit("port_deactivation_complete_observed");

            // Re-activation releases the held offer.
            let l = link_in.clone();
            sim.tick_with(|| l.call(true));
            for _ in 0..20 {
                sim.tick();
                if sink.borrow().state_tx_req_count == 2 {
                    break;
                }
            }
            assert_eq!(sp.borrow().state_link_state, LinkState::Active);
            assert_eq!(sink.borrow().state_tx_req_count, 2);
            assert_eq!(
                sink.borrow().state_ws_resume_count,
                2,
                "initial + re-activation resume"
            );
            cov.hit("port_reactivate_releases_offer");

            cov.close(&[
                "port_activate_observed",
                "port_warm_shutdown_pending",
                "port_deactivating_observed",
                "port_offer_held_deactivating",
                "port_deactivation_complete_observed",
                "port_reactivate_releases_offer",
            ]);
        })
        .expect("spawn");
    handle.join().expect("thread panicked");
}
