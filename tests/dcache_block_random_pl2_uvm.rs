//! UVM-style deterministic seeded random contention and
//! fairness verification of the PL2 block (PL2 spec 2.2
//! local arbitration / aging, 3.7 prefetch, 7 geometry).
//! Block level only: the DUT is `PL2CacheCL` in the
//! 64-set x 2-way geometry of `dcache_struct_aging_uvm` /
//! `dcache_struct_pl2sched_uvm`, driven on its demand,
//! drain/store, maintenance, ICache, MMU, A/D and I/D
//! prefetch ports, with a reactive memory model answering
//! `pl2_mem_req` after a seeded delay.
//!
//! Every cycle the generator offers a seeded random mix
//! from several sources at once (up to three demand loads
//! with distinct idx, one drain/scalar store, one
//! maintenance command, ICache, MMU, A/D, DPF, IPF, plus a
//! due memory response landing in the same cycle), biased
//! toward one hot tag subbank so same-RAM contention is
//! the common case. A scoreboard monitors every response
//! channel: each accepted request must complete exactly
//! once (duplicate or unsolicited responses fail), load /
//! ICache / MMU data must match a resident-line version
//! that was live at the response cycle, writeback data
//! must match a live version, and final quiesced loads
//! must return the exact last-writer value per line.
//! Completion latency is bounded per source, no source
//! may complete zero (or below its fairness floor), load
//! lane/cluster completion skew is bounded, and the 1RW
//! violation probe must stay zero. The generator caps
//! outstanding requests per source inside the admission
//! limits and never overlaps maintenance, A/D and store
//! offers on one line. Coverage bins are
//! sampled from accepted offers and monitor-observed
//! transfers only, and must all close.

use nova::cl::pl2_cache::{
    bind_pl2_service_sink, ExtSnoopResp, IcPrefetchPush, PL2CacheCL, PL2ServiceSinkCL,
    PrefetchFeedback, PrefetchReq, PF_ATTR_CACHEABLE, PF_DEST_ICACHE, PF_DEST_PL2, PF_EV_DELIVERED,
    PF_EV_DROPPED, PF_EV_REJECTED, PF_EV_USEFUL,
};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, ICacheMemReq, ICacheMemResp, L1DPL2LoadReq,
    L1DPL2LoadResp, L1DPL2StoreReq, L1DPL2StoreResp, MMUADResp, MMUADWrite, MMUPL2Req, MMUPL2Resp,
    PL2MemReq, PL2MemResp, PL2RefillPush, CACHE_LINE_ZERO, CBO_CLEAN, CBO_NONE, MEM_TYPE_CACHEABLE,
};
use ratchet::{
    bind, cl_component, cl_impl, Bits, Caller, CompHandle, PendingBatch, Sim, TapReceiver,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

// Source indices for stats / scoreboard keys.
const SRC_LOAD: u8 = 0;
const SRC_STORE: u8 = 1;
const SRC_MAINT: u8 = 2;
const SRC_IC: u8 = 3;
const SRC_MMU: u8 = 4;
const SRC_AD: u8 = 5;
const SRC_DPF: u8 = 6;
const SRC_IPF: u8 = 7;
const SRC_NAMES: [&str; 8] = ["load", "store", "maint", "ic", "mmu", "ad", "dpf", "ipf"];
// Per-source bounded-completion ceilings (cycles from
// acceptance to the monitored completion transfer). The
// reactive memory delay is 1..=4 cycles plus one response
// per cycle of queueing, so miss-path sources carry the
// memory queue in their bound.
const LAT_BOUND: [u64; 8] = [32, 16, 32, 48, 32, 32, 32, 32];
// Per-source fairness floors: minimum completions per
// seed. A source below its floor has been starved by the
// mix even if it eventually completes.
const MIN_COMPLETED: [u64; 8] = [300, 32, 18, 30, 34, 16, 28, 28];

struct Cov(BTreeSet<&'static str>);
impl Cov {
    fn hit(&mut self, bin: &'static str) {
        self.0.insert(bin);
    }
    fn close(&self, bins: &[&'static str]) {
        for b in bins {
            assert!(self.0.contains(b), "coverage bin unhit: {b}");
        }
    }
}

macro_rules! sink {
    ($name:ident, $msg:ty) => {
        #[cl_component]
        struct $name {
            #[state(default = false)]
            pub stall: bool,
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
                for _m in self.q.drain() {}
            }
        }
    };
}
sink!(LoadRespSink, L1DPL2LoadResp);
sink!(StoreRespSink, L1DPL2StoreResp);
sink!(PushSink, PL2RefillPush);
sink!(MemReqSink, PL2MemReq);
sink!(AckSink, CacheCtrlAck);
sink!(IcRespSink, ICacheMemResp);
sink!(MmuRespSink, MMUPL2Resp);
sink!(AdRespSink, MMUADResp);
sink!(FbSink, PrefetchFeedback);
sink!(ExtRespSink, ExtSnoopResp);
sink!(IcPushSink, IcPrefetchPush);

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
fn load_req(addr: u64, idx: usize, lane: usize, order: u64) -> L1DPL2LoadReq {
    L1DPL2LoadReq {
        space: 0,
        order,
        phys_addr: addr,
        size: 8,
        idx,
        memory_type: MEM_TYPE_CACHEABLE,
        cflow_hint: lane,
        ..L1DPL2LoadReq::default()
    }
}
/// Tag-subbank RAM identity of a line in the 64-set
/// C2/K4/U2 geometry: (cluster, bank, subbank).
fn subbank_of(addr: u64) -> (usize, usize, usize) {
    let index = ((addr >> 6) & 63) as usize;
    (index % 2, (index / 2) % 4, (index / 8) % 2)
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
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn pct(&mut self, p: u64) -> bool {
        self.below(100) < p
    }
}

type Dut = PL2CacheCL<64, 2, 16, 4, 4, 4, 8, 3, 4, 32, 2, 4, 8, 2, 4>;

struct H {
    sim: Sim,
    cyc: u64,
    dut: CompHandle<Dut>,
    load_in: Caller<L1DPL2LoadReq, ()>,
    store_in: Caller<L1DPL2StoreReq, ()>,
    ctrl_in: Caller<CacheCtrlCmd, ()>,
    mem_resp_in: Caller<PL2MemResp, ()>,
    ic_in: Caller<ICacheMemReq, ()>,
    mmu_in: Caller<MMUPL2Req, ()>,
    ad_in: Caller<MMUADWrite, ()>,
    ipf_in: Caller<PrefetchReq, ()>,
    dpf_in: Caller<PrefetchReq, ()>,
    load_tap: TapReceiver<L1DPL2LoadResp, ()>,
    store_tap: TapReceiver<L1DPL2StoreResp, ()>,
    mem_tap: TapReceiver<PL2MemReq, ()>,
    ack_tap: TapReceiver<CacheCtrlAck, ()>,
    ic_tap: TapReceiver<ICacheMemResp, ()>,
    mmu_tap: TapReceiver<MMUPL2Resp, ()>,
    ad_tap: TapReceiver<MMUADResp, ()>,
    ipf_fb_tap: TapReceiver<PrefetchFeedback, ()>,
    dpf_fb_tap: TapReceiver<PrefetchFeedback, ()>,
    push_tap: TapReceiver<PL2RefillPush, ()>,
    ic_push_tap: TapReceiver<IcPrefetchPush, ()>,
    load_log: Vec<(u64, L1DPL2LoadResp)>,
    store_log: Vec<(u64, L1DPL2StoreResp)>,
    mem_log: Vec<(u64, PL2MemReq)>,
    ack_log: Vec<(u64, CacheCtrlAck)>,
    ic_log: Vec<(u64, ICacheMemResp)>,
    mmu_log: Vec<(u64, MMUPL2Resp)>,
    ad_log: Vec<(u64, MMUADResp)>,
    ipf_fb_log: Vec<(u64, PrefetchFeedback)>,
    dpf_fb_log: Vec<(u64, PrefetchFeedback)>,
    push_log: Vec<(u64, PL2RefillPush)>,
    ic_push_log: Vec<(u64, IcPrefetchPush)>,
}

impl H {
    fn new() -> Self {
        let mut sim = Sim::new();
        let dut = sim.add_named("pl2", Dut::construct());
        let s_lr = sim.add_named("s_lr", LoadRespSink::construct());
        let s_sr = sim.add_named("s_sr", StoreRespSink::construct());
        let s_push = sim.add_named("s_push", PushSink::construct());
        let s_mem = sim.add_named("s_mem", MemReqSink::construct());
        let s_ack = sim.add_named("s_ack", AckSink::construct());
        let s_ic = sim.add_named("s_ic", IcRespSink::construct());
        let s_mmu = sim.add_named("s_mmu", MmuRespSink::construct());
        let s_ad = sim.add_named("s_ad", AdRespSink::construct());
        let s_ipf = sim.add_named("s_ipf", FbSink::construct());
        let s_dpf = sim.add_named("s_dpf", FbSink::construct());
        let s_ext = sim.add_named("s_ext", ExtRespSink::construct());
        let s_icpush = sim.add_named("s_icpush", IcPushSink::construct());
        let svc = sim.add_named("svc", PL2ServiceSinkCL::construct());
        bind_pl2_service_sink(&dut, &svc);
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.l1d_pl2_load_resp, &s_lr, LoadRespSink::recv_ref());
            bind(&mut d.l1d_pl2_store_resp, &s_sr, StoreRespSink::recv_ref());
            bind(&mut d.pl2_refill_push, &s_push, PushSink::recv_ref());
            bind(&mut d.pl2_mem_req, &s_mem, MemReqSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &s_ack, AckSink::recv_ref());
            bind(&mut d.ic_mem_resp, &s_ic, IcRespSink::recv_ref());
            bind(&mut d.mmu_pl2_resp, &s_mmu, MmuRespSink::recv_ref());
            bind(&mut d.mmu_pl2_ad_resp, &s_ad, AdRespSink::recv_ref());
            bind(&mut d.ipf_feedback, &s_ipf, FbSink::recv_ref());
            bind(&mut d.dpf_feedback, &s_dpf, FbSink::recv_ref());
            bind(&mut d.ext_snoop_resp, &s_ext, ExtRespSink::recv_ref());
            bind(&mut d.ic_prefetch_push, &s_icpush, IcPushSink::recv_ref());
        }
        let load_tap = sim.tap(&dut.borrow().l1d_pl2_load_resp.clone(), "lr");
        let store_tap = sim.tap(&dut.borrow().l1d_pl2_store_resp.clone(), "sr");
        let mem_tap = sim.tap(&dut.borrow().pl2_mem_req.clone(), "mem");
        let ack_tap = sim.tap(&dut.borrow().cache_ctrl_ack.clone(), "ack");
        let ic_tap = sim.tap(&dut.borrow().ic_mem_resp.clone(), "ic");
        let mmu_tap = sim.tap(&dut.borrow().mmu_pl2_resp.clone(), "mmu");
        let ad_tap = sim.tap(&dut.borrow().mmu_pl2_ad_resp.clone(), "ad");
        let ipf_fb_tap = sim.tap(&dut.borrow().ipf_feedback.clone(), "ipf_fb");
        let dpf_fb_tap = sim.tap(&dut.borrow().dpf_feedback.clone(), "dpf_fb");
        let push_tap = sim.tap(&dut.borrow().pl2_refill_push.clone(), "push");
        let ic_push_tap = sim.tap(&dut.borrow().ic_prefetch_push.clone(), "ic_push");
        macro_rules! ext {
            ($req:ty, $callee:ident) => {{
                let mut caller = Caller::<$req, ()>::unbound();
                bind(&mut caller, &dut, Dut::$callee());
                sim.declare_external(&caller);
                caller
            }};
        }
        let load_in = ext!(L1DPL2LoadReq, l1d_pl2_load_req_ref);
        let store_in = ext!(L1DPL2StoreReq, l1d_pl2_store_req_ref);
        let ctrl_in = ext!(CacheCtrlCmd, cache_ctrl_cmd_ref);
        let mem_resp_in = ext!(PL2MemResp, pl2_mem_resp_ref);
        let ic_in = ext!(ICacheMemReq, ic_mem_req_ref);
        let mmu_in = ext!(MMUPL2Req, mmu_pl2_req_ref);
        let ad_in = ext!(MMUADWrite, mmu_pl2_ad_write_ref);
        let ipf_in = ext!(PrefetchReq, ipf_req_ref);
        let dpf_in = ext!(PrefetchReq, dpf_req_ref);
        sim.elaborate().expect("elaborate PL2 random rig");
        H {
            sim,
            cyc: 0,
            dut,
            load_in,
            store_in,
            ctrl_in,
            mem_resp_in,
            ic_in,
            mmu_in,
            ad_in,
            ipf_in,
            dpf_in,
            load_tap,
            store_tap,
            mem_tap,
            ack_tap,
            ic_tap,
            mmu_tap,
            ad_tap,
            ipf_fb_tap,
            dpf_fb_tap,
            push_tap,
            ic_push_tap,
            load_log: Vec::new(),
            store_log: Vec::new(),
            mem_log: Vec::new(),
            ack_log: Vec::new(),
            ic_log: Vec::new(),
            mmu_log: Vec::new(),
            ad_log: Vec::new(),
            ipf_fb_log: Vec::new(),
            dpf_fb_log: Vec::new(),
            push_log: Vec::new(),
            ic_push_log: Vec::new(),
        }
    }
    fn collect(&mut self) {
        let c = self.cyc;
        for ev in self.load_tap.drain() {
            self.load_log.push((c, ev.args));
        }
        for ev in self.store_tap.drain() {
            self.store_log.push((c, ev.args));
        }
        for ev in self.mem_tap.drain() {
            self.mem_log.push((c, ev.args));
        }
        for ev in self.ack_tap.drain() {
            self.ack_log.push((c, ev.args));
        }
        for ev in self.ic_tap.drain() {
            self.ic_log.push((c, ev.args));
        }
        for ev in self.mmu_tap.drain() {
            self.mmu_log.push((c, ev.args));
        }
        for ev in self.ad_tap.drain() {
            self.ad_log.push((c, ev.args));
        }
        for ev in self.ipf_fb_tap.drain() {
            self.ipf_fb_log.push((c, ev.args));
        }
        for ev in self.dpf_fb_tap.drain() {
            self.dpf_fb_log.push((c, ev.args));
        }
        for ev in self.push_tap.drain() {
            self.push_log.push((c, ev.args));
        }
        for ev in self.ic_push_tap.drain() {
            self.ic_push_log.push((c, ev.args));
        }
    }
    fn tick(&mut self) {
        self.sim.tick();
        self.cyc += 1;
        self.collect();
    }
    fn onerw_violations(&self) -> u64 {
        self.dut.borrow().state_sched_1rw_violations.get()
    }
    fn tag_conflicts(&self) -> u64 {
        self.dut.borrow().state_sched_tag_conflicts.get()
    }
    fn data_conflicts(&self) -> u64 {
        self.dut.borrow().state_sched_data_conflicts.get()
    }
    fn svc_deferrals(&self) -> u64 {
        self.dut.borrow().state_sched_svc_deferrals.get()
    }
}

