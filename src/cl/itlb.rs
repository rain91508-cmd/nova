//! ITLBCL: standalone instruction TLB form (MMU spec sections
//! 3.7 and 4.15), with a serialized Sv39 page-table walker.
//!
//! - Set-associative array: `ITLBEntries` entries in sets of
//!   `ITLBWays` ways. One lookup probes one set. A large-page
//!   fill writes one copy in each set and evicts each overlapping
//!   same-scope entry first, so one lookup matches at most one
//!   entry and no stale duplicate wins.
//! - Regime and privilege checks precede each hit: a bare root
//!   and a machine-mode fetch identity-translate with full
//!   permission and fill nothing; a cached entry never answers a
//!   wrong-privilege request. The entry stores the user bit, the
//!   page size, and allow bits pre-decoded at fill.
//! - The memory port has a request handshake and a response
//!   handshake. A read stalls until the memory accepts it. A
//!   response is accepted only while the walker waits for it,
//!   and a read fault answers with the fetch access-fault code.
//! - A hit answers behind a pending walk. A duplicate miss
//!   queues and then hits the filled entry, so one walk fills
//!   once for each page or block. Responses hold under
//!   backpressure and no response drops.
//! - Victim choice is tree pseudo-LRU in the set. No timestamp
//!   array exists.
//!
//! This form is single-stage only (spec section 4.15): the
//! walk is a first-stage walk, and a virtualized presentation
//! (`v` or `force_virt`) is a protocol violation that asserts
//! at presentation. Two-stage translation is owned by the
//! integrated MMU form; the two forms never serve one
//! requester at one time.

// Const generic names are the spec section 2 parameter
// names, not upper-case globals. The allowance is scoped
// to this module; the macro-generated impls carry no
// per-item allowance of their own.
#![allow(non_upper_case_globals)]
use crate::cl::types::{
    ITLBReq, ITLBResp, ITLB_FAULT_NONE, ITLB_REQ_EMPTY, ITLB_RESP_EMPTY,
};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Pending};

pub const PTE_V: u64 = 0x001;
pub const PTE_R: u64 = 0x002;
pub const PTE_W: u64 = 0x004;
pub const PTE_X: u64 = 0x008;
pub const PTE_U: u64 = 0x010;
pub const PTE_G: u64 = 0x020;
pub const PTE_A: u64 = 0x040;
pub const PTE_D: u64 = 0x080;
pub const PTE_N: u64 = 0x8000_0000_0000_0000;
pub const PTE_PBMT: u64 = 0x6000_0000_0000_0000;
/// Reserved field bits 60:54, the full field the composed
/// form checks (MMU spec section 4.8).
pub const PTE_RSVD: u64 = 0x1FC0_0000_0000_0000;

pub const WALK_TABLE: u8 = 0;
pub const WALK_LEAF: u8 = 1;
pub const WALK_FAULT: u8 = 2;

/// Fetch access-fault code for a page-table read fault
/// (MMU spec section 4.11).
pub const ITLB_FAULT_INSTR_ACCESS_FAULT: u16 = 1;
/// Fetch page-fault code (MMU spec section 4.11).
pub const ITLB_FAULT_INSTR_PAGE_FAULT: u16 = 12;

/// Memory read request on the standalone form port
/// (MMU spec section 3.7). The caller ready level is
/// `itlb_mem_req_ready`; presentation is `itlb_mem_req_valid`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ItlbMemReq {
    pub paddr: u64,
}

/// Memory read response on the standalone form port
/// (MMU spec section 3.7). The callee ready level is
/// `itlb_mem_resp_ready`; presentation is
/// `itlb_mem_resp_valid`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ItlbMemResp {
    pub data: u64,
    pub fault: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ITLBEntry {
    pub valid: bool,
    /// Virtual base address, masked to the page size.
    pub vbase: u64,
    /// Physical base address, masked to the page size.
    pub pbase: u64,
    pub asid: u16,
    pub perm: u8,
    pub global: bool,
    pub user: bool,
    /// Page size as a shift: 12, 21, or 30.
    pub page_shift: u8,
    /// Leaf PBMT value held for the gate re-check on a hit
    /// (spec section 4.8); the response carries no type.
    pub pbmt: u8,
    /// Allow bits pre-decoded at fill, one for each privilege.
    pub allow_user: bool,
    pub allow_supervisor: bool,
}

