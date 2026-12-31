//! V5 timing / backpressure / arbitration cycle checks
//! (plan `docs/plans/2026-12-29-dcache-gap-closure-plan.md` V5).
//!
//! Expected values derive from `docs/spec/block/L1DCache_Block_Spec.md`
//! (paired C0-C4 schedule 4.2, status 1.3, backpressure 3.8,
//! MaxDeferrals 3.8/7) and `docs/spec/block/PL2_Block_Spec.md`
//! (arbitration 2.2, hit pipeline 4.1, return arbitration 4.2,
//! AgeLimit 7.2), never from the DUT. Where the spec fixes no
//! latency (independent PA read 4.3, PL2 ordinary confirmed
//! service), the test pins the observed latency as a labelled
//! characterisation bound, not a spec deadline.
//!
//! Bare `Sim` tick control: every output is timestamped with the
//! tick that presented it, so cycle deltas are exact. This file
//! is disjoint from the UVM coverage files (no coverage model).
//!
//! The V5-F1..F7 probes at the end assert the spec behaviour
//! for the timing findings of the re-audit; they failed against
//! the baseline DUT and are green regressions after the fix
//! slice (landing record 2026-12-30-dcache-v5-timing-fixes).

use nova::cl::l1dcache::{bind_l1d_snoop_ack_sink, L1DCacheCL, SnoopAckSinkCL, SpecLookupSinkCL};
use nova::cl::params::L2_HIT_LAT;
use nova::cl::pl2_cache::{bind_pl2_service_sink, PL2CacheCL, PL2ServiceSinkCL};
use nova::cl::pl2_chi::{return_hint, work_rank, WorkClass, PRODUCTION_PROFILE};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, EvictNotify, L1DPL2LoadReq, L1DPL2LoadResp,
    L1DPL2StoreReq, L1DPL2StoreResp, LoadDCacheResp, LoadToDCacheReq, PL2MemReq, PL2MemResp,
    PL2RefillPush, PairedLoadContinuation, PairedLoadPrologue, PairedLoadResp, PairedLoadStatus,
    StoreDCacheResp, StoreToDCacheReq, CACHE_LINE_ZERO, CBO_CLEAN, CBO_INVAL,
    CBO_NONE, DCACHE_BANK_MAP_EMPTY, MEM_TYPE_CACHEABLE, MEM_TYPE_NC,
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
sink!(Pl2LoadRespSink, L1DPL2LoadResp);
sink!(Pl2StoreRespSink, L1DPL2StoreResp);
sink!(PushSink, PL2RefillPush);
sink!(MemReqSink, PL2MemReq);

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
    load_in: [Caller<LoadToDCacheReq, ()>; 3],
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
        let load_in = [
            ext!(LoadToDCacheReq, lsq_dcache_load_pa_req_ref, 0),
            ext!(LoadToDCacheReq, lsq_dcache_load_pa_req_ref, 1),
            ext!(LoadToDCacheReq, lsq_dcache_load_pa_req_ref, 2),
        ];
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

// ================================================================ L1D tests

/// Spec 4.2/3.3 schedule matrix: every outcome class delivers its
/// status at exactly C3; fast data at C4, recovery at C5, miss
/// demand to PL2 at C2 (before the status), cancel/NC no echo.
#[test]
fn v5_l1d_paired_schedule_matrix() {
    let mut h = L1::new();
    h.ticks(2);
    h.refill(0x2000);
    // Cancel (pa_valid=0): status 0/0 at C3, no PL2, no echo.
    let p = pro(0, 1, 1, 0x2000, 4);
    let mut cancel = cont(&p, 0x2000, MEM_TYPE_CACHEABLE);
    cancel.pa_valid = false;
    let c0 = h.group(&[p], &[cancel]);
    let (cs, st) = h.wait_status(1);
    assert_eq!((cs, st.hit, st.data_on_time), (c0 + 3, false, false));
    h.ticks(6);
    assert!(h.resp_of(1).is_none() && h.pl2_load_log.is_empty(), "cancel: no demand (3.3)");
    // NC continuation: same fixed slot, LSQ owns the later read.
    let p = pro(0, 2, 2, 0x5000, 4);
    let c0 = h.group(&[p], &[cont(&p, 0x5000, MEM_TYPE_NC)]);
    let (cs, st) = h.wait_status(2);
    assert_eq!((cs, st.hit, st.data_on_time), (c0 + 3, false, false));
    h.ticks(4);
    assert!(h.resp_of(2).is_none() && h.pl2_load_log.is_empty(), "NC: no demand (3.3)");
    // Miss: PL2 demand at C2 with want_refill, status miss at C3,
    // echo only after the PL2 response.
    let p = pro(1, 3, 3, 0x6000, 8);
    let c0 = h.group(&[p], &[cont(&p, 0x6000, MEM_TYPE_CACHEABLE)]);
    h.tick(); // C2
    assert_eq!(h.pl2_load_log.len(), 1, "miss demand issued at C2 (3.3)");
    assert_eq!(h.pl2_load_log[0].0, c0 + 2);
    assert!(h.pl2_load_log[0].1.want_refill && h.pl2_load_log[0].1.phys_addr == 0x6000);
    let (cs, st) = h.wait_status(3);
    assert_eq!((cs, st.hit, st.data_on_time), (c0 + 3, false, false));
    assert!(h.resp_of(3).is_none(), "miss echo waits for PL2");
    let c = h.pl2_resp_in.clone();
    let tr = h.tick_call(&c, L1DPL2LoadResp {
        space: 0,
        idx: 3, data: 0xABCD, phys_addr: 0x6000, size: 8, cflow_hint: 3,
        ..L1DPL2LoadResp::default()
    });
    let (cr, r) = h.wait_resp(3);
    assert_eq!(r.data, 0xABCD);
    assert!(cr > tr && cr <= tr + 2, "echo promptly after PL2 resp: resp {tr} echo {cr}");
    // Hit recovery then fast.
    h.train(0, 4, 0x2000);
    let p = pro(0, 5, 5, 0x2000, 8);
    let c0 = h.group(&[p], &[cont(&p, 0x2000, MEM_TYPE_CACHEABLE)]);
    let (cs, st) = h.wait_status(5);
    assert_eq!((cs, st.hit, st.data_on_time), (c0 + 3, true, true), "fast status C3");
    let (cr, r) = h.wait_resp(5);
    assert_eq!(cr, c0 + 4, "fast data at C4 (4.2)");
    assert_eq!(r.data, extract(&line_seed(0x2000), 0, 8));
}

