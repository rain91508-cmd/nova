//! Pair prediction decisions (BPredUnitv2 §6.6b, BTBv2 §4.2a).
//!
//! Phase 1C standalone hardware block (`PairPredictCL`):
//! - Evaluates whether a registered BTB pair descriptor can be admitted as lane B
//!   alongside lane A at S1 without delaying or retrying A.
//! - Uses pre-A GHR to index the 2-bit pair confidence table (requires score == 3).
//! - Forms post-A GHR in parallel from the hinted A prefix and indexes a separate
//!   2-bit B conditional direction table (requires strong 0 or 3 when B is conditional).
//! - Enforces valid targets, complete non-taken tails, `MaxWidth` instruction cap,
//!   and direct x1/x5 call eligibility (at most one direct call across A + B).
//! - Trains strictly from resolved evidence (including suppressed attempts when A
//!   survives), rejecting stale owner/generation and squashed feedback.

use crate::cl::params::MAX_THREADS;
use crate::cl::types::{BranchType, BtbOwnerRef, BTB_OWNER_REF_EMPTY};
use ratchet::{cl_component, cl_impl, probe, ClTrace, Pending, PendingBatch, ProbeState};

pub const PAIR_CONF_ENTRIES: usize = 512;
pub const PAIR_BDIR_ENTRIES: usize = 512;

/// Registered BTB pair descriptor supplied from the earlier group leader (BTBv2 §4.2a).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairDescriptor {
    pub valid: bool,
    pub tid: usize,
    pub owner: BtbOwnerRef,
    pub expected_a_start: u64,
    pub expected_a_target: u64,
    /// Complete predicted A member slot mask (last-halfword keys).
    pub a_member_mask: u16,
    /// Hinted A conditional outcomes (in member order) for parallel post-A GHR build.
    pub a_cond_count: u8,
    pub a_cond_taken_bits: u16,
    pub a_has_direct_call: bool,
    pub b_start: u64,
    pub b_has_cond: bool,
    pub b_cond_key: u64,
    pub b_taken_target: u64,
    pub b_taken_target_valid: bool,
    /// Complete non-taken tail through a direct terminal or window boundary.
    pub b_nontaken_tail_complete: bool,
    pub b_has_direct_call: bool,
    pub b_has_forbidden_ctrl: bool, // return, indirect, split, or replay
    pub group_inst_count: u8,
    pub b_term_slot: i8,
    pub b_end_pc: u64,
    pub b_slots_valid: u16,
    pub b_member_prefix: u16,
    pub b_conditional_mask: u16,
    pub b_br_type: BranchType,
}

pub const PAIR_DESCRIPTOR_EMPTY: PairDescriptor = PairDescriptor {
    valid: false,
    tid: 0,
    owner: BTB_OWNER_REF_EMPTY,
    expected_a_start: 0,
    expected_a_target: 0,
    a_member_mask: 0,
    a_cond_count: 0,
    a_cond_taken_bits: 0,
    a_has_direct_call: false,
    b_start: 0,
    b_has_cond: false,
    b_cond_key: 0,
    b_taken_target: 0,
    b_taken_target_valid: false,
    b_nontaken_tail_complete: false,
    b_has_direct_call: false,
    b_has_forbidden_ctrl: false,
    group_inst_count: 0,
    b_term_slot: -1,
    b_end_pc: 0,
    b_slots_valid: 0,
    b_member_prefix: 0,
    b_conditional_mask: 0,
    b_br_type: BranchType::NoBranch,
};

/// S1 pair query combining live A facts, pre-A GHR, and candidate descriptor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairPredictQuery {
    pub valid: bool,
    pub tid: usize,
    pub a_start: u64,
    pub a_target: u64,
    pub a_target_valid: bool,
    pub a_member_mask: u16,
    pub pre_a_ghr: u64,
    pub is_replay: bool,
    pub desc: PairDescriptor,
}

/// Pair admission decision returned synchronously at S1 (BPredUnitv2 §6.6b).
/// Retains table indices and owner even when refused so resolved feedback can train.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairPredictDecision {
    pub admit_b: bool,
    pub b_pred_taken: bool,
    pub b_target: u64,
    pub pair_conf_idx: u16,
    pub b_dir_idx: u16,
    pub pair_conf_score: u8,
    pub b_dir_score: u8,
    pub owner: BtbOwnerRef,
}

