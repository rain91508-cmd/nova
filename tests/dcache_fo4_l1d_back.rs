//! FO4 stage-split slice B cycle checks: C4 overlay payload
//! registration and response-pool service order.
//!
//! The split registers the selected-byte Sbuffer overlay in
//! the cycle before presentation (C3 for a fast return, the
//! due-count cycle for a recovery return) and the pool
//! service rank at the commit edge. These tests pin the
//! externally visible schedule against
//! `docs/spec/block/L1DCache_Block_Spec.md` (paired C0-C4
//! schedule 4.2, overlay ranks 3.9, backpressure and
//! oldest-first pool service 3.8, pool depth 2.5/7.1):
//! status at C3, fast data at C4, recovery data at C5,
//! rank-1 store bytes absorbed in the presentation cycle,
//! one presentation per lane per cycle, oldest first, and
//! exactly-once delivery under saturation and backpressure.
//! Bare `Sim` tick control, as in `dcache_v5_timing.rs`.

use nova::cl::l1dcache::{bind_l1d_snoop_ack_sink, L1DCacheCL, SnoopAckSinkCL, SpecLookupSinkCL};
use nova::cl::types::{
    CacheCtrlAck, CacheLineBytes, DcacheBankByte, EvictNotify, L1DPL2LoadReq, L1DPL2LoadResp,
    L1DPL2StoreReq, LoadDCacheResp, LoadToDCacheReq, PL2RefillPush, PairedLoadContinuation,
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
            bind(
                &mut d.lsq_dcache_load_resp,
                &s_load,
                LoadRespSink::recv_ref(),
            );
            bind(
                &mut d.lsq_dcache_store_resp,
                &s_store,
                StoreRespSink::recv_ref(),
            );
            bind(&mut d.l1d_pl2_load_req, &s_pl2l, Pl2LoadSink::recv_ref());
            bind(&mut d.l1d_pl2_store_req, &s_pl2s, Pl2StoreSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &s_ack, AckSink::recv_ref());
            bind(&mut d.evict_notify, &s_evict, EvictSink::recv_ref());
            bind(
                &mut d.lsq_dcache_paired_status,
                &s_status,
                StatusSink::recv_ref(),
            );
            bind(
                &mut d.lsq_dcache_paired_load_resp,
                &s_presp,
                PairedRespSink::recv_ref(),
            );
            bind(
                &mut d.pl2_lookup,
                &spec_sink,
                SpecLookupSinkCL::pl2_lookup_in_ref(),
            );
            bind(
                &mut d.pl2_resolve,
                &spec_sink,
                SpecLookupSinkCL::pl2_resolve_in_ref(),
            );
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
        self.tick_call(
            &c,
            PL2RefillPush {
                space: 0,
                line_addr: line,
                line_data: line_seed(line),
            },
        );
        self.ticks(2);
    }
    fn status_of(&self, cflow: usize) -> Option<(u64, PairedLoadStatus)> {
        self.status_log
            .iter()
            .rev()
            .find(|(_, s)| s.cflow_hint == cflow)
            .copied()
    }
    fn resp_of(&self, cflow: usize) -> Option<(u64, PairedLoadResp)> {
        self.resp_log
            .iter()
            .rev()
            .find(|(_, r)| r.cflow_hint == cflow)
            .copied()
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
        assert!(
            st.hit && !st.data_on_time,
            "first hit is recovery (no prediction yet)"
        );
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
        self.tick_call(
            &c,
            StoreToDCacheReq {
                space: 0,
                phys_addr: addr,
                size,
                data,
                cbo_type: cbo,
                idx,
                memory_type: MEM_TYPE_CACHEABLE,
                ..StoreToDCacheReq::default()
            },
        )
    }
}

// ================================================================ L1D tests

/// Spec 4.2/3.3 schedule matrix: every outcome class delivers its
/// status at exactly C3; fast data at C4, recovery at C5, miss
/// demand to PL2 at C2 (before the status), cancel/NC no echo.
// ================================================================ tests

