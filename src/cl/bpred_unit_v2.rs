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
//! - `update` (§3.3): commit-time batch release walking `head[tid]` up to
//!   `bb_idx` (`None` = skip, I6), forwarding `cpred_release_head`,
//!   `ras_commit`, `ipred_commit`.
//! - `squash` (§3.4): bulk/corrective younger-row truncation +
//!   `cpred_squash_to`/`ras_squash_to`/`ipred_squash_to`, corrective
//!   `cpred_train`, `k_cnt` GHR recompute (`cpred_set_ghr`), BTB install
//!   (`last2byte_key`), and RAS/iPred re-apply.

use crate::cl::params::{FT_SIZE_SLOTS, MAX_THREADS};
use crate::cl::types::{
    BPUPredictFTReq, BPUPredictFTResp, BPUSquashReq, BPUSquashResp, BPUUpdateReq, BTBFlushReq,
    BTBUpdateReqV2, BranchType, CPredBatchLookupReq, CPredBatchLookupResp, CPredChkptAllocReq,
    CPredSetGhrReq, CPredSquashToReqV2, CPredTrainReqV2, CPredUpdateHistReqV2, IPredCommitReq,
    IPredCorrectReq, IPredLookupReq, IPredLookupResp, IPredSpecUpdateReq, IPredSquashToReq,
    RASCommitReq, RASPopReq, RASPopResp, RASPushReq, RASPushResp, RASSquashToReq,
    BPU_PREDICT_FT_RESP_EMPTY, SQUASH_TYPE_CORRECTIVE,
};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Pending};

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
    total_used: usize,
    cur_bb_idx: [Option<usize>; NT],
    anb_armed: [bool; NT],
    perf_predicts: u64,
    perf_squashes: u64,
    perf_updates: u64,
}

#[ratchet::cl_pure]
pub mod pure {
    use crate::cl::params::FT_SIZE_SLOTS;
    use crate::cl::types::{BPUPredictFTReq, BTBUpdateReqV2, BranchType, CPredBatchLookupReq};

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

