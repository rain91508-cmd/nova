//! LSQv2_LoadQueueRAR (RAR) — banked release marking + RAR violation check + flushAfter
//! (`docs/spec/block/LSQv2_LoadQueueRAR_SubBlock_Spec.md`).
//!
//! Partitioned into `RAR_BANKS = 4` banks (depth `RAR_SZ / 4` per bank, `RAR_BANK_PORTS = 2`
//! query ports per bank + 1 dedicated release port per bank). Each bank owns a `FreeListState`
//! and allocates in its own bank (`bank = hash & (RAR_BANKS - 1)`). Zero VLQ cross-reads
//! (`deq_not_block` + `squash_cancel` suffice, LSQ-68).

use crate::cl::lsq_v2::config::{LOAD_PORTS, RAR_BANKS, RAR_BANK_PORTS, RAR_W_DELAY};
use crate::cl::lsq_v2::lq_support::{
    self, CamState, CamWriteReq, EntryMask, FreeListState, CAM_WRITE_REQ_EMPTY, ENTRY_MASK_EMPTY,
};
use crate::cl::lsq_v2::types;
use ratchet::{cl_component, cl_impl, ClTrace, Pending};

pub const RAR_ALLOC_NONE: u32 = u32::MAX;
pub const RAR_BANK_MAX_CAP: usize = 32;

