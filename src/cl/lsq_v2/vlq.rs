//! LSQv2_VirtualLoadQueue (VLQ) — per-uop load program-order ledger
//! (`docs/spec/block/LSQv2_VirtualLoadQueue_SubBlock_Spec.md`).
//!
//! Static partitioning: `VLQ_SZ` total entries partitioned into `NT` partitions
//! of `VLQ_SZ / NT` entries each. `enq_ptr` and `deq_ptr` are monotone extended
//! counters; physical slot is `ptr % (VLQ_SZ / NT)` and the exported `lq_idx` /
//! `ld_wb_ptr` age key is `ptr mod 2^LQIdW`.

use crate::cl::lsq_v2::config::{LOAD_INSERT_PORTS, LOAD_PORTS, VLOAD_PORTS, VLQ_WALK_CHUNK};
use crate::cl::lsq_v2::types;
use ratchet::{cl_component, cl_impl, probe, ClTrace, Pending, PendingBatch, ProbeState, ProbeVal};

#[ratchet::cl_pure]
pub mod pure {
    /// Whole-array stateful-probe update helpers (probe! targets are
    /// whole fields; per-thread element updates fold through here).
    pub fn arr_inc_u64<const NT: usize>(mut a: [u64; NT], i: usize) -> [u64; NT] {
        a[i] = a[i].wrapping_add(1);
        a
    }

    pub fn arr_set_usize<const NT: usize>(mut a: [usize; NT], i: usize, v: usize) -> [usize; NT] {
        a[i] = v;
        a
    }
}


pub const VLQ_MARK_MAX: usize = LOAD_PORTS + VLOAD_PORTS; // 4
pub const VLQ_FS_IDX_INVALID: u32 = u32::MAX;

/// Integrated per-uop dispatch marks stored in VLQ (LSQ-27, VLQ §2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VlqEntryMarks {
    pub sq_snap: u32,
    pub ss_dep_valid: bool,
    pub ss_dep_sq_idx: u32,
    pub ss_dep_strict: bool,
    pub aq_class: bool,
    pub aq_ref_valid: bool,
    pub aq_ref_lq_idx: u32,
    pub strictly_ordered: bool,
    pub amo_sq_phys_idx: u32,
    pub force_virt: bool,
    pub load_execute: bool,
    pub amo_std_done: bool,
    pub pair_live: bool,
}

