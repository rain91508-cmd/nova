//! UVM-style verification for PL2 waiter merging (PL2 spec
//! §§2.3, 3.3, 3.10, 7.2): compatible same-line waiters merge
//! into one transaction with identity/order/selection preserved
//! and exactly-once results, incompatible requests are retained
//! and rechecked (never a second same-line acquisition), the
//! waiter list bound backpressures before a second transaction
//! is allocated, a replay of a request that already owns a
//! waiter adds no second waiter, and DemandReserve/WriteReserve
//! admission protects demand and write entries from each other
//! and from prefetch (shared remainder only).
//!
//! Geometry is one spec bank: M=16 transaction entries,
//! DemandReserve=WriteReserve=2, shared remainder 12, 4 waiters
//! per entry (reachable bound), 3 load lanes.

use std::collections::VecDeque;
use std::fmt::Debug;

use nova::cl::pl2_cache::{
    bind_pl2_service_sink, pure, PL2CacheCL, PL2ServiceSinkCL, PrefetchFeedback, PrefetchReq,
    ALLOC_DEMAND, ALLOC_PREFETCH, ALLOC_WRITE, PF_ATTR_CACHEABLE, PF_DEST_PL2, PF_EV_DROPPED,
    PF_EV_LATE,
};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, ICacheMemReq, ICacheMemResp, L1DPL2LoadReq,
    L1DPL2LoadResp, L1DPL2StoreReq, L1DPL2StoreResp, MMUADResp, MMUADWrite, MMUPL2Req, MMUPL2Resp,
    PL2MemReq, PL2MemResp, PL2RefillPush, CACHE_LINE_ZERO, CBO_NONE, MEM_TYPE_CACHEABLE,
};
use ratchet::{
    bind, cl_component, cl_impl, Bits, Caller, CompHandle, PendingBatch, Sim, TapReceiver,
};
use ratchet_verify::prelude::*;

type Dut = PL2CacheCL<16, 2, 16, 4, 4, 4, 8, 3, 4, 64, 2, 4, 2, 2, 1>;

// ---------------------------------------------------------------- coverage
const OP_BINS: &[&str] = &[
    "load_merge",
    "store_merge",
    "svc_merge",
    "incompat_load_store",
    "incompat_store_load",
    "waiter_full",
    "replay_dedup_load",
    "replay_dedup_store",
    "fault_merged",
    "pf_promote_store",
    "pf_promote_ad",
    "pf_merged_late",
    "reserve_demand_held",
    "reserve_write_alloc",
    "reserve_write_held",
    "reserve_demand_alloc",
    "reserve_pf_dropped",
    "reserve_pf_shared",
    "reserve_pure",
];

struct Coverage {
    op: Coverpoint<String>,
    src: Coverpoint<String>,
    outcome: Coverpoint<String>,
    cross: Cross<String, String>,
}
fn cov(name: &str, labels: &[&str]) -> Coverpoint<String> {
    let mut c = Coverpoint::new(name);
    for l in labels {
        let s = l.to_string();
        c = c.bin(l, move |v: &String| *v == s);
    }
    c
}
impl Coverage {
    fn new() -> Self {
        let op = cov("pl2_waiter_op", OP_BINS);
        let src = cov("src", &["load", "store", "ic", "mmu", "ad", "pf"]);
        let outcome = cov(
            "outcome",
            &["merged", "retained", "fault", "dropped", "late"],
        );
        let cross = Cross::new("src_x_outcome", &src, &outcome)
            .ignore("ic", "dropped")
            .ignore("ic", "late")
            .ignore("mmu", "dropped")
            .ignore("mmu", "late")
            .ignore("ad", "dropped")
            .ignore("ad", "retained")
            .ignore("ad", "late")
            .ignore("pf", "fault")
            .ignore("pf", "retained")
            .ignore("pf", "merged")
            .ignore("load", "dropped")
            .ignore("load", "late")
            .ignore("store", "dropped")
            .ignore("store", "late");
        Coverage {
            op,
            src,
            outcome,
            cross,
        }
    }
    fn op(&mut self, label: &str) {
        let _ = self.op.sample(&label.to_string());
    }
    fn txn(&mut self, src: &str, outcome: &str) {
        let _ = self.src.sample(&src.to_string());
        let _ = self.outcome.sample(&outcome.to_string());
        self.cross.sample_labels(src, outcome);
    }
    fn merge(&mut self, other: &Coverage) {
        self.op.merge(&other.op).expect("op merge");
        self.src.merge(&other.src).expect("src merge");
        self.outcome.merge(&other.outcome).expect("outcome merge");
        self.cross.merge(&other.cross).expect("cross merge");
    }
    fn unhit(&self) -> Vec<String> {
        let mut u: Vec<String> = self
            .op
            .unhit_labels()
            .into_iter()
            .map(|l| format!("op:{l}"))
            .collect();
        u.extend(
            self.cross
                .unhit_labels()
                .into_iter()
                .map(|l| format!("cross:{l}")),
        );
        u
    }
}

