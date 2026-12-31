//! Block-level tests for ICacheV2CL (VIPT instruction cache),
//! converted from `o3-block-tests/ICacheV2/test_icache_v2_cl.py`.

use nova::cl::types::{MMUFence, MMUFenceScope, MMU_FENCE_SFENCE_VMA};
use nova::cl::icache_v2::{
    bind_ic_inv_ack_sink, pure as ic_pure, FetchReqLanes, ICacheV2CL, IcInvAckSinkCL,
    FLUSH_TXN_ID,
};
use nova::cl::pl2_cache::IcPrefetchPush;
use nova::cl::types::{
    FetchToICacheReq, ICacheCheckStatus, ICacheFlushAck, ICacheFlushReq, ICacheLineRef,
    ICacheMaskSetReq, ICacheMaskSetResp, ICacheMemReq, ICacheMemResp, IcInvReq,
    ICacheToFetchResp, ITLBReq, ITLBResp, FETCH_TO_ICACHE_REQ_EMPTY, FLUSH_INVALIDATE_ALL,
    FLUSH_INVALIDATE_BY_RANGE, FLUSH_INVALIDATE_BY_VA, ICACHE_FAULT_INSTR_ACCESS,
    ICACHE_FAULT_INSTR_PAGE_FAULT, ICACHE_FAULT_NONE, ICACHE_FLUSH_ACK_EMPTY,
    ICACHE_FLUSH_REQ_EMPTY, ICACHE_LINE_REF_ALL, ICACHE_LINE_REF_EMPTY, ICACHE_MEM_REQ_EMPTY, ICACHE_TO_FETCH_RESP_EMPTY,
    ITLB_PERM_FULL,
    ITLB_REQ_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Bits, Caller, CompHandle, Pending, PendingBatch, Sim};

// ---- Test helpers & mock partners ----

