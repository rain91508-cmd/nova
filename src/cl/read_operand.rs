//! ReadOperandCL & ReadOperandMemCL: Phase A operand read, CSR/trigger
//! stamping, vector/mem dialect operand packing, direct-complete short-circuit,
//! and STA/STD/LDA handoff, converted from `read_operand_{base,int,float,branch,mem,vector}_cl.py`.
//!
//! Architecture:
//! - 1-tick buffered `from_iq` -> `#[commit]` -> `state_fromiq` -> `up_process`
//!   (`#[once]`). `pending_fromiq_clear` (`vis = bypass`) lets `from_iq.rdy()`
//!   accept a new request in the same cycle `up_process` consumes `state_fromiq`
//!   (preserving 1-tick back-to-back throughput).
//! - `ic_squash` (`vis = bypass`) buffers `(tid, boundary_pos)` into
//!   `pending_squash`; `up_process` sees same-cycle squashes on `state_fromiq`
//!   and `#[commit]` applies them to any newly committed `pending_fromiq`.
//! - Source reads query `bypass_query` before `fflags_read` (for
//!   `REG_CLASS_FFLAGS`) or `rf_read` (ADR 0033 §10, D9).
//! - `ReadOperandCL<CLUSTER>` serves Int, Float, Branch, and Vector clusters;
//!   `ReadOperandMemCL` adds the `execute_store_data` caller port for STD
//!   routing to the LSQ and the V-3b/V-5e vec-LSU 10-lane operand pack.
//! - DEV-S5b: `ReadOperandMemCL` is multi-lane, one pending slot per
//!   MemIQ operand-read port lane (`MEM_LANES`: 3 scalar load, 2 scalar
//!   STA, vector load, vector store, scalar STD data), each lane with
//!   its own RF read port and bypass query caller; CSR/trigger reads
//!   are broadcast state reads shared by the lanes. Squash applies per
//!   lane slot; `ro_inst_issued` / `direct_complete` /
//!   `completion_done` accounting fires per lane.
//! - DEV-S5c: per-lane valid/ready. A lane slot whose downstream
//!   (FUPool mem lane / STD queue) is not ready holds its valid
//!   with no side-effect accounting; squash kills the held valid
//!   and releases the lane. Lane skid occupancy (this slot plus
//!   the LSQ adapter unsent-pending query) drives MemIQ's
//!   registered `set_lane_ready` flop (H4: no combinational ready
//!   chain into age select).

use crate::cl::csr_file::MISCREG_PRV_KEY;
use crate::cl::mem_iq::MEM_LANES;
use crate::cl::params::{
    CLUSTER_BRANCH, CLUSTER_FLOAT, CLUSTER_INT, CLUSTER_VECTOR, MAX_DEST_REGS, MAX_SRC_REGS,
};
use crate::cl::types::{
    FUCompleteBundle, FUOperandReq, IQIssueReq, InstCategory, InstSpecialClass, MemUopType,
    PhysRegId, ROSquashReq, TriggerData, INST_TRIGGER_SLOTS, IQ_ISSUE_REQ_EMPTY, NO_NEED_FU,
    REG_CLASS_FFLAGS, REG_CLASS_VEC,
};
use ratchet::{cl_component, cl_impl, Caller, Pending, PendingBatch};

pub const RO_SQUASH_CAP: usize = 8;

/// Convenience aliases matching the PyMTL3 cluster class names.
pub type ReadOperandIntCL = ReadOperandCL<CLUSTER_INT>;
pub type ReadOperandFloatCL = ReadOperandCL<CLUSTER_FLOAT>;
pub type ReadOperandBranchCL = ReadOperandCL<CLUSTER_BRANCH>;
pub type ReadOperandVectorCL = ReadOperandCL<CLUSTER_VECTOR>;

#[ratchet::cl_pure]
pub mod pure {
    use crate::cl::params::{MAX_DEST_REGS, MAX_SRC_REGS};
    use crate::cl::types::{
        FUCompleteBundle, FaultInfo, InstCategory, InstSnapshot, InstSpecialClass, ROSquashReq,
        WBInfo, FAULT_NONE, FU_COMPLETE_EMPTY, FU_OPERAND_LANES, REG_CLASS_INT, REG_CLASS_VEC,
        WB_INFO_EMPTY,
    };

    pub const MASK64: u128 = 0xFFFF_FFFF_FFFF_FFFF;

    pub fn lo64(v: u128) -> u128 {
        v & MASK64
    }

    pub fn hi64(v: u128) -> u128 {
        (v >> 64) & MASK64
    }

    /// True if any squash in `sq` matches `(tid, alloc_no > boundary_pos)` (P7).
    pub fn matches_squash(tid: usize, alloc_no: i64, sq: &[ROSquashReq]) -> bool {
        let mut i = 0;
        while i < sq.len() {
            if sq[i].tid == tid && alloc_no > sq[i].boundary_pos {
                return true;
            }
            i += 1;
        }
        false
    }

    /// True if `inst` is a CSR op targeting fflags/frm/fcsr (0x001..0x003, D9).
    pub fn csr_num_from_inst(inst: &InstSnapshot) -> u32 {
        (inst.mach_inst >> 20) & 0xFFF
    }

    pub fn is_fcsr_family(csr_num: u32) -> bool {
        csr_num == 0x001 || csr_num == 0x002 || csr_num == 0x003
    }

