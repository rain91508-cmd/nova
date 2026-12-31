//! Trace selection, continuation, validation and transfer control (TraceCache §§3, 5).
//!
//! Phase 2D standalone hardware block (`TraceCacheCL`):
//! - Sequences registered directory selection, payload bank read, prefix validation
//!   against final FT stamps and live ICache line references, staged suffix waiting
//!   for confirmation, and internal-cut continuation.
//! - Delivers a valid A prefix while rejecting an invalid/mismatched B (returning
//!   first unserved instruction to ordinary Fetch).
//! - Rejects cross-4KiB-page splits before their first halfword.
//! - Retains stalled reservations without loss; revokes dependent transfers when
//!   a source line is invalidated on the transfer edge.

use crate::cl::params::{MAX_THREADS, TRACE_MAX_FTS_TOTAL};
use crate::cl::types::{FtToken, ICacheLineRef, FT_TOKEN_EMPTY, ICACHE_LINE_REF_EMPTY};
use ratchet::{cl_component, cl_impl, probe, ClTrace, Pending, PendingBatch, ProbeState};

/// Registered directory selection staged for payload read & transfer validation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceSelectionStage {
    pub valid: bool,
    pub tid: usize,
    pub entry_idx: u16,
    pub version: u8,
    pub bank0_count: u8,
    pub bank1_count: u8,
    pub bank0_read_done: bool,
    pub bank1_read_done: bool,
    pub ft_count: u8,
    pub ft_tokens: [FtToken; TRACE_MAX_FTS_TOTAL],
    pub expected_successors: [u64; TRACE_MAX_FTS_TOTAL],
    pub line_refs: [ICacheLineRef; TRACE_MAX_FTS_TOTAL],
    pub has_cross_page_split: bool,
    pub split_before_inst: u8,
    pub cont_valid: bool,
    pub cont_window_base: u64,
    pub cont_resume_granule: u8,
    pub reserved_rows: u8,
}

pub const TRACE_SELECTION_EMPTY: TraceSelectionStage = TraceSelectionStage {
    valid: false,
    tid: 0,
    entry_idx: 0,
    version: 0,
    bank0_count: 0,
    bank1_count: 0,
    bank0_read_done: false,
    bank1_read_done: false,
    ft_count: 0,
    ft_tokens: [FT_TOKEN_EMPTY; TRACE_MAX_FTS_TOTAL],
    expected_successors: [0; TRACE_MAX_FTS_TOTAL],
    line_refs: [ICACHE_LINE_REF_EMPTY; TRACE_MAX_FTS_TOTAL],
    has_cross_page_split: false,
    split_before_inst: 0,
    cont_valid: false,
    cont_window_base: 0,
    cont_resume_granule: 0,
    reserved_rows: 0,
};

/// Live final stamp and access facts supplied by Fetch at transfer validation (TraceCache §3.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceTransferFacts {
    pub valid: bool,
    pub tid: usize,
    pub entry_version_live: bool,
    pub ft_confirmed: [bool; TRACE_MAX_FTS_TOTAL],
    pub ft_token_live: [bool; TRACE_MAX_FTS_TOTAL],
    pub live_successors: [u64; TRACE_MAX_FTS_TOTAL],
    pub line_ref_live: [bool; TRACE_MAX_FTS_TOTAL],
    pub downstream_ready: bool,
}

/// Transfer validation outcome for one cycle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceTransferOutcome {
    pub valid: bool,
    pub transferred_fts: u8,
    pub transferred_insts: u8,
    pub fallback_to_fetch: bool,
    pub restart_inside_ft: bool,
    pub resume_granule: u8,
    pub suffix_staged: bool,
    pub revoked_on_edge: bool,
    pub cont_issued: bool,
}

