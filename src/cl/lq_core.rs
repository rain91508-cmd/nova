//! LQCoreCL: Load Queue + physical-address violation detector + store-forwarding
//! trigger + D-Cache response & L1/L2 speculation shift registers, converted from
//! `lq_core_cl.py` (`LSQ_Block_Spec.md` §§2.1, 2.5, 3.3, 3.7, ADR 0033 Q15/Q16,
//! Design B derived commit hold).
//!
//! Architecture & invariants:
//! - Per-thread partitioned LQ entry array with `LQEntry` FSM (`IDLE` ->
//!   `TRANSLATED` -> `ISSUED` / `STALLED` -> `COMPLETED` / `FAULTED`).
//! - Physical-address-only violation CAM (`violation_check`): scans younger
//!   completed/issued loads (`entry.sq_snap > store_sq_alloc`) for byte-range
//!   PA overlap and latches sticky per-thread violation state (`violation_ack`
//!   clears it; increments `state_perf_store_violation`).
//! - Store-forwarding trigger (`forward_query` -> `SQStoreCL`):
//!   * `FWD_FULL`: immediate completion + `finalize_load_data` (sign/zero-extend
//!     + RISC-V FLW/FLH NaN-boxing) + `lsq_execute_resp` + `fu_real_complete` +
//!     `sb_set_reg`.
//!   * `FWD_PARTIAL` / `FWD_WAIT_DATA`: stalls entry (`LQ_FSM_STALLED`) and fires
//!     `fu_nack` + cancels shift-register speculation.
//!   * `FWD_NONE`: issues `LoadToDCacheReq` up to `DCACHE_RD_PORTS` per cycle.
//! - D-Cache response handling (`dcache_resp` FIFO): merges split fragments,
//!   applies `finalize_load_data`, fires `set_reservation` (LR) / `set_amo_data`
//!   (AMO), `lsq_execute_resp`, `fu_real_complete`, and `sb_set_reg`.
//! - ADR-0033 §12 Q15/Q16: L1 and L2 speculation shift registers firing
//!   `fu_early_complete`, cancelled on real completion, stall/NACK, or squash.
//! - Design B derived commit hold (`oldest_unscanned_update` + `commit_loads`):
//!   holds LQ head pop while `sq_oldest_unscanned` is older than the load's
//!   `sq_snap`.

use crate::cl::params::{
    DCACHE_READ_PORTS, ISS_LAT, L1_HIT_LAT, L2_HIT_LAT,
    LQ_SIZE, MAX_DEST_REGS, MAX_THREADS,
};
use crate::cl::types::{
    FUEarlyCompleteMsg, FaultInfo, IEWCommitLsqSquash, LQCommitLoadsReq, LQCoreInsertReq, LQForwardQueryReq,
    LQForwardQueryResp, LQSetExecFieldsReq, LQSetPhysAddrReq, LQSnoopInvReq, LQViolationCheckReq,
    LSQExecVecLoadReq, LSQExecuteRespBundle, LoadDCacheResp, LoadToDCacheReq, SplitRecord, VecLsuPayload, VEC_LSU_PAYLOAD_EMPTY, FAULT_NONE, FWD_FULL,
    FWD_NONE, FWD_PARTIAL, FWD_WAIT_DATA, LQ_FSM_COMPLETED, LQ_FSM_FAULTED, LQ_FSM_IDLE,
    LQ_FSM_ISSUED, LQ_FSM_STALLED, LQ_FSM_TRANSLATED, MEM_TYPE_CACHEABLE, SPLIT_RECORD_EMPTY,
};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Pending, PendingBatch};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LQShiftSlot {
    pub valid: bool,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub seqnum: u64,
}

