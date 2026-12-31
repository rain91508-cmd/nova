//! UVM-style verification of NC endpoint-map wiring (PL2
//! spec 6.1/6.2): platform ranges classify NC acceptance,
//! mapped spans take the range order domain/home/width
//! cap, unmapped spans keep the exact fallback seam, and
//! unsupported targets fault before any side effect.
//!
//! Bench: standalone PL2 in demand-wire mode with a fake
//! adapter (owner-correlated completions), plus a legacy-
//! port bench for the over-wide fault and the wire adapter
//! driven directly for TXREQ target routing. Coverage
//! bins are sampled from monitor-observed transfers only.

use nova::cl::pl2_cache::{
    bind_pl2_service_sink, ExtSnoopResp, PL2AckSinkCL, PL2CacheCL, PL2ServiceSinkCL,
    PermUpgradeReq, EXT_SNOOP_RESP_EMPTY,
};
use nova::cl::pl2_chi::{ChiReqOp, CohState};
use nova::cl::pl2_flit::*;
use nova::cl::types::{
    CacheCtrlAck, L1DPL2LoadReq, L1DPL2LoadResp, L1DPL2StoreReq, L1DPL2StoreResp, PL2MemReq,
    PL2MemResp, PL2RefillPush, CACHE_LINE_ZERO, CBO_NONE, DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO,
    PL2_REFILL_PUSH_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};
use std::collections::BTreeSet;

const MT_NORMAL: u8 = 0b001;
const MT_MEM_IO: u8 = 0b010;
const MT_DEV_NC: u8 = 0b101;
const MT_DEV_IO: u8 = 0b111;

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

fn range(base: u64, limit: u64, home_node: u16, order_domain: u16, max_width: u8) -> EndpointRange {
    EndpointRange {
        base,
        limit,
        space: 0,
        home_node,
        order_domain,
        max_width,
        snoopable: false,
        excl_supported: false,
        force_endpoint_order: false,
    }
}

// NUM_NC = 16 so endpoint-record exhaustion (8 records)
// backpressures intake, not the slot table.
type Dut = PL2CacheCL<8, 2, 16, 8, 4, 16, 8, 2, 4, 64, 2, 4, 1, 1, 1>;

macro_rules! sink {
    ($name:ident, $ty:ty, $empty:expr) => {
        #[cl_component]
        struct $name {
            #[state(default = [$empty; 128])]
            pub items: [$ty; 128],
            #[state(default = 0)]
            pub len: usize,
            #[pending]
            pub q: PendingBatch<$ty, 128>,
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
                    if self.len < 128 {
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
    txn_req: CompHandle<TxnReqSink>,
    legacy: CompHandle<LegacySink>,
    load_in: Caller<L1DPL2LoadReq, ()>,
    store_in: Caller<L1DPL2StoreReq, ()>,
    done_in: Caller<WireTxnDone, ()>,
    mem_resp_in: Caller<PL2MemResp, ()>,
    cfg_in: Caller<EndpointRange, ()>,
    next_idx: usize,
    cov: Cov,
}

impl Rig {
    fn new(wire: bool) -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(7);
        let dut = sim.add_named(
            "pl2",
            if wire {
                Dut::construct_demand_wire()
            } else {
                Dut::construct()
            },
        );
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
        let done_in = ext!(WireTxnDone, Dut::chi_txn_done_ref());
        let mem_resp_in = ext!(PL2MemResp, Dut::pl2_mem_resp_ref());
        let cfg_in = ext!(EndpointRange, Dut::endpoint_cfg_in_ref());
        sim.elaborate().expect("elaborate PL2 endpoint bench");
        Rig {
            sim,
            dut,
            load_resp,
            store_resp,
            txn_req,
            legacy,
            load_in,
            store_in,
            done_in,
            mem_resp_in,
            cfg_in,
            next_idx: 1,
            cov: Cov(BTreeSet::new()),
        }
    }

    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.sim.tick();
        }
    }
    fn reqs(&self) -> Vec<WireTxnReq> {
        self.txn_req.borrow().all()
    }
    fn legacy_reqs(&self) -> Vec<PL2MemReq> {
        self.legacy.borrow().all()
    }
    fn cfg_refused(&self) -> u64 {
        self.dut.borrow().state_endpoint_cfg_refused
    }
    fn configure(&mut self, r: EndpointRange) {
        let c = self.cfg_in.clone();
        self.sim.tick_with(|| c.call(r));
        self.ticks(3);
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
    fn store(&mut self, addr: u64, size: u8, data: u64, memory_type: u8, excl: bool) -> usize {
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
    fn wait_req(&mut self, n: usize) -> WireTxnReq {
        for _ in 0..400 {
            let reqs = self.reqs();
            if reqs.len() > n {
                return reqs[n];
            }
            self.sim.tick();
        }
        panic!("wire request {n} timeout, have {:?}", self.reqs());
    }
    /// Assert no (n+1)-th wire request issues within a window.
    fn assert_no_req(&mut self, n: usize) {
        self.ticks(30);
        assert_eq!(
            self.reqs().len(),
            n,
            "unexpected wire issue: {:?}",
            self.reqs()
        );
    }
    fn complete(&mut self, req: WireTxnReq, err: RespErr, data: [u8; 64]) {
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
                state: CohState::Invalid,
                dirty_transfer: false,
                resp_err: err,
                data_valid: req.op == ChiReqOp::ReadNoSnp,
                line_data: data,
                dbid_valid: false,
                dbid: 0,
                read_receipt: false,
            })
        });
        self.ticks(2);
    }
    fn complete_ok(&mut self, req: WireTxnReq) {
        self.complete(req, RespErr::Ok, CACHE_LINE_ZERO);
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
    fn load_count(&self, idx: usize) -> usize {
        self.load_resp
            .borrow()
            .all()
            .iter()
            .filter(|r| r.idx == idx)
            .count()
    }
}

