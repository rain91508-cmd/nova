//! B60 directed tests: external TLBI barrier, MMU sweep and
//! epoch kill, fence producer scope (S4).
//! Expected values come from docs/spec/block/MMU_Block_Spec.md
//! sections 3.5, 3.6, 4.13, 4.14.

use nova::cl::mmu::MMUCL;
use nova::cl::tlbi_controller::TidSinkCL;
use nova::cl::types::{
    ITLBReq, ITLBResp, MMUADResp, MMUADWrite, MMUFence, MMUFenceScope, MMUPL2Req, MMUPL2Resp,
    TranslateReq, TranslateResult, ITLB_REQ_EMPTY, ITLB_RESP_EMPTY, MMU_CMD_CBO_M, MMU_CMD_LD,
    MMU_CMD_ST, MMU_FENCE_HFENCE_GVMA, MMU_FENCE_HFENCE_VVMA, MMU_FENCE_SFENCE_VMA,
    TRANSLATE_REQ_EMPTY, TRANSLATE_RESULT_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};

// DTLBEntries 8, ITLBEntries 4, WalkCacheEntriesPerLevel 8,
// L2Sets 8, L2Ways 4, NumWalkers 1, MissQueueDepth 4, RespQueueDepth 8
// (spec section 2 minimum: DTLBPorts + 1).
type DUT = MMUCL<8, 4, 8, 8, 4, 1, 4, 8, 4, 2, 4, 2, 2, 7, 1, 2>;

