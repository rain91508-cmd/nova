//! UVM-style verification for DCache B3 slice 4:
//! H21 legacy probe-leg retention and F12 rotating
//! tie-break / unified return age.
//!
//! H21: the current L1DCache spec (1.1/1.3/1.4) has no
//! separate PA-probe or probe-cancellation port, but the
//! legacy trio stays live until LSQ cutover, so the fix is
//! held-leg retention, not removal: an accepted PA/cancel
//! leg whose response cannot enter the response FIFO is
//! held with its track entry live and retries oldest-first
//! until the response queues (exactly once). An unmatched
//! or duplicate leg is a protocol error, never a silent
//! drop.
//!
//! F12: PL2 response-token allocation rotates (first free
//! at/after a cursor, advancing past the allocation);
//! same-ready token order is allocation sequence, not slot
//! order. Return arbitration (PL2 spec 4.2) unifies ready
//! age across token, NC and MSHR-waiter sources on each
//! channel, with rotating source priority on equal ages.
//!
//! Coverage bins are sampled per scenario and asserted
//! closed at the end of each test.

use nova::cl::l1dcache::{bind_l1d_snoop_ack_sink, L1DCacheCL, SnoopAckSinkCL, SpecLookupSinkCL};
use nova::cl::pl2_cache::{bind_pl2_service_sink, PL2CacheCL, PL2ServiceSinkCL};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, EvictNotify, L1DPL2LoadReq, L1DPL2LoadResp,
    L1DPL2StoreReq, L1DPL2StoreResp, LoadDCacheResp, LoadToDCacheReq, PL2MemReq, PL2MemResp,
    PL2RefillPush, PairedLoadResp, PairedLoadStatus, StoreDCacheResp,
    VAProbeCancel, VAProbePA, VAProbeReq, VAProbeResp, CACHE_LINE_ZERO, CBO_NONE,
    MEM_TYPE_CACHEABLE, MEM_TYPE_NC,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim, TapReceiver};
use std::collections::BTreeSet;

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
sink!(ProbeRespSink, VAProbeResp);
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

// ================================================================ L1D rig
// 4 sets x 2 ways, R=2, response FIFO 8, Sbuffer 4.
type L1Dut = L1DCacheCL<4, 2, 2, 8, 4>;

struct L1 {
    sim: Sim,
    dut: CompHandle<L1Dut>,
    load_in: Caller<LoadToDCacheReq, ()>,
    refill_in: Caller<PL2RefillPush, ()>,
    probe_req: Caller<VAProbeReq, ()>,
    probe_pa: Caller<VAProbePA, ()>,
    probe_cancel: Caller<VAProbeCancel, ()>,
    load_resp_tap: TapReceiver<LoadDCacheResp, ()>,
    probe_resp_tap: TapReceiver<VAProbeResp, ()>,
    load_resp_log: Vec<LoadDCacheResp>,
    probe_resp_log: Vec<VAProbeResp>,
    load_resp_sink: CompHandle<LoadRespSink>,
}