    /// Decode CSR write-valid from RISC-V encoding (CSRRS/C/I with rs1/uimm==0 are read-only).
    pub fn decode_csr_write_valid(mach_inst: u32) -> bool {
        if mach_inst == 0 {
            return true;
        }
        let funct3 = (mach_inst >> 12) & 0x7;
        if funct3 == 0b010 || funct3 == 0b011 || funct3 == 0b110 || funct3 == 0b111 {
            ((mach_inst >> 15) & 0x1F) != 0
        } else {
            true
        }
    }

    /// Build `WBInfo` from `InstSnapshot` (ADR 0025 + ADR 0033 §10).
    pub fn build_wbinfo(inst: &InstSnapshot) -> WBInfo<MAX_DEST_REGS> {
        let mut wb = WB_INFO_EMPTY;
        let num_dest = if inst.num_dest_regs > MAX_DEST_REGS {
            MAX_DEST_REGS
        } else {
            inst.num_dest_regs
        };
        let mut d = 0;
        while d < num_dest {
            wb.dest_phys_reg[d] = inst.phys_dest_reg[d].flat_index;
            d += 1;
        }
        wb.csr_num = inst.csr_num;
        wb.csr_write_valid = inst.csr_write_valid;
        wb.flags = inst.flags;
        if inst.category == InstCategory::Csr {
            if wb.csr_num == 0 && inst.mach_inst != 0 {
                wb.csr_num = csr_num_from_inst(inst);
            }
            wb.csr_write_valid = decode_csr_write_valid(inst.mach_inst);
        }
        wb.cluster_id = inst.cluster_id;
        wb.iq_local_id = inst.iq_local_id;
        wb
    }

    /// Build `FUCompleteBundle` for `direct_complete` short-circuit (NoNeedFU / pre-exec fault / !predicate).
    pub fn build_direct_complete_bundle(
        inst: &InstSnapshot,
        rob_idx: usize,
        wbinfo: WBInfo<MAX_DEST_REGS>,
        sre_id: Option<usize>,
    ) -> FUCompleteBundle<MAX_DEST_REGS> {
        let mut b = FU_COMPLETE_EMPTY;
        b.valid = true;
        b.seqnum = inst.seqnum;
        b.tid = inst.tid;
        b.rob_idx = rob_idx;
        b.rob_gen = inst.rob_gen;
        b.alloc_no = if inst.alloc_no < 0 {
            0
        } else {
            inst.alloc_no as u64
        };
        b.sre_id = sre_id;
        b.dest_count = inst.num_dest_regs;
        b.wbinfo = wbinfo;
        if inst.fault != 0 {
            b.fault_detect = true;
            b.fault_type = inst.fault;
            b.fault_info = FaultInfo {
                fault_valid: true,
                fault_code: inst.fault,
                fault_addr: if inst.fault_addr != 0 {
                    inst.fault_addr
                } else {
                    inst.pc
                },
                fault_addr2: inst.fault_addr2,
                fault_inst: inst.fault_inst,
            };
        } else {
            b.fault_detect = false;
            b.fault_type = 0;
            b.fault_info = FAULT_NONE;
        }
        b
    }

    /// Vector `VEC_ALU_VV` per-source slot assignment (V-2.5b + V-4c FP pack arms).
    /// Returns `(ok, slots)` where each slot is:
    ///   -2 = FMA .vf scalar diverted to lane 8
    ///   -1 = scalar overlay at lane 0
    ///    0 = vec_src_0 (lanes 0..1)
    ///    1 = vec_src_1 (lanes 2..3)
    ///    2 = vec_src_2 (lanes 6..7)
    pub fn vec_vv_layout(inst: &InstSnapshot) -> (bool, [i8; MAX_SRC_REGS]) {
        let n = inst.num_src_regs;
        let mut out = [0i8; MAX_SRC_REGS];
        if n > MAX_SRC_REGS {
            return (false, out);
        }
        let mut n_vec = 0usize;
        let mut n_int = 0usize;
        let mut i = 0;
        while i < n {
            let c = inst.phys_src_reg[i].reg_class;
            if c != REG_CLASS_INT
                && c != crate::cl::types::REG_CLASS_FLOAT
                && c != REG_CLASS_VEC
                && c != crate::cl::types::REG_CLASS_FFLAGS
            {
                return (false, out);
            }
            if c == REG_CLASS_VEC {
                n_vec += 1;
            } else if c == REG_CLASS_INT || c == crate::cl::types::REG_CLASS_FLOAT {
                n_int += 1;
            }
            i += 1;
        }
        if n_int > 1 || n_vec > 3 {
            return (false, out);
        }

        // V-4c FP pack arms.
        if inst.special_class == InstSpecialClass::VecWmaccVV {
            if n == 3
                && inst.phys_src_reg[0].reg_class == REG_CLASS_VEC
                && inst.phys_src_reg[1].reg_class == REG_CLASS_VEC
                && inst.phys_src_reg[2].reg_class == REG_CLASS_VEC
            {
                out[0] = 2;
                out[1] = 0;
                out[2] = 1;
                return (true, out);
            }
            return (false, out);
        }
        if inst.special_class == InstSpecialClass::VecWmaccVF {
            if n == 3
                && inst.phys_src_reg[0].reg_class == REG_CLASS_VEC
                && inst.phys_src_reg[1].reg_class == REG_CLASS_INT
                && inst.phys_src_reg[2].reg_class == REG_CLASS_VEC
            {
                out[0] = 2;
                out[1] = -1;
                out[2] = 1;
                return (true, out);
            }
            return (false, out);
        }
        if inst.special_class == InstSpecialClass::VecFmaVF {
            if n == 4
                && inst.phys_src_reg[0].reg_class == REG_CLASS_VEC
                && inst.phys_src_reg[1].reg_class == REG_CLASS_INT
                && inst.phys_src_reg[2].reg_class == REG_CLASS_VEC
                && inst.phys_src_reg[3].reg_class == REG_CLASS_VEC
            {
                out[0] = 0;
                out[1] = -2;
                out[2] = 1;
                out[3] = 2;
                return (true, out);
            }
            return (false, out);
        }

        let vec_slots: [i8; 3] = if n_int == 1 {
            let c0 = inst.phys_src_reg[0].reg_class;
            if (c0 != REG_CLASS_INT && c0 != crate::cl::types::REG_CLASS_FLOAT) || n_vec > 2 {
                return (false, out);
            }
            [1, 2, 2]
        } else if n_vec >= 2 {
            [0, 1, 2]
        } else if inst.special_class == InstSpecialClass::VmvVV {
            [0, 0, 0]
        } else {
            [1, 1, 1]
        };

        let mut vi = 0usize;
        let mut k = 0;
        while k < n {
            let ck = inst.phys_src_reg[k].reg_class;
            if ck == REG_CLASS_INT || ck == crate::cl::types::REG_CLASS_FLOAT {
                out[k] = -1;
            } else if ck == crate::cl::types::REG_CLASS_FFLAGS {
                out[k] = -2;
            } else {
                out[k] = vec_slots[vi];
                vi += 1;
            }
            k += 1;
        }
        (true, out)
    }

