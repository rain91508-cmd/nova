//! RenameCL: Rename stage (CL implementation), converted from `rename_cl.py`
//! (`Rename_Block_Spec.md`, ADR 0005, ADR 0034, P6/P7/P8).
//!
//! Architecture & invariants:
//! - Per-thread 6-state FSM: `RENAME_IDLE` (0), `RENAME_RUNNING` (1),
//!   `RENAME_BLOCKED` (2), `RENAME_UNBLOCKING` (3), `RENAME_SERIALIZE_STALL` (4),
//!   `RENAME_SQUASHING` (5).
//! - Per-thread `insts` ring queue and `skid_buffer` ring queue (draining
//!   `insts` before `skid` in `Unblocking` to preserve monotonic ROB seqnums).
//! - Rename pipeline per bundle:
//!   1. Structural capacity & LQ/SQ check + ADR-0005 checkpoint trigger detection
//!      (conditional branch unless high-confidence, indirect branch, interval
//!      counter, serialization point, or post-squash forced save; C5 pre-rename
//!      capture stops bundle collection at the trigger).
//!   2. `fl_alloc` + `rmap_rename_bundle` -> on FreeList exhaustion, block and
//!      undo; otherwise `sb_unset` BEFORE `sb_query` (same-cycle WAW->RAW).
//!   3. `rob_insert` (threads `sre_id`, P1 `rob_idx`, P7 `alloc_no`, ADR-0005
//!      `allocated_new`) -> on 0 accepted or `rename_to_iew` backpressure, call
//!      `rmap_clear_bypass` + `fl_clear_alloc` to prevent leaks.
//!   4. `rename_to_iew` dispatch + post-accept `rmap_ckpt_save` & `rob_ckpt_save`
//!      (P8 `(rob_idx, gen-at-save)` tag with wrap carry).
//! - Squash recovery (ADR-0005 3-phase):
//!   * Phase 1: trap squash calls `rmap_arch_restore` + `rob_ckpt_restore` and
//!     arms `ckpt_forced`; branch mispredict calls `rmap_ckpt_restore` (P8/P6
//!     wrap-proof CAM) + `rob_ckpt_restore` and arms `ckpt_forced`.
//!   * Phase 2 (`phase == 0`): survivor replay via `rmap_set_req`.
//!   * Phase 3 (`phase == 1`): squashed phys-reg reclaim via `cmt_fip_write`
//!     (FIP backpressure stalls walk) + `sb_set` for misc dests.

use crate::cl::trace_builder::{TraceCaptureAcceptBatch, TRACE_CAPTURE_ACCEPT_BATCH_EMPTY};
use crate::cl::params::{
    ALLOC_WIDTH, MAX_CHECKPOINTS, MAX_DEST_REGS, MAX_SRC_REGS, MAX_THREADS, MAX_WIDTH,
    ROB_SIZE, SQUASH_CHECKPOINT_INTERVAL, SQUASH_WIDTH,
};
use crate::cl::types::{
    DecodeToRenameReq, DynInstDecodeRename, ROBCkptRestoreReq, ROBCkptRestoreResp, ROBCkptSaveReq,
    ROBCkptSaveResp, RenameBackwardCtrl, RenameCommitFIPWriteReq, RenameCommitFIPWriteResp,
    RenameFreeListReq, RenameFreeListResp, RenameMapArchRestoreReq,
    RenameMapCheckpointRestoreReq, RenameMapCheckpointRestoreResp, RenameMapCheckpointSaveReq,
    RenameMapLookupReq, RenameMapLookupResp, RenameMapRenameReq, RenameMapRenameResp,
    RenameMapSetReq, RenameMapSetResp, RenameROBInsertReq, RenameROBInsertResp,
    TraceCaptureAccept, FT_TOKEN_EMPTY,
    RenameROBSquashWalkResp, RenameScoreboardQueryReq, RenameScoreboardQueryResp,
    RenameScoreboardSetReq, RenameScoreboardUnsetReq, RenameToIEWReq, DYN_INST_DR_EMPTY,
    OPCLASS_COND_BRANCH, OPCLASS_DIRECT_BRANCH, PHYS_REG_ZERO, REG_CLASS_MISC,
    RENAME_CMT_FIP_WRITE_EMPTY, RENAME_TO_IEW_REQ_EMPTY, RMAP_LOOKUP_REQ_EMPTY,
    RMAP_RENAME_REQ_EMPTY, RMAP_SET_REQ_EMPTY,
};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Pending, ProbeVal};

pub const RENAME_IDLE: u8 = 0;
pub const RENAME_RUNNING: u8 = 1;
pub const RENAME_BLOCKED: u8 = 2;
pub const RENAME_UNBLOCKING: u8 = 3;
pub const RENAME_SERIALIZE_STALL: u8 = 4;
pub const RENAME_SQUASHING: u8 = 5;

#[derive(Clone, Copy, Debug, ClTrace)]
struct RenameStepDelta<const NT: usize, const Q_CAP: usize> {
    next_status: [u8; NT],
    next_stalls_iew: [bool; NT],
    next_serialize_inst: [Option<DynInstDecodeRename>; NT],
    next_resume_serialize: [bool; NT],
    next_resume_unblocking: [bool; NT],
    next_squash_seqnum: [ProbeVal<u64>; NT],
    next_rob_squashing: [bool; NT],
    next_fip_full: [bool; NT],
    next_ckpt_seqnum: [ProbeVal<u64>; NT],
    next_restore_pending: [bool; NT],
    next_ckpt_save_pending: [bool; NT],
    next_ckpt_forced: [bool; NT],
    next_interval_counter: [usize; NT],
    next_replay_walk_done: [bool; NT],
    next_free_walk_done: [bool; NT],
    next_ckpt_next_free: usize,
    next_rr_ptr: usize,
    next_bc_rename_block: [bool; NT],
    next_bc_rename_unblock: [bool; NT],
    next_insts_data: [[DynInstDecodeRename; Q_CAP]; NT],
    next_insts_head: [usize; NT],
    next_insts_count: [usize; NT],
    next_skid_data: [[DynInstDecodeRename; Q_CAP]; NT],
    next_skid_head: [usize; NT],
    next_skid_count: [usize; NT],
    next_rob_ins_d1: [usize; NT],
    next_rob_ins_d2: [usize; NT],
    next_rob_ins_d3: [usize; NT],
    next_decode_rdy: bool,
}

#[ratchet::cl_pure]
pub mod pure {
    use crate::cl::params::{MAX_DEST_REGS, MAX_SRC_REGS, MAX_WIDTH, SQUASH_WIDTH};
    use crate::cl::types::{TraceOperand, TraceTemplate, TRACE_TEMPLATE_EMPTY};
    use crate::cl::types::{
        DynInstDecodeRename, InstCategory, PhysRegId, ROBInsertInst, RenameInstRecord,
        RenameMapLookupResp, RenameMapRenameResp, RenameROBInsertReq, RenameScoreboardQueryReq,
        RenameScoreboardQueryResp, RenameScoreboardSetReq, RenameScoreboardUnsetReq,
        OPCLASS_COND_BRANCH, OPCLASS_DIRECT_BRANCH, OPCLASS_FLOAT_ADD, OPCLASS_FLOAT_CMP,
        OPCLASS_FLOAT_CVT, OPCLASS_FLOAT_DIV, OPCLASS_FLOAT_MEM_READ, OPCLASS_FLOAT_MEM_WRITE,
        OPCLASS_FLOAT_MULT, OPCLASS_FLOAT_SQRT, OPCLASS_INT_ALU, OPCLASS_INT_DIV,
        OPCLASS_INT_MULT, OPCLASS_IPR_ACCESS, OPCLASS_MEM_READ, OPCLASS_MEM_WRITE,
        OPCLASS_SIMD_ADD, OPCLASS_VECTOR_CONFIG, PHYS_REG_ZERO, RENAME_INST_RECORD_EMPTY,
        ROB_INSERT_INST_EMPTY,
    };

    pub fn is_mem_read_op(opc: u8) -> bool {
        opc == OPCLASS_MEM_READ || opc == OPCLASS_FLOAT_MEM_READ
    }

    pub fn is_mem_write_op(opc: u8) -> bool {
        opc == OPCLASS_MEM_WRITE || opc == OPCLASS_FLOAT_MEM_WRITE
    }

    pub fn is_floating_op(opc: u8) -> bool {
        opc == OPCLASS_FLOAT_ADD
            || opc == OPCLASS_FLOAT_CMP
            || opc == OPCLASS_FLOAT_CVT
            || opc == OPCLASS_FLOAT_MULT
            || opc == OPCLASS_FLOAT_DIV
            || opc == OPCLASS_FLOAT_SQRT
            || opc == OPCLASS_FLOAT_MEM_READ
            || opc == OPCLASS_FLOAT_MEM_WRITE
    }

    pub fn tag_to_special_class(mach: u32) -> crate::cl::types::InstSpecialClass {
        if mach != 0 {
            let mut en = crate::isa::pure::default_enables(1, true);
            en.sew = 32;
            let dec = crate::isa::pure::decode_snapshot(mach, 1, true, en);
            if dec.status == crate::isa::pure::DecodeStatus::DecodeAdmitted {
                return match dec.tag {
                    crate::isa::pure::Tag::TagMret => crate::cl::types::InstSpecialClass::Mret,
                    crate::isa::pure::Tag::TagCmJt => crate::cl::types::InstSpecialClass::CmJt,
                    crate::isa::pure::Tag::TagCmJalt => crate::cl::types::InstSpecialClass::CmJalt,
                    crate::isa::pure::Tag::TagFmvXW
                    | crate::isa::pure::Tag::TagFmvXD
                    | crate::isa::pure::Tag::TagFmvXH => crate::cl::types::InstSpecialClass::FmvX,
                    crate::isa::pure::Tag::TagVmvVv => crate::cl::types::InstSpecialClass::VmvVV,
                    _ => crate::cl::types::InstSpecialClass::None,
                };
            }
        }
        crate::cl::types::InstSpecialClass::None
    }

