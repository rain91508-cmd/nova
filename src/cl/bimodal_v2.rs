//! BimodalV2CL: v2 bimodal conditional predictor, converted from `bimodal_v2_cl.py`.
//!
//! Implements the frozen BPU v2 §1.6.2 cPred_v2 port surface:
//! - Pure read `batch_lookup_req` (zero checkpoint/SM/counter writes; answers
//!   both `taken_mask` and ADR-0050 D4 `sat_mask` in a single loop over cells
//!   with ADR-0050 R1 bypass over buffered trains).
//! - Per-branch 2-bit saturating counters with S21 slot folding and ADR-0050
//!   D2/D3/R10 per-bank port census (`2R1W` vs `1RW` port class) and per-bank
//!   train buffer.
//! - Truncation-only `squash_to_req` (F-6): carries no GHR and never writes
//!   `state_ghr`.
//! - Checkpoint storage via embedded O(1) linked-list SRAM with free list.

use crate::cl::params::{FT_SIZE_SLOTS, MAX_BPU_HISTORY_DEPTH, MAX_THREADS};
use crate::cl::types::{
    CPredBatchLookupReq, CPredBatchLookupResp, CPredChkptAllocReq, CPredFillReqV2,
    CPredSetGhrReq, CPredSquashToReqV2, CPredTrainReqV2, CPredUpdateHistReqV2, CPredWindowReq,
    CPredWindowResp, TageCheckpoint,
};
use ratchet::{cl_component, cl_impl, probe, ClTrace, Pending, PendingBatch, ProbeState};

/// §1.6.2 / S21: odd mask XORed into the counter-index group when `key[1]` is set.
pub const SLOT_FOLD_MASK: u64 = 0x0100_0193;
pub const CPRED_MAX_BANKS: usize = 32;
pub const CPRED_PENDING_CAP: usize = 32;
pub const CPRED_DEMAND_CAP: usize = 128;

pub const CPRED_TRAIN_EMPTY: CPredTrainReqV2 = CPredTrainReqV2 {
    key: 0,
    taken: false,
    ckpt_idx: 0,
};

pub const CPRED_FILL_EMPTY: CPredFillReqV2 = CPredFillReqV2 {
    key: 0,
    value: 0,
    ghr: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct CPredPerfCensus {
    pub port_reads: u64,
    pub port_rmw_reads: u64,
    pub port_read_accesses: u64,
    pub port_read_collisions: u64,
    pub port_write_collisions: u64,
    pub port_writes: u64,
    pub port_writes_landed: u64,
    pub port_rw_conflicts: u64,
    pub port_train_defers: u64,
    pub port_ops: u64,
    pub bypass_hits: u64,
    pub cpred_fills: u64,
    pub fill_burst_peak: u64,
    pub bank_reads: [u64; CPRED_MAX_BANKS],
    pub bank_writes: [u64; CPRED_MAX_BANKS],
    pub bank_writes_landed: [u64; CPRED_MAX_BANKS],
    pub bank_installs: [u64; CPRED_MAX_BANKS],
}

pub const CPRED_PERF_ZERO: CPredPerfCensus = CPredPerfCensus {
    port_reads: 0,
    port_rmw_reads: 0,
    port_read_accesses: 0,
    port_read_collisions: 0,
    port_write_collisions: 0,
    port_writes: 0,
    port_writes_landed: 0,
    port_rw_conflicts: 0,
    port_train_defers: 0,
    port_ops: 0,
    bypass_hits: 0,
    cpred_fills: 0,
    fill_burst_peak: 0,
    bank_reads: [0; CPRED_MAX_BANKS],
    bank_writes: [0; CPRED_MAX_BANKS],
    bank_writes_landed: [0; CPRED_MAX_BANKS],
    bank_installs: [0; CPRED_MAX_BANKS],
};


#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TrainBufEntry {
    pub valid: bool,
    pub idx: usize,
    pub taken: bool,
    pub phase: u8,
    pub value: u8,
}

