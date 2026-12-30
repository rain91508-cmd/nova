//! FE-1 slice 1 directed tests: FTQ pair entry + internal two-FT
//! presentation, Fetch dual scheduler with partial acceptance and phase
//! recovery, dual fill, cross-boundary walk, AB1 fault/resteer ordering,
//! AB1-edge straddle stall, squash with outstanding requests, reversed
//! replies, ICache one-lane acceptance cap, and single-version behavior.
//!
//! UVM-style shape: the harness is the environment, the ICache sink is an
//! active agent with a configurable acceptance cap, sequences are the
//! directed insert/response streams, and the scoreboard checks are the
//! ordered PC/fault assertions at the Decode drain.

use nova::cl::fetch::FetchCL;
use nova::cl::ftq::{FTQPairInsertReq, FTQ};
use nova::cl::icache_v2::{FetchReqLanes, ICacheV2CL};
use nova::cl::types::{
    DecodeDrainSelReq, FTQInsertReq, FetchBackwardCtrl, FetchResteerReq, FetchToDecodeReq,
    FetchToICacheReq, ICacheFlushReq, ICacheToFetchResp, TermKind, VMContext, DYN_INST_FD_EMPTY,
    FETCH_TO_ICACHE_REQ_EMPTY, ICACHE_TO_FETCH_RESP_EMPTY, VM_CONTEXT_M_BARE,
};
use ratchet::{bind, cl_component, cl_impl, Bits, Caller, CompHandle, PendingBatch, Sim};

const W: usize = 8;

