//! B63 directed tests: direct data TLB lane form (MMU spec
//! sections 1, 3.1, 3.2, 6), parent lane queue and tracker,
//! and the standalone instruction TLB form (sections 3.7,
//! 4.15). Expected values come from the spec, never the DUT.

use nova::cl::itlb::{ItlbMemReq, ItlbMemResp, ITLBCL, PTE_A, PTE_R, PTE_U, PTE_V, PTE_X};
use nova::cl::lsq_v2::load_unit::{LoadPaReq, LoadPaResp, ScalarExecLoadReq, LOAD_PA_REQ_EMPTY, SCALAR_EXEC_LOAD_EMPTY};
use nova::cl::lsq_v2::merge_buffer::{MbCreateVecLoadOut, MbVrfWriteBatch, MB_CREATE_VEC_LOAD_EMPTY, MB_VRF_WRITE_BATCH_EMPTY};
use nova::cl::lsq_v2::parent::{
    LsqV2Minimal, LsqV2ParentCL, ParentInsertLoadReq, ParentInsertLoadResp,
    ParentScalarRespOut, ParentViolationSignal, PARENT_SCALAR_RESP_EMPTY, PARENT_VIOLATION_EMPTY,
};
use nova::cl::lsq_v2::psq::{PsqAsyncFaultOut, PsqDrainPaReq, PSQ_ASYNC_FAULT_EMPTY, PSQ_DRAIN_PA_REQ_EMPTY};
use nova::cl::lsq_v2::types::{DtlbTranslateReq, DtlbTranslateResult, CFLOW_BEAT_EMPTY, DTLB_TRANSLATE_REQ_EMPTY};
use nova::cl::direct_dtlb_lane::{DirectDtlbLaneCL, DIRECT_LANE_SLOTS, DIRECT_RESERVED_LANES};
use nova::cl::mmu::MMUCL;
use nova::cl::tlbi_controller::TidSinkCL;
use nova::cl::types::{
    ITLBReq, ITLBResp, MMUADResp, MMUADWrite, MMUFence, MMUFenceScope, MMUPL2Req, MMUPL2Resp,
    DirectDtlbReq, DirectDtlbResp, TranslateReq, TranslateResult, VMContext, FAULT_NONE,
    ITLB_FAULT_INSTR_PAGE_FAULT, ITLB_PERM_FULL, ITLB_REQ_EMPTY, ITLB_RESP_EMPTY,
    MEM_TYPE_CACHEABLE, MMU_CMD_LD, MMU_CMD_ST, MMU_FENCE_SFENCE_VMA, TRANSLATE_REQ_EMPTY,
    TRANSLATE_RESULT_EMPTY, VM_CONTEXT_M_BARE,
};
use ratchet::ProbeVal;
use ratchet::{bind, cl_component, cl_impl, Caller, Pending, PendingBatch, Sim};

// ---------------------------------------------------------------------
// MMU direct lane harness (same shape as the B62 harness).
// ---------------------------------------------------------------------

// Parameter order: DTLBEntries, ITLBEntries, WalkCacheEntriesPerLevel, L2Sets, L2Ways, NumWalkers, MissQueueDepth, RespQueueDepth, DTLBWays, DTLBBanks, ITLBWays, L2Banks, L2ReqPerCycle, DTLBPorts.
type DUT = MMUCL<8, 4, 8, 8, 4, 1, 4, 8, 4, 2, 4, 2, 2, 7, 1, 1, 1, 2, 1>;
const SATP_ASID1: u64 = (8u64 << 60) | (1u64 << 44) | 0x10;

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
sink!(Pl2ReqSink, MMUPL2Req, MMUPL2Req { space: 0, paddr: 0, size: 0, id: 0 });
sink!(
    AdWriteSink,
    MMUADWrite,
    MMUADWrite { space: 0, paddr: 0, expected_pte: 0, new_pte: 0, id: 0 }
);

struct MmuHarness {
    sim: Sim,
    dut: ratchet::CompHandle<DUT>,
    d_resp: ratchet::CompHandle<DRespSink>,
    pl2_req: ratchet::CompHandle<Pl2ReqSink>,
    ad_wr: ratchet::CompHandle<AdWriteSink>,
    d_in: Caller<TranslateReq, ()>,
    fence_in: Caller<MMUFence, ()>,
    pl2_resp_in: Caller<MMUPL2Resp, ()>,
    ad_resp_in: Caller<MMUADResp, ()>,
    leaf: u64,
    pl2_answered: usize,
    ad_answered: usize,
}