/// Spec 4.1: the lookup pipeline accepts a fresh group each
/// cycle; three lanes x three consecutive groups each keep their
/// own C3 slot (no compression, 2.4).
#[test]
fn v5_l1d_pipeline_group_throughput() {
    let mut h = L1::new();
    h.ticks(2);
    // Group g prologues at tick T+g, continuations at T+g+1
    // (interleaved with the next group's prologues).
    let mut c0s = Vec::new();
    for g in 0..3usize {
        let pros: Vec<_> = (0..3).map(|lane| pro(lane, g * 3 + lane, g * 3 + lane, 0x2000, 4)).collect();
        let c = h.pro_in.clone();
        let ps = pros.clone();
        // Continuations of the previous group ride this same tick
        // only for g>0 via a second caller in the same closure.
        let cc = h.cont_in.clone();
        h.sim.tick_with(|| {
            for p in &ps {
                c.call(*p);
            }
            if g > 0 {
                for lane in 0..3 {
                    let prev = pro(lane, (g - 1) * 3 + lane, (g - 1) * 3 + lane, 0x2000, 4);
                    let mut cancel = cont(&prev, 0x2000, MEM_TYPE_CACHEABLE);
                    cancel.pa_valid = false;
                    cc.call(cancel);
                }
            }
        });
        h.cyc += 1;
        h.collect();
        c0s.push(h.cyc);
    }
    // Final group's continuations.
    let cc = h.cont_in.clone();
    h.sim.tick_with(|| {
        for lane in 0..3 {
            let p = pro(lane, 6 + lane, 6 + lane, 0x2000, 4);
            let mut cancel = cont(&p, 0x2000, MEM_TYPE_CACHEABLE);
            cancel.pa_valid = false;
            cc.call(cancel);
        }
    });
    h.cyc += 1;
    h.collect();
    h.ticks(6);
    assert_eq!(h.status_log.len(), 9, "one status per prologue");
    for g in 0..3usize {
        for lane in 0..3usize {
            let (cs, st) = h.status_of(g * 3 + lane).expect("status");
            assert_eq!(cs, c0s[g] + 3, "group {g} lane {lane} status at its C3");
            assert_eq!(st.lane, lane);
        }
    }
    // Three statuses share each C3 tick (full-width slot).
    for g in 0..3usize {
        let n = h.status_log.iter().filter(|(c, _)| *c == c0s[g] + 3).count();
        assert_eq!(n, 3, "group {g}: R statuses in one cycle");
    }
}

/// Spec 4.2 fast case + 3.8 arbitration: two trained lanes want
/// the same data bank in one group; ascending lane wins the fast
/// grant, the loser reports data_on_time=0 and returns at C5.
/// A multi-sector hit and an Sbuffer-cover hit are never fast.
#[test]
fn v5_l1d_bank_arbitration_and_fast_exclusions() {
    let mut h = L1::new();
    h.ticks(2);
    // 0x2000 set0 way0, 0x2040 set1 way0: same sector-0 bank in
    // the direct mapping (bank = way*4+sector, spec 2.1 other
    // geometries).
    h.refill(0x2000);
    h.refill(0x2040);
    h.train(0, 10, 0x2000);
    h.train(1, 11, 0x2040);
    let p0 = pro(0, 12, 12, 0x2000, 8);
    let p1 = pro(1, 13, 13, 0x2040, 8);
    let c0 = h.group(&[p0, p1], &[cont(&p0, 0x2000, MEM_TYPE_CACHEABLE), cont(&p1, 0x2040, MEM_TYPE_CACHEABLE)]);
    let (_, s0) = h.wait_status(12);
    let (_, s1) = h.wait_status(13);
    assert!(s0.hit && s0.data_on_time, "lane0 wins bank grant");
    assert!(s1.hit && !s1.data_on_time, "lane1 loses bank grant (3.8 ascending lane)");
    assert_eq!(h.wait_resp(12).0, c0 + 4);
    assert_eq!(h.wait_resp(13).0, c0 + 5, "bank loser recovers at C5");
    // Multi-sector scalar (offset 14, size 4 crosses sector 0/1).
    let p = pro(0, 14, 14, 0x200e, 4);
    let c0 = h.group(&[p], &[cont(&p, 0x200e, MEM_TYPE_CACHEABLE)]);
    let (_, st) = h.wait_status(14);
    assert!(st.hit && !st.data_on_time, "multi-sector is not the fast case (4.2)");
    assert_eq!(h.wait_resp(14).0, c0 + 5);
    // Sbuffer full cover of a non-resident line: hit=0 (3.1),
    // data from cover at C5. Stall the drain sink so the entry
    // stays live.
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x3000, 8, 0x1122_3344_5566_7788, 90, CBO_NONE);
    h.ticks(2);
    let p = pro(0, 15, 15, 0x3000, 8);
    let c0 = h.group(&[p], &[cont(&p, 0x3000, MEM_TYPE_CACHEABLE)]);
    let (cs, st) = h.wait_status(15);
    assert_eq!(cs, c0 + 3);
    assert!(!st.hit && !st.data_on_time, "coverage alone does not set hit (3.1)");
    let (cr, r) = h.wait_resp(15);
    assert_eq!(cr, c0 + 5);
    assert_eq!(r.data, 0x1122_3344_5566_7788);
    assert!(h.pl2_load_log.is_empty(), "covered miss issues no PL2 demand");
}