impl L1 {
    fn new() -> Self {
        let mut sim = Sim::new();
        let dut = sim.add_named("l1d", L1Dut::construct());
        let snoop_ack_sink = sim.add_named("snoop_ack_sink", SnoopAckSinkCL::construct());
        bind_l1d_snoop_ack_sink(&dut, &snoop_ack_sink);
        let s_load = sim.add_named("s_load", LoadRespSink::construct());
        let s_store = sim.add_named("s_store", StoreRespSink::construct());
        let s_probe = sim.add_named("s_probe", ProbeRespSink::construct());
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
            bind(&mut d.lsq_dcache_va_probe_resp, &s_probe, ProbeRespSink::recv_ref());
            bind(&mut d.l1d_pl2_load_req, &s_pl2l, Pl2LoadSink::recv_ref());
            bind(&mut d.l1d_pl2_store_req, &s_pl2s, Pl2StoreSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &s_ack, AckSink::recv_ref());
            bind(&mut d.evict_notify, &s_evict, EvictSink::recv_ref());
            bind(&mut d.lsq_dcache_paired_status, &s_status, StatusSink::recv_ref());
            bind(&mut d.lsq_dcache_paired_load_resp, &s_presp, PairedRespSink::recv_ref());
            bind(&mut d.pl2_lookup, &spec_sink, SpecLookupSinkCL::pl2_lookup_in_ref());
            bind(&mut d.pl2_resolve, &spec_sink, SpecLookupSinkCL::pl2_resolve_in_ref());
        }
        let load_resp_tap = sim.tap(&dut.borrow().lsq_dcache_load_resp.clone(), "lresp");
        let probe_resp_tap = sim.tap(&dut.borrow().lsq_dcache_va_probe_resp.clone(), "presp");
        macro_rules! ext {
            ($req:ty, $callee:ident) => {{
                let mut caller = Caller::<$req, ()>::unbound();
                bind(&mut caller, &dut, L1Dut::$callee());
                sim.declare_external(&caller);
                caller
            }};
        }
        let load_in = ext!(LoadToDCacheReq, lsq_dcache_load_pa_req_ref);
        let refill_in = ext!(PL2RefillPush, pl2_refill_push_ref);
        let probe_req = ext!(VAProbeReq, lsq_dcache_va_probe_req_ref);
        let probe_pa = ext!(VAProbePA, lsq_dcache_va_probe_pa_ref);
        let probe_cancel = ext!(VAProbeCancel, lsq_dcache_va_probe_cancel_ref);
        sim.elaborate().expect("elaborate L1D H21 rig");
        L1 {
            sim,
            dut,
            load_in,
            refill_in,
            probe_req,
            probe_pa,
            probe_cancel,
            load_resp_tap,
            probe_resp_tap,
            load_resp_log: Vec::new(),
            probe_resp_log: Vec::new(),
            load_resp_sink: s_load,
        }
    }
    fn collect(&mut self) {
        for ev in self.load_resp_tap.drain() {
            self.load_resp_log.push(ev.args);
        }
        for ev in self.probe_resp_tap.drain() {
            self.probe_resp_log.push(ev.args);
        }
    }
    fn tick(&mut self) {
        self.sim.tick();
        self.collect();
    }
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.tick();
        }
    }
    fn tick_call<T: Copy>(&mut self, caller: &Caller<T, ()>, msg: T) {
        let c = caller.clone();
        self.sim.tick_with(|| c.call(msg));
        self.collect();
    }
    fn refill(&mut self, line: u64) {
        let c = self.refill_in.clone();
        self.tick_call(&c, PL2RefillPush { line_addr: line, line_data: line_seed(line) });
        self.ticks(2);
    }
    /// Fill the 8-entry response FIFO with load-hit responses
    /// held by a stalled load-response sink.
    fn fill_fifo(&mut self, base_idx: usize) {
        self.load_resp_sink.borrow_mut().stall = true;
        for i in 0..8 {
            let c = self.load_in.clone();
            self.tick_call(&c, LoadToDCacheReq {tid: 0, order: 0,
                paddr: 0x2000,
                size: 8,
                idx: base_idx + i,
                is_frag1: false,
                memory_type: MEM_TYPE_CACHEABLE,
                cflow_hint: base_idx + i,
                ..LoadToDCacheReq::default()
            });
        }
        self.ticks(2);
        assert_eq!(
            self.dut.borrow().state_fifo_count, 8,
            "response FIFO full before probe leg"
        );
    }
    fn probe_req(&mut self, tag: usize, vaddr: u64) {
        let c = self.probe_req.clone();
        self.tick_call(&c, VAProbeReq { tag, vaddr, memory_type: 0 });
    }
    fn probe_pa(&mut self, tag: usize, paddr: u64) {
        let c = self.probe_pa.clone();
        self.tick_call(&c, VAProbePA { tag, paddr, memory_type: MEM_TYPE_CACHEABLE });
    }
    fn probe_cancel(&mut self, tag: usize) {
        let c = self.probe_cancel.clone();
        self.tick_call(&c, VAProbeCancel { tag });
    }
    fn wait_probe_resp(&mut self, tag: usize) -> VAProbeResp {
        for _ in 0..50 {
            if let Some(r) = self.probe_resp_log.iter().find(|r| r.tag == tag) {
                return *r;
            }
            self.tick();
        }
        panic!("timeout probe resp tag {tag}");
    }
}

