//! Speculative PL2 demand integration (PL2 spec 1.1/2.2/2.4/3.1/
//! 3.2/3.7/4.1/4.2, L1DCache spec 0.2/1.4/1.8/3.1/3.3/4.2):
//! composed L1DCacheCL + PL2CacheCL rig. Expected behaviour
//! derives from the specs, never from the DUT: the VA prologue
//! has no PL2 effect, an eligible cacheable C1 continuation
//! offers a speculative lookup, C3 resolves keep (live uncovered
//! miss) or cancel (hit / coverage / revoked need), a refused
//! capture uses the ordinary C2 demand, and every accepted
//! demand echoes exactly once. Monitor taps observe every port;
//! coverage bins count monitor-observed classes only.

use nova::cl::l1dcache::{bind_l1d_snoop_ack_sink, L1DCacheCL, SnoopAckSinkCL, SpecLookupSinkCL};
use nova::cl::pl2_chi::SnoopOp;
use nova::cl::pl2_cache::{
    bind_pl2_service_sink, ExtSnoopReq, ExtSnoopResp, PrefetchReq, PL2CacheCL, PL2ServiceSinkCL,
    PF_ATTR_CACHEABLE, PF_DEST_L1D, PF_DEST_PL2,
};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, EvictNotify, L1DPL2LoadReq, L1DPL2LoadResp,
    L1DPL2StoreReq, L1DPL2StoreResp, LoadDCacheResp, LoadToDCacheReq, PL2MemReq, PL2MemResp,
    PL2RefillPush, PairedLoadContinuation, PairedLoadPrologue, PairedLoadResp, PairedLoadStatus,
    Pl2LookupOffer, Pl2Resolve, Pl2ReturnHint, StoreDCacheResp, StoreToDCacheReq,
    CACHE_LINE_ZERO, CBO_CLEAN, CBO_INVAL, DCACHE_BANK_MAP_EMPTY,
    MEM_TYPE_CACHEABLE, MEM_TYPE_NC,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim, TapReceiver};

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
sink!(LoadRespSink, LoadDCacheResp);
sink!(StoreRespSink, StoreDCacheResp);
sink!(AckSink, CacheCtrlAck);
sink!(EvictSink, EvictNotify);
sink!(StatusSink, PairedLoadStatus);
sink!(PairedRespSink, PairedLoadResp);
sink!(MemReqSink, PL2MemReq);
sink!(Pl2LoadRespSink, nova::cl::types::L1DPL2LoadResp);
sink!(Pl2StoreRespSink, nova::cl::types::L1DPL2StoreResp);
sink!(PushSink, PL2RefillPush);