/// Spec 3.8: a stalled PL2 load sink delays the miss issue but
/// not the C3 status; the demand issues exactly once when the
/// sink opens. A stalled paired-response sink holds the fast
/// result stable/exactly-once, does not block another lane's
/// status, and excludes its lane from new fast grants.
#[test]
fn v5_l1d_backpressure_status_and_stall_stability() {
    let mut h = L1::new();
    h.ticks(2);
    h.refill(0x2000);
    h.train(0, 20, 0x2000);
    // Miss under PL2 backpressure.
    h.pl2_load_sink.borrow_mut().stall = true;
    let p = pro(1, 21, 21, 0x6000, 8);
    let c0 = h.group(&[p], &[cont(&p, 0x6000, MEM_TYPE_CACHEABLE)]);
    let (cs, st) = h.wait_status(21);
    assert_eq!((cs, st.hit), (c0 + 3, false), "status not blocked by PL2 stall (3.8)");
    h.ticks(4);
    assert!(h.pl2_load_log.is_empty(), "no issue while sink stalled");
    h.pl2_load_sink.borrow_mut().stall = false;
    h.tick();
    assert_eq!(h.pl2_load_log.len(), 1, "exactly one delayed issue");
    h.ticks(3);
    assert_eq!(h.pl2_load_log.len(), 1, "retry cannot duplicate PL2 transfer (3.8)");
    let c = h.pl2_resp_in.clone();
    h.tick_call(&c, L1DPL2LoadResp {
        space: 0,
        idx: 21, data: 7, phys_addr: 0x6000, size: 8, cflow_hint: 21,
        ..L1DPL2LoadResp::default()
    });
    assert_eq!(h.wait_resp(21).1.data, 7);
    // Fast result under response backpressure.
    h.paired_resp_sink.borrow_mut().stall = true;
    let p = pro(0, 22, 22, 0x2000, 8);
    let c0 = h.group(&[p], &[cont(&p, 0x2000, MEM_TYPE_CACHEABLE)]);
    let (cs, st) = h.wait_status(22);
    assert_eq!((cs, st.data_on_time), (c0 + 3, true));
    h.ticks(4); // past C4
    assert!(h.resp_of(22).is_none(), "stalled result not accepted");
    // Another lane's status still fires during the stall; a new
    // prologue on the stalled lane gets no fast grant (3.8).
    let p = pro(0, 23, 23, 0x2000, 8);
    let c0b = h.group(&[p], &[cont(&p, 0x2000, MEM_TYPE_CACHEABLE)]);
    let (cs, st) = h.wait_status(23);
    assert_eq!(cs, c0b + 3, "status independent of stalled result (2.5/3.8)");
    assert!(st.hit && !st.data_on_time, "stalled lane excluded from fast grant (3.8)");
    h.paired_resp_sink.borrow_mut().stall = false;
    let (cr22, r22) = h.wait_resp(22);
    let (cr23, _) = h.wait_resp(23);
    assert_eq!(r22.data, extract(&line_seed(0x2000), 0, 8), "payload stable under stall");
    assert!(cr22 < cr23, "older stalled result drains first: {cr22} !< {cr23}");
    h.ticks(3);
    assert_eq!(h.resp_log.iter().filter(|(_, r)| r.cflow_hint == 22).count(), 1);
}

/// Spec 3.8 pool service: recovery demands on one lane present
/// oldest-first, one per lane per cycle, after a stall.
#[test]
fn v5_l1d_pool_oldest_first() {
    let mut h = L1::new();
    h.ticks(2);
    h.refill(0x2000);
    h.refill(0x2040);
    h.paired_resp_sink.borrow_mut().stall = true;
    // Two untrained (recovery) hits on lane 0, consecutive groups.
    let p = pro(0, 30, 30, 0x2000, 8);
    h.group(&[p], &[cont(&p, 0x2000, MEM_TYPE_CACHEABLE)]);
    h.ticks(2);
    let p = pro(0, 31, 31, 0x2040, 8);
    h.group(&[p], &[cont(&p, 0x2040, MEM_TYPE_CACHEABLE)]);
    h.ticks(6);
    assert!(h.resp_log.is_empty());
    h.paired_resp_sink.borrow_mut().stall = false;
    let (c30, _) = h.wait_resp(30);
    let (c31, _) = h.wait_resp(31);
    assert!(c30 < c31, "oldest demand wins (3.8): {c30} !< {c31}");
    assert_eq!(c31, c30 + 1, "one presentation per lane per cycle");
}

/// Spec 3.2 store response first opportunity is the next cycle;
/// spec 3.9 drain selection is oldest-eligible, one per cycle,
/// after PL2 store backpressure.
#[test]
fn v5_l1d_store_resp_and_drain_order() {
    let mut h = L1::new();
    h.ticks(2);
    h.pl2_store_sink.borrow_mut().stall = true;
    let t = h.store(0x3000, 8, 0xAA, 40, CBO_NONE);
    h.tick();
    assert_eq!(h.store_resp_log.len(), 1);
    assert_eq!(h.store_resp_log[0].0, t + 1, "store resp next cycle (3.2)");
    assert_eq!(h.store_resp_log[0].1.idx, 40);
    h.store(0x3040, 8, 0xBB, 41, CBO_NONE);
    h.ticks(3);
    assert!(h.pl2_store_log.is_empty(), "drains held by backpressure");
    h.pl2_store_sink.borrow_mut().stall = false;
    h.tick();
    assert_eq!(h.pl2_store_log.len(), 1, "one drain per cycle");
    assert_eq!(h.pl2_store_log[0].1.phys_addr, 0x3000, "oldest eligible drains first (3.9)");
    assert_ne!(h.pl2_store_log[0].1.line_mask, 0);
    h.tick();
    assert_eq!(h.pl2_store_log.len(), 2);
    assert_eq!(h.pl2_store_log[1].1.phys_addr, 0x3040);
}

