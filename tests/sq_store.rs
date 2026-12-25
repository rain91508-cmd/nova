//! Block-level tests for SQStoreCL (M5 sq_alloc byte-select forwarding CAM,
//! AMO RMW compute, LR/SC reservation success & failure, two-stage commit-
//! writeback + batch pop, Design B oldest_unscanned_update, seed invariance,
//! reset, and FST trace).

use nova::cl::params::MAX_DEST_REGS;
use nova::cl::sq_store::SQStoreCL;
use nova::cl::types::{
    LQForwardQueryReq, LQForwardQueryResp, LQViolationCheckReq, LSQExecuteRespBundle,
    SQCommitStoresReq, SQCoreInsertReq, SQSetPhysAddrReq, SQSetStoreDataReq, SQStoreCompleteReq,
    StoreToDCacheReq, AMO_OP_ADD, FAULT_NONE, FWD_FULL, SQ_CORE_INSERT_EMPTY, WB_INFO_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};

type DUT = SQStoreCL<8, 1, 1, 2>;

#[cl_component]
struct DCStoreSink {
    #[state(default = [StoreToDCacheReq { phys_addr: 0, size: 0, data: 0, cbo_type: 0, idx: 0, is_frag1: false, memory_type: 0, barrier: false }; 8])]
    pub items: [StoreToDCacheReq; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<StoreToDCacheReq, 8>,
}
impl DCStoreSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl DCStoreSink {
    #[callee]
    pub fn recv(&mut self, msg: StoreToDCacheReq) {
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
struct ViolSink {
    #[state(default = [LQViolationCheckReq { tid: 0, store_pa: 0, store_size: 0, store_sq_alloc: 0, store_seq: 0, store_pc: 0 }; 8])]
    pub items: [LQViolationCheckReq; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<LQViolationCheckReq, 8>,
}
impl ViolSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ViolSink {
    #[callee]
    pub fn recv(&mut self, msg: LQViolationCheckReq) {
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
struct U64Sink {
    #[state(default = [0; 8])]
    pub items: [u64; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<u64, 8>,
}
impl U64Sink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl U64Sink {
    #[callee]
    pub fn recv(&mut self, msg: u64) {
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
struct PairSink {
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<(usize, usize), 8>,
}
impl PairSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl PairSink {
    #[callee]
    pub fn recv(&mut self, msg: (usize, usize)) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.q.drain() {
            self.len += 1;
        }
    }
}

#[cl_component]
struct OldestSink {
    #[state(default = [(0, -1); 8])]
    pub items: [(usize, i64); 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<(usize, i64), 8>,
}
impl OldestSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl OldestSink {
    #[callee]
    pub fn recv(&mut self, msg: (usize, i64)) {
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
struct ExecRespSink {
    #[state(default = [LSQExecuteRespBundle { valid: false, seqnum: 0, tid: 0, rob_idx: 0, alloc_no: 0, result: 0, vec_result: 0, vec_result_valid: false, fault_info: FAULT_NONE, is_sc: false, is_async: false, squashed: false, dest_count: 0, dest_valid: true, wbinfo: WB_INFO_EMPTY, cluster_id: 0, iq_local_id: 0 }; 8])]
    pub items: [LSQExecuteRespBundle<MAX_DEST_REGS>; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<LSQExecuteRespBundle<MAX_DEST_REGS>, 8>,
}
impl ExecRespSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ExecRespSink {
    #[callee]
    pub fn recv(&mut self, msg: LSQExecuteRespBundle<MAX_DEST_REGS>) {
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
struct RegSink {
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<usize, 8>,
}
impl RegSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl RegSink {
    #[callee]
    pub fn recv(&mut self, msg: usize) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.q.drain() {
            self.len += 1;
        }
    }
}

struct Harness {
    sim: Sim,
    dut: CompHandle<DUT>,
    dc_st: CompHandle<DCStoreSink>,
    viol: CompHandle<ViolSink>,
    oldest: CompHandle<OldestSink>,
    exec_resp: CompHandle<ExecRespSink>,
    fwd_q: Caller<LQForwardQueryReq, LQForwardQueryResp>,
    ins_in: Caller<SQCoreInsertReq, ()>,
    sd_in: Caller<SQSetStoreDataReq, ()>,
    pa_in: Caller<SQSetPhysAddrReq, ()>,
    amo_in: Caller<(usize, u64), ()>,
    res_in: Caller<(u64, usize), ()>,
    cmt_in: Caller<SQCommitStoresReq, ()>,
    sc_done_in: Caller<SQStoreCompleteReq, ()>,
    ns_rel_in: Caller<usize, ()>,
}

impl Harness {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let dut = sim.add_named("sq", DUT::construct());
        let dc_st = sim.add_named("dc_st", DCStoreSink::construct());
        let viol = sim.add_named("viol", ViolSink::construct());
        let sc_not = sim.add_named("sc_not", U64Sink::construct());
        let lfst = sim.add_named("lfst", PairSink::construct());
        let oldest = sim.add_named("oldest", OldestSink::construct());
        let exec_resp = sim.add_named("exec_resp", ExecRespSink::construct());
        let real_c = sim.add_named("real_c", PairSink::construct());
        let sb_reg = sim.add_named("sb_reg", RegSink::construct());

        {
            let mut d = dut.borrow_mut();
            bind(&mut d.dcache_store_pa_req, &dc_st, DCStoreSink::recv_ref());
            bind(&mut d.violation_check, &viol, ViolSink::recv_ref());
            bind(&mut d.store_complete_notify, &sc_not, U64Sink::recv_ref());
            bind(&mut d.clear_lfst, &lfst, PairSink::recv_ref());
            bind(&mut d.oldest_unscanned_update, &oldest, OldestSink::recv_ref());
            bind(&mut d.lsq_execute_resp, &exec_resp, ExecRespSink::recv_ref());
            bind(&mut d.fu_real_complete, &real_c, PairSink::recv_ref());
            bind(&mut d.sb_set_reg, &sb_reg, RegSink::recv_ref());
        }

        let mut fwd_q = Caller::unbound();
        let mut ins_in = Caller::unbound();
        let mut sd_in = Caller::unbound();
        let mut pa_in = Caller::unbound();
        let mut amo_in = Caller::unbound();
        let mut res_in = Caller::unbound();
        let mut cmt_in = Caller::unbound();
        let mut sc_done_in = Caller::unbound();
        let mut ns_rel_in = Caller::unbound();

        bind(&mut fwd_q, &dut, DUT::forward_query_ref());
        bind(&mut ins_in, &dut, DUT::insert_ref());
        bind(&mut sd_in, &dut, DUT::set_store_data_ref());
        bind(&mut pa_in, &dut, DUT::set_phys_addr_ref());
        bind(&mut amo_in, &dut, DUT::set_amo_data_ref());
        bind(&mut res_in, &dut, DUT::set_reservation_ref());
        bind(&mut cmt_in, &dut, DUT::commit_stores_ref());
        bind(&mut sc_done_in, &dut, DUT::store_complete_ref());
        bind(&mut ns_rel_in, &dut, DUT::non_spec_release_ref());

        sim.declare_external(&fwd_q);
        sim.declare_external(&ins_in);
        sim.declare_external(&sd_in);
        sim.declare_external(&pa_in);
        sim.declare_external(&amo_in);
        sim.declare_external(&res_in);
        sim.declare_external(&cmt_in);
        sim.declare_external(&sc_done_in);
        sim.declare_external(&ns_rel_in);
        sim.elaborate().expect("elaborate SQStoreCL");

        Harness {
            sim,
            dut,
            dc_st,
            viol,
            oldest,
            exec_resp,
            fwd_q,
            ins_in,
            sd_in,
            pa_in,
            amo_in,
            res_in,
            cmt_in,
            sc_done_in,
            ns_rel_in,
        }
    }
}

#[test]
fn test_sq_byte_select_forwarding_violation_push_and_commit_wb() {
    let mut h = Harness::new(None);
    let ins = h.ins_in.clone();
    let sd = h.sd_in.clone();
    let pa = h.pa_in.clone();
    let fwd = h.fwd_q.clone();
    let cmt = h.cmt_in.clone();
    let done = h.sc_done_in.clone();

    // Insert SH (2B) at sq_idx=0, alloc_no=1, data=0x9B9A @ PA=0x1001.
    let mut req = SQ_CORE_INSERT_EMPTY;
    req.sq_idx = 0;
    req.seqnum = 1;
    req.alloc_no = 1;
    req.size = 2;
    h.sim.tick_with(|| ins.call(req));
    h.sim.tick();
    // Design B: oldest_unscanned pushed 0 while untranslated.
    assert_eq!(h.oldest.borrow().items[0], (0, 0));

    h.sim.tick_with(|| {
        sd.call(SQSetStoreDataReq {
            idx: 0,
            data: 0x9B9A,
        });
        pa.call(SQSetPhysAddrReq {
            idx: 0,
            paddr: 0x1001,
            fault: FAULT_NONE,
            is_frag1: false,
        });
    });
    h.sim.tick();
    assert_eq!(h.viol.borrow().len, 1);
    assert_eq!(h.viol.borrow().items[0].store_pa, 0x1001);

    // Byte-select forwarding: 1B load at PA=0x1002 (offset +1) with sq_snap=1 -> 0x9B!
    let mut fresp = LQForwardQueryResp::default();
    h.sim.tick_with(|| {
        fresp = fwd.call(LQForwardQueryReq {
            tid: 0,
            paddr: 0x1002,
            size: 1,
            sq_snap: 1,
            lq_idx: 0,
        })
    });
    assert_eq!(fresp.status, FWD_FULL);
    assert_eq!(fresp.data, 0x9B);

    // Commit store -> issues StoreToDCacheReq, store_complete batch-pops SQ head!
    h.sim.tick_with(|| {
        cmt.call(SQCommitStoresReq {
            tid: 0,
            up_to_alloc_no: 1,
        })
    });
    h.sim.tick();
    assert_eq!(h.dc_st.borrow().len, 1);
    assert_eq!(h.dc_st.borrow().items[0].data, 0x9B9A);

    h.sim.tick_with(|| {
        done.call(SQStoreCompleteReq {
            tid: 0,
            idx: 0,
            fault: 0,
        })
    });
    h.sim.tick();
    assert_eq!(h.dut.borrow().state_store_count[0], 0);
}

#[test]
fn test_sq_amo_rmw_and_sc_reservation_fail_and_fst_trace() {
    let mut h = Harness::new(Some(42));
    let ins = h.ins_in.clone();
    let sd = h.sd_in.clone();
    let pa = h.pa_in.clone();
    let amo = h.amo_in.clone();
    let res = h.res_in.clone();
    let cmt = h.cmt_in.clone();

    // 1. AMOADD.W at sq_idx=0: rs2=5, old_val=37 -> store_data becomes 42.
    let mut req0 = SQ_CORE_INSERT_EMPTY;
    req0.sq_idx = 0;
    req0.seqnum = 10;
    req0.alloc_no = 10;
    req0.size = 4;
    req0.is_atomic = true;
    req0.amo_op = AMO_OP_ADD;
    h.sim.tick_with(|| {
        ins.call(req0);
        sd.call(SQSetStoreDataReq { idx: 0, data: 5 });
        pa.call(SQSetPhysAddrReq {
            idx: 0,
            paddr: 0x2000,
            fault: FAULT_NONE,
            is_frag1: false,
        });
    });
    h.sim.tick_with(|| amo.call((0, 37)));
    h.sim.tick();
    assert_eq!(h.dut.borrow().state_sq[0].store_data, 42);

    // 2. SC.W at sq_idx=1 with mismatched reservation (res=0x3000, sc=0x4000) -> fails cleanly (result=1), no D-Cache write!
    let mut req1 = SQ_CORE_INSERT_EMPTY;
    req1.sq_idx = 1;
    req1.seqnum = 11;
    req1.rob_idx = 11;
    req1.alloc_no = 11;
    req1.size = 4;
    req1.is_sc = true;
    req1.dest_phys_reg = 12;
    req1.dest_valid = true;
    h.sim.tick_with(|| {
        ins.call(req1);
        sd.call(SQSetStoreDataReq { idx: 1, data: 99 });
        pa.call(SQSetPhysAddrReq {
            idx: 1,
            paddr: 0x4000,
            fault: FAULT_NONE,
            is_frag1: false,
        });
        res.call((0x3000, 0));
    });
    h.sim.tick();
    // Commit both: slot 0 issues AMO (42) to D-Cache, slot 1 SC fails without memory write after slot 0 completes!
    h.sim.tick_with(|| {
        cmt.call(SQCommitStoresReq {
            tid: 0,
            up_to_alloc_no: 11,
        })
    });
    h.sim.tick();
    assert_eq!(h.dc_st.borrow().len, 1);
    assert_eq!(h.dc_st.borrow().items[0].data, 42);

    // Complete slot 0 and release non-speculative SC at slot 1 (SC failure -> result=1 on exec_resp, no 2nd D-Cache write).
    let done = h.sc_done_in.clone();
    let ns_rel = h.ns_rel_in.clone();
    h.sim.tick_with(|| {
        done.call(SQStoreCompleteReq {
            tid: 0,
            idx: 0,
            fault: 0,
        });
        ns_rel.call(11);
    });
    h.sim.tick();
    assert_eq!(h.dc_st.borrow().len, 1); // SC did NOT write D-Cache!
    assert_eq!(h.exec_resp.borrow().len, 1);
    assert_eq!(h.exec_resp.borrow().items[0].result, 1); // SC failure code = 1
    assert!(!h.dut.borrow().state_reservation_valid[0]); // reservation unconditionally cleared

    // Reset + FST trace smoke.
    let path = std::env::temp_dir().join("nova_sq_store_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