const RAR_BANK_FL_BOOT: FreeListState<RAR_BANK_MAX_CAP> = FreeListState {
    list: [0; RAR_BANK_MAX_CAP],
    head: 0,
    tail: 0,
    count: 0,
    reg_count: 0,
    free_mask: ENTRY_MASK_EMPTY,
    allocated: ENTRY_MASK_EMPTY,
    boot: true,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RarEntry {
    pub allocated: bool,
    /// True while registering pass still holds bare `alloc_id` (LSQ-59, RAR §2/§3.3 #5).
    pub awaiting_disposition: bool,
    /// True once slot has been queued into its bank FreeList pending-free mask.
    pub free_queued: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub lq_idx: u32,
    pub released: bool,
    pub is_nc_or_device: bool,
}

pub const RAR_ENTRY_EMPTY: RarEntry = RarEntry {
    allocated: false,
    awaiting_disposition: false,
    free_queued: false,
    tid: 0,
    rob_idx: 0,
    lq_idx: 0,
    released: false,
    is_nc_or_device: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RarQueryItem {
    pub valid: bool,
    pub tid: usize,
    pub slot: usize,
    pub lq_idx: u32,
    pub rob_idx: u32,
    pub uop_idx: u8,
    /// Live multi-uop flag for inclusive vs. exclusive restart boundary (LSQ-112, LSQ-118).
    pub is_multi_uop: bool,
    pub paddr: u64,
    pub is_nc_or_device: bool,
    pub data_valid: bool,
    pub requery: bool,
    pub alloc_id: u32,
}

pub const RAR_QUERY_ITEM_EMPTY: RarQueryItem = RarQueryItem {
    valid: false,
    tid: 0,
    slot: 0,
    lq_idx: 0,
    rob_idx: 0,
    uop_idx: 0,
    is_multi_uop: false,
    paddr: 0,
    is_nc_or_device: false,
    data_valid: false,
    requery: false,
    alloc_id: RAR_ALLOC_NONE,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RarAllocAndQueryReq<const NT: usize = 1> {
    pub len: usize,
    pub reqs: [RarQueryItem; LOAD_PORTS],
    pub ld_wb_ptr: [u32; NT],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RarResp {
    pub valid: bool,
    pub alloc_id: u32,
    pub nacked: bool,
    pub violation: bool,
    /// True when bank query ports (`RAR_BANK_PORTS = 2`) were saturated (LSQ-24, RAR §0/§3.4).
    pub denied: bool,
    /// Producer-computed culprit & inclusive vector restart boundary (LSQ-98, ADR-0014).
    pub culprit_rob_idx: u32,
    pub boundary_rob_idx: u32,
}

pub const RAR_RESP_EMPTY: RarResp = RarResp {
    valid: false,
    alloc_id: RAR_ALLOC_NONE,
    nacked: false,
    violation: false,
    denied: false,
    culprit_rob_idx: 0,
    boundary_rob_idx: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RarRevokeItem {
    pub tid: usize,
    pub entry_id: usize,
}

pub const RAR_REVOKE_ITEM_EMPTY: RarRevokeItem = RarRevokeItem {
    tid: 0,
    entry_id: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RarRevokeReq {
    pub len: usize,
    pub items: [RarRevokeItem; LOAD_PORTS],
}

/// Fused W3 `disposition_return` item (LSQ-59, RAR §1.1): `is_revoke = true` clears
/// `allocated` and `awaiting_disposition`; `is_revoke = false` clears `awaiting_disposition` only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RarDispositionItem {
    pub tid: usize,
    pub entry_id: usize,
    pub is_revoke: bool,
}

pub const RAR_DISPOSITION_ITEM_EMPTY: RarDispositionItem = RarDispositionItem {
    tid: 0,
    entry_id: 0,
    is_revoke: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RarDispositionReq {
    pub len: usize,
    pub items: [RarDispositionItem; LOAD_PORTS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RarSquashReq {
    pub tid: usize,
    pub boundary_rob_idx: u32,
    pub include_inst: bool,
}

/// Retained for Parent compatibility until DEV3-S10 retires the caller (LSQ-68: zero VLQ reads).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RarStaleTarget {
    pub allocated: bool,
    pub tid: usize,
    pub lq_idx: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RarFrontierTick<const NT: usize = 1> {
    pub ld_wb_ptr: [u32; NT],
    /// Ignored under LSQ-68 (hole equivalence: `deq_not_block` + `squash_cancel` suffice).
    pub stale_mask: EntryMask,
}

#[cl_component]
pub struct LoadQueueRarCL<const RAR_SZ: usize = 24, const NT: usize = 1> {
    #[state(default = [RAR_ENTRY_EMPTY; RAR_SZ])]
    pub entries: [RarEntry; RAR_SZ],
    #[state(default = [RAR_BANK_FL_BOOT; RAR_BANKS])]
    pub bank_free_lists: [FreeListState<RAR_BANK_MAX_CAP>; RAR_BANKS],
    #[state(default = CamState {
        read_keys: [0; RAR_SZ],
        cam_keys: [0; RAR_SZ],
        delay_buf: [CAM_WRITE_REQ_EMPTY; LOAD_PORTS],
        delay_len: 0,
    })]
    pub cam: CamState<RAR_SZ, LOAD_PORTS>,
    #[state(default = false)]
    pub last_release_valid: bool,
    #[state(default = 0)]
    pub last_release_pa: u64,
    #[state(default = [RAR_RESP_EMPTY; LOAD_PORTS])]
    pub resp_buf: [RarResp; LOAD_PORTS],
    #[state(default = [0; NT])]
    pub last_ld_wb_ptr: [u32; NT],
    #[state(default = [0; NT])]
    pub state_rob_head: [u32; NT],
    /// Per-lane waiting age for longest-waiting bank query port arbitration (RAR §0/§3.4).
    #[state(default = [0; LOAD_PORTS])]
    pub waiting_age: [u8; LOAD_PORTS],
    /// Enables strict `awaiting_disposition` hold before physical FreeList return (LSQ-59).
    #[state(default = false)]
    pub disposition_wait_enable: bool,

    #[pending]
    pending_aq: Pending<RarAllocAndQueryReq<NT>>,
    #[pending]
    pending_release: Pending<u64>,
    #[pending]
    pending_disp: Pending<RarDispositionReq>,
    #[pending]
    pending_squash: Pending<RarSquashReq>,
    #[pending]
    pending_frontier: Pending<RarFrontierTick<NT>>,
    #[pending]
    pending_rob_head: Pending<[u32; NT]>,

    /// Extended `LQIdW` width (`IdxW(VLQSize / NT) + 2`).
    pub lq_id_w: u32,
    /// Extended `ROBIdxW + 2` width for squash-mark comparison.
    pub rob_id_w: u32,
    pub ldld_vio_check_enable: bool,
}

impl<const RAR_SZ: usize, const NT: usize> LoadQueueRarCL<RAR_SZ, NT> {
    pub fn construct(lq_id_w: u32, rob_id_w: u32, ldld_vio_check_enable: bool) -> Self {
        assert!(
            RAR_SZ % RAR_BANKS == 0 && RAR_SZ / RAR_BANKS <= RAR_BANK_MAX_CAP,
            "RAR: RAR_SZ must divide evenly by RAR_BANKS and fit bank cap"
        );
        let mut s = Self::cl_new(lq_id_w, rob_id_w, ldld_vio_check_enable);
        let bd = RAR_SZ / RAR_BANKS;
        let mut b = 0;
        while b < RAR_BANKS {
            lq_support::pure::fl_ensure_init_depth(&mut s.bank_free_lists[b], bd);
            b += 1;
        }
        s
    }

    pub fn construct_with_disposition(
        lq_id_w: u32,
        rob_id_w: u32,
        ldld_vio_check_enable: bool,
    ) -> Self {
        let mut s = Self::construct(lq_id_w, rob_id_w, ldld_vio_check_enable);
        s.disposition_wait_enable = true;
        s
    }
}

#[cl_impl]
impl<const RAR_SZ: usize, const NT: usize> LoadQueueRarCL<RAR_SZ, NT> {
    fn bank_depth(&self) -> usize {
        RAR_SZ / RAR_BANKS
    }

    #[callee]
    pub fn alloc_and_query(&mut self, req: RarAllocAndQueryReq<NT>) {
        assert!(req.len <= LOAD_PORTS, "RAR::alloc_and_query len exceeds LOAD_PORTS");
        self.pending_aq.set(req);
    }

    #[callee]
    pub fn release(&mut self, pa: u64) {
        self.pending_release.set(pa);
    }

    /// Fused W3 `disposition_return` (LSQ-59, RAR §1.1).
    #[callee]
    pub fn disposition_return(&mut self, req: RarDispositionReq) {
        assert!(req.len <= LOAD_PORTS, "RAR::disposition_return len exceeds LOAD_PORTS");
        self.pending_disp.set(req);
    }

    /// Compatibility wrapper for `revoke` (maps to `disposition_return` with `is_revoke = true`).
    #[callee]
    pub fn revoke(&mut self, req: RarRevokeReq) {
        assert!(req.len <= LOAD_PORTS, "RAR::revoke len exceeds LOAD_PORTS");
        let mut items = [RAR_DISPOSITION_ITEM_EMPTY; LOAD_PORTS];
        let mut i = 0;
        while i < req.len {
            items[i] = RarDispositionItem {
                tid: req.items[i].tid,
                entry_id: req.items[i].entry_id,
                is_revoke: true,
            };
            i += 1;
        }
        self.pending_disp.set(RarDispositionReq { len: req.len, items });
    }

    #[callee]
    pub fn squash_cancel(&mut self, req: RarSquashReq) {
        assert!(req.tid < NT, "RAR::squash_cancel tid out of range");
        self.pending_squash.set(req);
    }

    #[callee]
    pub fn update_frontier(&mut self, req: RarFrontierTick<NT>) {
        self.pending_frontier.set(req);
    }

    #[callee]
    pub fn set_rob_head(&mut self, head: [u32; NT]) {
        self.pending_rob_head.set(head);
    }

    // ---- Combinational reads (RAR §1.2, §1.3) ----

    #[callee]
    pub fn read_resp(&self, slot: usize) -> RarResp {
        assert!(slot < LOAD_PORTS, "RAR::read_resp slot out of range");
        self.resp_buf[slot]
    }

    /// Per-bank full hint: `available[bank] == 0` (RAR §1.3, §3.5, LSQ-56).
    #[callee]
    pub fn rar_bank_full(&self, bank: usize) -> bool {
        assert!(bank < RAR_BANKS, "RAR::rar_bank_full bank out of range");
        lq_support::pure::fl_free_count_depth(&self.bank_free_lists[bank], self.bank_depth()) == 0
    }

    /// Global full hint: true iff every bank is full (RAR §3.5).
    #[callee]
    pub fn rar_full(&self) -> bool {
        let bd = self.bank_depth();
        let mut b = 0;
        while b < RAR_BANKS {
            if lq_support::pure::fl_free_count_depth(&self.bank_free_lists[b], bd) > 0 {
                return false;
            }
            b += 1;
        }
        true
    }

    #[callee]
    pub fn free_count_bank(&self, bank: usize) -> usize {
        assert!(bank < RAR_BANKS, "RAR::free_count_bank bank out of range");
        lq_support::pure::fl_free_count_depth(&self.bank_free_lists[bank], self.bank_depth())
    }

    #[callee]
    pub fn free_count(&self) -> usize {
        let bd = self.bank_depth();
        let mut sum = 0usize;
        let mut b = 0;
        while b < RAR_BANKS {
            sum = sum.wrapping_add(lq_support::pure::fl_free_count_depth(
                &self.bank_free_lists[b],
                bd,
            ));
            b += 1;
        }
        sum
    }

    #[callee]
    pub fn stale_target(&self, idx: usize) -> RarStaleTarget {
        if idx >= RAR_SZ {
            return RarStaleTarget {
                allocated: false,
                tid: 0,
                lq_idx: 0,
            };
        }
        let e = self.entries[idx];
        RarStaleTarget {
            allocated: e.allocated,
            tid: e.tid,
            lq_idx: e.lq_idx,
        }
    }

    // ---- Intra-pass commit order (RAR §4: 1 squash -> 2 release -> 3 alloc_and_query -> 4 frees -> 5 commit) ----

    #[commit]
    pub fn commit_state(&mut self) {
        let bd = self.bank_depth();
        let mut b_init = 0;
        while b_init < RAR_BANKS {
            lq_support::pure::fl_ensure_init_depth(&mut self.bank_free_lists[b_init], bd);
            b_init += 1;
        }

        if let Some(rh) = self.pending_rob_head.try_consume() {
            self.state_rob_head = rh;
        }

        let mut bank_free_masks = [ENTRY_MASK_EMPTY; RAR_BANKS];
        let mut bank_alloc_cnt = [0usize; RAR_BANKS];
        let mut cam_writes = [CAM_WRITE_REQ_EMPTY; LOAD_PORTS];
        let mut cam_write_len = 0usize;
        let mut newborn_mask = ENTRY_MASK_EMPTY;

        // Clear previous cycle's response buffer.
        let mut s = 0;
        while s < LOAD_PORTS {
            self.resp_buf[s] = RAR_RESP_EMPTY;
            s += 1;
        }

        // Capture frontier tick if provided (LSQ-68: ignore stale_mask, zero VLQ cross-reads).
        let mut ld_wb = self.last_ld_wb_ptr;
        if let Some(ft) = self.pending_frontier.try_consume() {
            ld_wb = ft.ld_wb_ptr;
            self.last_ld_wb_ptr = ld_wb;
        }

        // Step 1: Apply pending_squash_cancel (confirmed kill: clears allocated & awaiting_disposition).
        let sq_opt = self.pending_squash.try_consume();
        if let Some(sq) = sq_opt {
            let mut i = 0;
            while i < RAR_SZ {
                let e = self.entries[i];
                if (e.allocated || e.awaiting_disposition) && e.tid == sq.tid {
                    let killed = if sq.include_inst {
                        types::pure::is_not_before(e.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    } else {
                        types::pure::is_after(e.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    };
                    if killed {
                        self.entries[i].allocated = false;
                        self.entries[i].awaiting_disposition = false;
                        if !self.entries[i].free_queued {
                            let bank = i / bd;
                            let local = i % bd;
                            bank_free_masks[bank] =
                                lq_support::pure::mask_set(bank_free_masks[bank], local);
                            self.entries[i].free_queued = true;
                        }
                    }
                }
                i += 1;
            }
        }

        // Step 2: Evaluate release marking on the release key's bank (dedicated per-bank port, §3.2).
        let rel_opt = self.pending_release.try_consume();
        let mut release_mmask = ENTRY_MASK_EMPTY;
        if let Some(rel_pa) = rel_opt {
            let rel_hash = lq_support::pure::gen_partial_paddr_rar(rel_pa);
            let rel_bank = (rel_hash as usize) & (RAR_BANKS - 1);
            let b_start = rel_bank * bd;
            let b_end = b_start + bd;
            let raw_match = lq_support::pure::cam_exact_match_16(&self.cam.cam_keys, rel_hash);
            let mut i = b_start;
            while i < b_end {
                let e = self.entries[i];
                if e.allocated
                    && !e.is_nc_or_device
                    && lq_support::pure::mask_get(raw_match, i)
                {
                    release_mmask = lq_support::pure::mask_set(release_mmask, i);
                    self.entries[i].released = true;
                }
                i += 1;
            }
        }

        // Step 3: Evaluate alloc_and_query with banked query port arbitration (§0, §3.1, §3.4).
        if let Some(aq) = self.pending_aq.try_consume() {
            ld_wb = aq.ld_wb_ptr;
            self.last_ld_wb_ptr = ld_wb;

            // 3.0 Bank query port arbitration (RAR_BANK_PORTS = 2 cacheable queries/bank,
            // longest-waiting presenter first; NC/device takes 0 query ports).
            let mut granted = [false; LOAD_PORTS];
            let mut bank_used = [0usize; RAR_BANKS];
            // Up to LOAD_PORTS rounds: pick highest waiting_age among ungranted cacheable requests.
            let mut round = 0usize;
            while round < aq.len {
                let mut best_idx = LOAD_PORTS;
                let mut best_age = 0u8;
                let mut j = 0usize;
                while j < aq.len {
                    let req = aq.reqs[j];
                    if req.valid && !granted[j] {
                        if req.is_nc_or_device {
                            granted[j] = true;
                        } else {
                            let age = self.waiting_age[req.slot];
                            if best_idx == LOAD_PORTS || age > best_age {
                                best_idx = j;
                                best_age = age;
                            }
                        }
                    }
                    j += 1;
                }
                if best_idx < aq.len {
                    let req = aq.reqs[best_idx];
                    let req_hash = lq_support::pure::gen_partial_paddr_rar(req.paddr);
                    let bank = (req_hash as usize) & (RAR_BANKS - 1);
                    if bank_used[bank] < RAR_BANK_PORTS {
                        granted[best_idx] = true;
                        bank_used[bank] = bank_used[bank].wrapping_add(1);
                    } else {
                        // Denied: mark handled for this loop, leave granted[best_idx] = false.
                        break;
                    }
                }
                round += 1;
            }
            // Second pass: any remaining cacheable requests in non-saturated banks also get granted.
            let mut j2 = 0usize;
            while j2 < aq.len {
                let req = aq.reqs[j2];
                if req.valid && !granted[j2] {
                    if req.is_nc_or_device {
                        granted[j2] = true;
                    } else {
                        let req_hash = lq_support::pure::gen_partial_paddr_rar(req.paddr);
                        let bank = (req_hash as usize) & (RAR_BANKS - 1);
                        if bank_used[bank] < RAR_BANK_PORTS {
                            granted[j2] = true;
                            bank_used[bank] = bank_used[bank].wrapping_add(1);
                        }
                    }
                }
                j2 += 1;
            }

            let mut r_idx = 0;
            while r_idx < aq.len {
                let req = aq.reqs[r_idx];
                if req.valid {
                    assert!(req.tid < NT, "RAR::alloc_and_query req.tid out of range");
                    assert!(req.slot < LOAD_PORTS, "RAR::alloc_and_query req.slot out of range");

                    if !granted[r_idx] {
                        // Bank query port denial: hold whole s2 bundle, increment waiting_age.
                        self.waiting_age[req.slot] = self.waiting_age[req.slot].saturating_add(1);
                        self.resp_buf[req.slot] = RarResp {
                            valid: true,
                            alloc_id: RAR_ALLOC_NONE,
                            nacked: false,
                            violation: false,
                            denied: true,
                            culprit_rob_idx: 0,
                            boundary_rob_idx: 0,
                        };
                        r_idx += 1;
                        continue;
                    }
                    self.waiting_age[req.slot] = 0;

                    let req_hash = lq_support::pure::gen_partial_paddr_rar(req.paddr);
                    let bank = (req_hash as usize) & (RAR_BANKS - 1);
                    let b_start = bank * bd;
                    let b_end = b_start + bd;

                    // Validate requery handle if present (DEV2-S10).
                    if req.requery && req.alloc_id != RAR_ALLOC_NONE {
                        assert!(
                            (req.alloc_id as usize) < RAR_SZ,
                            "RAR::requery alloc_id out of range"
                        );
                    }

                    // 3a. Query evaluation inside own bank only (excludes newborn_mask).
                    let mut violation = false;
                    if !req.is_nc_or_device && self.ldld_vio_check_enable {
                        let key_match =
                            lq_support::pure::cam_exact_match_16(&self.cam.cam_keys, req_hash);
                        let mut i = b_start;
                        while i < b_end {
                            let e = self.entries[i];
                            if e.allocated
                                && !lq_support::pure::mask_get(newborn_mask, i)
                                && e.tid == req.tid
                                && !e.is_nc_or_device
                                && lq_support::pure::mask_get(key_match, i)
                                && types::pure::is_after(e.lq_idx, req.lq_idx, self.lq_id_w)
                                && (e.released || lq_support::pure::mask_get(release_mmask, i))
                            {
                                violation = true;
                            }
                            i += 1;
                        }
                    }

                    // 3b. Bank-local allocation evaluation (§3.1 #4).
                    let same_cycle_cancel = if let Some(sq) = sq_opt {
                        sq.tid == req.tid
                            && if sq.include_inst {
                                types::pure::is_not_before(
                                    req.rob_idx,
                                    sq.boundary_rob_idx,
                                    self.rob_id_w,
                                )
                            } else {
                                types::pure::is_after(
                                    req.rob_idx,
                                    sq.boundary_rob_idx,
                                    self.rob_id_w,
                                )
                            }
                    } else {
                        false
                    };

                    let need_enqueue = !req.requery
                        && types::pure::is_after(req.lq_idx, ld_wb[req.tid], self.lq_id_w)
                        && !same_cycle_cancel;

                    let mut out_alloc_id = if req.requery {
                        req.alloc_id
                    } else {
                        RAR_ALLOC_NONE
                    };
                    let mut nacked = false;

                    if need_enqueue {
                        let prior = bank_alloc_cnt[bank];
                        if lq_support::pure::fl_can_allocate_depth(
                            &self.bank_free_lists[bank],
                            bd,
                            0,
                            prior,
                            false,
                            LOAD_PORTS,
                        ) {
                            let local_slot = lq_support::pure::fl_allocate_slot_depth(
                                &self.bank_free_lists[bank],
                                bd,
                                0,
                                prior,
                            );
                            bank_alloc_cnt[bank] = prior.wrapping_add(1);
                            let global_slot = b_start + local_slot;
                            out_alloc_id = global_slot as u32;
                            newborn_mask = lq_support::pure::mask_set(newborn_mask, global_slot);

                            // Born-released fold (§3.1 #3): NC/device is always born released=False.
                            let born_released = if req.is_nc_or_device {
                                false
                            } else {
                                let cur_hit = match rel_opt {
                                    Some(pa) => {
                                        lq_support::pure::gen_partial_paddr_rar(pa) == req_hash
                                    }
                                    None => false,
                                };
                                let prev_hit = self.last_release_valid
                                    && lq_support::pure::gen_partial_paddr_rar(self.last_release_pa)
                                        == req_hash;
                                cur_hit || prev_hit
                            };

                            assert!(
                                !self.entries[global_slot].allocated,
                                "RAR: BankFreeList returned already-allocated slot"
                            );
                            self.entries[global_slot] = RarEntry {
                                allocated: true,
                                awaiting_disposition: self.disposition_wait_enable,
                                free_queued: false,
                                tid: req.tid,
                                rob_idx: req.rob_idx,
                                lq_idx: req.lq_idx,
                                released: born_released,
                                is_nc_or_device: req.is_nc_or_device,
                            };
                            cam_writes[cam_write_len] = CamWriteReq {
                                valid: true,
                                entry_id: global_slot,
                                key: req_hash as u64,
                            };
                            cam_write_len += 1;
                        } else {
                            nacked = true;
                        }
                    }

                    let (culprit_rob, boundary_rob) = if violation {
                        let bnd = if req.is_multi_uop || req.uop_idx > 0 {
                            lq_support::pure::compute_vec_restart_boundary(
                                self.state_rob_head[req.tid],
                                req.rob_idx,
                                req.uop_idx,
                                self.rob_id_w,
                            )
                        } else {
                            req.rob_idx
                        };
                        (req.rob_idx, bnd)
                    } else {
                        (0, 0)
                    };

                    self.resp_buf[req.slot] = RarResp {
                        valid: true,
                        alloc_id: out_alloc_id,
                        nacked,
                        violation,
                        denied: false,
                        culprit_rob_idx: culprit_rob,
                        boundary_rob_idx: boundary_rob,
                    };
                }
                r_idx += 1;
            }
        }

        // Step 4: Fused W3 disposition_return (revoke / disposition_done) + deq_not_block (§3.3).
        if let Some(disp) = self.pending_disp.try_consume() {
            let mut k = 0;
            while k < disp.len {
                let item = disp.items[k];
                let eid = item.entry_id;
                assert!(eid < RAR_SZ, "RAR::disposition_return entry_id out of range");
                if self.entries[eid].allocated || self.entries[eid].awaiting_disposition {
                    assert!(
                        self.entries[eid].tid == item.tid,
                        "RAR::disposition_return element.tid != entry.tid"
                    );
                    self.entries[eid].awaiting_disposition = false;
                    if item.is_revoke {
                        self.entries[eid].allocated = false;
                    }
                    if !self.entries[eid].allocated
                        && !self.entries[eid].awaiting_disposition
                        && !self.entries[eid].free_queued
                        && !lq_support::pure::mask_get(newborn_mask, eid)
                    {
                        let bank = eid / bd;
                        let local = eid % bd;
                        bank_free_masks[bank] =
                            lq_support::pure::mask_set(bank_free_masks[bank], local);
                        self.entries[eid].free_queued = true;
                    }
                }
                k += 1;
            }
        }

        let mut i = 0;
        while i < RAR_SZ {
            let e = self.entries[i];
            if e.allocated && !lq_support::pure::mask_get(newborn_mask, i) {
                let deq_not_block =
                    !types::pure::is_before(ld_wb[e.tid], e.lq_idx, self.lq_id_w);
                if deq_not_block {
                    self.entries[i].allocated = false;
                    if !self.entries[i].awaiting_disposition && !self.entries[i].free_queued {
                        let bank = i / bd;
                        let local = i % bd;
                        bank_free_masks[bank] =
                            lq_support::pure::mask_set(bank_free_masks[bank], local);
                        self.entries[i].free_queued = true;
                    }
                }
            }
            i += 1;
        }

        // Step 5: Commit per-bank FreeLists, delayed-write CAM (delay=1), and last_release.
        let mut b_c = 0;
        while b_c < RAR_BANKS {
            let _ = lq_support::pure::fl_commit_step_depth(
                &mut self.bank_free_lists[b_c],
                bd,
                bank_alloc_cnt[b_c],
                bank_free_masks[b_c],
                LOAD_PORTS,
            );
            b_c += 1;
        }
        lq_support::pure::cam_commit_writes(&mut self.cam, &cam_writes, cam_write_len, RAR_W_DELAY);
        match rel_opt {
            Some(pa) => {
                self.last_release_valid = true;
                self.last_release_pa = pa;
            }
            None => {
                self.last_release_valid = false;
                self.last_release_pa = 0;
            }
        }
    }
}
