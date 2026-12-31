//! FE-1 slice 3 directed tests: dual ITLB lookup in the dual-request
//! form, single-request form unchanged (one ITLB port, composed binds
//! untouched), walker serialization older-first, fence voiding.
//!
//! UVM-style shape: harnesses are environments, sinks are passive
//! monitors, ITLB/PL2 agents answer per lane, scoreboard checks are
//! the response / request-count assertions per spec clause
//! (MMU section 3.3, ICache section 3.4).

use nova::cl::icache_v2::{
    bind_ic_inv_ack_sink, FetchReqLanes, ICacheV2CL, IcInvAckSinkCL,
};
use nova::cl::mmu::MMUCL;
use nova::cl::tlbi_controller::TidSinkCL;
use nova::cl::types::{
    FetchToICacheReq, ICacheFlushAck, ICacheFlushReq, ICacheMemReq, ICacheMemResp,
    ICacheToFetchResp, ITLBReq, ITLBResp, MMUFence, MMUFenceScope, MMUPL2Req, MMUPL2Resp,
    FETCH_TO_ICACHE_REQ_EMPTY, ICACHE_FAULT_NONE, ICACHE_FLUSH_ACK_EMPTY, ICACHE_FLUSH_REQ_EMPTY,
    ICACHE_MEM_REQ_EMPTY, ICACHE_TO_FETCH_RESP_EMPTY, ITLB_PERM_FULL, ITLB_REQ_EMPTY,
    ITLB_RESP_EMPTY, MMU_FENCE_SFENCE_VMA, MMUADWrite, TranslateResult, TRANSLATE_RESULT_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Bits, Caller, CompHandle, PendingBatch, Sim};
use std::cell::Cell;
use std::rc::Rc;

macro_rules! sink {
    ($name:ident, $ty:ty, $empty:expr) => {
        #[cl_component]
        struct $name {
            #[state(default = [$empty; 64])]
            pub items: [$ty; 64],
            #[state(default = 0)]
            pub len: usize,
            #[pending]
            pub in_q: PendingBatch<$ty, 64>,
        }
        impl $name {
            fn construct() -> Self {
                Self::cl_new()
            }
        }
        #[cl_impl]
        impl $name {
            #[callee]
            pub fn recv(&mut self, msg: $ty) {
                self.in_q.push(msg);
            }
            #[commit]
            pub fn commit(&mut self) {
                for m in self.in_q.drain() {
                    if self.len < 64 {
                        self.items[self.len] = m;
                        self.len += 1;
                    }
                }
            }
        }
    };
}
sink!(RespSink, ICacheToFetchResp, ICACHE_TO_FETCH_RESP_EMPTY);
sink!(MemSink, ICacheMemReq, ICACHE_MEM_REQ_EMPTY);
sink!(ItlbSink, ITLBReq, ITLB_REQ_EMPTY);
sink!(AckSink, ICacheFlushAck, ICACHE_FLUSH_ACK_EMPTY);
sink!(IRespSink, ITLBResp, ITLB_RESP_EMPTY);
sink!(Pl2Sink, MMUPL2Req, MMUPL2Req { space: 0, paddr: 0, size: 0, id: 0 });
sink!(DRespSink, TranslateResult, TRANSLATE_RESULT_EMPTY);
sink!(AdSink, MMUADWrite, MMUADWrite { space: 0, paddr: 0, expected_pte: 0, new_pte: 0, id: 0 });
sink!(FenceSink, MMUFence, MMUFence { form: 0, scope: MMUFenceScope { addr: None, asid: None, vmid: None } });

type DualIc = ICacheV2CL<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>;
type SingleIc = ICacheV2CL<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>;
type DualMmu = MMUCL<8, 16, 8, 8, 4, 4, 8, 16, 2, 2, 4, 1, 2, 7, 1, 1, 2, 4, 4>;
type SingleMmu = MMUCL<8, 16, 8, 8, 4, 4, 8, 16, 2, 2, 4, 1, 2, 7, 1, 1, 1, 4, 4>;

