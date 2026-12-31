//! RAS: Return Address Stack with checkpoint-based speculative update,
//! O(1) linked-list rollback, and Phase 1F early-mode pending call tracking
//! (RAS_SubBlock_Spec.md §4.1a), converted from `ras_cl.py`.
//!
//! Timing & ordering:
//! - `push_req` (`vis = bypass`) reserves a checkpoint slot and buffers the
//!   push; same-cycle `pop_req` observes buffered pushes (`push_req < pop_req`)
//!   and reads same-cycle pushed return addresses.
//! - `squash_to_req` (`None` = P3 invalid anchor -> clear whole list;
//!   `Some(bb_idx)` -> restore `tos`/`used` from checkpoint and splice younger
//!   checkpoints back to the free list) and `commit_req` (`release_head`)
//!   commit at `#[commit]` in `push -> pop -> squash_to -> commit` order.
//! - Early mode (§4.1a): pending RAS effects are tracked per thread in FT token
//!   order (`MAX_PENDING_RAS = 16`). A scalar return forwards `key + 2` from the
//!   youngest older live `DirectCall` (including one finalizing in the same cycle),
//!   holds on an unresolved/pop/indirect-call effect without consuming FT credit,
//!   or falls back to `peek_tos`. Corrections/cancellations prune affected pending
//!   effects before dependent returns use them.

use crate::cl::params::{MAX_BPU_HISTORY_DEPTH, MAX_THREADS, RAS_DEPTH};
use crate::cl::types::{
    FtToken, RASChkptEntry, RASCommitReq, RASPopReq, RASPopResp, RASPushReq, RASPushResp,
    RASSquashToReq, FT_TOKEN_EMPTY, RAS_CHKPT_EMPTY,
};
use ratchet::{cl_component, cl_impl, ClTrace, Pending, PendingBatch};

pub const MAX_PENDING_RAS: usize = 16;

/// Pending RAS effect kind in early mode (RAS §4.1a).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub enum RasPendingKind {
    #[default]
    DirectCall,
    IndirectCall,
    Return,
    Unresolved,
}

/// One pending RAS effect tracked in FT token order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RasPendingEffect {
    pub valid: bool,
    pub tid: usize,
    pub token: FtToken,
    pub kind: RasPendingKind,
    /// `key + 2` for `DirectCall` (0 otherwise).
    pub return_addr: u64,
}

pub const RAS_PENDING_EFFECT_EMPTY: RasPendingEffect = RasPendingEffect {
    valid: false,
    tid: 0,
    token: FT_TOKEN_EMPTY,
    kind: RasPendingKind::DirectCall,
    return_addr: 0,
};

/// Result of early-mode return target forwarding (RAS §4.1a).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RasForwardResp {
    pub target: u64,
    pub valid: bool,
    /// True when youngest older live effect is a pop, indirect call, or unresolved.
    pub hold_unresolved: bool,
    /// True when forwarded from a pending or same-cycle finalizing direct call.
    pub forwarded: bool,
    /// True when stack is empty and no pending call exists.
    pub empty: bool,
}

/// Cancel pending RAS effects starting at `token` (inclusive for retry, exclusive for override).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RasPendingCancelReq {
    pub tid: usize,
    pub token: FtToken,
    pub inclusive: bool,
}

/// Finalize (remove) the oldest pending RAS effect matching `token`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RasPendingFinalizeReq {
    pub tid: usize,
    pub token: FtToken,
}

#[ratchet::cl_pure]
pub mod pure {
    /// Allowed direct call link registers for paired mode (BTBv2 §4.2a / RAS §4.1a): x1 or x5.
    pub fn is_paired_direct_call_rd(rd: u8) -> bool {
        rd == 1 || rd == 5
    }

    /// At most one direct call across lane A and lane B; two calls must serialize.
    pub fn can_admit_group_calls(a_is_call: bool, b_is_call: bool) -> bool {
        !(a_is_call && b_is_call)
    }