/// Registered PL2 -> L1D relay (the composed CPU routes these
/// through bridge FIFOs): breaks the combinational schedule
/// cycle between the two `up_process` blocks with one register
/// stage, exactly as the bridge does.
#[cl_component]
struct RelayCL {
    #[pending]
    resp_q: PendingBatch<nova::cl::types::L1DPL2LoadResp, 16>,
    #[pending]
    sresp_q: PendingBatch<nova::cl::types::L1DPL2StoreResp, 16>,
    #[pending]
    push_q: PendingBatch<PL2RefillPush, 16>,
    #[caller]
    pub out_resp: Caller<nova::cl::types::L1DPL2LoadResp, ()>,
    #[caller]
    pub out_sresp: Caller<nova::cl::types::L1DPL2StoreResp, ()>,
    #[caller]
    pub out_push: Caller<PL2RefillPush, ()>,
}
impl RelayCL {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl RelayCL {
    #[callee]
    pub fn resp_in(&mut self, m: nova::cl::types::L1DPL2LoadResp) {
        self.resp_q.push(m);
    }
    #[callee]
    pub fn sresp_in(&mut self, m: nova::cl::types::L1DPL2StoreResp) {
        self.sresp_q.push(m);
    }
    #[callee]
    pub fn push_in(&mut self, m: PL2RefillPush) {
        self.push_q.push(m);
    }
    #[once]
    pub fn up_process(&mut self) {
        // One forward per channel per cycle; the rest requeue
        // for a later cycle (the L1D intake holds one response).
        let mut sent = false;
        for m in self.resp_q.drain() {
            if !sent && self.out_resp.rdy() {
                self.out_resp.call(m);
                sent = true;
            } else {
                self.resp_q.push(m);
            }
        }
        let mut sent = false;
        for m in self.sresp_q.drain() {
            if !sent && self.out_sresp.rdy() {
                self.out_sresp.call(m);
                sent = true;
            } else {
                self.sresp_q.push(m);
            }
        }
        let mut sent = false;
        for m in self.push_q.drain() {
            if !sent && self.out_push.rdy() {
                self.out_push.call(m);
                sent = true;
            } else {
                self.push_q.push(m);
            }
        }
    }
    #[commit]
    pub fn commit(&mut self) {}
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
fn pro(lane: usize, cflow: usize, addr: u64) -> PairedLoadPrologue {
    PairedLoadPrologue {
        lane,
        tid: 0,
        order: 0,
        idx: cflow,
        is_frag1: false,
        cflow_hint: cflow,
        vaddr: addr,
        size: 8,
        use_bank_map: false,
        bank_map: DCACHE_BANK_MAP_EMPTY,
    }
}
fn cont(p: &PairedLoadPrologue, paddr: u64, mem: u8) -> PairedLoadContinuation {
    PairedLoadContinuation {
        space: 0,
        lane: p.lane,
        tid: p.tid,
        cflow_hint: p.cflow_hint,
        pa_valid: true,
        paddr,
        memory_type: mem,
    }
}

// L1D 16 sets x 2 ways R=3 pool 12; PL2 32 sets x 4 ways, L2_LAT 6.
type L1T = L1DCacheCL<16, 2, 3, 12, 4, 8>;
type P2T = PL2CacheCL<32, 4, 16, 8, 4, 4, 8, 3, 6, 32, 2, 4, 4, 2, 2>;

#[derive(Default, Clone, Copy)]
struct Cov {
    offer: usize,
    keep: usize,
    cancel: usize,
    ordinary: usize,
    hint: usize,
    mem_read: usize,
    push: usize,
}

struct Rig {
    sim: Sim,
    cyc: u64,
    l1d: CompHandle<L1T>,
    pl2: CompHandle<P2T>,
    pro_in: Caller<PairedLoadPrologue, ()>,
    cont_in: Caller<PairedLoadContinuation, ()>,
    store_in: Caller<StoreToDCacheReq, ()>,
    load_in: Caller<LoadToDCacheReq, ()>,
    l1_ctrl_in: Caller<CacheCtrlCmd, ()>,
    pl2_ctrl_in: Caller<CacheCtrlCmd, ()>,
    mem_resp_in: Caller<PL2MemResp, ()>,
    ext_snoop_in: Caller<ExtSnoopReq, ()>,
    dpf_in: Caller<PrefetchReq, ()>,
    status_tap: TapReceiver<PairedLoadStatus, ()>,
    resp_tap: TapReceiver<PairedLoadResp, ()>,
    offer_tap: TapReceiver<Pl2LookupOffer, bool>,
    resolve_tap: TapReceiver<Pl2Resolve, ()>,
    ordinary_tap: TapReceiver<L1DPL2LoadReq, ()>,
    hint_tap: TapReceiver<Pl2ReturnHint, ()>,
    pl2_resp_tap: TapReceiver<L1DPL2LoadResp, ()>,
    push_tap: TapReceiver<PL2RefillPush, ()>,
    mem_tap: TapReceiver<PL2MemReq, ()>,
    ext_resp_tap: TapReceiver<ExtSnoopResp, ()>,
    status_log: Vec<(u64, PairedLoadStatus)>,
    resp_log: Vec<(u64, PairedLoadResp)>,
    offer_log: Vec<(u64, Pl2LookupOffer)>,
    resolve_log: Vec<(u64, Pl2Resolve)>,
    ordinary_log: Vec<(u64, L1DPL2LoadReq)>,
    hint_log: Vec<(u64, Pl2ReturnHint)>,
    pl2_resp_log: Vec<(u64, L1DPL2LoadResp)>,
    push_log: Vec<(u64, PL2RefillPush)>,
    mem_log: Vec<(u64, PL2MemReq)>,
    ext_resp_log: Vec<(u64, ExtSnoopResp)>,
    cov: Cov,
}

impl Rig {
    fn new() -> Self {
        Self::new_with(true)
    }
    /// `spec = false` binds the refusing boundary sink instead of
    /// PL2 capture, proving the ordinary fallback on a refused
    /// capture bit end to end.
    fn new_with(spec: bool) -> Self {
        let mut sim = Sim::new();
        let l1d = sim.add_named("l1d", L1T::construct());
        let pl2 = sim.add_named("pl2", P2T::construct());
        let s_load = sim.add_named("s_load", LoadRespSink::construct());
        let s_store = sim.add_named("s_store", StoreRespSink::construct());
        let s_ack = sim.add_named("s_ack", AckSink::construct());
        let s_evict = sim.add_named("s_evict", EvictSink::construct());
        let s_status = sim.add_named("s_status", StatusSink::construct());
        let s_presp = sim.add_named("s_presp", PairedRespSink::construct());
        let s_mem = sim.add_named("s_mem", MemReqSink::construct());
        let s_ack2 = sim.add_named("s_ack2", AckSink::construct());
        let svc = sim.add_named("svc", PL2ServiceSinkCL::construct());
        let spec_sink = sim.add_named("spec_sink", SpecLookupSinkCL::construct());
        let snoop_ack_sink = sim.add_named("snoop_ack_sink", SnoopAckSinkCL::construct());
        bind_l1d_snoop_ack_sink(&l1d, &snoop_ack_sink);
        let relay = sim.add_named("relay", RelayCL::construct());
        bind_pl2_service_sink(&pl2, &svc);
        {
            let mut d = l1d.borrow_mut();
            bind(&mut d.lsq_dcache_load_resp, &s_load, LoadRespSink::recv_ref());
            bind(&mut d.lsq_dcache_store_resp, &s_store, StoreRespSink::recv_ref());
            bind(&mut d.l1d_pl2_load_req, &pl2, P2T::l1d_pl2_load_req_ref());
            if spec {
                bind(&mut d.pl2_lookup, &pl2, P2T::pl2_lookup_ref());
                bind(&mut d.pl2_resolve, &pl2, P2T::pl2_resolve_ref());
            } else {
                bind(&mut d.pl2_lookup, &spec_sink, SpecLookupSinkCL::pl2_lookup_in_ref());
                bind(&mut d.pl2_resolve, &spec_sink, SpecLookupSinkCL::pl2_resolve_in_ref());
            }
            bind(&mut d.l1d_pl2_store_req, &pl2, P2T::l1d_pl2_store_req_ref());
            bind(&mut d.cache_ctrl_ack, &s_ack, AckSink::recv_ref());
            bind(&mut d.evict_notify, &s_evict, EvictSink::recv_ref());
            bind(&mut d.lsq_dcache_paired_status, &s_status, StatusSink::recv_ref());
            bind(&mut d.lsq_dcache_paired_load_resp, &s_presp, PairedRespSink::recv_ref());
        }
        {
            let mut p = pl2.borrow_mut();
            bind(&mut p.l1d_pl2_load_resp, &relay, RelayCL::resp_in_ref());
            bind(&mut p.l1d_pl2_store_resp, &relay, RelayCL::sresp_in_ref());
            bind(&mut p.pl2_refill_push, &relay, RelayCL::push_in_ref());
            bind(&mut p.pl2_mem_req, &s_mem, MemReqSink::recv_ref());
            bind(&mut p.cache_ctrl_ack, &s_ack2, AckSink::recv_ref());
            bind(&mut p.l1d_undrained_probe, &l1d, L1T::undrained_probe_ref());
        }
        {
            let mut r = relay.borrow_mut();
            bind(&mut r.out_resp, &l1d, L1T::l1d_pl2_load_resp_ref());
            bind(&mut r.out_sresp, &l1d, L1T::l1d_pl2_store_resp_ref());
            bind(&mut r.out_push, &l1d, L1T::pl2_refill_push_ref());
        }
        let status_tap = sim.tap(&l1d.borrow().lsq_dcache_paired_status.clone(), "status");
        let resp_tap = sim.tap(&l1d.borrow().lsq_dcache_paired_load_resp.clone(), "presp");
        let offer_tap = sim.tap(&l1d.borrow().pl2_lookup.clone(), "offer");
        let resolve_tap = sim.tap(&l1d.borrow().pl2_resolve.clone(), "resolve");
        let ordinary_tap = sim.tap(&l1d.borrow().l1d_pl2_load_req.clone(), "ordinary");
        let hint_tap = sim.tap(&pl2.borrow().pl2_return_hint.clone(), "hint");
        let pl2_resp_tap = sim.tap(&pl2.borrow().l1d_pl2_load_resp.clone(), "pl2resp");
        let push_tap = sim.tap(&pl2.borrow().pl2_refill_push.clone(), "push");
        let mem_tap = sim.tap(&pl2.borrow().pl2_mem_req.clone(), "mem");
        let ext_resp_tap = sim.tap(&pl2.borrow().ext_snoop_resp.clone(), "ext_resp");
        macro_rules! ext {
            ($req:ty, $dut:expr, $ty:ty, $callee:ident) => {{
                let mut caller = Caller::<$req, ()>::unbound();
                bind(&mut caller, $dut, <$ty>::$callee());
                sim.declare_external(&caller);
                caller
            }};
            ($req:ty, $dut:expr, $ty:ty, $callee:ident, $idx:expr) => {{
                let mut caller = Caller::<$req, ()>::unbound();
                bind(&mut caller, $dut, <$ty>::$callee($idx));
                sim.declare_external(&caller);
                caller
            }};
        }
        let pro_in = ext!(PairedLoadPrologue, &l1d, L1T, lsq_dcache_paired_prologue_ref);
        let cont_in = ext!(PairedLoadContinuation, &l1d, L1T, lsq_dcache_paired_continuation_ref);
        let store_in = ext!(StoreToDCacheReq, &l1d, L1T, lsq_dcache_store_pa_req_ref);
        let load_in = ext!(LoadToDCacheReq, &l1d, L1T, lsq_dcache_load_pa_req_ref, 0);
        let l1_ctrl_in = ext!(CacheCtrlCmd, &l1d, L1T, cache_ctrl_cmd_ref);
        let pl2_ctrl_in = ext!(CacheCtrlCmd, &pl2, P2T, cache_ctrl_cmd_ref);
        let mem_resp_in = ext!(PL2MemResp, &pl2, P2T, pl2_mem_resp_ref);
        let dpf_in = ext!(PrefetchReq, &pl2, P2T, dpf_req_ref);
        let ext_snoop_in = ext!(ExtSnoopReq, &pl2, P2T, ext_snoop_req_ref);
        sim.elaborate().expect("elaborate composed speculative rig");
        Rig {
            sim,
            cyc: 0,
            l1d,
            pl2,
            pro_in,
            cont_in,
            store_in,
            load_in,
            l1_ctrl_in,
            pl2_ctrl_in,
            mem_resp_in,
            ext_snoop_in,
            dpf_in,
            status_tap,
            resp_tap,
            offer_tap,
            resolve_tap,
            ordinary_tap,
            hint_tap,
            pl2_resp_tap,
            push_tap,
            mem_tap,
            ext_resp_tap,
            status_log: Vec::new(),
            resp_log: Vec::new(),
            offer_log: Vec::new(),
            resolve_log: Vec::new(),
            ordinary_log: Vec::new(),
            hint_log: Vec::new(),
            pl2_resp_log: Vec::new(),
            push_log: Vec::new(),
            mem_log: Vec::new(),
            ext_resp_log: Vec::new(),
            cov: Cov::default(),
        }
    }
    fn collect(&mut self) {
        let c = self.cyc;
        for ev in self.status_tap.drain() {
            self.status_log.push((c, ev.args));
        }
        for ev in self.resp_tap.drain() {
            self.resp_log.push((c, ev.args));
        }
        for ev in self.offer_tap.drain() {
            self.cov.offer += 1;
            self.offer_log.push((c, ev.args));
        }
        for ev in self.resolve_tap.drain() {
            if ev.args.keep {
                self.cov.keep += 1;
            } else {
                self.cov.cancel += 1;
            }
            self.resolve_log.push((c, ev.args));
        }
        for ev in self.ordinary_tap.drain() {
            self.cov.ordinary += 1;
            self.ordinary_log.push((c, ev.args));
        }
        for ev in self.hint_tap.drain() {
            self.cov.hint += 1;
            self.hint_log.push((c, ev.args));
        }
        for ev in self.pl2_resp_tap.drain() {
            self.pl2_resp_log.push((c, ev.args));
        }
        for ev in self.push_tap.drain() {
            self.cov.push += 1;
            self.push_log.push((c, ev.args));
        }
        for ev in self.ext_resp_tap.drain() {
            self.ext_resp_log.push((c, ev.args));
        }
        for ev in self.mem_tap.drain() {
            if !ev.args.is_write {
                self.cov.mem_read += 1;
            }
            self.mem_log.push((c, ev.args));
        }
    }
    fn tick(&mut self) -> u64 {
        self.sim.tick();
        self.cyc += 1;
        self.collect();
        self.cyc
    }
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.tick();
        }
    }
    fn tick_with<F: FnMut()>(&mut self, f: F) -> u64 {
        self.sim.tick_with(f);
        self.cyc += 1;
        self.collect();
        self.cyc
    }
    /// Prologues at C0, continuations at C1. Returns C0 stamp.
    fn group(&mut self, pros: &[PairedLoadPrologue], conts: &[PairedLoadContinuation]) -> u64 {
        let c = self.pro_in.clone();
        let ps: Vec<_> = pros.to_vec();
        let c0 = self.tick_with(|| {
            for p in &ps {
                c.call(*p);
            }
        });
        let c = self.cont_in.clone();
        let cs: Vec<_> = conts.to_vec();
        self.tick_with(|| {
            for m in &cs {
                c.call(*m);
            }
        });
        c0
    }
    fn paired(&mut self, lane: usize, cflow: usize, addr: u64) -> u64 {
        let p = pro(lane, cflow, addr);
        self.group(&[p], &[cont(&p, addr, MEM_TYPE_CACHEABLE)])
    }
    fn status_of(&self, cflow: usize) -> Option<(u64, PairedLoadStatus)> {
        self.status_log.iter().rev().find(|(_, s)| s.cflow_hint == cflow).copied()
    }
    fn resp_of(&self, cflow: usize) -> Option<(u64, PairedLoadResp)> {
        self.resp_log.iter().rev().find(|(_, r)| r.cflow_hint == cflow).copied()
    }
    fn wait_status(&mut self, cflow: usize) -> (u64, PairedLoadStatus) {
        for _ in 0..60 {
            if let Some(v) = self.status_of(cflow) {
                return v;
            }
            self.tick();
        }
        panic!("timeout status cflow {cflow}");
    }
    fn wait_resp(&mut self, cflow: usize) -> (u64, PairedLoadResp) {
        for _ in 0..120 {
            if let Some(v) = self.resp_of(cflow) {
                return v;
            }
            self.tick();
        }
        panic!("timeout resp cflow {cflow}");
    }
    fn mem_respond(&mut self, req: PL2MemReq, error: bool) {
        let c = self.mem_resp_in.clone();
        self.tick_with(|| {
            c.call(PL2MemResp {
                id: req.id,
                data: line_seed(req.paddr & !63),
                error,
                exok: false,
            })
        });
    }
    /// Answer every outstanding memory read (in order), ticking
    /// until `cflow` responds or the budget expires.
    fn serve_mem_until_resp(&mut self, cflow: usize) -> (u64, PairedLoadResp) {
        let mut answered = 0usize;
        for _ in 0..160 {
            if let Some(v) = self.resp_of(cflow) {
                return v;
            }
            let pending: Vec<PL2MemReq> = self
                .mem_log
                .iter()
                .skip(answered)
                .filter(|(_, r)| !r.is_write)
                .map(|(_, r)| *r)
                .collect();
            if let Some(req) = pending.first() {
                answered += 1;
                self.mem_respond(*req, false);
            } else {
                self.tick();
            }
        }
        panic!("timeout serve resp cflow {cflow}");
    }
    /// Paired miss fill: line lands in PL2 and (via push) L1D.
    fn fill(&mut self, lane: usize, cflow: usize, addr: u64) {
        self.paired(lane, cflow, addr);
        let (_, r) = self.serve_mem_until_resp(cflow);
        assert_eq!(r.fault, 0, "fill fault");
        assert_eq!(r.data, extract(&line_seed(addr & !63), (addr & 63) as usize, 8));
        self.ticks(4);
    }
    fn l1_inval(&mut self, line: u64) {
        let c = self.l1_ctrl_in.clone();
        self.tick_with(|| {
            c.call(CacheCtrlCmd { space: 0, op: CBO_INVAL, line_addr: line, tag: 7 })
        });
        self.ticks(4);
    }
    fn pred_snapshot(&self) -> Vec<u8> {
        (0..32).map(|r| self.pl2.borrow().peek_pred_row(r)).collect()
    }
    fn presence_d(&self, line: u64) -> bool {
        let p = self.pl2.borrow();
        let index = ((line >> 6) & 31) as usize;
        let tag = line >> 11;
        (0..4).any(|w| p.peek_way_valid(index, w) && p.peek_way_tag(index, w) == tag && p.peek_way_pres_d(index, w))
    }
    fn resident(&self, line: u64) -> bool {
        let p = self.pl2.borrow();
        let index = ((line >> 6) & 31) as usize;
        let tag = line >> 11;
        (0..4).any(|w| p.peek_way_valid(index, w) && p.peek_way_tag(index, w) == tag)
    }
}

