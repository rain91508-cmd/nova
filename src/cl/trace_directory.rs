//! Unified Decoded Trace Cache Directory (TraceCache §§2, 2.1, 3, 4.1).
//!
//! Phase 1L standalone hardware block (`TraceDirectoryCL`):
//! - `ENTRIES = 128`, `WAYS = 4`, `TAG_BANKS = 4` (8 sets/bank), `MAX_VARIANTS = 2`.
//! - Exact bank/set hash from TraceCache §2 (`window = start_pc / 32`,
//!   `bank = window % 4`, `granule = (start_pc % 32) / 2`,
//!   `row = ((window / 4) ^ granule) % rows_per_bank`).
//! - Serves up to 2 arbitrary starts per cycle across 4 tag banks; oldest start
//!   wins a bank conflict and defers the younger start without creating a demand miss.
//! - Compares exact virtual start PC, thread, translation context, ordered FT prefix
//!   paths, and selects the longest compatible prefix (tie-break: MRU, then lowest way).
//! - Bounds path variants per `(start_pc, tid, context)` to `MAX_VARIANTS`, replaces
//!   duplicate paths in place, and supports targeted invalidation by entry, ICache
//!   `ICacheLineRef`, context, or continuation cancellation.

use crate::cl::params::{
    FT_SIZE, TRACE_ENTRIES, TRACE_MAX_FTS_TOTAL, TRACE_MAX_VARIANTS_PER_PC, TRACE_NUM_TAG_BANKS,
    TRACE_WAYS,
};
use crate::cl::types::{
    FtToken, ICacheLineRef, FT_TOKEN_EMPTY, ICACHE_LINE_REF_ALL, ICACHE_LINE_REF_EMPTY,
};
use ratchet::{cl_component, cl_impl, probe, ClTrace, Pending, PendingBatch, ProbeState};

/// Translation & permission context identity (TraceCache §2.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceContextId {
    pub priv_mode: u8,
    pub virt: bool,
    pub satp: u64,
    pub vsatp: u64,
    pub hgatp: u64,
    pub perm_bits: u8,
}

/// Ordered FT path summary stored in a directory entry (up to `TRACE_MAX_FTS_TOTAL` = 4 FTs).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceFtPath {
    pub ft_count: u8,
    pub window_bases: [u64; TRACE_MAX_FTS_TOTAL],
    pub internal_successors: [u64; TRACE_MAX_FTS_TOTAL],
    pub line_refs: [ICacheLineRef; TRACE_MAX_FTS_TOTAL],
}

/// Directory metadata entry (TraceCache §2.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceDirEntry {
    pub valid: bool,
    pub start_pc: u64,
    pub tid: u8,
    pub ctx: TraceContextId,
    pub version: u8,
    pub bank0_count: u8,
    pub bank1_count: u8,
    pub full_scalar_bank0: bool,
    pub path: TraceFtPath,
    pub cont_valid: bool,
    pub cont_window_base: u64,
    pub cont_resume_granule: u8,
    pub lru_age: u8,
}

pub const TRACE_DIR_ENTRY_EMPTY: TraceDirEntry = TraceDirEntry {
    valid: false,
    start_pc: 0,
    tid: 0,
    ctx: TraceContextId {
        priv_mode: 0,
        virt: false,
        satp: 0,
        vsatp: 0,
        hgatp: 0,
        perm_bits: 0,
    },
    version: 0,
    bank0_count: 0,
    bank1_count: 0,
    full_scalar_bank0: false,
    path: TraceFtPath {
        ft_count: 0,
        window_bases: [0; TRACE_MAX_FTS_TOTAL],
        internal_successors: [0; TRACE_MAX_FTS_TOTAL],
        line_refs: [ICACHE_LINE_REF_EMPTY; TRACE_MAX_FTS_TOTAL],
    },
    cont_valid: false,
    cont_window_base: 0,
    cont_resume_granule: 0,
    lru_age: 0,
};

/// Single lookup lane (up to 2 arbitrary starts per cycle).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceLookupLaneReq {
    pub valid: bool,
    pub tid: u8,
    pub start_pc: u64,
    pub ctx: TraceContextId,
    pub ft_token: FtToken,
    /// Number of known ordered FTs in the live prefix (1..=4).
    pub known_ft_count: u8,
    /// Known internal successors (index `k` is successor after FT `k`; 0 = unknown/pending).
    pub known_successors: [u64; TRACE_MAX_FTS_TOTAL],
}

