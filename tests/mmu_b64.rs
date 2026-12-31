//! B64 directed tests: parameter census and construction
//! refusals, geometry bounds, dead-state removal guards,
//! root-mode protocol asserts, walk-cache victim eviction,
//! and MMU-level end-to-end SFENCE (spec sections 2, 4.1,
//! 4.7, 4.12, 4.13, 4.17). Expected values come from the
//! spec, never the DUT. The fence producer decode-to-commit
//! path is covered in the S4 tests; the fence test here
//! presents on the `mmu_fence` port of the MMU itself.

use nova::cl::itlb::{ItlbMemReq, ITLBCL};
use nova::cl::mmu::MMUCL;
use nova::cl::tlbi_controller::{TidSinkCL, TlbiControllerCL};
use nova::cl::types::{
    ITLBReq, ITLBResp, MMUADResp, MMUADWrite, MMUFence, MMUFenceScope, MMUPL2Req, MMUPL2Resp,
    TranslateReq, TranslateResult, ITLB_REQ_EMPTY, ITLB_RESP_EMPTY, MMU_CMD_LD, MMU_CMD_ST,
    MMU_FENCE_SFENCE_VMA, TRANSLATE_REQ_EMPTY, TRANSLATE_RESULT_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};

// Parameter order in every MMUCL type below: DTLBEntries,
// ITLBEntries, WalkCacheEntriesPerLevel, L2Sets, L2Ways,
// NumWalkers, MissQueueDepth, RespQueueDepth, DTLBWays,
// DTLBBanks, ITLBWays, L2Banks, L2ReqPerCycle, DTLBPorts,
// WalkCacheLookupsPerCycle, NT, LANES, DTLBSets,
// ITLBSets (the derived set counts). Trailing parameters keep
// their defaults where omitted.

const SATP_ASID1: u64 = (8u64 << 60) | (1u64 << 44) | 0x10;
const PTE_V: u64 = 0x01;
const PTE_R: u64 = 0x02;
const PTE_W: u64 = 0x04;
const PTE_X: u64 = 0x08;
const PTE_A: u64 = 0x40;
const PTE_D: u64 = 0x80;

fn pte(ppn: u64, flags: u64) -> u64 {
    (ppn << 10) | flags
}

macro_rules! sink {
    ($name:ident, $msg:ty, $empty:expr) => {
        #[cl_component]
        struct $name {
            #[state(default = [$empty; 64])]
            pub items: [$msg; 64],
            #[state(default = 0)]
            pub len: usize,
            #[pending]
            pub q: PendingBatch<$msg, 16>,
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
                for m in self.q.drain() {
                    if self.len < 64 {
                        self.items[self.len] = m;
                        self.len += 1;
                    }
                }
            }
        }
    };
}

sink!(DRespSink, TranslateResult, TRANSLATE_RESULT_EMPTY);
sink!(IRespSink, ITLBResp, ITLB_RESP_EMPTY);
sink!(
    Pl2ReqSink,
    MMUPL2Req,
    MMUPL2Req { space: 0, paddr: 0, size: 0, id: 0 }
);
sink!(
    AdWriteSink,
    MMUADWrite,
    MMUADWrite { space: 0, paddr: 0, expected_pte: 0, new_pte: 0, id: 0 }
);
sink!(ItlbMemReqSink, ItlbMemReq, ItlbMemReq { paddr: 0 });

