//! FO4 stage B.5 cycle checks: per-WAIT fresh snapshot for
//! the PL2 relay overlay (spec 3.5/3.9, schedule 4.2).
//!
//! A demand entering WAIT_PL2 (C2 issue, C3 spec-captured
//! keep, pool NEED_PL2 issue, local-retry miss) and an
//! independent cacheable demand at PL2 issue register the
//! selected-byte Sbuffer-fresh view; absorb, drain, drop
//! and recent-drain expiry maintain it, and the relay cycle
//! merges only the rank-1 intake store. These tests pin the
//! overlay bytes and the unchanged echo schedule for every
//! maintenance event, plus the named rare fallbacks (host
//! patch, echo mismatch, full independent table) resolving
//! by the full fresh lookup. Bare `Sim` tick control, as in
//! `dcache_fo4_l1d_back.rs`.

use nova::cl::l1dcache::{bind_l1d_snoop_ack_sink, L1DCacheCL, SnoopAckSinkCL, SpecLookupSinkCL};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, DcacheBankByte, EvictNotify, L1DPL2LoadReq,
    L1DPL2LoadResp, L1DPL2StoreReq, LoadDCacheResp, LoadToDCacheReq, PL2RefillPush,
    PairedLoadContinuation, PairedLoadPrologue, PairedLoadResp, PairedLoadStatus, Pl2LookupOffer,
    Pl2Resolve, SnoopInvReq, StoreDCacheResp, StoreToDCacheReq, CACHE_LINE_ZERO,
    CBO_INVAL, CBO_NONE, CBO_ZERO, DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, MEM_TYPE_CACHEABLE,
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

/// Speculative-lookup sink that captures every offer, so a
/// miss enters WAIT_PL2 at the C3 keep (PL2 spec 3.1).
#[cl_component]
struct SpecCaptureSink {
    #[state(default = 0)]
    pub resolves: usize,
    #[pending]
    pub q: PendingBatch<u8, 64>,
}
impl SpecCaptureSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl SpecCaptureSink {
    #[callee(vis = bypass)]
    pub fn pl2_lookup_in(&mut self, _offer: Pl2LookupOffer) -> bool {
        self.q.push(1);
        true
    }
    #[callee(vis = bypass)]
    pub fn pl2_resolve_in(&mut self, _resolve: Pl2Resolve) {
        self.q.push(2);
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            if m == 2 {
                self.resolves += 1;
            }
        }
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
    ctrl_in: Caller<CacheCtrlCmd, ()>,
    snoop_in: Caller<SnoopInvReq, ()>,
    dut: CompHandle<L1Dut>,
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
        Self::new_with(false)
    }
    fn new_capture() -> Self {
        Self::new_with(true)
    }
    fn new_with(capture: bool) -> Self {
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
        let cap_sink = sim.add_named("cap_sink", SpecCaptureSink::construct());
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
            if capture {
                bind(
                    &mut d.pl2_lookup,
                    &cap_sink,
                    SpecCaptureSink::pl2_lookup_in_ref(),
                );
                bind(
                    &mut d.pl2_resolve,
                    &cap_sink,
                    SpecCaptureSink::pl2_resolve_in_ref(),
                );
            } else {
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
        let ctrl_in = ext!(CacheCtrlCmd, cache_ctrl_cmd_ref);
        let snoop_in = ext!(SnoopInvReq, snoop_inv_req_ref);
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
            ctrl_in,
            snoop_in,
            dut,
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

    /// Paired miss demand: prologue/cont, C2 tick (PL2 issue
    /// on the ordinary path), status at C3. Returns C0.
    fn miss(&mut self, lane: usize, cflow: usize, addr: u64, size: u8) -> u64 {
        let p = pro(lane, cflow, cflow, addr, size);
        let c0 = self.group(&[p], &[cont(&p, addr, MEM_TYPE_CACHEABLE)]);
        self.tick(); // C2
        let (cs, st) = self.wait_status(cflow);
        assert_eq!(cs, c0 + 3, "miss status at C3");
        assert!(!st.hit, "miss status hit clear");
        c0
    }
    fn relay(&mut self, idx: usize, cflow: usize, addr: u64, size: u8, data: u64) -> u64 {
        let c = self.pl2_resp_in.clone();
        self.tick_call(
            &c,
            L1DPL2LoadResp { space: 0,tid: 0,
                idx,
                is_frag1: false,
                data,
                fault: 0,
                cflow_hint: cflow,
                phys_addr: addr,
                size,
                beat_data: DCACHE_BEAT_ZERO,
                bank_map: DCACHE_BANK_MAP_EMPTY,
                use_bank_map: false,
                exok: false,
            },
        )
    }
    fn ctrl_inval(&mut self, line: u64, tag: u16) -> u64 {
        let c = self.ctrl_in.clone();
        self.tick_call(
            &c,
            CacheCtrlCmd {
                space: 0,
                op: CBO_INVAL,
                line_addr: line,
                tag,
            },
        )
    }
    fn load_resp_of(&self, idx: usize) -> Option<(u64, LoadDCacheResp)> {
        self.load_resp_log
            .iter()
            .rev()
            .find(|(_, r)| r.idx == idx)
            .copied()
    }
    fn wait_load_resp(&mut self, idx: usize) -> (u64, LoadDCacheResp) {
        for _ in 0..100 {
            if let Some(v) = self.load_resp_of(idx) {
                return v;
            }
            self.tick();
        }
        panic!("timeout load resp idx {idx}");
    }
    fn indep_load(&mut self, idx: usize, addr: u64, size: u8) -> u64 {
        let c = self.load_in.clone();
        self.tick_call(
            &c,
            LoadToDCacheReq { lane: 0, space: 0,tid: 0, order: 0,
                paddr: addr,
                size,
                idx,
                is_frag1: false,
                memory_type: MEM_TYPE_CACHEABLE,
                cflow_hint: idx,
                bank_map: DCACHE_BANK_MAP_EMPTY,
                use_bank_map: false,
                excl: false,
            },
        )
    }
}

// ================================================================ tests

const PL2: u64 = 0xA5A5_A5A5_A5A5_A5A5;

/// Pre-existing live Sbuffer bytes are captured at WAIT
/// entry (C2 issue) and overlay the PL2 payload at relay;
/// the echo presents one cycle after the relay cycle.
#[test]
fn relay_preexisting_sbuf_overlay_at_wait_entry() {
    let mut h = L1::new();
    h.ticks(2);
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2000, 4, 0x1122_3344, 90, CBO_NONE);
    h.ticks(2);
    h.miss(0, 2, 0x2000, 8);
    assert_eq!(h.pl2_load_log.len(), 1, "one PL2 demand at C2");
    let tr = h.relay(2, 2, 0x2000, 8, PL2);
    let (cr, r) = h.wait_resp(2);
    assert_eq!(cr, tr + 1, "echo one cycle after relay");
    assert_eq!(r.data, (PL2 & 0xFFFF_FFFF_0000_0000) | 0x1122_3344);
}

