//! FO4 stage-split cycle checks for the PL2 hit pipeline
//! (spec 4.1 C5 capture / C6 byte select / C7 route) and the
//! return scan (spec 4.2 age order, width R; 2.2/7.2
//! AgeLimit). The split registers tag/way, data capture,
//! transient resolve, byte select and the age-ordered return
//! queue inside the existing accept-to-ready window; these
//! tests pin the externally visible schedule to the
//! pre-split characterisation: hit response at exactly
//! accept+L2_LAT, miss response floor accept+L2_LAT, return
//! width R per cycle, oldest ready_cycle first under backlog
//! (including low-slot reuse), exactly once, and store/ack
//! tokens emitting in their ready cycle even while the load
//! return channel is stalled.

use nova::cl::pl2_cache::{bind_pl2_service_sink, PL2CacheCL, PL2ServiceSinkCL};
use nova::cl::pl2_chi::{work_rank, WorkClass, PRODUCTION_PROFILE};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, DcacheBankByte, L1DPL2LoadReq, L1DPL2LoadResp,
    L1DPL2StoreReq, L1DPL2StoreResp, PL2MemReq, PL2MemResp, PL2RefillPush, CACHE_LINE_ZERO,
    CBO_CLEAN, CBO_NONE, DCACHE_BANK_MAP_EMPTY, MEM_TYPE_CACHEABLE,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim, TapReceiver};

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

// 64 sets x 2 ways, 16 MSHRs, N_RD=3 (spec R), L2_LAT=4: the
// shortest ordinary window in use, so the stage split has the
// least slack (tag T, data/resolve T+1, select T+2, route T+4).
type Dut = PL2CacheCL<64, 2, 16, 4, 4, 4, 8, 3, 4, 32, 2, 4, 8, 2, 4>;
const LAT: u64 = 4;

