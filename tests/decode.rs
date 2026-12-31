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
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim, ProbeVal};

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
    #[state(default = [DecodeSquashToFetchReq { valid: false, next_pc: 0, seqnum: ProbeVal::new(0), tid: 0 }; 8])]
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
    #[state(default = [DecodeBPUCorrectionReq { squash: false, branch_mispredict: false, branch_taken: false, tid: 0, bb_idx: None, next_pc: 0, pc: 0, branch_type: BranchType::NoBranch, is_uncond: false, inst_size: 1 }; 8])]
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
    inst.seqnum = ProbeVal::new(seq);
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
    assert_eq!(h.bpu.borrow().items[0].branch_type, BranchType::CallDirect);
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
    assert_eq!(h.dut.borrow().state_perf_continuity_squashes.get(), 1);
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


#[test]
fn test_decode_vec_lsu_s1_split_plan_and_uop_contracts() {
    use nova::cl::decode::pure::{build_vec_lsq_uop, vec_lsu_split_plan};
    use nova::cl::lsq_v2::types::{
        VEC_MODE_INDEXED, VEC_MODE_SEGMENT, VEC_MODE_SEGMENT_INDEXED, VEC_MODE_SEGMENT_STRIDED,
        VEC_MODE_STRIDED, VEC_MODE_UNIT_STRIDE, VEC_MODE_UNIT_STRIDE_WHOLE,
    };
    use nova::cl::lsq_v2::vector_lsq::pure::validate_vec_uop;
    use nova::isa::pure::Tag;

    // vtype: SEW=32 (vsew=2 -> 0x10), LMUL=2 (vlmul=1), vta=1 (0x40), vma=1 (0x80)
    let vt_e32_m2: u64 = (1 << 7) | (1 << 6) | (2 << 3) | 1;
    // Unit-stride load vle32.v (nf_fields=1, eew=4B): 2 uops, 2 chunks/field.
    let (ill, n, ch, idx) = vec_lsu_split_plan(Tag::TagVlseg, 1, 4, vt_e32_m2);
    assert!(!ill && n == 2 && ch == 2 && !idx);
    let u_ld = build_vec_lsq_uop(Tag::TagVlseg, true, 1, 4, 1, ch, vt_e32_m2, 8, 0);
    validate_vec_uop(u_ld, true);
    assert_eq!(u_ld.vec_mode, VEC_MODE_UNIT_STRIDE);
    assert_eq!(u_ld.ns_ls_elem, 4); // VLEN/32 = 4
    assert_eq!((u_ld.field_idx, u_ld.chunk_idx, u_ld.nf), (0, 1, 0));

    // Unit-stride store vse32.v: OPT-6 store credit arm reserves ceil(VLENB/64)+1 = 2.
    let u_st = build_vec_lsq_uop(Tag::TagVsseg, false, 1, 4, 0, ch, vt_e32_m2, 8, 0);
    validate_vec_uop(u_st, false);
    assert_eq!(u_st.vec_mode, VEC_MODE_UNIT_STRIDE);
    assert_eq!(u_st.ns_ls_elem, 2);

    // Whole-register load vl2re64.v (EEW=64) -> UNIT_STRIDE_WHOLE, Q-16(a) vl=4, vstart=0.
    let (ill, n, ch, _) = vec_lsu_split_plan(Tag::TagVlre, 2, 8, 1u64 << 63); // ignores vill
    assert!(!ill && n == 2 && ch == 2);
    let u_wh64 = build_vec_lsq_uop(Tag::TagVlre, true, 2, 8, 1, ch, 1u64 << 63, 0, 5);
    validate_vec_uop(u_wh64, true);
    assert_eq!(u_wh64.vec_mode, VEC_MODE_UNIT_STRIDE_WHOLE);
    assert_eq!((u_wh64.eew, u_wh64.ns_ls_elem, u_wh64.vl, u_wh64.vstart), (64, 2, 4, 0));

    // Whole-register load vl2re8.v (EEW=8) -> UNIT_STRIDE (VEC-1 avoids 8B straddle).
    let u_wh8 = build_vec_lsq_uop(Tag::TagVlre, true, 2, 1, 0, 2, 0, 0, 0);
    validate_vec_uop(u_wh8, true);
    assert_eq!(u_wh8.vec_mode, VEC_MODE_UNIT_STRIDE);
    assert_eq!((u_wh8.eew, u_wh8.ns_ls_elem, u_wh8.vl), (8, 16, 32));

    // Whole-register store vs2r.v -> UNIT_STRIDE eew=8, OPT-6 ns_ls_elem=2 (never UNIT_STRIDE_WHOLE).
    let u_ws = build_vec_lsq_uop(Tag::TagVsre, false, 2, 1, 1, 2, 0, 0, 0);
    validate_vec_uop(u_ws, false);
    assert_eq!(u_ws.vec_mode, VEC_MODE_UNIT_STRIDE);
    assert_eq!((u_ws.eew, u_ws.ns_ls_elem), (8, 2));

    // Mask load vlm.v: evl = ceil(17/8) = 3, UNIT_STRIDE eew=8.
    let u_lm = build_vec_lsq_uop(Tag::TagVlm, true, 1, 1, 0, 1, vt_e32_m2, 17, 0);
    validate_vec_uop(u_lm, true);
    assert_eq!((u_lm.vec_mode, u_lm.eew, u_lm.vl, u_lm.ns_ls_elem), (VEC_MODE_UNIT_STRIDE, 8, 3, 16));

    // Segment unit-stride fault-only-first vlseg3e32ff.v at LMUL=2 -> 3*2 = 6 uops.
    let (ill, n, ch, _) = vec_lsu_split_plan(Tag::TagVlsegff, 3, 4, vt_e32_m2);
    assert!(!ill && n == 6 && ch == 2);
    let u_seg = build_vec_lsq_uop(Tag::TagVlsegff, true, 3, 4, 5, ch, vt_e32_m2, 6, 0);
    validate_vec_uop(u_seg, true);
    assert_eq!(u_seg.vec_mode, VEC_MODE_SEGMENT);
    assert!(u_seg.fof);
    assert_eq!((u_seg.nf, u_seg.field_idx, u_seg.chunk_idx), (2, 2, 1));

    // Strided segment vlsseg2e32.v & ordered indexed segment vloxseg2ei16.v.
    let u_sseg = build_vec_lsq_uop(Tag::TagVlsseg, true, 2, 4, 3, 2, vt_e32_m2, 8, 0);
    validate_vec_uop(u_sseg, true);
    assert_eq!((u_sseg.vec_mode, u_sseg.nf, u_sseg.field_idx, u_sseg.chunk_idx), (VEC_MODE_SEGMENT_STRIDED, 1, 1, 1));

    let u_iseg = build_vec_lsq_uop(Tag::TagVloxseg, true, 2, 2, 2, 2, vt_e32_m2, 8, 0);
    validate_vec_uop(u_iseg, true);
    assert_eq!(u_iseg.vec_mode, VEC_MODE_SEGMENT_INDEXED);
    assert!(u_iseg.ordered);
    assert_eq!((u_iseg.eew, u_iseg.idx_eew, u_iseg.nf, u_iseg.field_idx, u_iseg.chunk_idx), (32, 16, 1, 1, 0));

    // Plain strided & unordered indexed.
    let u_str = build_vec_lsq_uop(Tag::TagVlsseg, true, 1, 4, 0, 2, vt_e32_m2, 8, 0);
    validate_vec_uop(u_str, true);
    assert_eq!(u_str.vec_mode, VEC_MODE_STRIDED);
    let u_idx = build_vec_lsq_uop(Tag::TagVluxseg, true, 1, 2, 0, 2, vt_e32_m2, 8, 0);
    validate_vec_uop(u_idx, true);
    assert_eq!((u_idx.vec_mode, u_idx.ordered, u_idx.idx_eew), (VEC_MODE_INDEXED, false, 16));

    // Block §2.1 reject (not clamp): nf=4 * LMUL=4 = 16 > 8 must be illegal.
    let vt_e32_m4: u64 = (2 << 3) | 2;
    let (ill_ovf, _, _, _) = vec_lsu_split_plan(Tag::TagVlseg, 4, 4, vt_e32_m4);
    assert!(ill_ovf, "segment uopNum > 8 must be rejected as illegal");
}