/// A store absorbed after WAIT entry, before relay, is
/// maintained into the snapshot.
#[test]
fn relay_absorb_after_wait_before_relay() {
    let mut h = L1::new();
    h.ticks(2);
    h.miss(0, 2, 0x2000, 8);
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2004, 4, 0xDEAD_BEEF, 90, CBO_NONE);
    h.ticks(2);
    h.relay(2, 2, 0x2000, 8, PL2);
    let (_, r) = h.wait_resp(2);
    assert_eq!(r.data, (0xDEAD_BEEFu64 << 32) | (PL2 & 0xFFFF_FFFF));
}

/// A store absorbed in the relay cycle itself reaches the
/// echo at rank 1, over the snapshot bytes.
#[test]
fn relay_absorb_same_cycle_rank1() {
    let mut h = L1::new();
    h.ticks(2);
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2000, 4, 0x1111_1111, 90, CBO_NONE);
    h.ticks(2);
    h.miss(0, 2, 0x2000, 8);
    let sc = h.store_in.clone();
    let rc = h.pl2_resp_in.clone();
    h.sim.tick_with(|| {
        sc.call(StoreToDCacheReq {
            space: 0,
            phys_addr: 0x2002,
            size: 4,
            data: 0x2222_2222,
            cbo_type: CBO_NONE,
            idx: 91,
            memory_type: MEM_TYPE_CACHEABLE,
            ..StoreToDCacheReq::default()
        });
        rc.call(L1DPL2LoadResp { space: 0,tid: 0,
            idx: 2,
            is_frag1: false,
            data: PL2,
            fault: 0,
            cflow_hint: 2,
            phys_addr: 0x2000,
            size: 8,
            beat_data: DCACHE_BEAT_ZERO,
            bank_map: DCACHE_BANK_MAP_EMPTY,
            use_bank_map: false,
            exok: false,
        });
    });
    h.cyc += 1;
    h.collect();
    let (_, r) = h.wait_resp(2);
    assert_eq!(
        r.data,
        (PL2 & 0xFFFF_0000_0000_0000) | (0x2222_2222u64 << 16) | 0x1111,
        "rank-1 bytes over snapshot bytes over PL2"
    );
}

