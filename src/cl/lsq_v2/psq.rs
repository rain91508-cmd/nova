//! LSQv2_PhysicalStoreQueue (PSQ) — store body, credit accounting (`free_credits` + `eorn`),
//! STA cflow allocation, STD routing + data-only park, uniform line+bitmap forwarding,
//! replay search + replay-free, `tlb_txn` table + deferred RAW fire, 3-stage `settle_record`,
//! and head-early per-uop drain engine (`docs/spec/block/LSQv2_PhysicalStoreQueue_SubBlock_Spec.md`).

use crate::cl::lsq_v2::config::{
    DCACHE_WRITE_PORTS, DEFERRED_FIRE_PORTS, FORWARD_HASH_BITS, FORWARD_SELECT_WIDTH, LOAD_PORTS,
    MAX_DRAIN_DENIALS, MAX_FLOW_NUM, P0_SLOTS, PA_WIDTH, PSQ_BANKS, PSQ_CLEAN_NODES_PER_CYCLE,
    PSQ_DATA_READ_PORTS_PER_BANK, PSQ_WALK_CHUNK, STORE_ADDR_PORTS, STORE_DATA_PORTS,
    STORE_INSERT_PORTS, TLB_TXN_SLOTS, VLENB, VSTORE_ADDR_PORTS, VSTORE_DATA_PORTS,
};
use crate::cl::lsq_v2::lq_support::{self, EntryMask, FreeListState, ENTRY_MASK_EMPTY};
use crate::cl::lsq_v2::types::{
    self, BankByteEntry, CflowBeat, ASYNC_FAULT_NC_STORE_COMP, BANK_BYTE_EMPTY, CFLOW_BEAT_EMPTY,
    CMD_ATOM_W, CMD_CBO_M, CMD_ST,
};
use crate::cl::types::{CBO_FLUSH, CBO_INVAL, CBO_NONE, CBO_ZERO, MEM_TYPE_CACHEABLE};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Next, Pending, PendingBatch};

pub const PSQ_IDX_NONE: u32 = u32::MAX;
pub const PSQ_TLB_TXN_NONE: u32 = u32::MAX;

// `write_data` explicit 2-bit form tag (PSQ §1.1, §3.2).
pub const WD_FORM_CFLOW: u8 = 0;
pub const WD_FORM_RESOLVE: u8 = 1;
pub const WD_FORM_PARK: u8 = 2;
pub const WD_FORM_VEC_UOP: u8 = 3;

// SC / AMO entry states (PSQ §2).
pub const SC_STATE_PENDING: u8 = 0;
pub const SC_STATE_SUCCEEDED: u8 = 1;
pub const SC_STATE_FAILED: u8 = 2;

pub const AMO_STATE_NONE: u8 = 0;
pub const AMO_STATE_PENDING: u8 = 1;
pub const AMO_STATE_RESOLVED: u8 = 2;

// Forwarding outcomes (PSQ §1.2, §3.3).
pub const FWD_OUT_MISS: u8 = 0;
pub const FWD_OUT_HIT: u8 = 1;
pub const FWD_OUT_DATA_INVALID: u8 = 2;
pub const FWD_OUT_INCOMPLETE: u8 = 3;
pub const FWD_OUT_CBO_BLOCKED: u8 = 4;
/// Bank read-port contention loser at s3 pre-pin arbitration -> LRQ C_PSQ_BANK (LSQ-95).
pub const FWD_OUT_PSQ_BANK: u8 = 5;

// Direct-indexed `outstanding_beats[tag]` 2-bit atomic_kind encoding (PSQ §2, LSQ-87/93).
pub const ATOMIC_KIND_NONE: u8 = 0;
pub const ATOMIC_KIND_NC_SC: u8 = 1;
pub const ATOMIC_KIND_COH_SC: u8 = 2;
pub const ATOMIC_KIND_COH_AMO: u8 = 3;

/// Pure combinational helpers for DEV3-S6 zero-port area compression & staged forwarding.
#[ratchet::cl_pure]
pub mod pure {
    use super::{FORWARD_HASH_BITS, PA_WIDTH, VLENB};
    use crate::cl::lsq_v2::types::{BankByteEntry, BANK_BYTE_EMPTY};

    /// Derive per-bank `bankaddr` and `present` combinationally from `byte_present[64]`
    /// on the selected drain entry only (PSQ §2, LSQ-87, -2,048b at parity).
    /// At VLENB = 16, bank `n` covers offsets `n, n+16, n+32, n+48` (`b0..b3`):
    /// `addr[0] = b1 | b3`, `addr[1] = b2 | b3`, `present = b0 | b1 | b2 | b3`.
    pub fn derive_bank_map_from_byte_present(byte_present: u64) -> [BankByteEntry; VLENB] {
        let mut out = [BANK_BYTE_EMPTY; VLENB];
        let mut n = 0usize;
        while n < VLENB {
            let b0 = ((byte_present.wrapping_shr(n as u32)) & 1) != 0;
            let b1 = ((byte_present.wrapping_shr((n + VLENB) as u32)) & 1) != 0;
            let b2 = ((byte_present.wrapping_shr((n + 2 * VLENB) as u32)) & 1) != 0;
            let b3 = ((byte_present.wrapping_shr((n + 3 * VLENB) as u32)) & 1) != 0;
            let en = b0 || b1 || b2 || b3;
            let a0 = if b1 || b3 { 1u8 } else { 0u8 };
            let a1 = if b2 || b3 { 2u8 } else { 0u8 };
            out[n] = BankByteEntry {
                present: en,
                bankaddr: a0 | a1,
            };
            n += 1;
        }
        out
    }

    /// 8-bit chunk summary of a 64-bit line byte bitmap (`chunk_present`, PSQ §2/§3.3).
    pub fn compute_chunk_present(byte_present: u64) -> u8 {
        let mut mask = 0u8;
        let mut c = 0usize;
        while c < 8 {
            if ((byte_present.wrapping_shr((c * 8) as u32)) & 0xFF) != 0 {
                mask |= 1u8.wrapping_shl(c as u32);
            }
            c += 1;
        }
        mask
    }

    /// Fold higher segments of `ppn_hi` (`PA_WIDTH - 12 - FORWARD_HASH_BITS` bits) into
    /// `FORWARD_HASH_BITS` bits using XOR (PSQ §3.3, LSQ-87/93).
    pub fn fold_ppn_hi(ppn_hi: u32) -> u16 {
        let h_bits = FORWARD_HASH_BITS as u32;
        let h_mask = 1u64.wrapping_shl(h_bits).wrapping_sub(1);
        let hi_bits = (PA_WIDTH - 12 - FORWARD_HASH_BITS) as u32;
        let mut acc = 0u64;
        let mut rem = ppn_hi as u64;
        let mut done = 0u32;
        while done < hi_bits {
            acc ^= rem & h_mask;
            rem = rem.wrapping_shr(h_bits);
            done = done.wrapping_add(h_bits);
        }
        (acc & h_mask) as u16
    }

    /// Compute `fwd_hash = ppn_lo ^ fold(ppn_hi)` from a 38-bit PPN (`line_paddr >> 12`).
    pub fn compute_fwd_hash(ppn: u64) -> u16 {
        let h_bits = FORWARD_HASH_BITS as u32;
        let h_mask = 1u64.wrapping_shl(h_bits).wrapping_sub(1);
        let ppn_mask = 1u64.wrapping_shl((PA_WIDTH - 12) as u32).wrapping_sub(1);
        let p = ppn & ppn_mask;
        let ppn_lo = (p & h_mask) as u16;
        let ppn_hi = p.wrapping_shr(h_bits) as u32;
        ppn_lo ^ fold_ppn_hi(ppn_hi)
    }

    /// Extract high PPN segment (`PA_WIDTH - 12 - FORWARD_HASH_BITS` = 28 bits at parity).
    pub fn split_ppn_hi(ppn: u64) -> u32 {
        let ppn_mask = 1u64.wrapping_shl((PA_WIDTH - 12) as u32).wrapping_sub(1);
        let p = ppn & ppn_mask;
        p.wrapping_shr(FORWARD_HASH_BITS as u32) as u32
    }

    /// Reconstruct full `PA_WIDTH`-bit physical address from `{ppn_hi, page_offset, fwd_hash}`
    /// by XOR-unfolding `ppn_lo = fwd_hash ^ fold(ppn_hi)` (PSQ §2/§3.5, LSQ-87/93).
    /// N-bank (`PsqBanks in {2, 4}`) grant-before-offset residual steering capacity (LSQ-116):
    /// `sum_b min(free_rows[b], port_budget.saturating_sub(fixed_writes[b]))`.
    pub fn psq_steered_grant_capacity(
        free_rows: &[usize; 4],
        fixed_writes: &[usize; 4],
        port_budget: usize,
        banks: usize,
    ) -> usize {
        let mut cap = 0usize;
        let mut b = 0usize;
        while b < banks && b < 4 {
            let rem_p = port_budget.saturating_sub(fixed_writes[b]);
            let f = free_rows[b];
            cap = cap.wrapping_add(if f < rem_p { f } else { rem_p });
            b += 1;
        }
        cap
    }

    /// 5-tier PSQ bank write-grant priority arbitration (LSQ-122/129/134):
    /// Tier 0: resolution
    /// Tier 1: protected held writes (`vstd_write_aged` and `pair_write_aged`, alternating on contested service via `protected_turn`)
    /// Tier 2: fresh `write_addr`
    /// Tier 3: ordinary & first-attempt atomic paired scalar cflow writes
    /// Tier 4: early park
    /// Returns `(grant_res, grant_vstd_aged, grant_pair_aged, grant_waddr, grant_ord_cflow, grant_park, next_protected_turn)`.
    pub fn psq_arb_5tier_bank(
        budget: usize,
        want_res: usize,
        want_vstd_aged: bool,
        want_pair_aged: bool,
        want_waddr: usize,
        want_ord_cflow: usize,
        want_park: usize,
        protected_turn: bool,
    ) -> (usize, bool, bool, usize, usize, usize, bool) {
        let mut rem = budget;
        let g_res = if want_res < rem { want_res } else { rem };
        rem -= g_res;

        let mut g_vstd = false;
        let mut g_pair = false;
        let mut next_turn = protected_turn;
        let contested = want_vstd_aged && want_pair_aged && rem == 1;
        if rem > 0 {
            if !protected_turn {
                if want_vstd_aged && rem > 0 {
                    g_vstd = true;
                    rem -= 1;
                }
                if want_pair_aged && rem > 0 {
                    g_pair = true;
                    rem -= 1;
                }
            } else {
                if want_pair_aged && rem > 0 {
                    g_pair = true;
                    rem -= 1;
                }
                if want_vstd_aged && rem > 0 {
                    g_vstd = true;
                    rem -= 1;
                }
            }
            if contested {
                next_turn = !protected_turn;
            }
        }

        let g_wa = if want_waddr < rem { want_waddr } else { rem };
        rem -= g_wa;
        let g_cflow = if want_ord_cflow < rem { want_ord_cflow } else { rem };
        rem -= g_cflow;
        let g_park = if want_park < rem { want_park } else { rem };
        (g_res, g_vstd, g_pair, g_wa, g_cflow, g_park, next_turn)
    }

    pub fn reconstruct_paddr(ppn_hi: u32, page_offset: u16, fwd_hash: u16) -> u64 {
        let h_bits = FORWARD_HASH_BITS as u32;
        let h_mask = 1u16.wrapping_shl(h_bits).wrapping_sub(1);
        let ppn_lo = (fwd_hash ^ fold_ppn_hi(ppn_hi)) & h_mask;
        let ppn = ((ppn_hi as u64).wrapping_shl(h_bits)) | (ppn_lo as u64);
        (ppn.wrapping_shl(12)) | ((page_offset & 0x0FFF) as u64)
    }

    /// Wire-concatenate `{vpn, page_offset}` -> 64-bit `vaddr` (PSQ §2, LSQ-87).
    pub fn entry_vaddr(vpn: u64, page_offset: u16) -> u64 {
        (vpn.wrapping_shl(12)) | ((page_offset & 0x0FFF) as u64)
    }

    /// Wire-concatenate `{ppn, page_offset}` -> physical address (PSQ §2, LSQ-87).
    pub fn entry_line_paddr(ppn: u64, page_offset: u16) -> u64 {
        (ppn.wrapping_shl(12)) | ((page_offset & 0x0FFF) as u64)
    }
}

pub const PSQ_STA_PORTS: usize = STORE_ADDR_PORTS + VSTORE_ADDR_PORTS; // 3
pub const PSQ_STD_PORTS: usize = STORE_DATA_PORTS + VSTORE_DATA_PORTS; // 3
pub const PSQ_BANK_MAX_CAP: usize = 32;
pub const PSQ_BANK_WRITE_BUDGET: usize =
    (PSQ_STA_PORTS + PSQ_STD_PORTS + PSQ_BANKS - 1) / PSQ_BANKS; // 3 at parity
pub const PSQ_REDIR_Q_DEPTH: usize = 10;
/// 4-bit allocation generation mask (modulus 16 > P0_SLOTS + 4 = 8, LSQ-73).
pub const PSQ_ALLOC_GEN_MASK: u8 = 0x0F;

const PSQ_BANK_FL_BOOT: FreeListState<PSQ_BANK_MAX_CAP> = FreeListState {
    list: [0; PSQ_BANK_MAX_CAP],
    head: 0,
    tail: 0,
    count: 0,
    reg_count: 0,
    free_mask: ENTRY_MASK_EMPTY,
    allocated: ENTRY_MASK_EMPTY,
    boot: true,
};

/// One physical PSQ cflow entry (PSQ §2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PsqEntry {
    pub allocated: bool,
    pub data_only: bool,
    pub tid: usize,
    pub vsq_id: u32,
    pub vsq_pos: u64,
    pub link_next: u32,
    /// Shared 12-bit page_offset alongside 52-bit vpn & 38-bit ppn (-768b at parity, LSQ-87).
    pub vpn: u64,
    pub ppn: u64,
    pub page_offset: u16,
    /// Staged forwarding prefilter/hash metadata (PSQ §2/§3.3).
    pub fwd_hash: u16,
    pub chunk_present: u8,
    pub bank_to_reg: [u8; VLENB],
    /// Exact 64-bit line bitmap (derives per-bank bankaddr at drain; -2,048b at parity, LSQ-87).
    pub byte_present: u64,
    pub size: u8,
    pub data: [u8; VLENB],
    /// Element set stored during address-ready -> data-ready tenancy (compatibility mirror).
    pub elem_set: [u8; MAX_FLOW_NUM],
    /// 64-bit bank-indexed local element ordinals (`VLENB x 4b`, LSQ-100/106/115).
    pub bank_to_elem: u64,
    pub memory_type: u8,
    pub fault_priv: u8,
    pub cbo_class: u8,
    pub deferred_fired: bool,
    pub deferred_pending: bool,
    pub addr_valid: bool,
    pub no_valid_translation: bool,
    pub data_valid: bool,
    pub has_exception: bool,
    pub data_arrived: bool,
    pub is_sc: bool,
    pub sc_state: u8,
    pub force_virt: bool,
    pub is_atom_w: bool,
    pub amo_state: u8,
    pub in_flight: bool,
    pub raw_check_settled: bool,
    pub alloc_gen: u8, // 4-bit generation counter (LSQ-73)
    pub cancel_marked: bool,
}

pub const PSQ_ENTRY_EMPTY: PsqEntry = PsqEntry {
    allocated: false,
    data_only: false,
    tid: 0,
    vsq_id: 0,
    vsq_pos: 0,
    link_next: PSQ_IDX_NONE,
    vpn: 0,
    ppn: 0,
    page_offset: 0,
    fwd_hash: 0,
    chunk_present: 0,
    bank_to_reg: [0; VLENB],
    byte_present: 0,
    size: 0,
    data: [0; VLENB],
    elem_set: [0; MAX_FLOW_NUM],
    bank_to_elem: 0,
    memory_type: MEM_TYPE_CACHEABLE,
    fault_priv: 0,
    cbo_class: CBO_NONE,
    deferred_fired: false,
    deferred_pending: false,
    addr_valid: false,
    no_valid_translation: false,
    data_valid: false,
    has_exception: false,
    data_arrived: false,
    is_sc: false,
    sc_state: SC_STATE_PENDING,
    force_virt: false,
    is_atom_w: false,
    amo_state: AMO_STATE_NONE,
    in_flight: false,
    raw_check_settled: false,
    alloc_gen: 0,
    cancel_marked: false,
};

/// Per-VSQ-slot PSQ-owned metadata (indexed by `tid * vsq_pt + (vsq_pos % vsq_pt)`, PSQ §2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqUopMeta {
    pub live: bool,
    pub vsq_id: u32,
    pub vsq_pos: u64,
    pub ns_ls_elem_resv: u8,
    pub ps_ls_elem_latched: u8,
    pub addr_arrived_cnt: u8,
    pub sta_done: bool,
    /// Zero-participation declared on the W19 release edge
    /// (PSQ §3.0): the uop forms no cflows, `sta_done` and
    /// `link_head` stay unset, and the §3.8 settled test
    /// excludes it from every frontier fold. This latch is
    /// the declaration record that distinguishes a settled
    /// zero-participation uop from a pre-STA uop.
    pub zero_part: bool,
    /// Cancel-marked by `redirect_clean` (PSQ §3.7): the
    /// frontier folds skip the entry (Parent §3.4 skip
    /// term) while `sq_empty` keeps it a candidate until
    /// physical free. Distinct from `replay_freed`, whose
    /// victim awaits re-STA and holds the folds.
    pub cancelled: bool,
    pub replay_freed: bool,
    pub can_wb: bool,
    pub ordered: bool,
    pub barrier: bool,
    /// Rl drain gate latch (section 3.5, VSQ section 3.6
    /// rule 7): release entry drains only when the load
    /// writeback position reaches the dispatch frontier.
    pub is_release: bool,
    pub lq_snap_pos: u64,
    pub link_head: u32,
    pub link_tail: u32,
    /// Frontier summary counters & 3 decoded ready flags (LSQ-66/67; no stored resp_rdy).
    pub valid_addr_cnt: u8,
    pub data_valid_cnt: u8,
    pub raw_settled_cnt: u8,
    pub has_exception: bool,
    pub addr_rdy: bool,
    pub data_rdy: bool,
    pub raw_rdy: bool,
    /// Per-uop may-duplicate shape bit (INDEXED/STRIDED, PSQ §2/§3.3/§3.5, LSQ-55).
    pub may_duplicate: bool,
}

pub const PSQ_UOP_META_EMPTY: PsqUopMeta = PsqUopMeta {
    live: false,
    vsq_id: 0,
    vsq_pos: 0,
    ns_ls_elem_resv: 0,
    ps_ls_elem_latched: 0,
    addr_arrived_cnt: 0,
    sta_done: false,
    zero_part: false,
    cancelled: false,
    replay_freed: false,
    can_wb: false,
    ordered: false,
    barrier: false,
    is_release: false,
    lq_snap_pos: 0,
    link_head: PSQ_IDX_NONE,
    link_tail: PSQ_IDX_NONE,
    valid_addr_cnt: 0,
    data_valid_cnt: 0,
    raw_settled_cnt: 0,
    has_exception: false,
    addr_rdy: false,
    data_rdy: false,
    raw_rdy: false,
    may_duplicate: false,
};

/// One queued range in `state_redirect_clean[tid]` (PSQ §2/§3.7, LSQ-35).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqRedirectRange {
    pub valid: bool,
    pub lo: u64,
    pub cursor: u64,
    pub hi: u64,
}

pub const PSQ_REDIRECT_RANGE_EMPTY: PsqRedirectRange = PsqRedirectRange {
    valid: false,
    lo: 0,
    cursor: 0,
    hi: 0,
};

/// Chunked window-cancel state per thread (PSQ §2/§3.1, LSQ-37/67).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqWindowCancelState {
    pub mask: EntryMask,
    pub valid: bool,
    pub lo: u64,
    pub cursor: u64,
    pub hi: u64,
    pub node_cursor: u32,
}

pub const PSQ_WINDOW_CANCEL_EMPTY: PsqWindowCancelState = PsqWindowCancelState {
    mask: ENTRY_MASK_EMPTY,
    valid: false,
    lo: 0,
    cursor: 0,
    hi: 0,
    node_cursor: PSQ_IDX_NONE,
};

/// Interlocked detached tail free cursor for > PsqCleanNodesPerCycle replay-free chains (LSQ-84/90).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqDetachedCursor {
    pub valid: bool,
    pub tid: usize,
    pub vsq_pos: u64,
    pub node: u32,
    pub remaining_nodes: usize,
}

pub const PSQ_DETACHED_CURSOR_EMPTY: PsqDetachedCursor = PsqDetachedCursor {
    valid: false,
    tid: 0,
    vsq_pos: 0,
    node: PSQ_IDX_NONE,
    remaining_nodes: 0,
};

/// Two-cycle s0->s1 victim presearch register (PSQ §3.1, LSQ-29).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqPresearchState {
    pub valid: bool,
    pub tid: usize,
    pub w_pos: u64,
    pub mask: EntryMask,
    pub rescanned: bool,
}

pub const PSQ_PRESEARCH_STATE_EMPTY: PsqPresearchState = PsqPresearchState {
    valid: false,
    tid: 0,
    w_pos: 0,
    mask: ENTRY_MASK_EMPTY,
    rescanned: false,
};

/// STA s0 presearch request (PSQ §3.1, LSQ-29).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqPresearchS0Req {
    pub tid: usize,
    pub waiting_vsq_pos: u64,
    pub remaining_cflows: usize,
}

/// Identity-only §3.9 preselection register (PSQ §2/§3.9, LSQ-36).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqPreselectCandidate {
    pub valid: bool,
    pub ps_idx: usize,
    pub tid: usize,
    pub vsq_id: u32,
    pub alloc_gen: u8,
}

pub const PSQ_PRESELECT_CANDIDATE_EMPTY: PsqPreselectCandidate = PsqPreselectCandidate {
    valid: false,
    ps_idx: 0,
    tid: 0,
    vsq_id: 0,
    alloc_gen: 0,
};

/// Optional VSQ walk hints (dealloc clamp & O(1) marked-range jump, PSQ §3.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PsqVsqWalkHints<const NT: usize = 1> {
    pub dealloc_ptr: [u64; NT],
    pub enq_ptr: [u64; NT],
    pub marked_valid: [bool; NT],
    pub marked_lo: [u64; NT],
    pub marked_hi: [u64; NT],
}

/// One slot in the 16-entry global store TLB transaction table (PSQ §2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TlbTxnSlot {
    pub pending: bool,
    pub entry_driven: bool,
    pub tid: usize,
    pub vsq_id: u32,
    pub ps_idx: usize,
}

pub const TLB_TXN_SLOT_EMPTY: TlbTxnSlot = TlbTxnSlot {
    pending: false,
    entry_driven: false,
    tid: 0,
    vsq_id: 0,
    ps_idx: 0,
};

/// One record in the direct-indexed global `outstanding_beats[tag]` table (PSQ §2, §3.5, LSQ-87/93):
/// XOR-folded PA (`ppn_hi` + `page_offset` + `fwd_hash`), 2-bit `atomic_kind`, `chunk_present`,
/// and NO `byte_present[64]` (-5,120b at parity).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct OutstandingBeat {
    pub valid: bool,
    pub tid: usize,
    pub vsq_id: u32,
    pub vsq_pos: u64,
    pub atomic_kind: u8,
    pub ppn_hi: u32,
    pub page_offset: u16,
    pub fwd_hash: u16,
    pub chunk_present: u8,
    pub memory_type: u8,
    pub cbo_class: u8,
    pub fault_priv: u8,
    /// Drain-issue identity: accept pops this entry (section 3.5 pop-on-accept).
    pub ps_idx: usize,
    pub alloc_gen: u8,
}

pub const OUTSTANDING_BEAT_EMPTY: OutstandingBeat = OutstandingBeat {
    valid: false,
    tid: 0,
    vsq_id: 0,
    vsq_pos: 0,
    atomic_kind: ATOMIC_KIND_NONE,
    ppn_hi: 0,
    page_offset: 0,
    fwd_hash: 0,
    chunk_present: 0,
    memory_type: MEM_TYPE_CACHEABLE,
    cbo_class: CBO_NONE,
    fault_priv: 0,
    ps_idx: 0,
    alloc_gen: 0,
};

/// One `(slot, alloc_gen)` pair in the 3-stage `settle_record` delay lines (PSQ §2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SettlePair {
    pub valid: bool,
    pub slot: usize,
    pub alloc_gen: u8,
}

pub const SETTLE_PAIR_EMPTY: SettlePair = SettlePair {
    valid: false,
    slot: 0,
    alloc_gen: 0,
};

// ---- Callee request/response types (PSQ §1.1, §1.2) ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqReserveItem {
    pub vsq_id: u32,
    pub vsq_pos: u64,
    pub ns_ls_elem: u8,
    pub ordered: bool,
    pub barrier: bool,
    pub is_release: bool,
    pub lq_snap_pos: u64,
}

