//! UVM-style verification of L1D maintenance-replica port
//! serialization (spec 3.8 backpressure/progress, 4.3
//! independent transfers): commands, snoops, drains, fills
//! and independent reads share one maintenance lookup per
//! tag bank per cycle, in contender arrival order. A loser
//! defers whole in its held slot and completes exactly once;
//! a command waiting for a drain yields the port to its
//! prerequisite; aging to `MaxDeferrals` losses bypasses an
//! ineligible queue head; the paired C2/C3 schedule is
//! unchanged under maintenance contention.
//!
//! Monitors are taps on the load/store response, paired
//! status/response, PL2 store, CacheCtrl ack, evict-notify
//! and snoop-ack channels with cycle stamps. RAM activity is
//! observed through the DUT probe counters
//! (`state_ram_perf`): the rig samples `tag_maint_reads`
//! every cycle, so one-lookup-per-cycle is checked on the
//! observed counter delta, not on stimulus labels. Coverage
//! bins sample only after the observed outcome is checked.
//!
//! Geometry: 16 sets x 2 ways, R=3, TAG_ROWS=8, Sbuffer 4.
//! The maintenance bank is the low set bit, so sets
//! 0/2/4/6 contend on bank 0 and set 1 is bank 1.

use std::collections::BTreeSet;

use nova::cl::l1dcache::{pure, L1DCacheCL, L1dRamPerf, SpecLookupSinkCL};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, EvictNotify, L1DPL2LoadReq,
    L1DPL2StoreReq, L1DPL2StoreResp, LoadDCacheResp, LoadToDCacheReq, PL2RefillPush,
    PairedLoadContinuation, PairedLoadPrologue, PairedLoadResp, PairedLoadStatus, SnoopInvAck,
    SnoopInvReq, StoreDCacheResp, StoreToDCacheReq, CACHE_LINE_ZERO, CBO_FLUSH, CBO_INVAL,
    CBO_NONE, MEM_TYPE_CACHEABLE,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim, TapReceiver};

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

const NUM_SETS: usize = 16;
const ASSOC: usize = 2;
const N_RD: usize = 3;
type Dut = L1DCacheCL<NUM_SETS, ASSOC, N_RD, 12, 4, 8>;

// Bank 0 lines (sets 0, 2, 4, 6) and one bank 1 line (set 1).
const A: u64 = 0x2000;
const B: u64 = 0x2080;
const C: u64 = 0x2100;
const D: u64 = 0x2180;
const P: u64 = 0x2040;

fn line_seed(line: u64, gen: u8) -> CacheLineBytes {
    let mut b = CACHE_LINE_ZERO;
    for i in 0..64 {
        b[i] = ((line >> 6) as u8)
            .wrapping_mul(37)
            .wrapping_add(i as u8)
            .wrapping_add(gen.wrapping_mul(101));
    }
    b
}
fn word(line: u64, gen: u8, off: usize) -> u64 {
    let b = line_seed(line, gen);
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}
fn set_of(line: u64) -> usize {
    pure::extract_index(line, NUM_SETS)
}

