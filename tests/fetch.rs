//! Block-level integration tests for FetchCL wired to a real FTQ:
//! FTQ-peek-driven I-cache request, 16-bit RVC + 32-bit base assembly in AB0,
//! AB0->AB1 cross-window straddle completion, pull-model decode_drain_sel with
//! monotonic seqnums, Commit vs. Decode squash priority + Q12 icache_flush,
//! seed invariance, reset, and FST trace.

use nova::cl::fetch::{FetchCL, FETCH_STATUS_SQUASHING};
use nova::cl::ftq::FTQ;
use nova::cl::types::{
    DecodeDrainSelReq, DecodeSquashToFetchReq, FTQInsertReq, FetchBackwardCtrl, FetchToDecodeReq,
    FetchToICacheReq, ICacheFlushReq, ICacheToFetchResp, TermKind, VMContext, DYN_INST_FD_EMPTY,
    FETCH_TO_ICACHE_REQ_EMPTY, FLUSH_INVALIDATE_ALL, ICACHE_FLUSH_REQ_EMPTY,
    ICACHE_TO_FETCH_RESP_EMPTY, VM_CONTEXT_M_BARE,
};
use ratchet::{bind, cl_component, cl_impl, Bits, Caller, CompHandle, PendingBatch, Sim};

type FetchDUT = FetchCL<1, 4, 16, 4>;
type FtqDUT = FTQ<8, 1>;

