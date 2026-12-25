//! PhysRegFile: per-class physical register file SRAMs, converted from
//! `phys_reg_file_cl.py`.
//!
//! Per-class SRAM arrays (`Int`, `Float`, `Vec`, `VecElem`, `VecPred`,
//! `Mat`, `CC`). Combinational read (`read_reg` callee family — supports
//! multi-cluster fan-out natively without PyMTL3 alias duplication),
//! registered write (per-class `write_reg_*` callee families, no
//! same-cycle write->read bypass). Thread-agnostic; `CC` class is omitted
//! when `NUM_CC == 0` (RISC-V).
//!
//! Write ports accept flat physical register indices (ADR 0025) and
//! subtract the class's flat-index base (`FLAT_INDEX_BASE_*`). In
//! `#[commit]`, the N-2 invariant asserts that no two write ports target
//! the same `(class, index)` in one cycle before committing to SRAM.

use crate::cl::params::{
    FLAT_INDEX_BASE_CC, FLAT_INDEX_BASE_FLOAT, FLAT_INDEX_BASE_INT, FLAT_INDEX_BASE_MAT,
    FLAT_INDEX_BASE_VEC, FLAT_INDEX_BASE_VEC_ELEM, FLAT_INDEX_BASE_VEC_PRED, NUM_PHYS_CC_REGS,
    NUM_PHYS_FLOAT_REGS, NUM_PHYS_INT_REGS, NUM_PHYS_MAT_REGS, NUM_PHYS_VEC_ELEM_REGS,
    NUM_PHYS_VEC_PRED_REGS, NUM_PHYS_VEC_REGS, WRITE_PORTS_CC, WRITE_PORTS_FLOAT, WRITE_PORTS_INT,
    WRITE_PORTS_MAT, WRITE_PORTS_VEC, WRITE_PORTS_VEC_ELEM, WRITE_PORTS_VEC_PRED,
};
use crate::cl::types::{
    PhysRegId, REG_CLASS_CC, REG_CLASS_FLOAT, REG_CLASS_INT, REG_CLASS_MAT, REG_CLASS_VEC,
    REG_CLASS_VEC_ELEM, REG_CLASS_VEC_PRED,
};
use ratchet::{cl_component, cl_impl, ClTrace, Pending};

/// Buffered scalar register write request (64-bit).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ScalarWrite {
    pub index: usize,
    pub value: u64,
}

/// Buffered wide register write request (128-bit: Vec / Mat).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct WideWrite {
    pub index: usize,
    pub value: u128,
}

#[cl_component]
pub struct PhysRegFile<
    const NUM_INT: usize = NUM_PHYS_INT_REGS,
    const NUM_FLOAT: usize = NUM_PHYS_FLOAT_REGS,
    const NUM_VEC: usize = NUM_PHYS_VEC_REGS,
    const NUM_VECELEM: usize = NUM_PHYS_VEC_ELEM_REGS,
    const NUM_VECPRED: usize = NUM_PHYS_VEC_PRED_REGS,
    const NUM_MAT: usize = NUM_PHYS_MAT_REGS,
    const NUM_CC: usize = NUM_PHYS_CC_REGS,
    const WP_INT: usize = WRITE_PORTS_INT,
    const WP_FLOAT: usize = WRITE_PORTS_FLOAT,
    const WP_VEC: usize = WRITE_PORTS_VEC,
    const WP_VECELEM: usize = WRITE_PORTS_VEC_ELEM,
    const WP_VECPRED: usize = WRITE_PORTS_VEC_PRED,
    const WP_MAT: usize = WRITE_PORTS_MAT,
    const WP_CC: usize = WRITE_PORTS_CC,
