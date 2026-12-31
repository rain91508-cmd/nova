//! BPredUnitV2CL: Branch predictor unit orchestrator (v2 frontend, CL),
//! converted from `bpred_unit_v2_cl.py` (`BPredUnit_CL_v2_Block_Spec.md`,
//! ADR-0047 / ADR-0050 / ADR-0051).
//!
//! Architecture & invariants:
//! - Strict Ratchet §2 phase discipline: `#[callee]` methods (`predict_ft`,
//!   `predict_ft_accept`, `update`, `squash`, `void_inflight`, `notify_ftq_full`)
//!   only buffer into `#[pending(vis = bypass)]` slots; `#[once] up_process`
//!   performs all sub-predictor `#[caller]` calls and emits responses;
//!   `#[commit]` latches the staged `BPUStepDelta`.
//! - Supports both the default one-cycle configuration (`l2_enable = false`) and
//!   the multi-cycle L2 transport configuration (`l2_enable = true`, §6.6),
//!   coupling `WindowTransport` to Stage 1 lookahead, in-order finalize row/checkpoint
//!   allocation, front history advance, L2 vetting, and mandatory L1 BTB + CPred repairs.

use crate::cl::bpred_unit_v2::transport::{
    DueWindow, Provisional, ProvisionalPair, StageOneWindow, TerminalTriple,
};
use crate::cl::btb_v2::{PairedBtbLearnReq, PairedBtbLookupReq, PairedBtbLookupResp};
use crate::cl::pair_predict::{
    PairDescriptor, PairPredictDecision, PairPredictQuery, PairTrainFeedback,
};
use crate::cl::params::{FT_SIZE, FT_SIZE_SLOTS, MAX_THREADS, PAIR_ENABLE_DEFAULT};
use crate::cl::ras::{
    RasForwardResp, RasPendingCancelReq, RasPendingEffect, RasPendingFinalizeReq, RasPendingKind,
};
use crate::cl::tage_v2::{
    TageFinalizePathReq, TageSquashPathReq, TageTrainReq, TageTrainResult, TageWindowReq,
    TAGE_NUM_TABLES,
};
use crate::cl::types::{
    BPUPredictFTReq, BPUPredictFTResp, BPUSquashReq, BPUSquashResp, BPUUpdateReq, BTBFlushReq,
    BTBFixedWindowReq, BTBFixedWindowResp, BTBUpdateReqV2, BTBWindowReq, BTBWindowResp,
    BranchResolve, BranchTrainWork, BranchType, CPredBatchLookupReq, CPredBatchLookupResp,
    CPredChkptAllocReq, CPredFillReqV2, CPredSetGhrReq, CPredSquashToReqV2, CPredTrainReqV2,
    CPredUpdateHistReqV2, CPredWindowReq, CPredWindowResp, FtToken, FT_TOKEN_EMPTY, IPredCommitReq, IPredCorrectReq,
    IPredLookupReq, IPredLookupResp, IPredSpecUpdateReq, IPredSquashToReq, RASCommitReq,
    RASPopReq, RASPopResp, RASPushReq, RASPushResp, RASSquashToReq, TageCheckpoint,
    TageWindowResult, BPU_PREDICT_FT_RESP_EMPTY, PRED_SIDE_BASE, SQUASH_TYPE_CORRECTIVE,
    TAGE_WINDOW_RESULT_EMPTY,
};
use ratchet::{
    cl_component, cl_impl, probe, Bits, Caller, ClTrace, Pending, PendingBatch, ProbeState,
};

pub mod transport;

/// Primitive const-generic predictor engine codes (for `FrontendV2` / `O3Core`).
pub const CPRED_GSHARE: u8 = 0;
pub const CPRED_BIMODAL: u8 = 1;
pub const CPRED_TAGE: u8 = 2;

/// Conditional predictor engine selection (BPredUnitv2 §2 / queue B9).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub enum CPredEngine {
    Gshare,
    Bimodal,
    Tage,
}

impl CPredEngine {
    pub const fn from_u8(code: u8) -> Self {
        match code {
            CPRED_GSHARE => Self::Gshare,
            CPRED_BIMODAL => Self::Bimodal,
            CPRED_TAGE => Self::Tage,
            _ => panic!("invalid CPredEngine const code"),
        }
    }
}

/// High-level runtime BPU mode selector for `nova_run` and cosim harnesses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BpuMode {
    OneCycleGshare,
    OneCycleBimodal,
    L2Gshare,
    L2Bimodal,
    L2Tage,
    L2TageSc,
    L2TageDual,
    L2TageScDual,
    L2TagePaired,
    L2TageScPaired,
    L2TageScPaired4,
    #[default]
    L2TageScTrace,
    L2TageScTrace4,
}

impl BpuMode {
    /// True for the decoded-trace modes (T8/T4). Trace needs a
    /// live ICache authority for check-only and mask-set
    /// (ICache spec section 4.8b); the bare-metal stub has none.
    pub fn trace_enable(self) -> bool {
        matches!(self, Self::L2TageScTrace | Self::L2TageScTrace4)
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "1c-gshare" | "1c" | "gshare" => Ok(Self::OneCycleGshare),
            "1c-bimodal" | "bimodal" => Ok(Self::OneCycleBimodal),
            "l2-gshare" | "l2" => Ok(Self::L2Gshare),
            "l2-bimodal" => Ok(Self::L2Bimodal),
            "l2-tage" | "tage" | "e4" => Ok(Self::L2Tage),
            "l2-tage-sc" | "tage-sc" | "e5" => Ok(Self::L2TageSc),
            "l2-tage-dual" | "d" => Ok(Self::L2TageDual),
            "l2-tage-sc-dual" | "e5-dual" => Ok(Self::L2TageScDual),
            "l2-tage-paired" | "paired" | "s" => Ok(Self::L2TagePaired),
            "l2-tage-sc-paired" | "paired-sc" | "s5" | "w8" => Ok(Self::L2TageScPaired),
            "l2-tage-sc-paired-4" | "w4" => Ok(Self::L2TageScPaired4),
            "l2-tage-sc-trace" | "t8" | "trace" => Ok(Self::L2TageScTrace),
            "l2-tage-sc-trace-4" | "t4" => Ok(Self::L2TageScTrace4),
            other => Err(format!(
                "unknown --bpu-mode '{other}' (expected 1c-gshare, 1c-bimodal, l2-gshare, l2-bimodal, l2-tage, l2-tage-sc, l2-tage-dual, l2-tage-sc-dual, l2-tage-paired, l2-tage-sc-paired, or l2-tage-sc-trace)"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::OneCycleGshare => "1c-gshare",
            Self::OneCycleBimodal => "1c-bimodal",
            Self::L2Gshare => "l2-gshare",
            Self::L2Bimodal => "l2-bimodal",
            Self::L2Tage => "l2-tage",
            Self::L2TageSc => "l2-tage-sc",
            Self::L2TageDual => "l2-tage-dual",
            Self::L2TageScDual => "l2-tage-sc-dual",
            Self::L2TagePaired => "l2-tage-paired",
            Self::L2TageScPaired => "l2-tage-sc-paired",
            Self::L2TageScPaired4 => "l2-tage-sc-paired-4",
            Self::L2TageScTrace => "l2-tage-sc-trace",
            Self::L2TageScTrace4 => "l2-tage-sc-trace-4",
        }
    }
}

/// Shared BPredUnitV2 configuration (BPredUnitv2 §2 / queue B9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BPredConfig {
    pub ipred_enabled: bool,
    pub cfg_update_btb_at_resolve: bool,
    pub l2_enable: bool,
    pub predict_latency: usize,
    pub cpred_type: CPredEngine,
    pub cpred_l2_type: CPredEngine,
    pub train_buf_depth: usize,
}

impl Default for BPredConfig {
    fn default() -> Self {
        Self {
            ipred_enabled: false,
            cfg_update_btb_at_resolve: true,
            l2_enable: false,
            predict_latency: 2,
            cpred_type: CPredEngine::Gshare,
            cpred_l2_type: CPredEngine::Gshare,
            train_buf_depth: 2,
        }
    }
}

impl BPredConfig {
    pub fn validate<const NT: usize>(&self) {
        assert!(NT >= 1 && NT.is_power_of_two(), "MaxThreads must be a power of two");
        assert!(self.train_buf_depth >= 1, "train_buf_depth must be >= 1");
        assert!(
            self.cpred_type != CPredEngine::Tage,
            "L1 cpred_type must be gshare or bimodal"
        );
        if self.cpred_l2_type == CPredEngine::Tage {
            assert!(
                self.l2_enable && (self.predict_latency == 4 || self.predict_latency == 5),
                "TAGE requires l2_enable=true and predict_latency=4 (SC off) or 5 (SC on)"
            );
        }
        if self.l2_enable {
            assert!(
                self.predict_latency >= 2 && self.predict_latency <= u8::MAX as usize,
                "multi-cycle predict_latency must be in 2..=255"
            );
        }
    }
}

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
    pub l2_ckpt_idx: Option<usize>,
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
    l2_ckpt_idx: None,
    ras_ck: None,
    ind_ck: None,
    ft_wbase: 0,
    ft_bitmap: 0,
    sat_bitmap: 0,
    next: None,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairFinHist {
    valid: bool,
    leader_pc: u64,
    start_pc: u64,
    next_pc: u64,
    member_prefix: u16,
    cond_mask: u16,
    taken_mask: u16,
    pre_ghr: u64,
    is_direct_call: bool,
    forbidden: bool,
}

