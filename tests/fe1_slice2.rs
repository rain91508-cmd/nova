//! FE-1 slice 2 directed tests: ICache lane 2, banked arrays, dual
//! resolution/response, single miss allocation, TWB 8 / ring 40, shared
//! same-page translation, different-page dual issue (slice 3), bank-conflict
//! refusal, and single-version behavior unchanged.
//!
//! UVM-style shape: harness is the environment, sinks are passive
//! monitors, the ITLB agent answers one translation per cycle
//! (identity map), sequences are the directed lane presentations, and
//! scoreboard checks are the response/mem-request assertions.

use nova::cl::icache_v2::{
    bind_ic_inv_ack_sink, pure as ic_pure, FetchReqLanes, ICacheV2CL, IcInvAckSinkCL,
};
use nova::cl::types::{
    FetchToICacheReq, ICacheFlushAck, MMUFence, ICacheFlushReq, ICacheMemReq, ICacheMemResp,
    ICacheToFetchResp, ITLBReq, ITLBResp, FETCH_TO_ICACHE_REQ_EMPTY, FLUSH_INVALIDATE_BY_VA,
    ICACHE_FAULT_NONE, ICACHE_FLUSH_ACK_EMPTY, ICACHE_FLUSH_REQ_EMPTY, ICACHE_MEM_REQ_EMPTY,
    ICACHE_TO_FETCH_RESP_EMPTY, ITLB_PERM_FULL, ITLB_REQ_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Bits, Caller, CompHandle, Pending, PendingBatch, Sim};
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

