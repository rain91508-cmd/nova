//! Block-level tests for ReadOperandCL (Base/Int/Float/Branch/Vector) and
//! ReadOperandMemCL, converted from `o3-block-tests/ReadOperand*`.

use nova::cl::csr_file::MISCREG_PRV_KEY;
use ratchet::ProbeVal;
use nova::cl::params::MAX_DEST_REGS;
use nova::cl::read_operand::{ReadOperandIntCL, ReadOperandMemCL, ReadOperandVectorCL};
use nova::cl::types::{
    FUCompleteBundle, FUOperandReq, InstCategory, InstSpecialClass,
    MemUopType, PhysRegId, ROSquashReq, TriggerData, FU_COMPLETE_EMPTY, FU_OPERAND_REQ_EMPTY,
    INST_SNAPSHOT_EMPTY, INST_TRIGGER_SLOTS, IQ_ISSUE_REQ_EMPTY, NO_NEED_FU, REG_CLASS_FFLAGS,
    REG_CLASS_INT, REG_CLASS_VEC, TRIGGER_DISABLED,
};
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};

// ---- Mock partners (all Ratchet §2 compliant: #[callee] buffers to #[pending]) ----

#[cl_component]
struct MockRF {
    #[state(default = [0; 64])]
    pub keys: [usize; 64],
    #[state(default = [0; 64])]
    pub vals: [u128; 64],
    #[state(default = 0)]
    pub count: usize,
    #[state(default = [0; 64])]
    pub read_log: [usize; 64],
    #[state(default = 0)]
    pub read_log_len: usize,
    #[pending]
    pub log_q: PendingBatch<usize, 32>,
}
impl MockRF {
    fn construct() -> Self {
        Self::cl_new()
    }
    fn set(&mut self, flat: usize, val: u128) {
        for i in 0..self.count {
            if self.keys[i] == flat {
                self.vals[i] = val;
                return;
            }
        }
        let idx = self.count;
        self.keys[idx] = flat;
        self.vals[idx] = val;
        self.count += 1;
    }
}
#[cl_impl]
impl MockRF {
    #[callee]
    pub fn read(&mut self, reg: PhysRegId) -> u128 {
        self.log_q.push(reg.flat_index);
        let mut i = 0;
        while i < self.count {
            if self.keys[i] == reg.flat_index {
                return self.vals[i];
            }
            i += 1;
        }
        0
    }
    #[commit]
    pub fn commit(&mut self) {
        for f in self.log_q.drain() {
            if self.read_log_len < 64 {
                self.read_log[self.read_log_len] = f;
                self.read_log_len += 1;
            }
        }
    }
}

#[cl_component]
struct MockBypass {
    #[state(default = [0; 32])]
    pub keys: [usize; 32],
    #[state(default = [0; 32])]
    pub vals: [u128; 32],
    #[state(default = 0)]
    pub count: usize,
}
impl MockBypass {
    fn construct() -> Self {
        Self::cl_new()
    }
    fn set(&mut self, flat: usize, val: u128) {
        let idx = self.count;
        self.keys[idx] = flat;
        self.vals[idx] = val;
        self.count += 1;
    }
}
#[cl_impl]
impl MockBypass {
    #[callee]
    pub fn query(&self, flat: usize) -> (bool, u128) {
        let mut i = 0;
        while i < self.count {
            if self.keys[i] == flat {
                return (true, self.vals[i]);
            }
            i += 1;
        }
        (false, 0)
    }
}

#[cl_component]
struct MockFFlags {
    #[state(default = [0; 16])]
    pub keys: [usize; 16],
    #[state(default = [0; 16])]
    pub vals: [u8; 16],
    #[state(default = 0)]
    pub count: usize,
}
impl MockFFlags {
    fn construct() -> Self {
        Self::cl_new()
    }
    fn set(&mut self, flat: usize, val: u8) {
        let idx = self.count;
        self.keys[idx] = flat;
        self.vals[idx] = val;
        self.count += 1;
    }
}
#[cl_impl]
impl MockFFlags {
    #[callee]
    pub fn read(&self, flat: usize) -> u8 {
        let mut i = 0;
        while i < self.count {
            if self.keys[i] == flat {
                return self.vals[i];
            }
            i += 1;
        }
        0
    }
}