pub const TRACE_TRANSFER_OUTCOME_EMPTY: TraceTransferOutcome = TraceTransferOutcome {
    valid: false,
    transferred_fts: 0,
    transferred_insts: 0,
    fallback_to_fetch: false,
    restart_inside_ft: false,
    resume_granule: 0,
    suffix_staged: false,
    revoked_on_edge: false,
    cont_issued: false,
};

#[cl_component]
pub struct TraceCacheCL<const NT: usize = MAX_THREADS> {
    #[state(default = [TRACE_SELECTION_EMPTY; NT])]
    pub staged: [TraceSelectionStage; NT],
    #[state(default = [TRACE_TRANSFER_OUTCOME_EMPTY; NT])]
    pub last_outcome: [TraceTransferOutcome; NT],
    #[state(default = [false; NT])]
    pub cont_pending: [bool; NT],
    #[state(default = [0; NT])]
    pub cont_resume_granule: [u8; NT],
    #[state(default = [0; NT])]
    pub held_reservations: [u8; NT],

    #[probe(state, layer = "perf", default = 0)]
    pub perf_transfers: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_partial_fallbacks: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_edge_revocations: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_page_split_rejects: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_continuations: ProbeState<u64>,

    #[pending(vis = bypass)]
    pending_select: Pending<TraceSelectionStage>,
    #[pending(vis = bypass)]
    pending_bank2_ready: Pending<usize>,
    #[pending(vis = bypass)]
    pending_validate: Pending<TraceTransferFacts>,
    #[pending(vis = bypass)]
    pending_inv_line: PendingBatch<ICacheLineRef, 2>,
    #[pending(vis = bypass)]
    pending_cancel: Pending<usize>,
}

impl<const NT: usize> TraceCacheCL<NT> {
    pub fn construct() -> Self {
        assert!(NT >= 1 && NT.is_power_of_two());
        Self::cl_new()
    }
}

#[cl_impl]
impl<const NT: usize> TraceCacheCL<NT> {
    #[callee(vis = bypass)]
    pub fn stage_selection(&mut self, sel: TraceSelectionStage) {
        if sel.valid {
            self.pending_select.set(sel);
        }
    }

    /// Signal completion of a delayed bank-1 payload read for thread `tid`.
    #[callee(vis = bypass)]
    pub fn complete_bank2_read(&mut self, tid: usize) {
        self.pending_bank2_ready.set(tid);
    }

    /// Submit final FT stamps and access results to validate & transfer.
    #[callee(vis = bypass)]
    pub fn validate_and_transfer(&mut self, facts: TraceTransferFacts) {
        if facts.valid {
            self.pending_validate.set(facts);
        }
    }

    /// Physical line invalidation racing the transfer edge (TraceCache §5: inv always wins).
    #[callee(vis = bypass)]
    pub fn invalidate_line(&mut self, lref: ICacheLineRef) {
        if lref.valid {
            self.pending_inv_line.push(lref);
        }
    }

    /// Cancel staged selection and continuation for `tid` (squash/context change).
    #[callee(vis = bypass)]
    pub fn cancel_thread(&mut self, tid: usize) {
        self.pending_cancel.set(tid);
    }