    pub fn opclass_to_category(opc: u8, mach: u32) -> InstCategory {
        if mach != 0 {
            let mut en = crate::isa::pure::default_enables(1, true);
            en.sew = 32;
            let dec = crate::isa::pure::decode_snapshot(mach, 1, true, en);
            if dec.status == crate::isa::pure::DecodeStatus::DecodeAdmitted {
                return match dec.category {
                    crate::isa::pure::Category::CatIntAluRr => InstCategory::IntAluRr,
                    crate::isa::pure::Category::CatIntAluRi => InstCategory::IntAluRi,
                    crate::isa::pure::Category::CatLuiAuipc => InstCategory::LuiAuipc,
                    crate::isa::pure::Category::CatIntAluCmMv => InstCategory::IntAluRr,
                    crate::isa::pure::Category::CatBranch => InstCategory::Branch,
                    crate::isa::pure::Category::CatJumpJal => InstCategory::JumpJal,
                    crate::isa::pure::Category::CatJumpJalr => InstCategory::JumpJalr,
                    crate::isa::pure::Category::CatJumpCj => InstCategory::JumpCj,
                    crate::isa::pure::Category::CatJumpCjr => InstCategory::JumpCjr,
                    crate::isa::pure::Category::CatLsuIntLoad => InstCategory::LsuIntLoad,
                    crate::isa::pure::Category::CatLsuIntStore => InstCategory::LsuIntStore,
                    crate::isa::pure::Category::CatLsuFloatLoad => InstCategory::LsuFloatLoad,
                    crate::isa::pure::Category::CatLsuFloatStore => InstCategory::LsuFloatStore,
                    crate::isa::pure::Category::CatLsuAtomic => InstCategory::LsuAtomic,
                    crate::isa::pure::Category::CatLsuLrSc => InstCategory::LsuLrSc,
                    crate::isa::pure::Category::CatCsr => InstCategory::Csr,
                    crate::isa::pure::Category::CatSystemFence => InstCategory::SystemFence,
                    crate::isa::pure::Category::CatSystemFenceI => InstCategory::SystemFenceI,
                    crate::isa::pure::Category::CatSystemPriv => InstCategory::SystemPriv,
                    crate::isa::pure::Category::CatFpuRr => InstCategory::FpuRr,
                    crate::isa::pure::Category::CatFpuRi => InstCategory::FpuRi,
                    crate::isa::pure::Category::CatFpuFma => InstCategory::FpuFma,
                    crate::isa::pure::Category::CatFpuCompare => InstCategory::FpuCompare,
                    crate::isa::pure::Category::CatFpuFloatToInt => InstCategory::FpuFloatToInt,
                    crate::isa::pure::Category::CatFpuIntToFloat => InstCategory::FpuIntToFloat,
                    crate::isa::pure::Category::CatFpuFli => InstCategory::FpuFli,
                    crate::isa::pure::Category::CatVecCompute => InstCategory::VecAluVv,
                    crate::isa::pure::Category::CatVecExtract => InstCategory::VecExtractToScalar,
                    crate::isa::pure::Category::CatVecLoad => InstCategory::VecLsuUnitStrideLoad,
                    crate::isa::pure::Category::CatVecStore => InstCategory::VecLsuUnitStrideStore,
                    crate::isa::pure::Category::CatVecConfig => InstCategory::SystemVsetvl,
                    _ => InstCategory::Unknown,
                };
            }
        }
        let low7 = mach & 0x7F;
        let funct3 = mach.wrapping_shr(12) & 0x7;
        match opc {
            OPCLASS_INT_ALU => match low7 {
                0x13 | 0x1B => InstCategory::IntAluRi,
                0x37 | 0x17 => InstCategory::LuiAuipc,
                _ => InstCategory::IntAluRr,
            },
            OPCLASS_INT_MULT | OPCLASS_INT_DIV => InstCategory::IntAluRr,
            OPCLASS_FLOAT_ADD
            | OPCLASS_FLOAT_MULT
            | OPCLASS_FLOAT_DIV
            | OPCLASS_FLOAT_SQRT => InstCategory::FpuRr,
            OPCLASS_FLOAT_CMP => InstCategory::FpuCompare,
            OPCLASS_FLOAT_CVT => InstCategory::FpuFloatToInt,
            OPCLASS_MEM_READ => InstCategory::LsuIntLoad,
            OPCLASS_MEM_WRITE => InstCategory::LsuIntStore,
            OPCLASS_FLOAT_MEM_READ => InstCategory::LsuFloatLoad,
            OPCLASS_FLOAT_MEM_WRITE => InstCategory::LsuFloatStore,
            OPCLASS_COND_BRANCH => InstCategory::Branch,
            OPCLASS_DIRECT_BRANCH => if low7 == 0x67 { InstCategory::JumpJalr } else { InstCategory::JumpJal },
            OPCLASS_IPR_ACCESS => if low7 == 0x73 && funct3 == 0 { InstCategory::SystemPriv } else { InstCategory::Csr },
            OPCLASS_SIMD_ADD => InstCategory::VecAluVv,
            OPCLASS_VECTOR_CONFIG => InstCategory::SystemVsetvl,
            crate::cl::types::OPCLASS_NO_OP if low7 == 0x0F => {
                if funct3 == 0x1 {
                    InstCategory::SystemFenceI
                } else {
                    InstCategory::SystemFence
                }
            }
            _ => InstCategory::Unknown,
        }
    }

    pub fn empty_sb_unset_req() -> RenameScoreboardUnsetReq<{ MAX_WIDTH * MAX_DEST_REGS }> {
        RenameScoreboardUnsetReq {
            valid: [false; MAX_WIDTH * MAX_DEST_REGS],
            phys_reg: [PHYS_REG_ZERO; MAX_WIDTH * MAX_DEST_REGS],
        }
    }

    pub fn empty_sb_query_req() -> RenameScoreboardQueryReq<{ MAX_WIDTH * MAX_SRC_REGS }> {
        RenameScoreboardQueryReq {
            valid: [false; MAX_WIDTH * MAX_SRC_REGS],
            phys_reg: [PHYS_REG_ZERO; MAX_WIDTH * MAX_SRC_REGS],
        }
    }

    pub fn empty_sb_query_resp_ready() -> RenameScoreboardQueryResp<{ MAX_WIDTH * MAX_SRC_REGS }> {
        RenameScoreboardQueryResp {
            ready: [true; MAX_WIDTH * MAX_SRC_REGS],
        }
    }

    pub fn empty_sb_set_req() -> RenameScoreboardSetReq<{ SQUASH_WIDTH * MAX_DEST_REGS }> {
        RenameScoreboardSetReq {
            valid: [false; SQUASH_WIDTH * MAX_DEST_REGS],
            phys_reg: [PHYS_REG_ZERO; SQUASH_WIDTH * MAX_DEST_REGS],
        }
    }

    pub fn empty_rob_insert_req() -> RenameROBInsertReq<MAX_WIDTH> {
        RenameROBInsertReq {
            valid: [false; MAX_WIDTH],
            tid: 0,
            inst: [ROB_INSERT_INST_EMPTY; MAX_WIDTH],
            set_can_commit: [false; MAX_WIDTH],
            set_executed: [false; MAX_WIDTH],
            allocated_new: [[false; MAX_DEST_REGS]; MAX_WIDTH],
        }
    }

    pub fn decode_amo_meta(mach: u32) -> (bool, u8, bool, bool) {
        if (mach & 0x7F) != 0x2F {
            return (false, 0, false, false);
        }
        let funct5 = mach.wrapping_shr(27) & 0x1F;
        let aq = ((mach.wrapping_shr(26)) & 0x1) != 0;
        let rl = ((mach.wrapping_shr(25)) & 0x1) != 0;
        let is_lr = funct5 == 0x2;
        let amo_op = match funct5 {
            0x0 => crate::cl::types::AMO_OP_ADD,
            0x1 => crate::cl::types::AMO_OP_SWAP,
            0x4 => crate::cl::types::AMO_OP_XOR,
            0xC => crate::cl::types::AMO_OP_AND,
            0x8 => crate::cl::types::AMO_OP_OR,
            0x10 => crate::cl::types::AMO_OP_MIN,
            0x14 => crate::cl::types::AMO_OP_MAX,
            0x18 => crate::cl::types::AMO_OP_MINU,
            0x1C => crate::cl::types::AMO_OP_MAXU,
            _ => crate::cl::types::AMO_OP_ADD,
        };
        (is_lr, amo_op, aq, rl)
    }