#[cl_component]
struct MockCSR {
    #[state(default = [0; 32])]
    pub keys: [u32; 32],
    #[state(default = [0; 32])]
    pub vals: [u64; 32],
    #[state(default = 0)]
    pub count: usize,
    #[state(default = [TRIGGER_DISABLED; INST_TRIGGER_SLOTS])]
    pub triggers: [TriggerData; INST_TRIGGER_SLOTS],
}
impl MockCSR {
    fn construct() -> Self {
        Self::cl_new()
    }
    fn set(&mut self, csr_num: u32, val: u64) {
        for i in 0..self.count {
            if self.keys[i] == csr_num {
                self.vals[i] = val;
                return;
            }
        }
        let idx = self.count;
        self.keys[idx] = csr_num;
        self.vals[idx] = val;
        self.count += 1;
    }
}
#[cl_impl]
impl MockCSR {
    #[callee]
    pub fn read(&self, _tid: usize, csr_num: u32) -> u64 {
        let mut i = 0;
        while i < self.count {
            if self.keys[i] == csr_num {
                return self.vals[i];
            }
            i += 1;
        }
        0
    }
    #[callee]
    pub fn read_triggers(&self, _tid: usize) -> [TriggerData; INST_TRIGGER_SLOTS] {
        self.triggers
    }
}