struct H {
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
    load_resp_sink: CompHandle<LoadRespSink>,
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
        let svc = sim.add_named("svc", PL2ServiceSinkCL::construct());
        bind_pl2_service_sink(&dut, &svc);
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.l1d_pl2_load_resp, &s_lr, LoadRespSink::recv_ref());
            bind(&mut d.l1d_pl2_store_resp, &s_sr, StoreRespSink::recv_ref());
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
                bind(&mut caller, &dut, Dut::$callee());
                sim.declare_external(&caller);
                caller
            }};
        }
        let load_in = ext!(L1DPL2LoadReq, l1d_pl2_load_req_ref);
        let store_in = ext!(L1DPL2StoreReq, l1d_pl2_store_req_ref);
        let ctrl_in = ext!(CacheCtrlCmd, cache_ctrl_cmd_ref);
        let mem_resp_in = ext!(PL2MemResp, pl2_mem_resp_ref);
        sim.elaborate().expect("elaborate FO4 PL2 rig");
        H {
            sim,
            cyc: 0,
            load_in,
            store_in,
            ctrl_in,
            mem_resp_in,
            load_resp_tap,
            store_resp_tap,
            push_tap,
            mem_req_tap,
            ack_tap,
            load_resp_log: Vec::new(),
            store_resp_log: Vec::new(),
            push_log: Vec::new(),
            mem_req_log: Vec::new(),
            ack_log: Vec::new(),
            load_resp_sink: s_lr,
        }
    }
    fn collect(&mut self) {
        let c = self.cyc;
        for ev in self.load_resp_tap.drain() {
            self.load_resp_log.push((c, ev.args));
        }
        for ev in self.store_resp_tap.drain() {
            self.store_resp_log.push((c, ev.args));
        }
        for ev in self.push_tap.drain() {
            self.push_log.push((c, ev.args));
        }
        for ev in self.mem_req_tap.drain() {
            self.mem_req_log.push((c, ev.args));
        }
        for ev in self.ack_tap.drain() {
            self.ack_log.push((c, ev.args));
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
    fn loads(&mut self, reqs: &[L1DPL2LoadReq]) -> u64 {
        let c = self.load_in.clone();
        let rs: Vec<_> = reqs.to_vec();
        self.sim.tick_with(|| {
            for r in &rs {
                c.call(*r);
            }
        });
        self.cyc += 1;
        self.collect();
        self.cyc
    }
    fn hit(&mut self, addr: u64, idx: usize) -> u64 {
        self.loads(&[L1DPL2LoadReq {
            space: 0,
            phys_addr: addr,
            size: 8,
            idx,
            memory_type: MEM_TYPE_CACHEABLE,
            want_refill: false,
            cflow_hint: idx,
            ..L1DPL2LoadReq::default()
        }])
    }
    fn hits3(&mut self, addr: u64, base: usize) -> u64 {
        let reqs: Vec<_> = (0..3)
            .map(|i| L1DPL2LoadReq {
                space: 0,
                phys_addr: addr,
                size: 8,
                idx: base + i,
                memory_type: MEM_TYPE_CACHEABLE,
                want_refill: false,
                cflow_hint: base + i,
                ..L1DPL2LoadReq::default()
            })
            .collect();
        self.loads(&reqs)
    }
    fn resp_of(&self, idx: usize) -> Option<(u64, L1DPL2LoadResp)> {
        self.load_resp_log.iter().rev().find(|(_, r)| r.idx == idx).copied()
    }
    fn wait_resp(&mut self, idx: usize) -> (u64, L1DPL2LoadResp) {
        for _ in 0..100 {
            if let Some(v) = self.resp_of(idx) {
                return v;
            }
            self.tick();
        }
        panic!("timeout resp idx {idx}");
    }
    fn fill(&mut self, line: u64, idx: usize) {
        self.loads(&[L1DPL2LoadReq {
            space: 0,
            phys_addr: line,
            size: 8,
            idx,
            memory_type: MEM_TYPE_CACHEABLE,
            want_refill: true,
            cflow_hint: idx,
            ..L1DPL2LoadReq::default()
        }]);
        let req = self.mem_req_log.last().expect("fill mem req").1;
        assert_eq!(req.paddr, line);
        let c = self.mem_resp_in.clone();
        self.sim.tick_with(|| {
            c.call(PL2MemResp { id: req.id, data: line_seed(line), error: false, exok: false })
        });
        self.cyc += 1;
        self.collect();
        self.wait_resp(idx);
        self.ticks(4);
    }
    fn drain(&mut self, line: u64, mask: u64, data: CacheLineBytes) -> u64 {
        let c = self.store_in.clone();
        self.sim.tick_with(|| {
            c.call(L1DPL2StoreReq {
                space: 0,
                phys_addr: line,
                size: 8,
                cbo_type: CBO_NONE,
                memory_type: MEM_TYPE_CACHEABLE,
                line_data: data,
                line_mask: mask,
                ..L1DPL2StoreReq::default()
            })
        });
        self.cyc += 1;
        self.collect();
        self.cyc
    }
    fn idx_at(&self, cyc: u64, lo: usize) -> Vec<usize> {
        self.load_resp_log
            .iter()
            .filter(|(c, r)| *c == cyc && r.idx >= lo)
            .map(|(_, r)| r.idx)
            .collect()
    }
}

/// Hit schedule is unchanged by the stage split: response at
/// exactly accept+L2_LAT at full R width, cohort after cohort;
/// the refresh push now leaves at the data stage (accept+1),
/// still ahead of the result (spec 3.2: result need not wait
/// for the push, push does not lag the result).
#[test]
fn fo4_pl2_hit_schedule_and_push_stage() {
    let mut h = H::new();
    h.ticks(2);
    h.fill(0x2000, 1);
    let pushes0 = h.push_log.len();
    let t = h.loads(&[L1DPL2LoadReq {
        space: 0,
        phys_addr: 0x2000,
        size: 8,
        idx: 2,
        memory_type: MEM_TYPE_CACHEABLE,
        want_refill: true,
        cflow_hint: 2,
        ..L1DPL2LoadReq::default()
    }]);
    assert!(h.push_log.len() == pushes0, "push waits for the data stage");
    h.tick();
    assert_eq!(h.push_log.len(), pushes0 + 1, "push at accept+1 (data stage)");
    assert_eq!(h.push_log.last().unwrap().0, t + 1);
    assert_eq!(h.push_log.last().unwrap().1.line_data, line_seed(0x2000));
    let (cr, r) = h.wait_resp(2);
    assert_eq!(cr, t + LAT, "hit latency exactly L2_LAT");
    assert_eq!(r.data, extract(&line_seed(0x2000), 0, 8));
    let t1 = h.hits3(0x2000, 10);
    let t2 = h.hits3(0x2000, 13);
    assert_eq!(t2, t1 + 1);
    h.ticks(6);
    assert_eq!(h.idx_at(t1 + LAT, 10), vec![10, 11, 12], "R returns at accept+LAT");
    assert_eq!(h.idx_at(t2 + LAT, 13), vec![13, 14, 15], "next cohort one cycle later");
    for idx in 10..16 {
        assert_eq!(h.load_resp_log.iter().filter(|(_, r)| r.idx == idx).count(), 1);
    }
}

/// Miss schedule unchanged: memory issue in the accept cycle,
/// response floor accept+L2_LAT even when memory answers at
/// once; the following hit is accept+L2_LAT with no traffic.
#[test]
fn fo4_pl2_miss_floor_unchanged() {
    let mut h = H::new();
    h.ticks(2);
    let t = h.hit(0x4000, 1);
    assert_eq!(h.mem_req_log.len(), 1);
    assert_eq!(h.mem_req_log[0].0, t, "miss issues in accept cycle");
    let req = h.mem_req_log[0].1;
    let c = h.mem_resp_in.clone();
    h.sim.tick_with(|| {
        c.call(PL2MemResp { id: req.id, data: line_seed(0x4000), error: false, exok: false })
    });
    h.cyc += 1;
    h.collect();
    let (cr, r) = h.wait_resp(1);
    assert_eq!(cr, t + LAT, "miss resp floor accept+L2_LAT");
    assert_eq!(r.data, extract(&line_seed(0x4000), 0, 8));
    h.ticks(3);
    let t = h.hit(0x4000, 2);
    let (cr, _) = h.wait_resp(2);
    assert_eq!(cr, t + LAT);
    assert_eq!(h.mem_req_log.len(), 1, "hit: no memory traffic");
}

/// Return age order under backlog, including the low-slot
/// reuse inversion: an older held return keeps priority over
/// younger returns that reuse freed low token slots; width R
/// per cycle, exactly once (spec 4.2).
#[test]
fn fo4_pl2_return_age_order_backlog() {
    let mut h = H::new();
    h.ticks(2);
    h.fill(0x2000, 1);
    h.load_resp_sink.borrow_mut().stall = true;
    h.hits3(0x2000, 10);
    h.hit(0x2000, 13);
    h.ticks(8);
    assert!(h.load_resp_log.iter().all(|(_, r)| r.idx < 10), "held by stall");
    h.load_resp_sink.borrow_mut().stall = false;
    let t = h.tick();
    assert_eq!(h.idx_at(t, 10), vec![10, 11, 12], "oldest cohort drains first, width R");
    h.load_resp_sink.borrow_mut().stall = true;
    h.hits3(0x2000, 14);
    h.ticks(8);
    h.load_resp_sink.borrow_mut().stall = false;
    let t = h.tick();
    assert_eq!(h.idx_at(t, 13), vec![13, 14, 15], "oldest held return wins over slot reuse");
    let t = h.tick();
    assert_eq!(h.idx_at(t, 13), vec![16], "remainder next cycle");
    h.ticks(3);
    for idx in 10..17 {
        assert_eq!(
            h.load_resp_log.iter().filter(|(_, r)| r.idx == idx).count(),
            1,
            "exactly once idx {idx}"
        );
    }
}

/// Sustained return throughput: a nine-deep backlog drains at
/// exactly R per cycle in ready order once released.
#[test]
fn fo4_pl2_return_throughput_sustained() {
    let mut h = H::new();
    h.ticks(2);
    h.fill(0x2000, 1);
    h.load_resp_sink.borrow_mut().stall = true;
    for base in [20usize, 23, 26] {
        h.hits3(0x2000, base);
    }
    h.ticks(8);
    h.load_resp_sink.borrow_mut().stall = false;
    let t = h.tick();
    assert_eq!(h.idx_at(t, 20), vec![20, 21, 22]);
    let t = h.tick();
    assert_eq!(h.idx_at(t, 20), vec![23, 24, 25]);
    let t = h.tick();
    assert_eq!(h.idx_at(t, 20), vec![26, 27, 28]);
    h.ticks(2);
    assert_eq!(h.load_resp_log.iter().filter(|(_, r)| r.idx >= 20).count(), 9);
}

/// Transient resolve across stages: a drain merge landing in
/// the accept cycle, in the data-stage cycle, or after byte
/// select is in the hit response (freshness), at the same
/// accept+L2_LAT edge.
#[test]
fn fo4_pl2_hit_freshness_across_stages() {
    let mut h = H::new();
    h.ticks(2);
    h.fill(0x2000, 1);
    let mut patch = CACHE_LINE_ZERO;
    for i in 0..8 {
        patch[i] = 0xA0 + i as u8;
    }
    let t = h.hit(0x2000, 2);
    h.drain(0x2000, 0xFF, patch);
    let (cr, r) = h.wait_resp(2);
    assert_eq!(cr, t + LAT);
    assert_eq!(r.data, extract(&patch, 0, 8), "drain at accept+1 in resp");
    let mut patch2 = CACHE_LINE_ZERO;
    for i in 0..8 {
        patch2[i] = 0xB0 + i as u8;
    }
    let t = h.hit(0x2000, 3);
    h.ticks(2);
    h.drain(0x2000, 0xFF, patch2);
    let (cr, r) = h.wait_resp(3);
    assert_eq!(cr, t + LAT);
    assert_eq!(r.data, extract(&patch2, 0, 8), "drain at accept+3 in resp");
    let mut patch3 = CACHE_LINE_ZERO;
    for i in 0..8 {
        patch3[i] = 0xC0 + i as u8;
    }
    let sc = h.store_in.clone();
    let lc = h.load_in.clone();
    h.sim.tick_with(|| {
        sc.call(L1DPL2StoreReq {
            space: 0,
            phys_addr: 0x2000,
            size: 8,
            cbo_type: CBO_NONE,
            memory_type: MEM_TYPE_CACHEABLE,
            line_data: patch3,
            line_mask: 0xFF,
            ..L1DPL2StoreReq::default()
        });
        lc.call(L1DPL2LoadReq {
            space: 0,
            phys_addr: 0x2000,
            size: 8,
            idx: 4,
            memory_type: MEM_TYPE_CACHEABLE,
            want_refill: false,
            cflow_hint: 4,
            ..L1DPL2LoadReq::default()
        });
    });
    h.cyc += 1;
    h.collect();
    let t = h.cyc;
    let (cr, r) = h.wait_resp(4);
    assert_eq!(cr, t + LAT);
    assert_eq!(r.data, extract(&patch3, 0, 8), "same-tick drain merge in resp");
}

/// Bank-mapped beat select: the registered byte-select stage
/// delivers the scattered beat exactly, at accept+L2_LAT.
#[test]
fn fo4_pl2_bank_map_beat_select() {
    let mut h = H::new();
    h.ticks(2);
    h.fill(0x2000, 1);
    let mut bank_map = DCACHE_BANK_MAP_EMPTY;
    for n in 0..16 {
        bank_map[n] = DcacheBankByte { present: true, bankaddr: ((n * 3) % 4) as u8 };
    }
    let t = h.loads(&[L1DPL2LoadReq {
        space: 0,
        phys_addr: 0x2000,
        size: 8,
        idx: 2,
        memory_type: MEM_TYPE_CACHEABLE,
        want_refill: false,
        cflow_hint: 2,
        bank_map,
        use_bank_map: true,
        ..L1DPL2LoadReq::default()
    }]);
    let (cr, r) = h.wait_resp(2);
    assert_eq!(cr, t + LAT);
    let line = line_seed(0x2000);
    for n in 0..16 {
        assert_eq!(r.beat_data[n], line[n + 16 * bank_map[n].bankaddr as usize], "lane {n}");
    }
}

/// Store/ack tokens keep their ready-cycle emission (the
/// age-ordered queue inserts and routes them in the same
/// cycle they become ready), independent of a stalled load
/// return channel (spec 4.2 per-channel budgets).
#[test]
fn fo4_pl2_store_ack_ready_cycle_emission() {
    let mut h = H::new();
    h.ticks(2);
    h.fill(0x2000, 1);
    h.load_resp_sink.borrow_mut().stall = true;
    h.hits3(0x2000, 10);
    h.ticks(6);
    let sc = h.store_in.clone();
    h.sim.tick_with(|| {
        sc.call(L1DPL2StoreReq {
            space: 0,
            phys_addr: 0x2000,
            size: 8,
            data: 0x5A,
            cbo_type: CBO_NONE,
            idx: 99,
            memory_type: MEM_TYPE_CACHEABLE,
            ..L1DPL2StoreReq::default()
        })
    });
    h.cyc += 1;
    h.collect();
    let t = h.cyc;
    assert!(
        h.store_resp_log.iter().any(|(c, r)| *c == t && r.idx == 99),
        "store resp in its ready cycle despite load stall: {:?}",
        h.store_resp_log
    );
    let cc = h.ctrl_in.clone();
    h.sim.tick_with(|| cc.call(CacheCtrlCmd { space: 0, op: CBO_CLEAN, line_addr: 0x9000, tag: 7 }));
    h.cyc += 1;
    h.collect();
    let t = h.cyc;
    assert!(
        h.ack_log.iter().any(|(c, a)| *c == t && a.tag == 7),
        "ack in its ready cycle despite load stall: {:?}",
        h.ack_log
    );
    assert!(h.load_resp_log.iter().all(|(_, r)| r.idx < 10), "load returns still held");
    h.load_resp_sink.borrow_mut().stall = false;
    let t = h.tick();
    assert_eq!(h.idx_at(t, 10), vec![10, 11, 12]);
}

/// AgeLimit arbitration rank is untouched by the return-queue
/// split (spec 2.2: rank 2 after 8 eligible losses, 7.2).
#[test]
fn fo4_pl2_age_limit_unchanged() {
    assert_eq!(PRODUCTION_PROFILE.age_limit, 8);
    assert_eq!(work_rank(WorkClass::Prefetch, 7, true), 5);
    assert_eq!(work_rank(WorkClass::Prefetch, 8, true), 2);
    assert_eq!(work_rank(WorkClass::Prefetch, 100, false), 5);
}