const A: u64 = 0x2000;
const B: u64 = 0x3000;
const C: u64 = 0x4000;
const D: u64 = 0x5000;

#[test]
fn spec_offer_keep_miss_exactly_once() {
    let mut h = Rig::new();
    h.ticks(2);
    let c0 = h.paired(0, 1, A);
    assert_eq!(h.offer_log.len(), 1, "one C1 offer");
    assert_eq!(h.offer_log[0].0, c0 + 1, "offer on the C1 edge");
    assert_eq!(h.offer_log[0].1.phys_addr, A);
    assert_eq!(h.offer_log[0].1.lane, 0);
    h.tick(); // C2: captured miss issues no ordinary demand
    assert!(h.ordinary_log.is_empty(), "captured miss: no ordinary C2 demand");
    let (cs, st) = h.wait_status(1);
    assert_eq!(cs, c0 + 3, "status at C3");
    assert!(!st.hit && !st.data_on_time);
    assert_eq!(h.resolve_log.len(), 1);
    assert_eq!(h.resolve_log[0].0, c0 + 3, "resolve at the C3 fixed slot");
    assert!(h.resolve_log[0].1.keep, "live uncovered miss keeps");
    assert_eq!(
        h.resolve_log[0].1.generation, h.offer_log[0].1.generation,
        "identity carries lane+generation"
    );
    let (_, r) = h.serve_mem_until_resp(1);
    assert_eq!(r.fault, 0);
    assert_eq!(r.data, extract(&line_seed(A), 0, 8));
    h.ticks(6);
    assert_eq!(h.resp_log.iter().filter(|(_, x)| x.cflow_hint == 1).count(), 1, "exactly one echo");
    assert_eq!(h.mem_log.iter().filter(|(_, x)| !x.is_write).count(), 1, "one acquisition");
    assert_eq!(h.push_log.len(), 1, "one refill push");
    assert!(h.presence_d(A), "D presence set before L1 accepts the fill (2.4)");
    assert!(h.ordinary_log.is_empty(), "keep excludes the ordinary port (1.1)");
}

