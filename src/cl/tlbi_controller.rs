//! TlbiControllerCL: external TLBI barrier controller
//! (MMU_Block_Spec.md sections 3.6 and 4.14).
//!
//! One barrier runs for one thread at a time. A request starts a
//! barrier; a request during a barrier queues for exactly one next
//! barrier (further requests coalesce into that next barrier, whose
//! sweep follows them). The controller fires the squash trigger to
//! commit, the invalidation notice to the queue, and the notice to
//! the MMU sweep together. The barrier completes only after the
//! notice and after all three sync conditions report for this
//! barrier: commit squash done, queue sync complete (no uncommitted
//! queue entry and no response echo for a squashed entry), and MMU
//! sweep done. A sync report that arrives before the notice of the
//! current barrier is stale and completes nothing. A same-cycle
//! request is never cleared by a completion.

use crate::cl::params::MAX_THREADS;
use ratchet::{cl_component, cl_impl, Caller, Pending, PendingBatch};

/// Sink for a thread-id notice port. Compositions bind a notice caller
/// here by default so elaboration succeeds standalone; the composed
/// core rebinds the caller to the real consumer (last bind wins).
#[cl_component]
pub struct TidSinkCL {
    #[state(default = 0)]
    pub count: usize,
    #[state(default = 0)]
    pub last_tid: usize,
    #[pending]
    pending: PendingBatch<usize, 4>,
}

impl TidSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl TidSinkCL {
    #[callee]
    pub fn recv(&mut self, tid: usize) {
        self.pending.push(tid);
    }

    #[commit]
    pub fn commit(&mut self) {
        for tid in self.pending.drain() {
            self.count += 1;
            self.last_tid = tid;
        }
    }
}

#[cl_component]
pub struct TlbiControllerCL<const NT: usize = MAX_THREADS> {
    // Barrier state per thread (mutated only in #[commit]).
    #[state(default = [false; NT])]
    pub state_active: [bool; NT],
    #[state(default = [false; NT])]
    pub state_inv_sent: [bool; NT],
    #[state(default = [false; NT])]
    pub state_squash_done: [bool; NT],
    #[state(default = [false; NT])]
    pub state_lsq_sync: [bool; NT],
    #[state(default = [false; NT])]
    pub state_sweep_done: [bool; NT],
    #[state(default = [false; NT])]
    pub state_queued_next: [bool; NT],

    // Layer 1 pending inputs.
    #[pending]
    pending_req: PendingBatch<usize, 4>,
    #[pending]
    pending_squash_done: PendingBatch<usize, 4>,
    #[pending]
    pending_lsq_sync: PendingBatch<usize, 4>,
    #[pending]
    pending_sweep_done: PendingBatch<usize, 4>,
    // Pending outputs from up_once_barrier.
    #[pending]
    pending_inv_sent: [Pending<()>; NT],
    #[pending]
    pending_complete: [Pending<()>; NT],

    // Caller outputs (spec section 3.6 ports; the MMU notice is the
    // internal fan-out of the queue notice to the sweep owner).
    #[caller]
    pub tlbi_squash: Caller<usize, ()>,
    #[caller]
    pub lsq_tlbi_inv: Caller<usize, ()>,
    #[caller]
    pub mmu_tlbi_inv: Caller<usize, ()>,
    #[caller]
    pub tlbi_complete: Caller<usize, ()>,
}

impl<const NT: usize> TlbiControllerCL<NT> {
    pub fn construct() -> Self {
        assert!(NT >= 1, "TlbiControllerCL: NT must be >= 1");
        Self::cl_new()
    }
}

#[cl_impl]
impl<const NT: usize> TlbiControllerCL<NT> {
    /// External request: start (or queue) an invalidation barrier.
    #[callee]
    pub fn tlbi_req(&mut self, tid: usize) {
        assert!(tid < NT, "TlbiControllerCL: tid {tid} out of range");
        self.pending_req.push(tid);
    }

