//! WriteBack: Phase C completion buffer, ADR-0057 3-phase drain/per-class
//! writeback crossbar, ADR-0033 value-bypass CAM, and P7 position-domain
//! squash filtering, converted from `write_back_cl.py`.
//!
//! Timing & structure:
//! - `fu_complete`, `lsq_execute_resp`, `direct_complete` (family 0..5),
//!   `ro_inst_issued` (family 0..5), `ic_squash`, and `ic_rob_squash_hold`
//!   buffer into pending slots/batches; `#[commit]` applies inserts to
//!   `completion_buf`, commits processed/report-emitted flags, clears
//!   processed slots, updates `in_flight_count`, and maintains/auto-clears
//!   the per-thread squash window.
//! - `bypass_query` (family 0..5) scans `completion_buf`,
//!   `pending_fu_inserts`, and `pending_lsq_inserts` (ignoring squashed
//!   entries, including same-cycle `ic_squash`).
//! - `up_process` (`#[once]`) runs the 3-phase ADR-0057 pass:
//!   - Phase 0: oldest-mispredict pre-scan marks younger completions squashed.
//!   - Phase 1: per-thread oldest-first branch report drain (`resolve` +
//!     `mispredict` as one gated beat).
//!   - Phase 2: slot-ordered per-class budgeted scan (squashed free;
//!     multi-class bundles defer whole; faulting completions suppress all
//!     state-writing outputs while retaining ROB/fault reporting).

use crate::cl::params::{
    FLAT_INDEX_BASE_FFLAGS, FLAT_INDEX_BASE_MISC, ISSUE_WIDTH_BRANCH, MAX_DEST_REGS, MAX_MISC_REGS,
    MAX_THREADS, MAX_WIDTH, NUM_CLUSTERS, NUM_RENAMEABLE_CLASSES, WRITEBACK_WIDTH_CC,
    WRITEBACK_WIDTH_CONTROL, WRITEBACK_WIDTH_FFLAGS, WRITEBACK_WIDTH_FLOAT, WRITEBACK_WIDTH_INT,
    WRITEBACK_WIDTH_MAT, WRITEBACK_WIDTH_VEC, WRITEBACK_WIDTH_VEC_ELEM, WRITEBACK_WIDTH_VEC_PRED,
    WRITE_PORTS_CC, WRITE_PORTS_FFLAGS, WRITE_PORTS_FLOAT, WRITE_PORTS_INT, WRITE_PORTS_MAT,
    WRITE_PORTS_VEC, WRITE_PORTS_VEC_ELEM, WRITE_PORTS_VEC_PRED,
};
use crate::cl::types::{
    FUCompleteBundle, FaultInfo, LSQExecuteRespBundle, PhysRegId, WBFaultEvent, WBMispredictEvent,
    WBReportQuery, WBResolveEvent, WBToROBUpdate, FAULT_NONE, FU_COMPLETE_EMPTY, PHYS_REG_ZERO,
    REG_CLASS_CC, REG_CLASS_FFLAGS, REG_CLASS_FLOAT, REG_CLASS_INT, REG_CLASS_MAT, REG_CLASS_VEC,
    REG_CLASS_VEC_ELEM, REG_CLASS_VEC_PRED,
};
use ratchet::{
    cl_component, cl_impl, probe, Caller, ClTrace, Next, Pending, PendingBatch, ProbeState, ProbeVal};

/// Buffered `ic_squash` request (P7 position-domain squash window).
#[derive(Clone, Copy, Debug, ClTrace)]
pub struct WbSquashReq {
    pub tid: usize,
    pub seqnum: ProbeVal<u64>,
    pub max_seqnum: ProbeVal<u64>,
    pub boundary_pos: Option<u64>,
    pub max_sn_pos: Option<u64>,
}

#[ratchet::cl_pure]
pub mod pure {
    use crate::cl::params::{
        FLAT_INDEX_BASE_CC, FLAT_INDEX_BASE_FFLAGS, FLAT_INDEX_BASE_FLOAT, FLAT_INDEX_BASE_INT,
        FLAT_INDEX_BASE_MAT, FLAT_INDEX_BASE_MISC, FLAT_INDEX_BASE_VEC, FLAT_INDEX_BASE_VEC_ELEM,
        FLAT_INDEX_BASE_VEC_PRED, MAX_DEST_REGS,
    };
    use crate::cl::types::{
        FUCompleteBundle, FUDestResult, LSQExecuteRespBundle, FU_DEST_RESULT_EMPTY,
    };

    /// Map a physical register flat index to its renameable class (0..8), or
    /// `None` if outside the renameable ranges.
    pub fn class_of_phys_reg(flat_index: usize) -> Option<usize> {
        let bases = [
            FLAT_INDEX_BASE_INT,
            FLAT_INDEX_BASE_FLOAT,
            FLAT_INDEX_BASE_VEC,
            FLAT_INDEX_BASE_VEC_ELEM,
            FLAT_INDEX_BASE_VEC_PRED,
            FLAT_INDEX_BASE_MAT,
            FLAT_INDEX_BASE_CC,
            FLAT_INDEX_BASE_FFLAGS,
        ];
        let mut cls = 0usize;
        while cls < 8 {
            let base = bases[cls];
            let upper = if cls + 1 < 8 {
                bases[cls + 1]
            } else {
                FLAT_INDEX_BASE_MISC
            };
            if flat_index >= base && flat_index < upper {
                return Some(cls);
            }
            cls += 1;
        }
        None
    }