#[test]
fn empty_map_fallback_identical() {
    let mut h = Rig::new(true);
    // Normal NC in different 4 KiB pages: independent
    // endpoints, both issue before either completes, order
    // 0b00, no mapped home.
    let a = h.load(0x1_0000, 4, MT_NORMAL, false);
    let ra = h.wait_req(0);
    let b = h.load(0x1_1000, 4, MT_NORMAL, false);
    let rb = h.wait_req(1);
    assert_eq!((ra.order, ra.tgt_valid), (0, false));
    assert_eq!((rb.order, rb.tgt_valid), (0, false));
    h.complete_ok(ra);
    h.complete_ok(rb);
    assert_eq!(h.wait_load(a).fault, 0);
    assert_eq!(h.wait_load(b).fault, 0);
    h.cov.hit("fallback_page_overlap");

    // Device NC: one conservative domain, Endpoint Order;
    // the second waits for the first completion even at a
    // disjoint address in another page.
    let a = h.load(0x2_0000, 4, MT_DEV_NC, false);
    let ra = h.wait_req(2);
    assert_eq!((ra.order, ra.mem_attr), (0b11, MEM_ATTR_DEVICE));
    let b = h.load(0x2_1000, 4, MT_DEV_NC, false);
    h.assert_no_req(3);
    h.complete_ok(ra);
    let rb = h.wait_req(3);
    assert_eq!(rb.line_addr, 0x2_1000);
    h.complete_ok(rb);
    assert_eq!(h.wait_load(a).fault, 0);
    assert_eq!(h.wait_load(b).fault, 0);
    h.cov.hit("fallback_device_serialize");
    assert!(h.legacy_reqs().is_empty());
    h.cov
        .close(&["fallback_page_overlap", "fallback_device_serialize"]);
}

#[test]
fn mapped_device_endpoints_overlap_and_serialize() {
    let mut h = Rig::new(true);
    // Two device endpoints, distinct order domains/homes.
    h.configure(range(0x10_0000, 0x10_1000, 40, 1, 4));
    h.configure(range(0x10_1000, 0x10_2000, 41, 2, 4));
    assert_eq!(h.cfg_refused(), 0);

    // Same hart, different endpoints (device-NC is not
    // strong-IO): both issue before either completes, each
    // to its mapped home with Endpoint Order.
    let a = h.load(0x10_0000, 4, MT_DEV_NC, false);
    let ra = h.wait_req(0);
    let b = h.load(0x10_1000, 4, MT_DEV_NC, false);
    let rb = h.wait_req(1);
    assert_eq!((ra.tgt_node, ra.tgt_valid, ra.order), (40, true, 0b11));
    assert_eq!((rb.tgt_node, rb.tgt_valid, rb.order), (41, true, 0b11));
    h.cov.hit("mapped_two_endpoints_overlap");

    // Same endpoint: the next ordered issue waits for the
    // preceding ordering indication (completion here).
    let c = h.load(0x10_0004, 4, MT_DEV_NC, false);
    h.assert_no_req(2);
    h.complete_ok(ra);
    let rc = h.wait_req(2);
    assert_eq!((rc.line_addr, rc.tgt_node), (0x10_0004, 40));
    h.cov.hit("mapped_same_endpoint_serialize");
    h.complete_ok(rb);
    h.complete_ok(rc);
    for idx in [a, b, c] {
        assert_eq!(h.wait_load(idx).fault, 0);
    }
    h.cov.close(&[
        "mapped_two_endpoints_overlap",
        "mapped_same_endpoint_serialize",
    ]);
}

