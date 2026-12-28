//! BACV2: Branch Address Calculator (v2 combined-FT frontend, CL), converted
//! from `bac_v2_cl.py` (`BAC_CL_v2_Block_Spec.md`, ADR-0047 / ADR-0051 /
//! ADR-0052).
//!
//! Architecture & invariants:
//! - Per-thread 2-bit FSM (`BAC_STATUS_IDLE`, `BAC_STATUS_RUNNING`,
//!   `BAC_STATUS_SQUASHING`, `BAC_STATUS_FTQ_FULL`), `state_bac_pc`, and
//!   `state_inflight` window descriptor.
//! - §3.2 Squash priority chain:
//!   * Retry any back-pressured `state_pending_squash[tid]` (R9: squashes are
//!     never dropped on `!bpu_squash.rdy()`).
//!   * Commit-time BPU release (`bpu_update`) when `commit_bb_idx` is `Some`.
//!   * Priority 1 Commit squash (corrective if `mispredict`, else bulk;
//!     C-02: supersedes any un-issued Decode squash; pulses `btb_flush` when
//!     `serialize_after_squash` is set).
//!   * Priority 3a Decode squash (corrective if `dec_bpu_branch_mispredict`,
//!     else bulk with anchor cascade: `dec_bpu_bb_idx` -> `ftq_bb_idx_covering`).
//!   * `Squashing` -> `Running` transition once pending squash slot is empty.
//! - §3.3 Combined-FT generation (order normative):
//!   * Entry test (`!ftq_is_full`), BTB window read (`btb_window_req`),
//!     start-PC filter (`wbase + 2 * offset >= start_pc`), `bpu_predict_ft`.
//!   * Registered response intake (`predict_resp_in`, no `vis = bypass` to break
//!     the `BACV2 <-> BPredUnitV2CL` §5 cycle) -> `FTQInsertReq` (`end_pc =
//!     wbase + 2 * (term_offset + 1)` on taken terminal, `wbase + FT_SIZE` on
//!     fall-through) -> advance `bac_pc` -> `FTQFull` check.

use crate::cl::params::{FT_SIZE, FT_SIZE_SLOTS, MAX_THREADS};
use crate::cl::types::{
    BACBackwardCtrlBus, BPUPredictFTReq, BPUPredictFTResp, BPUSquashReq, BPUSquashResp,
    BPUUpdateReq, BTBFlushReq, BTBWindowRecord, BTBWindowReq, BTBWindowResp, BranchType, FTQInsertReq,
    TermKind, BAC_STATUS_FTQ_FULL, BAC_STATUS_IDLE, BAC_STATUS_RUNNING, BAC_STATUS_SQUASHING,
    BPU_PREDICT_FT_RESP_EMPTY, BTB_WINDOW_REC_EMPTY, SQUASH_TYPE_BULK, SQUASH_TYPE_CORRECTIVE,
};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Pending};

const SQ_SRC_COMMIT: u8 = 0;
const SQ_SRC_DECODE: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct BACInflightWindow {
    pub valid: bool,
    pub start_pc: u64,
    pub window_base: u64,
    pub count: usize,
    pub records: [BTBWindowRecord; FT_SIZE_SLOTS],
    pub slots_valid: u16,
}