fn req(txn: u16, vaddr: u64) -> FetchToICacheReq {
    let mut r = FETCH_TO_ICACHE_REQ_EMPTY;
    r.valid = true;
    r.txn_id = txn;
    r.vaddr = vaddr;
    r.size = 32;
    r
}
fn ident_resp(r: ITLBReq) -> ITLBResp {
    ITLBResp {
        valid: true,
        txn_id: r.txn_id,
        paddr: r.vaddr,
        perm: ITLB_PERM_FULL,
        fault: ICACHE_FAULT_NONE,
        fault_addr: 0,
        fault_addr2: 0,
        fault_inst: 0,
    }
}
fn line_data(tag: u64) -> Bits<512> {
    Bits::<512>::from_u64(0x1000_0000_0000_0000 | tag)
        | (Bits::<512>::from_u64(0x2000_0000_0000_0000 | tag) << 256)
}

// ---------- ICache dual harness ----------
struct IcHarness {
    sim: Sim,
    resp_sink: CompHandle<RespSink>,
    mem_sink: CompHandle<MemSink>,
    itlb0: CompHandle<ItlbSink>,
    itlb1: CompHandle<ItlbSink>,
    fetch_in: Caller<FetchReqLanes, usize>,
    mem_in: Caller<ICacheMemResp, ()>,
    resp0_in: Caller<ITLBResp, ()>,
    resp1_in: Caller<ITLBResp, ()>,
    flush_in: Caller<ICacheFlushReq, ()>,
    next_txn: u16,
}
impl IcHarness {
    fn new() -> Self {
        let mut sim = Sim::new();
        let dut = sim.add_named("icache_dual", DualIc::construct());
        let resp_sink = sim.add_named("resp_sink", RespSink::construct());
        let mem_sink = sim.add_named("mem_sink", MemSink::construct());
        let itlb0 = sim.add_named("itlb0", ItlbSink::construct());
        let itlb1 = sim.add_named("itlb1", ItlbSink::construct());
        let ack = sim.add_named("ack", AckSink::construct());
        let fence_sink = sim.add_named("fence_sink", FenceSink::construct());
        let ic_ack_sink = sim.add_named("ic_ack_sink", IcInvAckSinkCL::construct());
        bind_ic_inv_ack_sink(&dut, &ic_ack_sink);
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.icache_to_fetch, &resp_sink, RespSink::recv_ref());
            bind(&mut d.icache_to_fetch2, &resp_sink, RespSink::recv_ref());
            bind(&mut d.mem_req, &mem_sink, MemSink::recv_ref());
            bind(&mut d.itlb_req, &itlb0, ItlbSink::recv_ref());
            bind(&mut d.itlb_req2, &itlb1, ItlbSink::recv_ref());
            bind(&mut d.flush_ack, &ack, AckSink::recv_ref());
            bind(&mut d.mmu_fence, &fence_sink, FenceSink::recv_ref());
        }
        let mut fetch_in = Caller::unbound();
        let mut mem_in = Caller::unbound();
        let mut resp0_in = Caller::unbound();
        let mut resp1_in = Caller::unbound();
        let mut flush_in = Caller::unbound();
        bind(&mut fetch_in, &dut, DualIc::icache_from_fetch_ref());
        bind(&mut mem_in, &dut, DualIc::mem_resp_ref());
        bind(&mut resp0_in, &dut, DualIc::itlb_resp_ref());
        bind(&mut resp1_in, &dut, DualIc::itlb_resp2_ref());
        bind(&mut flush_in, &dut, DualIc::flush_req_ref());
        sim.declare_external(&fetch_in);
        sim.declare_external(&mem_in);
        sim.declare_external(&resp0_in);
        sim.declare_external(&resp1_in);
        sim.declare_external(&flush_in);
        sim.elaborate().expect("elaborate dual ICache");
        IcHarness {
            sim,
            resp_sink,
            mem_sink,
            itlb0,
            itlb1,
            fetch_in,
            mem_in,
            resp0_in,
            resp1_in,
            flush_in,
            next_txn: 100,
        }
    }
    fn txn(&mut self) -> u16 {
        self.next_txn += 1;
        self.next_txn
    }
    fn present(&mut self, lanes: FetchReqLanes) -> usize {
        let f = self.fetch_in.clone();
        let acc = Rc::new(Cell::new(usize::MAX));
        let a2 = acc.clone();
        self.sim.tick_with(|| a2.set(f.call(lanes)));
        acc.get()
    }
    fn pair(&mut self, a: u64, b: u64) -> (usize, u16, u16) {
        let (ta, tb) = (self.txn(), self.txn());
        (
            self.present(FetchReqLanes {
                reqs: [req(ta, a), req(tb, b)],
                count: 2,
            }),
            ta,
            tb,
        )
    }
    fn single(&mut self, a: u64) -> (usize, u16) {
        let ta = self.txn();
        (self.present(FetchReqLanes::single(req(ta, a))), ta)
    }
    fn reqs0(&self) -> Vec<ITLBReq> {
        let b = self.itlb0.borrow();
        let mut v = b.items[..b.len].to_vec();
        v.extend_from_slice(b.in_q.as_slice());
        v
    }
    fn reqs1(&self) -> Vec<ITLBReq> {
        let b = self.itlb1.borrow();
        let mut v = b.items[..b.len].to_vec();
        v.extend_from_slice(b.in_q.as_slice());
        v
    }
    fn resps(&self) -> Vec<ICacheToFetchResp> {
        let b = self.resp_sink.borrow();
        let mut v = b.items[..b.len].to_vec();
        v.extend_from_slice(b.in_q.as_slice());
        v
    }
    fn resp_for(&self, txn: u16) -> Option<ICacheToFetchResp> {
        self.resps().into_iter().find(|r| r.txn_id == txn)
    }
    fn mem_reqs(&self) -> Vec<ICacheMemReq> {
        let b = self.mem_sink.borrow();
        let mut v = b.items[..b.len].to_vec();
        v.extend_from_slice(b.in_q.as_slice());
        v
    }
    /// Answer both lanes' oldest unanswered requests in one tick.
    fn answer_both(&mut self, c0: usize, c1: usize) {
        let r0 = self.reqs0().get(c0).copied();
        let r1 = self.reqs1().get(c1).copied();
        let (a, b) = (self.resp0_in.clone(), self.resp1_in.clone());
        self.sim.tick_with(|| {
            if let Some(r) = r0 {
                a.call(ident_resp(r));
            }
            if let Some(r) = r1 {
                b.call(ident_resp(r));
            }
        });
    }
    fn fill_line(&mut self, vaddr: u64, tag: u64) {
        let c0 = self.reqs0().len();
        let (acc, ta) = self.single(vaddr);
        assert_eq!(acc, 1);
        self.answer_both(c0, usize::MAX);
        for _ in 0..4 {
            if !self.mem_reqs().is_empty() { break; }
            self.sim.tick();
        }
        let m = *self.mem_reqs().last().expect("miss allocates");
        let mi = self.mem_in.clone();
        self.sim.tick_with(|| {
            mi.call(ICacheMemResp {
                valid: true,
                data: line_data(tag),
                mshr_id: m.mshr_id,
                error: false,
            })
        });
        self.sim.tick();
        assert!(self.resp_for(ta).is_some(), "fill responds");
    }
}

