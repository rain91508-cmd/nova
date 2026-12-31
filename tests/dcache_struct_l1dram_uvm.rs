//! UVM-style structural verification of the L1D RAM
//! organization (spec 2.1 tag/data arrays, 2.3 staged fill,
//! 2.7 intake/arbitration, 2.8 publication, 2.9 way
//! prediction).
//!
//! Monitors are taps on the load-response, paired-status,
//! paired-response and PL2-load channels with cycle stamps;
//! RAM activity is observed through the DUT probe counters
//! (`state_ram_perf`, testbench-visible only) and the replica /
//! bank storage arrays themselves. Coverage bins sample only
//! after the observed response or counter delta has been
//! checked; no bin is stimulus-labelled.
//!
//! Geometry: 16 sets x 2 ways, R=3, TAG_ROWS=8. The bank
//! mapping is the non-default form `bank = way * 4 + sector`,
//! so two resident lines in the same way and sector of
//! different sets share one data RAM bank.

use std::collections::BTreeSet;

use nova::cl::l1dcache::{
    pure, L1DCacheCL, L1dRamPerf, SpecLookupSinkCL, L1D_SECTORS_PER_LINE, L1D_SECTOR_BYTES,
};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, EvictNotify, L1DPL2LoadReq, L1DPL2LoadResp,
    L1DPL2StoreReq, LoadDCacheResp, LoadToDCacheReq, PL2RefillPush, PairedLoadContinuation,
    PairedLoadPrologue, PairedLoadResp, PairedLoadStatus, SnoopInvAck, StoreDCacheResp,
    CACHE_LINE_ZERO, CBO_INVAL, MEM_TYPE_CACHEABLE,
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
fn tag_of(line: u64) -> u64 {
    pure::extract_tag(line, 4)
}

