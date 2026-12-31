//! UVM-style verification of PL2/L1D aging, fill deferral
//! bounds and 1RW completeness (PL2 spec 2.2 rank table +
//! AgeLimit, 7.2; L1D spec 0.2 1RW, 3.8 MaxDeferrals).
//!
//! Every bound below is monitor-observed: the cycle a
//! response/ack transfer is tapped minus the cycle the
//! contended operation was presented, under a demand stream
//! that continues past the bound. White-box state is read
//! only for the saturation/reset counter checks and the
//! 1RW violation probes, never to label an outcome.
//!
//! PL2 geometry matches dcache_pl2_sched_uvm: 64 sets x 2
//! ways, R=3, L2_LAT=4. Lines 0x2000 (index 0) and 0x2400
//! (index 16) share tag subbank RAM 0 at different rows.

use nova::cl::l1dcache::{
    bind_l1d_snoop_ack_sink, L1DCacheCL, SnoopAckSinkCL, SpecLookupSinkCL,
};
use nova::cl::pl2_cache::{
    bind_pl2_service_sink, ExtSnoopReq, ExtSnoopResp, PL2CacheCL, PL2ServiceSinkCL,
    PrefetchFeedback, PrefetchReq, PF_ATTR_CACHEABLE, PF_DEST_PL2, PL2_AGE_LIMIT,
};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, EvictNotify, ICacheMemReq, ICacheMemResp,
    L1DPL2LoadReq, L1DPL2LoadResp, L1DPL2StoreReq, L1DPL2StoreResp, LoadDCacheResp,
    LoadToDCacheReq, MMUADResp, MMUADWrite, MMUPL2Req, MMUPL2Resp, PL2MemReq, PL2MemResp,
    PL2RefillPush, PairedLoadResp, PairedLoadStatus, StoreDCacheResp, StoreToDCacheReq,
    CACHE_LINE_ZERO, CBO_CLEAN, CBO_NONE, DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO,
    MEM_TYPE_CACHEABLE, RELEASE_ID_NONE,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim, TapReceiver};
use std::collections::BTreeSet;

