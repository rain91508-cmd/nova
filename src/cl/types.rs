//! Shared CL message and identifier types, converted from
//! `gem5/src/cpu/pyo3/pymtl3/o3/interfaces/`.

use crate::cl::params::{ALL_ONES_BYTE_ENABLE, ALLOC_WIDTH, NUM_RENAMEABLE_CLASSES};
use ratchet::ClTrace;

// ---- Register class constants (Spec §3.4, D9) ----

pub const REG_CLASS_INT: usize = 0;
pub const REG_CLASS_FLOAT: usize = 1;
pub const REG_CLASS_VEC: usize = 2;
pub const REG_CLASS_VEC_ELEM: usize = 3;
pub const REG_CLASS_VEC_PRED: usize = 4;
pub const REG_CLASS_MAT: usize = 5;
pub const REG_CLASS_CC: usize = 6;
pub const REG_CLASS_FFLAGS: usize = 7;
pub const REG_CLASS_MISC: usize = 8;

/// Dual-index physical register identifier (Spec §3.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PhysRegId {
    pub reg_class: usize,
    pub index: usize,
    pub flat_index: usize,
}

pub const PHYS_REG_ZERO: PhysRegId = PhysRegId {
    reg_class: 0,
    index: 0,
    flat_index: 0,
};

/// Architectural register identifier.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RegId {
    pub reg_class: usize,
    pub index: usize,
}

/// Translation / access fault descriptor (DECISION 1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct FaultInfo {
    pub fault_valid: bool,
    pub fault_code: u64,
    pub fault_addr: u64,
    pub fault_addr2: u64,
    pub fault_inst: u64,
}

pub const FAULT_NONE: FaultInfo = FaultInfo {
    fault_valid: false,
    fault_code: 0,
    fault_addr: 0,
    fault_addr2: 0,
    fault_inst: 0,
};

/// Per-request self-contained VM translation context (DECISION 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct VMContext {
    pub cur_priv: u8,
    pub mprv: bool,
    pub mpp: u8,
    pub sum: bool,
    pub mxr: bool,
    pub v: bool,
    pub force_virt: bool,
    pub satp: u64,
    pub vsatp: u64,
    pub hgatp: u64,
    pub hade_m: bool,
    pub hade_h: bool,
    pub size: u8,
    pub tcsr_gen: u64,
}

pub const VM_CONTEXT_M_BARE: VMContext = VMContext {
    cur_priv: 3,
    mprv: false,
    mpp: 0,
    sum: false,
    mxr: false,
    v: false,
    force_virt: false,
    satp: 0,
    vsatp: 0,
    hgatp: 0,
    hade_m: false,
    hade_h: false,
    size: 0,
    tcsr_gen: 0,
};

impl Default for VMContext {
    fn default() -> Self {
        VM_CONTEXT_M_BARE
    }
}

/// How a fetch target ends (ADR-0052 D16).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub enum TermKind {
    #[default]
    NoTerminal,
    Taken,
}

/// Branch classification (BPU v2 §1.6.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub enum BranchType {
    #[default]
    NoBranch,
    Return,
    CallDirect,
    CallIndirect,
    DirectCond,
    DirectUncond,
    IndirectCond,
    IndirectUncond,
}

/// Cache maintenance operation type (ADR 0018).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub enum CboType {
    #[default]
    None,
    Inval,
    Clean,
    Flush,
    Zero,
}

/// Memory access cacheability (ADR 0044).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub enum MemoryType {
    #[default]
    Cacheable,
    Nc,
    Io,
}

// ---- PhysRegFile interface structs (wb_physreg_ifc.py) ----

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PhysRegFileWritePort {
    pub valid: bool,
    pub phys_reg: PhysRegId,
    pub value: u128,
    pub byte_enable: u64,
}

impl Default for PhysRegFileWritePort {
    fn default() -> Self {
        Self {
            valid: false,
            phys_reg: PHYS_REG_ZERO,
            value: 0,
            byte_enable: ALL_ONES_BYTE_ENABLE,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PhysRegFileReadReq {
    pub phys_reg: PhysRegId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PhysRegFileReadResp {
    pub value: u128,
    pub ready: bool,
}

impl Default for PhysRegFileReadResp {
    fn default() -> Self {
        Self {
            value: 0,
            ready: true,
        }
    }
}

// ---- FreeList interface structs (rename_freelist_ifc.py / commit_freelist_ifc.py) ----

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RenameFreeListReq<const N: usize = ALLOC_WIDTH> {
    pub valid: [bool; N],
    pub reg_class: [usize; N],
}

impl<const N: usize> Default for RenameFreeListReq<N> {
    fn default() -> Self {
        Self {
            valid: [false; N],
            reg_class: [0; N],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RenameFreeListResp<const N: usize = ALLOC_WIDTH> {
    pub valid: [bool; N],
    pub phys_reg: [PhysRegId; N],
    pub empty: [bool; NUM_RENAMEABLE_CLASSES],
}

impl<const N: usize> Default for RenameFreeListResp<N> {
    fn default() -> Self {
        Self {
            valid: [false; N],
            phys_reg: [PHYS_REG_ZERO; N],
            empty: [false; NUM_RENAMEABLE_CLASSES],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct CommitFreeListReq<const N: usize = ALLOC_WIDTH> {
    pub valid: [bool; N],
    pub phys_reg: [PhysRegId; N],
}

impl<const N: usize> Default for CommitFreeListReq<N> {
    fn default() -> Self {
        Self {
            valid: [false; N],
            phys_reg: [PHYS_REG_ZERO; N],
        }
    }
}

// ---- VIPT speculative L1 D-Cache probe structs (lsq_dcache_ifc.py) ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VAProbeReq {
    pub tag: usize,
    pub vaddr: u64,
    pub memory_type: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VAProbePA {
    pub tag: usize,
    pub paddr: u64,
    pub memory_type: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VAProbeCancel {
    pub tag: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VAProbeResp {
    pub tag: usize,
    pub hit: bool,
    pub data: u64,
}
