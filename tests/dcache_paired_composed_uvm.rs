//! Composed paired VIPT enable verification (L1D-1 / B3):
//! the Parent direct DTLB request no longer binds a never-ready
//! sink. `DirectDtlbLaneCL` merges it with the legacy bridge
//! translation stream in front of the real MMU, with per-thread
//! CSR context, reserved load lanes and a disjoint direct tag
//! space; `O3Cpu` binds the whole path.
//!
//! UVM-style: a scoreboard checks every direct outcome exactly
//! once by `(tid, cflow_hint)`, coverage bins close over hit,
//! fast-miss, late, fault, refusal, legacy-demux and
//! fence/TLBI epoch-kill re-presentation, and the
//! composed CPU test proves prologue + continuation fire with
//! hit data/status accounting in the full design.

use nova::cl::bac_v2::BACV2;
use nova::cl::direct_dtlb_lane::{
    DirectDtlbLaneCL, DIRECT_LANE_SLOTS, DIRECT_TAG_BIT, LEGACY_DTLB_INFLIGHT_CAP,
};
use nova::cl::mmu::MMUCL;
use nova::cl::o3_cpu::O3Cpu;
use nova::cl::tlbi_controller::TidSinkCL;
use nova::cl::types::{
    DirectDtlbReq, DirectDtlbResp, ITLBResp, MMUADResp, MMUADWrite, MMUFence, MMUFenceScope,
    MMUPL2Req, MMUPL2Resp,
    TranslateReq, TranslateResult, VMContext, DIRECT_DTLB_FAST_MISS, DIRECT_DTLB_FAULT,
    DIRECT_DTLB_HIT, MMU_CMD_LD, MMU_CMD_ST, TRANSLATE_REQ_EMPTY,
    TRANSLATE_RESULT_EMPTY, VM_CONTEXT_M_BARE, MMU_FENCE_SFENCE_VMA, REG_CLASS_INT,
};
use nova::tb::chi_home::{bind_chi_home, ChiHomeMemCL};
use ratchet::{bind, cl_component, cl_impl, Caller, ClTrace, Next, PendingBatch, Sim};

// ------------------------------------------------------------- TB blocks

