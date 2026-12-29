//! Scoreboard: centralized physical-register readiness & producer tracker,
//! converted from `scoreboard_cl.py`.
//!
//! Holds one ready bit (`reg_scoreboard`) and one producer IQ global ID
//! (`producer_id`, ADR 0033) per physical register. Thread-agnostic.
//!
//! Timing & bypass:
//! - `unset_req`, `set_req`, and `set_producer` use `vis = bypass`, so
//!   same-cycle `query_req`, `insert_ready`, and `get_producer` observe
//!   squash-set, intra-group RAW unset, and same-cycle producer writes.
//! - `wb_set_req` (FUPool) and `wb_set_req_from_lsq` (LSQ) do NOT bypass
//!   into `query_req` (Spec §3.4). Each routes to its register class's
//!   production-peak budget (ADR-0057 §7) and panics on peak overflow.
//! - `#[commit]` applies `pending_set_producer` first, then arbitrates
//!   write tiers in strict priority `squash > unset > wb` (clearing
//!   `producer_id` on squash and wb, preserving it on unset).

use crate::cl::params::{
    MAX_MISC_REGS, MAX_SRC_REGS, MAX_WIDTH, NUM_PHYS_CC_REGS, NUM_PHYS_FFLAGS_REGS,
    NUM_PHYS_FLOAT_REGS, NUM_PHYS_INT_REGS, NUM_PHYS_MAT_REGS, NUM_PHYS_REGS,
    NUM_PHYS_VEC_ELEM_REGS, NUM_PHYS_VEC_PRED_REGS, NUM_PHYS_VEC_REGS, NUM_REG_CLASSES,
    SB_PENDING_SQ_SET_SIZE, SB_PENDING_UNSET_SIZE, SB_PENDING_WB_SET_SIZE, SB_WB_SET_PEAK_FFLAGS,
    SB_WB_SET_PEAK_FLOAT, SB_WB_SET_PEAK_INT, SB_WB_SET_PEAK_SMALL, SB_WB_SET_PEAK_VEC,
};
use crate::cl::types::{
    RenameScoreboardQueryReq, RenameScoreboardQueryResp, RenameScoreboardSetReq,
    RenameScoreboardUnsetReq, ROB_TAG_NONE,
};
use ratchet::{cl_component, cl_impl, ClTrace, Pending, PendingBatch};

/// Buffered Dispatch -> Scoreboard `set_producer` request (ADR 0033 §2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ProducerWrite {
    pub flat_index: usize,
    pub producer_global_id: usize,
    pub producer_tag: u16,
}

#[cl_component]
pub struct Scoreboard<
    const TOTAL_REGS: usize = NUM_PHYS_REGS,
    const UNSET_N: usize = SB_PENDING_UNSET_SIZE,
    const SQ_N: usize = SB_PENDING_SQ_SET_SIZE,
    const QUERY_N: usize = { MAX_WIDTH * MAX_SRC_REGS },
    const WB_PEAK_TOTAL: usize = SB_PENDING_WB_SET_SIZE,
> {
    /// Flat ready bit-vector (true = ready, false = busy). Reset all-true.
    #[state(default = [true; TOTAL_REGS])]
    pub reg_scoreboard: [bool; TOTAL_REGS],
    /// Per-phys-reg producer global IQ ID (ADR 0033 §2). Reset all-0.
    #[state(default = [0; TOTAL_REGS])]
    pub producer_id: [usize; TOTAL_REGS],
    /// Per-phys-reg 12-bit packed producer ROB tag (ADR-0005). Reset ROB_TAG_NONE.
    #[state(default = [ROB_TAG_NONE; TOTAL_REGS])]
    pub producer_tag: [u16; TOTAL_REGS],

    // Same-cycle bypass inputs.
    #[pending(vis = bypass)]
    pending_unset: Pending<RenameScoreboardUnsetReq<UNSET_N>>,
    #[pending(vis = bypass)]
    pending_sq_set: Pending<RenameScoreboardSetReq<SQ_N>>,
    #[pending(vis = bypass)]
    pending_set_producer: PendingBatch<ProducerWrite, UNSET_N>,

    // Non-bypassing writeback-set batches (FUPool and LSQ independent).
    #[pending]
    wb_batch_fu: PendingBatch<usize, WB_PEAK_TOTAL>,
    #[pending]
    wb_batch_lsq: PendingBatch<usize, WB_PEAK_TOTAL>,

    // Explicit CPU control reset pulse (Spec §1.3, §3.6).
    #[pending]
    pending_sb_reset: Pending<()>,

    // Construct-time layout metadata (read-only).
    pub misc_base: usize,
    pub wb_class_base: [usize; NUM_REG_CLASSES],
    pub wb_class_size: [usize; NUM_REG_CLASSES],
    pub wb_peak_per_class: [usize; NUM_REG_CLASSES],
}