impl MmuHarness {
    fn new() -> Self {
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
        let mut fence_in = Caller::unbound();
        let mut pl2_resp_in = Caller::unbound();
        let mut ad_resp_in = Caller::unbound();
        bind(&mut d_in, &dut, DUT::translate_req_ref());
        bind(&mut fence_in, &dut, DUT::mmu_fence_ref());
        bind(&mut pl2_resp_in, &dut, DUT::mmu_pl2_resp_ref());
        bind(&mut ad_resp_in, &dut, DUT::mmu_pl2_ad_resp_ref());
        sim.declare_external(&d_in);
        sim.declare_external(&fence_in);
        sim.declare_external(&pl2_resp_in);
        sim.declare_external(&ad_resp_in);
        sim.elaborate().expect("elaborate MMUCL");
        MmuHarness {
            sim,
            dut,
            d_resp,
            pl2_req,
            ad_wr,
            d_in,
            fence_in,
            pl2_resp_in,
            ad_resp_in,
            leaf: pte(0x80002, 0x01 | 0x02 | 0x04 | 0x40 | 0x80),
            pl2_answered: 0,
            ad_answered: 0,
        }
    }

    fn pte_for(&self, paddr: u64) -> u64 {
        if paddr >= 0x12000 {
            self.leaf
        } else if paddr >= 0x11000 {
            pte(0x12, 0x01)
        } else {
            pte(0x11, 0x01)
        }
    }