struct Rig {
    sim: Sim,
    cyc: u64,
    dut: CompHandle<Dut>,
    pl2_store_sink: CompHandle<Pl2StoreSink>,
    load_in: [Caller<LoadToDCacheReq, ()>; N_RD],
    store_in: Caller<StoreToDCacheReq, ()>,
    refill_in: Caller<PL2RefillPush, ()>,
    ctrl_in: Caller<CacheCtrlCmd, ()>,
    snoop_in: Caller<SnoopInvReq, ()>,
    prologue_in: Caller<PairedLoadPrologue, ()>,
    cont_in: Caller<PairedLoadContinuation, ()>,
    pl2_store_resp_in: Caller<L1DPL2StoreResp, ()>,
    load_resp_tap: TapReceiver<LoadDCacheResp, ()>,
    store_resp_tap: TapReceiver<StoreDCacheResp, ()>,
    status_tap: TapReceiver<PairedLoadStatus, ()>,
    paired_resp_tap: TapReceiver<PairedLoadResp, ()>,
    pl2_store_tap: TapReceiver<L1DPL2StoreReq, ()>,
    ack_tap: TapReceiver<CacheCtrlAck, ()>,
    evict_tap: TapReceiver<EvictNotify, ()>,
    snoop_ack_tap: TapReceiver<SnoopInvAck, ()>,
    load_resp_log: Vec<(u64, LoadDCacheResp)>,
    store_resp_log: Vec<(u64, StoreDCacheResp)>,
    status_log: Vec<(u64, PairedLoadStatus)>,
    paired_resp_log: Vec<(u64, PairedLoadResp)>,
    pl2_store_log: Vec<(u64, L1DPL2StoreReq)>,
    ack_log: Vec<(u64, CacheCtrlAck)>,
    evict_log: Vec<(u64, EvictNotify)>,
    snoop_ack_log: Vec<(u64, SnoopInvAck)>,
    /// Observed maintenance lookups per cycle, in order.
    maint_reads_per_cycle: Vec<u64>,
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
            bind(
                &mut d.lsq_dcache_store_resp,
                &s_store,
                StoreRespSink::recv_ref(),
            );
            bind(&mut d.l1d_pl2_load_req, &s_pl2l, Pl2LoadSink::recv_ref());
            bind(&mut d.l1d_pl2_store_req, &s_pl2s, Pl2StoreSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &s_ack, AckSink::recv_ref());
            bind(&mut d.evict_notify, &s_evict, EvictSink::recv_ref());
            bind(&mut d.snoop_inv_ack, &s_snoop_ack, SnoopAckSink::recv_ref());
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
        let load_resp_tap = sim.tap(&dut.borrow().lsq_dcache_load_resp.clone(), "lresp");
        let store_resp_tap = sim.tap(&dut.borrow().lsq_dcache_store_resp.clone(), "sresp");
        let status_tap = sim.tap(&dut.borrow().lsq_dcache_paired_status.clone(), "status");
        let paired_resp_tap = sim.tap(&dut.borrow().lsq_dcache_paired_load_resp.clone(), "presp");
        let pl2_store_tap = sim.tap(&dut.borrow().l1d_pl2_store_req.clone(), "pl2store");
        let ack_tap = sim.tap(&dut.borrow().cache_ctrl_ack.clone(), "ack");
        let evict_tap = sim.tap(&dut.borrow().evict_notify.clone(), "evict");
        let snoop_ack_tap = sim.tap(&dut.borrow().snoop_inv_ack.clone(), "snoopack");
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
        let load_in = [
            ext!(LoadToDCacheReq, lsq_dcache_load_pa_req_ref, 0),
            ext!(LoadToDCacheReq, lsq_dcache_load_pa_req_ref, 1),
            ext!(LoadToDCacheReq, lsq_dcache_load_pa_req_ref, 2),
        ];
        let store_in = ext!(StoreToDCacheReq, lsq_dcache_store_pa_req_ref);
        let refill_in = ext!(PL2RefillPush, pl2_refill_push_ref);
        let ctrl_in = ext!(CacheCtrlCmd, cache_ctrl_cmd_ref);
        let snoop_in = ext!(SnoopInvReq, snoop_inv_req_ref);
        let prologue_in = ext!(PairedLoadPrologue, lsq_dcache_paired_prologue_ref);
        let cont_in = ext!(PairedLoadContinuation, lsq_dcache_paired_continuation_ref);
        let pl2_store_resp_in = ext!(L1DPL2StoreResp, l1d_pl2_store_resp_ref);
        sim.elaborate().expect("elaborate maint-serial rig");
        Rig {
            sim,
            cyc: 0,
            dut,
            pl2_store_sink: s_pl2s,
            load_in,
            store_in,
            refill_in,
            ctrl_in,
            snoop_in,
            prologue_in,
            cont_in,
            pl2_store_resp_in,
            load_resp_tap,
            store_resp_tap,
            status_tap,
            paired_resp_tap,
            pl2_store_tap,
            ack_tap,
            evict_tap,
            snoop_ack_tap,
            load_resp_log: Vec::new(),
            store_resp_log: Vec::new(),
            status_log: Vec::new(),
            paired_resp_log: Vec::new(),
            pl2_store_log: Vec::new(),
            ack_log: Vec::new(),
            evict_log: Vec::new(),
            snoop_ack_log: Vec::new(),
            maint_reads_per_cycle: Vec::new(),
        }
    }
    fn collect(&mut self) {
        let c = self.cyc;
        for e in self.load_resp_tap.drain() {
            self.load_resp_log.push((c, e.args));
        }
        for e in self.store_resp_tap.drain() {
            self.store_resp_log.push((c, e.args));
        }
        for e in self.status_tap.drain() {
            self.status_log.push((c, e.args));
        }
        for e in self.paired_resp_tap.drain() {
            self.paired_resp_log.push((c, e.args));
        }
        for e in self.pl2_store_tap.drain() {
            self.pl2_store_log.push((c, e.args));
        }
        for e in self.ack_tap.drain() {
            self.ack_log.push((c, e.args));
        }
        for e in self.evict_tap.drain() {
            self.evict_log.push((c, e.args));
        }
        for e in self.snoop_ack_tap.drain() {
            self.snoop_ack_log.push((c, e.args));
        }
    }
    fn step<F: FnMut()>(&mut self, f: F) {
        let before = self.perf().tag_maint_reads;
        self.sim.tick_with(f);
        self.cyc += 1;
        self.collect();
        let delta = self.perf().tag_maint_reads - before;
        self.maint_reads_per_cycle.push(delta);
    }
    fn tick(&mut self) {
        self.step(|| {});
    }
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.tick();
        }
    }
    fn perf(&self) -> L1dRamPerf {
        self.dut.borrow().state_ram_perf.get()
    }
    fn max_maint_reads_since(&self, mark: usize) -> u64 {
        self.maint_reads_per_cycle[mark..]
            .iter()
            .copied()
            .max()
            .unwrap_or(0)
    }
    fn mark(&self) -> usize {
        self.maint_reads_per_cycle.len()
    }
    fn queue_counts(&self) -> [usize; 2] {
        let d = self.dut.borrow();
        [d.state_maint_q[0].count, d.state_maint_q[1].count]
    }
    fn refill(&mut self, line: u64, gen: u8) {
        let c = self.refill_in.clone();
        self.step(|| {
            c.call(PL2RefillPush {
                space: 0,
                line_addr: line,
                line_data: line_seed(line, gen),
            })
        });
        self.ticks(2);
    }
    fn load_req(addr: u64, idx: usize, lane: usize) -> LoadToDCacheReq {
        LoadToDCacheReq {
            lane,
            space: 0,
            paddr: addr,
            size: 8,
            idx,
            memory_type: MEM_TYPE_CACHEABLE,
            cflow_hint: idx,
            ..LoadToDCacheReq::default()
        }
    }
    fn load(&mut self, lane: usize, addr: u64, idx: usize) {
        let c = self.load_in[lane].clone();
        let req = Self::load_req(addr, idx, lane);
        self.step(|| c.call(req));
    }
    fn store_data(&mut self, addr: u64, idx: usize, data: u64) {
        let c = self.store_in.clone();
        self.step(|| {
            c.call(StoreToDCacheReq {
                space: 0,
                phys_addr: addr,
                size: 8,
                data,
                cbo_type: CBO_NONE,
                idx,
                memory_type: MEM_TYPE_CACHEABLE,
                ..StoreToDCacheReq::default()
            })
        });
    }
    fn ctrl(&mut self, op: u8, line: u64, tag: u16) {
        let c = self.ctrl_in.clone();
        self.step(|| {
            c.call(CacheCtrlCmd {
                space: 0,
                op,
                line_addr: line,
                tag,
            })
        });
    }
    fn maint_way(&self, line: u64) -> Option<usize> {
        let d = self.dut.borrow();
        let set = set_of(line);
        let tg = pure::extract_tag(line, 4);
        (0..ASSOC).find(|&w| {
            d.state_tag_valid[set][w]
                && d.state_tag_maint[pure::tag_bank(set)][pure::tag_row(set)][w] == tg
        })
    }
    fn wait_load_resp(&mut self, idx: usize) -> (u64, LoadDCacheResp) {
        for _ in 0..200 {
            if let Some(r) = self.load_resp_log.iter().find(|r| r.1.idx == idx) {
                return *r;
            }
            self.tick();
        }
        panic!("timeout load resp idx {idx}");
    }
    fn wait_ack(&mut self, tag: u16) -> u64 {
        for _ in 0..200 {
            if let Some(r) = self.ack_log.iter().find(|r| r.1.tag == tag) {
                return r.0;
            }
            self.tick();
        }
        panic!("timeout ctrl ack tag {tag}");
    }
    fn wait_snoop_ack(&mut self, id: u16) -> (u64, SnoopInvAck) {
        for _ in 0..200 {
            if let Some(r) = self.snoop_ack_log.iter().find(|r| r.1.snoop_id == id) {
                return *r;
            }
            self.tick();
        }
        panic!("timeout snoop ack id {id}");
    }
    fn prologue(&mut self, lane: usize, tid: usize, idx: usize, addr: u64) -> u64 {
        let c = self.prologue_in.clone();
        let at = self.cyc;
        self.step(|| {
            c.call(PairedLoadPrologue {
                lane,
                tid,
                order: 0,
                idx,
                is_frag1: false,
                cflow_hint: idx,
                vaddr: addr,
                size: 8,
                use_bank_map: false,
                bank_map: Default::default(),
            })
        });
        at
    }
    fn continuation(&mut self, lane: usize, tid: usize, idx: usize, addr: u64) {
        let c = self.cont_in.clone();
        self.step(|| {
            c.call(PairedLoadContinuation {
                space: 0,
                lane,
                tid,
                cflow_hint: idx,
                pa_valid: true,
                paddr: addr,
                memory_type: MEM_TYPE_CACHEABLE,
            })
        });
    }
    fn wait_status(&mut self, idx: usize) -> (u64, PairedLoadStatus) {
        for _ in 0..200 {
            if let Some(r) = self.status_log.iter().find(|r| r.1.cflow_hint == idx) {
                return *r;
            }
            self.tick();
        }
        panic!("timeout paired status idx {idx}");
    }
    fn wait_paired_resp(&mut self, idx: usize) -> (u64, PairedLoadResp) {
        for _ in 0..200 {
            if let Some(r) = self.paired_resp_log.iter().find(|r| r.1.cflow_hint == idx) {
                return *r;
            }
            self.tick();
        }
        panic!("timeout paired resp idx {idx}");
    }
}