    #[commit]
    pub fn apply(&mut self) {
        let mut t = 0usize;
        while t < NT {
            self.last_outcome[t] = TRACE_TRANSFER_OUTCOME_EMPTY;
            t = t.wrapping_add(1);
        }

        // 0. Collect same-edge line invalidations (always win over transfer).
        let mut inv_refs = [ICACHE_LINE_REF_EMPTY; 2];
        let mut inv_cnt = 0usize;
        for lr in self.pending_inv_line.drain() {
            if inv_cnt < 2 {
                inv_refs[inv_cnt] = lr;
                inv_cnt = inv_cnt.wrapping_add(1);
            }
        }

        // 1. Thread cancel.
        let cancel_tid = self.pending_cancel.try_consume().map(|x| x % NT);
        if let Some(ct) = cancel_tid {
            self.staged[ct] = TRACE_SELECTION_EMPTY;
            self.cont_pending[ct] = false;
            self.cont_resume_granule[ct] = 0;
            self.held_reservations[ct] = 0;
        }

        // 2. Stage new directory selection (and issue continuation if internal cut).
        if let Some(sel) = self.pending_select.try_consume() {
            let st = sel.tid % NT;
            if Some(st) != cancel_tid {
                self.staged[st] = sel;
                self.held_reservations[st] = sel.reserved_rows;
                if sel.cont_valid {
                    self.cont_pending[st] = true;
                    self.cont_resume_granule[st] = sel.cont_resume_granule;
                    probe!(self.perf_continuations += 1);
                }
            }
        }

        // 3. Complete delayed bank-1 read.
        if let Some(bt) = self.pending_bank2_ready.try_consume() {
            let bt = bt % NT;
            if Some(bt) != cancel_tid && self.staged[bt].valid {
                self.staged[bt].bank1_read_done = true;
            }
        }

        // 4. Validate and transfer staged selection against live final facts.
        if let Some(facts) = self.pending_validate.try_consume() {
            let vt = facts.tid % NT;
            if Some(vt) == cancel_tid || !self.staged[vt].valid {
                return;
            }
            let sel = self.staged[vt];

            // Check same-edge invalidation against all contributing line refs.
            let mut revoked = !facts.entry_version_live;
            let nfts = (sel.ft_count as usize).min(TRACE_MAX_FTS_TOTAL);
            let mut fi = 0usize;
            while fi < nfts {
                if !facts.line_ref_live[fi] {
                    revoked = true;
                }
                let mut ii = 0usize;
                while ii < inv_cnt {
                    if sel.line_refs[fi].valid && sel.line_refs[fi] == inv_refs[ii] {
                        revoked = true;
                    }
                    ii = ii.wrapping_add(1);
                }
                fi = fi.wrapping_add(1);
            }

            if revoked {
                self.staged[vt] = TRACE_SELECTION_EMPTY;
                self.cont_pending[vt] = false;
                self.held_reservations[vt] = 0;
                self.last_outcome[vt] = TraceTransferOutcome {
                    valid: true,
                    transferred_fts: 0,
                    transferred_insts: 0,
                    fallback_to_fetch: true,
                    restart_inside_ft: false,
                    resume_granule: 0,
                    suffix_staged: false,
                    revoked_on_edge: true,
                    cont_issued: false,
                };
                probe!(self.perf_edge_revocations += 1);
                return;
            }

            // If downstream is stalled, retain ALL stalled reservations and staged state.
            if !facts.downstream_ready {
                self.last_outcome[vt] = TraceTransferOutcome {
                    valid: true,
                    transferred_fts: 0,
                    transferred_insts: 0,
                    fallback_to_fetch: false,
                    restart_inside_ft: false,
                    resume_granule: 0,
                    suffix_staged: true,
                    revoked_on_edge: false,
                    cont_issued: self.cont_pending[vt],
                };
                return;
            }

            // Compute longest contiguous validated FT prefix (cap at 2 FTs/cycle = fetchFTWidth).
            let mut valid_fts = 0u8;
            let mut mismatch = false;
            let mut waiting_confirm = false;
            let mut k = 0usize;
            while k < nfts && valid_fts < 2 {
                if !facts.ft_token_live[k] {
                    mismatch = true;
                    break;
                }
                if !facts.ft_confirmed[k] {
                    // Pending confirmation holds affected span (never implies mismatch).
                    waiting_confirm = true;
                    break;
                }
                valid_fts = valid_fts.wrapping_add(1);
                // Check internal successor to FT k+1 if trace continues beyond k.
                if k + 1 < nfts && facts.live_successors[k] != sel.expected_successors[k] {
                    // Preserve validated complete FT prefix through k; reject B / suffix!
                    mismatch = true;
                    break;
                }
                k = k.wrapping_add(1);
            }

            // Cross-4KiB-page split ends the trace before its first halfword (TraceCache §3.2).
            let mut insts = if sel.bank1_read_done {
                sel.bank0_count.wrapping_add(sel.bank1_count)
            } else {
                sel.bank0_count
            };
            let mut fallback = mismatch;
            if sel.has_cross_page_split {
                if sel.split_before_inst < insts {
                    insts = sel.split_before_inst;
                }
                fallback = true;
                probe!(self.perf_page_split_rejects += 1);
            }

            if valid_fts == 0 && !waiting_confirm {
                // Full reject -> fallback to ordinary Fetch, cancel continuation.
                self.staged[vt] = TRACE_SELECTION_EMPTY;
                self.cont_pending[vt] = false;
                self.held_reservations[vt] = 0;
                self.last_outcome[vt] = TraceTransferOutcome {
                    valid: true,
                    transferred_fts: 0,
                    transferred_insts: 0,
                    fallback_to_fetch: true,
                    restart_inside_ft: false,
                    resume_granule: 0,
                    suffix_staged: false,
                    revoked_on_edge: false,
                    cont_issued: false,
                };
                probe!(self.perf_partial_fallbacks += 1);
                return;
            }

            // Delayed bank 2 or pending confirmation leaves suffix staged!
            let needs_bank2 = sel.bank1_count > 0 && !sel.bank1_read_done && !mismatch && !sel.has_cross_page_split;
            let suffix_remains = waiting_confirm || needs_bank2;

            // Internal cut preserves resume_granule if full trace reached the cut; partial hit cancels cont.
            let reached_cut = sel.cont_valid && !mismatch && !sel.has_cross_page_split && !suffix_remains;
            if !reached_cut && (mismatch || sel.has_cross_page_split) {
                self.cont_pending[vt] = false;
            }

            self.last_outcome[vt] = TraceTransferOutcome {
                valid: true,
                transferred_fts: valid_fts,
                transferred_insts: if valid_fts > 0 { insts } else { 0 },
                fallback_to_fetch: fallback,
                restart_inside_ft: reached_cut,
                resume_granule: if reached_cut { sel.cont_resume_granule } else { 0 },
                suffix_staged: suffix_remains,
                revoked_on_edge: false,
                cont_issued: reached_cut,
            };

            if valid_fts > 0 {
                probe!(self.perf_transfers += 1);
            }
            if fallback {
                probe!(self.perf_partial_fallbacks += 1);
            }
            if !suffix_remains {
                self.staged[vt] = TRACE_SELECTION_EMPTY;
                self.held_reservations[vt] = 0;
            }
        }
    }
}


