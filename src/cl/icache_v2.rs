//! ICacheV2CL: Cycle-level VIPT instruction cache model,
//! converted from `icache_v2_cl.py` (`ICache_Block_Spec.md` VIPT restate).
//!
//! Key invariants & laws:
//! - VIPT geometry enforced at `construct()`: `NUM_SETS * LINE_BYTES <= 4096`
//!   (set index lies inside the 4 KiB page offset; no synonym aliasing).
//! - Per-request ITLB translation keyed by `txn_id`; late/out-of-order
//!   responses park in the TWB and run a FRESH set read + physical tag compare
//!   on arrival (Q4). Execute permission (`perm & X`) checked from ITLB resp.
//! - Coalescing MSHRs keyed on `(line_base_paddr, size)` (Q5, ADR-0052 D2);
//!   each waiter is answered with the window its OWN `vaddr` names.
//! - Tree-PLRU replacement per set.
//! - Flush FSM supports type 0 (all), type 1 (by VA via ITLB), type 2 (VA
//!   range page-by-page via ITLB). Monotonic `flush_epoch` ensures pre-fence
//!   fills answer their pre-fence waiters without installing stale lines (R1),
//!   and `FLUSH_DONE` gates `flush_ack` on full MSHR drain (P4 Q5).
//! - Reserved `FLUSH_TXN_ID = 0xFFFF` is never accepted on `icache_from_fetch`;
//!   `valid == false` presentations on fetch/flush are no-ops.
//! - PL2 back-invalidation (`ic_inv_req`/`ic_inv_ack`, PL2 spec
//!   1.2/2.4): one slot blocks new lookups of its physical line,
//!   suppresses pending fill/prefetch publication for the line,
//!   clears every matching way, and acknowledges exactly once.
//!   The VIPT index lies inside the page offset, so the physical
//!   line names the same set as every synonym.

use crate::cl::params::{CACHE_BLK_SIZE, FT_SIZE};
use crate::cl::pl2_cache::IcPrefetchPush;
use crate::cl::types::{
    FetchToICacheReq, ICacheCheckStatus, ICacheFlushAck, ICacheFlushReq, ICacheLineRef,
    ICacheMemReq, ICacheMemResp, ICacheToFetchResp, IcInvAck, IcInvReq, ITLBReq, ITLBResp,
    MMUFence, FETCH_TO_ICACHE_REQ_EMPTY, ICACHE_LINE_REF_EMPTY, IC_INV_ACK_EMPTY,
    FLUSH_INVALIDATE_ALL, FLUSH_INVALIDATE_BY_RANGE, FLUSH_INVALIDATE_BY_VA,
    ICACHE_FAULT_INSTR_ACCESS, ICACHE_FAULT_NONE, ICACHE_FLUSH_REQ_EMPTY,
    ICACHE_TO_FETCH_RESP_EMPTY, ITLB_FAULT_NONE, ITLB_PERM_X,
};
use ratchet::{cl_component, cl_impl, Bits, Caller, ClTrace, Pending, PendingBatch};

pub const FLUSH_TXN_ID: u16 = 0xFFFF;

/// FE-1 two-lane ordered Fetch request bundle. Lane 0 is the older FT.
/// `count` is 1 or 2. Acceptance is a prefix count returned to Fetch:
/// partial acceptance accepts the older lane only, never the younger
/// alone. Slice 2: lane 2, banked arrays, dual resolution/response;
/// a same-bank pair accepts the older lane only (bank conflict).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct FetchReqLanes {
    pub reqs: [FetchToICacheReq; 2],
    pub count: usize,
}

pub const FETCH_REQ_LANES_EMPTY: FetchReqLanes = FetchReqLanes {
    reqs: [FETCH_TO_ICACHE_REQ_EMPTY; 2],
    count: 0,
};

impl FetchReqLanes {
    pub fn single(req: FetchToICacheReq) -> Self {
        FetchReqLanes { reqs: [req, FETCH_TO_ICACHE_REQ_EMPTY], count: 1 }
    }
}
pub const PAGE_OFFSET_WIDTH: u32 = 12;
pub const PAGE_SIZE: u64 = 1u64 << PAGE_OFFSET_WIDTH;
pub const MAX_WAITERS_CAP: usize = 8;
pub const MAX_RESP_PUSH: usize = MAX_WAITERS_CAP + 8;

pub const FLUSH_IDLE: u8 = 0;
pub const FLUSH_TRANSLATE: u8 = 1;
pub const FLUSH_APPLY: u8 = 2;
pub const FLUSH_DONE: u8 = 3;
const FLUSH_FENCE_ISSUE: u8 = 4;
const FLUSH_FENCE_WAIT: u8 = 5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct WaiterEntry {
    pub txn_id: u16,
    pub vaddr: u64,
}

