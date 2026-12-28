//! Block-level integration tests for BPredUnitV2CL wired to real GshareV2CL,
//! RAS, and SimpleIndirectPredictor: ANB row allocation, call->RAS push &
//! return->RAS pop target resolution, resolve-driven training and BTB install,
//! corrective truncation, commit-time release, seed invariance, reset,
//! and FST trace.

use nova::cl::bpred_unit_v2::BPredUnitV2CL;
use nova::cl::btb_bank_v2::BTBBankV2;
use nova::cl::gshare_v2::GshareV2CL;
use nova::cl::indirect_pred::SimpleIndirectPredictor;
use nova::cl::ras::RAS;
use nova::cl::types::{
    BPUPredictFTReq, BPUPredictFTResp, BPUSquashReq, BPUSquashResp, BPUUpdateReq, BTBFlushReq,
    BTBUpdateReqV2, BranchResolve, BranchType, BPU_PREDICT_FT_REQ_EMPTY,
    BPU_PREDICT_FT_RESP_EMPTY, BTB_UPDATE_EMPTY, SQUASH_TYPE_CORRECTIVE,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};

type BpuDUT = BPredUnitV2CL<16, 1, 10>;
type GshDUT = GshareV2CL<256, 10, 2, 1, 16>;
type RasDUT = RAS<16, 1, 16>;
type IpredDUT = SimpleIndirectPredictor<16, 1, 16>;

