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
fn cbo_needs_read_or_write_bit_and_no_dirty() {
    // Cache block maintenance (clean/flush/inval) is
    // permitted where a load or a store is permitted, and
    // neither checks nor sets the dirty bit; the accessed
    // bit still applies. The fault class stays store.
    let mut h = Harness::new();
    h.leaf = leaf_pte(PTE_V | PTE_R | PTE_A); // R only, D clear
    h.send_d(d_req(1, 0x1000, MMU_CMD_CBO_M));
    h.wait_d(1);
    assert!(!h.d_item(0).fault.fault_valid, "R-only leaf admits CBO");
    assert_eq!(h.ad_len(), 0, "CBO sets no dirty bit");
    // Hit form: the filled entry has D clear and still
    // answers a CBO with no walk.
    let reads = h.pl2_len();
    h.send_d(d_req(2, 0x1000, MMU_CMD_CBO_M));
    h.wait_d(2);
    assert!(!h.d_item(1).fault.fault_valid && h.d_item(1).l1_hit);
    assert_eq!(h.pl2_len(), reads, "CBO hit reads no table");
    // Neither R nor W: X-only with MXR clear faults, store
    // class code. MXR set admits through the load leg.
    let mut h = Harness::new();
    h.leaf = leaf_pte(PTE_V | PTE_X | PTE_A);
    h.send_d(d_req(1, 0x1000, MMU_CMD_CBO_M));
    h.wait_d(1);
    assert_eq!(h.d_item(0).fault.fault_code, 15);
    let mut q = d_req(2, 0x1000, MMU_CMD_CBO_M);
    q.mxr = true;
    h.send_d(q);
    h.wait_d(2);
    assert!(!h.d_item(1).fault.fault_valid, "MXR load leg admits CBO");
    // Accessed shortage still faults a CBO when delegation
    // is clear, and updates A (only) when delegated.
    let mut h = Harness::new();
    h.leaf = leaf_pte(PTE_V | PTE_R | PTE_W);
    let mut q = d_req(1, 0x1000, MMU_CMD_CBO_M);
    q.hade_m = false;
    h.send_d(q);
    h.wait_d(1);
    assert_eq!(h.d_item(0).fault.fault_code, 15, "A shortage faults CBO");
    h.send_d(d_req(2, 0x1000, MMU_CMD_CBO_M));
    h.wait_d(2);
    assert!(!h.d_item(1).fault.fault_valid);
    assert_eq!(h.ad_len(), 1, "delegated CBO updates A once");
    // Coalesced waiter: a store primary faults on a
    // read-only leaf; a CBO waiter of the same page takes
    // no copy of that fault and walks to its own success.
    let mut h = Harness::new();
    h.leaf = leaf_pte(PTE_V | PTE_R | PTE_A);
    h.send_d(d_req(1, 0x1000, MMU_CMD_ST));
    h.send_d(d_req(2, 0x1000, MMU_CMD_CBO_M));
    h.wait_d(2);
    let by_tag = |tag: usize| {
        (0..2).map(|i| h.d_item(i)).find(|r| r.tag == tag).unwrap()
    };
    assert_eq!(by_tag(1).fault.fault_code, 15, "store primary faults");
    assert!(!by_tag(2).fault.fault_valid, "CBO waiter succeeds");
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
                        // 1 granted walker + 4 queued fill the miss
                        // queue; section 4.16 lowers ready and the
                        // requester re-presents the sixth page.
    let mut next = 0usize;
    for cycle in 0..200 {
        if next >= 6 {
            break;
        }
        if cycle == 20 {
            h.pl2_auto = true; // drain starts; ready rises
        }
        let di = h.d_in.clone();
        let req = d_req(next + 1, 0x1000 + (next as u64) * 0x1000, MMU_CMD_LD);
        let accepted = std::cell::Cell::new(false);
        h.sim.tick_with(|| accepted.set(di.try_call(req).is_some()));
        if accepted.get() {
            next += 1;
        }
        h.tick();
    }
    assert_eq!(next, 6, "each request eventually accepted");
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
    // One more identity has no response credit: section 4.16
    // lowers ready and the requester re-presents after the
    // drain. The walk completion parks meanwhile.
    let mut req = TRANSLATE_REQ_EMPTY;
    req.tag = 10;
    req.vaddr = 0x8000_8000;
    req.cur_priv = 3;
    req.satp = 0;
    h.ticks(4);
    let di = h.d_in.clone();
    let accepted = std::cell::Cell::new(true);
    h.sim.tick_with(|| accepted.set(di.try_call(req).is_some()));
    assert!(!accepted.get(), "full response queue refuses acceptance");
    h.pl2_auto = true;
    h.ticks(30); // walk completes while response queue is full
    h.d_resp.borrow_mut().ready = true;
    h.wait_d(9);
    h.send_d(req);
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
fn cas_mismatch_retries_unbounded() {
    let mut h = Harness::new();
    h.leaf = leaf_pte(PTE_V | PTE_R | PTE_W);
    h.ad_mismatch_left = 2;
    h.send_d(d_req(1, 0x1000, MMU_CMD_ST));
    h.wait_d(1);
    assert!(!h.d_item(0).fault.fault_valid);
    assert_eq!(h.ad_len(), 3, "initial CAS plus retries");

    // No retry bound invents a fault: six mismatches (past
    // the old fifth-mismatch fault) still succeed.
    let mut h = Harness::new();
    h.leaf = leaf_pte(PTE_V | PTE_R | PTE_W);
    h.ad_mismatch_left = 6;
    h.send_d(d_req(1, 0x1000, MMU_CMD_ST));
    h.wait_d(1);
    assert!(!h.d_item(0).fault.fault_valid, "mismatch retry has no bound");
    assert_eq!(h.ad_len(), 7, "initial CAS plus six retries");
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


// ---------------------------------------------------------------------
// Spec-alignment slice class (i), 2026-12-31: items 1, 2, 3, 5.
// Expected values derive from MMU spec sections 3.1, 3.4, 4.1,
// 4.10, and 4.16.
// ---------------------------------------------------------------------

#[test]
fn identity_cbo_pma_check_read_or_write() {
    // Section 3.1: cache block maintenance takes the load
    // or store permission. The device-tree range at 0x1000
    // takes read only, so an identity load and an identity
    // cache block operation stand and an identity store
    // faults with code 7 (section 4.11).
    let mut h = Harness::new();
    h.dut.borrow_mut().pma_check_en = true;
    let mut ld = TRANSLATE_REQ_EMPTY;
    ld.tag = 1;
    ld.vaddr = 0x1000;
    ld.cmd = MMU_CMD_LD;
    ld.cur_priv = 1;
    ld.satp = 0;
    ld.size = 8;
    h.send_d(ld);
    h.wait_d(1);
    assert!(!h.d_item(0).fault.fault_valid, "identity load reads the range");
    let mut cbo = ld;
    cbo.tag = 2;
    cbo.cmd = MMU_CMD_CBO_M;
    h.send_d(cbo);
    h.wait_d(2);
    assert!(!h.d_item(1).fault.fault_valid, "identity CBO read leg stands");
    let mut st = ld;
    st.tag = 3;
    st.cmd = MMU_CMD_ST;
    h.send_d(st);
    h.wait_d(3);
    assert_eq!(h.d_item(2).fault.fault_code, 7, "identity store control");
}

#[test]
fn mprv_mpp_machine_identity_translates() {
    // Section 4.1: the modified-privilege value names the
    // effective privilege; a data access in machine privilege
    // identity-translates. MPRV with MPP = M therefore takes
    // the identity path even with an Sv39 root standing, and
    // no table read runs.
    let mut h = Harness::new();
    let mut req = d_req(1, 0x1000, MMU_CMD_LD);
    req.cur_priv = 3;
    req.mprv = true;
    req.mpp = 3;
    h.send_d(req);
    h.wait_d(1);
    assert!(!h.d_item(0).fault.fault_valid);
    assert_eq!(h.d_item(0).paddr, 0x1000, "identity answer");
    assert_eq!(h.pl2_len(), 0, "no walk for effective machine privilege");
    // Control: MPP = S walks under supervisor privilege.
    let mut req = d_req(2, 0x1000, MMU_CMD_LD);
    req.cur_priv = 3;
    req.mprv = true;
    req.mpp = 1;
    h.send_d(req);
    h.wait_d(2);
    assert!(!h.d_item(1).fault.fault_valid);
    assert!(h.pl2_len() > 0, "MPP = S walks");
}

/// Drive one store whose A/D compare-and-swap mismatches once,
/// with the leaf replaced by `new_leaf` before the re-read
/// answers (section 4.10: a swap mismatch re-reads the leaf).
fn cas_reread_case(new_leaf: u64) -> Harness {
    let mut h = Harness::new();
    h.leaf = leaf_pte(PTE_V | PTE_R | PTE_W | PTE_A); // D clear
    h.ad_mismatch_left = 1;
    h.send_d(d_req(1, 0x1000, MMU_CMD_ST));
    for _ in 0..100 {
        if h.ad_len() >= 1 {
            break;
        }
        h.tick();
    }
    assert_eq!(h.ad_len(), 1, "initial CAS issued");
    h.leaf = new_leaf;
    h.wait_d(1);
    h
}

#[test]
fn cas_reread_revoked_leaf_faults() {
    // The re-read leaf grants read only, with A and D set. The
    // stale write permission must not fill or answer success:
    // the leaf check of section 4.10 runs on the re-read value.
    let mut h = cas_reread_case(leaf_pte(PTE_V | PTE_R | PTE_A | PTE_D));
    assert!(h.d_item(0).fault.fault_valid, "revoked leaf must fault");
    assert_eq!(h.d_item(0).fault.fault_code, 15);
    assert_eq!(h.ad_len(), 1, "no second swap on a revoked leaf");
    // No fill stands: a load walks again and succeeds.
    let before = h.pl2_len();
    h.send_d(d_req(2, 0x1000, MMU_CMD_LD));
    h.wait_d(2);
    assert!(!h.d_item(1).fault.fault_valid);
    assert!(h.pl2_len() > before, "fault must not fill");
}

#[test]
fn cas_reread_invalid_leaf_faults() {
    // The re-read leaf is invalid. No swap writes A/D bits
    // onto it and no success answers from the stale leaf.
    let h = cas_reread_case(0);
    assert!(h.d_item(0).fault.fault_valid, "invalid leaf must fault");
    assert_eq!(h.d_item(0).fault.fault_code, 15);
    assert_eq!(h.ad_len(), 1, "no swap onto an invalid leaf");
}

#[test]
fn cas_reread_new_ppn_answers_new_page() {
    // The re-read leaf names a new page with A and D set. The
    // answer and the fill take the re-read value, not the
    // stale page number.
    let h = cas_reread_case(pte(0x80003, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D));
    assert!(!h.d_item(0).fault.fault_valid);
    assert_eq!(h.d_item(0).paddr, 0x8000_3000, "re-read page answers");
    assert_eq!(h.ad_len(), 1, "bits already set: no second swap");
}

fn d_ready(h: &mut Harness) -> bool {
    let di = h.d_in.clone();
    let ready = std::cell::Cell::new(false);
    h.sim.tick_with(|| ready.set(di.rdy()));
    ready.get()
}

#[test]
fn acceptance_needs_response_credit() {
    // Section 4.16: acceptance needs a response credit; a
    // full response queue lowers the ready level and the
    // requester re-presents.
    let mut h = Harness::new();
    h.d_resp.borrow_mut().ready = false;
    for i in 0..8usize {
        let mut req = TRANSLATE_REQ_EMPTY;
        req.tag = i + 1;
        req.vaddr = 0x8000_0000 + (i as u64) * 0x1000;
        req.cur_priv = 3;
        req.satp = 0;
        h.send_d(req);
    }
    h.ticks(4);
    assert_eq!(h.dut.borrow().state_d_resp_count, 8, "response queue full");
    assert!(!d_ready(&mut h), "full response queue lowers ready");
    h.d_resp.borrow_mut().ready = true;
    h.wait_d(8);
    h.ticks(2);
    assert!(d_ready(&mut h), "ready rises after the drain");
}

#[test]
fn acceptance_needs_miss_queue_space() {
    // Section 4.16: a full miss queue lowers the ready level.
    let mut h = Harness::new();
    h.pl2_auto = false; // walker stalls; miss queue fills
    for i in 0..5usize {
        h.send_d(d_req(i + 1, 0x1000 + (i as u64) * 0x1000, MMU_CMD_LD));
    }
    h.ticks(2);
    assert_eq!(h.dut.borrow().state_missq_d_count, 4, "miss queue full");
    assert!(!d_ready(&mut h), "full miss queue lowers ready");
    h.pl2_auto = true;
    h.wait_d(5);
    for i in 0..5 {
        assert!(!h.d_item(i).fault.fault_valid);
    }
}

#[test]
fn pl2_ad_response_hold_backpressures_ready() {
    // Sections 3.4 and 4.16: a page table response holds and
    // is never dropped; a full hold queue lowers the ready
    // level instead of asserting as backpressure. Eight
    // unclaimable responses fill the hold queue of this form.
    let mut h = Harness::new();
    h.pl2_auto = false;
    h.ad_auto = false;
    for _ in 0..8 {
        let pr = h.pl2_resp_in.clone();
        h.sim.tick_with(|| {
            pr.call(MMUPL2Resp {
                id: 0,
                data: table_pte(0x11),
                fault: 0,
            })
        });
    }
    h.ticks(2);
    assert_eq!(h.dut.borrow().state_pl2_hold_count, 8, "PL2 hold full");
    let pr = h.pl2_resp_in.clone();
    let ready = std::cell::Cell::new(true);
    h.sim.tick_with(|| ready.set(pr.rdy()));
    assert!(!ready.get(), "full PL2 hold queue lowers ready");
    for _ in 0..8 {
        let ar = h.ad_resp_in.clone();
        h.sim.tick_with(|| {
            ar.call(MMUADResp {
                id: 0,
                success: true,
                fault: 0,
            })
        });
    }
    h.ticks(2);
    assert_eq!(h.dut.borrow().state_ad_hold_count, 8, "AD hold full");
    let ar = h.ad_resp_in.clone();
    let ready = std::cell::Cell::new(true);
    h.sim.tick_with(|| ready.set(ar.rdy()));
    assert!(!ready.get(), "full AD hold queue lowers ready");
}

#[test]
fn noncanonical_va_page_faults_at_intake() {
    // A non-canonical Sv39 address is ordinary software
    // input: it page-faults in the access class, fills
    // nothing, and reads no table. Bare and machine
    // identity forms take the address as physical.
    let mut h = Harness::new();
    h.send_d(d_req(1, 0x0080_0000_0000, MMU_CMD_LD));
    h.wait_d(1);
    assert_eq!(h.d_item(0).fault.fault_code, 13);
    assert_eq!(h.d_item(0).fault.fault_addr, 0x0080_0000_0000);
    assert!(!h.d_item(0).l1_hit);
    h.send_d(d_req(2, 0x0080_0000_1000, MMU_CMD_ST));
    h.wait_d(2);
    assert_eq!(h.d_item(1).fault.fault_code, 15);
    h.send_d(d_req(3, 0x0080_0000_2000, MMU_CMD_CBO_M));
    h.wait_d(3);
    assert_eq!(h.d_item(2).fault.fault_code, 15);
    assert_eq!(h.pl2_len(), 0, "non-canonical fault reads no table");
    // Canonical high half stands: sign-extended bit 38 set
    // walks (leaf here) instead of faulting at intake.
    h.send_d(d_req(4, 0xFFFF_FFC0_0000_1000, MMU_CMD_LD));
    h.wait_d(4);
    assert!(!h.d_item(3).fault.fault_valid, "canonical high half walks");
    // Bare identity: the same bits are a physical address.
    let mut q = d_req(5, 0x0080_0000_0000, MMU_CMD_LD);
    q.satp = 0;
    h.send_d(q);
    h.wait_d(5);
    assert!(!h.d_item(4).fault.fault_valid);
    assert_eq!(h.d_item(4).paddr, 0x0080_0000_0000);
    // Fetch twin: instruction page fault, no table read.
    let reads = h.pl2_len();
    h.send_i(i_req(6, 0x0080_0000_0000, 1));
    h.wait_i(1);
    assert_eq!(h.i_resp.borrow().items[0].fault, 12);
    assert_eq!(h.pl2_len(), reads, "fetch fault reads no table");
}
