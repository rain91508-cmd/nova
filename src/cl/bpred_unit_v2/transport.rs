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
    abstained: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct Slot {
    age: u8,
    window: StageOneWindow,
}

const EMPTY_SLOT: Slot = Slot { age: 0, window: EMPTY_WINDOW };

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
        self.finish.set(Finalize { entry, abstained: l2.is_none() });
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
        }
        for rtid in self.taken_retry.drain() {
            self.retry[rtid] = None;
        }

        let mut tid = 0;
        while tid < NT {
            if void[tid] {
                self.count[tid] = 0;
                self.finalized[tid] = None;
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

        if let Some(window) = self.issue.try_consume() {
            let tid = window.tid;
            if !void[tid] {
                let index = self.head[tid].wrapping_add(self.count[tid]) % LATENCY;
                self.slots[tid][index] = Slot { age: 1, window };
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
                self.head[tid] = self.head[tid].wrapping_add(1) % LATENCY;
                self.count[tid] = self.count[tid].wrapping_sub(1);
                self.finalized[tid] = Some(fin.entry);
                probe!(self.finalize_count += 1);
                if fin.abstained {
                    probe!(self.l2_abstain_fallback += 1);
                } else {
                    probe!(self.triple_compared += 1);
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
