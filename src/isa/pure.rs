//! Hand-written seam over the generated `#[cl_pure]` module.
//! The generated functions themselves live in
//! `crate::isa::gen::phased::pure` (inline module, as `cl_pure`
//! requires macro-visible bodies); they are re-exported here under the
//! `pure` path CL actions must use.

pub use crate::isa::gen::phased::pure::{
    compute_branch, compute_int_alu_cm_mv, compute_int_alu_ri,
    compute_int_alu_rr, compute_jump_cj, compute_jump_cjr,
    compute_jump_jal, compute_jump_jalr, compute_lui_auipc, decode,
    decode_snapshot, nova_enables,
};
pub use crate::isa::gen::phased::pure::{
    BranchOperands, BranchResult, Category, DecodeStatus, Decoded,
    Enables, Fault, IntAluCmMvOperands, IntAluCmMvResult,
    IntAluRiOperands, IntAluRiResult, IntAluRrOperands, IntAluRrResult,
    JumpCjOperands, JumpCjResult, JumpCjrOperands, JumpCjrResult,
    JumpJalOperands, JumpJalResult, JumpJalrOperands, JumpJalrResult,
    LuiAuipcOperands, LuiAuipcResult, Tag,
};
