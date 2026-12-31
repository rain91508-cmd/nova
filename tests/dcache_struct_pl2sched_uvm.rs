//! UVM-style verification of the PL2 scheduler/predictor
//! structural slice (PL2 spec 2.1 physical mapping, 2.2
//! local arbitration, 3.2 way predictor, 3.7 prefetch,
//! 3.10 transaction phases, 7 geometry/resources):
//! predictor RAM selected by the spec cluster/bank/
//! subbank slices with only the remaining line bits folded
//! into its row, scheduler ledger arrays sized from the
//! C/K/U/ASSOC geometry parameters (smaller and larger
//! than spec), service-port gating for drain/maintenance/
//! confirmed-retry classes, and a hint waiting on its own
//! acquisition holding no service port.
//!
//! Coverage bins are sampled from monitor-observed
//! transfers (load responses, memory requests, maintenance
//! acknowledgments, prefetch feedback) and DUT probe /
//! predictor peeks only.

use nova::cl::pl2_cache::{
    bind_pl2_service_sink, pure, ExtSnoopResp, PL2CacheCL, PL2ServiceSinkCL, PrefetchFeedback,
    PrefetchReq, PF_ATTR_CACHEABLE, PF_DEST_PL2, PF_EV_DROPPED, PF_EV_LATE, TXN_PHASE_ACTIVE,
    TXN_PHASE_FREE, TXN_PHASE_READY, TXN_PHASE_REPLAY, TXN_PHASE_RETIRE, TXN_PHASE_SELECT,
    TXN_PHASE_SETTLE,
};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, ICacheMemResp, L1DPL2LoadReq, L1DPL2LoadResp,
    L1DPL2StoreReq, L1DPL2StoreResp, MMUADResp, MMUPL2Resp, PL2MemReq, PL2MemResp, PL2RefillPush,
    CACHE_LINE_ZERO, CBO_CLEAN, CBO_NONE, MEM_TYPE_CACHEABLE,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim, TapReceiver};
use std::collections::BTreeSet;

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