// ---------------------------------------------------------------- scoreboard
struct Board<T: PartialEq + Debug> {
    name: &'static str,
    expected: VecDeque<T>,
    actual: Vec<T>,
}
impl<T: PartialEq + Debug> Board<T> {
    fn new(name: &'static str) -> Self {
        Board {
            name,
            expected: VecDeque::new(),
            actual: Vec::new(),
        }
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
    #[callee]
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
            fn construct() -> Self {
                Self::cl_new()
            }
        }
        #[cl_impl]
        impl $name {
            #[callee]
            pub fn recv(&mut self, _msg: $msg) {
                self.q.push(_msg);
            }
            #[commit]
            pub fn commit(&mut self) {
                for _m in self.q.drain() {
                    self.len += 1;
                }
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
    #[allow(dead_code)]
    dut: CompHandle<Dut>,
    push_sink: CompHandle<PushSink>,
    load_in: Caller<L1DPL2LoadReq, ()>,
    store_in: Caller<L1DPL2StoreReq, ()>,
    #[allow(dead_code)]
    ctrl_in: Caller<CacheCtrlCmd, ()>,
    mem_resp_in: Caller<PL2MemResp, ()>,
    ic_in: Caller<ICacheMemReq, ()>,
    mmu_in: Caller<MMUPL2Req, ()>,
    ad_in: Caller<MMUADWrite, ()>,
    ipf_in: Caller<PrefetchReq, ()>,
    dpf_in: Caller<PrefetchReq, ()>,
    load_resp: TapReceiver<L1DPL2LoadResp, ()>,
    store_resp: TapReceiver<L1DPL2StoreResp, ()>,
    mem_req: TapReceiver<PL2MemReq, ()>,
    ic_resp: TapReceiver<ICacheMemResp, ()>,
    mmu_resp: TapReceiver<MMUPL2Resp, ()>,
    ad_resp: TapReceiver<MMUADResp, ()>,
    ipf_fb: TapReceiver<PrefetchFeedback, ()>,
    dpf_fb: TapReceiver<PrefetchFeedback, ()>,
}

fn harness() -> H {
    let mut sim = Sim::new();
    let dut = sim.add_named("dut", Dut::construct());
    let push_sink = sim.add_named("push_sink", PushSink::construct());
    bind(
        &mut dut.borrow_mut().pl2_refill_push,
        &push_sink,
        PushSink::recv_ref(),
    );
    let load_sink = sim.add_named("load_sink", LoadRespSink::construct());
    let store_sink = sim.add_named("store_sink", StoreRespSink::construct());
    let mem_sink = sim.add_named("mem_sink", MemReqSink::construct());
    let ack_sink = sim.add_named("ack_sink", AckSink::construct());
    let svc_sink = sim.add_named("svc_sink", PL2ServiceSinkCL::construct());
    {
        let mut d = dut.borrow_mut();
        bind(
            &mut d.l1d_pl2_load_resp,
            &load_sink,
            LoadRespSink::recv_ref(),
        );
        bind(
            &mut d.l1d_pl2_store_resp,
            &store_sink,
            StoreRespSink::recv_ref(),
        );
        bind(&mut d.pl2_mem_req, &mem_sink, MemReqSink::recv_ref());
        bind(&mut d.cache_ctrl_ack, &ack_sink, AckSink::recv_ref());
    }
    bind_pl2_service_sink(&dut, &svc_sink);
    let taps = (
        sim.tap(&dut.borrow().l1d_pl2_load_resp.clone(), "load_resp"),
        sim.tap(&dut.borrow().l1d_pl2_store_resp.clone(), "store_resp"),
        sim.tap(&dut.borrow().pl2_mem_req.clone(), "mem_req"),
        sim.tap(&dut.borrow().ic_mem_resp.clone(), "ic_resp"),
        sim.tap(&dut.borrow().mmu_pl2_resp.clone(), "mmu_resp"),
        sim.tap(&dut.borrow().mmu_pl2_ad_resp.clone(), "ad_resp"),
        sim.tap(&dut.borrow().ipf_feedback.clone(), "ipf_fb"),
        sim.tap(&dut.borrow().dpf_feedback.clone(), "dpf_fb"),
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
    sim.elaborate().expect("elaborate PL2 waiter sim");
    H {
        sim,
        dut,
        push_sink,
        load_in,
        store_in,
        ctrl_in,
        mem_resp_in,
        ic_in,
        mmu_in,
        ad_in,
        ipf_in,
        dpf_in,
        load_resp: taps.0,
        store_resp: taps.1,
        mem_req: taps.2,
        ic_resp: taps.3,
        mmu_resp: taps.4,
        ad_resp: taps.5,
        ipf_fb: taps.6,
        dpf_fb: taps.7,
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
fn load_req(addr: u64, size: u8, idx: usize) -> L1DPL2LoadReq {
    L1DPL2LoadReq {
        space: 0,
        tid: idx % 2,
        order: idx as u64 + 1,
        phys_addr: addr,
        size,
        idx,
        memory_type: MEM_TYPE_CACHEABLE,
        cflow_hint: idx,
        ..L1DPL2LoadReq::default()
    }
}
fn drain_req(addr: u64, mask: u64, line: CacheLineBytes, idx: usize) -> L1DPL2StoreReq {
    L1DPL2StoreReq {
        space: 0,
        tid: 0,
        order: idx as u64 + 1,
        phys_addr: addr,
        size: 64,
        idx,
        cbo_type: CBO_NONE,
        memory_type: MEM_TYPE_CACHEABLE,
        line_data: line,
        line_mask: mask,
        ..L1DPL2StoreReq::default()
    }
}
fn scalar_store(addr: u64, size: u8, data: u64, idx: usize) -> L1DPL2StoreReq {
    L1DPL2StoreReq {
        space: 0,
        tid: 0,
        order: idx as u64 + 1,
        phys_addr: addr,
        size,
        data,
        idx,
        cbo_type: CBO_NONE,
        memory_type: MEM_TYPE_CACHEABLE,
        ..L1DPL2StoreReq::default()
    }
}
fn pf_req(la: u64, src: usize) -> PrefetchReq {
    PrefetchReq {
        space: 0,
        line_addr: la,
        destination: PF_DEST_PL2,
        attributes: PF_ATTR_CACHEABLE,
        source_id: src,
        epoch: 0,
    }
}

impl H {
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.sim.tick();
        }
    }
    fn load(&mut self, r: L1DPL2LoadReq) {
        assert!(self.load_in.rdy(), "load port must accept (held slot free)");
        let c = self.load_in.clone();
        self.sim.tick_with(|| c.call(r));
    }
    fn store(&mut self, r: L1DPL2StoreReq) {
        assert!(
            self.store_in.rdy(),
            "store port must accept (held slot free)"
        );
        let c = self.store_in.clone();
        self.sim.tick_with(|| c.call(r));
    }
    fn ic(&mut self, paddr: u64, mshr_id: usize) {
        let c = self.ic_in.clone();
        self.sim.tick_with(|| {
            c.call(ICacheMemReq {
                space: 0,
                valid: true,
                paddr,
                size: 64,
                mshr_id,
                tid: 0,
            })
        });
    }
    fn mmu(&mut self, paddr: u64, id: usize) {
        let c = self.mmu_in.clone();
        self.sim
            .tick_with(|| c.call(MMUPL2Req { space: 0, paddr, size: 8, id }));
    }
    fn ad(&mut self, paddr: u64, expected: u64, new: u64, id: usize) {
        let c = self.ad_in.clone();
        self.sim.tick_with(|| {
            c.call(MMUADWrite {
                space: 0,
                paddr,
                expected_pte: expected,
                new_pte: new,
                id,
            })
        });
    }
    fn ipf(&mut self, r: PrefetchReq) {
        let c = self.ipf_in.clone();
        self.sim.tick_with(|| c.call(r));
    }
    fn dpf(&mut self, r: PrefetchReq) {
        let c = self.dpf_in.clone();
        self.sim.tick_with(|| c.call(r));
    }
    fn mem_respond(&mut self, req: PL2MemReq, data: CacheLineBytes, error: bool) {
        let c = self.mem_resp_in.clone();
        self.sim.tick_with(|| {
            c.call(PL2MemResp {
                id: req.id,
                data,
                error,
                exok: false,
            })
        });
    }
    fn mem_reqs(&mut self) -> Vec<PL2MemReq> {
        self.mem_req.drain().into_iter().map(|e| e.args).collect()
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
    fn load_resps(&mut self) -> Vec<L1DPL2LoadResp> {
        self.load_resp.drain().into_iter().map(|e| e.args).collect()
    }
    fn store_resps(&mut self) -> Vec<L1DPL2StoreResp> {
        self.store_resp
            .drain()
            .into_iter()
            .map(|e| e.args)
            .collect()
    }
    fn pushes(&mut self) -> Vec<PL2RefillPush> {
        let s = self.push_sink.borrow();
        s.items[..s.len].to_vec()
    }
    /// Respond to every outstanding fill (seed data), including
    /// fills released by held requests as entries retire, until
    /// the memory port is quiet. Returns all responded addrs.
    fn settle_mem(&mut self) -> Vec<u64> {
        let mut done = Vec::new();
        for _ in 0..200 {
            let reqs = self.mem_reqs();
            if reqs.is_empty() {
                self.ticks(4);
                if self.mem_req.is_empty() {
                    return done;
                }
                continue;
            }
            for q in reqs {
                done.push(q.paddr);
                self.mem_respond(q, line_seed(q.paddr), false);
                self.ticks(2);
            }
        }
        panic!("settle_mem did not quiesce");
    }
}

// ---------------------------------------------------------------- scenarios
fn scenario_load_merge_identity_selection() -> Coverage {
    let mut cov = Coverage::new();
    let mut board: Board<(usize, usize, bool, u64, u64, u8)> = Board::new("load_merge");
    let mut h = harness();
    h.ticks(2);
    // Three compatible waiters, distinct identity/order/selection,
    // one want_refill destination: one transaction, one fill.
    let mut a = load_req(0x2008, 8, 11);
    a.want_refill = true;
    let b = load_req(0x2010, 2, 12);
    let mut c = load_req(0x2020, 4, 13);
    c.is_frag1 = true;
    for r in [a, b, c] {
        board.expect((
            r.tid,
            r.idx,
            r.is_frag1,
            r.phys_addr,
            extract(
                &line_seed(0x2000),
                (r.phys_addr & 63) as usize,
                r.size as usize,
            ),
            r.size,
        ));
        h.load(r);
        h.ticks(1);
    }
    let req = h.wait_mem_req();
    assert_eq!(req.paddr, 0x2000);
    h.ticks(4);
    assert!(h.mem_req.is_empty(), "merged waiters must share one fill");
    h.mem_respond(req, line_seed(0x2000), false);
    h.ticks(16);
    let r = h.load_resps();
    assert_eq!(r.len(), 3, "each waiter exactly once");
    for x in &r {
        board.actual((x.tid, x.idx, x.is_frag1, x.phys_addr, x.data, x.size));
        assert_eq!(x.fault, 0);
    }
    board.check();
    assert_eq!(h.pushes().len(), 1, "one refill destination push");
    assert_eq!(h.pushes()[0].line_addr, 0x2000);
    cov.op("load_merge");
    cov.txn("load", "merged");
    cov
}

fn scenario_store_merge_order_and_replay() -> Coverage {
    let mut cov = Coverage::new();
    let mut h = harness();
    h.ticks(2);
    // Partial drains merge in arrival order (latest byte wins);
    // an ordered scalar store coalesces as a response waiter; its
    // exact replay adds no second waiter/response.
    let mut l1 = CACHE_LINE_ZERO;
    l1[0] = 0xA1;
    l1[1] = 0xB1;
    let mut l2 = CACHE_LINE_ZERO;
    l2[0] = 0xA2;
    h.store(drain_req(0x2100, 0b11, l1, 21));
    h.ticks(2);
    h.store(drain_req(0x2100, 0b01, l2, 22));
    h.ticks(2);
    h.store(scalar_store(0x2102, 1, 0xC3, 23));
    h.ticks(2);
    h.store(scalar_store(0x2102, 1, 0xC3, 23));
    h.ticks(2);
    let req = h.wait_mem_req();
    assert_eq!(req.paddr, 0x2100);
    h.ticks(4);
    assert!(h.mem_req.is_empty(), "merged store waiters share one fill");
    h.mem_respond(req, line_seed(0x2100), false);
    h.ticks(16);
    let sr = h.store_resps();
    assert_eq!(sr.len(), 1, "ordered waiter exactly once despite replay");
    assert_eq!((sr[0].idx, sr[0].fault), (23, 0));
    h.load(load_req(0x2100, 4, 24));
    h.ticks(12);
    let r = h.load_resps();
    assert_eq!(r.len(), 1);
    assert_eq!(
        r[0].data,
        extract(
            &{
                let mut m = line_seed(0x2100);
                m[0] = 0xA2;
                m[1] = 0xB1;
                m[2] = 0xC3;
                m
            },
            0,
            4
        ),
        "arrival-order merge, latest byte wins"
    );
    cov.op("store_merge");
    cov.op("replay_dedup_store");
    cov.txn("store", "merged");
    cov
}

fn scenario_incompatible_retained() -> Coverage {
    let mut cov = Coverage::new();
    let mut h = harness();
    h.ticks(2);
    // Store acquisition first: a same-line load is retained and
    // rechecked, never a second acquisition; it observes the
    // drained byte after install.
    let mut dl = CACHE_LINE_ZERO;
    dl[8] = 0x5A;
    h.store(drain_req(0x2200, 1 << 8, dl, 31));
    h.ticks(2);
    h.load(load_req(0x2208, 1, 32));
    h.ticks(4);
    let req = h.wait_mem_req();
    assert_eq!(req.paddr, 0x2200);
    h.ticks(4);
    assert!(h.mem_req.is_empty(), "retained load must not refetch");
    assert!(h.load_resps().is_empty());
    h.mem_respond(req, line_seed(0x2200), false);
    h.ticks(16);
    let r = h.load_resps();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].data, 0x5A, "retained load sees drained byte");
    cov.op("incompat_store_load");
    cov.txn("load", "retained");
    // Load acquisition first: a same-line drain is retained; the
    // load completes once and the drain lands after install.
    h.load(load_req(0x2300, 1, 33));
    h.ticks(2);
    let mut dl2 = CACHE_LINE_ZERO;
    dl2[8] = 0x6B;
    h.store(drain_req(0x2300, 1 << 8, dl2, 34));
    h.ticks(4);
    let req = h.wait_mem_req();
    assert_eq!(req.paddr, 0x2300);
    h.ticks(4);
    assert!(h.mem_req.is_empty(), "retained drain must not refetch");
    h.mem_respond(req, line_seed(0x2300), false);
    h.ticks(16);
    let r = h.load_resps();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].data, extract(&line_seed(0x2300), 0, 1));
    h.load(load_req(0x2308, 1, 35));
    h.ticks(12);
    let r = h.load_resps();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].data, 0x6B, "retained drain landed after install");
    cov.op("incompat_load_store");
    cov.txn("store", "retained");
    cov
}