pub const ITLB_ENTRY_EMPTY: ITLBEntry = ITLBEntry {
    valid: false,
    vbase: 0,
    pbase: 0,
    asid: 0,
    perm: 0,
    global: false,
    user: false,
    page_shift: 12,
    pbmt: 0,
    allow_user: false,
    allow_supervisor: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct WalkState {
    pub active: bool,
    /// A terminal result parks here until the response queue
    /// has room. No completion drops.
    pub done: bool,
    pub result: ITLBResp,
    pub req: ITLBReq,
    pub level: u8,
    pub ptbase: u64,
    /// The walker presents a memory read and waits for the
    /// memory to accept it.
    pub req_pending: bool,
    /// The memory accepted the read; the walker waits for the
    /// response handshake.
    pub resp_pending: bool,
}

pub const WALK_STATE_EMPTY: WalkState = WalkState {
    active: false,
    done: false,
    result: ITLB_RESP_EMPTY,
    req: ITLB_REQ_EMPTY,
    level: 2,
    ptbase: 0,
    req_pending: false,
    resp_pending: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ParsedPte {
    pub kind: u8,
    pub addr: u64,
    pub perm: u8,
    pub global: bool,
    pub user: bool,
    pub pbmt: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct ITLBStepDelta {
    resp_req_valid: bool,
    resp_req: ITLBResp,
    touch_set: usize,
    touch_way: usize,
    touch_valid: bool,
    walkq_push_valid: bool,
    walkq_push: ITLBReq,
    next_walk: WalkState,
    fill_valid: bool,
    fill_entry: ITLBEntry,
    resp_walk_valid: bool,
    resp_walk: ITLBResp,
    walkq_pop: bool,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{
        ParsedPte, ITLBEntry, PTE_A, PTE_D, PTE_G, PTE_N, PTE_PBMT, PTE_R, PTE_RSVD, PTE_U,
        PTE_V, PTE_W, PTE_X, WALK_FAULT, WALK_LEAF, WALK_TABLE,
    };
    use crate::cl::types::{ITLBReq, ITLBResp, ITLB_FAULT_NONE, ITLB_PERM_FULL};

    pub fn ring_next(idx: usize, size: usize) -> usize {
        if idx + 1 == size {
            0
        } else {
            idx + 1
        }
    }

    pub fn target_asid(satp: u64) -> u16 {
        ((satp >> 44) & 0xFFFF) as u16
    }

    pub fn is_canonical_sv39(vaddr: u64) -> bool {
        // Bits 63:39 must equal bit 38 (26 bits: bits 63..38 all 0 or all 1).
        let top = vaddr >> 38;
        let mask = (1u64 << 26) - 1;
        top == 0 || top == mask
    }

    pub fn identity_resp(req: ITLBReq) -> ITLBResp {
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

    pub fn fault_resp(req: ITLBReq, code: u16) -> ITLBResp {
        ITLBResp {
            valid: true,
            txn_id: req.txn_id,
            paddr: 0,
            perm: 0,
            fault: code,
            fault_addr: req.vaddr,
            fault_addr2: 0,
            fault_inst: 0,
        }
    }

    /// Size mask for a page shift: bits below the shift are the
    /// page offset.
    pub fn page_mask(shift: u8) -> u64 {
        !((1u64 << (shift as u32)) - 1)
    }

    /// Entry match on virtual range and identity. Privilege is
    /// checked by the allow bits, before the hit answers.
    pub fn entry_matches(e: ITLBEntry, vaddr: u64, asid: u16) -> bool {
        e.valid
            && (vaddr & page_mask(e.page_shift)) == e.vbase
            && (e.global || e.asid == asid)
    }

    /// Allow-bit select for the request privilege. Fetch in user
    /// privilege needs a user page; fetch in supervisor
    /// privilege needs a supervisor page.
    pub fn entry_allows(e: ITLBEntry, cur_priv: u8) -> bool {
        if cur_priv == 0 {
            e.allow_user
        } else {
            e.allow_supervisor
        }
    }

    /// Hit physical address: base spliced with the offset bits.
    /// The splice width follows the entry size.
    pub fn hit_paddr(e: ITLBEntry, vaddr: u64) -> u64 {
        e.pbase | (vaddr & !page_mask(e.page_shift))
    }

    /// Tree pseudo-LRU victim way in one set. `bits` holds the
    /// tree bits for ways 2, 4, or 8 in the low bits.
    pub fn plru_victim(bits: u8, ways: usize) -> usize {
        let mut node = 0usize;
        let mut depth = 0usize;
        let mut span = ways;
        while span > 1 {
            let bit = (bits >> node) & 1;
            node = node * 2 + 1 + (bit as usize);
            depth += 1;
            span /= 2;
        }
        let _ = depth;
        node + 1 - ways
    }

    /// Tree pseudo-LRU update on an access to `way`: each tree
    /// bit on the path points away from the accessed way.
    pub fn plru_touch(bits: u8, ways: usize, way: usize) -> u8 {
        let mut out = bits;
        let mut node = 0usize;
        let mut span = ways;
        let mut base = 0usize;
        while span > 1 {
            let half = span / 2;
            if way < base + half {
                out |= 1u8 << node;
                node = node * 2 + 1;
            } else {
                out &= !(1u8 << node);
                node = node * 2 + 2;
                base += half;
            }
            span = half;
        }
        out
    }

    /// Parse one Sv39 PTE for an instruction fetch walk (no X-bit
    /// check here; I-cache checks X in the response perm bits).
    pub fn sv39_parse_pte(
        pte: u64,
        level: u8,
        vaddr: u64,
        s_mode: bool,
        menvcfg_pbmt: bool,
    ) -> ParsedPte {
        let ptshift: u32 = (level as u32) * 9;
        let ppn: u64 = (pte >> 10) & 0x0FFF_FFFF_FFFF;
        let fault = ParsedPte {
            kind: WALK_FAULT,
            addr: 0,
            perm: 0,
            global: false,
            user: false,
            pbmt: 0,
        };

        // Svpbmt (MMU spec section 4.8): a leaf PBMT of 1
        // (NC) or 2 (IO) stands on a fetch walk while
        // menvcfg.PBMTE stands, and faults while it is
        // clear; the fetch response carries no memory type,
        // so the value drops on the answer and stands in
        // the entry for the hit re-check. The reserved
        // value 3 faults on any entry, and a nonzero PBMT
        // on a pointer entry faults below.
        if (pte & PTE_RSVD) != 0
            || (pte & PTE_N) != 0
            || (pte & PTE_PBMT) == PTE_PBMT
            || ((pte & PTE_PBMT) != 0 && !menvcfg_pbmt)
        {
            return fault;
        }

        if (pte & (PTE_V | PTE_R | PTE_W | PTE_X)) == PTE_V {
            if (pte & (PTE_D | PTE_A | PTE_U | PTE_N | PTE_PBMT)) != 0 || level == 0 {
                return fault;
            }
            return ParsedPte {
                kind: WALK_TABLE,
                addr: ppn.wrapping_shl(12),
                perm: 0,
                global: false,
                user: false,
                pbmt: 0,
            };
        }

        // Leaf (or invalid). The user bit checks against
        // privilege at the leaf, before any fill.
        let user = (pte & PTE_U) != 0;
        if user && s_mode {
            return fault;
        }
        if !user && !s_mode {
            return fault;
        }
        if (pte & PTE_V) == 0 {
            return fault;
        }
        if (pte & PTE_W) != 0 && (pte & PTE_R) == 0 {
            return fault;
        }
        let low_mask = if ptshift > 0 {
            (1u64.wrapping_shl(ptshift)).wrapping_sub(1)
        } else {
            0
        };
        if ptshift > 0 && (ppn & low_mask) != 0 {
            return fault;
        }
        if (pte & PTE_A) == 0 {
            return fault;
        }

        let vpn = vaddr >> 12;
        let page_base_ppn = (ppn & !low_mask) | (vpn & low_mask);
        let paddr = page_base_ppn.wrapping_shl(12) | (vaddr & 0xFFF);
        ParsedPte {
            kind: WALK_LEAF,
            addr: paddr,
            perm: ((pte >> 1) & 0x7) as u8,
            global: (pte & PTE_G) != 0,
            user,
            pbmt: ((pte >> 61) & 0x3) as u8,
        }
    }
}

#[cl_component]
pub struct ITLBCL<
    const ITLBEntries: usize = 16,
    const MissQueueDepth: usize = 8,
    const RespQueueDepth: usize = 16,
    const ITLBWays: usize = 4,
    // Derived set count, carried as a construction-checked
    // value so the PLRU array sizes by set with no dead
    // tail (MMU spec sections 2 and 6). Not a configuration
    // input: construction refuses a value that differs
    // from entries / ways.
    const ITLBSets: usize = 4,
> {
    // Set-associative entries: index is set * ITLBWays + way.
    // MissQueueDepth is the walk queue; one serialized walker
    // serves this form, so the spec queue bound is at least 1.
    // RespQueueDepth default 16 matches spec section 2.
    #[state(default = [ITLB_ENTRY_EMPTY; ITLBEntries])]
    pub state_entries: [ITLBEntry; ITLBEntries],
    // Tree pseudo-LRU bits, one byte for each set.
    #[state(default = [0; ITLBSets])]
    pub state_plru: [u8; ITLBSets],

    // Serialized Sv39 walk engine state.
    #[state(default = WALK_STATE_EMPTY)]
    pub state_walk: WalkState,

    // Fixed-ring miss queue. A duplicate miss queues here and
    // hits the filled entry at grant, so one walk fills once.
    #[state(default = [ITLB_REQ_EMPTY; MissQueueDepth])]
    pub state_walkq: [ITLBReq; MissQueueDepth],
    #[state(default = 0)]
    pub state_walkq_head: usize,
    #[state(default = 0)]
    pub state_walkq_tail: usize,
    #[state(default = 0)]
    pub state_walkq_count: usize,

    // Fixed-ring response queue.
    #[state(default = [ITLB_RESP_EMPTY; RespQueueDepth])]
    pub state_respq: [ITLBResp; RespQueueDepth],
    #[state(default = 0)]
    pub state_respq_head: usize,
    #[state(default = 0)]
    pub state_respq_tail: usize,
    #[state(default = 0)]
    pub state_respq_count: usize,

    // Layer 1 request buffer (persists across cycles if backpressured).
    #[pending(vis = bypass)]
    pending_req: Pending<ITLBReq>,
    // Memory response buffer: accepted only while the walker
    // waits for it, then consumed at the cycle edge.
    #[pending(vis = bypass)]
    pending_mem_resp: Pending<ItlbMemResp>,

    // Next-state staging slots.
    #[pending]
    next_step: Pending<ITLBStepDelta>,
    #[pending]
    next_respq_pop: Pending<()>,

    // Caller outputs.
    #[caller]
    pub itlb_resp: Caller<ITLBResp, ()>,
    #[caller]
    pub itlb_mem_req: Caller<ItlbMemReq, ()>,
}

impl<
        const ITLBEntries: usize,
        const MissQueueDepth: usize,
        const RespQueueDepth: usize,
        const ITLBWays: usize,
        const ITLBSets: usize,
    > ITLBCL<ITLBEntries, MissQueueDepth, RespQueueDepth, ITLBWays, ITLBSets>
{
    pub fn construct() -> Self {
        // Spec section 2 refusals for the standalone form. One
        // instruction lane presents in one cycle, so the response
        // queue bound is one lane plus one, as in the integrated
        // form with DTLBPorts replaced by 1.
        assert!(
            ITLBWays == 2 || ITLBWays == 4 || ITLBWays == 8,
            "ITLBWays is 2, 4, or 8"
        );
        assert!(
            ITLBEntries >= ITLBWays && ITLBEntries % ITLBWays == 0,
            "ITLBEntries is a multiple of ITLBWays and at least ITLBWays"
        );
        assert!(
            (ITLBEntries / ITLBWays).is_power_of_two(),
            "ITLBEntries / ITLBWays set count is a power of two"
        );
        assert!(MissQueueDepth >= 1, "MissQueueDepth >= 1");
        assert!(
            RespQueueDepth >= 2,
            "RespQueueDepth >= 2 (one instruction lane + 1)"
        );
        assert!(
            ITLBSets == ITLBEntries / ITLBWays,
            "ITLBSets is the derived set count ITLBEntries / ITLBWays"
        );
                Self::cl_new()
    }
}

#[cl_impl]
impl<
        const ITLBEntries: usize,
        const MissQueueDepth: usize,
        const RespQueueDepth: usize,
        const ITLBWays: usize,
        const ITLBSets: usize,
    > ITLBCL<ITLBEntries, MissQueueDepth, RespQueueDepth, ITLBWays, ITLBSets>
{
    fn sets(&self) -> usize {
        ITLBEntries / ITLBWays
    }

    fn set_of(&self, vaddr: u64) -> usize {
        ((vaddr >> 12) as usize) & (self.sets() - 1)
    }

    /// Lookup one set. Returns (way, entry) on a range and
    /// identity match. The caller checks regime first and the
    /// allow bits before the hit answers.
    fn lookup(&self, vaddr: u64, asid: u16) -> Option<(usize, ITLBEntry)> {
        let set = self.set_of(vaddr);
        let mut found = None;
        let mut hit_count = 0usize;
        let mut way = 0;
        while way < ITLBWays {
            let e = self.state_entries[set * ITLBWays + way];
            if pure::entry_matches(e, vaddr, asid) {
                found = Some((way, e));
                hit_count += 1;
            }
            way += 1;
        }
        // MMU spec section 0: a multi-hit is a protocol
        // violation; no priority rule decides it.
        assert!(hit_count <= 1, "ITLBCL multi-hit (MMU spec section 0)");
        found
    }

    #[callee(rdy = !self.pending_req.valid(), vis = bypass)]
    pub fn itlb_req(&mut self, req: ITLBReq) {
        // Protocol asserts (MMU spec sections 4.1 and 4.15):
        // fetch privilege is user, supervisor, or machine, and
        // the operative root mode is bare or Sv39. A
        // machine-mode fetch identity-translates with satp
        // inoperative. This form is single-stage only: its
        // walk is a first-stage walk, so a virtualized
        // presentation is a protocol violation, never an
        // identity translation. The integrated form owns
        // two-stage translation.
        assert!(req.cur_priv != 2, "ITLBCL itlb_req privilege is not fetch privilege");
        assert!(
            !req.v && !req.force_virt,
            "ITLBCL itlb_req virtualized presentation to the single-stage standalone form (MMU spec section 4.15)"
        );
        let satp_mode = (req.satp >> 60) & 0xF;
        if req.cur_priv != 3 {
            assert!(
                satp_mode == 0 || satp_mode == 8,
                "ITLBCL itlb_req satp mode is not bare or Sv39"
            );
        }
        self.pending_req.set(req);
    }

    /// Memory response handshake: ready only while the walker
    /// waits for this response. The memory holds the response
    /// until ready, and no response is dropped unclaimable.
    #[callee(rdy = self.state_walk.resp_pending && !self.pending_mem_resp.valid(), vis = bypass)]
    pub fn itlb_mem_resp(&mut self, resp: ItlbMemResp) {
        self.pending_mem_resp.set(resp);
    }

    /// Request classification, walk grant, and walk step.
    /// Phase order: response room is shared, the walk result
    /// parks first, and a hit answers behind a pending walk.
    #[once]
    pub fn up_step(&mut self) {
        let mut resp_used = self.state_respq_count;
        let mut resp_req_valid = false;
        let mut resp_req = ITLB_RESP_EMPTY;
        let mut touch_valid = false;
        let mut touch_set = 0usize;
        let mut touch_way = 0usize;
        let mut walkq_push_valid = false;
        let mut walkq_push = ITLB_REQ_EMPTY;

        // ---- Phase A: request processing ----
        // Regime checks precede each hit. A bare request and a
        // machine-mode fetch identity-translate and probe no
        // array. A privilege check precedes the hit answer.
        if self.pending_req.valid() {
            let req = self.pending_req.peek();
            let satp_mode = (req.satp >> 60) & 0xF;
            let identity = req.cur_priv == 3 || satp_mode == 0;
            if identity {
                if resp_used < RespQueueDepth {
                    resp_req = pure::identity_resp(req);
                    resp_req_valid = true;
                    resp_used += 1;
                    let _ = self.pending_req.try_consume();
                }
            } else if !pure::is_canonical_sv39(req.vaddr) {
                if resp_used < RespQueueDepth {
                    resp_req = pure::fault_resp(req, ITLB_FAULT_INSTR_PAGE_FAULT);
                    resp_req_valid = true;
                    resp_used += 1;
                    let _ = self.pending_req.try_consume();
                }
            } else {
                match self.lookup(req.vaddr, pure::target_asid(req.satp)) {
                    // A gate refused since the fill is a
                    // miss: the walk faults (section 4.8).
                    Some((way, e)) if e.pbmt == 0 || req.menvcfg_pbmt => {
                        if resp_used < RespQueueDepth {
                            if pure::entry_allows(e, req.cur_priv) {
                                resp_req = ITLBResp {
                                    valid: true,
                                    txn_id: req.txn_id,
                                    paddr: pure::hit_paddr(e, req.vaddr),
                                    perm: e.perm,
                                    fault: ITLB_FAULT_NONE,
                                    fault_addr: 0,
                                    fault_addr2: 0,
                                    fault_inst: 0,
                                };
                            } else {
                                resp_req =
                                    pure::fault_resp(req, ITLB_FAULT_INSTR_PAGE_FAULT);
                            }
                            resp_req_valid = true;
                            resp_used += 1;
                            touch_valid = true;
                            touch_set = self.set_of(req.vaddr);
                            touch_way = way;
                            let _ = self.pending_req.try_consume();
                        }
                    }
                    _ => {
                        if self.state_walkq_count < MissQueueDepth {
                            walkq_push = req;
                            walkq_push_valid = true;
                            let _ = self.pending_req.try_consume();
                        }
                        // A full miss queue backpressures the
                        // requester: the request holds in the
                        // pending slot and no miss drops.
                    }
                }
            }
        }

        // ---- Phase B: walk engine ----
        let mut nxt = self.state_walk;
        let mut fill_valid = false;
        let mut fill_entry = ITLB_ENTRY_EMPTY;
        let mut resp_walk_valid = false;
        let mut resp_walk = ITLB_RESP_EMPTY;
        let mut walkq_pop = false;

        // 1. Emit a parked terminal result once the response
        // queue has room.
        if nxt.done && resp_used < RespQueueDepth {
            resp_walk = nxt.result;
            resp_walk_valid = true;
            resp_used += 1;
            nxt.done = false;
            nxt.result = ITLB_RESP_EMPTY;
        }

        // 2. Advance the active walk on the memory handshake.
        if nxt.active {
            if nxt.req_pending {
                // Present the read until the memory accepts it.
                // The read stalls on a full memory queue and is
                // never dropped.
                let req = nxt.req;
                let shift = 12u32 + (nxt.level as u32) * 9;
                let idx = (req.vaddr >> shift) & 0x1FF;
                let paddr = nxt.ptbase + idx * 8;
                if self.itlb_mem_req.try_call(ItlbMemReq { paddr }).is_some() {
                    nxt.req_pending = false;
                    nxt.resp_pending = true;
                }
            } else if nxt.resp_pending {
                if let Some(mresp) = self.pending_mem_resp.try_consume() {
                    nxt.resp_pending = false;
                    let req = nxt.req;
                    if mresp.fault != 0 {
                        nxt.active = false;
                        let resp = pure::fault_resp(req, ITLB_FAULT_INSTR_ACCESS_FAULT);
                        if resp_used < RespQueueDepth {
                            resp_walk = resp;
                            resp_walk_valid = true;
                            resp_used += 1;
                        } else {
                            nxt.done = true;
                            nxt.result = resp;
                        }
                    } else {
                        let parsed = pure::sv39_parse_pte(
                            mresp.data,
                            nxt.level,
                            req.vaddr,
                            req.cur_priv == 1,
                            req.menvcfg_pbmt,
                        );
                        if parsed.kind == WALK_TABLE {
                            nxt.ptbase = parsed.addr;
                            nxt.level -= 1;
                            nxt.req_pending = true;
                        } else {
                            nxt.active = false;
                            let resp = if parsed.kind == WALK_LEAF {
                                // The fill keeps the native size.
                                let shift = 12u8 + nxt.level * 9;
                                let mask = pure::page_mask(shift);
                                fill_valid = true;
                                fill_entry = ITLBEntry {
                                    valid: true,
                                    vbase: req.vaddr & mask,
                                    pbase: parsed.addr & mask,
                                    asid: pure::target_asid(req.satp),
                                    perm: parsed.perm,
                                    global: parsed.global,
                                    user: parsed.user,
                                    page_shift: shift,
                                    pbmt: parsed.pbmt,
                                    allow_user: parsed.user,
                                    allow_supervisor: !parsed.user,
                                };
                                ITLBResp {
                                    valid: true,
                                    txn_id: req.txn_id,
                                    paddr: parsed.addr,
                                    perm: parsed.perm,
                                    fault: ITLB_FAULT_NONE,
                                    fault_addr: 0,
                                    fault_addr2: 0,
                                    fault_inst: 0,
                                }
                            } else {
                                pure::fault_resp(req, ITLB_FAULT_INSTR_PAGE_FAULT)
                            };
                            if resp_used < RespQueueDepth {
                                resp_walk = resp;
                                resp_walk_valid = true;
                                resp_used += 1;
                            } else {
                                nxt.done = true;
                                nxt.result = resp;
                            }
                        }
                    }
                }
            }
        }

        // 3. Grant the oldest queued miss if the engine is free.
        // The grant re-checks the array first: a duplicate miss
        // for a page or block that a walk just filled hits the
        // filled entry and starts no second walk. The fill
        // occurs once and each answer recomposes its offset.
        if !nxt.active && !nxt.done && !resp_walk_valid && self.state_walkq_count > 0 {
            let q0 = self.state_walkq[self.state_walkq_head];
            // A fill from this cycle is not in the array yet; a
            // duplicate queued behind that walk answers from the
            // fill entry directly and starts no second walk.
            let fill_hit = if fill_valid
                && (fill_entry.global || fill_entry.asid == pure::target_asid(q0.satp))
                && (q0.vaddr & pure::page_mask(fill_entry.page_shift)) == fill_entry.vbase
            {
                Some(fill_entry)
            } else {
                None
            };
            let grant_lookup = match fill_hit {
                Some(e) => Some((0, e)),
                None => self.lookup(q0.vaddr, pure::target_asid(q0.satp)),
            };
            match grant_lookup {
                Some((way, e)) if e.pbmt == 0 || q0.menvcfg_pbmt => {
                    if resp_used < RespQueueDepth {
                        if pure::entry_allows(e, q0.cur_priv) {
                            resp_walk = ITLBResp {
                                valid: true,
                                txn_id: q0.txn_id,
                                paddr: pure::hit_paddr(e, q0.vaddr),
                                perm: e.perm,
                                fault: ITLB_FAULT_NONE,
                                fault_addr: 0,
                                fault_addr2: 0,
                                fault_inst: 0,
                            };
                        } else {
                            resp_walk = pure::fault_resp(q0, ITLB_FAULT_INSTR_PAGE_FAULT);
                        }
                        resp_walk_valid = true;
                        if !touch_valid && fill_hit.is_none() {
                            touch_valid = true;
                            touch_set = self.set_of(q0.vaddr);
                            touch_way = way;
                        }
                        walkq_pop = true;
                    }
                }
                _ => {
                    nxt.req = q0;
                    nxt.active = true;
                    nxt.done = false;
                    nxt.result = ITLB_RESP_EMPTY;
                    nxt.level = 2;
                    nxt.ptbase = (q0.satp & 0x0FFF_FFFF_FFFF) << 12;
                    nxt.req_pending = true;
                    nxt.resp_pending = false;
                    walkq_pop = true;
                }
            }
        }

        self.next_step.set(ITLBStepDelta {
            resp_req_valid,
            resp_req,
            touch_set,
            touch_way,
            touch_valid,
            walkq_push_valid,
            walkq_push,
            next_walk: nxt,
            fill_valid,
            fill_entry,
            resp_walk_valid,
            resp_walk,
            walkq_pop,
        });
    }

    /// Response delivery. Responses hold under backpressure.
    #[once]
    pub fn up_send(&mut self) {
        if self.state_respq_count > 0 && self.itlb_resp.rdy() {
            let resp = self.state_respq[self.state_respq_head];
            self.itlb_resp.call(resp);
            self.next_respq_pop.set(());
        }
    }

    #[commit]
    pub fn commit(&mut self) {
        if let Some(d) = self.next_step.try_consume() {
            self.state_walk = d.next_walk;

            if d.walkq_pop && self.state_walkq_count > 0 {
                self.state_walkq[self.state_walkq_head] = ITLB_REQ_EMPTY;
                self.state_walkq_head = pure::ring_next(self.state_walkq_head, MissQueueDepth);
                self.state_walkq_count -= 1;
            }
            if d.walkq_push_valid {
                self.state_walkq[self.state_walkq_tail] = d.walkq_push;
                self.state_walkq_tail = pure::ring_next(self.state_walkq_tail, MissQueueDepth);
                self.state_walkq_count += 1;
            }

            if d.fill_valid {
                // Overlap eviction precedes the fill: each
                // same-scope entry whose range overlaps the new
                // range dies, in each set. The fill then writes
                // one copy in each set at the native size, so a
                // large page hits from each set and no stale
                // duplicate shadows the new entry.
                let f = d.fill_entry;
                let fmask = pure::page_mask(f.page_shift);
                let mut i = 0;
                while i < ITLBEntries {
                    let e = self.state_entries[i];
                    if e.valid && (e.global || f.global || e.asid == f.asid) {
                        let emask = pure::page_mask(e.page_shift);
                        let overlap = (e.vbase & fmask) == f.vbase
                            || (f.vbase & emask) == e.vbase;
                        if overlap {
                            self.state_entries[i] = ITLB_ENTRY_EMPTY;
                        }
                    }
                    i += 1;
                }
                // A base-page fill writes its one set. A
                // large-page fill writes one copy in each set.
                let sets = self.sets();
                let mut set = 0;
                while set < sets {
                    if f.page_shift == 12 && set != self.set_of(f.vbase) {
                        set += 1;
                        continue;
                    }
                    // Victim: a free way first, else the
                    // pseudo-LRU way of the set.
                    let mut victim = ITLBWays;
                    let mut way = 0;
                    while way < ITLBWays {
                        if !self.state_entries[set * ITLBWays + way].valid {
                            victim = way;
                            break;
                        }
                        way += 1;
                    }
                    if victim == ITLBWays {
                        victim = pure::plru_victim(self.state_plru[set], ITLBWays);
                    }
                    self.state_entries[set * ITLBWays + victim] = f;
                    self.state_plru[set] =
                        pure::plru_touch(self.state_plru[set], ITLBWays, victim);
                    set += 1;
                }
            }

            if d.touch_valid {
                self.state_plru[d.touch_set] =
                    pure::plru_touch(self.state_plru[d.touch_set], ITLBWays, d.touch_way);
            }

            // Walk result enqueued first (older request), then
            // the request-path response.
            if d.resp_walk_valid {
                self.state_respq[self.state_respq_tail] = d.resp_walk;
                self.state_respq_tail = pure::ring_next(self.state_respq_tail, RespQueueDepth);
                self.state_respq_count += 1;
            }
            if d.resp_req_valid {
                self.state_respq[self.state_respq_tail] = d.resp_req;
                self.state_respq_tail = pure::ring_next(self.state_respq_tail, RespQueueDepth);
                self.state_respq_count += 1;
            }
        }

        if self.next_respq_pop.try_consume().is_some() && self.state_respq_count > 0 {
            self.state_respq[self.state_respq_head] = ITLB_RESP_EMPTY;
            self.state_respq_head = pure::ring_next(self.state_respq_head, RespQueueDepth);
            self.state_respq_count -= 1;
        }
    }
}