/// Drain before relay: the drained bytes overlay through
/// the two recent-drain cycles and expire after them, so
/// a later relay returns the PL2 bytes unmodified.
#[test]
fn relay_drain_recent_window_and_expiry() {
    for delay in 1..=3usize {
        let mut h = L1::new();
        h.ticks(2);
        h.miss(0, 2, 0x2000, 8);
        h.pl2_store_sink.borrow_mut().stall = true;
        h.store(0x2000, 4, 0x1122_3344, 90, CBO_NONE);
        h.ticks(2);
        h.pl2_store_sink.borrow_mut().stall = false;
        h.tick(); // drain issues
        assert_eq!(h.pl2_store_log.len(), 1, "drain issued");
        h.ticks(delay - 1);
        h.relay(2, 2, 0x2000, 8, PL2);
        let (_, r) = h.wait_resp(2);
        if delay <= 2 {
            assert_eq!(
                r.data,
                (PL2 & 0xFFFF_FFFF_0000_0000) | 0x1122_3344,
                "recent-drain overlay at drain+{delay}"
            );
        } else {
            assert_eq!(r.data, PL2, "expired recent bytes do not overlay");
        }
    }
}

/// A CBO INVAL drop before relay clears the snapshot; an
/// INVAL in the relay cycle itself still overlays (the
/// drop commits after the relay, as before).
#[test]
fn relay_drop_inval_clears_overlay() {
    // Drop before relay.
    let mut h = L1::new();
    h.ticks(2);
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2000, 4, 0x1122_3344, 90, CBO_NONE);
    h.ticks(2);
    h.miss(0, 2, 0x2000, 8);
    h.ctrl_inval(0x2000, 7);
    h.ticks(2);
    h.relay(2, 2, 0x2000, 8, PL2);
    let (_, r) = h.wait_resp(2);
    assert_eq!(r.data, PL2, "dropped bytes do not overlay");

    // INVAL in the relay cycle: overlay still applies.
    let mut h = L1::new();
    h.ticks(2);
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2000, 4, 0x1122_3344, 90, CBO_NONE);
    h.ticks(2);
    h.miss(0, 2, 0x2000, 8);
    let cc = h.ctrl_in.clone();
    let rc = h.pl2_resp_in.clone();
    h.sim.tick_with(|| {
        cc.call(CacheCtrlCmd {
            space: 0,
            op: CBO_INVAL,
            line_addr: 0x2000,
            tag: 7,
        });
        rc.call(L1DPL2LoadResp { space: 0,tid: 0,
            idx: 2,
            is_frag1: false,
            data: PL2,
            fault: 0,
            cflow_hint: 2,
            phys_addr: 0x2000,
            size: 8,
            beat_data: DCACHE_BEAT_ZERO,
            bank_map: DCACHE_BANK_MAP_EMPTY,
            use_bank_map: false,
            exok: false,
        });
    });
    h.cyc += 1;
    h.collect();
    let (_, r) = h.wait_resp(2);
    assert_eq!(
        r.data,
        (PL2 & 0xFFFF_FFFF_0000_0000) | 0x1122_3344,
        "same-cycle INVAL drop commits after relay"
    );
}

/// Drop of a live entry also retires the recent-drain
/// bytes of the line; an INVAL with no live entry leaves
/// the recent form to expire on schedule (both exactly
/// the pre-snapshot fresh view).
#[test]
fn relay_drop_retires_recent_only_with_live_entry() {
    // Drained A, live B, INVAL drops B and retires A.
    let mut h = L1::new();
    h.ticks(2);
    h.miss(0, 2, 0x2000, 8);
    h.store(0x2000, 2, 0xAAAA, 90, CBO_NONE);
    h.tick(); // drain A
    assert_eq!(h.pl2_store_log.len(), 1);
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2002, 2, 0xBBBB, 91, CBO_NONE);
    h.ctrl_inval(0x2000, 7);
    h.relay(2, 2, 0x2000, 8, PL2);
    let (_, r) = h.wait_resp(2);
    assert_eq!(r.data, PL2, "live drop retires recent bytes too");

    // Drained A, INVAL with no live entry: A still overlays
    // inside its recent window.
    let mut h = L1::new();
    h.ticks(2);
    h.miss(0, 2, 0x2000, 8);
    h.store(0x2000, 4, 0x1122_3344, 90, CBO_NONE);
    h.tick(); // drain
    assert_eq!(h.pl2_store_log.len(), 1);
    h.ctrl_inval(0x2000, 7);
    h.relay(2, 2, 0x2000, 8, PL2);
    let (_, r) = h.wait_resp(2);
    assert_eq!(
        r.data,
        (PL2 & 0xFFFF_FFFF_0000_0000) | 0x1122_3344,
        "recent form expires on schedule without a live drop"
    );
}