impl<
        const TOTAL_REGS: usize,
        const UNSET_N: usize,
        const SQ_N: usize,
        const QUERY_N: usize,
        const WB_PEAK_TOTAL: usize,
    > Scoreboard<TOTAL_REGS, UNSET_N, SQ_N, QUERY_N, WB_PEAK_TOTAL>
{
    pub fn construct(
        class_sizes: [usize; NUM_REG_CLASSES],
        wb_peak_per_class: [usize; NUM_REG_CLASSES],
    ) -> Self {
        let mut class_base = [0usize; NUM_REG_CLASSES];
        let mut c = 1;
        while c < NUM_REG_CLASSES {
            class_base[c] = class_base[c - 1] + class_sizes[c - 1];
            c += 1;
        }
        let misc_base = class_base[NUM_REG_CLASSES - 1];
        let total = misc_base + class_sizes[NUM_REG_CLASSES - 1];
        assert_eq!(total, TOTAL_REGS, "Scoreboard: TOTAL_REGS mismatch");
        let mut peak_sum = 0usize;
        let mut c = 0;
        while c < NUM_REG_CLASSES {
            peak_sum += wb_peak_per_class[c];
            c += 1;
        }
        assert_eq!(
            peak_sum, WB_PEAK_TOTAL,
            "Scoreboard: WB_PEAK_TOTAL mismatch"
        );
        Self::cl_new(misc_base, class_base, class_sizes, wb_peak_per_class)
    }

    pub fn construct_default() -> Self {
        Self::construct(
            [
                NUM_PHYS_INT_REGS,
                NUM_PHYS_FLOAT_REGS,
                NUM_PHYS_VEC_REGS,
                NUM_PHYS_VEC_ELEM_REGS,
                NUM_PHYS_VEC_PRED_REGS,
                NUM_PHYS_MAT_REGS,
                NUM_PHYS_CC_REGS,
                NUM_PHYS_FFLAGS_REGS,
                MAX_MISC_REGS,
            ],
            [
                SB_WB_SET_PEAK_INT,
                SB_WB_SET_PEAK_FLOAT,
                SB_WB_SET_PEAK_VEC,
                SB_WB_SET_PEAK_SMALL,
                SB_WB_SET_PEAK_SMALL,
                SB_WB_SET_PEAK_SMALL,
                SB_WB_SET_PEAK_SMALL,
                SB_WB_SET_PEAK_FFLAGS,
                SB_WB_SET_PEAK_SMALL,
            ],
        )
    }
}