fn scenario_waiter_full_and_replay() -> Coverage {
    let mut cov = Coverage::new();
    let mut h = harness();
    h.ticks(2);
    // MAX_W=4 waiters merge; an exact replay of waiter 41 adds no
    // second waiter; a fifth distinct waiter is retained (held
    // confirmed input) with no second same-line transaction.
    for i in 0..4usize {
        h.load(load_req(0x2400 + (i as u64) * 8, 8, 41 + i));
        h.ticks(1);
    }
    h.load(load_req(0x2400, 8, 41));
    h.ticks(2);
    h.load(load_req(0x2420, 8, 45));
    h.ticks(4);
    let req = h.wait_mem_req();
    assert_eq!(req.paddr, 0x2400);
    h.ticks(4);
    assert!(
        h.mem_req.is_empty(),
        "waiter-full must not allocate a second entry"
    );
    assert!(h.load_resps().is_empty());
    h.mem_respond(req, line_seed(0x2400), false);
    h.ticks(20);
    let r = h.load_resps();
    let mut idxs: Vec<usize> = r.iter().map(|x| x.idx).collect();
    idxs.sort_unstable();
    assert_eq!(
        idxs,
        vec![41, 42, 43, 44, 45],
        "four waiters + retained fifth, replay deduplicated, each once"
    );
    for x in &r {
        assert_eq!(
            x.data,
            extract(&line_seed(0x2400), (x.phys_addr & 63) as usize, 8)
        );
    }
    cov.op("waiter_full");
    cov.op("replay_dedup_load");
    cov.txn("load", "retained");
    cov
}