#[test]
fn different_page_pair_issues_and_resolves_same_cycle() {
    let mut h = IcHarness::new();
    h.fill_line(0x1000, 1);
    h.fill_line(0x2000, 5);
    let (c0, c1) = (h.reqs0().len(), h.reqs1().len());
    let (acc, ta, tb) = h.pair(0x1000, 0x2020); // banks 0 / 1, diff pages
    assert_eq!(acc, 2);
    assert_eq!(h.reqs0().len(), c0 + 1, "lane 0 lookup same cycle");
    assert_eq!(h.reqs1().len(), c1 + 1, "lane 1 lookup same cycle");
    assert_eq!(h.reqs0()[c0].txn_id, ta);
    assert_eq!(h.reqs1()[c1].txn_id, tb);
    h.answer_both(c0, c1); // dual response, one tick
    assert!(h.resp_for(ta).is_some(), "older resolves");
    assert!(h.resp_for(tb).is_some(), "younger resolves same cycle");
}

#[test]
fn dual_fault_mix_per_lane() {
    let mut h = IcHarness::new();
    h.fill_line(0x2000, 5);
    let (c0, c1) = (h.reqs0().len(), h.reqs1().len());
    let (acc, ta, tb) = h.pair(0x1000, 0x2020);
    assert_eq!(acc, 2);
    let (r0, r1) = (h.reqs0()[c0], h.reqs1()[c1]);
    let (a, b) = (h.resp0_in.clone(), h.resp1_in.clone());
    h.sim.tick_with(|| {
        let mut f = ident_resp(r0);
        f.fault = 12; // instruction page fault
        f.fault_addr = r0.vaddr;
        a.call(f);
        b.call(ident_resp(r1));
    });
    assert_eq!(h.resp_for(ta).unwrap().fault, 12);
    let rb = h.resp_for(tb).unwrap();
    assert_eq!(rb.fault, ICACHE_FAULT_NONE);
}