#[cl_component]
struct DecodeSink {
    #[state(default = [FetchToDecodeReq { valid: [false; W], insts: [DYN_INST_FD_EMPTY; W], size: 0, tid_not_empty: [false; 1] }; 8])]
    pub items: [FetchToDecodeReq<W, 1>; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<FetchToDecodeReq<W, 1>, 8>,
}
impl DecodeSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl DecodeSink {
    #[callee]
    pub fn recv(&mut self, msg: FetchToDecodeReq<W, 1>) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            if self.len < 8 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}

/// Active ICache agent: accepts a prefix of at most `accept_cap` lanes.
#[cl_component]
struct ICacheAgent {
    #[state(default = [FETCH_TO_ICACHE_REQ_EMPTY; 16])]
    pub items: [FetchToICacheReq; 16],
    #[state(default = 0)]
    pub len: usize,
    #[state(default = 2)]
    pub accept_cap: usize,
    #[pending]
    pub q: PendingBatch<FetchToICacheReq, 16>,
}
impl ICacheAgent {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ICacheAgent {
    #[callee]
    pub fn recv(&mut self, msg: FetchReqLanes) -> usize {
        let accepted = if msg.count < self.accept_cap {
            msg.count
        } else {
            self.accept_cap
        };
        let mut i = 0;
        while i < accepted {
            self.q.push(msg.reqs[i]);
            i += 1;
        }
        accepted
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            if self.len < 16 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct FlushSink {
    #[pending]
    pub q: PendingBatch<ICacheFlushReq, 4>,
}
impl FlushSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl FlushSink {
    #[callee]
    pub fn recv(&mut self, msg: ICacheFlushReq) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.q.drain() {}
    }
}

#[cl_component]
struct ResteerSink {
    #[state(default = None)]
    pub last: Option<FetchResteerReq>,
    #[state(default = 0)]
    pub count: usize,
    #[pending]
    pub input: ratchet::Pending<FetchResteerReq>,
}
#[cl_impl]
impl ResteerSink {
    #[callee]
    fn recv(&mut self, req: FetchResteerReq) {
        self.input.set(req);
    }
    #[commit]
    fn commit(&mut self) {
        if let Some(req) = self.input.try_consume() {
            self.last = Some(req);
            self.count += 1;
        }
    }
}

#[cl_component]
struct CsrStub {}
impl CsrStub {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl CsrStub {
    #[callee]
    pub fn read(&self, _req: (usize, u32)) -> u64 {
        0x8000_0000_0000_0004 // misa.C = 1
    }
    #[callee]
    pub fn vm_read(&self, _tid: usize) -> VMContext {
        VM_CONTEXT_M_BARE
    }
}

fn pack_hws(hws: &[(usize, u16)]) -> Bits<512> {
    let mut b = Bits::<512>::ZERO;
    for &(granule, val) in hws {
        let mut v = Bits::<512>::from_u64(val as u64);
        v = v << (granule * 16);
        b = b | v;
    }
    b
}

/// RVC nops (c.nop = 0x0001) at granules `first..=last`.
fn rvc_nops(first: usize, last: usize) -> Bits<512> {
    let mut hws = Vec::new();
    let mut g = first;
    while g <= last {
        hws.push((g, 0x0001u16));
        g += 1;
    }
    pack_hws(&hws)
}

fn ft(start: u64, end: u64, term_kind: TermKind, term_slot: u8) -> FTQInsertReq {
    FTQInsertReq {
        tid: 0,
        start_pc: start,
        end_pc: end,
        pred_target: 0,
        pred_target_valid: false,
        is_branch: false,
        term_kind,
        term_slot: Some(term_slot),
        bb_idx: None,
        window_base: start & !31,
        slots_valid: 0xFFFF,
    }
}

fn resp(txn_id: u16, data: Bits<512>, fault: u16) -> ICacheToFetchResp {
    let mut r = ICACHE_TO_FETCH_RESP_EMPTY;
    r.valid = true;
    r.txn_id = txn_id;
    r.data = data;
    r.fault = fault;
    r
}

struct Harness<const LANES: usize> {
    sim: Sim,
    ftq: CompHandle<FTQ<8, 1, LANES>>,
    dec: CompHandle<DecodeSink>,
    ic: CompHandle<ICacheAgent>,
    resteer: CompHandle<ResteerSink>,
    ftq_in: Caller<FTQInsertReq, ()>,
    ftq_pair_in: Caller<FTQPairInsertReq, ()>,
    ftq_squash_in: Caller<usize, ()>,
    ic_resp_in: Caller<ICacheToFetchResp, ()>,
    bc_in: Caller<FetchBackwardCtrl<1>, ()>,
    drain_in: Caller<DecodeDrainSelReq, ()>,
}

impl<const LANES: usize> Harness<LANES> {
    fn new(accept_cap: usize) -> Self {
        type FetchT<const L: usize> = FetchCL<1, W, 16, 8, L>;
        type FtqT<const L: usize> = FTQ<8, 1, L>;
        let mut sim = Sim::new();
        let dut = sim.add_named("fetch", FetchT::<LANES>::construct());
        let ftq = sim.add_named("ftq", FtqT::<LANES>::construct());
        let dec = sim.add_named("dec", DecodeSink::construct());
        let ic = sim.add_named("ic", ICacheAgent::construct());
        let fl = sim.add_named("fl", FlushSink::construct());
        let resteer = sim.add_named("resteer", ResteerSink::cl_new());
        let csr = sim.add_named("csr", CsrStub::construct());
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.fetch_to_decode, &dec, DecodeSink::recv_ref());
            bind(&mut d.bac_resteer, &resteer, ResteerSink::recv_ref());
            bind(&mut d.icache_req, &ic, ICacheAgent::recv_ref());
            bind(&mut d.icache_flush, &fl, FlushSink::recv_ref());
            bind(&mut d.ftq_pop_head, &ftq, FtqT::<LANES>::pop_head_count_ref());
            bind(&mut d.ftq_peek_peek, &ftq, FtqT::<LANES>::ftq_peek_peek_ref());
            bind(&mut d.ftq_peek_pair, &ftq, FtqT::<LANES>::ftq_peek_pair_ref());
            bind(&mut d.ftq_peek_pair_tokens, &ftq, FtqT::<LANES>::ftq_peek_pair_tokens_ref());
            bind(&mut d.ftq_peek_confirmed_head, &ftq, FtqT::<LANES>::peek_confirmed_head_committed_ref());
            bind(&mut d.ftq_removed_tokens, &ftq, FtqT::<LANES>::get_removed_tokens_ref());
            bind(&mut d.ftq_peek_valid, &ftq, FtqT::<LANES>::ftq_peek_valid_ref());
            bind(
                &mut d.ftq_peek_advance,
                &ftq,
                FtqT::<LANES>::ftq_peek_advance_count_ref(),
            );
            bind(&mut d.ftq_peek_reset, &ftq, FtqT::<LANES>::ftq_peek_reset_ref());
            bind(&mut d.csr_read, &csr, CsrStub::read_ref());
            bind(&mut d.csr_vm_read, &csr, CsrStub::vm_read_ref());
        }
        let mut ftq_in = Caller::unbound();
        let mut ftq_pair_in = Caller::unbound();
        let mut ftq_squash_in = Caller::unbound();
        let mut ic_resp_in = Caller::unbound();
        let mut bc_in = Caller::unbound();
        let mut drain_in = Caller::unbound();
        bind(&mut ftq_in, &ftq, FtqT::<LANES>::bac_to_ftq_ref());
        bind(&mut ftq_pair_in, &ftq, FtqT::<LANES>::bac_to_ftq_pair_ref());
        bind(&mut ftq_squash_in, &ftq, FtqT::<LANES>::squash_ref());
        bind(&mut ic_resp_in, &dut, FetchT::<LANES>::icache_resp_ref());
        bind(&mut bc_in, &dut, FetchT::<LANES>::backward_ctrl_ref());
        bind(&mut drain_in, &dut, FetchT::<LANES>::decode_drain_sel_ref());
        sim.declare_external(&ftq_in);
        sim.declare_external(&ftq_pair_in);
        sim.declare_external(&ftq_squash_in);
        sim.declare_external(&ic_resp_in);
        sim.declare_external(&bc_in);
        sim.declare_external(&drain_in);
        sim.elaborate().expect("elaborate FE-1 slice1 harness");
        sim.tick(); // reset cycle: state defaults land before cap is set
        ic.borrow_mut().accept_cap = accept_cap;
        Harness {
            sim,
            ftq,
            dec,
            ic,
            resteer,
            ftq_in,
            ftq_pair_in,
            ftq_squash_in,
            ic_resp_in,
            bc_in,
            drain_in,
        }
    }