    /// Commit reports the squash done for a thread.
    #[callee]
    pub fn tlbi_squash_done(&mut self, tid: usize) {
        assert!(tid < NT, "TlbiControllerCL: tid {tid} out of range");
        self.pending_squash_done.push(tid);
    }

    /// Queue reports its sync conditions hold for a thread.
    #[callee]
    pub fn lsq_tlbi_sync_comp(&mut self, tid: usize) {
        assert!(tid < NT, "TlbiControllerCL: tid {tid} out of range");
        self.pending_lsq_sync.push(tid);
    }

    /// MMU reports the sweep done for a thread.
    #[callee]
    pub fn mmu_tlbi_sweep_done(&mut self, tid: usize) {
        assert!(tid < NT, "TlbiControllerCL: tid {tid} out of range");
        self.pending_sweep_done.push(tid);
    }

    /// Reads committed state only, so a notice and its sync report
    /// never form a same-cycle scheduling cycle.
    #[once]
    pub fn up_once_barrier(&mut self) {
        let mut tid = 0;
        while tid < NT {
            if self.state_active[tid]
                && !self.state_inv_sent[tid]
                && !self.pending_inv_sent[tid].valid()
                && self.tlbi_squash.rdy()
                && self.lsq_tlbi_inv.rdy()
                && self.mmu_tlbi_inv.rdy()
            {
                self.tlbi_squash.call(tid);
                self.lsq_tlbi_inv.call(tid);
                self.mmu_tlbi_inv.call(tid);
                self.pending_inv_sent[tid].set(());
            }
            if self.state_active[tid]
                && self.state_inv_sent[tid]
                && self.state_squash_done[tid]
                && self.state_lsq_sync[tid]
                && self.state_sweep_done[tid]
                && !self.pending_complete[tid].valid()
                && self.tlbi_complete.rdy()
            {
                self.tlbi_complete.call(tid);
                self.pending_complete[tid].set(());
            }
            tid += 1;
        }
    }

    #[commit]
    pub fn commit(&mut self) {
        // 1. Sync reports count only for a barrier whose notice
        //    already stands committed. A stale report from an
        //    earlier barrier (or before any request) is dropped.
        for tid in self.pending_squash_done.drain() {
            if self.state_active[tid] && self.state_inv_sent[tid] {
                self.state_squash_done[tid] = true;
            }
        }
        for tid in self.pending_lsq_sync.drain() {
            if self.state_active[tid] && self.state_inv_sent[tid] {
                self.state_lsq_sync[tid] = true;
            }
        }
        for tid in self.pending_sweep_done.drain() {
            if self.state_active[tid] && self.state_inv_sent[tid] {
                self.state_sweep_done[tid] = true;
            }
        }
        // 2. Notice sent this cycle becomes committed state. Sync
        //    reports drained above cannot belong to this notice.
        let mut tid = 0;
        while tid < NT {
            if self.pending_inv_sent[tid].try_consume().is_some() {
                self.state_inv_sent[tid] = true;
            }
            tid += 1;
        }
        // 3. Completion clears the barrier and starts a queued
        //    next barrier in the same commit.
        let mut tid = 0;
        while tid < NT {
            if self.pending_complete[tid].try_consume().is_some() {
                self.state_inv_sent[tid] = false;
                self.state_squash_done[tid] = false;
                self.state_lsq_sync[tid] = false;
                self.state_sweep_done[tid] = false;
                if self.state_queued_next[tid] {
                    self.state_queued_next[tid] = false;
                    self.state_active[tid] = true;
                } else {
                    self.state_active[tid] = false;
                }
            }
            tid += 1;
        }
        // 4. Requests last: a same-cycle request starts or queues
        //    a barrier and is never cleared by the completion
        //    above. Requests during a barrier coalesce into one
        //    queued next barrier.
        for tid in self.pending_req.drain() {
            if self.state_active[tid] {
                self.state_queued_next[tid] = true;
            } else {
                self.state_active[tid] = true;
                self.state_inv_sent[tid] = false;
                self.state_squash_done[tid] = false;
                self.state_lsq_sync[tid] = false;
                self.state_sweep_done[tid] = false;
            }
        }
    }
}
