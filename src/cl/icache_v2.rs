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

use crate::cl::params::{CACHE_BLK_SIZE, FT_SIZE};
use crate::cl::pl2_cache::IcPrefetchPush;
use crate::cl::types::{
    FetchToICacheReq, ICacheFlushAck, ICacheFlushReq, ICacheMemReq, ICacheMemResp,
    ICacheToFetchResp, ITLBReq, ITLBResp, MMUFence, FETCH_TO_ICACHE_REQ_EMPTY,
    FLUSH_INVALIDATE_ALL, FLUSH_INVALIDATE_BY_RANGE, FLUSH_INVALIDATE_BY_VA,
    ICACHE_FAULT_INSTR_ACCESS, ICACHE_FAULT_NONE, ICACHE_FLUSH_REQ_EMPTY,
    ICACHE_TO_FETCH_RESP_EMPTY, ITLB_FAULT_NONE, ITLB_PERM_X,
};
use ratchet::{cl_component, cl_impl, Bits, Caller, ClTrace, Pending};

pub const FLUSH_TXN_ID: u16 = 0xFFFF;

/// FE-1 two-lane ordered Fetch request bundle. Lane 0 is the older FT.
/// `count` is 1 or 2. Acceptance is a prefix count returned to Fetch:
/// partial acceptance accepts the older lane only, never the younger
/// alone. Slice 1 accepts at most one lane; lane 2, banked arrays, and
/// dual resolution/response are slice 2.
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
pub const MAX_RESP_PUSH: usize = MAX_WAITERS_CAP + 1;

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
};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct ICacheStepDelta {
    twb_push: Option<TWBEntry>,
    twb_translated: Option<(u16, u64)>,
    twb_remove: Option<u16>,
    twb_void: Option<u16>,
    twb_retranslate: Option<u16>,
    skid_set: Option<ITLBResp>,
    skid_clear: bool,
    next_seq: u64,
    mshr_alloc: Option<MSHRAllocOp>,
    mshr_coalesce: Option<MSHRCoalesceOp>,
    mshr_free_id: Option<usize>,
    mshr_fill: Option<MSHRFillOp>,
    mshr_issue_id: Option<usize>,
    repl_update: Option<(usize, usize)>,
    resp_push: [ICacheToFetchResp; MAX_RESP_PUSH],
    resp_push_count: usize,
    resp_forwarded: usize,
    resp_pop: bool,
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
    pf_install: Option<(usize, u64, Bits<512>)>,
    pf_dropped: bool,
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
> {
    // VIPT tag/data arrays + tree-PLRU bits.
    #[state(default = [[0; ASSOC]; NUM_SETS])]
    pub state_tag_ptag: [[u64; ASSOC]; NUM_SETS],
    #[state(default = [[false; ASSOC]; NUM_SETS])]
    pub state_tag_valid: [[bool; ASSOC]; NUM_SETS],
    #[state(default = [[Bits::<512>::ZERO; ASSOC]; NUM_SETS])]
    pub state_data: [[Bits<512>; ASSOC]; NUM_SETS],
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
    #[state(default = None)]
    state_skid: Option<ITLBResp>,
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

    // Layer 1 intake slots (`vis = bypass` so up_step consumes same cycle).
    #[pending(vis = bypass)]
    pending_fetch_req: Pending<FetchToICacheReq>,
    #[pending(vis = bypass)]
    pending_mem_resp: Pending<ICacheMemResp>,
    #[pending(vis = bypass)]
    pending_itlb_resp: Pending<ITLBResp>,
    #[pending(vis = bypass)]
    pending_flush_req: Pending<ICacheFlushReq>,
    #[pending(vis = bypass)]
    pending_pf_push: Pending<IcPrefetchPush>,

    // Next-state staging.
    #[pending]
    next_step: Pending<ICacheStepDelta>,

    // External caller outputs.
    #[caller]
    pub icache_to_fetch: Caller<ICacheToFetchResp, ()>,
    #[caller]
    pub itlb_req: Caller<ITLBReq, ()>,
    #[caller]
    pub mem_req: Caller<ICacheMemReq, ()>,
    #[caller]
    pub flush_ack: Caller<ICacheFlushAck, ()>,
    #[caller]
    pub mmu_fence: Caller<MMUFence, ()>,
}

impl<
        const NUM_SETS: usize,
        const ASSOC: usize,
        const LINE_BYTES: usize,
        const NUM_MSHRS: usize,
        const MAX_WAITERS: usize,
        const TWB_SIZE: usize,
        const RESP_DEPTH: usize,
    > ICacheV2CL<NUM_SETS, ASSOC, LINE_BYTES, NUM_MSHRS, MAX_WAITERS, TWB_SIZE, RESP_DEPTH>
{
    pub fn construct() -> Self {
        assert!(
            NUM_SETS >= 1 && NUM_SETS.is_power_of_two(),
            "ICacheV2CL: NUM_SETS ({NUM_SETS}) must be a power of two"
        );
        assert!(
            ASSOC >= 1 && ASSOC.is_power_of_two(),
            "ICacheV2CL: ASSOC ({ASSOC}) must be a power of two"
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
        assert!(MAX_WAITERS >= 1 && MAX_WAITERS <= MAX_WAITERS_CAP);
        assert!(TWB_SIZE >= 1);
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
    > ICacheV2CL<NUM_SETS, ASSOC, LINE_BYTES, NUM_MSHRS, MAX_WAITERS, TWB_SIZE, RESP_DEPTH>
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

    #[callee]
    pub fn twb_free_query(&self) -> usize {
        self.twb_free_count()
    }

    /// Two-lane request intake. Returns the accepted prefix count.
    /// Slice 1 accepts at most one lane (the older); a refused younger
    /// lane stays with Fetch (cursor or pending slot), unduplicated.
    #[callee(rdy = !self.pending_fetch_req.valid()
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
        let req = lanes.reqs[0];
        if !req.valid || req.txn_id == FLUSH_TXN_ID {
            return 0;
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
            req.vaddr,
            req.size
        );
        self.pending_fetch_req.set(req);
        // Slice 1 acceptance cap: one lane per cycle.
        1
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

    /// Unified single-cycle step: `up_process -> up_issue -> up_forward`.
    #[once]
    pub fn up_step(&mut self) {
        let block_offset_bits = pure::log2_pow2(LINE_BYTES);
        let index_bits = pure::log2_pow2(NUM_SETS);

        let mut twb_push: Option<TWBEntry> = None;
        let mut twb_translated: Option<(u16, u64)> = None;
        let mut twb_remove: Option<u16> = None;
        let mut twb_void: Option<u16> = None;
        let mut twb_retranslate: Option<u16> = None;
        let mut skid_set: Option<ITLBResp> = None;
        let mut skid_clear = false;
        let mut next_seq = self.state_next_seq;
        let mut mshr_alloc: Option<MSHRAllocOp> = None;
        let mut mshr_coalesce: Option<MSHRCoalesceOp> = None;
        let mut mshr_free_id: Option<usize> = None;
        let mut mshr_fill: Option<MSHRFillOp> = None;
        let mut repl_update: Option<(usize, usize)> = None;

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
        let mut pf_install: Option<(usize, u64, Bits<512>)> = None;
        let mut pf_dropped = false;

        // ------------------------------------------------------------
        // (a) Memory response: cache fill / error (Spec §3.6)
        // ------------------------------------------------------------
        if let Some(resp) = self.pending_mem_resp.try_consume() {
            if resp.valid && resp.mshr_id < NUM_MSHRS {
                let m = self.state_mshr[resp.mshr_id];
                if m.valid {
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
                            };
                        }
                        resp_push_count = resp_push_count.wrapping_add(1);
                        w += 1;
                    }
                    if !resp.error && !stale {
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
            if push.epoch == self.state_flush_epoch && self.state_flush_stage == FLUSH_IDLE {
                let index = pure::extract_index(push.line_addr, block_offset_bits, NUM_SETS);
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
                pf_install = Some((index, ptag, data));
            } else {
                pf_dropped = true;
            }
        }

        // ------------------------------------------------------------
        // (b) Fetch accept: issue translation & park in TWB (Spec §3.1/§3.4)
        // ------------------------------------------------------------
        let mut just_accepted: Option<TWBEntry> = None;
        if self.pending_fetch_req.valid()
            && self.state_flush_stage == FLUSH_IDLE
            && self.twb_free_count() > 0
            && self.itlb_req.rdy()
        {
            if let Some(req) = self.pending_fetch_req.try_consume() {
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
                    awaiting: true,
                    ctx: req,
                };
                next_seq = next_seq.wrapping_add(1);
                twb_push = Some(entry);
                just_accepted = Some(entry);
                self.itlb_req.call(pure::make_itlb_req_fetch(req));
            }
        }

        // (b2) F15 retranslation: epoch-voided parked entry, flush idle,
        // void response already consumed (not awaiting), port free.
        if just_accepted.is_none() && self.state_flush_stage == FLUSH_IDLE && self.itlb_req.rdy() {
            let mut i = 0;
            while i < TWB_SIZE {
                let e = self.state_twb[i];
                if e.valid && !e.awaiting && e.epoch != self.state_flush_epoch {
                    self.itlb_req.call(pure::make_itlb_req_fetch(e.ctx));
                    twb_retranslate = Some(e.txn_id);
                    break;
                }
                i += 1;
            }
        }

        // ------------------------------------------------------------
        // (c) Translation response & (d) Parked retry (at most 1 lookup/cycle)
        // ------------------------------------------------------------
        let resolved = false;
        let mut to_lookup: Option<(TWBEntry, u64)> = None;

        // F17 priority: skid first (never waits behind a second parked
        // resolution), then oldest parked translated entry, then the new
        // translation response (skidded behind a parked resolution).
        let mut parked: Option<TWBEntry> = None;
        {
            let mut i = 0;
            while i < TWB_SIZE {
                let e = self.state_twb[i];
                if e.valid && e.translated && e.epoch == self.state_flush_epoch {
                    let take = match parked {
                        None => true,
                        Some(q) => e.seq < q.seq,
                    };
                    if take {
                        parked = Some(e);
                    }
                }
                i += 1;
            }
        }
        let mut new_resp: Option<ITLBResp> = None;
        if let Some(t) = self.pending_itlb_resp.try_consume() {
            if t.valid {
                new_resp = Some(t);
            }
        }
        // Flush-identity response is flush work, not a fetch resolution.
        let mut fetch_resp: Option<ITLBResp> = None;
        if let Some(t) = new_resp {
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
                fetch_resp = Some(t);
            }
        }
        let mut chosen_resp: Option<ITLBResp> = None;
        if self.state_skid.is_some() {
            chosen_resp = self.state_skid;
            skid_clear = true;
            if let Some(t) = fetch_resp {
                skid_set = Some(t);
            }
        } else if parked.is_some() && !resolved {
            let e = parked.unwrap();
            to_lookup = Some((e, e.paddr));
            if let Some(t) = fetch_resp {
                skid_set = Some(t);
            }
        } else {
            chosen_resp = fetch_resp;
        }
        if let Some(t) = chosen_resp {
            let mut found = self.twb_find(t.txn_id);
            if found.is_none() {
                if let Some(ja) = just_accepted {
                    if ja.txn_id == t.txn_id {
                        found = Some(ja);
                    }
                }
            }
            assert!(
                found.is_some(),
                "ICacheV2CL: protocol violation, translation response for unknown txn_id {}",
                t.txn_id
            );
            let entry = found.unwrap();
            if entry.epoch != self.state_flush_epoch {
                // F15: pre-epoch translation is void on arrival.
                twb_void = Some(entry.txn_id);
            } else if t.fault != ITLB_FAULT_NONE {
                resp_push[resp_push_count] = ICacheToFetchResp {
                    valid: true,
                    data: Bits::<512>::ZERO,
                    txn_id: entry.txn_id,
                    fault: t.fault,
                    fault_addr: t.fault_addr,
                    fault_addr2: t.fault_addr2,
                    fault_inst: t.fault_inst,
                };
                resp_push_count = resp_push_count.wrapping_add(1);
                twb_remove = Some(entry.txn_id);
            } else if (t.perm & ITLB_PERM_X) == 0 {
                resp_push[resp_push_count] = ICacheToFetchResp {
                    valid: true,
                    data: Bits::<512>::ZERO,
                    txn_id: entry.txn_id,
                    fault: ICACHE_FAULT_INSTR_ACCESS,
                    fault_addr: entry.vaddr,
                    fault_addr2: 0,
                    fault_inst: 0,
                };
                resp_push_count = resp_push_count.wrapping_add(1);
                twb_remove = Some(entry.txn_id);
            } else {
                to_lookup = Some((entry, t.paddr));
            }
        }

        // Fresh set read + physical tag compare for `to_lookup` (Q4).
        if let Some((entry, t_paddr)) = to_lookup {
            twb_translated = Some((entry.txn_id, t_paddr));
            let index = pure::extract_index(entry.vaddr, block_offset_bits, NUM_SETS);
            let ptag = pure::extract_ptag(t_paddr, block_offset_bits, index_bits);
            let mut hit_way: Option<usize> = None;
            let mut way = 0;
            while way < ASSOC {
                if self.state_tag_valid[index][way] && self.state_tag_ptag[index][way] == ptag {
                    hit_way = Some(way);
                    break;
                }
                way += 1;
            }
            if let Some(hw) = hit_way {
                let win = pure::extract_window(
                    self.state_data[index][hw],
                    entry.vaddr,
                    entry.size,
                    LINE_BYTES,
                );
                resp_push[resp_push_count] = ICacheToFetchResp {
                    valid: true,
                    data: win,
                    txn_id: entry.txn_id,
                    fault: ICACHE_FAULT_NONE,
                    fault_addr: 0,
                    fault_addr2: 0,
                    fault_inst: 0,
                };
                resp_push_count = resp_push_count.wrapping_add(1);
                repl_update = Some((index, hw));
                twb_remove = Some(entry.txn_id);
            } else {
                // Miss: try coalesce on (line_base_paddr, size), skipping any MSHR freed this cycle.
                let line = pure::line_base_paddr(t_paddr, LINE_BYTES);
                let mut matched_mshr: Option<usize> = None;
                let mut mi = 0;
                while mi < NUM_MSHRS {
                    if mshr_free_id != Some(mi) {
                        let m = self.state_mshr[mi];
                        if m.valid
                            && m.epoch == self.state_flush_epoch
                            && pure::line_base_paddr(m.paddr, LINE_BYTES) == line
                            && m.size == entry.size
                        {
                            matched_mshr = Some(mi);
                            break;
                        }
                    }
                    mi += 1;
                }
                if let Some(mid) = matched_mshr {
                    if self.state_mshr[mid].num_waiters < MAX_WAITERS {
                        mshr_coalesce = Some(MSHRCoalesceOp {
                            mshr_id: mid,
                            txn_id: entry.txn_id,
                            vaddr: entry.vaddr,
                        });
                        twb_remove = Some(entry.txn_id);
                    } else {
                        stall_coalesce_full = true;
                    }
                } else if self.state_mshr_free_count > 0 {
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
                    twb_remove = Some(entry.txn_id);
                }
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
        let mut resp_pop = false;
        let mut resp_forwarded = 0usize;
        if self.state_resp_count > 0 {
            if self.icache_to_fetch.rdy() {
                self.icache_to_fetch
                    .call(self.state_resp_q[self.state_resp_head]);
                resp_pop = true;
            }
        } else {
            if resp_push_count > 0 && self.icache_to_fetch.rdy() {
                self.icache_to_fetch.call(resp_push[0]);
                resp_forwarded = 1;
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
            resp_pop,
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
            // 1. TWB: push, then translated flag, then remove.
            if let Some(e) = d.twb_push {
                let mut i = 0;
                while i < TWB_SIZE {
                    if !self.state_twb[i].valid {
                        self.state_twb[i] = e;
                        break;
                    }
                    i += 1;
                }
            }
            if let Some((t_txn, t_paddr)) = d.twb_translated {
                let mut i = 0;
                while i < TWB_SIZE {
                    if self.state_twb[i].valid && self.state_twb[i].txn_id == t_txn {
                        self.state_twb[i].translated = true;
                        self.state_twb[i].awaiting = false;
                        self.state_twb[i].paddr = t_paddr;
                    }
                    i += 1;
                }
            }
            if let Some(void_txn) = d.twb_void {
                let mut i = 0;
                while i < TWB_SIZE {
                    if self.state_twb[i].valid && self.state_twb[i].txn_id == void_txn {
                        self.state_twb[i].translated = false;
                        self.state_twb[i].awaiting = false;
                        self.state_twb[i].paddr = 0;
                    }
                    i += 1;
                }
            }
            if let Some(rt_txn) = d.twb_retranslate {
                let mut i = 0;
                while i < TWB_SIZE {
                    if self.state_twb[i].valid && self.state_twb[i].txn_id == rt_txn {
                        self.state_twb[i].translated = false;
                        self.state_twb[i].awaiting = true;
                        self.state_twb[i].epoch = self.state_flush_epoch;
                    }
                    i += 1;
                }
            }
            if d.skid_clear {
                self.state_skid = None;
            }
            if let Some(sk) = d.skid_set {
                assert!(
                    self.state_skid.is_none(),
                    "ICacheV2CL: resolution skid overflow"
                );
                self.state_skid = Some(sk);
            }
            self.state_next_seq = d.next_seq;
            if let Some(rm_txn) = d.twb_remove {
                let mut i = 0;
                while i < TWB_SIZE {
                    if self.state_twb[i].valid && self.state_twb[i].txn_id == rm_txn {
                        self.state_twb[i] = TWB_ENTRY_EMPTY;
                    }
                    i += 1;
                }
            }

            // 2. PLRU touch on hit.
            if let Some((idx, way)) = d.repl_update {
                self.state_repl_bits[idx] =
                    pure::plru_update(self.state_repl_bits[idx], way, assoc_levels);
            }

            // 3. Cache fill (Spec §3.6).
            if let Some(fill) = d.mshr_fill {
                let m = self.state_mshr[fill.mshr_id];
                let victim = m.victim;
                let mut resident = false;
                let mut w = 0;
                while w < ASSOC {
                    if self.state_tag_valid[m.index][w] && self.state_tag_ptag[m.index][w] == m.ptag
                    {
                        resident = true;
                    }
                    w += 1;
                }
                if !resident {
                    self.state_tag_ptag[m.index][victim] = m.ptag;
                    self.state_tag_valid[m.index][victim] = true;
                    self.state_data[m.index][victim] = fill.data;
                    self.state_repl_bits[m.index] =
                        pure::plru_update(self.state_repl_bits[m.index], victim, assoc_levels);
                }
            }

            // 3b. Prefetch install: refresh a resident copy, else
            // take the PLRU victim. A demand fill this cycle has
            // already applied, so the push never undoes it; a
            // same-line push refreshes with the fresher bytes.
            if d.pf_dropped {
                self.state_pf_dropped = self.state_pf_dropped.wrapping_add(1);
            }
            if let Some((index, ptag, data)) = d.pf_install {
                let mut way_hit: Option<usize> = None;
                let mut w = 0;
                while w < ASSOC {
                    if self.state_tag_valid[index][w] && self.state_tag_ptag[index][w] == ptag {
                        way_hit = Some(w);
                    }
                    w += 1;
                }
                let way = match way_hit {
                    Some(w) => w,
                    None => pure::plru_replace(self.state_repl_bits[index], ASSOC, assoc_levels),
                };
                self.state_tag_ptag[index][way] = ptag;
                self.state_tag_valid[index][way] = true;
                self.state_data[index][way] = data;
                self.state_repl_bits[index] =
                    pure::plru_update(self.state_repl_bits[index], way, assoc_levels);
                self.state_pf_installed = self.state_pf_installed.wrapping_add(1);
            }

            // 4. MSHR coalesce.
            if let Some(co) = d.mshr_coalesce {
                let nw = self.state_mshr[co.mshr_id].num_waiters;
                if nw < MAX_WAITERS {
                    self.state_mshr[co.mshr_id].waiters[nw] = WaiterEntry {
                        txn_id: co.txn_id,
                        vaddr: co.vaddr,
                    };
                    self.state_mshr[co.mshr_id].num_waiters = nw.wrapping_add(1);
                }
            }

            // 5. MSHR allocate.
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

            // 8. Response ring: pop, then unforwarded pushes.
            if d.resp_pop && self.state_resp_count > 0 {
                self.state_resp_q[self.state_resp_head] = ICACHE_TO_FETCH_RESP_EMPTY;
                self.state_resp_head = self.state_resp_head.wrapping_add(1) % RESP_DEPTH;
                self.state_resp_count = self.state_resp_count.wrapping_sub(1);
            }
            let mut ri = d.resp_forwarded;
            while ri < d.resp_push_count {
                let tail = self.state_resp_head.wrapping_add(self.state_resp_count) % RESP_DEPTH;
                self.state_resp_q[tail] = d.resp_push[ri];
                self.state_resp_count = self.state_resp_count.wrapping_add(1);
                ri += 1;
            }
            assert!(self.state_resp_count <= RESP_DEPTH);

            // 9. Flush application.
            if d.flush_apply_all {
                let mut st = 0;
                while st < NUM_SETS {
                    let mut w = 0;
                    while w < ASSOC {
                        self.state_tag_valid[st][w] = false;
                        w += 1;
                    }
                    st += 1;
                }
            }
            if let Some(inv) = d.flush_inv {
                if inv.is_range {
                    let line_mask = (LINE_BYTES as u64) - 1;
                    let mut va = inv.va_lo & !line_mask;
                    while va < inv.va_hi {
                        let st = pure::extract_index(va, pure::log2_pow2(LINE_BYTES), NUM_SETS);
                        let pa = inv.pa_page | (va & (PAGE_SIZE - 1));
                        let ptag = pure::extract_ptag(
                            pa,
                            pure::log2_pow2(LINE_BYTES),
                            pure::log2_pow2(NUM_SETS),
                        );
                        let mut w = 0;
                        while w < ASSOC {
                            if self.state_tag_valid[st][w] && self.state_tag_ptag[st][w] == ptag {
                                self.state_tag_valid[st][w] = false;
                            }
                            w += 1;
                        }
                        va = va.wrapping_add(LINE_BYTES as u64);
                    }
                } else {
                    let mut w = 0;
                    while w < ASSOC {
                        if self.state_tag_valid[inv.index][w]
                            && self.state_tag_ptag[inv.index][w] == inv.ptag
                        {
                            self.state_tag_valid[inv.index][w] = false;
                        }
                        w += 1;
                    }
                }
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
        }
    }
}