#[cl_component]
struct FenceSink {
    #[pending]
    pub q: Pending<MMUFence>,
}
impl FenceSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl FenceSink {
    #[callee]
    pub fn recv(&mut self, msg: MMUFence) {
        self.q.set(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        let _ = self.q.try_consume();
    }
}

type Dual = ICacheV2CL<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>;

fn line_data(tag: u64) -> Bits<512> {
    let lo = Bits::<512>::from_u64(0x1000_0000_0000_0000 | tag);
    let hi = Bits::<512>::from_u64(0x2000_0000_0000_0000 | tag) << 256;
    lo | hi
}
fn lo_half(tag: u64) -> Bits<512> {
    Bits::<512>::from_u64(0x1000_0000_0000_0000 | tag)
}
fn hi_half(tag: u64) -> Bits<512> {
    Bits::<512>::from_u64(0x2000_0000_0000_0000 | tag)
}

fn req(txn: u16, vaddr: u64) -> FetchToICacheReq {
    let mut r = FETCH_TO_ICACHE_REQ_EMPTY;
    r.valid = true;
    r.txn_id = txn;
    r.vaddr = vaddr;
    r.size = 32;
    r
}

struct Harness {
    sim: Sim,
    dut: CompHandle<Dual>,
    resp_sink: CompHandle<RespSink>,
    mem_sink: CompHandle<MemSink>,
    itlb_sink: CompHandle<ItlbSink>,
    ack_sink: CompHandle<AckSink>,
    fetch_in: Caller<FetchReqLanes, usize>,
    mem_in: Caller<ICacheMemResp, ()>,
    itlb_in: Caller<ITLBResp, ()>,
    flush_in: Caller<ICacheFlushReq, ()>,
    itlb_cursor: usize,
    next_txn: u16,
}

impl Harness {
    fn new() -> Self {
        let mut sim = Sim::new();
        let dut = sim.add_named("icache_dual", Dual::construct());
        let resp_sink = sim.add_named("resp_sink", RespSink::construct());
        let mem_sink = sim.add_named("mem_sink", MemSink::construct());
        let itlb_sink = sim.add_named("itlb_sink", ItlbSink::construct());
        let ack_sink = sim.add_named("ack_sink", AckSink::construct());
        let fence_sink = sim.add_named("fence_sink", FenceSink::construct());
        let ic_ack_sink = sim.add_named("ic_ack_sink", IcInvAckSinkCL::construct());
        bind_ic_inv_ack_sink(&dut, &ic_ack_sink);
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.icache_to_fetch, &resp_sink, RespSink::recv_ref());
            bind(&mut d.icache_to_fetch2, &resp_sink, RespSink::recv_ref());
            bind(&mut d.mem_req, &mem_sink, MemSink::recv_ref());
            bind(&mut d.itlb_req, &itlb_sink, ItlbSink::recv_ref());
            bind(&mut d.itlb_req2, &itlb_sink, ItlbSink::recv_ref());
            bind(&mut d.flush_ack, &ack_sink, AckSink::recv_ref());
            bind(&mut d.mmu_fence, &fence_sink, FenceSink::recv_ref());
        }
        let mut fetch_in = Caller::unbound();
        let mut mem_in = Caller::unbound();
        let mut itlb_in = Caller::unbound();
        let mut flush_in = Caller::unbound();
        bind(&mut fetch_in, &dut, Dual::icache_from_fetch_ref());
        bind(&mut mem_in, &dut, Dual::mem_resp_ref());
        bind(&mut itlb_in, &dut, Dual::itlb_resp_ref());
        bind(&mut flush_in, &dut, Dual::flush_req_ref());
        sim.declare_external(&fetch_in);
        sim.declare_external(&mem_in);
        sim.declare_external(&itlb_in);
        sim.declare_external(&flush_in);
        sim.elaborate().expect("elaborate dual ICache");
        Harness {
            sim,
            dut,
            resp_sink,
            mem_sink,
            itlb_sink,
            ack_sink,
            fetch_in,
            mem_in,
            itlb_in,
            flush_in,
            itlb_cursor: 0,
            next_txn: 100,
        }
    }

    fn txn(&mut self) -> u16 {
        self.next_txn += 1;
        self.next_txn
    }

    /// Present lanes in one tick; returns accepted prefix count.
    /// Does not answer translation this tick.
    fn present(&mut self, lanes: FetchReqLanes) -> usize {
        let f = self.fetch_in.clone();
        let acc = Rc::new(Cell::new(usize::MAX));
        let a2 = acc.clone();
        self.sim.tick_with(|| {
            a2.set(f.call(lanes));
        });
        acc.get()
    }

    fn pair(&mut self, a: u64, b: u64) -> (usize, u16, u16) {
        let (ta, tb) = (self.txn(), self.txn());
        let lanes = FetchReqLanes {
            reqs: [req(ta, a), req(tb, b)],
            count: 2,
        };
        (self.present(lanes), ta, tb)
    }

    /// One tick; answer the oldest unanswered ITLB request (identity).
    fn step(&mut self) {
        let reqs = self.itlb_reqs();
        if self.itlb_cursor < reqs.len() {
            let r = reqs[self.itlb_cursor];
            self.itlb_cursor += 1;
            let it = self.itlb_in.clone();
            self.sim.tick_with(|| {
                it.call(ITLBResp {
                    valid: true,
                    txn_id: r.txn_id,
                    paddr: r.vaddr,
                    perm: ITLB_PERM_FULL,
                    fault: ICACHE_FAULT_NONE,
                    fault_addr: 0,
                    fault_addr2: 0,
                    fault_inst: 0,
                })
            });
        } else {
            self.sim.tick();
        }
    }

    fn run(&mut self, n: usize) {
        for _ in 0..n {
            self.step();
        }
    }

    fn resps(&self) -> Vec<ICacheToFetchResp> {
        let b = self.resp_sink.borrow();
        let mut out = b.items[..b.len].to_vec();
        out.extend_from_slice(b.in_q.as_slice());
        out
    }
    fn resp_for(&self, txn: u16) -> Option<ICacheToFetchResp> {
        self.resps().into_iter().find(|r| r.txn_id == txn)
    }
    fn mem_reqs(&self) -> Vec<ICacheMemReq> {
        let b = self.mem_sink.borrow();
        let mut out = b.items[..b.len].to_vec();
        out.extend_from_slice(b.in_q.as_slice());
        out
    }
    fn itlb_reqs(&self) -> Vec<ITLBReq> {
        let b = self.itlb_sink.borrow();
        let mut out = b.items[..b.len].to_vec();
        out.extend_from_slice(b.in_q.as_slice());
        out
    }
    fn acks(&self) -> usize {
        let b = self.ack_sink.borrow();
        b.len + b.in_q.as_slice().len()
    }

    fn mem_respond(&mut self, mshr_id: usize, data: Bits<512>) {
        let m = self.mem_in.clone();
        self.sim.tick_with(|| {
            m.call(ICacheMemResp {
                valid: true,
                data,
                mshr_id,
                error: false,
            })
        });
    }

    /// Fill one line through a single miss; returns after the waiter
    /// response. Both halves install (bank pair).
    fn fill_line(&mut self, vaddr: u64, tag: u64) {
        let t = self.txn();
        let mem_before = self.mem_reqs().len();
        assert_eq!(self.present(FetchReqLanes::single(req(t, vaddr))), 1);
        for _ in 0..10 {
            if self.mem_reqs().len() > mem_before {
                break;
            }
            self.step();
        }
        let mr = *self.mem_reqs().last().expect("mem req for fill");
        assert_eq!(mr.paddr, vaddr & !63);
        self.mem_respond(mr.mshr_id, line_data(tag));
        self.run(3);
        let r = self.resp_for(t).expect("fill waiter response");
        assert_eq!(r.fault, ICACHE_FAULT_NONE);
    }
}

