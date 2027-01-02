//! LSQv2_StoreSetCL — banked StoreSet memory-dependence predictor with chunked sweep engine
//! (`docs/spec/block/LSQv2_StoreSetCL_SubBlock_Spec.md`).
//!
//! - Shared SSIT (`SSIT_ENTRIES = 1024`), banked into `SSIT_BANKS = 4` (`SSIT_BANK_PORTS = 4`),
//!   soft-partitioned via `xor_fold_hash(pc, tid)` with 7-pair adjacent `ssit_idx` coalescing.
//! - Shared 2-slot LFST (`LFST_ENTRIES = 64`), banked into `LFST_BANKS = 4` (`LFST_BANK_PORTS = 4`),
//!   gated on SSIT hit (operand isolation), with owner `tid` and per-SSID `allocPtr` + LRU recency.
//! - Shared `STORE_SET_WALK_CHUNK = 16` sweep engine for threshold clear (priority 0) & strict reset.
//! - Statically partitioned `store_list[VSQ_SZ]` (`VSQ_SZ / NT` slice per thread).
//! - CSR-gated vector-store LFST tracking via `vec_lfst_enable` and static `store_set_enable`.

use crate::cl::lsq_v2::config::{
    DEPENDENT_BROADCAST_WIDTH, LFST_BANKS, LFST_BANK_PORTS, LFST_ENTRIES, LOAD_INSERT_PORTS,
    SSIT_BANKS, SSIT_BANK_PORTS, SSIT_ENTRIES, STORE_INSERT_PORTS, STORE_SET_CLEAR_THRESHOLD,
    STORE_SET_ENABLE_DEFAULT, STORE_SET_WALK_CHUNK, STRICT_RESET_PERIOD,
};
use crate::cl::lsq_v2::types;
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Next, Pending, PendingBatch};

pub const SS_BUNDLE_MAX: usize = LOAD_INSERT_PORTS + STORE_INSERT_PORTS; // 8

pub const SWEEP_IDLE: u8 = 0;
pub const SWEEP_THRESHOLD: u8 = 1;
pub const SWEEP_STRICT: u8 = 2;

pub const SWEEP_PHASE_SNAPSHOT: u8 = 0;
pub const SWEEP_PHASE_CLEAR: u8 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SsitEntry {
    pub valid: bool,
    pub ssid: u8,
    pub strict: bool,
    pub tid: u8,
}