#[test]
fn finding1_decode_carries_line_ref_and_from_trace_to_rename() {
    use nova::cl::types::ICacheLineRef;
    let mut h = Harness::new(32, None);
    let fi = h.fetch_in.clone();
    let lref = ICacheLineRef { valid: true, set: 2, way: 1, gen: 7 };
    let mut freq = FetchToDecodeReq::<4, 1>::default();
    freq.size = 1;
    freq.valid[0] = true;
    freq.insts[0] = mk_fd(1, 0x1000, 0x0051_0093);
    freq.insts[0].line_ref = lref;
    freq.insts[0].from_trace = true;
    h.sim.tick_with(|| fi.call(freq));
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.ren.borrow().len, 1);
    let inst = h.ren.borrow().items[0].insts[0];
    assert_eq!(inst.line_ref, lref, "decode must carry the fetch line_ref to rename");
    assert!(inst.from_trace, "decode must carry from_trace to rename");
}

#[test]
fn test_hlvx_load_execute_classification() {
    use nova::cl::decode::pure::{convert_to_dr, extract_force_virt, extract_load_execute};
    // HLVX.HU and HLVX.WU carry the execute marker; the
    // HLV and HSV forms of the same sizes do not.
    assert!(extract_load_execute(0x6430_4573), "HLVX.HU");
    assert!(extract_load_execute(0x6832_c573), "HLVX.WU");
    assert!(!extract_load_execute(0x6412_c573), "HLV.HU");
    assert!(!extract_load_execute(0x6612_c073), "HSV.H");
    assert!(!extract_load_execute(0x6a12_c073), "HSV.W");
    for mach in [0x6430_4573u32, 0x6832_c573, 0x6412_c573, 0x6612_c073] {
        assert!(extract_force_virt(mach), "force-virtualized {mach:#x}");
    }
    // The class rides the decode-to-rename record.
    let mut inst = DYN_INST_FD_EMPTY;
    inst.load_execute = true;
    inst.force_virt = true;
    let dr = convert_to_dr(&inst);
    assert!(dr.load_execute && dr.force_virt);
}
