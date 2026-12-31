//! Records carried between provisional and finalized prediction.

use crate::cl::params::FT_SIZE_SLOTS;
use crate::cl::types::{BTBWindowResp, BranchType, BTB_WINDOW_REC_EMPTY};
use ratchet::{cl_component, cl_impl, probe, ClTrace, Pending, PendingBatch, ProbeState};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct TerminalTriple {
    pub terminal_idx: i8,
    pub end_pc: u64,
    pub target: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct StageOneWindow {
    pub tid: usize,
    pub start_pc: u64,
    pub window_base: u64,
    pub suppress_start: bool,
    pub history_image: u64,
    pub saved_tos: Option<u64>,
    pub selected_slot: i8,
    pub selected_indirect: bool,
    pub provisional: TerminalTriple,
    pub l1_hit: bool,
    pub slots_valid: u16,
    pub member_prefix: u16,
    pub conditional_mask: u16,
    pub taken_mask: u16,
    pub sat_bitmap: u16,
    pub terminal_is_call: bool,
    pub terminal_is_return: bool,
    pub terminal_br_type: BranchType,
    pub l2_window: BTBWindowResp<FT_SIZE_SLOTS>,
}

pub const EMPTY_WINDOW: StageOneWindow = StageOneWindow {
    tid: 0,
    start_pc: 0,
    window_base: 0,
    suppress_start: false,
    history_image: 0,
    saved_tos: None,
    selected_slot: -1,
    selected_indirect: false,
    provisional: TerminalTriple { terminal_idx: -1, end_pc: 0, target: None },
    l1_hit: false,
    slots_valid: 0,
    member_prefix: 0,
    conditional_mask: 0,
    taken_mask: 0,
    sat_bitmap: 0,
    terminal_is_call: false,
    terminal_is_return: false,
    terminal_br_type: BranchType::NoBranch,
    l2_window: BTBWindowResp {
        window_base: 0,
        records: [BTB_WINDOW_REC_EMPTY; FT_SIZE_SLOTS],
        count: 0,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct Provisional {
    pub in_flight_id: usize,
    pub window_base: u64,
    pub prediction: TerminalTriple,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ProvisionalPair {
    pub a: Provisional,
    pub b_valid: bool,
    pub b_start_pc: u64,
    pub b_window_base: u64,
    pub b_prediction: TerminalTriple,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct WindowRetry {
    pub in_flight_id: usize,
    pub window_base: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct DueWindow {
    pub in_flight_id: usize,
    pub window: StageOneWindow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct FinalizedWindow {
    pub tid: usize,
    pub bb_idx: usize,
    pub start_pc: u64,
    pub window_base: u64,
    pub prediction: TerminalTriple,
    pub slots_valid: u16,
    pub is_branch: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct L2Vetting {
    pub triple: TerminalTriple,
    pub counter_fill_slots: u16,
    pub merged_sat_bitmap: u16,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{L2Vetting, StageOneWindow, TerminalTriple};
    use crate::cl::params::{FT_SIZE, FT_SIZE_SLOTS};
    use crate::cl::types::{
        BTBFixedWindowResp, BranchType, CPredBatchLookupResp, CPredWindowResp, BTB_WINDOW_REC_EMPTY,
    };

    /// Vet the L2 window using the retained start key, RAS view, and L1 result.
    /// The raw BTB image remains available for an independent refill.
    pub fn vet_l2(w: &StageOneWindow, counter_window: &CPredWindowResp, ipred: bool) -> Option<L2Vetting> {
        if w.l2_window.count == 0 {
            return None;
        }
        let first = (w.start_pc.wrapping_sub(w.window_base).wrapping_shr(1) as usize)
            .wrapping_add(w.suppress_start as usize);
        let mut eligible = BTBFixedWindowResp {
            records: [BTB_WINDOW_REC_EMPTY; FT_SIZE_SLOTS],
            slots_valid: 0,
            hit: true,
        };
        let mut counter_fill_slots = 0u16;
        let mut directions = 0u16;
        let mut saturation = 0u16;
        let mut i = 0;
        while i < w.l2_window.count && i < FT_SIZE_SLOTS {
            let rec = w.l2_window.records[i];
            let slot = rec.offset as usize;
            if rec.valid && slot >= first && slot < FT_SIZE_SLOTS {
                let bit = 1u16.wrapping_shl(slot as u32);
                eligible.records[slot] = rec;
                eligible.slots_valid |= bit;
                if !crate::cl::bpred_unit_v2::pure::is_always_taken(
                    rec.br_type, rec.is_uncond, rec.is_call, rec.is_return,
                ) {
                    counter_fill_slots |= bit;
                    let value = counter_window.counters[slot];
                    let taken = value >= 2;
                    directions |= (taken as u16).wrapping_shl(slot as u32);
                    let saturated = crate::cl::gshare_v2::pure::sat_in_dir(value, taken);
                    saturation |= (saturated as u16).wrapping_shl(slot as u32);
                }
            }
            i += 1;
        }
        let selection = crate::cl::bpred_unit_v2::pure::select_slots(
            &eligible,
            CPredBatchLookupResp { taken_mask: directions, sat_mask: saturation },
        );
        let terminal_idx = selection.terminal_idx;
        let mut triple = TerminalTriple {
            terminal_idx: -1,
            end_pc: w.window_base.wrapping_add(FT_SIZE as u64),
            target: None,
        };
        if terminal_idx >= 0 {
            let rec = eligible.records[terminal_idx as usize];
            let is_return = rec.is_return || rec.br_type == BranchType::Return;
            let is_indirect = rec.is_indirect
                || crate::cl::bpred_unit_v2::pure::is_indirect_class(rec.br_type);
            let reuse_indirect = w.selected_indirect && w.selected_slot == terminal_idx;
            let target = if is_return {
                w.saved_tos
            } else if is_indirect {
                if ipred && reuse_indirect { w.provisional.target } else { None }
            } else {
                Some(rec.target)
            };
            // A different indirect terminal requires a new stage-one target lookup.
            if target.is_some() || (ipred && is_indirect && !is_return && !reuse_indirect) {
                triple = TerminalTriple {
                    terminal_idx,
                    end_pc: w.window_base.wrapping_add((terminal_idx as u64).wrapping_add(1).wrapping_mul(2)),
                    target,
                };
            }
        }
        Some(L2Vetting {
            triple,
            counter_fill_slots,
            merged_sat_bitmap: w.sat_bitmap & selection.sat_bitmap & !(w.taken_mask ^ directions),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct Finalize {
    entry: FinalizedWindow,
    entry_b: Option<FinalizedWindow>,
    abstained: bool,
    abstained_b: bool,
    retry_b: Option<WindowRetry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct Slot {
    age: u8,
    window: StageOneWindow,
    window_b: StageOneWindow,
    has_b: bool,
}

const EMPTY_SLOT: Slot = Slot {
    age: 0,
    window: EMPTY_WINDOW,
    window_b: EMPTY_WINDOW,
    has_b: false,
};

/// The BPU supplies pool and FTQ readiness before retiring a due head.
/// The held finalized record is independent of the provisional ring.
#[cl_component]
pub struct WindowTransport<const NT: usize, const LATENCY: usize> {
    #[state(default = [[EMPTY_SLOT; LATENCY]; NT])]
    slots: [[Slot; LATENCY]; NT],
    #[state(default = [0; NT])]
    head: [usize; NT],
    #[state(default = [0; NT])]
    count: [usize; NT],
    #[state(default = [None; NT])]
    finalized: [Option<FinalizedWindow>; NT],
    #[state(default = [None; NT])]
    finalized_b: [Option<FinalizedWindow>; NT],
    #[state(default = [None; NT])]
    retry: [Option<WindowRetry>; NT],
    #[probe(state, layer = "perf", default = 0)]
    pub finalize_count: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub retry_total: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub triple_compared: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub l2_abstain_fallback: ProbeState<u64>,

    #[pending]
    issue: Pending<StageOneWindow>,
    #[pending]
    issue_b: Pending<StageOneWindow>,
    #[pending]
    finish: Pending<Finalize>,
    #[pending]
    repair: Pending<usize>,
    #[pending]
    voids: PendingBatch<usize, NT>,
    #[pending(vis = bypass)]
    taken_finalized: Pending<usize>,
    #[pending(vis = bypass)]
    taken_retry: PendingBatch<usize, NT>,
}

impl<const NT: usize, const LATENCY: usize> WindowTransport<NT, LATENCY> {
    pub fn construct() -> Self {
        assert!(NT.is_power_of_two());
        assert!(LATENCY >= 2 && LATENCY <= u8::MAX as usize);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const NT: usize, const LATENCY: usize> WindowTransport<NT, LATENCY> {
    fn has_slot_room(&self) -> bool {
        let mut tid = 0;
        while tid < NT {
            if self.count[tid] == LATENCY {
                return false;
            }
            tid += 1;
        }
        true
    }

    fn retry_count(&self) -> usize {
        let mut n = 0;
        let mut tid = 0;
        while tid < NT {
            if self.retry[tid].is_some() {
                n += 1;
            }
            tid += 1;
        }
        n
    }

    #[callee(rdy = !self.issue.valid()
        && self.has_slot_room()
        && self.taken_retry.len() >= self.retry_count())]
    pub fn accept(&mut self, window: StageOneWindow) -> Provisional {
        let tid = window.tid;
        let in_flight_id = self.head[tid].wrapping_add(self.count[tid]) % LATENCY;
        self.issue.set(window);
        Provisional {
            in_flight_id,
            window_base: window.window_base,
            prediction: window.provisional,
        }
    }

    #[callee(rdy = !self.issue.valid()
        && self.has_slot_room()
        && self.taken_retry.len() >= self.retry_count())]
    pub fn accept_pair(&mut self, req: (StageOneWindow, Option<StageOneWindow>)) -> ProvisionalPair {
        let (window, window_b) = req;
        let tid = window.tid;
        let in_flight_id = self.head[tid].wrapping_add(self.count[tid]) % LATENCY;
        self.issue.set(window);
        if let Some(wb) = window_b {
            self.issue_b.set(wb);
            ProvisionalPair {
                a: Provisional {
                    in_flight_id,
                    window_base: window.window_base,
                    prediction: window.provisional,
                },
                b_valid: true,
                b_start_pc: wb.start_pc,
                b_window_base: wb.window_base,
                b_prediction: wb.provisional,
            }
        } else {
            ProvisionalPair {
                a: Provisional {
                    in_flight_id,
                    window_base: window.window_base,
                    prediction: window.provisional,
                },
                b_valid: false,
                b_start_pc: 0,
                b_window_base: 0,
                b_prediction: TerminalTriple { terminal_idx: -1, end_pc: 0, target: None },
            }
        }
    }

    #[callee]
    pub fn due_head(&self, tid: usize) -> Option<DueWindow> {
        let in_flight_id = self.head[tid];
        let slot = self.slots[tid][in_flight_id];
        if self.count[tid] > 0 && (slot.age as usize).wrapping_add(1) >= LATENCY {
            Some(DueWindow { in_flight_id, window: slot.window })
        } else {
            None
        }
    }

    #[callee]
    pub fn due_head_b(&self, tid: usize) -> Option<StageOneWindow> {
        let in_flight_id = self.head[tid];
        let slot = self.slots[tid][in_flight_id];
        if self.count[tid] > 0 && (slot.age as usize).wrapping_add(1) >= LATENCY && slot.has_b {
            Some(slot.window_b)
        } else {
            None
        }
    }

    /// True when the finalized skid for `tid` can accept a finalized record this cycle.
    #[callee]
    pub fn can_finalize(&self, tid: usize) -> bool {
        let replacing = self.taken_finalized.valid() && self.taken_finalized.peek() == tid;
        self.finalized[tid].is_none() || replacing
    }

    /// The caller allocates and advances front state before offering this result.
    #[callee]
    pub fn finalize(
        &mut self,
        tid: usize,
        in_flight_id: usize,
        bb_idx: usize,
        l2: Option<TerminalTriple>,
    ) {
        assert!(self.count[tid] > 0 && self.head[tid] == in_flight_id);
        let slot = self.slots[tid][in_flight_id];
        assert!((slot.age as usize).wrapping_add(1) >= LATENCY);
        let replacing = self.taken_finalized.valid() && self.taken_finalized.peek() == tid;
        assert!(self.finalized[tid].is_none() || replacing);
        assert!(l2.is_none() == (slot.window.l2_window.count == 0));
        if let Some(triple) = l2 {
            assert!(triple == slot.window.provisional);
        }
        let entry = FinalizedWindow {
            tid,
            bb_idx,
            start_pc: slot.window.start_pc,
            window_base: slot.window.window_base,
            prediction: slot.window.provisional,
            slots_valid: slot.window.slots_valid,
            is_branch: slot.window.slots_valid != 0,
        };
        self.finish.set(Finalize {
            entry,
            entry_b: None,
            abstained: l2.is_none(),
            abstained_b: false,
            retry_b: None,
        });
    }

    /// Finalize both A and B lanes of a paired group in one cycle.
    #[callee]
    pub fn finalize_pair(
        &mut self,
        req: (usize, usize, usize, Option<TerminalTriple>, usize, Option<TerminalTriple>),
    ) {
        let (tid, in_flight_id, bb_idx_a, l2_a, bb_idx_b, l2_b) = req;
        assert!(self.count[tid] > 0 && self.head[tid] == in_flight_id);
        let slot = self.slots[tid][in_flight_id];
        assert!(slot.has_b && (slot.age as usize).wrapping_add(1) >= LATENCY);
        let replacing = self.taken_finalized.valid() && self.taken_finalized.peek() == tid;
        assert!(self.finalized[tid].is_none() || replacing);
        if let Some(triple) = l2_a {
            assert!(triple == slot.window.provisional);
        }
        if let Some(triple) = l2_b {
            assert!(triple == slot.window_b.provisional);
        }
        let entry = FinalizedWindow {
            tid,
            bb_idx: bb_idx_a,
            start_pc: slot.window.start_pc,
            window_base: slot.window.window_base,
            prediction: slot.window.provisional,
            slots_valid: slot.window.slots_valid,
            is_branch: slot.window.slots_valid != 0,
        };
        let entry_b = FinalizedWindow {
            tid,
            bb_idx: bb_idx_b,
            start_pc: slot.window_b.start_pc,
            window_base: slot.window_b.window_base,
            prediction: slot.window_b.provisional,
            slots_valid: slot.window_b.slots_valid,
            is_branch: slot.window_b.slots_valid != 0,
        };
        self.finish.set(Finalize {
            entry,
            entry_b: Some(entry_b),
            abstained: l2_a.is_none(),
            abstained_b: l2_b.is_none(),
            retry_b: None,
        });
    }

    /// Finalize lane A and trigger a retry starting at lane B (after B L1 repairs).
    #[callee]
    pub fn finalize_a_retry_b(
        &mut self,
        req: (usize, usize, usize, Option<TerminalTriple>, TerminalTriple),
    ) {
        let (tid, in_flight_id, bb_idx_a, l2_a, l2_b) = req;
        assert!(self.count[tid] > 0 && self.head[tid] == in_flight_id);
        let slot = self.slots[tid][in_flight_id];
        assert!(slot.has_b && (slot.age as usize).wrapping_add(1) >= LATENCY);
        let replacing = self.taken_finalized.valid() && self.taken_finalized.peek() == tid;
        assert!(self.finalized[tid].is_none() || replacing);
        assert!(slot.window_b.l2_window.count != 0 && slot.window_b.provisional != l2_b);
        let entry = FinalizedWindow {
            tid,
            bb_idx: bb_idx_a,
            start_pc: slot.window.start_pc,
            window_base: slot.window.window_base,
            prediction: slot.window.provisional,
            slots_valid: slot.window.slots_valid,
            is_branch: slot.window.slots_valid != 0,
        };
        self.finish.set(Finalize {
            entry,
            entry_b: None,
            abstained: l2_a.is_none(),
            abstained_b: false,
            retry_b: Some(WindowRetry {
                in_flight_id,
                window_base: slot.window_b.window_base,
            }),
        });
    }

    /// The caller offers this transition after accepting both repair writes.
    #[callee]
    pub fn retry_after_repair(&mut self, tid: usize, in_flight_id: usize, l2: TerminalTriple) {
        assert!(self.count[tid] > 0 && self.head[tid] == in_flight_id);
        let slot = self.slots[tid][in_flight_id];
        assert!((slot.age as usize).wrapping_add(1) >= LATENCY);
        assert!(slot.window.l2_window.count != 0 && slot.window.provisional != l2);
        self.repair.set(tid);
    }

    #[callee]
    pub fn finalized_record(&self, tid: usize) -> Option<FinalizedWindow> {
        self.finalized[tid]
    }

    #[callee]
    pub fn finalized_record_b(&self, tid: usize) -> Option<FinalizedWindow> {
        self.finalized_b[tid]
    }

    #[callee(rdy = !self.taken_finalized.valid())]
    pub fn consume_finalized(&mut self, tid: usize) {
        assert!(self.finalized[tid].is_some());
        self.taken_finalized.set(tid);
    }

    #[callee(rdy = self.taken_retry.len() < NT)]
    pub fn retry_pending(&mut self, tid: usize) -> Option<WindowRetry> {
        let notice = self.retry[tid];
        if notice.is_some() {
            self.taken_retry.push(tid);
        }
        notice
    }

    #[callee(rdy = self.voids.len() < NT)]
    pub fn void_inflight(&mut self, tid: usize) {
        self.voids.push(tid);
    }

    #[commit]
    pub fn commit(&mut self) {
        let mut void = [false; NT];
        for tid in self.voids.drain() {
            void[tid] = true;
        }
        if let Some(tid) = self.taken_finalized.try_consume() {
            self.finalized[tid] = None;
            self.finalized_b[tid] = None;
        }
        for rtid in self.taken_retry.drain() {
            self.retry[rtid] = None;
        }

        let mut tid = 0;
        while tid < NT {
            if void[tid] {
                self.count[tid] = 0;
                self.finalized[tid] = None;
                self.finalized_b[tid] = None;
                // BAC still accounts for a superseded retry notice.
            } else {
                let mut offset = 0;
                while offset < self.count[tid] {
                    let index = self.head[tid].wrapping_add(offset) % LATENCY;
                    let age = self.slots[tid][index].age;
                    if (age as usize).wrapping_add(1) < LATENCY {
                        self.slots[tid][index].age = age.wrapping_add(1);
                    }
                    offset += 1;
                }
            }
            tid += 1;
        }

        let issued_b = self.issue_b.try_consume();
        if let Some(window) = self.issue.try_consume() {
            let tid = window.tid;
            if !void[tid] {
                let index = self.head[tid].wrapping_add(self.count[tid]) % LATENCY;
                let (window_b, has_b) = match issued_b {
                    Some(wb) => (wb, true),
                    None => (EMPTY_WINDOW, false),
                };
                self.slots[tid][index] = Slot { age: 1, window, window_b, has_b };
                self.count[tid] = self.count[tid].wrapping_add(1);
            }
        }
        assert!(
            !(self.finish.valid() && self.repair.valid()),
            "WindowTransport cannot finalize and retry in the same cycle"
        );
        if let Some(fin) = self.finish.try_consume() {
            let tid = fin.entry.tid;
            if !void[tid] {
                self.finalized[tid] = Some(fin.entry);
                self.finalized_b[tid] = fin.entry_b;
                probe!(self.finalize_count += 1);
                if fin.abstained {
                    probe!(self.l2_abstain_fallback += 1);
                } else {
                    probe!(self.triple_compared += 1);
                }
                if fin.entry_b.is_some() {
                    probe!(self.finalize_count += 1);
                    if fin.abstained_b {
                        probe!(self.l2_abstain_fallback += 1);
                    } else {
                        probe!(self.triple_compared += 1);
                    }
                }
                if let Some(rb) = fin.retry_b {
                    self.retry[tid] = Some(rb);
                    self.count[tid] = 0;
                    probe!(self.triple_compared += 1);
                    probe!(self.retry_total += 1);
                } else {
                    self.head[tid] = self.head[tid].wrapping_add(1) % LATENCY;
                    self.count[tid] = self.count[tid].wrapping_sub(1);
                }
            }
        }
        if let Some(tid) = self.repair.try_consume() {
            if !void[tid] {
                let in_flight_id = self.head[tid];
                let window_base = self.slots[tid][in_flight_id].window.window_base;
                self.retry[tid] = Some(WindowRetry { in_flight_id, window_base });
                self.count[tid] = 0;
                probe!(self.triple_compared += 1);
                probe!(self.retry_total += 1);
            }
        }
    }
}

// ---- Phase 1E: Early-mode Paired Predictor Transport (BPredUnitv2 §§2, 4.6a, 6.6a) ----

/// Per-lane transport record retained from S1 through S5 confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PairedLaneTransport {
    pub valid: bool,
    pub drained: bool,
    pub token: crate::cl::types::FtToken,
    pub start_pc: u64,
    pub window_base: u64,
    pub suppress_start: bool,
    pub pre_ft_ghr: u64,
    pub path_folds: [u16; crate::cl::tage_v2::TAGE_NUM_TABLES],
    pub evidence_mask: u16,
    pub result_valid: bool,
    pub result_stage: u8,
    pub ras_effect_valid: bool,
    pub window: StageOneWindow,
}

pub const PAIRED_LANE_TRANSPORT_EMPTY: PairedLaneTransport = PairedLaneTransport {
    valid: false,
    drained: false,
    token: crate::cl::types::FT_TOKEN_EMPTY,
    start_pc: 0,
    window_base: 0,
    suppress_start: false,
    pre_ft_ghr: 0,
    path_folds: [0; crate::cl::tage_v2::TAGE_NUM_TABLES],
    evidence_mask: 0,
    result_valid: false,
    result_stage: 0,
    ras_effect_valid: false,
    window: EMPTY_WINDOW,
};

/// One paired transport group holding lane A (index 0) and optional lane B (index 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PairedTransportGroup {
    pub valid: bool,
    pub tid: usize,
    pub age: u8,
    pub count: usize,
    pub lanes: [PairedLaneTransport; 2],
}

pub const PAIRED_TRANSPORT_GROUP_EMPTY: PairedTransportGroup = PairedTransportGroup {
    valid: false,
    tid: 0,
    age: 0,
    count: 0,
    lanes: [PAIRED_LANE_TRANSPORT_EMPTY; 2],
};

/// Stage response update matched strictly by `(token, stage)` (BPredUnitv2 §4.6a).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TransportStageReply {
    pub valid: bool,
    pub token: crate::cl::types::FtToken,
    pub stage: u8,
    pub evidence_mask: u16,
}

/// Cancel suffix starting at `token` (`inclusive=true` for retry, `false` for override).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TransportCancelReq {
    pub valid: bool,
    pub tid: usize,
    pub token: crate::cl::types::FtToken,
    pub inclusive: bool,
}

/// Drain the oldest `count` (1 or 2) ready lanes from the head group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TransportDrainReq {
    pub tid: usize,
    pub count: usize,
}

/// Phase 1E Paired Predictor Transport (`PairedTransportCL`).
/// Counts groups (`GROUPS`, default 5) and live windows (`WINDOWS`, default 10)
/// separately. Supports draining A alone while retaining B, recycling the group
/// slot only after B releases, and ignoring stale replies after suffix cancel.
#[cl_component]
pub struct PairedTransportCL<
    const NT: usize = 1,
    const GROUPS: usize = 5,
    const WINDOWS: usize = 10,
> {
    #[state(default = [[PAIRED_TRANSPORT_GROUP_EMPTY; GROUPS]; NT])]
    pub groups: [[PairedTransportGroup; GROUPS]; NT],
    #[state(default = [0; NT])]
    pub head: [usize; NT],
    #[state(default = [0; NT])]
    pub group_count: [usize; NT],
    #[state(default = [0; NT])]
    pub window_count: [usize; NT],

    #[probe(state, layer = "perf", default = 0)]
    pub perf_groups_admitted: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_lanes_drained: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_stale_replies_ignored: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_suffix_cancels: ProbeState<u64>,

    #[pending(vis = bypass)]
    pending_admit: Pending<PairedTransportGroup>,
    #[pending(vis = bypass)]
    pending_reply: PendingBatch<TransportStageReply, 2>,
    #[pending(vis = bypass)]
    pending_drain: Pending<TransportDrainReq>,
    #[pending(vis = bypass)]
    pending_cancel: Pending<TransportCancelReq>,
    #[pending(vis = bypass)]
    pending_void: Pending<usize>,
}

impl<const NT: usize, const GROUPS: usize, const WINDOWS: usize>
    PairedTransportCL<NT, GROUPS, WINDOWS>
{
    pub fn construct() -> Self {
        assert!(NT >= 1 && NT.is_power_of_two());
        assert!(GROUPS >= 2 && WINDOWS >= GROUPS);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const NT: usize, const GROUPS: usize, const WINDOWS: usize>
    PairedTransportCL<NT, GROUPS, WINDOWS>
{
    #[callee]
    pub fn can_admit(&self, tid: usize, lanes: usize) -> bool {
        let t = tid % NT;
        self.group_count[t] < GROUPS
            && self.window_count[t].wrapping_add(lanes) <= WINDOWS
            && !self.pending_admit.valid()
    }

    #[callee]
    pub fn head_group(&self, tid: usize) -> Option<PairedTransportGroup> {
        let t = tid % NT;
        if self.group_count[t] > 0 {
            Some(self.groups[t][self.head[t]])
        } else {
            None
        }
    }

    #[callee(vis = bypass)]
    pub fn admit_group(&mut self, grp: PairedTransportGroup) -> bool {
        let t = grp.tid % NT;
        if !grp.valid || grp.count == 0 || grp.count > 2 {
            return false;
        }
        if self.group_count[t] >= GROUPS
            || self.window_count[t].wrapping_add(grp.count) > WINDOWS
            || self.pending_admit.valid()
        {
            return false;
        }
        self.pending_admit.set(grp);
        true
    }

    #[callee(vis = bypass)]
    pub fn apply_stage_reply(&mut self, reply: TransportStageReply) {
        if reply.valid {
            self.pending_reply.push(reply);
        }
    }

    #[callee(vis = bypass)]
    pub fn drain_head_lanes(&mut self, req: TransportDrainReq) {
        self.pending_drain.set(req);
    }

    #[callee(vis = bypass)]
    pub fn cancel_suffix(&mut self, req: TransportCancelReq) {
        if req.valid {
            self.pending_cancel.set(req);
        }
    }

    #[callee(vis = bypass)]
    pub fn void_thread(&mut self, tid: usize) {
        self.pending_void.set(tid);
    }

    #[commit]
    pub fn apply(&mut self) {
        // 0. External squash void.
        let mut voided = [false; NT];
        if let Some(vt) = self.pending_void.try_consume() {
            let t = vt % NT;
            voided[t] = true;
            let mut g = 0usize;
            while g < GROUPS {
                self.groups[t][g] = PAIRED_TRANSPORT_GROUP_EMPTY;
                g = g.wrapping_add(1);
            }
            self.head[t] = 0;
            self.group_count[t] = 0;
            self.window_count[t] = 0;
        }

        // 1. Suffix cancel (before stage replies & drain so dead producers have no effect).
        let mut cancelled_tid = [false; NT];
        if let Some(creq) = self.pending_cancel.try_consume() {
            let t = creq.tid % NT;
            if !voided[t] && self.group_count[t] > 0 {
                let mut found: Option<(usize, usize)> = None;
                let mut gi = 0usize;
                while gi < self.group_count[t] {
                    let pos = (self.head[t].wrapping_add(gi)) % GROUPS;
                    let mut li = 0usize;
                    while li < self.groups[t][pos].count {
                        let ln = self.groups[t][pos].lanes[li];
                        if ln.valid && !ln.drained && ln.token == creq.token {
                            found = Some((gi, li));
                            break;
                        }
                        li = li.wrapping_add(1);
                    }
                    if found.is_some() {
                        break;
                    }
                    gi = gi.wrapping_add(1);
                }

                if let Some((f_gi, f_li)) = found {
                    cancelled_tid[t] = true;
                    probe!(self.perf_suffix_cancels += 1);
                    let pos = (self.head[t].wrapping_add(f_gi)) % GROUPS;
                    let start_li = if creq.inclusive { f_li } else { f_li.wrapping_add(1) };
                    let mut li = start_li;
                    while li < self.groups[t][pos].count {
                        if self.groups[t][pos].lanes[li].valid
                            && !self.groups[t][pos].lanes[li].drained
                        {
                            self.groups[t][pos].lanes[li] = PAIRED_LANE_TRANSPORT_EMPTY;
                            self.window_count[t] = self.window_count[t].saturating_sub(1);
                        }
                        li = li.wrapping_add(1);
                    }

                    // Drop all strictly younger groups.
                    let mut ygi = f_gi.wrapping_add(1);
                    while ygi < self.group_count[t] {
                        let ypos = (self.head[t].wrapping_add(ygi)) % GROUPS;
                        let mut yli = 0usize;
                        while yli < self.groups[t][ypos].count {
                            if self.groups[t][ypos].lanes[yli].valid
                                && !self.groups[t][ypos].lanes[yli].drained
                            {
                                self.window_count[t] = self.window_count[t].saturating_sub(1);
                            }
                            yli = yli.wrapping_add(1);
                        }
                        self.groups[t][ypos] = PAIRED_TRANSPORT_GROUP_EMPTY;
                        ygi = ygi.wrapping_add(1);
                    }

                    // Check if `pos` still has any live undrained lane.
                    let mut any_live = false;
                    let mut cli = 0usize;
                    while cli < self.groups[t][pos].count {
                        if self.groups[t][pos].lanes[cli].valid
                            && !self.groups[t][pos].lanes[cli].drained
                        {
                            any_live = true;
                        }
                        cli = cli.wrapping_add(1);
                    }
                    if any_live {
                        self.group_count[t] = f_gi.wrapping_add(1);
                    } else {
                        self.groups[t][pos] = PAIRED_TRANSPORT_GROUP_EMPTY;
                        self.group_count[t] = f_gi;
                    }
                }
            }
        }

        // 2. Stage replies: require exact live `(token, stage)` match (stale replies ignored).
        for rep in self.pending_reply.drain() {
            let t = (rep.token.tid as usize) % NT;
            if voided[t] {
                probe!(self.perf_stale_replies_ignored += 1);
                continue;
            }
            let mut matched = false;
            let mut gi = 0usize;
            while gi < self.group_count[t] {
                let pos = (self.head[t].wrapping_add(gi)) % GROUPS;
                let mut li = 0usize;
                while li < self.groups[t][pos].count {
                    let ln = self.groups[t][pos].lanes[li];
                    if ln.valid && !ln.drained && ln.token == rep.token {
                        self.groups[t][pos].lanes[li].result_valid = true;
                        self.groups[t][pos].lanes[li].result_stage = rep.stage;
                        self.groups[t][pos].lanes[li].evidence_mask = rep.evidence_mask;
                        matched = true;
                        break;
                    }
                    li = li.wrapping_add(1);
                }
                if matched {
                    break;
                }
                gi = gi.wrapping_add(1);
            }
            if !matched {
                probe!(self.perf_stale_replies_ignored += 1);
            }
        }

        // 3. Age all surviving groups.
        let mut t = 0usize;
        while t < NT {
            if !voided[t] {
                let mut gi = 0usize;
                while gi < self.group_count[t] {
                    let pos = (self.head[t].wrapping_add(gi)) % GROUPS;
                    if self.groups[t][pos].age < 255 {
                        self.groups[t][pos].age = self.groups[t][pos].age.wrapping_add(1);
                    }
                    gi = gi.wrapping_add(1);
                }
            }
            t = t.wrapping_add(1);
        }

        // 4. Drain A alone (retaining B in group) or both A+B; recycle group ONLY when all live lanes drained.
        if let Some(dreq) = self.pending_drain.try_consume() {
            let t = dreq.tid % NT;
            if !voided[t] && self.group_count[t] > 0 && dreq.count > 0 {
                let h = self.head[t];
                let mut left = dreq.count;
                let mut li = 0usize;
                while li < self.groups[t][h].count && left > 0 {
                    if self.groups[t][h].lanes[li].valid && !self.groups[t][h].lanes[li].drained {
                        self.groups[t][h].lanes[li].drained = true;
                        self.window_count[t] = self.window_count[t].saturating_sub(1);
                        left = left.wrapping_sub(1);
                        probe!(self.perf_lanes_drained += 1);
                    }
                    li = li.wrapping_add(1);
                }
                // Check whether any live undrained lane remains in head group.
                let mut any_left = false;
                let mut ci = 0usize;
                while ci < self.groups[t][h].count {
                    if self.groups[t][h].lanes[ci].valid && !self.groups[t][h].lanes[ci].drained {
                        any_left = true;
                    }
                    ci = ci.wrapping_add(1);
                }
                if !any_left {
                    self.groups[t][h] = PAIRED_TRANSPORT_GROUP_EMPTY;
                    self.head[t] = (h.wrapping_add(1)) % GROUPS;
                    self.group_count[t] = self.group_count[t].wrapping_sub(1);
                }
            }
        }

        // 5. Admit new group if space remains and thread was not voided/cancelled this cycle.
        if let Some(mut grp) = self.pending_admit.try_consume() {
            let t = grp.tid % NT;
            if !voided[t]
                && !cancelled_tid[t]
                && self.group_count[t] < GROUPS
                && self.window_count[t].wrapping_add(grp.count) <= WINDOWS
            {
                grp.age = 1;
                let tail = (self.head[t].wrapping_add(self.group_count[t])) % GROUPS;
                self.groups[t][tail] = grp;
                self.group_count[t] = self.group_count[t].wrapping_add(1);
                self.window_count[t] = self.window_count[t].wrapping_add(grp.count);
                probe!(self.perf_groups_admitted += 1);
            }
        }
    }
}
