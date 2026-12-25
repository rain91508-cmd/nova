//! LSQParentCL: Load-Store Queue parent coordinator, converted from
//! `lsq_parent_cl.py` (`LSQ_Block_Spec.md` §§1-4, ADR 0021/0022/0024/0030/0041).
//!
//! Architecture & invariants:
//! - Coordinates `LQCoreCL`, `SQStoreCL`, `StoreSet`, and `MMUCL` (D-side
//!   translation):
//!   * Synchronous dispatch-time allocation (`insert_load` -> `lq_idx`,
//!     `insert_store` -> `sq_idx`) capturing Design B `sq_snap`, querying
//!     `StoreSet::check_inst`, and forwarding `LQCoreInsertReq` /
//!     `SQCoreInsertReq` + `StoreSet::populate_lfst`.
//!   * Execute-time address arrival (`execute_load`, `execute_store`,
//!     `execute_store_data`): updates LQ/SQ execute fields, builds ADR-0022
//!     bit-field tag `[is_sq:1][is_frag1:1][idx:N]` with per-thread `epoch`,
//!     reads `VMContext` via `csr_vm_read`, and issues `TranslateReq` to `MMUCL`.
//!   * Translation result routing (`translate_result` from `MMUCL`): drops
//!     stale-epoch responses, decodes ADR-0022 tag, and routes to
//!     `lq_set_phys_addr` or `sq_set_phys_addr`.
//!   * Commit & squash routing (`commit_loads`, `commit_stores`,
//!     `non_spec_release`, `squash`): bumps `epoch`, invalidates younger
//!     LQ/SQ slots (`alloc_no > boundary_alloc_no`), and forwards P5 positional
//!     squash to `StoreSet`.

use crate::cl::params::{LQ_SIZE, MAX_THREADS, SQ_SIZE};
use crate::cl::store_set::{PopulateLfstReq, StoreSetPrediction, StoreSetSquashReq};
use crate::cl::types::{
    LQCommitLoadsReq, LQCoreInsertReq, LQSetExecFieldsReq, LQSetPhysAddrReq, LSQExecLoadReq,
    LSQExecStoreReq, LSQExecVecLoadReq, LSQExecVecStoreReq, LSQInsertLoadReq, LSQInsertStoreReq, LSQSquashReq, SQCommitStoresReq,
    SQCoreInsertReq, SQSetExecFieldsReq, SQSetPhysAddrReq, SQSetStoreDataReq, TranslateReq,
    TranslateResult, VMContext, LQ_CORE_INSERT_EMPTY, MMU_CMD_ATOM_W, MMU_CMD_LD, MMU_CMD_ST,
    SPLIT_RECORD_EMPTY, SQ_CORE_INSERT_EMPTY, VM_CONTEXT_M_BARE,
};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Pending, PendingBatch};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct EntryMeta {
    valid: bool,
    tid: usize,
    alloc_no: i64,
    size: u8,
    is_atomic: bool,
    force_virt: bool,
    can_wb: bool,
    vaddr: u64,
    req_epoch: u64,
}

