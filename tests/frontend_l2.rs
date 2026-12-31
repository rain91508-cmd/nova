//! End-to-end integration tests for the composed 14-component multi-cycle
//! FrontendV2MultiCycle pipeline (BACV2 + BPredUnitV2CL + WindowTransport +
//! L1/L2 BTBBankV2 + BTBTargetedClearPair + L1/L2 GshareV2CL + RAS +
//! SimpleIndirectPredictor + FTQ + FetchCL + DecodeCL + FrontendBridgeCL).

use nova::cl::bac_v2::BACV2;
use nova::cl::bpred_unit_v2::{BPredConfig, CPRED_GSHARE};
use nova::cl::frontend::{BtbL2T, FrontendBridgeCL, FrontendV2, GshL2T};
use nova::cl::icache_v2::FetchReqLanes;
use nova::cl::params::{
    BPU_GHR_WIDTH, CPRED_L1_COUNTERS, CPRED_L2_COUNTERS, FT_SIZE_SLOTS, MAX_BPU_HISTORY_DEPTH,
};
use nova::cl::types::{
    BTBWindowRecord, BTBWindowResp, BranchType, CPredFillReqV2, DecodeToRenameReq,
    FetchToICacheReq, FrontendBackwardCtrl, ICacheFlushReq, ICacheToFetchResp, VMContext,
    BTB_WINDOW_REC_EMPTY, DYN_INST_DR_EMPTY, FETCH_TO_ICACHE_REQ_EMPTY, ICACHE_FLUSH_REQ_EMPTY,
    ICACHE_TO_FETCH_RESP_EMPTY, VM_CONTEXT_M_BARE,
};
use ratchet::{bind, cl_component, cl_impl, Bits, Caller, PendingBatch, Sim};