fn scenario_service_merge_and_promotion() -> Coverage {
    let mut cov = Coverage::new();
    let mut h = harness();
    h.ticks(2);
    // IC + MMU + load + hint on one line: one acquisition.
    h.load(load_req(0x2500, 4, 51));
    h.ticks(1);
    h.ic(0x2500, 7);
    h.mmu(0x2508, 8);
    h.dpf(pf_req(0x2500, 61));
    h.ticks(4);
    let req = h.wait_mem_req();
    assert_eq!(req.paddr, 0x2500);
    h.ticks(4);
    assert!(
        h.mem_req.is_empty(),
        "service waiters share the demand fill"
    );
    h.mem_respond(req, line_seed(0x2500), false);
    h.ticks(16);
    let ic: Vec<_> = h.ic_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(ic.len(), 1);
    assert_eq!(ic[0].data, bits_of(&line_seed(0x2500)));
    let mmu: Vec<_> = h.mmu_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(mmu.len(), 1);
    assert_eq!(mmu[0].data, extract(&line_seed(0x2500), 8, 8));
    assert_eq!(h.load_resps().len(), 1);
    let fb: Vec<_> = h.dpf_fb.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(fb.len(), 1);
    assert_eq!((fb[0].source_id, fb[0].event), (61, PF_EV_LATE));
    cov.op("svc_merge");
    cov.op("pf_merged_late");
    cov.txn("ic", "merged");
    cov.txn("mmu", "merged");
    cov.txn("pf", "late");
    // A retained drain promotes a hint acquisition (late sample).
    h.dpf(pf_req(0x2600, 62));
    let req = h.wait_mem_req();
    assert_eq!(req.paddr, 0x2600);
    let mut dl = CACHE_LINE_ZERO;
    dl[0] = 0x77;
    h.store(drain_req(0x2600, 1, dl, 52));
    h.ticks(4);
    assert!(h.mem_req.is_empty(), "promoting drain must not refetch");
    h.mem_respond(req, line_seed(0x2600), false);
    h.ticks(16);
    let fb: Vec<_> = h.dpf_fb.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(fb.len(), 1);
    assert_eq!(
        (fb[0].source_id, fb[0].event),
        (62, PF_EV_LATE),
        "demand drain promotes the hint"
    );
    h.load(load_req(0x2600, 1, 53));
    h.ticks(12);
    assert_eq!(h.load_resps()[0].data, 0x77);
    cov.op("pf_promote_store");
    cov.txn("store", "merged");
    // A PTE A/D update promotes a hint acquisition likewise.
    h.ipf(pf_req(0x2700, 63));
    let req = h.wait_mem_req();
    assert_eq!(req.paddr, 0x2700);
    let pte = extract(&line_seed(0x2700), 8, 8);
    h.ad(0x2708, pte, pte | 0xC0, 9);
    h.ticks(4);
    assert!(h.mem_req.is_empty(), "promoting A/D must not refetch");
    h.mem_respond(req, line_seed(0x2700), false);
    h.ticks(16);
    let ad: Vec<_> = h.ad_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(ad.len(), 1);
    assert!(ad[0].success && ad[0].fault == 0);
    let fb: Vec<_> = h.ipf_fb.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(fb.len(), 1);
    assert_eq!(
        (fb[0].source_id, fb[0].event),
        (63, PF_EV_LATE),
        "A/D demand promotes the hint"
    );
    cov.op("pf_promote_ad");
    cov.txn("ad", "merged");
    // IC/MMU behind a store acquisition are retained service
    // waiters: no second fill, data includes the drained byte.
    let mut dl = CACHE_LINE_ZERO;
    dl[0] = 0x44;
    h.store(drain_req(0x2C00, 1, dl, 54));
    h.ticks(2);
    h.ic(0x2C00, 10);
    h.mmu(0x2C08, 11);
    h.ticks(4);
    let req = h.wait_mem_req();
    assert_eq!(req.paddr, 0x2C00);
    h.ticks(4);
    assert!(h.mem_req.is_empty(), "retained service must not refetch");
    h.mem_respond(req, line_seed(0x2C00), false);
    h.ticks(16);
    let ic: Vec<_> = h.ic_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(ic.len(), 1);
    let mut expect = line_seed(0x2C00);
    expect[0] = 0x44;
    assert_eq!(ic[0].data, bits_of(&expect));
    let mmu: Vec<_> = h.mmu_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(mmu.len(), 1);
    assert_eq!(mmu[0].data, extract(&line_seed(0x2C00), 8, 8));
    cov.txn("ic", "retained");
    cov.txn("mmu", "retained");
    cov
}