// Resident pool: sets sharing tag subbank RAMs in groups
// of four rows ({0,16,32,48}, {1,17,33,49}, {2,18,8,24}).
const POOL_SETS: [u64; 12] = [0, 16, 32, 48, 1, 17, 33, 49, 2, 18, 8, 24];
// Write domains: 0 read-only, 1 drain/scalar-store,
// 2 A/D. Readers may read any line; writers of one class
// never touch another class's lines, so the version set
// of a line is exact.
const POOL_DOMAIN: [u8; 12] = [0, 1, 2, 0, 1, 2, 0, 1, 2, 0, 1, 2];

struct LineInfo {
    addr: u64,
    domain: u8,
    model_qword: u64,
    versions: Vec<(u64, u64)>, // (accept cycle, qword)
    dirty: bool,
}
impl LineInfo {
    fn model_line(&self) -> CacheLineBytes {
        let mut b = line_seed(self.addr);
        b[..8].copy_from_slice(&self.model_qword.to_le_bytes());
        b
    }
    fn version_live(&self, qword: u64, cyc: u64) -> bool {
        self.versions.iter().any(|&(ac, v)| ac <= cyc && v == qword)
    }
}

#[derive(Clone, Copy)]
struct ColdInfo {
    kind: u8, // SRC_LOAD / SRC_DPF / SRC_IPF
    issued: bool,
    acq_cyc: Option<u64>,
    resp_cyc: Option<u64>,
    dropped: bool,
    push_count: usize,
}

#[derive(Clone, Copy)]
enum Offer {
    Load {
        idx: usize,
        lane: usize,
        addr: u64,
        cold: bool,
        exact: Option<u64>,
        order: u64,
    },
    Store {
        idx: usize,
        addr: u64,
        value: u64,
        scalar: bool,
        order: u64,
    },
    Maint {
        tag: u16,
        addr: u64,
    },
    Ic {
        id: usize,
        addr: u64,
    },
    Mmu {
        id: usize,
        addr: u64,
    },
    Ad {
        id: usize,
        addr: u64,
        expected: u64,
        new: u64,
    },
    Dpf {
        src: usize,
        addr: u64,
    },
    Ipf {
        src: usize,
        addr: u64,
    },
    MemResp {
        req: PL2MemReq,
    },
}
impl Offer {
    fn src(&self) -> Option<u8> {
        match self {
            Offer::Load { .. } => Some(SRC_LOAD),
            Offer::Store { .. } => Some(SRC_STORE),
            Offer::Maint { .. } => Some(SRC_MAINT),
            Offer::Ic { .. } => Some(SRC_IC),
            Offer::Mmu { .. } => Some(SRC_MMU),
            Offer::Ad { .. } => Some(SRC_AD),
            Offer::Dpf { .. } => Some(SRC_DPF),
            Offer::Ipf { .. } => Some(SRC_IPF),
            Offer::MemResp { .. } => None,
        }
    }
    fn addr(&self) -> u64 {
        match *self {
            Offer::Load { addr, .. }
            | Offer::Store { addr, .. }
            | Offer::Maint { addr, .. }
            | Offer::Ic { addr, .. }
            | Offer::Mmu { addr, .. }
            | Offer::Ad { addr, .. }
            | Offer::Dpf { addr, .. }
            | Offer::Ipf { addr, .. } => addr,
            Offer::MemResp { req } => req.paddr,
        }
    }
}