const SATP_ASID1: u64 = (8u64 << 60) | (1u64 << 44) | 0x10;
const PTE_V: u64 = 0x01;
const PTE_R: u64 = 0x02;
const PTE_W: u64 = 0x04;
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
        paddr: 0,
        size: 0,
        id: 0
    }
);
sink!(
    AdWriteSink,
    MMUADWrite,
    MMUADWrite {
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
    tlbi_done: ratchet::CompHandle<TidSinkCL>,
    d_in: Caller<TranslateReq, ()>,
    i_in: Caller<ITLBReq, ()>,
    fence_in: Caller<MMUFence, ()>,
    tlbi_in: Caller<usize, ()>,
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
        let tlbi_done = sim.add_named("tlbi_done", TidSinkCL::construct());
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.translate_result, &d_resp, DRespSink::recv_ref());
            bind(&mut d.itlb_resp, &i_resp, IRespSink::recv_ref());
            bind(&mut d.itlb_resp2, &i_resp, IRespSink::recv_ref());
            bind(&mut d.mmu_pl2_req, &pl2_req, Pl2ReqSink::recv_ref());
            bind(&mut d.mmu_pl2_ad_write, &ad_wr, AdWriteSink::recv_ref());
            bind(&mut d.mmu_tlbi_sweep_done, &tlbi_done, TidSinkCL::recv_ref());
        }
        let mut d_in = Caller::unbound();
        let mut i_in = Caller::unbound();
        let mut fence_in = Caller::unbound();
        let mut tlbi_in = Caller::unbound();
        let mut pl2_resp_in = Caller::unbound();
        let mut ad_resp_in = Caller::unbound();
        bind(&mut d_in, &dut, DUT::translate_req_ref());
        bind(&mut i_in, &dut, DUT::itlb_req_ref());
        bind(&mut fence_in, &dut, DUT::mmu_fence_ref());
        bind(&mut tlbi_in, &dut, DUT::mmu_tlbi_inv_ref());
        bind(&mut pl2_resp_in, &dut, DUT::mmu_pl2_resp_ref());
        bind(&mut ad_resp_in, &dut, DUT::mmu_pl2_ad_resp_ref());
        sim.declare_external(&d_in);
        sim.declare_external(&i_in);
        sim.declare_external(&fence_in);
        sim.declare_external(&tlbi_in);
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
            tlbi_done,
            d_in,
            i_in,
            fence_in,
            tlbi_in,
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
        self.send_fence_form(MMU_FENCE_SFENCE_VMA, scope);
    }
    fn send_fence_form(&mut self, form: u8, scope: MMUFenceScope) {
        let fi = self.fence_in.clone();
        self.sim.tick_with(|| fi.call(MMUFence { form, scope }));
    }
    fn send_tlbi(&mut self, tid: usize) {
        let ti = self.tlbi_in.clone();
        self.sim.tick_with(|| ti.call(tid));
    }
    fn wait_tlbi_done(&mut self, n: usize) {
        for _ in 0..600 {
            if self.tlbi_done.borrow().count >= n {
                return;
            }
            self.tick();
        }
        panic!("timeout waiting for TLBI sweep done {n}");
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
    d_req_asid(tag, vaddr, cmd, 1)
}
fn d_req_asid(tag: usize, vaddr: u64, cmd: u8, asid: u64) -> TranslateReq {
    let mut r = TRANSLATE_REQ_EMPTY;
    r.tag = tag;
    r.vaddr = vaddr;
    r.cmd = cmd;
    r.cur_priv = 1;
    r.satp = satp(asid);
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
fn tlbi_sweeps_each_entry_gates_hits_and_reports_done() {
    let mut h = Harness::new();
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    h.wait_d(1);
    h.send_i(i_req(1, 0x2000, 1));
    h.wait_i(1);
    // Warm hits on both sides.
    h.send_d(d_req(2, 0x1000, MMU_CMD_LD));
    h.wait_d(2);
    assert!(h.d_item(1).l1_hit);
    h.send_tlbi(0);
    // A request after acceptance holds; it never hits the
    // pre-invalidation entry.
    h.send_d(d_req(3, 0x1000, MMU_CMD_LD));
    h.ticks(3);
    assert_eq!(h.d_len(), 2, "hit gated during invalidation");
    h.wait_tlbi_done(1);
    assert_eq!(h.tlbi_done.borrow().last_tid, 0);
    h.wait_d(3);
    let r3 = h.d_item(2);
    assert_eq!(r3.tag, 3);
    assert!(!r3.l1_hit, "entry swept; held request re-walks");
    // Instruction side swept too: the next fetch walks.
    let reads = h.pl2_len();
    h.send_i(i_req(2, 0x2000, 1));
    h.wait_i(2);
    assert!(h.pl2_len() > reads, "ITLB entry swept");
    // Refilled entry hits again.
    h.send_d(d_req(4, 0x1000, MMU_CMD_LD));
    h.wait_d(4);
    assert!(h.d_item(3).l1_hit);
}

#[test]
fn tlbi_epoch_kills_inflight_walk_and_late_fill_dies() {
    let mut h = Harness::new();
    h.pl2_auto = false;
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    h.ticks(6); // miss grants a walker, table read outstanding
    assert!(h.pl2_len() > 0);
    h.send_tlbi(0);
    h.pl2_auto = true;
    h.wait_tlbi_done(1);
    h.ticks(4);
    assert_eq!(h.d_len(), 0, "in-flight walk epoch-killed, no answer");
    // Re-issue: the late fill died at the sweep, so this walks.
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    h.wait_d(1);
    assert!(!h.d_item(0).l1_hit, "late fill must not survive");
    h.send_d(d_req(2, 0x1000, MMU_CMD_LD));
    h.wait_d(2);
    assert!(h.d_item(1).l1_hit);
}

#[test]
fn tlbi_other_thread_not_gated() {
    let mut h = Harness::new();
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    h.wait_d(1);
    h.send_tlbi(1);
    // Thread 0 request still answers (hit or walk) while the
    // thread 1 invalidation runs; it is not epoch-killed.
    h.send_d(d_req(2, 0x1000, MMU_CMD_LD));
    h.wait_d(2);
    assert_eq!(h.d_item(1).tag, 2);
    h.wait_tlbi_done(1);
    assert_eq!(h.tlbi_done.borrow().last_tid, 1);
}

#[test]
fn tlbi_during_fence_and_fence_during_tlbi_serialize() {
    let mut h = Harness::new();
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    h.wait_d(1);
    // TLBI notice during a fence: gate/kill effective, sweep
    // runs after the fence sweep.
    h.send_fence(all_scope());
    h.send_tlbi(0);
    h.wait_fence_done();
    h.wait_tlbi_done(1);
    h.send_d(d_req(2, 0x1000, MMU_CMD_LD));
    h.wait_d(2);
    assert!(!h.d_item(1).l1_hit);
    // Fence during TLBI: fence ready is low until the sweep ends.
    h.send_tlbi(0);
    h.tick();
    let fi = h.fence_in.clone();
    let accepted = fi.try_call(MMUFence {
        form: MMU_FENCE_SFENCE_VMA,
        scope: all_scope(),
    });
    assert!(accepted.is_none(), "fence not ready during TLBI sweep");
    h.wait_tlbi_done(2);
    h.send_fence(all_scope());
    h.wait_fence_done();
    h.send_d(d_req(3, 0x1000, MMU_CMD_LD));
    h.wait_d(3);
    assert!(!h.d_item(2).fault.fault_valid);
}

#[test]
fn repeated_tlbi_notice_queues_second_sweep() {
    let mut h = Harness::new();
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    h.wait_d(1);
    h.send_tlbi(0);
    h.send_tlbi(0);
    h.wait_tlbi_done(2);
    h.send_d(d_req(2, 0x1000, MMU_CMD_LD));
    h.wait_d(2);
    assert!(!h.d_item(1).l1_hit);
}

#[test]
fn scoped_sfence_preserves_other_asid() {
    let mut h = Harness::new();
    h.send_d(d_req_asid(1, 0x1000, MMU_CMD_LD, 1));
    h.wait_d(1);
    h.send_d(d_req_asid(2, 0x1000, MMU_CMD_LD, 2));
    h.wait_d(2);
    h.send_fence(MMUFenceScope {
        addr: None,
        asid: Some(1),
        vmid: None,
    });
    h.wait_fence_done();
    // ASID 2 entry survives; ASID 1 re-walks.
    h.send_d(d_req_asid(3, 0x1000, MMU_CMD_LD, 2));
    h.wait_d(3);
    assert!(h.d_item(2).l1_hit, "other ASID preserved");
    h.send_d(d_req_asid(4, 0x1000, MMU_CMD_LD, 1));
    h.wait_d(4);
    assert!(!h.d_item(3).l1_hit, "fenced ASID swept");
}

#[test]
fn fence_producer_presents_true_form_and_scope() {
    use nova::cl::fu_pool::pure::compute_slot;
    use nova::cl::types::{
        InstCategory, FU_OPERAND_REQ_EMPTY, INST_SNAPSHOT_EMPTY,
    };
    // sfence.vma a0, a1 ; hfence.vvma a0, a1 ; hfence.gvma a0, a1
    // funct7 0x09/0x11/0x31, rs2=a1(11), rs1=a0(10), funct3=0, op=0x73.
    for (f7, form) in [
        (0x09u32, MMU_FENCE_SFENCE_VMA),
        (0x11, MMU_FENCE_HFENCE_VVMA),
        (0x31, MMU_FENCE_HFENCE_GVMA),
    ] {
        let mut req = FU_OPERAND_REQ_EMPTY;
        req.valid = true;
        req.inst = INST_SNAPSHOT_EMPTY;
        req.inst.category = InstCategory::SystemPriv;
        req.inst.mach_inst = (f7 << 25) | (11 << 20) | (10 << 15) | 0x73;
        req.inst.priv_mode = 1;
        req.operands_data[0] = 0x4000;
        req.operands_data[1] = 0x1234;
        let slot = compute_slot(&req, 0);
        let fence = slot.bundle.mmu_fence.expect("fence presented");
        assert_eq!(fence.form, form);
        assert_eq!(fence.scope.addr, Some(0x4000));
        if form == MMU_FENCE_HFENCE_GVMA {
            assert_eq!(fence.scope.vmid, Some(0x1234 & 0x3FFF));
            assert_eq!(fence.scope.asid, None);
        } else {
            assert_eq!(fence.scope.asid, Some(0x1234));
            assert_eq!(fence.scope.vmid, None);
        }
    }
    // x0 operands name no scope: all-scope sfence.
    let mut req = FU_OPERAND_REQ_EMPTY;
    req.valid = true;
    req.inst = INST_SNAPSHOT_EMPTY;
    req.inst.category = InstCategory::SystemPriv;
    req.inst.mach_inst = (0x09 << 25) | 0x73;
    req.inst.priv_mode = 1;
    let slot = compute_slot(&req, 0);
    let fence = slot.bundle.mmu_fence.expect("fence presented");
    assert_eq!(fence.scope.addr, None);
    assert_eq!(fence.scope.asid, None);
}

// ---- TLBI controller barrier (spec 3.6/4.14) ----

use nova::cl::tlbi_controller::TlbiControllerCL;

struct Ctrl {
    sim: Sim,
    squash: ratchet::CompHandle<TidSinkCL>,
    lsq_inv: ratchet::CompHandle<TidSinkCL>,
    mmu_inv: ratchet::CompHandle<TidSinkCL>,
    complete: ratchet::CompHandle<TidSinkCL>,
    req: Caller<usize, ()>,
    squash_done: Caller<usize, ()>,
    lsq_sync: Caller<usize, ()>,
    sweep_done: Caller<usize, ()>,
}

impl Ctrl {
    fn new() -> Self {
        let mut sim = Sim::new();
        let dut = sim.add_named("tlbi", TlbiControllerCL::<2>::construct());
        let squash = sim.add_named("squash", TidSinkCL::construct());
        let lsq_inv = sim.add_named("lsq_inv", TidSinkCL::construct());
        let mmu_inv = sim.add_named("mmu_inv", TidSinkCL::construct());
        let complete = sim.add_named("complete", TidSinkCL::construct());
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.tlbi_squash, &squash, TidSinkCL::recv_ref());
            bind(&mut d.lsq_tlbi_inv, &lsq_inv, TidSinkCL::recv_ref());
            bind(&mut d.mmu_tlbi_inv, &mmu_inv, TidSinkCL::recv_ref());
            bind(&mut d.tlbi_complete, &complete, TidSinkCL::recv_ref());
        }
        let mut req = Caller::unbound();
        let mut squash_done = Caller::unbound();
        let mut lsq_sync = Caller::unbound();
        let mut sweep_done = Caller::unbound();
        bind(&mut req, &dut, TlbiControllerCL::<2>::tlbi_req_ref());
        bind(
            &mut squash_done,
            &dut,
            TlbiControllerCL::<2>::tlbi_squash_done_ref(),
        );
        bind(
            &mut lsq_sync,
            &dut,
            TlbiControllerCL::<2>::lsq_tlbi_sync_comp_ref(),
        );
        bind(
            &mut sweep_done,
            &dut,
            TlbiControllerCL::<2>::mmu_tlbi_sweep_done_ref(),
        );
        sim.declare_external(&req);
        sim.declare_external(&squash_done);
        sim.declare_external(&lsq_sync);
        sim.declare_external(&sweep_done);
        sim.elaborate().expect("elaborate TlbiControllerCL");
        Ctrl {
            sim,
            squash,
            lsq_inv,
            mmu_inv,
            complete,
            req,
            squash_done,
            lsq_sync,
            sweep_done,
        }
    }
    fn tick(&mut self) {
        self.sim.tick();
    }
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.tick();
        }
    }
    fn send(&mut self, c: &Caller<usize, ()>, tid: usize) {
        let c = c.clone();
        self.sim.tick_with(|| c.call(tid));
    }
    fn report_all(&mut self, tid: usize) {
        let a = self.squash_done.clone();
        let b = self.lsq_sync.clone();
        let d = self.sweep_done.clone();
        self.sim.tick_with(|| {
            a.call(tid);
            b.call(tid);
            d.call(tid);
        });
    }
}