const PAIR_FIN_HIST_EMPTY: PairFinHist = PairFinHist {
    valid: false,
    leader_pc: 0,
    start_pc: 0,
    next_pc: 0,
    member_prefix: 0,
    cond_mask: 0,
    taken_mask: 0,
    pre_ghr: 0,
    is_direct_call: false,
    forbidden: false,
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
    ftq_full: [bool; NT],
    l2_inflight: [usize; NT],
    l2_stalled: [bool; NT],
    pair_hist: [PairFinHist; NT],
    perf_predicts: u64,
    perf_squashes: u64,
    perf_updates: u64,
    counter_refusals: u64,
    install_refusals: u64,
    l2_counter_refusals: u64,
    l2_install_refusals: u64,
    l2_capacity_refills: u64,
    i1_violation: u64,
    release_accounting_mismatch: u64,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{ANBRow, SlotSelection};
    use crate::cl::params::{FT_SIZE, FT_SIZE_SLOTS};
    use crate::cl::tage_v2::{
        TageFinalizePathReq, TageSquashPathReq, TageWindowReq, TAGE_NUM_TABLES,
    };
    use crate::cl::types::{
        BTBFixedWindowResp, BTBUpdateReqV2, BranchResolve, BranchTrainWork, BranchType,
        CPredBatchLookupReq, CPredBatchLookupResp, CPredWindowReq, CPredWindowResp,
        TageCheckpoint, TageWindowResult,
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

    pub fn build_cpred_window_req(window_base: u64, ghr: u64) -> CPredWindowReq {
        let mut keys = [0u64; FT_SIZE_SLOTS];
        let mut slot = 0;
        while slot < FT_SIZE_SLOTS {
            keys[slot] = window_base.wrapping_add((slot as u64).wrapping_mul(2));
            slot += 1;
        }
        CPredWindowReq {
            keys,
            count: FT_SIZE_SLOTS,
            ghr,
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

    pub fn align_down_ft(pc: u64) -> u64 {
        let mask = (FT_SIZE as u64).wrapping_sub(1);
        pc & !mask
    }

    pub fn next_window_pc(prediction: super::TerminalTriple) -> u64 {
        if prediction.terminal_idx >= 0 {
            if let Some(target) = prediction.target {
                return target;
            }
        }
        prediction.end_pc
    }

    pub fn advance_ghr(mut ghr: u64, conditional_mask: u16, taken_mask: u16, ghr_mask: u64) -> u64 {
        let mut cond = conditional_mask;
        while cond != 0 {
            let slot = cond.trailing_zeros();
            let bit: u64 = if taken_mask.wrapping_shr(slot) & 1 != 0 { 1 } else { 0 };
            ghr = ((ghr.wrapping_shl(1)) | bit) & ghr_mask;
            cond &= cond.wrapping_sub(1);
        }
        ghr
    }

    pub fn path_advance_cond(mut p: ratchet::Bits<400>, window_base: u64, conditional_mask: u16) -> ratchet::Bits<400> {
        let mut mask = conditional_mask;
        while mask != 0 {
            let s = mask.trailing_zeros() as u64;
            let key = window_base.wrapping_add(s.wrapping_mul(2));
            p = crate::cl::tage_v2::pure::path_push(p, key);
            mask &= mask.wrapping_sub(1);
        }
        p
    }

    pub fn build_tage_window_req(window_base: u64, conditional_mask: u16, ghr: u64) -> TageWindowReq {
        build_tage_window_req_pair(window_base, conditional_mask, ghr, false, 0, 0, 0)
    }

    pub fn build_tage_window_req_pair(
        window_base: u64,
        conditional_mask: u16,
        ghr: u64,
        b_valid: bool,
        b_window_base: u64,
        b_conditional_mask: u16,
        b_ghr: u64,
    ) -> TageWindowReq {
        let mut keys = [0u64; FT_SIZE_SLOTS];
        let mut slot = 0;
        while slot < FT_SIZE_SLOTS {
            keys[slot] = window_base.wrapping_add((slot as u64).wrapping_mul(2));
            slot += 1;
        }
        let mut branch_keys = [0u64; FT_SIZE_SLOTS];
        let mut branch_count = 0usize;
        let mut mask = conditional_mask;
        while mask != 0 && branch_count < FT_SIZE_SLOTS {
            let s = mask.trailing_zeros() as usize;
            branch_keys[branch_count] = keys[s];
            branch_count += 1;
            mask &= mask.wrapping_sub(1);
        }
        let mut b_keys = [0u64; FT_SIZE_SLOTS];
        let mut b_branch_keys = [0u64; FT_SIZE_SLOTS];
        let mut b_branch_count = 0usize;
        if b_valid {
            let mut sb = 0;
            while sb < FT_SIZE_SLOTS {
                b_keys[sb] = b_window_base.wrapping_add((sb as u64).wrapping_mul(2));
                sb += 1;
            }
            let mut mb = b_conditional_mask;
            while mb != 0 && b_branch_count < FT_SIZE_SLOTS {
                let s = mb.trailing_zeros() as usize;
                b_branch_keys[b_branch_count] = b_keys[s];
                b_branch_count += 1;
                mb &= mb.wrapping_sub(1);
            }
        }
        TageWindowReq {
            keys,
            count: FT_SIZE_SLOTS,
            h_i: [0; TAGE_NUM_TABLES],
            path_mode: true,
            branch_keys,
            branch_count,
            ghr,
            b_valid,
            b_keys,
            b_count: if b_valid { FT_SIZE_SLOTS } else { 0 },
            b_branch_keys,
            b_branch_count,
            b_ghr,
        }
    }

    pub fn tage_result_to_window_resp(res: &TageWindowResult) -> CPredWindowResp {
        let mut counters = [0u8; FT_SIZE_SLOTS];
        let mut i = 0;
        while i < FT_SIZE_SLOTS && i < res.count {
            counters[i] = res.slots[i].value;
            i += 1;
        }
        CPredWindowResp { counters }
    }

    pub fn build_tage_finalize_path(
        window_base: u64,
        conditional_mask: u16,
    ) -> TageFinalizePathReq {
        let mut keys = [0u64; FT_SIZE_SLOTS];
        let mut count = 0usize;
        let mut mask = conditional_mask;
        while mask != 0 && count < FT_SIZE_SLOTS {
            let s = mask.trailing_zeros() as usize;
            keys[count] = window_base.wrapping_add((s as u64).wrapping_mul(2));
            count += 1;
            mask &= mask.wrapping_sub(1);
        }
        TageFinalizePathReq { keys, count }
    }

    pub fn build_tage_squash_path(
        ckpt: TageCheckpoint,
        ft_wbase: u64,
        ft_bitmap: u16,
        z_key: u64,
    ) -> TageSquashPathReq {
        let mut leading_keys = [0u64; FT_SIZE_SLOTS];
        let mut leading_count = 0usize;
        let mut mask = ft_bitmap;
        while mask != 0 && leading_count < FT_SIZE_SLOTS {
            let s = mask.trailing_zeros() as usize;
            let k = ft_wbase.wrapping_add((s as u64).wrapping_mul(2));
            if k < z_key {
                leading_keys[leading_count] = k;
                leading_count += 1;
            }
            mask &= mask.wrapping_sub(1);
        }
        TageSquashPathReq {
            ckpt,
            leading_keys,
            leading_count,
            z_key,
        }
    }

    pub fn pack_cond_taken_bits(cond_mask: u16, taken_mask: u16) -> (u8, u16) {
        let mut cm = cond_mask;
        let mut cnt = 0u8;
        let mut bits = 0u16;
        while cm != 0 && cnt < 16 {
            let slot = cm.trailing_zeros();
            let tk = (taken_mask.wrapping_shr(slot)) & 1;
            bits |= tk.wrapping_shl(cnt as u32);
            cnt = cnt.wrapping_add(1);
            cm &= cm.wrapping_sub(1);
        }
        (cnt, bits)
    }

    pub fn pair_fin_from_window(
        leader_pc: u64,
        w: &crate::cl::bpred_unit_v2::transport::StageOneWindow,
    ) -> super::PairFinHist {
        let is_direct_call = w.terminal_is_call
            && !w.selected_indirect
            && w.terminal_br_type == crate::cl::types::BranchType::CallDirect;
        let forbidden = w.suppress_start
            || w.terminal_is_return
            || w.selected_indirect
            || (w.terminal_is_call && !is_direct_call);
        super::PairFinHist {
            valid: true,
            leader_pc,
            start_pc: w.start_pc,
            next_pc: next_window_pc(w.provisional),
            member_prefix: w.member_prefix,
            cond_mask: w.conditional_mask,
            taken_mask: w.taken_mask,
            pre_ghr: w.history_image,
            is_direct_call,
            forbidden,
        }
    }

    pub fn build_pair_learn_and_train(
        tid: usize,
        prev: super::PairFinHist,
        curr: &crate::cl::bpred_unit_v2::transport::StageOneWindow,
        correct: bool,
    ) -> (Option<super::PairedBtbLearnReq>, super::PairTrainFeedback) {
        let b_is_direct_call = curr.terminal_is_call
            && !curr.selected_indirect
            && curr.terminal_br_type == crate::cl::types::BranchType::CallDirect;
        let b_cond_cnt = curr.conditional_mask.count_ones();
        let b_forbidden = curr.suppress_start
            || curr.terminal_is_return
            || curr.selected_indirect
            || (curr.terminal_is_call && !b_is_direct_call)
            || b_cond_cnt > 1;
        let bank_sep = ((prev.start_pc ^ curr.start_pc) & 0x20) != 0;
        let eligible = prev.valid
            && !prev.forbidden
            && !b_forbidden
            && prev.next_pc == curr.start_pc
            && bank_sep
            && !(prev.is_direct_call && b_is_direct_call);
        let (a_cond_count, a_cond_taken_bits) =
            pack_cond_taken_bits(prev.cond_mask, prev.taken_mask);
        let b_has_cond = b_cond_cnt == 1;
        let b_cond_slot = if b_has_cond {
            curr.conditional_mask.trailing_zeros()
        } else {
            0
        };
        let b_cond_key = if b_has_cond {
            curr.window_base.wrapping_add((b_cond_slot as u64).wrapping_mul(2))
        } else {
            0
        };
        let b_actual_taken = if b_has_cond {
            ((curr.taken_mask.wrapping_shr(b_cond_slot)) & 1) != 0
        } else {
            curr.provisional.target.is_some()
        };
        let p_idx = crate::cl::pair_predict::pure::pair_conf_index(prev.start_pc, prev.pre_ghr);
        let post_ghr = crate::cl::pair_predict::pure::build_post_a_ghr(
            prev.pre_ghr,
            a_cond_count,
            a_cond_taken_bits,
        );
        let b_idx = crate::cl::pair_predict::pure::b_dir_index(b_cond_key, post_ghr);
        let fb = super::PairTrainFeedback {
            valid: eligible,
            tid,
            squashed: false,
            a_survived: true,
            owner_live: true,
            had_descriptor: false,
            suppressed_attempt: true,
            pair_conf_idx: p_idx as u16,
            b_dir_idx: b_idx as u16,
            b_had_cond: b_has_cond,
            b_actual_taken,
            candidate_correct: correct,
        };
        let learn = if eligible && correct && prev.leader_pc != 0 {
            let (b_tgt, b_tgt_valid) = match curr.provisional.target {
                Some(t) if t != 0 => (t, true),
                _ => (0, false),
            };
            let desc = super::PairDescriptor {
                valid: true,
                tid,
                owner: crate::cl::types::BTB_OWNER_REF_EMPTY,
                expected_a_start: prev.start_pc,
                expected_a_target: prev.next_pc,
                a_member_mask: prev.member_prefix,
                a_cond_count,
                a_cond_taken_bits,
                a_has_direct_call: prev.is_direct_call,
                b_start: curr.start_pc,
                b_has_cond,
                b_cond_key,
                b_taken_target: b_tgt,
                b_taken_target_valid: b_tgt_valid,
                b_nontaken_tail_complete: true,
                b_has_direct_call: b_is_direct_call,
                b_has_forbidden_ctrl: false,
                group_inst_count: 2,
                b_term_slot: curr.provisional.terminal_idx,
                b_end_pc: curr.provisional.end_pc,
                b_slots_valid: curr.slots_valid,
                b_member_prefix: curr.member_prefix,
                b_conditional_mask: curr.conditional_mask,
                b_br_type: curr.terminal_br_type,
            };
            Some(super::PairedBtbLearnReq {
                valid: true,
                leader_pc: prev.leader_pc,
                expected_owner: crate::cl::types::BTB_OWNER_REF_EMPTY,
                desc,
            })
        } else {
            None
        };
        (learn, fb)
    }

    pub fn build_stage1_b_from_pair(
        tid: usize,
        desc: super::PairDescriptor,
        dec: super::PairPredictDecision,
        ghr_after_a: u64,
        saved_tos: Option<u64>,
        l2_win_b: crate::cl::types::BTBWindowResp<FT_SIZE_SLOTS>,
    ) -> crate::cl::bpred_unit_v2::transport::StageOneWindow {
        let wbase_b = align_down_ft(desc.b_start);
        let b_cond_slot = if desc.b_has_cond {
            ((desc.b_cond_key.wrapping_sub(wbase_b).wrapping_shr(1)) as u32) & 15
        } else {
            0
        };
        let b_taken_mask = if desc.b_has_cond && dec.b_pred_taken {
            1u16.wrapping_shl(b_cond_slot)
        } else {
            0
        };
        let prov_b = if dec.b_pred_taken && dec.b_target != 0 {
            crate::cl::bpred_unit_v2::transport::TerminalTriple {
                terminal_idx: desc.b_term_slot,
                end_pc: if desc.b_end_pc != 0 {
                    desc.b_end_pc
                } else {
                    wbase_b.wrapping_add(FT_SIZE as u64)
                },
                target: Some(dec.b_target),
            }
        } else {
            crate::cl::bpred_unit_v2::transport::TerminalTriple {
                terminal_idx: -1,
                end_pc: wbase_b.wrapping_add(FT_SIZE as u64),
                target: None,
            }
        };
        crate::cl::bpred_unit_v2::transport::StageOneWindow {
            tid,
            start_pc: desc.b_start,
            window_base: wbase_b,
            suppress_start: false,
            history_image: ghr_after_a,
            saved_tos,
            selected_slot: prov_b.terminal_idx,
            selected_indirect: false,
            provisional: prov_b,
            l1_hit: true,
            slots_valid: desc.b_slots_valid,
            member_prefix: desc.b_member_prefix,
            conditional_mask: desc.b_conditional_mask,
            taken_mask: b_taken_mask,
            sat_bitmap: 0,
            terminal_is_call: desc.b_has_direct_call && dec.b_pred_taken,
            terminal_is_return: false,
            terminal_br_type: if dec.b_pred_taken {
                desc.b_br_type
            } else {
                crate::cl::types::BranchType::NoBranch
            },
            l2_window: l2_win_b,
        }
    }
}

#[cl_component]
pub struct BPredUnitV2CL<
    const HIST_DEPTH: usize = 32,
    const NT: usize = MAX_THREADS,
    const GHR_WIDTH: u32 = 20,
    const PAIR_ENABLE: bool = PAIR_ENABLE_DEFAULT,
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

    // Multi-cycle transport control state (tracked in lockstep with WindowTransport).
    #[state(default = [false; NT])]
    pub state_ftq_full: [bool; NT],
    #[state(default = [0; NT])]
    pub state_l2_inflight: [usize; NT],
    #[state(default = [false; NT])]
    pub state_l2_stalled: [bool; NT],
    #[state(default = [PAIR_FIN_HIST_EMPTY; NT])]
    state_pair_hist: [PairFinHist; NT],

    // Perf counters.
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_predicts: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_squashes: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_updates: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_counter_refusals: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_install_refusals: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_l2_counter_refusals: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_l2_install_refusals: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_l2_capacity_refills: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_i1_violation: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_release_accounting_mismatch: ProbeState<u64>,

    // Layer-1 pending inputs (buffered by #[callee], consumed by #[once] up_process).
    #[pending(vis = bypass)]
    pending_predict_req: Pending<BPUPredictFTReq>,
    #[pending(vis = bypass)]
    pending_predict_accept: Pending<BPUPredictFTReq>,
    #[pending(vis = bypass)]
    pending_ftq_full: PendingBatch<(usize, bool), NT>,
    #[pending(vis = bypass)]
    pending_void: PendingBatch<usize, NT>,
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

    // Outbound Caller ports to BAC & sub-predictors (1-cycle & common).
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

    // Optional multi-cycle L2 Caller ports (length 1 when l2_enabled, empty in 1-cycle mode).
    #[caller]
    pub predict_provisional: Vec<Caller<(usize, Provisional), ()>>,
    #[caller]
    pub l2_transport_accept: Vec<Caller<StageOneWindow, Provisional>>,
    #[caller]
    pub l2_transport_due: Vec<Caller<usize, Option<DueWindow>>>,
    #[caller]
    pub l2_transport_can_finalize: Vec<Caller<usize, bool>>,
    #[caller]
    pub l2_transport_finalize: Vec<Caller<(usize, usize, usize, Option<TerminalTriple>), ()>>,
    #[caller]
    pub l2_transport_retry: Vec<Caller<(usize, usize, TerminalTriple), ()>>,
    #[caller]
    pub l2_transport_void: Vec<Caller<usize, ()>>,
    #[caller]
    pub btb_fill: Vec<Caller<BTBWindowResp<FT_SIZE_SLOTS>, ()>>,
    #[caller]
    pub btb_l2_window_req: Vec<Caller<BTBWindowReq, BTBWindowResp<FT_SIZE_SLOTS>>>,
    #[caller]
    pub btb_l2_update: Vec<Caller<BTBUpdateReqV2, ()>>,
    #[caller]
    pub btb_l2_flush: Vec<Caller<BTBFlushReq, ()>>,
    #[caller]
    pub cpred_fill: Vec<Caller<CPredFillReqV2, ()>>,
    #[caller]
    pub cpred_advance_front: Vec<Caller<CPredUpdateHistReqV2, ()>>,
    #[caller]
    pub cpred_retry_restore: Vec<Caller<(), ()>>,
    #[caller]
    pub cpred_l2_window_at: Vec<Caller<CPredWindowReq, CPredWindowResp>>,
    #[caller]
    pub cpred_l2_train: Vec<Caller<CPredTrainReqV2, ()>>,
    #[caller]
    pub cpred_l2_chkpt_alloc: Vec<Caller<CPredChkptAllocReq, usize>>,
    #[caller]
    pub cpred_l2_squash_to: Vec<Caller<CPredSquashToReqV2, ()>>,
    #[caller]
    pub cpred_l2_release_head: Vec<Caller<usize, ()>>,
    #[caller]
    pub cpred_chkpt_write: Vec<Caller<(usize, u64, Option<TageCheckpoint>), ()>>,
    #[caller]
    pub cpred_chkpt_payload: Vec<Caller<(usize, usize), Option<TageCheckpoint>>>,
    #[caller]
    pub tage_window_at: Vec<Caller<TageWindowReq, ()>>,
    #[caller]
    pub tage_window_result: Vec<Caller<(), Option<TageWindowResult>>>,
    #[caller]
    pub tage_flush_pipeline: Vec<Caller<(), ()>>,
    #[caller]
    pub tage_finalize_path: Vec<Caller<TageFinalizePathReq, ()>>,
    #[caller]
    pub tage_retry_path: Vec<Caller<(), ()>>,
    #[caller]
    pub tage_squash_path: Vec<Caller<TageSquashPathReq, ()>>,
    #[caller]
    pub tage_checkpoint_image: Vec<Caller<(), (Bits<400>, [u16; TAGE_NUM_TABLES])>>,
    #[caller]
    pub tage_train_resolve: Vec<Caller<TageTrainReq, TageTrainResult>>,
    #[caller]
    pub ras_forward_return: Vec<Caller<usize, RasForwardResp>>,
    #[caller]
    pub ras_enqueue_pending: Vec<Caller<RasPendingEffect, ()>>,
    #[caller]
    pub ras_finalize_pending: Vec<Caller<RasPendingFinalizeReq, ()>>,
    #[caller]
    pub ras_cancel_pending: Vec<Caller<RasPendingCancelReq, ()>>,
    #[caller]
    pub ipred_peek_lookup: Vec<Caller<IPredLookupReq, IPredLookupResp>>,

    // Optional paired-mode (PAIR_ENABLE == true) Caller ports (length 1 when l2_enabled && PAIR_ENABLE).
    #[caller]
    pub predict_provisional_pair: Vec<Caller<(usize, ProvisionalPair), ()>>,
    #[caller]
    pub l2_transport_accept_pair: Vec<Caller<(StageOneWindow, Option<StageOneWindow>), ProvisionalPair>>,
    #[caller]
    pub l2_transport_due_b: Vec<Caller<usize, Option<StageOneWindow>>>,
    #[caller]
    pub l2_transport_finalize_pair: Vec<Caller<(usize, usize, usize, Option<TerminalTriple>, usize, Option<TerminalTriple>), ()>>,
    #[caller]
    pub l2_transport_finalize_a_retry_b: Vec<Caller<(usize, usize, usize, Option<TerminalTriple>, TerminalTriple), ()>>,
    #[caller]
    pub btb_l2_window_peek: Vec<Caller<u64, BTBWindowResp<FT_SIZE_SLOTS>>>,
    #[caller]
    pub pair_btb_check: Vec<Caller<PairedBtbLookupReq, PairedBtbLookupResp>>,
    #[caller]
    pub pair_btb_stage: Vec<Caller<u64, ()>>,
    #[caller]
    pub pair_btb_invalidate: Vec<Caller<(), ()>>,
    #[caller]
    pub pair_btb_learn: Vec<Caller<PairedBtbLearnReq, ()>>,
    #[caller]
    pub pair_pred_query: Vec<Caller<PairPredictQuery, PairPredictDecision>>,
    #[caller]
    pub pair_pred_train: Vec<Caller<PairTrainFeedback, ()>>,
    #[caller]
    pub tage_window_result_b: Vec<Caller<(), Option<TageWindowResult>>>,

    pub ipred_enabled: bool,
    pub cfg_update_btb_at_resolve: bool,
    pub l2_enabled: bool,
    pub predict_latency: usize,
    pub cpred_type: CPredEngine,
    pub cpred_l2_type: CPredEngine,
    pub ghr_mask: u64,
}

impl<const HIST_DEPTH: usize, const NT: usize, const GHR_WIDTH: u32, const PAIR_ENABLE: bool>
    BPredUnitV2CL<HIST_DEPTH, NT, GHR_WIDTH, PAIR_ENABLE>
{
    pub fn construct(ipred_enabled: bool) -> Self {
        Self::construct_with_config(BPredConfig {
            ipred_enabled,
            ..BPredConfig::default()
        })
    }

    pub fn construct_with_config(cfg: BPredConfig) -> Self {
        assert!(
            HIST_DEPTH >= 2 && HIST_DEPTH <= 256 && GHR_WIDTH >= 1 && GHR_WIDTH <= 64
        );
        cfg.validate::<NT>();
        let ghr_mask = if GHR_WIDTH >= 64 {
            !0u64
        } else {
            (1u64 << GHR_WIDTH) - 1
        };
        let mut predictor = Self::cl_new(
            cfg.ipred_enabled,
            cfg.cfg_update_btb_at_resolve,
            cfg.l2_enable,
            cfg.predict_latency,
            cfg.cpred_type,
            cfg.cpred_l2_type,
            ghr_mask,
        );
        predictor.pending_resolve = (0..NT).map(|_| Pending::new()).collect();
        if cfg.l2_enable {
            predictor.predict_provisional = vec![Caller::unbound()];
            predictor.l2_transport_accept = vec![Caller::unbound()];
            predictor.l2_transport_due = vec![Caller::unbound()];
            predictor.l2_transport_can_finalize = vec![Caller::unbound()];
            predictor.l2_transport_finalize = vec![Caller::unbound()];
            predictor.l2_transport_retry = vec![Caller::unbound()];
            predictor.l2_transport_void = vec![Caller::unbound()];
            predictor.btb_fill = vec![Caller::unbound()];
            predictor.btb_l2_window_req = vec![Caller::unbound()];
            predictor.btb_l2_update = vec![Caller::unbound()];
            predictor.btb_l2_flush = vec![Caller::unbound()];
            predictor.cpred_fill = vec![Caller::unbound()];
            predictor.cpred_advance_front = vec![Caller::unbound()];
            predictor.cpred_retry_restore = vec![Caller::unbound()];
            if cfg.cpred_l2_type == CPredEngine::Tage {
                predictor.cpred_chkpt_write = vec![Caller::unbound()];
                predictor.cpred_chkpt_payload = vec![Caller::unbound()];
                predictor.tage_window_at = vec![Caller::unbound()];
                predictor.tage_window_result = vec![Caller::unbound()];
                predictor.tage_flush_pipeline = vec![Caller::unbound()];
                predictor.tage_finalize_path = vec![Caller::unbound()];
                predictor.tage_retry_path = vec![Caller::unbound()];
                predictor.tage_squash_path = vec![Caller::unbound()];
                predictor.tage_checkpoint_image = vec![Caller::unbound()];
                predictor.tage_train_resolve = vec![Caller::unbound()];
            } else {
                predictor.cpred_l2_window_at = vec![Caller::unbound()];
                predictor.cpred_l2_train = vec![Caller::unbound()];
                predictor.cpred_l2_chkpt_alloc = vec![Caller::unbound()];
                predictor.cpred_l2_squash_to = vec![Caller::unbound()];
                predictor.cpred_l2_release_head = vec![Caller::unbound()];
            }
            predictor.ras_forward_return = vec![Caller::unbound()];
            predictor.ras_enqueue_pending = vec![Caller::unbound()];
            predictor.ras_finalize_pending = vec![Caller::unbound()];
            predictor.ras_cancel_pending = vec![Caller::unbound()];
            predictor.ipred_peek_lookup = vec![Caller::unbound()];
            if PAIR_ENABLE {
                predictor.predict_provisional_pair = vec![Caller::unbound()];
                predictor.l2_transport_accept_pair = vec![Caller::unbound()];
                predictor.l2_transport_due_b = vec![Caller::unbound()];
                predictor.l2_transport_finalize_pair = vec![Caller::unbound()];
                predictor.l2_transport_finalize_a_retry_b = vec![Caller::unbound()];
                predictor.btb_l2_window_peek = vec![Caller::unbound()];
                predictor.pair_btb_check = vec![Caller::unbound()];
                predictor.pair_btb_stage = vec![Caller::unbound()];
                predictor.pair_btb_invalidate = vec![Caller::unbound()];
                predictor.pair_btb_learn = vec![Caller::unbound()];
                predictor.pair_pred_query = vec![Caller::unbound()];
                predictor.pair_pred_train = vec![Caller::unbound()];
                if cfg.cpred_l2_type == CPredEngine::Tage {
                    predictor.tage_window_result_b = vec![Caller::unbound()];
                }
            }
        }
        predictor
    }
}

#[cl_impl]
impl<const HIST_DEPTH: usize, const NT: usize, const GHR_WIDTH: u32, const PAIR_ENABLE: bool>
    BPredUnitV2CL<HIST_DEPTH, NT, GHR_WIDTH, PAIR_ENABLE>
{
    fn l2_accept_has_room(&self) -> bool {
        let mut tid = 0;
        while tid < NT {
            if self.state_l2_inflight[tid] >= self.predict_latency || self.state_l2_stalled[tid] {
                return false;
            }
            tid += 1;
        }
        true
    }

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
        tid < NT
            && bb_idx < HIST_DEPTH
            && self.state_rows[bb_idx].valid
            && self.state_rows[bb_idx].tid == tid
    }

    #[callee(rdy = !self.pending_predict_req.valid(), vis = bypass)]
    pub fn predict_ft(&mut self, req: BPUPredictFTReq) {
        self.pending_predict_req.set(req);
    }

    /// Multi-cycle Stage 1 predict accept port (§4.6).
    #[callee(
        rdy = !self.pending_predict_accept.valid() && self.l2_accept_has_room(),
        vis = bypass
    )]
    pub fn predict_ft_accept(&mut self, req: BPUPredictFTReq) {
        self.pending_predict_accept.set(req);
    }

    /// BAC notifies BPU of FTQ-full backpressure per thread (§4.6 / §6.6).
    #[callee(vis = bypass)]
    pub fn notify_ftq_full(&mut self, info: (usize, bool)) {
        self.pending_ftq_full.push(info);
    }

    /// BAC voids in-flight windows and any held finalized record on redirect (§6.6).
    #[callee(vis = bypass)]
    pub fn void_inflight(&mut self, tid: usize) {
        self.pending_void.push(tid);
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
        if req.bb_idx < HIST_DEPTH
            && self.state_rows[req.bb_idx].valid
            && self.state_rows[req.bb_idx].tid == req.tid
        {
            pure::train_work(self.state_rows[req.bb_idx], req)
        } else {
            BranchTrainWork {
                counter: true,
                install: true,
            }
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
        let mut ckpt_allocs_this_cycle = 0usize;
        let mut cur_bb = self.state_cur_bb_idx;
        let mut anb_armed = self.state_anb_armed;
        let mut ftq_full = self.state_ftq_full;
        let mut l2_inflight = self.state_l2_inflight;
        let mut l2_stalled = self.state_l2_stalled;
        let mut pair_hist = self.state_pair_hist;
        let mut perf_pred = 0u64; // probe delta (commit folds via probe!)
        let mut perf_sq = 0u64; // probe delta (commit folds via probe!)
        let mut perf_upd = 0u64; // probe delta (commit folds via probe!)
        let mut counter_refusals = 0u64; // probe delta (commit folds via probe!)
        let mut install_refusals = 0u64; // probe delta (commit folds via probe!)
        let mut l2_counter_refusals = 0u64; // probe delta (commit folds via probe!)
        let mut l2_install_refusals = 0u64; // probe delta (commit folds via probe!)
        let mut l2_capacity_refills = 0u64; // probe delta (commit folds via probe!)
        let mut i1_violation = 0u64; // probe delta (commit folds via probe!)
        let mut release_accounting_mismatch = 0u64; // probe delta (commit folds via probe!)
        let l2_port = 0usize;
        let tage_enabled = self.l2_enabled && self.cpred_l2_type == CPredEngine::Tage;

        for (tid, full) in self.pending_ftq_full.drain() {
            if tid < NT {
                ftq_full[tid] = full;
            }
        }
        let mut voided = [false; NT];
        for tid in self.pending_void.drain() {
            if tid < NT {
                voided[tid] = true;
            }
        }
        if self.l2_enabled {
            let mut any_void = false;
            let mut vtid = 0;
            while vtid < NT {
                if voided[vtid] {
                    self.l2_transport_void[l2_port].call(vtid);
                    if self.ras_cancel_pending[l2_port].rdy() {
                        self.ras_cancel_pending[l2_port].call(RasPendingCancelReq {
                            tid: vtid,
                            token: FT_TOKEN_EMPTY,
                            inclusive: true,
                        });
                    }
                    if PAIR_ENABLE {
                        pair_hist[vtid] = PAIR_FIN_HIST_EMPTY;
                        if self.pair_btb_invalidate[l2_port].rdy() {
                            self.pair_btb_invalidate[l2_port].call(());
                        }
                    }
                    l2_inflight[vtid] = 0;
                    l2_stalled[vtid] = false;
                    any_void = true;
                }
                vtid += 1;
            }
            if any_void && tage_enabled && self.tage_flush_pipeline[l2_port].rdy() {
                self.tage_flush_pipeline[l2_port].call(());
            }
        }

        // 0. Optional BTB flush pass-through (serialize-after).
        if let Some(fl) = self.pending_flush_req.try_consume() {
            if fl.valid {
                if self.btb_flush.rdy() {
                    self.btb_flush.call(fl);
                }
                if self.l2_enabled && self.btb_l2_flush[l2_port].rdy() {
                    self.btb_l2_flush[l2_port].call(fl);
                }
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
                req.bb_idx < HIST_DEPTH
                    && rows[req.bb_idx].valid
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
                if tage_enabled {
                    if let Some(tckpt) = self.cpred_chkpt_payload[l2_port].call((req.tid, checkpoint)) {
                        if tckpt.valid {
                            let predicted_taken = if req.mispredict { !req.taken } else { req.taken };
                            let treq = TageTrainReq {
                                valid: true,
                                key: train.key,
                                taken: req.taken,
                                predicted_taken,
                                h_i: tckpt.h_i,
                                use_snapshot: false,
                                provider: PRED_SIDE_BASE,
                                alternate: PRED_SIDE_BASE,
                                base_index: tckpt.base_index as usize,
                                d6_sat: !req.mispredict && tckpt.sat,
                                sc_ghr: tckpt.ghr as u64,
                                sc_participated: tckpt.sc_participated,
                                sc_low_margin: tckpt.sc_low_margin,
                            };
                            match self.tage_train_resolve[l2_port].try_call(treq) {
                                Some(res) if res.accepted => {}
                                _ => {
                                    l2_counter_refusals = l2_counter_refusals.wrapping_add(1);
                                }
                            }
                        }
                    }
                } else if self.l2_enabled {
                    let l2_ckpt = match row.l2_ckpt_idx {
                        Some(ck) => ck,
                        None => checkpoint,
                    };
                    let l2_train = CPredTrainReqV2 {
                        key: train.key,
                        taken: train.taken,
                        ckpt_idx: l2_ckpt,
                    };
                    if self.cpred_l2_train[l2_port].try_call(l2_train).is_none() {
                        l2_counter_refusals = l2_counter_refusals.wrapping_add(1);
                    }
                }
            }
            if work.install && self.cfg_update_btb_at_resolve {
                let call = req.branch_type == BranchType::CallDirect
                    || req.branch_type == BranchType::CallIndirect;
                let install = pure::build_btb_update(
                    req.tid,
                    req.pc,
                    req.target,
                    req.branch_type,
                    req.inst_size,
                    call,
                    req.is_uncond,
                );
                if self.btb_update.try_call(install).is_none() {
                    install_refusals = install_refusals.wrapping_add(1);
                }
                if self.l2_enabled && self.btb_l2_update[l2_port].try_call(install).is_none() {
                    l2_install_refusals = l2_install_refusals.wrapping_add(1);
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
                    req.tid < NT
                        && target < HIST_DEPTH
                        && rows[target].valid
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
                    let l2_rel_ready = !self.l2_enabled
                        || tage_enabled
                        || row.l2_ckpt_idx.is_none()
                        || self.cpred_l2_release_head[l2_port].rdy();
                    let ready = (row.ckpt_idx.is_none() || self.cpred_release_head.rdy())
                        && l2_rel_ready
                        && (row.ras_ck.is_none() || self.ras_commit.rdy())
                        && (row.ind_ck.is_none() || self.ipred_commit.rdy());
                    if ready {
                        if row.ckpt_idx.is_some() {
                            self.cpred_release_head.call(tid);
                        }
                        if self.l2_enabled && !tage_enabled && row.l2_ckpt_idx.is_some() {
                            self.cpred_l2_release_head[l2_port].call(tid);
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
                        released_rows[tid][oldest / 64] |=
                            1u64.wrapping_shl((oldest % 64) as u32);
                        if count[tid] == 0 || total_used == 0 {
                            release_accounting_mismatch =
                                release_accounting_mismatch.wrapping_add(1);
                        } else {
                            count[tid] = count[tid].wrapping_sub(1);
                            total_used = total_used.wrapping_sub(1);
                        }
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
                if self.l2_enabled && !tage_enabled {
                    if let Some(l2_ck) = r.l2_ckpt_idx {
                        if self.cpred_l2_squash_to[l2_port].rdy() {
                            self.cpred_l2_squash_to[l2_port]
                                .call(CPredSquashToReqV2 { ckpt_idx: l2_ck });
                        }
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
                    let is_call = req.br_type == BranchType::CallDirect
                        || req.br_type == BranchType::CallIndirect;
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
                        if tage_enabled && self.tage_squash_path[l2_port].rdy() {
                            if let Some(tckpt) = self.cpred_chkpt_payload[l2_port].call((tid, ck)) {
                                if tckpt.valid {
                                    self.tage_squash_path[l2_port].call(
                                        pure::build_tage_squash_path(tckpt, r.ft_wbase, r.ft_bitmap, key),
                                    );
                                }
                            }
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

        // 3A. Multi-cycle finalize / retry + Stage 1 provisional predict (§6.6).
        if self.l2_enabled {
            let mut retried = [false; NT];
            let mut ftid = 0;
            while ftid < NT {
                let tid = ftid;
                ftid += 1;
                if voided[tid] {
                    continue;
                }
                let Some(due) = self.l2_transport_due[l2_port].call(tid) else {
                    l2_stalled[tid] = false;
                    continue;
                };
                let w = due.window;
                if ftq_full[tid] || !self.l2_transport_can_finalize[l2_port].call(tid) {
                    l2_stalled[tid] = true;
                    continue;
                }
                let wb_opt = if PAIR_ENABLE {
                    self.l2_transport_due_b[l2_port].call(tid)
                } else {
                    None
                };
                if PAIR_ENABLE && wb_opt.is_some() {
                    let wb = wb_opt.unwrap();
                    let need_alloc_a = anb_armed[tid] || cur_bb[tid].is_none();
                    let need_alloc_b = w.slots_valid != 0;
                    let rows_needed = (need_alloc_a as usize) + (need_alloc_b as usize);
                    let mut free_a = None;
                    let mut free_b = None;
                    if rows_needed > 0 && total_used + rows_needed <= HIST_DEPTH {
                        let mut i = 0;
                        while i < HIST_DEPTH {
                            if !rows[i].valid {
                                if free_a.is_none() {
                                    free_a = Some(i);
                                    if rows_needed == 1 {
                                        break;
                                    }
                                } else {
                                    free_b = Some(i);
                                    break;
                                }
                            }
                            i += 1;
                        }
                    }
                    let pool_ready_p = (rows_needed == 0 || (rows_needed == 1 && free_a.is_some()) || (rows_needed == 2 && free_b.is_some()))
                        && (rows_needed == 0 || (self.state_total_used.wrapping_add(ckpt_allocs_this_cycle).wrapping_add(rows_needed) <= HIST_DEPTH
                            && self.cpred_chkpt_alloc.rdy()
                            && (if tage_enabled {
                                self.cpred_chkpt_write[l2_port].rdy()
                            } else {
                                self.cpred_l2_chkpt_alloc[l2_port].rdy()
                            })));
                    let ras_ready_p =
                        !(w.terminal_is_call || wb.terminal_is_call) || self.ras_push.rdy();
                    if !pool_ready_p
                        || !ras_ready_p
                        || !self.btb_fill[l2_port].rdy()
                        || !self.cpred_fill[l2_port].rdy()
                        || (tage_enabled && !self.tage_window_result[l2_port].rdy())
                        || (!tage_enabled && !self.cpred_l2_window_at[l2_port].rdy())
                    {
                        l2_stalled[tid] = true;
                        continue;
                    }
                    let (tage_res_a, tage_res_b) = if tage_enabled {
                        let rb = match self.tage_window_result_b[l2_port].call(()) {
                            Some(r) => r,
                            None => TAGE_WINDOW_RESULT_EMPTY,
                        };
                        let ra = match self.tage_window_result[l2_port].call(()) {
                            Some(r) => r,
                            None => TAGE_WINDOW_RESULT_EMPTY,
                        };
                        (ra, rb)
                    } else {
                        (TAGE_WINDOW_RESULT_EMPTY, TAGE_WINDOW_RESULT_EMPTY)
                    };
                    // Vet lane A
                    let (l2_counters_a, vet_a_opt) = if w.l2_window.count == 0 {
                        (CPredWindowResp { counters: [0; FT_SIZE_SLOTS] }, None)
                    } else {
                        let ca = if tage_enabled {
                            pure::tage_result_to_window_resp(&tage_res_a)
                        } else {
                            self.cpred_l2_window_at[l2_port].call(pure::build_cpred_window_req(
                                w.window_base,
                                w.history_image,
                            ))
                        };
                        let va = transport::pure::vet_l2(&w, &ca, self.ipred_enabled)
                            .expect("nonempty L2 window A must vet");
                        (ca, Some(va))
                    };
                    let a_mismatch = match vet_a_opt {
                        Some(va) => va.triple != w.provisional,
                        None => false,
                    };
                    if a_mismatch {
                        let va = vet_a_opt.unwrap();
                        self.btb_fill[l2_port].call(w.l2_window);
                        let mut fill_mask = va.counter_fill_slots;
                        while fill_mask != 0 {
                            let slot = fill_mask.trailing_zeros() as usize;
                            let key = w.window_base.wrapping_add((slot as u64).wrapping_mul(2));
                            if self.cpred_fill[l2_port].rdy() {
                                self.cpred_fill[l2_port].call(CPredFillReqV2 {
                                    key,
                                    value: l2_counters_a.counters[slot],
                                    ghr: w.history_image,
                                });
                            }
                            fill_mask &= fill_mask.wrapping_sub(1);
                        }
                        self.cpred_retry_restore[l2_port].call(());
                        if tage_enabled {
                            if self.tage_flush_pipeline[l2_port].rdy() {
                                self.tage_flush_pipeline[l2_port].call(());
                            }
                            if self.tage_retry_path[l2_port].rdy() {
                                self.tage_retry_path[l2_port].call(());
                            }
                        }
                        if self.ras_cancel_pending[l2_port].rdy() {
                            self.ras_cancel_pending[l2_port].call(RasPendingCancelReq {
                                tid,
                                token: FT_TOKEN_EMPTY,
                                inclusive: true,
                            });
                        }
                        if self.pair_btb_invalidate[l2_port].rdy() {
                            self.pair_btb_invalidate[l2_port].call(());
                        }
                        self.l2_transport_retry[l2_port].call((tid, due.in_flight_id, va.triple));
                        l2_inflight[tid] = 0;
                        l2_stalled[tid] = false;
                        retried[tid] = true;
                        continue;
                    }
                    // Vet lane B before optional A capacity refill (btb_fill is 1/cycle).
                    let (l2_counters_b, vet_b_opt) = if wb.l2_window.count == 0 {
                        (CPredWindowResp { counters: [0; FT_SIZE_SLOTS] }, None)
                    } else {
                        let cb = if tage_enabled {
                            pure::tage_result_to_window_resp(&tage_res_b)
                        } else {
                            self.cpred_l2_window_at[l2_port].call(pure::build_cpred_window_req(
                                wb.window_base,
                                wb.history_image,
                            ))
                        };
                        let vb = transport::pure::vet_l2(&wb, &cb, self.ipred_enabled)
                            .expect("nonempty L2 window B must vet");
                        (cb, Some(vb))
                    };
                    let b_mismatch = match vet_b_opt {
                        Some(vb) => vb.triple != wb.provisional,
                        None => false,
                    };
                    // Finalize lane A
                    if !b_mismatch && vet_a_opt.is_some() && !w.l1_hit && self.btb_fill[l2_port].rdy() {
                        self.btb_fill[l2_port].call(w.l2_window);
                        l2_capacity_refills = l2_capacity_refills.wrapping_add(1);
                    }
                    let (p_before_a, _) = if tage_enabled {
                        self.tage_checkpoint_image[l2_port].call(())
                    } else {
                        (ratchet::Bits::<400>::ZERO, [0; TAGE_NUM_TABLES])
                    };
                    let p_after_a = if tage_enabled {
                        pure::path_advance_cond(p_before_a, w.window_base, w.conditional_mask)
                    } else {
                        ratchet::Bits::<400>::ZERO
                    };
                    let sat_a = match vet_a_opt {
                        Some(va) => va.merged_sat_bitmap,
                        None => w.sat_bitmap,
                    };
                    let row_idx_a = if need_alloc_a { free_a.unwrap() } else { cur_bb[tid].unwrap() };
                    let mut row_a = if need_alloc_a {
                        let ckpt_idx = Some(self.cpred_chkpt_alloc.call(CPredChkptAllocReq { ghr: w.history_image }));
                        ckpt_allocs_this_cycle = ckpt_allocs_this_cycle.wrapping_add(1);
                        let l2_ckpt_idx = if tage_enabled {
                            let mut tckpt = crate::cl::tage_v2::pure::checkpoint_alloc(p_before_a, w.history_image as u32);
                            if vet_a_opt.is_some() && w.provisional.terminal_idx >= 0 {
                                let tslot = w.provisional.terminal_idx as usize;
                                if tslot < FT_SIZE_SLOTS {
                                    tckpt = crate::cl::tage_v2::pure::checkpoint_terminal(tckpt, tage_res_a.slots[tslot]);
                                }
                            }
                            self.cpred_chkpt_write[l2_port].call((ckpt_idx.unwrap(), w.history_image, Some(tckpt)));
                            None
                        } else {
                            Some(self.cpred_l2_chkpt_alloc[l2_port].call(CPredChkptAllocReq { ghr: w.history_image }))
                        };
                        ANBRow {
                            valid: true, tid, ckpt_idx, l2_ckpt_idx, ras_ck: None, ind_ck: None,
                            ft_wbase: w.window_base, ft_bitmap: w.member_prefix, sat_bitmap: sat_a, next: None,
                        }
                    } else {
                        let mut r = rows[row_idx_a];
                        r.ft_wbase = w.window_base;
                        r.ft_bitmap = w.member_prefix;
                        r.sat_bitmap = sat_a;
                        r
                    };
                    let mut cond_a = w.conditional_mask;
                    while cond_a != 0 {
                        let slot = cond_a.trailing_zeros();
                        if self.cpred_advance_front[l2_port].rdy() {
                            self.cpred_advance_front[l2_port].call(CPredUpdateHistReqV2 {
                                taken_bit: w.taken_mask.wrapping_shr(slot) & 1 != 0,
                            });
                        }
                        cond_a &= cond_a.wrapping_sub(1);
                    }
                    if w.terminal_is_call && w.provisional.terminal_idx >= 0 {
                        let key_a = w
                            .window_base
                            .wrapping_add((w.provisional.terminal_idx as u64).wrapping_mul(2));
                        let pr = self.ras_push.call(RASPushReq {
                            valid: true,
                            tid,
                            return_addr: key_a.wrapping_add(2),
                        });
                        row_a.ras_ck = Some(pr.bb_idx);
                        if self.ras_finalize_pending[l2_port].rdy() {
                            self.ras_finalize_pending[l2_port].call(RasPendingFinalizeReq {
                                tid,
                                token: FtToken {
                                    valid: true,
                                    tid: tid as u8,
                                    slot: due.in_flight_id as u8,
                                    offset: 0,
                                    gen: 1,
                                },
                            });
                        }
                    }
                    if need_alloc_a {
                        rows[row_idx_a] = row_a;
                        if let Some(old_tail) = tail[tid] {
                            rows[old_tail].next = Some(row_idx_a);
                        } else {
                            head[tid] = Some(row_idx_a);
                        }
                        tail[tid] = Some(row_idx_a);
                        count[tid] = count[tid].wrapping_add(1);
                        total_used = total_used.wrapping_add(1);
                    } else {
                        let old_next = rows[row_idx_a].next;
                        let mut ra2 = row_a;
                        ra2.next = old_next;
                        rows[row_idx_a] = ra2;
                    }
                    cur_bb[tid] = Some(row_idx_a);
                    anb_armed[tid] = w.slots_valid != 0;
                    perf_pred = perf_pred.wrapping_add(1);
                    if tage_enabled && self.tage_finalize_path[l2_port].rdy() {
                        self.tage_finalize_path[l2_port].call(pure::build_tage_finalize_path(
                            w.window_base,
                            w.conditional_mask,
                        ));
                    }
                    let l2_a_triple = vet_a_opt.map(|v| v.triple);
                    if b_mismatch {
                        let vb = vet_b_opt.unwrap();
                        self.btb_fill[l2_port].call(wb.l2_window);
                        let mut fill_mask = vb.counter_fill_slots;
                        while fill_mask != 0 {
                            let slot = fill_mask.trailing_zeros() as usize;
                            let key = wb.window_base.wrapping_add((slot as u64).wrapping_mul(2));
                            if self.cpred_fill[l2_port].rdy() {
                                self.cpred_fill[l2_port].call(CPredFillReqV2 {
                                    key,
                                    value: l2_counters_b.counters[slot],
                                    ghr: wb.history_image,
                                });
                            }
                            fill_mask &= fill_mask.wrapping_sub(1);
                        }
                        self.cpred_retry_restore[l2_port].call(());
                        if tage_enabled {
                            if self.tage_flush_pipeline[l2_port].rdy() {
                                self.tage_flush_pipeline[l2_port].call(());
                            }
                            if self.tage_retry_path[l2_port].rdy() {
                                self.tage_retry_path[l2_port].call(());
                            }
                        }
                        if self.ras_cancel_pending[l2_port].rdy() {
                            self.ras_cancel_pending[l2_port].call(RasPendingCancelReq {
                                tid,
                                token: FT_TOKEN_EMPTY,
                                inclusive: true,
                            });
                        }
                        let a_hist = pure::pair_fin_from_window(pair_hist[tid].start_pc, &w);
                        let (_, fb_bad) = pure::build_pair_learn_and_train(tid, a_hist, &wb, false);
                        if fb_bad.valid && self.pair_pred_train[l2_port].rdy() {
                            self.pair_pred_train[l2_port].call(fb_bad);
                        }
                        if self.pair_btb_invalidate[l2_port].rdy() {
                            self.pair_btb_invalidate[l2_port].call(());
                        }
                        pair_hist[tid] = a_hist;
                        self.l2_transport_finalize_a_retry_b[l2_port]
                            .call((tid, due.in_flight_id, row_idx_a, l2_a_triple, vb.triple));
                        l2_inflight[tid] = 0;
                        l2_stalled[tid] = false;
                        retried[tid] = true;
                    } else {
                        // Finalize lane B
                        if vet_b_opt.is_some() && !wb.l1_hit && self.btb_fill[l2_port].rdy() {
                            self.btb_fill[l2_port].call(wb.l2_window);
                            l2_capacity_refills = l2_capacity_refills.wrapping_add(1);
                        }
                        let sat_b = match vet_b_opt {
                            Some(vb) => vb.merged_sat_bitmap,
                            None => wb.sat_bitmap,
                        };
                        let row_idx_b = if need_alloc_b {
                            if need_alloc_a { free_b.unwrap() } else { free_a.unwrap() }
                        } else {
                            row_idx_a
                        };
                        let mut row_b = if need_alloc_b {
                            let ckpt_idx = Some(self.cpred_chkpt_alloc.call(CPredChkptAllocReq { ghr: wb.history_image }));
                            ckpt_allocs_this_cycle = ckpt_allocs_this_cycle.wrapping_add(1);
                            let l2_ckpt_idx = if tage_enabled {
                                let mut tckpt = crate::cl::tage_v2::pure::checkpoint_alloc(p_after_a, wb.history_image as u32);
                                if vet_b_opt.is_some() && wb.provisional.terminal_idx >= 0 {
                                    let tslot = wb.provisional.terminal_idx as usize;
                                    if tslot < FT_SIZE_SLOTS {
                                        tckpt = crate::cl::tage_v2::pure::checkpoint_terminal(tckpt, tage_res_b.slots[tslot]);
                                    }
                                }
                                self.cpred_chkpt_write[l2_port].call((ckpt_idx.unwrap(), wb.history_image, Some(tckpt)));
                                None
                            } else {
                                Some(self.cpred_l2_chkpt_alloc[l2_port].call(CPredChkptAllocReq { ghr: wb.history_image }))
                            };
                            ANBRow {
                                valid: true, tid, ckpt_idx, l2_ckpt_idx, ras_ck: None, ind_ck: None,
                                ft_wbase: wb.window_base, ft_bitmap: wb.member_prefix, sat_bitmap: sat_b, next: None,
                            }
                        } else {
                            let mut r = rows[row_idx_b];
                            r.ft_wbase = wb.window_base;
                            r.ft_bitmap = wb.member_prefix;
                            r.sat_bitmap = sat_b;
                            r
                        };
                        let mut cond_b = wb.conditional_mask;
                        while cond_b != 0 {
                            let slot = cond_b.trailing_zeros();
                            if self.cpred_advance_front[l2_port].rdy() {
                                self.cpred_advance_front[l2_port].call(CPredUpdateHistReqV2 {
                                    taken_bit: wb.taken_mask.wrapping_shr(slot) & 1 != 0,
                                });
                            }
                            cond_b &= cond_b.wrapping_sub(1);
                        }
                        if wb.terminal_is_call && wb.provisional.terminal_idx >= 0 {
                            let key_b = wb
                                .window_base
                                .wrapping_add((wb.provisional.terminal_idx as u64).wrapping_mul(2));
                            let pr = self.ras_push.call(RASPushReq {
                                valid: true,
                                tid,
                                return_addr: key_b.wrapping_add(2),
                            });
                            row_b.ras_ck = Some(pr.bb_idx);
                            if self.ras_finalize_pending[l2_port].rdy() {
                                self.ras_finalize_pending[l2_port].call(RasPendingFinalizeReq {
                                    tid,
                                    token: FtToken {
                                        valid: true,
                                        tid: tid as u8,
                                        slot: due.in_flight_id as u8,
                                        offset: 1,
                                        gen: 1,
                                    },
                                });
                            }
                        }
                        if need_alloc_b {
                            rows[row_idx_b] = row_b;
                            if let Some(old_tail) = tail[tid] {
                                rows[old_tail].next = Some(row_idx_b);
                            } else {
                                head[tid] = Some(row_idx_b);
                            }
                            tail[tid] = Some(row_idx_b);
                            count[tid] = count[tid].wrapping_add(1);
                            total_used = total_used.wrapping_add(1);
                        } else {
                            let old_next = rows[row_idx_b].next;
                            let mut rb2 = row_b;
                            rb2.next = old_next;
                            rows[row_idx_b] = rb2;
                        }
                        cur_bb[tid] = Some(row_idx_b);
                        anb_armed[tid] = wb.slots_valid != 0;
                        perf_pred = perf_pred.wrapping_add(1);
                        if tage_enabled && self.tage_finalize_path[l2_port].rdy() {
                            self.tage_finalize_path[l2_port].call(pure::build_tage_finalize_path(
                                wb.window_base,
                                wb.conditional_mask,
                            ));
                        }
                        let (learn_a, fb_a) = pure::build_pair_learn_and_train(tid, pair_hist[tid], &w, true);
                        if let Some(la) = learn_a {
                            if self.pair_btb_learn[l2_port].rdy() {
                                self.pair_btb_learn[l2_port].call(la);
                            }
                        }
                        if fb_a.valid && self.pair_pred_train[l2_port].rdy() {
                            self.pair_pred_train[l2_port].call(fb_a);
                        }
                        let a_hist = pure::pair_fin_from_window(pair_hist[tid].start_pc, &w);
                        let (learn_b, fb_b) = pure::build_pair_learn_and_train(tid, a_hist, &wb, true);
                        if let Some(lb) = learn_b {
                            if self.pair_btb_learn[l2_port].rdy() {
                                self.pair_btb_learn[l2_port].call(lb);
                            }
                        }
                        if fb_b.valid && self.pair_pred_train[l2_port].rdy() {
                            self.pair_pred_train[l2_port].call(fb_b);
                        }
                        pair_hist[tid] = pure::pair_fin_from_window(a_hist.start_pc, &wb);
                        let l2_b_triple = vet_b_opt.map(|v| v.triple);
                        self.l2_transport_finalize_pair[l2_port]
                            .call((tid, due.in_flight_id, row_idx_a, l2_a_triple, row_idx_b, l2_b_triple));
                        l2_inflight[tid] = l2_inflight[tid].wrapping_sub(1);
                        l2_stalled[tid] = false;
                    }
                    continue;
                }

                let need_alloc = anb_armed[tid] || cur_bb[tid].is_none();
                let mut free_row = None;
                if need_alloc && total_used < HIST_DEPTH {
                    let mut i = 0;
                    while i < HIST_DEPTH {
                        if !rows[i].valid {
                            free_row = Some(i);
                            break;
                        }
                        i += 1;
                    }
                }
                let pool_ready = if need_alloc {
                    free_row.is_some()
                        && self.cpred_chkpt_alloc.rdy()
                        && (if tage_enabled {
                            self.cpred_chkpt_write[l2_port].rdy()
                        } else {
                            self.cpred_l2_chkpt_alloc[l2_port].rdy()
                        })
                } else {
                    cur_bb[tid].is_some()
                };
                let need_ipred_fin = self.ipred_enabled
                    && w.selected_indirect
                    && w.provisional.terminal_idx >= 0
                    && !w.terminal_is_return;
                let ras_ready = (!w.terminal_is_call || self.ras_push.rdy())
                    && (!w.terminal_is_return || self.ras_pop.rdy())
                    && (!need_ipred_fin || (self.ipred_lookup.rdy() && self.ipred_spec_update.rdy()));

                if w.l2_window.count == 0 {
                    // L2 abstention: adopt provisional triple without L2 counter read or retry.
                    if !pool_ready
                        || !ras_ready
                        || (tage_enabled && !self.tage_window_result[l2_port].rdy())
                    {
                        l2_stalled[tid] = true;
                        continue;
                    }
                    if tage_enabled {
                        let _ = self.tage_window_result[l2_port].call(());
                    }
                    let row_idx = if need_alloc {
                        free_row.unwrap()
                    } else {
                        cur_bb[tid].unwrap()
                    };
                    let mut row = if need_alloc {
                        let ckpt_idx = Some(
                            self.cpred_chkpt_alloc
                                .call(CPredChkptAllocReq { ghr: w.history_image }),
                        );
                        let l2_ckpt_idx = if tage_enabled {
                            let (p, _) = self.tage_checkpoint_image[l2_port].call(());
                            let tckpt = crate::cl::tage_v2::pure::checkpoint_alloc(
                                p,
                                w.history_image as u32,
                            );
                            self.cpred_chkpt_write[l2_port].call((
                                ckpt_idx.unwrap(),
                                w.history_image,
                                Some(tckpt),
                            ));
                            None
                        } else {
                            Some(
                                self.cpred_l2_chkpt_alloc[l2_port]
                                    .call(CPredChkptAllocReq { ghr: w.history_image }),
                            )
                        };
                        ANBRow {
                            valid: true,
                            tid,
                            ckpt_idx,
                            l2_ckpt_idx,
                            ras_ck: None,
                            ind_ck: None,
                            ft_wbase: w.window_base,
                            ft_bitmap: w.member_prefix,
                            sat_bitmap: w.sat_bitmap,
                            next: None,
                        }
                    } else {
                        let mut r = rows[row_idx];
                        r.ft_wbase = w.window_base;
                        r.ft_bitmap = w.member_prefix;
                        r.sat_bitmap = w.sat_bitmap;
                        r
                    };

                    // Advance front GHR in program order.
                    let mut cond = w.conditional_mask;
                    while cond != 0 {
                        let slot = cond.trailing_zeros();
                        if self.cpred_advance_front[l2_port].rdy() {
                            self.cpred_advance_front[l2_port].call(CPredUpdateHistReqV2 {
                                taken_bit: w.taken_mask.wrapping_shr(slot) & 1 != 0,
                            });
                        }
                        cond &= cond.wrapping_sub(1);
                    }
                    if w.terminal_is_return {
                        let pr = self.ras_pop.call(RASPopReq { valid: true, tid });
                        row.ras_ck = Some(pr.bb_idx);
                        if self.ras_finalize_pending[l2_port].rdy() {
                            self.ras_finalize_pending[l2_port].call(RasPendingFinalizeReq {
                                tid,
                                token: FtToken {
                                    valid: true,
                                    tid: tid as u8,
                                    slot: due.in_flight_id as u8,
                                    offset: 0,
                                    gen: 1,
                                },
                            });
                        }
                    } else if w.terminal_is_call && w.provisional.terminal_idx >= 0 {
                        let key = w
                            .window_base
                            .wrapping_add((w.provisional.terminal_idx as u64).wrapping_mul(2));
                        let pr = self.ras_push.call(RASPushReq {
                            valid: true,
                            tid,
                            return_addr: key.wrapping_add(2),
                        });
                        row.ras_ck = Some(pr.bb_idx);
                        if self.ras_finalize_pending[l2_port].rdy() {
                            self.ras_finalize_pending[l2_port].call(RasPendingFinalizeReq {
                                tid,
                                token: FtToken {
                                    valid: true,
                                    tid: tid as u8,
                                    slot: due.in_flight_id as u8,
                                    offset: 0,
                                    gen: 1,
                                },
                            });
                        }
                    }
                    if need_ipred_fin {
                        let key = w
                            .window_base
                            .wrapping_add((w.provisional.terminal_idx as u64).wrapping_mul(2));
                        let ir = self.ipred_lookup.call(IPredLookupReq {
                            valid: true,
                            pc: key,
                            tid,
                        });
                        row.ind_ck = Some(ir.bb_idx);
                        if let Some(target) = w.provisional.target {
                            self.ipred_spec_update.call(IPredSpecUpdateReq {
                                valid: true,
                                pc: key,
                                tid,
                                taken: true,
                                target,
                                br_type: w.terminal_br_type,
                                bb_idx: ir.bb_idx,
                            });
                        }
                    }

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
                    anb_armed[tid] = w.slots_valid != 0;
                    perf_pred = perf_pred.wrapping_add(1);

                    if tage_enabled && self.tage_finalize_path[l2_port].rdy() {
                        self.tage_finalize_path[l2_port].call(pure::build_tage_finalize_path(
                            w.window_base,
                            w.conditional_mask,
                        ));
                    }
                    if PAIR_ENABLE {
                        let (learn_s, fb_s) = pure::build_pair_learn_and_train(tid, pair_hist[tid], &w, true);
                        if let Some(ls) = learn_s {
                            if self.pair_btb_learn[l2_port].rdy() {
                                self.pair_btb_learn[l2_port].call(ls);
                            }
                        }
                        if fb_s.valid && self.pair_pred_train[l2_port].rdy() {
                            self.pair_pred_train[l2_port].call(fb_s);
                        }
                        pair_hist[tid] = pure::pair_fin_from_window(pair_hist[tid].start_pc, &w);
                    }
                    self.l2_transport_finalize[l2_port]
                        .call((tid, due.in_flight_id, row_idx, None));
                    l2_inflight[tid] = l2_inflight[tid].wrapping_sub(1);
                    l2_stalled[tid] = false;
                } else {
                    let (l2_counters, tage_res) = if tage_enabled {
                        if !pool_ready
                            || !ras_ready
                            || !self.btb_fill[l2_port].rdy()
                            || !self.cpred_fill[l2_port].rdy()
                            || !self.tage_window_result[l2_port].rdy()
                        {
                            l2_stalled[tid] = true;
                            continue;
                        }
                        let res = match self.tage_window_result[l2_port].call(()) {
                            Some(r) => r,
                            None => TAGE_WINDOW_RESULT_EMPTY,
                        };
                        (pure::tage_result_to_window_resp(&res), res)
                    } else {
                        if !self.cpred_l2_window_at[l2_port].rdy() {
                            l2_stalled[tid] = true;
                            continue;
                        }
                        (
                            self.cpred_l2_window_at[l2_port].call(pure::build_cpred_window_req(
                                w.window_base,
                                w.history_image,
                            )),
                            TAGE_WINDOW_RESULT_EMPTY,
                        )
                    };
                    let vet = transport::pure::vet_l2(&w, &l2_counters, self.ipred_enabled)
                        .expect("nonempty L2 window must vet");
                    if vet.triple == w.provisional {
                        if !pool_ready || !ras_ready {
                            l2_stalled[tid] = true;
                            continue;
                        }
                        // Capacity-driven L1 BTB refill when L1 missed an L2-resident window.
                        if !w.l1_hit && self.btb_fill[l2_port].rdy() {
                            self.btb_fill[l2_port].call(w.l2_window);
                            l2_capacity_refills = l2_capacity_refills.wrapping_add(1);
                        }
                        let row_idx = if need_alloc {
                            free_row.unwrap()
                        } else {
                            cur_bb[tid].unwrap()
                        };
                        let mut row = if need_alloc {
                            let ckpt_idx = Some(
                                self.cpred_chkpt_alloc
                                    .call(CPredChkptAllocReq { ghr: w.history_image }),
                            );
                            let l2_ckpt_idx = if tage_enabled {
                                let (p, _) = self.tage_checkpoint_image[l2_port].call(());
                                let mut tckpt = crate::cl::tage_v2::pure::checkpoint_alloc(
                                    p,
                                    w.history_image as u32,
                                );
                                if w.provisional.terminal_idx >= 0 {
                                    let tslot = w.provisional.terminal_idx as usize;
                                    if tslot < FT_SIZE_SLOTS {
                                        tckpt = crate::cl::tage_v2::pure::checkpoint_terminal(
                                            tckpt,
                                            tage_res.slots[tslot],
                                        );
                                    }
                                }
                                self.cpred_chkpt_write[l2_port].call((
                                    ckpt_idx.unwrap(),
                                    w.history_image,
                                    Some(tckpt),
                                ));
                                None
                            } else {
                                Some(
                                    self.cpred_l2_chkpt_alloc[l2_port]
                                        .call(CPredChkptAllocReq { ghr: w.history_image }),
                                )
                            };
                            ANBRow {
                                valid: true,
                                tid,
                                ckpt_idx,
                                l2_ckpt_idx,
                                ras_ck: None,
                                ind_ck: None,
                                ft_wbase: w.window_base,
                                ft_bitmap: w.member_prefix,
                                sat_bitmap: vet.merged_sat_bitmap,
                                next: None,
                            }
                        } else {
                            let mut r = rows[row_idx];
                            r.ft_wbase = w.window_base;
                            r.ft_bitmap = w.member_prefix;
                            r.sat_bitmap = vet.merged_sat_bitmap;
                            r
                        };

                        let mut cond = w.conditional_mask;
                        while cond != 0 {
                            let slot = cond.trailing_zeros();
                            if self.cpred_advance_front[l2_port].rdy() {
                                self.cpred_advance_front[l2_port].call(CPredUpdateHistReqV2 {
                                    taken_bit: w.taken_mask.wrapping_shr(slot) & 1 != 0,
                                });
                            }
                            cond &= cond.wrapping_sub(1);
                        }
                        if w.terminal_is_return {
                            let pr = self.ras_pop.call(RASPopReq { valid: true, tid });
                            row.ras_ck = Some(pr.bb_idx);
                            if self.ras_finalize_pending[l2_port].rdy() {
                                self.ras_finalize_pending[l2_port].call(RasPendingFinalizeReq {
                                    tid,
                                    token: FtToken {
                                        valid: true,
                                        tid: tid as u8,
                                        slot: due.in_flight_id as u8,
                                        offset: 0,
                                        gen: 1,
                                    },
                                });
                            }
                        } else if w.terminal_is_call && w.provisional.terminal_idx >= 0 {
                            let key = w
                                .window_base
                                .wrapping_add((w.provisional.terminal_idx as u64).wrapping_mul(2));
                            let pr = self.ras_push.call(RASPushReq {
                                valid: true,
                                tid,
                                return_addr: key.wrapping_add(2),
                            });
                            row.ras_ck = Some(pr.bb_idx);
                            if self.ras_finalize_pending[l2_port].rdy() {
                                self.ras_finalize_pending[l2_port].call(RasPendingFinalizeReq {
                                    tid,
                                    token: FtToken {
                                        valid: true,
                                        tid: tid as u8,
                                        slot: due.in_flight_id as u8,
                                        offset: 0,
                                        gen: 1,
                                    },
                                });
                            }
                        }
                        if need_ipred_fin {
                            let key = w
                                .window_base
                                .wrapping_add((w.provisional.terminal_idx as u64).wrapping_mul(2));
                            let ir = self.ipred_lookup.call(IPredLookupReq {
                                valid: true,
                                pc: key,
                                tid,
                            });
                            row.ind_ck = Some(ir.bb_idx);
                            if let Some(target) = w.provisional.target {
                                self.ipred_spec_update.call(IPredSpecUpdateReq {
                                    valid: true,
                                    pc: key,
                                    tid,
                                    taken: true,
                                    target,
                                    br_type: w.terminal_br_type,
                                    bb_idx: ir.bb_idx,
                                });
                            }
                        }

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
                        anb_armed[tid] = w.slots_valid != 0;
                        perf_pred = perf_pred.wrapping_add(1);

                        if tage_enabled && self.tage_finalize_path[l2_port].rdy() {
                            self.tage_finalize_path[l2_port].call(pure::build_tage_finalize_path(
                                w.window_base,
                                w.conditional_mask,
                            ));
                        }
                    if PAIR_ENABLE {
                        let (learn_s, fb_s) = pure::build_pair_learn_and_train(tid, pair_hist[tid], &w, true);
                        if let Some(ls) = learn_s {
                            if self.pair_btb_learn[l2_port].rdy() {
                                self.pair_btb_learn[l2_port].call(ls);
                            }
                        }
                        if fb_s.valid && self.pair_pred_train[l2_port].rdy() {
                            self.pair_pred_train[l2_port].call(fb_s);
                        }
                        pair_hist[tid] = pure::pair_fin_from_window(pair_hist[tid].start_pc, &w);
                    }
                        self.l2_transport_finalize[l2_port]
                            .call((tid, due.in_flight_id, row_idx, Some(vet.triple)));
                        l2_inflight[tid] = l2_inflight[tid].wrapping_sub(1);
                        l2_stalled[tid] = false;
                    } else {
                        // Mismatch -> mandatory L1 BTB refill + L1 CPred counter fills + retry.
                        if !self.btb_fill[l2_port].rdy() || !self.cpred_fill[l2_port].rdy() {
                            l2_stalled[tid] = true;
                            continue;
                        }
                        self.btb_fill[l2_port].call(w.l2_window);
                        let mut fill_mask = vet.counter_fill_slots;
                        while fill_mask != 0 {
                            let slot = fill_mask.trailing_zeros() as usize;
                            let key = w
                                .window_base
                                .wrapping_add((slot as u64).wrapping_mul(2));
                            if self.cpred_fill[l2_port].rdy() {
                                self.cpred_fill[l2_port].call(CPredFillReqV2 {
                                    key,
                                    value: l2_counters.counters[slot],
                                    ghr: w.history_image,
                                });
                            }
                            fill_mask &= fill_mask.wrapping_sub(1);
                        }
                        self.cpred_retry_restore[l2_port].call(());
                        if tage_enabled {
                            if self.tage_flush_pipeline[l2_port].rdy() {
                                self.tage_flush_pipeline[l2_port].call(());
                            }
                            if self.tage_retry_path[l2_port].rdy() {
                                self.tage_retry_path[l2_port].call(());
                            }
                        }
                        if self.ras_cancel_pending[l2_port].rdy() {
                            self.ras_cancel_pending[l2_port].call(RasPendingCancelReq {
                                tid,
                                token: FT_TOKEN_EMPTY,
                                inclusive: true,
                            });
                        }
                        if PAIR_ENABLE && self.pair_btb_invalidate[l2_port].rdy() {
                            self.pair_btb_invalidate[l2_port].call(());
                        }
                        self.l2_transport_retry[l2_port]
                            .call((tid, due.in_flight_id, vet.triple));
                        l2_inflight[tid] = 0;
                        l2_stalled[tid] = false;
                        retried[tid] = true;
                    }
                }
            }

            // Stage 1 provisional predict (mutates lookahead GHR only; no row/ckpt/RAS alloc).
            if let Some(req) = self.pending_predict_accept.try_consume() {
                if req.valid && req.tid < NT {
                    let tid = req.tid;
                    let history_image = if self.cpred_curr_ghr.rdy() {
                        self.cpred_curr_ghr.call(tid)
                    } else {
                        0
                    };
                    let ras_fwd = self.ras_forward_return[l2_port].call(tid);
                    let saved_tos = if ras_fwd.valid {
                        Some(ras_fwd.target)
                    } else {
                        None
                    };
                    let lookup_resp = self
                        .cpred_batch_lookup
                        .call(pure::build_cpred_lookup(req.window_base));
                    let l1_window = self.btb_window_req.call(BTBFixedWindowReq {
                        start_pc: req.start_pc,
                        suppress_start: req.suppress_start,
                    });
                    let l2_window = self.btb_l2_window_req[l2_port].call(BTBWindowReq {
                        start_pc: req.start_pc,
                        tid,
                    });
                    let selection = pure::select_slots(&l1_window, lookup_resp);
                    let terminal_idx = selection.terminal_idx;

                    if !voided[tid] && !retried[tid] {
                        let mut cond = selection.conditional_mask;
                        while cond != 0 {
                            let slot = cond.trailing_zeros();
                            if self.cpred_update_hist.rdy() {
                                self.cpred_update_hist.call(CPredUpdateHistReqV2 {
                                    taken_bit: selection.taken_mask.wrapping_shr(slot) & 1 != 0,
                                });
                            }
                            cond &= cond.wrapping_sub(1);
                        }
                    }

                    let mut provisional = TerminalTriple {
                        terminal_idx: -1,
                        end_pc: req.window_base.wrapping_add(FT_SIZE as u64),
                        target: None,
                    };
                    let mut selected_indirect = false;
                    let mut terminal_is_call = false;
                    let mut terminal_is_return = false;
                    let mut terminal_br_type = BranchType::NoBranch;
                    if terminal_idx >= 0 {
                        let slot = terminal_idx as usize;
                        let rec = l1_window.records[slot];
                        let key = req.window_base.wrapping_add((slot as u64).wrapping_mul(2));
                        let is_return = rec.is_return || rec.br_type == BranchType::Return;
                        let is_indirect =
                            rec.is_indirect || pure::is_indirect_class(rec.br_type);
                        let is_call = rec.is_call
                            || rec.br_type == BranchType::CallDirect
                            || rec.br_type == BranchType::CallIndirect;
                        selected_indirect = is_indirect;
                        let target = if is_return {
                            saved_tos
                        } else if is_indirect
                            && self.ipred_enabled
                            && self.ipred_peek_lookup[l2_port].rdy()
                        {
                            let ir = self.ipred_peek_lookup[l2_port].call(IPredLookupReq {
                                valid: true,
                                pc: key,
                                tid,
                            });
                            if ir.hit {
                                Some(ir.target)
                            } else {
                                None
                            }
                        } else if crate::cl::btb_bank_v2::pure::wants_slot(
                            rec.br_type,
                            rec.is_call,
                            rec.is_return,
                            rec.is_indirect,
                        ) {
                            Some(rec.target)
                        } else {
                            None
                        };
                        if target.is_some() {
                            provisional = TerminalTriple {
                                terminal_idx,
                                end_pc: key.wrapping_add(2),
                                target,
                            };
                            terminal_is_call = is_call;
                            terminal_is_return = is_return;
                            terminal_br_type = rec.br_type;
                        }
                    }

                    let stage1 = StageOneWindow {
                        tid,
                        start_pc: req.start_pc,
                        window_base: req.window_base,
                        suppress_start: req.suppress_start,
                        history_image,
                        saved_tos,
                        selected_slot: provisional.terminal_idx,
                        selected_indirect,
                        provisional,
                        l1_hit: l1_window.hit,
                        slots_valid: l1_window.slots_valid,
                        member_prefix: selection.member_prefix,
                        conditional_mask: selection.conditional_mask,
                        taken_mask: selection.taken_mask,
                        sat_bitmap: selection.sat_bitmap,
                        terminal_is_call,
                        terminal_is_return,
                        terminal_br_type,
                        l2_window,
                    };
                    if PAIR_ENABLE {
                        let ghr_after_a = pure::advance_ghr(
                            history_image,
                            selection.conditional_mask,
                            selection.taken_mask,
                            self.ghr_mask,
                        );
                        let a_is_direct_call = terminal_is_call
                            && !selected_indirect
                            && terminal_br_type == BranchType::CallDirect;
                        let can_pair_b = !req.suppress_start
                            && !terminal_is_return
                            && !selected_indirect
                            && (!terminal_is_call || a_is_direct_call);
                        let mut stage1_b_opt: Option<StageOneWindow> = None;
                        if can_pair_b {
                            let next_pc_a = pure::next_window_pc(provisional);
                            let btb_cand = self.pair_btb_check[l2_port].call(PairedBtbLookupReq {
                                valid: true,
                                tid,
                                a_start: req.start_pc,
                                a_target: next_pc_a,
                                a_member_mask: selection.member_prefix,
                                is_split: false,
                            });
                            if btb_cand.candidate_hit {
                                let pp_dec = self.pair_pred_query[l2_port].call(PairPredictQuery {
                                    valid: true,
                                    tid,
                                    a_start: req.start_pc,
                                    a_target: next_pc_a,
                                    a_target_valid: true,
                                    a_member_mask: selection.member_prefix,
                                    pre_a_ghr: history_image,
                                    is_replay: req.suppress_start,
                                    desc: btb_cand.desc,
                                });
                                if pp_dec.admit_b {
                                    let l2_win_b = self.btb_l2_window_peek[l2_port].call(btb_cand.desc.b_start);
                                    let sb = pure::build_stage1_b_from_pair(
                                        tid,
                                        btb_cand.desc,
                                        pp_dec,
                                        ghr_after_a,
                                        saved_tos,
                                        l2_win_b,
                                    );
                                    if !voided[tid] && !retried[tid] {
                                        let mut cond_b = sb.conditional_mask;
                                        while cond_b != 0 {
                                            let slot = cond_b.trailing_zeros();
                                            if self.cpred_update_hist.rdy() {
                                                self.cpred_update_hist.call(CPredUpdateHistReqV2 {
                                                    taken_bit: sb.taken_mask.wrapping_shr(slot) & 1 != 0,
                                                });
                                            }
                                            cond_b &= cond_b.wrapping_sub(1);
                                        }
                                    }
                                    stage1_b_opt = Some(sb);
                                }
                            }
                        }
                        if !voided[tid] && !retried[tid] && self.pair_btb_stage[l2_port].rdy() {
                            let next_leader = match stage1_b_opt {
                                Some(sb) => sb.start_pc,
                                None => req.start_pc,
                            };
                            self.pair_btb_stage[l2_port].call(next_leader);
                        }
                        if tage_enabled && !voided[tid] && !retried[tid]
                            && self.tage_window_at[l2_port].rdy()
                        {
                            let (bv, bw, bcm, bghr) = match stage1_b_opt {
                                Some(sb) => (true, sb.window_base, sb.conditional_mask, sb.history_image),
                                None => (false, 0, 0, 0),
                            };
                            self.tage_window_at[l2_port].call(pure::build_tage_window_req_pair(
                                req.window_base,
                                selection.conditional_mask,
                                history_image,
                                bv,
                                bw,
                                bcm,
                                bghr,
                            ));
                        }
                        let prov_pair = self.l2_transport_accept_pair[l2_port].call((stage1, stage1_b_opt));
                        if !voided[tid] && !retried[tid] {
                            l2_inflight[tid] = l2_inflight[tid].wrapping_add(1);
                            if (terminal_is_call || terminal_is_return)
                                && self.ras_enqueue_pending[l2_port].rdy()
                            {
                                let kind_a = if terminal_is_return {
                                    RasPendingKind::Return
                                } else if selected_indirect || terminal_br_type != BranchType::CallDirect {
                                    RasPendingKind::IndirectCall
                                } else {
                                    RasPendingKind::DirectCall
                                };
                                self.ras_enqueue_pending[l2_port].call(RasPendingEffect {
                                    valid: true,
                                    tid,
                                    token: FtToken {
                                        valid: true,
                                        tid: tid as u8,
                                        slot: prov_pair.a.in_flight_id as u8,
                                        offset: 0,
                                        gen: 1,
                                    },
                                    kind: kind_a,
                                    return_addr: provisional.end_pc,
                                });
                            }
                            if let Some(sb) = stage1_b_opt {
                                if sb.terminal_is_call && self.ras_enqueue_pending[l2_port].rdy() {
                                    self.ras_enqueue_pending[l2_port].call(RasPendingEffect {
                                        valid: true,
                                        tid,
                                        token: FtToken {
                                            valid: true,
                                            tid: tid as u8,
                                            slot: prov_pair.a.in_flight_id as u8,
                                            offset: 1,
                                            gen: 1,
                                        },
                                        kind: RasPendingKind::DirectCall,
                                        return_addr: sb.provisional.end_pc,
                                    });
                                }
                            }
                        }
                        self.predict_provisional_pair[l2_port].call((tid, prov_pair));
                    } else {
                        if tage_enabled && !voided[tid] && !retried[tid]
                            && self.tage_window_at[l2_port].rdy()
                        {
                            self.tage_window_at[l2_port].call(pure::build_tage_window_req(
                                req.window_base,
                                selection.conditional_mask,
                                history_image,
                            ));
                        }
                        let prov = self.l2_transport_accept[l2_port].call(stage1);
                        if !voided[tid] && !retried[tid] {
                            l2_inflight[tid] = l2_inflight[tid].wrapping_add(1);
                            if (terminal_is_call || terminal_is_return)
                                && self.ras_enqueue_pending[l2_port].rdy()
                            {
                                let kind_a = if terminal_is_return {
                                    RasPendingKind::Return
                                } else if selected_indirect || terminal_br_type != BranchType::CallDirect {
                                    RasPendingKind::IndirectCall
                                } else {
                                    RasPendingKind::DirectCall
                                };
                                self.ras_enqueue_pending[l2_port].call(RasPendingEffect {
                                    valid: true,
                                    tid,
                                    token: FtToken {
                                        valid: true,
                                        tid: tid as u8,
                                        slot: prov.in_flight_id as u8,
                                        offset: 0,
                                        gen: 1,
                                    },
                                    kind: kind_a,
                                    return_addr: provisional.end_pc,
                                });
                            }
                        }
                        self.predict_provisional[l2_port].call((tid, prov));
                    }
                }
            }
        } else if let Some(req) = self.pending_predict_req.try_consume() {
            // 3B. One-cycle Combined-FT prediction (§3.1).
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
                            l2_ckpt_idx: None,
                            ras_ck: None,
                            ind_ck: None,
                            ft_wbase: req.window_base,
                            ft_bitmap: 0,
                            sat_bitmap: 0,
                            next: None,
                        }
                    } else {
                        let mut r = rows[row_idx];
                        if let Some(ck) = r.ckpt_idx {
                            if self.cpred_chkpt_ghr.rdy() && self.cpred_curr_ghr.rdy() {
                                if let Some(ck_ghr) = self.cpred_chkpt_ghr.call((tid, ck)) {
                                    let live = self.cpred_curr_ghr.call(tid) & self.ghr_mask;
                                    if (ck_ghr & self.ghr_mask) != live {
                                        i1_violation = i1_violation.wrapping_add(1);
                                    }
                                }
                            }
                        }
                        r.ft_wbase = req.window_base;
                        r
                    };

                    // Both read addresses are available from the request. The
                    // counter read covers every slot before BTB membership is applied.
                    let lookup_resp = self
                        .cpred_batch_lookup
                        .call(pure::build_cpred_lookup(req.window_base));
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
                            rec.br_type,
                            rec.is_call,
                            rec.is_return,
                            rec.is_indirect,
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
            ftq_full,
            l2_inflight,
            l2_stalled,
            pair_hist,
            perf_predicts: perf_pred,
            perf_squashes: perf_sq,
            perf_updates: perf_upd,
            counter_refusals,
            install_refusals,
            l2_counter_refusals,
            l2_install_refusals,
            l2_capacity_refills,
            i1_violation,
            release_accounting_mismatch,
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
            self.state_ftq_full = d.ftq_full;
            self.state_l2_inflight = d.l2_inflight;
            self.state_l2_stalled = d.l2_stalled;
            self.state_pair_hist = d.pair_hist;
            probe!(self.state_perf_predicts += d.perf_predicts);
            probe!(self.state_perf_squashes += d.perf_squashes);
            probe!(self.state_perf_updates += d.perf_updates);
            probe!(self.state_perf_counter_refusals += d.counter_refusals);
            probe!(self.state_perf_install_refusals += d.install_refusals);
            probe!(self.state_perf_l2_counter_refusals += d.l2_counter_refusals);
            probe!(self.state_perf_l2_install_refusals += d.l2_install_refusals);
            probe!(self.state_perf_l2_capacity_refills += d.l2_capacity_refills);
            probe!(self.state_i1_violation += d.i1_violation);
            probe!(self.state_release_accounting_mismatch += d.release_accounting_mismatch);
        }
    }
}

// ---- Phase 2A: Early-Mode Paired BPU Control (BPredUnitv2 §§4.6a, 6.6a–b) ----
// Sequences S1 candidate checks, S3 raw / S4 SC terminal re-selection,
// suffix override/retry arbitration (A override beats B retry; SC reversal
// never revives killed tokens; correction adding a 2nd call retries B alone),
// and S5 BB-row/checkpoint allocation (reuse open row vs 2 distinct rows vs
// A-only finalize when only 1 resource remains; independent of FTQ fullness).

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct BpuEarlyLaneStage {
    pub valid: bool,
    pub killed: bool,
    pub token: crate::cl::types::FtToken,
    pub start_pc: u64,
    pub end_pc: u64,
    pub target: u64,
    pub target_valid: bool,
    pub is_call: bool,
    pub ends_bb: bool,
    pub evidence_complete: bool,
    pub pred_mismatch: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct BpuEarlyGroupInput {
    pub valid: bool,
    pub tid: usize,
    pub stage: u8, // 3 (S3 raw), 4 (S4 SC), 5 (S5 finalize)
    pub lane_a: BpuEarlyLaneStage,
    pub lane_b: BpuEarlyLaneStage,
    pub free_bb_rows: usize,
    pub open_row_idx: Option<u16>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct BpuEarlyStepOutput {
    pub valid: bool,
    pub override_a: bool,
    pub retry_a: bool,
    pub retry_b_alone: bool,
    pub confirmed_count: u8,
    pub confirmed_tokens: [crate::cl::types::FtToken; 2],
    pub confirmed_rows: [u16; 2],
    pub held_b: bool,
    pub rows_allocated: u8,
}

const BPU_EARLY_TOK_EMPTY: crate::cl::types::FtToken = crate::cl::types::FT_TOKEN_EMPTY;
const BPU_EARLY_OUT_EMPTY: BpuEarlyStepOutput = BpuEarlyStepOutput {
    valid: false,
    override_a: false,
    retry_a: false,
    retry_b_alone: false,
    confirmed_count: 0,
    confirmed_tokens: [BPU_EARLY_TOK_EMPTY; 2],
    confirmed_rows: [0; 2],
    held_b: false,
    rows_allocated: 0,
};

#[cl_component]
pub struct BpuEarlyPairedCtrlCL<const NT: usize = MAX_THREADS> {
    #[state(default = [0; NT])]
    pub next_row_id: [u16; NT],
    #[state(default = [None; NT])]
    pub open_row: [Option<u16>; NT],
    #[state(default = [false; NT])]
    pub b_killed_at_s3: [bool; NT],
    #[state(default = [false; NT])]
    pub b_held_for_s5: [bool; NT],
    #[state(default = [BPU_EARLY_TOK_EMPTY; NT])]
    pub held_b_token: [crate::cl::types::FtToken; NT],
    #[state(default = [BPU_EARLY_OUT_EMPTY; NT])]
    pub last_out: [BpuEarlyStepOutput; NT],

    #[probe(state, layer = "perf", default = 0)]
    pub perf_s5_confirm_pairs: ratchet::ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_s5_confirm_a_only: ratchet::ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_b_retries: ratchet::ProbeState<u64>,

    #[pending(vis = bypass)]
    pending_step: ratchet::Pending<BpuEarlyGroupInput>,
    #[pending(vis = bypass)]
    pending_reset: ratchet::Pending<usize>,
}

impl<const NT: usize> BpuEarlyPairedCtrlCL<NT> {
    pub fn construct() -> Self {
        assert!(NT >= 1 && NT.is_power_of_two());
        Self::cl_new()
    }
}

#[cl_impl]
impl<const NT: usize> BpuEarlyPairedCtrlCL<NT> {
    #[callee(vis = bypass)]
    pub fn step_group(&mut self, inp: BpuEarlyGroupInput) {
        if inp.valid {
            self.pending_step.set(inp);
        }
    }

    #[callee(vis = bypass)]
    pub fn reset_thread(&mut self, tid: usize) {
        self.pending_reset.set(tid);
    }

    #[commit]
    pub fn apply(&mut self) {
        let mut ti = 0usize;
        while ti < NT {
            self.last_out[ti] = BpuEarlyStepOutput {
                valid: false,
                override_a: false,
                retry_a: false,
                retry_b_alone: false,
                confirmed_count: 0,
                confirmed_tokens: [crate::cl::types::FT_TOKEN_EMPTY; 2],
                confirmed_rows: [0; 2],
                held_b: false,
                rows_allocated: 0,
            };
            ti = ti.wrapping_add(1);
        }

        if let Some(rt) = self.pending_reset.try_consume() {
            let t = rt % NT;
            self.open_row[t] = None;
            self.b_killed_at_s3[t] = false;
            self.b_held_for_s5[t] = false;
            self.held_b_token[t] = crate::cl::types::FT_TOKEN_EMPTY;
            let _ = self.pending_step.try_consume();
            return;
        }

        if let Some(inp) = self.pending_step.try_consume() {
            let t = inp.tid % NT;
            let mut out = self.last_out[t];
            out.valid = true;

            // S3 / S4 validation stages.
            if inp.stage == 3 || inp.stage == 4 {
                let a = inp.lane_a;
                let mut b = inp.lane_b;
                // SC reversal at S4 NEVER revives a token killed at S3 (BPredUnitv2 §6.6a).
                if inp.stage == 4 && self.b_killed_at_s3[t] {
                    b.valid = false;
                    b.killed = true;
                }

                // A change takes priority over B retry!
                if a.valid && (!a.evidence_complete || a.pred_mismatch) {
                    if !a.evidence_complete {
                        out.retry_a = true;
                    } else {
                        out.override_a = true;
                    }
                    if inp.stage == 3 {
                        self.b_killed_at_s3[t] = true;
                    }
                    self.last_out[t] = out;
                    return;
                }

                // Correction adding a second call or incomplete B => retry B alone, retain A!
                if b.valid && !b.killed {
                    let two_calls = a.valid && a.is_call && b.is_call;
                    if two_calls || !b.evidence_complete || b.pred_mismatch {
                        out.retry_b_alone = true;
                        if inp.stage == 3 {
                            self.b_killed_at_s3[t] = true;
                        }
                        probe!(self.perf_b_retries += 1);
                    }
                }
                if inp.stage == 4 {
                    self.b_killed_at_s3[t] = false;
                }
                self.last_out[t] = out;
                return;
            }

            // S5 finalize & BB row allocation (never gated by FTQ fullness).
            if inp.stage == 5 {
                let mut free_rows = inp.free_bb_rows;
                let mut cur_open = if inp.open_row_idx.is_some() {
                    inp.open_row_idx
                } else {
                    self.open_row[t]
                };

                // Lane A finalize first.
                let mut a_done = false;
                if inp.lane_a.valid && !inp.lane_a.killed {
                    let row_a = if let Some(orow) = cur_open {
                        Some(orow)
                    } else if free_rows > 0 {
                        free_rows = free_rows.wrapping_sub(1);
                        let rid = self.next_row_id[t];
                        self.next_row_id[t] = rid.wrapping_add(1);
                        out.rows_allocated = out.rows_allocated.wrapping_add(1);
                        Some(rid)
                    } else {
                        None
                    };
                    if let Some(ra) = row_a {
                        a_done = true;
                        out.confirmed_tokens[out.confirmed_count as usize] = inp.lane_a.token;
                        out.confirmed_rows[out.confirmed_count as usize] = ra;
                        out.confirmed_count = out.confirmed_count.wrapping_add(1);
                        cur_open = if inp.lane_a.ends_bb { None } else { Some(ra) };
                    }
                }

                // Lane B finalize only if A succeeded (or A was already drained & B was held).
                let b_eligible = inp.lane_b.valid
                    && !inp.lane_b.killed
                    && (a_done || !inp.lane_a.valid);
                if b_eligible {
                    let row_b = if let Some(orow) = cur_open {
                        Some(orow)
                    } else if free_rows > 0 {
                        let rid = self.next_row_id[t];
                        self.next_row_id[t] = rid.wrapping_add(1);
                        out.rows_allocated = out.rows_allocated.wrapping_add(1);
                        Some(rid)
                    } else {
                        None
                    };
                    if let Some(rb) = row_b {
                        out.confirmed_tokens[out.confirmed_count as usize] = inp.lane_b.token;
                        out.confirmed_rows[out.confirmed_count as usize] = rb;
                        out.confirmed_count = out.confirmed_count.wrapping_add(1);
                        cur_open = if inp.lane_b.ends_bb { None } else { Some(rb) };
                        self.b_held_for_s5[t] = false;
                        self.held_b_token[t] = crate::cl::types::FT_TOKEN_EMPTY;
                        if out.confirmed_count == 2 {
                            probe!(self.perf_s5_confirm_pairs += 1);
                        }
                    } else {
                        // Only 1 row available: A confirmed, hold B alone without repeating A!
                        out.held_b = true;
                        self.b_held_for_s5[t] = true;
                        self.held_b_token[t] = inp.lane_b.token;
                        if out.confirmed_count == 1 {
                            probe!(self.perf_s5_confirm_a_only += 1);
                        }
                    }
                }
                self.open_row[t] = cur_open;
                self.last_out[t] = out;
            }
        }
    }
}