    /// Pack `VEC_ALU_VV` into 11 dialect lanes `[0..11]`.
    pub fn pack_vec_vv(
        layout: [i8; MAX_SRC_REGS],
        operands: [u128; MAX_SRC_REGS],
        num_src: usize,
        v0: u128,
        old_vd: u128,
    ) -> ([u128; FU_OPERAND_LANES], usize) {
        let mut lanes = [0u128; FU_OPERAND_LANES];
        lanes[4] = lo64(v0);
        lanes[5] = hi64(v0);
        let mut i = 0;
        while i < num_src {
            let slot = layout[i];
            let val = operands[i];
            if slot == -2 {
                lanes[8] = val;
            } else if slot < 0 {
                lanes[0] = val;
            } else {
                let base = if slot == 0 {
                    0usize
                } else if slot == 1 {
                    2usize
                } else {
                    6usize
                };
                lanes[base] = lo64(val);
                lanes[base + 1] = hi64(val);
            }
            i += 1;
        }
        lanes[9] = lo64(old_vd);
        lanes[10] = hi64(old_vd);
        (lanes, 11)
    }

    /// Pack `VEC_EXTRACT_TO_SCALAR` into 4 dialect lanes: `[src lo/hi, v0 lo/hi]`.
    pub fn pack_vec_extract(src0: u128, v0: u128) -> ([u128; FU_OPERAND_LANES], usize) {
        let mut lanes = [0u128; FU_OPERAND_LANES];
        lanes[0] = lo64(src0);
        lanes[1] = hi64(src0);
        lanes[2] = lo64(v0);
        lanes[3] = hi64(v0);
        (lanes, 4)
    }

    /// Vec-LSU role codes: 1=base, 2=stride, 3=idx, 4=data.
    pub fn vec_lsu_layout(inst: &InstSnapshot) -> (bool, [u8; MAX_SRC_REGS]) {
        let n = inst.num_src_regs;
        let mut roles = [0u8; MAX_SRC_REGS];
        let c0 = inst.phys_src_reg[0].reg_class;
        let c1 = inst.phys_src_reg[1].reg_class;
        let c2 = inst.phys_src_reg[2].reg_class;
        if inst.category == InstCategory::VecLsuUnitStrideLoad {
            if n == 1 && c0 == REG_CLASS_INT {
                roles[0] = 1;
                return (true, roles);
            }
            if n == 2 && c0 == REG_CLASS_INT && c1 == REG_CLASS_INT {
                roles[0] = 1;
                roles[1] = 2;
                return (true, roles);
            }
            if n == 2 && c0 == REG_CLASS_INT && c1 == REG_CLASS_VEC {
                roles[0] = 1;
                roles[1] = 3;
                return (true, roles);
            }
            return (false, roles);
        }
        if inst.category == InstCategory::VecLsuUnitStrideStore {
            if n == 2 && c0 == REG_CLASS_INT && c1 == REG_CLASS_VEC {
                roles[0] = 1;
                roles[1] = 4;
                return (true, roles);
            }
            if n == 3 && c0 == REG_CLASS_INT && c1 == REG_CLASS_INT && c2 == REG_CLASS_VEC {
                roles[0] = 1;
                roles[1] = 2;
                roles[2] = 4;
                return (true, roles);
            }
            if n == 3 && c0 == REG_CLASS_INT && c1 == REG_CLASS_VEC && c2 == REG_CLASS_VEC {
                roles[0] = 1;
                roles[1] = 3;
                roles[2] = 4;
                return (true, roles);
            }
            return (false, roles);
        }
        (false, roles)
    }

