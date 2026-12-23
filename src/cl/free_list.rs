//! FreeList: per-class circular FIFO free pool for physical registers,
//! converted from `free_list_cl.py`.
//!
//! Manages the 8 renameable register classes (Int, Float, Vec, VecElem,
//! VecPred, Mat, CC, FFlags). Pure FIFO (no checkpoints; ADR 0006).
//!
//! Timing:
//! - `alloc_req`: reads committed `head` and `count`, computes virtual
//!   head advancement locally, returns `RenameFreeListResp` combinationally,
//!   and buffers successful allocations in `pending_alloc` for `#[commit]`.
//!   Does not see same-cycle `free_req` (no bypass, Spec §5.2).
//! - `free_req`: buffers freed registers in `pending_free` for `#[commit]`.
//! - `clear_alloc`: sets `pending_clear_alloc` to discard this cycle's
//!   pending allocations (dispatch-failure recovery); `free_req` still
//!   applies.
//! - `#[commit]`: applies frees and (if not cleared) allocs with a single
//!   unified `count[c] = count[c] + num_pushes[c] - num_pops[c]` update
//!   (Bug Fix C1), then asserts no duplicate `flat_index` exists in any
//!   class that received frees (double-free guard).

use crate::cl::params::{ALLOC_WIDTH, NUM_PHYS_INT_REGS, NUM_RENAMEABLE_CLASSES};
use crate::cl::types::{
    CommitFreeListReq, PhysRegId, RenameFreeListReq, RenameFreeListResp, PHYS_REG_ZERO,
};
use ratchet::{cl_component, cl_impl, ClTrace, Pending};

/// Buffered successful allocation slots from `alloc_req`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PendingAlloc<const W: usize> {
    pub valid: [bool; W],
    pub reg_class: [usize; W],
}

#[cl_component]
pub struct FreeList<const MAX_PHYS_REGS: usize = NUM_PHYS_INT_REGS, const W: usize = ALLOC_WIDTH> {
    #[state(default = [[PHYS_REG_ZERO; MAX_PHYS_REGS]; NUM_RENAMEABLE_CLASSES])]
    free_list: [[PhysRegId; MAX_PHYS_REGS]; NUM_RENAMEABLE_CLASSES],
    #[state(default = [0; NUM_RENAMEABLE_CLASSES])]
    head: [usize; NUM_RENAMEABLE_CLASSES],
    #[state(default = [0; NUM_RENAMEABLE_CLASSES])]
    tail: [usize; NUM_RENAMEABLE_CLASSES],
    #[state(default = [0; NUM_RENAMEABLE_CLASSES])]
    count: [usize; NUM_RENAMEABLE_CLASSES],
    /// True only between a reset tick and the next COMMIT, which installs
    /// the config-derived initial FIFO contents, heads, tails, and counts.
    #[state(default = true)]
    boot: bool,

    #[pending]
    pending_alloc: Pending<PendingAlloc<W>>,
    #[pending]
    pending_free: Pending<CommitFreeListReq<W>>,
    #[pending]
    pending_clear_alloc: Pending<()>,

    /// Construct-time per-class pool sizes (`<= MAX_PHYS_REGS`).
    pub num_phys_regs: [usize; NUM_RENAMEABLE_CLASSES],
    /// Construct-time initial architectural registers consumed by RenameMap.
    pub init_consumed: [usize; NUM_RENAMEABLE_CLASSES],
}

impl<const MAX_PHYS_REGS: usize, const W: usize> FreeList<MAX_PHYS_REGS, W> {
    pub fn construct(
        num_phys_regs: [usize; NUM_RENAMEABLE_CLASSES],
        init_consumed: [usize; NUM_RENAMEABLE_CLASSES],
    ) -> Self {
        let mut c = 0;
        while c < NUM_RENAMEABLE_CLASSES {
            assert!(
                num_phys_regs[c] <= MAX_PHYS_REGS,
                "FreeList: class {c} size {} exceeds MAX_PHYS_REGS={MAX_PHYS_REGS}",
                num_phys_regs[c]
            );
            assert!(
                init_consumed[c] <= num_phys_regs[c],
                "FreeList: class {c} init_consumed {} exceeds size {}",
                init_consumed[c],
                num_phys_regs[c]
            );
            c += 1;
        }
        let mut s = Self::cl_new(num_phys_regs, init_consumed);
        let mut flat_offset = 0usize;
        let mut c = 0;
        while c < NUM_RENAMEABLE_CLASSES {
            let n = num_phys_regs[c];
            let mut i = 0;
            while i < n {
                s.free_list[c][i] = PhysRegId {
                    reg_class: c,
                    index: i,
                    flat_index: flat_offset + i,
                };
                i += 1;
            }
            s.head[c] = init_consumed[c];
            s.tail[c] = n;
            s.count[c] = n - init_consumed[c];
            flat_offset += n;
            c += 1;
        }
        s.boot = false;
        s
    }
}