macro_rules! harness_mod {
    ($modname:ident, $dut:ty) => {
        #[allow(dead_code)]
        mod $modname {
            use super::*;
            pub type DUT = $dut;
            pub struct Harness {
                pub sim: Sim,
                pub dut: ratchet::CompHandle<DUT>,
                pub d_resp: ratchet::CompHandle<DRespSink>,
                pub i_resp: ratchet::CompHandle<IRespSink>,
                pub pl2_req: ratchet::CompHandle<Pl2ReqSink>,
                pub ad_wr: ratchet::CompHandle<AdWriteSink>,
                pub d_in: Caller<TranslateReq, ()>,
                pub i_in: Caller<ITLBReq, ()>,
                pub fence_in: Caller<MMUFence, ()>,
                pub pl2_resp_in: Caller<MMUPL2Resp, ()>,
                pub ad_resp_in: Caller<MMUADResp, ()>,
                pub leaf_flags: u64,
                pub pl2_answered: usize,
                pub ad_answered: usize,
            }

            impl Harness {
                pub fn new() -> Self {
                    let mut sim = Sim::new();
                    let dut = sim.add_named("mmu", DUT::construct());
                    let d_resp = sim.add_named("d_resp", DRespSink::construct());
                    let i_resp = sim.add_named("i_resp", IRespSink::construct());
                    let pl2_req = sim.add_named("pl2_req", Pl2ReqSink::construct());
                    let ad_wr = sim.add_named("ad_wr", AdWriteSink::construct());
                    let tlbi_sink = sim.add_named("tlbi_sink", TidSinkCL::construct());
                    {
                        let mut d = dut.borrow_mut();
                        bind(&mut d.translate_result, &d_resp, DRespSink::recv_ref());
                        bind(&mut d.itlb_resp, &i_resp, IRespSink::recv_ref());
                        bind(&mut d.itlb_resp2, &i_resp, IRespSink::recv_ref());
                        bind(&mut d.mmu_pl2_req, &pl2_req, Pl2ReqSink::recv_ref());
                        bind(&mut d.mmu_pl2_ad_write, &ad_wr, AdWriteSink::recv_ref());
                        bind(&mut d.mmu_tlbi_sweep_done, &tlbi_sink, TidSinkCL::recv_ref());
                    }
                    let mut d_in = Caller::unbound();
                    let mut i_in = Caller::unbound();
                    let mut fence_in = Caller::unbound();
                    let mut pl2_resp_in = Caller::unbound();
                    let mut ad_resp_in = Caller::unbound();
                    bind(&mut d_in, &dut, DUT::translate_req_ref());
                    bind(&mut i_in, &dut, DUT::itlb_req_ref());
                    bind(&mut fence_in, &dut, DUT::mmu_fence_ref());
                    bind(&mut pl2_resp_in, &dut, DUT::mmu_pl2_resp_ref());
                    bind(&mut ad_resp_in, &dut, DUT::mmu_pl2_ad_resp_ref());
                    sim.declare_external(&d_in);
                    sim.declare_external(&i_in);
                    sim.declare_external(&fence_in);
                    sim.declare_external(&pl2_resp_in);
                    sim.declare_external(&ad_resp_in);
                    sim.elaborate().expect("elaborate MMUCL");
                    Harness {
                        sim,
                        dut,
                        d_resp,
                        i_resp,
                        pl2_req,
                        ad_wr,
                        d_in,
                        i_in,
                        fence_in,
                        pl2_resp_in,
                        ad_resp_in,
                        leaf_flags: PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D,
                        pl2_answered: 0,
                        ad_answered: 0,
                    }
                }

                fn pte_for(&self, paddr: u64) -> u64 {
                    if paddr >= 0x12000 {
                        pte(0x80000 + (paddr - 0x12000) / 8, self.leaf_flags)
                    } else if paddr >= 0x11000 {
                        pte(0x12, PTE_V)
                    } else {
                        pte(0x11, PTE_V)
                    }
                }

                pub fn tick(&mut self) {
                    let mut pl2_resps = Vec::new();
                    {
                        let sink = self.pl2_req.borrow();
                        while self.pl2_answered < sink.len {
                            let r = sink.items[self.pl2_answered];
                            pl2_resps.push(MMUPL2Resp {
                                id: r.id,
                                data: self.pte_for(r.paddr),
                                fault: 0,
                            });
                            self.pl2_answered += 1;
                        }
                    }
                    let mut ad_resps = Vec::new();
                    {
                        let sink = self.ad_wr.borrow();
                        while self.ad_answered < sink.len {
                            let w = sink.items[self.ad_answered];
                            ad_resps.push(MMUADResp {
                                id: w.id,
                                success: true,
                                fault: 0,
                            });
                            self.ad_answered += 1;
                        }
                    }
                    let pr = self.pl2_resp_in.clone();
                    let ar = self.ad_resp_in.clone();
                    self.sim.tick_with(|| {
                        for r in &pl2_resps {
                            pr.call(*r);
                        }
                        for r in &ad_resps {
                            ar.call(*r);
                        }
                    });
                }

                pub fn ticks(&mut self, n: usize) {
                    for _ in 0..n {
                        self.tick();
                    }
                }

                pub fn send_d(&mut self, req: TranslateReq) {
                    let di = self.d_in.clone();
                    self.sim.tick_with(|| di.call(req));
                }

                pub fn send_i(&mut self, req: ITLBReq) {
                    let ii = self.i_in.clone();
                    self.sim.tick_with(|| ii.call(req));
                }

                pub fn send_fence_all(&mut self) {
                    let fi = self.fence_in.clone();
                    self.sim.tick_with(|| {
                        fi.call(MMUFence {
                            form: MMU_FENCE_SFENCE_VMA,
                            scope: MMUFenceScope {
                                addr: None,
                                asid: None,
                                vmid: None,
                            },
                        })
                    });
                }

                pub fn d_len(&self) -> usize {
                    self.d_resp.borrow().len
                }
                pub fn pl2_len(&self) -> usize {
                    self.pl2_req.borrow().len
                }
                pub fn d_item(&self, i: usize) -> TranslateResult {
                    self.d_resp.borrow().items[i]
                }
                pub fn wait_d(&mut self, n: usize) {
                    for _ in 0..400 {
                        if self.d_len() >= n {
                            return;
                        }
                        self.tick();
                    }
                    panic!("timeout waiting for {n} D responses, have {}", self.d_len());
                }
                pub fn wait_fence_done(&mut self) {
                    self.ticks(2);
                    for _ in 0..4000 {
                        if !self.dut.borrow().state_fence_active {
                            return;
                        }
                        self.tick();
                    }
                    panic!("timeout waiting for fence completion");
                }
            }
        }
    };
}