/// Spec 3.9 overlay on the fast path: a live Sbuffer entry
/// supplies rank-2 bytes over the resident line at C4, and a
/// store absorbed in the C4 cycle itself supplies rank-1
/// bytes over both. Status stays at C3, data at C4.
#[test]
fn fo4_fast_overlay_rank2_and_rank1_at_c4() {
    let mut h = L1::new();
    h.ticks(2);
    h.refill(0x2000);
    h.train(0, 1, 0x2000);
    // Hold the drain so the buffered bytes stay live (rank 2).
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2000, 4, 0x1122_3344, 90, CBO_NONE);
    h.ticks(2);
    let p = pro(0, 2, 2, 0x2000, 8);
    let c0 = h.group(&[p], &[cont(&p, 0x2000, MEM_TYPE_CACHEABLE)]);
    h.tick(); // C2
    let (cs, st) = h.wait_status(2);
    assert_eq!(
        (cs, st.hit, st.data_on_time),
        (c0 + 3, true, true),
        "fast status C3"
    );
    // Rank-1 store absorbed in the C4 presentation cycle:
    // bytes 2..4 overwrite the rank-2 bytes, bytes 4..6
    // overwrite the resident line.
    let c = h.store_in.clone();
    let tc = h.tick_call(
        &c,
        StoreToDCacheReq {
            space: 0,
            phys_addr: 0x2002,
            size: 4,
            data: 0xAABB_CCDD,
            cbo_type: CBO_NONE,
            idx: 91,
            memory_type: MEM_TYPE_CACHEABLE,
            ..StoreToDCacheReq::default()
        },
    );
    assert_eq!(tc, c0 + 4, "store presented at C4");
    let (cr, r) = h.wait_resp(2);
    assert_eq!(cr, c0 + 4, "fast data at C4 (4.2)");
    let base = extract(&line_seed(0x2000), 0, 8);
    let expect = (base & 0xFFFF_0000_0000_0000) | (0xAABB_CCDDu64 << 16) | 0x3344;
    assert_eq!(r.data, expect, "rank1 over rank2 over resident (3.9)");
    h.ticks(3);
    assert_eq!(
        h.resp_log.iter().filter(|(_, x)| x.cflow_hint == 2).count(),
        1,
        "exactly once"
    );
}

/// Spec 3.9/4.2 recovery path: the payload registered at C3
/// is maintained across the C4 due-count cycle, so a store
/// absorbed at C4 (live entry by C5) and a store absorbed
/// at C5 (rank 1) both reach the C5 presentation.
#[test]
fn fo4_recovery_overlay_maintenance_and_rank1_at_c5() {
    let mut h = L1::new();
    h.ticks(2);
    h.refill(0x2000);
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2000, 2, 0xBEEF, 90, CBO_NONE);
    h.ticks(2);
    // Untrained hit: recovery presentation at C5.
    let p = pro(0, 3, 3, 0x2000, 8);
    let c0 = h.group(&[p], &[cont(&p, 0x2000, MEM_TYPE_CACHEABLE)]);
    h.tick(); // C2
    let (cs, st) = h.wait_status(3);
    assert_eq!(
        (cs, st.hit, st.data_on_time),
        (c0 + 3, true, false),
        "recovery status C3"
    );
    // Store absorbed at C4 merges into the live entry.
    let c = h.store_in.clone();
    let tc = h.tick_call(
        &c,
        StoreToDCacheReq {
            space: 0,
            phys_addr: 0x2002,
            size: 2,
            data: 0xCAFE,
            cbo_type: CBO_NONE,
            idx: 91,
            memory_type: MEM_TYPE_CACHEABLE,
            ..StoreToDCacheReq::default()
        },
    );
    assert_eq!(tc, c0 + 4);
    assert!(h.resp_of(3).is_none(), "no presentation before C5");
    // Rank-1 store absorbed at C5.
    let tc = h.tick_call(
        &c,
        StoreToDCacheReq {
            space: 0,
            phys_addr: 0x2004,
            size: 2,
            data: 0xF00D,
            cbo_type: CBO_NONE,
            idx: 92,
            memory_type: MEM_TYPE_CACHEABLE,
            ..StoreToDCacheReq::default()
        },
    );
    assert_eq!(tc, c0 + 5);
    let (cr, r) = h.wait_resp(3);
    assert_eq!(cr, c0 + 5, "recovery data at C5");
    let base = extract(&line_seed(0x2000), 0, 8);
    let expect = (base & 0xFFFF_0000_0000_0000) | (0xF00Du64 << 32) | (0xCAFEu64 << 16) | 0xBEEF;
    assert_eq!(
        r.data, expect,
        "C5 rank1 over C4 absorb over rank2 over resident (3.9)"
    );
}