/// Same-bank independent read and CacheCtrl INVAL in one
/// cycle serialize behind one maintenance lookup: the read
/// claims, the command defers whole (no ack, line still
/// resident that cycle), then completes exactly once with
/// the correct invalidation.
#[test]
fn same_bank_indep_and_ctrl_serialize_exactly_once() {
    let mut cov = BTreeSet::new();
    let mut h = Rig::new();
    h.ticks(2);
    h.refill(A, 0);
    h.refill(B, 0);
    let mark = h.mark();
    let p0 = h.perf();
    let lc = h.load_in[0].clone();
    let cc = h.ctrl_in.clone();
    let req = Rig::load_req(A, 10, 0);
    h.step(|| {
        lc.call(req);
        cc.call(CacheCtrlCmd {
            space: 0,
            op: CBO_INVAL,
            line_addr: B,
            tag: 0x21,
        });
    });
    assert!(
        h.ack_log.is_empty(),
        "command deferred: no ack in the contention cycle"
    );
    assert!(h.maint_way(B).is_some(), "deferred INVAL has no side effect yet");
    let (_, resp) = h.wait_load_resp(10);
    assert_eq!(resp.data, word(A, 0, 0), "independent read data correct");
    let ack_cyc = h.wait_ack(0x21);
    h.ticks(3);
    assert_eq!(
        h.load_resp_log.iter().filter(|r| r.1.idx == 10).count(),
        1,
        "read completes exactly once"
    );
    assert_eq!(
        h.ack_log.iter().filter(|r| r.1.tag == 0x21).count(),
        1,
        "command acks exactly once"
    );
    assert!(ack_cyc > 0);
    assert!(h.maint_way(B).is_none(), "INVAL applied after deferral");
    assert!(h.maint_way(A).is_some(), "unrelated line resident");
    assert_eq!(
        h.max_maint_reads_since(mark),
        1,
        "one maintenance lookup per cycle on the contended bank"
    );
    assert!(
        h.perf().maint_deferrals > p0.maint_deferrals,
        "the losing command counted a maintenance deferral"
    );
    assert_eq!(h.queue_counts(), [0, 0], "queue drains empty");
    cov.insert("same_bank_serialize");
    cov.insert("deferred_exactly_once");
    assert_eq!(cov.len(), 2);
}