    /// Pack vec-LSU sources into 10 dialect lanes (V-3b / V-5b / V-5e):
    /// [base, stride, idx lo/hi or data lo/hi, old_vd lo/hi or idx
    /// lo/hi, v0 mask lo/hi]; `num_operands` is 10, matching the
    /// FUPool vec load/store mask read at lanes 8..9.
    pub fn pack_vec_lsu(
        is_store: bool,
        roles: [u8; MAX_SRC_REGS],
        operands: [u128; MAX_SRC_REGS],
        num_src: usize,
        old_vd: u128,
        v0: u128,
    ) -> ([u128; FU_OPERAND_LANES], usize) {
        let mut lanes = [0u128; FU_OPERAND_LANES];
        let mut i = 0;
        while i < num_src {
            let r = roles[i];
            let val = operands[i];
            if r == 1 {
                lanes[0] = val;
            } else if r == 2 {
                lanes[1] = val;
            } else if r == 3 {
                if is_store {
                    lanes[6] = lo64(val);
                    lanes[7] = hi64(val);
                } else {
                    lanes[2] = lo64(val);
                    lanes[3] = hi64(val);
                }
            } else if r == 4 {
                lanes[4] = lo64(val);
                lanes[5] = hi64(val);
            }
            i += 1;
        }
        if !is_store {
            lanes[6] = lo64(old_vd);
            lanes[7] = hi64(old_vd);
        }
        lanes[8] = lo64(v0);
        lanes[9] = hi64(v0);
        (lanes, 10)
    }

    /// Copy unpacked source operands into `FUOperandReq.operands_data`.
    pub fn copy_unpacked(
        operands: [u128; MAX_SRC_REGS],
        num_src: usize,
    ) -> ([u128; FU_OPERAND_LANES], usize) {
        let mut lanes = [0u128; FU_OPERAND_LANES];
        let n = if num_src > MAX_SRC_REGS {
            MAX_SRC_REGS
        } else {
            num_src
        };
        let mut i = 0;
        while i < n {
            lanes[i] = operands[i];
            i += 1;
        }
        (lanes, n)
    }
}

/// Non-memory cluster ReadOperand (`CLUSTER_INT`, `CLUSTER_FLOAT`,
/// `CLUSTER_BRANCH`, `CLUSTER_VECTOR`).
#[cl_component]
pub struct ReadOperandCL<const CLUSTER: usize = CLUSTER_INT> {
    #[state(default = false)]
    pub state_fromiq_valid: bool,
    #[state(default = IQ_ISSUE_REQ_EMPTY)]
    pub state_fromiq: IQIssueReq,

    #[pending]
    pending_fromiq: Pending<IQIssueReq>,
    #[pending(vis = bypass)]
    pending_fromiq_clear: Pending<()>,
    #[pending(vis = bypass)]
    pending_squash: PendingBatch<ROSquashReq, RO_SQUASH_CAP>,

    // Caller ports wired by IEWCL (or testbench).
    #[caller]
    pub rf_read: Caller<PhysRegId, u128>,
    #[caller]
    pub bypass_query: Caller<usize, (bool, u128)>,
    #[caller]
    pub fflags_read: Caller<usize, u8>,
    #[caller]
    pub csr_read: Caller<(usize, u32), u64>,
    #[caller]
    pub read_triggers: Caller<usize, [TriggerData; INST_TRIGGER_SLOTS]>,
    #[caller]
    pub fu_operand: Caller<FUOperandReq, ()>,
    #[caller]
    pub ro_inst_issued: Caller<usize, ()>,
    #[caller]
    pub direct_complete: Caller<FUCompleteBundle<MAX_DEST_REGS>, ()>,
    #[caller]
    pub completion_done: Caller<(usize, usize), ()>,
}

impl<const CLUSTER: usize> ReadOperandCL<CLUSTER> {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl<const CLUSTER: usize> ReadOperandCL<CLUSTER> {
    #[callee(rdy = !self.pending_fromiq.valid() && (!self.state_fromiq_valid || self.pending_fromiq_clear.valid()))]
    pub fn from_iq(&mut self, req: IQIssueReq) {
        self.pending_fromiq.set(req);
    }

    #[callee(vis = bypass)]
    pub fn ic_squash(&mut self, req: ROSquashReq) {
        self.pending_squash.push(req);
    }