/// Spec 4.3 independent PA read has no fixed latency; pin the
/// observed characterisation: hit response at accept+1, miss
/// demand to PL2 in the accept cycle, relay at PL2-resp+1.
/// Spec 3.3 joint acceptance: a same-cycle refill (tag update)
/// refuses the prologue and the refusal creates no status.
#[test]
fn v5_l1d_independent_latency_and_refusal() {
    let mut h = L1::new();
    h.ticks(2);
    h.refill(0x2000);
    let c = h.load_in[0].clone();
    let t = h.tick_call(&c, LoadToDCacheReq {
        space: 0,
        paddr: 0x2000, size: 8, idx: 50, memory_type: MEM_TYPE_CACHEABLE, cflow_hint: 50,
        ..LoadToDCacheReq::default()
    });
    h.tick();
    assert_eq!(h.load_resp_log.len(), 1);
    assert_eq!(h.load_resp_log[0].0, t + 1, "independent hit resp accept+1 (characterised)");
    let t = h.tick_call(&c, LoadToDCacheReq {
        space: 0,
        paddr: 0x6000, size: 8, idx: 51, memory_type: MEM_TYPE_CACHEABLE, cflow_hint: 51,
        ..LoadToDCacheReq::default()
    });
    assert_eq!(h.pl2_load_log.len(), 1);
    assert_eq!(h.pl2_load_log[0].0, t, "independent miss demand in accept cycle (characterised)");
    assert!(h.pl2_load_log[0].1.want_refill);
    let rc = h.pl2_resp_in.clone();
    let tr = h.tick_call(&rc, L1DPL2LoadResp {
        space: 0,
        idx: 51, data: 9, phys_addr: 0x6000, size: 8, cflow_hint: 51,
        ..L1DPL2LoadResp::default()
    });
    h.tick();
    let relay = h.load_resp_log.iter().find(|(_, r)| r.idx == 51).expect("relay");
    assert_eq!(relay.0, tr + 1, "PL2 relay next cycle (characterised)");
    assert_eq!(relay.1.data, 9);
    // Refusal: refill in flight blocks prologue acceptance.
    let refill_c = h.refill_in.clone();
    let pro_c = h.pro_in.clone();
    h.sim.tick_with(|| {
        refill_c.call(PL2RefillPush { space: 0, line_addr: 0x2080, line_data: line_seed(0x2080) });
        assert!(!pro_c.rdy(), "tag update in flight refuses prologue (3.3/3.8)");
    });
    h.cyc += 1;
    h.collect();
    h.ticks(6);
    assert!(h.status_log.is_empty(), "refusal creates no status (0.3)");
    assert!(h.pro_in.rdy(), "prologue accepted again after update");
}

// ================================================================ PL2 rig
// 64 sets x 2 ways, 16 MSHRs, N_RD=3 (spec R), L2_LAT=4.
type P2Dut = PL2CacheCL<64, 2, 16, 4, 4, 4, 8, 3, 4, 32, 2, 4, 8, 2, 4>;
const P2_LAT: u64 = 4;

struct P2 {
    sim: Sim,
    cyc: u64,
    load_in: Caller<L1DPL2LoadReq, ()>,
    store_in: Caller<L1DPL2StoreReq, ()>,
    ctrl_in: Caller<CacheCtrlCmd, ()>,
    mem_resp_in: Caller<PL2MemResp, ()>,
    load_resp_tap: TapReceiver<L1DPL2LoadResp, ()>,
    store_resp_tap: TapReceiver<L1DPL2StoreResp, ()>,
    push_tap: TapReceiver<PL2RefillPush, ()>,
    mem_req_tap: TapReceiver<PL2MemReq, ()>,
    ack_tap: TapReceiver<CacheCtrlAck, ()>,
    load_resp_log: Vec<(u64, L1DPL2LoadResp)>,
    store_resp_log: Vec<(u64, L1DPL2StoreResp)>,
    push_log: Vec<(u64, PL2RefillPush)>,
    mem_req_log: Vec<(u64, PL2MemReq)>,
    ack_log: Vec<(u64, CacheCtrlAck)>,
    load_resp_sink: CompHandle<Pl2LoadRespSink>,
    mem_req_sink: CompHandle<MemReqSink>,
    push_sink: CompHandle<PushSink>,
}

