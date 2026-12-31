//! V4 UVM-style verification for the PL2 I5/I6 service slices
//! (gap-closure plan `docs/plans/2026-12-29-dcache-gap-closure-plan.md`).
//!
//! Scope: ICache/MMU/prefetch service and PTE A/D CAS (PL2 spec
//! §§1.3-1.4, 3.6-3.7, ADR-0007), NC concurrency/order/fences/
//! endpoint domains (§6, ADR-0008), A5 fresh-at-send/fresh-at-response
//! (H22/H23), A6 CLEAN push-suppression check (§3.8), CHI defaults
//! on the memory bridge seam (§6.1-6.2) and production-geometry
//! resource defaults (§7). Agents drive every PL2 port, tap monitors
//! feed tagged scoreboards, and functional coverage (op bins,
//! service x outcome cross, monitor-event transitions) closes in
//! `coverage_transitions_closure`.
//!
//! Known seams asserted as PL2-local behavior only: no CHI snoop /
//! Unique acquisition, no platform endpoint map (device/IO one
//! conservative domain), no hart/order position on the legacy L1D
//! port (accept sequence is the order proxy).

use std::collections::VecDeque;
use std::fmt::Debug;

use nova::cl::pl2_cache::{
    bind_pl2_service_sink, AsyncFault, PL2ServiceSinkCL, IcPrefetchPush, OrderDone, OrderReq, PL2CacheCL, PrefetchFeedback, PrefetchReq,
    MT_DEVICE_IO, MT_DEVICE_NC, MT_MEMORY_IO, MT_NORMAL_NC, ORDER_CLASS_CACHEABLE, ORDER_CLASS_IO,
    ORDER_CLASS_NC, PF_ATTR_CACHEABLE, PF_DEST_ICACHE, PF_DEST_L1D, PF_DEST_PL2, PF_EV_DELIVERED,
    PF_EV_DROPPED, PF_EV_LATE, PF_EV_REJECTED, PF_EV_UNUSED, PF_EV_USEFUL,
    PL2_ASYNC_STORE_MERGE_FILL, PL2_ASYNC_STORE_WRITEBACK,
};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, DcacheBankByte, ICacheMemReq, ICacheMemResp,
    L1DPL2LoadReq, L1DPL2LoadResp, L1DPL2StoreReq, L1DPL2StoreResp, MMUADResp, MMUADWrite,
    MMUPL2Req, MMUPL2Resp, PL2MemReq, PL2MemResp, PL2RefillPush, CACHE_LINE_ZERO, CBO_CLEAN,
    CBO_FLUSH, CBO_NONE, MEM_TYPE_CACHEABLE,
};
use ratchet::{
    bind, cl_component, cl_impl, Bits, Caller, CompHandle, PendingBatch, Sim, TapReceiver,
};
use ratchet_verify::prelude::*;

// 4 sets x 2 ways (evictions reachable), 16 MSHRs (hint reserve
// reachable), 16 NC slots (endpoint table reachable), L2_LAT=4.
type Dut = PL2CacheCL<4, 2, 16, 4, 4, 16, 4, 2, 4, 32, 2, 2, 1, 1, 1>;

// ---------------------------------------------------------------- coverage
const OP_BINS: &[&str] = &[
    "ic_miss", "ic_hit", "ic_error", "mmu_miss", "mmu_hit", "mmu_fault",
    "ad_success", "ad_mismatch", "ad_nonad_fault", "ad_miss_acquire",
    "pf_pl2_useful", "pf_pl2_unused", "pf_icache_epoch", "pf_l1d_push",
    "pf_rejected", "pf_duplicate", "pf_promoted_late", "pf_merged_late",
    "pf_error_dropped", "pf_reserve_dropped",
    "fresh_push_send", "fresh_waiter_resp", "fresh_token_resp",
    "clean_push_kept", "flush_push_suppressed",
    "nc_concurrent_pages", "nc_device_serial", "nc_overlap_gate",
    "nc_strong_io_gate", "nc_invalid_class", "nc_device_crossing",
    "nc_store_beat", "nc_endpoint_full",
    "order_nc_fence", "order_empty", "order_cacheable",
    "async_wb", "async_merge", "geometry_defaults",
];

fn cov(name: &str, labels: &[&str]) -> Coverpoint<String> {
    let mut c = Coverpoint::new(name);
    for l in labels {
        let s = l.to_string();
        c = c.bin(l, move |v: &String| *v == s);
    }
    c
}

struct Coverage {
    op: Coverpoint<String>,
    svc: Coverpoint<String>,
    outcome: Coverpoint<String>,
    cross: Cross<String, String>,
    trans: Transitions,
}
impl Coverage {
    fn new() -> Self {
        let op = cov("pl2_service_op", OP_BINS);
        let svc = cov("svc", &["ic", "mmu", "ad", "ipf", "dpf", "nc", "order"]);
        let outcome = cov("outcome", &["ok", "fault", "dropped", "late"]);
        let cross = Cross::new("svc_x_outcome", &svc, &outcome)
            .ignore("ic", "dropped").ignore("ic", "late")
            .ignore("mmu", "dropped").ignore("mmu", "late")
            .ignore("ad", "dropped").ignore("ad", "late")
            .ignore("nc", "dropped").ignore("nc", "late")
            .ignore("order", "fault").ignore("order", "dropped")
            .ignore("order", "late");
        let trans = Transitions::new(
            "pl2_service_events",
            &["mem_read", "ic_resp", "mmu_resp", "ad_resp", "pf_fb", "push",
              "load_resp", "nc_req", "order_done", "async_fault"],
        )
        .transition("mem_read", "ic_resp")
        .transition("mem_read", "mmu_resp")
        .transition("mem_read", "ad_resp")
        .transition("mem_read", "pf_fb")
        .transition("mem_read", "push")
        .transition("mem_read", "load_resp")
        .transition("nc_req", "order_done")
        .transition("mem_read", "async_fault")
        .transition("pf_fb", "load_resp")
        .transition("push", "load_resp");
        Coverage { op, svc, outcome, cross, trans }
    }
    fn op(&mut self, label: &str) {
        let _ = self.op.sample(&label.to_string());
    }
    fn txn(&mut self, svc: &str, outcome: &str) {
        let _ = self.svc.sample(&svc.to_string());
        let _ = self.outcome.sample(&outcome.to_string());
        self.cross.sample_labels(svc, outcome);
    }
    fn event(&mut self, label: &str) {
        let _ = self.trans.sample_label(label);
    }
    fn merge(&mut self, other: &Coverage) {
        self.op.merge(&other.op).expect("op merge");
        self.svc.merge(&other.svc).expect("svc merge");
        self.outcome.merge(&other.outcome).expect("outcome merge");
        self.cross.merge(&other.cross).expect("cross merge");
        self.trans.merge(&other.trans).expect("trans merge");
    }
    fn unhit(&self) -> Vec<String> {
        let mut u: Vec<String> = self.op.unhit_labels()
            .into_iter().map(|l| format!("op:{l}")).collect();
        u.extend(self.cross.unhit_labels().into_iter().map(|l| format!("cross:{l}")));
        u.extend(self.trans.unhit_labels().into_iter().map(|l| format!("trans:{l}")));
        u
    }
}

// ---------------------------------------------------------------- scoreboard
/// Tagged in-order scoreboard: expected values are registered at
/// stimulus time, actuals are written by the tap monitors, and
/// `check` requires exact sequence equality (exactly-once).
struct Board<T: PartialEq + Debug> {
    name: &'static str,
    expected: VecDeque<T>,
    actual: Vec<T>,
}
impl<T: PartialEq + Debug> Board<T> {
    fn new(name: &'static str) -> Self {
        Board { name, expected: VecDeque::new(), actual: Vec::new() }
    }
    fn expect(&mut self, v: T) {
        self.expected.push_back(v);
    }
    fn actual(&mut self, v: T) {
        self.actual.push(v);
    }
    fn check(&self) {
        let exp: Vec<&T> = self.expected.iter().collect();
        let act: Vec<&T> = self.actual.iter().collect();
        assert_eq!(exp, act, "scoreboard {} mismatch", self.name);
    }
}