#[cl_impl]
impl<const MAX_PHYS_REGS: usize, const W: usize> FreeList<MAX_PHYS_REGS, W> {
    /// Combinational allocation against committed state (Spec §4.1).
    /// Returns allocated `PhysRegId`s and post-alloc `empty` flags; buffers
    /// successful pops for the next COMMIT.
    #[callee]
    pub fn alloc_req(&mut self, req: RenameFreeListReq<W>) -> RenameFreeListResp<W> {
        let mut resp = RenameFreeListResp {
            valid: [false; W],
            phys_reg: [PHYS_REG_ZERO; W],
            empty: [false; NUM_RENAMEABLE_CLASSES],
        };
        let mut buf = PendingAlloc {
            valid: [false; W],
            reg_class: [0; W],
        };

        let mut virtual_head = self.head;
        let mut available = self.count;

        let mut i = 0;
        while i < W {
            if req.valid[i] {
                let c = req.reg_class[i];
                if c < NUM_RENAMEABLE_CLASSES && available[c] > 0 {
                    let n = self.num_phys_regs[c];
                    let depth = if n > 0 { n } else { 1 };
                    let h = virtual_head[c] % depth;
                    resp.valid[i] = true;
                    resp.phys_reg[i] = self.free_list[c][h];
                    virtual_head[c] = (h + 1) % depth;
                    available[c] -= 1;
                    buf.valid[i] = true;
                    buf.reg_class[i] = c;
                }
            }
            i += 1;
        }

        let mut c = 0;
        while c < NUM_RENAMEABLE_CLASSES {
            resp.empty[c] = available[c] == 0;
            c += 1;
        }

        self.pending_alloc.set(buf);
        resp
    }

    /// Buffer register reclamation requests from Commit (Spec §4.2).
    #[callee]
    pub fn free_req(&mut self, req: CommitFreeListReq<W>) {
        self.pending_free.set(req);
    }

    /// Discard this cycle's pending allocations (dispatch-failure recovery).
    /// Derived `rdy()` is true iff not already pending clear.
    #[callee]
    pub fn clear_alloc(&mut self) {
        self.pending_clear_alloc.set(());
    }

    // ---- Query callees (committed state) ----

    #[callee]
    pub fn get_count(&self, c: usize) -> usize {
        self.count[c]
    }

    #[callee]
    pub fn get_head(&self, c: usize) -> usize {
        self.head[c]
    }

    #[callee]
    pub fn get_tail(&self, c: usize) -> usize {
        self.tail[c]
    }

    #[callee]
    pub fn is_empty(&self, c: usize) -> bool {
        self.count[c] == 0
    }

    #[callee]
    pub fn get_free_list_entry(&self, c: usize, idx: usize) -> PhysRegId {
        self.free_list[c][idx]
    }

    #[commit]
    pub fn commit(&mut self) {
        if self.boot {
            let mut flat_offset = 0usize;
            let mut c = 0;
            while c < NUM_RENAMEABLE_CLASSES {
                let n = self.num_phys_regs[c];
                let mut i = 0;
                while i < MAX_PHYS_REGS {
                    if i < n {
                        self.free_list[c][i] = PhysRegId {
                            reg_class: c,
                            index: i,
                            flat_index: flat_offset + i,
                        };
                    } else {
                        self.free_list[c][i] = PHYS_REG_ZERO;
                    }
                    i += 1;
                }
                self.head[c] = self.init_consumed[c];
                self.tail[c] = n;
                self.count[c] = n - self.init_consumed[c];
                flat_offset += n;
                c += 1;
            }
            self.boot = false;
        }

        let clear_alloc = self.pending_clear_alloc.try_consume().is_some();
        let alloc_opt = self.pending_alloc.try_consume();
        let free_opt = self.pending_free.try_consume();

        let mut num_pushes = [0usize; NUM_RENAMEABLE_CLASSES];
        let mut num_pops = [0usize; NUM_RENAMEABLE_CLASSES];

        // Step A: apply frees (push to tail, count pushes per class).
        if let Some(free_req) = free_opt {
            let mut i = 0;
            while i < W {
                if free_req.valid[i] {
                    let reg = free_req.phys_reg[i];
                    let c = reg.reg_class;
                    if c < NUM_RENAMEABLE_CLASSES && self.num_phys_regs[c] > 0 {
                        let depth = self.num_phys_regs[c];
                        let t = self.tail[c] % depth;
                        self.free_list[c][t] = reg;
                        self.tail[c] = (t + 1) % depth;
                        num_pushes[c] += 1;
                    }
                }
                i += 1;
            }
        }

        // Step B: apply allocations unless discarded by clear_alloc.
        if !clear_alloc {
            if let Some(alloc_buf) = alloc_opt {
                let mut i = 0;
                while i < W {
                    if alloc_buf.valid[i] {
                        let c = alloc_buf.reg_class[i];
                        if c < NUM_RENAMEABLE_CLASSES && self.count[c] > 0 {
                            let depth = self.num_phys_regs[c];
                            self.head[c] = (self.head[c] + 1) % depth;
                            num_pops[c] += 1;
                        }
                    }
                    i += 1;
                }
            }
        }

        // Step C: single unified count update per class (Bug Fix C1).
        let mut c = 0;
        while c < NUM_RENAMEABLE_CLASSES {
            self.count[c] = self.count[c] + num_pushes[c] - num_pops[c];
            c += 1;
        }

        // Double-free guard: verify no duplicate flat_index in any class
        // that received frees this cycle.
        let mut c = 0;
        while c < NUM_RENAMEABLE_CLASSES {
            if num_pushes[c] > 0 && self.count[c] > 1 {
                let depth = self.num_phys_regs[c];
                let cnt = self.count[c];
                let h = self.head[c];
                let mut a = 0;
                while a < cnt {
                    let fi_a = self.free_list[c][(h + a) % depth].flat_index;
                    let mut b = a + 1;
                    while b < cnt {
                        let fi_b = self.free_list[c][(h + b) % depth].flat_index;
                        assert!(
                            fi_a != fi_b,
                            "FreeList DOUBLE-FREE DETECTED: flat_index={} appears twice in class {}",
                            fi_a,
                            c
                        );
                        b += 1;
                    }
                    a += 1;
                }
            }
            c += 1;
        }
    }
}
