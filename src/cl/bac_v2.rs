//! BACV2: Branch Address Calculator (v2 combined-FT frontend, CL), converted
//! from `bac_v2_cl.py` (`BAC_CL_v2_Block_Spec.md`, ADR-0047 / ADR-0051 /
//! ADR-0052).
//!
//! The first action arbitrates redirects and presents one eligible window.
//! The predictor answers in-cycle. The second action pairs that answer
//! with the window and enqueues the FT. Only the clock edge advances PC
//! and exposes the FTQ entry to Fetch.
//! In multi-cycle mode a provisional answer updates the lookahead PC.
//! The control action reserves a finalized record before launching the
//! next request, and the insert action writes the reserved record.

use crate::cl::bpred_unit_v2::transport::{
    FinalizedWindow, Provisional, TerminalTriple, WindowRetry,
};
use crate::cl::params::{FT_SIZE_SLOTS, MAX_THREADS};
use crate::cl::types::{
    BACBackwardCtrlBus, BPUPredictFTReq, BPUPredictFTResp, BPUSquashReq, BPUSquashResp,
    BPUUpdateReq, BTBFlushReq, BranchResolve,
    BranchTrainWork, BranchType, FTQInsertReq, FetchResteerReq, TermKind, BAC_STATUS_FTQ_FULL,
    BAC_STATUS_IDLE, BAC_STATUS_RUNNING, BAC_STATUS_SQUASHING, SQUASH_TYPE_BULK,
    SQUASH_TYPE_CORRECTIVE,
};
use ratchet::{cl_component, cl_impl, probe, Caller, ClTrace, Pending, ProbeState};