#[derive(Clone, Copy)]
#[allow(dead_code)]
struct Txn {
    issue: u64,
    addr: u64,
    lane: usize,
    cold: bool,
    exact: Option<u64>,
    value: u64,
    scalar: bool,
}

#[derive(Default, Clone, Copy)]
struct Stats {
    offered: u64,
    accepted: u64,
    refused: u64,
    completed: u64,
    lat_sum: u64,
    lat_max: u64,
}

struct Cfg {
    cycles: usize,
    hot_pct: u64,
    pf_pct: u64,
    cold_load_pct: u64,
    // Per-source offer probability (%) and outstanding
    // cap. `base` is the moderate mix the fairness/hot
    // seeds run; the high-intensity seed raises these.
    store_pct: u64,
    maint_pct: u64,
    ic_pct: u64,
    mmu_pct: u64,
    ad_pct: u64,
    load_cap: usize,
    ic_cap: usize,
    mmu_cap: usize,
    ad_cap: usize,
    pf_cap: usize,
}

impl Cfg {
    fn base(cycles: usize, hot_pct: u64, pf_pct: u64, cold_load_pct: u64) -> Self {
        Cfg {
            cycles,
            hot_pct,
            pf_pct,
            cold_load_pct,
            store_pct: 25,
            maint_pct: 15,
            ic_pct: 25,
            mmu_pct: 25,
            ad_pct: 20,
            load_cap: 8,
            ic_cap: 2,
            mmu_cap: 2,
            ad_cap: 1,
            pf_cap: 3,
        }
    }
}

struct Runner {
    h: H,
    rng: Rng,
    cfg: Cfg,
    lines: Vec<LineInfo>,
    cold: BTreeMap<u64, ColdInfo>,
    set_count: [usize; 64],
    outstanding: BTreeMap<(u8, usize), Txn>,
    drain_queue: VecDeque<usize>,
    mem_queue: VecDeque<(u64, PL2MemReq)>,
    stats: [Stats; 8],
    load_lane_done: [u64; 3],
    load_cluster_done: [u64; 2],
    pf_fb_seen: BTreeMap<(u8, usize, u8), usize>,
    pf_history: BTreeMap<(u8, usize), u64>, // (src,id) -> line
    mem_reads: u64,
    mem_writes: u64,
    mem_resident_reads: u64,
    pf_acq_lat_max: u64,
    next_load: usize,
    next_order: u64,
    next_store: usize,
    next_tag: u16,
    next_ic: usize,
    next_mmu: usize,
    next_ad: usize,
    next_dpf: usize,
    next_ipf: usize,
    hot_group: usize,
    verify_phase: bool,
    // Monitor cursors into the harness logs.
    cur: [usize; 11],
}

impl Runner {
    fn new(seed: u64, cfg: Cfg) -> Self {
        let mut lines = Vec::new();
        let mut set_count = [0usize; 64];
        for i in 0..12 {
            let addr = 0x2000 + POOL_SETS[i] * 64;
            set_count[POOL_SETS[i] as usize] += 1;
            let q = extract(&line_seed(addr), 0, 8);
            lines.push(LineInfo {
                addr,
                domain: POOL_DOMAIN[i],
                model_qword: q,
                versions: vec![(0, q)],
                dirty: false,
            });
        }
        let mut rng = Rng(seed | 1);
        let hot_group = (rng.below(3)) as usize;
        Runner {
            h: H::new(),
            rng,
            cfg,
            lines,
            cold: BTreeMap::new(),
            set_count,
            outstanding: BTreeMap::new(),
            drain_queue: VecDeque::new(),
            mem_queue: VecDeque::new(),
            stats: [Stats::default(); 8],
            load_lane_done: [0; 3],
            load_cluster_done: [0; 2],
            pf_fb_seen: BTreeMap::new(),
            pf_history: BTreeMap::new(),
            mem_reads: 0,
            mem_writes: 0,
            mem_resident_reads: 0,
            pf_acq_lat_max: 0,
            next_load: 1000,
            next_order: 100,
            next_store: 2000,
            next_tag: 100,
            next_ic: 3000,
            next_mmu: 4000,
            next_ad: 5000,
            next_dpf: 6000,
            next_ipf: 7000,
            hot_group,
            verify_phase: false,
            cur: [0; 11],
        }
    }

    fn line_idx(&self, addr: u64) -> Option<usize> {
        self.lines.iter().position(|l| l.addr == addr)
    }
    fn out_count(&self, src: u8) -> usize {
        self.outstanding.keys().filter(|&&(s, _)| s == src).count()
    }
    fn out_on_line(&self, addr: u64) -> usize {
        self.outstanding.values().filter(|t| t.addr == addr).count()
    }
    fn fill_outstanding(&self) -> usize {
        self.cold
            .values()
            .filter(|c| c.issued && c.acq_cyc.is_some() && c.resp_cyc.is_none() && !c.dropped)
            .count()
            + self
                .outstanding
                .iter()
                .filter(|&(&(s, _), t)| (s == SRC_DPF || s == SRC_IPF) && t.cold)
                .count()
    }

    /// Sequential demand fills of the resident pool, then
    /// sync monitor cursors past the prefill traffic.
    fn prefill(&mut self) {
        self.h.tick();
        self.h.tick();
        for i in 0..self.lines.len() {
            let addr = self.lines[i].addr;
            let idx = 1 + i;
            let lc = self.h.load_in.clone();
            self.h
                .sim
                .tick_with(|| lc.call(load_req(addr, idx, 0, idx as u64)));
            self.h.cyc += 1;
            self.h.collect();
            let mut req = None;
            for _ in 0..100 {
                if let Some(&(_, r)) = self.h.mem_log.iter().rev().find(|(_, r)| r.paddr == addr) {
                    req = Some(r);
                    break;
                }
                self.h.tick();
            }
            let req = req.expect("prefill mem req");
            let mc = self.h.mem_resp_in.clone();
            self.h.sim.tick_with(|| {
                mc.call(PL2MemResp {
                    id: req.id,
                    data: line_seed(addr),
                    error: false,
                    exok: false,
                })
            });
            self.h.cyc += 1;
            self.h.collect();
            let mut done = false;
            for _ in 0..100 {
                if self.h.load_log.iter().any(|(_, r)| r.idx == idx) {
                    done = true;
                    break;
                }
                self.h.tick();
            }
            assert!(done, "prefill resp {addr:#x}");
            for _ in 0..4 {
                self.h.tick();
            }
        }
        self.cur = [
            self.h.load_log.len(),
            self.h.store_log.len(),
            self.h.mem_log.len(),
            self.h.ack_log.len(),
            self.h.ic_log.len(),
            self.h.mmu_log.len(),
            self.h.ad_log.len(),
            self.h.ipf_fb_log.len(),
            self.h.dpf_fb_log.len(),
            self.h.push_log.len(),
            self.h.ic_push_log.len(),
        ];
    }

    fn pick_resident(&mut self, domain: Option<u8>) -> usize {
        for _ in 0..32 {
            let i = if self.rng.pct(self.cfg.hot_pct) {
                self.hot_group * 4 + (self.rng.below(4) as usize)
            } else {
                self.rng.below(12) as usize
            };
            if domain.is_none() || self.lines[i].domain == domain.unwrap() {
                return i;
            }
        }
        (0..12)
            .find(|&i| domain.is_none() || self.lines[i].domain == domain.unwrap())
            .unwrap()
    }

    fn alloc_cold(&mut self, kind: u8) -> Option<u64> {
        for _ in 0..24 {
            let set = self.rng.below(64) as usize;
            if self.set_count[set] < 2 {
                let addr = 0x8000 + (set as u64) * 64 + (self.set_count[set] as u64) * 0x1000;
                self.set_count[set] += 1;
                self.cold.insert(
                    addr,
                    ColdInfo {
                        kind,
                        issued: false,
                        acq_cyc: None,
                        resp_cyc: None,
                        dropped: false,
                        push_count: 0,
                    },
                );
                return Some(addr);
            }
        }
        None
    }

    fn readable_cold(&self) -> Vec<u64> {
        self.cold
            .iter()
            .filter(|(_, c)| {
                c.issued
                    && !c.dropped
                    && c.kind != SRC_IPF
                    && c.resp_cyc.map_or(false, |rc| self.h.cyc >= rc + 6)
            })
            .map(|(&a, _)| a)
            .collect()
    }

