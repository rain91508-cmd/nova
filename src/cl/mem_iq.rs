//! MemIQCL: Memory cluster Issue Queue implementing ADR 0033 (global IQ ID +
//! 64-bit `consumer_mask` + counter-based wakeup + speculative early-complete /
//! NACK), ADR 0027 (STA/STD/LDA/AMO/SC decomposition and per-uop source
//! filtering), ADR 0020 narrowed (STA/STD dealloc-at-issue vs LDA/AMO/SC
//! dealloc-at-`fu_real_complete`), and ADR 0034 (SRE shadow + P7 position-domain
//! lazy squash), converted from `mem_iq_cl.py`.

use crate::cl::params::{
    CLUSTER_BASE_MEM, CLUSTER_MEM, IQ_SIZE_MEM, MAX_SRC_REGS, MAX_THREADS, MAX_WIDTH,
};
use crate::cl::types::{
    IQDispatchBatchReq, IQDispatchBatchResp, IQDispatchReq, IQIssueReq, IQWakeupMsg, InstSnapshot,
    MemUopType, SreThreadShadow, INST_SNAPSHOT_EMPTY, IQ_DISPATCH_BATCH_RESP_EMPTY,
    IQ_DISPATCH_REQ_EMPTY, SRE_THREAD_SHADOW_EMPTY,
};
use ratchet::{cl_component, cl_impl, probe, Caller, ClTrace, Pending, PendingBatch, ProbeState, ProbeVal};

pub const MEM_GLOBAL_IQ_SLOTS: usize = 64;
pub const MEM_MAX_PENDING_ADD_CONSUMERS: usize = MAX_WIDTH * (MAX_SRC_REGS + 2);
pub const MEM_MAX_PENDING_INC_SRC: usize = MAX_WIDTH * (MAX_SRC_REGS + 2);
pub const MEM_MAX_PENDING_COMPLETIONS: usize = IQ_SIZE_MEM;
pub const MEM_MAX_PENDING_WAKEUPS: usize = MAX_WIDTH * 2;

/// DEV-S5b operand-read port lanes (adjudication H2/H4, plan
/// DEV-S5). Scalar classes expand to their LSU port lanes: scalar
/// load lanes match `LOAD_PORTS` (3), scalar STA lanes match
/// `STORE_ADDR_PORTS` (2), one vector load lane and one vector
/// store lane match the vector entry, and one scalar STD data
/// lane (ADR 0027 split; STD routing is independent of STA and
/// bypasses FUPool, so it has no AGU slot). `fu_idx` on
/// `IQIssueReq` carries the lane index; FU-bound lanes 0..7 map
/// 1:1 onto the `NUM_FUS_MEM` (7) FUPool mem AGU slots, and the
/// STD lane index 7 never reaches FUPool (ReadOperandMem routes
/// STD to `execute_store_data`). DEV-S5c drives the registered
/// lane ready from per-lane skid occupancy; until then no
/// production driver exists and reset all-ready plus the
/// per-lane caller ready bound issue.
pub const MEM_LANE_SCALAR_LOAD: usize = 0;
pub const MEM_LANE_SCALAR_LOAD_1: usize = 1;
pub const MEM_LANE_SCALAR_LOAD_2: usize = 2;
pub const MEM_LANE_SCALAR_STA: usize = 3;
pub const MEM_LANE_SCALAR_STA_1: usize = 4;
pub const MEM_LANE_VECTOR_LOAD: usize = 5;
pub const MEM_LANE_VECTOR_STORE: usize = 6;
pub const MEM_LANE_SCALAR_STD: usize = 7;
pub const MEM_LANES: usize = 8;

/// Pipeline classes (DEV-S5a H2 census). Each class owns a
/// contiguous lane range above: load 0..3, STA 3..5, vector
/// load 5, vector store 6, STD 7.
pub const MEM_CLASS_SCALAR_LOAD: usize = 0;
pub const MEM_CLASS_SCALAR_STA: usize = 1;
pub const MEM_CLASS_VECTOR_LOAD: usize = 2;
pub const MEM_CLASS_VECTOR_STORE: usize = 3;
pub const MEM_CLASS_SCALAR_STD: usize = 4;
pub const MEM_CLASSES: usize = 5;

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct MemIQEntry {
    pub valid: bool,
    pub inst: InstSnapshot,
    pub tid: usize,
    pub uop_type: MemUopType,
    pub src_ready: [bool; MAX_SRC_REGS],
    pub all_srcs_ready: bool,
    pub is_non_spec: bool,
    pub seqnum: ProbeVal<u64>,
    pub rob_idx: usize,
    pub rob_gen: u8,
    pub alloc_no: i64,
    pub lq_idx: Option<usize>,
    pub sq_idx: Option<usize>,
    pub mb_index: Option<usize>,
    pub fs_idx: Option<usize>,
    pub consumer_mask: u64,
    pub pending_src_count: usize,
    pub issued: bool,
    pub acked_mask: u64,
    pub last_ack_mask: u64,
    pub producer_mask: u64,
    pub producer_tags: [u16; MEM_GLOBAL_IQ_SLOTS],
    pub paired_idx: Option<usize>,
    pub sre_id: Option<usize>,
    pub was_squashed: bool,
}

