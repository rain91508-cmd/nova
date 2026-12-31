//! B62 directed block tests for MMUCL correctness (S1).
//! Expected values come from docs/spec/block/MMU_Block_Spec.md
//! sections 3.1, 3.4, 4.5, 4.10, 4.12, 4.13, 4.16.

use nova::cl::mmu::MMUCL;
use nova::cl::tlbi_controller::TidSinkCL;
use nova::cl::types::{
    ITLBReq, ITLBResp, MMUADResp, MMUADWrite, MMUFence, MMUFenceScope, MMUPL2Req, MMUPL2Resp,
    TranslateReq, TranslateResult, ITLB_REQ_EMPTY, ITLB_RESP_EMPTY, MMU_CMD_CBO_M, MMU_CMD_LD,
    MMU_CMD_ST, MMU_FENCE_SFENCE_VMA, TRANSLATE_REQ_EMPTY, TRANSLATE_RESULT_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};

// DTLB 8, ITLB 4, MMUTC 8, L2 8x4, 1 walker, missq 4, respq 8
// (spec section 2 minimum: DTLBPorts + 1).
// Parameter order: DTLBEntries, ITLBEntries, WalkCacheEntriesPerLevel, L2Sets, L2Ways, NumWalkers, MissQueueDepth, RespQueueDepth, DTLBWays, DTLBBanks, ITLBWays, L2Banks, L2ReqPerCycle, DTLBPorts.
type DUT = MMUCL<8, 4, 8, 8, 4, 1, 4, 8, 4, 2, 4, 2, 2, 7, 1, 1, 1, 2, 1>;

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
fn table_pte(ppn: u64) -> u64 {
    pte(ppn, PTE_V)
}
fn leaf_pte(flags: u64) -> u64 {
    pte(0x80002, flags)
}
fn satp(asid: u64) -> u64 {
    (8u64 << 60) | (asid << 44) | 0x10
}