/// Spec 3.1/3.9 complete Sbuffer coverage without a resident
/// line presents from the overlay alone at C5, with no PL2
/// demand and `hit` clear at C3.
#[test]
fn fo4_cover_only_presentation_no_pl2() {
    let mut h = L1::new();
    h.ticks(2);
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x3000, 8, 0x0123_4567_89AB_CDEF, 90, CBO_NONE);
    h.ticks(2);
    let p = pro(1, 4, 4, 0x3000, 8);
    let c0 = h.group(&[p], &[cont(&p, 0x3000, MEM_TYPE_CACHEABLE)]);
    let (cs, st) = h.wait_status(4);
    assert_eq!(
        (cs, st.hit, st.data_on_time),
        (c0 + 3, false, false),
        "cover is not a hit (3.1)"
    );
    let (cr, r) = h.wait_resp(4);
    assert_eq!(cr, c0 + 5, "cover-only data at C5");
    assert_eq!(r.data, 0x0123_4567_89AB_CDEF);
    assert!(
        h.pl2_load_log.is_empty(),
        "complete coverage issues no PL2 demand (3.1)"
    );
}

/// Spec 3.8 pool order: a reserved fast return presents
/// ahead of an older recovery demand due in the same cycle
/// (prior reservation first), both in that cycle on their
/// own lanes.
#[test]
fn fo4_fast_presents_ahead_of_older_recovery() {
    let mut h = L1::new();
    h.ticks(2);
    h.refill(0x2000);
    h.refill(0x2400);
    h.train(0, 10, 0x2000);
    // Older recovery demand on lane 1, due at its C5. The
    // fast prologue on lane 0 is accepted one cycle later
    // (the recovery C1 cycle), so its C4 is the recovery C5.
    let pr = pro(1, 11, 11, 0x2400, 8);
    let pf = pro(0, 12, 12, 0x2000, 8);
    let pro_c = h.pro_in.clone();
    let cont_c = h.cont_in.clone();
    h.sim.tick_with(|| pro_c.call(pr));
    h.cyc += 1;
    h.collect();
    let c0r = h.cyc;
    let cr_cont = cont(&pr, 0x2400, MEM_TYPE_CACHEABLE);
    h.sim.tick_with(|| {
        cont_c.call(cr_cont);
        pro_c.call(pf);
    });
    h.cyc += 1;
    h.collect();
    let c0f = h.cyc;
    assert_eq!(c0f, c0r + 1);
    let cf_cont = cont(&pf, 0x2000, MEM_TYPE_CACHEABLE);
    h.sim.tick_with(|| cont_c.call(cf_cont));
    h.cyc += 1;
    h.collect();
    let (cr, _) = h.wait_resp(11);
    let (cf, _) = h.wait_resp(12);
    assert_eq!(cr, c0r + 5, "recovery at C5");
    assert_eq!(cf, c0f + 4, "fast at C4");
    assert_eq!(cr, cf, "same presentation cycle");
    let order: Vec<usize> = h
        .resp_log
        .iter()
        .filter(|(c, _)| *c == cr)
        .map(|(_, r)| r.cflow_hint)
        .collect();
    assert_eq!(
        order,
        vec![12, 11],
        "fast reservation served before older recovery (3.8)"
    );
}

