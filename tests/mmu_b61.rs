//! B61 directed block tests for MMUCL hit timing and bandwidth (S2).
//! Expected values come from docs/spec/block/MMU_Block_Spec.md
//! sections 2, 4.3, 4.4, 4.6, 4.12 and section 5 timing.

use nova::cl::mmu::MMUCL;
use nova::cl::tlbi_controller::TidSinkCL;
use nova::cl::types::{
    ITLBReq, ITLBResp, MMUADResp, MMUADWrite, MMUFence, MMUFenceScope, MMUPL2Req, MMUPL2Resp,
    TranslateReq, TranslateResult, ITLB_REQ_EMPTY, ITLB_RESP_EMPTY, MMU_CMD_LD, MMU_CMD_ST,
    MMU_FENCE_SFENCE_VMA, TRANSLATE_REQ_EMPTY, TRANSLATE_RESULT_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};

// Default spec geometry: DTLB 64/4-way/8-bank, ITLB 16/4-way,
// L2 256x8, 2 banks, 2 requests/cycle, 4 walkers, 7 D lanes.

const SATP_ASID1: u64 = (8u64 << 60) | (1u64 << 44) | 0x10;
const PTE_V: u64 = 0x01;
const PTE_R: u64 = 0x02;
const PTE_W: u64 = 0x04;
const PTE_X: u64 = 0x08;
const PTE_U: u64 = 0x10;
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
            #[state(default = true)]
            pub ready: bool,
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
            #[callee(rdy = self.ready)]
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
    MMUPL2Req {
        space: 0,
        paddr: 0,
        size: 0,
        id: 0
    }
);
sink!(
    AdWriteSink,
    MMUADWrite,
    MMUADWrite {
        space: 0,
        paddr: 0,
        expected_pte: 0,
        new_pte: 0,
        id: 0
    }
);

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
                pub pte_map: Vec<(u64, u64)>,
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
                    let tlbi_sink1 = sim.add_named("tlbi_sink1", TidSinkCL::construct());
                    {
                        let mut d = dut.borrow_mut();
                        bind(&mut d.translate_result, &d_resp, DRespSink::recv_ref());
                        bind(&mut d.itlb_resp, &i_resp, IRespSink::recv_ref());
                        bind(&mut d.itlb_resp2, &i_resp, IRespSink::recv_ref());
                        bind(&mut d.mmu_pl2_req, &pl2_req, Pl2ReqSink::recv_ref());
                        bind(&mut d.mmu_pl2_ad_write, &ad_wr, AdWriteSink::recv_ref());
                        bind(&mut d.mmu_tlbi_sweep_done, &tlbi_sink1, TidSinkCL::recv_ref());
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
                        pte_map: Vec::new(),
                        leaf_flags: PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D,
                        pl2_answered: 0,
                        ad_answered: 0,
                    }
                }

                fn pte_for(&self, paddr: u64) -> u64 {
                    for (a, v) in &self.pte_map {
                        if *a == paddr {
                            return *v;
                        }
                    }
                    if paddr >= 0x12000 {
                        // Level-0 leaf; ppn distinct per 4K page in the 2M unit.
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
                    self.sim.tick_with(|| {
                        assert!(di.rdy(), "D lane not ready for tag {}", req.tag);
                        di.call(req);
                    });
                }

                pub fn send_d_batch(&mut self, reqs: &[TranslateReq]) {
                    let di = self.d_in.clone();
                    let reqs = reqs.to_vec();
                    self.sim.tick_with(|| {
                        for req in &reqs {
                            assert!(di.rdy(), "D lane not ready for tag {}", req.tag);
                            di.call(*req);
                        }
                    });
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
                pub fn i_len(&self) -> usize {
                    self.i_resp.borrow().len
                }
                pub fn pl2_len(&self) -> usize {
                    self.pl2_req.borrow().len
                }
                pub fn ad_len(&self) -> usize {
                    self.ad_wr.borrow().len
                }
                pub fn d_item(&self, i: usize) -> TranslateResult {
                    self.d_resp.borrow().items[i]
                }
                pub fn wait_d(&mut self, n: usize) {
                    for _ in 0..300 {
                        if self.d_len() >= n {
                            return;
                        }
                        self.tick();
                    }
                    panic!("timeout waiting for {n} D responses, have {}", self.d_len());
                }
                pub fn wait_i(&mut self, n: usize) {
                    for _ in 0..300 {
                        if self.i_len() >= n {
                            return;
                        }
                        self.tick();
                    }
                    panic!("timeout waiting for {n} I responses, have {}", self.i_len());
                }
                pub fn wait_fence_done(&mut self) {
                    self.ticks(2);
                    for _ in 0..2000 {
                        if !self.dut.borrow().state_fence_active {
                            return;
                        }
                        self.tick();
                    }
                    panic!("timeout waiting for fence completion");
                }
                /// Walk-fill one D page and wait for its answer.
                pub fn fill_d(&mut self, tag: usize, vaddr: u64) {
                    let n = self.d_len() + 1;
                    self.send_d(d_req(tag, vaddr, MMU_CMD_LD));
                    self.wait_d(n);
                    assert!(!self.d_item(n - 1).fault.fault_valid, "fill faulted");
                }
            }
        }
    };
}

