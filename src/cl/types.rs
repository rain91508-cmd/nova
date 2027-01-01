//! Shared CL message and identifier types, converted from
//! `gem5/src/cpu/pyo3/pymtl3/o3/interfaces/`.

use crate::cl::lsq_v2::types::{VecLsqUop, VEC_LSQ_UOP_EMPTY};
use crate::cl::params::{
    ALLOC_WIDTH, ALL_ONES_BYTE_ENABLE, CACHE_BLK_SIZE, FT_SIZE, FT_SIZE_SLOTS, MAX_DEST_REGS,
    MAX_MISC_REGS, MAX_SRC_REGS, MAX_WIDTH, NUM_RENAMEABLE_CLASSES, SQUASH_WIDTH,
};
use ratchet::{Bits, ClTrace, ProbeVal};

/// Sentinel packed 16-bit ROB tag meaning "no producer / unset" (ADR-0005).
pub const ROB_TAG_NONE: u16 = 0xFFFF;

/// ADR-0005 bounded hardware ROB ordering tag helpers (`RobTag`: 2-bit `rob_gen` + `rob_idx`).
#[ratchet::cl_pure]
pub mod pure {
    /// Pack `(rob_gen & 3, rob_idx & 0x3FF)` into 12 bits of a `u16` (valid tags are `<= 0x0FFF`).
    pub fn rob_tag_pack(rob_gen: u8, rob_idx: usize) -> u16 {
        (((rob_gen & 0x3) as u16) << 10) | ((rob_idx as u16) & 0x3FF)
    }

    pub fn rob_tag_unpack_gen(tag: u16) -> u8 {
        ((tag >> 10) & 0x3) as u8
    }

    pub fn rob_tag_unpack_idx(tag: u16) -> usize {
        (tag & 0x3FF) as usize
    }

    /// Linearized position in `[0, 4 * max_e)`.
    pub fn rob_tag_pos(rob_gen: u8, rob_idx: usize, max_e: usize) -> usize {
        if max_e == 0 {
            0
        } else {
            ((rob_gen & 0x3) as usize)
                .wrapping_mul(max_e)
                .wrapping_add(rob_idx % max_e)
        }
    }

    /// True iff `(a_gen, a_idx)` is strictly older than `(b_gen, b_idx)` in a circular ROB of size `max_e`.
    pub fn rob_tag_older(a_gen: u8, a_idx: usize, b_gen: u8, b_idx: usize, max_e: usize) -> bool {
        if max_e == 0 {
            return false;
        }
        let span = max_e.wrapping_mul(4);
        let pa = rob_tag_pos(a_gen, a_idx, max_e);
        let pb = rob_tag_pos(b_gen, b_idx, max_e);
        let diff = pb.wrapping_add(span).wrapping_sub(pa) % span;
        diff > 0 && diff < max_e.wrapping_mul(2)
    }

    /// True iff `(a_gen, a_idx)` is older than or equal to `(b_gen, b_idx)` in a circular ROB of size `max_e`.
    pub fn rob_tag_older_or_eq(
        a_gen: u8,
        a_idx: usize,
        b_gen: u8,
        b_idx: usize,
        max_e: usize,
    ) -> bool {
        if max_e == 0 {
            return true;
        }
        let span = max_e.wrapping_mul(4);
        let pa = rob_tag_pos(a_gen, a_idx, max_e);
        let pb = rob_tag_pos(b_gen, b_idx, max_e);
        let diff = pb.wrapping_add(span).wrapping_sub(pa) % span;
        diff < max_e.wrapping_mul(2)
    }

    /// Predecessor tag (for anchor-inclusive squashes: `boundary_prev = true`).
    pub fn rob_tag_prev(rob_gen: u8, rob_idx: usize, max_e: usize) -> (u8, usize) {
        if max_e == 0 {
            return (rob_gen & 0x3, 0);
        }
        let idx = rob_idx % max_e;
        if idx == 0 {
            (rob_gen.wrapping_sub(1) & 0x3, max_e.wrapping_sub(1))
        } else {
            (rob_gen & 0x3, idx.wrapping_sub(1))
        }
    }
}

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
pub const TRAP_UPDATE_SLOTS: usize = 15;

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
    /// vsstatus.SUM: the virtual-supervisor stage
    /// supervisor user-access control (MMU spec 4.10).
    /// `sum` is mstatus.SUM, the first-stage control.
    pub vs_sum: bool,
    /// vsstatus.MXR: with mstatus.MXR in `mxr`, the
    /// virtual-supervisor stage make-executable-readable
    /// control is the OR of the two (MMU spec 4.10).
    pub vs_mxr: bool,
    /// hstatus.SPVP (bit 8): the effective privilege of a
    /// force-virtualized access is virtual-supervisor
    /// when set and virtual-user when clear (MMU spec
    /// section 4.1).
    pub spvp: bool,
    /// mstatus.MPV (bit 39): with the modified-privilege
    /// control set in machine privilege, an ordinary
    /// access is virtualized at the modified privilege
    /// (MMU spec section 4.1).
    pub mpv: bool,
    pub v: bool,
    pub force_virt: bool,
    pub satp: u64,
    pub vsatp: u64,
    pub hgatp: u64,
    pub hade_m: bool,
    pub hade_h: bool,
    /// menvcfg.PBMTE (bit 62): Svpbmt enable for the
    /// first and guest stages (MMU spec section 4.8).
    pub menvcfg_pbmt: bool,
    /// henvcfg.PBMTE (bit 62): Svpbmt enable for the
    /// virtual-supervisor stage, with menvcfg_pbmt.
    pub henvcfg_pbmt: bool,
    pub size: u8,
    pub tcsr_gen: u64,
}