/// Spec 2.5/3.8 pool saturation: twelve recovery demands
/// (pool depth of this rig) fill the pool under output
/// backpressure, the next prologue is refused, and on
/// release the pool drains oldest-first per lane at one
/// presentation per lane per cycle, exactly once each.
#[test]
fn fo4_pool_saturation_refusal_and_oldest_first_drain() {
    let mut h = L1::new();
    h.ticks(2);
    // Distinct lines per demand so no bank sharing applies.
    let lines: [u64; 12] = [
        0x2000, 0x2040, 0x2080, 0x20C0, 0x2100, 0x2140, 0x2180, 0x21C0, 0x2200, 0x2240, 0x2280,
        0x22C0,
    ];
    for line in lines {
        h.refill(line);
    }
    h.paired_resp_sink.borrow_mut().stall = true;
    // Four groups of three lanes; cflow encodes group*3+lane.
    for g in 0..4usize {
        let pros: Vec<_> = (0..3)
            .map(|lane| {
                let cf = 20 + g * 3 + lane;
                pro(lane, cf, cf, lines[g * 3 + lane], 8)
            })
            .collect();
        let conts: Vec<_> = pros
            .iter()
            .map(|p| cont(p, p.vaddr, MEM_TYPE_CACHEABLE))
            .collect();
        h.group(&pros, &conts);
    }
    // Same-bank demands snapshot into result entries one
    // per cycle under the stall; give the pool time to
    // convert every demand before release.
    h.ticks(20);
    assert!(h.resp_log.is_empty(), "stalled sink accepts nothing");
    assert!(
        !h.pro_in.rdy(),
        "full pool refuses a new prologue (2.5/3.3)"
    );
    h.paired_resp_sink.borrow_mut().stall = false;
    for cf in 20..32usize {
        h.wait_resp(cf);
    }
    h.ticks(3);
    assert_eq!(h.resp_log.len(), 12, "exactly once per demand");
    // Oldest first per lane, one per lane per cycle: four
    // presentation cycles of three, groups in order.
    let mut cycles: Vec<u64> = h.resp_log.iter().map(|(c, _)| *c).collect();
    cycles.sort_unstable();
    cycles.dedup();
    assert_eq!(cycles.len(), 4, "R presentations per cycle for four cycles");
    for (gi, cyc) in cycles.iter().enumerate() {
        let mut cfs: Vec<usize> = h
            .resp_log
            .iter()
            .filter(|(c, _)| c == cyc)
            .map(|(_, r)| r.cflow_hint)
            .collect();
        cfs.sort_unstable();
        assert_eq!(
            cfs,
            vec![20 + gi * 3, 21 + gi * 3, 22 + gi * 3],
            "oldest group first (3.8)"
        );
        if gi > 0 {
            assert_eq!(*cyc, cycles[gi - 1] + 1, "consecutive drain cycles");
        }
    }
    assert!(h.pro_in.rdy(), "prologue accepted again after drain");
}