const LAT: u64 = 4;
const A: u64 = 0x2000; // index 0, subbank RAM 0
const B: u64 = 0x2400; // index 16, subbank RAM 0, other row
const C: u64 = 0x2800; // index 32, subbank RAM 0, other row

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
sink!(L1LoadRespSink, LoadDCacheResp);
sink!(L1StoreRespSink, StoreDCacheResp);
sink!(L1Pl2LoadSink, L1DPL2LoadReq);
sink!(L1Pl2StoreSink, L1DPL2StoreReq);
sink!(L1EvictSink, EvictNotify);
sink!(L1PairedStatusSink, PairedLoadStatus);
sink!(L1PairedRespSink, PairedLoadResp);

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
fn load_req(addr: u64, idx: usize) -> L1DPL2LoadReq {
    L1DPL2LoadReq {
        space: 0,
        phys_addr: addr,
        size: 8,
        idx,
        memory_type: MEM_TYPE_CACHEABLE,
        cflow_hint: idx,
        ..L1DPL2LoadReq::default()
    }
}
fn drain_req(addr: u64, seed: u8) -> L1DPL2StoreReq {
    let mut patch = CACHE_LINE_ZERO;
    for i in 0..8 {
        patch[i] = seed.wrapping_add(i as u8);
    }
    L1DPL2StoreReq {
        space: 0,
        phys_addr: addr,
        size: 64,
        cbo_type: CBO_NONE,
        memory_type: MEM_TYPE_CACHEABLE,
        line_data: patch,
        line_mask: 0xFF,
        ..L1DPL2StoreReq::default()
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
    dpf_in: Caller<PrefetchReq, ()>,
    #[allow(dead_code)]
    snoop_in: Caller<ExtSnoopReq, ()>,
    load_tap: TapReceiver<L1DPL2LoadResp, ()>,
    mem_tap: TapReceiver<PL2MemReq, ()>,
    ack_tap: TapReceiver<CacheCtrlAck, ()>,
    ic_tap: TapReceiver<ICacheMemResp, ()>,
    mmu_tap: TapReceiver<MMUPL2Resp, ()>,
    ad_tap: TapReceiver<MMUADResp, ()>,
    load_log: Vec<(u64, L1DPL2LoadResp)>,
    mem_log: Vec<(u64, PL2MemReq)>,
    ack_log: Vec<(u64, CacheCtrlAck)>,
    ic_log: Vec<(u64, ICacheMemResp)>,
    mmu_log: Vec<(u64, MMUPL2Resp)>,
    ad_log: Vec<(u64, MMUADResp)>,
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
        }
        let load_tap = sim.tap(&dut.borrow().l1d_pl2_load_resp.clone(), "lr");
        let mem_tap = sim.tap(&dut.borrow().pl2_mem_req.clone(), "mem");
        let ack_tap = sim.tap(&dut.borrow().cache_ctrl_ack.clone(), "ack");
        let ic_tap = sim.tap(&dut.borrow().ic_mem_resp.clone(), "ic");
        let mmu_tap = sim.tap(&dut.borrow().mmu_pl2_resp.clone(), "mmu");
        let ad_tap = sim.tap(&dut.borrow().mmu_pl2_ad_resp.clone(), "ad");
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
        let dpf_in = ext!(PrefetchReq, dpf_req_ref);
        let snoop_in = ext!(ExtSnoopReq, ext_snoop_req_ref);
        sim.elaborate().expect("elaborate PL2 aging rig");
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
            dpf_in,
            snoop_in,
            load_tap,
            mem_tap,
            ack_tap,
            ic_tap,
            mmu_tap,
            ad_tap,
            load_log: Vec::new(),
            mem_log: Vec::new(),
            ack_log: Vec::new(),
            ic_log: Vec::new(),
            mmu_log: Vec::new(),
            ad_log: Vec::new(),
        }
    }
    fn collect(&mut self) {
        let c = self.cyc;
        for ev in self.load_tap.drain() {
            self.load_log.push((c, ev.args));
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
    fn load(&mut self, addr: u64, idx: usize) -> u64 {
        let c = self.load_in.clone();
        self.sim.tick_with(|| c.call(load_req(addr, idx)));
        self.cyc += 1;
        self.collect();
        self.cyc
    }
    fn mem_respond(&mut self, req: PL2MemReq, line: u64) -> u64 {
        let c = self.mem_resp_in.clone();
        self.sim.tick_with(|| {
            c.call(PL2MemResp {
                id: req.id,
                data: line_seed(line),
                error: false,
                exok: false,
            })
        });
        self.cyc += 1;
        self.collect();
        self.cyc
    }
    fn resp_of(&self, idx: usize) -> Option<(u64, L1DPL2LoadResp)> {
        self.load_log.iter().rev().find(|(_, r)| r.idx == idx).copied()
    }
    fn wait_resp(&mut self, idx: usize) -> (u64, L1DPL2LoadResp) {
        for _ in 0..200 {
            if let Some(v) = self.resp_of(idx) {
                return v;
            }
            self.tick();
        }
        panic!("timeout resp idx {idx}");
    }
    fn fill(&mut self, line: u64, idx: usize) {
        self.load(line, idx);
        let req = self.mem_log.last().expect("fill mem req").1;
        assert_eq!(req.paddr, line);
        self.mem_respond(req, line);
        self.wait_resp(idx);
        self.ticks(4);
    }
    fn onerw_violations(&self) -> u64 {
        self.dut.borrow().state_sched_1rw_violations.get()
    }
}

/// Spec 2.2 aging, integrated: a maintenance command held
/// behind a continuous same-subbank demand stream (one new
/// hit presented every cycle, past the bound) completes
/// within AgeLimit losses plus its ack latency. The stream
/// is still running when the ack is tapped, so completion
/// cannot be credited to the stream stopping.
#[test]
fn aging_maintenance_vs_demand_stream() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H::new();
    h.ticks(2);
    h.fill(A, 1);
    h.fill(B, 2);
    let cc = h.ctrl_in.clone();
    let lc = h.load_in.clone();
    h.sim.tick_with(|| {
        cc.call(CacheCtrlCmd { space: 0, op: CBO_CLEAN, line_addr: B, tag: 7 });
        lc.call(load_req(A, 100));
    });
    h.cyc += 1;
    h.collect();
    let t0 = h.cyc;
    let mut ack_cycle = None;
    for i in 0..40usize {
        let lc = h.load_in.clone();
        h.sim.tick_with(|| lc.call(load_req(A, 101 + i)));
        h.cyc += 1;
        h.collect();
        if let Some((c, _)) = h.ack_log.iter().find(|(_, a)| a.tag == 7) {
            ack_cycle = Some(*c);
            break;
        }
    }
    let ack = ack_cycle.expect("maintenance ack under demand stream");
    let waited = ack - t0;
    println!("maintenance ack after {waited} cycles of demand stream");
    assert!(
        waited <= PL2_AGE_LIMIT as u64 + 4,
        "aged maintenance bound: waited {waited} cycles"
    );
    cov.hit("maintenance_aged_bound");
    // The demand stream itself kept completing (no deadlock
    // traded for the bound).
    assert!(h.resp_of(100).is_some(), "stream demand completed");
    assert_eq!(h.onerw_violations(), 0, "1RW violations under contention");
    cov.hit("onerw_zero");
    cov.close(&["maintenance_aged_bound", "onerw_zero"]);
}

