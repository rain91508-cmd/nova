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
    compute_fpu_compare, compute_fpu_fli, compute_fpu_float_to_int,
    compute_fpu_fma, compute_fpu_int_to_float, compute_fpu_ri,
    compute_fpu_rr, compute_lsu_int_load, compute_lsu_int_store,
    compute_lsu_lr_sc,
    compute_lui_auipc, compute_system_fence, compute_system_fence_i,
    compute_system_priv, compute_trap_entry, compute_vec_compute,
    compute_vec_config, compute_vec_extract,
    compute_vec_group, compute_vec_load, compute_vec_store,
    compute_pseudo_op, compute_table_jump, compute_zcmp_mv,
    compute_zcmp_stack, decode, decode_snapshot, fault_cause,
    legalize_medeleg, legalize_mideleg, legalize_misa, legalize_mstatus,
    legalize_senvcfg, legalize_sstatus,
    load_result, nova_enables, table_jump_result, vec_load_result,
    vec_uop_plan, zcmp_stack_result,
};
pub use crate::isa::gen::phased::pure::{
    AccessKind, AmoEffect, AmoOp, AmoResult, BranchOperands,
    BranchResult, Category, CboKind, Counteren, Counterin, CsrEffect,
    CsrOperands, DecodeStatus, Decoded, Enables, ExtSet, Fault, Fcsr,
    FenceEffect, FpuCompareOperands, FpuCompareResult, FpuFliOperands,
    FpuFliResult, FpuFloatToIntOperands, FpuFloatToIntResult,
    FpuFmaOperands, FpuFmaResult, FpuIntToFloatOperands,
    FpuIntToFloatResult, FpuRiOperands, FpuRiResult, FpuRrOperands,
    FpuRrResult, GuestFault, HEnvcfg, Hstateen0, Hstateen1, Hstateen2,
    Hstateen3, Hstatus, InvalBarrierEffect, IntAluCmMvOperands,
    IntAluCmMvResult, IntAluRiOperands, IntAluRiResult,
    IntAluRrOperands, IntAluRrResult, JumpCjOperands, JumpCjResult,
    JumpCjrOperands, JumpCjrResult, JumpJalOperands, JumpJalResult,
    JumpJalrOperands, JumpJalrResult, LoadRequest, LoadResultVal,
    LrScEffect, LsuAtomicOperands, LsuFloatLoadOperands,
    LsuFloatStoreOperands, LsuIntLoadOperands, LsuIntStoreOperands,
    LsuLrScOperands, LuiAuipcOperands, LuiAuipcResult, MEnvcfg,
    PseudoEffect, PseudoOperands, TableJumpEffect,
    TableJumpOperands, TableJumpResult, ZcmpMvOperands,
    ZcmpMvResult, ZcmpStackEffect, ZcmpStackOperands,
    ZcmpStackResult,
    Mcause, Medeleg, Minterrupts, Misa, Mstateen0, Mstateen1,
    Mstateen2, Mstateen3, Mstatus, Mtvec, Priv, ReturnEffect, TrapEffect, SEnvcfg,
    Seccfg, Sstateen0, Sstateen1, Sstateen2, Sstateen3, StoreWrite,
    SysState, SystemEffect, SystemFenceIOperands, SystemFenceOperands,
    SystemPrivOperands, Tag, TControl, TDisabled, TExtra, TInfo,
    TlbEffect, TlbScope, Trigger, Vcsr, VecComputeGroupOperands,
    VecComputeOperands, VecComputeResult, VecConfigOperands,
    VecConfigResult, VecExtractOperands, VecExtractResult,
    VecGroup, VecLoadOperands, VecMemEffect, VecSplitKind,
    VecStoreEffect, VecStoreOperands, VecUopPlan, Vtype,
};
/// Exact FP runtime (P3): the SoftFloat vals of
/// `sail/model/core/softfloat_interface.sail`, lowered by the
/// sail-rust backend to `crate::isa::pure::riscv_*` calls from
/// the generated phased code. Implemented in
/// `crate::isa::runtime::pure` (a `#[ratchet::cl_pure]`
/// module) and re-exported here under the
/// `pure` path, the same
/// convention as the generated functions above. Signatures are
/// listed in the generated-code header and
/// `tools/sail-rust/README.md`; `riscv_f32ToBF16` is not
/// admitted (Zfbfmin config-off).
pub use crate::isa::runtime::pure::{
    riscv_f16_add, riscv_f16_sub, riscv_f16_mul, riscv_f16_div,
    riscv_f32_add, riscv_f32_sub, riscv_f32_mul, riscv_f32_div,
    riscv_f64_add, riscv_f64_sub, riscv_f64_mul, riscv_f64_div,
    riscv_f16_mul_add, riscv_f32_mul_add, riscv_f64_mul_add, riscv_f16_sqrt,
    riscv_f32_sqrt, riscv_f64_sqrt, riscv_f16_to_i32, riscv_f16_to_ui32,
    riscv_i32_to_f16, riscv_ui32_to_f16, riscv_f16_to_i64, riscv_f16_to_ui64,
    riscv_i64_to_f16, riscv_ui64_to_f16, riscv_f32_to_i32, riscv_f32_to_ui32,
    riscv_i32_to_f32, riscv_ui32_to_f32, riscv_f32_to_i64, riscv_f32_to_ui64,
    riscv_i64_to_f32, riscv_ui64_to_f32, riscv_f64_to_i32, riscv_f64_to_ui32,
    riscv_i32_to_f64, riscv_ui32_to_f64, riscv_f64_to_i64, riscv_f64_to_ui64,
    riscv_i64_to_f64, riscv_ui64_to_f64, riscv_f16_to_f32, riscv_f16_to_f64,
    riscv_f32_to_f64, riscv_f32_to_f16, riscv_f64_to_f16, riscv_f64_to_f32,
    riscv_f16_lt, riscv_f16_lt_quiet, riscv_f16_le, riscv_f16_le_quiet,
    riscv_f16_eq, riscv_f32_lt, riscv_f32_lt_quiet, riscv_f32_le,
    riscv_f32_le_quiet, riscv_f32_eq, riscv_f64_lt, riscv_f64_lt_quiet,
    riscv_f64_le, riscv_f64_le_quiet, riscv_f64_eq, riscv_f16_round_to_int,
    riscv_f32_round_to_int, riscv_f64_round_to_int,
};