fn scenario_fault_merged_exactly_once() -> Coverage {
    let mut cov = Coverage::new();
    let mut h = harness();
    h.ticks(2);
    for i in 0..3usize {
        h.load(load_req(0x2800 + (i as u64) * 8, 8, 71 + i));
        h.ticks(1);
    }
    let req = h.wait_mem_req();
    h.mem_respond(req, CACHE_LINE_ZERO, true);
    h.ticks(16);
    let r = h.load_resps();
    assert_eq!(r.len(), 3, "one fault per merged waiter");
    assert!(r.iter().all(|x| x.fault != 0));
    assert!(h.pushes().is_empty(), "fault installs/pushes nothing");
    // Retry after fault settlement is a fresh transaction.
    h.load(load_req(0x2800, 8, 74));
    let req = h.wait_mem_req();
    assert_eq!(req.paddr, 0x2800);
    h.mem_respond(req, line_seed(0x2800), false);
    h.ticks(16);
    let r = h.load_resps();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].data, extract(&line_seed(0x2800), 0, 8));
    cov.op("fault_merged");
    cov.txn("load", "fault");
    // IC + MMU merged on one faulting acquisition: one error each.
    h.ic(0x2900, 75);
    h.mmu(0x2908, 76);
    h.ticks(4);
    let req = h.wait_mem_req();
    assert_eq!(req.paddr, 0x2900);
    h.ticks(4);
    assert!(h.mem_req.is_empty());
    h.mem_respond(req, CACHE_LINE_ZERO, true);
    h.ticks(16);
    let ic: Vec<_> = h.ic_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(ic.len(), 1);
    assert!(ic[0].error);
    let mmu: Vec<_> = h.mmu_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(mmu.len(), 1);
    assert!(mmu[0].fault != 0);
    cov.txn("ic", "fault");
    cov.txn("mmu", "fault");
    // Drain + ordered store merged on one faulting acquisition:
    // the ordered waiter faults exactly once, nothing installs.
    let mut dl = CACHE_LINE_ZERO;
    dl[0] = 0x99;
    h.store(drain_req(0x2A00, 1, dl, 77));
    h.ticks(2);
    h.store(scalar_store(0x2A01, 1, 0x88, 78));
    h.ticks(2);
    let req = h.wait_mem_req();
    assert_eq!(req.paddr, 0x2A00);
    h.mem_respond(req, CACHE_LINE_ZERO, true);
    h.ticks(16);
    let sr = h.store_resps();
    assert_eq!(sr.len(), 1);
    assert!(sr[0].fault != 0);
    cov.txn("store", "fault");
    // A/D acquisition fault: one fault response, no write.
    h.ad(0x2B08, 0, 0xC0, 79);
    let req = h.wait_mem_req();
    assert_eq!(req.paddr, 0x2B00);
    h.mem_respond(req, CACHE_LINE_ZERO, true);
    h.ticks(16);
    let ad: Vec<_> = h.ad_resp.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(ad.len(), 1);
    assert!(!ad[0].success && ad[0].fault != 0);
    cov.txn("ad", "fault");
    cov
}