    fn make_load(&mut self, cov: &mut Cov) -> Offer {
        let idx = self.next_load;
        self.next_load += 1;
        let order = self.next_order;
        self.next_order += 1;
        let lane = idx % 3;
        let roll = self.rng.below(100);
        if roll < self.cfg.cold_load_pct && self.fill_outstanding() < 8 {
            if let Some(addr) = self.alloc_cold(SRC_LOAD) {
                cov.hit("cold_demand_miss");
                return Offer::Load {
                    idx,
                    lane,
                    addr,
                    cold: true,
                    exact: Some(extract(&line_seed(addr), 0, 8)),
                    order,
                };
            }
        }
        if roll < self.cfg.cold_load_pct + 12 {
            let rc = self.readable_cold();
            if !rc.is_empty() {
                let addr = rc[(self.rng.below(rc.len() as u64)) as usize];
                return Offer::Load {
                    idx,
                    lane,
                    addr,
                    cold: true,
                    exact: Some(extract(&line_seed(addr), 0, 8)),
                    order,
                };
            }
        }
        let i = self.pick_resident(None);
        let addr = self.lines[i].addr;
        Offer::Load {
            idx,
            lane,
            addr,
            cold: false,
            exact: None,
            order,
        }
    }

    fn complete(&mut self, src: u8, id: usize, cyc: u64, cov: &mut Cov) -> Txn {
        let txn = self.outstanding.remove(&(src, id)).unwrap_or_else(|| {
            panic!(
                "unsolicited/duplicate completion src {} id {id} cyc {cyc}",
                SRC_NAMES[src as usize]
            )
        });
        let lat = cyc - txn.issue;
        let st = &mut self.stats[src as usize];
        st.completed += 1;
        st.lat_sum += lat;
        st.lat_max = st.lat_max.max(lat);
        if lat > 12 {
            cov.hit("aged_completion");
        }
        if src == SRC_LOAD {
            self.load_lane_done[txn.lane] += 1;
            let cluster = ((txn.addr >> 6) & 1) as usize;
            self.load_cluster_done[cluster] += 1;
        }
        txn
    }

    /// Monitor: process every new log entry exactly once.
    fn process(&mut self, cov: &mut Cov) {
        // Load responses.
        let new: Vec<_> = self.h.load_log[self.cur[0]..].to_vec();
        self.cur[0] = self.h.load_log.len();
        for (cyc, r) in new {
            let txn = self.complete(SRC_LOAD, r.idx, cyc, cov);
            assert_eq!(r.fault, 0, "load fault idx {} addr {:#x}", r.idx, txn.addr);
            assert_eq!(r.phys_addr, txn.addr, "load resp addr idx {}", r.idx);
            if let Some(exp) = txn.exact {
                assert_eq!(
                    r.data, exp,
                    "load exact data idx {} addr {:#x}",
                    r.idx, txn.addr
                );
            } else {
                let li = self.line_idx(txn.addr).expect("resident load line");
                assert!(
                    self.lines[li].version_live(r.data, cyc),
                    "load data {:#x} not a live version of {:#x} at cyc {cyc}",
                    r.data,
                    txn.addr
                );
            }
            cov.hit("load_resp");
        }
        // Store responses (scalar stores; drains merge
        // without a response and complete via port-free).
        let new: Vec<_> = self.h.store_log[self.cur[1]..].to_vec();
        self.cur[1] = self.h.store_log.len();
        for (cyc, r) in new {
            let txn = self.complete(SRC_STORE, r.idx, cyc, cov);
            assert!(txn.scalar, "drain idx {} unexpectedly responded", r.idx);
            assert_eq!(r.fault, 0, "store fault idx {}", r.idx);
            cov.hit("scalar_store_resp");
        }
        // Memory requests: classify, check writeback data,
        // enqueue a seeded-delay reactive response.
        let new: Vec<_> = self.h.mem_log[self.cur[2]..].to_vec();
        self.cur[2] = self.h.mem_log.len();
        for (cyc, req) in new {
            let line = req.paddr & !63;
            if req.is_write {
                self.mem_writes += 1;
                cov.hit("writeback");
                if let Some(li) = self.line_idx(line) {
                    let q = extract(&req.data, 0, 8);
                    assert!(
                        self.lines[li].version_live(q, cyc),
                        "writeback data {q:#x} not a live version of {line:#x} at cyc {cyc}"
                    );
                    self.lines[li].dirty = false;
                }
            } else {
                self.mem_reads += 1;
                if let Some(c) = self.cold.get_mut(&line) {
                    if c.acq_cyc.is_some() && c.resp_cyc.is_none() {
                        panic!("duplicate acquisition for cold line {line:#x}");
                    }
                    if c.resp_cyc.is_some() && !c.dropped && !self.verify_phase {
                        panic!("refetch of installed cold line {line:#x} (eviction?)");
                    }
                    c.acq_cyc = Some(cyc);
                    c.resp_cyc = None;
                    if c.kind == SRC_DPF || c.kind == SRC_IPF {
                        cov.hit("pf_acquisition");
                    }
                } else if self.line_idx(line).is_some() {
                    self.mem_resident_reads += 1;
                    cov.hit("resident_read_req");
                    assert!(
                        !self.verify_phase,
                        "resident line {line:#x} refetched in verify phase (eviction?)"
                    );
                } else {
                    panic!("mem read for unknown line {line:#x}");
                }
            }
            let due = cyc + 1 + self.rng.below(4);
            self.mem_queue.push_back((due, req));
        }
        // Maintenance acks.
        let new: Vec<_> = self.h.ack_log[self.cur[3]..].to_vec();
        self.cur[3] = self.h.ack_log.len();
        for (cyc, a) in new {
            let txn = self.complete(SRC_MAINT, a.tag as usize, cyc, cov);
            if let Some(li) = self.line_idx(txn.addr) {
                self.lines[li].dirty = false;
            }
            cov.hit("maint_ack");
        }
        // ICache responses: exact resident line bytes.
        let new: Vec<_> = self.h.ic_log[self.cur[4]..].to_vec();
        self.cur[4] = self.h.ic_log.len();
        for (cyc, r) in new {
            let txn = self.complete(SRC_IC, r.mshr_id, cyc, cov);
            assert!(!r.error, "ic error id {}", r.mshr_id);
            assert_eq!(
                r.data,
                bits_of(&line_seed(txn.addr)),
                "ic data {:#x}",
                txn.addr
            );
            cov.hit("ic_resp");
        }
        // MMU responses: exact seed qword (read-only lines).
        let new: Vec<_> = self.h.mmu_log[self.cur[5]..].to_vec();
        self.cur[5] = self.h.mmu_log.len();
        for (cyc, r) in new {
            let txn = self.complete(SRC_MMU, r.id, cyc, cov);
            assert_eq!(r.fault, 0, "mmu fault id {}", r.id);
            assert_eq!(
                r.data,
                extract(&line_seed(txn.addr), 0, 8),
                "mmu data {:#x}",
                txn.addr
            );
            cov.hit("mmu_resp");
        }
        // A/D responses: CAS must succeed (sole writer).
        let new: Vec<_> = self.h.ad_log[self.cur[6]..].to_vec();
        self.cur[6] = self.h.ad_log.len();
        for (cyc, r) in new {
            let _txn = self.complete(SRC_AD, r.id, cyc, cov);
            assert!(
                r.success && r.fault == 0,
                "ad resp id {} success {} fault {}",
                r.id,
                r.success,
                r.fault
            );
            cov.hit("ad_resp");
        }
        // Prefetch feedback.
        for (src, log_idx) in [(SRC_IPF, 7usize), (SRC_DPF, 8usize)] {
            let new: Vec<_> = if src == SRC_IPF {
                self.h.ipf_fb_log[self.cur[log_idx]..].to_vec()
            } else {
                self.h.dpf_fb_log[self.cur[log_idx]..].to_vec()
            };
            if src == SRC_IPF {
                self.cur[log_idx] = self.h.ipf_fb_log.len();
            } else {
                self.cur[log_idx] = self.h.dpf_fb_log.len();
            }
            for (cyc, fb) in new {
                cov.hit("pf_feedback");
                assert!(
                    self.pf_history.contains_key(&(src, fb.source_id)),
                    "feedback for unknown pf src {} id {}",
                    SRC_NAMES[src as usize],
                    fb.source_id
                );
                let n = self
                    .pf_fb_seen
                    .entry((src, fb.source_id, fb.event))
                    .or_insert(0);
                *n += 1;
                assert!(
                    fb.event == PF_EV_USEFUL || *n <= 1,
                    "duplicate pf feedback src {} id {} event {}",
                    SRC_NAMES[src as usize],
                    fb.source_id,
                    fb.event
                );
                if fb.event == PF_EV_USEFUL {
                    cov.hit("pf_useful");
                }
                if fb.event == PF_EV_DELIVERED {
                    cov.hit("pf_delivered");
                }
                // A dropped/rejected hint completes here if
                // it has not already completed via install
                // or push; delivered completes an IPF that
                // has not pushed yet.
                let terminal = fb.event == PF_EV_DROPPED
                    || fb.event == PF_EV_REJECTED
                    || (src == SRC_IPF && fb.event == PF_EV_DELIVERED);
                if terminal && self.outstanding.contains_key(&(src, fb.source_id)) {
                    let txn = self.complete(src, fb.source_id, cyc, cov);
                    if fb.event == PF_EV_DROPPED || fb.event == PF_EV_REJECTED {
                        cov.hit("pf_dropped");
                        if let Some(c) = self.cold.get_mut(&txn.addr) {
                            c.dropped = true;
                        }
                    }
                }
            }
        }
        // Refill pushes: data must be the seed line.
        let new: Vec<_> = self.h.push_log[self.cur[9]..].to_vec();
        self.cur[9] = self.h.push_log.len();
        for (cyc, p) in new {
            if let Some(li) = self.line_idx(p.line_addr) {
                // Resident push: first qword is a live
                // version, remaining bytes are the seed.
                let q = extract(&p.line_data, 0, 8);
                assert!(
                    self.lines[li].version_live(q, cyc),
                    "refill push qword {q:#x} not a live version of {:#x}",
                    p.line_addr
                );
                assert_eq!(
                    &p.line_data[8..],
                    &line_seed(p.line_addr)[8..],
                    "refill push tail {:#x}",
                    p.line_addr
                );
            } else {
                assert_eq!(
                    p.line_data,
                    line_seed(p.line_addr),
                    "refill push data {:#x}",
                    p.line_addr
                );
            }
            cov.hit("refill_push");
        }
        // ICache prefetch pushes: exactly once per line,
        // exact data/epoch; completes the IPF if pending.
        let new: Vec<_> = self.h.ic_push_log[self.cur[10]..].to_vec();
        self.cur[10] = self.h.ic_push_log.len();
        for (cyc, p) in new {
            cov.hit("ipf_push");
            assert_eq!(
                p.line_data,
                line_seed(p.line_addr),
                "ipf push data {:#x}",
                p.line_addr
            );
            let c = self
                .cold
                .get_mut(&p.line_addr)
                .expect("ipf push known line");
            c.push_count += 1;
            assert_eq!(c.push_count, 1, "duplicate ipf push {:#x}", p.line_addr);
            assert_eq!(p.epoch, {
                let id = self
                    .pf_history
                    .iter()
                    .find(|&(&(s, _), &a)| s == SRC_IPF && a == p.line_addr)
                    .map(|(&(_, id), _)| id)
                    .expect("ipf history for push");
                id as u64
            });
            let pending: Vec<usize> = self
                .outstanding
                .iter()
                .filter(|&(&(s, _), t)| s == SRC_IPF && t.addr == p.line_addr)
                .map(|(&(_, id), _)| id)
                .collect();
            for id in pending {
                self.complete(SRC_IPF, id, cyc, cov);
            }
        }
    }

