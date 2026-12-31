//! LSQv2_StoreSetCL — StoreSet memory-dependence predictor
//! (`docs/spec/block/LSQv2_StoreSetCL_SubBlock_Spec.md`).
//!
//! - Shared SSIT (`SSIT_ENTRIES = 1024`), soft-partitioned via `xor_fold_hash(pc, tid)`.
//! - Shared 2-slot LFST (`LFST_ENTRIES = 64`) with owner `tid` and per-SSID `allocPtr` + LRU recency.
//! - Statically partitioned `store_list[VSQ_SZ]` (`VSQ_SZ / NT` slice per thread).
//! - CSR-gated vector-store LFST tracking via `vec_lfst_enable` (`slvpredctl.VEC_LFST_ENABLE`, reset 0).

use crate::cl::lsq_v2::config::{
    DEPENDENT_BROADCAST_WIDTH, LFST_ENTRIES, SSIT_ENTRIES, STORE_INSERT_PORTS,
    STORE_SET_CLEAR_THRESHOLD, STRICT_RESET_PERIOD,
};
use crate::cl::lsq_v2::types;
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Next, Pending, PendingBatch};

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
    #[state(default = 0)]
    pub clear_lfst_fires: u64,
    #[state(default = false)]
    pub vec_lfst_enable: bool,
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
        assert!(NT >= 1 && NT.is_power_of_two(), "StoreSetV2: NT must be power of two");
        assert!(
            VSQ_SZ % NT == 0 && VSQ_SZ >= NT,
            "StoreSetV2: VSQ_SZ must divide evenly by NT"
        );
        let mut s = Self::cl_new(clear_threshold, strict_reset_period);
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

    // ---- Combinational read (StoreSetCL §1.1, §3.1 #2) ----

    #[callee]
    pub fn check_inst(&self, req: SsCheckReq) -> SsCheckResp {
        assert!(req.tid < NT, "StoreSetV2::check_inst tid out of range");
        let idx = pure::xor_fold_hash(req.pc, req.tid, NT);
        let e = self.ssit[idx];
        if !e.valid {
            return SsCheckResp {
                ssit_hit: false,
                ssid: 0,
                strict: false,
                lfst_valid: false,
                producer_sq_idx: 0,
            };
        }
        let ssid = e.ssid as usize;
        let ap = (self.lfst_alloc_ptr[ssid] & 1) as usize;
        let youngest = 1 - ap;
        let oldest = ap;
        let s_young = self.lfst[ssid][youngest];
        if s_young.valid && (s_young.tid as usize) == req.tid {
            return SsCheckResp {
                ssit_hit: true,
                ssid: e.ssid,
                strict: e.strict,
                lfst_valid: true,
                producer_sq_idx: s_young.vsq_id,
            };
        }
        let s_old = self.lfst[ssid][oldest];
        if s_old.valid && (s_old.tid as usize) == req.tid {
            return SsCheckResp {
                ssit_hit: true,
                ssid: e.ssid,
                strict: e.strict,
                lfst_valid: true,
                producer_sq_idx: s_old.vsq_id,
            };
        }
        SsCheckResp {
            ssit_hit: true,
            ssid: e.ssid,
            strict: e.strict,
            lfst_valid: false,
            producer_sq_idx: 0,
        }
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
        // Fail loud, never drop: a lost free_store leaves a
        // stale storeList record (Parent order 8b).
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

    // ---- COMMIT: §4 same-cycle composition order ----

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
                                self.clear_lfst_fires += 1;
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
                                self.clear_lfst_fires += 1;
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
                                    self.clear_lfst_fires += 1;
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

        // 5. alloc_store: insert into storeList (hit & miss), update LFST/MRU on hit,
        //    advance clear_counter & strict_counter (§3.1 #4, §3.2 #5, §3.5).
        for bundle in self.pending_alloc.drain() {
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
                    let ss = self.ssit[ssit_idx];
                    let ssid_valid = ss.valid;
                    let ssid = ss.ssid;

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
                        let ap = (self.lfst_alloc_ptr[s_idx] & 1) as usize;
                        self.lfst[s_idx][ap] = LfstSlot {
                            valid: true,
                            tid: item.tid as u8,
                            vsq_id: item.vsq_id,
                        };
                        self.lfst_alloc_ptr[s_idx] = (1 - ap) as u8;
                        pure::recency_touch(&mut self.ssid_recency, s_idx);
                    }

                    // Advance counters and check thresholds (before violation writes per §4).
                    self.clear_counter += 1;
                    if self.clear_counter >= self.clear_threshold {
                        let mut r = 0;
                        while r < SSIT_ENTRIES {
                            if self.ssit[r].valid {
                                let r_ssid = self.ssit[r].ssid as usize;
                                let r_tid = self.ssit[r].tid;
                                let exempt = (self.lfst[r_ssid][0].valid
                                    && self.lfst[r_ssid][0].tid == r_tid)
                                    || (self.lfst[r_ssid][1].valid
                                        && self.lfst[r_ssid][1].tid == r_tid);
                                if !exempt {
                                    self.ssit[r].valid = false;
                                    self.ssit[r].strict = false;
                                }
                            }
                            r += 1;
                        }
                        self.clear_counter = 0;
                    }

                    self.strict_counter += 1;
                    if self.strict_counter >= self.strict_reset_period {
                        let mut r = 0;
                        while r < SSIT_ENTRIES {
                            self.ssit[r].strict = false;
                            r += 1;
                        }
                        self.strict_counter = 0;
                    }
                }
                j += 1;
            }
        }

        // 6. violation training (runs after threshold clear & alloc_store MRU per §4).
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