harness_mod!(default_geo, MMUCL);
harness_mod!(l2_req1, MMUCL<64, 16, 64, 256, 8, 4, 8, 16, 4, 8, 4, 2, 1, 7>);
harness_mod!(l2_req7, MMUCL<64, 16, 64, 256, 8, 4, 8, 16, 4, 8, 4, 8, 7, 7>);
harness_mod!(l2_bank1, MMUCL<64, 16, 64, 256, 8, 4, 8, 16, 4, 8, 4, 1, 7, 7>);
use default_geo::Harness;

fn d_req(tag: usize, vaddr: u64, cmd: u8) -> TranslateReq {
    let mut r = TRANSLATE_REQ_EMPTY;
    r.tag = tag;
    r.vaddr = vaddr;
    r.cmd = cmd;
    r.cur_priv = 1;
    r.satp = SATP_ASID1;
    r.hade_m = true;
    r
}

fn i_req(txn: u16, vaddr: u64) -> ITLBReq {
    let mut r = ITLB_REQ_EMPTY;
    r.txn_id = txn;
    r.vaddr = vaddr;
    r.cur_priv = 1;
    r.satp = SATP_ASID1;
    r.hade_m = true;
    r
}

#[test]
fn seven_lane_hits_answer_in_one_cycle() {
    let mut h = Harness::new();
    // VPN 0..6 map to DTLB sets 0..6, banks 0..6: no contention.
    for vpn in 0..7u64 {
        h.fill_d(100 + vpn as usize, vpn << 12);
    }
    let base = h.d_len();
    let reqs: Vec<TranslateReq> = (0..7u64)
        .map(|vpn| d_req(1 + vpn as usize, (vpn << 12) | 0x40, MMU_CMD_LD))
        .collect();
    h.send_d_batch(&reqs);
    // All seven answers must land in a single send cycle.
    let mut prev = base;
    let mut max_step = 0;
    for _ in 0..4 {
        h.tick();
        max_step = max_step.max(h.d_len() - prev);
        prev = h.d_len();
        if prev >= base + 7 {
            break;
        }
    }
    assert_eq!(h.d_len(), base + 7);
    assert_eq!(max_step, 7, "seven hits answer in one cycle");
    for i in 0..7 {
        let r = h.d_item(base + i);
        assert_eq!(r.tag, 1 + i);
        assert!(r.l1_hit, "tag {} must be an L1 hit", r.tag);
        assert!(!r.fault.fault_valid);
    }
}

