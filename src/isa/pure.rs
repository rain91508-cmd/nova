//! Hand-written seam over the generated `#[cl_pure]` module.
//! The generated functions themselves live in
//! `crate::isa::gen::phased::pure` (inline module, as `cl_pure`
//! requires macro-visible bodies); they are re-exported here under the
//! `pure` path CL actions must use.

pub use crate::isa::gen::phased::pure::{
    amo_result, compute_branch, compute_csr, compute_int_alu_cm_mv,
    compute_int_alu_ri, compute_int_alu_rr, compute_jump_cj,
    compute_jump_cjr, compute_jump_jal, compute_jump_jalr,
    compute_lsu_atomic, compute_lsu_float_load, compute_lsu_float_store,
    compute_lsu_int_load, compute_lsu_int_store, compute_lsu_lr_sc,
    compute_lui_auipc, compute_system_fence, compute_system_fence_i,
    compute_system_priv, decode, decode_snapshot, fault_cause,
    load_result, nova_enables,
};
pub use crate::isa::gen::phased::pure::{
    AccessKind, AmoEffect, AmoOp, AmoResult, BranchOperands,
    BranchResult, Category, CboKind, Counteren, Counterin, CsrEffect,
    CsrOperands, DecodeStatus, Decoded, Enables, ExtSet, Fault, Fcsr,
    FenceEffect, GuestFault, HEnvcfg, Hstateen0, Hstateen1, Hstateen2,
    Hstateen3, Hstatus, InvalBarrierEffect, IntAluCmMvOperands,
    IntAluCmMvResult, IntAluRiOperands, IntAluRiResult,
    IntAluRrOperands, IntAluRrResult, JumpCjOperands, JumpCjResult,
    JumpCjrOperands, JumpCjrResult, JumpJalOperands, JumpJalResult,
    JumpJalrOperands, JumpJalrResult, LoadRequest, LoadResultVal,
    LrScEffect, LsuAtomicOperands, LsuFloatLoadOperands,
    LsuFloatStoreOperands, LsuIntLoadOperands, LsuIntStoreOperands,
    LsuLrScOperands, LuiAuipcOperands, LuiAuipcResult, MEnvcfg,
    Mcause, Medeleg, Minterrupts, Misa, Mstateen0, Mstateen1,
    Mstateen2, Mstateen3, Mstatus, Mtvec, Priv, ReturnEffect, SEnvcfg,
    Seccfg, Sstateen0, Sstateen1, Sstateen2, Sstateen3, StoreWrite,
    SysState, SystemEffect, SystemFenceIOperands, SystemFenceOperands,
    SystemPrivOperands, Tag, TControl, TDisabled, TExtra, TInfo,
    TlbEffect, TlbScope, Trigger, Vcsr, Vtype,
};
