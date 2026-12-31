//! Block-level integration tests for FetchCL wired to a real FTQ:
//! FTQ-peek-driven I-cache request, 16-bit RVC + 32-bit base assembly in AB0,
//! AB0->AB1 cross-window straddle completion, pull-model decode_drain_sel with
//! monotonic seqnums, Commit vs. Decode squash priority + Q12 icache_flush,
//! seed invariance, reset, and FST trace.

use nova::cl::fetch::{FetchCL, FETCH_STATUS_SQUASHING};
use nova::cl::ftq::{FTQPairInsertReq, FTQ};
use nova::cl::icache_v2::FetchReqLanes;
use nova::cl::types::{
    DecodeDrainSelReq, DecodeSquashToFetchReq, FTQInsertReq, FetchBackwardCtrl, FetchResteerReq, FetchToDecodeReq,
    FetchToICacheReq, ICacheFlushReq, ICacheToFetchResp, TermKind, VMContext, DYN_INST_FD_EMPTY,
    FETCH_TO_ICACHE_REQ_EMPTY, FLUSH_INVALIDATE_ALL, ICACHE_FLUSH_REQ_EMPTY,
    ICACHE_TO_FETCH_RESP_EMPTY, VM_CONTEXT_M_BARE,
};
use ratchet::{bind, cl_component, cl_impl, Bits, Caller, CompHandle, PendingBatch, Sim};

type FetchDUT<const NT: usize> = FetchCL<NT, 4, 16, 4>;
type FtqDUT<const NT: usize> = FTQ<8, NT>;