/// CSR/epoch context source: the same two reads the composed
/// lane binds in `O3Cpu` (CSR `read_vm_context` port and LSQ
/// core-bridge epoch), here programmable per thread.
#[cl_component]
struct CtxSource {
    #[state(default = [VM_CONTEXT_M_BARE; 2])]
    pub ctx: [VMContext; 2],
    #[state(default = [7u64, 9])]
    pub epoch: [u64; 2],
}
impl CtxSource {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl CtxSource {
    #[callee]
    pub fn read_vm_context(&self, tid: usize) -> VMContext {
        self.ctx[tid]
    }
    #[callee]
    pub fn epoch_read(&self, tid: usize) -> u64 {
        self.epoch[tid]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct RespLog {
    cycle: usize,
    resp: DirectDtlbResp,
}
const RESP_LOG_EMPTY: RespLog = RespLog {
    cycle: 0,
    resp: DirectDtlbResp {
        lane: 0,
        tid: 0,
        idx: 0,
        is_frag1: false,
        cflow_hint: 0,
        outcome: 0,
        paddr: 0,
        memory_type: 0,
        fault: nova::cl::types::FAULT_NONE,
    },
};

#[cl_component]
struct DirectRespSink {
    #[state(default = [RESP_LOG_EMPTY; 64])]
    pub items: [RespLog; 64],
    #[state(default = 0)]
    pub len: usize,
    #[state(default = 0)]
    cycle: usize,
    #[pending]
    q: PendingBatch<DirectDtlbResp, 16>,
}
impl DirectRespSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl DirectRespSink {
    #[callee]
    pub fn recv(&mut self, resp: DirectDtlbResp) {
        self.q.push(resp);
    }
    #[commit]
    pub fn commit(&mut self) {
        for resp in self.q.drain() {
            if self.len < 64 {
                self.items[self.len] = RespLog {
                    cycle: self.cycle,
                    resp,
                };
                self.len += 1;
            }
        }
        self.cycle += 1;
    }
}

#[cl_component]
struct LegacyRespSink {
    #[state(default = [TRANSLATE_RESULT_EMPTY; 64])]
    pub items: [TranslateResult; 64],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    q: PendingBatch<TranslateResult, 16>,
}
impl LegacyRespSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl LegacyRespSink {
    #[callee]
    pub fn recv(&mut self, resp: TranslateResult) {
        self.q.push(resp);
    }
    #[commit]
    pub fn commit(&mut self) {
        for resp in self.q.drain() {
            if self.len < 64 {
                self.items[self.len] = resp;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct ItlbSink {
    #[pending]
    q: PendingBatch<ITLBResp, 4>,
}
impl ItlbSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ItlbSink {
    #[callee]
    pub fn recv(&mut self, resp: ITLBResp) {
        self.q.push(resp);
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.q.drain() {}
    }
}

/// Page-table memory behind the MMU walker service port.
/// Root table at 0x1_0000 (satp PPN 0x10), one L1 table at
/// 0x1_1000; L1 entry `i >= 1` is a 2 MiB leaf to physical
/// `0x8000_0000 + (i - 1) * 2 MiB`, entry 100 is invalid.
/// `stall` holds walker responses so tracker capacity and
/// joint refusal can be exercised deterministically.
#[cl_component]
struct PteMem {
    #[state(default = false)]
    pub stall: bool,
    #[state(default = [MMUPL2Resp { id: 0, data: 0, fault: 0 }; 32])]
    staged: [MMUPL2Resp; 32],
    #[state(default = 0)]
    staged_len: usize,
    #[next]
    staged_next: Next<[MMUPL2Resp; 32]>,
    #[next]
    staged_len_next: Next<usize>,
    #[state(default = [MMUADResp { id: 0, success: false, fault: 0 }; 16])]
    ad_staged: [MMUADResp; 16],
    #[state(default = 0)]
    ad_len: usize,
    #[next]
    ad_next: Next<[MMUADResp; 16]>,
    #[next]
    ad_len_next: Next<usize>,
    #[pending]
    q_req: PendingBatch<MMUPL2Req, 8>,
    #[pending]
    q_ad: PendingBatch<MMUADWrite, 8>,
    #[caller]
    pub out_resp: Caller<MMUPL2Resp, ()>,
    #[caller]
    pub out_ad: Caller<MMUADResp, ()>,
}
impl PteMem {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl PteMem {
    #[callee]
    pub fn recv_req(&mut self, req: MMUPL2Req) {
        self.q_req.push(req);
    }
    #[callee]
    pub fn recv_ad(&mut self, req: MMUADWrite) {
        self.q_ad.push(req);
    }
    #[once]
    pub fn up_emit(&mut self) {
        let mut staged = self.staged;
        let mut len = self.staged_len;
        if !self.stall {
            let mut i = 0usize;
            while i < len {
                if self.out_resp.try_call(staged[i]).is_some() {
                    staged[i] = staged[len - 1];
                    len -= 1;
                } else {
                    i += 1;
                }
            }
        }
        self.staged_next.set(staged);
        self.staged_len_next.set(len);
        let mut ad = self.ad_staged;
        let mut ad_len = self.ad_len;
        let mut i = 0usize;
        while i < ad_len {
            if self.out_ad.try_call(ad[i]).is_some() {
                ad[i] = ad[ad_len - 1];
                ad_len -= 1;
            } else {
                i += 1;
            }
        }
        self.ad_next.set(ad);
        self.ad_len_next.set(ad_len);
    }
    #[commit]
    pub fn commit(&mut self) {
        for req in self.q_req.drain() {
            let data = if req.paddr >= 0x1_1000 && req.paddr < 0x1_2000 {
                let idx = ((req.paddr - 0x1_1000) / 8) as u64;
                if idx == 0 || idx == 100 {
                    0
                } else {
                    // 2 MiB leaf: PPN for 0x8000_0000 + (idx-1)*2MiB,
                    // V|R|W|A|D.
                    let ppn = 0x8_0000 + (idx - 1) * 0x200;
                    (ppn << 10) | 0xC7
                }
            } else if req.paddr >= 0x1_0000 && req.paddr < 0x1_1000 {
                let idx = (req.paddr - 0x1_0000) / 8;
                if idx == 0 {
                    (0x11u64 << 10) | 0x01
                } else {
                    0
                }
            } else {
                0
            };
            if self.staged_len < 32 {
                self.staged[self.staged_len] = MMUPL2Resp {
                    id: req.id,
                    data,
                    fault: 0,
                };
                self.staged_len += 1;
            }
        }
        for req in self.q_ad.drain() {
            if self.ad_len < 16 {
                self.ad_staged[self.ad_len] = MMUADResp {
                    id: req.id,
                    success: true,
                    fault: 0,
                };
                self.ad_len += 1;
            }
        }
    }
}

// ------------------------------------------------------------- harness

type MmuT = MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7, 1, 2, 1>;

struct Harness {
    sim: Sim,
    lane: ratchet::CompHandle<DirectDtlbLaneCL<2>>,
    ctx: ratchet::CompHandle<CtxSource>,
    pte: ratchet::CompHandle<PteMem>,
    direct_sink: ratchet::CompHandle<DirectRespSink>,
    legacy_sink: ratchet::CompHandle<LegacyRespSink>,
    direct_in: Caller<DirectDtlbReq, ()>,
    legacy_in: Caller<TranslateReq, ()>,
    fence_in: Caller<MMUFence, ()>,
    tlbi_in: Caller<usize, ()>,
    cycle: usize,
    cov_hit: usize,
    cov_fast_miss: usize,
    cov_late: usize,
    cov_fault: usize,
    cov_refusal: usize,
    cov_legacy: usize,
    cov_epoch: usize,
}

impl Harness {
    fn build() -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(7);
        let lane = sim.add_named("direct_lane", DirectDtlbLaneCL::<2>::construct());
        let mmu = sim.add_named("mmu", MmuT::construct());
        let ctx = sim.add_named("ctx", CtxSource::construct());
        let pte = sim.add_named("pte", PteMem::construct());
        let direct_sink = sim.add_named("direct_sink", DirectRespSink::construct());
        let legacy_sink = sim.add_named("legacy_sink", LegacyRespSink::construct());
        let itlb_sink = sim.add_named("itlb_sink", ItlbSink::construct());
        let tlbi_sink = sim.add_named("tlbi_sink", TidSinkCL::construct());
        {
            let mut l = lane.borrow_mut();
            bind(&mut l.csr_vm_read, &ctx, CtxSource::read_vm_context_ref());
            bind(&mut l.epoch_read, &ctx, CtxSource::epoch_read_ref());
            bind(&mut l.mmu_translate_req, &mmu, MmuT::translate_req_ref());
            bind(&mut l.parent_direct_resp, &direct_sink, DirectRespSink::recv_ref());
            bind(&mut l.legacy_result_out, &legacy_sink, LegacyRespSink::recv_ref());
            bind(&mut l.mmu_fence_out, &mmu, MmuT::mmu_fence_ref());
            bind(&mut l.mmu_tlbi_out, &mmu, MmuT::mmu_tlbi_inv_ref());
        }
        {
            let mut m = mmu.borrow_mut();
            bind(&mut m.translate_result, &lane, DirectDtlbLaneCL::<2>::result_in_ref());
            bind(&mut m.itlb_resp, &itlb_sink, ItlbSink::recv_ref());
            bind(&mut m.itlb_resp2, &itlb_sink, ItlbSink::recv_ref());
            bind(&mut m.mmu_pl2_req, &pte, PteMem::recv_req_ref());
            bind(&mut m.mmu_pl2_ad_write, &pte, PteMem::recv_ad_ref());
            bind(&mut m.mmu_tlbi_sweep_done, &tlbi_sink, TidSinkCL::recv_ref());
        }
        {
            let mut p = pte.borrow_mut();
            bind(&mut p.out_resp, &mmu, MmuT::mmu_pl2_resp_ref());
            bind(&mut p.out_ad, &mmu, MmuT::mmu_pl2_ad_resp_ref());
        }
        let mut direct_in: Caller<DirectDtlbReq, ()> = Caller::unbound();
        let mut legacy_in: Caller<TranslateReq, ()> = Caller::unbound();
        let mut fence_in: Caller<MMUFence, ()> = Caller::unbound();
        let mut tlbi_in: Caller<usize, ()> = Caller::unbound();
        bind(&mut direct_in, &lane, DirectDtlbLaneCL::<2>::direct_req_in_ref());
        bind(&mut legacy_in, &lane, DirectDtlbLaneCL::<2>::legacy_req_in_ref());
        bind(&mut fence_in, &lane, DirectDtlbLaneCL::<2>::fence_in_ref());
        bind(&mut tlbi_in, &lane, DirectDtlbLaneCL::<2>::tlbi_in_ref());
        sim.declare_external(&direct_in);
        sim.declare_external(&legacy_in);
        sim.declare_external(&fence_in);
        sim.declare_external(&tlbi_in);
        sim.elaborate().expect("elaborate direct lane + MMU");
        Harness {
            sim,
            lane,
            ctx,
            pte,
            direct_sink,
            legacy_sink,
            direct_in,
            legacy_in,
            fence_in,
            tlbi_in,
            cycle: 0,
            cov_hit: 0,
            cov_fast_miss: 0,
            cov_late: 0,
            cov_fault: 0,
            cov_refusal: 0,
            cov_legacy: 0,
            cov_epoch: 0,
        }
    }

    fn tick(&mut self) {
        self.sim.tick();
        self.cycle += 1;
        assert!(
            self.lane.borrow().state_legacy_inflight <= LEGACY_DTLB_INFLIGHT_CAP,
            "legacy in-flight exceeds the reserved-lane cap"
        );
    }
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.tick();
        }
    }
    /// Send direct requests in one cycle; returns the cycle.
    fn send_direct(&mut self, reqs: &[DirectDtlbReq]) -> usize {
        let at = self.cycle;
        let di = self.direct_in.clone();
        let reqs = reqs.to_vec();
        self.sim.tick_with(|| {
            for r in &reqs {
                assert!(di.try_call(*r).is_some(), "direct req refused: {r:?}");
            }
        });
        self.cycle += 1;
        at
    }
    fn direct_len(&self) -> usize {
        self.direct_sink.borrow().len
    }
    fn wait_direct(&mut self, n: usize) {
        for _ in 0..400 {
            if self.direct_len() >= n {
                return;
            }
            self.tick();
        }
        panic!("timeout waiting for {n} direct resps, have {}", self.direct_len());
    }
    fn resps_for(&self, tid: usize, cflow: usize) -> Vec<RespLog> {
        let sink = self.direct_sink.borrow();
        sink.items[..sink.len]
            .iter()
            .copied()
            .filter(|l| l.resp.tid == tid && l.resp.cflow_hint == cflow)
            .collect()
    }
}

fn dreq(lane: usize, tid: usize, cflow: usize, vaddr: u64) -> DirectDtlbReq {
    DirectDtlbReq {
        lane,
        tid,
        idx: cflow,
        is_frag1: false,
        cflow_hint: cflow,
        vaddr,
        size: 8,
        force_virt: false,
        load_execute: false,
    }
}

#[test]
fn direct_lane_composed_mmu_hit_fastmiss_late_fault_refusal() {
    let mut h = Harness::build();
    // tid 1: S-mode Sv39, root PPN 0x10. tid 0 stays M bare.
    h.ctx.borrow_mut().ctx[1] = VMContext {
        cur_priv: 1,
        satp: (8u64 << 60) | 0x10,
        hade_m: true,
        ..VM_CONTEXT_M_BARE
    };
    h.ticks(2);

    // 1. Bare identity hit answers at C1 exactly once.
    let at = h.send_direct(&[dreq(0, 0, 10, 0x2000)]);
    h.wait_direct(1);
    let r = h.resps_for(0, 10);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].resp.outcome, DIRECT_DTLB_HIT);
    assert_eq!(r[0].resp.paddr, 0x2000);
    assert_eq!(r[0].cycle, at + 2, "hit at C1 after external intake");
    h.cov_hit += 1;

    // 2. Translated walk: FastMiss at C1 (pa_valid=0 form),
    // late final hit with the mapped physical address. The
    // mapped result also proves the CSR context rode the
    // request: a fabricated bare context would identity-map.
    let at = h.send_direct(&[dreq(1, 1, 11, 0x20_0000)]);
    h.wait_direct(2);
    let r = h.resps_for(1, 11);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].resp.outcome, DIRECT_DTLB_FAST_MISS);
    assert_eq!(r[0].resp.paddr, 0);
    assert_eq!(r[0].cycle, at + 2, "fast miss at C1 deadline after external intake");
    h.cov_fast_miss += 1;
    h.wait_direct(3);
    let r = h.resps_for(1, 11);
    assert_eq!(r.len(), 2, "exactly fast-miss + late final");
    assert_eq!(r[1].resp.outcome, DIRECT_DTLB_HIT);
    assert_eq!(r[1].resp.paddr, 0x8000_0000);
    assert!(r[1].cycle > at + 2, "late result after the deadline");
    h.cov_late += 1;