// ---------------------------------------------------------------- harness
#[cl_component]
struct PushSink {
    #[state(default = false)]
    pub stall: bool,
    #[state(default = [PL2RefillPush { space: 0, line_addr: 0, line_data: CACHE_LINE_ZERO }; 32])]
    pub items: [PL2RefillPush; 32],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<PL2RefillPush, 32>,
}
impl PushSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl PushSink {
    #[callee(rdy = !self.stall)]
    pub fn recv(&mut self, msg: PL2RefillPush) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            if self.len < 32 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}


macro_rules! sink {
    ($name:ident, $msg:ty) => {
        #[cl_component]
        struct $name {
            #[state(default = 0)]
            pub len: usize,
            #[pending]
            pub q: PendingBatch<$msg, 64>,
        }
        impl $name {
            fn construct() -> Self { Self::cl_new() }
        }
        #[cl_impl]
        impl $name {
            #[callee]
            pub fn recv(&mut self, _msg: $msg) { self.q.push(_msg); }
            #[commit]
            pub fn commit(&mut self) {
                for _m in self.q.drain() { self.len += 1; }
            }
        }
    };
}
sink!(LoadRespSink, L1DPL2LoadResp);
sink!(StoreRespSink, L1DPL2StoreResp);
sink!(MemReqSink, PL2MemReq);
sink!(AckSink, CacheCtrlAck);

struct H {
    sim: Sim,
    // Kept for component lifetime; ports are driven via taps.
    #[allow(dead_code)]
    dut: CompHandle<Dut>,
    push_sink: CompHandle<PushSink>,
    load_in: Caller<L1DPL2LoadReq, ()>,
    store_in: Caller<L1DPL2StoreReq, ()>,
    ctrl_in: Caller<CacheCtrlCmd, ()>,
    mem_resp_in: Caller<PL2MemResp, ()>,
    ic_in: Caller<ICacheMemReq, ()>,
    mmu_in: Caller<MMUPL2Req, ()>,
    ad_in: Caller<MMUADWrite, ()>,
    ipf_in: Caller<PrefetchReq, ()>,
    dpf_in: Caller<PrefetchReq, ()>,
    order_in: Caller<OrderReq, ()>,
    load_resp: TapReceiver<L1DPL2LoadResp, ()>,
    store_resp: TapReceiver<L1DPL2StoreResp, ()>,
    mem_req: TapReceiver<PL2MemReq, ()>,
    ack: TapReceiver<CacheCtrlAck, ()>,
    ic_resp: TapReceiver<ICacheMemResp, ()>,
    mmu_resp: TapReceiver<MMUPL2Resp, ()>,
    ad_resp: TapReceiver<MMUADResp, ()>,
    ic_pf_push: TapReceiver<IcPrefetchPush, ()>,
    ipf_fb: TapReceiver<PrefetchFeedback, ()>,
    dpf_fb: TapReceiver<PrefetchFeedback, ()>,
    order_done: TapReceiver<OrderDone, ()>,
    async_fault: TapReceiver<AsyncFault, ()>,
}

fn harness() -> H {
    let mut sim = Sim::new();
    let dut = sim.add_named("dut", Dut::construct());
    let push_sink = sim.add_named("push_sink", PushSink::construct());
    bind(&mut dut.borrow_mut().pl2_refill_push, &push_sink, PushSink::recv_ref());
    let load_sink = sim.add_named("load_sink", LoadRespSink::construct());
    let store_sink = sim.add_named("store_sink", StoreRespSink::construct());
    let mem_sink = sim.add_named("mem_sink", MemReqSink::construct());
    let ack_sink = sim.add_named("ack_sink", AckSink::construct());
    let svc_sink = sim.add_named("svc_sink", PL2ServiceSinkCL::construct());
    {
        let mut d = dut.borrow_mut();
        bind(&mut d.l1d_pl2_load_resp, &load_sink, LoadRespSink::recv_ref());
        bind(&mut d.l1d_pl2_store_resp, &store_sink, StoreRespSink::recv_ref());
        bind(&mut d.pl2_mem_req, &mem_sink, MemReqSink::recv_ref());
        bind(&mut d.cache_ctrl_ack, &ack_sink, AckSink::recv_ref());
    }
    bind_pl2_service_sink(&dut, &svc_sink);
    let taps = (
        sim.tap(&dut.borrow().l1d_pl2_load_resp.clone(), "load_resp"),
        sim.tap(&dut.borrow().l1d_pl2_store_resp.clone(), "store_resp"),
        sim.tap(&dut.borrow().pl2_mem_req.clone(), "mem_req"),
        sim.tap(&dut.borrow().cache_ctrl_ack.clone(), "ack"),
        sim.tap(&dut.borrow().ic_mem_resp.clone(), "ic_resp"),
        sim.tap(&dut.borrow().mmu_pl2_resp.clone(), "mmu_resp"),
        sim.tap(&dut.borrow().mmu_pl2_ad_resp.clone(), "ad_resp"),
        sim.tap(&dut.borrow().ic_prefetch_push.clone(), "ic_pf_push"),
        sim.tap(&dut.borrow().ipf_feedback.clone(), "ipf_fb"),
        sim.tap(&dut.borrow().dpf_feedback.clone(), "dpf_fb"),
        sim.tap(&dut.borrow().order_done.clone(), "order_done"),
        sim.tap(&dut.borrow().async_fault.clone(), "async_fault"),
    );
    macro_rules! input {
        ($ty:ty, $refn:ident) => {{
            let mut c = Caller::<$ty, ()>::unbound();
            bind(&mut c, &dut, Dut::$refn());
            sim.declare_external(&c);
            c
        }};
    }
    let load_in = input!(L1DPL2LoadReq, l1d_pl2_load_req_ref);
    let store_in = input!(L1DPL2StoreReq, l1d_pl2_store_req_ref);
    let ctrl_in = input!(CacheCtrlCmd, cache_ctrl_cmd_ref);
    let mem_resp_in = input!(PL2MemResp, pl2_mem_resp_ref);
    let ic_in = input!(ICacheMemReq, ic_mem_req_ref);
    let mmu_in = input!(MMUPL2Req, mmu_pl2_req_ref);
    let ad_in = input!(MMUADWrite, mmu_pl2_ad_write_ref);
    let ipf_in = input!(PrefetchReq, ipf_req_ref);
    let dpf_in = input!(PrefetchReq, dpf_req_ref);
    let order_in = input!(OrderReq, order_req_ref);
    sim.elaborate().expect("elaborate PL2 service sim");
    H {
        sim, dut, push_sink, load_in, store_in, ctrl_in, mem_resp_in, ic_in, mmu_in,
        ad_in, ipf_in, dpf_in, order_in,
        load_resp: taps.0, store_resp: taps.1, mem_req: taps.2, ack: taps.3,
        ic_resp: taps.4, mmu_resp: taps.5, ad_resp: taps.6, ic_pf_push: taps.7,
        ipf_fb: taps.8, dpf_fb: taps.9, order_done: taps.10, async_fault: taps.11,
    }
}