pub const BAC_INFLIGHT_EMPTY: BACInflightWindow = BACInflightWindow {
    valid: false,
    start_pc: 0,
    window_base: 0,
    count: 0,
    records: [BTB_WINDOW_REC_EMPTY; FT_SIZE_SLOTS],
    slots_valid: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PendingSquashSlot {
    pub valid: bool,
    pub source: u8,
    pub req: BPUSquashReq,
    pub redirect_pc: u64,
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
        is_call: false,
        is_uncond: false,
        inst_size: 1,
    },
    redirect_pc: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct BACStepDelta<const NT: usize> {
    bac_pc: [u64; NT],
    status: [u8; NT],
    inflight: [BACInflightWindow; NT],
    pending_squash: [PendingSquashSlot; NT],
    pred_resp_valid: bool,
    pred_resp: BPUPredictFTResp,
    perf_fts_inserted: u64,
    perf_hist_full_rejects: u64,
    perf_squashes: u64,
}

#[ratchet::cl_pure]
pub mod pure {
    use crate::cl::params::{FT_SIZE, FT_SIZE_SLOTS};
    use crate::cl::types::{BTBWindowRecord, BTBWindowResp, BTB_WINDOW_REC_EMPTY};

    pub fn align_down_ft(pc: u64) -> u64 {
        let mask = (FT_SIZE as u64).wrapping_sub(1);
        pc & !mask
    }

    pub fn size_bytes_to_enum(nbytes: u8) -> u8 {
        if nbytes == 4 {
            1
        } else {
            0
        }
    }

    /// Filter BTB window records to `wbase + 2 * offset >= start_pc` and compute `slots_valid`.
    pub fn filter_window(
        win: &BTBWindowResp<FT_SIZE_SLOTS>,
        wbase: u64,
        start_pc: u64,
    ) -> ([BTBWindowRecord; FT_SIZE_SLOTS], usize, u16) {
        let mut recs = [BTB_WINDOW_REC_EMPTY; FT_SIZE_SLOTS];
        let mut n = 0usize;
        let mut slots_valid = 0u16;
        let mut i = 0;
        while i < FT_SIZE_SLOTS {
            if i < win.count {
                let r = win.records[i];
                let key = wbase.wrapping_add((r.offset as u64).wrapping_mul(2));
                if r.valid && key >= start_pc {
                    recs[n] = r;
                    n = n.wrapping_add(1);
                    if r.offset < 16 {
                        slots_valid |= 1u16.wrapping_shl(r.offset as u32);
                    }
                }
            }
            i += 1;
        }
        (recs, n, slots_valid)
    }
}

#[cl_component]
pub struct BACV2<const NT: usize = MAX_THREADS> {
    #[state(default = [0; NT])]
    pub state_bac_pc: [u64; NT],
    #[state(default = [BAC_STATUS_IDLE; NT])]
    pub state_status: [u8; NT],
    #[state(default = [BAC_INFLIGHT_EMPTY; NT])]
    pub state_inflight: [BACInflightWindow; NT],
    #[state(default = [PENDING_SQUASH_EMPTY; NT])]
    pub state_pending_squash: [PendingSquashSlot; NT],

    // Registered BPU response intake (breaks BACV2 <-> BPredUnitV2CL §5 cycle).
    #[state(default = false)]
    state_pred_resp_valid: bool,
    #[state(default = BPU_PREDICT_FT_RESP_EMPTY)]
    state_pred_resp: BPUPredictFTResp,

    // Perf counters.
    #[state(default = 0)]
    pub state_perf_fts_inserted: u64,
    #[state(default = 0)]
    pub state_perf_hist_full_rejects: u64,
    #[state(default = 0)]
    pub state_perf_squashes: u64,

    // Layer-1 pending inputs.
    #[pending(vis = bypass)]
    pending_tick_req: Pending<BACBackwardCtrlBus<NT>>,
    #[pending(vis = bypass)]
    pending_deactivate: Pending<usize>,
    #[pending(vis = bypass)]
    pending_set_pc: Pending<(usize, u64)>,

    // Registered BPU responses (NO vis = bypass).
    #[pending]
    pending_pred_resp: Pending<BPUPredictFTResp>,
    #[pending]
    pending_squash_resp: Pending<BPUSquashResp>,

    // Staged commit delta.
    #[pending]
    next_step: Pending<BACStepDelta<NT>>,

    // Outbound Caller ports to BTB, BPU, and FTQ.
    #[caller]
    pub btb_window_req: Caller<BTBWindowReq, BTBWindowResp<FT_SIZE_SLOTS>>,
    #[caller]
    pub bpu_predict_ft: Caller<BPUPredictFTReq, ()>,
    #[caller]
    pub bpu_update: Caller<BPUUpdateReq, ()>,
    #[caller]
    pub bpu_squash: Caller<BPUSquashReq, ()>,
    #[caller]
    pub bpu_btb_flush: Caller<BTBFlushReq, ()>,
    #[caller]
    pub ftq_insert: Caller<FTQInsertReq, ()>,
    #[caller]
    pub ftq_squash: Caller<usize, ()>,
    #[caller]
    pub ftq_is_full: Caller<usize, bool>,
    #[caller]
    pub ftq_is_ready: Caller<usize, bool>,
    #[caller]
    pub ftq_bb_idx_covering: Caller<(usize, u64), Option<usize>>,
}

impl<const NT: usize> BACV2<NT> {
    pub fn construct() -> Self {
        assert!(NT >= 1);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const NT: usize> BACV2<NT> {
    #[callee(rdy = !self.pending_tick_req.valid(), vis = bypass)]
    pub fn tick_req(&mut self, req: BACBackwardCtrlBus<NT>) {
        self.pending_tick_req.set(req);
    }

    #[callee(rdy = !self.pending_deactivate.valid(), vis = bypass)]
    pub fn deactivate_thread(&mut self, tid: usize) {
        self.pending_deactivate.set(tid);
    }

    #[callee(rdy = !self.pending_set_pc.valid(), vis = bypass)]
    pub fn set_pc(&mut self, msg: (usize, u64)) {
        self.pending_set_pc.set(msg);
    }

    /// Registered response from BPredUnitV2CL::predict_resp (breaks §5 cycle).
    #[callee(rdy = !self.pending_pred_resp.valid())]
    pub fn predict_resp_in(&mut self, resp: BPUPredictFTResp) {
        self.pending_pred_resp.set(resp);
    }

    /// Registered response from BPredUnitV2CL::squash_resp (breaks §5 cycle).
    #[callee(rdy = !self.pending_squash_resp.valid())]
    pub fn squash_resp_in(&mut self, resp: BPUSquashResp) {
        self.pending_squash_resp.set(resp);
    }

    #[once]
    pub fn up_tick(&mut self) {
        let mut bac_pc = self.state_bac_pc;
        let mut status = self.state_status;
        let mut inflight = self.state_inflight;
        let mut pend_sq = self.state_pending_squash;
        let mut pred_resp_valid = self.state_pred_resp_valid;
        let mut pred_resp = self.state_pred_resp;
        let mut perf_fts = self.state_perf_fts_inserted;
        let mut perf_rej = self.state_perf_hist_full_rejects;
        let mut perf_sq = self.state_perf_squashes;

        if let Some((tid, pc)) = self.pending_set_pc.try_consume() {
            if tid < NT {
                bac_pc[tid] = pc;
            }
        }
        if let Some(tid) = self.pending_deactivate.try_consume() {
            if tid < NT {
                status[tid] = BAC_STATUS_IDLE;
                inflight[tid] = BAC_INFLIGHT_EMPTY;
                pend_sq[tid] = PENDING_SQUASH_EMPTY;
            }
        }

        let tick_opt = self.pending_tick_req.try_consume();

        let mut tid = 0;
        while tid < NT {
            let mut issued_sq = false;
            let mut squashed_now = false;

            // 1. Retry any back-pressured squash slot (R9: never drop).
            if pend_sq[tid].valid {
                if self.bpu_squash.rdy() {
                    self.bpu_squash.call(pend_sq[tid].req);
                    pend_sq[tid] = PENDING_SQUASH_EMPTY;
                    issued_sq = true;
                    squashed_now = true;
                }
            } else if status[tid] == BAC_STATUS_SQUASHING {
                status[tid] = BAC_STATUS_RUNNING;
            }

            // 2. Process backward-control bus (commit update, P1 commit squash, P3a decode squash).
            if let Some(ref tr) = tick_opt {
                let ci = tr.commit[tid];

                // Commit-time BPU release walk.
                if ci.commit_bb_idx.is_some() && self.bpu_update.rdy() {
                    self.bpu_update.call(BPUUpdateReq {
                        valid: true,
                        bb_idx: ci.commit_bb_idx,
                        tid,
                    });
                }

                // Priority 1: Commit squash (supersedes un-issued decode squash).
                if ci.squash {
                    let sq_type = if ci.mispredict {
                        SQUASH_TYPE_CORRECTIVE
                    } else {
                        SQUASH_TYPE_BULK
                    };
                    let anchor = match ci.bb_idx {
                        Some(b) => b,
                        None => 0,
                    };
                    let req = BPUSquashReq {
                        valid: true,
                        squash_type: sq_type,
                        bb_idx: anchor,
                        tid,
                        pc: ci.misp_pc,
                        target: ci.pc,
                        taken: ci.branch_taken,
                        br_type: ci.misp_branch_type,
                        is_call: ci.misp_is_call,
                        is_uncond: ci.misp_is_uncond,
                        inst_size: pure::size_bytes_to_enum(ci.misp_inst_size_bytes),
                    };
                    if pend_sq[tid].valid && pend_sq[tid].source == SQ_SRC_DECODE {
                        pend_sq[tid] = PENDING_SQUASH_EMPTY;
                    }
                    if !issued_sq && !pend_sq[tid].valid && self.bpu_squash.rdy() {
                        self.bpu_squash.call(req);
                        issued_sq = true;
                    } else if !pend_sq[tid].valid {
                        pend_sq[tid] = PendingSquashSlot {
                            valid: true,
                            source: SQ_SRC_COMMIT,
                            req,
                            redirect_pc: ci.pc,
                        };
                    }
                    if ci.serialize_after_squash && self.bpu_btb_flush.rdy() {
                        self.bpu_btb_flush.call(BTBFlushReq { valid: true });
                    }
                    if self.ftq_squash.rdy() {
                        self.ftq_squash.call(tid);
                    }
                    bac_pc[tid] = ci.pc;
                    status[tid] = BAC_STATUS_SQUASHING;
                    inflight[tid] = BAC_INFLIGHT_EMPTY;
                    pred_resp_valid = false;
                    pred_resp = BPU_PREDICT_FT_RESP_EMPTY;
                    perf_sq = perf_sq.wrapping_add(1);
                    squashed_now = true;
                } else if tr.dec_bpu_squash && tr.dec_bpu_tid == tid && !issued_sq && !pend_sq[tid].valid {
                    // Priority 3a: Decode squash.
                    let anchor = match tr.dec_bpu_bb_idx {
                        Some(b) => b,
                        None => {
                            let cov = if self.ftq_bb_idx_covering.rdy() {
                                self.ftq_bb_idx_covering.call((tid, tr.dec_bpu_pc))
                            } else {
                                None
                            };
                            match cov {
                                Some(b) => b,
                                None => 0,
                            }
                        }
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
                        is_call: tr.dec_bpu_is_call,
                        is_uncond: tr.dec_bpu_is_uncond,
                        inst_size: tr.dec_bpu_inst_size,
                    };
                    if self.bpu_squash.rdy() {
                        self.bpu_squash.call(req);
                        issued_sq = true;
                    } else {
                        pend_sq[tid] = PendingSquashSlot {
                            valid: true,
                            source: SQ_SRC_DECODE,
                            req,
                            redirect_pc: tr.dec_bpu_next_pc,
                        };
                    }
                    if self.ftq_squash.rdy() {
                        self.ftq_squash.call(tid);
                    }
                    bac_pc[tid] = tr.dec_bpu_next_pc;
                    status[tid] = BAC_STATUS_SQUASHING;
                    inflight[tid] = BAC_INFLIGHT_EMPTY;
                    pred_resp_valid = false;
                    pred_resp = BPU_PREDICT_FT_RESP_EMPTY;
                    perf_sq = perf_sq.wrapping_add(1);
                    squashed_now = true;
                }
            }

            // 3. Consume registered BPU predict response (if any, and not squashed this cycle).
            if !squashed_now && pred_resp_valid && inflight[tid].valid {
                let inf = inflight[tid];
                let pr = pred_resp;
                pred_resp_valid = false;
                pred_resp = BPU_PREDICT_FT_RESP_EMPTY;
                inflight[tid] = BAC_INFLIGHT_EMPTY;

                if pr.hist_full || !pr.valid {
                    // True backpressure: hold bac_pc, emit nothing.
                    perf_rej = perf_rej.wrapping_add(1);
                } else {
                    let (end_pc, next_pc, is_branch, term_kind, term_slot, pred_target) =
                        if pr.terminal_idx >= 0
                            && (pr.terminal_idx as usize) < inf.count
                            && pr.pred_target != 0
                        {
                            let trec = inf.records[pr.terminal_idx as usize];
                            let epc = inf
                                .window_base
                                .wrapping_add(((trec.offset as u64).wrapping_add(1)).wrapping_mul(2));
                            (
                                epc,
                                pr.pred_target,
                                true,
                                TermKind::Taken,
                                Some(trec.offset),
                                pr.pred_target,
                            )
                        } else {
                            let epc = inf.window_base.wrapping_add(FT_SIZE as u64);
                            (epc, epc, inf.count > 0, TermKind::NoTerminal, None, 0)
                        };
                    if self.ftq_insert.rdy() {
                        self.ftq_insert.call(FTQInsertReq {
                            tid,
                            start_pc: inf.start_pc,
                            end_pc,
                            pred_target,
                            is_branch,
                            term_kind,
                            term_slot,
                            bb_idx: Some(pr.bb_idx),
                            window_base: inf.window_base,
                            slots_valid: inf.slots_valid,
                        });
                        bac_pc[tid] = next_pc;
                        perf_fts = perf_fts.wrapping_add(1);
                    }
                }
            }

            // 4. FTQ readiness / fullness FSM transitions (P6, P7, P9, P10).
            if !squashed_now && status[tid] != BAC_STATUS_SQUASHING {
                let ftq_ready = if self.ftq_is_ready.rdy() {
                    self.ftq_is_ready.call(tid)
                } else {
                    true
                };
                let ftq_full = if self.ftq_is_full.rdy() {
                    self.ftq_is_full.call(tid)
                } else {
                    false
                };
                if !ftq_ready {
                    status[tid] = BAC_STATUS_IDLE;
                } else if ftq_full {
                    status[tid] = BAC_STATUS_FTQ_FULL;
                } else if status[tid] == BAC_STATUS_IDLE || status[tid] == BAC_STATUS_FTQ_FULL {
                    status[tid] = BAC_STATUS_RUNNING;
                }
            }

            // 5. §3.3 Combined-FT generation: when Running, no in-flight predict, and FTQ not full.
            if !squashed_now
                && status[tid] == BAC_STATUS_RUNNING
                && !inflight[tid].valid
                && self.bpu_predict_ft.rdy()
                && self.btb_window_req.rdy()
            {
                let start_pc = bac_pc[tid];
                let wbase = pure::align_down_ft(start_pc);
                let win = self
                    .btb_window_req
                    .call(BTBWindowReq { start_pc, tid });
                let (recs, count, slots_valid) = pure::filter_window(&win, wbase, start_pc);

                self.bpu_predict_ft.call(BPUPredictFTReq {
                    valid: true,
                    tid,
                    start_pc,
                    window_base: wbase,
                    count,
                    records: recs,
                });
                inflight[tid] = BACInflightWindow {
                    valid: true,
                    start_pc,
                    window_base: wbase,
                    count,
                    records: recs,
                    slots_valid,
                };
            }

            let _ = issued_sq;
            tid += 1;
        }

        self.next_step.set(BACStepDelta {
            bac_pc,
            status,
            inflight,
            pending_squash: pend_sq,
            pred_resp_valid,
            pred_resp,
            perf_fts_inserted: perf_fts,
            perf_hist_full_rejects: perf_rej,
            perf_squashes: perf_sq,
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        if let Some(d) = self.next_step.try_consume() {
            self.state_bac_pc = d.bac_pc;
            self.state_status = d.status;
            self.state_inflight = d.inflight;
            self.state_pending_squash = d.pending_squash;
            self.state_pred_resp_valid = d.pred_resp_valid;
            self.state_pred_resp = d.pred_resp;
            self.state_perf_fts_inserted = d.perf_fts_inserted;
            self.state_perf_hist_full_rejects = d.perf_hist_full_rejects;
            self.state_perf_squashes = d.perf_squashes;
        }
        if let Some(pr) = self.pending_pred_resp.try_consume() {
            self.state_pred_resp_valid = true;
            self.state_pred_resp = pr;
        }
        let _ = self.pending_squash_resp.try_consume();
    }
}