    /// Fixed RAS return address formula (RAS §0): `key + 2`.
    pub fn return_addr_from_key(last2_key: u64) -> u64 {
        last2_key.wrapping_add(2)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct RasPushOp {
    tid: usize,
    addr: u64,
    pre_tos: usize,
    pre_used: usize,
    new_tos: usize,
    new_used: usize,
    ckpt_idx: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct RasPopOp {
    tid: usize,
    pre_tos: usize,
    pre_used: usize,
    new_tos: usize,
    saved_addr: u64,
    ckpt_idx: usize,
}

#[cl_component]
pub struct RAS<
    const DEPTH: usize = RAS_DEPTH,
    const NUM_THREADS: usize = MAX_THREADS,
    const HIST_DEPTH: usize = MAX_BPU_HISTORY_DEPTH,
    const CHECKPOINT_WITH_ADDR: bool = true,
    const MAX_STACK_WRITES: usize = 4,
> {
    // Per-thread circular return stack.
    #[state(default = [[0; DEPTH]; NUM_THREADS])]
    pub stack: [[u64; DEPTH]; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub tos: [usize; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub used: [usize; NUM_THREADS],

    // Embedded checkpoint linked-list SRAM (StorageManager squash-at-idx mode).
    #[state(default = [RAS_CHKPT_EMPTY; HIST_DEPTH])]
    pub ckpt_data: [RASChkptEntry; HIST_DEPTH],
    #[state(default = [None; HIST_DEPTH])]
    ckpt_nxt: [Option<usize>; HIST_DEPTH],
    #[state(default = [None; NUM_THREADS])]
    ckpt_head: [Option<usize>; NUM_THREADS],
    #[state(default = [None; NUM_THREADS])]
    ckpt_tail: [Option<usize>; NUM_THREADS],
    #[state(default = None)]
    ckpt_free_head: Option<usize>,
    #[state(default = HIST_DEPTH)]
    pub ckpt_free_count: usize,
    #[state(default = true)]
    boot: bool,

    // Phase 1F (RAS §4.1a): per-thread pending RAS effects in FT token order.
    #[state(default = [[RAS_PENDING_EFFECT_EMPTY; MAX_PENDING_RAS]; NUM_THREADS])]
    pub pend_ring: [[RasPendingEffect; MAX_PENDING_RAS]; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub pend_head: [usize; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub pend_count: [usize; NUM_THREADS],

    // Same-cycle push -> pop visibility via `vis = bypass` on `push_batch`.
    #[pending(vis = bypass)]
    push_batch: PendingBatch<RasPushOp, MAX_STACK_WRITES>,
    #[pending(vis = bypass)]
    pop_batch: PendingBatch<RasPopOp, MAX_STACK_WRITES>,
    #[pending]
    pending_squash: Pending<RASSquashToReq>,
    #[pending]
    commit_batch: PendingBatch<RASCommitReq, HIST_DEPTH>,

    // Early-mode pending effect updates.
    #[pending(vis = bypass)]
    pending_enq_effect: PendingBatch<RasPendingEffect, 2>,
    #[pending(vis = bypass)]
    pending_fin_effect: PendingBatch<RasPendingFinalizeReq, 2>,
    #[pending(vis = bypass)]
    pending_cancel_effect: PendingBatch<RasPendingCancelReq, 4>,
}

impl<
        const DEPTH: usize,
        const NUM_THREADS: usize,
        const HIST_DEPTH: usize,
        const CHECKPOINT_WITH_ADDR: bool,
        const MAX_STACK_WRITES: usize,
    > RAS<DEPTH, NUM_THREADS, HIST_DEPTH, CHECKPOINT_WITH_ADDR, MAX_STACK_WRITES>
{
    pub fn construct() -> Self {
        assert!(
            DEPTH.is_power_of_two(),
            "RAS depth must be a power of 2, got {DEPTH}"
        );
        assert!(
            HIST_DEPTH.is_power_of_two(),
            "RAS hist_depth must be a power of 2, got {HIST_DEPTH}"
        );
        assert!(NUM_THREADS >= 1, "RAS num_threads must be >= 1");
        let mut s = Self::cl_new();
        let mut i = 0;
        while i + 1 < HIST_DEPTH {
            s.ckpt_nxt[i] = Some(i + 1);
            i += 1;
        }
        s.ckpt_free_head = Some(0);
        s.boot = false;
        s
    }
}

#[cl_impl]
impl<
        const DEPTH: usize,
        const NUM_THREADS: usize,
        const HIST_DEPTH: usize,
        const CHECKPOINT_WITH_ADDR: bool,
        const MAX_STACK_WRITES: usize,
    > RAS<DEPTH, NUM_THREADS, HIST_DEPTH, CHECKPOINT_WITH_ADDR, MAX_STACK_WRITES>
{
    fn ckpt_reachable(&self, tid: usize, idx: usize) -> bool {
        let mut curr = self.ckpt_head[tid];
        let mut steps = 0;
        while steps < HIST_DEPTH {
            match curr {
                None => return false,
                Some(c) if c == idx => return true,
                Some(c) => curr = self.ckpt_nxt[c],
            }
            steps += 1;
        }
        false
    }

    /// Non-mutating read of the current top-of-stack return address for stage-1 lookahead.
    #[callee]
    pub fn peek_tos(&self, tid: usize) -> Option<u64> {
        if tid < NUM_THREADS && self.used[tid] > 0 {
            let pop_idx = (self.tos[tid] + DEPTH - 1) % DEPTH;
            Some(self.stack[tid][pop_idx])
        } else {
            None
        }
    }

    /// Early-mode scalar return target forwarding (RAS §4.1a).
    /// Checks youngest live pending RAS effect (including same-cycle finalizing call),
    /// then same-cycle `push_batch`, then registered `peek_tos`. Mutates nothing.
    #[callee(vis = bypass)]
    pub fn forward_return(&mut self, tid: usize) -> RasForwardResp {
        let t = tid % NUM_THREADS;
        // Compute effective pending queue after same-cycle cancels and finalizations.
        let mut eff_head = self.pend_head[t];
        let mut eff_count = self.pend_count[t];
        for c in self.pending_cancel_effect.as_slice() {
            if c.tid % NUM_THREADS == t && eff_count > 0 {
                if !c.token.valid {
                    eff_count = 0;
                } else {
                    let mut found_rel: Option<usize> = None;
                    let mut i = 0usize;
                    while i < eff_count {
                        let pos = (eff_head.wrapping_add(i)) % MAX_PENDING_RAS;
                        if self.pend_ring[t][pos].valid && self.pend_ring[t][pos].token == c.token {
                            found_rel = Some(i);
                            break;
                        }
                        i = i.wrapping_add(1);
                    }
                    if let Some(rel) = found_rel {
                        eff_count = if c.inclusive { rel } else { rel.wrapping_add(1) };
                    }
                }
            }
        }
        for fin in self.pending_fin_effect.as_slice() {
            if fin.tid % NUM_THREADS == t && eff_count > 0 {
                if self.pend_ring[t][eff_head].valid
                    && self.pend_ring[t][eff_head].token == fin.token
                {
                    eff_head = (eff_head.wrapping_add(1)) % MAX_PENDING_RAS;
                    eff_count = eff_count.wrapping_sub(1);
                }
            }
        }

        // 1. Check youngest remaining live pending effect in token order.
        if eff_count > 0 {
            let youngest_pos =
                (eff_head.wrapping_add(eff_count.wrapping_sub(1))) % MAX_PENDING_RAS;
            let eff = self.pend_ring[t][youngest_pos];
            if eff.valid {
                match eff.kind {
                    RasPendingKind::DirectCall => {
                        return RasForwardResp {
                            target: eff.return_addr,
                            valid: true,
                            hold_unresolved: false,
                            forwarded: true,
                            empty: false,
                        };
                    }
                    RasPendingKind::IndirectCall
                    | RasPendingKind::Return
                    | RasPendingKind::Unresolved => {
                        return RasForwardResp {
                            target: 0,
                            valid: false,
                            hold_unresolved: true,
                            forwarded: false,
                            empty: false,
                        };
                    }
                }
            }
        }

        // 2. Compute effective stack top after same-cycle pushes & pops.
        let mut cur_tos = self.tos[t];
        let mut cur_used = self.used[t];
        for op in self.push_batch.as_slice() {
            if op.tid == t {
                cur_tos = op.new_tos;
                cur_used = op.new_used;
            }
        }
        for op in self.pop_batch.as_slice() {
            if op.tid == t {
                cur_tos = op.new_tos;
                cur_used = cur_used.saturating_sub(1);
            }
        }

        if cur_used > 0 {
            let pop_idx = (cur_tos.wrapping_add(DEPTH).wrapping_sub(1)) % DEPTH;
            let mut addr = self.stack[t][pop_idx];
            let mut from_push = false;
            for op in self.push_batch.as_slice() {
                if op.tid == t && op.pre_tos == pop_idx {
                    addr = op.addr;
                    from_push = true;
                }
            }
            RasForwardResp {
                target: addr,
                valid: true,
                hold_unresolved: false,
                forwarded: from_push,
                empty: false,
            }
        } else {
            RasForwardResp {
                target: 0,
                valid: false,
                hold_unresolved: false,
                forwarded: false,
                empty: true,
            }
        }
    }

    /// Register a pending early-mode RAS effect at S1 admission.
    #[callee(vis = bypass)]
    pub fn enqueue_pending_effect(&mut self, eff: RasPendingEffect) {
        if eff.valid {
            self.pending_enq_effect.push(eff);
        }
    }

    /// Mark an older pending RAS effect as finalized (removes oldest matching token).
    #[callee(vis = bypass)]
    pub fn finalize_pending_effect(&mut self, req: RasPendingFinalizeReq) {
        self.pending_fin_effect.push(req);
    }

    /// Cancel pending RAS effects from `req.token` (inclusive for retry, exclusive for override).
    #[callee(vis = bypass)]
    pub fn cancel_pending_from(&mut self, req: RasPendingCancelReq) {
        self.pending_cancel_effect.push(req);
    }

    #[callee]
    pub fn checkpoint_empty_req(&self, tid: usize) -> bool {
        self.ckpt_head[tid].is_none()
    }

    #[callee]
    pub fn checkpoint_head_req(&self, tid: usize) -> Option<usize> {
        self.ckpt_head[tid]
    }

    #[callee]
    pub fn checkpoint_count(&self, tid: usize) -> usize {
        let mut cnt = 0;
        let mut curr = self.ckpt_head[tid];
        let mut steps = 0;
        while steps < HIST_DEPTH {
            match curr {
                None => break,
                Some(c) => {
                    cnt += 1;
                    curr = self.ckpt_nxt[c];
                }
            }
            steps += 1;
        }
        cnt
    }

    /// Push a return address onto the RAS and allocate a pre-push checkpoint.
    #[callee(rdy = self.ckpt_free_count > self.push_batch.len(), vis = bypass)]
    pub fn push_req(&mut self, req: RASPushReq) -> RASPushResp {
        let tid = req.tid;
        let mut cur_tos = self.tos[tid];
        let mut cur_used = self.used[tid];
        for op in self.push_batch.as_slice() {
            if op.tid == tid {
                cur_tos = op.new_tos;
                cur_used = op.new_used;
            }
        }
        let new_tos = (cur_tos + 1) % DEPTH;
        let new_used = cur_used + 1;

        // Reserve first free checkpoint slot not already reserved in push_batch.
        let mut curr = self.ckpt_free_head;
        let mut free_idx = None;
        let mut steps = 0;
        while steps < HIST_DEPTH {
            let Some(cand) = curr else {
                break;
            };
            let mut reserved = false;
            for op in self.push_batch.as_slice() {
                if op.ckpt_idx == cand {
                    reserved = true;
                }
            }
            if !reserved {
                free_idx = Some(cand);
                break;
            }
            curr = self.ckpt_nxt[cand];
            steps += 1;
        }
        let ckpt_idx = match free_idx {
            Some(idx) => idx,
            None => panic!("RAS: checkpoint SRAM full (depth={HIST_DEPTH})"),
        };

        self.push_batch.push(RasPushOp {
            tid,
            addr: req.return_addr,
            pre_tos: cur_tos,
            pre_used: cur_used,
            new_tos,
            new_used,
            ckpt_idx,
        });
        RASPushResp { bb_idx: ckpt_idx }
    }

    /// Pop the top return address (observes same-cycle pushes via `vis = bypass`).
    #[callee(rdy = self.ckpt_free_count > self.push_batch.len() + self.pop_batch.len())]
    pub fn pop_req(&mut self, req: RASPopReq) -> RASPopResp {
        let tid = req.tid;
        let mut cur_tos = self.tos[tid];
        let mut cur_used = self.used[tid];

        for op in self.push_batch.as_slice() {
            if op.tid == tid {
                cur_tos = (cur_tos + 1) % DEPTH;
                cur_used += 1;
            }
        }
        for op in self.pop_batch.as_slice() {
            if op.tid == tid {
                cur_tos = op.new_tos;
                cur_used -= 1;
            }
        }

        if cur_used == 0 {
            return RASPopResp {
                target: 0,
                empty: true,
                bb_idx: 0,
            };
        }

        let pop_idx = (cur_tos + DEPTH - 1) % DEPTH;
        // Read stack with same-cycle push bypass (newest matching push wins).
        let mut saved_addr = self.stack[tid][pop_idx];
        for op in self.push_batch.as_slice() {
            if op.tid == tid && op.pre_tos == pop_idx {
                saved_addr = op.addr;
            }
        }

        // Reserve first free checkpoint slot not in push_batch or pop_batch.
        let mut curr = self.ckpt_free_head;
        let mut free_idx = None;
        let mut steps = 0;
        while steps < HIST_DEPTH {
            let Some(cand) = curr else {
                break;
            };
            let mut reserved = false;
            for op in self.push_batch.as_slice() {
                if op.ckpt_idx == cand {
                    reserved = true;
                }
            }
            for op in self.pop_batch.as_slice() {
                if op.ckpt_idx == cand {
                    reserved = true;
                }
            }
            if !reserved {
                free_idx = Some(cand);
                break;
            }
            curr = self.ckpt_nxt[cand];
            steps += 1;
        }
        let ckpt_idx = match free_idx {
            Some(idx) => idx,
            None => panic!("RAS: checkpoint SRAM full (depth={HIST_DEPTH})"),
        };

        self.pop_batch.push(RasPopOp {
            tid,
            pre_tos: cur_tos,
            pre_used: cur_used,
            new_tos: pop_idx,
            saved_addr,
            ckpt_idx,
        });
        RASPopResp {
            target: saved_addr,
            empty: false,
            bb_idx: ckpt_idx,
        }
    }

    /// Bulk squash: restore `tos`/`used` from checkpoint `bb_idx` (or clear
    /// all checkpoints for `tid` when `bb_idx` is `None`, P3 edge).
    #[callee]
    pub fn squash_to_req(&mut self, req: RASSquashToReq) {
        if req.valid {
            self.pending_squash.set(req);
        }
    }

    /// Release oldest checkpoint for `tid` on branch commit.
    #[callee]
    pub fn commit_req(&mut self, req: RASCommitReq) {
        if req.valid {
            self.commit_batch.push(req);
        }
    }

    #[commit]
    pub fn commit(&mut self) {
        if self.boot {
            let mut i = 0;
            while i < HIST_DEPTH {
                self.ckpt_nxt[i] = if i + 1 < HIST_DEPTH {
                    Some(i + 1)
                } else {
                    None
                };
                self.ckpt_data[i] = RAS_CHKPT_EMPTY;
                i += 1;
            }
            let mut t = 0;
            while t < NUM_THREADS {
                self.ckpt_head[t] = None;
                self.ckpt_tail[t] = None;
                self.tos[t] = 0;
                self.used[t] = 0;
                self.pend_head[t] = 0;
                self.pend_count[t] = 0;
                t += 1;
            }
            self.ckpt_free_head = Some(0);
            self.ckpt_free_count = HIST_DEPTH;
            self.boot = false;
        }

        // 1. Apply buffered pushes (stack write, tos/used update, checkpoint alloc).
        for op in self.push_batch.drain() {
            assert!(
                Some(op.ckpt_idx) == self.ckpt_free_head,
                "RAS push alloc mismatch: free_head={:?}, got {}",
                self.ckpt_free_head,
                op.ckpt_idx
            );
            self.ckpt_free_head = self.ckpt_nxt[op.ckpt_idx];
            self.ckpt_free_count -= 1;
            self.ckpt_data[op.ckpt_idx] = RASChkptEntry {
                valid: true,
                tid: op.tid,
                tos: op.pre_tos,
                used: op.pre_used,
                pushed: true,
                popped: false,
                saved_tos_addr: 0,
            };
            self.ckpt_nxt[op.ckpt_idx] = None;
            match self.ckpt_tail[op.tid] {
                Some(tail) => self.ckpt_nxt[tail] = Some(op.ckpt_idx),
                None => self.ckpt_head[op.tid] = Some(op.ckpt_idx),
            }
            self.ckpt_tail[op.tid] = Some(op.ckpt_idx);

            self.stack[op.tid][op.pre_tos] = op.addr;
            self.tos[op.tid] = op.new_tos;
            self.used[op.tid] = op.new_used;
        }

        // 2. Apply buffered pops (tos/used update, checkpoint alloc).
        for op in self.pop_batch.drain() {
            assert!(
                Some(op.ckpt_idx) == self.ckpt_free_head,
                "RAS pop alloc mismatch: free_head={:?}, got {}",
                self.ckpt_free_head,
                op.ckpt_idx
            );
            self.ckpt_free_head = self.ckpt_nxt[op.ckpt_idx];
            self.ckpt_free_count -= 1;
            self.ckpt_data[op.ckpt_idx] = RASChkptEntry {
                valid: true,
                tid: op.tid,
                tos: op.pre_tos,
                used: op.pre_used,
                pushed: false,
                popped: true,
                saved_tos_addr: if CHECKPOINT_WITH_ADDR {
                    op.saved_addr
                } else {
                    0
                },
            };
            self.ckpt_nxt[op.ckpt_idx] = None;
            match self.ckpt_tail[op.tid] {
                Some(tail) => self.ckpt_nxt[tail] = Some(op.ckpt_idx),
                None => self.ckpt_head[op.tid] = Some(op.ckpt_idx),
            }
            self.ckpt_tail[op.tid] = Some(op.ckpt_idx);

            self.tos[op.tid] = op.new_tos;
            self.used[op.tid] -= 1;
        }

        // 3. Apply buffered squash_to (restore tos/used + O(1) checkpoint truncation + clear pending effects).
        let mut squashed_tid = [false; NUM_THREADS];
        if let Some(sq) = self.pending_squash.try_consume() {
            let tid = sq.tid;
            squashed_tid[tid] = true;
            // External squash clears all early-mode pending RAS effects for this thread.
            let mut k = 0usize;
            while k < MAX_PENDING_RAS {
                self.pend_ring[tid][k] = RAS_PENDING_EFFECT_EMPTY;
                k = k.wrapping_add(1);
            }
            self.pend_head[tid] = 0;
            self.pend_count[tid] = 0;

            match sq.bb_idx {
                None => {
                    // P3 invalid-anchor edge: clear the thread's entire checkpoint list.
                    let mut curr = self.ckpt_head[tid];
                    let mut steps = 0;
                    while steps < HIST_DEPTH {
                        let Some(entry) = curr else {
                            break;
                        };
                        curr = self.ckpt_nxt[entry];
                        self.ckpt_nxt[entry] = self.ckpt_free_head;
                        self.ckpt_free_head = Some(entry);
                        self.ckpt_free_count += 1;
                        self.ckpt_data[entry] = RAS_CHKPT_EMPTY;
                        steps += 1;
                    }
                    self.ckpt_head[tid] = None;
                    self.ckpt_tail[tid] = None;
                }
                Some(anchor) => {
                    if anchor < HIST_DEPTH {
                        let entry = self.ckpt_data[anchor];
                        if entry.valid {
                            self.tos[tid] = entry.tos;
                            self.used[tid] = entry.used;
                        }
                        if self.ckpt_head[tid].is_some() && self.ckpt_reachable(tid, anchor) {
                            let saved_next = self.ckpt_nxt[anchor];
                            if saved_next.is_some() {
                                let old_tail = self.ckpt_tail[tid].unwrap();
                                let mut freed = 0;
                                let mut curr = saved_next;
                                let mut steps = 0;
                                while steps < HIST_DEPTH {
                                    match curr {
                                        None => break,
                                        Some(c) => {
                                            freed += 1;
                                            curr = self.ckpt_nxt[c];
                                        }
                                    }
                                    steps += 1;
                                }
                                self.ckpt_tail[tid] = Some(anchor);
                                self.ckpt_nxt[anchor] = None;
                                self.ckpt_nxt[old_tail] = self.ckpt_free_head;
                                self.ckpt_free_head = saved_next;
                                self.ckpt_free_count += freed;
                            }
                        }
                    }
                }
            }
        }

        // 4. Apply buffered commits (release_head).
        for req in self.commit_batch.drain() {
            let tid = req.tid;
            if let Some(old) = self.ckpt_head[tid] {
                self.ckpt_head[tid] = self.ckpt_nxt[old];
                self.ckpt_nxt[old] = self.ckpt_free_head;
                self.ckpt_free_head = Some(old);
                self.ckpt_free_count += 1;
                self.ckpt_data[old] = RAS_CHKPT_EMPTY;
                if self.ckpt_head[tid].is_none() {
                    self.ckpt_tail[tid] = None;
                }
            }
        }

        // 5. Early-mode pending RAS effect lifecycle: cancel -> finalize -> enqueue.
        for c in self.pending_cancel_effect.drain() {
            let t = c.tid % NUM_THREADS;
            if !squashed_tid[t] && self.pend_count[t] > 0 {
                if !c.token.valid {
                    // Invalid token clears all pending RAS effects for this thread (retry/void).
                    let mut k = 0usize;
                    while k < MAX_PENDING_RAS {
                        self.pend_ring[t][k] = RAS_PENDING_EFFECT_EMPTY;
                        k = k.wrapping_add(1);
                    }
                    self.pend_head[t] = 0;
                    self.pend_count[t] = 0;
                } else {
                    let mut found_rel: Option<usize> = None;
                    let mut i = 0usize;
                    while i < self.pend_count[t] {
                        let pos = (self.pend_head[t].wrapping_add(i)) % MAX_PENDING_RAS;
                        if self.pend_ring[t][pos].valid && self.pend_ring[t][pos].token == c.token {
                            found_rel = Some(i);
                            break;
                        }
                        i = i.wrapping_add(1);
                    }
                    if let Some(rel) = found_rel {
                        let keep = if c.inclusive { rel } else { rel.wrapping_add(1) };
                        let mut d = keep;
                        while d < self.pend_count[t] {
                            let pos = (self.pend_head[t].wrapping_add(d)) % MAX_PENDING_RAS;
                            self.pend_ring[t][pos] = RAS_PENDING_EFFECT_EMPTY;
                            d = d.wrapping_add(1);
                        }
                        self.pend_count[t] = keep;
                    }
                }
            }
        }

        for fin in self.pending_fin_effect.drain() {
            let t = fin.tid % NUM_THREADS;
            if !squashed_tid[t] && self.pend_count[t] > 0 {
                let h = self.pend_head[t];
                if self.pend_ring[t][h].valid && self.pend_ring[t][h].token == fin.token {
                    self.pend_ring[t][h] = RAS_PENDING_EFFECT_EMPTY;
                    self.pend_head[t] = (h.wrapping_add(1)) % MAX_PENDING_RAS;
                    self.pend_count[t] = self.pend_count[t].wrapping_sub(1);
                }
            }
        }

        for eff in self.pending_enq_effect.drain() {
            let t = eff.tid % NUM_THREADS;
            if !squashed_tid[t] && self.pend_count[t] < MAX_PENDING_RAS {
                let pos = (self.pend_head[t].wrapping_add(self.pend_count[t])) % MAX_PENDING_RAS;
                self.pend_ring[t][pos] = eff;
                self.pend_count[t] = self.pend_count[t].wrapping_add(1);
            }
        }
    }
}