#[test]
fn same_bank_conflict_oldest_wins_loser_retries() {
    let mut h = Harness::new();
    // VPN 1 -> set 1, VPN 9 -> set 9; both bank 1 of 8.
    h.fill_d(101, 0x1000);
    h.fill_d(102, 0x9000);
    let base = h.d_len();
    h.send_d_batch(&[d_req(1, 0x1040, MMU_CMD_LD), d_req(2, 0x9040, MMU_CMD_LD)]);
    // Winner answers in an earlier cycle than the retrying loser.
    let mut first_tick = None;
    let mut second_tick = None;
    for tick in 0..6 {
        h.tick();
        if h.d_len() >= base + 1 && first_tick.is_none() {
            first_tick = Some(tick);
            assert_eq!(h.d_len(), base + 1, "one bank winner answers first");
        }
        if h.d_len() >= base + 2 {
            second_tick = Some(tick);
            break;
        }
    }
    assert_eq!(h.d_item(base).tag, 1, "oldest lane wins the bank");
    assert!(
        second_tick.unwrap() > first_tick.unwrap(),
        "loser retries in a later cycle, no drop"
    );
    assert_eq!(h.d_item(base + 1).tag, 2);
    assert!(h.d_item(base + 1).l1_hit);
}

#[test]
fn micro_tlb_hit_uses_no_bank() {
    let mut h = Harness::new();
    h.fill_d(101, 0x1000); // set 1, bank 1
    h.fill_d(102, 0x9000); // set 9, bank 1; lane-0 last page = 0x9000
    let base = h.d_len();
    // Lane 0 hits its last-page entry (no bank); lane 1 probes the
    // array in the same bank. Both answer in the same cycle.
    h.send_d_batch(&[d_req(1, 0x9080, MMU_CMD_LD), d_req(2, 0x1080, MMU_CMD_LD)]);
    let mut prev = base;
    let mut max_step = 0;
    for _ in 0..4 {
        h.tick();
        max_step = max_step.max(h.d_len() - prev);
        prev = h.d_len();
        if prev >= base + 2 {
            break;
        }
    }
    assert_eq!(max_step, 2, "micro hit must not consume the bank");
    assert!(h.d_item(base).l1_hit && h.d_item(base + 1).l1_hit);
}

#[test]
fn micro_tlb_invalidated_by_fence() {
    let mut h = Harness::new();
    h.fill_d(101, 0x1000);
    h.send_d(d_req(1, 0x1040, MMU_CMD_LD));
    h.wait_d(2);
    assert!(h.d_item(1).l1_hit);
    h.send_fence_all();
    h.wait_fence_done();
    let pl2 = h.pl2_len();
    h.send_d(d_req(2, 0x1040, MMU_CMD_LD));
    h.wait_d(3);
    assert!(!h.d_item(2).l1_hit, "fence kills the last-page entry");
    assert!(h.pl2_len() > pl2, "post-fence access walks");
}

#[test]
fn micro_tlb_invalidated_by_overlap_fill() {
    let mut h = Harness::new();
    h.fill_d(101, 0x1000); // 4K, ppn 0x80001; lane-0 last page
    // A global 2M leaf under a second root covers the range with
    // a different base. Changing the first root in place would
    // leave a legal stale walk-cache pointer, so the overlap
    // fill arrives from the other context.
    h.pte_map.push((0x20000, pte(0x21, PTE_V)));
    h.pte_map.push((
        0x21000,
        pte(0x80200, PTE_V | PTE_R | PTE_W | 0x20 | PTE_A | PTE_D),
    ));
    let mut q = d_req(102, 0x2000, MMU_CMD_LD);
    q.satp = (8u64 << 60) | (2u64 << 44) | 0x20;
    h.send_d(q);
    h.wait_d(2); // walks, fills 2M copies, evicts overlap
    let r = h.d_item(h.d_len() - 1);
    assert_eq!(r.paddr, 0x8020_2000);
    h.send_d(d_req(1, 0x1040, MMU_CMD_LD));
    h.wait_d(3);
    let r = h.d_item(2);
    assert!(r.l1_hit);
    assert_eq!(
        r.paddr, 0x8020_1040,
        "stale last-page entry must not answer after overlap fill"
    );
}

