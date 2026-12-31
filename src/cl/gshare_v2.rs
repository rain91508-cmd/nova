//! GshareV2CL: v2 gshare conditional predictor, converted from `gshare_v2_cl.py`.
//!
//! Implements the frozen BPU v2 §1.6.2 cPred_v2 port surface:
//! - Pure read `batch_lookup_req` at live `state_ghr[0]` (single loop yields
//!   both `taken_mask` and ADR-0050 D4 `sat_mask`, R1 bypass over `train_buf`).
//! - GHR-XORed counter indexing with S21 slot folding and ADR-0050 R10 `fold`
//!   bank partition strictly below the hash bits.
//! - H0 checkpoint reader rule: `train_req` indexes at `ckpt[ckpt_idx].ghr`,
//!   never live `state_ghr`.
//! - Intra-commit order (§4.6): `update_hist -> set_ghr -> alloc -> fill ->
//!   train -> squash_to (truncation-only, F-6) -> release_head`.

use crate::cl::bimodal_v2::{
    CPredCkptEntry, CPredPerfCensus, TrainBufEntry, CPRED_CKPT_EMPTY, CPRED_DEMAND_CAP,
    CPRED_MAX_BANKS, CPRED_PENDING_CAP, CPRED_PERF_ZERO, CPRED_TRAIN_EMPTY, SLOT_FOLD_MASK,
    TRAIN_BUF_EMPTY,
};
use crate::cl::params::{FT_SIZE_SLOTS, MAX_BPU_HISTORY_DEPTH, MAX_THREADS};
use crate::cl::types::{
    CPredBatchLookupReq, CPredBatchLookupResp, CPredChkptAllocReq, CPredFillReqV2,
    CPredWindowReq, CPredWindowResp,
    CPredSetGhrReq, CPredSquashToReqV2, CPredTrainReqV2, CPredUpdateHistReqV2, TageCheckpoint,
};
use ratchet::{cl_component, cl_impl, probe, ClTrace, Pending, PendingBatch, ProbeState};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct GshareAllocOp {
    ckpt_idx: usize,
    ghr: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct GshareCkptWriteOp {
    ckpt_idx: usize,
    ghr: u64,
    ckpt: Option<TageCheckpoint>,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::SLOT_FOLD_MASK;

    /// Fold a cycle-local census delta into the accumulated census
    /// (stateful-probe update RHS; `fill_burst_peak` is a max, not a sum).
    pub fn census_merged(
        cur: super::CPredPerfCensus,
        d: super::CPredPerfCensus,
    ) -> super::CPredPerfCensus {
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
        let mut i = 0;
        while i < super::CPRED_MAX_BANKS {
            out.bank_reads[i] = out.bank_reads[i].wrapping_add(d.bank_reads[i]);
            i += 1;
        }
        let mut i = 0;
        while i < super::CPRED_MAX_BANKS {
            out.bank_writes[i] = out.bank_writes[i].wrapping_add(d.bank_writes[i]);
            i += 1;
        }
        let mut i = 0;
        while i < super::CPRED_MAX_BANKS {
            out.bank_writes_landed[i] =
                out.bank_writes_landed[i].wrapping_add(d.bank_writes_landed[i]);
            i += 1;
        }
        let mut i = 0;
        while i < super::CPRED_MAX_BANKS {
            out.bank_installs[i] = out.bank_installs[i].wrapping_add(d.bank_installs[i]);
            i += 1;
        }
        if d.fill_burst_peak > out.fill_burst_peak {
            out.fill_burst_peak = d.fill_burst_peak;
        }
        out
    }

    pub fn sat_in_dir(counter: u8, taken: bool) -> bool {
        if taken {
            counter == 3
        } else {
            counter == 0
        }
    }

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

    /// §1.6.2 / §10 / ADR-0050 R10: fold bank bits strictly below hash & GHR.
    pub fn counter_index(
        key: u64,
        ghr: u64,
        inst_shift: u32,
        num_counters: usize,
        num_banks: usize,
    ) -> usize {
        let mut group = key.wrapping_shr(inst_shift);
        if ((key >> 1) & 1) != 0 {
            group ^= SLOT_FOLD_MASK % (num_counters as u64);
        }
        group ^= ghr;
        if num_banks <= 1 {
            (group as usize) % num_counters
        } else {
            let bank = bank_field(key, num_banks, inst_shift);
            let b = num_banks.trailing_zeros();
            let above = (group as usize) % (num_counters / num_banks);
            (above.wrapping_shl(b)) | bank
        }
    }
}

#[cl_component]
pub struct GshareV2CL<
    const NUM_COUNTERS: usize = 64,
    const GHR_WIDTH: u32 = 8,
    const INST_SHIFT: u32 = 2,
    const NUM_THREADS: usize = MAX_THREADS,
    const HIST_DEPTH: usize = MAX_BPU_HISTORY_DEPTH,
    const NUM_BANKS: usize = 1,
    const WRITE_SHARES_PORT: bool = false,
    const TRAIN_BUF_DEPTH: usize = 2,
> {
    #[state(default = [0; NUM_COUNTERS])]
    pub state_counters: [u8; NUM_COUNTERS],
    #[state(default = [0; NUM_COUNTERS])]
    pub next_counters: [u8; NUM_COUNTERS],

    #[state(default = [0; NUM_THREADS])]
    pub state_ghr: [u64; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub next_ghr: [u64; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub state_ghr_front: [u64; NUM_THREADS],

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
    pending_alloc: PendingBatch<GshareAllocOp, HIST_DEPTH>,
    #[pending]
    pending_ckpt_write: PendingBatch<GshareCkptWriteOp, CPRED_PENDING_CAP>,
    #[pending]
    pending_release: PendingBatch<usize, CPRED_PENDING_CAP>,
}

impl<
        const NUM_COUNTERS: usize,
        const GHR_WIDTH: u32,
        const INST_SHIFT: u32,
        const NUM_THREADS: usize,
        const HIST_DEPTH: usize,
        const NUM_BANKS: usize,
        const WRITE_SHARES_PORT: bool,
        const TRAIN_BUF_DEPTH: usize,
    >
    GshareV2CL<
        NUM_COUNTERS,
        GHR_WIDTH,
        INST_SHIFT,
        NUM_THREADS,
        HIST_DEPTH,
        NUM_BANKS,
        WRITE_SHARES_PORT,
        TRAIN_BUF_DEPTH,
    >
{
    pub fn construct() -> Self {
        assert!(NUM_COUNTERS > 0 && NUM_COUNTERS.is_power_of_two());
        assert!(NUM_BANKS > 0 && NUM_BANKS <= CPRED_MAX_BANKS && NUM_BANKS.is_power_of_two());
        assert!(NUM_BANKS <= NUM_COUNTERS);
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
        const NUM_COUNTERS: usize,
        const GHR_WIDTH: u32,
        const INST_SHIFT: u32,
        const NUM_THREADS: usize,
        const HIST_DEPTH: usize,
        const NUM_BANKS: usize,
        const WRITE_SHARES_PORT: bool,
        const TRAIN_BUF_DEPTH: usize,
    >
    GshareV2CL<
        NUM_COUNTERS,
        GHR_WIDTH,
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

    /// Pure read at live `state_ghr[0]`; charges `window_keys` if `window_count > 0`.
    #[callee(rdy = self.pending_batch_reads.len() + FT_SIZE_SLOTS <= CPRED_DEMAND_CAP
                 && self.pending_batch_bypass_hits.len() + FT_SIZE_SLOTS <= CPRED_DEMAND_CAP)]
    pub fn batch_lookup_req(&mut self, req: CPredBatchLookupReq) -> CPredBatchLookupResp {
        let ghr = self.state_ghr[0];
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
            let idx = pure::counter_index(req.keys[i], ghr, INST_SHIFT, NUM_COUNTERS, NUM_BANKS);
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
                let idx = pure::counter_index(
                    req.window_keys[w],
                    ghr,
                    INST_SHIFT,
                    NUM_COUNTERS,
                    NUM_BANKS,
                );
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

    /// Read-only L1 batch lookup at an explicit GHR image (used for paired lane B).
    #[callee]
    pub fn batch_lookup_at_ghr(&self, req: CPredBatchLookupReq, ghr: u64) -> CPredBatchLookupResp {
        let mut mask: u16 = 0;
        let mut sat_mask: u16 = 0;
        let count = if req.count > FT_SIZE_SLOTS {
            FT_SIZE_SLOTS
        } else {
            req.count
        };
        let mut i = 0;
        while i < count {
            let idx = pure::counter_index(req.keys[i], ghr, INST_SHIFT, NUM_COUNTERS, NUM_BANKS);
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

    /// L2 prediction reads final counter values at the carried history image.
    #[callee(rdy = self.pending_batch_reads.len() + FT_SIZE_SLOTS <= CPRED_DEMAND_CAP
                 && self.pending_batch_bypass_hits.len() + FT_SIZE_SLOTS <= CPRED_DEMAND_CAP)]
    pub fn window_at(&mut self, req: CPredWindowReq) -> CPredWindowResp {
        let mut counters = [0; FT_SIZE_SLOTS];
        let mut slot = 0;
        while slot < FT_SIZE_SLOTS && slot < req.count {
            let idx = pure::counter_index(req.keys[slot], req.ghr, INST_SHIFT, NUM_COUNTERS, NUM_BANKS);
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

    /// ADR-0050 §3.9 L1 <- L2 fill (uses request's carried `ghr`, zero read port).
    #[callee(rdy = self.pending_fill.len() < CPRED_PENDING_CAP)]
    pub fn fill_req(&mut self, req: CPredFillReqV2) {
        self.pending_fill.push(req);
    }

    #[callee(rdy = self.pending_train.len() < CPRED_PENDING_CAP)]
    pub fn train_req(&mut self, req: CPredTrainReqV2) {
        self.pending_train.push(req);
    }

    #[callee(rdy = self.pending_set_ghr.len() < CPRED_PENDING_CAP)]
    pub fn set_ghr_req(&mut self, req: CPredSetGhrReq) {
        self.pending_set_ghr.push(req);
    }

    /// Truncation-only (F-6).
    #[callee(rdy = self.pending_squash_to.len() < CPRED_PENDING_CAP)]
    pub fn squash_to_req(&mut self, req: CPredSquashToReqV2) {
        self.pending_squash_to.push(req);
    }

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
            None => panic!("GshareV2CL: checkpoint SRAM full (depth={HIST_DEPTH})"),
        };
        self.pending_alloc.push(GshareAllocOp {
            ckpt_idx: idx,
            ghr: req.ghr,
        });
        idx
    }

    #[callee(rdy = self.pending_ckpt_write.len() < CPRED_PENDING_CAP)]
    pub fn chkpt_write(&mut self, idx: usize, ghr: u64, ckpt: Option<TageCheckpoint>) {
        self.pending_ckpt_write.push(GshareCkptWriteOp {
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

    #[callee(rdy = self.pending_cell_reads.len() < CPRED_DEMAND_CAP
                 && self.pending_cell_bypass_hits.len() < CPRED_DEMAND_CAP)]
    pub fn counter_at(&mut self, key: u64, ghr: u64) -> u8 {
        let idx = pure::counter_index(key, ghr, INST_SHIFT, NUM_COUNTERS, NUM_BANKS);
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

        let ghr_mask: u64 = if GHR_WIDTH >= 64 {
            !0u64
        } else {
            (1u64.wrapping_shl(GHR_WIDTH)).wrapping_sub(1)
        };

        // Sync working copy of counters from committed.
        let mut ci = 0;
        while ci < NUM_COUNTERS {
            self.next_counters[ci] = self.state_counters[ci];
            ci += 1;
        }

        // 1. update_hist -> advance_front -> retry_restore -> set_ghr (§4.6).
        let mut g = self.state_ghr[0];
        for h in self.pending_hist.drain() {
            let bit: u64 = if h.taken_bit { 1 } else { 0 };
            g = ((g.wrapping_shl(1)) | bit) & ghr_mask;
        }

        let mut gf = self.state_ghr_front[0];
        for h in self.pending_advance_front.drain() {
            let bit: u64 = if h.taken_bit { 1 } else { 0 };
            gf = ((gf.wrapping_shl(1)) | bit) & ghr_mask;
        }
        self.state_ghr_front[0] = gf;

        if self.pending_retry_restore.try_consume().is_some() {
            g = gf;
        }

        let mut has_set_ghr = false;
        let mut set_val = 0u64;
        for s in self.pending_set_ghr.drain() {
            has_set_ghr = true;
            set_val = s.g & ghr_mask;
        }
        if has_set_ghr {
            g = set_val;
            self.state_ghr_front[0] = set_val;
        }
        self.next_ghr[0] = g;
        self.state_ghr[0] = g;

        // 2. Checkpoint allocations and writes.
        for op in self.pending_alloc.drain() {
            assert!(
                Some(op.ckpt_idx) == self.ckpt_free_head,
                "GshareV2CL alloc mismatch: free_head={:?}, got {}",
                self.ckpt_free_head,
                op.ckpt_idx
            );
            self.ckpt_free_head = self.ckpt_nxt[op.ckpt_idx];
            self.ckpt_free_count -= 1;
            self.ckpt_entries[op.ckpt_idx] = CPredCkptEntry {
                valid: true,
                ghr: op.ghr & ghr_mask,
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
                self.ckpt_entries[w.ckpt_idx].ghr = w.ghr & ghr_mask;
                self.ckpt_entries[w.ckpt_idx].ckpt = w.ckpt;
            }
        }

        // 3. §3.9 fills BEFORE train arbitration (direct write, uses req.ghr).
        let mut bank_has_fill = [false; NUM_BANKS];
        let mut bank_installs = [0u64; NUM_BANKS];
        for f in self.pending_fill.drain() {
            let idx = pure::counter_index(
                f.key,
                f.ghr & ghr_mask,
                INST_SHIFT,
                NUM_COUNTERS,
                NUM_BANKS,
            );
            let b = idx & (NUM_BANKS - 1);
            self.next_counters[idx] = f.value;
            bank_has_fill[b] = true;
            bank_installs[b] += 1;
        }

        let mut perf_delta = CPRED_PERF_ZERO;

        // 4. Fold predict reads + bypass hits per bank.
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

        // 5. Gather incoming trains and resolve H0 index from checkpoint SRAM.
        let mut incoming = [CPRED_TRAIN_EMPTY; CPRED_PENDING_CAP];
        let mut incoming_idx = [0usize; CPRED_PENDING_CAP];
        let mut incoming_len = 0usize;
        let mut rmw = [0u64; NUM_BANKS];
        let mut wr = [0u64; NUM_BANKS];
        for tr in self.pending_train.drain() {
            let ck_ghr = if tr.ckpt_idx < HIST_DEPTH && self.ckpt_entries[tr.ckpt_idx].valid {
                self.ckpt_entries[tr.ckpt_idx].ghr
            } else {
                self.state_ghr[0]
            };
            let idx = pure::counter_index(tr.key, ck_ghr, INST_SHIFT, NUM_COUNTERS, NUM_BANKS);
            let b = idx & (NUM_BANKS - 1);
            rmw[b] += 1;
            wr[b] += 1;
            incoming[incoming_len] = tr;
            incoming_idx[incoming_len] = idx;
            incoming_len += 1;
        }

        // 6. ADR-0050 D3/R10 per-bank arbitration.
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
            let idx = incoming_idx[ti];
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

        let mut wi = 0;
        while wi < NUM_COUNTERS {
            self.state_counters[wi] = self.next_counters[wi];
            wi += 1;
        }

        // 7. Truncation-only squash_to (F-6): leaves anchor live, touches NO GHR.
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

        // 8. Retire-time head release.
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

// ---- Phase 1G: Early-Mode GHR Prefix Ops, Rollback & Scalar Indirect Target Check ----
// CPredv2 §§4.2–4.4, IndirectPred §4.1:
// - Supports lookahead GHR advance across A/B prefix, exact pre-FT rollback on
//   override/retry, S5 BB-row/checkpoint allocation (2 new BBs vs open-row reuse
//   vs 1 remaining checkpoint stalling B), and newly exposed indirect target check
//   (requiring scalar target lookup + demotion on miss).

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct HistoryFinalizeReq {
    pub tid: usize,
    pub lane_count: usize,
    pub lane_new_bb: [bool; 2],
    pub lane_cond_bits: [u16; 2],
    pub lane_cond_count: [u8; 2],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct HistoryFinalizeResp {
    pub finalized_count: usize,
    pub rows_allocated: usize,
    pub b_stalled_ckpt: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct IndirectExposeCheck {
    pub is_indirect: bool,
    pub target_known: bool,
    pub predicted_target: u64,
    pub fallthrough_pc: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct IndirectExposeResult {
    pub needs_scalar_lookup: bool,
    pub demoted_to_fallthrough: bool,
    pub effective_target: u64,
}

#[cl_component]
pub struct HistoryScalarTargetCL<
    const NUM_THREADS: usize = MAX_THREADS,
    const MAX_CKPTS: usize = MAX_BPU_HISTORY_DEPTH,
> {
    #[state(default = [0; NUM_THREADS])]
    pub front_ghr: [u64; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub lookahead_ghr: [u64; NUM_THREADS],
    #[state(default = [MAX_CKPTS; NUM_THREADS])]
    pub free_ckpts: [usize; NUM_THREADS],
    #[state(default = [false; NUM_THREADS])]
    pub open_row_active: [bool; NUM_THREADS],
    #[state(default = 0)]
    pub last_finalized_count: usize,
    #[state(default = 0)]
    pub last_rows_allocated: usize,
    #[state(default = false)]
    pub last_b_stalled: bool,

    #[pending(vis = bypass)]
    pending_lookahead: Pending<(usize, u8, u16)>,
    #[pending(vis = bypass)]
    pending_rollback: Pending<(usize, u64)>,
    #[pending(vis = bypass)]
    pending_finalize: Pending<HistoryFinalizeReq>,
    #[pending(vis = bypass)]
    pending_set_free_ckpts: Pending<(usize, usize)>,
}

impl<const NUM_THREADS: usize, const MAX_CKPTS: usize>
    HistoryScalarTargetCL<NUM_THREADS, MAX_CKPTS>
{
    pub fn construct() -> Self {
        assert!(NUM_THREADS >= 1 && MAX_CKPTS >= 1);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const NUM_THREADS: usize, const MAX_CKPTS: usize>
    HistoryScalarTargetCL<NUM_THREADS, MAX_CKPTS>
{
    fn shift_ghr(&self, mut g: u64, count: u8, bits: u16) -> u64 {
        let mask = (1u64.wrapping_shl(crate::cl::params::BPU_GHR_WIDTH)).wrapping_sub(1);
        let n = (count as usize).min(16);
        let mut i = 0usize;
        while i < n {
            let b = ((bits.wrapping_shr(i as u32)) & 1) as u64;
            g = (g.wrapping_shl(1) | b) & mask;
            i = i.wrapping_add(1);
        }
        g
    }

    #[callee(vis = bypass)]
    pub fn advance_lookahead(&mut self, tid: usize, cond_count: u8, cond_bits: u16) {
        self.pending_lookahead.set((tid, cond_count, cond_bits));
    }

    #[callee(vis = bypass)]
    pub fn rollback_lookahead(&mut self, tid: usize, pre_ft_ghr: u64) {
        self.pending_rollback.set((tid, pre_ft_ghr));
    }

    #[callee(vis = bypass)]
    pub fn finalize_group(&mut self, req: HistoryFinalizeReq) {
        self.pending_finalize.set(req);
    }

    #[callee(vis = bypass)]
    pub fn set_free_ckpts(&mut self, tid: usize, free: usize) {
        self.pending_set_free_ckpts.set((tid, free));
    }

    /// Evaluate a newly exposed indirect branch (IndirectPred §4.1 / BPredUnitv2 §6.6a).
    #[callee(vis = bypass)]
    pub fn check_exposed_indirect(&mut self, chk: IndirectExposeCheck) -> IndirectExposeResult {
        if !chk.is_indirect {
            return IndirectExposeResult {
                needs_scalar_lookup: false,
                demoted_to_fallthrough: false,
                effective_target: chk.predicted_target,
            };
        }
        if !chk.target_known {
            IndirectExposeResult {
                needs_scalar_lookup: true,
                demoted_to_fallthrough: true,
                effective_target: chk.fallthrough_pc,
            }
        } else if chk.predicted_target == 0 {
            IndirectExposeResult {
                needs_scalar_lookup: false,
                demoted_to_fallthrough: true,
                effective_target: chk.fallthrough_pc,
            }
        } else {
            IndirectExposeResult {
                needs_scalar_lookup: false,
                demoted_to_fallthrough: false,
                effective_target: chk.predicted_target,
            }
        }
    }

    #[commit]
    pub fn commit(&mut self) {
        self.last_finalized_count = 0;
        self.last_rows_allocated = 0;
        self.last_b_stalled = false;

        if let Some((tid, free)) = self.pending_set_free_ckpts.try_consume() {
            self.free_ckpts[tid % NUM_THREADS] = free;
        }

        // 1. Rollback lookahead GHR (wins over same-cycle lookahead advance).
        let rb = self.pending_rollback.try_consume();
        if let Some((tid, pre_ghr)) = rb {
            let t = tid % NUM_THREADS;
            self.lookahead_ghr[t] = pre_ghr;
        }
        if let Some((tid, cnt, bits)) = self.pending_lookahead.try_consume() {
            let t = tid % NUM_THREADS;
            if rb.map(|(rt, _)| rt % NUM_THREADS) != Some(t) {
                self.lookahead_ghr[t] = self.shift_ghr(self.lookahead_ghr[t], cnt, bits);
            }
        }

        // 2. Finalize A then B in order: allocate checkpoint/row ONLY for new BBs;
        //    reuse open row otherwise; if only 1 checkpoint remains and both need new BBs,
        //    finalize A and stall B!
        if let Some(fin) = self.pending_finalize.try_consume() {
            let t = fin.tid % NUM_THREADS;
            let n = if fin.lane_count < 2 { fin.lane_count } else { 2 };
            let mut done = 0usize;
            let mut allocs = 0usize;
            let mut i = 0usize;
            while i < n {
                let need_new = fin.lane_new_bb[i] || !self.open_row_active[t];
                if need_new {
                    if self.free_ckpts[t] == 0 {
                        if i == 1 {
                            self.last_b_stalled = true;
                        }
                        break;
                    }
                    self.free_ckpts[t] = self.free_ckpts[t].wrapping_sub(1);
                    self.open_row_active[t] = true;
                    allocs = allocs.wrapping_add(1);
                }
                self.front_ghr[t] =
                    self.shift_ghr(self.front_ghr[t], fin.lane_cond_count[i], fin.lane_cond_bits[i]);
                if fin.lane_new_bb[i] {
                    self.open_row_active[t] = false;
                }
                done = done.wrapping_add(1);
                i = i.wrapping_add(1);
            }
            self.last_finalized_count = done;
            self.last_rows_allocated = allocs;
        }
    }
}
