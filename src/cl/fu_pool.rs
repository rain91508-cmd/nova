//! FUPoolCL: 5-cluster fully-pipelined Functional Unit Pool (Phase B compute
//! owner), converted from `fu_pool_cl.py` (`FUPool_Block_Spec.md`).
//!
//! Architecture & invariants:
//! - 5 separated clusters (`CLUSTER_INT`, `CLUSTER_FLOAT`, `CLUSTER_BRANCH`,
//!   `CLUSTER_VECTOR`, `CLUSTER_MEM`) with per-cluster shift-register pipelines
//!   (`in_flight < op_latency` allocation gate, round-robin `get_unit`).
//! - Execute-time legality & compute pipeline (`pure::compute_bundle`):
//!   * Squashed bypass (Q12 fast-path `fu_real_complete` for non-STA/STD/AMO/SC;
//!     includes LDA per P3 round 4).
//!   * `mstatus.FS == OFF` illegal-instruction trap (FP ops + FP CSRs).
//!   * `mstatus.TVM == 1` S-mode `sfence.vma` / `satp` illegal-instruction trap.
//!   * ADR-0040 Mechanism-1 `TrapUpdateSet` generation for MRET/SRET (using
//!     `csr_file::pure::legalize_mstatus_storage`) and V-2.6 `vsetvl` (`vl`/`vtype`).
//!   * `misa.C == 0` MRET `mepc[1]` mask & misaligned branch/jump target trap
//!     (`FAULT_MISALIGNED_FETCH`).
//!   * D8 FP16/FP32 NaN-boxing (read unbox & write NaN-box) + D9 `fflags` accrual.
//!   * `misa` WARL legalization (`csr_file::pure::legalize_misa_storage`).
//!   * F1 per-class `tval` stamping & MCONTROL/MCONTROL6 hardware breakpoint
//!     triggers (timing=before, suppresses branch mispredict on trigger match).
//! - Completion routing (`up_fire_completions`):
//!   * ADR-0030 direct LSQ handoff (`LDA` / `STA` / `AMO` / `SC` + vector LSU
//!     payloads); faulted mem ops route to WB (`fu_complete`) instead of LSQ.
//!   * ADR-0033 §9/§10 `fu_real_complete` + `sb_set_reg` (suppressed when
//!     squashed; skipped for normal LDA/STA/STD/AMO/SC).
//!   * Registered Q12 fast-path `fu_real_complete` drain.
//! - P7 position-domain `ic_squash` with Q16 `fu_early_complete` on boundary
//!   match and lazy-squash marking across `pending_compute`, `state_complete`,
//!   and multi-cycle `state_pipeline` stages.

use crate::cl::csr_file::pure::misa_seed_for_num_arch_int_regs;
use crate::cl::params::{
    CLUSTER_BRANCH, CLUSTER_FLOAT, CLUSTER_INT, CLUSTER_MEM, CLUSTER_VECTOR, MAX_DEST_REGS,
    MAX_OP_LATENCY, NUM_ARCH_INT_REGS, NUM_CLUSTERS, NUM_FUS_BRANCH, NUM_FUS_FLOAT, NUM_FUS_INT,
    NUM_FUS_MEM, NUM_FUS_VECTOR,
};
use crate::cl::types::{
    FUAllocResp, FUCompleteBundle, FUEarlyCompleteMsg, FUOpClass, FUOperandReq, FUPoolSquashReq,
    LSQExecLoadReq, LSQExecStoreReq, LSQExecVecLoadReq, LSQExecVecStoreReq, MemUopType,
    VecLsuPayload, FU_COMPLETE_EMPTY, VEC_LSU_PAYLOAD_EMPTY,
};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Pending, PendingBatch};

pub const MAX_FAST_PATH_COMPLETES: usize = 64;

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct FUPipelineSlot {
    pub bundle: FUCompleteBundle<MAX_DEST_REGS>,
    pub uop_type: MemUopType,
    pub vec_is_lsu: bool,
    pub vec_payload: VecLsuPayload,
    pub vec_base_vaddr: u64,
    pub vec_stride: i64,
    pub vec_idx_operand: u128,
    pub vec_vma_mask: u16,
    pub vec_bytes: [u8; 16],
    pub vec_priv_mode: u8,
}