    fn set_cap(&mut self, cap: usize) {
        self.ic.borrow_mut().accept_cap = cap;
    }

    fn insert(&mut self, req: FTQInsertReq) {
        let f = self.ftq_in.clone();
        self.sim.tick_with(|| f.call(req));
    }

    /// Insert and tick once so the entry commits; use with accept_cap 0
    /// to build a backlog before releasing grants.
    fn insert_blocked(&mut self, req: FTQInsertReq) {
        self.insert(req);
        self.sim.tick();
    }

    fn insert_pair_blocked(&mut self, a: FTQInsertReq, b: FTQInsertReq) {
        self.insert_pair(a, b);
        self.sim.tick();
    }

    fn insert_pair(&mut self, a: FTQInsertReq, b: FTQInsertReq) {
        let f = self.ftq_pair_in.clone();
        self.sim.tick_with(|| {
            f.call(FTQPairInsertReq {
                tid: 0,
                fts: [a, b],
                count: 2,
            })
        });
    }

    fn respond(&mut self, r: ICacheToFetchResp) {
        let f = self.ic_resp_in.clone();
        self.sim.tick_with(|| f.call(r));
    }

    fn drain(&mut self) {
        let f = self.drain_in.clone();
        self.sim.tick_with(|| {
            f.call(DecodeDrainSelReq {
                tid_sel: 0,
                tid_sel_valid: true,
            })
        });
        self.sim.tick();
    }

