//! UVM-style seeded concurrent random contention + fairness
//! verification of the L1D block (spec 2.1 RAM organization,
//! 2.7 intake/arbitration, 3.1/3.3 load forms, 3.4 refill,
//! 3.6 maintenance, 3.9 store buffer, 3.10 snoop, 4.2 paired
//! status slot). Block level only: the DUT is driven at its
//! own ports, no core/LSQ model is instantiated.
//!
//! Method: a deterministic xorshift sequencer generates, per
//! seed, (a) a same-bank saturation burst (all lanes queued
//! on one data bank) and (b) a mixed phase in which
//! independent loads on all lanes, paired prologue/
//! continuation demands, stores, refill pushes and
//! maintenance/snoop operations on dedicated lines are
//! presented concurrently, one attempt per port per cycle,
//! retrying on ready-low (backpressure is counted, never
//! dropped). Monitors are taps on every output channel with
//! cycle stamps. The scoreboard holds a byte model of every
//! resident line: a load's expected data is snapshotted from
//! the model at issue, and the sequencer never issues a
//! store/refill/maintenance operation to a line with a load
//! in flight (nor a load to a line with a store/refill in
//! flight), so every expected value is unambiguous. Stores
//! update the model on their response; refills update it
//! two cycles after acceptance (publication). Every
//! operation carries a unique identity and is checked for
//! exactly-once completion, zero fault and data integrity;
//! unexpected identities fail. Fairness is measured, not
//! assumed: per-lane completions, prefix skew of the
//! completion order, and per-lane max/mean issue-to-response
//! latency are bounded. RAM conflict/deferral probe counters
//! (`state_ram_perf`) and the data 1RW violation counter are
//! checked at the end of each seed. Coverage bins are
//! sampled only from monitor-observed transfers/counters
//! and asserted closed in aggregate over all seeds.
//!
//! Geometry: 16 sets x 2 ways, R=3 lanes (as in
//! dcache_struct_l1dram_uvm). Pool lines fill both ways of
//! sets 0..8; maintenance lines occupy sets 8..12 and refill
//! scratch lines sets 12..16, so no operation evicts a pool
//! line and every load is a resident hit (zero PL2 load
//! demand is asserted). Bank = way*4 + sector, so way-0
//! sector-0 lines of different sets share one data bank.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

use nova::cl::l1dcache::{pure, L1DCacheCL, L1dRamPerf, SpecLookupSinkCL};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, EvictNotify, L1DPL2LoadReq, L1DPL2LoadResp,
    L1DPL2StoreReq, L1DPL2StoreResp, LoadDCacheResp, LoadToDCacheReq, PL2RefillPush,
    PairedLoadContinuation, PairedLoadPrologue, PairedLoadResp, PairedLoadStatus, SnoopInvAck,
    SnoopInvReq, StoreDCacheResp, StoreToDCacheReq, CACHE_LINE_ZERO, CBO_CLEAN, CBO_FLUSH,
    CBO_NONE, MEM_TYPE_CACHEABLE,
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

// Latency / completion bounds (cycles). Issue-to-response for
// a resident hit under full contention; paired status is the
// fixed C3 slot plus arbitration slack.
const MAX_LOAD_LAT: u64 = 32;
const MAX_PAIRED_RESP_LAT: u64 = 16;
// Store response shares the response budget with reads
// whose maintenance lookups now serialize (3.8), so its
// bound matches the maintenance ack bound.
const MAX_STORE_LAT: u64 = 16;
const MAX_MAINT_ACK_LAT: u64 = 16;
const MAX_PHASE_CYCLES: u64 = 1000;
const MAX_PREFIX_SKEW: usize = 8;
// Random-phase prefix skew also reflects per-lane workload
// mix (hot-bank share, paired reservations), so its bound is
// looser; the burst bound above is the controlled fairness
// check with identical per-lane work.
const MAX_RANDOM_PREFIX_SKEW: usize = 32;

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
fn extract(bytes: &CacheLineBytes, off: usize, size: usize) -> u64 {
    let mut out = 0u64;
    for i in 0..size {
        out |= (bytes[off + i] as u64) << (i * 8);
    }
    out
}
fn pool_line(set: usize, way: usize) -> u64 {
    // way 0: 0x2000 + set*64, way 1: 0x2400 + set*64 (same set).
    0x2000 + (way as u64) * 0x400 + (set as u64) * 64
}
fn maint_line(i: usize) -> u64 {
    0x2000 + ((8 + i) as u64) * 64
}
fn scratch_line(i: usize) -> u64 {
    0x2000 + ((12 + i) as u64) * 64
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn chance(&mut self, pct: usize) -> bool {
        self.below(100) < pct
    }
}