const SQ_SRC_COMMIT: u8 = 0;
const SQ_SRC_DECODE: u8 = 1;
const SQ_SRC_FETCH: u8 = 2;
const TRAIN_DEPTH: usize = 2 * crate::cl::params::ISSUE_WIDTH_BRANCH;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct BufferedTrain {
    resolve: BranchResolve,
    evictable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct TrainingCensus {
    pub presented: u64,
    pub filtered: u64,
    pub drop_oldest: u64,
    pub drop_arrival: u64,
    pub stale: u64,
    pub delivered: u64,
}

const TRAINING_CENSUS_EMPTY: TrainingCensus = TrainingCensus {
    presented: 0,
    filtered: 0,
    drop_oldest: 0,
    drop_arrival: 0,
    stale: 0,
    delivered: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct BACWindow {
    tid: usize,
    start_pc: u64,
    window_base: u64,
    suppress_start: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct BACInsertDelta {
    tid: usize,
    next_pc: u64,
    full: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct ReservedFinalizedWindow {
    entry: FTQInsertReq,
    next_pc: u64,
    fills_ftq: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PendingSquashSlot {
    pub valid: bool,
    pub source: u8,
    pub req: BPUSquashReq,
    pub redirect_pc: u64,
    pub alloc_no: Option<i64>,
}

pub const PENDING_SQUASH_EMPTY: PendingSquashSlot = PendingSquashSlot {
    valid: false,
    source: SQ_SRC_COMMIT,
    req: BPUSquashReq {
        valid: false,
        squash_type: SQUASH_TYPE_BULK,
        bb_idx: 0,
        tid: 0,
        pc: 0,
        target: 0,
        taken: false,
        br_type: BranchType::NoBranch,
        is_uncond: false,
        inst_size: 1,
    },
    redirect_pc: 0,
    alloc_no: None,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct BACStepDelta<const NT: usize> {
    bac_pc: [u64; NT],
    status: [u8; NT],
    suppress_start: [bool; NT],
    pending_squash: [PendingSquashSlot; NT],
    train_buffer: [[Option<BufferedTrain>; TRAIN_DEPTH]; NT],
    train_companion: [Option<BranchResolve>; NT],
    companion_ready: [bool; NT],
    train_census: TrainingCensus,
    perf_squashes: u64,
    retry_consumed: u64,
    retry_superseded: u64,
    l2: BACMultiState<NT>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct BACMultiState<const NT: usize> {
    pub lookahead_pc: [u64; NT],
    pub windows_in_flight: [usize; NT],
    pub replay_in_flight: [bool; NT],
}

impl<const NT: usize> BACMultiState<NT> {
    const EMPTY: Self = Self {
        lookahead_pc: [0; NT],
        windows_in_flight: [0; NT],
        replay_in_flight: [false; NT],
    };
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{BufferedTrain, FinalizedWindow, TerminalTriple, TRAIN_DEPTH};
    use crate::cl::params::FT_SIZE;
    use crate::cl::types::{FTQInsertReq, TermKind};

    /// Fold a cycle-local training-census delta into the accumulated
    /// census (stateful-probe update RHS).
    pub fn training_census_merged(
        cur: super::TrainingCensus,
        d: super::TrainingCensus,
    ) -> super::TrainingCensus {
        let mut out = cur;
        out.presented = out.presented.wrapping_add(d.presented);
        out.filtered = out.filtered.wrapping_add(d.filtered);
        out.drop_oldest = out.drop_oldest.wrapping_add(d.drop_oldest);
        out.drop_arrival = out.drop_arrival.wrapping_add(d.drop_arrival);
        out.stale = out.stale.wrapping_add(d.stale);
        out.delivered = out.delivered.wrapping_add(d.delivered);
        out
    }

    pub(super) fn remove_train(
        mut buffer: [Option<BufferedTrain>; TRAIN_DEPTH],
        index: usize,
    ) -> [Option<BufferedTrain>; TRAIN_DEPTH] {
        let mut i = index;
        while i.wrapping_add(1) < TRAIN_DEPTH {
            buffer[i] = buffer[i.wrapping_add(1)];
            i += 1;
        }
        buffer[TRAIN_DEPTH - 1] = None;
        buffer
    }

    pub fn row_released(mask: [u64; 4], row: usize) -> bool {
        row < 256 && mask[row / 64].wrapping_shr((row % 64) as u32) & 1 != 0
    }

    pub fn align_down_ft(pc: u64) -> u64 {
        let mask = (FT_SIZE as u64).wrapping_sub(1);
        pc & !mask
    }

    pub(super) fn finalize_insert(record: FinalizedWindow) -> FTQInsertReq {
        let prediction = record.prediction;
        let bytes = prediction.end_pc.wrapping_sub(record.window_base);
        assert!(bytes >= 2 && bytes <= FT_SIZE as u64 && bytes & 1 == 0);
        let taken = prediction.terminal_idx >= 0 && prediction.target.is_some();
        FTQInsertReq {
            tid: record.tid,
            start_pc: record.start_pc,
            end_pc: prediction.end_pc,
            pred_target: match prediction.target {
                Some(target) => target,
                None => 0,
            },
            pred_target_valid: prediction.target.is_some(),
            is_branch: record.is_branch,
            term_kind: if taken { TermKind::Taken } else { TermKind::NoTerminal },
            term_slot: Some(bytes.wrapping_shr(1).wrapping_sub(1) as u8),
            bb_idx: Some(record.bb_idx),
            window_base: record.window_base,
            slots_valid: record.slots_valid,
        }
    }

    pub(super) fn next_window_pc(prediction: TerminalTriple) -> u64 {
        if prediction.terminal_idx >= 0 {
            if let Some(target) = prediction.target {
                return target;
            }
        }
        prediction.end_pc
    }

    pub fn size_bytes_to_enum(nbytes: u8) -> u8 {
        if nbytes == 4 {
            1
        } else {
            0
        }
    }


}

#[cl_component]
pub struct BACV2<const NT: usize = MAX_THREADS> {
    l2_enabled: bool,
    l2_in_flight_bound: usize,
    #[state(default = BACMultiState::<NT>::EMPTY)]
    pub state_l2: BACMultiState<NT>,
    #[state(default = [0; NT])]
    pub state_bac_pc: [u64; NT],
    #[state(default = [BAC_STATUS_IDLE; NT])]
    pub state_status: [u8; NT],
    #[state(default = [false; NT])]
    state_suppress_start: [bool; NT],
    #[state(default = [PENDING_SQUASH_EMPTY; NT])]
    pub state_pending_squash: [PendingSquashSlot; NT],
    #[state(default = [[None; TRAIN_DEPTH]; NT])]
    state_train_buffer: [[Option<BufferedTrain>; TRAIN_DEPTH]; NT],
    #[state(default = [None; NT])]
    state_train_companion: [Option<BranchResolve>; NT],
    #[state(default = [false; NT])]
    state_companion_ready: [bool; NT],
    #[probe(state, layer = "perf", default = TRAINING_CENSUS_EMPTY)]
    pub state_train_census: ProbeState<TrainingCensus>,

    // Perf counters.
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_fts_inserted: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_hist_full_rejects: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_squashes: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub retry_consumed: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub retry_superseded: ProbeState<u64>,

    // Layer-1 pending inputs.
    #[pending(vis = bypass)]
    pending_tick_req: Pending<BACBackwardCtrlBus<NT>>,
    #[pending(vis = bypass)]
    pending_fetch_resteer: Pending<FetchResteerReq>,
    #[pending(vis = bypass)]
    pending_set_pc: Pending<(usize, u64)>,
    #[pending(vis = bypass)]
    pending_clear_states: Pending<(usize, u64)>,

    #[pending(vis = bypass)]
    pending_window: Pending<BACWindow>,
    #[pending(vis = bypass)]
    pending_pred_resp: Pending<BPUPredictFTResp>,
    #[pending(vis = bypass)]
    pending_provisional: Pending<(usize, Provisional)>,
    #[pending(vis = bypass)]
    pending_finalized: Pending<ReservedFinalizedWindow>,
    #[pending]
    next_lookahead: Pending<(usize, u64, bool)>,

    #[pending]
    next_insert: Pending<BACInsertDelta>,
    #[pending]
    next_hist_full: Pending<()>,
    #[pending]
    pending_squash_resp: Pending<BPUSquashResp>,

    // Staged commit delta.
    #[pending]
    next_step: Pending<BACStepDelta<NT>>,

    // Outbound Caller ports to BTB, BPU, and FTQ.
    #[caller]
    pub btb_clear_req: Caller<u64, ()>,
    #[caller]
    pub bpu_predict_ft: Caller<BPUPredictFTReq, ()>,
    #[caller]
    pub bpu_predict_ft_accept: Vec<Caller<BPUPredictFTReq, ()>>,
    #[caller]
    pub bpu_finalized_record: Vec<Caller<usize, Option<FinalizedWindow>>>,
    #[caller]
    pub bpu_consume_finalized: Vec<Caller<usize, ()>>,
    #[caller]
    pub bpu_retry_pending: Vec<Caller<usize, Option<WindowRetry>>>,
    #[caller]
    pub bpu_void_inflight: Vec<Caller<usize, ()>>,
    #[caller]
    pub bpu_notify_ftq_full: Vec<Caller<(usize, bool), ()>>,
    #[caller]
    pub bpu_update: Caller<BPUUpdateReq, ()>,
    #[caller]
    pub bpu_squash: Caller<BPUSquashReq, ()>,
    #[caller]
    pub bpu_is_reachable: Caller<(usize, usize), bool>,
    #[caller]
    pub bpu_resolve: Vec<Caller<BranchResolve, ()>>,
    #[caller]
    pub bpu_train_filter: Caller<BranchResolve, BranchTrainWork>,
    #[caller]
    pub bpu_released_rows: Caller<usize, [u64; 4]>,
    #[caller]
    pub bpu_btb_flush: Caller<BTBFlushReq, ()>,
    #[caller]
    pub ftq_insert: Caller<FTQInsertReq, ()>,
    #[caller]
    pub ftq_squash: Caller<usize, ()>,
    #[caller]
    pub ftq_reset_state: Caller<usize, ()>,
    #[caller]
    pub ftq_is_full: Caller<usize, bool>,
    #[caller]
    pub ftq_window_space: Caller<usize, bool>,
    #[caller]
    pub ftq_window_capacity: Vec<Caller<usize, usize>>,
    #[caller]
    pub ftq_is_ready: Caller<usize, bool>,
    #[caller]
    pub ftq_bb_idx_covering: Caller<(usize, u64), Option<usize>>,
}

impl<const NT: usize> BACV2<NT> {
    pub fn construct() -> Self {
        Self::construct_with_l2(false, 1)
    }

    pub fn construct_multi_cycle() -> Self {
        Self::construct_multi_cycle_with_latency(2)
    }

    pub fn construct_multi_cycle_with_latency(predict_latency: usize) -> Self {
        assert!(predict_latency >= 2 && predict_latency <= u8::MAX as usize);
        Self::construct_with_l2(true, predict_latency + 1)
    }

    fn construct_with_l2(l2_enabled: bool, l2_in_flight_bound: usize) -> Self {
        assert!(NT >= 1);
        let mut bac = Self::cl_new(l2_enabled, l2_in_flight_bound);
        bac.bpu_resolve = (0..NT).map(|_| Caller::unbound()).collect();
        if l2_enabled {
            bac.bpu_predict_ft_accept = vec![Caller::unbound()];
            bac.bpu_finalized_record = vec![Caller::unbound()];
            bac.bpu_consume_finalized = vec![Caller::unbound()];
            bac.bpu_retry_pending = vec![Caller::unbound()];
            bac.bpu_void_inflight = vec![Caller::unbound()];
            bac.bpu_notify_ftq_full = vec![Caller::unbound()];
            bac.ftq_window_capacity = vec![Caller::unbound()];
        }
        bac
    }
}

#[cl_impl]
impl<const NT: usize> BACV2<NT> {
    #[callee(rdy = !self.pending_tick_req.valid(), vis = bypass)]
    pub fn tick_req(&mut self, req: BACBackwardCtrlBus<NT>) {
        self.pending_tick_req.set(req);
    }

    #[callee(rdy = !self.pending_set_pc.valid(), vis = bypass)]
    pub fn set_pc(&mut self, msg: (usize, u64)) {
        self.pending_set_pc.set(msg);
    }

    #[callee(vis = bypass)]
    pub fn clear_states(&mut self, reset: (usize, u64)) {
        assert!(reset.0 < NT, "BAC clear_states must name a thread");
        self.pending_clear_states.set(reset);
    }

    #[callee(vis = bypass)]
    pub fn predict_resp_in(&mut self, resp: BPUPredictFTResp) {
        self.pending_pred_resp.set(resp);
    }

    #[callee(vis = bypass)]
    pub fn predict_provisional_in(&mut self, resp: (usize, Provisional)) {
        self.pending_provisional.set(resp);
    }

    /// Registered response from BPredUnitV2CL::squash_resp (breaks §5 cycle).
    #[callee(rdy = !self.pending_squash_resp.valid())]
    pub fn squash_resp_in(&mut self, resp: BPUSquashResp) {
        self.pending_squash_resp.set(resp);
    }

    #[callee(vis = bypass)]
    pub fn fetch_resteer(&mut self, req: FetchResteerReq) {
        self.pending_fetch_resteer.set(req);
    }

    #[once]
    pub fn up_tick(&mut self) {
        let mut bac_pc = self.state_bac_pc;
        let mut status = self.state_status;
        let mut suppress_start = self.state_suppress_start;
        let mut pend_sq = self.state_pending_squash;
        let mut train_buffer = self.state_train_buffer;
        let mut train_companion = self.state_train_companion;
        let mut companion_ready = self.state_companion_ready;
        let mut train_census = TRAINING_CENSUS_EMPTY; // probe delta
        let mut perf_sq = 0u64; // probe delta (commit folds via probe!)
        let mut retry_consumed = 0u64;
        let mut retry_superseded = 0u64;
        let mut l2 = self.state_l2;
        let l2_port = 0usize;
        let mut inserted_l2 = false;

        let clear_states = self.pending_clear_states.try_consume();
        let set_pc = self.pending_set_pc.try_consume();
        for seed in [set_pc, clear_states] {
            let Some((tid, pc)) = seed else {
                continue;
            };
            if tid < NT {
                bac_pc[tid] = pc;
                pend_sq[tid] = PENDING_SQUASH_EMPTY;
                let mut slot = 0;
                while slot < TRAIN_DEPTH {
                    if train_buffer[tid][slot].is_some() {
                        train_census.stale = train_census.stale.wrapping_add(1);
                    }
                    slot += 1;
                }
                if train_companion[tid].is_some() {
                    train_census.stale = train_census.stale.wrapping_add(1);
                }
                train_buffer[tid] = [None; TRAIN_DEPTH];
                train_companion[tid] = None;
                companion_ready[tid] = false;
                suppress_start[tid] = false;
            }
        }

        let tick_opt = self.pending_tick_req.try_consume();
        if let Some(ref bus) = tick_opt {
            for slot in bus.train_presentation {
                if let Some(resolve) = slot {
                    assert!(resolve.tid < NT, "BAC resolve has an invalid thread");
                }
            }
        }
        let fetch_resteer = self.pending_fetch_resteer.try_consume();

        let mut tid = 0;
        while tid < NT {
            if let Some((cleared_tid, _)) = clear_states {
                if cleared_tid == tid {
                    if self.l2_enabled {
                        self.bpu_void_inflight[l2_port].call(tid);
                        l2.lookahead_pc[tid] = bac_pc[tid];
                        l2.windows_in_flight[tid] = 0;
                        l2.replay_in_flight[tid] = false;
                        if self.bpu_retry_pending[l2_port].call(tid).is_some() {
                            retry_superseded = retry_superseded.wrapping_add(1);
                        }
                        self.bpu_notify_ftq_full[l2_port].call((tid, !self.ftq_window_space.call(tid)));
                    }
                    status[tid] = BAC_STATUS_RUNNING;
                    self.ftq_reset_state.call(tid);
                    tid += 1;
                    continue;
                }
            }
            let mut issued_sq = false;
            let mut squashed_now = false;
            let mut issued_age = None;

            // 1. Retry any back-pressured squash slot (R9: never drop).
            let retained = pend_sq[tid];
            if retained.valid {
                if self.bpu_squash.rdy() {
                    self.bpu_squash.call(pend_sq[tid].req);
                    pend_sq[tid] = PENDING_SQUASH_EMPTY;
                    issued_sq = true;
                    issued_age = retained.alloc_no;
                    if retained.source == SQ_SRC_COMMIT && train_companion[tid].is_some() {
                        companion_ready[tid] = true;
                    }
                    squashed_now = true;
                }
            } else if status[tid] == BAC_STATUS_SQUASHING {
                status[tid] = BAC_STATUS_RUNNING;
            }

            let released = self.bpu_released_rows.call(tid);
            let mut slot = 0;
            while slot < TRAIN_DEPTH {
                if let Some(item) = train_buffer[tid][slot] {
                    if pure::row_released(released, item.resolve.bb_idx) {
                        train_buffer[tid] = pure::remove_train(train_buffer[tid], slot);
                        train_census.stale = train_census.stale.wrapping_add(1);
                        continue;
                    }
                }
                slot += 1;
            }
            let mut train_delivered = false;
            if let Some(companion) = train_companion[tid] {
                if pure::row_released(released, companion.bb_idx) {
                    train_census.stale = train_census.stale.wrapping_add(1);
                    train_companion[tid] = None;
                    companion_ready[tid] = false;
                } else if self.state_companion_ready[tid] && self.bpu_resolve[tid].try_call(companion).is_some() {
                    train_delivered = true;
                    train_census.delivered = train_census.delivered.wrapping_add(1);
                    train_companion[tid] = None;
                    companion_ready[tid] = false;
                }
            }
            while let Some(item) = train_buffer[tid][0] {
                if !self.bpu_is_reachable.call((tid, item.resolve.bb_idx)) {
                    train_buffer[tid] = pure::remove_train(train_buffer[tid], 0);
                    train_census.stale = train_census.stale.wrapping_add(1);
                } else {
                    if !train_delivered && self.bpu_resolve[tid].try_call(item.resolve).is_some() {
                        train_buffer[tid] = pure::remove_train(train_buffer[tid], 0);
                        train_census.delivered = train_census.delivered.wrapping_add(1);
                    }
                    break;
                }
            }

            // 2. Process backward-control bus (commit update, P1 commit squash, P3a decode squash).
            if let Some(ref tr) = tick_opt {
                let ci = tr.commit[tid];
                for slot in tr.train_presentation {
                    if let Some(resolve) = slot {
                        if resolve.tid != tid {
                            continue;
                        }
                        assert!(self.bpu_is_reachable.call((tid, resolve.bb_idx)),
                            "BAC resolve has no live row anchor");
                        train_census.presented = train_census.presented.wrapping_add(1);
                        let work = self.bpu_train_filter.call(resolve);
                        if !work.counter && !work.install {
                            train_census.filtered = train_census.filtered.wrapping_add(1);
                            continue;
                        }
                        let mut count = 0;
                        let mut victim = None;
                        let mut victim_age = 0;
                        while count < TRAIN_DEPTH {
                            let Some(item) = train_buffer[tid][count] else {
                                break;
                            };
                            if item.evictable && (victim.is_none() || item.resolve.alloc_no < victim_age) {
                                victim = Some(count);
                                victim_age = item.resolve.alloc_no;
                            }
                            count += 1;
                        }
                        if count == TRAIN_DEPTH {
                            if let Some(index) = victim {
                                train_buffer[tid] = pure::remove_train(train_buffer[tid], index);
                                count -= 1;
                                train_census.drop_oldest = train_census.drop_oldest.wrapping_add(1);
                            } else {
                                train_census.drop_arrival = train_census.drop_arrival.wrapping_add(1);
                                continue;
                            }
                        }
                        train_buffer[tid][count] = Some(BufferedTrain {
                            resolve,
                            evictable: work.counter && !work.install && !resolve.mispredict,
                        });
                    }
                }

                // Commit-time BPU release walk.
                if ci.commit_bb_idx.is_some() {
                    assert!(self.bpu_update.rdy(), "BAC commit update was refused");
                    self.bpu_update.call(BPUUpdateReq {
                        valid: true,
                        bb_idx: ci.commit_bb_idx,
                        tid,
                    });
                }

                // Priority 1: Commit squash (supersedes un-issued decode squash).
                if ci.squash && (!retained.valid || retained.source > SQ_SRC_COMMIT) {
                    if let Some(resolve) = tr.train_companion[tid] {
                        assert!(resolve.tid == tid && self.bpu_is_reachable.call((tid, resolve.bb_idx)),
                            "BAC companion has no live row anchor");
                        train_census.presented = train_census.presented.wrapping_add(1);
                        let work = self.bpu_train_filter.call(resolve);
                        if work.counter || work.install {
                            if train_companion[tid].is_some() {
                                train_census.stale = train_census.stale.wrapping_add(1);
                            }
                            train_companion[tid] = Some(resolve);
                            companion_ready[tid] = false;
                        } else {
                            train_census.filtered = train_census.filtered.wrapping_add(1);
                        }
                    }
                    let sq_type = if ci.mispredict {
                        SQUASH_TYPE_CORRECTIVE
                    } else {
                        SQUASH_TYPE_BULK
                    };
                    let Some(anchor) = ci.bb_idx else {
                        panic!("BAC Commit squash has no row anchor");
                    };
                    assert!(
                        self.bpu_is_reachable.call((tid, anchor)),
                        "BAC Commit squash row anchor is unreachable"
                    );
                    let req = BPUSquashReq {
                        valid: true,
                        squash_type: sq_type,
                        bb_idx: anchor,
                        tid,
                        pc: ci.misp_pc,
                        target: ci.pc,
                        taken: ci.branch_taken,
                        br_type: ci.misp_branch_type,
                        is_uncond: ci.misp_is_uncond,
                        inst_size: pure::size_bytes_to_enum(ci.misp_inst_size_bytes),
                    };
                    if pend_sq[tid].valid && pend_sq[tid].source > SQ_SRC_COMMIT {
                        pend_sq[tid] = PENDING_SQUASH_EMPTY;
                    }
                    if !issued_sq && !pend_sq[tid].valid && self.bpu_squash.rdy() {
                        self.bpu_squash.call(req);
                        issued_sq = true;
                        issued_age = tr.squash_alloc_no[tid];
                        companion_ready[tid] = train_companion[tid].is_some();
                    } else if !pend_sq[tid].valid {
                        pend_sq[tid] = PendingSquashSlot {
                            valid: true,
                            source: SQ_SRC_COMMIT,
                            req,
                            redirect_pc: ci.pc,
                            alloc_no: tr.squash_alloc_no[tid],
                        };
                    }
                    if ci.serialize_after_squash && self.bpu_btb_flush.rdy() {
                        self.bpu_btb_flush.call(BTBFlushReq { valid: true });
                    }
                    self.ftq_squash.call(tid);
                    bac_pc[tid] = ci.pc;
                    suppress_start[tid] = false;
                    status[tid] = BAC_STATUS_SQUASHING;
                    perf_sq = perf_sq.wrapping_add(1);
                    squashed_now = true;
                } else if !ci.squash && tr.dec_bpu_squash && tr.dec_bpu_tid == tid
                    && (!retained.valid || retained.source > SQ_SRC_DECODE)
                {
                    // Priority 3a: Decode squash.
                    let mut anchor = None;
                    if let Some(row) = tr.dec_bpu_bb_idx {
                        if self.bpu_is_reachable.call((tid, row)) {
                            anchor = Some(row);
                        }
                    }
                    if anchor.is_none() && !tr.dec_bpu_branch_mispredict {
                        if let Some(row) = self.ftq_bb_idx_covering.call((tid, tr.dec_bpu_pc)) {
                            if self.bpu_is_reachable.call((tid, row)) {
                                anchor = Some(row);
                            }
                        }
                    }
                    let Some(anchor) = anchor else {
                        panic!("BAC Decode squash has no reachable row anchor");
                    };
                    let sq_type = if tr.dec_bpu_branch_mispredict {
                        SQUASH_TYPE_CORRECTIVE
                    } else {
                        SQUASH_TYPE_BULK
                    };
                    let req = BPUSquashReq {
                        valid: true,
                        squash_type: sq_type,
                        bb_idx: anchor,
                        tid,
                        pc: tr.dec_bpu_pc,
                        target: tr.dec_bpu_next_pc,
                        taken: tr.dec_bpu_branch_taken,
                        br_type: tr.dec_bpu_branch_type,
                        is_uncond: tr.dec_bpu_is_uncond,
                        inst_size: tr.dec_bpu_inst_size,
                    };
                    if !issued_sq && self.bpu_squash.rdy() {
                        self.bpu_squash.call(req);
                        pend_sq[tid] = PENDING_SQUASH_EMPTY;
                        issued_sq = true;
                    } else {
                        pend_sq[tid] = PendingSquashSlot {
                            valid: true,
                            source: SQ_SRC_DECODE,
                            req,
                            redirect_pc: tr.dec_bpu_next_pc,
                            alloc_no: None,
                        };
                    }
                    self.ftq_squash.call(tid);
                    bac_pc[tid] = tr.dec_bpu_next_pc;
                    suppress_start[tid] = false;
                    status[tid] = BAC_STATUS_SQUASHING;
                    perf_sq = perf_sq.wrapping_add(1);
                    squashed_now = true;
                }
            }

            if let Some(resteer) = fetch_resteer {
                if resteer.tid == tid && !squashed_now && !retained.valid {
                    let Some(anchor) = resteer.bb_idx else {
                        panic!("BAC Fetch resteer has no row anchor");
                    };
                    assert!(
                        self.bpu_is_reachable.call((tid, anchor)),
                        "BAC Fetch resteer row anchor is unreachable"
                    );
                    let req = BPUSquashReq {
                        valid: true,
                        squash_type: SQUASH_TYPE_BULK,
                        bb_idx: anchor,
                        tid,
                        pc: 0,
                        target: resteer.next_pc,
                        taken: false,
                        br_type: BranchType::NoBranch,
                        is_uncond: false,
                        inst_size: 0,
                    };
                    if self.bpu_squash.try_call(req).is_none() {
                        pend_sq[tid] = PendingSquashSlot {
                            valid: true,
                            source: SQ_SRC_FETCH,
                            req,
                            redirect_pc: resteer.next_pc,
                            alloc_no: None,
                        };
                    }
                    if let Some(key) = resteer.clear_key {
                        let _ = self.btb_clear_req.try_call(key);
                    }
                    self.ftq_squash.call(tid);
                    bac_pc[tid] = resteer.next_pc;
                    suppress_start[tid] = resteer.replay;
                    status[tid] = BAC_STATUS_SQUASHING;
                    perf_sq = perf_sq.wrapping_add(1);
                    squashed_now = true;
                }
            }
            if let Some(boundary) = issued_age {
                let mut slot = 0;
                while slot < TRAIN_DEPTH {
                    if let Some(item) = train_buffer[tid][slot] {
                        if item.resolve.alloc_no > boundary {
                            train_buffer[tid] = pure::remove_train(train_buffer[tid], slot);
                            train_census.stale = train_census.stale.wrapping_add(1);
                            continue;
                        }
                    }
                    slot += 1;
                }
            }
            // 4. FTQ readiness / fullness FSM transitions (P6, P7, P9, P10).
            if !squashed_now && status[tid] != BAC_STATUS_SQUASHING {
                let ftq_ready = self.ftq_is_ready.call(tid);
                let ftq_full = !self.ftq_window_space.call(tid);
                if !ftq_ready {
                    status[tid] = BAC_STATUS_IDLE;
                } else if ftq_full {
                    status[tid] = BAC_STATUS_FTQ_FULL;
                } else if status[tid] == BAC_STATUS_IDLE || status[tid] == BAC_STATUS_FTQ_FULL {
                    status[tid] = BAC_STATUS_RUNNING;
                }
            }

            if self.l2_enabled {
                let seeded = match set_pc {
                    Some((seeded_tid, _)) => seeded_tid == tid,
                    None => false,
                };
                let voided = squashed_now || seeded;
                let capacity = self.ftq_window_capacity[l2_port].call(tid);
                let mut full = capacity == 0 || (capacity == 1 && inserted_l2);
                let mut held = false;
                if voided {
                    self.bpu_void_inflight[l2_port].call(tid);
                    l2.lookahead_pc[tid] = bac_pc[tid];
                    l2.windows_in_flight[tid] = 0;
                    l2.replay_in_flight[tid] = false;
                } else if let Some(record) = self.bpu_finalized_record[l2_port].call(tid) {
                    if status[tid] == BAC_STATUS_RUNNING && !full && !inserted_l2 {
                        assert!(
                            l2.windows_in_flight[tid] > 0,
                            "BAC finalized consume with zero windows_in_flight"
                        );
                        assert!(record.tid == tid && record.start_pc == bac_pc[tid]);
                        let next_pc = pure::next_window_pc(record.prediction);
                        full = capacity == 1;
                        self.pending_finalized.set(ReservedFinalizedWindow {
                            entry: pure::finalize_insert(record),
                            next_pc,
                            fills_ftq: full,
                        });
                        self.bpu_consume_finalized[l2_port].call(tid);
                        inserted_l2 = true;
                        bac_pc[tid] = next_pc;
                        l2.windows_in_flight[tid] = l2.windows_in_flight[tid].wrapping_sub(1);
                        l2.replay_in_flight[tid] = false;
                        suppress_start[tid] = false;
                        if full {
                            status[tid] = BAC_STATUS_FTQ_FULL;
                        }
                    } else {
                        held = true;
                    }
                }
                // The retry names the first window after any finalized elder.
                if !held {
                    if let Some(retry) = self.bpu_retry_pending[l2_port].call(tid) {
                        if voided {
                            retry_superseded = retry_superseded.wrapping_add(1);
                        } else {
                            assert!(
                                retry.window_base == pure::align_down_ft(bac_pc[tid]),
                                "BAC retry did not name the committed front window"
                            );
                            l2.lookahead_pc[tid] = bac_pc[tid];
                            l2.windows_in_flight[tid] = 0;
                            l2.replay_in_flight[tid] = false;
                            retry_consumed = retry_consumed.wrapping_add(1);
                        }
                    }
                }
                self.bpu_notify_ftq_full[l2_port].call((tid, full));
                if !voided && !held && status[tid] == BAC_STATUS_RUNNING
                    && !full && !l2.replay_in_flight[tid] && !self.pending_window.valid()
                    && self.bpu_predict_ft_accept[l2_port].rdy()
                {
                    if l2.windows_in_flight[tid] == 0 {
                        assert!(
                            l2.lookahead_pc[tid] == bac_pc[tid],
                            "BAC lookahead_pc diverged from bac_pc with zero windows_in_flight"
                        );
                    }
                    let start_pc = l2.lookahead_pc[tid];
                    let window_base = pure::align_down_ft(start_pc);
                    self.bpu_predict_ft_accept[l2_port].call(BPUPredictFTReq {
                        valid: true,
                        tid,
                        start_pc,
                        window_base,
                        suppress_start: suppress_start[tid],
                    });
                    self.pending_window.set(BACWindow {
                        tid,
                        start_pc,
                        window_base,
                        suppress_start: suppress_start[tid],
                    });
                }
            } else if !squashed_now
                && status[tid] == BAC_STATUS_RUNNING
                && !self.pending_window.valid()
                && self.bpu_predict_ft.rdy()
            {
                let start_pc = bac_pc[tid];
                let wbase = pure::align_down_ft(start_pc);
                self.bpu_predict_ft.call(BPUPredictFTReq {
                    valid: true,
                    tid,
                    start_pc,
                    window_base: wbase,
                    suppress_start: suppress_start[tid],
                });
                self.pending_window.set(BACWindow {
                    tid,
                    start_pc,
                    window_base: wbase,
                    suppress_start: false,
                });
            }

            let _ = issued_sq;
            tid += 1;
        }

        self.next_step.set(BACStepDelta {
            bac_pc,
            status,
            suppress_start,
            pending_squash: pend_sq,
            train_buffer,
            train_companion,
            companion_ready,
            train_census,
            perf_squashes: perf_sq,
            retry_consumed,
            retry_superseded,
            l2,
        });
    }

    #[once]
    pub fn up_insert(&mut self) {
        if let Some(finalized) = self.pending_finalized.try_consume() {
            self.ftq_insert.call(finalized.entry);
            let full = self.ftq_is_full.call(finalized.entry.tid);
            self.next_insert.set(BACInsertDelta {
                tid: finalized.entry.tid,
                next_pc: finalized.next_pc,
                full: full || finalized.fills_ftq,
            });
        }
        let Some(window) = self.pending_window.try_consume() else {
            assert!(!self.pending_pred_resp.valid(), "BAC got an unpaired predict response");
            assert!(!self.pending_provisional.valid(), "BAC got an unpaired provisional response");
            return;
        };
        if self.l2_enabled {
            let Some((tid, provisional)) = self.pending_provisional.try_consume() else {
                panic!("BAC provisional prediction did not answer in the issue cycle");
            };
            assert!(tid == window.tid && provisional.window_base == window.window_base);
            self.next_lookahead.set((
                tid,
                pure::next_window_pc(provisional.prediction),
                window.suppress_start,
            ));
            return;
        }
        let Some(prediction) = self.pending_pred_resp.try_consume() else {
            panic!("BAC prediction did not answer in the issue cycle");
        };
        assert!(prediction.tid == window.tid, "BAC predict response names the wrong thread");
        assert!(prediction.valid != prediction.hist_full, "BAC malformed predict response");
        if prediction.hist_full {
            self.next_hist_full.set(());
            return;
        }
        let index = prediction.terminal_idx;
        assert!(
            index >= -1 && (index < 0 || ((index as usize) < FT_SIZE_SLOTS
                && prediction.slots_valid.wrapping_shr(index as u32) & 1 != 0)),
            "BAC prediction terminal is outside the eligible slots"
        );
        let taken = index >= 0 && prediction.pred_target_valid;
        let term_slot = if taken {
            index as u8
        } else {
            (FT_SIZE_SLOTS - 1) as u8
        };
        let end_pc = window.window_base.wrapping_add((term_slot as u64).wrapping_add(1).wrapping_mul(2));
        let next_pc = if taken { prediction.pred_target } else { end_pc };
        self.ftq_insert.call(FTQInsertReq {
            tid: window.tid,
            start_pc: window.start_pc,
            end_pc,
            pred_target: if taken { prediction.pred_target } else { 0 },
            pred_target_valid: taken,
            is_branch: prediction.slots_valid != 0,
            term_kind: if taken { TermKind::Taken } else { TermKind::NoTerminal },
            term_slot: Some(term_slot),
            bb_idx: Some(prediction.bb_idx),
            window_base: window.window_base,
            slots_valid: prediction.slots_valid,
        });
        self.next_insert.set(BACInsertDelta {
            tid: window.tid,
            next_pc,
            full: self.ftq_is_full.call(window.tid),
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        if let Some(d) = self.next_step.try_consume() {
            self.state_bac_pc = d.bac_pc;
            self.state_status = d.status;
            self.state_suppress_start = d.suppress_start;
            self.state_pending_squash = d.pending_squash;
            self.state_train_buffer = d.train_buffer;
            self.state_train_companion = d.train_companion;
            self.state_companion_ready = d.companion_ready;
            probe!(
                self.state_train_census =
                    pure::training_census_merged(self.state_train_census, d.train_census)
            );
            probe!(self.state_perf_squashes += d.perf_squashes);
            probe!(self.retry_consumed += d.retry_consumed);
            probe!(self.retry_superseded += d.retry_superseded);
            self.state_l2 = d.l2;
        }
        if let Some((tid, pc, replay)) = self.next_lookahead.try_consume() {
            self.state_l2.lookahead_pc[tid] = pc;
            self.state_l2.windows_in_flight[tid] =
                self.state_l2.windows_in_flight[tid].wrapping_add(1);
            assert!(
                self.state_l2.windows_in_flight[tid] <= self.l2_in_flight_bound,
                "BAC windows_in_flight exceeded in-flight bound"
            );
            self.state_l2.replay_in_flight[tid] = replay;
        }
        if let Some(insert) = self.next_insert.try_consume() {
            self.state_bac_pc[insert.tid] = insert.next_pc;
            self.state_suppress_start[insert.tid] = false;
            self.state_status[insert.tid] = if insert.full {
                BAC_STATUS_FTQ_FULL
            } else {
                BAC_STATUS_RUNNING
            };
            probe!(self.state_perf_fts_inserted += 1);
        }
        if self.next_hist_full.try_consume().is_some() {
            probe!(self.state_perf_hist_full_rejects += 1);
        }
        let _ = self.pending_squash_resp.try_consume();
    }
}