    fn mem_resp_data(&self, req: &PL2MemReq) -> CacheLineBytes {
        let line = req.paddr & !63;
        if req.is_write {
            return line_seed(line);
        }
        if let Some(li) = self.line_idx(line) {
            return self.lines[li].model_line();
        }
        line_seed(line)
    }

    /// Present one cycle of offers (shuffled presentation
    /// order), record acceptances into the scoreboard,
    /// then run the monitor.
    fn present(&mut self, mut offers: Vec<Offer>, cov: &mut Cov) -> Vec<bool> {
        // Shuffle presentation order so no source wins by
        // testbench call order.
        for i in (1..offers.len()).rev() {
            let j = (self.rng.below((i + 1) as u64)) as usize;
            offers.swap(i, j);
        }
        let mem_data: Vec<Option<CacheLineBytes>> = offers
            .iter()
            .map(|o| match o {
                Offer::MemResp { req } => Some(self.mem_resp_data(req)),
                _ => None,
            })
            .collect();
        let (lc, sc, cc, mc, ic, mmu, ad, ipf, dpf) = (
            self.h.load_in.clone(),
            self.h.store_in.clone(),
            self.h.ctrl_in.clone(),
            self.h.mem_resp_in.clone(),
            self.h.ic_in.clone(),
            self.h.mmu_in.clone(),
            self.h.ad_in.clone(),
            self.h.ipf_in.clone(),
            self.h.dpf_in.clone(),
        );
        let mut accepted = vec![false; offers.len()];
        {
            let offers_ref = &offers;
            let mem_ref = &mem_data;
            let acc_ref = &mut accepted;
            self.h.sim.tick_with(|| {
                for (i, o) in offers_ref.iter().enumerate() {
                    acc_ref[i] = match *o {
                        Offer::Load {
                            idx,
                            lane,
                            addr,
                            order,
                            ..
                        } => lc.try_call(load_req(addr, idx, lane, order)).is_some(),
                        Offer::Store {
                            idx,
                            addr,
                            value,
                            scalar,
                            order,
                        } => {
                            let req = if scalar {
                                L1DPL2StoreReq {
                                    space: 0,
                                    order,
                                    phys_addr: addr,
                                    size: 8,
                                    data: value,
                                    idx,
                                    cbo_type: CBO_NONE,
                                    memory_type: MEM_TYPE_CACHEABLE,
                                    ..L1DPL2StoreReq::default()
                                }
                            } else {
                                let mut patch = CACHE_LINE_ZERO;
                                patch[..8].copy_from_slice(&value.to_le_bytes());
                                L1DPL2StoreReq {
                                    space: 0,
                                    order,
                                    phys_addr: addr,
                                    size: 64,
                                    idx,
                                    cbo_type: CBO_NONE,
                                    memory_type: MEM_TYPE_CACHEABLE,
                                    line_data: patch,
                                    line_mask: 0xFF,
                                    ..L1DPL2StoreReq::default()
                                }
                            };
                            sc.try_call(req).is_some()
                        }
                        Offer::Maint { tag, addr } => cc
                            .try_call(CacheCtrlCmd {
                                space: 0,
                                op: CBO_CLEAN,
                                line_addr: addr,
                                tag,
                            })
                            .is_some(),
                        Offer::Ic { id, addr } => ic
                            .try_call(ICacheMemReq {
                                space: 0,
                                valid: true,
                                paddr: addr,
                                size: 64,
                                mshr_id: id,
                                tid: 0,
                            })
                            .is_some(),
                        Offer::Mmu { id, addr } => mmu
                            .try_call(MMUPL2Req {
                                space: 0,
                                paddr: addr,
                                size: 8,
                                id,
                            })
                            .is_some(),
                        Offer::Ad {
                            id,
                            addr,
                            expected,
                            new,
                        } => ad
                            .try_call(MMUADWrite {
                                space: 0,
                                paddr: addr,
                                expected_pte: expected,
                                new_pte: new,
                                id,
                            })
                            .is_some(),
                        Offer::Dpf { src, addr } => dpf
                            .try_call(PrefetchReq {
                                space: 0,
                                line_addr: addr,
                                destination: PF_DEST_PL2,
                                attributes: PF_ATTR_CACHEABLE,
                                source_id: src,
                                epoch: 0,
                            })
                            .is_some(),
                        Offer::Ipf { src, addr } => ipf
                            .try_call(PrefetchReq {
                                space: 0,
                                line_addr: addr,
                                destination: PF_DEST_ICACHE,
                                attributes: PF_ATTR_CACHEABLE,
                                source_id: src,
                                epoch: src as u64,
                            })
                            .is_some(),
                        Offer::MemResp { req } => mc
                            .try_call(PL2MemResp {
                                id: req.id,
                                data: mem_ref[i].unwrap(),
                                error: false,
                                exok: false,
                            })
                            .is_some(),
                    };
                }
            });
        }
        self.h.cyc += 1;
        self.h.collect();
        let issue = self.h.cyc;
        // Same-cycle contention coverage from accepted set.
        let acc: Vec<&Offer> = offers
            .iter()
            .zip(accepted.iter())
            .filter(|(_, &a)| a)
            .map(|(o, _)| o)
            .collect();
        let srcs: BTreeSet<u8> = acc.iter().filter_map(|o| o.src()).collect();
        if srcs.len() >= 2 {
            cov.hit("same_cycle_2src");
        }
        if srcs.len() >= 4 {
            cov.hit("same_cycle_4src");
        }
        if srcs.len() >= 6 {
            cov.hit("same_cycle_6src");
        }
        if srcs.len() >= 8 {
            cov.hit("same_cycle_8src");
        }
        let n_loads = acc.iter().filter(|o| o.src() == Some(SRC_LOAD)).count();
        if n_loads >= 3 {
            cov.hit("three_loads_one_cycle");
        }
        if n_loads >= 2 {
            let addrs: Vec<u64> = acc
                .iter()
                .filter(|o| o.src() == Some(SRC_LOAD))
                .map(|o| o.addr())
                .collect();
            if addrs
                .iter()
                .any(|a| addrs.iter().filter(|b| *b == a).count() >= 2)
            {
                cov.hit("same_line_loads");
            }
        }
        let mut by_sub: BTreeMap<(usize, usize, usize), usize> = BTreeMap::new();
        for o in acc.iter().filter(|o| o.src().is_some()) {
            *by_sub.entry(subbank_of(o.addr())).or_insert(0) += 1;
        }
        if by_sub.values().any(|&n| n >= 3) {
            cov.hit("same_subbank_contention");
        }
        let mem_sent = acc.iter().any(|o| matches!(o, Offer::MemResp { .. }));
        if mem_sent && srcs.len() >= 3 {
            cov.hit("mem_resp_with_offers");
        }
        // Scoreboard insertion / model updates.
        for (o, &a) in offers.iter().zip(accepted.iter()) {
            match *o {
                Offer::MemResp { req } => {
                    if a {
                        let line = req.paddr & !63;
                        if !req.is_write {
                            if let Some(c) = self.cold.get_mut(&line) {
                                c.resp_cyc = Some(issue);
                            }
                            // DPF completes at install landing.
                            let pending: Vec<usize> = self
                                .outstanding
                                .iter()
                                .filter(|&(&(s, _), t)| s == SRC_DPF && t.addr == line)
                                .map(|(&(_, id), _)| id)
                                .collect();
                            for id in pending {
                                self.complete(SRC_DPF, id, issue, cov);
                                cov.hit("dpf_install");
                            }
                        }
                    } else {
                        cov.hit("refused_offer");
                        self.mem_queue.push_front((issue + 1, req));
                    }
                }
                _ => {
                    let src = o.src().unwrap();
                    self.stats[src as usize].offered += 1;
                    if !a {
                        self.stats[src as usize].refused += 1;
                        cov.hit("refused_offer");
                        continue;
                    }
                    self.stats[src as usize].accepted += 1;
                    let (id, txn) = match *o {
                        Offer::Load {
                            idx,
                            lane,
                            addr,
                            cold,
                            exact,
                            ..
                        } => {
                            if cold {
                                if let Some(c) = self.cold.get_mut(&addr) {
                                    if c.kind == SRC_LOAD {
                                        c.issued = true;
                                    }
                                }
                            }
                            (
                                idx,
                                Txn {
                                    issue,
                                    addr,
                                    lane,
                                    cold,
                                    exact,
                                    value: 0,
                                    scalar: false,
                                },
                            )
                        }
                        Offer::Store {
                            idx,
                            addr,
                            value,
                            scalar,
                            ..
                        } => {
                            let li = self.line_idx(addr).expect("store resident line");
                            self.lines[li].model_qword = value;
                            self.lines[li].versions.push((issue, value));
                            self.lines[li].dirty = true;
                            if scalar {
                                cov.hit("scalar_store");
                            } else {
                                cov.hit("drain_merge");
                                self.drain_queue.push_back(idx);
                            }
                            (
                                idx,
                                Txn {
                                    issue,
                                    addr,
                                    lane: 0,
                                    cold: false,
                                    exact: None,
                                    value,
                                    scalar,
                                },
                            )
                        }
                        Offer::Maint { tag, addr } => {
                            let li = self.line_idx(addr).expect("maint resident line");
                            if self.lines[li].dirty {
                                cov.hit("maint_dirty");
                            } else {
                                cov.hit("maint_clean");
                            }
                            (
                                tag as usize,
                                Txn {
                                    issue,
                                    addr,
                                    lane: 0,
                                    cold: false,
                                    exact: None,
                                    value: 0,
                                    scalar: false,
                                },
                            )
                        }
                        Offer::Ic { id, addr } => (
                            id,
                            Txn {
                                issue,
                                addr,
                                lane: 0,
                                cold: false,
                                exact: None,
                                value: 0,
                                scalar: false,
                            },
                        ),
                        Offer::Mmu { id, addr } => (
                            id,
                            Txn {
                                issue,
                                addr,
                                lane: 0,
                                cold: false,
                                exact: None,
                                value: 0,
                                scalar: false,
                            },
                        ),
                        Offer::Ad { id, addr, new, .. } => {
                            let li = self.line_idx(addr).expect("ad resident line");
                            self.lines[li].model_qword = new;
                            self.lines[li].versions.push((issue, new));
                            self.lines[li].dirty = true;
                            (
                                id,
                                Txn {
                                    issue,
                                    addr,
                                    lane: 0,
                                    cold: false,
                                    exact: None,
                                    value: new,
                                    scalar: false,
                                },
                            )
                        }
                        Offer::Dpf { src, addr } => {
                            if let Some(c) = self.cold.get_mut(&addr) {
                                c.issued = true;
                            }
                            self.pf_history.insert((SRC_DPF, src), addr);
                            (
                                src,
                                Txn {
                                    issue,
                                    addr,
                                    lane: 0,
                                    cold: true,
                                    exact: None,
                                    value: 0,
                                    scalar: false,
                                },
                            )
                        }
                        Offer::Ipf { src, addr } => {
                            if let Some(c) = self.cold.get_mut(&addr) {
                                c.issued = true;
                            }
                            self.pf_history.insert((SRC_IPF, src), addr);
                            (
                                src,
                                Txn {
                                    issue,
                                    addr,
                                    lane: 0,
                                    cold: true,
                                    exact: None,
                                    value: 0,
                                    scalar: false,
                                },
                            )
                        }
                        Offer::MemResp { .. } => unreachable!(),
                    };
                    assert!(
                        self.outstanding.insert((src, id), txn).is_none(),
                        "duplicate outstanding src {} id {id}",
                        SRC_NAMES[src as usize]
                    );
                }
            }
        }
        self.process(cov);
        // PF acquisition latency accounting.
        let pf_pending: Vec<(u64, u64)> = self
            .outstanding
            .iter()
            .filter(|&(&(s, _), _)| s == SRC_DPF || s == SRC_IPF)
            .map(|(_, t)| (t.addr, t.issue))
            .collect();
        for (addr, iss) in pf_pending {
            if let Some(c) = self.cold.get(&addr) {
                if let Some(acq) = c.acq_cyc {
                    self.pf_acq_lat_max = self.pf_acq_lat_max.max(acq - iss);
                }
            }
        }
        accepted
    }

