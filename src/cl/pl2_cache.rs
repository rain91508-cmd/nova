//! PL2CacheCL: private write-back L2 cache (D-side), converted from
//! `pl2_cache_cl.py` (`PL2_Block_Spec.md`, ADR 0044 / ADR 0045).
//!
//! Architecture & invariants:
//! - Sole owner of D-side miss tracking (MSHRs), dirty state (`state_dirty`),
//!   writeback buffer (`state_wb_buf`), NC/IO one-shot slots (`state_nc_slot`),
//!   and L1D refill-push upsert queue (`state_push_q`).
//! - ADR-0045 masked drain writes (`line_mask != 0`) are fire-and-forget:
//!   * Hit: byte-merge masked bytes + set dirty + PLRU touch (no response, no push).
//!   * Full-mask miss (`line_mask == !0u64`): zero-fetch overwrite straight to
//!     `ST_FILL_DONE` (R3 generalized ZERO form).
//!   * Partial-mask miss: allocates/coalesces a `CLS_STORE` MSHR whose masked
//!     payloads merge in arrival order at install (I3/I5).
//! - Cacheable load hits respond at `accept_cycle + L2_LAT` (I7) and enqueue a
//!   refresh push if `want_refill` (R2 backpressure if push queue is full).
//! - Dual-trigger CBO maintenance (store-channel + `cache_ctrl_cmd`): P8 push
//!   suppression, local valid/dirty clear, dirty writeback capture, and
//!   completion gated on writeback completion when dirty. Maintenance is
//!   backpressured while a same-line MSHR or writeback is live, so an ack
//!   cannot precede a fill/install or dirty copy that would undo it.
//! - Functional-contradiction fixes within the legacy structure: NC/device
//!   transfers are exact (never widened to a line; a scattered normal-NC
//!   bank-map beat is sequenced as exact byte transfers, a scattered
//!   device/exclusive beat faults before issue); a `mem_id` is never reused
//!   while outstanding (issue stalls if the ID cycle is exhausted); a full
//!   waiter list backpressures instead of allocating a second same-line
//!   MSHR; a hit is accepted only with a reserved response token; and a
//!   zero-mask cacheable scalar/`CBO.ZERO` store completes with a store
//!   response instead of wedging the store channel.
//! - Exclusive verdict (§6.3): `excl` is set only for an authorized NC
//!   LR/SC and is forwarded on the memory port in exclusive form; the
//!   system reservation monitor's verdict returns in `PL2MemResp.exok`,
//!   is captured in the NC slot, and is relayed unchanged. No path
//!   derives `exok` from the request flag: a cacheable access performs
//!   no monitor operation, so its `exok` is clear, and an NC exclusive
//!   whose endpoint grants nothing reports unsupported/lost, distinct
//!   from a fault.
//! - Memory-port arbitration (§3.10): WB priority when `wb_occ >= NUM_WB / 2`,
//!   else 3-way RR over WB / FILL / NCIO; I5 (1 outstanding req per line) and
//!   I6 (WB-before-FILL per line).

use crate::cl::params::{CACHE_BLK_SIZE, DCACHE_READ_PORTS, L1_HIT_LAT, L2_HIT_LAT};
use crate::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, DcacheBankByte, L1DPL2LoadReq, L1DPL2LoadResp,
    L1DPL2StoreReq, L1DPL2StoreResp, PL2MemReq, PL2MemResp, PL2RefillPush, CACHE_LINE_ZERO,
    CBO_CLEAN, CBO_FLUSH, CBO_INVAL, CBO_NONE, CBO_ZERO, DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO,
    MEM_TYPE_CACHEABLE, MEM_TYPE_NC,
};
use ratchet::{cl_component, cl_impl, probe, Caller, ClTrace, Pending, PendingBatch, ProbeState};

pub const ST_ALLOCATED: u8 = 0;
pub const ST_MEM_ISSUED: u8 = 1;
pub const ST_FILL_DONE: u8 = 2;
pub const ST_PUSH_PENDING: u8 = 3;

pub const CLS_LOAD: u8 = 0;
pub const CLS_STORE: u8 = 1;

const TOK_LOAD: u8 = 0;
const TOK_STORE: u8 = 1;
const TOK_ACK: u8 = 2;

const PUSH_ENQ_NONE: u64 = 1u64 << 62;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PL2Waiter {
    pub idx: usize,
    pub is_frag1: bool,
    pub cflow_hint: usize,
    pub want_refill: bool,
    pub memory_type: u8,
    pub is_load: bool,
    pub phys_addr: u64,
    pub size: u8,
    pub line_data: CacheLineBytes,
    pub drain_mask: u64,
    pub resp_issued: bool,
    pub accept_cycle: u64,
    pub bank_map: [DcacheBankByte; 16],
    pub use_bank_map: bool,
    pub excl: bool,
    /// Ordered store waiter (zero-mask scalar / CBO.ZERO): emit a store
    /// response after install. Drain waiters leave this false.
    pub resp_needed: bool,
}

pub const PL2_WAITER_EMPTY: PL2Waiter = PL2Waiter {
    idx: 0,
    is_frag1: false,
    cflow_hint: 0,
    want_refill: false,
    memory_type: MEM_TYPE_CACHEABLE,
    is_load: true,
    phys_addr: 0,
    size: 4,
    line_data: CACHE_LINE_ZERO,
    drain_mask: 0,
    resp_issued: false,
    accept_cycle: 0,
    bank_map: DCACHE_BANK_MAP_EMPTY,
    use_bank_map: false,
    excl: false,
    resp_needed: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct MSHREntry<const MAX_W: usize = 8> {
    pub valid: bool,
    pub state: u8,
    pub line_addr: u64,
    pub index: usize,
    pub tag: u64,
    pub access_class: u8,
    pub mem_id: u16,
    pub fill_data: CacheLineBytes,
    pub fault: u16,
    pub push_needed: bool,
    pub push_done: bool,
    pub push_enq_cycle: u64,
    pub fill_done_cycle: u64,
    pub num_waiters: usize,
    pub waiters: [PL2Waiter; MAX_W],
}



#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct WbEntry {
    pub valid: bool,
    pub line_addr: u64,
    pub line_data: CacheLineBytes,
    pub mem_id: u16,
    pub issued: bool,
}