/// Resolved pair feedback (never driven by predicted outcomes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairTrainFeedback {
    pub valid: bool,
    pub tid: usize,
    pub squashed: bool,
    pub a_survived: bool,
    pub owner_live: bool,
    pub had_descriptor: bool,
    pub suppressed_attempt: bool,
    pub pair_conf_idx: u16,
    pub b_dir_idx: u16,
    pub b_had_cond: bool,
    pub b_actual_taken: bool,
    /// True iff the complete candidate (or resolved pair eligibility without descriptor)
    /// matched the actual surviving successor and prefix.
    pub candidate_correct: bool,
}

#[ratchet::cl_pure]
pub mod pure {
    use crate::cl::params::{BPU_GHR_WIDTH, MAX_WIDTH};
    use super::{PairPredictDecision, PairPredictQuery, PAIR_BDIR_ENTRIES, PAIR_CONF_ENTRIES};

    pub fn ghr_mask() -> u64 {
        let w = BPU_GHR_WIDTH;
        let shift = if w < 63 { w } else { 63 };
        (1u64.wrapping_shl(shift)).wrapping_sub(1)
    }

    /// Build post-A GHR in parallel from pre-A GHR and hinted A conditional outcomes.
    pub fn build_post_a_ghr(pre_a_ghr: u64, a_cond_count: u8, a_cond_taken_bits: u16) -> u64 {
        let mask = ghr_mask();
        let mut g = pre_a_ghr & mask;
        let cnt = a_cond_count as usize;
        let n = if cnt < 16 { cnt } else { 16 };
        let mut i = 0usize;
        while i < n {
            let bit = ((a_cond_taken_bits.wrapping_shr(i as u32)) & 1) as u64;
            g = (g.wrapping_shl(1) | bit) & mask;
            i = i.wrapping_add(1);
        }
        g
    }

    /// Pair confidence index from A's PC and pre-A history.
    pub fn pair_conf_index(a_pc: u64, pre_a_ghr: u64) -> usize {
        let pc_fold = (a_pc.wrapping_shr(1)) ^ (a_pc.wrapping_shr(10));
        let idx = (pc_fold ^ pre_a_ghr) as usize;
        let mask = PAIR_CONF_ENTRIES - 1;
        idx & mask
    }

    /// Separate B direction index from B's conditional key and post-A history.
    pub fn b_dir_index(b_cond_key: u64, post_a_ghr: u64) -> usize {
        let key_fold = (b_cond_key.wrapping_shr(1)) ^ (b_cond_key.wrapping_shr(10));
        let idx = (key_fold ^ post_a_ghr) as usize;
        let mask = PAIR_BDIR_ENTRIES - 1;
        idx & mask
    }

    pub fn sat2_update(cur: u8, inc: bool) -> u8 {
        if inc {
            if cur < 3 { cur.wrapping_add(1) } else { 3 }
        } else if cur > 0 {
            cur.wrapping_sub(1)
        } else {
            0
        }
    }

    /// Check BTB bit-5 bank separation rule between A and B window bases.
    pub fn windows_bank_separated(a_start: u64, b_start: u64) -> bool {
        ((a_start ^ b_start) & 0x20) != 0
    }

    pub fn eval_pair(
        q: PairPredictQuery,
        pair_conf_score: u8,
        b_dir_score: u8,
        pair_conf_idx: usize,
        b_dir_idx: usize,
    ) -> PairPredictDecision {
        let d = q.desc;
        let mut out = PairPredictDecision {
            admit_b: false,
            b_pred_taken: false,
            b_target: 0,
            pair_conf_idx: pair_conf_idx as u16,
            b_dir_idx: b_dir_idx as u16,
            pair_conf_score,
            b_dir_score,
            owner: d.owner,
        };

        if !q.valid || !d.valid || q.is_replay || !q.a_target_valid {
            return out;
        }
        // Full A start, target, and member-prefix match.
        if q.a_start != d.expected_a_start
            || q.a_target != d.expected_a_target
            || q.a_target != d.b_start
            || q.a_member_mask != d.a_member_mask
        {
            return out;
        }
        // Structural eligibility (BTBv2 §4.2a).
        if d.b_has_forbidden_ctrl
            || !windows_bank_separated(q.a_start, d.b_start)
            || (d.group_inst_count as usize) == 0
            || (d.group_inst_count as usize) > MAX_WIDTH
            || (d.a_has_direct_call && d.b_has_direct_call)
        {
            return out;
        }
        // Pair confidence requires maximum score (3).
        if pair_conf_score != 3 {
            return out;
        }
        // B direction & target / non-taken tail checks (BPredUnitv2 §6.6b).
        let b_taken = if d.b_has_cond {
            if b_dir_score == 3 {
                true
            } else if b_dir_score == 0 {
                false
            } else {
                // Weak B direction (1 or 2) rejects pair.
                return out;
            }
        } else {
            d.b_taken_target_valid
        };

        if b_taken {
            if !d.b_taken_target_valid || d.b_taken_target == 0 {
                return out;
            }
            out.b_pred_taken = true;
            out.b_target = d.b_taken_target;
        } else {
            if !d.b_nontaken_tail_complete {
                return out;
            }
            out.b_pred_taken = false;
            out.b_target = 0;
        }

        out.admit_b = true;
        out
    }
}