/// H21: PA leg accepted while the response FIFO is full is
/// held (track live, no response), then delivered exactly
/// once when room frees; the tag is reusable afterwards.
#[test]
fn h21_pa_leg_held_until_fifo_room() {
    let mut cov = BTreeSet::new();
    let mut h = L1::new();
    h.ticks(2);
    h.refill(0x2000);
    h.fill_fifo(100);
    h.probe_req(7, 0x2000);
    assert!(h.probe_pa.rdy(), "leg intake not gated on FIFO count (H21)");
    h.probe_pa(7, 0x2000);
    h.ticks(3);
    assert!(h.probe_resp_log.is_empty(), "no probe resp while FIFO full");
    {
        let d = h.dut.borrow();
        assert!(d.state_held_probe_leg[0].valid && d.state_held_probe_leg[0].tag == 7,
            "PA leg held");
        assert!(d.state_probe_track.iter().any(|e| e.valid && e.tag == 7),
            "track entry live while leg held");
    }
    cov.insert("pa_leg_held");
    h.load_resp_sink.borrow_mut().stall = false;
    let r = h.wait_probe_resp(7);
    assert!(r.hit, "held PA leg resolves hit at retry");
    assert_eq!(r.data, extract(&line_seed(0x2000), 0, 8));
    h.ticks(4);
    assert_eq!(h.probe_resp_log.iter().filter(|x| x.tag == 7).count(), 1,
        "exactly one response per accepted leg");
    {
        let d = h.dut.borrow();
        assert!(!d.state_held_probe_leg[0].valid, "held queue drained");
        assert!(!d.state_probe_track.iter().any(|e| e.valid && e.tag == 7),
            "track freed after response queued");
    }
    cov.insert("pa_leg_exactly_once");
    // Tag reuse after the response: a fresh probe with the
    // same tag completes normally (no leaked track entry).
    h.probe_req(7, 0x2000);
    h.probe_cancel(7);
    for _ in 0..50 {
        if h.probe_resp_log.iter().filter(|x| x.tag == 7).count() >= 2 {
            break;
        }
        h.tick();
    }
    let r = *h.probe_resp_log.iter().filter(|x| x.tag == 7).nth(1)
        .expect("second probe resp after tag reuse");
    assert!(!r.hit && r.data == 0, "cancel resp after tag reuse");
    cov.insert("tag_reuse_after_held");
    assert_eq!(cov.len(), 3);
}