#[cl_impl]
impl<
        const TOTAL_REGS: usize,
        const UNSET_N: usize,
        const SQ_N: usize,
        const QUERY_N: usize,
        const WB_PEAK_TOTAL: usize,
    > Scoreboard<TOTAL_REGS, UNSET_N, SQ_N, QUERY_N, WB_PEAK_TOTAL>
{
    fn is_always_ready(&self, flat_index: usize) -> bool {
        flat_index >= self.misc_base && flat_index < TOTAL_REGS
    }

    fn wb_class_of(&self, flat_index: usize) -> Option<usize> {
        let mut c = 0;
        while c < NUM_REG_CLASSES {
            let base = self.wb_class_base[c];
            let size = self.wb_class_size[c];
            if flat_index >= base && flat_index < base + size {
                return Some(c);
            }
            c += 1;
        }
        None
    }

    fn sq_contains(&self, sq_opt: Option<RenameScoreboardSetReq<SQ_N>>, flat_index: usize) -> bool {
        if let Some(req) = sq_opt {
            let mut j = 0;
            while j < SQ_N {
                if req.valid[j]
                    && !self.is_always_ready(req.phys_reg[j].flat_index)
                    && req.phys_reg[j].flat_index == flat_index
                {
                    return true;
                }
                j += 1;
            }
        }
        false
    }

    fn unset_contains(
        &self,
        unset_opt: Option<RenameScoreboardUnsetReq<UNSET_N>>,
        flat_index: usize,
    ) -> bool {
        if let Some(req) = unset_opt {
            let mut j = 0;
            while j < UNSET_N {
                if req.valid[j]
                    && !self.is_always_ready(req.phys_reg[j].flat_index)
                    && req.phys_reg[j].flat_index == flat_index
                {
                    return true;
                }
                j += 1;
            }
        }
        false
    }

    /// Bundle unset from Rename (marks newly allocated dest regs busy).
    #[callee(vis = bypass)]
    pub fn unset_req(&mut self, req: RenameScoreboardUnsetReq<UNSET_N>) {
        self.pending_unset.set(req);
    }

    /// Bundle squash-set from Rename (restores readiness for squashed dests).
    #[callee(vis = bypass)]
    pub fn set_req(&mut self, req: RenameScoreboardSetReq<SQ_N>) {
        self.pending_sq_set.set(req);
    }

    /// Bundle combinational readiness query from Rename with same-cycle
    /// squash-set + intra-group RAW unset bypass (no WB bypass).
    #[callee]
    pub fn query_req(
        &self,
        req: RenameScoreboardQueryReq<QUERY_N>,
    ) -> RenameScoreboardQueryResp<QUERY_N> {
        let sq_opt = if self.pending_sq_set.valid() {
            Some(self.pending_sq_set.peek())
        } else {
            None
        };
        let unset_opt = if self.pending_unset.valid() {
            Some(self.pending_unset.peek())
        } else {
            None
        };
        let mut resp = RenameScoreboardQueryResp {
            ready: [false; QUERY_N],
        };
        let mut slot = 0;
        while slot < QUERY_N {
            if req.valid[slot] {
                let idx = req.phys_reg[slot].flat_index;
                if self.is_always_ready(idx) {
                    resp.ready[slot] = true;
                } else {
                    let sq_byp = self.sq_contains(sq_opt, idx);
                    let unset_byp = self.unset_contains(unset_opt, idx);
                    resp.ready[slot] = (self.reg_scoreboard[idx] || sq_byp) && !unset_byp;
                }
            }
            slot += 1;
        }
        resp
    }

    /// Per-cluster IQ insert-time lost-wakeup recheck predicate (Route B):
    /// `reg_scoreboard[flat] && !pending_unset(flat)` (no squash bypass, no
    /// always-ready short-circuit). Family index 0..5 = Int/Float/Branch/Vec/Mem.
    #[callee(family)]
    pub fn insert_ready(&self, _cluster: usize, flat_index: usize) -> bool {
        if !self.reg_scoreboard[flat_index] {
            return false;
        }
        let unset_opt = if self.pending_unset.valid() {
            Some(self.pending_unset.peek())
        } else {
            None
        };
        !self.unset_contains(unset_opt, flat_index)
    }

    /// FUPool -> Scoreboard single-dest ready broadcast (ADR 0033 / ADR-0057 §7).
    #[callee]
    pub fn wb_set_req(&mut self, flat_index: usize) {
        if self.is_always_ready(flat_index) {
            return;
        }
        let cls = match self.wb_class_of(flat_index) {
            Some(c) => c,
            None => panic!(
                "Scoreboard ADR-0057 §7: wb_set_req flat_index={} outside every class range",
                flat_index
            ),
        };
        let mut count_in_cls = 0usize;
        for &existing in self.wb_batch_fu.as_slice() {
            if self.wb_class_of(existing) == Some(cls) {
                count_in_cls += 1;
            }
        }
        assert!(
            count_in_cls < self.wb_peak_per_class[cls],
            "Scoreboard ADR-0057 §7: pending_wb_set partition overflow for class {} (production peak={}, flat={})",
            cls,
            self.wb_peak_per_class[cls],
            flat_index
        );
        self.wb_batch_fu.push(flat_index);
    }

    /// LSQ -> Scoreboard single-dest ready broadcast (ADR 0033 §10).
    #[callee]
    pub fn wb_set_req_from_lsq(&mut self, flat_index: usize) {
        if self.is_always_ready(flat_index) {
            return;
        }
        let cls = match self.wb_class_of(flat_index) {
            Some(c) => c,
            None => panic!(
                "Scoreboard ADR-0057 §7: wb_set_req_from_lsq flat_index={} outside every class range",
                flat_index
            ),
        };
        let mut count_in_cls = 0usize;
        for &existing in self.wb_batch_lsq.as_slice() {
            if self.wb_class_of(existing) == Some(cls) {
                count_in_cls += 1;
            }
        }
        assert!(
            count_in_cls < self.wb_peak_per_class[cls],
            "Scoreboard ADR-0057 §7: pending_wb_set partition overflow for class {} (production peak={}, flat={})",
            cls,
            self.wb_peak_per_class[cls],
            flat_index
        );
        self.wb_batch_lsq.push(flat_index);
    }

    /// Dispatch -> Scoreboard: record producing instruction's global IQ ID and packed ROB tag.
    #[callee(vis = bypass)]
    pub fn set_producer(&mut self, flat_index: usize, producer_global_id: usize, producer_tag: u16) {
        self.pending_set_producer.push(ProducerWrite {
            flat_index,
            producer_global_id,
            producer_tag,
        });
    }

    /// Dispatch -> Scoreboard: combinational `(ready, producer_id, producer_tag)` query with
    /// same-cycle `set_producer` (last-writer-wins), `set_req`, and `unset_req` bypass.
    #[callee]
    pub fn get_producer(&self, flat_index: usize) -> (bool, usize, u16) {
        let mut pid = self.producer_id[flat_index];
        let mut ptag = self.producer_tag[flat_index];
        let slice = self.pending_set_producer.as_slice();
        let mut j = slice.len();
        while j > 0 {
            j -= 1;
            if slice[j].flat_index == flat_index {
                pid = slice[j].producer_global_id;
                ptag = slice[j].producer_tag;
                break;
            }
        }
        let sq_opt = if self.pending_sq_set.valid() {
            Some(self.pending_sq_set.peek())
        } else {
            None
        };
        let unset_opt = if self.pending_unset.valid() {
            Some(self.pending_unset.peek())
        } else {
            None
        };
        let sq_byp = self.sq_contains(sq_opt, flat_index);
        let unset_byp = self.unset_contains(unset_opt, flat_index);
        let ready = (self.reg_scoreboard[flat_index] || sq_byp) && !unset_byp;
        (ready, pid, ptag)
    }

    /// Explicit CPU control reset pulse (Spec §1.3, §3.6).
    #[callee]
    pub fn sb_reset(&mut self) {
        self.pending_sb_reset.set(());
    }

    #[commit]
    pub fn commit(&mut self) {
        if self.pending_sb_reset.try_consume().is_some() {
            let mut e = 0;
            while e < TOTAL_REGS {
                self.reg_scoreboard[e] = true;
                self.producer_id[e] = 0;
                self.producer_tag[e] = ROB_TAG_NONE;
                e += 1;
            }
            let _ = self.pending_unset.try_consume();
            let _ = self.pending_sq_set.try_consume();
            self.pending_set_producer.clear();
            self.wb_batch_fu.clear();
            self.wb_batch_lsq.clear();
            return;
        }

        // 1. Commit set_producer BEFORE priority tiers so squash/wb clears
        // override set_producer in the same cycle while unset preserves it.
        for pw in self.pending_set_producer.drain() {
            if pw.flat_index < TOTAL_REGS {
                self.producer_id[pw.flat_index] = pw.producer_global_id;
                self.producer_tag[pw.flat_index] = pw.producer_tag;
            }
        }

        let sq_opt = self.pending_sq_set.try_consume();
        let unset_opt = self.pending_unset.try_consume();

        // 2. Apply Tier 1 (squash-set: ready=true, clear producer_id).
        if let Some(sq) = sq_opt {
            let mut j = 0;
            while j < SQ_N {
                if sq.valid[j] {
                    let e = sq.phys_reg[j].flat_index;
                    if e < TOTAL_REGS && !self.is_always_ready(e) {
                        self.reg_scoreboard[e] = true;
                        self.producer_id[e] = 0;
                        self.producer_tag[e] = ROB_TAG_NONE;
                    }
                }
                j += 1;
            }
        }

        // 3. Apply Tier 2 (unset: ready=false, preserve producer_id) unless
        // overridden by Tier 1 squash.
        if let Some(un) = unset_opt {
            let mut j = 0;
            while j < UNSET_N {
                if un.valid[j] {
                    let e = un.phys_reg[j].flat_index;
                    if e < TOTAL_REGS && !self.is_always_ready(e) {
                        let mut in_sq = false;
                        if let Some(sq) = sq_opt {
                            let mut k = 0;
                            while k < SQ_N {
                                if sq.valid[k] && sq.phys_reg[k].flat_index == e {
                                    in_sq = true;
                                    break;
                                }
                                k += 1;
                            }
                        }
                        if !in_sq {
                            self.reg_scoreboard[e] = false;
                        }
                    }
                }
                j += 1;
            }
        }

        // 4. Apply Tier 3 (wb-set from FUPool + LSQ: ready=true, clear
        // producer_id) unless overridden by Tier 1 squash or Tier 2 unset.
        // Also enforce combined per-class production-peak invariant.
        let mut cls_counts = [0usize; NUM_REG_CLASSES];
        for e in self.wb_batch_fu.drain() {
            if e < TOTAL_REGS && !self.is_always_ready(e) {
                if let Some(cls) = self.wb_class_of(e) {
                    cls_counts[cls] += 1;
                    assert!(
                        cls_counts[cls] <= self.wb_peak_per_class[cls],
                        "Scoreboard ADR-0057 §7: combined wb_set overflow for class {} (production peak={})",
                        cls,
                        self.wb_peak_per_class[cls]
                    );
                }
                let mut blocked = false;
                if let Some(sq) = sq_opt {
                    let mut k = 0;
                    while k < SQ_N {
                        if sq.valid[k] && sq.phys_reg[k].flat_index == e {
                            blocked = true;
                            break;
                        }
                        k += 1;
                    }
                }
                if !blocked {
                    if let Some(un) = unset_opt {
                        let mut k = 0;
                        while k < UNSET_N {
                            if un.valid[k] && un.phys_reg[k].flat_index == e {
                                blocked = true;
                                break;
                            }
                            k += 1;
                        }
                    }
                }
                if !blocked {
                    self.reg_scoreboard[e] = true;
                    self.producer_id[e] = 0;
                    self.producer_tag[e] = ROB_TAG_NONE;
                }
            }
        }
        for e in self.wb_batch_lsq.drain() {
            if e < TOTAL_REGS && !self.is_always_ready(e) {
                if let Some(cls) = self.wb_class_of(e) {
                    cls_counts[cls] += 1;
                    assert!(
                        cls_counts[cls] <= self.wb_peak_per_class[cls],
                        "Scoreboard ADR-0057 §7: combined wb_set overflow for class {} (production peak={})",
                        cls,
                        self.wb_peak_per_class[cls]
                    );
                }
                let mut blocked = false;
                if let Some(sq) = sq_opt {
                    let mut k = 0;
                    while k < SQ_N {
                        if sq.valid[k] && sq.phys_reg[k].flat_index == e {
                            blocked = true;
                            break;
                        }
                        k += 1;
                    }
                }
                if !blocked {
                    if let Some(un) = unset_opt {
                        let mut k = 0;
                        while k < UNSET_N {
                            if un.valid[k] && un.phys_reg[k].flat_index == e {
                                blocked = true;
                                break;
                            }
                            k += 1;
                        }
                    }
                }
                if !blocked {
                    self.reg_scoreboard[e] = true;
                    self.producer_id[e] = 0;
                    self.producer_tag[e] = ROB_TAG_NONE;
                }
            }
        }
    }
}