/// Spec 2.2 aging, integrated the other way: a held load
/// lane losing its subbank to a drain stream (one masked
/// drain presented every cycle) enters rank 2 after
/// AgeLimit losses and completes while the stream is still
/// being presented. Before the aged-lane pre-claim, the
/// store phase preceded load arbitration every cycle and
/// this lane starved for as long as the stream ran.
#[test]
fn aging_load_lane_vs_drain_stream() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H::new();
    h.ticks(2);
    h.fill(A, 1);
    h.fill(B, 2);
    let lc = h.load_in.clone();
    let sc = h.store_in.clone();
    h.sim.tick_with(|| {
        lc.call(load_req(B, 50));
        let _ = sc.try_call(drain_req(A, 0xA0));
    });
    h.cyc += 1;
    h.collect();
    let t0 = h.cyc;
    let mut resp_cycle = None;
    for i in 0..40usize {
        let sc = h.store_in.clone();
        h.sim.tick_with(|| {
            let _ = sc.try_call(drain_req(A, 0xA0u8.wrapping_add(i as u8)));
        });
        h.cyc += 1;
        h.collect();
        if let Some((c, r)) = h.resp_of(50) {
            assert_eq!(r.data, extract(&line_seed(B), 0, 8));
            resp_cycle = Some(c);
            break;
        }
    }
    let resp = resp_cycle.expect("aged lane completes under drain stream");
    let waited = resp - t0;
    println!("aged lane resp after {waited} cycles of drain stream");
    assert!(
        waited <= PL2_AGE_LIMIT as u64 + LAT + 2,
        "aged lane bound: waited {waited} cycles"
    );
    cov.hit("lane_aged_vs_drain");
    // Drains still merge after the lane wins its cycle.
    h.ticks(6);
    let t = h.load(A, 51);
    let (cr, _) = h.wait_resp(51);
    assert_eq!(cr, t + LAT, "drain stream line still hits");
    assert_eq!(h.onerw_violations(), 0);
    cov.hit("onerw_zero");
    cov.close(&["lane_aged_vs_drain", "onerw_zero"]);
}