pub const LQ_SHIFT_SLOT_EMPTY: LQShiftSlot = LQShiftSlot {
    valid: false,
    cluster_id: 0,
    iq_local_id: 0,
    seqnum: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct LQEntry {
    pub valid: bool,
    pub seqnum: u64,
    pub rob_idx: usize,
    pub alloc_no: i64,
    pub sre_id: Option<usize>,
    pub phys_addr: u64,
    pub size: u8,
    pub is_signed: bool,
    pub eff_addr_valid: bool,
    pub completed: bool,
    pub exec_received: bool,
    pub lda_issued: bool,
    pub sq_head: usize,
    pub data: u64,
    pub pc: u64,
    pub strictly_ordered: bool,
    pub possible_load_violation: bool,
    pub split: SplitRecord,
    pub fsm: u8,
    pub tid: usize,
    pub dest_phys_reg: usize,
    pub dest_valid: bool,
    pub is_lr: bool,
    pub is_data_prefetch: bool,
    pub force_virt: bool,
    pub is_atomic: bool,
    pub is_acquire: bool,
    pub sq_idx: Option<usize>,
    pub stalled: bool,
    pub stalling_store_seq: u64,
    pub waiting_sq_idx: Option<usize>,
    pub sq_snap: i64,
    pub vaddr: u64,
    pub frag0_data: u64,
    pub frag0_fault: FaultInfo,
    pub frag0_received: bool,
    pub frag1_data: u64,
    pub frag1_fault: FaultInfo,
    pub frag1_received: bool,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub is_vec: bool,
    pub vec_payload: VecLsuPayload,
    pub vec_elem_idx: usize,
    pub vec_accum: u128,
}

pub const LQ_ENTRY_EMPTY: LQEntry = LQEntry {
    valid: false,
    seqnum: 0,
    rob_idx: 0,
    alloc_no: 0,
    sre_id: None,
    phys_addr: 0,
    size: 0,
    is_signed: false,
    eff_addr_valid: false,
    completed: false,
    exec_received: false,
    lda_issued: false,
    sq_head: 0,
    data: 0,
    pc: 0,
    strictly_ordered: false,
    possible_load_violation: false,
    split: SPLIT_RECORD_EMPTY,
    fsm: LQ_FSM_IDLE,
    tid: 0,
    dest_phys_reg: 0,
    dest_valid: false,
    is_lr: false,
    is_data_prefetch: false,
    force_virt: false,
    is_atomic: false,
    is_acquire: false,
    sq_idx: None,
    stalled: false,
    stalling_store_seq: 0,
    waiting_sq_idx: None,
    sq_snap: 0,
    vaddr: 0,
    frag0_data: 0,
    frag0_fault: FAULT_NONE,
    frag0_received: false,
    frag1_data: 0,
    frag1_fault: FAULT_NONE,
    frag1_received: false,
    cluster_id: 0,
    iq_local_id: 0,
    is_vec: false,
    vec_payload: VEC_LSU_PAYLOAD_EMPTY,
    vec_elem_idx: 0,
    vec_accum: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct LQStepDelta<
    const LQ_SZ: usize,
    const NT: usize,
    const L1_DEPTH: usize,
    const L2_DEPTH: usize,
> {
    lq: [LQEntry; LQ_SZ],
    head: [usize; NT],
    tail: [usize; NT],
    count: [usize; NT],
    l1_shift: [LQShiftSlot; L1_DEPTH],
    l2_shift: [LQShiftSlot; L2_DEPTH],
    sq_oldest_unscanned: [i64; NT],
    viol_valid: [bool; NT],
    viol_store_seq: [u64; NT],
    viol_store_pc: [u64; NT],
    viol_load_seq: [u64; NT],
    viol_load_pc: [u64; NT],
    viol_load_rob_idx: [usize; NT],
    viol_load_sre_id: [i8; NT],
    perf_store_violation: u64,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::LQEntry;
    use crate::cl::params::{FLAT_INDEX_BASE_FLOAT, FLAT_INDEX_BASE_VEC, MAX_DEST_REGS};
    use crate::cl::types::{FaultInfo, LSQExecuteRespBundle, WB_INFO_EMPTY};

    /// Sign/zero-extend load data + RISC-V FLW/FLH NaN-boxing (FLEN=64).
    pub fn finalize_load_data(data: u64, size: u8, is_signed: bool, dest_flat: usize) -> u64 {
        let mut val = if size >= 8 {
            data
        } else if is_signed {
            let bits = (size as u32).wrapping_mul(8);
            let shift = 64u32.wrapping_sub(bits);
            ((data.wrapping_shl(shift)) as i64).wrapping_shr(shift) as u64
        } else {
            let bits = (size as u32).wrapping_mul(8);
            let mask = (1u64.wrapping_shl(bits)).wrapping_sub(1);
            data & mask
        };
        if dest_flat >= FLAT_INDEX_BASE_FLOAT && dest_flat < FLAT_INDEX_BASE_VEC {
            if size == 4 {
                val |= 0xFFFF_FFFF_0000_0000;
            } else if size == 2 {
                val |= 0xFFFF_FFFF_FFFF_0000;
            }
        }
        val
    }

    pub fn pa_overlaps(a_addr: u64, a_size: u8, b_addr: u64, b_size: u8) -> bool {
        if a_size == 0 || b_size == 0 {
            return false;
        }
        let a_end = a_addr.wrapping_add(a_size as u64);
        let b_end = b_addr.wrapping_add(b_size as u64);
        a_addr < b_end && b_addr < a_end
    }

    pub fn insert_vec_elem(accum: u128, elem_idx: usize, elem_size: u8, data: u64) -> u128 {
        let bits: u32 = match elem_size {
            1 => 8,
            2 => 16,
            4 => 32,
            _ => 64,
        };
        let mask: u128 = if bits >= 64 {
            0xFFFF_FFFF_FFFF_FFFFu128
        } else {
            (1u128 << bits) - 1
        };
        let shift = (elem_idx as u32).wrapping_mul(bits);
        if shift >= 128 {
            return accum;
        }
        (accum & !(mask << shift)) | (((data as u128) & mask) << shift)
    }

    pub fn build_vec_exec_resp(
        e: &LQEntry,
        vec_result: u128,
        fault: FaultInfo,
    ) -> LSQExecuteRespBundle<MAX_DEST_REGS> {
        let mut wb = WB_INFO_EMPTY;
        wb.dest_phys_reg[0] = e.dest_phys_reg;
        wb.cluster_id = e.cluster_id;
        wb.iq_local_id = e.iq_local_id;
        LSQExecuteRespBundle {
            valid: true,
            seqnum: e.seqnum,
            tid: e.tid,
            rob_idx: e.rob_idx,
            alloc_no: e.alloc_no as u64,
            result: vec_result as u64,
            vec_result,
            vec_result_valid: true,
            fault_info: fault,
            is_sc: false,
            is_async: false,
            squashed: false,
            dest_count: if e.dest_valid { 1 } else { 0 },
            dest_valid: e.dest_valid,
            wbinfo: wb,
            cluster_id: e.cluster_id,
            iq_local_id: e.iq_local_id,
        }
    }

    pub fn build_exec_resp(
        e: &LQEntry,
        result: u64,
        fault: FaultInfo,
    ) -> LSQExecuteRespBundle<MAX_DEST_REGS> {
        let mut wb = WB_INFO_EMPTY;
        wb.dest_phys_reg[0] = e.dest_phys_reg;
        wb.cluster_id = e.cluster_id;
        wb.iq_local_id = e.iq_local_id;
        LSQExecuteRespBundle {
            valid: true,
            seqnum: e.seqnum,
            tid: e.tid,
            rob_idx: e.rob_idx,
            alloc_no: e.alloc_no as u64,
            result,
            vec_result: 0,
            vec_result_valid: false,
            fault_info: fault,
            is_sc: false,
            is_async: false,
            squashed: false,
            dest_count: if e.dest_valid { 1 } else { 0 },
            dest_valid: e.dest_valid,
            wbinfo: wb,
            cluster_id: e.cluster_id,
            iq_local_id: e.iq_local_id,
        }
    }
}

#[cl_component]
pub struct LQCoreCL<
    const LQ_SZ: usize = LQ_SIZE,
    const NT: usize = MAX_THREADS,
    const DC_PORTS: usize = DCACHE_READ_PORTS,
    const L1_DEPTH: usize = { L1_HIT_LAT - ISS_LAT },
    const L2_DEPTH: usize = { L2_HIT_LAT - ISS_LAT },
> {
    #[state(default = [LQ_ENTRY_EMPTY; LQ_SZ])]
    pub state_lq: [LQEntry; LQ_SZ],
    #[state(default = [0; NT])]
    pub state_lq_head: [usize; NT],
    #[state(default = [0; NT])]
    pub state_lq_tail: [usize; NT],
    #[state(default = [0; NT])]
    pub state_lq_count: [usize; NT],

    #[state(default = [LQ_SHIFT_SLOT_EMPTY; L1_DEPTH])]
    pub state_l1_shift: [LQShiftSlot; L1_DEPTH],
    #[state(default = [LQ_SHIFT_SLOT_EMPTY; L2_DEPTH])]
    pub state_l2_shift: [LQShiftSlot; L2_DEPTH],

    // Design B derived commit hold & sticky violation state.
    #[state(default = [-1; NT])]
    pub state_sq_oldest_unscanned: [i64; NT],
    #[state(default = [false; NT])]
    pub state_violation_valid: [bool; NT],
    #[state(default = [0; NT])]
    pub state_violator_store_seq: [u64; NT],
    #[state(default = [0; NT])]
    pub state_violator_store_pc: [u64; NT],
    #[state(default = [0; NT])]
    pub state_violator_load_seq: [u64; NT],
    #[state(default = [0; NT])]
    pub state_violator_load_pc: [u64; NT],
    #[state(default = [0; NT])]
    pub state_violator_load_rob_idx: [usize; NT],
    #[state(default = [-1; NT])]
    pub state_violator_load_sre_id: [i8; NT],
    #[state(default = 0)]
    pub state_perf_store_violation: u64,

    // Layer-1 pending inputs.
    #[pending(vis = bypass)]
    pending_inserts: PendingBatch<LQCoreInsertReq, 8>,
    #[pending(vis = bypass)]
    pending_exec_fields: PendingBatch<LQSetExecFieldsReq, 8>,
    #[pending(vis = bypass)]
    pending_phys_addrs: PendingBatch<LQSetPhysAddrReq, 8>,
    #[pending(vis = bypass)]
    pending_dcache_resps: PendingBatch<LoadDCacheResp, 8>,
    #[pending(vis = bypass)]
    pending_vec_execs: PendingBatch<LSQExecVecLoadReq, 4>,
    #[pending(vis = bypass)]
    pending_violations: PendingBatch<LQViolationCheckReq, 4>,
    #[pending(vis = bypass)]
    pending_viol_ack: Pending<usize>,
    #[pending(vis = bypass)]
    pending_oldest_unscanned: Pending<(usize, i64)>,
    #[pending(vis = bypass)]
    pending_commit_loads: Pending<LQCommitLoadsReq>,
    #[pending(vis = bypass)]
    pending_squash_indices: PendingBatch<usize, LQ_SZ>,
    #[pending(vis = bypass)]
    pending_snoop: Pending<LQSnoopInvReq>,
    #[pending(vis = bypass)]
    pending_push_l1: Pending<LQShiftSlot>,
    #[pending(vis = bypass)]
    pending_push_l2: Pending<LQShiftSlot>,

    // Staged commit delta.
    #[pending]
    next_step: Pending<LQStepDelta<LQ_SZ, NT, L1_DEPTH, L2_DEPTH>>,

    // Caller outputs.
    #[caller]
    pub forward_query: Caller<LQForwardQueryReq, LQForwardQueryResp>,
    #[caller]
    pub dcache_load_req: Caller<LoadToDCacheReq, ()>,
    #[caller]
    pub lsq_execute_resp: Caller<LSQExecuteRespBundle<MAX_DEST_REGS>, ()>,
    #[caller]
    pub fu_real_complete: Caller<(usize, usize), ()>,
    #[caller]
    pub fu_early_complete: Caller<FUEarlyCompleteMsg, ()>,
    #[caller]
    pub fu_nack: Caller<(usize, usize), ()>,
    #[caller]
    pub sb_set_reg: Caller<usize, ()>,
    #[caller]
    pub set_reservation: Caller<(u64, usize), ()>,
    #[caller]
    pub set_amo_data: Caller<(usize, u64), ()>,
    #[caller]
    pub lsq_violation_squash: Caller<IEWCommitLsqSquash, ()>,

    pub lq_per_thread: usize,
}

impl<
        const LQ_SZ: usize,
        const NT: usize,
        const DC_PORTS: usize,
        const L1_DEPTH: usize,
        const L2_DEPTH: usize,
    > LQCoreCL<LQ_SZ, NT, DC_PORTS, L1_DEPTH, L2_DEPTH>
{
    pub fn construct() -> Self {
        assert!(LQ_SZ >= 2 && NT >= 1 && DC_PORTS >= 1 && L2_DEPTH >= L1_DEPTH);
        let lq_per_thread = LQ_SZ / NT;
        Self::cl_new(lq_per_thread)
    }
}

#[cl_impl]
impl<
        const LQ_SZ: usize,
        const NT: usize,
        const DC_PORTS: usize,
        const L1_DEPTH: usize,
        const L2_DEPTH: usize,
    > LQCoreCL<LQ_SZ, NT, DC_PORTS, L1_DEPTH, L2_DEPTH>
{
    #[callee(vis = bypass)]
    pub fn insert(&mut self, req: LQCoreInsertReq) {
        self.pending_inserts.push(req);
    }

    #[callee(vis = bypass)]
    pub fn set_execute_fields(&mut self, req: LQSetExecFieldsReq) {
        self.pending_exec_fields.push(req);
    }

    #[callee(vis = bypass)]
    pub fn set_vec_exec(&mut self, req: LSQExecVecLoadReq) {
        self.pending_vec_execs.push(req);
    }

    #[callee(vis = bypass)]
    pub fn set_phys_addr(&mut self, req: LQSetPhysAddrReq) {
        self.pending_phys_addrs.push(req);
    }

    #[callee(vis = bypass)]
    pub fn dcache_resp(&mut self, resp: LoadDCacheResp) {
        self.pending_dcache_resps.push(resp);
    }

    #[callee(vis = bypass)]
    pub fn violation_check(&mut self, req: LQViolationCheckReq) {
        self.pending_violations.push(req);
    }

    #[callee(rdy = !self.pending_viol_ack.valid(), vis = bypass)]
    pub fn violation_ack(&mut self, tid: usize) {
        self.pending_viol_ack.set(tid);
    }

    #[callee(rdy = !self.pending_oldest_unscanned.valid(), vis = bypass)]
    pub fn oldest_unscanned_update(&mut self, msg: (usize, i64)) {
        self.pending_oldest_unscanned.set(msg);
    }

    #[callee(rdy = !self.pending_commit_loads.valid(), vis = bypass)]
    pub fn commit_loads(&mut self, req: LQCommitLoadsReq) {
        self.pending_commit_loads.set(req);
    }

    #[callee(vis = bypass)]
    pub fn squash_entry(&mut self, idx: usize) {
        self.pending_squash_indices.push(idx);
    }

    #[callee(rdy = !self.pending_snoop.valid(), vis = bypass)]
    pub fn snoop_inv(&mut self, req: LQSnoopInvReq) {
        self.pending_snoop.set(req);
    }

    #[callee(rdy = !self.pending_push_l1.valid(), vis = bypass)]
    pub fn push_l1_spec(&mut self, slot: LQShiftSlot) {
        self.pending_push_l1.set(slot);
    }

    #[callee(rdy = !self.pending_push_l2.valid(), vis = bypass)]
    pub fn push_l2_spec(&mut self, slot: LQShiftSlot) {
        self.pending_push_l2.set(slot);
    }

    #[once]
    pub fn up_process(&mut self) {
        let mut lq = self.state_lq;
        let mut head = self.state_lq_head;
        let mut tail = self.state_lq_tail;
        let mut count = self.state_lq_count;
        let mut l1_shift = self.state_l1_shift;
        let mut l2_shift = self.state_l2_shift;
        let mut sq_oldest = self.state_sq_oldest_unscanned;
        let mut viol_valid = self.state_violation_valid;
        let mut viol_sseq = self.state_violator_store_seq;
        let mut viol_spc = self.state_violator_store_pc;
        let mut viol_lseq = self.state_violator_load_seq;
        let mut viol_lpc = self.state_violator_load_pc;
        let mut viol_lrob = self.state_violator_load_rob_idx;
        let mut viol_lsre = self.state_violator_load_sre_id;
        let mut perf_viol = self.state_perf_store_violation;

        // 1. Apply Design B oldest_unscanned_update & violation_ack.
        if let Some((tid, val)) = self.pending_oldest_unscanned.try_consume() {
            if tid < NT {
                sq_oldest[tid] = val;
            }
        }
        if let Some(tid) = self.pending_viol_ack.try_consume() {
            if tid < NT {
                viol_valid[tid] = false;
            }
        }

        // 2. Apply squashes, cancel shift-register speculation, and rewind tail per thread.
        let mut lq_squashed = [0usize; NT];
        for idx in self.pending_squash_indices.drain() {
            if idx < LQ_SZ && lq[idx].valid {
                let tid = lq[idx].tid;
                let cid = lq[idx].cluster_id;
                let lid = lq[idx].iq_local_id;
                let mut s1 = 0;
                while s1 < L1_DEPTH {
                    if l1_shift[s1].valid
                        && l1_shift[s1].cluster_id == cid
                        && l1_shift[s1].iq_local_id == lid
                    {
                        l1_shift[s1] = LQ_SHIFT_SLOT_EMPTY;
                    }
                    s1 += 1;
                }
                let mut s2 = 0;
                while s2 < L2_DEPTH {
                    if l2_shift[s2].valid
                        && l2_shift[s2].cluster_id == cid
                        && l2_shift[s2].iq_local_id == lid
                    {
                        l2_shift[s2] = LQ_SHIFT_SLOT_EMPTY;
                    }
                    s2 += 1;
                }
                if tid < NT && viol_valid[tid] && lq[idx].seqnum <= viol_lseq[tid] {
                    viol_valid[tid] = false;
                }
                if lq[idx].exec_received && !lq[idx].completed && self.fu_real_complete.rdy() {
                    self.fu_real_complete.call((cid, lid));
                }
                lq[idx] = LQ_ENTRY_EMPTY;
                if tid < NT && count[tid] > 0 {
                    count[tid] = count[tid].wrapping_sub(1);
                    lq_squashed[tid] = lq_squashed[tid].wrapping_add(1);
                }
            }
        }
        let mut lt = 0;
        while lt < NT {
            if lq_squashed[lt] > 0 {
                tail[lt] = tail[lt]
                    .wrapping_add(self.lq_per_thread)
                    .wrapping_sub(lq_squashed[lt] % self.lq_per_thread)
                    % self.lq_per_thread;
            }
            lt += 1;
        }

        // 3. Apply dispatch inserts.
        for ins in self.pending_inserts.drain() {
            if ins.lq_idx < LQ_SZ && ins.tid < NT {
                let mut e = LQ_ENTRY_EMPTY;
                e.valid = true;
                e.seqnum = ins.seqnum;
                e.rob_idx = ins.rob_idx;
                e.alloc_no = ins.alloc_no;
                e.sre_id = ins.sre_id;
                e.size = ins.size;
                e.is_signed = ins.is_signed;
                e.sq_head = ins.sq_head;
                e.pc = ins.pc;
                e.strictly_ordered = ins.strictly_ordered;
                e.tid = ins.tid;
                e.vaddr = ins.vaddr;
                e.is_lr = ins.is_lr;
                e.is_atomic = ins.is_atomic;
                e.is_acquire = ins.is_acquire;
                e.sq_idx = ins.sq_idx;
                e.is_data_prefetch = ins.is_data_prefetch;
                e.dest_phys_reg = ins.dest_phys_reg;
                e.dest_valid = ins.dest_valid;
                e.force_virt = ins.force_virt;
                e.sq_snap = ins.sq_snap;
                e.fsm = LQ_FSM_IDLE;
                lq[ins.lq_idx] = e;
                tail[ins.tid] = tail[ins.tid].wrapping_add(1) % self.lq_per_thread;
                count[ins.tid] = count[ins.tid].wrapping_add(1);
            }
        }

        // 4. Apply execute-load fields (vaddr, cluster_id, iq_local_id, split).
        for ef in self.pending_exec_fields.drain() {
            if ef.idx < LQ_SZ && lq[ef.idx].valid {
                lq[ef.idx].exec_received = true;
                lq[ef.idx].vaddr = ef.vaddr;
                lq[ef.idx].cluster_id = ef.cluster_id;
                lq[ef.idx].iq_local_id = ef.iq_local_id;
                lq[ef.idx].split = ef.split;
                lq[ef.idx].lda_issued = true;
            }
        }

        // 5. Apply DTLB physical addresses & trigger forwarding / D-Cache issue.
        let mut dc_fired = 0usize;
        let mut pa_touched = [false; LQ_SZ];
        for pa in self.pending_phys_addrs.drain() {
            if pa.idx < LQ_SZ && lq[pa.idx].valid {
                pa_touched[pa.idx] = true;
                if pa.fault.fault_valid {
                    lq[pa.idx].fsm = LQ_FSM_FAULTED;
                    lq[pa.idx].completed = true;
                    let e = lq[pa.idx];
                    if self.lsq_execute_resp.rdy() {
                        self.lsq_execute_resp.call(pure::build_exec_resp(&e, 0, pa.fault));
                    }
                    if self.fu_real_complete.rdy() {
                        self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                    }
                    if e.dest_valid && self.sb_set_reg.rdy() {
                        self.sb_set_reg.call(e.dest_phys_reg);
                    }
                } else {
                    lq[pa.idx].phys_addr = pa.paddr;
                    lq[pa.idx].eff_addr_valid = true;
                    lq[pa.idx].fsm = LQ_FSM_TRANSLATED;

                    let e = lq[pa.idx];
                    let fwd = if !e.is_data_prefetch && self.forward_query.rdy() {
                        self.forward_query.call(LQForwardQueryReq {
                            tid: e.tid,
                            paddr: e.phys_addr,
                            size: e.size,
                            sq_snap: e.sq_snap,
                            lq_idx: pa.idx,
                        })
                    } else {
                        LQForwardQueryResp {
                            status: FWD_NONE,
                            data: 0,
                            stalling_store_seq: 0,
                            waiting_sq_idx: None,
                        }
                    };

                    if fwd.status == FWD_FULL {
                        let val =
                            pure::finalize_load_data(fwd.data, e.size, e.is_signed, e.dest_phys_reg);
                        lq[pa.idx].data = val;
                        lq[pa.idx].completed = true;
                        lq[pa.idx].fsm = LQ_FSM_COMPLETED;
                        if e.is_lr && self.set_reservation.rdy() {
                            self.set_reservation.call((e.phys_addr, e.tid));
                        }
                        if e.is_atomic {
                            if let Some(sqi) = e.sq_idx {
                                if self.set_amo_data.rdy() {
                                    self.set_amo_data.call((sqi, val));
                                }
                            }
                        }
                        if self.lsq_execute_resp.rdy() {
                            self.lsq_execute_resp
                                .call(pure::build_exec_resp(&e, val, FAULT_NONE));
                        }
                        if self.fu_real_complete.rdy() {
                            self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                        }
                        if e.dest_valid && self.sb_set_reg.rdy() {
                            self.sb_set_reg.call(e.dest_phys_reg);
                        }
                    } else if fwd.status == FWD_PARTIAL || fwd.status == FWD_WAIT_DATA {
                        lq[pa.idx].stalled = true;
                        lq[pa.idx].stalling_store_seq = fwd.stalling_store_seq;
                        lq[pa.idx].waiting_sq_idx = fwd.waiting_sq_idx;
                        lq[pa.idx].fsm = LQ_FSM_STALLED;
                        if self.fu_nack.rdy() {
                            self.fu_nack.call((e.cluster_id, e.iq_local_id));
                        }
                    } else if dc_fired < DC_PORTS && self.dcache_load_req.rdy() {
                        self.dcache_load_req.call(LoadToDCacheReq {
                            paddr: e.phys_addr,
                            size: e.size,
                            idx: pa.idx,
                            is_frag1: false,
                            memory_type: MEM_TYPE_CACHEABLE,
                            cflow_hint: pa.idx,
                        });
                        lq[pa.idx].fsm = LQ_FSM_ISSUED;
                        dc_fired = dc_fired.wrapping_add(1);
                    }
                }
            }
        }

        // 5a-vec. Apply incoming vector load execution payloads.
        for vl in self.pending_vec_execs.drain() {
            if !vl.squashed && vl.lq_idx < LQ_SZ && lq[vl.lq_idx].valid {
                let idx = vl.lq_idx;
                lq[idx].is_vec = true;
                lq[idx].exec_received = true;
                lq[idx].eff_addr_valid = true;
                lq[idx].vaddr = vl.payload.eff_addrs[0];
                lq[idx].phys_addr = vl.payload.eff_addrs[0];
                lq[idx].cluster_id = vl.cluster_id;
                lq[idx].iq_local_id = vl.iq_local_id;
                lq[idx].vec_payload = vl.payload;
                lq[idx].vec_elem_idx = 0;
                lq[idx].vec_accum = vl.payload.old_vd;
                lq[idx].fsm = LQ_FSM_TRANSLATED;
            }
        }

        // 5b. Retry stalled or port-deferred translated loads (STLF wait / D-Cache port retry).
        let mut ridx = 0usize;
        while ridx < LQ_SZ {
            if !pa_touched[ridx]
                && lq[ridx].valid
                && (lq[ridx].fsm == LQ_FSM_STALLED || lq[ridx].fsm == LQ_FSM_TRANSLATED)
            {
                if lq[ridx].is_vec {
                    let e_tid = lq[ridx].tid;
                    let older_unscanned = e_tid < NT
                        && sq_oldest[e_tid] >= 0
                        && sq_oldest[e_tid] < lq[ridx].sq_snap;
                    if !older_unscanned {
                        let cnt = lq[ridx].vec_payload.count;
                        let amask = lq[ridx].vec_payload.active_mask;
                        let esz = lq[ridx].vec_payload.elem_size;
                        loop {
                            let mut k = lq[ridx].vec_elem_idx;
                            while k < cnt && (amask & (1u16 << k)) == 0 {
                                k += 1;
                            }
                            lq[ridx].vec_elem_idx = k;
                            if k >= cnt {
                                lq[ridx].completed = true;
                                lq[ridx].stalled = false;
                                lq[ridx].fsm = LQ_FSM_COMPLETED;
                                let e = lq[ridx];
                                if self.lsq_execute_resp.rdy() {
                                    self.lsq_execute_resp.call(pure::build_vec_exec_resp(
                                        &e,
                                        e.vec_accum,
                                        FAULT_NONE,
                                    ));
                                }
                                if self.fu_real_complete.rdy() {
                                    self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                                }
                                if e.dest_valid && self.sb_set_reg.rdy() {
                                    self.sb_set_reg.call(e.dest_phys_reg);
                                }
                                break;
                            }
                            let paddr = lq[ridx].vec_payload.eff_addrs[k];
                            let fwd = if self.forward_query.rdy() {
                                self.forward_query.call(LQForwardQueryReq {
                                    tid: e_tid,
                                    paddr,
                                    size: esz,
                                    sq_snap: lq[ridx].sq_snap,
                                    lq_idx: ridx,
                                })
                            } else {
                                LQForwardQueryResp {
                                    status: FWD_NONE,
                                    data: 0,
                                    stalling_store_seq: 0,
                                    waiting_sq_idx: None,
                                }
                            };
                            if fwd.status == FWD_FULL {
                                lq[ridx].vec_accum = pure::insert_vec_elem(
                                    lq[ridx].vec_accum,
                                    k,
                                    esz,
                                    fwd.data,
                                );
                                lq[ridx].vec_elem_idx = k + 1;
                                continue;
                            } else if fwd.status == FWD_PARTIAL || fwd.status == FWD_WAIT_DATA {
                                lq[ridx].stalled = true;
                                lq[ridx].fsm = LQ_FSM_STALLED;
                                break;
                            } else if dc_fired < DC_PORTS && self.dcache_load_req.rdy() {
                                self.dcache_load_req.call(LoadToDCacheReq {
                                    paddr,
                                    size: esz,
                                    idx: ridx,
                                    is_frag1: false,
                                    memory_type: MEM_TYPE_CACHEABLE,
                                    cflow_hint: ridx,
                                });
                                lq[ridx].stalled = false;
                                lq[ridx].fsm = LQ_FSM_ISSUED;
                                dc_fired = dc_fired.wrapping_add(1);
                                break;
                            } else {
                                break;
                            }
                        }
                    }
                    ridx += 1;
                    continue;
                }
                let e = lq[ridx];
                let fwd = if !e.is_data_prefetch && self.forward_query.rdy() {
                    self.forward_query.call(LQForwardQueryReq {
                        tid: e.tid,
                        paddr: e.phys_addr,
                        size: e.size,
                        sq_snap: e.sq_snap,
                        lq_idx: ridx,
                    })
                } else {
                    LQForwardQueryResp {
                        status: FWD_NONE,
                        data: 0,
                        stalling_store_seq: 0,
                        waiting_sq_idx: None,
                    }
                };

                if fwd.status == FWD_FULL {
                    let val =
                        pure::finalize_load_data(fwd.data, e.size, e.is_signed, e.dest_phys_reg);
                    lq[ridx].data = val;
                    lq[ridx].completed = true;
                    lq[ridx].stalled = false;
                    lq[ridx].fsm = LQ_FSM_COMPLETED;
                    if e.is_lr && self.set_reservation.rdy() {
                        self.set_reservation.call((e.phys_addr, e.tid));
                    }
                    if e.is_atomic {
                        if let Some(sqi) = e.sq_idx {
                            if self.set_amo_data.rdy() {
                                self.set_amo_data.call((sqi, val));
                            }
                        }
                    }
                    if self.lsq_execute_resp.rdy() {
                        self.lsq_execute_resp
                            .call(pure::build_exec_resp(&e, val, FAULT_NONE));
                    }
                    if self.fu_real_complete.rdy() {
                        self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                    }
                    if e.dest_valid && self.sb_set_reg.rdy() {
                        self.sb_set_reg.call(e.dest_phys_reg);
                    }
                } else if fwd.status == FWD_PARTIAL || fwd.status == FWD_WAIT_DATA {
                    lq[ridx].stalled = true;
                    lq[ridx].stalling_store_seq = fwd.stalling_store_seq;
                    lq[ridx].waiting_sq_idx = fwd.waiting_sq_idx;
                    lq[ridx].fsm = LQ_FSM_STALLED;
                } else if dc_fired < DC_PORTS && self.dcache_load_req.rdy() {
                    self.dcache_load_req.call(LoadToDCacheReq {
                        paddr: e.phys_addr,
                        size: e.size,
                        idx: ridx,
                        is_frag1: false,
                        memory_type: MEM_TYPE_CACHEABLE,
                        cflow_hint: ridx,
                    });
                    lq[ridx].stalled = false;
                    lq[ridx].fsm = LQ_FSM_ISSUED;
                    dc_fired = dc_fired.wrapping_add(1);
                }
            }
            ridx += 1;
        }

        // 6. Process D-Cache load responses.
        for resp in self.pending_dcache_resps.drain() {
            if resp.idx < LQ_SZ && lq[resp.idx].valid && lq[resp.idx].fsm == LQ_FSM_ISSUED {
                if lq[resp.idx].is_vec {
                    if resp.fault != 0 {
                        let e = lq[resp.idx];
                        let fault = FaultInfo {
                            fault_valid: true,
                            fault_code: resp.fault as u64,
                            fault_addr: e.vec_payload.eff_addrs[e.vec_elem_idx],
                            fault_addr2: 0,
                            fault_inst: 0,
                        };
                        lq[resp.idx].completed = true;
                        lq[resp.idx].fsm = LQ_FSM_FAULTED;
                        if self.lsq_execute_resp.rdy() {
                            self.lsq_execute_resp.call(pure::build_vec_exec_resp(&e, 0, fault));
                        }
                        if self.fu_real_complete.rdy() {
                            self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                        }
                        if e.dest_valid && self.sb_set_reg.rdy() {
                            self.sb_set_reg.call(e.dest_phys_reg);
                        }
                    } else {
                        let k = lq[resp.idx].vec_elem_idx;
                        let esz = lq[resp.idx].vec_payload.elem_size;
                        lq[resp.idx].vec_accum = pure::insert_vec_elem(
                            lq[resp.idx].vec_accum,
                            k,
                            esz,
                            resp.data,
                        );
                        let mut next_k = k + 1;
                        let cnt = lq[resp.idx].vec_payload.count;
                        let amask = lq[resp.idx].vec_payload.active_mask;
                        while next_k < cnt && (amask & (1u16 << next_k)) == 0 {
                            next_k += 1;
                        }
                        lq[resp.idx].vec_elem_idx = next_k;
                        if next_k >= cnt {
                            lq[resp.idx].completed = true;
                            lq[resp.idx].fsm = LQ_FSM_COMPLETED;
                            let e = lq[resp.idx];
                            if self.lsq_execute_resp.rdy() {
                                self.lsq_execute_resp.call(pure::build_vec_exec_resp(
                                    &e,
                                    e.vec_accum,
                                    FAULT_NONE,
                                ));
                            }
                            if self.fu_real_complete.rdy() {
                                self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                            }
                            if e.dest_valid && self.sb_set_reg.rdy() {
                                self.sb_set_reg.call(e.dest_phys_reg);
                            }
                        } else {
                            lq[resp.idx].fsm = LQ_FSM_TRANSLATED;
                        }
                    }
                    continue;
                }
                let e = lq[resp.idx];
                let fault = if resp.fault != 0 {
                    FaultInfo {
                        fault_valid: true,
                        fault_code: resp.fault as u64,
                        fault_addr: e.vaddr,
                        fault_addr2: 0,
                        fault_inst: 0,
                    }
                } else {
                    FAULT_NONE
                };
                let val = if resp.fault == 0 {
                    pure::finalize_load_data(resp.data, e.size, e.is_signed, e.dest_phys_reg)
                } else {
                    0
                };
                lq[resp.idx].data = val;
                lq[resp.idx].completed = true;
                lq[resp.idx].fsm = if resp.fault != 0 {
                    LQ_FSM_FAULTED
                } else {
                    LQ_FSM_COMPLETED
                };

                // Cancel any pending L1/L2 speculation for this completed load.
                let mut s1 = 0;
                while s1 < L1_DEPTH {
                    if l1_shift[s1].valid
                        && l1_shift[s1].cluster_id == e.cluster_id
                        && l1_shift[s1].iq_local_id == e.iq_local_id
                    {
                        l1_shift[s1] = LQ_SHIFT_SLOT_EMPTY;
                    }
                    s1 += 1;
                }
                let mut s2 = 0;
                while s2 < L2_DEPTH {
                    if l2_shift[s2].valid
                        && l2_shift[s2].cluster_id == e.cluster_id
                        && l2_shift[s2].iq_local_id == e.iq_local_id
                    {
                        l2_shift[s2] = LQ_SHIFT_SLOT_EMPTY;
                    }
                    s2 += 1;
                }

                if resp.fault == 0 {
                    if e.is_lr && self.set_reservation.rdy() {
                        self.set_reservation.call((e.phys_addr, e.tid));
                    }
                    if e.is_atomic {
                        if let Some(sqi) = e.sq_idx {
                            if self.set_amo_data.rdy() {
                                self.set_amo_data.call((sqi, val));
                            }
                        }
                    }
                }
                if self.lsq_execute_resp.rdy() {
                    self.lsq_execute_resp
                        .call(pure::build_exec_resp(&e, val, fault));
                }
                if self.fu_real_complete.rdy() {
                    self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                }
                if e.dest_valid && self.sb_set_reg.rdy() {
                    self.sb_set_reg.call(e.dest_phys_reg);
                }
            }
        }

        // 7. Physical-address violation CAM (Spec §3.7, Design B sq_snap > store_sq_alloc).
        for vc in self.pending_violations.drain() {
            if vc.tid < NT {
                let mut best_load_seq = 0u64;
                let mut best_load_pc = 0u64;
                let mut best_load_rob = 0usize;
                let mut best_load_sre: i8 = -1;
                let mut found = false;
                let mut i = 0;
                while i < LQ_SZ {
                    let e = lq[i];
                    if e.valid
                        && e.tid == vc.tid
                        && e.eff_addr_valid
                        && (e.completed || e.fsm == LQ_FSM_ISSUED)
                        && e.sq_snap > vc.store_sq_alloc
                        && pure::pa_overlaps(e.phys_addr, e.size, vc.store_pa, vc.store_size)
                    {
                        if !found || e.seqnum < best_load_seq {
                            found = true;
                            best_load_seq = e.seqnum;
                            best_load_pc = e.pc;
                            best_load_rob = e.rob_idx;
                            best_load_sre = match e.sre_id {
                                Some(s) => s as i8,
                                None => -1,
                            };
                        }
                    }
                    i += 1;
                }
                if found && !viol_valid[vc.tid] {
                    viol_valid[vc.tid] = true;
                    viol_sseq[vc.tid] = vc.store_seq;
                    viol_spc[vc.tid] = vc.store_pc;
                    viol_lseq[vc.tid] = best_load_seq;
                    viol_lpc[vc.tid] = best_load_pc;
                    viol_lrob[vc.tid] = best_load_rob;
                    viol_lsre[vc.tid] = best_load_sre;
                    perf_viol = perf_viol.wrapping_add(1);
                }
            }
        }

        // 7b. Forward latched memory-order violation to IEWBridgeCL -> CommitCL.
        let mut vt = 0usize;
        while vt < NT {
            if viol_valid[vt] && self.lsq_violation_squash.rdy() {
                self.lsq_violation_squash.call(IEWCommitLsqSquash {
                    valid: true,
                    seqnum: viol_lseq[vt],
                    tid: vt,
                    next_pc: viol_lpc[vt],
                    rob_idx: viol_lrob[vt],
                    sre_id: viol_lsre[vt],
                });
            }
            vt += 1;
        }

        // 8. Snoop invalidation: mark matching in-flight loads.
        if let Some(sn) = self.pending_snoop.try_consume() {
            let line_addr = sn.addr & !63u64;
            let mut i = 0;
            while i < LQ_SZ {
                if lq[i].valid && lq[i].eff_addr_valid && (lq[i].phys_addr & !63u64) == line_addr {
                    lq[i].possible_load_violation = true;
                }
                i += 1;
            }
        }

        // 9. Commit loads (Design B derived commit hold: hold while sq_oldest < load.sq_snap).
        if let Some(cl) = self.pending_commit_loads.try_consume() {
            if cl.tid < NT {
                let tid = cl.tid;
                let base = tid.wrapping_mul(self.lq_per_thread);
                let mut popped = 0usize;
                while popped < self.lq_per_thread && count[tid] > 0 {
                    let idx = base.wrapping_add(head[tid] % self.lq_per_thread);
                    let e = lq[idx];
                    if !e.valid || e.alloc_no > cl.up_to_alloc_no {
                        break;
                    }
                    if sq_oldest[tid] >= 0 && sq_oldest[tid] < e.sq_snap {
                        break;
                    }
                    lq[idx] = LQ_ENTRY_EMPTY;
                    head[tid] = head[tid].wrapping_add(1) % self.lq_per_thread;
                    count[tid] = count[tid].wrapping_sub(1);
                    popped = popped.wrapping_add(1);
                }
            }
        }

        // 10. Shift L1 & L2 speculation shift registers (fire fu_early_complete from slot 0).
        if L1_DEPTH > 0 {
            let pop1 = l1_shift[0];
            if pop1.valid && self.fu_early_complete.rdy() {
                self.fu_early_complete.call(FUEarlyCompleteMsg {
                    cluster_id: pop1.cluster_id,
                    iq_local_id: pop1.iq_local_id,
                    seqnum: pop1.seqnum,
                });
            }
            let mut j: usize = 0;
            while j.wrapping_add(1) < L1_DEPTH {
                l1_shift[j] = l1_shift[j.wrapping_add(1)];
                j += 1;
            }
            let last1 = L1_DEPTH;
            l1_shift[last1.wrapping_sub(1)] = match self.pending_push_l1.try_consume() {
                Some(s) => s,
                None => LQ_SHIFT_SLOT_EMPTY,
            };
        }
        if L2_DEPTH > 0 {
            let pop2 = l2_shift[0];
            if pop2.valid && self.fu_early_complete.rdy() {
                self.fu_early_complete.call(FUEarlyCompleteMsg {
                    cluster_id: pop2.cluster_id,
                    iq_local_id: pop2.iq_local_id,
                    seqnum: pop2.seqnum,
                });
            }
            let mut j: usize = 0;
            while j.wrapping_add(1) < L2_DEPTH {
                l2_shift[j] = l2_shift[j.wrapping_add(1)];
                j += 1;
            }
            let last2 = L2_DEPTH;
            l2_shift[last2.wrapping_sub(1)] = match self.pending_push_l2.try_consume() {
                Some(s) => s,
                None => LQ_SHIFT_SLOT_EMPTY,
            };
        }

        self.next_step.set(LQStepDelta {
            lq,
            head,
            tail,
            count,
            l1_shift,
            l2_shift,
            sq_oldest_unscanned: sq_oldest,
            viol_valid,
            viol_store_seq: viol_sseq,
            viol_store_pc: viol_spc,
            viol_load_seq: viol_lseq,
            viol_load_pc: viol_lpc,
            viol_load_rob_idx: viol_lrob,
            viol_load_sre_id: viol_lsre,
            perf_store_violation: perf_viol,
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        if let Some(d) = self.next_step.try_consume() {
            self.state_lq = d.lq;
            self.state_lq_head = d.head;
            self.state_lq_tail = d.tail;
            self.state_lq_count = d.count;
            self.state_l1_shift = d.l1_shift;
            self.state_l2_shift = d.l2_shift;
            self.state_sq_oldest_unscanned = d.sq_oldest_unscanned;
            self.state_violation_valid = d.viol_valid;
            self.state_violator_store_seq = d.viol_store_seq;
            self.state_violator_store_pc = d.viol_store_pc;
            self.state_violator_load_seq = d.viol_load_seq;
            self.state_violator_load_pc = d.viol_load_pc;
            self.state_violator_load_rob_idx = d.viol_load_rob_idx;
            self.state_violator_load_sre_id = d.viol_load_sre_id;
            self.state_perf_store_violation = d.perf_store_violation;
        }
    }
}