macro_rules! sink {
    ($name:ident, $msg:ty, $empty:expr) => {
        #[cl_component]
        struct $name {
            #[state(default = [$empty; 32])]
            pub items: [$msg; 32],
            #[state(default = 0)]
            pub len: usize,
            #[state(default = true)]
            pub ready: bool,
            #[pending]
            pub q: PendingBatch<$msg, 8>,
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
                    if self.len < 32 {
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

struct Harness {
    sim: Sim,
    dut: ratchet::CompHandle<DUT>,
    d_resp: ratchet::CompHandle<DRespSink>,
    i_resp: ratchet::CompHandle<IRespSink>,
    pl2_req: ratchet::CompHandle<Pl2ReqSink>,
    ad_wr: ratchet::CompHandle<AdWriteSink>,
    d_in: Caller<TranslateReq, ()>,
    i_in: Caller<ITLBReq, ()>,
    fence_in: Caller<MMUFence, ()>,
    pl2_resp_in: Caller<MMUPL2Resp, ()>,
    ad_resp_in: Caller<MMUADResp, ()>,
    // Scripted page table: exact paddr -> PTE. Default: table at root
    // levels, `leaf` at level-0 paddr >= 0x12000.
    pte_map: Vec<(u64, u64)>,
    leaf: u64,
    pl2_auto: bool,
    ad_auto: bool,
    ad_mismatch_left: usize,
    pl2_answered: usize,
    ad_answered: usize,
}

impl Harness {
    fn new() -> Self {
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
            leaf: leaf_pte(PTE_V | PTE_R | PTE_W | PTE_A | PTE_D),
            pl2_auto: true,
            ad_auto: true,
            ad_mismatch_left: 0,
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
            self.leaf
        } else if paddr >= 0x11000 {
            table_pte(0x12)
        } else {
            table_pte(0x11)
        }
    }

    /// One tick, first answering any scripted PL2/AD requests seen so far.
    fn tick(&mut self) {
        let mut pl2_resps = Vec::new();
        if self.pl2_auto {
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
        if self.ad_auto {
            let sink = self.ad_wr.borrow();
            while self.ad_answered < sink.len {
                let w = sink.items[self.ad_answered];
                let success = if self.ad_mismatch_left > 0 {
                    self.ad_mismatch_left -= 1;
                    false
                } else {
                    true
                };
                ad_resps.push(MMUADResp {
                    id: w.id,
                    success,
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

    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.tick();
        }
    }

    fn send_d(&mut self, req: TranslateReq) {
        let di = self.d_in.clone();
        self.sim.tick_with(|| di.call(req));
    }
    fn send_i(&mut self, req: ITLBReq) {
        let ii = self.i_in.clone();
        self.sim.tick_with(|| ii.call(req));
    }
    fn send_fence(&mut self, scope: MMUFenceScope) {
        let fi = self.fence_in.clone();
        self.sim.tick_with(|| {
            fi.call(MMUFence {
                form: MMU_FENCE_SFENCE_VMA,
                scope,
            })
        });
    }
    fn d_len(&self) -> usize {
        self.d_resp.borrow().len
    }
    fn i_len(&self) -> usize {
        self.i_resp.borrow().len
    }
    fn pl2_len(&self) -> usize {
        self.pl2_req.borrow().len
    }
    fn ad_len(&self) -> usize {
        self.ad_wr.borrow().len
    }
    fn d_item(&self, i: usize) -> TranslateResult {
        self.d_resp.borrow().items[i]
    }
    fn wait_d(&mut self, n: usize) {
        for _ in 0..200 {
            if self.d_len() >= n {
                return;
            }
            self.tick();
        }
        panic!("timeout waiting for {n} D responses, have {}", self.d_len());
    }
    fn wait_i(&mut self, n: usize) {
        for _ in 0..200 {
            if self.i_len() >= n {
                return;
            }
            self.tick();
        }
        panic!("timeout waiting for {n} I responses, have {}", self.i_len());
    }
    fn wait_fence_done(&mut self) {
        self.ticks(2); // acceptance may land a cycle after presentation
        for _ in 0..500 {
            if !self.dut.borrow().state_fence_active {
                return;
            }
            self.tick();
        }
        panic!("timeout waiting for fence completion");
    }
}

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
fn i_req(txn: u16, vaddr: u64, asid: u64) -> ITLBReq {
    let mut r = ITLB_REQ_EMPTY;
    r.txn_id = txn;
    r.vaddr = vaddr;
    r.cur_priv = 1;
    r.satp = satp(asid);
    r.hade_m = true;
    r
}
fn all_scope() -> MMUFenceScope {
    MMUFenceScope {
        addr: None,
        asid: None,
        vmid: None,
    }
}

#[test]
fn store_to_readonly_leaf_faults_before_dirty_update() {
    let mut h = Harness::new();
    h.leaf = leaf_pte(PTE_V | PTE_R | PTE_A); // R-only, D clear
    h.send_d(d_req(1, 0x1000, MMU_CMD_ST));
    h.wait_d(1);
    let r = h.d_item(0);
    assert!(r.fault.fault_valid);
    assert_eq!(r.fault.fault_code, 15);
    assert_eq!(h.ad_len(), 0, "no A/D CAS on a permission fault");
    // No fill on fault: a load walks again and succeeds.
    let before = h.pl2_len();
    h.send_d(d_req(2, 0x1000, MMU_CMD_LD));
    h.wait_d(2);
    assert!(!h.d_item(1).fault.fault_valid);
    assert!(h.pl2_len() > before, "fault must not fill");
}

#[test]
fn cbo_store_class_needs_write_bit() {
    let mut h = Harness::new();
    h.leaf = leaf_pte(PTE_V | PTE_R | PTE_A | PTE_D);
    h.send_d(d_req(1, 0x1000, MMU_CMD_CBO_M));
    h.wait_d(1);
    assert!(h.d_item(0).fault.fault_valid);
    assert_eq!(h.d_item(0).fault.fault_code, 15);
}

#[test]
fn fetch_to_nonexec_leaf_faults_no_fill() {
    let mut h = Harness::new();
    h.leaf = leaf_pte(PTE_V | PTE_R | PTE_A);
    h.send_i(i_req(1, 0x1000, 1));
    h.wait_i(1);
    assert_eq!(h.i_resp.borrow().items[0].fault, 12);
    let before = h.pl2_len();
    h.send_i(i_req(2, 0x1000, 1));
    h.wait_i(2);
    assert!(h.pl2_len() > before, "fault must not fill");
}

#[test]
fn fence_gates_hit_and_epoch_kills_queued_work() {
    let mut h = Harness::new();
    // Fill page 0x1000.
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    h.wait_d(1);
    // Pre-fence miss to 0x2000, then fence before it answers.
    h.send_d(d_req(2, 0x2000, MMU_CMD_LD));
    h.send_fence(all_scope());
    // Hit request presented during the fence must not answer from the
    // pre-fence entry; it is held, then re-walks after the sweep.
    h.send_d(d_req(3, 0x1000, MMU_CMD_LD));
    h.wait_fence_done();
    h.ticks(4);
    let tags: Vec<usize> = (0..h.d_len()).map(|i| h.d_item(i).tag).collect();
    assert!(
        !tags.contains(&2),
        "pre-fence miss answer epoch-killed: {tags:?}"
    );
    // Tag 3 eventually answers, as a walk (entry was swept), not a hit.
    h.wait_d(2);
    let r3 = h.d_item(1);
    assert_eq!(r3.tag, 3);
    assert!(!r3.fault.fault_valid);
    assert!(!r3.l1_hit, "held request must not hit the swept entry");
    // Requester re-issues the killed miss; it walks and succeeds.
    h.send_d(d_req(2, 0x2000, MMU_CMD_LD));
    h.wait_d(3);
    assert_eq!(h.d_item(2).tag, 2);
    assert!(!h.d_item(2).fault.fault_valid);
}

#[test]
fn identity_answers_during_fence_sweep() {
    let mut h = Harness::new();
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    h.wait_d(1);
    h.send_fence(all_scope());
    let mut req = TRANSLATE_REQ_EMPTY;
    req.tag = 9;
    req.vaddr = 0x8000_1000;
    req.cur_priv = 3;
    req.satp = 0;
    h.send_d(req);
    // Identity answer arrives while the multi-cycle sweep still runs.
    let mut answered_during = false;
    for _ in 0..50 {
        if h.d_len() >= 2 {
            answered_during = h.dut.borrow().state_fence_active;
            break;
        }
        h.tick();
    }
    assert_eq!(h.d_len(), 2);
    assert_eq!(h.d_item(1).paddr, 0x8000_1000);
    assert!(answered_during, "identity must not wait for the sweep");
    h.wait_fence_done();
}

#[test]
fn full_miss_queue_holds_request_no_drop() {
    let mut h = Harness::new();
    h.pl2_auto = false; // walker stalls; miss queue fills
                        // 1 granted walker + 4 queued + 1 held = 6 distinct pages.
    for i in 0..6usize {
        h.send_d(d_req(i + 1, 0x1000 + (i as u64) * 0x1000, MMU_CMD_LD));
    }
    h.pl2_auto = true;
    h.wait_d(6);
    let mut tags: Vec<usize> = (0..6).map(|i| h.d_item(i).tag).collect();
    tags.sort();
    assert_eq!(tags, vec![1, 2, 3, 4, 5, 6]);
    for i in 0..6 {
        assert!(!h.d_item(i).fault.fault_valid);
    }
}

#[test]
fn full_response_queue_holds_hit_and_parks_walk() {
    let mut h = Harness::new();
    h.pl2_auto = false; // walk stalls until the response queue is full
    h.send_d(d_req(9, 0x1000, MMU_CMD_LD));
    h.d_resp.borrow_mut().ready = false;
    // Fill the 8-deep response queue with identity answers.
    for i in 0..8usize {
        let mut req = TRANSLATE_REQ_EMPTY;
        req.tag = i + 1;
        req.vaddr = 0x8000_0000 + (i as u64) * 0x1000;
        req.cur_priv = 3;
        req.satp = 0;
        h.send_d(req);
    }
    // One more identity holds; the walk completion parks.
    let mut req = TRANSLATE_REQ_EMPTY;
    req.tag = 10;
    req.vaddr = 0x8000_8000;
    req.cur_priv = 3;
    req.satp = 0;
    h.send_d(req);
    h.pl2_auto = true;
    h.ticks(30); // walk completes while response queue is full
    h.d_resp.borrow_mut().ready = true;
    h.wait_d(10);
    let mut tags: Vec<usize> = (0..10).map(|i| h.d_item(i).tag).collect();
    tags.sort();
    assert_eq!(tags, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
}

#[test]
fn ad_write_not_ready_retries_issue() {
    let mut h = Harness::new();
    h.leaf = leaf_pte(PTE_V | PTE_R | PTE_W); // A/D clear
    h.ad_wr.borrow_mut().ready = false;
    h.send_d(d_req(1, 0x1000, MMU_CMD_ST));
    h.ticks(30);
    assert_eq!(h.ad_len(), 0);
    assert_eq!(h.d_len(), 0, "no success before the CAS");
    h.ad_wr.borrow_mut().ready = true;
    h.wait_d(1);
    assert!(!h.d_item(0).fault.fault_valid);
    assert_eq!(h.ad_len(), 1, "CAS issued once the port is ready");
    // Entry now has A/D set: next store hits.
    h.send_d(d_req(2, 0x1000, MMU_CMD_ST));
    h.wait_d(2);
    assert!(h.d_item(1).l1_hit);
}

#[test]
fn cas_mismatch_retries_bounded() {
    let mut h = Harness::new();
    h.leaf = leaf_pte(PTE_V | PTE_R | PTE_W);
    h.ad_mismatch_left = 2;
    h.send_d(d_req(1, 0x1000, MMU_CMD_ST));
    h.wait_d(1);
    assert!(!h.d_item(0).fault.fault_valid);
    assert_eq!(h.ad_len(), 3, "initial CAS plus retries");

    let mut h = Harness::new();
    h.leaf = leaf_pte(PTE_V | PTE_R | PTE_W);
    h.ad_mismatch_left = 100;
    h.send_d(d_req(1, 0x1000, MMU_CMD_ST));
    h.wait_d(1);
    assert!(h.d_item(0).fault.fault_valid, "fifth mismatch faults");
    assert_eq!(h.ad_len(), 5, "initial CAS plus four retries");
}

#[test]
fn unclaimable_pl2_response_is_held() {
    let mut h = Harness::new();
    h.pl2_auto = false;
    // Early response for walker 0 before any walk: held, not dropped.
    let pr = h.pl2_resp_in.clone();
    h.sim.tick_with(|| {
        pr.call(MMUPL2Resp {
            id: 0,
            data: table_pte(0x11),
            fault: 0,
        })
    });
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    // Walker issues its root read; the held response then descends it,
    // so a second-level read appears without any new response.
    for _ in 0..50 {
        if h.pl2_len() >= 2 {
            break;
        }
        h.tick();
    }
    assert!(
        h.pl2_len() >= 2,
        "held response must be claimed, not dropped"
    );
    h.pl2_auto = true;
    h.pl2_answered = h.pl2_len() - 1;
    h.wait_d(1);
    assert!(!h.d_item(0).fault.fault_valid);
}

#[test]
fn duplicate_miss_coalesces_one_walk() {
    let mut h = Harness::new();
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    h.send_d(d_req(2, 0x1040, MMU_CMD_LD));
    h.send_d(d_req(3, 0x1080, MMU_CMD_ST));
    h.wait_d(3);
    assert_eq!(h.pl2_len(), 3, "one walk: three table reads");
    for i in 0..3 {
        assert!(!h.d_item(i).fault.fault_valid);
    }
    // Each waiter recomposes its own offset.
    let by_tag = |t: usize| (0..3).map(|i| h.d_item(i)).find(|r| r.tag == t).unwrap();
    assert_eq!(by_tag(1).paddr & 0xFFF, 0x000);
    assert_eq!(by_tag(2).paddr & 0xFFF, 0x040);
    assert_eq!(by_tag(3).paddr & 0xFFF, 0x080);
}

#[test]
fn coalesced_waiter_permission_and_delegation() {
    // Load primary fills R-only A-set D-clear entry; store waiter faults.
    let mut h = Harness::new();
    h.leaf = leaf_pte(PTE_V | PTE_R | PTE_A);
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    h.send_d(d_req(2, 0x1000, MMU_CMD_ST));
    h.wait_d(2);
    let by_tag = |t: usize| (0..2).map(|i| h.d_item(i)).find(|r| r.tag == t).unwrap();
    assert!(!by_tag(1).fault.fault_valid);
    assert_eq!(by_tag(2).fault.fault_code, 15);

    // Store primary faults on R-only leaf; load waiter still succeeds.
    let mut h = Harness::new();
    h.leaf = leaf_pte(PTE_V | PTE_R | PTE_A);
    h.send_d(d_req(1, 0x1000, MMU_CMD_ST));
    h.send_d(d_req(2, 0x1000, MMU_CMD_LD));
    h.wait_d(2);
    let by_tag = |t: usize| (0..2).map(|i| h.d_item(i)).find(|r| r.tag == t).unwrap();
    assert_eq!(by_tag(1).fault.fault_code, 15);
    assert!(!by_tag(2).fault.fault_valid);

    // Dirty shortage without delegation: load releases, store faults.
    let mut h = Harness::new();
    h.leaf = leaf_pte(PTE_V | PTE_R | PTE_W | PTE_A); // D clear
    let mut ld = d_req(1, 0x1000, MMU_CMD_LD);
    ld.hade_m = false;
    let mut st = d_req(2, 0x1000, MMU_CMD_ST);
    st.hade_m = false;
    h.send_d(ld);
    h.send_d(st);
    h.wait_d(2);
    let by_tag = |t: usize| (0..2).map(|i| h.d_item(i)).find(|r| r.tag == t).unwrap();
    assert!(!by_tag(1).fault.fault_valid);
    assert_eq!(by_tag(2).fault.fault_code, 15);
    assert_eq!(h.ad_len(), 0);
}

#[test]
fn ad_refill_dedups_stale_entry() {
    let mut h = Harness::new();
    h.leaf = leaf_pte(PTE_V | PTE_R | PTE_W | PTE_A); // D clear
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    h.wait_d(1);
    // Store misses on D, walks, CAS sets D, refills.
    h.send_d(d_req(2, 0x1000, MMU_CMD_ST));
    h.wait_d(2);
    assert!(!h.d_item(1).fault.fault_valid);
    // Next store hits the refilled entry; no stale D-clear shadow.
    let before = h.pl2_len();
    h.send_d(d_req(3, 0x1000, MMU_CMD_ST));
    h.wait_d(3);
    assert!(h.d_item(2).l1_hit);
    assert_eq!(h.pl2_len(), before);
}

#[test]
fn fill_tags_asid_and_single_stage_vmid() {
    // I-side fill carries the live ASID.
    let mut h = Harness::new();
    h.leaf = leaf_pte(PTE_V | PTE_R | PTE_X | PTE_A);
    h.send_i(i_req(1, 0x1000, 5));
    h.wait_i(1);
    let before = h.pl2_len();
    h.send_i(i_req(2, 0x1000, 5));
    h.wait_i(2);
    assert_eq!(h.pl2_len(), before, "same ASID hits the fill");
    h.send_i(i_req(3, 0x1000, 6));
    h.wait_i(3);
    assert!(h.pl2_len() > before, "different ASID must not hit");

    // Single-stage D fill carries no VMID: hits under another VMID and
    // dies to a virtual-memory fence.
    let mut h = Harness::new();
    let mut r1 = d_req(1, 0x1000, MMU_CMD_LD);
    r1.hgatp = (8u64 << 60) | (7u64 << 44) | 0x20;
    h.send_d(r1);
    h.wait_d(1);
    let before = h.pl2_len();
    let mut r2 = d_req(2, 0x1000, MMU_CMD_LD);
    r2.hgatp = (8u64 << 60) | (9u64 << 44) | 0x20;
    h.send_d(r2);
    h.wait_d(2);
    assert!(h.d_item(1).l1_hit, "single-stage entry matches no VMID");
    assert_eq!(h.pl2_len(), before);
    h.send_fence(all_scope());
    h.wait_fence_done();
    h.send_d(r2);
    h.wait_d(3);
    assert!(h.pl2_len() > before, "sfence kills the single-stage entry");
}

#[test]
fn fence_scope_preserved_and_sweeps_all_structures() {
    let mut h = Harness::new();
    // Same vaddr under ASID 1 and ASID 2.
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    h.wait_d(1);
    let mut r2 = d_req(2, 0x1000, MMU_CMD_LD);
    r2.satp = satp(2);
    h.send_d(r2);
    h.wait_d(2);
    // Fence ASID 1 only.
    h.send_fence(MMUFenceScope {
        addr: None,
        asid: Some(1),
        vmid: None,
    });
    h.wait_fence_done();
    let before = h.pl2_len();
    h.send_d(r2);
    h.wait_d(3);
    assert!(h.d_item(2).l1_hit, "ASID 2 entry survives ASID 1 fence");
    assert_eq!(h.pl2_len(), before);
    h.send_d(d_req(3, 0x1000, MMU_CMD_LD));
    h.wait_d(4);
    assert!(h.pl2_len() > before, "ASID 1 entry was swept");

    // All-scope fence sweeps L2 TLB and walk cache too.
    h.send_fence(all_scope());
    h.wait_fence_done();
    let dut = h.dut.borrow();
    assert!(
        dut.state_l2_valid.iter().flatten().all(|v| !*v),
        "L2 TLB swept"
    );
    assert!(dut.state_wc.iter().flatten().all(|e| !e.valid), "walk cache swept");
}

#[test]
#[should_panic]
fn noncanonical_va_is_protocol_violation() {
    let mut h = Harness::new();
    // Bit 39 set, bit 38 clear: not a Sv39 canonical address.
    h.send_d(d_req(1, 0x0080_0000_0000, MMU_CMD_LD));
    h.ticks(4);
}