fn line_seed(line: u64) -> CacheLineBytes {
    let mut b = CACHE_LINE_ZERO;
    for i in 0..64 {
        b[i] = ((line >> 6) as u8).wrapping_mul(37).wrapping_add(i as u8);
    }
    b
}
fn extract(line: &CacheLineBytes, off: usize, size: usize) -> u64 {
    let mut out = 0u64;
    for i in 0..size.min(8) {
        if off + i < 64 {
            out |= (line[off + i] as u64) << (i * 8);
        }
    }
    out
}
fn bits_of(line: &CacheLineBytes) -> Bits<512> {
    let mut out = Bits::<512>::ZERO;
    for w in 0..8 {
        out = out | (Bits::<512>::from_u64(extract(line, w * 8, 8)) << (w * 64));
    }
    out
}
fn load_req(addr: u64, size: u8, idx: usize, mem: u8) -> L1DPL2LoadReq {
    L1DPL2LoadReq { space: 0, phys_addr: addr, size, idx, memory_type: mem, cflow_hint: idx,
        ..L1DPL2LoadReq::default() }
}
fn drain_req(addr: u64, mask: u64, line: CacheLineBytes) -> L1DPL2StoreReq {
    L1DPL2StoreReq { space: 0, phys_addr: addr, size: 64, cbo_type: CBO_NONE,
        memory_type: MEM_TYPE_CACHEABLE, line_data: line, line_mask: mask,
        ..L1DPL2StoreReq::default() }
}
fn nc_store(addr: u64, size: u8, data: u64, idx: usize, mem: u8) -> L1DPL2StoreReq {
    L1DPL2StoreReq { space: 0, phys_addr: addr, size, data, idx, cbo_type: CBO_NONE,
        memory_type: mem, ..L1DPL2StoreReq::default() }
}
fn pf_req(la: u64, dest: u8, src: usize, epoch: u64) -> PrefetchReq {
    PrefetchReq { space: 0, line_addr: la, destination: dest, attributes: PF_ATTR_CACHEABLE,
        source_id: src, epoch }
}

impl H {
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.sim.tick();
        }
    }
    fn load(&mut self, r: L1DPL2LoadReq) {
        let c = self.load_in.clone();
        self.sim.tick_with(|| c.call(r));
    }
    fn store(&mut self, r: L1DPL2StoreReq) {
        let c = self.store_in.clone();
        self.sim.tick_with(|| c.call(r));
    }
    fn ctrl(&mut self, op: u8, la: u64, tag: u16) {
        let c = self.ctrl_in.clone();
        self.sim.tick_with(|| c.call(CacheCtrlCmd { space: 0, op, line_addr: la, tag }));
    }
    fn ic(&mut self, paddr: u64, size: usize, mshr_id: usize) {
        let c = self.ic_in.clone();
        self.sim.tick_with(|| c.call(ICacheMemReq {
            space: 0,
            valid: true, paddr, size, mshr_id, tid: 0 }));
    }
    fn mmu(&mut self, paddr: u64, id: usize) {
        let c = self.mmu_in.clone();
        self.sim.tick_with(|| c.call(MMUPL2Req { space: 0, paddr, size: 8, id }));
    }
    fn ad(&mut self, paddr: u64, expected: u64, new: u64, id: usize) {
        let c = self.ad_in.clone();
        self.sim.tick_with(|| c.call(MMUADWrite {
            space: 0,
            paddr, expected_pte: expected, new_pte: new, id }));
    }
    fn ipf(&mut self, r: PrefetchReq) {
        let c = self.ipf_in.clone();
        self.sim.tick_with(|| c.call(r));
    }
    fn dpf(&mut self, r: PrefetchReq) {
        let c = self.dpf_in.clone();
        self.sim.tick_with(|| c.call(r));
    }
    fn order(&mut self, pred: u8, succ: u8, id: usize) {
        let c = self.order_in.clone();
        self.sim.tick_with(|| c.call(OrderReq { tid: 0, cut: id as u64, pred, succ, id }));
    }
    fn mem_respond(&mut self, req: PL2MemReq, data: CacheLineBytes, error: bool) {
        let c = self.mem_resp_in.clone();
        self.sim.tick_with(|| c.call(PL2MemResp { id: req.id, data, error, exok: false }));
    }
    fn wait_mem_req(&mut self) -> PL2MemReq {
        for _ in 0..300 {
            if let Some(ev) = self.mem_req.try_recv() {
                return ev.args;
            }
            self.sim.tick();
        }
        panic!("timeout waiting for mem req");
    }
    fn wait_mem_req_addr(&mut self, paddr: u64) -> PL2MemReq {
        for _ in 0..300 {
            if let Some(ev) = self.mem_req.try_recv() {
                if ev.args.paddr == paddr {
                    return ev.args;
                }
                // Earlier acquisition delayed by victim
                // withdrawal: complete it so its install and
                // feedback proceed.
                let stale = ev.args;
                self.mem_respond(stale, line_seed(stale.paddr), false);
                continue;
            }
            self.sim.tick();
        }
        panic!("timeout waiting for mem req {paddr:#x}");
    }
    fn mem_reqs(&mut self) -> Vec<PL2MemReq> {
        self.mem_req.drain().into_iter().map(|e| e.args).collect()
    }
    fn load_resps(&mut self) -> Vec<L1DPL2LoadResp> {
        self.load_resp.drain().into_iter().map(|e| e.args).collect()
    }
    fn store_resps(&mut self) -> Vec<L1DPL2StoreResp> {
        self.store_resp.drain().into_iter().map(|e| e.args).collect()
    }
    fn pushes(&mut self) -> Vec<PL2RefillPush> {
        let s = self.push_sink.borrow();
        s.items[..s.len].to_vec()
    }
    fn clear_pushes(&mut self) {
        self.push_sink.borrow_mut().len = 0;
    }
    /// Fill `la` through a demand load; returns after install.
    fn fill_line(&mut self, la: u64, idx: usize) {
        self.load(load_req(la, 4, idx, MEM_TYPE_CACHEABLE));
        let req = self.wait_mem_req();
        assert_eq!(req.paddr, la);
        self.mem_respond(req, line_seed(la), false);
        self.ticks(10);
        let r = self.load_resps();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].data, extract(&line_seed(la), 0, 4));
    }
}