    /// Convert an `LSQExecuteRespBundle` into a unified `FUCompleteBundle`.
    pub fn lsq_resp_to_fu_bundle(
        resp: LSQExecuteRespBundle<MAX_DEST_REGS>,
    ) -> FUCompleteBundle<MAX_DEST_REGS> {
        let eff_dest_count = if resp.dest_valid { resp.dest_count } else { 0 };
        let mut wbinfo = resp.wbinfo;
        wbinfo.cluster_id = resp.cluster_id;
        wbinfo.iq_local_id = resp.iq_local_id;
        let mut result_data = [FU_DEST_RESULT_EMPTY; MAX_DEST_REGS];
        if eff_dest_count > 0 {
            result_data[0] = FUDestResult {
                valid: true,
                data: if resp.vec_result_valid {
                    resp.vec_result
                } else {
                    resp.result as u128
                },
            };
        }
        FUCompleteBundle {
            valid: resp.valid,
            seqnum: resp.seqnum,
            tid: resp.tid,
            rob_idx: resp.rob_idx,
            rob_gen: resp.rob_gen,
            alloc_no: resp.alloc_no,
            sre_id: None,
            squashed: resp.squashed,
            result_data,
            dest_count: eff_dest_count,
            eff_addr: 0,
            fault_detect: resp.fault_info.fault_valid,
            fault_type: resp.fault_info.fault_code,
            branch_taken: false,
            branch_mispredict: false,
            actual_target: 0,
            is_branch: false,
            decr_wb_outstanding: false,
            fault_info: resp.fault_info,
            is_sc: resp.is_sc,
            sc_bypass: false,
            trap_redirect: 0,
            lq_idx: None,
            sq_idx: None,
            wbinfo,
            fp_flags: 0,
            trap_updates: None,
            mmu_fence: None,
        }
    }
}

#[cl_component]
pub struct WriteBack<const MAX_W: usize = MAX_WIDTH, const NUM_THREADS: usize = MAX_THREADS> {
    // Persistent completion buffer and per-slot metadata.
    #[state(default = [FU_COMPLETE_EMPTY; MAX_W])]
    pub completion_buf: [FUCompleteBundle<MAX_DEST_REGS>; MAX_W],
    #[state(default = [false; MAX_W])]
    pub completion_processed: [bool; MAX_W],
    #[state(default = 0)]
    pub next_slot: usize,
    #[state(default = 0)]
    pub buf_used: usize,
    #[state(default = [0; MAX_W])]
    pub bundle_class_mask: [u16; MAX_W],
    #[state(default = [false; MAX_W])]
    pub bundle_is_branch: [bool; MAX_W],
    #[state(default = [false; MAX_W])]
    pub report_emitted: [bool; MAX_W],
    #[probe(state, layer = "perf", default = 0)]
    pub insert_drop_count: ProbeState<usize>,

    // Per-thread in-flight counter (signed for standalone tests without ro_inst_issued)
    // and P7 position-domain squash window.
    #[state(default = [0; NUM_THREADS])]
    pub in_flight_count: [i64; NUM_THREADS],
    #[state(default = [ProbeVal::new(0); NUM_THREADS])]
    pub squash_boundary: [ProbeVal<u64>; NUM_THREADS],
    #[state(default = [ProbeVal::new(0); NUM_THREADS])]
    pub squash_max_seqnum: [ProbeVal<u64>; NUM_THREADS],
    #[state(default = [None; NUM_THREADS])]
    pub squash_pos: [Option<u64>; NUM_THREADS],
    #[state(default = [None; NUM_THREADS])]
    pub squash_max_pos: [Option<u64>; NUM_THREADS],
    #[state(default = [false; NUM_THREADS])]
    pub rob_squash_hold: [bool; NUM_THREADS],

    // Next-cycle staging from up_process -> commit.
    #[next]
    processed_next: Next<[bool; MAX_W]>,
    #[next]
    report_emitted_next: Next<[bool; MAX_W]>,
    #[next]
    squashed_marks_next: Next<[bool; MAX_W]>,

    // Input pending batches/slots.
    #[pending(vis = bypass)]
    pending_fu_inserts: PendingBatch<FUCompleteBundle<MAX_DEST_REGS>, MAX_W>,
    #[pending(vis = bypass)]
    pending_lsq_inserts: PendingBatch<FUCompleteBundle<MAX_DEST_REGS>, MAX_W>,
    #[pending]
    pending_direct: [PendingBatch<FUCompleteBundle<MAX_DEST_REGS>, MAX_W>; NUM_CLUSTERS],
    #[pending]
    pending_issued: [PendingBatch<usize, MAX_W>; NUM_CLUSTERS],
    #[pending(vis = bypass)]
    pending_squash: Pending<WbSquashReq>,
    #[pending]
    pending_rob_squash_hold: PendingBatch<(usize, bool), 8>,