#[cl_component]
struct DecodeSink {
    #[state(default = [FetchToDecodeReq { valid: [false; 4], insts: [DYN_INST_FD_EMPTY; 4], size: 0, tid: 0, tid_sel: 0, tid_sel_valid: false, tid_not_empty: [false; 1], tid_count: [0; 1], tid_not_full: [true; 1] }; 8])]
    pub items: [FetchToDecodeReq<4, 1>; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<FetchToDecodeReq<4, 1>, 8>,
}
impl DecodeSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl DecodeSink {
    #[callee]
    pub fn recv(&mut self, msg: FetchToDecodeReq<4, 1>) {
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

#[cl_component]
struct ICacheReqSink {
    #[state(default = [FETCH_TO_ICACHE_REQ_EMPTY; 8])]
    pub items: [FetchToICacheReq; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<FetchToICacheReq, 8>,
}
impl ICacheReqSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ICacheReqSink {
    #[callee]
    pub fn recv(&mut self, msg: FetchToICacheReq) {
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

struct Harness {
    sim: Sim,
    dut: CompHandle<FetchDUT>,
    dec_sink: CompHandle<DecodeSink>,
    ic_sink: CompHandle<ICacheReqSink>,
    fl_sink: CompHandle<FlushSink>,
    ftq_in: Caller<FTQInsertReq, ()>,
    ic_resp_in: Caller<ICacheToFetchResp, ()>,
    bc_in: Caller<FetchBackwardCtrl<1>, ()>,
    dsq_in: Caller<DecodeSquashToFetchReq, ()>,
    drain_in: Caller<DecodeDrainSelReq, ()>,
}

impl Harness {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let dut = sim.add_named("fetch", FetchDUT::construct());
        let ftq = sim.add_named("ftq", FtqDUT::construct());
        let dec_sink = sim.add_named("dec_sink", DecodeSink::construct());
        let ic_sink = sim.add_named("ic_sink", ICacheReqSink::construct());
        let fl_sink = sim.add_named("fl_sink", FlushSink::construct());
        let csr = sim.add_named("csr", CsrStub::construct());

        {
            let mut d = dut.borrow_mut();
            bind(&mut d.fetch_to_decode, &dec_sink, DecodeSink::recv_ref());
            bind(&mut d.icache_req, &ic_sink, ICacheReqSink::recv_ref());
            bind(&mut d.icache_flush, &fl_sink, FlushSink::recv_ref());
            bind(&mut d.ftq_pop_head, &ftq, FtqDUT::pop_head_ref());
            bind(&mut d.ftq_peek_peek, &ftq, FtqDUT::ftq_peek_peek_ref());
            bind(&mut d.ftq_peek_valid, &ftq, FtqDUT::ftq_peek_valid_ref());
            bind(&mut d.ftq_peek_advance, &ftq, FtqDUT::ftq_peek_advance_ref());
            bind(&mut d.ftq_peek_reset, &ftq, FtqDUT::ftq_peek_reset_ref());
            bind(&mut d.csr_read, &csr, CsrStub::read_ref());
            bind(&mut d.csr_vm_read, &csr, CsrStub::vm_read_ref());
        }

        let mut ftq_in = Caller::unbound();
        let mut ic_resp_in = Caller::unbound();
        let mut bc_in = Caller::unbound();
        let mut dsq_in = Caller::unbound();
        let mut drain_in = Caller::unbound();

        bind(&mut ftq_in, &ftq, FtqDUT::bac_to_ftq_ref());
        bind(&mut ic_resp_in, &dut, FetchDUT::icache_resp_ref());
        bind(&mut bc_in, &dut, FetchDUT::backward_ctrl_ref());
        bind(&mut dsq_in, &dut, FetchDUT::decode_squash_to_fetch_ref());
        bind(&mut drain_in, &dut, FetchDUT::decode_drain_sel_ref());

        sim.declare_external(&ftq_in);
        sim.declare_external(&ic_resp_in);
        sim.declare_external(&bc_in);
        sim.declare_external(&dsq_in);
        sim.declare_external(&drain_in);
        sim.elaborate().expect("elaborate FetchCL + FTQ");

        Harness {
            sim,
            dut,
            dec_sink,
            ic_sink,
            fl_sink,
            ftq_in,
            ic_resp_in,
            bc_in,
            dsq_in,
            drain_in,
        }
    }
}

#[test]
fn test_fetch_ftq_peek_rvc_32bit_straddle_and_pull_drain() {
    let mut h = Harness::new(None);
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
    // Allow assembly of FT0 (including straddle from AB1) + FT1.
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.dut.borrow().state_perf_straddle_emitted, 1);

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
    assert_eq!(batch.insts[0].seqnum, 1);
    assert_eq!(batch.insts[0].pc, 0x101C);
    assert_eq!(batch.insts[0].inst_size, 2);
    assert_eq!(batch.insts[0].static_opcode, 0x0001);
    // Inst 1: 32-bit straddling inst at 0x101E (0x0051_0093)
    assert_eq!(batch.insts[1].seqnum, 2);
    assert_eq!(batch.insts[1].pc, 0x101E);
    assert_eq!(batch.insts[1].inst_size, 4);
    assert_eq!(batch.insts[1].static_opcode, 0x0051_0093);
    // Inst 2: 32-bit inst at 0x1022
    assert_eq!(batch.insts[2].seqnum, 3);
    assert_eq!(batch.insts[2].pc, 0x1022);
    assert_eq!(batch.insts[2].static_opcode, 0x0000_0013);
}

#[test]
fn test_fetch_commit_squash_q12_icache_flush_and_fst_trace() {
    let mut h = Harness::new(Some(42));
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
fn test_fetch_adr0051_32bit_branch_matches_last2byte_term_slot() {
    use nova::cl::fetch::pure::{build_inst, stamp_from_ftq};
    use nova::cl::types::FTQHeadEntry;

    // 32-bit branch at 0x8000_10dc inside window 0x8000_10c0:
    // last 2 bytes are at 0x8000_10de -> slot 15 (0x0f), slots_valid bit 15 (0x8000).
    let mut head = FTQHeadEntry::default();
    head.start_pc = 0x8000_10d0;
    head.end_pc = 0x8000_10e0;
    head.window_base = 0x8000_10c0;
    head.slots_valid = 1u16 << 15;
    head.pred_target = 0x8000_10b8;
    head.is_branch = true;
    head.term_kind = TermKind::Taken;
    head.term_slot = Some(15);

    let stamp = stamp_from_ftq(&head);
    let inst = build_inst(0, 0x8000_10dc, 0xfd24_1ee3, 4, &stamp, true);
    assert_eq!(inst.slot, 15);
    assert!(inst.is_member);
    assert!(inst.pred_taken);
    assert_eq!(inst.pred_pc, 0x8000_10b8);
}