    fn tick(&mut self) {
        let mut pl2_resps = Vec::new();
        {
            let sink = self.pl2_req.borrow();
            while self.pl2_answered < sink.len {
                let r = sink.items[self.pl2_answered];
                pl2_resps.push(MMUPL2Resp { id: r.id, data: self.pte_for(r.paddr), fault: 0 });
                self.pl2_answered += 1;
            }
        }
        let mut ad_resps = Vec::new();
        {
            let sink = self.ad_wr.borrow();
            while self.ad_answered < sink.len {
                let w = sink.items[self.ad_answered];
                ad_resps.push(MMUADResp { id: w.id, success: true, fault: 0 });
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

    fn send_d(&mut self, req: TranslateReq) {
        let di = self.d_in.clone();
        self.sim.tick_with(|| di.call(req));
    }

    fn d_len(&self) -> usize {
        self.d_resp.borrow().len
    }

    fn d_item(&self, i: usize) -> TranslateResult {
        self.d_resp.borrow().items[i]
    }

    fn wait_d(&mut self, n: usize) {
        for _ in 0..300 {
            if self.d_len() >= n {
                return;
            }
            self.tick();
        }
        panic!("timeout waiting for {n} D responses, have {}", self.d_len());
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
    r.tlb_hint = tag as u64;
    r
}

#[test]
fn direct_lane_miss_hit_and_fault() {
    let mut h = MmuHarness::new();
    // Miss: walk answers, l1_hit names the walk as source.
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    h.wait_d(1);
    let r1 = h.d_item(0);
    assert_eq!(r1.tag, 1);
    assert_eq!(r1.tlb_hint, 1);
    assert!(!r1.fault.fault_valid);
    assert!(!r1.l1_hit, "walk answer is not a data TLB hit");
    assert_eq!(r1.memory_type, MEM_TYPE_CACHEABLE);
    assert_eq!(r1.l1_data, 0, "reserved field driven zero");

    // Hit: data TLB answers, offset recomposed.
    h.send_d(d_req(2, 0x1040, MMU_CMD_ST));
    h.wait_d(2);
    let r2 = h.d_item(1);
    assert!(r2.l1_hit);
    assert_eq!(r2.paddr & 0xFFF, 0x40);

    // Fault: invalid leaf faults, no fill, source-accurate l1_hit.
    h.leaf = 0;
    h.send_d(d_req(3, 0x2000, MMU_CMD_LD));
    h.wait_d(3);
    let r3 = h.d_item(2);
    assert!(r3.fault.fault_valid);
    assert!(!r3.l1_hit);
}

#[test]
fn direct_lane_seven_concurrent() {
    let mut h = MmuHarness::new();
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    h.wait_d(1);
    // Seven lanes present in one cycle; seven answers return.
    let di = h.d_in.clone();
    h.sim.tick_with(|| {
        for lane in 0..7usize {
            di.call(d_req(10 + lane, 0x1000 + (lane as u64) * 8, MMU_CMD_LD));
        }
    });
    h.wait_d(8);
    let mut tags: Vec<usize> = (1..8).map(|i| h.d_item(i).tag).collect();
    tags.sort_unstable();
    assert_eq!(tags, vec![10, 11, 12, 13, 14, 15, 16]);
    for i in 1..8 {
        let r = h.d_item(i);
        assert!(r.l1_hit);
        assert_eq!(r.tlb_hint, r.tag as u64, "hint echoed per lane");
        assert_eq!(r.paddr & 0xFFF, ((r.tag - 10) as u64) * 8);
    }
}

#[test]
fn direct_lane_backpressure_no_drop() {
    let mut h = MmuHarness::new();
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    h.wait_d(1);
    // Stall the response side; present 14 hit requests under
    // ready discipline. Every accepted request answers exactly
    // once after the stall clears; none drops, none duplicates.
    h.d_resp.borrow_mut().ready = false;
    let mut next_tag = 20usize;
    let mut accepted = 0usize;
    // Section 4.16: a full response queue lowers ready, so
    // acceptance stalls at the queue depth while the sink
    // stalls; the requester re-presents after the drain.
    for cycle in 0..200 {
        if accepted >= 14 {
            break;
        }
        if cycle == 40 {
            h.d_resp.borrow_mut().ready = true;
        }
        let di = h.d_in.clone();
        let mut got = 0usize;
        h.sim.tick_with(|| {
            while next_tag < 34 && di.rdy() {
                if di.try_call(d_req(next_tag, 0x1000, MMU_CMD_LD)).is_some() {
                    next_tag += 1;
                    got += 1;
                } else {
                    break;
                }
            }
        });
        accepted += got;
        h.tick();
    }
    assert_eq!(accepted, 14, "all requests eventually accepted");
    h.wait_d(15);
    let mut tags: Vec<usize> = (1..15).map(|i| h.d_item(i).tag).collect();
    tags.sort_unstable();
    assert_eq!(tags, (20..34).collect::<Vec<_>>());
}

#[test]
fn direct_lane_replay_after_epoch_kill() {
    let mut h = MmuHarness::new();
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    h.wait_d(1);
    // Pre-fence miss, then fence before it answers: epoch kill,
    // no answer for tag 2.
    h.send_d(d_req(2, 0x2000, MMU_CMD_LD));
    let fi = h.fence_in.clone();
    h.sim.tick_with(|| {
        fi.call(MMUFence {
            form: MMU_FENCE_SFENCE_VMA,
            scope: MMUFenceScope { addr: None, asid: None, vmid: None },
        })
    });
    for _ in 0..40 {
        h.tick();
        if !h.dut.borrow().state_fence_active {
            break;
        }
    }
    for _ in 0..6 {
        h.tick();
    }
    assert_eq!(h.d_len(), 1, "killed request never answers");
    // Replay of the same tag and hint answers exactly once.
    h.send_d(d_req(2, 0x2000, MMU_CMD_LD));
    h.wait_d(2);
    assert_eq!(h.d_item(1).tag, 2);
    assert!(!h.d_item(1).fault.fault_valid);
    for _ in 0..6 {
        h.tick();
    }
    assert_eq!(h.d_len(), 2, "replay answered exactly once");
}

// ---------------------------------------------------------------------
// Parent direct lane queue: backpressure, tracker, result fan-out.
// ---------------------------------------------------------------------

#[cl_component]
struct ParentSink {
    #[state(default = [PARENT_SCALAR_RESP_EMPTY; 8])]
    pub scalar_resps: [ParentScalarRespOut; 8],
    #[state(default = 0)]
    pub scalar_cnt: usize,
    #[state(default = [MB_CREATE_VEC_LOAD_EMPTY; 8])]
    pub vec_resps: [MbCreateVecLoadOut; 8],
    #[state(default = 0)]
    pub vec_cnt: usize,
    #[state(default = [MB_VRF_WRITE_BATCH_EMPTY; 8])]
    pub vrf_writes: [MbVrfWriteBatch; 8],
    #[state(default = 0)]
    pub vrf_cnt: usize,
    #[state(default = [PARENT_VIOLATION_EMPTY; 8])]
    pub violations: [ParentViolationSignal; 8],
    #[state(default = 0)]
    pub viol_cnt: usize,
    #[state(default = [LOAD_PA_REQ_EMPTY; 8])]
    pub load_pa_reqs: [LoadPaReq; 8],
    #[state(default = 0)]
    pub load_pa_cnt: usize,
    #[state(default = [PSQ_DRAIN_PA_REQ_EMPTY; 8])]
    pub store_pa_reqs: [PsqDrainPaReq; 8],
    #[state(default = 0)]
    pub store_pa_cnt: usize,
    #[state(default = [PSQ_ASYNC_FAULT_EMPTY; 8])]
    pub async_faults: [PsqAsyncFaultOut; 8],
    #[state(default = 0)]
    pub afault_cnt: usize,
    #[state(default = [DTLB_TRANSLATE_REQ_EMPTY; 8])]
    pub mmu_reqs: [DtlbTranslateReq; 8],
    #[state(default = 0)]
    pub mmu_cnt: usize,
    #[state(default = true)]
    pub mmu_ready: bool,
    #[pending]
    p_sc: PendingBatch<ParentScalarRespOut, 4>,
    #[pending]
    p_vc: PendingBatch<MbCreateVecLoadOut, 4>,
    #[pending]
    p_vrf: PendingBatch<MbVrfWriteBatch, 4>,
    #[pending]
    p_vio: PendingBatch<ParentViolationSignal, 4>,
    #[pending]
    p_lpa: PendingBatch<LoadPaReq, 4>,
    #[pending]
    p_spa: PendingBatch<PsqDrainPaReq, 4>,
    #[pending]
    p_af: PendingBatch<PsqAsyncFaultOut, 4>,
    #[pending]
    p_mmu: PendingBatch<DtlbTranslateReq, 8>,
}
impl ParentSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ParentSink {
    #[callee]
    pub fn recv_scalar(&mut self, r: ParentScalarRespOut) {
        self.p_sc.push(r);
    }
    #[callee]
    pub fn recv_vec(&mut self, r: MbCreateVecLoadOut) {
        self.p_vc.push(r);
    }
    #[callee]
    pub fn recv_vrf(&mut self, r: MbVrfWriteBatch) {
        self.p_vrf.push(r);
    }
    #[callee]
    pub fn recv_viol(&mut self, r: ParentViolationSignal) {
        self.p_vio.push(r);
    }
    #[callee]
    pub fn recv_load_pa(&mut self, r: LoadPaReq) {
        self.p_lpa.push(r);
    }
    #[callee]
    pub fn recv_store_pa(&mut self, r: PsqDrainPaReq) {
        self.p_spa.push(r);
    }
    #[callee]
    pub fn recv_afault(&mut self, r: PsqAsyncFaultOut) {
        self.p_af.push(r);
    }
    #[callee(rdy = self.mmu_ready)]
    pub fn recv_mmu(&mut self, r: DtlbTranslateReq) {
        self.p_mmu.push(r);
    }
    #[commit]
    pub fn commit_logs(&mut self) {
        for r in self.p_sc.drain() {
            if self.scalar_cnt < 8 {
                self.scalar_resps[self.scalar_cnt] = r;
                self.scalar_cnt += 1;
            }
        }
        for r in self.p_vc.drain() {
            if self.vec_cnt < 8 {
                self.vec_resps[self.vec_cnt] = r;
                self.vec_cnt += 1;
            }
        }
        for r in self.p_vrf.drain() {
            if self.vrf_cnt < 8 {
                self.vrf_writes[self.vrf_cnt] = r;
                self.vrf_cnt += 1;
            }
        }
        for r in self.p_vio.drain() {
            if self.viol_cnt < 8 {
                self.violations[self.viol_cnt] = r;
                self.viol_cnt += 1;
            }
        }
        for r in self.p_lpa.drain() {
            if self.load_pa_cnt < 8 {
                self.load_pa_reqs[self.load_pa_cnt] = r;
                self.load_pa_cnt += 1;
            }
        }
        for r in self.p_spa.drain() {
            if self.store_pa_cnt < 8 {
                self.store_pa_reqs[self.store_pa_cnt] = r;
                self.store_pa_cnt += 1;
            }
        }
        for r in self.p_af.drain() {
            if self.afault_cnt < 8 {
                self.async_faults[self.afault_cnt] = r;
                self.afault_cnt += 1;
            }
        }
        for r in self.p_mmu.drain() {
            if self.mmu_cnt < 8 {
                self.mmu_reqs[self.mmu_cnt] = r;
                self.mmu_cnt += 1;
            }
        }
    }
}

#[test]
fn parent_direct_lane_backpressure_tracker_and_fanout() {
    let mut sim = Sim::new();
    let sub = LsqV2Minimal::build(&mut sim, "lsqv2_b63", 7);
    let sink = sim.add_named("ext_sink", ParentSink::construct());
    {
        let mut p = sub.parent.borrow_mut();
        bind(&mut p.ext_scalar_resp, &sink, ParentSink::recv_scalar_ref());
        bind(&mut p.ext_vec_resp, &sink, ParentSink::recv_vec_ref());
        bind(&mut p.ext_vrf_write, &sink, ParentSink::recv_vrf_ref());
        bind(&mut p.ext_violation, &sink, ParentSink::recv_viol_ref());
        bind(&mut p.ext_dcache_load_pa, &sink, ParentSink::recv_load_pa_ref());
        bind(&mut p.ext_dcache_store_pa, &sink, ParentSink::recv_store_pa_ref());
        bind(&mut p.ext_async_fault, &sink, ParentSink::recv_afault_ref());
        bind(&mut p.ext_dtlb_req, &sink, ParentSink::recv_mmu_ref());
    }
    type ParT = LsqV2ParentCL<24, 32, 16, 8, 1>;
    let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
    let mut ex_ld: Caller<ScalarExecLoadReq, ()> = Caller::unbound();
    let mut mmu_r: Caller<DtlbTranslateResult, ()> = Caller::unbound();
    let mut dc_lr: Caller<LoadPaResp, ()> = Caller::unbound();
    let mut walk_done: Caller<usize, bool> = Caller::unbound();
    bind(&mut ins_ld, &sub.parent, ParT::insert_load_ref());
    bind(&mut ex_ld, &sub.parent, ParT::execute_load_ref());
    bind(&mut mmu_r, &sub.parent, ParT::dtlb_result_ref());
    bind(&mut dc_lr, &sub.parent, ParT::dcache_load_resp_ref());
    bind(&mut walk_done, &sub.parent, ParT::tlb_walk_done_ref());
    let id_il = sim.declare_external(&ins_ld);
    let id_el = sim.declare_external(&ex_ld);
    let id_mr = sim.declare_external(&mmu_r);
    let id_dl = sim.declare_external(&dc_lr);
    let id_wd = sim.declare_external(&walk_done);
    sim.elaborate().expect("elaborate LsqV2Minimal");

    // Data TLB side not ready: the dedicated lane holds in
    // s0 and is not presented; no parent queue, nothing drops
    // (DEV2-S5).
    sink.borrow_mut().mmu_ready = false;
    let mut ld_idx = 0u32;
    let mut ld_pos = 0u64;
    sim.tick_parts(&mut [(id_il, &mut || {
        let r = ins_ld.call(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(1),
            pc: 0x8000_0000,
            rob_idx: 1,
            sre_id: 1,
            mem_size: 4,
            dest_phys_reg: 10,
            ..ParentInsertLoadReq::default()
        });
        assert!(r.accepted);
        ld_idx = r.lq_idx;
        ld_pos = r.lq_pos;
    })]);
    sim.tick_parts(&mut [(id_el, &mut || {
        ex_ld.call(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 1,
            sre_id: 1,
            pc: 0x8000_0000,
            lq_idx: ld_idx,
            lq_pos: ld_pos,
            sq_snap: 0,
            vaddr: 0x1000,
            size: 4,
            dest_phys_reg: 10,
            ..SCALAR_EXEC_LOAD_EMPTY
        })
    })]);
    for _ in 0..6 {
        sim.tick();
    }
    assert_eq!(sink.borrow().mmu_cnt, 0, "not presented while not ready");
    let mut done = true;
    sim.tick_parts(&mut [(id_wd, &mut || done = walk_done.call(0))]);
    assert!(done, "unpresented lane request is not yet tracked");

    // Ready: the held lane request presents exactly once.
    sink.borrow_mut().mmu_ready = true;
    for _ in 0..10 {
        if sink.borrow().mmu_cnt > 0 {
            break;
        }
        sim.tick();
    }
    assert_eq!(sink.borrow().mmu_cnt, 1);
    let req = sink.borrow().mmu_reqs[0];
    assert_eq!(req.vaddr, 0x1000);
    assert!(!req.is_sq);

    // Answer on the direct result port; tracker drains and the
    // load proceeds to its PA request.
    sim.tick_parts(&mut [(id_mr, &mut || {
        mmu_r.call(DtlbTranslateResult {
                    nack: false,
            tag: req.tag,
            paddr: 0x8000_1000,
            fault: FAULT_NONE,
            l1_hit: true,
            l1_data: 0,
            memory_type: MEM_TYPE_CACHEABLE,
            tlb_hint: req.tlb_hint,
            is_sq: req.is_sq,
        })
    })]);
    let mut pa_answered = false;
    for _ in 0..20 {
        if !pa_answered && sink.borrow().load_pa_cnt > 0 {
            let preq = sink.borrow().load_pa_reqs[0];
            assert_eq!(preq.memory_type, MEM_TYPE_CACHEABLE);
            let mut beat = CFLOW_BEAT_EMPTY;
            beat.data[0] = 0x44;
            beat.data[1] = 0x33;
            beat.data[2] = 0x22;
            beat.data[3] = 0x11;
            sim.tick_parts(&mut [(id_dl, &mut || {
                dc_lr.call(LoadPaResp {
                    valid: true,
                    idx: preq.idx,
                    is_frag1: false,
                    beat,
                    fault: 0,
                    cflow_hint: preq.cflow_hint,
                    exok: false,
                })
            })]);
            pa_answered = true;
        } else {
            sim.tick();
        }
        if sink.borrow().scalar_cnt > 0 {
            break;
        }
    }
    assert!(pa_answered, "result fan-out reached the load lane");
    assert!(sink.borrow().scalar_cnt > 0, "load completed");
    sim.tick_parts(&mut [(id_wd, &mut || done = walk_done.call(0))]);
    assert!(done, "tracker empty after the result");
}

// ---------------------------------------------------------------------
// Standalone ITLB: privilege/U/bare before hit, superpage dedup,
// duplicate miss coalescing, memory handshake.
// ---------------------------------------------------------------------

#[cl_component]
struct ItlbRespSink {
    #[state(default = [ITLB_RESP_EMPTY; 32])]
    pub items: [ITLBResp; 32],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<ITLBResp, 32>,
}
impl ItlbRespSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ItlbRespSink {
    #[callee]
    pub fn recv(&mut self, resp: ITLBResp) {
        self.q.push(resp);
    }
    #[commit]
    pub fn commit(&mut self) {
        for resp in self.q.drain() {
            if self.len < 32 {
                self.items[self.len] = resp;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct ItlbMem {
    #[state(default = [0; 64])]
    pub addrs: [u64; 64],
    #[state(default = [0; 64])]
    pub vals: [u64; 64],
    #[state(default = 0)]
    pub count: usize,
    #[state(default = 0)]
    pub read_count: usize,
    #[state(default = 0)]
    pub resp_delay: usize,
    #[state(default = false)]
    resp_valid: bool,
    #[state(default = 0)]
    resp_data: u64,
    #[state(default = 0)]
    resp_wait: usize,
    #[pending]
    pub reads_pending: PendingBatch<u64, 16>,
    #[pending]
    next_resp_sent: Pending<()>,
    #[caller]
    pub resp_out: Caller<ItlbMemResp, ()>,
}
impl ItlbMem {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ItlbMem {
    #[callee]
    pub fn mem_req(&mut self, req: ItlbMemReq) {
        self.reads_pending.push(req.paddr);
    }
    #[once]
    pub fn up_resp(&mut self) {
        if self.resp_valid && self.resp_wait == 0 {
            let resp = ItlbMemResp { data: self.resp_data, fault: 0 };
            if self.resp_out.try_call(resp).is_some() {
                self.next_resp_sent.set(());
            }
        }
    }
    #[commit]
    pub fn commit(&mut self) {
        if self.next_resp_sent.try_consume().is_some() {
            self.resp_valid = false;
        }
        if self.resp_wait > 0 {
            self.resp_wait -= 1;
        }
        for paddr in self.reads_pending.drain() {
            self.read_count += 1;
            let mut data = 0;
            let mut i = 0;
            while i < self.count {
                if self.addrs[i] == paddr {
                    data = self.vals[i];
                }
                i += 1;
            }
            self.resp_data = data;
            self.resp_valid = true;
            self.resp_wait = self.resp_delay;
        }
    }
}

struct ItlbHarness {
    sim: Sim,
    sink: ratchet::CompHandle<ItlbRespSink>,
    mem: ratchet::CompHandle<ItlbMem>,
    req_in: Caller<ITLBReq, ()>,
}

impl ItlbHarness {
    fn new() -> Self {
        let mut sim = Sim::new();
        let dut = sim.add_named("itlb", ITLBCL::<16, 8, 8, 4>::construct());
        let sink = sim.add_named("resp_sink", ItlbRespSink::construct());
        let mem = sim.add_named("mem", ItlbMem::construct());
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.itlb_resp, &sink, ItlbRespSink::recv_ref());
            bind(&mut d.itlb_mem_req, &mem, ItlbMem::mem_req_ref());
        }
        {
            let mut m = mem.borrow_mut();
            bind(&mut m.resp_out, &dut, ITLBCL::<16, 8, 8, 4>::itlb_mem_resp_ref());
        }
        let mut req_in = Caller::unbound();
        bind(&mut req_in, &dut, ITLBCL::<16, 8, 8, 4>::itlb_req_ref());
        sim.declare_external(&req_in);
        sim.elaborate().expect("elaborate ITLBCL");
        ItlbHarness { sim, sink, mem, req_in }
    }

    fn write_mem(&mut self, paddr: u64, val: u64) {
        let mut m = self.mem.borrow_mut();
        let idx = m.count;
        m.addrs[idx] = paddr;
        m.vals[idx] = val;
        m.count += 1;
    }

    fn map_page(&mut self, vaddr: u64, leaf_ppn: u64, flags: u64) {
        let (root, l1, l0) = (0x10000u64, 0x11000, 0x12000);
        self.write_mem(root + ((vaddr >> 30) & 0x1FF) * 8, pte(l1 >> 12, PTE_V));
        self.write_mem(l1 + ((vaddr >> 21) & 0x1FF) * 8, pte(l0 >> 12, PTE_V));
        self.write_mem(l0 + ((vaddr >> 12) & 0x1FF) * 8, pte(leaf_ppn, flags));
    }

    fn translate(&mut self, req: ITLBReq) -> ITLBResp {
        let before = self.sink.borrow().len;
        let r = self.req_in.clone();
        self.sim.tick_with(|| r.call(req));
        for _ in 0..80 {
            if self.sink.borrow().len > before {
                return self.sink.borrow().items[before];
            }
            self.sim.tick();
        }
        panic!("ITLB translate timed out for txn_id={}", req.txn_id);
    }
}

fn itlb_req(txn_id: u16, vaddr: u64, priv_: u8, satp: u64) -> ITLBReq {
    let mut r = ITLB_REQ_EMPTY;
    r.valid = true;
    r.txn_id = txn_id;
    r.vaddr = vaddr;
    r.cur_priv = priv_;
    r.satp = satp;
    r
}

#[test]
fn standalone_itlb_privilege_u_and_bare_before_hit() {
    let mut h = ItlbHarness::new();
    let satp = (8u64 << 60) | 0x10;
    let vaddr = (0x40000u64 << 12) | 0xABC;
    h.map_page(vaddr, 0x800, PTE_V | PTE_R | PTE_X | PTE_A);
    let r1 = h.translate(itlb_req(1, vaddr, 1, satp));
    assert_eq!(r1.paddr, (0x800u64 << 12) | 0xABC);
    // Bare and M-mode identity-translate past the cached entry.
    let r2 = h.translate(itlb_req(2, vaddr, 1, 0));
    assert_eq!(r2.paddr, vaddr);
    assert_eq!(r2.perm, ITLB_PERM_FULL);
    let r3 = h.translate(itlb_req(3, vaddr, 3, satp));
    assert_eq!(r3.paddr, vaddr);
    // U fetch to the cached supervisor page faults, no walk.
    let reads = h.mem.borrow().read_count;
    let r4 = h.translate(itlb_req(4, vaddr, 0, satp));
    assert_eq!(r4.fault, ITLB_FAULT_INSTR_PAGE_FAULT);
    assert_eq!(h.mem.borrow().read_count, reads);
    // S fetch to a cached user page faults, no walk.
    let uaddr = (0x41000u64 << 12) | 0x123;
    h.map_page(uaddr, 0x900, PTE_V | PTE_R | PTE_X | PTE_A | PTE_U);
    let r5 = h.translate(itlb_req(5, uaddr, 0, satp));
    assert_eq!(r5.paddr, (0x900u64 << 12) | 0x123);
    let reads = h.mem.borrow().read_count;
    let r6 = h.translate(itlb_req(6, uaddr, 1, satp));
    assert_eq!(r6.fault, ITLB_FAULT_INSTR_PAGE_FAULT);
    assert_eq!(h.mem.borrow().read_count, reads);
}

#[test]
fn standalone_itlb_superpage_dedup_and_duplicate_coalesce() {
    let mut h = ItlbHarness::new();
    let satp = (8u64 << 60) | 0x10;
    // 2 MiB leaf at vpn1=5; a second subpage hits the native
    // entry with no new walk.
    h.write_mem(0x10000, pte(0x11, PTE_V));
    h.write_mem(0x11000 + 5 * 8, pte(0x800, PTE_V | PTE_R | PTE_X | PTE_A));
    let va1 = (5u64 << 21) | (7 << 12) | 0x123;
    let r1 = h.translate(itlb_req(1, va1, 1, satp));
    assert_eq!(r1.paddr, (0x807u64 << 12) | 0x123);
    assert_eq!(h.mem.borrow().read_count, 2);
    let va2 = (5u64 << 21) | (9 << 12) | 0x456;
    let r2 = h.translate(itlb_req(2, va2, 1, satp));
    assert_eq!(r2.paddr, (0x809u64 << 12) | 0x456);
    assert_eq!(h.mem.borrow().read_count, 2, "superpage dedup: no second walk");

    // Duplicate miss while the walk is pending coalesces: one
    // walk, both waiters answered with their own offsets.
    h.mem.borrow_mut().resp_delay = 3;
    let dup_va = (0x42000u64 << 12) | 0x111;
    h.map_page(dup_va, 0xA00, PTE_V | PTE_R | PTE_X | PTE_A);
    let before = h.sink.borrow().len;
    let reads_before = h.mem.borrow().read_count;
    let r = h.req_in.clone();
    h.sim.tick_with(|| r.call(itlb_req(3, dup_va, 1, satp)));
    // Present the duplicate under ready discipline: it queues
    // behind the pending walk, never overwriting the first.
    let mut presented = false;
    for _ in 0..40 {
        if presented {
            break;
        }
        h.sim.tick_with(|| {
            if r.rdy() && r.try_call(itlb_req(4, dup_va + 0x222, 1, satp)).is_some() {
                presented = true;
            }
        });
    }
    assert!(presented);
    for _ in 0..120 {
        if h.sink.borrow().len >= before + 2 {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(h.sink.borrow().len, before + 2);
    let a = h.sink.borrow().items[before];
    let b = h.sink.borrow().items[before + 1];
    let (first, second) = if a.txn_id == 3 { (a, b) } else { (b, a) };
    assert_eq!(first.paddr, (0xA00u64 << 12) | 0x111);
    assert_eq!(second.paddr, (0xA00u64 << 12) | 0x333);
    assert_eq!(
        h.mem.borrow().read_count - reads_before,
        3,
        "duplicate miss coalesced into one walk"
    );
}

// ---------------------------------------------------------------------
// Spec-alignment slice class (i) item 4, 2026-12-31: paired
// retry presentation cap (MMU spec section 3.8). Three of the
// seven data lanes are reserved for paired presentation; work
// that a fence epoch-kills re-presents under the new kill
// generation inside that reservation, never across all lanes.
// ---------------------------------------------------------------------

#[cl_component]
struct LaneCtxSource {
    #[state(default = VM_CONTEXT_M_BARE)]
    pub ctx: VMContext,
}
impl LaneCtxSource {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl LaneCtxSource {
    #[callee]
    pub fn read_vm_context(&self, _tid: usize) -> VMContext {
        self.ctx
    }
    #[callee]
    pub fn epoch_read(&self, _tid: usize) -> u64 {
        0
    }
}

#[cl_component]
struct LaneCountSink {
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    q: PendingBatch<TranslateReq, 16>,
}
impl LaneCountSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl LaneCountSink {
    #[callee]
    pub fn recv(&mut self, msg: TranslateReq) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.q.drain() {
            self.len += 1;
        }
    }
}

#[cl_component]
struct LaneRespSink {
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    q: PendingBatch<DirectDtlbResp, 16>,
}
impl LaneRespSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl LaneRespSink {
    #[callee]
    pub fn recv(&mut self, msg: DirectDtlbResp) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.q.drain() {
            self.len += 1;
        }
    }
}

#[cl_component]
struct LaneFenceSink {
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    q: PendingBatch<MMUFence, 4>,
}
impl LaneFenceSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl LaneFenceSink {
    #[callee]
    pub fn recv(&mut self, msg: MMUFence) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.q.drain() {
            self.len += 1;
        }
    }
}

#[cl_component]
struct LaneTidSink {
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    q: PendingBatch<usize, 4>,
}
impl LaneTidSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl LaneTidSink {
    #[callee]
    pub fn recv(&mut self, msg: usize) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.q.drain() {
            self.len += 1;
        }
    }
}

#[test]
fn paired_retry_representation_capped_at_reserved_lanes() {
    let mut sim = Sim::new();
    let lane = sim.add_named("direct_lane", DirectDtlbLaneCL::<1>::construct());
    let ctx = sim.add_named("ctx", LaneCtxSource::construct());
    let mmu_sink = sim.add_named("mmu_sink", LaneCountSink::construct());
    let resp_sink = sim.add_named("resp_sink", LaneRespSink::construct());
    let legacy_sink = sim.add_named("legacy_sink", DRespSink::construct());
    let fence_sink = sim.add_named("fence_sink", LaneFenceSink::construct());
    let tlbi_sink = sim.add_named("tlbi_sink", LaneTidSink::construct());
    // Translated context: fence epoch-kill applies, so each
    // presented slot re-presents after the fence notice.
    ctx.borrow_mut().ctx = VMContext {
        cur_priv: 1,
        satp: (8u64 << 60) | 0x10,
        hade_m: true,
        ..VM_CONTEXT_M_BARE
    };
    {
        let mut l = lane.borrow_mut();
        bind(&mut l.csr_vm_read, &ctx, LaneCtxSource::read_vm_context_ref());
        bind(&mut l.epoch_read, &ctx, LaneCtxSource::epoch_read_ref());
        bind(&mut l.mmu_translate_req, &mmu_sink, LaneCountSink::recv_ref());
        bind(&mut l.parent_direct_resp, &resp_sink, LaneRespSink::recv_ref());
        bind(&mut l.legacy_result_out, &legacy_sink, DRespSink::recv_ref());
        bind(&mut l.mmu_fence_out, &fence_sink, LaneFenceSink::recv_ref());
        bind(&mut l.mmu_tlbi_out, &tlbi_sink, LaneTidSink::recv_ref());
    }
    let mut direct_in: Caller<DirectDtlbReq, ()> = Caller::unbound();
    let mut fence_in: Caller<MMUFence, ()> = Caller::unbound();
    bind(&mut direct_in, &lane, DirectDtlbLaneCL::<1>::direct_req_in_ref());
    bind(&mut fence_in, &lane, DirectDtlbLaneCL::<1>::fence_in_ref());
    sim.declare_external(&direct_in);
    sim.declare_external(&fence_in);
    sim.elaborate().expect("elaborate direct lane");

    // Fill each tracker slot: three acceptances in one cycle,
    // four cycles, no result ever answers.
    let mut cflow = 0usize;
    while cflow < DIRECT_LANE_SLOTS {
        let di = direct_in.clone();
        let base = cflow;
        sim.tick_with(|| {
            for lane_i in 0..DIRECT_RESERVED_LANES {
                let req = DirectDtlbReq {
                    lane: lane_i,
                    tid: 0,
                    idx: base + lane_i,
                    is_frag1: false,
                    cflow_hint: base + lane_i,
                    vaddr: 0x1000 + ((base + lane_i) as u64) * 0x1000,
                    size: 8,
                    force_virt: false,
                    load_execute: false,
                };
                assert!(di.try_call(req).is_some(), "direct req refused");
            }
        });
        cflow += DIRECT_RESERVED_LANES;
    }
    sim.tick();
    assert_eq!(
        mmu_sink.borrow().len,
        DIRECT_LANE_SLOTS,
        "each slot presented once"
    );
    // Fence notice: each live slot epoch-kills and must
    // re-present, at most the reserved lane count in one cycle.
    let fi = fence_in.clone();
    sim.tick_with(|| {
        fi.call(MMUFence {
            form: MMU_FENCE_SFENCE_VMA,
            scope: MMUFenceScope {
                addr: None,
                asid: None,
                vmid: None,
            },
        })
    });
    let mut represented = 0usize;
    for _ in 0..DIRECT_LANE_SLOTS {
        let before = mmu_sink.borrow().len;
        sim.tick();
        let delta = mmu_sink.borrow().len - before;
        assert!(
            delta <= DIRECT_RESERVED_LANES,
            "retry presentation {delta} exceeds the reserved lanes"
        );
        represented += delta;
        if represented >= DIRECT_LANE_SLOTS {
            break;
        }
    }
    assert_eq!(
        represented, DIRECT_LANE_SLOTS,
        "each killed slot re-presents exactly once"
    );
}
