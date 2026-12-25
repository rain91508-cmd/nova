//! ITLBCL: external instruction TLB with serialized Sv39 page-table walker,
//! converted from `itlb_cl.py`.
//!
//! Spec: `ICache_Block_Spec.md` §§1.5–1.6, 2.2, 3.2–3.3:
//! - 16-entry fully-associative TLB with true-LRU recency counter.
//! - Every request is looked up by `(vpage, global || asid == satp.ASID)`.
//! - Bare fast path: M-mode fetch, `satp.MODE != 8`, or two-stage `v`/`force_virt`
//!   (non-goal) identity-translate with full R/W/X without filling the TLB.
//! - Canonical Sv39 misses enqueue into a bounded fixed-ring walk queue and are
//!   served serially by the walk engine via `mem_read(paddr) -> u64`.
//! - Responses are `txn_id`-keyed and may complete out of order (hits while a
//!   walk is in flight). `itlb_invalidate` pulse is retired (MMU §1.8/Q9).

use crate::cl::types::{
    ITLBReq, ITLBResp, ITLB_FAULT_NONE,
    ITLB_REQ_EMPTY, ITLB_RESP_EMPTY,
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
pub const PTE_RSVD: u64 = 0x07C0_0000_0000_0000;

pub const WALK_TABLE: u8 = 0;
pub const WALK_LEAF: u8 = 1;
pub const WALK_FAULT: u8 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ITLBEntry {
    pub valid: bool,
    pub vpage: u64,
    pub ppage: u64,
    pub asid: u16,
    pub perm: u8,
    pub global: bool,
}

pub const ITLB_ENTRY_EMPTY: ITLBEntry = ITLBEntry {
    valid: false,
    vpage: 0,
    ppage: 0,
    asid: 0,
    perm: 0,
    global: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct WalkState {
    pub active: bool,
    pub done: bool,
    pub result: ITLBResp,
    pub req: ITLBReq,
    pub level: u8,
    pub ptbase: u64,
    pub timer: usize,
}

pub const WALK_STATE_EMPTY: WalkState = WalkState {
    active: false,
    done: false,
    result: ITLB_RESP_EMPTY,
    req: ITLB_REQ_EMPTY,
    level: 2,
    ptbase: 0,
    timer: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ParsedPte {
    pub kind: u8,
    pub addr: u64,
    pub perm: u8,
    pub global: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct ITLBStepDelta {
    resp_req_valid: bool,
    resp_req: ITLBResp,
    touch_from_req: Option<usize>,
    walkq_push_valid: bool,
    walkq_push: ITLBReq,
    next_walk: WalkState,
    fill_valid: bool,
    fill_victim: usize,
    fill_entry: ITLBEntry,
    resp_walk_valid: bool,
    resp_walk: ITLBResp,
    touch_from_walk: Option<usize>,
    walkq_pop: bool,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{
        ParsedPte, PTE_A, PTE_D, PTE_G, PTE_N, PTE_PBMT, PTE_R, PTE_RSVD, PTE_U, PTE_V, PTE_W,
        PTE_X, WALK_FAULT, WALK_LEAF, WALK_TABLE,
    };
    use crate::cl::types::{
        ITLBReq, ITLBResp, ITLB_FAULT_INSTR_PAGE_FAULT, ITLB_FAULT_NONE, ITLB_PERM_FULL,
    };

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

    pub fn fault_resp(req: ITLBReq) -> ITLBResp {
        ITLBResp {
            valid: true,
            txn_id: req.txn_id,
            paddr: 0,
            perm: 0,
            fault: ITLB_FAULT_INSTR_PAGE_FAULT,
            fault_addr: req.vaddr,
            fault_addr2: 0,
            fault_inst: 0,
        }
    }

    /// Parse one Sv39 PTE for an instruction fetch walk (no X-bit check here;
    /// I-cache checks X per Spec §3.1/§3.3).
    pub fn sv39_parse_pte(pte: u64, level: u8, vaddr: u64, s_mode: bool) -> ParsedPte {
        let ptshift: u32 = (level as u32) * 9;
        let ppn: u64 = (pte >> 10) & 0x0FFF_FFFF_FFFF;

        if (pte & PTE_RSVD) != 0 || (pte & PTE_N) != 0 || (pte & PTE_PBMT) != 0 {
            return ParsedPte {
                kind: WALK_FAULT,
                addr: 0,
                perm: 0,
                global: false,
            };
        }

        if (pte & (PTE_V | PTE_R | PTE_W | PTE_X)) == PTE_V {
            if (pte & (PTE_D | PTE_A | PTE_U | PTE_N | PTE_PBMT)) != 0 || level == 0 {
                return ParsedPte {
                    kind: WALK_FAULT,
                    addr: 0,
                    perm: 0,
                    global: false,
                };
            }
            return ParsedPte {
                kind: WALK_TABLE,
                addr: ppn.wrapping_shl(12),
                perm: 0,
                global: false,
            };
        }

        // Leaf (or invalid).
        if (pte & PTE_U) != 0 {
            if s_mode {
                return ParsedPte {
                    kind: WALK_FAULT,
                    addr: 0,
                    perm: 0,
                    global: false,
                };
            }
        } else if !s_mode {
            return ParsedPte {
                kind: WALK_FAULT,
                addr: 0,
                perm: 0,
                global: false,
            };
        }

        if (pte & PTE_V) == 0 {
            return ParsedPte {
                kind: WALK_FAULT,
                addr: 0,
                perm: 0,
                global: false,
            };
        }
        if (pte & PTE_W) != 0 && (pte & PTE_R) == 0 {
            return ParsedPte {
                kind: WALK_FAULT,
                addr: 0,
                perm: 0,
                global: false,
            };
        }
        let low_mask = if ptshift > 0 {
            (1u64.wrapping_shl(ptshift)).wrapping_sub(1)
        } else {
            0
        };
        if ptshift > 0 && (ppn & low_mask) != 0 {
            return ParsedPte {
                kind: WALK_FAULT,
                addr: 0,
                perm: 0,
                global: false,
            };
        }
        if (pte & PTE_A) == 0 {
            return ParsedPte {
                kind: WALK_FAULT,
                addr: 0,
                perm: 0,
                global: false,
            };
        }

        let vpn = vaddr >> 12;
        let page_base_ppn = (ppn & !low_mask) | (vpn & low_mask);
        let paddr = page_base_ppn.wrapping_shl(12) | (vaddr & 0xFFF);
        let perm = ((pte >> 1) & 0x7) as u8;
        let global = (pte & PTE_G) != 0;
        ParsedPte {
            kind: WALK_LEAF,
            addr: paddr,
            perm,
            global,
        }
    }
}

#[cl_component]
pub struct ITLBCL<
    const ITLB_SIZE: usize = 16,
    const WALK_Q_SIZE: usize = 4,
    const RESP_Q_SIZE: usize = 8,
    const WALK_LATENCY: usize = 2,
> {
    // Fully-associative TLB entries + true-LRU recency counter.
    #[state(default = [ITLB_ENTRY_EMPTY; ITLB_SIZE])]
    pub state_entries: [ITLBEntry; ITLB_SIZE],
    #[state(default = [0; ITLB_SIZE])]
    pub state_recency_counter: [u64; ITLB_SIZE],
    #[state(default = 0)]
    pub state_recency_clock: u64,

    // Serialized Sv39 walk engine state.
    #[state(default = WALK_STATE_EMPTY)]
    pub state_walk: WalkState,

    // Fixed-ring walk queue.
    #[state(default = [ITLB_REQ_EMPTY; WALK_Q_SIZE])]
    pub state_walkq: [ITLBReq; WALK_Q_SIZE],
    #[state(default = 0)]
    pub state_walkq_head: usize,
    #[state(default = 0)]
    pub state_walkq_tail: usize,
    #[state(default = 0)]
    pub state_walkq_count: usize,

    // Fixed-ring response queue.
    #[state(default = [ITLB_RESP_EMPTY; RESP_Q_SIZE])]
    pub state_respq: [ITLBResp; RESP_Q_SIZE],
    #[state(default = 0)]
    pub state_respq_head: usize,
    #[state(default = 0)]
    pub state_respq_tail: usize,
    #[state(default = 0)]
    pub state_respq_count: usize,

    // Layer 1 request buffer (persists across cycles if backpressured).
    #[pending(vis = bypass)]
    pending_req: Pending<ITLBReq>,

    // Next-state staging slots.
    #[pending]
    next_step: Pending<ITLBStepDelta>,
    #[pending]
    next_respq_pop: Pending<()>,

    // Caller outputs.
    #[caller]
    pub itlb_resp: Caller<ITLBResp, ()>,
    #[caller]
    pub mem_read: Caller<u64, u64>,
}

impl<
        const ITLB_SIZE: usize,
        const WALK_Q_SIZE: usize,
        const RESP_Q_SIZE: usize,
        const WALK_LATENCY: usize,
    > ITLBCL<ITLB_SIZE, WALK_Q_SIZE, RESP_Q_SIZE, WALK_LATENCY>
{
    pub fn construct() -> Self {
        assert!(
            RESP_Q_SIZE >= 2,
            "ITLBCL: RESP_Q_SIZE must be >= 2 (got {RESP_Q_SIZE})"
        );
        assert!(ITLB_SIZE >= 1, "ITLBCL: ITLB_SIZE must be >= 1");
        assert!(WALK_Q_SIZE >= 1, "ITLBCL: WALK_Q_SIZE must be >= 1");
        assert!(WALK_LATENCY >= 1, "ITLBCL: WALK_LATENCY must be >= 1");
        Self::cl_new()
    }
}

#[cl_impl]
impl<
        const ITLB_SIZE: usize,
        const WALK_Q_SIZE: usize,
        const RESP_Q_SIZE: usize,
        const WALK_LATENCY: usize,
    > ITLBCL<ITLB_SIZE, WALK_Q_SIZE, RESP_Q_SIZE, WALK_LATENCY>
{
    fn resp_room(&self) -> bool {
        self.state_respq_count + 2 <= RESP_Q_SIZE
    }

    fn lru_victim(&self, avoid: Option<usize>) -> usize {
        let mut i = 0;
        while i < ITLB_SIZE {
            if !self.state_entries[i].valid {
                return i;
            }
            i += 1;
        }
        let mut best: Option<usize> = None;
        let mut j = 0;
        while j < ITLB_SIZE {
            if avoid != Some(j) {
                match best {
                    None => best = Some(j),
                    Some(b) => {
                        if self.state_recency_counter[j] < self.state_recency_counter[b] {
                            best = Some(j);
                        }
                    }
                }
            }
            j += 1;
        }
        match best {
            Some(b) => b,
            None => match avoid {
                Some(a) => a,
                None => 0,
            },
        }
    }

    #[callee(rdy = !self.pending_req.valid(), vis = bypass)]
    pub fn itlb_req(&mut self, req: ITLBReq) {
        self.pending_req.set(req);
    }

    /// Combined request lookup + Sv39 walk-engine step (`up_process_requests < up_walk`).
    #[once]
    pub fn up_step(&mut self) {
        let room = self.resp_room();
        let mut resp_req_valid = false;
        let mut resp_req = ITLB_RESP_EMPTY;
        let mut touch_from_req: Option<usize> = None;
        let mut walkq_push_valid = false;
        let mut walkq_push = ITLB_REQ_EMPTY;

        // ---- Phase A: Request processing (Spec §3.2 / §3.3) ----
        if self.pending_req.valid() {
            let req = self.pending_req.peek();
            let vaddr = req.vaddr;
            let satp = req.satp;
            let satp_mode = (satp >> 60) & 0xF;
            let asid = pure::target_asid(satp);
            let vpage = vaddr >> 12;

            // Lookup on every request.
            let mut hit_idx: Option<usize> = None;
            let mut i = 0;
            while i < ITLB_SIZE {
                let e = self.state_entries[i];
                if e.valid && e.vpage == vpage && (e.global || e.asid == asid) {
                    hit_idx = Some(i);
                    break;
                }
                i += 1;
            }

            if let Some(idx) = hit_idx {
                if room {
                    let e = self.state_entries[idx];
                    resp_req = ITLBResp {
                        valid: true,
                        txn_id: req.txn_id,
                        paddr: e.ppage.wrapping_shl(12) | (vaddr & 0xFFF),
                        perm: e.perm,
                        fault: ITLB_FAULT_NONE,
                        fault_addr: 0,
                        fault_addr2: 0,
                        fault_inst: 0,
                    };
                    resp_req_valid = true;
                    touch_from_req = Some(idx);
                    let _ = self.pending_req.try_consume();
                }
            } else if req.v || req.force_virt || req.cur_priv == 3 || satp_mode != 8 {
                // Bare fast path: identity translation, full R/W/X, never cached.
                if room {
                    resp_req = pure::identity_resp(req);
                    resp_req_valid = true;
                    let _ = self.pending_req.try_consume();
                }
            } else if !pure::is_canonical_sv39(vaddr) {
                if room {
                    resp_req = pure::fault_resp(req);
                    resp_req_valid = true;
                    let _ = self.pending_req.try_consume();
                }
            } else if self.state_walkq_count < WALK_Q_SIZE {
                walkq_push = req;
                walkq_push_valid = true;
                let _ = self.pending_req.try_consume();
            }
        }

        // ---- Phase B: Walk engine (Spec §3.3) ----
        let mut nxt = self.state_walk;
        let mut fill_valid = false;
        let mut fill_victim = 0usize;
        let mut fill_entry = ITLB_ENTRY_EMPTY;
        let mut resp_walk_valid = false;
        let mut resp_walk = ITLB_RESP_EMPTY;
        let mut touch_from_walk: Option<usize> = None;
        let mut walkq_pop = false;

        // 1. Emit parked terminal result once respq has room.
        if nxt.done && room {
            resp_walk = nxt.result;
            resp_walk_valid = true;
            nxt.done = false;
            nxt.result = ITLB_RESP_EMPTY;
        }

        // 2. Advance active walk.
        if nxt.active {
            if nxt.timer > 1 {
                nxt.timer -= 1;
            } else {
                let req = nxt.req;
                let vaddr = req.vaddr;
                let shift = 12u32.wrapping_add((nxt.level as u32).wrapping_mul(9));
                let idx = (vaddr.wrapping_shr(shift)) & 0x1FF;
                let pte_paddr = nxt.ptbase.wrapping_add(idx.wrapping_mul(8));
                let pte = self.mem_read.call(pte_paddr);
                let parsed = pure::sv39_parse_pte(pte, nxt.level, vaddr, req.cur_priv == 1);
                if parsed.kind == WALK_TABLE {
                    nxt.ptbase = parsed.addr;
                    nxt.level -= 1;
                    nxt.timer = WALK_LATENCY;
                } else {
                    nxt.active = false;
                    let resp = if parsed.kind == WALK_LEAF {
                        let victim = self.lru_victim(touch_from_req);
                        fill_valid = true;
                        fill_victim = victim;
                        fill_entry = ITLBEntry {
                            valid: true,
                            vpage: vaddr >> 12,
                            ppage: parsed.addr >> 12,
                            asid: pure::target_asid(req.satp),
                            perm: parsed.perm,
                            global: parsed.global,
                        };
                        touch_from_walk = Some(victim);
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
                        pure::fault_resp(req)
                    };
                    if room {
                        resp_walk = resp;
                        resp_walk_valid = true;
                    } else {
                        nxt.done = true;
                        nxt.result = resp;
                    }
                }
            }
        }

        // 3. Start next queued walk if engine is free.
        if !nxt.active && !nxt.done && self.state_walkq_count > 0 {
            let q0 = self.state_walkq[self.state_walkq_head];
            nxt.req = q0;
            nxt.active = true;
            nxt.done = false;
            nxt.result = ITLB_RESP_EMPTY;
            nxt.level = 2;
            nxt.ptbase = (q0.satp & 0x0FFF_FFFF_FFFF).wrapping_shl(12);
            nxt.timer = WALK_LATENCY;
            walkq_pop = true;
        }

        self.next_step.set(ITLBStepDelta {
            resp_req_valid,
            resp_req,
            touch_from_req,
            walkq_push_valid,
            walkq_push,
            next_walk: nxt,
            fill_valid,
            fill_victim,
            fill_entry,
            resp_walk_valid,
            resp_walk,
            touch_from_walk,
            walkq_pop,
        });
    }

    /// Response delivery (Spec §1.6).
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
                self.state_walkq_head = pure::ring_next(self.state_walkq_head, WALK_Q_SIZE);
                self.state_walkq_count -= 1;
            }
            if d.walkq_push_valid {
                self.state_walkq[self.state_walkq_tail] = d.walkq_push;
                self.state_walkq_tail = pure::ring_next(self.state_walkq_tail, WALK_Q_SIZE);
                self.state_walkq_count += 1;
            }

            if d.fill_valid {
                self.state_entries[d.fill_victim] = d.fill_entry;
            }

            if let Some(idx) = d.touch_from_req {
                self.state_recency_clock += 1;
                self.state_recency_counter[idx] = self.state_recency_clock;
            }
            if let Some(idx) = d.touch_from_walk {
                self.state_recency_clock += 1;
                self.state_recency_counter[idx] = self.state_recency_clock;
            }

            // Walk result enqueued first (older request), then request-path response.
            if d.resp_walk_valid {
                self.state_respq[self.state_respq_tail] = d.resp_walk;
                self.state_respq_tail = pure::ring_next(self.state_respq_tail, RESP_Q_SIZE);
                self.state_respq_count += 1;
            }
            if d.resp_req_valid {
                self.state_respq[self.state_respq_tail] = d.resp_req;
                self.state_respq_tail = pure::ring_next(self.state_respq_tail, RESP_Q_SIZE);
                self.state_respq_count += 1;
            }
        }

        if self.next_respq_pop.try_consume().is_some() && self.state_respq_count > 0 {
            self.state_respq[self.state_respq_head] = ITLB_RESP_EMPTY;
            self.state_respq_head = pure::ring_next(self.state_respq_head, RESP_Q_SIZE);
            self.state_respq_count -= 1;
        }
    }
}