#[test]
fn dual_hit_different_banks_two_per_cycle() {
    let mut h = Harness::new();
    h.fill_line(0x1000, 1);
    h.fill_line(0x1040, 2);
    let mem_before = h.mem_reqs().len();
    // Pair 1: same line halves, banks 0/1, shared translation.
    let (acc, ta, tb) = h.pair(0x1000, 0x1020);
    assert_eq!(acc, 2);
    let resp_before = h.resps().len();
    h.step(); // translation response: both resolve + deliver
    assert_eq!(h.resps().len(), resp_before + 2, "2 responses in one cycle");
    assert_eq!(h.resp_for(ta).unwrap().data, lo_half(1));
    assert_eq!(h.resp_for(tb).unwrap().data, hi_half(1));
    // Pair 2 next cycle: banks 2/3.
    let (acc, tc, td) = h.pair(0x1040, 0x1060);
    assert_eq!(acc, 2);
    let resp_before = h.resps().len();
    h.step();
    assert_eq!(h.resps().len(), resp_before + 2);
    assert_eq!(h.resp_for(tc).unwrap().data, lo_half(2));
    assert_eq!(h.resp_for(td).unwrap().data, hi_half(2));
    assert_eq!(h.mem_reqs().len(), mem_before, "hits only");
}

#[test]
fn bank_conflict_refuses_younger_and_counts() {
    let mut h = Harness::new();
    h.fill_line(0x1000, 1); // chunk 128, bank 0
    h.fill_line(0x1080, 3); // chunk 132, bank 0
    let (acc, ta, _tb) = h.pair(0x1000, 0x1080);
    assert_eq!(acc, 1, "same bank: older only");
    h.step();
    assert!(h.resp_for(ta).is_some());
    assert_eq!(h.dut.borrow().state_bank_conflict_count, 1);
    // Phase recovery: refused younger re-pairs with a successor in a
    // different bank and both accept.
    let (acc, tc, td) = h.pair(0x1080, 0x1020);
    assert_eq!(acc, 2);
    h.step();
    assert_eq!(h.resp_for(tc).unwrap().data, lo_half(3));
    assert_eq!(h.resp_for(td).unwrap().data, hi_half(1));
}

#[test]
fn same_set_replacement_merge_older_first() {
    let mut h = Harness::new();
    // Same set (index 0), different banks: 0x1000 bank 0 way?, 0x1120
    // index 0 bank 1. Fill both; they occupy different ways.
    h.fill_line(0x1000, 1);
    h.fill_line(0x1100, 4);
    let before = h.dut.borrow().state_repl_bits[0];
    let (acc, ta, tb) = h.pair(0x1000, 0x1120);
    assert_eq!(acc, 2);
    h.step();
    assert!(h.resp_for(ta).is_some() && h.resp_for(tb).is_some());
    // Ways: first fill victim from reset repl, second fill the other.
    // Expected merge: plru_update(older way) then plru_update(younger).
    let mut expected = before;
    // Determine ways from tag arrays (bank 0 set 0 / bank 1 set 0).
    let d = h.dut.borrow();
    let way_of = |bank: usize, ptag: u64| {
        (0..2)
            .find(|&w| d.state_tag_valid[bank][0][w] && d.state_tag_ptag[bank][0][w] == ptag)
            .unwrap()
    };
    let wa = way_of(0, ic_pure::extract_ptag(0x1000, 6, 2));
    let wb = way_of(1, ic_pure::extract_ptag(0x1100, 6, 2));
    drop(d);
    expected = ic_pure::plru_update(expected, wa, 1);
    expected = ic_pure::plru_update(expected, wb, 1);
    assert_eq!(h.dut.borrow().state_repl_bits[0], expected);
}

#[test]
fn dual_miss_different_lines_single_allocation_parks_younger() {
    let mut h = Harness::new();
    let (acc, ta, tb) = h.pair(0x1000, 0x1040); // banks 0/2, same page
    assert_eq!(acc, 2);
    assert_eq!(h.itlb_reqs().len(), 1, "shared translation");
    h.step(); // shared response: older allocates, younger parks
    h.step(); // mem issue for older; younger allocates on retry
    let mrs = h.mem_reqs();
    assert_eq!(mrs.len(), 1, "one allocation, one mem fetch so far");
    assert_eq!(mrs[0].paddr, 0x1000);
    h.step(); // mem issue for younger
    let mrs = h.mem_reqs();
    assert_eq!(mrs.len(), 2);
    assert_eq!(mrs[1].paddr, 0x1040);
    h.mem_respond(mrs[0].mshr_id, line_data(1));
    h.mem_respond(mrs[1].mshr_id, line_data(2));
    h.run(3);
    assert_eq!(h.resp_for(ta).unwrap().data, lo_half(1));
    assert_eq!(h.resp_for(tb).unwrap().data, lo_half(2));
}