#[test]
fn same_page_pair_shares_one_lookup() {
    let mut h = IcHarness::new();
    h.fill_line(0x1000, 1);
    let (c0, c1) = (h.reqs0().len(), h.reqs1().len());
    let (acc, ta, tb) = h.pair(0x1000, 0x1020);
    assert_eq!(acc, 2);
    assert_eq!(h.reqs0().len(), c0 + 1);
    assert_eq!(h.reqs1().len(), c1, "shared: no second lookup");
    h.answer_both(c0, usize::MAX);
    assert!(h.resp_for(ta).is_some() && h.resp_for(tb).is_some());
}

#[test]
fn flush_epoch_voids_both_lane_answers_then_retranslates() {
    let mut h = IcHarness::new();
    h.fill_line(0x1000, 1);
    h.fill_line(0x2000, 5);
    let (c0, c1) = (h.reqs0().len(), h.reqs1().len());
    let (acc, ta, tb) = h.pair(0x1000, 0x2020);
    assert_eq!(acc, 2);
    // Flush-all before either answer arrives: epoch advances.
    let mut f = ICACHE_FLUSH_REQ_EMPTY;
    f.valid = true;
    f.flush_type = 0;
    let fl = h.flush_in.clone();
    h.sim.tick_with(|| fl.call(f));
    for _ in 0..4 {
        h.sim.tick();
    }
    // Pre-epoch answers are void: no fetch response from them.
    h.answer_both(c0, c1);
    assert!(h.resp_for(ta).is_none() && h.resp_for(tb).is_none());
    // Both lanes retranslate on their own ports.
    for _ in 0..4 {
        h.sim.tick();
        if h.reqs0().len() > c0 + 1 && h.reqs1().len() > c1 + 1 {
            break;
        }
    }
    assert!(h.reqs0().len() > c0 + 1, "lane 0 retranslates");
    assert!(h.reqs1().len() > c1 + 1, "lane 1 retranslates");
    h.answer_both(c0 + 1, c1 + 1);
    for _ in 0..6 {
        h.sim.tick();
        if h.resp_for(ta).is_some() && h.resp_for(tb).is_some() {
            break;
        }
        // Misses after flush allocate serially; answer memory.
        if let Some(m) = h.mem_reqs().last().copied() {
            let mi = h.mem_in.clone();
            h.sim.tick_with(|| {
                mi.call(ICacheMemResp {
                    valid: true,
                    data: line_data(9),
                    mshr_id: m.mshr_id,
                    error: false,
                })
            });
        }
    }
    assert!(h.resp_for(ta).is_some() && h.resp_for(tb).is_some());
}