> {
    #[state(default = [0; NUM_INT])]
    state_int: [u64; NUM_INT],
    #[state(default = [0; NUM_FLOAT])]
    state_float: [u64; NUM_FLOAT],
    #[state(default = [0; NUM_VEC])]
    state_vec: [u128; NUM_VEC],
    #[state(default = [0; NUM_VECELEM])]
    state_vecelem: [u64; NUM_VECELEM],
    #[state(default = [0; NUM_VECPRED])]
    state_vecpred: [u64; NUM_VECPRED],
    #[state(default = [0; NUM_MAT])]
    state_mat: [u128; NUM_MAT],
    #[state(default = [0; NUM_CC])]
    state_cc: [u64; NUM_CC],

    #[pending]
    pending_int: [Pending<ScalarWrite>; WP_INT],
    #[pending]
    pending_float: [Pending<ScalarWrite>; WP_FLOAT],
    #[pending]
    pending_vec: [Pending<WideWrite>; WP_VEC],
    #[pending]
    pending_vecelem: [Pending<ScalarWrite>; WP_VECELEM],
    #[pending]
    pending_vecpred: [Pending<ScalarWrite>; WP_VECPRED],
    #[pending]
    pending_mat: [Pending<WideWrite>; WP_MAT],
    #[pending]
    pending_cc: [Pending<ScalarWrite>; WP_CC],
}