/// Spec 3.1/3.9 mapped selection: the registered payload
/// carries the beat form, and a rank-1 store absorbed in
/// the presentation cycle merges into both the beat lanes
/// and the scalar data view.
#[test]
fn fo4_mapped_beat_overlay_rank1() {
    let mut h = L1::new();
    h.ticks(2);
    h.refill(0x2000);
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2000, 4, 0x1122_3344, 90, CBO_NONE);
    h.ticks(2);
    let mut bm = DCACHE_BANK_MAP_EMPTY;
    for n in 0..4 {
        bm[n] = DcacheBankByte {
            present: true,
            bankaddr: 0,
        };
    }
    bm[4] = DcacheBankByte {
        present: true,
        bankaddr: 1,
    };
    let p = PairedLoadPrologue {
        lane: 0,
        tid: 0,
        order: 0,
        idx: 5,
        is_frag1: false,
        cflow_hint: 5,
        vaddr: 0x2000,
        size: 8,
        use_bank_map: true,
        bank_map: bm,
    };
    let c0 = h.group(&[p], &[cont(&p, 0x2000, MEM_TYPE_CACHEABLE)]);
    let (cs, st) = h.wait_status(5);
    assert_eq!(
        (cs, st.hit, st.data_on_time),
        (c0 + 3, true, false),
        "mapped recovery status C3"
    );
    h.tick(); // C4 due-count / maintenance cycle
    let c = h.store_in.clone();
    let tc = h.tick_call(
        &c,
        StoreToDCacheReq {
            space: 0,
            phys_addr: 0x2014,
            size: 1,
            data: 0x5A,
            cbo_type: CBO_NONE,
            idx: 91,
            memory_type: MEM_TYPE_CACHEABLE,
            ..StoreToDCacheReq::default()
        },
    );
    assert_eq!(tc, c0 + 5, "rank-1 store at presentation cycle");
    let (cr, r) = h.wait_resp(5);
    assert_eq!(cr, c0 + 5, "mapped data at C5");
    assert_eq!(
        &r.beat_data[0..4],
        &[0x44, 0x33, 0x22, 0x11],
        "rank-2 beat bytes"
    );
    assert_eq!(r.beat_data[4], 0x5A, "rank-1 beat byte at offset 20");
    let base = extract(&line_seed(0x2000), 0, 8);
    assert_eq!(
        r.data,
        (base & 0xFFFF_FFFF_0000_0000) | 0x1122_3344,
        "scalar view overlay"
    );
}

/// Integrated front/back seam (spec 4.2/3.9): a store absorbed
/// to the load line at C2 or C3, after the C1 tag/CAM branch
/// results registered, must still reach the C4 fast data. The
/// C3 payload stage registers no slot-fed payload for a touched
/// line; the presentation lookup supplies the overlay bytes on
/// the unchanged fast schedule.
#[test]
fn fo4_fast_store_absorbed_at_c2_and_c3_reaches_c4() {
    for at_c3 in [false, true] {
        let mut h = L1::new();
        h.ticks(2);
        h.refill(0x2000);
        h.train(0, 1, 0x2000);
        h.pl2_store_sink.borrow_mut().stall = true;
        let p = pro(0, 2, 2, 0x2000, 8);
        let c0 = h.group(&[p], &[cont(&p, 0x2000, MEM_TYPE_CACHEABLE)]);
        if at_c3 {
            h.tick(); // C2
        }
        let c = h.store_in.clone();
        let tc = h.tick_call(
            &c,
            StoreToDCacheReq {
                space: 0,
                phys_addr: 0x2000,
                size: 4,
                data: 0x1122_3344,
                cbo_type: CBO_NONE,
                idx: 90,
                memory_type: MEM_TYPE_CACHEABLE,
                ..StoreToDCacheReq::default()
            },
        );
        assert_eq!(tc, c0 + if at_c3 { 3 } else { 2 }, "store cycle");
        let (cs, st) = h.wait_status(2);
        assert_eq!(
            (cs, st.hit, st.data_on_time),
            (c0 + 3, true, true),
            "fast status C3"
        );
        let (cr, r) = h.wait_resp(2);
        assert_eq!(cr, c0 + 4, "fast data at C4 (4.2)");
        let base = extract(&line_seed(0x2000), 0, 8);
        let expect = (base & 0xFFFF_FFFF_0000_0000) | 0x1122_3344;
        assert_eq!(r.data, expect, "absorbed store bytes over resident (3.9)");
        h.ticks(3);
        assert_eq!(
            h.resp_log.iter().filter(|(_, x)| x.cflow_hint == 2).count(),
            1,
            "exactly once"
        );
    }
}
