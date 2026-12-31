//! DecodeCL: Decode stage (CL implementation), converted from `decode_cl.py`
//! (`Decode_Block_Spec.md`, ADR-0052 D16 step 2, D9 fflags injection, RV64E WS-1).
//!
//! Architecture & invariants:
//! - Per-thread preload buffer (PB) and decode-to-rename buffer (DR) ring queues.
//! - Per-thread FSM: `DECODE_RUNNING` (0), `DECODE_IDLE` (1), `DECODE_SQUASHING`
//!   (2, 1-cycle transient cleared on the next cycle).
//! - RISC-V encoding decode (`pure::populate_d_fields`):
//!   * Extracts opClass, source/dest architectural registers, `x0` dest drop,
//!     memory flags (`is_load`/`is_store`/`is_atomic`/`is_sc`/`force_virt`),
//!     D9 implicit `fflags` source+dest injection (flag-raising FP ops +
//!     `fcsr`/`fflags`/`frm` CSRs), `serialize_after` (`fence.i`, CSR ops,
//!     `sfence.vma`, `vsetvl`), branch flags + `BranchType`, and RV64E legality
//!     check (`index >= num_arch_int_regs` -> illegal-instruction fault + F1 tval).
//! - Early mispredict detection (Spec §3.3):
//!   * Case 1 (control miss): `pred_taken && !is_control` -> resteer to `pc+size`,
//!     `dec_bpu_squash=true`, `dec_bpu_branch_mispredict=false`.
//!   * Case 2 (direct branch/uncond resteer): `is_direct && (is_uncond || pred_taken)`
//!     with target mismatch or uncond not-predicted-taken -> resteer to
//!     `actual_target`, `dec_bpu_branch_mispredict=true`.
//!   * Commit-squash priority suppresses BPU correction on same-cycle commit squash.
//! - ADR-0052 D16 step 2 stream-continuity checker (`state_perf_continuity_squashes`):
//!   verifies consecutive non-faulting instructions satisfy `b.pc == expected_next(a)`.
//! - True-NOP elimination: drops arch-invisible x0-dest IntALU/Mult/Div ops
//!   (`dr_valid = false`).

use crate::cl::params::{MAX_THREADS, MAX_WIDTH, NUM_ARCH_INT_REGS};
use crate::cl::trace_cache::{DecodedTraceEntry, DecodedTraceLookupResp};
use crate::cl::types::{
    BranchType, DecodeBackwardCtrl, DecodeBPUCorrectionReq, DecodeDrainSelReq,
    DecodeRenamePopReq, DecodeRenamePopResp, DecodeSquashToFetchReq, DecodeToRenameReq,
    DynInstDecodeRename, DynInstFetchDecode, FetchToDecodeReq, DYN_INST_DR_EMPTY,
    OPCLASS_SIMD_ADD, OPCLASS_VECTOR_CONFIG,
    DYN_INST_FD_EMPTY,
};
use ratchet::{cl_component, cl_impl, probe, Caller, ClTrace, Pending, ProbeState, ProbeVal};

pub const DECODE_RUNNING: u8 = 0;
pub const DECODE_IDLE: u8 = 1;
pub const DECODE_SQUASHING: u8 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DecodeBranchFlags {
    pub is_branch: bool,
    pub is_cond_control: bool,
    pub is_uncond_control: bool,
    pub is_direct_control: bool,
    pub is_indirect_control: bool,
    pub is_call: bool,
    pub is_return: bool,
}

#[derive(Clone, Copy, Debug, ClTrace)]
struct DecodeStepDelta<const NT: usize, const PB_CAP: usize, const DR_CAP: usize> {
    next_status: [u8; NT],
    next_stalls_rename: [bool; NT],
    next_rr_ptr: usize,
    next_tid_sel: usize,
    next_tid_sel_valid: bool,
    next_cont_pc: [u64; NT],
    next_cont_size: [u8; NT],
    next_cont_pred_taken: [bool; NT],
    next_cont_pred_pc: [u64; NT],
    next_cont_valid: [bool; NT],
    add_continuity_squashes: u64,
    next_pb_data: [[DynInstFetchDecode; PB_CAP]; NT],
    next_pb_head: [usize; NT],
    next_pb_count: [usize; NT],
    next_dr_data: [[DynInstDecodeRename; DR_CAP]; NT],
    next_dr_head: [usize; NT],
    next_dr_count: [usize; NT],
    next_split_active: [bool; NT],
    next_split_inst: [DynInstFetchDecode; NT],
    next_split_uop_idx: [u8; NT],
    next_split_uop_count: [u8; NT],
    next_split_mode: [u8; NT],
    next_uop_seq_offset: [u64; NT],
}

#[ratchet::cl_pure]
pub mod pure {
    use super::DecodeBranchFlags;
    use crate::cl::csr_file::{FP_FCSR, FP_FFLAGS, FP_FRM};
    use crate::cl::lsq_v2::config::VLEN;
    use crate::cl::lsq_v2::types::{
        VecLsqUop, VEC_MODE_INDEXED, VEC_MODE_SEGMENT, VEC_MODE_SEGMENT_INDEXED,
        VEC_MODE_SEGMENT_STRIDED, VEC_MODE_STRIDED, VEC_MODE_UNIT_STRIDE,
        VEC_MODE_UNIT_STRIDE_WHOLE,
    };
    use crate::cl::params::{MAX_DEST_REGS, MAX_SRC_REGS};
    use crate::cl::types::{
        BranchType, DecodeRenamePopResp, DynInstDecodeRename, DynInstFetchDecode, RegId,
        CBO_CLEAN, CBO_FLUSH, CBO_INVAL, CBO_NONE, CBO_ZERO, DYN_INST_DR_EMPTY,
        FAULT_ILLEGAL_INSTRUCTION, OPCLASS_COND_BRANCH, OPCLASS_DIRECT_BRANCH, OPCLASS_FLOAT_ADD,
        OPCLASS_FLOAT_CMP, OPCLASS_FLOAT_CVT, OPCLASS_FLOAT_DIV, OPCLASS_FLOAT_MEM_READ,
        OPCLASS_FLOAT_MEM_WRITE, OPCLASS_FLOAT_MULT, OPCLASS_FLOAT_SQRT, OPCLASS_INT_ALU,
        OPCLASS_INT_DIV, OPCLASS_INT_MULT, OPCLASS_IPR_ACCESS, OPCLASS_MEM_READ, OPCLASS_MEM_WRITE,
        OPCLASS_NO_OP, OPCLASS_SIMD_ADD, OPCLASS_VECTOR_CONFIG, REG_CLASS_FFLAGS, REG_CLASS_FLOAT,
        REG_CLASS_INT, REG_CLASS_VEC, REG_ID_ZERO,
    };

    pub fn sign_extend(val: u64, width: u32) -> i64 {
        let shift = 64u32.wrapping_sub(width);
        ((val.wrapping_shl(shift)) as i64).wrapping_shr(shift)
    }

    /// Extract memory access size (bytes) from RISC-V 16/32-bit encoding.
    pub fn extract_mem_size(mach: u32) -> u8 {
        if (mach & 0x3) != 0x3 {
            let quad = mach & 0x3;
            if quad == 0 || quad == 2 {
                let cop = mach.wrapping_shr(13) & 0x7;
                if cop == 4 && quad == 0 {
                    let sub = mach.wrapping_shr(10) & 0x7;
                    return match sub {
                        0 | 2 => 1,
                        1 | 3 => 2,
                        _ => 0,
                    };
                }
                if cop == 2 || cop == 4 || cop == 6 {
                    return 4;
                }
                if cop == 1 || cop == 3 || cop == 5 || cop == 7 {
                    return 8;
                }
            }
            return 0;
        }
        let opcode = mach & 0x7F;
        if opcode == 0x03 || opcode == 0x23 || opcode == 0x07 || opcode == 0x27 || opcode == 0x2F {
            let funct3 = mach.wrapping_shr(12) & 0x7;
            return 1u8.wrapping_shl(funct3 & 0x3);
        }
        if opcode == 0x0F && (mach.wrapping_shr(12) & 0x7) == 0x2 {
            return 64;
        }
        if opcode == 0x73 && (mach.wrapping_shr(12) & 0x7) == 0x4 {
            let funct7 = mach.wrapping_shr(25) & 0x7F;
            return match funct7 {
                0x30 | 0x31 => 1,
                0x32 | 0x33 => 2,
                0x34 | 0x35 => 4,
                0x36 | 0x37 => 8,
                _ => 0,
            };
        }
        0
    }

    pub fn extract_cbo_type(mach: u32) -> u8 {
        if (mach & 0x3) != 0x3 {
            return CBO_NONE;
        }
        if (mach & 0x7F) == 0x0F && (mach.wrapping_shr(12) & 0x7) == 0x2 {
            let funct12 = mach.wrapping_shr(20) & 0xFFF;
            return match funct12 {
                0 => CBO_INVAL,
                1 => CBO_CLEAN,
                2 => CBO_FLUSH,
                4 => CBO_ZERO,
                _ => CBO_NONE,
            };
        }
        CBO_NONE
    }

    pub fn extract_is_signed(mach: u32) -> bool {
        if (mach & 0x3) != 0x3 {
            let quad = mach & 0x3;
            if quad == 0 || quad == 2 {
                let cop = mach.wrapping_shr(13) & 0x7;
                if cop == 4 && quad == 0 {
                    let sub = mach.wrapping_shr(10) & 0x7;
                    return sub == 1 && (mach.wrapping_shr(6) & 0x1) == 1;
                }
                return cop == 2 || cop == 3;
            }
            return false;
        }
        let opcode = mach & 0x7F;
        if opcode == 0x03 || opcode == 0x2F {
            return ((mach.wrapping_shr(12) & 0x7) & 0x4) == 0;
        }
        if opcode == 0x73 && (mach.wrapping_shr(12) & 0x7) == 0x4 {
            let funct7 = mach.wrapping_shr(25) & 0x7F;
            if funct7 == 0x30 || funct7 == 0x32 || funct7 == 0x34 || funct7 == 0x36 {
                return (mach.wrapping_shr(20) & 0x1) == 0;
            }
        }
        false
    }

    /// `(is_load, is_store, is_atomic, is_sc)` from RISC-V encoding.
    pub fn extract_mem_flags(mach: u32) -> (bool, bool, bool, bool) {
        if (mach & 0x3) != 0x3 {
            let quad = mach & 0x3;
            let cop = mach.wrapping_shr(13) & 0x7;
            if quad == 0 || quad == 2 {
                if cop == 4 && quad == 0 {
                    let sub = mach.wrapping_shr(10) & 0x7;
                    return (sub == 0 || sub == 1, sub == 2 || sub == 3, false, false);
                }
                if cop == 1 || cop == 2 || cop == 3 {
                    return (true, false, false, false);
                }
                if cop == 5 || cop == 6 || cop == 7 {
                    return (false, true, false, false);
                }
            }
            return (false, false, false, false);
        }
        let opcode = mach & 0x7F;
        if opcode == 0x03 || opcode == 0x07 {
            return (true, false, false, false);
        }
        if opcode == 0x23 || opcode == 0x27 {
            return (false, true, false, false);
        }
        if opcode == 0x2F {
            let funct5 = mach.wrapping_shr(27) & 0x1F;
            if funct5 == 0x2 {
                return (true, false, false, false);
            }
            if funct5 == 0x3 {
                return (false, true, false, true);
            }
            return (true, true, true, false);
        }
        (false, false, false, false)
    }

    pub fn extract_force_virt(mach: u32) -> bool {
        if (mach & 0x3) != 0x3 {
            return false;
        }
        let opcode = mach & 0x7F;
        let funct3 = mach.wrapping_shr(12) & 0x7;
        let funct7 = mach.wrapping_shr(25) & 0x7F;
        opcode == 0x73 && funct3 == 0x4 && funct7 >= 0x30 && funct7 <= 0x37
    }

    pub fn extract_jal_imm(mach: u32) -> i64 {
        let imm20 = (mach.wrapping_shr(31) & 1) as u64;
        let imm10_1 = (mach.wrapping_shr(21) & 0x3FF) as u64;
        let imm11 = (mach.wrapping_shr(20) & 1) as u64;
        let imm19_12 = (mach.wrapping_shr(12) & 0xFF) as u64;
        let imm = imm20.wrapping_shl(20)
            | imm19_12.wrapping_shl(12)
            | imm11.wrapping_shl(11)
            | imm10_1.wrapping_shl(1);
        sign_extend(imm, 21)
    }

    pub fn extract_branch_imm(mach: u32) -> i64 {
        let imm12 = (mach.wrapping_shr(31) & 1) as u64;
        let imm10_5 = (mach.wrapping_shr(25) & 0x3F) as u64;
        let imm4_1 = (mach.wrapping_shr(8) & 0xF) as u64;
        let imm11 = (mach.wrapping_shr(7) & 1) as u64;
        let imm = imm12.wrapping_shl(12)
            | imm11.wrapping_shl(11)
            | imm10_5.wrapping_shl(5)
            | imm4_1.wrapping_shl(1);
        sign_extend(imm, 13)
    }

    pub fn extract_c_j_imm(mach: u32) -> i64 {
        let imm11 = (mach.wrapping_shr(12) & 1) as u64;
        let imm4 = (mach.wrapping_shr(11) & 1) as u64;
        let imm9_8 = (mach.wrapping_shr(9) & 0x3) as u64;
        let imm10 = (mach.wrapping_shr(8) & 1) as u64;
        let imm6 = (mach.wrapping_shr(7) & 1) as u64;
        let imm7 = (mach.wrapping_shr(6) & 1) as u64;
        let imm3_1 = (mach.wrapping_shr(3) & 0x7) as u64;
        let imm5 = (mach.wrapping_shr(2) & 1) as u64;
        let imm = imm11.wrapping_shl(11)
            | imm4.wrapping_shl(4)
            | imm9_8.wrapping_shl(8)
            | imm10.wrapping_shl(10)
            | imm6.wrapping_shl(6)
            | imm7.wrapping_shl(7)
            | imm3_1.wrapping_shl(1)
            | imm5.wrapping_shl(5);
        sign_extend(imm, 12)
    }

    pub fn extract_c_bnez_imm(mach: u32) -> i64 {
        let imm8 = (mach.wrapping_shr(12) & 1) as u64;
        let imm4_3 = (mach.wrapping_shr(10) & 0x3) as u64;
        let imm7_6 = (mach.wrapping_shr(5) & 0x3) as u64;
        let imm2_1 = (mach.wrapping_shr(3) & 0x3) as u64;
        let imm5 = (mach.wrapping_shr(2) & 1) as u64;
        let imm = imm8.wrapping_shl(8)
            | imm7_6.wrapping_shl(6)
            | imm5.wrapping_shl(5)
            | imm4_3.wrapping_shl(3)
            | imm2_1.wrapping_shl(1);
        sign_extend(imm, 9)
    }

    pub fn is_fflags_raising_opclass(opc: u8) -> bool {
        opc == OPCLASS_FLOAT_ADD
            || opc == OPCLASS_FLOAT_CMP
            || opc == OPCLASS_FLOAT_CVT
            || opc == OPCLASS_FLOAT_MULT
            || opc == OPCLASS_FLOAT_DIV
            || opc == OPCLASS_FLOAT_SQRT
    }