#[test]
fn force_endpoint_order_normal_nc() {
    let mut h = Rig::new(true);
    let mut r = range(0x20_0000, 0x20_2000, 42, 3, 8);
    r.force_endpoint_order = true;
    h.configure(r);
    // Normal NC in a forced range: Endpoint Order, no
    // Device attribute, same-endpoint serialization.
    let a = h.load(0x20_0000, 4, MT_NORMAL, false);
    let ra = h.wait_req(0);
    assert_eq!((ra.order, ra.mem_attr, ra.tgt_node), (0b11, 0, 42));
    let b = h.load(0x20_0008, 4, MT_NORMAL, false);
    h.assert_no_req(1);
    h.complete_ok(ra);
    let rb = h.wait_req(1);
    h.complete_ok(rb);
    assert_eq!(h.wait_load(a).fault, 0);
    assert_eq!(h.wait_load(b).fault, 0);
    h.cov.hit("force_endpoint_order");
    h.cov.close(&["force_endpoint_order"]);
}

#[test]
fn max_width_partition_and_device_fault() {
    let mut h = Rig::new(true);
    h.configure(range(0x30_0000, 0x30_1000, 43, 4, 2));
    // Normal NC wider than max_width partitions within the
    // range at the cap (2 + 2) and assembles one result.
    let a = h.load(0x30_0000, 4, MT_NORMAL, false);
    let r0 = h.wait_req(0);
    assert_eq!((r0.line_addr, r0.size, r0.tgt_node), (0x30_0000, 2, 43));
    let mut data = CACHE_LINE_ZERO;
    data[0..2].copy_from_slice(&[0x11, 0x22]);
    h.complete(r0, RespErr::Ok, data);
    let r1 = h.wait_req(1);
    assert_eq!((r1.line_addr, r1.size, r1.tgt_node), (0x30_0002, 2, 43));
    let mut data = CACHE_LINE_ZERO;
    data[0..2].copy_from_slice(&[0x33, 0x44]);
    h.complete(r1, RespErr::Ok, data);
    let resp = h.wait_load(a);
    assert_eq!((resp.fault, resp.data), (0, 0x4433_2211));
    h.cov.hit("max_width_partition");

    // Device wider than the endpoint: one exact transfer
    // or a pre-issue fault; no wire request.
    let b = h.load(0x30_0010, 4, MT_DEV_NC, false);
    let resp = h.wait_load(b);
    assert_ne!(resp.fault, 0);
    h.assert_no_req(2);
    assert_eq!(h.load_count(b), 1, "fault exactly once");
    h.cov.hit("max_width_device_fault");
    h.cov
        .close(&["max_width_partition", "max_width_device_fault"]);
}

#[test]
fn legacy_over_wide_mapped_span_faults() {
    // The legacy port has no partition form: a mapped span
    // wider than the endpoint cap faults before issue
    // instead of one over-wide transfer.
    let mut h = Rig::new(false);
    h.configure(range(0x30_0000, 0x30_1000, 43, 4, 2));
    let a = h.load(0x30_0000, 4, MT_NORMAL, false);
    let resp = h.wait_load(a);
    assert_ne!(resp.fault, 0);
    h.ticks(20);
    assert!(h.legacy_reqs().is_empty(), "no over-wide legacy issue");
    // Within the cap the legacy form issues with the mapped
    // endpoint key/order.
    let b = h.load(0x30_0000, 2, MT_NORMAL, false);
    for _ in 0..200 {
        if !h.legacy_reqs().is_empty() {
            break;
        }
        h.sim.tick();
    }
    let req = h.legacy_reqs()[0];
    assert_eq!((req.paddr, req.size, req.chi_order), (0x30_0000, 2, 0));
    assert_eq!(req.endpoint, (1u64 << 63) | (4u64 << 8));
    let c = h.mem_resp_in.clone();
    h.sim.tick_with(|| {
        c.call(PL2MemResp {
            id: req.id,
            data: CACHE_LINE_ZERO,
            error: false,
            exok: false,
        })
    });
    assert_eq!(h.wait_load(b).fault, 0);
    h.cov.hit("legacy_over_wide_fault");
    h.cov.close(&["legacy_over_wide_fault"]);
}