#[test]
fn spec_cancel_on_l1_hit_no_side_effects() {
    let mut h = Rig::new();
    h.ticks(2);
    h.fill(0, 1, A);
    let pred = h.pred_snapshot();
    let (offers, mems, pushes) = (h.offer_log.len(), h.mem_log.len(), h.push_log.len());
    let c0 = h.paired(0, 2, A);
    let (cs, st) = h.wait_status(2);
    assert_eq!(cs, c0 + 3);
    assert!(st.hit, "resident L1 hit");
    let res = h.resolve_log.last().unwrap();
    assert_eq!(res.0, c0 + 3);
    assert!(!res.1.keep, "local hit cancels (3.1)");
    let (_, r) = h.wait_resp(2);
    assert_eq!(r.data, extract(&line_seed(A), 0, 8));
    h.ticks(6);
    assert_eq!(h.offer_log.len(), offers + 1, "offer still made before outcome resolves");
    assert_eq!(h.mem_log.len(), mems, "cancel causes no acquisition");
    assert_eq!(h.push_log.len(), pushes, "cancel causes no push");
    assert_eq!(h.pred_snapshot(), pred, "cancelled lookup never trains (3.2)");
    assert!(h.ordinary_log.is_empty());
    assert_eq!(h.resp_log.iter().filter(|(_, x)| x.cflow_hint == 2).count(), 1);
}