    fn due_mem_offer(&mut self, force: bool) -> Option<Offer> {
        let pos = if force {
            if self.mem_queue.is_empty() {
                None
            } else {
                Some(0)
            }
        } else {
            self.mem_queue
                .iter()
                .position(|&(due, _)| due <= self.h.cyc)
        }?;
        let (_, req) = self.mem_queue.remove(pos).unwrap();
        Some(Offer::MemResp { req })
    }

    /// Drain completion proxy: a drain merges without a
    /// response; it is complete once the store port is
    /// ready again (held slot freed). Final exact-data
    /// loads prove the merge itself.
    fn drain_complete_check(&mut self, cov: &mut Cov) {
        if !self.drain_queue.is_empty() && self.h.store_in.rdy() {
            let idx = self.drain_queue.pop_front().unwrap();
            self.complete(SRC_STORE, idx, self.h.cyc, cov);
            cov.hit("drain_complete");
        }
    }

    fn writer_conflict(&self, addr: u64, offers: &[Offer]) -> bool {
        // Maintenance, A/D and store offers never overlap
        // on one line (see run() note): the generator
        // retargets instead of presenting that race.
        self.outstanding
            .iter()
            .any(|(&(s, _), t)| (s == SRC_MAINT || s == SRC_AD || s == SRC_STORE) && t.addr == addr)
            || offers.iter().any(|o| {
                matches!(o.src(), Some(SRC_MAINT) | Some(SRC_AD) | Some(SRC_STORE))
                    && o.addr() == addr
            })
    }