fn scenario_reserve_demand_flood_write_protected() -> Coverage {
    let mut cov = Coverage::new();
    let mut h = harness();
    h.ticks(2);
    // 14 demand entries (shared 12 + DemandReserve 2): the next
    // demand is retained; WriteReserve still admits two writes.
    let mut issued = Vec::new();
    for i in 0..14u64 {
        h.load(load_req(0x4000 + i * 0x40, 4, i as usize));
        h.ticks(2);
        issued.extend(h.mem_reqs());
    }
    h.ticks(6);
    issued.extend(h.mem_reqs());
    assert_eq!(issued.len(), 14);
    h.load(load_req(0x4400, 4, 99));
    h.ticks(6);
    assert!(h.mem_req.is_empty(), "demand must not consume WriteReserve");
    cov.op("reserve_demand_held");
    let mut dl = CACHE_LINE_ZERO;
    dl[0] = 0x11;
    h.store(drain_req(0x4500, 1, dl, 81));
    h.ticks(4);
    let w1 = h.mem_reqs();
    assert_eq!(w1.len(), 1, "write allocates in WriteReserve");
    assert_eq!(w1[0].paddr, 0x4500);
    issued.extend(w1);
    dl[0] = 0x22;
    h.store(drain_req(0x4540, 1, dl, 82));
    h.ticks(4);
    let w2 = h.mem_reqs();
    assert_eq!(w2.len(), 1);
    assert_eq!(w2[0].paddr, 0x4540);
    issued.extend(w2);
    cov.op("reserve_write_alloc");
    cov.txn("store", "retained");
    dl[0] = 0x33;
    h.store(drain_req(0x4580, 1, dl, 83));
    h.ticks(6);
    assert!(
        h.mem_req.is_empty(),
        "pool full: write retained, not dropped"
    );
    cov.op("reserve_write_held");
    // Drain everything; held demand and held write allocate as
    // entries retire and complete exactly once.
    for q in issued {
        h.mem_respond(q, line_seed(q.paddr), false);
        h.ticks(2);
    }
    let rest = h.settle_mem();
    assert!(rest.contains(&0x4400), "held demand eventually allocates");
    assert!(rest.contains(&0x4580), "held write eventually allocates");
    h.ticks(10);
    let r = h.load_resps();
    assert_eq!(r.len(), 15, "14 flood + held demand, each once");
    h.load(load_req(0x4580, 1, 84));
    h.ticks(12);
    assert_eq!(h.load_resps()[0].data, 0x33, "held drain bytes landed");
    cov
}