#[cl_component]
struct FuOpSink {
    #[state(default = [FU_OPERAND_REQ_EMPTY; 16])]
    pub items: [FUOperandReq; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub in_q: PendingBatch<FUOperandReq, 16>,
}
impl FuOpSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl FuOpSink {
    #[callee]
    pub fn recv(&mut self, req: FUOperandReq) {
        self.in_q.push(req);
    }
    #[commit]
    pub fn commit(&mut self) {
        for r in self.in_q.drain() {
            if self.len < 16 {
                self.items[self.len] = r;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct DirectCompSink {
    #[state(default = [FU_COMPLETE_EMPTY; 16])]
    pub items: [FUCompleteBundle<MAX_DEST_REGS>; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub in_q: PendingBatch<FUCompleteBundle<MAX_DEST_REGS>, 16>,
}
impl DirectCompSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl DirectCompSink {
    #[callee]
    pub fn recv(&mut self, b: FUCompleteBundle<MAX_DEST_REGS>) {
        self.in_q.push(b);
    }
    #[commit]
    pub fn commit(&mut self) {
        for b in self.in_q.drain() {
            if self.len < 16 {
                self.items[self.len] = b;
                self.len += 1;
            }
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
    pub in_q: PendingBatch<(usize, usize), 16>,
}
impl PairSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl PairSink {
    #[callee]
    pub fn recv(&mut self, a: usize, b: usize) {
        self.in_q.push((a, b));
    }
    #[commit]
    pub fn commit(&mut self) {
        for p in self.in_q.drain() {
            if self.len < 16 {
                self.items[self.len] = p;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct TidLogSink {
    #[state(default = [0; 16])]
    pub items: [usize; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub in_q: PendingBatch<usize, 16>,
}
impl TidLogSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl TidLogSink {
    #[callee]
    pub fn recv(&mut self, tid: usize) {
        self.in_q.push(tid);
    }
    #[commit]
    pub fn commit(&mut self) {
        for t in self.in_q.drain() {
            if self.len < 16 {
                self.items[self.len] = t;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct StdSink {
    #[state(default = [(0, 0, 0); 16])]
    pub items: [(usize, u64, usize); 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub in_q: PendingBatch<(usize, u64, usize), 16>,
}
impl StdSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl StdSink {
    #[callee]
    pub fn recv(&mut self, sq_idx: usize, data: u64, tid: usize) {
        self.in_q.push((sq_idx, data, tid));
    }
    #[commit]
    pub fn commit(&mut self) {
        for x in self.in_q.drain() {
            if self.len < 16 {
                self.items[self.len] = x;
                self.len += 1;
            }
        }
    }
}

fn vec_val(idx: u128) -> u128 {
    ((0xB0 + idx) << 64) | (0xA0 + idx)
}

fn lanes_of(v: u128) -> [u128; 2] {
    [v & 0xFFFF_FFFF_FFFF_FFFF, (v >> 64) & 0xFFFF_FFFF_FFFF_FFFF]
}

// ===========================================================================
// 1. Base / Int cluster tests
// ===========================================================================

#[test]
fn test_int_ro_bypass_fflags_csr_wbinfo_direct_complete_and_squash() {
    let mut sim = Sim::new();
    let dut = sim.add_named("ro_int", ReadOperandIntCL::construct());
    let rf = sim.add_named("rf", MockRF::construct());
    let bp = sim.add_named("bp", MockBypass::construct());
    let ff = sim.add_named("ff", MockFFlags::construct());
    let csr = sim.add_named("csr", MockCSR::construct());
    let fu_sink = sim.add_named("fu_sink", FuOpSink::construct());
    let dc_sink = sim.add_named("dc_sink", DirectCompSink::construct());
    let cd_sink = sim.add_named("cd_sink", PairSink::construct());
    let iss_sink = sim.add_named("iss_sink", TidLogSink::construct());

    {
        let mut d = dut.borrow_mut();
        bind(&mut d.rf_read, &rf, MockRF::read_ref());
        bind(&mut d.bypass_query, &bp, MockBypass::query_ref());
        bind(&mut d.fflags_read, &ff, MockFFlags::read_ref());
        bind(&mut d.csr_read, &csr, MockCSR::read_ref());
        bind(&mut d.read_triggers, &csr, MockCSR::read_triggers_ref());
        bind(&mut d.fu_operand, &fu_sink, FuOpSink::recv_ref());
        bind(&mut d.direct_complete, &dc_sink, DirectCompSink::recv_ref());
        bind(&mut d.completion_done, &cd_sink, PairSink::recv_ref());
        bind(&mut d.ro_inst_issued, &iss_sink, TidLogSink::recv_ref());
    }
    let mut from_iq = Caller::unbound();
    let mut ic_squash = Caller::unbound();
    bind(&mut from_iq, &dut, ReadOperandIntCL::from_iq_ref());
    bind(&mut ic_squash, &dut, ReadOperandIntCL::ic_squash_ref());
    sim.declare_external(&from_iq);
    sim.declare_external(&ic_squash);
    sim.elaborate().expect("elaborate ro_int");

    // Seed RF, bypass, fflags, and CSRs.
    rf.borrow_mut().set(10, 0x1111);
    rf.borrow_mut().set(11, 0x2222);
    bp.borrow_mut().set(11, 0xBEEF); // bypass overrides RF[11]
    ff.borrow_mut().set(50, 0x1F);
    csr.borrow_mut().set(MISCREG_PRV_KEY, 1); // S-mode
    csr.borrow_mut().set(0x300, (1 << 20) | (1 << 22) | (3 << 13)); // TVM=1, TSR=1, FS=3
    csr.borrow_mut().set(0x305, 0x8000_0100); // mtvec
    csr.borrow_mut().set(0x301, 1 << 2); // misa.C = 1
    csr.borrow_mut().set(0x342, 0x0B); // mcause

    // 1. Int ALU with src0 from RF, src1 from bypass, plus ADR-0033 cluster/iq_local_id.
    let mut inst = INST_SNAPSHOT_EMPTY;
    inst.category = InstCategory::IntAluRr;
    inst.seqnum = ProbeVal::new(42);
    inst.tid = 0;
    inst.alloc_no = 5;
    inst.num_src_regs = 2;
    inst.num_dest_regs = 1;
    inst.phys_src_reg[0] = PhysRegId {
        reg_class: REG_CLASS_INT,
        index: 10,
        flat_index: 10,
    };
    inst.phys_src_reg[1] = PhysRegId {
        reg_class: REG_CLASS_INT,
        index: 11,
        flat_index: 11,
    };
    inst.phys_dest_reg[0] = PhysRegId {
        reg_class: REG_CLASS_INT,
        index: 7,
        flat_index: 7,
    };
    inst.cluster_id = 2;
    inst.iq_local_id = 5;

    let mut req = IQ_ISSUE_REQ_EMPTY;
    req.inst = inst;
    req.fu_idx = 1;
    req.rob_idx = 3;
    req.alloc_no = 5;

    let fq = from_iq.clone();
    sim.tick_with(|| fq.call(req));
    sim.tick(); // up_process runs!
    sim.tick(); // sink commits

    assert_eq!(fu_sink.borrow().len, 1);
    let got = fu_sink.borrow().items[0];
    assert_eq!(got.operands_data[0], 0x1111);
    assert_eq!(got.operands_data[1], 0xBEEF); // bypass won!
    assert_eq!(got.wbinfo.dest_phys_reg[0], 7);
    assert_eq!(got.wbinfo.cluster_id, 2);
    assert_eq!(got.wbinfo.iq_local_id, 5);
    assert_eq!(got.inst.priv_mode, 1);
    assert_eq!(got.inst.mtvec_pre, 0x8000_0100);
    // RF read log must contain 10 only (11 suppressed by bypass hit!).
    {
        let rfb = rf.borrow();
        let rlog = &rfb.read_log[..rfb.read_log_len];
        assert!(rlog.contains(&10));
        assert!(!rlog.contains(&11));
    }

    // 2. CSRRS with rs1=x0 (read-only) reading mcause (0x342): csr_write_valid=false, csr_val=0x0B.
    let mut c_inst = INST_SNAPSHOT_EMPTY;
    c_inst.category = InstCategory::Csr;
    c_inst.mach_inst = (0x342 << 20) | (0 << 15) | (0b010 << 12) | 0x73;
    c_inst.num_dest_regs = 1;
    c_inst.phys_dest_reg[0] = PhysRegId {
        reg_class: REG_CLASS_INT,
        index: 8,
        flat_index: 8,
    };
    let mut creq = IQ_ISSUE_REQ_EMPTY;
    creq.inst = c_inst;
    creq.fu_idx = 0;
    sim.tick_with(|| fq.call(creq));
    sim.tick();
    sim.tick();
    let got_c = fu_sink.borrow().items[1];
    assert_eq!(got_c.inst.csr_val, 0x0B);
    assert_eq!(got_c.wbinfo.csr_num, 0x342);
    assert!(!got_c.wbinfo.csr_write_valid);

    // 3. D9 fcsr-family CSR op reading renamed fflags (0x001) via fflags_read.
    let mut f_inst = INST_SNAPSHOT_EMPTY;
    f_inst.category = InstCategory::Csr;
    f_inst.mach_inst = (0x001 << 20) | (1 << 15) | (0b001 << 12) | 0x73; // csrrw fflags, x1
    f_inst.num_src_regs = 1;
    f_inst.phys_src_reg[0] = PhysRegId {
        reg_class: REG_CLASS_FFLAGS,
        index: 0,
        flat_index: 50,
    };
    let mut freq = IQ_ISSUE_REQ_EMPTY;
    freq.inst = f_inst;
    freq.fu_idx = 0;
    sim.tick_with(|| fq.call(freq));
    sim.tick();
    sim.tick();
    let got_f = fu_sink.borrow().items[2];
    assert_eq!(got_f.inst.csr_val, 0x1F);
    assert!(got_f.wbinfo.csr_write_valid);

    // 4. direct_complete short-circuit (NoNeedFU) + completion_done(cluster_id, iq_local_id).
    let mut d_inst = INST_SNAPSHOT_EMPTY;
    d_inst.seqnum = ProbeVal::new(99);
    d_inst.cluster_id = 3;
    d_inst.iq_local_id = 7;
    d_inst.fault = 12;
    d_inst.fault_addr = 0xDEAD_BEE0;
    let mut dreq = IQ_ISSUE_REQ_EMPTY;
    dreq.inst = d_inst;
    dreq.fu_idx = NO_NEED_FU;
    dreq.rob_idx = 11;
    sim.tick_with(|| fq.call(dreq));
    sim.tick();
    sim.tick();
    assert_eq!(dc_sink.borrow().len, 1);
    assert!(dc_sink.borrow().items[0].fault_detect);
    assert_eq!(dc_sink.borrow().items[0].fault_info.fault_addr, 0xDEAD_BEE0);
    assert_eq!(cd_sink.borrow().items[0], (3, 7));

    // 5. Same-cycle ic_squash marks younger state_fromiq as squashed=true!
    let mut s_inst = INST_SNAPSHOT_EMPTY;
    s_inst.tid = 0;
    s_inst.alloc_no = 20;
    let mut sreq = IQ_ISSUE_REQ_EMPTY;
    sreq.inst = s_inst;
    sreq.alloc_no = 20;
    sreq.fu_idx = 0;
    sim.tick_with(|| fq.call(sreq));
    let sq = ic_squash.clone();
    sim.tick_with(|| {
        sq.call(ROSquashReq {
            tid: 0,
            boundary_pos: 10,
        })
    });
    sim.tick();
    assert!(fu_sink.borrow().items[3].squashed);
    assert_eq!(iss_sink.borrow().len, 5);
}

// ===========================================================================
// 2. Mem cluster tests (STA/STD/LDA routing + V-3b / V-5e vec-LSU pack)
// ===========================================================================

#[test]
fn test_mem_ro_std_routing_and_vec_lsu_pack() {
    let mut sim = Sim::new();
    let dut = sim.add_named("ro_mem", ReadOperandMemCL::construct());
    let rf = sim.add_named("rf", MockRF::construct());
    let bp = sim.add_named("bp", MockBypass::construct());
    let ff = sim.add_named("ff", MockFFlags::construct());
    let csr = sim.add_named("csr", MockCSR::construct());
    let fu_sink = sim.add_named("fu_sink", FuOpSink::construct());
    let dc_sink = sim.add_named("dc_sink", DirectCompSink::construct());
    let cd_sink = sim.add_named("cd_sink", PairSink::construct());
    let iss_sink = sim.add_named("iss_sink", TidLogSink::construct());
    let std_sink = sim.add_named("std_sink", StdSink::construct());

    {
        let mut d = dut.borrow_mut();
        bind(&mut d.rf_read, &rf, MockRF::read_ref());
        bind(&mut d.bypass_query, &bp, MockBypass::query_ref());
        bind(&mut d.fflags_read, &ff, MockFFlags::read_ref());
        bind(&mut d.csr_read, &csr, MockCSR::read_ref());
        bind(&mut d.read_triggers, &csr, MockCSR::read_triggers_ref());
        bind(&mut d.fu_operand, &fu_sink, FuOpSink::recv_ref());
        bind(&mut d.direct_complete, &dc_sink, DirectCompSink::recv_ref());
        bind(&mut d.completion_done, &cd_sink, PairSink::recv_ref());
        bind(&mut d.ro_inst_issued, &iss_sink, TidLogSink::recv_ref());
        bind(&mut d.execute_store_data, &std_sink, StdSink::recv_ref());
    }
    let mut from_iq = Caller::unbound();
    let mut ic_squash = Caller::unbound();
    bind(&mut from_iq, &dut, ReadOperandMemCL::from_iq_ref());
    bind(&mut ic_squash, &dut, ReadOperandMemCL::ic_squash_ref());
    sim.declare_external(&from_iq);
    sim.declare_external(&ic_squash);
    sim.elaborate().expect("elaborate ro_mem");

    const BASE: u128 = 0x1000;
    const STRIDE: u128 = 24;
    const IDX: u128 = (0x9u128 << 64) | 0x5;
    const DATA: u128 = (0xCAFEu128 << 64) | 0xBEEF;
    const OLD_VD: u128 = (0xB9u128 << 64) | 0xA9;

    rf.borrow_mut().set(1, BASE);
    rf.borrow_mut().set(2, STRIDE);
    rf.borrow_mut().set(4, IDX);
    rf.borrow_mut().set(5, DATA);
    rf.borrow_mut().set(90, OLD_VD);

    let fq = from_iq.clone();

    // 1. Scalar STD routes to execute_store_data (NOT fu_operand).
    let mut s_inst = INST_SNAPSHOT_EMPTY;
    s_inst.tid = 2;
    s_inst.num_src_regs = 1;
    s_inst.phys_src_reg[0] = PhysRegId {
        reg_class: REG_CLASS_INT,
        index: 5,
        flat_index: 5,
    };
    let mut sreq = IQ_ISSUE_REQ_EMPTY;
    sreq.inst = s_inst;
    sreq.uop_type = MemUopType::Std;
    sreq.sq_idx = Some(7);
    sim.tick_with(|| fq.call(sreq));
    sim.tick();
    sim.tick();
    assert_eq!(fu_sink.borrow().len, 0);
    assert_eq!(std_sink.borrow().len, 1);
    assert_eq!(std_sink.borrow().items[0], (7, 0xBEEF, 2));

    // 2. Indexed vec-LSU load: [RS1, VS2] -> od[0]=BASE, od[2..3]=IDX, od[6..7]=OLD_VD.
    let mut vl_inst = INST_SNAPSHOT_EMPTY;
    vl_inst.category = InstCategory::VecLsuUnitStrideLoad;
    vl_inst.num_src_regs = 2;
    vl_inst.num_dest_regs = 1;
    vl_inst.phys_src_reg[0] = PhysRegId {
        reg_class: REG_CLASS_INT,
        index: 1,
        flat_index: 1,
    };
    vl_inst.phys_src_reg[1] = PhysRegId {
        reg_class: REG_CLASS_VEC,
        index: 4,
        flat_index: 4,
    };
    vl_inst.phys_old_dest_reg = PhysRegId {
        reg_class: REG_CLASS_VEC,
        index: 9,
        flat_index: 90,
    };
    let mut vlreq = IQ_ISSUE_REQ_EMPTY;
    vlreq.inst = vl_inst;
    vlreq.uop_type = MemUopType::Lda;
    vlreq.lq_idx = Some(3);
    sim.tick_with(|| fq.call(vlreq));
    sim.tick();
    sim.tick();
    assert_eq!(fu_sink.borrow().len, 1);
    let got_vl = fu_sink.borrow().items[0];
    assert_eq!(got_vl.num_operands, 8);
    assert_eq!(
        &got_vl.operands_data[..8],
        &[BASE, 0, 0x5, 0x9, 0, 0, 0xA9, 0xB9]
    );

    // 3. V-5e indexed vec-LSU store (STA): [RS1, VS2, VS3] -> od[0]=BASE, od[4..5]=DATA, od[6..7]=IDX.
    let mut vs_inst = INST_SNAPSHOT_EMPTY;
    vs_inst.category = InstCategory::VecLsuUnitStrideStore;
    vs_inst.num_src_regs = 3;
    vs_inst.phys_src_reg[0] = PhysRegId {
        reg_class: REG_CLASS_INT,
        index: 1,
        flat_index: 1,
    };
    vs_inst.phys_src_reg[1] = PhysRegId {
        reg_class: REG_CLASS_VEC,
        index: 4,
        flat_index: 4,
    };
    vs_inst.phys_src_reg[2] = PhysRegId {
        reg_class: REG_CLASS_VEC,
        index: 5,
        flat_index: 5,
    };
    let mut vsreq = IQ_ISSUE_REQ_EMPTY;
    vsreq.inst = vs_inst;
    vsreq.uop_type = MemUopType::Sta;
    vsreq.sq_idx = Some(2);
    sim.tick_with(|| fq.call(vsreq));
    sim.tick();
    sim.tick();
    let got_vs = fu_sink.borrow().items[1];
    assert_eq!(
        &got_vs.operands_data[..8],
        &[BASE, 0, 0, 0, 0xBEEF, 0xCAFE, 0x5, 0x9]
    );

    // 4. Vec-LSU STD hands operative low lane of VS3 (0xBEEF) to LSQ.
    let mut vstd = vsreq;
    vstd.uop_type = MemUopType::Std;
    sim.tick_with(|| fq.call(vstd));
    sim.tick();
    sim.tick();
    assert_eq!(std_sink.borrow().len, 2);
    assert_eq!(std_sink.borrow().items[1], (2, 0xBEEF, 0));
}

// ===========================================================================
// 3. Vector cluster tests (V-2.5b, V-4c FP pack arms, V-5b old-vd, V-5c extract)
// ===========================================================================

#[test]
fn test_vector_ro_vv_fp_extract_packs_and_seed_invariance() {
    fn run(seed: Option<u64>) -> ([u128; 11], [u128; 4]) {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let dut = sim.add_named("ro_vec", ReadOperandVectorCL::construct());
        let rf = sim.add_named("rf", MockRF::construct());
        let bp = sim.add_named("bp", MockBypass::construct());
        let ff = sim.add_named("ff", MockFFlags::construct());
        let csr = sim.add_named("csr", MockCSR::construct());
        let fu_sink = sim.add_named("fu_sink", FuOpSink::construct());
        let dc_sink = sim.add_named("dc_sink", DirectCompSink::construct());
        let cd_sink = sim.add_named("cd_sink", PairSink::construct());
        let iss_sink = sim.add_named("iss_sink", TidLogSink::construct());

        {
            let mut d = dut.borrow_mut();
            bind(&mut d.rf_read, &rf, MockRF::read_ref());
            bind(&mut d.bypass_query, &bp, MockBypass::query_ref());
            bind(&mut d.fflags_read, &ff, MockFFlags::read_ref());
            bind(&mut d.csr_read, &csr, MockCSR::read_ref());
            bind(&mut d.read_triggers, &csr, MockCSR::read_triggers_ref());
            bind(&mut d.fu_operand, &fu_sink, FuOpSink::recv_ref());
            bind(&mut d.direct_complete, &dc_sink, DirectCompSink::recv_ref());
            bind(&mut d.completion_done, &cd_sink, PairSink::recv_ref());
            bind(&mut d.ro_inst_issued, &iss_sink, TidLogSink::recv_ref());
        }
        let mut from_iq = Caller::unbound();
        let mut ic_squash = Caller::unbound();
        bind(&mut from_iq, &dut, ReadOperandVectorCL::from_iq_ref());
        bind(&mut ic_squash, &dut, ReadOperandVectorCL::ic_squash_ref());
        sim.declare_external(&from_iq);
        sim.declare_external(&ic_squash);
        sim.elaborate().expect("elaborate ro_vec");

        const SCALAR: u128 = 0x1234;
        const V0: u128 = (0xE0u128 << 64) | 0xD0;
        const OLD_VD: u128 = (0xB9u128 << 64) | 0xA9;

        rf.borrow_mut().set(1006, SCALAR);
        rf.borrow_mut().set(2003, vec_val(3));
        rf.borrow_mut().set(2004, vec_val(4));
        rf.borrow_mut().set(2005, vec_val(5));
        bp.borrow_mut().set(2000, V0); // v0 via bypass!
        bp.borrow_mut().set(2013, OLD_VD); // old_vd via bypass!

        let fq = from_iq.clone();

        // V-4c FMA .vf: [VS1, RS1, VS2, VS3] -> 11 lanes with SCALAR at lane 8!
        let mut fma = INST_SNAPSHOT_EMPTY;
        fma.category = InstCategory::VecAluVv;
        fma.special_class = InstSpecialClass::VecFmaVF;
        fma.num_src_regs = 4;
        fma.phys_src_reg = [
            PhysRegId {
                reg_class: REG_CLASS_VEC,
                index: 4,
                flat_index: 2004,
            },
            PhysRegId {
                reg_class: REG_CLASS_INT,
                index: 6,
                flat_index: 1006,
            },
            PhysRegId {
                reg_class: REG_CLASS_VEC,
                index: 5,
                flat_index: 2005,
            },
            PhysRegId {
                reg_class: REG_CLASS_VEC,
                index: 3,
                flat_index: 2003,
            },
        ];
        fma.phys_mask_reg = PhysRegId {
            reg_class: REG_CLASS_VEC,
            index: 0,
            flat_index: 2000,
        };
        fma.phys_old_dest_reg = PhysRegId {
            reg_class: REG_CLASS_VEC,
            index: 3,
            flat_index: 2013,
        };
        let mut req1 = IQ_ISSUE_REQ_EMPTY;
        req1.inst = fma;
        sim.tick_with(|| fq.call(req1));
        sim.tick();
        sim.tick();

        let got_fma = fu_sink.borrow().items[0];
        assert_eq!(got_fma.num_operands, 11);
        let v4 = lanes_of(vec_val(4));
        let v5 = lanes_of(vec_val(5));
        let v0 = lanes_of(V0);
        let v3 = lanes_of(vec_val(3));
        let ov = lanes_of(OLD_VD);
        let exp_fma = [
            v4[0], v4[1], v5[0], v5[1], v0[0], v0[1], v3[0], v3[1], SCALAR, ov[0], ov[1],
        ];
        assert_eq!(got_fma.operands_data, exp_fma);

        // V-5c VEC_EXTRACT_TO_SCALAR: 4 lanes [src0 lo/hi, v0 lo/hi].
        let mut ext = INST_SNAPSHOT_EMPTY;
        ext.category = InstCategory::VecExtractToScalar;
        ext.num_src_regs = 1;
        ext.phys_src_reg[0] = PhysRegId {
            reg_class: REG_CLASS_VEC,
            index: 4,
            flat_index: 2004,
        };
        ext.phys_mask_reg = PhysRegId {
            reg_class: REG_CLASS_VEC,
            index: 0,
            flat_index: 2000,
        };
        let mut req2 = IQ_ISSUE_REQ_EMPTY;
        req2.inst = ext;
        sim.tick_with(|| fq.call(req2));
        sim.tick();
        sim.tick();
        let got_ext = fu_sink.borrow().items[1];
        assert_eq!(got_ext.num_operands, 4);
        let mut ext4 = [0u128; 4];
        ext4.copy_from_slice(&got_ext.operands_data[..4]);
        assert_eq!(ext4, [v4[0], v4[1], v0[0], v0[1]]);

        (got_fma.operands_data, ext4)
    }

    let r0 = run(None);
    assert_eq!(r0, run(Some(42)));
    assert_eq!(r0, run(Some(7)));
}

#[test]
#[should_panic(expected = "phys_mask_reg")]
fn test_vector_ro_unstamped_mask_panics() {
    let mut sim = Sim::new();
    let dut = sim.add_named("ro_vec", ReadOperandVectorCL::construct());
    let rf = sim.add_named("rf", MockRF::construct());
    let bp = sim.add_named("bp", MockBypass::construct());
    let ff = sim.add_named("ff", MockFFlags::construct());
    let csr = sim.add_named("csr", MockCSR::construct());
    let fu_sink = sim.add_named("fu_sink", FuOpSink::construct());
    let dc_sink = sim.add_named("dc_sink", DirectCompSink::construct());
    let cd_sink = sim.add_named("cd_sink", PairSink::construct());
    let iss_sink = sim.add_named("iss_sink", TidLogSink::construct());

    {
        let mut d = dut.borrow_mut();
        bind(&mut d.rf_read, &rf, MockRF::read_ref());
        bind(&mut d.bypass_query, &bp, MockBypass::query_ref());
        bind(&mut d.fflags_read, &ff, MockFFlags::read_ref());
        bind(&mut d.csr_read, &csr, MockCSR::read_ref());
        bind(&mut d.read_triggers, &csr, MockCSR::read_triggers_ref());
        bind(&mut d.fu_operand, &fu_sink, FuOpSink::recv_ref());
        bind(&mut d.direct_complete, &dc_sink, DirectCompSink::recv_ref());
        bind(&mut d.completion_done, &cd_sink, PairSink::recv_ref());
        bind(&mut d.ro_inst_issued, &iss_sink, TidLogSink::recv_ref());
    }
    let mut from_iq = Caller::unbound();
    let mut ic_squash = Caller::unbound();
    bind(&mut from_iq, &dut, ReadOperandVectorCL::from_iq_ref());
    bind(&mut ic_squash, &dut, ReadOperandVectorCL::ic_squash_ref());
    sim.declare_external(&from_iq);
    sim.declare_external(&ic_squash);
    sim.elaborate().unwrap();

    let mut inst = INST_SNAPSHOT_EMPTY;
    inst.category = InstCategory::VecAluVv;
    inst.num_src_regs = 1;
    inst.phys_src_reg[0] = PhysRegId {
        reg_class: REG_CLASS_VEC,
        index: 4,
        flat_index: 2004,
    };
    // phys_mask_reg left at REG_CLASS_INT (unstamped) -> must panic!
    let mut req = IQ_ISSUE_REQ_EMPTY;
    req.inst = inst;
    let fq = from_iq.clone();
    sim.tick_with(|| fq.call(req));
    sim.tick();
}

#[test]
fn test_ro_reset_and_fst_trace_smoke() {
    let mut sim = Sim::new();
    let dut = sim.add_named("ro_int", ReadOperandIntCL::construct());
    let rf = sim.add_named("rf", MockRF::construct());
    let bp = sim.add_named("bp", MockBypass::construct());
    let ff = sim.add_named("ff", MockFFlags::construct());
    let csr = sim.add_named("csr", MockCSR::construct());
    let fu_sink = sim.add_named("fu_sink", FuOpSink::construct());
    let dc_sink = sim.add_named("dc_sink", DirectCompSink::construct());
    let cd_sink = sim.add_named("cd_sink", PairSink::construct());
    let iss_sink = sim.add_named("iss_sink", TidLogSink::construct());

    {
        let mut d = dut.borrow_mut();
        bind(&mut d.rf_read, &rf, MockRF::read_ref());
        bind(&mut d.bypass_query, &bp, MockBypass::query_ref());
        bind(&mut d.fflags_read, &ff, MockFFlags::read_ref());
        bind(&mut d.csr_read, &csr, MockCSR::read_ref());
        bind(&mut d.read_triggers, &csr, MockCSR::read_triggers_ref());
        bind(&mut d.fu_operand, &fu_sink, FuOpSink::recv_ref());
        bind(&mut d.direct_complete, &dc_sink, DirectCompSink::recv_ref());
        bind(&mut d.completion_done, &cd_sink, PairSink::recv_ref());
        bind(&mut d.ro_inst_issued, &iss_sink, TidLogSink::recv_ref());
    }
    let mut from_iq = Caller::unbound();
    let mut ic_squash = Caller::unbound();
    bind(&mut from_iq, &dut, ReadOperandIntCL::from_iq_ref());
    bind(&mut ic_squash, &dut, ReadOperandIntCL::ic_squash_ref());
    sim.declare_external(&from_iq);
    sim.declare_external(&ic_squash);
    sim.elaborate().unwrap();

    let path = std::env::temp_dir().join("nova_read_operand_trace.fst");
    sim.trace_fst(&path).expect("trace starts");
    let fq = from_iq.clone();
    sim.tick_with(|| fq.call(IQ_ISSUE_REQ_EMPTY));
    sim.tick_reset();
    assert!(!dut.borrow().state_fromiq_valid);
    sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
