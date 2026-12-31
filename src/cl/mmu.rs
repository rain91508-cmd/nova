//! MMUCL: in-core multilevel TLB/MMU (ADR-0057 / `MMU_Block_Spec.md`),
//! converted from `mmu_cl.py`.
//!
//! Architecture & invariants:
//! - Unified MMU owning D-side (`translate_req` / `translate_result`) and
//!   I-side (`itlb_req` / `itlb_resp`) over set-associative banked DTLB
//!   (64/4-way/8-bank default, 7 lanes) and ITLB (16/4-way), each lane
//!   with a last-page micro-TLB entry, permission allow bits pre-decoded
//!   at fill, tree-PLRU victims, native 4K/2M/1G pages (large fills
//!   write one copy per set, fill-time overlap eviction), walk cache,
//!   and a live multi-bank PLRU shared L2 TLB (2M cap;
//!   single-stage / combined / G-stage rows) probed on each L1 miss at
//!   `L2ReqPerCycle` (1..=7, default 2) before the walker pool.
//! - Identity fast path (Bare / M-mode with D-side MPRV regime, F5 fetch
//!   exclusion), hit-time permission & Q3-A A/D checks.
//! - Multi-walker Sv39 / Sv39x4 walker pool with work-conserving RR I/D miss
//!   queues, duplicate-miss coalescing, parked completions, held
//!   requests and page table responses under backpressure (no silent
//!   drop), Svadu leaf-only A/D CAS (`mmu_pl2_ad_write` /
//!   `mmu_pl2_ad_resp`) issued only when the port is ready, and
//!   fence gating with epoch kill plus drain-then-multi-cycle-sweep
//!   `mmu_fence` (`sfence.vma` / `hfence.vvma` / `hfence.gvma`), and
//!   walker completions parked and serialized one per cycle.
//! - Two-stage walk (B59): a virtualized request walks the
//!   virtual-supervisor tables; each guest table address and the
//!   guest leaf address translate through a nested guest walk
//!   (implicit fetch/store checks, fault taxonomy with tail
//!   fields), permissions and A/D fold into one combined entry.
//!   The guest stage is Sv39x4: a 41-bit guest address, an
//!   11-bit root index, a 16 KiB aligned root table, and a
//!   canonical check on each guest address. The combined
//!   entry carries no guest address field. The entry keeps
//!   the virtual-supervisor permission bits, so a denial
//!   names its stage: a virtual-supervisor denial faults in
//!   place, and a guest denial on a hit, L2 answer, or
//!   waiter answer is a miss that re-walks, so the walk
//!   re-derives the guest address tail (spec section 4.11).
//!   The walk cache holds pointer entries in one array per stage
//!   (first / virtual-supervisor / guest) and pointer level,
//!   consulted before each table read at a shared lookup rate;
//!   the nested guest walk also consults L2 guest-stage rows.
//! - External invalidation (B60, spec sections 3.6/4.14): the
//!   notice gates hits for its thread, epoch-kills queued work for
//!   that thread, drains its in-flight walks (late fills die at
//!   the sweep), and sweeps every structure and entry kind.

// Const generic names are the spec section 2 parameter
// names, not upper-case globals. The allowance is scoped
// to this module; the macro-generated impls carry no
// per-item allowance of their own.
#![allow(non_upper_case_globals)]
use crate::cl::types::{
    ITLBReq, ITLBResp, MMUADResp, MMUADWrite, MMUFence, MMUFenceScope, MMUPL2Req, MMUPL2Resp,
    TranslateReq, TranslateResult, ITLB_FAULT_NONE, ITLB_REQ_EMPTY,
    ITLB_RESP_EMPTY, MMU_CMD_LD_X, MMU_FENCE_SFENCE_VMA,
    TRANSLATE_REQ_EMPTY, TRANSLATE_RESULT_EMPTY,
};
use crate::cl::lsq_v2::types::{self as lsq_types, PmaTable, PMA_TABLE_DEFAULT};
use crate::cl::params::{ITLB_LANES, MAX_THREADS};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Pending, PendingBatch};

pub const PAGE_4K: u8 = 0;
pub const PAGE_2M: u8 = 1;
pub const PAGE_1G: u8 = 2;

const PTE_V: u64 = 0x001;
const PTE_R: u64 = 0x002;
const PTE_W: u64 = 0x004;
const PTE_X: u64 = 0x008;
const PTE_U: u64 = 0x010;
const PTE_G: u64 = 0x020;
const PTE_A: u64 = 0x040;
const PTE_D: u64 = 0x080;
const PTE_N: u64 = 0x8000_0000_0000_0000;
const PTE_PBMT: u64 = 0x6000_0000_0000_0000;
const PTE_RSVD: u64 = 0x1FC0_0000_0000_0000;

const WALK_TABLE: u8 = 0;
const WALK_LEAF: u8 = 1;
const WALK_FAULT: u8 = 2;

const MMU_PL2_RESP_EMPTY: MMUPL2Resp = MMUPL2Resp {
    id: 0,
    data: 0,
    fault: 0,
};

const MMU_AD_RESP_EMPTY: MMUADResp = MMUADResp {
    id: 0,
    success: false,
    fault: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct TLBEntry {
    pub valid: bool,
    pub vtag: u64,
    pub ppn: u64,
    pub size: u8,
    pub asid: u16,
    pub vmid: u16,
    pub perm: u8,
    /// Virtual-supervisor permission bits of a combined
    /// entry (spec sections 4.2, 4.11): the fault path
    /// names the denying stage from these bits. A
    /// single-stage or guest-stage entry carries its own
    /// permission bits here.
    pub vs_perm: u8,
    pub a: bool,
    pub d: bool,
    pub global: bool,
    pub user: bool,
    pub pbmt: u8,
    pub combined: bool,
    /// Entry kind: 0 single-stage, 1 combined, 2 guest-stage (L2
    /// only). Kinds never match or evict across kinds.
    pub kind: u8,
    /// Permission allow bits pre-decoded at fill (spec section 4.3):
    /// one bit per access class, privilege, SUM and MXR selection.
    /// The hit path selects one bit; it runs no permission tree.
    pub allow: u16,
}

pub const TLB_ENTRY_EMPTY: TLBEntry = TLBEntry {
    valid: false,
    vtag: 0,
    ppn: 0,
    size: PAGE_4K,
    asid: 0,
    vmid: 0,
    perm: 0,
    vs_perm: 0,
    a: false,
    d: false,
    global: false,
    user: false,
    pbmt: 0,
    combined: false,
    kind: 0,
    allow: 0,
};

/// Last-page micro-TLB entry (spec section 4.4): one per data lane
/// and one for the instruction lane. Holds the leaf entry copy plus
/// the root context it was filled under; a context change misses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct LastPageEntry {
    pub valid: bool,
    pub entry: TLBEntry,
    pub satp: u64,
    pub vsatp: u64,
    pub hgatp: u64,
    pub two_stage: bool,
}