/// Arrival order: a command deferred in cycle T keeps its
/// queue place against a younger independent read presented
/// in T+1, even though the read phase attempts the port
/// first. The ack precedes the younger read's response.
#[test]
fn arrival_order_deferred_ctrl_beats_new_indep() {
    let mut cov = BTreeSet::new();
    let mut h = Rig::new();
    h.ticks(2);
    h.refill(A, 0);
    h.refill(B, 0);
    let mark = h.mark();
    let lc = h.load_in[0].clone();
    let cc = h.ctrl_in.clone();
    let req = Rig::load_req(A, 20, 0);
    h.step(|| {
        lc.call(req);
        cc.call(CacheCtrlCmd {
            space: 0,
            op: CBO_INVAL,
            line_addr: B,
            tag: 0x22,
        });
    });
    // Younger read on another lane, same bank, next cycle.
    h.load(1, A, 21);
    let ack_cyc = h.wait_ack(0x22);
    let (resp_cyc, resp) = h.wait_load_resp(21);
    assert_eq!(resp.data, word(A, 0, 0));
    assert!(
        ack_cyc < resp_cyc,
        "older deferred command completes before younger read (ack {ack_cyc}, resp {resp_cyc})"
    );
    let (_, first) = h.wait_load_resp(20);
    assert_eq!(first.data, word(A, 0, 0));
    h.ticks(3);
    assert_eq!(h.ack_log.iter().filter(|r| r.1.tag == 0x22).count(), 1);
    assert_eq!(h.load_resp_log.iter().filter(|r| r.1.idx == 21).count(), 1);
    assert_eq!(h.max_maint_reads_since(mark), 1);
    assert_eq!(h.queue_counts(), [0, 0]);
    cov.insert("arrival_order_queue_head");
    assert_eq!(cov.len(), 1);
}