fn scenario_reserve_write_flood_demand_protected() -> Coverage {
    let mut cov = Coverage::new();
    let mut h = harness();
    h.ticks(2);
    // 14 write entries (shared 12 + WriteReserve 2): prefetch is
    // dropped (shared exhausted), the next write is retained,
    // DemandReserve still admits two demands.
    let mut issued = Vec::new();
    for i in 0..14u64 {
        let mut dl = CACHE_LINE_ZERO;
        dl[0] = 0x40 + i as u8;
        h.store(drain_req(0x4000 + i * 0x40, 1, dl, i as usize));
        h.ticks(2);
        issued.extend(h.mem_reqs());
    }
    h.ticks(6);
    issued.extend(h.mem_reqs());
    assert_eq!(issued.len(), 14);
    h.dpf(pf_req(0x4800, 91));
    h.ticks(6);
    let fb: Vec<_> = h.dpf_fb.drain().into_iter().map(|e| e.args).collect();
    assert_eq!(fb.len(), 1);
    assert_eq!(
        (fb[0].source_id, fb[0].event),
        (91, PF_EV_DROPPED),
        "hint uses only the shared remainder"
    );
    assert!(h.mem_req.is_empty());
    cov.op("reserve_pf_dropped");
    cov.txn("pf", "dropped");
    let mut dl = CACHE_LINE_ZERO;
    dl[0] = 0x55;
    h.store(drain_req(0x4400, 1, dl, 85));
    h.ticks(6);
    assert!(h.mem_req.is_empty(), "write must not consume DemandReserve");
    cov.op("reserve_write_held");
    for (addr, idx) in [(0x4500u64, 86usize), (0x4540, 87)] {
        h.load(load_req(addr, 4, idx));
        h.ticks(4);
        let d = h.mem_reqs();
        assert_eq!(d.len(), 1, "demand allocates in DemandReserve");
        assert_eq!(d[0].paddr, addr);
        issued.extend(d);
    }
    cov.op("reserve_demand_alloc");
    cov.txn("load", "retained");
    h.load(load_req(0x4580, 4, 88));
    h.ticks(6);
    assert!(
        h.mem_req.is_empty(),
        "pool full: demand retained, not dropped"
    );
    cov.op("reserve_demand_held");
    for q in issued {
        h.mem_respond(q, line_seed(q.paddr), false);
        h.ticks(2);
    }
    let rest = h.settle_mem();
    assert!(rest.contains(&0x4400), "held write eventually allocates");
    assert!(rest.contains(&0x4580), "held demand eventually allocates");
    h.ticks(10);
    assert_eq!(h.load_resps().len(), 3);
    h.load(load_req(0x4400, 1, 89));
    h.ticks(12);
    assert_eq!(h.load_resps()[0].data, 0x55);
    cov
}