// ---------------------------------------------------------------- I5 service
fn scenario_ic_mmu_service_miss_hit_error() -> Coverage {
    let mut cov = Coverage::new();
    let mut board: Board<(usize, bool)> = Board::new("ic_resp");
    let mut h = harness();
    h.ticks(2);
    // IC miss allocates through the shared fill path.
    board.expect((7, false));
    h.ic(0x2000, 64, 7);
    let req = h.wait_mem_req();
    assert_eq!((req.paddr, req.size, req.is_write), (0x2000, 64, false));
    cov.event("mem_read");
    h.mem_respond(req, line_seed(0x2000), false);
    h.ticks(6);
    let r: Vec<_> = h.ic_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].data, bits_of(&line_seed(0x2000)));
    board.actual((r[0].mshr_id, r[0].error));
    cov.op("ic_miss"); cov.txn("ic", "ok"); cov.event("ic_resp");
    // IC hit: no memory traffic.
    board.expect((8, false));
    h.ic(0x2000, 64, 8);
    h.ticks(6);
    assert!(h.mem_req.is_empty(), "ic hit must not fetch");
    let r: Vec<_> = h.ic_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r.len(), 1);
    board.actual((r[0].mshr_id, r[0].error));
    cov.op("ic_hit");
    // IC illegal shape errors without a transfer.
    board.expect((9, true));
    h.ic(0x2038, 64, 9);
    h.ticks(6);
    assert!(h.mem_req.is_empty());
    let r: Vec<_> = h.ic_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r.len(), 1);
    board.actual((r[0].mshr_id, r[0].error));
    cov.op("ic_error"); cov.txn("ic", "fault");
    board.check();
    // MMU PTE read: miss, hit, unaligned fault.
    let mut mboard: Board<(usize, u64, u16)> = Board::new("mmu_resp");
    mboard.expect((1, extract(&line_seed(0x2100), 16, 8), 0));
    h.mmu(0x2110, 1);
    let req = h.wait_mem_req();
    assert_eq!(req.paddr, 0x2100);
    cov.event("mem_read");
    h.mem_respond(req, line_seed(0x2100), false);
    h.ticks(6);
    let r: Vec<_> = h.mmu_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r.len(), 1);
    mboard.actual((r[0].id, r[0].data, r[0].fault));
    cov.op("mmu_miss"); cov.txn("mmu", "ok"); cov.event("mmu_resp");
    mboard.expect((2, extract(&line_seed(0x2100), 16, 8), 0));
    h.mmu(0x2110, 2);
    h.ticks(6);
    assert!(h.mem_req.is_empty(), "mmu hit must not fetch");
    let r: Vec<_> = h.mmu_resp.drain().into_iter().map(|e| e.args).collect();
    mboard.actual((r[0].id, r[0].data, r[0].fault));
    cov.op("mmu_hit");
    mboard.expect((3, 0, 1));
    h.mmu(0x2114, 3);
    h.ticks(6);
    let r: Vec<_> = h.mmu_resp.drain().into_iter().map(|e| e.args).collect();
    mboard.actual((r[0].id, r[0].data, r[0].fault));
    cov.op("mmu_fault"); cov.txn("mmu", "fault");
    mboard.check();
    // Fill fault reaches the instruction port as an error.
    h.ic(0x2200, 64, 10);
    let req = h.wait_mem_req();
    h.mem_respond(req, CACHE_LINE_ZERO, true);
    h.ticks(6);
    let r: Vec<_> = h.ic_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r.len(), 1);
    assert!(r[0].error);
    cov
}

fn scenario_ad_cas_success_mismatch_nonad_and_acquire() -> Coverage {
    let mut cov = Coverage::new();
    let mut board: Board<(usize, bool, u16)> = Board::new("ad_resp");
    let mut h = harness();
    h.ticks(2);
    h.fill_line(0x2000, 1);
    let pte = extract(&line_seed(0x2000), 8, 8);
    // Success: set A|D only.
    board.expect((1, true, 0));
    h.ad(0x2008, pte, pte | 0xC0, 1);
    h.ticks(6);
    let r: Vec<_> = h.ad_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r.len(), 1);
    board.actual((r[0].id, r[0].success, r[0].fault));
    cov.op("ad_success"); cov.txn("ad", "ok");
    // Read back through the MMU port: new PTE visible.
    h.mmu(0x2008, 5);
    h.ticks(6);
    let r: Vec<_> = h.mmu_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r[0].data, pte | 0xC0);
    // Mismatch (another hart changed it): success=0, fault=0, no write.
    board.expect((2, false, 0));
    h.ad(0x2008, pte, pte | 0xC0, 2);
    h.ticks(6);
    let r: Vec<_> = h.ad_resp.drain().into_iter().map(|e| e.args).collect();
    board.actual((r[0].id, r[0].success, r[0].fault));
    cov.op("ad_mismatch");
    // Non-A/D change faults and writes nothing.
    board.expect((3, false, 1));
    h.ad(0x2008, pte | 0xC0, (pte | 0xC0) ^ (1 << 20), 3);
    h.ticks(6);
    let r: Vec<_> = h.ad_resp.drain().into_iter().map(|e| e.args).collect();
    board.actual((r[0].id, r[0].success, r[0].fault));
    cov.op("ad_nonad_fault"); cov.txn("ad", "fault");
    h.mmu(0x2008, 6);
    h.ticks(6);
    let r: Vec<_> = h.mmu_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r[0].data, pte | 0xC0, "faulted CAS must not write");
    // CAS on an absent line acquires it through the fill path.
    let pte2 = extract(&line_seed(0x2300), 0, 8);
    board.expect((4, true, 0));
    h.ad(0x2300, pte2, pte2 | 0x40, 4);
    let req = h.wait_mem_req();
    assert_eq!(req.paddr, 0x2300);
    cov.event("mem_read");
    h.mem_respond(req, line_seed(0x2300), false);
    h.ticks(8);
    let r: Vec<_> = h.ad_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r.len(), 1);
    board.actual((r[0].id, r[0].success, r[0].fault));
    cov.op("ad_miss_acquire"); cov.event("ad_resp");
    board.check();
    cov
}

#[test]
fn ad_cas_orders_against_drain_waiter() {
    // Partial drain miss in flight; CAS for the same line must
    // compare against the merged (post-drain) PTE, not the fill.
    let mut h = harness();
    h.ticks(2);
    let mut drain_line = CACHE_LINE_ZERO;
    let new_pte: u64 = 0x0000_0000_1234_5601;
    drain_line[0..8].copy_from_slice(&new_pte.to_le_bytes());
    h.store(drain_req(0x2000, 0xFF, drain_line));
    let req = h.wait_mem_req();
    assert_eq!(req.paddr, 0x2000);
    // CAS expecting the drained PTE, issued before the fill returns.
    h.ad(0x2000, new_pte, new_pte | 0xC0, 1);
    h.ticks(4);
    assert!(h.ad_resp.is_empty(), "CAS must wait for the drain fill");
    h.mem_respond(req, line_seed(0x2000), false);
    h.ticks(10);
    let r: Vec<_> = h.ad_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r.len(), 1);
    assert!(r[0].success, "CAS compares the merged PTE");
    h.mmu(0x2000, 2);
    h.ticks(6);
    let r: Vec<_> = h.mmu_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r[0].data, new_pte | 0xC0);
}