/// A FLUSH waiting for its Sbuffer drain yields the
/// maintenance port to the prerequisite drain: the drain
/// transfer precedes the ack even with a younger independent
/// read queued on the same bank, and every operation
/// completes exactly once.
#[test]
fn command_waiting_drain_yields_to_prerequisite() {
    let mut cov = BTreeSet::new();
    let mut h = Rig::new();
    h.ticks(2);
    h.refill(A, 0);
    h.refill(C, 0);
    h.pl2_store_sink.borrow_mut().stall = true;
    let mark = h.mark();
    h.store_data(A, 30, 0x1122_3344_5566_7788);
    // FLUSH queues ahead of the drain candidate (drain port
    // stalled), then a younger read queues behind it.
    h.ctrl(CBO_FLUSH, A, 0x23);
    h.load(0, C, 31);
    h.ticks(2);
    assert!(h.ack_log.is_empty(), "FLUSH waits for its drain");
    assert!(
        h.pl2_store_log
            .iter()
            .all(|r| r.1.phys_addr != A || r.1.line_mask == 0),
        "no drain transfer while stalled"
    );
    h.pl2_store_sink.borrow_mut().stall = false;
    let ack_cyc = h.wait_ack(0x23);
    let (resp_cyc, resp) = h.wait_load_resp(31);
    assert_eq!(resp.data, word(C, 0, 0));
    let drains: Vec<_> = h
        .pl2_store_log
        .iter()
        .filter(|r| r.1.phys_addr == A && r.1.line_mask != 0)
        .collect();
    assert_eq!(drains.len(), 1, "prerequisite drain exactly once");
    assert!(
        drains[0].0 < ack_cyc,
        "drain precedes FLUSH ack (drain {}, ack {ack_cyc})",
        drains[0].0
    );
    assert_eq!(
        u64::from_le_bytes(drains[0].1.line_data[0..8].try_into().unwrap()),
        0x1122_3344_5566_7788,
        "drain carries the buffered store bytes"
    );
    assert!(resp_cyc > drains[0].0);
    h.ticks(3);
    assert!(h.maint_way(A).is_none(), "FLUSH invalidated after drain");
    assert_eq!(h.ack_log.iter().filter(|r| r.1.tag == 0x23).count(), 1);
    assert_eq!(h.load_resp_log.iter().filter(|r| r.1.idx == 31).count(), 1);
    assert_eq!(h.max_maint_reads_since(mark), 1);
    assert_eq!(h.queue_counts(), [0, 0]);
    cov.insert("command_yields_to_drain");
    assert_eq!(cov.len(), 1);
}