// ---- Cutover 6 (T8): Live Window Trace Cache + TCT Confidence Gating ----

pub const LIVE_TCT_ENTRIES: usize = 512;
pub const LIVE_TCT_THRESHOLD: u8 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LiveTraceLookupReq {
    pub vaddr: u64,
    pub ctx_sig: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LiveTraceLookupResp {
    pub hit: bool,
    pub data: ratchet::Bits<512>,
    pub line_ref: ICacheLineRef,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LiveTraceInstallReq {
    pub vaddr: u64,
    pub ctx_sig: u64,
    pub data: ratchet::Bits<512>,
    pub line_ref: ICacheLineRef,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LiveTraceEntry {
    pub valid: bool,
    pub vaddr: u64,
    pub ctx_sig: u64,
    pub data: ratchet::Bits<512>,
    pub line_ref: ICacheLineRef,
}

pub const LIVE_TRACE_ENTRY_EMPTY: LiveTraceEntry = LiveTraceEntry {
    valid: false,
    vaddr: 0,
    ctx_sig: 0,
    data: ratchet::Bits::<512>::ZERO,
    line_ref: ICACHE_LINE_REF_EMPTY,
};

#[cl_component]
pub struct LiveTraceCacheCL<const SETS: usize = 32, const WAYS: usize = 4> {
    #[state(default = [[LIVE_TRACE_ENTRY_EMPTY; WAYS]; SETS])]
    pub entries: [[LiveTraceEntry; WAYS]; SETS],
    #[state(default = [0; SETS])]
    pub rr_way: [u8; SETS],
    #[state(default = [0; LIVE_TCT_ENTRIES])]
    pub tct_cnt: [u8; LIVE_TCT_ENTRIES],

    #[probe(state, layer = "perf", default = 0)]
    pub perf_installs: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_flushes: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_revokes: ProbeState<u64>,

    #[pending]
    pending_installs: ratchet::PendingBatch<LiveTraceInstallReq, 4>,
    #[pending]
    pending_revokes: ratchet::PendingBatch<ICacheLineRef, 4>,
    #[pending]
    pending_revokes_ic: ratchet::PendingBatch<ICacheLineRef, 4>,
    #[pending]
    pending_flush: ratchet::Pending<()>,
    #[pending]
    pending_inv_flush: ratchet::Pending<()>,
}

impl<const SETS: usize, const WAYS: usize> LiveTraceCacheCL<SETS, WAYS> {
    pub fn construct() -> Self {
        assert!(SETS > 0 && SETS.is_power_of_two());
        assert!(WAYS > 0);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const SETS: usize, const WAYS: usize> LiveTraceCacheCL<SETS, WAYS> {
    fn set_of(&self, vaddr: u64) -> usize {
        ((vaddr.wrapping_shr(5)) as usize) & (SETS - 1)
    }

    fn tct_idx(&self, vaddr: u64) -> usize {
        let h = vaddr.wrapping_shr(5) ^ vaddr.wrapping_shr(14);
        (h as usize) & (LIVE_TCT_ENTRIES - 1)
    }

    #[callee]
    pub fn lookup(&self, req: LiveTraceLookupReq) -> LiveTraceLookupResp {
        let set = self.set_of(req.vaddr);
        let mut w = 0usize;
        while w < WAYS {
            let e = self.entries[set][w];
            if e.valid && e.vaddr == req.vaddr && e.ctx_sig == req.ctx_sig {
                return LiveTraceLookupResp {
                    hit: true,
                    data: e.data,
                    line_ref: e.line_ref,
                };
            }
            w = w.wrapping_add(1);
        }
        LiveTraceLookupResp {
            hit: false,
            data: ratchet::Bits::<512>::ZERO,
            line_ref: ICACHE_LINE_REF_EMPTY,
        }
    }

    #[callee(rdy = self.pending_installs.len() < 4)]
    pub fn install(&mut self, req: LiveTraceInstallReq) {
        self.pending_installs.push(req);
    }

    #[callee(rdy = self.pending_revokes.len() < 4)]
    pub fn revoke_line_ref(&mut self, lref: ICacheLineRef) {
        self.pending_revokes.push(lref);
    }

    #[callee(rdy = self.pending_revokes_ic.len() < 4)]
    pub fn revoke_line_ref_ic(&mut self, lref: ICacheLineRef) {
        self.pending_revokes_ic.push(lref);
    }

    #[callee]
    pub fn flush_all(&mut self) {
        self.pending_flush.set(());
    }

    #[callee]
    pub fn flush_inv(&mut self) {
        self.pending_inv_flush.set(());
    }

    #[commit]
    pub fn commit(&mut self) {
        let fl_local = self.pending_flush.try_consume().is_some();
        let fl_inv = self.pending_inv_flush.try_consume().is_some();
        if fl_local || fl_inv {
            let mut s = 0usize;
            while s < SETS {
                let mut w = 0usize;
                while w < WAYS {
                    self.entries[s][w].valid = false;
                    w = w.wrapping_add(1);
                }
                s = s.wrapping_add(1);
            }
            self.pending_installs.clear();
            self.pending_revokes.clear();
            self.pending_revokes_ic.clear();
            probe!(self.perf_flushes += 1);
            return;
        }
        let mut revoked = [ICACHE_LINE_REF_EMPTY; 8];
        let mut rev_n = 0usize;
        for lref in self.pending_revokes.drain() {
            if !lref.valid {
                continue;
            }
            if rev_n < 8 {
                revoked[rev_n] = lref;
                rev_n = rev_n.wrapping_add(1);
            }
        }
        for lref in self.pending_revokes_ic.drain() {
            if !lref.valid {
                continue;
            }
            if rev_n < 8 {
                revoked[rev_n] = lref;
                rev_n = rev_n.wrapping_add(1);
            }
        }
        let mut ri_apply = 0usize;
        while ri_apply < rev_n {
            let lref = revoked[ri_apply];
            let mut s = 0usize;
            while s < SETS {
                let mut w = 0usize;
                while w < WAYS {
                    let e = self.entries[s][w];
                    if e.valid && e.line_ref.valid && e.line_ref == lref {
                        self.entries[s][w].valid = false;
                        probe!(self.perf_revokes += 1);
                    }
                    w = w.wrapping_add(1);
                }
                s = s.wrapping_add(1);
            }
            ri_apply = ri_apply.wrapping_add(1);
        }
        for req in self.pending_installs.drain() {
            let mut killed = false;
            if req.line_ref.valid {
                let mut ri = 0usize;
                while ri < rev_n {
                    if revoked[ri] == req.line_ref {
                        killed = true;
                        break;
                    }
                    ri = ri.wrapping_add(1);
                }
            }
            if killed {
                continue;
            }
            let tidx = self.tct_idx(req.vaddr);
            if self.tct_cnt[tidx] < 15 {
                self.tct_cnt[tidx] = self.tct_cnt[tidx].wrapping_add(1);
            }
            if self.tct_cnt[tidx] < LIVE_TCT_THRESHOLD {
                continue;
            }
            let set = self.set_of(req.vaddr);
            let mut found = WAYS;
            let mut w = 0usize;
            while w < WAYS {
                let e = self.entries[set][w];
                if e.valid && e.vaddr == req.vaddr && e.ctx_sig == req.ctx_sig {
                    found = w;
                    break;
                }
                w = w.wrapping_add(1);
            }
            let way = if found < WAYS {
                found
            } else {
                let v = self.rr_way[set] as usize;
                self.rr_way[set] = ((v.wrapping_add(1)) % WAYS) as u8;
                v
            };
            self.entries[set][way] = LiveTraceEntry {
                valid: true,
                vaddr: req.vaddr,
                ctx_sig: req.ctx_sig,
                data: req.data,
                line_ref: req.line_ref,
            };
            probe!(self.perf_installs += 1);
        }
    }
}

// ---- C11 (FE-8): Decoded-Template Trace Cache (bypassing ordinary DecodeCL) ----

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct DecodedTraceEntry {
    pub valid: bool,
    pub pc: u64,
    pub mach: u32,
    pub is_true_nop: bool,
    pub is_ctrl: bool,
    pub is_direct_control: bool,
    pub is_uncond_control: bool,
    pub direct_target: u64,
    pub direct_target_valid: bool,
    pub dr_template: crate::cl::types::DynInstDecodeRename,
}

pub const DECODED_TRACE_ENTRY_EMPTY: DecodedTraceEntry = DecodedTraceEntry {
    valid: false,
    pc: 0,
    mach: 0,
    is_true_nop: false,
    is_ctrl: false,
    is_direct_control: false,
    is_uncond_control: false,
    direct_target: 0,
    direct_target_valid: false,
    dr_template: crate::cl::types::DYN_INST_DR_EMPTY,
};

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct DecodedTraceLookupResp {
    pub hit: bool,
    pub entry: DecodedTraceEntry,
}

/// Decoded-template trace cache (`SETS` sets x `WAYS` ways) storing pre-decoded
/// `DynInstDecodeRename` templates for ordinary-Decode bypass (FE-8).
#[cl_component]
pub struct DecodedTraceCacheCL<const SETS: usize = 64, const WAYS: usize = 4> {
    #[state(default = [[DECODED_TRACE_ENTRY_EMPTY; WAYS]; SETS])]
    pub entries: [[DecodedTraceEntry; WAYS]; SETS],
    #[state(default = [0; SETS])]
    pub rr_way: [u8; SETS],

    #[probe(state, layer = "perf", default = 0)]
    pub perf_installs: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_flushes: ProbeState<u64>,

    #[pending]
    pending_installs: ratchet::PendingBatch<DecodedTraceEntry, 8>,
    #[pending]
    pending_flush: ratchet::Pending<()>,
    #[pending]
    pending_inv_flush: ratchet::Pending<()>,
}

impl<const SETS: usize, const WAYS: usize> DecodedTraceCacheCL<SETS, WAYS> {
    pub fn construct() -> Self {
        assert!(SETS > 0 && SETS.is_power_of_two());
        assert!(WAYS > 0);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const SETS: usize, const WAYS: usize> DecodedTraceCacheCL<SETS, WAYS> {
    fn set_of(&self, pc: u64) -> usize {
        ((pc.wrapping_shr(1)) as usize) & (SETS - 1)
    }

    #[callee]
    pub fn lookup(&self, key: (u64, u32)) -> DecodedTraceLookupResp {
        let (pc, mach) = key;
        let set = self.set_of(pc);
        let mut w = 0usize;
        while w < WAYS {
            let e = self.entries[set][w];
            if e.valid && e.pc == pc && e.mach == mach {
                return DecodedTraceLookupResp { hit: true, entry: e };
            }
            w = w.wrapping_add(1);
        }
        DecodedTraceLookupResp {
            hit: false,
            entry: DECODED_TRACE_ENTRY_EMPTY,
        }
    }

    #[callee(rdy = self.pending_installs.len() < 8)]
    pub fn install(&mut self, entry: DecodedTraceEntry) {
        self.pending_installs.push(entry);
    }

    #[callee]
    pub fn flush_all(&mut self) {
        self.pending_flush.set(());
    }

    #[callee]
    pub fn flush_inv(&mut self) {
        self.pending_inv_flush.set(());
    }

    #[commit]
    pub fn commit(&mut self) {
        let fl_local = self.pending_flush.try_consume().is_some();
        let fl_inv = self.pending_inv_flush.try_consume().is_some();
        if fl_local || fl_inv {
            let mut s = 0usize;
            while s < SETS {
                let mut w = 0usize;
                while w < WAYS {
                    self.entries[s][w].valid = false;
                    w = w.wrapping_add(1);
                }
                s = s.wrapping_add(1);
            }
            self.pending_installs.clear();
            probe!(self.perf_flushes += 1);
            return;
        }
        for req in self.pending_installs.drain() {
            if !req.valid {
                continue;
            }
            let set = self.set_of(req.pc);
            let mut hit_way: Option<usize> = None;
            let mut empty_way: Option<usize> = None;
            let mut w = 0usize;
            while w < WAYS {
                let e = self.entries[set][w];
                if e.valid && e.pc == req.pc && e.mach == req.mach {
                    hit_way = Some(w);
                    break;
                }
                if !e.valid && empty_way.is_none() {
                    empty_way = Some(w);
                }
                w = w.wrapping_add(1);
            }
            let way = match hit_way {
                Some(hw) => hw,
                None => match empty_way {
                    Some(ew) => ew,
                    None => {
                        let rw = (self.rr_way[set] as usize) % WAYS;
                        self.rr_way[set] = ((rw.wrapping_add(1)) % WAYS) as u8;
                        rw
                    }
                },
            };
            self.entries[set][way] = req;
            probe!(self.perf_installs += 1);
        }
    }
}
