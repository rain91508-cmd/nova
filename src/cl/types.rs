//! Shared CL message and identifier types, converted from
//! `gem5/src/cpu/pyo3/pymtl3/o3/interfaces/`.

use crate::cl::params::{
    ALL_ONES_BYTE_ENABLE, ALLOC_WIDTH, MAX_DEST_REGS, MAX_MISC_REGS, MAX_SRC_REGS, MAX_WIDTH,
    NUM_RENAMEABLE_CLASSES, SQUASH_WIDTH,
};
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

/// Fixed 14-slot trap/return CSR update set (F2, ADR 0040, V-2.6).
/// Slot indices correspond to `csr_file::TRAP_WRITE_KEYS`.
pub const TRAP_UPDATE_SLOTS: usize = 14;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct TrapUpdateSet {
    pub values: [u64; TRAP_UPDATE_SLOTS],
    pub present: [bool; TRAP_UPDATE_SLOTS],
}

pub const TRAP_UPDATE_EMPTY: TrapUpdateSet = TrapUpdateSet {
    values: [0; TRAP_UPDATE_SLOTS],
    present: [false; TRAP_UPDATE_SLOTS],
};

impl Default for TrapUpdateSet {
    fn default() -> Self {
        TRAP_UPDATE_EMPTY
    }
}

/// One hardware debug trigger slot (tdata1/tdata2/tdata3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct TriggerData {
    pub tdata1: u64,
    pub tdata2: u64,
    pub tdata3: u64,
}

pub const TRIGGER_DISABLED: TriggerData = TriggerData {
    tdata1: 0xFu64 << 60,
    tdata2: 0,
    tdata3: 0,
};

impl Default for TriggerData {
    fn default() -> Self {
        TRIGGER_DISABLED
    }
}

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

// ---- Scoreboard interface structs (rename_scoreboard_vec_ifc.py) ----

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RenameScoreboardQueryReq<const N: usize = { MAX_WIDTH * MAX_SRC_REGS }> {
    pub valid: [bool; N],
    pub phys_reg: [PhysRegId; N],
}

