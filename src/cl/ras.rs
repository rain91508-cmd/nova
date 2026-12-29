//! RAS: Return Address Stack with checkpoint-based speculative update and
//! O(1) linked-list rollback, converted from `ras_cl.py`.
//!
//! Timing & ordering:
//! - `push_req` (`vis = bypass`) reserves a checkpoint slot and buffers the
//!   push; same-cycle `pop_req` observes buffered pushes (`push_req < pop_req`)
//!   and reads same-cycle pushed return addresses.
//! - `squash_to_req` (`None` = P3 invalid anchor -> clear whole list;
//!   `Some(bb_idx)` -> restore `tos`/`used` from checkpoint and splice younger
//!   checkpoints back to the free list) and `commit_req` (`release_head`)
//!   commit at `#[commit]` in `push -> pop -> squash_to -> commit` order.

use crate::cl::params::{MAX_BPU_HISTORY_DEPTH, MAX_THREADS, RAS_DEPTH};
use crate::cl::types::{
    RASChkptEntry, RASCommitReq, RASPopReq, RASPopResp, RASPushReq, RASPushResp, RASSquashToReq,
    RAS_CHKPT_EMPTY,
};
use ratchet::{cl_component, cl_impl, ClTrace, Pending, PendingBatch};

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

    // Same-cycle push -> pop visibility via `vis = bypass` on `push_batch`.
    #[pending(vis = bypass)]
    push_batch: PendingBatch<RasPushOp, MAX_STACK_WRITES>,
    #[pending]
    pop_batch: PendingBatch<RasPopOp, MAX_STACK_WRITES>,
    #[pending]
    pending_squash: Pending<RASSquashToReq>,
    #[pending]
    commit_batch: PendingBatch<RASCommitReq, HIST_DEPTH>,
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

        // 3. Apply buffered squash_to (restore tos/used + O(1) checkpoint truncation).
        if let Some(sq) = self.pending_squash.try_consume() {
            let tid = sq.tid;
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
    }
}