// ---------------------------------------------------------------- rig
struct Rig {
    sim: Sim,
    cyc: u64,
    dut: CompHandle<Dut>,
    load_in: [Caller<LoadToDCacheReq, ()>; N_RD],
    store_in: Caller<StoreToDCacheReq, ()>,
    refill_in: Caller<PL2RefillPush, ()>,
    ctrl_in: Caller<CacheCtrlCmd, ()>,
    snoop_in: Caller<SnoopInvReq, ()>,
    prologue_in: Caller<PairedLoadPrologue, ()>,
    cont_in: Caller<PairedLoadContinuation, ()>,
    sbuf_empty_in: Caller<(), bool>,
    load_resp_log: Vec<(u64, LoadDCacheResp)>,
    store_resp_log: Vec<(u64, StoreDCacheResp)>,
    status_log: Vec<(u64, PairedLoadStatus)>,
    paired_resp_log: Vec<(u64, PairedLoadResp)>,
    pl2_load_log: Vec<(u64, L1DPL2LoadReq)>,
    pl2_store_log: Vec<(u64, L1DPL2StoreReq)>,
    ack_log: Vec<(u64, CacheCtrlAck)>,
    evict_log: Vec<(u64, EvictNotify)>,
    snoop_ack_log: Vec<(u64, SnoopInvAck)>,
    load_resp_tap: TapReceiver<LoadDCacheResp, ()>,
    store_resp_tap: TapReceiver<StoreDCacheResp, ()>,
    status_tap: TapReceiver<PairedLoadStatus, ()>,
    paired_resp_tap: TapReceiver<PairedLoadResp, ()>,
    pl2_load_tap: TapReceiver<L1DPL2LoadReq, ()>,
    pl2_store_tap: TapReceiver<L1DPL2StoreReq, ()>,
    ack_tap: TapReceiver<CacheCtrlAck, ()>,
    evict_tap: TapReceiver<EvictNotify, ()>,
    snoop_ack_tap: TapReceiver<SnoopInvAck, ()>,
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
        macro_rules! tap {
            ($field:ident, $name:expr) => {
                sim.tap(&dut.borrow().$field.clone(), $name)
            };
        }
        let load_resp_tap = tap!(lsq_dcache_load_resp, "lresp");
        let store_resp_tap = tap!(lsq_dcache_store_resp, "sresp");
        let status_tap = tap!(lsq_dcache_paired_status, "status");
        let paired_resp_tap = tap!(lsq_dcache_paired_load_resp, "presp");
        let pl2_load_tap = tap!(l1d_pl2_load_req, "pl2load");
        let pl2_store_tap = tap!(l1d_pl2_store_req, "pl2store");
        let ack_tap = tap!(cache_ctrl_ack, "ack");
        let evict_tap = tap!(evict_notify, "evict");
        let snoop_ack_tap = tap!(snoop_inv_ack, "snoopack");
        macro_rules! ext {
            ($req:ty, $resp:ty, $callee:ident) => {{
                let mut caller = Caller::<$req, $resp>::unbound();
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
        let store_in = ext!(StoreToDCacheReq, (), lsq_dcache_store_pa_req_ref);
        let refill_in = ext!(PL2RefillPush, (), pl2_refill_push_ref);
        let ctrl_in = ext!(CacheCtrlCmd, (), cache_ctrl_cmd_ref);
        let snoop_in = ext!(SnoopInvReq, (), snoop_inv_req_ref);
        let prologue_in = ext!(PairedLoadPrologue, (), lsq_dcache_paired_prologue_ref);
        let cont_in = ext!(
            PairedLoadContinuation,
            (),
            lsq_dcache_paired_continuation_ref
        );
        let sbuf_empty_in = ext!((), bool, sbuf_empty_ref);
        // Remaining inputs declared for elaboration; resident
        // hits must never need them (asserted via pl2_load_log).
        let _pl2_load_resp = ext!(L1DPL2LoadResp, (), l1d_pl2_load_resp_ref);
        let _pl2_store_resp = ext!(L1DPL2StoreResp, (), l1d_pl2_store_resp_ref);
        sim.elaborate().expect("elaborate random l1d rig");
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
            sbuf_empty_in,
            load_resp_log: Vec::new(),
            store_resp_log: Vec::new(),
            status_log: Vec::new(),
            paired_resp_log: Vec::new(),
            pl2_load_log: Vec::new(),
            pl2_store_log: Vec::new(),
            ack_log: Vec::new(),
            evict_log: Vec::new(),
            snoop_ack_log: Vec::new(),
            load_resp_tap,
            store_resp_tap,
            status_tap,
            paired_resp_tap,
            pl2_load_tap,
            pl2_store_tap,
            ack_tap,
            evict_tap,
            snoop_ack_tap,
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
        for e in self.pl2_load_tap.drain() {
            self.pl2_load_log.push((c, e.args));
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
    /// One cycle presenting the given attempts; returns the
    /// stamp of that cycle (post-increment, as collect stamps).
    fn tick_with(&mut self, f: impl FnMut()) -> u64 {
        self.sim.tick_with(f);
        self.cyc += 1;
        self.collect();
        self.cyc
    }
    fn perf(&self) -> L1dRamPerf {
        self.dut.borrow().state_ram_perf.get()
    }
    fn violations(&self) -> u64 {
        self.dut.borrow().state_data_1rw_violations.get()
    }
    fn refill_now(&mut self, line: u64, gen: u8) {
        let c = self.refill_in.clone();
        self.tick_with(|| {
            c.call(PL2RefillPush {
                space: 0,
                line_addr: line,
                line_data: line_seed(line, gen),
            })
        });
        self.ticks(2);
    }
}

// ---------------------------------------------------------------- scoreboard
#[derive(Clone, Copy)]
struct ExpLoad {
    lane: usize,
    line: u64,
    off: usize,
    size: usize,
    data: u64,
    issue: u64,
}
#[derive(Clone, Copy)]
struct ExpPaired {
    lane: usize,
    line: u64,
    data: u64,
    issue: u64,
}
#[derive(Clone, Copy)]
struct ExpStore {
    line: u64,
    off: usize,
    size: usize,
    data: u64,
    issue: u64,
}

struct Checker {
    next_idx: usize,
    model: BTreeMap<u64, CacheLineBytes>,
    exp_load: BTreeMap<usize, ExpLoad>,
    done_load: BTreeSet<usize>,
    exp_paired: BTreeMap<usize, ExpPaired>,
    done_status: BTreeSet<usize>,
    done_paired: BTreeSet<usize>,
    exp_store: BTreeMap<usize, ExpStore>,
    done_store: BTreeSet<usize>,
    seen_load: usize,
    seen_store: usize,
    seen_status: usize,
    seen_presp: usize,
    lane_load_done: [usize; N_RD],
    lane_paired_done: [usize; N_RD],
    lane_lat_sum: [u64; N_RD],
    lane_max_lat: [u64; N_RD],
    max_load_lat: u64,
    max_status_lat: u64,
    max_paired_lat: u64,
    max_store_lat: u64,
    completion_order: Vec<usize>,
    issue_log: Vec<(u64, usize, usize, u64)>, // cyc, lane, idx, line (indep)
}

impl Checker {
    fn new() -> Self {
        Checker {
            next_idx: 1,
            model: BTreeMap::new(),
            exp_load: BTreeMap::new(),
            done_load: BTreeSet::new(),
            exp_paired: BTreeMap::new(),
            done_status: BTreeSet::new(),
            done_paired: BTreeSet::new(),
            exp_store: BTreeMap::new(),
            done_store: BTreeSet::new(),
            seen_load: 0,
            seen_store: 0,
            seen_status: 0,
            seen_presp: 0,
            lane_load_done: [0; N_RD],
            lane_paired_done: [0; N_RD],
            lane_lat_sum: [0; N_RD],
            lane_max_lat: [0; N_RD],
            max_load_lat: 0,
            max_status_lat: 0,
            max_paired_lat: 0,
            max_store_lat: 0,
            completion_order: Vec::new(),
            issue_log: Vec::new(),
        }
    }
    fn alloc_idx(&mut self) -> usize {
        let i = self.next_idx;
        self.next_idx += 1;
        i
    }
    fn expect_load(
        &mut self,
        idx: usize,
        lane: usize,
        line: u64,
        off: usize,
        size: usize,
        issue: u64,
    ) {
        let bytes = self.model[&line];
        let data = extract(&bytes, off, size);
        assert!(
            self.exp_load
                .insert(
                    idx,
                    ExpLoad {
                        lane,
                        line,
                        off,
                        size,
                        data,
                        issue
                    }
                )
                .is_none(),
            "load idx {idx} issued twice"
        );
        self.issue_log.push((issue, lane, idx, line));
    }
    fn expect_paired(&mut self, idx: usize, lane: usize, line: u64, off: usize, issue: u64) {
        let bytes = self.model[&line];
        let data = extract(&bytes, off, 8);
        assert!(
            self.exp_paired
                .insert(
                    idx,
                    ExpPaired {
                        lane,
                        line,
                        data,
                        issue
                    }
                )
                .is_none(),
            "paired idx {idx} issued twice"
        );
    }
    fn expect_store(
        &mut self,
        idx: usize,
        line: u64,
        off: usize,
        size: usize,
        data: u64,
        issue: u64,
    ) {
        assert!(
            self.exp_store
                .insert(
                    idx,
                    ExpStore {
                        line,
                        off,
                        size,
                        data,
                        issue
                    }
                )
                .is_none(),
            "store idx {idx} issued twice"
        );
    }
    /// Validate every monitor entry not yet seen. Exactly-once
    /// and data integrity are checked at observation time.
    fn process(&mut self, rig: &Rig) {
        while self.seen_load < rig.load_resp_log.len() {
            let (c, r) = rig.load_resp_log[self.seen_load];
            self.seen_load += 1;
            let e = *self
                .exp_load
                .get(&r.idx)
                .unwrap_or_else(|| panic!("unexpected load resp idx {}", r.idx));
            assert!(
                self.done_load.insert(r.idx),
                "load idx {} completed twice",
                r.idx
            );
            assert_eq!(r.fault, 0, "load idx {} fault", r.idx);
            assert_eq!(
                r.data, e.data,
                "load idx {} lane {} line {:#x} off {} size {} data",
                r.idx, e.lane, e.line, e.off, e.size
            );
            let lat = c - e.issue;
            assert!(
                lat <= MAX_LOAD_LAT,
                "load idx {} latency {lat} > {MAX_LOAD_LAT}",
                r.idx
            );
            self.lane_load_done[e.lane] += 1;
            self.lane_lat_sum[e.lane] += lat;
            self.lane_max_lat[e.lane] = self.lane_max_lat[e.lane].max(lat);
            self.max_load_lat = self.max_load_lat.max(lat);
            self.completion_order.push(r.idx);
        }
        while self.seen_status < rig.status_log.len() {
            let (c, s) = rig.status_log[self.seen_status];
            self.seen_status += 1;
            let e = *self
                .exp_paired
                .get(&s.cflow_hint)
                .unwrap_or_else(|| panic!("unexpected paired status idx {}", s.cflow_hint));
            assert!(
                self.done_status.insert(s.cflow_hint),
                "paired status idx {} twice",
                s.cflow_hint
            );
            assert_eq!(s.lane, e.lane, "paired status idx {} lane", s.cflow_hint);
            assert!(s.hit, "paired idx {} resident line must hit", s.cflow_hint);
            let lat = c - e.issue;
            assert_eq!(
                lat, 3,
                "paired status idx {} must land in the C3 slot",
                s.cflow_hint
            );
            self.max_status_lat = self.max_status_lat.max(lat);
        }
        while self.seen_presp < rig.paired_resp_log.len() {
            let (c, r) = rig.paired_resp_log[self.seen_presp];
            self.seen_presp += 1;
            let e = *self
                .exp_paired
                .get(&r.cflow_hint)
                .unwrap_or_else(|| panic!("unexpected paired resp idx {}", r.cflow_hint));
            assert!(
                self.done_paired.insert(r.cflow_hint),
                "paired resp idx {} twice",
                r.cflow_hint
            );
            assert_eq!(r.fault, 0, "paired idx {} fault", r.cflow_hint);
            assert_eq!(
                r.data, e.data,
                "paired idx {} line {:#x} data",
                r.cflow_hint, e.line
            );
            let lat = c - e.issue;
            assert!(
                lat <= MAX_PAIRED_RESP_LAT,
                "paired resp idx {} latency {lat} > {MAX_PAIRED_RESP_LAT}",
                r.cflow_hint
            );
            self.lane_paired_done[e.lane] += 1;
            self.max_paired_lat = self.max_paired_lat.max(lat);
        }
        while self.seen_store < rig.store_resp_log.len() {
            let (c, r) = rig.store_resp_log[self.seen_store];
            self.seen_store += 1;
            let e = *self
                .exp_store
                .get(&r.idx)
                .unwrap_or_else(|| panic!("unexpected store resp idx {}", r.idx));
            assert!(
                self.done_store.insert(r.idx),
                "store idx {} completed twice",
                r.idx
            );
            assert_eq!(r.fault, 0, "store idx {} fault", r.idx);
            let lat = c - e.issue;
            assert!(
                lat <= MAX_STORE_LAT,
                "store idx {} latency {lat} > {MAX_STORE_LAT}",
                r.idx
            );
            self.max_store_lat = self.max_store_lat.max(lat);
            // Model update on response: loads to this line were
            // blocked while the store was in flight.
            let bytes = self.model.get_mut(&e.line).expect("store line in model");
            for i in 0..e.size {
                bytes[e.off + i] = (e.data >> (i * 8)) as u8;
            }
        }
    }
}

// ---------------------------------------------------------------- descriptors
#[derive(Clone, Copy)]
struct LoadDesc {
    idx: usize,
    lane: usize,
    line: u64,
    off: usize,
    size: usize,
}
#[derive(Clone, Copy)]
struct PairedDesc {
    idx: usize,
    lane: usize,
    line: u64,
    off: usize,
}
#[derive(Clone, Copy)]
struct StoreDesc {
    idx: usize,
    line: u64,
    off: usize,
    size: usize,
    data: u64,
}
#[derive(Clone, Copy)]
struct RefillDesc {
    line: u64,
    gen: u8,
}
#[derive(Clone, Copy, PartialEq)]
enum MaintKind {
    Snoop,
    Clean,
    Flush,
}
#[derive(Clone, Copy)]
struct MaintDesc {
    kind: MaintKind,
    line: u64,
    id: u16, // snoop_id or ctrl tag
}

#[derive(Default)]
struct Queues {
    indep: [VecDeque<LoadDesc>; N_RD],
    paired: VecDeque<PairedDesc>,
    stores: VecDeque<StoreDesc>,
    refills: VecDeque<RefillDesc>,
    maint: VecDeque<MaintDesc>,
}

struct PairedFlight {
    desc: PairedDesc,
    need_cont: bool,
}
enum MaintState {
    Idle,
    WaitAck {
        desc: MaintDesc,
        issue: u64,
    },
    IssueRefill {
        desc: MaintDesc,
    },
    WaitRefill {
        desc: MaintDesc,
        ready: u64,
        gen: u8,
    },
}

struct Sched {
    load_flight: BTreeMap<usize, u64>, // idx -> line
    paired_flight: [Option<PairedFlight>; N_RD],
    store_flight: BTreeMap<usize, u64>,
    maturing: Vec<(u64, u64, u8)>, // ready cyc, line, gen
    maint: MaintState,
    // Lines with a store absorbed since the Sbuffer was last
    // observed empty. A refill to such a line would race the
    // Sbuffer overlay (spec 3.9 rank 2: live Sbuffer bytes
    // win over the staged fill), so refills wait until the
    // buffer drains; the synthetic refill generation is then
    // the authoritative newer PL2 state.
    dirty: BTreeSet<u64>,
    // First cycle a refill may issue after `dirty` clears:
    // the DUT overlays a drain from the last two cycles
    // onto a committing fill, so a refill issued as soon
    // as the Sbuffer empties can publish seed bytes with
    // the just-drained store bytes overlaid (the relative
    // timing moves once fills queue for the maintenance
    // port). Waiting out the overlay window makes the
    // seed the authoritative published bytes again.
    dirty_ready_cyc: u64,
    gen_counter: BTreeMap<u64, u8>,
    backpressure: u64,
    refills_issued: u64,
    maint_departed: u64,
    maint_done: u64,
    max_maint_ack_lat: u64,
}

impl Sched {
    fn new() -> Self {
        Sched {
            load_flight: BTreeMap::new(),
            paired_flight: [None, None, None],
            store_flight: BTreeMap::new(),
            maturing: Vec::new(),
            maint: MaintState::Idle,
            dirty: BTreeSet::new(),
            dirty_ready_cyc: 0,
            gen_counter: BTreeMap::new(),
            backpressure: 0,
            refills_issued: 0,
            maint_departed: 0,
            maint_done: 0,
            max_maint_ack_lat: 0,
        }
    }
    fn next_gen(&mut self, line: u64) -> u8 {
        let g = self.gen_counter.entry(line).or_insert(0);
        *g = g.wrapping_add(1);
        *g
    }
    fn line_busy_for_load(&self, line: u64) -> bool {
        self.store_flight.values().any(|&l| l == line)
            || self.maturing.iter().any(|&(_, l, _)| l == line)
    }
    fn line_busy_for_write(&self, line: u64) -> bool {
        self.load_flight.values().any(|&l| l == line)
            || self.store_flight.values().any(|&l| l == line)
            || self.maturing.iter().any(|&(_, l, _)| l == line)
            || self
                .paired_flight
                .iter()
                .flatten()
                .any(|f| f.desc.line == line)
    }
    fn idle(&self, q: &Queues) -> bool {
        q.indep.iter().all(|v| v.is_empty())
            && q.paired.is_empty()
            && q.stores.is_empty()
            && q.refills.is_empty()
            && q.maint.is_empty()
            && self.load_flight.is_empty()
            && self.store_flight.is_empty()
            && self.paired_flight.iter().all(|f| f.is_none())
            && self.maturing.is_empty()
            && matches!(self.maint, MaintState::Idle)
    }
}

/// Drive one phase until every queue drains and every issued
/// operation completes; panics past the cycle bound.
fn run_phase(rig: &mut Rig, chk: &mut Checker, sched: &mut Sched, q: &mut Queues) {
    let start = rig.cyc;
    loop {
        chk.process(rig);
        if !sched.dirty.is_empty() && rig.sbuf_empty_in.call(()) {
            sched.dirty.clear();
            sched.dirty_ready_cyc = rig.cyc + 4;
        }
        // Retire completed flights.
        sched
            .load_flight
            .retain(|idx, _| !chk.done_load.contains(idx));
        sched
            .store_flight
            .retain(|idx, _| !chk.done_store.contains(idx));
        for lane in 0..N_RD {
            if let Some(f) = &sched.paired_flight[lane] {
                if chk.done_paired.contains(&f.desc.idx) {
                    sched.paired_flight[lane] = None;
                }
            }
        }
        // Mature refills: publication updates the model.
        let now = rig.cyc;
        let mut i = 0;
        while i < sched.maturing.len() {
            let (ready, line, gen) = sched.maturing[i];
            // A fill shares the maintenance replica in
            // arrival order (3.8), so publication is not a
            // fixed latency under contention: mature when
            // the line is observed resident, bounded.
            let published = rig.dut.borrow().peek_line(line).map(|(b, _)| b)
                == Some(line_seed(line, gen));
            assert!(
                published || now <= ready + 16,
                "refill line {line:#x} not published by {}",
                ready + 16
            );
            if ready <= now && published {
                chk.model.insert(line, line_seed(line, gen));
                sched.maturing.remove(i);
            } else {
                i += 1;
            }
        }
        // Maintenance state transitions from monitor logs.
        match sched.maint {
            MaintState::WaitAck { desc, issue } => {
                let ack = match desc.kind {
                    MaintKind::Snoop => rig
                        .snoop_ack_log
                        .iter()
                        .find(|(_, a)| a.snoop_id == desc.id)
                        .map(|(c, a)| (*c, a.departed)),
                    _ => rig
                        .ack_log
                        .iter()
                        .find(|(_, a)| a.tag == desc.id)
                        .map(|(c, _)| (*c, desc.kind == MaintKind::Flush)),
                };
                if let Some((c, departed)) = ack {
                    let lat = c - issue;
                    assert!(
                        lat <= MAX_MAINT_ACK_LAT,
                        "maint ack id {} latency {lat} > {MAX_MAINT_ACK_LAT}",
                        desc.id
                    );
                    sched.max_maint_ack_lat = sched.max_maint_ack_lat.max(lat);
                    if desc.kind == MaintKind::Snoop {
                        assert!(departed, "snoop of resident line must depart");
                    }
                    if departed {
                        sched.maint_departed += 1;
                        sched.maint = MaintState::IssueRefill { desc };
                    } else {
                        // Clean: line stays resident, model unchanged.
                        assert!(
                            rig.dut.borrow().peek_line(desc.line).is_some(),
                            "clean must keep line {:#x} resident",
                            desc.line
                        );
                        sched.maint_done += 1;
                        sched.maint = MaintState::Idle;
                    }
                }
            }
            MaintState::WaitRefill { desc, ready, gen } => {
                // Same maintenance-port queueing as maturing
                // refills above: wait for observed residency,
                // bounded, rather than a fixed latency.
                let peek = rig.dut.borrow().peek_line(desc.line).map(|(b, _)| b);
                assert!(
                    peek == Some(line_seed(desc.line, gen)) || now <= ready + 16,
                    "maint line {:#x} after re-refill: {peek:?}",
                    desc.line
                );
                if ready <= now && peek == Some(line_seed(desc.line, gen)) {
                    chk.model.insert(desc.line, line_seed(desc.line, gen));
                    sched.maint_done += 1;
                    sched.maint = MaintState::Idle;
                }
            }
            _ => {}
        }
        if sched.idle(q) {
            break;
        }
        assert!(
            rig.cyc - start <= MAX_PHASE_CYCLES,
            "phase did not complete in {MAX_PHASE_CYCLES} cycles: indep {:?} paired {} stores {} refills {} maint {} load_flight {} store_flight {}",
            q.indep.iter().map(|v| v.len()).collect::<Vec<_>>(),
            q.paired.len(),
            q.stores.len(),
            q.refills.len(),
            q.maint.len(),
            sched.load_flight.len(),
            sched.store_flight.len()
        );

        let issue_cyc = rig.cyc + 1;
        // ---- select this cycle's attempts
        // Independent loads: one per lane, first unblocked;
        // a lane with a live paired reservation (status not
        // yet observed) is not attempted.
        let mut sel_load: [Option<LoadDesc>; N_RD] = [None; N_RD];
        for lane in 0..N_RD {
            let reserved = sched.paired_flight[lane]
                .as_ref()
                .map(|f| !chk.done_status.contains(&f.desc.idx))
                .unwrap_or(false);
            if reserved {
                continue;
            }
            if let Some(pos) = q.indep[lane]
                .iter()
                .position(|d| !sched.line_busy_for_load(d.line))
            {
                sel_load[lane] = q.indep[lane].remove(pos);
            }
        }
        let sel_load_lines: Vec<u64> = sel_load.iter().flatten().map(|d| d.line).collect();
        // Paired prologue: at most one per cycle, first queued
        // descriptor whose lane is free and line unwritten.
        let mut sel_paired: Option<PairedDesc> = None;
        if let Some(pos) = q.paired.iter().position(|d| {
            sched.paired_flight[d.lane].is_none()
                && !sched.line_busy_for_write(d.line)
                && !sel_load_lines.contains(&d.line)
        }) {
            sel_paired = q.paired.remove(pos);
        }
        // Store: at most one per cycle, bounded in flight.
        let mut sel_store: Option<StoreDesc> = None;
        if sched.store_flight.len() < 4 {
            if let Some(pos) = q.stores.iter().position(|d| {
                !sched.line_busy_for_write(d.line)
                    && !sel_load_lines.contains(&d.line)
                    && sel_paired.map(|p| p.line) != Some(d.line)
            }) {
                sel_store = q.stores.remove(pos);
            }
        }
        // Refill: at most one per cycle.
        let mut sel_refill: Option<RefillDesc> = None;
        if let Some(pos) = q.refills.iter().position(|d| {
            issue_cyc >= sched.dirty_ready_cyc
                && !sched.line_busy_for_write(d.line)
                && !sched.dirty.contains(&d.line)
                && !sel_load_lines.contains(&d.line)
                && sel_paired.map(|p| p.line) != Some(d.line)
                && sel_store.map(|s| s.line) != Some(d.line)
        }) {
            sel_refill = q.refills.remove(pos);
        }
        // Maintenance issue (cmd or re-refill).
        enum MaintAttempt {
            Cmd(MaintDesc),
            Refill(MaintDesc, u8),
        }
        let mut sel_maint: Option<MaintAttempt> = None;
        match sched.maint {
            MaintState::Idle => {
                if let Some(desc) = q.maint.pop_front() {
                    sel_maint = Some(MaintAttempt::Cmd(desc));
                }
            }
            MaintState::IssueRefill { desc } => {
                let gen = sched.next_gen(desc.line);
                sel_maint = Some(MaintAttempt::Refill(desc, gen));
            }
            _ => {}
        }
        // Paired continuations due this cycle.
        let cont_lanes: Vec<usize> = (0..N_RD)
            .filter(|&lane| {
                sched.paired_flight[lane]
                    .as_ref()
                    .map(|f| f.need_cont)
                    .unwrap_or(false)
            })
            .collect();

        // ---- present attempts in one cycle
        let flags: Vec<Rc<Cell<bool>>> = (0..16).map(|_| Rc::new(Cell::new(false))).collect();
        let f = flags.clone();
        let load_callers = rig.load_in.clone();
        let cont_caller = rig.cont_in.clone();
        let pro_caller = rig.prologue_in.clone();
        let store_caller = rig.store_in.clone();
        let refill_caller = rig.refill_in.clone();
        let ctrl_caller = rig.ctrl_in.clone();
        let snoop_caller = rig.snoop_in.clone();
        let cont_descs: Vec<PairedDesc> = cont_lanes
            .iter()
            .map(|&lane| sched.paired_flight[lane].as_ref().unwrap().desc)
            .collect();
        rig.tick_with(|| {
            // Continuations first (C1 of their paired demand).
            for (k, d) in cont_descs.iter().enumerate() {
                if cont_caller.rdy() {
                    cont_caller.call(PairedLoadContinuation {
                        space: 0,
                        lane: d.lane,
                        tid: 1,
                        cflow_hint: d.idx,
                        pa_valid: true,
                        paddr: d.line + d.off as u64,
                        memory_type: MEM_TYPE_CACHEABLE,
                    });
                    f[k].set(true);
                }
            }
            if let Some(d) = sel_paired {
                if pro_caller.rdy() {
                    pro_caller.call(PairedLoadPrologue {
                        lane: d.lane,
                        order: 0,
                        tid: 1,
                        idx: d.idx,
                        is_frag1: false,
                        cflow_hint: d.idx,
                        vaddr: d.line + d.off as u64,
                        size: 8,
                        use_bank_map: false,
                        bank_map: Default::default(),
                    });
                    f[3].set(true);
                }
            }
            for lane in 0..N_RD {
                if let Some(d) = sel_load[lane] {
                    let c = &load_callers[lane];
                    if c.rdy() {
                        c.call(LoadToDCacheReq {
                            lane,
                            space: 0,
                            paddr: d.line + d.off as u64,
                            size: d.size as u8,
                            idx: d.idx,
                            memory_type: MEM_TYPE_CACHEABLE,
                            cflow_hint: d.idx,
                            ..LoadToDCacheReq::default()
                        });
                        f[4 + lane].set(true);
                    }
                }
            }
            if let Some(d) = sel_store {
                if store_caller.rdy() {
                    store_caller.call(StoreToDCacheReq {
                        space: 0,
                        phys_addr: d.line + d.off as u64,
                        size: d.size as u8,
                        data: d.data,
                        cbo_type: CBO_NONE,
                        idx: d.idx,
                        memory_type: MEM_TYPE_CACHEABLE,
                        ..StoreToDCacheReq::default()
                    });
                    f[7].set(true);
                }
            }
            if let Some(d) = sel_refill {
                if refill_caller.rdy() {
                    refill_caller.call(PL2RefillPush {
                        space: 0,
                        line_addr: d.line,
                        line_data: line_seed(d.line, d.gen),
                    });
                    f[8].set(true);
                }
            }
            match &sel_maint {
                Some(MaintAttempt::Cmd(desc)) => match desc.kind {
                    MaintKind::Snoop => {
                        if snoop_caller.rdy() {
                            snoop_caller.call(SnoopInvReq {
                                space: 0,
                                line_addr: desc.line,
                                snoop_id: desc.id,
                                event: true,
                            });
                            f[9].set(true);
                        }
                    }
                    MaintKind::Clean | MaintKind::Flush => {
                        if ctrl_caller.rdy() {
                            ctrl_caller.call(CacheCtrlCmd {
                                space: 0,
                                op: if desc.kind == MaintKind::Clean {
                                    CBO_CLEAN
                                } else {
                                    CBO_FLUSH
                                },
                                line_addr: desc.line,
                                tag: desc.id,
                            });
                            f[9].set(true);
                        }
                    }
                },
                Some(MaintAttempt::Refill(desc, gen)) => {
                    if refill_caller.rdy() {
                        refill_caller.call(PL2RefillPush {
                            space: 0,
                            line_addr: desc.line,
                            line_data: line_seed(desc.line, *gen),
                        });
                        f[9].set(true);
                    }
                }
                None => {}
            }
        });

        // ---- record acceptances / requeue refusals
        for (k, &lane) in cont_lanes.iter().enumerate() {
            if flags[k].get() {
                if let Some(fl) = &mut sched.paired_flight[lane] {
                    fl.need_cont = false;
                }
            } else {
                sched.backpressure += 1;
            }
        }
        if let Some(d) = sel_paired {
            if flags[3].get() {
                chk.expect_paired(d.idx, d.lane, d.line, d.off, issue_cyc);
                sched.paired_flight[d.lane] = Some(PairedFlight {
                    desc: d,
                    need_cont: true,
                });
            } else {
                sched.backpressure += 1;
                q.paired.push_front(d);
            }
        }
        for lane in 0..N_RD {
            if let Some(d) = sel_load[lane] {
                if flags[4 + lane].get() {
                    chk.expect_load(d.idx, lane, d.line, d.off, d.size, issue_cyc);
                    sched.load_flight.insert(d.idx, d.line);
                } else {
                    sched.backpressure += 1;
                    q.indep[lane].push_front(d);
                }
            }
        }
        if let Some(d) = sel_store {
            if flags[7].get() {
                chk.expect_store(d.idx, d.line, d.off, d.size, d.data, issue_cyc);
                sched.store_flight.insert(d.idx, d.line);
                sched.dirty.insert(d.line);
            } else {
                sched.backpressure += 1;
                q.stores.push_front(d);
            }
        }
        if let Some(d) = sel_refill {
            if flags[8].get() {
                sched.refills_issued += 1;
                sched.maturing.push((issue_cyc + 2, d.line, d.gen));
            } else {
                sched.backpressure += 1;
                q.refills.push_front(d);
            }
        }
        match sel_maint {
            Some(MaintAttempt::Cmd(desc)) => {
                if flags[9].get() {
                    sched.maint = MaintState::WaitAck {
                        desc,
                        issue: issue_cyc,
                    };
                } else {
                    sched.backpressure += 1;
                    q.maint.push_front(desc);
                }
            }
            Some(MaintAttempt::Refill(desc, gen)) => {
                if flags[9].get() {
                    sched.refills_issued += 1;
                    sched.maint = MaintState::WaitRefill {
                        desc,
                        ready: issue_cyc + 2,
                        gen,
                    };
                } else {
                    sched.backpressure += 1;
                    // gen was consumed; keep state, next attempt
                    // takes a fresh gen (model follows the gen
                    // actually pushed, recorded in WaitRefill).
                    sched.maint = MaintState::IssueRefill { desc };
                }
            }
            None => {}
        }
    }
    chk.process(rig);
}

/// Max over completion-order prefixes of (max-min) per-lane
/// completions, for the segment starting at `from`.
fn prefix_skew(chk: &Checker, from: usize) -> usize {
    let mut counts = [0usize; N_RD];
    let mut worst = 0usize;
    for &idx in &chk.completion_order[from..] {
        counts[chk.exp_load[&idx].lane] += 1;
        let skew = counts.iter().max().unwrap() - counts.iter().min().unwrap();
        worst = worst.max(skew);
    }
    worst
}

struct Summary {
    cycles: u64,
    loads: usize,
    paired: usize,
    stores: usize,
    refills: u64,
    maint: u64,
    drains: usize,
    lane_load_done: [usize; N_RD],
    lane_paired_done: [usize; N_RD],
    lane_max_lat: [u64; N_RD],
    lane_mean_lat_x100: [u64; N_RD],
    max_load_lat: u64,
    max_status_lat: u64,
    max_paired_lat: u64,
    max_store_lat: u64,
    max_maint_ack_lat: u64,
    burst_skew: usize,
    random_skew: usize,
    backpressure: u64,
    violations: u64,
    perf: L1dRamPerf,
    completion_order: Vec<usize>,
}

fn run_seed(seed: u64, cov: &mut BTreeSet<&'static str>) -> Summary {
    let mut rng = Rng(seed | 1);
    let mut rig = Rig::new();
    let mut chk = Checker::new();
    let mut sched = Sched::new();
    rig.ticks(2);

    // Setup: resident pool (both ways, sets 0..8), maintenance
    // lines (sets 8..12), refill scratch (sets 12..16), gen 0.
    let mut pool: Vec<u64> = Vec::new();
    for set in 0..8 {
        for way in 0..ASSOC {
            pool.push(pool_line(set, way));
        }
    }
    for &line in &pool {
        rig.refill_now(line, 0);
        chk.model.insert(line, line_seed(line, 0));
        sched.gen_counter.insert(line, 0);
    }
    for i in 0..4 {
        let line = maint_line(i);
        rig.refill_now(line, 0);
        chk.model.insert(line, line_seed(line, 0));
        sched.gen_counter.insert(line, 0);
    }
    for i in 0..4 {
        let line = scratch_line(i);
        rig.refill_now(line, 0);
        chk.model.insert(line, line_seed(line, 0));
        sched.gen_counter.insert(line, 0);
    }
    // Bank construction sanity: way-0 sector-0 lines of
    // different sets share a bank; way-1 sector-2 differs.
    assert_eq!(
        pure::bank_id(0, 0, 0, NUM_SETS, ASSOC),
        pure::bank_id(1, 0, 0, NUM_SETS, ASSOC)
    );
    assert_ne!(
        pure::bank_id(0, 0, 0, NUM_SETS, ASSOC),
        pure::bank_id(2, 1, 2, NUM_SETS, ASSOC)
    );
    let perf0 = rig.perf();

    // ---- Phase A: same-bank saturation burst, 18/lane.
    // First descriptor of every lane names the same line and
    // sector (identical-sector sharing); the rest rotate over
    // way-0 lines, all sector 0: one data bank serves all.
    let mut q = Queues::default();
    for lane in 0..N_RD {
        for i in 0..18 {
            let line = if i == 0 {
                pool_line(0, 0)
            } else {
                pool_line((i + lane) % 8, 0)
            };
            let idx = chk.alloc_idx();
            q.indep[lane].push_back(LoadDesc {
                idx,
                lane,
                line,
                off: 0,
                size: 8,
            });
        }
    }
    let burst_from = chk.completion_order.len();
    run_phase(&mut rig, &mut chk, &mut sched, &mut q);
    let burst_skew = prefix_skew(&chk, burst_from);
    assert!(
        burst_skew <= MAX_PREFIX_SKEW,
        "seed {seed:#x} burst prefix skew {burst_skew} > {MAX_PREFIX_SKEW}"
    );
    if rig.perf().data_bank_deferrals > perf0.data_bank_deferrals {
        cov.insert("same_bank_deferral");
    }

    // ---- Directed episode: paired reservation refuses an
    // independent load on the reserved lane at C1; the same
    // load is accepted after the status slot.
    {
        let lane = (seed as usize) % N_RD;
        let line = pool[(seed as usize) % pool.len()];
        let pidx = chk.alloc_idx();
        let lidx = chk.alloc_idx();
        let pro = rig.prologue_in.clone();
        let issue = rig.cyc + 1;
        rig.tick_with(|| {
            pro.call(PairedLoadPrologue {
                lane,
                order: 0,
                tid: 1,
                idx: pidx,
                is_frag1: false,
                cflow_hint: pidx,
                vaddr: line,
                size: 8,
                use_bank_map: false,
                bank_map: Default::default(),
            })
        });
        chk.expect_paired(pidx, lane, line, 0, issue);
        let cont = rig.cont_in.clone();
        let indep = rig.load_in[lane].clone();
        let refused = Rc::new(Cell::new(false));
        let refused_w = refused.clone();
        rig.tick_with(|| {
            cont.call(PairedLoadContinuation {
                space: 0,
                lane,
                tid: 1,
                cflow_hint: pidx,
                pa_valid: true,
                paddr: line,
                memory_type: MEM_TYPE_CACHEABLE,
            });
            refused_w.set(!indep.rdy());
        });
        assert!(
            refused.get(),
            "seed {seed:#x} reserved lane must refuse indep at C1"
        );
        cov.insert("reserved_lane_refusal");
        for _ in 0..100 {
            chk.process(&rig);
            if chk.done_paired.contains(&pidx) {
                break;
            }
            rig.tick();
        }
        assert!(chk.done_paired.contains(&pidx), "directed paired completes");
        let c = rig.load_in[lane].clone();
        let issue = rig.cyc + 1;
        rig.tick_with(|| {
            c.call(LoadToDCacheReq {
                lane,
                space: 0,
                paddr: line,
                size: 8,
                idx: lidx,
                memory_type: MEM_TYPE_CACHEABLE,
                cflow_hint: lidx,
                ..LoadToDCacheReq::default()
            })
        });
        chk.expect_load(lidx, lane, line, 0, 8, issue);
        for _ in 0..100 {
            chk.process(&rig);
            if chk.done_load.contains(&lidx) {
                break;
            }
            rig.tick();
        }
        assert!(
            chk.done_load.contains(&lidx),
            "post-reservation load completes"
        );
        cov.insert("accept_after_reservation");
    }

    // ---- Directed episode: two lanes, distinct data banks
    // and distinct maintenance tag banks (sets 0 and 1),
    // presented in one cycle. A third lane would share a
    // maintenance bank and serialize behind one of them
    // (3.8), so same-cycle completion is a two-lane episode.
    {
        let specs = [
            (0usize, pool_line(0, 0), 0usize),
            (1usize, pool_line(1, 0), 16usize),
        ];
        let mut idxs = Vec::new();
        let issue = rig.cyc + 1;
        let callers = rig.load_in.clone();
        let descs: Vec<LoadDesc> = specs
            .iter()
            .map(|&(lane, line, off)| {
                let idx = chk.alloc_idx();
                idxs.push(idx);
                LoadDesc {
                    idx,
                    lane,
                    line,
                    off,
                    size: 8,
                }
            })
            .collect();
        let d2 = descs.clone();
        rig.tick_with(|| {
            for d in &d2 {
                callers[d.lane].call(LoadToDCacheReq {
                    lane: d.lane,
                    space: 0,
                    paddr: d.line + d.off as u64,
                    size: 8,
                    idx: d.idx,
                    memory_type: MEM_TYPE_CACHEABLE,
                    cflow_hint: d.idx,
                    ..LoadToDCacheReq::default()
                });
            }
        });
        for d in &descs {
            chk.expect_load(d.idx, d.lane, d.line, d.off, 8, issue);
        }
        for _ in 0..100 {
            chk.process(&rig);
            if idxs.iter().all(|i| chk.done_load.contains(i)) {
                break;
            }
            rig.tick();
        }
        assert!(
            idxs.iter().all(|i| chk.done_load.contains(i)),
            "cross-bank loads complete"
        );
        let resp_cyc: Vec<u64> = idxs
            .iter()
            .map(|i| {
                rig.load_resp_log
                    .iter()
                    .find(|(_, r)| r.idx == *i)
                    .unwrap()
                    .0
            })
            .collect();
        if resp_cyc.iter().all(|&c| c == resp_cyc[0]) {
            cov.insert("cross_bank_same_cycle_completion");
        }
    }

    // ---- Phase B: mixed concurrent random.
    let mut q = Queues::default();
    let hot: Vec<u64> = (0..4).map(|s| pool_line(s, 0)).collect();
    let pick_line = |rng: &mut Rng| -> u64 {
        if rng.chance(55) {
            hot[rng.below(hot.len())]
        } else {
            pool[rng.below(pool.len())]
        }
    };
    for lane in 0..N_RD {
        for _ in 0..60 {
            let line = pick_line(&mut rng);
            let (off, size) = if rng.chance(55) {
                (rng.below(2) * 16, 8) // hot sectors 0/1
            } else if rng.chance(20) {
                ([14usize, 30, 46][rng.below(3)], 8) // cross-sector
            } else if rng.chance(25) {
                (rng.below(15) * 4, 4)
            } else {
                (rng.below(8) * 8, 8)
            };
            let idx = chk.alloc_idx();
            q.indep[lane].push_back(LoadDesc {
                idx,
                lane,
                line,
                off,
                size,
            });
        }
    }
    for i in 0..36 {
        let lane = i % N_RD;
        let line = pick_line(&mut rng);
        let off = rng.below(8) * 8;
        let idx = chk.alloc_idx();
        q.paired.push_back(PairedDesc {
            idx,
            lane,
            line,
            off,
        });
    }
    for _ in 0..36 {
        let line = pool[rng.below(pool.len())];
        let (off, size) = if rng.chance(30) {
            (rng.below(15) * 4, 4)
        } else {
            (rng.below(8) * 8, 8)
        };
        let idx = chk.alloc_idx();
        q.stores.push_back(StoreDesc {
            idx,
            line,
            off,
            size,
            data: rng.next(),
        });
    }
    for i in 0..24 {
        let line = if i % 2 == 0 {
            pool[rng.below(pool.len())]
        } else {
            scratch_line(rng.below(4))
        };
        let gen = sched.next_gen(line);
        q.refills.push_back(RefillDesc { line, gen });
    }
    let mut maint_id = 0x100u16;
    for i in 0..12 {
        let kind = [MaintKind::Snoop, MaintKind::Clean, MaintKind::Flush][i % 3];
        let line = maint_line(i % 4);
        maint_id += 1;
        q.maint.push_back(MaintDesc {
            kind,
            line,
            id: maint_id,
        });
    }
    let random_from = chk.completion_order.len();
    run_phase(&mut rig, &mut chk, &mut sched, &mut q);
    let random_skew = prefix_skew(&chk, random_from);
    assert!(
        random_skew <= MAX_RANDOM_PREFIX_SKEW,
        "seed {seed:#x} random prefix skew {random_skew} > {MAX_RANDOM_PREFIX_SKEW}"
    );

    // ---- Drain: store buffer must empty in bounded cycles;
    // every drain names a pool line with a nonzero mask.
    let mut drained = false;
    for _ in 0..200 {
        if rig.sbuf_empty_in.call(()) {
            drained = true;
            break;
        }
        rig.tick();
        chk.process(&rig);
    }
    assert!(drained, "seed {seed:#x} sbuffer drains within 200 cycles");
    rig.ticks(4);
    chk.process(&rig);
    let drains: Vec<_> = rig
        .pl2_store_log
        .iter()
        .filter(|(_, r)| r.line_mask != 0)
        .collect();
    assert!(!drains.is_empty(), "seed {seed:#x} stores drain to PL2");
    for (_, r) in &drains {
        assert!(
            pool.contains(&(r.phys_addr & !63)),
            "drain addr {:#x} is a pool line",
            r.phys_addr
        );
    }
    if !drains.is_empty() {
        cov.insert("store_drain_to_pl2");
    }

    // ---- Final scoreboard closure.
    assert_eq!(
        chk.done_load.len(),
        chk.exp_load.len(),
        "every load exactly once"
    );
    assert_eq!(
        chk.done_status.len(),
        chk.exp_paired.len(),
        "every paired status once"
    );
    assert_eq!(
        chk.done_paired.len(),
        chk.exp_paired.len(),
        "every paired resp once"
    );
    assert_eq!(
        chk.done_store.len(),
        chk.exp_store.len(),
        "every store exactly once"
    );
    assert!(
        rig.pl2_load_log.is_empty(),
        "resident hits issue no PL2 load demand: {:?}",
        rig.pl2_load_log.first()
    );
    cov.insert("resident_hit_no_pl2_demand");
    // Departure notices: exactly the snoop/flush removals.
    assert_eq!(
        rig.evict_log.len() as u64,
        sched.maint_departed,
        "one departure notice per snoop/flush removal"
    );
    for (_, e) in &rig.evict_log {
        assert!(
            (0..4).any(|i| maint_line(i) == e.line_addr),
            "departure notice line {:#x} is a maintenance line",
            e.line_addr
        );
    }
    if sched.maint_departed > 0 {
        cov.insert("snoop_flush_departure_notice");
    }
    assert_eq!(sched.maint_done, 12, "all maintenance ops complete");
    cov.insert("maintenance_snoop_clean_flush");
    // Final resident bytes equal the model for every line.
    for (&line, bytes) in &chk.model {
        let peek = rig.dut.borrow().peek_line(line).map(|(b, _)| b);
        assert_eq!(
            peek.as_ref(),
            Some(bytes),
            "final resident bytes line {line:#x}"
        );
    }
    cov.insert("final_model_matches_resident");

    // Fairness: balanced assignment must complete balanced,
    // and no lane's worst latency may exceed the bound (the
    // per-load bound already asserts this; record the skew).
    let lane_min = *chk.lane_load_done.iter().min().unwrap();
    let lane_max = *chk.lane_load_done.iter().max().unwrap();
    assert!(
        lane_max - lane_min <= 2,
        "seed {seed:#x} lane completion skew {} vs {}",
        lane_min,
        lane_max
    );
    assert!(
        chk.lane_paired_done.iter().all(|&n| n >= 12),
        "paired completions per lane"
    );
    // Mean latency fairness: no lane's mean may exceed 1.5x
    // the best lane's mean plus half a cycle of slack.
    let means: Vec<u64> = (0..N_RD)
        .map(|l| chk.lane_lat_sum[l] * 100 / chk.lane_load_done[l] as u64)
        .collect();
    assert!(
        *means.iter().max().unwrap() <= means.iter().min().unwrap() * 3 / 2 + 50,
        "seed {seed:#x} lane mean latency x100 {means:?}"
    );
    cov.insert("fairness_lane_completions");

    // RAM counters. Data 1RW violations must stay zero
    // under this contention: arbitration separates every
    // refill-commit / drain-merge write bank from the
    // paired fast/pool prior reservations, granted
    // independent reads and the other write (spec 0.2;
    // see the counter comment in l1dcache.rs).
    let perf1 = rig.perf();
    let violations = rig.violations();
    assert_eq!(
        violations, 0,
        "seed {seed:#x} data 1RW violations {violations}"
    );
    cov.insert("onerw_violations_zero");
    assert_eq!(
        perf1.fill_publications - perf0.fill_publications,
        sched.refills_issued,
        "every accepted refill publishes exactly once"
    );
    cov.insert("refill_publication_exactly_once");
    if perf1.ram_port_conflicts > perf0.ram_port_conflicts {
        cov.insert("ram_port_conflict_counted");
    }
    if perf1.data_sector_reads > perf0.data_sector_reads {
        cov.insert("data_sector_reads");
    }
    if perf1.tag_maint_reads > perf0.tag_maint_reads {
        cov.insert("tag_maint_reads");
    }
    if perf1.tag_lane_reads > perf0.tag_lane_reads {
        cov.insert("tag_lane_reads");
    }
    if sched.backpressure > 0 {
        cov.insert("backpressure_retry");
    }
    // Observed concurrency bins from the monitor logs.
    {
        let mut by_cyc: BTreeMap<u64, usize> = BTreeMap::new();
        for (c, _) in &rig.load_resp_log {
            *by_cyc.entry(*c).or_insert(0) += 1;
        }
        if by_cyc.values().any(|&n| n >= 2) {
            cov.insert("multi_completion_same_cycle");
        }
        let mut issue_by_cyc: BTreeMap<u64, BTreeSet<usize>> = BTreeMap::new();
        let mut same_line_lanes: BTreeMap<(u64, u64), BTreeSet<usize>> = BTreeMap::new();
        for &(c, lane, _, line) in &chk.issue_log {
            issue_by_cyc.entry(c).or_default().insert(lane);
            same_line_lanes.entry((c, line)).or_default().insert(lane);
        }
        if issue_by_cyc.values().any(|s| s.len() == N_RD) {
            cov.insert("all_lanes_issue_same_cycle");
        }
        if same_line_lanes.values().any(|s| s.len() == N_RD) {
            cov.insert("same_line_all_lanes_same_cycle");
        }
        if chk.exp_load.values().any(|e| (e.off % 16) + e.size > 16) {
            cov.insert("cross_sector_load");
        }
        let sectors: BTreeSet<usize> = chk.exp_load.values().map(|e| e.off / 16).collect();
        if sectors.len() == 4 {
            cov.insert("all_sectors_loaded");
        }
        let sets: BTreeSet<usize> = chk
            .exp_load
            .values()
            .map(|e| pure::extract_index(e.line, NUM_SETS))
            .collect();
        if sets.len() >= 8 {
            cov.insert("all_pool_sets_loaded");
        }
    }

    let lane_mean_lat_x100 = [
        chk.lane_lat_sum[0] * 100 / chk.lane_load_done[0] as u64,
        chk.lane_lat_sum[1] * 100 / chk.lane_load_done[1] as u64,
        chk.lane_lat_sum[2] * 100 / chk.lane_load_done[2] as u64,
    ];
    Summary {
        cycles: rig.cyc,
        loads: chk.done_load.len(),
        paired: chk.done_paired.len(),
        stores: chk.done_store.len(),
        refills: sched.refills_issued,
        maint: sched.maint_done,
        drains: drains.len(),
        lane_load_done: chk.lane_load_done,
        lane_paired_done: chk.lane_paired_done,
        lane_max_lat: chk.lane_max_lat,
        lane_mean_lat_x100,
        max_load_lat: chk.max_load_lat,
        max_status_lat: chk.max_status_lat,
        max_paired_lat: chk.max_paired_lat,
        max_store_lat: chk.max_store_lat,
        max_maint_ack_lat: sched.max_maint_ack_lat,
        burst_skew,
        random_skew,
        backpressure: sched.backpressure,
        violations,
        perf: L1dRamPerf {
            tag_lane_reads: perf1.tag_lane_reads - perf0.tag_lane_reads,
            tag_maint_reads: perf1.tag_maint_reads - perf0.tag_maint_reads,
            tag_replica_writes: perf1.tag_replica_writes - perf0.tag_replica_writes,
            microtag_reads: perf1.microtag_reads - perf0.microtag_reads,
            microtag_writes: perf1.microtag_writes - perf0.microtag_writes,
            data_sector_reads: perf1.data_sector_reads - perf0.data_sector_reads,
            data_sector_writes: perf1.data_sector_writes - perf0.data_sector_writes,
            data_bank_deferrals: perf1.data_bank_deferrals - perf0.data_bank_deferrals,
            maint_deferrals: perf1.maint_deferrals - perf0.maint_deferrals,
            ram_port_conflicts: perf1.ram_port_conflicts - perf0.ram_port_conflicts,
            fill_publications: perf1.fill_publications - perf0.fill_publications,
        },
        completion_order: chk.completion_order.clone(),
    }
}

#[test]
fn seeded_concurrent_random_contention_fairness() {
    let seeds = [1u64, 0x5eed, 12345, 987_654_321, 20_261_231];
    let mut cov: BTreeSet<&'static str> = BTreeSet::new();
    for seed in seeds {
        let s = run_seed(seed, &mut cov);
        println!(
            "seed {seed:#x}: cycles {} loads {} (lanes {:?}) paired {} (lanes {:?}) stores {} drains {} refills {} maint {} \
             max_lat load {} status {} paired {} store {} maint_ack {} lane_max_lat {:?} lane_mean_lat_x100 {:?} \
             burst_skew {} random_skew {} backpressure {} deferrals {} ram_conflicts {} onerw_violations {} sector_reads {} publications {}",
            s.cycles,
            s.loads,
            s.lane_load_done,
            s.paired,
            s.lane_paired_done,
            s.stores,
            s.drains,
            s.refills,
            s.maint,
            s.max_load_lat,
            s.max_status_lat,
            s.max_paired_lat,
            s.max_store_lat,
            s.max_maint_ack_lat,
            s.lane_max_lat,
            s.lane_mean_lat_x100,
            s.burst_skew,
            s.random_skew,
            s.backpressure,
            s.perf.data_bank_deferrals,
            s.perf.ram_port_conflicts,
            s.violations,
            s.perf.data_sector_reads,
            s.perf.fill_publications,
        );
        // Per-seed shape: burst 54 + directed 3 + random 180.
        assert_eq!(s.loads, 237, "seed {seed:#x} load count");
        assert_eq!(s.paired, 37, "seed {seed:#x} paired count");
        assert_eq!(s.stores, 36, "seed {seed:#x} store count");
        assert_eq!(s.maint, 12, "seed {seed:#x} maint count");
        // 24 queued refills + 8 maintenance re-refills
        // (4 snoop + 4 flush departures).
        assert_eq!(s.refills, 32, "seed {seed:#x} refill count");
    }
    for bin in [
        "same_bank_deferral",
        "reserved_lane_refusal",
        "accept_after_reservation",
        "cross_bank_same_cycle_completion",
        "store_drain_to_pl2",
        "resident_hit_no_pl2_demand",
        "snoop_flush_departure_notice",
        "maintenance_snoop_clean_flush",
        "final_model_matches_resident",
        "fairness_lane_completions",
        "onerw_violations_zero",
        "refill_publication_exactly_once",
        "ram_port_conflict_counted",
        "data_sector_reads",
        "tag_maint_reads",
        "tag_lane_reads",
        "backpressure_retry",
        "multi_completion_same_cycle",
        "all_lanes_issue_same_cycle",
        "same_line_all_lanes_same_cycle",
        "cross_sector_load",
        "all_sectors_loaded",
        "all_pool_sets_loaded",
    ] {
        assert!(cov.contains(bin), "coverage bin unhit: {bin}");
    }
    println!("coverage closed: {} bins", cov.len());
}

#[test]
fn seeded_run_is_deterministic() {
    let mut cov1 = BTreeSet::new();
    let a = run_seed(42, &mut cov1);
    let mut cov2 = BTreeSet::new();
    let b = run_seed(42, &mut cov2);
    assert_eq!(
        a.completion_order, b.completion_order,
        "completion order replays"
    );
    assert_eq!(a.cycles, b.cycles);
    assert_eq!(a.max_load_lat, b.max_load_lat);
    assert_eq!(a.lane_load_done, b.lane_load_done);
    assert_eq!(a.perf, b.perf);
    println!(
        "deterministic replay: {} loads, {} cycles, max_load_lat {}",
        a.loads, a.cycles, a.max_load_lat
    );
}