impl P2 {
    fn new() -> Self {
        let mut sim = Sim::new();
        let dut = sim.add_named("pl2", P2Dut::construct());
        let s_lr = sim.add_named("s_lr", Pl2LoadRespSink::construct());
        let s_sr = sim.add_named("s_sr", Pl2StoreRespSink::construct());
        let s_push = sim.add_named("s_push", PushSink::construct());
        let s_mem = sim.add_named("s_mem", MemReqSink::construct());
        let s_ack = sim.add_named("s_ack", AckSink::construct());
        let svc = sim.add_named("svc", PL2ServiceSinkCL::construct());
        bind_pl2_service_sink(&dut, &svc);
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.l1d_pl2_load_resp, &s_lr, Pl2LoadRespSink::recv_ref());
            bind(&mut d.l1d_pl2_store_resp, &s_sr, Pl2StoreRespSink::recv_ref());
            bind(&mut d.pl2_refill_push, &s_push, PushSink::recv_ref());
            bind(&mut d.pl2_mem_req, &s_mem, MemReqSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &s_ack, AckSink::recv_ref());
        }
        let load_resp_tap = sim.tap(&dut.borrow().l1d_pl2_load_resp.clone(), "lr");
        let store_resp_tap = sim.tap(&dut.borrow().l1d_pl2_store_resp.clone(), "sr");
        let push_tap = sim.tap(&dut.borrow().pl2_refill_push.clone(), "push");
        let mem_req_tap = sim.tap(&dut.borrow().pl2_mem_req.clone(), "mem");
        let ack_tap = sim.tap(&dut.borrow().cache_ctrl_ack.clone(), "ack");
        macro_rules! ext {
            ($req:ty, $callee:ident) => {{
                let mut caller = Caller::<$req, ()>::unbound();
                bind(&mut caller, &dut, P2Dut::$callee());
                sim.declare_external(&caller);
                caller
            }};
        }
        let load_in = ext!(L1DPL2LoadReq, l1d_pl2_load_req_ref);
        let store_in = ext!(L1DPL2StoreReq, l1d_pl2_store_req_ref);
        let ctrl_in = ext!(CacheCtrlCmd, cache_ctrl_cmd_ref);
        let mem_resp_in = ext!(PL2MemResp, pl2_mem_resp_ref);
        sim.elaborate().expect("elaborate PL2 V5 rig");
        P2 {
            sim, cyc: 0, load_in, store_in, ctrl_in, mem_resp_in,
            load_resp_tap, store_resp_tap, push_tap, mem_req_tap, ack_tap,
            load_resp_log: Vec::new(), store_resp_log: Vec::new(), push_log: Vec::new(),
            mem_req_log: Vec::new(), ack_log: Vec::new(),
            load_resp_sink: s_lr, mem_req_sink: s_mem, push_sink: s_push,
        }
    }
    fn collect(&mut self) {
        let c = self.cyc;
        for ev in self.load_resp_tap.drain() { self.load_resp_log.push((c, ev.args)); }
        for ev in self.store_resp_tap.drain() { self.store_resp_log.push((c, ev.args)); }
        for ev in self.push_tap.drain() { self.push_log.push((c, ev.args)); }
        for ev in self.mem_req_tap.drain() { self.mem_req_log.push((c, ev.args)); }
        for ev in self.ack_tap.drain() { self.ack_log.push((c, ev.args)); }
    }
    fn tick(&mut self) -> u64 {
        self.sim.tick();
        self.cyc += 1;
        self.collect();
        self.cyc
    }
    fn ticks(&mut self, n: usize) {
        for _ in 0..n { self.tick(); }
    }
    fn loads(&mut self, reqs: &[L1DPL2LoadReq]) -> u64 {
        let c = self.load_in.clone();
        let rs: Vec<_> = reqs.to_vec();
        self.sim.tick_with(|| {
            for r in &rs { c.call(*r); }
        });
        self.cyc += 1;
        self.collect();
        self.cyc
    }
    fn load(&mut self, addr: u64, idx: usize, mem: u8, want_refill: bool) -> u64 {
        self.loads(&[L1DPL2LoadReq {
            space: 0,
            phys_addr: addr, size: 8, idx, memory_type: mem,
            want_refill, cflow_hint: idx, ..L1DPL2LoadReq::default()
        }])
    }
    fn mem_respond(&mut self, req: PL2MemReq, line: u64) -> u64 {
        let c = self.mem_resp_in.clone();
        self.sim.tick_with(|| c.call(PL2MemResp {
            id: req.id, data: line_seed(line), error: false, exok: false,
        }));
        self.cyc += 1;
        self.collect();
        self.cyc
    }
    fn resp_of(&self, idx: usize) -> Option<(u64, L1DPL2LoadResp)> {
        self.load_resp_log.iter().rev().find(|(_, r)| r.idx == idx).copied()
    }
    fn wait_resp(&mut self, idx: usize) -> (u64, L1DPL2LoadResp) {
        for _ in 0..100 {
            if let Some(v) = self.resp_of(idx) { return v; }
            self.tick();
        }
        panic!("timeout PL2 resp idx {idx}");
    }
    /// Miss-fill a line and drain its response/push.
    fn fill(&mut self, line: u64, idx: usize) {
        self.load(line, idx, MEM_TYPE_CACHEABLE, true);
        let req = self.mem_req_log.last().expect("fill mem req").1;
        assert_eq!(req.paddr, line);
        self.mem_respond(req, line);
        self.wait_resp(idx);
        self.ticks(4);
    }
}

/// PL2 ordinary-service schedule characterisation: miss demand
/// issues to memory in the accept cycle; the response floor is
/// accept+L2_LAT even when memory answers immediately; a hit
/// responds at exactly accept+L2_LAT with no memory traffic.
/// (Spec 4.1 C1-C9 is the speculative-lane target; the ordinary
/// port has no fixed deadline, 4 preamble.)
#[test]
fn v5_pl2_hit_miss_schedule() {
    let mut h = P2::new();
    h.ticks(2);
    let t = h.load(0x2000, 1, MEM_TYPE_CACHEABLE, true);
    assert_eq!(h.mem_req_log.len(), 1, "miss issues in accept cycle (characterised)");
    assert_eq!(h.mem_req_log[0].0, t);
    let req = h.mem_req_log[0].1;
    h.mem_respond(req, 0x2000); // memory answers at t+1
    let (cr, r) = h.wait_resp(1);
    assert_eq!(cr, t + P2_LAT, "resp floor accept+L2_LAT despite fast fill");
    assert_eq!(r.data, extract(&line_seed(0x2000), 0, 8));
    h.ticks(3);
    assert_eq!(h.push_log.len(), 1, "exactly one refill push");
    assert!(h.push_log[0].0 <= cr, "push does not lag the result (3.2)");
    // Hit under refill-push backpressure: result independent
    // of push acceptance (1.1), push drains after release.
    h.push_sink.borrow_mut().stall = true;
    let t = h.load(0x2000, 2, MEM_TYPE_CACHEABLE, true);
    let (cr, _) = h.wait_resp(2);
    assert_eq!(cr, t + P2_LAT, "hit latency exactly L2_LAT (characterised)");
    assert_eq!(h.mem_req_log.len(), 1, "hit: no memory traffic");
    h.ticks(3);
    assert_eq!(h.push_log.len(), 1, "second push held by stall, result already delivered");
    h.push_sink.borrow_mut().stall = false;
    h.ticks(3);
    assert_eq!(h.push_log.len(), 2, "held push drains exactly once");
}