/// Fill and snoop on the same bank serialize (fill claims,
/// snoop defers, ack reports departed exactly once), and a
/// fill suppressed by a same-line INVAL consumes without a
/// lookup even while the INVAL itself is deferred behind an
/// independent read, so the suppressed line never installs.
#[test]
fn fill_snoop_serialize_and_suppressed_fill_never_installs() {
    let mut cov = BTreeSet::new();
    let mut h = Rig::new();
    h.ticks(2);
    h.refill(A, 0);
    h.refill(B, 0);
    let mark = h.mark();
    let p0 = h.perf();
    let rc = h.refill_in.clone();
    let sc = h.snoop_in.clone();
    h.step(|| {
        rc.call(PL2RefillPush {
            space: 0,
            line_addr: C,
            line_data: line_seed(C, 0),
        });
        sc.call(SnoopInvReq {
            space: 0,
            line_addr: B,
            snoop_id: 7,
            event: true,
        });
    });
    let (_, sack) = h.wait_snoop_ack(7);
    assert!(sack.departed, "snoop removed the resident line");
    h.ticks(3);
    assert!(h.maint_way(C).is_some(), "fill published exactly once");
    assert!(h.maint_way(B).is_none(), "snoop invalidated after deferral");
    assert_eq!(
        h.snoop_ack_log.iter().filter(|r| r.1.snoop_id == 7).count(),
        1
    );
    assert_eq!(
        h.evict_log.iter().filter(|r| r.1.line_addr == B).count(),
        1,
        "one departure notice for the snooped line"
    );
    assert_eq!(h.perf().fill_publications - p0.fill_publications, 1);
    cov.insert("fill_snoop_serialize");

    // Suppressed fill + deferred suppressor.
    let p1 = h.perf();
    let rc = h.refill_in.clone();
    let cc = h.ctrl_in.clone();
    let lc = h.load_in[0].clone();
    let req = Rig::load_req(A, 40, 0);
    h.step(|| {
        rc.call(PL2RefillPush {
            space: 0,
            line_addr: D,
            line_data: line_seed(D, 0),
        });
        cc.call(CacheCtrlCmd {
            space: 0,
            op: CBO_INVAL,
            line_addr: D,
            tag: 0x24,
        });
        lc.call(req);
    });
    let (_, resp) = h.wait_load_resp(40);
    assert_eq!(resp.data, word(A, 0, 0));
    h.wait_ack(0x24);
    h.ticks(4);
    assert!(h.maint_way(D).is_none(), "suppressed line never installs");
    assert_eq!(
        h.perf().fill_publications,
        p1.fill_publications,
        "suppressed fill publishes nothing"
    );
    assert_eq!(h.ack_log.iter().filter(|r| r.1.tag == 0x24).count(), 1);
    assert_eq!(h.max_maint_reads_since(mark), 1);
    assert_eq!(h.queue_counts(), [0, 0]);
    cov.insert("suppressed_fill_no_install");
    assert_eq!(cov.len(), 2);
}

/// Drain and independent read on the same bank serialize:
/// the queued drain claims first once the PL2 store port
/// opens, the read defers whole and then returns correct
/// data exactly once.
#[test]
fn drain_and_indep_serialize() {
    let mut cov = BTreeSet::new();
    let mut h = Rig::new();
    h.ticks(2);
    h.refill(A, 0);
    h.refill(C, 0);
    h.pl2_store_sink.borrow_mut().stall = true;
    let mark = h.mark();
    h.store_data(A, 50, 0xdead_beef_cafe_f00d);
    h.tick(); // drain candidate queues behind the stalled port
    h.load(0, C, 51);
    h.ticks(2);
    assert!(
        h.load_resp_log.iter().all(|r| r.1.idx != 51),
        "read deferred behind queued drain"
    );
    h.pl2_store_sink.borrow_mut().stall = false;
    let (resp_cyc, resp) = h.wait_load_resp(51);
    assert_eq!(resp.data, word(C, 0, 0));
    let drains: Vec<_> = h
        .pl2_store_log
        .iter()
        .filter(|r| r.1.phys_addr == A && r.1.line_mask != 0)
        .collect();
    assert_eq!(drains.len(), 1, "drain exactly once");
    assert!(
        drains[0].0 < resp_cyc,
        "drain precedes deferred read response"
    );
    h.ticks(3);
    assert_eq!(h.load_resp_log.iter().filter(|r| r.1.idx == 51).count(), 1);
    assert_eq!(h.max_maint_reads_since(mark), 1);
    assert_eq!(h.queue_counts(), [0, 0]);
    cov.insert("drain_indep_serialize");
    assert_eq!(cov.len(), 1);
}