/// H21: cancel leg held the same way; two held legs retry
/// in arrival order and a full held queue backpressures
/// further leg intake.
#[test]
fn h21_cancel_leg_held_and_order() {
    let mut cov = BTreeSet::new();
    let mut h = L1::new();
    h.ticks(2);
    h.refill(0x2000);
    h.fill_fifo(200);
    h.probe_req(11, 0x2000);
    h.probe_req(12, 0x2000);
    h.probe_cancel(11);
    h.probe_pa(12, 0x2000);
    h.ticks(2);
    assert!(h.probe_resp_log.is_empty());
    {
        let d = h.dut.borrow();
        assert!(d.state_held_probe_leg[0].valid && d.state_held_probe_leg[0].tag == 11
            && d.state_held_probe_leg[0].cancel, "cancel leg held first");
        assert!(d.state_held_probe_leg[1].valid && d.state_held_probe_leg[1].tag == 12,
            "PA leg held second");
    }
    cov.insert("cancel_leg_held");
    assert!(!h.probe_pa.rdy() && !h.probe_cancel.rdy(),
        "full held-leg queue backpressures leg intake");
    cov.insert("held_queue_ready_full");
    h.load_resp_sink.borrow_mut().stall = false;
    h.wait_probe_resp(11);
    h.wait_probe_resp(12);
    h.ticks(3);
    let tags: Vec<usize> = h.probe_resp_log.iter().map(|r| r.tag).collect();
    assert_eq!(tags, vec![11, 12], "held legs deliver in arrival order");
    assert!(!h.probe_resp_log[0].hit, "cancel resp is a miss form");
    assert!(h.probe_resp_log[1].hit, "PA resp hit");
    cov.insert("held_order");
    assert_eq!(cov.len(), 3);
}

/// H21: an unmatched leg raises instead of being dropped.
#[test]
#[should_panic(expected = "unmatched tag")]
fn h21_unmatched_leg_raises() {
    let mut h = L1::new();
    h.ticks(2);
    h.probe_pa(99, 0x2000);
}

/// H21: a second leg for a tag whose leg is already held
/// raises as a duplicate.
#[test]
#[should_panic(expected = "duplicate legacy probe leg")]
fn h21_duplicate_held_leg_raises() {
    let mut h = L1::new();
    h.ticks(2);
    h.refill(0x2000);
    h.fill_fifo(300);
    h.probe_req(21, 0x2000);
    h.probe_pa(21, 0x2000);
    h.ticks(2);
    h.probe_cancel(21);
}

// ================================================================ PL2 rig
// 64 sets x 2 ways, 16 MSHRs, N_RD=3, L2_LAT=4, 4 token slots
// (small slot count so cursor wrap is reachable).
type P2Dut = PL2CacheCL<64, 2, 16, 4, 4, 4, 8, 3, 4, 4, 2, 4, 8, 2, 4>;