// ---------- MMU dual harness ----------
struct MmuHarness {
    sim: Sim,
    i0: CompHandle<IRespSink>,
    i1: CompHandle<IRespSink>,
    pl2: CompHandle<Pl2Sink>,
    in0: Caller<ITLBReq, ()>,
    in1: Caller<ITLBReq, ()>,
    fence_in: Caller<MMUFence, ()>,
    pl2_resp_in: Caller<MMUPL2Resp, ()>,
}
impl MmuHarness {
    fn new_dual() -> Self {
        let mut sim = Sim::new();
        let dut = sim.add_named("mmu_dual", DualMmu::construct());
        let i0 = sim.add_named("i0", IRespSink::construct());
        let i1 = sim.add_named("i1", IRespSink::construct());
        let pl2 = sim.add_named("pl2", Pl2Sink::construct());
        let dresp = sim.add_named("dresp", DRespSink::construct());
        let adsink = sim.add_named("adsink", AdSink::construct());
        let tlbi_done = sim.add_named("tlbi_done", TidSinkCL::construct());
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.itlb_resp, &i0, IRespSink::recv_ref());
            bind(&mut d.itlb_resp2, &i1, IRespSink::recv_ref());
            bind(&mut d.mmu_tlbi_sweep_done, &tlbi_done, TidSinkCL::recv_ref());
            bind(&mut d.mmu_pl2_req, &pl2, Pl2Sink::recv_ref());
            bind(&mut d.translate_result, &dresp, DRespSink::recv_ref());
            bind(&mut d.mmu_pl2_ad_write, &adsink, AdSink::recv_ref());
        }
        let mut in0 = Caller::unbound();
        let mut in1 = Caller::unbound();
        let mut fence_in = Caller::unbound();
        let mut pl2_resp_in = Caller::unbound();
        bind(&mut in0, &dut, DualMmu::itlb_req_ref());
        bind(&mut in1, &dut, DualMmu::itlb_req2_ref());
        bind(&mut fence_in, &dut, DualMmu::mmu_fence_ref());
        bind(&mut pl2_resp_in, &dut, DualMmu::mmu_pl2_resp_ref());
        sim.declare_external(&in0);
        sim.declare_external(&in1);
        sim.declare_external(&fence_in);
        sim.declare_external(&pl2_resp_in);
        sim.elaborate().expect("elaborate dual MMU");
        MmuHarness { sim, i0, i1, pl2, in0, in1, fence_in, pl2_resp_in }
    }
    fn resps0(&self) -> Vec<ITLBResp> {
        let b = self.i0.borrow();
        let mut v = b.items[..b.len].to_vec();
        v.extend_from_slice(b.in_q.as_slice());
        v
    }
    fn resps1(&self) -> Vec<ITLBResp> {
        let b = self.i1.borrow();
        let mut v = b.items[..b.len].to_vec();
        v.extend_from_slice(b.in_q.as_slice());
        v
    }
    fn pl2_reqs(&self) -> Vec<MMUPL2Req> {
        let b = self.pl2.borrow();
        let mut v = b.items[..b.len].to_vec();
        v.extend_from_slice(b.in_q.as_slice());
        v
    }
    fn pair(&mut self, a: ITLBReq, b: ITLBReq) {
        let (x, y) = (self.in0.clone(), self.in1.clone());
        self.sim.tick_with(|| {
            x.call(a);
            y.call(b);
        });
    }
    fn fence(&mut self) {
        let f = self.fence_in.clone();
        self.sim.tick_with(|| {
            f.call(MMUFence {
                form: MMU_FENCE_SFENCE_VMA,
                scope: MMUFenceScope { addr: None, asid: None, vmid: None },
            })
        });
        for _ in 0..4 {
            self.sim.tick();
        }
    }
}
fn ireq(txn: u16, vaddr: u64, satp: u64, priv_: u8) -> ITLBReq {
    let mut r = ITLB_REQ_EMPTY;
    r.valid = true;
    r.txn_id = txn;
    r.vaddr = vaddr;
    r.satp = satp;
    r.cur_priv = priv_;
    r
}
const SATP: u64 = (8u64 << 60) | (1u64 << 44) | 0x10; // Sv39, root ppn 0x10

#[test]
fn mmu_dual_identity_pair_answers_both_lanes() {
    let mut h = MmuHarness::new_dual();
    h.pair(ireq(1, 0x1000, 0, 3), ireq(2, 0x2000, 0, 3));
    for _ in 0..4 {
        h.sim.tick();
        if h.resps0().len() + h.resps1().len() >= 2 {
            break;
        }
    }
    let all: Vec<ITLBResp> = h.resps0().into_iter().chain(h.resps1()).collect();
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|r| r.txn_id == 1 && r.paddr == 0x1000));
    assert!(all.iter().any(|r| r.txn_id == 2 && r.paddr == 0x2000));
}