pub const VLQ_ENTRY_MARKS_EMPTY: VlqEntryMarks = VlqEntryMarks {
    sq_snap: 0,
    ss_dep_valid: false,
    ss_dep_sq_idx: 0,
    ss_dep_strict: false,
    aq_class: false,
    aq_ref_valid: false,
    aq_ref_lq_idx: 0,
    strictly_ordered: false,
    amo_sq_phys_idx: 0,
    force_virt: false,
    load_execute: false,
    amo_std_done: false,
    pair_live: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VlqCflowBirthReq {
    pub tid: usize,
    pub pos: u64,
    pub count: u8,
    pub gen_done: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VlqCflowReturnReq {
    pub tid: usize,
    pub pos: u64,
    pub count: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VlqPairLiveReq {
    pub tid: usize,
    pub pos: u64,
    pub pair_live: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VlqMarkedRange {
    pub valid: bool,
    pub start_pos: u64,
    pub end_pos: u64,
}

pub const VLQ_MARKED_RANGE_EMPTY: VlqMarkedRange = VlqMarkedRange {
    valid: false,
    start_pos: 0,
    end_pos: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VlqEntry {
    pub allocated: bool,
    pub rob_idx: u32,
    pub isvec: bool,
    pub fs_idx: u32,
    pub amo_hold: bool,
    /// Executed and result valid (VLQ §0: "committed" == completed).
    pub committed: bool,
    pub dst_initialised: bool,
    /// Integrated dispatch marks (LSQ-27, VLQ §2).
    pub marks: VlqEntryMarks,
    /// Split W50a/W50b live cflow counters (LSQ-30, LSQ-58, LSQ-66).
    pub cflow_births: u8,
    pub cflow_returns: u8,
    pub cflow_gen_done: bool,
    pub w50_active: bool,
    /// Compatibility release flag for legacy `deliver_lq_free_edge` callers until DEV3-S10.
    pub echo_released: bool,
    /// True if a fault-completed or commit-gated entry must wait for echo/commit.
    pub fault_echo_hold: bool,
    pub commit_gated: bool,
    pub debug_paddr: u64,
}

pub const VLQ_ENTRY_EMPTY: VlqEntry = VlqEntry {
    allocated: false,
    rob_idx: 0,
    isvec: false,
    fs_idx: VLQ_FS_IDX_INVALID,
    amo_hold: false,
    committed: false,
    dst_initialised: false,
    marks: VLQ_ENTRY_MARKS_EMPTY,
    cflow_births: 0,
    cflow_returns: 0,
    cflow_gen_done: false,
    w50_active: false,
    echo_released: false,
    fault_echo_hold: false,
    commit_gated: false,
    debug_paddr: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VlqEnqItem {
    pub tid: usize,
    pub rob_idx: u32,
    pub isvec: bool,
    pub is_amo: bool,
    pub fs_idx: u32,
    pub marks: VlqEntryMarks,
}

pub const VLQ_ENQ_ITEM_EMPTY: VlqEnqItem = VlqEnqItem {
    tid: 0,
    rob_idx: 0,
    isvec: false,
    is_amo: false,
    fs_idx: VLQ_FS_IDX_INVALID,
    marks: VLQ_ENTRY_MARKS_EMPTY,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VlqEnqAllocReq {
    pub tid: usize,
    pub len: usize,
    pub items: [VlqEnqItem; LOAD_INSERT_PORTS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VlqEnqAllocResp {
    pub accepted: bool,
    pub len: usize,
    /// Extended `LQIdW` age keys for each allocated uop.
    pub lq_ids: [u32; LOAD_INSERT_PORTS],
    /// Monotone extended positions (for ROB `lq_snap` capture / diagnostics).
    pub positions: [u64; LOAD_INSERT_PORTS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VlqMarkItem {
    pub tid: usize,
    pub pos: u64,
    pub rob_idx: u32,
    pub fault_echo_hold: bool,
    pub debug_paddr: u64,
}

pub const VLQ_MARK_ITEM_EMPTY: VlqMarkItem = VlqMarkItem {
    tid: 0,
    pos: 0,
    rob_idx: 0,
    fault_echo_hold: false,
    debug_paddr: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VlqMarkCommittedReq {
    pub tid: usize,
    pub len: usize,
    pub marks: [VlqMarkItem; VLQ_MARK_MAX],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VlqEntryRef {
    pub tid: usize,
    pub pos: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VlqCancelAfterReq {
    pub tid: usize,
    pub boundary_rob_idx: u32,
    /// Emitted range start `lq_snap` (monotone extended position).
    pub boundary_pos: u64,
    pub include_inst: bool,
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct VlqRetirePosReq {
    pub tid: usize,
    pub youngest_seqnum: ProbeVal<u64>,
    pub retire_pos: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VlqRecoveringReq {
    pub tid: usize,
    pub recovering: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VlqCommitGatedReq {
    pub tid: usize,
    pub pos: u64,
    pub gated: bool,
}

/// VLQ_SZ total entries, statically partitioned across NT enabled threads.
#[cl_component]
pub struct VirtualLoadQueueCL<const VLQ_SZ: usize = 24, const NT: usize = 1> {
    #[state(default = [VLQ_ENTRY_EMPTY; VLQ_SZ])]
    pub entries: [VlqEntry; VLQ_SZ],
    #[state(default = [0; NT])]
    pub enq_ptr: [u64; NT],
    #[state(default = [0; NT])]
    pub deq_ptr: [u64; NT],
    /// Separate physical slot cursors (ADR-0014, VLQ §1/§2/§3.4) — immune to non-power-of-two depth 120 age wrap.
    #[state(default = [0; NT])]
    pub state_enq_slot: [usize; NT],
    #[state(default = [0; NT])]
    pub state_deq_slot: [usize; NT],
    #[state(default = [VLQ_MARKED_RANGE_EMPTY; NT])]
    pub state_marked_range: [VlqMarkedRange; NT],
    #[state(default = [-1; NT])]
    pub retire_pos: [i64; NT],
    #[state(default = [0; NT])]
    pub free_count_reg: [usize; NT],
    #[state(default = [false; NT])]
    pub recovering: [bool; NT],
    #[state(default = true)]
    boot: bool,

    // Observability counters (VLQ §3.6).
    #[probe(state, layer = "perf", default = [0; NT])]
    pub deq_per_cycle: ProbeState<[usize; NT]>,
    #[probe(state, layer = "perf", default = [0; NT])]
    pub enq_per_cycle: ProbeState<[usize; NT]>,
    #[probe(state, layer = "perf", default = [0; NT])]
    pub cancel_count_total: ProbeState<[u64; NT]>,
    #[probe(state, layer = "perf", default = [0; NT])]
    pub cancel_dropped_marks: ProbeState<[u64; NT]>,

    #[pending]
    pending_enq: PendingBatch<VlqEnqAllocReq, 4>,
    #[pending]
    pending_mark: PendingBatch<VlqMarkCommittedReq, 4>,
    #[pending]
    pending_dst_init: PendingBatch<VlqEntryRef, 4>,
    #[pending]
    pending_cancel: Pending<VlqCancelAfterReq>,
    #[pending]
    pending_amo_rel: PendingBatch<VlqEntryRef, 4>,
    #[pending]
    pending_free_edge: PendingBatch<VlqEntryRef, 160>,
    #[pending]
    pending_retire: PendingBatch<VlqRetirePosReq, 4>,
    #[pending]
    pending_recovering: PendingBatch<VlqRecoveringReq, 4>,
    #[pending]
    pending_commit_gated: PendingBatch<VlqCommitGatedReq, 4>,
    #[pending]
    pending_amo_std: PendingBatch<VlqEntryRef, 4>,
    #[pending]
    pending_pair_live: PendingBatch<VlqPairLiveReq, 4>,
    #[pending]
    pending_cflow_birth: PendingBatch<VlqCflowBirthReq, 4>,
    #[pending]
    pending_cflow_return: PendingBatch<VlqCflowReturnReq, 4>,
}

impl<const VLQ_SZ: usize, const NT: usize> VirtualLoadQueueCL<VLQ_SZ, NT> {
    pub fn construct() -> Self {
        assert!(NT >= 1 && NT.is_power_of_two(), "VLQ: NT must be power of two");
        assert!(
            VLQ_SZ % NT == 0 && VLQ_SZ >= NT,
            "VLQ: VLQ_SZ ({VLQ_SZ}) must divide evenly by NT ({NT})"
        );
        let mut s = Self::cl_new();
        let pt = VLQ_SZ / NT;
        let mut t = 0;
        while t < NT {
            s.free_count_reg[t] = pt;
            t += 1;
        }
        s.boot = false;
        s
    }
}

#[cl_impl]
impl<const VLQ_SZ: usize, const NT: usize> VirtualLoadQueueCL<VLQ_SZ, NT> {
    fn pt(&self) -> usize {
        VLQ_SZ / NT
    }

    fn lq_id_w(&self) -> u32 {
        (types::pure::ceil_log2(VLQ_SZ / NT) + 2) as u32
    }

    fn slot_idx(&self, tid: usize, pos: u64) -> usize {
        let pt = self.pt();
        let d = pos.wrapping_sub(self.deq_ptr[tid]) as usize;
        tid * pt + ((self.state_deq_slot[tid] + d) % pt)
    }

    fn cur_free_reg(&self, tid: usize) -> usize {
        if self.boot {
            self.pt()
        } else {
            self.free_count_reg[tid]
        }
    }

    // ---- CalleeIfcCL (VLQ §1.1) ----

    #[callee]
    pub fn enq_alloc(&mut self, req: VlqEnqAllocReq) -> VlqEnqAllocResp {
        assert!(req.tid < NT, "VLQ::enq_alloc tid out of range");
        assert!(
            req.len <= LOAD_INSERT_PORTS,
            "VLQ::enq_alloc len exceeds LOAD_INSERT_PORTS"
        );
        let free_reg = self.cur_free_reg(req.tid);
        if self.recovering[req.tid] || free_reg < req.len {
            return VlqEnqAllocResp {
                accepted: false,
                len: 0,
                lq_ids: [0; LOAD_INSERT_PORTS],
                positions: [0; LOAD_INSERT_PORTS],
            };
        }
        let mut resp = VlqEnqAllocResp {
            accepted: true,
            len: req.len,
            lq_ids: [0; LOAD_INSERT_PORTS],
            positions: [0; LOAD_INSERT_PORTS],
        };
        let base_pos = self.enq_ptr[req.tid];
        let w = self.lq_id_w();
        let mut i = 0;
        while i < req.len {
            assert!(
                req.items[i].tid == req.tid,
                "VLQ::enq_alloc element.tid != req.tid"
            );
            let p = base_pos + i as u64;
            resp.positions[i] = p;
            resp.lq_ids[i] = types::pure::age_key(p, w);
            i += 1;
        }
        if req.len > 0 {
            // Per-tid routing (DEV2-S4): one enq call per
            // tid in a cycle; the batch holds every tid.
            assert!(
                !self.pending_enq.is_full(),
                "VLQ::enq_alloc batch overflow: per-tid enq would be lost"
            );
            self.pending_enq.push(req);
        }
        resp
    }

    #[callee]
    pub fn mark_committed(&mut self, req: VlqMarkCommittedReq) {
        assert!(req.tid < NT, "VLQ::mark_committed tid out of range");
        assert!(req.len <= VLQ_MARK_MAX, "VLQ::mark_committed len overflow");
        self.pending_mark.push(req);
    }

    #[callee]
    pub fn dst_initialised_set(&mut self, req: VlqEntryRef) {
        assert!(req.tid < NT, "VLQ::dst_initialised_set tid out of range");
        self.pending_dst_init.push(req);
    }

    #[callee]
    pub fn cancel_after(&mut self, req: VlqCancelAfterReq) {
        assert!(req.tid < NT, "VLQ::cancel_after tid out of range");
        self.pending_cancel.set(req);
    }

    #[callee]
    pub fn release_amo_hold(&mut self, req: VlqEntryRef) {
        assert!(req.tid < NT, "VLQ::release_amo_hold tid out of range");
        self.pending_amo_rel.push(req);
    }

    #[callee]
    pub fn deliver_lq_free_edge(&mut self, req: VlqEntryRef) {
        assert!(req.tid < NT, "VLQ::deliver_lq_free_edge tid out of range");
        self.pending_free_edge.push(req);
    }

    #[callee]
    pub fn pop_by_retire_pos(&mut self, req: VlqRetirePosReq) {
        assert!(req.tid < NT, "VLQ::pop_by_retire_pos tid out of range");
        self.pending_retire.push(req);
    }

    #[callee]
    pub fn set_recovering(&mut self, req: VlqRecoveringReq) {
        assert!(req.tid < NT, "VLQ::set_recovering tid out of range");
        self.pending_recovering.push(req);
    }

    #[callee]
    pub fn set_commit_gated(&mut self, req: VlqCommitGatedReq) {
        assert!(req.tid < NT, "VLQ::set_commit_gated tid out of range");
        self.pending_commit_gated.push(req);
    }

    #[callee]
    pub fn set_amo_std_done(&mut self, req: VlqEntryRef) {
        assert!(req.tid < NT, "VLQ::set_amo_std_done tid out of range");
        self.pending_amo_std.push(req);
    }

    #[callee]
    pub fn set_pair_live(&mut self, req: VlqPairLiveReq) {
        assert!(req.tid < NT, "VLQ::set_pair_live tid out of range");
        self.pending_pair_live.push(req);
    }

    #[callee]
    pub fn cflow_live_birth(&mut self, req: VlqCflowBirthReq) {
        assert!(req.tid < NT, "VLQ::cflow_live_birth tid out of range");
        self.pending_cflow_birth.push(req);
    }

    #[callee]
    pub fn cflow_live_return(&mut self, req: VlqCflowReturnReq) {
        assert!(req.tid < NT, "VLQ::cflow_live_return tid out of range");
        self.pending_cflow_return.push(req);
    }

    // ---- Combinational reads (VLQ §1.2) ----

    #[callee]
    pub fn deq_slot(&self, tid: usize) -> usize {
        assert!(tid < NT, "VLQ::deq_slot tid out of range");
        self.state_deq_slot[tid]
    }

    #[callee]
    pub fn marked_range(&self, tid: usize) -> VlqMarkedRange {
        assert!(tid < NT, "VLQ::marked_range tid out of range");
        self.state_marked_range[tid]
    }

    #[callee]
    pub fn entry_marks(&self, req: VlqEntryRef) -> VlqEntryMarks {
        assert!(req.tid < NT, "VLQ::entry_marks tid out of range");
        if req.pos < self.deq_ptr[req.tid] || req.pos >= self.enq_ptr[req.tid] {
            return VLQ_ENTRY_MARKS_EMPTY;
        }
        let idx = self.slot_idx(req.tid, req.pos);
        if !self.entries[idx].allocated {
            return VLQ_ENTRY_MARKS_EMPTY;
        }
        self.entries[idx].marks
    }

    #[callee]
    pub fn ld_wb_ptr(&self, tid: usize) -> u32 {
        assert!(tid < NT, "VLQ::ld_wb_ptr tid out of range");
        types::pure::age_key(self.deq_ptr[tid], self.lq_id_w())
    }

    #[callee]
    pub fn ld_wb_pos(&self, tid: usize) -> u64 {
        assert!(tid < NT, "VLQ::ld_wb_pos tid out of range");
        self.deq_ptr[tid]
    }

    #[callee]
    pub fn enq_pos(&self, tid: usize) -> u64 {
        assert!(tid < NT, "VLQ::enq_pos tid out of range");
        self.enq_ptr[tid]
    }

    #[callee]
    pub fn entry_allocated(&self, req: VlqEntryRef) -> bool {
        assert!(req.tid < NT, "VLQ::entry_allocated tid out of range");
        if req.pos < self.deq_ptr[req.tid] || req.pos >= self.enq_ptr[req.tid] {
            return false;
        }
        let idx = self.slot_idx(req.tid, req.pos);
        self.entries[idx].allocated
    }

    #[callee]
    pub fn free_count(&self, tid: usize) -> usize {
        assert!(tid < NT, "VLQ::free_count tid out of range");
        let valid = (self.enq_ptr[tid] - self.deq_ptr[tid]) as usize;
        self.pt() - valid
    }

    #[callee]
    pub fn valid_count(&self, tid: usize) -> usize {
        assert!(tid < NT, "VLQ::valid_count tid out of range");
        (self.enq_ptr[tid] - self.deq_ptr[tid]) as usize
    }

    #[callee]
    pub fn empty(&self, tid: usize) -> bool {
        assert!(tid < NT, "VLQ::empty tid out of range");
        self.enq_ptr[tid] == self.deq_ptr[tid]
    }

    #[callee]
    pub fn full(&self, tid: usize) -> bool {
        assert!(tid < NT, "VLQ::full tid out of range");
        (self.enq_ptr[tid] - self.deq_ptr[tid]) as usize == self.pt()
    }

    #[callee]
    pub fn is_recovering(&self, tid: usize) -> bool {
        assert!(tid < NT, "VLQ::is_recovering tid out of range");
        self.recovering[tid]
    }

    // ---- Intra-pass commit order (VLQ §4.1) ----

    #[commit]
    pub fn commit_state(&mut self) {
        let pt = self.pt();
        if self.boot {
            let mut t = 0;
            while t < NT {
                self.free_count_reg[t] = pt;
                t += 1;
            }
            self.boot = false;
        }

        probe!(self.deq_per_cycle = [0; NT]);
        probe!(self.enq_per_cycle = [0; NT]);

        // Step 1: Apply pending_cancel_after (logical death mark; forward-only).
        let mut cancel_active = [false; NT];
        let mut cancel_start = [0u64; NT];
        let mut cancel_end = [0u64; NT];
        if let Some(c) = self.pending_cancel.try_consume() {
            let tid = c.tid;
            let start = if c.boundary_pos > self.deq_ptr[tid] {
                c.boundary_pos
            } else {
                self.deq_ptr[tid]
            };
            let end = self.enq_ptr[tid];
            if start < end {
                cancel_active[tid] = true;
                cancel_start[tid] = start;
                cancel_end[tid] = end;
                let mut p = start;
                while p < end {
                    let idx = self.slot_idx(tid, p);
                    if self.entries[idx].allocated {
                        self.entries[idx].allocated = false;
                        self.entries[idx].cflow_gen_done = true;
                        probe!(
                            self.cancel_count_total =
                                pure::arr_inc_u64(self.cancel_count_total, tid)
                        );
                    }
                    p += 1;
                }
                let mr = self.state_marked_range[tid];
                if !mr.valid {
                    self.state_marked_range[tid] = VlqMarkedRange {
                        valid: true,
                        start_pos: start,
                        end_pos: end,
                    };
                } else if start <= mr.end_pos && end >= mr.start_pos {
                    self.state_marked_range[tid] = VlqMarkedRange {
                        valid: true,
                        start_pos: if start < mr.start_pos { start } else { mr.start_pos },
                        end_pos: if end > mr.end_pos { end } else { mr.end_pos },
                    };
                }
            }
        }

        // Step 2: Completion-driven dequeue scan on committed state, bounded by VlqWalkChunk (VLQ §3.3).
        let mut tid = 0;
        while tid < NT {
            let mut freed = 0usize;
            while self.deq_ptr[tid] < self.enq_ptr[tid] && freed < VLQ_WALK_CHUNK {
                let p = self.deq_ptr[tid];
                let idx = tid * pt + self.state_deq_slot[tid];
                let e = self.entries[idx];
                let fresh_cancel = cancel_active[tid] && p >= cancel_start[tid] && p < cancel_end[tid];
                let mut same_pass_birth = false;
                for b in self.pending_cflow_birth.iter() {
                    if b.tid == tid && b.pos == p {
                        same_pass_birth = true;
                    }
                }
                let w50_clear = e.cflow_gen_done
                    && e.cflow_births == e.cflow_returns
                    && !same_pass_birth;
                let echo_clear = if e.w50_active { w50_clear } else { e.echo_released };
                let can_pass = if e.allocated {
                    // Class 1 (normal) vs Class 3 (amo_hold) vs fault_echo_hold.
                    e.committed && !e.amo_hold && (!e.fault_echo_hold || echo_clear)
                } else {
                    // Class 2 (cancel-marked hole): stops in the mark pass, passes once echo_clear.
                    !fresh_cancel && echo_clear
                };
                if !can_pass {
                    break;
                }
                self.entries[idx].allocated = false;
                self.deq_ptr[tid] = self.deq_ptr[tid].wrapping_add(1);
                let next_slot = self.state_deq_slot[tid].wrapping_add(1);
                self.state_deq_slot[tid] = if next_slot == pt { 0 } else { next_slot };
                freed = freed.wrapping_add(1);
            }
            if self.state_marked_range[tid].valid
                && self.deq_ptr[tid] >= self.state_marked_range[tid].end_pos
            {
                self.state_marked_range[tid] = VLQ_MARKED_RANGE_EMPTY;
            }
            probe!(self.deq_per_cycle = pure::arr_set_usize(self.deq_per_cycle, tid, freed));
            tid += 1;
        }

        // Step 3: Apply pending_pop_by_retire_pos against deq_ptr_next (VLQ §3.5).
        for r in self.pending_retire.drain() {
            let tid = r.tid;
            let old_wm = self.retire_pos[tid];
            assert!(
                r.retire_pos >= old_wm,
                "VLQ::pop_by_retire_pos watermark moved backward"
            );
            if r.retire_pos > old_wm {
                // DEV2-S4 retire-jump / retire-past-enqueue
                // asserts (VLQ §3.5 item 1): one call spans
                // at most the partition depth, and the
                // watermark names an enqueued position.
                assert!(
                    r.retire_pos - old_wm <= pt as i64,
                    "VLQ::pop_by_retire_pos retire jump past partition depth"
                );
                assert!(
                    r.retire_pos < self.enq_ptr[tid] as i64,
                    "VLQ::pop_by_retire_pos retire past enqueue pointer"
                );
                let mut p = (old_wm + 1) as u64;
                let end = r.retire_pos as u64;
                while p <= end {
                    if p >= self.deq_ptr[tid] {
                        let idx = self.slot_idx(tid, p);
                        let e = self.entries[idx];
                        let exempt = (!e.allocated) // cancel-hole exemption
                            || e.committed // younger completed load behind older held head (LSQ-98)
                            || e.amo_hold // AMO-hold exemption
                            || e.fault_echo_hold // fault-path exemption
                            || e.commit_gated; // IO/device or NC LR commit-gated exemption
                        assert!(
                            exempt,
                            "VLQ::pop_by_retire_pos non-exempt un-dequeued entry at retire"
                        );
                    }
                    p += 1;
                }
                self.retire_pos[tid] = r.retire_pos;
            }
        }

        // Step 4: Apply pending_mark_committed (same-cycle cancel drops silently, §3.2).
        for m in self.pending_mark.drain() {
            let tid = m.tid;
            let mut i = 0;
            while i < m.len {
                let item = m.marks[i];
                assert!(
                    item.tid == tid,
                    "VLQ::mark_committed element.tid != req.tid"
                );
                let in_fresh_cancel = cancel_active[tid]
                    && item.pos >= cancel_start[tid]
                    && item.pos < cancel_end[tid];
                if in_fresh_cancel {
                    probe!(
                        self.cancel_dropped_marks =
                            pure::arr_inc_u64(self.cancel_dropped_marks, tid)
                    );
                } else {
                    assert!(
                        item.pos >= self.deq_ptr[tid] && item.pos < self.enq_ptr[tid],
                        "VLQ::mark_committed position outside live window"
                    );
                    let idx = self.slot_idx(tid, item.pos);
                    assert!(
                        self.entries[idx].allocated,
                        "VLQ::mark_committed on unallocated/earlier-canceled entry"
                    );
                    assert!(
                        !self.entries[idx].committed,
                        "VLQ::mark_committed duplicate mark on already-committed entry"
                    );
                    assert!(
                        self.entries[idx].rob_idx == item.rob_idx,
                        "VLQ::mark_committed rob_idx mismatch"
                    );
                    self.entries[idx].committed = true;
                    self.entries[idx].fault_echo_hold = item.fault_echo_hold;
                    self.entries[idx].debug_paddr = item.debug_paddr;
                }
                i += 1;
            }
        }

        // Step 4b: Apply dst_initialised_set, release_amo_hold, commit_gated, and lq_free_edge
        // (lq_free_edge applied AFTER Step 2 scan so it is visible from the NEXT pass, VLQ §3.3).
        // Setter guards (DEV2-S4, VLQ §1.1): allocated and
        // in-window; a cancel hole (allocated clear) drops
        // the setter. The free edge below is the exception:
        // it releases the cancel hole itself.
        for d in self.pending_dst_init.drain() {
            if d.pos >= self.deq_ptr[d.tid] && d.pos < self.enq_ptr[d.tid] {
                let idx = self.slot_idx(d.tid, d.pos);
                if self.entries[idx].allocated {
                    self.entries[idx].dst_initialised = true;
                }
            }
        }
        for a in self.pending_amo_rel.drain() {
            if a.pos >= self.deq_ptr[a.tid] && a.pos < self.enq_ptr[a.tid] {
                let idx = self.slot_idx(a.tid, a.pos);
                if self.entries[idx].allocated {
                    self.entries[idx].amo_hold = false;
                }
            }
        }
        for g in self.pending_commit_gated.drain() {
            if g.pos >= self.deq_ptr[g.tid] && g.pos < self.enq_ptr[g.tid] {
                let idx = self.slot_idx(g.tid, g.pos);
                if self.entries[idx].allocated {
                    self.entries[idx].commit_gated = g.gated;
                }
            }
        }
        for fe in self.pending_free_edge.drain() {
            if fe.pos >= self.deq_ptr[fe.tid] && fe.pos < self.enq_ptr[fe.tid] {
                let idx = self.slot_idx(fe.tid, fe.pos);
                self.entries[idx].echo_released = true;
            }
        }
        for s in self.pending_amo_std.drain() {
            if s.pos >= self.deq_ptr[s.tid] && s.pos < self.enq_ptr[s.tid] {
                let idx = self.slot_idx(s.tid, s.pos);
                if self.entries[idx].allocated && self.entries[idx].marks.pair_live {
                    self.entries[idx].marks.amo_std_done = true;
                }
            }
        }
        for pl in self.pending_pair_live.drain() {
            if pl.pos >= self.deq_ptr[pl.tid] && pl.pos < self.enq_ptr[pl.tid] {
                let idx = self.slot_idx(pl.tid, pl.pos);
                if self.entries[idx].allocated {
                    self.entries[idx].marks.pair_live = pl.pair_live;
                    self.entries[idx].marks.amo_std_done = false;
                }
            }
        }
        for b in self.pending_cflow_birth.drain() {
            if b.pos >= self.deq_ptr[b.tid] && b.pos < self.enq_ptr[b.tid] {
                let idx = self.slot_idx(b.tid, b.pos);
                if self.entries[idx].allocated {
                    self.entries[idx].w50_active = true;
                    self.entries[idx].cflow_births =
                        self.entries[idx].cflow_births.wrapping_add(b.count);
                    self.entries[idx].cflow_gen_done = b.gen_done;
                }
            }
        }
        for r in self.pending_cflow_return.drain() {
            if r.pos >= self.deq_ptr[r.tid] && r.pos < self.enq_ptr[r.tid] {
                let idx = self.slot_idx(r.tid, r.pos);
                self.entries[idx].w50_active = true;
                self.entries[idx].cflow_returns =
                    self.entries[idx].cflow_returns.wrapping_add(r.count);
            }
        }
        for rec in self.pending_recovering.drain() {
            self.recovering[rec.tid] = rec.recovering;
        }

        // Step 5: Apply pending_enq_alloc (VLQ §3.1), one
        // batch per tid (DEV2-S4 per-tid routing).
        for enq in self.pending_enq.drain() {
            let tid = enq.tid;
            let mut i = 0;
            while i < enq.len {
                let item = enq.items[i];
                let idx = tid * pt + self.state_enq_slot[tid];
                assert!(
                    !self.entries[idx].allocated,
                    "VLQ::enq_alloc target slot already allocated"
                );
                self.entries[idx] = VlqEntry {
                    allocated: true,
                    rob_idx: item.rob_idx,
                    isvec: item.isvec,
                    fs_idx: item.fs_idx,
                    amo_hold: item.is_amo,
                    committed: false,
                    dst_initialised: false,
                    marks: VlqEntryMarks {
                        amo_std_done: false,
                        pair_live: true,
                        ..item.marks
                    },
                    cflow_births: 0,
                    cflow_returns: 0,
                    cflow_gen_done: false,
                    w50_active: false,
                    echo_released: false,
                    fault_echo_hold: false,
                    commit_gated: false,
                    debug_paddr: 0,
                };
                self.enq_ptr[tid] = self.enq_ptr[tid].wrapping_add(1);
                let next_eslot = self.state_enq_slot[tid].wrapping_add(1);
                self.state_enq_slot[tid] = if next_eslot == pt { 0 } else { next_eslot };
                i += 1;
            }
            probe!(self.enq_per_cycle = pure::arr_set_usize(self.enq_per_cycle, tid, enq.len));
        }

        // Step 6: Update registered pre-scan free count for next cycle's admission.
        let mut t2 = 0;
        while t2 < NT {
            let valid = (self.enq_ptr[t2] - self.deq_ptr[t2]) as usize;
            assert!(valid <= pt, "VLQ occupancy exceeded partition depth");
            self.free_count_reg[t2] = pt - valid;
            t2 += 1;
        }
    }
}