pub const SSIT_ENTRY_EMPTY: SsitEntry = SsitEntry {
    valid: false,
    ssid: 0,
    strict: false,
    tid: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct LfstSlot {
    pub valid: bool,
    pub tid: u8,
    pub vsq_id: u32,
}

pub const LFST_SLOT_EMPTY: LfstSlot = LfstSlot {
    valid: false,
    tid: 0,
    vsq_id: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct StoreListEntry {
    pub valid: bool,
    pub vsq_id: u32,
    pub pc: u64,
    pub ssid: u8,
    pub ssid_valid: bool,
    pub rob_idx: u32,
    pub addr_ready: bool,
}

pub const STORE_LIST_ENTRY_EMPTY: StoreListEntry = StoreListEntry {
    valid: false,
    vsq_id: 0,
    pc: 0,
    ssid: 0,
    ssid_valid: false,
    rob_idx: 0,
    addr_ready: false,
};

/// Shared `StoreSetWalkChunk = 16` sweep engine state (LSQ-41, StoreSetCL §2/§3.2 #5/§3.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct SweepState {
    pub pending_threshold: bool,
    pub pending_strict: bool,
    pub active_kind: u8,
    pub phase: u8,
    pub cursor: usize,
    pub exempt_tid_mask: [u8; LFST_ENTRIES],
}

pub const SWEEP_STATE_EMPTY: SweepState = SweepState {
    pending_threshold: false,
    pending_strict: false,
    active_kind: SWEEP_IDLE,
    phase: SWEEP_PHASE_SNAPSHOT,
    cursor: 0,
    exempt_tid_mask: [0; LFST_ENTRIES],
};

impl Default for SweepState {
    fn default() -> Self {
        SWEEP_STATE_EMPTY
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SsCheckReq {
    pub tid: usize,
    pub pc: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SsCheckResp {
    pub ssit_hit: bool,
    pub ssid: u8,
    pub strict: bool,
    pub lfst_valid: bool,
    pub producer_sq_idx: u32,
}

pub const SS_CHECK_RESP_MISS: SsCheckResp = SsCheckResp {
    ssit_hit: false,
    ssid: 0,
    strict: false,
    lfst_valid: false,
    producer_sq_idx: 0,
};

/// Bundled dispatch lookup with 7-pair adjacent `ssit_idx` coalescing & per-bank port grants (LSQ-25, LSQ-63).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SsCheckBundleReq {
    pub len: usize,
    pub items: [SsCheckReq; SS_BUNDLE_MAX],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SsCheckBundleResp {
    pub len: usize,
    pub resps: [SsCheckResp; SS_BUNDLE_MAX],
    /// Observability: number of lanes coalesced onto an adjacent lane's SSIT read.
    pub coalesced_count: usize,
    /// Observability: number of SSIT / LFST bank-port denials (never stalls dispatch).
    pub ssit_denied_count: usize,
    pub lfst_denied_count: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SsAllocItem {
    pub tid: usize,
    pub pc: u64,
    pub vsq_id: u32,
    pub rob_idx: u32,
    pub is_vector_uop: bool,
}

pub const SS_ALLOC_ITEM_EMPTY: SsAllocItem = SsAllocItem {
    tid: 0,
    pc: 0,
    vsq_id: 0,
    rob_idx: 0,
    is_vector_uop: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SsAllocStoreReq {
    pub tid: usize,
    pub len: usize,
    pub items: [SsAllocItem; STORE_INSERT_PORTS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SsViolationReq {
    pub tid: usize,
    pub store_vsq_id: u32,
    pub load_pc: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SsAddrReadyItem {
    pub tid: usize,
    pub vsq_id: u32,
}

pub const SS_ADDR_READY_ITEM_EMPTY: SsAddrReadyItem = SsAddrReadyItem { tid: 0, vsq_id: 0 };

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SsMarkAddrReadyReq {
    pub len: usize,
    pub marks: [SsAddrReadyItem; DEPENDENT_BROADCAST_WIDTH],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SsSquashReq {
    pub tid: usize,
    pub squashed_sq_idx: u32,
    pub include: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SsStoreKey {
    pub tid: usize,
    pub vsq_id: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MdpWakeupReq {
    pub len: usize,
    pub items: [SsAddrReadyItem; DEPENDENT_BROADCAST_WIDTH],
}

pub const MDP_WAKEUP_EMPTY: MdpWakeupReq = MdpWakeupReq {
    len: 0,
    items: [SS_ADDR_READY_ITEM_EMPTY; DEPENDENT_BROADCAST_WIDTH],
};

#[ratchet::cl_pure]
pub mod pure {
    use super::LfstSlot;
    use crate::cl::lsq_v2::config::{LFST_ENTRIES, SSIT_ENTRIES};

    fn local_ceil_log2(n: usize) -> usize {
        if n <= 1 {
            0
        } else {
            let mut v = n - 1;
            let mut bits = 0;
            while v > 0 {
                v >>= 1;
                bits += 1;
            }
            bits
        }
    }

    /// StoreSetCL §2 `xor_fold_hash(pc, tid)`: concatenate `pc >> 1` (high) with
    /// `tid` (`TidW` bits, low) and XOR-fold into `log2(SSIT_ENTRIES)`-bit chunks.
    pub fn xor_fold_hash(pc: u64, tid: usize, max_threads: usize) -> usize {
        let idx_bits = local_ceil_log2(SSIT_ENTRIES) as u32; // 10
        let tid_w = local_ceil_log2(max_threads) as u32;
        let pc_hi = pc >> 1;
        let mut combined = if tid_w == 0 {
            pc_hi
        } else {
            pc_hi.wrapping_shl(tid_w) | ((tid as u64) & 1u64.wrapping_shl(tid_w).wrapping_sub(1))
        };
        let mask = 1u64.wrapping_shl(idx_bits).wrapping_sub(1);
        let mut acc = 0u64;
        while combined != 0 {
            acc ^= combined & mask;
            combined = combined.wrapping_shr(idx_bits);
        }
        (acc as usize) & (SSIT_ENTRIES - 1)
    }

    /// Move `ssid` to highest rank (MRU = `LFST_ENTRIES - 1`), shifting higher ranks down by 1.
    pub fn recency_touch(ranks: &mut [u8; LFST_ENTRIES], ssid: usize) {
        let old = ranks[ssid];
        let max_rank = (LFST_ENTRIES - 1) as u8;
        if old == max_rank {
            return;
        }
        let mut i = 0;
        while i < LFST_ENTRIES {
            if ranks[i] > old {
                ranks[i] -= 1;
            }
            i += 1;
        }
        ranks[ssid] = max_rank;
    }

    /// Find LRU SSID (rank == 0).
    pub fn recency_lru(ranks: &[u8; LFST_ENTRIES]) -> usize {
        let mut i = 0;
        while i < LFST_ENTRIES {
            if ranks[i] == 0 {
                return i;
            }
            i += 1;
        }
        0
    }

    /// Pointer repair rule (StoreSetCL §3.4 #2): if `valid[alloc_ptr] && !valid[(alloc_ptr+1)%2]`,
    /// advance `alloc_ptr` by 1 mod 2.
    pub fn repair_alloc_ptr(slots: &[LfstSlot; 2], alloc_ptr: u8) -> u8 {
        let p = (alloc_ptr & 1) as usize;
        let other = 1 - p;
        if slots[p].valid && !slots[other].valid {
            other as u8
        } else {
            p as u8
        }
    }
}

/// LSQv2 StoreSetCL component.
#[cl_component]
pub struct StoreSetV2CL<const VSQ_SZ: usize = 32, const NT: usize = 1> {
    #[state(default = [SSIT_ENTRY_EMPTY; SSIT_ENTRIES])]
    pub ssit: [SsitEntry; SSIT_ENTRIES],
    #[state(default = [[LFST_SLOT_EMPTY; 2]; LFST_ENTRIES])]
    pub lfst: [[LfstSlot; 2]; LFST_ENTRIES],
    #[state(default = [0; LFST_ENTRIES])]
    pub lfst_alloc_ptr: [u8; LFST_ENTRIES],
    #[state(default = [STORE_LIST_ENTRY_EMPTY; VSQ_SZ])]
    pub store_list: [StoreListEntry; VSQ_SZ],
    #[state(default = [0; LFST_ENTRIES])]
    pub ssid_recency: [u8; LFST_ENTRIES],
    #[state(default = 0)]
    pub clear_counter: u32,
    #[state(default = 0)]
    pub strict_counter: u32,
    #[state(default = SWEEP_STATE_EMPTY)]
    pub state_sweep: SweepState,
    #[state(default = 0)]
    pub clear_lfst_fires: u64,
    #[state(default = false)]
    pub vec_lfst_enable: bool,
    #[state(default = true)]
    pub store_set_enable: bool,
    #[state(default = true)]
    boot: bool,

    #[state(default = MDP_WAKEUP_EMPTY)]
    staged_wakeup: MdpWakeupReq,
    #[next]
    staged_wakeup_next: Next<MdpWakeupReq>,

    // Layer-1 buffered inputs.
    #[pending]
    pending_alloc: PendingBatch<SsAllocStoreReq, 4>,
    #[pending]
    pending_violation: Pending<SsViolationReq>,
    #[pending]
    pending_addr_ready: Pending<SsMarkAddrReadyReq>,
    #[pending]
    pending_squash: PendingBatch<SsSquashReq, 4>,
    #[pending]
    pending_free_store: PendingBatch<SsStoreKey, 16>,
    #[pending]
    pending_replay_free: PendingBatch<SsStoreKey, 8>,
    #[pending]
    pending_vec_lfst_en: Pending<bool>,

    #[caller]
    pub out_mdp_wakeup: Caller<MdpWakeupReq, ()>,

    pub clear_threshold: u32,
    pub strict_reset_period: u32,
}

impl<const VSQ_SZ: usize, const NT: usize> StoreSetV2CL<VSQ_SZ, NT> {
    pub fn construct(
        vec_lfst_enable: bool,
        clear_threshold: u32,
        strict_reset_period: u32,
    ) -> Self {
        Self::construct_with_enable(
            STORE_SET_ENABLE_DEFAULT,
            vec_lfst_enable,
            clear_threshold,
            strict_reset_period,
        )
    }

    pub fn construct_with_enable(
        store_set_enable: bool,
        vec_lfst_enable: bool,
        clear_threshold: u32,
        strict_reset_period: u32,
    ) -> Self {
        assert!(NT >= 1 && NT.is_power_of_two(), "StoreSetV2: NT must be power of two");
        assert!(
            VSQ_SZ % NT == 0 && VSQ_SZ >= NT,
            "StoreSetV2: VSQ_SZ must divide evenly by NT"
        );
        let mut s = Self::cl_new(clear_threshold, strict_reset_period);
        s.store_set_enable = store_set_enable;
        s.vec_lfst_enable = vec_lfst_enable;
        let mut i = 0;
        while i < LFST_ENTRIES {
            s.ssid_recency[i] = i as u8;
            i += 1;
        }
        s.boot = false;
        s
    }

    pub fn construct_default() -> Self {
        Self::construct(false, STORE_SET_CLEAR_THRESHOLD, STRICT_RESET_PERIOD)
    }
}

#[cl_impl]
impl<const VSQ_SZ: usize, const NT: usize> StoreSetV2CL<VSQ_SZ, NT> {
    fn pt(&self) -> usize {
        VSQ_SZ / NT
    }

    fn vsq_id_w(&self) -> u32 {
        (types::pure::ceil_log2(VSQ_SZ / NT) + 2) as u32
    }

    fn lookup_lfst_for_tid(&self, ssid: usize, tid: usize) -> (bool, u32) {
        let ap = (self.lfst_alloc_ptr[ssid] & 1) as usize;
        let youngest = 1 - ap;
        let oldest = ap;
        let s_young = self.lfst[ssid][youngest];
        if s_young.valid && (s_young.tid as usize) == tid {
            return (true, s_young.vsq_id);
        }
        let s_old = self.lfst[ssid][oldest];
        if s_old.valid && (s_old.tid as usize) == tid {
            return (true, s_old.vsq_id);
        }
        (false, 0)
    }

    // ---- Combinational reads (StoreSetCL §1.1, §3.1 #1-#2) ----

    #[callee]
    pub fn check_inst(&self, req: SsCheckReq) -> SsCheckResp {
        assert!(req.tid < NT, "StoreSetV2::check_inst tid out of range");
        if !self.store_set_enable {
            return SS_CHECK_RESP_MISS;
        }
        let idx = pure::xor_fold_hash(req.pc, req.tid, NT);
        let e = self.ssit[idx];
        if !e.valid {
            return SS_CHECK_RESP_MISS;
        }
        let (lfst_valid, producer_sq_idx) = self.lookup_lfst_for_tid(e.ssid as usize, req.tid);
        SsCheckResp {
            ssit_hit: true,
            ssid: e.ssid,
            strict: e.strict,
            lfst_valid,
            producer_sq_idx,
        }
    }

    /// Banked dispatch bundle lookup with 7-pair adjacent `ssit_idx` coalescing,
    /// `SSIT_BANKS=4 / SSIT_BANK_PORTS=4` and `LFST_BANKS=4 / LFST_BANK_PORTS=4` (LSQ-25, LSQ-63).
    #[callee]
    pub fn check_inst_bundle(&self, req: SsCheckBundleReq) -> SsCheckBundleResp {
        assert!(req.len <= SS_BUNDLE_MAX, "StoreSetV2::check_inst_bundle len overflow");
        let mut out = SsCheckBundleResp {
            len: req.len,
            resps: [SS_CHECK_RESP_MISS; SS_BUNDLE_MAX],
            coalesced_count: 0,
            ssit_denied_count: 0,
            lfst_denied_count: 0,
        };
        if !self.store_set_enable || req.len == 0 {
            return out;
        }

        let mut ssit_used = [0usize; SSIT_BANKS];
        let mut lfst_used = [0usize; LFST_BANKS];
        let mut idxs = [0usize; SS_BUNDLE_MAX];
        let mut i = 0;
        while i < req.len {
            assert!(req.items[i].tid < NT, "StoreSetV2::check_inst_bundle tid out of range");
            idxs[i] = pure::xor_fold_hash(req.items[i].pc, req.items[i].tid, NT);
            i += 1;
        }

        let mut k = 0;
        while k < req.len {
            // 7-pair adjacent 10-bit ssit_idx coalescing (LSQ-63, StoreSetCL §3.1 #1).
            if k > 0 && idxs[k] == idxs[k - 1] && req.items[k].tid == req.items[k - 1].tid {
                out.resps[k] = out.resps[k - 1];
                out.coalesced_count = out.coalesced_count.wrapping_add(1);
                k += 1;
                continue;
            }
            let idx = idxs[k];
            let sbank = idx & (SSIT_BANKS - 1);
            if ssit_used[sbank] >= SSIT_BANK_PORTS {
                // SSIT bank-port denial -> miss form, no LFST grant, no stall.
                out.resps[k] = SS_CHECK_RESP_MISS;
                out.ssit_denied_count = out.ssit_denied_count.wrapping_add(1);
                k += 1;
                continue;
            }
            ssit_used[sbank] = ssit_used[sbank].wrapping_add(1);
            let e = self.ssit[idx];
            if !e.valid {
                // SSIT miss -> gated off from LFST (operand isolation).
                out.resps[k] = SS_CHECK_RESP_MISS;
                k += 1;
                continue;
            }
            let ssid = e.ssid as usize;
            let lbank = ssid & (LFST_BANKS - 1);
            if lfst_used[lbank] >= LFST_BANK_PORTS {
                // LFST bank-port denial -> no producer, SSIT strict bit still stands!
                out.resps[k] = SsCheckResp {
                    ssit_hit: true,
                    ssid: e.ssid,
                    strict: e.strict,
                    lfst_valid: false,
                    producer_sq_idx: 0,
                };
                out.lfst_denied_count = out.lfst_denied_count.wrapping_add(1);
                k += 1;
                continue;
            }
            lfst_used[lbank] = lfst_used[lbank].wrapping_add(1);
            let (lfst_valid, producer_sq_idx) = self.lookup_lfst_for_tid(ssid, req.items[k].tid);
            out.resps[k] = SsCheckResp {
                ssit_hit: true,
                ssid: e.ssid,
                strict: e.strict,
                lfst_valid,
                producer_sq_idx,
            };
            k += 1;
        }
        out
    }

    // ---- CalleeIfcCL inputs (StoreSetCL §1.1) ----

    #[callee]
    pub fn alloc_store(&mut self, req: SsAllocStoreReq) {
        assert!(req.tid < NT, "StoreSetV2::alloc_store tid out of range");
        assert!(req.len <= STORE_INSERT_PORTS, "StoreSetV2::alloc_store len overflow");
        self.pending_alloc.push(req);
    }

    #[callee]
    pub fn violation(&mut self, req: SsViolationReq) {
        assert!(req.tid < NT, "StoreSetV2::violation tid out of range");
        self.pending_violation.set(req);
    }

    #[callee]
    pub fn mark_store_addr_ready(&mut self, req: SsMarkAddrReadyReq) {
        assert!(
            req.len <= DEPENDENT_BROADCAST_WIDTH,
            "StoreSetV2::mark_store_addr_ready len overflow"
        );
        self.pending_addr_ready.set(req);
    }

    #[callee]
    pub fn squash(&mut self, req: SsSquashReq) {
        assert!(req.tid < NT, "StoreSetV2::squash tid out of range");
        self.pending_squash.push(req);
    }

    #[callee]
    pub fn free_store(&mut self, req: SsStoreKey) {
        assert!(req.tid < NT, "StoreSetV2::free_store tid out of range");
        assert!(
            !self.pending_free_store.is_full(),
            "StoreSetV2::free_store listener batch overflow: free edge would be lost"
        );
        self.pending_free_store.push(req);
    }

    #[callee]
    pub fn replay_free(&mut self, req: SsStoreKey) {
        assert!(req.tid < NT, "StoreSetV2::replay_free tid out of range");
        self.pending_replay_free.push(req);
    }

    /// Update `VEC_LFST_ENABLE` static config wire (`slvpredctl.VEC_LFST_ENABLE`, bit 9 of 0x5C2).
    #[callee]
    pub fn set_vec_lfst_enable(&mut self, en: bool) {
        self.pending_vec_lfst_en.set(en);
    }

    // ---- ONCE: emit staged mdp_wakeup ----

    #[once]
    pub fn up_emit(&mut self) {
        if self.staged_wakeup.len > 0 {
            if self.out_mdp_wakeup.try_call(self.staged_wakeup).is_some() {
                self.staged_wakeup_next.set(MDP_WAKEUP_EMPTY);
            }
        }
    }

    // ---- COMMIT: §4 same-cycle composition order + chunked sweep engine ----

    #[commit]
    pub fn commit_state(&mut self) {
        let pt = self.pt();
        let w = self.vsq_id_w();

        if self.boot {
            let mut i = 0;
            while i < LFST_ENTRIES {
                self.ssid_recency[i] = i as u8;
                i += 1;
            }
            self.boot = false;
        }

        if let Some(en) = self.pending_vec_lfst_en.try_consume() {
            self.vec_lfst_enable = en;
        }

        // 0. Pre-pass snapshot lookup for `violation` (StoreSetCL §3.2 #0, §4:
        //    violation resolves store_pc from pre-pass FF storeList even if squashed same pass).
        let viol_opt = self.pending_violation.try_consume();
        let mut viol_store_pc_valid = false;
        let mut viol_store_pc = 0u64;
        if self.store_set_enable {
            if let Some(v) = viol_opt {
                let base = v.tid * pt;
                let mut i = 0;
                while i < pt {
                    let e = self.store_list[base + i];
                    if e.valid && e.vsq_id == v.store_vsq_id {
                        viol_store_pc_valid = true;
                        viol_store_pc = e.pc;
                        break;
                    }
                    i += 1;
                }
            }
        }

        // 1. Squash clears + unconditional clear_lfst + pointer repair (§3.4 #1-#2).
        for sq in self.pending_squash.drain() {
            let base = sq.tid * pt;
            let mut i = 0;
            while i < pt {
                let e = self.store_list[base + i];
                if e.valid && types::pure::is_not_before(e.vsq_id, sq.squashed_sq_idx, w) {
                    self.store_list[base + i].valid = false;
                    if e.ssid_valid {
                        let ssid = e.ssid as usize;
                        let mut k = 0;
                        while k < 2 {
                            let sl = self.lfst[ssid][k];
                            if sl.valid && (sl.tid as usize) == sq.tid && sl.vsq_id == e.vsq_id {
                                self.lfst[ssid][k].valid = false;
                                self.clear_lfst_fires = self.clear_lfst_fires.wrapping_add(1);
                            }
                            k += 1;
                        }
                        self.lfst_alloc_ptr[ssid] =
                            pure::repair_alloc_ptr(&self.lfst[ssid], self.lfst_alloc_ptr[ssid]);
                    }
                }
                i += 1;
            }
        }

        // 2. free_store removal + clear_lfst + pointer repair (§3.4 #5).
        for fs in self.pending_free_store.drain() {
            let base = fs.tid * pt;
            let mut i = 0;
            while i < pt {
                let e = self.store_list[base + i];
                if e.valid && e.vsq_id == fs.vsq_id {
                    self.store_list[base + i].valid = false;
                    if e.ssid_valid {
                        let ssid = e.ssid as usize;
                        let mut k = 0;
                        while k < 2 {
                            let sl = self.lfst[ssid][k];
                            if sl.valid && (sl.tid as usize) == fs.tid && sl.vsq_id == fs.vsq_id {
                                self.lfst[ssid][k].valid = false;
                                self.clear_lfst_fires = self.clear_lfst_fires.wrapping_add(1);
                            }
                            k += 1;
                        }
                        self.lfst_alloc_ptr[ssid] =
                            pure::repair_alloc_ptr(&self.lfst[ssid], self.lfst_alloc_ptr[ssid]);
                    }
                    break;
                }
                i += 1;
            }
        }

        // 3. mark_store_addr_ready: set addr_ready, stage mdp_wakeup, translation clear_lfst (§3.3).
        if let Some(mr) = self.pending_addr_ready.try_consume() {
            let mut wk = MDP_WAKEUP_EMPTY;
            let mut m = 0;
            while m < mr.len {
                let item = mr.marks[m];
                assert!(item.tid < NT, "StoreSetV2::mark_store_addr_ready tid out of range");
                if wk.len < DEPENDENT_BROADCAST_WIDTH {
                    wk.items[wk.len] = item;
                    wk.len += 1;
                }
                let base = item.tid * pt;
                let mut i = 0;
                while i < pt {
                    let e = self.store_list[base + i];
                    if e.valid && e.vsq_id == item.vsq_id {
                        self.store_list[base + i].addr_ready = true;
                        if e.ssid_valid {
                            let ssid = e.ssid as usize;
                            let mut k = 0;
                            while k < 2 {
                                let sl = self.lfst[ssid][k];
                                if sl.valid
                                    && (sl.tid as usize) == item.tid
                                    && sl.vsq_id == item.vsq_id
                                {
                                    self.lfst[ssid][k].valid = false;
                                    self.clear_lfst_fires = self.clear_lfst_fires.wrapping_add(1);
                                }
                                k += 1;
                            }
                            self.lfst_alloc_ptr[ssid] =
                                pure::repair_alloc_ptr(&self.lfst[ssid], self.lfst_alloc_ptr[ssid]);
                        }
                        break;
                    }
                    i += 1;
                }
                m += 1;
            }
            if wk.len > 0 {
                self.staged_wakeup = wk;
            }
        }

        // 4. replay_free: clear addr_ready + identity-guarded LFST resurrect (§3.3 step 4, §4).
        for rf in self.pending_replay_free.drain() {
            let base = rf.tid * pt;
            let mut i = 0;
            while i < pt {
                let e = self.store_list[base + i];
                if e.valid && e.vsq_id == rf.vsq_id {
                    self.store_list[base + i].addr_ready = false;
                    if e.ssid_valid {
                        let ssid = e.ssid as usize;
                        let already = (self.lfst[ssid][0].valid
                            && (self.lfst[ssid][0].tid as usize) == rf.tid
                            && self.lfst[ssid][0].vsq_id == rf.vsq_id)
                            || (self.lfst[ssid][1].valid
                                && (self.lfst[ssid][1].tid as usize) == rf.tid
                                && self.lfst[ssid][1].vsq_id == rf.vsq_id);
                        if !already {
                            let ap = (self.lfst_alloc_ptr[ssid] & 1) as usize;
                            if !self.lfst[ssid][0].valid && !self.lfst[ssid][1].valid {
                                self.lfst[ssid][ap] = LfstSlot {
                                    valid: true,
                                    tid: rf.tid as u8,
                                    vsq_id: rf.vsq_id,
                                };
                            } else if !self.lfst[ssid][0].valid {
                                self.lfst[ssid][0] = LfstSlot {
                                    valid: true,
                                    tid: rf.tid as u8,
                                    vsq_id: rf.vsq_id,
                                };
                            } else if !self.lfst[ssid][1].valid {
                                self.lfst[ssid][1] = LfstSlot {
                                    valid: true,
                                    tid: rf.tid as u8,
                                    vsq_id: rf.vsq_id,
                                };
                            }
                        }
                    }
                    break;
                }
                i += 1;
            }
        }

        // 4b. Advance shared chunked sweep engine (STORE_SET_WALK_CHUNK = 16 rows/cycle, LSQ-41).
        // Runs BEFORE same-cycle violation write so same-cycle training survives arrival clear (§4).
        if self.state_sweep.active_kind == SWEEP_THRESHOLD {
            if self.state_sweep.phase == SWEEP_PHASE_SNAPSHOT {
                let start = self.state_sweep.cursor;
                let end = if start + STORE_SET_WALK_CHUNK < LFST_ENTRIES {
                    start + STORE_SET_WALK_CHUNK
                } else {
                    LFST_ENTRIES
                };
                let mut r = start;
                while r < end {
                    let mut m = 0u8;
                    if self.lfst[r][0].valid {
                        m |= 1u8.wrapping_shl(self.lfst[r][0].tid as u32);
                    }
                    if self.lfst[r][1].valid {
                        m |= 1u8.wrapping_shl(self.lfst[r][1].tid as u32);
                    }
                    self.state_sweep.exempt_tid_mask[r] = m;
                    r += 1;
                }
                if end >= LFST_ENTRIES {
                    self.state_sweep.phase = SWEEP_PHASE_CLEAR;
                    self.state_sweep.cursor = 0;
                } else {
                    self.state_sweep.cursor = end;
                }
            } else {
                let start = self.state_sweep.cursor;
                let end = if start + STORE_SET_WALK_CHUNK < SSIT_ENTRIES {
                    start + STORE_SET_WALK_CHUNK
                } else {
                    SSIT_ENTRIES
                };
                let mut r = start;
                while r < end {
                    if self.ssit[r].valid {
                        let r_ssid = self.ssit[r].ssid as usize;
                        let r_tid_bit = 1u8.wrapping_shl(self.ssit[r].tid as u32);
                        let exempt = (self.state_sweep.exempt_tid_mask[r_ssid] & r_tid_bit) != 0;
                        if !exempt {
                            self.ssit[r].valid = false;
                            self.ssit[r].strict = false;
                        }
                    }
                    r += 1;
                }
                if end >= SSIT_ENTRIES {
                    self.state_sweep.active_kind = SWEEP_IDLE;
                    self.state_sweep.cursor = 0;
                } else {
                    self.state_sweep.cursor = end;
                }
            }
        } else if self.state_sweep.active_kind == SWEEP_STRICT {
            let start = self.state_sweep.cursor;
            let end = if start + STORE_SET_WALK_CHUNK < SSIT_ENTRIES {
                start + STORE_SET_WALK_CHUNK
            } else {
                SSIT_ENTRIES
            };
            let mut r = start;
            while r < end {
                self.ssit[r].strict = false;
                r += 1;
            }
            if end >= SSIT_ENTRIES {
                self.state_sweep.active_kind = SWEEP_IDLE;
                self.state_sweep.cursor = 0;
            } else {
                self.state_sweep.cursor = end;
            }
        }

        // Start next pending sweep if engine is idle (priority 0: threshold > strict, non-preemptive).
        if self.state_sweep.active_kind == SWEEP_IDLE {
            if self.state_sweep.pending_threshold {
                self.state_sweep.pending_threshold = false;
                self.state_sweep.active_kind = SWEEP_THRESHOLD;
                self.state_sweep.phase = SWEEP_PHASE_SNAPSHOT;
                self.state_sweep.cursor = 0;
                let mut z = 0;
                while z < LFST_ENTRIES {
                    self.state_sweep.exempt_tid_mask[z] = 0;
                    z += 1;
                }
            } else if self.state_sweep.pending_strict {
                self.state_sweep.pending_strict = false;
                self.state_sweep.active_kind = SWEEP_STRICT;
                self.state_sweep.phase = SWEEP_PHASE_CLEAR;
                self.state_sweep.cursor = 0;
            }
        }

        // 5. alloc_store: insert into storeList (hit & miss), banked SSIT/LFST ports,
        //    pre-bundle threshold snapshot & counter advance (§3.1 #4, §3.2 #5, §3.5, DEV2-S10).
        let mut alloc_ssit_used = [0usize; SSIT_BANKS];
        let mut alloc_lfst_used = [0usize; LFST_BANKS];
        for bundle in self.pending_alloc.drain() {
            if !self.store_set_enable {
                continue;
            }
            let base = bundle.tid * pt;
            let mut j = 0;
            while j < bundle.len {
                let item = bundle.items[j];
                assert!(
                    item.tid == bundle.tid,
                    "StoreSetV2::alloc_store element.tid != req.tid"
                );
                if !item.is_vector_uop || self.vec_lfst_enable {
                    let ssit_idx = pure::xor_fold_hash(item.pc, item.tid, NT);
                    let sbank = ssit_idx & (SSIT_BANKS - 1);
                    let (ssid_valid, ssid) = if alloc_ssit_used[sbank] < SSIT_BANK_PORTS {
                        alloc_ssit_used[sbank] = alloc_ssit_used[sbank].wrapping_add(1);
                        let ss = self.ssit[ssit_idx];
                        (ss.valid, ss.ssid)
                    } else {
                        (false, 0)
                    };

                    // Assert uniqueness in slice and find free slot.
                    let mut free_slot = pt;
                    let mut k = 0;
                    while k < pt {
                        let existing = self.store_list[base + k];
                        if existing.valid {
                            assert!(
                                existing.vsq_id != item.vsq_id,
                                "StoreSetV2 invariant 2: duplicate vsq_id in storeList"
                            );
                        } else if free_slot == pt {
                            free_slot = k;
                        }
                        k += 1;
                    }
                    assert!(free_slot < pt, "StoreSetV2: storeList slice overflow");
                    self.store_list[base + free_slot] = StoreListEntry {
                        valid: true,
                        vsq_id: item.vsq_id,
                        pc: item.pc,
                        ssid,
                        ssid_valid,
                        rob_idx: item.rob_idx,
                        addr_ready: false,
                    };

                    if ssid_valid {
                        let s_idx = ssid as usize;
                        let lbank = s_idx & (LFST_BANKS - 1);
                        if alloc_lfst_used[lbank] < LFST_BANK_PORTS {
                            alloc_lfst_used[lbank] = alloc_lfst_used[lbank].wrapping_add(1);
                            let ap = (self.lfst_alloc_ptr[s_idx] & 1) as usize;
                            self.lfst[s_idx][ap] = LfstSlot {
                                valid: true,
                                tid: item.tid as u8,
                                vsq_id: item.vsq_id,
                            };
                            self.lfst_alloc_ptr[s_idx] = (1 - ap) as u8;
                            pure::recency_touch(&mut self.ssid_recency, s_idx);
                        }
                    }

                    // Advance counters and pend chunked sweeps on threshold (LSQ-41).
                    self.clear_counter = self.clear_counter.wrapping_add(1);
                    if self.clear_counter >= self.clear_threshold {
                        self.state_sweep.pending_threshold = true;
                        self.clear_counter = 0;
                    }

                    self.strict_counter = self.strict_counter.wrapping_add(1);
                    if self.strict_counter >= self.strict_reset_period {
                        self.state_sweep.pending_strict = true;
                        self.strict_counter = 0;
                    }
                }
                j += 1;
            }
        }

        // 6. violation training (runs after sweep arrival clear & alloc_store MRU per §4;
        //    same-index load-strict priority mux per DEV2-S10 Grill 9).
        if self.store_set_enable {
            if let Some(v) = viol_opt {
                if viol_store_pc_valid {
                    let store_idx = pure::xor_fold_hash(viol_store_pc, v.tid, NT);
                    let load_idx = pure::xor_fold_hash(v.load_pc, v.tid, NT);
                    let old_store = self.ssit[store_idx];
                    let old_load = self.ssit[load_idx];

                    let assigned_ssid = if old_store.valid {
                        old_store.ssid
                    } else if old_load.valid {
                        old_load.ssid
                    } else {
                        pure::recency_lru(&self.ssid_recency) as u8
                    };

                    let new_load_strict =
                        old_load.valid && old_store.valid && old_load.ssid == old_store.ssid;

                    self.ssit[store_idx] = SsitEntry {
                        valid: true,
                        ssid: assigned_ssid,
                        strict: old_store.strict,
                        tid: v.tid as u8,
                    };
                    // Load write second -> if store_idx == load_idx, load-strict wins (DEV2-S10 Grill 9).
                    self.ssit[load_idx] = SsitEntry {
                        valid: true,
                        ssid: assigned_ssid,
                        strict: new_load_strict,
                        tid: v.tid as u8,
                    };
                    pure::recency_touch(&mut self.ssid_recency, assigned_ssid as usize);
                }
            }
        }
    }
}
