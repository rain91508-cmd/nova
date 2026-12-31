//! Cycle-exact schedule checks for the L1D front-end stage
//! split (spec 4.2): C0 registers the fingerprint match vector
//! and tag row, C1 registers tag-match and Sbuffer CAM branch
//! results, C2 reduces them. The split must not move any
//! externally visible slot: miss demand at C2, status at C3,
//! fast data at C4, recovery/cover data at C5, full-width
//! throughput, and backpressure stability.
//!
//! Bare `Sim` tick control, same rig shape as the V5 timing
//! checks; expected cycles derive from the spec schedule.

use nova::cl::l1dcache::{bind_l1d_snoop_ack_sink, L1DCacheCL, SnoopAckSinkCL, SpecLookupSinkCL};
use nova::cl::types::{
    CacheCtrlAck, CacheLineBytes, EvictNotify, L1DPL2LoadReq, L1DPL2LoadResp, L1DPL2StoreReq,
    LoadDCacheResp, LoadToDCacheReq, PL2RefillPush, PairedLoadContinuation,
    PairedLoadPrologue, PairedLoadResp, PairedLoadStatus, StoreDCacheResp, StoreToDCacheReq,
    CACHE_LINE_ZERO, CBO_NONE, DCACHE_BANK_MAP_EMPTY, MEM_TYPE_CACHEABLE,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim, TapReceiver};