#[test]
fn mmu_dual_miss_walks_serialize_older_first() {
    let mut h = MmuHarness::new_dual();
    h.pair(ireq(1, 0x1000, SATP, 1), ireq(2, 0x2000, SATP, 1));
    // Answer PTE reads: non-leaf, non-leaf, leaf per walk. Track the
    // order walks start: younger root read must not appear before the
    // older walk completes (one instruction walk at a time).
    let mut answered = 0usize;
    let mut older_done_at: Option<usize> = None;
    for _ in 0..60 {
        h.sim.tick();
        if older_done_at.is_none()
            && h.resps0().iter().chain(h.resps1().iter()).any(|r| r.txn_id == 1)
        {
            older_done_at = Some(h.pl2_reqs().len());
        }
        let reqs = h.pl2_reqs();
        if answered < reqs.len() {
            let r = reqs[answered];
            // Walk cache can skip levels on the younger walk: answer
            // by address (leaf-table reads carry a VPN0 offset).
            let pte: u64 = if r.paddr % 4096 == 0 {
                (0x20u64 << 10) | 0x01 // non-leaf -> ppn 0x20
            } else {
                (0x80u64 << 10) | 0x4B // leaf RX+A, ppn 0x80
            };
            let pin = h.pl2_resp_in.clone();
            h.sim.tick_with(|| {
                pin.call(MMUPL2Resp { data: pte, fault: 0, id: r.id })
            });
            answered += 1;
        }
        if h.resps0().len() + h.resps1().len() >= 2 {
            break;
        }
    }
    let all: Vec<ITLBResp> = h.resps0().into_iter().chain(h.resps1()).collect();
    assert_eq!(all.len(), 2, "both lanes answer: {all:?}");
    assert!(all.iter().all(|r| r.fault == ICACHE_FAULT_NONE), "{all:?} pl2={:?}", h.pl2_reqs());
    // Older walk = first 3 PTE reads; younger starts only after.
    assert_eq!(older_done_at, Some(3), "younger walk waited for older");
}

#[test]
fn mmu_fence_voids_cached_dual_hits() {
    let mut h = MmuHarness::new_dual();
    // Fill both pages via walks (identity of page table as above).
    h.pair(ireq(1, 0x1000, SATP, 1), ireq(2, 0x2000, SATP, 1));
    let mut answered = 0usize;
    for _ in 0..80 {
        h.sim.tick();
        let reqs = h.pl2_reqs();
        if answered < reqs.len() {
            let r = reqs[answered];
            let pte: u64 = if r.paddr % 4096 == 0 {
                (0x20u64 << 10) | 0x01
            } else {
                (0x80u64 << 10) | 0x4B
            };
            let pin = h.pl2_resp_in.clone();
            h.sim.tick_with(|| pin.call(MMUPL2Resp { data: pte, fault: 0, id: r.id }));
            answered += 1;
        }
        if h.resps0().len() + h.resps1().len() >= 2 {
            break;
        }
    }
    assert_eq!(h.resps0().len() + h.resps1().len(), 2);
    h.fence();
    // After the fence both lanes miss again: new PTE reads appear.
    let pl2_before = h.pl2_reqs().len();
    h.pair(ireq(3, 0x1000, SATP, 1), ireq(4, 0x2000, SATP, 1));
    for _ in 0..60 {
        h.sim.tick();
        if h.pl2_reqs().len() > pl2_before {
            break;
        }
    }
    assert!(h.pl2_reqs().len() > pl2_before, "no stale hit after fence");
}