impl<
        const NUM_INT: usize,
        const NUM_FLOAT: usize,
        const NUM_VEC: usize,
        const NUM_VECELEM: usize,
        const NUM_VECPRED: usize,
        const NUM_MAT: usize,
        const NUM_CC: usize,
        const WP_INT: usize,
        const WP_FLOAT: usize,
        const WP_VEC: usize,
        const WP_VECELEM: usize,
        const WP_VECPRED: usize,
        const WP_MAT: usize,
        const WP_CC: usize,
    >
    PhysRegFile<
        NUM_INT,
        NUM_FLOAT,
        NUM_VEC,
        NUM_VECELEM,
        NUM_VECPRED,
        NUM_MAT,
        NUM_CC,
        WP_INT,
        WP_FLOAT,
        WP_VEC,
        WP_VECELEM,
        WP_VECPRED,
        WP_MAT,
        WP_CC,
    >
{
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl<
        const NUM_INT: usize,
        const NUM_FLOAT: usize,
        const NUM_VEC: usize,
        const NUM_VECELEM: usize,
        const NUM_VECPRED: usize,
        const NUM_MAT: usize,
        const NUM_CC: usize,
        const WP_INT: usize,
        const WP_FLOAT: usize,
        const WP_VEC: usize,
        const WP_VECELEM: usize,
        const WP_VECPRED: usize,
        const WP_MAT: usize,
        const WP_CC: usize,
    >
    PhysRegFile<
        NUM_INT,
        NUM_FLOAT,
        NUM_VEC,
        NUM_VECELEM,
        NUM_VECPRED,
        NUM_MAT,
        NUM_CC,
        WP_INT,
        WP_FLOAT,
        WP_VEC,
        WP_VECELEM,
        WP_VECPRED,
        WP_MAT,
        WP_CC,
    >
{
    /// Combinational read across any cluster read port (`port` selects the
    /// family instance; all ports share the committed SRAM read). Returns 0
    /// defensively for omitted classes (e.g., CC when `NUM_CC == 0`) or Misc.
    #[callee(family)]
    pub fn read_reg(&self, _port: usize, phys_reg: PhysRegId) -> u128 {
        let cls = phys_reg.reg_class;
        let idx = phys_reg.index;
        if cls == REG_CLASS_INT && NUM_INT > 0 {
            self.state_int[idx] as u128
        } else if cls == REG_CLASS_FLOAT && NUM_FLOAT > 0 {
            self.state_float[idx] as u128
        } else if cls == REG_CLASS_VEC && NUM_VEC > 0 {
            self.state_vec[idx]
        } else if cls == REG_CLASS_VEC_ELEM && NUM_VECELEM > 0 {
            self.state_vecelem[idx] as u128
        } else if cls == REG_CLASS_VEC_PRED && NUM_VECPRED > 0 {
            self.state_vecpred[idx] as u128
        } else if cls == REG_CLASS_MAT && NUM_MAT > 0 {
            self.state_mat[idx]
        } else if cls == REG_CLASS_CC && NUM_CC > 0 {
            self.state_cc[idx] as u128
        } else {
            0
        }
    }

    #[callee(family, rdy = NUM_INT > 0)]
    pub fn write_reg_int(&mut self, port: usize, flat_index: usize, value: u64) {
        self.pending_int[port].set(ScalarWrite {
            index: flat_index - FLAT_INDEX_BASE_INT,
            value,
        });
    }

    #[callee(family, rdy = NUM_FLOAT > 0)]
    pub fn write_reg_float(&mut self, port: usize, flat_index: usize, value: u64) {
        self.pending_float[port].set(ScalarWrite {
            index: flat_index - FLAT_INDEX_BASE_FLOAT,
            value,
        });
    }

    #[callee(family, rdy = NUM_VEC > 0)]
    pub fn write_reg_vec(&mut self, port: usize, flat_index: usize, value: u128) {
        self.pending_vec[port].set(WideWrite {
            index: flat_index - FLAT_INDEX_BASE_VEC,
            value,
        });
    }

    #[callee(family, rdy = NUM_VECELEM > 0)]
    pub fn write_reg_vecelem(&mut self, port: usize, flat_index: usize, value: u64) {
        self.pending_vecelem[port].set(ScalarWrite {
            index: flat_index - FLAT_INDEX_BASE_VEC_ELEM,
            value,
        });
    }

    #[callee(family, rdy = NUM_VECPRED > 0)]
    pub fn write_reg_vecpred(&mut self, port: usize, flat_index: usize, value: u64) {
        self.pending_vecpred[port].set(ScalarWrite {
            index: flat_index - FLAT_INDEX_BASE_VEC_PRED,
            value,
        });
    }

    #[callee(family, rdy = NUM_MAT > 0)]
    pub fn write_reg_mat(&mut self, port: usize, flat_index: usize, value: u128) {
        self.pending_mat[port].set(WideWrite {
            index: flat_index - FLAT_INDEX_BASE_MAT,
            value,
        });
    }

    #[callee(family, rdy = NUM_CC > 0)]
    pub fn write_reg_cc(&mut self, port: usize, flat_index: usize, value: u64) {
        self.pending_cc[port].set(ScalarWrite {
            index: flat_index - FLAT_INDEX_BASE_CC,
            value,
        });
    }

    /// Commit buffered writes to per-class SRAMs after verifying the N-2
    /// invariant (no two write ports target the same index within a class in
    /// the same cycle).
    #[commit]
    pub fn commit(&mut self) {
        if NUM_INT > 0 {
            let mut i = 0;
            while i < WP_INT {
                if self.pending_int[i].valid() {
                    let wi = self.pending_int[i].peek();
                    let mut j = i + 1;
                    while j < WP_INT {
                        if self.pending_int[j].valid() {
                            let wj = self.pending_int[j].peek();
                            assert!(
                                wi.index != wj.index,
                                "PhysRegFile: duplicate write to int[{}] in same cycle",
                                wi.index
                            );
                        }
                        j += 1;
                    }
                }
                i += 1;
            }
            let mut i = 0;
            while i < WP_INT {
                if let Some(w) = self.pending_int[i].try_consume() {
                    self.state_int[w.index] = w.value;
                }
                i += 1;
            }
        }

        if NUM_FLOAT > 0 {
            let mut i = 0;
            while i < WP_FLOAT {
                if self.pending_float[i].valid() {
                    let wi = self.pending_float[i].peek();
                    let mut j = i + 1;
                    while j < WP_FLOAT {
                        if self.pending_float[j].valid() {
                            let wj = self.pending_float[j].peek();
                            assert!(
                                wi.index != wj.index,
                                "PhysRegFile: duplicate write to float[{}] in same cycle",
                                wi.index
                            );
                        }
                        j += 1;
                    }
                }
                i += 1;
            }
            let mut i = 0;
            while i < WP_FLOAT {
                if let Some(w) = self.pending_float[i].try_consume() {
                    self.state_float[w.index] = w.value;
                }
                i += 1;
            }
        }

        if NUM_VEC > 0 {
            let mut i = 0;
            while i < WP_VEC {
                if self.pending_vec[i].valid() {
                    let wi = self.pending_vec[i].peek();
                    let mut j = i + 1;
                    while j < WP_VEC {
                        if self.pending_vec[j].valid() {
                            let wj = self.pending_vec[j].peek();
                            assert!(
                                wi.index != wj.index,
                                "PhysRegFile: duplicate write to vec[{}] in same cycle",
                                wi.index
                            );
                        }
                        j += 1;
                    }
                }
                i += 1;
            }
            let mut i = 0;
            while i < WP_VEC {
                if let Some(w) = self.pending_vec[i].try_consume() {
                    self.state_vec[w.index] = w.value;
                }
                i += 1;
            }
        }

        if NUM_VECELEM > 0 {
            let mut i = 0;
            while i < WP_VECELEM {
                if self.pending_vecelem[i].valid() {
                    let wi = self.pending_vecelem[i].peek();
                    let mut j = i + 1;
                    while j < WP_VECELEM {
                        if self.pending_vecelem[j].valid() {
                            let wj = self.pending_vecelem[j].peek();
                            assert!(
                                wi.index != wj.index,
                                "PhysRegFile: duplicate write to vecelem[{}] in same cycle",
                                wi.index
                            );
                        }
                        j += 1;
                    }
                }
                i += 1;
            }
            let mut i = 0;
            while i < WP_VECELEM {
                if let Some(w) = self.pending_vecelem[i].try_consume() {
                    self.state_vecelem[w.index] = w.value;
                }
                i += 1;
            }
        }

        if NUM_VECPRED > 0 {
            let mut i = 0;
            while i < WP_VECPRED {
                if self.pending_vecpred[i].valid() {
                    let wi = self.pending_vecpred[i].peek();
                    let mut j = i + 1;
                    while j < WP_VECPRED {
                        if self.pending_vecpred[j].valid() {
                            let wj = self.pending_vecpred[j].peek();
                            assert!(
                                wi.index != wj.index,
                                "PhysRegFile: duplicate write to vecpred[{}] in same cycle",
                                wi.index
                            );
                        }
                        j += 1;
                    }
                }
                i += 1;
            }
            let mut i = 0;
            while i < WP_VECPRED {
                if let Some(w) = self.pending_vecpred[i].try_consume() {
                    self.state_vecpred[w.index] = w.value;
                }
                i += 1;
            }
        }

        if NUM_MAT > 0 {
            let mut i = 0;
            while i < WP_MAT {
                if self.pending_mat[i].valid() {
                    let wi = self.pending_mat[i].peek();
                    let mut j = i + 1;
                    while j < WP_MAT {
                        if self.pending_mat[j].valid() {
                            let wj = self.pending_mat[j].peek();
                            assert!(
                                wi.index != wj.index,
                                "PhysRegFile: duplicate write to mat[{}] in same cycle",
                                wi.index
                            );
                        }
                        j += 1;
                    }
                }
                i += 1;
            }
            let mut i = 0;
            while i < WP_MAT {
                if let Some(w) = self.pending_mat[i].try_consume() {
                    self.state_mat[w.index] = w.value;
                }
                i += 1;
            }
        }

        if NUM_CC > 0 {
            let mut i = 0;
            while i < WP_CC {
                if self.pending_cc[i].valid() {
                    let wi = self.pending_cc[i].peek();
                    let mut j = i + 1;
                    while j < WP_CC {
                        if self.pending_cc[j].valid() {
                            let wj = self.pending_cc[j].peek();
                            assert!(
                                wi.index != wj.index,
                                "PhysRegFile: duplicate write to cc[{}] in same cycle",
                                wi.index
                            );
                        }
                        j += 1;
                    }
                }
                i += 1;
            }
            let mut i = 0;
            while i < WP_CC {
                if let Some(w) = self.pending_cc[i].try_consume() {
                    self.state_cc[w.index] = w.value;
                }
                i += 1;
            }
        }
    }
}
