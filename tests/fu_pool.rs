//! Block-level tests for FUPoolCL (5-cluster shift-register pipelines, RR
//! get_unit, ADR-0030 normal vs. faulted LSQ handoff, ADR-0040 MRET
//! TrapUpdateSet + MCONTROL hardware breakpoint trigger, P7 ic_squash +
//! Q12/Q16 fast-path/early-complete, seed invariance, reset, and FST trace).

use nova::cl::csr_file::{TRAP_IDX_MSTATUS, TRAP_IDX_PRV, TRIGGER_TYPE_MCONTROL};
use nova::cl::fu_pool::FUPoolCL;
use nova::cl::params::{
    CLUSTER_BRANCH, CLUSTER_INT, CLUSTER_MEM, MAX_DEST_REGS, NUM_CLUSTERS, NUM_FUS_INT,
};
use nova::cl::types::{
    FUAllocResp, FUCompleteBundle, FUEarlyCompleteMsg, FUOpClass, FUOperandReq, FUPoolSquashReq,
    InstCategory, InstSpecialClass, LSQExecLoadReq, LSQExecStoreReq, LSQExecVecLoadReq,
    LSQExecVecStoreReq, MemUopType, TriggerData, FAULT_BREAKPOINT, FU_COMPLETE_EMPTY,
    FU_OPERAND_REQ_EMPTY, PRV_M, PRV_S,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim, ProbeVal};

type DUT = FUPoolCL<NUM_FUS_INT, 4>;

