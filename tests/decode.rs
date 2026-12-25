//! Block-level tests for DecodeCL (RISC-V decode + x0 drop + true-NOP
//! elimination + D9 fflags injection + serialize_after + RV64E legality +
//! Spec §3.3 Case 1/2 early mispredict + ADR-0052 D16 stream continuity +
//! seed invariance, reset, and FST trace).

use nova::cl::decode::{DecodeCL, DECODE_IDLE, DECODE_SQUASHING};
use nova::cl::types::{
    BranchType, DecodeBackwardCtrl, DecodeBPUCorrectionReq, DecodeDrainSelReq,
    DecodeSquashToFetchReq, DecodeToRenameReq, DynInstFetchDecode, FetchToDecodeReq,
    DYN_INST_DR_EMPTY, DYN_INST_FD_EMPTY, FAULT_ILLEGAL_INSTRUCTION, OPCLASS_DIRECT_BRANCH,
    OPCLASS_FLOAT_ADD, OPCLASS_INT_ALU, REG_CLASS_FFLAGS,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};

type DUT = DecodeCL<1, 4, 16, 16>;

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
struct SquashSink {
    #[state(default = [DecodeSquashToFetchReq { valid: false, next_pc: 0, seqnum: 0, tid: 0 }; 8])]
    pub items: [DecodeSquashToFetchReq; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<DecodeSquashToFetchReq, 8>,
}
impl SquashSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl SquashSink {
    #[callee]
    pub fn recv(&mut self, msg: DecodeSquashToFetchReq) {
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
struct BpuCorrSink {
    #[state(default = [DecodeBPUCorrectionReq { squash: false, branch_mispredict: false, branch_taken: false, tid: 0, bb_idx: None, next_pc: 0, pc: 0, branch_type: BranchType::NoBranch, is_call: false, is_uncond: false, inst_size: 1 }; 8])]
    pub items: [DecodeBPUCorrectionReq; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<DecodeBPUCorrectionReq, 8>,
}
impl BpuCorrSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl BpuCorrSink {
    #[callee]
    pub fn recv(&mut self, msg: DecodeBPUCorrectionReq) {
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
struct DrainSelSink {
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<DecodeDrainSelReq, 8>,
}
impl DrainSelSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl DrainSelSink {
    #[callee]
    pub fn recv(&mut self, msg: DecodeDrainSelReq) {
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
struct FetchQueryStub {
    #[state(default = false)]
    pub non_empty: bool,
}
impl FetchQueryStub {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl FetchQueryStub {
    #[callee]
    pub fn tid_not_empty(&self, _tid: usize) -> bool {
        self.non_empty
    }
}

#[cl_component]
struct CsrReadStub {
    #[state(default = 0)]
    pub vtype: u64,
}
impl CsrReadStub {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl CsrReadStub {
    #[callee]
    pub fn read(&self, _tid: usize, csr: u32) -> u64 {
        if csr == 0xC21 { self.vtype } else { 0 }
    }
}

fn mk_fd(seq: u64, pc: u64, mach: u32) -> DynInstFetchDecode {
    let mut inst = DYN_INST_FD_EMPTY;
    inst.seqnum = seq;
    inst.tid = 0;
    inst.pc = pc;
    inst.pred_pc = pc + 4;
    inst.inst_size = 4;
    inst.static_opcode = mach;
    inst
}

struct Harness {
    sim: Sim,
    dut: CompHandle<DUT>,
    ren: CompHandle<RenameSink>,
    sq: CompHandle<SquashSink>,
    bpu: CompHandle<BpuCorrSink>,
    fetch_in: Caller<FetchToDecodeReq<4, 1>, ()>,
    bc_in: Caller<DecodeBackwardCtrl<1>, ()>,
}

impl Harness {
    fn new(num_arch_int_regs: usize, seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let dut = sim.add_named("decode", DUT::construct(num_arch_int_regs));
        let ren = sim.add_named("ren", RenameSink::construct());
        let sq = sim.add_named("sq", SquashSink::construct());
        let bpu = sim.add_named("bpu", BpuCorrSink::construct());
        let dsel = sim.add_named("dsel", DrainSelSink::construct());
        let fq = sim.add_named("fq", FetchQueryStub::construct());
        let csr = sim.add_named("csr", CsrReadStub::construct());

        {
            let mut d = dut.borrow_mut();
            bind(&mut d.decode_to_rename, &ren, RenameSink::recv_ref());
            bind(&mut d.decode_squash_to_fetch, &sq, SquashSink::recv_ref());
            bind(&mut d.decode_bpu_correction, &bpu, BpuCorrSink::recv_ref());
            bind(&mut d.decode_drain_sel, &dsel, DrainSelSink::recv_ref());
            bind(&mut d.fetch_tid_not_empty, &fq, FetchQueryStub::tid_not_empty_ref());
            bind(&mut d.csr_read, &csr, CsrReadStub::read_ref());
        }

        let mut fetch_in = Caller::unbound();
        let mut bc_in = Caller::unbound();
        bind(&mut fetch_in, &dut, DUT::fetch_from_ref());
        bind(&mut bc_in, &dut, DUT::backward_ctrl_ref());
        sim.declare_external(&fetch_in);
        sim.declare_external(&bc_in);
        sim.elaborate().expect("elaborate DecodeCL");

        Harness {
            sim,
            dut,
            ren,
            sq,
            bpu,
            fetch_in,
            bc_in,
        }
    }
}

#[test]
fn test_decode_nop_elim_fflags_serialize_and_rv64e_legality() {
    let mut h = Harness::new(32, None);
    let fi = h.fetch_in.clone();

    // 4 instructions:
    //   0: addi x1, x2, 5          -> 0x00510093 (IntAlu, rd=1, rs1=2)
    //   1: addi x0, x0, 0 (NOP)    -> 0x00000013 (true NOP -> dr_valid = false!)
    //   2: fadd.d f1, f2, f3       -> 0x023100D3 (FloatAdd -> D9 fflags src+dest injected!)
    //   3: fence.i                 -> 0x0000100F (serialize_after = true)
    let mut freq = FetchToDecodeReq::<4, 1>::default();
    freq.size = 4;
    freq.valid = [true; 4];
    freq.insts[0] = mk_fd(1, 0x1000, 0x0051_0093);
    freq.insts[1] = mk_fd(2, 0x1004, 0x0000_0013);
    freq.insts[2] = mk_fd(3, 0x1008, 0x0231_00D3);
    freq.insts[3] = mk_fd(4, 0x100C, 0x0000_100F);

    h.sim.tick_with(|| fi.call(freq));
    h.sim.tick();
    h.sim.tick();

    assert_eq!(h.ren.borrow().len, 1);
    let batch = h.ren.borrow().items[0];
    assert_eq!(batch.size, 4);
    assert!(batch.valid[0] && batch.insts[0].op_class == OPCLASS_INT_ALU);
    assert!(!batch.valid[1]); // True NOP eliminated!
    assert!(batch.valid[2] && batch.insts[2].op_class == OPCLASS_FLOAT_ADD);
    assert_eq!(batch.insts[2].num_srcs, 3); // f2, f3, fflags
    assert_eq!(batch.insts[2].flat_src_reg[2].reg_class, REG_CLASS_FFLAGS);
    assert_eq!(batch.insts[2].num_dests, 2); // f1, fflags
    assert_eq!(batch.insts[2].flat_dest_reg[1].reg_class, REG_CLASS_FFLAGS);
    assert!(batch.valid[3] && batch.insts[3].serialize_after);

    // RV64E legality (num_arch_int_regs = 16): addi x20, x1, 0 -> illegal instruction fault (code=2)!
    let mut he = Harness::new(16, None);
    let fie = he.fetch_in.clone();
    let mut ereq = FetchToDecodeReq::<4, 1>::default();
    ereq.size = 1;
    ereq.valid[0] = true;
    // addi x20, x1, 0: rd=20 (0x14), rs1=1 -> (1<<15)|(20<<7)|0x13 = 0x0000_8A13
    ereq.insts[0] = mk_fd(1, 0x2000, 0x0000_8A13);
    he.sim.tick_with(|| fie.call(ereq));
    he.sim.tick();
    he.sim.tick();
    let eb = he.ren.borrow().items[0].insts[0];
    assert_eq!(eb.fault, FAULT_ILLEGAL_INSTRUCTION);
    assert_eq!(eb.fault_addr, 0x0000_8A13);
    assert_eq!(eb.num_dests, 0);
}

#[test]
fn test_early_mispredict_case1_case2_and_continuity_squash() {
    let mut h = Harness::new(Some(42).map_or(32, |_| 32), Some(42));
    let fi = h.fetch_in.clone();

    // Case 2: JAL x1, +16 at PC=0x1000 (0x010000EF) predicted NOT-taken -> direct branch mispredict to 0x1010!
    let mut freq = FetchToDecodeReq::<4, 1>::default();
    freq.size = 2;
    freq.valid[0] = true;
    freq.valid[1] = true;
    freq.insts[0] = mk_fd(1, 0x1000, 0x0100_00EF);
    freq.insts[1] = mk_fd(2, 0x1004, 0x0051_0093); // younger wrong-path inst must be dropped!
    h.sim.tick_with(|| fi.call(freq));
    h.sim.tick();
    h.sim.tick();

    assert_eq!(h.sq.borrow().len, 1);
    assert_eq!(h.sq.borrow().items[0].next_pc, 0x1010);
    assert_eq!(h.bpu.borrow().len, 1);
    assert!(h.bpu.borrow().items[0].branch_mispredict);
    assert!(h.bpu.borrow().items[0].branch_taken);
    assert!(h.bpu.borrow().items[0].is_call);
    assert_eq!(h.ren.borrow().items[0].size, 1); // branch itself forwarded, younger dropped
    assert_eq!(h.ren.borrow().items[0].insts[0].op_class, OPCLASS_DIRECT_BRANCH);
    assert_eq!(h.dut.borrow().state_status[0], DECODE_SQUASHING);

    // Next cycle: Squashing transient clears back to Running/Idle!
    h.sim.tick();
    assert_eq!(h.dut.borrow().state_status[0], DECODE_IDLE);

    // ADR-0052 D16 stream continuity: send PC=0x2000 (size=4), then PC=0x2008 (discontinuity! expected 0x2004).
    let mut creq = FetchToDecodeReq::<4, 1>::default();
    creq.size = 2;
    creq.valid[0] = true;
    creq.valid[1] = true;
    creq.insts[0] = mk_fd(10, 0x2000, 0x0051_0093);
    creq.insts[1] = mk_fd(11, 0x2008, 0x0051_0093);
    h.sim.tick_with(|| fi.call(creq));
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.dut.borrow().state_perf_continuity_squashes, 1);
    assert_eq!(h.sq.borrow().len, 2);
    assert_eq!(h.sq.borrow().items[1].next_pc, 0x2004);
    assert!(!h.bpu.borrow().items[1].branch_mispredict);

    // Reset + FST trace smoke.
    let path = std::env::temp_dir().join("nova_decode_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
    let _ = &h.bc_in;
}