    /// Populate Decode (D) fields of `DynInstFetchDecode` from its raw RISC-V encoding.
    pub fn populate_d_fields(
        mut inst: DynInstFetchDecode,
        num_arch_int_regs: usize,
    ) -> (DynInstFetchDecode, Option<DecodeBranchFlags>) {
        let mach = inst.static_opcode;
        if mach == 0 {
            return (inst, None);
        }

        let is_rvc = (mach & 0x3) != 0x3;
        let opcode = mach & 0x7F;
        let funct3 = mach.wrapping_shr(12) & 0x7;
        let funct7 = mach.wrapping_shr(25) & 0x7F;


        let mut flags = DecodeBranchFlags {
            is_branch: false,
            is_cond_control: false,
            is_uncond_control: false,
            is_direct_control: false,
            is_indirect_control: false,
            is_call: false,
            is_return: false,
        };

        let opc;
        let mut src_regs = [REG_ID_ZERO; MAX_SRC_REGS];
        let mut dest_regs = [REG_ID_ZERO; MAX_DEST_REGS];
        let mut num_srcs = 0usize;
        let mut num_dests = 0usize;

        let word = if is_rvc { mach & 0xFFFF } else { mach };
        let mut enables = crate::isa::pure::default_enables(1, true);
        enables.sew = 32;
        let dec = crate::isa::pure::decode_snapshot(word, 1, true, enables);
        if dec.status == crate::isa::pure::DecodeStatus::DecodeIllegal {
            opc = OPCLASS_NO_OP;
            if inst.fault == 0 {
                inst.fault = FAULT_ILLEGAL_INSTRUCTION;
                inst.fault_addr = word as u64;
            }
        } else if dec.status == crate::isa::pure::DecodeStatus::DecodeNonAdmitted {
            // Legal no-op / HINT encodings (e.g., C.NOP, HINTs).
            opc = OPCLASS_INT_ALU;
        } else {
            let d_rs1 = dec.rs1 as usize;
            let d_rs2 = dec.rs2 as usize;
            let d_rs3 = dec.rs3 as usize;
            let d_rd = dec.rd as usize;
            match dec.category {
                crate::isa::pure::Category::CatIntAluRi
                | crate::isa::pure::Category::CatIntAluCmMv => {
                    opc = OPCLASS_INT_ALU;
                    if dec.rs1 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs1 };
                        num_srcs += 1;
                    }
                    if dec.rd >= 0 {
                        dest_regs[0] = RegId { reg_class: REG_CLASS_INT, index: d_rd };
                        num_dests = 1;
                    }
                }
                crate::isa::pure::Category::CatLuiAuipc => {
                    opc = OPCLASS_INT_ALU;
                    if dec.rd >= 0 {
                        dest_regs[0] = RegId { reg_class: REG_CLASS_INT, index: d_rd };
                        num_dests = 1;
                    }
                }
                crate::isa::pure::Category::CatIntAluRr => {
                    opc = match dec.tag {
                        crate::isa::pure::Tag::TagMul
                        | crate::isa::pure::Tag::TagMulh
                        | crate::isa::pure::Tag::TagMulhsu
                        | crate::isa::pure::Tag::TagMulhu
                        | crate::isa::pure::Tag::TagMulw
                        | crate::isa::pure::Tag::TagCMul => OPCLASS_INT_MULT,
                        crate::isa::pure::Tag::TagDiv
                        | crate::isa::pure::Tag::TagDivu
                        | crate::isa::pure::Tag::TagDivw
                        | crate::isa::pure::Tag::TagDivuw
                        | crate::isa::pure::Tag::TagRem
                        | crate::isa::pure::Tag::TagRemu
                        | crate::isa::pure::Tag::TagRemw
                        | crate::isa::pure::Tag::TagRemuw => OPCLASS_INT_DIV,
                        _ => OPCLASS_INT_ALU,
                    };
                    if dec.rs1 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs1 };
                        num_srcs += 1;
                    }
                    if dec.rs2 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs2 };
                        num_srcs += 1;
                    }
                    if dec.rd >= 0 {
                        dest_regs[0] = RegId { reg_class: REG_CLASS_INT, index: d_rd };
                        num_dests = 1;
                    }
                }
                crate::isa::pure::Category::CatJumpCj => {
                    opc = OPCLASS_DIRECT_BRANCH;
                    flags.is_branch = true;
                    flags.is_uncond_control = true;
                    flags.is_direct_control = true;
                }
                crate::isa::pure::Category::CatJumpJal => {
                    opc = OPCLASS_DIRECT_BRANCH;
                    flags.is_branch = true;
                    flags.is_uncond_control = true;
                    flags.is_direct_control = true;
                    if dec.rd >= 0 {
                        flags.is_call = d_rd == 1 || d_rd == 5;
                        dest_regs[0] = RegId { reg_class: REG_CLASS_INT, index: d_rd };
                        num_dests = 1;
                    }
                }
                crate::isa::pure::Category::CatJumpCjr => {
                    opc = OPCLASS_DIRECT_BRANCH;
                    flags.is_branch = true;
                    flags.is_uncond_control = true;
                    flags.is_indirect_control = true;
                    if dec.rs1 >= 0 {
                        flags.is_return = d_rs1 == 1 || d_rs1 == 5;
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs1 };
                        num_srcs += 1;
                    }
                }
                crate::isa::pure::Category::CatJumpJalr => {
                    opc = OPCLASS_DIRECT_BRANCH;
                    flags.is_branch = true;
                    flags.is_uncond_control = true;
                    flags.is_indirect_control = true;
                    let rd_link = dec.rd >= 0 && (d_rd == 1 || d_rd == 5);
                    let rs1_link = dec.rs1 >= 0 && (d_rs1 == 1 || d_rs1 == 5);
                    if rd_link {
                        flags.is_call = true;
                    }
                    if rs1_link && (!rd_link || d_rd != d_rs1) {
                        flags.is_return = true;
                    }
                    if dec.rs1 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs1 };
                        num_srcs += 1;
                    }
                    if dec.rd >= 0 {
                        dest_regs[0] = RegId { reg_class: REG_CLASS_INT, index: d_rd };
                        num_dests = 1;
                    }
                }
                crate::isa::pure::Category::CatBranch => {
                    opc = OPCLASS_COND_BRANCH;
                    flags.is_branch = true;
                    flags.is_cond_control = true;
                    flags.is_direct_control = true;
                    if dec.rs1 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs1 };
                        num_srcs += 1;
                    }
                    if dec.rs2 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs2 };
                        num_srcs += 1;
                    }
                }
                crate::isa::pure::Category::CatLsuIntLoad => {
                    if dec.tag == crate::isa::pure::Tag::TagPrefetchI
                        || dec.tag == crate::isa::pure::Tag::TagPrefetchR
                        || dec.tag == crate::isa::pure::Tag::TagPrefetchW
                    {
                        // Zicbop prefetch.* hints never fault and write no registers.
                        opc = OPCLASS_INT_ALU;
                    } else {
                        opc = OPCLASS_MEM_READ;
                        if dec.rs1 >= 0 {
                            src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs1 };
                            num_srcs += 1;
                        }
                        if dec.rd >= 0 {
                            dest_regs[0] = RegId { reg_class: REG_CLASS_INT, index: d_rd };
                            num_dests = 1;
                        }
                    }
                }
                crate::isa::pure::Category::CatLsuIntStore => {
                    opc = OPCLASS_MEM_WRITE;
                    if dec.rs1 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs1 };
                        num_srcs += 1;
                    }
                    if dec.rs2 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs2 };
                        num_srcs += 1;
                    }
                }
                crate::isa::pure::Category::CatLsuFloatLoad => {
                    opc = OPCLASS_FLOAT_MEM_READ;
                    if dec.rs1 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs1 };
                        num_srcs += 1;
                    }
                    if dec.rd >= 0 {
                        dest_regs[0] = RegId { reg_class: REG_CLASS_FLOAT, index: d_rd };
                        num_dests = 1;
                    }
                }
                crate::isa::pure::Category::CatLsuFloatStore => {
                    opc = OPCLASS_FLOAT_MEM_WRITE;
                    if dec.rs1 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs1 };
                        num_srcs += 1;
                    }
                    if dec.rs2 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_FLOAT, index: d_rs2 };
                        num_srcs += 1;
                    }
                }
                crate::isa::pure::Category::CatLsuAtomic
                | crate::isa::pure::Category::CatLsuLrSc => {
                    let is_sc_tag = dec.tag == crate::isa::pure::Tag::TagScW
                        || dec.tag == crate::isa::pure::Tag::TagScD;
                    let is_lr_tag = dec.tag == crate::isa::pure::Tag::TagLrW
                        || dec.tag == crate::isa::pure::Tag::TagLrD;
                    opc = if is_sc_tag { OPCLASS_MEM_WRITE } else { OPCLASS_MEM_READ };
                    if dec.rs1 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs1 };
                        num_srcs += 1;
                    }
                    if !is_lr_tag && dec.rs2 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs2 };
                        num_srcs += 1;
                    }
                    if dec.rd >= 0 {
                        dest_regs[0] = RegId { reg_class: REG_CLASS_INT, index: d_rd };
                        num_dests = 1;
                    }
                }
                crate::isa::pure::Category::CatCsr => {
                    opc = OPCLASS_IPR_ACCESS;
                    let is_csr_imm = dec.tag == crate::isa::pure::Tag::TagCsrrwi
                        || dec.tag == crate::isa::pure::Tag::TagCsrrsi
                        || dec.tag == crate::isa::pure::Tag::TagCsrrci;
                    if !is_csr_imm && dec.rs1 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs1 };
                        num_srcs += 1;
                    }
                    if dec.rd >= 0 {
                        dest_regs[0] = RegId { reg_class: REG_CLASS_INT, index: d_rd };
                        num_dests = 1;
                    }
                }
                crate::isa::pure::Category::CatSystemPriv => {
                    opc = OPCLASS_IPR_ACCESS;
                    // Fence forms read rs1 (address) and rs2
                    // (ASID/VMID) so execute can present the true
                    // scope to the MMU (spec section 3.5).
                    let f7 = (mach.wrapping_shr(25)) & 0x7F;
                    if funct3 == 0 && (f7 == 0x09 || f7 == 0x11 || f7 == 0x31) {
                        src_regs[num_srcs] = RegId {
                            reg_class: REG_CLASS_INT,
                            index: ((mach.wrapping_shr(15)) & 0x1F) as usize,
                        };
                        num_srcs += 1;
                        src_regs[num_srcs] = RegId {
                            reg_class: REG_CLASS_INT,
                            index: ((mach.wrapping_shr(20)) & 0x1F) as usize,
                        };
                        num_srcs += 1;
                    }
                    if dec.tag == crate::isa::pure::Tag::TagMret
                        || dec.tag == crate::isa::pure::Tag::TagSret
                    {
                        flags.is_return = true;
                    }
                }
                crate::isa::pure::Category::CatSystemFence
                | crate::isa::pure::Category::CatSystemFenceI => {
                    opc = OPCLASS_NO_OP;
                }
                crate::isa::pure::Category::CatFpuRr
                | crate::isa::pure::Category::CatFpuRi
                | crate::isa::pure::Category::CatFpuFma => {
                    opc = match dec.tag {
                        crate::isa::pure::Tag::TagFmulH
                        | crate::isa::pure::Tag::TagFmulS
                        | crate::isa::pure::Tag::TagFmulD
                        | crate::isa::pure::Tag::TagFmaddH
                        | crate::isa::pure::Tag::TagFmsubH
                        | crate::isa::pure::Tag::TagFnmaddH
                        | crate::isa::pure::Tag::TagFnmsubH
                        | crate::isa::pure::Tag::TagFmaddS
                        | crate::isa::pure::Tag::TagFmsubS
                        | crate::isa::pure::Tag::TagFnmaddS
                        | crate::isa::pure::Tag::TagFnmsubS
                        | crate::isa::pure::Tag::TagFmaddD
                        | crate::isa::pure::Tag::TagFmsubD
                        | crate::isa::pure::Tag::TagFnmaddD
                        | crate::isa::pure::Tag::TagFnmsubD => OPCLASS_FLOAT_MULT,
                        crate::isa::pure::Tag::TagFdivH
                        | crate::isa::pure::Tag::TagFdivS
                        | crate::isa::pure::Tag::TagFdivD => OPCLASS_FLOAT_DIV,
                        crate::isa::pure::Tag::TagFsqrtH
                        | crate::isa::pure::Tag::TagFsqrtS
                        | crate::isa::pure::Tag::TagFsqrtD => OPCLASS_FLOAT_SQRT,
                        crate::isa::pure::Tag::TagFcvtDH
                        | crate::isa::pure::Tag::TagFcvtDS
                        | crate::isa::pure::Tag::TagFcvtHD
                        | crate::isa::pure::Tag::TagFcvtHS
                        | crate::isa::pure::Tag::TagFcvtSD
                        | crate::isa::pure::Tag::TagFcvtSH => OPCLASS_FLOAT_CVT,
                        _ => OPCLASS_FLOAT_ADD,
                    };
                    if dec.rs1 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_FLOAT, index: d_rs1 };
                        num_srcs += 1;
                    }
                    if dec.category != crate::isa::pure::Category::CatFpuRi && dec.rs2 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_FLOAT, index: d_rs2 };
                        num_srcs += 1;
                    }
                    if dec.category == crate::isa::pure::Category::CatFpuFma
                        && dec.rs3 >= 0
                        && num_srcs < MAX_SRC_REGS
                    {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_FLOAT, index: d_rs3 };
                        num_srcs += 1;
                    }
                    if dec.rd >= 0 {
                        dest_regs[0] = RegId { reg_class: REG_CLASS_FLOAT, index: d_rd };
                        num_dests = 1;
                    }
                }
                crate::isa::pure::Category::CatFpuCompare => {
                    opc = OPCLASS_FLOAT_CMP;
                    if dec.rs1 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_FLOAT, index: d_rs1 };
                        num_srcs += 1;
                    }
                    if dec.rs2 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_FLOAT, index: d_rs2 };
                        num_srcs += 1;
                    }
                    if dec.rd >= 0 {
                        dest_regs[0] = RegId { reg_class: REG_CLASS_INT, index: d_rd };
                        num_dests = 1;
                    }
                }
                crate::isa::pure::Category::CatFpuFloatToInt => {
                    opc = OPCLASS_FLOAT_CVT;
                    if dec.rs1 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_FLOAT, index: d_rs1 };
                        num_srcs += 1;
                    }
                    if dec.rd >= 0 {
                        dest_regs[0] = RegId { reg_class: REG_CLASS_INT, index: d_rd };
                        num_dests = 1;
                    }
                }
                crate::isa::pure::Category::CatFpuIntToFloat => {
                    opc = OPCLASS_FLOAT_CVT;
                    if dec.rs1 >= 0 {
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs1 };
                        num_srcs += 1;
                    }
                    if dec.rd >= 0 {
                        dest_regs[0] = RegId { reg_class: REG_CLASS_FLOAT, index: d_rd };
                        num_dests = 1;
                    }
                }
                crate::isa::pure::Category::CatFpuFli => {
                    opc = OPCLASS_FLOAT_ADD;
                    if dec.rd >= 0 {
                        dest_regs[0] = RegId { reg_class: REG_CLASS_FLOAT, index: d_rd };
                        num_dests = 1;
                    }
                }
                crate::isa::pure::Category::CatVecCompute => {
                    opc = OPCLASS_SIMD_ADD;
                    let f3 = (mach.wrapping_shr(12)) & 0x7;
                    if dec.tag == crate::isa::pure::Tag::TagVmvVv {
                        src_regs[0] = RegId { reg_class: REG_CLASS_VEC, index: d_rs1 };
                        num_srcs = 1;
                    } else if dec.tag == crate::isa::pure::Tag::TagVmvVx
                        || dec.tag == crate::isa::pure::Tag::TagVmvSx
                    {
                        src_regs[0] = RegId { reg_class: REG_CLASS_INT, index: d_rs1 };
                        num_srcs = 1;
                    } else if dec.tag == crate::isa::pure::Tag::TagVfmvVf
                        || dec.tag == crate::isa::pure::Tag::TagVfmvSf
                    {
                        src_regs[0] = RegId { reg_class: REG_CLASS_FLOAT, index: d_rs1 };
                        num_srcs = 1;
                    } else if dec.tag == crate::isa::pure::Tag::TagVmvVi
                        || dec.tag == crate::isa::pure::Tag::TagVidV
                    {
                        num_srcs = 0;
                    } else if dec.tag == crate::isa::pure::Tag::TagVmsbfM
                        || dec.tag == crate::isa::pure::Tag::TagVmsifM
                        || dec.tag == crate::isa::pure::Tag::TagVmsofM
                        || dec.tag == crate::isa::pure::Tag::TagViotaM
                        || dec.tag == crate::isa::pure::Tag::TagVzextVf2
                        || dec.tag == crate::isa::pure::Tag::TagVsextVf2
                        || dec.tag == crate::isa::pure::Tag::TagVzextVf4
                        || dec.tag == crate::isa::pure::Tag::TagVsextVf4
                        || dec.tag == crate::isa::pure::Tag::TagVzextVf8
                        || dec.tag == crate::isa::pure::Tag::TagVsextVf8
                    {
                        src_regs[0] = RegId { reg_class: REG_CLASS_VEC, index: d_rs2 };
                        num_srcs = 1;
                    } else if f3 == 1
                        && ((mach.wrapping_shr(26)) & 0x3F == 0x12
                            || (mach.wrapping_shr(26)) & 0x3F == 0x13)
                    {
                        src_regs[0] = RegId { reg_class: REG_CLASS_VEC, index: d_rs2 };
                        num_srcs = 1;
                    } else if f3 == 0 || f3 == 1 || f3 == 2 {
                        src_regs[0] = RegId { reg_class: REG_CLASS_VEC, index: d_rs1 };
                        src_regs[1] = RegId { reg_class: REG_CLASS_VEC, index: d_rs2 };
                        num_srcs = 2;
                    } else if f3 == 4 || f3 == 6 {
                        src_regs[0] = RegId { reg_class: REG_CLASS_INT, index: d_rs1 };
                        src_regs[1] = RegId { reg_class: REG_CLASS_VEC, index: d_rs2 };
                        num_srcs = 2;
                    } else if f3 == 5 {
                        src_regs[0] = RegId { reg_class: REG_CLASS_FLOAT, index: d_rs1 };
                        src_regs[1] = RegId { reg_class: REG_CLASS_VEC, index: d_rs2 };
                        num_srcs = 2;
                    } else if f3 == 3 {
                        src_regs[0] = RegId { reg_class: REG_CLASS_VEC, index: d_rs2 };
                        num_srcs = 1;
                    }
                    dest_regs[0] = RegId { reg_class: REG_CLASS_VEC, index: d_rd };
                    num_dests = 1;
                }
                crate::isa::pure::Category::CatVecLoad => {
                    opc = OPCLASS_MEM_READ;
                    src_regs[0] = RegId { reg_class: REG_CLASS_INT, index: d_rs1 };
                    num_srcs = 1;
                    if dec.tag == crate::isa::pure::Tag::TagVlsseg {
                        src_regs[1] = RegId { reg_class: REG_CLASS_INT, index: d_rs2 };
                        num_srcs = 2;
                    } else if dec.tag == crate::isa::pure::Tag::TagVluxseg
                        || dec.tag == crate::isa::pure::Tag::TagVloxseg
                    {
                        src_regs[1] = RegId { reg_class: REG_CLASS_VEC, index: d_rs2 };
                        num_srcs = 2;
                    }
                    dest_regs[0] = RegId { reg_class: REG_CLASS_VEC, index: d_rd };
                    num_dests = 1;
                }
                crate::isa::pure::Category::CatVecStore => {
                    opc = OPCLASS_MEM_WRITE;
                    let vs3 = (mach.wrapping_shr(7) & 0x1F) as usize;
                    src_regs[0] = RegId { reg_class: REG_CLASS_INT, index: d_rs1 };
                    if dec.tag == crate::isa::pure::Tag::TagVssseg {
                        src_regs[1] = RegId { reg_class: REG_CLASS_INT, index: d_rs2 };
                        src_regs[2] = RegId { reg_class: REG_CLASS_VEC, index: vs3 };
                        num_srcs = 3;
                    } else if dec.tag == crate::isa::pure::Tag::TagVsuxseg
                        || dec.tag == crate::isa::pure::Tag::TagVsoxseg
                    {
                        src_regs[1] = RegId { reg_class: REG_CLASS_VEC, index: d_rs2 };
                        src_regs[2] = RegId { reg_class: REG_CLASS_VEC, index: vs3 };
                        num_srcs = 3;
                    } else {
                        src_regs[1] = RegId { reg_class: REG_CLASS_VEC, index: vs3 };
                        num_srcs = 2;
                    }
                    num_dests = 0;
                }
                crate::isa::pure::Category::CatVecExtract => {
                    opc = OPCLASS_SIMD_ADD;
                    src_regs[0] = RegId { reg_class: REG_CLASS_VEC, index: d_rs2 };
                    num_srcs = 1;
                    let dst_cls = if dec.tag == crate::isa::pure::Tag::TagVfmvFs {
                        REG_CLASS_FLOAT
                    } else {
                        REG_CLASS_INT
                    };
                    dest_regs[0] = RegId { reg_class: dst_cls, index: d_rd };
                    num_dests = 1;
                }
                crate::isa::pure::Category::CatVecConfig => {
                    opc = OPCLASS_VECTOR_CONFIG;
                    if dec.tag == crate::isa::pure::Tag::TagVsetvli {
                        if d_rs1 != 0 {
                            src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs1 };
                            num_srcs += 1;
                        }
                    } else if dec.tag == crate::isa::pure::Tag::TagVsetvl {
                        if d_rs1 != 0 {
                            src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs1 };
                            num_srcs += 1;
                        }
                        src_regs[num_srcs] = RegId { reg_class: REG_CLASS_INT, index: d_rs2 };
                        num_srcs += 1;
                    }
                    dest_regs[0] = RegId { reg_class: REG_CLASS_INT, index: d_rd };
                    num_dests = 1;
                }
                _ => {
                    opc = OPCLASS_INT_ALU;
                }
            }
        }

        // Discard writes to x0.
        if num_dests > 0 && dest_regs[0].reg_class == REG_CLASS_INT && dest_regs[0].index == 0 {
            num_dests = 0;
        }

        // D9: implicit fflags source + dest injection for flag-raising FP ops & fcsr-family CSRs.
        let is_csr_op = !is_rvc && opcode == 0x73 && (funct3 >= 1 && funct3 <= 3 || funct3 >= 5);
        let csr_num = mach.wrapping_shr(20) & 0xFFF;
        let vec_f6_ff = (mach.wrapping_shr(26)) & 0x3F;
        let is_vec_fp_flag_op = !is_rvc
            && opcode == 0x57
            && (funct3 == 1 || funct3 == 5)
            && !(vec_f6_ff == 0x10
                || vec_f6_ff == 0x17
                || vec_f6_ff == 0x08
                || vec_f6_ff == 0x09
                || vec_f6_ff == 0x0A
                || vec_f6_ff == 0x0E
                || vec_f6_ff == 0x0F
                || (funct3 == 1 && vec_f6_ff == 0x13 && ((mach.wrapping_shr(15)) & 0x1F) == 0x10));
        let fflags_needed = is_fflags_raising_opclass(opc)
            || is_vec_fp_flag_op
            || (is_csr_op && (csr_num == FP_FFLAGS || csr_num == FP_FRM || csr_num == FP_FCSR));
        if fflags_needed {
            let fflags_reg = RegId {
                reg_class: REG_CLASS_FFLAGS,
                index: 0,
            };
            if num_srcs < MAX_SRC_REGS {
                src_regs[num_srcs] = fflags_reg;
                num_srcs = num_srcs.wrapping_add(1);
            }
            if num_dests == 0 {
                dest_regs[0] = fflags_reg;
                num_dests = 1;
            } else if num_dests < MAX_DEST_REGS {
                dest_regs[num_dests] = fflags_reg;
                num_dests = num_dests.wrapping_add(1);
            }
        }

        // Memory classification + force_virt.
        let (is_load, is_store, is_atomic, is_sc) = extract_mem_flags(mach);
        inst.is_load = is_load;
        inst.is_store = is_store;
        inst.is_atomic = is_atomic;
        inst.is_sc = is_sc;
        inst.force_virt = extract_force_virt(mach);

        // serialize_after: CSR ops, fence.i, sfence.vma, vsetvl.
        let is_fence_i = !is_rvc && opcode == 0x0F && funct3 == 0x1;
        let is_sfence_vma = !is_rvc && opcode == 0x73 && funct3 == 0 && funct7 == 0x09;
        let is_hfence = !is_rvc
            && opcode == 0x73
            && funct3 == 0
            && (funct7 == 0x11 || funct7 == 0x31);
        let is_vsetvl = !is_rvc && opcode == 0x57 && funct3 == 0x7;
        let vec_f6 = (mach.wrapping_shr(26)) & 0x3F;
        let is_vec_sat = !is_rvc
            && opcode == 0x57
            && (funct3 == 0x0 || funct3 == 0x3 || funct3 == 0x4)
            && (vec_f6 == 0x20
                || vec_f6 == 0x21
                || vec_f6 == 0x22
                || vec_f6 == 0x23
                || vec_f6 == 0x27
                || vec_f6 == 0x2E
                || vec_f6 == 0x2F);
        inst.serialize_after =
            is_csr_op || is_fence_i || is_sfence_vma || is_hfence || is_vsetvl || is_vec_sat;

        inst.op_class = opc;
        inst.num_srcs = num_srcs;
        inst.num_dests = num_dests;
        inst.flat_src_reg = src_regs;
        inst.flat_dest_reg = dest_regs;
        inst.is_nop = false;
        inst.can_issue = num_srcs == 0;
        inst.is_branch = flags.is_branch || flags.is_cond_control || flags.is_uncond_control;
        inst.is_call = flags.is_call;
        inst.is_return = flags.is_return;
        inst.is_uncond = flags.is_uncond_control;
        inst.branch_type = if flags.is_return {
            BranchType::Return
        } else if flags.is_call && flags.is_direct_control {
            BranchType::CallDirect
        } else if flags.is_call && flags.is_indirect_control {
            BranchType::CallIndirect
        } else if flags.is_cond_control && flags.is_direct_control {
            BranchType::DirectCond
        } else if flags.is_uncond_control && flags.is_direct_control {
            BranchType::DirectUncond
        } else if flags.is_cond_control && flags.is_indirect_control {
            BranchType::IndirectCond
        } else if flags.is_uncond_control && flags.is_indirect_control {
            BranchType::IndirectUncond
        } else {
            BranchType::NoBranch
        };

        // RV64E WS-1 legality check: any INT reg index >= num_arch_int_regs -> illegal instruction.
        let mut e_illegal = false;
        let mut i = 0;
        while i < inst.num_srcs && i < MAX_SRC_REGS {
            let r = inst.flat_src_reg[i];
            if r.reg_class == REG_CLASS_INT && r.index >= num_arch_int_regs {
                e_illegal = true;
                break;
            }
            i += 1;
        }
        if !e_illegal {
            let mut j = 0;
            while j < inst.num_dests && j < MAX_DEST_REGS {
                let r = inst.flat_dest_reg[j];
                if r.reg_class == REG_CLASS_INT && r.index >= num_arch_int_regs {
                    e_illegal = true;
                    break;
                }
                j += 1;
            }
        }
        if e_illegal {
            inst.fault = FAULT_ILLEGAL_INSTRUCTION;
            inst.fault_addr = if inst.inst_size == 2 {
                (mach & 0xFFFF) as u64
            } else {
                mach as u64
            };
            inst.num_srcs = 0;
            inst.num_dests = 0;
            inst.is_load = false;
            inst.is_store = false;
            inst.is_atomic = false;
            inst.is_sc = false;
            inst.force_virt = false;
        }

        (inst, Some(flags))
    }

    pub fn compute_branch_target(
        pc: u64,
        flags: &DecodeBranchFlags,
        mach: u32,
    ) -> Option<u64> {
        if flags.is_indirect_control {
            return None;
        }
        let is_rvc = (mach & 0x3) != 0x3;
        let imm = if is_rvc {
            if flags.is_uncond_control {
                extract_c_j_imm(mach)
            } else if flags.is_cond_control {
                extract_c_bnez_imm(mach)
            } else {
                return None;
            }
        } else if flags.is_uncond_control {
            extract_jal_imm(mach)
        } else if flags.is_cond_control {
            extract_branch_imm(mach)
        } else {
            return None;
        };
        Some(pc.wrapping_add(imm as u64))
    }

    pub fn convert_to_dr(inst: &DynInstFetchDecode) -> DynInstDecodeRename {
        let mut d = DYN_INST_DR_EMPTY;
        d.seqnum = inst.seqnum;
        d.tid = inst.tid;
        d.pc = inst.pc;
        d.bb_idx = inst.bb_idx;
        d.pred_pc = inst.pred_pc;
        d.static_opcode = inst.static_opcode;
        d.op_class = inst.op_class;
        d.num_srcs = inst.num_srcs;
        d.num_dests = inst.num_dests;
        d.flat_dest_reg = inst.flat_dest_reg;
        d.flat_src_reg = inst.flat_src_reg;
        d.is_nop = inst.is_nop;
        let c_mach = inst.static_opcode;
        let c_rvc = (c_mach & 0x3) != 0x3;
        let c_op = c_mach & 0x7F;
        let c_f3 = (c_mach.wrapping_shr(12)) & 0x7;
        let c_f7 = (c_mach.wrapping_shr(25)) & 0x7F;
        let c_csr = !c_rvc && c_op == 0x73 && c_f3 != 0 && c_f3 != 4;
        let c_sfence = !c_rvc
            && c_op == 0x73
            && c_f3 == 0
            && (c_f7 == 0x09 || c_f7 == 0x11 || c_f7 == 0x31);
        let c_vsetvl = !c_rvc && c_op == 0x57 && c_f3 == 0x7;
        d.serialize_before = c_csr || c_sfence || c_vsetvl;
        d.serialize_after = inst.serialize_after;
        d.can_issue = inst.can_issue;
        d.pred_taken = inst.pred_taken;
        d.is_branch = inst.is_branch;
        d.is_call = inst.is_call;
        d.is_return = inst.is_return;
        d.is_uncond = inst.is_uncond;
        d.branch_type = inst.branch_type;
        d.fault = inst.fault;
        d.fault_addr = inst.fault_addr;
        d.fault_addr2 = inst.fault_addr2;
        d.fault_inst = inst.fault_inst;
        d.fetch_tick = inst.fetch_tick;
        d.inst_size = inst.inst_size;
        d.is_load = inst.is_load;
        d.is_store = inst.is_store;
        d.is_atomic = inst.is_atomic;
        d.is_sc = inst.is_sc;
        d.force_virt = inst.force_virt;
        d
    }

    pub fn is_true_nop(inst: &DynInstFetchDecode) -> bool {
        (inst.op_class == OPCLASS_INT_ALU
            || inst.op_class == OPCLASS_INT_MULT
            || inst.op_class == OPCLASS_INT_DIV)
            && inst.num_dests == 0
            && inst.fault == 0
            && !inst.serialize_after
            && !inst.is_branch
            && !inst.is_return
    }

    /// LSQv2 VectorLSQ §2 / Block §2.1 kind-split `uopNum` plan for `CatVecLoad` / `CatVecStore`.
    /// Returns `(illegal, uop_count, chunks_per_field, is_indexed)`.
    pub fn vec_lsu_split_plan(
        tag: crate::isa::pure::Tag,
        nf_fields: u8,
        mem_size_bytes: u8,
        vtype: u64,
    ) -> (bool, u8, u8, bool) {
        let fields = if nf_fields == 0 { 1u8 } else { nf_fields };
        if tag == crate::isa::pure::Tag::TagVlre || tag == crate::isa::pure::Tag::TagVsre {
            let ok = fields == 1 || fields == 2 || fields == 4 || fields == 8;
            if !ok {
                return (true, 1, 1, false);
            }
            return (false, fields, fields, false);
        }
        if tag == crate::isa::pure::Tag::TagVlm || tag == crate::isa::pure::Tag::TagVsm {
            return (false, 1, 1, false);
        }
        if vtype.wrapping_shr(63) != 0 {
            return (true, 1, 1, false);
        }
        let vlmul = vtype & 0x7;
        let vsew = vtype.wrapping_shr(3) & 0x7;
        if vsew > 3 || vlmul == 4 {
            return (true, 1, 1, false);
        }
        let lmul_pow: i32 = match vlmul {
            0 => 0,
            1 => 1,
            2 => 2,
            3 => 3,
            5 => -3,
            6 => -2,
            7 => -1,
            _ => return (true, 1, 1, false),
        };
        let sew_pow: i32 = vsew as i32;
        let eew_pow: i32 = match mem_size_bytes {
            1 => 0,
            2 => 1,
            4 => 2,
            8 => 3,
            _ => return (true, 1, 1, false),
        };
        let emul_pow = lmul_pow.wrapping_add(eew_pow).wrapping_sub(sew_pow);
        if emul_pow < -3 || emul_pow > 3 {
            return (true, 1, 1, false);
        }
        let is_indexed = tag == crate::isa::pure::Tag::TagVluxseg
            || tag == crate::isa::pure::Tag::TagVloxseg
            || tag == crate::isa::pure::Tag::TagVsuxseg
            || tag == crate::isa::pure::Tag::TagVsoxseg;
        let data_mul_pow = if is_indexed { lmul_pow } else { emul_pow };
        let data_regs: u8 = match data_mul_pow {
            1 => 2,
            2 => 4,
            3 => 8,
            _ => 1,
        };
        let total_data_regs = fields.wrapping_mul(data_regs);
        if total_data_regs == 0 || total_data_regs > 8 {
            return (true, 1, 1, is_indexed);
        }
        let eff_mul_pow = if is_indexed {
            if emul_pow > lmul_pow { emul_pow } else { lmul_pow }
        } else {
            emul_pow
        };
        let chunks: u8 = match eff_mul_pow {
            1 => 2,
            2 => 4,
            3 => 8,
            _ => 1,
        };
        let uop_count = fields.wrapping_mul(chunks);
        if uop_count == 0 || uop_count > 64 {
            return (true, 1, 1, is_indexed);
        }
        (false, uop_count, chunks, is_indexed)
    }

    /// Build a spec-compliant `VecLsqUop` (Block §3.5(a), VectorLSQ §2 & §3.1 #1, Q-16(a), OPT-6).
    pub fn build_vec_lsq_uop(
        tag: crate::isa::pure::Tag,
        is_load: bool,
        nf_fields: u8,
        mem_size_bytes: u8,
        uop_idx: u8,
        chunks_per_field: u8,
        vtype: u64,
        vl_csr: u64,
        vstart_csr: u64,
    ) -> crate::cl::lsq_v2::types::VecLsqUop {


        let vlen: usize = VLEN;
        let fields = if nf_fields == 0 { 1u8 } else { nf_fields };
        let chunks = if chunks_per_field == 0 { 1u8 } else { chunks_per_field };

        // Whole-register load/store (Q-16(a) decode override + VEC-1 EEW=64 guard).
        if tag == crate::isa::pure::Tag::TagVlre || tag == crate::isa::pure::Tag::TagVsre {
            let (vec_mode, eew, sew) = if is_load && mem_size_bytes == 8 {
                (VEC_MODE_UNIT_STRIDE_WHOLE, 64u8, 64u8)
            } else {
                (VEC_MODE_UNIT_STRIDE, 8u8, 8u8)
            };
            let elems_per_reg = vlen.wrapping_div(eew as usize) as u16;
            let vl_eff = elems_per_reg.wrapping_mul(fields as u16);
            let vl_clamped = if (vl_eff as usize) > VLEN { VLEN as u16 } else { vl_eff };
            let ns_ls_elem = crate::cl::lsq_v2::vector_lsq::pure::flow_num(vec_mode, eew, sew, is_load);
            return VecLsqUop {
                isvec: true,
                ns_ls_elem,
                vl: vl_clamped,
                vstart: 0,
                sew,
                lmul_x8: fields.wrapping_mul(8),
                eew,
                idx_eew: 0,
                nf: 0,
                uop_idx,
                field_idx: 0,
                chunk_idx: uop_idx,
                vec_mode,
                ordered: false,
                vma: false,
                vta: false,
                fof: false,
                sext: false,
                entry_id: 0,
                dest_vec_reg: 0,
            };
        }

        // Mask load/store (Q-16(a) override: UNIT_STRIDE, eew=8, sew=8, evl=ceil(vl/8)).
        if tag == crate::isa::pure::Tag::TagVlm || tag == crate::isa::pure::Tag::TagVsm {
            let evl = vl_csr.wrapping_add(7).wrapping_div(8);
            let vl_clamped = if evl > vlen.wrapping_div(8) as u64 {
                vlen.wrapping_div(8) as u16
            } else {
                evl as u16
            };
            let ns_ls_elem = crate::cl::lsq_v2::vector_lsq::pure::flow_num(VEC_MODE_UNIT_STRIDE, 8, 8, is_load);
            return VecLsqUop {
                isvec: true,
                ns_ls_elem,
                vl: vl_clamped,
                vstart: 0,
                sew: 8,
                lmul_x8: 8,
                eew: 8,
                idx_eew: 0,
                nf: 0,
                uop_idx: 0,
                field_idx: 0,
                chunk_idx: 0,
                vec_mode: VEC_MODE_UNIT_STRIDE,
                ordered: false,
                vma: false,
                vta: false,
                fof: false,
                sext: false,
                entry_id: 0,
                dest_vec_reg: 0,
            };
        }

        let sew: u8 = match vtype.wrapping_shr(3) & 0x7 {
            0 => 8,
            1 => 16,
            2 => 32,
            _ => 64,
        };
        let lmul_x8: u8 = match vtype & 0x7 {
            0 => 8,
            1 => 16,
            2 => 32,
            3 => 64,
            5 => 1,
            6 => 2,
            7 => 4,
            _ => 8,
        };
        let vta = (vtype.wrapping_shr(6) & 1) != 0;
        let vma = (vtype.wrapping_shr(7) & 1) != 0;
        let enc_eew: u8 = match mem_size_bytes {
            1 => 8,
            2 => 16,
            4 => 32,
            _ => 64,
        };
        let nf_enc = fields.saturating_sub(1);
        let is_seg = nf_enc > 0;
        let is_indexed = tag == crate::isa::pure::Tag::TagVluxseg
            || tag == crate::isa::pure::Tag::TagVloxseg
            || tag == crate::isa::pure::Tag::TagVsuxseg
            || tag == crate::isa::pure::Tag::TagVsoxseg;
        let is_strided = tag == crate::isa::pure::Tag::TagVlsseg
            || tag == crate::isa::pure::Tag::TagVssseg;
        let ordered = tag == crate::isa::pure::Tag::TagVloxseg
            || tag == crate::isa::pure::Tag::TagVsoxseg;
        let fof = tag == crate::isa::pure::Tag::TagVlsegff;

        let vec_mode = if is_indexed {
            if is_seg { VEC_MODE_SEGMENT_INDEXED } else { VEC_MODE_INDEXED }
        } else if is_strided {
            if is_seg { VEC_MODE_SEGMENT_STRIDED } else { VEC_MODE_STRIDED }
        } else if is_seg {
            VEC_MODE_SEGMENT
        } else {
            VEC_MODE_UNIT_STRIDE
        };

        let data_eew = if is_indexed { sew } else { enc_eew };
        let idx_eew = if is_indexed { enc_eew } else { 0 };
        let vl_clamped = if vl_csr > (VLEN as u64) {
            VLEN as u16
        } else {
            vl_csr as u16
        };
        let vstart_clamped = if vstart_csr > (vl_clamped as u64) {
            vl_clamped
        } else {
            vstart_csr as u16
        };
        let ns_ls_elem = crate::cl::lsq_v2::vector_lsq::pure::flow_num_with_idx(vec_mode, data_eew, idx_eew, is_load);
        let field_idx = uop_idx.wrapping_div(chunks);
        let chunk_idx = uop_idx.wrapping_rem(chunks);

        VecLsqUop {
            isvec: true,
            ns_ls_elem,
            vl: vl_clamped,
            vstart: vstart_clamped,
            sew,
            lmul_x8,
            eew: data_eew,
            idx_eew,
            nf: nf_enc,
            uop_idx,
            field_idx,
            chunk_idx,
            vec_mode,
            ordered,
            vma,
            vta,
            fof,
            sext: false,
            entry_id: 0,
            dest_vec_reg: 0,
        }
    }

    pub fn empty_dr_pop_resp<const W: usize>() -> DecodeRenamePopResp<W> {
        DecodeRenamePopResp {
            insts: [DYN_INST_DR_EMPTY; W],
            count: 0,
        }
    }
}