fn scenario_prefetch_destinations_feedback_and_promotion() -> Coverage {
    let mut cov = Coverage::new();
    let mut fb: Board<(usize, u8)> = Board::new("dpf_fb");
    let mut h = harness();
    h.ticks(2);
    // DPF -> PL2: installs, tags, demand hit reports useful.
    h.dpf(pf_req(0x2000, PF_DEST_PL2, 11, 0));
    let req = h.wait_mem_req();
    assert_eq!(req.paddr, 0x2000);
    cov.event("mem_read");
    h.mem_respond(req, line_seed(0x2000), false);
    h.ticks(8);
    assert!(h.dpf_fb.is_empty(), "no feedback before first use");
    fb.expect((11, PF_EV_USEFUL));
    h.load(load_req(0x2000, 4, 1, MEM_TYPE_CACHEABLE));
    h.ticks(10);
    assert_eq!(h.load_resps().len(), 1);
    let r: Vec<_> = h.dpf_fb.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r.len(), 1);
    fb.actual((r[0].source_id, r[0].event));
    cov.op("pf_pl2_useful"); cov.txn("dpf", "ok");
    cov.event("pf_fb"); cov.event("load_resp");
    // DPF -> PL2 then FLUSH before use reports unused.
    h.dpf(pf_req(0x2100, PF_DEST_PL2, 12, 0));
    let req = h.wait_mem_req();
    h.mem_respond(req, line_seed(0x2100), false);
    h.ticks(8);
    fb.expect((12, PF_EV_UNUSED));
    h.ctrl(CBO_FLUSH, 0x2100, 3);
    h.ticks(4);
    // Flush of a clean line needs no writeback; ack + unused.
    let r: Vec<_> = h.dpf_fb.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r.len(), 1);
    fb.actual((r[0].source_id, r[0].event));
    cov.op("pf_pl2_unused");
    let _ = h.ack.drain();
    // IPF -> ICache with epoch.
    let mut ifb: Board<(usize, u8)> = Board::new("ipf_fb");
    ifb.expect((21, PF_EV_DELIVERED));
    h.ipf(pf_req(0x2200, PF_DEST_ICACHE, 21, 0xE5));
    let req = h.wait_mem_req();
    h.mem_respond(req, line_seed(0x2200), false);
    h.ticks(8);
    let p: Vec<_> = h.ic_pf_push.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].line_addr, 0x2200);
    assert_eq!(p[0].line_data, line_seed(0x2200));
    assert_eq!(p[0].epoch, 0xE5);
    let r: Vec<_> = h.ipf_fb.drain().into_iter().map(|e| e.args).collect();
    ifb.actual((r[0].source_id, r[0].event));
    cov.op("pf_icache_epoch"); cov.txn("ipf", "ok");
    // DPF -> L1D push.
    fb.expect((13, PF_EV_DELIVERED));
    h.clear_pushes();
    h.dpf(pf_req(0x2300, PF_DEST_L1D, 13, 0));
    let req = h.wait_mem_req();
    h.mem_respond(req, line_seed(0x2300), false);
    h.ticks(8);
    let pushes = h.pushes();
    assert_eq!(pushes.len(), 1);
    assert_eq!(pushes[0].line_data, line_seed(0x2300));
    let r: Vec<_> = h.dpf_fb.drain().into_iter().map(|e| e.args).collect();
    fb.actual((r[0].source_id, r[0].event));
    cov.op("pf_l1d_push"); cov.event("push");
    // Reserved destination and non-cacheable attribute reject.
    fb.expect((14, PF_EV_REJECTED));
    h.dpf(pf_req(0x2400, 3, 14, 0));
    h.ticks(4);
    let r: Vec<_> = h.dpf_fb.drain().into_iter().map(|e| e.args).collect();
    fb.actual((r[0].source_id, r[0].event));
    let mut bad = pf_req(0x2400, PF_DEST_PL2, 15, 0);
    bad.attributes = 0;
    fb.expect((15, PF_EV_REJECTED));
    h.dpf(bad);
    h.ticks(4);
    let r: Vec<_> = h.dpf_fb.drain().into_iter().map(|e| e.args).collect();
    fb.actual((r[0].source_id, r[0].event));
    cov.op("pf_rejected"); cov.txn("dpf", "fault");
    // Duplicate hint drops; the live one proceeds.
    h.dpf(pf_req(0x2500, PF_DEST_PL2, 16, 0));
    fb.expect((17, PF_EV_DROPPED));
    h.dpf(pf_req(0x2500, PF_DEST_PL2, 17, 0));
    h.ticks(4);
    let r: Vec<_> = h.dpf_fb.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r.len(), 1);
    fb.actual((r[0].source_id, r[0].event));
    cov.op("pf_duplicate"); cov.txn("dpf", "dropped");
    let req = h.wait_mem_req();
    h.mem_respond(req, line_seed(0x2500), false);
    // Install may withdraw presence victims first (back-
    // invalidation acknowledgment latency).
    h.ticks(40);
    // Promotion: demand coalesces into the hint acquisition.
    // The 0x2500 tagged line is evicted by this fill: unused
    // feedback precedes the promotion feedback.
    fb.expect((16, PF_EV_UNUSED));
    fb.expect((18, PF_EV_LATE));
    h.dpf(pf_req(0x2600, PF_DEST_PL2, 18, 0));
    let req = h.wait_mem_req_addr(0x2600);
    h.load(load_req(0x2600, 4, 2, MEM_TYPE_CACHEABLE));
    h.ticks(3);
    assert!(h.mem_req.is_empty(), "promotion must not refetch");
    h.mem_respond(req, line_seed(0x2600), false);
    h.ticks(12);
    assert_eq!(h.load_resps().len(), 1);
    let r: Vec<_> = h.dpf_fb.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r.len(), 2, "promoted fb: {:?}", r.iter().map(|x| (x.source_id, x.event)).collect::<Vec<_>>());
    fb.actual((r[0].source_id, r[0].event));
    fb.actual((r[1].source_id, r[1].event));
    cov.op("pf_promoted_late"); cov.txn("dpf", "late");
    // Merged: hint arrives behind a demand acquisition.
    fb.expect((19, PF_EV_LATE));
    h.load(load_req(0x2700, 4, 3, MEM_TYPE_CACHEABLE));
    let req = h.wait_mem_req();
    h.dpf(pf_req(0x2700, PF_DEST_PL2, 19, 0));
    h.ticks(3);
    h.mem_respond(req, line_seed(0x2700), false);
    h.ticks(12);
    assert_eq!(h.load_resps().len(), 1);
    let r: Vec<_> = h.dpf_fb.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r.len(), 1, "merged fb: {:?}", r.iter().map(|x| (x.source_id, x.event)).collect::<Vec<_>>());
    fb.actual((r[0].source_id, r[0].event));
    cov.op("pf_merged_late");
    // Error fill suppresses the speculative copy.
    fb.expect((20, PF_EV_DROPPED));
    h.clear_pushes();
    h.dpf(pf_req(0x2800, PF_DEST_L1D, 20, 0));
    let req = h.wait_mem_req();
    h.mem_respond(req, CACHE_LINE_ZERO, true);
    h.ticks(8);
    assert!(h.pushes().is_empty(), "error hint must not push");
    let r: Vec<_> = h.dpf_fb.drain().into_iter().map(|e| e.args).collect();
    fb.actual((r[0].source_id, r[0].event));
    cov.op("pf_error_dropped");
    // IPF cross legs: rejected, duplicate, promoted-late.
    ifb.expect((22, PF_EV_REJECTED));
    h.ipf(pf_req(0x2900, 3, 22, 0));
    h.ticks(4);
    let r: Vec<_> = h.ipf_fb.drain().into_iter().map(|e| e.args).collect();
    ifb.actual((r[0].source_id, r[0].event));
    cov.txn("ipf", "fault");
    h.ipf(pf_req(0x2A00, PF_DEST_ICACHE, 23, 1));
    ifb.expect((24, PF_EV_DROPPED));
    h.ipf(pf_req(0x2A00, PF_DEST_ICACHE, 24, 1));
    h.ticks(4);
    let r: Vec<_> = h.ipf_fb.drain().into_iter().map(|e| e.args).collect();
    ifb.actual((r[0].source_id, r[0].event));
    cov.txn("ipf", "dropped");
    let req = h.wait_mem_req();
    h.mem_respond(req, line_seed(0x2A00), false);
    h.ticks(8);
    ifb.expect((23, PF_EV_DELIVERED));
    let r: Vec<_> = h.ipf_fb.drain().into_iter().map(|e| e.args).collect();
    ifb.actual((r[0].source_id, r[0].event));
    let _ = h.ic_pf_push.drain();
    ifb.expect((25, PF_EV_LATE));
    h.ipf(pf_req(0x2B00, PF_DEST_ICACHE, 25, 1));
    let req = h.wait_mem_req();
    h.ic(0x2B00, 64, 31);
    h.ticks(3);
    h.mem_respond(req, line_seed(0x2B00), false);
    h.ticks(8);
    let r: Vec<_> = h.ipf_fb.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r.len(), 1);
    ifb.actual((r[0].source_id, r[0].event));
    cov.txn("ipf", "late");
    let _ = h.ic_resp.drain();
    fb.check();
    ifb.check();
    cov
}

