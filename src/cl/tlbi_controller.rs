//! TlbiControllerCL: TLBI sync barrier controller (ADR 0013),
//! converted from `tlbi_controller_cl.py`.
//!
//! 4-step sync barrier flow:
//! 1. `tlbi_req(tid)` buffers into `pending_tlbi_req`.
//! 2. `#[commit]` commits `state_tlbi_in_flight[tid] = true`.
//! 3. `up_once_barrier` reads `state_*` only: fires `lsq_tlbi_inv(tid)` and
//!    buffers `pending_inv_sent[tid]`; once `state_inv_sent[tid]` and
//!    `state_sync_comp[tid]` are both committed, fires `tlbi_complete(tid)` and
//!    buffers `pending_complete[tid]`.
//! 4. `#[commit]` clears all three state bits for `tid` upon `pending_complete`.

use crate::cl::params::MAX_THREADS;
use ratchet::{cl_component, cl_impl, Caller, Pending, PendingBatch};

#[cl_component]
pub struct TlbiControllerCL<const NT: usize = MAX_THREADS> {
    // Persistent barrier state per thread (mutated only in #[commit]).
    #[state(default = [false; NT])]
    pub state_tlbi_in_flight: [bool; NT],
    #[state(default = [false; NT])]
    pub state_inv_sent: [bool; NT],
    #[state(default = [false; NT])]
    pub state_sync_comp: [bool; NT],

    // Layer 1 pending batches (supports multiple tids in the same cycle).
    #[pending]
    pending_tlbi_req: PendingBatch<usize, NT>,
    #[pending]
    pending_sync_comp: PendingBatch<usize, NT>,
    // Layer 2-4 pending buffers (from up_once_barrier).
    #[pending]
    pending_inv_sent: [Pending<()>; NT],
    #[pending]
    pending_complete: [Pending<()>; NT],

    // Caller outputs.
    #[caller]
    pub lsq_tlbi_inv: Caller<usize, ()>,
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
    /// Commit -> Controller: start a TLBI sync barrier for `tid`.
    #[callee]
    pub fn tlbi_req(&mut self, tid: usize) {
        assert!(tid < NT, "TlbiControllerCL: tid {tid} out of range");
        self.pending_tlbi_req.push(tid);
    }

    /// LSQ -> Controller: all stale entries for `tid` are re-translated.
    #[callee]
    pub fn lsq_tlbi_sync_comp(&mut self, tid: usize) {
        assert!(tid < NT, "TlbiControllerCL: tid {tid} out of range");
        self.pending_sync_comp.push(tid);
    }

    /// Reads committed `state_*` only so `lsq_tlbi_inv -> LSQ -> lsq_tlbi_sync_comp`
    /// never forms a same-cycle scheduling cycle.
    #[once]
    pub fn up_once_barrier(&mut self) {
        let mut tid = 0;
        while tid < NT {
            if self.state_tlbi_in_flight[tid]
                && !self.state_inv_sent[tid]
                && !self.pending_inv_sent[tid].valid()
                && self.lsq_tlbi_inv.rdy()
            {
                self.lsq_tlbi_inv.call(tid);
                self.pending_inv_sent[tid].set(());
            }
            if self.state_inv_sent[tid]
                && self.state_sync_comp[tid]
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
        for tid in self.pending_tlbi_req.drain() {
            self.state_tlbi_in_flight[tid] = true;
        }
        for tid in self.pending_sync_comp.drain() {
            self.state_sync_comp[tid] = true;
        }
        let mut tid = 0;
        while tid < NT {
            if self.pending_inv_sent[tid].try_consume().is_some() {
                self.state_inv_sent[tid] = true;
            }
            if self.pending_complete[tid].try_consume().is_some() {
                self.state_tlbi_in_flight[tid] = false;
                self.state_inv_sent[tid] = false;
                self.state_sync_comp[tid] = false;
            }
            tid += 1;
        }
    }
}