pub const VM_CONTEXT_M_BARE: VMContext = VMContext {
    cur_priv: 3,
    mprv: false,
    mpp: 0,
    sum: false,
    mxr: false,
    vs_sum: false,
    vs_mxr: false,
    spvp: false,
    mpv: false,
    v: false,
    force_virt: false,
    satp: 0,
    vsatp: 0,
    hgatp: 0,
    hade_m: false,
    hade_h: false,
    // Reset value: both PBMTE bits clear. A composed
    // presentation names the live CSR bits instead.
    menvcfg_pbmt: false,
    henvcfg_pbmt: false,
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

/// Branch classification (BPU v2 §1.6.2, F-26r normative encoding).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
#[repr(u8)]
pub enum BranchType {
    #[default]
    NoBranch = 0,
    Return = 1,
    CallDirect = 2,
    CallIndirect = 3,
    DirectCond = 4,
    DirectUncond = 5,
    IndirectCond = 6,
    IndirectUncond = 7,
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

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct FUCompleteBundle<const D: usize = MAX_DEST_REGS> {
    pub valid: bool,
    pub seqnum: ProbeVal<u64>,
    pub tid: usize,
    pub rob_idx: usize,
    pub rob_gen: u8,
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
    /// True fence form and scope for sfence.vma / hfence.vvma /
    /// hfence.gvma, computed at execute from the operands
    /// (MMU spec section 3.5 producer contract).
    pub mmu_fence: Option<MMUFence>,
}

pub const FU_COMPLETE_EMPTY: FUCompleteBundle<MAX_DEST_REGS> = FUCompleteBundle {
    valid: false,
    seqnum: ProbeVal::new(0),
    tid: 0,
    rob_idx: 0,
    rob_gen: 0,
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
    mmu_fence: None,
};

impl<const D: usize> Default for FUCompleteBundle<D> {
    fn default() -> Self {
        Self {
            valid: false,
            seqnum: ProbeVal::new(0),
            tid: 0,
            rob_idx: 0,
            rob_gen: 0,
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
            mmu_fence: None,
        }
    }
}

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct LSQExecuteRespBundle<const D: usize = MAX_DEST_REGS> {
    pub valid: bool,
    pub seqnum: ProbeVal<u64>,
    pub tid: usize,
    pub rob_idx: usize,
    pub rob_gen: u8,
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

pub const LSQ_EXEC_RESP_EMPTY: LSQExecuteRespBundle<MAX_DEST_REGS> = LSQExecuteRespBundle {
    valid: false,
    seqnum: ProbeVal::new(0),
    tid: 0,
    rob_idx: 0,
    rob_gen: 0,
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
    wbinfo: WB_INFO_EMPTY,
    cluster_id: 0,
    iq_local_id: 0,
};

impl<const D: usize> Default for LSQExecuteRespBundle<D> {
    fn default() -> Self {
        Self {
            valid: false,
            seqnum: ProbeVal::new(0),
            tid: 0,
            rob_idx: 0,
            rob_gen: 0,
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

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct WBToROBUpdate<const W: usize = MAX_WIDTH, const D: usize = MAX_DEST_REGS> {
    pub valid: [bool; W],
    pub seqnum: [ProbeVal<u64>; W],
    pub rob_idx: [usize; W],
    pub rob_gen: [u8; W],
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
    pub mmu_fence: [Option<MMUFence>; W],
    pub size: usize,
}

impl<const W: usize, const D: usize> Default for WBToROBUpdate<W, D> {
    fn default() -> Self {
        Self {
            valid: [false; W],
            seqnum: [ProbeVal::new(0); W],
            rob_idx: [0; W],
            rob_gen: [0; W],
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
            mmu_fence: [None; W],
            size: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct WBMispredictEvent {
    pub seqnum: ProbeVal<u64>,
    pub tid: usize,
    pub actual_target: u64,
    pub branch_taken: bool,
    pub rob_idx: usize,
    pub rob_gen: u8,
    pub sre_id: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct WBResolveEvent {
    pub seqnum: ProbeVal<u64>,
    pub tid: usize,
    pub rob_idx: usize,
    pub rob_gen: u8,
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

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct WBFaultEvent {
    pub seqnum: ProbeVal<u64>,
    pub tid: usize,
    pub fault_type: u64,
}

// ---- Paired VA/PA load structs (L1DCache spec 1.1/1.3/1.4/1.6,
// ADR-0005-l1d-paired-load; slice I2) ----
//
// The spec ports are `R` lanes wide; `lane` is the CL encoding of
// the port index. The load key is `(tid, cflow_hint)` (spec 0.3);
// `idx`/`is_frag1` route the result. The paired form is the
// spec 1.1/1.3 prologue/status pair; the independent PA read
// (spec 1.4 second form) rides `LoadToDCacheReq` below. No
// separate PA-probe or probe-cancellation type exists (1.4).

/// Spec 1.1 VA prologue: starts one speculative load on `lane` at
/// C0. Joint acceptance (DTLB grant, tag RAM, continuation and
/// status slots, demand reservation; spec 3.3) is the callee ready
/// condition; a refusal creates no state or response (spec 0.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairedLoadPrologue {
    pub lane: usize,
    pub tid: usize,
    /// Per-hart order position (spec 1.1): allocated by the
    /// one LSQ order allocator at joint acceptance, comparable
    /// across the paired, independent and store streams.
    /// Positions start at 1; 0 means unordered (testbench
    /// injection only, never a composed LSQ issue).
    pub order: u64,
    pub idx: usize,
    pub is_frag1: bool,
    pub cflow_hint: usize,
    pub vaddr: u64,
    pub size: u8,
    pub use_bank_map: bool,
    pub bank_map: [DcacheBankByte; 16],
}

/// Spec 1.4 PA continuation on the reserved lane at C1: the LSQ
/// forwards the DTLB result it received (ADR-0010; L1DCache has
/// no direct DTLB result port). The spec payload
/// is `(pa_valid, paddr, memory_type)`; `tid`/`cflow_hint` repeat
/// the slot key as an encoding guard so a late walk result cannot
/// consume the continuation slot of a later prologue (ADR-0005).
/// `pa_valid = 0` covers fast miss, fault and annulled slot alike;
/// an absent call in the C1 cycle is the same bubble.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairedLoadContinuation {
    pub space: u8,
    pub lane: usize,
    pub tid: usize,
    pub cflow_hint: usize,
    pub pa_valid: bool,
    pub paddr: u64,
    pub memory_type: u8,
}

/// Spec 1.3 fixed status slot at C3, consumed unconditionally (no
/// ready in the spec). The CL encoding emits only `valid = 1`
/// slots; a bubble is the absence of a call on that lane in that
/// cycle. `hit` is the verified line lookup, `data_on_time` the
/// reserved fast return at C4 (spec 3.1/4.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairedLoadStatus {
    pub valid: bool,
    pub lane: usize,
    pub tid: usize,
    pub idx: usize,
    pub is_frag1: bool,
    pub cflow_hint: usize,
    pub hit: bool,
    pub data_on_time: bool,
}

/// Spec 1.6 load response echo for a paired demand: one per
/// accepted cacheable continuation, independent of the status
/// slot. A fault or `retry` supplies no usable data; `exok` has
/// meaning only for an exclusive request (the paired form is never
/// exclusive, so it stays clear on this path).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairedLoadResp {
    pub lane: usize,
    pub tid: usize,
    pub idx: usize,
    pub is_frag1: bool,
    pub cflow_hint: usize,
    pub data: u64,
    pub beat_data: [u8; 16],
    pub fault: u16,
    pub exok: bool,
    pub retry: bool,
}

/// Direct DTLB fast-lane outcome (ADR-0005, Q2: the LSQ connects
/// directly to the DTLB; no DTLBProbe join on the paired path).
/// `Hit` and `Fault` are final for the fast slot; `FastMiss`
/// cancels the cache attempt at the C1 deadline while the walk
/// and its translation echo stay live, and the later walk result
/// arrives as a second `DirectDtlbResp` with a final outcome.
pub const DIRECT_DTLB_HIT: u8 = 0;
pub const DIRECT_DTLB_FAULT: u8 = 1;
pub const DIRECT_DTLB_FAST_MISS: u8 = 2;

/// Direct DTLB request issued jointly with the paired prologue at
/// C0: joint acceptance is prologue-ready and direct-ready (and
/// the LSQ key reservation) checked before either call is made,
/// so a refusal creates no translation or cache obligation.
/// The key is `(tid, cflow_hint)` as on the paired ports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DirectDtlbReq {
    pub lane: usize,
    pub tid: usize,
    pub idx: usize,
    pub is_frag1: bool,
    pub cflow_hint: usize,
    pub vaddr: u64,
    pub size: u8,
    pub force_virt: bool,
    pub load_execute: bool,
}

/// Direct DTLB result to the LSQ only (ADR-0010). On the fast
/// slot (C1) the LSQ drives the paired continuation (`pa_valid`
/// only for a live `Hit`) and its own address checks. A result that
/// arrives after a `FastMiss` is the late walk result: it wakes
/// the replay entry and must never consume a continuation slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DirectDtlbResp {
    pub lane: usize,
    pub tid: usize,
    pub idx: usize,
    pub is_frag1: bool,
    pub cflow_hint: usize,
    pub outcome: u8,
    pub paddr: u64,
    pub memory_type: u8,
    pub fault: FaultInfo,
}

// ---- BPU RAS interface structs (bpu_ras_ifc.py) ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RASPushReq {
    pub valid: bool,
    pub tid: usize,
    pub return_addr: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RASPushResp {
    pub bb_idx: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RASPopReq {
    pub valid: bool,
    pub tid: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RASPopResp {
    pub target: u64,
    pub empty: bool,
    pub bb_idx: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RASSquashToReq {
    pub valid: bool,
    pub tid: usize,
    /// `None` = P3 invalid anchor (checkpoint list was empty at anchor time -> clear whole list).
    pub bb_idx: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RASCommitReq {
    pub valid: bool,
    pub tid: usize,
    pub mispredict: bool,
    pub br_type: BranchType,
    pub bb_idx: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RASChkptEntry {
    pub valid: bool,
    pub tid: usize,
    pub tos: usize,
    pub used: usize,
    pub pushed: bool,
    pub popped: bool,
    pub saved_tos_addr: u64,
}

pub const RAS_CHKPT_EMPTY: RASChkptEntry = RASChkptEntry {
    valid: false,
    tid: 0,
    tos: 0,
    used: 0,
    pushed: false,
    popped: false,
    saved_tos_addr: 0,
};

// ---- BPU Indirect Predictor interface structs (bpu_ipred_ifc.py) ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct IPredLookupReq {
    pub valid: bool,
    pub pc: u64,
    pub tid: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct IPredLookupResp {
    pub hit: bool,
    pub target: u64,
    pub bb_idx: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct IPredSpecUpdateReq {
    pub valid: bool,
    pub pc: u64,
    pub tid: usize,
    pub taken: bool,
    pub target: u64,
    pub br_type: BranchType,
    pub bb_idx: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct IPredCorrectReq {
    pub valid: bool,
    pub pc: u64,
    pub tid: usize,
    pub taken: bool,
    pub target: u64,
    pub br_type: BranchType,
    pub bb_idx: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct IPredSquashToReq {
    pub valid: bool,
    pub tid: usize,
    /// `None` = P3 invalid anchor (clear whole thread checkpoint list).
    pub bb_idx: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct IPredCommitReq {
    pub valid: bool,
    pub tid: usize,
    pub bb_idx: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct IPredTargetEntry {
    pub valid: bool,
    pub tag: u64,
    pub target: u64,
}

pub const IPRED_TARGET_EMPTY: IPredTargetEntry = IPredTargetEntry {
    valid: false,
    tag: 0,
    target: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct IPredChkptEntry {
    pub valid: bool,
    pub tid: usize,
    pub ghr: u64,
    pub path_hist: u64,
}

pub const IPRED_CHKPT_EMPTY: IPredChkptEntry = IPredChkptEntry {
    valid: false,
    tid: 0,
    ghr: 0,
    path_hist: 0,
};

// ---- FTQ v2 interface structs (ftq_{ctrl,head_entry,pop_head}_ifc.py) ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct FTQEntry {
    pub tid: usize,
    pub start_pc: u64,
    pub end_pc: u64,
    pub pred_target: u64,
    pub pred_target_valid: bool,
    pub is_branch: bool,
    pub term_kind: TermKind,
    pub term_slot: Option<u8>,
    pub bb_idx: Option<usize>,
    pub valid: bool,
    pub window_base: u64,
    pub slots_valid: u16,
}

pub const FTQ_ENTRY_EMPTY: FTQEntry = FTQEntry {
    tid: 0,
    start_pc: 0,
    end_pc: 0,
    pred_target: 0,
    pred_target_valid: false,
    is_branch: false,
    term_kind: TermKind::NoTerminal,
    term_slot: None,
    bb_idx: None,
    valid: false,
    window_base: 0,
    slots_valid: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct FTQInsertReq {
    pub tid: usize,
    pub start_pc: u64,
    pub end_pc: u64,
    pub pred_target: u64,
    pub pred_target_valid: bool,
    pub is_branch: bool,
    pub term_kind: TermKind,
    pub term_slot: Option<u8>,
    pub bb_idx: Option<usize>,
    pub window_base: u64,
    pub slots_valid: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct FTQHeadEntry {
    pub ft_bb_idx: Option<usize>,
    pub start_pc: u64,
    pub end_pc: u64,
    pub pred_target: u64,
    pub pred_target_valid: bool,
    pub is_branch: bool,
    pub term_kind: TermKind,
    pub term_slot: Option<u8>,
    pub window_base: u64,
    pub slots_valid: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PopHeadReq {
    pub tid: usize,
    pub ft_end_pc: u64,
}

// ---- BTB v2 interface structs (bpu_btb_ifc_v2.py) ----

/// Wire record of a BTB window (§1.2, 8 fields — no `pc`, no `inst_size`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct BTBWindowRecord {
    pub valid: bool,
    pub offset: u8,
    pub target: u64,
    pub br_type: BranchType,
    pub is_call: bool,
    pub is_return: bool,
    pub is_indirect: bool,
    pub is_uncond: bool,
}

pub const BTB_WINDOW_REC_EMPTY: BTBWindowRecord = BTBWindowRecord {
    valid: false,
    offset: 0,
    target: 0,
    br_type: BranchType::NoBranch,
    is_call: false,
    is_return: false,
    is_indirect: false,
    is_uncond: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct BTBWindowReq {
    pub start_pc: u64,
    pub tid: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct BTBWindowResp<const SLOTS: usize = FT_SIZE_SLOTS> {
    pub window_base: u64,
    pub records: [BTBWindowRecord; SLOTS],
    pub count: usize,
}

impl<const SLOTS: usize> Default for BTBWindowResp<SLOTS> {
    fn default() -> Self {
        Self {
            window_base: 0,
            records: [BTB_WINDOW_REC_EMPTY; SLOTS],
            count: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct BTBFixedWindowReq {
    pub start_pc: u64,
    pub suppress_start: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct BTBFixedWindowResp<const SLOTS: usize = FT_SIZE_SLOTS> {
    pub records: [BTBWindowRecord; SLOTS],
    pub slots_valid: u16,
    pub hit: bool,
}

/// Per-branch BTB install (§1.6.1, ADR-0051: addressed by last-2-byte `key`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct BTBUpdateReqV2 {
    pub valid: bool,
    pub key: u64,
    pub target: u64,
    pub tid: usize,
    pub br_type: BranchType,
    pub is_call: bool,
    pub is_return: bool,
    pub is_indirect: bool,
    pub is_uncond: bool,
}

pub const BTB_UPDATE_EMPTY: BTBUpdateReqV2 = BTBUpdateReqV2 {
    valid: false,
    key: 0,
    target: 0,
    tid: 0,
    br_type: BranchType::NoBranch,
    is_call: false,
    is_return: false,
    is_indirect: false,
    is_uncond: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct BTBFlushReq {
    pub valid: bool,
}

// ---- cPred v2 & TAGE v2 interface structs (bpu_cpred_ifc_v2.py, tage_v2_cl.py) ----

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct CPredBatchLookupReq {
    pub keys: [u64; FT_SIZE_SLOTS],
    pub count: usize,
    pub window_keys: [u64; FT_SIZE_SLOTS],
    pub window_count: usize,
}

impl Default for CPredBatchLookupReq {
    fn default() -> Self {
        Self {
            keys: [0; FT_SIZE_SLOTS],
            count: 0,
            window_keys: [0; FT_SIZE_SLOTS],
            window_count: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct CPredBatchLookupResp {
    pub taken_mask: u16,
    pub sat_mask: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct CPredWindowReq {
    pub keys: [u64; FT_SIZE_SLOTS],
    pub count: usize,
    pub ghr: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct CPredWindowResp {
    pub counters: [u8; FT_SIZE_SLOTS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct CPredUpdateHistReqV2 {
    pub taken_bit: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct CPredTrainReqV2 {
    pub key: u64,
    pub taken: bool,
    pub ckpt_idx: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct CPredFillReqV2 {
    pub key: u64,
    pub value: u8,
    pub ghr: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct CPredSetGhrReq {
    pub g: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct CPredSquashToReqV2 {
    pub ckpt_idx: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct CPredChkptAllocReq {
    pub ghr: u64,
}

/// One side of a TAGE stage-3 provider/alternate snapshot (§1.6.2a §3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PredSide {
    pub tagged: bool,
    pub table: u8,
    pub index: u16,
    pub tag: u16,
    pub useful: u8,
}

pub const PRED_SIDE_BASE: PredSide = PredSide {
    tagged: false,
    table: 0,
    index: 0,
    tag: 0,
    useful: 0,
};

/// TAGE stage-3 result for one window slot (§1.6.2a §§3-4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SlotPrediction {
    pub value: u8,
    pub provider: PredSide,
    pub alternate: PredSide,
    pub sat: bool,
    pub base_pred: u8,
    pub base_index: u16,
    pub sc_participated: bool,
    pub sc_low_margin: bool,
}

pub const SLOT_PRED_EMPTY: SlotPrediction = SlotPrediction {
    value: 0,
    provider: PRED_SIDE_BASE,
    alternate: PRED_SIDE_BASE,
    sat: false,
    base_pred: 0,
    base_index: 0,
    sc_participated: false,
    sc_low_margin: false,
};

/// Compact TAGE terminal map including 400-bit raw path history (§1.6.2a §§3,7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct TageCheckpoint {
    pub p: Bits<400>,
    pub h_i: [u16; 8],
    pub ghr: u32,
    pub provider: PredSide,
    pub alternate: PredSide,
    pub sat: bool,
    pub base_pred: u8,
    pub base_index: u16,
    pub sc_participated: bool,
    pub sc_low_margin: bool,
    pub valid: bool,
}

pub const TAGE_CKPT_EMPTY: TageCheckpoint = TageCheckpoint {
    p: Bits::<400>::ZERO,
    h_i: [0; 8],
    ghr: 0,
    provider: PRED_SIDE_BASE,
    alternate: PRED_SIDE_BASE,
    sat: false,
    base_pred: 0,
    base_index: 0,
    sc_participated: false,
    sc_low_margin: false,
    valid: false,
};

impl Default for TageCheckpoint {
    fn default() -> Self {
        TAGE_CKPT_EMPTY
    }
}

/// One cPred checkpoint-store entry (§1.6.2 chkpt SM payload).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct BPChkptEntry {
    pub valid: bool,
    pub ghr: u64,
    pub ckpt: Option<TageCheckpoint>,
}

pub const BP_CHKPT_EMPTY: BPChkptEntry = BPChkptEntry {
    valid: false,
    ghr: 0,
    ckpt: None,
};

/// TAGE stage-3 window result held for BPU stage 4.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct TageWindowResult {
    pub in_flight_id: u64,
    pub count: usize,
    pub slots: [SlotPrediction; FT_SIZE_SLOTS],
    pub h_i: [u16; 8],
}

pub const TAGE_WINDOW_RESULT_EMPTY: TageWindowResult = TageWindowResult {
    in_flight_id: 0,
    count: 0,
    slots: [SLOT_PRED_EMPTY; FT_SIZE_SLOTS],
    h_i: [0; 8],
};

impl Default for TageWindowResult {
    fn default() -> Self {
        TAGE_WINDOW_RESULT_EMPTY
    }
}

// ---- CacheCtrl interface structs (cache_ctrl_ifc.py) ----

pub const CBO_NONE: u8 = 0;
pub const CBO_INVAL: u8 = 1;
pub const CBO_CLEAN: u8 = 2;
pub const CBO_FLUSH: u8 = 3;
/// INVAL with explicit destructive permission (PL2 spec
/// 3.8): dirty bytes may be discarded, so the external
/// maintenance form is MakeInvalid. Plain `CBO_INVAL`
/// carries no such permission and takes flush semantics
/// (CleanInvalid after any local copyback).
pub const CBO_INVAL_DESTRUCTIVE: u8 = 5;

/// CHI address space (PL2 spec section 0/1.5/2.1): the line
/// key is the aligned PA plus this space, and the space
/// participates in tag equality. CHI-E.b carries it as the
/// one-bit NS field on REQ/SNP flits: 0 is the Secure space,
/// 1 the Non-secure space. Every port form below carries
/// `space` beside its PA/line address; the default 0 is the
/// pre-existing behaviour (a constant space needs no RAM
/// bits, section 2.1). No spec clause names a local source
/// that presents the Non-secure space (the MMU ASID/VMID are
/// translation identities, not this space), so composed
/// producers present 0 until a platform/security source is
/// specified; carriage, matching and the wire field are
/// live regardless.
pub const CHI_SPACE_SECURE: u8 = 0;
pub const CHI_SPACE_NONSECURE: u8 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct CacheCtrlCmd {
    pub space: u8,
    pub op: u8,
    pub line_addr: u64,
    pub tag: u16,
}

pub const CACHE_CTRL_CMD_EMPTY: CacheCtrlCmd = CacheCtrlCmd {
    space: 0,
    op: CBO_NONE,
    line_addr: 0,
    tag: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct CacheCtrlAck {
    pub tag: u16,
}

pub const CACHE_CTRL_ACK_EMPTY: CacheCtrlAck = CacheCtrlAck { tag: 0 };

/// L1DCache -> CacheCtrl departure notice (L1DCache spec
/// 1.15/3.7). The spec payload is the physical line address;
/// `snoop_id` is the CL encoding guard that routes the LSQ
/// acceptance acknowledgment back to PL2 when the departure
/// is a snoop removal (spec 3.10: PL2 completes only after
/// the LSQ accepts the event, and the departure notice is
/// that event for a resident line). Plain departures
/// (replacement, invalidation, flush) carry `RELEASE_ID_NONE`
/// and owe no acknowledgment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct EvictNotify {
    pub space: u8,
    pub line_addr: u64,
    pub snoop_id: u16,
}

pub const EVICT_NOTIFY_EMPTY: EvictNotify = EvictNotify {
    space: 0,
    line_addr: 0,
    snoop_id: RELEASE_ID_NONE,
};

/// PL2 -> L1DCache snoop invalidation request (L1DCache spec
/// 1.18, PL2 spec 1.2): physical line and snoop identity. PL2
/// supplies any external data response; the acknowledgment
/// carries no line data. `event` is the CL encoding of the
/// release-event obligation: set when PL2 waits for the LSQ
/// acceptance acknowledgment of the departure event (an
/// external invalidation event, or a victim/maintenance
/// withdrawal). A downgrade that removes the D copy without
/// an external invalidation event clears it, and the
/// departure notice then carries `RELEASE_ID_NONE` so no
/// acknowledgment is owed for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SnoopInvReq {
    pub space: u8,
    pub line_addr: u64,
    pub snoop_id: u16,
    pub event: bool,
}

pub const SNOOP_INV_REQ_EMPTY: SnoopInvReq = SnoopInvReq {
    space: 0,
    line_addr: 0,
    snoop_id: 0,
    event: false,
};

/// L1DCache -> PL2 snoop acknowledgment (L1DCache spec 1.18):
/// `departed` is set exactly when the snoop removed a valid
/// resident line (spec 3.10).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SnoopInvAck {
    pub snoop_id: u16,
    pub departed: bool,
}

pub const SNOOP_INV_ACK_EMPTY: SnoopInvAck = SnoopInvAck {
    snoop_id: 0,
    departed: false,
};

/// PL2 -> ICache back-invalidation request (PL2 spec 1.2):
/// physical line and snoop identity. The acknowledgment covers
/// all synonyms and pending publications (spec 2.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct IcInvReq {
    pub space: u8,
    pub line_addr: u64,
    pub snoop_id: u16,
}

pub const IC_INV_REQ_EMPTY: IcInvReq = IcInvReq {
    space: 0,
    line_addr: 0,
    snoop_id: 0,
};

/// ICache -> PL2 back-invalidation acknowledgment (PL2 spec 1.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct IcInvAck {
    pub snoop_id: u16,
}

pub const IC_INV_ACK_EMPTY: IcInvAck = IcInvAck { snoop_id: 0 };

/// External-invalidation release event to the LSQ through
/// CacheCtrl (PL2 spec 1.2, 5.4): exactly one event per external
/// invalidation, including an absent line. Departure notices
/// that are not part of a snoop carry `RELEASE_ID_NONE` and owe
/// no acknowledgment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ReleaseEvent {
    pub space: u8,
    pub line_addr: u64,
    pub snoop_id: u16,
}

pub const RELEASE_EVENT_EMPTY: ReleaseEvent = ReleaseEvent {
    space: 0,
    line_addr: 0,
    snoop_id: 0,
};

pub const RELEASE_ID_NONE: u16 = 0xFFFF;

/// LSQ acceptance of a release event, returned through CacheCtrl
/// to PL2 (PL2 spec 1.2): PL2 completes the external operation
/// only after this acknowledgment (spec 5.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ReleaseAck {
    pub snoop_id: u16,
}

pub const RELEASE_ACK_EMPTY: ReleaseAck = ReleaseAck { snoop_id: 0 };

// ---- ITLB interface structs (itlb_ifc.py) ----

pub const ITLB_ACCESS_EXECUTE: u8 = 0;
pub const ITLB_FAULT_NONE: u16 = 0;
pub const ITLB_FAULT_INSTR_PAGE_FAULT: u16 = 12;
pub const ITLB_FAULT_GUEST_INSTR_PAGE_FAULT: u16 = 0x14;
pub const ITLB_PERM_R: u8 = 0x1;
pub const ITLB_PERM_W: u8 = 0x2;
pub const ITLB_PERM_X: u8 = 0x4;
pub const ITLB_PERM_FULL: u8 = ITLB_PERM_R | ITLB_PERM_W | ITLB_PERM_X;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ITLBReq {
    pub valid: bool,
    pub txn_id: u16,
    pub vaddr: u64,
    pub tid: usize,
    pub access_type: u8,
    pub cur_priv: u8,
    pub satp: u64,
    pub mxr: bool,
    pub sum: bool,
    pub v: bool,
    pub force_virt: bool,
    pub vsatp: u64,
    pub hgatp: u64,
    pub hade_m: bool,
    pub hade_h: bool,
    pub menvcfg_pbmt: bool,
    pub henvcfg_pbmt: bool,
}

pub const ITLB_REQ_EMPTY: ITLBReq = ITLBReq {
    valid: false,
    txn_id: 0,
    vaddr: 0,
    tid: 0,
    access_type: ITLB_ACCESS_EXECUTE,
    cur_priv: 3,
    satp: 0,
    mxr: false,
    sum: false,
    v: false,
    force_virt: false,
    vsatp: 0,
    hgatp: 0,
    hade_m: false,
    hade_h: false,
    // Testbench default: PBMTE set, so a harness that does
    // not name the gate keeps Svpbmt leaf values standing.
    // Composed producers overwrite both fields from CSR
    // state (reset clear) on every presentation.
    menvcfg_pbmt: true,
    henvcfg_pbmt: true,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ITLBResp {
    pub valid: bool,
    pub txn_id: u16,
    pub paddr: u64,
    pub perm: u8,
    pub fault: u16,
    pub fault_addr: u64,
    pub fault_addr2: u64,
    pub fault_inst: u64,
}

pub const ITLB_RESP_EMPTY: ITLBResp = ITLBResp {
    valid: false,
    txn_id: 0,
    paddr: 0,
    perm: 0,
    fault: ITLB_FAULT_NONE,
    fault_addr: 0,
    fault_addr2: 0,
    fault_inst: 0,
};

// ---- InstSnapshot / IQIssueReq / FUOperandReq (inst_snapshot_ifc.py, iq_issue_ifc.py, fu_operand_ifc.py) ----

pub const NO_NEED_FU: i32 = -1;
pub const FU_OPERAND_LANES: usize = 11;
pub const INST_TRIGGER_SLOTS: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub enum MemUopType {
    #[default]
    None,
    Sta,
    Std,
    Lda,
    Amo,
    Sc,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub enum InstCategory {
    #[default]
    Unknown,
    IntAluRr,
    IntAluRi,
    LuiAuipc,
    IntAluCmMv,
    Branch,
    JumpJal,
    JumpJalr,
    JumpCj,
    JumpCjr,
    LsuIntLoad,
    LsuIntStore,
    LsuFloatLoad,
    LsuFloatStore,
    LsuAtomic,
    LsuLrSc,
    Csr,
    SystemFence,
    SystemFenceI,
    SystemPriv,
    SystemVsetvl,
    FpuRr,
    FpuRi,
    FpuFma,
    FpuCompare,
    FpuFloatToInt,
    FpuIntToFloat,
    FpuFli,
    VecAluVv,
    VecExtractToScalar,
    VecLsuUnitStrideLoad,
    VecLsuUnitStrideStore,
    ZcmpStack,
    ZcmpMv,
    PseudoOp,
}

/// Exact pyisa_class specializations checked by ReadOperand (replaces string compares).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub enum InstSpecialClass {
    #[default]
    None,
    Mret,
    CmJt,
    CmJalt,
    FmvX,
    VmvVV,
    VecWmaccVV,
    VecWmaccVF,
    VecFmaVF,
}

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct InstSnapshot {
    pub category: InstCategory,
    pub special_class: InstSpecialClass,
    pub imm: i64,
    pub csr_num: u32,
    pub mach_inst: u32,
    pub is_acquire: bool,
    pub is_atomic: bool,
    pub is_control: bool,
    pub is_floating: bool,
    pub is_lr: bool,
    pub is_release: bool,
    pub is_sc: bool,
    pub fence_pred: u8,
    pub fence_succ: u8,
    pub old_vl: u64,
    pub old_vtype: u64,
    pub old_vcsr: u8,
    pub flags: u32,
    pub csr_write_valid: bool,
    pub uop_idx: u8,
    pub is_last_uop: bool,
    pub vec_uop: VecLsqUop,
    pub vec_uop_count: u8,

    // Dispatch stamps.
    pub seqnum: ProbeVal<u64>,
    pub tid: usize,
    pub rob_idx: usize,
    pub rob_gen: u8,
    pub alloc_no: i64,
    pub phys_src_reg: [PhysRegId; MAX_SRC_REGS],
    pub phys_dest_reg: [PhysRegId; MAX_DEST_REGS],
    pub phys_mask_reg: PhysRegId,
    pub phys_old_dest_reg: PhysRegId,
    pub num_src_regs: usize,
    pub num_dest_regs: usize,
    pub pc: u64,
    pub npc: u64,
    pub pred_target: u64,
    pub fault: u64,
    pub fault_addr: u64,
    pub fault_addr2: u64,
    pub fault_inst: u64,
    pub cluster_id: usize,
    pub iq_local_id: usize,

    // ReadOperand stamps.
    pub predicate: bool,
    pub priv_mode: u8,
    pub mstatus_pre: u64,
    pub medeleg_pre: u64,
    pub mtvec_pre: u64,
    pub stvec_pre: u64,
    pub mstatus_tvm: u8,
    pub mstatus_tsr: u8,
    pub mstatus_fs: u8,
    pub fp_raw_read: bool,
    pub misa_c: u8,
    pub csr_val: u64,
    pub jvt: u64,
    pub trigger_snapshot: [TriggerData; INST_TRIGGER_SLOTS],
    pub mepc: u64,
    pub sepc: u64,
}

pub const INST_SNAPSHOT_EMPTY: InstSnapshot = InstSnapshot {
    category: InstCategory::Unknown,
    special_class: InstSpecialClass::None,
    imm: 0,
    csr_num: 0,
    mach_inst: 0,
    is_acquire: false,
    is_atomic: false,
    is_control: false,
    is_floating: false,
    is_lr: false,
    is_release: false,
    is_sc: false,
    fence_pred: 0,
    fence_succ: 0,
    old_vl: 0,
    old_vtype: 0,
    old_vcsr: 0,
    flags: 0,
    csr_write_valid: false,
    uop_idx: 0,
    is_last_uop: true,
    vec_uop: VEC_LSQ_UOP_EMPTY,
    vec_uop_count: 1,
    seqnum: ProbeVal::new(0),
    tid: 0,
    rob_idx: 0,
    rob_gen: 0,
    alloc_no: -1,
    phys_src_reg: [PHYS_REG_ZERO; MAX_SRC_REGS],
    phys_dest_reg: [PHYS_REG_ZERO; MAX_DEST_REGS],
    phys_mask_reg: PHYS_REG_ZERO,
    phys_old_dest_reg: PHYS_REG_ZERO,
    num_src_regs: 0,
    num_dest_regs: 0,
    pc: 0,
    npc: 0,
    pred_target: 0,
    fault: 0,
    fault_addr: 0,
    fault_addr2: 0,
    fault_inst: 0,
    cluster_id: 0,
    iq_local_id: 0,
    predicate: true,
    priv_mode: 3,
    mstatus_pre: 0,
    medeleg_pre: 0,
    mtvec_pre: 0,
    stvec_pre: 0,
    mstatus_tvm: 0,
    mstatus_tsr: 0,
    mstatus_fs: 0,
    fp_raw_read: false,
    misa_c: 1,
    csr_val: 0,
    jvt: 0,
    trigger_snapshot: [TRIGGER_DISABLED; INST_TRIGGER_SLOTS],
    mepc: 0,
    sepc: 0,
};

impl Default for InstSnapshot {
    fn default() -> Self {
        INST_SNAPSHOT_EMPTY
    }
}

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct IQIssueReq {
    pub inst: InstSnapshot,
    pub fu_idx: i32,
    pub squashed: bool,
    pub uop_type: MemUopType,
    pub lq_idx: Option<usize>,
    pub sq_idx: Option<usize>,
    pub mb_index: Option<usize>,
    pub fs_idx: Option<usize>,
    pub rob_idx: usize,
    pub rob_gen: u8,
    pub alloc_no: i64,
    pub sre_id: Option<usize>,
}

pub const IQ_ISSUE_REQ_EMPTY: IQIssueReq = IQIssueReq {
    inst: INST_SNAPSHOT_EMPTY,
    fu_idx: 0,
    squashed: false,
    uop_type: MemUopType::None,
    lq_idx: None,
    sq_idx: None,
    mb_index: None,
    fs_idx: None,
    rob_idx: 0,
    rob_gen: 0,
    alloc_no: 0,
    sre_id: None,
};

impl Default for IQIssueReq {
    fn default() -> Self {
        IQ_ISSUE_REQ_EMPTY
    }
}

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct FUOperandReq {
    pub valid: bool,
    pub inst: InstSnapshot,
    pub operands_data: [u128; FU_OPERAND_LANES],
    pub num_operands: usize,
    pub seqnum: ProbeVal<u64>,
    pub dest_count: usize,
    pub fu_idx: i32,
    pub squashed: bool,
    pub uop_type: MemUopType,
    pub lq_idx: Option<usize>,
    pub sq_idx: Option<usize>,
    pub mb_index: Option<usize>,
    pub fs_idx: Option<usize>,
    pub rob_idx: usize,
    pub rob_gen: u8,
    pub alloc_no: i64,
    pub sre_id: Option<usize>,
    pub wbinfo: WBInfo<MAX_DEST_REGS>,
}

pub const FU_OPERAND_REQ_EMPTY: FUOperandReq = FUOperandReq {
    valid: false,
    inst: INST_SNAPSHOT_EMPTY,
    operands_data: [0; FU_OPERAND_LANES],
    num_operands: 0,
    seqnum: ProbeVal::new(0),
    dest_count: 0,
    fu_idx: 0,
    squashed: false,
    uop_type: MemUopType::None,
    lq_idx: None,
    sq_idx: None,
    mb_index: None,
    fs_idx: None,
    rob_idx: 0,
    rob_gen: 0,
    alloc_no: 0,
    sre_id: None,
    wbinfo: WB_INFO_EMPTY,
};

impl Default for FUOperandReq {
    fn default() -> Self {
        FU_OPERAND_REQ_EMPTY
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ROSquashReq {
    pub tid: usize,
    pub boundary_pos: i64,
}

// ---- ICacheV2 interface structs (fetch_icache_ifc.py, icache_mem_ifc.py, icache_flush_ifc.py) ----

pub const FLUSH_INVALIDATE_ALL: u8 = 0;
pub const FLUSH_INVALIDATE_BY_VA: u8 = 1;
pub const FLUSH_INVALIDATE_BY_RANGE: u8 = 2;

pub const ICACHE_FAULT_NONE: u16 = 0;
pub const ICACHE_FAULT_INSTR_ACCESS: u16 = 1;
pub const ICACHE_FAULT_INSTR_PAGE_FAULT: u16 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct FetchToICacheReq {
    pub valid: bool,
    pub vaddr: u64,
    pub tid: usize,
    pub txn_id: u16,
    pub cur_priv: u8,
    pub satp: u64,
    pub mxr: bool,
    pub sum: bool,
    pub v: bool,
    pub force_virt: bool,
    pub vsatp: u64,
    pub hgatp: u64,
    pub hade_m: bool,
    pub hade_h: bool,
    pub menvcfg_pbmt: bool,
    pub henvcfg_pbmt: bool,
    pub size: usize,
    /// FE-7: access-only tag/residency check (no data array read, no MSHR alloc).
    pub check_only: bool,
}

pub const FETCH_TO_ICACHE_REQ_EMPTY: FetchToICacheReq = FetchToICacheReq {
    valid: false,
    vaddr: 0,
    tid: 0,
    txn_id: 0,
    cur_priv: 3,
    satp: 0,
    mxr: false,
    sum: false,
    v: false,
    force_virt: false,
    vsatp: 0,
    hgatp: 0,
    hade_m: false,
    hade_h: false,
    // Testbench default: PBMTE set, so a harness that does
    // not name the gate keeps Svpbmt leaf values standing.
    // Composed producers overwrite both fields from CSR
    // state (reset clear) on every presentation.
    menvcfg_pbmt: true,
    henvcfg_pbmt: true,
    size: FT_SIZE,
    check_only: false,
};

impl Default for FetchToICacheReq {
    fn default() -> Self {
        FETCH_TO_ICACHE_REQ_EMPTY
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ICacheToFetchResp {
    pub valid: bool,
    pub data: Bits<512>,
    pub txn_id: u16,
    pub fault: u16,
    pub fault_addr: u64,
    pub fault_addr2: u64,
    pub fault_inst: u64,
    /// FE-7: Data / CheckHit / CheckMiss / Fault status.
    pub check_status: ICacheCheckStatus,
    /// FE-7: resident physical line reference + generation on hit.
    pub line_ref: ICacheLineRef,
    /// ICache spec 3.2/4.8b: 4-bit trace start mask for the
    /// selected window (`traceMaskWidth`); 0 with no live line.
    pub trace_mask: u8,
    /// ICache spec 4.8b: separate usability mark for `line_ref`.
    /// A stalled response held stable across invalidation keeps
    /// its reference value and clears only this mark.
    pub line_ref_usable: bool,
}

pub const ICACHE_TO_FETCH_RESP_EMPTY: ICacheToFetchResp = ICacheToFetchResp {
    valid: false,
    data: Bits::<512>::ZERO,
    txn_id: 0,
    fault: ICACHE_FAULT_NONE,
    fault_addr: 0,
    fault_addr2: 0,
    fault_inst: 0,
    check_status: ICacheCheckStatus::Data,
    line_ref: ICACHE_LINE_REF_EMPTY,
    trace_mask: 0,
    line_ref_usable: false,
};

impl Default for ICacheToFetchResp {
    fn default() -> Self {
        ICACHE_TO_FETCH_RESP_EMPTY
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ICacheMemReq {
    pub space: u8,
    pub valid: bool,
    pub paddr: u64,
    pub size: usize,
    pub mshr_id: usize,
    pub tid: usize,
}

pub const ICACHE_MEM_REQ_EMPTY: ICacheMemReq = ICacheMemReq {
    space: 0,
    valid: false,
    paddr: 0,
    size: 64,
    mshr_id: 0,
    tid: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ICacheMemResp {
    pub valid: bool,
    pub data: Bits<512>,
    pub mshr_id: usize,
    pub error: bool,
}

pub const ICACHE_MEM_RESP_EMPTY: ICacheMemResp = ICacheMemResp {
    valid: false,
    data: Bits::<512>::ZERO,
    mshr_id: 0,
    error: false,
};

impl Default for ICacheMemResp {
    fn default() -> Self {
        ICACHE_MEM_RESP_EMPTY
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ICacheFlushReq {
    pub valid: bool,
    /// Flattened fence fields (ICache spec 3.5): form 0 is no
    /// fence, 1 virtual-memory, 2 virtualized, 3 guest. The MMU
    /// neighbour form is this value minus one. A nonzero form
    /// stands only with flush form 0. Scope fields name the
    /// fenced address and identities, or none for all scope.
    pub fence_form: u8,
    pub fence_scope_addr: Option<u64>,
    pub fence_scope_asid: Option<u16>,
    pub fence_scope_vmid: Option<u16>,
    pub flush_type: u8,
    pub vaddr: u64,
    pub vaddr_end: u64,
    pub tid: usize,
    pub cur_priv: u8,
    pub satp: u64,
    pub mxr: bool,
    pub sum: bool,
    pub v: bool,
    pub force_virt: bool,
    pub vsatp: u64,
    pub hgatp: u64,
    pub hade_m: bool,
    pub hade_h: bool,
    pub menvcfg_pbmt: bool,
    pub henvcfg_pbmt: bool,
}

pub const ICACHE_FLUSH_REQ_EMPTY: ICacheFlushReq = ICacheFlushReq {
    valid: false,
    fence_form: 0,
    fence_scope_addr: None,
    fence_scope_asid: None,
    fence_scope_vmid: None,
    flush_type: FLUSH_INVALIDATE_ALL,
    vaddr: 0,
    vaddr_end: 0,
    tid: 0,
    cur_priv: 3,
    satp: 0,
    mxr: false,
    sum: false,
    v: false,
    force_virt: false,
    vsatp: 0,
    hgatp: 0,
    hade_m: false,
    hade_h: false,
    // Testbench default: PBMTE set, so a harness that does
    // not name the gate keeps Svpbmt leaf values standing.
    // Composed producers overwrite both fields from CSR
    // state (reset clear) on every presentation.
    menvcfg_pbmt: true,
    henvcfg_pbmt: true,
};

impl Default for ICacheFlushReq {
    fn default() -> Self {
        ICACHE_FLUSH_REQ_EMPTY
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ICacheFlushAck {
    pub flush_ack: bool,
}

pub const ICACHE_FLUSH_ACK_EMPTY: ICacheFlushAck = ICacheFlushAck { flush_ack: false };

// ---- RenameMap interface structs (rename_map_{lookup,rename,set}_ifc.py, commit_renamemap_ifc.py, renamemap_checkpoint_ifc.py) ----

pub const REG_ID_ZERO: RegId = RegId {
    reg_class: 0,
    index: 0,
};

pub const RMAP_LOOKUP_WIDTH: usize = MAX_WIDTH * MAX_SRC_REGS; // 32
pub const RMAP_RENAME_WIDTH: usize = ALLOC_WIDTH; // 16
pub const RMAP_SET_WIDTH: usize = SQUASH_WIDTH * MAX_DEST_REGS; // 16
pub const RMAP_COMMIT_WIDTH: usize = 8 * MAX_DEST_REGS; // 16 (COMMIT_WIDTH * MAX_DEST_REGS)

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RenameMapLookupReq {
    pub valid: [bool; RMAP_LOOKUP_WIDTH],
    pub arch_reg: [RegId; RMAP_LOOKUP_WIDTH],
}

pub const RMAP_LOOKUP_REQ_EMPTY: RenameMapLookupReq = RenameMapLookupReq {
    valid: [false; RMAP_LOOKUP_WIDTH],
    arch_reg: [REG_ID_ZERO; RMAP_LOOKUP_WIDTH],
};

impl Default for RenameMapLookupReq {
    fn default() -> Self {
        RMAP_LOOKUP_REQ_EMPTY
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RenameMapLookupResp {
    pub valid: [bool; RMAP_LOOKUP_WIDTH],
    pub phys_reg: [PhysRegId; RMAP_LOOKUP_WIDTH],
}

pub const RMAP_LOOKUP_RESP_EMPTY: RenameMapLookupResp = RenameMapLookupResp {
    valid: [false; RMAP_LOOKUP_WIDTH],
    phys_reg: [PHYS_REG_ZERO; RMAP_LOOKUP_WIDTH],
};

impl Default for RenameMapLookupResp {
    fn default() -> Self {
        RMAP_LOOKUP_RESP_EMPTY
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RenameMapRenameReq {
    pub valid: [bool; RMAP_RENAME_WIDTH],
    pub arch_reg: [RegId; RMAP_RENAME_WIDTH],
}

pub const RMAP_RENAME_REQ_EMPTY: RenameMapRenameReq = RenameMapRenameReq {
    valid: [false; RMAP_RENAME_WIDTH],
    arch_reg: [REG_ID_ZERO; RMAP_RENAME_WIDTH],
};

impl Default for RenameMapRenameReq {
    fn default() -> Self {
        RMAP_RENAME_REQ_EMPTY
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RenameMapRenameResp {
    pub valid: [bool; RMAP_RENAME_WIDTH],
    pub new_phys_reg: [PhysRegId; RMAP_RENAME_WIDTH],
    pub prev_phys_reg: [PhysRegId; RMAP_RENAME_WIDTH],
}

pub const RMAP_RENAME_RESP_EMPTY: RenameMapRenameResp = RenameMapRenameResp {
    valid: [false; RMAP_RENAME_WIDTH],
    new_phys_reg: [PHYS_REG_ZERO; RMAP_RENAME_WIDTH],
    prev_phys_reg: [PHYS_REG_ZERO; RMAP_RENAME_WIDTH],
};

impl Default for RenameMapRenameResp {
    fn default() -> Self {
        RMAP_RENAME_RESP_EMPTY
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RenameMapSetReq {
    pub valid: [bool; RMAP_SET_WIDTH],
    pub arch_reg: [RegId; RMAP_SET_WIDTH],
    pub phys_reg: [PhysRegId; RMAP_SET_WIDTH],
}

pub const RMAP_SET_REQ_EMPTY: RenameMapSetReq = RenameMapSetReq {
    valid: [false; RMAP_SET_WIDTH],
    arch_reg: [REG_ID_ZERO; RMAP_SET_WIDTH],
    phys_reg: [PHYS_REG_ZERO; RMAP_SET_WIDTH],
};

impl Default for RenameMapSetReq {
    fn default() -> Self {
        RMAP_SET_REQ_EMPTY
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RenameMapSetResp {
    pub done: [bool; RMAP_SET_WIDTH],
}

pub const RMAP_SET_RESP_EMPTY: RenameMapSetResp = RenameMapSetResp {
    done: [false; RMAP_SET_WIDTH],
};

impl Default for RenameMapSetResp {
    fn default() -> Self {
        RMAP_SET_RESP_EMPTY
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct CommitRenameMapReq {
    pub valid: bool,
    pub count: usize,
    pub arch_reg: [RegId; RMAP_COMMIT_WIDTH],
    pub phys_reg: [PhysRegId; RMAP_COMMIT_WIDTH],
    pub is_commit: [bool; RMAP_COMMIT_WIDTH],
    /// Bitmask of checkpoint slots whose trigger ROB entries retired this cycle.
    pub freed_ckpt_mask: u64,
}

pub const COMMIT_RMAP_REQ_EMPTY: CommitRenameMapReq = CommitRenameMapReq {
    valid: false,
    count: 0,
    arch_reg: [REG_ID_ZERO; RMAP_COMMIT_WIDTH],
    phys_reg: [PHYS_REG_ZERO; RMAP_COMMIT_WIDTH],
    is_commit: [false; RMAP_COMMIT_WIDTH],
    freed_ckpt_mask: 0,
};

impl Default for CommitRenameMapReq {
    fn default() -> Self {
        COMMIT_RMAP_REQ_EMPTY
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct CommitRenameMapResp {
    pub ack: bool,
    pub old_phys_reg: [PhysRegId; RMAP_COMMIT_WIDTH],
}

pub const COMMIT_RMAP_RESP_EMPTY: CommitRenameMapResp = CommitRenameMapResp {
    ack: false,
    old_phys_reg: [PHYS_REG_ZERO; RMAP_COMMIT_WIDTH],
};

impl Default for CommitRenameMapResp {
    fn default() -> Self {
        COMMIT_RMAP_RESP_EMPTY
    }
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct RenameMapCheckpointSaveReq {
    pub valid: bool,
    pub ckpt_id: usize,
    pub tid: usize,
    pub seqnum: ProbeVal<u64>,
    pub rob_idx: i32,
    pub gen: u8,
    /// ADR-0012: when > 0, snapshot spec_map through `inst_idx < prefix_count` only.
    pub prefix_count: u8,
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct RenameMapCheckpointRestoreReq {
    pub valid: bool,
    pub ckpt_id: usize,
    pub tid: usize,
    pub seqnum: ProbeVal<u64>,
    pub rob_idx: i32,
    pub boundary_prev: bool,
    pub boot_squash: bool,
    pub alloc_ptr: i32,
    pub gen: u8,
    pub live_entries: usize,
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct RenameMapCheckpointRestoreResp {
    pub done: bool,
    pub ckpt_id: usize,
    pub found: bool,
    pub slot: Option<usize>,
    pub seqnum: ProbeVal<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RenameMapArchRestoreReq {
    pub tid: usize,
}

// ---- IQ / SRE shadow structs (dispatch_iq_ifc.py, rob_cl.py::SreShadowEntry) ----

pub const NUM_SRES: usize = 4;
pub const SRE_IDLE: u8 = 0;
pub const SRE_ACTIVE: u8 = 1;
pub const SRE_SQUASHING: u8 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SreShadowEntry {
    pub state: u8,
    pub boundary: u64,
    pub boundary_pos: i64,
    pub alloc_count: i64,
    pub tail_ptr: i32,
    pub max_entries: i32,
}

pub const SRE_SHADOW_EMPTY: SreShadowEntry = SreShadowEntry {
    state: SRE_IDLE,
    boundary: 0,
    boundary_pos: 0,
    alloc_count: 0,
    tail_ptr: 0,
    max_entries: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct SreThreadShadow {
    pub valid: bool,
    pub entries: [SreShadowEntry; NUM_SRES],
}

pub const SRE_THREAD_SHADOW_EMPTY: SreThreadShadow = SreThreadShadow {
    valid: false,
    entries: [SRE_SHADOW_EMPTY; NUM_SRES],
};

impl Default for SreThreadShadow {
    fn default() -> Self {
        SRE_THREAD_SHADOW_EMPTY
    }
}

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct IQDispatchReq {
    pub inst: InstSnapshot,
    pub num_src_regs: usize,
    pub num_dest_regs: usize,
    pub phys_src_reg: [PhysRegId; MAX_SRC_REGS],
    pub phys_dest_reg: [PhysRegId; MAX_DEST_REGS],
    pub ready_src_idx: [bool; MAX_SRC_REGS],
    /// Lost-wakeup recheck bits evaluated by Dispatch/caller via Scoreboard.insert_ready.
    pub insert_ready_bits: [bool; MAX_SRC_REGS],
    pub is_load: bool,
    pub is_store: bool,
    pub is_atomic: bool,
    pub is_sc: bool,
    pub lq_idx: Option<usize>,
    pub sq_idx: Option<usize>,
    pub mb_index: Option<usize>,
    pub fs_idx: Option<usize>,
    pub pending_src_count: usize,
    pub sre_id: Option<usize>,
}

pub const IQ_DISPATCH_REQ_EMPTY: IQDispatchReq = IQDispatchReq {
    inst: INST_SNAPSHOT_EMPTY,
    num_src_regs: 0,
    num_dest_regs: 0,
    phys_src_reg: [PHYS_REG_ZERO; MAX_SRC_REGS],
    phys_dest_reg: [PHYS_REG_ZERO; MAX_DEST_REGS],
    ready_src_idx: [false; MAX_SRC_REGS],
    insert_ready_bits: [false; MAX_SRC_REGS],
    is_load: false,
    is_store: false,
    is_atomic: false,
    is_sc: false,
    lq_idx: None,
    sq_idx: None,
    mb_index: None,
    fs_idx: None,
    pending_src_count: 0,
    sre_id: None,
};

impl Default for IQDispatchReq {
    fn default() -> Self {
        IQ_DISPATCH_REQ_EMPTY
    }
}

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct IQDispatchBatchReq {
    pub count: usize,
    pub reqs: [IQDispatchReq; MAX_WIDTH],
}

pub const IQ_DISPATCH_BATCH_REQ_EMPTY: IQDispatchBatchReq = IQDispatchBatchReq {
    count: 0,
    reqs: [IQ_DISPATCH_REQ_EMPTY; MAX_WIDTH],
};

impl Default for IQDispatchBatchReq {
    fn default() -> Self {
        IQ_DISPATCH_BATCH_REQ_EMPTY
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct IQDispatchBatchResp {
    pub count: usize,
    pub indices: [usize; MAX_WIDTH],
    pub secondary_indices: [Option<usize>; MAX_WIDTH],
}

pub const IQ_DISPATCH_BATCH_RESP_EMPTY: IQDispatchBatchResp = IQDispatchBatchResp {
    count: 0,
    indices: [0; MAX_WIDTH],
    secondary_indices: [None; MAX_WIDTH],
};

impl Default for IQDispatchBatchResp {
    fn default() -> Self {
        IQ_DISPATCH_BATCH_RESP_EMPTY
    }
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct IQWakeupMsg {
    pub producer_gid: usize,
    pub producer_tag: u16,
    pub producer_seqnum: ProbeVal<u64>,
    pub mask: u64,
}

/// W4 backward-bus contribution from IQCL to IEWCL.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct IQBackwardContrib<const NT: usize = 1> {
    pub free_iq_entries: [usize; NT],
    pub used_iq: [bool; NT],
}

impl<const NT: usize> Default for IQBackwardContrib<NT> {
    fn default() -> Self {
        Self {
            free_iq_entries: [0; NT],
            used_iq: [false; NT],
        }
    }
}

// ---- Dispatch / Rename->IEW / LSQ insert structs (rename_types.py, rename_iew_ifc.py, dispatch_cl.py) ----

pub const FAULT_ILLEGAL_INSTRUCTION: u64 = 2;

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct RenameInstRecord {
    pub seqnum: ProbeVal<u64>,
    pub tid: usize,
    pub pc: u64,
    pub bb_idx: Option<u8>,
    pub num_srcs: usize,
    pub num_dests: usize,
    pub static_opcode: u32,
    pub category: InstCategory,
    pub special_class: InstSpecialClass,
    pub phys_src_reg: [PhysRegId; MAX_SRC_REGS],
    pub src_ready: [bool; MAX_SRC_REGS],
    pub phys_dest_reg: [PhysRegId; MAX_DEST_REGS],
    pub phys_old_dest_reg: [PhysRegId; MAX_DEST_REGS],
    pub phys_mask_reg: PhysRegId,
    pub is_nop: bool,
    pub is_load: bool,
    pub is_store: bool,
    pub is_atomic: bool,
    pub is_lr: bool,
    pub is_sc: bool,
    pub is_acquire: bool,
    pub is_release: bool,
    pub force_virt: bool,
    pub load_execute: bool,
    pub is_floating: bool,
    pub is_control: bool,
    pub pred_pc: u64,
    pub inst_size: u8,
    pub mem_size: u8,
    pub is_signed: bool,
    pub cbo_type: u8,
    pub amo_op: u8,
    pub uop_idx: u8,
    pub is_last_uop: bool,
    pub vec_uop: VecLsqUop,
    pub vec_uop_count: u8,
    pub fault: u64,
    pub fault_addr: u64,
    pub fault_addr2: u64,
    pub fault_inst: u64,
    pub sre_id: Option<usize>,
    pub rob_idx: usize,
    pub rob_gen: u8,
    pub alloc_no: i64,
}

pub const RENAME_INST_RECORD_EMPTY: RenameInstRecord = RenameInstRecord {
    seqnum: ProbeVal::new(0),
    tid: 0,
    pc: 0,
    bb_idx: None,
    num_srcs: 0,
    num_dests: 0,
    static_opcode: 0,
    category: InstCategory::Unknown,
    special_class: InstSpecialClass::None,
    phys_src_reg: [PHYS_REG_ZERO; MAX_SRC_REGS],
    src_ready: [false; MAX_SRC_REGS],
    phys_dest_reg: [PHYS_REG_ZERO; MAX_DEST_REGS],
    phys_old_dest_reg: [PHYS_REG_ZERO; MAX_DEST_REGS],
    phys_mask_reg: PHYS_REG_ZERO,
    is_nop: false,
    is_load: false,
    is_store: false,
    is_atomic: false,
    is_lr: false,
    is_sc: false,
    is_acquire: false,
    is_release: false,
    force_virt: false,
    load_execute: false,
    is_floating: false,
    is_control: false,
    pred_pc: 0,
    inst_size: 4,
    mem_size: 0,
    is_signed: false,
    cbo_type: 0,
    amo_op: 0,
    uop_idx: 0,
    is_last_uop: true,
    vec_uop: VEC_LSQ_UOP_EMPTY,
    vec_uop_count: 1,
    fault: 0,
    fault_addr: 0,
    fault_addr2: 0,
    fault_inst: 0,
    sre_id: Some(0),
    rob_idx: 0,
    rob_gen: 0,
    alloc_no: 0,
};

impl Default for RenameInstRecord {
    fn default() -> Self {
        RENAME_INST_RECORD_EMPTY
    }
}

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct RenameToIEWReq {
    pub valid: [bool; MAX_WIDTH],
    pub insts: [RenameInstRecord; MAX_WIDTH],
    pub size: usize,
}

pub const RENAME_TO_IEW_REQ_EMPTY: RenameToIEWReq = RenameToIEWReq {
    valid: [false; MAX_WIDTH],
    insts: [RENAME_INST_RECORD_EMPTY; MAX_WIDTH],
    size: 0,
};

impl Default for RenameToIEWReq {
    fn default() -> Self {
        RENAME_TO_IEW_REQ_EMPTY
    }
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct LSQInsertLoadReq {
    pub seqnum: ProbeVal<u64>,
    pub tid: usize,
    pub pc: u64,
    pub rob_idx: usize,
    pub rob_gen: u8,
    pub alloc_no: i64,
    pub dispatch_slot: usize,
    pub sre_id: Option<usize>,
    pub mem_size: u8,
    pub is_lr: bool,
    pub is_atomic: bool,
    pub dest_phys_reg: usize,
    pub dest_valid: bool,
    pub is_signed: bool,
    pub is_acquire: bool,
    /// Frozen at dispatch from decode (Block §3.1):
    /// SC-class load half is strictly ordered.
    pub strictly_ordered: bool,
    pub sq_idx: Option<usize>,
    pub force_virt: bool,
    pub load_execute: bool,
    pub vec_uop: VecLsqUop,
    pub sib_total: u8,
    pub cluster_id: usize,
    pub iq_local_id: usize,
}

pub const LSQ_INSERT_LOAD_REQ_EMPTY: LSQInsertLoadReq = LSQInsertLoadReq {
    seqnum: ProbeVal::new(0),
    tid: 0,
    pc: 0,
    rob_idx: 0,
    rob_gen: 0,
    alloc_no: 0,
    dispatch_slot: 0,
    sre_id: None,
    mem_size: 0,
    is_lr: false,
    is_atomic: false,
    dest_phys_reg: 0,
    dest_valid: false,
    is_signed: false,
    is_acquire: false,
    strictly_ordered: false,
    sq_idx: None,
    force_virt: false,
    load_execute: false,
    vec_uop: VEC_LSQ_UOP_EMPTY,
    sib_total: 1,
    cluster_id: 0,
    iq_local_id: 0,
};

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct LSQInsertStoreReq {
    pub seqnum: ProbeVal<u64>,
    pub tid: usize,
    pub pc: u64,
    pub rob_idx: usize,
    pub rob_gen: u8,
    pub alloc_no: i64,
    pub dispatch_slot: usize,
    pub is_atomic: bool,
    pub mem_size: u8,
    pub is_sc: bool,
    pub is_release: bool,
    pub is_acquire: bool,
    pub barrier: bool,
    pub is_fence_store: bool,
    pub cache_maintenance: bool,
    pub cbo_type: u8,
    pub force_virt: bool,
    pub dest_phys_reg: usize,
    pub dest_valid: bool,
    pub amo_op: u8,
    pub vec_uop: VecLsqUop,
    pub cluster_id: usize,
    pub iq_local_id: usize,
}

pub const LSQ_INSERT_STORE_REQ_EMPTY: LSQInsertStoreReq = LSQInsertStoreReq {
    seqnum: ProbeVal::new(0),
    tid: 0,
    pc: 0,
    rob_idx: 0,
    rob_gen: 0,
    alloc_no: 0,
    dispatch_slot: 0,
    is_atomic: false,
    mem_size: 0,
    is_sc: false,
    is_release: false,
    is_acquire: false,
    barrier: false,
    is_fence_store: false,
    cache_maintenance: false,
    cbo_type: 0,
    force_virt: false,
    dest_phys_reg: 0,
    dest_valid: false,
    amo_op: 0,
    vec_uop: VEC_LSQ_UOP_EMPTY,
    cluster_id: 0,
    iq_local_id: 0,
};

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct DispatchSquashReq {
    pub tid: usize,
    pub seqnum: ProbeVal<u64>,
    pub boundary_pos: i64,
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct IQDepReq {
    pub producer_gid: usize,
    pub consumer_gid: usize,
    pub src_idx: usize,
    pub producer_tag: u16,
    pub producer_seqnum: ProbeVal<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct DispatchBackwardContrib<const NT: usize = 1> {
    pub iew_block: [bool; NT],
    pub iew_unblock: [bool; NT],
    /// FE-10: free slots in Dispatch's registered FIFO (0..=FIFO_CAP) for partial credit admission.
    pub free_disp_entries: [u8; NT],
}

impl<const NT: usize> Default for DispatchBackwardContrib<NT> {
    fn default() -> Self {
        Self {
            iew_block: [false; NT],
            iew_unblock: [false; NT],
            free_disp_entries: [16; NT],
        }
    }
}

// ---- L1DCache / PL2 interface structs (lsq_dcache_ifc.py, l1d_pl2_ifc.py) ----

pub const CBO_ZERO: u8 = 4;

pub const MEM_TYPE_CACHEABLE: u8 = 0;
pub const MEM_TYPE_NC: u8 = 1;
pub const MEM_TYPE_IO: u8 = 2;

pub type CacheLineBytes = [u8; CACHE_BLK_SIZE];
pub const CACHE_LINE_ZERO: CacheLineBytes = [0u8; CACHE_BLK_SIZE];

/// E3 per-bank byte mapping for one VLENB (16-bank) cflow beat (Block §0, §3.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DcacheBankByte {
    pub present: bool,
    pub bankaddr: u8,
}

pub const DCACHE_BANK_BYTE_EMPTY: DcacheBankByte = DcacheBankByte {
    present: false,
    bankaddr: 0,
};
pub const DCACHE_BANK_MAP_EMPTY: [DcacheBankByte; 16] = [DCACHE_BANK_BYTE_EMPTY; 16];
pub const DCACHE_BEAT_ZERO: [u8; 16] = [0u8; 16];

/// Identity/order seam (L1DCache spec 0.3/1.4/1.5, PL2 spec
/// 1.2/6.2): `tid` is the hart identity and `order` the
/// per-hart order position identifying an operation across
/// the load and store streams. Every legacy/independent and
/// PL2 port form carries the same field names, so no adapter
/// translates identity between ports; responses echo `tid`.
/// `lane` names the shared read lane of spec 1.4: the
/// independent form transfers only on an unreserved lane,
/// so the callee ready is per lane (family index = `lane`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LoadToDCacheReq {
    pub lane: usize,
    pub space: u8,
    pub tid: usize,
    pub order: u64,
    pub paddr: u64,
    pub size: u8,
    pub idx: usize,
    pub is_frag1: bool,
    pub memory_type: u8,
    pub cflow_hint: usize,
    pub bank_map: [DcacheBankByte; 16],
    pub use_bank_map: bool,
    pub excl: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct StoreToDCacheReq {
    pub space: u8,
    pub tid: usize,
    pub order: u64,
    pub phys_addr: u64,
    pub size: u8,
    pub data: u64,
    pub cbo_type: u8,
    pub idx: usize,
    pub is_frag1: bool,
    pub memory_type: u8,
    pub barrier: bool,
    pub beat_data: [u8; 16],
    pub bank_map: [DcacheBankByte; 16],
    pub use_bank_map: bool,
    pub excl: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LoadDCacheResp {
    pub tid: usize,
    pub idx: usize,
    pub is_frag1: bool,
    pub data: u64,
    pub fault: u16,
    pub cflow_hint: usize,
    pub beat_data: [u8; 16],
    pub exok: bool,
    /// Spec 1.6 retry: no usable data; the LSQ reissues a live
    /// retry after this echo returns. The independent PA path
    /// retries a snoop-blocked demand locally (spec 3.10), so
    /// its echo always clears this field; the paired form
    /// carries its own retry in `PairedLoadResp`.
    pub retry: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct StoreDCacheResp {
    pub tid: usize,
    pub idx: usize,
    pub is_frag1: bool,
    pub fault: u16,
    pub exok: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct L1DPL2LoadReq {
    pub space: u8,
    pub tid: usize,
    pub order: u64,
    pub phys_addr: u64,
    pub size: u8,
    pub idx: usize,
    pub is_frag1: bool,
    pub memory_type: u8,
    pub want_refill: bool,
    pub cflow_hint: usize,
    pub bank_map: [DcacheBankByte; 16],
    pub use_bank_map: bool,
    pub excl: bool,
}

/// PL2 spec 1.1 `pl2_lookup`: C1 speculative offer for an eligible
/// cacheable PA continuation. The identity is the lane plus the
/// per-lane generation (the acceptance edge is recorded by PL2 at
/// capture); `tid`/`idx`/`is_frag1`/`cflow_hint` carry the load key
/// and result routing of L1DCache spec 0.3. The callee returns the
/// fixed C1 capture bit (`pl2_lookup_taken`): refusal creates no
/// obligation and the demand uses the ordinary port if it needs
/// PL2 (PL2 spec 3.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct Pl2LookupOffer {
    pub space: u8,
    pub lane: usize,
    pub generation: u32,
    pub tid: usize,
    /// Per-hart order position of the paired demand (PL2
    /// spec 1.1 fields follow L1DCache spec 1.8).
    pub order: u64,
    pub phys_addr: u64,
    pub size: u8,
    pub idx: usize,
    pub is_frag1: bool,
    pub cflow_hint: usize,
    pub bank_map: [DcacheBankByte; 16],
    pub use_bank_map: bool,
    pub memory_type: u8,
    pub want_refill: bool,
}

/// PL2 spec 1.1 `pl2_resolve`: C3 fixed resolution slot per
/// capture. `keep` converts the capture to a demand with the
/// demand fields repeated here; cancel releases the capture with
/// no PL2 result (PL2 spec 3.1). The ordinary port excludes a
/// demand that a keep already accepted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct Pl2Resolve {
    pub space: u8,
    pub lane: usize,
    pub generation: u32,
    pub keep: bool,
    pub tid: usize,
    /// Per-hart order position repeated from the offer; a
    /// keep converts the capture to a demand with this order.
    pub order: u64,
    pub phys_addr: u64,
    pub size: u8,
    pub idx: usize,
    pub is_frag1: bool,
    pub cflow_hint: usize,
    pub bank_map: [DcacheBankByte; 16],
    pub use_bank_map: bool,
    pub want_refill: bool,
}

/// PL2 spec 1.1 `pl2_return_hint`: optional pulse naming the load
/// key and the expected LSQ result edge after local forwarding
/// (PL2 spec 4.2). A hint requires a verified hit, a reserved
/// return path and sufficient lead; it never completes a load or
/// releases its identity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct Pl2ReturnHint {
    pub lane: usize,
    pub tid: usize,
    pub idx: usize,
    pub is_frag1: bool,
    pub cflow_hint: usize,
    pub expected_edge: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct L1DPL2LoadResp {
    pub space: u8,
    pub tid: usize,
    pub idx: usize,
    pub is_frag1: bool,
    pub data: u64,
    pub fault: u16,
    pub cflow_hint: usize,
    pub phys_addr: u64,
    pub size: u8,
    pub beat_data: [u8; 16],
    pub bank_map: [DcacheBankByte; 16],
    pub use_bank_map: bool,
    pub exok: bool,
}

/// L1D -> PL2 store port (L1DCache spec 1.10). Two forms share the
/// port: a drain write (`line_mask != 0`, masked line bytes) and an
/// ordered store or maintenance transfer (`line_mask = 0`) carrying
/// the store fields of spec 1.5, including `beat_data`, `bank_map`,
/// `use_bank_map` and `excl`. The ordered fields are empty/clear on
/// a drain write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct L1DPL2StoreReq {
    pub space: u8,
    pub tid: usize,
    pub order: u64,
    pub barrier: bool,
    pub phys_addr: u64,
    pub size: u8,
    pub data: u64,
    pub cbo_type: u8,
    pub idx: usize,
    pub is_frag1: bool,
    pub memory_type: u8,
    pub line_data: CacheLineBytes,
    pub line_mask: u64,
    pub beat_data: [u8; 16],
    pub bank_map: [DcacheBankByte; 16],
    pub use_bank_map: bool,
    pub excl: bool,
}

pub const L1D_PL2_STORE_REQ_EMPTY: L1DPL2StoreReq = L1DPL2StoreReq { space: 0,tid: 0, order: 0, barrier: false,
    phys_addr: 0,
    size: 0,
    data: 0,
    cbo_type: CBO_NONE,
    idx: 0,
    is_frag1: false,
    memory_type: MEM_TYPE_CACHEABLE,
    line_data: CACHE_LINE_ZERO,
    line_mask: 0,
    beat_data: DCACHE_BEAT_ZERO,
    bank_map: DCACHE_BANK_MAP_EMPTY,
    use_bank_map: false,
    excl: false,
};

impl Default for L1DPL2StoreReq {
    fn default() -> Self {
        L1D_PL2_STORE_REQ_EMPTY
    }
}

/// PL2 -> L1D ordered store result (L1DCache spec 1.11): one per
/// ordered store or maintenance transfer; `exok` is the system
/// monitor verdict for an exclusive request, relayed to the LSQ
/// store response (spec 1.7, 3.5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct L1DPL2StoreResp {
    pub tid: usize,
    pub idx: usize,
    pub is_frag1: bool,
    pub fault: u16,
    pub exok: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PL2RefillPush {
    pub space: u8,
    pub line_addr: u64,
    pub line_data: CacheLineBytes,
}

pub const PL2_REFILL_PUSH_EMPTY: PL2RefillPush = PL2RefillPush {
    space: 0,
    line_addr: 0,
    line_data: CACHE_LINE_ZERO,
};

impl Default for PL2RefillPush {
    fn default() -> Self {
        PL2_REFILL_PUSH_EMPTY
    }
}

// ---- PL2 <-> Memory interface structs (pl2_cache_cl.py) ----

/// PL2 -> system memory (legacy flat stand-in for the CHI link,
/// PL2 spec 5/6.3). `excl` marks the exclusive form of an authorized
/// NC LR/SC: the system reservation monitor at the memory endpoint
/// registers (LR) or checks (SC) the reservation; PL2 itself holds
/// no reservation state and must not derive the verdict locally.
/// Access class on the PL2 backing-memory port (PMA selection):
/// the platform responder checks fetch (execute), store (write),
/// walker (PTE read / A/D write) and ordinary data permissions
/// distinctly. `is_write` separates read from write within a class.
pub const MEM_ACCESS_DATA: u8 = 0;
pub const MEM_ACCESS_FETCH: u8 = 1;
pub const MEM_ACCESS_STORE: u8 = 2;
pub const MEM_ACCESS_WALKER: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PL2MemReq {
    pub space: u8,
    pub paddr: u64,
    pub size: u8,
    pub is_write: bool,
    /// One of `MEM_ACCESS_*`: PMA class of the originating access.
    pub access_class: u8,
    pub data: CacheLineBytes,
    pub id: u16,
    pub memory_type: u8,
    pub excl: bool,
    /// CHI-E.b bridge-seam defaults (PL2 spec 6.1-6.2): Order field
    /// (0b11 Endpoint Order for ordered NC/device streams, 0b00 for
    /// independent normal NC and cacheable), Device attribute, and
    /// the endpoint-record key the order domain was selected by.
    /// SnpAttr/Cacheable/Allocate/EWA are 0 for every NC transfer.
    pub chi_order: u8,
    pub chi_device: bool,
    pub endpoint: u64,
}

pub const PL2_MEM_REQ_EMPTY: PL2MemReq = PL2MemReq {
    space: 0,
    paddr: 0,
    size: 64,
    is_write: false,
    access_class: MEM_ACCESS_DATA,
    data: CACHE_LINE_ZERO,
    id: 0,
    memory_type: MEM_TYPE_CACHEABLE,
    excl: false,
    chi_order: 0,
    chi_device: false,
    endpoint: 0,
};

impl Default for PL2MemReq {
    fn default() -> Self {
        PL2_MEM_REQ_EMPTY
    }
}

/// System memory -> PL2. `exok` is the system monitor verdict for
/// an exclusive request (PL2 spec 6.3): LR registration granted, or
/// SC reservation intact (the write is performed only then). It is
/// clear for non-exclusive transfers, unsupported registration, a
/// lost reservation, and on `error`. PL2 relays it unchanged into
/// the load/store response `exok`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PL2MemResp {
    pub id: u16,
    pub data: CacheLineBytes,
    pub error: bool,
    pub exok: bool,
}

pub const PL2_MEM_RESP_EMPTY: PL2MemResp = PL2MemResp {
    id: 0,
    data: CACHE_LINE_ZERO,
    error: false,
    exok: false,
};

impl Default for PL2MemResp {
    fn default() -> Self {
        PL2_MEM_RESP_EMPTY
    }
}

/// Undrained-store probe response (freshness): byte lanes of one
/// line that a younger store structure (L1D Sbuffer/held intake or
/// the bridge store queue) still owns, with their cover mask. PL2
/// overlays these over its freshest local line before an ICache /
/// MMU / PTE service response, so an undrained store is visible to
/// instruction fetch and page walks (PL2 spec 0, 3.6). Only store
/// bytes ride the probe; a resident L1D copy never does (it can be
/// older than the PL2 line).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct UndrainedProbeResp {
    pub data: CacheLineBytes,
    pub cover: u64,
}

pub const UNDRAINED_PROBE_EMPTY: UndrainedProbeResp = UndrainedProbeResp {
    data: CACHE_LINE_ZERO,
    cover: 0,
};

impl Default for UndrainedProbeResp {
    fn default() -> Self {
        UNDRAINED_PROBE_EMPTY
    }
}

// ---- ROB interface structs (commit_rob_ifc.py, rename_rob_ifc.py) ----

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct ROBInsertInst {
    pub seqnum: ProbeVal<u64>,
    pub tid: usize,
    pub pc: u64,
    pub bb_idx: Option<u8>,
    pub inst_size: u8,
    pub num_dests: usize,
    pub flat_dest_reg: [RegId; MAX_DEST_REGS],
    pub phys_dest_reg: [PhysRegId; MAX_DEST_REGS],
    pub is_store: bool,
    pub is_load: bool,
    pub is_atomic: bool,
    pub is_lr: bool,
    pub is_sc: bool,
    pub inst_word: u32,
    pub strictly_ordered: bool,
    pub serialize_after: bool,
    pub num_misc_dests: usize,
    pub dest_misc_reg_idx: [u16; MAX_MISC_REGS],
    pub fault: u64,
    pub fault_addr: u64,
    pub fault_addr2: u64,
    pub fault_inst: u64,
    pub branch_type: u8,
    pub is_uncond: bool,
    pub uop_idx: u8,
    pub is_last_uop: bool,
}

pub const ROB_INSERT_INST_EMPTY: ROBInsertInst = ROBInsertInst {
    uop_idx: 0,
    is_last_uop: true,
    seqnum: ProbeVal::new(0),
    tid: 0,
    pc: 0,
    bb_idx: None,
    inst_size: 4,
    num_dests: 0,
    flat_dest_reg: [REG_ID_ZERO; MAX_DEST_REGS],
    phys_dest_reg: [PHYS_REG_ZERO; MAX_DEST_REGS],
    is_store: false,
    is_load: false,
    is_atomic: false,
    is_lr: false,
    is_sc: false,
    inst_word: 0,
    strictly_ordered: false,
    serialize_after: false,
    num_misc_dests: 0,
    dest_misc_reg_idx: [0; MAX_MISC_REGS],
    fault: 0,
    fault_addr: 0,
    fault_addr2: 0,
    fault_inst: 0,
    branch_type: 0,
    is_uncond: false,
};

impl Default for ROBInsertInst {
    fn default() -> Self {
        ROB_INSERT_INST_EMPTY
    }
}

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct RenameROBInsertReq<const W: usize = MAX_WIDTH> {
    pub valid: [bool; W],
    pub tid: usize,
    pub inst: [ROBInsertInst; W],
    pub set_can_commit: [bool; W],
    pub set_executed: [bool; W],
    pub allocated_new: [[bool; MAX_DEST_REGS]; W],
}

impl<const W: usize> Default for RenameROBInsertReq<W> {
    fn default() -> Self {
        Self {
            valid: [false; W],
            tid: 0,
            inst: [ROB_INSERT_INST_EMPTY; W],
            set_can_commit: [false; W],
            set_executed: [false; W],
            allocated_new: [[false; MAX_DEST_REGS]; W],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RenameROBInsertResp<const W: usize = MAX_WIDTH, const NT: usize = 1> {
    pub ack: [bool; W],
    pub free_entries: usize,
    pub is_full: bool,
    pub is_empty: bool,
    pub is_full_per_thread: [bool; NT],
    pub is_empty_per_thread: [bool; NT],
    pub sre_id: [usize; W],
    pub rob_idx: [usize; W],
    pub rob_alloc_no: [i64; W],
    /// Exact P8 2-bit wrap generation of each inserted ROB slot.
    pub rob_gen: [u8; W],
}

impl<const W: usize, const NT: usize> Default for RenameROBInsertResp<W, NT> {
    fn default() -> Self {
        Self {
            ack: [false; W],
            free_entries: 0,
            is_full: false,
            is_empty: false,
            is_full_per_thread: [false; NT],
            is_empty_per_thread: [false; NT],
            sre_id: [0; W],
            rob_idx: [0; W],
            rob_alloc_no: [0; W],
            rob_gen: [0; W],
        }
    }
}

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct ROBHeadInst {
    pub seqnum: ProbeVal<u64>,
    pub rob_idx: usize,
    pub rob_gen: u8,
    pub alloc_no: i64,
    pub tid: usize,
    pub pc: u64,
    pub bb_idx: Option<u8>,
    pub inst_size: u8,
    pub fault: FaultInfo,
    pub can_commit: bool,
    pub status: u8,
    pub executed: bool,
    pub num_dests: usize,
    pub flat_dest_reg: [RegId; MAX_DEST_REGS],
    pub phys_dest_reg: [PhysRegId; MAX_DEST_REGS],
    pub allocated_new: [bool; MAX_DEST_REGS],
    pub is_store: bool,
    pub is_load: bool,
    pub is_atomic: bool,
    pub is_lr: bool,
    pub is_sc: bool,
    pub strictly_ordered: bool,
    pub serialize_after: bool,
    pub mmu_fence: Option<MMUFence>,
    pub num_misc_dests: usize,
    pub dest_misc_reg_idx: [u16; MAX_MISC_REGS],
    pub dest_misc_reg_val: [u64; MAX_MISC_REGS],
    pub dest_fflags_val: u8,
    pub trap_prv: Option<u64>,
    pub trap_mstatus: Option<u64>,
    pub trap_vl: Option<u64>,
    pub trap_vtype: Option<u64>,
    pub trap_vcsr: Option<u64>,
    pub branch_type: u8,
    pub is_uncond: bool,
    pub uop_idx: u8,
    pub is_last_uop: bool,
}

pub const ROB_HEAD_INST_EMPTY: ROBHeadInst = ROBHeadInst {
    uop_idx: 0,
    is_last_uop: true,
    seqnum: ProbeVal::new(0),
    rob_idx: 0,
    rob_gen: 0,
    alloc_no: 0,
    tid: 0,
    pc: 0,
    bb_idx: None,
    inst_size: 4,
    fault: FAULT_NONE,
    can_commit: false,
    status: 0,
    executed: false,
    num_dests: 0,
    flat_dest_reg: [REG_ID_ZERO; MAX_DEST_REGS],
    phys_dest_reg: [PHYS_REG_ZERO; MAX_DEST_REGS],
    allocated_new: [false; MAX_DEST_REGS],
    is_store: false,
    is_load: false,
    is_atomic: false,
    is_lr: false,
    is_sc: false,
    strictly_ordered: false,
    serialize_after: false,
    mmu_fence: None,
    num_misc_dests: 0,
    dest_misc_reg_idx: [0; MAX_MISC_REGS],
    dest_misc_reg_val: [0; MAX_MISC_REGS],
    dest_fflags_val: 0,
    trap_prv: None,
    trap_mstatus: None,
    trap_vl: None,
    trap_vtype: None,
    trap_vcsr: None,
    branch_type: 0,
    is_uncond: false,
};

impl Default for ROBHeadInst {
    fn default() -> Self {
        ROB_HEAD_INST_EMPTY
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ROBReadHeadReq {
    pub tid: usize,
}

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct ROBReadHeadResp<const CMT_W: usize = 8, const NT: usize = 1> {
    pub head_inst: ROBHeadInst,
    pub head_valid: bool,
    pub head_ready: bool,
    pub head_batch_insts: [ROBHeadInst; CMT_W],
    pub head_batch_valid: [bool; CMT_W],
    pub head_valid_per_thread: [bool; NT],
    pub head_ready_per_thread: [bool; NT],
    pub free_entries_per_thread: [usize; NT],
    pub is_empty_per_thread: [bool; NT],
    pub entries_changed: [bool; NT],
    pub youngest_seqnum: [ProbeVal<u64>; NT],
    pub done_squashing_per_thread: [bool; NT],
    pub alloc_ptr_per_thread: [usize; NT],
    pub gen_per_thread: [u8; NT],
    pub alloc_count_per_thread: [i64; NT],
    pub max_entries_per_thread: [usize; NT],
    pub last_retired_alloc_no_per_thread: [i64; NT],
    pub can_commit: bool,
}

impl<const CMT_W: usize, const NT: usize> Default for ROBReadHeadResp<CMT_W, NT> {
    fn default() -> Self {
        Self {
            head_inst: ROB_HEAD_INST_EMPTY,
            head_valid: false,
            head_ready: false,
            head_batch_insts: [ROB_HEAD_INST_EMPTY; CMT_W],
            head_batch_valid: [false; CMT_W],
            head_valid_per_thread: [false; NT],
            head_ready_per_thread: [false; NT],
            free_entries_per_thread: [0; NT],
            is_empty_per_thread: [false; NT],
            entries_changed: [false; NT],
            youngest_seqnum: [ProbeVal::new(0); NT],
            done_squashing_per_thread: [true; NT],
            alloc_ptr_per_thread: [0; NT],
            gen_per_thread: [0; NT],
            alloc_count_per_thread: [0; NT],
            max_entries_per_thread: [0; NT],
            last_retired_alloc_no_per_thread: [-1; NT],
            can_commit: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct ROBFindReq {
    pub tid: usize,
    pub seqnum: ProbeVal<u64>,
    pub rob_idx: usize,
    pub rob_gen: u8,
}

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct ROBFindResp {
    pub found: bool,
    pub inst: ROBHeadInst,
}

impl Default for ROBFindResp {
    fn default() -> Self {
        Self {
            found: false,
            inst: ROB_HEAD_INST_EMPTY,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ROBRetireReq {
    pub tid: usize,
    pub count: usize,
    pub squashed_only: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ROBRetireResp {
    pub ack: bool,
    pub count_actual: usize,
    /// Bitmask of checkpoint slots whose trigger ROB entries retired this cycle.
    pub freed_ckpt_mask: u64,
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct ROBSquashReq {
    pub tid: usize,
    pub seqnum: ProbeVal<u64>,
    pub bc_thread_exiting: bool,
    pub rob_idx: Option<usize>,
    pub boundary_prev: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ROBSquashResp<const NT: usize = 1> {
    pub ack: bool,
    pub done: [bool; NT],
}

impl<const NT: usize> Default for ROBSquashResp<NT> {
    fn default() -> Self {
        Self {
            ack: false,
            done: [false; NT],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct ROBClearCanCommitReq {
    pub tid: usize,
    pub seqnum: ProbeVal<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ROBClearCanCommitResp {
    pub ack: bool,
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct ROBCkptSaveReq {
    pub tid: usize,
    pub seqnum: ProbeVal<u64>,
    pub rob_idx: usize,
    pub alloc_no: i64,
    pub ckpt_id: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ROBCkptSaveResp {
    pub ack: bool,
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct ROBCkptRestoreReq {
    pub tid: usize,
    pub seqnum: ProbeVal<u64>,
    pub rob_idx: Option<usize>,
    pub rob_idx_prev: bool,
    pub restore_ckpt_id: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ROBCkptRestoreResp {
    pub ack: bool,
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct RenameROBSquashWalkReq {
    pub walk_req: bool,
    pub tid: usize,
    pub start_seqnum: ProbeVal<u64>,
    pub start_rob_idx: Option<usize>,
    pub boundary_prev: bool,
    pub ckpt_seqnum: ProbeVal<u64>,
    pub cmt_fip_full: bool,
}

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct RenameROBSquashWalkResp<const SQ_W: usize = SQUASH_WIDTH> {
    pub valid: [bool; SQ_W],
    pub seqnum: [ProbeVal<u64>; SQ_W],
    pub num_dests: [usize; SQ_W],
    /// 0 = Phase-2 (replay/survivor), 1 = Phase-3 (free/squashed), -1 = none.
    pub phase: [i8; SQ_W],
    pub arch_reg: [[RegId; MAX_DEST_REGS]; SQ_W],
    pub allocated_new: [[bool; MAX_DEST_REGS]; SQ_W],
    pub new_phys_reg: [[PhysRegId; MAX_DEST_REGS]; SQ_W],
    pub replay_walk_done: bool,
    pub free_walk_done: bool,
    pub abort: bool,
}

impl<const SQ_W: usize> Default for RenameROBSquashWalkResp<SQ_W> {
    fn default() -> Self {
        Self {
            valid: [false; SQ_W],
            seqnum: [ProbeVal::new(0); SQ_W],
            num_dests: [0; SQ_W],
            phase: [-1; SQ_W],
            arch_reg: [[REG_ID_ZERO; MAX_DEST_REGS]; SQ_W],
            allocated_new: [[false; MAX_DEST_REGS]; SQ_W],
            new_phys_reg: [[PHYS_REG_ZERO; MAX_DEST_REGS]; SQ_W],
            replay_walk_done: false,
            free_walk_done: false,
            abort: false,
        }
    }
}

// ---- FUPool interface structs (fu_alloc_ifc.py, fu_complete_ifc.py, fu_pool_cl.py) ----

pub const FAULT_MISALIGNED_FETCH: u64 = 0x100; // non-zero sentinel (maps to mcause=0 at Commit)
pub const FAULT_BREAKPOINT: u64 = 3;
pub const FAULT_ECALL_U: u64 = 8;
pub const FAULT_ECALL_S: u64 = 9;
pub const FAULT_ECALL_M: u64 = 11;

pub const PRV_U: u8 = 0;
pub const PRV_S: u8 = 1;
pub const PRV_M: u8 = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
#[repr(u8)]
pub enum FUOpClass {
    #[default]
    NoOp = 0,
    IntAlu = 1,
    IntMult = 2,
    IntDiv = 3,
    FloatAdd = 4,
    FloatCmp = 5,
    FloatCvt = 6,
    FloatMisc = 7,
    FloatMult = 8,
    FloatMultAcc = 9,
    FloatDiv = 10,
    FloatSqrt = 11,
    CondBranch = 12,
    DirectBranch = 13,
    IprAccess = 14,
    SystemPrivRoute = 15,
    CsrOp = 16,
    SimdAdd = 17,
    MemRead = 18,
    MemWrite = 19,
    FloatMemRead = 20,
    FloatMemWrite = 21,
    VecMemRead = 22,
    VecMemWrite = 23,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct FUAllocResp {
    pub valid: bool,
    pub fu_idx: usize,
    pub no_capable: bool,
    pub busy: bool,
    pub op_latency: usize,
    pub actual_latency: usize,
    pub pipelined: bool,
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct FUPoolSquashReq {
    pub tid: usize,
    pub seqnum: ProbeVal<u64>,
    pub boundary_pos: i64,
    pub max_sn_pos: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct FUEarlyCompleteMsg {
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub seqnum: ProbeVal<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LSQExecLoadReq {
    pub lq_idx: usize,
    pub eff_addr: u64,
    pub tid: usize,
    pub squashed: bool,
    pub is_vec: bool,
    pub cluster_id: usize,
    pub iq_local_id: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LSQExecStoreReq {
    pub sq_idx: usize,
    pub eff_addr: u64,
    pub tid: usize,
    pub squashed: bool,
    pub cluster_id: usize,
    pub iq_local_id: usize,
}

pub const MAX_VEC_LSU_ELEMS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct VecLsuPayload {
    pub eff_addrs: [u64; MAX_VEC_LSU_ELEMS],
    pub store_data: [u64; MAX_VEC_LSU_ELEMS],
    pub count: usize,
    pub elem_size: u8,
    pub old_vd: u128,
    pub active_mask: u16,
}

pub const VEC_LSU_PAYLOAD_EMPTY: VecLsuPayload = VecLsuPayload {
    eff_addrs: [0; MAX_VEC_LSU_ELEMS],
    store_data: [0; MAX_VEC_LSU_ELEMS],
    count: 0,
    elem_size: 0,
    old_vd: 0,
    active_mask: 0,
};

impl Default for VecLsuPayload {
    fn default() -> Self {
        VEC_LSU_PAYLOAD_EMPTY
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct LSQExecVecLoadReq {
    pub lq_idx: usize,
    pub payload: VecLsuPayload,
    pub tid: usize,
    pub squashed: bool,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub base_vaddr: u64,
    pub stride: i64,
    pub idx_operand: u128,
    pub vma_mask: u16,
    pub old_vd: [u8; 16],
    pub priv_mode: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct LSQExecVecStoreReq {
    pub sq_idx: usize,
    pub payload: VecLsuPayload,
    pub tid: usize,
    pub squashed: bool,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub base_vaddr: u64,
    pub stride: i64,
    pub idx_operand: u128,
    pub vma_mask: u16,
    pub vec_value: [u8; 16],
    pub priv_mode: u8,
}

// ---- Decode / Fetch->Decode / Decode->Rename interface structs (decode_cl.py, fetch_decode_ifc.py, decode_rename_ifc.py) ----

pub const OPCLASS_NO_OP: u8 = 0;
pub const OPCLASS_INT_ALU: u8 = 1;
pub const OPCLASS_INT_MULT: u8 = 2;
pub const OPCLASS_INT_DIV: u8 = 3;
pub const OPCLASS_FLOAT_ADD: u8 = 4;
pub const OPCLASS_FLOAT_CMP: u8 = 5;
pub const OPCLASS_FLOAT_CVT: u8 = 6;
pub const OPCLASS_FLOAT_MULT: u8 = 7;
pub const OPCLASS_FLOAT_DIV: u8 = 8;
pub const OPCLASS_FLOAT_SQRT: u8 = 9;
pub const OPCLASS_FLOAT_MEM_READ: u8 = 10;
pub const OPCLASS_FLOAT_MEM_WRITE: u8 = 11;
pub const OPCLASS_MEM_READ: u8 = 12;
pub const OPCLASS_MEM_WRITE: u8 = 13;
pub const OPCLASS_COND_BRANCH: u8 = 14;
pub const OPCLASS_DIRECT_BRANCH: u8 = 15;
pub const OPCLASS_IPR_ACCESS: u8 = 16;
pub const OPCLASS_SIMD_ADD: u8 = 18;
pub const OPCLASS_VECTOR_CONFIG: u8 = 69;

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct DynInstFetchDecode {
    pub seqnum: ProbeVal<u64>,
    pub tid: usize,
    pub pc: u64,
    pub pred_pc: u64,
    pub bb_idx: Option<u8>,
    pub static_opcode: u32,
    pub op_class: u8,
    pub num_srcs: usize,
    pub num_dests: usize,
    pub flat_dest_reg: [RegId; MAX_DEST_REGS],
    pub flat_src_reg: [RegId; MAX_SRC_REGS],
    pub is_nop: bool,
    pub serialize_after: bool,
    pub is_load: bool,
    pub is_store: bool,
    pub is_atomic: bool,
    pub is_sc: bool,
    pub force_virt: bool,
    pub load_execute: bool,
    pub can_issue: bool,
    pub pred_taken: bool,
    pub is_branch: bool,
    pub ftq_is_branch: bool,
    pub is_call: bool,
    pub is_return: bool,
    pub is_uncond: bool,
    pub branch_type: BranchType,
    pub fault: u64,
    pub fault_addr: u64,
    pub fault_addr2: u64,
    pub fault_inst: u64,
    pub fetch_tick: u64,
    pub inst_size: u8,
    pub from_trace: bool,
    /// ICache line reference for the window this instruction was
    /// fetched from (ICache spec 4.8b); empty when the data
    /// response had no live installation.
    pub line_ref: ICacheLineRef,
    pub trace_ctx: TraceCtx,
}

pub const DYN_INST_FD_EMPTY: DynInstFetchDecode = DynInstFetchDecode {
    seqnum: ProbeVal::new(0),
    tid: 0,
    pc: 0,
    pred_pc: 0,
    bb_idx: None,
    static_opcode: 0,
    op_class: OPCLASS_NO_OP,
    num_srcs: 0,
    num_dests: 0,
    flat_dest_reg: [REG_ID_ZERO; MAX_DEST_REGS],
    flat_src_reg: [REG_ID_ZERO; MAX_SRC_REGS],
    is_nop: false,
    serialize_after: false,
    is_load: false,
    is_store: false,
    is_atomic: false,
    is_sc: false,
    force_virt: false,
    load_execute: false,
    can_issue: false,
    pred_taken: false,
    is_branch: false,
    ftq_is_branch: false,
    is_call: false,
    is_return: false,
    is_uncond: false,
    branch_type: BranchType::NoBranch,
    fault: 0,
    fault_addr: 0,
    fault_addr2: 0,
    fault_inst: 0,
    fetch_tick: 0,
    inst_size: 4,
    from_trace: false,
    line_ref: ICACHE_LINE_REF_EMPTY,
    trace_ctx: TRACE_CTX_EMPTY,
};

impl Default for DynInstFetchDecode {
    fn default() -> Self {
        DYN_INST_FD_EMPTY
    }
}

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct FetchToDecodeReq<const W: usize = MAX_WIDTH, const NT: usize = 1> {
    pub valid: [bool; W],
    pub insts: [DynInstFetchDecode; W],
    pub size: usize,
    pub tid_not_empty: [bool; NT],
}

impl<const W: usize, const NT: usize> Default for FetchToDecodeReq<W, NT> {
    fn default() -> Self {
        Self {
            valid: [false; W],
            insts: [DYN_INST_FD_EMPTY; W],
            size: 0,
            tid_not_empty: [false; NT],
        }
    }
}

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct DynInstDecodeRename {
    pub seqnum: ProbeVal<u64>,
    pub tid: usize,
    pub pc: u64,
    pub pred_pc: u64,
    pub is_macroop: bool,
    pub bb_idx: Option<u8>,
    pub static_opcode: u32,
    pub op_class: u8,
    pub num_srcs: usize,
    pub num_dests: usize,
    pub flat_dest_reg: [RegId; MAX_DEST_REGS],
    pub flat_src_reg: [RegId; MAX_SRC_REGS],
    pub is_load: bool,
    pub is_store: bool,
    pub is_atomic: bool,
    pub force_virt: bool,
    pub load_execute: bool,
    pub serialize_before: bool,
    pub serialize_after: bool,
    pub is_barrier: bool,
    pub is_sc: bool,
    pub is_nop: bool,
    pub can_issue: bool,
    pub pred_taken: bool,
    pub is_branch: bool,
    pub is_call: bool,
    pub is_return: bool,
    pub is_uncond: bool,
    pub branch_type: BranchType,
    pub branch_confidence_high: bool,
    pub alloc_no: i64,
    pub fault: u64,
    pub fault_addr: u64,
    pub fault_addr2: u64,
    pub fault_inst: u64,
    pub fetch_tick: u64,
    pub inst_size: u8,
    pub uop_idx: u8,
    pub is_last_uop: bool,
    pub vec_uop: VecLsqUop,
    pub vec_uop_count: u8,
    pub from_trace: bool,
    /// Carried from Fetch for trace capture (ICache spec 4.8b).
    pub line_ref: ICacheLineRef,
    pub trace_ctx: TraceCtx,
}

pub const DYN_INST_DR_EMPTY: DynInstDecodeRename = DynInstDecodeRename {
    uop_idx: 0,
    is_last_uop: true,
    vec_uop: VEC_LSQ_UOP_EMPTY,
    vec_uop_count: 1,
    seqnum: ProbeVal::new(0),
    tid: 0,
    pc: 0,
    pred_pc: 0,
    is_macroop: false,
    bb_idx: None,
    static_opcode: 0,
    op_class: OPCLASS_NO_OP,
    num_srcs: 0,
    num_dests: 0,
    flat_dest_reg: [REG_ID_ZERO; MAX_DEST_REGS],
    flat_src_reg: [REG_ID_ZERO; MAX_SRC_REGS],
    is_load: false,
    is_store: false,
    is_atomic: false,
    force_virt: false,
    load_execute: false,
    serialize_before: false,
    serialize_after: false,
    is_barrier: false,
    is_sc: false,
    is_nop: false,
    can_issue: false,
    pred_taken: false,
    is_branch: false,
    is_call: false,
    is_return: false,
    is_uncond: false,
    branch_type: BranchType::NoBranch,
    branch_confidence_high: false,
    alloc_no: 0,
    fault: 0,
    fault_addr: 0,
    fault_addr2: 0,
    fault_inst: 0,
    fetch_tick: 0,
    inst_size: 4,
    from_trace: false,
    line_ref: ICACHE_LINE_REF_EMPTY,
    trace_ctx: TRACE_CTX_EMPTY,
};

impl Default for DynInstDecodeRename {
    fn default() -> Self {
        DYN_INST_DR_EMPTY
    }
}

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct DecodeToRenameReq<const W: usize = MAX_WIDTH> {
    pub valid: [bool; W],
    pub insts: [DynInstDecodeRename; W],
    pub size: usize,
}

impl<const W: usize> Default for DecodeToRenameReq<W> {
    fn default() -> Self {
        Self {
            valid: [false; W],
            insts: [DYN_INST_DR_EMPTY; W],
            size: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct DecodeSquashToFetchReq {
    pub valid: bool,
    pub next_pc: u64,
    pub seqnum: ProbeVal<u64>,
    pub tid: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DecodeBPUCorrectionReq {
    pub squash: bool,
    pub branch_mispredict: bool,
    pub branch_taken: bool,
    pub tid: usize,
    pub bb_idx: Option<u8>,
    pub next_pc: u64,
    pub pc: u64,
    pub branch_type: BranchType,
    pub is_uncond: bool,
    pub inst_size: u8, // 1 = 32-bit, 0 = 16-bit RVC
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DecodeDrainSelReq {
    pub tid_sel: usize,
    pub tid_sel_valid: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DecodeRenamePopReq {
    pub tid: usize,
    pub count: usize,
}

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct DecodeRenamePopResp<const W: usize = MAX_WIDTH> {
    pub insts: [DynInstDecodeRename; W],
    pub count: usize,
}

impl<const W: usize> Default for DecodeRenamePopResp<W> {
    fn default() -> Self {
        Self {
            insts: [DYN_INST_DR_EMPTY; W],
            count: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct DecodeBackwardCtrl<const NT: usize = 1> {
    pub rename_block: [bool; NT],
    pub rename_unblock: [bool; NT],
    pub commit_squash: [bool; NT],
}

impl<const NT: usize> Default for DecodeBackwardCtrl<NT> {
    fn default() -> Self {
        Self {
            rename_block: [false; NT],
            rename_unblock: [false; NT],
            commit_squash: [false; NT],
        }
    }
}

// ---- Rename <-> Commit FIP / BackwardCtrl interface structs (rename_commit_fip_ifc.py, rename_cl.py) ----

pub const FIP_WRITE_WIDTH: usize = SQUASH_WIDTH * MAX_DEST_REGS; // 16

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RenameCommitFIPWriteReq {
    pub valid: [bool; FIP_WRITE_WIDTH],
    pub phys_reg: [PhysRegId; FIP_WRITE_WIDTH],
    pub tid: usize,
}

pub const RENAME_CMT_FIP_WRITE_EMPTY: RenameCommitFIPWriteReq = RenameCommitFIPWriteReq {
    valid: [false; FIP_WRITE_WIDTH],
    phys_reg: [PHYS_REG_ZERO; FIP_WRITE_WIDTH],
    tid: 0,
};

impl Default for RenameCommitFIPWriteReq {
    fn default() -> Self {
        RENAME_CMT_FIP_WRITE_EMPTY
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RenameCommitFIPWriteResp {
    pub fip_full: bool,
}

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct RenameBackwardCtrl<const NT: usize = 1> {
    pub rename_squash: [bool; NT],
    pub trap_squash: [bool; NT],
    pub squash_seqnum: [ProbeVal<u64>; NT],
    pub squash_pos: [i64; NT],
    pub squash_instr_rob_idx: [i32; NT],
    pub squash_boundary_prev: [bool; NT],
    pub rob_alloc_ptr: [usize; NT],
    pub rob_gen: [u8; NT],
    pub iew_block: [bool; NT],
    pub iew_unblock: [bool; NT],
    pub rob_squashing: [bool; NT],
    pub free_rob_entries: [usize; NT],
    pub free_iq_entries: [usize; NT],
    pub free_lq_entries: [usize; NT],
    pub free_sq_entries: [usize; NT],
    pub free_disp_entries: [u8; NT],
    pub rob_empty: [bool; NT],
}

impl<const NT: usize> Default for RenameBackwardCtrl<NT> {
    fn default() -> Self {
        Self {
            rename_squash: [false; NT],
            trap_squash: [false; NT],
            squash_seqnum: [ProbeVal::new(0); NT],
            squash_pos: [0; NT],
            squash_instr_rob_idx: [-1; NT],
            squash_boundary_prev: [false; NT],
            rob_alloc_ptr: [0; NT],
            rob_gen: [0; NT],
            iew_block: [false; NT],
            iew_unblock: [false; NT],
            rob_squashing: [false; NT],
            free_rob_entries: [192; NT],
            free_iq_entries: [64; NT],
            free_lq_entries: [32; NT],
            free_sq_entries: [32; NT],
            free_disp_entries: [16; NT],
            rob_empty: [true; NT],
        }
    }
}

// ---- MMU interface structs (mmu_ifc.py, MMU_Block_Spec.md §1) ----

pub const MMU_CMD_LD: u8 = 0;
pub const MMU_CMD_ST: u8 = 1;
pub const MMU_CMD_ATOM_W: u8 = 2;
pub const MMU_CMD_CBO_M: u8 = 3;
pub const MMU_CMD_LD_X: u8 = 4;

pub const MMU_FENCE_SFENCE_VMA: u8 = 0;
pub const MMU_FENCE_HFENCE_VVMA: u8 = 1;
pub const MMU_FENCE_HFENCE_GVMA: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct TranslateReq {
    pub tag: usize,
    pub vaddr: u64,
    pub tid: usize,
    pub cmd: u8,
    pub epoch: u64,
    pub tlb_hint: u64,
    pub force_virt: bool,
    pub size: u8,
    pub cur_priv: u8,
    pub mprv: bool,
    pub mpp: u8,
    pub sum: bool,
    pub mxr: bool,
    pub vs_sum: bool,
    pub vs_mxr: bool,
    pub spvp: bool,
    pub mpv: bool,
    pub v: bool,
    pub satp: u64,
    pub vsatp: u64,
    pub hgatp: u64,
    pub hade_m: bool,
    pub hade_h: bool,
    pub menvcfg_pbmt: bool,
    pub henvcfg_pbmt: bool,
}

pub const TRANSLATE_REQ_EMPTY: TranslateReq = TranslateReq {
    tag: 0,
    vaddr: 0,
    tid: 0,
    cmd: MMU_CMD_LD,
    epoch: 0,
    tlb_hint: 0,
    force_virt: false,
    size: 8,
    cur_priv: 1,
    mprv: false,
    mpp: 0,
    sum: false,
    mxr: false,
    vs_sum: false,
    vs_mxr: false,
    spvp: false,
    mpv: false,
    v: false,
    satp: 0,
    vsatp: 0,
    hgatp: 0,
    hade_m: false,
    hade_h: false,
    // Testbench default: PBMTE set, so a harness that does
    // not name the gate keeps Svpbmt leaf values standing.
    // Composed producers overwrite both fields from CSR
    // state (reset clear) on every presentation.
    menvcfg_pbmt: true,
    henvcfg_pbmt: true,
};

impl Default for TranslateReq {
    fn default() -> Self {
        TRANSLATE_REQ_EMPTY
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct TranslateResult {
    pub tag: usize,
    pub paddr: u64,
    pub fault: FaultInfo,
    pub l1_hit: bool,
    pub l1_data: u64,
    pub memory_type: u8,
    pub epoch: u64,
    pub tlb_hint: u64,
}

pub const TRANSLATE_RESULT_EMPTY: TranslateResult = TranslateResult {
    tag: 0,
    paddr: 0,
    fault: FAULT_NONE,
    l1_hit: false,
    l1_data: 0,
    memory_type: MEM_TYPE_CACHEABLE,
    epoch: 0,
    tlb_hint: 0,
};

impl Default for TranslateResult {
    fn default() -> Self {
        TRANSLATE_RESULT_EMPTY
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MMUPL2Req {
    pub space: u8,
    pub paddr: u64,
    pub size: u8,
    pub id: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MMUPL2Resp {
    pub id: usize,
    pub data: u64,
    pub fault: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MMUADWrite {
    pub space: u8,
    pub paddr: u64,
    pub expected_pte: u64,
    pub new_pte: u64,
    pub id: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MMUADResp {
    pub id: usize,
    pub success: bool,
    pub fault: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MMUFenceScope {
    pub addr: Option<u64>,
    pub asid: Option<u16>,
    pub vmid: Option<u16>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MMUFence {
    pub form: u8,
    pub scope: MMUFenceScope,
}

// ---- Fetch / PerThreadFetch interface structs (fetch_cl.py, per_thread_fetch_cl.py, per_thread_fetch_ifc.py) ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct FetchResteerReq {
    pub tid: usize,
    pub next_pc: u64,
    pub bb_idx: Option<usize>,
    pub replay: bool,
    pub clear_key: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct FetchTargetStamp {
    pub valid: bool,
    pub start_pc: u64,
    pub end_pc: u64,
    pub bb_idx: Option<u8>,
    pub window_base: u64,
    pub slots_valid: u16,
    pub pred_target: u64,
    pub pred_target_valid: bool,
    pub is_branch: bool,
    pub term_kind: TermKind,
    pub term_slot: Option<u8>,
}

pub const FETCH_TARGET_STAMP_EMPTY: FetchTargetStamp = FetchTargetStamp {
    valid: false,
    start_pc: 0,
    end_pc: 0,
    bb_idx: None,
    window_base: 0,
    slots_valid: 0,
    pred_target: 0,
    pred_target_valid: false,
    is_branch: false,
    term_kind: TermKind::NoTerminal,
    term_slot: None,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct FetchCommitInfo {
    pub squash: bool,
    pub pc: u64,
    pub interrupt_pending: bool,
    pub clear_interrupt: bool,
    pub trap_pending: bool,
    pub icache_flush: bool,
    pub icache_fence: Option<MMUFence>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct FetchBackwardCtrl<const NT: usize = 1> {
    pub commit_info: [FetchCommitInfo; NT],
}

impl<const NT: usize> Default for FetchBackwardCtrl<NT> {
    fn default() -> Self {
        Self {
            commit_info: [FetchCommitInfo {
                squash: false,
                pc: 0,
                interrupt_pending: false,
                clear_interrupt: false,
                trap_pending: false,
                icache_flush: false,
                icache_fence: None,
            }; NT],
        }
    }
}

// ---- LQCore / SQStore shared structs (lsq_types.py, lq_core_cl.py) ----

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct SplitRecord {
    pub valid: bool,
    pub frag0_valid: bool,
    pub frag1_valid: bool,
    pub frag0_fault: FaultInfo,
    pub frag1_fault: FaultInfo,
    pub frag0_paddr: u64,
    pub frag1_paddr: u64,
    pub frag0_size: u8,
    pub frag1_size: u8,
    pub frag0_vaddr: u64,
    pub frag1_vaddr: u64,
    pub frag0_done: bool,
    pub frag1_done: bool,
}

pub const SPLIT_RECORD_EMPTY: SplitRecord = SplitRecord {
    valid: false,
    frag0_valid: false,
    frag1_valid: false,
    frag0_fault: FAULT_NONE,
    frag1_fault: FAULT_NONE,
    frag0_paddr: 0,
    frag1_paddr: 0,
    frag0_size: 0,
    frag1_size: 0,
    frag0_vaddr: 0,
    frag1_vaddr: 0,
    frag0_done: false,
    frag1_done: false,
};

pub const LQ_FSM_IDLE: u8 = 0;
pub const LQ_FSM_TRANSLATED: u8 = 1;
pub const LQ_FSM_ISSUED: u8 = 2;
pub const LQ_FSM_STALLED: u8 = 3;
pub const LQ_FSM_COMPLETED: u8 = 4;
pub const LQ_FSM_FAULTED: u8 = 5;

pub const FWD_NONE: u8 = 0;
pub const FWD_FULL: u8 = 1;
pub const FWD_PARTIAL: u8 = 2;
pub const FWD_WAIT_DATA: u8 = 3;

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct LQCoreInsertReq {
    pub lq_idx: usize,
    pub seqnum: ProbeVal<u64>,
    pub rob_idx: usize,
    pub alloc_no: i64,
    pub sre_id: Option<usize>,
    pub size: u8,
    pub is_signed: bool,
    pub sq_head: usize,
    pub pc: u64,
    pub strictly_ordered: bool,
    pub tid: usize,
    pub vaddr: u64,
    pub is_lr: bool,
    pub is_atomic: bool,
    pub is_acquire: bool,
    pub sq_idx: Option<usize>,
    pub is_data_prefetch: bool,
    pub dest_phys_reg: usize,
    pub dest_valid: bool,
    pub predicted_producer_sq_idx: Option<usize>,
    pub predicted_producer_seq: u64,
    pub force_virt: bool,
    pub sq_snap: i64,
}

pub const LQ_CORE_INSERT_EMPTY: LQCoreInsertReq = LQCoreInsertReq {
    lq_idx: 0,
    seqnum: ProbeVal::new(0),
    rob_idx: 0,
    alloc_no: 0,
    sre_id: None,
    size: 8,
    is_signed: false,
    sq_head: 0,
    pc: 0,
    strictly_ordered: false,
    tid: 0,
    vaddr: 0,
    is_lr: false,
    is_atomic: false,
    is_acquire: false,
    sq_idx: None,
    is_data_prefetch: false,
    dest_phys_reg: 0,
    dest_valid: false,
    predicted_producer_sq_idx: None,
    predicted_producer_seq: 0,
    force_virt: false,
    sq_snap: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct LQSetPhysAddrReq {
    pub idx: usize,
    pub paddr: u64,
    pub fault: FaultInfo,
    pub is_frag1: bool,
    pub l1_hit: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct LQSetExecFieldsReq {
    pub idx: usize,
    pub vaddr: u64,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub split: SplitRecord,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LQViolationCheckReq {
    pub tid: usize,
    pub store_pa: u64,
    pub store_size: u8,
    pub store_sq_alloc: i64,
    pub store_seq: u64,
    pub store_pc: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LQForwardQueryReq {
    pub tid: usize,
    pub paddr: u64,
    pub size: u8,
    pub sq_snap: i64,
    pub lq_idx: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LQForwardQueryResp {
    pub status: u8, // FWD_NONE / FWD_FULL / FWD_PARTIAL / FWD_WAIT_DATA
    pub data: u64,
    pub stalling_store_seq: u64,
    pub waiting_sq_idx: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LQCommitLoadsReq {
    pub tid: usize,
    pub up_to_alloc_no: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LQSnoopInvReq {
    pub addr: u64,
    pub is_resp: bool,
}

// ---- SQStore interface structs (sq_store_cl.py, LSQ_Block_Spec.md §§2.2, 2.4, 3.4, 3.5) ----

pub const AMO_OP_ADD: u8 = 0;
pub const AMO_OP_SWAP: u8 = 1;
pub const AMO_OP_XOR: u8 = 2;
pub const AMO_OP_OR: u8 = 3;
pub const AMO_OP_AND: u8 = 4;
pub const AMO_OP_MIN: u8 = 5;
pub const AMO_OP_MAX: u8 = 6;
pub const AMO_OP_MINU: u8 = 7;
pub const AMO_OP_MAXU: u8 = 8;

pub const SQ_FSM_IDLE: u8 = 0;
pub const SQ_FSM_WAITING_DATA: u8 = 1;
pub const SQ_FSM_EXECUTED: u8 = 2;
pub const SQ_FSM_ISSUED: u8 = 3;
pub const SQ_FSM_COMPLETED: u8 = 4;
pub const SQ_FSM_FAULTED: u8 = 5;

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct SQCoreInsertReq {
    pub sq_idx: usize,
    pub seqnum: ProbeVal<u64>,
    pub rob_idx: usize,
    pub alloc_no: i64,
    pub size: u8,
    pub is_atomic: bool,
    pub is_sc: bool,
    pub is_release: bool,
    pub cache_maintenance: bool,
    pub cbo_type: u8,
    pub tid: usize,
    pub vaddr: u64,
    pub pc: u64,
    pub is_data_prefetch: bool,
    pub ssid: usize,
    pub dest_phys_reg: usize,
    pub dest_valid: bool,
    pub amo_op: u8,
    pub is_fence_store: bool,
    pub barrier: bool,
    pub force_virt: bool,
}

pub const SQ_CORE_INSERT_EMPTY: SQCoreInsertReq = SQCoreInsertReq {
    sq_idx: 0,
    seqnum: ProbeVal::new(0),
    rob_idx: 0,
    alloc_no: 0,
    size: 8,
    is_atomic: false,
    is_sc: false,
    is_release: false,
    cache_maintenance: false,
    cbo_type: CBO_NONE,
    tid: 0,
    vaddr: 0,
    pc: 0,
    is_data_prefetch: false,
    ssid: 0,
    dest_phys_reg: 0,
    dest_valid: false,
    amo_op: AMO_OP_ADD,
    is_fence_store: false,
    barrier: false,
    force_virt: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct SQSetExecFieldsReq {
    pub idx: usize,
    pub vaddr: u64,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub split: SplitRecord,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SQSetStoreDataReq {
    pub idx: usize,
    pub data: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct SQSetPhysAddrReq {
    pub idx: usize,
    pub paddr: u64,
    pub fault: FaultInfo,
    pub is_frag1: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SQCommitStoresReq {
    pub tid: usize,
    pub up_to_alloc_no: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SQStoreCompleteReq {
    pub tid: usize,
    pub idx: usize,
    pub fault: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SQClearReservationReq {
    pub tid: usize,
    pub addr: u64,
    pub unconditional: bool,
}

// ---- LSQParent interface structs (lsq_parent_cl.py) ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LSQSquashReq {
    pub tid: usize,
    pub boundary_alloc_no: i64,
}

// ---- BPredUnitV2 interface structs (bpu_predict_ifc_v2.py, bpu_squash_ifc.py, bpu_update_ifc.py) ----

pub const SQUASH_TYPE_BULK: u8 = 0;
pub const SQUASH_TYPE_CORRECTIVE: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct BPUPredictFTReq {
    pub valid: bool,
    pub tid: usize,
    pub start_pc: u64,
    pub window_base: u64,
    pub suppress_start: bool,
}

pub const BPU_PREDICT_FT_REQ_EMPTY: BPUPredictFTReq = BPUPredictFTReq {
    valid: false,
    tid: 0,
    start_pc: 0,
    window_base: 0,
    suppress_start: false,
};

impl Default for BPUPredictFTReq {
    fn default() -> Self {
        BPU_PREDICT_FT_REQ_EMPTY
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct BPUPredictFTResp {
    // Owner of the response on the registered Ratchet transport.
    pub tid: usize,
    pub valid: bool,
    pub hist_full: bool,
    pub bb_idx: usize,
    pub taken_mask: u16,
    pub terminal_idx: i8, // Absolute terminal slot, -1 = none
    pub slots_valid: u16,
    pub pred_target: u64,
    pub pred_target_valid: bool,
}

pub const BPU_PREDICT_FT_RESP_EMPTY: BPUPredictFTResp = BPUPredictFTResp {
    tid: 0,
    valid: false,
    hist_full: false,
    bb_idx: 0,
    taken_mask: 0,
    terminal_idx: -1,
    slots_valid: 0,
    pred_target: 0,
    pred_target_valid: false,
};

impl Default for BPUPredictFTResp {
    fn default() -> Self {
        BPU_PREDICT_FT_RESP_EMPTY
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct BPUSquashReq {
    pub valid: bool,
    pub squash_type: u8, // 0=bulk, 1=corrective
    pub bb_idx: usize,
    pub tid: usize,
    pub pc: u64,
    pub target: u64,
    pub taken: bool,
    pub br_type: BranchType,
    pub is_uncond: bool,
    pub inst_size: u8, // 1=32-bit, 0=16-bit
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct BPUSquashResp {
    pub valid: bool,
    pub bb_idx: Option<usize>,
}

impl Default for BPUSquashResp {
    fn default() -> Self {
        Self {
            valid: false,
            bb_idx: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct BPUUpdateReq {
    pub valid: bool,
    pub bb_idx: Option<usize>,
    pub tid: usize,
}

// ---- BACV2 interface structs (bac_ctrl_ifc.py, bac_v2_cl.py) ----

pub const BAC_STATUS_IDLE: u8 = 0;
pub const BAC_STATUS_RUNNING: u8 = 1;
pub const BAC_STATUS_SQUASHING: u8 = 2;
pub const BAC_STATUS_FTQ_FULL: u8 = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct BranchTrainWork {
    pub counter: bool,
    pub install: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct BranchResolve {
    pub tid: usize,
    pub rob_idx: usize,
    pub alloc_no: i64,
    pub bb_idx: usize,
    pub pc: u64,
    pub inst_size: u8,
    pub taken: bool,
    pub target: u64,
    pub branch_type: BranchType,
    pub is_uncond: bool,
    pub mispredict: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct BACCommitInfo {
    pub squash: bool,
    pub pc: u64,
    pub mispredict: bool,
    pub misp_pc: u64,
    pub branch_taken: bool,
    pub misp_branch_type: BranchType,
    pub misp_is_uncond: bool,
    pub misp_inst_size_bytes: u8, // raw bytes (2 or 4), converted to 0/1 enum at BAC
    pub bb_idx: Option<usize>,
    pub commit_bb_idx: Option<usize>,
    pub serialize_after_squash: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct BACBackwardCtrlBus<const NT: usize = 1> {
    pub train_presentation: [Option<BranchResolve>; crate::cl::params::ISSUE_WIDTH_BRANCH],
    pub train_companion: [Option<BranchResolve>; NT],
    pub squash_alloc_no: [Option<i64>; NT],
    pub commit: [BACCommitInfo; NT],
    pub dec_bpu_squash: bool,
    pub dec_bpu_tid: usize,
    pub dec_bpu_next_pc: u64,
    pub dec_bpu_branch_mispredict: bool,
    pub dec_bpu_branch_taken: bool,
    pub dec_bpu_bb_idx: Option<usize>,
    pub dec_bpu_inst_size: u8, // 1=32-bit, 0=16-bit
    pub dec_bpu_pc: u64,
    pub dec_bpu_branch_type: BranchType,
    pub dec_bpu_is_uncond: bool,
}

impl<const NT: usize> Default for BACBackwardCtrlBus<NT> {
    fn default() -> Self {
        Self {
            train_presentation: [None; crate::cl::params::ISSUE_WIDTH_BRANCH],
            train_companion: [None; NT],
            squash_alloc_no: [None; NT],
            commit: [BACCommitInfo {
                squash: false,
                pc: 0,
                mispredict: false,
                misp_pc: 0,
                branch_taken: false,
                misp_branch_type: BranchType::NoBranch,
                misp_is_uncond: false,
                misp_inst_size_bytes: 4,
                bb_idx: None,
                commit_bb_idx: None,
                serialize_after_squash: false,
            }; NT],
            dec_bpu_squash: false,
            dec_bpu_tid: 0,
            dec_bpu_next_pc: 0,
            dec_bpu_branch_mispredict: false,
            dec_bpu_branch_taken: false,
            dec_bpu_bb_idx: None,
            dec_bpu_inst_size: 1,
            dec_bpu_pc: 0,
            dec_bpu_branch_type: BranchType::NoBranch,
            dec_bpu_is_uncond: false,
        }
    }
}

// ---- FrontendV2 interface struct (frontend_cl.py) ----

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct FrontendBackwardCtrl<const NT: usize = 1> {
    pub fetch: FetchBackwardCtrl<NT>,
    pub decode: DecodeBackwardCtrl<NT>,
    pub bac: BACBackwardCtrlBus<NT>,
}

impl<const NT: usize> Default for FrontendBackwardCtrl<NT> {
    fn default() -> Self {
        Self {
            fetch: FetchBackwardCtrl::default(),
            decode: DecodeBackwardCtrl::default(),
            bac: BACBackwardCtrlBus::default(),
        }
    }
}

// ---- CommitCL & IEW -> Commit interface structs (commit_cl.py, iew_commit_ifc.py) ----

pub const COMMIT_STATUS_RUNNING: u8 = 0;
pub const COMMIT_STATUS_ROB_SQUASHING: u8 = 1;
pub const COMMIT_STATUS_TRAP_PENDING: u8 = 2;
pub const COMMIT_STATUS_SQUASH_AFTER_PENDING: u8 = 3;

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct IEWCommitBranchSquash {
    pub valid: bool,
    pub seqnum: ProbeVal<u64>,
    pub tid: usize,
    pub next_pc: u64,
    pub branch_taken: bool,
    pub rob_idx: usize,
    pub rob_gen: u8,
    pub sre_id: i8,
}

pub const IEW_CMT_BRANCH_SQ_EMPTY: IEWCommitBranchSquash = IEWCommitBranchSquash {
    valid: false,
    seqnum: ProbeVal::new(0),
    tid: 0,
    next_pc: 0,
    branch_taken: false,
    rob_idx: 0,
    rob_gen: 0,
    sre_id: -1,
};

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct IEWCommitLsqSquash {
    pub valid: bool,
    pub seqnum: ProbeVal<u64>,
    pub tid: usize,
    pub next_pc: u64,
    pub rob_idx: usize,
    pub rob_gen: u8,
    pub sre_id: i8,
    /// Squash-boundary form, set by kind at the Parent: true
    /// for RAW nuke / breaker (boundary is the predecessor,
    /// anchor squashed inclusive); false for RAR `flushAfter`
    /// (exclusive, anchor load preserved).
    pub boundary_prev: bool,
}

pub const IEW_CMT_LSQ_SQ_EMPTY: IEWCommitLsqSquash = IEWCommitLsqSquash {
    valid: false,
    seqnum: ProbeVal::new(0),
    tid: 0,
    next_pc: 0,
    rob_idx: 0,
    rob_gen: 0,
    sre_id: -1,
    boundary_prev: true,
};

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct IEWToCommitReq<const NT: usize = 1> {
    pub branch_resolves: [Option<WBResolveEvent>; crate::cl::params::ISSUE_WIDTH_BRANCH],
    pub ic_squash_branch: [IEWCommitBranchSquash; NT],
    pub ic_squash_lsq: [IEWCommitLsqSquash; NT],
}

impl<const NT: usize> Default for IEWToCommitReq<NT> {
    fn default() -> Self {
        Self {
            branch_resolves: [None; crate::cl::params::ISSUE_WIDTH_BRANCH],
            ic_squash_branch: [IEW_CMT_BRANCH_SQ_EMPTY; NT],
            ic_squash_lsq: [IEW_CMT_LSQ_SQ_EMPTY; NT],
        }
    }
}

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct CommitOutputBus<const NT: usize = 1> {
    pub train_presentation: [Option<BranchResolve>; crate::cl::params::ISSUE_WIDTH_BRANCH],
    pub train_companion: [Option<BranchResolve>; NT],
    pub bac_commit: [BACCommitInfo; NT],
    pub fetch_squash: [bool; NT],
    pub fetch_interrupt_pending: [bool; NT],
    pub fetch_trap_pending: [bool; NT],
    pub fetch_icache_flush: [bool; NT],
    pub fetch_icache_fence: [Option<MMUFence>; NT],
    pub decode_squash: [bool; NT],
    pub rename_squash: [bool; NT],
    pub trap_squash: [bool; NT],
    pub squash_seqnum: [ProbeVal<u64>; NT],
    pub squash_alloc_no: [i64; NT],
    pub squash_tail_pos: [i64; NT],
    pub squash_instr_rob_idx: [i32; NT],
    pub squash_boundary_prev: [bool; NT],
    pub rob_alloc_ptr: [usize; NT],
    pub rob_gen: [u8; NT],
    pub rob_squashing: [bool; NT],
    pub free_rob_entries: [usize; NT],
    pub rob_empty: [bool; NT],
    pub commit_pc: [u64; NT],
    pub last_committed_seqnum: [ProbeVal<u64>; NT],
}

impl<const NT: usize> Default for CommitOutputBus<NT> {
    fn default() -> Self {
        Self {
            train_presentation: [None; crate::cl::params::ISSUE_WIDTH_BRANCH],
            train_companion: [None; NT],
            bac_commit: [BACCommitInfo {
                squash: false,
                pc: 0,
                mispredict: false,
                misp_pc: 0,
                branch_taken: false,
                misp_branch_type: BranchType::NoBranch,
                misp_is_uncond: false,
                misp_inst_size_bytes: 4,
                bb_idx: None,
                commit_bb_idx: None,
                serialize_after_squash: false,
            }; NT],
            fetch_squash: [false; NT],
            fetch_interrupt_pending: [false; NT],
            fetch_trap_pending: [false; NT],
            fetch_icache_flush: [false; NT],
            fetch_icache_fence: [None; NT],
            decode_squash: [false; NT],
            rename_squash: [false; NT],
            trap_squash: [false; NT],
            squash_seqnum: [ProbeVal::new(0); NT],
            squash_alloc_no: [0; NT],
            squash_tail_pos: [-1; NT],
            squash_instr_rob_idx: [-1; NT],
            squash_boundary_prev: [false; NT],
            rob_alloc_ptr: [0; NT],
            rob_gen: [0; NT],
            rob_squashing: [false; NT],
            free_rob_entries: [0; NT],
            rob_empty: [true; NT],
            commit_pc: [0; NT],
            last_committed_seqnum: [ProbeVal::new(0); NT],
        }
    }
}

// ---- IEW interface structs (iew_cl.py) ----

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct IEWSquashReq {
    pub tid: usize,
    pub squash: bool,
    pub seqnum: ProbeVal<u64>,
    pub boundary_pos: i64,
    pub tail_pos: i64,
    pub rob_squashing: bool,
}

/// LSQ backward-control contribution (Parent §3.4):
/// rename free LQ/SQ entry counts and the IEW
/// stores-to-writeback predicate. The default free
/// counts preserve rename behaviour before the first
/// LSQ contribution lands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct LsqBackwardContrib<const NT: usize = 1> {
    pub free_lq_entries: [usize; NT],
    pub free_sq_entries: [usize; NT],
    pub iew_has_stores_to_wb: [bool; NT],
}

impl<const NT: usize> Default for LsqBackwardContrib<NT> {
    fn default() -> Self {
        Self {
            free_lq_entries: [32; NT],
            free_sq_entries: [32; NT],
            iew_has_stores_to_wb: [false; NT],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct IEWBackwardContrib<const NT: usize = 1> {
    pub dispatch: DispatchBackwardContrib<NT>,
    pub iq: IQBackwardContrib<NT>,
    pub lsq: LsqBackwardContrib<NT>,
}

impl<const NT: usize> Default for IEWBackwardContrib<NT> {
    fn default() -> Self {
        Self {
            dispatch: DispatchBackwardContrib::default(),
            iq: IQBackwardContrib::default(),
            lsq: LsqBackwardContrib::default(),
        }
    }
}

// ---- O3Control & O3Core interface structs (o3_control_cl.py, o3_core_cl.py) ----

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct O3ControlBackwardCtrl<const NT: usize = 1> {
    pub rename: RenameBackwardCtrl<NT>,
    pub fetch: FetchBackwardCtrl<NT>,
    pub decode: DecodeBackwardCtrl<NT>,
    pub bac: BACBackwardCtrlBus<NT>,
    pub iew_squash: [IEWSquashReq; NT],
}

impl<const NT: usize> Default for O3ControlBackwardCtrl<NT> {
    fn default() -> Self {
        Self {
            rename: RenameBackwardCtrl::default(),
            fetch: FetchBackwardCtrl::default(),
            decode: DecodeBackwardCtrl::default(),
            bac: BACBackwardCtrlBus::default(),
            iew_squash: [IEWSquashReq {
                tid: 0,
                squash: false,
                seqnum: ProbeVal::new(0),
                boundary_pos: -1,
                tail_pos: -1,
                rob_squashing: false,
            }; NT],
        }
    }
}

// ---- Phase 0A: Two-taken BAC, decoded traces & wide delivery contracts ----
// Port directions and reset values follow Frontend §§2–4, BACv2 §§6.2a–b,
// BPredUnitv2 §§4.6a/6.6a–b, FTQ §§3.1a/3.3a, ICache §4.8b, TraceCache §§2–5,
// Decode §§1–4, Rename §§1–4, and Dispatch §§1–2.

/// Bounded FT allocation token (FTQ §3.1a).
/// Port direction: FTQ -> BACv2, BPredUnitv2, Fetch, TraceCache.
/// Reset value: `FT_TOKEN_EMPTY` (`valid = false`, all fields 0).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct FtToken {
    pub valid: bool,
    pub tid: u8,
    pub slot: u8,
    pub offset: u8,
    pub gen: u8,
}

pub const FT_TOKEN_EMPTY: FtToken = FtToken {
    valid: false,
    tid: 0,
    slot: 0,
    offset: 0,
    gen: 0,
};

/// Bounded BTB leader owner identity (BTBv2 §4.2a).
/// Port direction: BTBv2 -> BPredUnitv2 -> delayed pair descriptor feedback.
/// Reset value: `BTB_OWNER_REF_EMPTY`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct BtbOwnerRef {
    pub valid: bool,
    pub set: u8,
    pub way: u8,
    pub gen: u8,
}

pub const BTB_OWNER_REF_EMPTY: BtbOwnerRef = BtbOwnerRef {
    valid: false,
    set: 0,
    way: 0,
    gen: 0,
};

/// Bounded ICache resident line reference (ICache §4.8b).
/// Port direction: ICache -> Fetch -> TraceCache / TraceBuilder -> ICache.
/// Reset value: `ICACHE_LINE_REF_EMPTY`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ICacheLineRef {
    pub valid: bool,
    pub set: u16,
    pub way: u8,
    pub gen: u8,
}

pub const ICACHE_LINE_REF_EMPTY: ICacheLineRef = ICacheLineRef {
    valid: false,
    set: 0,
    way: 0,
    gen: 0,
};

/// Broadcast trace revocation (ICache spec 4.8b): flush-all and
/// generation-wrap drain revoke every trace reference with this
/// one queue entry instead of one entry per resident line.
/// Consumers treat it as invalidate-all. No resident line ever
/// carries this identity: set and way are out of range.
pub const ICACHE_LINE_REF_ALL: ICacheLineRef = ICacheLineRef {
    valid: true,
    set: u16::MAX,
    way: u8::MAX,
    gen: 0,
};

/// S5 confirmation bundle (BPredUnitv2 §4.6a -> FTQ §3.3a).
/// Reset value: `FT_CONFIRM_BUNDLE_EMPTY`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct FtConfirmBundle {
    pub valid: bool,
    pub token: FtToken,
    pub bb_idx: u16,
    pub end_pc: u64,
    pub pred_target: u64,
    pub pred_target_valid: bool,
    pub is_branch: bool,
    pub term_kind: TermKind,
    pub term_slot: Option<u8>,
    pub slots_valid: u16,
}

pub const FT_CONFIRM_BUNDLE_EMPTY: FtConfirmBundle = FtConfirmBundle {
    valid: false,
    token: FT_TOKEN_EMPTY,
    bb_idx: 0,
    end_pc: 0,
    pred_target: 0,
    pred_target_valid: false,
    is_branch: false,
    term_kind: TermKind::NoTerminal,
    term_slot: None,
    slots_valid: 0,
};

/// Early-mode override bundle (BPredUnitv2 §4.6a -> BACv2 §6.2a & FTQ §4.5a).
/// Reset value: `FT_OVERRIDE_BUNDLE_EMPTY`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct FtOverrideBundle {
    pub valid: bool,
    pub token: FtToken,
    pub stage: u8,
    pub end_pc: u64,
    pub pred_target: u64,
    pub pred_target_valid: bool,
    pub term_kind: TermKind,
    pub term_slot: Option<u8>,
    pub slots_valid: u16,
    pub new_successor: u64,
}

pub const FT_OVERRIDE_BUNDLE_EMPTY: FtOverrideBundle = FtOverrideBundle {
    valid: false,
    token: FT_TOKEN_EMPTY,
    stage: 0,
    end_pc: 0,
    pred_target: 0,
    pred_target_valid: false,
    term_kind: TermKind::NoTerminal,
    term_slot: None,
    slots_valid: 0,
    new_successor: 0,
};

/// Early-mode retry bundle (BPredUnitv2 §4.6a -> BACv2 §6.2a & FTQ §4.5a).
/// Reset value: `FT_RETRY_BUNDLE_EMPTY`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct FtRetryBundle {
    pub valid: bool,
    pub token: FtToken,
    pub stage: u8,
    pub orig_start_pc: u64,
    pub suppress_start: bool,
}

pub const FT_RETRY_BUNDLE_EMPTY: FtRetryBundle = FtRetryBundle {
    valid: false,
    token: FT_TOKEN_EMPTY,
    stage: 0,
    orig_start_pc: 0,
    suppress_start: false,
};

/// Trace Confidence Table hint registered against an FT token (BACv2 §6.2b -> FTQ §3.1a -> Fetch).
/// Reset value: `TCT_HINT_BUNDLE_EMPTY`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TctHintBundle {
    pub valid: bool,
    pub token: FtToken,
    pub index: u16,
    pub prefer_trace: bool,
}

pub const TCT_HINT_BUNDLE_EMPTY: TctHintBundle = TctHintBundle {
    valid: false,
    token: FT_TOKEN_EMPTY,
    index: 0,
    prefer_trace: false,
};

/// Ordered TCT delivery feedback (Decode §4 -> BACv2 §6.2b).
/// Reset value: `TCT_FEEDBACK_BUNDLE_EMPTY`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TctFeedbackBundle {
    pub valid: bool,
    pub tid: u8,
    pub index: u16,
    pub reward: bool,
    pub clear_retry: bool,
}

pub const TCT_FEEDBACK_BUNDLE_EMPTY: TctFeedbackBundle = TctFeedbackBundle {
    valid: false,
    tid: 0,
    index: 0,
    reward: false,
    clear_retry: false,
};

/// Translation context identity for trace capture/publication
/// (TraceCache spec: identity includes translation context).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceCtx {
    pub priv_mode: u8,
    pub virt: bool,
    pub satp: u64,
    pub vsatp: u64,
    pub hgatp: u64,
    pub perm_bits: u8,
}

pub const TRACE_CTX_EMPTY: TraceCtx = TraceCtx {
    priv_mode: 0,
    virt: false,
    satp: 0,
    vsatp: 0,
    hgatp: 0,
    perm_bits: 0,
};

/// ICache check-only / data response classification (ICache §4.8b).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub enum ICacheCheckStatus {
    #[default]
    Data,
    CheckHit,
    CheckMiss,
    Fault,
}

/// ICache check-only & trace-residency extension (Fetch <-> ICache §4.8b).
/// Reset value: `ICACHE_TRACE_ACCESS_EXT_EMPTY`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ICacheTraceAccessExt {
    pub check_only: bool,
    pub status: ICacheCheckStatus,
    pub line_ref: ICacheLineRef,
    pub trace_mask: u8,
}

pub const ICACHE_TRACE_ACCESS_EXT_EMPTY: ICacheTraceAccessExt = ICacheTraceAccessExt {
    check_only: false,
    status: ICacheCheckStatus::Data,
    line_ref: ICACHE_LINE_REF_EMPTY,
    trace_mask: 0,
};

/// Trace builder mask-set request to ICache (TraceCache §4.1 -> ICache §4.8b).
/// Reset value: `ICACHE_MASK_SET_REQ_EMPTY`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ICacheMaskSetReq {
    pub valid: bool,
    pub line_ref: ICacheLineRef,
    pub window_half: u8,
    pub granule: u8,
}

pub const ICACHE_MASK_SET_REQ_EMPTY: ICacheMaskSetReq = ICacheMaskSetReq {
    valid: false,
    line_ref: ICACHE_LINE_REF_EMPTY,
    window_half: 0,
    granule: 0,
};

/// ICache mask-set response to TraceBuilder (ICache §4.8b -> TraceCache §4.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ICacheMaskSetResp {
    pub valid: bool,
    pub accepted: bool,
}

/// 7-bit static operand descriptor (TraceCache §2.2): 2-bit class + 5-bit index.
/// Class 0=Int, 1=Float, 2=Vec, 3/index=0 Absent, 3/index=1 fflags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct TraceOperand {
    pub class: u8,
    pub index: u8,
}

pub const TRACE_OPERAND_ABSENT: TraceOperand = TraceOperand { class: 3, index: 0 };
pub const TRACE_OPERAND_FFLAGS: TraceOperand = TraceOperand { class: 3, index: 1 };

impl Default for TraceOperand {
    fn default() -> Self {
        TRACE_OPERAND_ABSENT
    }
}

/// 112-bit static instruction template (TraceCache §2.2, Decode §1).
/// Port direction: Decode -> TraceBuilder / TraceBuffer -> Decode expander.
/// Reset value: `TRACE_TEMPLATE_EMPTY`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct TraceTemplate {
    pub inst: u32,
    pub srcs: [TraceOperand; MAX_SRC_REGS],
    pub dests: [TraceOperand; MAX_DEST_REGS],
    pub op_class: u8,
    pub category: u8,
    pub special_class: u8,
    pub ft_ordinal: u8,
    pub halfword_offset: u8,
    pub is_32bit: bool,
    pub src_count: u8,
    pub dest_count: u8,
    pub controls: u16,
}

pub const TRACE_TEMPLATE_EMPTY: TraceTemplate = TraceTemplate {
    inst: 0,
    srcs: [TRACE_OPERAND_ABSENT; MAX_SRC_REGS],
    dests: [TRACE_OPERAND_ABSENT; MAX_DEST_REGS],
    op_class: 0,
    category: 0,
    special_class: 0,
    ft_ordinal: 0,
    halfword_offset: 0,
    is_32bit: false,
    src_count: 0,
    dest_count: 0,
    controls: 0,
};

impl Default for TraceTemplate {
    fn default() -> Self {
        TRACE_TEMPLATE_EMPTY
    }
}

impl TraceTemplate {
    /// Pack into exact 112-bit layout from TraceCache §2.2 (low-to-high).
    pub fn pack_112(&self) -> u128 {
        let mut bits: u128 = self.inst as u128;
        let mut shift: u32 = 32;
        for op in self.srcs {
            let code = (((op.class & 0x3) as u128) << 5) | ((op.index & 0x1F) as u128);
            bits |= code << shift;
            shift += 7;
        }
        for op in self.dests {
            let code = (((op.class & 0x3) as u128) << 5) | ((op.index & 0x1F) as u128);
            bits |= code << shift;
            shift += 7;
        }
        // shift == 74
        bits |= ((self.op_class & 0x1F) as u128) << shift;
        shift += 5;
        bits |= ((self.category & 0x3F) as u128) << shift;
        shift += 6;
        bits |= ((self.special_class & 0x0F) as u128) << shift;
        shift += 4;
        // shift == 89
        bits |= ((self.ft_ordinal & 0x03) as u128) << shift;
        shift += 2;
        bits |= ((self.halfword_offset & 0x0F) as u128) << shift;
        shift += 4;
        bits |= (self.is_32bit as u128) << shift;
        shift += 1;
        // shift == 96
        bits |= ((self.src_count & 0x07) as u128) << shift;
        shift += 3;
        bits |= ((self.dest_count & 0x03) as u128) << shift;
        shift += 2;
        // shift == 101
        bits |= ((self.controls & 0x07FF) as u128) << shift;
        bits
    }

    /// Unpack from exact 112-bit layout (TraceCache §2.2).
    pub fn unpack_112(bits: u128) -> Self {
        let inst = (bits & 0xFFFF_FFFF) as u32;
        let mut shift: u32 = 32;
        let mut srcs = [TRACE_OPERAND_ABSENT; MAX_SRC_REGS];
        for slot in &mut srcs {
            let code = ((bits >> shift) & 0x7F) as u8;
            *slot = TraceOperand {
                class: (code >> 5) & 0x3,
                index: code & 0x1F,
            };
            shift += 7;
        }
        let mut dests = [TRACE_OPERAND_ABSENT; MAX_DEST_REGS];
        for slot in &mut dests {
            let code = ((bits >> shift) & 0x7F) as u8;
            *slot = TraceOperand {
                class: (code >> 5) & 0x3,
                index: code & 0x1F,
            };
            shift += 7;
        }
        let op_class = ((bits >> shift) & 0x1F) as u8;
        shift += 5;
        let category = ((bits >> shift) & 0x3F) as u8;
        shift += 6;
        let special_class = ((bits >> shift) & 0x0F) as u8;
        shift += 4;
        let ft_ordinal = ((bits >> shift) & 0x03) as u8;
        shift += 2;
        let halfword_offset = ((bits >> shift) & 0x0F) as u8;
        shift += 4;
        let is_32bit = ((bits >> shift) & 0x1) != 0;
        shift += 1;
        let src_count = ((bits >> shift) & 0x07) as u8;
        shift += 3;
        let dest_count = ((bits >> shift) & 0x03) as u8;
        shift += 2;
        let controls = ((bits >> shift) & 0x07FF) as u16;
        Self {
            inst,
            srcs,
            dests,
            op_class,
            category,
            special_class,
            ft_ordinal,
            halfword_offset,
            is_32bit,
            src_count,
            dest_count,
            controls,
        }
    }
}

/// Delivery queue credit return bundle (Rename -> Decode §3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DeliveryCreditReturn {
    pub valid: bool,
    pub tid: u8,
    pub count: u8,
}

/// Dispatch input FIFO credit advertisement (Dispatch §1 -> Rename §1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DispatchCreditBundle {
    pub tid: u8,
    pub credits: u8,
    pub blocked: bool,
}

/// Accepted Rename capture tap record (Rename §4 -> TraceBuilder §4).
/// Reset value: `TRACE_CAPTURE_ACCEPT_EMPTY`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct TraceCaptureAccept {
    pub valid: bool,
    pub tid: u8,
    pub is_first_uop: bool,
    pub is_last_uop: bool,
    pub from_trace: bool,
    pub rob_tag: u16,
    pub orig_pc: u64,
    pub ft_token: FtToken,
    pub line_ref: ICacheLineRef,
    pub trace_ctx: TraceCtx,
    pub template: TraceTemplate,
}

pub const TRACE_CAPTURE_ACCEPT_EMPTY: TraceCaptureAccept = TraceCaptureAccept {
    valid: false,
    tid: 0,
    is_first_uop: false,
    is_last_uop: false,
    from_trace: false,
    rob_tag: ROB_TAG_NONE,
    orig_pc: 0,
    ft_token: FT_TOKEN_EMPTY,
    line_ref: ICACHE_LINE_REF_EMPTY,
    trace_ctx: TRACE_CTX_EMPTY,
    template: TRACE_TEMPLATE_EMPTY,
};

impl Default for TraceCaptureAccept {
    fn default() -> Self {
        TRACE_CAPTURE_ACCEPT_EMPTY
    }
}

/// Retirement observation for trace publication (Commit -> TraceBuilder §4).
/// Reset value: `TRACE_CAPTURE_RETIRE_EMPTY`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceCaptureRetire {
    pub valid: bool,
    pub tid: u8,
    pub rob_tag: u16,
    pub is_last_uop: bool,
    pub success: bool,
    pub fault: bool,
    pub branch_taken: bool,
    pub actual_target: u64,
}

pub const TRACE_CAPTURE_RETIRE_EMPTY: TraceCaptureRetire = TraceCaptureRetire {
    valid: false,
    tid: 0,
    rob_tag: ROB_TAG_NONE,
    is_last_uop: false,
    success: false,
    fault: false,
    branch_taken: false,
    actual_target: 0,
};

/// Frozen Phase 0 event-log kinds keyed by thread and bounded hardware identity.
/// Debug sequence numbers are carried in `ProbeVal<u64>` for observation only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub enum FrontendEventKind {
    #[default]
    FtAdmit,
    FtOverride,
    FtRetry,
    FtConfirm,
    FtPop,
    ICacheReq,
    ICacheResp,
    ICacheInvalidate,
    TraceLookup,
    TraceTransfer,
    TracePublish,
    TctDecision,
    TctFeedback,
    DeliveryAppend,
    RenameAccept,
    CheckpointSave,
    CheckpointRestore,
    DispatchInsert,
    CommitRetire,
}

/// Frozen Phase 0 event-log entry (exit contract of Phase 0).
#[derive(Clone, Copy, Debug, ClTrace)]
pub struct FrontendEventRecord {
    pub cycle: u64,
    pub tid: u8,
    pub kind: FrontendEventKind,
    pub ft_token: FtToken,
    pub rob_tag: u16,
    pub pc: u64,
    pub aux: u64,
    pub debug_seq: ProbeVal<u64>,
}

pub const FRONTEND_EVENT_EMPTY: FrontendEventRecord = FrontendEventRecord {
    cycle: 0,
    tid: 0,
    kind: FrontendEventKind::FtAdmit,
    ft_token: FT_TOKEN_EMPTY,
    rob_tag: ROB_TAG_NONE,
    pc: 0,
    aux: 0,
    debug_seq: ProbeVal::new(0),
};
