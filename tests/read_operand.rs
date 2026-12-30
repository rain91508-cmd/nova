//! Block-level tests for ReadOperandCL (Base/Int/Float/Branch/Vector) and
//! ReadOperandMemCL, converted from `o3-block-tests/ReadOperand*`.

use nova::cl::csr_file::MISCREG_PRV_KEY;
use ratchet::ProbeVal;
use nova::cl::params::MAX_DEST_REGS;
use nova::cl::mem_iq::{
    MEM_LANES, MEM_LANE_SCALAR_LOAD, MEM_LANE_SCALAR_STA, MEM_LANE_SCALAR_STD,
    MEM_LANE_VECTOR_LOAD, MEM_LANE_VECTOR_STORE,
};
use nova::cl::read_operand::{ReadOperandIntCL, ReadOperandMemCL, ReadOperandVectorCL};
use ratchet_verify::prelude::*;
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
    #[callee(family)]
    pub fn read(&mut self, _port: usize, reg: PhysRegId) -> u128 {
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
    #[callee(family)]
    pub fn query(&self, _port: usize, flat: usize) -> (bool, u128) {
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
    /// DEV-S5c per-lane ready mask (family port = lane).
    #[state(default = [true; 8])]
    pub ready_mask: [bool; 8],
    #[pending]
    pub in_q: PendingBatch<FUOperandReq, 16>,
}
impl FuOpSink {
    fn construct() -> Self {
        Self::cl_new()
    }
    fn set_ready(&mut self, lane: usize, ready: bool) {
        self.ready_mask[lane] = ready;
    }
}
#[cl_impl]
impl FuOpSink {
    #[callee(family, rdy = lane < 8 && self.ready_mask[lane])]
    pub fn recv(&mut self, lane: usize, req: FUOperandReq) {
        let _ = lane;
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

/// DEV-S5c lane-ready presentation log.
#[cl_component]
struct LaneReadySink {
    #[state(default = [[true; 8]; 32])]
    pub items: [[bool; 8]; 32],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub in_q: PendingBatch<[bool; 8], 32>,
}
impl LaneReadySink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl LaneReadySink {
    #[callee]
    pub fn recv(&mut self, ready: [bool; 8]) {
        self.in_q.push(ready);
    }
    #[commit]
    pub fn commit(&mut self) {
        for r in self.in_q.drain() {
            if self.len < 32 {
                self.items[self.len] = r;
                self.len += 1;
            }
        }
    }
}

/// DEV-S5c LSQ adapter skid-occupancy query mock.
#[cl_component]
struct LsqLaneReadyMock {
    #[state(default = [true; 8])]
    pub mask: [bool; 8],
}
impl LsqLaneReadyMock {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl LsqLaneReadyMock {
    #[callee]
    pub fn query(&self) -> [bool; 8] {
        self.mask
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
        bind(&mut d.rf_read, &rf, MockRF::read_ref(0));
        bind(&mut d.bypass_query, &bp, MockBypass::query_ref(0));
        bind(&mut d.fflags_read, &ff, MockFFlags::read_ref());
        bind(&mut d.csr_read, &csr, MockCSR::read_ref());
        bind(&mut d.read_triggers, &csr, MockCSR::read_triggers_ref());
        bind(&mut d.fu_operand, &fu_sink, FuOpSink::recv_ref(0));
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
    let lr_sink = sim.add_named("lr_sink", LaneReadySink::construct());
    let lsq_mock = sim.add_named("lsq_mock", LsqLaneReadyMock::construct());

    {
        let mut d = dut.borrow_mut();
        for lane in 0..MEM_LANES {
            bind(&mut d.rf_read[lane], &rf, MockRF::read_ref(lane));
            bind(&mut d.bypass_query[lane], &bp, MockBypass::query_ref(lane));
        }
        bind(&mut d.fflags_read, &ff, MockFFlags::read_ref());
        bind(&mut d.csr_read, &csr, MockCSR::read_ref());
        bind(&mut d.read_triggers, &csr, MockCSR::read_triggers_ref());
        for lane in 0..MEM_LANES {
            bind(&mut d.fu_operand[lane], &fu_sink, FuOpSink::recv_ref(lane));
        }
        bind(&mut d.direct_complete, &dc_sink, DirectCompSink::recv_ref());
        bind(&mut d.completion_done, &cd_sink, PairSink::recv_ref());
        bind(&mut d.ro_inst_issued, &iss_sink, TidLogSink::recv_ref());
        bind(&mut d.execute_store_data, &std_sink, StdSink::recv_ref());
        bind(&mut d.set_lane_ready, &lr_sink, LaneReadySink::recv_ref());
        bind(&mut d.lsq_lane_ready, &lsq_mock, LsqLaneReadyMock::query_ref());
    }
    let mut from_iq: [Caller<_, _>; MEM_LANES] = std::array::from_fn(|_| Caller::unbound());
    let mut ic_squash = Caller::unbound();
    for lane in 0..MEM_LANES {
        bind(&mut from_iq[lane], &dut, ReadOperandMemCL::from_iq_ref(lane));
        sim.declare_external(&from_iq[lane]);
    }
    bind(&mut ic_squash, &dut, ReadOperandMemCL::ic_squash_ref());
    sim.declare_external(&ic_squash);
    sim.elaborate().expect("elaborate ro_mem");

    const BASE: u128 = 0x1000;
    const STRIDE: u128 = 24;
    const IDX: u128 = (0x9u128 << 64) | 0x5;
    const DATA: u128 = (0xCAFEu128 << 64) | 0xBEEF;
    const OLD_VD: u128 = (0xB9u128 << 64) | 0xA9;
    const MASK: u128 = (0xD2u128 << 64) | 0xC1;

    rf.borrow_mut().set(1, BASE);
    rf.borrow_mut().set(2, STRIDE);
    rf.borrow_mut().set(4, IDX);
    rf.borrow_mut().set(5, DATA);
    rf.borrow_mut().set(90, OLD_VD);
    rf.borrow_mut().set(91, MASK);

    let fq: Vec<_> = from_iq.iter().map(|c| c.clone()).collect();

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
    sreq.fu_idx = MEM_LANE_SCALAR_STD as i32;
    let f = fq[MEM_LANE_SCALAR_STD].clone();
    sim.tick_with(|| f.call(sreq));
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
    vl_inst.phys_mask_reg = PhysRegId {
        reg_class: REG_CLASS_VEC,
        index: 10,
        flat_index: 91,
    };
    let mut vlreq = IQ_ISSUE_REQ_EMPTY;
    vlreq.inst = vl_inst;
    vlreq.uop_type = MemUopType::Lda;
    vlreq.lq_idx = Some(3);
    vlreq.fu_idx = MEM_LANE_VECTOR_LOAD as i32;
    let f = fq[MEM_LANE_VECTOR_LOAD].clone();
    sim.tick_with(|| f.call(vlreq));
    sim.tick();
    sim.tick();
    assert_eq!(fu_sink.borrow().len, 1);
    let got_vl = fu_sink.borrow().items[0];
    assert_eq!(got_vl.num_operands, 10);
    assert_eq!(got_vl.fu_idx, MEM_LANE_VECTOR_LOAD as i32);
    assert_eq!(
        &got_vl.operands_data[..10],
        &[BASE, 0, 0x5, 0x9, 0, 0, 0xA9, 0xB9, 0xC1, 0xD2]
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
    vs_inst.phys_mask_reg = PhysRegId {
        reg_class: REG_CLASS_VEC,
        index: 10,
        flat_index: 91,
    };
    let mut vsreq = IQ_ISSUE_REQ_EMPTY;
    vsreq.inst = vs_inst;
    vsreq.uop_type = MemUopType::Sta;
    vsreq.sq_idx = Some(2);
    vsreq.fu_idx = MEM_LANE_VECTOR_STORE as i32;
    let f = fq[MEM_LANE_VECTOR_STORE].clone();
    sim.tick_with(|| f.call(vsreq));
    sim.tick();
    sim.tick();
    let got_vs = fu_sink.borrow().items[1];
    assert_eq!(got_vs.num_operands, 10);
    assert_eq!(got_vs.fu_idx, MEM_LANE_VECTOR_STORE as i32);
    assert_eq!(
        &got_vs.operands_data[..10],
        &[BASE, 0, 0, 0, 0xBEEF, 0xCAFE, 0x5, 0x9, 0xC1, 0xD2]
    );

    // 4. Vec-LSU STD hands operative low lane of VS3 (0xBEEF) to LSQ.
    let mut vstd = vsreq;
    vstd.uop_type = MemUopType::Std;
    vstd.fu_idx = MEM_LANE_SCALAR_STD as i32;
    let f = fq[MEM_LANE_SCALAR_STD].clone();
    sim.tick_with(|| f.call(vstd));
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
            bind(&mut d.rf_read, &rf, MockRF::read_ref(0));
            bind(&mut d.bypass_query, &bp, MockBypass::query_ref(0));
            bind(&mut d.fflags_read, &ff, MockFFlags::read_ref());
            bind(&mut d.csr_read, &csr, MockCSR::read_ref());
            bind(&mut d.read_triggers, &csr, MockCSR::read_triggers_ref());
            bind(&mut d.fu_operand, &fu_sink, FuOpSink::recv_ref(0));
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
        bind(&mut d.rf_read, &rf, MockRF::read_ref(0));
        bind(&mut d.bypass_query, &bp, MockBypass::query_ref(0));
        bind(&mut d.fflags_read, &ff, MockFFlags::read_ref());
        bind(&mut d.csr_read, &csr, MockCSR::read_ref());
        bind(&mut d.read_triggers, &csr, MockCSR::read_triggers_ref());
        bind(&mut d.fu_operand, &fu_sink, FuOpSink::recv_ref(0));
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
        bind(&mut d.rf_read, &rf, MockRF::read_ref(0));
        bind(&mut d.bypass_query, &bp, MockBypass::query_ref(0));
        bind(&mut d.fflags_read, &ff, MockFFlags::read_ref());
        bind(&mut d.csr_read, &csr, MockCSR::read_ref());
        bind(&mut d.read_triggers, &csr, MockCSR::read_triggers_ref());
        bind(&mut d.fu_operand, &fu_sink, FuOpSink::recv_ref(0));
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

// ------------------------------------------------------------------
// DEV-S5b UVM-style directed environment (hw-dev uvm-verify).
// Seam: ReadOperandMemCL external ports (per-lane from_iq and
// ic_squash in; fu_operand / execute_store_data / direct_complete
// / completion_done / ro_inst_issued monitors out). The LSQv2 UVM
// environment sits at the Parent seam and cannot reach operand
// read, so the scenarios live here following the
// tests/lsqv2_uvm.rs precedent (directed scenarios, clause-traced
// coverage, illegal bins naming the defect signatures, caller-
// owned coverage merge for closure). Clauses: adjudication H2
// (operand read separated scalar versus vector matching the LSU
// pipelines; RF read ports and bypass comparators per lane;
// squash and completion accounting per lane) and plan DEV-S5b
// (scalar lanes match load/STA ports plus STD data lane; vector
// lanes match vector load/store entry, existing 10-lane pack).
// Expected values derive from H2/plan, never from the DUT.

struct S5bCoverage {
    clause: Coverpoint<String>,
    lane: Coverpoint<String>,
}

fn s5b_cov(name: &str, labels: &[&str]) -> Coverpoint<String> {
    let mut c = Coverpoint::new(name);
    for l in labels {
        let s = l.to_string();
        c = c.bin(l, move |v: &String| *v == s);
    }
    c
}

impl S5bCoverage {
    fn new() -> Self {
        let clause = s5b_cov(
            "read_operand_mem_dev_s5b_clause",
            &[
                "h2_scalar_vector_ro_same_cycle",
                "h2_two_scalar_loads_same_cycle",
                "h2_vector_pack_10_lane_mask",
                "h2_bypass_per_lane",
                "h2_squash_per_lane",
                "h2_direct_complete_accounting_per_lane",
            ],
        )
        .illegal("single_lane_serialization", |v: &String| {
            v == "single_lane_serialization"
        })
        .illegal("squash_all_lanes", |v: &String| v == "squash_all_lanes")
        .illegal("bypass_shared_value", |v: &String| {
            v == "bypass_shared_value"
        })
        .illegal("vec_pack_8_lanes", |v: &String| v == "vec_pack_8_lanes");
        let lane = s5b_cov(
            "read_operand_mem_dev_s5b_lane",
            &[
                "scalar_load_0",
                "scalar_load_1",
                "scalar_sta",
                "vector_load",
                "vector_store",
                "scalar_std",
            ],
        );
        S5bCoverage { clause, lane }
    }

    fn sample_clause(&mut self, label: &str) {
        self.clause
            .sample(&label.to_string())
            .unwrap_or_else(|l| panic!("illegal coverage bin {l}"));
    }

    fn sample_lane(&mut self, lane: usize) {
        let label = match lane {
            0 => "scalar_load_0",
            1 => "scalar_load_1",
            MEM_LANE_SCALAR_STA => "scalar_sta",
            MEM_LANE_VECTOR_LOAD => "vector_load",
            MEM_LANE_VECTOR_STORE => "vector_store",
            MEM_LANE_SCALAR_STD => "scalar_std",
            other => panic!("lane {other} outside DEV-S5b census"),
        };
        let _ = self.lane.sample(&label.to_string());
    }

    fn merge(&mut self, other: &S5bCoverage) {
        self.clause.merge(&other.clause).expect("clause merge");
        self.lane.merge(&other.lane).expect("lane merge");
    }

    fn unhit(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .clause
            .unhit_labels()
            .into_iter()
            .map(|b| format!("clause:{b}"))
            .collect();
        out.extend(
            self.lane
                .unhit_labels()
                .into_iter()
                .map(|b| format!("lane:{b}")),
        );
        out
    }
}

struct RoMemHarness {
    sim: Sim,
    rf: ratchet::CompHandle<MockRF>,
    bp: ratchet::CompHandle<MockBypass>,
    fu_sink: ratchet::CompHandle<FuOpSink>,
    dc_sink: ratchet::CompHandle<DirectCompSink>,
    cd_sink: ratchet::CompHandle<PairSink>,
    iss_sink: ratchet::CompHandle<TidLogSink>,
    std_sink: ratchet::CompHandle<StdSink>,
    lr_sink: ratchet::CompHandle<LaneReadySink>,
    lsq_mock: ratchet::CompHandle<LsqLaneReadyMock>,
    from_iq: Vec<Caller<nova::cl::types::IQIssueReq, ()>>,
    ic_squash: Caller<ROSquashReq, ()>,
}

impl RoMemHarness {
    fn new() -> Self {
        let mut sim = Sim::new();
        let dut = sim.add_named("ro_mem_s5b", ReadOperandMemCL::construct());
        let rf = sim.add_named("rf", MockRF::construct());
        let bp = sim.add_named("bp", MockBypass::construct());
        let ff = sim.add_named("ff", MockFFlags::construct());
        let csr = sim.add_named("csr", MockCSR::construct());
        let fu_sink = sim.add_named("fu_sink", FuOpSink::construct());
        let dc_sink = sim.add_named("dc_sink", DirectCompSink::construct());
        let cd_sink = sim.add_named("cd_sink", PairSink::construct());
        let iss_sink = sim.add_named("iss_sink", TidLogSink::construct());
        let std_sink = sim.add_named("std_sink", StdSink::construct());
        let lr_sink = sim.add_named("lr_sink", LaneReadySink::construct());
        let lsq_mock = sim.add_named("lsq_mock", LsqLaneReadyMock::construct());
        {
            let mut d = dut.borrow_mut();
            for lane in 0..MEM_LANES {
                bind(&mut d.rf_read[lane], &rf, MockRF::read_ref(lane));
                bind(&mut d.bypass_query[lane], &bp, MockBypass::query_ref(lane));
                bind(&mut d.fu_operand[lane], &fu_sink, FuOpSink::recv_ref(lane));
            }
            bind(&mut d.fflags_read, &ff, MockFFlags::read_ref());
            bind(&mut d.csr_read, &csr, MockCSR::read_ref());
            bind(&mut d.read_triggers, &csr, MockCSR::read_triggers_ref());
            bind(&mut d.direct_complete, &dc_sink, DirectCompSink::recv_ref());
            bind(&mut d.completion_done, &cd_sink, PairSink::recv_ref());
            bind(&mut d.ro_inst_issued, &iss_sink, TidLogSink::recv_ref());
            bind(&mut d.execute_store_data, &std_sink, StdSink::recv_ref());
            bind(&mut d.set_lane_ready, &lr_sink, LaneReadySink::recv_ref());
            bind(&mut d.lsq_lane_ready, &lsq_mock, LsqLaneReadyMock::query_ref());
        }
        let mut from_iq: Vec<Caller<nova::cl::types::IQIssueReq, ()>> = Vec::new();
        for lane in 0..MEM_LANES {
            let mut c = Caller::unbound();
            bind(&mut c, &dut, ReadOperandMemCL::from_iq_ref(lane));
            sim.declare_external(&c);
            from_iq.push(c);
        }
        let mut ic_squash = Caller::unbound();
        bind(&mut ic_squash, &dut, ReadOperandMemCL::ic_squash_ref());
        sim.declare_external(&ic_squash);
        sim.elaborate().expect("elaborate ro_mem s5b");
        RoMemHarness {
            sim,
            rf,
            bp,
            fu_sink,
            dc_sink,
            cd_sink,
            iss_sink,
            std_sink,
            lr_sink,
            lsq_mock,
            from_iq,
            ic_squash,
        }
    }

    /// Present one request per listed lane in a single cycle.
    fn present(&mut self, reqs: &[(usize, nova::cl::types::IQIssueReq)]) {
        let calls: Vec<_> = reqs
            .iter()
            .map(|&(lane, req)| (self.from_iq[lane].clone(), req))
            .collect();
        self.sim.tick_with(|| {
            for (c, req) in &calls {
                c.call(*req);
            }
        });
    }

    fn fu_items(&self) -> Vec<FUOperandReq> {
        let b = self.fu_sink.borrow();
        let mut out = b.items[..b.len].to_vec();
        out.extend_from_slice(b.in_q.as_slice());
        out
    }

    fn last_lane_ready(&self) -> [bool; 8] {
        let b = self.lr_sink.borrow();
        assert!(b.len > 0, "no lane-ready presentation recorded");
        b.items[b.len - 1]
    }

    fn std_items(&self) -> Vec<(usize, u64, usize)> {
        let b = self.std_sink.borrow();
        let mut out = b.items[..b.len].to_vec();
        out.extend_from_slice(b.in_q.as_slice());
        out
    }
}

fn s5b_scalar_req(
    lane: usize,
    uop: MemUopType,
    src_flat: usize,
    alloc_no: i64,
) -> nova::cl::types::IQIssueReq {
    let mut inst = INST_SNAPSHOT_EMPTY;
    inst.tid = 0;
    inst.alloc_no = alloc_no;
    inst.num_src_regs = 1;
    inst.phys_src_reg[0] = PhysRegId {
        reg_class: REG_CLASS_INT,
        index: src_flat,
        flat_index: src_flat,
    };
    let mut req = IQ_ISSUE_REQ_EMPTY;
    req.inst = inst;
    req.uop_type = uop;
    req.fu_idx = lane as i32;
    req.alloc_no = alloc_no;
    req
}

fn s5b_vec_load_req(alloc_no: i64) -> nova::cl::types::IQIssueReq {
    let mut inst = INST_SNAPSHOT_EMPTY;
    inst.tid = 0;
    inst.alloc_no = alloc_no;
    inst.category = InstCategory::VecLsuUnitStrideLoad;
    inst.num_src_regs = 2;
    inst.num_dest_regs = 1;
    inst.phys_src_reg[0] = PhysRegId {
        reg_class: REG_CLASS_INT,
        index: 1,
        flat_index: 1,
    };
    inst.phys_src_reg[1] = PhysRegId {
        reg_class: REG_CLASS_VEC,
        index: 4,
        flat_index: 4,
    };
    inst.phys_old_dest_reg = PhysRegId {
        reg_class: REG_CLASS_VEC,
        index: 9,
        flat_index: 90,
    };
    inst.phys_mask_reg = PhysRegId {
        reg_class: REG_CLASS_VEC,
        index: 10,
        flat_index: 91,
    };
    let mut req = IQ_ISSUE_REQ_EMPTY;
    req.inst = inst;
    req.uop_type = MemUopType::Lda;
    req.fu_idx = MEM_LANE_VECTOR_LOAD as i32;
    req.alloc_no = alloc_no;
    req.lq_idx = Some(3);
    req
}

fn s5b_vec_store_req(alloc_no: i64) -> nova::cl::types::IQIssueReq {
    let mut inst = INST_SNAPSHOT_EMPTY;
    inst.tid = 0;
    inst.alloc_no = alloc_no;
    inst.category = InstCategory::VecLsuUnitStrideStore;
    inst.num_src_regs = 3;
    inst.phys_src_reg[0] = PhysRegId {
        reg_class: REG_CLASS_INT,
        index: 1,
        flat_index: 1,
    };
    inst.phys_src_reg[1] = PhysRegId {
        reg_class: REG_CLASS_INT,
        index: 2,
        flat_index: 2,
    };
    inst.phys_src_reg[2] = PhysRegId {
        reg_class: REG_CLASS_VEC,
        index: 5,
        flat_index: 5,
    };
    inst.phys_mask_reg = PhysRegId {
        reg_class: REG_CLASS_VEC,
        index: 10,
        flat_index: 91,
    };
    let mut req = IQ_ISSUE_REQ_EMPTY;
    req.inst = inst;
    req.uop_type = MemUopType::Sta;
    req.fu_idx = MEM_LANE_VECTOR_STORE as i32;
    req.alloc_no = alloc_no;
    req.sq_idx = Some(2);
    req
}

fn s5b_seed_rf(h: &RoMemHarness) {
    let mut rf = h.rf.borrow_mut();
    rf.set(1, 0x1000);
    rf.set(2, 24);
    rf.set(4, (0x9u128 << 64) | 0x5);
    rf.set(5, (0xCAFEu128 << 64) | 0xBEEF);
    rf.set(6, 0x2000);
    rf.set(90, (0xB9u128 << 64) | 0xA9);
    rf.set(91, (0xD2u128 << 64) | 0xC1);
}

/// Scalar and vector operand read in the same cycle: two scalar
/// loads on load port lanes 0/1 plus vector load/store lanes all
/// deliver fu_operand in one process cycle, vector packs carry
/// the v0 mask at lanes 8..9 (num_operands 10).
fn run_s5b_scalar_vector_same_cycle() -> S5bCoverage {
    let mut cov = S5bCoverage::new();
    let mut h = RoMemHarness::new();
    s5b_seed_rf(&h);
    h.present(&[
        (0, s5b_scalar_req(0, MemUopType::Lda, 1, 1)),
        (1, s5b_scalar_req(1, MemUopType::Lda, 6, 2)),
        (MEM_LANE_VECTOR_LOAD, s5b_vec_load_req(3)),
        (MEM_LANE_VECTOR_STORE, s5b_vec_store_req(4)),
    ]);
    h.sim.tick();
    let items = h.fu_items();
    if items.len() < 4 {
        cov.sample_clause("single_lane_serialization");
    }
    assert_eq!(items.len(), 4, "scalar+vector RO same cycle");
    let fus: Vec<i32> = items.iter().map(|i| i.fu_idx).collect();
    assert_eq!(fus, vec![0, 1, 5, 6]);
    assert_eq!(items[0].operands_data[0], 0x1000);
    assert_eq!(items[1].operands_data[0], 0x2000);
    if items[2].num_operands != 10 || items[3].num_operands != 10 {
        cov.sample_clause("vec_pack_8_lanes");
    }
    assert_eq!(items[2].num_operands, 10);
    assert_eq!(
        &items[2].operands_data[..10],
        &[0x1000, 0, 0x5, 0x9, 0, 0, 0xA9, 0xB9, 0xC1, 0xD2]
    );
    assert_eq!(items[3].num_operands, 10);
    assert_eq!(
        &items[3].operands_data[..10],
        &[0x1000, 24, 0, 0, 0xBEEF, 0xCAFE, 0, 0, 0xC1, 0xD2]
    );
    for lane in [0, 1, MEM_LANE_VECTOR_LOAD, MEM_LANE_VECTOR_STORE] {
        cov.sample_lane(lane);
    }
    cov.sample_clause("h2_scalar_vector_ro_same_cycle");
    cov.sample_clause("h2_two_scalar_loads_same_cycle");
    cov.sample_clause("h2_vector_pack_10_lane_mask");
    cov
}

/// Bypass comparators per lane: load, STA, and STD lanes each
/// take their own bypass value in the same cycle (RF values
/// differ, so a shared/wrong bypass value is observable).
fn run_s5b_bypass_per_lane() -> S5bCoverage {
    let mut cov = S5bCoverage::new();
    let mut h = RoMemHarness::new();
    s5b_seed_rf(&h);
    {
        let mut rf = h.rf.borrow_mut();
        rf.set(10, 0xAAAA);
        rf.set(11, 0xBBBB);
        rf.set(12, 0xCCCC);
    }
    {
        let mut bp = h.bp.borrow_mut();
        bp.set(10, 0x1111);
        bp.set(11, 0x2222);
        bp.set(12, 0x3333);
    }
    let mut std_req = s5b_scalar_req(MEM_LANE_SCALAR_STD, MemUopType::Std, 12, 3);
    std_req.sq_idx = Some(9);
    h.present(&[
        (MEM_LANE_SCALAR_LOAD, s5b_scalar_req(0, MemUopType::Lda, 10, 1)),
        (
            MEM_LANE_SCALAR_STA,
            s5b_scalar_req(MEM_LANE_SCALAR_STA, MemUopType::Sta, 11, 2),
        ),
        (MEM_LANE_SCALAR_STD, std_req),
    ]);
    h.sim.tick();
    let items = h.fu_items();
    assert_eq!(items.len(), 2, "load+STA fu_operand same cycle");
    if items[0].operands_data[0] == items[1].operands_data[0] {
        cov.sample_clause("bypass_shared_value");
    }
    assert_eq!(items[0].operands_data[0], 0x1111, "load lane bypass");
    assert_eq!(items[1].operands_data[0], 0x2222, "STA lane bypass");
    assert_eq!(h.std_items(), vec![(9, 0x3333, 0)], "STD lane bypass");
    for lane in [0, MEM_LANE_SCALAR_STA, MEM_LANE_SCALAR_STD] {
        cov.sample_lane(lane);
    }
    cov.sample_clause("h2_bypass_per_lane");
    cov
}

/// Squash per lane: a boundary squash marks only lane slots
/// younger than the boundary; the older scalar load proceeds
/// unsquashed and the squashed STD delivers no store data.
fn run_s5b_squash_per_lane() -> S5bCoverage {
    let mut cov = S5bCoverage::new();
    let mut h = RoMemHarness::new();
    s5b_seed_rf(&h);
    let mut std_req = s5b_scalar_req(MEM_LANE_SCALAR_STD, MemUopType::Std, 5, 20);
    std_req.sq_idx = Some(9);
    h.present(&[
        (0, s5b_scalar_req(0, MemUopType::Lda, 1, 10)),
        (1, s5b_scalar_req(1, MemUopType::Lda, 6, 5)),
        (MEM_LANE_VECTOR_LOAD, s5b_vec_load_req(12)),
        (MEM_LANE_SCALAR_STD, std_req),
    ]);
    let sq = h.ic_squash.clone();
    h.sim.tick_with(|| {
        sq.call(ROSquashReq {
            tid: 0,
            boundary_pos: 7,
        })
    });
    let items = h.fu_items();
    assert_eq!(items.len(), 3, "load+load+vec load fu_operand");
    let squashed: Vec<bool> = items.iter().map(|i| i.squashed).collect();
    if squashed.iter().all(|&x| x) {
        cov.sample_clause("squash_all_lanes");
    }
    assert_eq!(squashed, vec![true, false, true], "squash per lane slot");
    assert!(h.std_items().is_empty(), "squashed STD suppressed");
    cov.sample_clause("h2_squash_per_lane");
    cov
}

/// Direct-complete accounting per lane: fault lane and NoNeedFU
/// lane direct-complete with completion_done in the same cycle a
/// normal load lane delivers fu_operand; ro_inst_issued counts
/// every lane.
fn run_s5b_direct_complete_per_lane() -> S5bCoverage {
    let mut cov = S5bCoverage::new();
    let mut h = RoMemHarness::new();
    s5b_seed_rf(&h);
    let mut fault_req = s5b_scalar_req(0, MemUopType::Lda, 1, 1);
    fault_req.inst.fault = 12;
    fault_req.inst.fault_addr = 0xDEAD_BEE0;
    fault_req.inst.cluster_id = 4;
    fault_req.inst.iq_local_id = 2;
    let mut none_req = s5b_scalar_req(MEM_LANE_SCALAR_STA, MemUopType::Sta, 1, 2);
    none_req.fu_idx = NO_NEED_FU;
    none_req.inst.cluster_id = 4;
    none_req.inst.iq_local_id = 5;
    h.present(&[
        (0, fault_req),
        (1, s5b_scalar_req(1, MemUopType::Lda, 6, 3)),
        (MEM_LANE_SCALAR_STA, none_req),
    ]);
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.dc_sink.borrow().len, 2, "direct-complete per lane");
    assert_eq!(h.cd_sink.borrow().len, 2, "completion_done per lane");
    assert_eq!(h.fu_items().len(), 1, "normal lane fu_operand");
    assert_eq!(h.iss_sink.borrow().len, 3, "ro_inst_issued per lane");
    cov.sample_clause("h2_direct_complete_accounting_per_lane");
    cov
}

#[test]
fn test_dev_s5b_scalar_vector_ro_same_cycle() {
    let _ = run_s5b_scalar_vector_same_cycle();
}

#[test]
fn test_dev_s5b_bypass_per_lane() {
    let _ = run_s5b_bypass_per_lane();
}

#[test]
fn test_dev_s5b_squash_per_lane() {
    let _ = run_s5b_squash_per_lane();
}

#[test]
fn test_dev_s5b_direct_complete_accounting_per_lane() {
    let _ = run_s5b_direct_complete_per_lane();
}

#[test]
fn test_dev_s5b_read_operand_coverage_closure() {
    let mut merged = S5bCoverage::new();
    merged.merge(&run_s5b_scalar_vector_same_cycle());
    merged.merge(&run_s5b_bypass_per_lane());
    merged.merge(&run_s5b_squash_per_lane());
    merged.merge(&run_s5b_direct_complete_per_lane());
    let unhit = merged.unhit();
    assert!(
        unhit.is_empty(),
        "DEV-S5b read-operand coverage not closed, unhit: {}",
        unhit.join(", ")
    );
}

// ------------------------------------------------------------------
// DEV-S5c lane backpressure/skid at the operand-read seam.
// Clauses: adjudication H2 (per-lane valid/ready with skid,
// squash kills held lane valids, scalar lanes proceed past a
// blocked vector lane) and H4 (registered lane ready presented
// from skid occupancy, no combinational chain into select).
// Red leg: the pre-S5c form had no per-lane fu_operand ready
// input and no lane-ready presentation, so these scenarios were
// inexpressible at this seam; the behavioral red is captured in
// tests/lsqv2_uvm.rs DEV-S5c scenarios.

struct S5cCoverage {
    clause: Coverpoint<String>,
}

impl S5cCoverage {
    fn new() -> Self {
        let clause = s5b_cov(
            "read_operand_mem_dev_s5c_clause",
            &[
                "h2_held_vector_lane_scalar_fires",
                "h2_squash_releases_held_lane",
                "h4_lane_ready_from_skid_occupancy",
                "h4_lane_ready_lsq_occupancy_gate",
            ],
        )
        .illegal("held_valid_overwritten", |v: &String| {
            v == "held_valid_overwritten"
        })
        .illegal("scalar_head_of_line_blocked", |v: &String| {
            v == "scalar_head_of_line_blocked"
        })
        .illegal("held_valid_survives_squash", |v: &String| {
            v == "held_valid_survives_squash"
        })
        .illegal("lane_ready_ignores_occupancy", |v: &String| {
            v == "lane_ready_ignores_occupancy"
        });
        S5cCoverage { clause }
    }
    fn sample(&mut self, label: &str) {
        self.clause
            .sample(&label.to_string())
            .unwrap_or_else(|l| panic!("illegal coverage bin {l}"));
    }
    fn merge(&mut self, other: &S5cCoverage) {
        self.clause.merge(&other.clause).expect("s5c clause merge");
    }
    fn unhit(&self) -> Vec<String> {
        self.clause.unhit_labels()
    }
}

/// Vector lane downstream not ready: the vector valid holds in
/// its lane slot (no fu_operand, no accounting), the scalar load
/// lane fires in the same cycle, lane-ready presentation shows
/// the vector lane occupied and scalar lanes ready; on ready
/// the held vector valid fires intact.
fn run_s5c_held_vector_scalar_fires() -> S5cCoverage {
    let mut cov = S5cCoverage::new();
    let mut h = RoMemHarness::new();
    s5b_seed_rf(&h);
    h.fu_sink
        .borrow_mut()
        .set_ready(MEM_LANE_VECTOR_LOAD, false);
    h.present(&[
        (0, s5b_scalar_req(0, MemUopType::Lda, 1, 1)),
        (MEM_LANE_VECTOR_LOAD, s5b_vec_load_req(2)),
    ]);
    h.sim.tick();
    h.sim.tick();
    let items = h.fu_items();
    if items.len() != 1 {
        cov.sample("scalar_head_of_line_blocked");
    }
    assert_eq!(items.len(), 1, "scalar fires past blocked vector lane");
    assert_eq!(items[0].fu_idx, 0);
    assert_eq!(h.iss_sink.borrow().len, 1, "held lane: no issued accounting yet");
    let ready = h.last_lane_ready();
    if ready[MEM_LANE_VECTOR_LOAD] || !ready[0] {
        cov.sample("lane_ready_ignores_occupancy");
    }
    assert!(!ready[MEM_LANE_VECTOR_LOAD], "held vector lane not ready");
    assert!(ready[0], "scalar lane ready");
    cov.sample("h2_held_vector_lane_scalar_fires");
    cov.sample("h4_lane_ready_from_skid_occupancy");
    // Release: held valid fires intact next process cycle.
    h.fu_sink.borrow_mut().set_ready(MEM_LANE_VECTOR_LOAD, true);
    h.sim.tick();
    h.sim.tick();
    let items = h.fu_items();
    if items.len() != 2 || items[1].fu_idx != MEM_LANE_VECTOR_LOAD as i32 {
        cov.sample("held_valid_overwritten");
    }
    assert_eq!(items.len(), 2, "held vector valid fires on ready");
    assert_eq!(items[1].operands_data[0], 0x1000);
    assert!(h.last_lane_ready().iter().all(|&r| r), "all lanes ready after drain");
    cov
}

/// Squash kills a held lane valid: completion accounting fires,
/// no fu_operand handoff, and the lane accepts a successor that
/// fires when downstream ready returns.
fn run_s5c_squash_releases_held_lane() -> S5cCoverage {
    let mut cov = S5cCoverage::new();
    let mut h = RoMemHarness::new();
    s5b_seed_rf(&h);
    h.fu_sink
        .borrow_mut()
        .set_ready(MEM_LANE_VECTOR_LOAD, false);
    let mut req = s5b_vec_load_req(12);
    req.inst.cluster_id = 4;
    req.inst.iq_local_id = 7;
    h.present(&[(MEM_LANE_VECTOR_LOAD, req)]);
    h.sim.tick();
    h.sim.tick();
    assert!(h.fu_items().is_empty(), "held before squash");
    let sq = h.ic_squash.clone();
    h.sim.tick_with(|| {
        sq.call(ROSquashReq {
            tid: 0,
            boundary_pos: 7,
        })
    });
    h.sim.tick();
    if !h.fu_items().is_empty() {
        cov.sample("held_valid_survives_squash");
    }
    assert!(h.fu_items().is_empty(), "squash kills held valid, no handoff");
    assert_eq!(h.cd_sink.borrow().len, 1, "completion accounting on kill");
    assert_eq!(h.cd_sink.borrow().items[0], (4, 7));
    assert!(h.last_lane_ready()[MEM_LANE_VECTOR_LOAD], "lane released");
    // Successor on the released lane fires once ready returns.
    h.present(&[(MEM_LANE_VECTOR_LOAD, s5b_vec_load_req(13))]);
    h.sim.tick();
    assert!(h.fu_items().is_empty(), "successor held while not ready");
    h.fu_sink.borrow_mut().set_ready(MEM_LANE_VECTOR_LOAD, true);
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.fu_items().len(), 1, "successor fires after release");
    cov.sample("h2_squash_releases_held_lane");
    cov
}

/// LSQ adapter skid occupancy gates the lane-ready presentation
/// even when the operand-read slot is empty (unsent exec pending
/// held in the adapter lane skid).
fn run_s5c_lane_ready_lsq_gate() -> S5cCoverage {
    let mut cov = S5cCoverage::new();
    let mut h = RoMemHarness::new();
    s5b_seed_rf(&h);
    h.lsq_mock.borrow_mut().mask[MEM_LANE_VECTOR_STORE] = false;
    h.sim.tick();
    h.sim.tick();
    let ready = h.last_lane_ready();
    if ready[MEM_LANE_VECTOR_STORE] {
        cov.sample("lane_ready_ignores_occupancy");
    }
    assert!(!ready[MEM_LANE_VECTOR_STORE], "adapter skid occupied: lane not ready");
    assert!(ready[0] && ready[MEM_LANE_VECTOR_LOAD], "other lanes ready");
    h.lsq_mock.borrow_mut().mask[MEM_LANE_VECTOR_STORE] = true;
    h.sim.tick();
    h.sim.tick();
    assert!(h.last_lane_ready().iter().all(|&r| r), "ready returns on drain");
    cov.sample("h4_lane_ready_lsq_occupancy_gate");
    cov
}

#[test]
fn test_dev_s5c_held_vector_lane_scalar_fires() {
    let _ = run_s5c_held_vector_scalar_fires();
}

#[test]
fn test_dev_s5c_squash_releases_held_lane() {
    let _ = run_s5c_squash_releases_held_lane();
}

#[test]
fn test_dev_s5c_lane_ready_lsq_occupancy_gate() {
    let _ = run_s5c_lane_ready_lsq_gate();
}

#[test]
fn test_dev_s5c_read_operand_coverage_closure() {
    let mut merged = S5cCoverage::new();
    merged.merge(&run_s5c_held_vector_scalar_fires());
    merged.merge(&run_s5c_squash_releases_held_lane());
    merged.merge(&run_s5c_lane_ready_lsq_gate());
    let unhit = merged.unhit();
    assert!(
        unhit.is_empty(),
        "DEV-S5c read-operand coverage not closed, unhit: {}",
        unhit.join(", ")
    );
}