    fn gen_cycle(&mut self, cov: &mut Cov, burst: bool) -> Vec<Offer> {
        let mut offers = Vec::new();
        if let Some(m) = self.due_mem_offer(false) {
            offers.push(m);
        }
        // Demand loads: up to three distinct idx.
        let n_loads = if burst {
            3
        } else {
            match self.rng.below(10) {
                0 => 0,
                1..=3 => 1,
                4..=6 => 2,
                _ => 3,
            }
        };
        let load_headroom = self.cfg.load_cap.saturating_sub(self.out_count(SRC_LOAD));
        for _ in 0..n_loads.min(load_headroom) {
            let o = self.make_load(cov);
            if self.out_on_line(o.addr()) >= 3 {
                // Same-line waiter cap: retarget to a
                // resident line with headroom.
                let i = self.pick_resident(None);
                let addr = self.lines[i].addr;
                if let Offer::Load {
                    idx, lane, order, ..
                } = o
                {
                    offers.push(Offer::Load {
                        idx,
                        lane,
                        addr,
                        cold: false,
                        exact: None,
                        order,
                    });
                    continue;
                }
            }
            offers.push(o);
        }
        // Drain / scalar store.
        if (burst || self.rng.pct(self.cfg.store_pct)) && self.h.store_in.rdy() && self.out_count(SRC_STORE) < 2 {
            let mut i = self.pick_resident(Some(1));
            for _ in 0..8 {
                if !self.writer_conflict(self.lines[i].addr, &offers) {
                    break;
                }
                i = self.pick_resident(Some(1));
            }
            let addr = self.lines[i].addr;
            if !self.writer_conflict(addr, &offers) {
                let idx = self.next_store;
                self.next_store += 1;
                let value = 0xD0A1_0000_0000_0000u64 | ((idx as u64) << 8) | (i as u64);
                let scalar = self.rng.pct(50);
                let order = self.next_order;
                self.next_order += 1;
                offers.push(Offer::Store {
                    idx,
                    addr,
                    value,
                    scalar,
                    order,
                });
            }
        }
        // Maintenance.
        if (burst || self.rng.pct(self.cfg.maint_pct)) && self.out_count(SRC_MAINT) == 0 && self.h.ctrl_in.rdy() {
            let mut i = self.pick_resident(None);
            for _ in 0..8 {
                if !self.writer_conflict(self.lines[i].addr, &offers) {
                    break;
                }
                i = self.pick_resident(None);
            }
            let addr = self.lines[i].addr;
            if !self.writer_conflict(addr, &offers) {
                let tag = self.next_tag;
                self.next_tag += 1;
                offers.push(Offer::Maint { tag, addr });
            }
        }
        // ICache (read-only resident lines: exact data).
        if (burst || self.rng.pct(self.cfg.ic_pct)) && self.out_count(SRC_IC) < self.cfg.ic_cap && self.h.ic_in.rdy() {
            let i = self.pick_resident(Some(0));
            let addr = self.lines[i].addr;
            let id = self.next_ic;
            self.next_ic += 1;
            offers.push(Offer::Ic { id, addr });
        }
        // MMU read (read-only resident lines).
        if (burst || self.rng.pct(self.cfg.mmu_pct)) && self.out_count(SRC_MMU) < self.cfg.mmu_cap && self.h.mmu_in.rdy() {
            let i = self.pick_resident(Some(0));
            let addr = self.lines[i].addr;
            let id = self.next_mmu;
            self.next_mmu += 1;
            offers.push(Offer::Mmu { id, addr });
        }
        // A/D CAS (sole-writer lines, one per line).
        if (burst || self.rng.pct(self.cfg.ad_pct)) && self.out_count(SRC_AD) < self.cfg.ad_cap && self.h.ad_in.rdy() {
            let mut i = self.pick_resident(Some(2));
            for _ in 0..8 {
                if !self.writer_conflict(self.lines[i].addr, &offers) {
                    break;
                }
                i = self.pick_resident(Some(2));
            }
            let addr = self.lines[i].addr;
            if !self.writer_conflict(addr, &offers) {
                let expected = self.lines[i].model_qword;
                let id = self.next_ad;
                self.next_ad += 1;
                offers.push(Offer::Ad {
                    id,
                    addr,
                    expected,
                    new: expected ^ 0xC0,
                });
            }
        }
        // DPF to a cold line (installs in PL2).
        if (burst || self.rng.pct(self.cfg.pf_pct))
            && self.out_count(SRC_DPF) < self.cfg.pf_cap
            && self.fill_outstanding() < 8
            && self.h.dpf_in.rdy()
        {
            if let Some(addr) = self.alloc_cold(SRC_DPF) {
                let src = self.next_dpf;
                self.next_dpf += 1;
                offers.push(Offer::Dpf { src, addr });
            }
        }
        // IPF to a cold line (push to ICache).
        if (burst || self.rng.pct(self.cfg.pf_pct))
            && self.out_count(SRC_IPF) < self.cfg.pf_cap
            && self.fill_outstanding() < 8
            && self.h.ipf_in.rdy()
        {
            if let Some(addr) = self.alloc_cold(SRC_IPF) {
                let src = self.next_ipf;
                self.next_ipf += 1;
                offers.push(Offer::Ipf { src, addr });
            }
        }
        offers
    }

    fn dump_dut(&self) -> String {
        let d = self.h.dut.borrow();
        let mshr: Vec<_> = d
            .state_mshr
            .iter()
            .enumerate()
            .filter(|(_, m)| m.valid)
            .map(|(i, m)| {
                (
                    i,
                    m.line_addr,
                    m.state,
                    m.num_waiters,
                    m.pf_kind,
                    m.mem_id,
                    m.push_needed,
                    m.push_done,
                )
            })
            .collect();
        let svc: Vec<_> = d
            .state_svc
            .iter()
            .enumerate()
            .filter(|(_, e)| e.valid)
            .map(|(i, e)| {
                (
                    i,
                    e.kind,
                    e.id,
                    e.paddr,
                    e.done,
                    e.merged_waiting,
                    e.fill_waiting,
                    e.accept_cycle,
                )
            })
            .collect();
        let ad: Vec<_> = d
            .state_ad
            .iter()
            .filter(|e| e.valid)
            .map(|e| (e.id, e.paddr, e.done, e.success, e.accept_cycle))
            .collect();
        let snoop: Vec<_> = d
            .state_snoop
            .iter()
            .enumerate()
            .filter(|(_, e)| e.valid)
            .map(|(i, e)| {
                (
                    i,
                    e.kind,
                    e.stage,
                    e.line_addr,
                    e.sent_i,
                    e.sent_d,
                    e.ack_i,
                    e.ack_d,
                    e.release_needed,
                    e.release_sent,
                    e.release_acked,
                )
            })
            .collect();
        let perm: Vec<_> = d
            .state_perm_upg
            .iter()
            .enumerate()
            .filter(|(_, e)| e.valid)
            .map(|(i, e)| (i, e.line_addr, e.sent, e.upgrade_id))
            .collect();
        let wb: Vec<_> = d
            .state_wb_buf
            .iter()
            .filter(|e| e.valid)
            .map(|e| (e.line_addr, e.mem_id, e.issued, e.retain))
            .collect();
        let push: Vec<_> = d
            .state_push_q
            .iter()
            .filter(|e| e.valid)
            .map(|e| (e.line_addr, e.data_ready, e.enq_cycle))
            .collect();
        let tok: Vec<_> = d
            .state_resp_tok
            .iter()
            .filter(|e| e.valid)
            .map(|e| {
                (
                    e.kind,
                    e.idx,
                    e.phys_addr,
                    e.ready_cycle,
                    e.stage,
                    e.stage_due,
                    e.gate_wb,
                    e.gate_ok,
                )
            })
            .collect();
        format!("mshr {mshr:?} svc {svc:?} ad {ad:?} snoop {snoop:?} perm {perm:?} wb {wb:?} push {push:?} tok {tok:?} losses load {:?} ctrl {} store {} cycle {}",
            d.state_sched_load_losses, d.state_sched_ctrl_losses, d.state_sched_store_losses, d.state_cycle)
    }

    fn quiesce(&mut self, cov: &mut Cov) -> u64 {
        let start = self.h.cyc;
        let mut quiet = 0usize;
        for _ in 0..500 {
            self.drain_complete_check(cov);
            if self.outstanding.is_empty() && self.mem_queue.is_empty() {
                quiet += 1;
                if quiet >= 6 {
                    break;
                }
                self.present(Vec::new(), cov);
                continue;
            }
            quiet = 0;
            let mut offers = Vec::new();
            if let Some(m) = self.due_mem_offer(true) {
                offers.push(m);
            }
            self.present(offers, cov);
        }
        assert!(
            self.outstanding.is_empty() && self.mem_queue.is_empty(),
            "quiesce timeout cyc {}: outstanding {:?} mem_queue {} dut {} mem_log_tail {:?} load_tail {:?} ack_tail {:?}",
            self.h.cyc,
            self.outstanding
                .iter()
                .map(|(&(s, id), t)| (SRC_NAMES[s as usize], id, t.addr, t.issue, t.cold, t.scalar))
                .collect::<Vec<_>>(),
            self.mem_queue.len(),
            self.dump_dut(),
            &self.h.mem_log[self.h.mem_log.len().saturating_sub(6)..],
            &self.h.load_log[self.h.load_log.len().saturating_sub(4)..],
            &self.h.ack_log[self.h.ack_log.len().saturating_sub(4)..],
        );
        self.h.cyc - start
    }

    fn verify_line(&mut self, addr: u64, exact: u64, cold: bool, cov: &mut Cov) {
        let idx = self.next_load;
        self.next_load += 1;
        let lane = idx % 3;
        let resident_reads_before = self.mem_resident_reads;
        let order = self.next_order;
        self.next_order += 1;
        let acc = self.present(
            vec![Offer::Load {
                idx,
                lane,
                addr,
                cold,
                exact: Some(exact),
                order,
            }],
            cov,
        );
        assert!(acc[0], "verify load refused {addr:#x}");
        for _ in 0..200 {
            if !self.outstanding.contains_key(&(SRC_LOAD, idx)) {
                break;
            }
            let mut offers = Vec::new();
            if let Some(m) = self.due_mem_offer(true) {
                offers.push(m);
            }
            self.present(offers, cov);
        }
        assert!(
            !self.outstanding.contains_key(&(SRC_LOAD, idx)),
            "verify load timeout {addr:#x}"
        );
        if !cold {
            assert_eq!(
                self.mem_resident_reads, resident_reads_before,
                "resident verify load refetched {addr:#x}"
            );
        }
        cov.hit("verify_exact");
    }