pub const FU_PIPELINE_SLOT_EMPTY: FUPipelineSlot = FUPipelineSlot {
    bundle: FU_COMPLETE_EMPTY,
    uop_type: MemUopType::None,
    vec_is_lsu: false,
    vec_payload: VEC_LSU_PAYLOAD_EMPTY,
    vec_base_vaddr: 0,
    vec_stride: 0,
    vec_idx_operand: 0,
    vec_vma_mask: 0xFFFF,
    vec_bytes: [0u8; 16],
    vec_priv_mode: 3,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct ClusterCfg<const MAX_FUS: usize> {
    num_fus: usize,
    latencies: [usize; MAX_FUS],
    op_masks: [u32; MAX_FUS],
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{FUPipelineSlot, FU_PIPELINE_SLOT_EMPTY};
    use crate::cl::csr_file::{
        FP_FCSR, FP_FFLAGS, FP_FRM, TRAP_IDX_MSTATUS, TRAP_IDX_PRV, TRAP_IDX_VCSR, TRAP_IDX_VL, TRAP_IDX_VTYPE,
        TRIGGER_TYPE_MCONTROL, TRIGGER_TYPE_MCONTROL6,
    };
    use crate::cl::params::{
        FLAT_INDEX_BASE_FFLAGS, FLAT_INDEX_BASE_FLOAT, FLAT_INDEX_BASE_MISC, FLAT_INDEX_BASE_VEC,
        MAX_DEST_REGS,
    };
    use crate::cl::types::{
        FUOpClass, FUOperandReq, InstCategory, InstSnapshot, InstSpecialClass, MMUFence,
        MMUFenceScope, MemUopType, FAULT_BREAKPOINT, FAULT_ECALL_M, FAULT_ECALL_S, FAULT_ECALL_U,
        FAULT_ILLEGAL_INSTRUCTION, FAULT_MISALIGNED_FETCH, MMU_FENCE_HFENCE_GVMA,
        MMU_FENCE_HFENCE_VVMA, MMU_FENCE_SFENCE_VMA, PRV_M, PRV_S, PRV_U, TRAP_UPDATE_EMPTY,
    };

    pub fn op_bit(op: FUOpClass) -> u32 {
        1u32.wrapping_shl(op as u32)
    }

    pub fn u128_to_le_bytes_16(v: u128) -> [u8; 16] {
        let mut out = [0u8; 16];
        let mut i = 0usize;
        while i < 16 {
            out[i] = (v.wrapping_shr((i.wrapping_mul(8)) as u32) & 0xFF) as u8;
            i = i.wrapping_add(1);
        }
        out
    }

    pub fn slice_vma_mask(mask_128: u128, vm: bool, sew: u8, chunk_idx: u8) -> u16 {
        if vm {
            return 0xFFFF;
        }
        let s = if sew >= 8 { sew as usize } else { 8usize };
        let elems = 128usize.wrapping_div(s);
        let shift = (chunk_idx as usize).wrapping_mul(elems);
        if shift < 128 {
            (mask_128.wrapping_shr(shift as u32) & 0xFFFF) as u16
        } else {
            0u16
        }
    }

    pub fn is_mem_skip(uop: MemUopType) -> bool {
        uop == MemUopType::Lda
            || uop == MemUopType::Sta
            || uop == MemUopType::Std
            || uop == MemUopType::Amo
            || uop == MemUopType::Sc
    }

    pub fn is_store_dealloc_at_issue(uop: MemUopType) -> bool {
        uop == MemUopType::Sta || uop == MemUopType::Std
    }

    /// D8 read-side NaN-boxing unbox (FLEN=64).
    pub fn nan_unbox_fp(val: u64, width: u8) -> u64 {
        if width == 32 {
            if (val.wrapping_shr(32) & 0xFFFF_FFFF) != 0xFFFF_FFFF {
                0x7FC0_0000
            } else {
                val & 0xFFFF_FFFF
            }
        } else if width == 16 {
            if (val.wrapping_shr(16) & 0xFFFF_FFFF_FFFF) != 0xFFFF_FFFF_FFFF {
                0x7E00
            } else {
                val & 0xFFFF
            }
        } else {
            val
        }
    }

    /// F1 tval encoding for illegal instruction (16-bit RVC masked to low half).
    pub fn tval_insn_encoding(mach_inst: u32) -> u64 {
        if (mach_inst & 0x3) != 0x3 {
            (mach_inst & 0xFFFF) as u64
        } else {
            mach_inst as u64
        }
    }

    /// MCONTROL / MCONTROL6 hardware breakpoint match (timing=before).
    pub fn trigger_match_fault(
        inst: &InstSnapshot,
        eff_addr: u64,
        uop_type: MemUopType,
    ) -> (u64, u64) {
        let priv_mode = inst.priv_mode;
        let pc = inst.pc;
        let is_load = uop_type == MemUopType::Lda || uop_type == MemUopType::Amo;
        let is_store = uop_type == MemUopType::Sta || uop_type == MemUopType::Sc;

        let mut i = 0;
        while i < inst.trigger_snapshot.len() {
            let slot = inst.trigger_snapshot[i];
            let tdata1 = slot.tdata1;
            let ty = tdata1.wrapping_shr(60) & 0xF;
            if ty == TRIGGER_TYPE_MCONTROL || ty == TRIGGER_TYPE_MCONTROL6 {
                let mode_ok = if priv_mode == PRV_U {
                    (tdata1.wrapping_shr(3) & 1) != 0
                } else if priv_mode == PRV_S {
                    (tdata1.wrapping_shr(4) & 1) != 0
                } else if priv_mode == PRV_M {
                    (tdata1.wrapping_shr(6) & 1) != 0
                } else {
                    false
                };
                let action = tdata1.wrapping_shr(12) & 0xF;
                if mode_ok && action == 0 {
                    let execute = (tdata1.wrapping_shr(2) & 1) != 0;
                    let store = (tdata1.wrapping_shr(1) & 1) != 0;
                    let load = (tdata1 & 1) != 0;
                    let tdata2 = slot.tdata2;
                    if execute && pc == tdata2 {
                        return (FAULT_BREAKPOINT, pc);
                    }
                    if is_load && load && eff_addr == tdata2 {
                        return (FAULT_BREAKPOINT, eff_addr);
                    }
                    if is_store && store && eff_addr == tdata2 {
                        return (FAULT_BREAKPOINT, eff_addr);
                    }
                }
            }
            i += 1;
        }
        (0, 0)
    }

    /// Execute-time compute + legality pipeline (`fu_pool_cl.py::_fu_operand_impl`).
    pub fn priv_from_u8(p: u8) -> crate::isa::pure::Priv {
        match p {
            0 => crate::isa::pure::Priv::PrivU,
            1 => crate::isa::pure::Priv::PrivS,
            _ => crate::isa::pure::Priv::PrivM,
        }
    }

    pub fn priv_to_u8(p: crate::isa::pure::Priv) -> u8 {
        match p {
            crate::isa::pure::Priv::PrivU | crate::isa::pure::Priv::PrivVu => PRV_U,
            crate::isa::pure::Priv::PrivS | crate::isa::pure::Priv::PrivVs => PRV_S,
            crate::isa::pure::Priv::PrivM => PRV_M,
        }
    }

    pub fn sys_state_from_inst(inst: &InstSnapshot, misa_default: u64) -> crate::isa::pure::SysState {
        let mut en = crate::isa::pure::default_enables(1, true);
        let pre_fs = (inst.mstatus_pre.wrapping_shr(13)) & 0x3;
        let eff_fs = if pre_fs != 0 { pre_fs } else { (inst.mstatus_fs as u64) & 0x3 };
        let fs_on = eff_fs != 0;
        en.cur.f = en.hs.f && fs_on;
        en.cur.d = en.hs.d && en.cur.f;
        en.cur.zfh = en.hs.zfh && en.cur.f;
        en.cur.zfhmin = (en.hs.zfhmin && en.cur.f) || en.cur.zfh;
        en.cur.zfa = en.hs.zfa && en.cur.f;
        let vs_on = ((inst.mstatus_pre.wrapping_shr(9)) & 0x3) != 0;
        en.cur.v = en.hs.v && vs_on;
        let mut sys = crate::isa::pure::sys_state_zero(en, priv_from_u8(inst.priv_mode));
        sys.pc = inst.pc;
        sys.misa = crate::isa::pure::Misa { bits: misa_default };
        sys.mstatus = crate::isa::pure::Mstatus { bits: inst.mstatus_pre | eff_fs.wrapping_shl(13) };
        sys.medeleg = crate::isa::pure::Medeleg { bits: inst.medeleg_pre };
        sys.mtvec = crate::isa::pure::Mtvec { bits: inst.mtvec_pre };
        sys.stvec = crate::isa::pure::Mtvec { bits: inst.stvec_pre };
        sys.mepc = inst.mepc;
        sys.sepc = inst.sepc;
        sys.jvt = inst.jvt;
        sys.vl = (inst.old_vl & 0xFF) as u8;
        sys.vtype = crate::isa::pure::Vtype { bits: inst.old_vtype };
        sys.vcsr = crate::isa::pure::Vcsr { bits: inst.old_vcsr };
        sys
    }

    pub fn compute_slot(req: &FUOperandReq, misa_default: u64) -> FUPipelineSlot {
        let mut slot = FU_PIPELINE_SLOT_EMPTY;
        slot.uop_type = req.uop_type;
        let b = &mut slot.bundle;
        b.valid = true;
        b.seqnum = req.seqnum;
        b.rob_idx = req.rob_idx;
        b.rob_gen = req.rob_gen;
        b.alloc_no = req.alloc_no as u64;
        b.sre_id = req.sre_id;
        b.tid = req.inst.tid;
        b.wbinfo = req.wbinfo;
        b.lq_idx = req.lq_idx;
        b.sq_idx = req.sq_idx;

        if req.squashed {
            b.squashed = true;
            b.dest_count = 0;
            return slot;
        }

        b.squashed = false;
        b.dest_count = req.dest_count;

        let inst = &req.inst;
        let rs1 = req.operands_data[0] as u64;
        let rs2 = req.operands_data[1] as u64;
        let rs3 = req.operands_data[2] as u64;
        let fflags_src_idx = if inst.num_src_regs > 0 {
            inst.num_src_regs.wrapping_sub(1)
        } else {
            0
        };
        let fflags_cur = if inst.category == InstCategory::VecAluVv {
            req.operands_data[8] as u64
        } else if fflags_src_idx < req.operands_data.len() {
            req.operands_data[fflags_src_idx] as u64
        } else {
            0
        };
        let mut rd_val: u128 = 0;
        let mut eff_addr: u64 = 0;
        let mut fault_detect = inst.fault != 0;
        let mut fault_type = inst.fault;
        let mut trap_detect = false;
        let mut trap_type: u8 = 0; // 3 = MRET, 4 = SRET
        let mut branch_taken = false;
        let mut actual_target: u64 = 0;
        let mut new_csr_val: u64 = rs1;
        let mut fp_flags: u8 = 0;

        // Core category execution (use Sail-generated phased ISA when mach_inst != 0).
        let mut isa_handled = false;
        if !fault_detect && inst.mach_inst != 0 {
            let mut en_dec = crate::isa::pure::default_enables(1, true);
            en_dec.sew = 32;
            let dec = crate::isa::pure::decode_snapshot(inst.mach_inst, 1, true, en_dec);
            if dec.status == crate::isa::pure::DecodeStatus::DecodeAdmitted {
                match dec.category {
                    crate::isa::pure::Category::CatIntAluRr => {
                        match crate::isa::pure::compute_int_alu_rr(
                            dec.tag,
                            crate::isa::pure::IntAluRrOperands {
                                src_val_0: rs1,
                                src_val_1: rs2,
                                word: inst.mach_inst,
                            },
                        ) {
                            Ok(v) => {
                                rd_val = v.result_0 as u128;
                            }
                            Err(_) => {
                                fault_detect = true;
                                fault_type = FAULT_ILLEGAL_INSTRUCTION;
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatIntAluRi => {
                        match crate::isa::pure::compute_int_alu_ri(
                            dec.tag,
                            crate::isa::pure::IntAluRiOperands {
                                src_val_0: rs1,
                                imm: dec.imm,
                                word: inst.mach_inst,
                            },
                        ) {
                            Ok(v) => {
                                rd_val = v.result_0 as u128;
                            }
                            Err(_) => {
                                fault_detect = true;
                                fault_type = FAULT_ILLEGAL_INSTRUCTION;
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatLuiAuipc => {
                        match crate::isa::pure::compute_lui_auipc(
                            dec.tag,
                            crate::isa::pure::LuiAuipcOperands {
                                pc_val: inst.pc,
                                imm: dec.imm,
                                word: inst.mach_inst,
                            },
                        ) {
                            Ok(v) => {
                                rd_val = v.result_0 as u128;
                            }
                            Err(_) => {
                                fault_detect = true;
                                fault_type = FAULT_ILLEGAL_INSTRUCTION;
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatIntAluCmMv => {
                        match crate::isa::pure::compute_int_alu_cm_mv(
                            dec.tag,
                            crate::isa::pure::IntAluCmMvOperands {
                                src_val_0: rs1,
                                src_val_1: rs2,
                                word: inst.mach_inst,
                            },
                        ) {
                            Ok(v) => {
                                rd_val = v.result_0 as u128;
                            }
                            Err(_) => {
                                fault_detect = true;
                                fault_type = FAULT_ILLEGAL_INSTRUCTION;
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatBranch => {
                        b.is_branch = true;
                        match crate::isa::pure::compute_branch(
                            dec.tag,
                            crate::isa::pure::BranchOperands {
                                src_val_0: rs1,
                                src_val_1: rs2,
                                pc_val: inst.pc,
                                npc_val: inst.npc,
                                imm: dec.imm,
                                zca_enabled: inst.misa_c != 0,
                                word: inst.mach_inst,
                            },
                        ) {
                            Ok(v) => {
                                branch_taken = v.branch_taken;
                                actual_target = v.new_npc;
                            }
                            Err(_) => {
                                fault_detect = true;
                                fault_type = FAULT_ILLEGAL_INSTRUCTION;
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatJumpJal => {
                        b.is_branch = true;
                        branch_taken = true;
                        match crate::isa::pure::compute_jump_jal(
                            dec.tag,
                            crate::isa::pure::JumpJalOperands {
                                pc_val: inst.pc,
                                npc_val: inst.npc,
                                imm: dec.imm,
                                zca_enabled: inst.misa_c != 0,
                                word: inst.mach_inst,
                            },
                        ) {
                            Ok(v) => {
                                rd_val = v.result_0 as u128;
                                actual_target = v.new_npc;
                            }
                            Err(_) => {
                                fault_detect = true;
                                fault_type = FAULT_ILLEGAL_INSTRUCTION;
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatJumpJalr => {
                        b.is_branch = true;
                        branch_taken = true;
                        match crate::isa::pure::compute_jump_jalr(
                            dec.tag,
                            crate::isa::pure::JumpJalrOperands {
                                src_val_0: rs1,
                                npc_val: inst.npc,
                                imm: dec.imm,
                                jvt: 0,
                                zca_enabled: inst.misa_c != 0,
                                word: inst.mach_inst,
                            },
                        ) {
                            Ok(v) => {
                                rd_val = v.result_0 as u128;
                                actual_target = v.new_npc;
                            }
                            Err(_) => {
                                fault_detect = true;
                                fault_type = FAULT_ILLEGAL_INSTRUCTION;
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatJumpCj => {
                        b.is_branch = true;
                        branch_taken = true;
                        match crate::isa::pure::compute_jump_cj(
                            dec.tag,
                            crate::isa::pure::JumpCjOperands {
                                pc_val: inst.pc,
                                imm: dec.imm,
                                jvt: 0,
                                zca_enabled: inst.misa_c != 0,
                                word: inst.mach_inst,
                            },
                        ) {
                            Ok(v) => {
                                actual_target = v.new_npc;
                            }
                            Err(_) => {
                                fault_detect = true;
                                fault_type = FAULT_ILLEGAL_INSTRUCTION;
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatJumpCjr => {
                        b.is_branch = true;
                        branch_taken = true;
                        match crate::isa::pure::compute_jump_cjr(
                            dec.tag,
                            crate::isa::pure::JumpCjrOperands {
                                src_val_0: rs1,
                                zca_enabled: inst.misa_c != 0,
                                word: inst.mach_inst,
                            },
                        ) {
                            Ok(v) => {
                                actual_target = v.new_npc;
                            }
                            Err(_) => {
                                fault_detect = true;
                                fault_type = FAULT_ILLEGAL_INSTRUCTION;
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatLsuIntLoad
                    | crate::isa::pure::Category::CatLsuIntStore
                    | crate::isa::pure::Category::CatLsuFloatLoad
                    | crate::isa::pure::Category::CatLsuFloatStore => {
                        eff_addr = rs1.wrapping_add(dec.imm);
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatLsuAtomic => {
                        let sys = sys_state_from_inst(inst, misa_default);
                        let aq = ((inst.mach_inst.wrapping_shr(26)) & 0x1) != 0;
                        let rl = ((inst.mach_inst.wrapping_shr(25)) & 0x1) != 0;
                        match crate::isa::pure::compute_lsu_atomic(
                            dec.tag,
                            crate::isa::pure::LsuAtomicOperands {
                                src_val_0: rs1,
                                src_val_1: rs2,
                                aq,
                                rl,
                                word: inst.mach_inst,
                            },
                            sys,
                        ) {
                            Ok(eff) => {
                                eff_addr = eff.vaddr;
                                if eff.misaligned {
                                    fault_detect = true;
                                    fault_type = 7; // Store/AMO access fault (sail.json misaligned.exceptions.amo=AccessFault)
                                }
                            }
                            Err(f) => {
                                fault_detect = true;
                                fault_type = match crate::isa::pure::fault_cause(f) {
                                    Ok(fc) => fc.result_0,
                                    Err(_) => FAULT_ILLEGAL_INSTRUCTION,
                                };
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatLsuLrSc => {
                        let sys = sys_state_from_inst(inst, misa_default);
                        let aq = ((inst.mach_inst.wrapping_shr(26)) & 0x1) != 0;
                        let rl = ((inst.mach_inst.wrapping_shr(25)) & 0x1) != 0;
                        match crate::isa::pure::compute_lsu_lr_sc(
                            dec.tag,
                            crate::isa::pure::LsuLrScOperands {
                                src_val_0: rs1,
                                src_val_1: rs2,
                                aq,
                                rl,
                                word: inst.mach_inst,
                            },
                            sys,
                        ) {
                            Ok(crate::isa::pure::LrScEffect::LrReq { value }) => {
                                eff_addr = value.vaddr;
                            }
                            Ok(crate::isa::pure::LrScEffect::ScReq { value }) => {
                                eff_addr = value.vaddr;
                            }
                            Err(f) => {
                                eff_addr = rs1;
                                fault_detect = true;
                                fault_type = match crate::isa::pure::fault_cause(f) {
                                    Ok(fc) => fc.result_0,
                                    Err(_) => FAULT_ILLEGAL_INSTRUCTION,
                                };
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatSystemFence
                    | crate::isa::pure::Category::CatSystemFenceI => {
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatCsr => {
                        let mut sys = sys_state_from_inst(inst, misa_default);
                        let csr_num = ((inst.mach_inst.wrapping_shr(20)) & 0xFFF) as u16;
                        let is_fcsr_csr = csr_num == (FP_FFLAGS as u16)
                            || csr_num == (FP_FRM as u16)
                            || csr_num == (FP_FCSR as u16);
                        sys.next_pc = inst.npc;
                        if is_fcsr_csr {
                            sys.fcsr = crate::isa::pure::Fcsr {
                                bits: (inst.csr_val & 0xFF) as u32,
                            };
                        } else if csr_num == 0x301 {
                            sys.misa = crate::isa::pure::Misa { bits: inst.csr_val };
                        } else if csr_num == 0x302 {
                            sys.medeleg = crate::isa::pure::Medeleg { bits: inst.csr_val };
                        } else if csr_num == 0x30A {
                            sys.menvcfg = crate::isa::pure::MEnvcfg { bits: inst.csr_val };
                        } else if csr_num == 0x009 || csr_num == 0x00A || csr_num == 0x00F {
                            sys.vcsr = crate::isa::pure::Vcsr { bits: inst.old_vcsr & 0x7 };
                        }
                        let rd_is_x0 = ((inst.mach_inst.wrapping_shr(7)) & 0x1F) == 0;
                        let rs1_imm_is_zero = ((inst.mach_inst.wrapping_shr(15)) & 0x1F) == 0;
                        if (csr_num == 0xC00 || csr_num == 0xC01 || csr_num == 0xC02)
                            && sys.enables.cur.zicntr
                        {
                            let funct3 = inst.mach_inst.wrapping_shr(12) & 0x7;
                            let is_write = (funct3 & 0x3) == 1 || !rs1_imm_is_zero;
                            if is_write || inst.priv_mode != 3 {
                                fault_detect = true;
                                fault_type = FAULT_ILLEGAL_INSTRUCTION;
                            } else {
                                rd_val = inst.csr_val as u128;
                                new_csr_val = inst.csr_val;
                            }
                        } else {
                        match crate::isa::pure::compute_csr(
                            dec.tag,
                            crate::isa::pure::CsrOperands {
                                src_val_0: rs1,
                                csr: csr_num,
                                rd_is_x0,
                                rs1_imm_is_zero,
                                word: inst.mach_inst,
                            },
                            sys,
                        ) {
                            Ok(eff) => {
                                if is_fcsr_csr {
                                    rd_val = eff.dest_val as u128;
                                    new_csr_val = (eff.delta.fcsr.bits & 0xFF) as u64;
                                } else if csr_num == 0x300 || csr_num == 0x100 {
                                    rd_val = eff.dest_val as u128;
                                    new_csr_val = eff.delta.mstatus.bits;
                                } else if csr_num == 0x301 {
                                    rd_val = eff.dest_val as u128;
                                    new_csr_val = crate::cl::csr_file::pure::legalize_misa_storage(
                                        inst.csr_val,
                                        eff.delta.misa.bits,
                                        Some(inst.npc),
                                        misa_default,
                                    );
                                } else if csr_num == 0x302 {
                                    rd_val = eff.dest_val as u128;
                                    new_csr_val = eff.delta.medeleg.bits
                                        & crate::isa::gen::isa_config::MEDELEG_MASK;
                                } else if csr_num == 0x303 {
                                    let funct3 = inst.mach_inst.wrapping_shr(12) & 0x7;
                                    let src = if (funct3 & 0x4) != 0 {
                                        ((inst.mach_inst.wrapping_shr(15)) & 0x1F) as u64
                                    } else {
                                        rs1
                                    };
                                    let old = inst.csr_val;
                                    let raw = match funct3 & 0x3 {
                                        1 => src,
                                        2 => old | src,
                                        3 => old & !src,
                                        _ => old,
                                    };
                                    rd_val = old as u128;
                                    new_csr_val = crate::isa::pure::legalize_mideleg(
                                        crate::isa::pure::Minterrupts { bits: old },
                                        raw,
                                        sys.enables,
                                    )
                                    .bits
                                        & crate::isa::gen::isa_config::MIDELEG_MASK;
                                } else if csr_num == 0x10A {
                                    let funct3 = inst.mach_inst.wrapping_shr(12) & 0x7;
                                    let src = if (funct3 & 0x4) != 0 {
                                        ((inst.mach_inst.wrapping_shr(15)) & 0x1F) as u64
                                    } else {
                                        rs1
                                    };
                                    let old = inst.csr_val;
                                    let raw = match funct3 & 0x3 {
                                        1 => src,
                                        2 => old | src,
                                        3 => old & !src,
                                        _ => old,
                                    };
                                    rd_val = old as u128;
                                    new_csr_val = crate::isa::pure::legalize_senvcfg(
                                        crate::isa::pure::SEnvcfg { bits: old },
                                        raw,
                                        sys.enables,
                                    )
                                    .bits;
                                } else if csr_num == 0x306 {
                                    let funct3 = inst.mach_inst.wrapping_shr(12) & 0x7;
                                    let src = if (funct3 & 0x4) != 0 {
                                        ((inst.mach_inst.wrapping_shr(15)) & 0x1F) as u64
                                    } else {
                                        rs1
                                    };
                                    let old = inst.csr_val;
                                    let raw = match funct3 & 0x3 {
                                        1 => src,
                                        2 => old | src,
                                        3 => old & !src,
                                        _ => old,
                                    };
                                    rd_val = old as u128;
                                    new_csr_val = raw & crate::isa::gen::isa_config::MCOUNTEREN_WRITABLE_BITS;
                                } else if csr_num == 0x106 {
                                    let funct3 = inst.mach_inst.wrapping_shr(12) & 0x7;
                                    let src = if (funct3 & 0x4) != 0 {
                                        ((inst.mach_inst.wrapping_shr(15)) & 0x1F) as u64
                                    } else {
                                        rs1
                                    };
                                    let old = inst.csr_val;
                                    let raw = match funct3 & 0x3 {
                                        1 => src,
                                        2 => old | src,
                                        3 => old & !src,
                                        _ => old,
                                    };
                                    rd_val = old as u128;
                                    new_csr_val = raw & crate::isa::gen::isa_config::SCOUNTEREN_WRITABLE_BITS;
                                } else if csr_num == 0x30A {
                                    rd_val = eff.dest_val as u128;
                                    new_csr_val = eff.delta.menvcfg.bits;
                                } else if csr_num == 0x009 || csr_num == 0x00A || csr_num == 0x00F {
                                    rd_val = eff.dest_val as u128;
                                    new_csr_val = if csr_num == 0x009 {
                                        (eff.delta.vcsr.bits & 0x1) as u64
                                    } else if csr_num == 0x00A {
                                        ((eff.delta.vcsr.bits >> 1) & 0x3) as u64
                                    } else {
                                        (eff.delta.vcsr.bits & 0x7) as u64
                                    };
                                    if eff.write {
                                        let mut tu = TRAP_UPDATE_EMPTY;
                                        tu.values[TRAP_IDX_MSTATUS] = eff.delta.mstatus.bits;
                                        tu.present[TRAP_IDX_MSTATUS] = true;
                                        tu.values[TRAP_IDX_VCSR] = ((eff.delta.vcsr.bits & 0x7) as u64) | 0x8;
                                        tu.present[TRAP_IDX_VCSR] = true;
                                        b.trap_updates = Some(tu);
                                    }
                                } else {
                                    let funct3 = inst.mach_inst.wrapping_shr(12) & 0x7;
                                    let src = if (funct3 & 0x4) != 0 {
                                        ((inst.mach_inst.wrapping_shr(15)) & 0x1F) as u64
                                    } else {
                                        rs1
                                    };
                                    let old = inst.csr_val;
                                    new_csr_val = match funct3 & 0x3 {
                                        1 => src,
                                        2 => old | src,
                                        3 => old & !src,
                                        _ => old,
                                    };
                                    rd_val = old as u128;
                                }
                            }
                            Err(f) => {
                                fault_detect = true;
                                fault_type = match crate::isa::pure::fault_cause(f) {
                                    Ok(fc) => fc.result_0,
                                    Err(_) => FAULT_ILLEGAL_INSTRUCTION,
                                };
                            }
                        }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatSystemPriv => {
                        let sys = sys_state_from_inst(inst, misa_default);
                        let rs1_is_x0 = ((inst.mach_inst.wrapping_shr(15)) & 0x1F) == 0;
                        let rs2_is_x0 = ((inst.mach_inst.wrapping_shr(20)) & 0x1F) == 0;
                        match crate::isa::pure::compute_system_priv(
                            dec.tag,
                            crate::isa::pure::SystemPrivOperands {
                                src_val_0: rs1,
                                src_val_1: rs2,
                                rs1_is_x0,
                                rs2_is_x0,
                                pc_val: inst.pc,
                                word: inst.mach_inst,
                            },
                            sys,
                        ) {
                            Ok(crate::isa::pure::SystemEffect::SysReturn { value }) => {
                                trap_detect = true;
                                trap_type = if dec.tag == crate::isa::pure::Tag::TagSret {
                                    4
                                } else {
                                    3
                                };
                                actual_target = value.target;
                                let new_mst = value.delta.mstatus.bits;
                                let mut tu = TRAP_UPDATE_EMPTY;
                                tu.values[TRAP_IDX_PRV] = priv_to_u8(value.new_priv) as u64;
                                tu.present[TRAP_IDX_PRV] = true;
                                tu.values[TRAP_IDX_MSTATUS] = new_mst;
                                tu.present[TRAP_IDX_MSTATUS] = true;
                                b.trap_updates = Some(tu);
                                fault_detect = true;
                            }
                            Ok(_) => {}
                            Err(f) => {
                                fault_detect = true;
                                fault_type = match crate::isa::pure::fault_cause(f) {
                                    Ok(fc) => fc.result_0,
                                    Err(_) => FAULT_ILLEGAL_INSTRUCTION,
                                };
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatFpuRr => {
                        let mut sys = sys_state_from_inst(inst, misa_default);
                        sys.fcsr = crate::isa::pure::Fcsr {
                            bits: (fflags_cur & 0xFF) as u32,
                        };
                        match crate::isa::pure::compute_fpu_rr(
                            dec.tag,
                            crate::isa::pure::FpuRrOperands {
                                src_val_0: rs1,
                                src_val_1: rs2,
                                word: inst.mach_inst,
                            },
                            sys,
                        ) {
                            Ok(v) => {
                                rd_val = v.result_0 as u128;
                                fp_flags = v.flags;
                            }
                            Err(f) => {
                                fault_detect = true;
                                fault_type = match crate::isa::pure::fault_cause(f) {
                                    Ok(fc) => fc.result_0,
                                    Err(_) => FAULT_ILLEGAL_INSTRUCTION,
                                };
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatFpuRi => {
                        let mut sys = sys_state_from_inst(inst, misa_default);
                        sys.fcsr = crate::isa::pure::Fcsr {
                            bits: (fflags_cur & 0xFF) as u32,
                        };
                        match crate::isa::pure::compute_fpu_ri(
                            dec.tag,
                            crate::isa::pure::FpuRiOperands {
                                src_val_0: rs1,
                                word: inst.mach_inst,
                            },
                            sys,
                        ) {
                            Ok(v) => {
                                rd_val = v.result_0 as u128;
                                fp_flags = v.flags;
                            }
                            Err(f) => {
                                fault_detect = true;
                                fault_type = match crate::isa::pure::fault_cause(f) {
                                    Ok(fc) => fc.result_0,
                                    Err(_) => FAULT_ILLEGAL_INSTRUCTION,
                                };
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatFpuFma => {
                        let mut sys = sys_state_from_inst(inst, misa_default);
                        sys.fcsr = crate::isa::pure::Fcsr {
                            bits: (fflags_cur & 0xFF) as u32,
                        };
                        match crate::isa::pure::compute_fpu_fma(
                            dec.tag,
                            crate::isa::pure::FpuFmaOperands {
                                src_val_0: rs1,
                                src_val_1: rs2,
                                src_val_2: rs3,
                                word: inst.mach_inst,
                            },
                            sys,
                        ) {
                            Ok(v) => {
                                rd_val = v.result_0 as u128;
                                fp_flags = v.flags;
                            }
                            Err(f) => {
                                fault_detect = true;
                                fault_type = match crate::isa::pure::fault_cause(f) {
                                    Ok(fc) => fc.result_0,
                                    Err(_) => FAULT_ILLEGAL_INSTRUCTION,
                                };
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatFpuCompare => {
                        let mut sys = sys_state_from_inst(inst, misa_default);
                        sys.fcsr = crate::isa::pure::Fcsr {
                            bits: (fflags_cur & 0xFF) as u32,
                        };
                        match crate::isa::pure::compute_fpu_compare(
                            dec.tag,
                            crate::isa::pure::FpuCompareOperands {
                                src_val_0: rs1,
                                src_val_1: rs2,
                                word: inst.mach_inst,
                            },
                            sys,
                        ) {
                            Ok(v) => {
                                rd_val = v.result_0 as u128;
                                fp_flags = v.flags;
                            }
                            Err(f) => {
                                fault_detect = true;
                                fault_type = match crate::isa::pure::fault_cause(f) {
                                    Ok(fc) => fc.result_0,
                                    Err(_) => FAULT_ILLEGAL_INSTRUCTION,
                                };
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatFpuFloatToInt => {
                        let mut sys = sys_state_from_inst(inst, misa_default);
                        sys.fcsr = crate::isa::pure::Fcsr {
                            bits: (fflags_cur & 0xFF) as u32,
                        };
                        match crate::isa::pure::compute_fpu_float_to_int(
                            dec.tag,
                            crate::isa::pure::FpuFloatToIntOperands {
                                src_val_0: rs1,
                                word: inst.mach_inst,
                            },
                            sys,
                        ) {
                            Ok(v) => {
                                rd_val = v.result_0 as u128;
                                fp_flags = v.flags;
                            }
                            Err(f) => {
                                fault_detect = true;
                                fault_type = match crate::isa::pure::fault_cause(f) {
                                    Ok(fc) => fc.result_0,
                                    Err(_) => FAULT_ILLEGAL_INSTRUCTION,
                                };
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatFpuIntToFloat => {
                        let mut sys = sys_state_from_inst(inst, misa_default);
                        sys.fcsr = crate::isa::pure::Fcsr {
                            bits: (fflags_cur & 0xFF) as u32,
                        };
                        match crate::isa::pure::compute_fpu_int_to_float(
                            dec.tag,
                            crate::isa::pure::FpuIntToFloatOperands {
                                src_val_0: rs1,
                                word: inst.mach_inst,
                            },
                            sys,
                        ) {
                            Ok(v) => {
                                rd_val = v.result_0 as u128;
                                fp_flags = v.flags;
                            }
                            Err(f) => {
                                fault_detect = true;
                                fault_type = match crate::isa::pure::fault_cause(f) {
                                    Ok(fc) => fc.result_0,
                                    Err(_) => FAULT_ILLEGAL_INSTRUCTION,
                                };
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatFpuFli => {
                        let mut sys = sys_state_from_inst(inst, misa_default);
                        sys.fcsr = crate::isa::pure::Fcsr {
                            bits: (fflags_cur & 0xFF) as u32,
                        };
                        match crate::isa::pure::compute_fpu_fli(
                            dec.tag,
                            crate::isa::pure::FpuFliOperands {
                                imm: dec.imm,
                                word: inst.mach_inst,
                            },
                            sys,
                        ) {
                            Ok(v) => {
                                rd_val = v.result_0 as u128;
                                fp_flags = v.flags;
                            }
                            Err(f) => {
                                fault_detect = true;
                                fault_type = match crate::isa::pure::fault_cause(f) {
                                    Ok(fc) => fc.result_0,
                                    Err(_) => FAULT_ILLEGAL_INSTRUCTION,
                                };
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatVecConfig => {
                        let sys = sys_state_from_inst(inst, misa_default);
                        let src0 = if dec.tag == crate::isa::pure::Tag::TagVsetvli
                            && ((inst.mach_inst.wrapping_shr(15)) & 0x1F) == 0
                        {
                            0u64
                        } else {
                            rs1
                        };
                        let src1 = if dec.tag == crate::isa::pure::Tag::TagVsetvl
                            && ((inst.mach_inst.wrapping_shr(15)) & 0x1F) == 0
                        {
                            rs1
                        } else {
                            rs2
                        };
                        match crate::isa::pure::compute_vec_config(
                            dec.tag,
                            crate::isa::pure::VecConfigOperands {
                                src_val_0: src0,
                                src_val_1: src1,
                                imm: dec.imm,
                                word: inst.mach_inst,
                            },
                            sys,
                        ) {
                            Ok(v) => {
                                rd_val = v.new_vl as u128;
                                let mut tu = TRAP_UPDATE_EMPTY;
                                tu.values[TRAP_IDX_VL] = v.new_vl;
                                tu.present[TRAP_IDX_VL] = true;
                                tu.values[TRAP_IDX_VTYPE] = v.new_vtype;
                                tu.present[TRAP_IDX_VTYPE] = true;
                                tu.values[TRAP_IDX_MSTATUS] = v.delta.mstatus.bits;
                                tu.present[TRAP_IDX_MSTATUS] = true;
                                b.trap_updates = Some(tu);
                            }
                            Err(f) => {
                                fault_detect = true;
                                fault_type = match crate::isa::pure::fault_cause(f) {
                                    Ok(fc) => fc.result_0,
                                    Err(_) => FAULT_ILLEGAL_INSTRUCTION,
                                };
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatVecCompute => {
                        let mut sys = sys_state_from_inst(inst, misa_default);
                        sys.fcsr = crate::isa::pure::Fcsr {
                            bits: (fflags_cur & 0xFF) as u32,
                        };
                        let vs1_128 = (req.operands_data[0] & 0xFFFF_FFFF_FFFF_FFFF)
                            | ((req.operands_data[1] & 0xFFFF_FFFF_FFFF_FFFF) << 64);
                        let vs2_128 = (req.operands_data[2] & 0xFFFF_FFFF_FFFF_FFFF)
                            | ((req.operands_data[3] & 0xFFFF_FFFF_FFFF_FFFF) << 64);
                        let mask_128 = (req.operands_data[4] & 0xFFFF_FFFF_FFFF_FFFF)
                            | ((req.operands_data[5] & 0xFFFF_FFFF_FFFF_FFFF) << 64);
                        let old_vd_128 = (req.operands_data[9] & 0xFFFF_FFFF_FFFF_FFFF)
                            | ((req.operands_data[10] & 0xFFFF_FFFF_FFFF_FFFF) << 64);
                        match crate::isa::pure::compute_vec_compute(
                            dec.tag,
                            crate::isa::pure::VecComputeOperands {
                                vs1: vs1_128,
                                vs2: vs2_128,
                                vs3: 0,
                                mask: mask_128,
                                old_vd: old_vd_128,
                                acc: 0,
                                scalar: req.operands_data[0] as u64,
                                fscalar: req.operands_data[0] as u64,
                                imm: dec.imm,
                                uop_idx: inst.uop_idx,
                                elem_lo: 0,
                                elem_hi: (inst.old_vl & 0xFFFF) as u16,
                                vm: dec.vm,
                                nf: 0,
                                word: inst.mach_inst,
                            },
                            sys,
                        ) {
                            Ok(v) => {
                                rd_val = v.result;
                                fp_flags = v.flags & 0x1F;
                                let mut tu = TRAP_UPDATE_EMPTY;
                                tu.values[TRAP_IDX_MSTATUS] = v.delta.mstatus.bits;
                                tu.present[TRAP_IDX_MSTATUS] = true;
                                if (v.delta.vcsr.bits & 0x1) != 0 && (inst.old_vcsr & 0x1) == 0 {
                                    tu.values[TRAP_IDX_VCSR] = v.delta.vcsr.bits as u64;
                                    tu.present[TRAP_IDX_VCSR] = true;
                                }
                                b.trap_updates = Some(tu);
                            }
                            Err(f) => {
                                fault_detect = true;
                                fault_type = match crate::isa::pure::fault_cause(f) {
                                    Ok(fc) => fc.result_0,
                                    Err(_) => FAULT_ILLEGAL_INSTRUCTION,
                                };
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatVecLoad => {
                        let sys = sys_state_from_inst(inst, misa_default);
                        let base_addr = req.operands_data[0] as u64;
                        let stride_val = req.operands_data[1] as u64;
                        let index_128 = (req.operands_data[2] & 0xFFFF_FFFF_FFFF_FFFF)
                            | ((req.operands_data[3] & 0xFFFF_FFFF_FFFF_FFFF) << 64);
                        let old_vd_128 = (req.operands_data[6] & 0xFFFF_FFFF_FFFF_FFFF)
                            | ((req.operands_data[7] & 0xFFFF_FFFF_FFFF_FFFF) << 64);
                        let mask_128 = (req.operands_data[8] & 0xFFFF_FFFF_FFFF_FFFF)
                            | ((req.operands_data[9] & 0xFFFF_FFFF_FFFF_FFFF) << 64);
                        match crate::isa::pure::compute_vec_load(
                            dec.tag,
                            crate::isa::pure::VecLoadOperands {
                                base: base_addr,
                                stride: stride_val,
                                index: index_128,
                                mask: mask_128,
                                old_vd: old_vd_128,
                                uop_idx: inst.uop_idx,
                                elem_lo: 0,
                                elem_hi: (inst.old_vl & 0xFFFF) as u16,
                                field: 0,
                                imm: dec.imm,
                                vm: dec.vm,
                                nf: dec.nf,
                                eew: dec.mem_size,
                                word: inst.mach_inst,
                            },
                            sys,
                        ) {
                            Ok(eff) => {
                                slot.vec_is_lsu = true;
                                slot.vec_payload.eff_addrs = eff.addrs;
                                slot.vec_payload.count = (eff.count as usize).min(16);
                                slot.vec_payload.elem_size = eff.elem_size;
                                slot.vec_payload.old_vd = eff.old_vd;
                                slot.vec_payload.active_mask = (eff.mask & 0xFFFF) as u16;
                                slot.vec_base_vaddr = base_addr;
                                slot.vec_stride = stride_val as i64;
                                slot.vec_idx_operand = index_128;
                                let mask_w = if inst.vec_uop.idx_eew > inst.vec_uop.eew {
                                    inst.vec_uop.idx_eew
                                } else {
                                    inst.vec_uop.eew
                                };
                                slot.vec_vma_mask = slice_vma_mask(
                                    mask_128,
                                    dec.vm,
                                    mask_w,
                                    inst.vec_uop.chunk_idx,
                                );
                                slot.vec_bytes = u128_to_le_bytes_16(old_vd_128);
                                slot.vec_priv_mode = inst.priv_mode;
                                eff_addr = base_addr;
                            }
                            Err(f) => {
                                fault_detect = true;
                                fault_type = match crate::isa::pure::fault_cause(f) {
                                    Ok(fc) => fc.result_0,
                                    Err(_) => FAULT_ILLEGAL_INSTRUCTION,
                                };
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatVecStore => {
                        let sys = sys_state_from_inst(inst, misa_default);
                        let base_addr = req.operands_data[0] as u64;
                        let stride_val = req.operands_data[1] as u64;
                        let data_128 = (req.operands_data[4] & 0xFFFF_FFFF_FFFF_FFFF)
                            | ((req.operands_data[5] & 0xFFFF_FFFF_FFFF_FFFF) << 64);
                        let index_128 = (req.operands_data[6] & 0xFFFF_FFFF_FFFF_FFFF)
                            | ((req.operands_data[7] & 0xFFFF_FFFF_FFFF_FFFF) << 64);
                        let mask_128 = (req.operands_data[8] & 0xFFFF_FFFF_FFFF_FFFF)
                            | ((req.operands_data[9] & 0xFFFF_FFFF_FFFF_FFFF) << 64);
                        match crate::isa::pure::compute_vec_store(
                            dec.tag,
                            crate::isa::pure::VecStoreOperands {
                                base: base_addr,
                                stride: stride_val,
                                index: index_128,
                                data: data_128,
                                mask: mask_128,
                                uop_idx: inst.uop_idx,
                                elem_lo: 0,
                                elem_hi: (inst.old_vl & 0xFFFF) as u16,
                                field: 0,
                                imm: dec.imm,
                                vm: dec.vm,
                                nf: dec.nf,
                                eew: dec.mem_size,
                                word: inst.mach_inst,
                            },
                            sys,
                        ) {
                            Ok(eff) => {
                                slot.vec_is_lsu = true;
                                slot.vec_payload.eff_addrs = eff.addrs;
                                slot.vec_payload.store_data = eff.data;
                                slot.vec_payload.count = (eff.count as usize).min(16);
                                slot.vec_payload.elem_size = eff.elem_size;
                                slot.vec_base_vaddr = base_addr;
                                slot.vec_stride = stride_val as i64;
                                slot.vec_idx_operand = index_128;
                                let mask_w = if inst.vec_uop.idx_eew > inst.vec_uop.eew {
                                    inst.vec_uop.idx_eew
                                } else {
                                    inst.vec_uop.eew
                                };
                                slot.vec_vma_mask = slice_vma_mask(
                                    mask_128,
                                    dec.vm,
                                    mask_w,
                                    inst.vec_uop.chunk_idx,
                                );
                                slot.vec_bytes = u128_to_le_bytes_16(data_128);
                                slot.vec_priv_mode = inst.priv_mode;
                                eff_addr = base_addr;
                            }
                            Err(f) => {
                                fault_detect = true;
                                fault_type = match crate::isa::pure::fault_cause(f) {
                                    Ok(fc) => fc.result_0,
                                    Err(_) => FAULT_ILLEGAL_INSTRUCTION,
                                };
                            }
                        }
                        isa_handled = true;
                    }
                    crate::isa::pure::Category::CatVecExtract => {
                        let sys = sys_state_from_inst(inst, misa_default);
                        let vs2_128 = (req.operands_data[0] & 0xFFFF_FFFF_FFFF_FFFF)
                            | ((req.operands_data[1] & 0xFFFF_FFFF_FFFF_FFFF) << 64);
                        let mask_128 = (req.operands_data[2] & 0xFFFF_FFFF_FFFF_FFFF)
                            | ((req.operands_data[3] & 0xFFFF_FFFF_FFFF_FFFF) << 64);
                        match crate::isa::pure::compute_vec_extract(
                            dec.tag,
                            crate::isa::pure::VecExtractOperands {
                                vs1: 0,
                                vs2: vs2_128,
                                vs3: 0,
                                mask: mask_128,
                                old_vd: 0,
                                acc: 0,
                                scalar: 0,
                                fscalar: 0,
                                imm: dec.imm,
                                uop_idx: 0,
                                elem_lo: 0,
                                elem_hi: (inst.old_vl & 0xFFFF) as u16,
                                vm: dec.vm,
                                nf: 0,
                                word: inst.mach_inst,
                            },
                            sys,
                        ) {
                            Ok(v) => {
                                rd_val = v.result_0 as u128;
                                let mut tu = TRAP_UPDATE_EMPTY;
                                tu.values[TRAP_IDX_MSTATUS] = v.delta.mstatus.bits;
                                tu.present[TRAP_IDX_MSTATUS] = true;
                                b.trap_updates = Some(tu);
                            }
                            Err(f) => {
                                fault_detect = true;
                                fault_type = match crate::isa::pure::fault_cause(f) {
                                    Ok(fc) => fc.result_0,
                                    Err(_) => FAULT_ILLEGAL_INSTRUCTION,
                                };
                            }
                        }
                        isa_handled = true;
                    }
                    _ => {}
                }
            }
        }

        if !isa_handled {
        match inst.category {
            InstCategory::IntAluRr => {
                rd_val = rs1.wrapping_add(rs2) as u128;
            }
            InstCategory::IntAluRi => {
                rd_val = rs1.wrapping_add(inst.imm as u64) as u128;
            }
            InstCategory::LuiAuipc => {
                let opcode = inst.mach_inst & 0x7F;
                rd_val = if opcode == 0x17 {
                    inst.pc.wrapping_add(inst.imm as u64) as u128
                } else {
                    (inst.imm as u64) as u128
                };
            }
            InstCategory::Branch => {
                b.is_branch = true;
                let funct3 = inst.mach_inst.wrapping_shr(12) & 0x7;
                branch_taken = match funct3 {
                    0 => rs1 == rs2,
                    1 => rs1 != rs2,
                    4 => (rs1 as i64) < (rs2 as i64),
                    5 => (rs1 as i64) >= (rs2 as i64),
                    6 => rs1 < rs2,
                    7 => rs1 >= rs2,
                    _ => false,
                };
                actual_target = if branch_taken {
                    inst.pc.wrapping_add(inst.imm as u64)
                } else {
                    inst.npc
                };
            }
            InstCategory::JumpJal | InstCategory::JumpCj => {
                b.is_branch = true;
                branch_taken = true;
                actual_target = inst.pc.wrapping_add(inst.imm as u64);
                rd_val = inst.npc as u128;
            }
            InstCategory::JumpJalr | InstCategory::JumpCjr => {
                b.is_branch = true;
                branch_taken = true;
                actual_target = rs1.wrapping_add(inst.imm as u64) & !1u64;
                rd_val = inst.npc as u128;
            }
            InstCategory::LsuIntLoad
            | InstCategory::LsuIntStore
            | InstCategory::LsuFloatLoad
            | InstCategory::LsuFloatStore => {
                eff_addr = rs1.wrapping_add(inst.imm as u64);
            }
            InstCategory::LsuAtomic | InstCategory::LsuLrSc => {
                eff_addr = rs1;
            }
            InstCategory::VecLsuUnitStrideLoad | InstCategory::VecLsuUnitStrideStore => {
                eff_addr = rs1;
                slot.vec_is_lsu = true;
                slot.vec_payload.eff_addrs[0] = eff_addr;
                slot.vec_payload.count = 1;
                slot.vec_payload.elem_size = 8;
                if inst.category == InstCategory::VecLsuUnitStrideLoad {
                    let lo = (req.operands_data[6] as u64) as u128;
                    let hi = ((req.operands_data[7] as u64) as u128).wrapping_shl(64);
                    slot.vec_payload.old_vd = hi | lo;
                } else {
                    slot.vec_payload.store_data[0] = rs2;
                }
            }
            InstCategory::Csr => {
                let funct3 = inst.mach_inst.wrapping_shr(12) & 0x7;
                let src = if (funct3 & 0x4) != 0 {
                    inst.imm as u64
                } else {
                    rs1
                };
                let old = inst.csr_val;
                new_csr_val = match funct3 & 0x3 {
                    1 => src,
                    2 => old | src,
                    3 => old & !src,
                    _ => old,
                };
                rd_val = old as u128;
            }
            InstCategory::SystemPriv => {
                if inst.special_class == InstSpecialClass::Mret {
                    trap_detect = true;
                    trap_type = 3;
                    actual_target = inst.mepc;
                } else if inst.mach_inst == 0x1020_0073 {
                    // SRET
                    trap_detect = true;
                    trap_type = 4;
                    actual_target = inst.sepc;
                } else if inst.mach_inst == 0x0000_0073 {
                    // ECALL
                    fault_detect = true;
                    fault_type = if inst.priv_mode == PRV_U {
                        FAULT_ECALL_U
                    } else if inst.priv_mode == PRV_S {
                        FAULT_ECALL_S
                    } else {
                        FAULT_ECALL_M
                    };
                } else if inst.mach_inst == 0x0010_0073 {
                    // EBREAK
                    fault_detect = true;
                    fault_type = FAULT_BREAKPOINT;
                }
            }
            InstCategory::SystemVsetvl => {
                let new_vl = rs1;
                let new_vtype = rs2;
                rd_val = new_vl as u128;
                if !fault_detect {
                    let mut tu = TRAP_UPDATE_EMPTY;
                    tu.values[TRAP_IDX_VL] = new_vl;
                    tu.present[TRAP_IDX_VL] = true;
                    tu.values[TRAP_IDX_VTYPE] = new_vtype;
                    tu.present[TRAP_IDX_VTYPE] = true;
                    b.trap_updates = Some(tu);
                }
            }
            InstCategory::FpuRr
            | InstCategory::FpuRi
            | InstCategory::FpuFma
            | InstCategory::FpuCompare
            | InstCategory::FpuFloatToInt
            | InstCategory::FpuIntToFloat
            | InstCategory::FpuFli => {
                rd_val = rs1 as u128;
                fp_flags = 0;
            }
            InstCategory::VecAluVv | InstCategory::VecExtractToScalar => {
                rd_val = req.operands_data[0];
            }
            InstCategory::Unknown => {
                fault_detect = true;
                fault_type = FAULT_ILLEGAL_INSTRUCTION;
            }
            _ => {}
        }
        }

        // 1. mstatus.FS == OFF illegal-instruction trap (FP ops + FP CSRs).
        let is_fp_csr = inst.category == InstCategory::Csr
            && (inst.csr_num == FP_FFLAGS || inst.csr_num == FP_FRM || inst.csr_num == FP_FCSR);
        if (inst.is_floating || is_fp_csr) && inst.mstatus_fs == 0 {
            fault_detect = true;
            fault_type = FAULT_ILLEGAL_INSTRUCTION;
        }

        // 2. mstatus.TVM == 1 in S-mode: sfence.vma & satp (0x180) trap.
        if inst.priv_mode == PRV_S && inst.mstatus_tvm == 1 {
            let is_sfence_vma = inst.category == InstCategory::SystemPriv
                && (inst.mach_inst.wrapping_shr(25) & 0x7F) == 0x09;
            let is_satp = inst.category == InstCategory::Csr && inst.csr_num == 0x180;
            if is_sfence_vma || is_satp {
                fault_detect = true;
                fault_type = FAULT_ILLEGAL_INSTRUCTION;
            }
        }

        // 2b. Fence producer contract (MMU spec section 3.5): a
        // sfence.vma / hfence.vvma / hfence.gvma presents its true
        // form and scope. rs1 names the address, rs2 the ASID
        // (sfence/hfence.vvma) or VMID (hfence.gvma); an x0
        // operand names no scope. A faulting fence presents none.
        if !fault_detect
            && inst.category == InstCategory::SystemPriv
            && (inst.mach_inst & 0x7F) == 0x73
            && ((inst.mach_inst.wrapping_shr(12)) & 0x7) == 0
        {
            let f7 = (inst.mach_inst.wrapping_shr(25)) & 0x7F;
            let form = match f7 {
                0x09 => Some(MMU_FENCE_SFENCE_VMA),
                0x11 => Some(MMU_FENCE_HFENCE_VVMA),
                0x31 => Some(MMU_FENCE_HFENCE_GVMA),
                _ => None,
            };
            if let Some(form) = form {
                let rs1_is_x0 = ((inst.mach_inst.wrapping_shr(15)) & 0x1F) == 0;
                let rs2_is_x0 = ((inst.mach_inst.wrapping_shr(20)) & 0x1F) == 0;
                b.mmu_fence = Some(MMUFence {
                    form,
                    scope: MMUFenceScope {
                        addr: if rs1_is_x0 { None } else { Some(rs1) },
                        asid: if rs2_is_x0 || form == MMU_FENCE_HFENCE_GVMA {
                            None
                        } else {
                            Some((rs2 & 0xFFFF) as u16)
                        },
                        vmid: if rs2_is_x0 || form != MMU_FENCE_HFENCE_GVMA {
                            None
                        } else {
                            Some((rs2 & 0x3FFF) as u16)
                        },
                    },
                });
            }
        }

        // 3. ADR 0040 Mechanism-1 TrapUpdateSet for MRET / SRET.
        if !isa_handled && (fault_detect || trap_detect) && (trap_type == 3 || trap_type == 4) && fault_type == 0 {
            let mst = inst.mstatus_pre;
            if trap_type == 4 {
                // SRET
                let spp = (mst.wrapping_shr(8) & 1) as u8;
                let new_prv = if spp != 0 { PRV_S } else { PRV_U };
                let spie = mst.wrapping_shr(5) & 1;
                let mut new_mst = (mst & !(1u64.wrapping_shl(1))) | spie.wrapping_shl(1);
                new_mst |= 1u64.wrapping_shl(5);
                new_mst &= !(1u64.wrapping_shl(8));
                if new_prv != PRV_M {
                    new_mst &= !(1u64.wrapping_shl(17));
                }
                new_mst = crate::cl::csr_file::pure::legalize_mstatus_storage(mst, new_mst, misa_default);
                let mut tu = TRAP_UPDATE_EMPTY;
                tu.values[TRAP_IDX_PRV] = new_prv as u64;
                tu.present[TRAP_IDX_PRV] = true;
                tu.values[TRAP_IDX_MSTATUS] = new_mst;
                tu.present[TRAP_IDX_MSTATUS] = true;
                b.trap_updates = Some(tu);
            } else {
                // MRET
                let mpp = (mst.wrapping_shr(11) & 0x3) as u8;
                let mpie = mst.wrapping_shr(7) & 1;
                let mut new_mst = (mst & !(1u64.wrapping_shl(3))) | mpie.wrapping_shl(3);
                new_mst |= 1u64.wrapping_shl(7);
                new_mst &= !(0x3u64.wrapping_shl(11));
                new_mst |= (PRV_U as u64).wrapping_shl(11);
                if mpp != PRV_M {
                    new_mst &= !(1u64.wrapping_shl(17));
                }
                new_mst = crate::cl::csr_file::pure::legalize_mstatus_storage(mst, new_mst, misa_default);
                let mut tu = TRAP_UPDATE_EMPTY;
                tu.values[TRAP_IDX_PRV] = mpp as u64;
                tu.present[TRAP_IDX_PRV] = true;
                tu.values[TRAP_IDX_MSTATUS] = new_mst;
                tu.present[TRAP_IDX_MSTATUS] = true;
                b.trap_updates = Some(tu);
            }
            fault_detect = true; // return-from-trap routes via fault_detect=true, fault_type=0
        }

        // 4. misa.C == 0: MRET mepc[1] mask & misaligned branch/jump target trap.
        if trap_type == 3 && inst.misa_c == 0 {
            actual_target &= !0x2u64;
        }
        if (branch_taken || actual_target != 0) && inst.misa_c == 0 && (actual_target & 0x3) == 0x2
        {
            fault_detect = true;
            fault_type = FAULT_MISALIGNED_FETCH;
        }

        // 5. misa (0x301) WARL legalization is handled by Sail compute_csr.
        b.wbinfo.new_csr_val = new_csr_val;

        // 6. Populate dest results + D9 fflags accrual.
        if req.dest_count > 0 {
            b.result_data[0].valid = true;
            b.result_data[0].data = rd_val;
        }

        let mut fd = 0;
        while fd < req.dest_count && fd < MAX_DEST_REGS {
            let flat = b.wbinfo.dest_phys_reg[fd];
            if flat >= FLAT_INDEX_BASE_FFLAGS && flat < FLAT_INDEX_BASE_MISC {
                if inst.category == InstCategory::Csr {
                    b.result_data[fd].data = (new_csr_val & 0xFF) as u128;
                } else {
                    b.result_data[fd].data = ((fflags_cur | ((fp_flags & 0x1F) as u64)) & 0xFF) as u128;
                }
                b.result_data[fd].valid = true;
                break;
            }
            if flat >= FLAT_INDEX_BASE_FLOAT && flat < FLAT_INDEX_BASE_VEC {
                // Preserve value as-is for 64-bit; callers using FP32/FP16 pre-box.
            }
            fd += 1;
        }

        b.eff_addr = eff_addr;
        b.fault_detect = fault_detect;
        b.fault_type = fault_type;
        b.branch_taken = branch_taken;
        b.actual_target = actual_target;
        b.fp_flags = fp_flags;
        b.branch_mispredict = if (branch_taken || actual_target != 0) && !fault_detect {
            actual_target != inst.pred_target
        } else {
            false
        };

        // 7. F1 per-class tval stamping.
        if b.fault_detect && b.fault_type != 0 {
            let ft = b.fault_type;
            b.fault_info.fault_valid = true;
            b.fault_info.fault_code = ft;
            b.fault_info.fault_addr = if ft == FAULT_ILLEGAL_INSTRUCTION {
                tval_insn_encoding(inst.mach_inst)
            } else if ft == FAULT_BREAKPOINT {
                inst.pc
            } else if ft == FAULT_MISALIGNED_FETCH {
                b.actual_target
            } else if ft == 1 || ft == 4 || ft == 5 || ft == 6 || ft == 7 || ft == 12 || ft == 13 || ft == 15 {
                b.eff_addr
            } else {
                0
            };
        }

        // 8. MCONTROL hardware breakpoint trigger match (timing=before).
        let (trig_fault, trig_tval) = trigger_match_fault(inst, b.eff_addr, req.uop_type);
        if trig_fault != 0 {
            b.fault_detect = true;
            b.fault_type = trig_fault;
            b.fault_info.fault_valid = true;
            b.fault_info.fault_code = trig_fault;
            b.fault_info.fault_addr = trig_tval;
            b.branch_mispredict = false;
            b.branch_taken = false;
            b.actual_target = 0;
        }

        slot
    }
}

#[cl_component]
pub struct FUPoolCL<
    const MAX_FUS: usize = NUM_FUS_MEM,
    const MAX_LAT: usize = MAX_OP_LATENCY,
> {
    // 5-cluster shift-register pipelines, completion registers, in-flight counts, RR cursors.
    #[state(default = [[[FU_PIPELINE_SLOT_EMPTY; MAX_LAT]; MAX_FUS]; NUM_CLUSTERS])]
    pub state_pipeline: [[[FUPipelineSlot; MAX_LAT]; MAX_FUS]; NUM_CLUSTERS],
    #[state(default = [[FU_PIPELINE_SLOT_EMPTY; MAX_FUS]; NUM_CLUSTERS])]
    pub state_complete: [[FUPipelineSlot; MAX_FUS]; NUM_CLUSTERS],
    #[state(default = [[0; MAX_FUS]; NUM_CLUSTERS])]
    pub state_in_flight: [[usize; MAX_FUS]; NUM_CLUSTERS],
    #[state(default = [0; NUM_CLUSTERS])]
    pub state_rr_ptr: [usize; NUM_CLUSTERS],
    // DEV-S5c mem lane skid (H2): one held slot per mem AGU lane
    // behind `state_complete[CLUSTER_MEM]`, so a downstream
    // not-ready holds the complete slot without the next lane
    // operand overwriting it. Lane ready is skid-empty.
    #[state(default = [FU_PIPELINE_SLOT_EMPTY; MAX_FUS])]
    pub state_mem_skid: [FUPipelineSlot; MAX_FUS],

    // Registered Q12 fast-path fu_real_complete queue.
    #[state(default = [(0, 0); MAX_FAST_PATH_COMPLETES])]
    pub state_fast_path: [(usize, usize); MAX_FAST_PATH_COMPLETES],
    #[state(default = 0)]
    pub state_fast_path_count: usize,

    // Layer-1 pending inputs (family 0..NUM_CLUSTERS).
    #[pending]
    pending_compute: [PendingBatch<(usize, FUPipelineSlot), MAX_FUS>; NUM_CLUSTERS],
    // DEV-S5c mem lane intake batch (separate slot from the
    // per-cluster intake so ordering is unambiguous).
    #[pending]
    pending_mem_lane: [PendingBatch<(usize, FUPipelineSlot), 1>; 8],
    #[pending(vis = bypass)]
    pending_squash: Pending<FUPoolSquashReq>,
    #[pending]
    pending_fast_path: [PendingBatch<(usize, usize), MAX_FUS>; NUM_CLUSTERS],
    #[pending]
    pending_mem_fast_path: [PendingBatch<(usize, usize), 1>; 8],

    // Fired flags from up_fire_completions -> #[commit].
    #[pending]
    next_fired: Pending<[[bool; MAX_FUS]; NUM_CLUSTERS]>,

    // Caller outputs.
    #[caller]
    pub fu_complete: Caller<FUCompleteBundle<MAX_DEST_REGS>, ()>,
    #[caller]
    pub fu_complete_lsq_load: Caller<LSQExecLoadReq, ()>,
    #[caller]
    pub fu_complete_lsq_store: Caller<LSQExecStoreReq, ()>,
    #[caller]
    pub fu_complete_lsq_vec_load: Caller<LSQExecVecLoadReq, ()>,
    #[caller]
    pub fu_complete_lsq_vec_store: Caller<LSQExecVecStoreReq, ()>,
    #[caller]
    pub fu_real_complete: Caller<(usize, usize), ()>,
    #[caller]
    pub fu_early_complete: Caller<FUEarlyCompleteMsg, ()>,
    #[caller]
    pub sb_set_reg: Caller<usize, ()>,

    // Construct-time cluster metadata & misa seed.
    cluster_cfg: [ClusterCfg<MAX_FUS>; NUM_CLUSTERS],
    pub misa_default: u64,
}

impl<const MAX_FUS: usize, const MAX_LAT: usize> FUPoolCL<MAX_FUS, MAX_LAT> {
    pub fn construct() -> Self {
        assert!(MAX_FUS >= NUM_FUS_INT && MAX_LAT >= 1);
        let mut cfgs = [ClusterCfg {
            num_fus: 0,
            latencies: [1; MAX_FUS],
            op_masks: [0; MAX_FUS],
        }; NUM_CLUSTERS];

        // Int cluster: 4 IntALU (lat 1), 1 IntMult (lat 3), 1 IntDiv (lat min(20, MAX_LAT)).
        let int_mask_alu = pure::op_bit(FUOpClass::IntAlu);
        let int_mask_mul = pure::op_bit(FUOpClass::IntMult);
        let int_mask_div = pure::op_bit(FUOpClass::IntDiv);
        cfgs[CLUSTER_INT].num_fus = NUM_FUS_INT;
        for f in 0..4 {
            cfgs[CLUSTER_INT].latencies[f] = 1;
            cfgs[CLUSTER_INT].op_masks[f] = int_mask_alu;
        }
        cfgs[CLUSTER_INT].latencies[4] = 3.min(MAX_LAT);
        cfgs[CLUSTER_INT].op_masks[4] = int_mask_mul;
        cfgs[CLUSTER_INT].latencies[5] = 20.min(MAX_LAT);
        cfgs[CLUSTER_INT].op_masks[5] = int_mask_div;

        // Float cluster: 2 FPAdd (lat 4), 1 FPMult (lat 4), 1 FPDiv (lat 12).
        let fp_add_mask = pure::op_bit(FUOpClass::FloatAdd)
            | pure::op_bit(FUOpClass::FloatCmp)
            | pure::op_bit(FUOpClass::FloatCvt)
            | pure::op_bit(FUOpClass::FloatMisc);
        let fp_mul_mask =
            pure::op_bit(FUOpClass::FloatMult) | pure::op_bit(FUOpClass::FloatMultAcc);
        let fp_div_mask = pure::op_bit(FUOpClass::FloatDiv) | pure::op_bit(FUOpClass::FloatSqrt);
        cfgs[CLUSTER_FLOAT].num_fus = NUM_FUS_FLOAT;
        cfgs[CLUSTER_FLOAT].latencies[0] = 4.min(MAX_LAT);
        cfgs[CLUSTER_FLOAT].op_masks[0] = fp_add_mask;
        cfgs[CLUSTER_FLOAT].latencies[1] = 4.min(MAX_LAT);
        cfgs[CLUSTER_FLOAT].op_masks[1] = fp_add_mask;
        cfgs[CLUSTER_FLOAT].latencies[2] = 4.min(MAX_LAT);
        cfgs[CLUSTER_FLOAT].op_masks[2] = fp_mul_mask;
        cfgs[CLUSTER_FLOAT].latencies[3] = 12.min(MAX_LAT);
        cfgs[CLUSTER_FLOAT].op_masks[3] = fp_div_mask;

        // Branch cluster: 2 BranchFU (lat 1), 1 CsrSFU (lat 1).
        let br_mask = pure::op_bit(FUOpClass::CondBranch)
            | pure::op_bit(FUOpClass::DirectBranch)
            | pure::op_bit(FUOpClass::IprAccess);
        let csr_mask = pure::op_bit(FUOpClass::IprAccess)
            | pure::op_bit(FUOpClass::SystemPrivRoute)
            | pure::op_bit(FUOpClass::CsrOp);
        cfgs[CLUSTER_BRANCH].num_fus = NUM_FUS_BRANCH;
        cfgs[CLUSTER_BRANCH].latencies[0] = 1;
        cfgs[CLUSTER_BRANCH].op_masks[0] = br_mask;
        cfgs[CLUSTER_BRANCH].latencies[1] = 1;
        cfgs[CLUSTER_BRANCH].op_masks[1] = br_mask;
        cfgs[CLUSTER_BRANCH].latencies[2] = 1;
        cfgs[CLUSTER_BRANCH].op_masks[2] = csr_mask;

        // Vector cluster: 2 VecALU (lat 1), 1 VecMult (lat 4).
        let vec_mask = pure::op_bit(FUOpClass::SimdAdd);
        cfgs[CLUSTER_VECTOR].num_fus = NUM_FUS_VECTOR;
        cfgs[CLUSTER_VECTOR].latencies[0] = 1;
        cfgs[CLUSTER_VECTOR].op_masks[0] = vec_mask;
        cfgs[CLUSTER_VECTOR].latencies[1] = 1;
        cfgs[CLUSTER_VECTOR].op_masks[1] = vec_mask;
        cfgs[CLUSTER_VECTOR].latencies[2] = 4.min(MAX_LAT);
        cfgs[CLUSTER_VECTOR].op_masks[2] = vec_mask;

        // Mem cluster: NUM_FUS_MEM AddressCalcFU (lat 1): 3 scalar
        // load + 2 scalar STA + 1 vector load + 1 vector store
        // (DEV-S5b lane matching; STD bypasses FUPool).
        let mem_mask = pure::op_bit(FUOpClass::MemRead)
            | pure::op_bit(FUOpClass::MemWrite)
            | pure::op_bit(FUOpClass::FloatMemRead)
            | pure::op_bit(FUOpClass::FloatMemWrite)
            | pure::op_bit(FUOpClass::VecMemRead)
            | pure::op_bit(FUOpClass::VecMemWrite);
        cfgs[CLUSTER_MEM].num_fus = NUM_FUS_MEM;
        for f in 0..NUM_FUS_MEM {
            cfgs[CLUSTER_MEM].latencies[f] = 1;
            cfgs[CLUSTER_MEM].op_masks[f] = mem_mask;
        }

        let misa_default = misa_seed_for_num_arch_int_regs(NUM_ARCH_INT_REGS);
        Self::cl_new(cfgs, misa_default)
    }
}

#[cl_impl]
impl<const MAX_FUS: usize, const MAX_LAT: usize> FUPoolCL<MAX_FUS, MAX_LAT> {
    /// Combinational per-cluster FU allocation (RR over `in_flight < op_latency`).
    #[callee(family)]
    pub fn get_unit(&self, cluster: usize, op_class: FUOpClass) -> FUAllocResp {
        if cluster >= NUM_CLUSTERS {
            return FUAllocResp {
                valid: true,
                fu_idx: 0,
                no_capable: true,
                busy: false,
                op_latency: 1,
                actual_latency: 1,
                pipelined: true,
            };
        }
        let cfg = self.cluster_cfg[cluster];
        let bit = pure::op_bit(op_class);
        let mut has_capable = false;
        let mut f = 0;
        while f < cfg.num_fus {
            if (cfg.op_masks[f] & bit) != 0 {
                has_capable = true;
                break;
            }
            f += 1;
        }
        if !has_capable {
            return FUAllocResp {
                valid: true,
                fu_idx: 0,
                no_capable: true,
                busy: false,
                op_latency: 1,
                actual_latency: 1,
                pipelined: true,
            };
        }

        let rr = self.state_rr_ptr[cluster];
        let mut off = 0;
        while off < cfg.num_fus {
            let fu = rr.wrapping_add(off) % cfg.num_fus;
            if (cfg.op_masks[fu] & bit) != 0 && self.state_in_flight[cluster][fu] < cfg.latencies[fu]
            {
                let lat = cfg.latencies[fu];
                return FUAllocResp {
                    valid: true,
                    fu_idx: fu,
                    no_capable: false,
                    busy: false,
                    op_latency: lat,
                    actual_latency: lat,
                    pipelined: true,
                };
            }
            off += 1;
        }

        FUAllocResp {
            valid: true,
            fu_idx: 0,
            no_capable: false,
            busy: true,
            op_latency: 1,
            actual_latency: 1,
            pipelined: true,
        }
    }

    /// Per-cluster operand intake: compute bundle & latch into `pending_compute`.
    #[callee(family)]
    pub fn fu_operand(&mut self, cluster: usize, req: FUOperandReq) {
        if !req.valid || cluster >= NUM_CLUSTERS {
            return;
        }
        let fu_idx = req.fu_idx as usize;
        if fu_idx >= self.cluster_cfg[cluster].num_fus {
            return;
        }
        let slot = pure::compute_slot(&req, self.misa_default);
        self.pending_compute[cluster].push((fu_idx, slot));
        if req.squashed && !pure::is_store_dealloc_at_issue(req.uop_type) {
            self.pending_fast_path[cluster]
                .push((req.wbinfo.cluster_id, req.wbinfo.iq_local_id));
        }
    }

    /// DEV-S5c mem lane ready: skid empty and no lane operand
    /// already presented this cycle.
    fn mem_lane_ready(&self, lane: usize) -> bool {
        if lane >= NUM_FUS_MEM || lane >= MAX_FUS {
            return false;
        }
        if self.state_mem_skid[lane].bundle.valid {
            return false;
        }
        let pend = self.pending_mem_lane[lane].as_slice();
        let mut i = 0;
        while i < pend.len() {
            if pend[i].0 == lane {
                return false;
            }
            i += 1;
        }
        true
    }

    /// DEV-S5c per-lane mem operand intake (valid/ready): the
    /// lane is the MemIQ operand-read port lane, 1:1 with the
    /// mem AGU slot. Not ready while the lane skid is occupied;
    /// the operand-read lane slot holds the valid meanwhile.
    #[callee(family, rdy = self.mem_lane_ready(lane))]
    pub fn fu_operand_lane(&mut self, lane: usize, req: FUOperandReq) {
        if !req.valid || lane >= NUM_FUS_MEM {
            return;
        }
        let slot = pure::compute_slot(&req, self.misa_default);
        self.pending_mem_lane[lane].push((lane, slot));
        if req.squashed && !pure::is_store_dealloc_at_issue(req.uop_type) {
            self.pending_mem_fast_path[lane]
                .push((req.wbinfo.cluster_id, req.wbinfo.iq_local_id));
        }
    }

    /// Per-cluster freeFU (no-op in fully-pipelined shift-register model).
    #[callee(family)]
    pub fn free_fu(&mut self, _cluster: usize, _fu_idx: usize) {}

    /// P7 position-domain squash (Q16 early-complete + lazy-squash marking).
    #[callee(rdy = !self.pending_squash.valid(), vis = bypass)]
    pub fn ic_squash(&mut self, req: FUPoolSquashReq) {
        self.pending_squash.set(req);
    }

    /// Fire completions to WriteBack / LSQ / IQ / Scoreboard, apply same-cycle
    /// `ic_squash` early-complete & suppression, and drain Q12 fast-path queue.
    #[once]
    pub fn up_fire_completions(&mut self) {
        let sq_opt = if self.pending_squash.valid() { Some(self.pending_squash.peek()) } else { None };
        let mut fired = [[false; MAX_FUS]; NUM_CLUSTERS];

        // If ic_squash arrived this cycle, emit Q16 fu_early_complete for boundary matches
        // across state_complete and state_pipeline, and record which state_complete slots
        // are newly squashed this cycle before firing.
        let mut newly_squashed_complete = [[false; MAX_FUS]; NUM_CLUSTERS];
        if let Some(sq) = sq_opt {
            let mut c = 0;
            while c < NUM_CLUSTERS {
                let nfus = self.cluster_cfg[c].num_fus;
                let mut fu = 0;
                while fu < nfus {
                    let sc = self.state_complete[c][fu];
                    if sc.bundle.valid && sc.bundle.tid == sq.tid {
                        let an = sc.bundle.alloc_no as i64;
                        if an == sq.boundary_pos {
                            self.fu_early_complete.call(FUEarlyCompleteMsg {
                                cluster_id: sc.bundle.wbinfo.cluster_id,
                                iq_local_id: sc.bundle.wbinfo.iq_local_id,
                                seqnum: sc.bundle.seqnum,
                            });
                        } else if an > sq.boundary_pos {
                            let beyond_max = match sq.max_sn_pos {
                                Some(m) if m >= 0 => an > m,
                                _ => false,
                            };
                            if !beyond_max {
                                newly_squashed_complete[c][fu] = true;
                            }
                        }
                    }
                    let mut st = 0;
                    while st < MAX_LAT {
                        let ps = self.state_pipeline[c][fu][st];
                        if ps.bundle.valid && ps.bundle.tid == sq.tid {
                            let an = ps.bundle.alloc_no as i64;
                            if an == sq.boundary_pos {
                                self.fu_early_complete.call(FUEarlyCompleteMsg {
                                    cluster_id: ps.bundle.wbinfo.cluster_id,
                                    iq_local_id: ps.bundle.wbinfo.iq_local_id,
                                    seqnum: ps.bundle.seqnum,
                                });
                            }
                        }
                        st += 1;
                    }
                    fu += 1;
                }
                c += 1;
            }
        }

        // Fire completions for clusters 0..4 (Int, Float, Branch, Vector, Mem).
        let mut c = 0;
        while c < NUM_CLUSTERS {
            let nfus = self.cluster_cfg[c].num_fus;
            let mut fu = 0;
            while fu < nfus {
                let mut slot = self.state_complete[c][fu];
                if slot.bundle.valid {
                    let was_already_squashed = slot.bundle.squashed;
                    if newly_squashed_complete[c][fu] {
                        slot.bundle.squashed = true;
                    }
                    // DEV-S5c valid/ready: a mem lane slot routed
                    // to the LSQ fires only when the adapter lane
                    // callee is ready; otherwise the valid is held
                    // in `state_complete` (skid behind it) and
                    // retries next cycle. Squashed slots always
                    // fire their kill/dealloc path, releasing the
                    // lane. Other clusters are unchanged.
                    let mut can_fire = true;
                    if c == CLUSTER_MEM && !slot.bundle.squashed && !slot.bundle.fault_detect {
                        can_fire = match slot.uop_type {
                            MemUopType::Lda => {
                                if slot.bundle.lq_idx.is_none() {
                                    true
                                } else if slot.vec_is_lsu {
                                    self.fu_complete_lsq_vec_load.rdy()
                                } else {
                                    self.fu_complete_lsq_load.rdy()
                                }
                            }
                            MemUopType::Sta => {
                                if slot.bundle.sq_idx.is_none() {
                                    true
                                } else if slot.vec_is_lsu {
                                    self.fu_complete_lsq_vec_store.rdy()
                                } else {
                                    self.fu_complete_lsq_store.rdy()
                                }
                            }
                            MemUopType::Amo => {
                                (slot.bundle.lq_idx.is_none()
                                    || self.fu_complete_lsq_load.rdy())
                                    && (slot.bundle.sq_idx.is_none()
                                        || self.fu_complete_lsq_store.rdy())
                            }
                            MemUopType::Sc => {
                                slot.bundle.sq_idx.is_none()
                                    || self.fu_complete_lsq_store.rdy()
                            }
                            _ => true,
                        };
                    }
                    if !can_fire {
                        fu += 1;
                        continue;
                    }
                    fired[c][fu] = true;
                    let b = slot.bundle;
                    let newly_sq_dealloc = newly_squashed_complete[c][fu]
                        && !was_already_squashed
                        && !pure::is_store_dealloc_at_issue(slot.uop_type);

                    if c != CLUSTER_MEM {
                        self.fu_complete.call(b);
                        if !b.squashed && !pure::is_mem_skip(slot.uop_type) {
                            self.fu_real_complete
                                .call((b.wbinfo.cluster_id, b.wbinfo.iq_local_id));
                            let mut d = 0;
                            while d < b.dest_count && d < MAX_DEST_REGS {
                                self.sb_set_reg.call(b.wbinfo.dest_phys_reg[d]);
                                d += 1;
                            }
                        } else if newly_sq_dealloc {
                            self.fu_real_complete
                                .call((b.wbinfo.cluster_id, b.wbinfo.iq_local_id));
                        }
                    } else {
                        // Mem cluster ADR-0030 routing.
                        match slot.uop_type {
                            MemUopType::Lda => {
                                if b.squashed {
                                    // Q12-for-LDA: IQ slot freed via fast-path; never touches LSQ.
                                    if newly_sq_dealloc {
                                        self.fu_real_complete
                                            .call((b.wbinfo.cluster_id, b.wbinfo.iq_local_id));
                                    }
                                } else if b.fault_detect {
                                    self.fu_complete.call(b);
                                    self.fu_real_complete
                                        .call((b.wbinfo.cluster_id, b.wbinfo.iq_local_id));
                                    let mut d = 0;
                                    while d < b.dest_count && d < MAX_DEST_REGS {
                                        self.sb_set_reg.call(b.wbinfo.dest_phys_reg[d]);
                                        d += 1;
                                    }
                                } else if let Some(lq_idx) = b.lq_idx {
                                    if slot.vec_is_lsu {
                                        self.fu_complete_lsq_vec_load.call(LSQExecVecLoadReq {
                                            lq_idx,
                                            payload: slot.vec_payload,
                                            tid: b.tid,
                                            squashed: false,
                                            cluster_id: b.wbinfo.cluster_id,
                                            iq_local_id: b.wbinfo.iq_local_id,
                                            base_vaddr: slot.vec_base_vaddr,
                                            stride: slot.vec_stride,
                                            idx_operand: slot.vec_idx_operand,
                                            vma_mask: slot.vec_vma_mask,
                                            old_vd: slot.vec_bytes,
                                            priv_mode: slot.vec_priv_mode,
                                        });
                                    } else {
                                        self.fu_complete_lsq_load.call(LSQExecLoadReq {
                                            lq_idx,
                                            eff_addr: b.eff_addr,
                                            tid: b.tid,
                                            squashed: false,
                                            is_vec: false,
                                            cluster_id: b.wbinfo.cluster_id,
                                            iq_local_id: b.wbinfo.iq_local_id,
                                        });
                                    }
                                }
                            }
                            MemUopType::Sta => {
                                if b.squashed {
                                    // DEV-S5c: squash kills the held
                                    // STA valid; no LSQ handoff
                                    // (dealloc-at-issue already done).
                                } else if b.fault_detect {
                                    self.fu_complete.call(b);
                                } else if let Some(sq_idx) = b.sq_idx {
                                    if slot.vec_is_lsu && !b.squashed {
                                        self.fu_complete_lsq_vec_store.call(LSQExecVecStoreReq {
                                            sq_idx,
                                            payload: slot.vec_payload,
                                            tid: b.tid,
                                            squashed: false,
                                            cluster_id: b.wbinfo.cluster_id,
                                            iq_local_id: b.wbinfo.iq_local_id,
                                            base_vaddr: slot.vec_base_vaddr,
                                            stride: slot.vec_stride,
                                            idx_operand: slot.vec_idx_operand,
                                            vma_mask: slot.vec_vma_mask,
                                            vec_value: slot.vec_bytes,
                                            priv_mode: slot.vec_priv_mode,
                                        });
                                    } else {
                                        self.fu_complete_lsq_store.call(LSQExecStoreReq {
                                            sq_idx,
                                            eff_addr: b.eff_addr,
                                            tid: b.tid,
                                            squashed: b.squashed,
                                            cluster_id: b.wbinfo.cluster_id,
                                            iq_local_id: b.wbinfo.iq_local_id,
                                        });
                                    }
                                }
                            }
                            MemUopType::Amo => {
                                if b.squashed {
                                    if newly_sq_dealloc {
                                        self.fu_real_complete
                                            .call((b.wbinfo.cluster_id, b.wbinfo.iq_local_id));
                                    }
                                } else if b.fault_detect {
                                    self.fu_complete.call(b);
                                    if !b.squashed {
                                        self.fu_real_complete
                                            .call((b.wbinfo.cluster_id, b.wbinfo.iq_local_id));
                                        let mut d = 0;
                                        while d < b.dest_count && d < MAX_DEST_REGS {
                                            self.sb_set_reg.call(b.wbinfo.dest_phys_reg[d]);
                                            d += 1;
                                        }
                                    }
                                } else {
                                    if let Some(lq_idx) = b.lq_idx {
                                        self.fu_complete_lsq_load.call(LSQExecLoadReq {
                                            lq_idx,
                                            eff_addr: b.eff_addr,
                                            tid: b.tid,
                                            squashed: b.squashed,
                                            is_vec: false,
                                            cluster_id: b.wbinfo.cluster_id,
                                            iq_local_id: b.wbinfo.iq_local_id,
                                        });
                                    }
                                    if let Some(sq_idx) = b.sq_idx {
                                        self.fu_complete_lsq_store.call(LSQExecStoreReq {
                                            sq_idx,
                                            eff_addr: b.eff_addr,
                                            tid: b.tid,
                                            squashed: b.squashed,
                                            cluster_id: b.wbinfo.cluster_id,
                                            iq_local_id: b.wbinfo.iq_local_id,
                                        });
                                    }
                                }
                            }
                            MemUopType::Sc => {
                                if b.squashed {
                                    if newly_sq_dealloc {
                                        self.fu_real_complete
                                            .call((b.wbinfo.cluster_id, b.wbinfo.iq_local_id));
                                    }
                                } else if b.fault_detect {
                                    self.fu_complete.call(b);
                                    if !b.squashed {
                                        self.fu_real_complete
                                            .call((b.wbinfo.cluster_id, b.wbinfo.iq_local_id));
                                        let mut d = 0;
                                        while d < b.dest_count && d < MAX_DEST_REGS {
                                            self.sb_set_reg.call(b.wbinfo.dest_phys_reg[d]);
                                            d += 1;
                                        }
                                    }
                                } else if let Some(sq_idx) = b.sq_idx {
                                    self.fu_complete_lsq_store.call(LSQExecStoreReq {
                                        sq_idx,
                                        eff_addr: b.eff_addr,
                                        tid: b.tid,
                                        squashed: b.squashed,
                                        cluster_id: b.wbinfo.cluster_id,
                                        iq_local_id: b.wbinfo.iq_local_id,
                                    });
                                }
                            }
                            _ => {
                                self.fu_complete.call(b);
                                if !b.squashed && slot.uop_type != MemUopType::Std {
                                    self.fu_real_complete
                                        .call((b.wbinfo.cluster_id, b.wbinfo.iq_local_id));
                                    let mut d = 0;
                                    while d < b.dest_count && d < MAX_DEST_REGS {
                                        self.sb_set_reg.call(b.wbinfo.dest_phys_reg[d]);
                                        d += 1;
                                    }
                                } else if newly_sq_dealloc {
                                    self.fu_real_complete
                                        .call((b.wbinfo.cluster_id, b.wbinfo.iq_local_id));
                                }
                            }
                        }
                    }
                }
                fu += 1;
            }
            c += 1;
        }

        // Drain registered Q12 fast-path completes.
        let mut i = 0;
        while i < self.state_fast_path_count && i < MAX_FAST_PATH_COMPLETES {
            let pair = self.state_fast_path[i];
            self.fu_real_complete.call(pair);
            i += 1;
        }

        self.next_fired.set(fired);
    }

    #[commit]
    pub fn commit(&mut self) {
        // 1. Collect newly queued fast-path entries + squash-triggered fast-path entries.
        let mut next_fp = [(0usize, 0usize); MAX_FAST_PATH_COMPLETES];
        let mut next_fp_cnt = 0usize;
        let mut fpc = 0;
        while fpc < NUM_CLUSTERS {
            for pair in self.pending_fast_path[fpc].drain() {
                if next_fp_cnt < MAX_FAST_PATH_COMPLETES {
                    next_fp[next_fp_cnt] = pair;
                    next_fp_cnt = next_fp_cnt.wrapping_add(1);
                }
            }
            fpc += 1;
        }
        let mut fpl = 0;
        while fpl < 8 {
            for pair in self.pending_mem_fast_path[fpl].drain() {
                if next_fp_cnt < MAX_FAST_PATH_COMPLETES {
                    next_fp[next_fp_cnt] = pair;
                    next_fp_cnt = next_fp_cnt.wrapping_add(1);
                }
            }
            fpl += 1;
        }

        // 2. Apply pending_squash to pipeline stages before shifting.
        let sq_opt = self.pending_squash.try_consume();
        if let Some(sq) = sq_opt {
            let mut c = 0;
            while c < NUM_CLUSTERS {
                let nfus = self.cluster_cfg[c].num_fus;
                let mut fu = 0;
                while fu < nfus {
                    let mut st = 0;
                    while st < MAX_LAT {
                        let b = self.state_pipeline[c][fu][st].bundle;
                        if b.valid && !b.squashed && b.tid == sq.tid {
                            let an = b.alloc_no as i64;
                            let beyond_max = match sq.max_sn_pos {
                                Some(m) if m >= 0 => an > m,
                                _ => false,
                            };
                            if an > sq.boundary_pos && !beyond_max {
                                self.state_pipeline[c][fu][st].bundle.squashed = true;
                                if !pure::is_store_dealloc_at_issue(
                                    self.state_pipeline[c][fu][st].uop_type,
                                ) && next_fp_cnt < MAX_FAST_PATH_COMPLETES
                                {
                                    next_fp[next_fp_cnt] =
                                        (b.wbinfo.cluster_id, b.wbinfo.iq_local_id);
                                    next_fp_cnt = next_fp_cnt.wrapping_add(1);
                                }
                            }
                        }
                        st += 1;
                    }
                    fu += 1;
                }
                c += 1;
            }
            // DEV-S5c: squash marks held mem lane skid valids too;
            // they fire their kill/dealloc path from the complete
            // slot after the skid move below.
            let mut fu = 0;
            while fu < NUM_FUS_MEM && fu < MAX_FUS {
                let b = self.state_mem_skid[fu].bundle;
                if b.valid && !b.squashed && b.tid == sq.tid {
                    let an = b.alloc_no as i64;
                    let beyond_max = match sq.max_sn_pos {
                        Some(m) if m >= 0 => an > m,
                        _ => false,
                    };
                    if an > sq.boundary_pos && !beyond_max {
                        self.state_mem_skid[fu].bundle.squashed = true;
                        if !pure::is_store_dealloc_at_issue(self.state_mem_skid[fu].uop_type)
                            && next_fp_cnt < MAX_FAST_PATH_COMPLETES
                        {
                            next_fp[next_fp_cnt] =
                                (b.wbinfo.cluster_id, b.wbinfo.iq_local_id);
                            next_fp_cnt = next_fp_cnt.wrapping_add(1);
                        }
                    }
                }
                fu += 1;
            }
        }

        // 3. Clear fired state_complete slots.
        if let Some(fired) = self.next_fired.try_consume() {
            let mut c = 0;
            while c < NUM_CLUSTERS {
                let nfus = self.cluster_cfg[c].num_fus;
                let mut fu = 0;
                while fu < nfus {
                    if fired[c][fu] {
                        self.state_complete[c][fu] = FU_PIPELINE_SLOT_EMPTY;
                    }
                    fu += 1;
                }
                c += 1;
            }
        }

        // 4. Drain pending_compute per cluster into temporary per-FU slots.
        let mut incoming = [[FU_PIPELINE_SLOT_EMPTY; MAX_FUS]; NUM_CLUSTERS];
        let mut c0 = 0;
        while c0 < NUM_CLUSTERS {
            for (fu_idx, mut slot) in self.pending_compute[c0].drain() {
                if let Some(sq) = sq_opt {
                    if slot.bundle.valid && !slot.bundle.squashed && slot.bundle.tid == sq.tid {
                        let an = slot.bundle.alloc_no as i64;
                        let beyond_max = match sq.max_sn_pos {
                            Some(m) if m >= 0 => an > m,
                            _ => false,
                        };
                        if an > sq.boundary_pos && !beyond_max {
                            slot.bundle.squashed = true;
                            if !pure::is_store_dealloc_at_issue(slot.uop_type)
                                && next_fp_cnt < MAX_FAST_PATH_COMPLETES
                            {
                                next_fp[next_fp_cnt] =
                                    (slot.bundle.wbinfo.cluster_id, slot.bundle.wbinfo.iq_local_id);
                                next_fp_cnt = next_fp_cnt.wrapping_add(1);
                            }
                        }
                    }
                }
                if fu_idx < MAX_FUS {
                    incoming[c0][fu_idx] = slot;
                }
            }
            c0 += 1;
        }
        // DEV-S5c mem lane intake drain (same squash marking).
        let mut ml = 0;
        while ml < 8 {
        for (fu_idx, mut slot) in self.pending_mem_lane[ml].drain() {
            if let Some(sq) = sq_opt {
                if slot.bundle.valid && !slot.bundle.squashed && slot.bundle.tid == sq.tid {
                    let an = slot.bundle.alloc_no as i64;
                    let beyond_max = match sq.max_sn_pos {
                        Some(m) if m >= 0 => an > m,
                        _ => false,
                    };
                    if an > sq.boundary_pos && !beyond_max {
                        slot.bundle.squashed = true;
                        if !pure::is_store_dealloc_at_issue(slot.uop_type)
                            && next_fp_cnt < MAX_FAST_PATH_COMPLETES
                        {
                            next_fp[next_fp_cnt] =
                                (slot.bundle.wbinfo.cluster_id, slot.bundle.wbinfo.iq_local_id);
                            next_fp_cnt = next_fp_cnt.wrapping_add(1);
                        }
                    }
                }
            }
            if fu_idx < MAX_FUS {
                incoming[CLUSTER_MEM][fu_idx] = slot;
            }
        }
        ml += 1;
        }

        // 5. Shift pipelines & advance RR pointers per cluster.
        let mut c = 0;
        while c < NUM_CLUSTERS {
            let cfg = self.cluster_cfg[c];
            let mut fu = 0;
            while fu < cfg.num_fus {
                let op_lat = cfg.latencies[fu];
                if op_lat <= 1 {
                    if c == CLUSTER_MEM {
                        // DEV-S5c lane skid move: complete slot
                        // free (fired above or empty) takes the
                        // skid valid first, incoming refills the
                        // skid; complete held (downstream not
                        // ready) parks incoming in the skid. Lane
                        // ready guaranteed the skid was empty when
                        // incoming was presented.
                        if !self.state_complete[c][fu].bundle.valid {
                            if self.state_mem_skid[fu].bundle.valid {
                                self.state_complete[c][fu] = self.state_mem_skid[fu];
                                self.state_mem_skid[fu] = incoming[c][fu];
                            } else if incoming[c][fu].bundle.valid {
                                self.state_complete[c][fu] = incoming[c][fu];
                            }
                        } else if incoming[c][fu].bundle.valid {
                            self.state_mem_skid[fu] = incoming[c][fu];
                        }
                    } else if incoming[c][fu].bundle.valid {
                        self.state_complete[c][fu] = incoming[c][fu];
                    }
                } else {
                    let tail = op_lat.wrapping_sub(1);
                    let mut st = tail;
                    while st > 0 {
                        let prev = st.wrapping_sub(1);
                        self.state_pipeline[c][fu][st] = self.state_pipeline[c][fu][prev];
                        st = prev;
                    }
                    self.state_pipeline[c][fu][0] = FU_PIPELINE_SLOT_EMPTY;

                    if incoming[c][fu].bundle.valid {
                        self.state_pipeline[c][fu][0] = incoming[c][fu];
                        self.state_in_flight[c][fu] = self.state_in_flight[c][fu].wrapping_add(1);
                    }
                    if self.state_pipeline[c][fu][tail].bundle.valid {
                        self.state_complete[c][fu] = self.state_pipeline[c][fu][tail];
                        self.state_pipeline[c][fu][tail] = FU_PIPELINE_SLOT_EMPTY;
                        self.state_in_flight[c][fu] = self.state_in_flight[c][fu].saturating_sub(1);
                    }
                }
                fu += 1;
            }
            if cfg.num_fus > 0 {
                self.state_rr_ptr[c] = self.state_rr_ptr[c].wrapping_add(1) % cfg.num_fus;
            }
            c += 1;
        }

        self.state_fast_path = next_fp;
        self.state_fast_path_count = next_fp_cnt;
    }
}