#[test]
fn controller_stale_sync_never_completes_barrier() {
    let mut c = Ctrl::new();
    // Sync reports before any request are stale.
    c.report_all(0);
    c.ticks(3);
    assert_eq!(c.complete.borrow().count, 0);
    let req = c.req.clone();
    c.send(&req, 0);
    c.ticks(3);
    assert_eq!(c.squash.borrow().count, 1, "squash trigger fired");
    assert_eq!(c.lsq_inv.borrow().count, 1, "queue notice fired");
    assert_eq!(c.mmu_inv.borrow().count, 1, "MMU notice fired");
    c.ticks(3);
    assert_eq!(
        c.complete.borrow().count,
        0,
        "stale sync must not complete this barrier"
    );
    // Each condition is required: two of three do not complete.
    let a = c.squash_done.clone();
    let b = c.lsq_sync.clone();
    c.sim.tick_with(|| {
        a.call(0);
        b.call(0);
    });
    c.ticks(3);
    assert_eq!(c.complete.borrow().count, 0, "sweep done still owed");
    let d = c.sweep_done.clone();
    c.send(&d, 0);
    c.ticks(3);
    assert_eq!(c.complete.borrow().count, 1);
}

#[test]
fn controller_inflight_request_queues_next_barrier() {
    let mut c = Ctrl::new();
    let req = c.req.clone();
    c.send(&req, 0);
    c.ticks(2);
    assert_eq!(c.squash.borrow().count, 1);
    // Two requests during the barrier coalesce into one next.
    c.send(&req, 0);
    c.send(&req, 0);
    c.report_all(0);
    c.ticks(4);
    assert_eq!(c.complete.borrow().count, 1);
    assert_eq!(c.squash.borrow().count, 2, "queued barrier started");
    c.ticks(3);
    assert_eq!(c.complete.borrow().count, 1, "next barrier waits sync");
    c.report_all(0);
    c.ticks(4);
    assert_eq!(c.complete.borrow().count, 2);
    assert_eq!(c.squash.borrow().count, 2, "no third barrier");
}

#[test]
fn controller_same_cycle_request_not_cleared_by_complete() {
    let mut c = Ctrl::new();
    let req = c.req.clone();
    c.send(&req, 0);
    c.ticks(2);
    c.report_all(0);
    // Present a request in the cycle completion fires.
    c.send(&req, 0);
    c.ticks(4);
    assert_eq!(c.complete.borrow().count, 1);
    assert_eq!(
        c.squash.borrow().count,
        2,
        "same-cycle request starts the next barrier"
    );
    c.report_all(0);
    c.ticks(4);
    assert_eq!(c.complete.borrow().count, 2);
}

#[test]
fn controller_threads_independent() {
    let mut c = Ctrl::new();
    let req = c.req.clone();
    c.sim.tick_with(|| {
        req.call(0);
        req.call(1);
    });
    c.ticks(3);
    assert_eq!(c.squash.borrow().count, 2);
    c.report_all(1);
    c.ticks(4);
    assert_eq!(c.complete.borrow().count, 1);
    assert_eq!(c.complete.borrow().last_tid, 1);
    c.report_all(0);
    c.ticks(4);
    assert_eq!(c.complete.borrow().count, 2);
}