    // Per-class PRF write caller arrays + CSRFile fflags write callers.
    #[caller]
    pub rf_write_int: Vec<Caller<(usize, u64), ()>>,
    #[caller]
    pub rf_write_float: Vec<Caller<(usize, u64), ()>>,
    #[caller]
    pub rf_write_vec: Vec<Caller<(usize, u128), ()>>,
    #[caller]
    pub rf_write_vecelem: Vec<Caller<(usize, u64), ()>>,
    #[caller]
    pub rf_write_vecpred: Vec<Caller<(usize, u64), ()>>,
    #[caller]
    pub rf_write_mat: Vec<Caller<(usize, u128), ()>>,
    #[caller]
    pub rf_write_cc: Vec<Caller<(usize, u64), ()>>,
    #[caller]
    pub fflags_write: Vec<Caller<(usize, u8), ()>>,

    // Control / CSR / ROB callers.
    #[caller]
    pub wb_csr_write: Caller<(usize, u32, u64), ()>,
    #[caller]
    pub wb_mispredict_handler: Caller<WBMispredictEvent, ()>,
    #[caller]
    pub wb_resolve_handler: Caller<WBResolveEvent, ()>,
    #[caller]
    pub wb_report_query: Caller<WBReportQuery, bool>,
    #[caller]
    pub wb_fault: Caller<WBFaultEvent, ()>,
    #[caller]
    pub wb_rob_update: Caller<WBToROBUpdate<MAX_W, MAX_DEST_REGS>, ()>,

    // Construct-time width configuration.
    pub wb_width_per_class: [usize; NUM_RENAMEABLE_CLASSES],
    pub write_ports_per_class: [usize; NUM_RENAMEABLE_CLASSES],
    pub resolve_drain_width: usize,
    pub control_width: usize,
}

impl<const MAX_W: usize, const NUM_THREADS: usize> WriteBack<MAX_W, NUM_THREADS> {
    pub fn construct(
        wb_width_per_class: [usize; NUM_RENAMEABLE_CLASSES],
        write_ports_per_class: [usize; NUM_RENAMEABLE_CLASSES],
        resolve_drain_width: usize,
        control_width: usize,
    ) -> Self {
        let mut s = Self::cl_new(
            wb_width_per_class,
            write_ports_per_class,
            resolve_drain_width,
            control_width,
        );
        s.rf_write_int = (0..write_ports_per_class[REG_CLASS_INT])
            .map(|_| Caller::unbound())
            .collect();
        s.rf_write_float = (0..write_ports_per_class[REG_CLASS_FLOAT])
            .map(|_| Caller::unbound())
            .collect();
        s.rf_write_vec = (0..write_ports_per_class[REG_CLASS_VEC])
            .map(|_| Caller::unbound())
            .collect();
        s.rf_write_vecelem = (0..write_ports_per_class[REG_CLASS_VEC_ELEM])
            .map(|_| Caller::unbound())
            .collect();
        s.rf_write_vecpred = (0..write_ports_per_class[REG_CLASS_VEC_PRED])
            .map(|_| Caller::unbound())
            .collect();
        s.rf_write_mat = (0..write_ports_per_class[REG_CLASS_MAT])
            .map(|_| Caller::unbound())
            .collect();
        s.rf_write_cc = (0..write_ports_per_class[REG_CLASS_CC])
            .map(|_| Caller::unbound())
            .collect();
        s.fflags_write = (0..write_ports_per_class[REG_CLASS_FFLAGS])
            .map(|_| Caller::unbound())
            .collect();
        s
    }

    pub fn construct_default() -> Self {
        Self::construct(
            [
                WRITEBACK_WIDTH_INT,
                WRITEBACK_WIDTH_FLOAT,
                WRITEBACK_WIDTH_VEC,
                WRITEBACK_WIDTH_VEC_ELEM,
                WRITEBACK_WIDTH_VEC_PRED,
                WRITEBACK_WIDTH_MAT,
                WRITEBACK_WIDTH_CC,
                WRITEBACK_WIDTH_FFLAGS,
            ],
            [
                WRITE_PORTS_INT,
                WRITE_PORTS_FLOAT,
                WRITE_PORTS_VEC,
                WRITE_PORTS_VEC_ELEM,
                WRITE_PORTS_VEC_PRED,
                WRITE_PORTS_MAT,
                WRITE_PORTS_CC,
                WRITE_PORTS_FFLAGS,
            ],
            ISSUE_WIDTH_BRANCH,
            WRITEBACK_WIDTH_CONTROL,
        )
    }
}

#[cl_impl]
impl<const MAX_W: usize, const NUM_THREADS: usize> WriteBack<MAX_W, NUM_THREADS> {
    fn is_squashed_by(
        &self,
        b: FUCompleteBundle<MAX_DEST_REGS>,
        sq_opt: Option<WbSquashReq>,
    ) -> bool {
        if let Some(sq) = sq_opt {
            if b.tid == sq.tid {
                if let Some(bpos) = sq.boundary_pos {
                    if b.alloc_no > bpos {
                        return true;
                    }
                }
            }
        }
        false
    }

    #[callee(vis = bypass)]
    pub fn fu_complete(&mut self, bundle: FUCompleteBundle<MAX_DEST_REGS>) {
        self.pending_fu_inserts.push(bundle);
    }