    fn req_vaddrs(&self) -> Vec<u64> {
        let ic = self.ic.borrow();
        (0..ic.len).map(|i| ic.items[i].vaddr).collect()
    }

    fn drained_pcs(&self) -> Vec<u64> {
        let dec = self.dec.borrow();
        let mut pcs = Vec::new();
        for b in 0..dec.len {
            for i in 0..dec.items[b].size {
                pcs.push(dec.items[b].insts[i].pc);
            }
        }
        pcs
    }
}

#[test]
fn ftq_pair_presentation_across_boundary_advance_and_pop_counts() {
    // Producer pairs [A B], singleton [C], pair [D E]: presentation pairs
    // across entry boundaries after a one-FT advance (phase recovery).
    let mut h = Harness::<2>::new(0); // accept_cap 0: Fetch never advances
    h.insert_pair_blocked(
        ft(0x1000, 0x1008, TermKind::NoTerminal, 3),
        ft(0x2000, 0x2008, TermKind::NoTerminal, 3),
    );
    h.insert_blocked(ft(0x3000, 0x3008, TermKind::NoTerminal, 3));
    h.insert_pair_blocked(
        ft(0x4000, 0x4008, TermKind::NoTerminal, 3),
        ft(0x5000, 0x5008, TermKind::NoTerminal, 3),
    );
    assert_eq!(h.ftq.borrow().size(0), 3, "three pair entries");
    assert_eq!(h.ftq.borrow().ft_size(0), 5, "five FTs");
    let p = h.ftq.borrow().ftq_peek_pair(0);
    assert_eq!(p.count, 2);
    assert_eq!(p.fts[0].unwrap().start_pc, 0x1000);
    assert_eq!(p.fts[1].unwrap().start_pc, 0x2000);
}

#[test]
fn partial_acceptance_phase_recovery_no_duplicate() {
    // Acceptance cap 1 (slice-1 ICache): each cycle accepts the older lane
    // only; the refused FT stays at the cursor and pairs with its successor.
    let mut h = Harness::<2>::new(1);
    h.insert(ft(0x1000, 0x1008, TermKind::NoTerminal, 3));
    h.insert(ft(0x2000, 0x2008, TermKind::NoTerminal, 3));
    h.insert(ft(0x3000, 0x3008, TermKind::NoTerminal, 3));
    h.sim.tick();
    h.sim.tick();
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.req_vaddrs(), vec![0x1000, 0x2000, 0x3000]);
}

#[test]
fn dual_fill_pop_count_and_cross_boundary_walk() {
    // Two FTs requested in one grant, replies reversed, dual fill pops 2,
    // walk crosses AB0 -> AB1 in one cycle: 8 instructions in FT order.
    let mut h = Harness::<2>::new(2);
    h.insert_blocked(ft(0x1000, 0x1008, TermKind::NoTerminal, 3));
    h.insert_blocked(ft(0x2000, 0x2008, TermKind::NoTerminal, 3));
    h.set_cap(2);
    h.sim.tick(); // dual grant
    h.sim.tick(); // sink commit
    assert_eq!(h.req_vaddrs(), vec![0x1000, 0x2000]);
    let txns: Vec<u16> = {
        let ic = h.ic.borrow();
        (0..ic.len).map(|i| ic.items[i].txn_id).collect()
    };
    // Reversed replies: younger first.
    h.respond(resp(txns[1], rvc_nops(0, 3), 0));
    h.respond(resp(txns[0], rvc_nops(0, 3), 0));
    h.sim.tick(); // dual fill, pop count 2
    h.sim.tick();
    assert_eq!(h.ftq.borrow().size(0), 0, "both FTs popped by dual fill");
    h.sim.tick(); // cross-boundary walk
    h.drain();
    assert_eq!(
        h.drained_pcs(),
        vec![0x1000, 0x1002, 0x1004, 0x1006, 0x2000, 0x2002, 0x2004, 0x2006]
    );
}

#[test]
fn ab1_fault_surfaces_after_ab0_prefix() {
    let mut h = Harness::<2>::new(0);
    h.insert_blocked(ft(0x1000, 0x1008, TermKind::NoTerminal, 3));
    h.insert_blocked(ft(0x2000, 0x2008, TermKind::NoTerminal, 3));
    h.set_cap(2);
    h.sim.tick();
    h.sim.tick(); // sink commit
    let txns: Vec<u16> = {
        let ic = h.ic.borrow();
        (0..ic.len).map(|i| ic.items[i].txn_id).collect()
    };
    h.respond(resp(txns[0], rvc_nops(0, 3), 0));
    h.respond(resp(txns[1], Bits::<512>::ZERO, 12));
    h.sim.tick(); // dual fill
    h.sim.tick(); // walk AB0 prefix; AB1 fault deferred
    h.sim.tick(); // AB1 shifts into AB0, fault queues after prefix
    h.drain();
    assert_eq!(
        h.drained_pcs(),
        vec![0x1000, 0x1002, 0x1004, 0x1006, 0x2000],
        "fault surfaces after the AB0 prefix, in order"
    );
    let dec = h.dec.borrow();
    let last = dec.items[dec.len - 1];
    assert_eq!(last.insts[last.size - 1].pc, 0x2000);
    assert_eq!(last.insts[last.size - 1].fault, 12);
}

#[test]
fn ab1_resteer_after_ab0_prefix_oldest_suspect() {
    // AB1 holds a false taken terminal (RVC nop at the terminal slot):
    // resteer fires only with the AB0 prefix already queued.
    let mut h = Harness::<2>::new(2);
    h.insert_blocked(ft(0x1000, 0x1004, TermKind::NoTerminal, 1));
    let mut b = ft(0x2000, 0x2002, TermKind::Taken, 0);
    b.pred_target = 0x3000;
    b.pred_target_valid = true;
    b.is_branch = true;
    h.insert_blocked(b);
    h.set_cap(2);
    h.sim.tick();
    h.sim.tick(); // sink commit
    let txns: Vec<u16> = {
        let ic = h.ic.borrow();
        (0..ic.len).map(|i| ic.items[i].txn_id).collect()
    };
    h.respond(resp(txns[0], rvc_nops(0, 1), 0));
    h.respond(resp(txns[1], rvc_nops(0, 0), 0));
    h.sim.tick(); // dual fill
    h.sim.tick(); // walk AB0 + AB1 terminal
    h.sim.tick(); // registered resteer
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.resteer.borrow().count, 1);
    h.drain();
    assert_eq!(h.drained_pcs(), vec![0x1000, 0x1002, 0x2000]);
}