#[test]
fn spec_no_offer_for_killed_nc_or_wrong_pa() {
    let mut h = Rig::new();
    h.ticks(2);
    // Fast miss / fault / squash through C1: pa_valid = 0.
    let p = pro(0, 1, A);
    let mut killed = cont(&p, A, MEM_TYPE_CACHEABLE);
    killed.pa_valid = false;
    let c0 = h.group(&[p], &[killed]);
    let (cs, st) = h.wait_status(1);
    assert_eq!(cs, c0 + 3);
    assert!(!st.hit && !st.data_on_time);
    // NC continuation: no offer, LSQ owns the independent read.
    let p = pro(1, 2, B);
    h.group(&[p], &[cont(&p, B, MEM_TYPE_NC)]);
    h.wait_status(2);
    // Wrong key continuation cannot consume the slot.
    let p = pro(2, 3, C);
    let mut wrong = cont(&p, C, MEM_TYPE_CACHEABLE);
    wrong.cflow_hint = 99;
    h.group(&[p], &[wrong]);
    h.wait_status(3);
    h.ticks(8);
    assert!(h.offer_log.is_empty(), "no offer without a live cacheable PA (3.1)");
    assert!(h.resolve_log.is_empty());
    assert!(h.ordinary_log.is_empty());
    assert!(h.mem_log.is_empty());
    assert!(h.resp_log.is_empty(), "no demand echo for cancelled prologues");
}

#[test]
fn spec_keep_pl2_hit_predictor_and_hint() {
    let mut h = Rig::new();
    h.ticks(2);
    h.fill(0, 1, A);
    // Three L1-miss / PL2-hit keeps: verified, verified (trains
    // to Threshold), predicted. Predictor trains only on the
    // verified demand hits.
    // Absolute edge pin (PL2 spec 4.1): C0 is the accepted
    // prologue edge, the offer routes at C1, keep resolves at
    // C3, a correct prediction routes the cluster result at
    // C7 and delivers to the LSQ at C9, and the verified path
    // routes at C8 and delivers at C10 (inside the C10-C11
    // verified target). The rig L2_LAT of 6 is the C1-to-C7
    // route span; the registered relay plus L1D overlay and
    // delivery account for the final two edges.
    let mut resp_delta = Vec::new();
    let mut pl2_delta = Vec::new();
    let mut c0s = Vec::new();
    for i in 0..3 {
        h.l1_inval(A);
        let cflow = 10 + i;
        let c0 = h.paired(0, cflow, A);
        c0s.push(c0);
        let offer = h.offer_log.last().unwrap();
        assert_eq!(offer.0, c0 + 1, "offer routes at C1 (4.1)");
        assert_eq!(offer.1.cflow_hint, cflow);
        let (cs, st) = h.wait_status(cflow);
        assert_eq!(cs, c0 + 3, "status at C3 (4.1)");
        assert!(!st.hit, "L1 miss");
        let resolve = h.resolve_log.last().unwrap();
        assert_eq!(resolve.0, c0 + 3, "keep resolves at C3 (4.1)");
        assert!(resolve.1.keep);
        let (cr, r) = h.wait_resp(cflow);
        assert_eq!(r.data, extract(&line_seed(A), 0, 8));
        resp_delta.push(cr - c0);
        let pl2_resp = h
            .pl2_resp_log
            .iter()
            .rev()
            .find(|(_, x)| x.cflow_hint == cflow)
            .expect("one PL2 cluster result per keep");
        pl2_delta.push(pl2_resp.0 - c0);
        h.ticks(4);
    }
    assert_eq!(pl2_delta, vec![8, 8, 7], "verified route C8, predicted route C7 (4.1)");
    assert_eq!(resp_delta, vec![10, 10, 9], "verified delivery C10, predicted delivery C9 (4.1)");
    assert_eq!(h.hint_log.len(), 1, "hint only for the verified predicted hit (4.2)");
    let (hint_cycle, hint) = h.hint_log[0];
    assert_eq!(hint_cycle, c0s[2] + 3, "hint issues at the C3 keep edge (4.2)");
    assert_eq!(hint.expected_edge, c0s[2] + 9, "hint names the C9 LSQ delivery edge (4.2)");
    assert_eq!(hint.cflow_hint, 12);
    assert_eq!(hint.lane, 0);
    assert!(h.ordinary_log.is_empty(), "all three demands were keeps");
    assert_eq!(h.cov.keep, 4, "fill keep plus three hit keeps");
}

#[test]
fn spec_predictor_idle_for_maintenance_and_pl2_prefetch() {
    let mut h = Rig::new();
    h.ticks(2);
    h.fill(0, 1, A);
    let pred = h.pred_snapshot();
    // Maintenance CLEAN on a resident line: predictor idle.
    let c = h.pl2_ctrl_in.clone();
    h.tick_with(|| c.call(CacheCtrlCmd { space: 0, op: CBO_CLEAN, line_addr: A, tag: 3 }));
    h.ticks(6);
    assert_eq!(h.pred_snapshot(), pred, "maintenance does not train (3.2)");
    // PL2-only prefetch hit and miss: predictor idle.
    for line in [A, B] {
        let c = h.dpf_in.clone();
        h.tick_with(|| {
            c.call(PrefetchReq {
                space: 0,
                line_addr: line,
                destination: PF_DEST_PL2,
                attributes: PF_ATTR_CACHEABLE,
                source_id: 5,
                epoch: 0,
            })
        });
        h.ticks(3);
        // Answer a prefetch acquisition if one issued.
        let reqs: Vec<PL2MemReq> = h.mem_log.iter().map(|(_, r)| *r).collect();
        for req in reqs.iter().skip(1) {
            h.mem_respond(*req, false);
        }
        h.ticks(6);
    }
    assert_eq!(h.pred_snapshot(), pred, "PL2-only prefetch does not train (3.2)");
}

