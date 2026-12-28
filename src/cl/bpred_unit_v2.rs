//! BPredUnitV2CL: Branch predictor unit orchestrator (v2 frontend, CL),
//! converted from `bpred_unit_v2_cl.py` (`BPredUnit_CL_v2_Block_Spec.md`,
//! ADR-0047 / ADR-0050 / ADR-0051).
//!
//! Architecture & invariants:
//! - Strict Ratchet §2 phase discipline: `#[callee]` methods (`predict_ft`,
//!   `update`, `squash`) only buffer into `#[pending(vis = bypass)]` slots;
//!   `#[once] up_process` performs all sub-predictor `#[caller]` calls
//!   (`cpred_*`, `ras_*`, `ipred_*`, `btb_update`) and emits `predict_resp` /
//!   `squash_resp`; `#[commit]` latches the staged `BPUStepDelta`.
//! - Owns per-thread ANB (Allocate-New-Branch) history buffer (`[ANBRow; HIST_DEPTH]`
//!   per-thread linked arena) tracking `(ckpt_idx, ras_ck, ind_ck, ft_wbase,
//!   ft_bitmap, sat_bitmap)` for each live basic-block row.
//! - `predict_ft` (§3.1): side-effect-free `hist_full` backpressure, ANB row +
//!   `cpred_chkpt_alloc`, `cpred_batch_lookup`, terminal selection, RAS/iPred
//!   target resolution, and conditional-only `cpred_update_hist`.
//! - `update` latches the newest retired row. The release walk frees
//!   strictly older heads when their checkpoint ports are ready.
//! - `resolve` checks residency and prediction confidence before training
//!   direction and offering a taken install.
//! - `squash` retains its anchor, truncates younger rows, and restores
//!   speculative history. Corrective squashes re-apply history only.

use crate::cl::params::{FT_SIZE_SLOTS, MAX_THREADS};
use crate::cl::types::{
    BPUPredictFTReq, BPUPredictFTResp, BPUSquashReq, BPUSquashResp, BPUUpdateReq, BTBFlushReq,
    BTBFixedWindowReq, BTBFixedWindowResp, BTBUpdateReqV2, BranchResolve, BranchTrainWork, BranchType, CPredBatchLookupReq, CPredBatchLookupResp, CPredChkptAllocReq,
    CPredSetGhrReq, CPredSquashToReqV2, CPredTrainReqV2, CPredUpdateHistReqV2, IPredCommitReq,
    IPredCorrectReq, IPredLookupReq, IPredLookupResp, IPredSpecUpdateReq, IPredSquashToReq,
    RASCommitReq, RASPopReq, RASPopResp, RASPushReq, RASPushResp, RASSquashToReq,
    BPU_PREDICT_FT_RESP_EMPTY, SQUASH_TYPE_CORRECTIVE,
};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Pending, PendingBatch};

pub mod transport;