/// Spec 4.2 return arbitration width: at most R load results per
/// cycle; a stalled return holds its identity/payload and does
/// not block the ack channel or the refill push (independent
/// acceptance, 1.1).
#[test]
fn v5_pl2_return_width_and_stall_independence() {
    let mut h = P2::new();
    h.ticks(2);
    h.fill(0x2000, 1);
    h.load_resp_sink.borrow_mut().stall = true;
    // Six hits, three per cycle.
    for base in [10usize, 13] {
        let reqs: Vec<_> = (0..3).map(|i| L1DPL2LoadReq {
            space: 0,
            phys_addr: 0x2000, size: 8, idx: base + i, memory_type: MEM_TYPE_CACHEABLE,
            cflow_hint: base + i, ..L1DPL2LoadReq::default()
        }).collect();
        h.loads(&reqs);
    }
    h.ticks(8); // all ready, held by stall
    assert!(h.load_resp_log.iter().all(|(_, r)| r.idx < 10), "stalled returns held");
    // Ack channel progresses during the load-return stall.
    let c = h.ctrl_in.clone();
    h.sim.tick_with(|| c.call(CacheCtrlCmd { space: 0, op: CBO_CLEAN, line_addr: 0x9000, tag: 7 }));
    h.cyc += 1;
    h.collect();
    h.ticks(4);
    assert_eq!(h.ack_log.len(), 1, "ack independent of stalled load return");
    assert_eq!(h.ack_log[0].1.tag, 7);
    // Store-response channel also progresses (ordered zero-mask
    // store completes while load returns are stalled).
    let sc = h.store_in.clone();
    h.sim.tick_with(|| sc.call(L1DPL2StoreReq {
        space: 0,
        phys_addr: 0x2000, size: 8, data: 0x5A, cbo_type: CBO_NONE, idx: 99,
        memory_type: MEM_TYPE_CACHEABLE, ..L1DPL2StoreReq::default()
    }));
    h.cyc += 1;
    h.collect();
    h.ticks(3);
    assert!(h.store_resp_log.iter().any(|(_, r)| r.idx == 99),
        "store resp independent of stalled load return");
    // Release: at most R=3 per cycle, all six in two cycles.
    h.load_resp_sink.borrow_mut().stall = false;
    let t = h.tick();
    let n1 = h.load_resp_log.iter().filter(|(c, r)| *c == t && r.idx >= 10).count();
    assert!(n1 <= 3, "return width R per cycle (4.2): got {n1}");
    h.tick();
    let got: Vec<usize> = h.load_resp_log.iter()
        .filter(|(_, r)| r.idx >= 10).map(|(_, r)| r.idx).collect();
    assert_eq!(got.len(), 6, "all held returns drain exactly once: {got:?}");
    h.ticks(3);
    assert_eq!(h.load_resp_log.iter().filter(|(_, r)| r.idx >= 10).count(), 6);
}

/// Spec 6.2 NC scheduler: oldest ready NC slot issues first, one
/// memory issue per cycle, under memory-port backpressure.
#[test]
fn v5_pl2_nc_oldest_ready_issue() {
    let mut h = P2::new();
    h.ticks(2);
    h.mem_req_sink.borrow_mut().stall = true;
    h.load(0x10_0000, 20, MEM_TYPE_NC, false);
    h.load(0x20_0000, 21, MEM_TYPE_NC, false);
    h.ticks(3);
    assert!(h.mem_req_log.is_empty(), "NC issue held by mem backpressure");
    h.mem_req_sink.borrow_mut().stall = false;
    h.tick();
    assert_eq!(h.mem_req_log.len(), 1, "one mem issue per cycle");
    assert_eq!(h.mem_req_log[0].1.paddr, 0x10_0000, "oldest ready NC first (6.2)");
    h.tick();
    assert_eq!(h.mem_req_log.len(), 2);
    assert_eq!(h.mem_req_log[1].1.paddr, 0x20_0000);
}

/// PL2 2.2 aging rank + 4.2 return-hint gating (pure mechanism
/// in pl2_chi): compulsory work enters rank 2 at AgeLimit=8
/// eligible losses, not before; speculative retry precedes a
/// new speculative lookup; a hint needs verified hit + reserved
/// path + sufficient lead.
#[test]
fn v5_pl2_aging_rank_and_hint_gating() {
    assert_eq!(PRODUCTION_PROFILE.age_limit, 8, "AgeLimit (7.2)");
    assert_eq!(L2_HIT_LAT, 10, "production ordinary-service hit latency (characterised)");
    assert_eq!(work_rank(WorkClass::Prefetch, 7, true), 5, "7 losses: still rank 5");
    assert_eq!(work_rank(WorkClass::Prefetch, 8, true), 2, "8 losses: aged to rank 2 (2.2)");
    assert_eq!(work_rank(WorkClass::Prefetch, 100, false), 5, "optional work never ages in");
    assert!(work_rank(WorkClass::SpeculativeRetry, 0, false)
        < work_rank(WorkClass::SpeculativeLookup, 0, false), "retry before new lookup (2.2)");
    assert!(work_rank(WorkClass::SnoopResponse, 0, false)
        < work_rank(WorkClass::ConfirmedDemand, 0, false));
    assert!(return_hint(true, true, true, 1, false, 42).is_some());
    assert!(return_hint(false, true, true, 1, false, 42).is_none(), "unverified: no hint");
    assert!(return_hint(true, false, true, 1, false, 42).is_none(), "unreserved: no hint");
    assert!(return_hint(true, true, false, 1, false, 42).is_none(), "late: no hint");
}