#[test]
fn spec_error_suppresses_fill_demand_keeps_error_path() {
    let mut h = Rig::new();
    h.ticks(2);
    let pred = h.pred_snapshot();
    h.paired(0, 1, C);
    h.wait_status(1);
    assert!(h.resolve_log.last().unwrap().1.keep);
    // Wait for the acquisition, then fault it.
    for _ in 0..40 {
        if !h.mem_log.is_empty() {
            break;
        }
        h.tick();
    }
    assert_eq!(h.mem_log.len(), 1);
    let req = h.mem_log[0].1;
    h.mem_respond(req, true);
    let (_, r) = h.wait_resp(1);
    assert_ne!(r.fault, 0, "attached demand retains its ordinary error path (3.7)");
    h.ticks(8);
    assert!(h.push_log.is_empty(), "speculative fill suppressed on error");
    assert!(!h.resident(C), "fault data cannot enter a valid line (3.9)");
    assert!(!h.presence_d(C), "no presence for a suppressed fill");
    assert_eq!(h.pred_snapshot(), pred, "error path does not train");
    assert_eq!(h.resp_log.iter().filter(|(_, x)| x.cflow_hint == 1).count(), 1);
}

#[test]
fn spec_prefetch_error_no_push() {
    let mut h = Rig::new();
    h.ticks(2);
    let c = h.dpf_in.clone();
    h.tick_with(|| {
        c.call(PrefetchReq {
            space: 0,
            line_addr: D,
            destination: PF_DEST_L1D,
            attributes: PF_ATTR_CACHEABLE,
            source_id: 6,
            epoch: 0,
        })
    });
    for _ in 0..40 {
        if !h.mem_log.is_empty() {
            break;
        }
        h.tick();
    }
    assert_eq!(h.mem_log.len(), 1, "prefetch acquisition issued");
    let req = h.mem_log[0].1;
    h.mem_respond(req, true);
    h.ticks(10);
    assert!(h.push_log.is_empty(), "speculative L1 copy suppressed on error (3.7)");
    assert!(!h.resident(D));
}

#[test]
fn spec_capture_refusal_falls_back_to_ordinary_c2() {
    // PL2 capture bit directly: lane depth two, uncached never
    // captured, cancel owes no result.
    {
        let mut sim = Sim::new();
        let pl2 = sim.add_named("pl2", P2T::construct());
        let s_mem = sim.add_named("s_mem", MemReqSink::construct());
        let s_ack = sim.add_named("s_ack", AckSink::construct());
        let s_lr = sim.add_named("s_lr", Pl2LoadRespSink::construct());
        let s_sr = sim.add_named("s_sr", Pl2StoreRespSink::construct());
        let s_push = sim.add_named("s_push", PushSink::construct());
        let svc = sim.add_named("svc", PL2ServiceSinkCL::construct());
        bind_pl2_service_sink(&pl2, &svc);
        {
            let mut p = pl2.borrow_mut();
            bind(&mut p.l1d_pl2_load_resp, &s_lr, Pl2LoadRespSink::recv_ref());
            bind(&mut p.l1d_pl2_store_resp, &s_sr, Pl2StoreRespSink::recv_ref());
            bind(&mut p.pl2_refill_push, &s_push, PushSink::recv_ref());
            bind(&mut p.pl2_mem_req, &s_mem, MemReqSink::recv_ref());
            bind(&mut p.cache_ctrl_ack, &s_ack, AckSink::recv_ref());
        }
        let mut offer_in = Caller::<Pl2LookupOffer, bool>::unbound();
        bind(&mut offer_in, &pl2, P2T::pl2_lookup_ref());
        sim.declare_external(&offer_in);
        let mut resolve_in = Caller::<Pl2Resolve, ()>::unbound();
        bind(&mut resolve_in, &pl2, P2T::pl2_resolve_ref());
        sim.declare_external(&resolve_in);
        sim.elaborate().expect("elaborate direct PL2 rig");
        let offer = |generation: u32, mem: u8| Pl2LookupOffer {
            space: 0,
            lane: 0,
            generation,
            tid: 0,
            order: 0,
            phys_addr: B,
            size: 8,
            idx: 50,
            is_frag1: false,
            cflow_hint: 50,
            bank_map: DCACHE_BANK_MAP_EMPTY,
            use_bank_map: false,
            memory_type: mem,
            want_refill: true,
        };
        let oc = offer_in.clone();
        let mut taken = Vec::new();
        sim.tick_with(|| {
            taken.push(oc.try_call(offer(100, MEM_TYPE_CACHEABLE)));
            taken.push(oc.try_call(offer(101, MEM_TYPE_CACHEABLE)));
            taken.push(oc.try_call(offer(102, MEM_TYPE_CACHEABLE)));
        });
        assert_eq!(
            taken,
            vec![Some(true), Some(true), Some(false)],
            "lane capture depth two refuses the third offer"
        );
        let oc = offer_in.clone();
        let mut nc_taken = None;
        sim.tick_with(|| nc_taken = oc.try_call(offer(103, MEM_TYPE_NC)));
        assert_eq!(nc_taken, Some(false), "uncached offer never captured (3.1)");
        for generation in [100, 101] {
            let rc = resolve_in.clone();
            sim.tick_with(|| {
                rc.call(Pl2Resolve {
                    space: 0,
                    lane: 0,
                    generation,
                    keep: false,
                    tid: 0,
                    order: 0,
                    phys_addr: B,
                    size: 8,
                    idx: 50,
                    is_frag1: false,
                    cflow_hint: 50,
                    bank_map: DCACHE_BANK_MAP_EMPTY,
                    use_bank_map: false,
                    want_refill: true,
                })
            });
        }
        for _ in 0..6 {
            sim.tick();
        }
        assert!(
            pl2.borrow().state_spec_cap.iter().flatten().all(|c| !c.valid),
            "cancel releases every capture"
        );
    }
    // Composed fallback: a refused capture bit leaves the
    // ordinary C2 demand timing and exactly-once echo intact.
    let mut h = Rig::new_with(false);
    h.ticks(2);
    let c0 = h.paired(0, 1, A);
    h.tick(); // C2
    assert_eq!(h.ordinary_log.len(), 1, "refused capture uses ordinary port");
    assert_eq!(h.ordinary_log[0].0, c0 + 2, "ordinary demand timing preserved at C2");
    assert_eq!(h.ordinary_log[0].1.phys_addr, A);
    let (cs, st) = h.wait_status(1);
    assert_eq!(cs, c0 + 3, "status at C3");
    assert!(!st.hit);
    let (_, r) = h.serve_mem_until_resp(1);
    assert_eq!(r.data, extract(&line_seed(A), 0, 8));
    h.ticks(6);
    assert_eq!(h.resp_log.iter().filter(|(_, x)| x.cflow_hint == 1).count(), 1);
    assert_eq!(h.mem_log.iter().filter(|(_, x)| x.paddr == A).count(), 1, "exactly one demand");
}