/// Dual lookup request (lane 0 is strictly older than lane 1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceDualLookupReq {
    pub lanes: [TraceLookupLaneReq; 2],
}

pub const TRACE_LOOKUP_LANE_REQ_EMPTY: TraceLookupLaneReq = TraceLookupLaneReq {
    valid: false,
    tid: 0,
    start_pc: 0,
    ctx: TraceContextId {
        priv_mode: 0,
        virt: false,
        satp: 0,
        vsatp: 0,
        hgatp: 0,
        perm_bits: 0,
    },
    ft_token: FT_TOKEN_EMPTY,
    known_ft_count: 0,
    known_successors: [0; TRACE_MAX_FTS_TOTAL],
};

pub const TRACE_DUAL_LOOKUP_REQ_EMPTY: TraceDualLookupReq = TraceDualLookupReq {
    lanes: [TRACE_LOOKUP_LANE_REQ_EMPTY; 2],
};

/// Lookup result for one lane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceLookupLaneResp {
    pub valid: bool,
    pub deferred_bank_conflict: bool,
    pub hit: bool,
    pub definite_miss: bool,
    pub pending_path: bool,
    pub entry_idx: u16,
    pub way: u8,
    pub version: u8,
    pub matched_fts: u8,
    pub bank0_count: u8,
    pub bank1_count: u8,
    pub full_scalar_bank0: bool,
    pub cont_valid: bool,
    pub cont_window_base: u64,
    pub cont_resume_granule: u8,
    pub ft_token: FtToken,
    pub line_ref0: ICacheLineRef,
}

pub const TRACE_LOOKUP_LANE_RESP_EMPTY: TraceLookupLaneResp = TraceLookupLaneResp {
    valid: false,
    deferred_bank_conflict: false,
    hit: false,
    definite_miss: false,
    pending_path: false,
    entry_idx: 0,
    way: 0,
    version: 0,
    matched_fts: 0,
    bank0_count: 0,
    bank1_count: 0,
    full_scalar_bank0: false,
    cont_valid: false,
    cont_window_base: 0,
    cont_resume_granule: 0,
    ft_token: FT_TOKEN_EMPTY,
    line_ref0: ICACHE_LINE_REF_EMPTY,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceDualLookupResp {
    pub lanes: [TraceLookupLaneResp; 2],
}

/// Directory installation request (TraceCache §4.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceDirInstallReq {
    pub start_pc: u64,
    pub tid: u8,
    pub ctx: TraceContextId,
    pub bank0_count: u8,
    pub bank1_count: u8,
    pub full_scalar_bank0: bool,
    pub path: TraceFtPath,
    pub cont_valid: bool,
    pub cont_window_base: u64,
    pub cont_resume_granule: u8,
}

pub const TRACE_DIR_INSTALL_REQ_EMPTY: TraceDirInstallReq = TraceDirInstallReq {
    start_pc: 0,
    tid: 0,
    ctx: TraceContextId {
        priv_mode: 0,
        virt: false,
        satp: 0,
        vsatp: 0,
        hgatp: 0,
        perm_bits: 0,
    },
    bank0_count: 0,
    bank1_count: 0,
    full_scalar_bank0: false,
    path: TraceFtPath {
        ft_count: 0,
        window_bases: [0; TRACE_MAX_FTS_TOTAL],
        internal_successors: [0; TRACE_MAX_FTS_TOTAL],
        line_refs: [ICACHE_LINE_REF_EMPTY; TRACE_MAX_FTS_TOTAL],
    },
    cont_valid: false,
    cont_window_base: 0,
    cont_resume_granule: 0,
};

/// Pending continuation state per thread (TraceCache §3.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceContinuationState {
    pub valid: bool,
    pub pred_entry_idx: u16,
    pub pred_version: u8,
    pub ft_token: FtToken,
    pub window_base: u64,
    pub resume_granule: u8,
}

pub const TRACE_CONT_EMPTY: TraceContinuationState = TraceContinuationState {
    valid: false,
    pred_entry_idx: 0,
    pred_version: 0,
    ft_token: FT_TOKEN_EMPTY,
    window_base: 0,
    resume_granule: 0,
};