    pub fn build_rob_insert_inst(
        dr: &DynInstDecodeRename,
        phys_dest: [PhysRegId; MAX_DEST_REGS],
    ) -> ROBInsertInst {
        let mut r = ROB_INSERT_INST_EMPTY;
        r.seqnum = dr.seqnum;
        r.tid = dr.tid;
        r.pc = dr.pc;
        r.bb_idx = dr.bb_idx;
        r.inst_size = if dr.inst_size == 0 { 4 } else { dr.inst_size };
        r.num_dests = dr.num_dests;
        r.flat_dest_reg = dr.flat_dest_reg;
        r.phys_dest_reg = phys_dest;
        r.is_store = dr.is_store || is_mem_write_op(dr.op_class);
        r.is_load = dr.is_load || is_mem_read_op(dr.op_class);
        let (is_lr, _amo_op, _is_acq, _is_rel) = decode_amo_meta(dr.static_opcode);
        r.is_atomic = dr.is_atomic;
        r.is_sc = dr.is_sc;
        r.is_lr = is_lr;
        r.inst_word = dr.static_opcode;
        r.strictly_ordered = dr.is_sc;
        r.serialize_after = dr.serialize_after;
        r.fault = dr.fault;
        r.fault_addr = dr.fault_addr;
        r.fault_addr2 = dr.fault_addr2;
        r.fault_inst = dr.fault_inst;
        r.branch_type = dr.branch_type as u8;
        r.is_uncond = dr.is_uncond;
        r.uop_idx = dr.uop_idx;
        r.is_last_uop = dr.is_last_uop;
        r
    }

    /// Build a static `TraceTemplate` from an accepted `DynInstDecodeRename` (C13a).
    pub fn build_trace_template(dr: &DynInstDecodeRename) -> TraceTemplate {
        let mut tpl = TRACE_TEMPLATE_EMPTY;
        tpl.inst = dr.static_opcode;
        tpl.op_class = dr.op_class;
        tpl.is_32bit = dr.inst_size == 4;
        tpl.src_count = dr.num_srcs as u8;
        tpl.dest_count = dr.num_dests as u8;
        let mut si = 0usize;
        while si < dr.num_srcs && si < MAX_SRC_REGS {
            tpl.srcs[si] = TraceOperand {
                class: dr.flat_src_reg[si].reg_class as u8,
                index: dr.flat_src_reg[si].index as u8,
            };
            si = si.wrapping_add(1);
        }
        let mut di = 0usize;
        while di < dr.num_dests && di < MAX_DEST_REGS {
            tpl.dests[di] = TraceOperand {
                class: dr.flat_dest_reg[di].reg_class as u8,
                index: dr.flat_dest_reg[di].index as u8,
            };
            di = di.wrapping_add(1);
        }
        let mut ctrl = 0u16;
        if dr.is_branch || dr.is_call || dr.is_return || dr.is_uncond {
            ctrl |= 0x1;
        }
        if dr.serialize_before || dr.serialize_after || dr.is_barrier {
            ctrl |= 0x2;
        }
        tpl.controls = ctrl;
        tpl
    }

    pub fn build_rename_record(
        dr: &DynInstDecodeRename,
        inst_idx: usize,
        lookup_resp: &RenameMapLookupResp,
        rename_resp: &RenameMapRenameResp,
        sb_resp: &RenameScoreboardQueryResp<{ MAX_WIDTH * MAX_SRC_REGS }>,
        sre_id: usize,
        rob_idx: usize,
        rob_gen: u8,
        alloc_no: i64,
    ) -> RenameInstRecord {
        let mut rec = RENAME_INST_RECORD_EMPTY;
        rec.seqnum = dr.seqnum;
        rec.tid = dr.tid;
        rec.pc = dr.pc;
        rec.bb_idx = dr.bb_idx;
        rec.num_srcs = dr.num_srcs;
        rec.num_dests = dr.num_dests;
        rec.static_opcode = dr.static_opcode;
        rec.category = opclass_to_category(dr.op_class, dr.static_opcode);
        rec.special_class = tag_to_special_class(dr.static_opcode);
        rec.is_nop = dr.is_nop;
        rec.is_load = dr.is_load || is_mem_read_op(dr.op_class);
        rec.is_store = dr.is_store || is_mem_write_op(dr.op_class);
        let (is_lr, amo_op, is_acq, is_rel) = decode_amo_meta(dr.static_opcode);
        rec.is_atomic = dr.is_atomic;
        rec.is_sc = dr.is_sc;
        rec.is_lr = is_lr;
        rec.amo_op = amo_op;
        rec.uop_idx = dr.uop_idx;
        rec.is_last_uop = dr.is_last_uop;
        rec.vec_uop = dr.vec_uop;
        rec.vec_uop_count = dr.vec_uop_count;
        rec.is_acquire = is_acq;
        rec.is_release = is_rel;
        rec.force_virt = dr.force_virt;
        rec.load_execute = dr.load_execute;
        rec.is_floating = is_floating_op(dr.op_class);
        rec.is_control = dr.is_branch || dr.is_uncond || dr.is_return;
        rec.pred_pc = dr.pred_pc;
        rec.inst_size = if dr.inst_size == 0 { 4 } else { dr.inst_size };
        rec.mem_size = crate::cl::decode::pure::extract_mem_size(dr.static_opcode);
        rec.is_signed = crate::cl::decode::pure::extract_is_signed(dr.static_opcode);
        rec.cbo_type = crate::cl::decode::pure::extract_cbo_type(dr.static_opcode);
        rec.fault = dr.fault;
        rec.fault_addr = dr.fault_addr;
        rec.fault_addr2 = dr.fault_addr2;
        rec.fault_inst = dr.fault_inst;
        rec.sre_id = Some(sre_id);
        rec.rob_idx = rob_idx;
        rec.rob_gen = rob_gen;
        rec.alloc_no = alloc_no;

        let src_base = inst_idx.wrapping_mul(MAX_SRC_REGS);
        let mut s = 0;
        while s < dr.num_srcs && s < MAX_SRC_REGS {
            let slot = src_base.wrapping_add(s);
            if lookup_resp.valid[slot] {
                rec.phys_src_reg[s] = lookup_resp.phys_reg[slot];
            }
            rec.src_ready[s] = sb_resp.ready[slot];
            s += 1;
        }
        let is_vec_mem_v0 = ((dr.static_opcode & 0x7F) == 0x07 || (dr.static_opcode & 0x7F) == 0x27)
            && { let f3 = (dr.static_opcode >> 12) & 0x7; f3 == 0 || f3 == 5 || f3 == 6 || f3 == 7 };
        if (dr.op_class == crate::cl::types::OPCLASS_SIMD_ADD || is_vec_mem_v0) && dr.num_srcs < MAX_SRC_REGS {
            let mslot = src_base.wrapping_add(MAX_SRC_REGS - 1);
            if lookup_resp.valid[mslot] {
                rec.phys_mask_reg = lookup_resp.phys_reg[mslot];
            }
        }
        let dst_base = inst_idx.wrapping_mul(MAX_DEST_REGS);
        let mut d = 0;
        while d < dr.num_dests && d < MAX_DEST_REGS {
            let slot = dst_base.wrapping_add(d);
            rec.phys_dest_reg[d] = rename_resp.new_phys_reg[slot];
            rec.phys_old_dest_reg[d] = rename_resp.prev_phys_reg[slot];
            d += 1;
        }
        rec
    }
}

#[cl_component]
pub struct RenameCL<
    const NT: usize = MAX_THREADS,
    const Q_CAP: usize = 16,
    const NUM_CKPTS: usize = MAX_CHECKPOINTS,
    const ROB_SZ: usize = ROB_SIZE,
    const CKPT_INTERVAL: usize = SQUASH_CHECKPOINT_INTERVAL,
