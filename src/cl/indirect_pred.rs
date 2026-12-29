//! SimpleIndirectPredictor: set-associative indirect branch target cache
//! with GHR + path history and O(1) linked-list checkpoint rollback,
//! converted from `indirect_pred_cl.py`.

use crate::cl::params::{MAX_BPU_HISTORY_DEPTH, MAX_THREADS};
use crate::cl::types::{
    IPredChkptEntry, IPredCommitReq, IPredCorrectReq, IPredLookupReq, IPredLookupResp,
    IPredSpecUpdateReq, IPredSquashToReq, IPredTargetEntry, IPRED_CHKPT_EMPTY, IPRED_TARGET_EMPTY,
};
use ratchet::{cl_component, cl_impl, ClTrace, Pending, PendingBatch};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct IPredLookupAlloc {
    tid: usize,
    ckpt_idx: usize,
    ghr: u64,
    path_hist: u64,
}

#[cl_component]
pub struct SimpleIndirectPredictor<
    const NUM_SETS: usize = 64,
    const ASSOC: usize = 4,
    const NUM_THREADS: usize = MAX_THREADS,
    const HIST_DEPTH: usize = MAX_BPU_HISTORY_DEPTH,
> {
    // Target cache + per-set LRU age counters (0 = MRU).
    #[state(default = [[IPRED_TARGET_EMPTY; ASSOC]; NUM_SETS])]
    pub target_cache: [[IPredTargetEntry; ASSOC]; NUM_SETS],
    #[state(default = [[0; ASSOC]; NUM_SETS])]
    pub lru: [[usize; ASSOC]; NUM_SETS],

    // Per-thread GHR and compressed path history.
    #[state(default = [0; NUM_THREADS])]
    pub ghr: [u64; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub path_hist: [u64; NUM_THREADS],

    // Embedded checkpoint linked-list SRAM (StorageManager squash-at-idx mode).
    #[state(default = [IPRED_CHKPT_EMPTY; HIST_DEPTH])]
    pub ckpt_data: [IPredChkptEntry; HIST_DEPTH],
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

    // Pending buffers.
    #[pending]
    lookup_allocs: PendingBatch<IPredLookupAlloc, 8>,
    #[pending]
    pending_spec_update: Pending<IPredSpecUpdateReq>,
    #[pending]
    pending_correct: Pending<IPredCorrectReq>,
    #[pending]
    pending_squash_to: Pending<IPredSquashToReq>,
    #[pending]
    pending_commit: Pending<IPredCommitReq>,

    // Construct-time geometry masks (read-only).
    pub inst_shift: u32,
    pub log2_num_sets: u32,
    pub index_mask: u64,
    pub tag_mask: u64,
    pub ghr_mask: u64,
    pub path_hist_mask: u64,
}

impl<const NUM_SETS: usize, const ASSOC: usize, const NUM_THREADS: usize, const HIST_DEPTH: usize>
    SimpleIndirectPredictor<NUM_SETS, ASSOC, NUM_THREADS, HIST_DEPTH>
{
    pub fn construct(
        tag_bits: u32,
        ghr_width: u32,
        path_hist_width: u32,
        inst_shift: u32,
    ) -> Self {
        assert!(
            NUM_SETS.is_power_of_two(),
            "SimpleIndirectPredictor: NUM_SETS ({NUM_SETS}) must be a power of 2"
        );
        assert!(ASSOC >= 1, "SimpleIndirectPredictor: ASSOC must be >= 1");
        assert!(
            HIST_DEPTH.is_power_of_two(),
            "SimpleIndirectPredictor: HIST_DEPTH ({HIST_DEPTH}) must be a power of 2"
        );
        assert!(NUM_THREADS >= 1);
        let log2_num_sets = NUM_SETS.trailing_zeros();
        let index_mask = (NUM_SETS - 1) as u64;
        let tag_mask = if tag_bits >= 64 {
            u64::MAX
        } else {
            (1u64.wrapping_shl(tag_bits)).wrapping_sub(1)
        };
        let ghr_mask = if ghr_width >= 64 {
            u64::MAX
        } else {
            (1u64.wrapping_shl(ghr_width)).wrapping_sub(1)
        };
        let path_hist_mask = if path_hist_width >= 64 {
            u64::MAX
        } else {
            (1u64.wrapping_shl(path_hist_width)).wrapping_sub(1)
        };
        let mut s = Self::cl_new(
            inst_shift,
            log2_num_sets,
            index_mask,
            tag_mask,
            ghr_mask,
            path_hist_mask,
        );
        let mut set_idx = 0;
        while set_idx < NUM_SETS {
            let mut w = 0;
            while w < ASSOC {
                s.lru[set_idx][w] = w;
                w += 1;
            }
            set_idx += 1;
        }
        let mut i = 0;
        while i + 1 < HIST_DEPTH {
            s.ckpt_nxt[i] = Some(i + 1);
            i += 1;
        }
        s.ckpt_free_head = Some(0);
        s.boot = false;
        s
    }

    pub fn construct_default() -> Self {
        Self::construct(12, 20, 12, 2)
    }
}

#[cl_impl]
impl<const NUM_SETS: usize, const ASSOC: usize, const NUM_THREADS: usize, const HIST_DEPTH: usize>
    SimpleIndirectPredictor<NUM_SETS, ASSOC, NUM_THREADS, HIST_DEPTH>
{
    fn compute_index(&self, pc: u64, tid: usize) -> usize {
        let shifted_pc = pc.wrapping_shr(self.inst_shift);
        ((shifted_pc ^ self.ghr[tid] ^ (self.path_hist[tid] & self.index_mask)) & self.index_mask)
            as usize
    }

    fn compute_tag(&self, pc: u64) -> u64 {
        pc.wrapping_shr(self.inst_shift) & self.tag_mask
    }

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

    /// Non-mutating target lookup for multi-cycle Stage 1 lookahead (allocates no checkpoint).
    #[callee]
    pub fn peek_lookup(&self, req: IPredLookupReq) -> IPredLookupResp {
        if !req.valid || req.tid >= NUM_THREADS {
            return IPredLookupResp {
                hit: false,
                target: 0,
                bb_idx: 0,
            };
        }
        let tid = req.tid;
        let set_idx = self.compute_index(req.pc, tid);
        let tag = self.compute_tag(req.pc);
        let mut w = 0;
        while w < ASSOC {
            let entry = self.target_cache[set_idx][w];
            if entry.valid && entry.tag == tag {
                return IPredLookupResp {
                    hit: true,
                    target: entry.target,
                    bb_idx: 0,
                };
            }
            w += 1;
        }
        IPredLookupResp {
            hit: false,
            target: 0,
            bb_idx: 0,
        }
    }

    /// Combinational lookup + checkpoint allocation.
    #[callee(rdy = self.ckpt_free_count > self.lookup_allocs.len())]
    pub fn lookup_req(&mut self, req: IPredLookupReq) -> IPredLookupResp {
        if !req.valid {
            return IPredLookupResp {
                hit: false,
                target: 0,
                bb_idx: 0,
            };
        }
        let tid = req.tid;
        let set_idx = self.compute_index(req.pc, tid);
        let tag = self.compute_tag(req.pc);

        let mut hit = false;
        let mut target = 0u64;
        let mut w = 0;
        while w < ASSOC {
            let entry = self.target_cache[set_idx][w];
            if entry.valid && entry.tag == tag {
                hit = true;
                target = entry.target;
                break;
            }
            w += 1;
        }

        // Reserve first free checkpoint slot not already reserved this cycle.
        let mut curr = self.ckpt_free_head;
        let mut free_idx = None;
        let mut steps = 0;
        while steps < HIST_DEPTH {
            let Some(cand) = curr else {
                break;
            };
            let mut reserved = false;
            for op in self.lookup_allocs.as_slice() {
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
            None => panic!("SimpleIndirectPredictor: checkpoint SRAM full (depth={HIST_DEPTH})"),
        };

        self.lookup_allocs.push(IPredLookupAlloc {
            tid,
            ckpt_idx,
            ghr: self.ghr[tid],
            path_hist: self.path_hist[tid],
        });
        IPredLookupResp {
            hit,
            target,
            bb_idx: ckpt_idx,
        }
    }

    #[callee]
    pub fn spec_update_req(&mut self, req: IPredSpecUpdateReq) {
        if req.valid {
            self.pending_spec_update.set(req);
        }
    }

    #[callee]
    pub fn correct_req(&mut self, req: IPredCorrectReq) {
        if req.valid {
            self.pending_correct.set(req);
        }
    }

    #[callee]
    pub fn squash_to_req(&mut self, req: IPredSquashToReq) {
        if req.valid {
            self.pending_squash_to.set(req);
        }
    }

    #[callee]
    pub fn commit_req(&mut self, req: IPredCommitReq) {
        if req.valid {
            self.pending_commit.set(req);
        }
    }

    #[commit]
    pub fn commit(&mut self) {
        if self.boot {
            let mut s = 0;
            while s < NUM_SETS {
                let mut w = 0;
                while w < ASSOC {
                    self.target_cache[s][w] = IPRED_TARGET_EMPTY;
                    self.lru[s][w] = w;
                    w += 1;
                }
                s += 1;
            }
            let mut i = 0;
            while i < HIST_DEPTH {
                self.ckpt_nxt[i] = if i + 1 < HIST_DEPTH {
                    Some(i + 1)
                } else {
                    None
                };
                self.ckpt_data[i] = IPRED_CHKPT_EMPTY;
                i += 1;
            }
            let mut t = 0;
            while t < NUM_THREADS {
                self.ghr[t] = 0;
                self.path_hist[t] = 0;
                self.ckpt_head[t] = None;
                self.ckpt_tail[t] = None;
                t += 1;
            }
            self.ckpt_free_head = Some(0);
            self.ckpt_free_count = HIST_DEPTH;
            self.boot = false;
        }

        // 1. Apply buffered lookup checkpoint allocations.
        for op in self.lookup_allocs.drain() {
            assert!(
                Some(op.ckpt_idx) == self.ckpt_free_head,
                "IPred alloc mismatch: free_head={:?}, got {}",
                self.ckpt_free_head,
                op.ckpt_idx
            );
            self.ckpt_free_head = self.ckpt_nxt[op.ckpt_idx];
            self.ckpt_free_count -= 1;
            self.ckpt_data[op.ckpt_idx] = IPredChkptEntry {
                valid: true,
                tid: op.tid,
                ghr: op.ghr,
                path_hist: op.path_hist,
            };
            self.ckpt_nxt[op.ckpt_idx] = None;
            match self.ckpt_tail[op.tid] {
                Some(tail) => self.ckpt_nxt[tail] = Some(op.ckpt_idx),
                None => self.ckpt_head[op.tid] = Some(op.ckpt_idx),
            }
            self.ckpt_tail[op.tid] = Some(op.ckpt_idx);
        }

        let mut next_ghr = self.ghr;
        let mut next_path_hist = self.path_hist;

        // 2. Apply speculative history update.
        if let Some(req) = self.pending_spec_update.try_consume() {
            let tid = req.tid;
            let bit = if req.taken { 1u64 } else { 0u64 };
            next_ghr[tid] = (self.ghr[tid].wrapping_shl(1) | bit) & self.ghr_mask;
            next_path_hist[tid] = (self.path_hist[tid].wrapping_shl(self.log2_num_sets)
                | (req.target & self.index_mask))
                & self.path_hist_mask;
        }

        // 3. Apply corrective update (restore checkpoint, truncate younger, install target).
        if let Some(req) = self.pending_correct.try_consume() {
            let tid = req.tid;
            let hist_idx = req.bb_idx;
            let ckpt = self.ckpt_data[hist_idx];

            // Truncate strictly younger checkpoints.
            if hist_idx < HIST_DEPTH
                && self.ckpt_head[tid].is_some()
                && self.ckpt_reachable(tid, hist_idx)
            {
                let saved_next = self.ckpt_nxt[hist_idx];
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
                    self.ckpt_tail[tid] = Some(hist_idx);
                    self.ckpt_nxt[hist_idx] = None;
                    self.ckpt_nxt[old_tail] = self.ckpt_free_head;
                    self.ckpt_free_head = saved_next;
                    self.ckpt_free_count += freed;
                }
            }

            if req.taken {
                next_ghr[tid] = (ckpt.ghr.wrapping_shl(1) | 1) & self.ghr_mask;
                next_path_hist[tid] = (ckpt.path_hist.wrapping_shl(self.log2_num_sets)
                    | (req.target & self.index_mask))
                    & self.path_hist_mask;
            } else {
                next_ghr[tid] = ckpt.ghr;
                next_path_hist[tid] = ckpt.path_hist;
            }

            // Install target in target_cache using pre-update (committed) index.
            let set_idx = self.compute_index(req.pc, tid);
            let tag = self.compute_tag(req.pc);
            let mut chosen_way = None;
            let mut w = 0;
            while w < ASSOC {
                let entry = self.target_cache[set_idx][w];
                if entry.valid && entry.tag == tag {
                    chosen_way = Some(w);
                    break;
                }
                w += 1;
            }
            if chosen_way.is_none() {
                let mut w = 0;
                while w < ASSOC {
                    if !self.target_cache[set_idx][w].valid {
                        chosen_way = Some(w);
                        break;
                    }
                    w += 1;
                }
            }
            let way = match chosen_way {
                Some(w) => w,
                None => {
                    let mut lru_way = 0;
                    let mut max_lru = self.lru[set_idx][0];
                    let mut w = 1;
                    while w < ASSOC {
                        if self.lru[set_idx][w] > max_lru {
                            max_lru = self.lru[set_idx][w];
                            lru_way = w;
                        }
                        w += 1;
                    }
                    lru_way
                }
            };
            self.target_cache[set_idx][way] = IPredTargetEntry {
                valid: true,
                tag,
                target: req.target,
            };
            let mut w = 0;
            while w < ASSOC {
                if w == way {
                    self.lru[set_idx][w] = 0;
                } else {
                    self.lru[set_idx][w] += 1;
                }
                w += 1;
            }
        }

        // 4. Apply bulk squash_to (P3 None -> clear all; Some(idx) -> restore + truncate).
        if let Some(sq) = self.pending_squash_to.try_consume() {
            let tid = sq.tid;
            match sq.bb_idx {
                None => {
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
                        self.ckpt_data[entry] = IPRED_CHKPT_EMPTY;
                        steps += 1;
                    }
                    self.ckpt_head[tid] = None;
                    self.ckpt_tail[tid] = None;
                }
                Some(anchor) => {
                    if anchor < HIST_DEPTH {
                        let ckpt = self.ckpt_data[anchor];
                        if ckpt.valid {
                            next_ghr[tid] = ckpt.ghr;
                            next_path_hist[tid] = ckpt.path_hist;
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

        // 5. Apply commit (release_head).
        if let Some(req) = self.pending_commit.try_consume() {
            let tid = req.tid;
            if let Some(old) = self.ckpt_head[tid] {
                self.ckpt_head[tid] = self.ckpt_nxt[old];
                self.ckpt_nxt[old] = self.ckpt_free_head;
                self.ckpt_free_head = Some(old);
                self.ckpt_free_count += 1;
                self.ckpt_data[old] = IPRED_CHKPT_EMPTY;
                if self.ckpt_head[tid].is_none() {
                    self.ckpt_tail[tid] = None;
                }
            }
        }

        self.ghr = next_ghr;
        self.path_hist = next_path_hist;
    }
}