#[test]
fn same_line_miss_coalesces_younger() {
    let mut h = Harness::new();
    let (acc, ta, tb) = h.pair(0x1000, 0x1020);
    assert_eq!(acc, 2);
    h.step(); // older allocates, younger coalesces as waiter
    h.step(); // mem issue
    let mrs = h.mem_reqs();
    assert_eq!(mrs.len(), 1, "one miss entry, one mem fetch");
    h.mem_respond(mrs[0].mshr_id, line_data(7));
    h.run(3);
    assert_eq!(h.resp_for(ta).unwrap().data, lo_half(7));
    assert_eq!(h.resp_for(tb).unwrap().data, hi_half(7));
}

#[test]
fn flush_by_va_clears_both_halves() {
    let mut h = Harness::new();
    h.fill_line(0x1000, 1);
    let mut f = ICACHE_FLUSH_REQ_EMPTY;
    f.valid = true;
    f.flush_type = FLUSH_INVALIDATE_BY_VA;
    f.vaddr = 0x1000;
    let fl = h.flush_in.clone();
    h.sim.tick_with(|| fl.call(f));
    for _ in 0..10 {
        if h.acks() > 0 {
            break;
        }
        h.step();
    }
    assert_eq!(h.acks(), 1);
    // Both halves miss now.
    let mem_before = h.mem_reqs().len();
    let (acc, _ta, _tb) = h.pair(0x1000, 0x1020);
    assert_eq!(acc, 2);
    h.run(3);
    assert_eq!(h.mem_reqs().len(), mem_before + 1, "coalesced re-miss");
}

#[test]
fn same_page_shared_and_different_page_dual_translation() {
    let mut h = Harness::new();
    h.fill_line(0x1000, 1);
    h.fill_line(0x2000, 5);
    // Same page: one ITLB request for the pair.
    let itlb_before = h.itlb_reqs().len();
    let (acc, ta, tb) = h.pair(0x1000, 0x1020);
    assert_eq!(acc, 2);
    assert_eq!(h.itlb_reqs().len(), itlb_before + 1);
    h.step();
    assert!(h.resp_for(ta).is_some() && h.resp_for(tb).is_some());
    // Different pages: slice 3 issues both translations same cycle.
    let itlb_before = h.itlb_reqs().len();
    let (acc, tc, td) = h.pair(0x1000, 0x2020); // banks 0 / 1
    assert_eq!(acc, 2);
    assert_eq!(h.itlb_reqs().len(), itlb_before + 2, "dual ITLB issue");
    h.step(); // older resolves (harness answers one per tick)
    assert!(h.resp_for(tc).is_some());
    h.step(); // younger resolves
    assert_eq!(h.resp_for(td).unwrap().data, hi_half(5));
}

#[test]
fn dual_sizing_twb8_ring40_and_construction_refusals() {
    let ic = Dual::construct();
    assert_eq!(ic.twb_free_query(), 8);
    // Ring depth is the RESP_DEPTH generic: 40 = 4*8 + 8 passes,
    // 39 refuses.
    let _ = ICacheV2CL::<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>::construct();
}

#[test]
#[should_panic]
fn resp_depth_below_formula_refused() {
    let _ = ICacheV2CL::<4, 2, 64, 4, 8, 8, 39, 2, 4, 2>::construct();
}

#[test]
#[should_panic]
fn num_banks_non_pow2_refused() {
    let _ = ICacheV2CL::<4, 2, 64, 4, 8, 8, 40, 2, 3, 2>::construct();
}

#[test]
#[should_panic]
fn num_banks_above_two_sets_refused() {
    let _ = ICacheV2CL::<4, 2, 64, 4, 8, 8, 40, 2, 16, 1>::construct();
}

#[test]
#[should_panic]
fn lanes_above_two_refused() {
    let _ = ICacheV2CL::<4, 2, 64, 4, 8, 8, 40, 3, 4, 2>::construct();
}

#[test]
fn single_version_unchanged() {
    // Explicit scalar construction: LANES=1, NUM_BANKS=1, TWB 4, ring 36.
    let mut ic = ICacheV2CL::<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>::construct();
    assert_eq!(ic.twb_free_query(), 4);
    let lanes = FetchReqLanes {
        reqs: [req(1, 0x1000), req(2, 0x1020)],
        count: 2,
    };
    assert_eq!(ic.icache_from_fetch(lanes), 1, "older lane only");
    assert_eq!(ic.state_bank_conflict_count, 0);
}