struct P2 {
    sim: Sim,
    dut: CompHandle<P2Dut>,
    load_in: Caller<L1DPL2LoadReq, ()>,
    store_in: Caller<L1DPL2StoreReq, ()>,
    mem_resp_in: Caller<PL2MemResp, ()>,
    load_resp_tap: TapReceiver<L1DPL2LoadResp, ()>,
    store_resp_tap: TapReceiver<L1DPL2StoreResp, ()>,
    mem_req_tap: TapReceiver<PL2MemReq, ()>,
    load_resp_log: Vec<L1DPL2LoadResp>,
    store_resp_log: Vec<L1DPL2StoreResp>,
    mem_req_log: Vec<PL2MemReq>,
    load_resp_sink: CompHandle<Pl2LoadRespSink>,
    store_resp_sink: CompHandle<Pl2StoreRespSink>,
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
        let mem_req_tap = sim.tap(&dut.borrow().pl2_mem_req.clone(), "mem");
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
        let mem_resp_in = ext!(PL2MemResp, pl2_mem_resp_ref);
        // ctrl port is bound through the service sink inputs;
        // no external ctrl caller is needed here.
        let _ = CacheCtrlCmd::default();
        sim.elaborate().expect("elaborate PL2 F12 rig");
        P2 {
            sim,
            dut,
            load_in,
            store_in,
            mem_resp_in,
            load_resp_tap,
            store_resp_tap,
            mem_req_tap,
            load_resp_log: Vec::new(),
            store_resp_log: Vec::new(),
            mem_req_log: Vec::new(),
            load_resp_sink: s_lr,
            store_resp_sink: s_sr,
        }
    }
    fn collect(&mut self) {
        for ev in self.load_resp_tap.drain() {
            self.load_resp_log.push(ev.args);
        }
        for ev in self.store_resp_tap.drain() {
            self.store_resp_log.push(ev.args);
        }
        for ev in self.mem_req_tap.drain() {
            self.mem_req_log.push(ev.args);
        }
    }
    fn tick(&mut self) {
        self.sim.tick();
        self.collect();
    }
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.tick();
        }
    }
    fn loads(&mut self, reqs: &[L1DPL2LoadReq]) {
        let c = self.load_in.clone();
        let rs: Vec<_> = reqs.to_vec();
        self.sim.tick_with(|| {
            for r in &rs {
                c.call(*r);
            }
        });
        self.collect();
    }
    fn load(&mut self, addr: u64, idx: usize, mem: u8, want_refill: bool) {
        self.loads(&[L1DPL2LoadReq {tid: 0, order: 0,
            phys_addr: addr,
            size: 8,
            idx,
            memory_type: mem,
            want_refill,
            cflow_hint: idx,
            ..L1DPL2LoadReq::default()
        }]);
    }
    fn hit(&mut self, idx: usize) {
        self.load(0x2000, idx, MEM_TYPE_CACHEABLE, true);
    }
    fn store(&mut self, req: L1DPL2StoreReq) {
        let c = self.store_in.clone();
        self.sim.tick_with(|| c.call(req));
        self.collect();
    }
    fn mem_respond(&mut self, req: PL2MemReq, line: u64) {
        let c = self.mem_resp_in.clone();
        self.sim.tick_with(|| {
            c.call(PL2MemResp { id: req.id, data: line_seed(line), error: false, exok: false })
        });
        self.collect();
    }
    fn wait_mem_req(&mut self, paddr: u64) -> PL2MemReq {
        for _ in 0..50 {
            if let Some(r) = self.mem_req_log.iter().rev().find(|r| r.paddr == paddr) {
                return *r;
            }
            self.tick();
        }
        panic!("timeout mem req {paddr:#x}");
    }
    fn wait_resp(&mut self, idx: usize) -> L1DPL2LoadResp {
        for _ in 0..100 {
            if let Some(r) = self.load_resp_log.iter().find(|r| r.idx == idx) {
                return *r;
            }
            self.tick();
        }
        panic!("timeout PL2 resp idx {idx}");
    }
    fn fill(&mut self, line: u64, idx: usize) {
        self.load(line, idx, MEM_TYPE_CACHEABLE, true);
        let req = self.wait_mem_req(line);
        self.mem_respond(req, line);
        self.wait_resp(idx);
        self.ticks(4);
    }
    fn wait_token(&mut self, idx: usize) -> u64 {
        for _ in 0..20 {
            if let Some(t) = self.dut.borrow().state_resp_tok.iter()
                .find(|t| t.valid && t.idx == idx)
            {
                return t.ready_cycle;
            }
            self.tick();
        }
        panic!("timeout token idx {idx}; toks {:?} mem {:?} resp {:?}",
            self.dut.borrow().state_resp_tok.iter()
                .map(|t| (t.valid, t.idx)).collect::<Vec<_>>(),
            self.mem_req_log.iter().map(|r| r.paddr).collect::<Vec<_>>(),
            self.load_resp_log.iter().map(|r| r.idx).collect::<Vec<_>>());
    }
    fn resp_order(&self, idxs: &[usize]) -> Vec<usize> {
        self.load_resp_log
            .iter()
            .map(|r| r.idx)
            .filter(|i| idxs.contains(i))
            .collect()
    }
}