#[cl_component]
struct FetchRespSink {
    #[state(default = [ICACHE_TO_FETCH_RESP_EMPTY; 32])]
    pub items: [ICacheToFetchResp; 32],
    #[state(default = 0)]
    pub len: usize,
    #[state(default = true)]
    pub accept: bool,
    #[pending]
    pub in_q: PendingBatch<ICacheToFetchResp, 32>,
}
impl FetchRespSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl FetchRespSink {
    #[callee(rdy = self.accept)]
    pub fn recv(&mut self, resp: ICacheToFetchResp) {
        self.in_q.push(resp);
    }
    #[commit]
    pub fn commit(&mut self) {
        for r in self.in_q.drain() {
            if self.len < 32 {
                self.items[self.len] = r;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct RevokeSink {
    #[state(default = [ICACHE_LINE_REF_EMPTY; 128])]
    pub items: [ICacheLineRef; 128],
    #[state(default = 0)]
    pub len: usize,
    #[state(default = true)]
    pub accept: bool,
    #[pending]
    pub in_q: PendingBatch<ICacheLineRef, 128>,
}
impl RevokeSink {
    fn construct() -> Self {
        Self::cl_new()
    }
    fn all(&self) -> Vec<ICacheLineRef> {
        let mut out = self.items[..self.len].to_vec();
        out.extend_from_slice(self.in_q.as_slice());
        out
    }
}
#[cl_impl]
impl RevokeSink {
    #[callee(rdy = self.accept)]
    pub fn recv(&mut self, lref: ICacheLineRef) {
        self.in_q.push(lref);
    }
    #[commit]
    pub fn commit(&mut self) {
        for r in self.in_q.drain() {
            if self.len < 128 {
                self.items[self.len] = r;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct MemReqSink {
    #[state(default = [ICACHE_MEM_REQ_EMPTY; 32])]
    pub items: [ICacheMemReq; 32],
    #[state(default = 0)]
    pub len: usize,
    #[state(default = true)]
    pub accept: bool,
    #[pending]
    pub in_q: PendingBatch<ICacheMemReq, 32>,
}
impl MemReqSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl MemReqSink {
    #[callee(rdy = self.accept)]
    pub fn recv(&mut self, req: ICacheMemReq) {
        self.in_q.push(req);
    }
    #[commit]
    pub fn commit(&mut self) {
        for r in self.in_q.drain() {
            if self.len < 32 {
                self.items[self.len] = r;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct FlushAckSink {
    #[state(default = [ICACHE_FLUSH_ACK_EMPTY; 16])]
    pub items: [ICacheFlushAck; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub in_q: PendingBatch<ICacheFlushAck, 16>,
}
impl FlushAckSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl FlushAckSink {
    #[callee]
    pub fn recv(&mut self, ack: ICacheFlushAck) {
        self.in_q.push(ack);
    }
    #[commit]
    pub fn commit(&mut self) {
        for a in self.in_q.drain() {
            if self.len < 16 {
                self.items[self.len] = a;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct ITLBReqSink {
    #[state(default = [ITLB_REQ_EMPTY; 32])]
    pub items: [ITLBReq; 32],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub in_q: PendingBatch<ITLBReq, 32>,
}
impl ITLBReqSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ITLBReqSink {
    #[callee]
    pub fn recv(&mut self, req: ITLBReq) {
        self.in_q.push(req);
    }
    #[commit]
    pub fn commit(&mut self) {
        for r in self.in_q.drain() {
            if self.len < 32 {
                self.items[self.len] = r;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct FenceReceiver {
    #[state(default = None)]
    accepted: Option<MMUFence>,
    #[state(default = 0)]
    busy: u8,
    #[pending]
    pending: Pending<MMUFence>,
}

#[cl_impl]
impl FenceReceiver {
    #[callee(rdy = self.busy == 0)]
    fn fence(&mut self, req: MMUFence) {
        self.pending.set(req);
    }

    #[commit]
    fn commit(&mut self) {
        if let Some(req) = self.pending.try_consume() {
            self.accepted = Some(req);
            self.busy = 4;
        } else if self.busy > 0 {
            self.busy -= 1;
        }
    }
}

fn distinct_line() -> Bits<512> {
    // Upper 32 bytes != lower 32 bytes.
    let lo = Bits::<512>::from_u128(0x0123_4567_89AB_CDEF_1111_2222_3333_4444);
    let hi = Bits::<512>::from_u128(0xFEDC_BA98_7654_3210_AAAA_BBBB_CCCC_DDDD) << 256;
    lo | hi
}

fn mk_fetch(txn_id: u16, vaddr: u64, size: usize) -> FetchToICacheReq {
    let mut r = FETCH_TO_ICACHE_REQ_EMPTY;
    r.valid = true;
    r.txn_id = txn_id;
    r.vaddr = vaddr;
    r.size = size;
    r
}

struct Harness {
    sim: Sim,
    dut: CompHandle<ICacheV2CL<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>>,
    fetch_sink: CompHandle<FetchRespSink>,
    mem_sink: CompHandle<MemReqSink>,
    flush_sink: CompHandle<FlushAckSink>,
    itlb_sink: CompHandle<ITLBReqSink>,
    fence_receiver: CompHandle<FenceReceiver>,
    /// Directory fanout sink; also the historical alias.
    revoke_sink: CompHandle<RevokeSink>,
    revoke_builder_sink: CompHandle<RevokeSink>,
    revoke_cache_sink: CompHandle<RevokeSink>,
    revoke_fetch_sink: CompHandle<RevokeSink>,
    ic_ack_sink: CompHandle<IcInvAckSinkCL>,
    fetch_in: Caller<FetchReqLanes, usize>,
    mask_in: Caller<ICacheMaskSetReq, ICacheMaskSetResp>,
    ic_inv_in: Caller<IcInvReq, ()>,
    pf_in: Caller<IcPrefetchPush, ()>,
    mem_in: Caller<ICacheMemResp, ()>,
    itlb_in: Caller<ITLBResp, ()>,
    flush_in: Caller<ICacheFlushReq, ()>,
    /// Test-side translation map: `(vaddr, paddr, fault, perm)`.
    va_map: Vec<(u64, u64, u16, u8)>,
    hold_txns: Vec<u16>,
    hold_all: bool,
    itlb_cursor: usize,
    held_itlb_reqs: Vec<ITLBReq>,
}

impl Harness {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let mut ic_comp = ICacheV2CL::<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>::construct();
        ic_comp.enable_trace_revoke();
        let dut = sim.add_named("icache_v2", ic_comp);
        let revoke_sink = sim.add_named("revoke_dir_sink", RevokeSink::construct());
        let revoke_builder_sink =
            sim.add_named("revoke_builder_sink", RevokeSink::construct());
        let revoke_cache_sink = sim.add_named("revoke_cache_sink", RevokeSink::construct());
        let revoke_fetch_sink = sim.add_named("revoke_fetch_sink", RevokeSink::construct());
        let ic_ack_sink = sim.add_named("ic_ack_sink", IcInvAckSinkCL::construct());
        bind_ic_inv_ack_sink(&dut, &ic_ack_sink);
        let fetch_sink = sim.add_named("fetch_sink", FetchRespSink::construct());
        let mem_sink = sim.add_named("mem_sink", MemReqSink::construct());
        let flush_sink = sim.add_named("flush_sink", FlushAckSink::construct());
        let itlb_sink = sim.add_named("itlb_sink", ITLBReqSink::construct());
        let fence_receiver = sim.add_named("fence_receiver", FenceReceiver::cl_new());

        {
            let mut d = dut.borrow_mut();
            bind(&mut d.icache_to_fetch, &fetch_sink, FetchRespSink::recv_ref());
            bind(&mut d.icache_to_fetch2, &fetch_sink, FetchRespSink::recv_ref());
            bind(&mut d.mem_req, &mem_sink, MemReqSink::recv_ref());
            bind(&mut d.flush_ack, &flush_sink, FlushAckSink::recv_ref());
            bind(&mut d.mmu_fence, &fence_receiver, FenceReceiver::fence_ref());
            bind(&mut d.itlb_req, &itlb_sink, ITLBReqSink::recv_ref());
            bind(&mut d.itlb_req2, &itlb_sink, ITLBReqSink::recv_ref());
            bind(&mut d.trace_revoke_out[0], &revoke_sink, RevokeSink::recv_ref());
            bind(
                &mut d.trace_revoke_builder_out[0],
                &revoke_builder_sink,
                RevokeSink::recv_ref(),
            );
            bind(
                &mut d.trace_revoke_cache_out[0],
                &revoke_cache_sink,
                RevokeSink::recv_ref(),
            );
            bind(
                &mut d.trace_revoke_fetch_out[0],
                &revoke_fetch_sink,
                RevokeSink::recv_ref(),
            );
        }

        type IC = ICacheV2CL<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>;
        let mut fetch_in = Caller::unbound();
        let mut mem_in = Caller::unbound();
        let mut itlb_in = Caller::unbound();
        let mut flush_in = Caller::unbound();
        let mut mask_in = Caller::unbound();
        let mut ic_inv_in = Caller::unbound();
        let mut pf_in = Caller::unbound();
        bind(&mut fetch_in, &dut, IC::icache_from_fetch_ref());
        bind(&mut mem_in, &dut, IC::mem_resp_ref());
        bind(&mut itlb_in, &dut, IC::itlb_resp_ref());
        bind(&mut flush_in, &dut, IC::flush_req_ref());
        bind(&mut mask_in, &dut, IC::set_trace_mask_ref());
        bind(&mut ic_inv_in, &dut, IC::ic_inv_req_ref());
        bind(&mut pf_in, &dut, IC::ic_prefetch_push_ref());
        sim.declare_external(&fetch_in);
        sim.declare_external(&mem_in);
        sim.declare_external(&itlb_in);
        sim.declare_external(&flush_in);
        sim.declare_external(&mask_in);
        sim.declare_external(&ic_inv_in);
        sim.declare_external(&pf_in);
        sim.elaborate().expect("elaborate ICacheV2CL");

        Harness {
            sim,
            dut,
            fetch_sink,
            mem_sink,
            flush_sink,
            itlb_sink,
            fence_receiver,
            revoke_sink,
            revoke_builder_sink,
            revoke_cache_sink,
            revoke_fetch_sink,
            ic_ack_sink,
            fetch_in,
            mask_in,
            ic_inv_in,
            pf_in,
            mem_in,
            itlb_in,
            flush_in,
            va_map: Vec::new(),
            hold_txns: Vec::new(),
            hold_all: false,
            itlb_cursor: 0,
            held_itlb_reqs: Vec::new(),
        }
    }

    fn set_revoke_accept(&mut self, accept: bool) {
        self.revoke_sink.borrow_mut().accept = accept;
        self.revoke_builder_sink.borrow_mut().accept = accept;
        self.revoke_cache_sink.borrow_mut().accept = accept;
        self.revoke_fetch_sink.borrow_mut().accept = accept;
    }

    fn map_va(&mut self, va: u64, pa: u64, fault: u16, perm: u8) {
        self.va_map.push((va, pa, fault, perm));
    }

    fn map_va_replace(&mut self, va: u64, pa: u64, fault: u16, perm: u8) {
        self.va_map.retain(|&(v, _, _, _)| v != va);
        self.va_map.push((va, pa, fault, perm));
    }
    fn translate_req(&self, req: ITLBReq) -> ITLBResp {
        for &(va, pa, fault, perm) in &self.va_map {
            if va == req.vaddr {
                return ITLBResp {
                    valid: true,
                    txn_id: req.txn_id,
                    paddr: pa,
                    perm,
                    fault,
                    fault_addr: if fault != 0 { req.vaddr } else { 0 },
                    fault_addr2: 0,
                    fault_inst: 0,
                };
            }
        }
        ITLBResp {
            valid: true,
            txn_id: req.txn_id,
            paddr: req.vaddr,
            perm: ITLB_PERM_FULL,
            fault: ICACHE_FAULT_NONE,
            fault_addr: 0,
            fault_addr2: 0,
            fault_inst: 0,
        }
    }

    fn preload_line(&mut self, vaddr: u64, paddr: u64, data: Bits<512>, way: usize) {
        // Banked arrays: both FT_SIZE halves, tag duplicated. This
        // harness is the single form (1 bank, 8 half-line sets).
        let ptag = ic_pure::extract_ptag(paddr, 6, 2);
        let line_va = vaddr & !63;
        let mut d = self.dut.borrow_mut();
        for c in 0..2usize {
            let hva = line_va + (c as u64) * 32;
            let bank = ic_pure::bank_index(hva, 1);
            let bset = ic_pure::bank_set(hva, 6, 4, 64, 1);
            d.state_tag_valid[bank][bset][way] = true;
            d.state_tag_ptag[bank][bset][way] = ptag;
            d.state_data[bank][bset][way] = ic_pure::line_half(data, c);
        }
    }

    fn collect_new_itlb_reqs(&mut self) -> Vec<ITLBReq> {
        let b = self.itlb_sink.borrow();
        let mut all = b.items[..b.len].to_vec();
        all.extend_from_slice(b.in_q.as_slice());
        let out = all[self.itlb_cursor..].to_vec();
        self.itlb_cursor = all.len();
        out
    }

    fn step_itlb_and_tick(&mut self) {
        let new_reqs = self.collect_new_itlb_reqs();
        let mut to_send: Option<ITLBResp> = None;
        for r in new_reqs {
            if self.hold_all || self.hold_txns.contains(&r.txn_id) {
                self.held_itlb_reqs.push(r);
            } else if to_send.is_none() {
                to_send = Some(self.translate_req(r));
            } else {
                self.held_itlb_reqs.push(r);
            }
        }
        if let Some(resp) = to_send {
            let it = self.itlb_in.clone();
            self.sim.tick_with(|| it.call(resp));
        } else {
            self.sim.tick();
        }
    }

    fn release_txn(&mut self, txn_id: u16) -> bool {
        self.hold_txns.retain(|&t| t != txn_id);
        if let Some(pos) = self.held_itlb_reqs.iter().position(|r| r.txn_id == txn_id) {
            let req = self.held_itlb_reqs.remove(pos);
            let resp = self.translate_req(req);
            let it = self.itlb_in.clone();
            self.sim.tick_with(|| it.call(resp));
            return true;
        }
        false
    }

    fn inject_fetch(&mut self, req: FetchToICacheReq) {
        let f = self.fetch_in.clone();
        self.sim.tick_with(|| { f.call(FetchReqLanes::single(req)); });
    }

    fn inject_mem_resp(&mut self, mshr_id: usize, data: Bits<512>, error: bool) {
        let m = self.mem_in.clone();
        self.sim.tick_with(|| {
            m.call(ICacheMemResp {
                valid: true,
                data,
                mshr_id,
                error,
            })
        });
    }

    fn run(&mut self, n: usize) {
        for _ in 0..n {
            self.step_itlb_and_tick();
        }
    }

    fn all_fetch_resps(&self) -> Vec<ICacheToFetchResp> {
        let b = self.fetch_sink.borrow();
        let mut out = b.items[..b.len].to_vec();
        out.extend_from_slice(b.in_q.as_slice());
        out
    }

    fn all_mem_reqs(&self) -> Vec<ICacheMemReq> {
        let b = self.mem_sink.borrow();
        let mut out = b.items[..b.len].to_vec();
        out.extend_from_slice(b.in_q.as_slice());
        out
    }

    fn all_flush_acks(&self) -> Vec<ICacheFlushAck> {
        let b = self.flush_sink.borrow();
        let mut out = b.items[..b.len].to_vec();
        out.extend_from_slice(b.in_q.as_slice());
        out
    }

    fn set_mask(&mut self, lref: ICacheLineRef, window_half: u8, granule: u8) -> bool {
        let m = self.mask_in.clone();
        let out = std::rc::Rc::new(std::cell::Cell::new(false));
        let out2 = out.clone();
        self.sim.tick_with(|| {
            let resp = m.call(ICacheMaskSetReq {
                valid: true,
                line_ref: lref,
                window_half,
                granule,
            });
            out2.set(resp.valid && resp.accepted);
        });
        self.sim.tick();
        out.get()
    }

    fn ic_inv(&mut self, line_addr: u64, snoop_id: u16) {
        let c = self.ic_inv_in.clone();
        self.sim.tick_with(|| {
            c.call(IcInvReq { space: 0, line_addr, snoop_id });
        });
    }

    fn prefetch(&mut self, line_addr: u64, data: [u8; 64], epoch: u64) {
        let c = self.pf_in.clone();
        self.sim.tick_with(|| {
            c.call(IcPrefetchPush { space: 0, line_addr, line_data: data, epoch });
        });
        self.sim.tick();
    }

    fn check_hit(&mut self, txn_id: u16, vaddr: u64) -> ICacheToFetchResp {
        let mut req = mk_fetch(txn_id, vaddr, 32);
        req.check_only = true;
        self.inject_fetch(req);
        self.await_resp(txn_id)
    }

    fn await_resp(&mut self, txn_id: u16) -> ICacheToFetchResp {
        for _ in 0..30 {
            if let Some(r) = self.all_fetch_resps().into_iter().find(|r| r.txn_id == txn_id) {
                return r;
            }
            self.step_itlb_and_tick();
        }
        panic!("timeout waiting for fetch resp txn_id={txn_id}");
    }
}

// ===========================================================================

// Tests
// ===========================================================================

#[test]
fn test_1_hit_upper_and_lower_windows() {
    let mut h = Harness::new(None);
    let line = distinct_line();
    h.preload_line(0x1000, 0x1000, line, 0);

    h.inject_fetch(mk_fetch(1, 0x1020, 32));
    assert!(h.all_fetch_resps().is_empty()); // not before translation!
    let r1 = h.await_resp(1);
    assert_eq!(r1.fault, ICACHE_FAULT_NONE);
    assert_eq!(
        r1.data,
        Bits::<512>::from_u128(0xFEDC_BA98_7654_3210_AAAA_BBBB_CCCC_DDDD)
    );
    assert_ne!(r1.data, line);

    h.inject_fetch(mk_fetch(2, 0x1000, 32));
    let r2 = h.await_resp(2);
    assert_eq!(
        r2.data,
        Bits::<512>::from_u128(0x0123_4567_89AB_CDEF_1111_2222_3333_4444)
    );
    assert_ne!(r1.data, r2.data);
}

#[test]
fn test_2_3_miss_phys_tag_synonym_and_coalescing() {
    let mut h = Harness::new(None);
    h.map_va(0x1000, 0x5000, 0, ITLB_PERM_FULL);
    h.map_va(0x9020, 0x5020, 0, ITLB_PERM_FULL);
    h.map_va(0x9000, 0x5000, 0, ITLB_PERM_FULL);
    h.map_va(0x1100, 0x5100, 0, ITLB_PERM_FULL);
    let line = distinct_line();

    // Two misses to same physical line + same width (32B) coalesce into 1 mem fetch!
    h.inject_fetch(mk_fetch(1, 0x1000, 32));
    h.run(2);
    h.inject_fetch(mk_fetch(2, 0x9020, 32));
    h.run(4);
    assert_eq!(h.all_mem_reqs().len(), 1);
    assert_eq!(h.all_mem_reqs()[0].paddr, 0x5000);
    assert_eq!(h.all_mem_reqs()[0].size, 64);

    h.inject_mem_resp(0, line, false);
    let r1 = h.await_resp(1);
    let r2 = h.await_resp(2);
    assert_eq!(
        r1.data,
        Bits::<512>::from_u128(0x0123_4567_89AB_CDEF_1111_2222_3333_4444)
    );
    assert_eq!(
        r2.data,
        Bits::<512>::from_u128(0xFEDC_BA98_7654_3210_AAAA_BBBB_CCCC_DDDD)
    );
    assert_ne!(r1.data, r2.data);

    // Synonym VA 0x9000 (-> PA 0x5000) hits the filled line with 0 new mem reqs!
    h.inject_fetch(mk_fetch(3, 0x9000, 32));
    let r3 = h.await_resp(3);
    assert_eq!(r3.data, ic_pure::extract_window(line, 0x1000, 32, 64));
    assert_eq!(h.all_mem_reqs().len(), 1);

    // Same set, different ptag (0x1100 -> 0x5100) misses!
    h.inject_fetch(mk_fetch(4, 0x1100, 32));
    h.run(4);
    assert_eq!(h.all_mem_reqs().len(), 2);
}

#[test]
fn test_4_late_translation_park_relookup_and_ooo() {
    let mut h = Harness::new(None);
    h.map_va(0x1000, 0x5000, 0, ITLB_PERM_FULL);
    h.map_va(0x9000, 0x5000, 0, ITLB_PERM_FULL);
    let line = distinct_line();

    // Hold txn 1 in TWB.
    h.hold_txns.push(1);
    h.inject_fetch(mk_fetch(1, 0x1000, 32));
    h.run(2);
    assert_eq!(h.all_mem_reqs().len(), 0);

    // Fill the line via txn 2 while txn 1 is parked.
    h.inject_fetch(mk_fetch(2, 0x9000, 32));
    h.run(4);
    h.inject_mem_resp(0, line, false);
    let r2 = h.await_resp(2);
    assert_eq!(r2.data, ic_pure::extract_window(line, 0x1000, 32, 64));

    // Release txn 1: fresh set read sees the fill and hits without another mem req!
    assert!(h.release_txn(1));
    let r1 = h.await_resp(1);
    assert_eq!(r1.data, ic_pure::extract_window(line, 0x1000, 32, 64));
    assert_eq!(h.all_mem_reqs().len(), 1);
}

#[test]
fn test_5_6_7_translation_perm_and_mem_error_faults() {
    let mut h = Harness::new(None);
    h.map_va(0x2000, 0, ICACHE_FAULT_INSTR_PAGE_FAULT, 0);
    h.map_va(0x3000, 0x3000, 0, 0x3); // R/W, no X
    h.map_va(0x1000, 0x5000, 0, ITLB_PERM_FULL);
    h.map_va(0x9020, 0x5020, 0, ITLB_PERM_FULL);

    // Translation fault -> mcause 12, no MSHR allocated.
    h.inject_fetch(mk_fetch(1, 0x2000, 32));
    let r1 = h.await_resp(1);
    assert_eq!(r1.fault, ICACHE_FAULT_INSTR_PAGE_FAULT);
    assert_eq!(r1.fault_addr, 0x2000);
    assert_eq!(h.dut.borrow().state_mshr_free_count, 4);

    // Execute-perm denial -> fault 1, no MSHR allocated.
    h.inject_fetch(mk_fetch(2, 0x3000, 32));
    let r2 = h.await_resp(2);
    assert_eq!(r2.fault, ICACHE_FAULT_INSTR_ACCESS);
    assert_eq!(r2.fault_addr, 0x3000);
    assert_eq!(h.dut.borrow().state_mshr_free_count, 4);

    // Memory error -> fault 1 to ALL coalesced waiters with their own vaddrs, MSHR freed.
    h.inject_fetch(mk_fetch(3, 0x1000, 32));
    h.run(2);
    h.inject_fetch(mk_fetch(4, 0x9020, 32));
    h.run(4);
    h.inject_mem_resp(0, Bits::<512>::ZERO, true);
    let r3 = h.await_resp(3);
    let r4 = h.await_resp(4);
    assert_eq!(r3.fault, ICACHE_FAULT_INSTR_ACCESS);
    assert_eq!(r3.fault_addr, 0x1000);
    assert_eq!(r4.fault, ICACHE_FAULT_INSTR_ACCESS);
    assert_eq!(r4.fault_addr, 0x9020);
    h.run(1);
    assert_eq!(h.dut.borrow().state_mshr_free_count, 4);
}

#[test]
#[should_panic(expected = "VIPT geometry violated")]
fn test_8_vipt_geometry_refused_at_construct() {
    // 128 sets * 64B = 8192 > 4096 -> IndexWidth(7) + BlockOffsetWidth(6) = 13 > 12.
    let _ = ICacheV2CL::<128, 2, 64, 4, 8, 4, 36>::construct();
}

#[test]
fn test_9_12_flush_types_and_inflight_fill_epoch() {
    // Part A: Type 1 (by VA) invalidates only matching ptag way + forwards VM context.
    {
        let mut h = Harness::new(None);
        h.map_va(0x1000, 0x5000, 0, ITLB_PERM_FULL);
        h.map_va(0x1100, 0x5100, 0, ITLB_PERM_FULL);
        let line = distinct_line();
        h.preload_line(0x1000, 0x5000, line, 0);
        h.preload_line(0x1100, 0x5100, line, 1);

        let mut freq = ICACHE_FLUSH_REQ_EMPTY;
        freq.valid = true;
        freq.flush_type = FLUSH_INVALIDATE_BY_VA;
        freq.vaddr = 0x1000;
        freq.cur_priv = 1;
        freq.satp = 0x8000_0000_0008_0123;
        let fl = h.flush_in.clone();
        h.sim.tick_with(|| fl.call(freq));
        h.run(6);
        assert_eq!(h.all_flush_acks().len(), 1);
        // Verify flushed way misses, sibling way survives.
        h.inject_fetch(mk_fetch(1, 0x1000, 32));
        h.run(4);
        assert_eq!(h.all_mem_reqs().len(), 1);
        h.inject_fetch(mk_fetch(2, 0x1100, 32));
        let r2 = h.await_resp(2);
        assert_eq!(r2.data, ic_pure::extract_window(line, 0x1000, 32, 64));
        assert_eq!(h.all_mem_reqs().len(), 1);
    }

    // Part B: Type 2 range flush.
    {
        let mut h = Harness::new(None);
        h.map_va(0x2000, 0x7000, 0, ITLB_PERM_FULL);
        h.map_va(0x3000, 0x8000, 0, ITLB_PERM_FULL);
        let line = distinct_line();
        h.preload_line(0x2000, 0x7000, line, 0);
        h.preload_line(0x3000, 0x8000, line, 1);

        let mut freq = ICACHE_FLUSH_REQ_EMPTY;
        freq.valid = true;
        freq.flush_type = FLUSH_INVALIDATE_BY_RANGE;
        freq.vaddr = 0x2000;
        freq.vaddr_end = 0x3000; // covers 0x2000 only
        let fl = h.flush_in.clone();
        h.sim.tick_with(|| fl.call(freq));
        h.run(8);
        assert_eq!(h.all_flush_acks().len(), 1);

        h.inject_fetch(mk_fetch(1, 0x2000, 32));
        h.run(4);
        assert_eq!(h.all_mem_reqs().len(), 1);
        h.inject_fetch(mk_fetch(2, 0x3000, 32));
        let r2 = h.await_resp(2);
        assert_eq!(r2.data, ic_pure::extract_window(line, 0x1000, 32, 64));
        assert_eq!(h.all_mem_reqs().len(), 1);
    }

    // Part C: Flush wins over in-flight fill (R1 + P4 Q5 MSHR-drain serialization).
    {
        let mut h = Harness::new(None);
        h.map_va(0x1000, 0x5000, 0, ITLB_PERM_FULL);
        let line = distinct_line();

        h.inject_fetch(mk_fetch(1, 0x1000, 32));
        h.run(4);
        assert_eq!(h.all_mem_reqs().len(), 1);
        let ep0 = h.dut.borrow().state_mshr[0].epoch;

        let mut freq = ICACHE_FLUSH_REQ_EMPTY;
        freq.valid = true;
        freq.flush_type = FLUSH_INVALIDATE_ALL;
        let fl = h.flush_in.clone();
        h.sim.tick_with(|| fl.call(freq));
        h.run(2);
        assert_eq!(h.dut.borrow().state_flush_epoch, ep0 + 1);
        assert!(h.all_flush_acks().is_empty()); // gated on MSHR drain!

        // Pre-fence fill answers waiter 1, skips install, drains MSHR -> flush_ack fires!
        h.inject_mem_resp(0, line, false);
        let r1 = h.await_resp(1);
        assert_eq!(r1.data, ic_pure::extract_window(line, 0x1000, 32, 64));
        h.run(2);
        assert_eq!(h.all_flush_acks().len(), 1);

        // Refetching 0x1000 MUST miss again (stale fill was never installed!).
        h.inject_fetch(mk_fetch(2, 0x1000, 32));
        h.run(4);
        assert_eq!(h.all_mem_reqs().len(), 2);
    }
}

#[test]
fn test_10_11_13_backpressure_plru_reserved_id_seed_and_trace() {
    // Reserved FLUSH_TXN_ID and valid=false ignored; PLRU evicts way 0 on 3rd fill into set 0.
    let mut h = Harness::new(None);
    h.map_va(0x1000, 0x5000, 0, ITLB_PERM_FULL);
    h.map_va(0x1100, 0x5100, 0, ITLB_PERM_FULL);
    h.map_va(0x1200, 0x5200, 0, ITLB_PERM_FULL);
    let line = distinct_line();

    // Ignored presentations:
    h.inject_fetch(mk_fetch(FLUSH_TXN_ID, 0x1000, 32));
    h.inject_fetch(FETCH_TO_ICACHE_REQ_EMPTY);
    h.run(2);
    assert!(h.all_mem_reqs().is_empty());

    // 3 fills into set 0: ways 0 (0x50), 1 (0x51), then evict way 0 -> 0x52!
    for (i, va) in [0x1000u64, 0x1100, 0x1200].into_iter().enumerate() {
        h.inject_fetch(mk_fetch((i + 1) as u16, va, 32));
        h.run(4);
        h.inject_mem_resp(0, line, false);
        let _ = h.await_resp((i + 1) as u16);
        h.run(1);
    }
    assert_eq!(h.dut.borrow().state_tag_ptag[0][0][0], 0x52);
    assert_eq!(h.dut.borrow().state_tag_ptag[0][0][1], 0x51);

    // TWB-full backpressure:
    h.hold_all = true;
    for t in 10..14u16 {
        h.inject_fetch(mk_fetch(t, 0x1000 + ((t as u64 - 10) << 6), 32));
        h.run(1);
    }
    assert!(!h.fetch_in.rdy());

    // Reset + FST trace smoke + seed invariance.
    let path = std::env::temp_dir().join("nova_icache_v2_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    assert_eq!(h.dut.borrow().state_mshr_free_count, 4);
    assert!(h.fetch_in.rdy());
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}


#[test]
fn flush_ack_waits_for_the_named_fence_to_finish() {
    let mut h = Harness::new(Some(12));
    let fence = MMUFence {
        form: MMU_FENCE_SFENCE_VMA,
        scope: MMUFenceScope { addr: Some(0x5000), asid: Some(7), vmid: None },
    };
    let mut flush = ICACHE_FLUSH_REQ_EMPTY;
    flush.valid = true;
    flush.fence_form = fence.form + 1;
    flush.fence_scope_addr = fence.scope.addr;
    flush.fence_scope_asid = fence.scope.asid;
    flush.fence_scope_vmid = fence.scope.vmid;
    let request = h.flush_in.clone();
    h.sim.tick_with(|| request.call(flush));

    for _ in 0..8 {
        if h.fence_receiver.borrow().accepted.is_some() {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(h.fence_receiver.borrow().accepted, Some(fence));
    for _ in 0..4 {
        assert!(h.all_flush_acks().is_empty());
        h.sim.tick();
    }
    for _ in 0..4 {
        h.sim.tick();
    }
    assert_eq!(h.all_flush_acks().len(), 1);
    assert!(h.all_flush_acks()[0].flush_ack);
}

#[test]
fn b27_b30_interface_widths() {
    assert_eq!(FETCH_TO_ICACHE_REQ_EMPTY.size, 32);
    let mut r = mk_fetch(1, 0x1000, 0xFF);
    r.tid = 0x1F; r.cur_priv = 0xFF;
    let n = ic_pure::normalize_fetch_req(r);
    assert_eq!((n.tid, n.cur_priv, n.size), (0xF, 3, 63));
    let line = distinct_line();
    let hi = ic_pure::extract_window(line, 0x1020, 32, 64);
    assert_eq!(hi, line >> 256);
    let mut m = nova::cl::types::ICACHE_MEM_RESP_EMPTY;
    m.data = line; m.mshr_id = 0xFF;
    let m = ic_pure::normalize_mem_resp(m, 4);
    assert_eq!(m.mshr_id, 3);
    assert_eq!(m.data, line);
}


#[test]
fn f14_exact_range_and_empty_range() {
    let mut h = Harness::new(None);
    h.map_va(0x2000, 0x7000, 0, ITLB_PERM_FULL);
    for (va, pa) in [(0x2100u64, 0x7100u64), (0x2140, 0x7140), (0x2F00, 0x7F00)] {
        h.map_va(va, pa, 0, ITLB_PERM_FULL);
        h.preload_line(va, pa, distinct_line(), 0);
    }
    let mut freq = ICACHE_FLUSH_REQ_EMPTY;
    freq.valid = true;
    freq.flush_type = FLUSH_INVALIDATE_BY_RANGE;
    freq.vaddr = 0x2100;
    freq.vaddr_end = 0x2140;
    let fl = h.flush_in.clone();
    h.sim.tick_with(|| fl.call(freq));
    h.run(8);
    assert_eq!(h.all_flush_acks().len(), 1);
    h.inject_fetch(mk_fetch(1, 0x2100, 32));
    h.run(4);
    assert_eq!(h.all_mem_reqs().len(), 1, "covered line invalidated");
    for (txn, va) in [(2u16, 0x2140u64), (3, 0x2F00)] {
        h.inject_fetch(mk_fetch(txn, va, 32));
        let r = h.await_resp(txn);
        assert_eq!(r.fault, ICACHE_FAULT_NONE);
    }
    assert_eq!(h.all_mem_reqs().len(), 1, "uncovered lines survive");
    h.inject_mem_resp(0, distinct_line(), false);
    h.run(2);
    // Empty range: no-op ack.
    let mut freq = ICACHE_FLUSH_REQ_EMPTY;
    freq.valid = true;
    freq.flush_type = FLUSH_INVALIDATE_BY_RANGE;
    freq.vaddr = 0x2140;
    freq.vaddr_end = 0x2140;
    let fl = h.flush_in.clone();
    h.sim.tick_with(|| fl.call(freq));
    h.run(4);
    assert_eq!(h.all_flush_acks().len(), 2);
    h.inject_fetch(mk_fetch(4, 0x2140, 32));
    assert_eq!(h.await_resp(4).fault, ICACHE_FAULT_NONE);
    assert_eq!(h.all_mem_reqs().len(), 1);
}

#[test]
fn f15_epoch_void_and_retranslate() {
    let mut h = Harness::new(None);
    h.map_va(0x1000, 0x5000, 0, ITLB_PERM_FULL);
    h.hold_txns.push(1);
    h.inject_fetch(mk_fetch(1, 0x1000, 32));
    h.run(2);
    let mut freq = ICACHE_FLUSH_REQ_EMPTY;
    freq.valid = true;
    freq.flush_type = FLUSH_INVALIDATE_ALL;
    let fl = h.flush_in.clone();
    h.sim.tick_with(|| fl.call(freq));
    h.run(4);
    assert_eq!(h.all_flush_acks().len(), 1);
    // Pre-epoch translation arrives (old PA), then mapping changes;
    // retranslation must fetch the fresh PA.
    assert!(h.release_txn(1));
    h.map_va_replace(0x1000, 0x6000, 0, ITLB_PERM_FULL);
    h.run(6);
    assert_eq!(h.all_mem_reqs().len(), 1);
    assert_eq!(h.all_mem_reqs()[0].paddr, 0x6000, "fresh translation, not stale 0x5000");
}

#[test]
fn f11_one_response_per_cycle_and_f17_stored_victim() {
    let mut h = Harness::new(None);
    h.map_va(0x1000, 0x5000, 0, ITLB_PERM_FULL);
    h.map_va(0x9020, 0x5020, 0, ITLB_PERM_FULL);
    h.inject_fetch(mk_fetch(1, 0x1000, 32));
    h.run(2);
    h.inject_fetch(mk_fetch(2, 0x9020, 32));
    h.run(4);
    assert_eq!(h.all_mem_reqs().len(), 1);
    // Victim stored at allocation (repl 0 -> way 0); move repl before fill.
    h.dut.borrow_mut().state_repl_bits[0] = 1;
    h.inject_mem_resp(0, distinct_line(), false);
    let after_fill = h.all_fetch_resps().len();
    assert!(after_fill <= 1, "at most one response in fill cycle, got {after_fill}");
    let _ = h.await_resp(1);
    let _ = h.await_resp(2);
    assert!(h.dut.borrow().state_tag_valid[0][0][0], "stored victim way 0 installed");
    assert!(!h.dut.borrow().state_tag_valid[0][0][1], "fill-time victim way 1 untouched");
}

#[test]
fn f19_issued_only_on_send() {
    let mut h = Harness::new(None);
    h.mem_sink.borrow_mut().accept = false;
    h.inject_fetch(mk_fetch(1, 0x1000, 32));
    h.run(6);
    assert!(h.all_mem_reqs().is_empty());
    assert!(!h.dut.borrow().state_mshr[0].issued, "not issued while ready low");
    h.mem_sink.borrow_mut().accept = true;
    h.run(3);
    assert_eq!(h.all_mem_reqs().len(), 1, "fetch sends exactly once when ready rises");
    assert!(h.dut.borrow().state_mshr[0].issued);
}

#[test]
fn f1_f2_configurable_geometry_and_refusals() {
    // No-alias constraint holds (3+5<=12); other params configurable.
    let _ = ICacheV2CL::<8, 4, 32, 2, 4, 2, 10, 1, 1, 8>::construct();
    let _ = ICacheV2CL::<1, 1, 64, 1, 1, 1, 2, 1, 1, 2>::construct();
}
#[test]
#[should_panic(expected = "NUM_MSHRS")]
fn f2_non_pow2_mshrs_refused() {
    let _ = ICacheV2CL::<4, 2, 64, 3, 8, 4, 36>::construct();
}
#[test]
#[should_panic(expected = "RESP_DEPTH")]
fn f2_small_response_ring_refused() {
    let _ = ICacheV2CL::<4, 2, 64, 4, 8, 4, 35>::construct();
}
#[test]
#[should_panic(expected = "protocol violation, flush form 3")]
fn f20_flush_form3_asserts() {
    let mut h = Harness::new(None);
    let mut freq = ICACHE_FLUSH_REQ_EMPTY;
    freq.valid = true;
    freq.flush_type = 3;
    let fl = h.flush_in.clone();
    h.sim.tick_with(|| fl.call(freq));
}
#[test]
#[should_panic(expected = "unknown txn_id")]
fn f20_unknown_translation_asserts() {
    let mut h = Harness::new(None);
    let it = h.itlb_in.clone();
    h.sim.tick_with(|| it.call(ITLBResp {
        valid: true, txn_id: 77, paddr: 0x1000, perm: ITLB_PERM_FULL,
        fault: 0, fault_addr: 0, fault_addr2: 0, fault_inst: 0,
    }));
    h.run(2);
}
#[test]
#[should_panic(expected = "protocol violation")]
fn f4_misaligned_request_asserts() {
    let mut h = Harness::new(None);
    h.inject_fetch(mk_fetch(1, 0x1008, 32));
}

#[test]
fn f17_parked_priority_and_skid() {
    let mut h = Harness::new(None);
    let line = distinct_line();
    h.preload_line(0x1000, 0x1000, line, 0);
    h.preload_line(0x1100, 0x1100, line, 1);
    // Parked translated entry (txn 9, hit) already in TWB.
    {
        let mut d = h.dut.borrow_mut();
        d.state_twb[0].valid = true;
        d.state_twb[0].txn_id = 9;
        d.state_twb[0].vaddr = 0x1000;
        d.state_twb[0].size = 32;
        d.state_twb[0].translated = true;
        d.state_twb[0].paddr = 0x1000;
        d.state_twb[0].epoch = 0;
        d.state_twb[0].seq = 0;
    }
    h.inject_fetch(mk_fetch(2, 0x1100, 32));
    // Parked txn9 resolves in the accept cycle, before txn2 translation.
    let resps = h.all_fetch_resps();
    assert_eq!(resps.len(), 1);
    assert_eq!(resps[0].txn_id, 9, "parked resolves before new response");
    let r2 = h.await_resp(2);
    assert_eq!(r2.fault, ICACHE_FAULT_NONE);
}

#[test]
fn fe7_check_only_miss_no_mshr_and_check_hit_line_ref_gen() {
    let mut h = Harness::new(None);
    h.map_va(0x2000, 0x2000, 0, ITLB_PERM_FULL);

    // 1. Check-only miss: returns CheckMiss immediately without allocating MSHR or issuing mem req.
    let mut r_miss = mk_fetch(10, 0x2000, 32);
    r_miss.check_only = true;
    h.inject_fetch(r_miss);
    let resp_m = h.await_resp(10);
    assert_eq!(resp_m.check_status, ICacheCheckStatus::CheckMiss);
    assert!(!resp_m.line_ref.valid);
    assert_eq!(h.mem_sink.borrow().len, 0, "check-only miss must not allocate MSHR");

    // 2. Preload line, then check-only hit returns CheckHit + valid line_ref without reading data.
    let line = distinct_line();
    h.preload_line(0x2000, 0x2000, line, 0);
    let mut r_hit = mk_fetch(11, 0x2000, 32);
    r_hit.check_only = true;
    h.inject_fetch(r_hit);
    let resp_h = h.await_resp(11);
    assert_eq!(resp_h.check_status, ICacheCheckStatus::CheckHit);
    assert!(resp_h.line_ref.valid);
    assert_eq!(resp_h.data, Bits::<512>::ZERO, "check-only hit must not return data array contents");
}

#[test]
fn fe7_set_trace_mask_and_backinv_emits_line_ref_revoke() {
    use nova::cl::trace_directory::{TraceDirectoryCL, TraceDirInstallReq, TRACE_DIR_INSTALL_REQ_EMPTY};
    use nova::cl::types::IcInvReq;

    type IC = ICacheV2CL<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>;
    let mut sim = Sim::new();
    let mut ic_comp = IC::construct();
    ic_comp.enable_trace_revoke();
    let dut = sim.add_named("icache", ic_comp);
    let fetch_sink = sim.add_named("fetch_sink", FetchRespSink::construct());
    let mem_sink = sim.add_named("mem_sink", MemReqSink::construct());
    let flush_sink = sim.add_named("flush_sink", FlushAckSink::construct());
    let itlb_sink = sim.add_named("itlb_sink", ITLBReqSink::construct());
    let fence_receiver = sim.add_named("fence_rx", FenceReceiver::cl_new());
    let tdir = sim.add_named("tdir", TraceDirectoryCL::<128, 4, 4, 2>::construct());
    let revoke_sink = sim.add_named("revoke_sink", RevokeSink::construct());
    let inv_ack = sim.add_named("inv_ack", IcInvAckSinkCL::construct());
    bind_ic_inv_ack_sink(&dut, &inv_ack);
    {
        let mut d = dut.borrow_mut();
        bind(&mut d.icache_to_fetch, &fetch_sink, FetchRespSink::recv_ref());
        bind(&mut d.icache_to_fetch2, &fetch_sink, FetchRespSink::recv_ref());
        bind(&mut d.mem_req, &mem_sink, MemReqSink::recv_ref());
        bind(&mut d.flush_ack, &flush_sink, FlushAckSink::recv_ref());
        bind(&mut d.mmu_fence, &fence_receiver, FenceReceiver::fence_ref());
        bind(&mut d.itlb_req, &itlb_sink, ITLBReqSink::recv_ref());
        bind(&mut d.itlb_req2, &itlb_sink, ITLBReqSink::recv_ref());
        bind(
            &mut d.trace_revoke_out[0],
            &tdir,
            TraceDirectoryCL::<128, 4, 4, 2>::invalidate_line_ref_ref(),
        );
        bind(&mut d.trace_revoke_builder_out[0], &revoke_sink, RevokeSink::recv_ref());
        bind(&mut d.trace_revoke_cache_out[0], &revoke_sink, RevokeSink::recv_ref());
        bind(&mut d.trace_revoke_fetch_out[0], &revoke_sink, RevokeSink::recv_ref());
    }

    let mut fetch_in: Caller<FetchReqLanes, usize> = Caller::unbound();
    let mut itlb_in: Caller<ITLBResp, ()> = Caller::unbound();
    let mut call_set_mask: Caller<ICacheMaskSetReq, ICacheMaskSetResp> = Caller::unbound();
    let mut call_ic_inv: Caller<IcInvReq, ()> = Caller::unbound();
    bind(&mut fetch_in, &dut, IC::icache_from_fetch_ref());
    bind(&mut itlb_in, &dut, IC::itlb_resp_ref());
    bind(&mut call_set_mask, &dut, IC::set_trace_mask_ref());
    bind(&mut call_ic_inv, &dut, IC::ic_inv_req_ref());
    sim.declare_external(&fetch_in);
    sim.declare_external(&itlb_in);
    sim.declare_external(&call_set_mask);
    sim.declare_external(&call_ic_inv);
    sim.elaborate().expect("elaborate FE-7 ICache + TraceDirectoryCL");

    // Preload line at 0x2000 into way 0 (both halves for 64B line, 1 bank).
    let line = distinct_line();
    let index = ic_pure::extract_index(0x2000, 6, 4);
    let ptag = ic_pure::extract_ptag(0x2000, 6, 2);
    {
        let mut d = dut.borrow_mut();
        for c in 0..2 {
            let va = 0x2000u64 + (c * 32) as u64;
            let bset = ic_pure::bank_set(va, 6, 4, 64, 1);
            d.state_tag_valid[0][bset][0] = true;
            d.state_tag_ptag[0][bset][0] = ptag;
            d.state_data[0][bset][0] = ic_pure::line_half(line, c);
        }
        let _ = index;
    }

    // Issue check_only hit to obtain live line_ref.
    let mut r_hit = mk_fetch(20, 0x2000, 32);
    r_hit.check_only = true;
    let lanes = FetchReqLanes { reqs: [r_hit, FETCH_TO_ICACHE_REQ_EMPTY], count: 1 };
    sim.tick_with(|| {
        let _ = fetch_in.call(lanes);
    });
    sim.tick_with(|| {
        itlb_in.call(ITLBResp {
            valid: true,
            txn_id: 20,
            paddr: 0x2000,
            perm: ITLB_PERM_FULL,
            fault: 0,
            fault_addr: 0,
            fault_addr2: 0,
            fault_inst: 0,
        });
    });
    for _ in 0..3 {
        sim.tick();
    }
    let resp_h = fetch_sink.borrow().items[0];
    assert_eq!(resp_h.txn_id, 20);
    assert_eq!(resp_h.check_status, ICacheCheckStatus::CheckHit);
    assert!(resp_h.line_ref.valid);
    let lref = resp_h.line_ref;

    // Seed matching entry in TraceDirectoryCL and register trace_mask in ICache.
    let mut dreq: TraceDirInstallReq = TRACE_DIR_INSTALL_REQ_EMPTY;
    dreq.start_pc = 0x2000;
    dreq.tid = 0;
    dreq.bank0_count = 1;
    dreq.path.ft_count = 1;
    dreq.path.line_refs[0] = lref;
    let (eidx, _ver) = tdir.borrow_mut().install_alloc(dreq);
    sim.tick_with(|| {
        let resp = call_set_mask.call(ICacheMaskSetReq {
            valid: true,
            line_ref: lref,
            window_half: 0,
            granule: 0,
        });
        assert!(resp.accepted, "mask-set on a live ref must be accepted");
    });
    sim.tick();
    assert!(tdir.borrow().entries[eidx].valid);

    // Back-invalidate physical line 0x2000 -> ICache bumps gen and emits trace_revoke_out -> revokes TraceDirectoryCL entry.
    sim.tick_with(|| {
        call_ic_inv.call(IcInvReq {
            space: 0,
            line_addr: 0x2000,
            snoop_id: 7,
        });
    });
    for _ in 0..4 {
        sim.tick();
    }
    assert!(
        !tdir.borrow().entries[eidx].valid,
        "back-invalidation must revoke matching line_ref entry in TraceDirectoryCL"
    );
}


#[test]
fn finding1_fill_waiter_resp_carries_installed_line_ref() {
    let mut h = Harness::new(None);
    h.map_va(0x1000, 0x5000, 0, ITLB_PERM_FULL);
    h.map_va(0x1020, 0x5020, 0, ITLB_PERM_FULL);
    h.map_va(0x1100, 0x5100, 0, ITLB_PERM_FULL);
    let line = distinct_line();

    // Two coalesced waiters on one miss: both fill responses must
    // carry the installed line reference (ICache spec 4.8b: a data
    // response without a live installation cannot authorize capture).
    h.inject_fetch(mk_fetch(1, 0x1000, 32));
    h.run(2);
    h.inject_fetch(mk_fetch(2, 0x1020, 32));
    h.run(4);
    assert_eq!(h.all_mem_reqs().len(), 1);
    let mid = h.all_mem_reqs()[0].mshr_id;
    h.inject_mem_resp(mid, line, false);
    let r1 = h.await_resp(1);
    let r2 = h.await_resp(2);
    assert!(r1.line_ref.valid, "fill waiter response must carry a valid line_ref");
    assert!(r2.line_ref.valid, "coalesced waiter response must carry a valid line_ref");
    assert_eq!(r1.line_ref, r2.line_ref, "waiters on one fill name one installation");

    // A later check-only hit names the same installed identity.
    let mut r_chk = mk_fetch(3, 0x1000, 32);
    r_chk.check_only = true;
    h.inject_fetch(r_chk);
    let r3 = h.await_resp(3);
    assert_eq!(r3.check_status, ICacheCheckStatus::CheckHit);
    assert_eq!(r3.line_ref, r1.line_ref, "check hit must name the fill installation");

    // An error fill installs nothing: the response ref stays empty.
    h.inject_fetch(mk_fetch(4, 0x1100, 32));
    h.run(4);
    assert_eq!(h.all_mem_reqs().len(), 2);
    let mid2 = h.all_mem_reqs()[1].mshr_id;
    h.inject_mem_resp(mid2, line, true);
    let r4 = h.await_resp(4);
    assert_ne!(r4.fault, ICACHE_FAULT_NONE);
    assert!(!r4.line_ref.valid, "error/no-install response must keep an empty line_ref");
}

#[test]
fn finding1_flush_va_range_all_revoke_trace_ref_and_refill_gen_differs() {
    use nova::cl::trace_directory::{TraceDirectoryCL, TraceDirInstallReq, TRACE_DIR_INSTALL_REQ_EMPTY};

    type IC = ICacheV2CL<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>;
    let mut sim = Sim::new();
    let mut ic_comp = IC::construct();
    ic_comp.enable_trace_revoke();
    let dut = sim.add_named("icache", ic_comp);
    let fetch_sink = sim.add_named("fetch_sink", FetchRespSink::construct());
    let mem_sink = sim.add_named("mem_sink", MemReqSink::construct());
    let flush_sink = sim.add_named("flush_sink", FlushAckSink::construct());
    let itlb_sink = sim.add_named("itlb_sink", ITLBReqSink::construct());
    let fence_receiver = sim.add_named("fence_rx", FenceReceiver::cl_new());
    let tdir = sim.add_named("tdir", TraceDirectoryCL::<128, 4, 4, 2>::construct());
    let revoke_sink = sim.add_named("revoke_sink", RevokeSink::construct());
    let inv_ack = sim.add_named("inv_ack", IcInvAckSinkCL::construct());
    bind_ic_inv_ack_sink(&dut, &inv_ack);
    {
        let mut d = dut.borrow_mut();
        bind(&mut d.icache_to_fetch, &fetch_sink, FetchRespSink::recv_ref());
        bind(&mut d.icache_to_fetch2, &fetch_sink, FetchRespSink::recv_ref());
        bind(&mut d.mem_req, &mem_sink, MemReqSink::recv_ref());
        bind(&mut d.flush_ack, &flush_sink, FlushAckSink::recv_ref());
        bind(&mut d.mmu_fence, &fence_receiver, FenceReceiver::fence_ref());
        bind(&mut d.itlb_req, &itlb_sink, ITLBReqSink::recv_ref());
        bind(&mut d.itlb_req2, &itlb_sink, ITLBReqSink::recv_ref());
        bind(
            &mut d.trace_revoke_out[0],
            &tdir,
            TraceDirectoryCL::<128, 4, 4, 2>::invalidate_line_ref_ref(),
        );
        bind(&mut d.trace_revoke_builder_out[0], &revoke_sink, RevokeSink::recv_ref());
        bind(&mut d.trace_revoke_cache_out[0], &revoke_sink, RevokeSink::recv_ref());
        bind(&mut d.trace_revoke_fetch_out[0], &revoke_sink, RevokeSink::recv_ref());
    }
    let mut fetch_in: Caller<FetchReqLanes, usize> = Caller::unbound();
    let mut itlb_in: Caller<ITLBResp, ()> = Caller::unbound();
    let mut mem_in: Caller<ICacheMemResp, ()> = Caller::unbound();
    let mut flush_in: Caller<ICacheFlushReq, ()> = Caller::unbound();
    let mut call_set_mask: Caller<ICacheMaskSetReq, ICacheMaskSetResp> = Caller::unbound();
    bind(&mut fetch_in, &dut, IC::icache_from_fetch_ref());
    bind(&mut itlb_in, &dut, IC::itlb_resp_ref());
    bind(&mut mem_in, &dut, IC::mem_resp_ref());
    bind(&mut flush_in, &dut, IC::flush_req_ref());
    bind(&mut call_set_mask, &dut, IC::set_trace_mask_ref());
    sim.declare_external(&fetch_in);
    sim.declare_external(&itlb_in);
    sim.declare_external(&mem_in);
    sim.declare_external(&flush_in);
    sim.declare_external(&call_set_mask);
    sim.elaborate().expect("elaborate finding1 flush revoke");

    // Preload three lines in sets 0, 1, 2 (way 0), identity mapped.
    let line = distinct_line();
    let vas = [0x2000u64, 0x2040, 0x2080];
    {
        let mut d = dut.borrow_mut();
        for va in vas {
            let ptag = ic_pure::extract_ptag(va, 6, 2);
            for c in 0..2 {
                let hva = va + (c * 32) as u64;
                let bset = ic_pure::bank_set(hva, 6, 4, 64, 1);
                d.state_tag_valid[0][bset][0] = true;
                d.state_tag_ptag[0][bset][0] = ptag;
                d.state_data[0][bset][0] = ic_pure::line_half(line, c);
            }
        }
    }

    // Check-only hit each line, publish a directory entry naming its
    // ref, and register the trace mask.
    let mut lrefs = [nova::cl::types::ICACHE_LINE_REF_EMPTY; 3];
    let mut eidxs = [0usize; 3];
    for (i, va) in vas.iter().enumerate() {
        let txn = 20 + i as u16;
        let mut req = mk_fetch(txn, *va, 32);
        req.check_only = true;
        let lanes = FetchReqLanes { reqs: [req, FETCH_TO_ICACHE_REQ_EMPTY], count: 1 };
        sim.tick_with(|| {
            let _ = fetch_in.call(lanes);
        });
        sim.tick_with(|| {
            itlb_in.call(ITLBResp {
                valid: true, txn_id: txn, paddr: *va, perm: ITLB_PERM_FULL,
                fault: 0, fault_addr: 0, fault_addr2: 0, fault_inst: 0,
            });
        });
        for _ in 0..3 {
            sim.tick();
        }
        let resp = fetch_sink.borrow().items[i];
        assert_eq!(resp.txn_id, txn);
        assert_eq!(resp.check_status, ICacheCheckStatus::CheckHit);
        assert!(resp.line_ref.valid);
        lrefs[i] = resp.line_ref;
        let mut dreq: TraceDirInstallReq = TRACE_DIR_INSTALL_REQ_EMPTY;
        dreq.start_pc = *va;
        dreq.tid = 0;
        dreq.bank0_count = 1;
        dreq.path.ft_count = 1;
        dreq.path.line_refs[0] = resp.line_ref;
        let (eidx, _ver) = tdir.borrow_mut().install_alloc(dreq);
        eidxs[i] = eidx;
    }
    sim.tick_with(|| {
        for lref in lrefs {
            let resp = call_set_mask.call(ICacheMaskSetReq {
                valid: true,
                line_ref: lref,
                window_half: 0,
                granule: 0,
            });
            assert!(resp.accepted, "mask-set on a live ref must be accepted");
        }
    });
    sim.tick();
    for eidx in eidxs {
        assert!(tdir.borrow().entries[eidx].valid);
    }

    // VA flush of line A revokes only A's trace reference.
    let mut fl = ICACHE_FLUSH_REQ_EMPTY;
    fl.valid = true;
    fl.flush_type = FLUSH_INVALIDATE_BY_VA;
    fl.vaddr = 0x2000;
    sim.tick_with(|| flush_in.call(fl));
    sim.tick();
    sim.tick_with(|| {
        itlb_in.call(ITLBResp {
            valid: true, txn_id: FLUSH_TXN_ID, paddr: 0x2000, perm: ITLB_PERM_FULL,
            fault: 0, fault_addr: 0, fault_addr2: 0, fault_inst: 0,
        });
    });
    for _ in 0..8 {
        sim.tick();
    }
    assert!(!tdir.borrow().entries[eidxs[0]].valid, "VA flush must revoke the affected trace ref");
    assert!(tdir.borrow().entries[eidxs[1]].valid, "VA flush must not revoke other lines");
    assert!(tdir.borrow().entries[eidxs[2]].valid, "VA flush must not revoke other lines");

    // Range flush covering only line B revokes only B.
    let mut fl = ICACHE_FLUSH_REQ_EMPTY;
    fl.valid = true;
    fl.flush_type = FLUSH_INVALIDATE_BY_RANGE;
    fl.vaddr = 0x2040;
    fl.vaddr_end = 0x2080;
    sim.tick_with(|| flush_in.call(fl));
    sim.tick();
    sim.tick_with(|| {
        itlb_in.call(ITLBResp {
            valid: true, txn_id: FLUSH_TXN_ID, paddr: 0x2000, perm: ITLB_PERM_FULL,
            fault: 0, fault_addr: 0, fault_addr2: 0, fault_inst: 0,
        });
    });
    for _ in 0..8 {
        sim.tick();
    }
    assert!(!tdir.borrow().entries[eidxs[1]].valid, "range flush must revoke the affected trace ref");
    assert!(tdir.borrow().entries[eidxs[2]].valid, "range flush must not revoke lines outside the range");

    // Flush-all revokes the remaining line C.
    let mut fl = ICACHE_FLUSH_REQ_EMPTY;
    fl.valid = true;
    fl.flush_type = FLUSH_INVALIDATE_ALL;
    sim.tick_with(|| flush_in.call(fl));
    for _ in 0..8 {
        sim.tick();
    }
    assert!(!tdir.borrow().entries[eidxs[2]].valid, "flush-all must revoke trace refs");

    // Refill line A: the new installation has a different generation,
    // so a pre-flush trace can never check-hit against it.
    let lanes = FetchReqLanes::single(mk_fetch(30, 0x2000, 32));
    sim.tick_with(|| {
        let _ = fetch_in.call(lanes);
    });
    sim.tick_with(|| {
        itlb_in.call(ITLBResp {
            valid: true, txn_id: 30, paddr: 0x2000, perm: ITLB_PERM_FULL,
            fault: 0, fault_addr: 0, fault_addr2: 0, fault_inst: 0,
        });
    });
    for _ in 0..4 {
        sim.tick();
    }
    assert_eq!(mem_sink.borrow().len, 1, "refill must miss after flush");
    let mid = mem_sink.borrow().items[0].mshr_id;
    sim.tick_with(|| {
        mem_in.call(ICacheMemResp { valid: true, data: line, mshr_id: mid, error: false });
    });
    for _ in 0..4 {
        sim.tick();
    }
    let mut req = mk_fetch(31, 0x2000, 32);
    req.check_only = true;
    let lanes = FetchReqLanes { reqs: [req, FETCH_TO_ICACHE_REQ_EMPTY], count: 1 };
    sim.tick_with(|| {
        let _ = fetch_in.call(lanes);
    });
    sim.tick_with(|| {
        itlb_in.call(ITLBResp {
            valid: true, txn_id: 31, paddr: 0x2000, perm: ITLB_PERM_FULL,
            fault: 0, fault_addr: 0, fault_addr2: 0, fault_inst: 0,
        });
    });
    for _ in 0..4 {
        sim.tick();
    }
    let sink = fetch_sink.borrow();
    let chk = sink.items[sink.len - 1];
    assert_eq!(chk.txn_id, 31);
    assert_eq!(chk.check_status, ICacheCheckStatus::CheckHit);
    assert!(chk.line_ref.valid);
    assert_ne!(chk.line_ref, lrefs[0], "refilled line must not match the pre-flush trace ref");
    assert_ne!(chk.line_ref.gen, lrefs[0].gen, "flush plus refill must advance the generation");
}

#[test]
fn finding2_mask_window_granule_fold_or_failure_and_response_mask() {
    let mut h = Harness::new(None);
    let line = distinct_line();
    h.preload_line(0x2000, 0x2000, line, 0);

    // Check hit before any mask-set: mask field present and zero,
    // reference usable.
    let r0 = h.check_hit(20, 0x2000);
    assert_eq!(r0.check_status, ICacheCheckStatus::CheckHit);
    assert!(r0.line_ref.valid && r0.line_ref_usable);
    assert_eq!(r0.trace_mask, 0, "no start recorded yet");
    let lref = r0.line_ref;

    // Window 0: granule 1 (PC[2:1]=01, PC[4:3]=00) sets bit 1;
    // granule 5 (PC[2:1]=01, PC[4:3]=01) folds to bit 0.
    assert!(h.set_mask(lref, 0, 1), "live mask-set must be accepted");
    assert!(h.set_mask(lref, 0, 5), "live mask-set must be accepted");
    // Window 1 is a separate 4-bit mask: granule 2 sets bit 2 there.
    assert!(h.set_mask(lref, 1, 2), "live mask-set must be accepted");

    // Failure return: stale generation, bad window, bad granule.
    let mut stale = lref;
    stale.gen = stale.gen.wrapping_add(1);
    assert!(!h.set_mask(stale, 0, 3), "stale ref mask-set must fail");
    assert!(!h.set_mask(lref, 2, 0), "window outside the line must fail");
    assert!(!h.set_mask(lref, 0, 16), "granule outside the window must fail");

    // OR merge stands; failed sets changed nothing. Response mask
    // names the selected window on check and data responses.
    let r1 = h.check_hit(21, 0x2000);
    assert_eq!(r1.trace_mask, 0b0011, "window 0 mask is the OR of folded starts");
    let r2 = h.check_hit(22, 0x2020);
    assert_eq!(r2.trace_mask, 0b0100, "window 1 mask is separate");
    assert_eq!(r2.line_ref, lref, "one generation across both windows");
    h.inject_fetch(mk_fetch(23, 0x2000, 32));
    let r3 = h.await_resp(23);
    assert_eq!(r3.trace_mask, 0b0011, "data response carries the window mask");
    assert!(r3.line_ref_usable);

    // A trace victim never clears a shared bit: hits and further
    // mask-sets only OR; the bit stands until the occupant changes.
    assert!(h.set_mask(lref, 0, 1));
    let r4 = h.check_hit(24, 0x2000);
    assert_eq!(r4.trace_mask, 0b0011);
}

#[test]
fn finding2_generation_8bit_wrap_drains_before_reuse() {
    let mut h = Harness::new(None);
    let line = distinct_line();
    h.preload_line(0x2000, 0x2000, line, 0);
    // Drive the resident generation to the 8-bit maximum.
    {
        let mut d = h.dut.borrow_mut();
        for c in 0..2 {
            let bset = ic_pure::bank_set(0x2000 + (c as u64) * 32, 6, 4, 64, 1);
            d.state_line_gen[0][bset][0] = 255;
        }
    }
    let r0 = h.check_hit(20, 0x2000);
    assert_eq!(r0.line_ref.gen, 255, "generation is 8 bits, not 4");
    assert!(h.set_mask(r0.line_ref, 0, 0));

    // Hold revocation delivery: the wrap must not reuse gen 1
    // until the broadcast drain is delivered.
    h.set_revoke_accept(false);
    h.ic_inv(0x2000, 7);
    h.run(4);
    assert_eq!(h.dut.borrow().state_revoke_count, 2, "per-line revoke plus wrap broadcast queued");
    // Refill the line while the drain is held: the new occupant
    // issues no usable reference (generation 0) and mask-set fails.
    h.inject_fetch(mk_fetch(21, 0x2000, 32));
    h.run(4);
    assert_eq!(h.all_mem_reqs().len(), 1);
    let mid = h.all_mem_reqs()[0].mshr_id;
    h.inject_mem_resp(mid, line, false);
    let r1 = h.await_resp(21);
    assert!(
        !r1.line_ref.valid || !r1.line_ref_usable,
        "no generation reuse before the wrap drain is delivered"
    );
    let r2 = h.check_hit(22, 0x2000);
    assert_eq!(r2.check_status, ICacheCheckStatus::CheckHit);
    assert!(
        !r2.line_ref.valid || !r2.line_ref_usable,
        "check hit during wrap drain carries no usable reference"
    );

    // Release the drain: broadcast reaches every fanout consumer,
    // then generation 1 is reused for the resident occupant.
    h.set_revoke_accept(true);
    h.run(4);
    assert_eq!(h.dut.borrow().state_revoke_count, 0);
    assert!(
        h.revoke_sink.borrow().all().contains(&ICACHE_LINE_REF_ALL),
        "wrap drain is a broadcast invalidation"
    );
    let r3 = h.check_hit(23, 0x2000);
    assert!(r3.line_ref.valid && r3.line_ref_usable);
    assert_eq!(r3.line_ref.gen, 1, "generation 1 reused only after drain");
    assert!(h.set_mask(r3.line_ref, 0, 0), "mask-set works after drain");
}

#[test]
fn finding2_lossless_revoke_queue_backpressure_and_flush() {
    let mut h = Harness::new(None);
    let line = distinct_line();
    // Hold every revocation consumer. Fill the revoke queue with
    // 16 per-line revocations (depth 16): each round installs a
    // referenced line and back-invalidates it.
    h.set_revoke_accept(false);
    for i in 0..16u8 {
        h.preload_line(0x2000, 0x2000, line, 0);
        {
            let mut d = h.dut.borrow_mut();
            for c in 0..2 {
                let bset = ic_pure::bank_set(0x2000 + (c as u64) * 32, 6, 4, 64, 1);
                d.state_line_gen[0][bset][0] = i + 1;
                d.state_trace_mask[0][bset][0] = 0;
            }
        }
        let r = h.check_hit(20 + i as u16, 0x2000);
        assert!(h.set_mask(r.line_ref, 0, 0));
        h.ic_inv(0x2000, i as u16);
        h.run(3);
    }
    assert_eq!(
        h.dut.borrow().state_revoke_count, 16,
        "revoke queue holds every revocation, none dropped"
    );

    // Queue full: a further back-invalidation of a referenced
    // line waits (no ack, line stays) instead of dropping its
    // revocation. A flush-all likewise waits to apply.
    h.preload_line(0x2000, 0x2000, line, 0);
    {
        let mut d = h.dut.borrow_mut();
        for c in 0..2 {
            let bset = ic_pure::bank_set(0x2000 + (c as u64) * 32, 6, 4, 64, 1);
            d.state_line_gen[0][bset][0] = 40;
            d.state_trace_mask[0][bset][0] = 0;
        }
    }
    let r = h.check_hit(60, 0x2000);
    assert!(h.set_mask(r.line_ref, 0, 0));
    h.ic_inv(0x2000, 99);
    h.run(4);
    let bset0 = ic_pure::bank_set(0x2000, 6, 4, 64, 1);
    assert!(
        h.dut.borrow().state_tag_valid[0][bset0][0],
        "ic_inv waits for revoke room instead of dropping the revocation"
    );

    // Release consumers: queue drains in order, the held
    // invalidation then applies and its revocation follows.
    h.set_revoke_accept(true);
    h.run(24);
    assert_eq!(h.dut.borrow().state_revoke_count, 0);
    assert!(
        !h.dut.borrow().state_tag_valid[0][bset0][0],
        "held ic_inv applies after the queue drains"
    );
    // Each of the four fanout consumers receives all 17
    // revocations, in order, exactly once.
    for sink in [
        &h.revoke_sink,
        &h.revoke_builder_sink,
        &h.revoke_cache_sink,
        &h.revoke_fetch_sink,
    ] {
        let delivered = sink.borrow().all();
        assert_eq!(delivered.len(), 17, "every revocation reaches every consumer");
        assert_eq!(delivered[0].gen, 1);
        assert_eq!(delivered[16].gen, 40, "revocations stay in order");
    }
}

#[test]
fn finding2_flush_all_broadcast_revokes_every_referenced_line() {
    let mut h = Harness::new(None);
    let line = distinct_line();
    // Reference every resident line (4 sets x 2 ways).
    let mut txn = 20u16;
    for set in 0..4u64 {
        for way in 0..2usize {
            let va = 0x2000 + set * 64 + (way as u64) * 0x1000;
            h.preload_line(va, va, line, way);
            let r = h.check_hit(txn, va);
            txn += 1;
            assert!(r.line_ref.valid);
            assert!(h.set_mask(r.line_ref, 0, 0));
        }
    }
    let mut fl = ICACHE_FLUSH_REQ_EMPTY;
    fl.valid = true;
    fl.flush_type = FLUSH_INVALIDATE_ALL;
    let fl_in = h.flush_in.clone();
    h.sim.tick_with(|| fl_in.call(fl));
    h.run(6);
    assert_eq!(h.all_flush_acks().len(), 1, "flush-all completes");
    let delivered = h.revoke_sink.borrow().all();
    assert!(
        delivered.contains(&ICACHE_LINE_REF_ALL),
        "flush-all revokes by broadcast, covering every referenced line"
    );
    assert_eq!(h.dut.borrow().state_revoke_count, 0, "broadcast drains");
}

#[test]
fn finding2_stalled_ring_response_ref_unusable_after_ic_inv() {
    let mut h = Harness::new(None);
    let line = distinct_line();
    h.preload_line(0x2000, 0x2000, line, 0);
    let r0 = h.check_hit(20, 0x2000);
    assert!(h.set_mask(r0.line_ref, 0, 0));

    // Stall the response ring: Fetch does not accept.
    h.fetch_sink.borrow_mut().accept = false;
    h.inject_fetch(mk_fetch(21, 0x2000, 32));
    h.run(4);
    assert_eq!(h.dut.borrow().state_resp_count, 1, "response held in the ring");
    assert_eq!(h.all_fetch_resps().len(), 1, "only the earlier check response delivered");

    // Back-invalidate while the response is stalled.
    h.ic_inv(0x2000, 7);
    h.run(4);

    // Release: the held response keeps txn/data/line_ref stable
    // but its reference is marked unusable separately.
    h.fetch_sink.borrow_mut().accept = true;
    let r1 = h.await_resp(21);
    assert_eq!(r1.line_ref, r0.line_ref, "held response reference stays stable");
    assert!(!r1.line_ref_usable, "reference marked unusable after ic_inv");
    assert_ne!(r1.data, Bits::<512>::ZERO, "held response data stays stable");
}


// Finding 6: a prefetch refresh of a resident line is the same
// occupant. It updates the bytes and keeps generation, trace mask,
// and the live line reference. It sends no revocation.
#[test]
fn finding6_prefetch_resident_refresh_keeps_ref_mask_and_sends_no_revoke() {
    let mut h = Harness::new(None);
    let line = distinct_line();
    h.preload_line(0x2000, 0x2000, line, 0);
    let r0 = h.check_hit(20, 0x2000);
    assert!(r0.line_ref.valid && r0.line_ref_usable);
    assert!(h.set_mask(r0.line_ref, 0, 0));
    let revokes_before = h.revoke_sink.borrow().all().len();
    let epoch = h.dut.borrow().state_flush_epoch;
    h.prefetch(0x2000, [0xA5; 64], epoch);
    h.run(3);
    assert_eq!(
        h.revoke_sink.borrow().all().len(),
        revokes_before,
        "resident refresh must not revoke the live reference"
    );
    let r1 = h.check_hit(21, 0x2000);
    assert_eq!(r1.line_ref, r0.line_ref, "resident refresh keeps the generation");
    assert!(r1.line_ref_usable);
    assert_ne!(r1.trace_mask, 0, "resident refresh keeps the trace mask");
    assert!(h.set_mask(r0.line_ref, 0, 1), "old reference stays live");
    // Refreshed bytes are the resident bytes now.
    h.inject_fetch(mk_fetch(22, 0x2000, 32));
    let r2 = h.await_resp(22);
    assert_eq!(r2.data, Bits::<512>::from_u128(0xA5A5_A5A5_A5A5_A5A5_A5A5_A5A5_A5A5_A5A5)
        | (Bits::<512>::from_u128(0xA5A5_A5A5_A5A5_A5A5_A5A5_A5A5_A5A5_A5A5) << 128));
}

// Finding 6: a stale-epoch push and a push for a line under
// back-invalidation install nothing. A fresh push for a new line
// installs and is then check-hit resident.
#[test]
fn finding6_prefetch_epoch_and_ic_inv_suppress_install() {
    let mut h = Harness::new(None);
    let epoch = h.dut.borrow().state_flush_epoch;
    h.prefetch(0x2000, [0x11; 64], epoch.wrapping_add(1));
    h.run(2);
    let mut chk = mk_fetch(20, 0x2000, 32);
    chk.check_only = true;
    h.inject_fetch(chk);
    let r0 = h.await_resp(20);
    assert_eq!(r0.check_status, ICacheCheckStatus::CheckMiss, "stale epoch installs nothing");
    assert!(!r0.line_ref.valid && !r0.line_ref_usable);
    // Fresh epoch installs.
    h.prefetch(0x2000, [0x22; 64], epoch);
    h.run(2);
    let r1 = h.check_hit(21, 0x2000);
    assert_eq!(r1.check_status, ICacheCheckStatus::CheckHit);
    assert!(r1.line_ref.valid && r1.line_ref_usable);
    // Back-invalidate, then a same-epoch push in the suppression
    // window must not resurrect the line.
    // A push presented in the back-invalidation cycle loses.
    // A later push is a new copy and may install.
    {
        let inv = h.ic_inv_in.clone();
        let pf = h.pf_in.clone();
        h.sim.tick_with(|| {
            inv.call(IcInvReq { space: 0, line_addr: 0x2000, snoop_id: 7 });
            pf.call(IcPrefetchPush {
                space: 0,
                line_addr: 0x2000,
                line_data: [0x33; 64],
                epoch,
            });
        });
    }
    h.run(4);
    let mut chk2 = mk_fetch(22, 0x2000, 32);
    chk2.check_only = true;
    h.inject_fetch(chk2);
    let r2 = h.await_resp(22);
    assert_eq!(r2.check_status, ICacheCheckStatus::CheckMiss, "ic_inv suppression wins over prefetch");
}

// Finding 5: the flush port carries the flattened fence form and
// scope fields of ICache spec 3.5. Form 1 is a virtual-memory
// fence. The MMU neighbour receives form 0 with the same scope.
#[test]
fn finding5_flush_port_flattened_fence_fields_reach_mmu() {
    let mut h = Harness::new(Some(12));
    let mut flush = ICACHE_FLUSH_REQ_EMPTY;
    flush.valid = true;
    flush.fence_form = 1;
    flush.fence_scope_addr = Some(0x5000);
    flush.fence_scope_asid = Some(7);
    flush.fence_scope_vmid = None;
    let request = h.flush_in.clone();
    h.sim.tick_with(|| request.call(flush));
    for _ in 0..8 {
        if h.fence_receiver.borrow().accepted.is_some() { break; }
        h.sim.tick();
    }
    assert_eq!(
        h.fence_receiver.borrow().accepted,
        Some(MMUFence {
            form: MMU_FENCE_SFENCE_VMA,
            scope: MMUFenceScope { addr: Some(0x5000), asid: Some(7), vmid: None },
        })
    );
    h.run(8);
    assert_eq!(h.all_flush_acks().len(), 1, "ack follows fence completion");
}

// Finding 5: a fence on a by-VA flush is a protocol violation.
// It must assert, never drop silently.
#[test]
#[should_panic(expected = "fence")] fn finding5_fence_on_va_flush_asserts() {
    let mut h = Harness::new(None);
    let mut flush = ICACHE_FLUSH_REQ_EMPTY;
    flush.valid = true;
    flush.flush_type = FLUSH_INVALIDATE_BY_VA;
    flush.vaddr = 0x2000;
    flush.fence_form = 1;
    let request = h.flush_in.clone();
    h.sim.tick_with(|| request.call(flush));
    h.run(4);
}

// Finding 5: a fence on a range flush is a protocol violation.
#[test]
#[should_panic(expected = "fence")] fn finding5_fence_on_range_flush_asserts() {
    let mut h = Harness::new(None);
    let mut flush = ICACHE_FLUSH_REQ_EMPTY;
    flush.valid = true;
    flush.flush_type = FLUSH_INVALIDATE_BY_RANGE;
    flush.vaddr = 0x2000;
    flush.vaddr_end = 0x3000;
    flush.fence_form = 3;
    flush.fence_scope_vmid = Some(2);
    let request = h.flush_in.clone();
    h.sim.tick_with(|| request.call(flush));
    h.run(4);
}

// Finding 7 UVM residue: the revocation fanout enable is a
// composition contract, not resettable state. A reset cycle
// after composition must not disable revocation.
#[test]
fn finding7_revoke_enable_survives_reset() {
    let mut h = Harness::new(None);
    h.sim.tick_reset();
    let line = distinct_line();
    h.preload_line(0x2000, 0x2000, line, 0);
    let r0 = h.check_hit(20, 0x2000);
    assert!(h.set_mask(r0.line_ref, 0, 0));
    h.ic_inv(0x2000, 7);
    h.run(4);
    assert!(
        h.revoke_sink.borrow().all().contains(&r0.line_ref),
        "revocation still delivers after a reset cycle"
    );
}

// ICache spec 4.8b rows T8/T11: revocation delivery is
// per-fanout lossless. With the Fetch consumer stalled, no
// consumer receives a partial delivery and the queue head does
// not pop; the invalidation still wins immediately (ack sent,
// check-only misses, mask-set on the dead reference fails), so
// no older copy can become usable before delivery. On release,
// directory, builder, trace-cache, and Fetch each receive the
// same reference exactly once and the queue empties.
#[test]
fn t8_t11_revocation_fanout_head_pops_only_when_all_accept() {
    let mut h = Harness::new(None);
    let line = distinct_line();
    h.preload_line(0x2000, 0x2000, line, 0);
    let r0 = h.check_hit(20, 0x2000);
    assert!(r0.line_ref.valid && r0.line_ref_usable);
    assert!(h.set_mask(r0.line_ref, 0, 0));

    // Stall only the Fetch fanout consumer.
    h.revoke_fetch_sink.borrow_mut().accept = false;
    h.ic_inv(0x2000, 7);
    h.run(4);

    // Invalidation wins before delivery: ack is out, the line
    // is gone, and the dead reference authorizes nothing.
    assert_eq!(h.ic_ack_sink.borrow().state_count, 1, "ic_inv ack sent");
    let r1 = h.check_hit(21, 0x2000);
    assert_eq!(
        r1.check_status,
        ICacheCheckStatus::CheckMiss,
        "no older copy usable after invalidation, delivery or not"
    );
    assert!(
        !h.set_mask(r0.line_ref, 0, 1),
        "mask-set recheck rejects the dead reference (publication loses)"
    );

    // No partial delivery; head retained.
    assert_eq!(h.dut.borrow().state_revoke_count, 1, "head does not pop");
    for sink in [
        &h.revoke_sink,
        &h.revoke_builder_sink,
        &h.revoke_cache_sink,
        &h.revoke_fetch_sink,
    ] {
        assert_eq!(
            sink.borrow().all().len(),
            0,
            "no fanout consumer receives before all accept"
        );
    }

    // Release: every consumer receives the same reference once.
    h.revoke_fetch_sink.borrow_mut().accept = true;
    h.run(4);
    assert_eq!(h.dut.borrow().state_revoke_count, 0, "queue empties");
    for sink in [
        &h.revoke_sink,
        &h.revoke_builder_sink,
        &h.revoke_cache_sink,
        &h.revoke_fetch_sink,
    ] {
        assert_eq!(
            sink.borrow().all(),
            vec![r0.line_ref],
            "each fanout consumer receives the revocation exactly once"
        );
    }
}