    // 3. Same page again: DTLB hit at C1, no fast miss.
    let at = h.send_direct(&[dreq(1, 1, 12, 0x20_0008)]);
    h.wait_direct(4);
    let r = h.resps_for(1, 12);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].resp.outcome, DIRECT_DTLB_HIT);
    assert_eq!(r[0].resp.paddr, 0x8000_0008);
    assert_eq!(r[0].cycle, at + 2);
    h.cov_hit += 1;

    // 4. Invalid leaf: fast miss, then late fault, once each.
    h.send_direct(&[dreq(1, 1, 13, 100 * 0x20_0000)]);
    h.wait_direct(6);
    let r = h.resps_for(1, 13);
    assert_eq!(r.len(), 2);
    assert_eq!(r[0].resp.outcome, DIRECT_DTLB_FAST_MISS);
    assert_eq!(r[1].resp.outcome, DIRECT_DTLB_FAULT);
    assert_eq!(r[1].resp.fault.fault_code, 13);
    h.cov_fault += 1;

    // 5. Legacy store/vector stream demultiplexes by tag and
    // stays under the four-lane in-flight cap; no legacy
    // result is ever delivered as a direct outcome.
    let direct_before = h.direct_len();
    let li = h.legacy_in.clone();
    h.sim.tick_with(|| {
        for i in 0..6usize {
            let mut req = TRANSLATE_REQ_EMPTY;
            req.tag = (1usize << 15) | i;
            req.vaddr = 0x3000 + (i as u64) * 0x1000;
            req.cmd = if i % 2 == 0 { MMU_CMD_ST } else { MMU_CMD_LD };
            req.cur_priv = 3;
            req.tlb_hint = i as u64;
            assert!(li.try_call(req).is_some(), "legacy req {i} refused");
        }
    });
    h.cycle += 1;
    for _ in 0..100 {
        if h.legacy_sink.borrow().len >= 6 {
            break;
        }
        h.tick();
    }
    assert_eq!(h.legacy_sink.borrow().len, 6, "all legacy results return");
    {
        let sink = h.legacy_sink.borrow();
        for item in &sink.items[..6] {
            assert_eq!(item.tag & DIRECT_TAG_BIT, 0, "legacy tag space disjoint");
            assert!(!item.fault.fault_valid);
        }
    }
    assert_eq!(h.direct_len(), direct_before, "no legacy result on the direct port");
    h.cov_legacy += 1;

    // 6. Refusal: stall the walker, fill the tracker with
    // twelve walk-bound direct requests (three per cycle);
    // the next joint acceptance must refuse, creating no
    // obligation. Unstall and drain: every accepted request
    // completes exactly once (fast miss + late hit).
    h.pte.borrow_mut().stall = true;
    let base = h.direct_len();
    let mut cflow = 100usize;
    for group in 0..(DIRECT_LANE_SLOTS / 3) {
        let mut reqs = Vec::new();
        for lane in 0..3 {
            let page = 2 + group * 3 + lane;
            reqs.push(dreq(lane, 1, cflow, (page as u64) * 0x20_0000));
            cflow += 1;
        }
        h.send_direct(&reqs);
    }
    h.ticks(2);
    assert_eq!(h.lane.borrow().live_slots(), DIRECT_LANE_SLOTS);
    assert!(
        !h.direct_in.rdy(),
        "full tracker must refuse joint acceptance"
    );
    h.cov_refusal += 1;
    h.pte.borrow_mut().stall = false;
    h.wait_direct(base + DIRECT_LANE_SLOTS * 2);
    for cf in 100..100 + DIRECT_LANE_SLOTS {
        let r = h.resps_for(1, cf);
        assert_eq!(r.len(), 2, "cflow {cf}: fast miss + late final exactly once");
        assert_eq!(r[0].resp.outcome, DIRECT_DTLB_FAST_MISS);
        assert_eq!(r[1].resp.outcome, DIRECT_DTLB_HIT);
    }
    h.ticks(4);
    assert_eq!(h.lane.borrow().live_slots(), 0, "tracker drains");

    // 7. Epoch kill: a translated direct walk and a translated
    // legacy request are in flight (walker stalled) when a
    // fence lands. The MMU epoch-kills both and answers
    // nobody; the lane re-presents both under the new
    // generation, so each completes exactly once and neither
    // the tracker nor the legacy in-flight cap leaks. A TLBI
    // notice then does the same for a second direct walk.
    h.pte.borrow_mut().stall = true;
    let base = h.direct_len();
    let legacy_base = h.legacy_sink.borrow().len;
    h.send_direct(&[dreq(0, 1, 200, 20 * 0x20_0000)]);
    let li = h.legacy_in.clone();
    h.sim.tick_with(|| {
        let mut req = TRANSLATE_REQ_EMPTY;
        req.tag = (1usize << 15) | 0x40;
        req.vaddr = 21 * 0x20_0000;
        req.tid = 1;
        req.cmd = MMU_CMD_ST;
        req.cur_priv = 1;
        req.satp = (8u64 << 60) | 0x10;
        req.hade_m = true;
        req.tlb_hint = 0x40;
        assert!(li.try_call(req).is_some(), "legacy epoch req refused");
    });
    h.cycle += 1;
    h.wait_direct(base + 1);
    assert_eq!(h.resps_for(1, 200)[0].resp.outcome, DIRECT_DTLB_FAST_MISS);
    let fi = h.fence_in.clone();
    h.sim.tick_with(|| {
        assert!(
            fi.try_call(MMUFence {
                form: MMU_FENCE_SFENCE_VMA,
                scope: MMUFenceScope { addr: None, asid: None, vmid: None },
            })
            .is_some(),
            "fence refused"
        );
    });
    h.cycle += 1;
    h.ticks(3);
    h.pte.borrow_mut().stall = false;
    h.wait_direct(base + 2);
    let r = h.resps_for(1, 200);
    assert_eq!(r.len(), 2, "fence-killed direct: fast miss + late final once");
    assert_eq!(r[1].resp.outcome, DIRECT_DTLB_HIT);
    for _ in 0..200 {
        if h.legacy_sink.borrow().len >= legacy_base + 1 {
            break;
        }
        h.tick();
    }
    assert_eq!(h.legacy_sink.borrow().len, legacy_base + 1, "fence-killed legacy returns once");
    assert_eq!(h.lane.borrow().state_legacy_inflight, 0, "legacy in-flight drains after fence");
    h.cov_epoch += 1;

    h.pte.borrow_mut().stall = true;
    let base = h.direct_len();
    h.send_direct(&[dreq(1, 1, 201, 22 * 0x20_0000)]);
    h.wait_direct(base + 1);
    assert_eq!(h.resps_for(1, 201)[0].resp.outcome, DIRECT_DTLB_FAST_MISS);
    let ti = h.tlbi_in.clone();
    h.sim.tick_with(|| {
        assert!(ti.try_call(1).is_some(), "tlbi refused");
    });
    h.cycle += 1;
    h.ticks(3);
    h.pte.borrow_mut().stall = false;
    h.wait_direct(base + 2);
    let r = h.resps_for(1, 201);
    assert_eq!(r.len(), 2, "tlbi-killed direct: fast miss + late final once");
    assert_eq!(r[1].resp.outcome, DIRECT_DTLB_HIT);
    h.ticks(4);
    assert_eq!(h.lane.borrow().live_slots(), 0, "tracker drains after epoch kills");
    assert!(h.lane.borrow().state_kill_represent >= 2, "kill notices forwarded");
    h.cov_epoch += 1;

    // Scoreboard + coverage closure.
    let lane = h.lane.borrow();
    assert_eq!(lane.state_stale_dropped, 0);
    assert_eq!(
        lane.state_accepted,
        lane.state_fast_hits + lane.state_fast_faults + lane.state_late_results,
        "every accepted direct request has exactly one final outcome"
    );
    assert!(lane.state_fast_misses >= 1);
    assert_eq!(lane.state_legacy_results, 7);
    drop(lane);
    assert!(h.cov_hit > 0 && h.cov_fast_miss > 0 && h.cov_late > 0);
    assert!(h.cov_fault > 0 && h.cov_refusal > 0 && h.cov_legacy > 0 && h.cov_epoch > 0);
}