pub const PSQ_RESERVE_ITEM_EMPTY: PsqReserveItem = PsqReserveItem {
    vsq_id: 0,
    vsq_pos: 0,
    ns_ls_elem: 0,
    ordered: false,
    barrier: false,
    is_release: false,
    lq_snap_pos: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqReserveCreditsReq {
    pub tid: usize,
    pub len: usize,
    pub items: [PsqReserveItem; STORE_INSERT_PORTS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqAllocTlbTxnReq {
    pub tid: usize,
    pub vsq_id: u32,
    pub is_frag1: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqWriteAddrReq {
    pub tid: usize,
    pub vsq_id: u32,
    pub vsq_pos: u64,
    pub ns_ls_elem: u8,
    /// Actual cflow count for this uop (`psLsElem`), latched on `is_release_call`.
    pub ps_ls_elem: u8,
    /// True on the one call that triggers STA release + `sta_done` + `psLsElem_latched`.
    pub is_release_call: bool,
    pub vaddr: u64,
    pub line_paddr: u64,
    pub bank_map: [BankByteEntry; VLENB],
    pub bank_to_reg: [u8; VLENB],
    pub elem_set: [u8; MAX_FLOW_NUM],
    /// 64-bit bank-indexed local element ordinals (LSQ-100/106/115).
    pub bank_to_elem: u64,
    pub size: u8,
    pub memory_type: u8,
    pub has_exception: bool,
    pub nack: bool,
    pub cbo_class: u8,
    pub is_sc: bool,
    pub is_atom_w: bool,
    pub force_virt: bool,
    pub priv_mode: u8,
    /// Uop may-duplicate shape bit (INDEXED/STRIDED, PSQ §1.1/§2, LSQ-55).
    pub may_duplicate: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqWriteAddrResp {
    pub ok: bool,
    pub ps_idx: u32,
    pub free_list_empty: bool,
    /// Allocation generation the reserved slot takes at commit;
    /// per-cflow/resolve `write_data` presents it back so a
    /// stale write onto a recycled slot drops (DEV2 (2)).
    pub alloc_gen: u8,
    /// Park-reused allocation (StoreUnit section 3.1a):
    /// parked bytes consumed in place, entry takes no
    /// element-set write; the set returns here for the
    /// vstd reuse latch.
    pub park_reused: bool,
    /// 64-bit bank-indexed local element ordinals returned on park reuse (LSQ-100/106/115).
    pub reuse_bank_to_elem: u64,
    /// True when bank write-grant budget (3W/bank) denied this call (not free_list_empty, LSQ-84).
    pub bank_stalled: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqWriteDataReq {
    pub tid: usize,
    pub form: u8,
    /// `ps_idx` for `WD_FORM_CFLOW`/`WD_FORM_RESOLVE`; `vsq_pos` for `WD_FORM_PARK`/`WD_FORM_VEC_UOP`.
    pub entry_or_vsq: usize,
    pub vsq_id: u32,
    /// Owner incarnation: cflow/resolve writes land only on an
    /// entry whose `vsq_pos` and `alloc_gen` both match.
    pub vsq_pos: u64,
    pub alloc_gen: u8,
    pub byte_lanes: u16,
    pub data: [u8; VLENB],
    pub sc_outcome: u8,
    pub amo_is_capture: bool,
    pub cbo_zero: bool,
    /// When true on WD_FORM_PARK, gates off redundant 128b raw vector park payload write (LSQ-99).
    pub is_vec_park: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqReplaySearchReq {
    pub tid: usize,
    pub waiting_vsq_pos: u64,
    pub waiting_vsq_id: u32,
    /// True if triggered by a Nacked early-form park (cancels park instead of W34 self-replay).
    pub from_park: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqReplaySearchResp {
    pub found: bool,
    pub victim_vsq_id: u32,
    pub victim_vsq_pos: u64,
    /// True when interlocked on an active detached_free_cursor (LSQ-84).
    pub interlocked: bool,
    /// True when s0->s1 presearch recheck failed on first attempt and requests 1 rescan (LSQ-29).
    pub rescan_needed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqFwdQueryItem {
    pub valid: bool,
    pub tid: usize,
    pub slot: usize,
    pub line_paddr: u64,
    pub byte_set: u64,
    pub sq_snap: u32,
    /// Published visibility frontier key for `tid` at query
    /// issue (Parent stamps it; PSQ §3.3 rule 1 exception).
    /// Min-1 form: the holding entry key is `visibility + 1`
    /// in ring age-key space.
    pub visibility: u32,
    pub memory_type: u8,
    pub pair_vsq_ref_valid: bool,
    pub pair_vsq_ref: u32,
    /// Load age key for s3 pre-pin 2R3W bank arbitration (LSQ-95).
    pub lq_idx: u32,
}

pub const PSQ_FWD_QUERY_ITEM_EMPTY: PsqFwdQueryItem = PsqFwdQueryItem {
    valid: false,
    tid: 0,
    slot: 0,
    line_paddr: 0,
    byte_set: 0,
    sq_snap: 0,
    visibility: 0,
    memory_type: MEM_TYPE_CACHEABLE,
    pair_vsq_ref_valid: false,
    pair_vsq_ref: 0,
    lq_idx: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqForwardQueryReq {
    pub len: usize,
    pub reqs: [PsqFwdQueryItem; LOAD_PORTS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqForwardResp {
    pub valid: bool,
    pub outcome: u8,
    pub data: [u8; VLENB],
    pub mask: u64,
    pub block_ref: u32,
    /// True for beat/waiting-victim snapshot incomplete -> LRQ C_SMF_SNAP (LSQ-69).
    pub is_snap: bool,
    /// True when s3 pre-pin 2R3W bank arbitration denied this lane -> LRQ C_PSQ_BANK (LSQ-95).
    pub is_psq_bank: bool,
    /// Pinned winner PSQ slot (valid when outcome == FWD_OUT_HIT, read at s4).
    pub winner_ps_idx: u32,
}

pub const PSQ_FWD_RESP_EMPTY: PsqForwardResp = PsqForwardResp {
    valid: false,
    outcome: FWD_OUT_MISS,
    data: [0; VLENB],
    mask: 0,
    block_ref: 0,
    is_snap: false,
    is_psq_bank: false,
    winner_ps_idx: PSQ_IDX_NONE,
};

/// Stage-1 `forward_prefilter` request item (LoadUnit s1, PSQ §1.1/§3.3, LSQ-44/63).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqFwdPrefilterItem {
    pub valid: bool,
    pub tid: usize,
    pub slot: usize,
    /// Virtual/physical line offset bits [11:6] (0..63).
    pub line_offset: u8,
    /// 8-bit chunk summary of query byte set.
    pub chunk_mask: u8,
}

pub const PSQ_FWD_PREFILTER_ITEM_EMPTY: PsqFwdPrefilterItem = PsqFwdPrefilterItem {
    valid: false,
    tid: 0,
    slot: 0,
    line_offset: 0,
    chunk_mask: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqFwdPrefilterReq {
    pub len: usize,
    pub reqs: [PsqFwdPrefilterItem; LOAD_PORTS],
}

/// Stage-4 direct-indexed winner data readout response (aligned with L1D C4, LSQ-64/95).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqForwardS4Resp {
    pub valid: bool,
    pub outcome: u8,
    pub data: [u8; VLENB],
    pub mask: u64,
    pub block_ref: u32,
    pub is_snap: bool,
    pub is_psq_bank: bool,
    pub winner_ps_idx: u32,
}

pub const PSQ_FWD_S4_RESP_EMPTY: PsqForwardS4Resp = PsqForwardS4Resp {
    valid: false,
    outcome: FWD_OUT_MISS,
    data: [0; VLENB],
    mask: 0,
    block_ref: 0,
    is_snap: false,
    is_psq_bank: false,
    winner_ps_idx: PSQ_IDX_NONE,
};

/// Per-load-slot staged forwarding pipeline record (`s1` -> `s2` -> `s3` -> `s4`, PSQ §2/§3.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqFwdSlotState {
    pub s1_valid: bool,
    pub s1_entry_mask: EntryMask,
    pub s1_beat_mask: EntryMask,
    pub s2_active: bool,
    pub s2_query: PsqFwdQueryItem,
    pub s2_remaining_mask: EntryMask,
    pub s2_batch_mask: EntryMask,
    pub s2_batch_valid: bool,
    pub conflict_replay: bool,
    // Metadata accumulator across multi-batch overflow (zero VLEN data stored).
    pub acc_found: bool,
    pub acc_class: u8,
    pub acc_ps_idx: usize,
    pub acc_vsq_id: u32,
    pub acc_vsq_pos: u64,
    pub acc_full_cover: bool,
    pub acc_full_cover_cnt: usize,
    pub acc_data_valid: bool,
    pub acc_cbo_zero: bool,
    pub acc_sc_pending: bool,
    pub acc_sc_failed: bool,
    // s3 -> s4 pinned winner handoff
    pub s3_settled: bool,
    pub s3_outcome: u8,
    pub s3_block_ref: u32,
    pub s3_is_snap: bool,
    pub s3_is_psq_bank: bool,
    pub s3_mask: u64,
    pub winner_ps_idx: usize,
    pub winner_cbo_zero: bool,
    pub winner_pin: bool,
}

pub const PSQ_FWD_SLOT_STATE_EMPTY: PsqFwdSlotState = PsqFwdSlotState {
    s1_valid: false,
    s1_entry_mask: ENTRY_MASK_EMPTY,
    s1_beat_mask: ENTRY_MASK_EMPTY,
    s2_active: false,
    s2_query: PSQ_FWD_QUERY_ITEM_EMPTY,
    s2_remaining_mask: ENTRY_MASK_EMPTY,
    s2_batch_mask: ENTRY_MASK_EMPTY,
    s2_batch_valid: false,
    conflict_replay: false,
    acc_found: false,
    acc_class: 0,
    acc_ps_idx: 0,
    acc_vsq_id: 0,
    acc_vsq_pos: 0,
    acc_full_cover: false,
    acc_full_cover_cnt: 0,
    acc_data_valid: false,
    acc_cbo_zero: false,
    acc_sc_pending: false,
    acc_sc_failed: false,
    s3_settled: false,
    s3_outcome: FWD_OUT_MISS,
    s3_block_ref: 0,
    s3_is_snap: false,
    s3_is_psq_bank: false,
    s3_mask: 0,
    winner_ps_idx: 0,
    winner_cbo_zero: false,
    winner_pin: false,
};

/// 1-cycle-ahead 64-bit VStd `elem_set` prefetch request (PSQ §2/§3.3, LSQ-84/95).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqVstdPrefetchReq {
    pub valid: bool,
    pub tid: usize,
    pub vsq_pos: u64,
    pub ps_idx: usize,
    pub alloc_gen: u8,
}

pub const PSQ_VSTD_PREFETCH_EMPTY: PsqVstdPrefetchReq = PsqVstdPrefetchReq {
    valid: false,
    tid: 0,
    vsq_pos: 0,
    ps_idx: 0,
    alloc_gen: 0,
};

/// Held 1-cycle-ahead VStd routing operand latch (invalidated on replay/cancel, LSQ-84/95).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqVstdLatchState {
    pub valid: bool,
    pub tid: usize,
    pub vsq_pos: u64,
    pub ps_idx: usize,
    pub alloc_gen: u8,
    pub elem_set: [u8; MAX_FLOW_NUM],
    pub bank_to_elem: u64,
}

pub const PSQ_VSTD_LATCH_EMPTY: PsqVstdLatchState = PsqVstdLatchState {
    valid: false,
    tid: 0,
    vsq_pos: 0,
    ps_idx: 0,
    alloc_gen: 0,
    elem_set: [0; MAX_FLOW_NUM],
    bank_to_elem: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqSetCanWbReq {
    pub tid: usize,
    pub len: usize,
    pub positions: [u64; 16],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqRedirectCleanReq {
    pub tid: usize,
    pub vsq_snap_pos: u64,
}

pub const PSQ_REDIRECT_CLEAN_EMPTY: PsqRedirectCleanReq = PsqRedirectCleanReq {
    tid: 0,
    vsq_snap_pos: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqUopKey {
    pub tid: usize,
    pub vsq_pos: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqDcacheRespIn {
    pub tag_idx: usize,
    pub fault: u16,
    pub exok: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqTlbRespIn {
    pub tlb_hint: u32,
    pub line_paddr: u64,
    pub memory_type: u8,
    pub fault: bool,
    pub nack: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqSettlePulsesIn {
    pub sta_pulse: bool,
    pub deferred_pulse: bool,
}

// ---- Outbound caller payloads (PSQ §1.3, §3.5, §3.9) ----

/// E3 store PA drain request (`dcache_store_pa_req`, Block §3.1, PSQ §1.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqDrainPaReq {
    pub valid: bool,
    pub tid: usize,
    pub vsq_pos: u64,
    pub phys_addr: u64,
    pub size: u8,
    pub beat: CflowBeat,
    pub cbo_type: u8,
    pub idx: usize, // outstanding_beats tag
    pub is_frag1: bool,
    pub memory_type: u8,
    pub excl: bool,
    pub barrier: bool,
    /// Per-hart order position, stamped by the Parent (the
    /// one order allocator) at emission to the core bridge;
    /// 0 in the PSQ latch before that stamp.
    pub order: u64,
}

pub const PSQ_DRAIN_PA_REQ_EMPTY: PsqDrainPaReq = PsqDrainPaReq {
    valid: false,
    tid: 0,
    vsq_pos: 0,
    phys_addr: 0,
    size: 0,
    beat: CFLOW_BEAT_EMPTY,
    cbo_type: CBO_NONE,
    idx: 0,
    is_frag1: false,
    memory_type: MEM_TYPE_CACHEABLE,
    excl: false,
    barrier: false,
    order: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PsqUopDrainedOut<const NT: usize = 1> {
    pub len: usize,
    pub items: [PsqUopKey; NT],
}

/// W36/W37 `resp_pending` set/clear event (Parent §1.2b):
/// set on each accepted drain beat, clear at the entry's
/// last outstanding response (PSQ §3.5). Parent routes it
/// to VSQ `set_resp_pending` / `clear_resp_pending`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqRespPendingOut {
    pub valid: bool,
    pub tid: usize,
    pub vsq_pos: u64,
    pub set: bool,
}

pub const PSQ_RESP_PENDING_EMPTY: PsqRespPendingOut = PsqRespPendingOut {
    valid: false,
    tid: 0,
    vsq_pos: 0,
    set: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PsqRespPendingQueue {
    pub len: usize,
    pub items: [PsqRespPendingOut; 8],
}

pub const PSQ_RESP_PENDING_QUEUE_EMPTY: PsqRespPendingQueue = PsqRespPendingQueue {
    len: 0,
    items: [PSQ_RESP_PENDING_EMPTY; 8],
};

/// DEV2-S3 staged-output skid depth: producer rate is
/// 1/cycle per channel and the emit rate is 1/cycle, so the
/// queue absorbs a downstream stall burst; producers block
/// (reissue/drain) or assert (fault/verdict) at full, never
/// overwrite an unsent payload.
pub const PSQ_STAGED_Q_DEPTH: usize = 8;

macro_rules! psq_staged_queue {
    ($name:ident, $empty:ident, $item:ty, $item_empty:expr) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
        pub struct $name {
            pub len: usize,
            pub items: [$item; PSQ_STAGED_Q_DEPTH],
        }
        pub const $empty: $name = $name {
            len: 0,
            items: [$item_empty; PSQ_STAGED_Q_DEPTH],
        };
    };
}
psq_staged_queue!(PsqDrainPaQueue, PSQ_DRAIN_PA_QUEUE_EMPTY, PsqDrainPaReq, PSQ_DRAIN_PA_REQ_EMPTY);
psq_staged_queue!(PsqReissueQueue, PSQ_REISSUE_QUEUE_EMPTY, PsqReissueTlbOut, PSQ_REISSUE_TLB_EMPTY);
psq_staged_queue!(PsqDeferredQueue, PSQ_DEFERRED_QUEUE_EMPTY, PsqDeferredRawOut, PSQ_DEFERRED_RAW_EMPTY);
psq_staged_queue!(PsqAsyncFaultQueue, PSQ_ASYNC_FAULT_QUEUE_EMPTY, PsqAsyncFaultOut, PSQ_ASYNC_FAULT_EMPTY);
psq_staged_queue!(PsqNcScQueue, PSQ_NC_SC_QUEUE_EMPTY, PsqNcScVerdictOut, PSQ_NC_SC_VERDICT_EMPTY);

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PsqUopDrainedQueue<const NT: usize = 1> {
    pub len: usize,
    pub items: [PsqUopDrainedOut<NT>; 4],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqReissueTlbOut {
    pub valid: bool,
    pub tid: usize,
    pub vsq_id: u32,
    pub vaddr: u64,
    pub cmd: u8,
    pub tlb_hint: u32,
    pub force_virt: bool,
}

pub const PSQ_REISSUE_TLB_EMPTY: PsqReissueTlbOut = PsqReissueTlbOut {
    valid: false,
    tid: 0,
    vsq_id: 0,
    vaddr: 0,
    cmd: CMD_ST,
    tlb_hint: PSQ_TLB_TXN_NONE,
    force_virt: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqDeferredRawOut {
    pub valid: bool,
    pub tid: usize,
    pub vsq_id: u32,
    pub line_paddr: u64,
    pub byte_present: u64,
}

pub const PSQ_DEFERRED_RAW_EMPTY: PsqDeferredRawOut = PsqDeferredRawOut {
    valid: false,
    tid: 0,
    vsq_id: 0,
    line_paddr: 0,
    byte_present: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqAsyncFaultOut {
    pub valid: bool,
    pub tid: usize,
    pub fault_type: u8,
    pub addr: u64,
    pub priv_mode: u8,
}

pub const PSQ_ASYNC_FAULT_EMPTY: PsqAsyncFaultOut = PsqAsyncFaultOut {
    valid: false,
    tid: 0,
    fault_type: ASYNC_FAULT_NC_STORE_COMP,
    addr: 0,
    priv_mode: 0,
};

/// Live head PSQ entry snapshot for Parent SC verdict poll & AMO RMW resolution (S2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqFrontiers {
    /// Exclusive first-unproven `F` age keys (PSQ §3.8, LSQ-49):
    /// snapshot test `is_not_before(F, S)`, named-store test `is_after(F, X)`.
    pub st_addr_ready: u32,
    pub data_ready: u32,
    pub drain: u32,
    pub visibility: u32,
    pub resp_frontier: u32,
    pub st_addr_ready_pos: u64,
    pub data_ready_pos: u64,
    pub drain_pos: u64,
    pub visibility_pos: u64,
    pub resp_frontier_pos: u64,
    pub tip_pos: u64,
    pub sq_empty: bool,
    pub retire_ready_pos: u64,
    pub psq_cmt_ptr: u64,
    pub stores_to_wb: usize,
    /// True while PSQ §3.5a ordered-store bypass is draining for this thread (ORed into `has_stores_to_wb`, LSQ-89).
    pub ord_bypass_draining: bool,
}

/// PSQ §3.5a `ord_bypass` beat request (1 beat/cycle, excluded from `state_stores_to_wb` decrement, LSQ-51/72/94).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqOrdBypassReq {
    pub valid: bool,
    pub tid: usize,
    pub vsq_id: u32,
    pub line_paddr: u64,
    pub byte_mask: u16,
    pub data: [u8; VLENB],
    pub memory_type: u8,
    pub is_last_beat: bool,
}

pub const PSQ_ORD_BYPASS_EMPTY: PsqOrdBypassReq = PsqOrdBypassReq {
    valid: false,
    tid: 0,
    vsq_id: 0,
    line_paddr: 0,
    byte_mask: 0,
    data: [0; VLENB],
    memory_type: 0,
    is_last_beat: false,
};

pub const PSQ_FRONTIERS_EMPTY: PsqFrontiers = PsqFrontiers {
    st_addr_ready: 0,
    data_ready: 0,
    drain: 0,
    visibility: 0,
    resp_frontier: 0,
    st_addr_ready_pos: 0,
    data_ready_pos: 0,
    drain_pos: 0,
    visibility_pos: 0,
    resp_frontier_pos: 0,
    tip_pos: 0,
    sq_empty: true,
    retire_ready_pos: 0,
    psq_cmt_ptr: 0,
    stores_to_wb: 0,
    ord_bypass_draining: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqUopEntryInfo {
    pub valid: bool,
    pub ps_idx: usize,
    pub alloc_gen: u8,
    pub addr_valid: bool,
    pub data_arrived: bool,
    pub line_paddr: u64,
    pub memory_type: u8,
    pub size: u8,
    pub rs2_data: u64,
    pub is_sc: bool,
    pub is_atom_w: bool,
}

pub const PSQ_UOP_ENTRY_INFO_EMPTY: PsqUopEntryInfo = PsqUopEntryInfo {
    valid: false,
    ps_idx: 0,
    alloc_gen: 0,
    addr_valid: false,
    data_arrived: false,
    line_paddr: 0,
    memory_type: MEM_TYPE_CACHEABLE,
    size: 0,
    rs2_data: 0,
    is_sc: false,
    is_atom_w: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PsqNcScVerdictOut {
    pub valid: bool,
    pub tid: usize,
    pub vsq_pos: u64,
    pub exok: bool,
}

pub const PSQ_NC_SC_VERDICT_EMPTY: PsqNcScVerdictOut = PsqNcScVerdictOut {
    valid: false,
    tid: 0,
    vsq_pos: 0,
    exok: false,
};

/// PhysicalStoreQueueCL: `PSQ_SZ` physical cflow entries, `VSQ_SZ` uop metadata slots, `NT` threads.
/// One chain node for per-cflow STD routing (StoreUnit
/// section 3.5 #2): link order, entry identity and the
/// byte routing maps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PsqChainItem {
    pub ps_idx: usize,
    pub alloc_gen: u8,
    pub bank_map: [BankByteEntry; VLENB],
    pub bank_to_reg: [u8; VLENB],
}

pub const PSQ_CHAIN_ITEM_EMPTY: PsqChainItem = PsqChainItem {
    ps_idx: 0,
    alloc_gen: 0,
    bank_map: [BANK_BYTE_EMPTY; VLENB],
    bank_to_reg: [0; VLENB],
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PsqChainOut {
    pub len: usize,
    pub items: [PsqChainItem; MAX_FLOW_NUM],
}

pub const PSQ_CHAIN_OUT_EMPTY: PsqChainOut = PsqChainOut {
    len: 0,
    items: [PSQ_CHAIN_ITEM_EMPTY; MAX_FLOW_NUM],
};

#[cl_component]
pub struct PhysicalStoreQueueCL<
    const PSQ_SZ: usize = 16,
    const ORB_SZ: usize = 8,
    const VSQ_SZ: usize = 32,
    const NT: usize = 1,
> {
    #[state(default = [PSQ_ENTRY_EMPTY; PSQ_SZ])]
    pub entries: [PsqEntry; PSQ_SZ],
    #[state(default = [PSQ_UOP_META_EMPTY; VSQ_SZ])]
    pub uop_meta: [PsqUopMeta; VSQ_SZ],
    #[state(default = [PSQ_BANK_FL_BOOT; PSQ_BANKS])]
    pub bank_free_lists: [FreeListState<PSQ_BANK_MAX_CAP>; PSQ_BANKS],
    #[state(default = 0)]
    pub alloc_bank_rr: usize,

    // Dual monotonic response-tracking planes (PSQ §2/§3.5, LSQ-66/79):
    // separate arrays so accept and response never share write ports.
    #[state(default = [0; VSQ_SZ])]
    pub beats_accepted: [u8; VSQ_SZ],
    #[state(default = [0; VSQ_SZ])]
    pub beats_responded: [u8; VSQ_SZ],
    #[state(default = [false; VSQ_SZ])]
    pub resp_sealed: [bool; VSQ_SZ],

    // Stored chunked exclusive-F frontier pointers (PSQ §3.8, LSQ-49/67/79).
    #[state(default = [0; NT])]
    pub state_frontier_st_addr: [u64; NT],
    #[state(default = [0; NT])]
    pub state_frontier_data: [u64; NT],
    #[state(default = [0; NT])]
    pub state_frontier_drain: [u64; NT],
    #[state(default = [0; NT])]
    pub state_frontier_vis: [u64; NT],
    #[state(default = [0; NT])]
    pub state_frontier_retire: [u64; NT],
    #[state(default = [0; NT])]
    pub state_frontier_resp: [u64; NT],
    #[state(default = [0; NT])]
    pub state_psq_cmt_ptr: [u64; NT],
    #[state(default = [0; NT])]
    pub state_dealloc_ptr: [u64; NT],
    #[state(default = [0; NT])]
    pub state_enq_ptr: [u64; NT],
    #[state(default = [false; NT])]
    pub state_marked_valid: [bool; NT],
    #[state(default = [0; NT])]
    pub state_marked_lo: [u64; NT],
    #[state(default = [0; NT])]
    pub state_marked_hi: [u64; NT],

    // Chunked redirect_clean, window_cancel & interlocked detached_free_cursor (LSQ-35/37/67/84/90).
    #[state(default = [[PSQ_REDIRECT_RANGE_EMPTY; PSQ_REDIR_Q_DEPTH]; NT])]
    pub state_redirect_clean: [[PsqRedirectRange; PSQ_REDIR_Q_DEPTH]; NT],
    #[state(default = [PSQ_IDX_NONE; NT])]
    pub clean_node_cursor: [u32; NT],
    #[state(default = [PSQ_WINDOW_CANCEL_EMPTY; NT])]
    pub state_window_cancel: [PsqWindowCancelState; NT],
    #[state(default = PSQ_DETACHED_CURSOR_EMPTY)]
    pub detached_free_cursor: PsqDetachedCursor,
    /// Physical-free credit debt held by detached_free_cursor (outstanding + detached_debt + free_credits == PSQCredits).
    #[state(default = 0)]
    pub detached_debt: usize,
    /// Observability counter for W34 replay_free fires (victim, self-replay, window-cancel arrival).
    #[state(default = 0)]
    pub replay_free_fires: u64,

    // Two-cycle s0->s1 victim presearch & §3.9 preselection registers (LSQ-29, LSQ-36).
    #[state(default = PSQ_PRESEARCH_STATE_EMPTY)]
    pub state_presearch: PsqPresearchState,
    #[state(default = PSQ_PRESELECT_CANDIDATE_EMPTY)]
    pub state_reissue_candidate: PsqPreselectCandidate,
    #[state(default = [PSQ_PRESELECT_CANDIDATE_EMPTY; DEFERRED_FIRE_PORTS])]
    pub state_deferred_candidate: [PsqPreselectCandidate; DEFERRED_FIRE_PORTS],
    #[state(default = 0)]
    pub deferred_rr_tid: usize,

    // Credit accounting & over-reserve cap (PSQ §2, §3.0).
    #[state(default = 0)]
    pub free_credits: usize,
    #[state(default = [0; NT])]
    pub outstanding_credits: [usize; NT],
    #[state(default = 0)]
    pub eorn: usize,
    #[state(default = [0; NT])]
    pub psq_resv_ptr: [u64; NT],
    #[state(default = true)]
    boot: bool,

    // TLB transaction table (16 slots global) & outstanding beats (`PSQ_SZ` slots).
    #[state(default = [TLB_TXN_SLOT_EMPTY; TLB_TXN_SLOTS])]
    pub tlb_txn: [TlbTxnSlot; TLB_TXN_SLOTS],
    /// tlb_txn allocation cursor: allocation scans from here,
    /// so a just-freed slot is the last reused and a stale
    /// duplicate answer cannot alias the next incarnation.
    #[state(default = 0)]
    pub tlb_txn_cursor: usize,
    #[state(default = [OUTSTANDING_BEAT_EMPTY; PSQ_SZ])]
    pub outstanding_beats: [OutstandingBeat; PSQ_SZ],

    // settle_record delay lines (PSQ section 2): two 3-stage
    // lines, STA and deferred RAW. A pair pushed at the
    // presenting write_addr / deferred fire leaves after the
    // third stage (fire + 3).
    #[state(default = [[SETTLE_PAIR_EMPTY; PSQ_STA_PORTS]; 3])]
    pub settle_sta_pipe: [[SettlePair; PSQ_STA_PORTS]; 3],
    /// Deferred settle pairs held FIFO until the RAW
    /// deferred pulse (DEV2-S3): the merged presentation may
    /// queue in Parent, so a fixed delay line would settle
    /// the wrong pair; pulses arrive in presentation order.
    #[state(default = [SETTLE_PAIR_EMPTY; 8])]
    pub settle_def_q: [SettlePair; 8],
    #[state(default = 0)]
    pub settle_def_q_len: usize,
    /// Entry-driven re-issue round-robin thread cursor
    /// (PSQ section 3.9 arbitration form).
    #[state(default = 0)]
    pub reissue_rr_tid: usize,


    // Forwarding response buffer (legacy s2 -> s3) + 4-stage s1..s4 pipeline & 2R3W bank schedule (LSQ-44/64/84/95).
    #[state(default = [PSQ_FWD_RESP_EMPTY; LOAD_PORTS])]
    pub fwd_resp_buf: [PsqForwardResp; LOAD_PORTS],
    #[state(default = [PSQ_FWD_SLOT_STATE_EMPTY; LOAD_PORTS])]
    pub fwd_slots: [PsqFwdSlotState; LOAD_PORTS],
    #[state(default = [PSQ_FWD_S4_RESP_EMPTY; LOAD_PORTS])]
    pub fwd_s4_buf: [PsqForwardS4Resp; LOAD_PORTS],
    #[state(default = 0)]
    pub fwd_bank_rr_tid: usize,
    /// Per-bank 3-bit saturating drain/VStd denial counter, 1-cycle-ahead reservation & turn toggle (LSQ-84/95).
    #[state(default = [0; PSQ_BANKS])]
    pub drain_deny_cnt: [u8; PSQ_BANKS],
    #[state(default = [false; PSQ_BANKS])]
    pub drain_reserve_bank: [bool; PSQ_BANKS],
    /// False = drain turn, true = VStd 1-cycle-ahead turn; toggles on capture.
    #[state(default = [false; PSQ_BANKS])]
    pub bg_read_turn: [bool; PSQ_BANKS],
    /// Sticky 1b protected-write flags & contested turn toggle (LSQ-116/122/129/134).
    #[state(default = [false; PSQ_BANKS])]
    pub vstd_write_aged: [bool; PSQ_BANKS],
    #[state(default = false)]
    pub pair_write_aged: bool,
    #[state(default = false)]
    pub protected_turn: bool,
    /// Held 1-cycle-ahead VStd `elem_set` prefetch request & captured 64b operand latch (LSQ-84/95).
    #[state(default = PSQ_VSTD_PREFETCH_EMPTY)]
    pub pending_vstd_req_hold: PsqVstdPrefetchReq,
    #[state(default = PSQ_VSTD_LATCH_EMPTY)]
    pub state_vstd_latch: PsqVstdLatchState,
    #[state(default = 0)]
    pub drain_rr_last: usize,
    /// Registered load-writeback position per thread for
    /// the rl drain gate (section 3.5); Parent pushes the
    /// VLQ position every cycle, gate reads the register.
    #[state(default = [0; NT])]
    pub ld_wb_pos: [u64; NT],
    #[state(default = 0)]
    pub stores_in_flight: usize,
    /// DEV3-S9 PSQ §3.5a `ord_bypass` draining state per thread (ORed into `has_stores_to_wb`, never decrements `stores_to_wb`).
    #[state(default = [false; NT])]
    pub ord_bypass_draining: [bool; NT],
    #[state(default = PSQ_ORD_BYPASS_EMPTY)]
    pub ord_bypass_inflight: PsqOrdBypassReq,
    #[state(default = 0)]
    pub ord_bypass_beats_drained: u32,

    // Staged outbound notifications emitted in #[once]
    // (DEV2-S3 skid queues: never overwrite unsent).
    #[state(default = PSQ_DRAIN_PA_QUEUE_EMPTY)]
    staged_drain_pa: PsqDrainPaQueue,
    #[next]
    staged_drain_pa_next: Next<PsqDrainPaQueue>,

    #[state(default = PsqUopDrainedQueue { len: 0, items: [PsqUopDrainedOut { len: 0, items: [PsqUopKey { tid: 0, vsq_pos: 0 }; NT] }; 4] })]
    staged_uop_drained: PsqUopDrainedQueue<NT>,
    #[next]
    staged_uop_drained_next: Next<PsqUopDrainedQueue<NT>>,

    #[state(default = PSQ_REISSUE_QUEUE_EMPTY)]
    staged_reissue_tlb: PsqReissueQueue,
    #[next]
    staged_reissue_tlb_next: Next<PsqReissueQueue>,

    #[state(default = PSQ_DEFERRED_QUEUE_EMPTY)]
    staged_deferred_raw: PsqDeferredQueue,
    #[next]
    staged_deferred_raw_next: Next<PsqDeferredQueue>,

    #[state(default = PSQ_ASYNC_FAULT_QUEUE_EMPTY)]
    staged_async_fault: PsqAsyncFaultQueue,
    #[next]
    staged_async_fault_next: Next<PsqAsyncFaultQueue>,

    #[state(default = PSQ_NC_SC_QUEUE_EMPTY)]
    staged_nc_sc_verdict: PsqNcScQueue,
    #[next]
    staged_nc_sc_verdict_next: Next<PsqNcScQueue>,

    /// Queued W36/W37 events, emitted in order in `#[once]`
    /// (never overwritten unsent; drain rate bounds fill).
    #[state(default = PSQ_RESP_PENDING_QUEUE_EMPTY)]
    staged_resp_pending: PsqRespPendingQueue,
    #[next]
    staged_resp_pending_next: Next<PsqRespPendingQueue>,

    // Layer-1 buffered callee inputs.
    #[pending]
    pending_reserve: PendingBatch<PsqReserveCreditsReq, 8>,
    #[pending(vis = bypass)]
    pending_waddr: PendingBatch<(PsqWriteAddrReq, usize, bool), PSQ_STA_PORTS>,
    #[pending]
    pending_wdata: PendingBatch<(PsqWriteDataReq, usize), PSQ_STD_PORTS>,
    #[pending]
    pending_fwd: Pending<PsqForwardQueryReq>,
    #[pending]
    pending_can_wb: PendingBatch<PsqSetCanWbReq, 4>,
    #[pending]
    pending_redirect: PendingBatch<PsqRedirectCleanReq, 4>,
    #[pending]
    // Width matches the VSQ free-notify burst
    // (VSQ_FREE_NOTIFY_MAX = 16): Parent order 8c fires one
    // cancel_return per FREE/DEALLOC in the same cycle, and a
    // narrower batch silently drops the tail of a bulk squash
    // async-free, leaving stale meta pinning the frontier.
    pending_cancel_return: PendingBatch<PsqUopKey, 16>,
    #[pending]
    pending_zero_part: PendingBatch<PsqUopKey, 4>,
    #[pending]
    pending_w1a_clear: PendingBatch<PsqUopKey, STORE_INSERT_PORTS>,
    #[pending]
    pending_dcache_resp: PendingBatch<PsqDcacheRespIn, 4>,
    #[pending]
    pending_tlb_resp: PendingBatch<PsqTlbRespIn, 8>,
    #[pending]
    pending_settle: Pending<PsqSettlePulsesIn>,
    #[pending]
    pending_replay_search: Pending<PsqReplaySearchReq>,
    #[pending]
    pending_alloc_txn: PendingBatch<(usize, PsqAllocTlbTxnReq), PSQ_STA_PORTS>,
    #[pending]
    pending_ld_wb: PendingBatch<(usize, u64), 4>,
    #[pending]
    pending_drain_ack: PendingBatch<usize, 4>,
    #[pending]
    pending_vsq_hints: Pending<PsqVsqWalkHints<NT>>,
    #[pending]
    pending_presearch_s0: Pending<PsqPresearchS0Req>,
    #[pending]
    pending_presearch_rescan: Pending<PsqPresearchS0Req>,
    #[pending]
    pending_fwd_prefilter: Pending<PsqFwdPrefilterReq>,
    #[pending]
    pending_fwd_staged: Pending<PsqForwardQueryReq>,
    #[pending]
    pending_fwd_kill: PendingBatch<usize, LOAD_PORTS>,
    #[pending]
    pending_vstd_prefetch: Pending<PsqVstdPrefetchReq>,
    #[pending]
    pending_ord_bypass: Pending<PsqOrdBypassReq>,
    #[pending]
    pending_ord_bypass_ack: Pending<usize>,

    #[caller]
    pub out_drain_pa: Caller<PsqDrainPaReq, ()>,
    #[caller]
    pub out_uop_drained: Caller<PsqUopDrainedOut<NT>, ()>,
    #[caller]
    pub out_reissue_tlb: Caller<PsqReissueTlbOut, ()>,
    #[caller]
    pub out_deferred_raw: Caller<PsqDeferredRawOut, ()>,
    #[caller]
    pub out_async_fault: Caller<PsqAsyncFaultOut, ()>,
    #[caller]
    pub out_nc_sc_verdict: Caller<PsqNcScVerdictOut, ()>,
    #[caller]
    pub out_resp_pending: Caller<PsqRespPendingOut, ()>,

    pub vsq_id_w: u32,
}

impl<const PSQ_SZ: usize, const ORB_SZ: usize, const VSQ_SZ: usize, const NT: usize>
    PhysicalStoreQueueCL<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>
{
    pub fn construct(vsq_id_w: u32) -> Self {
        assert!(VSQ_SZ % NT == 0, "PSQ: VSQ_SZ must divide evenly by NT");
        assert!(
            PSQ_SZ % PSQ_BANKS == 0 && PSQ_SZ / PSQ_BANKS <= PSQ_BANK_MAX_CAP,
            "PSQ: PSQ_SZ must divide evenly by PSQ_BANKS and fit bank cap"
        );
        assert!(
            (1usize << 4) > P0_SLOTS + 4,
            "PSQ: 4-bit alloc_gen modulus must exceed P0Slots + 4 (LSQ-73)"
        );
        let mut s = Self::cl_new(vsq_id_w);
        let bd = PSQ_SZ / PSQ_BANKS;
        let mut b = 0;
        while b < PSQ_BANKS {
            lq_support::pure::fl_ensure_init_depth(&mut s.bank_free_lists[b], bd);
            b += 1;
        }
        s.free_credits = PSQ_SZ + ORB_SZ;
        s.eorn = ORB_SZ;
        s.boot = false;
        s
    }
}

#[cl_impl]
impl<const PSQ_SZ: usize, const ORB_SZ: usize, const VSQ_SZ: usize, const NT: usize>
    PhysicalStoreQueueCL<PSQ_SZ, ORB_SZ, VSQ_SZ, NT>
{
    fn vsq_pt(&self) -> usize {
        VSQ_SZ / NT
    }

    fn bank_depth(&self) -> usize {
        PSQ_SZ / PSQ_BANKS
    }

    fn slot_bank(&self, ps_idx: usize) -> usize {
        ps_idx & (PSQ_BANKS - 1)
    }

    fn make_global_slot(&self, bank: usize, local: usize) -> usize {
        local * PSQ_BANKS + bank
    }

    /// Union of all standing s2 batch pins and s3->s4 winner pins across load lanes (PSQ §2/§3.3).
    fn standing_pin_mask(&self) -> EntryMask {
        let mut mask = ENTRY_MASK_EMPTY;
        let mut l = 0usize;
        while l < LOAD_PORTS {
            let fs = self.fwd_slots[l];
            if fs.s2_active {
                mask.lo |= fs.s2_batch_mask.lo | fs.s2_remaining_mask.lo;
                mask.hi |= fs.s2_batch_mask.hi | fs.s2_remaining_mask.hi;
            }
            if fs.winner_pin && fs.winner_ps_idx < PSQ_SZ {
                mask = lq_support::pure::mask_set(mask, fs.winner_ps_idx);
            }
            l += 1;
        }
        mask
    }

    fn is_slot_pinned(&self, ps_idx: usize) -> bool {
        let m = self.standing_pin_mask();
        lq_support::pure::mask_get(m, ps_idx)
    }

    fn is_window_cancelled(&self, tid: usize, vsq_pos: u64) -> bool {
        let pt = self.vsq_pt();
        let bit = (vsq_pos as usize) % pt;
        lq_support::pure::mask_get(self.state_window_cancel[tid].mask, bit)
    }

    fn total_free_slots(&self) -> usize {
        let bd = self.bank_depth();
        let mut sum = 0usize;
        let mut b = 0;
        while b < PSQ_BANKS {
            sum = sum.wrapping_add(lq_support::pure::fl_free_count_depth(
                &self.bank_free_lists[b],
                bd,
            ));
            b += 1;
        }
        sum
    }

    /// Count pending allocations and bank writes already reserved in this cycle per bank.
    fn pending_bank_usage(&self) -> ([usize; PSQ_BANKS], [usize; PSQ_BANKS]) {
        let mut alloc_used = [0usize; PSQ_BANKS];
        let mut write_used = [0usize; PSQ_BANKS];
        for (_, slot, reused_park) in self.pending_waddr.iter() {
            if *slot < PSQ_SZ {
                let b = self.slot_bank(*slot);
                if !*reused_park {
                    alloc_used[b] = alloc_used[b].wrapping_add(1);
                }
                write_used[b] = write_used[b].wrapping_add(1);
            }
        }
        for (wd, slot) in self.pending_wdata.iter() {
            if *slot < PSQ_SZ {
                let b = self.slot_bank(*slot);
                alloc_used[b] = alloc_used[b].wrapping_add(1);
                write_used[b] = write_used[b].wrapping_add(1);
            } else if (wd.form == WD_FORM_CFLOW || wd.form == WD_FORM_RESOLVE)
                && wd.entry_or_vsq < PSQ_SZ
            {
                let b = self.slot_bank(wd.entry_or_vsq);
                write_used[b] = write_used[b].wrapping_add(1);
            }
        }
        (alloc_used, write_used)
    }

    /// Pick a bank for fresh allocation (bank rotation + fallback to other bank, checking write budget).
    /// Returns `(slot_or_PSQ_SZ, bank_stalled)`.
    fn preview_bank_alloc(&self) -> (usize, bool) {
        let bd = self.bank_depth();
        let (alloc_used, write_used) = self.pending_bank_usage();
        let total_alloc: usize = {
            let mut s = 0usize;
            let mut b = 0;
            while b < PSQ_BANKS {
                s = s.wrapping_add(alloc_used[b]);
                b += 1;
            }
            s
        };
        let start_b = (self.alloc_bank_rr + total_alloc) & (PSQ_BANKS - 1);
        let mut any_free = false;
        let mut step = 0usize;
        while step < PSQ_BANKS {
            let b = (start_b + step) & (PSQ_BANKS - 1);
            let can_fl = lq_support::pure::fl_can_allocate_depth(
                &self.bank_free_lists[b],
                bd,
                0,
                alloc_used[b],
                false,
                MAX_FLOW_NUM,
            );
            if can_fl {
                any_free = true;
                if write_used[b] < PSQ_BANK_WRITE_BUDGET {
                    let local = lq_support::pure::fl_allocate_slot_depth(
                        &self.bank_free_lists[b],
                        bd,
                        0,
                        alloc_used[b],
                    );
                    return (self.make_global_slot(b, local), false);
                }
            }
            step += 1;
        }
        (PSQ_SZ, any_free)
    }

    fn meta_idx(&self, tid: usize, vsq_pos: u64) -> usize {
        let pt = self.vsq_pt();
        tid * pt + ((vsq_pos as usize) % pt)
    }

    fn cur_free_credits(&self) -> usize {
        if self.boot {
            PSQ_SZ + ORB_SZ
        } else {
            self.free_credits
        }
    }

    fn cur_eorn(&self) -> usize {
        if self.boot {
            ORB_SZ
        } else {
            self.eorn
        }
    }

    fn push_resp_pending(&mut self, tid: usize, vsq_pos: u64, set: bool) {
        assert!(
            self.staged_resp_pending.len < 8,
            "PSQ resp_pending event queue overflow: W36/W37 event would be lost"
        );
        let i = self.staged_resp_pending.len;
        self.staged_resp_pending.items[i] = PsqRespPendingOut {
            valid: true,
            tid,
            vsq_pos,
            set,
        };
        self.staged_resp_pending.len += 1;
    }

    fn find_free_tlb_txn(&self, skip_count: usize) -> Option<usize> {
        let mut seen = 0usize;
        let mut n = 0;
        while n < TLB_TXN_SLOTS {
            let i = (self.tlb_txn_cursor + n) % TLB_TXN_SLOTS;
            if !self.tlb_txn[i].pending {
                if seen == skip_count {
                    return Some(i);
                }
                seen += 1;
            }
            n += 1;
        }
        None
    }

    /// True iff a marked entry wants an entry-driven re-issue
    /// slot and holds none yet (PSQ section 3.9). Fresh
    /// `alloc_tlb_txn` is the lower allocation class: it
    /// reserves this slot ahead of its own allocation, so a
    /// same-cycle re-issue is served first (PSQ section 2).
    fn reissue_wants_txn(&self) -> bool {
        let mut e_i = 0;
        while e_i < PSQ_SZ {
            let e = self.entries[e_i];
            if e.allocated && !e.cancel_marked && e.no_valid_translation {
                let mut already_pend = false;
                let mut t_i = 0;
                while t_i < TLB_TXN_SLOTS {
                    if self.tlb_txn[t_i].pending
                        && self.tlb_txn[t_i].entry_driven
                        && self.tlb_txn[t_i].ps_idx == e_i
                    {
                        already_pend = true;
                        break;
                    }
                    t_i += 1;
                }
                if !already_pend {
                    return true;
                }
            }
            e_i += 1;
        }
        false
    }

    fn find_free_beat_tag(&self) -> Option<usize> {
        let mut i = 0;
        while i < PSQ_SZ {
            if !self.outstanding_beats[i].valid {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    // ---- CalleeIfcCL (PSQ §1.1) ----

    #[callee]
    pub fn reserve_credits(&mut self, req: PsqReserveCreditsReq) {
        assert!(req.tid < NT, "PSQ::reserve_credits tid out of range");
        assert!(req.len <= STORE_INSERT_PORTS, "PSQ::reserve_credits len overflow");
        self.pending_reserve.push(req);
    }

    #[callee]
    pub fn alloc_tlb_txn(&mut self, req: PsqAllocTlbTxnReq) -> u32 {
        assert!(req.tid < NT, "PSQ::alloc_tlb_txn tid out of range");
        // Entry-driven priority: skip the slot a pending
        // re-issue will take this cycle, beside the fresh
        // reservations already made this cycle.
        let already = self.pending_alloc_txn.len()
            + if self.reissue_wants_txn() { 1 } else { 0 };
        match self.find_free_tlb_txn(already) {
            Some(slot) => {
                self.pending_alloc_txn.push((slot, req));
                slot as u32
            }
            None => PSQ_TLB_TXN_NONE,
        }
    }

    #[callee]
    pub fn write_addr(&mut self, req: PsqWriteAddrReq) -> PsqWriteAddrResp {
        assert!(req.tid < NT, "PSQ::write_addr tid out of range");
        let pt = self.vsq_pt();
        let mi = req.tid * pt + ((req.vsq_pos as usize) % pt);
        if !self.uop_meta[mi].live
            || self.uop_meta[mi].vsq_pos != req.vsq_pos
            || self.uop_meta[mi].replay_freed
            || self.uop_meta[mi].cancelled
            || self.is_window_cancelled(req.tid, req.vsq_pos)
        {
            return PsqWriteAddrResp {
                ok: false,
                ps_idx: PSQ_IDX_NONE,
                free_list_empty: false,
                alloc_gen: 0,
                park_reused: false,
                reuse_bank_to_elem: 0,
                bank_stalled: false,
            };
        }
        // Check for an existing park entry first so park reuse succeeds even at 0 free rows (LSQ-116).
        let mut park_slot = PSQ_SZ;
        if self.uop_meta[mi].addr_arrived_cnt == 0 {
            let mut pi = 0usize;
            while pi < PSQ_SZ {
                let pe = self.entries[pi];
                if pe.allocated && pe.data_only && pe.tid == req.tid && pe.vsq_pos == req.vsq_pos {
                    park_slot = pi;
                    break;
                }
                pi += 1;
            }
        }
        let (slot, park_reused, bank_stalled) = if park_slot < PSQ_SZ {
            let (_, write_used) = self.pending_bank_usage();
            let pbk = self.slot_bank(park_slot);
            if write_used[pbk] < PSQ_BANK_WRITE_BUDGET {
                (park_slot, true, false)
            } else {
                (PSQ_SZ, false, true)
            }
        } else {
            let (s, bs) = self.preview_bank_alloc();
            (s, false, bs)
        };
        if slot >= PSQ_SZ {
            return PsqWriteAddrResp {
                ok: false,
                ps_idx: PSQ_IDX_NONE,
                free_list_empty: !bank_stalled,
                alloc_gen: 0,
                park_reused: false,
                reuse_bank_to_elem: 0,
                bank_stalled,
            };
        }
        let alloc_gen = (self.entries[slot].alloc_gen.wrapping_add(1)) & PSQ_ALLOC_GEN_MASK;
        self.pending_waddr.push((req, slot, park_reused));
        PsqWriteAddrResp {
            ok: true,
            ps_idx: slot as u32,
            free_list_empty: false,
            alloc_gen,
            park_reused,
            reuse_bank_to_elem: if park_reused { req.bank_to_elem } else { 0 },
            bank_stalled: false,
        }
    }

    /// Returns `nack: bool` (early-form park only; cflow/resolve always return `false`).
    #[callee]
    pub fn write_data(&mut self, req: PsqWriteDataReq) -> bool {
        assert!(req.tid < NT, "PSQ::write_data tid out of range");
        let mut reserved = PSQ_SZ;
        if req.form == WD_FORM_PARK {
            // Reserve a park slot at preview only when commit
            // will need one: live owner, chain not complete,
            // no park entry resident yet. Overcommit Nacks
            // here (PSQ section 3.2), never silently at commit.
            let pt = self.vsq_pt();
            let mi = req.tid * pt + (req.entry_or_vsq % pt);
            let m = self.uop_meta[mi];
            let chain_complete =
                (m.sta_done || m.zero_part) && m.addr_arrived_cnt >= m.ps_ls_elem_latched;
            let mut park_resident = false;
            let mut pi = 0usize;
            while pi < PSQ_SZ {
                let pe = self.entries[pi];
                if pe.allocated
                    && pe.data_only
                    && pe.tid == req.tid
                    && pe.vsq_pos == req.entry_or_vsq as u64
                {
                    park_resident = true;
                    break;
                }
                pi += 1;
            }
            if m.live
                && m.vsq_pos == req.entry_or_vsq as u64
                && !m.replay_freed
                && !m.cancelled
                && !self.is_window_cancelled(req.tid, req.entry_or_vsq as u64)
                && !chain_complete
                && !park_resident
            {
                let (slot, _bank_stalled) = self.preview_bank_alloc();
                if slot >= PSQ_SZ {
                    return true; // Nacked early park (PSQ section 3.2)
                }
                reserved = slot;
            }
        }
        self.pending_wdata.push((req, reserved));
        false
    }

    /// STA s0 victim presearch: latches window mask `(W, psq_resv_ptr]` without mutating state (PSQ §3.1, LSQ-29).
    #[callee]
    pub fn replay_presearch_s0(&mut self, req: PsqPresearchS0Req) {
        assert!(req.tid < NT, "PSQ::replay_presearch_s0 tid out of range");
        self.pending_presearch_s0.set(req);
    }

    /// Optional VSQ walk hints (dealloc_ptr clamp & O(1) marked_range jump, PSQ §3.8).
    #[callee]
    pub fn update_vsq_walk_hints(&mut self, hints: PsqVsqWalkHints<NT>) {
        self.pending_vsq_hints.set(hints);
    }

    /// Derived response-complete certificate `resp_sealed && beats_accepted == beats_responded` (LSQ-66/79).
    #[callee]
    pub fn is_resp_complete(&self, key: (usize, u64)) -> bool {
        let (tid, vsq_pos) = key;
        if tid >= NT {
            return true;
        }
        let pt = self.vsq_pt();
        let mi = tid * pt + ((vsq_pos as usize) % pt);
        self.resp_sealed[mi] && self.beats_accepted[mi] == self.beats_responded[mi]
    }

    /// Aggregate free physical PSQ slots across all banks.
    #[callee]
    pub fn free_slot_count(&self) -> usize {
        self.total_free_slots()
    }

    /// Combinational victim selection (PSQ §3.1) with detached-cursor interlock & s0->s1 recheck + stages commit.
    #[callee]
    pub fn replay_search(&mut self, req: PsqReplaySearchReq) -> PsqReplaySearchResp {
        assert!(req.tid < NT, "PSQ::replay_search tid out of range");
        if self.detached_free_cursor.valid {
            return PsqReplaySearchResp {
                found: false,
                victim_vsq_id: 0,
                victim_vsq_pos: 0,
                interlocked: true,
                rescan_needed: false,
            };
        }
        let pt = self.vsq_pt();
        let use_presearch = !req.from_park
            && self.state_presearch.valid
            && self.state_presearch.tid == req.tid
            && self.state_presearch.w_pos == req.waiting_vsq_pos;

        let mut best_found = false;
        let mut best_pos = 0u64;
        let mut best_id = 0u32;

        let mut p = self.psq_resv_ptr[req.tid];
        while p > req.waiting_vsq_pos + 1 {
            let cand_pos = p - 1;
            let bit = (cand_pos as usize) % pt;
            let in_mask = !use_presearch || lq_support::pure::mask_get(self.state_presearch.mask, bit);
            if in_mask && !self.is_window_cancelled(req.tid, cand_pos) {
                let mi = req.tid * pt + bit;
                let m = self.uop_meta[mi];
                let mut has_park = false;
                let mut pi = 0usize;
                while pi < PSQ_SZ {
                    let pe = self.entries[pi];
                    if pe.allocated && pe.data_only && pe.tid == req.tid && pe.vsq_pos == cand_pos {
                        has_park = true;
                        break;
                    }
                    pi += 1;
                }
                if m.live
                    && m.vsq_pos == cand_pos
                    && !m.can_wb
                    && !m.cancelled
                    && (m.link_head != PSQ_IDX_NONE || has_park)
                {
                    best_found = true;
                    best_pos = cand_pos;
                    best_id = m.vsq_id;
                    break;
                }
            }
            p -= 1;
        }

        // If s0 presearch mask came up empty on first attempt, check whether a live victim actually exists
        // (false-empty mask -> 1 rescan allowed before self-replay arm, LSQ-29).
        if use_presearch && !best_found && !self.state_presearch.rescanned {
            let mut p2 = self.psq_resv_ptr[req.tid];
            while p2 > req.waiting_vsq_pos + 1 {
                let cand_pos = p2 - 1;
                let bit = (cand_pos as usize) % pt;
                if !self.is_window_cancelled(req.tid, cand_pos) {
                    let mi = req.tid * pt + bit;
                    let m = self.uop_meta[mi];
                    if m.live && m.vsq_pos == cand_pos && !m.can_wb && !m.cancelled && m.link_head != PSQ_IDX_NONE {
                        self.pending_presearch_rescan.set(PsqPresearchS0Req {
                            tid: req.tid,
                            waiting_vsq_pos: req.waiting_vsq_pos,
                            remaining_cflows: 1,
                        });
                        return PsqReplaySearchResp {
                            found: false,
                            victim_vsq_id: 0,
                            victim_vsq_pos: 0,
                            interlocked: false,
                            rescan_needed: true,
                        };
                    }
                }
                p2 -= 1;
            }
        }

        self.pending_replay_search.set(req);
        PsqReplaySearchResp {
            found: best_found,
            victim_vsq_id: best_id,
            victim_vsq_pos: best_pos,
            interlocked: false,
            rescan_needed: false,
        }
    }

    #[callee]
    pub fn forward_query(&mut self, req: PsqForwardQueryReq) {
        assert!(req.len <= LOAD_PORTS, "PSQ::forward_query len exceeds LOAD_PORTS");
        self.pending_fwd.set(req);
    }

    /// Stage-1 `forward_prefilter` (LoadUnit s1, PSQ §1.1/§3.3, LSQ-44/63).
    #[callee]
    pub fn forward_prefilter(&mut self, req: PsqFwdPrefilterReq) {
        assert!(req.len <= LOAD_PORTS, "PSQ::forward_prefilter len exceeds LOAD_PORTS");
        self.pending_fwd_prefilter.set(req);
    }

    /// Stage-2 `forward_query_staged`: returns combinational `overflow[slot]` (true when > ForwardSelectWidth
    /// matched survivors require multi-batch overflow continuation, PSQ §1.1/§3.3, LSQ-44).
    #[callee]
    pub fn forward_query_staged(&mut self, req: PsqForwardQueryReq) -> [bool; LOAD_PORTS] {
        assert!(req.len <= LOAD_PORTS, "PSQ::forward_query_staged len exceeds LOAD_PORTS");
        let mut overflow = [false; LOAD_PORTS];
        let pt = self.vsq_pt();
        let mut q_i = 0usize;
        while q_i < req.len {
            let q = req.reqs[q_i];
            if q.valid && q.slot < LOAD_PORTS {
                let q_ppn = q.line_paddr.wrapping_shr(12);
                let q_hash = pure::compute_fwd_hash(q_ppn);
                let q_loff = ((q.line_paddr.wrapping_shr(6)) & 0x3F) as u8;
                let q_chunk = pure::compute_chunk_present(q.byte_set);
                let fs = self.fwd_slots[q.slot];
                let mut beat_hit = false;
                let mut oi = 0usize;
                while oi < PSQ_SZ {
                    let ob = self.outstanding_beats[oi];
                    if ob.valid
                        && ob.tid == q.tid
                        && (((ob.page_offset.wrapping_shr(6)) & 0x3F) as u8) == q_loff
                        && (ob.chunk_present & q_chunk) != 0
                        && ob.fwd_hash == q_hash
                        && types::pure::is_before(ob.vsq_id, q.sq_snap, self.vsq_id_w)
                        && !(q.pair_vsq_ref_valid && q.pair_vsq_ref == ob.vsq_id)
                    {
                        let q_side_effect = (q.memory_type & 0b110) != 0;
                        let type_ok = types::pure::is_cacheable(q.memory_type)
                            && types::pure::is_cacheable(ob.memory_type);
                        if !(q_side_effect && !type_ok) {
                            beat_hit = true;
                            break;
                        }
                    }
                    oi += 1;
                }
                if !beat_hit {
                    let mut cnt = 0usize;
                    let mut i = 0usize;
                    while i < PSQ_SZ {
                        let e = self.entries[i];
                        let s1_ok = !fs.s1_valid
                            || lq_support::pure::mask_get(fs.s1_entry_mask, i)
                            || ((((e.page_offset.wrapping_shr(6)) & 0x3F) as u8) == q_loff
                                && (e.chunk_present & q_chunk) != 0);
                        if e.allocated
                            && !e.data_only
                            && !e.cancel_marked
                            && !e.has_exception
                            && !e.no_valid_translation
                            && e.addr_valid
                            && e.tid == q.tid
                            && s1_ok
                            && e.fwd_hash == q_hash
                            && types::pure::is_before(e.vsq_id, q.sq_snap, self.vsq_id_w)
                            && !(q.pair_vsq_ref_valid && q.pair_vsq_ref == e.vsq_id)
                            && !self.is_window_cancelled(e.tid, e.vsq_pos)
                        {
                            let mi = e.tid * pt + ((e.vsq_pos as usize) % pt);
                            let dead = self.uop_meta[mi].live
                                && self.uop_meta[mi].vsq_pos == e.vsq_pos
                                && (self.uop_meta[mi].cancelled || self.uop_meta[mi].replay_freed);
                            if !dead {
                                cnt += 1;
                            }
                        }
                        i += 1;
                    }
                    overflow[q.slot] = cnt > FORWARD_SELECT_WIDTH;
                }
            }
            q_i += 1;
        }
        self.pending_fwd_staged.set(req);
        overflow
    }

    /// Kill/clear a load forwarding slot and release any standing pins (PSQ §2/§3.3).
    #[callee]
    pub fn kill_forward_slot(&mut self, slot: usize) {
        assert!(slot < LOAD_PORTS, "PSQ::kill_forward_slot slot out of range");
        self.pending_fwd_kill.push(slot);
    }

    /// Read settled s4 winner data response (aligned with L1D C4, LSQ-64/95).
    #[callee]
    pub fn read_forward_s4(&self, slot: usize) -> PsqForwardS4Resp {
        assert!(slot < LOAD_PORTS, "PSQ::read_forward_s4 slot out of range");
        self.fwd_s4_buf[slot]
    }

    /// Request 1-cycle-ahead 64-bit VStd `elem_set` routing prefetch using idle/reserved bank port (LSQ-84/95).
    #[callee]
    pub fn request_vstd_prefetch(&mut self, req: PsqVstdPrefetchReq) {
        self.pending_vstd_prefetch.set(req);
    }

    /// Read held 1-cycle-ahead VStd `elem_set` operand latch (LSQ-84/95).
    #[callee]
    pub fn read_vstd_latch(&self) -> PsqVstdLatchState {
        self.state_vstd_latch
    }

    #[callee]
    pub fn set_can_wb(&mut self, req: PsqSetCanWbReq) {
        assert!(req.tid < NT, "PSQ::set_can_wb tid out of range");
        assert!(
            !self.pending_can_wb.is_full(),
            "PSQ::set_can_wb batch overflow: canWB edge would be lost"
        );
        self.pending_can_wb.push(req);
    }

    #[callee]
    pub fn redirect_clean(&mut self, req: PsqRedirectCleanReq) {
        assert!(req.tid < NT, "PSQ::redirect_clean tid out of range");
        assert!(
            !self.pending_redirect.is_full(),
            "PSQ::redirect_clean batch overflow: redirect would be lost"
        );
        self.pending_redirect.push(req);
    }

    #[callee]
    pub fn cancel_return(&mut self, req: PsqUopKey) {
        assert!(req.tid < NT, "PSQ::cancel_return tid out of range");
        // Fail loud, never drop: a lost cancel_return leaks
        // credits and pins the frontier (Parent order 8c).
        assert!(
            !self.pending_cancel_return.is_full(),
            "PSQ::cancel_return listener batch overflow: free edge would be lost"
        );
        self.pending_cancel_return.push(req);
    }

    #[callee]
    pub fn zero_participation_release(&mut self, req: PsqUopKey) {
        assert!(req.tid < NT, "PSQ::zero_participation_release tid out of range");
        self.pending_zero_part.push(req);
    }

    #[callee]
    pub fn w1a_alloc_clear(&mut self, req: PsqUopKey) {
        assert!(req.tid < NT, "PSQ::w1a_alloc_clear tid out of range");
        self.pending_w1a_clear.push(req);
    }

    #[callee]
    pub fn dcache_store_resp(&mut self, req: PsqDcacheRespIn) {
        self.pending_dcache_resp.push(req);
    }

    #[callee]
    pub fn tlb_resp(&mut self, req: PsqTlbRespIn) {
        self.pending_tlb_resp.push(req);
    }

    #[callee]
    pub fn settle_pulses(&mut self, req: PsqSettlePulsesIn) {
        self.pending_settle.set(req);
    }

    // ---- Combinational reads (PSQ §1.2) ----

    #[callee]
    pub fn peek_drain_pa(&self) -> PsqDrainPaReq {
        if self.staged_drain_pa.len > 0 {
            self.staged_drain_pa.items[0]
        } else {
            PSQ_DRAIN_PA_REQ_EMPTY
        }
    }

    #[callee]
    pub fn read_forward_resp(&self, slot: usize) -> PsqForwardResp {
        assert!(slot < LOAD_PORTS, "PSQ::read_forward_resp slot out of range");
        self.fwd_resp_buf[slot]
    }

    #[callee]
    pub fn read_uop_entry_info(&self, key: (usize, u64)) -> PsqUopEntryInfo {
        let (tid, vsq_pos) = key;
        if tid >= NT {
            return PSQ_UOP_ENTRY_INFO_EMPTY;
        }
        let pt = self.vsq_pt();
        let mi = tid.wrapping_mul(pt).wrapping_add((vsq_pos as usize).wrapping_rem(pt));
        if !self.uop_meta[mi].live || self.uop_meta[mi].vsq_pos != vsq_pos {
            return PSQ_UOP_ENTRY_INFO_EMPTY;
        }
        let head = self.uop_meta[mi].link_head;
        if head == PSQ_IDX_NONE || (head as usize) >= PSQ_SZ {
            return PSQ_UOP_ENTRY_INFO_EMPTY;
        }
        let ps_idx = head as usize;
        let e = self.entries[ps_idx];
        if !e.allocated || e.cancel_marked {
            return PSQ_UOP_ENTRY_INFO_EMPTY;
        }
        let lp = pure::entry_line_paddr(e.ppn, e.page_offset);
        let line_off = (lp & 0x3F) as usize;
        let n = if e.size > 8 { 8usize } else { e.size as usize };
        let mut rs2_val = 0u64;
        let mut i = 0usize;
        while i < n {
            let bk = (line_off + i) % VLENB;
            rs2_val |= (e.data[bk] as u64).wrapping_shl((i * 8) as u32);
            i = i.wrapping_add(1);
        }
        PsqUopEntryInfo {
            valid: true,
            ps_idx,
            alloc_gen: e.alloc_gen,
            addr_valid: e.addr_valid,
            data_arrived: e.data_arrived,
            line_paddr: lp,
            memory_type: e.memory_type,
            size: e.size,
            rs2_data: rs2_val,
            is_sc: e.is_sc,
            is_atom_w: e.is_atom_w,
        }
    }

    #[callee]
    pub fn is_sta_done(&self, key: (usize, u64)) -> bool {
        let (tid, vsq_pos) = key;
        if tid >= NT {
            return false;
        }
        let pt = self.vsq_pt();
        let mi = tid.wrapping_mul(pt).wrapping_add((vsq_pos as usize).wrapping_rem(pt));
        self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == vsq_pos && self.uop_meta[mi].sta_done
    }

    /// Chain-completeness query for STD park-first form selection
    /// (StoreUnit §3.3 #1 scalar / §3.5 #2 vector): true only when
    /// STA has released and every cflow has arrived
    /// (`addr_arrived_cnt >= ps_ls_elem_latched`). `sta_done` alone
    /// precedes full residency on a multi-cflow uop (PSQ §3.1), so
    /// an STD keyed on it scatters over a partial chain and the
    /// unarrived cflows never receive data. A declared
    /// zero-participation uop is vacuously complete (0 of 0
    /// cflows unarrived, PSQ §3.0): its STD scatters over the
    /// empty chain and never parks. This is not the
    /// `cflow-resident` fact, whose `sta_done` conjunct stays
    /// false for a zero-participation uop (§1.2).
    #[callee]
    pub fn is_chain_complete(&self, key: (usize, u64)) -> bool {
        let (tid, vsq_pos) = key;
        if tid >= NT {
            return false;
        }
        let pt = self.vsq_pt();
        let mi = tid.wrapping_mul(pt).wrapping_add((vsq_pos as usize).wrapping_rem(pt));
        let m = &self.uop_meta[mi];
        m.live
            && m.vsq_pos == vsq_pos
            && (m.sta_done || m.zero_part)
            && m.addr_arrived_cnt >= m.ps_ls_elem_latched
    }

    /// Rl gate frontier push (section 3.5): Parent routes
    /// the VLQ load-writeback position every cycle.
    #[callee]
    pub fn ld_wb_tick(&mut self, tick: (usize, u64)) {
        self.pending_ld_wb.push(tick);
    }

    /// Drain accept (section 3.5): the downstream consumer
    /// accepted the beat with this outstanding tag; the
    /// entry pops and its credit returns at the accept.
    #[callee]
    pub fn drain_ack(&mut self, tag: usize) {
        assert!(
            !self.pending_drain_ack.is_full(),
            "PSQ::drain_ack batch overflow: accept would be lost"
        );
        self.pending_drain_ack.push(tag);
    }

    /// Chain nodes in link order for per-cflow STD routing.
    #[callee]
    pub fn read_chain(&self, key: (usize, u64)) -> PsqChainOut {
        let (tid, vsq_pos) = key;
        let mut out = PSQ_CHAIN_OUT_EMPTY;
        if tid >= NT {
            return out;
        }
        let pt = self.vsq_pt();
        let mi = tid.wrapping_mul(pt).wrapping_add((vsq_pos as usize).wrapping_rem(pt));
        let m = self.uop_meta[mi];
        if !m.live || m.vsq_pos != vsq_pos {
            return out;
        }
        let mut cur = m.link_head;
        let mut hops = 0usize;
        while cur != PSQ_IDX_NONE && hops < PSQ_SZ && out.len < MAX_FLOW_NUM {
            let eid = cur as usize;
            if eid >= PSQ_SZ {
                break;
            }
            let e = self.entries[eid];
            if e.allocated && !e.data_only && e.tid == tid && e.vsq_pos == vsq_pos {
                out.items[out.len] = PsqChainItem {
                    ps_idx: eid,
                    alloc_gen: e.alloc_gen,
                    bank_map: pure::derive_bank_map_from_byte_present(e.byte_present),
                    bank_to_reg: e.bank_to_reg,
                };
                out.len += 1;
            }
            cur = e.link_next;
            hops += 1;
        }
        out
    }

    /// Bridge settled query for the core adapter: the STA plan
    /// needs no (re-)presentation because STA released
    /// (`sta_done`) or zero-participation was declared (W19,
    /// PSQ §3.0, which sets neither `sta_done` nor
    /// `link_head`). Replay suppression keys on this, never
    /// on `sta_done` alone.
    #[callee]
    pub fn is_sta_settled_ext(&self, key: (usize, u64)) -> bool {
        let (tid, vsq_pos) = key;
        if tid >= NT {
            return false;
        }
        let pt = self.vsq_pt();
        let mi = tid.wrapping_mul(pt).wrapping_add((vsq_pos as usize).wrapping_rem(pt));
        let m = &self.uop_meta[mi];
        m.live && m.vsq_pos == vsq_pos && (m.sta_done || m.zero_part)
    }

    #[callee]
    pub fn is_uop_globally_drained(&self, key: (usize, u64)) -> bool {
        let (tid, vsq_pos) = key;
        if tid >= NT {
            return true;
        }
        let pt = self.vsq_pt();
        let mi = tid.wrapping_mul(pt).wrapping_add((vsq_pos as usize).wrapping_rem(pt));
        if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == vsq_pos {
            if !self.uop_meta[mi].can_wb
                || !self.uop_meta[mi].sta_done
                || self.uop_meta[mi].addr_arrived_cnt < self.uop_meta[mi].ps_ls_elem_latched
                || self.uop_meta[mi].link_head != PSQ_IDX_NONE
            {
                return false;
            }
        }
        let mut i = 0usize;
        while i < PSQ_SZ {
            let ob = self.outstanding_beats[i];
            if ob.valid && ob.tid == tid && ob.vsq_pos == vsq_pos {
                return false;
            }
            i = i.wrapping_add(1);
        }
        true
    }

    #[callee]
    pub fn free_credits_read(&self) -> usize {
        self.cur_free_credits()
    }

    #[callee]
    pub fn free_credits_read_ext(&self) -> usize {
        self.cur_free_credits()
    }

    #[callee]
    pub fn eorn_read(&self) -> usize {
        self.cur_eorn()
    }

    #[callee]
    pub fn outstanding_credits_read(&self, tid: usize) -> usize {
        assert!(tid < NT, "PSQ::outstanding_credits_read tid out of range");
        self.outstanding_credits[tid]
    }

    #[callee]
    pub fn stores_in_flight_read(&self) -> usize {
        self.stores_in_flight
    }

    /// Compute per-thread exclusive first-unproven `F` PSQ frontiers (PSQ §3.8, LSQ-49/66/67):
    /// reads per-VSQ-key decoded ready flags (`addr_rdy`, `data_rdy`, `raw_rdy`), dual monotonic
    /// beat planes (`beats_accepted == beats_responded` + `resp_sealed`), and `window_cancel` mask
    /// with ZERO linked-list pointer chasing.
    #[callee]
    pub fn frontiers_read(&self, key: (usize, u64)) -> PsqFrontiers {
        let (tid, tip_pos) = key;
        if tid >= NT {
            return PSQ_FRONTIERS_EMPTY;
        }
        let pt = self.vsq_pt();
        let w = self.vsq_id_w;
        let tip = if tip_pos > self.psq_resv_ptr[tid] {
            tip_pos
        } else {
            self.psq_resv_ptr[tid]
        };
        let mut any_live = false;
        let mut hold_addr = u64::MAX;
        let mut hold_data = u64::MAX;
        let mut hold_drain = u64::MAX;
        let mut hold_vis = u64::MAX;
        let mut hold_retire = u64::MAX;
        let mut hold_cmt = u64::MAX;
        let mut hold_resp = u64::MAX;
        let mut stores_to_wb = 0usize;
        let mut k = 0usize;
        while k < pt {
            let mi = tid * pt + k;
            let m = self.uop_meta[mi];
            if m.live {
                let win_c = lq_support::pure::mask_get(self.state_window_cancel[tid].mask, k);
                let drained_form = m.sta_done && m.link_head == PSQ_IDX_NONE;
                let settled = !win_c && (drained_form || (m.zero_part && m.link_head == PSQ_IDX_NONE));
                let placeholder = m.barrier && m.ns_ls_elem_resv == 0;
                if !settled && !placeholder {
                    any_live = true;
                }
                if m.can_wb && m.link_head != PSQ_IDX_NONE && !m.cancelled && !win_c {
                    stores_to_wb += 1;
                }
                if !m.cancelled {
                    let resp_ok = !win_c
                        && self.resp_sealed[mi]
                        && self.beats_accepted[mi] == self.beats_responded[mi];
                    if !resp_ok && m.vsq_pos < hold_resp {
                        hold_resp = m.vsq_pos;
                    }
                    let has_unaddr = win_c || (!settled && !m.addr_rdy && !m.has_exception);
                    let has_undata = win_c || (!settled && !m.data_rdy);
                    let has_undrain = win_c || (!settled && (m.link_head != PSQ_IDX_NONE || !m.sta_done));
                    let has_unvis = win_c || (!settled && !m.raw_rdy);
                    let resident_and_raw = !win_c && (m.addr_rdy || m.has_exception) && m.raw_rdy;
                    if !placeholder && !settled {
                        if !m.can_wb && !resident_and_raw && m.vsq_pos < hold_retire {
                            hold_retire = m.vsq_pos;
                        }
                        if !resident_and_raw && m.vsq_pos < hold_cmt {
                            hold_cmt = m.vsq_pos;
                        }
                    }
                    if has_unaddr && m.vsq_pos < hold_addr {
                        hold_addr = m.vsq_pos;
                    }
                    if has_undata && m.vsq_pos < hold_data {
                        hold_data = m.vsq_pos;
                    }
                    if has_undrain && m.vsq_pos < hold_drain {
                        hold_drain = m.vsq_pos;
                    }
                    if has_unvis && m.vsq_pos < hold_vis {
                        hold_vis = m.vsq_pos;
                    }
                }
            }
            k += 1;
        }
        let mut oi = 0usize;
        while oi < PSQ_SZ {
            let ob = self.outstanding_beats[oi];
            if ob.valid && ob.tid == tid {
                any_live = true;
            }
            oi = oi.wrapping_add(1);
        }
        let p_addr = if hold_addr == u64::MAX { tip } else { hold_addr };
        let p_data = if hold_data == u64::MAX { tip } else { hold_data };
        let p_drain = if hold_drain == u64::MAX { tip } else { hold_drain };
        let p_vis = if hold_vis == u64::MAX { tip } else { hold_vis };
        let p_resp = if hold_resp == u64::MAX { tip } else { hold_resp };
        let p_retire = if hold_retire == u64::MAX { tip } else { hold_retire };
        let p_cmt = if hold_cmt == u64::MAX { tip } else { hold_cmt };
        // Exclusive first-unproven `F` age keys (no min-1 subtraction, PSQ §3.8 / LSQ-49).
        PsqFrontiers {
            st_addr_ready: types::pure::age_key(p_addr, w),
            data_ready: types::pure::age_key(p_data, w),
            drain: types::pure::age_key(p_drain, w),
            visibility: types::pure::age_key(p_vis, w),
            resp_frontier: types::pure::age_key(p_resp, w),
            st_addr_ready_pos: p_addr,
            data_ready_pos: p_data,
            drain_pos: p_drain,
            visibility_pos: p_vis,
            resp_frontier_pos: p_resp,
            tip_pos: tip,
            sq_empty: !any_live,
            retire_ready_pos: p_retire,
            psq_cmt_ptr: p_cmt,
            stores_to_wb,
            ord_bypass_draining: self.ord_bypass_draining[tid],
        }
    }

    /// Submit 1 ordered-store bypass beat (PSQ §3.5a, 1 beat/cycle, excluded from `state_stores_to_wb` decrement).
    #[callee]
    pub fn submit_ord_bypass(&mut self, req: PsqOrdBypassReq) -> bool {
        assert!(req.tid < NT, "PSQ::submit_ord_bypass tid OOB");
        if self.ord_bypass_inflight.valid {
            return false;
        }
        self.pending_ord_bypass.set(req);
        true
    }

    /// Acknowledge completion of the in-flight `ord_bypass` beat for `tid`.
    #[callee]
    pub fn ack_ord_bypass(&mut self, tid: usize) {
        assert!(tid < NT, "PSQ::ack_ord_bypass tid OOB");
        self.pending_ord_bypass_ack.set(tid);
    }

    #[callee]
    pub fn read_ord_bypass(&self) -> PsqOrdBypassReq {
        self.ord_bypass_inflight
    }

    /// Per-uop `cflow-resident` fact (PSQ §1.2).
    #[callee]
    pub fn is_cflow_resident(&self, req: PsqUopKey) -> bool {
        let mi = self.meta_idx(req.tid, req.vsq_pos);
        let m = self.uop_meta[mi];
        if !m.live || m.vsq_pos != req.vsq_pos || !m.sta_done {
            return false;
        }
        if m.addr_arrived_cnt != m.ps_ls_elem_latched {
            return false;
        }
        let mut cur = m.link_head;
        let mut hops = 0usize;
        while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
            let e = self.entries[cur as usize];
            if !e.allocated || e.no_valid_translation || e.cancel_marked {
                return false;
            }
            cur = e.link_next;
            hops += 1;
        }
        hops == (m.ps_ls_elem_latched as usize)
    }

    /// Per-uop `raw_check_complete` fact (PSQ §1.2, §3.4).
    #[callee]
    pub fn is_raw_check_complete(&self, req: PsqUopKey) -> bool {
        let mi = self.meta_idx(req.tid, req.vsq_pos);
        let m = self.uop_meta[mi];
        if !m.live || m.vsq_pos != req.vsq_pos || !m.sta_done {
            return false;
        }
        if m.addr_arrived_cnt != m.ps_ls_elem_latched {
            return false;
        }
        let mut cur = m.link_head;
        let mut hops = 0usize;
        while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
            let e = self.entries[cur as usize];
            if !e.allocated || e.cancel_marked {
                return false;
            }
            if !e.has_exception && !e.raw_check_settled {
                return false;
            }
            cur = e.link_next;
            hops += 1;
        }
        hops == (m.ps_ls_elem_latched as usize)
    }

    /// Bridge settled form of `raw_check_complete` for the
    /// core adapter store-response gate: a declared
    /// zero-participation uop has no address to check, so
    /// the check is vacuously settled (the §1.2 fact itself
    /// keeps its `sta_done` conjunct and reads false).
    #[callee]
    pub fn is_raw_settled_ext(&self, req: PsqUopKey) -> bool {
        let mi = self.meta_idx(req.tid, req.vsq_pos);
        let m = self.uop_meta[mi];
        if m.live && m.vsq_pos == req.vsq_pos && m.zero_part {
            return true;
        }
        if !m.live || m.vsq_pos != req.vsq_pos || !m.sta_done {
            return false;
        }
        if m.addr_arrived_cnt != m.ps_ls_elem_latched {
            return false;
        }
        let mut cur = m.link_head;
        let mut hops = 0usize;
        while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
            let e = self.entries[cur as usize];
            if !e.allocated || e.cancel_marked {
                return false;
            }
            if !e.has_exception && !e.raw_check_settled {
                return false;
            }
            cur = e.link_next;
            hops += 1;
        }
        hops == (m.ps_ls_elem_latched as usize)
    }

    // ---- ONCE: emit staged outbound calls ----

    #[once]
    pub fn up_emit(&mut self) {
        // DEV2-S3: each staged channel emits its oldest
        // queued payload; an unsent payload holds its slot
        // and producers queue behind it, never overwrite.
        if self.staged_drain_pa.len > 0
            && self.out_drain_pa.try_call(self.staged_drain_pa.items[0]).is_some()
        {
            let mut rest = PSQ_DRAIN_PA_QUEUE_EMPTY;
            let mut i = 1usize;
            while i < self.staged_drain_pa.len {
                rest.items[i - 1] = self.staged_drain_pa.items[i];
                i += 1;
            }
            rest.len = self.staged_drain_pa.len - 1;
            self.staged_drain_pa_next.set(rest);
        }
        if self.staged_uop_drained.len > 0
            && self.out_uop_drained.try_call(self.staged_uop_drained.items[0]).is_some()
        {
            let mut rest = PsqUopDrainedQueue {
                len: 0,
                items: [PsqUopDrainedOut {
                    len: 0,
                    items: [PsqUopKey { tid: 0, vsq_pos: 0 }; NT],
                }; 4],
            };
            let mut i = 1usize;
            while i < self.staged_uop_drained.len {
                rest.items[i - 1] = self.staged_uop_drained.items[i];
                i += 1;
            }
            rest.len = self.staged_uop_drained.len - 1;
            self.staged_uop_drained_next.set(rest);
        }
        if self.staged_reissue_tlb.len > 0
            && self.out_reissue_tlb.try_call(self.staged_reissue_tlb.items[0]).is_some()
        {
            let mut rest = PSQ_REISSUE_QUEUE_EMPTY;
            let mut i = 1usize;
            while i < self.staged_reissue_tlb.len {
                rest.items[i - 1] = self.staged_reissue_tlb.items[i];
                i += 1;
            }
            rest.len = self.staged_reissue_tlb.len - 1;
            self.staged_reissue_tlb_next.set(rest);
        }
        if self.staged_deferred_raw.len > 0
            && self.out_deferred_raw.try_call(self.staged_deferred_raw.items[0]).is_some()
        {
            let mut rest = PSQ_DEFERRED_QUEUE_EMPTY;
            let mut i = 1usize;
            while i < self.staged_deferred_raw.len {
                rest.items[i - 1] = self.staged_deferred_raw.items[i];
                i += 1;
            }
            rest.len = self.staged_deferred_raw.len - 1;
            self.staged_deferred_raw_next.set(rest);
        }
        if self.staged_async_fault.len > 0
            && self.out_async_fault.try_call(self.staged_async_fault.items[0]).is_some()
        {
            let mut rest = PSQ_ASYNC_FAULT_QUEUE_EMPTY;
            let mut i = 1usize;
            while i < self.staged_async_fault.len {
                rest.items[i - 1] = self.staged_async_fault.items[i];
                i += 1;
            }
            rest.len = self.staged_async_fault.len - 1;
            self.staged_async_fault_next.set(rest);
        }
        if self.staged_nc_sc_verdict.len > 0
            && self.out_nc_sc_verdict.try_call(self.staged_nc_sc_verdict.items[0]).is_some()
        {
            let mut rest = PSQ_NC_SC_QUEUE_EMPTY;
            let mut i = 1usize;
            while i < self.staged_nc_sc_verdict.len {
                rest.items[i - 1] = self.staged_nc_sc_verdict.items[i];
                i += 1;
            }
            rest.len = self.staged_nc_sc_verdict.len - 1;
            self.staged_nc_sc_verdict_next.set(rest);
        }
        if self.staged_resp_pending.len > 0 {
            let mut sent = 0usize;
            while sent < self.staged_resp_pending.len
                && self
                    .out_resp_pending
                    .try_call(self.staged_resp_pending.items[sent])
                    .is_some()
            {
                sent += 1;
            }
            if sent > 0 {
                let mut rest = PSQ_RESP_PENDING_QUEUE_EMPTY;
                let mut i = 0usize;
                while sent + i < self.staged_resp_pending.len {
                    rest.items[i] = self.staged_resp_pending.items[sent + i];
                    i += 1;
                }
                rest.len = i;
                self.staged_resp_pending_next.set(rest);
            }
        }
    }

    // ---- COMMIT ----

    #[commit]
    pub fn commit_state(&mut self) {
        let bd = self.bank_depth();
        let mut b_i = 0;
        while b_i < PSQ_BANKS {
            lq_support::pure::fl_ensure_init_depth(&mut self.bank_free_lists[b_i], bd);
            b_i += 1;
        }
        if self.boot {
            self.free_credits = PSQ_SZ + ORB_SZ;
            self.eorn = ORB_SZ;
            self.boot = false;
        }

        let pt = self.vsq_pt();
        let mut bank_free_masks = [ENTRY_MASK_EMPTY; PSQ_BANKS];
        let mut bank_alloc_cnt = [0usize; PSQ_BANKS];
        // Shared recovery node-free budget across detached_free_cursor, redirect_clean, and window_cancel (LSQ-35/37/84).
        let mut clean_budget: usize = PSQ_CLEAN_NODES_PER_CYCLE;

        // Consume optional VSQ walk hints (dealloc_ptr clamp & O(1) marked-range jump, PSQ §3.8).
        if let Some(vh) = self.pending_vsq_hints.try_consume() {
            let mut t = 0;
            while t < NT {
                if vh.dealloc_ptr[t] > self.state_dealloc_ptr[t] {
                    self.state_dealloc_ptr[t] = vh.dealloc_ptr[t];
                }
                if vh.enq_ptr[t] > self.state_enq_ptr[t] {
                    self.state_enq_ptr[t] = vh.enq_ptr[t];
                }
                self.state_marked_valid[t] = vh.marked_valid[t];
                self.state_marked_lo[t] = vh.marked_lo[t];
                self.state_marked_hi[t] = vh.marked_hi[t];
                t += 1;
            }
        }

        // Consume s0 victim presearch (or s1 false-empty rescan) request (LSQ-29).
        let ps0_opt = match self.pending_presearch_rescan.try_consume() {
            Some(r) => {
                let _ = self.pending_presearch_s0.try_consume();
                Some(r)
            }
            None => self.pending_presearch_s0.try_consume(),
        };
        if let Some(ps0) = ps0_opt {
            let mut mask = ENTRY_MASK_EMPTY;
            let mut p = self.psq_resv_ptr[ps0.tid];
            while p > ps0.waiting_vsq_pos + 1 {
                let cand_pos = p - 1;
                let bit = (cand_pos as usize) % pt;
                mask = lq_support::pure::mask_set(mask, bit);
                p -= 1;
            }
            let was_same = self.state_presearch.valid
                && self.state_presearch.tid == ps0.tid
                && self.state_presearch.w_pos == ps0.waiting_vsq_pos;
            self.state_presearch = PsqPresearchState {
                valid: true,
                tid: ps0.tid,
                w_pos: ps0.waiting_vsq_pos,
                mask,
                rescanned: was_same,
            };
        }

        // Track slots removed in steps 1-4 so s2 selection latches conflict_replay (LSQ-69).
        let mut removed_this_cycle = ENTRY_MASK_EMPTY;
        // Standing pins from prior cycle (defers drain pop, redirect_clean, window_cancel).
        let standing_pins = self.standing_pin_mask();

        // Handle explicit forward slot kills first (releases standing pins immediately).
        for ks in self.pending_fwd_kill.drain() {
            if ks < LOAD_PORTS {
                self.fwd_slots[ks] = PSQ_FWD_SLOT_STATE_EMPTY;
            }
        }

        // Clear previous cycle's forward response buffers.
        let mut f_s = 0;
        while f_s < LOAD_PORTS {
            self.fwd_resp_buf[f_s] = PSQ_FWD_RESP_EMPTY;
            self.fwd_s4_buf[f_s] = PSQ_FWD_S4_RESP_EMPTY;
            f_s += 1;
        }

        // Consume new VStd 1-cycle-ahead prefetch request (LSQ-84/95).
        if let Some(vp) = self.pending_vstd_prefetch.try_consume() {
            self.pending_vstd_req_hold = vp;
        }

        // Stage s4 direct-indexed winner data readout (PSQ §3.3, LSQ-64/95):
        // reads data[winner_ps_idx] for each lane with a settled s3 outcome, releases winner_pin,
        // and counts distinct winner bank reads per bank for the 2R3W schedule!
        let mut s4_bank_reads = [0usize; PSQ_BANKS];
        let mut s4_seen_ps = [PSQ_SZ; LOAD_PORTS];
        let mut s4_seen_len = 0usize;
        let mut l4 = 0usize;
        while l4 < LOAD_PORTS {
            let fs = self.fwd_slots[l4];
            if fs.s3_settled {
                if fs.s3_outcome == FWD_OUT_HIT {
                    let w_data = if fs.winner_cbo_zero {
                        [0u8; VLENB]
                    } else if fs.winner_ps_idx < PSQ_SZ {
                        // Coalesce identical winner_ps_idx across lanes onto 1 bank read.
                        let mut dup = false;
                        let mut si = 0usize;
                        while si < s4_seen_len {
                            if s4_seen_ps[si] == fs.winner_ps_idx {
                                dup = true;
                                break;
                            }
                            si += 1;
                        }
                        if !dup {
                            let bk = fs.winner_ps_idx & (PSQ_BANKS - 1);
                            s4_bank_reads[bk] = s4_bank_reads[bk].wrapping_add(1);
                            s4_seen_ps[s4_seen_len] = fs.winner_ps_idx;
                            s4_seen_len += 1;
                        }
                        self.entries[fs.winner_ps_idx].data
                    } else {
                        [0u8; VLENB]
                    };
                    self.fwd_s4_buf[l4] = PsqForwardS4Resp {
                        valid: true,
                        outcome: FWD_OUT_HIT,
                        data: w_data,
                        mask: fs.s3_mask,
                        block_ref: fs.s3_block_ref,
                        is_snap: false,
                        is_psq_bank: false,
                        winner_ps_idx: fs.winner_ps_idx as u32,
                    };
                } else {
                    self.fwd_s4_buf[l4] = PsqForwardS4Resp {
                        valid: true,
                        outcome: fs.s3_outcome,
                        data: [0u8; VLENB],
                        mask: 0,
                        block_ref: fs.s3_block_ref,
                        is_snap: fs.s3_is_snap,
                        is_psq_bank: fs.s3_is_psq_bank,
                        winner_ps_idx: PSQ_IDX_NONE,
                    };
                }
                // Release winner_pin and clear settled s3 state.
                self.fwd_slots[l4].s3_settled = false;
                self.fwd_slots[l4].winner_pin = false;
            }
            l4 += 1;
        }

        // 0. Clock the 3-stage settle_record delay lines and apply RAW settle pulses (§2)
        //    BEFORE new allocations tick 4-bit alloc_gen.
        let settle_in = self.pending_settle.try_consume().unwrap_or(PsqSettlePulsesIn {
            sta_pulse: false,
            deferred_pulse: false,
        });
        let sta_leaving = self.settle_sta_pipe[2];
        self.settle_sta_pipe[2] = self.settle_sta_pipe[1];
        self.settle_sta_pipe[1] = self.settle_sta_pipe[0];
        self.settle_sta_pipe[0] = [SETTLE_PAIR_EMPTY; PSQ_STA_PORTS];

        if settle_in.sta_pulse {
            let mut k = 0;
            while k < PSQ_STA_PORTS {
                let sp = sta_leaving[k];
                if sp.valid
                    && sp.slot < PSQ_SZ
                    && self.entries[sp.slot].allocated
                    && !self.entries[sp.slot].cancel_marked
                    && self.entries[sp.slot].alloc_gen == sp.alloc_gen
                    && !self.entries[sp.slot].raw_check_settled
                {
                    self.entries[sp.slot].raw_check_settled = true;
                    let e = self.entries[sp.slot];
                    let mi = e.tid * pt + ((e.vsq_pos as usize) % pt);
                    if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == e.vsq_pos {
                        self.uop_meta[mi].raw_settled_cnt =
                            self.uop_meta[mi].raw_settled_cnt.wrapping_add(1);
                        let m = self.uop_meta[mi];
                        let full_arr = m.sta_done && m.addr_arrived_cnt == m.ps_ls_elem_latched;
                        self.uop_meta[mi].raw_rdy =
                            full_arr && (m.has_exception || m.raw_settled_cnt >= m.ps_ls_elem_latched);
                    }
                }
                k += 1;
            }
        }
        if settle_in.deferred_pulse && self.settle_def_q_len > 0 {
            let sp = self.settle_def_q[0];
            let mut qi = 1usize;
            while qi < self.settle_def_q_len {
                self.settle_def_q[qi - 1] = self.settle_def_q[qi];
                qi += 1;
            }
            self.settle_def_q_len -= 1;
            if sp.valid
                && sp.slot < PSQ_SZ
                && self.entries[sp.slot].allocated
                && !self.entries[sp.slot].cancel_marked
                && self.entries[sp.slot].alloc_gen == sp.alloc_gen
                && !self.entries[sp.slot].raw_check_settled
            {
                self.entries[sp.slot].raw_check_settled = true;
                let e = self.entries[sp.slot];
                let mi = e.tid * pt + ((e.vsq_pos as usize) % pt);
                if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == e.vsq_pos {
                    self.uop_meta[mi].raw_settled_cnt =
                        self.uop_meta[mi].raw_settled_cnt.wrapping_add(1);
                    let m = self.uop_meta[mi];
                    let full_arr = m.sta_done && m.addr_arrived_cnt == m.ps_ls_elem_latched;
                    self.uop_meta[mi].raw_rdy =
                        full_arr && (m.has_exception || m.raw_settled_cnt >= m.ps_ls_elem_latched);
                }
            }
        }

        // 0b. Interlocked detached_free_cursor progress (LSQ-84/90):
        //     frees up to `clean_budget` detached tail nodes, returning 1 credit per physical free.
        if self.detached_free_cursor.valid {
            while clean_budget > 0 && self.detached_free_cursor.node != PSQ_IDX_NONE {
                let idx = self.detached_free_cursor.node as usize;
                let nxt = if idx < PSQ_SZ {
                    self.entries[idx].link_next
                } else {
                    PSQ_IDX_NONE
                };
                if idx < PSQ_SZ && self.entries[idx].allocated {
                    self.entries[idx].allocated = false;
                    self.entries[idx].addr_valid = false;
                    self.entries[idx].data_valid = false;
                    self.entries[idx].in_flight = false;
                    self.entries[idx].cancel_marked = true;
                    let bk = idx & (PSQ_BANKS - 1);
                    let loc = idx / PSQ_BANKS;
                    bank_free_masks[bk] = lq_support::pure::mask_set(bank_free_masks[bk], loc);
                    if self.detached_debt > 0 {
                        self.free_credits += 1;
                        self.detached_debt -= 1;
                    }
                    clean_budget -= 1;
                }
                self.detached_free_cursor.node = nxt;
                if self.detached_free_cursor.remaining_nodes > 0 {
                    self.detached_free_cursor.remaining_nodes -= 1;
                }
            }
            if self.detached_free_cursor.node == PSQ_IDX_NONE {
                self.detached_free_cursor = PSQ_DETACHED_CURSOR_EMPTY;
            }
        }

        // 1. W1a allocation clear listener (born-clean before promotion, PSQ §1.1).
        for wk in self.pending_w1a_clear.drain() {
            let mi = wk.tid * pt + ((wk.vsq_pos as usize) % pt);
            if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == wk.vsq_pos {
                self.uop_meta[mi] = PSQ_UOP_META_EMPTY;
                self.beats_accepted[mi] = 0;
                self.beats_responded[mi] = 0;
                self.resp_sealed[mi] = false;
            }
        }

        // 2. redirect_clean range latch + I19 frontier re-base + chunked clean walk (PSQ §3.7, LSQ-35).
        let mut redirs = [PSQ_REDIRECT_CLEAN_EMPTY; 4];
        let mut redir_len = 0usize;
        for rc in self.pending_redirect.drain() {
            redirs[redir_len] = rc;
            redir_len += 1;
        }
        let mut redir_i = 0usize;
        while redir_i < redir_len {
            let rc = redirs[redir_i];
            redir_i += 1;
            let hi = if self.state_enq_ptr[rc.tid] > self.psq_resv_ptr[rc.tid] {
                self.state_enq_ptr[rc.tid]
            } else {
                self.psq_resv_ptr[rc.tid]
            };
            // I19 min-rule re-base on resv_ptr and the 6 stored frontiers (never psq_cmt_ptr).
            if rc.vsq_snap_pos < self.psq_resv_ptr[rc.tid] {
                self.psq_resv_ptr[rc.tid] = rc.vsq_snap_pos;
            }
            if rc.vsq_snap_pos < self.state_frontier_st_addr[rc.tid] {
                self.state_frontier_st_addr[rc.tid] = rc.vsq_snap_pos;
            }
            if rc.vsq_snap_pos < self.state_frontier_data[rc.tid] {
                self.state_frontier_data[rc.tid] = rc.vsq_snap_pos;
            }
            if rc.vsq_snap_pos < self.state_frontier_drain[rc.tid] {
                self.state_frontier_drain[rc.tid] = rc.vsq_snap_pos;
            }
            if rc.vsq_snap_pos < self.state_frontier_vis[rc.tid] {
                self.state_frontier_vis[rc.tid] = rc.vsq_snap_pos;
            }
            if rc.vsq_snap_pos < self.state_frontier_retire[rc.tid] {
                self.state_frontier_retire[rc.tid] = rc.vsq_snap_pos;
            }
            if rc.vsq_snap_pos < self.state_frontier_resp[rc.tid] {
                self.state_frontier_resp[rc.tid] = rc.vsq_snap_pos;
            }
            // Immediate logical death on meta records + clear overlapping window_cancel bits.
            let mut m_i = 0;
            while m_i < pt {
                let mi = rc.tid * pt + m_i;
                if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos >= rc.vsq_snap_pos {
                    self.uop_meta[mi].cancelled = true;
                    self.uop_meta[mi].replay_freed = true;
                    self.state_window_cancel[rc.tid].mask =
                        lq_support::pure::mask_clear(self.state_window_cancel[rc.tid].mask, m_i);
                }
                m_i += 1;
            }
            // Merge into overlapping/touching queued range or append to state_redirect_clean[tid].
            if rc.vsq_snap_pos < hi {
                let mut merged = false;
                let mut q_i = 0usize;
                while q_i < PSQ_REDIR_Q_DEPTH {
                    let qr = self.state_redirect_clean[rc.tid][q_i];
                    if qr.valid && rc.vsq_snap_pos <= qr.hi && hi >= qr.lo {
                        if rc.vsq_snap_pos < qr.lo {
                            self.state_redirect_clean[rc.tid][q_i].lo = rc.vsq_snap_pos;
                            if rc.vsq_snap_pos < qr.cursor {
                                self.state_redirect_clean[rc.tid][q_i].cursor = rc.vsq_snap_pos;
                            }
                        }
                        if hi > qr.hi {
                            self.state_redirect_clean[rc.tid][q_i].hi = hi;
                        }
                        merged = true;
                        break;
                    }
                    q_i += 1;
                }
                if !merged {
                    let mut q_j = 0usize;
                    while q_j < PSQ_REDIR_Q_DEPTH {
                        if !self.state_redirect_clean[rc.tid][q_j].valid {
                            self.state_redirect_clean[rc.tid][q_j] = PsqRedirectRange {
                                valid: true,
                                lo: rc.vsq_snap_pos,
                                cursor: rc.vsq_snap_pos,
                                hi,
                            };
                            break;
                        }
                        q_j += 1;
                    }
                }
            }
        }

        // Chunked redirect_clean walk: up to PSQ_WALK_CHUNK positions & clean_budget nodes/cycle.
        let mut rc_t = 0usize;
        while rc_t < NT && clean_budget > 0 {
            if self.state_redirect_clean[rc_t][0].valid {
                let mut pos_done = 0usize;
                while pos_done < PSQ_WALK_CHUNK
                    && clean_budget > 0
                    && self.state_redirect_clean[rc_t][0].cursor
                        < self.state_redirect_clean[rc_t][0].hi
                {
                    let cur_pos = self.state_redirect_clean[rc_t][0].cursor;
                    let mi = rc_t * pt + ((cur_pos as usize) % pt);
                    let mut chain_finished = true;
                    if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == cur_pos {
                        let mut node = if self.clean_node_cursor[rc_t] != PSQ_IDX_NONE {
                            self.clean_node_cursor[rc_t]
                        } else {
                            self.uop_meta[mi].link_head
                        };
                        while node != PSQ_IDX_NONE && clean_budget > 0 {
                            let idx = node as usize;
                            let nxt = if idx < PSQ_SZ {
                                self.entries[idx].link_next
                            } else {
                                PSQ_IDX_NONE
                            };
                            if idx < PSQ_SZ && self.entries[idx].allocated {
                                if lq_support::pure::mask_get(standing_pins, idx) {
                                    // Hold at pinned position until forwarding pin releases (§3.7).
                                    break;
                                }
                                let e = self.entries[idx];
                                if !e.in_flight {
                                    assert!(
                                        !self.uop_meta[mi].can_wb,
                                        "PSQ::redirect_clean attempted to cancel a canWB entry"
                                    );
                                    self.entries[idx].allocated = false;
                                    self.entries[idx].addr_valid = false;
                                    self.entries[idx].data_valid = false;
                                    self.entries[idx].has_exception = false;
                                    self.entries[idx].no_valid_translation = false;
                                    self.entries[idx].in_flight = false;
                                    self.entries[idx].cancel_marked = true;
                                    self.entries[idx].deferred_pending = false;
                                    let bk = idx & (PSQ_BANKS - 1);
                                    let loc = idx / PSQ_BANKS;
                                    bank_free_masks[bk] =
                                        lq_support::pure::mask_set(bank_free_masks[bk], loc);
                                    removed_this_cycle =
                                        lq_support::pure::mask_set(removed_this_cycle, idx);
                                    if self.state_vstd_latch.valid && self.state_vstd_latch.ps_idx == idx {
                                        self.state_vstd_latch = PSQ_VSTD_LATCH_EMPTY;
                                    }
                                    if self.pending_vstd_req_hold.valid && self.pending_vstd_req_hold.ps_idx == idx {
                                        self.pending_vstd_req_hold = PSQ_VSTD_PREFETCH_EMPTY;
                                    }
                                    if !e.data_only && self.uop_meta[mi].ns_ls_elem_resv > 0 {
                                        self.uop_meta[mi].ns_ls_elem_resv -= 1;
                                        self.free_credits += 1;
                                        self.outstanding_credits[rc_t] -= 1;
                                    }
                                    // Void STA settle_record pairs for this slot.
                                    let mut stg = 0;
                                    while stg < 3 {
                                        let mut sp_i = 0;
                                        while sp_i < PSQ_STA_PORTS {
                                            if self.settle_sta_pipe[stg][sp_i].valid
                                                && self.settle_sta_pipe[stg][sp_i].slot == idx
                                            {
                                                self.settle_sta_pipe[stg][sp_i] = SETTLE_PAIR_EMPTY;
                                            }
                                            sp_i += 1;
                                        }
                                        stg += 1;
                                    }
                                    clean_budget -= 1;
                                }
                            }
                            node = nxt;
                        }
                        if node != PSQ_IDX_NONE {
                            self.clean_node_cursor[rc_t] = node;
                            chain_finished = false;
                        } else {
                            self.clean_node_cursor[rc_t] = PSQ_IDX_NONE;
                            // Also free any pre-STA data_only park for this position.
                            let mut pi = 0usize;
                            while pi < PSQ_SZ {
                                let pe = self.entries[pi];
                                if pe.allocated
                                    && pe.data_only
                                    && pe.tid == rc_t
                                    && pe.vsq_pos == cur_pos
                                {
                                    self.entries[pi] = PSQ_ENTRY_EMPTY;
                                    let bk = pi & (PSQ_BANKS - 1);
                                    let loc = pi / PSQ_BANKS;
                                    bank_free_masks[bk] =
                                        lq_support::pure::mask_set(bank_free_masks[bk], loc);
                                }
                                pi += 1;
                            }
                            // Final node freed -> clear sta_done, links, and summary counters.
                            self.uop_meta[mi].sta_done = false;
                            self.uop_meta[mi].addr_arrived_cnt = 0;
                            self.uop_meta[mi].valid_addr_cnt = 0;
                            self.uop_meta[mi].data_valid_cnt = 0;
                            self.uop_meta[mi].raw_settled_cnt = 0;
                            self.uop_meta[mi].has_exception = false;
                            self.uop_meta[mi].addr_rdy = false;
                            self.uop_meta[mi].data_rdy = false;
                            self.uop_meta[mi].raw_rdy = false;
                            self.uop_meta[mi].may_duplicate = false;
                            self.uop_meta[mi].link_head = PSQ_IDX_NONE;
                            self.uop_meta[mi].link_tail = PSQ_IDX_NONE;
                        }
                    }
                    if chain_finished {
                        self.state_redirect_clean[rc_t][0].cursor += 1;
                        pos_done += 1;
                    } else {
                        break;
                    }
                }
                // Pop completed head range.
                if self.state_redirect_clean[rc_t][0].cursor
                    >= self.state_redirect_clean[rc_t][0].hi
                {
                    let mut sh = 1usize;
                    while sh < PSQ_REDIR_Q_DEPTH {
                        self.state_redirect_clean[rc_t][sh - 1] =
                            self.state_redirect_clean[rc_t][sh];
                        sh += 1;
                    }
                    self.state_redirect_clean[rc_t][PSQ_REDIR_Q_DEPTH - 1] =
                        PSQ_REDIRECT_RANGE_EMPTY;
                }
            }
            rc_t += 1;
        }

        // 3. Forward query evaluation against committed state (PSQ §3.3).
        if let Some(fq) = self.pending_fwd.try_consume() {
            let mut q_i = 0;
            while q_i < fq.len {
                let q = fq.reqs[q_i];
                if q.valid {
                    let q_line = q.line_paddr & !0x3F;
                    let q_cacheable = types::pure::is_cacheable(q.memory_type);
                    let q_side_effect = (q.memory_type & 0b110) != 0;

                    let mut best_found = false;
                    let mut best_idx = 0usize;
                    let mut best_class = 0u8;
                    let mut best_full_cover_cnt = 0usize;

                    let mut i = 0;
                    while i < PSQ_SZ {
                        let e = self.entries[i];
                        let win_c = e.allocated
                            && lq_support::pure::mask_get(
                                self.state_window_cancel[e.tid].mask,
                                (e.vsq_pos as usize) % pt,
                            );
                        let e_mi = e.tid * pt + ((e.vsq_pos as usize) % pt);
                        let meta_dead = e.allocated
                            && self.uop_meta[e_mi].live
                            && self.uop_meta[e_mi].vsq_pos == e.vsq_pos
                            && (self.uop_meta[e_mi].cancelled || self.uop_meta[e_mi].replay_freed);
                        let in_win = e.allocated
                            && !e.data_only
                            && !e.cancel_marked
                            && !meta_dead
                            && !win_c
                            && !e.has_exception
                            && !(e.is_sc && e.sc_state == SC_STATE_FAILED)
                            && !e.no_valid_translation
                            && e.addr_valid
                            && e.tid == q.tid
                            && types::pure::is_before(e.vsq_id, q.sq_snap, self.vsq_id_w)
                            && !(q.pair_vsq_ref_valid && q.pair_vsq_ref == e.vsq_id);
                        let e_lp = pure::entry_line_paddr(e.ppn, e.page_offset);
                        if in_win
                            && (e_lp & !0x3F) == q_line
                            && (e.byte_present & q.byte_set) != 0
                        {
                            let cls = if !(q_cacheable && types::pure::is_cacheable(e.memory_type))
                            {
                                3u8
                            } else if e.cbo_class != CBO_NONE && e.cbo_class != CBO_ZERO {
                                1u8
                            } else {
                                2u8
                            };

                            if !best_found
                                || types::pure::is_after(
                                    e.vsq_id,
                                    self.entries[best_idx].vsq_id,
                                    self.vsq_id_w,
                                )
                            {
                                best_found = true;
                                best_idx = i;
                                best_class = cls;
                                best_full_cover_cnt = if cls == 2
                                    && (e.byte_present & q.byte_set) == q.byte_set
                                {
                                    1
                                } else {
                                    0
                                };
                            } else if e.vsq_id == self.entries[best_idx].vsq_id
                                && cls == 2
                                && (e.byte_present & q.byte_set) == q.byte_set
                            {
                                best_full_cover_cnt += 1;
                            }
                        }
                        i += 1;
                    }

                    let mut ob_found = false;
                    let mut ob_block_ref = 0u32;
                    if !best_found {
                        let mut oi = 0usize;
                        while oi < PSQ_SZ {
                            let ob = self.outstanding_beats[oi];
                            let ob_pa = pure::reconstruct_paddr(ob.ppn_hi, ob.page_offset, ob.fwd_hash);
                            if ob.valid
                                && ob.tid == q.tid
                                && (ob_pa & !0x3F) == q_line
                                && types::pure::is_before(ob.vsq_id, q.sq_snap, self.vsq_id_w)
                                && !(q.pair_vsq_ref_valid && q.pair_vsq_ref == ob.vsq_id)
                            {
                                if !ob_found
                                    || types::pure::is_after(ob.vsq_id, ob_block_ref, self.vsq_id_w)
                                {
                                    ob_found = true;
                                    ob_block_ref = ob.vsq_id;
                                }
                            }
                            oi = oi.wrapping_add(1);
                        }
                    }

                    let mut drained_in_window = false;
                    if !best_found
                        && !ob_found
                        && types::pure::is_before(q.visibility, q.sq_snap, self.vsq_id_w)
                    {
                        let mut mi = q.tid * pt;
                        while mi < (q.tid + 1) * pt {
                            let m = self.uop_meta[mi];
                            if m.live
                                && m.sta_done
                                && !m.zero_part
                                && !m.cancelled
                                && m.link_head == PSQ_IDX_NONE
                                && types::pure::is_not_before(m.vsq_id, q.visibility, self.vsq_id_w)
                                && types::pure::is_before(m.vsq_id, q.sq_snap, self.vsq_id_w)
                                && !(q.pair_vsq_ref_valid && q.pair_vsq_ref == m.vsq_id)
                            {
                                drained_in_window = true;
                                break;
                            }
                            mi += 1;
                        }
                    }

                    self.fwd_resp_buf[q.slot] = if !best_found && ob_found {
                        PsqForwardResp {
                            valid: true,
                            outcome: FWD_OUT_INCOMPLETE,
                            data: [0; VLENB],
                            mask: 0,
                            block_ref: q.sq_snap,
                            is_snap: true,
                            is_psq_bank: false,
                            winner_ps_idx: PSQ_IDX_NONE,
                        }
                    } else if !best_found && drained_in_window {
                        PsqForwardResp {
                            valid: true,
                            outcome: FWD_OUT_INCOMPLETE,
                            data: [0; VLENB],
                            mask: 0,
                            block_ref: q.visibility,
                            is_snap: false,
                            is_psq_bank: false,
                            winner_ps_idx: PSQ_IDX_NONE,
                        }
                    } else if !best_found {
                        PsqForwardResp {
                            valid: true,
                            outcome: FWD_OUT_MISS,
                            data: [0; VLENB],
                            mask: 0,
                            block_ref: 0,
                            is_snap: false,
                            is_psq_bank: false,
                            winner_ps_idx: PSQ_IDX_NONE,
                        }
                    } else {
                        let win = self.entries[best_idx];
                        let w_mi = win.tid * pt + ((win.vsq_pos as usize) % pt);
                        let w_meta = self.uop_meta[w_mi];
                        let dup_pending = w_meta.live
                            && w_meta.vsq_pos == win.vsq_pos
                            && w_meta.may_duplicate
                            && !w_meta.addr_rdy;
                        if best_class == 1 {
                            PsqForwardResp {
                                valid: true,
                                outcome: FWD_OUT_CBO_BLOCKED,
                                data: [0; VLENB],
                                mask: 0,
                                block_ref: win.vsq_id,
                                is_snap: false,
                                is_psq_bank: false,
                                winner_ps_idx: PSQ_IDX_NONE,
                            }
                        } else if best_class == 3 {
                            PsqForwardResp {
                                valid: true,
                                outcome: if q_side_effect {
                                    FWD_OUT_MISS
                                } else {
                                    FWD_OUT_INCOMPLETE
                                },
                                data: [0; VLENB],
                                mask: 0,
                                block_ref: win.vsq_id,
                                is_snap: false,
                                is_psq_bank: false,
                                winner_ps_idx: PSQ_IDX_NONE,
                            }
                        } else {
                            let full_cover = (win.byte_present & q.byte_set) == q.byte_set
                                && best_full_cover_cnt == 1;
                            let sc_pending = win.is_sc && win.sc_state == SC_STATE_PENDING;
                            let sc_failed = win.is_sc && win.sc_state == SC_STATE_FAILED;
                            if sc_failed {
                                PsqForwardResp {
                                    valid: true,
                                    outcome: FWD_OUT_MISS,
                                    data: [0; VLENB],
                                    mask: 0,
                                    block_ref: 0,
                                    is_snap: false,
                                    is_psq_bank: false,
                                    winner_ps_idx: PSQ_IDX_NONE,
                                }
                            } else if !full_cover {
                                PsqForwardResp {
                                    valid: true,
                                    outcome: FWD_OUT_INCOMPLETE,
                                    data: [0; VLENB],
                                    mask: 0,
                                    block_ref: win.vsq_id,
                                    is_snap: false,
                                    is_psq_bank: false,
                                    winner_ps_idx: PSQ_IDX_NONE,
                                }
                            } else if !(win.cbo_class == CBO_ZERO || (win.data_valid && !sc_pending)) {
                                PsqForwardResp {
                                    valid: true,
                                    outcome: FWD_OUT_DATA_INVALID,
                                    data: [0; VLENB],
                                    mask: 0,
                                    block_ref: win.vsq_id,
                                    is_snap: false,
                                    is_psq_bank: false,
                                    winner_ps_idx: PSQ_IDX_NONE,
                                }
                            } else if dup_pending {
                                PsqForwardResp {
                                    valid: true,
                                    outcome: FWD_OUT_INCOMPLETE,
                                    data: [0; VLENB],
                                    mask: 0,
                                    block_ref: win.vsq_id,
                                    is_snap: false,
                                    is_psq_bank: false,
                                    winner_ps_idx: PSQ_IDX_NONE,
                                }
                            } else if win.cbo_class == CBO_ZERO {
                                PsqForwardResp {
                                    valid: true,
                                    outcome: FWD_OUT_HIT,
                                    data: [0; VLENB],
                                    mask: q.byte_set,
                                    block_ref: win.vsq_id,
                                    is_snap: false,
                                    is_psq_bank: false,
                                    winner_ps_idx: best_idx as u32,
                                }
                            } else {
                                PsqForwardResp {
                                    valid: true,
                                    outcome: FWD_OUT_HIT,
                                    data: win.data,
                                    mask: q.byte_set,
                                    block_ref: win.vsq_id,
                                    is_snap: false,
                                    is_psq_bank: false,
                                    winner_ps_idx: best_idx as u32,
                                }
                            }
                        }
                    };
                }
                q_i += 1;
            }
        }

        // 4. Consume D-Cache store responses -> increment monotonic beats_responded plane (LSQ-66/79).
        for dr in self.pending_dcache_resp.drain() {
            if dr.tag_idx < PSQ_SZ && self.outstanding_beats[dr.tag_idx].valid {
                let ob = self.outstanding_beats[dr.tag_idx];
                self.outstanding_beats[dr.tag_idx] = OUTSTANDING_BEAT_EMPTY;
                let mi = ob.tid * pt + ((ob.vsq_pos as usize) % pt);
                self.beats_responded[mi] = self.beats_responded[mi].wrapping_add(1);
                if dr.fault != 0 {
                    assert!(
                        self.staged_async_fault.len < PSQ_STAGED_Q_DEPTH,
                        "PSQ async_fault skid overflow: fault would be lost"
                    );
                    let qi = self.staged_async_fault.len;
                    self.staged_async_fault.items[qi] = PsqAsyncFaultOut {
                        valid: true,
                        tid: ob.tid,
                        fault_type: ASYNC_FAULT_NC_STORE_COMP,
                        addr: pure::reconstruct_paddr(ob.ppn_hi, ob.page_offset, ob.fwd_hash),
                        priv_mode: ob.fault_priv,
                    };
                    self.staged_async_fault.len += 1;
                }
                if ob.atomic_kind == ATOMIC_KIND_NC_SC {
                    assert!(
                        self.staged_nc_sc_verdict.len < PSQ_STAGED_Q_DEPTH,
                        "PSQ nc_sc_verdict skid overflow: verdict would be lost"
                    );
                    let qi = self.staged_nc_sc_verdict.len;
                    self.staged_nc_sc_verdict.items[qi] = PsqNcScVerdictOut {
                        valid: true,
                        tid: ob.tid,
                        vsq_pos: ob.vsq_pos,
                        exok: dr.exok,
                    };
                    self.staged_nc_sc_verdict.len += 1;
                }
                if self.beats_accepted[mi] == self.beats_responded[mi] {
                    self.push_resp_pending(ob.tid, ob.vsq_pos, false);
                }
            }
        }

        // 5. Consume TLB responses (match-and-drop tlb_txn slot, §3.9 fresh result + summary counters).
        for tr in self.pending_tlb_resp.drain() {
            let h = tr.tlb_hint as usize;
            if h < TLB_TXN_SLOTS && self.tlb_txn[h].pending {
                let txn = self.tlb_txn[h];
                self.tlb_txn[h] = TLB_TXN_SLOT_EMPTY;
                if txn.entry_driven && txn.ps_idx < PSQ_SZ {
                    let e = self.entries[txn.ps_idx];
                    let mi = e.tid * pt + ((e.vsq_pos as usize) % pt);
                    let owner_dead = self.uop_meta[mi].cancelled
                        || lq_support::pure::mask_get(
                            self.state_window_cancel[e.tid].mask,
                            (e.vsq_pos as usize) % pt,
                        );
                    if e.allocated && !e.cancel_marked && !owner_dead && e.no_valid_translation && !tr.nack
                    {
                        self.entries[txn.ps_idx].no_valid_translation = false;
                        if tr.fault {
                            self.entries[txn.ps_idx].has_exception = true;
                            if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == e.vsq_pos {
                                self.uop_meta[mi].has_exception = true;
                                let m = self.uop_meta[mi];
                                let full_arr = m.sta_done && m.addr_arrived_cnt == m.ps_ls_elem_latched;
                                self.uop_meta[mi].data_rdy = full_arr;
                                self.uop_meta[mi].raw_rdy = full_arr;
                            }
                        } else {
                            let tr_ppn = tr.line_paddr.wrapping_shr(12);
                            let tr_po = (tr.line_paddr & 0x0FFF) as u16;
                            if tr_po != 0 && self.entries[txn.ps_idx].page_offset != 0 {
                                assert_eq!(
                                    self.entries[txn.ps_idx].page_offset, tr_po,
                                    "PSQ §2: vaddr[11:0] must equal line_paddr[11:0] on TLB hit"
                                );
                            } else if tr_po != 0 {
                                self.entries[txn.ps_idx].page_offset = tr_po;
                            }
                            self.entries[txn.ps_idx].ppn = tr_ppn;
                            self.entries[txn.ps_idx].fwd_hash = pure::compute_fwd_hash(tr_ppn);
                            self.entries[txn.ps_idx].memory_type = tr.memory_type;
                            if !self.entries[txn.ps_idx].addr_valid {
                                self.entries[txn.ps_idx].addr_valid = true;
                                if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == e.vsq_pos
                                {
                                    self.uop_meta[mi].valid_addr_cnt =
                                        self.uop_meta[mi].valid_addr_cnt.wrapping_add(1);
                                    let m = self.uop_meta[mi];
                                    let full_arr =
                                        m.sta_done && m.addr_arrived_cnt == m.ps_ls_elem_latched;
                                    self.uop_meta[mi].addr_rdy =
                                        full_arr && m.valid_addr_cnt >= m.ps_ls_elem_latched;
                                }
                            }
                            if !e.deferred_fired {
                                self.entries[txn.ps_idx].deferred_pending = true;
                            }
                        }
                    }
                }
            }
        }

        // 5b. §3.9 Deferred RAW fire: 2-cycle preselection (fire recheck -> preselect next, LSQ-36).
        let mut def_fired_ps = [PSQ_SZ; DEFERRED_FIRE_PORTS];
        let mut dp = 0usize;
        while dp < DEFERRED_FIRE_PORTS {
            let cand = self.state_deferred_candidate[dp];
            if cand.valid {
                let idx = cand.ps_idx;
                let ok = idx < PSQ_SZ && {
                    let e = self.entries[idx];
                    let mi = e.tid * pt + ((e.vsq_pos as usize) % pt);
                    let win_c = lq_support::pure::mask_get(
                        self.state_window_cancel[e.tid].mask,
                        (e.vsq_pos as usize) % pt,
                    );
                    e.allocated
                        && !e.cancel_marked
                        && !self.uop_meta[mi].cancelled
                        && !win_c
                        && e.tid == cand.tid
                        && e.vsq_id == cand.vsq_id
                        && e.alloc_gen == cand.alloc_gen
                        && e.deferred_pending
                        && !e.deferred_fired
                };
                if !ok {
                    // Stale drop: clear candidate, idle port, no RR advance.
                    self.state_deferred_candidate[dp] = PSQ_PRESELECT_CANDIDATE_EMPTY;
                } else if self.staged_deferred_raw.len < PSQ_STAGED_Q_DEPTH
                    && self.settle_def_q_len < 8
                {
                    let e = self.entries[idx];
                    self.entries[idx].deferred_pending = false;
                    self.entries[idx].deferred_fired = true;
                    let qi = self.staged_deferred_raw.len;
                    self.staged_deferred_raw.items[qi] = PsqDeferredRawOut {
                        valid: true,
                        tid: e.tid,
                        vsq_id: e.vsq_id,
                        line_paddr: pure::entry_line_paddr(e.ppn, e.page_offset),
                        byte_present: e.byte_present,
                    };
                    self.staged_deferred_raw.len += 1;
                    self.settle_def_q[self.settle_def_q_len] = SettlePair {
                        valid: true,
                        slot: idx,
                        alloc_gen: e.alloc_gen,
                    };
                    self.settle_def_q_len += 1;
                    def_fired_ps[dp] = idx;
                    self.deferred_rr_tid = (e.tid + 1) % NT;
                    self.state_deferred_candidate[dp] = PSQ_PRESELECT_CANDIDATE_EMPTY;
                }
                // Else skid full: hold candidate registered without advancing RR.
            }
            dp += 1;
        }
        // Preselect next deferred-fire candidates for free ports (excluding firing ps_idx).
        let mut dp2 = 0usize;
        while dp2 < DEFERRED_FIRE_PORTS {
            if !self.state_deferred_candidate[dp2].valid {
                let mut best = PSQ_SZ;
                let mut best_rank = (usize::MAX, u64::MAX);
                let mut i = 0usize;
                while i < PSQ_SZ {
                    let mut excl = false;
                    let mut k = 0;
                    while k < DEFERRED_FIRE_PORTS {
                        if def_fired_ps[k] == i
                            || (self.state_deferred_candidate[k].valid
                                && self.state_deferred_candidate[k].ps_idx == i)
                        {
                            excl = true;
                        }
                        k += 1;
                    }
                    if !excl {
                        let e = self.entries[i];
                        let mi = e.tid * pt + ((e.vsq_pos as usize) % pt);
                        let win_c = e.allocated
                            && lq_support::pure::mask_get(
                                self.state_window_cancel[e.tid].mask,
                                (e.vsq_pos as usize) % pt,
                            );
                        if e.allocated
                            && !e.cancel_marked
                            && !self.uop_meta[mi].cancelled
                            && !win_c
                            && e.deferred_pending
                            && !e.deferred_fired
                        {
                            let tr = (e.tid + NT - (self.deferred_rr_tid % NT)) % NT;
                            let rk = (tr, e.vsq_pos);
                            if rk < best_rank {
                                best_rank = rk;
                                best = i;
                            }
                        }
                    }
                    i += 1;
                }
                if best < PSQ_SZ {
                    let e = self.entries[best];
                    self.state_deferred_candidate[dp2] = PsqPreselectCandidate {
                        valid: true,
                        ps_idx: best,
                        tid: e.tid,
                        vsq_id: e.vsq_id,
                        alloc_gen: e.alloc_gen,
                    };
                }
            }
            dp2 += 1;
        }

        // 6. §3.9 Entry-driven re-translation: 2-cycle preselection (fire recheck -> preselect next, LSQ-36).
        let mut reissue_fired_ps = PSQ_SZ;
        if self.state_reissue_candidate.valid {
            let cand = self.state_reissue_candidate;
            let idx = cand.ps_idx;
            let mut already_pend = false;
            let mut t_i = 0;
            while t_i < TLB_TXN_SLOTS {
                if self.tlb_txn[t_i].pending
                    && self.tlb_txn[t_i].entry_driven
                    && self.tlb_txn[t_i].ps_idx == idx
                {
                    already_pend = true;
                    break;
                }
                t_i += 1;
            }
            let ok = idx < PSQ_SZ && !already_pend && {
                let e = self.entries[idx];
                let mi = e.tid * pt + ((e.vsq_pos as usize) % pt);
                let win_c = lq_support::pure::mask_get(
                    self.state_window_cancel[e.tid].mask,
                    (e.vsq_pos as usize) % pt,
                );
                e.allocated
                    && !e.cancel_marked
                    && !self.uop_meta[mi].cancelled
                    && !win_c
                    && e.tid == cand.tid
                    && e.vsq_id == cand.vsq_id
                    && e.alloc_gen == cand.alloc_gen
                    && e.no_valid_translation
                    && !e.has_exception
            };
            if !ok {
                // Stale drop: clear candidate, idle lane, no RR advance.
                self.state_reissue_candidate = PSQ_PRESELECT_CANDIDATE_EMPTY;
            } else if self.staged_reissue_tlb.len < PSQ_STAGED_Q_DEPTH {
                let mut slot_found = TLB_TXN_SLOTS;
                let mut s_n = 0;
                while s_n < TLB_TXN_SLOTS {
                    let s_i = (self.tlb_txn_cursor + s_n) % TLB_TXN_SLOTS;
                    if !self.tlb_txn[s_i].pending {
                        let mut reserved = false;
                        for (rs, _) in self.pending_alloc_txn.iter() {
                            if *rs == s_i {
                                reserved = true;
                            }
                        }
                        if !reserved {
                            slot_found = s_i;
                            break;
                        }
                    }
                    s_n += 1;
                }
                if slot_found < TLB_TXN_SLOTS {
                    let e = self.entries[idx];
                    self.tlb_txn[slot_found] = TlbTxnSlot {
                        pending: true,
                        entry_driven: true,
                        tid: e.tid,
                        vsq_id: e.vsq_id,
                        ps_idx: idx,
                    };
                    let qi = self.staged_reissue_tlb.len;
                    self.staged_reissue_tlb.items[qi] = PsqReissueTlbOut {
                        valid: true,
                        tid: e.tid,
                        vsq_id: e.vsq_id,
                        vaddr: pure::entry_vaddr(e.vpn, e.page_offset),
                        cmd: if e.is_atom_w {
                            CMD_ATOM_W
                        } else if e.cbo_class != CBO_NONE && e.cbo_class != CBO_ZERO {
                            CMD_CBO_M
                        } else {
                            CMD_ST
                        },
                        tlb_hint: slot_found as u32,
                        force_virt: e.force_virt,
                    };
                    self.staged_reissue_tlb.len += 1;
                    self.tlb_txn_cursor = (slot_found + 1) % TLB_TXN_SLOTS;
                    self.reissue_rr_tid = (e.tid + 1) % NT;
                    reissue_fired_ps = idx;
                    self.state_reissue_candidate = PSQ_PRESELECT_CANDIDATE_EMPTY;
                }
                // Else tlb_txn full: hold candidate registered without advancing RR.
            }
        }
        // Preselect next re-issue candidate if register is free (excluding firing ps_idx).
        if !self.state_reissue_candidate.valid {
            let mut best = PSQ_SZ;
            let mut best_rank = (usize::MAX, u64::MAX, usize::MAX);
            let mut e_i = 0;
            while e_i < PSQ_SZ {
                if e_i != reissue_fired_ps {
                    let e = self.entries[e_i];
                    let mi = e.tid * pt + ((e.vsq_pos as usize) % pt);
                    let win_c = e.allocated
                        && lq_support::pure::mask_get(
                            self.state_window_cancel[e.tid].mask,
                            (e.vsq_pos as usize) % pt,
                        );
                    if e.allocated
                        && !e.cancel_marked
                        && !self.uop_meta[mi].cancelled
                        && !win_c
                        && e.no_valid_translation
                        && !e.has_exception
                    {
                        let mut already_pend = false;
                        let mut t_i = 0;
                        while t_i < TLB_TXN_SLOTS {
                            if self.tlb_txn[t_i].pending
                                && self.tlb_txn[t_i].entry_driven
                                && self.tlb_txn[t_i].ps_idx == e_i
                            {
                                already_pend = true;
                                break;
                            }
                            t_i += 1;
                        }
                        if !already_pend {
                            let mut link_idx = 0usize;
                            let mut cur = self.uop_meta[mi].link_head;
                            let mut hops = 0usize;
                            while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
                                if cur as usize == e_i {
                                    link_idx = hops;
                                    break;
                                }
                                if (cur as usize) < PSQ_SZ {
                                    cur = self.entries[cur as usize].link_next;
                                } else {
                                    break;
                                }
                                hops += 1;
                            }
                            let tid_rank = (e.tid + NT - (self.reissue_rr_tid % NT)) % NT;
                            let rank = (tid_rank, e.vsq_pos, link_idx);
                            if rank < best_rank {
                                best_rank = rank;
                                best = e_i;
                            }
                        }
                    }
                }
                e_i += 1;
            }
            if best < PSQ_SZ {
                let e = self.entries[best];
                self.state_reissue_candidate = PsqPreselectCandidate {
                    valid: true,
                    ps_idx: best,
                    tid: e.tid,
                    vsq_id: e.vsq_id,
                    alloc_gen: e.alloc_gen,
                };
            }
        }

        // Commit fresh StoreUnit alloc_tlb_txn reservations.
        for (slot, at) in self.pending_alloc_txn.drain() {
            if slot < TLB_TXN_SLOTS {
                self.tlb_txn_cursor = (slot + 1) % TLB_TXN_SLOTS;
                self.tlb_txn[slot] = TlbTxnSlot {
                    pending: true,
                    entry_driven: false,
                    tid: at.tid,
                    vsq_id: at.vsq_id,
                    ps_idx: 0,
                };
            }
        }

        // 7. set_can_wb ingress (PSQ §3.4).
        for cw in self.pending_can_wb.drain() {
            let mut k = 0;
            while k < cw.len {
                let mi = cw.tid * pt + ((cw.positions[k] as usize) % pt);
                if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == cw.positions[k] {
                    self.uop_meta[mi].can_wb = true;
                }
                k += 1;
            }
        }

        // 7b. Rl frontier register + drain accepts (PSQ §3.5, beats_accepted plane & resp_sealed).
        for (tid, pos) in self.pending_ld_wb.drain() {
            if tid < NT && pos > self.ld_wb_pos[tid] {
                self.ld_wb_pos[tid] = pos;
            }
        }
        for tag in self.pending_drain_ack.drain() {
            if tag < PSQ_SZ && self.outstanding_beats[tag].valid {
                let ob = self.outstanding_beats[tag];
                let eid = ob.ps_idx;
                if eid < PSQ_SZ {
                    let e = self.entries[eid];
                    if e.allocated
                        && e.in_flight
                        && e.alloc_gen == ob.alloc_gen
                        && e.vsq_pos == ob.vsq_pos
                        && e.tid == ob.tid
                        && !lq_support::pure::mask_get(standing_pins, eid)
                    {
                        removed_this_cycle = lq_support::pure::mask_set(removed_this_cycle, eid);
                        let mi = ob.tid * pt + ((ob.vsq_pos as usize) % pt);
                        if self.uop_meta[mi].link_head as usize == eid {
                            self.uop_meta[mi].link_head = e.link_next;
                            if e.link_next == PSQ_IDX_NONE {
                                self.uop_meta[mi].link_tail = PSQ_IDX_NONE;
                            }
                        } else {
                            let mut cur = self.uop_meta[mi].link_head;
                            let mut hops = 0usize;
                            while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
                                let ci = cur as usize;
                                if ci >= PSQ_SZ {
                                    break;
                                }
                                if self.entries[ci].link_next as usize == eid {
                                    self.entries[ci].link_next = e.link_next;
                                    if e.link_next == PSQ_IDX_NONE {
                                        self.uop_meta[mi].link_tail = cur;
                                    }
                                    break;
                                }
                                cur = self.entries[ci].link_next;
                                hops += 1;
                            }
                        }
                        self.entries[eid].allocated = false;
                        self.entries[eid].addr_valid = false;
                        self.entries[eid].data_valid = false;
                        self.entries[eid].in_flight = false;
                        let bk = eid & (PSQ_BANKS - 1);
                        let loc = eid / PSQ_BANKS;
                        bank_free_masks[bk] = lq_support::pure::mask_set(bank_free_masks[bk], loc);
                        if self.uop_meta[mi].ns_ls_elem_resv > 0 {
                            self.uop_meta[mi].ns_ls_elem_resv -= 1;
                            self.free_credits += 1;
                            self.outstanding_credits[ob.tid] -= 1;
                        }
                        if self.eorn < ORB_SZ {
                            self.eorn += 1;
                        }
                        // Increment monotonic beats_accepted plane (LSQ-66/79).
                        self.beats_accepted[mi] = self.beats_accepted[mi].wrapping_add(1);
                        self.push_resp_pending(ob.tid, ob.vsq_pos, true);
                        let all_arrived = self.uop_meta[mi].sta_done
                            && self.uop_meta[mi].addr_arrived_cnt
                                >= self.uop_meta[mi].ps_ls_elem_latched;
                        if self.uop_meta[mi].link_head == PSQ_IDX_NONE && all_arrived {
                            self.resp_sealed[mi] = true;
                            assert!(
                                self.staged_uop_drained.len < 4,
                                "PSQ uop_drained skid overflow: drained edge would be lost"
                            );
                            let mut out = PsqUopDrainedOut {
                                len: 1,
                                items: [PsqUopKey { tid: 0, vsq_pos: 0 }; NT],
                            };
                            out.items[0] = PsqUopKey {
                                tid: ob.tid,
                                vsq_pos: ob.vsq_pos,
                            };
                            let qi = self.staged_uop_drained.len;
                            self.staged_uop_drained.items[qi] = out;
                            self.staged_uop_drained.len += 1;
                        }
                    }
                }
            }
        }

        // 8. Drain engine (PSQ §3.5).
        let _ = DCACHE_WRITE_PORTS;
        let mut uop_drained_out = PsqUopDrainedOut {
            len: 0,
            items: [PsqUopKey { tid: 0, vsq_pos: 0 }; NT],
        };
        let mut drained_this_cycle = false;
        let mut step = 1;
        while step <= NT && !drained_this_cycle {
            let t = (self.drain_rr_last + step) % NT;
            let mut last_pos: Option<u64> = None;
            let mut cand_guard = 0usize;
            while !drained_this_cycle && cand_guard <= pt {
                cand_guard += 1;
                let mut best_mi = VSQ_SZ;
                let mut best_pos = u64::MAX;
                let mut m_i = 0;
                while m_i < pt {
                    let mi = t * pt + m_i;
                    let m = self.uop_meta[mi];
                    if m.live
                        && m.can_wb
                        && !m.cancelled
                        && !lq_support::pure::mask_get(self.state_window_cancel[t].mask, m_i)
                        && m.link_head != PSQ_IDX_NONE
                        && m.vsq_pos < best_pos
                        && (last_pos.is_none() || m.vsq_pos > last_pos.unwrap())
                    {
                        best_pos = m.vsq_pos;
                        best_mi = mi;
                    }
                    m_i += 1;
                }
                if best_mi >= VSQ_SZ {
                    break;
                }
                last_pos = Some(best_pos);
                let meta = self.uop_meta[best_mi];
                if meta.is_release && self.ld_wb_pos[t] < meta.lq_snap_pos {
                    break;
                }
                let mut node_idx = PSQ_SZ;
                let mut head_idx = PSQ_SZ;
                let mut cur = meta.link_head;
                let mut hops = 0usize;
                while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
                    let ci = cur as usize;
                    if ci >= PSQ_SZ {
                        break;
                    }
                    if head_idx == PSQ_SZ {
                        head_idx = ci;
                    }
                    let e = self.entries[ci];
                    let all_valid = e.addr_valid && e.data_valid;
                    let sc_failed = e.is_sc && e.sc_state == SC_STATE_FAILED;
                    let nc_sc_ready = e.is_sc
                        && !types::pure::is_cacheable(e.memory_type)
                        && e.addr_valid
                        && e.data_arrived
                        && e.sc_state == SC_STATE_PENDING;
                    let eligible = e.allocated
                        && !e.cancel_marked
                        && !e.in_flight
                        && !e.no_valid_translation
                        && (all_valid || e.has_exception || sc_failed || nc_sc_ready);
                    if eligible {
                        node_idx = ci;
                        break;
                    }
                    if meta.ordered || meta.may_duplicate {
                        break;
                    }
                    cur = e.link_next;
                    hops += 1;
                }
                if node_idx >= PSQ_SZ {
                    let head = self.entries[head_idx];
                    let data_stall = head.allocated
                        && head.addr_valid
                        && !head.data_valid
                        && !head.has_exception
                        && !(head.is_sc && head.sc_state == SC_STATE_FAILED);
                    if data_stall {
                        break;
                    }
                    continue;
                }
                let e = self.entries[node_idx];
                let sc_failed = e.is_sc && e.sc_state == SC_STATE_FAILED;
                let nc_sc_excl = e.is_sc && !types::pure::is_cacheable(e.memory_type);
                let is_noop_pop = e.has_exception || sc_failed;
                let can_issue = self.staged_drain_pa.len < PSQ_STAGED_Q_DEPTH
                    && self.staged_uop_drained.len < 4
                    && (is_noop_pop || self.find_free_beat_tag().is_some());
                if !can_issue {
                    break;
                }
                if is_noop_pop {
                    let next_link = e.link_next;
                    if meta.link_head as usize == node_idx {
                        self.uop_meta[best_mi].link_head = next_link;
                        if next_link == PSQ_IDX_NONE {
                            self.uop_meta[best_mi].link_tail = PSQ_IDX_NONE;
                        }
                    } else {
                        let mut cur2 = meta.link_head;
                        let mut hops2 = 0usize;
                        while cur2 != PSQ_IDX_NONE && hops2 < PSQ_SZ {
                            let ci = cur2 as usize;
                            if ci >= PSQ_SZ {
                                break;
                            }
                            if self.entries[ci].link_next as usize == node_idx {
                                self.entries[ci].link_next = next_link;
                                if next_link == PSQ_IDX_NONE {
                                    self.uop_meta[best_mi].link_tail = cur2;
                                }
                                break;
                            }
                            cur2 = self.entries[ci].link_next;
                            hops2 += 1;
                        }
                    }
                    self.entries[node_idx].allocated = false;
                    self.entries[node_idx].addr_valid = false;
                    self.entries[node_idx].data_valid = false;
                    self.entries[node_idx].in_flight = false;
                    let bk = node_idx & (PSQ_BANKS - 1);
                    let loc = node_idx / PSQ_BANKS;
                    bank_free_masks[bk] = lq_support::pure::mask_set(bank_free_masks[bk], loc);
                    if self.uop_meta[best_mi].ns_ls_elem_resv > 0 {
                        self.uop_meta[best_mi].ns_ls_elem_resv -= 1;
                        self.free_credits += 1;
                        self.outstanding_credits[t] -= 1;
                    }
                    if self.eorn < ORB_SZ {
                        self.eorn += 1;
                    }
                    let all_arrived = self.uop_meta[best_mi].sta_done
                        && self.uop_meta[best_mi].addr_arrived_cnt
                            >= self.uop_meta[best_mi].ps_ls_elem_latched;
                    if self.uop_meta[best_mi].link_head == PSQ_IDX_NONE
                        && all_arrived
                        && uop_drained_out.len < NT
                    {
                        self.resp_sealed[best_mi] = true;
                        uop_drained_out.items[uop_drained_out.len] = PsqUopKey {
                            tid: t,
                            vsq_pos: meta.vsq_pos,
                        };
                        uop_drained_out.len += 1;
                    }
                } else {
                    // 2R3W bank read port check for drain beat (LSQ-84/95):
                    // if s4 forwarding consumed all PSQ_DATA_READ_PORTS_PER_BANK ports in this bank,
                    // increment drain_deny_cnt[bank] (saturating 3-bit) and defer drain issue.
                    let dr_bk = node_idx & (PSQ_BANKS - 1);
                    let vstd_wants_same = self.pending_vstd_req_hold.valid
                        && (self.pending_vstd_req_hold.ps_idx & (PSQ_BANKS - 1)) == dr_bk
                        && self.bg_read_turn[dr_bk];
                    let dr_has_port = (s4_bank_reads[dr_bk] < PSQ_DATA_READ_PORTS_PER_BANK)
                        && (!vstd_wants_same
                            || s4_bank_reads[dr_bk] + 1 < PSQ_DATA_READ_PORTS_PER_BANK);
                    if !dr_has_port {
                        if self.drain_deny_cnt[dr_bk] < 7 {
                            self.drain_deny_cnt[dr_bk] += 1;
                        }
                        if self.drain_deny_cnt[dr_bk] as usize >= MAX_DRAIN_DENIALS
                            && self.staged_drain_pa.len < 4
                        {
                            self.drain_reserve_bank[dr_bk] = true;
                        }
                        break;
                    }
                    // Captured drain port -> consume bank read, reset own-bank deny counter, toggle turn.
                    s4_bank_reads[dr_bk] = s4_bank_reads[dr_bk].wrapping_add(1);
                    self.drain_deny_cnt[dr_bk] = 0;
                    self.drain_reserve_bank[dr_bk] = false;
                    self.bg_read_turn[dr_bk] = true;

                    let tag = self.find_free_beat_tag().expect("beat tag");
                    let e_lp = pure::entry_line_paddr(e.ppn, e.page_offset);
                    self.outstanding_beats[tag] = OutstandingBeat {
                        valid: true,
                        tid: t,
                        vsq_id: e.vsq_id,
                        vsq_pos: e.vsq_pos,
                        atomic_kind: if nc_sc_excl {
                            ATOMIC_KIND_NC_SC
                        } else {
                            ATOMIC_KIND_NONE
                        },
                        ppn_hi: pure::split_ppn_hi(e.ppn),
                        page_offset: e.page_offset,
                        fwd_hash: e.fwd_hash,
                        chunk_present: e.chunk_present,
                        memory_type: e.memory_type,
                        cbo_class: e.cbo_class,
                        fault_priv: e.fault_priv,
                        ps_idx: node_idx,
                        alloc_gen: e.alloc_gen,
                    };
                    self.entries[node_idx].in_flight = true;
                    let beat_data = if e.cbo_class == CBO_ZERO {
                        [0u8; VLENB]
                    } else {
                        e.data
                    };
                    let derived_bm = pure::derive_bank_map_from_byte_present(e.byte_present);
                    let qi = self.staged_drain_pa.len;
                    self.staged_drain_pa.items[qi] = PsqDrainPaReq {
                        valid: true,
                        tid: t,
                        vsq_pos: e.vsq_pos,
                        phys_addr: e_lp & !0x3F,
                        size: e.size,
                        beat: CflowBeat {
                            data: beat_data,
                            bank_map: derived_bm,
                        },
                        cbo_type: if e.cbo_class == CBO_INVAL {
                            CBO_FLUSH
                        } else {
                            e.cbo_class
                        },
                        idx: tag,
                        is_frag1: false,
                        memory_type: e.memory_type,
                        excl: nc_sc_excl,
                        barrier: meta.barrier,
                        order: 0,
                    };
                    self.staged_drain_pa.len += 1;
                }
                self.drain_rr_last = t;
                drained_this_cycle = true;
            }
            step += 1;
        }
        if uop_drained_out.len > 0 {
            assert!(
                self.staged_uop_drained.len < 4,
                "PSQ uop_drained skid overflow: drained edge would be lost"
            );
            let qi = self.staged_uop_drained.len;
            self.staged_uop_drained.items[qi] = uop_drained_out;
            self.staged_uop_drained.len += 1;
        }

        // 9. Zero-participation W19 release & cancel_return remainder payment (§3.0, §3.7).
        for zp in self.pending_zero_part.drain() {
            let mi = zp.tid * pt + ((zp.vsq_pos as usize) % pt);
            if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == zp.vsq_pos {
                assert!(
                    !self.uop_meta[mi].sta_done
                        && self.uop_meta[mi].link_head == PSQ_IDX_NONE,
                    "PSQ::zero_participation_release on a uop with STA arrival"
                );
                let rem = self.uop_meta[mi].ns_ls_elem_resv as usize;
                self.uop_meta[mi].ns_ls_elem_resv = 0;
                self.uop_meta[mi].ps_ls_elem_latched = 0;
                self.uop_meta[mi].zero_part = true;
                self.resp_sealed[mi] = true;
                self.free_credits += rem;
                self.outstanding_credits[zp.tid] -= rem;
                let mut pi = 0usize;
                while pi < PSQ_SZ {
                    let pe = self.entries[pi];
                    if pe.allocated && pe.data_only && pe.tid == zp.tid && pe.vsq_pos == zp.vsq_pos
                    {
                        self.entries[pi] = PSQ_ENTRY_EMPTY;
                        let bk = pi & (PSQ_BANKS - 1);
                        let loc = pi / PSQ_BANKS;
                        bank_free_masks[bk] = lq_support::pure::mask_set(bank_free_masks[bk], loc);
                    }
                    pi = pi.wrapping_add(1);
                }
            }
        }
        for cr in self.pending_cancel_return.drain() {
            let mi = cr.tid * pt + ((cr.vsq_pos as usize) % pt);
            if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == cr.vsq_pos {
                if !self.uop_meta[mi].can_wb {
                    let mut cur = self.uop_meta[mi].link_head;
                    let mut hops = 0usize;
                    while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
                        let idx = cur as usize;
                        cur = self.entries[idx].link_next;
                        if self.entries[idx].allocated {
                            self.entries[idx].allocated = false;
                            self.entries[idx].addr_valid = false;
                            self.entries[idx].data_valid = false;
                            self.entries[idx].in_flight = false;
                            self.entries[idx].cancel_marked = true;
                            let bk = idx & (PSQ_BANKS - 1);
                            let loc = idx / PSQ_BANKS;
                            bank_free_masks[bk] =
                                lq_support::pure::mask_set(bank_free_masks[bk], loc);
                        }
                        hops = hops.wrapping_add(1);
                    }
                    self.uop_meta[mi].link_head = PSQ_IDX_NONE;
                    self.uop_meta[mi].link_tail = PSQ_IDX_NONE;
                    let mut pi = 0usize;
                    while pi < PSQ_SZ {
                        let pe = self.entries[pi];
                        if pe.allocated
                            && pe.data_only
                            && pe.tid == cr.tid
                            && pe.vsq_pos == cr.vsq_pos
                        {
                            self.entries[pi] = PSQ_ENTRY_EMPTY;
                            let bk = pi & (PSQ_BANKS - 1);
                            let loc = pi / PSQ_BANKS;
                            bank_free_masks[bk] =
                                lq_support::pure::mask_set(bank_free_masks[bk], loc);
                        }
                        pi = pi.wrapping_add(1);
                    }
                }
                let rem = self.uop_meta[mi].ns_ls_elem_resv as usize;
                self.uop_meta[mi].ns_ls_elem_resv = 0;
                self.free_credits += rem;
                self.outstanding_credits[cr.tid] -= rem;
                self.uop_meta[mi].live = false;
            }
        }

        // 10a. Chunked window_cancel walk (PSQ §3.1, LSQ-37/67):
        //      examines up to PSQ_WALK_CHUNK positions, frees up to clean_budget nodes/cycle.
        let mut wc_t = 0usize;
        while wc_t < NT && clean_budget > 0 {
            if self.state_window_cancel[wc_t].valid {
                let mut pos_done = 0usize;
                let mut chunk_debit = 0usize;
                while pos_done < PSQ_WALK_CHUNK
                    && clean_budget > 0
                    && self.state_window_cancel[wc_t].cursor < self.state_window_cancel[wc_t].hi
                {
                    let cur_pos = self.state_window_cancel[wc_t].cursor;
                    let bit = (cur_pos as usize) % pt;
                    let mut pos_finished = true;
                    if lq_support::pure::mask_get(self.state_window_cancel[wc_t].mask, bit) {
                        let mi = wc_t * pt + bit;
                        let m = self.uop_meta[mi];
                        // Skip arms: cancel-marked, canWB, or before dealloc_ptr.
                        let skip = !m.live
                            || m.vsq_pos != cur_pos
                            || m.cancelled
                            || m.can_wb
                            || cur_pos < self.state_dealloc_ptr[wc_t];
                        if skip {
                            self.state_window_cancel[wc_t].mask = lq_support::pure::mask_clear(
                                self.state_window_cancel[wc_t].mask,
                                bit,
                            );
                        } else {
                            let mut node = if self.state_window_cancel[wc_t].node_cursor
                                != PSQ_IDX_NONE
                            {
                                self.state_window_cancel[wc_t].node_cursor
                            } else {
                                m.link_head
                            };
                            while node != PSQ_IDX_NONE && clean_budget > 0 {
                                let idx = node as usize;
                                let nxt = if idx < PSQ_SZ {
                                    self.entries[idx].link_next
                                } else {
                                    PSQ_IDX_NONE
                                };
                                if idx < PSQ_SZ && self.entries[idx].allocated {
                                    if lq_support::pure::mask_get(standing_pins, idx) {
                                        break;
                                    }
                                    removed_this_cycle =
                                        lq_support::pure::mask_set(removed_this_cycle, idx);
                                    if self.state_vstd_latch.valid && self.state_vstd_latch.ps_idx == idx {
                                        self.state_vstd_latch = PSQ_VSTD_LATCH_EMPTY;
                                    }
                                    if self.pending_vstd_req_hold.valid && self.pending_vstd_req_hold.ps_idx == idx {
                                        self.pending_vstd_req_hold = PSQ_VSTD_PREFETCH_EMPTY;
                                    }
                                    self.entries[idx].allocated = false;
                                    self.entries[idx].addr_valid = false;
                                    self.entries[idx].data_valid = false;
                                    self.entries[idx].in_flight = false;
                                    self.entries[idx].cancel_marked = true;
                                    let bk = idx & (PSQ_BANKS - 1);
                                    let loc = idx / PSQ_BANKS;
                                    bank_free_masks[bk] =
                                        lq_support::pure::mask_set(bank_free_masks[bk], loc);
                                    clean_budget -= 1;
                                }
                                node = nxt;
                            }
                            if node != PSQ_IDX_NONE {
                                self.state_window_cancel[wc_t].node_cursor = node;
                                pos_finished = false;
                            } else {
                                self.state_window_cancel[wc_t].node_cursor = PSQ_IDX_NONE;
                                // Free any data_only park for cur_pos.
                                let mut pi = 0usize;
                                while pi < PSQ_SZ {
                                    let pe = self.entries[pi];
                                    if pe.allocated
                                        && pe.data_only
                                        && pe.tid == wc_t
                                        && pe.vsq_pos == cur_pos
                                    {
                                        self.entries[pi].allocated = false;
                                        let bk = pi & (PSQ_BANKS - 1);
                                        let loc = pi / PSQ_BANKS;
                                        bank_free_masks[bk] =
                                            lq_support::pure::mask_set(bank_free_masks[bk], loc);
                                    }
                                    pi += 1;
                                }
                                // Final node freed -> pay remainder, debit eorn, fire W34, clear mask bit.
                                let rem = self.uop_meta[mi].ns_ls_elem_resv as usize;
                                chunk_debit += rem;
                                self.free_credits += rem;
                                self.outstanding_credits[wc_t] -= rem;
                                self.uop_meta[mi].ns_ls_elem_resv = 0;
                                self.uop_meta[mi].link_head = PSQ_IDX_NONE;
                                self.uop_meta[mi].link_tail = PSQ_IDX_NONE;
                                self.uop_meta[mi].sta_done = false;
                                self.uop_meta[mi].addr_arrived_cnt = 0;
                                self.uop_meta[mi].valid_addr_cnt = 0;
                                self.uop_meta[mi].data_valid_cnt = 0;
                                self.uop_meta[mi].raw_settled_cnt = 0;
                                self.uop_meta[mi].has_exception = false;
                                self.uop_meta[mi].addr_rdy = false;
                                self.uop_meta[mi].data_rdy = false;
                                self.uop_meta[mi].raw_rdy = false;
                                self.uop_meta[mi].may_duplicate = false;
                                self.uop_meta[mi].replay_freed = true;
                                self.replay_free_fires = self.replay_free_fires.wrapping_add(1);
                                self.state_window_cancel[wc_t].mask = lq_support::pure::mask_clear(
                                    self.state_window_cancel[wc_t].mask,
                                    bit,
                                );
                            }
                        }
                    }
                    if pos_finished {
                        self.state_window_cancel[wc_t].cursor += 1;
                        pos_done += 1;
                    } else {
                        break;
                    }
                }
                if chunk_debit > 0 {
                    self.eorn = self.eorn.saturating_sub(chunk_debit);
                }
                if self.state_window_cancel[wc_t].cursor >= self.state_window_cancel[wc_t].hi {
                    if lq_support::pure::mask_is_empty(self.state_window_cancel[wc_t].mask) {
                        self.state_window_cancel[wc_t] = PSQ_WINDOW_CANCEL_EMPTY;
                    } else {
                        self.state_window_cancel[wc_t].cursor = self.state_window_cancel[wc_t].lo;
                    }
                }
            }
            wc_t += 1;
        }

        // 10b. Replay search execution (victim replay-free or self-replay + detached_free_cursor
        //      + window_cancel range-broadcast, §3.0, §3.1, LSQ-84/90).
        if let Some(rs) = self.pending_replay_search.try_consume() {
            self.state_presearch = PSQ_PRESEARCH_STATE_EMPTY;
            let mut victim_mi = VSQ_SZ;
            let mut p = self.psq_resv_ptr[rs.tid];
            while p > rs.waiting_vsq_pos + 1 {
                let cand_pos = p - 1;
                let bit = (cand_pos as usize) % pt;
                if !lq_support::pure::mask_get(self.state_window_cancel[rs.tid].mask, bit) {
                    let mi = rs.tid * pt + bit;
                    let m = self.uop_meta[mi];
                    let mut has_park = false;
                    let mut pi = 0usize;
                    while pi < PSQ_SZ {
                        let pe = self.entries[pi];
                        if pe.allocated && pe.data_only && pe.tid == rs.tid && pe.vsq_pos == cand_pos
                        {
                            has_park = true;
                            break;
                        }
                        pi += 1;
                    }
                    if m.live
                        && m.vsq_pos == cand_pos
                        && !m.can_wb
                        && !m.cancelled
                        && (m.link_head != PSQ_IDX_NONE || has_park)
                    {
                        victim_mi = mi;
                        break;
                    }
                }
                p -= 1;
            }
            let mut target_pos = if victim_mi < VSQ_SZ {
                self.uop_meta[victim_mi].vsq_pos
            } else {
                rs.waiting_vsq_pos
            };
            let mut floor_pos = 0u64;
            let mut oi = 0usize;
            while oi < PSQ_SZ {
                let ob = self.outstanding_beats[oi];
                if ob.valid && ob.tid == rs.tid && ob.vsq_pos + 1 > floor_pos {
                    floor_pos = ob.vsq_pos + 1;
                }
                oi += 1;
            }
            assert!(
                rs.waiting_vsq_pos + 1 >= floor_pos,
                "PSQ::replay_search window assert: W below psq_cmt_ptr floor"
            );
            if target_pos < floor_pos {
                target_pos = floor_pos;
            }

            let old_resv = self.psq_resv_ptr[rs.tid];
            // 1) Immediate victim/self-replay free of target_pos (up to PSQ_CLEAN_NODES_PER_CYCLE
            //    nodes freed now; tail > 4 nodes detaches onto detached_free_cursor with exact
            //    physical-free credit conservation: outstanding + detached_debt + free_credits == PSQCredits).
            let t_mi = rs.tid * pt + ((target_pos as usize) % pt);
            if target_pos < old_resv
                && self.uop_meta[t_mi].live
                && self.uop_meta[t_mi].vsq_pos == target_pos
                && !self.uop_meta[t_mi].can_wb
            {
                assert!(
                    self.beats_accepted[t_mi] == 0 && self.beats_responded[t_mi] == 0,
                    "PSQ::replay_free requires zero beats_accepted and beats_responded (LSQ-66)"
                );
                let rem = self.uop_meta[t_mi].ns_ls_elem_resv as usize;
                // Count total resident chain nodes first.
                let mut total_nodes = 0usize;
                let mut cnt_cur = self.uop_meta[t_mi].link_head;
                while cnt_cur != PSQ_IDX_NONE && total_nodes < PSQ_SZ {
                    let ci = cnt_cur as usize;
                    if ci < PSQ_SZ && self.entries[ci].allocated {
                        total_nodes += 1;
                        cnt_cur = self.entries[ci].link_next;
                    } else {
                        break;
                    }
                }
                // Free up to PSQ_CLEAN_NODES_PER_CYCLE nodes immediately.
                let mut freed_now = 0usize;
                let mut node = self.uop_meta[t_mi].link_head;
                while node != PSQ_IDX_NONE && freed_now < PSQ_CLEAN_NODES_PER_CYCLE {
                    let idx = node as usize;
                    let nxt = if idx < PSQ_SZ {
                        self.entries[idx].link_next
                    } else {
                        PSQ_IDX_NONE
                    };
                    if idx < PSQ_SZ && self.entries[idx].allocated {
                        self.entries[idx].allocated = false;
                        self.entries[idx].addr_valid = false;
                        self.entries[idx].data_valid = false;
                        self.entries[idx].in_flight = false;
                        self.entries[idx].cancel_marked = true;
                        let bk = idx & (PSQ_BANKS - 1);
                        let loc = idx / PSQ_BANKS;
                        bank_free_masks[bk] = lq_support::pure::mask_set(bank_free_masks[bk], loc);
                        freed_now += 1;
                    }
                    node = nxt;
                }
                // Free any data-only park for target_pos (moves no credit).
                let mut pi = 0usize;
                while pi < PSQ_SZ {
                    let pe = self.entries[pi];
                    if pe.allocated && pe.data_only && pe.tid == rs.tid && pe.vsq_pos == target_pos
                    {
                        self.entries[pi].allocated = false;
                        let bk = pi & (PSQ_BANKS - 1);
                        let loc = pi / PSQ_BANKS;
                        bank_free_masks[bk] = lq_support::pure::mask_set(bank_free_masks[bk], loc);
                    }
                    pi += 1;
                }
                // Detach remaining tail (> 4 nodes) onto detached_free_cursor (LSQ-84/90).
                let tail_nodes = if total_nodes > freed_now {
                    total_nodes - freed_now
                } else {
                    0
                };
                if tail_nodes > 0 && node != PSQ_IDX_NONE {
                    // Mark remaining detached nodes cancel_marked so forwarding/retry ignore them immediately.
                    let mut mk = node;
                    let mut mhops = 0usize;
                    while mk != PSQ_IDX_NONE && mhops < PSQ_SZ {
                        let mi_n = mk as usize;
                        if mi_n >= PSQ_SZ {
                            break;
                        }
                        self.entries[mi_n].cancel_marked = true;
                        mk = self.entries[mi_n].link_next;
                        mhops += 1;
                    }
                    self.detached_free_cursor = PsqDetachedCursor {
                        valid: true,
                        tid: rs.tid,
                        vsq_pos: target_pos,
                        node,
                        remaining_nodes: tail_nodes,
                    };
                }
                // Exact physical-free credit conservation:
                // return (unallocated over-reserve = rem - total_nodes) + freed_now immediately;
                // hold tail_nodes (capped by rem - freed_now) in detached_debt until physical free!
                let debt_now = if tail_nodes <= rem.saturating_sub(freed_now) {
                    tail_nodes
                } else {
                    rem.saturating_sub(freed_now)
                };
                let immediate_ret = rem.saturating_sub(debt_now);
                self.free_credits += immediate_ret;
                self.detached_debt += debt_now;
                self.outstanding_credits[rs.tid] -= rem;
                self.eorn = self.eorn.saturating_sub(rem);

                self.uop_meta[t_mi].ns_ls_elem_resv = 0;
                self.uop_meta[t_mi].link_head = PSQ_IDX_NONE;
                self.uop_meta[t_mi].link_tail = PSQ_IDX_NONE;
                self.uop_meta[t_mi].sta_done = false;
                self.uop_meta[t_mi].addr_arrived_cnt = 0;
                self.uop_meta[t_mi].valid_addr_cnt = 0;
                self.uop_meta[t_mi].data_valid_cnt = 0;
                self.uop_meta[t_mi].raw_settled_cnt = 0;
                self.uop_meta[t_mi].has_exception = false;
                self.uop_meta[t_mi].addr_rdy = false;
                self.uop_meta[t_mi].data_rdy = false;
                self.uop_meta[t_mi].raw_rdy = false;
                self.uop_meta[t_mi].may_duplicate = false;
                self.uop_meta[t_mi].replay_freed = true;
                if !(victim_mi >= VSQ_SZ && rs.from_park) {
                    self.replay_free_fires = self.replay_free_fires.wrapping_add(1);
                }
            }

            // 2) Range-broadcast younger window (target_pos + 1 .. old_resv) into state_window_cancel[tid].
            let win_lo = target_pos + 1;
            if win_lo < old_resv {
                let mut cur_p = win_lo;
                while cur_p < old_resv {
                    let bit = (cur_p as usize) % pt;
                    let mi = rs.tid * pt + bit;
                    if self.uop_meta[mi].live
                        && self.uop_meta[mi].vsq_pos == cur_p
                        && !self.uop_meta[mi].can_wb
                        && !self.uop_meta[mi].cancelled
                    {
                        self.state_window_cancel[rs.tid].mask =
                            lq_support::pure::mask_set(self.state_window_cancel[rs.tid].mask, bit);
                    }
                    cur_p += 1;
                }
                if !lq_support::pure::mask_is_empty(self.state_window_cancel[rs.tid].mask) {
                    if !self.state_window_cancel[rs.tid].valid {
                        self.state_window_cancel[rs.tid].valid = true;
                        self.state_window_cancel[rs.tid].lo = win_lo;
                        self.state_window_cancel[rs.tid].cursor = win_lo;
                        self.state_window_cancel[rs.tid].hi = old_resv;
                    } else {
                        if win_lo < self.state_window_cancel[rs.tid].lo {
                            self.state_window_cancel[rs.tid].lo = win_lo;
                        }
                        if win_lo < self.state_window_cancel[rs.tid].cursor {
                            self.state_window_cancel[rs.tid].cursor = win_lo;
                        }
                        if old_resv > self.state_window_cancel[rs.tid].hi {
                            self.state_window_cancel[rs.tid].hi = old_resv;
                        }
                    }
                }
            }
            self.psq_resv_ptr[rs.tid] = target_pos;
        }

        // 11. reserve_credits (dispatch admission & NSQ promotion, §3.0).
        for rc in self.pending_reserve.drain() {
            let mut k = 0;
            while k < rc.len {
                let it = rc.items[k];
                let take = it.ns_ls_elem as usize;
                assert!(
                    self.free_credits >= take,
                    "PSQ::reserve_credits drove free_credits below zero"
                );
                self.free_credits -= take;
                self.outstanding_credits[rc.tid] += take;
                let mi = rc.tid * pt + ((it.vsq_pos as usize) % pt);
                assert!(
                    !self.uop_meta[mi].live || self.uop_meta[mi].vsq_pos == it.vsq_pos,
                    "PSQ::reserve_credits meta slot live for a different incarnation"
                );
                let is_placeholder = it.barrier && it.ns_ls_elem == 0;
                self.uop_meta[mi] = PsqUopMeta {
                    live: true,
                    vsq_id: it.vsq_id,
                    vsq_pos: it.vsq_pos,
                    ns_ls_elem_resv: it.ns_ls_elem,
                    ps_ls_elem_latched: 0,
                    addr_arrived_cnt: 0,
                    sta_done: false,
                    zero_part: false,
                    cancelled: false,
                    replay_freed: false,
                    can_wb: false,
                    ordered: it.ordered,
                    barrier: it.barrier,
                    is_release: it.is_release,
                    lq_snap_pos: it.lq_snap_pos,
                    link_head: PSQ_IDX_NONE,
                    link_tail: PSQ_IDX_NONE,
                    valid_addr_cnt: 0,
                    data_valid_cnt: 0,
                    raw_settled_cnt: 0,
                    has_exception: false,
                    addr_rdy: false,
                    data_rdy: false,
                    raw_rdy: false,
                    may_duplicate: false,
                };
                self.beats_accepted[mi] = 0;
                self.beats_responded[mi] = 0;
                self.resp_sealed[mi] = is_placeholder;
                if it.vsq_pos + 1 > self.psq_resv_ptr[rc.tid] {
                    self.psq_resv_ptr[rc.tid] = it.vsq_pos + 1;
                }
                if it.vsq_pos + 1 > self.state_enq_ptr[rc.tid] {
                    self.state_enq_ptr[rc.tid] = it.vsq_pos + 1;
                }
                k += 1;
            }
        }

        // 12. write_addr STA allocation + STA credit release + summary counters + 4-bit alloc_gen (§3.1).
        let mut sta_pipe_idx = 0usize;
        for (wa, slot, reused_park) in self.pending_waddr.drain() {
            let slot_bk = slot & (PSQ_BANKS - 1);
            let slot_loc = slot / PSQ_BANKS;
            if !reused_park {
                bank_alloc_cnt[slot_bk] = bank_alloc_cnt[slot_bk].wrapping_add(1);
            }
            let mut redirected = false;
            let mut r_i = 0usize;
            while r_i < redir_len {
                let rc = redirs[r_i];
                if wa.tid == rc.tid && wa.vsq_pos >= rc.vsq_snap_pos {
                    redirected = true;
                }
                r_i += 1;
            }
            let mi = wa.tid * pt + ((wa.vsq_pos as usize) % pt);
            let win_c = lq_support::pure::mask_get(
                self.state_window_cancel[wa.tid].mask,
                (wa.vsq_pos as usize) % pt,
            );
            if redirected
                || !self.uop_meta[mi].live
                || self.uop_meta[mi].vsq_pos != wa.vsq_pos
                || self.uop_meta[mi].replay_freed
                || self.uop_meta[mi].cancelled
                || self.uop_meta[mi].zero_part
                || win_c
            {
                bank_free_masks[slot_bk] =
                    lq_support::pure::mask_set(bank_free_masks[slot_bk], slot_loc);
                continue;
            }
            let mut park_idx = PSQ_SZ;
            let mut pi = 0usize;
            while pi < PSQ_SZ {
                let pe = self.entries[pi];
                if pe.allocated && pe.data_only && pe.tid == wa.tid && pe.vsq_pos == wa.vsq_pos {
                    park_idx = pi;
                    break;
                }
                pi = pi.wrapping_add(1);
            }
            let mut init_data = [0u8; VLENB];
            let mut init_data_arrived = false;
            let mut init_data_valid = false;
            let mut init_amo_state = AMO_STATE_NONE;
            if park_idx < PSQ_SZ {
                let pdata = self.entries[park_idx].data;
                let mut b = 0usize;
                while b < VLENB {
                    if wa.bank_map[b].present {
                        let rb = (wa.bank_to_reg[b] as usize) & (VLENB - 1);
                        init_data[b] = pdata[rb];
                    }
                    b = b.wrapping_add(1);
                }
                init_data_arrived = true;
                if wa.is_atom_w {
                    init_amo_state = AMO_STATE_PENDING;
                } else if !wa.is_sc {
                    init_data_valid = true;
                }
            } else if wa.cbo_class != CBO_NONE {
                init_data_arrived = true;
                init_data_valid = true;
            }

            let new_gen = (self.entries[slot].alloc_gen.wrapping_add(1)) & PSQ_ALLOC_GEN_MASK;
            let bp = if wa.cbo_class != CBO_NONE && wa.cbo_class != CBO_ZERO {
                u64::MAX
            } else {
                types::pure::expand_bank_map_to_line_mask(&wa.bank_map)
            };
            let is_addr_valid = !wa.nack && !wa.has_exception;
            let va_po = (wa.vaddr & 0x0FFF) as u16;
            let pa_po = (wa.line_paddr & 0x0FFF) as u16;
            if is_addr_valid && wa.vaddr != 0 && wa.line_paddr != 0 {
                assert_eq!(
                    va_po, pa_po,
                    "PSQ §2: vaddr[11:0] must equal line_paddr[11:0] on valid translation hit"
                );
            }
            let shared_po = if is_addr_valid && pa_po != 0 { pa_po } else { va_po };
            let entry_vpn = wa.vaddr.wrapping_shr(12);
            let entry_ppn = wa.line_paddr.wrapping_shr(12);
            let entry_hash = if is_addr_valid {
                pure::compute_fwd_hash(entry_ppn)
            } else {
                0
            };
            let entry_chunk = pure::compute_chunk_present(bp);
            // Vector park-reuse clears dataValid even if a park slot existed (LSQ-99).
            if park_idx < PSQ_SZ && self.entries[park_idx].data_only && wa.may_duplicate {
                init_data_valid = false;
                init_data_arrived = false;
            }

            self.entries[slot] = PsqEntry {
                allocated: true,
                data_only: false,
                tid: wa.tid,
                vsq_id: wa.vsq_id,
                vsq_pos: wa.vsq_pos,
                link_next: PSQ_IDX_NONE,
                vpn: entry_vpn,
                ppn: entry_ppn,
                page_offset: shared_po,
                fwd_hash: entry_hash,
                chunk_present: entry_chunk,
                bank_to_reg: wa.bank_to_reg,
                byte_present: bp,
                size: wa.size,
                data: init_data,
                elem_set: if park_idx < PSQ_SZ && self.uop_meta[mi].addr_arrived_cnt == 0 {
                    [0; MAX_FLOW_NUM]
                } else {
                    wa.elem_set
                },
                bank_to_elem: if park_idx < PSQ_SZ && self.uop_meta[mi].addr_arrived_cnt == 0 {
                    0
                } else {
                    wa.bank_to_elem
                },
                memory_type: wa.memory_type,
                fault_priv: wa.priv_mode,
                cbo_class: wa.cbo_class,
                deferred_fired: false,
                deferred_pending: false,
                addr_valid: is_addr_valid,
                no_valid_translation: wa.nack,
                data_valid: init_data_valid,
                has_exception: wa.has_exception,
                data_arrived: init_data_arrived,
                is_sc: wa.is_sc,
                sc_state: SC_STATE_PENDING,
                force_virt: wa.force_virt,
                is_atom_w: wa.is_atom_w,
                amo_state: init_amo_state,
                in_flight: false,
                raw_check_settled: false,
                alloc_gen: new_gen,
                cancel_marked: false,
            };
            if self.uop_meta[mi].link_head == PSQ_IDX_NONE {
                self.uop_meta[mi].link_head = slot as u32;
                self.uop_meta[mi].link_tail = slot as u32;
            } else {
                let old_tail = self.uop_meta[mi].link_tail as usize;
                self.entries[old_tail].link_next = slot as u32;
                self.uop_meta[mi].link_tail = slot as u32;
            }
            if self.uop_meta[mi].addr_arrived_cnt == 0 {
                self.uop_meta[mi].may_duplicate = wa.may_duplicate;
            }
            self.uop_meta[mi].addr_arrived_cnt =
                self.uop_meta[mi].addr_arrived_cnt.wrapping_add(1);
            if is_addr_valid {
                self.uop_meta[mi].valid_addr_cnt =
                    self.uop_meta[mi].valid_addr_cnt.wrapping_add(1);
            }
            if init_data_valid {
                self.uop_meta[mi].data_valid_cnt =
                    self.uop_meta[mi].data_valid_cnt.wrapping_add(1);
            }
            if wa.has_exception {
                self.uop_meta[mi].has_exception = true;
            }

            if wa.is_release_call {
                assert!(
                    !self.uop_meta[mi].sta_done,
                    "PSQ::write_addr duplicate STA release call for same uop"
                );
                assert!(
                    wa.ps_ls_elem <= wa.ns_ls_elem,
                    "PSQ::write_addr psLsElem > nsLsElem"
                );
                let delta = (wa.ns_ls_elem - wa.ps_ls_elem) as usize;
                self.uop_meta[mi].ps_ls_elem_latched = wa.ps_ls_elem;
                self.uop_meta[mi].sta_done = true;
                if delta > 0 {
                    assert!(
                        (self.uop_meta[mi].ns_ls_elem_resv as usize) >= delta,
                        "PSQ::write_addr release exceeds outstanding counter"
                    );
                    self.uop_meta[mi].ns_ls_elem_resv -= delta as u8;
                    self.free_credits += delta;
                    self.outstanding_credits[wa.tid] -= delta;
                }
            }

            // Phase-gated streaming assert (LSQ-122/129): only check once phase == released (sta_done).
            if self.uop_meta[mi].sta_done {
                assert!(
                    self.uop_meta[mi].addr_arrived_cnt <= self.uop_meta[mi].ps_ls_elem_latched,
                    "PSQ §3.1: addr_arrived_cnt > psLsElem_latched after phase == released"
                );
            }

            // Refresh 3 decoded ready flags (LSQ-66/67).
            {
                let m = self.uop_meta[mi];
                let full_arr = m.sta_done && m.addr_arrived_cnt == m.ps_ls_elem_latched;
                self.uop_meta[mi].addr_rdy = full_arr && m.valid_addr_cnt >= m.ps_ls_elem_latched;
                self.uop_meta[mi].data_rdy =
                    full_arr && (m.has_exception || m.data_valid_cnt >= m.ps_ls_elem_latched);
                self.uop_meta[mi].raw_rdy =
                    full_arr && (m.has_exception || m.raw_settled_cnt >= m.ps_ls_elem_latched);
            }

            if park_idx < PSQ_SZ
                && park_idx != slot
                && self.uop_meta[mi].sta_done
                && self.uop_meta[mi].addr_arrived_cnt >= self.uop_meta[mi].ps_ls_elem_latched
            {
                self.entries[park_idx] = PSQ_ENTRY_EMPTY;
                let pbk = park_idx & (PSQ_BANKS - 1);
                let ploc = park_idx / PSQ_BANKS;
                bank_free_masks[pbk] = lq_support::pure::mask_set(bank_free_masks[pbk], ploc);
            }

            if sta_pipe_idx < PSQ_STA_PORTS {
                self.settle_sta_pipe[0][sta_pipe_idx] = SettlePair {
                    valid: true,
                    slot,
                    alloc_gen: new_gen,
                };
                sta_pipe_idx += 1;
            }
        }

        // 13. write_data (cflow / resolve / park forms, PSQ §3.2 + data_valid_cnt / data_rdy update).
        for (wd, reserved) in self.pending_wdata.drain() {
            if reserved < PSQ_SZ {
                let rbk = reserved & (PSQ_BANKS - 1);
                bank_alloc_cnt[rbk] = bank_alloc_cnt[rbk].wrapping_add(1);
            }
            if wd.form == WD_FORM_PARK {
                let mi = wd.tid.wrapping_mul(pt).wrapping_add(wd.entry_or_vsq.wrapping_rem(pt));
                let vsq_pos_u64 = wd.entry_or_vsq as u64;
                let win_c = lq_support::pure::mask_get(
                    self.state_window_cancel[wd.tid].mask,
                    wd.entry_or_vsq.wrapping_rem(pt),
                );
                if !self.uop_meta[mi].live
                    || self.uop_meta[mi].vsq_pos != vsq_pos_u64
                    || self.uop_meta[mi].replay_freed
                    || self.uop_meta[mi].cancelled
                    || win_c
                {
                    if reserved < PSQ_SZ {
                        let rbk = reserved & (PSQ_BANKS - 1);
                        let rloc = reserved / PSQ_BANKS;
                        bank_free_masks[rbk] =
                            lq_support::pure::mask_set(bank_free_masks[rbk], rloc);
                    }
                    continue;
                }
                let chain_complete = (self.uop_meta[mi].sta_done || self.uop_meta[mi].zero_part)
                    && self.uop_meta[mi].addr_arrived_cnt
                        >= self.uop_meta[mi].ps_ls_elem_latched;
                if self.uop_meta[mi].link_head != PSQ_IDX_NONE {
                    let mut cur = self.uop_meta[mi].link_head;
                    let mut hops = 0usize;
                    while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
                        let eid = cur as usize;
                        if eid < PSQ_SZ
                            && self.entries[eid].allocated
                            && !self.entries[eid].cancel_marked
                            && self.entries[eid].tid == wd.tid
                            && self.entries[eid].vsq_pos == vsq_pos_u64
                        {
                            let was_dv = self.entries[eid].data_valid;
                            let mut b = 0usize;
                            while b < VLENB {
                                if pure::derive_bank_map_from_byte_present(self.entries[eid].byte_present)[b].present {
                                    let rb =
                                        (self.entries[eid].bank_to_reg[b] as usize) & (VLENB - 1);
                                    self.entries[eid].data[b] =
                                        if wd.cbo_zero { 0 } else { wd.data[rb] };
                                }
                                b = b.wrapping_add(1);
                            }
                            self.entries[eid].data_arrived = true;
                            if wd.amo_is_capture || self.entries[eid].is_atom_w {
                                self.entries[eid].amo_state = AMO_STATE_PENDING;
                            } else if self.entries[eid].is_sc
                                && self.entries[eid].sc_state == SC_STATE_PENDING
                            {
                            } else {
                                self.entries[eid].data_valid = true;
                            }
                            if !was_dv && self.entries[eid].data_valid {
                                self.uop_meta[mi].data_valid_cnt =
                                    self.uop_meta[mi].data_valid_cnt.wrapping_add(1);
                            }
                        }
                        cur = if eid < PSQ_SZ {
                            self.entries[eid].link_next
                        } else {
                            PSQ_IDX_NONE
                        };
                        hops = hops.wrapping_add(1);
                    }
                    let m = self.uop_meta[mi];
                    let full_arr = m.sta_done && m.addr_arrived_cnt == m.ps_ls_elem_latched;
                    self.uop_meta[mi].data_rdy =
                        full_arr && (m.has_exception || m.data_valid_cnt >= m.ps_ls_elem_latched);
                }
                if chain_complete {
                    if reserved < PSQ_SZ {
                        let rbk = reserved & (PSQ_BANKS - 1);
                        let rloc = reserved / PSQ_BANKS;
                        bank_free_masks[rbk] =
                            lq_support::pure::mask_set(bank_free_masks[rbk], rloc);
                    }
                } else {
                    let mut existing = PSQ_SZ;
                    let mut pi = 0usize;
                    while pi < PSQ_SZ {
                        let pe = self.entries[pi];
                        if pe.allocated
                            && pe.data_only
                            && pe.tid == wd.tid
                            && pe.vsq_pos == vsq_pos_u64
                        {
                            existing = pi;
                            break;
                        }
                        pi = pi.wrapping_add(1);
                    }
                    if existing < PSQ_SZ {
                        if !wd.is_vec_park {
                            self.entries[existing].data =
                                if wd.cbo_zero { [0u8; VLENB] } else { wd.data };
                        }
                        self.entries[existing].data_arrived = true;
                        if wd.amo_is_capture {
                            self.entries[existing].amo_state = AMO_STATE_PENDING;
                            self.entries[existing].data_valid = false;
                        }
                        if reserved < PSQ_SZ {
                            let rbk = reserved & (PSQ_BANKS - 1);
                            let rloc = reserved / PSQ_BANKS;
                            bank_free_masks[rbk] =
                                lq_support::pure::mask_set(bank_free_masks[rbk], rloc);
                        }
                    } else {
                        assert!(
                            reserved < PSQ_SZ,
                            "PSQ::write_data park accepted without a reserved slot"
                        );
                        let slot = reserved;
                        self.entries[slot] = PsqEntry {
                            allocated: true,
                            data_only: true,
                            tid: wd.tid,
                            vsq_id: wd.vsq_id,
                            vsq_pos: vsq_pos_u64,
                            data: if wd.cbo_zero || wd.is_vec_park { [0u8; VLENB] } else { wd.data },
                            data_arrived: true,
                            amo_state: if wd.amo_is_capture {
                                AMO_STATE_PENDING
                            } else {
                                AMO_STATE_NONE
                            },
                            ..PSQ_ENTRY_EMPTY
                        };
                    }
                }
            } else if wd.form == WD_FORM_VEC_UOP {
                let mi = wd.tid.wrapping_mul(pt).wrapping_add(wd.entry_or_vsq.wrapping_rem(pt));
                if self.uop_meta[mi].live
                    && self.uop_meta[mi].vsq_pos == wd.entry_or_vsq as u64
                    && !self.uop_meta[mi].replay_freed
                    && !self.uop_meta[mi].cancelled
                {
                    let mut cur = self.uop_meta[mi].link_head;
                    let mut hops = 0usize;
                    while cur != PSQ_IDX_NONE && hops < PSQ_SZ {
                        let eid = cur as usize;
                        if eid < PSQ_SZ
                            && self.entries[eid].allocated
                            && !self.entries[eid].cancel_marked
                            && self.entries[eid].tid == wd.tid
                            && self.entries[eid].vsq_pos == wd.entry_or_vsq as u64
                        {
                            let was_dv = self.entries[eid].data_valid;
                            let mut b = 0usize;
                            while b < VLENB {
                                if pure::derive_bank_map_from_byte_present(self.entries[eid].byte_present)[b].present {
                                    let rb =
                                        (self.entries[eid].bank_to_reg[b] as usize) & (VLENB - 1);
                                    self.entries[eid].data[b] =
                                        if wd.cbo_zero { 0 } else { wd.data[rb] };
                                }
                                b = b.wrapping_add(1);
                            }
                            self.entries[eid].data_arrived = true;
                            if wd.amo_is_capture || self.entries[eid].is_atom_w {
                                self.entries[eid].amo_state = AMO_STATE_PENDING;
                            } else if self.entries[eid].is_sc
                                && self.entries[eid].sc_state == SC_STATE_PENDING
                            {
                            } else {
                                self.entries[eid].data_valid = true;
                            }
                            if !was_dv && self.entries[eid].data_valid {
                                self.uop_meta[mi].data_valid_cnt =
                                    self.uop_meta[mi].data_valid_cnt.wrapping_add(1);
                            }
                        }
                        cur = if eid < PSQ_SZ {
                            self.entries[eid].link_next
                        } else {
                            PSQ_IDX_NONE
                        };
                        hops = hops.wrapping_add(1);
                    }
                    let m = self.uop_meta[mi];
                    let full_arr = m.sta_done && m.addr_arrived_cnt == m.ps_ls_elem_latched;
                    self.uop_meta[mi].data_rdy =
                        full_arr && (m.has_exception || m.data_valid_cnt >= m.ps_ls_elem_latched);
                }
            } else if wd.form == WD_FORM_RESOLVE {
                let eid = wd.entry_or_vsq;
                if eid >= PSQ_SZ
                    || !self.entries[eid].allocated
                    || self.entries[eid].data_only
                    || self.entries[eid].tid != wd.tid
                    || self.entries[eid].vsq_pos != wd.vsq_pos
                    || self.entries[eid].alloc_gen != wd.alloc_gen
                {
                    continue;
                }
                if !self.entries[eid].cancel_marked {
                    let was_dv = self.entries[eid].data_valid;
                    self.entries[eid].sc_state = wd.sc_outcome;
                    self.entries[eid].data_valid = true;
                    if !was_dv {
                        let mi = wd.tid * pt + ((wd.vsq_pos as usize) % pt);
                        if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == wd.vsq_pos {
                            self.uop_meta[mi].data_valid_cnt =
                                self.uop_meta[mi].data_valid_cnt.wrapping_add(1);
                            let m = self.uop_meta[mi];
                            let full_arr = m.sta_done && m.addr_arrived_cnt == m.ps_ls_elem_latched;
                            self.uop_meta[mi].data_rdy = full_arr
                                && (m.has_exception || m.data_valid_cnt >= m.ps_ls_elem_latched);
                        }
                    }
                }
            } else {
                // WD_FORM_CFLOW
                let eid = wd.entry_or_vsq;
                if eid >= PSQ_SZ
                    || !self.entries[eid].allocated
                    || self.entries[eid].data_only
                    || self.entries[eid].tid != wd.tid
                    || self.entries[eid].vsq_pos != wd.vsq_pos
                    || self.entries[eid].alloc_gen != wd.alloc_gen
                {
                    continue;
                }
                let mi = wd.tid * pt + ((wd.vsq_pos as usize) % pt);
                let win_c = lq_support::pure::mask_get(
                    self.state_window_cancel[wd.tid].mask,
                    (wd.vsq_pos as usize) % pt,
                );
                if !self.entries[eid].cancel_marked && !self.uop_meta[mi].cancelled && !win_c {
                    let was_dv = self.entries[eid].data_valid;
                    if wd.cbo_zero {
                        self.entries[eid].data = [0u8; VLENB];
                        self.entries[eid].data_arrived = true;
                        self.entries[eid].data_valid = true;
                    } else {
                        let mut b = 0usize;
                        while b < VLENB {
                            if (wd.byte_lanes.wrapping_shr(b as u32) & 1) != 0 {
                                self.entries[eid].data[b] = wd.data[b];
                            }
                            b += 1;
                        }
                        self.entries[eid].data_arrived = true;
                        if wd.amo_is_capture {
                            self.entries[eid].amo_state = AMO_STATE_PENDING;
                        } else if self.entries[eid].is_sc
                            && self.entries[eid].sc_state == SC_STATE_PENDING
                        {
                        } else {
                            if self.entries[eid].amo_state == AMO_STATE_PENDING {
                                self.entries[eid].amo_state = AMO_STATE_RESOLVED;
                            }
                            self.entries[eid].data_valid = true;
                        }
                    }
                    if !was_dv && self.entries[eid].data_valid {
                        if self.uop_meta[mi].live && self.uop_meta[mi].vsq_pos == wd.vsq_pos {
                            self.uop_meta[mi].data_valid_cnt =
                                self.uop_meta[mi].data_valid_cnt.wrapping_add(1);
                            let m = self.uop_meta[mi];
                            let full_arr = m.sta_done && m.addr_arrived_cnt == m.ps_ls_elem_latched;
                            self.uop_meta[mi].data_rdy = full_arr
                                && (m.has_exception || m.data_valid_cnt >= m.ps_ls_elem_latched);
                        }
                    }
                }
            }
        }

        // 13b. 1-cycle-ahead 64-bit VStd `elem_set` prefetch using idle/reserved bank port (LSQ-84/95).
        if self.pending_vstd_req_hold.valid {
            let vp = self.pending_vstd_req_hold;
            let mi = vp.tid * pt + ((vp.vsq_pos as usize) % pt);
            let win_c = lq_support::pure::mask_get(
                self.state_window_cancel[vp.tid].mask,
                (vp.vsq_pos as usize) % pt,
            );
            let valid_entry = vp.ps_idx < PSQ_SZ
                && self.entries[vp.ps_idx].allocated
                && !self.entries[vp.ps_idx].cancel_marked
                && self.entries[vp.ps_idx].tid == vp.tid
                && self.entries[vp.ps_idx].vsq_pos == vp.vsq_pos
                && self.entries[vp.ps_idx].alloc_gen == vp.alloc_gen
                && !self.uop_meta[mi].cancelled
                && !self.uop_meta[mi].replay_freed
                && !win_c;
            if !valid_entry {
                // Withdrawn/cancelled -> reset bank deny counter if no drain waits.
                let vbk = vp.ps_idx & (PSQ_BANKS - 1);
                self.pending_vstd_req_hold = PSQ_VSTD_PREFETCH_EMPTY;
                self.drain_deny_cnt[vbk] = 0;
                self.drain_reserve_bank[vbk] = false;
            } else {
                let vbk = vp.ps_idx & (PSQ_BANKS - 1);
                if s4_bank_reads[vbk] < PSQ_DATA_READ_PORTS_PER_BANK {
                    self.state_vstd_latch = PsqVstdLatchState {
                        valid: true,
                        tid: vp.tid,
                        vsq_pos: vp.vsq_pos,
                        ps_idx: vp.ps_idx,
                        alloc_gen: vp.alloc_gen,
                        elem_set: self.entries[vp.ps_idx].elem_set,
                        bank_to_elem: self.entries[vp.ps_idx].bank_to_elem,
                    };
                    self.pending_vstd_req_hold = PSQ_VSTD_PREFETCH_EMPTY;
                    self.drain_deny_cnt[vbk] = 0;
                    self.drain_reserve_bank[vbk] = false;
                    self.bg_read_turn[vbk] = false;
                } else {
                    if self.drain_deny_cnt[vbk] < 7 {
                        self.drain_deny_cnt[vbk] += 1;
                    }
                    if self.drain_deny_cnt[vbk] as usize >= MAX_DRAIN_DENIALS
                        && !self.state_vstd_latch.valid
                    {
                        self.drain_reserve_bank[vbk] = true;
                    }
                }
            }
        }

        // 13c. Staged Forwarding s3 verify + pre-pin 2R3W bank arbitration -> s2 batch select -> s1 prefilter (PSQ §3.3, LSQ-44/54/55/63/64/69/95).
        // Step A (s3): verify current batch for each active slot, accumulate metadata, and if final batch,
        //              run pre-pin 2R3W bank arbitration for hit candidates before setting winner_pin!
        let mut s3_hit_cand = [false; LOAD_PORTS];
        let mut s3_hit_ps = [0usize; LOAD_PORTS];
        let mut s3_hit_cbo_zero = [false; LOAD_PORTS];
        let mut s3_hit_tid = [0usize; LOAD_PORTS];
        let mut s3_hit_lq = [0u32; LOAD_PORTS];
        let mut s3_hit_vsq = [0u32; LOAD_PORTS];
        let mut s3_hit_mask = [0u64; LOAD_PORTS];

        let mut l3 = 0usize;
        while l3 < LOAD_PORTS {
            let mut fs = self.fwd_slots[l3];
            if fs.s2_active && fs.s2_batch_valid {
                let q = fs.s2_query;
                let q_ppn_hi = pure::split_ppn_hi(q.line_paddr.wrapping_shr(12));
                let q_loff = ((q.line_paddr.wrapping_shr(6)) & 0x3F) as u8;
                let q_cacheable = types::pure::is_cacheable(q.memory_type);
                let q_side_effect = (q.memory_type & 0b110) != 0;

                if fs.conflict_replay {
                    // Step 1-4 removal collided with s2 candidate -> conservative incomplete (LSQ-69).
                    fs.s2_active = false;
                    fs.s2_batch_valid = false;
                    fs.s2_batch_mask = ENTRY_MASK_EMPTY;
                    fs.s2_remaining_mask = ENTRY_MASK_EMPTY;
                    fs.conflict_replay = false;
                    fs.s3_settled = true;
                    fs.s3_outcome = FWD_OUT_INCOMPLETE;
                    fs.s3_block_ref = q.sq_snap;
                    fs.s3_is_snap = true;
                    fs.s3_is_psq_bank = false;
                    fs.winner_pin = false;
                    self.fwd_slots[l3] = fs;
                } else {
                    // Verify each candidate in s2_batch_mask (high 28b PPN + line_offset + exact 64b byte_present).
                    let mut ci = 0usize;
                    while ci < PSQ_SZ {
                        if lq_support::pure::mask_get(fs.s2_batch_mask, ci) {
                            let e = self.entries[ci];
                            let e_mi = e.tid * pt + ((e.vsq_pos as usize) % pt);
                            let win_c = e.allocated
                                && lq_support::pure::mask_get(
                                    self.state_window_cancel[e.tid].mask,
                                    (e.vsq_pos as usize) % pt,
                                );
                            let meta_dead = e.allocated
                                && self.uop_meta[e_mi].live
                                && self.uop_meta[e_mi].vsq_pos == e.vsq_pos
                                && (self.uop_meta[e_mi].cancelled || self.uop_meta[e_mi].replay_freed);
                            let live_ok = e.allocated
                                && !e.data_only
                                && !e.cancel_marked
                                && !meta_dead
                                && !win_c
                                && !e.has_exception
                                && !(e.is_sc && e.sc_state == SC_STATE_FAILED)
                                && !e.no_valid_translation
                                && e.addr_valid
                                && e.tid == q.tid;
                            let hi_match = pure::split_ppn_hi(e.ppn) == q_ppn_hi
                                && (((e.page_offset.wrapping_shr(6)) & 0x3F) as u8) == q_loff;
                            if live_ok && hi_match && (e.byte_present & q.byte_set) != 0 {
                                let cls = if !(q_cacheable && types::pure::is_cacheable(e.memory_type)) {
                                    3u8
                                } else if e.cbo_class != CBO_NONE && e.cbo_class != CBO_ZERO {
                                    1u8
                                } else {
                                    2u8
                                };
                                let full_cov = (e.byte_present & q.byte_set) == q.byte_set;
                                if !fs.acc_found
                                    || types::pure::is_after(e.vsq_id, fs.acc_vsq_id, self.vsq_id_w)
                                {
                                    fs.acc_found = true;
                                    fs.acc_class = cls;
                                    fs.acc_ps_idx = ci;
                                    fs.acc_vsq_id = e.vsq_id;
                                    fs.acc_vsq_pos = e.vsq_pos;
                                    fs.acc_full_cover = full_cov;
                                    fs.acc_full_cover_cnt = if cls == 2 && full_cov { 1 } else { 0 };
                                    fs.acc_data_valid = e.data_valid;
                                    fs.acc_cbo_zero = e.cbo_class == CBO_ZERO;
                                    fs.acc_sc_pending = e.is_sc && e.sc_state == SC_STATE_PENDING;
                                    fs.acc_sc_failed = e.is_sc && e.sc_state == SC_STATE_FAILED;
                                } else if e.vsq_id == fs.acc_vsq_id && cls == 2 && full_cov {
                                    fs.acc_full_cover_cnt += 1;
                                }
                            }
                        }
                        ci += 1;
                    }
                    fs.s2_batch_valid = false;
                    fs.s2_batch_mask = ENTRY_MASK_EMPTY;

                    // If no remaining overflow batches, settle s3 outcome!
                    if lq_support::pure::mask_is_empty(fs.s2_remaining_mask) {
                        fs.s2_active = false;
                        if !fs.acc_found {
                            fs.s3_settled = true;
                            fs.s3_outcome = FWD_OUT_MISS;
                            fs.s3_block_ref = 0;
                            fs.s3_is_snap = false;
                            fs.s3_is_psq_bank = false;
                            fs.winner_pin = false;
                        } else if fs.acc_class == 1 {
                            fs.s3_settled = true;
                            fs.s3_outcome = FWD_OUT_CBO_BLOCKED;
                            fs.s3_block_ref = fs.acc_vsq_id;
                            fs.s3_is_snap = false;
                            fs.s3_is_psq_bank = false;
                            fs.winner_pin = false;
                        } else if fs.acc_class == 3 {
                            fs.s3_settled = true;
                            fs.s3_outcome = if q_side_effect {
                                FWD_OUT_MISS
                            } else {
                                FWD_OUT_INCOMPLETE
                            };
                            fs.s3_block_ref = fs.acc_vsq_id;
                            fs.s3_is_snap = false;
                            fs.s3_is_psq_bank = false;
                            fs.winner_pin = false;
                        } else {
                            let w_mi = q.tid * pt + ((fs.acc_vsq_pos as usize) % pt);
                            let w_meta = self.uop_meta[w_mi];
                            let dup_pending = w_meta.live
                                && w_meta.vsq_pos == fs.acc_vsq_pos
                                && w_meta.may_duplicate
                                && !w_meta.addr_rdy;
                            let full_cover = fs.acc_full_cover && fs.acc_full_cover_cnt == 1;
                            if fs.acc_sc_failed {
                                fs.s3_settled = true;
                                fs.s3_outcome = FWD_OUT_MISS;
                                fs.s3_block_ref = 0;
                                fs.s3_is_snap = false;
                                fs.s3_is_psq_bank = false;
                                fs.winner_pin = false;
                            } else if !full_cover {
                                fs.s3_settled = true;
                                fs.s3_outcome = FWD_OUT_INCOMPLETE;
                                fs.s3_block_ref = fs.acc_vsq_id;
                                fs.s3_is_snap = false;
                                fs.s3_is_psq_bank = false;
                                fs.winner_pin = false;
                            } else if !(fs.acc_cbo_zero || (fs.acc_data_valid && !fs.acc_sc_pending)) {
                                fs.s3_settled = true;
                                fs.s3_outcome = FWD_OUT_DATA_INVALID;
                                fs.s3_block_ref = fs.acc_vsq_id;
                                fs.s3_is_snap = false;
                                fs.s3_is_psq_bank = false;
                                fs.winner_pin = false;
                            } else if dup_pending {
                                fs.s3_settled = true;
                                fs.s3_outcome = FWD_OUT_INCOMPLETE;
                                fs.s3_block_ref = fs.acc_vsq_id;
                                fs.s3_is_snap = false;
                                fs.s3_is_psq_bank = false;
                                fs.winner_pin = false;
                            } else {
                                // Eligible HIT candidate -> enters pre-pin 2R3W bank arbitration!
                                s3_hit_cand[l3] = true;
                                s3_hit_ps[l3] = fs.acc_ps_idx;
                                s3_hit_cbo_zero[l3] = fs.acc_cbo_zero;
                                s3_hit_tid[l3] = q.tid;
                                s3_hit_lq[l3] = q.lq_idx;
                                s3_hit_vsq[l3] = fs.acc_vsq_id;
                                s3_hit_mask[l3] = q.byte_set;
                            }
                        }
                    } else {
                        // Multi-batch overflow: select next bank-local batch of ForwardSelectWidth!
                        let mut next_batch = ENTRY_MASK_EMPTY;
                        let mut picked = 0usize;
                        let mut bk = 0usize;
                        while bk < PSQ_BANKS && picked < FORWARD_SELECT_WIDTH {
                            let mut loc = 0usize;
                            while loc < bd && picked < FORWARD_SELECT_WIDTH {
                                let idx = loc * PSQ_BANKS + bk;
                                if lq_support::pure::mask_get(fs.s2_remaining_mask, idx) {
                                    next_batch = lq_support::pure::mask_set(next_batch, idx);
                                    fs.s2_remaining_mask =
                                        lq_support::pure::mask_clear(fs.s2_remaining_mask, idx);
                                    picked += 1;
                                }
                                loc += 1;
                            }
                            bk += 1;
                        }
                        fs.s2_batch_mask = next_batch;
                        fs.s2_batch_valid = picked > 0;
                    }
                    self.fwd_slots[l3] = fs;
                }
            }
            l3 += 1;
        }

        // Pre-pin 2R3W bank arbitration across s3 hit candidates (LSQ-84/95):
        // available ports per bank = PSQ_DATA_READ_PORTS_PER_BANK - (1 if drain_reserve_bank[bank] else 0).
        // Identical winner_ps_idx hits coalesce onto 1 bank port; cbo_zero uses 0 bank ports.
        let mut bank_used_ports = [0usize; PSQ_BANKS];
        let mut bank_granted_ps = [[PSQ_SZ; LOAD_PORTS]; PSQ_BANKS];
        let mut bank_granted_len = [0usize; PSQ_BANKS];
        let mut lane_done = [false; LOAD_PORTS];
        let mut arb_step = 0usize;
        while arb_step < LOAD_PORTS {
            // Pick highest-priority pending hit lane: cross-thread RR, then per-thread lq_idx age, then lane index.
            let mut best_l = LOAD_PORTS;
            let mut best_tid_rank = usize::MAX;
            let mut best_lq = 0u32;
            let mut l = 0usize;
            while l < LOAD_PORTS {
                if s3_hit_cand[l] && !lane_done[l] {
                    let tr = (s3_hit_tid[l] + NT - (self.fwd_bank_rr_tid % NT)) % NT;
                    let better = if best_l >= LOAD_PORTS {
                        true
                    } else if tr != best_tid_rank {
                        tr < best_tid_rank
                    } else if s3_hit_lq[l] != best_lq {
                        types::pure::is_before(s3_hit_lq[l], best_lq, self.vsq_id_w)
                    } else {
                        l < best_l
                    };
                    if better {
                        best_l = l;
                        best_tid_rank = tr;
                        best_lq = s3_hit_lq[l];
                    }
                }
                l += 1;
            }
            if best_l >= LOAD_PORTS {
                break;
            }
            lane_done[best_l] = true;
            let ps = s3_hit_ps[best_l];
            let bk = ps & (PSQ_BANKS - 1);
            let max_rp = PSQ_DATA_READ_PORTS_PER_BANK;
            let avail = if self.drain_reserve_bank[bk] {
                max_rp.saturating_sub(1)
            } else {
                max_rp
            };
            let mut coalesced = false;
            let mut gi = 0usize;
            while gi < bank_granted_len[bk] {
                if bank_granted_ps[bk][gi] == ps {
                    coalesced = true;
                    break;
                }
                gi += 1;
            }
            let granted = s3_hit_cbo_zero[best_l] || coalesced || bank_used_ports[bk] < avail;
            if granted {
                if !s3_hit_cbo_zero[best_l] && !coalesced {
                    bank_granted_ps[bk][bank_granted_len[bk]] = ps;
                    bank_granted_len[bk] += 1;
                    bank_used_ports[bk] += 1;
                }
                self.fwd_slots[best_l].s3_settled = true;
                self.fwd_slots[best_l].s3_outcome = FWD_OUT_HIT;
                self.fwd_slots[best_l].s3_block_ref = s3_hit_vsq[best_l];
                self.fwd_slots[best_l].s3_is_snap = false;
                self.fwd_slots[best_l].s3_is_psq_bank = false;
                self.fwd_slots[best_l].s3_mask = s3_hit_mask[best_l];
                self.fwd_slots[best_l].winner_ps_idx = ps;
                self.fwd_slots[best_l].winner_cbo_zero = s3_hit_cbo_zero[best_l];
                self.fwd_slots[best_l].winner_pin = !s3_hit_cbo_zero[best_l];
                self.fwd_bank_rr_tid = (s3_hit_tid[best_l] + 1) % NT;
            } else {
                // Losing lane replays cleanly under C_PSQ_BANK without pinning (LSQ-95).
                self.fwd_slots[best_l].s3_settled = true;
                self.fwd_slots[best_l].s3_outcome = FWD_OUT_PSQ_BANK;
                self.fwd_slots[best_l].s3_block_ref = 0;
                self.fwd_slots[best_l].s3_is_snap = false;
                self.fwd_slots[best_l].s3_is_psq_bank = true;
                self.fwd_slots[best_l].winner_pin = false;
            }
            arb_step += 1;
        }

        // Step B (s2): staged forward_query -> fwd_hash + eligibility + beat/waiting-victim C_SMF_SNAP + bank-local batch select.
        if let Some(fqs) = self.pending_fwd_staged.try_consume() {
            let mut q_i = 0usize;
            while q_i < fqs.len {
                let q = fqs.reqs[q_i];
                if q.valid && q.slot < LOAD_PORTS {
                    let sl = q.slot;
                    let q_ppn = q.line_paddr.wrapping_shr(12);
                    let q_hash = pure::compute_fwd_hash(q_ppn);
                    let q_loff = ((q.line_paddr.wrapping_shr(6)) & 0x3F) as u8;
                    let q_chunk = pure::compute_chunk_present(q.byte_set);
                    let q_side_effect = (q.memory_type & 0b110) != 0;
                    let prev_s1 = self.fwd_slots[sl];

                    // 1) Potential-match check on direct-indexed outstanding_beats (no byte_present[64], LSQ-93).
                    let mut potential_match = false;
                    let mut oi = 0usize;
                    while oi < PSQ_SZ {
                        let ob = self.outstanding_beats[oi];
                        if ob.valid
                            && ob.tid == q.tid
                            && (((ob.page_offset.wrapping_shr(6)) & 0x3F) as u8) == q_loff
                            && (ob.chunk_present & q_chunk) != 0
                            && ob.fwd_hash == q_hash
                            && types::pure::is_before(ob.vsq_id, q.sq_snap, self.vsq_id_w)
                            && !(q.pair_vsq_ref_valid && q.pair_vsq_ref == ob.vsq_id)
                        {
                            let type_ok = types::pure::is_cacheable(q.memory_type)
                                && types::pure::is_cacheable(ob.memory_type);
                            if !(q_side_effect && !type_ok) {
                                potential_match = true;
                                break;
                            }
                        }
                        oi += 1;
                    }

                    // 2) Resident entry s2 hash + eligibility + epoch side-check + waiting-victim check.
                    let mut matched = ENTRY_MASK_EMPTY;
                    let mut hit_removed = false;
                    if !potential_match {
                        let mut i = 0usize;
                        while i < PSQ_SZ {
                            let e = self.entries[i];
                            let s1_hit = !prev_s1.s1_valid
                                || lq_support::pure::mask_get(prev_s1.s1_entry_mask, i)
                                || ((((e.page_offset.wrapping_shr(6)) & 0x3F) as u8) == q_loff
                                    && (e.chunk_present & q_chunk) != 0);
                            if e.allocated
                                && !e.data_only
                                && !e.cancel_marked
                                && !e.has_exception
                                && !e.no_valid_translation
                                && e.addr_valid
                                && e.tid == q.tid
                                && s1_hit
                                && e.fwd_hash == q_hash
                                && types::pure::is_before(e.vsq_id, q.sq_snap, self.vsq_id_w)
                                && !(q.pair_vsq_ref_valid && q.pair_vsq_ref == e.vsq_id)
                            {
                                let mi = e.tid * pt + ((e.vsq_pos as usize) % pt);
                                let win_c = lq_support::pure::mask_get(
                                    self.state_window_cancel[e.tid].mask,
                                    (e.vsq_pos as usize) % pt,
                                );
                                let dead = self.uop_meta[mi].live
                                    && self.uop_meta[mi].vsq_pos == e.vsq_pos
                                    && (self.uop_meta[mi].cancelled || self.uop_meta[mi].replay_freed);
                                if !win_c && !dead {
                                    // Waiting-victim rule: drain-eligible/in-flight entry with standing pin takes C_SMF_SNAP!
                                    let is_waiting_victim = self.uop_meta[mi].can_wb
                                        && lq_support::pure::mask_get(standing_pins, i);
                                    if is_waiting_victim {
                                        potential_match = true;
                                        break;
                                    }
                                    matched = lq_support::pure::mask_set(matched, i);
                                }
                            } else if lq_support::pure::mask_get(removed_this_cycle, i)
                                && prev_s1.s1_valid
                                && lq_support::pure::mask_get(prev_s1.s1_entry_mask, i)
                            {
                                hit_removed = true;
                            }
                            i += 1;
                        }
                    }

                    let mut ns = PSQ_FWD_SLOT_STATE_EMPTY;
                    ns.s2_query = q;
                    if potential_match {
                        // Settle immediately at s2 -> C_SMF_SNAP (block_ref = sq_snap), no batch, no pin!
                        ns.s3_settled = true;
                        ns.s3_outcome = FWD_OUT_INCOMPLETE;
                        ns.s3_block_ref = q.sq_snap;
                        ns.s3_is_snap = true;
                    } else if lq_support::pure::mask_is_empty(matched) && !hit_removed {
                        // No candidate -> immediate s3 miss (or rule-1 drained-in-window exception).
                        ns.s3_settled = true;
                        ns.s3_outcome = FWD_OUT_MISS;
                        ns.s3_block_ref = 0;
                    } else {
                        // Bank-local batch selection of at most ForwardSelectWidth (8) candidates.
                        let mut first_batch = ENTRY_MASK_EMPTY;
                        let mut rem_mask = matched;
                        let mut picked = 0usize;
                        let mut bk = 0usize;
                        while bk < PSQ_BANKS && picked < FORWARD_SELECT_WIDTH {
                            let mut loc = 0usize;
                            while loc < bd && picked < FORWARD_SELECT_WIDTH {
                                let idx = loc * PSQ_BANKS + bk;
                                if lq_support::pure::mask_get(rem_mask, idx) {
                                    first_batch = lq_support::pure::mask_set(first_batch, idx);
                                    rem_mask = lq_support::pure::mask_clear(rem_mask, idx);
                                    picked += 1;
                                }
                                loc += 1;
                            }
                            bk += 1;
                        }
                        ns.s2_active = true;
                        ns.s2_batch_mask = first_batch;
                        ns.s2_remaining_mask = rem_mask;
                        ns.s2_batch_valid = true;
                        ns.conflict_replay = hit_removed;
                    }
                    self.fwd_slots[sl] = ns;
                }
                q_i += 1;
            }
        }

        // Step C (s1): forward_prefilter latch (line_offset[11:6] + chunk_present; beat compare clock-gated when empty).
        if let Some(pf) = self.pending_fwd_prefilter.try_consume() {
            let mut any_beat = false;
            let mut bi0 = 0usize;
            while bi0 < PSQ_SZ {
                if self.outstanding_beats[bi0].valid {
                    any_beat = true;
                    break;
                }
                bi0 += 1;
            }
            let mut p_i = 0usize;
            while p_i < pf.len {
                let it = pf.reqs[p_i];
                if it.valid && it.slot < LOAD_PORTS && !self.fwd_slots[it.slot].s2_active {
                    let mut emask = ENTRY_MASK_EMPTY;
                    let mut i = 0usize;
                    while i < PSQ_SZ {
                        let e = self.entries[i];
                        if e.allocated
                            && !e.data_only
                            && e.addr_valid
                            && e.tid == it.tid
                            && (((e.page_offset.wrapping_shr(6)) & 0x3F) as u8) == it.line_offset
                            && (e.chunk_present & it.chunk_mask) != 0
                        {
                            emask = lq_support::pure::mask_set(emask, i);
                        }
                        i += 1;
                    }
                    let mut bmask = ENTRY_MASK_EMPTY;
                    if any_beat {
                        let mut oi = 0usize;
                        while oi < PSQ_SZ {
                            let ob = self.outstanding_beats[oi];
                            if ob.valid
                                && ob.tid == it.tid
                                && (((ob.page_offset.wrapping_shr(6)) & 0x3F) as u8) == it.line_offset
                                && (ob.chunk_present & it.chunk_mask) != 0
                            {
                                bmask = lq_support::pure::mask_set(bmask, oi);
                            }
                            oi += 1;
                        }
                    }
                    self.fwd_slots[it.slot].s1_valid = true;
                    self.fwd_slots[it.slot].s1_entry_mask = emask;
                    self.fwd_slots[it.slot].s1_beat_mask = bmask;
                }
                p_i += 1;
            }
        }

        // 14. Stored chunked frontier walks (PSQ §3.8, PsqWalkChunk = 16, marked-range O(1) jump, dealloc clamp).
        let mut wt = 0usize;
        while wt < NT {
            let enq = if self.state_enq_ptr[wt] > self.psq_resv_ptr[wt] {
                self.state_enq_ptr[wt]
            } else {
                self.psq_resv_ptr[wt]
            };
            let dealloc = self.state_dealloc_ptr[wt];
            let m_v = self.state_marked_valid[wt];
            let m_lo = self.state_marked_lo[wt];
            let m_hi = self.state_marked_hi[wt];

            // 7 stored walk pointers: 0=st_addr, 1=data, 2=drain, 3=vis, 4=retire, 5=resp, 6=cmt
            let mut ptrs = [
                self.state_frontier_st_addr[wt],
                self.state_frontier_data[wt],
                self.state_frontier_drain[wt],
                self.state_frontier_vis[wt],
                self.state_frontier_retire[wt],
                self.state_frontier_resp[wt],
                self.state_psq_cmt_ptr[wt],
            ];
            let mut wi = 0usize;
            while wi < 7 {
                let mut ptr = ptrs[wi];
                // Marked-range O(1) jump (examines no entry, consumes no chunk).
                if m_v && ptr >= m_lo && ptr < m_hi {
                    ptr = m_hi;
                }
                let mut steps = 0usize;
                while steps < PSQ_WALK_CHUNK && ptr < enq {
                    let bit = (ptr as usize) % pt;
                    let mi = wt * pt + bit;
                    let m = self.uop_meta[mi];
                    let win_c = lq_support::pure::mask_get(self.state_window_cancel[wt].mask, bit);
                    let pass = if !m.live || m.vsq_pos != ptr || m.cancelled {
                        true
                    } else if win_c {
                        false
                    } else {
                        let drained_form = m.sta_done && m.link_head == PSQ_IDX_NONE;
                        let settled = drained_form || (m.zero_part && m.link_head == PSQ_IDX_NONE);
                        let placeholder = m.barrier && m.ns_ls_elem_resv == 0;
                        match wi {
                            0 => settled || m.addr_rdy || m.has_exception,
                            1 => settled || m.data_rdy,
                            2 => settled || placeholder,
                            3 => settled || m.raw_rdy,
                            4 => placeholder || settled || m.can_wb || ((m.addr_rdy || m.has_exception) && m.raw_rdy),
                            5 => self.resp_sealed[mi] && self.beats_accepted[mi] == self.beats_responded[mi],
                            _ => placeholder || settled || ((m.addr_rdy || m.has_exception) && m.raw_rdy),
                        }
                    };
                    if pass {
                        ptr += 1;
                        steps += 1;
                    } else {
                        break;
                    }
                }
                if ptr < dealloc {
                    ptr = dealloc;
                }
                if ptr > enq {
                    ptr = enq;
                }
                ptrs[wi] = ptr;
                wi += 1;
            }
            self.state_frontier_st_addr[wt] = ptrs[0];
            self.state_frontier_data[wt] = ptrs[1];
            self.state_frontier_drain[wt] = ptrs[2];
            self.state_frontier_vis[wt] = ptrs[3];
            self.state_frontier_retire[wt] = ptrs[4];
            self.state_frontier_resp[wt] = ptrs[5];
            self.state_psq_cmt_ptr[wt] = ptrs[6];
            wt += 1;
        }

        // DEV3-S9: PSQ §3.5a `ord_bypass` (1 beat/cycle, ORed into `has_stores_to_wb`, never decrements `stores_to_wb`).
        if let Some(ack_tid) = self.pending_ord_bypass_ack.try_consume() {
            if self.ord_bypass_inflight.valid && self.ord_bypass_inflight.tid == ack_tid {
                self.ord_bypass_beats_drained = self.ord_bypass_beats_drained.wrapping_add(1);
                if self.ord_bypass_inflight.is_last_beat {
                    self.ord_bypass_draining[ack_tid] = false;
                }
                self.ord_bypass_inflight = PSQ_ORD_BYPASS_EMPTY;
            }
        }
        if let Some(ob) = self.pending_ord_bypass.try_consume() {
            if ob.valid && ob.tid < NT && !self.ord_bypass_inflight.valid {
                self.ord_bypass_draining[ob.tid] = true;
                self.ord_bypass_inflight = ob;
            }
        }

        // Empty-queue eorn reset (PSQ §3.0).
        let mut total_out = 0usize;
        let mut t_o = 0;
        while t_o < NT {
            total_out += self.outstanding_credits[t_o];
            t_o += 1;
        }
        if total_out == 0 && self.detached_debt == 0 {
            self.eorn = ORB_SZ;
        }

        // Recompute stores_in_flight (allocated cflow entries, never reserved credits).
        let mut live_cnt = 0usize;
        let mut j = 0;
        while j < PSQ_SZ {
            if self.entries[j].allocated && !self.entries[j].data_only {
                live_cnt += 1;
            }
            j += 1;
        }
        self.stores_in_flight = live_cnt;

        // Commit banked FreeLists and rotate alloc_bank_rr.
        let mut total_alloc = 0usize;
        let mut b_c = 0;
        while b_c < PSQ_BANKS {
            total_alloc = total_alloc.wrapping_add(bank_alloc_cnt[b_c]);
            let _ = lq_support::pure::fl_commit_step_depth(
                &mut self.bank_free_lists[b_c],
                bd,
                bank_alloc_cnt[b_c],
                bank_free_masks[b_c],
                MAX_FLOW_NUM,
            );
            b_c += 1;
        }
        self.alloc_bank_rr = (self.alloc_bank_rr + total_alloc) & (PSQ_BANKS - 1);
    }
}
