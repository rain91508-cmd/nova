//! SQStoreCL: Store Queue + physical-address forwarding CAM + two-stage store
//! commit-writeback engine + AMO RMW + LR/SC reservation set + Design B
//! `oldest_unscanned_update`, converted from `sq_store_cl.py`
//! (`LSQ_Block_Spec.md` §§2.2, 2.4, 3.4, 3.5, 3.9, ADR 0021/0024/0027/0041).
//!
//! Architecture & invariants:
//! - Per-thread partitioned SQ entry array with `SQEntry` FSM (`IDLE` ->
//!   `WAITING_DATA` -> `EXECUTED` -> `ISSUED` -> `COMPLETED` / `FAULTED`) and
//!   per-thread monotone `state_sq_alloc_count` (Design B age key).
//! - Combinational physical-address forwarding CAM (`forward_query`):
//!   * M5 monotone age select (`entry.sq_alloc < req.sq_snap`), youngest-first.
//!   * Byte-select extraction for full coverage (`FWD_FULL`), CBO `ZERO`
//!     block-zero forwarding, `WAITING_DATA` dynamic dependency (`FWD_WAIT_DATA`),
//!     and partial / in-flight AMO / in-flight SC stall-and-replay (`FWD_PARTIAL`).
//! - Physical-address violation trigger (`violation_check` -> `LQCoreCL`) on
//!   store translation completion.
//! - Two-stage commit-writeback engine (`commit_stores` sets `can_wb` + increments
//!   `stores_to_wb`; `up_process` issues committed head stores to D-Cache within
//!   `DC_W_PORTS`; `store_complete` decrements `stores_in_flight`, emits
//!   `store_complete_notify`, and batch-pops up to `POP_W` completed head entries).
//! - LR/SC reservation set (`set_reservation` / `clear_reservation` with
//!   `LRSC_RESERVATION_SET_SIZE_EXP` granule masking; SC checks reservation at
//!   writeback, fails cleanly without memory write on mismatch, clears
//!   reservation unconditionally, and emits `lsq_execute_resp` + `fu_real_complete`
//!   + `sb_set_reg`).
//! - AMO RMW compute (`pure::amo_compute_new` for all 9 RISC-V AMO ops) via
//!   `set_amo_data`.
//! - Design B §14 `oldest_unscanned_update` push to `LQCoreCL` whenever the
//!   oldest un-scanned live store's `sq_alloc` changes (`-1` when none).

use crate::cl::params::{
    CACHE_BLK_SIZE, DCACHE_WRITE_PORTS, MAX_DEST_REGS, MAX_THREADS,
    SQ_COMPLETE_POP_WIDTH, SQ_SIZE,
};
use crate::cl::types::{
    FaultInfo, LQForwardQueryReq, LQForwardQueryResp, LQViolationCheckReq, LSQExecVecStoreReq, LSQExecuteRespBundle, VecLsuPayload, VEC_LSU_PAYLOAD_EMPTY,
    SQClearReservationReq, SQCommitStoresReq, SQCoreInsertReq, SQSetExecFieldsReq,
    SQSetPhysAddrReq, SQSetStoreDataReq, SQStoreCompleteReq, SplitRecord, StoreToDCacheReq,
    AMO_OP_ADD, CBO_NONE, CBO_ZERO, FAULT_NONE, FWD_FULL, FWD_NONE, FWD_PARTIAL, FWD_WAIT_DATA,
    MEM_TYPE_CACHEABLE, SPLIT_RECORD_EMPTY, SQ_FSM_COMPLETED, SQ_FSM_EXECUTED, SQ_FSM_FAULTED,
    SQ_FSM_IDLE, SQ_FSM_ISSUED, SQ_FSM_WAITING_DATA,
};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Pending, PendingBatch};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct SQEntry {
    pub valid: bool,
    pub seqnum: u64,
    pub rob_idx: usize,
    pub alloc_no: i64,
    pub sq_alloc: i64,
    pub phys_addr: u64,
    pub size: u8,
    pub store_data: u64,
    pub eff_addr_valid: bool,
    pub data_valid: bool,
    pub issued: bool,
    pub can_wb: bool,
    pub completed: bool,
    pub exec_received: bool,
    pub is_atomic: bool,
    pub amo_op: u8,
    pub amo_data_ready: bool,
    pub is_sc: bool,
    pub sc_failed: bool,
    pub is_release: bool,
    pub cache_maintenance: bool,
    pub cbo_type: u8,
    pub is_fence_store: bool,
    pub barrier: bool,
    pub non_spec: bool,
    pub is_data_prefetch: bool,
    pub force_virt: bool,
    pub pc: u64,
    pub vaddr: u64,
    pub ssid: usize,
    pub dest_phys_reg: usize,
    pub dest_valid: bool,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub tid: usize,
    pub fsm: u8,
    pub split: SplitRecord,
    pub fault_info: FaultInfo,
    pub scanned: bool,
    pub is_vec: bool,
    pub vec_payload: VecLsuPayload,
    pub vec_elem_idx: usize,
    pub vec_in_flight: bool,
}