> {
    // Per-thread FSM & stall state.
    #[state(default = [RENAME_IDLE; NT])]
    pub state_status: [u8; NT],
    #[state(default = [0; NT])]
    pub state_rob_ins_d1: [usize; NT],
    #[state(default = [0; NT])]
    pub state_rob_ins_d2: [usize; NT],
    #[state(default = [0; NT])]
    pub state_rob_ins_d3: [usize; NT],
    #[state(default = true)]
    pub state_decode_rdy: bool,
    #[state(default = [false; NT])]
    pub state_stalls_iew: [bool; NT],
    #[state(default = [None; NT])]
    pub state_serialize_inst: [Option<DynInstDecodeRename>; NT],
    #[state(default = [false; NT])]
    pub state_resume_serialize: [bool; NT],
    #[state(default = [false; NT])]
    pub state_resume_unblocking: [bool; NT],
    #[state(default = [ProbeVal::new(0); NT])]
    pub state_squash_seqnum: [ProbeVal<u64>; NT],
    #[state(default = [false; NT])]
    pub state_rob_squashing: [bool; NT],
    #[state(default = [false; NT])]
    pub state_fip_full: [bool; NT],

    // ADR 0005 checkpoint state.
    #[state(default = [ProbeVal::new(0); NT])]
    pub state_ckpt_seqnum: [ProbeVal<u64>; NT],
    #[state(default = [false; NT])]
    pub state_restore_pending: [bool; NT],
    #[state(default = [false; NT])]
    pub state_ckpt_save_pending: [bool; NT],
    #[state(default = [false; NT])]
    pub state_ckpt_forced: [bool; NT],
    #[state(default = [0; NT])]
    pub state_interval_counter: [usize; NT],
    #[state(default = [false; NT])]
    pub state_replay_walk_done: [bool; NT],
    #[state(default = [false; NT])]
    pub state_free_walk_done: [bool; NT],
    #[state(default = 0)]
    pub state_ckpt_next_free: usize,

    // Global & backward-bus output latches.
    #[state(default = 0)]
    pub state_rr_ptr: usize,
    #[state(default = [false; NT])]
    pub state_bc_rename_block: [bool; NT],
    #[state(default = [false; NT])]
    pub state_bc_rename_unblock: [bool; NT],

    // Per-thread insts and skid ring buffers.
    #[state(default = [[DYN_INST_DR_EMPTY; Q_CAP]; NT])]
    state_insts_data: [[DynInstDecodeRename; Q_CAP]; NT],
    #[state(default = [0; NT])]
    state_insts_head: [usize; NT],
    #[state(default = [0; NT])]
    pub state_insts_count: [usize; NT],

    #[state(default = [[DYN_INST_DR_EMPTY; Q_CAP]; NT])]
    state_skid_data: [[DynInstDecodeRename; Q_CAP]; NT],
    #[state(default = [0; NT])]
    state_skid_head: [usize; NT],
    #[state(default = [0; NT])]
    pub state_skid_count: [usize; NT],

    // Layer-1 pending inputs (`vis = bypass`).
    #[pending(vis = bypass)]
    pending_decode: Pending<DecodeToRenameReq<MAX_WIDTH>>,
    #[pending(vis = bypass)]
    pending_bc: Pending<RenameBackwardCtrl<NT>>,
    #[pending(vis = bypass)]
    pending_walk: Pending<RenameROBSquashWalkResp<SQUASH_WIDTH>>,

    // Staged commit delta.
    #[pending]
    next_step: Pending<RenameStepDelta<NT, Q_CAP>>,

    // Caller outputs to FreeList, RenameMap, Scoreboard, ROB, Commit FIP, Dispatch.
    #[caller]
    pub fl_alloc: Caller<RenameFreeListReq<ALLOC_WIDTH>, RenameFreeListResp<ALLOC_WIDTH>>,
    #[caller]
    pub fl_clear_alloc: Caller<(), ()>,
    #[caller]
    pub rmap_rename_bundle: Caller<
        (
            RenameMapLookupReq,
            RenameMapRenameReq,
            RenameFreeListResp<ALLOC_WIDTH>,
            usize,
        ),
        (RenameMapLookupResp, RenameMapRenameResp),
    >,
    #[caller]
    pub rmap_set_req: Caller<(RenameMapSetReq, usize), RenameMapSetResp>,
    #[caller]
    pub rmap_clear_bypass: Caller<(), ()>,
    #[caller]
    pub rmap_ckpt_save: Caller<RenameMapCheckpointSaveReq, ()>,
    #[caller]
    /// Registered free-slot bitmask from `RenameMapCL` (0 logic depth); `0`
    /// means every non-boot checkpoint slot is still live in the ROB, so
    /// rename stalls before rename / ROB insert / IEW dispatch.
    pub rmap_ckpt_free_mask: Caller<(), u64>,
    #[caller]
    pub rmap_ckpt_restore: Caller<RenameMapCheckpointRestoreReq, RenameMapCheckpointRestoreResp>,
    #[caller]
    pub rmap_arch_restore: Caller<RenameMapArchRestoreReq, ()>,
    #[caller]
    pub sb_query: Caller<
        RenameScoreboardQueryReq<{ MAX_WIDTH * MAX_SRC_REGS }>,
        RenameScoreboardQueryResp<{ MAX_WIDTH * MAX_SRC_REGS }>,
    >,
    #[caller]
    pub sb_unset: Caller<RenameScoreboardUnsetReq<{ MAX_WIDTH * MAX_DEST_REGS }>, ()>,
    #[caller]
    pub sb_set: Caller<RenameScoreboardSetReq<{ SQUASH_WIDTH * MAX_DEST_REGS }>, ()>,
    #[caller]
    pub rob_insert: Caller<RenameROBInsertReq<MAX_WIDTH>, RenameROBInsertResp<MAX_WIDTH, NT>>,
    #[caller]
    pub rob_ckpt_save: Caller<ROBCkptSaveReq, ROBCkptSaveResp>,
    #[caller]
    pub rob_ckpt_restore: Caller<ROBCkptRestoreReq, ROBCkptRestoreResp>,
    #[caller]
    pub cmt_fip_write: Caller<RenameCommitFIPWriteReq, RenameCommitFIPWriteResp>,
    #[caller]
    pub rename_to_iew: Caller<RenameToIEWReq, ()>,
    /// C13a (FE-8/FE-9): optional accepted-uop capture port to `TraceBuilderCL` (enabled when TRACE_ENABLE).
    #[caller]
    pub trace_capture_accept: Vec<Caller<TraceCaptureAcceptBatch, ()>>,
}

impl<
        const NT: usize,
        const Q_CAP: usize,
        const NUM_CKPTS: usize,
        const ROB_SZ: usize,
        const CKPT_INTERVAL: usize,
    > RenameCL<NT, Q_CAP, NUM_CKPTS, ROB_SZ, CKPT_INTERVAL>
{
    pub fn construct() -> Self {
        assert!(NT >= 1 && Q_CAP >= MAX_WIDTH && NUM_CKPTS >= 1 && CKPT_INTERVAL >= 1);
        Self::cl_new()
    }

    /// Enable optional C13a `trace_capture_accept` caller port before `sim.add_named`.
    pub fn enable_trace_capture(&mut self) {
        self.trace_capture_accept = vec![Caller::unbound()];
    }
}