    #[once]
    pub fn up_process(&mut self) {
        if !self.state_fromiq_valid {
            return;
        }
        let req = self.state_fromiq;
        let mut inst = req.inst;
        let squashed = req.squashed
            || pure::matches_squash(inst.tid, inst.alloc_no, self.pending_squash.as_slice());

        // 1. Read source operands: bypass_query -> fflags_read / rf_read (ADR 0033 §10, D9).
        let num_src = if inst.num_src_regs > MAX_SRC_REGS {
            MAX_SRC_REGS
        } else {
            inst.num_src_regs
        };
        let mut operands = [0u128; MAX_SRC_REGS];
        let mut s_idx = 0;
        while s_idx < num_src {
            let src_reg = inst.phys_src_reg[s_idx];
            let (hit, bdata) = self.bypass_query.call(src_reg.flat_index);
            if hit {
                operands[s_idx] = bdata;
            } else if src_reg.reg_class == REG_CLASS_FFLAGS {
                operands[s_idx] = self.fflags_read.call(src_reg.flat_index) as u128;
            } else {
                operands[s_idx] = self.rf_read.call(src_reg);
            }
            s_idx += 1;
        }

        // 2. Stamp priv_mode + mstatus/medeleg/mtvec/stvec + trigger snapshot on every inst.
        let tid = inst.tid;
        inst.priv_mode = self.csr_read.call((tid, MISCREG_PRV_KEY)) as u8;
        let mstatus_all = self.csr_read.call((tid, 0x300));
        inst.mstatus_pre = mstatus_all;
        inst.medeleg_pre = self.csr_read.call((tid, 0x302));
        inst.mtvec_pre = self.csr_read.call((tid, 0x305));
        inst.stvec_pre = self.csr_read.call((tid, 0x105));
        inst.trigger_snapshot = self.read_triggers.call(tid);

        // 3. Category-specific CSR stamps.
        if inst.category == InstCategory::SystemPriv {
            inst.mepc = self.csr_read.call((tid, 0x341));
            inst.sepc = self.csr_read.call((tid, 0x141));
            inst.mstatus_tvm = ((mstatus_all >> 20) & 0x1) as u8;
            inst.mstatus_tsr = ((mstatus_all >> 22) & 0x1) as u8;
            if inst.special_class == InstSpecialClass::Mret {
                inst.misa_c = ((self.csr_read.call((tid, 0x301)) >> 2) & 0x1) as u8;
            }
        }
        if inst.category == InstCategory::Csr {
            let csr_num = pure::csr_num_from_inst(&inst);
            if pure::is_fcsr_family(csr_num) {
                if num_src > 0 {
                    inst.csr_val = operands[num_src - 1] as u64;
                } else {
                    inst.csr_val = 0;
                }
            } else {
                inst.csr_val = self.csr_read.call((tid, csr_num));
                if csr_num == 0x009 || csr_num == 0x00A || csr_num == 0x00F {
                    inst.old_vcsr = (self.csr_read.call((tid, 0x00F)) & 0x7) as u8;
                }
            }
            inst.mstatus_tvm = ((mstatus_all >> 20) & 0x1) as u8;
            inst.mstatus_tsr = ((mstatus_all >> 22) & 0x1) as u8;
            inst.mstatus_fs = ((mstatus_all >> 13) & 0x3) as u8;
        }
        if inst.special_class == InstSpecialClass::CmJt
            || inst.special_class == InstSpecialClass::CmJalt
        {
            inst.jvt = self.csr_read.call((tid, 0x017));
        }
        if inst.category == InstCategory::VecAluVv
            || inst.category == InstCategory::VecExtractToScalar
            || inst.category == InstCategory::SystemVsetvl
            || inst.category == InstCategory::VecLsuUnitStrideLoad
            || inst.category == InstCategory::VecLsuUnitStrideStore
        {
            inst.old_vl = self.csr_read.call((tid, 0xC20));
            inst.old_vtype = self.csr_read.call((tid, 0xC21));
            inst.old_vcsr = (self.csr_read.call((tid, 0x00F)) & 0x7) as u8;
        }
        if inst.is_floating {
            inst.mstatus_fs = ((mstatus_all >> 13) & 0x3) as u8;
        }
        if inst.category == InstCategory::FpuFloatToInt {
            inst.fp_raw_read = inst.special_class == InstSpecialClass::FmvX;
        }
        if inst.is_control {
            inst.misa_c = ((self.csr_read.call((tid, 0x301)) >> 2) & 0x1) as u8;
        }

        // 4. Build WBInfo and notify WriteBack.
        let wbinfo = pure::build_wbinfo(&inst);
        self.ro_inst_issued.call(tid);

        // 5. Short-circuit: NoNeedFU / pre-exec fault / predicate-false.
        if req.fu_idx == NO_NEED_FU || inst.fault != 0 || !inst.predicate {
            let bundle = pure::build_direct_complete_bundle(&inst, req.rob_idx, wbinfo, req.sre_id);
            self.direct_complete.call(bundle);
            self.completion_done
                .call((wbinfo.cluster_id, wbinfo.iq_local_id));
            self.pending_fromiq_clear.set(());
            return;
        }

        // 6. Operand packing (Vector cluster V-2.5b / V-4c / V-5b / V-5c).
        let (packed_lanes, num_lanes) = if CLUSTER == CLUSTER_VECTOR {
            if inst.category == InstCategory::VecExtractToScalar {
                assert!(
                    inst.phys_mask_reg.reg_class == REG_CLASS_VEC,
                    "ReadOperandVectorCL pack: VEC_EXTRACT_TO_SCALAR without stamped phys_mask_reg"
                );
                let (mhit, mdata) = self.bypass_query.call(inst.phys_mask_reg.flat_index);
                let v0 = if mhit {
                    mdata
                } else {
                    self.rf_read.call(inst.phys_mask_reg)
                };
                let src0 = if num_src > 0 { operands[0] } else { 0 };
                pure::pack_vec_extract(src0, v0)
            } else if inst.category == InstCategory::VecAluVv {
                let (ok, layout) = pure::vec_vv_layout(&inst);
                if ok {
                    assert!(
                        inst.phys_mask_reg.reg_class == REG_CLASS_VEC,
                        "ReadOperandVectorCL pack: VEC_ALU_VV without stamped phys_mask_reg"
                    );
                    let (mhit, mdata) = self.bypass_query.call(inst.phys_mask_reg.flat_index);
                    let v0 = if mhit {
                        mdata
                    } else {
                        self.rf_read.call(inst.phys_mask_reg)
                    };
                    assert!(
                        inst.phys_old_dest_reg.reg_class == REG_CLASS_VEC,
                        "ReadOperandVectorCL pack: VEC_ALU_VV without stamped phys_old_dest_reg"
                    );
                    let (ohit, odata) = self.bypass_query.call(inst.phys_old_dest_reg.flat_index);
                    let old_vd = if ohit {
                        odata
                    } else {
                        self.rf_read.call(inst.phys_old_dest_reg)
                    };
                    pure::pack_vec_vv(layout, operands, num_src, v0, old_vd)
                } else {
                    pure::copy_unpacked(operands, num_src)
                }
            } else {
                pure::copy_unpacked(operands, num_src)
            }
        } else {
            pure::copy_unpacked(operands, num_src)
        };

        // 7. Handoff to FUPool.
        self.fu_operand.call(FUOperandReq {
            valid: true,
            inst,
            operands_data: packed_lanes,
            num_operands: num_lanes,
            seqnum: inst.seqnum,
            dest_count: inst.num_dest_regs,
            fu_idx: req.fu_idx,
            squashed,
            uop_type: req.uop_type,
            lq_idx: req.lq_idx,
            sq_idx: req.sq_idx,
            mb_index: req.mb_index,
            fs_idx: req.fs_idx,
            rob_idx: req.rob_idx,
            rob_gen: req.rob_gen,
            alloc_no: req.alloc_no,
            sre_id: req.sre_id,
            wbinfo,
        });
        self.pending_fromiq_clear.set(());
    }