pub const WAITER_EMPTY: WaiterEntry = WaiterEntry {
    txn_id: 0,
    vaddr: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct MSHREntry {
    pub valid: bool,
    pub paddr: u64,
    pub size: usize,
    pub vaddr: u64,
    pub index: usize,
    pub ptag: u64,
    pub tid: usize,
    pub waiters: [WaiterEntry; MAX_WAITERS_CAP],
    pub num_waiters: usize,
    pub issued: bool,
    pub epoch: u64,
    pub victim: usize,
}

pub const MSHR_ENTRY_EMPTY: MSHREntry = MSHREntry {
    valid: false,
    paddr: 0,
    size: 0,
    vaddr: 0,
    index: 0,
    ptag: 0,
    tid: 0,
    waiters: [WAITER_EMPTY; MAX_WAITERS_CAP],
    num_waiters: 0,
    issued: false,
    epoch: 0,
    victim: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TWBEntry {
    pub valid: bool,
    pub txn_id: u16,
    pub vaddr: u64,
    pub tid: usize,
    pub size: usize,
    pub translated: bool,
    pub paddr: u64,
    pub epoch: u64,
    pub seq: u64,
    pub awaiting: bool,
    pub ctx: FetchToICacheReq,
    /// Slice 2: younger lane sharing the older lane's translation
    /// (same page, same context); `share_txn` names that translation.
    pub share_valid: bool,
    pub share_txn: u16,
}

pub const TWB_ENTRY_EMPTY: TWBEntry = TWBEntry {
    valid: false,
    txn_id: 0,
    vaddr: 0,
    tid: 0,
    size: 0,
    translated: false,
    paddr: 0,
    epoch: 0,
    seq: 0,
    awaiting: false,
    ctx: FETCH_TO_ICACHE_REQ_EMPTY,
    share_valid: false,
    share_txn: 0,
};

/// Internal intake bundle: accepted lanes plus bank-conflict flag.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct PendingFetch {
    lanes: FetchReqLanes,
    bank_conflict: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct MSHRAllocOp {
    mshr_id: usize,
    txn_id: u16,
    vaddr: u64,
    tid: usize,
    size: usize,
    index: usize,
    ptag: u64,
    paddr: u64,
    epoch: u64,
    victim: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct MSHRCoalesceOp {
    mshr_id: usize,
    txn_id: u16,
    vaddr: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct MSHRFillOp {
    mshr_id: usize,
    data: Bits<512>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct FlushInvOp {
    is_range: bool,
    index: usize,
    ptag: u64,
    va_lo: u64,
    va_hi: u64,
    pa_page: u64,
}

/// PL2 back-invalidation slot (PL2 spec 2.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct IcInvSlot {
    pub valid: bool,
    pub line_addr: u64,
    pub snoop_id: u16,
}

pub const IC_INV_SLOT_EMPTY: IcInvSlot = IcInvSlot {
    valid: false,
    line_addr: 0,
    snoop_id: 0,
};

pub const IC_INV_ACK_Q_DEPTH: usize = 2;
pub const IC_REVOKE_Q_DEPTH: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct ICacheStepDelta {
    twb_push: [Option<TWBEntry>; 2],
    twb_translated: [Option<(u16, u64)>; 8],
    twb_remove: [Option<u16>; 8],
    twb_void: [Option<u16>; 8],
    twb_retranslate: [Option<u16>; 2],
    skid_set: [Option<ITLBResp>; 2],
    bank_conflict_inc: bool,
    skid_clear: bool,
    skid_aged: bool,
    next_seq: u64,
    mshr_alloc: Option<MSHRAllocOp>,
    mshr_coalesce: [Option<MSHRCoalesceOp>; 2],
    mshr_free_id: Option<usize>,
    mshr_fill: Option<MSHRFillOp>,
    mshr_issue_id: Option<usize>,
    repl_update: [Option<(usize, usize)>; 2],
    resp_push: [ICacheToFetchResp; MAX_RESP_PUSH],
    resp_push_count: usize,
    resp_forwarded: usize,
    resp_pop_count: usize,
    flush_stage: u8,
    flush_type: u8,
    flush_vaddr: u64,
    flush_vaddr_end: u64,
    flush_tid: usize,
    flush_ctx: ICacheFlushReq,
    flush_page: u64,
    flush_ptag: u64,
    flush_paddr: u64,
    flush_req_sent: bool,
    flush_apply_all: bool,
    flush_inv: Option<FlushInvOp>,
    flush_epoch: u64,
    stall_coalesce_full: bool,
    pf_install: Option<(u64, u64, Bits<512>)>,
    pf_dropped: bool,
    next_ic_inv: IcInvSlot,
    /// Back-invalidation line address; commit clears both bank
    /// halves of the line (FE-1 banked arrays).
    ic_inv_apply: Option<u64>,
    ic_ack_pop: bool,
    ic_ack_push: Option<IcInvAck>,
    trace_revoke_pop: bool,
}

#[ratchet::cl_pure]
pub mod pure {
    use crate::cl::types::{FetchToICacheReq, ICacheFlushReq, ITLBReq, ITLB_ACCESS_EXECUTE};
    use ratchet::Bits;

    pub fn log2_pow2(mut n: usize) -> u32 {
        let mut b = 0u32;
        while n > 1 {
            n >>= 1;
            b += 1;
        }
        b
    }

    pub fn extract_index(vaddr: u64, block_offset_bits: u32, num_sets: usize) -> usize {
        ((vaddr.wrapping_shr(block_offset_bits)) as usize) & (num_sets - 1)
    }

    pub fn extract_ptag(paddr: u64, block_offset_bits: u32, index_bits: u32) -> u64 {
        paddr.wrapping_shr(block_offset_bits.wrapping_add(index_bits))
    }

    /// FE-1 slice 2 bank index: FT_SIZE window chunk index mod NumBanks
    /// (address bits [6:5] at the dual default of 4 banks).
    pub fn bank_index(vaddr: u64, num_banks: usize) -> usize {
        ((vaddr / crate::cl::params::FT_SIZE as u64) as usize) % num_banks
    }

    /// Set inside a bank. Half-line entries are numbered
    /// `index * chunks_per_line + chunk_in_line`; the bank holds every
    /// `num_banks`-th half, so the in-bank set is that number divided
    /// by `num_banks`. One line's halves land in an adjacent bank pair
    /// with duplicated tags; replacement stays per original set.
    pub fn bank_set(
        vaddr: u64,
        block_offset_bits: u32,
        num_sets: usize,
        line_bytes: usize,
        num_banks: usize,
    ) -> usize {
        let index = extract_index(vaddr, block_offset_bits, num_sets);
        let chunks = line_bytes / crate::cl::params::FT_SIZE;
        let chunk_in_line =
            ((vaddr as usize) & (line_bytes - 1)) / crate::cl::params::FT_SIZE;
        (index * chunks + chunk_in_line) / num_banks
    }

    /// One FT_SIZE half of a filled line, in the low window bytes.
    pub fn line_half(line_data: Bits<512>, chunk_in_line: usize) -> Bits<512> {
        let shifted = line_data >> (chunk_in_line * crate::cl::params::FT_SIZE * 8);
        let mask = Bits::<512>::ONES >> (512 - crate::cl::params::FT_SIZE * 8);
        shifted & mask
    }

    pub fn line_base_paddr(paddr: u64, line_bytes: usize) -> u64 {
        paddr & !((line_bytes as u64).wrapping_sub(1))
    }

    /// ADR-0052 D2: extract the `size`-byte window at `vaddr` from a 64B line.
    pub fn extract_window(
        line_data: Bits<512>,
        vaddr: u64,
        size: usize,
        line_bytes: usize,
    ) -> Bits<512> {
        assert!(
            size > 0
                && size <= crate::cl::params::FT_SIZE
                && size <= line_bytes
                && (size & (size - 1)) == 0,
            "ICacheV2CL: invalid window size {size}"
        );
        let offset = (vaddr as usize) & (line_bytes - 1);
        assert!(
            offset % size == 0,
            "ICacheV2CL: vaddr {vaddr:#x} not {size}-aligned (offset {offset})"
        );
        let bit_shift = offset.wrapping_mul(8);
        let win_bits = size.wrapping_mul(8);
        let shifted = line_data >> bit_shift;
        if win_bits >= 512 {
            shifted
        } else {
            let mask = Bits::<512>::ONES >> (512 - win_bits);
            shifted & mask
        }
    }

    /// Tree-PLRU victim way selection (Spec §3.7).
    pub fn plru_replace(repl_bits: u32, assoc: usize, assoc_levels: u32) -> usize {
        let mut node = 0usize;
        let mut lvl = 0u32;
        while lvl < assoc_levels {
            let bit = ((repl_bits.wrapping_shr(node as u32)) & 1) as usize;
            node = node.wrapping_mul(2).wrapping_add(1).wrapping_add(bit);
            lvl += 1;
        }
        node.wrapping_sub(assoc - 1)
    }

    /// Tree-PLRU update: point tree bits AWAY from `accessed_way` (Spec §3.7).
    pub fn plru_update(mut repl_bits: u32, accessed_way: usize, assoc_levels: u32) -> u32 {
        let mut node = 0usize;
        let mut lvl = 0u32;
        while lvl < assoc_levels {
            let shift = assoc_levels - 1 - lvl;
            let bit = (accessed_way.wrapping_shr(shift)) & 1;
            let mask = 1u32.wrapping_shl(node as u32);
            repl_bits &= !mask;
            if bit == 0 {
                repl_bits |= mask;
            }
            node = node.wrapping_mul(2).wrapping_add(1).wrapping_add(bit);
            lvl += 1;
        }
        repl_bits
    }

    /// B28: mask plain-int fields to spec section 3 widths at intake.
    /// ThreadIdWidth 4, cur_priv 2, request size log2(FT_SIZE)+1.
    pub fn normalize_fetch_req(mut req: FetchToICacheReq) -> FetchToICacheReq {
        req.tid &= 0xF;
        req.cur_priv &= 0x3;
        req.size &= (crate::cl::params::FT_SIZE << 1) - 1;
        req
    }
    pub fn normalize_flush_req(mut req: ICacheFlushReq) -> ICacheFlushReq {
        req.flush_type &= 0x3;
        req.tid &= 0xF;
        req.cur_priv &= 0x3;
        req
    }
    pub fn normalize_itlb_resp(mut resp: crate::cl::types::ITLBResp) -> crate::cl::types::ITLBResp {
        resp.perm &= 0x7;
        resp
    }
    pub fn normalize_mem_resp(
        mut resp: crate::cl::types::ICacheMemResp,
        num_mshrs: usize,
    ) -> crate::cl::types::ICacheMemResp {
        let w = log2_pow2(num_mshrs);
        resp.mshr_id &= if w == 0 { 0 } else { (1usize << w) - 1 };
        resp
    }
    /// Same translation context for a shared same-page translation.
    pub fn same_translation_context(a: FetchToICacheReq, b: FetchToICacheReq) -> bool {
        a.tid == b.tid
            && a.cur_priv == b.cur_priv
            && a.satp == b.satp
            && a.mxr == b.mxr
            && a.sum == b.sum
            && a.v == b.v
            && a.force_virt == b.force_virt
            && a.vsatp == b.vsatp
            && a.hgatp == b.hgatp
            && a.hade_m == b.hade_m
            && a.hade_h == b.hade_h
            && a.menvcfg_pbmt == b.menvcfg_pbmt
            && a.henvcfg_pbmt == b.henvcfg_pbmt
    }

    pub fn make_itlb_req_fetch(req: FetchToICacheReq) -> ITLBReq {
        ITLBReq {
            valid: true,
            txn_id: req.txn_id,
            vaddr: req.vaddr,
            tid: req.tid,
            access_type: ITLB_ACCESS_EXECUTE,
            cur_priv: req.cur_priv,
            satp: req.satp,
            mxr: req.mxr,
            sum: req.sum,
            v: req.v,
            force_virt: req.force_virt,
            vsatp: req.vsatp,
            hgatp: req.hgatp,
            hade_m: req.hade_m,
            hade_h: req.hade_h,
            menvcfg_pbmt: req.menvcfg_pbmt,
            henvcfg_pbmt: req.henvcfg_pbmt,
        }
    }

    pub fn make_itlb_req_flush(
        txn_id: u16,
        vaddr: u64,
        tid: usize,
        req: ICacheFlushReq,
    ) -> ITLBReq {
        ITLBReq {
            valid: true,
            txn_id,
            vaddr,
            tid,
            access_type: ITLB_ACCESS_EXECUTE,
            cur_priv: req.cur_priv,
            satp: req.satp,
            mxr: req.mxr,
            sum: req.sum,
            v: req.v,
            force_virt: req.force_virt,
            vsatp: req.vsatp,
            hgatp: req.hgatp,
            hade_m: req.hade_m,
            hade_h: req.hade_h,
            menvcfg_pbmt: req.menvcfg_pbmt,
            henvcfg_pbmt: req.henvcfg_pbmt,
        }
    }
}

#[cl_component]
pub struct ICacheV2CL<
    const NUM_SETS: usize = 4,
    const ASSOC: usize = 2,
    const LINE_BYTES: usize = CACHE_BLK_SIZE,
    const NUM_MSHRS: usize = 4,
    const MAX_WAITERS: usize = 8,
    const TWB_SIZE: usize = 4,
    const RESP_DEPTH: usize = 36,
    const LANES: usize = 1,
    const NUM_BANKS: usize = 1,
    const BANK_SETS: usize = 8,
> {
    // Banked VIPT tag/data arrays: [bank][set in bank][way], one
    // FT_SIZE half per entry, tag duplicated across the line's bank
    // pair. Sets per bank = NUM_SETS * (LINE_BYTES/FT_SIZE) / NUM_BANKS.
    // Tree-PLRU bits stay once per original set.
    #[state(default = [[[0; ASSOC]; BANK_SETS]; NUM_BANKS])]
    pub state_tag_ptag: [[[u64; ASSOC]; BANK_SETS]; NUM_BANKS],
    #[state(default = [[[false; ASSOC]; BANK_SETS]; NUM_BANKS])]
    pub state_tag_valid: [[[bool; ASSOC]; BANK_SETS]; NUM_BANKS],
    #[state(default = [[[Bits::<512>::ZERO; ASSOC]; BANK_SETS]; NUM_BANKS])]
    pub state_data: [[[Bits<512>; ASSOC]; BANK_SETS]; NUM_BANKS],
    #[state(default = [[[1u8; ASSOC]; BANK_SETS]; NUM_BANKS])]
    pub state_line_gen: [[[u8; ASSOC]; BANK_SETS]; NUM_BANKS],
    #[state(default = [[[0u8; ASSOC]; BANK_SETS]; NUM_BANKS])]
    pub state_trace_mask: [[[u8; ASSOC]; BANK_SETS]; NUM_BANKS],
    #[state(default = [0; NUM_SETS])]
    pub state_repl_bits: [u32; NUM_SETS],

    // Coalescing MSHRs + free stack.
    #[state(default = [MSHR_ENTRY_EMPTY; NUM_MSHRS])]
    pub state_mshr: [MSHREntry; NUM_MSHRS],
    #[state(default = [0; NUM_MSHRS])]
    state_mshr_free_list: [usize; NUM_MSHRS],
    #[state(default = NUM_MSHRS)]
    pub state_mshr_free_count: usize,
    #[state(default = true)]
    boot: bool,

    // Translation-wait buffer (TWB).
    #[state(default = [TWB_ENTRY_EMPTY; TWB_SIZE])]
    pub state_twb: [TWBEntry; TWB_SIZE],

    // Response ring.
    #[state(default = [ICACHE_TO_FETCH_RESP_EMPTY; RESP_DEPTH])]
    state_resp_q: [ICacheToFetchResp; RESP_DEPTH],
    #[state(default = 0)]
    state_resp_head: usize,
    #[state(default = 0)]
    pub state_resp_count: usize,

    // Flush FSM + backpressure flag + epoch.
    #[state(default = FLUSH_IDLE)]
    pub state_flush_stage: u8,
    #[state(default = FLUSH_INVALIDATE_ALL)]
    state_flush_type: u8,
    #[state(default = 0)]
    state_flush_vaddr: u64,
    #[state(default = 0)]
    state_flush_vaddr_end: u64,
    #[state(default = 0)]
    state_flush_tid: usize,
    #[state(default = ICACHE_FLUSH_REQ_EMPTY)]
    state_flush_ctx: ICacheFlushReq,
    #[state(default = 0)]
    state_flush_page: u64,
    #[state(default = 0)]
    state_flush_ptag: u64,
    #[state(default = 0)]
    state_flush_paddr: u64,
    #[state(default = [None; 2])]
    state_skid: [Option<ITLBResp>; 2],
    /// Skid responses have waited behind a parked resolution and
    /// take priority next cycle (Spec 4.3: no skid entry waits
    /// behind a second parked resolution in sequence).
    #[state(default = false)]
    state_skid_aged: bool,
    /// Bank-conflict probe counter (FE-1 ruling: count before hashing).
    #[state(default = 0)]
    pub state_bank_conflict_count: u64,
    #[state(default = 0)]
    state_next_seq: u64,
    #[state(default = false)]
    state_flush_req_sent: bool,
    #[state(default = false)]
    pub state_stall_coalesce_full: bool,
    #[state(default = 0)]
    pub state_flush_epoch: u64,
    // Prefetch install consumer counters (PL2 spec 1.3/3.7).
    #[state(default = 0)]
    pub state_pf_installed: u64,
    #[state(default = 0)]
    pub state_pf_dropped: u64,
    // PL2 back-invalidation slot + ack queue.
    #[state(default = IC_INV_SLOT_EMPTY)]
    pub state_ic_inv: IcInvSlot,
    #[state(default = [IC_INV_ACK_EMPTY; IC_INV_ACK_Q_DEPTH])]
    state_ic_ack_data: [IcInvAck; IC_INV_ACK_Q_DEPTH],
    #[state(default = 0)]
    state_ic_ack_head: usize,
    #[state(default = 0)]
    pub state_ic_ack_count: usize,

    // Layer 1 intake slots (`vis = bypass` so up_step consumes same cycle).
    #[pending(vis = bypass)]
    pending_fetch_req: Pending<PendingFetch>,
    #[pending(vis = bypass)]
    pending_mem_resp: Pending<ICacheMemResp>,
    #[pending(vis = bypass)]
    pending_itlb_resp: Pending<ITLBResp>,
    #[pending(vis = bypass)]
    pending_itlb_resp2: Pending<ITLBResp>,
    #[pending(vis = bypass)]
    pending_flush_req: Pending<ICacheFlushReq>,
    #[pending(vis = bypass)]
    pending_pf_push: Pending<IcPrefetchPush>,
    #[pending(vis = bypass)]
    pending_ic_inv: Pending<IcInvReq>,
    /// FE-7: trace-cache line-ref mask registration (marks way as trace-referenced).
    #[pending]
    pending_trace_mask: PendingBatch<ICacheLineRef, 4>,
    /// FE-7: queued line_ref revocations emitted on eviction / back-invalidation.
    #[state(default = [ICACHE_LINE_REF_EMPTY; IC_REVOKE_Q_DEPTH])]
    state_revoke_q: [ICacheLineRef; IC_REVOKE_Q_DEPTH],
    #[state(default = 0)]
    state_revoke_head: usize,
    #[state(default = 0)]
    pub state_revoke_count: usize,

    // Next-state staging.
    #[pending]
    next_step: Pending<ICacheStepDelta>,

    // External caller outputs.
    #[caller]
    pub icache_to_fetch: Caller<ICacheToFetchResp, ()>,
    /// F6 second response lane. Driven only at LANES=2; the
    /// single-request form leaves it unbound and never calls it,
    /// so exactly one response port stands at LANES=1. Distinct
    /// call site per lane for SV emission (per-lane ready).
    #[caller]
    pub icache_to_fetch2: Caller<ICacheToFetchResp, ()>,
    #[caller]
    pub itlb_req: Caller<ITLBReq, ()>,
    /// Slice 3 second translation lane. Driven only at LANES=2;
    /// the single-request form leaves it unbound and never calls it.
    #[caller]
    pub itlb_req2: Caller<ITLBReq, ()>,
    #[caller]
    pub mem_req: Caller<ICacheMemReq, ()>,
    #[caller]
    pub flush_ack: Caller<ICacheFlushAck, ()>,
    #[caller]
    pub mmu_fence: Caller<MMUFence, ()>,
    /// PL2 back-invalidation acknowledgment.
    #[caller]
    pub ic_inv_ack: Caller<IcInvAck, ()>,
    /// FE-7: optional line_ref revocation port to TraceDirectoryCL (bound when TRACE_ENABLE).
    #[caller]
    pub trace_revoke_out: Vec<Caller<ICacheLineRef, ()>>,
}

impl<
        const NUM_SETS: usize,
        const ASSOC: usize,
        const LINE_BYTES: usize,
        const NUM_MSHRS: usize,
        const MAX_WAITERS: usize,
        const TWB_SIZE: usize,
        const RESP_DEPTH: usize,
        const LANES: usize,
        const NUM_BANKS: usize,
        const BANK_SETS: usize,
    > ICacheV2CL<NUM_SETS, ASSOC, LINE_BYTES, NUM_MSHRS, MAX_WAITERS, TWB_SIZE, RESP_DEPTH, LANES, NUM_BANKS, BANK_SETS>
{
    pub fn construct() -> Self {
        assert!(
            NUM_SETS >= 1 && NUM_SETS.is_power_of_two(),
            "ICacheV2CL: NUM_SETS ({NUM_SETS}) must be a power of two"
        );
        assert!(
            ASSOC >= 1 && ASSOC <= 32 && ASSOC.is_power_of_two(),
            "ICacheV2CL: ASSOC ({ASSOC}) must be a power of two at most 32 (tree-PLRU bits)"
        );
        assert!(
            LINE_BYTES >= FT_SIZE && LINE_BYTES <= 64 && LINE_BYTES.is_power_of_two(),
            "ICacheV2CL: LINE_BYTES ({LINE_BYTES}) must be power of two in [{FT_SIZE}, 64]"
        );
        let index_bits = NUM_SETS.trailing_zeros();
        let offset_bits = LINE_BYTES.trailing_zeros();
        assert!(
            index_bits + offset_bits <= PAGE_OFFSET_WIDTH,
            "ICacheV2CL: VIPT geometry violated: IndexWidth({index_bits}) + BlockOffsetWidth({offset_bits}) > {PAGE_OFFSET_WIDTH}"
        );
        assert!(
            NUM_MSHRS >= 1 && NUM_MSHRS.is_power_of_two(),
            "ICacheV2CL: NUM_MSHRS ({NUM_MSHRS}) must be a power of two (MissIdWidth)"
        );
        assert!(
            MAX_WAITERS >= 1 && MAX_WAITERS <= MAX_WAITERS_CAP,
            "ICacheV2CL: MAX_WAITERS ({MAX_WAITERS}) must be in [1, {MAX_WAITERS_CAP}]"
        );
        assert!(TWB_SIZE >= 1);
        assert!(
            LANES == 1 || LANES == 2,
            "ICacheV2CL: LANES ({LANES}) must be 1 or 2 (maxFetchReqPerCycle)"
        );
        assert!(
            NUM_BANKS >= 1 && NUM_BANKS.is_power_of_two(),
            "ICacheV2CL: NUM_BANKS ({NUM_BANKS}) must be a power of two"
        );
        assert!(
            NUM_BANKS <= NUM_SETS * (LINE_BYTES / FT_SIZE),
            "ICacheV2CL: NUM_BANKS ({NUM_BANKS}) above NUM_SETS*LINE_BYTES/FT_SIZE"
        );
        assert!(
            NUM_SETS * (LINE_BYTES / FT_SIZE) % NUM_BANKS == 0
                && BANK_SETS == NUM_SETS * (LINE_BYTES / FT_SIZE) / NUM_BANKS,
            "ICacheV2CL: BANK_SETS ({BANK_SETS}) must equal NUM_SETS*(LINE_BYTES/FT_SIZE)/NUM_BANKS"
        );
        assert!(
            RESP_DEPTH >= NUM_MSHRS * MAX_WAITERS + TWB_SIZE,
            "ICacheV2CL: RESP_DEPTH ({RESP_DEPTH}) < NUM_MSHRS*MAX_WAITERS + TWB_SIZE"
        );
        let mut s = Self::cl_new();
        let mut i = 0;
        while i < NUM_MSHRS {
            s.state_mshr_free_list[i] = NUM_MSHRS - 1 - i;
            i += 1;
        }
        s.state_mshr_free_count = NUM_MSHRS;
        s.boot = false;
        s
    }

    /// Enable the optional FE-7 `trace_revoke_out` caller port before binding.
    pub fn enable_trace_revoke(&mut self) {
        self.trace_revoke_out = vec![Caller::unbound()];
    }
}

#[cl_impl]
impl<
        const NUM_SETS: usize,
        const ASSOC: usize,
        const LINE_BYTES: usize,
        const NUM_MSHRS: usize,
        const MAX_WAITERS: usize,
        const TWB_SIZE: usize,
        const RESP_DEPTH: usize,
        const LANES: usize,
        const NUM_BANKS: usize,
        const BANK_SETS: usize,
    > ICacheV2CL<NUM_SETS, ASSOC, LINE_BYTES, NUM_MSHRS, MAX_WAITERS, TWB_SIZE, RESP_DEPTH, LANES, NUM_BANKS, BANK_SETS>
{
    fn twb_free_count(&self) -> usize {
        let mut cnt = 0usize;
        let mut i = 0;
        while i < TWB_SIZE {
            if !self.state_twb[i].valid {
                cnt = cnt.wrapping_add(1);
            }
            i += 1;
        }
        cnt
    }

    /// Responses owed to Fetch (Spec 4.5/4.8, F2 ring credit):
    /// ring occupancy plus every accepted request that has not yet
    /// generated its response. An accepted request stands in
    /// exactly one of the TWB (awaiting translation, parked, or
    /// skid-held) or a miss-entry waiter list; generation moves it
    /// to the ring (or straight to Fetch from an empty ring), and
    /// delivery removes it. The count therefore names each owed
    /// response exactly once across hit, fault, fill-waiter, and
    /// epoch-void/retranslate paths, with no separate counter to
    /// drift from the structures.
    fn resp_owed_count(&self) -> usize {
        let mut owed = self.state_resp_count;
        let mut i = 0;
        while i < TWB_SIZE {
            if self.state_twb[i].valid {
                owed = owed.wrapping_add(1);
            }
            i += 1;
        }
        let mut m = 0;
        while m < NUM_MSHRS {
            if self.state_mshr[m].valid {
                owed = owed.wrapping_add(self.state_mshr[m].num_waiters);
            }
            m += 1;
        }
        owed
    }

    /// Free response-ring credit: acceptance is gated so owed
    /// responses never exceed  (Spec 4.8). Delivery to
    /// Fetch returns credit; the common case never binds because
    /// the ring (36/40) far exceeds the Fetch ledger (8/thread).
    fn resp_credit_free(&self) -> usize {
        let owed = self.resp_owed_count();
        if owed >= RESP_DEPTH {
            0
        } else {
            RESP_DEPTH - owed
        }
    }

    fn twb_find(&self, txn_id: u16) -> Option<TWBEntry> {
        let mut i = 0;
        while i < TWB_SIZE {
            let e = self.state_twb[i];
            if e.valid && e.txn_id == txn_id {
                return Some(e);
            }
            i += 1;
        }
        None
    }

    /// F4: a Fetch txn_id is outstanding from acceptance until its
    /// response is delivered. In state it stands in exactly one of
    /// the TWB (awaiting translation, parked, or skid-held), a
    /// miss-entry waiter list, or the response ring; the pending
    /// intake slot is checked at the callee. Fetch retains the
    /// ledger slot until the response arrives (Fetch spec 4.2,
    /// txn_id globally unique), and the composed response path
    /// queues through the bridge, so a legitimate reuse
    /// presentation always follows the commit that removes the
    /// txn from these structures.
    fn txn_outstanding(&self, txn_id: u16) -> bool {
        let mut i = 0;
        while i < TWB_SIZE {
            if self.state_twb[i].valid && self.state_twb[i].txn_id == txn_id {
                return true;
            }
            i += 1;
        }
        let mut si = 0;
        while si < 2 {
            if let Some(sk) = self.state_skid[si] {
                if sk.txn_id == txn_id {
                    return true;
                }
            }
            si += 1;
        }
        let mut m = 0;
        while m < NUM_MSHRS {
            let e = self.state_mshr[m];
            if e.valid {
                let mut w = 0;
                while w < e.num_waiters && w < MAX_WAITERS {
                    if e.waiters[w].txn_id == txn_id {
                        return true;
                    }
                    w += 1;
                }
            }
            m += 1;
        }
        let mut r = 0;
        while r < self.state_resp_count {
            let idx = self.state_resp_head.wrapping_add(r) % RESP_DEPTH;
            if self.state_resp_q[idx].valid && self.state_resp_q[idx].txn_id == txn_id {
                return true;
            }
            r += 1;
        }
        false
    }

    #[callee]
    pub fn twb_free_query(&self) -> usize {
        self.twb_free_count()
    }

    /// Two-lane request intake. Returns the accepted prefix count.
    /// Slice 2 accepts both lanes in different banks; a same-bank pair
    /// accepts the older lane only and counts one bank conflict. The
    /// refused younger lane stays with Fetch, unduplicated.
    /// Acceptance also takes response-ring credit (Spec 4.8):
    /// the accepted prefix never makes owed responses exceed
    /// `RESP_DEPTH`.
    #[callee(rdy = !self.pending_fetch_req.valid()
                 && self.resp_credit_free() > 0
                 && self.twb_free_count() > 0
                 && self.state_mshr_free_count > 0
                 && !self.state_stall_coalesce_full
                 && self.state_flush_stage == FLUSH_IDLE,
             vis = bypass)]
    pub fn icache_from_fetch(&mut self, lanes: FetchReqLanes) -> usize {
        assert!(
            lanes.count <= 2,
            "ICacheV2CL: protocol violation, lane count {} above 2",
            lanes.count
        );
        if lanes.count == 0 {
            return 0;
        }
        let mut accepted = lanes.count;
        if accepted > LANES {
            accepted = LANES;
        }
        if accepted > self.twb_free_count() {
            accepted = self.twb_free_count();
        }
        // F2 ring credit: the accepted prefix must fit the free
        // response credit, so owed responses stay within the ring.
        if accepted > self.resp_credit_free() {
            accepted = self.resp_credit_free();
        }
        let mut out = FETCH_REQ_LANES_EMPTY;
        let mut bank_conflict = false;
        let mut i = 0;
        while i < accepted {
            let req = lanes.reqs[i];
            if !req.valid || req.txn_id == FLUSH_TXN_ID {
                accepted = i;
                break;
            }
            // F4 producer contract: assertion only, no HW check datapath.
            let req = pure::normalize_fetch_req(req);
            assert!(
                req.size >= 1 && req.size <= FT_SIZE && (req.size & (req.size - 1)) == 0,
                "ICacheV2CL: protocol violation, request size {} not power of two in [1, {FT_SIZE}]",
                req.size
            );
            assert!(
                req.vaddr % (req.size as u64) == 0,
                "ICacheV2CL: protocol violation, vaddr {:#x} not {}-aligned",
                req.vaddr, req.size
            );
            if i == 1 {
                assert!(
                    req.txn_id != out.reqs[0].txn_id,
                    "ICacheV2CL: protocol violation, duplicate lane txn_id {}",
                    req.txn_id
                );
                if pure::bank_index(req.vaddr, NUM_BANKS)
                    == pure::bank_index(out.reqs[0].vaddr, NUM_BANKS)
                {
                    bank_conflict = true;
                    accepted = 1;
                    break;
                }
            }
            let mut pending_dup = false;
            if self.pending_fetch_req.valid() {
                let pf = self.pending_fetch_req.peek();
                let mut pi = 0;
                while pi < pf.lanes.count {
                    if pf.lanes.reqs[pi].valid && pf.lanes.reqs[pi].txn_id == req.txn_id {
                        pending_dup = true;
                    }
                    pi += 1;
                }
            }
            assert!(
                !pending_dup && !self.txn_outstanding(req.txn_id),
                "ICacheV2CL: protocol violation, duplicate outstanding txn_id {}",
                req.txn_id
            );
            out.reqs[i] = req;
            i += 1;
        }
        if accepted == 0 {
            return 0;
        }
        out.count = accepted;
        self.pending_fetch_req.set(PendingFetch {
            lanes: out,
            bank_conflict,
        });
        accepted
    }

    #[callee(rdy = !self.pending_mem_resp.valid(), vis = bypass)]
    pub fn mem_resp(&mut self, resp: ICacheMemResp) {
        self.pending_mem_resp
            .set(pure::normalize_mem_resp(resp, NUM_MSHRS));
    }

    #[callee(rdy = !self.pending_itlb_resp.valid(), vis = bypass)]
    pub fn itlb_resp(&mut self, resp: ITLBResp) {
        self.pending_itlb_resp.set(pure::normalize_itlb_resp(resp));
    }

    /// Slice 3 second translation response lane (LANES=2 only).
    #[callee(rdy = LANES == 2 && !self.pending_itlb_resp2.valid(), vis = bypass)]
    pub fn itlb_resp2(&mut self, resp: ITLBResp) {
        self.pending_itlb_resp2.set(pure::normalize_itlb_resp(resp));
    }

    #[callee(rdy = !self.pending_flush_req.valid(), vis = bypass)]
    pub fn flush_req(&mut self, req: ICacheFlushReq) {
        if !req.valid {
            return;
        }
        let req = pure::normalize_flush_req(req);
        assert!(
            req.flush_type <= FLUSH_INVALIDATE_BY_RANGE,
            "ICacheV2CL: protocol violation, flush form {} undefined",
            req.flush_type
        );
        self.pending_flush_req.set(req);
    }

    /// Current flush epoch: the prefetch source stamps each IPF
    /// request with it (PL2 spec 1.3); a push whose epoch no longer
    /// matches is cancelled at install, never published.
    #[callee]
    pub fn flush_epoch_query(&self) -> u64 {
        self.state_flush_epoch
    }

    /// ICache prefetch install consumer (PL2 `ic_prefetch_push`):
    /// epoch-qualified line delivery. Installation is speculative:
    /// it never answers a waiter and a stale epoch drops silently.
    #[callee(rdy = !self.pending_pf_push.valid(), vis = bypass)]
    pub fn ic_prefetch_push(&mut self, push: IcPrefetchPush) {
        self.pending_pf_push.set(push);
    }

    /// PL2 back-invalidation request (PL2 spec 1.2/2.4).
    /// Acceptance reserves the slot and ack capacity; the ack
    /// waits until no pending publication can restore the line.
    #[callee(rdy = !self.pending_ic_inv.valid() && !self.state_ic_inv.valid && self.state_ic_ack_count < IC_INV_ACK_Q_DEPTH, vis = bypass)]
    pub fn ic_inv_req(&mut self, req: IcInvReq) {
        self.pending_ic_inv.set(req);
    }

    /// FE-7: mark an ICache way as referenced by a resident trace entry if still live at `lref.gen`.
    #[callee(rdy = self.pending_trace_mask.len() < 4)]
    pub fn set_trace_mask(&mut self, lref: ICacheLineRef) {
        self.pending_trace_mask.push(lref);
    }

    /// Unified single-cycle step: `up_process -> up_issue -> up_forward`.
    #[once]
    pub fn up_step(&mut self) {
        let block_offset_bits = pure::log2_pow2(LINE_BYTES);
        let index_bits = pure::log2_pow2(NUM_SETS);

        let mut twb_push: [Option<TWBEntry>; 2] = [None; 2];
        let mut twb_translated: [Option<(u16, u64)>; 8] = [None; 8];
        let mut twb_remove: [Option<u16>; 8] = [None; 8];
        let mut twb_void: [Option<u16>; 8] = [None; 8];
        let mut twb_retranslate: [Option<u16>; 2] = [None; 2];
        let mut skid_set: [Option<ITLBResp>; 2] = [None; 2];
        let mut skid_clear = false;
        let skid_aged_next;
        let mut bank_conflict_inc = false;
        let mut next_seq = self.state_next_seq;
        let mut mshr_alloc: Option<MSHRAllocOp> = None;
        let mut mshr_coalesce: [Option<MSHRCoalesceOp>; 2] = [None; 2];
        let mut mshr_free_id: Option<usize> = None;
        let mut mshr_fill: Option<MSHRFillOp> = None;
        let mut repl_update: [Option<(usize, usize)>; 2] = [None; 2];

        let mut resp_push = [ICACHE_TO_FETCH_RESP_EMPTY; MAX_RESP_PUSH];
        let mut resp_push_count = 0usize;

        let mut flush_stage = self.state_flush_stage;
        let mut flush_type = self.state_flush_type;
        let mut flush_vaddr = self.state_flush_vaddr;
        let mut flush_vaddr_end = self.state_flush_vaddr_end;
        let mut flush_tid = self.state_flush_tid;
        let mut flush_ctx = self.state_flush_ctx;
        let mut flush_page = self.state_flush_page;
        let mut flush_ptag = self.state_flush_ptag;
        let mut flush_paddr = self.state_flush_paddr;
        let mut flush_req_sent = self.state_flush_req_sent;
        let mut flush_apply_all = false;
        let mut flush_inv: Option<FlushInvOp> = None;
        let mut flush_epoch = self.state_flush_epoch;
        let mut stall_coalesce_full = false;
        let mut pf_install: Option<(u64, u64, Bits<512>)> = None;
        let mut pf_dropped = false;
        // Back-invalidation slot: a request accepted this cycle
        // blocks its line from this cycle.
        let mut work_ic_inv = self.state_ic_inv;
        if !work_ic_inv.valid {
            if let Some(req) = self.pending_ic_inv.try_consume() {
                work_ic_inv = IcInvSlot {
                    valid: true,
                    line_addr: pure::line_base_paddr(req.line_addr, LINE_BYTES),
                    snoop_id: req.snoop_id,
                };
            }
        }
        let ic_inv_line: Option<u64> = if work_ic_inv.valid {
            Some(work_ic_inv.line_addr)
        } else {
            None
        };

        // ------------------------------------------------------------
        // (a) Memory response: cache fill / error (Spec §3.6)
        // ------------------------------------------------------------
        if let Some(resp) = self.pending_mem_resp.try_consume() {
            if resp.valid {
                // F4: a memory response names a live miss entry
                // (Spec 3.3/6). A stale-epoch entry is still valid:
                // flush never frees a miss entry, the ack waits for
                // drain, and the fill below answers its waiters
                // without installing. Reset frees every entry and
                // the composed neighbour/bridge queues reset with
                // it, so a response naming a free entry is never a
                // legitimate late arrival.
                assert!(
                    resp.mshr_id < NUM_MSHRS && self.state_mshr[resp.mshr_id].valid,
                    "ICacheV2CL: protocol violation, memory response for invalid/free miss entry {}",
                    resp.mshr_id
                );
                let m = self.state_mshr[resp.mshr_id];
                {
                    let stale = m.epoch != self.state_flush_epoch;
                    let mut w = 0usize;
                    while w < m.num_waiters && w < MAX_WAITERS {
                        let wt = m.waiters[w];
                        if resp.error {
                            resp_push[resp_push_count] = ICacheToFetchResp {
                                valid: true,
                                data: Bits::<512>::ZERO,
                                txn_id: wt.txn_id,
                                fault: ICACHE_FAULT_INSTR_ACCESS,
                                fault_addr: wt.vaddr,
                                fault_addr2: 0,
                                fault_inst: 0,
                                check_status: ICacheCheckStatus::Fault,
                                line_ref: ICACHE_LINE_REF_EMPTY,
                            };
                        } else {
                            let win = pure::extract_window(resp.data, wt.vaddr, m.size, LINE_BYTES);
                            resp_push[resp_push_count] = ICacheToFetchResp {
                                valid: true,
                                data: win,
                                txn_id: wt.txn_id,
                                fault: ICACHE_FAULT_NONE,
                                fault_addr: 0,
                                fault_addr2: 0,
                                fault_inst: 0,
                                check_status: ICacheCheckStatus::Data,
                                line_ref: ICACHE_LINE_REF_EMPTY,
                            };
                        }
                        resp_push_count = resp_push_count.wrapping_add(1);
                        w += 1;
                    }
                    // A pending publication for the back-invalidated
                    // line must not restore it (PL2 spec 2.4);
                    // waiters still receive their older response.
                    let inv_suppress = ic_inv_line
                        == Some(pure::line_base_paddr(m.paddr, LINE_BYTES));
                    if !resp.error && !stale && !inv_suppress {
                        mshr_fill = Some(MSHRFillOp {
                            mshr_id: resp.mshr_id,
                            data: resp.data,
                        });
                    }
                    mshr_free_id = Some(resp.mshr_id);
                }
            }
        }

        // ------------------------------------------------------------
        // (a2) Prefetch push install (PL2 spec 1.3): epoch must
        // still match and no flush may be in flight; the set index
        // comes from the physical line (VIPT index bits lie inside
        // the page offset, so PA and VA indexes agree).
        // ------------------------------------------------------------
        if let Some(push) = self.pending_pf_push.try_consume() {
            if push.epoch == self.state_flush_epoch
                && self.state_flush_stage == FLUSH_IDLE
                && ic_inv_line != Some(pure::line_base_paddr(push.line_addr, LINE_BYTES))
            {
                let ptag = pure::extract_ptag(push.line_addr, block_offset_bits, index_bits);
                let mut data = Bits::<512>::ZERO;
                let mut wi = 0usize;
                while wi < 8 {
                    let mut v = 0u64;
                    let mut bi = 0usize;
                    while bi < 8 {
                        v |= (push.line_data[wi * 8 + bi] as u64) << (bi * 8);
                        bi += 1;
                    }
                    data = data | (Bits::<512>::from_u64(v) << (wi * 64));
                    wi += 1;
                }
                pf_install = Some((push.line_addr, ptag, data));
            } else {
                pf_dropped = true;
            }
        }

        // ------------------------------------------------------------
        // (b) Fetch accept: issue translation & park in TWB (Spec §3.1/§3.4)
        // (b) Fetch accept: park lanes in TWB, issue translation
        // (Spec §3.1/§3.4). Slice 3: a same-page, same-context pair
        // shares the older lane's translation; a different-page pair
        // issues both lanes the same cycle on the two ITLB ports
        // (LANES=2). If the second port is not ready the younger lane
        // parks untranslated and issues through (b2).
        // ------------------------------------------------------------
        let mut just_accepted: [Option<TWBEntry>; 2] = [None; 2];
        let mut issued_translation = false;
        let mut issued_translation2 = false;
        if self.pending_fetch_req.valid()
            && self.state_flush_stage == FLUSH_IDLE
            && self.itlb_req.rdy()
        {
            // Peek without consuming until capacity is known: the
            // pending slot is bypass-visible, count is the accepted
            // prefix recorded at intake.
            let peek = self.pending_fetch_req.peek();
            if self.twb_free_count() >= peek.lanes.count {
                if let Some(pf) = self.pending_fetch_req.try_consume() {
                    bank_conflict_inc = pf.bank_conflict;
                    let shared = pf.lanes.count == 2
                        && (pf.lanes.reqs[0].vaddr >> PAGE_OFFSET_WIDTH)
                            == (pf.lanes.reqs[1].vaddr >> PAGE_OFFSET_WIDTH)
                        && pure::same_translation_context(pf.lanes.reqs[0], pf.lanes.reqs[1]);
                    issued_translation2 = pf.lanes.count == 2
                        && !shared
                        && LANES == 2
                        && self.itlb_req2.rdy();
                    let mut i = 0;
                    while i < pf.lanes.count {
                        let req = pf.lanes.reqs[i];
                        let entry = TWBEntry {
                            valid: true,
                            txn_id: req.txn_id,
                            vaddr: req.vaddr,
                            tid: req.tid,
                            size: req.size,
                            translated: false,
                            paddr: 0,
                            epoch: self.state_flush_epoch,
                            seq: next_seq,
                            awaiting: i == 0 || shared || issued_translation2,
                            ctx: req,
                            share_valid: i == 1 && shared,
                            share_txn: if i == 1 && shared {
                                pf.lanes.reqs[0].txn_id
                            } else {
                                0
                            },
                        };
                        next_seq = next_seq.wrapping_add(1);
                        twb_push[i] = Some(entry);
                        just_accepted[i] = Some(entry);
                        i += 1;
                    }
                    self.itlb_req
                        .call(pure::make_itlb_req_fetch(pf.lanes.reqs[0]));
                    issued_translation = true;
                    if issued_translation2 {
                        self.itlb_req2
                            .call(pure::make_itlb_req_fetch(pf.lanes.reqs[1]));
                    }
                }
            }
        }

        // (b2) Issue parked translations, oldest first, up to one per
        // free ITLB port: a younger lane whose second port was busy,
        // or epoch-voided entries retranslating (F15). Flush idle.
        if self.state_flush_stage == FLUSH_IDLE {
            let mut cands: [Option<TWBEntry>; 2] = [None; 2];
            let mut cand_count = 0usize;
            let mut i = 0;
            while i < TWB_SIZE {
                let e = self.state_twb[i];
                if e.valid && !e.translated && !e.awaiting {
                    if cand_count < 2 {
                        cands[cand_count] = Some(e);
                        cand_count += 1;
                    } else if e.seq < cands[1].unwrap().seq {
                        cands[1] = Some(e);
                    }
                    if cand_count == 2 && cands[1].unwrap().seq < cands[0].unwrap().seq {
                        let t = cands[0];
                        cands[0] = cands[1];
                        cands[1] = t;
                    }
                }
                i += 1;
            }
            let mut ci = 0;
            if !issued_translation && self.itlb_req.rdy() && ci < cand_count {
                let e = cands[ci].unwrap();
                self.itlb_req.call(pure::make_itlb_req_fetch(e.ctx));
                twb_retranslate[0] = Some(e.txn_id);
                ci += 1;
            }
            if LANES == 2
                && !issued_translation2
                && self.itlb_req2.rdy()
                && ci < cand_count
            {
                let e = cands[ci].unwrap();
                self.itlb_req2.call(pure::make_itlb_req_fetch(e.ctx));
                twb_retranslate[1] = Some(e.txn_id);
            }
        }

        // ------------------------------------------------------------
        // (c) Translation response & (d) Parked retry: up to LANES
        // resolutions, different banks, older first (Spec §4.1/§4.3).
        // ------------------------------------------------------------
        // Parked translated entries, oldest first (all of them:
        // selection needs the oldest entry in each bank).
        let mut parked: [Option<TWBEntry>; 8] = [None; 8];
        let mut parked_count = 0usize;
        {
            let mut i = 0;
            while i < TWB_SIZE {
                let e = self.state_twb[i];
                if e.valid
                    && e.translated
                    && e.epoch == self.state_flush_epoch
                    && ic_inv_line != Some(pure::line_base_paddr(e.paddr, LINE_BYTES))
                {
                    if parked_count < 8 {
                        parked[parked_count] = Some(e);
                        parked_count += 1;
                    } else if e.seq < parked[7].unwrap().seq {
                        parked[7] = Some(e);
                    }
                    // Bubble the inserted entry to its seq position.
                    let mut k = parked_count - 1;
                    while k > 0 && parked[k].unwrap().seq < parked[k - 1].unwrap().seq {
                        let t = parked[k];
                        parked[k] = parked[k - 1];
                        parked[k - 1] = t;
                        k -= 1;
                    }
                }
                i += 1;
            }
        }
        let mut new_resps: [Option<ITLBResp>; 2] = [None; 2];
        if let Some(t) = self.pending_itlb_resp.try_consume() {
            if t.valid {
                new_resps[0] = Some(t);
            }
        }
        if let Some(t) = self.pending_itlb_resp2.try_consume() {
            if t.valid {
                new_resps[1] = Some(t);
            }
        }
        // Flush-identity response is flush work, not a fetch resolution.
        // It rides lane 0 only; lane 1 always carries fetch work.
        let mut fetch_resps: [Option<ITLBResp>; 2] = [None; 2];
        let mut fetch_resp_count = 0usize;
        if let Some(t) = new_resps[1] {
            fetch_resps[fetch_resp_count] = Some(t);
            fetch_resp_count += 1;
        }
        if let Some(t) = new_resps[0] {
            if t.txn_id == FLUSH_TXN_ID {
                assert!(
                    self.state_flush_stage == FLUSH_TRANSLATE && self.state_flush_req_sent,
                    "ICacheV2CL: protocol violation, flush-identity translation response outside flush translate stage"
                );
                if t.fault != ITLB_FAULT_NONE {
                    if self.state_flush_type == FLUSH_INVALIDATE_BY_RANGE {
                        let next_page = self.state_flush_page.wrapping_add(PAGE_SIZE);
                        if next_page < self.state_flush_vaddr_end {
                            flush_page = next_page;
                            flush_req_sent = false;
                            flush_stage = FLUSH_TRANSLATE;
                        } else {
                            flush_stage = FLUSH_DONE;
                        }
                    } else {
                        flush_stage = FLUSH_DONE;
                    }
                } else {
                    flush_stage = FLUSH_APPLY;
                    flush_ptag = pure::extract_ptag(t.paddr, block_offset_bits, index_bits);
                    flush_paddr = t.paddr;
                }
            } else {
                // Lane 0 first: keep older-lane response ahead.
                fetch_resps[1] = fetch_resps[0];
                fetch_resps[0] = Some(t);
                fetch_resp_count += 1;
            }
        }
        // Resolution scheduler (Spec 4.1/4.3/5, F1 conformance):
        // up to LANES resolutions in distinct banks. Priority:
        // aged skid (waited behind parked last cycle; never waits
        // behind a second parked resolution), oldest parked,
        // unaged skid, new responses. A bank-conflict younger
        // candidate stays parked translated; a new response behind
        // full parked slots skids one cycle. Fault/permission/void
        // responses read no bank and do not consume a slot.
        let mut lookups: [Option<(TWBEntry, u64)>; 2] = [None; 2];
        let mut lookup_count = 0usize;
        let mut remove_count = 0usize;
        let mut void_count = 0usize;
        let mut translated_count = 0usize;
        // Lookup candidates per response class: (entry, paddr, resp idx).
        let mut skid_cands: [Option<(TWBEntry, u64, usize)>; 4] = [None; 4];
        let mut skid_cand_count = 0usize;
        let mut new_cands: [Option<(TWBEntry, u64, usize)>; 4] = [None; 4];
        let mut new_cand_count = 0usize;
        let mut class = 0usize;
        while class < 2 {
            let resps = if class == 0 { self.state_skid } else { fetch_resps };
            let resp_count = if class == 0 {
                let mut n = 0usize;
                let mut si = 0;
                while si < 2 {
                    if resps[si].is_some() {
                        n += 1;
                    }
                    si += 1;
                }
                n
            } else {
                fetch_resp_count
            };
            let mut ci = 0;
            while ci < resp_count {
                let t = resps[ci].unwrap();
                if class == 1 {
                    // F4: exactly one response per translation
                    // (Spec 3.4/6). A new response duplicating the
                    // skid-held response, or the other lane's
                    // same-cycle response, is a violation. The skid
                    // class itself is that one response reprocessed,
                    // never a duplicate.
                    let mut si = 0;
                    while si < 2 {
                        if let Some(sk) = self.state_skid[si] {
                            assert!(
                                sk.txn_id != t.txn_id,
                                "ICacheV2CL: protocol violation, duplicate translation response for txn_id {}",
                                t.txn_id
                            );
                        }
                        si += 1;
                    }
                    let mut k = 0;
                    while k < ci {
                        assert!(
                            resps[k].unwrap().txn_id != t.txn_id,
                            "ICacheV2CL: protocol violation, duplicate translation response for txn_id {}",
                            t.txn_id
                        );
                        k += 1;
                    }
                }
                // Primary entry plus shared sibling, if any.
                let mut entries: [Option<TWBEntry>; 2] = [None; 2];
                let mut entry_count = 0usize;
                let mut i = 0;
                while i < TWB_SIZE {
                    let e = self.state_twb[i];
                    if e.valid
                        && (e.txn_id == t.txn_id
                            || (e.share_valid && e.share_txn == t.txn_id))
                    {
                        entries[entry_count] = Some(e);
                        entry_count += 1;
                    }
                    i += 1;
                }
                let mut j = 0;
                while j < 2 {
                    if let Some(e) = just_accepted[j] {
                        if e.txn_id == t.txn_id
                            || (e.share_valid && e.share_txn == t.txn_id)
                        {
                            entries[entry_count] = Some(e);
                            entry_count += 1;
                        }
                    }
                    j += 1;
                }
                assert!(
                    entry_count > 0,
                    "ICacheV2CL: protocol violation, translation response for unknown txn_id {}",
                    t.txn_id
                );
                if entry_count == 2 && entries[1].unwrap().seq < entries[0].unwrap().seq {
                    let tmp = entries[0];
                    entries[0] = entries[1];
                    entries[1] = tmp;
                }
                if class == 1 {
                    let mut primary: Option<TWBEntry> = None;
                    let mut pi = 0;
                    while pi < entry_count {
                        let e = entries[pi].unwrap();
                        assert!(
                            e.awaiting && !e.translated,
                            "ICacheV2CL: protocol violation, duplicate translation response for txn_id {}",
                            t.txn_id
                        );
                        if e.txn_id == t.txn_id {
                            primary = Some(e);
                        }
                        pi += 1;
                    }
                    // The response names the translation identity:
                    // the primary entry issued it. A shared younger
                    // lane issued no translation of its own, so a
                    // response naming it is spurious; after an epoch
                    // void the pair retranslates separately and
                    // share_valid is clear.
                    assert!(
                        primary.is_some() && !primary.unwrap().share_valid,
                        "ICacheV2CL: protocol violation, duplicate translation response for txn_id {}",
                        t.txn_id
                    );
                }
                let mut ei = 0;
                while ei < entry_count {
                    let entry = entries[ei].unwrap();
                    if entry.epoch != self.state_flush_epoch {
                        // F15: pre-epoch translation is void on arrival.
                        twb_void[void_count] = Some(entry.txn_id);
                        void_count += 1;
                    } else if t.fault != ITLB_FAULT_NONE {
                        resp_push[resp_push_count] = ICacheToFetchResp {
                            valid: true,
                            data: Bits::<512>::ZERO,
                            txn_id: entry.txn_id,
                            fault: t.fault,
                            fault_addr: if entry.txn_id == t.txn_id {
                                t.fault_addr
                            } else {
                                entry.vaddr
                            },
                            fault_addr2: t.fault_addr2,
                            fault_inst: t.fault_inst,
                            check_status: ICacheCheckStatus::Fault,
                            line_ref: ICACHE_LINE_REF_EMPTY,
                        };
                        resp_push_count = resp_push_count.wrapping_add(1);
                        twb_remove[remove_count] = Some(entry.txn_id);
                        remove_count += 1;
                    } else if (t.perm & ITLB_PERM_X) == 0 {
                        resp_push[resp_push_count] = ICacheToFetchResp {
                            valid: true,
                            data: Bits::<512>::ZERO,
                            txn_id: entry.txn_id,
                            fault: ICACHE_FAULT_INSTR_ACCESS,
                            fault_addr: entry.vaddr,
                            fault_addr2: 0,
                            fault_inst: 0,
                            check_status: ICacheCheckStatus::Fault,
                            line_ref: ICACHE_LINE_REF_EMPTY,
                        };
                        resp_push_count = resp_push_count.wrapping_add(1);
                        twb_remove[remove_count] = Some(entry.txn_id);
                        remove_count += 1;
                    } else {
                        let paddr = if entry.txn_id == t.txn_id {
                            t.paddr
                        } else {
                            (t.paddr & !(PAGE_SIZE - 1)) | (entry.vaddr & (PAGE_SIZE - 1))
                        };
                        if class == 0 {
                            skid_cands[skid_cand_count] = Some((entry, paddr, ci));
                            skid_cand_count += 1;
                        } else {
                            new_cands[new_cand_count] = Some((entry, paddr, ci));
                            new_cand_count += 1;
                        }
                    }
                    ei += 1;
                }
                ci += 1;
            }
            class += 1;
        }
        // Candidates oldest first within each class.
        let mut a = 0;
        while a < skid_cand_count {
            let mut b = a + 1;
            while b < skid_cand_count {
                if skid_cands[b].unwrap().0.seq < skid_cands[a].unwrap().0.seq {
                    let t = skid_cands[a];
                    skid_cands[a] = skid_cands[b];
                    skid_cands[b] = t;
                }
                b += 1;
            }
            a += 1;
        }
        let mut a = 0;
        while a < new_cand_count {
            let mut b = a + 1;
            while b < new_cand_count {
                if new_cands[b].unwrap().0.seq < new_cands[a].unwrap().0.seq {
                    let t = new_cands[a];
                    new_cands[a] = new_cands[b];
                    new_cands[b] = t;
                }
                b += 1;
            }
            a += 1;
        }
        // Disposition per candidate: 0 unselected, 1 selected,
        // 2 park translated, 3 stays/goes to skid.
        let mut skid_disp = [0u8; 4];
        let mut new_disp = [0u8; 4];
        let mut parked_selected = 0usize;
        // Phase 1: aged skid.
        if self.state_skid_aged {
            let mut i = 0;
            while i < skid_cand_count {
                let (entry, paddr, _) = skid_cands[i].unwrap();
                let bank = pure::bank_index(entry.vaddr, NUM_BANKS);
                let mut conflict = false;
                let mut li = 0;
                while li < lookup_count {
                    if pure::bank_index(lookups[li].unwrap().0.vaddr, NUM_BANKS) == bank {
                        conflict = true;
                    }
                    li += 1;
                }
                if lookup_count < LANES && !conflict {
                    lookups[lookup_count] = Some((entry, paddr));
                    lookup_count += 1;
                    skid_disp[i] = 1;
                } else {
                    twb_translated[translated_count] = Some((entry.txn_id, paddr));
                    translated_count += 1;
                    skid_disp[i] = 2;
                }
                i += 1;
            }
        }
        // Phase 2: oldest parked, distinct banks.
        let mut pi = 0;
        while pi < parked_count && lookup_count < LANES {
            let e = parked[pi].unwrap();
            let bank = pure::bank_index(e.vaddr, NUM_BANKS);
            let mut conflict = false;
            let mut li = 0;
            while li < lookup_count {
                if pure::bank_index(lookups[li].unwrap().0.vaddr, NUM_BANKS) == bank {
                    conflict = true;
                }
                li += 1;
            }
            if !conflict {
                lookups[lookup_count] = Some((e, e.paddr));
                lookup_count += 1;
                parked_selected += 1;
            }
            pi += 1;
        }
        // Phase 3: unaged skid. Slot-full waits in skid (aged next
        // cycle if parked resolved); bank conflict with a free slot
        // parks translated (partial shared pair).
        if !self.state_skid_aged {
            let mut i = 0;
            while i < skid_cand_count {
                let (entry, paddr, _) = skid_cands[i].unwrap();
                let bank = pure::bank_index(entry.vaddr, NUM_BANKS);
                let mut conflict = false;
                let mut li = 0;
                while li < lookup_count {
                    if pure::bank_index(lookups[li].unwrap().0.vaddr, NUM_BANKS) == bank {
                        conflict = true;
                    }
                    li += 1;
                }
                if lookup_count < LANES && !conflict {
                    lookups[lookup_count] = Some((entry, paddr));
                    lookup_count += 1;
                    skid_disp[i] = 1;
                } else if lookup_count >= LANES {
                    skid_disp[i] = 3;
                } else {
                    twb_translated[translated_count] = Some((entry.txn_id, paddr));
                    translated_count += 1;
                    skid_disp[i] = 2;
                }
                i += 1;
            }
        }
        // Phase 4: new responses. Bank conflict parks translated;
        // slot-full behind parked skids (capacity permitting).
        let mut skid_resp_used = [false; 2];
        let mut skid_resp_count = 0usize;
        {
            let mut i = 0;
            while i < skid_cand_count {
                if skid_disp[i] == 3 && !skid_resp_used[skid_cands[i].unwrap().2] {
                    skid_resp_used[skid_cands[i].unwrap().2] = true;
                    skid_resp_count += 1;
                }
                i += 1;
            }
        }
        let mut i = 0;
        while i < new_cand_count {
            let (entry, paddr, ridx) = new_cands[i].unwrap();
            let bank = pure::bank_index(entry.vaddr, NUM_BANKS);
            let mut conflict = false;
            let mut li = 0;
            while li < lookup_count {
                if pure::bank_index(lookups[li].unwrap().0.vaddr, NUM_BANKS) == bank {
                    conflict = true;
                }
                li += 1;
            }
            if lookup_count < LANES && !conflict {
                lookups[lookup_count] = Some((entry, paddr));
                lookup_count += 1;
                new_disp[i] = 1;
            } else if lookup_count >= LANES {
                // Whole response skids only if no sibling candidate
                // was selected or parked, and skid capacity allows.
                let mut partial = false;
                let mut k = 0;
                while k < new_cand_count {
                    if new_cands[k].unwrap().2 == ridx && new_disp[k] != 0 && new_disp[k] != 3 {
                        partial = true;
                    }
                    k += 1;
                }
                let mut already = false;
                let mut k = 0;
                while k < i {
                    if new_disp[k] == 3 && new_cands[k].unwrap().2 == ridx {
                        already = true;
                    }
                    k += 1;
                }
                if !partial && (already || skid_resp_count < 2) {
                    new_disp[i] = 3;
                    if !already {
                        skid_resp_count += 1;
                    }
                } else {
                    twb_translated[translated_count] = Some((entry.txn_id, paddr));
                    translated_count += 1;
                    new_disp[i] = 2;
                }
            } else {
                twb_translated[translated_count] = Some((entry.txn_id, paddr));
                translated_count += 1;
                new_disp[i] = 2;
            }
            i += 1;
        }
        // Skid next state: clear, then re-place remaining/new skid
        // responses. Aged iff they waited behind a parked resolution.
        if self.state_skid[0].is_some() || self.state_skid[1].is_some() {
            skid_clear = true;
        }
        let mut skid_set_count = 0usize;
        {
            let mut placed = [false; 2];
            let mut i = 0;
            while i < skid_cand_count {
                let ridx = skid_cands[i].unwrap().2;
                if skid_disp[i] == 3 && !placed[ridx] {
                    placed[ridx] = true;
                    skid_set[skid_set_count] = self.state_skid[ridx];
                    skid_set_count += 1;
                }
                i += 1;
            }
            let mut placed_new = [false; 2];
            let mut i = 0;
            while i < new_cand_count {
                let ridx = new_cands[i].unwrap().2;
                if new_disp[i] == 3 && !placed_new[ridx] {
                    placed_new[ridx] = true;
                    skid_set[skid_set_count] = fetch_resps[ridx];
                    skid_set_count += 1;
                }
                i += 1;
            }
        }
        skid_aged_next = skid_set_count > 0 && parked_selected > 0;
        // Older first: miss allocation and replacement merge order.
        if lookup_count == 2 && lookups[1].unwrap().0.seq < lookups[0].unwrap().0.seq {
            let tmp = lookups[0];
            lookups[0] = lookups[1];
            lookups[1] = tmp;
        }

        // Fresh bank read + physical tag compare per lookup (Q4).
        // A lookup naming the back-invalidated line parks in the
        // TWB until the acknowledgment releases the line; the
        // parked-retry path above likewise skips that line.
        let mut repl_count = 0usize;
        let mut coalesce_count = 0usize;
        let mut li = 0;
        while li < lookup_count {
            let (entry, t_paddr) = lookups[li].unwrap();
            twb_translated[translated_count] = Some((entry.txn_id, t_paddr));
            translated_count += 1;
            if ic_inv_line == Some(pure::line_base_paddr(t_paddr, LINE_BYTES)) {
                li += 1;
                continue;
            }
            let index = pure::extract_index(entry.vaddr, block_offset_bits, NUM_SETS);
            let bank = pure::bank_index(entry.vaddr, NUM_BANKS);
            let bset = pure::bank_set(
                entry.vaddr,
                block_offset_bits,
                NUM_SETS,
                LINE_BYTES,
                NUM_BANKS,
            );
            let ptag = pure::extract_ptag(t_paddr, block_offset_bits, index_bits);
            let mut hit_way: Option<usize> = None;
            let mut way = 0;
            while way < ASSOC {
                if self.state_tag_valid[bank][bset][way]
                    && self.state_tag_ptag[bank][bset][way] == ptag
                {
                    hit_way = Some(way);
                    break;
                }
                way += 1;
            }
            if let Some(hw) = hit_way {
                let lref = ICacheLineRef {
                    valid: true,
                    set: index as u16,
                    way: hw as u8,
                    gen: self.state_line_gen[bank][bset][hw],
                };
                if entry.ctx.check_only {
                    // FE-7: check-only hit returns residency & line_ref without reading data array.
                    resp_push[resp_push_count] = ICacheToFetchResp {
                        valid: true,
                        data: Bits::<512>::ZERO,
                        txn_id: entry.txn_id,
                        fault: ICACHE_FAULT_NONE,
                        fault_addr: 0,
                        fault_addr2: 0,
                        fault_inst: 0,
                        check_status: ICacheCheckStatus::CheckHit,
                        line_ref: lref,
                    };
                } else {
                    let win = pure::extract_window(
                        self.state_data[bank][bset][hw],
                        entry.vaddr,
                        entry.size,
                        FT_SIZE,
                    );
                    resp_push[resp_push_count] = ICacheToFetchResp {
                        valid: true,
                        data: win,
                        txn_id: entry.txn_id,
                        fault: ICACHE_FAULT_NONE,
                        fault_addr: 0,
                        fault_addr2: 0,
                        fault_inst: 0,
                        check_status: ICacheCheckStatus::Data,
                        line_ref: lref,
                    };
                    repl_update[repl_count] = Some((index, hw));
                    repl_count += 1;
                }
                resp_push_count = resp_push_count.wrapping_add(1);
                twb_remove[remove_count] = Some(entry.txn_id);
                remove_count += 1;
            } else if entry.ctx.check_only {
                // FE-7: check-only miss returns CheckMiss immediately without allocating an MSHR.
                resp_push[resp_push_count] = ICacheToFetchResp {
                    valid: true,
                    data: Bits::<512>::ZERO,
                    txn_id: entry.txn_id,
                    fault: ICACHE_FAULT_NONE,
                    fault_addr: 0,
                    fault_addr2: 0,
                    fault_inst: 0,
                    check_status: ICacheCheckStatus::CheckMiss,
                    line_ref: ICACHE_LINE_REF_EMPTY,
                };
                resp_push_count = resp_push_count.wrapping_add(1);
                twb_remove[remove_count] = Some(entry.txn_id);
                remove_count += 1;
            } else {
                // Miss: coalesce on (line_base_paddr, size), skipping
                // any MSHR freed this cycle; one allocation per cycle,
                // older first. A younger same-line miss coalesces onto
                // the older lane's fresh allocation; a younger
                // different-line miss stays parked and retries.
                let line = pure::line_base_paddr(t_paddr, LINE_BYTES);
                let mut matched_mshr: Option<usize> = None;
                let mut matched_waiters = 0usize;
                // A same-line entry freed by this cycle fill: the
                // lookup skips it and parks to retry against the
                // installed line (Spec 4.3/5); it must not allocate
                // a duplicate entry for the same line (Spec 4.4).
                let mut freed_match = false;
                let mut mi = 0;
                while mi < NUM_MSHRS {
                    if mshr_free_id == Some(mi) {
                        let m = self.state_mshr[mi];
                        if m.valid
                            && m.epoch == self.state_flush_epoch
                            && pure::line_base_paddr(m.paddr, LINE_BYTES) == line
                            && m.size == entry.size
                        {
                            freed_match = true;
                        }
                    }
                    if mshr_free_id != Some(mi) {
                        let m = self.state_mshr[mi];
                        if m.valid
                            && m.epoch == self.state_flush_epoch
                            && pure::line_base_paddr(m.paddr, LINE_BYTES) == line
                            && m.size == entry.size
                        {
                            matched_mshr = Some(mi);
                            matched_waiters = m.num_waiters;
                            break;
                        }
                    }
                    mi += 1;
                }
                if matched_mshr.is_none() {
                    if let Some(al) = mshr_alloc {
                        if pure::line_base_paddr(al.paddr, LINE_BYTES) == line
                            && al.size == entry.size
                        {
                            matched_mshr = Some(al.mshr_id);
                            matched_waiters = 1;
                        }
                    }
                }
                if let Some(mid) = matched_mshr {
                    let mut queued = 0usize;
                    let mut qi = 0;
                    while qi < coalesce_count {
                        if mshr_coalesce[qi].unwrap().mshr_id == mid {
                            queued += 1;
                        }
                        qi += 1;
                    }
                    if matched_waiters + queued < MAX_WAITERS {
                        mshr_coalesce[coalesce_count] = Some(MSHRCoalesceOp {
                            mshr_id: mid,
                            txn_id: entry.txn_id,
                            vaddr: entry.vaddr,
                        });
                        coalesce_count += 1;
                        twb_remove[remove_count] = Some(entry.txn_id);
                        remove_count += 1;
                    } else {
                        stall_coalesce_full = true;
                    }
                } else if !freed_match && mshr_alloc.is_none() && self.state_mshr_free_count > 0 {
                    let mshr_id =
                        self.state_mshr_free_list[self.state_mshr_free_count.wrapping_sub(1)];
                    mshr_alloc = Some(MSHRAllocOp {
                        mshr_id,
                        txn_id: entry.txn_id,
                        vaddr: entry.vaddr,
                        tid: entry.tid,
                        size: entry.size,
                        index,
                        ptag,
                        paddr: t_paddr,
                        epoch: entry.epoch,
                        victim: pure::plru_replace(
                            self.state_repl_bits[index],
                            ASSOC,
                            pure::log2_pow2(ASSOC),
                        ),
                    });
                    twb_remove[remove_count] = Some(entry.txn_id);
                    remove_count += 1;
                }
                // Else: stays parked translated; retry next cycle.
            }
            li += 1;
        }

        // Epoch void of parked translated entries (Spec 4.3): a
        // flush accepted after an entry parked with its translation
        // voids the held translation; the entry retranslates once
        // the flush is idle. Without this scan the entry is never
        // collected (epoch mismatch) and the request is lost.
        {
            let mut i = 0;
            while i < TWB_SIZE && void_count < 8 {
                let e = self.state_twb[i];
                if e.valid && e.translated && e.epoch != self.state_flush_epoch {
                    twb_void[void_count] = Some(e.txn_id);
                    void_count += 1;
                }
                i += 1;
            }
        }

        // ------------------------------------------------------------
        // (e) Flush FSM (Spec §3.8, P4 Q5 MSHR-drain serialization)
        // ------------------------------------------------------------
        if self.state_flush_stage == FLUSH_DONE {
            let eff_free = if mshr_free_id.is_some() {
                self.state_mshr_free_count.wrapping_add(1)
            } else {
                self.state_mshr_free_count
            };
            if eff_free >= NUM_MSHRS && self.flush_ack.rdy() {
                self.flush_ack.call(ICacheFlushAck { flush_ack: true });
                flush_stage = FLUSH_IDLE;
                flush_req_sent = false;
            }
        } else if self.state_flush_stage == FLUSH_IDLE && self.pending_flush_req.valid() {
            if let Some(freq) = self.pending_flush_req.try_consume() {
                flush_epoch = self.state_flush_epoch.wrapping_add(1);
                flush_type = freq.flush_type;
                flush_vaddr = freq.vaddr;
                flush_vaddr_end = freq.vaddr_end;
                flush_tid = freq.tid;
                flush_ctx = freq;
                flush_req_sent = false;
                if freq.flush_type == FLUSH_INVALIDATE_ALL {
                    flush_stage = FLUSH_APPLY;
                } else if freq.flush_type == FLUSH_INVALIDATE_BY_VA {
                    flush_page = freq.vaddr;
                    flush_stage = FLUSH_TRANSLATE;
                } else if freq.vaddr_end <= freq.vaddr {
                    flush_stage = FLUSH_DONE;
                } else {
                    let ps = PAGE_SIZE;
                    flush_page = freq.vaddr & !(ps.wrapping_sub(1));
                    flush_stage = FLUSH_TRANSLATE;
                }
            }
        } else if self.state_flush_stage == FLUSH_TRANSLATE && !self.state_flush_req_sent {
            if self.itlb_req.rdy() {
                self.itlb_req.call(pure::make_itlb_req_flush(
                    FLUSH_TXN_ID,
                    self.state_flush_page,
                    self.state_flush_tid,
                    self.state_flush_ctx,
                ));
                flush_req_sent = true;
            }
        } else if self.state_flush_stage == FLUSH_FENCE_ISSUE {
            let Some(fence) = self.state_flush_ctx.fence else {
                panic!("ICache fence issue without a fence payload");
            };
            if self.mmu_fence.try_call(fence).is_some() {
                flush_stage = FLUSH_FENCE_WAIT;
            }
        } else if self.state_flush_stage == FLUSH_FENCE_WAIT {
            // The MMU fence port cannot accept another fence until the
            // accepted walk drain and TLB sweep have both committed.
            if self.mmu_fence.rdy() {
                flush_stage = FLUSH_DONE;
            }
        } else if self.state_flush_stage == FLUSH_APPLY {
            if self.state_flush_type == FLUSH_INVALIDATE_ALL {
                flush_apply_all = true;
                flush_stage = if self.state_flush_ctx.fence.is_some() {
                    FLUSH_FENCE_ISSUE
                } else {
                    FLUSH_DONE
                };
            } else if self.state_flush_type == FLUSH_INVALIDATE_BY_VA {
                let index =
                    pure::extract_index(self.state_flush_vaddr, block_offset_bits, NUM_SETS);
                flush_inv = Some(FlushInvOp {
                    is_range: false,
                    index,
                    ptag: self.state_flush_ptag,
                    va_lo: self.state_flush_vaddr,
                    va_hi: self.state_flush_vaddr,
                    pa_page: self.state_flush_paddr & !(PAGE_SIZE - 1),
                });
                flush_stage = FLUSH_DONE;
            } else {
                // F14 exact: lines intersecting [vaddr, vaddr_end) in this page.
                let lo = if self.state_flush_vaddr > self.state_flush_page {
                    self.state_flush_vaddr
                } else {
                    self.state_flush_page
                };
                let page_end = self.state_flush_page.wrapping_add(PAGE_SIZE);
                let hi = if self.state_flush_vaddr_end < page_end {
                    self.state_flush_vaddr_end
                } else {
                    page_end
                };
                flush_inv = Some(FlushInvOp {
                    is_range: true,
                    index: 0,
                    ptag: self.state_flush_ptag,
                    va_lo: lo,
                    va_hi: hi,
                    pa_page: self.state_flush_paddr & !(PAGE_SIZE - 1),
                });
                let next_page = self.state_flush_page.wrapping_add(PAGE_SIZE);
                if next_page < self.state_flush_vaddr_end {
                    flush_page = next_page;
                    flush_req_sent = false;
                    flush_stage = FLUSH_TRANSLATE;
                } else {
                    flush_stage = FLUSH_DONE;
                }
            }
        }

        // ------------------------------------------------------------
        // (f) Issue memory fetch for one unissued MSHR (`up_issue`)
        // ------------------------------------------------------------
        let mut mshr_issue_id: Option<usize> = None;
        let mut mi = 0;
        while mi < NUM_MSHRS {
            let m = self.state_mshr[mi];
            if m.valid && !m.issued {
                if self.mem_req.rdy() {
                    self.mem_req.call(ICacheMemReq {
                        space: 0,
                        valid: true,
                        paddr: pure::line_base_paddr(m.paddr, LINE_BYTES),
                        size: LINE_BYTES,
                        mshr_id: mi,
                        tid: m.tid,
                    });
                    mshr_issue_id = Some(mi);
                }
                break;
            }
            mi += 1;
        }

        // ------------------------------------------------------------
        // (g) Forward responses (`up_forward`)
        // ------------------------------------------------------------
        // Up to LANES responses per cycle, ring order first; fresh
        // responses send only from an empty ring (Spec §4.5).
        // F6: one caller field and call site per response lane,
        // per-lane ready. Lane 0 sends the oldest response; lane 1
        // sends the next only after lane 0 sends, so ring order
        // holds and lane-1 backpressure gives partial acceptance
        // (lane 0 only), never reordering. At LANES=1 the lane-1
        // caller is unbound and neither checked nor called.
        let mut resp_pop_count = 0usize;
        let mut resp_forwarded = 0usize;
        if self.state_resp_count > 0 {
            if self.icache_to_fetch.rdy() {
                let idx = self.state_resp_head % RESP_DEPTH;
                self.icache_to_fetch.call(self.state_resp_q[idx]);
                resp_pop_count = 1;
                if LANES == 2 && self.state_resp_count > 1 && self.icache_to_fetch2.rdy() {
                    let idx2 = self.state_resp_head.wrapping_add(1) % RESP_DEPTH;
                    self.icache_to_fetch2.call(self.state_resp_q[idx2]);
                    resp_pop_count = 2;
                }
            }
        } else if resp_push_count > 0 && self.icache_to_fetch.rdy() {
            self.icache_to_fetch.call(resp_push[0]);
            resp_forwarded = 1;
            if LANES == 2 && resp_push_count > 1 && self.icache_to_fetch2.rdy() {
                self.icache_to_fetch2.call(resp_push[1]);
                resp_forwarded = 2;
            }
        }

        // ------------------------------------------------------------
        // (h) Back-invalidation apply + ack (PL2 spec 2.4)
        // ------------------------------------------------------------
        let mut ic_inv_apply: Option<u64> = None;
        let mut ic_ack_push: Option<IcInvAck> = None;
        if work_ic_inv.valid {
            // Wait until no MSHR publication for the line is
            // pending; a fill landing this cycle is suppressed
            // above and its MSHR frees this cycle.
            let mut mshr_live = false;
            let mut mi = 0usize;
            while mi < NUM_MSHRS {
                let m = self.state_mshr[mi];
                if m.valid
                    && mshr_free_id != Some(mi)
                    && pure::line_base_paddr(m.paddr, LINE_BYTES) == work_ic_inv.line_addr
                {
                    mshr_live = true;
                }
                mi += 1;
            }
            if !mshr_live {
                ic_inv_apply = Some(work_ic_inv.line_addr);
                ic_ack_push = Some(IcInvAck {
                    snoop_id: work_ic_inv.snoop_id,
                });
                work_ic_inv = IC_INV_SLOT_EMPTY;
            }
        }
        let mut ic_ack_pop = false;
        if self.state_ic_ack_count > 0 && self.ic_inv_ack.rdy() {
            self.ic_inv_ack
                .call(self.state_ic_ack_data[self.state_ic_ack_head]);
            ic_ack_pop = true;
        }
        let mut trace_revoke_pop = false;
        if !self.trace_revoke_out.is_empty() && self.state_revoke_count > 0 {
            let rev_port = 0usize;
            if self.trace_revoke_out[rev_port].rdy() {
                self.trace_revoke_out[rev_port].call(self.state_revoke_q[self.state_revoke_head]);
                trace_revoke_pop = true;
            }
        }

        self.next_step.set(ICacheStepDelta {
            twb_push,
            twb_translated,
            twb_remove,
            twb_void,
            twb_retranslate,
            skid_set,
            skid_clear,
            skid_aged: skid_aged_next,
            bank_conflict_inc,
            next_seq,
            mshr_alloc,
            mshr_coalesce,
            mshr_free_id,
            mshr_fill,
            mshr_issue_id,
            repl_update,
            resp_push,
            resp_push_count,
            resp_forwarded,
            resp_pop_count,
            flush_stage,
            flush_type,
            flush_vaddr,
            flush_vaddr_end,
            flush_tid,
            flush_ctx,
            flush_page,
            flush_ptag,
            flush_paddr,
            flush_req_sent,
            flush_apply_all,
            flush_inv,
            flush_epoch,
            stall_coalesce_full,
            pf_install,
            pf_dropped,
            next_ic_inv: work_ic_inv,
            ic_inv_apply,
            ic_ack_pop,
            ic_ack_push,
            trace_revoke_pop,
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        if self.boot {
            let mut i = 0;
            while i < NUM_MSHRS {
                let nm = NUM_MSHRS;
                self.state_mshr_free_list[i] = nm.wrapping_sub(1).wrapping_sub(i);
                i += 1;
            }
            self.state_mshr_free_count = NUM_MSHRS;
            self.boot = false;
        }

        let assoc_levels = pure::log2_pow2(ASSOC);

        if let Some(d) = self.next_step.try_consume() {
            // 1. TWB: pushes, then translated flags, then removes.
            let mut pk = 0;
            while pk < 2 {
                if let Some(e) = d.twb_push[pk] {
                    let mut i = 0;
                    while i < TWB_SIZE {
                        if !self.state_twb[i].valid {
                            self.state_twb[i] = e;
                            break;
                        }
                        i += 1;
                    }
                }
                pk += 1;
            }
            let mut tk = 0;
            while tk < 8 {
                if let Some((t_txn, t_paddr)) = d.twb_translated[tk] {
                    let mut i = 0;
                    while i < TWB_SIZE {
                        if self.state_twb[i].valid && self.state_twb[i].txn_id == t_txn {
                            self.state_twb[i].translated = true;
                            self.state_twb[i].awaiting = false;
                            self.state_twb[i].share_valid = false;
                            self.state_twb[i].paddr = t_paddr;
                        }
                        i += 1;
                    }
                }
                if let Some(void_txn) = d.twb_void[tk] {
                    let mut i = 0;
                    while i < TWB_SIZE {
                        if self.state_twb[i].valid && self.state_twb[i].txn_id == void_txn {
                            self.state_twb[i].translated = false;
                            self.state_twb[i].awaiting = false;
                            self.state_twb[i].share_valid = false;
                            self.state_twb[i].paddr = 0;
                        }
                        i += 1;
                    }
                }
                tk += 1;
            }
            let mut rtk = 0;
            while rtk < 2 {
                if let Some(rt_txn) = d.twb_retranslate[rtk] {
                    let mut i = 0;
                    while i < TWB_SIZE {
                        if self.state_twb[i].valid && self.state_twb[i].txn_id == rt_txn {
                            self.state_twb[i].translated = false;
                            self.state_twb[i].awaiting = true;
                            self.state_twb[i].share_valid = false;
                            self.state_twb[i].epoch = self.state_flush_epoch;
                        }
                        i += 1;
                    }
                }
                rtk += 1;
            }
            if d.skid_clear {
                self.state_skid = [None; 2];
            }
            self.state_skid_aged = d.skid_aged;
            let mut sk = 0;
            while sk < 2 {
                if let Some(sk_resp) = d.skid_set[sk] {
                    let mut placed = false;
                    let mut i = 0;
                    while i < 2 {
                        if self.state_skid[i].is_none() {
                            self.state_skid[i] = Some(sk_resp);
                            placed = true;
                            break;
                        }
                        i += 1;
                    }
                    assert!(placed, "ICacheV2CL: resolution skid overflow");
                }
                sk += 1;
            }
            if d.bank_conflict_inc {
                self.state_bank_conflict_count =
                    self.state_bank_conflict_count.wrapping_add(1);
            }
            self.state_next_seq = d.next_seq;
            let mut rk = 0;
            while rk < 8 {
                if let Some(rm_txn) = d.twb_remove[rk] {
                    let mut i = 0;
                    while i < TWB_SIZE {
                        if self.state_twb[i].valid && self.state_twb[i].txn_id == rm_txn {
                            self.state_twb[i] = TWB_ENTRY_EMPTY;
                        }
                        i += 1;
                    }
                }
                rk += 1;
            }

            // 2. PLRU touch on hit; dual hits merge older first.
            let mut uk = 0;
            while uk < 2 {
                if let Some((idx, way)) = d.repl_update[uk] {
                    self.state_repl_bits[idx] =
                        pure::plru_update(self.state_repl_bits[idx], way, assoc_levels);
                }
                uk += 1;
            }

            // 3. Cache fill: both halves into the adjacent bank pair,
            // tag duplicated in each bank (Spec §4.5).
            if let Some(fill) = d.mshr_fill {
                let m = self.state_mshr[fill.mshr_id];
                let victim = m.victim;
                let chunks = LINE_BYTES / FT_SIZE;
                let line_va = m.vaddr & !((LINE_BYTES as u64) - 1);
                let bank0 = pure::bank_index(line_va, NUM_BANKS);
                let bset0 = pure::bank_set(
                    line_va,
                    pure::log2_pow2(LINE_BYTES),
                    NUM_SETS,
                    LINE_BYTES,
                    NUM_BANKS,
                );
                let mut resident = false;
                let mut w = 0;
                while w < ASSOC {
                    if self.state_tag_valid[bank0][bset0][w]
                        && self.state_tag_ptag[bank0][bset0][w] == m.ptag
                    {
                        resident = true;
                    }
                    w += 1;
                }
                if !resident {
                    let mut c = 0;
                    while c < chunks {
                        let va = line_va.wrapping_add((c * FT_SIZE) as u64);
                        let bank = pure::bank_index(va, NUM_BANKS);
                        let bset = pure::bank_set(
                            va,
                            pure::log2_pow2(LINE_BYTES),
                            NUM_SETS,
                            LINE_BYTES,
                            NUM_BANKS,
                        );
                        if c == 0
                            && self.state_tag_valid[bank][bset][victim]
                            && self.state_trace_mask[bank][bset][victim] != 0
                            && self.state_revoke_count < IC_REVOKE_Q_DEPTH
                        {
                            let dst = self.state_revoke_head.wrapping_add(self.state_revoke_count)
                                % IC_REVOKE_Q_DEPTH;
                            self.state_revoke_q[dst] = ICacheLineRef {
                                valid: true,
                                set: m.index as u16,
                                way: victim as u8,
                                gen: self.state_line_gen[bank][bset][victim],
                            };
                            self.state_revoke_count = self.state_revoke_count.wrapping_add(1);
                        }
                        self.state_tag_ptag[bank][bset][victim] = m.ptag;
                        self.state_tag_valid[bank][bset][victim] = true;
                        self.state_data[bank][bset][victim] =
                            pure::line_half(fill.data, c);
                        let ng = self.state_line_gen[bank][bset][victim].wrapping_add(1) & 0xF;
                        self.state_line_gen[bank][bset][victim] = if ng == 0 { 1 } else { ng };
                        self.state_trace_mask[bank][bset][victim] = 0;
                        c += 1;
                    }
                    self.state_repl_bits[m.index] =
                        pure::plru_update(self.state_repl_bits[m.index], victim, assoc_levels);
                }
            }

            // 3b. Prefetch install: refresh a resident copy, else
            // take the PLRU victim. A demand fill this cycle has
            // already applied, so the push never undoes it; a
            // same-line push refreshes with the fresher bytes.
            // Banked form: halves into the adjacent bank pair,
            // tag duplicated, replacement per original set.
            if d.pf_dropped {
                self.state_pf_dropped = self.state_pf_dropped.wrapping_add(1);
            }
            if let Some((line_addr, ptag, data)) = d.pf_install {
                let index = pure::extract_index(
                    line_addr,
                    pure::log2_pow2(LINE_BYTES),
                    NUM_SETS,
                );
                let bank0 = pure::bank_index(line_addr, NUM_BANKS);
                let bset0 = pure::bank_set(
                    line_addr,
                    pure::log2_pow2(LINE_BYTES),
                    NUM_SETS,
                    LINE_BYTES,
                    NUM_BANKS,
                );
                let mut way_hit: Option<usize> = None;
                let mut w = 0;
                while w < ASSOC {
                    if self.state_tag_valid[bank0][bset0][w]
                        && self.state_tag_ptag[bank0][bset0][w] == ptag
                    {
                        way_hit = Some(w);
                    }
                    w += 1;
                }
                let way = match way_hit {
                    Some(w) => w,
                    None => pure::plru_replace(self.state_repl_bits[index], ASSOC, assoc_levels),
                };
                let chunks = LINE_BYTES / FT_SIZE;
                let mut c = 0;
                while c < chunks {
                    let va = line_addr.wrapping_add((c * FT_SIZE) as u64);
                    let bank = pure::bank_index(va, NUM_BANKS);
                    let bset = pure::bank_set(
                        va,
                        pure::log2_pow2(LINE_BYTES),
                        NUM_SETS,
                        LINE_BYTES,
                        NUM_BANKS,
                    );
                    if c == 0
                        && self.state_tag_valid[bank][bset][way]
                        && self.state_trace_mask[bank][bset][way] != 0
                        && self.state_revoke_count < IC_REVOKE_Q_DEPTH
                    {
                        let dst = self.state_revoke_head.wrapping_add(self.state_revoke_count)
                            % IC_REVOKE_Q_DEPTH;
                        self.state_revoke_q[dst] = ICacheLineRef {
                            valid: true,
                            set: index as u16,
                            way: way as u8,
                            gen: self.state_line_gen[bank][bset][way],
                        };
                        self.state_revoke_count = self.state_revoke_count.wrapping_add(1);
                    }
                    self.state_tag_ptag[bank][bset][way] = ptag;
                    self.state_tag_valid[bank][bset][way] = true;
                    self.state_data[bank][bset][way] = pure::line_half(data, c);
                    let ng = self.state_line_gen[bank][bset][way].wrapping_add(1) & 0xF;
                    self.state_line_gen[bank][bset][way] = if ng == 0 { 1 } else { ng };
                    self.state_trace_mask[bank][bset][way] = 0;
                    c += 1;
                }
                self.state_repl_bits[index] =
                    pure::plru_update(self.state_repl_bits[index], way, assoc_levels);
                self.state_pf_installed = self.state_pf_installed.wrapping_add(1);
            }

            // 4. MSHR allocate (before coalesce so a younger same-line
            // lane can join the older lane's fresh entry).
            if let Some(al) = d.mshr_alloc {
                self.state_mshr_free_count = self.state_mshr_free_count.wrapping_sub(1);
                let mut waiters = [WAITER_EMPTY; MAX_WAITERS_CAP];
                waiters[0] = WaiterEntry {
                    txn_id: al.txn_id,
                    vaddr: al.vaddr,
                };
                self.state_mshr[al.mshr_id] = MSHREntry {
                    valid: true,
                    paddr: al.paddr,
                    size: al.size,
                    vaddr: al.vaddr,
                    index: al.index,
                    ptag: al.ptag,
                    tid: al.tid,
                    waiters,
                    num_waiters: 1,
                    issued: false,
                    epoch: al.epoch,
                    victim: al.victim,
                };
            }

            // 5. MSHR coalesce.
            let mut ck = 0;
            while ck < 2 {
                if let Some(co) = d.mshr_coalesce[ck] {
                    let nw = self.state_mshr[co.mshr_id].num_waiters;
                    if nw < MAX_WAITERS {
                        self.state_mshr[co.mshr_id].waiters[nw] = WaiterEntry {
                            txn_id: co.txn_id,
                            vaddr: co.vaddr,
                        };
                        self.state_mshr[co.mshr_id].num_waiters = nw.wrapping_add(1);
                    }
                }
                ck += 1;
            }

            // 6. MSHR issued flag.
            if let Some(iid) = d.mshr_issue_id {
                self.state_mshr[iid].issued = true;
            }

            // 7. MSHR free (LAST of MSHR ops so free-stack push stays consistent).
            if let Some(fid) = d.mshr_free_id {
                self.state_mshr[fid].valid = false;
                self.state_mshr[fid].num_waiters = 0;
                self.state_mshr[fid].issued = false;
                self.state_mshr_free_list[self.state_mshr_free_count] = fid;
                self.state_mshr_free_count = self.state_mshr_free_count.wrapping_add(1);
            }

            // 8. Response ring: pops, then unforwarded pushes.
            let mut popped = 0usize;
            while popped < d.resp_pop_count && self.state_resp_count > 0 {
                self.state_resp_q[self.state_resp_head] = ICACHE_TO_FETCH_RESP_EMPTY;
                self.state_resp_head = self.state_resp_head.wrapping_add(1) % RESP_DEPTH;
                self.state_resp_count = self.state_resp_count.wrapping_sub(1);
                popped += 1;
            }
            let mut ri = d.resp_forwarded;
            while ri < d.resp_push_count {
                let tail = self.state_resp_head.wrapping_add(self.state_resp_count) % RESP_DEPTH;
                self.state_resp_q[tail] = d.resp_push[ri];
                self.state_resp_count = self.state_resp_count.wrapping_add(1);
                ri += 1;
            }
            assert!(self.state_resp_count <= RESP_DEPTH);

            // 9. Flush application: every bank; invalidation clears
            // both halves of the line pair.
            if d.flush_apply_all {
                let bank_sets = BANK_SETS;
                let mut bank = 0;
                while bank < NUM_BANKS {
                    let mut st = 0;
                    while st < bank_sets {
                        let mut w = 0;
                        while w < ASSOC {
                            self.state_tag_valid[bank][st][w] = false;
                            let ng = self.state_line_gen[bank][st][w].wrapping_add(1) & 0xF;
                            self.state_line_gen[bank][st][w] = if ng == 0 { 1 } else { ng };
                            self.state_trace_mask[bank][st][w] = 0;
                            w += 1;
                        }
                        st += 1;
                    }
                    bank += 1;
                }
            }
            if let Some(inv) = d.flush_inv {
                let chunks = LINE_BYTES / FT_SIZE;
                if inv.is_range {
                    let line_mask = (LINE_BYTES as u64) - 1;
                    let mut va = inv.va_lo & !line_mask;
                    while va < inv.va_hi {
                        let pa = inv.pa_page | (va & (PAGE_SIZE - 1));
                        let ptag = pure::extract_ptag(
                            pa,
                            pure::log2_pow2(LINE_BYTES),
                            pure::log2_pow2(NUM_SETS),
                        );
                        let mut c = 0;
                        while c < chunks {
                            let hva = va.wrapping_add((c * FT_SIZE) as u64);
                            let bank = pure::bank_index(hva, NUM_BANKS);
                            let bset = pure::bank_set(
                                hva,
                                pure::log2_pow2(LINE_BYTES),
                                NUM_SETS,
                                LINE_BYTES,
                                NUM_BANKS,
                            );
                            let mut w = 0;
                            while w < ASSOC {
                                if self.state_tag_valid[bank][bset][w]
                                    && self.state_tag_ptag[bank][bset][w] == ptag
                                {
                                    self.state_tag_valid[bank][bset][w] = false;
                                    let ng = self.state_line_gen[bank][bset][w].wrapping_add(1) & 0xF;
                                    self.state_line_gen[bank][bset][w] = if ng == 0 { 1 } else { ng };
                                    self.state_trace_mask[bank][bset][w] = 0;
                                }
                                w += 1;
                            }
                            c += 1;
                        }
                        va = va.wrapping_add(LINE_BYTES as u64);
                    }
                } else {
                    let line_va = inv.va_lo & !((LINE_BYTES as u64) - 1);
                    let mut c = 0;
                    while c < chunks {
                        let hva = line_va.wrapping_add((c * FT_SIZE) as u64);
                        let bank = pure::bank_index(hva, NUM_BANKS);
                        let bset = pure::bank_set(
                            hva,
                            pure::log2_pow2(LINE_BYTES),
                            NUM_SETS,
                            LINE_BYTES,
                            NUM_BANKS,
                        );
                        let mut w = 0;
                        while w < ASSOC {
                            if self.state_tag_valid[bank][bset][w]
                                && self.state_tag_ptag[bank][bset][w] == inv.ptag
                            {
                                self.state_tag_valid[bank][bset][w] = false;
                                    let ng = self.state_line_gen[bank][bset][w].wrapping_add(1) & 0xF;
                                    self.state_line_gen[bank][bset][w] = if ng == 0 { 1 } else { ng };
                                    self.state_trace_mask[bank][bset][w] = 0;
                            }
                            w += 1;
                        }
                        c += 1;
                    }
                }
            }

            // 9b. Back-invalidation: clear every matching way
            // (after fill/pf install above, so a same-cycle
            // publication cannot survive it), slot and ack queue.
            if let Some(line_addr) = d.ic_inv_apply {
                // Bank/set index bits lie inside the page offset,
                // so the physical line address names the same
                // bank pair a virtual address would.
                let inv_idx = pure::extract_index(
                    line_addr,
                    pure::log2_pow2(LINE_BYTES),
                    NUM_SETS,
                );
                let ptag = pure::extract_ptag(
                    line_addr,
                    pure::log2_pow2(LINE_BYTES),
                    pure::log2_pow2(NUM_SETS),
                );
                let chunks = LINE_BYTES / FT_SIZE;
                let mut c = 0;
                while c < chunks {
                    let hva = line_addr.wrapping_add((c * FT_SIZE) as u64);
                    let bank = pure::bank_index(hva, NUM_BANKS);
                    let bset = pure::bank_set(
                        hva,
                        pure::log2_pow2(LINE_BYTES),
                        NUM_SETS,
                        LINE_BYTES,
                        NUM_BANKS,
                    );
                    let mut w = 0;
                    while w < ASSOC {
                        if self.state_tag_valid[bank][bset][w]
                            && self.state_tag_ptag[bank][bset][w] == ptag
                        {
                            if c == 0
                                && self.state_trace_mask[bank][bset][w] != 0
                                && self.state_revoke_count < IC_REVOKE_Q_DEPTH
                            {
                                let dst = self.state_revoke_head.wrapping_add(self.state_revoke_count)
                                    % IC_REVOKE_Q_DEPTH;
                                self.state_revoke_q[dst] = ICacheLineRef {
                                    valid: true,
                                    set: inv_idx as u16,
                                    way: w as u8,
                                    gen: self.state_line_gen[bank][bset][w],
                                };
                                self.state_revoke_count = self.state_revoke_count.wrapping_add(1);
                            }
                            self.state_tag_valid[bank][bset][w] = false;
                            let ng = self.state_line_gen[bank][bset][w].wrapping_add(1) & 0xF;
                            self.state_line_gen[bank][bset][w] = if ng == 0 { 1 } else { ng };
                            self.state_trace_mask[bank][bset][w] = 0;
                        }
                        w += 1;
                    }
                    c += 1;
                }
            }
            self.state_ic_inv = d.next_ic_inv;
            if d.ic_ack_pop && self.state_ic_ack_count > 0 {
                self.state_ic_ack_head =
                    self.state_ic_ack_head.wrapping_add(1) % IC_INV_ACK_Q_DEPTH;
                self.state_ic_ack_count = self.state_ic_ack_count.wrapping_sub(1);
            }
            if let Some(ack) = d.ic_ack_push {
                let dst = self.state_ic_ack_head.wrapping_add(self.state_ic_ack_count)
                    % IC_INV_ACK_Q_DEPTH;
                self.state_ic_ack_data[dst] = ack;
                self.state_ic_ack_count = self.state_ic_ack_count.wrapping_add(1);
            }

            // 10. Flush FSM + backpressure.
            self.state_flush_stage = d.flush_stage;
            self.state_flush_type = d.flush_type;
            self.state_flush_vaddr = d.flush_vaddr;
            self.state_flush_vaddr_end = d.flush_vaddr_end;
            self.state_flush_tid = d.flush_tid;
            self.state_flush_ctx = d.flush_ctx;
            self.state_flush_page = d.flush_page;
            self.state_flush_ptag = d.flush_ptag;
            self.state_flush_paddr = d.flush_paddr;
            self.state_flush_req_sent = d.flush_req_sent;
            self.state_flush_epoch = d.flush_epoch;
            self.state_stall_coalesce_full = d.stall_coalesce_full;

            // 11. FE-7: pop sent trace_revoke_out and apply pending_trace_mask registrations.
            if d.trace_revoke_pop && self.state_revoke_count > 0 {
                self.state_revoke_head =
                    self.state_revoke_head.wrapping_add(1) % IC_REVOKE_Q_DEPTH;
                self.state_revoke_count = self.state_revoke_count.wrapping_sub(1);
            }
            let chunks = LINE_BYTES / FT_SIZE;
            for lref in self.pending_trace_mask.drain() {
                let s_idx = lref.set as usize;
                let w_idx = lref.way as usize;
                if lref.valid && s_idx < NUM_SETS && w_idx < ASSOC {
                    let mut c = 0usize;
                    while c < chunks {
                        let va_equiv = (s_idx as u64)
                            .wrapping_mul(LINE_BYTES as u64)
                            .wrapping_add((c.wrapping_mul(FT_SIZE)) as u64);
                        let bank = pure::bank_index(va_equiv, NUM_BANKS);
                        let bset = pure::bank_set(
                            va_equiv,
                            pure::log2_pow2(LINE_BYTES),
                            NUM_SETS,
                            LINE_BYTES,
                            NUM_BANKS,
                        );
                        if self.state_tag_valid[bank][bset][w_idx]
                            && self.state_line_gen[bank][bset][w_idx] == lref.gen
                        {
                            self.state_trace_mask[bank][bset][w_idx] |= 1;
                        }
                        c = c.wrapping_add(1);
                    }
                }
            }
        }
    }
}

/// Boundary sink for the back-invalidation acknowledgment in
/// block tests that do not drive `ic_inv_req`.
#[cl_component]
pub struct IcInvAckSinkCL {
    #[state(default = 0)]
    pub state_count: usize,
    #[pending]
    q: ratchet::PendingBatch<IcInvAck, 8>,
}

impl IcInvAckSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl IcInvAckSinkCL {
    #[callee]
    pub fn ic_inv_ack_in(&mut self, _m: IcInvAck) {
        self.q.push(_m);
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.q.drain() {
            self.state_count += 1;
        }
    }
}

/// Bind the ICache back-invalidation acknowledgment to a sink.
pub fn bind_ic_inv_ack_sink<
    const NUM_SETS: usize,
    const ASSOC: usize,
    const LINE_BYTES: usize,
    const NUM_MSHRS: usize,
    const MAX_WAITERS: usize,
    const TWB_SIZE: usize,
    const RESP_DEPTH: usize,
    const LANES: usize,
    const NUM_BANKS: usize,
    const BANK_SETS: usize,
>(
    dut: &ratchet::CompHandle<
        ICacheV2CL<
            NUM_SETS,
            ASSOC,
            LINE_BYTES,
            NUM_MSHRS,
            MAX_WAITERS,
            TWB_SIZE,
            RESP_DEPTH,
            LANES,
            NUM_BANKS,
            BANK_SETS,
        >,
    >,
    sink: &ratchet::CompHandle<IcInvAckSinkCL>,
) {
    ratchet::bind(
        &mut dut.borrow_mut().ic_inv_ack,
        sink,
        IcInvAckSinkCL::ic_inv_ack_in_ref(),
    );
}

// ---- Phase 1J: ICache Check-Only Access, Line Generations, Trace Masks & Invalidation ----
// ICache_Block_Spec.md §§3, 4.8a–b:
// - Per-line 8-bit generation across all banks + 2×4-bit per-window trace start masks.
// - Check-only requests verify physical tag & execute permission without reading data,
//   allocating a miss, or joining an existing miss; returns `CheckHit` (with line_ref + mask),
//   `CheckMiss`, or `Fault`.
// - Mask bit index for default width 4: `PC[2:1] XOR PC[4:3]` (OR merge; trace victim never clears).
// - Physical invalidation `ic_inv_req(line_addr, snoop_id)` blocks new copies, revokes every alias
//   and pending fill, marks held response references unusable separately while keeping the response
//   stable, and emits `ic_inv_ack(snoop_id)` once complete.
// - Generation wrap raises `dir_invalidate_on_wrap` so TraceDirectory drains old references before reuse.

use ratchet::{probe, ProbeState};
use crate::cl::types::{
    ICacheMaskSetReq, ICacheMaskSetResp, ICacheTraceAccessExt, ICACHE_TRACE_ACCESS_EXT_EMPTY,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ICacheMetaLine {
    pub valid: bool,
    pub paddr_line: u64,
    pub gen: u8,
    pub trace_mask: [u8; 2], // window half 0 (bytes 0..31) and half 1 (bytes 32..63)
}

pub const ICACHE_META_LINE_EMPTY: ICacheMetaLine = ICacheMetaLine {
    valid: false,
    paddr_line: 0,
    gen: 1,
    trace_mask: [0; 2],
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ICacheCheckAccessReq {
    pub valid: bool,
    pub check_only: bool,
    pub set: usize,
    pub paddr_line: u64,
    pub window_half: u8,
    pub fault: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ICacheCheckAccessResp {
    pub ext: ICacheTraceAccessExt,
    pub read_data_array: bool,
    pub alloc_miss: bool,
    pub ref_usable: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ICacheMetaInstallReq {
    pub set: usize,
    pub way: usize,
    pub paddr_line: u64,
}

/// Phase 1J standalone ICache trace metadata, check-only, and invalidation controller.
#[cl_component]
pub struct ICacheTraceMetaCL<const NUM_SETS: usize = 64, const ASSOC: usize = 4> {
    #[state(default = [[ICACHE_META_LINE_EMPTY; ASSOC]; NUM_SETS])]
    pub lines: [[ICacheMetaLine; ASSOC]; NUM_SETS],
    /// Held response slot to test invalidation during a held hit (keeps response stable,
    /// marks `held_ref_usable = false` separately).
    #[state(default = false)]
    pub held_valid: bool,
    #[state(default = ICACHE_LINE_REF_EMPTY)]
    pub held_line_ref: ICacheLineRef,
    #[state(default = 0)]
    pub held_paddr_line: u64,
    #[state(default = false)]
    pub held_ref_usable: bool,
    /// Set when any line generation wraps back to 1 (requires TraceDirectory invalidation).
    #[state(default = false)]
    pub dir_invalidate_on_wrap: bool,
    /// Last acknowledged snoop invalidation.
    #[state(default = None)]
    pub last_inv_ack: Option<IcInvAck>,

    #[probe(state, layer = "perf", default = 0)]
    pub perf_check_hits: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_check_misses: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_mask_sets: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_mask_rejects: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_snoop_invs: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_gen_wraps: ProbeState<u64>,

    #[pending(vis = bypass)]
    pending_install: Pending<ICacheMetaInstallReq>,
    #[pending(vis = bypass)]
    pending_mask_set: PendingBatch<ICacheMaskSetReq, 2>,
    #[pending(vis = bypass)]
    pending_inv: Pending<IcInvReq>,
    #[pending(vis = bypass)]
    pending_hold: Pending<(ICacheLineRef, u64)>,
    #[pending(vis = bypass)]
    pending_release_hold: Pending<bool>,
}


impl<const NUM_SETS: usize, const ASSOC: usize> ICacheTraceMetaCL<NUM_SETS, ASSOC> {
    pub fn construct() -> Self {
        assert!(NUM_SETS >= 1 && ASSOC >= 1);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const NUM_SETS: usize, const ASSOC: usize> ICacheTraceMetaCL<NUM_SETS, ASSOC> {
    fn mask_bit_of(&self, granule: u8) -> u8 {
        // granule = PC[4:1] -> low 2 bits are PC[2:1], upper 2 bits are PC[4:3].
        let idx = (granule & 0x3) ^ ((granule.wrapping_shr(2)) & 0x3);
        1u8.wrapping_shl(idx as u32)
    }

    fn next_gen_of(&self, cur: u8) -> (u8, bool) {
        let g = cur.wrapping_add(1);
        if g == 0 { (1, true) } else { (g, false) }
    }

    /// Evaluate a check-only or data lookup against resident physical tags.
    #[callee(vis = bypass)]
    pub fn access_lookup(&mut self, req: ICacheCheckAccessReq) -> ICacheCheckAccessResp {
        let mut resp = ICacheCheckAccessResp {
            ext: ICACHE_TRACE_ACCESS_EXT_EMPTY,
            read_data_array: false,
            alloc_miss: false,
            ref_usable: false,
        };
        if !req.valid {
            return resp;
        }
        resp.ext.check_only = req.check_only;
        if req.fault {
            resp.ext.status = ICacheCheckStatus::Fault;
            return resp;
        }
        let s = req.set % NUM_SETS;
        let half = (req.window_half as usize) & 1;
        let mut hit_way: Option<usize> = None;
        let mut w = 0usize;
        while w < ASSOC {
            let ln = self.lines[s][w];
            if ln.valid && ln.paddr_line == req.paddr_line {
                hit_way = Some(w);
                break;
            }
            w = w.wrapping_add(1);
        }
        if let Some(way) = hit_way {
            let ln = self.lines[s][way];
            resp.ext.line_ref = ICacheLineRef {
                valid: true,
                set: s as u16,
                way: way as u8,
                gen: ln.gen,
            };
            resp.ext.trace_mask = ln.trace_mask[half];
            resp.ref_usable = true;
            if req.check_only {
                resp.ext.status = ICacheCheckStatus::CheckHit;
                resp.read_data_array = false;
                resp.alloc_miss = false;
            } else {
                resp.ext.status = ICacheCheckStatus::Data;
                resp.read_data_array = true;
                resp.alloc_miss = false;
            }
        } else if req.check_only {
            // Check miss: NO data read, NO miss allocation (ICache §4.8b).
            resp.ext.status = ICacheCheckStatus::CheckMiss;
            resp.read_data_array = false;
            resp.alloc_miss = false;
        } else {
            resp.ext.status = ICacheCheckStatus::Data;
            resp.read_data_array = false;
            resp.alloc_miss = true;
        }
        resp
    }

    fn ref_is_live(&self, lref: ICacheLineRef) -> bool {
        if !lref.valid {
            return false;
        }
        let s = lref.set as usize;
        let w = lref.way as usize;
        if s >= NUM_SETS || w >= ASSOC {
            return false;
        }
        let ln = self.lines[s][w];
        ln.valid && ln.gen == lref.gen
    }

    /// Revalidate a line reference before trace publication or transfer (ICache §4.8b).
    #[callee]
    pub fn revalidate_ref(&self, lref: ICacheLineRef) -> bool {
        self.ref_is_live(lref)
    }

    /// Stage a trace mask bit set (OR merge on live reference only; fails on stale reference).
    #[callee(vis = bypass)]
    pub fn set_trace_mask(&mut self, req: ICacheMaskSetReq) -> ICacheMaskSetResp {
        if !req.valid || !self.ref_is_live(req.line_ref) {
            return ICacheMaskSetResp { valid: true, accepted: false };
        }
        self.pending_mask_set.push(req);
        ICacheMaskSetResp { valid: true, accepted: true }
    }

    #[callee(vis = bypass)]
    pub fn install_line(&mut self, req: ICacheMetaInstallReq) {
        self.pending_install.set(req);
    }

    #[callee(vis = bypass)]
    pub fn ic_inv_req(&mut self, req: IcInvReq) {
        self.pending_inv.set(req);
    }

    #[callee(vis = bypass)]
    pub fn hold_hit_response(&mut self, lref: ICacheLineRef, paddr_line: u64) {
        self.pending_hold.set((lref, paddr_line));
    }

    #[callee(vis = bypass)]
    pub fn release_hold(&mut self) {
        self.pending_release_hold.set(true);
    }

    #[commit]
    pub fn apply(&mut self) {
        self.last_inv_ack = None;
        self.dir_invalidate_on_wrap = false;

        if self.pending_release_hold.try_consume().unwrap_or(false) {
            self.held_valid = false;
            self.held_ref_usable = false;
            self.held_line_ref = ICACHE_LINE_REF_EMPTY;
            self.held_paddr_line = 0;
        }
        if let Some((lref, paddr_line)) = self.pending_hold.try_consume() {
            self.held_valid = true;
            self.held_line_ref = lref;
            self.held_paddr_line = paddr_line;
            self.held_ref_usable = self.ref_is_live(lref);
        }

        // 1. Install / replace line (clears both masks and advances generation; loses to same-cycle inv).
        let inv_opt = self.pending_inv.try_consume();
        if let Some(inst) = self.pending_install.try_consume() {
            let blocked_by_inv = match inv_opt {
                Some(inv) => inv.line_addr == inst.paddr_line,
                None => false,
            };
            if !blocked_by_inv && inst.set < NUM_SETS && inst.way < ASSOC {
                let (ng, wrapped) = self.next_gen_of(self.lines[inst.set][inst.way].gen);
                if wrapped {
                    self.dir_invalidate_on_wrap = true;
                    probe!(self.perf_gen_wraps += 1);
                }
                self.lines[inst.set][inst.way] = ICacheMetaLine {
                    valid: true,
                    paddr_line: inst.paddr_line,
                    gen: ng,
                    trace_mask: [0; 2],
                };
            }
        }

        // 2. Apply concurrent mask sets via OR (only on live references).
        for mr in self.pending_mask_set.drain() {
            if mr.valid && self.ref_is_live(mr.line_ref) {
                let s = mr.line_ref.set as usize;
                let w = mr.line_ref.way as usize;
                let half = (mr.window_half as usize) & 1;
                let bit = self.mask_bit_of(mr.granule);
                self.lines[s][w].trace_mask[half] |= bit;
                probe!(self.perf_mask_sets += 1);
            } else {
                probe!(self.perf_mask_rejects += 1);
            }
        }

        // 3. Physical invalidation ALWAYS wins on the edge: revokes ALL aliases,
        //    marks held response reference unusable while keeping response stable, and emits ack.
        if let Some(inv) = inv_opt {
            let mut s = 0usize;
            while s < NUM_SETS {
                let mut w = 0usize;
                while w < ASSOC {
                    if self.lines[s][w].valid && self.lines[s][w].paddr_line == inv.line_addr {
                        let (ng, wrapped) = self.next_gen_of(self.lines[s][w].gen);
                        if wrapped {
                            self.dir_invalidate_on_wrap = true;
                            probe!(self.perf_gen_wraps += 1);
                        }
                        self.lines[s][w].valid = false;
                        self.lines[s][w].gen = ng;
                        self.lines[s][w].trace_mask = [0; 2];
                    }
                    w = w.wrapping_add(1);
                }
                s = s.wrapping_add(1);
            }
            if self.held_valid && self.held_paddr_line == inv.line_addr {
                // Keep held_valid & held_line_ref stable, mark unusable separately!
                self.held_ref_usable = false;
            }
            self.last_inv_ack = Some(IcInvAck { snoop_id: inv.snoop_id });
            probe!(self.perf_snoop_invs += 1);
        }
    }
}