/// Paired status timing is unchanged under same-bank
/// maintenance contention on the other bank: the lane
/// replica path keeps its fixed schedule while an
/// independent read and a snoop serialize behind one
/// maintenance lookup per cycle.
#[test]
fn paired_status_timing_unchanged_under_maint_contention() {
    let mut cov = BTreeSet::new();
    let mut h = Rig::new();
    h.ticks(2);
    h.refill(P, 0);
    h.refill(A, 0);
    h.refill(B, 0);
    // Warmup paired access trains the way predictor, so the
    // baseline and contended accesses take the same path.
    h.prologue(1, 1, 59, P);
    h.continuation(1, 1, 59, P);
    h.wait_status(59);
    h.wait_paired_resp(59);
    h.ticks(3);
    // Baseline paired access, no contention.
    let t0 = h.prologue(1, 1, 60, P);
    h.continuation(1, 1, 60, P);
    let (status_cyc, status) = h.wait_status(60);
    assert!(status.hit);
    let base_status_lat = status_cyc - t0;
    let (resp_cyc, presp) = h.wait_paired_resp(60);
    assert_eq!(presp.data, word(P, 0, 0));
    let base_resp_lat = resp_cyc - t0;
    h.ticks(3);

    // Contended paired access: independent read + snoop on
    // bank 0 in the prologue cycle, another read in the
    // continuation cycle.
    let mark = h.mark();
    let p0 = h.perf();
    let lc = h.load_in[0].clone();
    let sc = h.snoop_in.clone();
    let pc = h.prologue_in.clone();
    let req = Rig::load_req(A, 61, 0);
    let t1 = h.cyc;
    h.step(|| {
        lc.call(req);
        sc.call(SnoopInvReq {
            space: 0,
            line_addr: B,
            snoop_id: 9,
            event: true,
        });
        pc.call(PairedLoadPrologue {
            lane: 1,
            tid: 1,
            order: 0,
            idx: 62,
            is_frag1: false,
            cflow_hint: 62,
            vaddr: P,
            size: 8,
            use_bank_map: false,
            bank_map: Default::default(),
        });
    });
    let lc2 = h.load_in[2].clone();
    let cc = h.cont_in.clone();
    h.step(|| {
        lc2.call(Rig::load_req(A, 63, 2));
        cc.call(PairedLoadContinuation {
            space: 0,
            lane: 1,
            tid: 1,
            cflow_hint: 62,
            pa_valid: true,
            paddr: P,
            memory_type: MEM_TYPE_CACHEABLE,
        });
    });
    let (status_cyc2, status2) = h.wait_status(62);
    assert!(status2.hit, "paired hit under contention");
    assert_eq!(
        status_cyc2 - t1,
        base_status_lat,
        "C3 status latency unchanged under maintenance contention"
    );
    let (resp_cyc2, presp2) = h.wait_paired_resp(62);
    assert_eq!(presp2.data, word(P, 0, 0));
    assert_eq!(
        resp_cyc2 - t1,
        base_resp_lat,
        "paired echo latency unchanged under maintenance contention"
    );
    let (_, sack) = h.wait_snoop_ack(9);
    assert!(sack.departed);
    let (_, r61) = h.wait_load_resp(61);
    assert_eq!(r61.data, word(A, 0, 0));
    let (_, r63) = h.wait_load_resp(63);
    assert_eq!(r63.data, word(A, 0, 0));
    h.ticks(3);
    assert_eq!(h.max_maint_reads_since(mark), 1);
    assert!(
        h.perf().maint_deferrals > p0.maint_deferrals,
        "contention actually deferred a maintenance user"
    );
    assert_eq!(h.queue_counts(), [0, 0]);
    cov.insert("paired_timing_unchanged");
    assert_eq!(cov.len(), 1);
}