#[test]
fn snoopable_and_crossing_span_fault_no_side_effect() {
    let mut h = Rig::new(true);
    let mut coherent = range(0x40_0000, 0x40_1000, 44, 5, 8);
    coherent.snoopable = true;
    h.configure(coherent);
    h.configure(range(0x40_1000, 0x40_2000, 45, 6, 8));

    // NC route into a snoopable range faults, no issue.
    let a = h.load(0x40_0000, 4, MT_NORMAL, false);
    assert_ne!(h.wait_load(a).fault, 0);
    h.assert_no_req(0);
    assert_eq!(h.load_count(a), 1);
    h.cov.hit("snoopable_fault");

    // Span crossing the range limit faults (never splits
    // across endpoints), normal and device alike; a span
    // entering the range from outside faults too.
    let b = h.load(0x40_1ffc, 8, MT_NORMAL, false);
    assert_ne!(h.wait_load(b).fault, 0);
    let c = h.store(0x40_1ffc, 8, 1, MT_DEV_NC, false);
    assert_ne!(h.wait_store(c).fault, 0);
    let d = h.load(0x40_0ffc, 8, MT_NORMAL, false);
    assert_ne!(h.wait_load(d).fault, 0);
    h.assert_no_req(0);
    h.cov.hit("crossing_limit_fault");
    h.cov.close(&["snoopable_fault", "crossing_limit_fault"]);
}

#[test]
fn excl_unsupported_fault_vs_monitor_verdict() {
    let mut h = Rig::new(true);
    // Endpoint without exclusive support: fault before
    // issue, distinct from a monitor verdict.
    h.configure(range(0x50_0000, 0x50_1000, 46, 7, 8));
    let mut sup = range(0x50_1000, 0x50_2000, 47, 8, 8);
    sup.excl_supported = true;
    h.configure(sup);

    let a = h.load(0x50_0000, 4, MT_NORMAL, true);
    let resp = h.wait_load(a);
    assert_ne!(resp.fault, 0, "unsupported exclusive faults");
    assert!(!resp.exok);
    h.assert_no_req(0);
    h.cov.hit("excl_unsupported_fault");

    // Supported endpoint, monitor grants nothing: no
    // fault, exok clear (unsupported/lost verdict).
    let b = h.load(0x50_1000, 4, MT_NORMAL, true);
    let rb = h.wait_req(0);
    assert_eq!((rb.excl, rb.tgt_node), (true, 47));
    h.complete(rb, RespErr::Ok, CACHE_LINE_ZERO);
    let resp = h.wait_load(b);
    assert_eq!((resp.fault, resp.exok), (0, false));
    h.cov.hit("excl_monitor_lost");

    // Supported endpoint, monitor grants: exok set.
    let c = h.store(0x50_1000, 4, 9, MT_NORMAL, true);
    let rc = h.wait_req(1);
    assert!(rc.excl);
    h.complete(rc, RespErr::ExOk, CACHE_LINE_ZERO);
    let resp = h.wait_store(c);
    assert_eq!((resp.fault, resp.exok), (0, true));
    h.cov.hit("excl_monitor_grant");
    h.cov.close(&[
        "excl_unsupported_fault",
        "excl_monitor_lost",
        "excl_monitor_grant",
    ]);
}

#[test]
fn configure_while_live_refused() {
    let mut h = Rig::new(true);
    h.configure(range(0x60_0000, 0x60_1000, 48, 9, 4));
    assert_eq!(h.cfg_refused(), 0);
    // Live NC slot: configure refused counted, map
    // unchanged (the new range stays unmapped/fallback).
    let a = h.load(0x60_0000, 4, MT_DEV_NC, false);
    let ra = h.wait_req(0);
    h.configure(range(0x60_1000, 0x60_2000, 49, 10, 4));
    assert_eq!(h.cfg_refused(), 1);
    h.complete_ok(ra);
    assert_eq!(h.wait_load(a).fault, 0);
    h.ticks(5);
    // Idle again: the same range now installs and routes.
    h.configure(range(0x60_1000, 0x60_2000, 49, 10, 4));
    assert_eq!(h.cfg_refused(), 1);
    let b = h.load(0x60_1000, 4, MT_DEV_NC, false);
    let rb = h.wait_req(1);
    assert_eq!((rb.tgt_node, rb.tgt_valid), (49, true));
    h.complete_ok(rb);
    assert_eq!(h.wait_load(b).fault, 0);
    // Invalid (overlapping) range refuses counted too.
    h.ticks(5);
    h.configure(range(0x60_1000, 0x60_2000, 49, 10, 4));
    assert_eq!(h.cfg_refused(), 2);
    h.cov.hit("configure_while_live_refused");
    h.cov.close(&["configure_while_live_refused"]);
}