#[cl_component]
struct ICacheReqSink {
    #[state(default = [FETCH_TO_ICACHE_REQ_EMPTY; 16])]
    pub items: [FetchToICacheReq; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<FetchToICacheReq, 16>,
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
            if self.len < 16 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct RenameSink {
    #[state(default = [DecodeToRenameReq { valid: [false; 4], insts: [DYN_INST_DR_EMPTY; 4], size: 0 }; 16])]
    pub items: [DecodeToRenameReq<4>; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<DecodeToRenameReq<4>, 16>,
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
            if self.len < 16 {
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

type FeL2 = FrontendV2<
    1,
    4,
    8,
    16,
    4,
    16,
    16,
    MAX_BPU_HISTORY_DEPTH,
    BPU_GHR_WIDTH,
    CPRED_L1_COUNTERS,
    true,
    2,
    CPRED_GSHARE,
    CPRED_GSHARE,
>;
type BtbL2 = BtbL2T<64>;
type GshL2 = GshL2T<CPRED_L2_COUNTERS, BPU_GHR_WIDTH, MAX_BPU_HISTORY_DEPTH>;

#[test]
fn test_frontend_v2_multi_cycle_l2_repair_fetch_decode_and_jal_resteer() {
    let mut sim = Sim::new();
    sim.set_sched_seed(42);

    let fe = FeL2::build_with_config(
        &mut sim,
        "fe_l2",
        BPredConfig {
            l2_enable: true,
            predict_latency: 2,
            ..BPredConfig::default()
        },
    );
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
    let mut l2_btb_seed: Caller<BTBWindowResp<FT_SIZE_SLOTS>, ()> = Caller::unbound();
    let mut l2_cpred_seed: Caller<CPredFillReqV2, ()> = Caller::unbound();
    bind(&mut set_pc_in, &fe.bac, BACV2::<1>::set_pc_ref());
    bind(&mut ic_resp_in, &fe.bridge, FrontendBridgeCL::<1>::icache_resp_ref());
    bind(&mut bc_in, &fe.bridge, FrontendBridgeCL::<1>::backward_ctrl_ref());
    bind(&mut l2_btb_seed, fe.btb_l2.as_ref().unwrap(), BtbL2::fill_req_ref());
    bind(&mut l2_cpred_seed, fe.l2_cpred.as_ref().unwrap().as_gshare().unwrap(), GshL2::fill_req_ref());
    sim.declare_external(&set_pc_in);
    sim.declare_external(&ic_resp_in);
    sim.declare_external(&bc_in);
    sim.declare_external(&l2_btb_seed);
    sim.declare_external(&l2_cpred_seed);

    sim.elaborate().expect("elaborate composed 14-block FrontendV2MultiCycle");

    // 1. Seed L2 BTB with a DirectCond branch at 0x1004 (32-bit inst at 0x1004 -> last2 key 0x1006, slot 3)
    //    targeting 0x1200, and L2 Gshare counter = 3 (strongly taken). L1 is empty -> forces L2 repair + retry.
    let mut win = BTBWindowResp {
        window_base: 0x1000,
        records: [BTB_WINDOW_REC_EMPTY; FT_SIZE_SLOTS],
        count: 1,
    };
    win.records[0] = BTBWindowRecord {
        valid: true,
        offset: 3, // key 0x1006 = last 2 bytes of 32-bit branch at 0x1004
        br_type: BranchType::DirectCond,
        target: 0x1200,
        is_call: false,
        is_return: false,
        is_indirect: false,
        is_uncond: false,
    };
    sim.tick_with(|| {
        l2_btb_seed.call(win);
        l2_cpred_seed.call(CPredFillReqV2 {
            key: 0x1006,
            value: 3,
            ghr: 0,
        });
    });

    // 2. Seed PC = 0x1000 and advance until L2 mismatch retry completes and Fetch issues
    //    post-retry I-cache requests for 0x1000 and 0x1200.
    sim.tick_with(|| set_pc_in.call((0, 0x1000)));
    let mut drained_pre = 0usize;
    for _ in 0..24 {
        let pending_pre = if fe.bac.borrow().retry_consumed.get() == 0 && drained_pre < ic_sink.borrow().len {
            let r = ic_sink.borrow().items[drained_pre];
            drained_pre += 1;
            Some(r)
        } else {
            None
        };
        if let Some(r) = pending_pre {
            let mut resp = ICACHE_TO_FETCH_RESP_EMPTY;
            resp.valid = true;
            resp.txn_id = r.txn_id;
            sim.tick_with(|| ic_resp_in.call(resp));
        } else {
            sim.tick();
        }
        let sink = ic_sink.borrow();
        let has_1200 = (0..sink.len).any(|i| sink.items[i].vaddr == 0x1200);
        if fe.bac.borrow().retry_consumed.get() >= 1 && has_1200 {
            break;
        }
    }

    assert_eq!(fe.transport.as_ref().unwrap().borrow().retry_total.get(), 1, "expected 1 L2 mismatch retry");
    assert_eq!(fe.bac.borrow().retry_consumed.get(), 1);
    assert!(fe.l1_cpred.perf().cpred_fills >= 1);
    assert_eq!(fe.btb.borrow().committed_window(0x1000).count, 1);
    let sink = ic_sink.borrow();
    let req0 = (0..sink.len).rev().map(|i| sink.items[i]).find(|r| r.vaddr == 0x1000).expect("post-retry 0x1000 req");
    let req1 = (0..sink.len).rev().map(|i| sink.items[i]).find(|r| r.vaddr == 0x1200).expect("post-retry 0x1200 req");
    drop(sink);
    assert_eq!(req0.vaddr, 0x1000);
    assert_eq!(req1.vaddr, 0x1200);

    // 3. Return instructions:
    //    0x1000: addi x1, x2, 5      (0x0051_0093)
    //    0x1004: beq  x0, x0, +0x1fc (0x1ec0_0e63 -> taken branch matching L2 prediction to 0x1200)
    let mut resp0 = ICACHE_TO_FETCH_RESP_EMPTY;
    resp0.valid = true;
    resp0.txn_id = req0.txn_id;
    resp0.data = pack_words(&[(0, 0x0051_0093), (1, 0x1EC0_0E63)]);
    sim.tick_with(|| ic_resp_in.call(resp0));

    //    0x1200: addi x3, x0, 1      (0x0010_0193)
    //    0x1204: jal  x1, +0x100     (0x1000_00EF -> target 0x1304, BTB miss -> Fetch resteer!)
    let mut resp1 = ICACHE_TO_FETCH_RESP_EMPTY;
    resp1.valid = true;
    resp1.txn_id = req1.txn_id;
    resp1.data = pack_words(&[(0, 0x0010_0193), (1, 0x1000_00EF)]);
    sim.tick_with(|| ic_resp_in.call(resp1));

    for _ in 0..20 {
        sim.tick();
    }

    assert!(ren_sink.borrow().len >= 1);
    assert!(fe.bac.borrow().state_perf_squashes.get() >= 1);
    assert!(fe.bac.borrow().state_bac_pc[0] >= 0x1304);
    assert_eq!(fe.bpu.borrow().state_i1_violation.get(), 0);
    assert_eq!(fe.bpu.borrow().state_release_accounting_mismatch.get(), 0);
    let _ = (ICACHE_FLUSH_REQ_EMPTY, &bc_in);
}

#[test]
fn test_frontend_v2_multi_cycle_false_terminal_replays_and_clears_both_btb_levels() {
    let mut sim = Sim::new();
    sim.set_sched_seed(7);

    let fe = FeL2::build_with_config(
        &mut sim,
        "fe_l2_clr",
        BPredConfig {
            l2_enable: true,
            predict_latency: 2,
            ..BPredConfig::default()
        },
    );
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
    let mut l2_btb_seed: Caller<BTBWindowResp<FT_SIZE_SLOTS>, ()> = Caller::unbound();
    bind(&mut set_pc_in, &fe.bac, BACV2::<1>::set_pc_ref());
    bind(&mut ic_resp_in, &fe.bridge, FrontendBridgeCL::<1>::icache_resp_ref());
    bind(&mut bc_in, &fe.bridge, FrontendBridgeCL::<1>::backward_ctrl_ref());
    bind(&mut l2_btb_seed, fe.btb_l2.as_ref().unwrap(), BtbL2::fill_req_ref());
    sim.declare_external(&set_pc_in);
    sim.declare_external(&ic_resp_in);
    sim.declare_external(&bc_in);
    sim.declare_external(&l2_btb_seed);

    sim.elaborate().expect("elaborate composed multi-cycle clear test");

    // Seed L2 BTB with a bogus always-taken DirectUncond at key 0x1006 (slot 3) -> 0x2000.
    let mut win = BTBWindowResp {
        window_base: 0x1000,
        records: [BTB_WINDOW_REC_EMPTY; FT_SIZE_SLOTS],
        count: 1,
    };
    win.records[0] = BTBWindowRecord {
        valid: true,
        offset: 3, // key 0x1006
        br_type: BranchType::DirectUncond,
        target: 0x2000,
        is_call: false,
        is_return: false,
        is_indirect: false,
        is_uncond: true,
    };
    sim.tick_with(|| l2_btb_seed.call(win));

    sim.tick_with(|| set_pc_in.call((0, 0x1000)));
    for _ in 0..24 {
        sim.tick();
        let sink = ic_sink.borrow();
        let has_1000 = (0..sink.len).any(|i| sink.items[i].vaddr == 0x1000);
        if fe.bac.borrow().retry_consumed.get() >= 1 && fe.btb.borrow().committed_window(0x1000).count == 1 && has_1000 {
            // Tick once more so Fetch issues the post-retry 0x1000 request.
            drop(sink);
            sim.tick();
            sim.tick();
            break;
        }
    }
    let sink = ic_sink.borrow();
    let req0 = (0..sink.len).rev().map(|i| sink.items[i]).find(|r| r.vaddr == 0x1000).expect("post-retry 0x1000 req");
    drop(sink);
    assert_eq!(req0.vaddr, 0x1000);
    // L2 refill populated L1 BTB before Fetch got the finalized FT.
    assert_eq!(fe.btb.borrow().committed_window(0x1000).count, 1);
    assert_eq!(fe.btb_l2.as_ref().unwrap().borrow().committed_window(0x1000).count, 1);

    // Return two plain non-branch `addi` instructions at 0x1000 and 0x1004.
    // Fetch detects the false taken terminal at key 0x1006, keeps the 2 instructions,
    // redirects BAC to fall-through 0x1008, and fires BTBTargetedClearPair(0x1006).
    let mut resp0 = ICACHE_TO_FETCH_RESP_EMPTY;
    resp0.valid = true;
    resp0.txn_id = req0.txn_id;
    resp0.data = pack_words(&[(0, 0x0051_0093), (1, 0x0010_8093)]);
    sim.tick_with(|| ic_resp_in.call(resp0));

    for _ in 0..20 {
        sim.tick();
    }

    // Both L1 and L2 BTB must have cleared the bogus 0x1006 record.
    assert_eq!(
        fe.btb.borrow().committed_window(0x1000).count,
        0,
        "paired clear should remove bogus record from L1 BTB"
    );
    assert_eq!(
        fe.btb_l2.as_ref().unwrap().borrow().committed_window(0x1000).count,
        0,
        "paired clear should remove bogus record from L2 BTB"
    );
    // Decode received the 2 valid non-branch instructions and BAC moved past 0x1008.
    assert!(ren_sink.borrow().len >= 1);
    assert_eq!(ren_sink.borrow().items[0].insts[0].pc, 0x1000);
    assert_eq!(ren_sink.borrow().items[0].insts[1].pc, 0x1004);
    assert!(fe.bac.borrow().state_bac_pc[0] >= 0x1008);
    let _ = (ICACHE_FLUSH_REQ_EMPTY, &bc_in);
}