/// Aging progress: an independent read queued behind a
/// store CBO whose PL2 port is stalled ages to
/// `MaxDeferrals` losses and bypasses the ineligible head,
/// completing while the stall persists. The CBO then
/// completes exactly once when the port opens; a stream of
/// further same-bank reads all complete exactly once.
#[test]
fn aging_bypass_and_stream_progress() {
    let mut cov = BTreeSet::new();
    let mut h = Rig::new();
    h.ticks(2);
    h.refill(A, 0);
    h.refill(B, 0);
    h.refill(C, 0);
    h.pl2_store_sink.borrow_mut().stall = true;
    let mark = h.mark();
    let p0 = h.perf();
    // Store CBO INVAL queues as head behind the stalled port.
    let sc = h.store_in.clone();
    h.step(|| {
        sc.call(StoreToDCacheReq {
            space: 0,
            phys_addr: B,
            size: 8,
            data: 0,
            cbo_type: CBO_INVAL,
            idx: 70,
            memory_type: MEM_TYPE_CACHEABLE,
            ..StoreToDCacheReq::default()
        })
    });
    let t_load = h.cyc;
    h.load(0, A, 71);
    let (resp_cyc, resp) = h.wait_load_resp(71);
    assert_eq!(resp.data, word(A, 0, 0));
    assert!(
        resp_cyc - t_load <= 16,
        "aged read bypasses ineligible head within bound ({} cycles)",
        resp_cyc - t_load
    );
    assert!(
        h.pl2_store_log.iter().all(|r| r.1.cbo_type != CBO_INVAL),
        "read completed while the CBO port was still stalled"
    );
    assert!(
        h.perf().maint_deferrals - p0.maint_deferrals >= 8,
        "read aged through MaxDeferrals maintenance losses"
    );
    cov.insert("aging_bypass_ineligible_head");

    // Stream of same-bank reads while the head is still
    // stalled: each ages and completes exactly once.
    let lines = [A, C, A, C, A, C];
    for (i, line) in lines.iter().enumerate() {
        h.load(i % N_RD, *line, 72 + i);
        let (_, r) = h.wait_load_resp(72 + i);
        assert_eq!(r.data, word(*line, 0, 0));
    }
    cov.insert("stream_progress");

    // Open the port: the CBO transfer issues exactly once
    // and its PL2 response completes the store exactly once.
    h.pl2_store_sink.borrow_mut().stall = false;
    for _ in 0..50 {
        if h.pl2_store_log.iter().any(|r| r.1.cbo_type == CBO_INVAL) {
            break;
        }
        h.tick();
    }
    assert_eq!(
        h.pl2_store_log
            .iter()
            .filter(|r| r.1.cbo_type == CBO_INVAL && r.1.phys_addr == B)
            .count(),
        1,
        "CBO maintenance transfer exactly once"
    );
    h.ticks(2);
    assert!(h.maint_way(B).is_none(), "INVAL applied after stall");
    let rc = h.pl2_store_resp_in.clone();
    h.step(|| {
        rc.call(L1DPL2StoreResp {
            tid: 0,
            idx: 70,
            is_frag1: false,
            fault: 0,
            exok: false,
            ..L1DPL2StoreResp::default()
        })
    });
    for _ in 0..50 {
        if h.store_resp_log.iter().any(|r| r.1.idx == 70) {
            break;
        }
        h.tick();
    }
    h.ticks(3);
    assert_eq!(
        h.store_resp_log.iter().filter(|r| r.1.idx == 70).count(),
        1,
        "store response exactly once"
    );
    for i in 0..lines.len() {
        assert_eq!(
            h.load_resp_log
                .iter()
                .filter(|r| r.1.idx == 72 + i)
                .count(),
            1
        );
    }
    assert_eq!(h.max_maint_reads_since(mark), 1);
    assert_eq!(h.queue_counts(), [0, 0]);
    cov.insert("cbo_exactly_once_after_stall");
    assert_eq!(cov.len(), 3);
}