    #[callee(
        rdy = self.buf_used + self.pending_fu_inserts.len() + self.pending_lsq_inserts.len() < MAX_W,
        vis = bypass
    )]
    pub fn lsq_execute_resp(&mut self, resp: LSQExecuteRespBundle<MAX_DEST_REGS>) {
        let bundle = pure::lsq_resp_to_fu_bundle(resp);
        self.pending_lsq_inserts.push(bundle);
    }

    /// Per-cluster short-circuit completion from ReadOperand (family 0..5).
    #[callee(family)]
    pub fn direct_complete(&mut self, port: usize, bundle: FUCompleteBundle<MAX_DEST_REGS>) {
        self.pending_direct[port].push(bundle);
    }

    /// Per-cluster issued notification from ReadOperand (family 0..5).
    #[callee(family)]
    pub fn ro_inst_issued(&mut self, port: usize, tid: usize) {
        self.pending_issued[port].push(tid);
    }

    /// Squash broadcast from IEWControl (P7 position-domain boundary).
    #[callee(vis = bypass)]
    pub fn ic_squash(&mut self, req: WbSquashReq) {
        self.pending_squash.set(req);
    }

    /// Per-thread ROB-squash-walk-active level from IEWControl (P2 arm b).
    #[callee]
    pub fn ic_rob_squash_hold(&mut self, tid: usize, active: bool) {
        self.pending_rob_squash_hold.push((tid, active));
    }

    /// ADR 0033 §10 value-bypass CAM over `completion_buf` plus same-cycle
    /// `fu_complete` / `lsq_execute_resp` inserts (family 0..5 for RO clusters).
    #[callee(family)]
    pub fn bypass_query(&self, _port: usize, phys_reg_flat: usize) -> (bool, u128) {
        let sq_opt = if self.pending_squash.valid() {
            Some(self.pending_squash.peek())
        } else {
            None
        };
        let mut slot = 0;
        while slot < MAX_W {
            let b = self.completion_buf[slot];
            if b.valid && !b.squashed && !self.is_squashed_by(b, sq_opt) {
                let mut d = 0;
                while d < MAX_DEST_REGS {
                    if d >= b.dest_count {
                        break;
                    }
                    if b.wbinfo.dest_phys_reg[d] == phys_reg_flat {
                        return (true, b.result_data[d].data);
                    }
                    d += 1;
                }
            }
            slot += 1;
        }
        for b in self.pending_fu_inserts.as_slice() {
            if b.valid && !b.squashed && !self.is_squashed_by(*b, sq_opt) {
                let mut d = 0;
                while d < MAX_DEST_REGS {
                    if d >= b.dest_count {
                        break;
                    }
                    if b.wbinfo.dest_phys_reg[d] == phys_reg_flat {
                        return (true, b.result_data[d].data);
                    }
                    d += 1;
                }
            }
        }
        for b in self.pending_lsq_inserts.as_slice() {
            if b.valid && !b.squashed && !self.is_squashed_by(*b, sq_opt) {
                let mut d = 0;
                while d < MAX_DEST_REGS {
                    if d >= b.dest_count {
                        break;
                    }
                    if b.wbinfo.dest_phys_reg[d] == phys_reg_flat {
                        return (true, b.result_data[d].data);
                    }
                    d += 1;
                }
            }
        }
        (false, 0)
    }

    /// ADR-0057 3-phase completion pass: Phase 0 pre-scan, Phase 1 branch
    /// report drain, Phase 2 per-class budgeted writeback + ROB update.
    #[once]
    pub fn up_process(&mut self) {
        let mut buf = self.completion_buf;
        let mut squashed_marks = [false; MAX_W];
        let mut proc = [false; MAX_W];
        let mut rep_emitted = [false; MAX_W];

        // Apply same-cycle ic_squash direct marks onto our working copy.
        if self.pending_squash.valid() {
            let sq = self.pending_squash.peek();
            let mut slot = 0;
            while slot < MAX_W {
                if buf[slot].valid && buf[slot].tid == sq.tid {
                    let bpos = match sq.boundary_pos {
                        Some(p) => p,
                        None => panic!(
                            "P7: WB ic_squash direct mark without a boundary position"
                        ),
                    };
                    if buf[slot].alloc_no > bpos {
                        buf[slot].squashed = true;
                        squashed_marks[slot] = true;
                    }
                }
                slot += 1;
            }
        }

        // Phase 0: find oldest non-squashed, unprocessed mispredict per thread
        // and mark all younger completions in buf as squashed.
        let mut oldest_mispredict_pos: [Option<u64>; NUM_THREADS] = [None; NUM_THREADS];
        let mut any_mispredict = false;
        let mut slot = 0;
        while slot < MAX_W {
            let b = buf[slot];
            if b.valid
                && !self.completion_processed[slot]
                && !b.squashed
                && b.branch_mispredict
            {
                let tid = b.tid;
                let mut wrong_path = false;
                if let Some(spos) = self.squash_pos[tid] {
                    let smax = self.squash_max_pos[tid].unwrap();
                    if b.alloc_no > spos && b.alloc_no <= smax {
                        wrong_path = true;
                    }
                }
                if !wrong_path {
                    let is_older = match oldest_mispredict_pos[tid] {
                        None => true,
                        Some(prev) => b.alloc_no < prev,
                    };
                    if is_older {
                        oldest_mispredict_pos[tid] = Some(b.alloc_no);
                        any_mispredict = true;
                    }
                }
            }
            slot += 1;
        }
        if any_mispredict {
            let mut tid = 0;
            while tid < NUM_THREADS {
                if let Some(mpos) = oldest_mispredict_pos[tid] {
                    let mut s = 0;
                    while s < MAX_W {
                        if buf[s].valid && buf[s].tid == tid && buf[s].alloc_no > mpos {
                            buf[s].squashed = true;
                            squashed_marks[s] = true;
                        }
                        s += 1;
                    }
                }
                tid += 1;
            }
        }

        // Phase 1: per-thread oldest-first branch report drain.
        let mut tid = 0;
        while tid < NUM_THREADS {
            let mut branch_slots = [0usize; MAX_W];
            let mut bcount = 0usize;
            let mut s = 0;
            while s < MAX_W {
                if buf[s].valid && buf[s].tid == tid && self.bundle_is_branch[s] {
                    branch_slots[bcount] = s;
                    bcount += 1;
                }
                s += 1;
            }
            // Stable insertion sort by (alloc_no, slot).
            let mut i = 1;
            while i < bcount {
                let key = branch_slots[i];
                let key_an = buf[key].alloc_no;
                let mut j = i;
                while j > 0 && buf[branch_slots[j - 1]].alloc_no > key_an {
                    branch_slots[j] = branch_slots[j - 1];
                    j -= 1;
                }
                branch_slots[j] = key;
                i += 1;
            }

            let mut drained = 0usize;
            let mut bi = 0;
            while bi < bcount && drained < self.resolve_drain_width {
                let s = branch_slots[bi];
                let b = buf[s];
                if !self.completion_processed[s] && !self.report_emitted[s] && !rep_emitted[s] {
                    let mut is_sq = b.squashed;
                    if !is_sq && self.squash_pos[tid].is_some() {
                        let spos = match self.squash_pos[tid] {
                            Some(p) => p,
                            None => panic!(
                                "P7: WB Phase-1 active window without its position twin"
                            ),
                        };
                        let smax = self.squash_max_pos[tid].unwrap();
                        if b.alloc_no > spos && b.alloc_no <= smax {
                            is_sq = true;
                        }
                    }
                    if !is_sq {
                        let need_resolve = b.is_branch && !b.fault_detect && !b.fault_info.fault_valid;
                        let need_corr = b.branch_mispredict;
                        if need_resolve || need_corr {
                            let gate_ok = match self.wb_report_query.try_call(WBReportQuery {
                                tid,
                                need_resolve,
                                need_corrective: need_corr,
                            }) {
                                Some(ok) => ok,
                                None => true,
                            };
                            if !gate_ok
                                || (need_resolve && !self.wb_resolve_handler.rdy())
                                || (need_corr && !self.wb_mispredict_handler.rdy())
                            {
                                break;
                            }
                            if need_resolve {
                                self.wb_resolve_handler.call(WBResolveEvent {
                                    seqnum: b.seqnum,
                                    tid: b.tid,
                                    rob_idx: b.rob_idx,
                                    rob_gen: b.rob_gen,
                                    taken: b.branch_taken,
                                    target: b.actual_target,
                                    mispredict: b.branch_mispredict,
                                });
                            }
                            if need_corr {
                                let _ = self.wb_mispredict_handler.try_call(WBMispredictEvent {
                                    seqnum: b.seqnum,
                                    tid: b.tid,
                                    actual_target: b.actual_target,
                                    branch_taken: b.branch_taken,
                                    rob_idx: b.rob_idx,
                                    rob_gen: b.rob_gen,
                                    sre_id: b.sre_id,
                                });
                            }
                            rep_emitted[s] = true;
                            drained += 1;
                        }
                    }
                }
                bi += 1;
            }
            tid += 1;
        }

        // Phase 2: slot-ordered per-class budgeted scan.
        let mut port_alloc = [0usize; NUM_RENAMEABLE_CLASSES];
        let mut control_used = [0usize; NUM_THREADS];
        let mut rob_update = WBToROBUpdate {
            valid: [false; MAX_W],
            seqnum: [ProbeVal::new(0); MAX_W],
            rob_idx: [0; MAX_W],
            rob_gen: [0; MAX_W],
            tid: [0; MAX_W],
            dest_reg: [[PHYS_REG_ZERO; MAX_DEST_REGS]; MAX_W],
            result: [[0; MAX_DEST_REGS]; MAX_W],
            fault: [FAULT_NONE; MAX_W],
            set_completed: [false; MAX_W],
            set_can_commit: [false; MAX_W],
            branch_taken: [false; MAX_W],
            branch_mispredict: [false; MAX_W],
            effective_addr: [0; MAX_W],
            misc_reg_val: [[0; MAX_MISC_REGS]; MAX_W],
            fflags_val: [0; MAX_W],
            trap_updates: [None; MAX_W],
            mmu_fence: [None; MAX_W],
            size: 0,
        };
        let mut wb_slot = 0usize;
        let mut non_squashed_count = 0usize;

        let mut s = 0;
        while s < MAX_W {
            let b = buf[s];
            if b.valid && !self.completion_processed[s] && !proc[s] {
                let mut is_sq = b.squashed;
                if !is_sq && self.squash_pos[b.tid].is_some() {
                    let spos = match self.squash_pos[b.tid] {
                        Some(p) => p,
                        None => panic!(
                            "P7: WB main-loop active window without its position twin"
                        ),
                    };
                    let smax = self.squash_max_pos[b.tid].unwrap();
                    if b.alloc_no > spos && b.alloc_no <= smax {
                        is_sq = true;
                    }
                }

                if is_sq {
                    // ADR-0057 §3: squashed bundles process free.
                    proc[s] = true;
                } else {
                    let reported = self.report_emitted[s] || rep_emitted[s];
                    let mut defer = false;
                    if b.is_branch && !b.fault_detect && !b.fault_info.fault_valid && !reported {
                        defer = true;
                    } else if b.branch_mispredict && !reported {
                        let gate_ok = match self.wb_report_query.try_call(WBReportQuery {
                            tid: b.tid,
                            need_resolve: false,
                            need_corrective: true,
                        }) {
                            Some(ok) => ok,
                            None => true,
                        };
                        if !gate_ok {
                            defer = true;
                        }
                    }

                    let mask = self.bundle_class_mask[s];
                    let mut port_of: [Option<usize>; NUM_RENAMEABLE_CLASSES] =
                        [None; NUM_RENAMEABLE_CLASSES];

                    if !defer {
                        if mask == 0 {
                            if control_used[b.tid] >= self.control_width {
                                defer = true;
                            } else {
                                control_used[b.tid] += 1;
                            }
                        } else {
                            let mut cls = 0;
                            while cls < NUM_RENAMEABLE_CLASSES {
                                if (mask & (1u16.wrapping_shl(cls as u32))) != 0 {
                                    if port_alloc[cls] >= self.wb_width_per_class[cls]
                                        || port_alloc[cls] >= self.write_ports_per_class[cls]
                                    {
                                        defer = true;
                                        break;
                                    }
                                }
                                cls += 1;
                            }
                            if !defer {
                                let mut cls = 0;
                                while cls < NUM_RENAMEABLE_CLASSES {
                                    if (mask & (1u16.wrapping_shl(cls as u32))) != 0 {
                                        port_of[cls] = Some(port_alloc[cls]);
                                        port_alloc[cls] += 1;
                                    }
                                    cls += 1;
                                }
                            }
                        }
                    }

                    if !defer {
                        let is_fault = b.fault_detect || b.fault_info.fault_valid;
                        if !is_fault {
                            let mut d = 0;
                            while d < MAX_DEST_REGS {
                                if d >= b.dest_count {
                                    break;
                                }
                                let phys_flat = b.wbinfo.dest_phys_reg[d];
                                if let Some(cls) = pure::class_of_phys_reg(phys_flat) {
                                    if let Some(w) = port_of[cls] {
                                        let data = b.result_data[d].data;
                                        if cls == REG_CLASS_INT {
                                            let _ = self.rf_write_int[w]
                                                .try_call((phys_flat, data as u64));
                                        } else if cls == REG_CLASS_FLOAT {
                                            let _ = self.rf_write_float[w]
                                                .try_call((phys_flat, data as u64));
                                        } else if cls == REG_CLASS_VEC {
                                            let _ = self.rf_write_vec[w]
                                                .try_call((phys_flat, data));
                                        } else if cls == REG_CLASS_VEC_ELEM {
                                            let _ = self.rf_write_vecelem[w]
                                                .try_call((phys_flat, data as u64));
                                        } else if cls == REG_CLASS_VEC_PRED {
                                            let _ = self.rf_write_vecpred[w]
                                                .try_call((phys_flat, data as u64));
                                        } else if cls == REG_CLASS_MAT {
                                            let _ = self.rf_write_mat[w]
                                                .try_call((phys_flat, data));
                                        } else if cls == REG_CLASS_CC {
                                            let _ = self.rf_write_cc[w]
                                                .try_call((phys_flat, data as u64));
                                        } else if cls == REG_CLASS_FFLAGS {
                                            let _ = self.fflags_write[w]
                                                .try_call((phys_flat, (data & 0xFF) as u8));
                                        }
                                    }
                                }
                                d += 1;
                            }

                            if b.wbinfo.csr_write_valid {
                                let cnum = b.wbinfo.csr_num;
                                let is_fcsr_family = cnum == 0x001 || cnum == 0x002 || cnum == 0x003;
                                let is_vcsr_family = cnum == 0x009 || cnum == 0x00A || cnum == 0x00F;
                                if !is_fcsr_family && !is_vcsr_family {
                                    let _ = self.wb_csr_write.try_call((
                                        b.tid,
                                        cnum,
                                        b.wbinfo.new_csr_val,
                                    ));
                                }
                            }
                        }

                        if !reported && b.branch_mispredict {
                            let _ = self.wb_mispredict_handler.try_call(WBMispredictEvent {
                                seqnum: b.seqnum,
                                tid: b.tid,
                                actual_target: b.actual_target,
                                branch_taken: b.branch_taken,
                                rob_idx: b.rob_idx,
                                rob_gen: b.rob_gen,
                                sre_id: b.sre_id,
                            });
                        }
                        if b.fault_detect {
                            let _ = self.wb_fault.try_call(WBFaultEvent {
                                seqnum: b.seqnum,
                                tid: b.tid,
                                fault_type: b.fault_type,
                            });
                        }

                        if !(b.is_sc && b.dest_count == 0 && b.sc_bypass) {
                            rob_update.valid[wb_slot] = true;
                            rob_update.seqnum[wb_slot] = b.seqnum;
                            rob_update.rob_idx[wb_slot] = b.rob_idx;
                            rob_update.rob_gen[wb_slot] = b.rob_gen;
                            rob_update.tid[wb_slot] = b.tid;
                            rob_update.set_completed[wb_slot] = true;
                            rob_update.set_can_commit[wb_slot] = true;
                        }
                        if b.fault_detect {
                            if b.fault_info.fault_valid {
                                rob_update.fault[wb_slot] = b.fault_info;
                            } else {
                                rob_update.fault[wb_slot] = FaultInfo {
                                    fault_valid: true,
                                    fault_code: b.fault_type,
                                    fault_addr: if b.fault_type == 0 {
                                        b.actual_target
                                    } else {
                                        b.fault_info.fault_addr
                                    },
                                    fault_addr2: 0,
                                    fault_inst: 0,
                                };
                            }
                        }
                        rob_update.branch_taken[wb_slot] = b.branch_taken;
                        let mut fd = 0;
                        while fd < MAX_DEST_REGS {
                            if fd >= b.dest_count {
                                break;
                            }
                            let fdf = b.wbinfo.dest_phys_reg[fd];
                            if fdf >= FLAT_INDEX_BASE_FFLAGS && fdf < FLAT_INDEX_BASE_MISC {
                                rob_update.fflags_val[wb_slot] =
                                    (b.result_data[fd].data & 0xFF) as u8;
                                break;
                            }
                            fd += 1;
                        }
                        rob_update.branch_mispredict[wb_slot] = b.branch_mispredict;
                        rob_update.effective_addr[wb_slot] = b.eff_addr;
                        rob_update.trap_updates[wb_slot] = b.trap_updates;
                        rob_update.mmu_fence[wb_slot] = b.mmu_fence;
                        let mut d = 0;
                        while d < MAX_DEST_REGS {
                            if d < b.dest_count {
                                let flat = b.wbinfo.dest_phys_reg[d];
                                rob_update.dest_reg[wb_slot][d] = PhysRegId {
                                    reg_class: 0,
                                    index: 0,
                                    flat_index: flat,
                                };
                                rob_update.result[wb_slot][d] = b.result_data[d].data;
                            }
                            d += 1;
                        }
                        wb_slot += 1;
                        non_squashed_count += 1;
                        proc[s] = true;
                    }
                }
            }
            s += 1;
        }

        if non_squashed_count > 0 {
            rob_update.size = wb_slot;
            let _ = self.wb_rob_update.try_call(rob_update);
        }

        self.processed_next.set(proc);
        self.report_emitted_next.set(rep_emitted);
        self.squashed_marks_next.set(squashed_marks);
    }

    #[commit]
    pub fn commit(&mut self) {
        // 0. Commit walk-active hold level.
        for (tid, active) in self.pending_rob_squash_hold.drain() {
            if tid < NUM_THREADS {
                self.rob_squash_hold[tid] = active;
            }
        }

        // 0b. Persist Phase-0 squashed marks from up_process.
        if self.squashed_marks_next.valid() {
            let marks = self.squashed_marks_next.peek();
            let mut s = 0;
            while s < MAX_W {
                if marks[s] {
                    self.completion_buf[s].squashed = true;
                }
                s += 1;
            }
        }

        let sq_opt = self.pending_squash.try_consume();

        // 1. Collect all pending inserts (fu_complete, lsq_execute_resp,
        // direct_complete[0..5]) and apply into completion_buf.
        let mut issued_delta = [0i64; NUM_THREADS];
        let mut c = 0;
        while c < NUM_CLUSTERS {
            for tid in self.pending_issued[c].drain() {
                if tid < NUM_THREADS {
                    issued_delta[tid] += 1;
                }
            }
            c += 1;
        }

        let mut complete_delta = [0i64; NUM_THREADS];
        let mut inserts = [FU_COMPLETE_EMPTY; MAX_W];
        let mut n_inserts = 0usize;
        let mut extra_drops = 0usize;

        for b in self.pending_fu_inserts.drain() {
            if b.tid < NUM_THREADS {
                complete_delta[b.tid] += 1;
            }
            if n_inserts < MAX_W {
                inserts[n_inserts] = b;
                n_inserts += 1;
            } else {
                extra_drops += 1;
            }
        }
        for b in self.pending_lsq_inserts.drain() {
            if b.tid < NUM_THREADS {
                complete_delta[b.tid] += 1;
            }
            if n_inserts < MAX_W {
                inserts[n_inserts] = b;
                n_inserts += 1;
            } else {
                extra_drops += 1;
            }
        }
        let mut c = 0;
        while c < NUM_CLUSTERS {
            for b in self.pending_direct[c].drain() {
                if b.tid < NUM_THREADS {
                    complete_delta[b.tid] += 1;
                }
                if n_inserts < MAX_W {
                    inserts[n_inserts] = b;
                    n_inserts += 1;
                } else {
                    extra_drops += 1;
                }
            }
            c += 1;
        }

        let mut pi = 0;
        while pi < n_inserts {
            let mut b = inserts[pi];
            let btid = b.tid;
            if let Some(sq) = sq_opt {
                if sq.tid == btid {
                    if let Some(bpos) = sq.boundary_pos {
                        if b.alloc_no > bpos {
                            b.squashed = true;
                        }
                    }
                }
            } else if self.rob_squash_hold[btid] {
                if let Some(spos) = self.squash_pos[btid] {
                    let smax = self.squash_max_pos[btid].unwrap();
                    if b.alloc_no > spos && b.alloc_no <= smax {
                        b.squashed = true;
                    }
                }
            }

            // Place into lowest invalid slot (matching initial free-slot stack).
            let mut placed = false;
            let mut idx = 0;
            while idx < MAX_W {
                if !self.completion_buf[idx].valid {
                    self.completion_buf[idx] = b;
                    self.completion_processed[idx] = false;
                    self.next_slot = (idx + 1) % MAX_W;
                    let is_fault = b.fault_detect || b.fault_info.fault_valid;
                    let mut mask = 0u16;
                    if !is_fault {
                        let mut d = 0;
                        while d < MAX_DEST_REGS {
                            if d >= b.dest_count {
                                break;
                            }
                            if let Some(cls) = pure::class_of_phys_reg(b.wbinfo.dest_phys_reg[d]) {
                                mask |= 1u16.wrapping_shl(cls as u32);
                            }
                            d += 1;
                        }
                    }
                    self.bundle_class_mask[idx] = mask;
                    self.bundle_is_branch[idx] = b.is_branch;
                    self.report_emitted[idx] = false;
                    placed = true;
                    break;
                }
                idx += 1;
            }
            if !placed {
                probe!(self.insert_drop_count += 1);
            }
            pi += 1;
        }
        probe!(self.insert_drop_count += extra_drops);

        // 2. Commit pending processed and report_emitted flags.
        let mut just_committed = [false; MAX_W];
        if self.processed_next.valid() {
            let p = self.processed_next.peek();
            let mut s = 0;
            while s < MAX_W {
                if p[s] {
                    self.completion_processed[s] = true;
                    just_committed[s] = true;
                }
                s += 1;
            }
        }
        if self.report_emitted_next.valid() {
            let r = self.report_emitted_next.peek();
            let mut s = 0;
            while s < MAX_W {
                if r[s] {
                    self.report_emitted[s] = true;
                }
                s += 1;
            }
        }

        // 3. Clear processed slots (buf cleared immediately; completion_processed
        // remains observable for one tick via just_committed).
        let mut s = 0;
        while s < MAX_W {
            if self.completion_processed[s] {
                if self.completion_buf[s].valid {
                    self.bundle_class_mask[s] = 0;
                    self.bundle_is_branch[s] = false;
                    self.report_emitted[s] = false;
                }
                self.completion_buf[s] = FU_COMPLETE_EMPTY;
                if !just_committed[s] {
                    self.completion_processed[s] = false;
                }
            }
            s += 1;
        }

        // Maintain buf_used count for lsq_execute_resp backpressure guard.
        let mut used = 0usize;
        let mut s = 0;
        while s < MAX_W {
            if self.completion_buf[s].valid {
                used += 1;
            }
            s += 1;
        }
        self.buf_used = used;

        // 4. Apply in-flight counter deltas.
        let mut tid = 0;
        while tid < NUM_THREADS {
            self.in_flight_count[tid] += issued_delta[tid] - complete_delta[tid];
            tid += 1;
        }

        // 5. Apply squash boundary.
        if let Some(sq) = sq_opt {
            if sq.boundary_pos.is_some() && sq.tid < NUM_THREADS {
                self.squash_boundary[sq.tid] = sq.seqnum;
                self.squash_max_seqnum[sq.tid] = sq.max_seqnum;
                self.squash_pos[sq.tid] = sq.boundary_pos;
                self.squash_max_pos[sq.tid] = sq.max_sn_pos;
            }
        }

        // 6. Auto-clear squash boundary when thread is fully drained and not held.
        let mut tid = 0;
        while tid < NUM_THREADS {
            if self.in_flight_count[tid] == 0 && !self.rob_squash_hold[tid] {
                let mut has_pending = false;
                let mut s = 0;
                while s < MAX_W {
                    if self.completion_buf[s].valid && self.completion_buf[s].tid == tid {
                        has_pending = true;
                        break;
                    }
                    s += 1;
                }
                if !has_pending {
                    self.squash_boundary[tid] = ProbeVal::new(0);
                    self.squash_max_seqnum[tid] = ProbeVal::new(0);
                    self.squash_pos[tid] = None;
                    self.squash_max_pos[tid] = None;
                }
            }
            tid += 1;
        }
    }
}