/// `#[cl_pure]` summary descriptors for the FP runtime above.
/// The generated phased code calls `crate::isa::pure::riscv_*`
/// from inside its own `#[cl_pure]` module, so the macro-emitted
/// call-site summary lookup resolves to
/// `crate::isa::pure::__cl_summary_riscv_*`; re-export the
/// descriptors from `crate::isa::runtime::pure` (where the
/// checked bodies live) under that path.
#[doc(hidden)]
pub use crate::isa::runtime::pure::{
    __cl_summary_riscv_f16_add,
    __cl_summary_riscv_f16_sub,
    __cl_summary_riscv_f16_mul,
    __cl_summary_riscv_f16_div,
    __cl_summary_riscv_f32_add,
    __cl_summary_riscv_f32_sub,
    __cl_summary_riscv_f32_mul,
    __cl_summary_riscv_f32_div,
    __cl_summary_riscv_f64_add,
    __cl_summary_riscv_f64_sub,
    __cl_summary_riscv_f64_mul,
    __cl_summary_riscv_f64_div,
    __cl_summary_riscv_f16_mul_add,
    __cl_summary_riscv_f32_mul_add,
    __cl_summary_riscv_f64_mul_add,
    __cl_summary_riscv_f16_sqrt,
    __cl_summary_riscv_f32_sqrt,
    __cl_summary_riscv_f64_sqrt,
    __cl_summary_riscv_f16_to_i32,
    __cl_summary_riscv_f16_to_ui32,
    __cl_summary_riscv_i32_to_f16,
    __cl_summary_riscv_ui32_to_f16,
    __cl_summary_riscv_f16_to_i64,
    __cl_summary_riscv_f16_to_ui64,
    __cl_summary_riscv_i64_to_f16,
    __cl_summary_riscv_ui64_to_f16,
    __cl_summary_riscv_f32_to_i32,
    __cl_summary_riscv_f32_to_ui32,
    __cl_summary_riscv_i32_to_f32,
    __cl_summary_riscv_ui32_to_f32,
    __cl_summary_riscv_f32_to_i64,
    __cl_summary_riscv_f32_to_ui64,
    __cl_summary_riscv_i64_to_f32,
    __cl_summary_riscv_ui64_to_f32,
    __cl_summary_riscv_f64_to_i32,
    __cl_summary_riscv_f64_to_ui32,
    __cl_summary_riscv_i32_to_f64,
    __cl_summary_riscv_ui32_to_f64,
    __cl_summary_riscv_f64_to_i64,
    __cl_summary_riscv_f64_to_ui64,
    __cl_summary_riscv_i64_to_f64,
    __cl_summary_riscv_ui64_to_f64,
    __cl_summary_riscv_f16_to_f32,
    __cl_summary_riscv_f16_to_f64,
    __cl_summary_riscv_f32_to_f64,
    __cl_summary_riscv_f32_to_f16,
    __cl_summary_riscv_f64_to_f16,
    __cl_summary_riscv_f64_to_f32,
    __cl_summary_riscv_f16_lt,
    __cl_summary_riscv_f16_lt_quiet,
    __cl_summary_riscv_f16_le,
    __cl_summary_riscv_f16_le_quiet,
    __cl_summary_riscv_f16_eq,
    __cl_summary_riscv_f32_lt,
    __cl_summary_riscv_f32_lt_quiet,
    __cl_summary_riscv_f32_le,
    __cl_summary_riscv_f32_le_quiet,
    __cl_summary_riscv_f32_eq,
    __cl_summary_riscv_f64_lt,
    __cl_summary_riscv_f64_lt_quiet,
    __cl_summary_riscv_f64_le,
    __cl_summary_riscv_f64_le_quiet,
    __cl_summary_riscv_f64_eq,
    __cl_summary_riscv_f16_round_to_int,
    __cl_summary_riscv_f32_round_to_int,
    __cl_summary_riscv_f64_round_to_int,
};