// Default geometry is the spec section 2 default set, taken
// from the type defaults with no explicit parameter.
harness_mod!(default_geo, MMUCL);
harness_mod!(small_geo, MMUCL<8, 4, 8, 8, 4, 1, 4, 8, 4, 2, 4, 2, 2, 7, 1, 1, 1, 2, 1>);
harness_mod!(walkers1, MMUCL<64, 16, 32, 256, 8, 1, 8, 16, 4, 8, 4, 2, 2, 7>);
harness_mod!(walkers8, MMUCL<64, 16, 32, 256, 8, 8, 8, 16, 4, 8, 4, 2, 2, 7>);
harness_mod!(l2_req1, MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 1, 7>);
harness_mod!(l2_req7, MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 8, 7, 7>);
harness_mod!(wc1, MMUCL<8, 4, 1, 8, 4, 1, 4, 8, 4, 2, 4, 2, 2, 7, 1, 1, 1, 2, 1>);
harness_mod!(wc2, MMUCL<8, 4, 2, 8, 4, 1, 4, 8, 4, 2, 4, 2, 2, 7, 1, 1, 1, 2, 1>);

fn d_req(tag: usize, vaddr: u64, cmd: u8) -> TranslateReq {
    let mut r = TRANSLATE_REQ_EMPTY;
    r.tag = tag;
    r.vaddr = vaddr;
    r.cmd = cmd;
    r.cur_priv = 1;
    r.satp = SATP_ASID1;
    r.hade_m = true;
    r.tlb_hint = tag as u64;
    r
}

fn i_req(txn: u16, vaddr: u64) -> ITLBReq {
    let mut r = ITLB_REQ_EMPTY;
    r.valid = true;
    r.txn_id = txn;
    r.vaddr = vaddr;
    r.cur_priv = 1;
    r.satp = SATP_ASID1;
    r
}

/// Miss, hit, and fault in one geometry. The miss walks three
/// table levels; the hit reads no table; the fault fills
/// nothing and names the walk as its source.
macro_rules! smoke_test {
    ($name:ident, $modname:ident) => {
        #[test]
        fn $name() {
            let mut h = $modname::Harness::new();
            h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
            h.wait_d(1);
            let r1 = h.d_item(0);
            assert!(!r1.fault.fault_valid, "miss walk must answer");
            assert!(!r1.l1_hit, "walk answer is not a data TLB hit");
            assert_eq!(h.pl2_len(), 3, "cold walk reads three levels");
            let reads = h.pl2_len();
            h.send_d(d_req(2, 0x1040, MMU_CMD_ST));
            h.wait_d(2);
            let r2 = h.d_item(1);
            assert!(r2.l1_hit, "second access hits the filled entry");
            assert_eq!(r2.paddr & 0xFFF, 0x40);
            assert_eq!(h.pl2_len(), reads, "hit reads no table");
            h.leaf_flags = 0;
            h.send_d(d_req(3, 0x2000, MMU_CMD_LD));
            h.wait_d(3);
            let r3 = h.d_item(2);
            assert!(r3.fault.fault_valid, "invalid leaf faults");
            assert!(!r3.l1_hit, "walk fault names the walk as source");
        }
    };
}