#[test]
fn l2_hit_refills_l1_without_walk() {
    let mut h = Harness::new();
    h.fill_d(101, 0x1000);
    // Evict VPN 1 from DTLB set 1 (ways 4): VPN 17, 33, 49, 65.
    for (i, vpn) in [17u64, 33, 49, 65].iter().enumerate() {
        h.fill_d(110 + i, vpn << 12);
    }
    let pl2 = h.pl2_len();
    h.send_d(d_req(1, 0x1040, MMU_CMD_LD));
    h.wait_d(6);
    let r = h.d_item(5);
    assert!(!r.fault.fault_valid);
    assert!(!r.l1_hit, "L2 hit answers with l1_hit clear");
    assert_eq!(h.pl2_len(), pl2, "L2 hit must not walk");
    assert_eq!(r.paddr, 0x8000_1040);
    // Refill landed: a lane-1 probe (empty last page) hits the array.
    let mut ident = TRANSLATE_REQ_EMPTY;
    ident.tag = 90;
    ident.vaddr = 0x8000_0000;
    ident.cur_priv = 3;
    h.send_d_batch(&[ident, d_req(2, 0x1080, MMU_CMD_LD)]);
    h.wait_d(8);
    let r2 = h.d_item(7);
    assert_eq!(r2.tag, 2);
    assert!(r2.l1_hit, "L2 refill must land in the L1 array");
}

#[test]
fn l2_perm_fault_no_walk_ad_deficient_walks() {
    // Permission: R-only leaf, evict L1, store faults from L2, no walk.
    let mut h = Harness::new();
    h.leaf_flags = PTE_V | PTE_R | PTE_A | PTE_D;
    h.fill_d(101, 0x1000);
    for (i, vpn) in [17u64, 33, 49, 65].iter().enumerate() {
        h.fill_d(110 + i, vpn << 12);
    }
    let pl2 = h.pl2_len();
    h.send_d(d_req(1, 0x1000, MMU_CMD_ST));
    h.wait_d(6);
    assert!(h.d_item(5).fault.fault_valid);
    assert_eq!(h.d_item(5).fault.fault_code, 15);
    assert_eq!(h.pl2_len(), pl2, "L2 permission fault must not walk");

    // A/D: load fill leaves D clear; store via L2 goes to the walk.
    let mut h = Harness::new();
    h.leaf_flags = PTE_V | PTE_R | PTE_W;
    h.fill_d(101, 0x1000); // CAS sets A only
    for (i, vpn) in [17u64, 33, 49, 65].iter().enumerate() {
        h.fill_d(110 + i, vpn << 12);
    }
    let pl2 = h.pl2_len();
    let ad = h.ad_len();
    h.send_d(d_req(1, 0x1000, MMU_CMD_ST));
    h.wait_d(6);
    assert!(!h.d_item(5).fault.fault_valid);
    assert!(h.pl2_len() > pl2, "A/D-deficient L2 hit must walk");
    assert!(h.ad_len() > ad, "walk sets D by CAS");
}

#[test]
fn plru_victim_choice() {
    let mut h = Harness::new();
    // Four pages in DTLB set 0 fill the ways: VPN 0, 16, 32, 48.
    for (i, vpn) in [0u64, 16, 32, 48].iter().enumerate() {
        h.fill_d(100 + i, vpn << 12);
    }
    // Touch VPN 0; tree PLRU then points at VPN 32's way.
    h.send_d(d_req(1, 0x40, MMU_CMD_LD));
    h.wait_d(5);
    assert!(h.d_item(4).l1_hit);
    // Fill VPN 64 into set 0: evicts VPN 32, keeps the others.
    h.fill_d(105, 64 << 12);
    let base = h.d_len();
    for (i, vpn) in [0u64, 16, 48, 64].iter().enumerate() {
        h.send_d(d_req(10 + i, (vpn << 12) | 0x80, MMU_CMD_LD));
        h.wait_d(base + i + 1);
        assert!(
            h.d_item(base + i).l1_hit,
            "VPN {vpn} must survive PLRU eviction"
        );
    }
    h.send_d(d_req(20, (32 << 12) | 0x80, MMU_CMD_LD));
    h.wait_d(base + 5);
    assert!(!h.d_item(base + 4).l1_hit, "VPN 32 is the PLRU victim");
}