// ================================================================ V5-F1..F7
// Timing-finding regressions: each asserted the spec behaviour
// and failed against the baseline DUT (see the verification
// record); assertions are unchanged from the red probes.

/// V5-F1 regression: L1D load-response width. Spec 1.6/1: R=3
/// transfers per cycle. The legacy response FIFO emission has
/// no load budget (store/probe are capped at 1, load is not),
/// so a backlog drains >R in one cycle after a stall.
/// Fixed by per-channel response emission budgets (load R).
#[test]
fn v5_l1d_load_resp_width() {
    let mut h = L1::new();
    h.ticks(2);
    h.refill(0x2000);
    h.load_resp_sink.borrow_mut().stall = true;
    for base in [60usize, 63] {
        let cs = [h.load_in[0].clone(), h.load_in[1].clone(), h.load_in[2].clone()];
        h.sim.tick_with(|| {
            for i in 0..3 {
                cs[i].call(LoadToDCacheReq {
                    lane: i,
                    space: 0,
                    paddr: 0x2000, size: 8, idx: base + i,
                    memory_type: MEM_TYPE_CACHEABLE, cflow_hint: base + i,
                    ..LoadToDCacheReq::default()
                });
            }
        });
        h.cyc += 1;
        h.collect();
        // Same line on all lanes shares one maintenance
        // bank (3.8): the deferred lanes classify over the
        // next cycles before their held slots free.
        h.ticks(3);
    }
    assert!(h.load_resp_log.is_empty());
    h.load_resp_sink.borrow_mut().stall = false;
    let t = h.tick();
    let n = h.load_resp_log.iter().filter(|(c, _)| *c == t).count();
    assert!(n <= 3, "spec 1.6 width R=3/cycle, got {n} in one cycle");
}

/// V5-F2 regression: L1D paired miss-issue width. Spec 1.8: R=3
/// PL2 load requests per cycle. Pool NEED_PL2 service issues
/// every backlog entry in one cycle after PL2 backpressure.
/// Fixed by the shared R-wide PL2 demand budget (pool oldest first).
#[test]
fn v5_l1d_pl2_issue_width() {
    let mut h = L1::new();
    h.ticks(2);
    h.pl2_load_sink.borrow_mut().stall = true;
    // 4 groups x 3 lanes of misses fill the 12-entry pool.
    for g in 0..4usize {
        let pros: Vec<_> = (0..3)
            .map(|lane| pro(lane, g * 3 + lane, g * 3 + lane, 0x6000 + (g as u64) * 0x40, 8))
            .collect();
        let conts: Vec<_> = pros.iter()
            .map(|p| cont(p, 0x6000 + (g as u64) * 0x40, MEM_TYPE_CACHEABLE))
            .collect();
        h.group(&pros, &conts);
        h.ticks(2);
    }
    assert!(h.pl2_load_log.is_empty());
    assert!(!h.pro_in.rdy(), "pool full refuses prologue (2.5)");
    h.pl2_load_sink.borrow_mut().stall = false;
    let t = h.tick();
    let n = h.pl2_load_log.iter().filter(|(c, _)| *c == t).count();
    assert!(n <= 3, "spec 1.8 width R=3/cycle, got {n} PL2 demands in one cycle");
}

/// V5-F3 regression: L1D MaxDeferrals (3.8/7: 8 eligible losses).
/// A pending Sbuffer drain loses the PL2 store port to a stream
/// of maintenance beats indefinitely; no deferral counter
/// promotes it. Spec: priority after MaxDeferrals losses, so
/// the drain must issue by the 9th eligible cycle.
/// Fixed by per-entry MaxDeferrals drain promotion (3.8).
#[test]
fn v5_l1d_drain_max_deferrals() {
    let mut h = L1::new();
    h.ticks(2);
    h.store(0x3000, 8, 0xAA, 70, CBO_NONE); // absorb; drain eligible next cycle
    let t0 = h.cyc;
    for i in 0..12usize {
        h.store(0x4000 + (i as u64) * 0x40, 8, 0, 71 + i, CBO_INVAL);
    }
    let drain = h.pl2_store_log.iter().find(|(_, r)| r.line_mask != 0);
    let issued = drain.map(|(c, _)| *c);
    assert!(
        matches!(issued, Some(c) if c <= t0 + 9),
        "drain must gain priority after MaxDeferrals=8 losses (3.8); issued at {issued:?}, eligible from {}",
        t0 + 1
    );
}

/// V5-F4 regression: L1D response independence. Spec 2.5 store
/// results have independent storage; 4.3 load/store responses
/// can transfer in the same cycle. The shared legacy FIFO
/// head-of-line blocks a load response behind a stalled store
/// response indefinitely.
/// Fixed by per-channel emission: a stalled store channel retains
/// its entries and never blocks the load channel (2.5/4.3).
#[test]
fn v5_l1d_resp_hol_blocking() {
    let mut h = L1::new();
    h.ticks(2);
    h.refill(0x2000);
    h.store_resp_sink.borrow_mut().stall = true;
    h.store(0x3000, 8, 0xAA, 80, CBO_NONE);
    let c = h.load_in[0].clone();
    let t = h.tick_call(&c, LoadToDCacheReq {
        space: 0,
        paddr: 0x2000, size: 8, idx: 81, memory_type: MEM_TYPE_CACHEABLE, cflow_hint: 81,
        ..LoadToDCacheReq::default()
    });
    h.ticks(4);
    let got = h.load_resp_log.iter().find(|(_, r)| r.idx == 81).map(|(c, _)| *c);
    assert!(
        matches!(got, Some(c) if c <= t + 2),
        "load resp must not wait on stalled store resp (2.5/4.3); got {got:?}"
    );
}