#[test]
fn single_request_form_keeps_one_itlb_port() {
    // MMU LANES=1: second lane callee never ready.
    let mut sim = Sim::new();
    let dut = sim.add_named("mmu_single", SingleMmu::construct());
    let i0 = sim.add_named("i0", IRespSink::construct());
    let pl2 = sim.add_named("pl2", Pl2Sink::construct());
    let dresp = sim.add_named("dresp", DRespSink::construct());
    let adsink = sim.add_named("adsink", AdSink::construct());
    let tlbi_done = sim.add_named("tlbi_done", TidSinkCL::construct());
    {
        let mut d = dut.borrow_mut();
        bind(&mut d.itlb_resp, &i0, IRespSink::recv_ref());
        bind(&mut d.itlb_resp2, &i0, IRespSink::recv_ref());
        bind(&mut d.mmu_tlbi_sweep_done, &tlbi_done, TidSinkCL::recv_ref());
        bind(&mut d.mmu_pl2_req, &pl2, Pl2Sink::recv_ref());
        bind(&mut d.translate_result, &dresp, DRespSink::recv_ref());
        bind(&mut d.mmu_pl2_ad_write, &adsink, AdSink::recv_ref());
    }
    let mut in0 = Caller::unbound();
    let mut in1 = Caller::unbound();
    bind(&mut in0, &dut, SingleMmu::itlb_req_ref());
    bind(&mut in1, &dut, SingleMmu::itlb_req2_ref());
    sim.declare_external(&in0);
    sim.declare_external(&in1);
    sim.elaborate().expect("elaborate single MMU");
    assert!(in0.rdy(), "lane 0 ready");
    assert!(!in1.rdy(), "lane 1 absent in single form");
    let x = in0.clone();
    sim.tick_with(|| x.call(ireq(1, 0x1000, 0, 3)));
    for _ in 0..4 {
        sim.tick();
    }
    assert_eq!(i0.borrow().len, 1, "single identity answer unchanged");

    // ICache LANES=1: pair accepts older only; resp2 never ready.
    let mut sim = Sim::new();
    let dut = sim.add_named("icache_single", SingleIc::construct());
    let itlb0 = sim.add_named("itlb0", ItlbSink::construct());
    let itlb1 = sim.add_named("itlb1", ItlbSink::construct());
    let rsink = sim.add_named("rsink", RespSink::construct());
    let msink = sim.add_named("msink", MemSink::construct());
    let ack = sim.add_named("ack", AckSink::construct());
    let fsink = sim.add_named("fsink", FenceSink::construct());
    let ic_ack_sink = sim.add_named("ic_ack_sink", IcInvAckSinkCL::construct());
    bind_ic_inv_ack_sink(&dut, &ic_ack_sink);
    {
        let mut d = dut.borrow_mut();
        bind(&mut d.itlb_req, &itlb0, ItlbSink::recv_ref());
        bind(&mut d.itlb_req2, &itlb1, ItlbSink::recv_ref());
        bind(&mut d.icache_to_fetch, &rsink, RespSink::recv_ref());
        bind(&mut d.icache_to_fetch2, &rsink, RespSink::recv_ref());
        bind(&mut d.mem_req, &msink, MemSink::recv_ref());
        bind(&mut d.flush_ack, &ack, AckSink::recv_ref());
        bind(&mut d.mmu_fence, &fsink, FenceSink::recv_ref());
    }
    let mut fetch_in = Caller::unbound();
    let mut resp1_in = Caller::unbound();
    bind(&mut fetch_in, &dut, SingleIc::icache_from_fetch_ref());
    bind(&mut resp1_in, &dut, SingleIc::itlb_resp2_ref());
    sim.declare_external(&fetch_in);
    sim.declare_external(&resp1_in);
    sim.elaborate().expect("elaborate single ICache");
    assert!(!resp1_in.rdy(), "resp lane 1 absent in single form");
    let f = fetch_in.clone();
    let acc = Rc::new(Cell::new(usize::MAX));
    let a2 = acc.clone();
    sim.tick_with(|| {
        a2.set(f.call(FetchReqLanes {
            reqs: [req(1, 0x1000), req(2, 0x2000)],
            count: 2,
        }))
    });
    assert_eq!(acc.get(), 1, "older lane only");
    sim.tick();
    assert_eq!(itlb1.borrow().len, 0, "second port never driven");
    assert!(itlb0.borrow().len >= 1, "lane 0 lookup issued");
}

#[test]
#[should_panic]
fn mmu_lanes_above_two_refused() {
    let _ = MMUCL::<8, 16, 8, 8, 4, 4, 8, 16, 2, 2, 4, 1, 2, 7, 1, 1, 3>::construct();
}