smoke_test!(default_geometry_miss_hit_fault, default_geo);
smoke_test!(small_geometry_miss_hit_fault, small_geo);
smoke_test!(walkers_one_smoke, walkers1);
smoke_test!(walkers_eight_smoke, walkers8);
smoke_test!(l2_req_one_smoke, l2_req1);
smoke_test!(l2_req_seven_smoke, l2_req7);
smoke_test!(walk_cache_one_entry_walk_completes, wc1);
smoke_test!(walk_cache_two_entries_walk_completes, wc2);

/// MMU-level end-to-end SFENCE: fill, hit with no table read,
/// fence on the `mmu_fence` port, then the same address walks
/// again and answers from the new table read.
#[test]
fn sfence_end_to_end_at_mmu_port() {
    let mut h = default_geo::Harness::new();
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    h.wait_d(1);
    assert!(!h.d_item(0).fault.fault_valid);
    let reads = h.pl2_len();
    h.send_d(d_req(2, 0x1000, MMU_CMD_LD));
    h.wait_d(2);
    assert!(h.d_item(1).l1_hit, "entry hits before the fence");
    assert_eq!(h.pl2_len(), reads, "hit reads no table");
    h.send_fence_all();
    h.wait_fence_done();
    let reads = h.pl2_len();
    h.send_d(d_req(3, 0x1000, MMU_CMD_LD));
    h.wait_d(3);
    let r = h.d_item(2);
    assert!(!r.fault.fault_valid, "post-fence walk answers");
    assert!(!r.l1_hit, "post-fence answer comes from the walk");
    assert!(
        h.pl2_len() > reads,
        "post-fence access reads the table again"
    );
    assert_eq!(r.paddr, h.d_item(0).paddr, "same leaf answers");
}

/// Walk-cache victim eviction, section 4.12: with one entry
/// per level, a walk under a second prefix evicts the first
/// prefix at each pointer level. The re-walk under the first
/// prefix then reads all three levels. The two-entry control
/// keeps both prefixes, so the same re-walk reads the leaf
/// only. Table-read counts are the observation.
macro_rules! wc_eviction_case {
    ($modname:ident) => {{
        let mut h = $modname::Harness::new();
        // Prefix A: vpn2 0, vpn1 0. Cold walk, three reads.
        h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
        h.wait_d(1);
        assert_eq!(h.pl2_len(), 3);
        // Prefix B: vpn2 1, vpn1 512. Cold walk, three reads.
        h.send_d(d_req(2, (1u64 << 30) | 0x1000, MMU_CMD_LD));
        h.wait_d(2);
        assert_eq!(h.pl2_len(), 6);
        // A new page under prefix A misses the data TLB and the
        // L2 TLB, so its walk consults the walk cache.
        let before = h.pl2_len();
        h.send_d(d_req(3, 0x2000, MMU_CMD_LD));
        h.wait_d(3);
        assert!(!h.d_item(2).fault.fault_valid);
        h.pl2_len() - before
    }};
}

#[test]
fn walk_cache_victim_eviction_observed_by_read_count() {
    assert_eq!(
        wc_eviction_case!(wc1),
        3,
        "one entry per level: prefix B evicted prefix A at each level"
    );
    assert_eq!(
        wc_eviction_case!(wc2),
        1,
        "control: two entries keep both prefixes, leaf read only"
    );
}

// ---------------------------------------------------------------------
// Construction refusals, spec section 2. One test per refusal
// class; the expected text is the spec parameter name.
// ---------------------------------------------------------------------