#[test]
fn spec_grant_retry_and_confirmed_fallback() {
    // Two lanes offer lines in the same PL2 set in one group:
    // one first grant wins, the other retries for the C3 read;
    // both keep with live results and echo exactly once.
    let mut h = Rig::new();
    h.ticks(2);
    h.fill(0, 1, A);
    h.fill(1, 2, A + 0x400); // same PL2 set (bit 10), other tag
    h.l1_inval(A);
    h.l1_inval(A + 0x400);
    let p0 = pro(0, 10, A);
    let p1 = pro(1, 11, A + 0x400);
    let c0 = h.group(
        &[p0, p1],
        &[cont(&p0, A, MEM_TYPE_CACHEABLE), cont(&p1, A + 0x400, MEM_TYPE_CACHEABLE)],
    );
    h.wait_status(10);
    h.wait_status(11);
    assert_eq!(h.resolve_log.iter().filter(|(c, r)| *c == c0 + 3 && r.keep).count(), 2);
    let (cr0, r0) = h.wait_resp(10);
    let (cr1, r1) = h.wait_resp(11);
    assert_eq!(r0.data, extract(&line_seed(A), 0, 8));
    assert_eq!(r1.data, extract(&line_seed(A + 0x400), 0, 8));
    assert!(
        (cr0 - c0).abs_diff(cr1 - c0) <= 1,
        "retry keep stays on the live-result path, not confirmed service"
    );
    h.ticks(6);
    assert_eq!(h.resp_log.iter().filter(|(_, x)| x.cflow_hint == 10).count(), 1);
    assert_eq!(h.resp_log.iter().filter(|(_, x)| x.cflow_hint == 11).count(), 1);
    assert!(h.ordinary_log.is_empty());
}

#[test]
fn spec_maintenance_revoke_forces_confirmed_recheck() {
    let mut h = Rig::new();
    h.ticks(2);
    h.fill(0, 1, A);
    h.l1_inval(A);
    let mems = h.mem_log.len();
    let p = pro(0, 5, A);
    let c0 = h.group(&[p], &[cont(&p, A, MEM_TYPE_CACHEABLE)]);
    // C2: PL2 maintenance invalidates the line under the capture.
    let c = h.pl2_ctrl_in.clone();
    h.tick_with(|| c.call(CacheCtrlCmd { space: 0, op: CBO_INVAL, line_addr: A, tag: 9 }));
    let (cs, st) = h.wait_status(5);
    assert_eq!(cs, c0 + 3);
    assert!(!st.hit);
    assert!(h.resolve_log.last().unwrap().1.keep, "need survives; match revoked");
    // Confirmed service must reacquire: no stale hit result.
    let (_, r) = h.serve_mem_until_resp(5);
    assert_eq!(r.data, extract(&line_seed(A), 0, 8));
    assert_eq!(h.mem_log.len(), mems + 1, "revoked keep reacquires exactly once");
    h.ticks(6);
    assert_eq!(h.resp_log.iter().filter(|(_, x)| x.cflow_hint == 5).count(), 1);
    assert!(h.presence_d(A), "presence re-established by the new fill");
}

#[test]
fn spec_group_throughput_and_coverage() {
    let mut h = Rig::new();
    h.ticks(2);
    // Two full groups on consecutive cycles: six captures live
    // across the C3 resolutions, six keeps, no ordinary demand.
    let lines = [0x2000u64, 0x3000, 0x4000, 0x5000, 0x6000, 0x7000];
    let mut cflows = Vec::new();
    for g in 0..2 {
        let pros: Vec<_> = (0..3).map(|lane| pro(lane, 20 + g * 3 + lane, lines[g * 3 + lane])).collect();
        let conts: Vec<_> = pros
            .iter()
            .enumerate()
            .map(|(lane, p)| cont(p, lines[g * 3 + lane], MEM_TYPE_CACHEABLE))
            .collect();
        if g == 0 {
            let c0 = h.group(&pros, &conts);
            assert_eq!(h.offer_log.len(), 3);
            assert!(h.offer_log.iter().all(|(c, _)| *c == c0 + 1), "R offers at C1");
            // Next prologue group at C2 of the first group: drive
            // prologues now, continuations next tick.
            let pros2: Vec<_> = (0..3).map(|lane| pro(lane, 23 + lane, lines[3 + lane])).collect();
            let c = h.pro_in.clone();
            let ps = pros2.clone();
            h.tick_with(|| {
                for p in &ps {
                    c.call(*p);
                }
            });
            let conts2: Vec<_> = pros2
                .iter()
                .enumerate()
                .map(|(lane, p)| cont(p, lines[3 + lane], MEM_TYPE_CACHEABLE))
                .collect();
            let c = h.cont_in.clone();
            h.tick_with(|| {
                for m in &conts2 {
                    c.call(*m);
                }
            });
            cflows.extend(20..26);
            break;
        }
    }
    for cf in &cflows {
        h.wait_status(*cf);
    }
    for cf in &cflows {
        let (_, r) = h.serve_mem_until_resp(*cf);
        assert_eq!(r.fault, 0);
    }
    h.ticks(8);
    assert_eq!(h.cov.offer, 6, "monitor: six offers");
    assert_eq!(h.cov.keep, 6, "monitor: six keeps");
    assert_eq!(h.cov.cancel, 0);
    assert_eq!(h.cov.ordinary, 0, "no ordinary demand for captured misses");
    assert_eq!(h.cov.mem_read, 6, "six acquisitions, no duplicates");
    for cf in &cflows {
        assert_eq!(h.resp_log.iter().filter(|(_, x)| x.cflow_hint == *cf).count(), 1);
    }
}