/// One harness shape for every geometry under test; the
/// DUT type carries NUM_SETS/ASSOC and the C/K/D/U/
/// TAG_ROWS organization parameters. Monitors tap load
/// responses, memory requests, maintenance acks, refill
/// pushes and DPF feedback with their cycle stamps.
macro_rules! harness {
    ($name:ident, $dut:ty) => {
        #[allow(dead_code)]
        struct $name {
            sim: Sim,
            cyc: u64,
            dut: CompHandle<$dut>,
            load_in: Caller<L1DPL2LoadReq, ()>,
            store_in: Caller<L1DPL2StoreReq, ()>,
            ctrl_in: Caller<CacheCtrlCmd, ()>,
            mem_resp_in: Caller<PL2MemResp, ()>,
            dpf_in: Caller<PrefetchReq, ()>,
            load_tap: TapReceiver<L1DPL2LoadResp, ()>,
            mem_tap: TapReceiver<PL2MemReq, ()>,
            ack_tap: TapReceiver<CacheCtrlAck, ()>,
            push_tap: TapReceiver<PL2RefillPush, ()>,
            fb_tap: TapReceiver<PrefetchFeedback, ()>,
            load_log: Vec<(u64, L1DPL2LoadResp)>,
            mem_log: Vec<(u64, PL2MemReq)>,
            ack_log: Vec<(u64, CacheCtrlAck)>,
            push_log: Vec<(u64, PL2RefillPush)>,
            fb_log: Vec<(u64, PrefetchFeedback)>,
        }
        #[allow(dead_code)]
        impl $name {
            fn new() -> Self {
                let mut sim = Sim::new();
                let dut = sim.add_named("pl2", <$dut>::construct());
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
                let push_tap = sim.tap(&dut.borrow().pl2_refill_push.clone(), "push");
                let fb_tap = sim.tap(&dut.borrow().dpf_feedback.clone(), "dpf_fb");
                macro_rules! ext {
                    ($req:ty, $callee:ident) => {{
                        let mut caller = Caller::<$req, ()>::unbound();
                        bind(&mut caller, &dut, <$dut>::$callee());
                        sim.declare_external(&caller);
                        caller
                    }};
                }
                let load_in = ext!(L1DPL2LoadReq, l1d_pl2_load_req_ref);
                let store_in = ext!(L1DPL2StoreReq, l1d_pl2_store_req_ref);
                let ctrl_in = ext!(CacheCtrlCmd, cache_ctrl_cmd_ref);
                let mem_resp_in = ext!(PL2MemResp, pl2_mem_resp_ref);
                let dpf_in = ext!(PrefetchReq, dpf_req_ref);
                sim.elaborate().expect("elaborate PL2 struct-sched rig");
                $name {
                    sim,
                    cyc: 0,
                    dut,
                    load_in,
                    store_in,
                    ctrl_in,
                    mem_resp_in,
                    dpf_in,
                    load_tap,
                    mem_tap,
                    ack_tap,
                    push_tap,
                    fb_tap,
                    load_log: Vec::new(),
                    mem_log: Vec::new(),
                    ack_log: Vec::new(),
                    push_log: Vec::new(),
                    fb_log: Vec::new(),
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
                for ev in self.push_tap.drain() {
                    self.push_log.push((c, ev.args));
                }
                for ev in self.fb_tap.drain() {
                    self.fb_log.push((c, ev.args));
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
            fn mem_respond(&mut self, req: PL2MemReq) -> u64 {
                let c = self.mem_resp_in.clone();
                self.sim.tick_with(|| {
                    c.call(PL2MemResp {
                        id: req.id,
                        data: line_seed(req.paddr),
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
            fn mem_req_for(&self, addr: u64) -> Option<PL2MemReq> {
                self.mem_log
                    .iter()
                    .rev()
                    .find(|(_, r)| r.paddr == addr)
                    .map(|(_, r)| *r)
            }
            fn wait_mem_req(&mut self, addr: u64) -> PL2MemReq {
                for _ in 0..100 {
                    if let Some(r) = self.mem_req_for(addr) {
                        return r;
                    }
                    self.tick();
                }
                panic!("timeout mem req {addr:#x}");
            }
            /// Demand fill: miss, memory response, waiter
            /// return; the line is resident afterwards.
            fn fill(&mut self, line: u64, idx: usize) {
                self.load(line, idx);
                let req = self.wait_mem_req(line);
                self.mem_respond(req);
                let (_, r) = self.wait_resp(idx);
                assert_eq!(r.fault, 0, "fill fault {line:#x}");
                assert_eq!(r.data, extract(&line_seed(line), 0, 8));
                self.ticks(4);
            }
            fn hit(&mut self, line: u64, idx: usize) -> L1DPL2LoadResp {
                self.load(line, idx);
                let (_, r) = self.wait_resp(idx);
                assert_eq!(r.fault, 0, "hit fault {line:#x}");
                r
            }
            fn ctrl(&mut self, line: u64, tag: u16) -> u64 {
                let c = self.ctrl_in.clone();
                self.sim.tick_with(|| {
                    c.call(CacheCtrlCmd {
                        space: 0,
                        op: CBO_CLEAN,
                        line_addr: line,
                        tag,
                    })
                });
                self.cyc += 1;
                self.collect();
                self.cyc
            }
            fn ack_cycle(&self, tag: u16) -> Option<u64> {
                self.ack_log
                    .iter()
                    .find(|(_, a)| a.tag == tag)
                    .map(|(c, _)| *c)
            }
            fn wait_ack(&mut self, tag: u16) -> u64 {
                for _ in 0..100 {
                    if let Some(c) = self.ack_cycle(tag) {
                        return c;
                    }
                    self.tick();
                }
                panic!("timeout ack tag {tag}");
            }
            fn ack_count(&self, tag: u16) -> usize {
                self.ack_log.iter().filter(|(_, a)| a.tag == tag).count()
            }
            fn dpf(&mut self, line: u64, source_id: usize) {
                let c = self.dpf_in.clone();
                self.sim.tick_with(|| {
                    c.call(PrefetchReq {
                        space: 0,
                        line_addr: line,
                        destination: PF_DEST_PL2,
                        attributes: PF_ATTR_CACHEABLE,
                        source_id,
                        epoch: 0,
                    })
                });
                self.cyc += 1;
                self.collect();
            }
            fn svc_deferrals(&self) -> u64 {
                self.dut.borrow().state_sched_svc_deferrals.get()
            }
            fn tag_conflicts(&self) -> u64 {
                self.dut.borrow().state_sched_tag_conflicts.get()
            }
        }
    };
}

// Spec-scaled geometry: 64 sets = C2 x K4 x D8, U2, rows 4.
harness!(H64, PL2CacheCL<64, 2, 16, 4, 4, 4, 8, 3, 4, 32, 2, 4, 8, 2, 4>);
// Small geometry: 4 sets = C1 x K1 x D4, U1, rows 4.
harness!(Hsmall, PL2CacheCL<4, 2, 8, 4, 4, 4, 8, 2, 4, 32, 1, 1, 4, 1, 4>);
// Larger geometry: 256 sets = C4 x K8 x D8, U4, rows 2.
harness!(Hlarge, PL2CacheCL<256, 2, 16, 4, 4, 4, 8, 3, 4, 32, 4, 8, 8, 4, 2>);

const A: u64 = 0x2000; // 64-set index 0: cluster0 bank0 subbank0
const D: u64 = 0x2200; // index 8: cluster0 bank0 subbank1

/// Spec 2.1/3.2: the predictor RAM is selected by the
/// cluster/bank/subbank slices of the line number; only
/// the remaining bits fold into the row. Directed mapping
/// at spec, small and large geometries, plus the
/// scheduler-visible transaction phases (3.10).
#[test]
fn predictor_index_mapping_directed() {
    let mut cov = Cov(BTreeSet::new());
    // Spec geometry C2/K4/U2, 128 rows: PA bit 6 cluster,
    // bits 8:7 bank, bit 9 subbank, bits 16:10 tag row.
    let (c, k, u, rows) = (2usize, 4usize, 2usize, 128usize);
    let coords = |la: u64| {
        let i = pure::pred_index(la, c, k, u, rows);
        (
            pure::cluster_of(i, c),
            pure::bank_of(i, c, k),
            pure::subbank_of(i, c, k, u),
            pure::tag_row_of(i, c, k, u),
        )
    };
    assert_eq!(coords(0), (0, 0, 0, 0));
    assert_eq!(coords(1 << 6), (1, 0, 0, 0), "cluster slice");
    assert_eq!(coords(3 << 7), (0, 3, 0, 0), "bank slice");
    assert_eq!(coords(1 << 9), (0, 0, 1, 0), "subbank slice");
    assert_eq!(coords(5 << 10), (0, 0, 0, 5), "tag-row bits reach the row");
    // Tag bits above the set fold into the row width and
    // never move the line to another subbank's predictor.
    assert_eq!(coords(1 << 17), (0, 0, 0, 1), "tag folds into row");
    assert_eq!(coords((1 << 17) | (1 << 6) | (2 << 7) | (1 << 9)), (1, 2, 1, 1));
    // Every line's predictor coordinates equal the spec
    // floor/mod slices of its line number.
    for la in [0u64, 0x2000, 0x12340, 0xABCDE00, (1 << 30) | 0x2C0] {
        let l = la >> 6;
        let (cl, bk, sub, _) = coords(la);
        assert_eq!(cl, (l % c as u64) as usize, "cluster of {la:#x}");
        assert_eq!(bk, ((l / c as u64) % k as u64) as usize, "bank of {la:#x}");
        assert_eq!(
            sub,
            ((l / (c * k) as u64) % u as u64) as usize,
            "subbank of {la:#x}"
        );
    }
    cov.hit("pred_spec_slices");
    // Small geometry C1/K1/U1: one predictor RAM, row fold only.
    for la in [0u64, 0x40, 0x2000, 0x12340] {
        let i = pure::pred_index(la, 1, 1, 1, 4);
        assert_eq!(pure::cluster_of(i, 1), 0);
        assert_eq!(pure::bank_of(i, 1, 1), 0);
        assert_eq!(pure::subbank_of(i, 1, 1, 1), 0);
        assert!(pure::tag_row_of(i, 1, 1, 1) < 4);
    }
    cov.hit("pred_small_geometry");
    // Large geometry C4/K8/U4, 2 rows: slices widen, the
    // flat index stays inside C*K*U*rows entries.
    let i = pure::pred_index((3 << 6) | (7 << 8) | (3 << 11), 4, 8, 4, 2);
    assert_eq!(pure::cluster_of(i, 4), 3);
    assert_eq!(pure::bank_of(i, 4, 8), 7);
    assert_eq!(pure::subbank_of(i, 4, 8, 4), 3);
    assert!(i < 4 * 8 * 4 * 2);
    cov.hit("pred_large_geometry");
    // Stored transaction phases (3.10): the phase field is
    // read as stored, never derived from the fill substate;
    // READY and REPLAY are distinct stored phases and an
    // unallocated entry reads FREE whatever it last held.
    assert_eq!(pure::txn_phase(false, TXN_PHASE_RETIRE), TXN_PHASE_FREE);
    assert_eq!(pure::txn_phase(true, TXN_PHASE_SELECT), TXN_PHASE_SELECT);
    assert_eq!(pure::txn_phase(true, TXN_PHASE_READY), TXN_PHASE_READY);
    assert_eq!(pure::txn_phase(true, TXN_PHASE_ACTIVE), TXN_PHASE_ACTIVE);
    assert_eq!(pure::txn_phase(true, TXN_PHASE_SETTLE), TXN_PHASE_SETTLE);
    assert_eq!(pure::txn_phase(true, TXN_PHASE_REPLAY), TXN_PHASE_REPLAY);
    assert_eq!(pure::txn_phase(true, TXN_PHASE_RETIRE), TXN_PHASE_RETIRE);
    cov.hit("txn_phases");
    cov.close(&[
        "pred_spec_slices",
        "pred_small_geometry",
        "pred_large_geometry",
        "txn_phases",
    ]);
}

/// Spec 3.2 on the DUT: verified demand hits train the
/// predictor of the line's own tag subbank (lookup and
/// training share `pure::pred_index`); a neighbouring
/// subbank's entry stays untrained.
#[test]
fn predictor_trains_own_subbank() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H64::new();
    h.ticks(2);
    h.fill(A, 1);
    let before = h.dut.borrow().peek_pred_for_line(A);
    assert_eq!(before & 0x20, 0, "untrained before verified hits");
    h.hit(A, 2);
    h.hit(A, 3);
    h.ticks(2);
    let entry = h.dut.borrow().peek_pred_for_line(A);
    assert_ne!(entry & 0x20, 0, "trained entry valid");
    assert!(entry & 0x3 >= 2, "confidence at/above Threshold: {entry:#x}");
    // The trained way is the resident way of A (index 0).
    let resident_way = (0..2).find(|&w| {
        let d = h.dut.borrow();
        d.peek_way_valid(0, w) && d.peek_way_tag(0, w) == (A >> 12)
    });
    assert_eq!(
        Some(((entry >> 2) & 0x7) as usize),
        resident_way,
        "prediction names the verified way"
    );
    cov.hit("pred_trained_own_subbank");
    // The other subbank of the same bank holds no training
    // for its line at the same folded row.
    let other = pure::pred_index(D, 2, 4, 2, 4);
    assert_eq!(h.dut.borrow().peek_pred_row(other), 0);
    cov.hit("pred_neighbour_untrained");
    cov.close(&["pred_trained_own_subbank", "pred_neighbour_untrained"]);
}

/// Spec 2.1/2.2/7: scheduler RAM identities are sized
/// from C/K/U/ASSOC. Small geometry folds to the RAMs
/// that exist; large geometry names every tag/data RAM
/// distinctly, inside the ledger bounds.
#[test]
fn sched_geometry_small_and_large() {
    let mut cov = Cov(BTreeSet::new());
    // Small C1/K1/U1, ASSOC2: one tag RAM, 8 data RAMs.
    for index in 0..4 {
        assert_eq!(pure::sched_tag_ram_geom(index, 1, 1, 1), 0);
        assert_eq!(pure::sched_cluster_geom(index, 1), 0);
    }
    let mut data = BTreeSet::new();
    for way in 0..2 {
        for sec in 0..4 {
            let ram = pure::sched_data_ram_geom(0, 1, 1, 2, way, sec);
            assert!(ram < 1 * 1 * 2 * 4);
            assert!(data.insert(ram));
        }
    }
    assert_eq!(data.len(), 8);
    cov.hit("sched_small_geometry");
    // Large C4/K8/U4, ASSOC2: 128 tag RAMs, 256 data RAMs,
    // all distinct over their coordinate space.
    let (c, k, u) = (4usize, 8usize, 4usize);
    let mut tags = BTreeSet::new();
    for cl in 0..c {
        for bk in 0..k {
            for sub in 0..u {
                for row in 0..2 {
                    let index = pure::flat_index(cl, bk, sub + u * row, c, k);
                    let ram = pure::sched_tag_ram_geom(index, c, k, u);
                    assert!(ram < c * k * u, "tag ram {ram} in bounds");
                    assert_eq!(pure::sched_cluster_geom(index, c), cl);
                    assert_eq!(pure::sched_bank_geom(index, c, k), bk);
                    if row == 0 {
                        assert!(tags.insert(ram), "tag ram alias at {cl}/{bk}/{sub}");
                    } else {
                        assert!(tags.contains(&ram), "row shares its subbank RAM");
                    }
                }
            }
        }
    }
    assert_eq!(tags.len(), c * k * u);
    let mut data = BTreeSet::new();
    for cl in 0..c {
        for bk in 0..k {
            let index = pure::flat_index(cl, bk, 0, c, k);
            for way in 0..2 {
                for sec in 0..4 {
                    let ram = pure::sched_data_ram_geom(index, c, k, 2, way, sec);
                    assert!(ram < c * k * 2 * 4, "data ram {ram} in bounds");
                    assert!(data.insert(ram), "data ram alias");
                }
            }
        }
    }
    assert_eq!(data.len(), c * k * 2 * 4);
    cov.hit("sched_large_geometry");
    cov.close(&["sched_small_geometry", "sched_large_geometry"]);
}

/// Small-geometry instantiation (C1/K1/U1) end to end:
/// fill, hit and maintenance complete exactly once.
#[test]
fn small_geometry_instantiation() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = Hsmall::new();
    h.ticks(2);
    h.fill(A, 1);
    cov.hit("small_fill");
    let r = h.hit(A, 2);
    assert_eq!(r.data, extract(&line_seed(A), 0, 8));
    cov.hit("small_hit");
    let issue = h.ctrl(A, 7);
    let ack = h.wait_ack(7);
    assert!(ack >= issue);
    h.ticks(4);
    assert_eq!(h.ack_count(7), 1, "maintenance ack exactly once");
    cov.hit("small_maintenance");
    cov.close(&["small_fill", "small_hit", "small_maintenance"]);
}

/// Larger-geometry instantiation (C4/K8/U4): a line in
/// cluster 3 / bank 7 / subbank 3 fills, returns through
/// the widened return arbitration, hits and maintains.
#[test]
fn large_geometry_instantiation() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = Hlarge::new();
    h.ticks(2);
    // Index 255 = cluster3 + 4*(bank7 + 8*set7); set7 is
    // subbank3 row1. Tag base keeps it clear of index bits.
    let line = 0x1_0000 + (255 << 6);
    h.fill(line, 1);
    cov.hit("large_fill_cluster3");
    let r = h.hit(line, 2);
    assert_eq!(r.data, extract(&line_seed(line), 0, 8));
    cov.hit("large_hit_cluster3");
    h.ctrl(line, 9);
    h.wait_ack(9);
    h.ticks(4);
    assert_eq!(h.ack_count(9), 1, "maintenance ack exactly once");
    cov.hit("large_maintenance");
    cov.close(&[
        "large_fill_cluster3",
        "large_hit_cluster3",
        "large_maintenance",
    ]);
}

/// Spec 2.2 port gating: maintenance and a demand load
/// naming different lines of the same tag subbank in one
/// cycle serialize -- the maintenance defers exactly one
/// cycle, then completes exactly once with no loss.
#[test]
fn maintenance_vs_demand_same_subbank_defers_once() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H64::new();
    h.ticks(2);
    // A2 shares A's set (same tag subbank RAM) in the
    // other way, so only the tag RAM is contended; the
    // demand data capture next cycle uses a different
    // data RAM and does not extend the deferral.
    const A2: u64 = A + (64 << 6);
    h.fill(A, 1);
    h.fill(A2, 2);
    h.fill(A + 64, 9);
    // Baseline: simultaneous demand hit on the other
    // cluster (index1) plus maintenance on A -- same
    // intake shape, no shared RAM.
    let (load_in, ctrl_in) = (h.load_in.clone(), h.ctrl_in.clone());
    h.sim.tick_with(|| {
        load_in.call(load_req(A + 64, 3));
        ctrl_in.call(CacheCtrlCmd {
            space: 0,
            op: CBO_CLEAN,
            line_addr: A,
            tag: 7,
        });
    });
    h.cyc += 1;
    h.collect();
    let issue0 = h.cyc;
    let baseline = h.wait_ack(7) - issue0;
    h.ticks(6);
    cov.hit("maint_uncontested");
    // Contended: demand hit on A2 (same subbank RAM as A)
    // and maintenance on A in the same cycle.
    let conflicts0 = h.tag_conflicts();
    let (load_in, ctrl_in) = (h.load_in.clone(), h.ctrl_in.clone());
    h.sim.tick_with(|| {
        load_in.call(load_req(A2, 4));
        ctrl_in.call(CacheCtrlCmd {
            space: 0,
            op: CBO_CLEAN,
            line_addr: A,
            tag: 8,
        });
    });
    h.cyc += 1;
    h.collect();
    let issue1 = h.cyc;
    let ack1 = h.wait_ack(8);
    assert_eq!(
        ack1 - issue1,
        baseline + 1,
        "maintenance defers exactly one cycle under subbank contention"
    );
    assert!(h.tag_conflicts() > conflicts0, "contention counted");
    cov.hit("maint_deferred_once");
    let (_, r) = h.wait_resp(4);
    assert_eq!(r.fault, 0);
    assert_eq!(r.data, extract(&line_seed(A2), 0, 8), "demand data intact");
    h.ticks(6);
    assert_eq!(h.ack_count(8), 1, "maintenance ack exactly once, no loss");
    assert_eq!(
        h.load_log.iter().filter(|(_, r)| r.idx == 4).count(),
        1,
        "demand response exactly once"
    );
    cov.hit("maint_no_loss");
    cov.close(&["maint_uncontested", "maint_deferred_once", "maint_no_loss"]);
}

/// Spec 2.2 service-port gating: a drain occupying the
/// cluster's one write-capable service port defers a
/// same-cluster maintenance (different subbank) by one
/// cycle; both complete exactly once.
#[test]
fn drain_write_port_gates_maintenance() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H64::new();
    h.ticks(2);
    // Maintenance line: index10 = cluster0, bank1,
    // subbank1 -- shares only the cluster write-capable
    // service port with the drain into A (bank0/subbank0).
    const M: u64 = 0x2280;
    h.fill(A, 1);
    h.fill(M, 2);
    let issue0 = h.ctrl(M, 7);
    let baseline = h.wait_ack(7) - issue0;
    h.ticks(4);
    cov.hit("maint_uncontested");
    // Same cycle: masked drain merge into A (cluster0,
    // bank0/subbank0) and maintenance on M (cluster0,
    // bank1/subbank1).
    // Only the write-capable service port is shared.
    let deferrals0 = h.svc_deferrals();
    let (store_in, ctrl_in) = (h.store_in.clone(), h.ctrl_in.clone());
    let mut drain_line = CACHE_LINE_ZERO;
    for i in 0..64 {
        drain_line[i] = 0xA0u8.wrapping_add(i as u8);
    }
    h.sim.tick_with(|| {
        store_in.call(L1DPL2StoreReq {
            space: 0,
            phys_addr: A,
            size: 64,
            data: 0,
            cbo_type: CBO_NONE,
            idx: 0,
            is_frag1: false,
            memory_type: MEM_TYPE_CACHEABLE,
            line_data: drain_line,
            line_mask: 0xFF,
            ..L1DPL2StoreReq::default()
        });
        ctrl_in.call(CacheCtrlCmd {
            space: 0,
            op: CBO_CLEAN,
            line_addr: M,
            tag: 8,
        });
    });
    h.cyc += 1;
    h.collect();
    let issue1 = h.cyc;
    let ack1 = h.wait_ack(8);
    assert_eq!(
        ack1 - issue1,
        baseline + 1,
        "maintenance defers one cycle behind the drain write port"
    );
    assert!(h.svc_deferrals() > deferrals0, "service deferral counted");
    cov.hit("maint_deferred_by_write_port");
    h.ticks(6);
    assert_eq!(h.ack_count(8), 1, "maintenance ack exactly once");
    let r = h.hit(A, 3);
    assert_eq!(
        r.data,
        extract(&drain_line, 0, 8),
        "drain merge landed exactly once"
    );
    cov.hit("drain_no_loss");
    cov.close(&[
        "maint_uncontested",
        "maint_deferred_by_write_port",
        "drain_no_loss",
    ]);
}

/// Spec 2.2/3.7 hint-behind-hint fairness: two hints
/// waiting on their own acquisitions hold no service
/// port, so a third same-cluster hint arbitrates and
/// issues while both fills are still outstanding. All
/// three then capture normally (no late/dropped sample).
#[test]
fn hint_behind_hint_holds_no_service_port() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H64::new();
    h.ticks(2);
    // Cluster0, banks 0/1/2 (indices 0/2/4).
    let (la, lb, lc) = (0x2000u64, 0x2080u64, 0x2100u64);
    h.dpf(la, 1);
    let req_a = h.wait_mem_req(la);
    h.ticks(2);
    h.dpf(lb, 2);
    let req_b = h.wait_mem_req(lb);
    h.ticks(2);
    cov.hit("hints_waiting_on_fills");
    // Both service ports of cluster0 would be consumed by
    // re-arbitrating waiters; the third hint must still
    // get a port and issue its acquisition.
    h.dpf(lc, 3);
    let mut req_c = None;
    for _ in 0..8 {
        if let Some(r) = h.mem_req_for(lc) {
            req_c = Some(r);
            break;
        }
        h.tick();
    }
    let req_c = req_c.expect("third hint issues while two hints wait on fills");
    cov.hit("third_hint_issued");
    // Complete all fills; capture delivers normally.
    h.mem_respond(req_a);
    h.mem_respond(req_b);
    h.mem_respond(req_c);
    h.ticks(16);
    for (line, src) in [(la, 1usize), (lb, 2), (lc, 3)] {
        assert_eq!(
            h.mem_log.iter().filter(|(_, r)| r.paddr == line).count(),
            1,
            "one acquisition per hint line {line:#x}"
        );
        assert!(
            !h.fb_log
                .iter()
                .any(|(_, f)| f.source_id == src
                    && (f.event == PF_EV_LATE || f.event == PF_EV_DROPPED)),
            "hint {src} captures normally, not late/dropped: {:?}",
            h.fb_log
        );
    }
    cov.hit("hints_captured_normally");
    let r = h.hit(la, 4);
    assert_eq!(r.data, extract(&line_seed(la), 0, 8));
    cov.hit("hint_line_resident");
    cov.close(&[
        "hints_waiting_on_fills",
        "third_hint_issued",
        "hints_captured_normally",
        "hint_line_resident",
    ]);
}