macro_rules! refusal {
    ($name:ident, $expected:expr, $ty:ty) => {
        #[test]
        #[should_panic(expected = $expected)]
        fn $name() {
            let _ = <$ty>::construct();
        }
    };
}

// Way counts are 2, 4, or 8.
refusal!(refuse_dtlb_ways_3, "DTLBWays", MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 3, 8, 4, 2, 2, 7>);
refusal!(refuse_itlb_ways_3, "ITLBWays", MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 3, 2, 2, 7>);
refusal!(refuse_l2_ways_3, "L2Ways", MMUCL<64, 16, 32, 256, 3, 4, 8, 16, 4, 8, 4, 2, 2, 7>);
// Entry counts are multiples of the way count, at least the
// way count, with a power-of-two set count.
refusal!(refuse_dtlb_entries_not_multiple, "DTLBEntries", MMUCL<62, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7>);
refusal!(refuse_dtlb_entries_below_ways, "DTLBEntries", MMUCL<2, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7>);
refusal!(refuse_itlb_entries_not_multiple, "ITLBEntries", MMUCL<64, 14, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7>);
refusal!(refuse_itlb_entries_below_ways, "ITLBEntries", MMUCL<64, 2, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7>);
refusal!(refuse_dtlb_sets_not_power_of_two, "set count", MMUCL<48, 16, 32, 256, 8, 4, 8, 16, 4, 4, 4, 2, 2, 7>);
refusal!(refuse_itlb_sets_not_power_of_two, "set count", MMUCL<64, 24, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7>);
refusal!(refuse_l2_sets_not_power_of_two, "L2Sets", MMUCL<64, 16, 32, 24, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7>);
refusal!(refuse_l2_sets_zero, "L2Sets", MMUCL<64, 16, 32, 0, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7>);
// Bank counts are powers of two, at most the set count, and
// fit the derived 64-bit bank mask.
refusal!(refuse_dtlb_banks_not_power_of_two, "DTLBBanks", MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 3, 4, 2, 2, 7>);
refusal!(refuse_dtlb_banks_over_sets, "DTLBBanks", MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 32, 4, 2, 2, 7>);
refusal!(refuse_l2_banks_not_power_of_two, "L2Banks", MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 3, 2, 7>);
refusal!(refuse_l2_banks_over_sets, "L2Banks", MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 512, 2, 7>);
refusal!(refuse_banks_over_mask_width, "bank mask", MMUCL<512, 16, 32, 256, 8, 4, 8, 16, 4, 128, 4, 2, 2, 7>);
// Rate, walker, lane, and queue bounds.
refusal!(refuse_l2_req_zero, "L2ReqPerCycle", MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 0, 7>);
refusal!(refuse_l2_req_eight, "L2ReqPerCycle", MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 8, 8, 7>);
refusal!(refuse_walkers_zero, "NumWalkers", MMUCL<64, 16, 32, 256, 8, 0, 8, 16, 4, 8, 4, 2, 2, 7>);
refusal!(refuse_walkers_nine, "NumWalkers", MMUCL<64, 16, 32, 256, 8, 9, 8, 16, 4, 8, 4, 2, 2, 7>);
refusal!(refuse_dtlb_ports_zero, "DTLBPorts", MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 0>);
refusal!(refuse_dtlb_ports_seventeen, "DTLBPorts", MMUCL<64, 16, 32, 256, 8, 4, 8, 32, 4, 8, 4, 2, 2, 17>);
refusal!(refuse_missq_below_walkers, "MissQueueDepth", MMUCL<64, 16, 32, 256, 8, 4, 3, 16, 4, 8, 4, 2, 2, 7>);
refusal!(refuse_respq_below_ports_plus_one, "RespQueueDepth", MMUCL<64, 16, 32, 256, 8, 4, 8, 7, 4, 8, 4, 2, 2, 7>);
// Walk cache capacity and lookup rate, with the derived
// one-byte victim index bound.
refusal!(refuse_walk_cache_zero, "WalkCacheEntriesPerLevel", MMUCL<64, 16, 0, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7>);
refusal!(refuse_walk_cache_over_victim_width, "WalkCacheEntriesPerLevel", MMUCL<64, 16, 257, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7>);
refusal!(refuse_walk_cache_lookups_zero, "WalkCacheLookupsPerCycle", MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7, 0>);
refusal!(refuse_nt_zero, "NT", MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7, 1, 0>);
// PLRU state is one byte for each set, with no dead tail
// sized by entries (spec sections 2 and 6): the default
// geometry has 64/4 data sets and 16/4 instruction sets.
#[test]
fn plru_state_is_sized_by_sets() {
    let dut = MMUCL::<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7>::construct();
    assert_eq!(dut.state_dtlb_plru.len(), 16);
    assert_eq!(dut.state_itlb_plru.len(), 4);
    assert_eq!(dut.state_l2_plru.len(), 256);
    let sa = ITLBCL::<16, 8, 16, 4>::construct();
    assert_eq!(sa.state_plru.len(), 4);
}