#[test]
fn walker_completions_serialize_one_per_cycle() {
    let mut h = Harness::new();
    // Two misses, different DTLB banks and L2 banks, walk in parallel.
    h.send_d_batch(&[
        d_req(1, 0x1000, MMU_CMD_LD),
        d_req(2, 0x20_2000, MMU_CMD_LD),
    ]);
    let mut prev_valid = 0usize;
    let mut max_step = 0usize;
    for _ in 0..100 {
        h.tick();
        let valid = h.dut.borrow().state_dtlb.iter().filter(|e| e.valid).count();
        max_step = max_step.max(valid - prev_valid);
        prev_valid = valid;
        if h.d_len() >= 2 && valid >= 2 {
            break;
        }
    }
    h.wait_d(2);
    assert_eq!(prev_valid, 2);
    assert_eq!(max_step, 1, "one completion fills per cycle");
}

#[test]
fn itlb_hit_and_micro_path() {
    let mut h = Harness::new();
    h.send_i(i_req(1, 0x1000));
    h.wait_i(1);
    assert_eq!(h.i_resp.borrow().items[0].fault, 0);
    let pl2 = h.pl2_len();
    h.send_i(i_req(2, 0x1080));
    h.wait_i(2);
    assert_eq!(h.i_resp.borrow().items[1].fault, 0);
    assert_eq!(h.pl2_len(), pl2, "second fetch hits, no walk");
    // Permission pre-decode: U page fetched from S faults on hit.
    let mut h = Harness::new();
    h.leaf_flags = PTE_V | PTE_R | PTE_X | PTE_U | PTE_A | PTE_D;
    let mut u_req = i_req(1, 0x1000);
    u_req.cur_priv = 0;
    h.send_i(u_req);
    h.wait_i(1);
    assert_eq!(h.i_resp.borrow().items[0].fault, 0);
    h.send_i(i_req(2, 0x1000)); // S fetch of U page: fault, no walk
    h.wait_i(2);
    assert_eq!(h.i_resp.borrow().items[1].fault, 12);
}

#[test]
fn allow_predecode_equivalent_to_permission_tree() {
    use nova::cl::mmu::pure::{allow_bits, d_allow_ok, d_perm_ok, i_allow_ok, i_perm_ok};
    for perm in 0..8u8 {
        for user in [false, true] {
            let allow = allow_bits(perm, user);
            for priv_ in 0..2u8 {
                for sum in [false, true] {
                    for mxr in [false, true] {
                        for cmd in [0u8, 1, 2, 3] {
                            assert_eq!(
                                d_allow_ok(allow, priv_, sum, mxr, cmd),
                                d_perm_ok(perm, user, priv_, sum, mxr, cmd),
                                "perm={perm} user={user} priv={priv_} sum={sum} mxr={mxr} cmd={cmd}"
                            );
                        }
                    }
                }
                assert_eq!(
                    i_allow_ok(allow, priv_),
                    i_perm_ok(perm, user, priv_),
                    "fetch perm={perm} user={user} priv={priv_}"
                );
            }
        }
    }
}

#[test]
fn sum_and_mxr_select_allow_bits_on_hit() {
    // U page R|X: S load faults without SUM, hits with SUM.
    let mut h = Harness::new();
    h.leaf_flags = PTE_V | PTE_R | PTE_X | PTE_U | PTE_A | PTE_D;
    let mut u = d_req(1, 0x1000, MMU_CMD_LD);
    u.cur_priv = 0;
    h.send_d(u);
    h.wait_d(1);
    assert!(!h.d_item(0).fault.fault_valid);
    h.send_d(d_req(2, 0x1000, MMU_CMD_LD)); // S, sum=0
    h.wait_d(2);
    assert!(
        h.d_item(1).fault.fault_valid,
        "SUM clear faults S load of U page"
    );
    let mut s = d_req(3, 0x1000, MMU_CMD_LD);
    s.sum = true;
    let pl2 = h.pl2_len();
    h.send_d(s);
    h.wait_d(3);
    assert!(!h.d_item(2).fault.fault_valid && h.d_item(2).l1_hit);
    assert_eq!(h.pl2_len(), pl2, "SUM hit must not walk");

    // S page X-only: load faults without MXR, hits with MXR.
    let mut h = Harness::new();
    h.leaf_flags = PTE_V | PTE_X | PTE_A | PTE_D;
    let mut x = d_req(1, 0x1000, MMU_CMD_LD);
    x.mxr = true;
    h.send_d(x); // walk fills under MXR
    h.wait_d(1);
    assert!(!h.d_item(0).fault.fault_valid);
    h.send_d(d_req(2, 0x1000, MMU_CMD_LD)); // mxr=0
    h.wait_d(2);
    assert!(
        h.d_item(1).fault.fault_valid,
        "MXR clear faults X-only load"
    );
    let mut x2 = d_req(3, 0x1000, MMU_CMD_LD);
    x2.mxr = true;
    h.send_d(x2);
    h.wait_d(3);
    assert!(!h.d_item(2).fault.fault_valid && h.d_item(2).l1_hit);
}