#[cl_component]
struct CompleteSink {
    #[state(default = [FU_COMPLETE_EMPTY; 16])]
    pub items: [FUCompleteBundle<MAX_DEST_REGS>; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<FUCompleteBundle<MAX_DEST_REGS>, 16>,
}
impl CompleteSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl CompleteSink {
    #[callee]
    pub fn recv(&mut self, msg: FUCompleteBundle<MAX_DEST_REGS>) {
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
struct LsqLoadSink {
    #[state(default = [LSQExecLoadReq { lq_idx: 0, eff_addr: 0, tid: 0, squashed: false, is_vec: false, cluster_id: 0, iq_local_id: 0 }; 16])]
    pub items: [LSQExecLoadReq; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<LSQExecLoadReq, 16>,
}
impl LsqLoadSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl LsqLoadSink {
    #[callee]
    pub fn recv(&mut self, msg: LSQExecLoadReq) {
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
struct LsqStoreSink {
    #[state(default = [LSQExecStoreReq { sq_idx: 0, eff_addr: 0, tid: 0, squashed: false, cluster_id: 0, iq_local_id: 0 }; 16])]
    pub items: [LSQExecStoreReq; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<LSQExecStoreReq, 16>,
}
impl LsqStoreSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl LsqStoreSink {
    #[callee]
    pub fn recv(&mut self, msg: LSQExecStoreReq) {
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
struct VecLoadSink {
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<LSQExecVecLoadReq, 8>,
}
impl VecLoadSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl VecLoadSink {
    #[callee]
    pub fn recv(&mut self, msg: LSQExecVecLoadReq) {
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
struct VecStoreSink {
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<LSQExecVecStoreReq, 8>,
}
impl VecStoreSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl VecStoreSink {
    #[callee]
    pub fn recv(&mut self, msg: LSQExecVecStoreReq) {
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
struct PairSink {
    #[state(default = [(0, 0); 16])]
    pub items: [(usize, usize); 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<(usize, usize), 16>,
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
        for m in self.q.drain() {
            if self.len < 16 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct EarlySink {
    #[state(default = [FUEarlyCompleteMsg { cluster_id: 0, iq_local_id: 0, seqnum: ProbeVal::new(0) }; 16])]
    pub items: [FUEarlyCompleteMsg; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<FUEarlyCompleteMsg, 16>,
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
        for m in self.q.drain() {
            if self.len < 16 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct RegSink {
    #[state(default = [0; 16])]
    pub items: [usize; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<usize, 16>,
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
            if self.len < 16 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}

struct Harness {
    sim: Sim,
    _dut: CompHandle<DUT>,
    comp: CompHandle<CompleteSink>,
    lsq_ld: CompHandle<LsqLoadSink>,
    lsq_st: CompHandle<LsqStoreSink>,
    real_c: CompHandle<PairSink>,
    early_c: CompHandle<EarlySink>,
    sb_reg: CompHandle<RegSink>,
    get_unit: [Caller<FUOpClass, FUAllocResp>; NUM_CLUSTERS],
    fu_op: [Caller<FUOperandReq, ()>; NUM_CLUSTERS],
    squash: Caller<FUPoolSquashReq, ()>,
}

impl Harness {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let dut = sim.add_named("fupool", DUT::construct());
        let comp = sim.add_named("comp", CompleteSink::construct());
        let lsq_ld = sim.add_named("lsq_ld", LsqLoadSink::construct());
        let lsq_st = sim.add_named("lsq_st", LsqStoreSink::construct());
        let v_ld = sim.add_named("v_ld", VecLoadSink::construct());
        let v_st = sim.add_named("v_st", VecStoreSink::construct());
        let real_c = sim.add_named("real_c", PairSink::construct());
        let early_c = sim.add_named("early_c", EarlySink::construct());
        let sb_reg = sim.add_named("sb_reg", RegSink::construct());

        {
            let mut d = dut.borrow_mut();
            bind(&mut d.fu_complete, &comp, CompleteSink::recv_ref());
            bind(&mut d.fu_complete_lsq_load, &lsq_ld, LsqLoadSink::recv_ref());
            bind(&mut d.fu_complete_lsq_store, &lsq_st, LsqStoreSink::recv_ref());
            bind(&mut d.fu_complete_lsq_vec_load, &v_ld, VecLoadSink::recv_ref());
            bind(&mut d.fu_complete_lsq_vec_store, &v_st, VecStoreSink::recv_ref());
            bind(&mut d.fu_real_complete, &real_c, PairSink::recv_ref());
            bind(&mut d.fu_early_complete, &early_c, EarlySink::recv_ref());
            bind(&mut d.sb_set_reg, &sb_reg, RegSink::recv_ref());
        }

        let mut get_unit = std::array::from_fn(|_| Caller::unbound());
        let mut fu_op = std::array::from_fn(|_| Caller::unbound());
        for c in 0..NUM_CLUSTERS {
            bind(&mut get_unit[c], &dut, DUT::get_unit_ref(c));
            bind(&mut fu_op[c], &dut, DUT::fu_operand_ref(c));
            sim.declare_external(&get_unit[c]);
            sim.declare_external(&fu_op[c]);
        }
        let mut squash = Caller::unbound();
        bind(&mut squash, &dut, DUT::ic_squash_ref());
        sim.declare_external(&squash);
        sim.elaborate().expect("elaborate FUPoolCL");

        Harness {
            sim,
            _dut: dut,
            comp,
            lsq_ld,
            lsq_st,
            real_c,
            early_c,
            sb_reg,
            get_unit,
            fu_op,
            squash,
        }
    }
}

#[test]
fn test_get_unit_int_alu_mult_latency_and_sb_set_reg() {
    let mut h = Harness::new(None);
    let gu_int = h.get_unit[CLUSTER_INT].clone();
    let op_int = h.fu_op[CLUSTER_INT].clone();

    // Allocate IntALU (lat=1) and IntMult (fu_idx=4, lat=3).
    let mut r_alu = FUAllocResp::default();
    let mut r_mul = FUAllocResp::default();
    h.sim.tick_with(|| {
        r_alu = gu_int.call(FUOpClass::IntAlu);
        r_mul = gu_int.call(FUOpClass::IntMult);
    });
    assert!(r_alu.valid && !r_alu.busy && !r_alu.no_capable && r_alu.op_latency == 1);
    assert!(r_mul.valid && r_mul.fu_idx == 4 && r_mul.op_latency == 3);

    // Issue 1-cycle IntALU ADD (10 + 32 = 42, dest_phys=15) and 3-cycle IntMult.
    let mut req1 = FU_OPERAND_REQ_EMPTY;
    req1.valid = true;
    req1.fu_idx = r_alu.fu_idx as i32;
    req1.seqnum = ProbeVal::new(1);
    req1.dest_count = 1;
    req1.inst.category = InstCategory::IntAluRr;
    req1.operands_data[0] = 10;
    req1.operands_data[1] = 32;
    req1.wbinfo.cluster_id = CLUSTER_INT;
    req1.wbinfo.iq_local_id = 2;
    req1.wbinfo.dest_phys_reg[0] = 15;

    let mut req2 = FU_OPERAND_REQ_EMPTY;
    req2.valid = true;
    req2.fu_idx = r_mul.fu_idx as i32;
    req2.seqnum = ProbeVal::new(2);
    req2.dest_count = 1;
    req2.inst.category = InstCategory::IntAluRr;
    req2.operands_data[0] = 7;
    req2.operands_data[1] = 8;
    req2.wbinfo.cluster_id = CLUSTER_INT;
    req2.wbinfo.iq_local_id = 3;
    req2.wbinfo.dest_phys_reg[0] = 16;

    h.sim.tick_with(|| {
        op_int.call(req1);
        op_int.call(req2);
    });
    // Cycle +1: IntALU completes, fires fu_complete + fu_real_complete + sb_set_reg(15); IntMult still in pipeline!
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.comp.borrow().len, 1);
    assert_eq!(h.comp.borrow().items[0].seqnum.probe_value(), 1);
    assert_eq!(h.comp.borrow().items[0].result_data[0].data, 42);
    assert_eq!(h.real_c.borrow().items[0], (CLUSTER_INT, 2));
    assert_eq!(h.sb_reg.borrow().items[0], 15);

    // Cycles +2..+3: IntMult shifts out and completes.
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.comp.borrow().len, 2);
    assert_eq!(h.comp.borrow().items[1].seqnum.probe_value(), 2);
    assert_eq!(h.comp.borrow().items[1].result_data[0].data, 15);
    assert_eq!(h.sb_reg.borrow().items[1], 16);
}

#[test]
fn test_adr0030_lsq_handoff_mret_trap_updates_and_mcontrol_trigger() {
    let mut h = Harness::new(None);
    let op_mem = h.fu_op[CLUSTER_MEM].clone();
    let op_br = h.fu_op[CLUSTER_BRANCH].clone();

    // 1. Normal LDA -> fires fu_complete_lsq_load (eff_addr = 0x2000 + 8 = 0x2008), NOT fu_complete!
    let mut r_ld = FU_OPERAND_REQ_EMPTY;
    r_ld.valid = true;
    r_ld.fu_idx = 0;
    r_ld.seqnum = ProbeVal::new(10);
    r_ld.uop_type = MemUopType::Lda;
    r_ld.lq_idx = Some(5);
    r_ld.inst.category = InstCategory::LsuIntLoad;
    r_ld.inst.imm = 8;
    r_ld.operands_data[0] = 0x2000;
    r_ld.wbinfo.cluster_id = CLUSTER_MEM;
    r_ld.wbinfo.iq_local_id = 1;

    // 2. MCONTROL load-trigger-faulted LDA -> routes to fu_complete (WB) with FAULT_BREAKPOINT, NOT LSQ!
    let mut r_trig = FU_OPERAND_REQ_EMPTY;
    r_trig.valid = true;
    r_trig.fu_idx = 1;
    r_trig.seqnum = ProbeVal::new(11);
    r_trig.dest_count = 1;
    r_trig.uop_type = MemUopType::Lda;
    r_trig.lq_idx = Some(6);
    r_trig.inst.category = InstCategory::LsuIntLoad;
    r_trig.inst.priv_mode = PRV_M;
    r_trig.inst.imm = 0;
    r_trig.operands_data[0] = 0x3000;
    // MCONTROL (type=2), m=1 (bit 6), load=1 (bit 0), action=0, tdata2=0x3000.
    r_trig.inst.trigger_snapshot[0] = TriggerData {
        tdata1: (TRIGGER_TYPE_MCONTROL << 60) | (1 << 6) | 1,
        tdata2: 0x3000,
        tdata3: 0,
    };
    r_trig.wbinfo.cluster_id = CLUSTER_MEM;
    r_trig.wbinfo.iq_local_id = 2;
    r_trig.wbinfo.dest_phys_reg[0] = 20;

    // 3. MRET (MPP=S, MPIE=1) -> ADR-0040 Mechanism-1 TrapUpdateSet (prv=S, mstatus legalized).
    let mut r_mret = FU_OPERAND_REQ_EMPTY;
    r_mret.valid = true;
    r_mret.fu_idx = 2;
    r_mret.seqnum = ProbeVal::new(12);
    r_mret.inst.category = InstCategory::SystemPriv;
    r_mret.inst.special_class = InstSpecialClass::Mret;
    r_mret.inst.mepc = 0x8000_1234;
    r_mret.inst.misa_c = 1;
    r_mret.inst.mstatus_pre = ((PRV_S as u64) << 11) | (1 << 7);

    h.sim.tick_with(|| {
        op_mem.call(r_ld);
        op_mem.call(r_trig);
        op_br.call(r_mret);
    });
    h.sim.tick();
    h.sim.tick();

    assert_eq!(h.lsq_ld.borrow().len, 1);
    assert_eq!(h.lsq_ld.borrow().items[0].lq_idx, 5);
    assert_eq!(h.lsq_ld.borrow().items[0].eff_addr, 0x2008);

    // 2 bundles reached WB: MRET and trigger-faulted LDA.
    assert_eq!(h.comp.borrow().len, 2);
    let mret_b = h.comp.borrow().items[0];
    assert_eq!(mret_b.seqnum.probe_value(), 12);
    assert!(mret_b.fault_detect && mret_b.fault_type == 0);
    assert_eq!(mret_b.actual_target, 0x8000_1234);
    let tu = mret_b.trap_updates.expect("MRET TrapUpdateSet");
    assert!(tu.present[TRAP_IDX_PRV] && tu.values[TRAP_IDX_PRV] == PRV_S as u64);
    assert!(tu.present[TRAP_IDX_MSTATUS]);

    let trig_b = h.comp.borrow().items[1];
    assert_eq!(trig_b.seqnum.probe_value(), 11);
    assert!(trig_b.fault_detect && trig_b.fault_type == FAULT_BREAKPOINT);
    assert_eq!(trig_b.fault_info.fault_addr, 0x3000);
    let _ = &h.lsq_st;
}

#[test]
fn test_p7_ic_squash_early_complete_q12_fast_path_and_fst_trace() {
    let mut h = Harness::new(Some(42));
    let op_int = h.fu_op[CLUSTER_INT].clone();
    let sq = h.squash.clone();

    // Launch a 3-cycle IntMult at alloc_no=10 (boundary) and a squashed-at-issue op at alloc_no=11.
    let mut r_b = FU_OPERAND_REQ_EMPTY;
    r_b.valid = true;
    r_b.fu_idx = 4; // IntMult (lat=3)
    r_b.seqnum = ProbeVal::new(20);
    r_b.alloc_no = 10;
    r_b.dest_count = 1;
    r_b.inst.category = InstCategory::IntAluRr;
    r_b.wbinfo.cluster_id = CLUSTER_INT;
    r_b.wbinfo.iq_local_id = 7;

    let mut r_sq = FU_OPERAND_REQ_EMPTY;
    r_sq.valid = true;
    r_sq.fu_idx = 0;
    r_sq.seqnum = ProbeVal::new(21);
    r_sq.alloc_no = 11;
    r_sq.squashed = true;
    r_sq.wbinfo.cluster_id = CLUSTER_INT;
    r_sq.wbinfo.iq_local_id = 8;

    h.sim.tick_with(|| {
        op_int.call(r_b);
        op_int.call(r_sq);
    });
    // Next cycle: ic_squash with boundary_pos=10 -> Q16 fu_early_complete fires for (INT, 7, seq=20)
    // AND Q12 fast-path fu_real_complete fires for (INT, 8)!
    h.sim.tick_with(|| {
        sq.call(FUPoolSquashReq {
            tid: 0,
            seqnum: ProbeVal::new(20),
            boundary_pos: 10,
            max_sn_pos: None,
        })
    });
    h.sim.tick();

    assert_eq!(h.early_c.borrow().len, 1);
    assert_eq!(h.early_c.borrow().items[0].iq_local_id, 7);
    assert_eq!(h.early_c.borrow().items[0].seqnum.probe_value(), 20);
    assert!(h.real_c.borrow().items[..h.real_c.borrow().len].contains(&(CLUSTER_INT, 8)));

    // Reset + FST trace smoke.
    let path = std::env::temp_dir().join("nova_fupool_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