/// Layered sources age independently: drained bytes expire
/// while a younger live entry for other bytes persists.
#[test]
fn relay_layered_recent_expiry_under_live_entry() {
    let mut h = L1::new();
    h.ticks(2);
    h.miss(0, 2, 0x2000, 8);
    h.store(0x2000, 2, 0xAAAA, 90, CBO_NONE);
    h.tick(); // drain A
    assert_eq!(h.pl2_store_log.len(), 1);
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2002, 2, 0xBBBB, 91, CBO_NONE);
    h.ticks(2); // A expires, B stays live
    h.relay(2, 2, 0x2000, 8, PL2);
    let (_, r) = h.wait_resp(2);
    assert_eq!(
        r.data,
        (PL2 & 0xFFFF_FFFF_0000_0000) | (0xBBBBu64 << 16) | (PL2 & 0xFFFF),
        "expired recent bytes yield to PL2, live bytes overlay"
    );
}

/// Mapped-beat relay: snapshot beat lanes and the scalar
/// view both take the overlay.
#[test]
fn relay_bank_map_beat_overlay() {
    let mut h = L1::new();
    h.ticks(2);
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2000, 4, 0x1122_3344, 90, CBO_NONE);
    h.store(0x2014, 1, 0x5A, 91, CBO_NONE);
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
    // Lane 5 (offset 21) stays uncovered so the demand misses.
    bm[5] = DcacheBankByte {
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
        size: 16,
        use_bank_map: true,
        bank_map: bm,
    };
    let c0 = h.group(&[p], &[cont(&p, 0x2000, MEM_TYPE_CACHEABLE)]);
    h.tick(); // C2 issue
    let (cs, st) = h.wait_status(5);
    assert_eq!((cs, st.hit), (c0 + 3, false), "mapped miss status");
    let rc = h.pl2_resp_in.clone();
    h.tick_call(
        &rc,
        L1DPL2LoadResp { space: 0,tid: 0,
            idx: 5,
            is_frag1: false,
            data: PL2,
            fault: 0,
            cflow_hint: 5,
            phys_addr: 0x2000,
            size: 16,
            beat_data: [0xA5; 16],
            bank_map: bm,
            use_bank_map: true,
            exok: false,
        },
    );
    let (_, r) = h.wait_resp(5);
    assert_eq!(&r.beat_data[0..4], &[0x44, 0x33, 0x22, 0x11]);
    assert_eq!(r.beat_data[4], 0x5A, "mapped lane at offset 20");
    assert_eq!(r.beat_data[5], 0xA5, "uncovered mapped lane relays PL2");
    assert_eq!(r.beat_data[6], 0xA5, "unmapped lane relays PL2 beat");
    assert_eq!(r.data, (PL2 & 0xFFFF_FFFF_0000_0000) | 0x1122_3344);
}

/// Fault relay carries no overlay.
#[test]
fn relay_fault_no_overlay() {
    let mut h = L1::new();
    h.ticks(2);
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2000, 8, 0x1122_3344_5566_7788, 90, CBO_NONE);
    h.ticks(2);
    // Full cover would not miss; use a partial-cover span.
    h.miss(0, 2, 0x2008, 8);
    let rc = h.pl2_resp_in.clone();
    h.tick_call(
        &rc,
        L1DPL2LoadResp { space: 0,tid: 0,
            idx: 2,
            is_frag1: false,
            data: PL2,
            fault: 3,
            cflow_hint: 2,
            phys_addr: 0x2008,
            size: 8,
            beat_data: DCACHE_BEAT_ZERO,
            bank_map: DCACHE_BANK_MAP_EMPTY,
            use_bank_map: false,
            exok: false,
        },
    );
    let (_, r) = h.wait_resp(2);
    assert_eq!((r.data, r.fault), (0, 3), "fault echo, no overlay");
}