pub const LAST_PAGE_EMPTY: LastPageEntry = LastPageEntry {
    valid: false,
    entry: TLB_ENTRY_EMPTY,
    satp: 0,
    vsatp: 0,
    hgatp: 0,
    two_stage: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct WalkCacheEntry {
    pub valid: bool,
    pub stage: u8,
    pub level: u8,
    pub prefix: u64,
    pub next_ppn: u64,
    pub asid: u16,
    pub vmid: u16,
    /// Global bit of the pointer entry (spec sections 4.2,
    /// 4.7): a global pointer makes each leaf under it
    /// global, and the cached pointer carries that bit so a
    /// hit accumulates it with no table read.
    pub global: bool,
}

pub const WALK_CACHE_ENTRY_EMPTY: WalkCacheEntry = WalkCacheEntry {
    valid: false,
    stage: 0,
    level: 0,
    prefix: 0,
    next_ppn: 0,
    asid: 0,
    vmid: 0,
    global: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct WalkState {
    pub active: bool,
    pub wait_resp: bool,
    pub wait_ad: bool,
    pub ad_reread: bool,
    pub is_i: bool,
    pub dreq: TranslateReq,
    pub ireq: ITLBReq,
    pub level: u8,
    pub ptbase: u64,
    pub timer: u8,
    pub leaf_pte_paddr: u64,
    pub leaf_pte: u64,
    pub leaf_new_pte: u64,
    pub leaf_paddr: u64,
    pub leaf_perm: u8,
    pub leaf_global: bool,
    pub leaf_size: u8,
    pub leaf_pbmt: u8,
    pub leaf_user: bool,
    pub leaf_a: bool,
    pub leaf_d: bool,
    pub ad_pending: bool,
    pub park_kind: u8,
    pub park_code: u16,
    pub park_fault_access: bool,
    pub park_fill: bool,
    pub gen: u64,
    /// External-invalidation generation of the request thread.
    pub tlbi_gen: u64,
    pub two_stage: bool,
    pub vsatp: u64,
    pub hgatp: u64,
    pub lane: u8,
    /// Walk stage: 0 first, 1 virtual-supervisor, 2 guest.
    pub stage: u8,
    /// Guest-stage purpose: 0 final leaf, 1 implicit table fetch,
    /// 2 implicit A/D store.
    pub implicit: u8,
    /// Virtual-supervisor level and next table guest address.
    pub vs_level: u8,
    pub vs_table_gpa: u64,
    /// Guest address under guest-stage translation.
    pub gpa: u64,
    /// Walk cache consulted for the current table read.
    pub wc_done: bool,
    /// L2 guest-row consult done for this guest translation.
    pub l2g_done: bool,
    /// Saved virtual-supervisor leaf.
    pub vs_leaf_pte: u64,
    pub vs_leaf_pte_gpa: u64,
    pub vs_leaf_gpa: u64,
    pub vs_perm: u8,
    pub vs_user: bool,
    pub vs_global: bool,
    pub vs_size: u8,
    pub vs_pbmt: u8,
    pub vs_a: bool,
    pub vs_d: bool,
    /// Saved guest leaf.
    pub g_leaf_pte: u64,
    pub g_leaf_pte_paddr: u64,
    pub g_perm: u8,
    pub g_user: bool,
    pub g_global: bool,
    pub g_size: u8,
    pub g_pbmt: u8,
    pub g_a: bool,
    pub g_d: bool,
    /// A/D compare-and-swap target stage: 0 first, 1 virtual
    /// supervisor, 2 guest. Next step after success: 0 park
    /// success, 1 resume implicit fetch, 2 implicit store next,
    /// 3 guest compare-and-swap next.
    pub ad_stage: u8,
    pub ad_next: u8,
    pub ad_reread_wait: bool,
    pub ad_mask: u64,
    /// Implicit guest translation result address.
    pub aux_paddr: u64,
    /// Parked fault taxonomy: class 0 page, 1 guest, 2 access,
    /// plus the tail fields of spec section 4.11.
    pub park_class: u8,
    pub park_addr2: u64,
    pub park_inst: u64,
}

pub const WALK_STATE_EMPTY: WalkState = WalkState {
    active: false,
    wait_resp: false,
    wait_ad: false,
    ad_reread: false,
    is_i: false,
    dreq: TRANSLATE_REQ_EMPTY,
    ireq: ITLB_REQ_EMPTY,
    level: 2,
    ptbase: 0,
    timer: 0,
    leaf_pte_paddr: 0,
    leaf_pte: 0,
    leaf_new_pte: 0,
    leaf_paddr: 0,
    leaf_perm: 0,
    leaf_global: false,
    leaf_size: PAGE_4K,
    leaf_pbmt: 0,
    leaf_user: false,
    leaf_a: false,
    leaf_d: false,
    ad_pending: false,
    park_kind: 0,
    park_code: 0,
    park_fault_access: false,
    park_fill: false,
    gen: 0,
    tlbi_gen: 0,
    two_stage: false,
    vsatp: 0,
    hgatp: 0,
    lane: 0,
    stage: 0,
    implicit: 0,
    vs_level: 2,
    vs_table_gpa: 0,
    gpa: 0,
    wc_done: false,
    l2g_done: false,
    vs_leaf_pte: 0,
    vs_leaf_pte_gpa: 0,
    vs_leaf_gpa: 0,
    vs_perm: 0,
    vs_user: false,
    vs_global: false,
    vs_size: PAGE_4K,
    vs_pbmt: 0,
    vs_a: false,
    vs_d: false,
    g_leaf_pte: 0,
    g_leaf_pte_paddr: 0,
    g_perm: 0,
    g_user: false,
    g_global: false,
    g_size: PAGE_4K,
    g_pbmt: 0,
    g_a: false,
    g_d: false,
    ad_stage: 0,
    ad_next: 0,
    ad_reread_wait: false,
    ad_mask: 0,
    aux_paddr: 0,
    park_class: 0,
    park_addr2: 0,
    park_inst: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct QueuedMiss {
    pub is_i: bool,
    pub dreq: TranslateReq,
    pub ireq: ITLBReq,
    pub gen: u64,
    pub tlbi_gen: u64,
    pub joined: bool,
    /// Data lane of origin (last-page update on success).
    pub lane: u8,
    /// L2 TLB probe done; the miss may grant a walker.
    pub l2_done: bool,
}

pub const QUEUED_MISS_EMPTY: QueuedMiss = QueuedMiss {
    is_i: false,
    dreq: TRANSLATE_REQ_EMPTY,
    ireq: ITLB_REQ_EMPTY,
    gen: 0,
    tlbi_gen: 0,
    joined: false,
    lane: 0,
    l2_done: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct MMUStepDelta<
    const DTLBEntries: usize,
    const ITLBEntries: usize,
    const WalkCacheEntriesPerLevel: usize,
    const L2Sets: usize,
    const L2Ways: usize,
    const NumWalkers: usize,
    const MissQueueDepth: usize,
    const RespQueueDepth: usize,
    const DTLBPorts: usize,
    const NT: usize,
    const DTLBSets: usize,
    const ITLBSets: usize,
> {
    dtlb: [TLBEntry; DTLBEntries],
    dtlb_plru: [u8; DTLBSets],
    itlb: [TLBEntry; ITLBEntries],
    itlb_plru: [u8; ITLBSets],
    last_d: [LastPageEntry; DTLBPorts],
    last_i: LastPageEntry,
    wc: [[WalkCacheEntry; WalkCacheEntriesPerLevel]; 6],
    wc_victim: [u8; 6],
    l2_valid: [[bool; L2Ways]; L2Sets],
    l2_base: [[u64; L2Ways]; L2Sets],
    l2_size: [[u8; L2Ways]; L2Sets],
    l2_ppn: [[u64; L2Ways]; L2Sets],
    l2_perm: [[u8; L2Ways]; L2Sets],
    l2_vs_perm: [[u8; L2Ways]; L2Sets],
    l2_user: [[bool; L2Ways]; L2Sets],
    l2_pbmt: [[u8; L2Ways]; L2Sets],
    l2_asid: [[u16; L2Ways]; L2Sets],
    l2_vmid: [[u16; L2Ways]; L2Sets],
    l2_global: [[bool; L2Ways]; L2Sets],
    l2_a: [[bool; L2Ways]; L2Sets],
    l2_d: [[bool; L2Ways]; L2Sets],
    l2_kind: [[u8; L2Ways]; L2Sets],
    l2_allow: [[u16; L2Ways]; L2Sets],
    l2_plru: [u8; L2Sets],
    walkers: [WalkState; NumWalkers],
    mq_d: [QueuedMiss; MissQueueDepth],
    mq_d_head: usize,
    mq_d_cnt: usize,
    mq_i: [QueuedMiss; MissQueueDepth],
    mq_i_head: usize,
    mq_i_cnt: usize,
    rr_side: usize,
    d_resp_q: [TranslateResult; RespQueueDepth],
    d_resp_gen: [u64; RespQueueDepth],
    d_resp_ident: [bool; RespQueueDepth],
    d_resp_tid: [usize; RespQueueDepth],
    d_head: usize,
    d_cnt: usize,
    i_resp_q: [ITLBResp; RespQueueDepth],
    i_resp_gen: [u64; RespQueueDepth],
    i_resp_ident: [bool; RespQueueDepth],
    i_resp_tid: [usize; RespQueueDepth],
    i_head: usize,
    i_cnt: usize,
    fence_gen: u64,
    fence_active: bool,
    fence_form: u8,
    fence_scope: MMUFenceScope,
    fence_phase: u8,
    fence_idx: usize,
    d_hold_req: [TranslateReq; DTLBPorts],
    d_hold_gen: [u64; DTLBPorts],
    d_hold_tlbi_gen: [u64; DTLBPorts],
    d_hold_lane: [u8; DTLBPorts],
    d_hold_cnt: usize,
    i_hold_valid: bool,
    i_hold_req: ITLBReq,
    i_hold_gen: u64,
    i_hold_tlbi_gen: u64,
    pl2_hold: [MMUPL2Resp; RespQueueDepth],
    pl2_hold_cnt: usize,
    ad_hold: [MMUADResp; RespQueueDepth],
    ad_hold_cnt: usize,
    tlbi_gen: [u64; NT],
    tlbi_active: [bool; NT],
    tlbi_notice_pending: [bool; NT],
    tlbi_sweep_active: bool,
    tlbi_sweep_tid: usize,
    tlbi_done_pending: [bool; NT],
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{
        WalkCacheEntry, TLBEntry, WalkState, PAGE_1G, PAGE_2M, PAGE_4K, PTE_A, PTE_D, PTE_G, PTE_N,
        PTE_PBMT, PTE_R, PTE_RSVD, PTE_U, PTE_V, PTE_W, PTE_X, WALK_FAULT, WALK_LEAF, WALK_TABLE,
    };
    use crate::cl::types::{
        FaultInfo, ITLBReq, ITLBResp, MMUFenceScope, TranslateReq, TranslateResult, FAULT_NONE,
        ITLB_FAULT_INSTR_PAGE_FAULT, ITLB_FAULT_NONE, ITLB_PERM_FULL, ITLB_PERM_R, ITLB_PERM_W,
        ITLB_PERM_X, MMU_CMD_ATOM_W, MMU_CMD_CBO_M, MMU_CMD_LD, MMU_CMD_LD_X, MMU_CMD_ST,
        MMU_FENCE_SFENCE_VMA, TRANSLATE_RESULT_EMPTY,
    };

    pub fn size_shift(size: u8) -> u32 {
        match size {
            PAGE_2M => 21,
            PAGE_1G => 30,
            _ => 12,
        }
    }

    pub fn is_combined(combined: bool, vmid: u16) -> bool {
        combined || vmid != 0
    }

    /// Dirty-bit need by command: a store or atomic write
    /// needs the dirty bit. Cache block maintenance
    /// neither checks nor sets it (spec section 4.10), and
    /// a load or fetch never needs it.
    pub fn needs_dirty(cmd: u8) -> bool {
        cmd == MMU_CMD_ST || cmd == MMU_CMD_ATOM_W
    }

    pub fn ad_hit_ok(a: bool, d: bool, need_d: bool) -> bool {
        a && (d || !need_d)
    }

    /// Supervisor user-access control of the stage that
    /// checks the user bit on a data access: vsstatus.SUM
    /// in a two-stage regime, mstatus.SUM in the first
    /// stage (spec section 4.10). The guest stage checks
    /// at user privilege and takes no SUM control.
    pub fn d_stage_sum(req: &TranslateReq, two_stage: bool) -> bool {
        if two_stage {
            // A bare virtual-supervisor root skips its
            // stage (spec section 4.9): no SUM control
            // gates the guest user page, whose user bit
            // the guest stage itself checks.
            (req.vsatp.wrapping_shr(60) & 0xF) == 0 || req.vs_sum
        } else {
            req.sum
        }
    }

    /// Virtual-supervisor make-executable-readable control:
    /// mstatus.MXR or vsstatus.MXR. The guest stage and
    /// the first stage take mstatus.MXR alone, in `mxr`.
    pub fn d_vs_mxr(req: &TranslateReq) -> bool {
        req.mxr || req.vs_mxr
    }

    /// Effective data privilege (spec section 4.1): a
    /// force-virtualized access takes virtual-supervisor
    /// privilege with SPVP set and virtual-user privilege
    /// with SPVP clear, whatever privilege presents it and
    /// whatever the modified-privilege controls say. Each
    /// other access in machine privilege with the
    /// modified-privilege control set takes the
    /// modified-privilege value, machine included.
    /// Effective machine privilege identity-translates.
    pub fn d_eff_priv(req: &TranslateReq) -> u8 {
        if req.force_virt {
            if req.spvp {
                1
            } else {
                0
            }
        } else if req.cur_priv == 3 && req.mprv {
            req.mpp
        } else {
            req.cur_priv
        }
    }

    /// Virtualized regime (spec section 4.1): virtualization
    /// mode, a force-virtualized access, or a modified
    /// access with MPV set at a modified privilege below
    /// machine. MPV at a machine modified privilege is
    /// ignored and the access identity-translates.
    pub fn d_forced(req: &TranslateReq) -> bool {
        req.v
            || req.force_virt
            || (req.cur_priv == 3 && req.mprv && req.mpv && req.mpp != 3)
    }

    /// Two-stage regime: a virtualized request with an
    /// operative guest root (spec section 4.1). Two bare
    /// roots identity-translate.
    pub fn d_two_stage(req: &TranslateReq) -> bool {
        d_forced(req)
            && (((req.vsatp.wrapping_shr(60) & 0xF) == 8)
                || ((req.hgatp.wrapping_shr(60) & 0xF) == 8))
    }

    /// Effective fetch privilege for the folded check: a
    /// bare virtual-supervisor root skips its stage
    /// (spec section 4.9), so the guest user bit checks
    /// at user privilege and no supervisor user-page
    /// denial stands.
    pub fn i_eff_priv(req: &ITLBReq, two_stage: bool) -> u8 {
        if two_stage && (req.vsatp.wrapping_shr(60) & 0xF) == 0 {
            0
        } else {
            req.cur_priv
        }
    }

    /// Root mode legality (spec section 4.1): 0 is bare, 8 is
    /// Sv39 in a first-stage or virtual-supervisor root and
    /// Sv39x4 in a guest root, each other mode is a protocol
    /// violation.
    pub fn root_mode_ok(root: u64) -> bool {
        let mode = root.wrapping_shr(60) & 0xF;
        mode == 0 || mode == 8
    }

    pub fn access_fault_code(is_i: bool, cmd: u8) -> u16 {
        if is_i {
            1
        } else if cmd == MMU_CMD_ST || cmd == MMU_CMD_ATOM_W || cmd == MMU_CMD_CBO_M {
            7
        } else {
            5
        }
    }

    pub fn page_fault_code(is_i: bool, cmd: u8) -> u16 {
        if is_i {
            ITLB_FAULT_INSTR_PAGE_FAULT
        } else if cmd == MMU_CMD_ST || cmd == MMU_CMD_ATOM_W || cmd == MMU_CMD_CBO_M {
            15
        } else {
            13
        }
    }

    pub fn guest_fault_code(is_i: bool, cmd: u8) -> u16 {
        if is_i {
            0x14
        } else if cmd == MMU_CMD_ST || cmd == MMU_CMD_ATOM_W || cmd == MMU_CMD_CBO_M {
            0x17
        } else {
            0x15
        }
    }

    /// Fault code for a permission denial on a filled entry
    /// or a waiter answer (spec section 4.11). The walk
    /// checks the virtual-supervisor leaf first, so a
    /// denial by that stage, alone or with the guest stage,
    /// answers the page code. A denial by the guest stage
    /// alone answers the guest code. The entry user bit is
    /// the virtual-supervisor user bit: a guest leaf
    /// without the user bit faults in its own walk, so no
    /// filled combined entry folds it clear.
    pub fn d_deny_code(
        two_stage: bool,
        vs_perm: u8,
        user: bool,
        eff_priv: u8,
        sum: bool,
        mxr: bool,
        cmd: u8,
    ) -> u16 {
        if two_stage && d_perm_ok(vs_perm, user, eff_priv, sum, mxr, cmd) {
            guest_fault_code(false, cmd)
        } else {
            page_fault_code(false, cmd)
        }
    }

    pub fn i_deny_code(two_stage: bool, vs_perm: u8, user: bool, cur_priv: u8) -> u16 {
        if two_stage && i_perm_ok(vs_perm, user, cur_priv) {
            guest_fault_code(true, 0)
        } else {
            page_fault_code(true, 0)
        }
    }

    /// A guest-only denial of a combined entry: the virtual-
    /// supervisor stage grants the access and the folded
    /// permission refuses it, so the guest stage denies. The
    /// entry carries no guest address, so this denial is a
    /// miss and re-walks (spec sections 4.3, 4.11); the walk
    /// re-derives the guest address for the fault tail. A
    /// bare guest stage folds full guest permission into the
    /// entry, so it never denies here.
    pub fn d_guest_denied(
        two_stage: bool,
        vs_perm: u8,
        user: bool,
        eff_priv: u8,
        sum: bool,
        mxr: bool,
        cmd: u8,
    ) -> bool {
        two_stage && d_perm_ok(vs_perm, user, eff_priv, sum, mxr, cmd)
    }

    pub fn i_guest_denied(two_stage: bool, vs_perm: u8, user: bool, cur_priv: u8) -> bool {
        two_stage && i_perm_ok(vs_perm, user, cur_priv)
    }

    pub fn is_sv39_canonical(vaddr: u64) -> bool {
        let sign_ext = (((vaddr as i64) << 25) >> 25) as u64;
        sign_ext == vaddr
    }

    pub fn pma_allows(pa: u64, size: u64, is_fetch: bool, need_write: bool) -> bool {
        let len = if size == 0 { 1 } else { size };
        let end = pa.wrapping_add(len);
        if end < pa {
            return false;
        }
        if pa >= 0x8000_0000 && end <= 0x1_0000_0000 {
            return true;
        }
        if !is_fetch && pa >= 0x0200_0000 && end <= 0x1200_0000 {
            return true;
        }
        if !is_fetch && !need_write && pa >= 0x1000 && end <= 0x2000 {
            return true;
        }
        false
    }

    /// Platform access check for a data command (spec
    /// sections 3.1, 4.11): load-execute takes the fetch
    /// leg, because the physical attributes must grant
    /// execute and read; each other command takes the
    /// write leg only where it needs the dirty bit.
    pub fn d_pma_allows(pa: u64, size: u64, cmd: u8) -> bool {
        pma_allows(pa, size, cmd == MMU_CMD_LD_X, needs_dirty(cmd))
    }

    pub fn d_perm_ok(perm: u8, user: bool, eff_priv: u8, sum: bool, mxr: bool, cmd: u8) -> bool {
        if user {
            if eff_priv == 1 && !sum {
                return false;
            }
        } else if eff_priv == 0 {
            return false;
        }
        if cmd == MMU_CMD_LD_X {
            // Load-execute: execute permission takes the
            // place of read permission in each stage; the
            // make-executable-readable control admits
            // nothing here (spec section 4.10).
            (perm & ITLB_PERM_X) != 0
        } else if cmd == MMU_CMD_CBO_M {
            // Cache block maintenance stands where a load
            // or a store stands: read permission (the
            // make-executable-readable leg included) or
            // write permission (spec section 4.10).
            (perm & ITLB_PERM_R) != 0
                || (mxr && (perm & ITLB_PERM_X) != 0)
                || (perm & ITLB_PERM_W) != 0
        } else if cmd == MMU_CMD_ST || cmd == MMU_CMD_ATOM_W {
            (perm & ITLB_PERM_W) != 0
        } else {
            (perm & ITLB_PERM_R) != 0 || (mxr && (perm & ITLB_PERM_X) != 0)
        }
    }

    pub fn i_perm_ok(perm: u8, user: bool, cur_priv: u8) -> bool {
        if user {
            if cur_priv == 1 {
                return false;
            }
        } else if cur_priv == 0 {
            return false;
        }
        (perm & ITLB_PERM_X) != 0
    }

    pub fn l1_vtag(vaddr: u64, size: u8) -> u64 {
        let vpn = vaddr.wrapping_shr(12);
        let sz_shift = size_shift(size).wrapping_sub(12);
        let mask = if sz_shift > 0 {
            !((1u64.wrapping_shl(sz_shift)).wrapping_sub(1))
        } else {
            !0u64
        };
        vpn & mask
    }

    pub fn l1_hit_paddr(e: &TLBEntry, vaddr: u64) -> u64 {
        let shift = size_shift(e.size);
        let mask = if shift < 64 {
            !((1u64.wrapping_shl(shift)).wrapping_sub(1))
        } else {
            0
        };
        let base = e.ppn.wrapping_shl(12) & mask;
        let off = if shift < 64 {
            vaddr & ((1u64.wrapping_shl(shift)).wrapping_sub(1))
        } else {
            vaddr
        };
        base | off
    }

    pub fn d_fault(req: &TranslateReq, code: u16, addr2: u64, inst: u64) -> TranslateResult {
        let mut r = TRANSLATE_RESULT_EMPTY;
        r.tag = req.tag;
        r.epoch = req.epoch;
        r.tlb_hint = req.tlb_hint;
        r.fault = FaultInfo {
            fault_valid: true,
            fault_code: code as u64,
            fault_addr: req.vaddr,
            fault_addr2: addr2,
            fault_inst: inst,
        };
        r
    }

    pub fn i_fault(req: &ITLBReq, code: u16, addr2: u64, inst: u64) -> ITLBResp {
        ITLBResp {
            valid: true,
            txn_id: req.txn_id,
            paddr: 0,
            perm: 0,
            fault: code,
            fault_addr: req.vaddr,
            fault_addr2: addr2,
            fault_inst: inst,
        }
    }

    pub fn d_identity(req: &TranslateReq) -> TranslateResult {
        let mut r = TRANSLATE_RESULT_EMPTY;
        r.tag = req.tag;
        r.paddr = req.vaddr;
        r.epoch = req.epoch;
        r.tlb_hint = req.tlb_hint;
        r.fault = FAULT_NONE;
        r
    }

    pub fn i_identity(req: &ITLBReq) -> ITLBResp {
        ITLBResp {
            valid: true,
            txn_id: req.txn_id,
            paddr: req.vaddr,
            perm: ITLB_PERM_FULL,
            fault: ITLB_FAULT_NONE,
            fault_addr: 0,
            fault_addr2: 0,
            fault_inst: 0,
        }
    }

    /// Permission pre-decode at fill (spec section 4.3). Bit layout:
    /// load [priv 0/1][sum][mxr] at bits 0..8, store [priv][sum] at
    /// bits 8..12, fetch [priv] at bits 12..14. Each bit is the old
    /// permission tree evaluated for that selection, so the hit path
    /// is one mux and equivalence holds by construction.
    pub fn allow_bits(perm: u8, user: bool) -> u16 {
        let mut allow = 0u16;
        let mut priv_ = 0u8;
        while priv_ < 2 {
            let mut sum = 0u8;
            while sum < 2 {
                let mut mxr = 0u8;
                while mxr < 2 {
                    if d_perm_ok(perm, user, priv_, sum != 0, mxr != 0, 0) {
                        allow |= 1u16 << (priv_ * 4 + sum * 2 + mxr);
                    }
                    mxr += 1;
                }
                if d_perm_ok(perm, user, priv_, sum != 0, false, MMU_CMD_ST) {
                    allow |= 1u16 << (8 + priv_ * 2 + sum);
                }
                sum += 1;
            }
            if i_perm_ok(perm, user, priv_) {
                allow |= 1u16 << (12 + priv_);
            }
            priv_ += 1;
        }
        allow
    }

    /// One-mux allow selection on the hit path. `eff_priv` is 0 or 1
    /// here; machine privilege identity-translates before any probe.
    pub fn d_allow_ok(allow: u16, eff_priv: u8, sum: bool, mxr: bool, cmd: u8) -> bool {
        let priv_ = if eff_priv == 0 { 0u16 } else { 1u16 };
        let load_bit = priv_ * 4 + (sum as u16) * 2 + mxr as u16;
        let store_bit = 8 + priv_ * 2 + sum as u16;
        if cmd == MMU_CMD_LD_X {
            // Load-execute reuses the fetch allow bits: at
            // user privilege the form is the fetch form,
            // and at supervisor privilege the SUM control
            // adds the user execute page the user fetch
            // bit names. Two mux selects, one AND, one
            // OR, no extra allow state (spec section 4.3).
            (allow >> (12 + priv_)) & 1 != 0
                || (priv_ == 1 && sum && (allow >> 12) & 1 != 0)
        } else if cmd == MMU_CMD_CBO_M {
            // The load leg or the store leg admits cache
            // block maintenance: two mux selects and one
            // OR, no extra allow state (spec section 4.3).
            (allow >> load_bit) & 1 != 0 || (allow >> store_bit) & 1 != 0
        } else if is_store_class(cmd) {
            (allow >> store_bit) & 1 != 0
        } else {
            (allow >> load_bit) & 1 != 0
        }
    }

    pub fn i_allow_ok(allow: u16, cur_priv: u8) -> bool {
        let priv_ = if cur_priv == 0 { 0u16 } else { 1u16 };
        (allow >> (12 + priv_)) & 1 != 0
    }

    /// Set index from the virtual page number low bits (section 4.3).
    /// Set count is a power of two by construction refusal.
    pub fn set_index(vaddr: u64, sets: usize) -> usize {
        (vaddr.wrapping_shr(12) as usize) & (sets - 1)
    }

    /// Entry match: tag size-masked, global/ASID, combined/VMID.
    /// Tag, identity and allow-bit inputs compare in parallel; only
    /// hit select and the physical address mux serialize after.
    pub fn entry_matches(e: &TLBEntry, vaddr: u64, asid: u16, vmid: u16) -> bool {
        if !e.valid || !(e.global || e.asid == asid) {
            return false;
        }
        if is_combined(e.combined, e.vmid) && e.vmid != vmid {
            return false;
        }
        let sh = size_shift(e.size).wrapping_sub(12);
        let mask = if sh > 0 {
            !((1u64.wrapping_shl(sh)).wrapping_sub(1))
        } else {
            !0u64
        };
        (vaddr.wrapping_shr(12) & mask) == (e.vtag & mask)
    }

    /// Tree-PLRU victim way in one set (section 4.12): an invalid
    /// way first, else the tree bits walk. No timestamp array and
    /// no wide minimum tree stand on the fill path; the victim is
    /// precomputed by the tree state. Ways are 2, 4 or 8; tree bit
    /// layout is heap order (bit 0 root, then each level).
    pub fn plru_victim<const N: usize>(
        entries: &[TLBEntry; N],
        base: usize,
        ways: usize,
        tree: u8,
    ) -> usize {
        let mut w = 0;
        while w < ways {
            if !entries[base + w].valid {
                return w;
            }
            w += 1;
        }
        let mut node = 0usize;
        let mut lo = 0usize;
        let mut span = ways;
        while span > 1 {
            span /= 2;
            if (tree >> node) & 1 != 0 {
                lo += span;
                node = node * 2 + 2;
            } else {
                node = node * 2 + 1;
            }
        }
        lo
    }

    /// Tree-PLRU touch: point every node on the way path away from
    /// the accessed way.
    pub fn plru_touch(ways: usize, tree: u8, way: usize) -> u8 {
        let mut t = tree;
        let mut node = 0usize;
        let mut lo = 0usize;
        let mut span = ways;
        while span > 1 {
            span /= 2;
            if way < lo + span {
                t |= 1u8 << node;
                node = node * 2 + 1;
            } else {
                t &= !(1u8 << node);
                lo += span;
                node = node * 2 + 2;
            }
        }
        t
    }

    /// Fill one L1 array (section 4.3/4.12): a 4K fill writes its
    /// set; a large-page fill writes one copy in each set. Overlap
    /// eviction precedes the write in each set. Returns nothing;
    /// the caller invalidates covered last-page entries.
    pub fn l1_fill<const N: usize, const S: usize>(
        entries: &mut [TLBEntry; N],
        plru: &[u8; S],
        ways: usize,
        entry: &TLBEntry,
    ) -> [u8; S] {
        // One PLRU byte for each set: S is the derived set
        // count N / ways, checked at construction.
        let mut next_plru = *plru;
        let sets = S;
        let home = (entry.vtag as usize) & (sets - 1);
        let mut s = 0;
        while s < sets {
            if entry.size == PAGE_4K && s != home {
                s += 1;
                continue;
            }
            let base = s * ways;
            let mut w = 0;
            while w < ways {
                if entries[base + w].valid && scope_overlap(&entries[base + w], entry) {
                    entries[base + w].valid = false;
                }
                w += 1;
            }
            let vic = plru_victim(entries, base, ways, next_plru[s]);
            entries[base + vic] = *entry;
            next_plru[s] = plru_touch(ways, next_plru[s], vic);
            s += 1;
        }
        next_plru
    }

    pub fn sv39_parse_pte(
        pte: u64,
        level: u8,
        vaddr: u64,
        is_dside: bool,
        sum_: bool,
        cur_priv: u8,
        pbmte: bool,
    ) -> (u8, u64, u8, bool, u8, u8, bool) {
        let ptshift = (level as u32).wrapping_mul(9);
        let ppn = pte.wrapping_shr(10) & 0x0FFF_FFFF_FFFF;

        // Svpbmt (spec section 4.8): leaf PBMT 1 (NC) and 2
        // (IO) stand while the stage enable `pbmte` stands;
        // a nonzero value faults while the enable is clear.
        // Value 3 is reserved and faults on any entry, enable
        // or not; a nonzero PBMT on a pointer entry faults
        // below in each case.
        if (pte & (PTE_RSVD | PTE_N)) != 0
            || (pte & PTE_PBMT) == PTE_PBMT
            || ((pte & PTE_PBMT) != 0 && !pbmte)
        {
            return (WALK_FAULT, 0, 0, false, PAGE_4K, 0, false);
        }
        let rwx = pte & (PTE_R | PTE_W | PTE_X);
        if (pte & PTE_V) != 0 && rwx == 0 {
            if (pte & (PTE_D | PTE_A | PTE_U | PTE_PBMT)) != 0 || level == 0 {
                return (WALK_FAULT, 0, 0, false, PAGE_4K, 0, false);
            }
            return (
                WALK_TABLE,
                ppn.wrapping_shl(12),
                0,
                (pte & PTE_G) != 0,
                PAGE_4K,
                0,
                false,
            );
        }
        if (pte & PTE_V) == 0 {
            return (WALK_FAULT, 0, 0, false, PAGE_4K, 0, false);
        }
        if (pte & PTE_W) != 0 && (pte & PTE_R) == 0 {
            return (WALK_FAULT, 0, 0, false, PAGE_4K, 0, false);
        }
        let user = (pte & PTE_U) != 0;
        if user {
            if is_dside {
                if cur_priv == 1 && !sum_ {
                    return (WALK_FAULT, 0, 0, false, PAGE_4K, 0, false);
                }
            } else if cur_priv == 1 {
                return (WALK_FAULT, 0, 0, false, PAGE_4K, 0, false);
            }
        } else if cur_priv == 0 {
            return (WALK_FAULT, 0, 0, false, PAGE_4K, 0, false);
        }
        if ptshift > 0 {
            let mask = (1u64.wrapping_shl(ptshift)).wrapping_sub(1);
            if (ppn & mask) != 0 {
                return (WALK_FAULT, 0, 0, false, PAGE_4K, 0, false);
            }
        }
        let vpn = vaddr.wrapping_shr(12);
        let shift_mask = if ptshift > 0 {
            !((1u64.wrapping_shl(ptshift)).wrapping_sub(1))
        } else {
            !0u64
        };
        let low_mask = if ptshift > 0 {
            (1u64.wrapping_shl(ptshift)).wrapping_sub(1)
        } else {
            0
        };
        let base_ppn = (ppn & shift_mask) | (vpn & low_mask);
        let paddr = base_ppn.wrapping_shl(12) | (vaddr & 0xFFF);
        let perm = (pte.wrapping_shr(1) & 0x7) as u8;
        let global = (pte & PTE_G) != 0;
        let size = if level == 0 {
            PAGE_4K
        } else if level == 1 {
            PAGE_2M
        } else {
            PAGE_1G
        };
        let pbmt = (pte.wrapping_shr(61) & 0x3) as u8;
        (WALK_LEAF, paddr, perm, global, size, pbmt, user)
    }

    /// Store fault class: store, atomic write, and cache
    /// block maintenance answer the store codes (spec
    /// section 4.11). Permission and dirty-bit need name
    /// their own predicates; this class names codes only.
    pub fn is_store_class(cmd: u8) -> bool {
        cmd == MMU_CMD_ST || cmd == MMU_CMD_ATOM_W || cmd == MMU_CMD_CBO_M
    }

    /// Permission class equality for waiter fault sharing
    /// (spec section 4.5): load, store or atomic write,
    /// and cache block maintenance check different bits,
    /// so a primary permission fault answers a waiter of
    /// its own class only; load-execute is its own class
    /// too. Another class re-queues and
    /// walks to its own outcome.
    pub fn same_perm_class(a: u8, b: u8) -> bool {
        let class_a = match a {
            MMU_CMD_ST | MMU_CMD_ATOM_W => 1u8,
            MMU_CMD_CBO_M => 2,
            MMU_CMD_LD_X => 3,
            _ => 0,
        };
        let class_b = match b {
            MMU_CMD_ST | MMU_CMD_ATOM_W => 1u8,
            MMU_CMD_CBO_M => 2,
            MMU_CMD_LD_X => 3,
            _ => 0,
        };
        class_a == class_b
    }

    pub fn fill_vmid(hgatp: u64, two_stage: bool) -> u16 {
        if two_stage {
            (hgatp.wrapping_shr(44) & 0x3FFF) as u16
        } else {
            0
        }
    }

    pub fn same_miss_key_d(a: &TranslateReq, b: &TranslateReq) -> bool {
        a.vaddr.wrapping_shr(12) == b.vaddr.wrapping_shr(12)
            && a.satp == b.satp
            && a.vsatp == b.vsatp
            && a.hgatp == b.hgatp
            && a.cur_priv == b.cur_priv
            && a.mprv == b.mprv
            && a.mpp == b.mpp
            && a.v == b.v
            && a.force_virt == b.force_virt
            && a.menvcfg_pbmt == b.menvcfg_pbmt
            && a.henvcfg_pbmt == b.henvcfg_pbmt
            && a.sum == b.sum
            && a.mxr == b.mxr
            && a.vs_sum == b.vs_sum
            && a.vs_mxr == b.vs_mxr
            && a.spvp == b.spvp
            && a.mpv == b.mpv
    }

    pub fn same_miss_key_i(a: &ITLBReq, b: &ITLBReq) -> bool {
        a.vaddr.wrapping_shr(12) == b.vaddr.wrapping_shr(12)
            && a.satp == b.satp
            && a.vsatp == b.vsatp
            && a.hgatp == b.hgatp
            && a.cur_priv == b.cur_priv
            && a.v == b.v
            && a.force_virt == b.force_virt
            && a.menvcfg_pbmt == b.menvcfg_pbmt
            && a.henvcfg_pbmt == b.henvcfg_pbmt
    }

    pub fn entry_range(e: &TLBEntry) -> (u64, u64) {
        let sh = size_shift(e.size);
        let lo = e.vtag.wrapping_shl(12) & !((1u64.wrapping_shl(sh)).wrapping_sub(1));
        let hi = lo.wrapping_add(1u64.wrapping_shl(sh)).wrapping_sub(1);
        (lo, hi)
    }

    pub fn scope_overlap(a: &TLBEntry, b: &TLBEntry) -> bool {
        if a.kind != b.kind {
            return false;
        }
        if !(a.global || b.global || a.asid == b.asid) {
            return false;
        }
        let a_comb = is_combined(a.combined, a.vmid);
        let b_comb = is_combined(b.combined, b.vmid);
        if a_comb && b_comb && a.vmid != b.vmid {
            return false;
        }
        let (a_lo, a_hi) = entry_range(a);
        let (b_lo, b_hi) = entry_range(b);
        a_lo <= b_hi && b_lo <= a_hi
    }

    pub fn evict_overlap<const N: usize>(entries: &mut [TLBEntry; N], new: &TLBEntry) {
        let mut i = 0;
        while i < N {
            if entries[i].valid && scope_overlap(&entries[i], new) {
                entries[i].valid = false;
            }
            i += 1;
        }
    }

    /// Fault code by taxonomy class (spec section 4.11): class 0
    /// page, 1 guest page, 2 access.
    pub fn fault_class_code(class: u8, is_i: bool, cmd: u8) -> u16 {
        match class {
            1 => guest_fault_code(is_i, cmd),
            2 | 3 => access_fault_code(is_i, cmd),
            _ => page_fault_code(is_i, cmd),
        }
    }

    /// Walk cache array index: one array per stage (0 first, 1
    /// virtual supervisor, 2 guest) and pointer level (2, 1).
    pub fn wc_array(stage: u8, level: u8) -> usize {
        (stage as usize) * 2 + (2 - level.min(2)) as usize
    }

    /// Walk cache key prefix: address bits above the covered range.
    pub fn wc_prefix(addr: u64, level: u8) -> u64 {
        addr.wrapping_shr(12u32.wrapping_add((level as u32).wrapping_mul(9)))
    }

    /// Walk cache identity match. A first-stage pointer matches its
    /// address-space identity; a virtual-supervisor pointer matches
    /// both identities; a guest pointer matches the virtual-machine
    /// identity. A global pointer matches each identity of its
    /// stage (spec section 4.2). Stages never alias.
    pub fn wc_matches(
        e: &WalkCacheEntry,
        stage: u8,
        level: u8,
        prefix: u64,
        asid: u16,
        vmid: u16,
    ) -> bool {
        if !e.valid || e.stage != stage || e.level != level || e.prefix != prefix {
            return false;
        }
        match stage {
            0 => e.global || e.asid == asid,
            1 => (e.global || e.asid == asid) && e.vmid == vmid,
            _ => e.global || e.vmid == vmid,
        }
    }

    /// Walk cache fill scope overlap: two pointers of one
    /// stage, level, and prefix whose identity scopes
    /// intersect must not stand together, or one lookup
    /// matches both. The fill evicts each intersecting
    /// pointer first, as the array fills do (section 4.12).
    pub fn wc_scope_overlap(
        e: &WalkCacheEntry,
        stage: u8,
        level: u8,
        prefix: u64,
        asid: u16,
        vmid: u16,
        global: bool,
    ) -> bool {
        if !e.valid || e.stage != stage || e.level != level || e.prefix != prefix {
            return false;
        }
        match stage {
            0 => global || e.global || e.asid == asid,
            1 => e.vmid == vmid && (global || e.global || e.asid == asid),
            _ => global || e.global || e.vmid == vmid,
        }
    }

    pub fn walk_cmd(w: &WalkState) -> u8 {
        if w.is_i {
            MMU_CMD_LD
        } else {
            w.dreq.cmd
        }
    }
    pub fn walk_hade_m(w: &WalkState) -> bool {
        if w.is_i {
            w.ireq.hade_m
        } else {
            w.dreq.hade_m
        }
    }
    pub fn walk_hade_h(w: &WalkState) -> bool {
        if w.is_i {
            w.ireq.hade_h
        } else {
            w.dreq.hade_h
        }
    }
    pub fn walk_menvcfg_pbmt(w: &WalkState) -> bool {
        if w.is_i {
            w.ireq.menvcfg_pbmt
        } else {
            w.dreq.menvcfg_pbmt
        }
    }
    pub fn walk_henvcfg_pbmt(w: &WalkState) -> bool {
        if w.is_i {
            w.ireq.henvcfg_pbmt
        } else {
            w.dreq.henvcfg_pbmt
        }
    }
    /// Svpbmt stage enable (spec section 4.8): the first and
    /// guest stages take menvcfg.PBMTE; the virtual-
    /// supervisor stage takes both bits, as the Sail
    /// `pte_is_invalid` clause and `read_henvcfg` state it.
    pub fn stage_pbmte(w: &WalkState, stage: u8) -> bool {
        if stage == 1 {
            walk_menvcfg_pbmt(w) && walk_henvcfg_pbmt(w)
        } else {
            walk_menvcfg_pbmt(w)
        }
    }
    /// A cached entry whose folded PBMT value the presented
    /// gate may refuse: nonzero while menvcfg.PBMTE is clear,
    /// or nonzero on a combined entry while henvcfg.PBMTE is
    /// clear. The folded value names no source stage, so a
    /// refused hit is a miss and the walk re-checks each
    /// stage leaf in its own taxonomy (spec section 4.8).
    pub fn pbmt_hit_refused(
        pbmt: u8,
        two_stage: bool,
        menvcfg_pbmt: bool,
        henvcfg_pbmt: bool,
    ) -> bool {
        pbmt != 0 && (!menvcfg_pbmt || (two_stage && !henvcfg_pbmt))
    }
    /// Park a fault with its taxonomy class and tail fields.
    /// Class 0 is page, 1 is guest page, 2 is access in the
    /// original class, 3 is access in a fixed implicit class
    /// (the code stands in `park_code`). A zero second
    /// address carries a zero instruction value: an implicit
    /// denial at a guest address below 4 writes no
    /// pseudoinstruction (spec section 4.11).
    pub fn park_fault(w: &mut WalkState, class: u8, addr2: u64, inst: u64) {
        w.park_kind = 2;
        w.park_class = class;
        w.park_fault_access = class >= 2;
        w.park_code = fault_class_code(class, w.is_i, walk_cmd(w));
        w.park_addr2 = addr2;
        w.park_inst = if addr2 == 0 { 0 } else { inst };
    }
    /// Park a guest page fault for guest address `gpa`: the
    /// second address is the guest address shifted right
    /// two, and an implicit purpose names its
    /// pseudoinstruction, a fetch read or an update store
    /// (spec section 4.11). The final purpose writes zero.
    pub fn park_guest_fault(w: &mut WalkState, gpa: u64, implicit: u8) {
        let inst = match implicit {
            1 => 0x3000,
            2 => 0x3020,
            _ => 0,
        };
        park_fault(w, 1, gpa.wrapping_shr(2), inst);
    }
    /// Park an access fault of an implicit access: the code
    /// follows the implicit class, a load for a table fetch
    /// and a store for an update, never the original class
    /// (spec section 4.11). The tail fields are zero. Each
    /// waiter answers this same code.
    pub fn park_implicit_access(w: &mut WalkState, is_store: bool) {
        park_fault(w, 3, 0, 0);
        w.park_code = if is_store { 7 } else { 5 };
    }
    /// Start a guest-stage translation of `gpa` for `implicit`
    /// purpose (0 final, 1 table fetch, 2 A/D store). The
    /// guest stage is Sv39x4 (spec sections 4.1, 4.9): the
    /// guest address is 41 bits, and a guest address with a
    /// bit at or above bit 41 is a guest page fault here,
    /// before any table read or cached row can alias it into
    /// the low range. The root table is 16 KiB aligned, so
    /// the low two root page-number bits name no offset and
    /// clear from the base.
    pub fn start_guest(w: &mut WalkState, implicit: u8, gpa: u64) {
        w.stage = 2;
        w.implicit = implicit;
        w.gpa = gpa;
        w.g_global = false;
        w.level = 2;
        w.ptbase = ((w.hgatp & 0x0FFF_FFFF_FFFF) & !0x3u64).wrapping_shl(12);
        w.l2g_done = false;
        w.wc_done = false;
        w.timer = 2;
        if gpa.wrapping_shr(41) != 0 {
            park_guest_fault(w, gpa, implicit);
        }
    }
    fn start_vs_cas(w: &mut WalkState, paddr: u64) {
        let mut mask = 0u64;
        if !w.vs_a {
            mask |= PTE_A;
        }
        if !w.is_i && needs_dirty(w.dreq.cmd) && !w.vs_d {
            mask |= PTE_D;
        }
        w.leaf_pte = w.vs_leaf_pte;
        w.leaf_pte_paddr = paddr;
        w.leaf_new_pte = w.vs_leaf_pte | mask;
        w.ad_mask = mask;
        w.ad_stage = 1;
        w.ad_next = 0;
        w.ad_pending = true;
    }
    /// Fold both stage leaves into the combined entry fields and
    /// decide the A/D update sequence (spec sections 4.9, 4.10).
    /// Guest compare-and-swap runs first; the virtual-supervisor
    /// update follows as an implicit store. A shortage without
    /// delegation faults: accessed shortage faults each requester,
    /// dirty shortage faults store-class requesters and fills
    /// dirty-clear for load waiters.
    pub fn combine_and_ad(w: &mut WalkState) {
        w.leaf_perm = w.vs_perm & w.g_perm;
        w.leaf_user = w.vs_user && w.g_user;
        // Global fold (spec sections 4.2, 4.9): the entry
        // global bit governs address-space matching, so the
        // virtual-supervisor stage alone names it. The
        // virtual-machine identity binds a combined entry in
        // each case, so the guest global bit folds no entry
        // bit; a bare virtual-supervisor stage is global.
        w.leaf_global = w.vs_global;
        w.leaf_size = w.vs_size.min(w.g_size);
        // Svpbmt fold (spec section 4.9): a nonzero
        // virtual-supervisor value overrides the guest value;
        // a zero virtual-supervisor value takes the guest
        // value. The fold is a select, never a bitwise OR:
        // NC in one stage and IO in the other must not form
        // the reserved value 3.
        w.leaf_pbmt = if w.vs_pbmt != 0 { w.vs_pbmt } else { w.g_pbmt };
        w.leaf_a = w.vs_a && w.g_a;
        w.leaf_d = w.vs_d && w.g_d;
        let is_store = !w.is_i && needs_dirty(w.dreq.cmd);
        let need_a = !w.leaf_a;
        let need_d = is_store && !w.leaf_d;
        let vs_short = (need_a && !w.vs_a) || (need_d && !w.vs_d);
        let g_short = (need_a && !w.g_a) || (need_d && !w.g_d);
        let g_bare = (w.hgatp.wrapping_shr(60) & 0xF) == 0;
        if need_a && ((!w.vs_a && !walk_hade_h(w)) || (!w.g_a && !walk_hade_m(w))) {
            if !w.vs_a {
                park_fault(w, 0, 0, 0);
            } else {
                // Guest shortage on the final guest address:
                // the tail names that address (section 4.11).
                let gpa = w.gpa;
                park_guest_fault(w, gpa, 0);
            }
            return;
        }
        if need_d && ((!w.vs_d && !walk_hade_h(w)) || (!w.g_d && !walk_hade_m(w))) {
            w.park_fill = true;
            if !w.vs_d {
                park_fault(w, 0, 0, 0);
            } else {
                let gpa = w.gpa;
                park_guest_fault(w, gpa, 0);
            }
            return;
        }
        if g_short && !g_bare {
            let mut mask = 0u64;
            if need_a && !w.g_a {
                mask |= PTE_A;
            }
            if need_d && !w.g_d {
                mask |= PTE_D;
            }
            w.leaf_pte = w.g_leaf_pte;
            w.leaf_pte_paddr = w.g_leaf_pte_paddr;
            w.leaf_new_pte = w.g_leaf_pte | mask;
            w.ad_mask = mask;
            w.ad_stage = 2;
            w.ad_next = if vs_short { 2 } else { 0 };
            w.ad_pending = true;
            return;
        }
        if vs_short {
            if g_bare {
                let paddr = w.vs_leaf_pte_gpa;
                start_vs_cas(w, paddr);
            } else {
                let gpa = w.vs_leaf_pte_gpa;
                start_guest(w, 2, gpa);
            }
            return;
        }
        w.park_kind = 1;
    }
    /// Guest permission for the implicit purpose in force:
    /// the final command, a table fetch read, or an A/D
    /// implicit store write (spec sections 4.9, 4.10). The
    /// guest row fill and the leaf check share this one
    /// predicate, so a denied guest leaf fills no row.
    pub fn guest_perm_ok(w: &WalkState) -> bool {
        let cmd = walk_cmd(w);
        match w.implicit {
            1 => w.g_perm & ITLB_PERM_R != 0,
            2 => w.g_perm & ITLB_PERM_W != 0,
            _ => {
                if w.is_i {
                    w.g_perm & ITLB_PERM_X != 0
                } else if cmd == MMU_CMD_LD_X {
                    w.g_perm & ITLB_PERM_X != 0
                } else if cmd == MMU_CMD_CBO_M {
                    // Guest stage, mstatus.MXR leg only.
                    w.g_perm & ITLB_PERM_R != 0
                        || (w.dreq.mxr && w.g_perm & ITLB_PERM_X != 0)
                        || w.g_perm & ITLB_PERM_W != 0
                } else if is_store_class(cmd) {
                    w.g_perm & ITLB_PERM_W != 0
                } else {
                    w.g_perm & ITLB_PERM_R != 0 || (w.dreq.mxr && w.g_perm & ITLB_PERM_X != 0)
                }
            }
        }
    }
    /// Guest leaf reached (walk or L2 guest row). Returns false
    /// only when an L2 row lacks A/D bits a delegated update must
    /// set: the caller then walks to reach the leaf entry.
    pub fn guest_leaf_done(w: &mut WalkState, from_l2: bool) -> bool {
        let cmd = walk_cmd(w);
        let perm_ok = guest_perm_ok(w);
        if !perm_ok {
            // Each purpose names its guest address in the
            // tail: the final address, the table address, or
            // the leaf entry address, each in `w.gpa`.
            let (gpa, implicit) = (w.gpa, w.implicit);
            park_guest_fault(w, gpa, implicit);
            return true;
        }
        if w.implicit == 0 {
            w.leaf_paddr = w.aux_paddr;
            if from_l2 {
                // A delegated A/D update needs the leaf entry.
                let is_store = !w.is_i && needs_dirty(cmd);
                let need_a = !(w.vs_a && w.g_a);
                let need_d = is_store && !(w.vs_d && w.g_d);
                let g_short = (need_a && !w.g_a) || (need_d && !w.g_d);
                if g_short && walk_hade_m(w) {
                    return false;
                }
            }
            combine_and_ad(w);
            return true;
        }
        // Implicit fetch needs accessed; implicit store needs both.
        let need_a = !w.g_a;
        let need_d = w.implicit == 2 && !w.g_d;
        if need_a || need_d {
            if !walk_hade_m(w) {
                let (gpa, implicit) = (w.gpa, w.implicit);
                park_guest_fault(w, gpa, implicit);
                return true;
            }
            if from_l2 {
                return false;
            }
            let mut mask = 0u64;
            if need_a {
                mask |= PTE_A;
            }
            if need_d {
                mask |= PTE_D;
            }
            w.leaf_pte = w.g_leaf_pte;
            w.leaf_pte_paddr = w.g_leaf_pte_paddr;
            w.leaf_new_pte = w.g_leaf_pte | mask;
            w.ad_mask = mask;
            w.ad_stage = 2;
            w.ad_next = if w.implicit == 1 { 1 } else { 4 };
            w.ad_pending = true;
            return true;
        }
        if w.implicit == 1 {
            w.stage = 1;
            w.ptbase = w.aux_paddr & !0xFFFu64;
            w.level = w.vs_level;
            w.timer = 2;
        } else {
            let paddr = w.aux_paddr;
            start_vs_cas(w, paddr);
        }
        true
    }
    /// Virtual-supervisor leaf reached: check permission, save the
    /// leaf, then translate its guest address in the guest stage.
    pub fn vs_leaf_done(w: &mut WalkState) {
        let cmd = walk_cmd(w);
        let perm_ok = if w.is_i {
            i_perm_ok(w.vs_perm, w.vs_user, w.ireq.cur_priv)
        } else {
            d_perm_ok(
                w.vs_perm,
                w.vs_user,
                d_eff_priv(&w.dreq),
                w.dreq.vs_sum,
                d_vs_mxr(&w.dreq),
                cmd,
            )
        };
        if !perm_ok {
            park_fault(w, 0, 0, 0);
            return;
        }
        if (w.hgatp.wrapping_shr(60) & 0xF) == 0 {
            w.g_perm = 7;
            w.g_user = true;
            w.g_global = true;
            w.g_size = PAGE_1G;
            w.g_pbmt = 0;
            w.g_a = true;
            w.g_d = true;
            w.leaf_paddr = w.vs_leaf_gpa;
            combine_and_ad(w);
        } else {
            let gpa = w.vs_leaf_gpa;
            start_guest(w, 0, gpa);
        }
    }
    /// Transition after a successful A/D compare-and-swap (or a
    /// re-read that finds the bits already set).
    pub fn ad_success_next(w: &mut WalkState) {
        match w.ad_next {
            1 => {
                w.stage = 1;
                w.ptbase = w.aux_paddr & !0xFFFu64;
                w.level = w.vs_level;
                w.timer = 2;
            }
            2 => {
                let gpa = w.vs_leaf_pte_gpa;
                start_guest(w, 2, gpa);
            }
            4 => {
                let paddr = w.aux_paddr;
                start_vs_cas(w, paddr);
            }
            _ => {
                w.leaf_a = w.vs_a && w.g_a;
                w.leaf_d = w.vs_d && w.g_d;
                if w.stage == 0 {
                    w.leaf_a = (w.leaf_new_pte & PTE_A) != 0;
                    w.leaf_d = (w.leaf_new_pte & PTE_D) != 0;
                }
                w.park_kind = 1;
            }
        }
    }

    /// Root a granted walk. A guest request never walks the
    /// first-stage tables (section 4.9): a virtualized walk roots
    /// at the virtual-supervisor tables, or at the guest tables
    /// when the virtual-supervisor root is bare.
    pub fn grant_root(w: &mut WalkState) {
        w.leaf_global = false;
        w.vs_global = false;
        w.g_global = false;
        if !w.two_stage {
            w.stage = 0;
            let root = if w.is_i { w.ireq.satp } else { w.dreq.satp };
            w.ptbase = (root & 0x0FFF_FFFF_FFFF).wrapping_shl(12);
            w.level = 2;
        } else if (w.vsatp.wrapping_shr(60) & 0xF) == 0 {
            w.vs_perm = 7;
            w.vs_user = true;
            w.vs_global = true;
            w.vs_size = PAGE_1G;
            w.vs_pbmt = 0;
            w.vs_a = true;
            w.vs_d = true;
            let gpa = if w.is_i { w.ireq.vaddr } else { w.dreq.vaddr };
            start_guest(w, 0, gpa);
            w.timer = 2;
        } else {
            w.stage = 1;
            w.vs_level = 2;
            w.vs_table_gpa = (w.vsatp & 0x0FFF_FFFF_FFFF).wrapping_shl(12);
            w.ptbase = 0;
            w.level = 2;
        }
    }

    /// Fence scope test for one entry (spec sections 3.5,
    /// 4.13). `kind` is 0 single-stage, 1 combined, 2
    /// guest-stage; `lo..hi` is the entry range in its tag
    /// space, guest virtual for a combined entry and guest
    /// physical for a guest-stage entry. A guest fence
    /// address scope names a guest physical address, which a
    /// combined entry does not carry, so the address scope
    /// over-invalidates combined entries: it does not narrow
    /// their kill. The virtual-machine scope still applies.
    /// A guest-stage entry tests the address exactly.
    pub fn fence_in_scope(
        form: u8,
        scope: &MMUFenceScope,
        vmid: u16,
        global: bool,
        asid: u16,
        lo: u64,
        hi: u64,
        kind: u8,
    ) -> bool {
        if form == 3 {
            // External invalidation kills each entry (section 4.14).
            return true;
        }
        if form == MMU_FENCE_SFENCE_VMA {
            if kind != 0 {
                return false;
            }
        } else if kind == 0 {
            return false;
        }
        if let Some(addr) = scope.addr {
            let widened = form == 2 && kind == 1;
            if !widened && !(lo <= addr && addr <= hi) {
                return false;
            }
        }
        if let Some(fa) = scope.asid {
            if global || asid != fa {
                return false;
            }
        }
        if let Some(fv) = scope.vmid {
            if vmid != fv {
                return false;
            }
        }
        true
    }
}

#[cl_component]
pub struct MMUCL<
    const DTLBEntries: usize = 64,
    const ITLBEntries: usize = 16,
    const WalkCacheEntriesPerLevel: usize = 32,
    const L2Sets: usize = 256,
    const L2Ways: usize = 8,
    const NumWalkers: usize = 4,
    const MissQueueDepth: usize = 8,
    const RespQueueDepth: usize = 16,
    const DTLBWays: usize = 4,
    const DTLBBanks: usize = 8,
    const ITLBWays: usize = 4,
    const L2Banks: usize = 2,
    const L2ReqPerCycle: usize = 2,
    const DTLBPorts: usize = 7,
    const WalkCacheLookupsPerCycle: usize = 1,
    const NT: usize = MAX_THREADS,
    const LANES: usize = ITLB_LANES,
    // Derived set counts, carried as construction-checked
    // values so the PLRU arrays size by set with no dead
    // tail (spec sections 2 and 6). Not configuration
    // inputs: construction refuses a value that differs
    // from entries / ways.
    const DTLBSets: usize = 16,
    const ITLBSets: usize = 4,
> {
    #[state(default = [TLB_ENTRY_EMPTY; DTLBEntries])]
    pub state_dtlb: [TLBEntry; DTLBEntries],
    /// Tree-PLRU bits per DTLB set (indexed by set).
    #[state(default = [0; DTLBSets])]
    pub state_dtlb_plru: [u8; DTLBSets],

    #[state(default = [TLB_ENTRY_EMPTY; ITLBEntries])]
    pub state_itlb: [TLBEntry; ITLBEntries],
    #[state(default = [0; ITLBSets])]
    pub state_itlb_plru: [u8; ITLBSets],

    /// Last-page micro-TLB, one entry per data lane (section 4.4).
    #[state(default = [LAST_PAGE_EMPTY; DTLBPorts])]
    pub state_last_d: [LastPageEntry; DTLBPorts],
    #[state(default = LAST_PAGE_EMPTY)]
    pub state_last_i: LastPageEntry,

    /// Walk cache: one array per stage and pointer level
    /// (section 4.7), precomputed round-robin victim per array.
    #[state(default = [[WALK_CACHE_ENTRY_EMPTY; WalkCacheEntriesPerLevel]; 6])]
    pub state_wc: [[WalkCacheEntry; WalkCacheEntriesPerLevel]; 6],
    #[state(default = [0; 6])]
    pub state_wc_victim: [u8; 6],

    #[state(default = [[false; L2Ways]; L2Sets])]
    pub state_l2_valid: [[bool; L2Ways]; L2Sets],
    #[state(default = [[0; L2Ways]; L2Sets])]
    pub state_l2_base: [[u64; L2Ways]; L2Sets],
    #[state(default = [[PAGE_4K; L2Ways]; L2Sets])]
    pub state_l2_size: [[u8; L2Ways]; L2Sets],
    #[state(default = [[0; L2Ways]; L2Sets])]
    pub state_l2_ppn: [[u64; L2Ways]; L2Sets],
    #[state(default = [[0; L2Ways]; L2Sets])]
    pub state_l2_perm: [[u8; L2Ways]; L2Sets],
    #[state(default = [[0; L2Ways]; L2Sets])]
    pub state_l2_vs_perm: [[u8; L2Ways]; L2Sets],
    #[state(default = [[false; L2Ways]; L2Sets])]
    pub state_l2_user: [[bool; L2Ways]; L2Sets],
    #[state(default = [[0; L2Ways]; L2Sets])]
    pub state_l2_pbmt: [[u8; L2Ways]; L2Sets],
    #[state(default = [[0; L2Ways]; L2Sets])]
    pub state_l2_asid: [[u16; L2Ways]; L2Sets],
    #[state(default = [[0; L2Ways]; L2Sets])]
    pub state_l2_vmid: [[u16; L2Ways]; L2Sets],
    #[state(default = [[false; L2Ways]; L2Sets])]
    pub state_l2_global: [[bool; L2Ways]; L2Sets],
    #[state(default = [[false; L2Ways]; L2Sets])]
    pub state_l2_a: [[bool; L2Ways]; L2Sets],
    #[state(default = [[false; L2Ways]; L2Sets])]
    pub state_l2_d: [[bool; L2Ways]; L2Sets],
    #[state(default = [[0; L2Ways]; L2Sets])]
    pub state_l2_kind: [[u8; L2Ways]; L2Sets],
    #[state(default = [[0; L2Ways]; L2Sets])]
    pub state_l2_allow: [[u16; L2Ways]; L2Sets],
    /// Tree-PLRU bits per L2 set.
    #[state(default = [0; L2Sets])]
    pub state_l2_plru: [u8; L2Sets],

    #[state(default = [WALK_STATE_EMPTY; NumWalkers])]
    pub state_walkers: [WalkState; NumWalkers],
    #[state(default = [QUEUED_MISS_EMPTY; MissQueueDepth])]
    pub state_missq_d: [QueuedMiss; MissQueueDepth],
    #[state(default = 0)]
    pub state_missq_d_head: usize,
    #[state(default = 0)]
    pub state_missq_d_count: usize,
    #[state(default = [QUEUED_MISS_EMPTY; MissQueueDepth])]
    pub state_missq_i: [QueuedMiss; MissQueueDepth],
    #[state(default = 0)]
    pub state_missq_i_head: usize,
    #[state(default = 0)]
    pub state_missq_i_count: usize,
    #[state(default = 0)]
    pub state_rr_side: usize,

    #[state(default = [TRANSLATE_RESULT_EMPTY; RespQueueDepth])]
    pub state_d_resp: [TranslateResult; RespQueueDepth],
    #[state(default = 0)]
    pub state_d_resp_head: usize,
    #[state(default = 0)]
    pub state_d_resp_count: usize,

    #[state(default = [0; RespQueueDepth])]
    pub state_d_resp_gen: [u64; RespQueueDepth],
    #[state(default = [false; RespQueueDepth])]
    pub state_d_resp_ident: [bool; RespQueueDepth],
    #[state(default = [0; RespQueueDepth])]
    pub state_d_resp_tid: [usize; RespQueueDepth],
    #[state(default = [ITLB_RESP_EMPTY; RespQueueDepth])]
    pub state_i_resp: [ITLBResp; RespQueueDepth],
    #[state(default = [0; RespQueueDepth])]
    pub state_i_resp_gen: [u64; RespQueueDepth],
    #[state(default = [false; RespQueueDepth])]
    pub state_i_resp_ident: [bool; RespQueueDepth],
    #[state(default = [0; RespQueueDepth])]
    pub state_i_resp_tid: [usize; RespQueueDepth],
    #[state(default = 0)]
    pub state_i_resp_head: usize,
    #[state(default = 0)]
    pub state_i_resp_count: usize,

    #[state(default = 0)]
    pub state_fence_gen: u64,
    /// Platform access check enable (MMU spec sections 2
    /// and 3.2). Construction-time state, default off.
    /// When on, an access outside the platform map
    /// answers an access fault: main memory read, write,
    /// and fetch; the MMIO range read and write; the
    /// device-tree range read only. The Sail cosimulation
    /// testbench turns it on. Reset restores off.
    #[state(default = false)]
    pub pma_check_en: bool,
    /// PMA region table for `memory_type` classification
    /// (LSQ Block sections 2.5 and 5.2). Construction-time
    /// state like `pma_check_en`. The construction
    /// default covers all physical memory as cacheable
    /// Memory. The composed core injects the platform
    /// table at build. A testbench can replace the table
    /// after construction. Reset restores the default.
    /// The step delta does not carry it.
    #[state(default = PMA_TABLE_DEFAULT)]
    pub pma_regions: PmaTable,
    #[state(default = false)]
    pub state_fence_active: bool,
    #[state(default = MMU_FENCE_SFENCE_VMA)]
    pub state_fence_form: u8,
    #[state(default = MMUFenceScope { addr: None, asid: None, vmid: None })]
    pub state_fence_scope: MMUFenceScope,
    #[state(default = 0)]
    pub state_fence_phase: u8,
    #[state(default = 0)]
    pub state_fence_idx: usize,
    /// Held data requests: bank-conflict losers and backpressured
    /// lanes, oldest first, retry each cycle. Never dropped.
    #[state(default = [TRANSLATE_REQ_EMPTY; DTLBPorts])]
    pub state_d_hold_req: [TranslateReq; DTLBPorts],
    #[state(default = [0; DTLBPorts])]
    pub state_d_hold_gen: [u64; DTLBPorts],
    #[state(default = [0; DTLBPorts])]
    pub state_d_hold_tlbi_gen: [u64; DTLBPorts],
    #[state(default = [0; DTLBPorts])]
    pub state_d_hold_lane: [u8; DTLBPorts],
    #[state(default = 0)]
    pub state_d_hold_count: usize,
    #[state(default = false)]
    pub state_i_hold_valid: bool,
    #[state(default = ITLB_REQ_EMPTY)]
    pub state_i_hold_req: ITLBReq,
    #[state(default = 0)]
    pub state_i_hold_gen: u64,
    #[state(default = 0)]
    pub state_i_hold_tlbi_gen: u64,
    #[state(default = [MMU_PL2_RESP_EMPTY; RespQueueDepth])]
    pub state_pl2_hold: [MMUPL2Resp; RespQueueDepth],
    #[state(default = 0)]
    pub state_pl2_hold_count: usize,
    #[state(default = [MMU_AD_RESP_EMPTY; RespQueueDepth])]
    pub state_ad_hold: [MMUADResp; RespQueueDepth],
    #[state(default = 0)]
    pub state_ad_hold_count: usize,
    /// External invalidation per thread (section 4.14): generation
    /// stamped on requests, gate while active, sweep ownership.
    #[state(default = [0; NT])]
    pub state_tlbi_gen: [u64; NT],
    #[state(default = [false; NT])]
    pub state_tlbi_active: [bool; NT],
    #[state(default = [false; NT])]
    pub state_tlbi_notice_pending: [bool; NT],
    #[state(default = false)]
    pub state_tlbi_sweep_active: bool,
    #[state(default = 0)]
    pub state_tlbi_sweep_tid: usize,
    #[state(default = [false; NT])]
    pub state_tlbi_done_pending: [bool; NT],

    #[pending(vis = bypass)]
    pending_dreq: PendingBatch<(TranslateReq, u64, u64), DTLBPorts>,
    #[pending(vis = bypass)]
    pending_ireq: Pending<(ITLBReq, u64, u64)>,
    #[pending(vis = bypass)]
    pending_ireq2: Pending<(ITLBReq, u64, u64)>,
    #[pending(vis = bypass)]
    pending_fence: Pending<MMUFence>,
    #[pending(vis = bypass)]
    pending_tlbi_notice: PendingBatch<usize, 4>,
    #[pending(vis = bypass)]
    pending_pl2_resps: PendingBatch<MMUPL2Resp, NumWalkers>,
    #[pending(vis = bypass)]
    pending_ad_resps: PendingBatch<MMUADResp, NumWalkers>,

    #[pending]
    next_d_pop: Pending<usize>,
    #[pending]
    next_i_pop: Pending<usize>,
    #[pending]
    next_step: Pending<
        MMUStepDelta<
            DTLBEntries,
            ITLBEntries,
            WalkCacheEntriesPerLevel,
            L2Sets,
            L2Ways,
            NumWalkers,
            MissQueueDepth,
            RespQueueDepth,
            DTLBPorts,
            NT,
            DTLBSets,
            ITLBSets,
        >,
    >,

    #[caller]
    pub translate_result: Caller<TranslateResult, ()>,
    #[caller]
    pub itlb_resp: Caller<ITLBResp, ()>,
    /// Slice 3 second instruction response lane (LANES=2 only).
    #[caller]
    pub itlb_resp2: Caller<ITLBResp, ()>,
    #[caller]
    pub mmu_pl2_req: Caller<MMUPL2Req, ()>,
    #[caller]
    pub mmu_pl2_ad_write: Caller<MMUADWrite, ()>,
    /// Sweep-done report to the TLBI controller, by thread.
    #[caller]
    pub mmu_tlbi_sweep_done: Caller<usize, ()>,
}

impl<
        const DTLBEntries: usize,
        const ITLBEntries: usize,
        const WalkCacheEntriesPerLevel: usize,
        const L2Sets: usize,
        const L2Ways: usize,
        const NumWalkers: usize,
        const MissQueueDepth: usize,
        const RespQueueDepth: usize,
        const DTLBWays: usize,
        const DTLBBanks: usize,
        const ITLBWays: usize,
        const L2Banks: usize,
        const L2ReqPerCycle: usize,
        const DTLBPorts: usize,
        const WalkCacheLookupsPerCycle: usize,
        const NT: usize,
        const LANES: usize,
        const DTLBSets: usize,
        const ITLBSets: usize,
    >
    MMUCL<
        DTLBEntries,
        ITLBEntries,
        WalkCacheEntriesPerLevel,
        L2Sets,
        L2Ways,
        NumWalkers,
        MissQueueDepth,
        RespQueueDepth,
        DTLBWays,
        DTLBBanks,
        ITLBWays,
        L2Banks,
        L2ReqPerCycle,
        DTLBPorts,
        WalkCacheLookupsPerCycle,
        NT,
        LANES,
        DTLBSets,
        ITLBSets,
    >
{
    pub fn construct() -> Self {
        // Spec section 2 construction refusals. Each message
        // names the spec parameter. Derived widths bound two
        // values: the walk cache victim index is one byte, and
        // each bank mask is one 64-bit word.
        assert!(
            DTLBWays == 2 || DTLBWays == 4 || DTLBWays == 8,
            "DTLBWays is 2, 4, or 8"
        );
        assert!(
            ITLBWays == 2 || ITLBWays == 4 || ITLBWays == 8,
            "ITLBWays is 2, 4, or 8"
        );
        assert!(
            L2Ways == 2 || L2Ways == 4 || L2Ways == 8,
            "L2Ways is 2, 4, or 8"
        );
        assert!(
            DTLBEntries >= DTLBWays && DTLBEntries % DTLBWays == 0,
            "DTLBEntries is a multiple of DTLBWays and at least DTLBWays"
        );
        assert!(
            ITLBEntries >= ITLBWays && ITLBEntries % ITLBWays == 0,
            "ITLBEntries is a multiple of ITLBWays and at least ITLBWays"
        );
        let d_sets = DTLBEntries / DTLBWays;
        let i_sets = ITLBEntries / ITLBWays;
        assert!(
            d_sets.is_power_of_two(),
            "DTLBEntries / DTLBWays set count is a power of two"
        );
        assert!(
            i_sets.is_power_of_two(),
            "ITLBEntries / ITLBWays set count is a power of two"
        );
        assert!(L2Sets.is_power_of_two(), "L2Sets is a power of two");
        assert!(
            DTLBBanks.is_power_of_two() && DTLBBanks >= 1 && DTLBBanks <= d_sets,
            "DTLBBanks is a power of two from 1 to the data set count"
        );
        assert!(
            L2Banks.is_power_of_two() && L2Banks >= 1 && L2Banks <= L2Sets,
            "L2Banks is a power of two from 1 to L2Sets"
        );
        assert!(
            DTLBBanks <= 64 && L2Banks <= 64,
            "DTLBBanks and L2Banks fit the 64-bit bank mask"
        );
        assert!((1..=7).contains(&L2ReqPerCycle), "L2ReqPerCycle 1..=7");
        assert!((1..=8).contains(&NumWalkers), "NumWalkers 1..=8");
        assert!(
            (1..=16).contains(&DTLBPorts),
            "DTLBPorts 1..=16"
        );
        assert!(
            MissQueueDepth >= NumWalkers,
            "MissQueueDepth >= NumWalkers"
        );
        assert!(
            RespQueueDepth >= DTLBPorts + 1,
            "RespQueueDepth >= DTLBPorts + 1"
        );
        assert!(
            WalkCacheEntriesPerLevel >= 1 && WalkCacheEntriesPerLevel <= 256,
            "WalkCacheEntriesPerLevel 1..=256 (one-byte victim index)"
        );
        assert!(
            WalkCacheLookupsPerCycle >= 1,
            "WalkCacheLookupsPerCycle >= 1"
        );
        assert!(NT >= 1, "MMU NT >= 1");
        assert!(LANES == 1 || LANES == 2, "MMUCL: LANES ({LANES}) must be 1 or 2 (maxFetchReqPerCycle)");
        assert!(
            DTLBSets == DTLBEntries / DTLBWays,
            "DTLBSets is the derived data set count DTLBEntries / DTLBWays"
        );
        assert!(
            ITLBSets == ITLBEntries / ITLBWays,
            "ITLBSets is the derived instruction set count ITLBEntries / ITLBWays"
        );
        Self::cl_new()
    }
}

#[cl_impl]
impl<
        const DTLBEntries: usize,
        const ITLBEntries: usize,
        const WalkCacheEntriesPerLevel: usize,
        const L2Sets: usize,
        const L2Ways: usize,
        const NumWalkers: usize,
        const MissQueueDepth: usize,
        const RespQueueDepth: usize,
        const DTLBWays: usize,
        const DTLBBanks: usize,
        const ITLBWays: usize,
        const L2Banks: usize,
        const L2ReqPerCycle: usize,
        const DTLBPorts: usize,
        const WalkCacheLookupsPerCycle: usize,
        const NT: usize,
        const LANES: usize,
        const DTLBSets: usize,
        const ITLBSets: usize,
    >
    MMUCL<
        DTLBEntries,
        ITLBEntries,
        WalkCacheEntriesPerLevel,
        L2Sets,
        L2Ways,
        NumWalkers,
        MissQueueDepth,
        RespQueueDepth,
        DTLBWays,
        DTLBBanks,
        ITLBWays,
        L2Banks,
        L2ReqPerCycle,
        DTLBPorts,
        WalkCacheLookupsPerCycle,
        NT,
        LANES,
        DTLBSets,
        ITLBSets,
    >
{
    /// Data lanes: up to `DTLBPorts` requests present in one cycle
    /// (spec sections 3.1/4.3). Held lanes keep their slots, so a
    /// full hold queue backpressures new presentation.
    /// Acceptance needs a response credit and miss queue
    /// space: a full response queue or a full miss queue
    /// lowers the ready level and the requester re-presents
    /// (spec section 4.16). The ready level names the queue
    /// state at presentation, so a seven-lane hit burst
    /// still accepts in one cycle (section 4.3); work
    /// accepted past the queue space holds in the hold
    /// queue and never drops (section 4.16).
    #[callee(
        rdy = self.pending_dreq.len() + self.state_d_hold_count < DTLBPorts
            && self.state_d_resp_count < RespQueueDepth
            && self.state_missq_d_count < MissQueueDepth,
        vis = bypass
    )]
    pub fn translate_req(&mut self, req: TranslateReq) {
        // A non-canonical address is no protocol violation:
        // intake page-faults it in the access class (spec
        // sections 3.1, 4.1). The root-mode assert below
        // scopes to operative roots only.
        let forced = pure::d_forced(&req);
        // Protocol assert (spec section 4.1): the operative root
        // mode is bare or Sv39, a virtual-supervisor root mode
        // is bare or Sv39, and a guest root mode is bare or
        // Sv39x4. A root that does not name this
        // regime carries no requirement: machine privilege
        // identity-translates with satp inoperative, and the guest
        // roots are inoperative outside a virtualized request.
        if forced {
            assert!(
                pure::root_mode_ok(req.vsatp) && pure::root_mode_ok(req.hgatp),
                "MMU translate_req guest roots mode is not bare or Sv39/Sv39x4"
            );
        } else if pure::d_eff_priv(&req) != 3 {
            assert!(
                pure::root_mode_ok(req.satp),
                "MMU translate_req satp mode is not bare or Sv39"
            );
        }
        // Stamp the registered generation only: reading the fence
        // pending slot here would close a combinational cycle
        // through the fence producer. A translated request in the
        // fence presentation cycle is pre-fence and epoch-kills.
        let tlbi_gen = if req.tid < NT {
            self.state_tlbi_gen[req.tid]
        } else {
            0
        };
        self.pending_dreq
            .push((req, self.state_fence_gen, tlbi_gen));
    }

    #[callee(rdy = !self.pending_ireq.valid() && !self.state_i_hold_valid, vis = bypass)]
    pub fn itlb_req(&mut self, req: ITLBReq) {
        let forced = req.v || req.force_virt;
        // Protocol assert (spec section 4.1), as on the data port:
        // a machine-mode fetch identity-translates with satp
        // inoperative; guest roots bind a virtualized request only.
        if forced {
            assert!(
                pure::root_mode_ok(req.vsatp) && pure::root_mode_ok(req.hgatp),
                "MMU itlb_req guest roots mode is not bare or Sv39/Sv39x4"
            );
        } else if req.cur_priv != 3 {
            assert!(
                pure::root_mode_ok(req.satp),
                "MMU itlb_req satp mode is not bare or Sv39"
            );
        }
        let tlbi_gen = if req.tid < NT {
            self.state_tlbi_gen[req.tid]
        } else {
            0
        };
        self.pending_ireq
            .set((req, self.state_fence_gen, tlbi_gen));
    }

    /// Slice 3 second instruction request lane. Ready only in the
    /// dual-request form; LANES=1 keeps exactly one instruction port.
    /// Same operative-root assert and generation stamps as lane 0.
    #[callee(rdy = LANES == 2 && !self.pending_ireq2.valid(), vis = bypass)]
    pub fn itlb_req2(&mut self, req: ITLBReq) {
        let forced = req.v || req.force_virt;
        if forced {
            assert!(
                pure::root_mode_ok(req.vsatp) && pure::root_mode_ok(req.hgatp),
                "MMU itlb_req2 guest roots mode is not bare or Sv39/Sv39x4"
            );
        } else if req.cur_priv != 3 {
            assert!(
                pure::root_mode_ok(req.satp),
                "MMU itlb_req2 satp mode is not bare or Sv39"
            );
        }
        let tlbi_gen = if req.tid < NT {
            self.state_tlbi_gen[req.tid]
        } else {
            0
        };
        self.pending_ireq2
            .set((req, self.state_fence_gen, tlbi_gen));
    }

    #[callee(rdy = !self.pending_fence.valid() && !self.state_fence_active && !self.state_tlbi_sweep_active, vis = bypass)]
    pub fn mmu_fence(&mut self, fence: MMUFence) {
        self.pending_fence.set(fence);
    }

    /// External invalidation notice for `tid` (section 4.14). The
    /// invalidation is effective on acceptance in up_mmu: hits for
    /// the thread gate, queued work for the thread epoch-kills,
    /// and the sweep runs after its in-flight walks drain and any
    /// fence sweep ends. Sweep completion reports on
    /// `mmu_tlbi_sweep_done`.
    #[callee(vis = bypass)]
    pub fn mmu_tlbi_inv(&mut self, tid: usize) {
        assert!(tid < NT, "MMU mmu_tlbi_inv tid out of range");
        self.pending_tlbi_notice.push(tid);
    }

    /// Page table responses hold and never drop (spec
    /// section 3.4): a full hold queue lowers the ready
    /// level and the neighbour holds the response, with no
    /// overflow assert as backpressure (section 4.16).
    #[callee(
        rdy = self.pending_pl2_resps.len() < NumWalkers
            && self.state_pl2_hold_count + self.pending_pl2_resps.len() < RespQueueDepth,
        vis = bypass
    )]
    pub fn mmu_pl2_resp(&mut self, resp: MMUPL2Resp) {
        self.pending_pl2_resps.push(resp);
    }

    #[callee(
        rdy = self.pending_ad_resps.len() < NumWalkers
            && self.state_ad_hold_count + self.pending_ad_resps.len() < RespQueueDepth,
        vis = bypass
    )]
    pub fn mmu_pl2_ad_resp(&mut self, resp: MMUADResp) {
        self.pending_ad_resps.push(resp);
    }

    /// Separate response-delivery block (matches mmu_cl.py up_send):
    /// decouples response delivery from request intake so MMU <-> LSQ/ICache
    /// form no combinational loop.
    #[once]
    pub fn up_send(&mut self) {
        // Hit bandwidth matches the lane count: up to DTLBPorts
        // responses send in one cycle, oldest first. The fence gate
        // stops the drain at the first gated answer.
        let mut sent = 0usize;
        while sent < DTLBPorts && sent < self.state_d_resp_count {
            let idx = self.state_d_resp_head.wrapping_add(sent) % RespQueueDepth;
            if self.state_fence_active
                && self.state_d_resp_gen[idx] < self.state_fence_gen
                && !self.state_d_resp_ident[idx]
            {
                break;
            }
            if !self.translate_result.rdy() {
                break;
            }
            self.translate_result.call(self.state_d_resp[idx]);
            sent += 1;
        }
        if sent > 0 {
            self.next_d_pop.set(sent);
        }
        if self.state_i_resp_count > 0
            && self.itlb_resp.rdy()
            && !(self.state_fence_active
                && self.state_i_resp_gen[self.state_i_resp_head] < self.state_fence_gen
                && !self.state_i_resp_ident[self.state_i_resp_head])
        {
            self.itlb_resp
                .call(self.state_i_resp[self.state_i_resp_head]);
            let mut pops = 1usize;
            if LANES == 2 && self.state_i_resp_count > 1 && self.itlb_resp2.rdy() {
                let idx2 = self.state_i_resp_head.wrapping_add(1) % RespQueueDepth;
                // The fence gate covers the second pop as it
                // covers the head: a gated second response
                // stays queued (spec section 4.13).
                if !(self.state_fence_active
                    && self.state_i_resp_gen[idx2] < self.state_fence_gen
                    && !self.state_i_resp_ident[idx2])
                {
                    self.itlb_resp2.call(self.state_i_resp[idx2]);
                    pops = 2;
                }
            }
            self.next_i_pop.set(pops);
        }
    }

    #[once]
    pub fn up_mmu(&mut self) {
        let d_head = self.state_d_resp_head;
        let mut d_cnt = self.state_d_resp_count;
        let i_head = self.state_i_resp_head;
        let mut i_cnt = self.state_i_resp_count;

        let mut dtlb = self.state_dtlb;
        let mut dtlb_plru = self.state_dtlb_plru;
        let mut itlb = self.state_itlb;
        let mut itlb_plru = self.state_itlb_plru;
        let mut last_d = self.state_last_d;
        let mut last_i = self.state_last_i;
        let mut wc = self.state_wc;
        let mut wc_victim = self.state_wc_victim;
        let mut l2_valid = self.state_l2_valid;
        let mut l2_base = self.state_l2_base;
        let mut l2_size = self.state_l2_size;
        let mut l2_ppn = self.state_l2_ppn;
        let mut l2_perm = self.state_l2_perm;
        let mut l2_vs_perm = self.state_l2_vs_perm;
        let mut l2_user = self.state_l2_user;
        let mut l2_pbmt = self.state_l2_pbmt;
        let mut l2_asid = self.state_l2_asid;
        let mut l2_vmid = self.state_l2_vmid;
        let mut l2_global = self.state_l2_global;
        let mut l2_a = self.state_l2_a;
        let mut l2_d = self.state_l2_d;
        let mut l2_kind = self.state_l2_kind;
        let mut l2_allow = self.state_l2_allow;
        let mut l2_plru = self.state_l2_plru;
        let mut walkers = self.state_walkers;
        let mut mq_d = self.state_missq_d;
        let mq_d_head = self.state_missq_d_head;
        let mut mq_d_cnt = self.state_missq_d_count;
        let mut mq_i = self.state_missq_i;
        let mq_i_head = self.state_missq_i_head;
        let mut mq_i_cnt = self.state_missq_i_count;
        let mut rr_side = self.state_rr_side;

        let mut d_resp_q = self.state_d_resp;
        let mut d_resp_gen = self.state_d_resp_gen;
        let mut d_resp_ident = self.state_d_resp_ident;
        let mut d_resp_tid = self.state_d_resp_tid;
        let mut d_resp_tail = d_head.wrapping_add(d_cnt) % RespQueueDepth;
        let mut i_resp_q = self.state_i_resp;
        let mut i_resp_gen = self.state_i_resp_gen;
        let mut i_resp_ident = self.state_i_resp_ident;
        let mut i_resp_tid = self.state_i_resp_tid;
        let mut i_resp_tail = i_head.wrapping_add(i_cnt) % RespQueueDepth;

        let mut d_hold_req = self.state_d_hold_req;
        let mut d_hold_gen = self.state_d_hold_gen;
        let mut d_hold_tlbi_gen = self.state_d_hold_tlbi_gen;
        let mut d_hold_lane = self.state_d_hold_lane;
        let mut d_hold_cnt = self.state_d_hold_count;
        let mut i_hold_valid = self.state_i_hold_valid;
        let mut i_hold_req = self.state_i_hold_req;
        let mut i_hold_gen = self.state_i_hold_gen;
        let mut i_hold_tlbi_gen = self.state_i_hold_tlbi_gen;
        let mut pl2_hold = self.state_pl2_hold;
        let mut pl2_hold_cnt = self.state_pl2_hold_count;
        let mut ad_hold = self.state_ad_hold;
        let mut ad_hold_cnt = self.state_ad_hold_count;
        let mut tlbi_gen = self.state_tlbi_gen;
        let mut tlbi_active = self.state_tlbi_active;
        let mut tlbi_notice_pending = self.state_tlbi_notice_pending;
        let mut tlbi_sweep_active = self.state_tlbi_sweep_active;
        let mut tlbi_sweep_tid = self.state_tlbi_sweep_tid;
        let mut tlbi_done_pending = self.state_tlbi_done_pending;

        // Fence epoch: a pending fence increments the generation at
        // acceptance this cycle. Work stamped below the effective
        // generation is pre-fence and epoch-kills; work stamped at it
        // holds until the sweep ends. Identity answers continue.
        let fence_block = self.pending_fence.valid() || self.state_fence_active;
        let eff_gen = if self.pending_fence.valid() && !self.state_fence_active {
            self.state_fence_gen.wrapping_add(1)
        } else {
            self.state_fence_gen
        };
        // External invalidation epoch, per thread: a notice that
        // activates this cycle increments that thread generation.
        // Work stamped below it epoch-kills; work stamped at it
        // holds until the sweep ends. A notice during an active
        // invalidation queues for the next sweep (section 4.14).
        let mut tlbi_notice_now = [false; NT];
        for tid in self.pending_tlbi_notice.iter() {
            if *tid < NT {
                tlbi_notice_now[*tid] = true;
            }
        }
        let mut eff_tlbi_gen = tlbi_gen;
        let mut eff_tlbi_active = tlbi_active;
        {
            let mut t = 0;
            while t < NT {
                if tlbi_notice_now[t] && !tlbi_active[t] {
                    eff_tlbi_gen[t] = tlbi_gen[t].wrapping_add(1);
                    eff_tlbi_active[t] = true;
                }
                t += 1;
            }
        }

        // 1. D-side intake: up to DTLBPorts lanes in one cycle.
        // Held lanes (bank-conflict losers, backpressured requests)
        // retry first, oldest first; new lanes take free lane slots.
        // A last-page hit uses no bank. Two lanes naming one bank:
        // the oldest wins, the other queues and retries next cycle.
        // No lane request drops.
        let d_sets = DTLBEntries / DTLBWays;
        let mut src_req = [TRANSLATE_REQ_EMPTY; 16];
        let mut src_gen = [0u64; 16];
        let mut src_tlbi_gen = [0u64; 16];
        let mut src_lane = [0u8; 16];
        let mut src_cnt = 0usize;
        let mut lane_used = 0u32;
        let mut hi = 0;
        while hi < d_hold_cnt {
            src_req[src_cnt] = d_hold_req[hi];
            src_gen[src_cnt] = d_hold_gen[hi];
            src_tlbi_gen[src_cnt] = d_hold_tlbi_gen[hi];
            src_lane[src_cnt] = d_hold_lane[hi];
            lane_used |= 1u32 << d_hold_lane[hi];
            src_cnt += 1;
            hi += 1;
        }
        for (r, g, tg) in self.pending_dreq.drain() {
            let mut lane = 0u8;
            while lane_used & (1u32 << lane) != 0 {
                lane += 1;
            }
            lane_used |= 1u32 << lane;
            src_req[src_cnt] = r;
            src_gen[src_cnt] = g;
            src_tlbi_gen[src_cnt] = tg;
            src_lane[src_cnt] = lane;
            src_cnt += 1;
        }
        let mut next_hold_req = [TRANSLATE_REQ_EMPTY; DTLBPorts];
        let mut next_hold_gen = [0u64; DTLBPorts];
        let mut next_hold_tlbi_gen = [0u64; DTLBPorts];
        let mut next_hold_lane = [0u8; DTLBPorts];
        let mut next_hold_cnt = 0usize;
        let mut bank_used = 0u64;
        let mut si = 0;
        while si < src_cnt {
            let req = src_req[si];
            let d_gen = src_gen[si];
            let d_tlbi_gen = src_tlbi_gen[si];
            let lane = src_lane[si] as usize;
            si += 1;
            let satp_mode = req.satp.wrapping_shr(60) & 0xF;
            let forced = pure::d_forced(&req);
            let vs_active = ((req.vsatp.wrapping_shr(60) & 0xF) == 8)
                || ((req.hgatp.wrapping_shr(60) & 0xF) == 8);
            let two_stage = forced && vs_active;
            let asid =
                (if two_stage { req.vsatp } else { req.satp }.wrapping_shr(44) & 0xFFFF) as u16;
            let vmid = (req.hgatp.wrapping_shr(44) & 0x3FFF) as u16;
            let eff_priv = pure::d_eff_priv(&req);
            let bare = eff_priv == 3;
            let identity = (forced && !two_stage) || (!forced && (bare || satp_mode == 0));
            // Non-canonical first-stage address (section
            // 4.1): the operative first or virtual-
            // supervisor stage faults it at intake. A bare
            // virtual-supervisor stage presents a guest
            // physical address instead; the guest stage
            // canonical check owns that form. Identity
            // takes the address as physical.
            let first_stage = (forced && (req.vsatp.wrapping_shr(60) & 0xF) == 8)
                || (!forced && satp_mode == 8);
            let noncanon =
                !identity && first_stage && !pure::is_sv39_canonical(req.vaddr);
            let is_store = pure::needs_dirty(req.cmd);
            // Stage controls (section 4.10): the folded
            // entry checks with the stage SUM and mstatus
            // MXR; the denying-stage test checks the
            // virtual-supervisor stage with its own SUM
            // and the MXR OR. A folded denial with the
            // virtual-supervisor stage granting re-walks,
            // so the fold never grants past either stage.
            let sum_eff = pure::d_stage_sum(&req, two_stage);
            let vs_mxr = pure::d_vs_mxr(&req);

            // Outcome: 0 hold, 1 epoch-kill, 2 response, 3 miss.
            let mut outcome = 0u8;
            let mut resp = TRANSLATE_RESULT_EMPTY;
            let mut resp_ident = false;
            let mut joined = false;
            // Deferred state updates, applied only on enqueue.
            let mut touch_set = 0usize;
            let mut touch_way = 0usize;
            let mut do_touch = false;
            let mut micro_update = LAST_PAGE_EMPTY;
            let mut do_micro = false;
            let tlbi_block = req.tid < NT && eff_tlbi_active[req.tid];
            if (fence_block || tlbi_block) && !identity {
                outcome = if d_gen < eff_gen
                    || (tlbi_block && d_tlbi_gen < eff_tlbi_gen[req.tid])
                {
                    1
                } else {
                    0
                };
            } else if noncanon {
                resp = pure::d_fault(&req, pure::page_fault_code(false, req.cmd), 0, 0);
                outcome = if d_cnt < RespQueueDepth { 2 } else { 0 };
            } else if identity {
                // The platform check takes the write leg
                // only where the command needs it: cache
                // block maintenance stands on the read leg
                // (sections 3.1, 4.11).
                if self.pma_check_en
                    && !pure::d_pma_allows(req.vaddr, req.size as u64, req.cmd)
                {
                    resp = pure::d_fault(&req, pure::access_fault_code(false, req.cmd), 0, 0);
                } else {
                    resp = pure::d_identity(&req);
                    // No PTE on the identity path: classify
                    // with pbmt = PMA(00); the table alone
                    // decides (LSQ Block section 5.2).
                    resp.memory_type =
                        lsq_types::pure::classify_mem_type(&self.pma_regions, req.vaddr, 0);
                }
                resp_ident = true;
                outcome = if d_cnt < RespQueueDepth { 2 } else { 0 };
            } else {
                // Last-page fast path: one compare, no bank.
                let lp = last_d[lane];
                let micro_hit = lp.valid
                    && lp.satp == req.satp
                    && lp.vsatp == req.vsatp
                    && lp.hgatp == req.hgatp
                    && lp.two_stage == two_stage
                    && lp.entry.kind == two_stage as u8
                    && pure::entry_matches(&lp.entry, req.vaddr, asid, vmid);
                let mut need_walk = false;
                if micro_hit {
                    let e = lp.entry;
                    if pure::pbmt_hit_refused(
                        e.pbmt,
                        two_stage,
                        req.menvcfg_pbmt,
                        req.henvcfg_pbmt,
                    ) {
                        // Gate refused since the fill: a miss,
                        // and the walk faults or stands per
                        // stage (spec section 4.8).
                        need_walk = true;
                    } else if !pure::d_allow_ok(e.allow, eff_priv, sum_eff, req.mxr, req.cmd)
                        && pure::d_guest_denied(
                            two_stage, e.vs_perm, e.user, eff_priv, sum_eff, vs_mxr, req.cmd,
                        )
                    {
                        // Guest denial: the entry carries no
                        // guest address, so the hit is a miss
                        // and the walk re-derives the tail
                        // (spec sections 4.3, 4.11).
                        need_walk = true;
                    } else if !pure::d_allow_ok(e.allow, eff_priv, sum_eff, req.mxr, req.cmd) {
                        // Fault source is the last-page entry:
                        // l1_hit is source-accurate (spec 3.2).
                        resp = pure::d_fault(
                            &req,
                            pure::d_deny_code(
                                two_stage, e.vs_perm, e.user, eff_priv, sum_eff, vs_mxr,
                                req.cmd,
                            ),
                            0,
                            0,
                        );
                        resp.l1_hit = true;
                        outcome = if d_cnt < RespQueueDepth { 2 } else { 0 };
                    } else if !pure::ad_hit_ok(e.a, e.d, is_store) {
                        need_walk = true;
                    } else {
                        let pa = pure::l1_hit_paddr(&e, req.vaddr);
                        if self.pma_check_en
                            && !pure::d_pma_allows(pa, req.size as u64, req.cmd)
                        {
                            resp =
                                pure::d_fault(&req, pure::access_fault_code(false, req.cmd), 0, 0);
                            resp.l1_hit = true;
                        } else {
                            resp = TRANSLATE_RESULT_EMPTY;
                            resp.tag = req.tag;
                            resp.paddr = pa;
                            resp.l1_hit = true;
                            resp.memory_type =
                                lsq_types::pure::classify_mem_type(&self.pma_regions, pa, e.pbmt);
                            resp.epoch = req.epoch;
                            resp.tlb_hint = req.tlb_hint;
                            micro_update = lp;
                            do_micro = true;
                        }
                        outcome = if d_cnt < RespQueueDepth { 2 } else { 0 };
                    }
                } else {
                    // Banked set-associative probe: ways of one set,
                    // tag/identity/allow inputs in parallel.
                    let set = pure::set_index(req.vaddr, d_sets);
                    let bank = set % DTLBBanks;
                    if bank_used & (1u64 << bank) != 0 {
                        outcome = 0; // bank conflict: queue and retry
                    } else {
                        bank_used |= 1u64 << bank;
                        let base = set * DTLBWays;
                        let mut hit_way = 0usize;
                        let mut hit_found = false;
                        let mut hit_count = 0usize;
                        let mut w = 0;
                        while w < DTLBWays {
                            if dtlb[base + w].kind == two_stage as u8
                                && pure::entry_matches(&dtlb[base + w], req.vaddr, asid, vmid)
                            {
                                hit_found = true;
                                hit_way = w;
                                hit_count += 1;
                            }
                            w += 1;
                        }
                        // Section 0: a multi-hit is a protocol
                        // violation; no priority rule decides it.
                        assert!(hit_count <= 1, "MMU DTLB multi-hit (spec section 0)");
                        if !hit_found {
                            need_walk = true;
                        } else {
                            let e = dtlb[base + hit_way];
                            if pure::pbmt_hit_refused(
                                e.pbmt,
                                two_stage,
                                req.menvcfg_pbmt,
                                req.henvcfg_pbmt,
                            ) {
                                need_walk = true;
                            } else if !pure::d_allow_ok(
                                e.allow,
                                eff_priv,
                                sum_eff,
                                req.mxr,
                                req.cmd,
                            ) && pure::d_guest_denied(
                                two_stage, e.vs_perm, e.user, eff_priv, sum_eff, vs_mxr,
                                req.cmd,
                            ) {
                                // Guest denial is a miss and
                                // re-walks (sections 4.3, 4.11).
                                need_walk = true;
                            } else if !pure::d_allow_ok(
                                e.allow,
                                eff_priv,
                                sum_eff,
                                req.mxr,
                                req.cmd,
                            ) {
                                // Fault source is the data TLB
                                // entry: l1_hit true (spec 3.2).
                                resp = pure::d_fault(
                                    &req,
                                    pure::d_deny_code(
                                        two_stage, e.vs_perm, e.user, eff_priv, sum_eff, vs_mxr,
                                        req.cmd,
                                    ),
                                    0,
                                    0,
                                );
                                resp.l1_hit = true;
                                outcome = if d_cnt < RespQueueDepth { 2 } else { 0 };
                            } else if !pure::ad_hit_ok(e.a, e.d, is_store) {
                                need_walk = true;
                            } else {
                                let pa = pure::l1_hit_paddr(&e, req.vaddr);
                                if self.pma_check_en
                                    && !pure::d_pma_allows(pa, req.size as u64, req.cmd)
                                {
                                    resp = pure::d_fault(
                                        &req,
                                        pure::access_fault_code(false, req.cmd),
                                        0,
                                        0,
                                    );
                                    resp.l1_hit = true;
                                } else {
                                    resp = TRANSLATE_RESULT_EMPTY;
                                    resp.tag = req.tag;
                                    resp.paddr = pa;
                                    resp.l1_hit = true;
                                    resp.memory_type = lsq_types::pure::classify_mem_type(
                                        &self.pma_regions,
                                        pa,
                                        e.pbmt,
                                    );
                                    resp.epoch = req.epoch;
                                    resp.tlb_hint = req.tlb_hint;
                                    touch_set = set;
                                    touch_way = hit_way;
                                    do_touch = true;
                                    micro_update = LastPageEntry {
                                        valid: true,
                                        entry: e,
                                        satp: req.satp,
                                        vsatp: req.vsatp,
                                        hgatp: req.hgatp,
                                        two_stage,
                                    };
                                    do_micro = true;
                                }
                                outcome = if d_cnt < RespQueueDepth { 2 } else { 0 };
                            }
                        }
                    }
                }
                if need_walk {
                    // Coalesce with an in-flight walk or queued miss
                    // of the same page, context, and generation.
                    let mut wi = 0;
                    while wi < NumWalkers {
                        let w = walkers[wi];
                        if w.active
                            && !w.is_i
                            && w.gen == d_gen
                            && w.tlbi_gen == d_tlbi_gen
                            && pure::same_miss_key_d(&w.dreq, &req)
                        {
                            joined = true;
                            break;
                        }
                        wi += 1;
                    }
                    if !joined {
                        let mut qi = 0;
                        while qi < mq_d_cnt {
                            let qm = mq_d[mq_d_head.wrapping_add(qi) % MissQueueDepth];
                            if qm.gen == d_gen && qm.tlbi_gen == d_tlbi_gen && pure::same_miss_key_d(&qm.dreq, &req) {
                                joined = true;
                                break;
                            }
                            qi += 1;
                        }
                    }
                    outcome = if mq_d_cnt < MissQueueDepth { 3 } else { 0 };
                }
            }

            if outcome == 0 {
                // The ready level bounds held plus presented
                // lanes at DTLBPorts, so the hold queue takes
                // each held lane with no overflow assert as
                // backpressure (spec section 4.16).
                next_hold_req[next_hold_cnt] = req;
                next_hold_gen[next_hold_cnt] = d_gen;
                next_hold_tlbi_gen[next_hold_cnt] = d_tlbi_gen;
                next_hold_lane[next_hold_cnt] = lane as u8;
                next_hold_cnt += 1;
            } else if outcome == 2 {
                d_resp_q[d_resp_tail] = resp;
                d_resp_gen[d_resp_tail] = d_gen;
                d_resp_ident[d_resp_tail] = resp_ident;
                d_resp_tid[d_resp_tail] = req.tid;
                d_resp_tail = d_resp_tail.wrapping_add(1) % RespQueueDepth;
                d_cnt = d_cnt.wrapping_add(1);
                if do_touch {
                    dtlb_plru[touch_set] =
                        pure::plru_touch(DTLBWays, dtlb_plru[touch_set], touch_way);
                }
                if do_micro {
                    last_d[lane] = micro_update;
                }
            } else if outcome == 3 {
                let tail = mq_d_head.wrapping_add(mq_d_cnt) % MissQueueDepth;
                mq_d[tail] = QueuedMiss {
                    is_i: false,
                    dreq: req,
                    ireq: ITLB_REQ_EMPTY,
                    gen: d_gen,
                    tlbi_gen: d_tlbi_gen,
                    joined,
                    lane: lane as u8,
                    l2_done: false,
                };
                mq_d_cnt = mq_d_cnt.wrapping_add(1);
            }
            // Outcome 1: epoch-killed, answers nobody.
        }
        d_hold_req = next_hold_req;
        d_hold_gen = next_hold_gen;
        d_hold_tlbi_gen = next_hold_tlbi_gen;
        d_hold_lane = next_hold_lane;
        d_hold_cnt = next_hold_cnt;

        // 2. I-side intake: up to LANES sources per cycle in age
        // order (hold, lane 0, lane 1), older first so miss-queue
        // order is lane order; LANES=1 processes one source exactly
        // as the single-lane form. A source that cannot complete
        // (outcome 0) takes the single hold slot; further sources
        // wait in their pending slots that cycle.
        let mut i_processed = 0usize;
        let mut i_src_kind = 0usize;
        while i_src_kind < 3 && i_processed < LANES {
            let mut i_src_valid = false;
            let mut i_from_hold = false;
            let mut i_req = ITLB_REQ_EMPTY;
            let mut i_gen = 0u64;
            let mut i_tlbi_gen = 0u64;
            if i_src_kind == 0 && i_hold_valid {
                i_src_valid = true;
                i_from_hold = true;
                i_req = i_hold_req;
                i_gen = i_hold_gen;
                i_tlbi_gen = i_hold_tlbi_gen;
            } else if i_src_kind == 1 && self.pending_ireq.valid() {
                let (r, g, tg) = self.pending_ireq.peek();
                i_src_valid = true;
                i_req = r;
                i_gen = g;
                i_tlbi_gen = tg;
            } else if i_src_kind == 2 && LANES == 2 && self.pending_ireq2.valid() {
                let (r, g, tg) = self.pending_ireq2.peek();
                i_src_valid = true;
                i_req = r;
                i_gen = g;
                i_tlbi_gen = tg;
            }
            i_src_kind += 1;
            if !i_src_valid {
                continue;
            }
            i_processed += 1;
            let req = i_req;
            let satp_mode = req.satp.wrapping_shr(60) & 0xF;
            let forced = req.v || req.force_virt;
            let vs_active = ((req.vsatp.wrapping_shr(60) & 0xF) == 8)
                || ((req.hgatp.wrapping_shr(60) & 0xF) == 8);
            let two_stage = forced && vs_active;
            let asid =
                (if two_stage { req.vsatp } else { req.satp }.wrapping_shr(44) & 0xFFFF) as u16;
            let vmid = (req.hgatp.wrapping_shr(44) & 0x3FFF) as u16;
            let identity =
                (forced && !two_stage) || (!forced && (req.cur_priv == 3 || satp_mode == 0));
            let first_stage = (forced && (req.vsatp.wrapping_shr(60) & 0xF) == 8)
                || (!forced && satp_mode == 8);
            let noncanon =
                !identity && first_stage && !pure::is_sv39_canonical(req.vaddr);

            let mut outcome = 0u8;
            let mut resp = ITLB_RESP_EMPTY;
            let mut resp_ident = false;
            let mut joined = false;
            let mut touch_set = 0usize;
            let mut touch_way = 0usize;
            let mut do_touch = false;
            let mut micro_update = LAST_PAGE_EMPTY;
            let mut do_micro = false;
            let tlbi_block = req.tid < NT && eff_tlbi_active[req.tid];
            if (fence_block || tlbi_block) && !identity {
                outcome = if i_gen < eff_gen
                    || (tlbi_block && i_tlbi_gen < eff_tlbi_gen[req.tid])
                {
                    1
                } else {
                    0
                };
            } else if noncanon {
                resp = pure::i_fault(&req, pure::page_fault_code(true, 0), 0, 0);
                outcome = if i_cnt < RespQueueDepth { 2 } else { 0 };
            } else if identity {
                if self.pma_check_en && !pure::pma_allows(req.vaddr, 4, true, false) {
                    resp = pure::i_fault(&req, 1, 0, 0);
                } else {
                    resp = pure::i_identity(&req);
                }
                resp_ident = true;
                outcome = if i_cnt < RespQueueDepth { 2 } else { 0 };
            } else {
                let lp = last_i;
                let micro_hit = lp.valid
                    && lp.satp == req.satp
                    && lp.vsatp == req.vsatp
                    && lp.hgatp == req.hgatp
                    && lp.two_stage == two_stage
                    && lp.entry.kind == two_stage as u8
                    && pure::entry_matches(&lp.entry, req.vaddr, asid, vmid);
                // Resolve a matched entry (micro or array) the same way.
                let mut matched = TLB_ENTRY_EMPTY;
                let mut have_match = false;
                if micro_hit {
                    matched = lp.entry;
                    have_match = true;
                } else {
                    let i_sets = ITLBEntries / ITLBWays;
                    let set = pure::set_index(req.vaddr, i_sets);
                    let base = set * ITLBWays;
                    let mut hit_count = 0usize;
                    let mut w = 0;
                    while w < ITLBWays {
                        if itlb[base + w].kind == two_stage as u8
                            && pure::entry_matches(&itlb[base + w], req.vaddr, asid, vmid)
                        {
                            matched = itlb[base + w];
                            have_match = true;
                            touch_set = set;
                            touch_way = w;
                            hit_count += 1;
                        }
                        w += 1;
                    }
                    assert!(hit_count <= 1, "MMU ITLB multi-hit (spec section 0)");
                }
                let mut need_walk = !have_match;
                if have_match {
                    let e = matched;
                    if pure::pbmt_hit_refused(
                        e.pbmt,
                        two_stage,
                        req.menvcfg_pbmt,
                        req.henvcfg_pbmt,
                    ) {
                        need_walk = true;
                    } else if !pure::i_allow_ok(e.allow, pure::i_eff_priv(&req, two_stage))
                        && pure::i_guest_denied(two_stage, e.vs_perm, e.user, pure::i_eff_priv(&req, two_stage))
                    {
                        // Guest denial is a miss and re-walks
                        // (spec sections 4.3, 4.11).
                        need_walk = true;
                    } else if !pure::i_allow_ok(e.allow, pure::i_eff_priv(&req, two_stage)) {
                        resp = pure::i_fault(
                            &req,
                            pure::i_deny_code(two_stage, e.vs_perm, e.user, pure::i_eff_priv(&req, two_stage)),
                            0,
                            0,
                        );
                        outcome = if i_cnt < RespQueueDepth { 2 } else { 0 };
                        need_walk = false;
                    } else if !pure::ad_hit_ok(e.a, e.d, false) {
                        need_walk = true;
                    } else {
                        let pa = pure::l1_hit_paddr(&e, req.vaddr);
                        if self.pma_check_en && !pure::pma_allows(pa, 4, true, false) {
                            resp = pure::i_fault(&req, 1, 0, 0);
                        } else {
                            resp = ITLBResp {
                                valid: true,
                                txn_id: req.txn_id,
                                paddr: pa,
                                perm: e.perm,
                                fault: ITLB_FAULT_NONE,
                                fault_addr: 0,
                                fault_addr2: 0,
                                fault_inst: 0,
                            };
                            do_touch = !micro_hit;
                            micro_update = LastPageEntry {
                                valid: true,
                                entry: e,
                                satp: req.satp,
                                vsatp: req.vsatp,
                                hgatp: req.hgatp,
                                two_stage,
                            };
                            do_micro = true;
                        }
                        outcome = if i_cnt < RespQueueDepth { 2 } else { 0 };
                        need_walk = false;
                    }
                }
                if need_walk {
                    let mut wi = 0;
                    while wi < NumWalkers {
                        let w = walkers[wi];
                        if w.active
                            && w.is_i
                            && w.gen == i_gen
                            && w.tlbi_gen == i_tlbi_gen
                            && pure::same_miss_key_i(&w.ireq, &req)
                        {
                            joined = true;
                            break;
                        }
                        wi += 1;
                    }
                    if !joined {
                        let mut qi = 0;
                        while qi < mq_i_cnt {
                            let qm = mq_i[mq_i_head.wrapping_add(qi) % MissQueueDepth];
                            if qm.gen == i_gen && qm.tlbi_gen == i_tlbi_gen && pure::same_miss_key_i(&qm.ireq, &req) {
                                joined = true;
                                break;
                            }
                            qi += 1;
                        }
                    }
                    outcome = if mq_i_cnt < MissQueueDepth { 3 } else { 0 };
                }
            }

            if outcome == 0 {
                if !i_from_hold {
                    if i_src_kind == 2 {
                        let _ = self.pending_ireq.try_consume();
                    } else {
                        let _ = self.pending_ireq2.try_consume();
                    }
                    i_hold_valid = true;
                    i_hold_req = req;
                    i_hold_gen = i_gen;
                    i_hold_tlbi_gen = i_tlbi_gen;
                }
                break;
            } else {
                if i_from_hold {
                    i_hold_valid = false;
                } else if i_src_kind == 2 {
                    let _ = self.pending_ireq.try_consume();
                } else {
                    let _ = self.pending_ireq2.try_consume();
                }
                if outcome == 2 {
                    i_resp_q[i_resp_tail] = resp;
                    i_resp_gen[i_resp_tail] = i_gen;
                    i_resp_ident[i_resp_tail] = resp_ident;
                    i_resp_tid[i_resp_tail] = req.tid;
                    i_resp_tail = i_resp_tail.wrapping_add(1) % RespQueueDepth;
                    i_cnt = i_cnt.wrapping_add(1);
                    if do_touch {
                        itlb_plru[touch_set] =
                            pure::plru_touch(ITLBWays, itlb_plru[touch_set], touch_way);
                    }
                    if do_micro {
                        last_i = micro_update;
                    }
                } else if outcome == 3 {
                    let tail = mq_i_head.wrapping_add(mq_i_cnt) % MissQueueDepth;
                    mq_i[tail] = QueuedMiss {
                        is_i: true,
                        dreq: TRANSLATE_REQ_EMPTY,
                        ireq: req,
                        gen: i_gen,
                        tlbi_gen: i_tlbi_gen,
                        joined,
                        lane: 0,
                        l2_done: false,
                    };
                    mq_i_cnt = mq_i_cnt.wrapping_add(1);
                }
            }
        }

        // 3. Page table responses: claimable responses apply, the
        // rest hold. Excess batch entries hold in the same queue.
        // The response ready levels bound held plus presented
        // responses at RespQueueDepth, so each excess batch
        // entry holds with no overflow assert (section 4.16).
        for r in self.pending_ad_resps.drain() {
            ad_hold[ad_hold_cnt] = r;
            ad_hold_cnt += 1;
        }
        for r in self.pending_pl2_resps.drain() {
            pl2_hold[pl2_hold_cnt] = r;
            pl2_hold_cnt += 1;
        }

        let mut ai = 0;
        while ai < ad_hold_cnt {
            let adr = ad_hold[ai];
            assert!(adr.id < NumWalkers, "MMU AD response id out of range");
            let wi = adr.id;
            if !(walkers[wi].active && walkers[wi].wait_ad) {
                ai += 1;
                continue;
            }
            // Claim: remove from hold.
            let mut j = ai;
            while j + 1 < ad_hold_cnt {
                ad_hold[j] = ad_hold[j + 1];
                j += 1;
            }
            ad_hold_cnt -= 1;
            walkers[wi].wait_ad = false;
            if adr.fault != 0 {
                // Table write fault carries the access code
                // (4.11). The virtual-supervisor leaf update
                // is an implicit store, so its write fault
                // takes the store class.
                if walkers[wi].ad_stage == 1 && walkers[wi].two_stage {
                    pure::park_implicit_access(&mut walkers[wi], true);
                } else {
                    pure::park_fault(&mut walkers[wi], 2, 0, 0);
                }
            } else if adr.success {
                walkers[wi].leaf_pte = walkers[wi].leaf_new_pte;
                let new_pte = walkers[wi].leaf_new_pte;
                match walkers[wi].ad_stage {
                    1 => {
                        walkers[wi].vs_leaf_pte = new_pte;
                        walkers[wi].vs_a = (new_pte & PTE_A) != 0;
                        walkers[wi].vs_d = (new_pte & PTE_D) != 0;
                    }
                    2 => {
                        walkers[wi].g_leaf_pte = new_pte;
                        walkers[wi].g_a = (new_pte & PTE_A) != 0;
                        walkers[wi].g_d = (new_pte & PTE_D) != 0;
                    }
                    _ => {
                        walkers[wi].leaf_a = (new_pte & PTE_A) != 0;
                        walkers[wi].leaf_d = (new_pte & PTE_D) != 0;
                    }
                }
                if walkers[wi].stage == 0 {
                    walkers[wi].park_kind = 1;
                } else {
                    pure::ad_success_next(&mut walkers[wi]);
                }
            } else {
                // A mismatch re-reads and retries with no
                // bound: contention invents no fault (spec
                // section 4.10). The walker stays occupied
                // until the swap lands or the leaf changes.
                walkers[wi].ad_reread = true;
            }
        }

        let mut pi = 0;
        while pi < pl2_hold_cnt {
            let pr = pl2_hold[pi];
            assert!(pr.id < NumWalkers, "MMU PL2 response id out of range");
            let wi = pr.id;
            if !(walkers[wi].active && walkers[wi].wait_resp) {
                pi += 1;
                continue;
            }
            let mut j = pi;
            while j + 1 < pl2_hold_cnt {
                pl2_hold[j] = pl2_hold[j + 1];
                j += 1;
            }
            pl2_hold_cnt -= 1;
            walkers[wi].wait_resp = false;
            if pr.fault != 0 {
                // Table read fault carries the access code
                // (4.11), in the original class. A read for
                // an implicit guest translation takes the
                // implicit class instead: load for a table
                // fetch, store for an update.
                let w = walkers[wi];
                if w.stage == 2 && w.implicit == 1 {
                    pure::park_implicit_access(&mut walkers[wi], false);
                } else if w.stage == 2 && w.implicit == 2 {
                    pure::park_implicit_access(&mut walkers[wi], true);
                } else {
                    pure::park_fault(&mut walkers[wi], 2, 0, 0);
                }
                continue;
            }
            let w = walkers[wi];
            if w.ad_reread_wait {
                // A/D compare-and-swap mismatch re-read (4.10): the
                // leaf value is the new compare value; bits already
                // set complete the update with no second swap.
                walkers[wi].ad_reread_wait = false;
                // The re-read leaf is a new leaf value: a
                // nonzero PBMT under a clear stage gate
                // faults in that stage taxonomy and no
                // second swap runs (spec section 4.8).
                if (pr.data & PTE_PBMT) != 0 && !pure::stage_pbmte(&w, w.ad_stage) {
                    if w.ad_stage == 2 {
                        pure::park_guest_fault(&mut walkers[wi], w.gpa, w.implicit);
                    } else {
                        pure::park_fault(&mut walkers[wi], 0, 0, 0);
                    }
                    continue;
                }
                // A re-read leaf changed past the accessed
                // and dirty bits is a new leaf: permission,
                // page number, and size from the stale leaf
                // must not fill or answer. The walk starts
                // again and checks the current tables, so
                // the leaf check of section 4.10 runs on the
                // re-read value. Restarts take no bound, as
                // the swap retries take none. A change in
                // the accessed and dirty bits alone retries
                // the swap in place, as below.
                if (pr.data ^ w.leaf_pte) & !(PTE_A | PTE_D) != 0 {
                    if w.ad_stage == 2 {
                        // The guest-stage row filled from the
                        // stale leaf must not answer the new
                        // walk: evict the covering row in its
                        // set.
                        let set = (w.gpa.wrapping_shr(21) as usize) & (L2Sets - 1);
                        let vmid = (w.hgatp.wrapping_shr(44) & 0x3FFF) as u16;
                        let mut wy = 0;
                        while wy < L2Ways {
                            if l2_valid[set][wy] && l2_kind[set][wy] == 2 {
                                let e = TLBEntry {
                                    valid: true,
                                    vtag: l2_base[set][wy],
                                    ppn: l2_ppn[set][wy],
                                    size: l2_size[set][wy],
                                    asid: l2_asid[set][wy],
                                    vmid: l2_vmid[set][wy],
                                    perm: l2_perm[set][wy],
                                    vs_perm: l2_vs_perm[set][wy],
                                    a: l2_a[set][wy],
                                    d: l2_d[set][wy],
                                    global: l2_global[set][wy],
                                    user: l2_user[set][wy],
                                    pbmt: l2_pbmt[set][wy],
                                    combined: true,
                                    kind: 2,
                                    allow: l2_allow[set][wy],
                                };
                                if pure::entry_matches(&e, w.gpa, 0, vmid) {
                                    l2_valid[set][wy] = false;
                                }
                            }
                            wy += 1;
                        }
                    }
                    let mut nw = WALK_STATE_EMPTY;
                    nw.active = true;
                    nw.is_i = w.is_i;
                    nw.dreq = w.dreq;
                    nw.ireq = w.ireq;
                    nw.gen = w.gen;
                    nw.tlbi_gen = w.tlbi_gen;
                    nw.two_stage = w.two_stage;
                    nw.vsatp = w.vsatp;
                    nw.hgatp = w.hgatp;
                    nw.lane = w.lane;
                    nw.level = 2;
                    nw.timer = 2;
                    pure::grant_root(&mut nw);
                    walkers[wi] = nw;
                    continue;
                }
                let mask = w.ad_mask;
                walkers[wi].leaf_pte = pr.data;
                match w.ad_stage {
                    1 => walkers[wi].vs_leaf_pte = pr.data,
                    2 => walkers[wi].g_leaf_pte = pr.data,
                    _ => {}
                }
                if pr.data & mask == mask {
                    match w.ad_stage {
                        1 => {
                            walkers[wi].vs_a = (pr.data & PTE_A) != 0;
                            walkers[wi].vs_d = (pr.data & PTE_D) != 0;
                        }
                        2 => {
                            walkers[wi].g_a = (pr.data & PTE_A) != 0;
                            walkers[wi].g_d = (pr.data & PTE_D) != 0;
                        }
                        _ => {}
                    }
                    walkers[wi].leaf_new_pte = pr.data;
                    if w.stage == 0 {
                        walkers[wi].leaf_a = (pr.data & PTE_A) != 0;
                        walkers[wi].leaf_d = (pr.data & PTE_D) != 0;
                        walkers[wi].park_kind = 1;
                    } else {
                        pure::ad_success_next(&mut walkers[wi]);
                    }
                } else {
                    walkers[wi].leaf_new_pte = pr.data | mask;
                    walkers[wi].ad_pending = true;
                }
                continue;
            }
            let vaddr = if w.is_i { w.ireq.vaddr } else { w.dreq.vaddr };
            let cmd = pure::walk_cmd(&w);
            // Parse in the address space of the current stage. The
            // guest stage parses at user privilege, so a guest leaf
            // without the user bit faults (section 4.9).
            let (parse_addr, sum_, priv_m) = match w.stage {
                2 => (w.gpa, false, 0u8),
                _ => (
                    vaddr,
                    if w.is_i { false } else if w.stage == 1 { w.dreq.vs_sum } else { w.dreq.sum },
                    if w.is_i {
                        w.ireq.cur_priv
                    } else {
                        pure::d_eff_priv(&w.dreq)
                    },
                ),
            };
            let pbmte = pure::stage_pbmte(&w, w.stage);
            let (kind, addr, perm, global, size, pbmt, user) = pure::sv39_parse_pte(
                pr.data, w.level, parse_addr, !w.is_i, sum_, priv_m, pbmte,
            );
            if kind == WALK_FAULT {
                // Encoding fault in the stage taxonomy (4.11): a
                // virtual-supervisor failure is a page fault with
                // clear tail fields; a guest failure is a guest
                // page fault with the guest address tail, and
                // the pseudoinstruction of an implicit purpose.
                match w.stage {
                    2 => pure::park_guest_fault(&mut walkers[wi], w.gpa, w.implicit),
                    _ => pure::park_fault(&mut walkers[wi], 0, 0, 0),
                }
            } else if kind == WALK_TABLE {
                // Pointer entry: fill the walk cache array of this
                // stage and level (section 4.7), then descend. A
                // virtual-supervisor pointer names the next table
                // by guest address; its fetch translates nested.
                let stage = w.stage;
                let level = w.level;
                let prefix = pure::wc_prefix(parse_addr, level);
                let asid = match stage {
                    0 => {
                        let root = if w.is_i { w.ireq.satp } else { w.dreq.satp };
                        (root.wrapping_shr(44) & 0xFFFF) as u16
                    }
                    1 => (w.vsatp.wrapping_shr(44) & 0xFFFF) as u16,
                    _ => 0,
                };
                let vmid = if stage == 0 {
                    0
                } else {
                    (w.hgatp.wrapping_shr(44) & 0x3FFF) as u16
                };
                // A global bit on the pointer makes each leaf
                // under it global: the stage accumulation
                // takes it here, and the cached pointer
                // carries it for a later hit (sections 4.2,
                // 4.7).
                match stage {
                    0 => walkers[wi].leaf_global |= global,
                    1 => walkers[wi].vs_global |= global,
                    _ => walkers[wi].g_global |= global,
                }
                let arr = pure::wc_array(stage, level);
                let mut si = 0;
                while si < WalkCacheEntriesPerLevel {
                    if pure::wc_scope_overlap(
                        &wc[arr][si],
                        stage,
                        level,
                        prefix,
                        asid,
                        vmid,
                        global,
                    ) {
                        wc[arr][si].valid = false;
                    }
                    si += 1;
                }
                let mut slot = usize::MAX;
                let mut si = 0;
                while si < WalkCacheEntriesPerLevel {
                    if !wc[arr][si].valid {
                        slot = si;
                        break;
                    }
                    si += 1;
                }
                if slot == usize::MAX {
                    slot = (wc_victim[arr] as usize) % WalkCacheEntriesPerLevel;
                    wc_victim[arr] = ((slot + 1) % WalkCacheEntriesPerLevel) as u8;
                }
                wc[arr][slot] = WalkCacheEntry {
                    valid: true,
                    stage,
                    level,
                    prefix,
                    next_ppn: addr.wrapping_shr(12),
                    asid,
                    vmid,
                    global,
                };
                if stage == 1 {
                    walkers[wi].vs_table_gpa = addr;
                    walkers[wi].vs_level = w.level.saturating_sub(1);
                    walkers[wi].ptbase = 0;
                    walkers[wi].wc_done = false;
                    walkers[wi].timer = 2;
                } else {
                    walkers[wi].ptbase = addr;
                    walkers[wi].level = w.level.saturating_sub(1);
                    walkers[wi].wc_done = false;
                    walkers[wi].timer = 2;
                }
            } else if w.stage == 1 {
                // Virtual-supervisor leaf: save it, then the guest
                // stage translates the guest address (4.9). The
                // leaf entry guest address names the implicit
                // store target of a later A/D update.
                let idx = vaddr.wrapping_shr(12u32.wrapping_add((w.level as u32).wrapping_mul(9)))
                    & 0x1FF;
                walkers[wi].vs_leaf_pte = pr.data;
                walkers[wi].vs_leaf_pte_gpa = w.vs_table_gpa.wrapping_add(idx.wrapping_mul(8));
                walkers[wi].vs_leaf_gpa = addr;
                walkers[wi].vs_perm = perm;
                walkers[wi].vs_user = user;
                walkers[wi].vs_global |= global;
                walkers[wi].vs_size = size;
                walkers[wi].vs_pbmt = pbmt;
                walkers[wi].vs_a = (pr.data & PTE_A) != 0;
                walkers[wi].vs_d = (pr.data & PTE_D) != 0;
                pure::vs_leaf_done(&mut walkers[wi]);
            } else if w.stage == 2 {
                // Guest leaf: save it, fill the L2 guest-stage row
                // (2M cap) when the leaf grants the implicit
                // purpose, then the implicit or final check. A
                // denied guest leaf fills nothing (section
                // 4.9); a granted sub-walk fill stands after a
                // later fault.
                walkers[wi].g_leaf_pte = pr.data;
                walkers[wi].g_leaf_pte_paddr = w.leaf_pte_paddr;
                walkers[wi].g_perm = perm;
                walkers[wi].g_user = user;
                walkers[wi].g_global |= global;
                walkers[wi].g_size = size;
                walkers[wi].g_pbmt = pbmt;
                walkers[wi].g_a = (pr.data & PTE_A) != 0;
                walkers[wi].g_d = (pr.data & PTE_D) != 0;
                walkers[wi].aux_paddr = addr;
                if pure::guest_perm_ok(&walkers[wi]) {
                    let l2_sz = if size == PAGE_1G { PAGE_2M } else { size };
                    let grow = TLBEntry {
                        valid: true,
                        vtag: pure::l1_vtag(w.gpa, l2_sz),
                        ppn: if size == PAGE_1G {
                            (addr.wrapping_shr(12)) & !0x1FFu64
                        } else {
                            addr.wrapping_shr(12)
                        },
                        size: l2_sz,
                        asid: 0,
                        vmid: (w.hgatp.wrapping_shr(44) & 0x3FFF) as u16,
                        perm,
                        vs_perm: perm,
                        a: (pr.data & PTE_A) != 0,
                        d: (pr.data & PTE_D) != 0,
                        global: true,
                        user,
                        pbmt,
                        combined: true,
                        kind: 2,
                        allow: pure::allow_bits(perm, user),
                    };
                    let l2_s = (w.gpa.wrapping_shr(21) as usize) & (L2Sets - 1);
                    let mut set_entries = [TLB_ENTRY_EMPTY; 8];
                    let mut wy = 0;
                    while wy < L2Ways {
                        if l2_valid[l2_s][wy] {
                            let old = TLBEntry {
                                valid: true,
                                vtag: l2_base[l2_s][wy],
                                ppn: l2_ppn[l2_s][wy],
                                size: l2_size[l2_s][wy],
                                asid: l2_asid[l2_s][wy],
                                vmid: l2_vmid[l2_s][wy],
                                perm: l2_perm[l2_s][wy],
                                vs_perm: l2_vs_perm[l2_s][wy],
                                a: l2_a[l2_s][wy],
                                d: l2_d[l2_s][wy],
                                global: l2_global[l2_s][wy],
                                user: l2_user[l2_s][wy],
                                pbmt: l2_pbmt[l2_s][wy],
                                combined: l2_kind[l2_s][wy] != 0,
                                kind: l2_kind[l2_s][wy],
                                allow: l2_allow[l2_s][wy],
                            };
                            if pure::scope_overlap(&old, &grow) {
                                l2_valid[l2_s][wy] = false;
                            } else {
                                set_entries[wy] = old;
                            }
                        }
                        wy += 1;
                    }
                    let vic = pure::plru_victim(&set_entries, 0, L2Ways, l2_plru[l2_s]);
                    l2_valid[l2_s][vic] = true;
                    l2_base[l2_s][vic] = grow.vtag;
                    l2_size[l2_s][vic] = l2_sz;
                    l2_ppn[l2_s][vic] = grow.ppn;
                    l2_perm[l2_s][vic] = perm;
                    l2_vs_perm[l2_s][vic] = perm;
                    l2_user[l2_s][vic] = user;
                    l2_pbmt[l2_s][vic] = pbmt;
                    l2_asid[l2_s][vic] = 0;
                    l2_vmid[l2_s][vic] = grow.vmid;
                    l2_global[l2_s][vic] = true;
                    l2_a[l2_s][vic] = grow.a;
                    l2_d[l2_s][vic] = grow.d;
                    l2_kind[l2_s][vic] = 2;
                    l2_allow[l2_s][vic] = grow.allow;
                    l2_plru[l2_s] = pure::plru_touch(L2Ways, l2_plru[l2_s], vic);
                }
                pure::guest_leaf_done(&mut walkers[wi], false);
            } else {
                // First-stage leaf: permission check precedes any
                // A/D update (section 4.10).
                let perm_ok = if w.is_i {
                    pure::i_perm_ok(perm, user, priv_m)
                } else {
                    pure::d_perm_ok(perm, user, priv_m, sum_, w.dreq.mxr, cmd)
                };
                let is_store = !w.is_i && pure::needs_dirty(cmd);
                let a_bit = (pr.data & PTE_A) != 0;
                let d_bit = (pr.data & PTE_D) != 0;
                let need_a = !a_bit;
                let need_d = is_store && !d_bit;
                let hade = pure::walk_hade_m(&w);
                walkers[wi].leaf_pte = pr.data;
                walkers[wi].leaf_paddr = addr;
                walkers[wi].leaf_perm = perm;
                walkers[wi].leaf_global |= global;
                walkers[wi].leaf_size = size;
                walkers[wi].leaf_pbmt = pbmt;
                walkers[wi].leaf_user = user;
                walkers[wi].leaf_a = a_bit;
                walkers[wi].leaf_d = d_bit;
                if !perm_ok || (need_a && !hade) {
                    pure::park_fault(&mut walkers[wi], 0, 0, 0);
                } else if need_d && !hade {
                    walkers[wi].park_fill = true;
                    pure::park_fault(&mut walkers[wi], 0, 0, 0);
                } else if need_a || need_d {
                    let mut mask = 0u64;
                    if need_a {
                        mask |= PTE_A;
                    }
                    if need_d {
                        mask |= PTE_D;
                    }
                    walkers[wi].leaf_new_pte = pr.data | mask;
                    walkers[wi].ad_mask = mask;
                    walkers[wi].ad_stage = 0;
                    walkers[wi].ad_next = 0;
                    walkers[wi].ad_pending = true;
                } else {
                    walkers[wi].park_kind = 1;
                }
            }
        }

        // 4. Parked completion delivery: fill and fan out to the
        // primary and coalesced waiters, or stay parked until the
        // response queue has room for every answer. An epoch-killed
        // completion fills but answers nobody. One completion fills
        // and fans out in one cycle (section 4.12); excess parked
        // completions wait in their walkers.
        let mut completion_done = false;
        let mut wi = 0;
        while wi < NumWalkers {
            if walkers[wi].active && walkers[wi].park_kind != 0 {
                let w = walkers[wi];
                let w_tid = if w.is_i { w.ireq.tid } else { w.dreq.tid };
                let killed = w.gen < eff_gen
                    || (w_tid < NT && w.tlbi_gen < eff_tlbi_gen[w_tid]);
                // Count waiter answers needed.
                let mut need = if killed { 0usize } else { 1usize };
                let mut any_fill_waiter = false;
                if !killed {
                    if w.is_i {
                        let mut qi = 0;
                        while qi < mq_i_cnt {
                            let qm = mq_i[mq_i_head.wrapping_add(qi) % MissQueueDepth];
                            if qm.joined
                                && qm.gen == w.gen
                                && pure::same_miss_key_i(&qm.ireq, &w.ireq)
                            {
                                need += 1;
                            }
                            qi += 1;
                        }
                    } else {
                        let mut qi = 0;
                        while qi < mq_d_cnt {
                            let qm = mq_d[mq_d_head.wrapping_add(qi) % MissQueueDepth];
                            if qm.joined
                                && qm.gen == w.gen
                                && pure::same_miss_key_d(&qm.dreq, &w.dreq)
                            {
                                if w.park_kind == 1 {
                                    let perm_ok = pure::d_perm_ok(
                                        w.leaf_perm,
                                        w.leaf_user,
                                        pure::d_eff_priv(&qm.dreq),
                                        pure::d_stage_sum(&qm.dreq, w.two_stage),
                                        qm.dreq.mxr,
                                        qm.dreq.cmd,
                                    );
                                    let ad_ok = pure::ad_hit_ok(
                                        w.leaf_a,
                                        w.leaf_d,
                                        pure::needs_dirty(qm.dreq.cmd),
                                    );
                                    if !perm_ok || ad_ok {
                                        need += 1;
                                    }
                                } else if w.park_fault_access
                                    || pure::same_perm_class(qm.dreq.cmd, w.dreq.cmd)
                                {
                                    need += 1;
                                    if w.park_fill && !pure::needs_dirty(qm.dreq.cmd) {
                                        any_fill_waiter = true;
                                    }
                                } else if w.park_fill {
                                    need += 1;
                                    any_fill_waiter = true;
                                }
                            }
                            qi += 1;
                        }
                    }
                }
                let _ = need;
                let space_ok = killed
                    || if w.is_i {
                        i_cnt < RespQueueDepth
                    } else {
                        d_cnt < RespQueueDepth
                    };
                if space_ok && !completion_done {
                    completion_done = true;
                    let vaddr = if w.is_i { w.ireq.vaddr } else { w.dreq.vaddr };
                    let satp_src = if w.two_stage {
                        w.vsatp
                    } else if w.is_i {
                        w.ireq.satp
                    } else {
                        w.dreq.satp
                    };
                    let entry = TLBEntry {
                        valid: true,
                        vtag: pure::l1_vtag(vaddr, w.leaf_size),
                        ppn: w.leaf_paddr.wrapping_shr(12),
                        size: w.leaf_size,
                        asid: (satp_src.wrapping_shr(44) & 0xFFFF) as u16,
                        vmid: pure::fill_vmid(w.hgatp, w.two_stage),
                        perm: w.leaf_perm,
                        vs_perm: if w.two_stage {
                            w.vs_perm
                        } else {
                            w.leaf_perm
                        },
                        a: w.leaf_a,
                        d: w.leaf_d,
                        global: w.leaf_global,
                        user: w.leaf_user,
                        pbmt: w.leaf_pbmt,
                        combined: w.two_stage,
                        kind: w.two_stage as u8,
                        allow: pure::allow_bits(w.leaf_perm, w.leaf_user),
                    };
                    let do_fill = w.park_kind == 1 || (w.park_fill && any_fill_waiter);
                    if do_fill {
                        // Overlap eviction invalidates covered
                        // last-page entries (section 4.4).
                        let mut li = 0;
                        while li < DTLBPorts {
                            if last_d[li].valid && pure::scope_overlap(&last_d[li].entry, &entry) {
                                last_d[li] = LAST_PAGE_EMPTY;
                            }
                            li += 1;
                        }
                        if last_i.valid && pure::scope_overlap(&last_i.entry, &entry) {
                            last_i = LAST_PAGE_EMPTY;
                        }
                        if w.is_i {
                            itlb_plru = pure::l1_fill(&mut itlb, &itlb_plru, ITLBWays, &entry);
                        } else {
                            dtlb_plru = pure::l1_fill(&mut dtlb, &dtlb_plru, DTLBWays, &entry);
                        }
                        // L2 fill, capped at the 2M unit. Overlap
                        // eviction is set-local: every overlapping
                        // entry shares the set index above the 2M
                        // offset. Victim is tree PLRU in the set.
                        let l2_sz = if w.leaf_size == PAGE_1G {
                            PAGE_2M
                        } else {
                            w.leaf_size
                        };
                        let l2_entry = TLBEntry {
                            vtag: pure::l1_vtag(vaddr, l2_sz),
                            ppn: if w.leaf_size == PAGE_1G {
                                (w.leaf_paddr.wrapping_shr(12)) & !0x1FFu64
                            } else {
                                entry.ppn
                            },
                            size: l2_sz,
                            ..entry
                        };
                        let l2_s = (vaddr.wrapping_shr(21) as usize) & (L2Sets - 1);
                        let mut set_entries = [TLB_ENTRY_EMPTY; 8];
                        let mut wy = 0;
                        while wy < L2Ways {
                            if l2_valid[l2_s][wy] {
                                let old = TLBEntry {
                                    valid: true,
                                    vtag: l2_base[l2_s][wy],
                                    ppn: l2_ppn[l2_s][wy],
                                    size: l2_size[l2_s][wy],
                                    asid: l2_asid[l2_s][wy],
                                    vmid: l2_vmid[l2_s][wy],
                                    perm: l2_perm[l2_s][wy],
                                    vs_perm: l2_vs_perm[l2_s][wy],
                                    a: l2_a[l2_s][wy],
                                    d: l2_d[l2_s][wy],
                                    global: l2_global[l2_s][wy],
                                    user: l2_user[l2_s][wy],
                                    pbmt: l2_pbmt[l2_s][wy],
                                    combined: l2_kind[l2_s][wy] != 0,
                                    kind: l2_kind[l2_s][wy],
                                    allow: l2_allow[l2_s][wy],
                                };
                                if pure::scope_overlap(&old, &l2_entry) {
                                    l2_valid[l2_s][wy] = false;
                                } else {
                                    set_entries[wy] = old;
                                }
                            }
                            wy += 1;
                        }
                        let vic = pure::plru_victim(&set_entries, 0, L2Ways, l2_plru[l2_s]);
                        l2_valid[l2_s][vic] = true;
                        l2_base[l2_s][vic] = l2_entry.vtag;
                        l2_size[l2_s][vic] = l2_sz;
                        l2_ppn[l2_s][vic] = l2_entry.ppn;
                        l2_perm[l2_s][vic] = w.leaf_perm;
                        l2_vs_perm[l2_s][vic] = entry.vs_perm;
                        l2_user[l2_s][vic] = w.leaf_user;
                        l2_pbmt[l2_s][vic] = w.leaf_pbmt;
                        l2_asid[l2_s][vic] = entry.asid;
                        l2_vmid[l2_s][vic] = entry.vmid;
                        l2_global[l2_s][vic] = w.leaf_global;
                        l2_a[l2_s][vic] = w.leaf_a;
                        l2_d[l2_s][vic] = w.leaf_d;
                        l2_kind[l2_s][vic] = entry.kind;
                        l2_allow[l2_s][vic] = entry.allow;
                        l2_plru[l2_s] = pure::plru_touch(L2Ways, l2_plru[l2_s], vic);
                    }

                    if !killed {
                        // Primary answer.
                        if w.is_i {
                            let resp = if w.park_kind == 2 {
                                pure::i_fault(&w.ireq, w.park_code, w.park_addr2, w.park_inst)
                            } else if self.pma_check_en
                                && !pure::pma_allows(w.leaf_paddr, 4, true, false)
                            {
                                pure::i_fault(&w.ireq, 1, 0, 0)
                            } else {
                                ITLBResp {
                                    valid: true,
                                    txn_id: w.ireq.txn_id,
                                    paddr: w.leaf_paddr,
                                    perm: w.leaf_perm,
                                    fault: ITLB_FAULT_NONE,
                                    fault_addr: 0,
                                    fault_addr2: 0,
                                    fault_inst: 0,
                                }
                            };
                            i_resp_q[i_resp_tail] = resp;
                            i_resp_gen[i_resp_tail] = w.gen;
                            i_resp_ident[i_resp_tail] = false;
                            i_resp_tid[i_resp_tail] = w.ireq.tid;
                            i_resp_tail = i_resp_tail.wrapping_add(1) % RespQueueDepth;
                            i_cnt = i_cnt.wrapping_add(1);
                        } else {
                            let resp = if w.park_kind == 2 {
                                pure::d_fault(&w.dreq, w.park_code, w.park_addr2, w.park_inst)
                            } else if self.pma_check_en
                                && !pure::d_pma_allows(
                                    w.leaf_paddr,
                                    w.dreq.size as u64,
                                    w.dreq.cmd,
                                )
                            {
                                pure::d_fault(
                                    &w.dreq,
                                    pure::access_fault_code(false, w.dreq.cmd),
                                    0,
                                    0,
                                )
                            } else {
                                let mut r = TRANSLATE_RESULT_EMPTY;
                                r.tag = w.dreq.tag;
                                r.paddr = w.leaf_paddr;
                                r.l1_hit = false;
                                r.memory_type = lsq_types::pure::classify_mem_type(
                                    &self.pma_regions,
                                    w.leaf_paddr,
                                    w.leaf_pbmt,
                                );
                                r.epoch = w.dreq.epoch;
                                r.tlb_hint = w.dreq.tlb_hint;
                                r
                            };
                            d_resp_q[d_resp_tail] = resp;
                            d_resp_gen[d_resp_tail] = w.gen;
                            d_resp_ident[d_resp_tail] = false;
                            d_resp_tid[d_resp_tail] = w.dreq.tid;
                            d_resp_tail = d_resp_tail.wrapping_add(1) % RespQueueDepth;
                            d_cnt = d_cnt.wrapping_add(1);
                        }
                    }

                    if !killed && w.park_kind == 1 {
                        let pma_ok = !self.pma_check_en
                            || pure::pma_allows(
                                w.leaf_paddr,
                                if w.is_i { 4 } else { w.dreq.size as u64 },
                                w.is_i || w.dreq.cmd == MMU_CMD_LD_X,
                                !w.is_i && pure::needs_dirty(w.dreq.cmd),
                            );
                        if pma_ok {
                            let lp = LastPageEntry {
                                valid: true,
                                entry,
                                satp: if w.is_i { w.ireq.satp } else { w.dreq.satp },
                                vsatp: w.vsatp,
                                hgatp: w.hgatp,
                                two_stage: w.two_stage,
                            };
                            if w.is_i {
                                last_i = lp;
                            } else if (w.lane as usize) < DTLBPorts {
                                last_d[w.lane as usize] = lp;
                            }
                        }
                    }

                    // Waiter fan-out: each waiter keeps its own
                    // identity, offset, permission, and fault class.
                    // A waiter the primary outcome cannot answer
                    // re-queues as a normal miss.
                    if w.is_i {
                        let mut qi = 0;
                        while qi < mq_i_cnt {
                            let qm = mq_i[mq_i_head.wrapping_add(qi) % MissQueueDepth];
                            if qm.joined
                                && qm.gen == w.gen
                                && pure::same_miss_key_i(&qm.ireq, &w.ireq)
                            {
                                let waiter_killed = qm.gen < eff_gen
                                    || (qm.ireq.tid < NT
                                        && qm.tlbi_gen < eff_tlbi_gen[qm.ireq.tid]);
                                if waiter_killed {
                                    // Epoch-killed waiter: remove.
                                    let mut j = qi;
                                    while j + 1 < mq_i_cnt {
                                        let a = mq_i_head.wrapping_add(j) % MissQueueDepth;
                                        let b = mq_i_head.wrapping_add(j + 1) % MissQueueDepth;
                                        mq_i[a] = mq_i[b];
                                        j += 1;
                                    }
                                    mq_i_cnt -= 1;
                                } else if killed {
                                    // Primary epoch-killed, waiter
                                    // not: re-queue as a normal miss.
                                    let a = mq_i_head.wrapping_add(qi) % MissQueueDepth;
                                    mq_i[a].joined = false;
                                    mq_i[a].l2_done = false;
                                    mq_i[a].gen = eff_gen;
                                    qi += 1;
                                } else if w.park_kind == 1
                                    && pure::i_perm_ok(w.leaf_perm, w.leaf_user, pure::i_eff_priv(&qm.ireq, w.two_stage))
                                    && w.leaf_a
                                    && i_cnt < RespQueueDepth
                                {
                                    let pa = pure::l1_hit_paddr(&entry, qm.ireq.vaddr);
                                    let resp = if self.pma_check_en
                                        && !pure::pma_allows(pa, 4, true, false)
                                    {
                                        pure::i_fault(&qm.ireq, 1, 0, 0)
                                    } else {
                                        ITLBResp {
                                            valid: true,
                                            txn_id: qm.ireq.txn_id,
                                            paddr: pa,
                                            perm: w.leaf_perm,
                                            fault: ITLB_FAULT_NONE,
                                            fault_addr: 0,
                                            fault_addr2: 0,
                                            fault_inst: 0,
                                        }
                                    };
                                    i_resp_q[i_resp_tail] = resp;
                                    i_resp_gen[i_resp_tail] = qm.gen;
                                    i_resp_ident[i_resp_tail] = false;
                                    i_resp_tid[i_resp_tail] = qm.ireq.tid;
                                    i_resp_tail = i_resp_tail.wrapping_add(1) % RespQueueDepth;
                                    i_cnt = i_cnt.wrapping_add(1);
                                    let mut j = qi;
                                    while j + 1 < mq_i_cnt {
                                        let a = mq_i_head.wrapping_add(j) % MissQueueDepth;
                                        let b = mq_i_head.wrapping_add(j + 1) % MissQueueDepth;
                                        mq_i[a] = mq_i[b];
                                        j += 1;
                                    }
                                    mq_i_cnt -= 1;
                                } else if w.park_kind == 2
                                    && w.park_fault_access
                                    && i_cnt < RespQueueDepth
                                {
                                    // An implicit access fault
                                    // answers each waiter with
                                    // its fixed code (4.11).
                                    let code = if w.park_class == 3 {
                                        w.park_code
                                    } else {
                                        pure::access_fault_code(true, 0)
                                    };
                                    i_resp_q[i_resp_tail] = pure::i_fault(&qm.ireq, code, 0, 0);
                                    i_resp_gen[i_resp_tail] = qm.gen;
                                    i_resp_ident[i_resp_tail] = false;
                                    i_resp_tid[i_resp_tail] = qm.ireq.tid;
                                    i_resp_tail = i_resp_tail.wrapping_add(1) % RespQueueDepth;
                                    i_cnt = i_cnt.wrapping_add(1);
                                    let mut j = qi;
                                    while j + 1 < mq_i_cnt {
                                        let a = mq_i_head.wrapping_add(j) % MissQueueDepth;
                                        let b = mq_i_head.wrapping_add(j + 1) % MissQueueDepth;
                                        mq_i[a] = mq_i[b];
                                        j += 1;
                                    }
                                    mq_i_cnt -= 1;
                                } else {
                                    // Re-queue as a normal miss.
                                    let a = mq_i_head.wrapping_add(qi) % MissQueueDepth;
                                    mq_i[a].joined = false;
                                    mq_i[a].l2_done = false;
                                    mq_i[a].gen = eff_gen;
                                    qi += 1;
                                }
                            } else {
                                qi += 1;
                            }
                        }
                    } else {
                        let mut qi = 0;
                        while qi < mq_d_cnt {
                            let qm = mq_d[mq_d_head.wrapping_add(qi) % MissQueueDepth];
                            if qm.joined
                                && qm.gen == w.gen
                                && pure::same_miss_key_d(&qm.dreq, &w.dreq)
                            {
                                let perm_ok = pure::d_perm_ok(
                                    w.leaf_perm,
                                    w.leaf_user,
                                    pure::d_eff_priv(&qm.dreq),
                                    pure::d_stage_sum(&qm.dreq, w.two_stage),
                                    qm.dreq.mxr,
                                    qm.dreq.cmd,
                                );
                                let ad_ok = pure::ad_hit_ok(
                                    w.leaf_a,
                                    w.leaf_d,
                                    pure::needs_dirty(qm.dreq.cmd),
                                );
                                // Answer kind: 0 re-queue, 1 success,
                                // 2 fault, 3 remove (killed).
                                let mut answer = 0u8;
                                let mut code = 0u16;
                                let waiter_killed = qm.gen < eff_gen
                                    || (qm.dreq.tid < NT
                                        && qm.tlbi_gen < eff_tlbi_gen[qm.dreq.tid]);
                                if waiter_killed {
                                    answer = 3;
                                } else if w.park_kind == 1 {
                                    if !perm_ok
                                        && pure::d_guest_denied(
                                            w.two_stage,
                                            w.vs_perm,
                                            w.vs_user,
                                            pure::d_eff_priv(&qm.dreq),
                                            pure::d_stage_sum(&qm.dreq, w.two_stage),
                                            pure::d_vs_mxr(&qm.dreq),
                                            qm.dreq.cmd,
                                        )
                                    {
                                        // Guest-denied waiter: a
                                        // miss, re-queued to walk
                                        // and re-derive the tail
                                        // (sections 4.5, 4.11).
                                        answer = 0;
                                    } else if !perm_ok {
                                        answer = 2;
                                        code = pure::d_deny_code(
                                            w.two_stage,
                                            w.vs_perm,
                                            w.vs_user,
                                            pure::d_eff_priv(&qm.dreq),
                                            pure::d_stage_sum(&qm.dreq, w.two_stage),
                                            pure::d_vs_mxr(&qm.dreq),
                                            qm.dreq.cmd,
                                        );
                                    } else if ad_ok {
                                        answer = 1;
                                    }
                                } else if w.park_fill && !pure::needs_dirty(qm.dreq.cmd) {
                                    if perm_ok && w.leaf_a {
                                        answer = 1;
                                    } else if !perm_ok
                                        && pure::d_guest_denied(
                                            w.two_stage,
                                            w.vs_perm,
                                            w.vs_user,
                                            pure::d_eff_priv(&qm.dreq),
                                            pure::d_stage_sum(&qm.dreq, w.two_stage),
                                            pure::d_vs_mxr(&qm.dreq),
                                            qm.dreq.cmd,
                                        )
                                    {
                                        answer = 0;
                                    } else if !perm_ok {
                                        answer = 2;
                                        code = pure::d_deny_code(
                                            w.two_stage,
                                            w.vs_perm,
                                            w.vs_user,
                                            pure::d_eff_priv(&qm.dreq),
                                            pure::d_stage_sum(&qm.dreq, w.two_stage),
                                            pure::d_vs_mxr(&qm.dreq),
                                            qm.dreq.cmd,
                                        );
                                    }
                                } else if w.park_fault_access {
                                    answer = 2;
                                    code = if w.park_class == 3 {
                                        w.park_code
                                    } else {
                                        pure::access_fault_code(false, qm.dreq.cmd)
                                    };
                                } else if w.park_class == 1 {
                                    // Guest fault waiter: the
                                    // tail names the primary
                                    // guest address, not this
                                    // waiter address offset, so
                                    // the waiter re-queues and
                                    // its walk re-derives it.
                                    answer = 0;
                                } else if pure::same_perm_class(qm.dreq.cmd, w.dreq.cmd)
                                {
                                    answer = 2;
                                    code = pure::fault_class_code(w.park_class, false, qm.dreq.cmd);
                                }
                                if answer != 0 && answer != 3 && d_cnt >= RespQueueDepth {
                                    answer = 0;
                                }
                                if answer == 0 {
                                    let a = mq_d_head.wrapping_add(qi) % MissQueueDepth;
                                    mq_d[a].joined = false;
                                    mq_d[a].l2_done = false;
                                    mq_d[a].gen = eff_gen;
                                    qi += 1;
                                } else {
                                    if answer == 1 {
                                        let pa = pure::l1_hit_paddr(&entry, qm.dreq.vaddr);
                                        let resp = if self.pma_check_en
                                            && !pure::d_pma_allows(
                                                pa,
                                                qm.dreq.size as u64,
                                                qm.dreq.cmd,
                                            ) {
                                            pure::d_fault(
                                                &qm.dreq,
                                                pure::access_fault_code(false, qm.dreq.cmd),
                                                0,
                                                0,
                                            )
                                        } else {
                                            let mut r = TRANSLATE_RESULT_EMPTY;
                                            r.tag = qm.dreq.tag;
                                            r.paddr = pa;
                                            r.l1_hit = false;
                                            r.memory_type = lsq_types::pure::classify_mem_type(
                                                &self.pma_regions,
                                                pa,
                                                w.leaf_pbmt,
                                            );
                                            r.epoch = qm.dreq.epoch;
                                            r.tlb_hint = qm.dreq.tlb_hint;
                                            r
                                        };
                                        d_resp_q[d_resp_tail] = resp;
                                        d_resp_gen[d_resp_tail] = qm.gen;
                                        d_resp_ident[d_resp_tail] = false;
                                        d_resp_tid[d_resp_tail] = qm.dreq.tid;
                                        d_resp_tail = d_resp_tail.wrapping_add(1) % RespQueueDepth;
                                        d_cnt = d_cnt.wrapping_add(1);
                                    } else if answer == 2 {
                                        // Only a page or access
                                        // answer reaches here, and
                                        // its tail is zero; a guest
                                        // waiter re-queued above.
                                        d_resp_q[d_resp_tail] =
                                            pure::d_fault(&qm.dreq, code, 0, 0);
                                        d_resp_gen[d_resp_tail] = qm.gen;
                                        d_resp_ident[d_resp_tail] = false;
                                        d_resp_tid[d_resp_tail] = qm.dreq.tid;
                                        d_resp_tail = d_resp_tail.wrapping_add(1) % RespQueueDepth;
                                        d_cnt = d_cnt.wrapping_add(1);
                                    }
                                    let mut j = qi;
                                    while j + 1 < mq_d_cnt {
                                        let a = mq_d_head.wrapping_add(j) % MissQueueDepth;
                                        let b = mq_d_head.wrapping_add(j + 1) % MissQueueDepth;
                                        mq_d[a] = mq_d[b];
                                        j += 1;
                                    }
                                    mq_d_cnt -= 1;
                                }
                            } else {
                                qi += 1;
                            }
                        }
                    }
                    walkers[wi] = WALK_STATE_EMPTY;
                }
            }
            wi += 1;
        }

        // 5. A/D CAS issue: wait_ad sets only with a swap in flight.
        // A not-ready port retries in a later cycle.
        let mut wi = 0;
        let mut ad_issued = false;
        while wi < NumWalkers && !ad_issued {
            if walkers[wi].active && walkers[wi].ad_pending {
                if self.mmu_pl2_ad_write.rdy() {
                    self.mmu_pl2_ad_write.call(MMUADWrite {
                        space: 0,
                        paddr: walkers[wi].leaf_pte_paddr,
                        expected_pte: walkers[wi].leaf_pte,
                        new_pte: walkers[wi].leaf_new_pte,
                        id: wi,
                    });
                    walkers[wi].ad_pending = false;
                    walkers[wi].wait_ad = true;
                    ad_issued = true;
                }
            }
            wi += 1;
        }

        // 5b. L2 TLB probe (section 4.6): each L1 miss probes the
        // shared L2 before any walker grant. At most L2ReqPerCycle
        // probes run; one bank serves one request; contention queues
        // and retries, never drops to the walker. A hit refills the
        // requesting L1 and answers with l1_hit clear; a permission
        // fault answers with no walk; a deficient A/D bit goes to
        // the walk; a miss grants a walker and is not probed again.
        let mut probes = 0usize;
        let mut l2_bank_used = 0u64;
        if !fence_block {
            let mut att = 0;
            while att < 2 && probes < L2ReqPerCycle {
                let side = rr_side.wrapping_add(att) % 2;
                att += 1;
                if side == 0 {
                    let mut qi = 0;
                    while qi < mq_d_cnt && probes < L2ReqPerCycle {
                        let qm = mq_d[mq_d_head.wrapping_add(qi) % MissQueueDepth];
                        if qm.joined || qm.l2_done || qm.gen < eff_gen || (qm.dreq.tid < NT && eff_tlbi_active[qm.dreq.tid]) {
                            qi += 1;
                            continue;
                        }
                        let req = qm.dreq;
                        let two_stage = pure::d_two_stage(&req);
                        let asid = (if two_stage { req.vsatp } else { req.satp }.wrapping_shr(44)
                            & 0xFFFF) as u16;
                        let vmid = (req.hgatp.wrapping_shr(44) & 0x3FFF) as u16;
                        let set = (req.vaddr.wrapping_shr(21) as usize) & (L2Sets - 1);
                        let bank = set % L2Banks;
                        if l2_bank_used & (1u64 << bank) != 0 {
                            qi += 1;
                            continue;
                        }
                        let mut hit = TLB_ENTRY_EMPTY;
                        let mut hit_way = 0usize;
                        let mut hit_found = false;
                        let mut hit_count = 0usize;
                        let mut wy = 0;
                        while wy < L2Ways {
                            if l2_valid[set][wy] {
                                let e = TLBEntry {
                                    valid: true,
                                    vtag: l2_base[set][wy],
                                    ppn: l2_ppn[set][wy],
                                    size: l2_size[set][wy],
                                    asid: l2_asid[set][wy],
                                    vmid: l2_vmid[set][wy],
                                    perm: l2_perm[set][wy],
                                    vs_perm: l2_vs_perm[set][wy],
                                    a: l2_a[set][wy],
                                    d: l2_d[set][wy],
                                    global: l2_global[set][wy],
                                    user: l2_user[set][wy],
                                    pbmt: l2_pbmt[set][wy],
                                    combined: l2_kind[set][wy] != 0,
                                    kind: l2_kind[set][wy],
                                    allow: l2_allow[set][wy],
                                };
                                if e.kind == two_stage as u8
                                    && pure::entry_matches(&e, req.vaddr, asid, vmid)
                                {
                                    hit = e;
                                    hit_way = wy;
                                    hit_found = true;
                                    hit_count += 1;
                                }
                            }
                            wy += 1;
                        }
                        assert!(hit_count <= 1, "MMU L2 TLB multi-hit (spec section 0)");
                        if !hit_found {
                            l2_bank_used |= 1u64 << bank;
                            probes += 1;
                            let a = mq_d_head.wrapping_add(qi) % MissQueueDepth;
                            mq_d[a].l2_done = true;
                            qi += 1;
                            continue;
                        }
                        let eff_priv = pure::d_eff_priv(&req);
                        let perm_ok =
                            pure::d_allow_ok(hit.allow, eff_priv, pure::d_stage_sum(&req, two_stage), req.mxr, req.cmd);
                        let ad_ok = pure::ad_hit_ok(hit.a, hit.d, pure::needs_dirty(req.cmd));
                        if pure::pbmt_hit_refused(
                            hit.pbmt,
                            two_stage,
                            req.menvcfg_pbmt,
                            req.henvcfg_pbmt,
                        ) || (perm_ok && !ad_ok)
                            || (!perm_ok
                                && pure::d_guest_denied(
                                    two_stage,
                                    hit.vs_perm,
                                    hit.user,
                                    eff_priv,
                                    pure::d_stage_sum(&req, two_stage),
                                    pure::d_vs_mxr(&req),
                                    req.cmd,
                                ))
                        {
                            // Gate refused since the fill,
                            // deficient A/D, or a guest denial
                            // with no guest address in the row:
                            // go to the walk (sections 4.6, 4.11).
                            l2_bank_used |= 1u64 << bank;
                            probes += 1;
                            let a = mq_d_head.wrapping_add(qi) % MissQueueDepth;
                            mq_d[a].l2_done = true;
                            qi += 1;
                            continue;
                        }
                        if d_cnt >= RespQueueDepth {
                            qi += 1; // answer holds; probe retries
                            continue;
                        }
                        l2_bank_used |= 1u64 << bank;
                        probes += 1;
                        l2_plru[set] = pure::plru_touch(L2Ways, l2_plru[set], hit_way);
                        let success = perm_ok;
                        if success {
                            let mut li = 0;
                            while li < DTLBPorts {
                                if last_d[li].valid && pure::scope_overlap(&last_d[li].entry, &hit)
                                {
                                    last_d[li] = LAST_PAGE_EMPTY;
                                }
                                li += 1;
                            }
                            if last_i.valid && pure::scope_overlap(&last_i.entry, &hit) {
                                last_i = LAST_PAGE_EMPTY;
                            }
                            dtlb_plru = pure::l1_fill(&mut dtlb, &dtlb_plru, DTLBWays, &hit);
                        }
                        // Primary answer from the refilled entry.
                        let pa = pure::l1_hit_paddr(&hit, req.vaddr);
                        let pma_ok = !self.pma_check_en
                            || pure::d_pma_allows(pa, req.size as u64, req.cmd);
                        let resp = if !success {
                            let code = pure::d_deny_code(
                                two_stage,
                                hit.vs_perm,
                                hit.user,
                                eff_priv,
                                pure::d_stage_sum(&req, two_stage),
                                pure::d_vs_mxr(&req),
                                req.cmd,
                            );
                            pure::d_fault(&req, code, 0, 0)
                        } else if !pma_ok {
                            pure::d_fault(&req, pure::access_fault_code(false, req.cmd), 0, 0)
                        } else {
                            let mut r = TRANSLATE_RESULT_EMPTY;
                            r.tag = req.tag;
                            r.paddr = pa;
                            r.l1_hit = false;
                            r.memory_type =
                                lsq_types::pure::classify_mem_type(&self.pma_regions, pa, hit.pbmt);
                            r.epoch = req.epoch;
                            r.tlb_hint = req.tlb_hint;
                            r
                        };
                        d_resp_q[d_resp_tail] = resp;
                        d_resp_gen[d_resp_tail] = qm.gen;
                        d_resp_ident[d_resp_tail] = false;
                        d_resp_tid[d_resp_tail] = qm.dreq.tid;
                        d_resp_tail = d_resp_tail.wrapping_add(1) % RespQueueDepth;
                        d_cnt = d_cnt.wrapping_add(1);
                        if success && pma_ok && (qm.lane as usize) < DTLBPorts {
                            last_d[qm.lane as usize] = LastPageEntry {
                                valid: true,
                                entry: hit,
                                satp: req.satp,
                                vsatp: req.vsatp,
                                hgatp: req.hgatp,
                                two_stage,
                            };
                        }
                        // Waiter fan-out, each by its own class.
                        let mut p_idx = qi;
                        let mut wqi = 0;
                        while wqi < mq_d_cnt {
                            let wqm = mq_d[mq_d_head.wrapping_add(wqi) % MissQueueDepth];
                            if !(wqm.joined
                                && wqm.gen == qm.gen
                                && pure::same_miss_key_d(&wqm.dreq, &req))
                            {
                                wqi += 1;
                                continue;
                            }
                            let wreq = wqm.dreq;
                            let w_perm = pure::d_allow_ok(
                                hit.allow,
                                pure::d_eff_priv(&wreq),
                                pure::d_stage_sum(&wreq, two_stage),
                                wreq.mxr,
                                wreq.cmd,
                            );
                            let w_ad =
                                pure::ad_hit_ok(hit.a, hit.d, pure::needs_dirty(wreq.cmd));
                            // 0 requeue-probe, 1 success, 2 fault, 3 requeue-walk
                            let mut answer: u8;
                            if !w_perm
                                && pure::d_guest_denied(
                                    two_stage,
                                    hit.vs_perm,
                                    hit.user,
                                    pure::d_eff_priv(&wreq),
                                    pure::d_stage_sum(&wreq, two_stage),
                                    pure::d_vs_mxr(&wreq),
                                    wreq.cmd,
                                )
                            {
                                // Guest-denied waiter re-queues
                                // to the walk (sections 4.5, 4.11).
                                answer = 3;
                            } else if !w_perm {
                                answer = 2;
                            } else if !w_ad {
                                answer = 3;
                            } else {
                                answer = 1;
                            }
                            if (answer == 1 || answer == 2) && d_cnt >= RespQueueDepth {
                                answer = 0;
                            }
                            if answer == 0 || answer == 3 {
                                let a = mq_d_head.wrapping_add(wqi) % MissQueueDepth;
                                mq_d[a].joined = false;
                                mq_d[a].l2_done = answer == 3;
                                mq_d[a].gen = eff_gen;
                                wqi += 1;
                            } else {
                                let wpa = pure::l1_hit_paddr(&hit, wreq.vaddr);
                                let wresp = if answer == 2 {
                                    let code = pure::d_deny_code(
                                        two_stage,
                                        hit.vs_perm,
                                        hit.user,
                                        pure::d_eff_priv(&wreq),
                                        pure::d_stage_sum(&wreq, two_stage),
                                        pure::d_vs_mxr(&wreq),
                                        wreq.cmd,
                                    );
                                    pure::d_fault(&wreq, code, 0, 0)
                                } else if self.pma_check_en
                                    && !pure::d_pma_allows(
                                        wpa,
                                        wreq.size as u64,
                                        wreq.cmd,
                                    )
                                {
                                    pure::d_fault(
                                        &wreq,
                                        pure::access_fault_code(false, wreq.cmd),
                                        0,
                                        0,
                                    )
                                } else {
                                    let mut r = TRANSLATE_RESULT_EMPTY;
                                    r.tag = wreq.tag;
                                    r.paddr = wpa;
                                    r.l1_hit = false;
                                    r.memory_type = lsq_types::pure::classify_mem_type(
                                        &self.pma_regions,
                                        wpa,
                                        hit.pbmt,
                                    );
                                    r.epoch = wreq.epoch;
                                    r.tlb_hint = wreq.tlb_hint;
                                    r
                                };
                                d_resp_q[d_resp_tail] = wresp;
                                d_resp_gen[d_resp_tail] = wqm.gen;
                                d_resp_ident[d_resp_tail] = false;
                                d_resp_tid[d_resp_tail] = wqm.dreq.tid;
                                d_resp_tail = d_resp_tail.wrapping_add(1) % RespQueueDepth;
                                d_cnt = d_cnt.wrapping_add(1);
                                if answer == 1 && (wqm.lane as usize) < DTLBPorts {
                                    last_d[wqm.lane as usize] = LastPageEntry {
                                        valid: true,
                                        entry: hit,
                                        satp: wreq.satp,
                                        vsatp: wreq.vsatp,
                                        hgatp: wreq.hgatp,
                                        two_stage,
                                    };
                                }
                                let mut j = wqi;
                                while j + 1 < mq_d_cnt {
                                    let a = mq_d_head.wrapping_add(j) % MissQueueDepth;
                                    let b = mq_d_head.wrapping_add(j + 1) % MissQueueDepth;
                                    mq_d[a] = mq_d[b];
                                    j += 1;
                                }
                                mq_d_cnt -= 1;
                                if wqi < p_idx {
                                    p_idx -= 1;
                                }
                            }
                        }
                        // Remove the primary.
                        let mut j = p_idx;
                        while j + 1 < mq_d_cnt {
                            let a = mq_d_head.wrapping_add(j) % MissQueueDepth;
                            let b = mq_d_head.wrapping_add(j + 1) % MissQueueDepth;
                            mq_d[a] = mq_d[b];
                            j += 1;
                        }
                        mq_d_cnt -= 1;
                        qi = p_idx;
                    }
                } else {
                    let mut qi = 0;
                    while qi < mq_i_cnt && probes < L2ReqPerCycle {
                        let qm = mq_i[mq_i_head.wrapping_add(qi) % MissQueueDepth];
                        if qm.joined || qm.l2_done || qm.gen < eff_gen || (qm.ireq.tid < NT && eff_tlbi_active[qm.ireq.tid]) {
                            qi += 1;
                            continue;
                        }
                        let req = qm.ireq;
                        let two_stage = (req.v || req.force_virt)
                            && (((req.vsatp.wrapping_shr(60) & 0xF) == 8)
                                || ((req.hgatp.wrapping_shr(60) & 0xF) == 8));
                        let asid = (if two_stage { req.vsatp } else { req.satp }.wrapping_shr(44)
                            & 0xFFFF) as u16;
                        let vmid = (req.hgatp.wrapping_shr(44) & 0x3FFF) as u16;
                        let set = (req.vaddr.wrapping_shr(21) as usize) & (L2Sets - 1);
                        let bank = set % L2Banks;
                        if l2_bank_used & (1u64 << bank) != 0 {
                            qi += 1;
                            continue;
                        }
                        let mut hit = TLB_ENTRY_EMPTY;
                        let mut hit_way = 0usize;
                        let mut hit_found = false;
                        let mut hit_count = 0usize;
                        let mut wy = 0;
                        while wy < L2Ways {
                            if l2_valid[set][wy] {
                                let e = TLBEntry {
                                    valid: true,
                                    vtag: l2_base[set][wy],
                                    ppn: l2_ppn[set][wy],
                                    size: l2_size[set][wy],
                                    asid: l2_asid[set][wy],
                                    vmid: l2_vmid[set][wy],
                                    perm: l2_perm[set][wy],
                                    vs_perm: l2_vs_perm[set][wy],
                                    a: l2_a[set][wy],
                                    d: l2_d[set][wy],
                                    global: l2_global[set][wy],
                                    user: l2_user[set][wy],
                                    pbmt: l2_pbmt[set][wy],
                                    combined: l2_kind[set][wy] != 0,
                                    kind: l2_kind[set][wy],
                                    allow: l2_allow[set][wy],
                                };
                                if e.kind == two_stage as u8
                                    && pure::entry_matches(&e, req.vaddr, asid, vmid)
                                {
                                    hit = e;
                                    hit_way = wy;
                                    hit_found = true;
                                    hit_count += 1;
                                }
                            }
                            wy += 1;
                        }
                        assert!(hit_count <= 1, "MMU L2 TLB multi-hit (spec section 0)");
                        if !hit_found {
                            l2_bank_used |= 1u64 << bank;
                            probes += 1;
                            let a = mq_i_head.wrapping_add(qi) % MissQueueDepth;
                            mq_i[a].l2_done = true;
                            qi += 1;
                            continue;
                        }
                        let perm_ok = pure::i_allow_ok(hit.allow, pure::i_eff_priv(&req, two_stage));
                        if pure::pbmt_hit_refused(
                            hit.pbmt,
                            two_stage,
                            req.menvcfg_pbmt,
                            req.henvcfg_pbmt,
                        ) || (perm_ok && !hit.a)
                            || (!perm_ok
                                && pure::i_guest_denied(
                                    two_stage,
                                    hit.vs_perm,
                                    hit.user,
                                    pure::i_eff_priv(&req, two_stage),
                                ))
                        {
                            l2_bank_used |= 1u64 << bank;
                            probes += 1;
                            let a = mq_i_head.wrapping_add(qi) % MissQueueDepth;
                            mq_i[a].l2_done = true;
                            qi += 1;
                            continue;
                        }
                        if i_cnt >= RespQueueDepth {
                            qi += 1;
                            continue;
                        }
                        l2_bank_used |= 1u64 << bank;
                        probes += 1;
                        l2_plru[set] = pure::plru_touch(L2Ways, l2_plru[set], hit_way);
                        let success = perm_ok;
                        if success {
                            let mut li = 0;
                            while li < DTLBPorts {
                                if last_d[li].valid && pure::scope_overlap(&last_d[li].entry, &hit)
                                {
                                    last_d[li] = LAST_PAGE_EMPTY;
                                }
                                li += 1;
                            }
                            if last_i.valid && pure::scope_overlap(&last_i.entry, &hit) {
                                last_i = LAST_PAGE_EMPTY;
                            }
                            itlb_plru = pure::l1_fill(&mut itlb, &itlb_plru, ITLBWays, &hit);
                        }
                        let pa = pure::l1_hit_paddr(&hit, req.vaddr);
                        let pma_ok = !self.pma_check_en || pure::pma_allows(pa, 4, true, false);
                        let resp = if !success {
                            pure::i_fault(
                                &req,
                                pure::i_deny_code(two_stage, hit.vs_perm, hit.user, pure::i_eff_priv(&req, two_stage)),
                                0,
                                0,
                            )
                        } else if !pma_ok {
                            pure::i_fault(&req, 1, 0, 0)
                        } else {
                            ITLBResp {
                                valid: true,
                                txn_id: req.txn_id,
                                paddr: pa,
                                perm: hit.perm,
                                fault: ITLB_FAULT_NONE,
                                fault_addr: 0,
                                fault_addr2: 0,
                                fault_inst: 0,
                            }
                        };
                        i_resp_q[i_resp_tail] = resp;
                        i_resp_gen[i_resp_tail] = qm.gen;
                        i_resp_ident[i_resp_tail] = false;
                        i_resp_tid[i_resp_tail] = qm.ireq.tid;
                        i_resp_tail = i_resp_tail.wrapping_add(1) % RespQueueDepth;
                        i_cnt = i_cnt.wrapping_add(1);
                        if success && pma_ok {
                            last_i = LastPageEntry {
                                valid: true,
                                entry: hit,
                                satp: req.satp,
                                vsatp: req.vsatp,
                                hgatp: req.hgatp,
                                two_stage,
                            };
                        }
                        let mut p_idx = qi;
                        let mut wqi = 0;
                        while wqi < mq_i_cnt {
                            let wqm = mq_i[mq_i_head.wrapping_add(wqi) % MissQueueDepth];
                            if !(wqm.joined
                                && wqm.gen == qm.gen
                                && pure::same_miss_key_i(&wqm.ireq, &req))
                            {
                                wqi += 1;
                                continue;
                            }
                            let wreq = wqm.ireq;
                            let w_perm = pure::i_allow_ok(hit.allow, pure::i_eff_priv(&wreq, two_stage));
                            let mut answer = if !w_perm
                                && pure::i_guest_denied(
                                    two_stage,
                                    hit.vs_perm,
                                    hit.user,
                                    pure::i_eff_priv(&wreq, two_stage),
                                )
                            {
                                3u8
                            } else if !w_perm {
                                2u8
                            } else if !hit.a {
                                3u8
                            } else {
                                1u8
                            };
                            if (answer == 1 || answer == 2) && i_cnt >= RespQueueDepth {
                                answer = 0;
                            }
                            if answer == 0 || answer == 3 {
                                let a = mq_i_head.wrapping_add(wqi) % MissQueueDepth;
                                mq_i[a].joined = false;
                                mq_i[a].l2_done = answer == 3;
                                mq_i[a].gen = eff_gen;
                                wqi += 1;
                            } else {
                                let wpa = pure::l1_hit_paddr(&hit, wreq.vaddr);
                                let wresp = if answer == 2 {
                                    pure::i_fault(
                                        &wreq,
                                        pure::i_deny_code(
                                            two_stage,
                                            hit.vs_perm,
                                            hit.user,
                                            pure::i_eff_priv(&wreq, two_stage),
                                        ),
                                        0,
                                        0,
                                    )
                                } else if self.pma_check_en
                                    && !pure::pma_allows(wpa, 4, true, false)
                                {
                                    pure::i_fault(&wreq, 1, 0, 0)
                                } else {
                                    ITLBResp {
                                        valid: true,
                                        txn_id: wreq.txn_id,
                                        paddr: wpa,
                                        perm: hit.perm,
                                        fault: ITLB_FAULT_NONE,
                                        fault_addr: 0,
                                        fault_addr2: 0,
                                        fault_inst: 0,
                                    }
                                };
                                i_resp_q[i_resp_tail] = wresp;
                                i_resp_gen[i_resp_tail] = wqm.gen;
                                i_resp_ident[i_resp_tail] = false;
                                i_resp_tid[i_resp_tail] = wqm.ireq.tid;
                                i_resp_tail = i_resp_tail.wrapping_add(1) % RespQueueDepth;
                                i_cnt = i_cnt.wrapping_add(1);
                                if answer == 1 {
                                    last_i = LastPageEntry {
                                        valid: true,
                                        entry: hit,
                                        satp: wreq.satp,
                                        vsatp: wreq.vsatp,
                                        hgatp: wreq.hgatp,
                                        two_stage,
                                    };
                                }
                                let mut j = wqi;
                                while j + 1 < mq_i_cnt {
                                    let a = mq_i_head.wrapping_add(j) % MissQueueDepth;
                                    let b = mq_i_head.wrapping_add(j + 1) % MissQueueDepth;
                                    mq_i[a] = mq_i[b];
                                    j += 1;
                                }
                                mq_i_cnt -= 1;
                                if wqi < p_idx {
                                    p_idx -= 1;
                                }
                            }
                        }
                        let mut j = p_idx;
                        while j + 1 < mq_i_cnt {
                            let a = mq_i_head.wrapping_add(j) % MissQueueDepth;
                            let b = mq_i_head.wrapping_add(j + 1) % MissQueueDepth;
                            mq_i[a] = mq_i[b];
                            j += 1;
                        }
                        mq_i_cnt -= 1;
                        qi = p_idx;
                    }
                }
            }
        }

        // 6. Issue PTE reads for active walkers and grant misses.
        // Grant gates on the fence; joined waiters never grant.
        // Before each table read the walker consults the walk
        // cache (section 4.7): at most WalkCacheLookupsPerCycle lookups
        // run in one cycle, excess walkers wait and retry, no
        // lookup drops and no walk restarts. A hit supplies the
        // next table base and skips that table read. A guest-stage
        // translation first consults the L2 guest-stage rows under
        // the same probe rate and bank rule as section 4.6.
        let mut wc_lookups = 0usize;
        let mut i_walk_active = false;
        {
            let mut k = 0;
            while k < NumWalkers {
                if walkers[k].active && walkers[k].is_i {
                    i_walk_active = true;
                }
                k += 1;
            }
        }
        let mut wi = 0;
        while wi < NumWalkers {
            let w = walkers[wi];
            if w.active && !w.wait_resp && !w.wait_ad && !w.ad_pending && w.park_kind == 0 {
                if w.ad_reread {
                    if self.mmu_pl2_req.rdy() {
                        self.mmu_pl2_req.call(MMUPL2Req {
                            space: 0,
                            paddr: w.leaf_pte_paddr,
                            size: 8,
                            id: wi,
                        });
                        walkers[wi].wait_resp = true;
                        walkers[wi].ad_reread = false;
                        walkers[wi].ad_reread_wait = true;
                    }
                } else if w.timer > 1 {
                    walkers[wi].timer = w.timer.wrapping_sub(1);
                } else {
                    let vaddr = if w.is_i { w.ireq.vaddr } else { w.dreq.vaddr };
                    let mut issue_read = false;
                    if w.stage == 1 && w.ptbase == 0 {
                        // Virtual-supervisor table fetch: consult the
                        // walk cache, else translate the table guest
                        // address nested (or directly, bare guest).
                        // The bottom level holds leaves, no pointer
                        // array stands for it.
                        if w.vs_level == 0 {
                            if (w.hgatp.wrapping_shr(60) & 0xF) == 0 {
                                walkers[wi].ptbase = w.vs_table_gpa;
                                walkers[wi].level = 0;
                                issue_read = true;
                            } else {
                                let gpa = w.vs_table_gpa;
                                pure::start_guest(&mut walkers[wi], 1, gpa);
                            }
                        } else if wc_lookups < WalkCacheLookupsPerCycle {
                            wc_lookups += 1;
                            let arr = pure::wc_array(1, w.vs_level);
                            let prefix = pure::wc_prefix(vaddr, w.vs_level);
                            let asid = (w.vsatp.wrapping_shr(44) & 0xFFFF) as u16;
                            let vmid = (w.hgatp.wrapping_shr(44) & 0x3FFF) as u16;
                            let mut hit_ppn = 0u64;
                            let mut hit = false;
                            let mut hit_global = false;
                            let mut hit_count = 0usize;
                            let mut si = 0;
                            while si < WalkCacheEntriesPerLevel {
                                if pure::wc_matches(&wc[arr][si], 1, w.vs_level, prefix, asid, vmid)
                                {
                                    hit = true;
                                    hit_ppn = wc[arr][si].next_ppn;
                                    hit_global = wc[arr][si].global;
                                    hit_count += 1;
                                }
                                si += 1;
                            }
                            assert!(
                                hit_count <= 1,
                                "MMU walk cache multi-hit (spec section 0)"
                            );
                            if hit {
                                walkers[wi].vs_global |= hit_global;
                                walkers[wi].vs_table_gpa = hit_ppn.wrapping_shl(12);
                                walkers[wi].vs_level = w.vs_level.saturating_sub(1);
                                walkers[wi].timer = 2;
                            } else if (w.hgatp.wrapping_shr(60) & 0xF) == 0 {
                                walkers[wi].ptbase = w.vs_table_gpa;
                                walkers[wi].level = w.vs_level;
                                issue_read = true;
                            } else {
                                let gpa = w.vs_table_gpa;
                                pure::start_guest(&mut walkers[wi], 1, gpa);
                            }
                        }
                    } else if w.stage == 2 && !w.l2g_done {
                        let set = (w.gpa.wrapping_shr(21) as usize) & (L2Sets - 1);
                        let bank = set % L2Banks;
                        if probes < L2ReqPerCycle && l2_bank_used & (1u64 << bank) == 0 {
                            probes += 1;
                            l2_bank_used |= 1u64 << bank;
                            let vmid = (w.hgatp.wrapping_shr(44) & 0x3FFF) as u16;
                            let mut hit = TLB_ENTRY_EMPTY;
                            let mut hit_way = 0usize;
                            let mut hit_found = false;
                            let mut hit_count = 0usize;
                            let mut wy = 0;
                            while wy < L2Ways {
                                if l2_valid[set][wy] && l2_kind[set][wy] == 2 {
                                    let e = TLBEntry {
                                        valid: true,
                                        vtag: l2_base[set][wy],
                                        ppn: l2_ppn[set][wy],
                                        size: l2_size[set][wy],
                                        asid: l2_asid[set][wy],
                                        vmid: l2_vmid[set][wy],
                                        perm: l2_perm[set][wy],
                                        vs_perm: l2_vs_perm[set][wy],
                                        a: l2_a[set][wy],
                                        d: l2_d[set][wy],
                                        global: l2_global[set][wy],
                                        user: l2_user[set][wy],
                                        pbmt: l2_pbmt[set][wy],
                                        combined: true,
                                        kind: 2,
                                        allow: l2_allow[set][wy],
                                    };
                                    if pure::entry_matches(&e, w.gpa, 0, vmid) {
                                        hit = e;
                                        hit_way = wy;
                                        hit_found = true;
                                        hit_count += 1;
                                    }
                                }
                                wy += 1;
                            }
                            assert!(
                                hit_count <= 1,
                                "MMU L2 guest-stage multi-hit (spec section 0)"
                            );
                            if hit_found
                                && !(hit.pbmt != 0 && !pure::walk_menvcfg_pbmt(&w))
                            {
                                l2_plru[set] = pure::plru_touch(L2Ways, l2_plru[set], hit_way);
                                walkers[wi].g_perm = hit.perm;
                                walkers[wi].g_user = hit.user;
                                walkers[wi].g_global |= hit.global;
                                walkers[wi].g_size = hit.size;
                                walkers[wi].g_pbmt = hit.pbmt;
                                walkers[wi].g_a = hit.a;
                                walkers[wi].g_d = hit.d;
                                walkers[wi].aux_paddr = pure::l1_hit_paddr(&hit, w.gpa);
                                if !pure::guest_leaf_done(&mut walkers[wi], true) {
                                    // Delegated A/D update needs the
                                    // leaf entry: walk for it.
                                    walkers[wi].l2g_done = true;
                                    walkers[wi].timer = 2;
                                }
                            } else {
                                walkers[wi].l2g_done = true;
                            }
                        }
                    } else if !w.wc_done && w.level == 0 {
                        walkers[wi].wc_done = true;
                        issue_read = true;
                    } else if !w.wc_done {
                        if wc_lookups < WalkCacheLookupsPerCycle {
                            wc_lookups += 1;
                            let addr = if w.stage == 2 { w.gpa } else { vaddr };
                            let arr = pure::wc_array(w.stage, w.level);
                            let prefix = pure::wc_prefix(addr, w.level);
                            let (asid, vmid) = match w.stage {
                                0 => {
                                    let root = if w.is_i { w.ireq.satp } else { w.dreq.satp };
                                    ((root.wrapping_shr(44) & 0xFFFF) as u16, 0u16)
                                }
                                _ => (0u16, (w.hgatp.wrapping_shr(44) & 0x3FFF) as u16),
                            };
                            let mut hit_ppn = 0u64;
                            let mut hit = false;
                            let mut hit_global = false;
                            let mut hit_count = 0usize;
                            let mut si = 0;
                            while si < WalkCacheEntriesPerLevel {
                                if pure::wc_matches(
                                    &wc[arr][si],
                                    w.stage,
                                    w.level,
                                    prefix,
                                    asid,
                                    vmid,
                                ) {
                                    hit = true;
                                    hit_ppn = wc[arr][si].next_ppn;
                                    hit_global = wc[arr][si].global;
                                    hit_count += 1;
                                }
                                si += 1;
                            }
                            assert!(
                                hit_count <= 1,
                                "MMU walk cache multi-hit (spec section 0)"
                            );
                            if hit {
                                if w.stage == 2 {
                                    walkers[wi].g_global |= hit_global;
                                } else {
                                    walkers[wi].leaf_global |= hit_global;
                                }
                                walkers[wi].ptbase = hit_ppn.wrapping_shl(12);
                                walkers[wi].level = w.level.saturating_sub(1);
                                walkers[wi].timer = 2;
                            } else {
                                walkers[wi].wc_done = true;
                                issue_read = true;
                            }
                        }
                    } else {
                        issue_read = true;
                    }
                    if issue_read && self.mmu_pl2_req.rdy() {
                        let w = walkers[wi];
                        let addr = match w.stage {
                            2 => w.gpa,
                            _ => vaddr,
                        };
                        let shift = 12u32.wrapping_add((w.level as u32).wrapping_mul(9));
                        // The guest root index is 11 bits
                        // (Sv39x4, section 4.9); each other
                        // level index is 9 bits.
                        let idx_mask = if w.stage == 2 && w.level == 2 {
                            0x7FF
                        } else {
                            0x1FF
                        };
                        let idx = addr.wrapping_shr(shift) & idx_mask;
                        let pte_pa = w.ptbase.wrapping_add(idx.wrapping_mul(8));
                        self.mmu_pl2_req.call(MMUPL2Req {
                            space: 0,
                            paddr: pte_pa,
                            size: 8,
                            id: wi,
                        });
                        walkers[wi].leaf_pte_paddr = pte_pa;
                        walkers[wi].wait_resp = true;
                    }
                }
            } else if !w.active && !fence_block {
                let mut granted = false;
                let mut att = 0;
                while att < 2 && !granted {
                    let side = rr_side.wrapping_add(att) % 2;
                    if side == 0 {
                        let mut qi = 0;
                        while qi < mq_d_cnt && !granted {
                            let qm = mq_d[mq_d_head.wrapping_add(qi) % MissQueueDepth];
                            if !qm.joined && qm.l2_done && !(qm.dreq.tid < NT && eff_tlbi_active[qm.dreq.tid]) {
                                let mut j = qi;
                                while j + 1 < mq_d_cnt {
                                    let a = mq_d_head.wrapping_add(j) % MissQueueDepth;
                                    let b = mq_d_head.wrapping_add(j + 1) % MissQueueDepth;
                                    mq_d[a] = mq_d[b];
                                    j += 1;
                                }
                                mq_d_cnt -= 1;
                                let mut nw = WALK_STATE_EMPTY;
                                nw.active = true;
                                nw.is_i = false;
                                nw.dreq = qm.dreq;
                                nw.gen = qm.gen;
                                nw.tlbi_gen = qm.tlbi_gen;
                                nw.level = 2;
                                nw.timer = 2;
                                nw.two_stage = pure::d_two_stage(&qm.dreq);
                                nw.vsatp = qm.dreq.vsatp;
                                nw.hgatp = qm.dreq.hgatp;
                                nw.lane = qm.lane;
                                pure::grant_root(&mut nw);
                                walkers[wi] = nw;
                                rr_side = 1;
                                granted = true;
                            }
                            qi += 1;
                        }
                    } else if LANES == 1 || !i_walk_active {
                        let mut qi = 0;
                        while qi < mq_i_cnt && !granted {
                            let qm = mq_i[mq_i_head.wrapping_add(qi) % MissQueueDepth];
                            if !qm.joined && qm.l2_done && !(qm.ireq.tid < NT && eff_tlbi_active[qm.ireq.tid]) {
                                let mut j = qi;
                                while j + 1 < mq_i_cnt {
                                    let a = mq_i_head.wrapping_add(j) % MissQueueDepth;
                                    let b = mq_i_head.wrapping_add(j + 1) % MissQueueDepth;
                                    mq_i[a] = mq_i[b];
                                    j += 1;
                                }
                                mq_i_cnt -= 1;
                                let mut nw = WALK_STATE_EMPTY;
                                nw.active = true;
                                nw.is_i = true;
                                nw.ireq = qm.ireq;
                                nw.gen = qm.gen;
                                nw.tlbi_gen = qm.tlbi_gen;
                                nw.level = 2;
                                nw.timer = 2;
                                nw.two_stage = (qm.ireq.v || qm.ireq.force_virt)
                                    && (((qm.ireq.vsatp.wrapping_shr(60) & 0xF) == 8)
                                        || ((qm.ireq.hgatp.wrapping_shr(60) & 0xF) == 8));
                                nw.vsatp = qm.ireq.vsatp;
                                nw.hgatp = qm.ireq.hgatp;
                                nw.lane = qm.lane;
                                pure::grant_root(&mut nw);
                                walkers[wi] = nw;
                                rr_side = 0;
                                i_walk_active = true;
                                granted = true;
                            }
                            qi += 1;
                        }
                    }
                    att += 1;
                }
            }
            wi += 1;
        }

        // 7. Fence acceptance, epoch purge, drain, multi-cycle sweep.
        // Scope is applied as presented to both L1 arrays, the L2
        // TLB, and the walk cache, a chunk each cycle.
        let mut next_fence_gen = self.state_fence_gen;
        let mut next_fence_active = self.state_fence_active;
        let mut next_fence_form = self.state_fence_form;
        let mut next_fence_scope = self.state_fence_scope;
        let mut next_fence_phase = self.state_fence_phase;
        let mut next_fence_idx = self.state_fence_idx;
        // External invalidation acceptance (section 4.14): gate
        // and epoch-kill are effective now, even when the sweep
        // must wait for a fence sweep or an in-flight walk drain.
        {
            let mut t = 0;
            while t < NT {
                if tlbi_notice_now[t] {
                    if tlbi_active[t] {
                        tlbi_notice_pending[t] = true;
                    } else {
                        tlbi_active[t] = true;
                        tlbi_gen[t] = eff_tlbi_gen[t];
                        // Epoch-kill queued work for the thread:
                        // responses, misses, and held requests.
                        // Identity answers continue.
                        let mut kept = 0usize;
                        let mut qi = 0;
                        while qi < d_cnt {
                            let a = d_head.wrapping_add(qi) % RespQueueDepth;
                            if d_resp_ident[a] || d_resp_tid[a] != t {
                                let b = d_head.wrapping_add(kept) % RespQueueDepth;
                                d_resp_q[b] = d_resp_q[a];
                                d_resp_gen[b] = d_resp_gen[a];
                                d_resp_ident[b] = d_resp_ident[a];
                                d_resp_tid[b] = d_resp_tid[a];
                                kept += 1;
                            }
                            qi += 1;
                        }
                        d_cnt = kept;
                        let mut kept = 0usize;
                        let mut qi = 0;
                        while qi < i_cnt {
                            let a = i_head.wrapping_add(qi) % RespQueueDepth;
                            if i_resp_ident[a] || i_resp_tid[a] != t {
                                let b = i_head.wrapping_add(kept) % RespQueueDepth;
                                i_resp_q[b] = i_resp_q[a];
                                i_resp_gen[b] = i_resp_gen[a];
                                i_resp_ident[b] = i_resp_ident[a];
                                i_resp_tid[b] = i_resp_tid[a];
                                kept += 1;
                            }
                            qi += 1;
                        }
                        i_cnt = kept;
                        let mut kept = 0usize;
                        let mut qi = 0;
                        while qi < mq_d_cnt {
                            let a = mq_d_head.wrapping_add(qi) % MissQueueDepth;
                            if mq_d[a].dreq.tid != t {
                                let b = mq_d_head.wrapping_add(kept) % MissQueueDepth;
                                mq_d[b] = mq_d[a];
                                kept += 1;
                            }
                            qi += 1;
                        }
                        mq_d_cnt = kept;
                        let mut kept = 0usize;
                        let mut qi = 0;
                        while qi < mq_i_cnt {
                            let a = mq_i_head.wrapping_add(qi) % MissQueueDepth;
                            if mq_i[a].ireq.tid != t {
                                let b = mq_i_head.wrapping_add(kept) % MissQueueDepth;
                                mq_i[b] = mq_i[a];
                                kept += 1;
                            }
                            qi += 1;
                        }
                        mq_i_cnt = kept;
                        let mut kept = 0usize;
                        let mut qi = 0;
                        while qi < d_hold_cnt {
                            if d_hold_req[qi].tid != t
                                || d_hold_tlbi_gen[qi] >= eff_tlbi_gen[t]
                            {
                                d_hold_req[kept] = d_hold_req[qi];
                                d_hold_gen[kept] = d_hold_gen[qi];
                                d_hold_tlbi_gen[kept] = d_hold_tlbi_gen[qi];
                                d_hold_lane[kept] = d_hold_lane[qi];
                                kept += 1;
                            }
                            qi += 1;
                        }
                        d_hold_cnt = kept;
                        if i_hold_valid
                            && i_hold_req.tid == t
                            && i_hold_tlbi_gen < eff_tlbi_gen[t]
                        {
                            i_hold_valid = false;
                        }
                        // An external invalidation invalidates
                        // each last-page entry (section 4.4).
                        last_d = [LAST_PAGE_EMPTY; DTLBPorts];
                        last_i = LAST_PAGE_EMPTY;
                    }
                }
                t += 1;
            }
            for _ in self.pending_tlbi_notice.drain() {}
        }
        // Start the invalidation sweep when the shared sweep
        // machinery is free: no fence pending or active, and no
        // invalidation sweep already running. The sweep itself
        // drains the thread in-flight walks before visiting
        // structures, so a late fill dies at the sweep.
        let mut tlbi_sweep_run = false;
        if !tlbi_sweep_active
            && !self.pending_fence.valid()
            && !self.state_fence_active
        {
            let mut t = 0;
            while t < NT {
                if tlbi_active[t] {
                    tlbi_sweep_active = true;
                    tlbi_sweep_tid = t;
                    next_fence_phase = 0;
                    next_fence_idx = 0;
                    break;
                }
                t += 1;
            }
        }
        if tlbi_sweep_active && !self.state_fence_active {
            tlbi_sweep_run = true;
        }
        if let Some(f) = self.pending_fence.try_consume() {
            next_fence_gen = eff_gen;
            next_fence_active = true;
            next_fence_form = f.form;
            next_fence_scope = f.scope;
            next_fence_phase = 0;
            next_fence_idx = 0;
            // Epoch-kill queued pre-fence responses and misses.
            // Identity answers continue.
            let mut kept = 0usize;
            let mut qi = 0;
            while qi < d_cnt {
                let a = d_head.wrapping_add(qi) % RespQueueDepth;
                if d_resp_ident[a] || d_resp_gen[a] >= next_fence_gen {
                    let b = d_head.wrapping_add(kept) % RespQueueDepth;
                    d_resp_q[b] = d_resp_q[a];
                    d_resp_gen[b] = d_resp_gen[a];
                    d_resp_ident[b] = d_resp_ident[a];
                    d_resp_tid[b] = d_resp_tid[a];
                    kept += 1;
                }
                qi += 1;
            }
            d_cnt = kept;
            let mut kept = 0usize;
            let mut qi = 0;
            while qi < i_cnt {
                let a = i_head.wrapping_add(qi) % RespQueueDepth;
                if i_resp_ident[a] || i_resp_gen[a] >= next_fence_gen {
                    let b = i_head.wrapping_add(kept) % RespQueueDepth;
                    i_resp_q[b] = i_resp_q[a];
                    i_resp_gen[b] = i_resp_gen[a];
                    i_resp_ident[b] = i_resp_ident[a];
                    i_resp_tid[b] = i_resp_tid[a];
                    kept += 1;
                }
                qi += 1;
            }
            i_cnt = kept;
            let mut kept = 0usize;
            let mut qi = 0;
            while qi < mq_d_cnt {
                let a = mq_d_head.wrapping_add(qi) % MissQueueDepth;
                if mq_d[a].gen >= next_fence_gen {
                    let b = mq_d_head.wrapping_add(kept) % MissQueueDepth;
                    mq_d[b] = mq_d[a];
                    kept += 1;
                }
                qi += 1;
            }
            mq_d_cnt = kept;
            let mut kept = 0usize;
            let mut qi = 0;
            while qi < mq_i_cnt {
                let a = mq_i_head.wrapping_add(qi) % MissQueueDepth;
                if mq_i[a].gen >= next_fence_gen {
                    let b = mq_i_head.wrapping_add(kept) % MissQueueDepth;
                    mq_i[b] = mq_i[a];
                    kept += 1;
                }
                qi += 1;
            }
            mq_i_cnt = kept;
            // A fence invalidates each last-page entry (section 4.4).
            last_d = [LAST_PAGE_EMPTY; DTLBPorts];
            last_i = LAST_PAGE_EMPTY;
            {
                // Held translated work is pre-fence: epoch-kill.
                // Identity holds carry no stale context and stay.
                let mut kept = 0usize;
                let mut qi = 0;
                while qi < d_hold_cnt {
                    let req = d_hold_req[qi];
                    let satp_mode = req.satp.wrapping_shr(60) & 0xF;
                    let forced = pure::d_forced(&req);
                    let vs_active = ((req.vsatp.wrapping_shr(60) & 0xF) == 8)
                        || ((req.hgatp.wrapping_shr(60) & 0xF) == 8);
                    let bare = pure::d_eff_priv(&req) == 3;
                    let identity = (forced && !vs_active) || (!forced && (bare || satp_mode == 0));
                    if identity || d_hold_gen[qi] >= next_fence_gen {
                        d_hold_req[kept] = req;
                        d_hold_gen[kept] = d_hold_gen[qi];
                        d_hold_tlbi_gen[kept] = d_hold_tlbi_gen[qi];
                        d_hold_lane[kept] = d_hold_lane[qi];
                        kept += 1;
                    }
                    qi += 1;
                }
                d_hold_cnt = kept;
            }
            if i_hold_valid && i_hold_gen < next_fence_gen {
                let req = i_hold_req;
                let satp_mode = req.satp.wrapping_shr(60) & 0xF;
                let forced = req.v || req.force_virt;
                let vs_active = ((req.vsatp.wrapping_shr(60) & 0xF) == 8)
                    || ((req.hgatp.wrapping_shr(60) & 0xF) == 8);
                let identity =
                    (forced && !vs_active) || (!forced && (req.cur_priv == 3 || satp_mode == 0));
                if !identity {
                    i_hold_valid = false;
                }
            }
        } else if next_fence_active || tlbi_sweep_run {
            // Shared sweep machinery: a fence sweeps its presented
            // form and scope; an external invalidation sweeps
            // form 3 (each entry, each kind) with no scope.
            let sweep_form = if tlbi_sweep_run && !next_fence_active {
                3
            } else {
                next_fence_form
            };
            let sweep_scope = if tlbi_sweep_run && !next_fence_active {
                MMUFenceScope {
                    addr: None,
                    asid: None,
                    vmid: None,
                }
            } else {
                next_fence_scope
            };
            let mut any_active = false;
            let mut k = 0;
            while k < NumWalkers {
                if walkers[k].active {
                    if tlbi_sweep_run && !next_fence_active {
                        // Drain only the invalidation thread
                        // in-flight walks; other walks continue.
                        let w_tid = if walkers[k].is_i {
                            walkers[k].ireq.tid
                        } else {
                            walkers[k].dreq.tid
                        };
                        if w_tid == tlbi_sweep_tid
                            && walkers[k].tlbi_gen < tlbi_gen[tlbi_sweep_tid]
                        {
                            any_active = true;
                            break;
                        }
                    } else {
                        any_active = true;
                        break;
                    }
                }
                k += 1;
            }
            if !any_active {
                if next_fence_phase == 0 {
                    let mut n = 0;
                    while n < 8 && next_fence_idx < DTLBEntries {
                        let e = dtlb[next_fence_idx];
                        if e.valid {
                            let (lo, hi) = pure::entry_range(&e);
                            if pure::fence_in_scope(
                                sweep_form,
                                &sweep_scope,
                                e.vmid,
                                e.global,
                                e.asid,
                                lo,
                                hi,
                                e.kind,
                            ) {
                                dtlb[next_fence_idx] = TLB_ENTRY_EMPTY;
                            }
                        }
                        next_fence_idx += 1;
                        n += 1;
                    }
                    if next_fence_idx >= DTLBEntries {
                        next_fence_phase = 1;
                        next_fence_idx = 0;
                    }
                } else if next_fence_phase == 1 {
                    let mut n = 0;
                    while n < 8 && next_fence_idx < ITLBEntries {
                        let e = itlb[next_fence_idx];
                        if e.valid {
                            let (lo, hi) = pure::entry_range(&e);
                            if pure::fence_in_scope(
                                sweep_form,
                                &sweep_scope,
                                e.vmid,
                                e.global,
                                e.asid,
                                lo,
                                hi,
                                e.kind,
                            ) {
                                itlb[next_fence_idx] = TLB_ENTRY_EMPTY;
                            }
                        }
                        next_fence_idx += 1;
                        n += 1;
                    }
                    if next_fence_idx >= ITLBEntries {
                        next_fence_phase = 2;
                        next_fence_idx = 0;
                    }
                } else if next_fence_phase == 2 {
                    if next_fence_idx < L2Sets {
                        let s = next_fence_idx;
                        let mut wy = 0;
                        while wy < L2Ways {
                            if l2_valid[s][wy] {
                                let e = TLBEntry {
                                    valid: true,
                                    vtag: l2_base[s][wy],
                                    ppn: l2_ppn[s][wy],
                                    size: l2_size[s][wy],
                                    asid: l2_asid[s][wy],
                                    vmid: l2_vmid[s][wy],
                                    perm: l2_perm[s][wy],
                                    vs_perm: l2_vs_perm[s][wy],
                                    a: l2_a[s][wy],
                                    d: l2_d[s][wy],
                                    global: l2_global[s][wy],
                                    user: l2_user[s][wy],
                                    pbmt: l2_pbmt[s][wy],
                                    combined: l2_kind[s][wy] != 0,
                                    kind: l2_kind[s][wy],
                                    allow: l2_allow[s][wy],
                                };
                                let (lo, hi) = pure::entry_range(&e);
                                if pure::fence_in_scope(
                                    sweep_form,
                                    &sweep_scope,
                                    e.vmid,
                                    e.global,
                                    e.asid,
                                    lo,
                                    hi,
                                    e.kind,
                                ) {
                                    l2_valid[s][wy] = false;
                                }
                            }
                            wy += 1;
                        }
                        next_fence_idx += 1;
                    }
                    if next_fence_idx >= L2Sets {
                        next_fence_phase = 3;
                        next_fence_idx = 0;
                    }
                } else if next_fence_phase == 3 {
                    // Walk cache sweep: each stage/level array in
                    // turn. A virtual-memory fence kills first-stage
                    // pointers, a virtualized fence kills
                    // virtual-supervisor pointers, a guest fence
                    // kills guest pointers. The covered range names
                    // the address scope test (section 4.7).
                    let mut n = 0;
                    while n < 8 && next_fence_idx < 6 * WalkCacheEntriesPerLevel {
                        let arr = next_fence_idx / WalkCacheEntriesPerLevel;
                        let slot = next_fence_idx % WalkCacheEntriesPerLevel;
                        let e = wc[arr][slot];
                        if e.valid {
                            let form_stage = match sweep_form {
                                1 => 1u8,
                                2 => 2u8,
                                3 => e.stage,
                                _ => 0u8,
                            };
                            let mut in_scope = e.stage == form_stage;
                            if in_scope {
                                if let Some(addr) = sweep_scope.addr {
                                    let shift =
                                        12u32.wrapping_add((e.level as u32).wrapping_mul(9));
                                    let lo = e.prefix.wrapping_shl(shift);
                                    let hi =
                                        lo.wrapping_add(1u64.wrapping_shl(shift)).wrapping_sub(1);
                                    if !(lo <= addr && addr <= hi) {
                                        in_scope = false;
                                    }
                                }
                            }
                            if in_scope {
                                if let Some(fa) = sweep_scope.asid {
                                    // A global pointer dies to an
                                    // all-identity fence only
                                    // (section 4.13).
                                    if e.stage == 2 || e.global || e.asid != fa {
                                        in_scope = false;
                                    }
                                }
                            }
                            if in_scope {
                                if let Some(fv) = sweep_scope.vmid {
                                    if e.stage == 0
                                        || (e.stage == 2 && e.global)
                                        || e.vmid != fv
                                    {
                                        in_scope = false;
                                    }
                                }
                            }
                            if in_scope {
                                wc[arr][slot] = WALK_CACHE_ENTRY_EMPTY;
                            }
                        }
                        next_fence_idx += 1;
                        n += 1;
                    }
                    if next_fence_idx >= 6 * WalkCacheEntriesPerLevel {
                        next_fence_phase = 0;
                        next_fence_idx = 0;
                        if tlbi_sweep_run && !next_fence_active {
                            let t = tlbi_sweep_tid;
                            tlbi_sweep_active = false;
                            tlbi_active[t] = false;
                            tlbi_done_pending[t] = true;
                            if tlbi_notice_pending[t] {
                                // Queued notice starts the next
                                // invalidation at once; held work
                                // stamped below the new generation
                                // epoch-kills at intake.
                                tlbi_notice_pending[t] = false;
                                tlbi_active[t] = true;
                                tlbi_gen[t] = tlbi_gen[t].wrapping_add(1);
                                last_d = [LAST_PAGE_EMPTY; DTLBPorts];
                                last_i = LAST_PAGE_EMPTY;
                            }
                        } else {
                            next_fence_active = false;
                        }
                    }
                }
            }
        }

        // Sweep-done reports to the TLBI controller. A report
        // holds until the caller accepts it.
        {
            let mut t = 0;
            while t < NT {
                if tlbi_done_pending[t] && self.mmu_tlbi_sweep_done.rdy() {
                    self.mmu_tlbi_sweep_done.call(t);
                    tlbi_done_pending[t] = false;
                }
                t += 1;
            }
        }

        self.next_step.set(MMUStepDelta {
            dtlb,
            dtlb_plru,
            itlb,
            itlb_plru,
            last_d,
            last_i,
            wc,
            wc_victim,
            l2_valid,
            l2_base,
            l2_size,
            l2_ppn,
            l2_perm,
            l2_vs_perm,
            l2_user,
            l2_pbmt,
            l2_asid,
            l2_vmid,
            l2_global,
            l2_a,
            l2_d,
            l2_kind,
            l2_allow,
            l2_plru,
            walkers,
            mq_d,
            mq_d_head,
            mq_d_cnt,
            mq_i,
            mq_i_head,
            mq_i_cnt,
            rr_side,
            d_resp_q,
            d_resp_gen,
            d_resp_ident,
            d_resp_tid,
            d_head,
            d_cnt,
            i_resp_q,
            i_resp_gen,
            i_resp_ident,
            i_resp_tid,
            i_head,
            i_cnt,
            fence_gen: next_fence_gen,
            fence_active: next_fence_active,
            fence_form: next_fence_form,
            fence_scope: next_fence_scope,
            fence_phase: next_fence_phase,
            fence_idx: next_fence_idx,
            d_hold_req,
            d_hold_gen,
            d_hold_tlbi_gen,
            d_hold_lane,
            d_hold_cnt,
            i_hold_valid,
            i_hold_req,
            i_hold_gen,
            i_hold_tlbi_gen,
            pl2_hold,
            pl2_hold_cnt,
            ad_hold,
            ad_hold_cnt,
            tlbi_gen,
            tlbi_active,
            tlbi_notice_pending,
            tlbi_sweep_active,
            tlbi_sweep_tid,
            tlbi_done_pending,
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        if let Some(d) = self.next_step.try_consume() {
            self.state_dtlb = d.dtlb;
            self.state_dtlb_plru = d.dtlb_plru;
            self.state_itlb = d.itlb;
            self.state_itlb_plru = d.itlb_plru;
            self.state_last_d = d.last_d;
            self.state_last_i = d.last_i;
            self.state_wc = d.wc;
            self.state_wc_victim = d.wc_victim;
            self.state_l2_valid = d.l2_valid;
            self.state_l2_base = d.l2_base;
            self.state_l2_size = d.l2_size;
            self.state_l2_ppn = d.l2_ppn;
            self.state_l2_perm = d.l2_perm;
            self.state_l2_vs_perm = d.l2_vs_perm;
            self.state_l2_user = d.l2_user;
            self.state_l2_pbmt = d.l2_pbmt;
            self.state_l2_asid = d.l2_asid;
            self.state_l2_vmid = d.l2_vmid;
            self.state_l2_global = d.l2_global;
            self.state_l2_a = d.l2_a;
            self.state_l2_d = d.l2_d;
            self.state_l2_kind = d.l2_kind;
            self.state_l2_allow = d.l2_allow;
            self.state_l2_plru = d.l2_plru;
            self.state_walkers = d.walkers;
            self.state_missq_d = d.mq_d;
            self.state_missq_d_head = d.mq_d_head;
            self.state_missq_d_count = d.mq_d_cnt;
            self.state_missq_i = d.mq_i;
            self.state_missq_i_head = d.mq_i_head;
            self.state_missq_i_count = d.mq_i_cnt;
            self.state_rr_side = d.rr_side;
            self.state_d_resp = d.d_resp_q;
            self.state_d_resp_gen = d.d_resp_gen;
            self.state_d_resp_ident = d.d_resp_ident;
            self.state_d_resp_tid = d.d_resp_tid;
            self.state_d_resp_head = d.d_head;
            self.state_d_resp_count = d.d_cnt;
            self.state_i_resp = d.i_resp_q;
            self.state_i_resp_gen = d.i_resp_gen;
            self.state_i_resp_ident = d.i_resp_ident;
            self.state_i_resp_tid = d.i_resp_tid;
            self.state_i_resp_head = d.i_head;
            self.state_i_resp_count = d.i_cnt;
            self.state_fence_gen = d.fence_gen;
            self.state_fence_active = d.fence_active;
            self.state_fence_form = d.fence_form;
            self.state_fence_scope = d.fence_scope;
            self.state_fence_phase = d.fence_phase;
            self.state_fence_idx = d.fence_idx;
            self.state_d_hold_req = d.d_hold_req;
            self.state_d_hold_gen = d.d_hold_gen;
            self.state_d_hold_tlbi_gen = d.d_hold_tlbi_gen;
            self.state_d_hold_lane = d.d_hold_lane;
            self.state_d_hold_count = d.d_hold_cnt;
            self.state_i_hold_valid = d.i_hold_valid;
            self.state_i_hold_req = d.i_hold_req;
            self.state_i_hold_gen = d.i_hold_gen;
            self.state_i_hold_tlbi_gen = d.i_hold_tlbi_gen;
            self.state_pl2_hold = d.pl2_hold;
            self.state_pl2_hold_count = d.pl2_hold_cnt;
            self.state_ad_hold = d.ad_hold;
            self.state_ad_hold_count = d.ad_hold_cnt;
            self.state_tlbi_gen = d.tlbi_gen;
            self.state_tlbi_active = d.tlbi_active;
            self.state_tlbi_notice_pending = d.tlbi_notice_pending;
            self.state_tlbi_sweep_active = d.tlbi_sweep_active;
            self.state_tlbi_sweep_tid = d.tlbi_sweep_tid;
            self.state_tlbi_done_pending = d.tlbi_done_pending;
        }
        if let Some(sent) = self.next_d_pop.try_consume() {
            let sent = sent.min(self.state_d_resp_count);
            self.state_d_resp_head = self.state_d_resp_head.wrapping_add(sent) % RespQueueDepth;
            self.state_d_resp_count = self.state_d_resp_count.wrapping_sub(sent);
        }
        if let Some(pops) = self.next_i_pop.try_consume() {
            let pops = pops.min(self.state_i_resp_count);
            self.state_i_resp_head =
                self.state_i_resp_head.wrapping_add(pops) % RespQueueDepth;
            self.state_i_resp_count = self.state_i_resp_count.wrapping_sub(pops);
        }
    }
}