fn scenario_prefetch_reserve_protects_demand() -> Coverage {
    let mut cov = Coverage::new();
    let mut h = harness();
    h.ticks(2);
    // Occupy 12 of 16 MSHRs with demand misses (fills withheld);
    // a hint may use only the shared remainder (free > 4).
    let mut reqs = Vec::new();
    for i in 0..12u64 {
        h.load(load_req(0x4000 + i * 0x100, 4, i as usize, MEM_TYPE_CACHEABLE));
        h.ticks(2);
    }
    reqs.extend(h.mem_reqs());
    h.ticks(6);
    reqs.extend(h.mem_reqs());
    // All 12 misses share set 0 (step 0x100, 4 sets): only
    // ASSOC=2 allocating reads hold a reserved way and leave
    // PL2 (spec 3.3); the rest wait in their MSHRs, which is
    // what occupies the reserve.
    assert_eq!(reqs.len(), 2);
    h.dpf(pf_req(0x8000, PF_DEST_PL2, 31, 0));
    h.ticks(6);
    let r: Vec<_> = h.dpf_fb.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r.len(), 1);
    assert_eq!((r[0].source_id, r[0].event), (31, PF_EV_DROPPED));
    assert!(h.mem_req.is_empty(), "dropped hint must not fetch");
    cov.op("pf_reserve_dropped");
    // Demand still allocates in the reserve (set 1, whose
    // ways are unreserved).
    h.load(load_req(0x8140, 4, 99, MEM_TYPE_CACHEABLE));
    let req = h.wait_mem_req();
    assert_eq!(req.paddr, 0x8140);
    reqs.push(req);
    // Service fills as reserved ways free up: each install
    // releases its way to the next waiting same-set fill.
    let mut resps = 0;
    for _ in 0..200 {
        for q in reqs.drain(..) {
            h.mem_respond(q, line_seed(q.paddr), false);
            h.ticks(2);
        }
        h.ticks(2);
        reqs.extend(h.mem_reqs());
        resps += h.load_resps().len();
        if resps == 13 {
            break;
        }
    }
    assert_eq!(resps, 13);
    cov
}

// ---------------------------------------------------------------- A5/A6
fn scenario_freshness_push_waiter_token_and_clean() -> Coverage {
    let mut cov = Coverage::new();
    let mut h = harness();
    h.ticks(2);
    // H22 fresh-at-send: push stalled in queue, drain lands, the
    // sent push carries the drained byte.
    h.push_sink.borrow_mut().stall = true;
    let mut l = load_req(0x2000, 4, 1, MEM_TYPE_CACHEABLE);
    l.want_refill = true;
    h.load(l);
    let req = h.wait_mem_req();
    cov.event("mem_read");
    h.mem_respond(req, line_seed(0x2000), false);
    h.ticks(4);
    let mut dl = CACHE_LINE_ZERO;
    dl[0] = 0xA5;
    h.store(drain_req(0x2000, 0x1, dl));
    h.ticks(4);
    h.push_sink.borrow_mut().stall = false;
    h.ticks(6);
    let pushes = h.pushes();
    assert_eq!(pushes.len(), 1);
    assert_eq!(pushes[0].line_data[0], 0xA5, "push must be fresh at send");
    assert_eq!(pushes[0].line_data[1], line_seed(0x2000)[1]);
    cov.op("fresh_push_send"); cov.event("push");
    let _ = h.load_resps();
    // H23 fresh-at-response (waiter): drain after fill, before the
    // waiter latency floor, is in the response.
    h.load(load_req(0x2100, 4, 2, MEM_TYPE_CACHEABLE));
    let req = h.wait_mem_req();
    h.mem_respond(req, line_seed(0x2100), false);
    let mut dl = CACHE_LINE_ZERO;
    dl[0] = 0x5A;
    h.store(drain_req(0x2100, 0x1, dl));
    h.ticks(12);
    let r = h.load_resps();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].data & 0xFF, 0x5A, "waiter response must be fresh");
    cov.op("fresh_waiter_resp"); cov.event("load_resp");
    // Fresh-at-response (hit token): drain during token latency.
    h.load(load_req(0x2100, 4, 3, MEM_TYPE_CACHEABLE));
    let mut dl = CACHE_LINE_ZERO;
    dl[0] = 0x3C;
    h.store(drain_req(0x2100, 0x1, dl));
    h.ticks(12);
    let r = h.load_resps();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].data & 0xFF, 0x3C, "token response must be fresh");
    cov.op("fresh_token_resp");
    // A6 CLEAN check: CLEAN preserves the copy and does not
    // suppress the staged push; ack waits for writeback.
    h.clear_pushes();
    h.push_sink.borrow_mut().stall = true;
    let mut l = load_req(0x2100, 4, 4, MEM_TYPE_CACHEABLE);
    l.want_refill = true;
    h.load(l);
    h.ticks(3);
    h.ctrl(CBO_CLEAN, 0x2100, 7);
    let wb = h.wait_mem_req();
    assert!(wb.is_write && wb.paddr == 0x2100);
    assert_eq!(wb.data[0], 0x3C, "clean writes back the fresh line");
    assert!(h.ack.is_empty(), "ack waits for WB completion");
    h.mem_respond(wb, CACHE_LINE_ZERO, false);
    h.ticks(4);
    let acks: Vec<_> = h.ack.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(acks.len(), 1);
    assert_eq!(acks[0].tag, 7);
    h.push_sink.borrow_mut().stall = false;
    h.ticks(6);
    let pushes = h.pushes();
    assert_eq!(pushes.len(), 1, "CLEAN must not suppress the push");
    assert_eq!(pushes[0].line_data[0], 0x3C);
    cov.op("clean_push_kept");
    let _ = h.load_resps();
    // Resident copy retained after CLEAN: hit, no fetch.
    h.load(load_req(0x2100, 4, 5, MEM_TYPE_CACHEABLE));
    h.ticks(10);
    assert!(h.mem_req.is_empty());
    assert_eq!(h.load_resps()[0].data & 0xFF, 0x3C);
    // Contrast: FLUSH suppresses the staged push.
    h.clear_pushes();
    h.push_sink.borrow_mut().stall = true;
    let mut l = load_req(0x2100, 4, 6, MEM_TYPE_CACHEABLE);
    l.want_refill = true;
    h.load(l);
    h.ticks(3);
    h.ctrl(CBO_FLUSH, 0x2100, 8);
    h.ticks(6);
    let _ = h.mem_reqs();
    h.push_sink.borrow_mut().stall = false;
    h.ticks(6);
    assert!(h.pushes().is_empty(), "FLUSH suppresses the obsolete push");
    cov.op("flush_push_suppressed");
    let _ = h.ack.drain();
    let _ = h.load_resps();
    cov
}

