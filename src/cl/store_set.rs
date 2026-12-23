//! StoreSet: StoreSet memory-dependence predictor (SSIT, LFST, direct-indexed
//! `store_list`, and clear counter), converted from `store_set_cl.py`.
//!
//! - `check_inst(pc)`: combinational SSIT + LFST read (promoted from PyMTL3's
//!   plain-method workaround to a native Ratchet `#[callee]`). Returns
//!   `StoreSetPrediction { valid, ssid, sq_idx }`, carrying `ssid` even when
//!   LFST is invalid so the parent can stamp the SQ entry for `clear_lfst`.
//! - `violation`, `populate_lfst`, `clear_lfst`, `squash`: buffered in
//!   independent single-slot `Pending` fields (derived `rdy()` enforces
//!   single-occupancy per cycle) and applied in fixed source order in
//!   `#[commit]`: violation -> populate_lfst -> clear_lfst -> positional
//!   squash (P5: ring-descent offsets `[first_off..=last_off]`, no seqnums).

use crate::cl::params::{LFST_SIZE, MAX_THREADS, SQ_SIZE, SSIT_ASSOC, SSIT_SIZE};
use ratchet::{cl_component, cl_impl, ClTrace, Pending};

/// Result of combinational `check_inst(pc)` lookup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct StoreSetPrediction {
    pub valid: bool,
    pub ssid: usize,
    pub sq_idx: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ViolationReq {
    pub store_pc: u64,
    pub load_pc: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PopulateLfstReq {
    pub ssid: usize,
    pub sq_idx: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ClearLfstReq {
    pub ssid: usize,
    pub sq_idx: usize,
}

/// P5 positional squash request: ring-descent offsets `[first_off..=last_off]`
/// within one thread's SQ partition (`sq_base`, `tail_local`); `first_off == None`
/// denotes an empty squashed run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct StoreSetSquashReq {
    pub sq_base: usize,
    pub tail_local: usize,
    pub first_off: Option<usize>,
    pub last_off: Option<usize>,
    pub tid: usize,
}

#[cl_component]
pub struct StoreSet<
    const SSIT_N: usize = SSIT_SIZE,
    const LFST_N: usize = LFST_SIZE,
    const SQ_N: usize = SQ_SIZE,
    const SQ_PT: usize = { SQ_SIZE / MAX_THREADS },
> {
    #[state(default = [false; SSIT_N])]
    pub ssit_valid: [bool; SSIT_N],
    #[state(default = [0; SSIT_N])]
    pub ssit_ssid: [usize; SSIT_N],

    #[state(default = [0; LFST_N])]
    pub lfst: [usize; LFST_N],
    #[state(default = [false; LFST_N])]
    pub valid_lfst: [bool; LFST_N],

    #[state(default = [false; SQ_N])]
    pub store_list_valid: [bool; SQ_N],
    #[state(default = [0; SQ_N])]
    pub store_list_ssid: [usize; SQ_N],

    #[state(default = 0)]
    pub clear_counter: u64,

    #[pending]
    pending_violation: Pending<ViolationReq>,
    #[pending]
    pending_populate: Pending<PopulateLfstReq>,
    #[pending]
    pending_clear: Pending<ClearLfstReq>,
    #[pending]
    pending_squash: Pending<StoreSetSquashReq>,

    /// Number of SSIT sets (`SSIT_N / ssit_assoc`).
    pub ssit_num_sets: usize,
    /// Clear threshold for global SSIT invalidation.
    pub clear_period: u64,
}

impl<const SSIT_N: usize, const LFST_N: usize, const SQ_N: usize, const SQ_PT: usize>
    StoreSet<SSIT_N, LFST_N, SQ_N, SQ_PT>
{
    pub fn construct(ssit_assoc: usize, clear_period: u64) -> Self {
        assert!(ssit_assoc >= 1 && SSIT_N % ssit_assoc == 0);
        assert!(SQ_PT >= 1 && SQ_PT <= SQ_N);
        Self::cl_new(SSIT_N / ssit_assoc, clear_period)
    }

    pub fn construct_default(clear_period: u64) -> Self {
        Self::construct(SSIT_ASSOC, clear_period)
    }
}

#[cl_impl]
impl<const SSIT_N: usize, const LFST_N: usize, const SQ_N: usize, const SQ_PT: usize>
    StoreSet<SSIT_N, LFST_N, SQ_N, SQ_PT>
{
    fn ssit_idx(&self, pc: u64) -> usize {
        ((pc >> 2) as usize) % self.ssit_num_sets
    }

    fn ssit_lookup(&self, pc: u64) -> (bool, usize) {
        let idx = self.ssit_idx(pc);
        if self.ssit_valid[idx] {
            (true, self.ssit_ssid[idx])
        } else {
            (false, 0)
        }
    }

    fn calc_ssid(&self, pc: u64) -> usize {
        ((pc ^ (pc >> 10)) as usize) % LFST_N
    }

    /// Combinational SSIT + LFST read (Spec §3.1, ADR 0024 D5 reversal).
    /// Returns `(valid, ssid, producer_sq_idx)`.
    #[callee]
    pub fn check_inst(&self, pc: u64) -> StoreSetPrediction {
        let (valid, ssid) = self.ssit_lookup(pc);
        if !valid {
            return StoreSetPrediction {
                valid: false,
                ssid: 0,
                sq_idx: 0,
            };
        }
        if !self.valid_lfst[ssid] {
            return StoreSetPrediction {
                valid: false,
                ssid,
                sq_idx: 0,
            };
        }
        StoreSetPrediction {
            valid: true,
            ssid,
            sq_idx: self.lfst[ssid],
        }
    }

    /// Pure SSIT index helper exposed as a query callee for tests/callers.
    #[callee]
    pub fn query_ssit_idx(&self, pc: u64) -> usize {
        self.ssit_idx(pc)
    }

    #[callee]
    pub fn violation(&mut self, req: ViolationReq) {
        self.pending_violation.set(req);
    }

    #[callee]
    pub fn populate_lfst(&mut self, req: PopulateLfstReq) {
        self.pending_populate.set(req);
    }

    #[callee]
    pub fn clear_lfst(&mut self, req: ClearLfstReq) {
        self.pending_clear.set(req);
    }

    #[callee]
    pub fn squash(&mut self, req: StoreSetSquashReq) {
        self.pending_squash.set(req);
    }

    #[commit]
    pub fn commit(&mut self) {
        // 1. Violation training (Spec §3.2).
        if let Some(req) = self.pending_violation.try_consume() {
            let (ld_valid, ld_ssid) = self.ssit_lookup(req.load_pc);
            let (st_valid, st_ssid) = self.ssit_lookup(req.store_pc);

            if !ld_valid && !st_valid {
                let new_ssid = self.calc_ssid(req.load_pc);
                let ld_idx = self.ssit_idx(req.load_pc);
                let st_idx = self.ssit_idx(req.store_pc);
                self.ssit_valid[ld_idx] = true;
                self.ssit_ssid[ld_idx] = new_ssid;
                self.ssit_valid[st_idx] = true;
                self.ssit_ssid[st_idx] = new_ssid;
            } else if ld_valid && !st_valid {
                let st_idx = self.ssit_idx(req.store_pc);
                self.ssit_valid[st_idx] = true;
                self.ssit_ssid[st_idx] = ld_ssid;
            } else if !ld_valid && st_valid {
                let ld_idx = self.ssit_idx(req.load_pc);
                self.ssit_valid[ld_idx] = true;
                self.ssit_ssid[ld_idx] = st_ssid;
            } else if st_ssid > ld_ssid {
                let st_idx = self.ssit_idx(req.store_pc);
                self.ssit_ssid[st_idx] = ld_ssid;
            } else if ld_ssid > st_ssid {
                let ld_idx = self.ssit_idx(req.load_pc);
                self.ssit_ssid[ld_idx] = st_ssid;
            }

            self.clear_counter += 1;
            if self.clear_counter >= self.clear_period {
                let mut i = 0;
                while i < SSIT_N {
                    self.ssit_valid[i] = false;
                    i += 1;
                }
                self.clear_counter = 0;
            }
        }

        // 2. Dispatch-time LFST populate (Spec §3.3 revised).
        if let Some(req) = self.pending_populate.try_consume() {
            self.store_list_valid[req.sq_idx] = true;
            self.store_list_ssid[req.sq_idx] = req.ssid;
            self.lfst[req.ssid] = req.sq_idx;
            self.valid_lfst[req.ssid] = true;
        }

        // 3. Translation-time LFST clear (Spec §3.3 revised).
        if let Some(req) = self.pending_clear.try_consume() {
            self.store_list_valid[req.sq_idx] = false;
            if self.valid_lfst[req.ssid] && self.lfst[req.ssid] == req.sq_idx {
                self.valid_lfst[req.ssid] = false;
            }
        }

        // 4. Positional squash (P5, Spec §3.4).
        if let Some(req) = self.pending_squash.try_consume() {
            let mut removed_ssids_valid = [false; LFST_N];
            let mut n_removed = 0usize;
            let tl = req.tail_local % SQ_PT;

            if let Some(first_off) = req.first_off {
                let last_off = req.last_off.unwrap();
                let mut o = 0;
                while o < SQ_PT {
                    if o >= first_off {
                        if o > last_off {
                            break;
                        }
                        let local = (tl + 2 * SQ_PT - 1 - o) % SQ_PT;
                        let gidx = req.sq_base + local;
                        if self.store_list_valid[gidx] {
                            let ssid = self.store_list_ssid[gidx];
                            removed_ssids_valid[ssid] = true;
                            self.store_list_valid[gidx] = false;
                            n_removed += 1;
                        }
                    }
                    o += 1;
                }

                if n_removed > 0 {
                    let oldest_local = (tl + 2 * SQ_PT - 1 - last_off) % SQ_PT;
                    let mut off = 0;
                    while off < SQ_PT {
                        let local = (oldest_local + SQ_PT - off) % SQ_PT;
                        let gidx = req.sq_base + local;
                        if self.store_list_valid[gidx] {
                            let ssid = self.store_list_ssid[gidx];
                            if removed_ssids_valid[ssid] {
                                self.lfst[ssid] = gidx;
                                self.valid_lfst[ssid] = true;
                                removed_ssids_valid[ssid] = false;
                            }
                        }
                        off += 1;
                    }
                    let mut ssid = 0;
                    while ssid < LFST_N {
                        if removed_ssids_valid[ssid] {
                            self.valid_lfst[ssid] = false;
                        }
                        ssid += 1;
                    }
                }
            }
        }
    }
}