#[cl_component]
pub struct PairPredictCL<const NUM_THREADS: usize = MAX_THREADS> {
    /// Per-thread 2-bit pair confidence counters (reset 0 = cold, requires 3 to admit).
    #[state(default = [[0; PAIR_CONF_ENTRIES]; NUM_THREADS])]
    pub pair_conf: [[u8; PAIR_CONF_ENTRIES]; NUM_THREADS],
    /// Per-thread 2-bit B conditional direction counters (reset 1 = weak not-taken).
    #[state(default = [[1; PAIR_BDIR_ENTRIES]; NUM_THREADS])]
    pub b_dir: [[u8; PAIR_BDIR_ENTRIES]; NUM_THREADS],

    #[probe(state, layer = "perf", default = 0)]
    pub perf_queries: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_admitted: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_trains: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_stale_dropped: ProbeState<u64>,

    #[pending(vis = bypass)]
    pending_train: PendingBatch<PairTrainFeedback, 4>,
    #[pending(vis = bypass)]
    pending_reset_tid: Pending<usize>,
}

impl<const NUM_THREADS: usize> PairPredictCL<NUM_THREADS> {
    pub fn construct() -> Self {
        assert!(NUM_THREADS >= 1 && NUM_THREADS.is_power_of_two());
        Self::cl_new()
    }
}

#[cl_impl]
impl<const NUM_THREADS: usize> PairPredictCL<NUM_THREADS> {
    /// Pure S1 combinational decision query (reads current registered counters).
    #[callee(vis = bypass)]
    pub fn query(&mut self, q: PairPredictQuery) -> PairPredictDecision {
        let tid = q.tid % NUM_THREADS;
        let p_idx = pure::pair_conf_index(q.a_start, q.pre_a_ghr);
        let post_ghr = pure::build_post_a_ghr(
            q.pre_a_ghr,
            q.desc.a_cond_count,
            q.desc.a_cond_taken_bits,
        );
        let b_idx = pure::b_dir_index(q.desc.b_cond_key, post_ghr);
        let p_score = self.pair_conf[tid][p_idx];
        let b_score = self.b_dir[tid][b_idx];
        pure::eval_pair(q, p_score, b_score, p_idx, b_idx)
    }

    /// Submit resolved pair feedback (applied at commit; never driven by predictions).
    #[callee(vis = bypass)]
    pub fn train(&mut self, fb: PairTrainFeedback) {
        self.pending_train.push(fb);
    }

    /// Reset/clear tables for a thread (e.g., on reset).
    #[callee(vis = bypass)]
    pub fn reset_thread(&mut self, tid: usize) {
        self.pending_reset_tid.set(tid);
    }

    #[commit]
    pub fn apply(&mut self) {
        let reset_tid = self.pending_reset_tid.try_consume().map(|t| t % NUM_THREADS);
        if let Some(tid) = reset_tid {
            let mut i = 0usize;
            while i < PAIR_CONF_ENTRIES {
                self.pair_conf[tid][i] = 0;
                i = i.wrapping_add(1);
            }
            let mut j = 0usize;
            while j < PAIR_BDIR_ENTRIES {
                self.b_dir[tid][j] = 1;
                j = j.wrapping_add(1);
            }
        }

        for fb in self.pending_train.drain() {
            if !fb.valid {
                continue;
            }
            let tid = fb.tid % NUM_THREADS;
            if Some(tid) == reset_tid {
                continue;
            }
            if fb.squashed || !fb.a_survived || (fb.had_descriptor && !fb.owner_live) {
                probe!(self.perf_stale_dropped += 1);
                continue;
            }
            let p_mask = PAIR_CONF_ENTRIES - 1;
            let p_idx = (fb.pair_conf_idx as usize) & p_mask;
            self.pair_conf[tid][p_idx] =
                pure::sat2_update(self.pair_conf[tid][p_idx], fb.candidate_correct);

            if fb.b_had_cond {
                let b_mask = PAIR_BDIR_ENTRIES - 1;
                let b_idx = (fb.b_dir_idx as usize) & b_mask;
                self.b_dir[tid][b_idx] =
                    pure::sat2_update(self.b_dir[tid][b_idx], fb.b_actual_taken);
            }
            probe!(self.perf_trains += 1);
        }
    }
}