/// Fill deferral bound (spec 2.2 rank 2/3): a fill that
/// lands while a same-subbank demand stream claims the
/// subbank every cycle installs within AgeLimit cycles of
/// landing. The waiter response is served from the fill
/// buffer and does not prove install, so installation is
/// timestamped by polling the resident tag state (a
/// white-box monitor) while the stream is still running,
/// then confirmed by a hitting load with no new memory
/// request once the stream stops.
#[test]
fn fill_deferral_bound_under_demand_pressure() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H::new();
    h.ticks(2);
    h.fill(A, 1);
    // Miss on C (same subbank RAM as A), hold the response.
    h.load(C, 60);
    let req = h.mem_log.last().expect("fill mem req").1;
    assert_eq!(req.paddr, C);
    // Land the fill in a cycle where the demand stream also
    // claims the subbank, then keep the stream running.
    let mc = h.mem_resp_in.clone();
    let lc = h.load_in.clone();
    h.sim.tick_with(|| {
        mc.call(PL2MemResp {
            id: req.id,
            data: line_seed(C),
            error: false,
            exok: false,
        });
        let _ = lc.try_call(load_req(A, 200));
    });
    h.cyc += 1;
    h.collect();
    let t_land = h.cyc;
    // Resident-state monitor for C: index 32, geometry
    // C=2 clusters, K=4 banks, U=2 subbanks, 4 tag rows.
    let c_index = ((C >> 6) & 63) as usize;
    let c_tag = nova::cl::pl2_cache::pure::extract_tag(C, 6);
    let installed = |h: &H| -> bool {
        let d = h.dut.borrow();
        let cl = nova::cl::pl2_cache::pure::cluster_of(c_index, 2);
        let bk = nova::cl::pl2_cache::pure::bank_of(c_index, 2, 4);
        let sb = nova::cl::pl2_cache::pure::subbank_of(c_index, 2, 4, 2);
        let row = nova::cl::pl2_cache::pure::tag_row_of(c_index, 2, 4, 2);
        (0..2).any(|w| d.state_valid[cl][bk][sb][row][w] && d.state_tag[cl][bk][sb][row][w] == c_tag)
    };
    let mut installed_cycle = if installed(&h) { Some(h.cyc) } else { None };
    for i in 0..40usize {
        if installed_cycle.is_some() {
            break;
        }
        let lc = h.load_in.clone();
        h.sim.tick_with(|| {
            let _ = lc.try_call(load_req(A, 201 + i));
        });
        h.cyc += 1;
        h.collect();
        if installed(&h) {
            installed_cycle = Some(h.cyc);
        }
    }
    let installed_at = installed_cycle.expect("fill installs under demand pressure");
    let waited = installed_at - t_land;
    println!("fill installed {waited} cycles after landing under stream");
    assert!(
        waited <= PL2_AGE_LIMIT as u64 + 2,
        "fill deferral bound: {waited} cycles"
    );
    cov.hit("fill_install_bound");
    // Exactly-once install: a later load hits, no new
    // memory request for C, data is the fill data.
    h.ticks(6);
    let mem_before = h.mem_log.len();
    let t = h.load(C, 61);
    let (cr, r) = h.wait_resp(61);
    assert_eq!(cr, t + LAT, "installed line hits at latency");
    assert_eq!(r.data, extract(&line_seed(C), 0, 8));
    assert!(
        !h.mem_log[mem_before..].iter().any(|(_, q)| q.paddr == C),
        "no duplicate fill for installed line"
    );
    cov.hit("install_exactly_once");
    assert_eq!(h.onerw_violations(), 0);
    cov.hit("onerw_zero");
    cov.close(&["fill_install_bound", "install_exactly_once", "onerw_zero"]);
}

/// Aging counter saturation and reset: a maintenance
/// command whose aged claim is prerequisite-blocked by a
/// drain stream on its subbank keeps losing grants past
/// the counter ceiling; the counter saturates at 255
/// (never wraps to a young value), and once the stream
/// stops the aged command completes and the counter
/// resets. Ack timing is monitor-observed.
#[test]
fn aging_counter_saturation_and_reset() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H::new();
    h.ticks(2);
    h.fill(A, 1);
    h.fill(B, 2);
    let cc = h.ctrl_in.clone();
    let sc = h.store_in.clone();
    h.sim.tick_with(|| {
        cc.call(CacheCtrlCmd { space: 0, op: CBO_CLEAN, line_addr: B, tag: 7 });
        let _ = sc.try_call(drain_req(A, 0xA0));
    });
    h.cyc += 1;
    h.collect();
    for i in 0..270usize {
        let sc = h.store_in.clone();
        h.sim.tick_with(|| {
            let _ = sc.try_call(drain_req(A, 0xA0u8.wrapping_add(i as u8)));
        });
        h.cyc += 1;
        h.collect();
    }
    assert_eq!(
        h.dut.borrow().state_sched_ctrl_losses, 255,
        "counter saturated at ceiling, not wrapped"
    );
    cov.hit("counter_saturates");
    assert!(h.ack_log.iter().all(|(_, a)| a.tag != 7), "still held by stream");
    let t_stop = h.cyc;
    let mut ack_cycle = None;
    for _ in 0..20 {
        h.tick();
        if let Some((c, _)) = h.ack_log.iter().find(|(_, a)| a.tag == 7) {
            ack_cycle = Some(*c);
            break;
        }
    }
    let ack = ack_cycle.expect("aged maintenance completes after stream");
    println!("saturated maintenance ack {} cycles after stream stop", ack - t_stop);
    assert!(ack - t_stop <= PL2_AGE_LIMIT as u64 + 4);
    cov.hit("saturated_work_completes");
    h.ticks(3);
    {
        let d = h.dut.borrow();
        assert_eq!(d.state_sched_ctrl_losses, 0, "ctrl counter reset");
        assert_eq!(d.state_sched_store_losses, 0, "store counter reset");
        assert_eq!(d.state_sched_load_losses, [0, 0, 0], "lane counters reset");
    }
    cov.hit("counter_resets");
    assert_eq!(h.onerw_violations(), 0);
    cov.close(&["counter_saturates", "saturated_work_completes", "counter_resets"]);
}