/// V5-F5 regression: L1D RAM-port arbitration. Spec 0.2/2.1 each
/// data RAM bank accepts one read per cycle; the fast return
/// holds its bank grant from C2 (3.8 prior reservations first).
/// An independent PA read of the same bank presented at C3
/// completes with its response at C4, i.e. it read the same
/// bank in the same cycle as the granted fast read.
/// Fixed by bank reservation: the independent read defers past
/// the granted fast read and blocks the next fast grant (3.8).
#[test]
fn v5_l1d_independent_vs_fast_bank() {
    let mut h = L1::new();
    h.ticks(2);
    h.refill(0x2000);
    h.train(0, 85, 0x2000);
    let p = pro(0, 86, 86, 0x2000, 8);
    let c0 = h.group(&[p], &[cont(&p, 0x2000, MEM_TYPE_CACHEABLE)]); // C0, C1
    h.tick(); // C2 arbitration: fast grant
    let c = h.load_in[1].clone();
    h.tick_call(&c, LoadToDCacheReq { lane: 1, space: 0, // C3: independent same-bank read on unreserved lane 1
        paddr: 0x2000, size: 8, idx: 87, memory_type: MEM_TYPE_CACHEABLE, cflow_hint: 87,
        ..LoadToDCacheReq::default()
    });
    let (_, st) = h.wait_status(86);
    assert!(st.data_on_time);
    h.ticks(3);
    assert_eq!(h.resp_of(86).map(|(c, _)| c), Some(c0 + 4), "fast resp at C4");
    let indep = h.load_resp_log.iter().find(|(_, r)| r.idx == 87).map(|(c, _)| *c);
    assert!(
        matches!(indep, Some(c) if c > c0 + 4),
        "independent same-bank read must defer past the granted fast read (0.2/3.8); resp at {indep:?}, C4={}",
        c0 + 4
    );
}

/// V5-F6 regression: PL2 return arbitration age (4.2: age and
/// rotating priority). Response tokens emit in slot-index
/// order, so a younger token that reuses a low slot overtakes
/// an older held token. No age/rotation state exists.
/// Fixed by age-ordered token return arbitration (ready_cycle,
/// slot tie-break) within per-channel budgets (4.2).
#[test]
fn v5_pl2_return_age() {
    let mut h = P2::new();
    h.ticks(2);
    h.fill(0x2000, 1);
    h.load_resp_sink.borrow_mut().stall = true;
    let mk = |idx: usize| L1DPL2LoadReq {
        space: 0,
        phys_addr: 0x2000, size: 8, idx, memory_type: MEM_TYPE_CACHEABLE,
        cflow_hint: idx, ..L1DPL2LoadReq::default()
    };
    h.loads(&[mk(10), mk(11), mk(12)]);
    h.loads(&[mk(13)]); // older held token, higher slot
    h.ticks(8);
    h.load_resp_sink.borrow_mut().stall = false;
    h.tick(); // drains 10,11,12 (R=3); 13 still held
    h.load_resp_sink.borrow_mut().stall = true;
    h.loads(&[mk(14), mk(15), mk(16)]); // younger, reuse low slots
    h.ticks(8);
    h.load_resp_sink.borrow_mut().stall = false;
    let t = h.tick();
    let first: Vec<usize> = h.load_resp_log.iter()
        .filter(|(c, r)| *c == t && r.idx >= 13).map(|(_, r)| r.idx).collect();
    assert_eq!(
        first.first(),
        Some(&13),
        "oldest held return must win arbitration (4.2 age); emitted {first:?}"
    );
}

/// V5-F7 regression: L1D PL2-demand width across forms. Spec 1.8
/// is one R=3 port; the independent form (Phase B.1) and the
/// paired C2 miss issue (Phase P.3) each issue up to R in the
/// same cycle with no shared budget, for up to 2R demands.
/// Fixed by one shared demand budget across forms; independent
/// demands issue after older paired demands claim (1.8/3.8).
#[test]
fn v5_l1d_combined_pl2_issue_width() {
    let mut h = L1::new();
    h.ticks(2);
    // Independent misses first, on lanes 0..3 while unreserved;
    // a stalled PL2 sink holds them in their lane slots.
    h.pl2_load_sink.borrow_mut().stall = true;
    let cs = [h.load_in[0].clone(), h.load_in[1].clone(), h.load_in[2].clone()];
    h.sim.tick_with(|| {
        for i in 0..3 {
            cs[i].call(LoadToDCacheReq {
                lane: i,
                space: 0,
                paddr: 0x7000 + (i as u64) * 0x40, size: 8, idx: 90 + i,
                memory_type: MEM_TYPE_CACHEABLE, cflow_hint: 90 + i,
                ..LoadToDCacheReq::default()
            });
        }
    });
    h.cyc += 1;
    h.collect();
    let pros: Vec<_> = (0..3).map(|lane| pro(lane, lane, lane, 0x6000, 8)).collect();
    let conts: Vec<_> = pros.iter().map(|p| cont(p, 0x6000, MEM_TYPE_CACHEABLE)).collect();
    h.group(&pros, &conts); // C0, C1; C2 is the next tick
    h.pl2_load_sink.borrow_mut().stall = false;
    let t = h.tick(); // C2: paired demands + held independent demands
    let n = h.pl2_load_log.iter().filter(|(cy, _)| *cy == t).count();
    assert!(n <= 3, "spec 1.8 width R=3/cycle across forms, got {n} in one cycle");
}
