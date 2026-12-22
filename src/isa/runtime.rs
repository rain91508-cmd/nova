//! Hand-written helpers for the ISA seam. The generated code is
//! self-contained; this module only carries the decode-parameter
//! convention shared by tests and non-CL callers.

/// `rv_type` encoding used by the decode API: 1 = RV64, 0 = RV32.
pub const RV64: u8 = 1;
/// `rv_type` encoding used by the decode API: 1 = RV64, 0 = RV32.
pub const RV32: u8 = 0;