#[cl_impl]
impl<
        const NT: usize,
        const Q_CAP: usize,
        const NUM_CKPTS: usize,
        const ROB_SZ: usize,
        const CKPT_INTERVAL: usize,
    > RenameCL<NT, Q_CAP, NUM_CKPTS, ROB_SZ, CKPT_INTERVAL>
{
    #[callee(rdy = !self.pending_decode.valid() && self.state_decode_rdy, vis = bypass)]
    pub fn decode_from(&mut self, req: DecodeToRenameReq<MAX_WIDTH>) {
        self.pending_decode.set(req);
    }

    #[callee(rdy = !self.pending_bc.valid(), vis = bypass)]
    pub fn backward_ctrl(&mut self, req: RenameBackwardCtrl<NT>) {
        self.pending_bc.set(req);
    }

    #[callee(rdy = !self.pending_walk.valid(), vis = bypass)]
    pub fn rob_squash_walk(&mut self, req: RenameROBSquashWalkResp<SQUASH_WIDTH>) {
        self.pending_walk.set(req);
    }

    #[once]
    pub fn up_rename(&mut self) {
        let mut next_status = self.state_status;
        let mut next_stalls_iew = self.state_stalls_iew;
        let mut next_serialize_inst = self.state_serialize_inst;
        let mut next_resume_serialize = self.state_resume_serialize;
        let mut next_resume_unblocking = self.state_resume_unblocking;
        let mut next_squash_seqnum = self.state_squash_seqnum;
        let mut next_rob_squashing = self.state_rob_squashing;
        let mut next_fip_full = self.state_fip_full;
        let mut next_ckpt_seqnum = self.state_ckpt_seqnum;
        let mut next_restore_pending = self.state_restore_pending;
        let mut next_ckpt_save_pending = self.state_ckpt_save_pending;
        let mut next_ckpt_forced = self.state_ckpt_forced;
        let mut next_interval_counter = self.state_interval_counter;
        let mut next_replay_walk_done = self.state_replay_walk_done;
        let mut next_free_walk_done = self.state_free_walk_done;
        let mut next_ckpt_next_free = self.state_ckpt_next_free;
        let mut next_rr_ptr = self.state_rr_ptr;
        let mut next_bc_rename_block = [false; NT];
        let mut next_bc_rename_unblock = [false; NT];
        let mut next_rob_ins_d1 = [0usize; NT];
        let next_rob_ins_d2 = self.state_rob_ins_d1;
        let next_rob_ins_d3 = self.state_rob_ins_d2;

        let mut insts_data = self.state_insts_data;
        let mut insts_head = self.state_insts_head;
        let mut insts_count = self.state_insts_count;
        let mut skid_data = self.state_skid_data;
        let mut skid_head = self.state_skid_head;
        let mut skid_count = self.state_skid_count;

        let mut free_rob = [ROB_SZ; NT];
        let mut free_iq = [64usize; NT];
        let mut free_lq = [32usize; NT];
        let mut free_sq = [32usize; NT];
        let mut free_disp = [16usize; NT];
        let mut rob_empty = [true; NT];
        let mut rob_alloc_ptr = [0usize; NT];
        let mut rob_gen = [0u8; NT];
        let mut squashed_this_cycle = [false; NT];

        // ---- Phase 2: Backward control bus ----
        if let Some(bc) = self.pending_bc.try_consume() {
            let mut t = 0;
            while t < NT {
                if bc.rename_squash[t] {
                    squashed_this_cycle[t] = true;
                    let sq_seq = bc.squash_seqnum[t];
                    if self.state_status[t] == RENAME_SERIALIZE_STALL {
                        next_serialize_inst[t] = None;
                        next_bc_rename_unblock[t] = true;
                    }
                    if self.state_status[t] == RENAME_UNBLOCKING {
                        next_resume_unblocking[t] = true;
                    }
                    next_status[t] = RENAME_SQUASHING;
                    next_squash_seqnum[t] = sq_seq;
                    insts_head[t] = 0;
                    insts_count[t] = 0;
                    skid_head[t] = 0;
                    skid_count[t] = 0;
                    next_fip_full[t] = false;

                    if bc.trap_squash[t] {
                        next_ckpt_seqnum[t] = sq_seq;
                        next_restore_pending[t] = true;
                        next_interval_counter[t] = CKPT_INTERVAL;
                        next_ckpt_save_pending[t] = false;
                        next_ckpt_forced[t] = true;
                        if t == 0 {
                            next_ckpt_next_free = if NUM_CKPTS > 1 { 1 } else { 0 };
                        }
                        if self.rmap_arch_restore.rdy() {
                            self.rmap_arch_restore
                                .call(RenameMapArchRestoreReq { tid: t });
                        }
                        if self.rob_ckpt_restore.rdy() {
                            let ridx = if bc.squash_instr_rob_idx[t] >= 0 {
                                Some(bc.squash_instr_rob_idx[t] as usize)
                            } else {
                                None
                            };
                            let _ = self.rob_ckpt_restore.call(ROBCkptRestoreReq {
                                tid: t,
                                seqnum: sq_seq,
                                rob_idx: ridx,
                                rob_idx_prev: bc.squash_boundary_prev[t],
                                restore_ckpt_id: None,
                            });
                        }
                    } else {
                        // Branch mispredict squash: P8/P6 checkpoint restore CAM in RenameMap.
                        let live = {
                            let cap = ROB_SZ;
                            cap.saturating_sub(bc.free_rob_entries[t])
                        };
                        let resp = self.rmap_ckpt_restore.call(RenameMapCheckpointRestoreReq {
                            valid: true,
                            ckpt_id: 0,
                            tid: t,
                            seqnum: sq_seq,
                            rob_idx: bc.squash_instr_rob_idx[t],
                            boundary_prev: bc.squash_boundary_prev[t],
                            boot_squash: bc.squash_instr_rob_idx[t] < 0,
                            alloc_ptr: bc.rob_alloc_ptr[t] as i32,
                            gen: bc.rob_gen[t] & 0x3,
                            live_entries: live,
                        });
                        next_ckpt_seqnum[t] = resp.seqnum;
                        next_restore_pending[t] = true;
                        next_interval_counter[t] = CKPT_INTERVAL;
                        next_ckpt_save_pending[t] = false;
                        next_ckpt_forced[t] = true;
                        if self.rob_ckpt_restore.rdy() {
                            let _ = self.rob_ckpt_restore.call(ROBCkptRestoreReq {
                                tid: t,
                                seqnum: resp.seqnum,
                                rob_idx: None,
                                rob_idx_prev: false,
                                restore_ckpt_id: resp.slot,
                            });
                        }
                    }

                    next_replay_walk_done[t] = false;
                    next_free_walk_done[t] = false;
                }

                if bc.iew_block[t] {
                    next_stalls_iew[t] = true;
                }
                if bc.iew_unblock[t] {
                    next_stalls_iew[t] = false;
                }
                next_rob_squashing[t] = bc.rob_squashing[t];
                free_rob[t] = bc.free_rob_entries[t].saturating_sub(self.state_rob_ins_d1[t]);
                free_iq[t] = bc.free_iq_entries[t].saturating_sub(self.state_rob_ins_d1[t]);
                free_lq[t] = bc.free_lq_entries[t];
                free_sq[t] = bc.free_sq_entries[t];
                let disp_inflight = self.state_rob_ins_d1[t].wrapping_add(self.state_rob_ins_d2[t]).wrapping_add(self.state_rob_ins_d3[t]);
                free_disp[t] = (bc.free_disp_entries[t] as usize).saturating_sub(disp_inflight);
                rob_empty[t] = bc.rob_empty[t];
                rob_alloc_ptr[t] = bc.rob_alloc_ptr[t];
                rob_gen[t] = bc.rob_gen[t] & 0x3;
                t += 1;
            }
        }

        // ---- Phase 3: Decode input -> insts or skid ----
        if let Some(dreq) = self.pending_decode.try_consume() {
            let mut i = 0;
            while i < MAX_WIDTH && i < dreq.size {
                if dreq.valid[i] {
                    let inst = dreq.insts[i];
                    let tid = inst.tid;
                    if tid < NT && !squashed_this_cycle[tid] {
                        let st = self.state_status[tid];
                        if st == RENAME_BLOCKED
                            || st == RENAME_UNBLOCKING
                            || st == RENAME_SERIALIZE_STALL
                        {
                            if skid_count[tid] < Q_CAP {
                                let tail = skid_head[tid].wrapping_add(skid_count[tid]) % Q_CAP;
                                skid_data[tid][tail] = inst;
                                skid_count[tid] = skid_count[tid].wrapping_add(1);
                            }
                        } else if insts_count[tid] < Q_CAP {
                            let tail = insts_head[tid].wrapping_add(insts_count[tid]) % Q_CAP;
                            insts_data[tid][tail] = inst;
                            insts_count[tid] = insts_count[tid].wrapping_add(1);
                        }
                    }
                }
                i += 1;
            }
        }

        // ---- Phase 4: Per-thread FSM & rename loop ----
        let walk_opt = if self.pending_walk.valid() {
            Some(self.pending_walk.try_consume())
        } else {
            None
        };
        let walk_val = match walk_opt {
            Some(Some(w)) => Some(w),
            _ => None,
        };

        let mut to_iew_idx = 0usize;
        let mut trace_cap_batch = TRACE_CAPTURE_ACCEPT_BATCH_EMPTY;
        let mut ti = 0;
        while ti < NT && to_iew_idx < MAX_WIDTH {
            let tid = next_rr_ptr.wrapping_add(ti) % NT;
            let status = next_status[tid];
            ti += 1;

            // --- Squashing ---
            if status == RENAME_SQUASHING {
                if self.state_restore_pending[tid] {
                    next_restore_pending[tid] = false;
                }
                if let Some(walk) = walk_val {
                    if !self.state_fip_full[tid] {
                        if walk.abort {
                            if self.rmap_clear_bypass.rdy() {
                                self.rmap_clear_bypass.call(());
                            }
                            next_replay_walk_done[tid] = false;
                            next_free_walk_done[tid] = false;
                        } else {
                            // Process Phase 2 (replay) and Phase 3 (free) beats.
                            let mut set_req = RMAP_SET_REQ_EMPTY;
                            let mut fip_req = RENAME_CMT_FIP_WRITE_EMPTY;
                            fip_req.tid = tid;
                            let mut sb_set_req = pure::empty_sb_set_req();
                            let mut has_fip = false;

                            let mut slot = 0;
                            while slot < SQUASH_WIDTH {
                                if walk.valid[slot] {
                                    let ph = walk.phase[slot];
                                    let nd = walk.num_dests[slot];
                                    let mut d = 0;
                                    while d < nd && d < MAX_DEST_REGS {
                                        let idx = slot.wrapping_mul(MAX_DEST_REGS).wrapping_add(d);
                                        if walk.allocated_new[slot][d] {
                                            if ph == 0 {
                                                set_req.valid[idx] = true;
                                                set_req.arch_reg[idx] = walk.arch_reg[slot][d];
                                                set_req.phys_reg[idx] = walk.new_phys_reg[slot][d];
                                            } else if ph == 1 {
                                                fip_req.valid[idx] = true;
                                                fip_req.phys_reg[idx] = walk.new_phys_reg[slot][d];
                                                has_fip = true;
                                                if walk.arch_reg[slot][d].reg_class
                                                    == REG_CLASS_MISC
                                                {
                                                    sb_set_req.valid[idx] = true;
                                                    sb_set_req.phys_reg[idx] =
                                                        walk.new_phys_reg[slot][d];
                                                }
                                            }
                                        }
                                        d += 1;
                                    }
                                }
                                slot += 1;
                            }

                            if self.rmap_set_req.rdy() {
                                let _ = self.rmap_set_req.call((set_req, tid));
                            }
                            let mut fip_full = false;
                            if has_fip && self.cmt_fip_write.rdy() {
                                let fresp = self.cmt_fip_write.call(fip_req);
                                fip_full = fresp.fip_full;
                            }
                            next_fip_full[tid] = fip_full;
                            if self.sb_set.rdy() {
                                self.sb_set.call(sb_set_req);
                            }

                            if walk.replay_walk_done {
                                next_replay_walk_done[tid] = true;
                            }
                            if walk.free_walk_done {
                                next_free_walk_done[tid] = true;
                            }
                        }

                        if next_replay_walk_done[tid] && next_free_walk_done[tid] {
                            if next_resume_serialize[tid] {
                                next_resume_serialize[tid] = false;
                                next_status[tid] = RENAME_SERIALIZE_STALL;
                            } else if next_resume_unblocking[tid] {
                                next_resume_unblocking[tid] = false;
                                next_status[tid] = RENAME_UNBLOCKING;
                            } else {
                                next_status[tid] = RENAME_RUNNING;
                            }
                        }
                    }
                }
                continue;
            }

            // --- SerializeStall ---
            if status == RENAME_SERIALIZE_STALL {
                if rob_empty[tid] {
                    if let Some(held) = next_serialize_inst[tid] {
                        // Always push held back to the front of insts (which drains before
                        // skid in RENAME_UNBLOCKING) so program order is preserved even when
                        // both insts and skid are non-empty.
                        if insts_count[tid] < Q_CAP {
                            insts_head[tid] =
                                insts_head[tid].wrapping_add(Q_CAP).wrapping_sub(1) % Q_CAP;
                            insts_data[tid][insts_head[tid]] = held;
                            insts_count[tid] = insts_count[tid].wrapping_add(1);
                        } else if skid_count[tid] < Q_CAP {
                            skid_head[tid] =
                                skid_head[tid].wrapping_add(Q_CAP).wrapping_sub(1) % Q_CAP;
                            skid_data[tid][skid_head[tid]] = held;
                            skid_count[tid] = skid_count[tid].wrapping_add(1);
                        }
                        next_serialize_inst[tid] = None;
                    }
                    next_status[tid] = RENAME_UNBLOCKING;
                } else {
                    next_bc_rename_block[tid] = true;
                }
                continue;
            }

            // --- Blocked ---
            if status == RENAME_BLOCKED {
                if !next_stalls_iew[tid] {
                    next_status[tid] = RENAME_UNBLOCKING;
                } else {
                    next_bc_rename_block[tid] = true;
                }
                continue;
            }

            // --- Unblocking / Running / Idle source selection ---
            let use_skid = if status == RENAME_UNBLOCKING {
                if insts_count[tid] > 0 {
                    false
                } else if skid_count[tid] == 0 {
                    next_bc_rename_unblock[tid] = true;
                    next_status[tid] = RENAME_RUNNING;
                    continue;
                } else {
                    true
                }
            } else {
                false
            };

            // Pre-loop rdy checks (M0 dispatch, M1 rename_map bypass).
            if !self.rename_to_iew.rdy() || !self.rmap_rename_bundle.rdy() || !self.fl_alloc.rdy() {
                next_bc_rename_block[tid] = true;
                if status == RENAME_RUNNING || status == RENAME_IDLE {
                    next_status[tid] = RENAME_BLOCKED;
                }
                continue;
            }

            if self.state_ckpt_save_pending[tid] {
                next_ckpt_save_pending[tid] = false;
            }

            let q_cnt = if use_skid {
                skid_count[tid]
            } else {
                insts_count[tid]
            };
            if q_cnt == 0 {
                if status == RENAME_RUNNING {
                    next_status[tid] = RENAME_IDLE;
                }
                continue;
            }

            let min_ri = if free_rob[tid] < free_iq[tid] {
                free_rob[tid]
            } else {
                free_iq[tid]
            };
            let min_free = if min_ri < free_disp[tid] {
                min_ri
            } else {
                free_disp[tid]
            };
            if min_free == 0 {
                next_bc_rename_block[tid] = true;
                if status == RENAME_RUNNING || status == RENAME_IDLE {
                    next_status[tid] = RENAME_BLOCKED;
                }
                continue;
            }

            let max_w = MAX_WIDTH;
            let rem_bw = max_w.wrapping_sub(to_iew_idx);
            let max_a = if min_free < q_cnt { min_free } else { q_cnt };
            let max_insts = if max_a < rem_bw { max_a } else { rem_bw };

            // Collect bundle up to C5 checkpoint trigger or SerializeBefore.
            let mut collected = [DYN_INST_DR_EMPTY; MAX_WIDTH];
            let mut num_renamed = 0usize;
            let mut ckpt_trig_off: Option<usize> = None;
            let mut ckpt_trig_seq = ProbeVal::new(0u64);
            let mut ckpt_pick: Option<usize> = None;
            let mut ckpt_pending_stall = false;
            let mut lq_rem = free_lq[tid];
            let mut sq_rem = free_sq[tid];

            let mut elapsed_sim = next_interval_counter[tid];
            let mut fmask_cached: Option<u64> = None;
            let mut off = 0;
            while off < max_insts {
                let mut inst = if use_skid {
                    let idx = skid_head[tid].wrapping_add(off) % Q_CAP;
                    skid_data[tid][idx]
                } else {
                    let idx = insts_head[tid].wrapping_add(off) % Q_CAP;
                    insts_data[tid][idx]
                };
                let is_ld = inst.is_load || pure::is_mem_read_op(inst.op_class);
                let is_st = inst.is_store || pure::is_mem_write_op(inst.op_class);
                if is_ld && lq_rem == 0 {
                    break;
                }
                if is_st && sq_rem == 0 {
                    break;
                }

                // SerializeBefore stall: finish any older instructions in this bundle first
                // so we only pop & hold when at the head of the bundle (num_renamed == 0).
                if inst.serialize_before {
                    if num_renamed == 0 {
                        inst.serialize_before = false;
                        next_serialize_inst[tid] = Some(inst);
                        next_status[tid] = RENAME_SERIALIZE_STALL;
                        next_bc_rename_block[tid] = true;
                        if use_skid {
                            skid_head[tid] = skid_head[tid].wrapping_add(1) % Q_CAP;
                            skid_count[tid] = skid_count[tid].wrapping_sub(1);
                        } else {
                            insts_head[tid] = insts_head[tid].wrapping_add(1) % Q_CAP;
                            insts_count[tid] = insts_count[tid].wrapping_sub(1);
                        }
                    }
                    break;
                }

                // ADR-0012 checkpoint trigger selection:
                // - Verified direct unconditional jumps/calls skip ordinary requests.
                // - Full checkpoint pool suppresses ordinary requests without stalling or
                //   resetting the interval counter, stopping before mandatory boundaries.
                // - One precise prefix snapshot per bundle; younger ordinary branches share it.
                let is_direct_uncond = inst.branch_type == crate::cl::types::BranchType::DirectUncond
                    || inst.branch_type == crate::cl::types::BranchType::CallDirect;
                let is_cond_or_ind = inst.op_class == OPCLASS_COND_BRANCH
                    || (inst.op_class == OPCLASS_DIRECT_BRANCH && !is_direct_uncond)
                    || inst.branch_type == crate::cl::types::BranchType::IndirectUncond || inst.branch_type == crate::cl::types::BranchType::IndirectCond
                    || inst.branch_type == crate::cl::types::BranchType::CallIndirect
                    || inst.branch_type == crate::cl::types::BranchType::Return;
                let is_ser = inst.serialize_before || inst.serialize_after;
                let int_hit = elapsed_sim >= CKPT_INTERVAL;
                let mandatory = next_ckpt_forced[tid] || int_hit || is_ser;

                if mandatory {
                    if ckpt_trig_off.is_some() {
                        // Independent mandatory boundary starts the next bundle.
                        break;
                    }
                    if self.state_ckpt_save_pending[tid] {
                        ckpt_pending_stall = true;
                        break;
                    }
                    let fmask = match fmask_cached {
                        Some(m) => m,
                        None => {
                            let m = if self.rmap_ckpt_free_mask.rdy() {
                                self.rmap_ckpt_free_mask.call(())
                            } else {
                                1u64
                            };
                            fmask_cached = Some(m);
                            m
                        }
                    };
                    if fmask == 0 {
                        ckpt_pending_stall = true;
                        break;
                    }
                    ckpt_pick = Some(fmask.trailing_zeros() as usize);
                    ckpt_trig_off = Some(off);
                    ckpt_trig_seq = inst.seqnum;
                    elapsed_sim = 0;
                } else if is_cond_or_ind && ckpt_trig_off.is_none() {
                    let fmask = match fmask_cached {
                        Some(m) => m,
                        None => {
                            let m = if self.rmap_ckpt_free_mask.rdy() {
                                self.rmap_ckpt_free_mask.call(())
                            } else {
                                1u64
                            };
                            fmask_cached = Some(m);
                            m
                        }
                    };
                    if fmask == 0 {
                        // ADR-0012 TC-26 B: suppress ordinary save on exhausted pool.
                        elapsed_sim = elapsed_sim.wrapping_add(1);
                    } else if self.state_ckpt_save_pending[tid] {
                        // Busy save path with free capacity stalls before selected lane.
                        ckpt_pending_stall = true;
                        break;
                    } else {
                        ckpt_pick = Some(fmask.trailing_zeros() as usize);
                        ckpt_trig_off = Some(off);
                        ckpt_trig_seq = inst.seqnum;
                        elapsed_sim = 0;
                    }
                } else {
                    elapsed_sim = elapsed_sim.wrapping_add(1);
                }

                if is_ld {
                    lq_rem = lq_rem.saturating_sub(1);
                }
                if is_st {
                    sq_rem = sq_rem.saturating_sub(1);
                }
                collected[num_renamed] = inst;
                num_renamed = num_renamed.wrapping_add(1);

                // Preserve existing serialization stop after SerializeAfter.
                if inst.serialize_after {
                    break;
                }
                off += 1;
            }

            if num_renamed == 0 {
                if next_status[tid] != RENAME_SERIALIZE_STALL {
                    next_bc_rename_block[tid] = true;
                    if (status == RENAME_RUNNING || status == RENAME_IDLE)
                        && ckpt_trig_off.is_none()
                        && !ckpt_pending_stall
                    {
                        next_status[tid] = RENAME_BLOCKED;
                    }
                }
                continue;
            }

            // Build lookup_req & rename_req -> fl_alloc -> rmap_rename_bundle.
            let mut lookup_req = RMAP_LOOKUP_REQ_EMPTY;
            let mut rename_req = RMAP_RENAME_REQ_EMPTY;
            let mut ii = 0;
            while ii < num_renamed {
                let dr = collected[ii];
                let sb = ii.wrapping_mul(MAX_SRC_REGS);
                let mut s = 0;
                while s < dr.num_srcs && s < MAX_SRC_REGS {
                    let slot = sb.wrapping_add(s);
                    lookup_req.valid[slot] = true;
                    lookup_req.arch_reg[slot] = dr.flat_src_reg[s];
                    s += 1;
                }
                let is_vec_mem_v0 = ((dr.static_opcode & 0x7F) == 0x07 || (dr.static_opcode & 0x7F) == 0x27)
            && { let f3 = (dr.static_opcode >> 12) & 0x7; f3 == 0 || f3 == 5 || f3 == 6 || f3 == 7 };
        if (dr.op_class == crate::cl::types::OPCLASS_SIMD_ADD || is_vec_mem_v0) && dr.num_srcs < MAX_SRC_REGS {
                    let mslot = sb.wrapping_add(MAX_SRC_REGS - 1);
                    lookup_req.valid[mslot] = true;
                    lookup_req.arch_reg[mslot] = crate::cl::types::RegId {
                        reg_class: crate::cl::types::REG_CLASS_VEC,
                        index: 0,
                    };
                }
                let db = ii.wrapping_mul(MAX_DEST_REGS);
                let mut d = 0;
                while d < dr.num_dests && d < MAX_DEST_REGS {
                    let slot = db.wrapping_add(d);
                    rename_req.valid[slot] = true;
                    rename_req.arch_reg[slot] = dr.flat_dest_reg[d];
                    d += 1;
                }
                ii += 1;
            }

            let fl_req = crate::cl::rename_map::pure::build_fl_alloc_req(&rename_req);
            let fl_resp = self.fl_alloc.call(fl_req);
            let (lookup_resp, rename_resp) =
                self.rmap_rename_bundle
                    .call((lookup_req, rename_req, fl_resp, tid));

            // Check all dests successfully renamed.
            let mut all_valid = true;
            let mut vi = 0;
            while vi < num_renamed && all_valid {
                let dr = collected[vi];
                let mut d = 0;
                while d < dr.num_dests && d < MAX_DEST_REGS {
                    let slot = vi.wrapping_mul(MAX_DEST_REGS).wrapping_add(d);
                    if !rename_resp.valid[slot] {
                        all_valid = false;
                        break;
                    }
                    d += 1;
                }
                vi += 1;
            }
            if !all_valid {
                if self.rmap_clear_bypass.rdy() {
                    self.rmap_clear_bypass.call(());
                }
                if self.fl_clear_alloc.rdy() {
                    self.fl_clear_alloc.call(());
                }
                next_bc_rename_block[tid] = true;
                if status == RENAME_RUNNING || status == RENAME_IDLE {
                    next_status[tid] = RENAME_BLOCKED;
                }
                continue;
            }

            // sb_unset BEFORE sb_query (same-cycle WAW -> RAW dependency).
            let mut sb_unset_req = pure::empty_sb_unset_req();
            let mut ui = 0;
            while ui < num_renamed {
                let dr = collected[ui];
                let db = ui.wrapping_mul(MAX_DEST_REGS);
                let mut d = 0;
                while d < dr.num_dests && d < MAX_DEST_REGS {
                    let slot = db.wrapping_add(d);
                    sb_unset_req.valid[slot] = true;
                    sb_unset_req.phys_reg[slot] = rename_resp.new_phys_reg[slot];
                    d += 1;
                }
                ui += 1;
            }
            if self.sb_unset.rdy() {
                self.sb_unset.call(sb_unset_req);
            }

            let mut sb_query_req = pure::empty_sb_query_req();
            let mut qi = 0;
            while qi < num_renamed {
                let dr = collected[qi];
                let sb = qi.wrapping_mul(MAX_SRC_REGS);
                let mut s = 0;
                while s < dr.num_srcs && s < MAX_SRC_REGS {
                    let slot = sb.wrapping_add(s);
                    sb_query_req.valid[slot] = true;
                    sb_query_req.phys_reg[slot] = lookup_resp.phys_reg[slot];
                    s += 1;
                }
                qi += 1;
            }
            let sb_resp = if self.sb_query.rdy() {
                self.sb_query.call(sb_query_req)
            } else {
                pure::empty_sb_query_resp_ready()
            };

            // Build & call rob_insert.
            let mut rob_req = pure::empty_rob_insert_req();
            rob_req.tid = tid;
            let mut ri = 0;
            while ri < num_renamed {
                let dr = collected[ri];
                let mut pd = [PHYS_REG_ZERO; MAX_DEST_REGS];
                let db = ri.wrapping_mul(MAX_DEST_REGS);
                let mut d = 0;
                while d < dr.num_dests && d < MAX_DEST_REGS {
                    let slot = db.wrapping_add(d);
                    pd[d] = rename_resp.new_phys_reg[slot];
                    rob_req.allocated_new[ri][d] = rename_resp.new_phys_reg[slot].flat_index
                        != rename_resp.prev_phys_reg[slot].flat_index;
                    d += 1;
                }
                rob_req.valid[ri] = true;
                rob_req.inst[ri] = pure::build_rob_insert_inst(&dr, pd);
                rob_req.set_can_commit[ri] =
                    dr.is_nop || dr.is_barrier;
                rob_req.set_executed[ri] = dr.is_nop;
                ri += 1;
            }

            let rob_resp = self.rob_insert.call(rob_req);
            let mut num_accepted = 0usize;
            let mut ai = 0;
            while ai < num_renamed {
                if rob_resp.ack[ai] {
                    num_accepted = num_accepted.wrapping_add(1);
                } else {
                    break;
                }
                ai += 1;
            }

            if num_accepted == 0 {
                if self.rmap_clear_bypass.rdy() {
                    self.rmap_clear_bypass.call(());
                }
                if self.fl_clear_alloc.rdy() {
                    self.fl_clear_alloc.call(());
                }
                next_bc_rename_block[tid] = true;
                if status == RENAME_RUNNING || status == RENAME_IDLE {
                    next_status[tid] = RENAME_BLOCKED;
                }
                continue;
            }

            // Dispatch accepted bundle to IEW.
            let mut iew_req = RENAME_TO_IEW_REQ_EMPTY;
            let mut di = 0;
            while di < num_accepted {
                iew_req.valid[di] = true;
                iew_req.insts[di] = pure::build_rename_record(
                    &collected[di],
                    di,
                    &lookup_resp,
                    &rename_resp,
                    &sb_resp,
                    rob_resp.sre_id[di],
                    rob_resp.rob_idx[di],
                    rob_resp.rob_gen[di],
                    rob_resp.rob_alloc_no[di],
                );
                di += 1;
            }
            iew_req.size = num_accepted;
            self.rename_to_iew.call(iew_req);
            to_iew_idx = to_iew_idx.wrapping_add(num_accepted);
            if !self.trace_capture_accept.is_empty() {
                let mut ci = 0usize;
                while ci < num_accepted && trace_cap_batch.count < 8 {
                    let dr = collected[ci];
                    trace_cap_batch.items[trace_cap_batch.count] = TraceCaptureAccept {
                        valid: true,
                        tid: tid as u8,
                        is_first_uop: dr.uop_idx == 0,
                        is_last_uop: dr.is_last_uop,
                        from_trace: dr.from_trace,
                        rob_tag: rob_resp.rob_idx[ci] as u16,
                        orig_pc: dr.pc,
                        ft_token: FT_TOKEN_EMPTY,
                        line_ref: dr.line_ref,
                        trace_ctx: dr.trace_ctx,
                        template: pure::build_trace_template(&dr),
                    };
                    trace_cap_batch.count = trace_cap_batch.count.wrapping_add(1);
                    ci = ci.wrapping_add(1);
                }
            }

            // ADR-0005 / ADR-0012: checkpoint save ONLY after both ROB insert & IEW dispatch succeed.
            let mut saved_prefix_end: Option<usize> = None;
            if let Some(toff) = ckpt_trig_off {
                if toff < num_accepted && !self.state_ckpt_save_pending[tid] {
                    let save_slot = match ckpt_pick {
                        Some(s) => s,
                        None => {
                            if NUM_CKPTS > 1 && next_ckpt_next_free == 0 {
                                1
                            } else {
                                next_ckpt_next_free % NUM_CKPTS
                            }
                        }
                    };
                    let trig_rob = rob_resp.rob_idx[toff];
                    let trig_alloc = rob_resp.rob_alloc_no[toff];
                    let gen_save = rob_resp.rob_gen[toff] & 0x3;
                    if self.rmap_ckpt_save.rdy() {
                        self.rmap_ckpt_save.call(RenameMapCheckpointSaveReq {
                            valid: true,
                            ckpt_id: save_slot,
                            tid,
                            seqnum: ckpt_trig_seq,
                            rob_idx: trig_rob as i32,
                            gen: gen_save,
                            prefix_count: (toff.wrapping_add(1)) as u8,
                        });
                        next_ckpt_save_pending[tid] = true;
                        next_ckpt_forced[tid] = false;
                        saved_prefix_end = Some(toff.wrapping_add(1));
                        next_ckpt_next_free = if NUM_CKPTS > 1 {
                            let nxt = save_slot.wrapping_add(1);
                            if nxt >= NUM_CKPTS { 1 } else { nxt }
                        } else {
                            0
                        };
                        if self.rob_ckpt_save.rdy() {
                            let _ = self.rob_ckpt_save.call(ROBCkptSaveReq {
                                tid,
                                seqnum: ckpt_trig_seq,
                                rob_idx: trig_rob,
                                alloc_no: trig_alloc,
                                ckpt_id: save_slot,
                            });
                        }
                    }
                }
            }

            // Pop accepted instructions from queue.
            if use_skid {
                skid_head[tid] = skid_head[tid].wrapping_add(num_accepted) % Q_CAP;
                skid_count[tid] = skid_count[tid].wrapping_sub(num_accepted);
            } else {
                insts_head[tid] = insts_head[tid].wrapping_add(num_accepted) % Q_CAP;
                insts_count[tid] = insts_count[tid].wrapping_sub(num_accepted);
            }
            next_rob_ins_d1[tid] = num_accepted;
            next_interval_counter[tid] = match saved_prefix_end {
                Some(pe) => num_accepted.saturating_sub(pe),
                None => next_interval_counter[tid].wrapping_add(num_accepted),
            };
            if status == RENAME_IDLE {
                next_status[tid] = RENAME_RUNNING;
            }
            if num_accepted < num_renamed {
                next_bc_rename_block[tid] = true;
                if status == RENAME_RUNNING || status == RENAME_IDLE {
                    next_status[tid] = RENAME_BLOCKED;
                }
            }
        }

        if NT > 1 {
            next_rr_ptr = self.state_rr_ptr.wrapping_add(1) % NT;
        }

        if !self.trace_capture_accept.is_empty() && trace_cap_batch.count > 0 {
            let cap_port = 0usize;
            if self.trace_capture_accept[cap_port].rdy() {
                self.trace_capture_accept[cap_port].call(trace_cap_batch);
            }
        }

        self.next_step.set(RenameStepDelta {
            next_status,
            next_stalls_iew,
            next_serialize_inst,
            next_resume_serialize,
            next_resume_unblocking,
            next_squash_seqnum,
            next_rob_squashing,
            next_fip_full,
            next_ckpt_seqnum,
            next_restore_pending,
            next_ckpt_save_pending,
            next_ckpt_forced,
            next_interval_counter,
            next_replay_walk_done,
            next_free_walk_done,
            next_ckpt_next_free,
            next_rr_ptr,
            next_bc_rename_block,
            next_bc_rename_unblock,
            next_insts_data: insts_data,
            next_insts_head: insts_head,
            next_insts_count: insts_count,
            next_skid_data: skid_data,
            next_skid_head: skid_head,
            next_skid_count: skid_count,
            next_rob_ins_d1,
            next_rob_ins_d2,
            next_rob_ins_d3,
            next_decode_rdy: {
                let mut ok = true;
                let mut rt = 0;
                while rt < NT {
                    if insts_count[rt].wrapping_add(MAX_WIDTH) > Q_CAP
                        || skid_count[rt].wrapping_add(MAX_WIDTH) > Q_CAP
                    {
                        ok = false;
                    }
                    rt += 1;
                }
                ok
            },
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        if let Some(d) = self.next_step.try_consume() {
            self.state_status = d.next_status;
            self.state_stalls_iew = d.next_stalls_iew;
            self.state_serialize_inst = d.next_serialize_inst;
            self.state_resume_serialize = d.next_resume_serialize;
            self.state_resume_unblocking = d.next_resume_unblocking;
            self.state_squash_seqnum = d.next_squash_seqnum;
            self.state_rob_squashing = d.next_rob_squashing;
            self.state_fip_full = d.next_fip_full;
            self.state_ckpt_seqnum = d.next_ckpt_seqnum;
            self.state_restore_pending = d.next_restore_pending;
            self.state_ckpt_save_pending = d.next_ckpt_save_pending;
            self.state_ckpt_forced = d.next_ckpt_forced;
            self.state_interval_counter = d.next_interval_counter;
            self.state_replay_walk_done = d.next_replay_walk_done;
            self.state_free_walk_done = d.next_free_walk_done;
            self.state_ckpt_next_free = d.next_ckpt_next_free;
            self.state_rr_ptr = d.next_rr_ptr;
            self.state_bc_rename_block = d.next_bc_rename_block;
            self.state_bc_rename_unblock = d.next_bc_rename_unblock;
            self.state_insts_data = d.next_insts_data;
            self.state_insts_head = d.next_insts_head;
            self.state_insts_count = d.next_insts_count;
            self.state_skid_data = d.next_skid_data;
            self.state_skid_head = d.next_skid_head;
            self.state_skid_count = d.next_skid_count;
            self.state_rob_ins_d1 = d.next_rob_ins_d1;
            self.state_rob_ins_d2 = d.next_rob_ins_d2;
            self.state_rob_ins_d3 = d.next_rob_ins_d3;
            self.state_decode_rdy = d.next_decode_rdy;
        }
    }
}

// ---- Phase 2H: Wide Rename Control & ADR-0012 Checkpoint Selection (Rename §§1–4) ----
// Accepts common credit-limited prefix up to `RENAME_WIDTH` (8), skips verified
// direct unconditional jumps/calls, suppresses ordinary saves on full checkpoint
// pool while stopping before mandatory boundaries (interval == 16, force after
// recovery, serialization), enforces busy-save-path structural hazard, and resets
// interval only on an accepted save.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct RenameLaneInput {
    pub valid: bool,
    pub is_cond_or_indirect: bool,
    pub is_direct_uncond: bool,
    pub direct_target_verified: bool,
    pub is_serialize_before: bool,
    pub is_serialize_after: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct RenameWideOffer {
    pub valid: bool,
    pub count: usize,
    pub lanes: [RenameLaneInput; MAX_WIDTH],
    pub rob_free: usize,
    pub phys_free: usize,
    pub dispatch_credits: usize,
    pub ckpt_free_slots: usize,
    pub save_path_busy: bool,
    pub rob_empty: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct RenameWideDecision {
    pub accepted_count: usize,
    pub save_triggered: bool,
    pub save_lane: u8,
    pub skipped_ordinary_saves: u8,
    pub stopped_for_mandatory_ckpt: bool,
    pub stopped_for_busy_save: bool,
}

const RENAME_WIDE_DECISION_EMPTY: RenameWideDecision = RenameWideDecision {
    accepted_count: 0,
    save_triggered: false,
    save_lane: 0,
    skipped_ordinary_saves: 0,
    stopped_for_mandatory_ckpt: false,
    stopped_for_busy_save: false,
};

#[cl_component]
pub struct RenameWideCtrlCL<const INTERVAL: usize = 16> {
    #[state(default = 0)]
    pub elapsed_since_save: usize,
    #[state(default = false)]
    pub force_next_save: bool,
    #[state(default = RENAME_WIDE_DECISION_EMPTY)]
    pub last_decision: RenameWideDecision,

    #[probe(state, layer = "perf", default = 0)]
    pub perf_accepted_uops: ratchet::ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_saves_taken: ratchet::ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_ordinary_saves_skipped: ratchet::ProbeState<u64>,

    #[pending(vis = bypass)]
    pending_offer: ratchet::Pending<RenameWideOffer>,
    #[pending(vis = bypass)]
    pending_after_recovery: ratchet::Pending<bool>,
}

impl<const INTERVAL: usize> RenameWideCtrlCL<INTERVAL> {
    pub fn construct() -> Self {
        assert!(INTERVAL >= 1);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const INTERVAL: usize> RenameWideCtrlCL<INTERVAL> {
    #[callee(vis = bypass)]
    pub fn offer_group(&mut self, offer: RenameWideOffer) {
        if offer.valid {
            self.pending_offer.set(offer);
        }
    }

    /// Signal completion of a recovery so the first accepted lane requires a mandatory save.
    #[callee(vis = bypass)]
    pub fn mark_recovery_complete(&mut self) {
        self.pending_after_recovery.set(true);
    }

    #[commit]
    pub fn apply(&mut self) {
        self.last_decision = RenameWideDecision {
            accepted_count: 0,
            save_triggered: false,
            save_lane: 0,
            skipped_ordinary_saves: 0,
            stopped_for_mandatory_ckpt: false,
            stopped_for_busy_save: false,
        };

        if self.pending_after_recovery.try_consume().unwrap_or(false) {
            self.force_next_save = true;
            self.elapsed_since_save = 0;
        }

        if let Some(off) = self.pending_offer.try_consume() {
            let mut max_n = off.count;
            if off.rob_free < max_n { max_n = off.rob_free; }
            if off.phys_free < max_n { max_n = off.phys_free; }
            if off.dispatch_credits < max_n { max_n = off.dispatch_credits; }
            if MAX_WIDTH < max_n { max_n = MAX_WIDTH; }

            let mut acc = 0usize;
            let mut save_taken = false;
            let mut save_lane = 0u8;
            let mut skipped_ord = 0u8;
            let mut stopped_mand = false;
            let mut stopped_busy = false;
            let mut elapsed = self.elapsed_since_save;
            let mut forced = self.force_next_save;

            let mut i = 0usize;
            while i < max_n {
                let ln = off.lanes[i];
                if !ln.valid {
                    break;
                }
                // Serialize-before waits at head for older work to retire.
                if ln.is_serialize_before && (i > 0 || !off.rob_empty) {
                    break;
                }

                let mandatory = forced || elapsed >= INTERVAL || ln.is_serialize_before || ln.is_serialize_after;
                // Skip verified direct unconditional jumps/calls (ADR-0012 / Rename §2).
                let ordinary_req = ln.is_cond_or_indirect
                    || (ln.is_direct_uncond && !ln.direct_target_verified);

                if mandatory {
                    if save_taken {
                        // A later independent mandatory boundary starts another group!
                        break;
                    }
                    if off.ckpt_free_slots == 0 {
                        stopped_mand = true;
                        break;
                    }
                    if off.save_path_busy {
                        stopped_busy = true;
                        break;
                    }
                    save_taken = true;
                    save_lane = i as u8;
                    forced = false;
                    elapsed = 0;
                } else if ordinary_req && !save_taken {
                    if off.ckpt_free_slots == 0 {
                        // Full pool suppresses ordinary save without consuming a slot or resetting counter!
                        skipped_ord = skipped_ord.wrapping_add(1);
                        elapsed = if elapsed < INTERVAL { elapsed.wrapping_add(1) } else { INTERVAL };
                    } else if off.save_path_busy {
                        // With free capacity, a busy save path stops admission before selected lane.
                        stopped_busy = true;
                        break;
                    } else {
                        save_taken = true;
                        save_lane = i as u8;
                        elapsed = 0;
                    }
                } else {
                    // Normal lane or later ordinary branch sharing the group's snapshot.
                    elapsed = if elapsed < INTERVAL { elapsed.wrapping_add(1) } else { INTERVAL };
                }

                acc = acc.wrapping_add(1);
                // Serialize-after stops younger admission after accepting this lane.
                if ln.is_serialize_after {
                    break;
                }
                i = i.wrapping_add(1);
            }

            self.elapsed_since_save = elapsed;
            self.force_next_save = forced;
            self.last_decision = RenameWideDecision {
                accepted_count: acc,
                save_triggered: save_taken,
                save_lane,
                skipped_ordinary_saves: skipped_ord,
                stopped_for_mandatory_ckpt: stopped_mand,
                stopped_for_busy_save: stopped_busy,
            };
            ratchet::probe!(self.perf_accepted_uops += acc as u64);
            if save_taken {
                ratchet::probe!(self.perf_saves_taken += 1);
            }
            if skipped_ord > 0 {
                ratchet::probe!(self.perf_ordinary_saves_skipped += skipped_ord as u64);
            }
        }
    }
}