    #[commit]
    pub fn commit(&mut self) {
        let mut sq_buf = [ROSquashReq {
            tid: 0,
            boundary_pos: 0,
        }; RO_SQUASH_CAP];
        let mut sq_len = 0usize;
        for sq in self.pending_squash.drain() {
            sq_buf[sq_len] = sq;
            sq_len += 1;
        }

        if self.pending_fromiq_clear.try_consume().is_some() {
            self.state_fromiq_valid = false;
            self.state_fromiq = IQ_ISSUE_REQ_EMPTY;
        }
        if let Some(mut req) = self.pending_fromiq.try_consume() {
            if pure::matches_squash(req.inst.tid, req.inst.alloc_no, &sq_buf[..sq_len]) {
                req.squashed = true;
            }
            self.state_fromiq = req;
            self.state_fromiq_valid = true;
        } else if self.state_fromiq_valid
            && pure::matches_squash(
                self.state_fromiq.inst.tid,
                self.state_fromiq.inst.alloc_no,
                &sq_buf[..sq_len],
            )
        {
            self.state_fromiq.squashed = true;
        }
    }
}

/// Memory cluster ReadOperand (DEV-S5b multi-lane): one pending
/// slot per MemIQ operand-read port lane (`MEM_LANES`), each lane
/// with its own RF read port and bypass query caller (RF read
/// ports and bypass comparators scale with lanes, H2). Scalar
/// lanes read GPR rs1/rs2 (load/STA/STD data); vector lanes read
/// base/stride scalar plus index/data/mask/old_vd VRF through the
/// existing 10-lane pack. Adds `execute_store_data` for STD
/// routing (ADR 0027). CSR/trigger reads are broadcast state
/// reads shared across lanes; squash, issued, direct-complete,
/// and completion accounting are per lane.
#[cl_component]
pub struct ReadOperandMemCL {
    #[state(default = [false; MEM_LANES])]
    pub state_fromiq_valid: [bool; MEM_LANES],
    #[state(default = [IQ_ISSUE_REQ_EMPTY; MEM_LANES])]
    pub state_fromiq: [IQIssueReq; MEM_LANES],

    #[pending]
    pending_fromiq: [Pending<IQIssueReq>; MEM_LANES],
    #[pending(vis = bypass)]
    pending_fromiq_clear: [Pending<()>; MEM_LANES],
    #[pending(vis = bypass)]
    pending_squash: PendingBatch<ROSquashReq, RO_SQUASH_CAP>,

    // Caller ports wired by IEWCL (or testbench). RF read and
    // bypass query are per lane; the rest are shared broadcast /
    // batch-accounting ports fired once per lane per cycle.
    #[caller]
    pub rf_read: [Caller<PhysRegId, u128>; MEM_LANES],
    #[caller]
    pub bypass_query: [Caller<usize, (bool, u128)>; MEM_LANES],
    #[caller]
    pub fflags_read: Caller<usize, u8>,
    #[caller]
    pub csr_read: Caller<(usize, u32), u64>,
    #[caller]
    pub read_triggers: Caller<usize, [TriggerData; INST_TRIGGER_SLOTS]>,
    /// DEV-S5c per-lane FU operand valid/ready (lane = AGU slot;
    /// STD lane never fires here, it routes to the LSQ below).
    #[caller]
    pub fu_operand: [Caller<FUOperandReq, ()>; MEM_LANES],
    #[caller]
    pub ro_inst_issued: Caller<usize, ()>,
    #[caller]
    pub direct_complete: Caller<FUCompleteBundle<MAX_DEST_REGS>, ()>,
    #[caller]
    pub completion_done: Caller<(usize, usize), ()>,
    /// LSQ `execute_store_data(sq_idx, data, tid)` for STD micro-ops.
    #[caller]
    pub execute_store_data: Caller<(usize, u64, usize), ()>,
    /// DEV-S5c: MemIQ registered lane-ready presentation
    /// (level semantics; gates select from the next cycle).
    #[caller]
    pub set_lane_ready: Caller<[bool; MEM_LANES], ()>,
    /// DEV-S5c: LSQ adapter per-lane skid occupancy query
    /// (unsent exec pending per lane class).
    #[caller]
    pub lsq_lane_ready: Caller<(), [bool; MEM_LANES]>,
}

impl ReadOperandMemCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl ReadOperandMemCL {
    #[callee(family, rdy = lane < MEM_LANES && !self.pending_fromiq[lane].valid() && (!self.state_fromiq_valid[lane] || self.pending_fromiq_clear[lane].valid()))]
    pub fn from_iq(&mut self, lane: usize, req: IQIssueReq) {
        if lane < MEM_LANES {
            self.pending_fromiq[lane].set(req);
        }
    }