#[cl_component]
pub struct DecodeCL<
    const NT: usize = MAX_THREADS,
    const W: usize = MAX_WIDTH,
    const PB_CAP: usize = 16,
    const DR_CAP: usize = 16,
    const ORD_DECODE_W: usize = W,
    const TRACE_ENABLE: bool = false,
> {
    // Per-thread FSM & stall state.
    #[state(default = [DECODE_IDLE; NT])]
    pub state_status: [u8; NT],
    #[state(default = [false; NT])]
    pub state_stalls_rename: [bool; NT],
    #[state(default = 0)]
    pub state_rr_ptr: usize,
    #[state(default = 0)]
    pub state_tid_sel: usize,
    #[state(default = false)]
    pub state_tid_sel_valid: bool,

    // ADR-0052 D16 step 2 stream-continuity record + want-0 perf counter.
    #[state(default = [0; NT])]
    pub state_cont_pc: [u64; NT],
    #[state(default = [0; NT])]
    pub state_cont_size: [u8; NT],
    #[state(default = [false; NT])]
    pub state_cont_pred_taken: [bool; NT],
    #[state(default = [0; NT])]
    pub state_cont_pred_pc: [u64; NT],
    #[state(default = [false; NT])]
    pub state_cont_valid: [bool; NT],
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_continuity_squashes: ProbeState<u64>,

    // Preload buffer (PB) & Decode-to-Rename buffer (DR) per-thread ring queues.
    #[state(default = [[DYN_INST_FD_EMPTY; PB_CAP]; NT])]
    state_pb_data: [[DynInstFetchDecode; PB_CAP]; NT],
    #[state(default = [0; NT])]
    state_pb_head: [usize; NT],
    #[state(default = [0; NT])]
    pub state_pb_count: [usize; NT],

    #[state(default = [[DYN_INST_DR_EMPTY; DR_CAP]; NT])]
    state_dr_data: [[DynInstDecodeRename; DR_CAP]; NT],
    #[state(default = [0; NT])]
    state_dr_head: [usize; NT],
    #[state(default = [0; NT])]
    pub state_dr_count: [usize; NT],

    // Multi-cycle LMUL > 1 vector uop split FSM state.
    #[state(default = [false; NT])]
    state_split_active: [bool; NT],
    #[state(default = [DYN_INST_FD_EMPTY; NT])]
    state_split_inst: [DynInstFetchDecode; NT],
    #[state(default = [0; NT])]
    state_split_uop_idx: [u8; NT],
    #[state(default = [0; NT])]
    state_split_uop_count: [u8; NT],
    #[state(default = [0; NT])]
    state_split_mode: [u8; NT],
    #[state(default = [0; NT])]
    state_uop_seq_offset: [u64; NT],

    // Registered Fetch -> Decode pipeline stage (breaks Decode <-> Fetch §5 cycle).
    #[state(default = false)]
    state_fetch_req_valid: bool,
    #[state(default = FetchToDecodeReq { valid: [false; W], insts: [DYN_INST_FD_EMPTY; W], size: 0, tid_not_empty: [false; NT] })]
    state_fetch_req: FetchToDecodeReq<W, NT>,

    // Layer-1 pending inputs.
    #[pending(vis = pipe)]
    pending_fetch_req: Pending<FetchToDecodeReq<W, NT>>,
    #[pending(vis = bypass)]
    pending_bc: Pending<DecodeBackwardCtrl<NT>>,
    #[pending]
    pending_dr_pop: Pending<(usize, usize)>,

    // Staged commit delta.
    #[pending]
    next_step: Pending<DecodeStepDelta<NT, PB_CAP, DR_CAP>>,

    // Caller outputs.
    #[caller]
    pub decode_to_rename: Caller<DecodeToRenameReq<W>, ()>,
    #[caller]
    pub decode_squash_to_fetch: Caller<DecodeSquashToFetchReq, ()>,
    #[caller]
    pub decode_bpu_correction: Caller<DecodeBPUCorrectionReq, ()>,
    #[caller]
    pub decode_drain_sel: Caller<DecodeDrainSelReq, ()>,
    #[caller]
    pub fetch_tid_not_empty: Caller<usize, bool>,
    #[caller]
    pub csr_read: Caller<(usize, u32), u64>,
    #[caller]
    pub decoded_trace_lookup: Vec<Caller<(u64, u32), DecodedTraceLookupResp>>,
    #[caller]
    pub decoded_trace_install: Vec<Caller<DecodedTraceEntry, ()>>,

    // Construct-time config.
    pub num_arch_int_regs: usize,
}