    fn run(&mut self, seed: u64, cov: &mut Cov) {
        println!("seed {seed:#x} start hot_group {}", self.hot_group);
        self.prefill();
        // Directed all-source burst on the hot subbank:
        // every source accepted in one cycle.
        let offers = self.gen_cycle(cov, true);
        let n_src = offers
            .iter()
            .filter_map(|o| o.src())
            .collect::<BTreeSet<_>>()
            .len();
        assert_eq!(n_src, 8, "directed burst offers all eight sources");
        self.present(offers, cov);
        // Seeded random contention; periodic bursts.
        for cycle in 0..self.cfg.cycles {
            self.drain_complete_check(cov);
            let burst = cycle % 40 == 39;
            let offers = self.gen_cycle(cov, burst);
            self.present(offers, cov);
        }
        let quiesce_cycles = self.quiesce(cov);
        assert!(
            quiesce_cycles <= 200,
            "bounded quiesce: {quiesce_cycles} cycles"
        );
        cov.hit("bounded_quiesce");
        // Final exact-data verification of every resident
        // line (last-writer value) and every issued cold
        // demand/DPF line (seed value).
        self.verify_phase = true;
        let resident: Vec<(u64, u64)> =
            self.lines.iter().map(|l| (l.addr, l.model_qword)).collect();
        for (addr, exact) in resident {
            self.verify_line(addr, exact, false, cov);
        }
        let cold_lines: Vec<u64> = self
            .cold
            .iter()
            .filter(|(_, c)| c.issued && c.kind != SRC_IPF)
            .map(|(&a, _)| a)
            .collect();
        for addr in cold_lines {
            self.verify_line(addr, extract(&line_seed(addr), 0, 8), true, cov);
        }
        self.verify_phase = false;
        let _ = self.quiesce(cov);
        // IPF lines: exactly one push unless dropped.
        for (&addr, c) in self.cold.iter() {
            if c.issued && c.kind == SRC_IPF && !c.dropped {
                assert_eq!(c.push_count, 1, "ipf line {addr:#x} push count");
            }
        }
        // Exactly-once + fairness + bounded latency.
        assert!(
            self.outstanding.is_empty(),
            "outstanding at end: {:?}",
            self.outstanding.keys().collect::<Vec<_>>()
        );
        let mut means = Vec::new();
        for src in 0..8u8 {
            let st = self.stats[src as usize];
            assert_eq!(
                st.accepted, st.completed,
                "src {} accepted {} completed {}",
                SRC_NAMES[src as usize], st.accepted, st.completed
            );
            assert!(
                st.completed >= MIN_COMPLETED[src as usize],
                "src {} starved: completed {} < floor {}",
                SRC_NAMES[src as usize],
                st.completed,
                MIN_COMPLETED[src as usize]
            );
            assert!(
                st.lat_max <= LAT_BOUND[src as usize],
                "src {} max latency {} > bound {}",
                SRC_NAMES[src as usize],
                st.lat_max,
                LAT_BOUND[src as usize]
            );
            means.push(st.lat_sum as f64 / st.completed.max(1) as f64);
        }
        cov.hit("fairness_no_zero");
        cov.hit("bounded_latency");
        let mean_max = means.iter().cloned().fold(0.0f64, f64::max);
        let mean_min = means.iter().cloned().fold(f64::INFINITY, f64::min);
        assert!(
            mean_max <= mean_min * 8.0 + 8.0,
            "mean latency skew: min {mean_min:.1} max {mean_max:.1}"
        );
        cov.hit("latency_skew_bounded");
        // Load lane / cluster fairness.
        let lane_min = *self.load_lane_done.iter().min().unwrap();
        let lane_max = *self.load_lane_done.iter().max().unwrap();
        assert!(
            lane_min > 0,
            "a load lane completed zero: {:?}",
            self.load_lane_done
        );
        assert!(
            lane_max <= lane_min * 8 / 5 + 8,
            "load lane skew: {:?}",
            self.load_lane_done
        );
        cov.hit("lane_fairness");
        let load_total: u64 = self.load_cluster_done.iter().sum();
        for cl in 0..2 {
            assert!(
                self.load_cluster_done[cl] * 100 >= load_total * 15,
                "cluster {cl} load share too low: {:?}",
                self.load_cluster_done
            );
        }
        cov.hit("cluster_fairness");
        assert!(
            self.pf_acq_lat_max <= 32,
            "pf acquisition latency {}",
            self.pf_acq_lat_max
        );
        // Contention actually happened; 1RW never violated.
        assert_eq!(self.h.onerw_violations(), 0, "1RW violations");
        cov.hit("onerw_zero");
        assert!(self.h.tag_conflicts() > 0, "no tag contention observed");
        cov.hit("tag_contention");
        assert!(self.h.svc_deferrals() > 0, "no service deferrals observed");
        cov.hit("svc_deferral");
        println!(
            "seed {seed:#x} cycles {} quiesce {} mem r/w {}/{} resident_reads {} \
             tag_conf {} data_conf {} svc_def {} pf_acq_max {} lanes {:?} clusters {:?}",
            self.h.cyc,
            quiesce_cycles,
            self.mem_reads,
            self.mem_writes,
            self.mem_resident_reads,
            self.h.tag_conflicts(),
            self.h.data_conflicts(),
            self.h.svc_deferrals(),
            self.pf_acq_lat_max,
            self.load_lane_done,
            self.load_cluster_done,
        );
        for src in 0..8u8 {
            let st = self.stats[src as usize];
            println!(
                "  {:<5} offered {} accepted {} refused {} completed {} lat_max {} lat_mean {:.1}",
                SRC_NAMES[src as usize],
                st.offered,
                st.accepted,
                st.refused,
                st.completed,
                st.lat_max,
                st.lat_sum as f64 / st.completed.max(1) as f64
            );
        }
    }
}

const BINS: &[&str] = &[
    "same_cycle_2src",
    "same_cycle_4src",
    "same_cycle_6src",
    "same_cycle_8src",
    "three_loads_one_cycle",
    "same_line_loads",
    "same_subbank_contention",
    "mem_resp_with_offers",
    "cold_demand_miss",
    "load_resp",
    "scalar_store",
    "scalar_store_resp",
    "drain_merge",
    "drain_complete",
    "maint_dirty",
    "maint_clean",
    "maint_ack",
    "ic_resp",
    "mmu_resp",
    "ad_resp",
    "pf_acquisition",
    "dpf_install",
    "ipf_push",
    "pf_feedback",
    "writeback",
    "refused_offer",
    "aged_completion",
    "bounded_quiesce",
    "verify_exact",
    "fairness_no_zero",
    "bounded_latency",
    "latency_skew_bounded",
    "lane_fairness",
    "cluster_fairness",
    "onerw_zero",
    "tag_contention",
    "svc_deferral",
];

#[test]
fn random_contention_fairness_seeds() {
    let mut cov = Cov(BTreeSet::new());
    for seed in [
        0x9E37_79B9_7F4A_7C15u64,
        0xD1B5_4A32_D192_ED03,
        0x8CB9_2C61_0632_6C8F,
        0xA24B_AED4_963E_E407,
    ] {
        let mut r = Runner::new(
            seed,
            Cfg::base(240, 25, 16, 10),
        );
        r.run(seed, &mut cov);
    }
    cov.close(BINS);
}

#[test]
fn random_contention_hot_subbank_seeds() {
    let mut cov = Cov(BTreeSet::new());
    for seed in [0x1656_67B1_9E37_79F9u64, 0x27D4_EB2F_1656_67C5] {
        let mut r = Runner::new(
            seed,
            Cfg::base(200, 40, 22, 14),
        );
        r.run(seed, &mut cov);
    }
    cov.close(BINS);
}

#[test]
fn random_contention_high_intensity_seed() {
    // Sustained high intensity on one hot subbank: the
    // mix that wedged the structural scheduler (aged
    // claims blocking their own prerequisites, loss
    // counters saturated, service/MSHR never done).
    let mut cov = Cov(BTreeSet::new());
    let seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut r = Runner::new(
        seed,
        Cfg {
            store_pct: 45,
            maint_pct: 30,
            ic_pct: 45,
            mmu_pct: 45,
            ad_pct: 35,
            load_cap: 12,
            ic_cap: 3,
            mmu_cap: 3,
            ad_cap: 2,
            pf_cap: 5,
            ..Cfg::base(600, 70, 22, 14)
        },
    );
    r.run(seed, &mut cov);
    cov.close(BINS);
}
