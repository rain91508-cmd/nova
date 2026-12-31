//! UVM-style verification of snoop departure notification.
//!
//! Contract: L1DCache spec 3.7 (each valid line that leaves by
//! replacement, invalidation or flush generates one departure
//! notice; two causes for the same removal share one notice;
//! first delivery opportunity is the cycle after removal) and
//! 3.10 (resident snoop ack waits for CacheCtrl to accept the
//! notice, `departed` exact, absent line queues no notice and
//! PL2 supplies the LSQ event through CacheCtrl), plus 1.6
//! `retry` on the independent load echo and 2.5/4.3 independent
//! load/store response transfer (no cross-channel head-of-line
//! blocking). Monitors are taps on the evict-notify and
//! snoop-ack channels with cycle stamps; coverage bins are
//! sampled per scenario and asserted closed.

use nova::cl::cache_ctrl::CacheCtrlCL;
use nova::cl::l1dcache::{L1DCacheCL, SpecLookupSinkCL};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, EvictNotify, L1DPL2LoadReq, L1DPL2LoadResp,
    L1DPL2StoreReq, LoadDCacheResp, LoadToDCacheReq, PL2RefillPush, PairedLoadContinuation,
    PairedLoadPrologue, PairedLoadResp, PairedLoadStatus,
    ReleaseAck, ReleaseEvent, SnoopInvAck, SnoopInvReq, StoreDCacheResp, StoreToDCacheReq,
    CACHE_LINE_ZERO, CBO_FLUSH, CBO_INVAL, CBO_NONE, MEM_TYPE_CACHEABLE, RELEASE_ID_NONE,
};
use ratchet::{
    bind, cl_component, cl_impl, Caller, CompHandle, Pending, PendingBatch, Sim, TapReceiver,
};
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
            pub fn recv(&mut self, msg: $msg) {
                self.q.push(msg);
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
sink!(SnoopAckSink, SnoopInvAck);
sink!(StatusSink, PairedLoadStatus);
sink!(PairedRespSink, PairedLoadResp);
sink!(CmdSink, CacheCtrlCmd);
sink!(ReleaseAckSink, ReleaseAck);

/// LSQ-side release sink for the CacheCtrl rig: records each
/// release event and returns the acceptance acknowledgment for
/// events that carry a snoop identity (PL2 spec 1.2).
#[cl_component]
struct ReleaseSink {
    #[state(default = [ReleaseEvent { space: 0, line_addr: 0, snoop_id: 0 }; 16])]
    pub items: [ReleaseEvent; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    q: PendingBatch<ReleaseEvent, 16>,
    #[pending]
    pending_ack: Pending<ReleaseAck>,
    #[state(default = None)]
    ack_hold: Option<ReleaseAck>,
    #[pending]
    next_pop: Pending<bool>,
    #[caller]
    pub release_ack_out: Caller<ReleaseAck, ()>,
}
impl ReleaseSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ReleaseSink {
    #[callee(rdy = !self.pending_ack.valid() && self.ack_hold.is_none())]
    pub fn recv(&mut self, ev: ReleaseEvent) {
        self.q.push(ev);
        if ev.snoop_id != RELEASE_ID_NONE {
            self.pending_ack.set(ReleaseAck {
                snoop_id: ev.snoop_id,
            });
        }
    }
    #[once]
    pub fn up_ack(&mut self) {
        if let Some(ack) = self.ack_hold {
            if self.release_ack_out.rdy() {
                self.release_ack_out.call(ack);
                self.next_pop.set(true);
            }
        }
    }
    #[commit]
    pub fn commit(&mut self) {
        for ev in self.q.drain() {
            if self.len < 16 {
                self.items[self.len] = ev;
                self.len += 1;
            }
        }
        if let Some(pop) = self.next_pop.try_consume() {
            if pop {
                self.ack_hold = None;
            }
        }
        if self.ack_hold.is_none() {
            if let Some(ack) = self.pending_ack.try_consume() {
                self.ack_hold = Some(ack);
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


/// Registered relay for the PL2-supplied release event (the
/// composed CPU reaches CacheCtrl through PL2/bridge edges;
/// a bare external caller has no ordering against L1D).
#[cl_component]
struct ReleaseRelay {
    #[state(default = None)]
    hold: Option<ReleaseEvent>,
    #[pending]
    q: PendingBatch<ReleaseEvent, 4>,
    #[pending]
    next_pop: Pending<bool>,
    #[caller]
    pub out: Caller<ReleaseEvent, ()>,
}
impl ReleaseRelay {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ReleaseRelay {
    #[callee(rdy = self.q.len() < 4)]
    pub fn recv(&mut self, m: ReleaseEvent) {
        self.q.push(m);
    }
    #[once]
    pub fn up_forward(&mut self) {
        if let Some(ev) = self.hold {
            if self.out.rdy() {
                self.out.call(ev);
                self.next_pop.set(true);
            }
        }
    }
    #[commit]
    pub fn commit(&mut self) {
        if let Some(pop) = self.next_pop.try_consume() {
            if pop {
                self.hold = None;
            }
        }
        for m in self.q.drain() {
            if self.hold.is_none() {
                self.hold = Some(m);
            }
        }
    }
}

// ================================================================ L1D rig
// 4 sets x 2 ways, R=2, response FIFO 8, Sbuffer 4.
type Dut = L1DCacheCL<4, 2, 2, 8, 4, 2>;

struct Rig {
    sim: Sim,
    cyc: u64,
    dut: CompHandle<Dut>,
    load_in: Caller<LoadToDCacheReq, ()>,
    store_in: Caller<StoreToDCacheReq, ()>,
    refill_in: Caller<PL2RefillPush, ()>,
    ctrl_in: Caller<CacheCtrlCmd, ()>,
    snoop_in: Caller<SnoopInvReq, ()>,
    prologue_in: Caller<PairedLoadPrologue, ()>,
    cont_in: Caller<PairedLoadContinuation, ()>,
    pl2_load_resp_in: Caller<L1DPL2LoadResp, ()>,
    load_resp_sink: CompHandle<LoadRespSink>,
    evict_sink: CompHandle<EvictSink>,
    store_resp_sink: CompHandle<StoreRespSink>,
    evict_tap: TapReceiver<EvictNotify, ()>,
    ack_tap: TapReceiver<SnoopInvAck, ()>,
    load_resp_tap: TapReceiver<LoadDCacheResp, ()>,
    store_resp_tap: TapReceiver<StoreDCacheResp, ()>,
    ctrl_ack_tap: TapReceiver<CacheCtrlAck, ()>,
    evict_log: Vec<(u64, EvictNotify)>,
    ack_log: Vec<(u64, SnoopInvAck)>,
    load_resp_log: Vec<LoadDCacheResp>,
    store_resp_log: Vec<StoreDCacheResp>,
    ctrl_ack_log: Vec<CacheCtrlAck>,
    load_resp_cycles: Vec<u64>,
    paired_resp_log: Vec<(u64, PairedLoadResp)>,
    paired_resp_tap: TapReceiver<PairedLoadResp, ()>,
}

impl Rig {
    fn new() -> Self {
        let mut sim = Sim::new();
        let dut = sim.add_named("l1d", Dut::construct());
        let s_load = sim.add_named("s_load", LoadRespSink::construct());
        let s_store = sim.add_named("s_store", StoreRespSink::construct());
        let s_pl2l = sim.add_named("s_pl2l", Pl2LoadSink::construct());
        let s_pl2s = sim.add_named("s_pl2s", Pl2StoreSink::construct());
        let s_ack = sim.add_named("s_ack", AckSink::construct());
        let s_evict = sim.add_named("s_evict", EvictSink::construct());
        let s_snoop_ack = sim.add_named("s_snoop_ack", SnoopAckSink::construct());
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
            bind(&mut d.snoop_inv_ack, &s_snoop_ack, SnoopAckSink::recv_ref());
            bind(&mut d.lsq_dcache_paired_status, &s_status, StatusSink::recv_ref());
            bind(&mut d.lsq_dcache_paired_load_resp, &s_presp, PairedRespSink::recv_ref());
            bind(&mut d.pl2_lookup, &spec_sink, SpecLookupSinkCL::pl2_lookup_in_ref());
            bind(&mut d.pl2_resolve, &spec_sink, SpecLookupSinkCL::pl2_resolve_in_ref());
        }
        let evict_tap = sim.tap(&dut.borrow().evict_notify.clone(), "evict");
        let ack_tap = sim.tap(&dut.borrow().snoop_inv_ack.clone(), "snoop_ack");
        let load_resp_tap = sim.tap(&dut.borrow().lsq_dcache_load_resp.clone(), "lresp");
        let store_resp_tap = sim.tap(&dut.borrow().lsq_dcache_store_resp.clone(), "sresp");
        let ctrl_ack_tap = sim.tap(&dut.borrow().cache_ctrl_ack.clone(), "ctrl_ack");
        let paired_resp_tap = sim.tap(&dut.borrow().lsq_dcache_paired_load_resp.clone(), "presp");
        macro_rules! ext {
            ($req:ty, $callee:ident) => {{
                let mut caller = Caller::<$req, ()>::unbound();
                bind(&mut caller, &dut, Dut::$callee());
                sim.declare_external(&caller);
                caller
            }};
            ($req:ty, $callee:ident, $idx:expr) => {{
                let mut caller = Caller::<$req, ()>::unbound();
                bind(&mut caller, &dut, Dut::$callee($idx));
                sim.declare_external(&caller);
                caller
            }};
        }
        let load_in = ext!(LoadToDCacheReq, lsq_dcache_load_pa_req_ref, 0);
        let store_in = ext!(StoreToDCacheReq, lsq_dcache_store_pa_req_ref);
        let refill_in = ext!(PL2RefillPush, pl2_refill_push_ref);
        let ctrl_in = ext!(CacheCtrlCmd, cache_ctrl_cmd_ref);
        let snoop_in = ext!(SnoopInvReq, snoop_inv_req_ref);
        let prologue_in = ext!(PairedLoadPrologue, lsq_dcache_paired_prologue_ref);
        let cont_in = ext!(PairedLoadContinuation, lsq_dcache_paired_continuation_ref);
        let pl2_load_resp_in = ext!(L1DPL2LoadResp, l1d_pl2_load_resp_ref);
        sim.elaborate().expect("elaborate snoop-evict rig");
        Rig {
            sim,
            cyc: 0,
            dut,
            load_in,
            store_in,
            refill_in,
            ctrl_in,
            snoop_in,
            prologue_in,
            cont_in,
            pl2_load_resp_in,
            load_resp_sink: s_load,
            evict_sink: s_evict,
            store_resp_sink: s_store,
            evict_tap,
            ack_tap,
            load_resp_tap,
            store_resp_tap,
            ctrl_ack_tap,
            evict_log: Vec::new(),
            ack_log: Vec::new(),
            load_resp_log: Vec::new(),
            store_resp_log: Vec::new(),
            ctrl_ack_log: Vec::new(),
            load_resp_cycles: Vec::new(),
            paired_resp_log: Vec::new(),
            paired_resp_tap,
        }
    }
    fn collect(&mut self) {
        let c = self.cyc;
        for e in self.evict_tap.drain() {
            self.evict_log.push((c, e.args));
        }
        for e in self.ack_tap.drain() {
            self.ack_log.push((c, e.args));
        }
        for e in self.load_resp_tap.drain() {
            self.load_resp_log.push(e.args);
            self.load_resp_cycles.push(c);
        }
        for e in self.paired_resp_tap.drain() {
            self.paired_resp_log.push((c, e.args));
        }
        for e in self.store_resp_tap.drain() {
            self.store_resp_log.push(e.args);
        }
        for e in self.ctrl_ack_tap.drain() {
            self.ctrl_ack_log.push(e.args);
        }
    }
    fn tick(&mut self) {
        self.sim.tick();
        self.cyc += 1;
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
        self.cyc += 1;
        self.collect();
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
    fn snoop_event(&mut self, line: u64, id: u16, event: bool) {
        let c = self.snoop_in.clone();
        self.tick_call(
            &c,
            SnoopInvReq {
                space: 0,
                line_addr: line,
                snoop_id: id,
                event,
            },
        );
    }
    fn snoop(&mut self, line: u64, id: u16) {
        let c = self.snoop_in.clone();
        self.tick_call(
            &c,
            SnoopInvReq {
                space: 0,
                line_addr: line,
                snoop_id: id,
                event: true,
            },
        );
    }
    fn load(&mut self, addr: u64, idx: usize) {
        let c = self.load_in.clone();
        self.tick_call(
            &c,
            LoadToDCacheReq {
                space: 0,
                paddr: addr,
                size: 8,
                idx,
                memory_type: MEM_TYPE_CACHEABLE,
                cflow_hint: idx,
                ..LoadToDCacheReq::default()
            },
        );
    }
    fn wait_ack(&mut self, id: u16) -> (u64, SnoopInvAck) {
        for _ in 0..100 {
            if let Some(a) = self.ack_log.iter().find(|a| a.1.snoop_id == id) {
                return *a;
            }
            self.tick();
        }
        panic!("timeout snoop ack {id}");
    }
    fn evicts_for(&self, line: u64) -> Vec<u64> {
        self.evict_log
            .iter()
            .filter(|e| e.1.line_addr == line)
            .map(|e| e.0)
            .collect()
    }
}

/// Resident snoop: one departure notice, ack only after
/// CacheCtrl accepts it, even under evict backpressure; a
/// second snoop of the now-absent line acks `departed = 0`
/// with no second notice.
#[test]
fn resident_snoop_notice_before_ack_under_backpressure() {
    let mut cov = BTreeSet::new();
    let mut h = Rig::new();
    h.ticks(2);
    h.refill(0x2000);
    h.evict_sink.borrow_mut().stall = true;
    h.snoop(0x2000, 7);
    h.ticks(8);
    assert!(h.evict_log.is_empty(), "notice held by stalled sink");
    assert!(h.ack_log.is_empty(), "ack waits for notice acceptance (3.10)");
    assert!(h.dut.borrow().peek_line(0x2000).is_none(), "line invalidated");
    cov.insert("ack_waits_notice");
    h.evict_sink.borrow_mut().stall = false;
    let (ack_cyc, ack) = h.wait_ack(7);
    assert!(ack.departed, "departed exact for resident line");
    let notices = h.evicts_for(0x2000);
    assert_eq!(notices.len(), 1, "exactly one departure notice");
    assert!(notices[0] < ack_cyc, "notice transfers before ack");
    cov.insert("notice_before_ack");
    h.ticks(6);
    assert_eq!(h.evicts_for(0x2000).len(), 1, "no duplicate notice");
    assert_eq!(h.ack_log.len(), 1, "exactly one ack");
    // Absent now: ack ungated, no notice.
    h.snoop(0x2000, 8);
    let (_, ack2) = h.wait_ack(8);
    assert!(!ack2.departed, "departed clear for absent line");
    h.ticks(6);
    assert_eq!(h.evicts_for(0x2000).len(), 1, "absent snoop queues no notice");
    cov.insert("absent_no_notice");
    assert_eq!(cov.len(), 3);
}

/// Absent snoop ack is not gated by the evict channel at all:
/// it completes while the evict sink is stalled and queues no
/// notice (PL2 supplies the LSQ event through CacheCtrl).
#[test]
fn absent_snoop_ack_ungated_no_notice() {
    let mut h = Rig::new();
    h.ticks(2);
    h.evict_sink.borrow_mut().stall = true;
    h.snoop(0x2400, 3);
    let (_, ack) = h.wait_ack(3);
    assert!(!ack.departed);
    h.evict_sink.borrow_mut().stall = false;
    h.ticks(8);
    assert!(h.evict_log.is_empty(), "absent line causes no departure (3.7)");
    assert_eq!(h.ack_log.len(), 1);
}

/// Two causes, one removal, one notice: a same-cycle CacheCtrl
/// INVAL and snoop naming the resident line serialize to a
/// single departure notice and a single `departed` ack; the
/// held command then completes against the absent line with
/// no second notice.
#[test]
fn same_cycle_inval_and_snoop_one_notice() {
    let mut cov = BTreeSet::new();
    let mut h = Rig::new();
    h.ticks(2);
    h.refill(0x2000);
    let cc = h.ctrl_in.clone();
    let sn = h.snoop_in.clone();
    h.sim.tick_with(|| {
        cc.call(CacheCtrlCmd {
            space: 0,
            op: CBO_INVAL,
            line_addr: 0x2000,
            tag: 0x21,
        });
        sn.call(SnoopInvReq {
            space: 0,
            line_addr: 0x2000,
            snoop_id: 9,
            event: true,
        });
    });
    h.cyc += 1;
    h.collect();
    let (_, ack) = h.wait_ack(9);
    assert!(ack.departed, "snoop removed the resident line");
    for _ in 0..100 {
        if !h.ctrl_ack_log.is_empty() {
            break;
        }
        h.tick();
    }
    assert_eq!(h.ctrl_ack_log.len(), 1, "command ack exactly once");
    assert_eq!(h.ctrl_ack_log[0].tag, 0x21);
    h.ticks(8);
    assert_eq!(h.evicts_for(0x2000).len(), 1, "two causes share one notice (3.7)");
    assert!(h.dut.borrow().peek_line(0x2000).is_none());
    cov.insert("inval_snoop_dedup");
    assert_eq!(cov.len(), 1);
}

/// Two causes in the staging cycle itself: a refill replacing
/// the snoop line stages the departure notice in Phase A and
/// the snoop shares that staged notice instead of queueing a
/// second one.
#[test]
fn refill_replacement_and_snoop_share_notice() {
    let mut h = Rig::new();
    h.ticks(2);
    // Same set (index 0): A then B fill both ways; a hit on A
    // makes B the replacement victim.
    h.refill(0x2000);
    h.refill(0x2100);
    h.load(0x2000, 1);
    h.ticks(4);
    assert_eq!(h.load_resp_log.len(), 1, "hit load completes");
    let rf = h.refill_in.clone();
    let sn = h.snoop_in.clone();
    h.sim.tick_with(|| {
        rf.call(PL2RefillPush {
            space: 0,
            line_addr: 0x2200,
            line_data: line_seed(0x2200),
        });
        sn.call(SnoopInvReq {
            space: 0,
            line_addr: 0x2100,
            snoop_id: 11,
            event: true,
        });
    });
    h.cyc += 1;
    h.collect();
    let (ack_cyc, ack) = h.wait_ack(11);
    assert!(ack.departed, "the shared removal is a departure");
    h.ticks(8);
    let notices = h.evicts_for(0x2100);
    assert_eq!(notices.len(), 1, "refill + snoop share one notice");
    assert!(notices[0] < ack_cyc, "ack after shared notice");
    assert!(h.dut.borrow().peek_line(0x2100).is_none(), "snoop line gone");
    assert!(h.dut.borrow().peek_line(0x2200).is_some(), "refill installed");
    assert!(h.dut.borrow().peek_line(0x2000).is_some(), "other way kept");
}

/// Notice-queue capacity backpressures snoop completion: with
/// the evict queue full behind a stalled sink, the resident
/// invalidation itself defers (line stays resident, no ack);
/// once the queue drains the snoop completes with its notice
/// ahead of the ack. No notice is dropped.
#[test]
fn evict_queue_full_defers_snoop_completion() {
    let mut cov = BTreeSet::new();
    let mut h = Rig::new();
    h.ticks(2);
    h.evict_sink.borrow_mut().stall = true;
    // Same set: two fills, then four replacements queue four
    // departure notices (queue depth) behind the stall.
    for line in [0x2000u64, 0x2100, 0x2200, 0x2300, 0x2400, 0x2500] {
        h.refill(line);
    }
    h.ticks(4);
    assert!(h.evict_log.is_empty(), "notices held by stalled sink");
    // 0x2500 is resident (youngest fill of the set).
    assert!(h.dut.borrow().peek_line(0x2500).is_some());
    h.snoop(0x2500, 13);
    h.ticks(10);
    assert!(h.ack_log.is_empty(), "no ack while notice cannot queue");
    assert!(
        h.dut.borrow().peek_line(0x2500).is_some(),
        "invalidation defers rather than dropping the notice"
    );
    cov.insert("queue_full_defers");
    h.evict_sink.borrow_mut().stall = false;
    let (ack_cyc, ack) = h.wait_ack(13);
    assert!(ack.departed);
    h.ticks(8);
    assert_eq!(h.evict_log.len(), 5, "four replacement notices + snoop notice");
    let notices = h.evicts_for(0x2500);
    assert_eq!(notices.len(), 1, "snoop notice exactly once");
    assert!(notices[0] < ack_cyc, "ack after its notice");
    assert!(h.dut.borrow().peek_line(0x2500).is_none());
    cov.insert("completes_after_drain");
    assert_eq!(cov.len(), 2);
}

/// Spec 2.5/4.3: a store response retained by a stalled store
/// sink does not head-of-line block a later load response, and
/// the independent load echo carries `retry = 0` (1.6; the
/// independent path retries locally, 3.10).
#[test]
fn store_response_stall_does_not_block_load_response() {
    let mut h = Rig::new();
    h.ticks(2);
    h.refill(0x2000);
    h.store_resp_sink.borrow_mut().stall = true;
    let st = h.store_in.clone();
    h.tick_call(
        &st,
        StoreToDCacheReq {
            space: 0,
            phys_addr: 0x2000,
            size: 4,
            data: 0x77,
            cbo_type: CBO_NONE,
            idx: 5,
            memory_type: MEM_TYPE_CACHEABLE,
            ..StoreToDCacheReq::default()
        },
    );
    h.ticks(4);
    assert!(h.store_resp_log.is_empty(), "store resp held by stall");
    h.load(0x2000, 6);
    for _ in 0..50 {
        if !h.load_resp_log.is_empty() {
            break;
        }
        h.tick();
    }
    assert_eq!(h.load_resp_log.len(), 1, "load resp passes retained store resp");
    assert_eq!(h.load_resp_log[0].idx, 6);
    assert!(!h.load_resp_log[0].retry, "independent echo clears retry");
    assert!(h.store_resp_log.is_empty(), "store resp still retained");
    h.store_resp_sink.borrow_mut().stall = false;
    h.ticks(6);
    assert_eq!(h.store_resp_log.len(), 1, "store resp delivered after stall");
    assert_eq!(h.store_resp_log[0].idx, 5);
}

/// Composed CacheCtrl exactly-once: a resident snoop produces
/// exactly one LSQ release event (the departure notice
/// carrying the snoop identity); an absent snoop produces none from L1D and the
/// PL2-supplied release event is the single event, with its
/// acceptance acknowledgment returned.
#[test]
fn cachectrl_exactly_one_release_event() {
    type Cc = CacheCtrlCL<8, 64>;
    let mut sim = Sim::new();
    let dut = sim.add_named("l1d", Dut::construct());
    let cc = sim.add_named("cctrl", Cc::construct());
    let s_load = sim.add_named("s_load", LoadRespSink::construct());
    let s_store = sim.add_named("s_store", StoreRespSink::construct());
    let s_pl2l = sim.add_named("s_pl2l", Pl2LoadSink::construct());
    let s_pl2s = sim.add_named("s_pl2s", Pl2StoreSink::construct());
    let s_snoop_ack = sim.add_named("s_snoop_ack", SnoopAckSink::construct());
    let s_status = sim.add_named("s_status", StatusSink::construct());
    let s_presp = sim.add_named("s_presp", PairedRespSink::construct());
    let s_cmd = sim.add_named("s_cmd", CmdSink::construct());
    let s_cc_ack = sim.add_named("s_cc_ack", AckSink::construct());
    let s_rel_ack = sim.add_named("s_rel_ack", ReleaseAckSink::construct());
    let release_sink = sim.add_named("release_sink", ReleaseSink::construct());
    let release_relay = sim.add_named("release_relay", ReleaseRelay::construct());
    bind(&mut release_relay.borrow_mut().out, &cc, Cc::release_event_ref());
    let spec_sink = sim.add_named("spec_sink", SpecLookupSinkCL::construct());
    {
        let mut d = dut.borrow_mut();
        bind(&mut d.lsq_dcache_load_resp, &s_load, LoadRespSink::recv_ref());
        bind(&mut d.lsq_dcache_store_resp, &s_store, StoreRespSink::recv_ref());
        bind(&mut d.l1d_pl2_load_req, &s_pl2l, Pl2LoadSink::recv_ref());
        bind(&mut d.l1d_pl2_store_req, &s_pl2s, Pl2StoreSink::recv_ref());
        bind(&mut d.cache_ctrl_ack, &cc, Cc::cache_ctrl_ack_l1d_ref());
        bind(&mut d.evict_notify, &cc, Cc::evict_notify_ref());
        bind(&mut d.snoop_inv_ack, &s_snoop_ack, SnoopAckSink::recv_ref());
        bind(&mut d.lsq_dcache_paired_status, &s_status, StatusSink::recv_ref());
        bind(&mut d.lsq_dcache_paired_load_resp, &s_presp, PairedRespSink::recv_ref());
        bind(&mut d.pl2_lookup, &spec_sink, SpecLookupSinkCL::pl2_lookup_in_ref());
        bind(&mut d.pl2_resolve, &spec_sink, SpecLookupSinkCL::pl2_resolve_in_ref());
    }
    {
        let mut c = cc.borrow_mut();
        bind(&mut c.release, &release_sink, ReleaseSink::recv_ref());
        bind(&mut c.cache_ctrl_cmd_l1d, &dut, Dut::cache_ctrl_cmd_ref());
        bind(&mut c.cache_ctrl_cmd_pl2, &s_cmd, CmdSink::recv_ref());
        bind(&mut c.cache_ctrl_ack, &s_cc_ack, AckSink::recv_ref());
        bind(&mut c.release_ack_out, &s_rel_ack, ReleaseAckSink::recv_ref());
    }
    bind(
        &mut release_sink.borrow_mut().release_ack_out,
        &cc,
        Cc::release_ack_in_ref(),
    );
    let ack_tap = sim.tap(&dut.borrow().snoop_inv_ack.clone(), "snoop_ack");
    macro_rules! ext_dut {
        ($req:ty, $callee:ident) => {{
            let mut caller = Caller::<$req, ()>::unbound();
            bind(&mut caller, &dut, Dut::$callee());
            sim.declare_external(&caller);
            caller
        }};
    }
    let refill_in = ext_dut!(PL2RefillPush, pl2_refill_push_ref);
    let snoop_in = ext_dut!(SnoopInvReq, snoop_inv_req_ref);
    let mut release_in = Caller::<ReleaseEvent, ()>::unbound();
    bind(&mut release_in, &release_relay, ReleaseRelay::recv_ref());
    sim.declare_external(&release_in);
    // Serialize the two CacheCtrl release producers: L1D
    // departure notice before the PL2-supplied release event,
    // so each ready test counts the other's pending slot.
    sim.order_before(dut.id(), "up_process", release_relay.id(), "up_forward");
    sim.elaborate().expect("elaborate CacheCtrl rig");

    let mut acks: Vec<SnoopInvAck> = Vec::new();
    let tick = |sim: &mut Sim, acks: &mut Vec<SnoopInvAck>| {
        sim.tick();
        for e in ack_tap.drain() {
            acks.push(e.args);
        }
    };
    for _ in 0..2 {
        tick(&mut sim, &mut acks);
    }
    sim.tick_with(|| {
        refill_in.call(PL2RefillPush {
            space: 0,
            line_addr: 0x2000,
            line_data: line_seed(0x2000),
        })
    });
    for _ in 0..3 {
        tick(&mut sim, &mut acks);
    }
    // Resident snoop: departure notice is the one release event.
    sim.tick_with(|| {
        snoop_in.call(SnoopInvReq {
            space: 0,
            line_addr: 0x2000,
            snoop_id: 21,
            event: true,
        })
    });
    for _ in 0..30 {
        tick(&mut sim, &mut acks);
    }
    assert_eq!(acks.len(), 1);
    assert!(acks[0].departed);
    assert_eq!(release_sink.borrow().len, 1, "exactly one LSQ release event");
    assert_eq!(release_sink.borrow().items[0].line_addr, 0x2000);
    assert_eq!(
        release_sink.borrow().items[0].snoop_id, 21,
        "resident event is the departure notice carrying the snoop identity"
    );
    assert_eq!(s_rel_ack.borrow().len, 1, "LSQ acceptance ack returns to PL2");
    // Absent snoop + PL2-supplied event: still exactly one, and
    // its acceptance acknowledgment returns toward PL2.
    sim.tick_with(|| {
        snoop_in.call(SnoopInvReq {
            space: 0,
            line_addr: 0x2400,
            snoop_id: 22,
            event: true,
        })
    });
    for _ in 0..10 {
        tick(&mut sim, &mut acks);
    }
    assert_eq!(acks.len(), 2);
    assert!(!acks[1].departed, "absent line ack");
    assert_eq!(release_sink.borrow().len, 1, "L1D supplies no absent event");
    sim.tick_with(|| {
        release_in.call(ReleaseEvent {
            space: 0,
            line_addr: 0x2400,
            snoop_id: 22,
        })
    });
    for _ in 0..30 {
        tick(&mut sim, &mut acks);
    }
    assert_eq!(release_sink.borrow().len, 2, "PL2 event is the single absent event");
    assert_eq!(release_sink.borrow().items[1].line_addr, 0x2400);
    assert_eq!(release_sink.borrow().items[1].snoop_id, 22);
    assert_eq!(s_rel_ack.borrow().len, 2, "release acceptance ack returned");
    let _ = CBO_FLUSH;
}

/// Downgrade departure (`event = 0`): the notice carries the
/// plain no-acknowledgment identity, so no LSQ acceptance
/// acknowledgment is owed to PL2 for it; the snoop ack still
/// waits for CacheCtrl to accept the notice and `departed`
/// stays exact.
#[test]
fn downgrade_departure_stamps_plain_identity() {
    let mut h = Rig::new();
    h.ticks(2);
    h.refill(0x2000);
    h.evict_sink.borrow_mut().stall = true;
    h.snoop_event(0x2000, 31, false);
    h.ticks(8);
    assert!(h.ack_log.is_empty(), "ack waits for notice acceptance");
    h.evict_sink.borrow_mut().stall = false;
    let (ack_cyc, ack) = h.wait_ack(31);
    assert!(ack.departed);
    assert_eq!(h.evict_log.len(), 1);
    assert_eq!(h.evict_log[0].1.line_addr, 0x2000);
    assert_eq!(
        h.evict_log[0].1.snoop_id, RELEASE_ID_NONE,
        "downgrade notice owes no acceptance acknowledgment"
    );
    assert!(h.evict_log[0].0 < ack_cyc);
}

/// Shared load-response width (spec 1.6): paired presentations
/// plus independent FIFO emissions transfer at most R=2 load
/// results in one cycle. One paired fast return plus two
/// queued independent results: one independent result shares
/// the paired cycle, the second waits one cycle.
#[test]
fn paired_and_independent_load_resp_share_width_r() {
    let mut h = Rig::new();
    h.ticks(2);
    h.refill(0x2000);
    h.refill(0x2040);
    // Warm the paired predictor so the measured demand takes
    // the reserved fast return.
    let pro = h.prologue_in.clone();
    h.tick_call(
        &pro,
        PairedLoadPrologue {
            lane: 0, tid: 0, order: 0, idx: 19, is_frag1: false, cflow_hint: 19,
            vaddr: 0x2000, size: 8, use_bank_map: false,
            bank_map: [Default::default(); 16],
        },
    );
    let cont = h.cont_in.clone();
    h.tick_call(
        &cont,
        PairedLoadContinuation {
            space: 0,
            lane: 0, tid: 0, cflow_hint: 19, pa_valid: true,
            paddr: 0x2000, memory_type: MEM_TYPE_CACHEABLE,
        },
    );
    h.ticks(8);
    assert_eq!(h.paired_resp_log.len(), 1, "warmup paired return");
    h.paired_resp_log.clear();
    h.load_resp_sink.borrow_mut().stall = true;
    h.load(0x2000, 10);
    h.load(0x2040, 11);
    h.ticks(4);
    assert!(h.load_resp_log.is_empty(), "independent results queued");
    let pro = h.prologue_in.clone();
    h.tick_call(
        &pro,
        PairedLoadPrologue {
            lane: 0, tid: 0, order: 0, idx: 20, is_frag1: false, cflow_hint: 20,
            vaddr: 0x2000, size: 8, use_bank_map: false,
            bank_map: [Default::default(); 16],
        },
    );
    let cont = h.cont_in.clone();
    h.tick_call(
        &cont,
        PairedLoadContinuation {
            space: 0,
            lane: 0, tid: 0, cflow_hint: 20, pa_valid: true,
            paddr: 0x2000, memory_type: MEM_TYPE_CACHEABLE,
        },
    );
    h.ticks(2);
    h.load_resp_sink.borrow_mut().stall = false;
    let unstall_cyc = h.cyc;
    h.tick();
    assert_eq!(
        h.paired_resp_log.len(), 1,
        "paired fast return present: {:?}",
        h.paired_resp_log.iter().map(|p| (p.0, p.1.idx)).collect::<Vec<_>>()
    );
    assert_eq!(h.paired_resp_log[0].0, unstall_cyc + 1, "paired return in unstall cycle");
    assert_eq!(
        h.load_resp_log.len(), 1,
        "shared width R: one independent result shares the paired cycle"
    );
    assert_eq!(h.load_resp_cycles[0], unstall_cyc + 1);
    h.tick();
    assert_eq!(h.load_resp_log.len(), 2, "second independent result next cycle");
    assert_eq!(h.load_resp_cycles[1], unstall_cyc + 2);
}

/// PL2 load-response intake width R (spec 1.10): two responses
/// in one cycle are both accepted and relayed in order.
#[test]
fn pl2_load_resp_intake_width_r() {
    let mut h = Rig::new();
    h.ticks(2);
    let inp = h.pl2_load_resp_in.clone();
    h.sim.tick_with(|| {
        for (idx, data) in [(30usize, 0xaaaa_u64), (31, 0xbbbb)] {
            inp.call(L1DPL2LoadResp {
                space: 0,
                tid: 0,
                idx,
                is_frag1: false,
                data,
                fault: 0,
                cflow_hint: idx,
                phys_addr: 0x3000,
                size: 8,
                beat_data: [0; 16],
                bank_map: [Default::default(); 16],
                use_bank_map: false,
                exok: false,
            });
        }
    });
    h.cyc += 1;
    h.collect();
    h.ticks(6);
    assert_eq!(h.load_resp_log.len(), 2, "both PL2 responses relayed");
    assert_eq!(h.load_resp_log[0].idx, 30);
    assert_eq!(h.load_resp_log[0].data, 0xaaaa);
    assert_eq!(h.load_resp_log[1].idx, 31);
    assert_eq!(h.load_resp_log[1].data, 0xbbbb);
}

/// Independent store storage (spec 2.5): a stalled load
/// channel with queued results does not block a store result.
#[test]
fn load_stall_does_not_block_store_response() {
    let mut h = Rig::new();
    h.ticks(2);
    h.refill(0x2000);
    h.load_resp_sink.borrow_mut().stall = true;
    h.load(0x2000, 40);
    h.ticks(3);
    let c = h.store_in.clone();
    h.tick_call(
        &c,
        StoreToDCacheReq {
            space: 0,
            phys_addr: 0x2000,
            size: 8,
            data: 0x1234,
            idx: 41,
            cbo_type: CBO_NONE,
            memory_type: MEM_TYPE_CACHEABLE,
            ..StoreToDCacheReq::default()
        },
    );
    h.ticks(4);
    assert!(h.load_resp_log.is_empty(), "load result still stalled");
    assert_eq!(h.store_resp_log.len(), 1, "store result transfers");
    assert_eq!(h.store_resp_log[0].idx, 41);
}