impl<
        const NT: usize,
        const W: usize,
        const PB_CAP: usize,
        const DR_CAP: usize,
        const ORD_DECODE_W: usize,
        const TRACE_ENABLE: bool,
    > DecodeCL<NT, W, PB_CAP, DR_CAP, ORD_DECODE_W, TRACE_ENABLE>
{
    pub fn construct(num_arch_int_regs: usize) -> Self {
        assert!(NT >= 1 && W >= 1 && ORD_DECODE_W >= 1 && ORD_DECODE_W <= W && PB_CAP >= W && DR_CAP >= W);
        assert!(num_arch_int_regs == 16 || num_arch_int_regs == 32);
        let mut d = Self::cl_new(num_arch_int_regs);
        if TRACE_ENABLE {
            d.decoded_trace_lookup = vec![Caller::unbound()];
            d.decoded_trace_install = vec![Caller::unbound()];
        }
        d
    }

    pub fn construct_default() -> Self {
        Self::construct(NUM_ARCH_INT_REGS)
    }
}

#[cl_impl]
impl<
        const NT: usize,
        const W: usize,
        const PB_CAP: usize,
        const DR_CAP: usize,
        const ORD_DECODE_W: usize,
        const TRACE_ENABLE: bool,
    > DecodeCL<NT, W, PB_CAP, DR_CAP, ORD_DECODE_W, TRACE_ENABLE>
{
    #[callee(rdy = !self.pending_fetch_req.valid(), vis = pipe)]
    pub fn fetch_from(&mut self, req: FetchToDecodeReq<W, NT>) {
        self.pending_fetch_req.set(req);
    }

    #[callee(rdy = !self.pending_bc.valid(), vis = bypass)]
    pub fn backward_ctrl(&mut self, req: DecodeBackwardCtrl<NT>) {
        self.pending_bc.set(req);
    }

    /// Rename / standalone pull pop from DR buffer.
    #[callee(rdy = !self.pending_dr_pop.valid())]
    pub fn dr_pop(&mut self, req: DecodeRenamePopReq) -> DecodeRenamePopResp<W> {
        let mut resp = pure::empty_dr_pop_resp::<W>();
        let tid = req.tid;
        if tid < NT {
            let avail = self.state_dr_count[tid];
            let max_pop = if req.count < W { req.count } else { W };
            let n = if max_pop < avail { max_pop } else { avail };
            let mut i = 0;
            while i < n {
                let idx = self.state_dr_head[tid].wrapping_add(i) % DR_CAP;
                resp.insts[i] = self.state_dr_data[tid][idx];
                i += 1;
            }
            resp.count = n;
            if n > 0 {
                self.pending_dr_pop.set((tid, n));
            }
        }
        resp
    }

    /// Per-cycle Decode dispatch (Spec §4.1 Phases 1-5).
    #[once]
    pub fn up_dispatch(&mut self) {
        let mut next_status = self.state_status;
        let mut next_stalls_rename = self.state_stalls_rename;
        let mut next_rr_ptr = self.state_rr_ptr;
        let mut next_tid_sel = 0usize;
        let mut next_tid_sel_valid = false;
        let mut next_cont_pc = self.state_cont_pc;
        let mut next_cont_size = self.state_cont_size;
        let mut next_cont_pred_taken = self.state_cont_pred_taken;
        let mut next_cont_pred_pc = self.state_cont_pred_pc;
        let mut next_cont_valid = self.state_cont_valid;
        let mut add_continuity_squashes = 0u64;

        let mut pb_data = self.state_pb_data;
        let mut pb_head = self.state_pb_head;
        let mut pb_count = self.state_pb_count;
        let mut dr_data = self.state_dr_data;
        let mut dr_head = self.state_dr_head;
        let mut dr_count = self.state_dr_count;
        let mut next_split_active = self.state_split_active;
        let mut next_split_inst = self.state_split_inst;
        let mut next_split_uop_idx = self.state_split_uop_idx;
        let mut next_split_uop_count = self.state_split_uop_count;
        let mut next_split_mode = self.state_split_mode;
        let mut next_uop_seq_offset = self.state_uop_seq_offset;

        let mut squash_req = DecodeSquashToFetchReq {
            valid: false,
            next_pc: 0,
            seqnum: ProbeVal::new(0),
            tid: 0,
        };
        let mut bpu_req = DecodeBPUCorrectionReq {
            squash: false,
            branch_mispredict: false,
            branch_taken: false,
            tid: 0,
            bb_idx: None,
            next_pc: 0,
            pc: 0,
            branch_type: BranchType::NoBranch,
            is_uncond: false,
            inst_size: 1,
        };
        let mut commit_squash_tid = [false; NT];

        // ---- Phase 1b: Backward control bus ----
        if let Some(bc) = self.pending_bc.try_consume() {
            let mut t = 0;
            while t < NT {
                if bc.rename_block[t] {
                    next_stalls_rename[t] = true;
                }
                if bc.rename_unblock[t] {
                    next_stalls_rename[t] = false;
                }
                if bc.commit_squash[t] {
                    next_status[t] = DECODE_SQUASHING;
                    pb_head[t] = 0;
                    pb_count[t] = 0;
                    dr_head[t] = 0;
                    dr_count[t] = 0;
                    next_split_active[t] = false;
                    next_split_uop_idx[t] = 0;
                    next_split_uop_count[t] = 0;
                    next_split_mode[t] = 0;
                    commit_squash_tid[t] = true;
                }
                t += 1;
            }
        }

        // ---- Phase 2: Fetch pull -> preload buffer ----
        let fetch_opt = if self.state_fetch_req_valid { Some(self.state_fetch_req) } else { None };
        let mut fd_has_data = [false; NT];
        if let Some(freq) = fetch_opt {
            let mut i = 0;
            while i < W && i < freq.size {
                if freq.valid[i] {
                    let inst = freq.insts[i];
                    let tid = inst.tid;
                    if tid < NT && !commit_squash_tid[tid] && pb_count[tid] < PB_CAP {
                        let tail = pb_head[tid].wrapping_add(pb_count[tid]) % PB_CAP;
                        pb_data[tid][tail] = inst;
                        pb_count[tid] = pb_count[tid].wrapping_add(1);
                    }
                }
                i += 1;
            }
            let mut t = 0;
            while t < NT {
                fd_has_data[t] = freq.tid_not_empty[t];
                t += 1;
            }
        }

        // Squashing -> Running 1-cycle transient (gated on committed state_status).
        let mut st = 0;
        while st < NT {
            if self.state_status[st] == DECODE_SQUASHING && !commit_squash_tid[st] {
                next_status[st] = DECODE_RUNNING;
            }
            st += 1;
        }

        // ---- Phase 3: Thread selection + decodeInsts ----
        let mut selected_tid: Option<usize> = None;
        let start = next_rr_ptr;
        let mut s_i = 0;
        while s_i < NT {
            let tid = start.wrapping_add(s_i) % NT;
            let has_data = fd_has_data[tid] || pb_count[tid] > 0 || next_split_active[tid];
            let eligible = has_data
                && !next_stalls_rename[tid]
                && dr_count[tid] < DR_CAP
                && next_status[tid] != DECODE_SQUASHING;
            if eligible {
                selected_tid = Some(tid);
                next_rr_ptr = tid.wrapping_add(1) % NT;
                next_tid_sel = tid;
                next_tid_sel_valid = true;
                break;
            }
            s_i += 1;
        }

        if let Some(sel) = selected_tid {
            let mut count = 0usize;
            let mut ord_decoded = 0usize;
            let mut step = 0;
            let tc_port = 0usize;
            while step < W && count < W && dr_count[sel] < DR_CAP {
                // FE-8: Decoded trace bypass (skips ordinary populate_d_fields AND ORD_DECODE_W cap).
                if TRACE_ENABLE && !next_split_active[sel] && pb_count[sel] > 0 {
                    let peek_idx = pb_head[sel];
                    let raw_peek = pb_data[sel][peek_idx];
                    if raw_peek.fault == 0 {
                        let lk = self.decoded_trace_lookup[tc_port]
                            .call((raw_peek.pc, raw_peek.static_opcode));
                        if lk.hit {
                            pb_head[sel] = pb_head[sel].wrapping_add(1) % PB_CAP;
                            pb_count[sel] = pb_count[sel].wrapping_sub(1);
                            step += 1;
                            let te = lk.entry;
                            let mut dr_inst = te.dr_template;
                            dr_inst.seqnum = raw_peek.seqnum.wrapping_add(next_uop_seq_offset[sel]);
                            dr_inst.tid = raw_peek.tid;
                            dr_inst.pred_pc = raw_peek.pred_pc;
                            dr_inst.pred_taken = raw_peek.pred_taken;
                            dr_inst.bb_idx = raw_peek.bb_idx;
                            dr_inst.fetch_tick = raw_peek.fetch_tick;

                            // ADR-0052 D16 continuity check on bypassed template.
                            if next_cont_valid[sel] {
                                let expected_next = if next_cont_pred_taken[sel] {
                                    next_cont_pred_pc[sel]
                                } else {
                                    next_cont_pc[sel].wrapping_add(next_cont_size[sel] as u64)
                                };
                                if dr_inst.pc != expected_next {
                                    squash_req = DecodeSquashToFetchReq {
                                        valid: true,
                                        next_pc: expected_next,
                                        seqnum: raw_peek.seqnum,
                                        tid: sel,
                                    };
                                    bpu_req = DecodeBPUCorrectionReq {
                                        squash: true,
                                        branch_mispredict: false,
                                        branch_taken: dr_inst.pred_taken || dr_inst.is_uncond,
                                        tid: sel,
                                        bb_idx: dr_inst.bb_idx,
                                        next_pc: expected_next,
                                        pc: dr_inst.pc,
                                        branch_type: dr_inst.branch_type,
                                        is_uncond: dr_inst.is_uncond,
                                        inst_size: if dr_inst.inst_size == 2 { 0 } else { 1 },
                                    };
                                    next_status[sel] = DECODE_SQUASHING;
                                    pb_head[sel] = 0;
                                    pb_count[sel] = 0;
                                    add_continuity_squashes = add_continuity_squashes.wrapping_add(1);
                                    break;
                                }
                            }
                            // Early mispredict check on cached control metadata.
                            let mut early_misp_t = false;
                            if dr_inst.pred_taken && !te.is_ctrl {
                                let corr = dr_inst.pc.wrapping_add(dr_inst.inst_size as u64);
                                squash_req = DecodeSquashToFetchReq {
                                    valid: true,
                                    next_pc: corr,
                                    seqnum: raw_peek.seqnum,
                                    tid: sel,
                                };
                                bpu_req = DecodeBPUCorrectionReq {
                                    squash: true,
                                    branch_mispredict: false,
                                    branch_taken: dr_inst.pred_taken || dr_inst.is_uncond,
                                    tid: sel,
                                    bb_idx: dr_inst.bb_idx,
                                    next_pc: corr,
                                    pc: dr_inst.pc,
                                    branch_type: dr_inst.branch_type,
                                    is_uncond: dr_inst.is_uncond,
                                    inst_size: if dr_inst.inst_size == 2 { 0 } else { 1 },
                                };
                                next_status[sel] = DECODE_SQUASHING;
                                pb_head[sel] = 0;
                                pb_count[sel] = 0;
                                early_misp_t = true;
                            } else if te.is_direct_control
                                && (te.is_uncond_control || dr_inst.pred_taken)
                                && te.direct_target_valid
                            {
                                let uncond_flush = te.is_uncond_control && !dr_inst.pred_taken;
                                if te.direct_target != dr_inst.pred_pc || uncond_flush {
                                    squash_req = DecodeSquashToFetchReq {
                                        valid: true,
                                        next_pc: te.direct_target,
                                        seqnum: raw_peek.seqnum,
                                        tid: sel,
                                    };
                                    bpu_req = DecodeBPUCorrectionReq {
                                        squash: true,
                                        branch_mispredict: true,
                                        branch_taken: dr_inst.pred_taken || dr_inst.is_uncond,
                                        tid: sel,
                                        bb_idx: dr_inst.bb_idx,
                                        next_pc: te.direct_target,
                                        pc: dr_inst.pc,
                                        branch_type: dr_inst.branch_type,
                                        is_uncond: dr_inst.is_uncond,
                                        inst_size: if dr_inst.inst_size == 2 { 0 } else { 1 },
                                    };
                                    next_status[sel] = DECODE_SQUASHING;
                                    pb_head[sel] = 0;
                                    pb_count[sel] = 0;
                                    early_misp_t = true;
                                }
                            }
                            let tail = dr_head[sel].wrapping_add(dr_count[sel]) % DR_CAP;
                            dr_data[sel][tail] = dr_inst;
                            dr_count[sel] = dr_count[sel].wrapping_add(1);
                            count = count.wrapping_add(1);
                            if early_misp_t {
                                break;
                            }
                            if te.is_true_nop {
                                next_cont_valid[sel] = false;
                            } else {
                                next_cont_pc[sel] = dr_inst.pc;
                                next_cont_size[sel] = dr_inst.inst_size;
                                next_cont_pred_taken[sel] = dr_inst.pred_taken;
                                next_cont_pred_pc[sel] = dr_inst.pred_pc;
                                next_cont_valid[sel] = true;
                            }
                            continue;
                        }
                    }
                }

                // Ordinary decode width limit (W8/T8 = 8, W4/T4 = 4).
                if ord_decoded >= ORD_DECODE_W {
                    break;
                }
                let (raw_inst, cur_uop_idx_init, cur_uop_count_init, cur_split_mode_init) =
                    if next_split_active[sel] {
                        (
                            next_split_inst[sel],
                            next_split_uop_idx[sel],
                            next_split_uop_count[sel],
                            next_split_mode[sel],
                        )
                    } else {
                        if pb_count[sel] == 0 {
                            break;
                        }
                        let idx = pb_head[sel];
                        let r = pb_data[sel][idx];
                        pb_head[sel] = pb_head[sel].wrapping_add(1) % PB_CAP;
                        pb_count[sel] = pb_count[sel].wrapping_sub(1);
                        (r, 0u8, 1u8, 0u8)
                    };
                step += 1;
                ord_decoded = ord_decoded.wrapping_add(1);

                let mach = raw_inst.static_opcode;
                let (inst, flags_opt) = pure::populate_d_fields(raw_inst, self.num_arch_int_regs);

                // ADR-0052 D16 checks continuity before admitting a control correction.
                if next_cont_valid[sel] && inst.fault == 0 {
                    let expected_next = if next_cont_pred_taken[sel] {
                        next_cont_pred_pc[sel]
                    } else {
                        next_cont_pc[sel].wrapping_add(next_cont_size[sel] as u64)
                    };
                    if inst.pc != expected_next {
                        squash_req = DecodeSquashToFetchReq {
                            valid: true,
                            next_pc: expected_next,
                            seqnum: inst.seqnum,
                            tid: sel,
                        };
                        bpu_req = DecodeBPUCorrectionReq {
                            squash: true,
                            branch_mispredict: false,
                            branch_taken: inst.pred_taken || inst.is_uncond,
                            tid: sel,
                            bb_idx: inst.bb_idx,
                            next_pc: expected_next,
                            pc: inst.pc,
                            branch_type: inst.branch_type,
                            is_uncond: inst.is_uncond,
                            inst_size: if inst.inst_size == 2 { 0 } else { 1 },
                        };
                        next_status[sel] = DECODE_SQUASHING;
                        pb_head[sel] = 0;
                        pb_count[sel] = 0;
                        add_continuity_squashes = add_continuity_squashes.wrapping_add(1);
                        break;
                    }
                }

                // Early mispredict check (Spec §3.3).
                let mut early_misp = false;
                if let Some(flags) = flags_opt {
                    let is_ctrl =
                        flags.is_cond_control || flags.is_uncond_control || flags.is_branch;
                    if inst.pred_taken && !is_ctrl {
                        // Case 1: Control miss.
                        let corr = inst.pc.wrapping_add(inst.inst_size as u64);
                        squash_req = DecodeSquashToFetchReq {
                            valid: true,
                            next_pc: corr,
                            seqnum: inst.seqnum,
                            tid: sel,
                        };
                        bpu_req = DecodeBPUCorrectionReq {
                            squash: true,
                            branch_mispredict: false,
                            branch_taken: inst.pred_taken || inst.is_uncond,
                            tid: sel,
                            bb_idx: inst.bb_idx,
                            next_pc: corr,
                            pc: inst.pc,
                            branch_type: inst.branch_type,
                            is_uncond: inst.is_uncond,
                            inst_size: if inst.inst_size == 2 { 0 } else { 1 },
                        };
                        next_status[sel] = DECODE_SQUASHING;
                        pb_head[sel] = 0;
                        pb_count[sel] = 0;
                        early_misp = true;
                    } else if flags.is_direct_control
                        && (flags.is_uncond_control || inst.pred_taken)
                    {
                        // Case 2: Direct branch / uncond resteer.
                        if let Some(actual_target) =
                            pure::compute_branch_target(inst.pc, &flags, mach)
                        {
                            let uncond_flush = flags.is_uncond_control && !inst.pred_taken;
                            if actual_target != inst.pred_pc || uncond_flush {
                                squash_req = DecodeSquashToFetchReq {
                                    valid: true,
                                    next_pc: actual_target,
                                    seqnum: inst.seqnum,
                                    tid: sel,
                                };
                                bpu_req = DecodeBPUCorrectionReq {
                                    squash: true,
                                    branch_mispredict: true,
                                    branch_taken: inst.pred_taken || inst.is_uncond,
                                    tid: sel,
                                    bb_idx: inst.bb_idx,
                                    next_pc: actual_target,
                                    pc: inst.pc,
                                    branch_type: inst.branch_type,
                                    is_uncond: inst.is_uncond,
                                    inst_size: if inst.inst_size == 2 { 0 } else { 1 },
                                };
                                next_status[sel] = DECODE_SQUASHING;
                                pb_head[sel] = 0;
                                pb_count[sel] = 0;
                                early_misp = true;
                            }
                        }
                    }
                }

                if early_misp {
                    let mut dr_inst = pure::convert_to_dr(&inst);
                    dr_inst.seqnum = dr_inst.seqnum.wrapping_add(next_uop_seq_offset[sel]);
                    if dr_count[sel] < DR_CAP {
                        let tail = dr_head[sel].wrapping_add(dr_count[sel]) % DR_CAP;
                        dr_data[sel][tail] = dr_inst;
                        dr_count[sel] = dr_count[sel].wrapping_add(1);
                    }
                    break;
                }

                // Multi-cycle LMUL > 1 vector uop split computation.
                let mut cur_uop_idx = cur_uop_idx_init;
                let mut cur_uop_count = cur_uop_count_init;
                let mut cur_split_mode = cur_split_mode_init;
                let mut cur_vec_uop = crate::cl::lsq_v2::types::VEC_LSQ_UOP_EMPTY;
                let mut cur_vec_chunks: u8 = 1;
                let mut cur_vec_indexed = false;
                if inst.fault == 0
                    && ((mach & 0x7F) == 0x07 || (mach & 0x7F) == 0x27)
                    && { let f3 = (mach >> 12) & 0x7; f3 == 0 || f3 == 5 || f3 == 6 || f3 == 7 }
                {
                    let mut en_v = crate::isa::pure::default_enables(1, true);
                    en_v.sew = 32;
                    let dec_v = crate::isa::pure::decode_snapshot(mach, 1, true, en_v);
                    if dec_v.status == crate::isa::pure::DecodeStatus::DecodeAdmitted
                        && (dec_v.category == crate::isa::pure::Category::CatVecLoad
                            || dec_v.category == crate::isa::pure::Category::CatVecStore)
                        && self.csr_read.rdy()
                    {
                        let vt = self.csr_read.call((sel, 0xC21));
                        let vl_csr = self.csr_read.call((sel, 0xC20));
                        let vstart_csr = self.csr_read.call((sel, 0x008));
                        let (illegal, n_uops, chunks, is_idx) =
                            pure::vec_lsu_split_plan(dec_v.tag, dec_v.nf, dec_v.mem_size, vt);
                        cur_vec_chunks = chunks;
                        cur_vec_indexed = is_idx;
                        if !next_split_active[sel] && !illegal && n_uops > 1 {
                            cur_uop_idx = 0;
                            cur_uop_count = n_uops;
                            cur_split_mode = if is_idx { 11 } else { 0 };
                        }
                        if !illegal {
                            cur_vec_uop = pure::build_vec_lsq_uop(
                                dec_v.tag,
                                dec_v.category == crate::isa::pure::Category::CatVecLoad,
                                dec_v.nf,
                                dec_v.mem_size,
                                cur_uop_idx,
                                chunks,
                                vt,
                                vl_csr,
                                vstart_csr,
                            );
                        }
                    }
                } else if !next_split_active[sel] && inst.fault == 0 && (mach & 0x7F) == 0x57 {
                    let mut en_v = crate::isa::pure::default_enables(1, true);
                    en_v.sew = 32;
                    let dec_v = crate::isa::pure::decode_snapshot(mach, 1, true, en_v);
                    if dec_v.status == crate::isa::pure::DecodeStatus::DecodeAdmitted
                        && dec_v.category == crate::isa::pure::Category::CatVecCompute
                        && dec_v.tag != crate::isa::pure::Tag::TagVmvSx
                        && dec_v.tag != crate::isa::pure::Tag::TagVfmvSf
                        && self.csr_read.rdy()
                    {
                        let mut mode: u8 = match dec_v.tag {
                            crate::isa::pure::Tag::TagVmadcVvm
                            | crate::isa::pure::Tag::TagVmsbcVvm
                            | crate::isa::pure::Tag::TagVmadcVv
                            | crate::isa::pure::Tag::TagVmsbcVv
                            | crate::isa::pure::Tag::TagVmadcVxm
                            | crate::isa::pure::Tag::TagVmsbcVxm
                            | crate::isa::pure::Tag::TagVmadcVx
                            | crate::isa::pure::Tag::TagVmsbcVx
                            | crate::isa::pure::Tag::TagVmadcVim
                            | crate::isa::pure::Tag::TagVmadcVi
                            | crate::isa::pure::Tag::TagVmseqVv
                            | crate::isa::pure::Tag::TagVmsneVv
                            | crate::isa::pure::Tag::TagVmsltuVv
                            | crate::isa::pure::Tag::TagVmsltVv
                            | crate::isa::pure::Tag::TagVmsleuVv
                            | crate::isa::pure::Tag::TagVmsleVv
                            | crate::isa::pure::Tag::TagVmseqVx
                            | crate::isa::pure::Tag::TagVmsneVx
                            | crate::isa::pure::Tag::TagVmsltuVx
                            | crate::isa::pure::Tag::TagVmsltVx
                            | crate::isa::pure::Tag::TagVmsleuVx
                            | crate::isa::pure::Tag::TagVmsleVx
                            | crate::isa::pure::Tag::TagVmsgtuVx
                            | crate::isa::pure::Tag::TagVmsgtVx
                            | crate::isa::pure::Tag::TagVmseqVi
                            | crate::isa::pure::Tag::TagVmsneVi
                            | crate::isa::pure::Tag::TagVmsleuVi
                            | crate::isa::pure::Tag::TagVmsleVi
                            | crate::isa::pure::Tag::TagVmsgtuVi
                            | crate::isa::pure::Tag::TagVmsgtVi
                            | crate::isa::pure::Tag::TagVmfeqVv
                            | crate::isa::pure::Tag::TagVmfleVv
                            | crate::isa::pure::Tag::TagVmfltVv
                            | crate::isa::pure::Tag::TagVmfneVv
                            | crate::isa::pure::Tag::TagVmfeqVf
                            | crate::isa::pure::Tag::TagVmfleVf
                            | crate::isa::pure::Tag::TagVmfltVf
                            | crate::isa::pure::Tag::TagVmfneVf
                            | crate::isa::pure::Tag::TagVmfgtVf
                            | crate::isa::pure::Tag::TagVmfgeVf => 1,
                            crate::isa::pure::Tag::TagVwadduVv
                            | crate::isa::pure::Tag::TagVwaddVv
                            | crate::isa::pure::Tag::TagVwsubuVv
                            | crate::isa::pure::Tag::TagVwsubVv
                            | crate::isa::pure::Tag::TagVwmuluVv
                            | crate::isa::pure::Tag::TagVwmulsuVv
                            | crate::isa::pure::Tag::TagVwmulVv
                            | crate::isa::pure::Tag::TagVwmaccuVv
                            | crate::isa::pure::Tag::TagVwmaccVv
                            | crate::isa::pure::Tag::TagVwmaccsuVv
                            | crate::isa::pure::Tag::TagVwadduVx
                            | crate::isa::pure::Tag::TagVwaddVx
                            | crate::isa::pure::Tag::TagVwsubuVx
                            | crate::isa::pure::Tag::TagVwsubVx
                            | crate::isa::pure::Tag::TagVwmuluVx
                            | crate::isa::pure::Tag::TagVwmulsuVx
                            | crate::isa::pure::Tag::TagVwmulVx
                            | crate::isa::pure::Tag::TagVwmaccuVx
                            | crate::isa::pure::Tag::TagVwmaccVx
                            | crate::isa::pure::Tag::TagVwmaccsuVx
                            | crate::isa::pure::Tag::TagVwmaccusVx
                            | crate::isa::pure::Tag::TagVfwaddVv
                            | crate::isa::pure::Tag::TagVfwsubVv
                            | crate::isa::pure::Tag::TagVfwmulVv
                            | crate::isa::pure::Tag::TagVfwmaccVv
                            | crate::isa::pure::Tag::TagVfwnmaccVv
                            | crate::isa::pure::Tag::TagVfwmsacVv
                            | crate::isa::pure::Tag::TagVfwnmsacVv
                            | crate::isa::pure::Tag::TagVfwaddVf
                            | crate::isa::pure::Tag::TagVfwsubVf
                            | crate::isa::pure::Tag::TagVfwmulVf
                            | crate::isa::pure::Tag::TagVfwmaccVf
                            | crate::isa::pure::Tag::TagVfwnmaccVf
                            | crate::isa::pure::Tag::TagVfwmsacVf
                            | crate::isa::pure::Tag::TagVfwnmsacVf
                            | crate::isa::pure::Tag::TagVfwcvtXuFV
                            | crate::isa::pure::Tag::TagVfwcvtXFV
                            | crate::isa::pure::Tag::TagVfwcvtFXuV
                            | crate::isa::pure::Tag::TagVfwcvtFXV
                            | crate::isa::pure::Tag::TagVfwcvtFFV
                            | crate::isa::pure::Tag::TagVfwcvtRtzXuFV
                            | crate::isa::pure::Tag::TagVfwcvtRtzXFV => 2,
                            crate::isa::pure::Tag::TagVwadduWv
                            | crate::isa::pure::Tag::TagVwaddWv
                            | crate::isa::pure::Tag::TagVwsubuWv
                            | crate::isa::pure::Tag::TagVwsubWv
                            | crate::isa::pure::Tag::TagVwadduWx
                            | crate::isa::pure::Tag::TagVwaddWx
                            | crate::isa::pure::Tag::TagVwsubuWx
                            | crate::isa::pure::Tag::TagVwsubWx
                            | crate::isa::pure::Tag::TagVfwaddWv
                            | crate::isa::pure::Tag::TagVfwsubWv
                            | crate::isa::pure::Tag::TagVfwaddWf
                            | crate::isa::pure::Tag::TagVfwsubWf => 3,
                            crate::isa::pure::Tag::TagVnsrlWv
                            | crate::isa::pure::Tag::TagVnsraWv
                            | crate::isa::pure::Tag::TagVnclipuWv
                            | crate::isa::pure::Tag::TagVnclipWv
                            | crate::isa::pure::Tag::TagVnsrlWx
                            | crate::isa::pure::Tag::TagVnsraWx
                            | crate::isa::pure::Tag::TagVnclipuWx
                            | crate::isa::pure::Tag::TagVnclipWx
                            | crate::isa::pure::Tag::TagVnsrlWi
                            | crate::isa::pure::Tag::TagVnsraWi
                            | crate::isa::pure::Tag::TagVnclipuWi
                            | crate::isa::pure::Tag::TagVnclipWi
                            | crate::isa::pure::Tag::TagVfncvtXuFV
                            | crate::isa::pure::Tag::TagVfncvtXFV
                            | crate::isa::pure::Tag::TagVfncvtFXuV
                            | crate::isa::pure::Tag::TagVfncvtFXV
                            | crate::isa::pure::Tag::TagVfncvtFFV
                            | crate::isa::pure::Tag::TagVfncvtRodFFV
                            | crate::isa::pure::Tag::TagVfncvtRtzXuFV
                            | crate::isa::pure::Tag::TagVfncvtRtzXFV => 4,
                            crate::isa::pure::Tag::TagVzextVf2
                            | crate::isa::pure::Tag::TagVsextVf2 => 5,
                            crate::isa::pure::Tag::TagVzextVf4
                            | crate::isa::pure::Tag::TagVsextVf4 => 6,
                            crate::isa::pure::Tag::TagVzextVf8
                            | crate::isa::pure::Tag::TagVsextVf8 => 7,
                            crate::isa::pure::Tag::TagVredsumVs
                            | crate::isa::pure::Tag::TagVredandVs
                            | crate::isa::pure::Tag::TagVredorVs
                            | crate::isa::pure::Tag::TagVredxorVs
                            | crate::isa::pure::Tag::TagVredminuVs
                            | crate::isa::pure::Tag::TagVredminVs
                            | crate::isa::pure::Tag::TagVredmaxuVs
                            | crate::isa::pure::Tag::TagVredmaxVs
                            | crate::isa::pure::Tag::TagVwredsumuVs
                            | crate::isa::pure::Tag::TagVwredsumVs
                            | crate::isa::pure::Tag::TagVfredosumVs
                            | crate::isa::pure::Tag::TagVfredusumVs
                            | crate::isa::pure::Tag::TagVfredmaxVs
                            | crate::isa::pure::Tag::TagVfredminVs
                            | crate::isa::pure::Tag::TagVfwredosumVs
                            | crate::isa::pure::Tag::TagVfwredusumVs => 8,
                            crate::isa::pure::Tag::TagViotaM => 9,
                            crate::isa::pure::Tag::TagVmandMm
                            | crate::isa::pure::Tag::TagVmnandMm
                            | crate::isa::pure::Tag::TagVmandnMm
                            | crate::isa::pure::Tag::TagVmxorMm
                            | crate::isa::pure::Tag::TagVmorMm
                            | crate::isa::pure::Tag::TagVmnorMm
                            | crate::isa::pure::Tag::TagVmornMm
                            | crate::isa::pure::Tag::TagVmxnorMm
                            | crate::isa::pure::Tag::TagVmsbfM
                            | crate::isa::pure::Tag::TagVmsifM
                            | crate::isa::pure::Tag::TagVmsofM => 10,
                            crate::isa::pure::Tag::TagVslideupVx
                            | crate::isa::pure::Tag::TagVslideupVi
                            | crate::isa::pure::Tag::TagVslidedownVx
                            | crate::isa::pure::Tag::TagVslidedownVi
                            | crate::isa::pure::Tag::TagVslide1upVx
                            | crate::isa::pure::Tag::TagVslide1downVx
                            | crate::isa::pure::Tag::TagVrgatherVv
                            | crate::isa::pure::Tag::TagVrgatherVx
                            | crate::isa::pure::Tag::TagVrgatherVi
                            | crate::isa::pure::Tag::TagVfslide1upVf
                            | crate::isa::pure::Tag::TagVfslide1downVf => 12,
                            crate::isa::pure::Tag::TagVcompressVm => 13,
                            crate::isa::pure::Tag::TagVrgatherei16Vv => 14,
                            _ => 0,
                        };
                        let regs: u8 = if dec_v.tag == crate::isa::pure::Tag::TagVmvNrV {
                            (((mach.wrapping_shr(15)) & 0x7) as u8).wrapping_add(1)
                        } else {
                            let vtype_val = self.csr_read.call((sel, 0xC21));
                            let vill = (vtype_val >> 63) != 0;
                            let lmul_f = vtype_val & 0x7;
                            let sew_f = (vtype_val >> 3) & 0x7;
                            let base_regs: u8 = match lmul_f {
                                1 => 2,
                                2 => 4,
                                3 => 8,
                                _ => 1,
                            };
                            if vill || mode == 10 {
                                1
                            } else if mode == 12 || mode == 13 {
                                base_regs.wrapping_mul(base_regs)
                            } else if mode == 14 {
                                if sew_f == 0 {
                                    if lmul_f == 0 || lmul_f == 1 || lmul_f == 2 {
                                        mode = 16;
                                        base_regs.wrapping_mul(base_regs).wrapping_mul(2)
                                    } else {
                                        1
                                    }
                                } else if sew_f == 1 {
                                    mode = 12;
                                    base_regs.wrapping_mul(base_regs)
                                } else if sew_f == 2 {
                                    mode = 14;
                                    base_regs.wrapping_mul(base_regs)
                                } else if sew_f == 3 {
                                    mode = 15;
                                    base_regs.wrapping_mul(base_regs)
                                } else {
                                    1
                                }
                            } else if mode == 2 || mode == 3 || mode == 4 {
                                match lmul_f {
                                    0 => 2,
                                    1 => 4,
                                    2 => 8,
                                    _ => 1,
                                }
                            } else {
                                base_regs
                            }
                        };
                        if regs > 1 {
                            cur_uop_idx = 0;
                            cur_uop_count = regs;
                            cur_split_mode = mode;
                        }
                    }
                }
                let is_last = cur_uop_idx.wrapping_add(1) >= cur_uop_count;

                // True-NOP elimination & push to DR buffer.
                let is_true_nop = pure::is_true_nop(&inst);
                let mut dr_inst = pure::convert_to_dr(&inst);
                dr_inst.seqnum = dr_inst.seqnum.wrapping_add(next_uop_seq_offset[sel]);
                dr_inst.uop_idx = cur_uop_idx;
                dr_inst.is_last_uop = is_last;
                dr_inst.vec_uop = cur_vec_uop;
                dr_inst.vec_uop_count = cur_uop_count;
                if !is_last {
                    dr_inst.serialize_after = false;
                }
                if cur_uop_idx > 0 {
                    let k = cur_uop_idx as usize;
                    let (wg_shift, wg_mask): (usize, usize) = if cur_split_mode == 16 {
                        if cur_uop_count == 8 {
                            (1, 1)
                        } else if cur_uop_count == 32 {
                            (2, 3)
                        } else {
                            (0, 0)
                        }
                    } else if cur_uop_count == 4 {
                        (1, 1)
                    } else if cur_uop_count == 16 {
                        (2, 3)
                    } else if cur_uop_count == 64 {
                        (3, 7)
                    } else {
                        (0, 0)
                    };
                    let wg_dh: usize = k.wrapping_shr(wg_shift as u32);
                    let wg_d: usize = if cur_split_mode == 16 { wg_dh >> 1 } else { wg_dh };
                    let wg_s: usize = k & wg_mask;
                    let mut si = 0usize;
                    while si < dr_inst.num_srcs && si < crate::cl::params::MAX_SRC_REGS {
                        if dr_inst.flat_src_reg[si].reg_class == crate::cl::types::REG_CLASS_VEC {
                            let s_off: usize = if cur_split_mode == 2 {
                                k >> 1
                            } else if cur_split_mode == 3 || cur_split_mode == 4 {
                                if si == 0
                                    && dr_inst.num_srcs >= 2
                                    && dr_inst.flat_src_reg[1].reg_class == crate::cl::types::REG_CLASS_VEC
                                {
                                    k >> 1
                                } else {
                                    k
                                }
                            } else if cur_split_mode == 5 {
                                k >> 1
                            } else if cur_split_mode == 6 {
                                k >> 2
                            } else if cur_split_mode == 7 {
                                k >> 3
                            } else if cur_split_mode == 8 {
                                if si == 0 { 0 } else { k }
                            } else if cur_split_mode == 9 {
                                0
                            } else if cur_split_mode == 11 && cur_vec_indexed {
                                let ch = if cur_vec_chunks == 0 { 1usize } else { cur_vec_chunks as usize };
                                let ck = k.wrapping_rem(ch);
                                let deew = cur_vec_uop.eew;
                                let ieew = cur_vec_uop.idx_eew;
                                if si == 1 {
                                    // Index register vs2: share across multiple data chunks when idx_eew < eew.
                                    let sh: u32 = if ieew > 0 && deew > ieew {
                                        if deew == ieew.wrapping_mul(2) {
                                            1
                                        } else if deew == ieew.wrapping_mul(4) {
                                            2
                                        } else {
                                            3
                                        }
                                    } else {
                                        0
                                    };
                                    ck.wrapping_shr(sh)
                                } else {
                                    // Store data register vs3: share across multiple index chunks when idx_eew > eew.
                                    let sh: u32 = if ieew > deew && deew > 0 {
                                        if ieew == deew.wrapping_mul(2) {
                                            1
                                        } else if ieew == deew.wrapping_mul(4) {
                                            2
                                        } else {
                                            3
                                        }
                                    } else {
                                        0
                                    };
                                    let fld = k.wrapping_div(ch);
                                    let data_ch = ch.wrapping_shr(sh);
                                    let data_ch_nz = if data_ch == 0 { 1usize } else { data_ch };
                                    fld.wrapping_mul(data_ch_nz).wrapping_add(ck.wrapping_shr(sh))
                                }
                            } else if cur_split_mode == 12 {
                                if si == 0
                                    && dr_inst.num_srcs >= 2
                                    && dr_inst.flat_src_reg[1].reg_class == crate::cl::types::REG_CLASS_VEC
                                {
                                    wg_d
                                } else {
                                    wg_s
                                }
                            } else if cur_split_mode == 13 {
                                if si == 0 { 0 } else { wg_s }
                            } else if cur_split_mode == 14 {
                                if si == 0 { wg_d >> 1 } else { wg_s }
                            } else if cur_split_mode == 15 {
                                if si == 0 { wg_d >> 2 } else { wg_s }
                            } else if cur_split_mode == 16 {
                                if si == 0 { wg_dh } else { wg_s }
                            } else {
                                k
                            };
                            dr_inst.flat_src_reg[si].index =
                                (dr_inst.flat_src_reg[si].index.wrapping_add(s_off)) & 31;
                        }
                        si += 1;
                    }
                    if cur_split_mode != 1
                        && cur_split_mode != 8
                        && dr_inst.num_dests > 0
                        && dr_inst.flat_dest_reg[0].reg_class == crate::cl::types::REG_CLASS_VEC
                    {
                        let d_off: usize = if cur_split_mode == 4 {
                            k >> 1
                        } else if cur_split_mode == 11 && cur_vec_indexed {
                            let ch = if cur_vec_chunks == 0 { 1usize } else { cur_vec_chunks as usize };
                            let ck = k.wrapping_rem(ch);
                            let deew = cur_vec_uop.eew;
                            let ieew = cur_vec_uop.idx_eew;
                            let sh: u32 = if ieew > deew && deew > 0 {
                                if ieew == deew.wrapping_mul(2) {
                                    1
                                } else if ieew == deew.wrapping_mul(4) {
                                    2
                                } else {
                                    3
                                }
                            } else {
                                0
                            };
                            let fld = k.wrapping_div(ch);
                            let data_ch = ch.wrapping_shr(sh);
                            let data_ch_nz = if data_ch == 0 { 1usize } else { data_ch };
                            fld.wrapping_mul(data_ch_nz).wrapping_add(ck.wrapping_shr(sh))
                        } else if cur_split_mode >= 12 && cur_split_mode <= 16 {
                            wg_d
                        } else {
                            k
                        };
                        dr_inst.flat_dest_reg[0].index =
                            (dr_inst.flat_dest_reg[0].index.wrapping_add(d_off)) & 31;
                    }
                }
                if is_true_nop {
                    dr_inst.is_nop = true;
                }
                if dr_count[sel] < DR_CAP {
                    if TRACE_ENABLE
                        && cur_uop_count == 1
                        && !next_split_active[sel]
                        && inst.fault == 0
                        && dr_inst.op_class != OPCLASS_SIMD_ADD
                        && dr_inst.op_class != OPCLASS_VECTOR_CONFIG
                        && !dr_inst.vec_uop.isvec
                        && self.decoded_trace_install[tc_port].rdy()
                    {
                        let (is_ctrl, is_direct_control, is_uncond_control, direct_target, direct_target_valid) =
                            match flags_opt {
                                Some(fl) => {
                                    let ic = fl.is_cond_control || fl.is_uncond_control || fl.is_branch;
                                    let (dt, dtv) = if fl.is_direct_control {
                                        match pure::compute_branch_target(inst.pc, &fl, mach) {
                                            Some(t) => (t, true),
                                            None => (0, false),
                                        }
                                    } else {
                                        (0, false)
                                    };
                                    (ic, fl.is_direct_control, fl.is_uncond_control, dt, dtv)
                                }
                                None => (false, false, false, 0, false),
                            };
                        self.decoded_trace_install[tc_port].call(DecodedTraceEntry {
                            valid: true,
                            pc: inst.pc,
                            mach,
                            is_true_nop,
                            is_ctrl,
                            is_direct_control,
                            is_uncond_control,
                            direct_target,
                            direct_target_valid,
                            dr_template: dr_inst,
                        });
                    }
                    let tail = dr_head[sel].wrapping_add(dr_count[sel]) % DR_CAP;
                    dr_data[sel][tail] = dr_inst;
                    dr_count[sel] = dr_count[sel].wrapping_add(1);
                    count = count.wrapping_add(1);
                    if !is_last {
                        next_split_active[sel] = true;
                        next_split_inst[sel] = raw_inst;
                        next_split_uop_idx[sel] = cur_uop_idx.wrapping_add(1);
                        next_split_uop_count[sel] = cur_uop_count;
                        next_split_mode[sel] = cur_split_mode;
                        next_uop_seq_offset[sel] = next_uop_seq_offset[sel].wrapping_add(1);
                        break;
                    } else {
                        next_split_active[sel] = false;
                        next_split_uop_idx[sel] = 0;
                        next_split_uop_count[sel] = 0;
                        next_split_mode[sel] = 0;
                    }
                    if is_true_nop || inst.fault != 0 {
                        next_cont_valid[sel] = false;
                    } else {
                        next_cont_pc[sel] = inst.pc;
                        next_cont_size[sel] = inst.inst_size;
                        next_cont_pred_taken[sel] = inst.pred_taken;
                        next_cont_pred_pc[sel] = inst.pred_pc;
                        next_cont_valid[sel] = true;
                    }
                } else {
                    // DR buffer full: push back to PB tail and stop decoding.
                    let tail = pb_head[sel].wrapping_add(pb_count[sel]) % PB_CAP;
                    pb_data[sel][tail] = inst;
                    pb_count[sel] = pb_count[sel].wrapping_add(1);
                    break;
                }
            }
        }

        // Pull-model drain thread selection (Spec Change 7).
        if self.fetch_tid_not_empty.rdy() && self.decode_drain_sel.rdy() {
            let mut di = 0;
            while di < NT {
                let tid = next_rr_ptr.wrapping_add(di) % NT;
                let pb_reserve = if self.pending_fetch_req.valid() {
                    W.wrapping_mul(2)
                } else {
                    W
                };
                if self.fetch_tid_not_empty.call(tid)
                    && pb_count[tid].wrapping_add(pb_reserve) <= PB_CAP
                    && dr_count[tid].wrapping_add(W) <= DR_CAP
                    && !next_stalls_rename[tid]
                    && next_status[tid] != DECODE_SQUASHING
                {
                    self.decode_drain_sel.call(DecodeDrainSelReq {
                        tid_sel: tid,
                        tid_sel_valid: true,
                    });
                    break;
                }
                di += 1;
            }
        }

        // Commit-squash priority suppresses BPU correction on same-cycle commit squash.
        if bpu_req.squash && bpu_req.tid < NT && commit_squash_tid[bpu_req.tid] {
            bpu_req.squash = false;
            bpu_req.branch_mispredict = false;
            bpu_req.branch_taken = false;
            bpu_req.bb_idx = None;
            bpu_req.next_pc = 0;
        }

        // D16 rule 2: any squash/redirect invalidates continuity record.
        if squash_req.valid && squash_req.tid < NT {
            next_cont_valid[squash_req.tid] = false;
        }
        let mut ct = 0;
        while ct < NT {
            if commit_squash_tid[ct] {
                next_cont_valid[ct] = false;
            }
            ct += 1;
        }

        // ---- Phase 4: Status update ----
        let mut ut = 0;
        while ut < NT {
            if next_status[ut] == DECODE_RUNNING && pb_count[ut] == 0 && !next_split_active[ut] {
                next_status[ut] = DECODE_IDLE;
            }
            ut += 1;
        }

        // ---- Phase 5: Caller dispatch ----
        if self.decode_to_rename.rdy() {
            let mut drain_tid_opt: Option<usize> = None;
            let mut di = 0;
            while di < NT {
                let t = start.wrapping_add(di) % NT;
                if dr_count[t] > 0 && !next_stalls_rename[t] {
                    drain_tid_opt = Some(t);
                    break;
                }
                di += 1;
            }
            if let Some(drain_tid) = drain_tid_opt {
                let mut send_req = DecodeToRenameReq::<W> {
                    valid: [false; W],
                    insts: [DYN_INST_DR_EMPTY; W],
                    size: 0,
                };
                let n = if dr_count[drain_tid] < W {
                    dr_count[drain_tid]
                } else {
                    W
                };
                let mut k = 0;
                while k < n {
                    let idx = dr_head[drain_tid].wrapping_add(k) % DR_CAP;
                    let inst = dr_data[drain_tid][idx];
                    send_req.insts[k] = inst;
                    send_req.valid[k] = !inst.is_nop;
                    k += 1;
                }
                send_req.size = n;
                self.decode_to_rename.call(send_req);
                dr_head[drain_tid] = dr_head[drain_tid].wrapping_add(n) % DR_CAP;
                dr_count[drain_tid] = dr_count[drain_tid].wrapping_sub(n);
            }
        }
        if squash_req.valid && self.decode_squash_to_fetch.rdy() {
            self.decode_squash_to_fetch.call(squash_req);
        }
        if bpu_req.squash && self.decode_bpu_correction.rdy() {
            self.decode_bpu_correction.call(bpu_req);
        }

        self.next_step.set(DecodeStepDelta {
            next_status,
            next_stalls_rename,
            next_rr_ptr,
            next_tid_sel,
            next_tid_sel_valid,
            next_cont_pc,
            next_cont_size,
            next_cont_pred_taken,
            next_cont_pred_pc,
            next_cont_valid,
            add_continuity_squashes,
            next_pb_data: pb_data,
            next_pb_head: pb_head,
            next_pb_count: pb_count,
            next_dr_data: dr_data,
            next_dr_head: dr_head,
            next_dr_count: dr_count,
            next_split_active,
            next_split_inst,
            next_split_uop_idx,
            next_split_uop_count,
            next_split_mode,
            next_uop_seq_offset,
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        if let Some(d) = self.next_step.try_consume() {
            self.state_status = d.next_status;
            self.state_stalls_rename = d.next_stalls_rename;
            self.state_rr_ptr = d.next_rr_ptr;
            self.state_tid_sel = d.next_tid_sel;
            self.state_tid_sel_valid = d.next_tid_sel_valid;
            self.state_cont_pc = d.next_cont_pc;
            self.state_cont_size = d.next_cont_size;
            self.state_cont_pred_taken = d.next_cont_pred_taken;
            self.state_cont_pred_pc = d.next_cont_pred_pc;
            self.state_cont_valid = d.next_cont_valid;
            probe!(self.state_perf_continuity_squashes += d.add_continuity_squashes);
            self.state_pb_data = d.next_pb_data;
            self.state_pb_head = d.next_pb_head;
            self.state_pb_count = d.next_pb_count;
            self.state_dr_data = d.next_dr_data;
            self.state_dr_head = d.next_dr_head;
            self.state_dr_count = d.next_dr_count;
            self.state_split_active = d.next_split_active;
            self.state_split_inst = d.next_split_inst;
            self.state_split_uop_idx = d.next_split_uop_idx;
            self.state_split_uop_count = d.next_split_uop_count;
            self.state_split_mode = d.next_split_mode;
            self.state_uop_seq_offset = d.next_uop_seq_offset;
            self.state_fetch_req_valid = false;
        }
        if let Some(freq) = self.pending_fetch_req.try_consume() {
            self.state_fetch_req_valid = true;
            self.state_fetch_req = freq;
        }
        if let Some((tid, n)) = self.pending_dr_pop.try_consume() {
            if tid < NT {
                let actual = if n < self.state_dr_count[tid] {
                    n
                } else {
                    self.state_dr_count[tid]
                };
                self.state_dr_head[tid] = self.state_dr_head[tid].wrapping_add(actual) % DR_CAP;
                self.state_dr_count[tid] = self.state_dr_count[tid].wrapping_sub(actual);
            }
        }
    }
}

// ---- Phase 1N: Decode Static Template Split, Dynamic Checks & Live Vector Expansion ----
// Decode_Block_Spec.md §§1–2.1:
// - Separates static 112-bit `TraceTemplate` generation from dynamic checks
//   (stream continuity before early mispredict, last-halfword keys, true no-op
//   absorption, verified direct unconditional target check for Rename §2, and
//   live `vtype`/`vl`/`vstart` vector expansion across stalls).
// - Routes faults, fences, serializing ops, vsetvl, and unsupported forms through
//   ordinary service (`trace_eligible = false`).

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct DecodeDynInput {
    pub valid: bool,
    pub from_trace: bool,
    pub pc: u64,
    pub inst: u32,
    pub is_32bit: bool,
    pub delivered_next_pc: u64,
    pub decoded_direct_target: u64,
    pub is_direct_uncond: bool,
    pub is_cond_branch: bool,
    pub is_indirect: bool,
    pub is_fp: bool,
    pub is_vector: bool,
    pub is_serializing_or_fence: bool,
    pub is_vsetvl: bool,
    pub fault: bool,
    pub rd_is_x0_alu: bool,
    pub vector_uops: u8,
    pub template: crate::cl::types::TraceTemplate,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct DecodeDynOutput {
    pub valid: bool,
    pub trace_eligible: bool,
    pub continuity_discontinuity: bool,
    pub early_mispredict: bool,
    pub direct_target_verified: bool,
    pub absorbed_true_nop: bool,
    pub last2_key: u64,
    pub uop_count: u8,
    pub template: crate::cl::types::TraceTemplate,
}

#[cl_component]
pub struct DecodeTemplateSplitCL {
    #[state(default = 0)]
    pub expected_next_pc: u64,
    #[state(default = false)]
    pub expected_pc_valid: bool,
    #[state(default = 0)]
    pub live_vl: u16,
    #[state(default = 0)]
    pub live_vtype: u64,
    #[state(default = false)]
    pub vec_exp_active: bool,
    #[state(default = 0)]
    pub vec_exp_idx: u8,
    #[state(default = 0)]
    pub vec_exp_total: u8,
    #[state(default = 0)]
    pub vec_exp_pc: u64,

    #[pending(vis = bypass)]
    pending_set_expected_pc: ratchet::Pending<u64>,
    #[pending(vis = bypass)]
    pending_set_vec_state: ratchet::Pending<(u16, u64)>,
    #[pending(vis = bypass)]
    pending_start_vec: ratchet::Pending<(u64, u8)>,
    #[pending(vis = bypass)]
    pending_accept_vec_uops: ratchet::Pending<u8>,
    #[pending(vis = bypass)]
    pending_squash: ratchet::Pending<bool>,
}

impl DecodeTemplateSplitCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl DecodeTemplateSplitCL {
    /// Evaluate dynamic checks identically for ordinary Decode and TraceCache sources (Decode §1.1).
    /// Runs D16 stream continuity BEFORE early-mispredict detection!
    #[callee(vis = bypass)]
    pub fn check_dynamic(&mut self, inp: DecodeDynInput) -> DecodeDynOutput {
        let mut out = DecodeDynOutput {
            valid: inp.valid,
            trace_eligible: false,
            continuity_discontinuity: false,
            early_mispredict: false,
            direct_target_verified: false,
            absorbed_true_nop: false,
            last2_key: if inp.is_32bit {
                inp.pc.wrapping_add(2)
            } else {
                inp.pc
            },
            uop_count: 1,
            template: inp.template,
        };
        if !inp.valid {
            return out;
        }
        // Static/dynamic trace eligibility (Decode §1).
        out.trace_eligible = !inp.fault && !inp.is_serializing_or_fence && !inp.is_vsetvl;

        // 1. Stream continuity check MUST precede early branch correction (Decode §1.1 / ADR-0052 D16).
        if self.expected_pc_valid && inp.pc != self.expected_next_pc {
            out.continuity_discontinuity = true;
            return out;
        }

        // 2. True no-op absorption (rd == x0 ALU-class).
        if inp.rd_is_x0_alu && !inp.fault {
            out.absorbed_true_nop = true;
            out.uop_count = 0;
            return out;
        }

        // 3. Direct unconditional target verification (Decode §1.1 -> Rename §2).
        if inp.is_direct_uncond {
            if inp.delivered_next_pc == inp.decoded_direct_target {
                out.direct_target_verified = true;
            } else {
                out.early_mispredict = true;
            }
        }

        // 4. Live vector expansion count from current vl/vtype.
        if inp.is_vector {
            out.uop_count = if self.live_vl == 0 {
                0
            } else if inp.vector_uops > 0 {
                inp.vector_uops
            } else {
                1
            };
        }

        out
    }

    #[callee(vis = bypass)]
    pub fn set_expected_pc(&mut self, pc: u64) {
        self.pending_set_expected_pc.set(pc);
    }

    #[callee(vis = bypass)]
    pub fn update_vec_state(&mut self, vl: u16, vtype: u64) {
        self.pending_set_vec_state.set((vl, vtype));
    }

    #[callee(vis = bypass)]
    pub fn start_vector_expansion(&mut self, pc: u64, total_uops: u8) {
        self.pending_start_vec.set((pc, total_uops));
    }

    #[callee(vis = bypass)]
    pub fn accept_vector_uops(&mut self, accepted: u8) {
        self.pending_accept_vec_uops.set(accepted);
    }

    #[callee(vis = bypass)]
    pub fn squash(&mut self) {
        self.pending_squash.set(true);
    }

    #[commit]
    pub fn commit(&mut self) {
        if self.pending_squash.try_consume().unwrap_or(false) {
            self.vec_exp_active = false;
            self.vec_exp_idx = 0;
            self.vec_exp_total = 0;
            self.expected_pc_valid = false;
            let _ = self.pending_start_vec.try_consume();
            let _ = self.pending_accept_vec_uops.try_consume();
            return;
        }
        if let Some(pc) = self.pending_set_expected_pc.try_consume() {
            self.expected_next_pc = pc;
            self.expected_pc_valid = true;
        }
        if let Some((vl, vtype)) = self.pending_set_vec_state.try_consume() {
            self.live_vl = vl;
            self.live_vtype = vtype;
        }
        if let Some((pc, total)) = self.pending_start_vec.try_consume() {
            self.vec_exp_active = total > 0;
            self.vec_exp_idx = 0;
            self.vec_exp_total = total;
            self.vec_exp_pc = pc;
        }
        if let Some(acc) = self.pending_accept_vec_uops.try_consume() {
            if self.vec_exp_active {
                let next = self.vec_exp_idx.saturating_add(acc);
                if next >= self.vec_exp_total {
                    self.vec_exp_active = false;
                    self.vec_exp_idx = self.vec_exp_total;
                } else {
                    self.vec_exp_idx = next;
                }
            }
        }
    }
}

// ---- Phase 2F: Decode Source Arbitration & Observation Emitter (Decode §§2–4) ----
// Selects the oldest unserved source (ordinary vs trace), enforces single-source
// append per cycle, allows switching without draining the delivery queue, preserves
// active vector expansion across stalls, and emits TCT observations on accepted appends
// (counting each original instruction once; later squash preserves earned updates).

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct DecodeArbOffer {
    pub valid: bool,
    pub ord_ready: bool,
    pub ord_age: u32,
    pub ord_count: u8,
    pub trace_ready: bool,
    pub trace_age: u32,
    pub trace_count: u8,
    pub trace_orig_last_uops: u8,
    pub trace_tct_index: u16,
    pub dq_free_credits: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct DecodeArbResult {
    pub valid: bool,
    pub selected_trace: bool,
    pub selected_ord: bool,
    pub appended_count: u8,
    pub emitted_feedback: crate::cl::types::TctFeedbackBundle,
}

const DECODE_ARB_RESULT_EMPTY: DecodeArbResult = DecodeArbResult {
    valid: false,
    selected_trace: false,
    selected_ord: false,
    appended_count: 0,
    emitted_feedback: crate::cl::types::TCT_FEEDBACK_BUNDLE_EMPTY,
};

#[cl_component]
pub struct DecodeArbCL<const THRESHOLD: u8 = 8> {
    #[state(default = false)]
    pub in_trace_run: bool,
    #[state(default = false)]
    pub obs_active: bool,
    #[state(default = 0)]
    pub obs_tct_index: u16,
    #[state(default = 0)]
    pub obs_orig_count: u8,
    #[state(default = DECODE_ARB_RESULT_EMPTY)]
    pub last_result: DecodeArbResult,
    #[state(default = 0)]
    pub earned_rewards: u64,
    #[state(default = 0)]
    pub earned_penalties: u64,

    #[pending(vis = bypass)]
    pending_offer: ratchet::Pending<DecodeArbOffer>,
    #[pending(vis = bypass)]
    pending_squash: ratchet::Pending<bool>,
}

impl<const THRESHOLD: u8> DecodeArbCL<THRESHOLD> {
    pub fn construct() -> Self {
        assert!(THRESHOLD >= 1);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const THRESHOLD: u8> DecodeArbCL<THRESHOLD> {
    #[callee(vis = bypass)]
    pub fn offer_sources(&mut self, offer: DecodeArbOffer) {
        if offer.valid {
            self.pending_offer.set(offer);
        }
    }

    #[callee(vis = bypass)]
    pub fn squash(&mut self) {
        self.pending_squash.set(true);
    }

    #[commit]
    pub fn apply(&mut self) {
        self.last_result = DecodeArbResult {
            valid: false,
            selected_trace: false,
            selected_ord: false,
            appended_count: 0,
            emitted_feedback: crate::cl::types::TCT_FEEDBACK_BUNDLE_EMPTY,
        };

        // Simultaneous cancellation wins without negative observation; preserves earlier earned updates.
        if self.pending_squash.try_consume().unwrap_or(false) {
            self.in_trace_run = false;
            self.obs_active = false;
            self.obs_orig_count = 0;
            let _ = self.pending_offer.try_consume();
            return;
        }

        if let Some(off) = self.pending_offer.try_consume() {
            // Select strictly oldest ready source (older ordinary beats younger trace and vice versa).
            let pick_trace = if off.trace_ready && off.ord_ready {
                off.trace_age < off.ord_age
            } else {
                off.trace_ready
            };
            let pick_ord = if off.trace_ready && off.ord_ready {
                off.ord_age <= off.trace_age
            } else {
                off.ord_ready
            };

            if pick_trace && off.trace_count > 0 && off.dq_free_credits >= off.trace_count {
                if !self.in_trace_run {
                    self.in_trace_run = true;
                    self.obs_active = true;
                    self.obs_tct_index = off.trace_tct_index;
                    self.obs_orig_count = 0;
                }
                let mut fb = crate::cl::types::TCT_FEEDBACK_BUNDLE_EMPTY;
                if self.obs_active && off.trace_orig_last_uops > 0 {
                    let sum = self.obs_orig_count.saturating_add(off.trace_orig_last_uops);
                    self.obs_orig_count = if sum >= THRESHOLD { THRESHOLD } else { sum };
                    if self.obs_orig_count >= THRESHOLD {
                        fb = crate::cl::types::TctFeedbackBundle {
                            valid: true,
                            tid: 0,
                            index: self.obs_tct_index,
                            reward: true,
                            clear_retry: true,
                        };
                        self.obs_active = false;
                        self.earned_rewards = self.earned_rewards.wrapping_add(1);
                    }
                }
                self.last_result = DecodeArbResult {
                    valid: true,
                    selected_trace: true,
                    selected_ord: false,
                    appended_count: off.trace_count,
                    emitted_feedback: fb,
                };
            } else if pick_ord && off.ord_count > 0 && off.dq_free_credits >= off.ord_count {
                let mut fb = crate::cl::types::TCT_FEEDBACK_BUNDLE_EMPTY;
                if self.in_trace_run {
                    self.in_trace_run = false;
                    if self.obs_active {
                        fb = crate::cl::types::TctFeedbackBundle {
                            valid: true,
                            tid: 0,
                            index: self.obs_tct_index,
                            reward: false,
                            clear_retry: false,
                        };
                        self.obs_active = false;
                        self.obs_orig_count = 0;
                        self.earned_penalties = self.earned_penalties.wrapping_add(1);
                    }
                }
                self.last_result = DecodeArbResult {
                    valid: true,
                    selected_trace: false,
                    selected_ord: true,
                    appended_count: off.ord_count,
                    emitted_feedback: fb,
                };
            }
        }
    }
}