#[test]
fn endpoint_record_exhaustion_backpressure() {
    let mut h = Rig::new(true);
    // Eight mapped endpoints fill the eight records; all
    // issue (device-NC, distinct domains).
    let mut idxs = Vec::new();
    let mut reqs = Vec::new();
    for i in 0..8u64 {
        h.configure(range(
            0x70_0000 + i * 0x1000,
            0x70_1000 + i * 0x1000,
            50 + i as u16,
            20 + i as u16,
            4,
        ));
    }
    for i in 0..8u64 {
        idxs.push(h.load(0x70_0000 + i * 0x1000, 4, MT_DEV_NC, false));
        reqs.push(h.wait_req(i as usize));
    }
    // A ninth endpoint cannot displace a live record: its
    // intake backpressures (no issue, no response) while
    // all eight live obligations stand.
    let ninth = h.load(0x80_0000, 4, MT_NORMAL, false);
    h.assert_no_req(8);
    assert_eq!(h.load_count(ninth), 0, "held, not faulted/dropped");
    h.cov.hit("record_exhaustion_backpressure");
    // One completion frees a record; the ninth then
    // accepts and issues on the fallback seam.
    h.complete_ok(reqs[0]);
    let r9 = h.wait_req(8);
    assert_eq!((r9.line_addr, r9.tgt_valid), (0x80_0000, false));
    h.complete_ok(r9);
    for r in &reqs[1..] {
        h.complete_ok(*r);
    }
    for idx in idxs {
        assert_eq!(h.wait_load(idx).fault, 0);
    }
    assert_eq!(h.wait_load(ninth).fault, 0);
    h.cov.close(&["record_exhaustion_backpressure"]);
}

#[test]
fn cross_endpoint_strong_io_block() {
    let mut h = Rig::new(true);
    h.configure(range(0x90_0000, 0x90_1000, 60, 30, 4));
    h.configure(range(0x90_1000, 0x90_2000, 61, 31, 4));
    // Older strong-IO (device-IO) to one endpoint blocks a
    // younger strong-IO to a different endpoint until
    // completion, despite distinct domains/homes.
    let a = h.load(0x90_0000, 4, MT_DEV_IO, false);
    let ra = h.wait_req(0);
    let b = h.load(0x90_1000, 4, MT_DEV_IO, false);
    h.assert_no_req(1);
    h.cov.hit("strong_io_cross_endpoint_block");
    h.complete_ok(ra);
    let rb = h.wait_req(1);
    assert_eq!(rb.tgt_node, 61);
    // A younger memory-IO is likewise blocked by a live
    // strong-IO predecessor across endpoints.
    let c = h.load(0x90_0004, 4, MT_MEM_IO, false);
    h.assert_no_req(2);
    h.complete_ok(rb);
    let rc = h.wait_req(2);
    h.complete_ok(rc);
    for idx in [a, b, c] {
        assert_eq!(h.wait_load(idx).fault, 0);
    }
    h.cov.close(&["strong_io_cross_endpoint_block"]);
}

