//! End-to-end integration test for the composed 10-component FrontendV2
//! pipeline (BACV2 + BPredUnitV2CL + BTBBankV2 + GshareV2CL + RAS +
//! SimpleIndirectPredictor + FTQ + FetchCL + DecodeCL + FrontendBridgeCL):
//! FT generation -> I-cache request -> instruction assembly -> pull-model
//! Decode -> Rename batch emit + BTB-missed JAL decode_bpu_correction ->
//! BAC redirect, reset, and FST trace.

use nova::cl::bac_v2::BACV2;
use nova::cl::frontend::{FrontendBridgeCL, FrontendV2};
use nova::cl::icache_v2::FetchReqLanes;
use nova::cl::types::{
    DecodeToRenameReq, FetchToICacheReq, FrontendBackwardCtrl, ICacheFlushReq, ICacheToFetchResp,
    VMContext, DYN_INST_DR_EMPTY, FETCH_TO_ICACHE_REQ_EMPTY, ICACHE_FLUSH_REQ_EMPTY,
    ICACHE_TO_FETCH_RESP_EMPTY, VM_CONTEXT_M_BARE,
};
use ratchet::{bind, cl_component, cl_impl, Bits, Caller, PendingBatch, Sim};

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
    pub fn recv(&mut self, msg: FetchReqLanes) -> usize {
        let mut i = 0;
        while i < msg.count {
            self.q.push(msg.reqs[i]);
            i += 1;
        }
        msg.count
    }
    #[callee]
    pub fn flush(&mut self, _msg: ICacheFlushReq) {}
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
struct RenameSink {
    #[state(default = [DecodeToRenameReq { valid: [false; 4], insts: [DYN_INST_DR_EMPTY; 4], size: 0 }; 8])]
    pub items: [DecodeToRenameReq<4>; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<DecodeToRenameReq<4>, 8>,
}
impl RenameSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl RenameSink {
    #[callee]
    pub fn recv(&mut self, msg: DecodeToRenameReq<4>) {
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

fn pack_words(words: &[(usize, u32)]) -> Bits<512> {
    let mut b = Bits::<512>::ZERO;
    for &(slot32, w) in words {
        let mut v = Bits::<512>::from_u64(w as u64);
        v = v << (slot32 * 32);
        b = b | v;
    }
    b
}

#[test]
fn test_frontend_v2_end_to_end_fetch_decode_and_jal_resteer() {
    let mut sim = Sim::new();
    sim.set_sched_seed(42);

    let fe: FrontendV2<1, 4, 8, 16, 4> = FrontendV2::build(&mut sim, "fe", false);
    let ic_sink = sim.add_named("ic_sink", ICacheReqSink::construct());
    let ren_sink = sim.add_named("ren_sink", RenameSink::construct());
    let csr = sim.add_named("csr", CsrStub::construct());
    let csr_dec = sim.add_named("csr_dec", CsrStub::construct());

    {
        let mut f = fe.fetch.borrow_mut();
        bind(&mut f.icache_req, &ic_sink, ICacheReqSink::recv_ref());
        bind(&mut f.icache_flush, &ic_sink, ICacheReqSink::flush_ref());
        bind(&mut f.csr_read, &csr, CsrStub::read_ref());
        bind(&mut f.csr_vm_read, &csr, CsrStub::vm_read_ref());
    }
    {
        let mut d = fe.decode.borrow_mut();
        bind(&mut d.decode_to_rename, &ren_sink, RenameSink::recv_ref());
        bind(&mut d.csr_read, &csr_dec, CsrStub::read_ref());
    }

    let mut set_pc_in: Caller<(usize, u64), ()> = Caller::unbound();
    let mut ic_resp_in: Caller<ICacheToFetchResp, ()> = Caller::unbound();
    let mut bc_in: Caller<FrontendBackwardCtrl<1>, ()> = Caller::unbound();
    bind(&mut set_pc_in, &fe.bac, BACV2::<1>::set_pc_ref());
    bind(&mut ic_resp_in, &fe.bridge, FrontendBridgeCL::<1>::icache_resp_ref());
    bind(&mut bc_in, &fe.bridge, FrontendBridgeCL::<1>::backward_ctrl_ref());
    sim.declare_external(&set_pc_in);
    sim.declare_external(&ic_resp_in);
    sim.declare_external(&bc_in);

    sim.elaborate().expect("elaborate composed 10-block FrontendV2");

    // 1. Seed PC = 0x1000 and advance until Fetch issues I-cache request for 0x1000.
    sim.tick_with(|| set_pc_in.call((0, 0x1000)));
    for _ in 0..5 {
        sim.tick();
        if ic_sink.borrow().len >= 1 {
            break;
        }
    }
    assert!(ic_sink.borrow().len >= 1);
    let req0 = ic_sink.borrow().items[0];
    assert_eq!(req0.vaddr, 0x1000);

    // B10 parity geometry defaults on composed FrontendV2.
    assert_eq!(fe.bpu.borrow().state_rows.len(), 64);
    assert_eq!(fe.l1_cpred.counter_count(), 4096);
    assert_eq!(fe.ipred.borrow().target_cache.len(), 64);
    assert_eq!(fe.ipred.borrow().target_cache[0].len(), 4);
    assert_eq!(fe.ipred.borrow().ckpt_data.len(), 64);

    let windows = fe.bac.borrow().state_perf_fts_inserted.get();
    let counters = fe.l1_cpred.perf();
    assert!(windows > 0);
    assert_eq!(counters.port_reads, 16 * windows);
    assert_eq!(counters.port_read_accesses, counters.port_reads);
    assert_eq!(counters.port_read_collisions, 0);
    assert_eq!(counters.bank_reads[..16], [windows; 16]);

    // 2. Return 2 instructions at 0x1000:
    //    0x1000: addi x1, x2, 5    (0x0051_0093)
    //    0x1004: jal  x1, +0x100   (0x1000_00EF -> target 0x1104, BTB miss -> Fetch resteer)
    let mut resp0 = ICACHE_TO_FETCH_RESP_EMPTY;
    resp0.valid = true;
    resp0.txn_id = req0.txn_id;
    resp0.data = pack_words(&[(0, 0x0051_0093), (1, 0x1000_00EF)]);
    sim.tick_with(|| ic_resp_in.call(resp0));

    // Advance pipeline: Fetch completes the cause and redirects BAC before forwarding it to Decode.
    for _ in 0..10 {
        sim.tick();
    }

    assert!(ren_sink.borrow().len >= 1);
    let batch = ren_sink.borrow().items[0];
    assert!(batch.size >= 2);
    assert_eq!(batch.insts[0].pc, 0x1000);
    assert_eq!(batch.insts[1].pc, 0x1004);
    assert!(batch.insts[1].pred_taken);
    assert_eq!(batch.insts[1].pred_pc, 0x1104);
    assert!(fe.bac.borrow().state_perf_squashes.get() >= 1);
    assert!(fe.bac.borrow().state_bac_pc[0] >= 0x1104);

    // Reset + FST trace smoke.
    let path = std::env::temp_dir().join("nova_frontend_v2_trace.fst");
    sim.trace_fst(&path).expect("trace starts");
    sim.tick_reset();
    sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
    let _ = (ICACHE_FLUSH_REQ_EMPTY, &bc_in);
}