/// Invalidation request variants.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub enum TraceDirInvKind {
    #[default]
    All,
    ByLineRef(ICacheLineRef),
    ByContext(u8, TraceContextId),
    ByEntry(usize),
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{
        TraceDirEntry, TraceFtPath, TraceLookupLaneReq, TraceLookupLaneResp,
        TRACE_LOOKUP_LANE_RESP_EMPTY,
    };
    use crate::cl::params::{FT_SIZE, TRACE_MAX_FTS_TOTAL};

    /// Compute `(bank, row)` per TraceCache §2.
    pub fn bank_and_row<const BANKS: usize, const ROWS_PER_BANK: usize>(
        start_pc: u64,
    ) -> (usize, usize) {
        let window = start_pc / (FT_SIZE as u64);
        let bank = (window as usize) % BANKS;
        let granule = ((start_pc % (FT_SIZE as u64)) / 2) as usize;
        let row = (((window as usize) / BANKS) ^ granule) % ROWS_PER_BANK;
        (bank, row)
    }

    pub fn entry_index<const ROWS_PER_BANK: usize, const WAYS: usize>(
        bank: usize,
        row: usize,
        way: usize,
    ) -> usize {
        ((bank.wrapping_mul(ROWS_PER_BANK)).wrapping_add(row))
            .wrapping_mul(WAYS)
            .wrapping_add(way)
    }

    /// Compare two paths for exact duplicate installation (TraceCache §4.1).
    pub fn same_path(a: &TraceFtPath, b: &TraceFtPath) -> bool {
        if a.ft_count != b.ft_count {
            return false;
        }
        let n = (a.ft_count as usize).min(TRACE_MAX_FTS_TOTAL);
        let mut i = 0usize;
        while i < n {
            if a.window_bases[i] != b.window_bases[i] {
                return false;
            }
            if i + 1 < n && a.internal_successors[i] != b.internal_successors[i] {
                return false;
            }
            i = i.wrapping_add(1);
        }
        true
    }

    /// Check how many complete FTs of `entry` match `req`'s known ordered prefix.
    /// Returns `(matched_fts, path_mismatch, pending_unknown_succ)`.
    pub fn match_prefix(entry: &TraceDirEntry, req: &TraceLookupLaneReq) -> (u8, bool, bool) {
        let e_fts = (entry.path.ft_count as usize).min(TRACE_MAX_FTS_TOTAL);
        let k_fts = (req.known_ft_count as usize).min(TRACE_MAX_FTS_TOTAL);
        if e_fts == 0 || k_fts == 0 {
            return (0, true, false);
        }
        let limit = if e_fts < k_fts { e_fts } else { k_fts };
        let mut matched = 0usize;
        let mut i = 0usize;
        while i < limit {
            matched = matched.wrapping_add(1);
            // If entry continues to FT i+1, check internal successor after FT i.
            if i + 1 < e_fts {
                let req_succ = req.known_successors[i];
                if req_succ == 0 {
                    // Unknown successor leaves suffix pending; prefix up to `matched` is still compatible.
                    return (matched as u8, false, true);
                }
                if req_succ != entry.path.internal_successors[i] {
                    // Changed successor: retain complete prefix through FT i (TraceCache §3.2).
                    return (matched as u8, true, false);
                }
            }
            i = i.wrapping_add(1);
        }
        (matched as u8, false, false)
    }

    pub fn lookup_set<
        const ENTRIES: usize,
        const BANKS: usize,
        const ROWS_PER_BANK: usize,
        const WAYS: usize,
    >(
        table: &[TraceDirEntry; ENTRIES],
        req: TraceLookupLaneReq,
    ) -> TraceLookupLaneResp {
        let mut out = TRACE_LOOKUP_LANE_RESP_EMPTY;
        if !req.valid {
            return out;
        }
        out.valid = true;
        out.ft_token = req.ft_token;
        let (bank, row) = bank_and_row::<BANKS, ROWS_PER_BANK>(req.start_pc);

        let mut best_found = false;
        let mut best_way = 0usize;
        let mut best_eidx = 0usize;
        let mut best_matched = 0u8;
        let mut best_age = 255u8;
        let mut any_pending = false;

        let mut w = 0usize;
        while w < WAYS {
            let eidx = entry_index::<ROWS_PER_BANK, WAYS>(bank, row, w);
            let e = table[eidx];
            if e.valid && e.start_pc == req.start_pc && e.tid == req.tid && e.ctx == req.ctx {
                let (m, _mismatch, pending) = match_prefix(&e, &req);
                if pending {
                    any_pending = true;
                }
                if m > 0 {
                    let better = !best_found
                        || m > best_matched
                        || (m == best_matched && e.lru_age < best_age)
                        || (m == best_matched && e.lru_age == best_age && w < best_way);
                    if better {
                        best_found = true;
                        best_way = w;
                        best_eidx = eidx;
                        best_matched = m;
                        best_age = e.lru_age;
                    }
                }
            }
            w = w.wrapping_add(1);
        }

        if best_found {
            let e = table[best_eidx];
            out.hit = true;
            out.pending_path = any_pending;
            out.entry_idx = best_eidx as u16;
            out.way = best_way as u8;
            out.version = e.version;
            out.matched_fts = best_matched;
            out.bank0_count = e.bank0_count;
            out.bank1_count = e.bank1_count;
            out.full_scalar_bank0 = e.full_scalar_bank0;
            out.cont_valid = e.cont_valid;
            out.cont_window_base = e.cont_window_base;
            out.cont_resume_granule = e.cont_resume_granule;
            out.line_ref0 = e.path.line_refs[0];
        } else {
            out.definite_miss = !any_pending;
            out.pending_path = any_pending;
        }
        out
    }
}