#[derive(Clone, Copy)]
pub struct SlotSelection {
    pub terminal_idx: i8,
    pub taken_mask: u16,
    pub member_prefix: u16,
    pub sat_bitmap: u16,
    pub conditional_mask: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ANBRow {
    pub valid: bool,
    pub tid: usize,
    pub ckpt_idx: Option<usize>,
    pub ras_ck: Option<usize>,
    pub ind_ck: Option<usize>,
    pub ft_wbase: u64,
    pub ft_bitmap: u16,
    pub sat_bitmap: u16,
    pub next: Option<usize>,
}

pub const ANB_ROW_EMPTY: ANBRow = ANBRow {
    valid: false,
    tid: 0,
    ckpt_idx: None,
    ras_ck: None,
    ind_ck: None,
    ft_wbase: 0,
    ft_bitmap: 0,
    sat_bitmap: 0,
    next: None,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct BPUStepDelta<const HIST_DEPTH: usize, const NT: usize> {
    rows: [ANBRow; HIST_DEPTH],
    head: [Option<usize>; NT],
    tail: [Option<usize>; NT],
    count: [usize; NT],
    release_target: [Option<usize>; NT],
    released_rows: [[u64; 4]; NT],
    total_used: usize,
    cur_bb_idx: [Option<usize>; NT],
    anb_armed: [bool; NT],
    perf_predicts: u64,
    perf_squashes: u64,
    perf_updates: u64,
    counter_refusals: u64,
    install_refusals: u64,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{ANBRow, SlotSelection};
    use crate::cl::params::{FT_SIZE, FT_SIZE_SLOTS};
    use crate::cl::types::{
        BTBFixedWindowResp, BTBUpdateReqV2, BranchResolve, BranchTrainWork, BranchType,
        CPredBatchLookupReq, CPredBatchLookupResp,
    };

    /// ADR-0051: last-2-byte key from instruction start PC and `inst_size` (1=32-bit, 0=16-bit).
    pub fn last2byte_key(pc: u64, inst_size: u8) -> u64 {
        if inst_size == 0 {
            pc
        } else {
            pc.wrapping_add(2)
        }
    }

    pub fn is_indirect_class(bt: BranchType) -> bool {
        bt == BranchType::IndirectCond
            || bt == BranchType::IndirectUncond
            || bt == BranchType::CallIndirect
    }

    pub fn is_always_taken(bt: BranchType, is_uncond: bool, is_call: bool, is_return: bool) -> bool {
        is_uncond
            || is_call
            || is_return
            || bt == BranchType::DirectUncond
            || bt == BranchType::IndirectUncond
            || bt == BranchType::CallDirect
            || bt == BranchType::CallIndirect
            || bt == BranchType::Return
    }

    pub fn build_cpred_lookup(window_base: u64) -> CPredBatchLookupReq {
        let mut keys = [0u64; FT_SIZE_SLOTS];
        let mut slot = 0;
        while slot < FT_SIZE_SLOTS {
            keys[slot] = window_base.wrapping_add((slot as u64).wrapping_mul(2));
            slot += 1;
        }
        CPredBatchLookupReq {
            keys,
            count: FT_SIZE_SLOTS,
            window_keys: keys,
            window_count: FT_SIZE_SLOTS,
        }
    }

    /// Both levels select the first taken key in absolute slot order.
    pub fn select_slots(
        window: &BTBFixedWindowResp<FT_SIZE_SLOTS>,
        direction: CPredBatchLookupResp,
    ) -> SlotSelection {
        let mut forced_taken = 0u16;
        let mut slot = 0;
        while slot < FT_SIZE_SLOTS {
            let rec = window.records[slot];
            let always = is_always_taken(rec.br_type, rec.is_uncond, rec.is_call, rec.is_return);
            forced_taken |= (always as u16).wrapping_shl(slot as u32);
            slot += 1;
        }
        let taken = window.slots_valid & (forced_taken | direction.taken_mask);
        let terminal_idx = if taken == 0 { -1 } else { taken.trailing_zeros() as i8 };
        let all_slots = u16::MAX;
        let prefix = if taken == 0 {
            all_slots
        } else {
            all_slots.wrapping_shr(15u32.wrapping_sub(terminal_idx as u32))
        };
        let member_prefix = window.slots_valid & prefix;
        SlotSelection {
            terminal_idx,
            taken_mask: taken & prefix,
            member_prefix,
            sat_bitmap: member_prefix & direction.sat_mask,
            conditional_mask: member_prefix & !forced_taken,
        }
    }

    pub fn build_btb_update(
        tid: usize,
        pc: u64,
        target: u64,
        br_type: BranchType,
        inst_size: u8,
        is_call: bool,
        is_uncond: bool,
    ) -> BTBUpdateReqV2 {
        BTBUpdateReqV2 {
            valid: true,
            key: last2byte_key(pc, inst_size),
            target,
            tid,
            br_type,
            is_call,
            is_return: br_type == BranchType::Return,
            is_indirect: is_indirect_class(br_type),
            is_uncond,
        }
    }

    pub fn train_work(row: ANBRow, req: BranchResolve) -> BranchTrainWork {
        let key = last2byte_key(req.pc, req.inst_size);
        let delta = key.wrapping_sub(row.ft_wbase);
        let slot = delta.wrapping_shr(1) as u32;
        let resident = delta < FT_SIZE as u64 && row.ft_bitmap.wrapping_shr(slot) & 1 != 0;
        let saturated = resident && row.sat_bitmap.wrapping_shr(slot) & 1 != 0;
        let conditional = req.branch_type == BranchType::DirectCond
            || req.branch_type == BranchType::IndirectCond;
        BranchTrainWork {
            counter: conditional && (resident || req.taken) && (!saturated || req.mispredict),
            install: req.taken && req.branch_type != BranchType::NoBranch,
        }
    }

    /// Count conditional branches strictly before `branch_slot` in `ft_bitmap`.
    pub fn count_prior_bits(ft_bitmap: u16, branch_slot: u8) -> u32 {
        if branch_slot == 0 {
            return 0;
        }
        let mask = if branch_slot >= 16 {
            0xFFFFu16
        } else {
            (1u16.wrapping_shl(branch_slot as u32)).wrapping_sub(1)
        };
        (ft_bitmap & mask).count_ones()
    }
}

#[cl_component]
pub struct BPredUnitV2CL<
    const HIST_DEPTH: usize = 32,
    const NT: usize = MAX_THREADS,
    const GHR_WIDTH: u32 = 20,
> {
    // ANB history buffer arena + per-thread linked-list head/tail/count.
    #[state(default = [ANB_ROW_EMPTY; HIST_DEPTH])]
    pub state_rows: [ANBRow; HIST_DEPTH],
    #[state(default = [None; NT])]
    pub state_head: [Option<usize>; NT],
    #[state(default = [None; NT])]
    pub state_tail: [Option<usize>; NT],
    #[state(default = [0; NT])]
    pub state_count: [usize; NT],
    #[state(default = [None; NT])]
    state_release_target: [Option<usize>; NT],
    #[state(default = [[0; 4]; NT])]
    state_released_rows: [[u64; 4]; NT],
    #[state(default = 0)]
    pub state_total_used: usize,

    // Per-thread current BB row & ANB arm latch (starts armed so first FT allocates row 0).
    #[state(default = [None; NT])]
    pub state_cur_bb_idx: [Option<usize>; NT],
    #[state(default = [true; NT])]
    pub state_anb_armed: [bool; NT],

    // Perf counters.
    #[state(default = 0)]
    pub state_perf_predicts: u64,
    #[state(default = 0)]
    pub state_perf_squashes: u64,
    #[state(default = 0)]
    pub state_perf_updates: u64,
    #[state(default = 0)]
    pub state_perf_counter_refusals: u64,
    #[state(default = 0)]
    pub state_perf_install_refusals: u64,

    // Layer-1 pending inputs (buffered by #[callee], consumed by #[once] up_process).
    #[pending(vis = bypass)]
    pending_predict_req: Pending<BPUPredictFTReq>,
    #[pending(vis = bypass)]
    pending_update_req: PendingBatch<BPUUpdateReq, NT>,
    #[pending(vis = bypass)]
    pending_squash_req: Pending<BPUSquashReq>,
    #[pending(vis = bypass)]
    pending_flush_req: Pending<BTBFlushReq>,
    #[pending(vis = bypass)]
    pending_resolve: Vec<Pending<BranchResolve>>,
    #[pending(vis = bypass)]
    pending_release_pull: PendingBatch<usize, NT>,

    // Staged commit delta.
    #[pending]
    next_step: Pending<BPUStepDelta<HIST_DEPTH, NT>>,

    // Outbound Caller ports to BAC & sub-predictors.
    #[caller]
    pub predict_resp: Caller<BPUPredictFTResp, ()>,
    #[caller]
    pub squash_resp: Caller<BPUSquashResp, ()>,
    #[caller]
    pub btb_update: Caller<BTBUpdateReqV2, ()>,
    #[caller]
    pub btb_flush: Caller<BTBFlushReq, ()>,
    #[caller]
    pub cpred_batch_lookup: Caller<CPredBatchLookupReq, CPredBatchLookupResp>,
    #[caller]
    pub btb_window_req: Caller<BTBFixedWindowReq, BTBFixedWindowResp<FT_SIZE_SLOTS>>,
    #[caller]
    pub cpred_update_hist: Caller<CPredUpdateHistReqV2, ()>,
    #[caller]
    pub cpred_train: Caller<CPredTrainReqV2, ()>,
    #[caller]
    pub cpred_set_ghr: Caller<CPredSetGhrReq, ()>,
    #[caller]
    pub cpred_squash_to: Caller<CPredSquashToReqV2, ()>,
    #[caller]
    pub cpred_chkpt_alloc: Caller<CPredChkptAllocReq, usize>,
    #[caller]
    pub cpred_release_head: Caller<usize, ()>,
    #[caller]
    pub cpred_curr_ghr: Caller<usize, u64>,
    #[caller]
    pub cpred_chkpt_ghr: Caller<(usize, usize), Option<u64>>,
    #[caller]
    pub ras_push: Caller<RASPushReq, RASPushResp>,
    #[caller]
    pub ras_pop: Caller<RASPopReq, RASPopResp>,
    #[caller]
    pub ras_squash_to: Caller<RASSquashToReq, ()>,
    #[caller]
    pub ras_commit: Caller<RASCommitReq, ()>,
    #[caller]
    pub ipred_lookup: Caller<IPredLookupReq, IPredLookupResp>,
    #[caller]
    pub ipred_spec_update: Caller<IPredSpecUpdateReq, ()>,
    #[caller]
    pub ipred_correct: Caller<IPredCorrectReq, ()>,
    #[caller]
    pub ipred_squash_to: Caller<IPredSquashToReq, ()>,
    #[caller]
    pub ipred_commit: Caller<IPredCommitReq, ()>,

    pub ipred_enabled: bool,
    pub ghr_mask: u64,
}

impl<const HIST_DEPTH: usize, const NT: usize, const GHR_WIDTH: u32>
    BPredUnitV2CL<HIST_DEPTH, NT, GHR_WIDTH>
{
    pub fn construct(ipred_enabled: bool) -> Self {
        assert!(HIST_DEPTH >= 2 && HIST_DEPTH <= 256 && NT >= 1 && GHR_WIDTH >= 1 && GHR_WIDTH <= 64);
        let ghr_mask = if GHR_WIDTH >= 64 {
            !0u64
        } else {
            (1u64 << GHR_WIDTH) - 1
        };
        let mut predictor = Self::cl_new(ipred_enabled, ghr_mask);
        predictor.pending_resolve = (0..NT).map(|_| Pending::new()).collect();
        predictor
    }
}

#[cl_impl]
impl<const HIST_DEPTH: usize, const NT: usize, const GHR_WIDTH: u32>
    BPredUnitV2CL<HIST_DEPTH, NT, GHR_WIDTH>
{
    #[callee]
    pub fn cur_bb_idx(&self, tid: usize) -> Option<usize> {
        if tid < NT {
            self.state_cur_bb_idx[tid]
        } else {
            None
        }
    }

    #[callee]
    pub fn is_reachable(&self, tid: usize, bb_idx: usize) -> bool {
        tid < NT && bb_idx < HIST_DEPTH && self.state_rows[bb_idx].valid
            && self.state_rows[bb_idx].tid == tid
    }

    #[callee(rdy = !self.pending_predict_req.valid(), vis = bypass)]
    pub fn predict_ft(&mut self, req: BPUPredictFTReq) {
        self.pending_predict_req.set(req);
    }

    #[callee(vis = bypass)]
    pub fn update(&mut self, req: BPUUpdateReq) {
        self.pending_update_req.push(req);
    }

    #[callee(rdy = !self.pending_squash_req.valid(), vis = bypass)]
    pub fn squash(&mut self, req: BPUSquashReq) {
        self.pending_squash_req.set(req);
    }

    #[callee(rdy = !self.pending_flush_req.valid(), vis = bypass)]
    pub fn btb_flush_req(&mut self, req: BTBFlushReq) {
        self.pending_flush_req.set(req);
    }

    #[callee]
    pub fn train_filter(&self, req: BranchResolve) -> BranchTrainWork {
        if req.bb_idx < HIST_DEPTH && self.state_rows[req.bb_idx].valid
            && self.state_rows[req.bb_idx].tid == req.tid
        {
            pure::train_work(self.state_rows[req.bb_idx], req)
        } else {
            BranchTrainWork { counter: true, install: true }
        }
    }

    #[callee(family, vis = bypass)]
    pub fn resolve(&mut self, tid: usize, req: BranchResolve) {
        assert!(tid == req.tid, "Branch resolve must name its skid owner");
        self.pending_resolve[tid].set(req);
    }

    #[callee(vis = bypass)]
    pub fn released_rows(&mut self, tid: usize) -> [u64; 4] {
        self.pending_release_pull.push(tid);
        self.state_released_rows[tid]
    }

    #[once]
    pub fn up_process(&mut self) {
        let mut rows = self.state_rows;
        let mut head = self.state_head;
        let mut tail = self.state_tail;
        let mut count = self.state_count;
        let mut release_target = self.state_release_target;
        let mut released_rows = self.state_released_rows;
        for tid in self.pending_release_pull.drain() {
            released_rows[tid] = [0; 4];
        }
        let mut total_used = self.state_total_used;
        let mut cur_bb = self.state_cur_bb_idx;
        let mut anb_armed = self.state_anb_armed;
        let mut perf_pred = self.state_perf_predicts;
        let mut perf_sq = self.state_perf_squashes;
        let mut perf_upd = self.state_perf_updates;
        let mut counter_refusals = self.state_perf_counter_refusals;
        let mut install_refusals = self.state_perf_install_refusals;

        // 0. Optional BTB flush pass-through (serialize-after).
        if let Some(fl) = self.pending_flush_req.try_consume() {
            if fl.valid && self.btb_flush.rdy() {
                self.btb_flush.call(fl);
            }
        }

        // Only the execute resolve writes direction counters or BTB records.
        let mut resolve_tid = 0;
        while resolve_tid < NT {
            let slot = resolve_tid;
            resolve_tid += 1;
            let Some(req) = self.pending_resolve[slot].try_consume() else {
                continue;
            };
            assert!(
                req.bb_idx < HIST_DEPTH && rows[req.bb_idx].valid
                    && rows[req.bb_idx].tid == req.tid,
                "BPU resolve lost its row anchor"
            );
            let row = rows[req.bb_idx];
            let work = pure::train_work(row, req);
            if work.counter {
                let Some(checkpoint) = row.ckpt_idx else {
                    panic!("BPU counter training has no checkpoint");
                };
                let train = CPredTrainReqV2 {
                    key: pure::last2byte_key(req.pc, req.inst_size),
                    taken: req.taken,
                    ckpt_idx: checkpoint,
                };
                if self.cpred_train.try_call(train).is_none() {
                    counter_refusals = counter_refusals.wrapping_add(1);
                }
            }
            if work.install {
                let call = req.branch_type == BranchType::CallDirect
                    || req.branch_type == BranchType::CallIndirect;
                let install = pure::build_btb_update(
                    req.tid, req.pc, req.target, req.branch_type, req.inst_size, call, req.is_uncond,
                );
                if self.btb_update.try_call(install).is_none() {
                    install_refusals = install_refusals.wrapping_add(1);
                }
            }
        }

        // Commit latches the newest retired row. The walk frees one head
        // per cycle, bounded by the indirect predictor's release port.
        for req in self.pending_update_req.drain() {
            if req.valid {
                let Some(target) = req.bb_idx else {
                    panic!("BPU commit update has no row");
                };
                assert!(
                    req.tid < NT && target < HIST_DEPTH && rows[target].valid
                        && rows[target].tid == req.tid,
                    "BPU commit names an unreachable row"
                );
                release_target[req.tid] = Some(target);
                perf_upd = perf_upd.wrapping_add(1);
            }
        }
        let mut tid = 0;
        while tid < NT {
            if let (Some(oldest), Some(target)) = (head[tid], release_target[tid]) {
                if oldest != target {
                    let row = rows[oldest];
                    let ready = (row.ckpt_idx.is_none() || self.cpred_release_head.rdy())
                        && (row.ras_ck.is_none() || self.ras_commit.rdy())
                        && (row.ind_ck.is_none() || self.ipred_commit.rdy());
                    if ready {
                        if row.ckpt_idx.is_some() {
                            self.cpred_release_head.call(tid);
                        }
                        if let Some(rck) = row.ras_ck {
                            self.ras_commit.call(RASCommitReq {
                                valid: true,
                                tid,
                                mispredict: false,
                                br_type: BranchType::NoBranch,
                                bb_idx: rck,
                            });
                        }
                        if let Some(ick) = row.ind_ck {
                            self.ipred_commit.call(IPredCommitReq {
                                valid: true,
                                tid,
                                bb_idx: ick,
                            });
                        }
                        head[tid] = row.next;
                        rows[oldest] = ANB_ROW_EMPTY;
                        released_rows[tid][oldest / 64] |= 1u64.wrapping_shl((oldest % 64) as u32);
                        count[tid] = count[tid].wrapping_sub(1);
                        total_used = total_used.wrapping_sub(1);
                        break;
                    }
                }
            }
            tid += 1;
        }

        // 2. Bulk / Corrective squash (§3.4).
        if let Some(req) = self.pending_squash_req.try_consume() {
            let mut resp = BPUSquashResp {
                valid: false,
                bb_idx: None,
            };
            if req.valid && req.tid < NT && req.bb_idx < HIST_DEPTH && rows[req.bb_idx].valid {
                let tid = req.tid;
                let anchor = req.bb_idx;
                let r = rows[anchor];

                if let Some(ck) = r.ckpt_idx {
                    if self.cpred_squash_to.rdy() {
                        self.cpred_squash_to.call(CPredSquashToReqV2 { ckpt_idx: ck });
                    }
                }
                if self.ras_squash_to.rdy() {
                    self.ras_squash_to.call(RASSquashToReq {
                        valid: true,
                        tid,
                        bb_idx: r.ras_ck,
                    });
                }
                if self.ipred_squash_to.rdy() {
                    self.ipred_squash_to.call(IPredSquashToReq {
                        valid: true,
                        tid,
                        bb_idx: r.ind_ck,
                    });
                }

                let mut new_ras_ck = r.ras_ck;
                let mut new_ind_ck = r.ind_ck;

                if req.squash_type == SQUASH_TYPE_CORRECTIVE {
                    let key = pure::last2byte_key(req.pc, req.inst_size);
                    let is_call = req.br_type == BranchType::CallDirect || req.br_type == BranchType::CallIndirect;
                    let is_cond = !pure::is_always_taken(
                        req.br_type,
                        req.is_uncond,
                        is_call,
                        req.br_type == BranchType::Return,
                    );
                    if let Some(ck) = r.ckpt_idx {
                        let base_ghr = if self.cpred_chkpt_ghr.rdy() {
                            match self.cpred_chkpt_ghr.call((tid, ck)) {
                                Some(g) => g,
                                None => 0,
                            }
                        } else {
                            0
                        };
                        let slot = if key >= r.ft_wbase {
                            (key.wrapping_sub(r.ft_wbase).wrapping_shr(1) & 0xF) as u8
                        } else {
                            0
                        };
                        let k_cnt = pure::count_prior_bits(r.ft_bitmap, slot);
                        let mut g_prime = base_ghr.wrapping_shl(k_cnt);
                        if is_cond {
                            g_prime = g_prime.wrapping_shl(1) | (if req.taken { 1 } else { 0 });
                        }
                        g_prime &= self.ghr_mask;
                        if self.cpred_set_ghr.rdy() {
                            self.cpred_set_ghr.call(CPredSetGhrReq { g: g_prime });
                        }
                    }

                    if req.taken && is_call && self.ras_push.rdy() {
                        let pr = self.ras_push.call(RASPushReq {
                            valid: true,
                            tid,
                            return_addr: key.wrapping_add(2),
                        });
                        new_ras_ck = Some(pr.bb_idx);
                    } else if req.taken && req.br_type == BranchType::Return && self.ras_pop.rdy() {
                        let pr = self.ras_pop.call(RASPopReq { valid: true, tid });
                        new_ras_ck = Some(pr.bb_idx);
                    }
                    if req.taken && pure::is_indirect_class(req.br_type) && self.ipred_enabled {
                        if let Some(ick) = r.ind_ck {
                            if self.ipred_correct.rdy() {
                                self.ipred_correct.call(IPredCorrectReq {
                                    valid: true,
                                    pc: key,
                                    tid,
                                    taken: true,
                                    target: req.target,
                                    br_type: req.br_type,
                                    bb_idx: ick,
                                });
                            }
                            new_ind_ck = Some(ick);
                        }
                    }
                }

                // Truncate rows strictly younger than anchor.
                let mut cur = rows[anchor].next;
                rows[anchor].next = None;
                rows[anchor].ras_ck = new_ras_ck;
                rows[anchor].ind_ck = new_ind_ck;
                let mut steps = 0;
                while steps < HIST_DEPTH {
                    let Some(i) = cur else {
                        break;
                    };
                    let nxt = rows[i].next;
                    rows[i] = ANB_ROW_EMPTY;
                    released_rows[tid][i / 64] |= 1u64.wrapping_shl((i % 64) as u32);
                    if release_target[tid] == Some(i) {
                        release_target[tid] = Some(anchor);
                    }
                    if count[tid] > 0 {
                        count[tid] = count[tid].wrapping_sub(1);
                    }
                    if total_used > 0 {
                        total_used = total_used.wrapping_sub(1);
                    }
                    cur = nxt;
                    steps += 1;
                }
                tail[tid] = Some(anchor);
                cur_bb[tid] = Some(anchor);
                anb_armed[tid] = true;
                perf_sq = perf_sq.wrapping_add(1);

                resp.valid = true;
                resp.bb_idx = Some(anchor);
            }
            if self.squash_resp.rdy() {
                self.squash_resp.call(resp);
            }
        }

        // 3. Combined-FT prediction (§3.1).
        if let Some(req) = self.pending_predict_req.try_consume() {
            let mut resp = BPU_PREDICT_FT_RESP_EMPTY;
            resp.tid = req.tid;
            if req.valid && req.tid < NT {
                let tid = req.tid;
                let need_alloc = anb_armed[tid] || cur_bb[tid].is_none();
                let mut alloc_ok = true;
                let row_idx = if need_alloc {
                    if total_used >= HIST_DEPTH {
                        alloc_ok = false;
                        0
                    } else {
                        let mut found = None;
                        let mut i = 0;
                        while i < HIST_DEPTH {
                            if !rows[i].valid {
                                found = Some(i);
                                break;
                            }
                            i += 1;
                        }
                        match found {
                            Some(idx) => idx,
                            None => {
                                alloc_ok = false;
                                0
                            }
                        }
                    }
                } else {
                    match cur_bb[tid] {
                        Some(idx) => idx,
                        None => {
                            alloc_ok = false;
                            0
                        }
                    }
                };

                if !alloc_ok {
                    resp.hist_full = true;
                } else {
                    let mut row = if need_alloc {
                        let cur_ghr = if self.cpred_curr_ghr.rdy() {
                            self.cpred_curr_ghr.call(tid)
                        } else {
                            0
                        };
                        let ckpt_idx = if self.cpred_chkpt_alloc.rdy() {
                            Some(
                                self.cpred_chkpt_alloc
                                    .call(CPredChkptAllocReq { ghr: cur_ghr }),
                            )
                        } else {
                            None
                        };
                        ANBRow {
                            valid: true,
                            tid,
                            ckpt_idx,
                            ras_ck: None,
                            ind_ck: None,
                            ft_wbase: req.window_base,
                            ft_bitmap: 0,
                            sat_bitmap: 0,
                            next: None,
                        }
                    } else {
                        let mut r = rows[row_idx];
                        r.ft_wbase = req.window_base;
                        r
                    };

                    // Both read addresses are available from the request. The
                    // counter read covers every slot before BTB membership is applied.
                    let lookup_resp = self.cpred_batch_lookup.call(pure::build_cpred_lookup(req.window_base));
                    let window = self.btb_window_req.call(BTBFixedWindowReq {
                        start_pc: req.start_pc,
                        suppress_start: req.suppress_start,
                    });
                    let selection = pure::select_slots(&window, lookup_resp);
                    let terminal_idx = selection.terminal_idx;
                    let mut pred_target = 0;
                    let mut pred_target_valid = false;

                    let mut conditional = selection.conditional_mask;
                    while conditional != 0 {
                        let slot = conditional.trailing_zeros();
                        if self.cpred_update_hist.rdy() {
                            self.cpred_update_hist.call(CPredUpdateHistReqV2 {
                                taken_bit: selection.taken_mask.wrapping_shr(slot) & 1 != 0,
                            });
                        }
                        conditional &= conditional.wrapping_sub(1);
                    }
                    if terminal_idx >= 0 {
                        let slot = terminal_idx as usize;
                        let rec = window.records[slot];
                        let key = req.window_base.wrapping_add((slot as u64).wrapping_mul(2));
                        pred_target_valid = crate::cl::btb_bank_v2::pure::wants_slot(
                            rec.br_type, rec.is_call, rec.is_return, rec.is_indirect,
                        );
                        pred_target = rec.target;
                        if rec.is_return && self.ras_pop.rdy() {
                            let pr = self.ras_pop.call(RASPopReq { valid: true, tid });
                            row.ras_ck = Some(pr.bb_idx);
                            if !pr.empty {
                                pred_target = pr.target;
                                pred_target_valid = true;
                            }
                        } else if pure::is_indirect_class(rec.br_type)
                            && self.ipred_enabled
                            && self.ipred_lookup.rdy()
                        {
                            let ir = self.ipred_lookup.call(IPredLookupReq {
                                valid: true,
                                pc: key,
                                tid,
                            });
                            row.ind_ck = Some(ir.bb_idx);
                            if ir.hit {
                                pred_target = ir.target;
                                pred_target_valid = true;
                            }
                            if pred_target_valid && self.ipred_spec_update.rdy() {
                                self.ipred_spec_update.call(IPredSpecUpdateReq {
                                    valid: true,
                                    pc: key,
                                    tid,
                                    taken: true,
                                    target: pred_target,
                                    br_type: rec.br_type,
                                    bb_idx: ir.bb_idx,
                                });
                            }
                        }

                        if rec.is_call && self.ras_push.rdy() {
                            let push_r = self.ras_push.call(RASPushReq {
                                valid: true,
                                tid,
                                return_addr: key.wrapping_add(2),
                            });
                            row.ras_ck = Some(push_r.bb_idx);
                        }
                    }

                    row.ft_bitmap = selection.member_prefix;
                    row.sat_bitmap = selection.sat_bitmap;

                    if need_alloc {
                        rows[row_idx] = row;
                        if let Some(old_tail) = tail[tid] {
                            rows[old_tail].next = Some(row_idx);
                        } else {
                            head[tid] = Some(row_idx);
                        }
                        tail[tid] = Some(row_idx);
                        count[tid] = count[tid].wrapping_add(1);
                        total_used = total_used.wrapping_add(1);
                    } else {
                        let old_next = rows[row_idx].next;
                        row.next = old_next;
                        rows[row_idx] = row;
                    }
                    cur_bb[tid] = Some(row_idx);
                    anb_armed[tid] = window.slots_valid != 0;
                    perf_pred = perf_pred.wrapping_add(1);

                    resp.valid = true;
                    resp.hist_full = false;
                    resp.bb_idx = row_idx;
                    resp.taken_mask = selection.taken_mask;
                    resp.slots_valid = window.slots_valid;
                    resp.terminal_idx = terminal_idx;
                    resp.pred_target = pred_target;
                    resp.pred_target_valid = pred_target_valid;
                }
            }
            if self.predict_resp.rdy() {
                self.predict_resp.call(resp);
            }
        }

        self.next_step.set(BPUStepDelta {
            rows,
            head,
            tail,
            count,
            release_target,
            released_rows,
            total_used,
            cur_bb_idx: cur_bb,
            anb_armed,
            perf_predicts: perf_pred,
            perf_squashes: perf_sq,
            perf_updates: perf_upd,
            counter_refusals,
            install_refusals,
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        if let Some(d) = self.next_step.try_consume() {
            self.state_rows = d.rows;
            self.state_head = d.head;
            self.state_tail = d.tail;
            self.state_count = d.count;
            self.state_release_target = d.release_target;
            self.state_released_rows = d.released_rows;
            self.state_total_used = d.total_used;
            self.state_cur_bb_idx = d.cur_bb_idx;
            self.state_anb_armed = d.anb_armed;
            self.state_perf_predicts = d.perf_predicts;
            self.state_perf_squashes = d.perf_squashes;
            self.state_perf_updates = d.perf_updates;
            self.state_perf_counter_refusals = d.counter_refusals;
            self.state_perf_install_refusals = d.install_refusals;
        }
    }
}