// ---------------------------------------------------------------- sinks
macro_rules! sink {
    ($name:ident, $msg:ty) => {
        #[cl_component]
        struct $name {
            #[state(default = false)]
            pub stall: bool,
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
            #[callee(rdy = !self.stall)]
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
sink!(Pl2LoadSink, L1DPL2LoadReq);
sink!(Pl2StoreSink, L1DPL2StoreReq);
sink!(AckSink, CacheCtrlAck);
sink!(EvictSink, EvictNotify);
sink!(StatusSink, PairedLoadStatus);
sink!(PairedRespSink, PairedLoadResp);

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
fn pro(lane: usize, idx: usize, cflow: usize, vaddr: u64, size: u8) -> PairedLoadPrologue {
    PairedLoadPrologue {
        lane,
        tid: 0,
        order: 0,
        idx,
        is_frag1: false,
        cflow_hint: cflow,
        vaddr,
        size,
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

// ================================================================ L1D rig
// 16 sets x 2 ways, R=3, pool 12 (spec 7.1 minimum R x 4), Sbuffer 4.
type L1Dut = L1DCacheCL<16, 2, 3, 12, 4, 8>;

struct L1 {
    sim: Sim,
    cyc: u64,
    pro_in: Caller<PairedLoadPrologue, ()>,
    cont_in: Caller<PairedLoadContinuation, ()>,
    refill_in: Caller<PL2RefillPush, ()>,
    store_in: Caller<StoreToDCacheReq, ()>,
    load_in: Caller<LoadToDCacheReq, ()>,
    pl2_resp_in: Caller<L1DPL2LoadResp, ()>,
    status_tap: TapReceiver<PairedLoadStatus, ()>,
    resp_tap: TapReceiver<PairedLoadResp, ()>,
    pl2_load_tap: TapReceiver<L1DPL2LoadReq, ()>,
    pl2_store_tap: TapReceiver<L1DPL2StoreReq, ()>,
    load_resp_tap: TapReceiver<LoadDCacheResp, ()>,
    store_resp_tap: TapReceiver<StoreDCacheResp, ()>,
    status_log: Vec<(u64, PairedLoadStatus)>,
    resp_log: Vec<(u64, PairedLoadResp)>,
    pl2_load_log: Vec<(u64, L1DPL2LoadReq)>,
    pl2_store_log: Vec<(u64, L1DPL2StoreReq)>,
    load_resp_log: Vec<(u64, LoadDCacheResp)>,
    store_resp_log: Vec<(u64, StoreDCacheResp)>,
    paired_resp_sink: CompHandle<PairedRespSink>,
    pl2_load_sink: CompHandle<Pl2LoadSink>,
    pl2_store_sink: CompHandle<Pl2StoreSink>,
    load_resp_sink: CompHandle<LoadRespSink>,
    store_resp_sink: CompHandle<StoreRespSink>,
}

impl L1 {
    fn new() -> Self {
        let mut sim = Sim::new();
        let dut = sim.add_named("l1d", L1Dut::construct());
        let snoop_ack_sink = sim.add_named("snoop_ack_sink", SnoopAckSinkCL::construct());
        bind_l1d_snoop_ack_sink(&dut, &snoop_ack_sink);
        let s_load = sim.add_named("s_load", LoadRespSink::construct());
        let s_store = sim.add_named("s_store", StoreRespSink::construct());
        let s_pl2l = sim.add_named("s_pl2l", Pl2LoadSink::construct());
        let s_pl2s = sim.add_named("s_pl2s", Pl2StoreSink::construct());
        let s_ack = sim.add_named("s_ack", AckSink::construct());
        let s_evict = sim.add_named("s_evict", EvictSink::construct());
        let s_status = sim.add_named("s_status", StatusSink::construct());
        let s_presp = sim.add_named("s_presp", PairedRespSink::construct());
        let spec_sink = sim.add_named("spec_sink", SpecLookupSinkCL::construct());
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.lsq_dcache_load_resp, &s_load, LoadRespSink::recv_ref());
            bind(&mut d.lsq_dcache_store_resp, &s_store, StoreRespSink::recv_ref());
            bind(&mut d.l1d_pl2_load_req, &s_pl2l, Pl2LoadSink::recv_ref());
            bind(&mut d.l1d_pl2_store_req, &s_pl2s, Pl2StoreSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &s_ack, AckSink::recv_ref());
            bind(&mut d.evict_notify, &s_evict, EvictSink::recv_ref());
            bind(&mut d.lsq_dcache_paired_status, &s_status, StatusSink::recv_ref());
            bind(&mut d.lsq_dcache_paired_load_resp, &s_presp, PairedRespSink::recv_ref());
            bind(&mut d.pl2_lookup, &spec_sink, SpecLookupSinkCL::pl2_lookup_in_ref());
            bind(&mut d.pl2_resolve, &spec_sink, SpecLookupSinkCL::pl2_resolve_in_ref());
        }
        let status_tap = sim.tap(&dut.borrow().lsq_dcache_paired_status.clone(), "status");
        let resp_tap = sim.tap(&dut.borrow().lsq_dcache_paired_load_resp.clone(), "presp");
        let pl2_load_tap = sim.tap(&dut.borrow().l1d_pl2_load_req.clone(), "pl2l");
        let pl2_store_tap = sim.tap(&dut.borrow().l1d_pl2_store_req.clone(), "pl2s");
        let load_resp_tap = sim.tap(&dut.borrow().lsq_dcache_load_resp.clone(), "lresp");
        let store_resp_tap = sim.tap(&dut.borrow().lsq_dcache_store_resp.clone(), "sresp");
        macro_rules! ext {
            ($req:ty, $callee:ident) => {{
                let mut caller = Caller::<$req, ()>::unbound();
                bind(&mut caller, &dut, L1Dut::$callee());
                sim.declare_external(&caller);
                caller
            }};
            ($req:ty, $callee:ident, $idx:expr) => {{
                let mut caller = Caller::<$req, ()>::unbound();
                bind(&mut caller, &dut, L1Dut::$callee($idx));
                sim.declare_external(&caller);
                caller
            }};
        }
        let pro_in = ext!(PairedLoadPrologue, lsq_dcache_paired_prologue_ref);
        let cont_in = ext!(PairedLoadContinuation, lsq_dcache_paired_continuation_ref);
        let refill_in = ext!(PL2RefillPush, pl2_refill_push_ref);
        let store_in = ext!(StoreToDCacheReq, lsq_dcache_store_pa_req_ref);
        let load_in = ext!(LoadToDCacheReq, lsq_dcache_load_pa_req_ref, 0);
        let pl2_resp_in = ext!(L1DPL2LoadResp, l1d_pl2_load_resp_ref);
        sim.elaborate().expect("elaborate L1D V5 rig");
        L1 {
            sim,
            cyc: 0,
            pro_in,
            cont_in,
            refill_in,
            store_in,
            load_in,
            pl2_resp_in,
            status_tap,
            resp_tap,
            pl2_load_tap,
            pl2_store_tap,
            load_resp_tap,
            store_resp_tap,
            status_log: Vec::new(),
            resp_log: Vec::new(),
            pl2_load_log: Vec::new(),
            pl2_store_log: Vec::new(),
            load_resp_log: Vec::new(),
            store_resp_log: Vec::new(),
            paired_resp_sink: s_presp,
            pl2_load_sink: s_pl2l,
            pl2_store_sink: s_pl2s,
            load_resp_sink: s_load,
            store_resp_sink: s_store,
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
        for ev in self.pl2_load_tap.drain() {
            self.pl2_load_log.push((c, ev.args));
        }
        for ev in self.pl2_store_tap.drain() {
            self.pl2_store_log.push((c, ev.args));
        }
        for ev in self.load_resp_tap.drain() {
            self.load_resp_log.push((c, ev.args));
        }
        for ev in self.store_resp_tap.drain() {
            self.store_resp_log.push((c, ev.args));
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
    fn tick_call<T: Copy>(&mut self, caller: &Caller<T, ()>, msg: T) -> u64 {
        let c = caller.clone();
        self.sim.tick_with(|| c.call(msg));
        self.cyc += 1;
        self.collect();
        self.cyc
    }
    /// Prologues at C0 (one tick), continuations at C1 (next tick).
    /// Returns the C0 tick.
    fn group(&mut self, pros: &[PairedLoadPrologue], conts: &[PairedLoadContinuation]) -> u64 {
        let c = self.pro_in.clone();
        let ps: Vec<_> = pros.to_vec();
        self.sim.tick_with(|| {
            for p in &ps {
                c.call(*p);
            }
        });
        self.cyc += 1;
        self.collect();
        let c0 = self.cyc;
        let c = self.cont_in.clone();
        let cs: Vec<_> = conts.to_vec();
        self.sim.tick_with(|| {
            for m in &cs {
                c.call(*m);
            }
        });
        self.cyc += 1;
        self.collect();
        c0
    }
    fn refill(&mut self, line: u64) {
        let c = self.refill_in.clone();
        self.tick_call(&c, PL2RefillPush { space: 0, line_addr: line, line_data: line_seed(line) });
        self.ticks(2);
    }
    fn status_of(&self, cflow: usize) -> Option<(u64, PairedLoadStatus)> {
        self.status_log.iter().rev().find(|(_, s)| s.cflow_hint == cflow).copied()
    }
    fn resp_of(&self, cflow: usize) -> Option<(u64, PairedLoadResp)> {
        self.resp_log.iter().rev().find(|(_, r)| r.cflow_hint == cflow).copied()
    }
    fn wait_status(&mut self, cflow: usize) -> (u64, PairedLoadStatus) {
        for _ in 0..50 {
            if let Some(v) = self.status_of(cflow) {
                return v;
            }
            self.tick();
        }
        panic!("timeout status cflow {cflow}");
    }
    fn wait_resp(&mut self, cflow: usize) -> (u64, PairedLoadResp) {
        for _ in 0..100 {
            if let Some(v) = self.resp_of(cflow) {
                return v;
            }
            self.tick();
        }
        panic!("timeout resp cflow {cflow}");
    }
    /// One paired hit that trains the way predictor; returns C0.
    fn train(&mut self, lane: usize, cflow: usize, addr: u64) -> u64 {
        let p = pro(lane, cflow, cflow, addr, 8);
        let c0 = self.group(&[p], &[cont(&p, addr, MEM_TYPE_CACHEABLE)]);
        let (cs, st) = self.wait_status(cflow);
        assert_eq!(cs, c0 + 3, "train status at C3");
        assert!(st.hit && !st.data_on_time, "first hit is recovery (no prediction yet)");
        let (cr, _) = self.wait_resp(cflow);
        assert_eq!(cr, c0 + 5, "recovery resp at C5");
        self.ticks(2);
        c0
    }
    fn store(&mut self, addr: u64, size: u8, data: u64, idx: usize, cbo: u8) -> u64 {
        // Legal sender (spec 0.3): present only when the store
        // port is ready; a held maintenance beat behind a
        // promoted drain backpressures the next presentation.
        for _ in 0..100 {
            if self.store_in.rdy() {
                break;
            }
            self.tick();
        }
        assert!(self.store_in.rdy(), "store port never ready");
        let c = self.store_in.clone();
        self.tick_call(&c, StoreToDCacheReq {
            space: 0,
            phys_addr: addr,
            size,
            data,
            cbo_type: cbo,
            idx,
            memory_type: MEM_TYPE_CACHEABLE,
            ..StoreToDCacheReq::default()
        })
    }
}


// ================================================================ tests

/// Fast hit, miss and Sbuffer cover keep their spec slots
/// after the front-end split.
#[test]
fn fo4_front_schedule_matrix() {
    let mut h = L1::new();
    h.ticks(2);
    h.refill(0x2000);
    // Miss: demand at C2, status at C3, echo after PL2 response.
    let p = pro(1, 3, 3, 0x6000, 8);
    let c0 = h.group(&[p], &[cont(&p, 0x6000, MEM_TYPE_CACHEABLE)]);
    h.tick(); // C2
    assert_eq!(h.pl2_load_log.len(), 1, "miss demand at C2");
    assert_eq!(h.pl2_load_log[0].0, c0 + 2);
    let (cs, st) = h.wait_status(3);
    assert_eq!((cs, st.hit, st.data_on_time), (c0 + 3, false, false));
    let c = h.pl2_resp_in.clone();
    h.tick_call(&c, L1DPL2LoadResp {
        space: 0,
        idx: 3, data: 0xABCD, phys_addr: 0x6000, size: 8, cflow_hint: 3,
        ..L1DPL2LoadResp::default()
    });
    assert_eq!(h.wait_resp(3).1.data, 0xABCD);
    // Trained hit: status C3, fast data C4.
    h.train(0, 4, 0x2000);
    let p = pro(0, 5, 5, 0x2000, 8);
    let c0 = h.group(&[p], &[cont(&p, 0x2000, MEM_TYPE_CACHEABLE)]);
    let (cs, st) = h.wait_status(5);
    assert_eq!((cs, st.hit, st.data_on_time), (c0 + 3, true, true));
    let (cr, r) = h.wait_resp(5);
    assert_eq!(cr, c0 + 4, "fast data at C4");
    assert_eq!(r.data, extract(&line_seed(0x2000), 0, 8));
    // Sbuffer full cover of a non-resident line: no demand,
    // status hit=0 at C3, forwarded data at C5.
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x3000, 8, 0x1122_3344_5566_7788, 90, CBO_NONE);
    h.ticks(2);
    let before = h.pl2_load_log.len();
    let p = pro(0, 6, 6, 0x3000, 8);
    let c0 = h.group(&[p], &[cont(&p, 0x3000, MEM_TYPE_CACHEABLE)]);
    let (cs, st) = h.wait_status(6);
    assert_eq!((cs, st.hit, st.data_on_time), (c0 + 3, false, false));
    let (cr, r) = h.wait_resp(6);
    assert_eq!(cr, c0 + 5, "cover data at C5");
    assert_eq!(r.data, 0x1122_3344_5566_7788);
    assert_eq!(h.pl2_load_log.len(), before, "covered miss issues no demand");
    // Partial cover is a miss: demand at C2.
    let p = pro(0, 7, 7, 0x3008, 8);
    let c0 = h.group(&[p], &[cont(&p, 0x3008, MEM_TYPE_CACHEABLE)]);
    h.tick(); // C2
    assert_eq!(h.pl2_load_log.len(), before + 1, "partial cover demands at C2");
    assert_eq!(h.pl2_load_log[before].0, c0 + 2);
    let (cs, st) = h.wait_status(7);
    assert_eq!((cs, st.hit), (c0 + 3, false));
}

/// Full-width throughput: three lanes x three consecutive miss
/// groups; each group issues R demands at its C2 and delivers
/// R statuses at its C3 (no compression from the split).
#[test]
fn fo4_front_throughput() {
    let mut h = L1::new();
    h.ticks(2);
    let mut c0s = Vec::new();
    for g in 0..3usize {
        let base = 0x2000 + (g as u64) * 0x1000;
        let pros: Vec<_> = (0..3)
            .map(|lane| pro(lane, g * 3 + lane, g * 3 + lane, base + (lane as u64) * 0x40, 4))
            .collect();
        let c = h.pro_in.clone();
        let ps = pros.clone();
        let cc = h.cont_in.clone();
        h.sim.tick_with(|| {
            for p in &ps {
                c.call(*p);
            }
            if g > 0 {
                let pbase = 0x2000 + ((g - 1) as u64) * 0x1000;
                for lane in 0..3 {
                    let prev = pro(lane, (g - 1) * 3 + lane, (g - 1) * 3 + lane, pbase + (lane as u64) * 0x40, 4);
                    cc.call(cont(&prev, pbase + (lane as u64) * 0x40, MEM_TYPE_CACHEABLE));
                }
            }
        });
        h.cyc += 1;
        h.collect();
        c0s.push(h.cyc);
    }
    let cc = h.cont_in.clone();
    h.sim.tick_with(|| {
        for lane in 0..3 {
            let addr = 0x4000 + (lane as u64) * 0x40;
            let p = pro(lane, 6 + lane, 6 + lane, addr, 4);
            cc.call(cont(&p, addr, MEM_TYPE_CACHEABLE));
        }
    });
    h.cyc += 1;
    h.collect();
    h.ticks(6);
    assert_eq!(h.status_log.len(), 9);
    assert_eq!(h.pl2_load_log.len(), 9, "one demand per miss");
    for g in 0..3usize {
        let n_status = h.status_log.iter().filter(|(c, _)| *c == c0s[g] + 3).count();
        assert_eq!(n_status, 3, "group {g}: R statuses at C3");
        let n_demand = h.pl2_load_log.iter().filter(|(c, _)| *c == c0s[g] + 2).count();
        assert_eq!(n_demand, 3, "group {g}: R demands at C2");
    }
}

/// Backpressure: a stalled paired-response sink holds the fast
/// result exactly once; status still fires at C3 and a stalled
/// PL2 sink delays only the miss issue, not the status.
#[test]
fn fo4_front_backpressure() {
    let mut h = L1::new();
    h.ticks(2);
    h.refill(0x2000);
    h.train(0, 20, 0x2000);
    h.paired_resp_sink.borrow_mut().stall = true;
    let p = pro(0, 22, 22, 0x2000, 8);
    let c0 = h.group(&[p], &[cont(&p, 0x2000, MEM_TYPE_CACHEABLE)]);
    let (cs, st) = h.wait_status(22);
    assert_eq!((cs, st.data_on_time), (c0 + 3, true));
    h.ticks(4);
    assert!(h.resp_of(22).is_none(), "stalled result not accepted");
    h.paired_resp_sink.borrow_mut().stall = false;
    let (_, r) = h.wait_resp(22);
    assert_eq!(r.data, extract(&line_seed(0x2000), 0, 8));
    h.ticks(3);
    assert_eq!(h.resp_log.iter().filter(|(_, r)| r.cflow_hint == 22).count(), 1);
    // Miss under PL2 backpressure: status at C3, one delayed issue.
    h.pl2_load_sink.borrow_mut().stall = true;
    let p = pro(1, 21, 21, 0x6000, 8);
    let c0 = h.group(&[p], &[cont(&p, 0x6000, MEM_TYPE_CACHEABLE)]);
    let (cs, st) = h.wait_status(21);
    assert_eq!((cs, st.hit), (c0 + 3, false));
    h.ticks(4);
    assert!(h.pl2_load_log.is_empty());
    h.pl2_load_sink.borrow_mut().stall = false;
    h.tick();
    assert_eq!(h.pl2_load_log.len(), 1, "exactly one delayed issue");
    h.ticks(3);
    assert_eq!(h.pl2_load_log.len(), 1);
}

/// A refill published at the C0 edge is a resident-form hit for
/// the prologue accepted in the same cycle ordering window, and
/// a same-set training write suppresses only the prediction
/// (recovery data at C5, status still C3). The refill is
/// presented after the prologue in one tick, which joint
/// acceptance permits by call order.
#[test]
fn fo4_front_c0_fill_and_train_suppress() {
    let mut h = L1::new();
    h.ticks(2);
    h.refill(0x2000);
    h.train(0, 30, 0x2000);
    // Prologue for a second line in the same set, then a refill
    // of that line in the same tick: the C1 compare must see
    // the published line (hit), with prediction suppressed by
    // the replacement, so data recovers at C5.
    let p = pro(0, 31, 31, 0x2400, 8);
    let pc = h.pro_in.clone();
    let rc = h.refill_in.clone();
    h.sim.tick_with(|| {
        pc.call(p);
        rc.call(PL2RefillPush { space: 0, line_addr: 0x2400, line_data: line_seed(0x2400) });
    });
    h.cyc += 1;
    h.collect();
    let c0 = h.cyc;
    let cc = h.cont_in.clone();
    h.tick_call(&cc, cont(&p, 0x2400, MEM_TYPE_CACHEABLE));
    let (cs, st) = h.wait_status(31);
    assert_eq!(cs, c0 + 3);
    assert!(st.hit && !st.data_on_time, "C0-edge fill hits, no fast grant");
    let (cr, r) = h.wait_resp(31);
    assert_eq!(cr, c0 + 5, "recovery data at C5");
    assert_eq!(r.data, extract(&line_seed(0x2400), 0, 8));
    assert!(h.pl2_load_log.is_empty(), "published fill issues no demand");
}