pub const WB_ENTRY_EMPTY: WbEntry = WbEntry {
    valid: false,
    line_addr: 0,
    line_data: CACHE_LINE_ZERO,
    mem_id: 0,
    issued: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct NcSlot {
    pub valid: bool,
    pub mem_id: u16,
    pub idx: usize,
    pub is_frag1: bool,
    pub cflow_hint: usize,
    pub is_load: bool,
    pub phys_addr: u64,
    pub size: u8,
    pub data: u64,
    pub memory_type: u8,
    pub issued: bool,
    pub done: bool,
    pub resp_data: u64,
    pub resp_beat_data: [u8; 16],
    pub bank_map: [DcacheBankByte; 16],
    pub use_bank_map: bool,
    pub excl: bool,
    /// System monitor verdict captured from `PL2MemResp.exok` (§6.3);
    /// clear until the endpoint grants it, and on any fault path.
    pub resp_exok: bool,
    pub resp_error: bool,
    /// Scattered normal-NC bank-map beat: sequence exact 1-byte transfers
    /// lane by lane (`beat_next` = lane in flight / next to issue) instead
    /// of widening to a full-line read.
    pub seq_beat: bool,
    pub beat_next: u8,
}

pub const NC_SLOT_EMPTY: NcSlot = NcSlot {
    valid: false,
    mem_id: 0,
    idx: 0,
    is_frag1: false,
    cflow_hint: 0,
    is_load: true,
    phys_addr: 0,
    size: 4,
    data: 0,
    memory_type: MEM_TYPE_CACHEABLE,
    issued: false,
    done: false,
    resp_data: 0,
    resp_beat_data: DCACHE_BEAT_ZERO,
    bank_map: DCACHE_BANK_MAP_EMPTY,
    use_bank_map: false,
    excl: false,
    resp_exok: false,
    resp_error: false,
    seq_beat: false,
    beat_next: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PushEntry {
    pub valid: bool,
    pub line_addr: u64,
    pub line_data: CacheLineBytes,
    pub enq_cycle: u64,
    pub upd_cycle: u64,
}

pub const PUSH_ENTRY_EMPTY: PushEntry = PushEntry {
    valid: false,
    line_addr: 0,
    line_data: CACHE_LINE_ZERO,
    enq_cycle: 0,
    upd_cycle: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RespToken {
    pub valid: bool,
    pub kind: u8,
    pub idx: usize,
    pub is_frag1: bool,
    pub cflow_hint: usize,
    pub data: u64,
    pub fault: u16,
    pub phys_addr: u64,
    pub size: u8,
    pub ready_cycle: u64,
    pub gate_wb: Option<usize>,
    pub gate_ok: bool,
    pub beat_data: [u8; 16],
    pub bank_map: [DcacheBankByte; 16],
    pub use_bank_map: bool,
    pub exok: bool,
}

pub const RESP_TOKEN_EMPTY: RespToken = RespToken {
    valid: false,
    kind: TOK_LOAD,
    idx: 0,
    is_frag1: false,
    cflow_hint: 0,
    data: 0,
    fault: 0,
    phys_addr: 0,
    size: 0,
    ready_cycle: 0,
    gate_wb: None,
    gate_ok: false,
    beat_data: DCACHE_BEAT_ZERO,
    bank_map: DCACHE_BANK_MAP_EMPTY,
    use_bank_map: false,
    exok: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct ArrInstallOp {
    index: usize,
    way: usize,
    tag: u64,
    data: CacheLineBytes,
    dirty: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct ArrMergeOp {
    index: usize,
    way: usize,
    mask: u64,
    data: CacheLineBytes,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct SetWay {
    index: usize,
    way: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct PL2StepDelta<
    const NUM_MSHRS: usize,
    const MAX_W: usize,
    const NUM_WB: usize,
    const NUM_NC: usize,
    const PUSH_DEPTH: usize,
    const N_RD: usize,
    const RESP_SLOTS: usize,
> {
    arr_install: Option<ArrInstallOp>,
    arr_merge: Option<ArrMergeOp>,
    touch_count: usize,
    touches: [SetWay; 4],
    dirty_clear_count: usize,
    dirty_clears: [SetWay; 2],
    valid_clear_count: usize,
    valid_clears: [SetWay; 2],
    next_mshr: [MSHREntry<MAX_W>; NUM_MSHRS],
    next_wb: [WbEntry; NUM_WB],
    next_nc: [NcSlot; NUM_NC],
    next_push: [PushEntry; PUSH_DEPTH],
    next_tok: [RespToken; RESP_SLOTS],
    next_mem_id_alloc: u16,
    next_rr_ptr: usize,
    set_wb_err: bool,
    set_drain_err: bool,
    next_held_loads: [Option<L1DPL2LoadReq>; N_RD],
    next_held_store: Option<L1DPL2StoreReq>,
    next_held_ctrl: Option<CacheCtrlCmd>,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{MSHREntry, CLS_LOAD, PL2_WAITER_EMPTY, PUSH_ENQ_NONE, ST_ALLOCATED};
    use crate::cl::params::CACHE_BLK_SIZE;
    use crate::cl::types::{CacheLineBytes, DcacheBankByte, CACHE_LINE_ZERO, DCACHE_BEAT_ZERO};

    pub fn mshr_entry_empty<const MAX_W: usize>() -> MSHREntry<MAX_W> {
        MSHREntry {
            valid: false,
            state: ST_ALLOCATED,
            line_addr: 0,
            index: 0,
            tag: 0,
            access_class: CLS_LOAD,
            mem_id: 0,
            fill_data: CACHE_LINE_ZERO,
            fault: 0,
            push_needed: false,
            push_done: false,
            push_enq_cycle: PUSH_ENQ_NONE,
            fill_done_cycle: 0,
            num_waiters: 0,
            waiters: [PL2_WAITER_EMPTY; MAX_W],
        }
    }

    pub fn line_addr_of(addr: u64) -> u64 {
        let mask: u64 = 63u64;
        addr & !mask
    }

    pub fn byte_offset(addr: u64) -> usize {
        let mask: usize = 63usize;
        (addr as usize) & mask
    }

    pub fn extract_index(addr: u64, num_sets: usize) -> usize {
        (addr.wrapping_shr(6) as usize) & (num_sets.wrapping_sub(1))
    }

    pub fn extract_tag(addr: u64, index_bits: u32) -> u64 {
        addr.wrapping_shr(6u32.wrapping_add(index_bits))
    }

    pub fn line_addr_from(tag: u64, index: usize, index_bits: u32) -> u64 {
        tag.wrapping_shl(6u32.wrapping_add(index_bits)) | (index as u64).wrapping_shl(6)
    }

    pub fn extract_bytes(line: &CacheLineBytes, offset: usize, size: usize) -> u64 {
        let mut out = 0u64;
        let mut i = 0;
        while i < size && i < 8 && offset.wrapping_add(i) < CACHE_BLK_SIZE {
            out |= (line[offset.wrapping_add(i)] as u64).wrapping_shl(i.wrapping_mul(8) as u32);
            i += 1;
        }
        out
    }

    pub fn extract_beat_bytes(line: &CacheLineBytes, bm: &[DcacheBankByte; 16]) -> [u8; 16] {
        let mut out = DCACHE_BEAT_ZERO;
        let mut n = 0usize;
        while n < 16 {
            if bm[n].present {
                let off = n.wrapping_add(16usize.wrapping_mul(bm[n].bankaddr as usize));
                if off < CACHE_BLK_SIZE {
                    out[n] = line[off];
                }
            }
            n += 1;
        }
        out
    }

    pub fn scalar_to_line(data: u64, size: usize) -> CacheLineBytes {
        let mut out = CACHE_LINE_ZERO;
        let mut i = 0;
        while i < size && i < 8 {
            out[i] = (data.wrapping_shr(i.wrapping_mul(8) as u32) & 0xFF) as u8;
            i += 1;
        }
        out
    }

    pub fn merge_masked(
        base: &CacheLineBytes,
        mask: u64,
        over: &CacheLineBytes,
    ) -> CacheLineBytes {
        let mut out = *base;
        let mut i = 0;
        while i < CACHE_BLK_SIZE {
            if (mask.wrapping_shr(i as u32) & 1) != 0 {
                out[i] = over[i];
            }
            i += 1;
        }
        out
    }

    pub fn span_mask(offset: usize, size: usize) -> u64 {
        let mut mask = 0u64;
        let mut i = 0;
        while i < size && offset.wrapping_add(i) < CACHE_BLK_SIZE {
            mask |= 1u64.wrapping_shl(offset.wrapping_add(i) as u32);
            i += 1;
        }
        mask
    }

    pub fn scalar_to_line_at(data: u64, offset: usize, size: usize) -> CacheLineBytes {
        let mut out = CACHE_LINE_ZERO;
        let mut i = 0;
        while i < size && i < 8 && offset.wrapping_add(i) < CACHE_BLK_SIZE {
            out[offset.wrapping_add(i)] =
                (data.wrapping_shr(i.wrapping_mul(8) as u32) & 0xFF) as u8;
            i += 1;
        }
        out
    }

    /// Packed bank-map beat summary for exact NC issue:
    /// bits [7:0] present count, [15:8] lowest byte offset, [23:16] highest
    /// byte offset, bit 24 = present offsets form one gap-free span,
    /// bit 25 = a present offset lies outside the line (illegal map).
    pub fn nc_beat_info(bm: &[DcacheBankByte; 16]) -> u64 {
        let mut count = 0u64;
        let mut lo = 64usize;
        let mut hi = 0usize;
        let mut bad = false;
        let mut seen = 0u64;
        let mut n = 0usize;
        while n < 16 {
            if bm[n].present {
                let off = n.wrapping_add(16usize.wrapping_mul(bm[n].bankaddr as usize));
                count = count.wrapping_add(1);
                if off >= CACHE_BLK_SIZE {
                    bad = true;
                } else {
                    if off < lo {
                        lo = off;
                    }
                    if off > hi {
                        hi = off;
                    }
                    seen |= 1u64.wrapping_shl(off as u32);
                }
            }
            n += 1;
        }
        let mut contiguous = false;
        if count != 0 && !bad {
            contiguous = seen == span_mask(lo, hi.wrapping_sub(lo).wrapping_add(1));
        }
        let lo_out = if count == 0 { 0 } else { lo };
        count
            | (lo_out as u64).wrapping_shl(8)
            | (hi as u64).wrapping_shl(16)
            | if contiguous { 1u64.wrapping_shl(24) } else { 0 }
            | if bad { 1u64.wrapping_shl(25) } else { 0 }
    }

    pub fn plru_walk(bits: u32, levels: usize, assoc: usize) -> usize {
        let mut node = 0usize;
        let mut d = 0;
        while d < levels {
            let bit = (bits.wrapping_shr(node as u32) & 1) as usize;
            node = node.wrapping_mul(2).wrapping_add(1).wrapping_add(bit);
            d += 1;
        }
        node.wrapping_sub(assoc.wrapping_sub(1))
    }

    pub fn plru_touch_bits(mut bits: u32, way: usize, levels: usize) -> u32 {
        let mut node = 0usize;
        let mut level = 0;
        while level < levels {
            let shift = levels.wrapping_sub(1).wrapping_sub(level) as u32;
            let bit = way.wrapping_shr(shift) & 1;
            bits &= !(1u32.wrapping_shl(node as u32));
            bits |= ((1usize.wrapping_sub(bit)) as u32).wrapping_shl(node as u32);
            node = node.wrapping_mul(2).wrapping_add(1).wrapping_add(bit);
            level += 1;
        }
        bits
    }

    /// §3.3 victim choice: an invalid way first, then a clean way,
    /// then any eligible way; the tree pseudo-LRU choice breaks ties
    /// inside the best group present. (The clean-without-L1-copies
    /// refinement needs presence bits, PL2-2; the legacy structure
    /// has none, so clean is the finest group available. Way
    /// reservation is likewise target structure: selection here is
    /// at install, so no way is reserved.)
    pub fn victim_way(
        bits: u32,
        levels: usize,
        assoc: usize,
        valid: &[bool],
        dirty: &[bool],
    ) -> usize {
        let mut best_rank = 2usize;
        let mut w = 0;
        while w < assoc {
            let rank = if !valid[w] {
                0
            } else if !dirty[w] {
                1
            } else {
                2
            };
            if rank < best_rank {
                best_rank = rank;
            }
            w += 1;
        }
        // Tree walk: at each node prefer the pseudo-LRU child subtree
        // when it contains a best-group way, else take the other.
        let mut node = 0usize;
        let mut d = 0;
        while d < levels {
            let bit = (bits.wrapping_shr(node as u32) & 1) as usize;
            let pref = node.wrapping_mul(2).wrapping_add(1).wrapping_add(bit);
            let other = node.wrapping_mul(2).wrapping_add(2).wrapping_sub(bit);
            let span = 1usize.wrapping_shl(levels.wrapping_sub(d.wrapping_add(1)) as u32);
            let level_base = (1usize.wrapping_shl(d.wrapping_add(1) as u32)).wrapping_sub(1);
            let base = pref.wrapping_sub(level_base).wrapping_mul(span);
            let mut pref_any = false;
            let mut i = base;
            while i < base.wrapping_add(span) && i < assoc {
                let rank = if !valid[i] {
                    0
                } else if !dirty[i] {
                    1
                } else {
                    2
                };
                if rank == best_rank {
                    pref_any = true;
                    break;
                }
                i += 1;
            }
            node = if pref_any { pref } else { other };
            d += 1;
        }
        node.wrapping_sub(assoc.wrapping_sub(1))
    }
}

#[cl_component]
pub struct PL2CacheCL<
    const NUM_SETS: usize = 2048,
    const ASSOC: usize = 8,
    const NUM_MSHRS: usize = 16,
    const MAX_W: usize = 8,
    const NUM_WB: usize = 8,
    const NUM_NC: usize = 4,
    const PUSH_DEPTH: usize = 8,
    const N_RD: usize = DCACHE_READ_PORTS,
    const L2_LAT: usize = L2_HIT_LAT,
    const RESP_SLOTS: usize = 64,
> {
    // Tag / data / dirty arrays + tree-PLRU.
    #[state(default = [[false; ASSOC]; NUM_SETS])]
    pub state_valid: [[bool; ASSOC]; NUM_SETS],
    #[state(default = [[0; ASSOC]; NUM_SETS])]
    pub state_tag: [[u64; ASSOC]; NUM_SETS],
    #[state(default = [[CACHE_LINE_ZERO; ASSOC]; NUM_SETS])]
    pub state_data: [[CacheLineBytes; ASSOC]; NUM_SETS],
    #[state(default = [[false; ASSOC]; NUM_SETS])]
    pub state_dirty: [[bool; ASSOC]; NUM_SETS],
    #[state(default = [0; NUM_SETS])]
    pub state_repl_bits: [u32; NUM_SETS],

    // Miss / writeback / uncached / refill-push / response-token tables.
    #[state(default = [MSHREntry { valid: false, state: ST_ALLOCATED, line_addr: 0, index: 0, tag: 0, access_class: CLS_LOAD, mem_id: 0, fill_data: CACHE_LINE_ZERO, fault: 0, push_needed: false, push_done: false, push_enq_cycle: PUSH_ENQ_NONE, fill_done_cycle: 0, num_waiters: 0, waiters: [PL2_WAITER_EMPTY; MAX_W] }; NUM_MSHRS])]
    pub state_mshr: [MSHREntry<MAX_W>; NUM_MSHRS],
    #[state(default = [WB_ENTRY_EMPTY; NUM_WB])]
    pub state_wb_buf: [WbEntry; NUM_WB],
    #[state(default = [NC_SLOT_EMPTY; NUM_NC])]
    pub state_nc_slot: [NcSlot; NUM_NC],
    #[state(default = [PUSH_ENTRY_EMPTY; PUSH_DEPTH])]
    pub state_push_q: [PushEntry; PUSH_DEPTH],
    #[state(default = [RESP_TOKEN_EMPTY; RESP_SLOTS])]
    pub state_resp_tok: [RespToken; RESP_SLOTS],

    // Bookkeeping cursors & sticky error flags.
    #[state(default = 0)]
    pub state_mem_id_alloc: u16,
    #[state(default = 0)]
    pub state_rr_ptr: usize,
    #[probe(state, layer = "debug", default = false)]
    pub state_wb_err_sticky: ProbeState<bool>,
    #[probe(state, layer = "debug", default = false)]
    pub state_drain_err_sticky: ProbeState<bool>,
    #[state(default = 0)]
    pub state_cycle: u64,

    // Held Layer-1 backpressured intake slots (zero-drop).
    #[state(default = [None; N_RD])]
    state_held_loads: [Option<L1DPL2LoadReq>; N_RD],
    #[state(default = None)]
    state_held_store: Option<L1DPL2StoreReq>,
    #[state(default = None)]
    state_held_ctrl: Option<CacheCtrlCmd>,

    // Layer-1 pending buffers (`vis = bypass`).
    #[pending(vis = bypass)]
    pending_load_reqs: PendingBatch<L1DPL2LoadReq, N_RD>,
    #[pending(vis = bypass)]
    pending_store_req: Pending<L1DPL2StoreReq>,
    #[pending(vis = bypass)]
    pending_ctrl_cmd: Pending<CacheCtrlCmd>,
    #[pending(vis = bypass)]
    pending_mem_resp: Pending<PL2MemResp>,

    // Staged commit delta.
    #[pending]
    next_step: Pending<PL2StepDelta<NUM_MSHRS, MAX_W, NUM_WB, NUM_NC, PUSH_DEPTH, N_RD, RESP_SLOTS>>,

    // Caller outputs.
    #[caller]
    pub l1d_pl2_load_resp: Caller<L1DPL2LoadResp, ()>,
    #[caller]
    pub l1d_pl2_store_resp: Caller<L1DPL2StoreResp, ()>,
    #[caller]
    pub pl2_refill_push: Caller<PL2RefillPush, ()>,
    #[caller]
    pub pl2_mem_req: Caller<PL2MemReq, ()>,
    #[caller]
    pub cache_ctrl_ack: Caller<CacheCtrlAck, ()>,

    // Derived constants.
    pub index_bits: u32,
    pub assoc_levels: usize,
    pub mem_id_mask: u16,
    pub wb_prio_threshold: usize,
}

impl<
        const NUM_SETS: usize,
        const ASSOC: usize,
        const NUM_MSHRS: usize,
        const MAX_W: usize,
        const NUM_WB: usize,
        const NUM_NC: usize,
        const PUSH_DEPTH: usize,
        const N_RD: usize,
        const L2_LAT: usize,
        const RESP_SLOTS: usize,
    >
    PL2CacheCL<
        NUM_SETS,
        ASSOC,
        NUM_MSHRS,
        MAX_W,
        NUM_WB,
        NUM_NC,
        PUSH_DEPTH,
        N_RD,
        L2_LAT,
        RESP_SLOTS,
    >
{
    pub fn construct() -> Self {
        assert!(NUM_SETS.is_power_of_two(), "PL2: NUM_SETS must be pow2");
        assert!(ASSOC.is_power_of_two(), "PL2: ASSOC must be pow2");
        assert!(L2_LAT >= L1_HIT_LAT, "I7: L2_LAT >= L1_HIT_LAT");
        assert!(NUM_MSHRS >= 2 && NUM_WB >= 2 && NUM_NC >= 2 && PUSH_DEPTH >= 2);
        assert!(MAX_W >= 1 && RESP_SLOTS >= 1 && N_RD >= 1, "PL2: shared and protected capacities must be nonzero (spec 7.2)");
        let index_bits = NUM_SETS.trailing_zeros();
        let assoc_levels = ASSOC.trailing_zeros() as usize;
        let id_pool = NUM_MSHRS + NUM_WB + NUM_NC;
        let id_bits = (id_pool - 1).next_power_of_two().trailing_zeros().max(1);
        let mem_id_mask = (1u16.wrapping_shl(id_bits)).wrapping_sub(1);
        let wb_prio_threshold = NUM_WB / 2;
        Self::cl_new(index_bits, assoc_levels, mem_id_mask, wb_prio_threshold)
    }

    /// Host-side per-byte-lane freshest view of `line_addr`
    /// `(line_data, byte_cover_mask)` including evicted writeback-buffer lines,
    /// resident arrays, STORE-class MSHR waiters, and held store intake.
    /// Read-only (no PLRU touch, no state mutation).
    pub fn peek_fresh(&self, line_addr: u64) -> Option<(CacheLineBytes, u64)> {
        let la = line_addr & !(CACHE_BLK_SIZE as u64 - 1);
        let index = ((la >> 6) as usize) & (NUM_SETS - 1);
        let tag = la >> (6 + self.index_bits);

        let mut data = CACHE_LINE_ZERO;
        let mut cover = 0u64;

        // 1. Evicted dirty lines awaiting memory writeback (oldest resident layer).
        for wb in &self.state_wb_buf {
            if wb.valid && wb.line_addr == la {
                data = wb.line_data;
                cover = u64::MAX;
                break;
            }
        }

        // 2. Resident PL2 data arrays (newer than any earlier eviction).
        for w in 0..ASSOC {
            if self.state_valid[index][w] && self.state_tag[index][w] == tag {
                data = self.state_data[index][w];
                cover = u64::MAX;
                break;
            }
        }

        let apply_mask = |dst: &mut CacheLineBytes, cov: &mut u64, src: &CacheLineBytes, mask: u64| {
            if mask == 0 {
                return;
            }
            for i in 0..CACHE_BLK_SIZE {
                if ((mask >> i) & 1) != 0 {
                    dst[i] = src[i];
                }
            }
            *cov |= mask;
        };

        // 3. STORE-class MSHR waiters (accepted; merged at fill install).
        for m in &self.state_mshr {
            if !m.valid || m.line_addr != la || m.access_class != CLS_STORE {
                continue;
            }
            let nw = m.num_waiters.min(MAX_W);
            for wi in 0..nw {
                let w = &m.waiters[wi];
                if !w.is_load {
                    apply_mask(&mut data, &mut cover, &w.line_data, w.drain_mask);
                }
            }
        }

        // 4. Held backpressured store intake (youngest PL2-side store).
        if let Some(st) = self.state_held_store {
            if st.memory_type == MEM_TYPE_CACHEABLE && (st.phys_addr & !(CACHE_BLK_SIZE as u64 - 1)) == la {
                if st.line_mask != 0 {
                    apply_mask(&mut data, &mut cover, &st.line_data, st.line_mask);
                } else if st.cbo_type == CBO_ZERO {
                    data = CACHE_LINE_ZERO;
                    cover = u64::MAX;
                } else if st.cbo_type == CBO_NONE {
                    let off = (st.phys_addr as usize) & (CACHE_BLK_SIZE - 1);
                    let sz = (st.size as usize).min(8);
                    for i in 0..sz {
                        if off + i < CACHE_BLK_SIZE {
                            data[off + i] = ((st.data >> (i * 8)) & 0xFF) as u8;
                            cover |= 1u64 << (off + i);
                        }
                    }
                }
            }
        }

        if cover != 0 {
            Some((data, cover))
        } else {
            None
        }
    }

    /// Host/TB coherent 8-byte update for Svadu A/D CAS writes (`mmu_pl2_ad_write`):
    /// updates any matching resident PL2 line, writeback buffer entry, or STORE MSHR waiter.
    pub fn patch_word(&mut self, paddr: u64, val: u64) {
        let pa = paddr & !0x7u64;
        let la = pa & !(CACHE_BLK_SIZE as u64 - 1);
        let off = (pa - la) as usize;
        let index = ((la >> 6) as usize) & (NUM_SETS - 1);
        let tag = la >> (6 + self.index_bits);
        let bytes = val.to_le_bytes();

        for wb in &mut self.state_wb_buf {
            if wb.valid && wb.line_addr == la {
                wb.line_data[off..off + 8].copy_from_slice(&bytes);
            }
        }
        for w in 0..ASSOC {
            if self.state_valid[index][w] && self.state_tag[index][w] == tag {
                self.state_data[index][w][off..off + 8].copy_from_slice(&bytes);
                self.state_dirty[index][w] = true;
            }
        }
        for m in &mut self.state_mshr {
            if !m.valid || m.line_addr != la {
                continue;
            }
            if m.state >= ST_FILL_DONE {
                m.fill_data[off..off + 8].copy_from_slice(&bytes);
            }
            let nw = m.num_waiters.min(MAX_W);
            for wi in 0..nw {
                let w = &mut m.waiters[wi];
                if !w.is_load && ((w.drain_mask >> off) & 0xFF) != 0 {
                    w.line_data[off..off + 8].copy_from_slice(&bytes);
                }
            }
        }
    }
}

#[cl_impl]
impl<
        const NUM_SETS: usize,
        const ASSOC: usize,
        const NUM_MSHRS: usize,
        const MAX_W: usize,
        const NUM_WB: usize,
        const NUM_NC: usize,
        const PUSH_DEPTH: usize,
        const N_RD: usize,
        const L2_LAT: usize,
        const RESP_SLOTS: usize,
    >
    PL2CacheCL<
        NUM_SETS,
        ASSOC,
        NUM_MSHRS,
        MAX_W,
        NUM_WB,
        NUM_NC,
        PUSH_DEPTH,
        N_RD,
        L2_LAT,
        RESP_SLOTS,
    >
{
    fn free_load_slots(&self) -> usize {
        let mut free = 0usize;
        let mut i = 0;
        while i < N_RD {
            if self.state_held_loads[i].is_none() {
                free = free.wrapping_add(1);
            }
            i += 1;
        }
        free
    }

    #[callee(rdy = self.pending_load_reqs.len() < self.free_load_slots(), vis = bypass)]
    pub fn l1d_pl2_load_req(&mut self, req: L1DPL2LoadReq) {
        self.pending_load_reqs.push(req);
    }

    #[callee(rdy = !self.pending_store_req.valid() && self.state_held_store.is_none(), vis = bypass)]
    pub fn l1d_pl2_store_req(&mut self, req: L1DPL2StoreReq) {
        self.pending_store_req.set(req);
    }

    #[callee(rdy = !self.pending_ctrl_cmd.valid() && self.state_held_ctrl.is_none(), vis = bypass)]
    pub fn cache_ctrl_cmd(&mut self, cmd: CacheCtrlCmd) {
        self.pending_ctrl_cmd.set(cmd);
    }

    #[callee(rdy = !self.pending_mem_resp.valid(), vis = bypass)]
    pub fn pl2_mem_resp(&mut self, resp: PL2MemResp) {
        self.pending_mem_resp.set(resp);
    }

    /// Unified 5-phase tick: Intake -> Fill -> Memport -> Push -> Resp.
    #[once]
    pub fn up_process(&mut self) {
        let idx_bits = self.index_bits;
        let a_lvls = self.assoc_levels;
        let id_mask = self.mem_id_mask;
        let wb_prio_thr = self.wb_prio_threshold;
        let cyc = self.state_cycle;
        let l2_lat_u64 = L2_LAT as u64;

        // Working copies of small control tables (mutated across the 5 phases,
        // committed atomically in #[commit]).
        let mut mshrs = self.state_mshr;
        let mut wbs = self.state_wb_buf;
        let mut ncs = self.state_nc_slot;
        let mut push_q = self.state_push_q;
        let mut toks = self.state_resp_tok;

        let mut arr_install: Option<ArrInstallOp> = None;
        let mut arr_merge: Option<ArrMergeOp> = None;
        let mut touches = [SetWay { index: 0, way: 0 }; 4];
        let mut touch_count = 0usize;
        let mut dirty_clears = [SetWay { index: 0, way: 0 }; 2];
        let mut dirty_clear_count = 0usize;
        let mut valid_clears = [SetWay { index: 0, way: 0 }; 2];
        let mut valid_clear_count = 0usize;
        let mut set_wb_err = false;
        let mut set_drain_err = false;

        // Track push-suppression lines this cycle (P8).
        let mut suppressed_lines = [0u64; 2];
        let mut suppressed_count = 0usize;

        // Merge Layer-1 intake into working slots.
        let mut work_loads = self.state_held_loads;
        for req in self.pending_load_reqs.drain() {
            let mut i = 0;
            while i < N_RD {
                if work_loads[i].is_none() {
                    work_loads[i] = Some(req);
                    break;
                }
                i += 1;
            }
        }
        let mut work_store = match self.state_held_store {
            Some(s) => Some(s),
            None => self.pending_store_req.try_consume(),
        };
        let mut work_ctrl = match self.state_held_ctrl {
            Some(c) => Some(c),
            None => self.pending_ctrl_cmd.try_consume(),
        };
        let mem_resp_opt = self.pending_mem_resp.try_consume();

        // =================================================================
        // PHASE 1: INTAKE (store channel, load channel, cache_ctrl_cmd)
        // =================================================================

        // 1a. Store channel.
        if let Some(st_in) = work_store {
            // Zero-mask cacheable ordered store (scalar NONE / CBO.ZERO):
            // rewrite to the masked form the drain path already applies,
            // plus a store response. A zero-size store completes with no
            // transfer; an illegal shape (crossing, >8B scalar, unknown
            // CBO) faults before any side effect. Neither may wedge the
            // store channel by falling through unhandled.
            let mut st = st_in;
            let mut store_resp_needed = false;
            let mut store_token_fault: Option<u16> = None;
            if st.line_mask == 0 && st.memory_type == MEM_TYPE_CACHEABLE {
                if st.cbo_type == CBO_ZERO {
                    // §3.8/L1D §3.6: ZERO supplies zero bytes for the
                    // selected span only. A full block selects the
                    // aligned line; a partial span masks exactly that
                    // span, so bytes outside it survive. A zero-size
                    // ZERO completes with no transfer; a span crossing
                    // the line faults before any side effect.
                    let off = pure::byte_offset(st.phys_addr);
                    if st.size == 0 {
                        store_token_fault = Some(0);
                    } else if off.wrapping_add(st.size as usize) > CACHE_BLK_SIZE {
                        store_token_fault = Some(1);
                    } else {
                        st.line_mask = pure::span_mask(off, st.size as usize);
                        st.line_data = CACHE_LINE_ZERO;
                        store_resp_needed = true;
                    }
                } else if st.cbo_type == CBO_NONE {
                    let off = pure::byte_offset(st.phys_addr);
                    if st.size == 0 {
                        store_token_fault = Some(0);
                    } else if st.size > 8 || off.wrapping_add(st.size as usize) > CACHE_BLK_SIZE {
                        store_token_fault = Some(1);
                    } else {
                        st.line_mask = pure::span_mask(off, st.size as usize);
                        st.line_data = pure::scalar_to_line_at(st.data, off, st.size as usize);
                        store_resp_needed = true;
                    }
                } else if st.cbo_type != CBO_INVAL
                    && st.cbo_type != CBO_CLEAN
                    && st.cbo_type != CBO_FLUSH
                {
                    store_token_fault = Some(1);
                }
            }
            if let Some(tok_fault) = store_token_fault {
                let mut tk = 0;
                while tk < RESP_SLOTS {
                    if !toks[tk].valid {
                        toks[tk] = RespToken {
                            valid: true,
                            kind: TOK_STORE,
                            idx: st.idx,
                            is_frag1: st.is_frag1,
                            cflow_hint: 0,
                            data: 0,
                            fault: tok_fault,
                            phys_addr: 0,
                            size: 0,
                            ready_cycle: cyc,
                            gate_wb: None,
                            gate_ok: false,
                            beat_data: DCACHE_BEAT_ZERO,
                            bank_map: DCACHE_BANK_MAP_EMPTY,
                            use_bank_map: false,
                            exok: false,
                        };
                        work_store = None;
                        break;
                    }
                    tk += 1;
                }
            } else if st.line_mask != 0 {
                // ADR 0045 kind 1: fire-and-forget Sbuffer drain write.
                let la = pure::line_addr_of(st.phys_addr);
                let index = pure::extract_index(la, NUM_SETS);
                let tg = pure::extract_tag(la, idx_bits);
                let mut hit_way: Option<usize> = None;
                let mut w = 0;
                while w < ASSOC {
                    if self.state_valid[index][w] && self.state_tag[index][w] == tg {
                        hit_way = Some(w);
                        break;
                    }
                    w += 1;
                }
                // An ordered (zero-mask) store hit needs a reserved
                // response token before the merge side effect.
                let mut hit_tok: Option<usize> = None;
                if store_resp_needed {
                    let mut tk = 0;
                    while tk < RESP_SLOTS {
                        if !toks[tk].valid {
                            hit_tok = Some(tk);
                            break;
                        }
                        tk += 1;
                    }
                }
                if let Some(hw) = hit_way {
                    if store_resp_needed && hit_tok.is_none() {
                        // Held for a later cycle; no merge, no drop.
                    } else {
                    arr_merge = Some(ArrMergeOp {
                        index,
                        way: hw,
                        mask: st.line_mask,
                        data: st.line_data,
                    });
                    let mut pk = 0;
                    while pk < PUSH_DEPTH {
                        if push_q[pk].valid && push_q[pk].line_addr == la {
                            push_q[pk].line_data =
                                pure::merge_masked(&push_q[pk].line_data, st.line_mask, &st.line_data);
                            push_q[pk].upd_cycle = cyc;
                        }
                        pk += 1;
                    }
                    if touch_count < 4 {
                        touches[touch_count] = SetWay { index, way: hw };
                        touch_count = touch_count.wrapping_add(1);
                    }
                    if let Some(tk) = hit_tok {
                        toks[tk] = RespToken {
                            valid: true,
                            kind: TOK_STORE,
                            idx: st.idx,
                            is_frag1: st.is_frag1,
                            cflow_hint: 0,
                            data: 0,
                            fault: 0,
                            phys_addr: 0,
                            size: 0,
                            ready_cycle: cyc,
                            gate_wb: None,
                            gate_ok: false,
                            beat_data: DCACHE_BEAT_ZERO,
                            bank_map: DCACHE_BANK_MAP_EMPTY,
                            use_bank_map: false,
                            exok: false,
                        };
                    }
                    work_store = None;
                    }
                } else {
                    // Miss: coalesce into ALLOCATED/MEM_ISSUED CLS_STORE MSHR or allocate.
                    let dw = PL2Waiter {
                        idx: st.idx,
                        is_frag1: st.is_frag1,
                        cflow_hint: 0,
                        want_refill: false,
                        memory_type: MEM_TYPE_CACHEABLE,
                        is_load: false,
                        phys_addr: la,
                        size: CACHE_BLK_SIZE as u8,
                        line_data: st.line_data,
                        drain_mask: st.line_mask,
                        resp_issued: false,
                        accept_cycle: cyc,
                        bank_map: DCACHE_BANK_MAP_EMPTY,
                        use_bank_map: false,
                        excl: false,
                        resp_needed: store_resp_needed,
                    };
                    let mut attached = false;
                    let mut late_conflict = false;
                    let mut k = 0;
                    while k < NUM_MSHRS {
                        if mshrs[k].valid && mshrs[k].line_addr == la {
                            if mshrs[k].access_class == CLS_STORE
                                && (mshrs[k].state == ST_ALLOCATED
                                    || mshrs[k].state == ST_MEM_ISSUED)
                            {
                                if mshrs[k].num_waiters < MAX_W {
                                    let nw = mshrs[k].num_waiters;
                                    mshrs[k].waiters[nw] = dw;
                                    mshrs[k].num_waiters = nw.wrapping_add(1);
                                    attached = true;
                                } else {
                                    // Waiter-full: backpressure the held
                                    // store; never allocate a second
                                    // same-line MSHR.
                                    late_conflict = true;
                                }
                            } else {
                                late_conflict = true;
                                if mshrs[k].access_class == CLS_LOAD {
                                    // Suppress stale pre-store refill push from the older load MSHR
                                    // so it cannot overwrite the drained store bytes in L1D.
                                    mshrs[k].push_needed = false;
                                    mshrs[k].push_done = true;
                                    let mut pk = 0;
                                    while pk < PUSH_DEPTH {
                                        if push_q[pk].valid && push_q[pk].line_addr == la {
                                            push_q[pk] = PUSH_ENTRY_EMPTY;
                                        }
                                        pk += 1;
                                    }
                                }
                            }
                            break;
                        }
                        k += 1;
                    }
                    if !attached && !late_conflict {
                        let mut free_k: Option<usize> = None;
                        let mut j = 0;
                        while j < NUM_MSHRS {
                            if !mshrs[j].valid {
                                free_k = Some(j);
                                break;
                            }
                            j += 1;
                        }
                        if let Some(fk) = free_k {
                            let mut e = pure::mshr_entry_empty::<MAX_W>();
                            e.valid = true;
                            e.line_addr = la;
                            e.index = index;
                            e.tag = tg;
                            e.access_class = CLS_STORE;
                            e.num_waiters = 1;
                            e.waiters[0] = dw;
                            if st.line_mask == !0u64 {
                                // R3 full-line overwrite: skip memory fetch!
                                e.state = ST_FILL_DONE;
                                e.fill_done_cycle = cyc;
                            } else {
                                e.state = ST_ALLOCATED;
                            }
                            mshrs[fk] = e;
                            attached = true;
                        }
                    }
                    if attached {
                        work_store = None;
                    }
                }
            } else if st.cbo_type == CBO_INVAL
                || st.cbo_type == CBO_CLEAN
                || st.cbo_type == CBO_FLUSH
            {
                // Kind 2: store-channel maintenance op.
                let la = pure::line_addr_of(st.phys_addr);
                if st.memory_type != MEM_TYPE_CACHEABLE {
                    // §6.1: maintenance on an NC/IO address is an
                    // unsupported shape; fault before any side effect
                    // instead of completing as a cacheable line op.
                    let mut tk = 0;
                    while tk < RESP_SLOTS {
                        if !toks[tk].valid {
                            toks[tk] = RespToken {
                                valid: true,
                                kind: TOK_STORE,
                                idx: st.idx,
                                is_frag1: st.is_frag1,
                                cflow_hint: 0,
                                data: 0,
                                fault: 1,
                                phys_addr: 0,
                                size: 0,
                                ready_cycle: cyc,
                                gate_wb: None,
                                gate_ok: false,

                                beat_data: DCACHE_BEAT_ZERO,

                                bank_map: DCACHE_BANK_MAP_EMPTY,

                                use_bank_map: false,

                                exok: false,
                            };
                            work_store = None;
                            break;
                        }
                        tk += 1;
                    }
                } else {
                    let index = pure::extract_index(la, NUM_SETS);
                    let tg = pure::extract_tag(la, idx_bits);
                    let mut way_opt: Option<usize> = None;
                    let mut w = 0;
                    while w < ASSOC {
                        if self.state_valid[index][w] && self.state_tag[index][w] == tg {
                            way_opt = Some(w);
                            break;
                        }
                        w += 1;
                    }
                    let is_inval = st.cbo_type == CBO_INVAL;
                    let is_flush = st.cbo_type == CBO_FLUSH;
                    let is_clean = st.cbo_type == CBO_CLEAN;
                    // §3.8: INVAL discards dirty bytes only with
                    // explicit destructive permission. The legacy
                    // command carries none, so a dirty INVAL takes
                    // flush semantics: write back first, ack gated on
                    // writeback completion like CLEAN/FLUSH.
                    let need_wb = match way_opt {
                        Some(wy) => {
                            self.state_dirty[index][wy] && (is_clean || is_flush || is_inval)
                        }
                        None => false,
                    };
                    let mut wb_slot: Option<usize> = None;
                    if need_wb {
                        let mut wi = 0;
                        while wi < NUM_WB {
                            if !wbs[wi].valid {
                                wb_slot = Some(wi);
                                break;
                            }
                            wi += 1;
                        }
                    }
                    // Serialize with same-line fills/installs and older
                    // dirty writebacks: acking now could precede a fill
                    // that restores the line or dirty bytes not yet in
                    // memory. Hold the command; both hazards progress
                    // without the store channel.
                    let mut maint_hazard = false;
                    let mut hk = 0;
                    while hk < NUM_MSHRS {
                        if mshrs[hk].valid && mshrs[hk].line_addr == la {
                            maint_hazard = true;
                            break;
                        }
                        hk += 1;
                    }
                    let mut hw2 = 0;
                    while hw2 < NUM_WB {
                        if wbs[hw2].valid && wbs[hw2].line_addr == la {
                            maint_hazard = true;
                            break;
                        }
                        hw2 += 1;
                    }
                    // Reserve the response token before any side effect;
                    // otherwise a token-full retry would re-execute on the
                    // already-cleared line and ack ungated.
                    let mut maint_tok: Option<usize> = None;
                    let mut mtk = 0;
                    while mtk < RESP_SLOTS {
                        if !toks[mtk].valid {
                            maint_tok = Some(mtk);
                            break;
                        }
                        mtk += 1;
                    }
                    if !maint_hazard && maint_tok.is_some() && (!need_wb || wb_slot.is_some()) {
                        if is_inval || is_flush {
                            if suppressed_count < 2 {
                                suppressed_lines[suppressed_count] = la;
                                suppressed_count = suppressed_count.wrapping_add(1);
                            }
                            if let Some(wy) = way_opt {
                                if valid_clear_count < 2 {
                                    valid_clears[valid_clear_count] = SetWay { index, way: wy };
                                    valid_clear_count = valid_clear_count.wrapping_add(1);
                                }
                            }
                        }
                        if let (Some(wy), Some(ws)) = (way_opt, wb_slot) {
                            wbs[ws] = WbEntry {
                                valid: true,
                                line_addr: la,
                                line_data: self.state_data[index][wy],
                                mem_id: 0,
                                issued: false,
                            };
                            if dirty_clear_count < 2 {
                                dirty_clears[dirty_clear_count] = SetWay { index, way: wy };
                                dirty_clear_count = dirty_clear_count.wrapping_add(1);
                            }
                        }
                        if let Some(tk) = maint_tok {
                            toks[tk] = RespToken {
                                valid: true,
                                kind: TOK_STORE,
                                idx: st.idx,
                                is_frag1: st.is_frag1,
                                cflow_hint: 0,
                                data: 0,
                                fault: 0,
                                phys_addr: 0,
                                size: 0,
                                ready_cycle: cyc,
                                gate_wb: wb_slot,
                                gate_ok: false,
                                beat_data: DCACHE_BEAT_ZERO,
                                bank_map: DCACHE_BANK_MAP_EMPTY,
                                use_bank_map: false,
                                exok: false,
                            };
                            work_store = None;
                        }
                    }
                }
            } else if st.cbo_type != CBO_NONE && st.cbo_type != CBO_ZERO {
                // Unknown CBO on the NC path: unsupported shape,
                // fault before issue (§6.1), never a data store.
                // (Cacheable unknown CBO faults in the rewrite above;
                // INVAL/CLEAN/FLUSH took the maintenance branch.)
                let mut tk = 0;
                while tk < RESP_SLOTS {
                    if !toks[tk].valid {
                        toks[tk] = RespToken {
                            valid: true,
                            kind: TOK_STORE,
                            idx: st.idx,
                            is_frag1: st.is_frag1,
                            cflow_hint: 0,
                            data: 0,
                            fault: 1,
                            phys_addr: 0,
                            size: 0,
                            ready_cycle: cyc,
                            gate_wb: None,
                            gate_ok: false,
                            beat_data: DCACHE_BEAT_ZERO,
                            bank_map: DCACHE_BANK_MAP_EMPTY,
                            use_bank_map: false,
                            exok: false,
                        };
                        work_store = None;
                        break;
                    }
                    tk += 1;
                }
            } else if st.memory_type != MEM_TYPE_CACHEABLE {
                // Kind 3: NC/IO scalar store one-shot (I4).
                let mut ni = 0;
                while ni < NUM_NC {
                    if !ncs[ni].valid {
                        ncs[ni] = NcSlot {
                            valid: true,
                            mem_id: 0,
                            idx: st.idx,
                            is_frag1: st.is_frag1,
                            cflow_hint: 0,
                            is_load: false,
                            phys_addr: st.phys_addr,
                            size: st.size,
                            // §3.8/§6.1: an uncached ZERO transfers
                            // explicit zero bytes, not the payload.
                            data: if st.cbo_type == CBO_ZERO { 0 } else { st.data },
                            memory_type: st.memory_type,
                            issued: false,
                            done: false,
                            resp_data: 0,
                            resp_beat_data: DCACHE_BEAT_ZERO,
                            bank_map: DCACHE_BANK_MAP_EMPTY,
                            use_bank_map: false,
                            // §6.3: an NC SC carries its exclusive
                            // flag to the system monitor; the verdict
                            // returns on the memory response.
                            excl: st.excl,
                            resp_exok: false,
                            resp_error: false,
                            seq_beat: false,
                            beat_next: 0,
                        };
                        if st.size == 0 {
                            // No bytes: complete with no device transfer.
                            ncs[ni].done = true;
                        } else if st.size > 8 && st.cbo_type == CBO_NONE {
                            // u64 payload cannot carry a wider exact
                            // store; fault before issue, no truncation.
                            ncs[ni].done = true;
                            ncs[ni].resp_error = true;
                        } else if st.cbo_type == CBO_ZERO
                            && (st.size as usize) > CACHE_BLK_SIZE
                        {
                            // A ZERO span wider than a line is not a
                            // legal exact transfer; fault before issue.
                            ncs[ni].done = true;
                            ncs[ni].resp_error = true;
                        }
                        work_store = None;
                        break;
                    }
                    ni += 1;
                }
            }
        }

        // 1b. Load channel (N_RD slots).
        let mut li = 0;
        while li < N_RD {
            if let Some(req) = work_loads[li] {
                if req.memory_type != MEM_TYPE_CACHEABLE {
                    // Exact NC/device shape, decided before any issue:
                    // a gap-free bank-map span issues as that span only;
                    // a scattered normal-NC beat sequences exact byte
                    // transfers; a scattered device/exclusive beat or an
                    // out-of-line map faults with no transfer. A zero-byte
                    // request completes with no transfer.
                    let beat_info = if req.use_bank_map {
                        pure::nc_beat_info(&req.bank_map)
                    } else {
                        0
                    };
                    let beat_count = beat_info & 0xFF;
                    let beat_contig = (beat_info >> 24) & 1 != 0;
                    let beat_bad = (beat_info >> 25) & 1 != 0;
                    let mut nc_seq = false;
                    let mut nc_done = false;
                    let mut nc_fault = false;
                    if req.use_bank_map {
                        if beat_bad {
                            nc_done = true;
                            nc_fault = true;
                        } else if beat_count == 0 {
                            nc_done = true;
                        } else if !beat_contig {
                            if req.memory_type == MEM_TYPE_NC && !req.excl {
                                nc_seq = true;
                            } else {
                                nc_done = true;
                                nc_fault = true;
                            }
                        }
                    } else if req.size == 0 {
                        nc_done = true;
                    } else if req.size > 8 {
                        // Scalar response data is u64; a wider exact
                        // transfer could not be delivered, so fault
                        // before issue instead of truncating.
                        nc_done = true;
                        nc_fault = true;
                    }
                    let mut ni = 0;
                    while ni < NUM_NC {
                        if !ncs[ni].valid {
                            ncs[ni] = NcSlot {
                                valid: true,
                                mem_id: 0,
                                idx: req.idx,
                                is_frag1: req.is_frag1,
                                cflow_hint: req.cflow_hint,
                                is_load: true,
                                phys_addr: req.phys_addr,
                                size: req.size,
                                data: 0,
                                memory_type: req.memory_type,
                                issued: false,
                                done: nc_done,
                                resp_data: 0,
                                resp_beat_data: DCACHE_BEAT_ZERO,
                                bank_map: req.bank_map,
                                use_bank_map: req.use_bank_map,
                                excl: req.excl,
                                resp_exok: false,
                                resp_error: nc_fault,
                                seq_beat: nc_seq,
                                beat_next: 0,
                            };
                            work_loads[li] = None;
                            break;
                        }
                        ni += 1;
                    }
                } else {
                    let la = pure::line_addr_of(req.phys_addr);
                    let index = pure::extract_index(la, NUM_SETS);
                    let tg = pure::extract_tag(la, idx_bits);
                    let mut hit_way: Option<usize> = None;
                    let mut w = 0;
                    while w < ASSOC {
                        if self.state_valid[index][w] && self.state_tag[index][w] == tg {
                            hit_way = Some(w);
                            break;
                        }
                        w += 1;
                    }
                    if let Some(hw) = hit_way {
                        // R2: if want_refill, ensure push queue has existing or free slot.
                        let mut push_slot: Option<usize> = None;
                        if req.want_refill {
                            let mut pk = 0;
                            while pk < PUSH_DEPTH {
                                if push_q[pk].valid && push_q[pk].line_addr == la {
                                    push_slot = Some(pk);
                                    break;
                                }
                                pk += 1;
                            }
                            if push_slot.is_none() {
                                let mut pk2 = 0;
                                while pk2 < PUSH_DEPTH {
                                    if !push_q[pk2].valid {
                                        push_slot = Some(pk2);
                                        break;
                                    }
                                    pk2 += 1;
                                }
                            }
                        }
                        // Reserve the response token before accepting the
                        // hit; without one the load stays held instead of
                        // being consumed with its response dropped.
                        let mut hit_tok: Option<usize> = None;
                        let mut htk = 0;
                        while htk < RESP_SLOTS {
                            if !toks[htk].valid {
                                hit_tok = Some(htk);
                                break;
                            }
                            htk += 1;
                        }
                        if hit_tok.is_some() && (!req.want_refill || push_slot.is_some()) {
                            let mut line_now = self.state_data[index][hw];
                            if let Some(m) = arr_merge {
                                if m.index == index && m.way == hw {
                                    line_now = pure::merge_masked(&line_now, m.mask, &m.data);
                                }
                            }
                            let val = pure::extract_bytes(
                                &line_now,
                                pure::byte_offset(req.phys_addr),
                                req.size as usize,
                            );
                            let beat = if req.use_bank_map {
                                pure::extract_beat_bytes(&line_now, &req.bank_map)
                            } else {
                                DCACHE_BEAT_ZERO
                            };
                            if let Some(tk) = hit_tok {
                                toks[tk] = RespToken {
                                    valid: true,
                                    kind: TOK_LOAD,
                                    idx: req.idx,
                                    is_frag1: req.is_frag1,
                                    cflow_hint: req.cflow_hint,
                                    data: val,
                                    fault: 0,
                                    phys_addr: req.phys_addr,
                                    size: req.size,
                                    ready_cycle: cyc.wrapping_add(l2_lat_u64),
                                    gate_wb: None,
                                    gate_ok: false,
                                    beat_data: beat,
                                    bank_map: req.bank_map,
                                    use_bank_map: req.use_bank_map,
                                    // §6.3: exclusive form is NC-only;
                                    // a cacheable hit performs no
                                    // monitor operation, verdict clear.
                                    exok: false,
                                };
                            }
                            if touch_count < 4 {
                                touches[touch_count] = SetWay { index, way: hw };
                                touch_count = touch_count.wrapping_add(1);
                            }
                            if let Some(ps) = push_slot {
                                if push_q[ps].valid {
                                    push_q[ps].line_data = line_now;
                                    push_q[ps].upd_cycle = cyc;
                                } else {
                                    push_q[ps] = PushEntry {
                                        valid: true,
                                        line_addr: la,
                                        line_data: line_now,
                                        enq_cycle: cyc,
                                        upd_cycle: cyc,
                                    };
                                }
                            }
                            work_loads[li] = None;
                        }
                    } else {
                        // Miss: coalesce into ALLOCATED/MEM_ISSUED CLS_LOAD MSHR or allocate.
                        let lw = PL2Waiter {
                            idx: req.idx,
                            is_frag1: req.is_frag1,
                            cflow_hint: req.cflow_hint,
                            want_refill: req.want_refill,
                            memory_type: req.memory_type,
                            is_load: true,
                            phys_addr: req.phys_addr,
                            size: req.size,
                            line_data: CACHE_LINE_ZERO,
                            drain_mask: 0,
                            resp_issued: false,
                            accept_cycle: cyc,
                            bank_map: req.bank_map,
                            use_bank_map: req.use_bank_map,
                            excl: req.excl,
                            resp_needed: false,
                        };
                        let mut attached = false;
                        let mut late_conflict = false;
                        let mut k = 0;
                        while k < NUM_MSHRS {
                            if mshrs[k].valid && mshrs[k].line_addr == la {
                                if mshrs[k].access_class == CLS_LOAD
                                    && (mshrs[k].state == ST_ALLOCATED
                                        || mshrs[k].state == ST_MEM_ISSUED)
                                {
                                    if mshrs[k].num_waiters < MAX_W {
                                        let nw = mshrs[k].num_waiters;
                                        mshrs[k].waiters[nw] = lw;
                                        mshrs[k].num_waiters = nw.wrapping_add(1);
                                        if req.want_refill {
                                            mshrs[k].push_needed = true;
                                        }
                                        attached = true;
                                    } else {
                                        // Waiter-full: backpressure the
                                        // held load; never allocate a
                                        // second same-line MSHR.
                                        late_conflict = true;
                                    }
                                } else {
                                    late_conflict = true;
                                }
                                break;
                            }
                            k += 1;
                        }
                        if !attached && !late_conflict {
                            let mut free_k: Option<usize> = None;
                            let mut j = 0;
                            while j < NUM_MSHRS {
                                if !mshrs[j].valid {
                                    free_k = Some(j);
                                    break;
                                }
                                j += 1;
                            }
                            if let Some(fk) = free_k {
                                let mut e = pure::mshr_entry_empty::<MAX_W>();
                                e.valid = true;
                                e.state = ST_ALLOCATED;
                                e.line_addr = la;
                                e.index = index;
                                e.tag = tg;
                                e.access_class = CLS_LOAD;
                                e.push_needed = req.want_refill;
                                e.num_waiters = 1;
                                e.waiters[0] = lw;
                                mshrs[fk] = e;
                                attached = true;
                            }
                        }
                        if attached {
                            work_loads[li] = None;
                        }
                    }
                }
            }
            li += 1;
        }

        // 1c. CacheCtrl maintenance command (dual trigger §3.7).
        if let Some(cmd) = work_ctrl {
            let la = pure::line_addr_of(cmd.line_addr);
            let index = pure::extract_index(la, NUM_SETS);
            let tg = pure::extract_tag(la, idx_bits);
            let mut way_opt: Option<usize> = None;
            let mut w = 0;
            while w < ASSOC {
                if self.state_valid[index][w] && self.state_tag[index][w] == tg {
                    way_opt = Some(w);
                    break;
                }
                w += 1;
            }
            let is_inval = cmd.op == CBO_INVAL;
            let is_flush = cmd.op == CBO_FLUSH;
            let is_clean = cmd.op == CBO_CLEAN;
            let mut dirty_now = match way_opt {
                Some(wy) => self.state_dirty[index][wy],
                None => false,
            };
            let mut line_now = match way_opt {
                Some(wy) => self.state_data[index][wy],
                None => CACHE_LINE_ZERO,
            };
            if let (Some(wy), Some(m)) = (way_opt, arr_merge) {
                if m.index == index && m.way == wy {
                    line_now = pure::merge_masked(&line_now, m.mask, &m.data);
                    dirty_now = true;
                }
            }
            // §3.8: as store-channel INVAL above, no destructive
            // permission exists on the legacy command, so a dirty
            // INVAL writes back (flush semantics) before the ack.
            let need_wb = dirty_now && (is_clean || is_flush || is_inval);
            let mut wb_slot: Option<usize> = None;
            if need_wb {
                let mut wi = 0;
                while wi < NUM_WB {
                    if !wbs[wi].valid {
                        wb_slot = Some(wi);
                        break;
                    }
                    wi += 1;
                }
            }
            // Same serialization as store-channel maintenance: hold while
            // a same-line MSHR or older writeback is live, and reserve
            // the ack token before any side effect.
            let mut maint_hazard = false;
            let mut hk = 0;
            while hk < NUM_MSHRS {
                if mshrs[hk].valid && mshrs[hk].line_addr == la {
                    maint_hazard = true;
                    break;
                }
                hk += 1;
            }
            let mut hw2 = 0;
            while hw2 < NUM_WB {
                if wbs[hw2].valid && wbs[hw2].line_addr == la {
                    maint_hazard = true;
                    break;
                }
                hw2 += 1;
            }
            let mut maint_tok: Option<usize> = None;
            let mut mtk = 0;
            while mtk < RESP_SLOTS {
                if !toks[mtk].valid {
                    maint_tok = Some(mtk);
                    break;
                }
                mtk += 1;
            }
            if !maint_hazard && maint_tok.is_some() && (!need_wb || wb_slot.is_some()) {
                if is_inval || is_flush {
                    if suppressed_count < 2 {
                        suppressed_lines[suppressed_count] = la;
                        suppressed_count = suppressed_count.wrapping_add(1);
                    }
                    if let Some(wy) = way_opt {
                        if valid_clear_count < 2 {
                            valid_clears[valid_clear_count] = SetWay { index, way: wy };
                            valid_clear_count = valid_clear_count.wrapping_add(1);
                        }
                    }
                }
                if let (Some(wy), Some(ws)) = (way_opt, wb_slot) {
                    wbs[ws] = WbEntry {
                        valid: true,
                        line_addr: la,
                        line_data: line_now,
                        mem_id: 0,
                        issued: false,
                    };
                    if dirty_clear_count < 2 {
                        dirty_clears[dirty_clear_count] = SetWay { index, way: wy };
                        dirty_clear_count = dirty_clear_count.wrapping_add(1);
                    }
                }
                if let Some(tk) = maint_tok {
                    toks[tk] = RespToken {
                        valid: true,
                        kind: TOK_ACK,
                        idx: 0,
                        is_frag1: false,
                        cflow_hint: 0,
                        data: cmd.tag as u64,
                        fault: 0,
                        phys_addr: 0,
                        size: 0,
                        ready_cycle: cyc,
                        gate_wb: wb_slot,
                        gate_ok: false,
                        beat_data: DCACHE_BEAT_ZERO,
                        bank_map: DCACHE_BANK_MAP_EMPTY,
                        use_bank_map: false,
                        exok: false,
                    };
                    work_ctrl = None;
                }
            }
        }

        // Apply P8 push suppressions immediately to push_q + MSHR push gates.
        let mut si = 0;
        while si < suppressed_count {
            let sl = suppressed_lines[si];
            let mut pk = 0;
            while pk < PUSH_DEPTH {
                if push_q[pk].valid && push_q[pk].line_addr == sl {
                    push_q[pk] = PUSH_ENTRY_EMPTY;
                }
                pk += 1;
            }
            let mut mk = 0;
            while mk < NUM_MSHRS {
                if mshrs[mk].valid && mshrs[mk].line_addr == sl && mshrs[mk].push_needed {
                    mshrs[mk].push_done = true;
                }
                mk += 1;
            }
            si += 1;
        }

        // =================================================================
        // PHASE 2: FILL (pl2_mem_resp intake, install, dirty victim WB)
        // =================================================================
        let mut install_mshr_idx: Option<usize> = None;

        if let Some(resp) = mem_resp_opt {
            let mut matched = false;
            let mut k = 0;
            while k < NUM_MSHRS {
                if mshrs[k].valid && mshrs[k].state == ST_MEM_ISSUED && mshrs[k].mem_id == resp.id {
                    matched = true;
                    if resp.error {
                        mshrs[k].fault = 1;
                        mshrs[k].push_needed = false;
                        mshrs[k].push_done = true;
                        mshrs[k].state = ST_PUSH_PENDING;
                        mshrs[k].fill_done_cycle = cyc;
                        if mshrs[k].access_class == CLS_STORE {
                            set_drain_err = true;
                        }
                    } else {
                        mshrs[k].fill_data = resp.data;
                        mshrs[k].state = ST_FILL_DONE;
                        mshrs[k].fill_done_cycle = cyc;
                        install_mshr_idx = Some(k);
                    }
                    break;
                }
                k += 1;
            }
            if !matched {
                let mut wk = 0;
                while wk < NUM_WB {
                    if wbs[wk].valid && wbs[wk].issued && wbs[wk].mem_id == resp.id {
                        matched = true;
                        if resp.error {
                            set_wb_err = true;
                        }
                        wbs[wk] = WB_ENTRY_EMPTY;
                        // Maintenance completion: the ack waits for the
                        // writeback to complete in memory, not merely to
                        // issue. (An error still releases the ack; the
                        // sticky wb error records the failure; a gated
                        // store token also carries fault=1, while the
                        // CacheCtrl ack has no fault field.)
                        let mut tk = 0;
                        while tk < RESP_SLOTS {
                            if toks[tk].valid && toks[tk].gate_wb == Some(wk) {
                                toks[tk].gate_ok = true;
                                if resp.error {
                                    toks[tk].fault = 1;
                                }
                            }
                            tk += 1;
                        }
                        break;
                    }
                    wk += 1;
                }
            }
            if !matched {
                let mut nk = 0;
                while nk < NUM_NC {
                    if ncs[nk].valid && ncs[nk].issued && !ncs[nk].done && ncs[nk].mem_id == resp.id {
                        if ncs[nk].seq_beat {
                            // One exact byte landed for lane `beat_next`.
                            let lane = ncs[nk].beat_next as usize;
                            if resp.error {
                                ncs[nk].done = true;
                                ncs[nk].resp_error = true;
                            } else {
                                if lane < 16 {
                                    ncs[nk].resp_beat_data[lane] = resp.data[0];
                                }
                                // Advance to the next present lane.
                                let mut nxt = lane.wrapping_add(1);
                                while nxt < 16 && !ncs[nk].bank_map[nxt].present {
                                    nxt += 1;
                                }
                                if nxt >= 16 {
                                    ncs[nk].done = true;
                                } else {
                                    ncs[nk].beat_next = nxt as u8;
                                    ncs[nk].issued = false;
                                }
                            }
                        } else {
                            ncs[nk].done = true;
                            ncs[nk].resp_error = resp.error;
                            // §6.3: relay the monitor verdict as
                            // returned; a fault carries no verdict.
                            ncs[nk].resp_exok = resp.exok && !resp.error;
                            if resp.error || !ncs[nk].use_bank_map {
                                ncs[nk].resp_data = if resp.error {
                                    0
                                } else {
                                    pure::extract_bytes(&resp.data, 0, ncs[nk].size as usize)
                                };
                                ncs[nk].resp_beat_data = DCACHE_BEAT_ZERO;
                            } else {
                                // Exact span response: byte 0 of the
                                // response is the span's lowest offset.
                                let info = pure::nc_beat_info(&ncs[nk].bank_map);
                                let lo = ((info >> 8) & 0xFF) as usize;
                                let mut beat = DCACHE_BEAT_ZERO;
                                let mut bn = 0usize;
                                while bn < 16 {
                                    if ncs[nk].bank_map[bn].present {
                                        let off = bn.wrapping_add(
                                            16usize.wrapping_mul(
                                                ncs[nk].bank_map[bn].bankaddr as usize,
                                            ),
                                        );
                                        if off >= lo && off.wrapping_sub(lo) < CACHE_BLK_SIZE {
                                            beat[bn] = resp.data[off.wrapping_sub(lo)];
                                        }
                                    }
                                    bn += 1;
                                }
                                ncs[nk].resp_beat_data = beat;
                                let poff = pure::byte_offset(ncs[nk].phys_addr);
                                ncs[nk].resp_data = if poff >= lo {
                                    pure::extract_bytes(
                                        &resp.data,
                                        poff.wrapping_sub(lo),
                                        ncs[nk].size as usize,
                                    )
                                } else {
                                    0
                                };
                            }
                        }
                        break;
                    }
                    nk += 1;
                }
            }
        }

        // If no arrival triggered install, pick first ST_FILL_DONE MSHR to install.
        if install_mshr_idx.is_none() {
            let mut k = 0;
            while k < NUM_MSHRS {
                if mshrs[k].valid && mshrs[k].state == ST_FILL_DONE {
                    install_mshr_idx = Some(k);
                    break;
                }
                k += 1;
            }
        }

        if let Some(mk) = install_mshr_idx {
            let m = mshrs[mk];
            let index = m.index;
            let mut existing: Option<usize> = None;
            let mut w = 0;
            while w < ASSOC {
                if self.state_valid[index][w] && self.state_tag[index][w] == m.tag {
                    existing = Some(w);
                    break;
                }
                w += 1;
            }
            let victim = match existing {
                Some(ew) => ew,
                // §3.3: invalid way first, then clean, tree tie-break.
                None => pure::victim_way(
                    self.state_repl_bits[index],
                    a_lvls,
                    ASSOC,
                    &self.state_valid[index],
                    &self.state_dirty[index],
                ),
            };
            // Defer if same-tick merge/clear targets the victim way.
            let mut conflict = false;
            if let Some(mg) = arr_merge {
                if mg.index == index && mg.way == victim {
                    conflict = true;
                }
            }
            let mut ci = 0;
            while ci < valid_clear_count {
                if valid_clears[ci].index == index && valid_clears[ci].way == victim {
                    conflict = true;
                }
                ci += 1;
            }
            let mut di = 0;
            while di < dirty_clear_count {
                if dirty_clears[di].index == index && dirty_clears[di].way == victim {
                    conflict = true;
                }
                di += 1;
            }
            let victim_dirty = existing.is_none()
                && self.state_valid[index][victim]
                && self.state_dirty[index][victim];
            let mut wb_slot: Option<usize> = None;
            if victim_dirty {
                let mut wi = 0;
                while wi < NUM_WB {
                    if !wbs[wi].valid {
                        wb_slot = Some(wi);
                        break;
                    }
                    wi += 1;
                }
            }
            if !conflict && (!victim_dirty || wb_slot.is_some()) {
                if let Some(ws) = wb_slot {
                    let v_la = pure::line_addr_from(self.state_tag[index][victim], index, idx_bits);
                    wbs[ws] = WbEntry {
                        valid: true,
                        line_addr: v_la,
                        line_data: self.state_data[index][victim],
                        mem_id: 0,
                        issued: false,
                    };
                }
                let mut merged = match existing {
                    Some(ew) => self.state_data[index][ew],
                    None => m.fill_data,
                };
                if m.access_class == CLS_STORE {
                    let mut wi = 0;
                    while wi < m.num_waiters && wi < MAX_W {
                        let wt = m.waiters[wi];
                        if wt.drain_mask != 0 {
                            merged = pure::merge_masked(&merged, wt.drain_mask, &wt.line_data);
                        }
                        wi += 1;
                    }
                }
                let install_dirty = m.access_class == CLS_STORE
                    || match existing {
                        Some(ew) => self.state_dirty[index][ew],
                        None => false,
                    };
                arr_install = Some(ArrInstallOp {
                    index,
                    way: victim,
                    tag: m.tag,
                    data: merged,
                    dirty: install_dirty,
                });
                mshrs[mk].fill_data = merged;
                mshrs[mk].state = ST_PUSH_PENDING;
                if m.push_needed {
                    let mut ps: Option<usize> = None;
                    let mut pk = 0;
                    while pk < PUSH_DEPTH {
                        if push_q[pk].valid && push_q[pk].line_addr == m.line_addr {
                            ps = Some(pk);
                            break;
                        }
                        pk += 1;
                    }
                    if ps.is_none() {
                        let mut pk2 = 0;
                        while pk2 < PUSH_DEPTH {
                            if !push_q[pk2].valid {
                                ps = Some(pk2);
                                break;
                            }
                            pk2 += 1;
                        }
                    }
                    if let Some(slot) = ps {
                        if push_q[slot].valid {
                            push_q[slot].line_data = merged;
                            push_q[slot].upd_cycle = cyc;
                        } else {
                            push_q[slot] = PushEntry {
                                valid: true,
                                line_addr: m.line_addr,
                                line_data: merged,
                                enq_cycle: cyc,
                                upd_cycle: cyc,
                            };
                        }
                        mshrs[mk].push_enq_cycle = cyc;
                    }
                }
            }
        }

        // R2: retry deferred push upserts for ST_PUSH_PENDING MSHRs.
        let mut mk2 = 0;
        while mk2 < NUM_MSHRS {
            if mshrs[mk2].valid
                && mshrs[mk2].state == ST_PUSH_PENDING
                && mshrs[mk2].push_needed
                && !mshrs[mk2].push_done
                && mshrs[mk2].push_enq_cycle == PUSH_ENQ_NONE
            {
                let la = mshrs[mk2].line_addr;
                let mut ps: Option<usize> = None;
                let mut pk = 0;
                while pk < PUSH_DEPTH {
                    if push_q[pk].valid && push_q[pk].line_addr == la {
                        ps = Some(pk);
                        break;
                    }
                    pk += 1;
                }
                if ps.is_none() {
                    let mut pk2 = 0;
                    while pk2 < PUSH_DEPTH {
                        if !push_q[pk2].valid {
                            ps = Some(pk2);
                            break;
                        }
                        pk2 += 1;
                    }
                }
                if let Some(slot) = ps {
                    if push_q[slot].valid {
                        push_q[slot].line_data = mshrs[mk2].fill_data;
                        push_q[slot].upd_cycle = cyc;
                    } else {
                        push_q[slot] = PushEntry {
                            valid: true,
                            line_addr: la,
                            line_data: mshrs[mk2].fill_data,
                            enq_cycle: cyc,
                            upd_cycle: cyc,
                        };
                    }
                    mshrs[mk2].push_enq_cycle = cyc;
                }
            }
            mk2 += 1;
        }

        // =================================================================
        // PHASE 3: MEMPORT ARBITRATION (§3.10: WB prio else 3-way RR)
        // =================================================================
        let mut wb_occ = 0usize;
        let mut wb_first: Option<usize> = None;
        let mut wi = 0;
        while wi < NUM_WB {
            if wbs[wi].valid {
                wb_occ = wb_occ.wrapping_add(1);
                if !wbs[wi].issued && wb_first.is_none() {
                    let mut busy = false;
                    let mut mk = 0;
                    while mk < NUM_MSHRS {
                        if mshrs[mk].valid
                            && mshrs[mk].state == ST_MEM_ISSUED
                            && mshrs[mk].line_addr == wbs[wi].line_addr
                        {
                            busy = true;
                            break;
                        }
                        mk += 1;
                    }
                    if !busy {
                        wb_first = Some(wi);
                    }
                }
            }
            wi += 1;
        }

        let mut fill_first: Option<usize> = None;
        let mut fi = 0;
        while fi < NUM_MSHRS {
            if mshrs[fi].valid && mshrs[fi].state == ST_ALLOCATED && fill_first.is_none() {
                let la = mshrs[fi].line_addr;
                // I5: wait if another MSHR already tracks this line.
                let mut same = 0usize;
                let mut mk = 0;
                while mk < NUM_MSHRS {
                    if mshrs[mk].valid && mshrs[mk].line_addr == la {
                        same = same.wrapping_add(1);
                    }
                    mk += 1;
                }
                // I6: WB-before-FILL per line.
                let mut wb_blk = false;
                let mut wj = 0;
                while wj < NUM_WB {
                    if wbs[wj].valid && wbs[wj].line_addr == la {
                        wb_blk = true;
                        break;
                    }
                    wj += 1;
                }
                if same <= 1 && !wb_blk {
                    fill_first = Some(fi);
                }
            }
            fi += 1;
        }

        let mut nc_first: Option<usize> = None;
        let mut ni = 0;
        while ni < NUM_NC {
            if ncs[ni].valid && !ncs[ni].issued && !ncs[ni].done && nc_first.is_none() {
                nc_first = Some(ni);
            }
            ni += 1;
        }

        let mut chosen: Option<usize> = None; // 0=WB, 1=FILL, 2=NCIO
        if wb_first.is_some() && wb_occ >= wb_prio_thr {
            chosen = Some(0);
        } else {
            let mut step = 0;
            while step < 3 {
                let cls = self.state_rr_ptr.wrapping_add(step) % 3;
                if cls == 0 && wb_first.is_some() {
                    chosen = Some(0);
                    break;
                } else if cls == 1 && fill_first.is_some() {
                    chosen = Some(1);
                    break;
                } else if cls == 2 && nc_first.is_some() {
                    chosen = Some(2);
                    break;
                }
                step += 1;
            }
        }

        let mut next_mem_id = self.state_mem_id_alloc;
        let mut next_rr_ptr = self.state_rr_ptr;

        if let Some(cls) = chosen {
            // Allocate an ID that no outstanding request holds. The ID
            // cycle can wrap past a long-lived request (and, for some
            // parameter sets, is smaller than the entry pool), so a blind
            // counter would alias a live ID and misroute its response.
            // If every ID in the cycle is live, stall issue this cycle;
            // an outstanding response frees an ID.
            let mut free_id: Option<u16> = None;
            let mut probe = 0u32;
            while probe <= id_mask as u32 {
                let cand = self.state_mem_id_alloc.wrapping_add(probe as u16) & id_mask;
                let mut in_use = false;
                let mut mk = 0;
                while mk < NUM_MSHRS {
                    if mshrs[mk].valid
                        && mshrs[mk].state == ST_MEM_ISSUED
                        && mshrs[mk].mem_id == cand
                    {
                        in_use = true;
                        break;
                    }
                    mk += 1;
                }
                let mut wk = 0;
                while !in_use && wk < NUM_WB {
                    if wbs[wk].valid && wbs[wk].issued && wbs[wk].mem_id == cand {
                        in_use = true;
                        break;
                    }
                    wk += 1;
                }
                let mut nk = 0;
                while !in_use && nk < NUM_NC {
                    if ncs[nk].valid && ncs[nk].issued && !ncs[nk].done && ncs[nk].mem_id == cand {
                        in_use = true;
                        break;
                    }
                    nk += 1;
                }
                if !in_use {
                    free_id = Some(cand);
                    break;
                }
                probe = probe.wrapping_add(1);
            }
            if self.pl2_mem_req.rdy() && free_id.is_some() {
                let mid = match free_id {
                    Some(v) => v,
                    None => 0,
                };
                next_mem_id = mid.wrapping_add(1) & id_mask;
                next_rr_ptr = cls.wrapping_add(1) % 3;
                if cls == 0 {
                    if let Some(ws) = wb_first {
                        self.pl2_mem_req.call(PL2MemReq {
                            paddr: wbs[ws].line_addr,
                            size: CACHE_BLK_SIZE as u8,
                            is_write: true,
                            data: wbs[ws].line_data,
                            id: mid,
                            memory_type: MEM_TYPE_CACHEABLE,
                            excl: false,
                        });
                        wbs[ws].issued = true;
                        wbs[ws].mem_id = mid;
                    }
                } else if cls == 1 {
                    if let Some(fs) = fill_first {
                        self.pl2_mem_req.call(PL2MemReq {
                            paddr: mshrs[fs].line_addr,
                            size: CACHE_BLK_SIZE as u8,
                            is_write: false,
                            data: CACHE_LINE_ZERO,
                            id: mid,
                            memory_type: MEM_TYPE_CACHEABLE,
                            excl: false,
                        });
                        mshrs[fs].state = ST_MEM_ISSUED;
                        mshrs[fs].mem_id = mid;
                    }
                } else if let Some(ns) = nc_first {
                    let nc = ncs[ns];
                    // Exact transfer only: a bank-map beat issues as its
                    // gap-free span, or (scattered normal NC) as one exact
                    // byte for the current lane. Never a full line.
                    let mut req_paddr = nc.phys_addr;
                    let mut req_size = nc.size;
                    if nc.is_load && nc.use_bank_map {
                        if nc.seq_beat {
                            let mut lane = nc.beat_next as usize;
                            while lane < 16 && !nc.bank_map[lane].present {
                                lane += 1;
                            }
                            if lane < 16 {
                                let off = lane.wrapping_add(
                                    16usize.wrapping_mul(nc.bank_map[lane].bankaddr as usize),
                                );
                                req_paddr =
                                    pure::line_addr_of(nc.phys_addr).wrapping_add(off as u64);
                                req_size = 1;
                                ncs[ns].beat_next = lane as u8;
                            }
                        } else {
                            let info = pure::nc_beat_info(&nc.bank_map);
                            let lo = ((info >> 8) & 0xFF) as usize;
                            let hi = ((info >> 16) & 0xFF) as usize;
                            req_paddr =
                                pure::line_addr_of(nc.phys_addr).wrapping_add(lo as u64);
                            req_size = hi.wrapping_sub(lo).wrapping_add(1) as u8;
                        }
                    }
                    self.pl2_mem_req.call(PL2MemReq {
                        paddr: req_paddr,
                        size: req_size,
                        is_write: !nc.is_load,
                        data: if nc.is_load {
                            CACHE_LINE_ZERO
                        } else {
                            pure::scalar_to_line(nc.data, nc.size as usize)
                        },
                        id: mid,
                        memory_type: nc.memory_type,
                        // §6.3 exclusive form: only the NC slot's
                        // LR/SC flag reaches the system monitor.
                        excl: nc.excl,
                    });
                    ncs[ns].issued = true;
                    ncs[ns].mem_id = mid;
                }
            }
        }

        // =================================================================
        // PHASE 4: REFILL-PUSH SEND (§3.6)
        // =================================================================
        let mut best_push: Option<usize> = None;
        let mut best_enq = 0u64;
        let mut pk = 0;
        while pk < PUSH_DEPTH {
            if push_q[pk].valid && (best_push.is_none() || push_q[pk].enq_cycle < best_enq) {
                best_push = Some(pk);
                best_enq = push_q[pk].enq_cycle;
            }
            pk += 1;
        }
        if let Some(bp) = best_push {
            if self.pl2_refill_push.rdy() {
                let pe = push_q[bp];
                self.pl2_refill_push.call(PL2RefillPush {
                    line_addr: pe.line_addr,
                    line_data: pe.line_data,
                });
                push_q[bp] = PUSH_ENTRY_EMPTY;
                // Release MSHR push gates for this line.
                let mut mk = 0;
                while mk < NUM_MSHRS {
                    if mshrs[mk].valid
                        && mshrs[mk].line_addr == pe.line_addr
                        && mshrs[mk].push_needed
                        && mshrs[mk].push_enq_cycle <= cyc
                    {
                        mshrs[mk].push_done = true;
                    }
                    mk += 1;
                }
            }
        }

        // =================================================================
        // PHASE 5: RESPONSE EMISSION (§3.4 / §4.2) & MSHR RETIREMENT
        // =================================================================
        let mut load_budget = N_RD;
        let mut store_budget = 1usize;
        let mut ack_budget = 1usize;

        // 5a. Response tokens (hits + maintenance).
        let mut tk = 0;
        while tk < RESP_SLOTS {
            let t = toks[tk];
            if t.valid && cyc >= t.ready_cycle && (t.gate_wb.is_none() || t.gate_ok) {
                if t.kind == TOK_ACK {
                    if ack_budget > 0 && self.cache_ctrl_ack.rdy() {
                        self.cache_ctrl_ack.call(CacheCtrlAck { tag: t.data as u16 });
                        ack_budget = ack_budget.wrapping_sub(1);
                        toks[tk] = RESP_TOKEN_EMPTY;
                    }
                } else if t.kind == TOK_LOAD {
                    if load_budget > 0 && self.l1d_pl2_load_resp.rdy() {
                        self.l1d_pl2_load_resp.call(L1DPL2LoadResp {
                            idx: t.idx,
                            is_frag1: t.is_frag1,
                            data: t.data,
                            fault: t.fault,
                            cflow_hint: t.cflow_hint,
                            phys_addr: t.phys_addr,
                            size: t.size,
                            beat_data: t.beat_data,
                            bank_map: t.bank_map,
                            use_bank_map: t.use_bank_map,
                            exok: t.exok,
                        });
                        load_budget = load_budget.wrapping_sub(1);
                        toks[tk] = RESP_TOKEN_EMPTY;
                    }
                } else if store_budget > 0 && self.l1d_pl2_store_resp.rdy() {
                    self.l1d_pl2_store_resp.call(L1DPL2StoreResp {
                        idx: t.idx,
                        is_frag1: t.is_frag1,
                        fault: t.fault,
                        // Token stores are cacheable/maintenance:
                        // no monitor operation, verdict clear.
                        exok: t.exok,
                    });
                    store_budget = store_budget.wrapping_sub(1);
                    toks[tk] = RESP_TOKEN_EMPTY;
                }
            }
            tk += 1;
        }

        // 5b. NC/IO single responses (I4).
        let mut nk2 = 0;
        while nk2 < NUM_NC {
            let nc = ncs[nk2];
            if nc.valid && nc.done {
                let fault = if nc.resp_error { 1u16 } else { 0u16 };
                if nc.is_load {
                    if load_budget > 0 && self.l1d_pl2_load_resp.rdy() {
                        self.l1d_pl2_load_resp.call(L1DPL2LoadResp {
                            idx: nc.idx,
                            is_frag1: nc.is_frag1,
                            data: nc.resp_data,
                            fault,
                            cflow_hint: nc.cflow_hint,
                            phys_addr: nc.phys_addr,
                            size: nc.size,
                            beat_data: nc.resp_beat_data,
                            bank_map: nc.bank_map,
                            use_bank_map: nc.use_bank_map,
                            exok: nc.resp_exok && fault == 0,
                        });
                        load_budget = load_budget.wrapping_sub(1);
                        ncs[nk2] = NC_SLOT_EMPTY;
                    }
                } else if store_budget > 0 && self.l1d_pl2_store_resp.rdy() {
                    self.l1d_pl2_store_resp.call(L1DPL2StoreResp {
                        idx: nc.idx,
                        is_frag1: nc.is_frag1,
                        fault,
                        exok: nc.resp_exok && fault == 0,
                    });
                    store_budget = store_budget.wrapping_sub(1);
                    ncs[nk2] = NC_SLOT_EMPTY;
                }
            }
            nk2 += 1;
        }

        // 5c. MSHR load waiter responses + retirement.
        let mut mk3 = 0;
        while mk3 < NUM_MSHRS {
            if mshrs[mk3].valid && mshrs[mk3].state >= ST_FILL_DONE {
                let mut wi = 0;
                while wi < mshrs[mk3].num_waiters && wi < MAX_W {
                    let wt = mshrs[mk3].waiters[wi];
                    if wt.resp_needed && !wt.resp_issued {
                        // Ordered zero-mask store: complete only once the
                        // merged line is installed (ST_PUSH_PENDING), or
                        // with the fill fault (also ST_PUSH_PENDING).
                        if mshrs[mk3].state == ST_PUSH_PENDING
                            && store_budget > 0
                            && self.l1d_pl2_store_resp.rdy()
                        {
                            self.l1d_pl2_store_resp.call(L1DPL2StoreResp {
                                idx: wt.idx,
                                is_frag1: wt.is_frag1,
                                fault: mshrs[mk3].fault,
                                exok: false,
                            });
                            store_budget = store_budget.wrapping_sub(1);
                            mshrs[mk3].waiters[wi].resp_issued = true;
                        }
                    } else if wt.drain_mask == 0 && !wt.resp_issued {
                        let floor1 = wt.accept_cycle.wrapping_add(l2_lat_u64);
                        let floor2 = mshrs[mk3].fill_done_cycle.wrapping_add(1);
                        let ready = if floor1 > floor2 { floor1 } else { floor2 };
                        if cyc >= ready && load_budget > 0 && self.l1d_pl2_load_resp.rdy() {
                            let val = if mshrs[mk3].fault != 0 {
                                0
                            } else {
                                pure::extract_bytes(
                                    &mshrs[mk3].fill_data,
                                    pure::byte_offset(wt.phys_addr),
                                    wt.size as usize,
                                )
                            };
                            let beat_data = if mshrs[mk3].fault != 0 || !wt.use_bank_map {
                                DCACHE_BEAT_ZERO
                            } else {
                                pure::extract_beat_bytes(&mshrs[mk3].fill_data, &wt.bank_map)
                            };
                            self.l1d_pl2_load_resp.call(L1DPL2LoadResp {
                                idx: wt.idx,
                                is_frag1: wt.is_frag1,
                                data: val,
                                fault: mshrs[mk3].fault,
                                cflow_hint: wt.cflow_hint,
                                phys_addr: wt.phys_addr,
                                size: wt.size,
                                beat_data,
                                bank_map: wt.bank_map,
                                use_bank_map: wt.use_bank_map,
                                // Cacheable fill: no monitor
                                // operation (§6.3 is NC-only).
                                exok: false,
                            });
                            load_budget = load_budget.wrapping_sub(1);
                            mshrs[mk3].waiters[wi].resp_issued = true;
                        }
                    }
                    wi += 1;
                }

                // Retire if all waiters done & push gate satisfied.
                let mut all_done = true;
                let mut rwi = 0;
                while rwi < mshrs[mk3].num_waiters && rwi < MAX_W {
                    if mshrs[mk3].waiters[rwi].drain_mask != 0 {
                        if mshrs[mk3].state < ST_PUSH_PENDING {
                            all_done = false;
                            break;
                        }
                        if mshrs[mk3].waiters[rwi].resp_needed
                            && !mshrs[mk3].waiters[rwi].resp_issued
                        {
                            all_done = false;
                            break;
                        }
                    } else if !mshrs[mk3].waiters[rwi].resp_issued {
                        all_done = false;
                        break;
                    }
                    rwi += 1;
                }
                let push_ok = !mshrs[mk3].push_needed || mshrs[mk3].push_done;
                if all_done && push_ok {
                    mshrs[mk3] = pure::mshr_entry_empty::<MAX_W>();
                }
            }
            mk3 += 1;
        }

        self.next_step.set(PL2StepDelta {
            arr_install,
            arr_merge,
            touch_count,
            touches,
            dirty_clear_count,
            dirty_clears,
            valid_clear_count,
            valid_clears,
            next_mshr: mshrs,
            next_wb: wbs,
            next_nc: ncs,
            next_push: push_q,
            next_tok: toks,
            next_mem_id_alloc: next_mem_id,
            next_rr_ptr,
            set_wb_err,
            set_drain_err,
            next_held_loads: work_loads,
            next_held_store: work_store,
            next_held_ctrl: work_ctrl,
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        let a_lvls = self.assoc_levels;
        if let Some(d) = self.next_step.try_consume() {
            // 1. Array install first, then intake merges, PLRU touches, dirty/valid clears.
            if let Some(inst) = d.arr_install {
                self.state_valid[inst.index][inst.way] = true;
                self.state_tag[inst.index][inst.way] = inst.tag;
                self.state_data[inst.index][inst.way] = inst.data;
                self.state_dirty[inst.index][inst.way] = inst.dirty;
                self.state_repl_bits[inst.index] =
                    pure::plru_touch_bits(self.state_repl_bits[inst.index], inst.way, a_lvls);
            }
            if let Some(mg) = d.arr_merge {
                self.state_data[mg.index][mg.way] =
                    pure::merge_masked(&self.state_data[mg.index][mg.way], mg.mask, &mg.data);
                self.state_dirty[mg.index][mg.way] = true;
            }
            let mut ti = 0;
            while ti < d.touch_count {
                let sw = d.touches[ti];
                self.state_repl_bits[sw.index] =
                    pure::plru_touch_bits(self.state_repl_bits[sw.index], sw.way, a_lvls);
                ti += 1;
            }
            let mut di = 0;
            while di < d.dirty_clear_count {
                let sw = d.dirty_clears[di];
                self.state_dirty[sw.index][sw.way] = false;
                di += 1;
            }
            let mut vi = 0;
            while vi < d.valid_clear_count {
                let sw = d.valid_clears[vi];
                self.state_valid[sw.index][sw.way] = false;
                vi += 1;
            }

            // 2. Control tables & cursors.
            self.state_mshr = d.next_mshr;
            self.state_wb_buf = d.next_wb;
            self.state_nc_slot = d.next_nc;
            self.state_push_q = d.next_push;
            self.state_resp_tok = d.next_tok;
            self.state_mem_id_alloc = d.next_mem_id_alloc;
            self.state_rr_ptr = d.next_rr_ptr;
            if d.set_wb_err {
                probe!(self.state_wb_err_sticky = true);
            }
            if d.set_drain_err {
                probe!(self.state_drain_err_sticky = true);
            }
            self.state_held_loads = d.next_held_loads;
            self.state_held_store = d.next_held_store;
            self.state_held_ctrl = d.next_held_ctrl;
        }
        self.state_cycle = self.state_cycle.wrapping_add(1);
    }
}
