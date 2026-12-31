//! UVM-style verification of the PL2 cluster/bank schedule
//! (PL2 spec 2.1 physical mapping, 2.2 local arbitration,
//! 4.1 reference schedule, 4.2 return arbitration, 5.3 snoop
//! scheduler, 7 geometry/resources).
//!
//! Geometry under test: 64 sets x 2 ways, R=3, L2_LAT=4. The
//! flattened set index carries cluster in bit 0, bank in
//! bits 2:1 and the tag-subbank bit in bit 3, so lines
//! 0x2000 (index 0) and 0x2400 (index 16) share tag subbank
//! RAM 0 in cluster 0/bank 0 at different rows, 0x2200
//! (index 8) is the other subbank of the same bank, and
//! 0x2040 (index 1) is cluster 1. Coverage bins are sampled
//! from monitor-observed transfers and scheduler probes.

use nova::cl::pl2_cache::{
    bind_pl2_service_sink, pure, ExtSnoopReq, ExtSnoopResp, PL2CacheCL, PL2ServiceSinkCL,
    PrefetchFeedback, PrefetchReq, PF_ATTR_CACHEABLE, PF_DEST_PL2, PL2_AGE_LIMIT,
    PL2_BANKS_PER_CLUSTER, PL2_CLUSTERS, PL2_SECTOR_BYTES, PL2_SERVICE_PORTS_PER_CLUSTER,
    PL2_TAG_SUBBANKS_PER_BANK, PL2_WRITE_PORTS_PER_CLUSTER, SPEC_GRANT_FAILED,
    SPEC_GRANT_GRANTED,
};
use nova::cl::pl2_chi::SnoopOp;
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, ICacheMemReq, ICacheMemResp, L1DPL2LoadReq,
    L1DPL2LoadResp, L1DPL2StoreReq, L1DPL2StoreResp, MMUADResp, MMUADWrite, MMUPL2Req,
    MMUPL2Resp, PL2MemReq, PL2MemResp, PL2RefillPush, Pl2LookupOffer, Pl2Resolve,
    CACHE_LINE_ZERO, CBO_CLEAN, CBO_NONE, DCACHE_BANK_MAP_EMPTY, MEM_TYPE_CACHEABLE,
    MEM_TYPE_NC,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim, TapReceiver};
use std::collections::BTreeSet;