// ------------------------------------------------------------- composed CPU

#[test]
fn o3_cpu_paired_prologue_continuation_fire_composed() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let mut sim = Sim::new();
            sim.set_sched_seed(42);
            let cpu: O3Cpu<1, 32, 16, 16> = O3Cpu::build(&mut sim, "cpu", 1, false);
            // 0x1000 addi x1, x0, 10
            // 0x1004 addi x2, x1, 32        ; 42
            // 0x1008 addi x3, x0, 0x200
            // 0x100c sd   x2, 0(x3)
            // 0x1010 ld   x4, 0(x3)         ; paired candidate
            // 0x1014 addi x5, x4, 100       ; 142
            // 0x1018 ld   x6, 0(x3)         ; paired candidate
            // 0x101c addi x7, x6, 1         ; 43
            let prog: [u32; 8] = [
                0x00a0_0093, 0x0200_8113, 0x2000_0193, 0x0021_b023, 0x0001_b203, 0x0642_0293,
                0x0001_b303, 0x0013_0393,
            ];
            let mut ram_init = ChiHomeMemCL::construct();
            for (idx, &w) in prog.iter().enumerate() {
                ram_init.write_word(0x1000 + (idx as u64) * 4, w);
            }
            for idx in prog.len()..32 {
                ram_init.write_word(0x1000 + (idx as u64) * 4, 0x0000_0013);
            }
            let ram = sim.add_named("ram", ram_init);
            bind_chi_home(&cpu.snoop_port, &ram);
            let mut set_pc_in: Caller<(usize, u64), ()> = Caller::unbound();
            bind(&mut set_pc_in, &cpu.core.frontend.bac, BACV2::<1>::set_pc_ref());
            sim.declare_external(&set_pc_in);
            sim.elaborate().expect("elaborate composed O3Cpu");

            sim.tick_with(|| set_pc_in.call((0, 0x1000)));
            for _ in 0..200 {
                sim.tick();
            }

            let committed = cpu.core.control.commit.borrow().state_committed_inst_count[0];
            assert!(committed >= 8, "expected >= 8 retired, got {committed}");
            let rm = cpu.core.control.rename_map.borrow();
            let prf = cpu.core.iew.prf.borrow();
            let x4 = prf.read_reg(0, rm.state_arch_map[0][REG_CLASS_INT][4]);
            let x5 = prf.read_reg(0, rm.state_arch_map[0][REG_CLASS_INT][5]);
            let x6 = prf.read_reg(0, rm.state_arch_map[0][REG_CLASS_INT][6]);
            let x7 = prf.read_reg(0, rm.state_arch_map[0][REG_CLASS_INT][7]);
            drop(prf);
            drop(rm);
            assert_eq!(x4, 42, "paired load data");
            assert_eq!(x5, 142);
            assert_eq!(x6, 42, "second paired load data");
            assert_eq!(x7, 43);

            // The paired path fired in composition: joint
            // acceptance issued, the direct lane answered fast,
            // status and echo obligations landed exactly once.
            let acct = cpu.core.iew.lsq_v2.sub.parent.borrow().paired_acct;
            assert!(acct.issued >= 1, "paired prologue issued composed: {acct:?}");
            assert!(acct.status_seen >= 1, "C3 status landed: {acct:?}");
            assert!(acct.echo_landed >= 1, "data echo landed: {acct:?}");
            assert_eq!(acct.duplicate_dropped, 0, "exactly-once: {acct:?}");
            assert_eq!(acct.deadline_miss, 0, "no Parent deadline synthesis: {acct:?}");
            let lane = cpu.direct_lane.borrow();
            assert_eq!(lane.state_accepted, acct.issued as u64);
            assert!(lane.state_fast_hits >= 1, "C1 direct hit composed");
            assert_eq!(lane.state_stale_dropped, 0);
            assert_eq!(lane.live_slots(), 0, "direct tracker drains");
        })
        .expect("spawn composed paired test thread");
    handle.join().expect("composed paired test thread panicked");
}