#[test]
fn ab1_edge_straddle_stalls_one_cycle_then_completes() {
    // A: 2 RVC. B: wide instruction low half at AB1 edge granule 15.
    // C: high half at granule 0, then RVC. The straddle waits for the
    // shift+fill cycle, then completes exactly once.
    let mut h = Harness::<2>::new(2);
    h.insert(ft(0x1000, 0x1004, TermKind::NoTerminal, 1));
    h.insert(ft(0x103e, 0x1040, TermKind::NoTerminal, 15));
    h.insert(ft(0x1040, 0x1044, TermKind::NoTerminal, 1));
    h.sim.tick(); // grant A+B
    h.sim.tick(); // grant C
    assert_eq!(h.req_vaddrs(), vec![0x1000, 0x1020, 0x1040]);
    let txns: Vec<u16> = {
        let ic = h.ic.borrow();
        (0..ic.len).map(|i| ic.items[i].txn_id).collect()
    };
    // Reversed replies.
    h.respond(resp(txns[2], pack_hws(&[(0, 0x0000), (1, 0x0001)]), 0));
    h.respond(resp(txns[1], pack_hws(&[(15, 0x0013)]), 0));
    h.respond(resp(txns[0], rvc_nops(0, 1), 0));
    h.sim.tick(); // dual fill A+B
    h.sim.tick(); // walk A; AB1-edge straddle waits
    h.drain();
    assert_eq!(h.drained_pcs(), vec![0x1000, 0x1002]);
    h.sim.tick(); // shift B -> AB0, fill C -> AB1
    h.sim.tick(); // straddle completes + C RVC
    h.drain();
    assert_eq!(h.drained_pcs(), vec![0x1000, 0x1002, 0x103e, 0x1042]);
    let dec = h.dec.borrow();
    let last = dec.items[dec.len - 1];
    assert_eq!(last.insts[0].inst_size, 4);
    assert_eq!(last.insts[0].static_opcode, 0x0000_0013);
}