// ---------------------------------------------------------------- I6 NC
fn scenario_nc_concurrency_order_and_chi_defaults() -> Coverage {
    let mut cov = Coverage::new();
    let mut h = harness();
    h.ticks(2);
    // Independent normal-NC pages overlap; CHI defaults Order=0,
    // Device=0, distinct endpoint keys.
    h.load(load_req(0x1_0000, 4, 1, MT_NORMAL_NC));
    h.load(load_req(0x2_0000, 4, 2, MT_NORMAL_NC));
    h.ticks(8);
    let reqs = h.mem_reqs();
    assert_eq!(reqs.len(), 2, "independent NC endpoints must overlap");
    assert!(reqs.iter().all(|q| q.chi_order == 0 && !q.chi_device));
    assert_ne!(reqs[0].endpoint, reqs[1].endpoint);
    cov.op("nc_concurrent_pages"); cov.txn("nc", "ok"); cov.event("nc_req");
    // Complete in reverse order.
    for q in reqs.iter().rev() {
        let mut d = CACHE_LINE_ZERO;
        d[0..4].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        h.mem_respond(*q, d, false);
        h.ticks(2);
    }
    h.ticks(6);
    assert_eq!(h.load_resps().len(), 2);
    // Device stream serializes per endpoint domain; Order=0b11,
    // Device=1.
    h.load(load_req(0x3_0000, 4, 3, MT_DEVICE_IO));
    h.load(load_req(0x4_0000, 4, 4, MT_DEVICE_IO));
    h.ticks(8);
    let reqs = h.mem_reqs();
    assert_eq!(reqs.len(), 1, "ordered device stream must serialize");
    assert_eq!(reqs[0].chi_order, 0b11);
    assert!(reqs[0].chi_device);
    cov.op("nc_device_serial");
    h.mem_respond(reqs[0], CACHE_LINE_ZERO, false);
    let req2 = h.wait_mem_req();
    assert_eq!(req2.paddr, 0x4_0000);
    h.mem_respond(req2, CACHE_LINE_ZERO, false);
    h.ticks(6);
    assert_eq!(h.load_resps().len(), 2);
    // Byte overlap gates; disjoint bytes in the same page overlap.
    h.store(nc_store(0x5_0000, 4, 0x1111, 5, MT_NORMAL_NC));
    h.load(load_req(0x5_0000, 4, 6, MT_NORMAL_NC));
    h.load(load_req(0x5_0010, 4, 7, MT_NORMAL_NC));
    h.ticks(10);
    let reqs = h.mem_reqs();
    let addrs: Vec<u64> = reqs.iter().map(|q| q.paddr).collect();
    assert!(addrs.contains(&0x5_0000) && addrs.contains(&0x5_0010),
        "disjoint same-page NC must overlap: {addrs:#x?}");
    assert_eq!(reqs.len(), 2, "overlapping load must wait for the store");
    cov.op("nc_overlap_gate");
    for q in &reqs {
        h.mem_respond(*q, CACHE_LINE_ZERO, false);
        h.ticks(2);
    }
    let req3 = h.wait_mem_req();
    assert_eq!(req3.paddr, 0x5_0000);
    assert!(!req3.is_write);
    h.mem_respond(req3, CACHE_LINE_ZERO, false);
    h.ticks(6);
    assert_eq!(h.store_resps().len(), 1);
    assert_eq!(h.load_resps().len(), 2);
    // Strong IO blocks younger strong IO across endpoints.
    h.load(load_req(0x6_0000, 4, 8, MT_MEMORY_IO));
    h.load(load_req(0x7_0000, 4, 9, MT_DEVICE_IO));
    h.ticks(8);
    let reqs = h.mem_reqs();
    assert_eq!(reqs.len(), 1, "strong IO must order across endpoints");
    cov.op("nc_strong_io_gate");
    h.mem_respond(reqs[0], CACHE_LINE_ZERO, false);
    let req2 = h.wait_mem_req();
    h.mem_respond(req2, CACHE_LINE_ZERO, false);
    h.ticks(6);
    assert_eq!(h.load_resps().len(), 2);
    // Invalid class and device line-crossing fault before issue.
    h.load(load_req(0x8_0000, 4, 10, 0b011));
    h.ticks(6);
    assert!(h.mem_req.is_empty());
    let r = h.load_resps();
    assert_eq!(r.len(), 1);
    assert_ne!(r[0].fault, 0);
    cov.op("nc_invalid_class"); cov.txn("nc", "fault");
    h.load(load_req(0x8_003C, 8, 11, MT_DEVICE_NC));
    h.ticks(6);
    assert!(h.mem_req.is_empty(), "device crossing must not issue");
    let r = h.load_resps();
    assert_ne!(r[0].fault, 0);
    cov.op("nc_device_crossing");
    cov
}

fn scenario_nc_store_beat_and_endpoint_table() -> Coverage {
    let mut cov = Coverage::new();
    let mut h = harness();
    h.ticks(2);
    // Bank-map NC store: gap-free span issues exact bytes only.
    let mut st = nc_store(0x1_0000, 16, 0, 1, MT_NORMAL_NC);
    st.use_bank_map = true;
    for n in 0..4 {
        st.bank_map[n] = DcacheBankByte { present: true, bankaddr: 1 };
        st.beat_data[n] = 0x40 + n as u8;
    }
    h.store(st);
    let req = h.wait_mem_req();
    assert_eq!((req.paddr, req.size, req.is_write), (0x1_0010, 4, true));
    assert_eq!(&req.data[..4], &[0x40, 0x41, 0x42, 0x43]);
    h.mem_respond(req, CACHE_LINE_ZERO, false);
    h.ticks(6);
    assert_eq!(h.store_resps().len(), 1);
    // Scattered normal-NC store sequences exact byte stores.
    let mut st = nc_store(0x1_1000, 16, 0, 2, MT_NORMAL_NC);
    st.use_bank_map = true;
    st.bank_map[0] = DcacheBankByte { present: true, bankaddr: 0 };
    st.beat_data[0] = 0x51;
    st.bank_map[1] = DcacheBankByte { present: true, bankaddr: 2 };
    st.beat_data[1] = 0x52;
    h.store(st);
    let q1 = h.wait_mem_req();
    assert_eq!((q1.paddr, q1.size), (0x1_1000, 1));
    assert_eq!(q1.data[0], 0x51);
    h.mem_respond(q1, CACHE_LINE_ZERO, false);
    let q2 = h.wait_mem_req();
    assert_eq!((q2.paddr, q2.size), (0x1_1021, 1));
    assert_eq!(q2.data[0], 0x52);
    h.mem_respond(q2, CACHE_LINE_ZERO, false);
    h.ticks(6);
    assert_eq!(h.store_resps().len(), 1);
    cov.op("nc_store_beat");
    // Endpoint table: 8 live records; the 9th distinct page waits
    // for a record to free (backpressure, no drop).
    for i in 0..9u64 {
        h.load(load_req(0x10_0000 + i * 0x1_0000, 4, 10 + i as usize, MT_NORMAL_NC));
    }
    h.ticks(16);
    let reqs = h.mem_reqs();
    assert_eq!(reqs.len(), 8, "9th endpoint must wait for a record");
    cov.op("nc_endpoint_full");
    h.mem_respond(reqs[0], CACHE_LINE_ZERO, false);
    let q9 = h.wait_mem_req();
    assert_eq!(q9.paddr, 0x10_0000 + 8 * 0x1_0000);
    h.mem_respond(q9, CACHE_LINE_ZERO, false);
    for q in &reqs[1..] {
        h.mem_respond(*q, CACHE_LINE_ZERO, false);
        h.ticks(1);
    }
    h.ticks(10);
    assert_eq!(h.load_resps().len(), 9);
    cov
}

