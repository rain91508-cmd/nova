//! ISA phased compute/decode, generated from the Sail phased layer
//! (`sail/model/phased/`) by the sail-rust backend
//! (`tools/sail-rust/`). Generated code lives in [`gen::phased`] inside
//! a `#[ratchet::cl_pure]` module named `pure`; this module re-exports
//! it so CL actions call `pure::compute_*` / `pure::decode`.
//!
//! Admitted slice: P1 nine int/control categories (166 classes) plus
//! P2 ten LSU/AMO/LR-SC/CSR/SYSTEM categories (103 classes) plus
//! P3 seven
//! scalar FP categories (114 classes: F/D plus Zfh half and Zfa
//! forms; Zfbfmin is config-off and no BF16 class is admitted).
//! `compute_fpu_*` takes the [`SysState`] snapshot for frm/
//! fflags/FS and returns `result_0` (raw destination bits, H/S
//! NaN-boxed), the raised `flags`, and the post-state `delta`
//! (fflags accrued, FS dirtied on F-register writes); SoftFloat
//! arithmetic lowers to the exact FP runtime re-exported as
//! `pure::riscv_*` (see `tools/sail-rust/README.md`). Memory is two-phase:
//! `compute_lsu_*` checks legality/EA/effective privilege against a
//! [`SysState`] snapshot and returns a typed effect
//! ([`LoadRequest`]/[`StoreWrite`]/[`AmoEffect`]/[`LrScEffect`]);
//! `load_result`/`amo_result` own completion data semantics.
//! `compute_csr` reuses the Sail model's scattered
//! `check_CSR_result`/`read_CSR`/`write_CSR` clauses over the
//! snapshot and returns the post-state in `CsrEffect::delta`.
//! `compute_system_*` returns [`SystemEffect`]. Phased does not fault
//! load/store/AMO misalignment (flag only), does no
//! translation/PMP/page-fault generation, and does not decide
//! reservation/SC success, fence/TLB execution, or trap entry; see
//! `sail/PATCHES.md` for the legality boundary and snapshot
//! obligations (`Enables::cur` is the dynamic currentlyEnabled set
//! the owner derives per call).
//!
//! P4-lite vector: decode partition plus per-register uop
//! interface stubs (336 tags in five categories:
//! `CatVecCompute` 316, `CatVecExtract` 4, `CatVecLoad` 7,
//! `CatVecStore` 6, `CatVecConfig` 3; vector tags
//! 327 -> 336 and, with the P5 scalar fringe below, decode
//! admission 710 -> 726; the last nine compute tags are the P5
//! Zvbb/Zvbc partial restore: vandn.vv/vx, vwsll.vv/vx/vi,
//! vclmul.vv/vx, vclmulh.vv/vx). Compute bodies are assert-fail skeletons
//! (`compute_vec_*` / `vec_load_result` panic naming the
//! category) until full P4; `vec_uop_plan` is real and
//! splits LMUL>1 work into per-register uops
//! ([`VecComputeOperands`] chunk bundles, whole-group
//! exception bundle for permute/gather/slide/compress,
//! accumulator threading for reductions). `Decoded`
//! gains `vm`/`nf`; vector decode is SEW-faithful (the
//! owner stamps `enables.sew` from vtype before
//! `decode_snapshot`; `decode` keeps sew=64). No pyisa
//! comparison for vector (user ruling). See
//! docs/records/audit_2026-12-23-sail-p4-gate.md.
//!
//! P5 scalar fringe (scalar admission 383 -> 390): Zcmp stack
//! ops (one sequence effect, all-or-nothing commit) and double
//! moves, Zcmt table jumps (two-phase `jvt` table load;
//! `SysState` gains `jvt` and the Smrnmi `mn*` CSR fields),
//! `mnret` as a SYSTEM_PRIV return effect, Zcf real semantics
//! on RV32 (illegal on RV64), `ori_hint` as a distinct tag with
//! ori semantics, and gem5 M5Op as a decode-only pseudo tag +
//! owner effect (no Sail clause). `enable_zcd=false` selects
//! the cm.* world in the shared c.fsdsp space. Pyisa
//! `sinval_vvma` is Sail SINVAL_VMA (no distinct encoding).
//! See docs/records/audit_2026-12-23-sail-p5-gate.md.
//!
//! Operand shapes mirror the pyisa phase dataclasses plus documented
//! additions: `word` (encoding word), `zca_enabled` on control
//! categories, and the per-category `imm` convention documented in
//! the Sail source. Decode returns an explicit [`DecodeStatus`]:
//! admitted, non-admitted legal, or illegal, with `mem_size`/`aq`/
//! `rl`/`tso` filled for the P2 categories.

pub mod gen {
    pub mod isa_config;
    pub mod phased;
}

pub mod pure;
pub mod runtime;

pub use gen::phased::pure::{
    AccessKind, AmoEffect, AmoOp, AmoResult, Category, CboKind,
    CsrEffect, DecodeStatus, Decoded, Enables, ExtSet, Fault,
    FenceEffect, FpuCompareResult, FpuFliResult,
    FpuFloatToIntResult, FpuFmaResult, FpuIntToFloatResult,
    FpuRiResult, FpuRrResult, GuestFault, InvalBarrierEffect,
    LoadRequest,
    LrScEffect, Priv, PseudoEffect, PseudoOperands, ReturnEffect, TrapEffect,
    StoreWrite, SysState, SystemEffect, TableJumpEffect,
    TableJumpOperands, TableJumpResult,
    Tag, TlbEffect, TlbScope, VecComputeOperands,
    VecComputeResult, VecConfigResult, VecExtractResult,
    VecGroup, VecMemEffect, VecSplitKind, VecStoreEffect,
    VecUopPlan, ZcmpMvOperands, ZcmpMvResult, ZcmpStackEffect,
    ZcmpStackOperands, ZcmpStackResult,
};