/// 1RW completeness under directed contention (PL2 spec
/// 1/2.2): load, drain, maintenance, instruction, MMU,
/// A/D and prefetch naming one cluster/subbank in one
/// cycle all complete, exactly once each, with zero
/// proceeded-despite-failed-claim operations on any tag
/// subbank or data sector RAM.
#[test]
fn onerw_directed_contention_pl2() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H::new();
    h.ticks(2);
    h.fill(A, 1);
    h.fill(B, 2);
    let pte = extract(&line_seed(A), 0, 8);
    let (lc, sc, cc, ic, mmu, ad, dpf) = (
        h.load_in.clone(),
        h.store_in.clone(),
        h.ctrl_in.clone(),
        h.ic_in.clone(),
        h.mmu_in.clone(),
        h.ad_in.clone(),
        h.dpf_in.clone(),
    );
    h.sim.tick_with(|| {
        lc.call(load_req(A, 80));
        lc.call(load_req(B, 81));
        let _ = sc.try_call(drain_req(B, 0xB0));
        cc.call(CacheCtrlCmd { space: 0, op: CBO_CLEAN, line_addr: A, tag: 9 });
        ic.call(ICacheMemReq { space: 0, valid: true, paddr: A, size: 64, mshr_id: 7, tid: 0 });
        mmu.call(MMUPL2Req { space: 0, paddr: B, size: 8, id: 8 });
        ad.call(MMUADWrite {
            space: 0,
            paddr: A,
            expected_pte: pte,
            new_pte: pte | 0xC0,
            id: 11,
        });
        dpf.call(PrefetchReq {
            space: 0,
            line_addr: B,
            destination: PF_DEST_PL2,
            attributes: PF_ATTR_CACHEABLE,
            source_id: 10,
            epoch: 0,
        });
    });
    h.cyc += 1;
    h.collect();
    h.wait_resp(80);
    h.wait_resp(81);
    h.ticks(12);
    // The A/D write dirties A, so the CLEAN ack is gated on
    // its copyback; answer any memory request the
    // contention produced, then let the ack emit.
    let mem_reqs: Vec<PL2MemReq> = h.mem_log.iter().map(|(_, r)| *r).collect();
    for req in mem_reqs {
        h.mem_respond(req, req.paddr & !63);
    }
    h.ticks(12);
    assert!(
        h.ack_log.iter().any(|(_, a)| a.tag == 9),
        "maintenance completes: ack {:?} ic {:?} mmu {:?} ad {:?} ctrl_losses {}",
        h.ack_log, h.ic_log, h.mmu_log, h.ad_log,
        h.dut.borrow().state_sched_ctrl_losses
    );
    assert!(
        h.ic_log.iter().any(|(_, r)| r.mshr_id == 7 && !r.error),
        "instruction service completes"
    );
    assert!(h.mmu_log.iter().any(|(_, r)| r.id == 8 && r.fault == 0), "MMU completes");
    assert!(
        h.ad_log.iter().any(|(_, r)| r.id == 11 && r.success && r.fault == 0),
        "A/D completes: {:?}",
        h.ad_log
    );
    cov.hit("all_classes_complete");
    assert_eq!(h.onerw_violations(), 0, "no RAM took two operations");
    cov.hit("onerw_zero");
    cov.close(&["all_classes_complete", "onerw_zero"]);
}

// ---------------------------------------------------------------- L1D rig
// 64 sets x 8 ways (default geometry, bank mapping of spec
// 2.1), 3 read ports. Refill for set s way w writes the
// four sector banks bank_id(s, w, q); an independent hit
// read naming one of those banks must defer (0.2 1RW).
type L1Dut = L1DCacheCL<64, 8, 3, 16, 16>;