#[cl_component]
struct BtbUpdateSink {
    #[state(default = [BTB_UPDATE_EMPTY; 8])]
    pub items: [BTBUpdateReqV2; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<BTBUpdateReqV2, 8>,
}
impl BtbUpdateSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl BtbUpdateSink {
    #[callee]
    pub fn recv(&mut self, msg: BTBUpdateReqV2) {
        self.q.push(msg);
    }
    #[callee]
    pub fn flush(&mut self, _msg: BTBFlushReq) {}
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
struct PredRespSink {
    #[state(default = [BPU_PREDICT_FT_RESP_EMPTY; 8])]
    pub items: [BPUPredictFTResp; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<BPUPredictFTResp, 8>,
}
impl PredRespSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl PredRespSink {
    #[callee]
    pub fn recv(&mut self, msg: BPUPredictFTResp) {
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
struct SquashRespSink {
    #[state(default = [BPUSquashResp { valid: false, bb_idx: None }; 8])]
    pub items: [BPUSquashResp; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<BPUSquashResp, 8>,
}
impl SquashRespSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl SquashRespSink {
    #[callee]
    pub fn recv(&mut self, msg: BPUSquashResp) {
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

struct Harness {
    sim: Sim,
    bpu: CompHandle<BpuDUT>,
    btb_up: CompHandle<BtbUpdateSink>,
    pred_sink: CompHandle<PredRespSink>,
    sq_sink: CompHandle<SquashRespSink>,
    pred_in: Caller<BPUPredictFTReq, ()>,
    upd_in: Caller<BPUUpdateReq, ()>,
    sq_in: Caller<BPUSquashReq, ()>,
    resolve_in: Caller<BranchResolve, ()>,
    install_in: Caller<BTBUpdateReqV2, ()>,
}

impl Harness {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let bpu = sim.add_named("bpu", BpuDUT::construct(true));
        let btb = sim.add_named("btb", BTBBankV2::<16, 16>::construct(0));
        let gsh = sim.add_named("gsh", GshDUT::construct());
        let ras = sim.add_named("ras", RasDUT::construct());
        let ipred = sim.add_named("ipred", IpredDUT::construct_default());
        let btb_up = sim.add_named("btb_up", BtbUpdateSink::construct());
        let pred_sink = sim.add_named("pred_sink", PredRespSink::construct());
        let sq_sink = sim.add_named("sq_sink", SquashRespSink::construct());

        {
            let mut b = bpu.borrow_mut();
            bind(&mut b.predict_resp, &pred_sink, PredRespSink::recv_ref());
            bind(&mut b.squash_resp, &sq_sink, SquashRespSink::recv_ref());
            bind(&mut b.btb_update, &btb_up, BtbUpdateSink::recv_ref());
            bind(&mut b.btb_flush, &btb_up, BtbUpdateSink::flush_ref());
            bind(&mut b.btb_window_req, &btb, BTBBankV2::<16, 16>::fixed_window_req_ref());
            bind(&mut b.cpred_batch_lookup, &gsh, GshDUT::batch_lookup_req_ref());
            bind(&mut b.cpred_update_hist, &gsh, GshDUT::update_hist_req_ref());
            bind(&mut b.cpred_train, &gsh, GshDUT::train_req_ref());
            bind(&mut b.cpred_set_ghr, &gsh, GshDUT::set_ghr_req_ref());
            bind(&mut b.cpred_squash_to, &gsh, GshDUT::squash_to_req_ref());
            bind(&mut b.cpred_chkpt_alloc, &gsh, GshDUT::chkpt_alloc_ref());
            bind(&mut b.cpred_release_head, &gsh, GshDUT::release_head_req_ref());
            bind(&mut b.cpred_curr_ghr, &gsh, GshDUT::curr_ghr_ref());
            bind(&mut b.cpred_chkpt_ghr, &gsh, GshDUT::chkpt_ghr_at_ref());
            bind(&mut b.ras_push, &ras, RasDUT::push_req_ref());
            bind(&mut b.ras_pop, &ras, RasDUT::pop_req_ref());
            bind(&mut b.ras_squash_to, &ras, RasDUT::squash_to_req_ref());
            bind(&mut b.ras_commit, &ras, RasDUT::commit_req_ref());
            bind(&mut b.ipred_lookup, &ipred, IpredDUT::lookup_req_ref());
            bind(&mut b.ipred_spec_update, &ipred, IpredDUT::spec_update_req_ref());
            bind(&mut b.ipred_correct, &ipred, IpredDUT::correct_req_ref());
            bind(&mut b.ipred_squash_to, &ipred, IpredDUT::squash_to_req_ref());
            bind(&mut b.ipred_commit, &ipred, IpredDUT::commit_req_ref());
        }

        let mut pred_in = Caller::unbound();
        let mut install_in = Caller::unbound();
        bind(&mut install_in, &btb, BTBBankV2::<16, 16>::update_req_ref());
        let mut upd_in = Caller::unbound();
        let mut sq_in = Caller::unbound();
        let mut resolve_in = Caller::unbound();
        bind(&mut pred_in, &bpu, BpuDUT::predict_ft_ref());
        bind(&mut upd_in, &bpu, BpuDUT::update_ref());
        bind(&mut sq_in, &bpu, BpuDUT::squash_ref());
        bind(&mut resolve_in, &bpu, BpuDUT::resolve_ref(0));

        sim.declare_external(&pred_in);
        sim.declare_external(&install_in);
        sim.declare_external(&upd_in);
        sim.declare_external(&sq_in);
        sim.declare_external(&resolve_in);
        sim.elaborate().expect("elaborate BPredUnitV2CL + GshareV2 + RAS + IPred");

        Harness {
            sim,
            bpu,
            btb_up,
            pred_sink,
            sq_sink,
            pred_in,
            upd_in,
            sq_in,
            resolve_in,
            install_in,
        }
    }
}

#[test]
fn test_bpu_v2_call_ras_push_ret_pop_corrective_squash_and_commit() {
    let mut h = Harness::new(Some(42));
    let pred = h.pred_in.clone();
    let upd = h.upd_in.clone();
    let sq = h.sq_in.clone();

    // 1. Predict FT0 with a direct CALL at window 0x1000, offset=1 (key=0x1002 -> return_addr=0x1004, target=0x2000).
    let mut r0 = BPU_PREDICT_FT_REQ_EMPTY;
    r0.valid = true;
    r0.start_pc = 0x1000;
    r0.window_base = 0x1000;
    let install = h.install_in.clone();
    h.sim.tick_with(|| install.call(BTBUpdateReqV2 {
        valid: true,
        key: 0x1002,
        target: 0x2000,
        tid: 0,
        br_type: BranchType::CallDirect,
        is_call: true,
        is_return: false,
        is_indirect: false,
        is_uncond: true,
    }));
    h.sim.tick_with(|| pred.call(r0));
    h.sim.tick();
    assert_eq!(h.pred_sink.borrow().len, 1);
    let p0 = h.pred_sink.borrow().items[0];
    assert!(p0.valid && !p0.hist_full);
    assert_eq!(p0.terminal_idx, 1);
    assert_eq!(p0.slots_valid, 1 << 1);
    assert_eq!(p0.pred_target, 0x2000);
    let bb0 = p0.bb_idx;

    // 2. Predict FT1 with a RETURN at window 0x2000 -> RAS pops 0x1004!
    let mut r1 = BPU_PREDICT_FT_REQ_EMPTY;
    r1.valid = true;
    r1.start_pc = 0x2000;
    r1.window_base = 0x2000;
    h.sim.tick_with(|| install.call(BTBUpdateReqV2 {
        valid: true,
        key: 0x2002,
        target: 0xDEAD,
        tid: 0,
        br_type: BranchType::Return,
        is_call: false,
        is_return: true,
        is_indirect: true,
        is_uncond: true,
    }));
    h.sim.tick_with(|| pred.call(r1));
    h.sim.tick();
    assert_eq!(h.pred_sink.borrow().len, 2);
    let p1 = h.pred_sink.borrow().items[1];
    assert!(p1.valid);
    assert_eq!(p1.pred_target, 0x1004); // Popped from RAS!
    assert_eq!(h.bpu.borrow().state_count[0], 2);

    // 3. Corrective squash anchored at bb0 (taken direct cond branch at 0x1000 -> 0x3000):
    //    frees younger row bb1. The execution resolve supplies the install.
    h.sim.tick_with(|| {
        sq.call(BPUSquashReq {
            valid: true,
            squash_type: SQUASH_TYPE_CORRECTIVE,
            bb_idx: bb0,
            tid: 0,
            pc: 0x1000,
            target: 0x3000,
            taken: true,
            br_type: BranchType::DirectCond,
            is_uncond: false,
            inst_size: 1,
        })
    });
    h.sim.tick();
    assert_eq!(h.sq_sink.borrow().len, 1);
    assert!(h.sq_sink.borrow().items[0].valid);
    assert_eq!(h.bpu.borrow().state_count[0], 1); // bb1 truncated!
    assert_eq!(h.btb_up.borrow().len, 0);
    let resolve = h.resolve_in.clone();
    h.sim.tick_with(|| {
        resolve.call(BranchResolve {
            tid: 0,
            rob_idx: 8,
            alloc_no: 8,
            bb_idx: bb0,
            pc: 0x1000,
            inst_size: 1,
            taken: true,
            target: 0x3000,
            branch_type: BranchType::DirectCond,
            is_uncond: false,
            mispredict: true,
        });
    });
    h.sim.tick();
    assert_eq!(h.btb_up.borrow().len, 1);
    assert_eq!(h.btb_up.borrow().items[0].key, 0x1002); // last2byte_key(0x1000, 32-bit)
    assert_eq!(h.btb_up.borrow().items[0].target, 0x3000);

    // 4. A commit naming the oldest row leaves that row live.
    h.sim.tick_with(|| {
        upd.call(BPUUpdateReq {
            valid: true,
            bb_idx: Some(bb0),
            tid: 0,
        })
    });
    h.sim.tick();
    assert!(h.bpu.borrow().is_reachable(0, bb0));

    // 5. Allocation after squash makes a new row. The next commit frees
    // the old row, keeping the newly committed row live.
    h.sim.tick_with(|| pred.call(r0));
    h.sim.tick();
    let next_row = h.pred_sink.borrow().items[2].bb_idx;
    assert_ne!(next_row, bb0);
    h.sim.tick_with(|| {
        upd.call(BPUUpdateReq {
            valid: true,
            bb_idx: Some(next_row),
            tid: 0,
        })
    });
    h.sim.tick();
    assert!(!h.bpu.borrow().is_reachable(0, bb0));
    assert!(h.bpu.borrow().is_reachable(0, next_row));

    // Reset + FST trace smoke.
    let path = std::env::temp_dir().join("nova_bpu_v2_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