#[test]
fn wire_txreq_home_node_routing() {
    // Adapter level: a mapped NC request targets its
    // endpoint home (TXREQ tgt/return), its completion is
    // accepted only from that node, and an unmapped
    // request keeps the configured default home.
    let mut cov = Cov(BTreeSet::new());
    let mut w = ChiSnoopWire::new(3, 64, 4);
    w.activate().unwrap();
    let mut req = WIRE_TXN_REQ_EMPTY;
    req.op = ChiReqOp::ReadNoSnp;
    req.line_addr = 0x10_0000;
    req.size = 4;
    req.order = 0b11;
    req.mem_attr = MEM_ATTR_DEVICE;
    req.tgt_node = 40;
    req.tgt_valid = true;
    let id = w.issue_txn(req).expect("mapped issue");
    let flit = ReqFlit::decode(w.pop_tx_req().unwrap()).unwrap();
    assert_eq!((flit.tgt_node, flit.return_node), (40, 40));
    cov.hit("txreq_mapped_home");
    // Completion from the default home is the wrong source
    // for this transaction; from the endpoint it lands.
    let wrong = RspFlit {
        qos: 0,
        tgt_node: 3,
        src_node: 64,
        txn_id: id,
        op: ChiRspOp::RespSepData,
        resp: 0,
        resp_err: RespErr::Ok,
        dbid: 0x20,
        pcrd_type: 0,
    }
    .encode()
    .unwrap();
    assert_eq!(w.rx_rsp(wrong), Err(WireError::WrongSource));
    let right = RspFlit {
        qos: 0,
        tgt_node: 3,
        src_node: 40,
        txn_id: id,
        op: ChiRspOp::RespSepData,
        resp: 0,
        resp_err: RespErr::Ok,
        dbid: 0x20,
        pcrd_type: 0,
    }
    .encode()
    .unwrap();
    w.rx_rsp(right).unwrap();
    let mut line = [0u8; 64];
    line[0..4].copy_from_slice(&7u32.to_le_bytes());
    let mut data = [0u64; 4];
    data[0] = u64::from_le_bytes(line[0..8].try_into().unwrap());
    let beat = DatFlit {
        qos: 0,
        tgt_node: 3,
        src_node: 40,
        txn_id: id,
        op: ChiDatOp::DataSepResp,
        resp: 0,
        resp_err: RespErr::Ok,
        dbid: 0x20,
        data_id: 0,
        be: u32::MAX,
        data,
    }
    .encode()
    .unwrap();
    w.rx_dat(beat).unwrap();
    let done = w.pop_completion().expect("completion");
    assert_eq!(done.line_addr, 0x10_0000);
    cov.hit("txreq_mapped_completion_source");

    // Unmapped: default home. A coherent form carrying an
    // endpoint target is malformed.
    let mut req = WIRE_TXN_REQ_EMPTY;
    req.op = ChiReqOp::ReadNoSnp;
    req.line_addr = 0x20_0000;
    req.size = 4;
    let id = w.issue_txn(req).expect("unmapped issue");
    let flit = ReqFlit::decode(w.pop_tx_req().unwrap()).unwrap();
    assert_eq!((flit.tgt_node, flit.return_node), (64, 64));
    let _ = id;
    cov.hit("txreq_default_home");
    let mut bad = WIRE_TXN_REQ_EMPTY;
    bad.op = ChiReqOp::ReadClean;
    bad.line_addr = 0x30_0000;
    bad.tgt_node = 40;
    bad.tgt_valid = true;
    assert_eq!(w.issue_txn(bad), Err(WireError::BadFlit));
    cov.close(&[
        "txreq_mapped_home",
        "txreq_mapped_completion_source",
        "txreq_default_home",
    ]);
}

#[test]
fn composed_snoop_port_endpoint_configure() {
    // Platform binding end to end: a range driven into the
    // composed CPU SnoopPort installs in PL2 (idle NC);
    // the default map is empty.
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let mut sim = Sim::new();
            sim.set_sched_seed(11);
            let cpu: nova::cl::o3_cpu::O3Cpu<1, 32, 16, 16> =
                nova::cl::o3_cpu::O3Cpu::build(&mut sim, "cpu", 1, false);
            let home = sim.add_named("home", nova::tb::chi_home::ChiHomeMemCL::construct());
            nova::tb::chi_home::bind_chi_home(&cpu.snoop_port, &home);
            let mut cfg_in: Caller<EndpointRange, ()> = Caller::unbound();
            bind(
                &mut cfg_in,
                &cpu.snoop_port,
                nova::cl::o3_cpu::SnoopPortCL::endpoint_cfg_in_ref(),
            );
            sim.declare_external(&cfg_in);
            sim.elaborate().expect("elaborate composed cpu + home");
            assert_eq!(cpu.pl2.borrow().state_endpoint_map.range_count(), 0);
            let c = cfg_in.clone();
            sim.tick_with(|| c.call(range(0x10_0000, 0x10_1000, 40, 1, 4)));
            for _ in 0..10 {
                sim.tick();
            }
            let pl2 = cpu.pl2.borrow();
            assert_eq!(pl2.state_endpoint_map.range_count(), 1);
            assert_eq!(pl2.state_endpoint_cfg_refused, 0);
        })
        .expect("spawn");
    handle.join().expect("thread panicked");
}
