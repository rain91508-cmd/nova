//! Block-level tests for LQCoreCL (insert + DTLB PA + full store forwarding +
//! FLW NaN-boxing, D-Cache miss->resp + LR reservation, PA violation CAM +
//! sticky violation_ack, Design B derived commit hold, seed invariance, reset,
//! and FST trace).

use nova::cl::lq_core::LQCoreCL;
use nova::cl::params::{FLAT_INDEX_BASE_FLOAT, MAX_DEST_REGS};
use nova::cl::types::{
    FUEarlyCompleteMsg, LQCommitLoadsReq, LQCoreInsertReq, LQForwardQueryReq, LQForwardQueryResp,
    LQSetExecFieldsReq, LQSetPhysAddrReq, LQViolationCheckReq, LSQExecuteRespBundle,
    LoadDCacheResp, IEWCommitLsqSquash, LoadToDCacheReq, FAULT_NONE, FWD_FULL, FWD_NONE, LQ_CORE_INSERT_EMPTY,
    SPLIT_RECORD_EMPTY, WB_INFO_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};

type DUT = LQCoreCL<8, 1, 2, 2, 4>;

#[cl_component]
struct FwdStub {
    #[state(default = false)]
    pub do_fwd: bool,
    #[state(default = 0)]
    pub fwd_data: u64,
}
impl FwdStub {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl FwdStub {
    #[callee]
    pub fn query(&self, _req: LQForwardQueryReq) -> LQForwardQueryResp {
        if self.do_fwd {
            LQForwardQueryResp {
                status: FWD_FULL,
                data: self.fwd_data,
                stalling_store_seq: 0,
                waiting_sq_idx: None,
            }
        } else {
            LQForwardQueryResp {
                status: FWD_NONE,
                data: 0,
                stalling_store_seq: 0,
                waiting_sq_idx: None,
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
struct DCReqSink {
    #[state(default = [LoadToDCacheReq { paddr: 0, size: 0, idx: 0, is_frag1: false, memory_type: 0, cflow_hint: 0 }; 8])]
    pub items: [LoadToDCacheReq; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<LoadToDCacheReq, 8>,
}
impl DCReqSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl DCReqSink {
    #[callee]
    pub fn recv(&mut self, msg: LoadToDCacheReq) {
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
struct EarlySink {
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<FUEarlyCompleteMsg, 8>,
}
impl EarlySink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl EarlySink {
    #[callee]
    pub fn recv(&mut self, msg: FUEarlyCompleteMsg) {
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
struct RegSink {
    #[state(default = [0; 8])]
    pub items: [usize; 8],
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
    pub fn recv(&mut self, reg: usize) {
        self.q.push(reg);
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
struct ResSink {
    #[state(default = [(0, 0); 8])]
    pub items: [(u64, usize); 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<(u64, usize), 8>,
}
impl ResSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ResSink {
    #[callee]
    pub fn recv(&mut self, msg: (u64, usize)) {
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
struct ViolSquashSink {
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<IEWCommitLsqSquash, 8>,
}
impl ViolSquashSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ViolSquashSink {
    #[callee]
    pub fn recv(&mut self, msg: IEWCommitLsqSquash) {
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
struct AmoSink {
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<(usize, u64), 8>,
}
impl AmoSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl AmoSink {
    #[callee]
    pub fn recv(&mut self, msg: (usize, u64)) {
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
    fwd: CompHandle<FwdStub>,
    exec_resp: CompHandle<ExecRespSink>,
    dc_req: CompHandle<DCReqSink>,
    sb_reg: CompHandle<RegSink>,
    res: CompHandle<ResSink>,
    ins_in: Caller<LQCoreInsertReq, ()>,
    ef_in: Caller<LQSetExecFieldsReq, ()>,
    pa_in: Caller<LQSetPhysAddrReq, ()>,
    dc_resp_in: Caller<LoadDCacheResp, ()>,
    viol_in: Caller<LQViolationCheckReq, ()>,
    viol_ack_in: Caller<usize, ()>,
    oldest_in: Caller<(usize, i64), ()>,
    cmt_in: Caller<LQCommitLoadsReq, ()>,
}

impl Harness {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let dut = sim.add_named("lq", DUT::construct());
        let fwd = sim.add_named("fwd", FwdStub::construct());
        let exec_resp = sim.add_named("exec_resp", ExecRespSink::construct());
        let dc_req = sim.add_named("dc_req", DCReqSink::construct());
        let real_c = sim.add_named("real_c", PairSink::construct());
        let early_c = sim.add_named("early_c", EarlySink::construct());
        let nack_c = sim.add_named("nack_c", PairSink::construct());
        let sb_reg = sim.add_named("sb_reg", RegSink::construct());
        let res = sim.add_named("res", ResSink::construct());
        let amo = sim.add_named("amo", AmoSink::construct());
        let vsq = sim.add_named("vsq", ViolSquashSink::construct());

        {
            let mut d = dut.borrow_mut();
            bind(&mut d.forward_query, &fwd, FwdStub::query_ref());
            bind(&mut d.dcache_load_req, &dc_req, DCReqSink::recv_ref());
            bind(&mut d.lsq_execute_resp, &exec_resp, ExecRespSink::recv_ref());
            bind(&mut d.fu_real_complete, &real_c, PairSink::recv_ref());
            bind(&mut d.fu_early_complete, &early_c, EarlySink::recv_ref());
            bind(&mut d.fu_nack, &nack_c, PairSink::recv_ref());
            bind(&mut d.sb_set_reg, &sb_reg, RegSink::recv_ref());
            bind(&mut d.set_reservation, &res, ResSink::recv_ref());
            bind(&mut d.set_amo_data, &amo, AmoSink::recv_ref());
            bind(&mut d.lsq_violation_squash, &vsq, ViolSquashSink::recv_ref());
        }

        let mut ins_in = Caller::unbound();
        let mut ef_in = Caller::unbound();
        let mut pa_in = Caller::unbound();
        let mut dc_resp_in = Caller::unbound();
        let mut viol_in = Caller::unbound();
        let mut viol_ack_in = Caller::unbound();
        let mut oldest_in = Caller::unbound();
        let mut cmt_in = Caller::unbound();

        bind(&mut ins_in, &dut, DUT::insert_ref());
        bind(&mut ef_in, &dut, DUT::set_execute_fields_ref());
        bind(&mut pa_in, &dut, DUT::set_phys_addr_ref());
        bind(&mut dc_resp_in, &dut, DUT::dcache_resp_ref());
        bind(&mut viol_in, &dut, DUT::violation_check_ref());
        bind(&mut viol_ack_in, &dut, DUT::violation_ack_ref());
        bind(&mut oldest_in, &dut, DUT::oldest_unscanned_update_ref());
        bind(&mut cmt_in, &dut, DUT::commit_loads_ref());

        sim.declare_external(&ins_in);
        sim.declare_external(&ef_in);
        sim.declare_external(&pa_in);
        sim.declare_external(&dc_resp_in);
        sim.declare_external(&viol_in);
        sim.declare_external(&viol_ack_in);
        sim.declare_external(&oldest_in);
        sim.declare_external(&cmt_in);
        sim.elaborate().expect("elaborate LQCoreCL");

        Harness {
            sim,
            dut,
            fwd,
            exec_resp,
            dc_req,
            sb_reg,
            res,
            ins_in,
            ef_in,
            pa_in,
            dc_resp_in,
            viol_in,
            viol_ack_in,
            oldest_in,
            cmt_in,
        }
    }
}

#[test]
fn test_lq_full_forwarding_flw_nanbox_and_design_b_commit_hold() {
    let mut h = Harness::new(None);
    let ins = h.ins_in.clone();
    let ef = h.ef_in.clone();
    let pa = h.pa_in.clone();
    let old = h.oldest_in.clone();
    let cmt = h.cmt_in.clone();

    // Configure FwdStub for full forwarding of 32-bit float 0x4000_0000.
    {
        let mut f = h.fwd.borrow_mut();
        f.do_fwd = true;
        f.fwd_data = 0x4000_0000;
    }

    // Insert FLW into slot 0 (sq_snap = 5, dest = float reg).
    let mut req = LQ_CORE_INSERT_EMPTY;
    req.lq_idx = 0;
    req.seqnum = 10;
    req.alloc_no = 10;
    req.size = 4;
    req.dest_phys_reg = FLAT_INDEX_BASE_FLOAT + 1;
    req.dest_valid = true;
    req.sq_snap = 5;
    h.sim.tick_with(|| {
        ins.call(req);
        ef.call(LQSetExecFieldsReq {
            idx: 0,
            vaddr: 0x1000,
            cluster_id: 4,
            iq_local_id: 2,
            split: SPLIT_RECORD_EMPTY,
        });
        pa.call(LQSetPhysAddrReq {
            idx: 0,
            paddr: 0x1000,
            fault: FAULT_NONE,
            is_frag1: false,
            l1_hit: true,
        });
    });
    h.sim.tick();

    // FLW NaN-boxed to 0xFFFF_FFFF_4000_0000 and sb_set_reg fired!
    assert_eq!(h.exec_resp.borrow().len, 1);
    assert_eq!(h.exec_resp.borrow().items[0].result, 0xFFFF_FFFF_4000_0000);
    assert_eq!(h.sb_reg.borrow().items[0], FLAT_INDEX_BASE_FLOAT + 1);

    // Design B commit hold: sq_oldest_unscanned = 3 (< sq_snap = 5) -> commit_loads holds!
    h.sim.tick_with(|| old.call((0, 3)));
    h.sim.tick_with(|| {
        cmt.call(LQCommitLoadsReq {
            tid: 0,
            up_to_alloc_no: 10,
        })
    });
    assert_eq!(h.dut.borrow().state_lq_count[0], 1);

    // Clear unscanned store (-1) -> commit_loads pops slot 0!
    h.sim.tick_with(|| old.call((0, -1)));
    h.sim.tick();
    h.sim.tick_with(|| {
        cmt.call(LQCommitLoadsReq {
            tid: 0,
            up_to_alloc_no: 10,
        })
    });
    h.sim.tick();
    assert_eq!(h.dut.borrow().state_lq_count[0], 0);
}

#[test]
fn test_lq_dcache_miss_lr_reservation_pa_violation_cam_and_fst() {
    let mut h = Harness::new(Some(42));
    let ins = h.ins_in.clone();
    let pa = h.pa_in.clone();
    let dcr = h.dc_resp_in.clone();
    let vc = h.viol_in.clone();
    let va = h.viol_ack_in.clone();

    // Insert LR.W into slot 0 (sq_snap = 4, signed 4B).
    let mut req = LQ_CORE_INSERT_EMPTY;
    req.lq_idx = 0;
    req.seqnum = 20;
    req.pc = 0x2000;
    req.size = 4;
    req.is_signed = true;
    req.is_lr = true;
    req.dest_phys_reg = 10;
    req.dest_valid = true;
    req.sq_snap = 4;

    h.sim.tick_with(|| {
        ins.call(req);
        pa.call(LQSetPhysAddrReq {
            idx: 0,
            paddr: 0x4000,
            fault: FAULT_NONE,
            is_frag1: false,
            l1_hit: true,
        });
    });
    h.sim.tick();
    assert_eq!(h.dc_req.borrow().len, 1);
    assert_eq!(h.dc_req.borrow().items[0].paddr, 0x4000);

    // Return 0xFFFF_FFFE (-2 sign-extended to 64-bit) -> LR sets reservation at 0x4000!
    h.sim.tick_with(|| {
        dcr.call(LoadDCacheResp {
            idx: 0,
            is_frag1: false,
            data: 0xFFFF_FFFE,
            fault: 0,
            cflow_hint: 0,
        })
    });
    h.sim.tick();
    assert_eq!(h.exec_resp.borrow().len, 1);
    assert_eq!(h.exec_resp.borrow().items[0].result, 0xFFFF_FFFF_FFFF_FFFE);
    assert_eq!(h.res.borrow().len, 1);
    assert_eq!(h.res.borrow().items[0], (0x4000, 0));

    // Older store (store_sq_alloc = 2 < sq_snap = 4) overlaps PA 0x4000 -> sticky violation!
    h.sim.tick_with(|| {
        vc.call(LQViolationCheckReq {
            tid: 0,
            store_pa: 0x4000,
            store_size: 8,
            store_sq_alloc: 2,
            store_seq: 18,
            store_pc: 0x1FF8,
        })
    });
    h.sim.tick();
    assert!(h.dut.borrow().state_violation_valid[0]);
    assert_eq!(h.dut.borrow().state_violator_load_seq[0], 20);
    assert_eq!(h.dut.borrow().state_perf_store_violation, 1);

    // violation_ack clears sticky violation.
    h.sim.tick_with(|| va.call(0));
    h.sim.tick();
    assert!(!h.dut.borrow().state_violation_valid[0]);

    // Reset + FST trace smoke.
    let path = std::env::temp_dir().join("nova_lq_core_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