pub const SQ_ENTRY_EMPTY: SQEntry = SQEntry {
    valid: false,
    seqnum: 0,
    rob_idx: 0,
    alloc_no: 0,
    sq_alloc: -1,
    phys_addr: 0,
    size: 0,
    store_data: 0,
    eff_addr_valid: false,
    data_valid: false,
    issued: false,
    can_wb: false,
    completed: false,
    exec_received: false,
    is_atomic: false,
    amo_op: AMO_OP_ADD,
    amo_data_ready: false,
    is_sc: false,
    sc_failed: false,
    is_release: false,
    cache_maintenance: false,
    cbo_type: CBO_NONE,
    is_fence_store: false,
    barrier: false,
    non_spec: false,
    is_data_prefetch: false,
    force_virt: false,
    pc: 0,
    vaddr: 0,
    ssid: 0,
    dest_phys_reg: 0,
    dest_valid: false,
    cluster_id: 0,
    iq_local_id: 0,
    tid: 0,
    fsm: SQ_FSM_IDLE,
    split: SPLIT_RECORD_EMPTY,
    fault_info: FAULT_NONE,
    scanned: false,
    is_vec: false,
    vec_payload: VEC_LSU_PAYLOAD_EMPTY,
    vec_elem_idx: 0,
    vec_in_flight: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct SQStepDelta<const SQ_SZ: usize, const NT: usize> {
    sq: [SQEntry; SQ_SZ],
    head: [usize; NT],
    tail: [usize; NT],
    count: [usize; NT],
    sq_alloc_count: [i64; NT],
    res_valid: [bool; NT],
    res_addr: [u64; NT],
    stores_in_flight: [usize; NT],
    stores_to_wb: [usize; NT],
    store_wb_it: [usize; NT],
    oldest_unscanned_sent: [i64; NT],
}

#[ratchet::cl_pure]
pub mod pure {
    use super::SQEntry;
    use crate::cl::params::{CACHE_BLK_SIZE, LRSC_RESERVATION_SET_SIZE_EXP, MAX_DEST_REGS};
    use crate::cl::types::{
        FaultInfo, LSQExecuteRespBundle, AMO_OP_AND, AMO_OP_MAX, AMO_OP_MAXU,
        AMO_OP_MIN, AMO_OP_MINU, AMO_OP_OR, AMO_OP_SWAP, AMO_OP_XOR, WB_INFO_EMPTY,
    };

    pub fn reservation_mask() -> u64 {
        let exp = LRSC_RESERVATION_SET_SIZE_EXP as u32;
        !((1u64.wrapping_shl(exp)).wrapping_sub(1))
    }

    pub fn cache_blk_mask() -> u64 {
        !((CACHE_BLK_SIZE as u64).wrapping_sub(1))
    }

    /// Compute RISC-V AMO RMW new value via Sail-generated `amo_result`.
    pub fn amo_compute_new(old: u64, rs2: u64, op: u8, size: u8) -> u64 {
        let sail_op = match op {
            AMO_OP_SWAP => crate::isa::pure::AmoOp::AmoSwap,
            AMO_OP_XOR => crate::isa::pure::AmoOp::AmoXor,
            AMO_OP_AND => crate::isa::pure::AmoOp::AmoAnd,
            AMO_OP_OR => crate::isa::pure::AmoOp::AmoOr,
            AMO_OP_MIN => crate::isa::pure::AmoOp::AmoMin,
            AMO_OP_MAX => crate::isa::pure::AmoOp::AmoMax,
            AMO_OP_MINU => crate::isa::pure::AmoOp::AmoMinu,
            AMO_OP_MAXU => crate::isa::pure::AmoOp::AmoMaxu,
            _ => crate::isa::pure::AmoOp::AmoAdd,
        };
        match crate::isa::pure::amo_result(sail_op, size, old, rs2) {
            Ok(r) => r.mem_val,
            Err(_) => 0,
        }
    }

    pub fn byte_select(store_data: u64, byte_offset: u64, size: u8) -> u64 {
        let shift = (byte_offset.wrapping_mul(8)) as u32;
        let mask = if size >= 8 {
            !0u64
        } else {
            let bits = (size as u32).wrapping_mul(8);
            (1u64.wrapping_shl(bits)).wrapping_sub(1)
        };
        store_data.wrapping_shr(shift) & mask
    }

    pub fn build_store_exec_resp(
        e: &SQEntry,
        fault: FaultInfo,
    ) -> LSQExecuteRespBundle<MAX_DEST_REGS> {
        let mut wb = WB_INFO_EMPTY;
        wb.cluster_id = e.cluster_id;
        wb.iq_local_id = e.iq_local_id;
        LSQExecuteRespBundle {
            valid: true,
            seqnum: e.seqnum,
            tid: e.tid,
            rob_idx: e.rob_idx,
            alloc_no: e.alloc_no as u64,
            result: 0,
            vec_result: 0,
            vec_result_valid: false,
            fault_info: fault,
            is_sc: false,
            is_async: false,
            squashed: false,
            dest_count: 0,
            dest_valid: false,
            wbinfo: wb,
            cluster_id: e.cluster_id,
            iq_local_id: e.iq_local_id,
        }
    }

    pub fn build_sc_exec_resp(
        e: &SQEntry,
        sc_result: u64,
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
            result: sc_result,
            vec_result: 0,
            vec_result_valid: false,
            fault_info: fault,
            is_sc: true,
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
pub struct SQStoreCL<
    const SQ_SZ: usize = SQ_SIZE,
    const NT: usize = MAX_THREADS,
    const DC_W_PORTS: usize = DCACHE_WRITE_PORTS,
    const POP_W: usize = SQ_COMPLETE_POP_WIDTH,
> {
    #[state(default = [SQ_ENTRY_EMPTY; SQ_SZ])]
    pub state_sq: [SQEntry; SQ_SZ],
    #[state(default = [0; NT])]
    pub state_store_head: [usize; NT],
    #[state(default = [0; NT])]
    pub state_store_tail: [usize; NT],
    #[state(default = [0; NT])]
    pub state_store_count: [usize; NT],
    #[state(default = [0; NT])]
    pub state_sq_alloc_count: [i64; NT],

    // LR/SC reservation registers per thread.
    #[state(default = [false; NT])]
    pub state_reservation_valid: [bool; NT],
    #[state(default = [0; NT])]
    pub state_reservation_addr: [u64; NT],

    // Two-stage commit-writeback counters per thread.
    #[state(default = [0; NT])]
    pub state_stores_in_flight: [usize; NT],
    #[state(default = [0; NT])]
    pub state_stores_to_wb: [usize; NT],
    #[state(default = [0; NT])]
    pub state_store_wb_it: [usize; NT],

    // Design B §14 last-sent oldest-unscanned watermark per thread.
    #[state(default = [-1; NT])]
    pub state_sq_oldest_unscanned_sent: [i64; NT],

    // Layer-1 pending inputs.
    #[pending(vis = bypass)]
    pending_inserts: PendingBatch<SQCoreInsertReq, 8>,
    #[pending(vis = bypass)]
    pending_exec_fields: PendingBatch<SQSetExecFieldsReq, 8>,
    #[pending(vis = bypass)]
    pending_store_data: PendingBatch<SQSetStoreDataReq, 8>,
    #[pending(vis = bypass)]
    pending_phys_addrs: PendingBatch<SQSetPhysAddrReq, 8>,
    #[pending]
    pending_amo_data: PendingBatch<(usize, u64), 4>,
    #[pending]
    pending_set_res: Pending<(u64, usize)>,
    #[pending(vis = bypass)]
    pending_clear_res: Pending<SQClearReservationReq>,
    #[pending(vis = bypass)]
    pending_commit_stores: Pending<SQCommitStoresReq>,
    #[pending(vis = bypass)]
    pending_store_complete: PendingBatch<SQStoreCompleteReq, 4>,
    #[pending(vis = bypass)]
    pending_vec_execs: PendingBatch<LSQExecVecStoreReq, 4>,
    #[pending(vis = bypass)]
    pending_non_spec_release: Pending<usize>,
    #[pending(vis = bypass)]
    pending_disable_barrier: Pending<usize>,
    #[pending(vis = bypass)]
    pending_squash_indices: PendingBatch<usize, SQ_SZ>,

    // Staged commit delta.
    #[pending]
    next_step: Pending<SQStepDelta<SQ_SZ, NT>>,

    // Caller outputs.
    #[caller]
    pub dcache_store_pa_req: Caller<StoreToDCacheReq, ()>,
    #[caller]
    pub violation_check: Caller<LQViolationCheckReq, ()>,
    #[caller]
    pub store_complete_notify: Caller<u64, ()>,
    #[caller]
    pub clear_lfst: Caller<(usize, usize), ()>,
    #[caller]
    pub oldest_unscanned_update: Caller<(usize, i64), ()>,
    #[caller]
    pub lsq_execute_resp: Caller<LSQExecuteRespBundle<MAX_DEST_REGS>, ()>,
    #[caller]
    pub fu_real_complete: Caller<(usize, usize), ()>,
    #[caller]
    pub sb_set_reg: Caller<usize, ()>,

    pub sq_per_thread: usize,
}

impl<const SQ_SZ: usize, const NT: usize, const DC_W_PORTS: usize, const POP_W: usize>
    SQStoreCL<SQ_SZ, NT, DC_W_PORTS, POP_W>
{
    pub fn construct() -> Self {
        assert!(SQ_SZ >= 2 && NT >= 1 && DC_W_PORTS >= 1 && POP_W >= 1);
        let sq_per_thread = SQ_SZ / NT;
        Self::cl_new(sq_per_thread)
    }
}

#[cl_impl]
impl<const SQ_SZ: usize, const NT: usize, const DC_W_PORTS: usize, const POP_W: usize>
    SQStoreCL<SQ_SZ, NT, DC_W_PORTS, POP_W>
{
    /// Combinational physical-address forwarding CAM (Spec §2.4, M5 sq_alloc age law).
    #[callee]
    pub fn forward_query(&self, req: LQForwardQueryReq) -> LQForwardQueryResp {
        let mut resp = LQForwardQueryResp {
            status: FWD_NONE,
            data: 0,
            stalling_store_seq: 0,
            waiting_sq_idx: None,
        };
        if req.tid >= NT || req.size == 0 {
            return resp;
        }
        let req_s = req.paddr;
        let req_e = req.paddr.wrapping_add(req.size as u64);
        let base = req.tid.wrapping_mul(self.sq_per_thread);
        let blk_mask = pure::cache_blk_mask();
        let blk_sz = CACHE_BLK_SIZE as u64;

        // Find youngest matching older store (highest sq_alloc < req.sq_snap).
        let mut found_partial = false;
        let mut partial_seq = 0u64;
        let mut found_wait = false;
        let mut wait_idx: Option<usize> = None;
        let mut found_full = false;
        let mut full_data = 0u64;

        // Two-pass youngest-first selection over the per-thread partition.
        let mut upper = req.sq_snap;
        let mut iter = 0;
        while iter < self.sq_per_thread {
            let mut best_alloc: i64 = -1;
            let mut best_idx: Option<usize> = None;
            let mut local = 0;
            while local < self.sq_per_thread {
                let idx = base.wrapping_add(local);
                let e = self.state_sq[idx];
                if e.valid && e.sq_alloc < upper && e.sq_alloc > best_alloc {
                    best_alloc = e.sq_alloc;
                    best_idx = Some(idx);
                }
                local += 1;
            }
            let idx = match best_idx {
                Some(i) => i,
                None => break,
            };
            upper = best_alloc;
            iter += 1;

            let e = self.state_sq[idx];
            if e.is_vec {
                if !e.eff_addr_valid {
                    found_wait = true;
                    wait_idx = Some(idx);
                    break;
                }
                let mut vk = 0usize;
                let vcnt = e.vec_payload.count;
                let vsz = e.vec_payload.elem_size as u64;
                let mut hit_vec = false;
                while vk < vcnt {
                    let vst_s = e.vec_payload.eff_addrs[vk];
                    let vst_e = vst_s.wrapping_add(vsz);
                    if req_s < vst_e && req_e > vst_s {
                        hit_vec = true;
                        break;
                    }
                    vk += 1;
                }
                if hit_vec {
                    found_partial = true;
                    partial_seq = e.seqnum;
                    break;
                }
                continue;
            }
            if !e.eff_addr_valid || e.sc_failed || e.split.valid {
                continue;
            }
            if e.cache_maintenance && e.cbo_type != CBO_ZERO {
                continue;
            }
            let (st_s, st_e, st_data) = if e.cache_maintenance {
                let s = e.phys_addr & blk_mask;
                (s, s.wrapping_add(blk_sz), 0u64)
            } else {
                (e.phys_addr, e.phys_addr.wrapping_add(e.size as u64), e.store_data)
            };

            if req_s < st_e && req_e > st_s {
                if !e.data_valid || e.fsm == SQ_FSM_WAITING_DATA {
                    found_wait = true;
                    wait_idx = Some(idx);
                    break;
                }
                if e.completed && !(req_s >= st_s && req_e <= st_e) {
                    break;
                }
                if e.is_atomic || e.is_sc {
                    if e.completed {
                        break;
                    }
                    if !found_partial {
                        partial_seq = e.seqnum;
                    }
                    found_partial = true;
                    continue;
                }
                if req_s >= st_s && req_e <= st_e {
                    found_full = true;
                    full_data = pure::byte_select(st_data, req_s.wrapping_sub(st_s), req.size);
                    break;
                } else {
                    if !found_partial {
                        partial_seq = e.seqnum;
                    }
                    found_partial = true;
                }
            }
        }

        if found_wait {
            resp.status = FWD_WAIT_DATA;
            resp.waiting_sq_idx = wait_idx;
        } else if found_partial {
            resp.status = FWD_PARTIAL;
            resp.stalling_store_seq = partial_seq;
        } else if found_full {
            resp.status = FWD_FULL;
            resp.data = full_data;
        }
        resp
    }

    #[callee(vis = bypass)]
    pub fn insert(&mut self, req: SQCoreInsertReq) {
        self.pending_inserts.push(req);
    }

    #[callee(vis = bypass)]
    pub fn set_execute_fields(&mut self, req: SQSetExecFieldsReq) {
        self.pending_exec_fields.push(req);
    }

    #[callee(vis = bypass)]
    pub fn set_vec_exec(&mut self, req: LSQExecVecStoreReq) {
        self.pending_vec_execs.push(req);
    }

    #[callee(vis = bypass)]
    pub fn set_store_data(&mut self, req: SQSetStoreDataReq) {
        self.pending_store_data.push(req);
    }

    #[callee(vis = bypass)]
    pub fn set_phys_addr(&mut self, req: SQSetPhysAddrReq) {
        self.pending_phys_addrs.push(req);
    }

    #[callee]
    pub fn set_amo_data(&mut self, msg: (usize, u64)) {
        self.pending_amo_data.push(msg);
    }

    #[callee(rdy = !self.pending_set_res.valid())]
    pub fn set_reservation(&mut self, msg: (u64, usize)) {
        self.pending_set_res.set(msg);
    }

    #[callee(rdy = !self.pending_clear_res.valid(), vis = bypass)]
    pub fn clear_reservation(&mut self, req: SQClearReservationReq) {
        self.pending_clear_res.set(req);
    }

    #[callee(rdy = !self.pending_commit_stores.valid(), vis = bypass)]
    pub fn commit_stores(&mut self, req: SQCommitStoresReq) {
        self.pending_commit_stores.set(req);
    }

    #[callee(vis = bypass)]
    pub fn store_complete(&mut self, req: SQStoreCompleteReq) {
        self.pending_store_complete.push(req);
    }

    #[callee(rdy = !self.pending_non_spec_release.valid(), vis = bypass)]
    pub fn non_spec_release(&mut self, rob_idx: usize) {
        self.pending_non_spec_release.set(rob_idx);
    }

    #[callee(rdy = !self.pending_disable_barrier.valid(), vis = bypass)]
    pub fn disable_barrier(&mut self, sq_idx: usize) {
        self.pending_disable_barrier.set(sq_idx);
    }

    #[callee(vis = bypass)]
    pub fn squash_entry(&mut self, idx: usize) {
        self.pending_squash_indices.push(idx);
    }

    #[once]
    pub fn up_process(&mut self) {
        let mut sq = self.state_sq;
        let mut head = self.state_store_head;
        let mut tail = self.state_store_tail;
        let mut count = self.state_store_count;
        let mut alloc_cnt = self.state_sq_alloc_count;
        let mut res_valid = self.state_reservation_valid;
        let res_addr = self.state_reservation_addr;
        let mut in_flight = self.state_stores_in_flight;
        let mut to_wb = self.state_stores_to_wb;
        let mut wb_it = self.state_store_wb_it;
        let mut oldest_sent = self.state_sq_oldest_unscanned_sent;

        let res_mask = pure::reservation_mask();

        // 1. Reservation clear (from snoop/store/SC; set_reservation commits at clock edge).
        if let Some(cr) = self.pending_clear_res.try_consume() {
            if cr.tid < NT && res_valid[cr.tid] {
                if cr.unconditional || (cr.addr & res_mask) == res_addr[cr.tid] {
                    res_valid[cr.tid] = false;
                }
            }
        }

        // 2. Apply squashes and rewind tail per thread.
        let mut sq_squashed = [0usize; NT];
        for idx in self.pending_squash_indices.drain() {
            if idx < SQ_SZ && sq[idx].valid && !sq[idx].can_wb {
                let tid = sq[idx].tid;
                if sq[idx].is_sc && sq[idx].exec_received && !sq[idx].completed && self.fu_real_complete.rdy() {
                    self.fu_real_complete.call((sq[idx].cluster_id, sq[idx].iq_local_id));
                }
                sq[idx] = SQ_ENTRY_EMPTY;
                if tid < NT && count[tid] > 0 {
                    count[tid] = count[tid].wrapping_sub(1);
                    sq_squashed[tid] = sq_squashed[tid].wrapping_add(1);
                }
            }
        }
        let mut st = 0;
        while st < NT {
            if sq_squashed[st] > 0 {
                tail[st] = tail[st]
                    .wrapping_add(self.sq_per_thread)
                    .wrapping_sub(sq_squashed[st] % self.sq_per_thread)
                    % self.sq_per_thread;
            }
            st += 1;
        }

        // 3. Apply dispatch inserts (assign monotone sq_alloc).
        for ins in self.pending_inserts.drain() {
            if ins.sq_idx < SQ_SZ && ins.tid < NT {
                let mut e = SQ_ENTRY_EMPTY;
                e.valid = true;
                e.seqnum = ins.seqnum;
                e.rob_idx = ins.rob_idx;
                e.alloc_no = ins.alloc_no;
                e.sq_alloc = alloc_cnt[ins.tid];
                alloc_cnt[ins.tid] = alloc_cnt[ins.tid].wrapping_add(1);
                e.size = ins.size;
                e.is_atomic = ins.is_atomic;
                e.amo_op = ins.amo_op;
                e.is_sc = ins.is_sc;
                e.is_release = ins.is_release;
                e.cache_maintenance = ins.cache_maintenance;
                e.cbo_type = ins.cbo_type;
                e.is_fence_store = ins.is_fence_store;
                e.barrier = ins.barrier;
                e.non_spec = ins.non_spec;
                e.is_data_prefetch = ins.is_data_prefetch;
                e.force_virt = ins.force_virt;
                e.pc = ins.pc;
                e.vaddr = ins.vaddr;
                e.ssid = ins.ssid;
                e.dest_phys_reg = ins.dest_phys_reg;
                e.dest_valid = ins.dest_valid;
                e.tid = ins.tid;
                e.fsm = SQ_FSM_IDLE;
                sq[ins.sq_idx] = e;
                tail[ins.tid] = tail[ins.tid].wrapping_add(1) % self.sq_per_thread;
                count[ins.tid] = count[ins.tid].wrapping_add(1);
            }
        }

        // 4. Apply non_spec_release & disable_barrier.
        if let Some(ridx) = self.pending_non_spec_release.try_consume() {
            let mut i = 0;
            while i < SQ_SZ {
                if sq[i].valid && sq[i].rob_idx == ridx {
                    sq[i].non_spec = false;
                    if sq[i].is_sc && !sq[i].can_wb {
                        sq[i].can_wb = true;
                        let t = sq[i].tid;
                        if t < NT {
                            to_wb[t] = to_wb[t].wrapping_add(1);
                        }
                    }
                    break;
                }
                i += 1;
            }
        }
        if let Some(bidx) = self.pending_disable_barrier.try_consume() {
            if bidx < SQ_SZ && sq[bidx].valid {
                sq[bidx].barrier = false;
            }
        }

        // 5. Apply execute-store ADDR fields, store DATA, and AMO old-value RMW compute.
        for vs in self.pending_vec_execs.drain() {
            if !vs.squashed && vs.sq_idx < SQ_SZ && sq[vs.sq_idx].valid {
                let idx = vs.sq_idx;
                sq[idx].is_vec = true;
                sq[idx].exec_received = true;
                sq[idx].eff_addr_valid = true;
                sq[idx].data_valid = true;
                sq[idx].scanned = true;
                sq[idx].vaddr = vs.payload.eff_addrs[0];
                sq[idx].phys_addr = vs.payload.eff_addrs[0];
                sq[idx].vec_payload = vs.payload;
                sq[idx].vec_elem_idx = 0;
                sq[idx].vec_in_flight = false;
                sq[idx].fsm = SQ_FSM_EXECUTED;
                let e = sq[idx];
                if self.lsq_execute_resp.rdy() {
                    self.lsq_execute_resp
                        .call(pure::build_store_exec_resp(&e, FAULT_NONE));
                }
            }
        }
        for ef in self.pending_exec_fields.drain() {
            if ef.idx < SQ_SZ && sq[ef.idx].valid {
                sq[ef.idx].exec_received = true;
                sq[ef.idx].vaddr = ef.vaddr;
                sq[ef.idx].cluster_id = ef.cluster_id;
                sq[ef.idx].iq_local_id = ef.iq_local_id;
                sq[ef.idx].split = ef.split;
            }
        }
        for sd in self.pending_store_data.drain() {
            if sd.idx < SQ_SZ && sq[sd.idx].valid {
                sq[sd.idx].store_data = sd.data;
                sq[sd.idx].data_valid = true;
                if sq[sd.idx].eff_addr_valid && sq[sd.idx].fsm == SQ_FSM_WAITING_DATA {
                    sq[sd.idx].fsm = SQ_FSM_EXECUTED;
                    let e = sq[sd.idx];
                    if !e.is_sc && !e.is_atomic && !e.is_fence_store && self.lsq_execute_resp.rdy() {
                        self.lsq_execute_resp
                            .call(pure::build_store_exec_resp(&e, FAULT_NONE));
                    }
                }
            }
        }
        // AMO old-value RMW compute commits at clock edge (breaks LQ<->SQ combinational loop).

        // 6. Apply DTLB physical addresses -> fire violation_check & clear_lfst.
        for pa in self.pending_phys_addrs.drain() {
            if pa.idx < SQ_SZ && sq[pa.idx].valid {
                if pa.fault.fault_valid {
                    sq[pa.idx].fault_info = pa.fault;
                    sq[pa.idx].fsm = SQ_FSM_FAULTED;
                    sq[pa.idx].scanned = true;
                    let e = sq[pa.idx];
                    if !e.is_sc && !e.is_atomic && !e.is_fence_store && self.lsq_execute_resp.rdy() {
                        self.lsq_execute_resp
                            .call(pure::build_store_exec_resp(&e, pa.fault));
                    }
                } else {
                    sq[pa.idx].phys_addr = pa.paddr;
                    sq[pa.idx].eff_addr_valid = true;
                    sq[pa.idx].scanned = true;
                    sq[pa.idx].fsm = if sq[pa.idx].data_valid {
                        SQ_FSM_EXECUTED
                    } else {
                        SQ_FSM_WAITING_DATA
                    };
                    let e = sq[pa.idx];
                    if e.fsm == SQ_FSM_EXECUTED
                        && !e.is_sc
                        && !e.is_atomic
                        && !e.is_fence_store
                        && self.lsq_execute_resp.rdy()
                    {
                        self.lsq_execute_resp
                            .call(pure::build_store_exec_resp(&e, FAULT_NONE));
                    }
                    if e.ssid != 0 && self.clear_lfst.rdy() {
                        self.clear_lfst.call((e.ssid, pa.idx));
                    }
                    if (!e.cache_maintenance || e.cbo_type == CBO_ZERO)
                        && self.violation_check.rdy()
                    {
                        self.violation_check.call(LQViolationCheckReq {
                            tid: e.tid,
                            store_pa: e.phys_addr,
                            store_size: if e.cache_maintenance {
                                CACHE_BLK_SIZE as u8
                            } else {
                                e.size
                            },
                            store_sq_alloc: e.sq_alloc,
                            store_seq: e.seqnum,
                            store_pc: e.pc,
                        });
                    }
                }
            }
        }

        // 7. Commit stores (mark can_wb for entries with alloc_no <= up_to_alloc_no).
        if let Some(cs) = self.pending_commit_stores.try_consume() {
            if cs.tid < NT {
                let tid = cs.tid;
                let base = tid.wrapping_mul(self.sq_per_thread);
                let mut local = 0;
                while local < self.sq_per_thread {
                    let idx = base.wrapping_add(local);
                    if sq[idx].valid && !sq[idx].can_wb && !sq[idx].is_sc && sq[idx].alloc_no <= cs.up_to_alloc_no {
                        sq[idx].can_wb = true;
                        to_wb[tid] = to_wb[tid].wrapping_add(1);
                    }
                    local += 1;
                }
            }
        }

        // 8. Process D-Cache store completions & batch-pop completed SQ head entries.
        for sc in self.pending_store_complete.drain() {
            if sc.idx < SQ_SZ && sq[sc.idx].valid {
                let tid = sq[sc.idx].tid;
                if sq[sc.idx].is_vec {
                    if tid < NT && in_flight[tid] > 0 {
                        in_flight[tid] = in_flight[tid].wrapping_sub(1);
                    }
                    sq[sc.idx].vec_in_flight = false;
                    sq[sc.idx].vec_elem_idx = sq[sc.idx].vec_elem_idx.wrapping_add(1);
                    if sq[sc.idx].vec_elem_idx >= sq[sc.idx].vec_payload.count {
                        sq[sc.idx].completed = true;
                        sq[sc.idx].fsm = SQ_FSM_COMPLETED;
                        let e = sq[sc.idx];
                        if self.store_complete_notify.rdy() {
                            self.store_complete_notify.call(e.seqnum);
                        }
                    }
                    continue;
                }
                sq[sc.idx].completed = true;
                sq[sc.idx].fsm = SQ_FSM_COMPLETED;
                if tid < NT && in_flight[tid] > 0 {
                    in_flight[tid] = in_flight[tid].wrapping_sub(1);
                }
                let e = sq[sc.idx];
                if self.store_complete_notify.rdy() {
                    self.store_complete_notify.call(e.seqnum);
                }
                if e.is_sc {
                    if self.lsq_execute_resp.rdy() {
                        self.lsq_execute_resp
                            .call(pure::build_sc_exec_resp(&e, 0, FAULT_NONE));
                    }
                    if self.fu_real_complete.rdy() {
                        self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                    }
                    if e.dest_valid && self.sb_set_reg.rdy() {
                        self.sb_set_reg.call(e.dest_phys_reg);
                    }
                }
            }
        }

        let mut pt = 0;
        while pt < NT {
            let base = pt.wrapping_mul(self.sq_per_thread);
            let mut popped = 0usize;
            while popped < POP_W && count[pt] > 0 {
                let idx = base.wrapping_add(head[pt] % self.sq_per_thread);
                if sq[idx].valid && sq[idx].completed {
                    sq[idx] = SQ_ENTRY_EMPTY;
                    head[pt] = head[pt].wrapping_add(1) % self.sq_per_thread;
                    count[pt] = count[pt].wrapping_sub(1);
                    popped = popped.wrapping_add(1);
                } else {
                    break;
                }
            }
            pt += 1;
        }

        // 9. Issue committed stores to D-Cache (with SC reservation check & fence skip).
        let mut wt = 0;
        while wt < NT {
            let base = wt.wrapping_mul(self.sq_per_thread);
            while to_wb[wt] > 0 && in_flight[wt] < DC_W_PORTS {
                let idx = base.wrapping_add(wb_it[wt] % self.sq_per_thread);
                let e = sq[idx];
                if !e.valid || !e.can_wb || e.issued || e.completed {
                    break;
                }
                if e.is_fence_store || e.is_data_prefetch {
                    sq[idx].issued = true;
                    sq[idx].completed = true;
                    sq[idx].fsm = SQ_FSM_COMPLETED;
                    wb_it[wt] = wb_it[wt].wrapping_add(1) % self.sq_per_thread;
                    to_wb[wt] = to_wb[wt].wrapping_sub(1);
                    continue;
                }
                if !e.eff_addr_valid || !e.data_valid || e.non_spec {
                    break;
                }
                if e.is_sc {
                    let hit = res_valid[wt] && (e.phys_addr & res_mask) == res_addr[wt];
                    // SC unconditionally clears this hart's reservation.
                    res_valid[wt] = false;
                    if !hit {
                        // SC failed: no memory write, complete with result = 1.
                        sq[idx].sc_failed = true;
                        sq[idx].issued = true;
                        sq[idx].completed = true;
                        sq[idx].fsm = SQ_FSM_COMPLETED;
                        wb_it[wt] = wb_it[wt].wrapping_add(1) % self.sq_per_thread;
                        to_wb[wt] = to_wb[wt].wrapping_sub(1);
                        if self.lsq_execute_resp.rdy() {
                            self.lsq_execute_resp
                                .call(pure::build_sc_exec_resp(&e, 1, FAULT_NONE));
                        }
                        if self.fu_real_complete.rdy() {
                            self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                        }
                        if e.dest_valid && self.sb_set_reg.rdy() {
                            self.sb_set_reg.call(e.dest_phys_reg);
                        }
                        continue;
                    }
                }
                if e.is_vec {
                    let vcnt = e.vec_payload.count;
                    if vcnt == 0 {
                        sq[idx].issued = true;
                        sq[idx].completed = true;
                        sq[idx].fsm = SQ_FSM_COMPLETED;
                        wb_it[wt] = wb_it[wt].wrapping_add(1) % self.sq_per_thread;
                        to_wb[wt] = to_wb[wt].wrapping_sub(1);
                        continue;
                    }
                    if e.vec_in_flight || !self.dcache_store_pa_req.rdy() {
                        break;
                    }
                    let k = e.vec_elem_idx;
                    self.dcache_store_pa_req.call(StoreToDCacheReq {
                        phys_addr: e.vec_payload.eff_addrs[k],
                        size: e.vec_payload.elem_size,
                        data: e.vec_payload.store_data[k],
                        cbo_type: CBO_NONE,
                        idx,
                        is_frag1: false,
                        memory_type: MEM_TYPE_CACHEABLE,
                        barrier: false,
                    });
                    sq[idx].vec_in_flight = true;
                    in_flight[wt] = in_flight[wt].wrapping_add(1);
                    if k.wrapping_add(1) >= vcnt {
                        sq[idx].issued = true;
                        sq[idx].fsm = SQ_FSM_ISSUED;
                        wb_it[wt] = wb_it[wt].wrapping_add(1) % self.sq_per_thread;
                        to_wb[wt] = to_wb[wt].wrapping_sub(1);
                    } else {
                        break;
                    }
                    continue;
                }
                if !self.dcache_store_pa_req.rdy() {
                    break;
                }
                self.dcache_store_pa_req.call(StoreToDCacheReq {
                    phys_addr: e.phys_addr,
                    size: e.size,
                    data: e.store_data,
                    cbo_type: e.cbo_type,
                    idx,
                    is_frag1: false,
                    memory_type: MEM_TYPE_CACHEABLE,
                    barrier: e.barrier,
                });
                sq[idx].issued = true;
                sq[idx].fsm = SQ_FSM_ISSUED;
                in_flight[wt] = in_flight[wt].wrapping_add(1);
                wb_it[wt] = wb_it[wt].wrapping_add(1) % self.sq_per_thread;
                to_wb[wt] = to_wb[wt].wrapping_sub(1);
            }
            wt += 1;
        }

        // 10. Design B §14: compute oldest un-scanned sq_alloc per thread and push on change.
        let mut ut = 0;
        while ut < NT {
            let base = ut.wrapping_mul(self.sq_per_thread);
            let mut oldest: i64 = -1;
            let mut local = 0;
            while local < self.sq_per_thread {
                let e = sq[base.wrapping_add(local)];
                if e.valid {
                    let is_unscanned = if e.is_fence_store {
                        e.barrier
                    } else {
                        !e.scanned
                    };
                    if is_unscanned && (oldest < 0 || e.sq_alloc < oldest) {
                        oldest = e.sq_alloc;
                    }
                }
                local += 1;
            }
            if oldest != oldest_sent[ut] && self.oldest_unscanned_update.rdy() {
                self.oldest_unscanned_update.call((ut, oldest));
                oldest_sent[ut] = oldest;
            }
            ut += 1;
        }

        self.next_step.set(SQStepDelta {
            sq,
            head,
            tail,
            count,
            sq_alloc_count: alloc_cnt,
            res_valid,
            res_addr,
            stores_in_flight: in_flight,
            stores_to_wb: to_wb,
            store_wb_it: wb_it,
            oldest_unscanned_sent: oldest_sent,
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        if let Some(d) = self.next_step.try_consume() {
            self.state_sq = d.sq;
            self.state_store_head = d.head;
            self.state_store_tail = d.tail;
            self.state_store_count = d.count;
            self.state_sq_alloc_count = d.sq_alloc_count;
            self.state_reservation_valid = d.res_valid;
            self.state_reservation_addr = d.res_addr;
            self.state_stores_in_flight = d.stores_in_flight;
            self.state_stores_to_wb = d.stores_to_wb;
            self.state_store_wb_it = d.store_wb_it;
            self.state_sq_oldest_unscanned_sent = d.oldest_unscanned_sent;
        }
        let res_mask = pure::reservation_mask();
        if let Some((addr, tid)) = self.pending_set_res.try_consume() {
            if tid < NT {
                self.state_reservation_valid[tid] = true;
                self.state_reservation_addr[tid] = addr & res_mask;
            }
        }
        for (sq_idx, old_val) in self.pending_amo_data.drain() {
            if sq_idx < SQ_SZ && self.state_sq[sq_idx].valid && self.state_sq[sq_idx].is_atomic {
                let e = self.state_sq[sq_idx];
                let new_val = pure::amo_compute_new(old_val, e.store_data, e.amo_op, e.size);
                self.state_sq[sq_idx].store_data = new_val;
                self.state_sq[sq_idx].amo_data_ready = true;
                self.state_sq[sq_idx].data_valid = true;
                if self.state_sq[sq_idx].eff_addr_valid {
                    self.state_sq[sq_idx].fsm = SQ_FSM_EXECUTED;
                }
            }
        }
    }
}