#[cl_component]
pub struct TraceDirectoryCL<
    const ENTRIES: usize = TRACE_ENTRIES,
    const BANKS: usize = TRACE_NUM_TAG_BANKS,
    const WAYS: usize = TRACE_WAYS,
    const MAX_VARIANTS: usize = TRACE_MAX_VARIANTS_PER_PC,
> {
    #[state(default = [TRACE_DIR_ENTRY_EMPTY; ENTRIES])]
    pub entries: [TraceDirEntry; ENTRIES],
    /// Monotonic version counter per entry slot (incremented on every install/invalidation).
    #[state(default = [1; ENTRIES])]
    pub versions: [u8; ENTRIES],
    /// Last installed entry index and version (observable by TraceCache/testbench).
    #[state(default = 0)]
    pub last_installed_idx: usize,
    #[state(default = 0)]
    pub last_installed_version: u8,
    /// Single pending continuation per thread (TraceCache §3.1).
    #[state(default = TRACE_CONT_EMPTY)]
    pub pending_cont: TraceContinuationState,

    #[probe(state, layer = "perf", default = 0)]
    pub perf_lookups: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_bank_conflicts: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_installs: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_invalidations: ProbeState<u64>,

    #[pending(vis = bypass)]
    pending_install: Pending<TraceDirInstallReq>,
    #[pending(vis = bypass)]
    pending_touch_lru: PendingBatch<usize, 2>,
    #[pending(vis = bypass)]
    pending_inv: PendingBatch<TraceDirInvKind, 4>,
    #[pending(vis = bypass)]
    pending_inv_all: Pending<bool>,
    #[pending(vis = bypass)]
    pending_inv_all_ext: Pending<bool>,
    #[pending(vis = bypass)]
    pending_inv_line: PendingBatch<ICacheLineRef, 4>,
    #[pending(vis = bypass)]
    pending_inv_line_ext: PendingBatch<ICacheLineRef, 4>,
    #[pending(vis = bypass)]
    pending_set_cont: Pending<TraceContinuationState>,
    #[pending(vis = bypass)]
    pending_cancel_cont: Pending<bool>,
}

impl<const ENTRIES: usize, const BANKS: usize, const WAYS: usize, const MAX_VARIANTS: usize>
    TraceDirectoryCL<ENTRIES, BANKS, WAYS, MAX_VARIANTS>
{
    pub fn construct() -> Self {
        assert!(BANKS >= 1 && BANKS.is_power_of_two());
        assert!(WAYS >= 1 && MAX_VARIANTS >= 1 && MAX_VARIANTS <= WAYS);
        assert!(ENTRIES % (BANKS * WAYS) == 0);
        let rows_per_bank = ENTRIES / (BANKS * WAYS);
        assert!(rows_per_bank >= 1 && rows_per_bank.is_power_of_two());
        Self::cl_new()
    }
}