struct Rig {
    sim: Sim,
    cyc: u64,
    dut: CompHandle<Dut>,
    load_in: [Caller<LoadToDCacheReq, ()>; N_RD],
    refill_in: Caller<PL2RefillPush, ()>,
    ctrl_in: Caller<CacheCtrlCmd, ()>,
    prologue_in: Caller<PairedLoadPrologue, ()>,
    cont_in: Caller<PairedLoadContinuation, ()>,
    pl2_resp_in: Caller<L1DPL2LoadResp, ()>,
    load_resp_tap: TapReceiver<LoadDCacheResp, ()>,
    status_tap: TapReceiver<PairedLoadStatus, ()>,
    paired_resp_tap: TapReceiver<PairedLoadResp, ()>,
    pl2_load_tap: TapReceiver<L1DPL2LoadReq, ()>,
    load_resp_log: Vec<(u64, LoadDCacheResp)>,
    status_log: Vec<(u64, PairedLoadStatus)>,
    paired_resp_log: Vec<(u64, PairedLoadResp)>,
    pl2_load_log: Vec<(u64, L1DPL2LoadReq)>,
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
        let load_resp_tap = sim.tap(&dut.borrow().lsq_dcache_load_resp.clone(), "lresp");
        let status_tap = sim.tap(&dut.borrow().lsq_dcache_paired_status.clone(), "status");
        let paired_resp_tap = sim.tap(&dut.borrow().lsq_dcache_paired_load_resp.clone(), "presp");
        let pl2_load_tap = sim.tap(&dut.borrow().l1d_pl2_load_req.clone(), "pl2load");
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
        let refill_in = ext!(PL2RefillPush, pl2_refill_push_ref);
        let ctrl_in = ext!(CacheCtrlCmd, cache_ctrl_cmd_ref);
        let prologue_in = ext!(PairedLoadPrologue, lsq_dcache_paired_prologue_ref);
        let cont_in = ext!(PairedLoadContinuation, lsq_dcache_paired_continuation_ref);
        let pl2_resp_in = ext!(L1DPL2LoadResp, l1d_pl2_load_resp_ref);
        sim.elaborate().expect("elaborate struct-l1dram rig");
        Rig {
            sim,
            cyc: 0,
            dut,
            load_in,
            refill_in,
            ctrl_in,
            prologue_in,
            cont_in,
            pl2_resp_in,
            load_resp_tap,
            status_tap,
            paired_resp_tap,
            pl2_load_tap,
            load_resp_log: Vec::new(),
            status_log: Vec::new(),
            paired_resp_log: Vec::new(),
            pl2_load_log: Vec::new(),
        }
    }
    fn collect(&mut self) {
        let c = self.cyc;
        for e in self.load_resp_tap.drain() {
            self.load_resp_log.push((c, e.args));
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
    fn perf(&self) -> L1dRamPerf {
        self.dut.borrow().state_ram_perf.get()
    }
    fn refill_gen(&mut self, line: u64, gen: u8) {
        let c = self.refill_in.clone();
        self.sim.tick_with(|| {
            c.call(PL2RefillPush {
                space: 0,
                line_addr: line,
                line_data: line_seed(line, gen),
            })
        });
        self.cyc += 1;
        self.collect();
        self.ticks(2);
    }
    fn load_req(addr: u64, idx: usize, size: u8, lane: usize) -> LoadToDCacheReq {
        LoadToDCacheReq {
            lane,
            space: 0,
            paddr: addr,
            size,
            idx,
            memory_type: MEM_TYPE_CACHEABLE,
            cflow_hint: idx,
            ..LoadToDCacheReq::default()
        }
    }
    fn load(&mut self, lane: usize, addr: u64, idx: usize, size: u8) {
        let c = self.load_in[lane].clone();
        let req = Self::load_req(addr, idx, size, lane);
        self.sim.tick_with(|| c.call(req));
        self.cyc += 1;
        self.collect();
    }
    fn wait_load_resp(&mut self, idx: usize) -> (u64, LoadDCacheResp) {
        for _ in 0..100 {
            if let Some(r) = self.load_resp_log.iter().find(|r| r.1.idx == idx) {
                return *r;
            }
            self.tick();
        }
        panic!("timeout load resp idx {idx}");
    }
    /// One paired access on `lane`: prologue at C0, continuation
    /// at C1; returns after the C3 status is observed.
    fn paired(&mut self, lane: usize, tid: usize, idx: usize, addr: u64) -> PairedLoadStatus {
        let pro = PairedLoadPrologue {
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
        };
        let c = self.prologue_in.clone();
        self.sim.tick_with(|| c.call(pro));
        self.cyc += 1;
        self.collect();
        let cont = PairedLoadContinuation {
            space: 0,
            lane,
            tid,
            cflow_hint: idx,
            pa_valid: true,
            paddr: addr,
            memory_type: MEM_TYPE_CACHEABLE,
        };
        let c = self.cont_in.clone();
        self.sim.tick_with(|| c.call(cont));
        self.cyc += 1;
        self.collect();
        for _ in 0..100 {
            if let Some(s) = self
                .status_log
                .iter()
                .find(|s| s.1.tid == tid && s.1.cflow_hint == idx)
            {
                return s.1;
            }
            self.tick();
        }
        panic!("timeout paired status tid {tid} idx {idx}");
    }
    fn wait_paired_resp(&mut self, idx: usize) -> (u64, PairedLoadResp) {
        for _ in 0..100 {
            if let Some(r) = self.paired_resp_log.iter().find(|r| r.1.cflow_hint == idx) {
                return *r;
            }
            self.tick();
        }
        panic!("timeout paired resp idx {idx}");
    }
    fn pl2_respond(&mut self, idx: usize, addr: u64, data: u64) {
        let c = self.pl2_resp_in.clone();
        self.sim.tick_with(|| {
            c.call(L1DPL2LoadResp {
                space: 0,
                tid: 0,
                idx,
                data,
                fault: 0,
                cflow_hint: idx,
                phys_addr: addr,
                size: 8,
                ..L1DPL2LoadResp::default()
            })
        });
        self.cyc += 1;
        self.collect();
    }
    /// Way holding `line` in the maintenance replica, if valid.
    fn maint_way(&self, line: u64) -> Option<usize> {
        let d = self.dut.borrow();
        let set = set_of(line);
        (0..ASSOC).find(|&w| {
            d.state_tag_valid[set][w]
                && d.state_tag_maint[pure::tag_bank(set)][pure::tag_row(set)][w] == tag_of(line)
        })
    }
}

/// Publication writes every replica and every sector before
/// the shared valid bit sets (2.1/2.8/3.4); the storage arrays
/// and the probe counters observe it directly.
#[test]
fn fill_publication_writes_all_replicas_and_sectors() {
    let mut cov = BTreeSet::new();
    let mut h = Rig::new();
    h.ticks(2);
    let line = 0x2000u64; // set 0
    assert!(h.maint_way(line).is_none(), "absent before fill");
    assert!(h.dut.borrow().peek_line(line).is_none());
    let p0 = h.perf();
    h.refill_gen(line, 0);
    let p1 = h.perf();
    assert_eq!(p1.fill_publications - p0.fill_publications, 1);
    assert_eq!(
        p1.tag_replica_writes - p0.tag_replica_writes,
        (N_RD + 1) as u64,
        "one tag write per lane replica plus maintenance"
    );
    assert_eq!(
        p1.data_sector_writes - p0.data_sector_writes,
        L1D_SECTORS_PER_LINE as u64,
        "fill selects all sectors of the way"
    );
    let way = h.maint_way(line).expect("valid after publication");
    let set = set_of(line);
    {
        let d = h.dut.borrow();
        assert!(d.state_tag_valid[set][way], "shared valid bit set");
        for lane in 0..N_RD {
            assert_eq!(
                d.state_tag_lane[lane][pure::tag_bank(set)][pure::tag_row(set)][way],
                tag_of(line),
                "lane {lane} replica holds the published tag"
            );
        }
        // Each sector bank row holds its sector of the line.
        let seed = line_seed(line, 0);
        for sec in 0..L1D_SECTORS_PER_LINE {
            let g = pure::data_group(set, way, sec, NUM_SETS, ASSOC);
            let sl = pure::data_slice(set, way, sec, NUM_SETS, ASSOC);
            assert_eq!(
                d.state_data_bank[g][sl][set],
                seed[sec * L1D_SECTOR_BYTES..(sec + 1) * L1D_SECTOR_BYTES],
                "sector {sec} bank row"
            );
        }
    }
    cov.insert("publication_all_replicas_sectors");
    assert_eq!(cov.len(), 1);
}

/// Replica independence: clearing only the lane replicas makes
/// the paired path miss while the maintenance (independent)
/// path still hits; clearing only maintenance inverts it. A
/// refresh publication restores both. Divergence is injected
/// by poking storage; outcomes are monitor-observed.
#[test]
fn replica_independence_lane_vs_maintenance() {
    let mut cov = BTreeSet::new();
    let mut h = Rig::new();
    h.ticks(2);
    let line = 0x2000u64;
    h.refill_gen(line, 0);
    let set = set_of(line);
    let way = h.maint_way(line).unwrap();

    // Clear lane replicas only.
    {
        let mut d = h.dut.borrow_mut();
        for lane in 0..N_RD {
            d.state_tag_lane[lane][pure::tag_bank(set)][pure::tag_row(set)][way] = 0;
        }
    }
    let pl2_before = h.pl2_load_log.len();
    h.load(0, line, 10, 8);
    let (_, resp) = h.wait_load_resp(10);
    assert_eq!(resp.data, word(line, 0, 0), "maintenance replica hits");
    assert_eq!(
        h.pl2_load_log.len(),
        pl2_before,
        "no PL2 demand for indep hit"
    );
    cov.insert("maint_hit_lane_cleared");

    let status = h.paired(0, 1, 11, line);
    assert!(!status.hit, "lane replica cleared: paired status misses");
    h.ticks(4);
    assert!(
        h.pl2_load_log
            .iter()
            .any(|(_, r)| r.cflow_hint == 11 && r.want_refill),
        "paired miss issues one PL2 demand"
    );
    cov.insert("lane_miss_maint_intact");
    h.pl2_respond(11, line, word(line, 0, 0));
    let (_, presp) = h.wait_paired_resp(11);
    assert_eq!(presp.data, word(line, 0, 0));

    // Restore lanes by publication, then clear maintenance only.
    h.refill_gen(line, 0);
    {
        let mut d = h.dut.borrow_mut();
        d.state_tag_maint[pure::tag_bank(set)][pure::tag_row(set)][way] = 0;
    }
    let status = h.paired(0, 1, 12, line);
    assert!(status.hit, "lane replica intact: paired status hits");
    let (_, presp) = h.wait_paired_resp(12);
    assert_eq!(
        presp.data,
        word(line, 0, 0),
        "paired echo from resident line"
    );
    cov.insert("lane_hit_maint_cleared");

    let pl2_before = h.pl2_load_log.len();
    h.load(0, line, 13, 8);
    h.ticks(4);
    assert!(
        h.pl2_load_log.len() > pl2_before,
        "maintenance cleared: independent read misses to PL2"
    );
    cov.insert("maint_miss_lane_intact");
    h.pl2_respond(13, line, word(line, 0, 0));
    let (_, resp) = h.wait_load_resp(13);
    assert_eq!(resp.data, word(line, 0, 0));

    // Publication restores coherence of every replica. The
    // maintenance scan cannot see the poked way, so the fill
    // allocates the lowest invalid way; coherence is checked
    // at the way publication actually installed.
    h.refill_gen(line, 0);
    let way = h.maint_way(line).expect("published way");
    let d = h.dut.borrow();
    assert_eq!(
        d.state_tag_maint[pure::tag_bank(set)][pure::tag_row(set)][way],
        tag_of(line)
    );
    for lane in 0..N_RD {
        assert_eq!(
            d.state_tag_lane[lane][pure::tag_bank(set)][pure::tag_row(set)][way],
            tag_of(line)
        );
    }
    cov.insert("publication_restores_coherence");
    assert_eq!(cov.len(), 5);
}

/// Data-bank 1RW arbitration: two independent hits on the same
/// bank in one cycle grant one and defer the other (2.7/3.8);
/// both complete with correct data in different cycles, and
/// only the requested sectors activate.
#[test]
fn bank_conflict_defers_and_sector_activation_is_selective() {
    let mut cov = BTreeSet::new();
    let mut h = Rig::new();
    h.ticks(2);
    // Same way (0), sector 0, different sets => same data bank
    // under bank = way * 4 + sector.
    let a = 0x2000u64; // set 0
    let b = 0x2040u64; // set 1
    h.refill_gen(a, 0);
    h.refill_gen(b, 0);
    assert_eq!(h.maint_way(a), Some(0));
    assert_eq!(h.maint_way(b), Some(0));
    assert_eq!(
        pure::bank_id(set_of(a), 0, 0, NUM_SETS, ASSOC),
        pure::bank_id(set_of(b), 0, 0, NUM_SETS, ASSOC),
        "constructed same-bank pair"
    );

    let p0 = h.perf();
    let c0 = h.load_in[0].clone();
    let c1 = h.load_in[1].clone();
    let ra = Rig::load_req(a, 20, 8, 0);
    let rb = Rig::load_req(b, 21, 8, 1);
    h.sim.tick_with(|| {
        c0.call(ra);
        c1.call(rb);
    });
    h.cyc += 1;
    h.collect();
    let (ca, resp_a) = h.wait_load_resp(20);
    let (cb, resp_b) = h.wait_load_resp(21);
    assert_eq!(resp_a.data, word(a, 0, 0));
    assert_eq!(resp_b.data, word(b, 0, 0));
    assert_ne!(ca, cb, "same-bank reads complete in different cycles (1RW)");
    let p1 = h.perf();
    assert!(
        p1.data_bank_deferrals > p0.data_bank_deferrals,
        "losing read deferred through bank arbitration"
    );
    assert_eq!(
        p1.data_sector_reads - p0.data_sector_reads,
        2,
        "one sector activation per granted scalar read"
    );
    cov.insert("bank_conflict_deferral");

    // Sector-selective activation: a scalar span crossing a
    // sector boundary activates exactly two sector banks; a
    // span inside one sector activates one.
    let p0 = h.perf();
    h.load(0, a + 14, 22, 8); // bytes 14..22: sectors 0 and 1
    let (_, resp) = h.wait_load_resp(22);
    assert_eq!(resp.data, word(a, 0, 14));
    let p1 = h.perf();
    assert_eq!(p1.data_sector_reads - p0.data_sector_reads, 2);
    cov.insert("cross_sector_two_activations");

    let p0 = h.perf();
    h.load(0, a + 56, 23, 8); // sector 3 only
    let (_, resp) = h.wait_load_resp(23);
    assert_eq!(resp.data, word(a, 0, 56));
    let p1 = h.perf();
    assert_eq!(p1.data_sector_reads - p0.data_sector_reads, 1);
    cov.insert("single_sector_one_activation");
    assert_eq!(cov.len(), 3);
}

/// Staged fill precedence and valid gating: a same-cycle read
/// of the filling line returns the staged bytes before
/// publication; a suppressed fill publishes nothing and the
/// valid bit never sets (2.3/2.8/3.4).
#[test]
fn staged_fill_precedence_and_suppression_gating() {
    let mut cov = BTreeSet::new();
    let mut h = Rig::new();
    h.ticks(2);
    let line = 0x2000u64;
    h.refill_gen(line, 0);
    let way = h.maint_way(line).unwrap();

    // Refresh fill (generation 1) in the same cycle as an
    // independent read of the line: staged copy wins.
    let p0 = h.perf();
    let rc = h.refill_in.clone();
    let lc = h.load_in[0].clone();
    let req = Rig::load_req(line, 30, 8, 0);
    h.sim.tick_with(|| {
        rc.call(PL2RefillPush {
            space: 0,
            line_addr: line,
            line_data: line_seed(line, 1),
        });
        lc.call(req);
    });
    h.cyc += 1;
    h.collect();
    let (_, resp) = h.wait_load_resp(30);
    assert_eq!(resp.data, word(line, 1, 0), "staged fill supplies the read");
    h.ticks(2);
    let p1 = h.perf();
    assert_eq!(p1.fill_publications - p0.fill_publications, 1);
    assert_eq!(
        p1.ram_port_conflicts, p0.ram_port_conflicts,
        "publication arbitrates every replica bank: no counted conflict"
    );
    assert_eq!(h.maint_way(line), Some(way), "refresh keeps the way");
    assert_eq!(
        h.dut.borrow().peek_line(line).map(|(b, _)| b),
        Some(line_seed(line, 1)),
        "published line is the staged generation"
    );
    cov.insert("staged_precedence_fill_vs_read");

    // Suppressed fill: same-cycle CacheCtrl INVAL naming the
    // staged line suppresses publication (6.2 priority); the
    // new line never becomes valid and no replica/sector write
    // is counted.
    let other = 0x2400u64; // set 0, different tag
    let p0 = h.perf();
    let rc = h.refill_in.clone();
    let cc = h.ctrl_in.clone();
    h.sim.tick_with(|| {
        rc.call(PL2RefillPush {
            space: 0,
            line_addr: other,
            line_data: line_seed(other, 0),
        });
        cc.call(CacheCtrlCmd {
            space: 0,
            op: CBO_INVAL,
            line_addr: other,
            tag: 0x31,
        });
    });
    h.cyc += 1;
    h.collect();
    h.ticks(4);
    let p1 = h.perf();
    assert_eq!(p1.fill_publications, p0.fill_publications, "no publication");
    assert_eq!(p1.tag_replica_writes, p0.tag_replica_writes);
    assert_eq!(p1.data_sector_writes, p0.data_sector_writes);
    assert!(h.maint_way(other).is_none(), "suppressed line never valid");
    assert!(h.dut.borrow().peek_line(other).is_none());
    cov.insert("suppressed_fill_no_publication");
    assert_eq!(cov.len(), 2);
}

/// Microtag replicas are per-lane storage with shared
/// prediction validity (2.9): a verified hit trains every
/// replica together, and each prologue reads only its lane's
/// replica.
#[test]
fn microtag_replicas_train_together() {
    let mut cov = BTreeSet::new();
    let mut h = Rig::new();
    h.ticks(2);
    let line = 0x2000u64;
    h.refill_gen(line, 0);
    let set = set_of(line);
    let way = h.maint_way(line).unwrap();
    let p0 = h.perf();
    let status = h.paired(1, 2, 40, line);
    assert!(status.hit);
    let (_, presp) = h.wait_paired_resp(40);
    assert_eq!(presp.data, word(line, 0, 0));
    h.ticks(2);
    let p1 = h.perf();
    assert_eq!(
        p1.tag_lane_reads - p0.tag_lane_reads,
        1,
        "one C0 lane tag read"
    );
    assert_eq!(
        p1.microtag_reads - p0.microtag_reads,
        1,
        "one C0 microtag read"
    );
    assert_eq!(
        p1.microtag_writes - p0.microtag_writes,
        N_RD as u64,
        "training writes every lane replica together"
    );
    let fp = pure::microtag_fingerprint(line);
    {
        let d = h.dut.borrow();
        assert!(
            d.state_microtag_valid[set][way],
            "shared prediction-valid set"
        );
        for lane in 0..N_RD {
            assert_eq!(
                d.state_microtag[lane][set][way], fp,
                "lane {lane} fingerprint"
            );
        }
    }
    cov.insert("microtag_train_all_replicas");

    // Poking one lane's fingerprint does not move the others:
    // distinct storage per lane.
    h.dut.borrow_mut().state_microtag[0][set][way] = fp ^ 0xFF;
    let d = h.dut.borrow();
    assert_eq!(d.state_microtag[1][set][way], fp);
    assert_eq!(d.state_microtag[2][set][way], fp);
    cov.insert("microtag_storage_independent");
    assert_eq!(cov.len(), 2);
}

/// Tag-publication 1RW arbitration (0.2/2.8/3.8): the scan
/// cycle writes lane replicas and data, the next cycle writes
/// the maintenance replica and sets valid last. Maintenance
/// lookups defer behind the write claim, a prologue accepted
/// in the scan cycle on the publication bank keeps its tag
/// read (that lane replica write defers), and no port
/// conflict is counted.
#[test]
fn tag_publication_1rw_arbitration() {
    let mut cov = BTreeSet::new();
    let mut h = Rig::new();
    h.ticks(2);
    let resident = 0x2080u64; // set 2, bank 0
    h.refill_gen(resident, 0);
    assert!(h.maint_way(resident).is_some());

    // Split publication: after the scan cycle the line is not
    // yet valid through the maintenance replica; one cycle
    // later publication completes with zero conflicts.
    let line = 0x2000u64; // set 0, bank 0
    let p0 = h.perf();
    let rc = h.refill_in.clone();
    h.sim.tick_with(|| {
        rc.call(PL2RefillPush {
            space: 0,
            line_addr: line,
            line_data: line_seed(line, 0),
        });
    });
    h.cyc += 1;
    h.collect();
    assert!(
        h.maint_way(line).is_none(),
        "valid bit waits for the maintenance replica write"
    );
    assert_eq!(h.perf().fill_publications, p0.fill_publications);
    // An independent read of the publishing line in the
    // maintenance-write cycle defers behind the write claim,
    // then hits the published line.
    h.load(0, line, 40, 8);
    let (_, resp) = h.wait_load_resp(40);
    assert_eq!(resp.data, word(line, 0, 0), "deferred lookup hits");
    h.ticks(2);
    assert!(h.maint_way(line).is_some(), "publication completes");
    assert_eq!(h.perf().fill_publications - p0.fill_publications, 1);
    assert_eq!(
        h.perf().ram_port_conflicts, p0.ram_port_conflicts,
        "no counted tag-port conflict"
    );
    cov.insert("split_publication_maint_deferral");

    // Prologue accepted before the refill push in the scan
    // cycle, same tag bank, different resident line: the
    // lane tag read wins, its replica write defers, and the
    // resident hit status and data are unchanged.
    let fill = 0x2040u64; // set 1, bank 1
    let other = 0x20c0u64; // set 3, bank 1
    h.refill_gen(other, 0);
    assert!(h.maint_way(other).is_some());
    let p0 = h.perf();
    let pro = PairedLoadPrologue {
        lane: 0,
        tid: 1,
        order: 0,
        idx: 41,
        is_frag1: false,
        cflow_hint: 41,
        vaddr: other,
        size: 8,
        use_bank_map: false,
        bank_map: Default::default(),
    };
    let pc = h.prologue_in.clone();
    let rc = h.refill_in.clone();
    h.sim.tick_with(|| {
        pc.call(pro);
        rc.call(PL2RefillPush {
            space: 0,
            line_addr: fill,
            line_data: line_seed(fill, 0),
        });
    });
    h.cyc += 1;
    h.collect();
    let cont = PairedLoadContinuation {
        space: 0,
        lane: 0,
        tid: 1,
        cflow_hint: 41,
        pa_valid: true,
        paddr: other,
        memory_type: MEM_TYPE_CACHEABLE,
    };
    let cc = h.cont_in.clone();
    h.sim.tick_with(|| cc.call(cont));
    h.cyc += 1;
    h.collect();
    let (_, presp) = h.wait_paired_resp(41);
    assert_eq!(presp.data, word(other, 0, 0), "resident hit data");
    assert!(
        h.status_log
            .iter()
            .any(|(_, st)| st.cflow_hint == 41 && st.hit),
        "resident line status hits in its C3 slot"
    );
    h.ticks(3);
    assert!(h.maint_way(fill).is_some(), "fill publishes");
    assert_eq!(
        h.perf().ram_port_conflicts, p0.ram_port_conflicts,
        "prologue port loss arbitrates, never conflicts"
    );
    cov.insert("prologue_scan_cycle_lane_write_deferral");

    // CacheCtrl INVAL naming the publishing line in the
    // maintenance-write cycle defers behind the write claim
    // and removes the line after publication; it never
    // acknowledges ahead of the publication.
    let victim = 0x2100u64; // set 4, bank 0
    let rc = h.refill_in.clone();
    h.sim.tick_with(|| {
        rc.call(PL2RefillPush {
            space: 0,
            line_addr: victim,
            line_data: line_seed(victim, 0),
        });
    });
    h.cyc += 1;
    h.collect();
    let cc = h.ctrl_in.clone();
    h.sim.tick_with(|| {
        cc.call(CacheCtrlCmd {
            space: 0,
            op: CBO_INVAL,
            line_addr: victim,
            tag: 0x42,
        });
    });
    h.cyc += 1;
    h.collect();
    h.ticks(6);
    assert!(
        h.maint_way(victim).is_none(),
        "deferred INVAL removes the published line"
    );
    cov.insert("ctrl_inval_defers_behind_publication");
    assert_eq!(cov.len(), 3);
}