    pub fn build_cpred_lookup(req: &BPUPredictFTReq) -> CPredBatchLookupReq {
        let mut keys = [0u64; FT_SIZE_SLOTS];
        let cnt = if req.count < FT_SIZE_SLOTS {
            req.count
        } else {
            FT_SIZE_SLOTS
        };
        let mut i = 0;
        while i < cnt {
            let off = req.records[i].offset as u64;
            keys[i] = req.window_base.wrapping_add(off.wrapping_mul(2));
            i += 1;
        }
        CPredBatchLookupReq {
            keys,
            count: cnt,
            window_keys: keys,
            window_count: cnt,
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
    const GHR_WIDTH: usize = 20,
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

    // Layer-1 pending inputs (buffered by #[callee], consumed by #[once] up_process).
    #[pending(vis = bypass)]
    pending_predict_req: Pending<BPUPredictFTReq>,
    #[pending(vis = bypass)]
    pending_update_req: Pending<BPUUpdateReq>,
    #[pending(vis = bypass)]
    pending_squash_req: Pending<BPUSquashReq>,
    #[pending(vis = bypass)]
    pending_flush_req: Pending<BTBFlushReq>,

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

impl<const HIST_DEPTH: usize, const NT: usize, const GHR_WIDTH: usize>
    BPredUnitV2CL<HIST_DEPTH, NT, GHR_WIDTH>
{
    pub fn construct(ipred_enabled: bool) -> Self {
        assert!(HIST_DEPTH >= 2 && NT >= 1 && GHR_WIDTH >= 1 && GHR_WIDTH <= 64);
        let ghr_mask = if GHR_WIDTH >= 64 {
            !0u64
        } else {
            (1u64 << GHR_WIDTH) - 1
        };
        Self::cl_new(ipred_enabled, ghr_mask)
    }
}

#[cl_impl]
impl<const HIST_DEPTH: usize, const NT: usize, const GHR_WIDTH: usize>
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
        if tid >= NT || bb_idx >= HIST_DEPTH || !self.state_rows[bb_idx].valid {
            return false;
        }
        let mut cur = self.state_head[tid];
        let mut steps = 0;
        while steps < HIST_DEPTH {
            let Some(i) = cur else {
                break;
            };
            if i == bb_idx {
                return true;
            }
            cur = self.state_rows[i].next;
            steps += 1;
        }
        false
    }

    #[callee(rdy = !self.pending_predict_req.valid(), vis = bypass)]
    pub fn predict_ft(&mut self, req: BPUPredictFTReq) {
        self.pending_predict_req.set(req);
    }

    #[callee(rdy = !self.pending_update_req.valid(), vis = bypass)]
    pub fn update(&mut self, req: BPUUpdateReq) {
        self.pending_update_req.set(req);
    }

    #[callee(rdy = !self.pending_squash_req.valid(), vis = bypass)]
    pub fn squash(&mut self, req: BPUSquashReq) {
        self.pending_squash_req.set(req);
    }

    #[callee(rdy = !self.pending_flush_req.valid(), vis = bypass)]
    pub fn btb_flush_req(&mut self, req: BTBFlushReq) {
        self.pending_flush_req.set(req);
    }

    /// Unified BPU tick: flush -> commit release (§3.3) -> squash (§3.4) -> predict_ft (§3.1).
    #[once]
    pub fn up_process(&mut self) {
        let mut rows = self.state_rows;
        let mut head = self.state_head;
        let mut tail = self.state_tail;
        let mut count = self.state_count;
        let mut total_used = self.state_total_used;
        let mut cur_bb = self.state_cur_bb_idx;
        let mut anb_armed = self.state_anb_armed;
        let mut perf_pred = self.state_perf_predicts;
        let mut perf_sq = self.state_perf_squashes;
        let mut perf_upd = self.state_perf_updates;

        // 0. Optional BTB flush pass-through (serialize-after).
        if let Some(fl) = self.pending_flush_req.try_consume() {
            if fl.valid && self.btb_flush.rdy() {
                self.btb_flush.call(fl);
            }
        }

        // 1. Commit-time batch release (§3.3).
        if let Some(req) = self.pending_update_req.try_consume() {
            if req.valid && req.tid < NT {
                if let Some(target_bb) = req.bb_idx {
                    let tid = req.tid;
                    let mut cur = head[tid];
                    let mut steps = 0;
                    while steps < HIST_DEPTH {
                        let Some(i) = cur else {
                            break;
                        };
                        let r = rows[i];
                        if r.ckpt_idx.is_some() && self.cpred_release_head.rdy() {
                            self.cpred_release_head.call(tid);
                        }
                        if let Some(rck) = r.ras_ck {
                            if self.ras_commit.rdy() {
                                self.ras_commit.call(RASCommitReq {
                                    valid: true,
                                    tid,
                                    mispredict: false,
                                    br_type: BranchType::NoBranch,
                                    bb_idx: rck,
                                });
                            }
                        }
                        if let Some(ick) = r.ind_ck {
                            if self.ipred_commit.rdy() {
                                self.ipred_commit.call(IPredCommitReq {
                                    valid: true,
                                    tid,
                                    bb_idx: ick,
                                });
                            }
                        }
                        let nxt = r.next;
                        rows[i] = ANB_ROW_EMPTY;
                        if count[tid] > 0 {
                            count[tid] = count[tid].wrapping_sub(1);
                        }
                        if total_used > 0 {
                            total_used = total_used.wrapping_sub(1);
                        }
                        cur = nxt;
                        steps += 1;
                        if i == target_bb {
                            break;
                        }
                    }
                    head[tid] = cur;
                    if cur.is_none() {
                        tail[tid] = None;
                        cur_bb[tid] = None;
                        anb_armed[tid] = true;
                    }
                    perf_upd = perf_upd.wrapping_add(1);
                }
            }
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
                    let is_cond = !pure::is_always_taken(
                        req.br_type,
                        req.is_uncond,
                        req.is_call,
                        req.br_type == BranchType::Return,
                    );
                    if let Some(ck) = r.ckpt_idx {
                        if is_cond && self.cpred_train.rdy() {
                            self.cpred_train.call(CPredTrainReqV2 {
                                key,
                                taken: req.taken,
                                ckpt_idx: ck,
                            });
                        }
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

                    if req.taken && self.btb_update.rdy() {
                        self.btb_update.call(pure::build_btb_update(
                            tid,
                            req.pc,
                            req.target,
                            req.br_type,
                            req.inst_size,
                            req.is_call,
                            req.is_uncond,
                        ));
                    }
                    if req.taken && req.is_call && self.ras_push.rdy() {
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

                    let cnt = if req.count < FT_SIZE_SLOTS {
                        req.count
                    } else {
                        FT_SIZE_SLOTS
                    };
                    let lookup_resp = if cnt > 0 && self.cpred_batch_lookup.rdy() {
                        self.cpred_batch_lookup.call(pure::build_cpred_lookup(&req))
                    } else {
                        CPredBatchLookupResp {
                            taken_mask: 0,
                            sat_mask: 0,
                        }
                    };

                    let mut taken_mask: u16 = 0;
                    let mut terminal_idx: i8 = -1;
                    let mut pred_target: u64 = 0;
                    let mut ft_bitmap: u16 = 0;
                    let mut sat_bitmap: u16 = 0;

                    let mut i = 0;
                    while i < cnt {
                        let rec = req.records[i];
                        let key = req.window_base.wrapping_add((rec.offset as u64).wrapping_mul(2));
                        let always = pure::is_always_taken(
                            rec.br_type,
                            rec.is_uncond,
                            rec.is_call,
                            rec.is_return,
                        );
                        let dir_bit = ((lookup_resp.taken_mask.wrapping_shr(i as u32)) & 1) != 0;
                        let sat_bit = ((lookup_resp.sat_mask.wrapping_shr(i as u32)) & 1) != 0;
                        let taken = always || dir_bit;

                        if rec.offset < 16 {
                            ft_bitmap |= 1u16.wrapping_shl(rec.offset as u32);
                            if sat_bit {
                                sat_bitmap |= 1u16.wrapping_shl(rec.offset as u32);
                            }
                        }
                        if taken {
                            taken_mask |= 1u16.wrapping_shl(i as u32);
                        }

                        if !always && self.cpred_update_hist.rdy() {
                            self.cpred_update_hist
                                .call(CPredUpdateHistReqV2 { taken_bit: taken });
                        }

                        if taken {
                            terminal_idx = i as i8;
                            if rec.is_return && self.ras_pop.rdy() {
                                let pr = self.ras_pop.call(RASPopReq { valid: true, tid });
                                row.ras_ck = Some(pr.bb_idx);
                                pred_target = if !pr.empty { pr.target } else { rec.target };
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
                                pred_target = if ir.hit { ir.target } else { rec.target };
                                if self.ipred_spec_update.rdy() {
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
                            } else {
                                pred_target = rec.target;
                            }

                            if rec.is_call && self.ras_push.rdy() {
                                let push_r = self.ras_push.call(RASPushReq {
                                    valid: true,
                                    tid,
                                    return_addr: key.wrapping_add(2),
                                });
                                row.ras_ck = Some(push_r.bb_idx);
                            }
                            break;
                        }
                        i += 1;
                    }

                    row.ft_bitmap = ft_bitmap;
                    row.sat_bitmap = sat_bitmap;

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
                    anb_armed[tid] = cnt > 0;
                    perf_pred = perf_pred.wrapping_add(1);

                    resp.valid = true;
                    resp.hist_full = false;
                    resp.bb_idx = row_idx;
                    resp.taken_mask = taken_mask;
                    resp.terminal_idx = terminal_idx;
                    resp.pred_target = pred_target;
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
            total_used,
            cur_bb_idx: cur_bb,
            anb_armed,
            perf_predicts: perf_pred,
            perf_squashes: perf_sq,
            perf_updates: perf_upd,
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        if let Some(d) = self.next_step.try_consume() {
            self.state_rows = d.rows;
            self.state_head = d.head;
            self.state_tail = d.tail;
            self.state_count = d.count;
            self.state_total_used = d.total_used;
            self.state_cur_bb_idx = d.cur_bb_idx;
            self.state_anb_armed = d.anb_armed;
            self.state_perf_predicts = d.perf_predicts;
            self.state_perf_squashes = d.perf_squashes;
            self.state_perf_updates = d.perf_updates;
        }
    }
}