// Standalone form: ITLBEntries, MissQueueDepth,
// RespQueueDepth, ITLBWays.
refusal!(refuse_standalone_ways_3, "ITLBWays", ITLBCL<16, 8, 16, 3>);
refusal!(refuse_standalone_entries_not_multiple, "ITLBEntries", ITLBCL<14, 8, 16, 4>);
refusal!(refuse_standalone_entries_below_ways, "ITLBEntries", ITLBCL<2, 8, 16, 4>);
refusal!(refuse_standalone_sets_not_power_of_two, "set count", ITLBCL<24, 8, 16, 4>);
refusal!(refuse_standalone_missq_zero, "MissQueueDepth", ITLBCL<16, 0, 16, 4>);
refusal!(refuse_standalone_respq_one, "RespQueueDepth", ITLBCL<16, 8, 1, 4>);
refusal!(refuse_tlbi_nt_zero, "NT", TlbiControllerCL<0>);
// Derived set counts: a value that differs from entries /
// ways refuses, so the PLRU arrays never carry a dead tail.
refusal!(refuse_dtlb_sets_mismatch, "DTLBSets", MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7, 1, 1, 1, 8, 4>);
refusal!(refuse_itlb_sets_mismatch, "ITLBSets", MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7, 1, 1, 1, 16, 2>);
refusal!(refuse_standalone_sets_mismatch, "ITLBSets", ITLBCL<16, 8, 16, 4, 2>);

// ---------------------------------------------------------------------
// Root mode protocol asserts, spec section 4.1: mode 0 is
// bare, mode 8 is Sv39 (Sv39x4 in a guest root), each other
// mode asserts at
// presentation and never identity-translates. Mode 9 is
// Sv48; mode 10 is Sv57. Both refuse on each root and port.
// ---------------------------------------------------------------------

#[test]
#[should_panic(expected = "satp mode is not bare or Sv39")]
fn data_satp_mode_9_asserts() {
    let mut h = default_geo::Harness::new();
    let mut req = d_req(1, 0x1000, MMU_CMD_LD);
    req.satp = (9u64 << 60) | 0x10;
    h.send_d(req);
}

#[test]
#[should_panic(expected = "satp mode is not bare or Sv39")]
fn data_satp_mode_10_asserts() {
    let mut h = default_geo::Harness::new();
    let mut req = d_req(1, 0x1000, MMU_CMD_LD);
    req.satp = (10u64 << 60) | 0x10;
    h.send_d(req);
}

#[test]
#[should_panic(expected = "guest roots mode is not bare or Sv39/Sv39x4")]
fn data_vsatp_mode_9_asserts() {
    let mut h = default_geo::Harness::new();
    let mut req = d_req(1, 0x1000, MMU_CMD_LD);
    req.force_virt = true;
    req.vsatp = (9u64 << 60) | 0x10;
    req.hgatp = (8u64 << 60) | 0x20;
    h.send_d(req);
}

#[test]
#[should_panic(expected = "guest roots mode is not bare or Sv39/Sv39x4")]
fn data_hgatp_mode_10_asserts() {
    let mut h = default_geo::Harness::new();
    let mut req = d_req(1, 0x1000, MMU_CMD_LD);
    req.force_virt = true;
    req.vsatp = (8u64 << 60) | 0x10;
    req.hgatp = (10u64 << 60) | 0x20;
    h.send_d(req);
}

#[test]
#[should_panic(expected = "satp mode is not bare or Sv39")]
fn instr_satp_mode_9_asserts() {
    let mut h = default_geo::Harness::new();
    let mut req = i_req(1, 0x1000);
    req.satp = (9u64 << 60) | 0x10;
    h.send_i(req);
}