const ENTRY_META_EMPTY: EntryMeta = EntryMeta {
    valid: false,
    tid: 0,
    alloc_no: 0,
    size: 8,
    is_atomic: false,
    force_virt: false,
    can_wb: false,
    vaddr: 0,
    req_epoch: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct LSQParentStepDelta<const LQ_SZ: usize, const SQ_SZ: usize, const NT: usize> {
    lq_meta: [EntryMeta; LQ_SZ],
    sq_meta: [EntryMeta; SQ_SZ],
    lq_tail: [usize; NT],
    lq_count: [usize; NT],
    sq_tail: [usize; NT],
    sq_count: [usize; NT],
    sq_alloc_count: [i64; NT],
    epoch: [u64; NT],
}

#[ratchet::cl_pure]
pub mod pure {
    use crate::cl::types::{TranslateReq, VMContext, TRANSLATE_REQ_EMPTY};

    /// ADR-0022 tag encode: `[is_sq:1][is_frag1:1][idx:tag_n]`.
    pub fn encode_tag(is_sq: bool, is_frag1: bool, idx: usize, tag_n: u32) -> usize {
        let sq_bit = if is_sq { 1usize.wrapping_shl(tag_n.wrapping_add(1)) } else { 0 };
        let f1_bit = if is_frag1 { 1usize.wrapping_shl(tag_n) } else { 0 };
        let mask = (1usize.wrapping_shl(tag_n)).wrapping_sub(1);
        sq_bit | f1_bit | (idx & mask)
    }

    /// ADR-0022 tag decode -> `(is_sq, is_frag1, idx)`.
    pub fn decode_tag(tag: usize, tag_n: u32) -> (bool, bool, usize) {
        let is_sq = ((tag.wrapping_shr(tag_n.wrapping_add(1))) & 1) != 0;
        let is_frag1 = ((tag.wrapping_shr(tag_n)) & 1) != 0;
        let mask = (1usize.wrapping_shl(tag_n)).wrapping_sub(1);
        (is_sq, is_frag1, tag & mask)
    }

    pub fn build_translate_req(
        tag: usize,
        vaddr: u64,
        tid: usize,
        cmd: u8,
        size: u8,
        epoch: u64,
        force_virt: bool,
        vctx: &VMContext,
    ) -> TranslateReq {
        let mut r = TRANSLATE_REQ_EMPTY;
        r.tag = tag;
        r.vaddr = vaddr;
        r.tid = tid;
        r.cmd = cmd;
        r.epoch = epoch;
        r.tlb_hint = tag as u64;
        r.force_virt = force_virt || vctx.force_virt;
        r.size = size;
        r.cur_priv = vctx.cur_priv;
        r.mprv = vctx.mprv;
        r.mpp = vctx.mpp;
        r.sum = vctx.sum;
        r.mxr = vctx.mxr;
        r.v = vctx.v;
        r.satp = vctx.satp;
        r.vsatp = vctx.vsatp;
        r.hgatp = vctx.hgatp;
        r.hade_m = vctx.hade_m;
        r.hade_h = vctx.hade_h;
        r
    }
}

#[cl_component]
pub struct LSQParentCL<
    const LQ_SZ: usize = LQ_SIZE,
    const SQ_SZ: usize = SQ_SIZE,
    const NT: usize = MAX_THREADS,
> {
    #[state(default = [ENTRY_META_EMPTY; LQ_SZ])]
    state_lq_meta: [EntryMeta; LQ_SZ],
    #[state(default = [ENTRY_META_EMPTY; SQ_SZ])]
    state_sq_meta: [EntryMeta; SQ_SZ],
    #[state(default = [0; NT])]
    pub state_lq_tail: [usize; NT],
    #[state(default = [0; NT])]
    pub state_lq_count: [usize; NT],
    #[state(default = [0; NT])]
    pub state_sq_tail: [usize; NT],
    #[state(default = [0; NT])]
    pub state_sq_count: [usize; NT],
    #[state(default = [0; NT])]
    pub state_sq_alloc_count: [i64; NT],
    #[state(default = [0; NT])]
    pub state_epoch: [u64; NT],

    // Layer-1 pending inputs.
    #[pending(vis = bypass)]
    pending_ins_loads: PendingBatch<(usize, i64, LSQInsertLoadReq), 8>,
    #[pending(vis = bypass)]
    pending_ins_stores: PendingBatch<(usize, LSQInsertStoreReq), 8>,
    #[pending(vis = bypass)]
    pending_exec_loads: PendingBatch<LSQExecLoadReq, 8>,
    #[pending(vis = bypass)]
    pending_exec_stores: PendingBatch<LSQExecStoreReq, 8>,
    #[pending(vis = bypass)]
    pending_exec_vec_loads: PendingBatch<LSQExecVecLoadReq, 4>,
    #[pending(vis = bypass)]
    pending_exec_vec_stores: PendingBatch<LSQExecVecStoreReq, 4>,
    #[pending(vis = bypass)]
    pending_exec_store_data: PendingBatch<SQSetStoreDataReq, 8>,
    #[pending(vis = bypass)]
    pending_xlate_resps: PendingBatch<TranslateResult, 8>,
    #[pending(vis = bypass)]
    pending_commit_loads: Pending<LQCommitLoadsReq>,
    #[pending(vis = bypass)]
    pending_commit_stores: Pending<SQCommitStoresReq>,
    #[pending(vis = bypass)]
    pending_non_spec_release: Pending<usize>,
    #[pending(vis = bypass)]
    pending_squash: Pending<LSQSquashReq>,

    // Staged commit delta.
    #[pending]
    next_step: Pending<LSQParentStepDelta<LQ_SZ, SQ_SZ, NT>>,

    // Caller outputs to LQCoreCL, SQStoreCL, StoreSet, MMUCL, CSRFile.
    #[caller]
    pub lq_insert: Caller<LQCoreInsertReq, ()>,
    #[caller]
    pub sq_insert: Caller<SQCoreInsertReq, ()>,
    #[caller]
    pub lq_set_exec_fields: Caller<LQSetExecFieldsReq, ()>,
    #[caller]
    pub sq_set_exec_fields: Caller<SQSetExecFieldsReq, ()>,
    #[caller]
    pub lq_set_vec_exec: Caller<LSQExecVecLoadReq, ()>,
    #[caller]
    pub sq_set_vec_exec: Caller<LSQExecVecStoreReq, ()>,
    #[caller]
    pub sq_set_store_data: Caller<SQSetStoreDataReq, ()>,
    #[caller]
    pub lq_set_phys_addr: Caller<LQSetPhysAddrReq, ()>,
    #[caller]
    pub sq_set_phys_addr: Caller<SQSetPhysAddrReq, ()>,
    #[caller]
    pub lq_commit_loads: Caller<LQCommitLoadsReq, ()>,
    #[caller]
    pub sq_commit_stores: Caller<SQCommitStoresReq, ()>,
    #[caller]
    pub sq_non_spec_release: Caller<usize, ()>,
    #[caller]
    pub lq_squash_entry: Caller<usize, ()>,
    #[caller]
    pub sq_squash_entry: Caller<usize, ()>,
    #[caller]
    pub translate_req: Caller<TranslateReq, ()>,
    #[caller]
    pub ss_check_inst: Caller<u64, StoreSetPrediction>,
    #[caller]
    pub ss_populate_lfst: Caller<PopulateLfstReq, ()>,
    #[caller]
    pub ss_squash: Caller<StoreSetSquashReq, ()>,
    #[caller]
    pub csr_vm_read: Caller<usize, VMContext>,

    pub lq_per_thread: usize,
    pub sq_per_thread: usize,
    pub tag_n: u32,
}

impl<const LQ_SZ: usize, const SQ_SZ: usize, const NT: usize> LSQParentCL<LQ_SZ, SQ_SZ, NT> {
    pub fn construct() -> Self {
        assert!(LQ_SZ >= 2 && SQ_SZ >= 2 && NT >= 1);
        let lq_per_thread = LQ_SZ / NT;
        let sq_per_thread = SQ_SZ / NT;
        let max_q = if LQ_SZ > SQ_SZ { LQ_SZ } else { SQ_SZ };
        let tag_n = (usize::BITS - (max_q.saturating_sub(1)).leading_zeros()).max(1);
        Self::cl_new(lq_per_thread, sq_per_thread, tag_n)
    }
}

#[cl_impl]
impl<const LQ_SZ: usize, const SQ_SZ: usize, const NT: usize> LSQParentCL<LQ_SZ, SQ_SZ, NT> {
    #[callee]
    pub fn free_lq_entries(&self, tid: usize) -> usize {
        if tid < NT {
            self.lq_per_thread.saturating_sub(self.state_lq_count[tid])
        } else {
            0
        }
    }

    #[callee]
    pub fn free_sq_entries(&self, tid: usize) -> usize {
        if tid < NT {
            self.sq_per_thread.saturating_sub(self.state_sq_count[tid])
        } else {
            0
        }
    }

    /// Dispatch-time LQ allocation: returns assigned `lq_idx` synchronously.
    #[callee(vis = bypass)]
    pub fn insert_load(&mut self, req: LSQInsertLoadReq) -> usize {
        let tid = if req.tid < NT { req.tid } else { 0 };
        let prior = self.pending_ins_loads.len();
        let base = tid.wrapping_mul(self.lq_per_thread);
        let idx = base.wrapping_add(
            self.state_lq_tail[tid].wrapping_add(prior) % self.lq_per_thread,
        );
        let mut older_same_cycle = 0i64;
        let stores = self.pending_ins_stores.as_slice();
        let mut k = 0;
        while k < stores.len() {
            if stores[k].1.tid == tid && stores[k].1.alloc_no < req.alloc_no {
                older_same_cycle = older_same_cycle.wrapping_add(1);
            }
            k += 1;
        }
        let sq_snap = self.state_sq_alloc_count[tid].wrapping_add(older_same_cycle);
        self.pending_ins_loads.push((idx, sq_snap, req));
        idx
    }

    /// Dispatch-time SQ allocation: returns assigned `sq_idx` synchronously.
    #[callee(vis = bypass)]
    pub fn insert_store(&mut self, req: LSQInsertStoreReq) -> usize {
        let tid = if req.tid < NT { req.tid } else { 0 };
        let prior = self.pending_ins_stores.len();
        let base = tid.wrapping_mul(self.sq_per_thread);
        let idx = base.wrapping_add(
            self.state_sq_tail[tid].wrapping_add(prior) % self.sq_per_thread,
        );
        self.pending_ins_stores.push((idx, req));
        idx
    }

    #[callee(vis = bypass)]
    pub fn execute_load(&mut self, req: LSQExecLoadReq) {
        self.pending_exec_loads.push(req);
    }

    #[callee(vis = bypass)]
    pub fn execute_store(&mut self, req: LSQExecStoreReq) {
        self.pending_exec_stores.push(req);
    }

    #[callee(vis = bypass)]
    pub fn execute_vec_load(&mut self, req: LSQExecVecLoadReq) {
        self.pending_exec_vec_loads.push(req);
    }

    #[callee(vis = bypass)]
    pub fn execute_vec_store(&mut self, req: LSQExecVecStoreReq) {
        self.pending_exec_vec_stores.push(req);
    }

    #[callee(vis = bypass)]
    pub fn execute_store_data(&mut self, req: SQSetStoreDataReq) {
        self.pending_exec_store_data.push(req);
    }

    #[callee(vis = bypass)]
    pub fn translate_result(&mut self, resp: TranslateResult) {
        self.pending_xlate_resps.push(resp);
    }

    #[callee(rdy = !self.pending_commit_loads.valid(), vis = bypass)]
    pub fn commit_loads(&mut self, req: LQCommitLoadsReq) {
        self.pending_commit_loads.set(req);
    }

    #[callee(rdy = !self.pending_commit_stores.valid(), vis = bypass)]
    pub fn commit_stores(&mut self, req: SQCommitStoresReq) {
        self.pending_commit_stores.set(req);
    }

    #[callee(rdy = !self.pending_non_spec_release.valid(), vis = bypass)]
    pub fn non_spec_release(&mut self, rob_idx: usize) {
        self.pending_non_spec_release.set(rob_idx);
    }

    #[callee(rdy = !self.pending_squash.valid(), vis = bypass)]
    pub fn squash(&mut self, req: LSQSquashReq) {
        self.pending_squash.set(req);
    }

    #[once]
    pub fn up_process(&mut self) {
        let mut lq_meta = self.state_lq_meta;
        let mut sq_meta = self.state_sq_meta;
        let mut lq_tail = self.state_lq_tail;
        let mut lq_count = self.state_lq_count;
        let mut sq_tail = self.state_sq_tail;
        let mut sq_count = self.state_sq_count;
        let mut sq_alloc_cnt = self.state_sq_alloc_count;
        let mut epoch = self.state_epoch;

        // 1. Squash handling (highest priority): bump epoch, invalidate younger LQ/SQ slots.
        if let Some(sq_req) = self.pending_squash.try_consume() {
            if sq_req.tid < NT {
                let tid = sq_req.tid;
                epoch[tid] = epoch[tid].wrapping_add(1);
                let lbase = tid.wrapping_mul(self.lq_per_thread);
                let mut lq_squashed = 0usize;
                let mut li = 0;
                while li < self.lq_per_thread {
                    let idx = lbase.wrapping_add(li);
                    if lq_meta[idx].valid && lq_meta[idx].alloc_no > sq_req.boundary_alloc_no {
                        lq_meta[idx] = ENTRY_META_EMPTY;
                        if lq_count[tid] > 0 {
                            lq_count[tid] = lq_count[tid].wrapping_sub(1);
                        }
                        lq_squashed = lq_squashed.wrapping_add(1);
                        if self.lq_squash_entry.rdy() {
                            self.lq_squash_entry.call(idx);
                        }
                    }
                    li += 1;
                }
                if lq_squashed > 0 {
                    lq_tail[tid] = lq_tail[tid]
                        .wrapping_add(self.lq_per_thread)
                        .wrapping_sub(lq_squashed % self.lq_per_thread)
                        % self.lq_per_thread;
                }
                let sbase = tid.wrapping_mul(self.sq_per_thread);
                let mut sq_squashed = 0usize;
                let mut si = 0;
                while si < self.sq_per_thread {
                    let idx = sbase.wrapping_add(si);
                    if sq_meta[idx].valid
                        && !sq_meta[idx].can_wb
                        && sq_meta[idx].alloc_no > sq_req.boundary_alloc_no
                    {
                        sq_meta[idx] = ENTRY_META_EMPTY;
                        if sq_count[tid] > 0 {
                            sq_count[tid] = sq_count[tid].wrapping_sub(1);
                        }
                        sq_squashed = sq_squashed.wrapping_add(1);
                        if self.sq_squash_entry.rdy() {
                            self.sq_squash_entry.call(idx);
                        }
                    }
                    si += 1;
                }
                if sq_squashed > 0 {
                    if self.ss_squash.rdy() {
                        self.ss_squash.call(StoreSetSquashReq {
                            sq_base: sbase,
                            tail_local: sq_tail[tid],
                            first_off: Some(1),
                            last_off: Some(sq_squashed),
                            tid,
                        });
                    }
                    sq_tail[tid] = sq_tail[tid]
                        .wrapping_add(self.sq_per_thread)
                        .wrapping_sub(sq_squashed % self.sq_per_thread)
                        % self.sq_per_thread;
                }
            }
        }

        // 2. Dispatch inserts: stores first so sq_alloc_cnt advances for older stores, then loads.
        for (idx, req) in self.pending_ins_stores.drain() {
            if idx < SQ_SZ && req.tid < NT {
                let pred = if self.ss_check_inst.rdy() {
                    self.ss_check_inst.call(req.pc)
                } else {
                    StoreSetPrediction {
                        valid: false,
                        ssid: 0,
                        sq_idx: 0,
                    }
                };
                if pred.ssid != 0 && self.ss_populate_lfst.rdy() {
                    self.ss_populate_lfst.call(PopulateLfstReq {
                        ssid: pred.ssid,
                        sq_idx: idx,
                    });
                }
                sq_meta[idx] = EntryMeta {
                    valid: true,
                    tid: req.tid,
                    alloc_no: req.alloc_no,
                    size: req.mem_size,
                    is_atomic: req.is_atomic,
                    force_virt: req.force_virt,
                    can_wb: false,
                    vaddr: 0,
                    req_epoch: 0,
                };
                sq_tail[req.tid] = sq_tail[req.tid].wrapping_add(1) % self.sq_per_thread;
                sq_count[req.tid] = sq_count[req.tid].wrapping_add(1);
                sq_alloc_cnt[req.tid] = sq_alloc_cnt[req.tid].wrapping_add(1);

                let mut sq_ins = SQ_CORE_INSERT_EMPTY;
                sq_ins.sq_idx = idx;
                sq_ins.seqnum = req.seqnum;
                sq_ins.rob_idx = req.rob_idx;
                sq_ins.alloc_no = req.alloc_no;
                sq_ins.size = req.mem_size;
                sq_ins.is_atomic = req.is_atomic;
                sq_ins.is_sc = req.is_sc;
                sq_ins.non_spec = req.is_sc;
                sq_ins.is_release = req.is_release;
                sq_ins.cache_maintenance = req.cache_maintenance;
                sq_ins.cbo_type = req.cbo_type;
                sq_ins.tid = req.tid;
                sq_ins.pc = req.pc;
                sq_ins.ssid = pred.ssid;
                sq_ins.dest_phys_reg = req.dest_phys_reg;
                sq_ins.dest_valid = req.dest_valid;
                sq_ins.amo_op = req.amo_op;
                sq_ins.is_fence_store = req.is_fence_store;
                sq_ins.barrier = req.barrier;
                sq_ins.force_virt = req.force_virt;
                if self.sq_insert.rdy() {
                    self.sq_insert.call(sq_ins);
                }
            }
        }

        for (idx, captured_sq_snap, req) in self.pending_ins_loads.drain() {
            if idx < LQ_SZ && req.tid < NT {
                let pred = if self.ss_check_inst.rdy() {
                    self.ss_check_inst.call(req.pc)
                } else {
                    StoreSetPrediction {
                        valid: false,
                        ssid: 0,
                        sq_idx: 0,
                    }
                };
                lq_meta[idx] = EntryMeta {
                    valid: true,
                    tid: req.tid,
                    alloc_no: req.alloc_no,
                    size: req.mem_size,
                    is_atomic: req.is_atomic,
                    force_virt: req.force_virt,
                    can_wb: false,
                    vaddr: 0,
                    req_epoch: 0,
                };
                lq_tail[req.tid] = lq_tail[req.tid].wrapping_add(1) % self.lq_per_thread;
                lq_count[req.tid] = lq_count[req.tid].wrapping_add(1);

                let mut lq_ins = LQ_CORE_INSERT_EMPTY;
                lq_ins.lq_idx = idx;
                lq_ins.seqnum = req.seqnum;
                lq_ins.rob_idx = req.rob_idx;
                lq_ins.alloc_no = req.alloc_no;
                lq_ins.sre_id = req.sre_id;
                lq_ins.size = req.mem_size;
                lq_ins.is_signed = req.is_signed;
                lq_ins.pc = req.pc;
                lq_ins.tid = req.tid;
                lq_ins.is_lr = req.is_lr;
                lq_ins.is_atomic = req.is_atomic;
                lq_ins.is_acquire = req.is_acquire;
                lq_ins.sq_idx = req.sq_idx;
                lq_ins.dest_phys_reg = req.dest_phys_reg;
                lq_ins.dest_valid = req.dest_valid;
                lq_ins.predicted_producer_sq_idx = if pred.valid { Some(pred.sq_idx) } else { None };
                lq_ins.force_virt = req.force_virt;
                lq_ins.sq_snap = captured_sq_snap;
                if self.lq_insert.rdy() {
                    self.lq_insert.call(lq_ins);
                }
            }
        }

        // 3. Execute load / store -> update child exec fields & issue MMU translate_req.
        for evl in self.pending_exec_vec_loads.drain() {
            if !evl.squashed && evl.lq_idx < LQ_SZ && lq_meta[evl.lq_idx].valid {
                lq_meta[evl.lq_idx].vaddr = evl.payload.eff_addrs[0];
                lq_meta[evl.lq_idx].req_epoch = epoch[lq_meta[evl.lq_idx].tid];
                if self.lq_set_vec_exec.rdy() {
                    self.lq_set_vec_exec.call(evl);
                }
            }
        }
        for evs in self.pending_exec_vec_stores.drain() {
            if !evs.squashed && evs.sq_idx < SQ_SZ && sq_meta[evs.sq_idx].valid {
                sq_meta[evs.sq_idx].vaddr = evs.payload.eff_addrs[0];
                sq_meta[evs.sq_idx].req_epoch = epoch[sq_meta[evs.sq_idx].tid];
                if self.sq_set_vec_exec.rdy() {
                    self.sq_set_vec_exec.call(evs);
                }
            }
        }
        for el in self.pending_exec_loads.drain() {
            if !el.squashed && el.lq_idx < LQ_SZ && lq_meta[el.lq_idx].valid {
                lq_meta[el.lq_idx].vaddr = el.eff_addr;
                lq_meta[el.lq_idx].req_epoch = epoch[lq_meta[el.lq_idx].tid];
                let m = lq_meta[el.lq_idx];
                if self.lq_set_exec_fields.rdy() {
                    self.lq_set_exec_fields.call(LQSetExecFieldsReq {
                        idx: el.lq_idx,
                        vaddr: el.eff_addr,
                        cluster_id: el.cluster_id,
                        iq_local_id: el.iq_local_id,
                        split: SPLIT_RECORD_EMPTY,
                    });
                }
                if self.translate_req.rdy() {
                    let vctx = if self.csr_vm_read.rdy() {
                        self.csr_vm_read.call(m.tid)
                    } else {
                        VM_CONTEXT_M_BARE
                    };
                    let tag = pure::encode_tag(false, false, el.lq_idx, self.tag_n);
                    let cmd = if m.is_atomic { MMU_CMD_ATOM_W } else { MMU_CMD_LD };
                    self.translate_req.call(pure::build_translate_req(
                        tag,
                        el.eff_addr,
                        m.tid,
                        cmd,
                        m.size,
                        epoch[m.tid],
                        m.force_virt,
                        &vctx,
                    ));
                }
            }
        }

        for es in self.pending_exec_stores.drain() {
            if !es.squashed && es.sq_idx < SQ_SZ && sq_meta[es.sq_idx].valid {
                sq_meta[es.sq_idx].vaddr = es.eff_addr;
                sq_meta[es.sq_idx].req_epoch = epoch[sq_meta[es.sq_idx].tid];
                let m = sq_meta[es.sq_idx];
                if self.sq_set_exec_fields.rdy() {
                    self.sq_set_exec_fields.call(SQSetExecFieldsReq {
                        idx: es.sq_idx,
                        vaddr: es.eff_addr,
                        cluster_id: es.cluster_id,
                        iq_local_id: es.iq_local_id,
                        split: SPLIT_RECORD_EMPTY,
                    });
                }
                if self.translate_req.rdy() {
                    let vctx = if self.csr_vm_read.rdy() {
                        self.csr_vm_read.call(m.tid)
                    } else {
                        VM_CONTEXT_M_BARE
                    };
                    let tag = pure::encode_tag(true, false, es.sq_idx, self.tag_n);
                    let cmd = if m.is_atomic { MMU_CMD_ATOM_W } else { MMU_CMD_ST };
                    self.translate_req.call(pure::build_translate_req(
                        tag,
                        es.eff_addr,
                        m.tid,
                        cmd,
                        m.size,
                        epoch[m.tid],
                        m.force_virt,
                        &vctx,
                    ));
                }
            }
        }

        for sd in self.pending_exec_store_data.drain() {
            if self.sq_set_store_data.rdy() {
                self.sq_set_store_data.call(sd);
            }
        }

        // 4. Route MMU translate_result -> LQ or SQ (re-translate stale-epoch responses for surviving entries).
        for tr in self.pending_xlate_resps.drain() {
            let (is_sq, is_frag1, idx) = pure::decode_tag(tr.tag, self.tag_n);
            if is_sq {
                if idx < SQ_SZ && sq_meta[idx].valid {
                    let m = sq_meta[idx];
                    if tr.epoch == epoch[m.tid] {
                        if self.sq_set_phys_addr.rdy() {
                            self.sq_set_phys_addr.call(SQSetPhysAddrReq {
                                idx,
                                paddr: tr.paddr,
                                fault: tr.fault,
                                is_frag1,
                            });
                        }
                    } else if tr.epoch >= m.req_epoch && tr.epoch < epoch[m.tid] {
                        if self.translate_req.rdy() {
                            sq_meta[idx].req_epoch = epoch[m.tid];
                            let vctx = if self.csr_vm_read.rdy() {
                                self.csr_vm_read.call(m.tid)
                            } else {
                                VM_CONTEXT_M_BARE
                            };
                            let cmd = if m.is_atomic { MMU_CMD_ATOM_W } else { MMU_CMD_ST };
                            self.translate_req.call(pure::build_translate_req(
                                tr.tag,
                                m.vaddr,
                                m.tid,
                                cmd,
                                m.size,
                                epoch[m.tid],
                                m.force_virt,
                                &vctx,
                            ));
                        }
                    }
                }
            } else if idx < LQ_SZ && lq_meta[idx].valid {
                let m = lq_meta[idx];
                if tr.epoch == epoch[m.tid] {
                    if self.lq_set_phys_addr.rdy() {
                        self.lq_set_phys_addr.call(LQSetPhysAddrReq {
                            idx,
                            paddr: tr.paddr,
                            fault: tr.fault,
                            is_frag1,
                            l1_hit: tr.l1_hit,
                        });
                    }
                } else if tr.epoch >= m.req_epoch && tr.epoch < epoch[m.tid] {
                    if self.translate_req.rdy() {
                        lq_meta[idx].req_epoch = epoch[m.tid];
                        let vctx = if self.csr_vm_read.rdy() {
                            self.csr_vm_read.call(m.tid)
                        } else {
                            VM_CONTEXT_M_BARE
                        };
                        let cmd = if m.is_atomic { MMU_CMD_ATOM_W } else { MMU_CMD_LD };
                        self.translate_req.call(pure::build_translate_req(
                            tr.tag,
                            m.vaddr,
                            m.tid,
                            cmd,
                            m.size,
                            epoch[m.tid],
                            m.force_virt,
                            &vctx,
                        ));
                    }
                }
            }
        }

        // 5. Commit loads / commit stores / non_spec_release pass-throughs.
        if let Some(cl) = self.pending_commit_loads.try_consume() {
            if cl.tid < NT {
                let lbase = cl.tid.wrapping_mul(self.lq_per_thread);
                let mut li = 0;
                while li < self.lq_per_thread {
                    let idx = lbase.wrapping_add(li);
                    if lq_meta[idx].valid && lq_meta[idx].alloc_no <= cl.up_to_alloc_no {
                        lq_meta[idx] = ENTRY_META_EMPTY;
                        if lq_count[cl.tid] > 0 {
                            lq_count[cl.tid] = lq_count[cl.tid].wrapping_sub(1);
                        }
                    }
                    li += 1;
                }
            }
            if self.lq_commit_loads.rdy() {
                self.lq_commit_loads.call(cl);
            }
        }

        if let Some(cs) = self.pending_commit_stores.try_consume() {
            if cs.tid < NT {
                let sbase = cs.tid.wrapping_mul(self.sq_per_thread);
                let mut si = 0;
                while si < self.sq_per_thread {
                    let idx = sbase.wrapping_add(si);
                    if sq_meta[idx].valid && sq_meta[idx].alloc_no <= cs.up_to_alloc_no {
                        sq_meta[idx] = ENTRY_META_EMPTY;
                        if sq_count[cs.tid] > 0 {
                            sq_count[cs.tid] = sq_count[cs.tid].wrapping_sub(1);
                        }
                    }
                    si += 1;
                }
            }
            if self.sq_commit_stores.rdy() {
                self.sq_commit_stores.call(cs);
            }
        }

        if let Some(ridx) = self.pending_non_spec_release.try_consume() {
            if self.sq_non_spec_release.rdy() {
                self.sq_non_spec_release.call(ridx);
            }
        }

        self.next_step.set(LSQParentStepDelta {
            lq_meta,
            sq_meta,
            lq_tail,
            lq_count,
            sq_tail,
            sq_count,
            sq_alloc_count: sq_alloc_cnt,
            epoch,
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        if let Some(d) = self.next_step.try_consume() {
            self.state_lq_meta = d.lq_meta;
            self.state_sq_meta = d.sq_meta;
            self.state_lq_tail = d.lq_tail;
            self.state_lq_count = d.lq_count;
            self.state_sq_tail = d.sq_tail;
            self.state_sq_count = d.sq_count;
            self.state_sq_alloc_count = d.sq_alloc_count;
            self.state_epoch = d.epoch;
        }
    }
}
