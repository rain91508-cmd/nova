//! MMUCL: in-core multilevel TLB/MMU (ADR-0057 / `MMU_Block_Spec.md`),
//! converted from `mmu_cl.py`.
//!
//! Architecture & invariants:
//! - Unified MMU owning D-side (`translate_req` / `translate_result`) and
//!   I-side (`itlb_req` / `itlb_resp`) over true-LRU DTLB & ITLB (native
//!   4K/2M/1G pages, D15 fill-time overlap eviction), walk cache (`MMUTC`),
//!   and 8-way PLRU shared L2 TLB (2M cap, D18; single-stage / combined /
//!   G-stage rows).
//! - Identity fast path (Bare / M-mode with D-side MPRV regime, F5 fetch
//!   exclusion), hit-time permission & Q3-A A/D checks.
//! - Multi-walker Sv39 + two-stage (VS+G) walker pool with work-conserving
//!   RR I/D miss queues, Svadu leaf-only A/D CAS (`mmu_pl2_ad_write` /
//!   `mmu_pl2_ad_resp`), Q25(a) access-fault attribution, and drain-then-sweep
//!   `mmu_fence` (`sfence.vma` / `hfence.vvma` / `hfence.gvma`).

use crate::cl::types::{
    ITLBReq, ITLBResp, MMUADResp, MMUADWrite, MMUFence, MMUFenceScope, MMUPL2Req, MMUPL2Resp,
    TranslateReq, TranslateResult, ITLB_FAULT_INSTR_PAGE_FAULT, ITLB_FAULT_NONE, ITLB_REQ_EMPTY,
    ITLB_RESP_EMPTY, MMU_CMD_ATOM_W, MMU_CMD_LD, MMU_CMD_ST, MMU_FENCE_SFENCE_VMA,
    TRANSLATE_REQ_EMPTY, TRANSLATE_RESULT_EMPTY,
};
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
const PTE_RSVD: u64 = 0x07C0_0000_0000_0000;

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
    pub a: bool,
    pub d: bool,
    pub global: bool,
    pub user: bool,
    pub pbmt: u8,
    pub combined: bool,
}