pub const TRAIN_BUF_EMPTY: TrainBufEntry = TrainBufEntry {
    valid: false,
    idx: 0,
    taken: false,
    phase: 0,
    value: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct CPredCkptEntry {
    pub valid: bool,
    pub ghr: u64,
    pub ckpt: Option<TageCheckpoint>,
}

pub const CPRED_CKPT_EMPTY: CPredCkptEntry = CPredCkptEntry {
    valid: false,
    ghr: 0,
    ckpt: None,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct CPredAllocOp {
    ckpt_idx: usize,
    ghr: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct CPredCkptWriteOp {
    ckpt_idx: usize,
    ghr: u64,
    ckpt: Option<TageCheckpoint>,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{CPredPerfCensus, CPRED_MAX_BANKS, SLOT_FOLD_MASK};

    /// ADR-0050 D4/R4: strictly saturated in `taken`'s direction (`3` or `0`).
    pub fn sat_in_dir(counter: u8, taken: bool) -> bool {
        if taken {
            counter == 3
        } else {
            counter == 0
        }
    }

    /// 2-bit saturating counter step (contract-shared across fold and write).
    pub fn counter_step(value: u8, taken: bool) -> u8 {
        if taken {
            if value >= 3 {
                3
            } else {
                value + 1
            }
        } else if value == 0 {
            0
        } else {
            value - 1
        }
    }

    /// ADR-0050 R10 ruled `fold` bank field: `(group ^ ((slot & 1) * top)) & mask`.
    pub fn bank_field(key: u64, num_banks: usize, inst_shift: u32) -> usize {
        if num_banks <= 1 {
            0
        } else {
            let slot = key.wrapping_shr(1);
            let group = key.wrapping_shr(inst_shift);
            let top = num_banks >> 1;
            ((group as usize) ^ (((slot & 1) as usize) * top)) & (num_banks - 1)
        }
    }

    /// Bimodal counter index (PC alone + S21 slot fold, optional bank partition).
    pub fn counter_index(
        key: u64,
        inst_shift: u32,
        num_entries: usize,
        num_banks: usize,
    ) -> usize {
        let mut group = key.wrapping_shr(inst_shift);
        if ((key >> 1) & 1) != 0 {
            group ^= SLOT_FOLD_MASK % (num_entries as u64);
        }
        if num_banks <= 1 {
            (group as usize) % num_entries
        } else {
            let bank = bank_field(key, num_banks, inst_shift);
            let b = num_banks.trailing_zeros();
            let above = (group as usize) % (num_entries / num_banks);
            (above.wrapping_shl(b)) | bank
        }
    }
    /// Fold a cycle-local census delta into the accumulated census
    /// (stateful-probe update RHS; `fill_burst_peak` is a max, not a sum).
    pub fn census_merged(cur: CPredPerfCensus, d: CPredPerfCensus) -> CPredPerfCensus {
        let mut out = cur;
        out.port_reads = out.port_reads.wrapping_add(d.port_reads);
        out.port_rmw_reads = out.port_rmw_reads.wrapping_add(d.port_rmw_reads);
        out.port_read_accesses = out.port_read_accesses.wrapping_add(d.port_read_accesses);
        out.port_read_collisions = out.port_read_collisions.wrapping_add(d.port_read_collisions);
        out.port_write_collisions = out.port_write_collisions.wrapping_add(d.port_write_collisions);
        out.port_writes = out.port_writes.wrapping_add(d.port_writes);
        out.port_writes_landed = out.port_writes_landed.wrapping_add(d.port_writes_landed);
        out.port_rw_conflicts = out.port_rw_conflicts.wrapping_add(d.port_rw_conflicts);
        out.port_train_defers = out.port_train_defers.wrapping_add(d.port_train_defers);
        out.port_ops = out.port_ops.wrapping_add(d.port_ops);
        out.bypass_hits = out.bypass_hits.wrapping_add(d.bypass_hits);
        out.cpred_fills = out.cpred_fills.wrapping_add(d.cpred_fills);
        if d.fill_burst_peak > out.fill_burst_peak {
            out.fill_burst_peak = d.fill_burst_peak;
        }
        let mut i = 0;
        while i < CPRED_MAX_BANKS {
            out.bank_reads[i] = out.bank_reads[i].wrapping_add(d.bank_reads[i]);
            i += 1;
        }
        let mut i = 0;
        while i < CPRED_MAX_BANKS {
            out.bank_writes[i] = out.bank_writes[i].wrapping_add(d.bank_writes[i]);
            i += 1;
        }
        let mut i = 0;
        while i < CPRED_MAX_BANKS {
            out.bank_writes_landed[i] =
                out.bank_writes_landed[i].wrapping_add(d.bank_writes_landed[i]);
            i += 1;
        }
        let mut i = 0;
        while i < CPRED_MAX_BANKS {
            out.bank_installs[i] = out.bank_installs[i].wrapping_add(d.bank_installs[i]);
            i += 1;
        }
        out
    }
}

#[cl_component]
pub struct BimodalV2CL<
    const NUM_ENTRIES: usize = 64,
    const INST_SHIFT: u32 = 2,
    const NUM_THREADS: usize = MAX_THREADS,
    const HIST_DEPTH: usize = MAX_BPU_HISTORY_DEPTH,
    const NUM_BANKS: usize = 1,
    const WRITE_SHARES_PORT: bool = false,
    const TRAIN_BUF_DEPTH: usize = 2,
> {
    #[state(default = [0; NUM_ENTRIES])]
    pub state_counters: [u8; NUM_ENTRIES],
    #[state(default = [0; NUM_ENTRIES])]
    pub next_counters: [u8; NUM_ENTRIES],

    #[state(default = [0; NUM_THREADS])]
    pub state_ghr: [u64; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub next_ghr: [u64; NUM_THREADS],

    // Embedded O(1) linked-list checkpoint SRAM with free list.
    #[state(default = [CPRED_CKPT_EMPTY; HIST_DEPTH])]
    pub ckpt_entries: [CPredCkptEntry; HIST_DEPTH],
    #[state(default = [None; HIST_DEPTH])]
    ckpt_nxt: [Option<usize>; HIST_DEPTH],
    #[state(default = [None; NUM_THREADS])]
    pub ckpt_head: [Option<usize>; NUM_THREADS],
    #[state(default = [None; NUM_THREADS])]
    pub ckpt_tail: [Option<usize>; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub ckpt_count: [usize; NUM_THREADS],
    #[state(default = None)]
    ckpt_free_head: Option<usize>,
    #[state(default = HIST_DEPTH)]
    pub ckpt_free_count: usize,
    #[state(default = true)]
    boot: bool,

    // Per-bank deferred train buffer (ADR-0050 D3 / R1).
    #[state(default = [[TRAIN_BUF_EMPTY; TRAIN_BUF_DEPTH]; NUM_BANKS])]
    pub train_buf: [[TrainBufEntry; TRAIN_BUF_DEPTH]; NUM_BANKS],

    // ADR-0050 D2/R10 census (stateful probe; TB reads borrow().perf.get()).
    #[probe(state, layer = "perf", default = CPRED_PERF_ZERO)]
    pub perf: ProbeState<CPredPerfCensus>,

    // Pending queues.
    #[pending]
    pending_batch_reads: PendingBatch<usize, CPRED_DEMAND_CAP>,
    #[pending]
    pending_cell_reads: PendingBatch<usize, CPRED_DEMAND_CAP>,
    #[pending]
    pending_batch_bypass_hits: PendingBatch<usize, CPRED_DEMAND_CAP>,
    #[pending]
    pending_cell_bypass_hits: PendingBatch<usize, CPRED_DEMAND_CAP>,
    #[pending]
    pending_hist: PendingBatch<CPredUpdateHistReqV2, CPRED_PENDING_CAP>,
    #[pending]
    pending_advance_front: PendingBatch<CPredUpdateHistReqV2, CPRED_PENDING_CAP>,
    #[pending]
    pending_retry_restore: Pending<()>,
    #[pending]
    pending_fill: PendingBatch<CPredFillReqV2, CPRED_PENDING_CAP>,
    #[pending]
    pending_train: PendingBatch<CPredTrainReqV2, CPRED_PENDING_CAP>,
    #[pending]
    pending_set_ghr: PendingBatch<CPredSetGhrReq, CPRED_PENDING_CAP>,
    #[pending]
    pending_squash_to: PendingBatch<CPredSquashToReqV2, CPRED_PENDING_CAP>,
    #[pending(vis = bypass)]
    pending_alloc: PendingBatch<CPredAllocOp, HIST_DEPTH>,
    #[pending]
    pending_ckpt_write: PendingBatch<CPredCkptWriteOp, CPRED_PENDING_CAP>,
    #[pending]
    pending_release: PendingBatch<usize, CPRED_PENDING_CAP>,
}

impl<
        const NUM_ENTRIES: usize,
        const INST_SHIFT: u32,
        const NUM_THREADS: usize,
        const HIST_DEPTH: usize,
        const NUM_BANKS: usize,
        const WRITE_SHARES_PORT: bool,
        const TRAIN_BUF_DEPTH: usize,
    >
    BimodalV2CL<
        NUM_ENTRIES,
        INST_SHIFT,
        NUM_THREADS,
        HIST_DEPTH,
        NUM_BANKS,
        WRITE_SHARES_PORT,
        TRAIN_BUF_DEPTH,
    >
{
    pub fn construct() -> Self {
        assert!(NUM_ENTRIES > 0 && NUM_ENTRIES.is_power_of_two());
        assert!(NUM_BANKS > 0 && NUM_BANKS <= CPRED_MAX_BANKS && NUM_BANKS.is_power_of_two());
        assert!(NUM_BANKS <= NUM_ENTRIES);
        assert!(INST_SHIFT >= 2);
        assert!(HIST_DEPTH > 0 && NUM_THREADS >= 1 && TRAIN_BUF_DEPTH > 0);
        let mut s = Self::cl_new();
        let mut i = 0;
        while i + 1 < HIST_DEPTH {
            s.ckpt_nxt[i] = Some(i + 1);
            i += 1;
        }
        s.ckpt_free_head = Some(0);
        s.ckpt_free_count = HIST_DEPTH;
        s.boot = false;
        s
    }
}

#[cl_impl]
impl<
        const NUM_ENTRIES: usize,
        const INST_SHIFT: u32,
        const NUM_THREADS: usize,
        const HIST_DEPTH: usize,
        const NUM_BANKS: usize,
        const WRITE_SHARES_PORT: bool,
        const TRAIN_BUF_DEPTH: usize,
    >
    BimodalV2CL<
        NUM_ENTRIES,
        INST_SHIFT,
        NUM_THREADS,
        HIST_DEPTH,
        NUM_BANKS,
        WRITE_SHARES_PORT,
        TRAIN_BUF_DEPTH,
    >
{
    fn buf_lookup(&self, idx: usize) -> u8 {
        let bank = idx & (NUM_BANKS - 1);
        let mut val = self.state_counters[idx];
        let mut j = 0;
        while j < TRAIN_BUF_DEPTH {
            let e = self.train_buf[bank][j];
            if e.valid && e.idx == idx {
                if e.phase == 1 {
                    val = e.value;
                } else {
                    val = pure::counter_step(val, e.taken);
                }
            }
            j += 1;
        }
        val
    }

    /// Pure read: does NOT mutate checkpoints, GHR, counters, or train buffer.
    /// Single loop produces both `taken_mask` and ADR-0050 D4 `sat_mask`.
    #[callee(rdy = self.pending_batch_reads.len() + FT_SIZE_SLOTS <= CPRED_DEMAND_CAP
                 && self.pending_batch_bypass_hits.len() + FT_SIZE_SLOTS <= CPRED_DEMAND_CAP)]
    pub fn batch_lookup_req(&mut self, req: CPredBatchLookupReq) -> CPredBatchLookupResp {
        let mut mask: u16 = 0;
        let mut sat_mask: u16 = 0;
        let count = if req.count > FT_SIZE_SLOTS {
            FT_SIZE_SLOTS
        } else {
            req.count
        };
        let charge_window = req.window_count > 0;
        let wcount = if req.window_count > FT_SIZE_SLOTS {
            FT_SIZE_SLOTS
        } else {
            req.window_count
        };

        let mut i = 0;
        while i < count {
            let idx = pure::counter_index(req.keys[i], INST_SHIFT, NUM_ENTRIES, NUM_BANKS);
            let bank = idx & (NUM_BANKS - 1);
            if !charge_window {
                self.pending_batch_reads.push(bank);
            }
            let c = self.buf_lookup(idx);
            if c != self.state_counters[idx] {
                self.pending_batch_bypass_hits.push(bank);
            }
            let taken = c >= 2;
            if taken {
                mask |= 1u16.wrapping_shl(i as u32);
            }
            if pure::sat_in_dir(c, taken) {
                sat_mask |= 1u16.wrapping_shl(i as u32);
            }
            i += 1;
        }

        if charge_window {
            let mut w = 0;
            while w < wcount {
                let idx =
                    pure::counter_index(req.window_keys[w], INST_SHIFT, NUM_ENTRIES, NUM_BANKS);
                let bank = idx & (NUM_BANKS - 1);
                self.pending_batch_reads.push(bank);
                w += 1;
            }
        }

        CPredBatchLookupResp {
            taken_mask: mask,
            sat_mask,
        }
    }

    /// Read-only L1 batch lookup (ignores ghr; used for paired lane B).
    #[callee]
    pub fn batch_lookup_at_ghr(&self, req: CPredBatchLookupReq, _ghr: u64) -> CPredBatchLookupResp {
        let mut mask: u16 = 0;
        let mut sat_mask: u16 = 0;
        let count = if req.count > FT_SIZE_SLOTS {
            FT_SIZE_SLOTS
        } else {
            req.count
        };
        let mut i = 0;
        while i < count {
            let idx = pure::counter_index(req.keys[i], INST_SHIFT, NUM_ENTRIES, NUM_BANKS);
            let c = self.buf_lookup(idx);
            let taken = c >= 2;
            if taken {
                mask |= 1u16.wrapping_shl(i as u32);
            }
            if pure::sat_in_dir(c, taken) {
                sat_mask |= 1u16.wrapping_shl(i as u32);
            }
            i += 1;
        }
        CPredBatchLookupResp {
            taken_mask: mask,
            sat_mask,
        }
    }

    /// L2 counter read. Bimodal indexes solely by key.
    #[callee(rdy = self.pending_batch_reads.len() + FT_SIZE_SLOTS <= CPRED_DEMAND_CAP
                 && self.pending_batch_bypass_hits.len() + FT_SIZE_SLOTS <= CPRED_DEMAND_CAP)]
    pub fn window_at(&mut self, req: CPredWindowReq) -> CPredWindowResp {
        let mut counters = [0; FT_SIZE_SLOTS];
        let mut slot = 0;
        while slot < FT_SIZE_SLOTS && slot < req.count {
            let idx = pure::counter_index(req.keys[slot], INST_SHIFT, NUM_ENTRIES, NUM_BANKS);
            let bank = idx & (NUM_BANKS - 1);
            self.pending_batch_reads.push(bank);
            let counter = self.buf_lookup(idx);
            if counter != self.state_counters[idx] {
                self.pending_batch_bypass_hits.push(bank);
            }
            counters[slot] = counter;
            slot += 1;
        }
        CPredWindowResp { counters }
    }

    /// Frozen §1.6.2 surface: bimodal has no GHR index input, accepts and drains.
    #[callee(rdy = self.pending_hist.len() < CPRED_PENDING_CAP)]
    pub fn update_hist_req(&mut self, req: CPredUpdateHistReqV2) {
        self.pending_hist.push(req);
    }

    #[callee(rdy = self.pending_advance_front.len() < CPRED_PENDING_CAP)]
    pub fn advance_front_req(&mut self, req: CPredUpdateHistReqV2) {
        self.pending_advance_front.push(req);
    }

    #[callee]
    pub fn retry_restore_req(&mut self) {
        self.pending_retry_restore.set(());
    }

    /// ADR-0050 §3.9 L1 <- L2 fill (direct write, zero read-port charge).
    #[callee(rdy = self.pending_fill.len() < CPRED_PENDING_CAP)]
    pub fn fill_req(&mut self, req: CPredFillReqV2) {
        self.pending_fill.push(req);
    }

    /// Counter write only (ADR-0048 §3.8).
    #[callee(rdy = self.pending_train.len() < CPRED_PENDING_CAP)]
    pub fn train_req(&mut self, req: CPredTrainReqV2) {
        self.pending_train.push(req);
    }

    /// Overwrites `_ghr` (corrective §3.4-3).
    #[callee(rdy = self.pending_set_ghr.len() < CPRED_PENDING_CAP)]
    pub fn set_ghr_req(&mut self, req: CPredSetGhrReq) {
        self.pending_set_ghr.push(req);
    }

    /// Truncation-only (F-6): carries no GHR and never writes `state_ghr`.
    #[callee(rdy = self.pending_squash_to.len() < CPRED_PENDING_CAP)]
    pub fn squash_to_req(&mut self, req: CPredSquashToReqV2) {
        self.pending_squash_to.push(req);
    }

    /// Allocate checkpoint carrying caller's H0 GHR snapshot (I1).
    #[callee(rdy = self.ckpt_free_count > self.pending_alloc.len(), vis = bypass)]
    pub fn chkpt_alloc(&mut self, req: CPredChkptAllocReq) -> usize {
        let mut curr = self.ckpt_free_head;
        let mut free_idx = None;
        let mut steps = 0;
        while steps < HIST_DEPTH {
            let Some(cand) = curr else {
                break;
            };
            let mut reserved = false;
            for op in self.pending_alloc.as_slice() {
                if op.ckpt_idx == cand {
                    reserved = true;
                }
            }
            if !reserved {
                free_idx = Some(cand);
                break;
            }
            curr = self.ckpt_nxt[cand];
            steps += 1;
        }
        let idx = match free_idx {
            Some(i) => i,
            None => panic!("BimodalV2CL: checkpoint SRAM full (depth={HIST_DEPTH})"),
        };
        self.pending_alloc.push(CPredAllocOp {
            ckpt_idx: idx,
            ghr: req.ghr,
        });
        idx
    }

    #[callee(rdy = self.pending_ckpt_write.len() < CPRED_PENDING_CAP)]
    pub fn chkpt_write(&mut self, idx: usize, ghr: u64, ckpt: Option<TageCheckpoint>) {
        self.pending_ckpt_write.push(CPredCkptWriteOp {
            ckpt_idx: idx,
            ghr,
            ckpt,
        });
    }

    #[callee(rdy = self.pending_release.len() < CPRED_PENDING_CAP)]
    pub fn release_head_req(&mut self, tid: usize) {
        self.pending_release.push(tid);
    }

    #[callee]
    pub fn curr_ghr(&self, tid: usize) -> u64 {
        self.state_ghr[tid]
    }

    #[callee]
    pub fn chkpt_ghr_at(&self, _tid: usize, idx: usize) -> Option<u64> {
        if idx >= HIST_DEPTH {
            return None;
        }
        let e = self.ckpt_entries[idx];
        if e.valid {
            Some(e.ghr)
        } else {
            None
        }
    }

    #[callee]
    pub fn chkpt_payload_at(&self, _tid: usize, idx: usize) -> Option<TageCheckpoint> {
        if idx >= HIST_DEPTH {
            return None;
        }
        let e = self.ckpt_entries[idx];
        if e.valid {
            e.ckpt
        } else {
            None
        }
    }

    /// Reads counter at `key` (`ghr` ignored; kept for §1.6.2 signature parity).
    #[callee(rdy = self.pending_cell_reads.len() < CPRED_DEMAND_CAP
                 && self.pending_cell_bypass_hits.len() < CPRED_DEMAND_CAP)]
    pub fn counter_at(&mut self, key: u64, _ghr: u64) -> u8 {
        let idx = pure::counter_index(key, INST_SHIFT, NUM_ENTRIES, NUM_BANKS);
        let bank = idx & (NUM_BANKS - 1);
        self.pending_cell_reads.push(bank);
        let v = self.buf_lookup(idx);
        if v != self.state_counters[idx] {
            self.pending_cell_bypass_hits.push(bank);
        }
        v
    }

    #[callee]
    pub fn checkpoint_empty_req(&self, tid: usize) -> bool {
        self.ckpt_head[tid].is_none()
    }

    #[callee]
    pub fn checkpoint_head_req(&self, tid: usize) -> Option<usize> {
        self.ckpt_head[tid]
    }

    #[callee]
    pub fn checkpoint_count(&self, tid: usize) -> usize {
        self.ckpt_count[tid]
    }

    #[commit]
    pub fn commit(&mut self) {
        if self.boot {
            let mut i = 0;
            while i < HIST_DEPTH {
                self.ckpt_nxt[i] = if i + 1 < HIST_DEPTH {
                    Some(i + 1)
                } else {
                    None
                };
                self.ckpt_entries[i] = CPRED_CKPT_EMPTY;
                i += 1;
            }
            let mut t = 0;
            while t < NUM_THREADS {
                self.ckpt_head[t] = None;
                self.ckpt_tail[t] = None;
                self.ckpt_count[t] = 0;
                t += 1;
            }
            self.ckpt_free_head = Some(0);
            self.ckpt_free_count = HIST_DEPTH;
            self.boot = false;
        }

        // Sync working copy of counters from committed.
        let mut ci = 0;
        while ci < NUM_ENTRIES {
            self.next_counters[ci] = self.state_counters[ci];
            ci += 1;
        }

        // 1. Drain no-op GHR advance/retry ports for bimodal.
        for _ in self.pending_hist.drain() {}
        for _ in self.pending_advance_front.drain() {}
        let _ = self.pending_retry_restore.try_consume();

        // 2. set_ghr (§3.4-3): last write wins.
        let mut g = self.state_ghr[0];
        let mut has_set_ghr = false;
        let mut set_val = 0u64;
        for s in self.pending_set_ghr.drain() {
            has_set_ghr = true;
            set_val = s.g;
        }
        if has_set_ghr {
            g = set_val;
        }
        self.state_ghr[0] = g;
        self.next_ghr[0] = g;

        // 3. Checkpoint allocations and writes.
        for op in self.pending_alloc.drain() {
            assert!(
                Some(op.ckpt_idx) == self.ckpt_free_head,
                "BimodalV2CL alloc mismatch: free_head={:?}, got {}",
                self.ckpt_free_head,
                op.ckpt_idx
            );
            self.ckpt_free_head = self.ckpt_nxt[op.ckpt_idx];
            self.ckpt_free_count -= 1;
            self.ckpt_entries[op.ckpt_idx] = CPredCkptEntry {
                valid: true,
                ghr: op.ghr,
                ckpt: None,
            };
            self.ckpt_nxt[op.ckpt_idx] = None;
            match self.ckpt_tail[0] {
                Some(tail) => self.ckpt_nxt[tail] = Some(op.ckpt_idx),
                None => self.ckpt_head[0] = Some(op.ckpt_idx),
            }
            self.ckpt_tail[0] = Some(op.ckpt_idx);
            self.ckpt_count[0] += 1;
        }

        for w in self.pending_ckpt_write.drain() {
            if w.ckpt_idx < HIST_DEPTH && self.ckpt_entries[w.ckpt_idx].valid {
                self.ckpt_entries[w.ckpt_idx].ghr = w.ghr;
                self.ckpt_entries[w.ckpt_idx].ckpt = w.ckpt;
            }
        }

        let mut perf_delta = CPRED_PERF_ZERO;

        // 4. §3.9 fills BEFORE train arbitration (direct write, no read port).
        let mut bank_has_fill = [false; NUM_BANKS];
        let mut bank_installs = [0u64; NUM_BANKS];
        for f in self.pending_fill.drain() {
            let idx = pure::counter_index(f.key, INST_SHIFT, NUM_ENTRIES, NUM_BANKS);
            let b = idx & (NUM_BANKS - 1);
            self.next_counters[idx] = f.value;
            bank_has_fill[b] = true;
            bank_installs[b] += 1;
        }

        // 5. Fold predict reads + bypass hits per bank.
        let mut pdrd = [0u64; NUM_BANKS];
        for b in self.pending_batch_reads.drain() {
            pdrd[b] += 1;
        }
        for b in self.pending_cell_reads.drain() {
            pdrd[b] += 1;
        }
        for _ in self.pending_batch_bypass_hits.drain() {
            perf_delta.bypass_hits += 1;
        }
        for _ in self.pending_cell_bypass_hits.drain() {
            perf_delta.bypass_hits += 1;
        }

        // 6. Gather incoming trains into a cycle-local array.
        let mut incoming = [CPRED_TRAIN_EMPTY; CPRED_PENDING_CAP];
        let mut incoming_len = 0usize;
        let mut rmw = [0u64; NUM_BANKS];
        let mut wr = [0u64; NUM_BANKS];
        for tr in self.pending_train.drain() {
            let idx = pure::counter_index(tr.key, INST_SHIFT, NUM_ENTRIES, NUM_BANKS);
            let b = idx & (NUM_BANKS - 1);
            rmw[b] += 1;
            wr[b] += 1;
            incoming[incoming_len] = tr;
            incoming_len += 1;
        }

        // 7. ADR-0050 D3/R10 per-bank arbitration (fill -> read-first -> train).
        let mut bank_landed = [0u64; NUM_BANKS];
        let mut bank_wrote_direct = [false; NUM_BANKS];
        let mut b = 0;
        while b < NUM_BANKS {
            let rd = pdrd[b] + rmw[b];
            let w = wr[b];
            let ops: u64;
            let served: u64;
            let over: u64;
            if WRITE_SHARES_PORT {
                ops = rd + w;
                served = if ops > 0 { 1 } else { 0 };
                over = if ops > 1 { ops - 1 } else { 0 };
            } else {
                ops = rd;
                served = if ops >= 2 { 2 } else { ops };
                over = if ops > 2 { ops - 2 } else { 0 };
            }
            perf_delta.port_reads += rd;
            perf_delta.port_rmw_reads += rmw[b];
            perf_delta.port_read_accesses += served;
            perf_delta.port_read_collisions += over;
            if w > 1 {
                perf_delta.port_write_collisions += w - 1;
            }
            if pdrd[b] > 0 && w > 0 {
                perf_delta.port_rw_conflicts += 1;
            }
            if w > 0 && WRITE_SHARES_PORT && ops > 1 {
                perf_delta.port_train_defers += ops - 1;
            }
            perf_delta.port_writes += w;
            perf_delta.port_ops += ops;
            perf_delta.bank_reads[b] += rd;
            perf_delta.bank_writes[b] += w;
            perf_delta.bank_installs[b] += bank_installs[b];
            perf_delta.cpred_fills += bank_installs[b];
            if bank_installs[b] > perf_delta.fill_burst_peak {
                perf_delta.fill_burst_peak = bank_installs[b];
            }

            let blocked_by_port = bank_has_fill[b] || (WRITE_SHARES_PORT && pdrd[b] > 0);
            if !blocked_by_port && self.train_buf[b][0].valid {
                let head = self.train_buf[b][0];
                let mut sj = 0;
                while sj + 1 < TRAIN_BUF_DEPTH {
                    self.train_buf[b][sj] = self.train_buf[b][sj + 1];
                    sj += 1;
                }
                self.train_buf[b][TRAIN_BUF_DEPTH - 1] = TRAIN_BUF_EMPTY;
                let nv = if head.phase == 1 {
                    head.value
                } else {
                    pure::counter_step(self.next_counters[head.idx], head.taken)
                };
                self.next_counters[head.idx] = nv;
                bank_landed[b] += 1;
                bank_wrote_direct[b] = true;
            }
            b += 1;
        }

        let mut ti = 0;
        while ti < incoming_len {
            let tr = incoming[ti];
            let idx = pure::counter_index(tr.key, INST_SHIFT, NUM_ENTRIES, NUM_BANKS);
            let b = idx & (NUM_BANKS - 1);
            let blocked_by_port = bank_has_fill[b] || (WRITE_SHARES_PORT && pdrd[b] > 0);
            if !blocked_by_port && !bank_wrote_direct[b] {
                let nv = pure::counter_step(self.next_counters[idx], tr.taken);
                self.next_counters[idx] = nv;
                bank_landed[b] += 1;
                bank_wrote_direct[b] = true;
            } else {
                let mut ej = 0;
                while ej < TRAIN_BUF_DEPTH {
                    if !self.train_buf[b][ej].valid {
                        self.train_buf[b][ej] = TrainBufEntry {
                            valid: true,
                            idx,
                            taken: tr.taken,
                            phase: 0,
                            value: 0,
                        };
                        break;
                    }
                    ej += 1;
                }
            }
            ti += 1;
        }

        let mut b2 = 0;
        while b2 < NUM_BANKS {
            perf_delta.port_writes_landed += bank_landed[b2];
            perf_delta.bank_writes_landed[b2] += bank_landed[b2];
            b2 += 1;
        }

        probe!(self.perf = pure::census_merged(self.perf, perf_delta));

        // Publish counters.
        let mut wi = 0;
        while wi < NUM_ENTRIES {
            self.state_counters[wi] = self.next_counters[wi];
            wi += 1;
        }

        // 8. Truncation-only squash_to (F-6): leaves anchor live, touches NO GHR.
        for sq in self.pending_squash_to.drain() {
            let anchor = sq.ckpt_idx;
            if anchor < HIST_DEPTH && self.ckpt_entries[anchor].valid {
                let mut walk = self.ckpt_head[0];
                let mut cnt = 1usize;
                let mut found = false;
                let mut steps = 0;
                while steps < HIST_DEPTH {
                    let Some(c) = walk else {
                        break;
                    };
                    if c == anchor {
                        found = true;
                        break;
                    }
                    cnt += 1;
                    walk = self.ckpt_nxt[c];
                    steps += 1;
                }
                if found {
                    let mut cur = self.ckpt_nxt[anchor];
                    self.ckpt_nxt[anchor] = None;
                    self.ckpt_tail[0] = Some(anchor);
                    self.ckpt_count[0] = cnt;
                    let mut fsteps = 0;
                    while fsteps < HIST_DEPTH {
                        let Some(node) = cur else {
                            break;
                        };
                        let nxt = self.ckpt_nxt[node];
                        self.ckpt_entries[node] = CPRED_CKPT_EMPTY;
                        self.ckpt_nxt[node] = self.ckpt_free_head;
                        self.ckpt_free_head = Some(node);
                        self.ckpt_free_count += 1;
                        cur = nxt;
                        fsteps += 1;
                    }
                }
            }
        }

        // 9. Retire-time head release.
        for tid in self.pending_release.drain() {
            if let Some(head) = self.ckpt_head[tid] {
                let nxt = self.ckpt_nxt[head];
                self.ckpt_head[tid] = nxt;
                if nxt.is_none() {
                    self.ckpt_tail[tid] = None;
                }
                self.ckpt_count[tid] -= 1;
                self.ckpt_entries[head] = CPRED_CKPT_EMPTY;
                self.ckpt_nxt[head] = self.ckpt_free_head;
                self.ckpt_free_head = Some(head);
                self.ckpt_free_count += 1;
            }
        }
    }
}