/// F12: token allocation rotates from the cursor instead
/// of always taking the lowest free slot, and same-ready
/// tokens emit in allocation order across the wrap.
#[test]
fn f12_token_cursor_rotation_and_seq_tie() {
    let mut cov = BTreeSet::new();
    let mut h = P2::new();
    h.ticks(2);
    h.fill(0x2000, 1);
    // Three hits allocate slots 0,1,2; cursor advances to 3.
    h.load_resp_sink.borrow_mut().stall = true;
    let reqs: Vec<_> = (10..13)
        .map(|idx| L1DPL2LoadReq {tid: 0, order: 0,
            phys_addr: 0x2000,
            size: 8,
            idx,
            memory_type: MEM_TYPE_CACHEABLE,
            cflow_hint: idx,
            ..L1DPL2LoadReq::default()
        })
        .collect();
    h.loads(&reqs);
    h.wait_token(12);
    {
        let d = h.dut.borrow();
        assert!(d.state_resp_tok[0].valid && d.state_resp_tok[0].idx == 10);
        assert!(d.state_resp_tok[2].valid && d.state_resp_tok[2].idx == 12);
        assert_eq!(d.state_tok_cursor, 3, "cursor past last allocation");
    }
    cov.insert("alloc_cursor_advance");
    h.ticks(6);
    h.load_resp_sink.borrow_mut().stall = false;
    h.tick();
    assert_eq!(h.resp_order(&[10, 11, 12]), vec![10, 11, 12]);
    // Next hit takes slot 3 (rotating), not freed slot 0.
    h.load_resp_sink.borrow_mut().stall = true;
    h.hit(13);
    h.wait_token(13);
    {
        let d = h.dut.borrow();
        assert!(d.state_resp_tok[3].valid && d.state_resp_tok[3].idx == 13,
            "allocation rotates to cursor slot");
        assert!(!d.state_resp_tok[0].valid, "lowest free slot not retaken first");
        assert_eq!(d.state_tok_cursor, 0, "cursor wraps");
    }
    cov.insert("alloc_rotate");
    h.ticks(6);
    h.load_resp_sink.borrow_mut().stall = false;
    h.wait_resp(13);
    // Same-ready pair across the wrap: cursor is 0 after
    // slot 3; allocate three and drain to move cursor to 3,
    // then a same-cycle pair takes slots 3 then 0 and must
    // emit in allocation (seq) order, not slot order.
    h.load_resp_sink.borrow_mut().stall = true;
    let reqs: Vec<_> = (14..17)
        .map(|idx| L1DPL2LoadReq {tid: 0, order: 0,
            phys_addr: 0x2000,
            size: 8,
            idx,
            memory_type: MEM_TYPE_CACHEABLE,
            cflow_hint: idx,
            ..L1DPL2LoadReq::default()
        })
        .collect();
    h.loads(&reqs);
    h.wait_token(16);
    h.ticks(6);
    h.load_resp_sink.borrow_mut().stall = false;
    h.tick();
    assert_eq!(h.resp_order(&[14, 15, 16]), vec![14, 15, 16]);
    assert_eq!(h.dut.borrow().state_tok_cursor, 3);
    h.load_resp_sink.borrow_mut().stall = true;
    let reqs: Vec<_> = (20..22)
        .map(|idx| L1DPL2LoadReq {tid: 0, order: 0,
            phys_addr: 0x2000,
            size: 8,
            idx,
            memory_type: MEM_TYPE_CACHEABLE,
            cflow_hint: idx,
            ..L1DPL2LoadReq::default()
        })
        .collect();
    h.loads(&reqs);
    h.wait_token(21);
    {
        let d = h.dut.borrow();
        assert!(d.state_resp_tok[3].valid && d.state_resp_tok[3].idx == 20);
        assert!(d.state_resp_tok[0].valid && d.state_resp_tok[0].idx == 21);
        assert_eq!(d.state_resp_tok[3].ready_cycle, d.state_resp_tok[0].ready_cycle,
            "same ready age across wrap");
        assert!(d.state_resp_tok[3].seq < d.state_resp_tok[0].seq);
    }
    h.ticks(6);
    h.load_resp_sink.borrow_mut().stall = false;
    h.tick();
    assert_eq!(h.resp_order(&[20, 21]), vec![20, 21],
        "same-ready order is allocation sequence, not slot");
    cov.insert("same_ready_seq_tie");
    assert_eq!(cov.len(), 3);
}