#[test]
#[should_panic(expected = "guest roots mode is not bare or Sv39/Sv39x4")]
fn instr_vsatp_mode_9_asserts() {
    let mut h = default_geo::Harness::new();
    let mut req = i_req(1, 0x1000);
    req.force_virt = true;
    req.vsatp = (9u64 << 60) | 0x10;
    req.hgatp = (8u64 << 60) | 0x20;
    h.send_i(req);
}

#[test]
#[should_panic(expected = "guest roots mode is not bare or Sv39/Sv39x4")]
fn instr_hgatp_mode_10_asserts() {
    let mut h = default_geo::Harness::new();
    let mut req = i_req(1, 0x1000);
    req.force_virt = true;
    req.vsatp = (8u64 << 60) | 0x10;
    req.hgatp = (10u64 << 60) | 0x20;
    h.send_i(req);
}

/// A non-canonical instruction address page-faults at
/// intake; the data-port twin stands in the S1 tests.
#[test]
fn instr_noncanonical_va_page_faults() {
    let mut h = default_geo::Harness::new();
    h.send_i(i_req(1, 0x0080_0000_0000));
    h.ticks(4);
    let sink = h.i_resp.borrow();
    assert_eq!(sink.len, 1, "one fault response");
    assert_eq!(sink.items[0].fault, 12);
    assert_eq!(h.pl2_len(), 0, "intake fault reads no table");
}

// Standalone form presentation asserts. The harness binds
// the response and memory-request callers to sinks; the
// assert fires at presentation, before any walk.
struct StandaloneHarness {
    sim: Sim,
    req_in: Caller<ITLBReq, ()>,
}

impl StandaloneHarness {
    fn new() -> Self {
        let mut sim = Sim::new();
        // Spec defaults: ITLBEntries 16, MissQueueDepth 8,
        // RespQueueDepth 16, ITLBWays 4.
        let dut = sim.add_named("itlb", ITLBCL::<16, 8, 16, 4>::construct());
        let resp_sink = sim.add_named("resp_sink", IRespSink::construct());
        let mem_sink = sim.add_named("mem_sink", ItlbMemReqSink::construct());
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.itlb_resp, &resp_sink, IRespSink::recv_ref());
            bind(&mut d.itlb_mem_req, &mem_sink, ItlbMemReqSink::recv_ref());
        }
        let mut req_in = Caller::unbound();
        bind(&mut req_in, &dut, ITLBCL::<16, 8, 16, 4>::itlb_req_ref());
        sim.declare_external(&req_in);
        sim.elaborate().expect("elaborate ITLBCL");
        StandaloneHarness { sim, req_in }
    }

    fn send(&mut self, req: ITLBReq) {
        let r = self.req_in.clone();
        self.sim.tick_with(|| r.call(req));
    }
}

#[test]
#[should_panic(expected = "satp mode is not bare or Sv39")]
fn standalone_satp_mode_9_asserts() {
    let mut h = StandaloneHarness::new();
    let mut req = i_req(1, 0x1000);
    req.satp = (9u64 << 60) | 0x10;
    h.send(req);
}

#[test]
// Section 4.15: the standalone form is single-stage only, so
// the virtualized presentation asserts before any guest
// root mode check in this form.
#[should_panic(expected = "virtualized presentation")]
fn standalone_vsatp_mode_9_asserts() {
    let mut h = StandaloneHarness::new();
    let mut req = i_req(1, 0x1000);
    req.force_virt = true;
    req.vsatp = (9u64 << 60) | 0x10;
    req.hgatp = (8u64 << 60) | 0x20;
    h.send(req);
}

#[test]
// Section 4.15: the standalone form is single-stage only, so
// the virtualized presentation asserts before any guest
// root mode check in this form.
#[should_panic(expected = "virtualized presentation")]
fn standalone_hgatp_mode_10_asserts() {
    let mut h = StandaloneHarness::new();
    let mut req = i_req(1, 0x1000);
    req.force_virt = true;
    req.vsatp = (8u64 << 60) | 0x10;
    req.hgatp = (10u64 << 60) | 0x20;
    h.send(req);
}