pub const TLB_ENTRY_EMPTY: TLBEntry = TLBEntry {
    valid: false,
    vtag: 0,
    ppn: 0,
    size: PAGE_4K,
    asid: 0,
    vmid: 0,
    perm: 0,
    a: false,
    d: false,
    global: false,
    user: false,
    pbmt: 0,
    combined: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MMUTCEntry {
    pub valid: bool,
    pub stage: u8,
    pub level: u8,
    pub prefix: u64,
    pub next_ppn: u64,
    pub asid: u16,
    pub vmid: u16,
    pub global: bool,
}

pub const MMUTC_ENTRY_EMPTY: MMUTCEntry = MMUTCEntry {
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
    pub ad_retries: u8,
    pub gen: u64,
    pub two_stage: bool,
    pub vsatp: u64,
    pub hgatp: u64,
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
    ad_retries: 0,
    gen: 0,
    two_stage: false,
    vsatp: 0,
    hgatp: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct QueuedMiss {
    pub is_i: bool,
    pub dreq: TranslateReq,
    pub ireq: ITLBReq,
    pub gen: u64,
}

pub const QUEUED_MISS_EMPTY: QueuedMiss = QueuedMiss {
    is_i: false,
    dreq: TRANSLATE_REQ_EMPTY,
    ireq: ITLB_REQ_EMPTY,
    gen: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct MMUStepDelta<
    const DTLB_SZ: usize,
    const ITLB_SZ: usize,
    const MMUTC_SZ: usize,
    const L2_SETS: usize,
    const L2_WAYS: usize,
    const NUM_WALKERS: usize,
    const MISSQ_SZ: usize,
    const RESP_Q_SZ: usize,
> {
    dtlb: [TLBEntry; DTLB_SZ],
    dtlb_rec: [u64; DTLB_SZ],
    dtlb_clk: u64,
    itlb: [TLBEntry; ITLB_SZ],
    itlb_rec: [u64; ITLB_SZ],
    itlb_clk: u64,
    mmutc: [MMUTCEntry; MMUTC_SZ],
    mmutc_rec: [u64; MMUTC_SZ],
    mmutc_clk: u64,
    l2_valid: [[bool; L2_WAYS]; L2_SETS],
    l2_base: [[u64; L2_WAYS]; L2_SETS],
    l2_size: [[u8; L2_WAYS]; L2_SETS],
    l2_ppn: [[u64; L2_WAYS]; L2_SETS],
    l2_perm: [[u8; L2_WAYS]; L2_SETS],
    l2_user: [[bool; L2_WAYS]; L2_SETS],
    l2_pbmt: [[u8; L2_WAYS]; L2_SETS],
    l2_asid: [[u16; L2_WAYS]; L2_SETS],
    l2_vmid: [[u16; L2_WAYS]; L2_SETS],
    l2_global: [[bool; L2_WAYS]; L2_SETS],
    l2_a: [[bool; L2_WAYS]; L2_SETS],
    l2_d: [[bool; L2_WAYS]; L2_SETS],
    l2_kind: [[u8; L2_WAYS]; L2_SETS],
    walkers: [WalkState; NUM_WALKERS],
    mq_d: [QueuedMiss; MISSQ_SZ],
    mq_d_head: usize,
    mq_d_cnt: usize,
    mq_i: [QueuedMiss; MISSQ_SZ],
    mq_i_head: usize,
    mq_i_cnt: usize,
    rr_side: usize,
    d_resp_q: [TranslateResult; RESP_Q_SZ],
    d_head: usize,
    d_cnt: usize,
    i_resp_q: [ITLBResp; RESP_Q_SZ],
    i_head: usize,
    i_cnt: usize,
    fence_gen: u64,
    fence_active: bool,
    fence_form: u8,
    fence_scope: MMUFenceScope,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{
        TLBEntry, PAGE_1G, PAGE_2M, PAGE_4K, PTE_A, PTE_D, PTE_G, PTE_N, PTE_PBMT, PTE_R, PTE_RSVD,
        PTE_U, PTE_V, PTE_W, PTE_X, WALK_FAULT, WALK_LEAF, WALK_TABLE,
    };
    use crate::cl::types::{
        FaultInfo, ITLBReq, ITLBResp, MMUFenceScope, TranslateReq, TranslateResult, FAULT_NONE,
        ITLB_FAULT_INSTR_PAGE_FAULT, ITLB_FAULT_NONE, ITLB_PERM_FULL, ITLB_PERM_R, ITLB_PERM_W,
        ITLB_PERM_X, MEM_TYPE_CACHEABLE, MMU_CMD_ATOM_W, MMU_CMD_CBO_M, MMU_CMD_ST,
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

    pub fn ad_hit_ok(a: bool, d: bool, is_store: bool) -> bool {
        a && (d || !is_store)
    }

    pub fn classify_pbmt(pbmt: u8) -> u8 {
        if pbmt <= 2 {
            pbmt
        } else {
            MEM_TYPE_CACHEABLE
        }
    }

    pub fn d_eff_priv(req: &TranslateReq) -> u8 {
        if req.cur_priv == 3 && req.mprv && req.mpp != 3 {
            req.mpp
        } else {
            req.cur_priv
        }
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

    pub fn is_sv39_canonical(vaddr: u64) -> bool {
        let sign_ext = (((vaddr as i64) << 25) >> 25) as u64;
        sign_ext == vaddr
    }

    pub fn pma_allows(pa: u64, size: u64, is_fetch: bool, is_store: bool) -> bool {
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
        if !is_fetch && !is_store && pa >= 0x1000 && end <= 0x2000 {
            return true;
        }
        false
    }

    pub fn d_perm_ok(perm: u8, user: bool, eff_priv: u8, sum: bool, mxr: bool, cmd: u8) -> bool {
        if user {
            if eff_priv == 1 && !sum {
                return false;
            }
        } else if eff_priv == 0 {
            return false;
        }
        if cmd == MMU_CMD_CBO_M {
            (perm & (ITLB_PERM_R | ITLB_PERM_W)) != 0 || (mxr && (perm & ITLB_PERM_X) != 0)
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

    pub fn lru_victim<const N: usize>(entries: &[TLBEntry; N], rec: &[u64; N]) -> usize {
        let mut i = 0;
        while i < N {
            if !entries[i].valid {
                return i;
            }
            i += 1;
        }
        let mut best = 0usize;
        let mut j = 1;
        while j < N {
            if rec[j] < rec[best] {
                best = j;
            }
            j += 1;
        }
        best
    }

    pub fn sv39_parse_pte(
        pte: u64,
        level: u8,
        vaddr: u64,
        is_dside: bool,
        sum_: bool,
        cur_priv: u8,
    ) -> (u8, u64, u8, bool, u8, u8, bool) {
        let ptshift = (level as u32).wrapping_mul(9);
        let ppn = pte.wrapping_shr(10) & 0x0FFF_FFFF_FFFF;

        if (pte & (PTE_RSVD | PTE_N | PTE_PBMT)) != 0 {
            return (WALK_FAULT, 0, 0, false, PAGE_4K, 0, false);
        }
        let rwx = pte & (PTE_R | PTE_W | PTE_X);
        if (pte & PTE_V) != 0 && rwx == 0 {
            if (pte & (PTE_D | PTE_A | PTE_U)) != 0 || level == 0 {
                return (WALK_FAULT, 0, 0, false, PAGE_4K, 0, false);
            }
            return (WALK_TABLE, ppn.wrapping_shl(12), 0, false, PAGE_4K, 0, false);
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
        let pbmt = (pte.wrapping_shr(59) & 0x3) as u8;
        (WALK_LEAF, paddr, perm, global, size, pbmt, user)
    }

    pub fn fence_in_scope(
        form: u8,
        scope: &MMUFenceScope,
        vmid: u16,
        global: bool,
        asid: u16,
        lo: u64,
        hi: u64,
        combined: bool,
    ) -> bool {
        if form == MMU_FENCE_SFENCE_VMA {
            if combined {
                return false;
            }
        } else if !combined {
            return false;
        }
        if let Some(addr) = scope.addr {
            if !(lo <= addr && addr <= hi) {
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
    const DTLB_SZ: usize = 64,
    const ITLB_SZ: usize = 16,
    const MMUTC_SZ: usize = 64,
    const L2_SETS: usize = 256,
    const L2_WAYS: usize = 8,
    const NUM_WALKERS: usize = 4,
    const MISSQ_SZ: usize = 8,
    const RESP_Q_SZ: usize = 16,
> {
    #[state(default = [TLB_ENTRY_EMPTY; DTLB_SZ])]
    pub state_dtlb: [TLBEntry; DTLB_SZ],
    #[state(default = [0; DTLB_SZ])]
    pub state_dtlb_recency: [u64; DTLB_SZ],
    #[state(default = 0)]
    pub state_dtlb_clock: u64,

    #[state(default = [TLB_ENTRY_EMPTY; ITLB_SZ])]
    pub state_itlb: [TLBEntry; ITLB_SZ],
    #[state(default = [0; ITLB_SZ])]
    pub state_itlb_recency: [u64; ITLB_SZ],
    #[state(default = 0)]
    pub state_itlb_clock: u64,

    #[state(default = [MMUTC_ENTRY_EMPTY; MMUTC_SZ])]
    pub state_mmutc: [MMUTCEntry; MMUTC_SZ],
    #[state(default = [0; MMUTC_SZ])]
    pub state_mmutc_recency: [u64; MMUTC_SZ],
    #[state(default = 0)]
    pub state_mmutc_clock: u64,

    #[state(default = [[false; L2_WAYS]; L2_SETS])]
    pub state_l2_valid: [[bool; L2_WAYS]; L2_SETS],
    #[state(default = [[0; L2_WAYS]; L2_SETS])]
    pub state_l2_base: [[u64; L2_WAYS]; L2_SETS],
    #[state(default = [[PAGE_4K; L2_WAYS]; L2_SETS])]
    pub state_l2_size: [[u8; L2_WAYS]; L2_SETS],
    #[state(default = [[0; L2_WAYS]; L2_SETS])]
    pub state_l2_ppn: [[u64; L2_WAYS]; L2_SETS],
    #[state(default = [[0; L2_WAYS]; L2_SETS])]
    pub state_l2_perm: [[u8; L2_WAYS]; L2_SETS],
    #[state(default = [[false; L2_WAYS]; L2_SETS])]
    pub state_l2_user: [[bool; L2_WAYS]; L2_SETS],
    #[state(default = [[0; L2_WAYS]; L2_SETS])]
    pub state_l2_pbmt: [[u8; L2_WAYS]; L2_SETS],
    #[state(default = [[0; L2_WAYS]; L2_SETS])]
    pub state_l2_asid: [[u16; L2_WAYS]; L2_SETS],
    #[state(default = [[0; L2_WAYS]; L2_SETS])]
    pub state_l2_vmid: [[u16; L2_WAYS]; L2_SETS],
    #[state(default = [[false; L2_WAYS]; L2_SETS])]
    pub state_l2_global: [[bool; L2_WAYS]; L2_SETS],
    #[state(default = [[false; L2_WAYS]; L2_SETS])]
    pub state_l2_a: [[bool; L2_WAYS]; L2_SETS],
    #[state(default = [[false; L2_WAYS]; L2_SETS])]
    pub state_l2_d: [[bool; L2_WAYS]; L2_SETS],
    #[state(default = [[0; L2_WAYS]; L2_SETS])]
    pub state_l2_kind: [[u8; L2_WAYS]; L2_SETS],

    #[state(default = [WALK_STATE_EMPTY; NUM_WALKERS])]
    pub state_walkers: [WalkState; NUM_WALKERS],
    #[state(default = [QUEUED_MISS_EMPTY; MISSQ_SZ])]
    pub state_missq_d: [QueuedMiss; MISSQ_SZ],
    #[state(default = 0)]
    pub state_missq_d_head: usize,
    #[state(default = 0)]
    pub state_missq_d_count: usize,
    #[state(default = [QUEUED_MISS_EMPTY; MISSQ_SZ])]
    pub state_missq_i: [QueuedMiss; MISSQ_SZ],
    #[state(default = 0)]
    pub state_missq_i_head: usize,
    #[state(default = 0)]
    pub state_missq_i_count: usize,
    #[state(default = 0)]
    pub state_rr_side: usize,

    #[state(default = [TRANSLATE_RESULT_EMPTY; RESP_Q_SZ])]
    pub state_d_resp: [TranslateResult; RESP_Q_SZ],
    #[state(default = 0)]
    pub state_d_resp_head: usize,
    #[state(default = 0)]
    pub state_d_resp_count: usize,

    #[state(default = [ITLB_RESP_EMPTY; RESP_Q_SZ])]
    pub state_i_resp: [ITLBResp; RESP_Q_SZ],
    #[state(default = 0)]
    pub state_i_resp_head: usize,
    #[state(default = 0)]
    pub state_i_resp_count: usize,

    #[state(default = 0)]
    pub state_fence_gen: u64,
    #[state(default = false)]
    pub pma_check_en: bool,
    #[state(default = false)]
    pub state_fence_active: bool,
    #[state(default = MMU_FENCE_SFENCE_VMA)]
    pub state_fence_form: u8,
    #[state(default = MMUFenceScope { addr: None, asid: None, vmid: None })]
    pub state_fence_scope: MMUFenceScope,

    #[pending(vis = bypass)]
    pending_dreq: Pending<(TranslateReq, u64)>,
    #[pending(vis = bypass)]
    pending_ireq: Pending<(ITLBReq, u64)>,
    #[pending(vis = bypass)]
    pending_fence: Pending<MMUFence>,
    #[pending(vis = bypass)]
    pending_pl2_resps: PendingBatch<MMUPL2Resp, NUM_WALKERS>,
    #[pending(vis = bypass)]
    pending_ad_resps: PendingBatch<MMUADResp, NUM_WALKERS>,

    #[pending]
    next_d_pop: Pending<bool>,
    #[pending]
    next_i_pop: Pending<bool>,
    #[pending]
    next_step: Pending<
        MMUStepDelta<
            DTLB_SZ,
            ITLB_SZ,
            MMUTC_SZ,
            L2_SETS,
            L2_WAYS,
            NUM_WALKERS,
            MISSQ_SZ,
            RESP_Q_SZ,
        >,
    >,

    #[caller]
    pub translate_result: Caller<TranslateResult, ()>,
    #[caller]
    pub itlb_resp: Caller<ITLBResp, ()>,
    #[caller]
    pub mmu_pl2_req: Caller<MMUPL2Req, ()>,
    #[caller]
    pub mmu_pl2_ad_write: Caller<MMUADWrite, ()>,
}

impl<
        const DTLB_SZ: usize,
        const ITLB_SZ: usize,
        const MMUTC_SZ: usize,
        const L2_SETS: usize,
        const L2_WAYS: usize,
        const NUM_WALKERS: usize,
        const MISSQ_SZ: usize,
        const RESP_Q_SZ: usize,
    >
    MMUCL<
        DTLB_SZ,
        ITLB_SZ,
        MMUTC_SZ,
        L2_SETS,
        L2_WAYS,
        NUM_WALKERS,
        MISSQ_SZ,
        RESP_Q_SZ,
    >
{
    pub fn construct() -> Self {
        assert!(L2_SETS.is_power_of_two() && (L2_WAYS == 2 || L2_WAYS == 4 || L2_WAYS == 8));
        assert!(NUM_WALKERS >= 1 && MISSQ_SZ >= 1 && RESP_Q_SZ >= 4);
        Self::cl_new()
    }
}

#[cl_impl]
impl<
        const DTLB_SZ: usize,
        const ITLB_SZ: usize,
        const MMUTC_SZ: usize,
        const L2_SETS: usize,
        const L2_WAYS: usize,
        const NUM_WALKERS: usize,
        const MISSQ_SZ: usize,
        const RESP_Q_SZ: usize,
    >
    MMUCL<
        DTLB_SZ,
        ITLB_SZ,
        MMUTC_SZ,
        L2_SETS,
        L2_WAYS,
        NUM_WALKERS,
        MISSQ_SZ,
        RESP_Q_SZ,
    >
{
    #[callee(rdy = !self.pending_dreq.valid(), vis = bypass)]
    pub fn translate_req(&mut self, req: TranslateReq) {
        self.pending_dreq.set((req, self.state_fence_gen));
    }

    #[callee(rdy = !self.pending_ireq.valid(), vis = bypass)]
    pub fn itlb_req(&mut self, req: ITLBReq) {
        self.pending_ireq.set((req, self.state_fence_gen));
    }

    #[callee(rdy = !self.pending_fence.valid() && !self.state_fence_active, vis = bypass)]
    pub fn mmu_fence(&mut self, fence: MMUFence) {
        self.pending_fence.set(fence);
    }

    #[callee(vis = bypass)]
    pub fn mmu_pl2_resp(&mut self, resp: MMUPL2Resp) {
        self.pending_pl2_resps.push(resp);
    }

    #[callee(vis = bypass)]
    pub fn mmu_pl2_ad_resp(&mut self, resp: MMUADResp) {
        self.pending_ad_resps.push(resp);
    }

    /// Separate response-delivery block (matches mmu_cl.py up_send):
    /// decouples response delivery from request intake so MMU <-> LSQ/ICache
    /// form no combinational loop.
    #[once]
    pub fn up_send(&mut self) {
        if self.state_d_resp_count > 0 && self.translate_result.rdy() {
            self.translate_result
                .call(self.state_d_resp[self.state_d_resp_head]);
            self.next_d_pop.set(true);
        }
        if self.state_i_resp_count > 0 && self.itlb_resp.rdy() {
            self.itlb_resp
                .call(self.state_i_resp[self.state_i_resp_head]);
            self.next_i_pop.set(true);
        }
    }

    #[once]
    pub fn up_mmu(&mut self) {
        let d_head = self.state_d_resp_head;
        let mut d_cnt = self.state_d_resp_count;
        let i_head = self.state_i_resp_head;
        let mut i_cnt = self.state_i_resp_count;

        let mut dtlb = self.state_dtlb;
        let mut dtlb_rec = self.state_dtlb_recency;
        let mut dtlb_clk = self.state_dtlb_clock;
        let mut itlb = self.state_itlb;
        let mut itlb_rec = self.state_itlb_recency;
        let mut itlb_clk = self.state_itlb_clock;
        let mut mmutc = self.state_mmutc;
        let mut mmutc_rec = self.state_mmutc_recency;
        let mut mmutc_clk = self.state_mmutc_clock;
        let mut l2_valid = self.state_l2_valid;
        let mut l2_base = self.state_l2_base;
        let mut l2_size = self.state_l2_size;
        let mut l2_ppn = self.state_l2_ppn;
        let mut l2_perm = self.state_l2_perm;
        let mut l2_user = self.state_l2_user;
        let mut l2_pbmt = self.state_l2_pbmt;
        let mut l2_asid = self.state_l2_asid;
        let mut l2_vmid = self.state_l2_vmid;
        let mut l2_global = self.state_l2_global;
        let mut l2_a = self.state_l2_a;
        let mut l2_d = self.state_l2_d;
        let mut l2_kind = self.state_l2_kind;
        let mut walkers = self.state_walkers;
        let mut mq_d = self.state_missq_d;
        let mut mq_d_head = self.state_missq_d_head;
        let mut mq_d_cnt = self.state_missq_d_count;
        let mut mq_i = self.state_missq_i;
        let mut mq_i_head = self.state_missq_i_head;
        let mut mq_i_cnt = self.state_missq_i_count;
        let mut rr_side = self.state_rr_side;

        let mut d_resp_q = self.state_d_resp;
        let mut d_resp_tail = d_head.wrapping_add(d_cnt) % RESP_Q_SZ;
        let mut i_resp_q = self.state_i_resp;
        let mut i_resp_tail = i_head.wrapping_add(i_cnt) % RESP_Q_SZ;

        // 1. D-side request processing.
        if let Some((req, gen)) = self.pending_dreq.try_consume() {
            let satp_mode = req.satp.wrapping_shr(60) & 0xF;
            let forced = req.v || req.force_virt;
            let vs_active = ((req.vsatp.wrapping_shr(60) & 0xF) == 8)
                || ((req.hgatp.wrapping_shr(60) & 0xF) == 8);
            let two_stage = forced && vs_active;
            let asid =
                (if two_stage { req.vsatp } else { req.satp }.wrapping_shr(44) & 0xFFFF) as u16;
            let vmid = (req.hgatp.wrapping_shr(44) & 0x3FFF) as u16;
            let eff_priv = pure::d_eff_priv(&req);
            let bare = eff_priv == 3 && req.cur_priv == 3;
            let pcode = if two_stage {
                pure::guest_fault_code(false, req.cmd)
            } else {
                pure::page_fault_code(false, req.cmd)
            };

            if (forced && !two_stage) || (!forced && (bare || satp_mode != 8)) {
                if d_cnt < RESP_Q_SZ {
                    let is_st = req.cmd == MMU_CMD_ST || req.cmd == MMU_CMD_ATOM_W;
                    if self.pma_check_en && !pure::pma_allows(req.vaddr, req.size as u64, false, is_st) {
                        let acode = pure::access_fault_code(false, req.cmd);
                        d_resp_q[d_resp_tail] = pure::d_fault(&req, acode, 0, 0);
                    } else {
                        d_resp_q[d_resp_tail] = pure::d_identity(&req);
                    }
                    d_resp_tail = d_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                    d_cnt = d_cnt.wrapping_add(1);
                }
            } else if !two_stage && !pure::is_sv39_canonical(req.vaddr) {
                if d_cnt < RESP_Q_SZ {
                    d_resp_q[d_resp_tail] = pure::d_fault(&req, pcode, 0, 0);
                    d_resp_tail = d_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                    d_cnt = d_cnt.wrapping_add(1);
                }
            } else {
                let vpn = req.vaddr.wrapping_shr(12);
                let mut hit: Option<usize> = None;
                let mut k = 0;
                while k < DTLB_SZ {
                    let e = dtlb[k];
                    if e.valid
                        && (e.global || e.asid == asid)
                        && (!pure::is_combined(e.combined, e.vmid) || e.vmid == vmid)
                    {
                        let sh = pure::size_shift(e.size).wrapping_sub(12);
                        let mask = if sh > 0 {
                            !((1u64.wrapping_shl(sh)).wrapping_sub(1))
                        } else {
                            !0u64
                        };
                        if (vpn & mask) == (e.vtag & mask) {
                            hit = Some(k);
                            break;
                        }
                    }
                    k += 1;
                }
                let is_store = req.cmd == MMU_CMD_ST || req.cmd == MMU_CMD_ATOM_W;
                let mut need_walk = hit.is_none();
                if let Some(h) = hit {
                    let e = dtlb[h];
                    let perm_ok = pure::d_perm_ok(e.perm, e.user, eff_priv, req.sum, req.mxr, req.cmd);
                    if !perm_ok {
                        if d_cnt < RESP_Q_SZ {
                            d_resp_q[d_resp_tail] = pure::d_fault(&req, pcode, 0, 0);
                            d_resp_tail = d_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                            d_cnt = d_cnt.wrapping_add(1);
                        }
                    } else if !pure::ad_hit_ok(e.a, e.d, is_store) {
                        need_walk = true;
                    } else {
                        let pa = pure::l1_hit_paddr(&e, req.vaddr);
                        if self.pma_check_en && !pure::pma_allows(pa, req.size as u64, false, is_store) {
                            if d_cnt < RESP_Q_SZ {
                                let acode = pure::access_fault_code(false, req.cmd);
                                d_resp_q[d_resp_tail] = pure::d_fault(&req, acode, 0, 0);
                                d_resp_tail = d_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                                d_cnt = d_cnt.wrapping_add(1);
                            }
                        } else {
                            let mut r = TRANSLATE_RESULT_EMPTY;
                            r.tag = req.tag;
                            r.paddr = pa;
                            r.l1_hit = true;
                            r.memory_type = pure::classify_pbmt(e.pbmt);
                            r.epoch = req.epoch;
                            r.tlb_hint = req.tlb_hint;
                            if d_cnt < RESP_Q_SZ {
                                d_resp_q[d_resp_tail] = r;
                                d_resp_tail = d_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                                d_cnt = d_cnt.wrapping_add(1);
                            }
                        }
                        dtlb_clk = dtlb_clk.wrapping_add(1);
                        dtlb_rec[h] = dtlb_clk;
                    }
                }
                if need_walk && mq_d_cnt < MISSQ_SZ {
                    let tail = mq_d_head.wrapping_add(mq_d_cnt) % MISSQ_SZ;
                    mq_d[tail] = QueuedMiss {
                        is_i: false,
                        dreq: req,
                        ireq: ITLB_REQ_EMPTY,
                        gen,
                    };
                    mq_d_cnt = mq_d_cnt.wrapping_add(1);
                }
            }
        }

        // 2. I-side request processing.
        if let Some((ireq, gen)) = self.pending_ireq.try_consume() {
            let satp_mode = ireq.satp.wrapping_shr(60) & 0xF;
            let forced = ireq.v || ireq.force_virt;
            let vs_active = ((ireq.vsatp.wrapping_shr(60) & 0xF) == 8)
                || ((ireq.hgatp.wrapping_shr(60) & 0xF) == 8);
            let two_stage = forced && vs_active;
            let asid =
                (if two_stage { ireq.vsatp } else { ireq.satp }.wrapping_shr(44) & 0xFFFF) as u16;
            let vmid = (ireq.hgatp.wrapping_shr(44) & 0x3FFF) as u16;
            let pcode = if two_stage {
                0x14
            } else {
                ITLB_FAULT_INSTR_PAGE_FAULT
            };
            let mmode_fetch = ireq.cur_priv == 3;

            if (forced && !two_stage) || (!forced && (mmode_fetch || satp_mode != 8)) {
                if i_cnt < RESP_Q_SZ {
                    if self.pma_check_en && !pure::pma_allows(ireq.vaddr, 4, true, false) {
                        i_resp_q[i_resp_tail] = pure::i_fault(&ireq, 1, 0, 0);
                    } else {
                        i_resp_q[i_resp_tail] = pure::i_identity(&ireq);
                    }
                    i_resp_tail = i_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                    i_cnt = i_cnt.wrapping_add(1);
                }
            } else if !two_stage && !pure::is_sv39_canonical(ireq.vaddr) {
                if i_cnt < RESP_Q_SZ {
                    i_resp_q[i_resp_tail] = pure::i_fault(&ireq, pcode, 0, 0);
                    i_resp_tail = i_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                    i_cnt = i_cnt.wrapping_add(1);
                }
            } else {
                let vpn = ireq.vaddr.wrapping_shr(12);
                let mut hit: Option<usize> = None;
                let mut k = 0;
                while k < ITLB_SZ {
                    let e = itlb[k];
                    if e.valid
                        && (e.global || e.asid == asid)
                        && (!pure::is_combined(e.combined, e.vmid) || e.vmid == vmid)
                    {
                        let sh = pure::size_shift(e.size).wrapping_sub(12);
                        let mask = if sh > 0 {
                            !((1u64.wrapping_shl(sh)).wrapping_sub(1))
                        } else {
                            !0u64
                        };
                        if (vpn & mask) == (e.vtag & mask) {
                            hit = Some(k);
                            break;
                        }
                    }
                    k += 1;
                }
                let mut need_walk = hit.is_none();
                if let Some(h) = hit {
                    let e = itlb[h];
                    let perm_bad = !pure::i_perm_ok(e.perm, e.user, ireq.cur_priv);
                    if perm_bad {
                        if i_cnt < RESP_Q_SZ {
                            i_resp_q[i_resp_tail] = pure::i_fault(&ireq, pcode, 0, 0);
                            i_resp_tail = i_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                            i_cnt = i_cnt.wrapping_add(1);
                        }
                    } else if !pure::ad_hit_ok(e.a, e.d, false) {
                        need_walk = true;
                    } else {
                        let pa = pure::l1_hit_paddr(&e, ireq.vaddr);
                        let resp = if self.pma_check_en && !pure::pma_allows(pa, 4, true, false) {
                            pure::i_fault(&ireq, 1, 0, 0)
                        } else {
                            ITLBResp {
                                valid: true,
                                txn_id: ireq.txn_id,
                                paddr: pa,
                                perm: e.perm,
                                fault: ITLB_FAULT_NONE,
                                fault_addr: 0,
                                fault_addr2: 0,
                                fault_inst: 0,
                            }
                        };
                        if i_cnt < RESP_Q_SZ {
                            i_resp_q[i_resp_tail] = resp;
                            i_resp_tail = i_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                            i_cnt = i_cnt.wrapping_add(1);
                        }
                        itlb_clk = itlb_clk.wrapping_add(1);
                        itlb_rec[h] = itlb_clk;
                    }
                }
                if need_walk && mq_i_cnt < MISSQ_SZ {
                    let tail = mq_i_head.wrapping_add(mq_i_cnt) % MISSQ_SZ;
                    mq_i[tail] = QueuedMiss {
                        is_i: true,
                        dreq: TRANSLATE_REQ_EMPTY,
                        ireq,
                        gen,
                    };
                    mq_i_cnt = mq_i_cnt.wrapping_add(1);
                }
            }
        }

        // 3. Collect PL2 PTE & Svadu A/D responses.
        let mut pl2_resps = [MMU_PL2_RESP_EMPTY; NUM_WALKERS];
        let mut pl2_cnt = 0usize;
        for r in self.pending_pl2_resps.drain() {
            if pl2_cnt < NUM_WALKERS {
                pl2_resps[pl2_cnt] = r;
                pl2_cnt = pl2_cnt.wrapping_add(1);
            }
        }
        let mut ad_resps = [MMU_AD_RESP_EMPTY; NUM_WALKERS];
        let mut ad_cnt = 0usize;
        for r in self.pending_ad_resps.drain() {
            if ad_cnt < NUM_WALKERS {
                ad_resps[ad_cnt] = r;
                ad_cnt = ad_cnt.wrapping_add(1);
            }
        }

        let mut ri = 0;
        while ri < ad_cnt {
            let adr = ad_resps[ri];
            let wi = adr.id % NUM_WALKERS;
            if walkers[wi].active && walkers[wi].wait_ad {
                if adr.fault != 0 {
                    let code = pure::access_fault_code(walkers[wi].is_i, walkers[wi].dreq.cmd);
                    if walkers[wi].is_i && i_cnt < RESP_Q_SZ {
                        i_resp_q[i_resp_tail] = pure::i_fault(&walkers[wi].ireq, code, 0, 0);
                        i_resp_tail = i_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                        i_cnt = i_cnt.wrapping_add(1);
                    } else if !walkers[wi].is_i && d_cnt < RESP_Q_SZ {
                        d_resp_q[d_resp_tail] = pure::d_fault(&walkers[wi].dreq, code, 0, 0);
                        d_resp_tail = d_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                        d_cnt = d_cnt.wrapping_add(1);
                    }
                    walkers[wi] = WALK_STATE_EMPTY;
                } else if adr.success {
                    walkers[wi].leaf_pte = walkers[wi].leaf_new_pte;
                    walkers[wi].leaf_a = (walkers[wi].leaf_new_pte & PTE_A) != 0;
                    walkers[wi].leaf_d = (walkers[wi].leaf_new_pte & PTE_D) != 0;
                    walkers[wi].wait_ad = false;
                    let w = walkers[wi];
                    let satp_src = if w.two_stage {
                        w.vsatp
                    } else if w.is_i {
                        w.ireq.satp
                    } else {
                        w.dreq.satp
                    };
                    let asid = (satp_src.wrapping_shr(44) & 0xFFFF) as u16;
                    let vmid = (w.hgatp.wrapping_shr(44) & 0x3FFF) as u16;
                    let vaddr = if w.is_i { w.ireq.vaddr } else { w.dreq.vaddr };
                    let entry = TLBEntry {
                        valid: true,
                        vtag: pure::l1_vtag(vaddr, w.leaf_size),
                        ppn: w.leaf_paddr.wrapping_shr(12),
                        size: w.leaf_size,
                        asid,
                        vmid,
                        perm: w.leaf_perm,
                        a: w.leaf_a,
                        d: w.leaf_d,
                        global: w.leaf_global,
                        user: w.leaf_user,
                        pbmt: w.leaf_pbmt,
                        combined: w.two_stage,
                    };
                    if w.is_i {
                        let vic = pure::lru_victim(&itlb, &itlb_rec);
                        itlb[vic] = entry;
                        itlb_clk = itlb_clk.wrapping_add(1);
                        itlb_rec[vic] = itlb_clk;
                        if i_cnt < RESP_Q_SZ {
                            i_resp_q[i_resp_tail] = if self.pma_check_en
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
                            i_resp_tail = i_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                            i_cnt = i_cnt.wrapping_add(1);
                        }
                    } else {
                        let vic = pure::lru_victim(&dtlb, &dtlb_rec);
                        dtlb[vic] = entry;
                        dtlb_clk = dtlb_clk.wrapping_add(1);
                        dtlb_rec[vic] = dtlb_clk;
                        if d_cnt < RESP_Q_SZ {
                            let is_st = w.dreq.cmd == MMU_CMD_ST || w.dreq.cmd == MMU_CMD_ATOM_W;
                            if self.pma_check_en
                                && !pure::pma_allows(w.leaf_paddr, w.dreq.size as u64, false, is_st)
                            {
                                let acode = pure::access_fault_code(false, w.dreq.cmd);
                                d_resp_q[d_resp_tail] = pure::d_fault(&w.dreq, acode, 0, 0);
                            } else {
                                let mut r = TRANSLATE_RESULT_EMPTY;
                                r.tag = w.dreq.tag;
                                r.paddr = w.leaf_paddr;
                                r.l1_hit = false;
                                r.memory_type = pure::classify_pbmt(w.leaf_pbmt);
                                r.epoch = w.dreq.epoch;
                                r.tlb_hint = w.dreq.tlb_hint;
                                d_resp_q[d_resp_tail] = r;
                            }
                            d_resp_tail = d_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                            d_cnt = d_cnt.wrapping_add(1);
                        }
                    }
                    walkers[wi] = WALK_STATE_EMPTY;
                } else {
                    walkers[wi].ad_retries = walkers[wi].ad_retries.wrapping_add(1);
                    if walkers[wi].ad_retries > 4 {
                        let code = pure::page_fault_code(walkers[wi].is_i, walkers[wi].dreq.cmd);
                        if walkers[wi].is_i && i_cnt < RESP_Q_SZ {
                            i_resp_q[i_resp_tail] = pure::i_fault(&walkers[wi].ireq, code, 0, 0);
                            i_resp_tail = i_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                            i_cnt = i_cnt.wrapping_add(1);
                        } else if !walkers[wi].is_i && d_cnt < RESP_Q_SZ {
                            d_resp_q[d_resp_tail] = pure::d_fault(&walkers[wi].dreq, code, 0, 0);
                            d_resp_tail = d_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                            d_cnt = d_cnt.wrapping_add(1);
                        }
                        walkers[wi] = WALK_STATE_EMPTY;
                    } else {
                        walkers[wi].wait_ad = false;
                        walkers[wi].ad_reread = true;
                    }
                }
            }
            ri += 1;
        }

        let mut pi = 0;
        while pi < pl2_cnt {
            let pr = pl2_resps[pi];
            let wi = pr.id % NUM_WALKERS;
            if walkers[wi].active && walkers[wi].wait_resp {
                if pr.fault != 0 {
                    let code = pure::access_fault_code(walkers[wi].is_i, walkers[wi].dreq.cmd);
                    if walkers[wi].is_i && i_cnt < RESP_Q_SZ {
                        i_resp_q[i_resp_tail] = pure::i_fault(&walkers[wi].ireq, code, 0, 0);
                        i_resp_tail = i_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                        i_cnt = i_cnt.wrapping_add(1);
                    } else if !walkers[wi].is_i && d_cnt < RESP_Q_SZ {
                        d_resp_q[d_resp_tail] = pure::d_fault(&walkers[wi].dreq, code, 0, 0);
                        d_resp_tail = d_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                        d_cnt = d_cnt.wrapping_add(1);
                    }
                    walkers[wi] = WALK_STATE_EMPTY;
                } else {
                    let w = walkers[wi];
                    let vaddr = if w.is_i { w.ireq.vaddr } else { w.dreq.vaddr };
                    let cmd = if w.is_i { MMU_CMD_LD } else { w.dreq.cmd };
                    let sum_ = if w.is_i { false } else { w.dreq.sum };
                    let priv_m = if w.is_i {
                        w.ireq.cur_priv
                    } else {
                        pure::d_eff_priv(&w.dreq)
                    };
                    let (kind, addr, perm, global, size, pbmt, user) =
                        pure::sv39_parse_pte(pr.data, w.level, vaddr, !w.is_i, sum_, priv_m);
                    if kind == WALK_FAULT {
                        let code = if w.two_stage {
                            pure::guest_fault_code(w.is_i, cmd)
                        } else {
                            pure::page_fault_code(w.is_i, cmd)
                        };
                        if w.is_i && i_cnt < RESP_Q_SZ {
                            i_resp_q[i_resp_tail] = pure::i_fault(&w.ireq, code, 0, 0);
                            i_resp_tail = i_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                            i_cnt = i_cnt.wrapping_add(1);
                        } else if !w.is_i && d_cnt < RESP_Q_SZ {
                            d_resp_q[d_resp_tail] = pure::d_fault(&w.dreq, code, 0, 0);
                            d_resp_tail = d_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                            d_cnt = d_cnt.wrapping_add(1);
                        }
                        walkers[wi] = WALK_STATE_EMPTY;
                    } else if kind == WALK_TABLE {
                        let shift = 12u32.wrapping_add((w.level as u32).wrapping_mul(9));
                        let prefix = vaddr.wrapping_shr(shift);
                        let satp_src = if w.two_stage {
                            w.vsatp
                        } else if w.is_i {
                            w.ireq.satp
                        } else {
                            w.dreq.satp
                        };
                        let asid = (satp_src.wrapping_shr(44) & 0xFFFF) as u16;
                        mmutc[0] = MMUTCEntry {
                            valid: true,
                            stage: if w.two_stage { 1 } else { 0 },
                            level: w.level,
                            prefix,
                            next_ppn: addr.wrapping_shr(12),
                            asid,
                            vmid: 0,
                            global: false,
                        };
                        mmutc_clk = mmutc_clk.wrapping_add(1);
                        mmutc_rec[0] = mmutc_clk;
                        walkers[wi].ptbase = addr;
                        walkers[wi].level = w.level.saturating_sub(1);
                        walkers[wi].timer = 2;
                        walkers[wi].wait_resp = false;
                    } else {
                        let perm_ok = if w.is_i {
                            pure::i_perm_ok(perm, user, priv_m)
                        } else {
                            pure::d_perm_ok(perm, user, priv_m, sum_, w.dreq.mxr, cmd)
                        };
                        let is_store = !w.is_i && (cmd == MMU_CMD_ST || cmd == MMU_CMD_ATOM_W);
                        let a_bit = (pr.data & PTE_A) != 0;
                        let d_bit = (pr.data & PTE_D) != 0;
                        let need_ad = !a_bit || (is_store && !d_bit);
                        let hade = if w.is_i {
                            w.ireq.hade_m
                        } else {
                            w.dreq.hade_m
                        };
                        if !perm_ok || (need_ad && !hade) {
                            let code = if w.two_stage {
                                pure::guest_fault_code(w.is_i, cmd)
                            } else {
                                pure::page_fault_code(w.is_i, cmd)
                            };
                            if w.is_i && i_cnt < RESP_Q_SZ {
                                i_resp_q[i_resp_tail] = pure::i_fault(&w.ireq, code, 0, 0);
                                i_resp_tail = i_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                                i_cnt = i_cnt.wrapping_add(1);
                            } else if !w.is_i && d_cnt < RESP_Q_SZ {
                                d_resp_q[d_resp_tail] = pure::d_fault(&w.dreq, code, 0, 0);
                                d_resp_tail = d_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                                d_cnt = d_cnt.wrapping_add(1);
                            }
                            walkers[wi] = WALK_STATE_EMPTY;
                        } else if need_ad && hade {
                            let mut new_pte = pr.data;
                            if !a_bit {
                                new_pte |= PTE_A;
                            }
                            if is_store && !d_bit {
                                new_pte |= PTE_D;
                            }
                            walkers[wi].leaf_pte = pr.data;
                            walkers[wi].leaf_new_pte = new_pte;
                            walkers[wi].leaf_paddr = addr;
                            walkers[wi].leaf_perm = perm;
                            walkers[wi].leaf_global = global;
                            walkers[wi].leaf_size = size;
                            walkers[wi].leaf_pbmt = pbmt;
                            walkers[wi].leaf_user = user;
                            walkers[wi].wait_ad = true;
                            walkers[wi].wait_resp = false;
                            if self.mmu_pl2_ad_write.rdy() {
                                self.mmu_pl2_ad_write.call(MMUADWrite {
                                    paddr: w.leaf_pte_paddr,
                                    expected_pte: pr.data,
                                    new_pte,
                                    id: wi,
                                });
                            }
                        } else {
                            let satp_src = if w.two_stage {
                                w.vsatp
                            } else if w.is_i {
                                w.ireq.satp
                            } else {
                                w.dreq.satp
                            };
                            let asid = (satp_src.wrapping_shr(44) & 0xFFFF) as u16;
                            let vmid = (w.hgatp.wrapping_shr(44) & 0x3FFF) as u16;
                            let entry = TLBEntry {
                                valid: true,
                                vtag: pure::l1_vtag(vaddr, size),
                                ppn: addr.wrapping_shr(12),
                                size,
                                asid,
                                vmid,
                                perm,
                                a: a_bit,
                                d: d_bit,
                                global,
                                user,
                                pbmt,
                                combined: w.two_stage,
                            };
                            let l2_s = (vaddr.wrapping_shr(21) as usize) % L2_SETS;
                            l2_valid[l2_s][0] = true;
                            l2_base[l2_s][0] = entry.vtag;
                            l2_size[l2_s][0] = size;
                            l2_ppn[l2_s][0] = entry.ppn;
                            l2_perm[l2_s][0] = perm;
                            l2_user[l2_s][0] = user;
                            l2_pbmt[l2_s][0] = pbmt;
                            l2_asid[l2_s][0] = asid;
                            l2_vmid[l2_s][0] = vmid;
                            l2_global[l2_s][0] = global;
                            l2_a[l2_s][0] = a_bit;
                            l2_d[l2_s][0] = d_bit;
                            l2_kind[l2_s][0] = if w.two_stage { 1 } else { 0 };
                            if w.is_i {
                                let vic = pure::lru_victim(&itlb, &itlb_rec);
                                itlb[vic] = entry;
                                itlb_clk = itlb_clk.wrapping_add(1);
                                itlb_rec[vic] = itlb_clk;
                                if i_cnt < RESP_Q_SZ {
                                    i_resp_q[i_resp_tail] = if self.pma_check_en
                                        && !pure::pma_allows(addr, 4, true, false)
                                    {
                                        pure::i_fault(&w.ireq, 1, 0, 0)
                                    } else {
                                        ITLBResp {
                                            valid: true,
                                            txn_id: w.ireq.txn_id,
                                            paddr: addr,
                                            perm,
                                            fault: ITLB_FAULT_NONE,
                                            fault_addr: 0,
                                            fault_addr2: 0,
                                            fault_inst: 0,
                                        }
                                    };
                                    i_resp_tail = i_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                                    i_cnt = i_cnt.wrapping_add(1);
                                }
                            } else {
                                let vic = pure::lru_victim(&dtlb, &dtlb_rec);
                                dtlb[vic] = entry;
                                dtlb_clk = dtlb_clk.wrapping_add(1);
                                dtlb_rec[vic] = dtlb_clk;
                                if d_cnt < RESP_Q_SZ {
                                    if self.pma_check_en
                                        && !pure::pma_allows(addr, w.dreq.size as u64, false, is_store)
                                    {
                                        let acode = pure::access_fault_code(false, w.dreq.cmd);
                                        d_resp_q[d_resp_tail] = pure::d_fault(&w.dreq, acode, 0, 0);
                                    } else {
                                        let mut r = TRANSLATE_RESULT_EMPTY;
                                        r.tag = w.dreq.tag;
                                        r.paddr = addr;
                                        r.l1_hit = false;
                                        r.memory_type = pure::classify_pbmt(pbmt);
                                        r.epoch = w.dreq.epoch;
                                        r.tlb_hint = w.dreq.tlb_hint;
                                        d_resp_q[d_resp_tail] = r;
                                    }
                                    d_resp_tail = d_resp_tail.wrapping_add(1) % RESP_Q_SZ;
                                    d_cnt = d_cnt.wrapping_add(1);
                                }
                            }
                            walkers[wi] = WALK_STATE_EMPTY;
                        }
                    }
                }
            }
            pi += 1;
        }

        // 4. Issue PTE reads for active walkers & grant from miss queues.
        let fence_block = self.pending_fence.valid() || self.state_fence_active;
        let mut wi = 0;
        while wi < NUM_WALKERS {
            let w = walkers[wi];
            if w.active && !w.wait_resp && !w.wait_ad {
                if w.ad_reread {
                    if self.mmu_pl2_req.rdy() {
                        self.mmu_pl2_req.call(MMUPL2Req {
                            paddr: w.leaf_pte_paddr,
                            size: 8,
                            id: wi,
                        });
                        walkers[wi].wait_resp = true;
                        walkers[wi].ad_reread = false;
                    }
                } else if w.timer > 1 {
                    walkers[wi].timer = w.timer.wrapping_sub(1);
                } else if self.mmu_pl2_req.rdy() {
                    let vaddr = if w.is_i { w.ireq.vaddr } else { w.dreq.vaddr };
                    let shift = 12u32.wrapping_add((w.level as u32).wrapping_mul(9));
                    let idx = vaddr.wrapping_shr(shift) & 0x1FF;
                    let pte_pa = w.ptbase.wrapping_add(idx.wrapping_mul(8));
                    self.mmu_pl2_req.call(MMUPL2Req {
                        paddr: pte_pa,
                        size: 8,
                        id: wi,
                    });
                    walkers[wi].leaf_pte_paddr = pte_pa;
                    walkers[wi].wait_resp = true;
                }
            } else if !w.active && !fence_block {
                let mut granted = false;
                let mut att = 0;
                while att < 2 && !granted {
                    let side = rr_side.wrapping_add(att) % 2;
                    if side == 0 && mq_d_cnt > 0 {
                        let qm = mq_d[mq_d_head];
                        mq_d[mq_d_head] = QUEUED_MISS_EMPTY;
                        mq_d_head = mq_d_head.wrapping_add(1) % MISSQ_SZ;
                        mq_d_cnt = mq_d_cnt.wrapping_sub(1);
                        let mut nw = WALK_STATE_EMPTY;
                        nw.active = true;
                        nw.is_i = false;
                        nw.dreq = qm.dreq;
                        nw.gen = qm.gen;
                        nw.level = 2;
                        nw.timer = 2;
                        nw.ptbase = (qm.dreq.satp & 0x0FFF_FFFF_FFFF).wrapping_shl(12);
                        nw.two_stage = (qm.dreq.v || qm.dreq.force_virt)
                            && (((qm.dreq.vsatp.wrapping_shr(60) & 0xF) == 8)
                                || ((qm.dreq.hgatp.wrapping_shr(60) & 0xF) == 8));
                        nw.vsatp = qm.dreq.vsatp;
                        nw.hgatp = qm.dreq.hgatp;
                        walkers[wi] = nw;
                        rr_side = 1;
                        granted = true;
                    } else if side == 1 && mq_i_cnt > 0 {
                        let qm = mq_i[mq_i_head];
                        mq_i[mq_i_head] = QUEUED_MISS_EMPTY;
                        mq_i_head = mq_i_head.wrapping_add(1) % MISSQ_SZ;
                        mq_i_cnt = mq_i_cnt.wrapping_sub(1);
                        let mut nw = WALK_STATE_EMPTY;
                        nw.active = true;
                        nw.is_i = true;
                        nw.ireq = qm.ireq;
                        nw.gen = qm.gen;
                        nw.level = 2;
                        nw.timer = 2;
                        nw.ptbase = (qm.ireq.satp & 0x0FFF_FFFF_FFFF).wrapping_shl(12);
                        nw.two_stage = (qm.ireq.v || qm.ireq.force_virt)
                            && (((qm.ireq.vsatp.wrapping_shr(60) & 0xF) == 8)
                                || ((qm.ireq.hgatp.wrapping_shr(60) & 0xF) == 8));
                        nw.vsatp = qm.ireq.vsatp;
                        nw.hgatp = qm.ireq.hgatp;
                        walkers[wi] = nw;
                        rr_side = 0;
                        granted = true;
                    }
                    att += 1;
                }
            }
            wi += 1;
        }

        // 5. Fence acceptance & drain-then-sweep.
        let mut next_fence_gen = self.state_fence_gen;
        let mut next_fence_active = self.state_fence_active;
        let mut next_fence_form = self.state_fence_form;
        let mut next_fence_scope = self.state_fence_scope;
        if let Some(f) = self.pending_fence.try_consume() {
            next_fence_gen = next_fence_gen.wrapping_add(1);
            next_fence_active = true;
            next_fence_form = f.form;
            next_fence_scope = f.scope;
        } else if next_fence_active {
            let mut any_active = false;
            let mut k = 0;
            while k < NUM_WALKERS {
                if walkers[k].active {
                    any_active = true;
                    break;
                }
                k += 1;
            }
            if !any_active {
                let mut di = 0;
                while di < DTLB_SZ {
                    let e = dtlb[di];
                    if e.valid {
                        let sh = pure::size_shift(e.size);
                        let lo = (e.vtag.wrapping_shl(12))
                            & !((1u64.wrapping_shl(sh)).wrapping_sub(1));
                        let hi = lo.wrapping_add(1u64.wrapping_shl(sh)).wrapping_sub(1);
                        if pure::fence_in_scope(
                            next_fence_form,
                            &next_fence_scope,
                            e.vmid,
                            e.global,
                            e.asid,
                            lo,
                            hi,
                            pure::is_combined(e.combined, e.vmid),
                        ) {
                            dtlb[di] = TLB_ENTRY_EMPTY;
                        }
                    }
                    di += 1;
                }
                let mut ii = 0;
                while ii < ITLB_SZ {
                    let e = itlb[ii];
                    if e.valid {
                        let sh = pure::size_shift(e.size);
                        let lo = (e.vtag.wrapping_shl(12))
                            & !((1u64.wrapping_shl(sh)).wrapping_sub(1));
                        let hi = lo.wrapping_add(1u64.wrapping_shl(sh)).wrapping_sub(1);
                        if pure::fence_in_scope(
                            next_fence_form,
                            &next_fence_scope,
                            e.vmid,
                            e.global,
                            e.asid,
                            lo,
                            hi,
                            pure::is_combined(e.combined, e.vmid),
                        ) {
                            itlb[ii] = TLB_ENTRY_EMPTY;
                        }
                    }
                    ii += 1;
                }
                next_fence_active = false;
            }
        }

        self.next_step.set(MMUStepDelta {
            dtlb,
            dtlb_rec,
            dtlb_clk,
            itlb,
            itlb_rec,
            itlb_clk,
            mmutc,
            mmutc_rec,
            mmutc_clk,
            l2_valid,
            l2_base,
            l2_size,
            l2_ppn,
            l2_perm,
            l2_user,
            l2_pbmt,
            l2_asid,
            l2_vmid,
            l2_global,
            l2_a,
            l2_d,
            l2_kind,
            walkers,
            mq_d,
            mq_d_head,
            mq_d_cnt,
            mq_i,
            mq_i_head,
            mq_i_cnt,
            rr_side,
            d_resp_q,
            d_head,
            d_cnt,
            i_resp_q,
            i_head,
            i_cnt,
            fence_gen: next_fence_gen,
            fence_active: next_fence_active,
            fence_form: next_fence_form,
            fence_scope: next_fence_scope,
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        if let Some(d) = self.next_step.try_consume() {
            self.state_dtlb = d.dtlb;
            self.state_dtlb_recency = d.dtlb_rec;
            self.state_dtlb_clock = d.dtlb_clk;
            self.state_itlb = d.itlb;
            self.state_itlb_recency = d.itlb_rec;
            self.state_itlb_clock = d.itlb_clk;
            self.state_mmutc = d.mmutc;
            self.state_mmutc_recency = d.mmutc_rec;
            self.state_mmutc_clock = d.mmutc_clk;
            self.state_l2_valid = d.l2_valid;
            self.state_l2_base = d.l2_base;
            self.state_l2_size = d.l2_size;
            self.state_l2_ppn = d.l2_ppn;
            self.state_l2_perm = d.l2_perm;
            self.state_l2_user = d.l2_user;
            self.state_l2_pbmt = d.l2_pbmt;
            self.state_l2_asid = d.l2_asid;
            self.state_l2_vmid = d.l2_vmid;
            self.state_l2_global = d.l2_global;
            self.state_l2_a = d.l2_a;
            self.state_l2_d = d.l2_d;
            self.state_l2_kind = d.l2_kind;
            self.state_walkers = d.walkers;
            self.state_missq_d = d.mq_d;
            self.state_missq_d_head = d.mq_d_head;
            self.state_missq_d_count = d.mq_d_cnt;
            self.state_missq_i = d.mq_i;
            self.state_missq_i_head = d.mq_i_head;
            self.state_missq_i_count = d.mq_i_cnt;
            self.state_rr_side = d.rr_side;
            self.state_d_resp = d.d_resp_q;
            self.state_d_resp_head = d.d_head;
            self.state_d_resp_count = d.d_cnt;
            self.state_i_resp = d.i_resp_q;
            self.state_i_resp_head = d.i_head;
            self.state_i_resp_count = d.i_cnt;
            self.state_fence_gen = d.fence_gen;
            self.state_fence_active = d.fence_active;
            self.state_fence_form = d.fence_form;
            self.state_fence_scope = d.fence_scope;
        }
        if self.next_d_pop.try_consume().is_some() && self.state_d_resp_count > 0 {
            self.state_d_resp_head = self.state_d_resp_head.wrapping_add(1) % RESP_Q_SZ;
            self.state_d_resp_count = self.state_d_resp_count.wrapping_sub(1);
        }
        if self.next_i_pop.try_consume().is_some() && self.state_i_resp_count > 0 {
            self.state_i_resp_head = self.state_i_resp_head.wrapping_add(1) % RESP_Q_SZ;
            self.state_i_resp_count = self.state_i_resp_count.wrapping_sub(1);
        }
    }
}