const LAT: u64 = 4;
const A: u64 = 0x2000; // index 0:  cluster0 bank0 subbank0
const B: u64 = 0x2400; // index 16: cluster0 bank0 subbank0, other row
const D: u64 = 0x2200; // index 8:  cluster0 bank0 subbank1
const E: u64 = 0x2040; // index 1:  cluster1 bank0 subbank0
const F: u64 = 0x2080; // index 2:  cluster0 bank1 subbank0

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
fn idx_of(addr: u64) -> usize {
    ((addr >> 6) & 63) as usize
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
    offer_in: Caller<Pl2LookupOffer, bool>,
    resolve_in: Caller<Pl2Resolve, ()>,
    snoop_in: Caller<ExtSnoopReq, ()>,
    load_tap: TapReceiver<L1DPL2LoadResp, ()>,
    mem_tap: TapReceiver<PL2MemReq, ()>,
    ack_tap: TapReceiver<CacheCtrlAck, ()>,
    ic_tap: TapReceiver<ICacheMemResp, ()>,
    mmu_tap: TapReceiver<MMUPL2Resp, ()>,
    ad_tap: TapReceiver<MMUADResp, ()>,
    ipf_fb_tap: TapReceiver<PrefetchFeedback, ()>,
    dpf_fb_tap: TapReceiver<PrefetchFeedback, ()>,
    ext_tap: TapReceiver<ExtSnoopResp, ()>,
    load_log: Vec<(u64, L1DPL2LoadResp)>,
    mem_log: Vec<(u64, PL2MemReq)>,
    ack_log: Vec<(u64, CacheCtrlAck)>,
    ic_log: Vec<(u64, ICacheMemResp)>,
    mmu_log: Vec<(u64, MMUPL2Resp)>,
    ad_log: Vec<(u64, MMUADResp)>,
    ipf_fb_log: Vec<(u64, PrefetchFeedback)>,
    dpf_fb_log: Vec<(u64, PrefetchFeedback)>,
    ext_log: Vec<(u64, ExtSnoopResp)>,
    load_sink: CompHandle<LoadRespSink>,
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
        let ipf_fb_tap = sim.tap(&dut.borrow().ipf_feedback.clone(), "ipf_fb");
        let dpf_fb_tap = sim.tap(&dut.borrow().dpf_feedback.clone(), "dpf_fb");
        let ext_tap = sim.tap(&dut.borrow().ext_snoop_resp.clone(), "ext");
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
        let resolve_in = ext!(Pl2Resolve, pl2_resolve_ref);
        let snoop_in = ext!(ExtSnoopReq, ext_snoop_req_ref);
        let mut offer_in = Caller::<Pl2LookupOffer, bool>::unbound();
        bind(&mut offer_in, &dut, Dut::pl2_lookup_ref());
        sim.declare_external(&offer_in);
        sim.elaborate().expect("elaborate PL2 sched rig");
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
            offer_in,
            resolve_in,
            snoop_in,
            load_tap,
            mem_tap,
            ack_tap,
            ic_tap,
            mmu_tap,
            ad_tap,
            ipf_fb_tap,
            dpf_fb_tap,
            ext_tap,
            load_log: Vec::new(),
            mem_log: Vec::new(),
            ack_log: Vec::new(),
            ic_log: Vec::new(),
            mmu_log: Vec::new(),
            ad_log: Vec::new(),
            ipf_fb_log: Vec::new(),
            dpf_fb_log: Vec::new(),
            ext_log: Vec::new(),
            load_sink: s_lr,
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
        for ev in self.ipf_fb_tap.drain() {
            self.ipf_fb_log.push((c, ev.args));
        }
        for ev in self.dpf_fb_tap.drain() {
            self.dpf_fb_log.push((c, ev.args));
        }
        for ev in self.ext_tap.drain() {
            self.ext_log.push((c, ev.args));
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
    fn load(&mut self, addr: u64, idx: usize) -> u64 {
        self.loads(&[load_req(addr, idx, MEM_TYPE_CACHEABLE)])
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
        for _ in 0..100 {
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

fn load_req(addr: u64, idx: usize, mem: u8) -> L1DPL2LoadReq {
    L1DPL2LoadReq {
        space: 0,
        phys_addr: addr,
        size: 8,
        idx,
        memory_type: mem,
        cflow_hint: idx,
        ..L1DPL2LoadReq::default()
    }
}

/// Spec 2.1 mapping and 7.1/7.2 geometry constants: cluster,
/// bank and tag-subbank RAM derive from the low index bits;
/// data RAM identity is bank+way+sector across rows.
#[test]
fn sched_mapping_and_geometry() {
    let mut cov = Cov(BTreeSet::new());
    assert_eq!(PL2_CLUSTERS, 2);
    assert_eq!(PL2_BANKS_PER_CLUSTER, 4);
    assert_eq!(PL2_TAG_SUBBANKS_PER_BANK, 2);
    assert_eq!(PL2_SECTOR_BYTES, 16);
    assert_eq!(PL2_SERVICE_PORTS_PER_CLUSTER, 2);
    assert_eq!(PL2_WRITE_PORTS_PER_CLUSTER, 1);
    assert_eq!(PL2_AGE_LIMIT, 8);
    cov.hit("geometry_constants");
    assert_eq!(pure::sched_cluster(idx_of(A)), 0);
    assert_eq!(pure::sched_cluster(idx_of(E)), 1);
    assert_eq!(pure::sched_bank(idx_of(F)), 1);
    // Same subbank RAM, different rows; other subbank differs.
    assert_eq!(
        pure::sched_tag_ram(idx_of(A), 64),
        pure::sched_tag_ram(idx_of(B), 64)
    );
    assert_ne!(
        pure::sched_tag_ram(idx_of(A), 64),
        pure::sched_tag_ram(idx_of(D), 64)
    );
    cov.hit("tag_subbank_mapping");
    // Data RAM: same bank/way/sector conflicts across rows,
    // disjoint sector or way does not.
    assert_eq!(
        pure::sched_data_ram(idx_of(A), 0, 0),
        pure::sched_data_ram(idx_of(B), 0, 0)
    );
    assert_ne!(
        pure::sched_data_ram(idx_of(A), 0, 0),
        pure::sched_data_ram(idx_of(A), 0, 1)
    );
    assert_ne!(
        pure::sched_data_ram(idx_of(A), 0, 0),
        pure::sched_data_ram(idx_of(A), 1, 0)
    );
    assert_eq!(pure::sched_sector_mask(0xFF), 0b0001);
    assert_eq!(pure::sched_sector_mask(0xFFFF_0000), 0b0010);
    assert_eq!(pure::sched_span_sectors(14, 8), 0b0011);
    cov.hit("way_sector_mapping");
    cov.close(&["geometry_constants", "tag_subbank_mapping", "way_sector_mapping"]);
}

/// Spec 2.2: one operation per tag subbank. A same-line fast
/// cohort coalesces into the one grant and keeps accept+LAT;
/// different lines on the same subbank serialize one cycle;
/// different subbanks proceed in parallel at accept+LAT.
#[test]
fn sched_tag_subbank_grant_and_coalesce() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H::new();
    h.ticks(2);
    h.fill(A, 1);
    h.fill(B, 2);
    h.fill(D, 3);
    // Same-line cohort: R hits, one grant, all at accept+LAT.
    let t = h.loads(&[load_req(A, 10, MEM_TYPE_CACHEABLE),
        load_req(A, 11, MEM_TYPE_CACHEABLE),
        load_req(A, 12, MEM_TYPE_CACHEABLE)]);
    for idx in 10..13 {
        let (cr, r) = h.wait_resp(idx);
        assert_eq!(cr, t + LAT, "same-line cohort keeps latency idx {idx}");
        assert_eq!(r.data, extract(&line_seed(A), 0, 8));
    }
    cov.hit("same_line_coalesce");
    h.ticks(2);
    // Same subbank, different rows: second grant next cycle.
    let before = h.tag_conflicts();
    let t = h.loads(&[load_req(A, 20, MEM_TYPE_CACHEABLE),
        load_req(B, 21, MEM_TYPE_CACHEABLE)]);
    let (c0, _) = h.wait_resp(20);
    let (c1, r1) = h.wait_resp(21);
    // Rotating lane priority decides which request wins the
    // one grant; the loser retries next cycle.
    let mut cycles = [c0, c1];
    cycles.sort();
    assert_eq!(cycles, [t + LAT, t + LAT + 1],
        "same-subbank requests serialize one cycle apart");
    assert_eq!(r1.data, extract(&line_seed(B), 0, 8));
    assert!(h.tag_conflicts() > before, "tag conflict counted");
    cov.hit("same_subbank_serialize");
    h.ticks(2);
    // Different subbanks of one bank: parallel grants.
    let t = h.loads(&[load_req(A, 30, MEM_TYPE_CACHEABLE),
        load_req(D, 31, MEM_TYPE_CACHEABLE)]);
    assert_eq!(h.wait_resp(30).0, t + LAT);
    assert_eq!(h.wait_resp(31).0, t + LAT, "independent grants proceed together");
    cov.hit("independent_subbanks_parallel");
    cov.close(&[
        "same_line_coalesce",
        "same_subbank_serialize",
        "independent_subbanks_parallel",
    ]);
}

/// Spec 2.2 bank data conflicts by way and sector: two hits
/// in different subbanks of one bank, same way and sector,
/// contend for the data RAM; the losing data stage defers
/// inside the L2_LAT slack so both returns keep accept+LAT.
/// Disjoint sectors do not conflict.
#[test]
fn sched_data_way_sector_conflict() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H::new();
    h.ticks(2);
    h.fill(A, 1); // bank0 way0
    h.fill(D, 2); // bank0 (other subbank) way0
    let before = h.data_conflicts();
    let t = h.loads(&[load_req(A, 10, MEM_TYPE_CACHEABLE),
        load_req(D, 11, MEM_TYPE_CACHEABLE)]);
    assert_eq!(h.wait_resp(10).0, t + LAT);
    let (c1, r1) = h.wait_resp(11);
    assert_eq!(c1, t + LAT, "data-stage deferral absorbed by slack");
    assert_eq!(r1.data, extract(&line_seed(D), 0, 8));
    assert!(h.data_conflicts() > before, "way/sector conflict counted");
    cov.hit("way_sector_conflict");
    h.ticks(2);
    // Disjoint sectors of the same way: no data conflict.
    let before = h.data_conflicts();
    let t = h.loads(&[load_req(A, 20, MEM_TYPE_CACHEABLE),
        load_req(D + 16, 21, MEM_TYPE_CACHEABLE)]);
    assert_eq!(h.wait_resp(20).0, t + LAT);
    let (c1, r1) = h.wait_resp(21);
    assert_eq!(c1, t + LAT);
    assert_eq!(r1.data, extract(&line_seed(D), 16, 8));
    assert_eq!(h.data_conflicts(), before, "disjoint sectors grant together");
    cov.hit("disjoint_sectors_parallel");
    cov.close(&["way_sector_conflict", "disjoint_sectors_parallel"]);
}

/// Spec 2.2/7.2 service ports: four service classes naming
/// one cluster in one cycle admit two operations; the rest
/// defer and still complete. A write (PTE A/D CAS) uses the
/// write-capable port of its own cluster and succeeds.
#[test]
fn sched_service_ports_per_cluster() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H::new();
    h.ticks(2);
    h.fill(A, 1);
    h.fill(D, 2);
    h.fill(F, 3);
    h.fill(B, 4);
    let before = h.svc_deferrals();
    let (ic, mmu, ipf, dpf) = (
        h.ic_in.clone(),
        h.mmu_in.clone(),
        h.ipf_in.clone(),
        h.dpf_in.clone(),
    );
    h.sim.tick_with(|| {
        ic.call(ICacheMemReq { space: 0, valid: true, paddr: A, size: 64, mshr_id: 7, tid: 0 });
        mmu.call(MMUPL2Req { space: 0, paddr: D, size: 8, id: 8 });
        ipf.call(PrefetchReq {
            space: 0,
            line_addr: F,
            destination: PF_DEST_PL2,
            attributes: PF_ATTR_CACHEABLE,
            source_id: 9,
            epoch: 0,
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
    h.ticks(12);
    assert!(
        h.svc_deferrals() >= before + 2,
        "2 service ports/cluster: excess service deferred ({} -> {})",
        before,
        h.svc_deferrals()
    );
    cov.hit("service_port_cap");
    assert!(h.ic_log.iter().any(|(_, r)| r.mshr_id == 7 && !r.error),
        "instruction service completes");
    assert!(h.mmu_log.iter().any(|(_, r)| r.id == 8 && r.fault == 0),
        "MMU service completes");
    cov.hit("service_completes_after_deferral");
    // A/D CAS write on the write-capable port.
    let pte = extract(&line_seed(A), 0, 8);
    let ad = h.ad_in.clone();
    h.sim.tick_with(|| {
        ad.call(MMUADWrite {
            space: 0,
            paddr: A,
            expected_pte: pte,
            new_pte: pte | 0xC0,
            id: 11,
        })
    });
    h.cyc += 1;
    h.collect();
    h.ticks(8);
    assert!(
        h.ad_log.iter().any(|(_, r)| r.id == 11 && r.success && r.fault == 0),
        "A/D write completes on write-capable port: {:?}",
        h.ad_log
    );
    cov.hit("write_capable_port");
    cov.close(&[
        "service_port_cap",
        "service_completes_after_deferral",
        "write_capable_port",
    ]);
}

/// Spec 2.2 rank 1 + 5.3: a hazard-free snoop claims its tag
/// subbank before confirmed demand; a same-subbank demand
/// retries next cycle and the snoop response still issues.
#[test]
fn sched_snoop_rank1_grant() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H::new();
    h.ticks(2);
    h.fill(A, 1);
    h.fill(B, 2);
    let (sc, lc) = (h.snoop_in.clone(), h.load_in.clone());
    h.sim.tick_with(|| {
        sc.call(ExtSnoopReq {
            space: 0,
            line_addr: B,
            snoop_id: 42,
            op: SnoopOp::Query,
            ret_to_src: false,
            prefer_unique_grant: false,
            do_not_go_to_sd: false,
        });
        lc.call(load_req(A, 10, MEM_TYPE_CACHEABLE));
    });
    h.cyc += 1;
    h.collect();
    let t = h.cyc;
    let (cr, r) = h.wait_resp(10);
    assert_eq!(cr, t + LAT + 1, "demand loses subbank to rank-1 snoop");
    assert_eq!(r.data, extract(&line_seed(A), 0, 8));
    cov.hit("snoop_beats_demand_subbank");
    h.ticks(6);
    assert!(
        h.ext_log.iter().any(|(_, r)| r.snoop_id == 42),
        "snoop response issued: {:?}",
        h.ext_log.len()
    );
    cov.hit("snoop_response");
    cov.close(&["snoop_beats_demand_subbank", "snoop_response"]);
}

/// Spec 4.2 return arbitration: each cluster selects up to R
/// local results; the shared output admits up to R across
/// cluster 0, cluster 1 and the uncached engine by ready age
/// with rotating source priority at equal age.
#[test]
fn sched_return_cluster_nc_rotation() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H::new();
    h.ticks(2);
    h.fill(A, 1); // cluster 0
    h.fill(E, 2); // cluster 1
    // Advance the rotation cursor past cluster 0 with one
    // cluster-0 return, so the equal-age cohort below starts
    // at cluster 1.
    let t = h.load(A, 5);
    assert_eq!(h.wait_resp(5).0, t + LAT);
    h.ticks(2);
    h.load_sink.borrow_mut().stall = true;
    let t = h.loads(&[load_req(A, 10, MEM_TYPE_CACHEABLE),
        load_req(E, 11, MEM_TYPE_CACHEABLE),
        load_req(0x10_0000, 12, MEM_TYPE_NC)]);
    // NC issue reaches memory; answer it so its ready edge
    // equals the hits' ready edge (t+LAT).
    h.ticks(2);
    let nc_req = h.mem_log.last().expect("NC mem req").1;
    assert_eq!(nc_req.paddr, 0x10_0000);
    while h.cyc < t + LAT - 1 {
        h.tick();
    }
    h.mem_respond(nc_req, 0x10_0000);
    assert_eq!(h.cyc, t + LAT);
    h.ticks(2);
    assert!(h.resp_of(10).is_none(), "returns held by stall");
    h.load_sink.borrow_mut().stall = false;
    let tr = h.tick();
    let order: Vec<usize> = h
        .load_log
        .iter()
        .filter(|(c, r)| *c == tr && r.idx >= 10)
        .map(|(_, r)| r.idx)
        .collect();
    assert_eq!(
        order,
        vec![11, 12, 10],
        "equal age: rotating priority cluster1 -> NC -> cluster0"
    );
    cov.hit("return_rotation_clusters_nc");
    h.tick();
    let d = h.dut.borrow();
    assert!(d.state_sched_ret_cluster0.get() >= 2);
    assert!(d.state_sched_ret_cluster1.get() >= 1);
    assert!(d.state_sched_ret_nc.get() >= 1);
    drop(d);
    cov.hit("return_per_cluster_accounting");
    cov.close(&["return_rotation_clusters_nc", "return_per_cluster_accounting"]);
}

/// Spec 2.2 aging: a lane at AgeLimit eligible losses enters
/// rank 2 and claims the subbank before ordinary rank-3
/// demand (white-box loss count, monitor-observed outcome).
#[test]
fn sched_age_limit_rank2() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H::new();
    h.ticks(2);
    h.fill(A, 1);
    h.fill(B, 2);
    h.dut.borrow_mut().state_sched_load_losses[1] = PL2_AGE_LIMIT as u8;
    let t = h.loads(&[load_req(A, 10, MEM_TYPE_CACHEABLE),
        load_req(B, 11, MEM_TYPE_CACHEABLE)]);
    assert_eq!(h.wait_resp(11).0, t + LAT, "aged lane wins the subbank");
    assert_eq!(h.wait_resp(10).0, t + LAT + 1, "ordinary demand retries");
    cov.hit("age_limit_rank2");
    cov.close(&["age_limit_rank2"]);
}

/// Spec 2.2/3.1 speculative grant: two lanes offering
/// different rows of one tag subbank get one first grant;
/// the loser retries. Rank-3 demand on the subbank blocks a
/// speculative grant.
#[test]
fn sched_speculative_subbank_grant() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H::new();
    h.ticks(2);
    h.fill(A, 1);
    h.fill(B, 2);
    let offer = |lane: usize, generation: u32, addr: u64, idx: usize| Pl2LookupOffer {
        space: 0,
        lane,
        generation,
        tid: 0,
        order: 0,
        phys_addr: addr,
        size: 8,
        idx,
        is_frag1: false,
        cflow_hint: idx,
        bank_map: DCACHE_BANK_MAP_EMPTY,
        use_bank_map: false,
        memory_type: MEM_TYPE_CACHEABLE,
        want_refill: false,
    };
    let oc = h.offer_in.clone();
    h.sim.tick_with(|| {
        assert_eq!(oc.try_call(offer(0, 100, A, 10)), Some(true));
        assert_eq!(oc.try_call(offer(1, 101, B, 11)), Some(true));
    });
    h.cyc += 1;
    h.collect();
    h.tick(); // capture lands
    h.tick(); // first-grant cycle
    {
        let d = h.dut.borrow();
        let grants: Vec<u8> = d
            .state_spec_cap
            .iter()
            .flatten()
            .filter(|c| c.valid)
            .map(|c| c.grant)
            .collect();
        assert_eq!(grants.len(), 2);
        assert_eq!(
            grants.iter().filter(|g| **g == SPEC_GRANT_GRANTED).count(),
            1,
            "one first grant per tag subbank: {grants:?}"
        );
        assert_eq!(
            grants.iter().filter(|g| **g == SPEC_GRANT_FAILED).count(),
            1,
            "loser marked for the single retry: {grants:?}"
        );
    }
    cov.hit("spec_one_grant_per_subbank");
    // Resolve both keep after the retry grant cycle.
    h.tick();
    let rc = h.resolve_in.clone();
    h.sim.tick_with(|| {
        for (lane, generation, addr, idx) in [(0usize, 100u32, A, 10usize), (1, 101, B, 11)] {
            rc.call(Pl2Resolve {
                space: 0,
                lane,
                generation,
                keep: true,
                tid: 0,
                order: 0,
                phys_addr: addr,
                size: 8,
                idx,
                is_frag1: false,
                cflow_hint: idx,
                bank_map: DCACHE_BANK_MAP_EMPTY,
                use_bank_map: false,
                want_refill: false,
            });
        }
    });
    h.cyc += 1;
    h.collect();
    let (_, r0) = h.wait_resp(10);
    let (_, r1) = h.wait_resp(11);
    assert_eq!(r0.data, extract(&line_seed(A), 0, 8));
    assert_eq!(r1.data, extract(&line_seed(B), 0, 8));
    cov.hit("spec_retry_keep_completes");
    cov.close(&["spec_one_grant_per_subbank", "spec_retry_keep_completes"]);
}

/// Spec 2.2 write grant: a drain write naming the way/sector
/// an older hit data stage is reading holds one cycle, then
/// merges; the hit keeps its latency and old data, a later
/// load sees the drained bytes.
#[test]
fn sched_store_write_vs_hit_data_stage() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H::new();
    h.ticks(2);
    h.fill(A, 1);
    h.fill(D, 2);
    let t = h.load(A, 10); // data stage at t+1
    let mut patch = CACHE_LINE_ZERO;
    for i in 0..8 {
        patch[i] = 0xA0 + i as u8;
    }
    let sc = h.store_in.clone();
    h.sim.tick_with(|| {
        sc.call(L1DPL2StoreReq {
            space: 0,
            phys_addr: D,
            size: 64,
            cbo_type: CBO_NONE,
            memory_type: MEM_TYPE_CACHEABLE,
            line_data: patch,
            line_mask: 0xFF,
            ..L1DPL2StoreReq::default()
        })
    });
    h.cyc += 1;
    h.collect();
    let (cr, r) = h.wait_resp(10);
    assert_eq!(cr, t + LAT, "hit latency preserved");
    assert_eq!(r.data, extract(&line_seed(A), 0, 8));
    cov.hit("hit_stage_beats_younger_write");
    h.ticks(4);
    let t = h.load(D, 11);
    let (cr, r) = h.wait_resp(11);
    assert_eq!(cr, t + LAT);
    assert_eq!(r.data, extract(&patch, 0, 8), "held drain merged exactly once");
    cov.hit("held_write_merges");
    // Maintenance ack path still completes under the ledger.
    let cc = h.ctrl_in.clone();
    h.sim.tick_with(|| cc.call(CacheCtrlCmd { space: 0, op: CBO_CLEAN, line_addr: A, tag: 7 }));
    h.cyc += 1;
    h.collect();
    h.ticks(6);
    assert!(h.ack_log.iter().any(|(_, a)| a.tag == 7), "ctrl ack completes");
    cov.hit("maintenance_grant");
    cov.close(&[
        "hit_stage_beats_younger_write",
        "held_write_merges",
        "maintenance_grant",
    ]);
}