    #[callee(vis = bypass)]
    pub fn ic_squash(&mut self, req: ROSquashReq) {
        self.pending_squash.push(req);
    }

    #[once]
    pub fn up_process(&mut self) {
        let mut lane = 0;
        while lane < MEM_LANES {
            if self.state_fromiq_valid[lane] {
                let req = self.state_fromiq[lane];
                let mut inst = req.inst;
                let squashed = req.squashed
                    || pure::matches_squash(inst.tid, inst.alloc_no, self.pending_squash.as_slice());

                // DEV-S5c valid/ready hold, decided before any
                // side-effect accounting: direct-complete lanes
                // always fire; STD waits the STD queue; other
                // lanes wait their FUPool mem lane. A held valid
                // keeps the slot and retries next cycle; squash
                // kills the held valid and releases the lane
                // (issued + completion accounting, except
                // dealloc-at-issue STA/STD).
                let direct = req.fu_idx == NO_NEED_FU || inst.fault != 0 || !inst.predicate;
                let downstream_ready = if direct || squashed {
                    true
                } else if req.uop_type == MemUopType::Std {
                    self.execute_store_data.rdy()
                } else {
                    self.fu_operand[lane].rdy()
                };
                if !downstream_ready {
                    lane += 1;
                    continue;
                }
                if squashed && !direct && req.uop_type != MemUopType::Std
                    && !self.fu_operand[lane].rdy()
                {
                    // Squash kill of a held valid whose lane is
                    // still blocked downstream: no FU handoff.
                    let wbinfo = pure::build_wbinfo(&inst);
                    self.ro_inst_issued.call(inst.tid);
                    if req.uop_type != MemUopType::Sta {
                        self.completion_done
                            .call((wbinfo.cluster_id, wbinfo.iq_local_id));
                    }
                    self.pending_fromiq_clear[lane].set(());
                    lane += 1;
                    continue;
                }

                // 1. Source reads on this lane RF read port / bypass
                //    comparators (bypass_query -> fflags_read / rf_read).
                let num_src = if inst.num_src_regs > MAX_SRC_REGS {
                    MAX_SRC_REGS
                } else {
                        inst.num_src_regs
                    };
                    let mut operands = [0u128; MAX_SRC_REGS];
                    let mut s_idx = 0;
                    while s_idx < num_src {
                        let src_reg = inst.phys_src_reg[s_idx];
                        let (hit, bdata) = self.bypass_query[lane].call(src_reg.flat_index);
                        if hit {
                            operands[s_idx] = bdata;
                        } else if src_reg.reg_class == REG_CLASS_FFLAGS {
                            operands[s_idx] = self.fflags_read.call(src_reg.flat_index) as u128;
                        } else {
                            operands[s_idx] = self.rf_read[lane].call(src_reg);
                        }
                        s_idx += 1;
                    }

                    // 2. CSR / trigger stamps (broadcast state reads).
                    let tid = inst.tid;
                    inst.priv_mode = self.csr_read.call((tid, MISCREG_PRV_KEY)) as u8;
                    let mstatus_all = self.csr_read.call((tid, 0x300));
                    inst.mstatus_pre = mstatus_all;
                    inst.medeleg_pre = self.csr_read.call((tid, 0x302));
                    inst.mtvec_pre = self.csr_read.call((tid, 0x305));
                    inst.stvec_pre = self.csr_read.call((tid, 0x105));
                    inst.trigger_snapshot = self.read_triggers.call(tid);

                    if inst.category == InstCategory::VecLsuUnitStrideLoad
                        || inst.category == InstCategory::VecLsuUnitStrideStore
                    {
                        inst.old_vl = self.csr_read.call((tid, 0xC20));
                        inst.old_vtype = self.csr_read.call((tid, 0xC21));
                    }
                    if inst.is_floating {
                        inst.mstatus_fs = ((mstatus_all >> 13) & 0x3) as u8;
                    }

                    // 3. Build WBInfo and notify WriteBack (per lane).
                    let wbinfo = pure::build_wbinfo(&inst);
                    self.ro_inst_issued.call(tid);

                    // 4. Direct-complete short-circuit (per lane accounting).
                    if req.fu_idx == NO_NEED_FU || inst.fault != 0 || !inst.predicate {
                        let bundle = pure::build_direct_complete_bundle(&inst, req.rob_idx, wbinfo, req.sre_id);
                        self.direct_complete.call(bundle);
                        self.completion_done
                            .call((wbinfo.cluster_id, wbinfo.iq_local_id));
                        self.pending_fromiq_clear[lane].set(());
                    } else {

                    // 5. V-3b / V-5e vec-LSU 10-lane operand pack (vector
                    //    lanes; scalar lanes copy unpacked rs1/rs2).
                    let is_vec_lsu = inst.category == InstCategory::VecLsuUnitStrideLoad
                        || inst.category == InstCategory::VecLsuUnitStrideStore;
                    let (packed_lanes, num_lanes) = if is_vec_lsu {
                        let (ok, roles) = pure::vec_lsu_layout(&inst);
                        assert!(
                            ok,
                            "ReadOperandMemCL pack: vec-LSU source shape outside served census"
                        );
                        let is_store = inst.category == InstCategory::VecLsuUnitStrideStore;
                        let old_vd = if !is_store {
                            assert!(
                                inst.phys_old_dest_reg.reg_class == REG_CLASS_VEC,
                                "ReadOperandMemCL pack: vec-LSU load without stamped phys_old_dest_reg"
                            );
                            let (ohit, odata) = self.bypass_query[lane].call(inst.phys_old_dest_reg.flat_index);
                            if ohit {
                                odata
                            } else {
                                self.rf_read[lane].call(inst.phys_old_dest_reg)
                            }
                        } else {
                            0
                        };
                        let v0 = if inst.phys_mask_reg.reg_class == REG_CLASS_VEC {
                            let (mhit, mdata) = self.bypass_query[lane].call(inst.phys_mask_reg.flat_index);
                            if mhit {
                                mdata
                            } else {
                                self.rf_read[lane].call(inst.phys_mask_reg)
                            }
                        } else {
                            0
                        };
                        pure::pack_vec_lsu(is_store, roles, operands, num_src, old_vd, v0)
                    } else {
                        pure::copy_unpacked(operands, num_src)
                    };

                    // 6. Routing override: STD -> LSQ execute_store_data; STA/LDA/NONE -> fu_operand.
                    if req.uop_type == MemUopType::Std {
                        if !squashed {
                            let sq_idx = match req.sq_idx {
                                Some(idx) => idx,
                                None => 0,
                            };
                            let data: u64 = if is_vec_lsu {
                                // V-3b shape (ii): operative low lane of VS3 at packed_lanes[4].
                                packed_lanes[4] as u64
                            } else if num_lanes > 0 {
                                packed_lanes[num_lanes - 1] as u64
                            } else {
                                0
                            };
                            self.execute_store_data.call((sq_idx, data, tid));
                        }
                    } else {
                        self.fu_operand[lane].call(FUOperandReq {
                            valid: true,
                            inst,
                            operands_data: packed_lanes,
                            num_operands: num_lanes,
                            seqnum: inst.seqnum,
                            dest_count: inst.num_dest_regs,
                            fu_idx: req.fu_idx,
                            squashed,
                            uop_type: req.uop_type,
                            lq_idx: req.lq_idx,
                            sq_idx: req.sq_idx,
                            mb_index: req.mb_index,
                            fs_idx: req.fs_idx,
                            rob_idx: req.rob_idx,
                            rob_gen: inst.rob_gen,
                            alloc_no: req.alloc_no,
                            sre_id: req.sre_id,
                            wbinfo,
                        });
                    }

                    self.pending_fromiq_clear[lane].set(());
                }
            }
            lane += 1;
        }

        // DEV-S5c lane-ready presentation to MemIQ's registered
        // flop: a lane is ready when this skid slot is empty or
        // clearing this cycle, and the LSQ adapter holds no
        // unsent exec pending for the lane class. Downstream
        // skids propagate holds back to this slot, so slot +
        // adapter occupancy is the per-lane skid occupancy.
        if self.set_lane_ready.rdy() {
            let lsq_ready = if self.lsq_lane_ready.rdy() {
                self.lsq_lane_ready.call(())
            } else {
                [true; MEM_LANES]
            };
            let mut ready = [true; MEM_LANES];
            let mut l = 0;
            while l < MEM_LANES {
                ready[l] = lsq_ready[l]
                    && (!self.state_fromiq_valid[l]
                        || self.pending_fromiq_clear[l].valid());
                l += 1;
            }
            self.set_lane_ready.call(ready);
        }
    }