/// F12 / spec 4.2: load return age unifies across NC,
/// MSHR-waiter and token sources; the oldest ready return
/// wins regardless of source class.
#[test]
fn f12_unified_return_age_load() {
    let mut cov = BTreeSet::new();
    let mut h = P2::new();
    h.ticks(2);
    h.fill(0x2000, 1);
    // NC return ready first, hit token ready later: NC wins
    // (previously tokens always emitted before NC).
    h.load_resp_sink.borrow_mut().stall = true;
    h.load(0x8000, 30, MEM_TYPE_NC, false);
    let req = h.wait_mem_req(0x8000);
    h.mem_respond(req, 0x8000);
    h.hit(31);
    h.ticks(8);
    h.load_resp_sink.borrow_mut().stall = false;
    h.tick();
    assert_eq!(h.resp_order(&[30, 31]), vec![30, 31],
        "older NC return beats younger token");
    cov.insert("nc_older_than_token");
    // MSHR waiter ready first, hit token later: waiter wins.
    h.load_resp_sink.borrow_mut().stall = true;
    h.load(0x4000, 40, MEM_TYPE_CACHEABLE, true);
    let req = h.wait_mem_req(0x4000);
    h.mem_respond(req, 0x4000);
    h.ticks(2);
    h.hit(41);
    h.ticks(8);
    h.load_resp_sink.borrow_mut().stall = false;
    h.tick();
    assert_eq!(h.resp_order(&[40, 41]), vec![40, 41],
        "older MSHR waiter beats younger token");
    cov.insert("mshr_older_than_token");
    // Token ready first, NC later: token wins by age, not
    // by class priority.
    h.load_resp_sink.borrow_mut().stall = true;
    h.hit(42);
    h.ticks(6);
    h.load(0x8100, 43, MEM_TYPE_NC, false);
    let req = h.wait_mem_req(0x8100);
    h.mem_respond(req, 0x8100);
    h.ticks(3);
    h.load_resp_sink.borrow_mut().stall = false;
    h.tick();
    assert_eq!(h.resp_order(&[42, 43]), vec![42, 43],
        "older token beats younger NC");
    cov.insert("token_older_than_nc");
    assert_eq!(cov.len(), 3);
}