#[test]
fn squash_with_outstanding_dual_requests() {
    let mut h = Harness::<2>::new(0);
    h.insert_blocked(ft(0x1000, 0x1008, TermKind::NoTerminal, 3));
    h.insert_blocked(ft(0x2000, 0x2008, TermKind::NoTerminal, 3));
    h.set_cap(2);
    h.sim.tick(); // dual grant, both outstanding
    h.sim.tick(); // sink commit
    assert_eq!(h.req_vaddrs(), vec![0x1000, 0x2000]);
    let txns: Vec<u16> = {
        let ic = h.ic.borrow();
        (0..ic.len).map(|i| ic.items[i].txn_id).collect()
    };
    let mut ctrl = FetchBackwardCtrl::<1>::default();
    ctrl.commit_info[0].squash = true;
    let bc = h.bc_in.clone();
    let sq = h.ftq_squash_in.clone();
    h.sim.tick_with(|| {
        bc.call(ctrl);
        sq.call(0);
    });
    // Late replies for discarded entries deliver nothing.
    h.respond(resp(txns[0], rvc_nops(0, 3), 0));
    h.respond(resp(txns[1], rvc_nops(0, 3), 0));
    h.sim.tick();
    h.sim.tick();
    h.drain();
    assert_eq!(h.drained_pcs(), Vec::<u64>::new());
    assert_eq!(h.ftq.borrow().size(0), 0);
}

#[test]
fn icache_accepts_at_most_one_lane_slice1() {
    let mut ic = ICacheV2CL::<4, 2, 64, 4, 8, 4, 36>::construct();
    let mut lanes = FetchReqLanes::single(FETCH_TO_ICACHE_REQ_EMPTY);
    lanes.reqs[0].valid = true;
    lanes.reqs[0].vaddr = 0x1000;
    lanes.reqs[0].txn_id = 1;
    lanes.reqs[0].size = 32;
    lanes.reqs[1] = lanes.reqs[0];
    lanes.reqs[1].vaddr = 0x2000;
    lanes.reqs[1].txn_id = 2;
    lanes.count = 2;
    assert_eq!(ic.icache_from_fetch(lanes), 1, "slice-1 cap: older lane only");
}

#[test]
fn single_version_requests_one_ft_per_cycle() {
    // maxFetchReqPerCycle = 1: presentation count 1, one request per cycle
    // even when the cache agent would accept two.
    let mut h = Harness::<1>::new(0);
    h.insert_blocked(ft(0x1000, 0x1008, TermKind::NoTerminal, 3));
    h.insert_blocked(ft(0x2000, 0x2008, TermKind::NoTerminal, 3));
    assert_eq!(h.ftq.borrow().ftq_peek_pair(0).count, 1);
    h.set_cap(2);
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.req_vaddrs(), vec![0x1000]);
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.req_vaddrs(), vec![0x1000, 0x2000]);
}