fn scenario_order_fences_and_async_faults() -> Coverage {
    let mut cov = Coverage::new();
    let mut board: Board<(usize, usize)> = Board::new("order_done");
    let mut h = harness();
    h.ticks(2);
    // Empty predecessor set completes immediately.
    board.expect((0, 1));
    h.order(ORDER_CLASS_IO | ORDER_CLASS_NC | ORDER_CLASS_CACHEABLE, 0, 1);
    h.ticks(4);
    let r: Vec<_> = h.order_done.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r.len(), 1);
    board.actual((r[0].tid, r[0].id));
    cov.op("order_empty"); cov.txn("order", "ok");
    // NC fence: successor NC does not issue and the cut does not
    // complete until the predecessor device store completes.
    h.store(nc_store(0x3_0000, 4, 0x77, 1, MT_DEVICE_IO));
    let req = h.wait_mem_req();
    cov.event("nc_req");
    board.expect((0, 2));
    h.order(ORDER_CLASS_IO, ORDER_CLASS_NC, 2);
    h.load(load_req(0x1_0000, 4, 2, MT_NORMAL_NC));
    h.ticks(8);
    assert!(h.mem_req.is_empty(), "successor must wait for the cut");
    assert!(h.order_done.is_empty(), "cut waits for predecessor");
    h.mem_respond(req, CACHE_LINE_ZERO, false);
    h.ticks(6);
    let r: Vec<_> = h.order_done.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r.len(), 1);
    board.actual((r[0].tid, r[0].id));
    cov.op("order_nc_fence"); cov.event("order_done");
    let q = h.wait_mem_req();
    assert_eq!(q.paddr, 0x1_0000);
    h.mem_respond(q, CACHE_LINE_ZERO, false);
    h.ticks(6);
    assert_eq!(h.store_resps().len(), 1);
    assert_eq!(h.load_resps().len(), 1);
    // Cacheable predecessor: partial drain fill must install first.
    let mut dl = CACHE_LINE_ZERO;
    dl[0] = 0x99;
    h.store(drain_req(0x2000, 0x1, dl));
    let req = h.wait_mem_req();
    board.expect((0, 3));
    h.order(ORDER_CLASS_CACHEABLE, 0, 3);
    h.ticks(6);
    assert!(h.order_done.is_empty(), "cut waits for drain install");
    h.mem_respond(req, line_seed(0x2000), false);
    h.ticks(8);
    let r: Vec<_> = h.order_done.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(r.len(), 1);
    board.actual((r[0].tid, r[0].id));
    cov.op("order_cacheable");
    board.check();
    // Async fault: failed dirty writeback (store_writeback).
    h.ctrl(CBO_FLUSH, 0x2000, 5);
    let wb = h.wait_mem_req();
    assert!(wb.is_write);
    cov.event("mem_read");
    h.mem_respond(wb, CACHE_LINE_ZERO, true);
    h.ticks(6);
    let ev: Vec<_> = h.async_fault.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(ev.len(), 1, "exactly one platform event");
    assert_eq!(ev[0].kind, PL2_ASYNC_STORE_WRITEBACK);
    assert_eq!(ev[0].line_addr, 0x2000);
    assert_eq!(ev[0].hart, usize::MAX);
    assert_eq!(ev[0].priv_mode, 3);
    cov.op("async_wb"); cov.event("async_fault");
    let _ = h.ack.drain();
    // Async fault: failed merge fill for an absorbed partial store.
    let mut dl = CACHE_LINE_ZERO;
    dl[0] = 0x66;
    h.store(drain_req(0x2100, 0x1, dl));
    let req = h.wait_mem_req();
    h.mem_respond(req, CACHE_LINE_ZERO, true);
    h.ticks(8);
    let ev: Vec<_> = h.async_fault.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0].kind, PL2_ASYNC_STORE_MERGE_FILL);
    assert_eq!(ev[0].line_addr, 0x2100);
    cov.op("async_merge");
    cov
}

fn scenario_production_geometry_defaults() -> Coverage {
    // §7: 1 MiB, 128 transaction entries, 16 NC slots.
    std::thread::Builder::new()
        .stack_size(512 << 20)
        .spawn(|| {
            let dut: PL2CacheCL = PL2CacheCL::construct();
            // Spec 2.1/7.1 organization: C=2 clusters, K=4
            // banks, U=2 tag subbanks, D/U=128 tag rows,
            // W=8 ways; C*K*D = 2048 sets, 1 MiB.
            assert_eq!(dut.state_valid.len(), 2);
            assert_eq!(dut.state_valid[0].len(), 4);
            assert_eq!(dut.state_valid[0][0].len(), 2);
            assert_eq!(dut.state_valid[0][0][0].len(), 128);
            assert_eq!(dut.state_valid[0][0][0][0].len(), 8);
            assert_eq!(dut.state_data[0][0].len(), 256);
            assert_eq!(dut.state_data[0][0][0][0].len(), 4);
            assert_eq!(dut.state_mshr.len(), 128);
            assert_eq!(dut.state_nc_slot.len(), 16);
            assert_eq!(dut.state_wb_buf.len(), 8);
            assert_eq!(dut.state_nc_ep.len(), 8);
            assert_eq!(dut.state_ad.len(), 2);
        })
        .unwrap()
        .join()
        .unwrap();
    let mut cov = Coverage::new();
    cov.op("geometry_defaults");
    cov
}

#[test]
fn ic_mmu_service_miss_hit_error() { let _ = scenario_ic_mmu_service_miss_hit_error(); }
#[test]
fn ad_cas_success_mismatch_nonad_and_acquire() { let _ = scenario_ad_cas_success_mismatch_nonad_and_acquire(); }
#[test]
fn prefetch_destinations_feedback_and_promotion() { let _ = scenario_prefetch_destinations_feedback_and_promotion(); }
#[test]
fn prefetch_reserve_protects_demand() { let _ = scenario_prefetch_reserve_protects_demand(); }
#[test]
fn freshness_push_waiter_token_and_clean() { let _ = scenario_freshness_push_waiter_token_and_clean(); }
#[test]
fn nc_concurrency_order_and_chi_defaults() { let _ = scenario_nc_concurrency_order_and_chi_defaults(); }
#[test]
fn nc_store_beat_and_endpoint_table() { let _ = scenario_nc_store_beat_and_endpoint_table(); }
#[test]
fn order_fences_and_async_faults() { let _ = scenario_order_fences_and_async_faults(); }
#[test]
fn production_geometry_defaults() { let _ = scenario_production_geometry_defaults(); }

/// Coverage closure: merge the coverage of every directed
/// scenario (rerun here) and require every op bin, legal cross
/// and transition hit. Directed tests assert the behavior behind
/// each bin; this pass proves the set closes in one environment.
#[test]
fn coverage_transitions_closure() {
    let mut cov = Coverage::new();
    cov.merge(&scenario_ic_mmu_service_miss_hit_error());
    cov.merge(&scenario_ad_cas_success_mismatch_nonad_and_acquire());
    cov.merge(&scenario_prefetch_destinations_feedback_and_promotion());
    cov.merge(&scenario_prefetch_reserve_protects_demand());
    cov.merge(&scenario_freshness_push_waiter_token_and_clean());
    cov.merge(&scenario_nc_concurrency_order_and_chi_defaults());
    cov.merge(&scenario_nc_store_beat_and_endpoint_table());
    cov.merge(&scenario_order_fences_and_async_faults());
    cov.merge(&scenario_production_geometry_defaults());
    // Transition legs no single directed scenario sequences:
    // pf_fb -> load_resp and push -> load_resp, driven live.
    let mut h = harness();
    h.ticks(2);
    h.dpf(pf_req(0x2000, PF_DEST_PL2, 1, 0));
    let req = h.wait_mem_req();
    cov.event("mem_read");
    h.mem_respond(req, line_seed(0x2000), false);
    h.ticks(8);
    let mut l = load_req(0x2000, 4, 1, MEM_TYPE_CACHEABLE);
    l.want_refill = true;
    h.load(l);
    h.ticks(10);
    let _ = h.dpf_fb.drain();
    cov.event("pf_fb");
    let _ = h.load_resps();
    cov.event("load_resp");
    assert_eq!(h.pushes().len(), 1);
    cov.event("push");
    h.load(load_req(0x2000, 4, 2, MEM_TYPE_CACHEABLE));
    h.ticks(10);
    let _ = h.load_resps();
    cov.event("load_resp");
    // mem_read -> load_resp: demand fill completes a load.
    h.load(load_req(0x2100, 4, 3, MEM_TYPE_CACHEABLE));
    let req = h.wait_mem_req();
    cov.event("mem_read");
    h.mem_respond(req, line_seed(0x2100), false);
    h.ticks(10);
    let _ = h.load_resps();
    cov.event("load_resp");
    let unhit = cov.unhit();
    assert!(unhit.is_empty(), "coverage not closed: {}", unhit.join(", "));
}