/// CBO.ZERO absorbed after WAIT overlays zero bytes; a
/// blocked absorb (merge into an ordered entry) does not
/// reach the relay.
#[test]
fn relay_zero_and_blocked_absorb_forms() {
    let mut h = L1::new();
    h.ticks(2);
    h.miss(0, 2, 0x2000, 8);
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2000, 4, 0xFFFF_FFFF, 90, CBO_ZERO);
    h.ticks(2);
    h.relay(2, 2, 0x2000, 8, PL2);
    let (_, r) = h.wait_resp(2);
    assert_eq!(
        r.data,
        PL2 & 0xFFFF_FFFF_0000_0000,
        "ZERO supplies zero overlay bytes"
    );

    let mut h = L1::new();
    h.ticks(2);
    h.miss(0, 2, 0x2000, 8);
    h.pl2_store_sink.borrow_mut().stall = true;
    let sc = h.store_in.clone();
    h.tick_call(
        &sc,
        StoreToDCacheReq {
            space: 0,
            phys_addr: 0x2000,
            size: 4,
            data: 0x1111_1111,
            cbo_type: CBO_NONE,
            idx: 90,
            memory_type: MEM_TYPE_CACHEABLE,
            barrier: true,
            ..StoreToDCacheReq::default()
        },
    );
    h.ticks(2);
    // Blocked: merge into the ordered entry holds.
    h.tick_call(
        &sc,
        StoreToDCacheReq {
            space: 0,
            phys_addr: 0x2000,
            size: 4,
            data: 0x2222_2222,
            cbo_type: CBO_NONE,
            idx: 91,
            memory_type: MEM_TYPE_CACHEABLE,
            ..StoreToDCacheReq::default()
        },
    );
    h.relay(2, 2, 0x2000, 8, PL2);
    let (_, r) = h.wait_resp(2);
    assert_eq!(
        r.data,
        (PL2 & 0xFFFF_FFFF_0000_0000) | 0x1111_1111,
        "blocked absorb bytes do not overlay"
    );
}

/// Independent cacheable relay overlays from its issue
/// snapshot, maintained across an absorb after issue.
#[test]
fn relay_independent_overlay() {
    let mut h = L1::new();
    h.ticks(2);
    h.indep_load(77, 0x2000, 8);
    assert_eq!(h.pl2_load_log.len(), 1, "independent PL2 demand");
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2000, 4, 0x1122_3344, 90, CBO_NONE);
    h.ticks(2);
    h.relay(77, 77, 0x2000, 8, PL2);
    let (_, r) = h.wait_load_resp(77);
    assert_eq!(r.data, (PL2 & 0xFFFF_FFFF_0000_0000) | 0x1122_3344);
}

/// Independent snapshot table full at issue: the demand
/// still issues on schedule and its relay resolves by the
/// full fresh lookup (named rare fallback).
#[test]
fn relay_independent_table_full_fallback() {
    let mut h = L1::new();
    h.ticks(2);
    // 17 outstanding independent misses fill the 16-entry
    // snapshot table; the 17th carries no snapshot.
    for i in 0..17usize {
        h.indep_load(100 + i, 0x2000 + (i as u64) * 0x40, 8);
    }
    assert_eq!(h.pl2_load_log.len(), 17, "every demand issued");
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2000 + 16 * 0x40, 4, 0x1122_3344, 90, CBO_NONE);
    h.ticks(2);
    h.relay(116, 116, 0x2000 + 16 * 0x40, 8, PL2);
    let (_, r) = h.wait_load_resp(116);
    assert_eq!(
        r.data,
        (PL2 & 0xFFFF_FFFF_0000_0000) | 0x1122_3344,
        "fallback lookup overlays exactly"
    );
}