#[cl_component]
struct DecodeSink<const NT: usize> {
    #[state(default = [FetchToDecodeReq { valid: [false; 4], insts: [DYN_INST_FD_EMPTY; 4], size: 0, tid_not_empty: [false; NT] }; 16])]
    pub items: [FetchToDecodeReq<4, NT>; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<FetchToDecodeReq<4, NT>, 8>,
}
impl<const NT: usize> DecodeSink<NT> {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl<const NT: usize> DecodeSink<NT> {
    #[callee]
    pub fn recv(&mut self, msg: FetchToDecodeReq<4, NT>) {
        self.q.push(msg);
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
struct ICacheReqSink {
    #[state(default = [FETCH_TO_ICACHE_REQ_EMPTY; 16])]
    pub items: [FetchToICacheReq; 16],
    #[state(default = 0)]
    pub len: usize,
    /// Presented bundles, one entry per presentation cycle:
    /// [cycle, presented count, accepted count, lane0, lane1].
    #[state(default = [[0u64; 5]; 16])]
    pub bundles: [[u64; 5]; 16],
    #[state(default = 0)]
    pub cycle: u64,
    #[state(default = 0)]
    pub bundle_len: usize,
    /// Model the ICache dual bank-conflict refusal (ICache spec
    /// 4.8a): two lanes naming one bank accept the older only.
    /// Bank index is the window chunk index modulo 4.
    #[state(default = false)]
    pub refuse_bank_conflict: bool,
    #[pending]
    pub q: PendingBatch<FetchToICacheReq, 8>,
    #[pending]
    pub bundle_q: PendingBatch<[u64; 5], 8>,
}
impl ICacheReqSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ICacheReqSink {
    #[callee]
    pub fn recv(&mut self, msg: FetchReqLanes) -> usize {
        let mut i = 0;
        while i < msg.count {
            self.q.push(msg.reqs[i]);
            i += 1;
        }
        let accepted = if self.refuse_bank_conflict
            && msg.count == 2
            && (msg.reqs[0].vaddr / 32) % 4 == (msg.reqs[1].vaddr / 32) % 4
        {
            1
        } else {
            msg.count
        };
        let lane1 = if msg.count > 1 { msg.reqs[1].vaddr } else { 0 };
        self.bundle_q
            .push([
                self.cycle,
                msg.count as u64,
                accepted as u64,
                msg.reqs[0].vaddr,
                lane1,
            ]);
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
        for b in self.bundle_q.drain() {
            if self.bundle_len < 16 {
                self.bundles[self.bundle_len] = b;
                self.bundle_len += 1;
            }
        }
        self.cycle += 1;
    }
}

#[cl_component]
struct FlushSink {
    #[state(default = [ICACHE_FLUSH_REQ_EMPTY; 4])]
    pub items: [ICacheFlushReq; 4],
    #[state(default = 0)]
    pub len: usize,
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
        for m in self.q.drain() {
            if self.len < 4 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct ResteerSink {
    #[state(default = None)]
    last: Option<FetchResteerReq>,
    #[pending]
    input: ratchet::Pending<FetchResteerReq>,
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

struct Harness<const NT: usize> {
    sim: Sim,
    dut: CompHandle<FetchDUT<NT>>,
    dec_sink: CompHandle<DecodeSink<NT>>,
    resteer_sink: CompHandle<ResteerSink>,
    ic_sink: CompHandle<ICacheReqSink>,
    fl_sink: CompHandle<FlushSink>,
    ftq_in: Caller<FTQInsertReq, ()>,
    ftq_pair_in: Caller<FTQPairInsertReq, ()>,
    ftq_squash_in: Caller<usize, ()>,
    ic_resp_in: Caller<ICacheToFetchResp, ()>,
    bc_in: Caller<FetchBackwardCtrl<NT>, ()>,
    dsq_in: Caller<DecodeSquashToFetchReq, ()>,
    drain_in: Caller<DecodeDrainSelReq, ()>,
}

impl<const NT: usize> Harness<NT> {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let dut = sim.add_named("fetch", FetchDUT::<NT>::construct());
        let ftq = sim.add_named("ftq", FtqDUT::<NT>::construct());
        let dec_sink = sim.add_named("dec_sink", DecodeSink::<NT>::construct());
        let resteer_sink = sim.add_named("resteer_sink", ResteerSink::cl_new());
        let ic_sink = sim.add_named("ic_sink", ICacheReqSink::construct());
        let fl_sink = sim.add_named("fl_sink", FlushSink::construct());
        let csr = sim.add_named("csr", CsrStub::construct());

        {
            let mut d = dut.borrow_mut();
            bind(&mut d.fetch_to_decode, &dec_sink, DecodeSink::<NT>::recv_ref());
            bind(&mut d.bac_resteer, &resteer_sink, ResteerSink::recv_ref());
            bind(&mut d.icache_req, &ic_sink, ICacheReqSink::recv_ref());
            bind(&mut d.icache_flush, &fl_sink, FlushSink::recv_ref());
            bind(&mut d.ftq_pop_head, &ftq, FtqDUT::<NT>::pop_head_count_ref());
            bind(&mut d.ftq_peek_peek, &ftq, FtqDUT::<NT>::ftq_peek_peek_ref());
            bind(&mut d.ftq_peek_valid, &ftq, FtqDUT::<NT>::ftq_peek_valid_ref());
            bind(&mut d.ftq_peek_pair, &ftq, FtqDUT::<NT>::ftq_peek_pair_ref());
            bind(&mut d.ftq_peek_pair_tokens, &ftq, FtqDUT::<NT>::ftq_peek_pair_tokens_ref());
            bind(&mut d.ftq_peek_confirmed_head, &ftq, FtqDUT::<NT>::peek_confirmed_head_committed_ref());
            bind(&mut d.ftq_removed_tokens, &ftq, FtqDUT::<NT>::get_removed_tokens_ref());
            bind(&mut d.ftq_peek_advance, &ftq, FtqDUT::<NT>::ftq_peek_advance_count_ref());
            bind(&mut d.ftq_peek_reset, &ftq, FtqDUT::<NT>::ftq_peek_reset_ref());
            bind(&mut d.csr_read, &csr, CsrStub::read_ref());
            bind(&mut d.csr_vm_read, &csr, CsrStub::vm_read_ref());
        }

        let mut ftq_in = Caller::unbound();
        let mut ftq_pair_in = Caller::unbound();
        let mut ftq_squash_in = Caller::unbound();
        let mut ic_resp_in = Caller::unbound();
        let mut bc_in = Caller::unbound();
        let mut dsq_in = Caller::unbound();
        let mut drain_in = Caller::unbound();

        bind(&mut ftq_in, &ftq, FtqDUT::<NT>::bac_to_ftq_ref());
        bind(&mut ftq_pair_in, &ftq, FtqDUT::<NT>::bac_to_ftq_pair_ref());
        bind(&mut ftq_squash_in, &ftq, FtqDUT::<NT>::squash_ref());
        bind(&mut ic_resp_in, &dut, FetchDUT::<NT>::icache_resp_ref());
        bind(&mut bc_in, &dut, FetchDUT::<NT>::backward_ctrl_ref());
        bind(&mut dsq_in, &dut, FetchDUT::<NT>::decode_squash_to_fetch_ref());
        bind(&mut drain_in, &dut, FetchDUT::<NT>::decode_drain_sel_ref());

        sim.declare_external(&ftq_in);
        sim.declare_external(&ftq_pair_in);
        sim.declare_external(&ftq_squash_in);
        sim.declare_external(&ic_resp_in);
        sim.declare_external(&bc_in);
        sim.declare_external(&dsq_in);
        sim.declare_external(&drain_in);
        sim.elaborate().expect("elaborate FetchCL + FTQ");

        Harness {
            sim,
            dut,
            dec_sink,
            resteer_sink,
            ic_sink,
            fl_sink,
            ftq_in,
            ftq_pair_in,
            ftq_squash_in,
            ic_resp_in,
            bc_in,
            dsq_in,
            drain_in,
        }
    }
}

#[test]
fn test_fetch_ftq_peek_rvc_32bit_straddle_and_pull_drain() {
    let mut h = Harness::<1>::new(None);
    let fi = h.ftq_in.clone();
    let ir = h.ic_resp_in.clone();
    let dr = h.drain_in.clone();

    // Insert 2 contiguous FTs into FTQ:
    // FT0: [0x101C, 0x1020) (starts at granule 14 of window 0x1000: 16-bit RVC at 0x101C,
    //       then low half of 32-bit inst at granule 15 = 0x101E straddling into FT1!)
    // FT1: [0x1020, 0x1026) (window 0x1020: high half at granule 0, then 32-bit inst at 0x1022)
    h.sim.tick_with(|| {
        fi.call(FTQInsertReq {
            tid: 0,
            bb_idx: Some(1),
            start_pc: 0x101C,
            end_pc: 0x1020,
            pred_target: 0,
            pred_target_valid: false,
            is_branch: false,
            term_kind: TermKind::NoTerminal,
            term_slot: None,
            window_base: 0x1000,
            slots_valid: 0,
        })
    });
    h.sim.tick_with(|| {
        fi.call(FTQInsertReq {
            tid: 0,
            bb_idx: Some(2),
            start_pc: 0x1020,
            end_pc: 0x1026,
            pred_target: 0,
            pred_target_valid: false,
            is_branch: false,
            term_kind: TermKind::NoTerminal,
            term_slot: None,
            window_base: 0x1020,
            slots_valid: 0,
        })
    });

    // Advance so Fetch issues I-cache req for FT0 and FT1.
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.ic_sink.borrow().len, 2);
    let req0 = h.ic_sink.borrow().items[0];
    let req1 = h.ic_sink.borrow().items[1];
    assert_eq!(req0.vaddr, 0x1000);
    assert_eq!(req1.vaddr, 0x1020);

    // Return I-cache data for FT0 and FT1:
    // FT0 granule 14: 0x0001 (c.nop, 2B); granule 15: 0x0093 (low half of 0x0051_0093 addi x1,x2,5)
    // FT1 granule 0:  0x0051 (high half of 0x0051_0093); granules 1..2: 0x0013 / 0x0000 (addi x0,x0,0)
    let mut resp0 = ICACHE_TO_FETCH_RESP_EMPTY;
    resp0.valid = true;
    resp0.txn_id = req0.txn_id;
    resp0.data = pack_hws(&[(14, 0x0001), (15, 0x0093)]);

    let mut resp1 = ICACHE_TO_FETCH_RESP_EMPTY;
    resp1.valid = true;
    resp1.txn_id = req1.txn_id;
    resp1.data = pack_hws(&[(0, 0x0051), (1, 0x0013), (2, 0x0000)]);

    h.sim.tick_with(|| {
        ir.call(resp0);
        ir.call(resp1);
    });
    // Responses fill AB0 and AB1 before the walk can use their bytes.
    for _ in 0..4 {
        h.sim.tick();
    }

    // Pull-model drain from Decode.
    h.sim.tick_with(|| {
        dr.call(DecodeDrainSelReq {
            tid_sel: 0,
            tid_sel_valid: true,
        })
    });
    h.sim.tick();

    assert_eq!(h.dec_sink.borrow().len, 1);
    let batch = h.dec_sink.borrow().items[0];
    assert_eq!(batch.size, 3);
    // Inst 0: 16-bit RVC at 0x101C
    assert_eq!(batch.insts[0].seqnum.probe_value(), 1);
    assert_eq!(batch.insts[0].pc, 0x101C);
    assert_eq!(batch.insts[0].inst_size, 2);
    assert_eq!(batch.insts[0].static_opcode, 0x0001);
    // Inst 1: 32-bit straddling inst at 0x101E (0x0051_0093)
    assert_eq!(batch.insts[1].seqnum.probe_value(), 2);
    assert_eq!(batch.insts[1].pc, 0x101E);
    assert_eq!(batch.insts[1].inst_size, 4);
    assert_eq!(batch.insts[1].static_opcode, 0x0051_0093);
    assert_eq!(batch.insts[1].bb_idx, Some(2));
    // Inst 2: 32-bit inst at 0x1022
    assert_eq!(batch.insts[2].seqnum.probe_value(), 3);
    assert_eq!(batch.insts[2].pc, 0x1022);
    assert_eq!(batch.insts[2].static_opcode, 0x0000_0013);
}

#[test]
fn direct_control_miss_completes_prediction_before_decode_drain() {
    let mut h = Harness::<1>::new(None);
    let ftq = h.ftq_in.clone();
    h.sim.tick_with(|| {
        ftq.call(FTQInsertReq {
            tid: 0,
            bb_idx: Some(3),
            start_pc: 0x1000,
            end_pc: 0x1020,
            pred_target: 0,
            pred_target_valid: false,
            is_branch: false,
            term_kind: TermKind::NoTerminal,
            term_slot: None,
            window_base: 0x1000,
            slots_valid: 0,
        })
    });
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.ic_sink.borrow().len, 1);

    let mut response = ICACHE_TO_FETCH_RESP_EMPTY;
    response.valid = true;
    response.txn_id = h.ic_sink.borrow().items[0].txn_id;
    response.data = pack_hws(&[(0, 0x006f), (1, 0x0200), (2, 0x0001)]); // jal x0, +32
    let respond = h.ic_resp_in.clone();
    h.sim.tick_with(|| respond.call(response));
    for _ in 0..6 {
        h.sim.tick();
    }

    let drain = h.drain_in.clone();
    h.sim.tick_with(|| {
        drain.call(DecodeDrainSelReq {
            tid_sel: 0,
            tid_sel_valid: true,
        })
    });
    h.sim.tick();
    let decode = h.dec_sink.borrow();
    assert_eq!(decode.len, 1);
    let beat = decode.items[0];
    assert!(beat.insts[0].pred_taken);
    assert_eq!(beat.insts[0].pred_pc, 0x1020);
    assert_eq!(beat.insts[0].bb_idx, Some(3));
    assert_eq!(beat.size, 1);
    assert_eq!(
        h.resteer_sink.borrow().last,
        Some(FetchResteerReq {
            tid: 0,
            next_pc: 0x1020,
            bb_idx: Some(3),
            replay: false,
            clear_key: None,
        })
    );
}

#[test]
fn false_terminal_replays_without_a_successor_and_keeps_the_prefix() {
    let mut h = Harness::<1>::new(Some(43));
    let ftq = h.ftq_in.clone();
    h.sim.tick_with(|| {
        ftq.call(FTQInsertReq {
            tid: 0,
            bb_idx: Some(3),
            start_pc: 0x101c,
            end_pc: 0x1020,
            pred_target: 0x2000,
            pred_target_valid: true,
            is_branch: true,
            term_kind: TermKind::Taken,
            term_slot: Some(15),
            window_base: 0x1000,
            slots_valid: 0x8000,
        })
    });
    for _ in 0..3 {
        h.sim.tick();
    }
    assert_eq!(h.ic_sink.borrow().len, 1);
    let mut response = ICACHE_TO_FETCH_RESP_EMPTY;
    response.valid = true;
    response.txn_id = h.ic_sink.borrow().items[0].txn_id;
    response.data = pack_hws(&[(14, 0x0001), (15, 0x0013)]);
    let respond = h.ic_resp_in.clone();
    let trace = std::env::temp_dir().join("nova_fetch_boundary_replay.fst");
    h.sim.trace_fst(&trace).expect("trace starts");
    h.sim.tick_with(|| respond.call(response));
    for _ in 0..6 {
        h.sim.tick();
    }
    h.sim.trace_finish().expect("trace finishes");
    assert_eq!(
        h.resteer_sink.borrow().last,
        Some(FetchResteerReq {
            tid: 0,
            next_pc: 0x101e,
            bb_idx: Some(3),
            replay: true,
            clear_key: Some(0x101e),
        })
    );
    let drain = h.drain_in.clone();
    h.sim.tick_with(|| {
        drain.call(DecodeDrainSelReq {
            tid_sel: 0,
            tid_sel_valid: true,
        })
    });
    h.sim.tick();
    let decode = h.dec_sink.borrow();
    assert_eq!(decode.len, 1);
    assert_eq!(decode.items[0].size, 1);
    assert_eq!(decode.items[0].insts[0].pc, 0x101c);
}

#[test]
fn test_fetch_commit_squash_q12_icache_flush_and_fst_trace() {
    let mut h = Harness::<1>::new(Some(42));
    let bc = h.bc_in.clone();

    // Commit squash with Q12 fence.i icache_flush=true -> enters Squashing & emits FLUSH_INVALIDATE_ALL.
    let mut breq = FetchBackwardCtrl::<1>::default();
    breq.commit_info[0].squash = true;
    breq.commit_info[0].pc = 0x2000;
    breq.commit_info[0].icache_flush = true;

    h.sim.tick_with(|| bc.call(breq));
    h.sim.tick();
    assert_eq!(h.dut.borrow().state_status[0], FETCH_STATUS_SQUASHING);
    assert!(h.dut.borrow().state_peek_rearm[0]);
    assert_eq!(h.fl_sink.borrow().len, 1);
    assert_eq!(h.fl_sink.borrow().items[0].flush_type, FLUSH_INVALIDATE_ALL);

    // Reset + FST trace smoke.
    let path = std::env::temp_dir().join("nova_fetch_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
    let _ = &h.dsq_in;
}

#[test]
fn test_fetch_straddle_tail_fault_keeps_head_pc_and_successor_row() {
    let mut h = Harness::<1>::new(None);
    let ftq = h.ftq_in.clone();
    let cache = h.ic_resp_in.clone();
    let decode = h.drain_in.clone();
    h.sim.tick_with(|| {
        ftq.call(FTQInsertReq {
            bb_idx: Some(3),
            start_pc: 0x201e,
            end_pc: 0x2020,
            window_base: 0x2000,
            term_slot: Some(15),
            ..FTQInsertReq::default()
        })
    });
    h.sim.tick_with(|| {
        ftq.call(FTQInsertReq {
            bb_idx: Some(4),
            start_pc: 0x2020,
            end_pc: 0x2022,
            window_base: 0x2020,
            pred_target: 0x3000,
            pred_target_valid: true,
            is_branch: true,
            term_kind: TermKind::Taken,
            term_slot: Some(0),
            slots_valid: 1,
            ..FTQInsertReq::default()
        })
    });
    h.sim.tick();
    h.sim.tick();
    let mut head = ICACHE_TO_FETCH_RESP_EMPTY;
    let mut tail = ICACHE_TO_FETCH_RESP_EMPTY;
    {
        let issued = h.ic_sink.borrow();
        assert_eq!(issued.len, 2);
        head.txn_id = issued.items[0].txn_id;
        tail.txn_id = issued.items[1].txn_id;
    }
    head.valid = true;
    head.data = pack_hws(&[(15, 0x0093)]);
    tail.valid = true;
    tail.fault = 12;
    tail.fault_addr = 0x2020;
    h.sim.tick_with(|| cache.call(head));
    h.sim.tick();
    h.sim.tick();
    h.sim.tick_with(|| decode.call(DecodeDrainSelReq { tid_sel: 0, tid_sel_valid: true }));
    h.sim.tick_with(|| cache.call(tail));
    assert_eq!(h.dec_sink.borrow().len, 0, "the walk waits for the tail response");
    for _ in 0..4 {
        h.sim.tick();
    }
    for _ in 0..3 {
        h.sim.tick_with(|| decode.call(DecodeDrainSelReq { tid_sel: 0, tid_sel_valid: true }));
    }
    h.sim.tick();

    let drained = h.dec_sink.borrow();
    assert_eq!(drained.len, 1);
    let beat = drained.items[0];
    assert_eq!(beat.size, 1);
    let fault = beat.insts[0];
    assert_eq!(fault.pc, 0x201e);
    assert_eq!(fault.bb_idx, Some(4));
    assert_eq!(fault.fault, 12);
    assert_eq!(fault.fault_addr, 0x2020);
    assert!(!fault.pred_taken);
}

#[test]
fn test_fetch_taken_terminal_can_target_zero() {
    let mut h = Harness::<1>::new(None);
    let fi = h.ftq_in.clone();
    let ir = h.ic_resp_in.clone();
    let dr = h.drain_in.clone();

    h.sim.tick_with(|| {
        fi.call(FTQInsertReq {
            tid: 0,
            bb_idx: Some(1),
            start_pc: 0x1000,
            end_pc: 0x1002,
            pred_target: 0,
            pred_target_valid: true,
            is_branch: true,
            term_kind: TermKind::Taken,
            term_slot: Some(0),
            window_base: 0x1000,
            slots_valid: 1,
        })
    });
    h.sim.tick();
    h.sim.tick();

    assert_eq!(h.ic_sink.borrow().len, 1);
    let req = h.ic_sink.borrow().items[0];
    let mut resp = ICACHE_TO_FETCH_RESP_EMPTY;
    resp.valid = true;
    resp.txn_id = req.txn_id;
    // C.J with a zero displacement, used to exercise a real control opcode.
    resp.data = pack_hws(&[(0, 0xa001)]);
    h.sim.tick_with(|| ir.call(resp));
    for _ in 0..4 {
        h.sim.tick();
    }
    h.sim.tick_with(|| dr.call(DecodeDrainSelReq { tid_sel: 0, tid_sel_valid: true }));
    h.sim.tick();

    let sink = h.dec_sink.borrow();
    assert_eq!(sink.len, 1);
    assert_eq!(sink.items[0].size, 1);
    let inst = sink.items[0].insts[0];
    assert_eq!(inst.pc, 0x1000);
    assert!(inst.pred_taken);
    assert_eq!(inst.pred_pc, 0);
    assert!(h.resteer_sink.borrow().last.is_none());
}

#[test]
fn successor_starts_at_its_own_slot_after_a_taken_window_edge() {
    for target_slot in [0, 3] {
        for delayed in [false, true] {
            let target_pc = 0x2020 + target_slot as u64 * 2;
            let mut h = Harness::<1>::new(Some(19));
            let ftq = h.ftq_in.clone();
            h.sim.tick_with(|| {
                ftq.call(FTQInsertReq {
                    tid: 0,
                    bb_idx: Some(1),
                    start_pc: 0x1014,
                    end_pc: 0x1020,
                    pred_target: target_pc,
                    pred_target_valid: true,
                    is_branch: true,
                    term_kind: TermKind::Taken,
                    term_slot: Some(15),
                    window_base: 0x1000,
                    slots_valid: 0x8000,
                })
            });
            h.sim.tick_with(|| {
                ftq.call(FTQInsertReq {
                    tid: 0,
                    bb_idx: Some(2),
                    start_pc: target_pc,
                    end_pc: 0x2040,
                    pred_target: 0,
                    pred_target_valid: false,
                    is_branch: false,
                    term_kind: TermKind::NoTerminal,
                    term_slot: Some(15),
                    window_base: 0x2020,
                    slots_valid: 0,
                })
            });
            for _ in 0..3 {
                h.sim.tick();
            }
            assert_eq!(h.ic_sink.borrow().len, 2);

            let mut target = ICACHE_TO_FETCH_RESP_EMPTY;
            target.valid = true;
            target.txn_id = h.ic_sink.borrow().items[1].txn_id;
            target.data = pack_hws(&[(target_slot, 0x0001)]);
            let mut branch = ICACHE_TO_FETCH_RESP_EMPTY;
            branch.valid = true;
            branch.txn_id = h.ic_sink.borrow().items[0].txn_id;
            branch.data = pack_hws(&[
                (10, 0x0001), (11, 0x0001), (12, 0x0001), (13, 0x0001), (14, 0x0001),
                (15, 0xa001), // C.J at the window edge.
            ]);
            let respond = h.ic_resp_in.clone();
            if !delayed {
                h.sim.tick_with(|| respond.call(target));
            }
            h.sim.tick_with(|| respond.call(branch));
            if delayed {
                for _ in 0..6 {
                    h.sim.tick();
                }
                h.sim.tick_with(|| respond.call(target));
            }
            for _ in 0..6 {
                h.sim.tick();
            }

            let drain = h.drain_in.clone();
            for _ in 0..2 {
                h.sim.tick_with(|| {
                    drain.call(DecodeDrainSelReq { tid_sel: 0, tid_sel_valid: true });
                });
            }
            h.sim.tick();
            let decode = h.dec_sink.borrow();
            let beat = decode.items[1];
            assert_eq!(beat.insts[1].pc, 0x101e);
            assert_eq!(beat.insts[1].pred_pc, target_pc);
            assert_eq!(beat.insts[2].pc, target_pc);
            assert_eq!(beat.insts[2].static_opcode, 0x0001);
            assert_eq!(beat.insts[2].bb_idx, Some(2));
        }
    }
}

#[test]
fn responses_select_one_thread_and_duplicates_keep_the_first_bytes() {
    let mut h = Harness::<2>::new(Some(24));
    let insert = h.ftq_in.clone();
    for (tid, start_pc) in [(0, 0x1000), (1, 0x2000)] {
        h.sim.tick_with(|| {
            insert.call(FTQInsertReq {
                tid,
                bb_idx: Some(tid + 1),
                start_pc,
                end_pc: start_pc + 32,
                pred_target: 0,
                pred_target_valid: false,
                is_branch: false,
                term_kind: TermKind::NoTerminal,
                term_slot: Some(15),
                window_base: start_pc,
                slots_valid: 0,
            });
        });
    }
    for _ in 0..4 {
        h.sim.tick();
    }
    assert_eq!(h.ic_sink.borrow().len, 2);
    assert_eq!(h.ic_sink.borrow().items[0].txn_id, 0);
    assert_eq!(h.ic_sink.borrow().items[1].txn_id, 4);

    let mut first = ICACHE_TO_FETCH_RESP_EMPTY;
    first.valid = true;
    first.txn_id = 4;
    first.data = pack_hws(&[(0, 0x0001)]);
    let mut duplicate = first;
    duplicate.fault = 12;
    duplicate.data = Bits::<512>::ZERO;
    let respond = h.ic_resp_in.clone();
    h.sim.tick_with(|| {
        respond.call(first);
        respond.call(duplicate);
    });
    for _ in 0..4 {
        h.sim.tick();
    }

    let drain = h.drain_in.clone();
    h.sim.tick_with(|| drain.call(DecodeDrainSelReq { tid_sel: 0, tid_sel_valid: true }));
    h.sim.tick();
    assert_eq!(h.dec_sink.borrow().len, 0);
    h.sim.tick_with(|| drain.call(DecodeDrainSelReq { tid_sel: 1, tid_sel_valid: true }));
    h.sim.tick();
    let beat = h.dec_sink.borrow().items[0];
    assert!(beat.valid[0]);
    assert_eq!(beat.insts[0].tid, 1);
    assert_eq!(beat.insts[0].pc, 0x2000);
    assert_eq!(beat.insts[0].static_opcode, 0x0001);
    assert_eq!(beat.insts[0].fault, 0);
}

#[test]
fn full_queue_waits_for_space_before_a_control_miss_can_resteer() {
    let mut h = Harness::<1>::new(None);
    let insert = h.ftq_in.clone();
    for (row, start_pc) in [(1, 0x1000), (2, 0x1020)] {
        h.sim.tick_with(|| {
            insert.call(FTQInsertReq {
                tid: 0,
                bb_idx: Some(row),
                start_pc,
                end_pc: start_pc + 32,
                pred_target: 0,
                pred_target_valid: false,
                is_branch: false,
                term_kind: TermKind::NoTerminal,
                term_slot: Some(15),
                window_base: start_pc,
                slots_valid: 0,
            });
        });
    }
    for _ in 0..4 {
        h.sim.tick();
    }
    let mut first = ICACHE_TO_FETCH_RESP_EMPTY;
    first.valid = true;
    first.txn_id = h.ic_sink.borrow().items[0].txn_id;
    first.data = pack_hws(&(0..16).map(|slot| (slot, 0x0001)).collect::<Vec<_>>());
    let mut second = ICACHE_TO_FETCH_RESP_EMPTY;
    second.valid = true;
    second.txn_id = h.ic_sink.borrow().items[1].txn_id;
    second.data = pack_hws(&[(0, 0x006f), (1, 0x0200)]); // jal x0, +32
    let respond = h.ic_resp_in.clone();
    h.sim.tick_with(|| {
        respond.call(first);
        respond.call(second);
    });
    for _ in 0..10 {
        h.sim.tick();
    }
    assert!(h.resteer_sink.borrow().last.is_none());

    let drain = h.drain_in.clone();
    h.sim.tick_with(|| drain.call(DecodeDrainSelReq { tid_sel: 0, tid_sel_valid: true }));
    h.sim.tick();
    h.sim.tick();
    h.sim.tick();
    assert_eq!(
        h.resteer_sink.borrow().last,
        Some(FetchResteerReq {
            tid: 0,
            next_pc: 0x1040,
            bb_idx: Some(2),
            replay: false,
            clear_key: None,
        })
    );

    let mut older = FetchBackwardCtrl::<1>::default();
    older.commit_info[0].squash = true;
    let control = h.bc_in.clone();
    h.sim.tick_with(|| {
        control.call(older);
        drain.call(DecodeDrainSelReq { tid_sel: 0, tid_sel_valid: true });
    });
    h.sim.tick();
    assert_eq!(h.dec_sink.borrow().len, 1);
    assert_eq!(h.dec_sink.borrow().items[0].size, 4);
    assert_eq!(h.dec_sink.borrow().items[0].insts[3].pc, 0x1006);
}


#[test]
fn discarded_transaction_keeps_its_slot_until_the_late_response() {
    let mut h = Harness::<1>::new(Some(67));
    let insert = h.ftq_in.clone();
    let mut ft = FTQInsertReq {
        tid: 0,
        bb_idx: Some(1),
        start_pc: 0x1000,
        end_pc: 0x1020,
        pred_target: 0,
        pred_target_valid: false,
        is_branch: false,
        term_kind: TermKind::NoTerminal,
        term_slot: Some(15),
        window_base: 0x1000,
        slots_valid: 0,
    };
    h.sim.tick_with(|| insert.call(ft));
    for _ in 0..3 {
        h.sim.tick();
    }
    let old_request = h.ic_sink.borrow().items[0];
    assert_eq!(old_request.vaddr, 0x1000);

    let mut ctrl = FetchBackwardCtrl::<1>::default();
    ctrl.commit_info[0].squash = true;
    let control = h.bc_in.clone();
    let squash = h.ftq_squash_in.clone();
    h.sim.tick_with(|| {
        control.call(ctrl);
        squash.call(0);
    });
    ft.start_pc = 0x2000;
    ft.end_pc = 0x2020;
    ft.window_base = 0x2000;
    ft.bb_idx = Some(2);
    h.sim.tick_with(|| insert.call(ft));
    for _ in 0..6 {
        h.sim.tick();
    }
    assert_eq!(h.ic_sink.borrow().len, 2);
    let new_request = h.ic_sink.borrow().items[1];
    assert_eq!(new_request.vaddr, 0x2000);
    assert_ne!(new_request.txn_id, old_request.txn_id);

    let mut old = ICACHE_TO_FETCH_RESP_EMPTY;
    old.valid = true;
    old.txn_id = old_request.txn_id;
    old.fault = 12;
    let mut new = ICACHE_TO_FETCH_RESP_EMPTY;
    new.valid = true;
    new.txn_id = new_request.txn_id;
    new.data = pack_hws(&[(0, 0x0001)]);
    let respond = h.ic_resp_in.clone();
    h.sim.tick_with(|| {
        respond.call(old);
        respond.call(new);
    });
    for _ in 0..4 {
        h.sim.tick();
    }
    let drain = h.drain_in.clone();
    h.sim.tick_with(|| drain.call(DecodeDrainSelReq { tid_sel: 0, tid_sel_valid: true }));
    h.sim.tick();
    let first = h.dec_sink.borrow().items[0].insts[0];
    assert_eq!(first.pc, 0x2000);
    assert_eq!(first.bb_idx, Some(2));
    assert_eq!(first.fault, 0);
}

#[test]
fn taken_non_control_straddle_clears_the_completing_key() {
    let mut h = Harness::<1>::new(Some(23));
    let insert = h.ftq_in.clone();
    h.sim.tick_with(|| {
        insert.call(FTQInsertReq {
            tid: 0,
            bb_idx: Some(1),
            start_pc: 0x101e,
            end_pc: 0x1020,
            pred_target: 0,
            pred_target_valid: false,
            is_branch: false,
            term_kind: TermKind::NoTerminal,
            term_slot: Some(15),
            window_base: 0x1000,
            slots_valid: 0,
        });
    });
    h.sim.tick_with(|| {
        insert.call(FTQInsertReq {
            tid: 0,
            bb_idx: Some(2),
            start_pc: 0x1020,
            end_pc: 0x1022,
            pred_target: 0x2000,
            pred_target_valid: true,
            is_branch: true,
            term_kind: TermKind::Taken,
            term_slot: Some(0),
            window_base: 0x1020,
            slots_valid: 1,
        });
    });
    for _ in 0..4 {
        h.sim.tick();
    }
    let mut head = ICACHE_TO_FETCH_RESP_EMPTY;
    head.valid = true;
    head.txn_id = h.ic_sink.borrow().items[0].txn_id;
    head.data = pack_hws(&[(15, 0x0093)]);
    let mut tail = ICACHE_TO_FETCH_RESP_EMPTY;
    tail.valid = true;
    tail.txn_id = h.ic_sink.borrow().items[1].txn_id;
    tail.data = pack_hws(&[(0, 0x0051)]);
    let respond = h.ic_resp_in.clone();
    h.sim.tick_with(|| {
        respond.call(head);
        respond.call(tail);
    });
    for _ in 0..5 {
        h.sim.tick();
    }
    assert_eq!(
        h.resteer_sink.borrow().last,
        Some(FetchResteerReq {
            tid: 0,
            next_pc: 0x1022,
            bb_idx: Some(2),
            replay: false,
            clear_key: Some(0x1020),
        })
    );
    let drain = h.drain_in.clone();
    h.sim.tick_with(|| drain.call(DecodeDrainSelReq { tid_sel: 0, tid_sel_valid: true }));
    h.sim.tick();
    let beat = h.dec_sink.borrow().items[0];
    assert_eq!(beat.size, 1);
    assert_eq!(beat.insts[0].pc, 0x101e);
    assert_eq!(beat.insts[0].static_opcode, 0x0051_0093);
    assert_eq!(beat.insts[0].bb_idx, Some(2));
    assert!(!beat.insts[0].pred_taken);
    assert_eq!(beat.insts[0].pred_pc, 0x1022);
}

#[test]
fn parallel_start_mask_matches_sequential_parcel_walk() {
    for wide in 0..=u16::MAX {
        for first in 0..16 {
            let mut expected = 0;
            let mut slot = first;
            while slot < 16 {
                expected |= 1 << slot;
                slot += if wide & (1 << slot) != 0 { 2 } else { 1 };
            }
            assert_eq!(nova::cl::fetch::pure::instruction_starts(wide, first), expected);
        }
    }
}

#[test]
fn test_fetch_adr0051_32bit_branch_matches_last2byte_term_slot() {
    let mut h = Harness::<1>::new(Some(31));
    let insert = h.ftq_in.clone();
    h.sim.tick_with(|| {
        insert.call(FTQInsertReq {
            tid: 0,
            bb_idx: Some(1),
            start_pc: 0x8000_10dc,
            end_pc: 0x8000_10e0,
            pred_target: 0x8000_10b8,
            pred_target_valid: true,
            is_branch: true,
            term_kind: TermKind::Taken,
            term_slot: Some(15),
            window_base: 0x8000_10c0,
            slots_valid: 1 << 15,
        });
    });
    for _ in 0..4 {
        h.sim.tick();
    }
    let mut resp = ICACHE_TO_FETCH_RESP_EMPTY;
    resp.valid = true;
    resp.txn_id = h.ic_sink.borrow().items[0].txn_id;
    resp.data = pack_hws(&[(14, 0x1ee3), (15, 0xfd24)]);
    let respond = h.ic_resp_in.clone();
    h.sim.tick_with(|| respond.call(resp));
    for _ in 0..5 {
        h.sim.tick();
    }
    let drain = h.drain_in.clone();
    h.sim.tick_with(|| drain.call(DecodeDrainSelReq { tid_sel: 0, tid_sel_valid: true }));
    h.sim.tick();
    let beat = h.dec_sink.borrow().items[0];
    assert_eq!(beat.size, 1);
    let inst = beat.insts[0];
    assert_eq!(inst.pc, 0x8000_10dc);
    assert_eq!(inst.static_opcode, 0xfd24_1ee3);
    assert!(inst.pred_taken);
    assert_eq!(inst.pred_pc, 0x8000_10b8);
    assert!(h.resteer_sink.borrow().last.is_none());
}

#[test]
fn fe7_fetch_check_only_hit_and_check_miss_revoke_reissue() {
    use nova::cl::trace_buffer::{TraceBufferCL, PAYLOAD_INSTALL_REQ_EMPTY};
    use nova::cl::trace_cache::TraceCacheCL;
    use nova::cl::trace_confidence::TraceConfidenceCL;
    use nova::cl::trace_directory::{TraceContextId, TraceDirectoryCL, TRACE_DIR_INSTALL_REQ_EMPTY};
    use nova::cl::types::TRACE_TEMPLATE_EMPTY;
    use nova::cl::types::{ICacheCheckStatus, ICacheLineRef};

    type TraceFetchDUT = FetchCL<1, 4, 16, 4, 1, true>;
    let mut sim = Sim::new();
    let ftq = sim.add_named("ftq", FtqDUT::<1>::construct());
    let dut = sim.add_named("fetch", TraceFetchDUT::construct());
    let tdir = sim.add_named("tdir", TraceDirectoryCL::<128, 4, 4, 2>::construct());
    let tbuf = sim.add_named("tbuf", TraceBufferCL::<128, 4, 1>::construct());
    let tcache = sim.add_named("tcache", TraceCacheCL::<1>::construct());
    let tct = sim.add_named("tct", TraceConfidenceCL::<512, 1, 2, 16, 4>::construct(true));
    let dec_sink = sim.add_named("dec", DecodeSink::<1>::construct());
    let ic_sink = sim.add_named("ic", ICacheReqSink::construct());
    let fl_sink = sim.add_named("fl", FlushSink::construct());
    let resteer_sink = sim.add_named("resteer", ResteerSink::cl_new());
    let csr_mock = sim.add_named("csr", CsrStub::construct());

    {
        let mut f = dut.borrow_mut();
        bind(&mut f.fetch_to_decode, &dec_sink, DecodeSink::<1>::recv_ref());
        bind(&mut f.bac_resteer, &resteer_sink, ResteerSink::recv_ref());
        bind(&mut f.icache_req, &ic_sink, ICacheReqSink::recv_ref());
        bind(&mut f.icache_flush, &fl_sink, FlushSink::recv_ref());
        bind(&mut f.ftq_pop_head, &ftq, FtqDUT::<1>::pop_head_count_ref());
        bind(&mut f.ftq_peek_peek, &ftq, FtqDUT::<1>::ftq_peek_peek_ref());
        bind(&mut f.ftq_peek_pair, &ftq, FtqDUT::<1>::ftq_peek_pair_ref());
        bind(&mut f.ftq_peek_pair_tokens, &ftq, FtqDUT::<1>::ftq_peek_pair_tokens_ref());
        bind(&mut f.ftq_peek_confirmed_head, &ftq, FtqDUT::<1>::peek_confirmed_head_committed_ref());
        bind(&mut f.ftq_removed_tokens, &ftq, FtqDUT::<1>::get_removed_tokens_ref());
        bind(&mut f.ftq_peek_valid, &ftq, FtqDUT::<1>::ftq_peek_valid_ref());
        bind(&mut f.ftq_peek_advance, &ftq, FtqDUT::<1>::ftq_peek_advance_count_ref());
        bind(&mut f.ftq_peek_reset, &ftq, FtqDUT::<1>::ftq_peek_reset_ref());
        bind(&mut f.csr_read, &csr_mock, CsrStub::read_ref());
        bind(&mut f.csr_vm_read, &csr_mock, CsrStub::vm_read_ref());
        bind(&mut f.trace_dir_lookup[0], &tdir, TraceDirectoryCL::<128, 4, 4, 2>::lookup_dual_ref());
        bind(&mut f.trace_buf_read[0], &tbuf, TraceBufferCL::<128, 4, 1>::read_entry_window_ref());
        bind(&mut f.trace_dir_inv_all[0], &tdir, TraceDirectoryCL::<128, 4, 4, 2>::invalidate_all_ref());
        bind(&mut f.trace_dir_inv_line[0], &tdir, TraceDirectoryCL::<128, 4, 4, 2>::invalidate_line_ref_ref());
        bind(&mut f.trace_cache_inv_line[0], &tcache, TraceCacheCL::<1>::invalidate_line_ref());
        bind(&mut f.trace_cache_cancel[0], &tcache, TraceCacheCL::<1>::cancel_thread_ref());
        bind(&mut f.tct_feedback[0], &tct, TraceConfidenceCL::<512, 1, 2, 16, 4>::push_feedback_ref());
        bind(&mut f.tct_retry_inc[0], &tct, TraceConfidenceCL::<512, 1, 2, 16, 4>::record_retry_opportunity_ref());
        bind(&mut f.tct_decide[0], &tct, TraceConfidenceCL::<512, 1, 2, 16, 4>::decide_entry_ref());
    }

    let mut ftq_in: Caller<FTQInsertReq, ()> = Caller::unbound();
    let mut ic_resp_in: Caller<ICacheToFetchResp, ()> = Caller::unbound();
    let mut drain_in: Caller<DecodeDrainSelReq, ()> = Caller::unbound();
    bind(&mut ftq_in, &ftq, FtqDUT::<1>::bac_to_ftq_ref());
    bind(&mut ic_resp_in, &dut, TraceFetchDUT::icache_resp_ref());
    bind(&mut drain_in, &dut, TraceFetchDUT::decode_drain_sel_ref());
    sim.declare_external(&ftq_in);
    sim.declare_external(&ic_resp_in);
    sim.declare_external(&drain_in);
    sim.elaborate().expect("elaborate");

    // Pre-populate TraceDirectoryCL + TraceBufferCL at 0x1000 with 32-bit ADDI x1, x0, 1 (0x0010_0093) and line_ref.
    let lref = ICacheLineRef { valid: true, set: 0, way: 1, gen: 2 };
    let win_data = pack_hws(&[(0, 0x0093), (1, 0x0010)]);
    let mut dreq = TRACE_DIR_INSTALL_REQ_EMPTY;
    dreq.start_pc = 0x1000;
    dreq.tid = 0;
    dreq.ctx = TraceContextId {
        priv_mode: VM_CONTEXT_M_BARE.cur_priv,
        virt: VM_CONTEXT_M_BARE.v,
        satp: VM_CONTEXT_M_BARE.satp,
        vsatp: VM_CONTEXT_M_BARE.vsatp,
        hgatp: VM_CONTEXT_M_BARE.hgatp,
        perm_bits: 0,
    };
    dreq.bank0_count = 1;
    dreq.path.ft_count = 1;
    dreq.path.line_refs[0] = lref;
    let (eidx, ver) = tdir.borrow_mut().install_alloc(dreq);
    let mut breq = PAYLOAD_INSTALL_REQ_EMPTY;
    breq.entry_idx = eidx;
    breq.version = ver;
    breq.bank0_count = 1;
    breq.bank0[0] = TRACE_TEMPLATE_EMPTY;
    breq.bank0[0].inst = 0x0010_0093;
    breq.bank0[0].is_32bit = true;
    tbuf.borrow_mut().install_payload(breq);
    sim.tick();

    // 1. Cold entry into trace mode (C12): first trace hit issues check_only == false and enters trace mode.
    let ft_req = FTQInsertReq {
        tid: 0,
        bb_idx: Some(1),
        start_pc: 0x1000,
        end_pc: 0x1004,
        pred_target: 0x1004,
        pred_target_valid: false,
        is_branch: false,
        term_kind: TermKind::NoTerminal,
        term_slot: Some(1),
        window_base: 0x1000,
        slots_valid: 0b11,
    };
    sim.tick_with(|| ftq_in.call(ft_req));
    for _ in 0..3 {
        sim.tick();
    }
    assert_eq!(ic_sink.borrow().len, 1);
    let req_cold = ic_sink.borrow().items[0];
    assert!(!req_cold.check_only, "cold-entry trace hit must issue check_only=false");
    assert!(dut.borrow().state_in_trace_mode[0], "cold-entry trace hit must enter trace mode");

    let mut r_cold = ICACHE_TO_FETCH_RESP_EMPTY;
    r_cold.valid = true;
    r_cold.txn_id = req_cold.txn_id;
    r_cold.check_status = ICacheCheckStatus::Data;
    r_cold.line_ref = lref;
    r_cold.line_ref_usable = true;
    r_cold.data = win_data;
    sim.tick_with(|| ic_resp_in.call(r_cold));
    for _ in 0..4 {
        sim.tick();
    }
    sim.tick_with(|| drain_in.call(DecodeDrainSelReq { tid_sel: 0, tid_sel_valid: true }));
    sim.tick();
    assert_eq!(dec_sink.borrow().len, 1);
    assert_eq!(dec_sink.borrow().items[0].insts[0].static_opcode, 0x0010_0093);
    assert_eq!(
        dec_sink.borrow().items[0].insts[0].line_ref, lref,
        "data response line_ref must ride fetch into the decode bundle"
    );

    // 2. Established trace mode: next FT at 0x1000 issues check_only == true; CheckHit promotes staged data.
    sim.tick_with(|| ftq_in.call(ft_req));
    for _ in 0..3 {
        sim.tick();
    }
    assert_eq!(ic_sink.borrow().len, 2);
    let req0 = ic_sink.borrow().items[1];
    assert!(req0.check_only, "established trace mode must issue check_only=true on TraceDirectoryCL hit");

    let mut r_hit = ICACHE_TO_FETCH_RESP_EMPTY;
    r_hit.valid = true;
    r_hit.txn_id = req0.txn_id;
    r_hit.check_status = ICacheCheckStatus::CheckHit;
    r_hit.line_ref = lref;
    r_hit.line_ref_usable = true;
    r_hit.data = Bits::<512>::ZERO;
    sim.tick_with(|| ic_resp_in.call(r_hit));
    for _ in 0..4 {
        sim.tick();
    }
    sim.tick_with(|| drain_in.call(DecodeDrainSelReq { tid_sel: 0, tid_sel_valid: true }));
    sim.tick();
    assert_eq!(dec_sink.borrow().len, 2);
    assert_eq!(dec_sink.borrow().items[1].insts[0].static_opcode, 0x0010_0093);
    assert_eq!(
        dec_sink.borrow().items[1].insts[0].line_ref, lref,
        "check-hit line_ref must ride fetch into the decode bundle"
    );
    assert!(dec_sink.borrow().items[1].insts[0].from_trace);

    // 3. Third FT at 0x1000, reply CheckMiss -> must revoke line_ref, exit trace mode, and reissue check_only == false.
    sim.tick_with(|| ftq_in.call(ft_req));
    for _ in 0..3 {
        sim.tick();
    }
    assert_eq!(ic_sink.borrow().len, 3);
    let req1 = ic_sink.borrow().items[2];
    assert!(req1.check_only, "established trace hit must issue check_only=true");

    let mut r_miss = ICACHE_TO_FETCH_RESP_EMPTY;
    r_miss.valid = true;
    r_miss.txn_id = req1.txn_id;
    r_miss.check_status = ICacheCheckStatus::CheckMiss;
    sim.tick_with(|| ic_resp_in.call(r_miss));
    for _ in 0..3 {
        sim.tick();
    }

    assert!(!dut.borrow().state_in_trace_mode[0], "CheckMiss must exit trace mode");
    assert!(
        !tdir.borrow().entries[eidx].valid,
        "CheckMiss must revoke stale line_ref in TraceDirectoryCL"
    );
    assert_eq!(ic_sink.borrow().len, 4, "CheckMiss must trigger ordinary data reissue");
    let req2 = ic_sink.borrow().items[3];
    assert!(!req2.check_only, "reissued data request must have check_only=false");
    assert_eq!(req2.txn_id, req1.txn_id, "reissued data request must reuse the PDB slot txn_id");

    // Finding 1 legs: a check hit requires a valid staged ref AND a
    // valid response ref with matching identity. An invalid ref on
    // either side is not a check hit: exit trace mode and reissue
    // as an ordinary data request.
    use nova::cl::types::ICACHE_LINE_REF_EMPTY;
    let mk_ft = |pc: u64| FTQInsertReq {
        tid: 0,
        bb_idx: Some(1),
        start_pc: pc,
        end_pc: pc + 4,
        pred_target: pc + 4,
        pred_target_valid: false,
        is_branch: false,
        term_kind: TermKind::NoTerminal,
        term_slot: Some(1),
        window_base: pc,
        slots_valid: 0b11,
    };
    let install_entry = |pc: u64, lref: ICacheLineRef| -> usize {
        let mut dreq = TRACE_DIR_INSTALL_REQ_EMPTY;
        dreq.start_pc = pc;
        dreq.tid = 0;
        dreq.ctx = TraceContextId {
            priv_mode: VM_CONTEXT_M_BARE.cur_priv,
            virt: VM_CONTEXT_M_BARE.v,
            satp: VM_CONTEXT_M_BARE.satp,
            vsatp: VM_CONTEXT_M_BARE.vsatp,
            hgatp: VM_CONTEXT_M_BARE.hgatp,
            perm_bits: 0,
        };
        dreq.bank0_count = 1;
        dreq.path.ft_count = 1;
        dreq.path.line_refs[0] = lref;
        let (eidx, ver) = tdir.borrow_mut().install_alloc(dreq);
        let mut breq = PAYLOAD_INSTALL_REQ_EMPTY;
        breq.entry_idx = eidx;
        breq.version = ver;
        breq.bank0_count = 1;
        breq.bank0[0] = TRACE_TEMPLATE_EMPTY;
        breq.bank0[0].inst = 0x0010_0093;
        breq.bank0[0].is_32bit = true;
        tbuf.borrow_mut().install_payload(breq);
        eidx
    };
    let respond = |sim: &mut Sim, txn_id: u16, status: ICacheCheckStatus, lref: ICacheLineRef| {
        let mut r = ICACHE_TO_FETCH_RESP_EMPTY;
        r.valid = true;
        r.txn_id = txn_id;
        r.check_status = status;
        r.line_ref = lref;
        r.line_ref_usable = lref.valid;
        r.data = win_data;
        sim.tick_with(|| ic_resp_in.call(r));
        for _ in 0..4 {
            sim.tick();
        }
    };
    let drain = |sim: &mut Sim| {
        sim.tick_with(|| drain_in.call(DecodeDrainSelReq { tid_sel: 0, tid_sel_valid: true }));
        sim.tick();
    };

    // Clear the CheckMiss reissue first.
    respond(&mut sim, req2.txn_id, ICacheCheckStatus::Data, lref);
    drain(&mut sim);
    assert!(!dut.borrow().state_in_trace_mode[0]);

    // 4. Invalid staged ref + invalid response ref: not a check hit.
    let _eidx_empty = install_entry(0x2000, ICACHE_LINE_REF_EMPTY);
    sim.tick();
    sim.tick_with(|| ftq_in.call(mk_ft(0x2000)));
    for _ in 0..3 {
        sim.tick();
    }
    assert_eq!(ic_sink.borrow().len, 5);
    let req_cold2 = ic_sink.borrow().items[4];
    assert!(!req_cold2.check_only, "cold entry must issue check_only=false");
    respond(&mut sim, req_cold2.txn_id, ICacheCheckStatus::Data, ICACHE_LINE_REF_EMPTY);
    drain(&mut sim);
    assert!(dut.borrow().state_in_trace_mode[0], "cold entry must enter trace mode");

    sim.tick_with(|| ftq_in.call(mk_ft(0x2000)));
    for _ in 0..3 {
        sim.tick();
    }
    assert_eq!(ic_sink.borrow().len, 6);
    let req_chk2 = ic_sink.borrow().items[5];
    assert!(req_chk2.check_only, "established trace hit must issue check_only=true");
    respond(&mut sim, req_chk2.txn_id, ICacheCheckStatus::CheckHit, ICACHE_LINE_REF_EMPTY);
    assert!(
        !dut.borrow().state_in_trace_mode[0],
        "check hit with invalid staged/response ref must exit trace mode"
    );
    assert_eq!(ic_sink.borrow().len, 7, "invalid-ref check hit must reissue as data");
    let req_re2 = ic_sink.borrow().items[6];
    assert!(!req_re2.check_only, "reissued request must have check_only=false");
    respond(&mut sim, req_re2.txn_id, ICacheCheckStatus::Data, ICACHE_LINE_REF_EMPTY);
    drain(&mut sim);

    // 5. Valid staged ref + invalid response ref: not a check hit,
    // and the stale directory entry is revoked.
    let lref3 = ICacheLineRef { valid: true, set: 3, way: 0, gen: 5 };
    let eidx3 = install_entry(0x3000, lref3);
    sim.tick();
    sim.tick_with(|| ftq_in.call(mk_ft(0x3000)));
    for _ in 0..3 {
        sim.tick();
    }
    assert_eq!(ic_sink.borrow().len, 8);
    let req_cold3 = ic_sink.borrow().items[7];
    assert!(!req_cold3.check_only);
    respond(&mut sim, req_cold3.txn_id, ICacheCheckStatus::Data, lref3);
    drain(&mut sim);
    assert!(dut.borrow().state_in_trace_mode[0]);

    sim.tick_with(|| ftq_in.call(mk_ft(0x3000)));
    for _ in 0..3 {
        sim.tick();
    }
    assert_eq!(ic_sink.borrow().len, 9);
    let req_chk3 = ic_sink.borrow().items[8];
    assert!(req_chk3.check_only);
    respond(&mut sim, req_chk3.txn_id, ICacheCheckStatus::CheckHit, ICACHE_LINE_REF_EMPTY);
    assert!(
        !dut.borrow().state_in_trace_mode[0],
        "check hit with invalid response ref must exit trace mode"
    );
    assert!(
        !tdir.borrow().entries[eidx3].valid,
        "invalid response ref must revoke the staged directory entry"
    );
    assert_eq!(ic_sink.borrow().len, 10, "invalid-ref check hit must reissue as data");
    assert!(!ic_sink.borrow().items[9].check_only);
}

// ICache spec 4.8a dual bank conflict, Fetch leg (audit rows
// D1/D3/D4): the older lane accepts, the refused younger FT stays
// at the FTQ cursor, and the next cycle re-presents it paired
// with its successor (phase recovery). The older FT is never
// re-presented and no prediction replay (resteer) occurs. The
// sink models the ICache refusal; the ICache bank-conflict
// acceptance itself has block evidence in icache_uvm/fe1_slice2.
#[test]
fn dual_bank_conflict_refused_younger_represents_with_successor() {
    let mut h = Harness::<1>::new(None);
    h.ic_sink.borrow_mut().refuse_bank_conflict = true;
    let fi = h.ftq_in.clone();
    let fpi = h.ftq_pair_in.clone();
    // A [0x1000,0x1020) taken to B [0x1080,0x10a0); C is B's
    // fallthrough [0x10a0,0x10c0). Window chunks: A 128%4=0,
    // B 132%4=0 (same bank as A), C 133%4=1 (distinct from B).
    // A+B arrive as one BAC pair insert, as in composition.
    let mk = |bb: usize, start: u64, end: u64, target: u64| FTQInsertReq {
        tid: 0,
        bb_idx: Some(bb),
        start_pc: start,
        end_pc: end,
        pred_target: target,
        pred_target_valid: target != 0,
        is_branch: target != 0,
        term_kind: if target != 0 {
            TermKind::Taken
        } else {
            TermKind::NoTerminal
        },
        term_slot: None,
        window_base: start,
        slots_valid: 0,
    };
    let pair = FTQPairInsertReq {
        tid: 0,
        fts: [mk(1, 0x1000, 0x1020, 0x1080), mk(2, 0x1080, 0x10a0, 0)],
        count: 2,
    };
    h.sim.tick_with(|| fpi.call(pair));
    let c = mk(3, 0x10a0, 0x10c0, 0);
    h.sim.tick_with(|| fi.call(c));
    for _ in 0..6 {
        h.sim.tick();
    }
    let sink = h.ic_sink.borrow();
    let bundles = &sink.bundles[..sink.bundle_len];
    assert_eq!(bundles.len(), 2);
    assert_eq!(&bundles[0][1..], &[2, 1, 0x1000, 0x1080]);
    assert_eq!(&bundles[1][1..], &[2, 2, 0x1080, 0x10a0]);
    assert_eq!(
        bundles[1][0],
        bundles[0][0] + 1,
        "B+C re-presents in the cycle after the refusal, no bubble"
    );
    // A is presented exactly once; B twice (refused, then
    // accepted); C once. No duplicate older request.
    let presented: Vec<u64> = sink.items[..sink.len].iter().map(|r| r.vaddr).collect();
    assert_eq!(presented, vec![0x1000, 0x1080, 0x1080, 0x10a0]);
    drop(sink);
    // No prediction replay: Fetch never resteers the predictor
    // for a bank-conflict refusal.
    assert!(
        h.resteer_sink.borrow().last.is_none(),
        "bank-conflict refusal must not replay prediction"
    );
}
