//! ISA phased compute/decode, generated from the Sail phased layer
//! (`sail/model/phased/`) by the sail-rust backend
//! (`tools/sail-rust/`). Generated code lives in [`gen::phased`] inside
//! a `#[ratchet::cl_pure]` module named `pure`; this module re-exports
//! it so CL actions call `pure::compute_*` / `pure::decode`.
//!
//! Admitted slice (P1): the nine categories INT_ALU_RR, INT_ALU_RI,
//! LUI_AUIPC, INT_ALU_CM_MV, BRANCH, JUMP_JAL, JUMP_JALR, JUMP_CJ,
//! JUMP_CJR (166 classes). `cm.jt`/`cm.jalt` (Zcmt, absent from Sail)
//! return `Fault::Uncovered`. Operand shapes mirror the pyisa phase
//! dataclasses plus documented additions: `word` (encoding word, for
//! word-field semantics such as aes32/sm4 `bs`), `zca_enabled` on
//! control categories (jump alignment fault), and the per-category
//! `imm` convention documented in the Sail source. Decode returns an
//! explicit [`DecodeStatus`]: admitted, non-admitted legal, or illegal.

pub mod gen {
    pub mod phased;
}

pub mod pure;
pub mod runtime;

pub use gen::phased::pure::{
    Category, DecodeStatus, Decoded, Enables, Fault, Tag,
};