fn scenario_reserve_prefetch_shared_only() -> Coverage {
    let mut cov = Coverage::new();
    let mut h = harness();
    h.ticks(2);
    // 11 demand + 1 hint fill the shared remainder (12); demand
    // then takes DemandReserve, and demand+hint together cannot
    // consume WriteReserve.
    let mut issued = Vec::new();
    for i in 0..11u64 {
        h.load(load_req(0x4000 + i * 0x40, 4, i as usize));
        h.ticks(2);
        issued.extend(h.mem_reqs());
    }
    h.dpf(pf_req(0x4800, 92));
    h.ticks(6);
    issued.extend(h.mem_reqs());
    assert_eq!(issued.len(), 12, "hint admitted in shared remainder");
    assert!(issued.iter().any(|q| q.paddr == 0x4800));
    cov.op("reserve_pf_shared");
    for (addr, idx) in [(0x4400u64, 90usize), (0x4440, 91)] {
        h.load(load_req(addr, 4, idx));
        h.ticks(4);
        let d = h.mem_reqs();
        assert_eq!(d.len(), 1, "demand takes DemandReserve past shared");
        issued.extend(d);
    }
    h.load(load_req(0x4480, 4, 92));
    h.ticks(6);
    assert!(
        h.mem_req.is_empty(),
        "demand+hint must not consume WriteReserve"
    );
    cov.op("reserve_demand_held");
    let mut dl = CACHE_LINE_ZERO;
    dl[0] = 0x66;
    h.store(drain_req(0x4500, 1, dl, 93));
    h.ticks(4);
    let w = h.mem_reqs();
    assert_eq!(w.len(), 1, "write still admitted in WriteReserve");
    issued.extend(w);
    cov.op("reserve_write_alloc");
    for q in issued {
        h.mem_respond(q, line_seed(q.paddr), false);
        h.ticks(2);
    }
    let rest = h.settle_mem();
    assert!(rest.contains(&0x4480), "held demand eventually allocates");
    h.ticks(10);
    assert_eq!(h.load_resps().len(), 14);
    cov
}

fn scenario_reserve_pure_admission() -> Coverage {
    let mut cov = Coverage::new();
    // Spec bank M=16: reserves 2+2, shared 12. Flattened pools
    // keep the ratio (128 -> 16+16, shared 96; 8 -> 1+1).
    assert_eq!(pure::reserve_each(16), 2);
    assert_eq!(pure::reserve_each(128), 16);
    assert_eq!(pure::reserve_each(8), 1);
    assert_eq!(pure::reserve_each(4), 1);
    // Demand flood: free=2, no writes resident -> held; a write
    // is admitted into its reserve.
    assert!(!pure::alloc_admitted(ALLOC_DEMAND, 2, 14, 0, 16));
    assert!(pure::alloc_admitted(ALLOC_WRITE, 2, 14, 0, 16));
    // Write flood: symmetric.
    assert!(!pure::alloc_admitted(ALLOC_WRITE, 2, 0, 14, 16));
    assert!(pure::alloc_admitted(ALLOC_DEMAND, 2, 0, 14, 16));
    // Hint: shared remainder only.
    assert!(pure::alloc_admitted(ALLOC_PREFETCH, 5, 11, 0, 16));
    assert!(!pure::alloc_admitted(ALLOC_PREFETCH, 4, 12, 0, 16));
    // Full pool admits nothing; merging needs no allocation.
    assert!(!pure::alloc_admitted(ALLOC_DEMAND, 0, 8, 8, 16));
    assert!(!pure::alloc_admitted(ALLOC_WRITE, 0, 8, 8, 16));
    cov.op("reserve_pure");
    cov
}

#[test]
fn load_merge_identity_selection() {
    let _ = scenario_load_merge_identity_selection();
}
#[test]
fn store_merge_order_and_replay() {
    let _ = scenario_store_merge_order_and_replay();
}
#[test]
fn incompatible_retained() {
    let _ = scenario_incompatible_retained();
}
#[test]
fn waiter_full_and_replay() {
    let _ = scenario_waiter_full_and_replay();
}
#[test]
fn service_merge_and_promotion() {
    let _ = scenario_service_merge_and_promotion();
}
#[test]
fn fault_merged_exactly_once() {
    let _ = scenario_fault_merged_exactly_once();
}
#[test]
fn reserve_demand_flood_write_protected() {
    let _ = scenario_reserve_demand_flood_write_protected();
}
#[test]
fn reserve_write_flood_demand_protected() {
    let _ = scenario_reserve_write_flood_demand_protected();
}
#[test]
fn reserve_prefetch_shared_only() {
    let _ = scenario_reserve_prefetch_shared_only();
}
#[test]
fn reserve_pure_admission() {
    let _ = scenario_reserve_pure_admission();
}

#[test]
fn coverage_closure() {
    let mut cov = Coverage::new();
    cov.merge(&scenario_load_merge_identity_selection());
    cov.merge(&scenario_store_merge_order_and_replay());
    cov.merge(&scenario_incompatible_retained());
    cov.merge(&scenario_waiter_full_and_replay());
    cov.merge(&scenario_service_merge_and_promotion());
    cov.merge(&scenario_fault_merged_exactly_once());
    cov.merge(&scenario_reserve_demand_flood_write_protected());
    cov.merge(&scenario_reserve_write_flood_demand_protected());
    cov.merge(&scenario_reserve_prefetch_shared_only());
    cov.merge(&scenario_reserve_pure_admission());
    assert!(cov.unhit().is_empty(), "coverage holes: {:?}", cov.unhit());
}