#[cl_impl]
impl<const ENTRIES: usize, const BANKS: usize, const WAYS: usize, const MAX_VARIANTS: usize>
    TraceDirectoryCL<ENTRIES, BANKS, WAYS, MAX_VARIANTS>
{
    /// Dual arbitrary-start tag lookup over `BANKS` tag banks (lane 0 wins bank conflict).
    #[callee(vis = bypass)]
    pub fn lookup_dual(&mut self, req: TraceDualLookupReq) -> TraceDualLookupResp {
        if req.lanes[0].valid || req.lanes[1].valid {
            probe!(self.perf_lookups += 1);
        }
        let mut resp = TraceDualLookupResp {
            lanes: [TRACE_LOOKUP_LANE_RESP_EMPTY; 2],
        };
        let rows_per_bank = ENTRIES / (BANKS * WAYS);
        let mut lane0_bank = BANKS;

        if req.lanes[0].valid {
            let win0 = req.lanes[0].start_pc / (FT_SIZE as u64);
            lane0_bank = (win0 as usize) % BANKS;
            resp.lanes[0] = self.lookup_one(req.lanes[0], rows_per_bank);
        }
        if req.lanes[1].valid {
            let win1 = req.lanes[1].start_pc / (FT_SIZE as u64);
            let lane1_bank = (win1 as usize) % BANKS;
            if req.lanes[0].valid && lane1_bank == lane0_bank {
                // Bank conflict defers younger lane without creating a demand miss.
                resp.lanes[1] = TRACE_LOOKUP_LANE_RESP_EMPTY;
                resp.lanes[1].valid = true;
                resp.lanes[1].deferred_bank_conflict = true;
                resp.lanes[1].ft_token = req.lanes[1].ft_token;
            } else {
                resp.lanes[1] = self.lookup_one(req.lanes[1], rows_per_bank);
            }
        }
        resp
    }

    fn lookup_one(&self, req: TraceLookupLaneReq, rows_per_bank: usize) -> TraceLookupLaneResp {
        let mut out = TRACE_LOOKUP_LANE_RESP_EMPTY;
        if !req.valid {
            return out;
        }
        out.valid = true;
        out.ft_token = req.ft_token;
        let window = req.start_pc / (FT_SIZE as u64);
        let bank = (window as usize) % BANKS;
        let granule = ((req.start_pc % (FT_SIZE as u64)) / 2) as usize;
        let row = (((window as usize) / BANKS) ^ granule) % rows_per_bank;

        let mut best_found = false;
        let mut best_way = 0usize;
        let mut best_eidx = 0usize;
        let mut best_matched = 0u8;
        let mut best_age = 255u8;
        let mut any_pending = false;

        let mut w = 0usize;
        while w < WAYS {
            let eidx = ((bank.wrapping_mul(rows_per_bank)).wrapping_add(row))
                .wrapping_mul(WAYS)
                .wrapping_add(w);
            let e = self.entries[eidx];
            if e.valid && e.start_pc == req.start_pc && e.tid == req.tid && e.ctx == req.ctx {
                let (m, _mismatch, pending) = pure::match_prefix(&e, &req);
                if pending {
                    any_pending = true;
                }
                if m > 0 {
                    let better = !best_found
                        || m > best_matched
                        || (m == best_matched && e.lru_age < best_age)
                        || (m == best_matched && e.lru_age == best_age && w < best_way);
                    if better {
                        best_found = true;
                        best_way = w;
                        best_eidx = eidx;
                        best_matched = m;
                        best_age = e.lru_age;
                    }
                }
            }
            w = w.wrapping_add(1);
        }

        if best_found {
            let e = self.entries[best_eidx];
            out.hit = true;
            out.pending_path = any_pending;
            out.entry_idx = best_eidx as u16;
            out.way = best_way as u8;
            out.version = e.version;
            out.matched_fts = best_matched;
            out.bank0_count = e.bank0_count;
            out.bank1_count = e.bank1_count;
            out.full_scalar_bank0 = e.full_scalar_bank0;
            out.cont_valid = e.cont_valid;
            out.cont_window_base = e.cont_window_base;
            out.cont_resume_granule = e.cont_resume_granule;
            out.line_ref0 = e.path.line_refs[0];
        } else {
            out.definite_miss = !any_pending;
            out.pending_path = any_pending;
        }
        out
    }

    #[callee(vis = bypass)]
    pub fn install(&mut self, req: TraceDirInstallReq) {
        self.pending_install.set(req);
    }

    /// Live `TraceBuilderCL -> TraceDirectoryCL` install returning the target `(entry_idx, version)` (C13b).
    #[callee(vis = bypass)]
    pub fn install_alloc(&mut self, req: TraceDirInstallReq) -> (usize, u8) {
        let rows_per_bank = ENTRIES / (BANKS * WAYS);
        let window = req.start_pc / (FT_SIZE as u64);
        let bank = (window as usize) % BANKS;
        let granule = ((req.start_pc % (FT_SIZE as u64)) / 2) as usize;
        let row = (((window as usize) / BANKS) ^ granule) % rows_per_bank;
        let set_base = ((bank.wrapping_mul(rows_per_bank)).wrapping_add(row)).wrapping_mul(WAYS);

        let mut dup_way: Option<usize> = None;
        let mut variant_count = 0usize;
        let mut lru_variant_way = 0usize;
        let mut lru_variant_age = 0u8;
        let mut invalid_way: Option<usize> = None;
        let mut lru_way = 0usize;
        let mut lru_age = 0u8;

        let mut w = 0usize;
        while w < WAYS {
            let e = self.entries[set_base.wrapping_add(w)];
            if !e.valid {
                if invalid_way.is_none() {
                    invalid_way = Some(w);
                }
            } else {
                if e.lru_age >= lru_age {
                    lru_age = e.lru_age;
                    lru_way = w;
                }
                if e.start_pc == req.start_pc && e.tid == req.tid && e.ctx == req.ctx {
                    if pure::same_path(&e.path, &req.path) {
                        dup_way = Some(w);
                    }
                    if variant_count == 0 || e.lru_age >= lru_variant_age {
                        lru_variant_age = e.lru_age;
                        lru_variant_way = w;
                    }
                    variant_count = variant_count.wrapping_add(1);
                }
            }
            w = w.wrapping_add(1);
        }
        let target_way = if let Some(dw) = dup_way {
            dw
        } else if variant_count >= MAX_VARIANTS {
            lru_variant_way
        } else if let Some(iw) = invalid_way {
            iw
        } else {
            lru_way
        };
        let target_idx = set_base.wrapping_add(target_way);
        let next_ver = self.versions[target_idx].wrapping_add(1);
        let ver = if next_ver == 0 { 1 } else { next_ver };
        self.pending_install.set(req);
        (target_idx, ver)
    }

    #[callee(vis = bypass)]
    pub fn invalidate_all(&mut self) {
        self.pending_inv_all.set(true);
    }

    #[callee(vis = bypass)]
    pub fn invalidate_all_ext(&mut self) {
        self.pending_inv_all_ext.set(true);
    }

    #[callee(vis = bypass)]
    pub fn invalidate_line_ref(&mut self, lref: ICacheLineRef) {
        if lref.valid {
            self.pending_inv_line.push(lref);
        }
    }

    #[callee(vis = bypass)]
    pub fn invalidate_line_ref_ext(&mut self, lref: ICacheLineRef) {
        if lref.valid {
            self.pending_inv_line_ext.push(lref);
        }
    }

    #[callee(vis = bypass)]
    pub fn touch_lru(&mut self, entry_idx: usize) {
        self.pending_touch_lru.push(entry_idx);
    }

    #[callee(vis = bypass)]
    pub fn invalidate(&mut self, kind: TraceDirInvKind) {
        self.pending_inv.push(kind);
    }

    #[callee(vis = bypass)]
    pub fn set_continuation(&mut self, cont: TraceContinuationState) {
        self.pending_set_cont.set(cont);
    }

    #[callee(vis = bypass)]
    pub fn cancel_continuation(&mut self) {
        self.pending_cancel_cont.set(true);
    }

    #[commit]
    pub fn apply(&mut self) {
        let rows_per_bank = ENTRIES / (BANKS * WAYS);

        // 1. Continuation cancel / update.
        let cont_cancelled = self.pending_cancel_cont.try_consume().unwrap_or(false);
        if cont_cancelled {
            self.pending_cont = TRACE_CONT_EMPTY;
        }
        if let Some(c) = self.pending_set_cont.try_consume() {
            if !cont_cancelled {
                self.pending_cont = c;
            }
        }

        // 2. Apply LRU touches for successful uses.
        for eidx in self.pending_touch_lru.drain() {
            if eidx < ENTRIES && self.entries[eidx].valid {
                let set_base = (eidx / WAYS).wrapping_mul(WAYS);
                let old_age = self.entries[eidx].lru_age;
                let mut w = 0usize;
                while w < WAYS {
                    let idx = set_base.wrapping_add(w);
                    if self.entries[idx].valid && self.entries[idx].lru_age < old_age {
                        self.entries[idx].lru_age = self.entries[idx].lru_age.wrapping_add(1);
                    }
                    w = w.wrapping_add(1);
                }
                self.entries[eidx].lru_age = 0;
            }
        }

        // 3. Apply install (duplicate -> LRU variant at cap -> invalid way -> LRU way).
        if let Some(req) = self.pending_install.try_consume() {
            let window = req.start_pc / (FT_SIZE as u64);
            let bank = (window as usize) % BANKS;
            let granule = ((req.start_pc % (FT_SIZE as u64)) / 2) as usize;
            let row = (((window as usize) / BANKS) ^ granule) % rows_per_bank;
            let set_base = ((bank.wrapping_mul(rows_per_bank)).wrapping_add(row)).wrapping_mul(WAYS);

            let mut dup_way: Option<usize> = None;
            let mut variant_count = 0usize;
            let mut lru_variant_way = 0usize;
            let mut lru_variant_age = 0u8;
            let mut invalid_way: Option<usize> = None;
            let mut lru_way = 0usize;
            let mut lru_age = 0u8;

            let mut w = 0usize;
            while w < WAYS {
                let e = self.entries[set_base.wrapping_add(w)];
                if !e.valid {
                    if invalid_way.is_none() {
                        invalid_way = Some(w);
                    }
                } else {
                    if e.lru_age >= lru_age {
                        lru_age = e.lru_age;
                        lru_way = w;
                    }
                    if e.start_pc == req.start_pc && e.tid == req.tid && e.ctx == req.ctx {
                        if pure::same_path(&e.path, &req.path) {
                            dup_way = Some(w);
                        }
                        if variant_count == 0 || e.lru_age >= lru_variant_age {
                            lru_variant_age = e.lru_age;
                            lru_variant_way = w;
                        }
                        variant_count = variant_count.wrapping_add(1);
                    }
                }
                w = w.wrapping_add(1);
            }

            let chosen_way = if let Some(dw) = dup_way {
                dw
            } else if variant_count >= MAX_VARIANTS {
                lru_variant_way
            } else if let Some(iw) = invalid_way {
                iw
            } else {
                lru_way
            };

            let target_idx = set_base.wrapping_add(chosen_way);
            let next_ver = self.versions[target_idx].wrapping_add(1);
            let ver = if next_ver == 0 { 1 } else { next_ver };
            self.versions[target_idx] = ver;

            // Age other valid ways in the set so the newly published entry is MRU (0).
            let mut aw = 0usize;
            while aw < WAYS {
                let idx = set_base.wrapping_add(aw);
                if idx != target_idx && self.entries[idx].valid && self.entries[idx].lru_age < 254 {
                    self.entries[idx].lru_age = self.entries[idx].lru_age.wrapping_add(1);
                }
                aw = aw.wrapping_add(1);
            }

            self.entries[target_idx] = TraceDirEntry {
                valid: true,
                start_pc: req.start_pc,
                tid: req.tid,
                ctx: req.ctx,
                version: ver,
                bank0_count: req.bank0_count,
                bank1_count: req.bank1_count,
                full_scalar_bank0: req.full_scalar_bank0,
                path: req.path,
                cont_valid: req.cont_valid,
                cont_window_base: req.cont_window_base,
                cont_resume_granule: req.cont_resume_granule,
                lru_age: 0,
            };
            self.last_installed_idx = target_idx;
            self.last_installed_version = ver;
            probe!(self.perf_installs += 1);
        }

        // 4. Invalidations ALWAYS win on the publication edge (TraceCache §4.1).
        let inv_all = self.pending_inv_all.try_consume().unwrap_or(false)
            || self.pending_inv_all_ext.try_consume().unwrap_or(false);
        if inv_all {
            let mut i = 0usize;
            while i < ENTRIES {
                if self.entries[i].valid {
                    self.entries[i].valid = false;
                    let nv = self.versions[i].wrapping_add(1);
                    self.versions[i] = if nv == 0 { 1 } else { nv };
                    if self.pending_cont.valid && (self.pending_cont.pred_entry_idx as usize) == i {
                        self.pending_cont = TRACE_CONT_EMPTY;
                    }
                    probe!(self.perf_invalidations += 1);
                }
                i = i.wrapping_add(1);
            }
        }
        for lref in self.pending_inv_line.drain() {
            let mut i = 0usize;
            while i < ENTRIES {
                let e = self.entries[i];
                if e.valid {
                    let mut hit = false;
                    // Scan every path slot: the builder records
                    // each distinct source reference there.
                    let n = TRACE_MAX_FTS_TOTAL;
                    let mut k = 0usize;
                    while k < n {
                        if lref == ICACHE_LINE_REF_ALL
                            || (e.path.line_refs[k].valid && e.path.line_refs[k] == lref)
                        {
                            hit = true;
                        }
                        k = k.wrapping_add(1);
                    }
                    if hit {
                        self.entries[i].valid = false;
                        let nv = self.versions[i].wrapping_add(1);
                        self.versions[i] = if nv == 0 { 1 } else { nv };
                        if self.pending_cont.valid && (self.pending_cont.pred_entry_idx as usize) == i {
                            self.pending_cont = TRACE_CONT_EMPTY;
                        }
                        probe!(self.perf_invalidations += 1);
                    }
                }
                i = i.wrapping_add(1);
            }
        }
        for lref in self.pending_inv_line_ext.drain() {
            let mut i = 0usize;
            while i < ENTRIES {
                let e = self.entries[i];
                if e.valid {
                    let mut hit = false;
                    // Scan every path slot: the builder records
                    // each distinct source reference there.
                    let n = TRACE_MAX_FTS_TOTAL;
                    let mut k = 0usize;
                    while k < n {
                        if lref == ICACHE_LINE_REF_ALL
                            || (e.path.line_refs[k].valid && e.path.line_refs[k] == lref)
                        {
                            hit = true;
                        }
                        k = k.wrapping_add(1);
                    }
                    if hit {
                        self.entries[i].valid = false;
                        let nv = self.versions[i].wrapping_add(1);
                        self.versions[i] = if nv == 0 { 1 } else { nv };
                        if self.pending_cont.valid && (self.pending_cont.pred_entry_idx as usize) == i {
                            self.pending_cont = TRACE_CONT_EMPTY;
                        }
                        probe!(self.perf_invalidations += 1);
                    }
                }
                i = i.wrapping_add(1);
            }
        }
        for inv in self.pending_inv.drain() {
            let mut i = 0usize;
            while i < ENTRIES {
                let e = self.entries[i];
                if e.valid {
                    let kill = match inv {
                        TraceDirInvKind::All => true,
                        TraceDirInvKind::ByEntry(ei) => i == ei,
                        TraceDirInvKind::ByContext(tid, ctx) => e.tid == tid && e.ctx == ctx,
                        TraceDirInvKind::ByLineRef(lref) => {
                            let mut hit = false;
                            // Scan every path slot: the builder records
                            // each distinct source reference there.
                            let n = TRACE_MAX_FTS_TOTAL;
                            let mut k = 0usize;
                            while k < n {
                                if lref == ICACHE_LINE_REF_ALL
                                    || (e.path.line_refs[k].valid && e.path.line_refs[k] == lref)
                                {
                                    hit = true;
                                }
                                k = k.wrapping_add(1);
                            }
                            hit
                        }
                    };
                    if kill {
                        self.entries[i].valid = false;
                        let nv = self.versions[i].wrapping_add(1);
                        self.versions[i] = if nv == 0 { 1 } else { nv };
                        if self.pending_cont.valid && (self.pending_cont.pred_entry_idx as usize) == i {
                            self.pending_cont = TRACE_CONT_EMPTY;
                        }
                        probe!(self.perf_invalidations += 1);
                    }
                }
                i = i.wrapping_add(1);
            }
        }
    }
}