pub const MEM_IQ_ENTRY_EMPTY: MemIQEntry = MemIQEntry {
    valid: false,
    inst: INST_SNAPSHOT_EMPTY,
    tid: 0,
    uop_type: MemUopType::None,
    src_ready: [false; MAX_SRC_REGS],
    all_srcs_ready: false,
    is_non_spec: false,
    seqnum: ProbeVal::new(0),
    rob_idx: 0,
    rob_gen: 0,
    alloc_no: 0,
    lq_idx: None,
    sq_idx: None,
    mb_index: None,
    fs_idx: None,
    consumer_mask: 0,
    pending_src_count: 0,
    issued: false,
    acked_mask: 0,
    last_ack_mask: 0,
    producer_mask: 0,
    producer_tags: [crate::cl::types::ROB_TAG_NONE; MEM_GLOBAL_IQ_SLOTS],
    paired_idx: None,
    sre_id: None,
    was_squashed: false,
};

#[derive(Clone, Copy, Debug, ClTrace)]
struct MemPendingInsertBatch {
    count: usize,
    primary_indices: [usize; MAX_WIDTH],
    secondary_indices: [Option<usize>; MAX_WIDTH],
    reqs: [IQDispatchReq; MAX_WIDTH],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct MemAddConsumerOp {
    producer_local_idx: usize,
    consumer_global_id: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct MemIncSrcCountOp {
    consumer_local_idx: usize,
    producer_global_id: usize,
    producer_tag: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct MemMaskIdxOp {
    mask: u64,
    local_idx: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct MemIssueOp {
    idx: usize,
    uop_type: MemUopType,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{
        MemIQEntry, MEM_CLASS_SCALAR_LOAD, MEM_CLASS_SCALAR_STA, MEM_CLASS_SCALAR_STD,
        MEM_CLASS_VECTOR_LOAD, MEM_CLASS_VECTOR_STORE, MEM_GLOBAL_IQ_SLOTS,
        MEM_LANE_SCALAR_LOAD_2, MEM_LANE_SCALAR_STA_1, MEM_LANE_VECTOR_LOAD,
        MEM_LANE_VECTOR_STORE,
    };
    use crate::cl::params::MAX_SRC_REGS;
    use crate::cl::types::{
        IQDispatchReq, InstCategory, MemUopType, SreShadowEntry, SreThreadShadow, NUM_SRES,
        SRE_SQUASHING,
    };

    /// Pipeline class of an entry (DEV-S5a H2 census, DEV-S5b
    /// port lanes). Vector category wins over uop type (a vector
    /// store is a single STA-form entry on the vector store
    /// lane); scalar AMO/SC/LDA/None ride the scalar load class.
    pub fn mem_class(category: InstCategory, uop_type: MemUopType) -> usize {
        if category == InstCategory::VecLsuUnitStrideLoad {
            MEM_CLASS_VECTOR_LOAD
        } else if category == InstCategory::VecLsuUnitStrideStore {
            MEM_CLASS_VECTOR_STORE
        } else if uop_type == MemUopType::Sta {
            MEM_CLASS_SCALAR_STA
        } else if uop_type == MemUopType::Std {
            MEM_CLASS_SCALAR_STD
        } else {
            MEM_CLASS_SCALAR_LOAD
        }
    }

    /// Pipeline class owning operand-read lane `lane` (DEV-S5b).
    pub fn lane_class(lane: usize) -> usize {
        if lane <= MEM_LANE_SCALAR_LOAD_2 {
            MEM_CLASS_SCALAR_LOAD
        } else if lane <= MEM_LANE_SCALAR_STA_1 {
            MEM_CLASS_SCALAR_STA
        } else if lane == MEM_LANE_VECTOR_LOAD {
            MEM_CLASS_VECTOR_LOAD
        } else if lane == MEM_LANE_VECTOR_STORE {
            MEM_CLASS_VECTOR_STORE
        } else {
            MEM_CLASS_SCALAR_STD
        }
    }

    pub fn bit64(idx: usize) -> u64 {
        1u64.wrapping_shl(idx as u32)
    }

    pub fn sre_wrong_path(entry_rob_idx: usize, sre: SreShadowEntry) -> bool {
        if sre.state != SRE_SQUASHING {
            return false;
        }
        assert!(
            sre.max_entries > 0,
            "P7: SRE shadow lacks position meta (max_entries={})",
            sre.max_entries
        );
        let me = sre.max_entries as i64;
        let diff = (sre.tail_ptr as i64).wrapping_sub(entry_rob_idx as i64);
        let dist = ((diff % me).wrapping_add(me)) % me;
        let an = sre.alloc_count.wrapping_sub(dist);
        an > sre.boundary_pos
    }

    pub fn effective_sre(
        tid: usize,
        sre_id: usize,
        pending_shadows: &[(usize, SreThreadShadow)],
        state_shadows: &[SreThreadShadow],
    ) -> Option<SreShadowEntry> {
        if sre_id >= NUM_SRES || tid >= state_shadows.len() {
            return None;
        }
        let mut k = pending_shadows.len();
        while k > 0 {
            k -= 1;
            if pending_shadows[k].0 == tid && pending_shadows[k].1.valid {
                return Some(pending_shadows[k].1.entries[sre_id]);
            }
        }
        if state_shadows[tid].valid {
            return Some(state_shadows[tid].entries[sre_id]);
        }
        None
    }

    pub fn entry_is_wrong_path(
        was_squashed: bool,
        tid: usize,
        rob_idx: usize,
        sre_id: Option<usize>,
        pending_shadows: &[(usize, SreThreadShadow)],
        state_shadows: &[SreThreadShadow],
    ) -> bool {
        if was_squashed {
            return true;
        }
        if let Some(sid) = sre_id {
            if let Some(sre) = effective_sre(tid, sid, pending_shadows, state_shadows) {
                return sre_wrong_path(rob_idx, sre);
            }
        }
        false
    }

    /// Build a freshly initialized `MemIQEntry` with ADR-0027 source filtering:
    /// - `STA` tracks source 0 (RS1 base) only
    /// - `STD` tracks source 1 (RS2 data) only
    /// - `LDA` / `AMO` / `SC` / `None` track all sources
    pub fn build_mem_entry(req: IQDispatchReq, uop_type: MemUopType) -> MemIQEntry {
        let mut src_rdy = [false; MAX_SRC_REGS];
        let mut all_rdy = true;
        let mut s = 0;
        while s < req.num_src_regs && s < MAX_SRC_REGS {
            let is_vec_st = req.inst.category == crate::cl::types::InstCategory::VecLsuUnitStrideStore;
            let track = if uop_type == MemUopType::Sta && !is_vec_st {
                s == 0
            } else if uop_type == MemUopType::Std {
                s == 1
            } else {
                true
            };
            let r = if !track {
                true
            } else {
                req.ready_src_idx[s] || req.insert_ready_bits[s]
            };
            src_rdy[s] = r;
            if !r {
                all_rdy = false;
            }
            s += 1;
        }
        MemIQEntry {
            valid: true,
            inst: req.inst,
            tid: req.inst.tid,
            uop_type,
            src_ready: src_rdy,
            all_srcs_ready: all_rdy,
            is_non_spec: req.is_non_speculative,
            seqnum: req.inst.seqnum,
            rob_idx: req.inst.rob_idx,
            rob_gen: req.inst.rob_gen,
            alloc_no: req.inst.alloc_no,
            lq_idx: req.lq_idx,
            sq_idx: req.sq_idx,
            mb_index: req.mb_index,
            fs_idx: req.fs_idx,
            consumer_mask: 0,
            pending_src_count: 0,
            issued: false,
            acked_mask: 0,
            last_ack_mask: 0,
            producer_mask: 0,
            producer_tags: [crate::cl::types::ROB_TAG_NONE; MEM_GLOBAL_IQ_SLOTS],
            paired_idx: None,
            sre_id: req.sre_id,
            was_squashed: false,
        }
    }
}

#[cl_component]
pub struct MemIQCL<
    const IQ_SIZE: usize = IQ_SIZE_MEM,
    const CLUSTER_BASE: usize = CLUSTER_BASE_MEM,
    const ISSUE_W: usize = 1,
    const NT: usize = MAX_THREADS,
> {
    // Persistent IQ storage and N x N age matrix (mutated only in #[commit]).
    #[state(default = [MEM_IQ_ENTRY_EMPTY; IQ_SIZE])]
    pub state_entries: [MemIQEntry; IQ_SIZE],
    #[state(default = [[false; IQ_SIZE]; IQ_SIZE])]
    pub state_age_matrix: [[bool; IQ_SIZE]; IQ_SIZE],
    #[state(default = [SRE_THREAD_SHADOW_EMPTY; NT])]
    pub state_sre_shadow: [SreThreadShadow; NT],
    // Registered per-lane ready (DEV-S5a, H4): select reads only
    // this flop, never a combinational downstream ready chain.
    // Reset all-ready preserves pre-S5a behavior until DEV-S5c
    // drives it from the lane skids.
    #[state(default = [true; MEM_LANES])]
    pub state_lane_ready: [bool; MEM_LANES],
    #[probe(state, layer = "debug", default = false)]
    pub state_tag_mismatch_error: ProbeState<bool>,
    #[probe(state, layer = "debug", default = 0)]
    pub state_diag_cycle: ProbeState<u64>,

    // Layer 1 pending buffers.
    #[pending]
    pending_inserts: Pending<MemPendingInsertBatch>,
    #[pending(vis = bypass)]
    pending_add_consumers: PendingBatch<MemAddConsumerOp, MEM_MAX_PENDING_ADD_CONSUMERS>,
    #[pending]
    pending_increment_src_counts: PendingBatch<MemIncSrcCountOp, MEM_MAX_PENDING_INC_SRC>,
    #[pending(vis = bypass)]
    pending_fu_real_completes: PendingBatch<usize, MEM_MAX_PENDING_COMPLETIONS>,
    #[pending(vis = bypass)]
    pending_fu_early_completes: PendingBatch<usize, MEM_MAX_PENDING_COMPLETIONS>,
    #[pending(vis = bypass)]
    pending_fu_nacks: PendingBatch<usize, MEM_MAX_PENDING_COMPLETIONS>,
    #[pending]
    pending_wakeups: PendingBatch<IQWakeupMsg, MEM_MAX_PENDING_WAKEUPS>,
    #[pending]
    pending_nacks: PendingBatch<IQWakeupMsg, MEM_MAX_PENDING_WAKEUPS>,
    #[pending(vis = bypass)]
    pending_sre_shadow: PendingBatch<(usize, SreThreadShadow), NT>,
    // Lane-ready presentation, registered at commit (not bypass:
    // a presentation in cycle T gates select from cycle T+1).
    #[pending]
    pending_lane_ready: Pending<[bool; MEM_LANES]>,
    #[pending]
    pending_non_spec_release: Pending<usize>,

    // Layer 2-4 -> Layer 5 deferred mutations.
    #[pending]
    pending_issues: PendingBatch<MemIssueOp, ISSUE_W>,
    #[pending]
    pending_was_squashed: PendingBatch<usize, IQ_SIZE>,
    #[pending]
    next_real_dealloc: PendingBatch<usize, MEM_MAX_PENDING_COMPLETIONS>,
    #[pending]
    next_early_ack: PendingBatch<MemMaskIdxOp, MEM_MAX_PENDING_COMPLETIONS>,
    #[pending]
    next_nack_clear: PendingBatch<usize, MEM_MAX_PENDING_COMPLETIONS>,

    // Caller outputs. One issue caller per operand-read lane
    // (DEV-S5b); IEW binds lane L to ReadOperandMem lane L.
    #[caller]
    pub iq_issue: [Caller<IQIssueReq, ()>; MEM_LANES],
    #[caller]
    pub broadcast_wakeup: Caller<IQWakeupMsg, ()>,
    #[caller]
    pub broadcast_nack: Caller<IQWakeupMsg, ()>,
}

impl<const IQ_SIZE: usize, const CLUSTER_BASE: usize, const ISSUE_W: usize, const NT: usize>
    MemIQCL<IQ_SIZE, CLUSTER_BASE, ISSUE_W, NT>
{
    pub fn construct() -> Self {
        assert!(IQ_SIZE >= 2 && CLUSTER_BASE + IQ_SIZE <= MEM_GLOBAL_IQ_SLOTS);
        assert!(ISSUE_W >= 1 && NT >= 1);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const IQ_SIZE: usize, const CLUSTER_BASE: usize, const ISSUE_W: usize, const NT: usize>
    MemIQCL<IQ_SIZE, CLUSTER_BASE, ISSUE_W, NT>
{
    fn committed_free_count(&self) -> usize {
        let mut used = 0usize;
        let mut i = 0;
        while i < IQ_SIZE {
            if self.state_entries[i].valid {
                used = used.wrapping_add(1);
            }
            i += 1;
        }
        let sz = IQ_SIZE;
        sz.wrapping_sub(used)
    }

    /// Pure committed free-slot query (Route A backref replacement).
    #[callee]
    pub fn free_count(&self) -> usize {
        self.committed_free_count()
    }

    #[callee]
    pub fn free_count_dispatch(&self) -> usize {
        self.committed_free_count()
    }

    /// Batched dispatch (ADR 0033 §2 + ADR 0027 STA/STD splitting).
    /// Stores allocate 2 slots (returns STA primary index; STD index is internal).
    /// Loads / other ops allocate 1 slot.
    #[callee(rdy = !self.pending_inserts.valid() && self.committed_free_count() >= 2)]
    pub fn iq_dispatch(&mut self, batch: IQDispatchBatchReq) -> IQDispatchBatchResp {
        let mut resp = IQ_DISPATCH_BATCH_RESP_EMPTY;
        let mut taken = [false; IQ_SIZE];
        let mut sec = [None; MAX_WIDTH];
        let mut reqs = [IQ_DISPATCH_REQ_EMPTY; MAX_WIDTH];
        let limit = if batch.count > MAX_WIDTH {
            MAX_WIDTH
        } else {
            batch.count
        };
        let mut ri = 0usize;
        while ri < limit {
            let req = batch.reqs[ri];
            if req.is_store
                && req.inst.category != crate::cl::types::InstCategory::VecLsuUnitStrideStore
            {
                let mut sta: Option<usize> = None;
                let mut std_i: Option<usize> = None;
                let mut i = 0;
                while i < IQ_SIZE {
                    if !self.state_entries[i].valid && !taken[i] {
                        if sta.is_none() {
                            sta = Some(i);
                        } else {
                            std_i = Some(i);
                            break;
                        }
                    }
                    i += 1;
                }
                if let (Some(a), Some(d)) = (sta, std_i) {
                    taken[a] = true;
                    taken[d] = true;
                    resp.indices[resp.count] = a;
                    resp.secondary_indices[resp.count] = Some(d);
                    sec[resp.count] = Some(d);
                    reqs[resp.count] = req;
                    resp.count = resp.count.wrapping_add(1);
                } else {
                    break;
                }
            } else {
                let mut found: Option<usize> = None;
                let mut i = 0;
                while i < IQ_SIZE {
                    if !self.state_entries[i].valid && !taken[i] {
                        found = Some(i);
                        break;
                    }
                    i += 1;
                }
                if let Some(idx) = found {
                    taken[idx] = true;
                    resp.indices[resp.count] = idx;
                    sec[resp.count] = None;
                    reqs[resp.count] = req;
                    resp.count = resp.count.wrapping_add(1);
                } else {
                    break;
                }
            }
            ri += 1;
        }
        if resp.count > 0 {
            self.pending_inserts.set(MemPendingInsertBatch {
                count: resp.count,
                primary_indices: resp.indices,
                secondary_indices: sec,
                reqs,
            });
        }
        resp
    }

    #[callee(vis = bypass)]
    pub fn add_consumer(&mut self, producer_local_idx: usize, consumer_global_id: usize) {
        if producer_local_idx < IQ_SIZE && consumer_global_id < MEM_GLOBAL_IQ_SLOTS {
            self.pending_add_consumers.push(MemAddConsumerOp {
                producer_local_idx,
                consumer_global_id,
            });
        }
    }

    #[callee]
    pub fn increment_src_count(
        &mut self,
        consumer_local_idx: usize,
        producer_global_id: usize,
        producer_tag: u16,
    ) {
        if consumer_local_idx < IQ_SIZE && producer_global_id < MEM_GLOBAL_IQ_SLOTS {
            self.pending_increment_src_counts.push(MemIncSrcCountOp {
                consumer_local_idx,
                producer_global_id,
                producer_tag,
            });
        }
    }

    #[callee(vis = bypass)]
    pub fn fu_real_complete(&mut self, producer_local_idx: usize) {
        if producer_local_idx < IQ_SIZE {
            self.pending_fu_real_completes.push(producer_local_idx);
        }
    }

    #[callee(vis = bypass)]
    pub fn fu_early_complete(&mut self, producer_local_idx: usize) {
        if producer_local_idx < IQ_SIZE {
            self.pending_fu_early_completes.push(producer_local_idx);
        }
    }

    #[callee(vis = bypass)]
    pub fn fu_nack(&mut self, producer_local_idx: usize) {
        if producer_local_idx < IQ_SIZE {
            self.pending_fu_nacks.push(producer_local_idx);
        }
    }

    #[callee]
    pub fn wb_wakeup(&mut self, msg: IQWakeupMsg) {
        self.pending_wakeups.push(msg);
    }

    #[callee]
    pub fn wb_nack(&mut self, msg: IQWakeupMsg) {
        self.pending_nacks.push(msg);
    }

    #[callee(vis = bypass)]
    pub fn set_sre_shadow(&mut self, tid: usize, shadow: SreThreadShadow) {
        if tid < NT {
            self.pending_sre_shadow.push((tid, shadow));
        }
    }

    /// Non-speculative release (DEV-S5d): an `is_non_spec`
    /// entry is ineligible in select until this release names
    /// its `rob_idx`. The release clears every entry with
    /// that `rob_idx`, so a split STA/STD pair releases
    /// together. Same form as the integer IQ release.
    #[callee(rdy = !self.pending_non_spec_release.valid())]
    pub fn schedule_non_spec(&mut self, rob_idx: usize) {
        self.pending_non_spec_release.set(rob_idx);
    }

    /// Present per-lane ready levels (DEV-S5a form, DEV-S5b port
    /// lanes). Level semantics: the presented vector is
    /// registered at commit and holds until the next presentation;
    /// select in the presentation cycle still reads the previous
    /// registered value (H4, no combinational ready chain into
    /// age select). DEV-S5c drives this every cycle from the lane
    /// skid occupancy; until then no production driver exists and
    /// the reset all-ready value preserves existing behavior.
    #[callee]
    pub fn set_lane_ready(&mut self, ready: [bool; MEM_LANES]) {
        self.pending_lane_ready.set(ready);
    }

    /// ADR 0033 §10 / §12: same-cycle wakeup & NACK broadcasts.
    #[once]
    pub fn up_broadcast(&mut self) {
        let base = CLUSTER_BASE;
        let ac_slice = self.pending_add_consumers.as_slice();

        for p_idx in self.pending_fu_real_completes.drain() {
            let e = self.state_entries[p_idx];
            if e.valid {
                let mut mask = e.consumer_mask & !e.acked_mask;
                let mut aci = 0;
                while aci < ac_slice.len() {
                    if ac_slice[aci].producer_local_idx == p_idx {
                        mask |= pure::bit64(ac_slice[aci].consumer_global_id) & !e.acked_mask;
                    }
                    aci += 1;
                }
                if mask != 0 && self.broadcast_wakeup.rdy() {
                    self.broadcast_wakeup.call(IQWakeupMsg {
                        producer_gid: base.wrapping_add(p_idx),
                        producer_seqnum: e.seqnum,
                        producer_tag: crate::cl::types::pure::rob_tag_pack(e.rob_gen, e.rob_idx),
                        mask,
                    });
                }
                self.next_real_dealloc.push(p_idx);
            }
        }

        for p_idx in self.pending_fu_early_completes.drain() {
            let e = self.state_entries[p_idx];
            if e.valid {
                let mut mask = e.consumer_mask;
                let mut aci = 0;
                while aci < ac_slice.len() {
                    if ac_slice[aci].producer_local_idx == p_idx {
                        mask |= pure::bit64(ac_slice[aci].consumer_global_id);
                    }
                    aci += 1;
                }
                if mask != 0 && self.broadcast_wakeup.rdy() {
                    self.broadcast_wakeup.call(IQWakeupMsg {
                        producer_gid: base.wrapping_add(p_idx),
                        producer_seqnum: e.seqnum,
                        producer_tag: crate::cl::types::pure::rob_tag_pack(e.rob_gen, e.rob_idx),
                        mask,
                    });
                }
                self.next_early_ack.push(MemMaskIdxOp {
                    mask,
                    local_idx: p_idx,
                });
            }
        }

        for p_idx in self.pending_fu_nacks.drain() {
            let e = self.state_entries[p_idx];
            if e.valid {
                let mask = e.last_ack_mask;
                if mask != 0 && self.broadcast_nack.rdy() {
                    self.broadcast_nack.call(IQWakeupMsg {
                        producer_gid: base.wrapping_add(p_idx),
                        producer_seqnum: e.seqnum,
                        producer_tag: crate::cl::types::pure::rob_tag_pack(e.rob_gen, e.rob_idx),
                        mask,
                    });
                }
                self.next_nack_clear.push(p_idx);
            }
        }
    }

    /// Select + issue oldest-ready memory micro-ops per operand-
    /// read port lane (ADR 0027 / ADR 0033 / ADR 0034; DEV-S5b H2/H4).
    #[once]
    pub fn up_process(&mut self) {
        let p_sre = self.pending_sre_shadow.as_slice();
        let s_sre = &self.state_sre_shadow;

        // Pre-pass: sticky-mark ALL squashed entries before select.
        let mut ppi = 0;
        while ppi < IQ_SIZE {
            let e = self.state_entries[ppi];
            if e.valid && !e.issued && !e.was_squashed {
                if pure::entry_is_wrong_path(
                    e.was_squashed,
                    e.tid,
                    e.rob_idx,
                    e.sre_id,
                    p_sre,
                    s_sre,
                ) {
                    self.pending_was_squashed.push(ppi);
                }
            }
            ppi += 1;
        }

        // DEV-S5b per-port-lane select (H2/H4). Eligibility and
        // class decode are computed once from committed state.
        // Lanes fill in lane order (scalar load ports, scalar STA
        // ports, vector load, vector store, STD data); each lane
        // takes the oldest ready unclaimed entry of its class, so
        // within a class the oldest entries take the lowest ready
        // port lanes and up to `LOAD_PORTS` scalar loads (resp.
        // `STORE_ADDR_PORTS` STA) issue in one cycle. A lane whose
        // registered ready is false, or whose operand-read lane
        // caller is not ready, offers nothing: its class candidate
        // stays unissued (a younger same-class entry may still
        // take a later ready port lane) and retries next cycle,
        // while other lanes proceed the same cycle. The registered
        // `state_lane_ready` flop is the H4 ready boundary (about
        // 1 FO4 into the lane mask, no combinational ready chain
        // from downstream into age select); the caller ready is a
        // same-cycle occupancy guard only, and DEV-S5c replaces
        // reliance on it with registered skid ready. No common-case
        // merge-point deferral: select latency and issue cycle are
        // unchanged for the all-ready case.
        let mut eligible = [false; IQ_SIZE];
        let mut class_of = [0usize; IQ_SIZE];
        let mut ei = 0;
        while ei < IQ_SIZE {
            let e = self.state_entries[ei];
            class_of[ei] = pure::mem_class(e.inst.category, e.uop_type);
            if e.valid && !e.issued && e.all_srcs_ready {
                let entry_sq = pure::entry_is_wrong_path(
                    e.was_squashed,
                    e.tid,
                    e.rob_idx,
                    e.sre_id,
                    p_sre,
                    s_sre,
                );
                eligible[ei] = entry_sq || !e.is_non_spec;
            }
            ei += 1;
        }

        let mut claimed = [false; IQ_SIZE];
        let mut issued_n = 0;
        let mut lane = 0;
        while lane < MEM_LANES && issued_n < ISSUE_W {
            if self.state_lane_ready[lane] && self.iq_issue[lane].rdy() {
                let class = pure::lane_class(lane);
                // Oldest eligible unclaimed entry of this class.
                let mut sel: Option<usize> = None;
                let mut i = 0;
                while i < IQ_SIZE {
                    if eligible[i] && !claimed[i] && class_of[i] == class {
                        let mut is_oldest = true;
                        let mut j = 0;
                        while j < IQ_SIZE {
                            if j != i
                                && eligible[j]
                                && !claimed[j]
                                && class_of[j] == class
                                && self.state_age_matrix[j][i]
                            {
                                is_oldest = false;
                                break;
                            }
                            j += 1;
                        }
                        if is_oldest {
                            sel = Some(i);
                            break;
                        }
                    }
                    i += 1;
                }
                if let Some(sel) = sel {
                    claimed[sel] = true;
                    let e = self.state_entries[sel];
                    let mut inst = e.inst;
                    inst.cluster_id = CLUSTER_MEM;
                    inst.iq_local_id = sel;
                    let squashed = pure::entry_is_wrong_path(
                        e.was_squashed,
                        e.tid,
                        e.rob_idx,
                        e.sre_id,
                        p_sre,
                        s_sre,
                    );
                    self.iq_issue[lane].call(IQIssueReq {
                        inst,
                        fu_idx: lane as i32,
                        squashed,
                        uop_type: e.uop_type,
                        lq_idx: e.lq_idx,
                        sq_idx: e.sq_idx,
                        mb_index: e.mb_index,
                        fs_idx: e.fs_idx,
                        rob_idx: e.rob_idx,
                        rob_gen: e.rob_gen,
                        alloc_no: e.alloc_no,
                        sre_id: e.sre_id,
                    });
                    self.pending_issues.push(MemIssueOp {
                        idx: sel,
                        uop_type: e.uop_type,
                    });
                    issued_n += 1;
                }
            }
            lane += 1;
        }
    }

    #[commit]
    pub fn commit(&mut self) {
        probe!(self.state_diag_cycle += 1);
        let base = CLUSTER_BASE;

        // 1. STA/STD dealloc-at-issue (ADR 0020 narrowed); LDA/AMO/SC/None mark issued=true (ADR 0033 §9).
        for op in self.pending_issues.drain() {
            if op.uop_type == MemUopType::Sta || op.uop_type == MemUopType::Std {
                self.state_entries[op.idx] = MEM_IQ_ENTRY_EMPTY;
                let mut j = 0;
                while j < IQ_SIZE {
                    self.state_age_matrix[op.idx][j] = false;
                    self.state_age_matrix[j][op.idx] = false;
                    j += 1;
                }
            } else {
                self.state_entries[op.idx].issued = true;
            }
        }

        // 1a. Apply non-speculative release (DEV-S5d).
        if let Some(target_rob_idx) = self.pending_non_spec_release.try_consume() {
            let mut i = 0;
            while i < IQ_SIZE {
                if self.state_entries[i].valid
                    && self.state_entries[i].is_non_spec
                    && self.state_entries[i].rob_idx == target_rob_idx
                {
                    self.state_entries[i].is_non_spec = false;
                }
                i += 1;
            }
        }

        // 1b. Apply sticky was_squashed flags (ADR 0034 §5).
        for idx in self.pending_was_squashed.drain() {
            self.state_entries[idx].was_squashed = true;
        }

        // 3. Apply dispatch inserts (STA/STD/LDA/AMO/SC splitting).
        if let Some(batch) = self.pending_inserts.try_consume() {
            let mut bi = 0;
            while bi < batch.count {
                let p_idx = batch.primary_indices[bi];
                let req = batch.reqs[bi];
                if req.is_store {
                    let primary_uop = if req.is_load {
                        MemUopType::Amo
                    } else if req.is_sc {
                        MemUopType::Sc
                    } else {
                        MemUopType::Sta
                    };
                    self.state_entries[p_idx] = pure::build_mem_entry(req, primary_uop);
                    let mut j = 0;
                    while j < IQ_SIZE {
                        if self.state_entries[j].valid && j != p_idx {
                            self.state_age_matrix[j][p_idx] = true;
                        }
                        j += 1;
                    }
                    if let Some(s_idx) = batch.secondary_indices[bi] {
                        self.state_entries[s_idx] = pure::build_mem_entry(req, MemUopType::Std);
                        let mut k = 0;
                        while k < IQ_SIZE {
                            if self.state_entries[k].valid && k != s_idx {
                                self.state_age_matrix[k][s_idx] = true;
                            }
                            k += 1;
                        }
                        self.state_entries[p_idx].paired_idx = Some(s_idx);
                        self.state_entries[s_idx].paired_idx = Some(p_idx);
                    }
                } else {
                    let uop = if req.is_load {
                        MemUopType::Lda
                    } else {
                        MemUopType::None
                    };
                    self.state_entries[p_idx] = pure::build_mem_entry(req, uop);
                    let mut j = 0;
                    while j < IQ_SIZE {
                        if self.state_entries[j].valid && j != p_idx {
                            self.state_age_matrix[j][p_idx] = true;
                        }
                        j += 1;
                    }
                }
                bi += 1;
            }
        }

        // 3b. Apply add_consumer ops (ADR 0033 §3).
        for ac in self.pending_add_consumers.drain() {
            if self.state_entries[ac.producer_local_idx].valid {
                self.state_entries[ac.producer_local_idx].consumer_mask |=
                    pure::bit64(ac.consumer_global_id);
            }
        }

        // 3b'. Apply increment_src_count ops (ADR 0033 §4, §5).
        for ic in self.pending_increment_src_counts.drain() {
            let c_idx = ic.consumer_local_idx;
            let p_bit = pure::bit64(ic.producer_global_id);
            if self.state_entries[c_idx].valid
                && (self.state_entries[c_idx].producer_mask & p_bit) == 0
            {
                self.state_entries[c_idx].pending_src_count =
                    self.state_entries[c_idx].pending_src_count.wrapping_add(1);
                self.state_entries[c_idx].producer_mask |= p_bit;
                self.state_entries[c_idx].producer_tags[ic.producer_global_id] =
                    ic.producer_tag;
                if self.state_entries[c_idx].pending_src_count > 0 {
                    self.state_entries[c_idx].all_srcs_ready = false;
                }
            }
        }

        // 3c. Apply fu_real_complete deallocs (P3 G3 single-fire assertion).
        let mut seen_fire = [false; IQ_SIZE];
        for p_idx in self.next_real_dealloc.drain() {
            assert!(
                !seen_fire[p_idx],
                "[MEMIQ_SINGLEFIRE] idx={p_idx} double fu_real_complete in one tick"
            );
            seen_fire[p_idx] = true;
            self.state_entries[p_idx] = MEM_IQ_ENTRY_EMPTY;
            let mut j = 0;
            while j < IQ_SIZE {
                self.state_age_matrix[p_idx][j] = false;
                self.state_age_matrix[j][p_idx] = false;
                j += 1;
            }
        }

        // 3d. Apply wb_wakeup decrements (ADR 0033 §4, §10).
        for w in self.pending_wakeups.drain() {
            let p_bit = pure::bit64(w.producer_gid);
            let mut i = 0;
            while i < IQ_SIZE {
                if self.state_entries[i].valid {
                    let my_bit = pure::bit64(base.wrapping_add(i));
                    if (w.mask & my_bit) != 0 && (self.state_entries[i].producer_mask & p_bit) != 0
                    {
                        let exp = self.state_entries[i].producer_tags[w.producer_gid];
                        if exp != crate::cl::types::ROB_TAG_NONE && exp != w.producer_tag {
                            probe!(self.state_tag_mismatch_error = true);
                        } else if self.state_entries[i].pending_src_count > 0 {
                            self.state_entries[i].pending_src_count =
                                self.state_entries[i].pending_src_count.wrapping_sub(1);
                            if self.state_entries[i].pending_src_count == 0
                                && !self.state_entries[i].issued
                            {
                                self.state_entries[i].all_srcs_ready = true;
                            }
                        }
                    }
                }
                i += 1;
            }
        }

        // 3e. Apply fu_early_complete ack snapshots (ADR 0033 §12).
        for ec in self.next_early_ack.drain() {
            if self.state_entries[ec.local_idx].valid {
                self.state_entries[ec.local_idx].last_ack_mask = ec.mask;
                self.state_entries[ec.local_idx].acked_mask |= ec.mask;
            }
        }

        // 3f. Apply fu_nack acked_mask clears (ADR 0033 §12).
        for p_idx in self.next_nack_clear.drain() {
            if self.state_entries[p_idx].valid {
                self.state_entries[p_idx].acked_mask = 0;
            }
        }

        // 3g. Apply wb_nack increments (ADR 0033 §12).
        for nk in self.pending_nacks.drain() {
            let p_bit = pure::bit64(nk.producer_gid);
            let mut i = 0;
            while i < IQ_SIZE {
                if self.state_entries[i].valid {
                    let my_bit = pure::bit64(base.wrapping_add(i));
                    if (nk.mask & my_bit) != 0 && (self.state_entries[i].producer_mask & p_bit) != 0
                    {
                        let exp = self.state_entries[i].producer_tags[nk.producer_gid];
                        if exp != crate::cl::types::ROB_TAG_NONE && exp != nk.producer_tag {
                            probe!(self.state_tag_mismatch_error = true);
                        } else {
                            self.state_entries[i].pending_src_count =
                                self.state_entries[i].pending_src_count.wrapping_add(1);
                            if self.state_entries[i].all_srcs_ready
                                && !self.state_entries[i].issued
                            {
                                self.state_entries[i].all_srcs_ready = false;
                            }
                        }
                    }
                }
                i += 1;
            }
        }

        // 6b. Register presented lane ready (DEV-S5a, H4).
        if let Some(ready) = self.pending_lane_ready.try_consume() {
            self.state_lane_ready = ready;
        }

        // 7. Commit SRE shadow (ADR 0034).
        for (tid, shadow) in self.pending_sre_shadow.drain() {
            self.state_sre_shadow[tid] = shadow;
        }
    }
}