impl<const N: usize> Default for RenameScoreboardQueryReq<N> {
    fn default() -> Self {
        Self {
            valid: [false; N],
            phys_reg: [PHYS_REG_ZERO; N],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RenameScoreboardQueryResp<const N: usize = { MAX_WIDTH * MAX_SRC_REGS }> {
    pub ready: [bool; N],
}

impl<const N: usize> Default for RenameScoreboardQueryResp<N> {
    fn default() -> Self {
        Self { ready: [false; N] }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RenameScoreboardUnsetReq<const N: usize = { MAX_WIDTH * MAX_DEST_REGS }> {
    pub valid: [bool; N],
    pub phys_reg: [PhysRegId; N],
}

impl<const N: usize> Default for RenameScoreboardUnsetReq<N> {
    fn default() -> Self {
        Self {
            valid: [false; N],
            phys_reg: [PHYS_REG_ZERO; N],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RenameScoreboardSetReq<const N: usize = { SQUASH_WIDTH * MAX_DEST_REGS }> {
    pub valid: [bool; N],
    pub phys_reg: [PhysRegId; N],
}

impl<const N: usize> Default for RenameScoreboardSetReq<N> {
    fn default() -> Self {
        Self {
            valid: [false; N],
            phys_reg: [PHYS_REG_ZERO; N],
        }
    }
}

// ---- WriteBack / FUPool / LSQ completion structs (fu_complete_ifc.py, wb_rob_ifc.py) ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct FUDestResult {
    pub valid: bool,
    pub data: u128,
}

pub const FU_DEST_RESULT_EMPTY: FUDestResult = FUDestResult {
    valid: false,
    data: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct WBInfo<const D: usize = MAX_DEST_REGS> {
    pub dest_phys_reg: [usize; D],
    pub flags: u32,
    pub csr_num: u32,
    pub csr_write_valid: bool,
    pub new_csr_val: u64,
    pub cluster_id: usize,
    pub iq_local_id: usize,
}

pub const WB_INFO_EMPTY: WBInfo<MAX_DEST_REGS> = WBInfo {
    dest_phys_reg: [0; MAX_DEST_REGS],
    flags: 0,
    csr_num: 0,
    csr_write_valid: false,
    new_csr_val: 0,
    cluster_id: 0,
    iq_local_id: 0,
};

impl<const D: usize> Default for WBInfo<D> {
    fn default() -> Self {
        Self {
            dest_phys_reg: [0; D],
            flags: 0,
            csr_num: 0,
            csr_write_valid: false,
            new_csr_val: 0,
            cluster_id: 0,
            iq_local_id: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct FUCompleteBundle<const D: usize = MAX_DEST_REGS> {
    pub valid: bool,
    pub seqnum: u64,
    pub tid: usize,
    pub rob_idx: usize,
    pub alloc_no: u64,
    pub sre_id: Option<usize>,
    pub squashed: bool,
    pub result_data: [FUDestResult; D],
    pub dest_count: usize,
    pub eff_addr: u64,
    pub fault_detect: bool,
    pub fault_type: u64,
    pub branch_taken: bool,
    pub branch_mispredict: bool,
    pub actual_target: u64,
    pub is_branch: bool,
    pub decr_wb_outstanding: bool,
    pub fault_info: FaultInfo,
    pub is_sc: bool,
    pub sc_bypass: bool,
    pub trap_redirect: u64,
    pub lq_idx: Option<usize>,
    pub sq_idx: Option<usize>,
    pub wbinfo: WBInfo<D>,
    pub fp_flags: u8,
    pub trap_updates: Option<TrapUpdateSet>,
}

pub const FU_COMPLETE_EMPTY: FUCompleteBundle<MAX_DEST_REGS> = FUCompleteBundle {
    valid: false,
    seqnum: 0,
    tid: 0,
    rob_idx: 0,
    alloc_no: 0,
    sre_id: None,
    squashed: false,
    result_data: [FU_DEST_RESULT_EMPTY; MAX_DEST_REGS],
    dest_count: 0,
    eff_addr: 0,
    fault_detect: false,
    fault_type: 0,
    branch_taken: false,
    branch_mispredict: false,
    actual_target: 0,
    is_branch: false,
    decr_wb_outstanding: false,
    fault_info: FAULT_NONE,
    is_sc: false,
    sc_bypass: false,
    trap_redirect: 0,
    lq_idx: None,
    sq_idx: None,
    wbinfo: WB_INFO_EMPTY,
    fp_flags: 0,
    trap_updates: None,
};

impl<const D: usize> Default for FUCompleteBundle<D> {
    fn default() -> Self {
        Self {
            valid: false,
            seqnum: 0,
            tid: 0,
            rob_idx: 0,
            alloc_no: 0,
            sre_id: None,
            squashed: false,
            result_data: [FU_DEST_RESULT_EMPTY; D],
            dest_count: 0,
            eff_addr: 0,
            fault_detect: false,
            fault_type: 0,
            branch_taken: false,
            branch_mispredict: false,
            actual_target: 0,
            is_branch: false,
            decr_wb_outstanding: false,
            fault_info: FAULT_NONE,
            is_sc: false,
            sc_bypass: false,
            trap_redirect: 0,
            lq_idx: None,
            sq_idx: None,
            wbinfo: WBInfo::default(),
            fp_flags: 0,
            trap_updates: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct LSQExecuteRespBundle<const D: usize = MAX_DEST_REGS> {
    pub valid: bool,
    pub seqnum: u64,
    pub tid: usize,
    pub rob_idx: usize,
    pub alloc_no: u64,
    pub result: u64,
    pub vec_result: u128,
    pub vec_result_valid: bool,
    pub fault_info: FaultInfo,
    pub is_sc: bool,
    pub is_async: bool,
    pub squashed: bool,
    pub dest_count: usize,
    pub dest_valid: bool,
    pub wbinfo: WBInfo<D>,
    pub cluster_id: usize,
    pub iq_local_id: usize,
}

impl<const D: usize> Default for LSQExecuteRespBundle<D> {
    fn default() -> Self {
        Self {
            valid: false,
            seqnum: 0,
            tid: 0,
            rob_idx: 0,
            alloc_no: 0,
            result: 0,
            vec_result: 0,
            vec_result_valid: false,
            fault_info: FAULT_NONE,
            is_sc: false,
            is_async: false,
            squashed: false,
            dest_count: 0,
            dest_valid: true,
            wbinfo: WBInfo::default(),
            cluster_id: 0,
            iq_local_id: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct WBToROBUpdate<const W: usize = MAX_WIDTH, const D: usize = MAX_DEST_REGS> {
    pub valid: [bool; W],
    pub seqnum: [u64; W],
    pub rob_idx: [usize; W],
    pub tid: [usize; W],
    pub dest_reg: [[PhysRegId; D]; W],
    pub result: [[u128; D]; W],
    pub fault: [FaultInfo; W],
    pub set_completed: [bool; W],
    pub set_can_commit: [bool; W],
    pub branch_taken: [bool; W],
    pub branch_mispredict: [bool; W],
    pub effective_addr: [u64; W],
    pub misc_reg_val: [[u64; MAX_MISC_REGS]; W],
    pub fflags_val: [u8; W],
    pub trap_updates: [Option<TrapUpdateSet>; W],
    pub size: usize,
}

impl<const W: usize, const D: usize> Default for WBToROBUpdate<W, D> {
    fn default() -> Self {
        Self {
            valid: [false; W],
            seqnum: [0; W],
            rob_idx: [0; W],
            tid: [0; W],
            dest_reg: [[PHYS_REG_ZERO; D]; W],
            result: [[0; D]; W],
            fault: [FAULT_NONE; W],
            set_completed: [false; W],
            set_can_commit: [false; W],
            branch_taken: [false; W],
            branch_mispredict: [false; W],
            effective_addr: [0; W],
            misc_reg_val: [[0; MAX_MISC_REGS]; W],
            fflags_val: [0; W],
            trap_updates: [None; W],
            size: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct WBMispredictEvent {
    pub seqnum: u64,
    pub tid: usize,
    pub actual_target: u64,
    pub branch_taken: bool,
    pub rob_idx: usize,
    pub sre_id: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct WBResolveEvent {
    pub tid: usize,
    pub rob_idx: usize,
    pub taken: bool,
    pub target: u64,
    pub mispredict: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct WBReportQuery {
    pub tid: usize,
    pub need_resolve: bool,
    pub need_corrective: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct WBFaultEvent {
    pub seqnum: u64,
    pub tid: usize,
    pub fault_type: u64,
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