/// Snoop-line relay discards the stale result and retries
/// locally; the re-issued demand recaptures its snapshot.
#[test]
fn relay_snoop_retry_recaptures() {
    let mut h = L1::new();
    h.ticks(2);
    h.miss(0, 2, 0x2000, 8);
    assert_eq!(h.pl2_load_log.len(), 1);
    let nc = h.snoop_in.clone();
    let rc = h.pl2_resp_in.clone();
    h.sim.tick_with(|| {
        nc.call(SnoopInvReq {
            space: 0,
            line_addr: 0x2000,
            snoop_id: 9,
            event: true,
        });
        rc.call(L1DPL2LoadResp { space: 0,tid: 0,
            idx: 2,
            is_frag1: false,
            data: PL2,
            fault: 0,
            cflow_hint: 2,
            phys_addr: 0x2000,
            size: 8,
            beat_data: DCACHE_BEAT_ZERO,
            bank_map: DCACHE_BANK_MAP_EMPTY,
            use_bank_map: false,
            exok: false,
        });
    });
    h.cyc += 1;
    h.collect();
    assert!(h.resp_of(2).is_none(), "stale relay result discarded");
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2000, 4, 0x1122_3344, 90, CBO_NONE);
    // Local retry re-issues to PL2 (second demand).
    for _ in 0..20 {
        if h.pl2_load_log.len() >= 2 {
            break;
        }
        h.tick();
    }
    assert_eq!(h.pl2_load_log.len(), 2, "retry re-issued");
    h.ticks(2);
    h.relay(2, 2, 0x2000, 8, PL2);
    let (_, r) = h.wait_resp(2);
    assert_eq!(
        r.data,
        (PL2 & 0xFFFF_FFFF_0000_0000) | 0x1122_3344,
        "recaptured snapshot overlays"
    );
    h.ticks(3);
    assert_eq!(
        h.resp_log.iter().filter(|(_, x)| x.cflow_hint == 2).count(),
        1,
        "exactly once"
    );
}

/// Spec-captured keep enters WAIT at C3 with no ordinary
/// C2 demand; its snapshot captures at the keep.
#[test]
fn relay_spec_captured_wait_entry() {
    let mut h = L1::new_capture();
    h.ticks(2);
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2000, 4, 0x1122_3344, 90, CBO_NONE);
    h.ticks(2);
    h.miss(0, 2, 0x2000, 8);
    assert!(h.pl2_load_log.is_empty(), "keep is the demand, no C2 req");
    h.relay(2, 2, 0x2000, 8, PL2);
    let (_, r) = h.wait_resp(2);
    assert_eq!(r.data, (PL2 & 0xFFFF_FFFF_0000_0000) | 0x1122_3344);
}

/// Local-retry miss enters WAIT from the pool: a cover-only
/// demand whose entry drops before presentation re-looks-up,
/// misses, issues, and captures at that entry.
#[test]
fn relay_local_retry_wait_entry() {
    let mut h = L1::new();
    h.ticks(2);
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2000, 8, 0x0123_4567_89AB_CDEF, 90, CBO_NONE);
    h.ticks(2);
    let p = pro(0, 2, 2, 0x2000, 8);
    let c0 = h.group(&[p], &[cont(&p, 0x2000, MEM_TYPE_CACHEABLE)]);
    let (cs, st) = h.wait_status(2);
    assert_eq!((cs, st.hit), (c0 + 3, false), "cover-only status");
    h.ctrl_inval(0x2000, 7); // C4: drop the covering entry
    h.tick(); // C5: local lookup misses, PL2 issue
    assert_eq!(h.pl2_load_log.len(), 1, "local-retry PL2 demand");
    h.store(0x2004, 4, 0xDEAD_BEEF, 91, CBO_NONE);
    h.ticks(2);
    h.relay(2, 2, 0x2000, 8, PL2);
    let (_, r) = h.wait_resp(2);
    assert_eq!(
        r.data,
        (0xDEAD_BEEFu64 << 32) | (PL2 & 0xFFFF_FFFF),
        "dropped cover gone, post-entry absorb overlays"
    );
}

/// Host patch between capture and relay invalidates the
/// snapshot; the fallback lookup sees the patched bytes.
#[test]
fn relay_host_patch_fallback() {
    let mut h = L1::new();
    h.ticks(2);
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2000, 4, 0x1111_1111, 90, CBO_NONE);
    h.ticks(2);
    h.miss(0, 2, 0x2000, 8);
    h.dut.borrow_mut().patch_word(0x2000, 0x2222_2222_3333_3333);
    h.relay(2, 2, 0x2000, 8, PL2);
    let (_, r) = h.wait_resp(2);
    assert_eq!(r.data, 0x2222_2222_3333_3333, "patched bytes via fallback");
}

/// Echo fields that do not match the demand selection
/// resolve by the full lookup over the echoed span.
#[test]
fn relay_echo_mismatch_fallback() {
    let mut h = L1::new();
    h.ticks(2);
    h.pl2_store_sink.borrow_mut().stall = true;
    h.store(0x2000, 4, 0x1122_3344, 90, CBO_NONE);
    h.ticks(2);
    h.miss(0, 2, 0x2000, 8);
    h.relay(2, 2, 0x2000, 4, PL2);
    let (_, r) = h.wait_resp(2);
    assert_eq!(r.data, 0x1122_3344, "echoed 4-byte span, overlay applied");
}