#[doc(hidden)]
pub use crate::isa::gen::phased::pure::{
    __cl_summary_amo_result, __cl_summary_compute_branch, __cl_summary_compute_csr,
    __cl_summary_compute_int_alu_cm_mv, __cl_summary_compute_int_alu_ri,
    __cl_summary_compute_int_alu_rr, __cl_summary_compute_jump_cj,
    __cl_summary_compute_jump_cjr, __cl_summary_compute_jump_jal,
    __cl_summary_compute_jump_jalr, __cl_summary_compute_lsu_atomic,
    __cl_summary_compute_lsu_float_load, __cl_summary_compute_lsu_float_store,
    __cl_summary_compute_fpu_compare, __cl_summary_compute_fpu_fli,
    __cl_summary_compute_fpu_float_to_int, __cl_summary_compute_fpu_fma,
    __cl_summary_compute_fpu_int_to_float, __cl_summary_compute_fpu_ri,
    __cl_summary_compute_fpu_rr, __cl_summary_compute_lsu_int_load,
    __cl_summary_compute_lsu_int_store, __cl_summary_compute_lsu_lr_sc,
    __cl_summary_compute_lui_auipc, __cl_summary_compute_system_fence,
    __cl_summary_compute_system_fence_i, __cl_summary_compute_system_priv, __cl_summary_compute_trap_entry, __cl_summary_compute_vec_compute,
    __cl_summary_compute_vec_config, __cl_summary_compute_vec_extract, __cl_summary_compute_vec_load, __cl_summary_compute_vec_store,
    __cl_summary_decode, __cl_summary_decode_snapshot, __cl_summary_fault_cause,
    __cl_summary_legalize_medeleg, __cl_summary_legalize_mideleg,
    __cl_summary_legalize_misa, __cl_summary_legalize_mstatus,
    __cl_summary_legalize_senvcfg, __cl_summary_legalize_sstatus,
    __cl_summary_load_result, __cl_summary_nova_enables,
};

pub use crate::isa::gen::isa_config::pure::default_enables;
#[doc(hidden)]
pub use crate::isa::gen::isa_config::pure::__cl_summary_default_enables;

pub use crate::isa::runtime::pure::{misa_from_enables, sys_state_zero};
#[doc(hidden)]
pub use crate::isa::runtime::pure::{__cl_summary_misa_from_enables, __cl_summary_sys_state_zero};