/// F12 / spec 4.2: equal ready ages use rotating source
/// priority. On the single-budget store channel, a
/// token/NC tie grants the token while the cursor sits at
/// the token class; after a lone token grant rotates the
/// cursor to the NC class, the same tie grants NC first.
#[test]
fn f12_rotating_source_tie_break() {
    let mut cov = BTreeSet::new();
    let mut h = P2::new();
    h.ticks(2);
    h.fill(0x2000, 1);
    for (round, nc_idx, tok_idx, nc_addr) in
        [(0usize, 50usize, 51usize, 0x8200u64), (1, 52, 53, 0x8300)]
    {
        h.store_resp_sink.borrow_mut().stall = true;
        h.store(L1DPL2StoreReq {tid: 0, order: 0, barrier: false,
            phys_addr: nc_addr,
            size: 8,
            idx: nc_idx,
            data: 0xAA,
            memory_type: MEM_TYPE_NC,
            ..L1DPL2StoreReq::default()
        });
        let req = h.wait_mem_req(nc_addr);
        // Answer the NC store and present the ordered
        // cacheable store in the same tick: NC done cycle
        // and store-token ready cycle are equal.
        let mc = h.mem_resp_in.clone();
        let sc = h.store_in.clone();
        h.sim.tick_with(|| {
            mc.call(PL2MemResp {
                id: req.id,
                data: line_seed(nc_addr),
                error: false,
                exok: false,
            });
            sc.call(L1DPL2StoreReq {tid: 0, order: 0, barrier: false,
                phys_addr: 0x2000,
                size: 8,
                idx: tok_idx,
                data: 0xBB,
                memory_type: MEM_TYPE_CACHEABLE,
                cbo_type: CBO_NONE,
                ..L1DPL2StoreReq::default()
            });
        });
        h.collect();
        let tok_ready = h.wait_token(tok_idx);
        let nc_ready = h.dut.borrow().state_nc_slot.iter()
            .find(|n| n.valid && n.idx == nc_idx)
            .expect("NC slot")
            .ready_cycle;
        assert_eq!(tok_ready, nc_ready, "equal ready ages for tie round {round}");
        h.ticks(3);
        h.store_resp_sink.borrow_mut().stall = false;
        h.ticks(3);
        let order: Vec<usize> = h.store_resp_log.iter()
            .map(|r| r.idx)
            .filter(|i| *i == nc_idx || *i == tok_idx)
            .collect();
        if round == 0 {
            assert_eq!(order, vec![tok_idx, nc_idx],
                "first tie: cursor at token class");
            cov.insert("tie_token_first");
            // Lone token grant rotates the cursor from the
            // MSHR class (after the pair) to the NC class.
            h.store(L1DPL2StoreReq {tid: 0, order: 0, barrier: false,
                phys_addr: 0x2000,
                size: 8,
                idx: 54,
                data: 0xCC,
                memory_type: MEM_TYPE_CACHEABLE,
                cbo_type: CBO_NONE,
                ..L1DPL2StoreReq::default()
            });
            for _ in 0..50 {
                if h.store_resp_log.iter().any(|r| r.idx == 54) {
                    break;
                }
                h.tick();
            }
            assert!(h.store_resp_log.iter().any(|r| r.idx == 54));
            h.tick();
            assert_eq!(h.dut.borrow().state_ret_rr_store, 1,
                "cursor at NC class after lone token grant; log {:?}",
                h.store_resp_log.iter().map(|r| r.idx).collect::<Vec<_>>());
        } else {
            assert_eq!(order, vec![nc_idx, tok_idx],
                "second tie: cursor rotated to NC class");
            cov.insert("tie_nc_first_after_rotation");
        }
    }
    assert_eq!(cov.len(), 2);
}

/// F12 / spec 4.2: store return age unifies across NC and
/// token sources under the single store budget.
#[test]
fn f12_unified_return_age_store() {
    let mut cov = BTreeSet::new();
    let mut h = P2::new();
    h.ticks(2);
    h.fill(0x2000, 1);
    h.store_resp_sink.borrow_mut().stall = true;
    // NC store completes first (older ready age).
    h.store(L1DPL2StoreReq {tid: 0, order: 0, barrier: false,
        phys_addr: 0x8400,
        size: 8,
        idx: 60,
        data: 0xAA,
        memory_type: MEM_TYPE_NC,
        ..L1DPL2StoreReq::default()
    });
    let req = h.wait_mem_req(0x8400);
    h.mem_respond(req, 0x8400);
    h.ticks(2);
    // Ordered cacheable store hit creates a younger token.
    h.store(L1DPL2StoreReq {tid: 0, order: 0, barrier: false,
        phys_addr: 0x2000,
        size: 8,
        idx: 61,
        data: 0xBB,
        memory_type: MEM_TYPE_CACHEABLE,
        cbo_type: CBO_NONE,
        ..L1DPL2StoreReq::default()
    });
    h.ticks(3);
    assert!(h.store_resp_log.is_empty(), "store returns held by stall");
    h.store_resp_sink.borrow_mut().stall = false;
    h.ticks(4);
    let order: Vec<usize> = h.store_resp_log.iter().map(|r| r.idx).collect();
    assert_eq!(order, vec![60, 61],
        "older NC store return beats younger store token");
    cov.insert("store_nc_older_than_token");
    assert_eq!(cov.len(), 1);
}