#[test]
fn l2_req_and_walker_parameter_bounds() {
    // L2ReqPerCycle 1 and 7 construct; walkers 1 and 8 construct.
    let _ = MMUCL::<64, 16, 64, 256, 8, 4, 8, 16, 4, 8, 4, 2, 1, 7>::construct();
    let _ = MMUCL::<64, 16, 64, 256, 8, 4, 8, 16, 4, 8, 4, 8, 7, 7>::construct();
    let _ = MMUCL::<64, 16, 64, 256, 8, 1, 8, 16, 4, 8, 4, 2, 2, 7>::construct();
    let _ = MMUCL::<64, 16, 64, 256, 8, 8, 8, 16, 4, 8, 4, 2, 2, 7>::construct();
}

#[test]
#[should_panic(expected = "L2ReqPerCycle")]
fn l2_req_zero_refused() {
    let _ = MMUCL::<64, 16, 64, 256, 8, 4, 8, 16, 4, 8, 4, 2, 0, 7>::construct();
}

#[test]
#[should_panic(expected = "L2ReqPerCycle")]
fn l2_req_eight_refused() {
    let _ = MMUCL::<64, 16, 64, 256, 8, 4, 8, 16, 4, 8, 4, 2, 8, 7>::construct();
}

#[test]
#[should_panic(expected = "NumWalkers")]
fn walkers_nine_refused() {
    let _ = MMUCL::<64, 16, 64, 256, 8, 9, 8, 16, 4, 8, 4, 2, 2, 7>::construct();
}

/// Four misses in distinct DTLB banks and distinct L2 sets.
/// Returns the number probed (granted or L2-done) in the first
/// probe cycle, then drains all answers (queue/retry, no drop).
macro_rules! probe_rate_case {
    ($modname:ident) => {{
        let mut h = $modname::Harness::new();
        let vaddrs = [0x1000u64, 0x20_2000, 0x40_3000, 0x60_4000];
        let reqs: Vec<TranslateReq> = vaddrs
            .iter()
            .enumerate()
            .map(|(i, v)| d_req(1 + i, *v, MMU_CMD_LD))
            .collect();
        h.send_d_batch(&reqs);
        let mut first_probed = 0usize;
        for _ in 0..20 {
            h.tick();
            let dut = h.dut.borrow();
            let granted = dut.state_walkers.iter().filter(|w| w.active).count();
            let done = dut
                .state_missq_d
                .iter()
                .take(dut.state_missq_d_count)
                .filter(|q| q.l2_done)
                .count();
            if granted + done > 0 {
                first_probed = granted + done;
                break;
            }
        }
        h.wait_d(4);
        for i in 0..4 {
            assert!(!h.d_item(i).fault.fault_valid);
        }
        first_probed
    }};
}

#[test]
fn l2_probe_rate_parameter_and_bank_conflict_queue() {
    // Rate 1: one probe in the first cycle, rest queue and retry.
    assert_eq!(probe_rate_case!(l2_req1), 1);
    // Rate 7 with 8 banks: all four probe in one cycle.
    assert_eq!(probe_rate_case!(l2_req7), 4);
    // Rate 7 but one bank: bank conflict queues, one probe/cycle.
    assert_eq!(probe_rate_case!(l2_bank1), 1);
    // Default rate 2, 2 banks: two probes in the first cycle.
    assert_eq!(probe_rate_case!(default_geo), 2);
}