#[test]
fn spec_c4_fast_return_preserved_with_cancel() {
    let mut h = Rig::new();
    h.ticks(2);
    h.fill(0, 1, A);
    // First hit trains the microtag predictor (recovery return),
    // second hit is the C4 fast case; both offers cancel.
    h.paired(0, 2, A);
    h.wait_status(2);
    h.wait_resp(2);
    h.ticks(4);
    let c0 = h.paired(0, 3, A);
    let (cs, st) = h.wait_status(3);
    assert_eq!(cs, c0 + 3, "status at C3");
    assert!(st.hit && st.data_on_time, "fast case reserved (4.2)");
    let (cr, r) = h.wait_resp(3);
    assert_eq!(cr, c0 + 4, "fast result at C4");
    assert_eq!(r.data, extract(&line_seed(A), 0, 8));
    assert!(!h.resolve_log.last().unwrap().1.keep, "hit cancels");
    assert!(h.ordinary_log.is_empty());
}

#[test]
fn spec_cancel_on_sbuffer_cover() {
    let mut h = Rig::new();
    h.ticks(2);
    // Store absorbed on the continuation edge covers the load
    // span: coverage alone is not a hit, and the captured offer
    // cancels with no PL2 demand.
    let p = pro(0, 1, B);
    let pc = h.pro_in.clone();
    h.tick_with(|| pc.call(p));
    let cc = h.cont_in.clone();
    let sc = h.store_in.clone();
    let c1 = h.tick_with(|| {
        cc.call(cont(&p, B, MEM_TYPE_CACHEABLE));
        sc.call(StoreToDCacheReq {
            space: 0,
            phys_addr: B,
            size: 8,
            data: 0x1122_3344_5566_7788,
            cbo_type: nova::cl::types::CBO_NONE,
            idx: 90,
            memory_type: MEM_TYPE_CACHEABLE,
            ..StoreToDCacheReq::default()
        });
    });
    let (cs, st) = h.wait_status(1);
    assert_eq!(cs, c1 + 2, "status at C3");
    assert!(!st.hit, "coverage alone does not set hit (3.1)");
    assert_eq!(h.offer_log.len(), 1, "offer made at C1");
    assert!(!h.resolve_log.last().unwrap().1.keep, "complete coverage cancels (3.1)");
    // The drain may retire the cover before pool service; the
    // local retry then reacquires through PL2 exactly once and
    // the store bytes still win the overlay.
    let (_, r) = h.serve_mem_until_resp(1);
    assert_eq!(r.data, 0x1122_3344_5566_7788, "bytes from Sbuffer cover");
    h.ticks(6);
    assert_eq!(h.resp_log.iter().filter(|(_, x)| x.cflow_hint == 1).count(), 1);
}

/// Snoop during a captured speculative lookup (integration of
/// the snoop/back-invalidation and speculative slices): the
/// snoop order point revokes the provisional PL2 match, keep
/// rechecks in confirmed service behind the snoop, and the
/// departing copy neither responds stale nor resurrects; the
/// demand reacquires exactly once after the snoop completes.
#[test]
fn spec_snoop_revoke_forces_confirmed_recheck() {
    let mut h = Rig::new();
    h.ticks(2);
    h.fill(0, 1, A);
    h.l1_inval(A);
    assert!(h.resident(A) && h.presence_d(A), "PL2 copy live, L1 copy gone");
    let mems = h.mem_log.len();
    let p = pro(0, 5, A);
    let c0 = h.group(&[p], &[cont(&p, A, MEM_TYPE_CACHEABLE)]);
    assert_eq!(h.offer_log.len(), 2, "fill offer plus this capture");
    // C2: external Unique snoop lands under the captured lookup,
    // before its tag grant can make the match live.
    let c = h.ext_snoop_in.clone();
    h.tick_with(|| {
        c.call(ExtSnoopReq {
            space: 0,
            line_addr: A,
            snoop_id: 41,
            op: SnoopOp::Unique,
            ret_to_src: true,
            prefer_unique_grant: false,
            do_not_go_to_sd: false,
        })
    });
    let (cs, st) = h.wait_status(5);
    assert_eq!(cs, c0 + 3);
    assert!(!st.hit);
    assert!(h.resolve_log.last().unwrap().1.keep, "need survives; match revoked");
    // No response may ride the revoked provisional hit: the
    // demand waits behind the snoop, then reacquires once.
    let (_, r) = h.serve_mem_until_resp(5);
    assert_eq!(r.data, extract(&line_seed(A), 0, 8));
    assert_eq!(h.mem_log.len(), mems + 1, "revoked keep reacquires exactly once");
    h.ticks(8);
    assert_eq!(h.resp_log.iter().filter(|(_, x)| x.cflow_hint == 5).count(), 1);
    let ext: Vec<_> = h.ext_resp_log.iter().filter(|(_, x)| x.snoop_id == 41).collect();
    assert_eq!(ext.len(), 1, "exactly one external snoop response");
    assert!(ext[0].1.final_invalid, "snoop leaves the line invalid: {:?}", ext[0].1);
    assert!(h.resident(A), "reacquired line resident again");
    assert!(h.presence_d(A), "presence re-established by the new fill, not resurrected");
    // A following load hits the reacquired copy locally.
    h.paired(0, 6, A);
    let (_, st6) = h.wait_status(6);
    assert!(st6.hit, "reacquired copy serves the next load");
}