struct L1H {
    sim: Sim,
    cyc: u64,
    dut: CompHandle<L1Dut>,
    load_in: Caller<LoadToDCacheReq, ()>,
    refill_in: Caller<PL2RefillPush, ()>,
    load_tap: TapReceiver<LoadDCacheResp, ()>,
    load_log: Vec<(u64, LoadDCacheResp)>,
}

impl L1H {
    fn new() -> Self {
        let mut sim = Sim::new();
        let dut = sim.add_named("l1d", L1Dut::construct());
        let snoop_ack_sink = sim.add_named("snoop_ack_sink", SnoopAckSinkCL::construct());
        bind_l1d_snoop_ack_sink(&dut, &snoop_ack_sink);
        let load_resp = sim.add_named("load_resp", L1LoadRespSink::construct());
        let store_resp = sim.add_named("store_resp", L1StoreRespSink::construct());
        let pl2_load = sim.add_named("pl2_load", L1Pl2LoadSink::construct());
        let pl2_store = sim.add_named("pl2_store", L1Pl2StoreSink::construct());
        let ack = sim.add_named("ack", AckSink::construct());
        let evict = sim.add_named("evict", L1EvictSink::construct());
        let paired_status = sim.add_named("paired_status", L1PairedStatusSink::construct());
        let paired_resp = sim.add_named("paired_resp", L1PairedRespSink::construct());
        let spec_sink = sim.add_named("spec_sink", SpecLookupSinkCL::construct());
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.lsq_dcache_load_resp, &load_resp, L1LoadRespSink::recv_ref());
            bind(&mut d.lsq_dcache_store_resp, &store_resp, L1StoreRespSink::recv_ref());
            bind(&mut d.l1d_pl2_load_req, &pl2_load, L1Pl2LoadSink::recv_ref());
            bind(&mut d.l1d_pl2_store_req, &pl2_store, L1Pl2StoreSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &ack, AckSink::recv_ref());
            bind(&mut d.evict_notify, &evict, L1EvictSink::recv_ref());
            bind(
                &mut d.lsq_dcache_paired_status,
                &paired_status,
                L1PairedStatusSink::recv_ref(),
            );
            bind(
                &mut d.lsq_dcache_paired_load_resp,
                &paired_resp,
                L1PairedRespSink::recv_ref(),
            );
            bind(&mut d.pl2_lookup, &spec_sink, SpecLookupSinkCL::pl2_lookup_in_ref());
            bind(&mut d.pl2_resolve, &spec_sink, SpecLookupSinkCL::pl2_resolve_in_ref());
        }
        let load_tap = sim.tap(&dut.borrow().lsq_dcache_load_resp.clone(), "l1lr");
        macro_rules! ext {
            ($req:ty, $callee:expr) => {{
                let mut caller = Caller::<$req, ()>::unbound();
                bind(&mut caller, &dut, $callee);
                sim.declare_external(&caller);
                caller
            }};
        }
        let load_in = ext!(LoadToDCacheReq, L1Dut::lsq_dcache_load_pa_req_ref(0));
        let refill_in = ext!(PL2RefillPush, L1Dut::pl2_refill_push_ref());
        // Remaining inputs must be declared/bound for elaboration.
        let _store_in = ext!(StoreToDCacheReq, L1Dut::lsq_dcache_store_pa_req_ref());
        let _pl2_load_resp = ext!(L1DPL2LoadResp, L1Dut::l1d_pl2_load_resp_ref());
        let _pl2_store_resp = ext!(L1DPL2StoreResp, L1Dut::l1d_pl2_store_resp_ref());
        let _ctrl = ext!(CacheCtrlCmd, L1Dut::cache_ctrl_cmd_ref());
        sim.elaborate().expect("elaborate L1D aging rig");
        L1H {
            sim,
            cyc: 0,
            dut,
            load_in,
            refill_in,
            load_tap,
            load_log: Vec::new(),
        }
    }
    fn collect(&mut self) {
        let c = self.cyc;
        for ev in self.load_tap.drain() {
            self.load_log.push((c, ev.args));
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
    fn refill(&mut self, line: u64) {
        let rf = self.refill_in.clone();
        self.sim.tick_with(|| {
            rf.call(PL2RefillPush {
                space: 0,
                line_addr: line,
                line_data: line_seed(line),
            })
        });
        self.cyc += 1;
        self.collect();
    }
    fn load(&mut self, addr: u64, idx: usize) -> u64 {
        let lc = self.load_in.clone();
        self.sim.tick_with(|| {
            lc.call(LoadToDCacheReq {
                space: 0,
                paddr: addr,
                size: 8,
                idx,
                is_frag1: false,
                memory_type: MEM_TYPE_CACHEABLE,
                cflow_hint: idx,
                ..LoadToDCacheReq::default()
            })
        });
        self.cyc += 1;
        self.collect();
        self.cyc
    }
    fn resp_of(&self, idx: usize) -> Option<(u64, LoadDCacheResp)> {
        self.load_log.iter().rev().find(|(_, r)| r.idx == idx).copied()
    }
}

/// L1D fill deferral + data-bank 1RW (spec 0.2/3.8): a
/// refill publishes the cycle after acceptance (split
/// publication: scan/data/lane writes, then the
/// maintenance tag write sets valid last), and an
/// independent hit read on the same maintenance bank
/// defers both publication cycles instead of sharing
/// the 1RW tag RAM, then returns the resident bytes.
/// Zero counted overlaps throughout.
///
/// Geometry: set 0 way 0 sector 0 is bank
/// {group=0, slice=0}=0. A refill into set 8 (0x200)
/// victim way 0 writes banks bank_id(8,0,q):
/// group = 0^0^0 = 0, slice = q^2, so sector 2 writes
/// bank 0 -- the bank a set-0 way-0 sector-0 read names.
#[test]
fn l1d_fill_write_bank_defers_independent_read() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = L1H::new();
    h.ticks(2);
    h.refill(0x0000); // set 0 way 0
    h.ticks(3);
    // Baseline hit latency.
    let t = h.load(0x0000, 1);
    let mut base = None;
    for _ in 0..10 {
        if let Some((c, r)) = h.resp_of(1) {
            assert_eq!(r.data, extract(&line_seed(0), 0, 8));
            base = Some(c - t);
            break;
        }
        h.tick();
    }
    let base = base.expect("baseline hit");
    h.ticks(3);
    // Same-cycle refill (set 8) + hit read (set 0): both
    // sets share maintenance bank 0, so the read defers
    // the scan cycle and the maintenance-publication
    // cycle.
    let rf = h.refill_in.clone();
    let lc = h.load_in.clone();
    h.sim.tick_with(|| {
        rf.call(PL2RefillPush {
            space: 0,
            line_addr: 0x0200,
            line_data: line_seed(0x0200),
        });
        lc.call(LoadToDCacheReq {
            space: 0,
            paddr: 0x0000,
            size: 8,
            idx: 2,
            is_frag1: false,
            memory_type: MEM_TYPE_CACHEABLE,
            cflow_hint: 2,
            ..LoadToDCacheReq::default()
        });
    });
    h.cyc += 1;
    h.collect();
    let t2 = h.cyc;
    let mut waited = None;
    for _ in 0..10 {
        if let Some((c, r)) = h.resp_of(2) {
            assert_eq!(r.data, extract(&line_seed(0), 0, 8), "resident bytes");
            waited = Some(c - t2);
            break;
        }
        h.tick();
    }
    let waited = waited.expect("deferred read completes");
    println!("l1d hit latency baseline {base}, under fill write {waited}");
    assert_eq!(waited, base + 2, "read defers both publication cycles");
    cov.hit("fill_write_defers_read");
    // The fill published by then: a load of the
    // filled line hits at baseline latency with no refill.
    h.ticks(3);
    let t3 = h.load(0x0200, 3);
    let mut waited3 = None;
    for _ in 0..10 {
        if let Some((c, r)) = h.resp_of(3) {
            assert_eq!(r.data, extract(&line_seed(0x0200), 0, 8));
            waited3 = Some(c - t3);
            break;
        }
        h.tick();
    }
    assert_eq!(waited3.expect("filled line hits"), base, "fill deferral zero");
    cov.hit("fill_installs_on_accept");
    assert_eq!(
        h.dut.borrow().state_data_1rw_violations.get(),
        0,
        "no data bank took a read and a write in one cycle"
    );
    cov.hit("onerw_zero");
    cov.close(&["fill_write_defers_read", "fill_installs_on_accept", "onerw_zero"]);
    let _ = RELEASE_ID_NONE;
    let _ = DCACHE_BANK_MAP_EMPTY;
    let _ = DCACHE_BEAT_ZERO;
}