    #[commit]
    pub fn commit(&mut self) {
        let mut sq_buf = [ROSquashReq {
            tid: 0,
            boundary_pos: 0,
        }; RO_SQUASH_CAP];
        let mut sq_len = 0usize;
        for sq in self.pending_squash.drain() {
            sq_buf[sq_len] = sq;
            sq_len += 1;
        }

        // Per-lane slot commit: squash marks only the lane slots
        // whose (tid, alloc_no) the boundary covers.
        let mut lane = 0;
        while lane < MEM_LANES {
            if self.pending_fromiq_clear[lane].try_consume().is_some() {
                self.state_fromiq_valid[lane] = false;
                self.state_fromiq[lane] = IQ_ISSUE_REQ_EMPTY;
            }
            if let Some(mut req) = self.pending_fromiq[lane].try_consume() {
                if pure::matches_squash(req.inst.tid, req.inst.alloc_no, &sq_buf[..sq_len]) {
                    req.squashed = true;
                }
                self.state_fromiq[lane] = req;
                self.state_fromiq_valid[lane] = true;
            } else if self.state_fromiq_valid[lane]
                && pure::matches_squash(
                    self.state_fromiq[lane].inst.tid,
                    self.state_fromiq[lane].inst.alloc_no,
                    &sq_buf[..sq_len],
                )
            {
                self.state_fromiq[lane].squashed = true;
            }
            lane += 1;
        }
    }
}
