//! LSQv2_LoadQueueRAR (RAR) — release marking + RAR violation check + flushAfter
//! (`docs/spec/block/LSQv2_LoadQueueRAR_SubBlock_Spec.md`).
//!
//! Pooled global table of `RAR_SZ` entries with non-prealloc FreeList and
//! 16-bit XOR-folded partial-PA CAM (`num_w_delay = 1`). Each entry carries its
//! owner `tid`, `lq_idx` (violation age key at `LQIdW`), `rob_idx` (squash key),
//! `released`, and `is_nc_or_device`.

use crate::cl::lsq_v2::config::{LOAD_PORTS, RAR_W_DELAY};
use crate::cl::lsq_v2::lq_support::{
    self, CamState, CamWriteReq, EntryMask, FreeListState, CAM_WRITE_REQ_EMPTY, ENTRY_MASK_EMPTY,
};
use crate::cl::lsq_v2::types;
use ratchet::{cl_component, cl_impl, ClTrace, Pending};

pub const RAR_ALLOC_NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RarEntry {
    pub allocated: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub lq_idx: u32,
    pub released: bool,
    pub is_nc_or_device: bool,
}

pub const RAR_ENTRY_EMPTY: RarEntry = RarEntry {
    allocated: false,
    tid: 0,
    rob_idx: 0,
    uop_idx: 0,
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
}

pub const RAR_RESP_EMPTY: RarResp = RarResp {
    valid: false,
    alloc_id: RAR_ALLOC_NONE,
    nacked: false,
    violation: false,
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RarSquashReq {
    pub tid: usize,
    pub boundary_rob_idx: u32,
    pub include_inst: bool,
}

/// Stale-target probe for the Parent status tick: the
/// registration's VLQ target identity, from which the
/// Parent computes the frontier tick `stale_mask`
/// (RAR §3.3 #4 liveness gate).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RarStaleTarget {
    pub allocated: bool,
    pub tid: usize,
    pub lq_idx: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RarFrontierTick<const NT: usize = 1> {
    pub ld_wb_ptr: [u32; NT],
    /// Optional bitmask of entries whose VLQ target `allocated` bit is clear (RAR §3.3 #4).
    pub stale_mask: EntryMask,
}

#[cl_component]
pub struct LoadQueueRarCL<const RAR_SZ: usize = 24, const NT: usize = 1> {
    #[state(default = [RAR_ENTRY_EMPTY; RAR_SZ])]
    pub entries: [RarEntry; RAR_SZ],
    #[state(default = FreeListState {
        list: [0; RAR_SZ],
        head: 0,
        tail: 0,
        count: 0,
        reg_count: 0,
        free_mask: ENTRY_MASK_EMPTY,
        allocated: ENTRY_MASK_EMPTY,
        boot: true,
    })]
    pub free_list: FreeListState<RAR_SZ>,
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

    #[pending]
    pending_aq: Pending<RarAllocAndQueryReq<NT>>,
    #[pending]
    pending_release: Pending<u64>,
    #[pending]
    pending_revoke: Pending<RarRevokeReq>,
    #[pending]
    pending_squash: Pending<RarSquashReq>,
    #[pending]
    pending_frontier: Pending<RarFrontierTick<NT>>,

    /// Extended `LQIdW` width (`IdxW(VLQSize / NT) + 2`).
    pub lq_id_w: u32,
    /// Extended `ROBIdxW + 2` width for squash-mark comparison.
    pub rob_id_w: u32,
    pub ldld_vio_check_enable: bool,
}

impl<const RAR_SZ: usize, const NT: usize> LoadQueueRarCL<RAR_SZ, NT> {
    pub fn construct(lq_id_w: u32, rob_id_w: u32, ldld_vio_check_enable: bool) -> Self {
        let mut s = Self::cl_new(lq_id_w, rob_id_w, ldld_vio_check_enable);
        s.free_list = FreeListState::initialized();
        s
    }
}

#[cl_impl]
impl<const RAR_SZ: usize, const NT: usize> LoadQueueRarCL<RAR_SZ, NT> {
    #[callee]
    pub fn alloc_and_query(&mut self, req: RarAllocAndQueryReq<NT>) {
        assert!(req.len <= LOAD_PORTS, "RAR::alloc_and_query len exceeds LOAD_PORTS");
        self.pending_aq.set(req);
    }

    #[callee]
    pub fn release(&mut self, pa: u64) {
        self.pending_release.set(pa);
    }

    #[callee]
    pub fn revoke(&mut self, req: RarRevokeReq) {
        assert!(req.len <= LOAD_PORTS, "RAR::revoke len exceeds LOAD_PORTS");
        self.pending_revoke.set(req);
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

    // ---- Combinational reads (RAR §1.2, §1.3) ----

    #[callee]
    pub fn read_resp(&self, slot: usize) -> RarResp {
        assert!(slot < LOAD_PORTS, "RAR::read_resp slot out of range");
        self.resp_buf[slot]
    }

    #[callee]
    pub fn rar_full(&self) -> bool {
        lq_support::pure::fl_free_count(&self.free_list) < 2 * LOAD_PORTS
    }

    #[callee]
    pub fn free_count(&self) -> usize {
        lq_support::pure::fl_free_count(&self.free_list)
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
        lq_support::pure::fl_ensure_init(&mut self.free_list);

        let mut free_mask = ENTRY_MASK_EMPTY;
        let mut cam_writes = [CAM_WRITE_REQ_EMPTY; LOAD_PORTS];
        let mut cam_write_len = 0usize;
        let mut alloc_confirmed = 0usize;

        // Clear previous cycle's response buffer.
        let mut s = 0;
        while s < LOAD_PORTS {
            self.resp_buf[s] = RAR_RESP_EMPTY;
            s += 1;
        }

        // Capture frontier tick if provided.
        let mut ld_wb = self.last_ld_wb_ptr;
        let mut stale_mask = ENTRY_MASK_EMPTY;
        if let Some(ft) = self.pending_frontier.try_consume() {
            ld_wb = ft.ld_wb_ptr;
            stale_mask = ft.stale_mask;
            self.last_ld_wb_ptr = ld_wb;
        }

        // Step 1: Apply pending_squash_cancel (shared squash-mark rule LQSupport §3.6).
        let sq_opt = self.pending_squash.try_consume();
        if let Some(sq) = sq_opt {
            let mut i = 0;
            while i < RAR_SZ {
                let e = self.entries[i];
                if e.allocated && e.tid == sq.tid {
                    let killed = if sq.include_inst {
                        types::pure::is_not_before(e.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    } else {
                        types::pure::is_after(e.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    };
                    if killed {
                        self.entries[i].allocated = false;
                        free_mask = lq_support::pure::mask_set(free_mask, i);
                    }
                }
                i += 1;
            }
        }

        // Step 2: Evaluate release marking (pending_release) on CAM-visible non-NC entries (§3.2).
        let rel_opt = self.pending_release.try_consume();
        let mut release_mmask = ENTRY_MASK_EMPTY;
        if let Some(rel_pa) = rel_opt {
            let rel_hash = lq_support::pure::gen_partial_paddr_rar(rel_pa);
            let raw_match = lq_support::pure::cam_exact_match_16(&self.cam.cam_keys, rel_hash);
            let mut i = 0;
            while i < RAR_SZ {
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

        // Step 3: Evaluate alloc_and_query (§3.1, §3.4).
        if let Some(aq) = self.pending_aq.try_consume() {
            ld_wb = aq.ld_wb_ptr;
            self.last_ld_wb_ptr = ld_wb;

            let mut r_idx = 0;
            while r_idx < aq.len {
                let req = aq.reqs[r_idx];
                if req.valid {
                    assert!(req.tid < NT, "RAR::alloc_and_query req.tid out of range");
                    assert!(req.slot < LOAD_PORTS, "RAR::alloc_and_query req.slot out of range");

                    let req_hash = lq_support::pure::gen_partial_paddr_rar(req.paddr);

                    // 3a. Query evaluation (dedicated per-lane CAM port, §3.4).
                    let mut violation = false;
                    if !req.is_nc_or_device && self.ldld_vio_check_enable {
                        let key_match =
                            lq_support::pure::cam_exact_match_16(&self.cam.cam_keys, req_hash);
                        let mut i = 0;
                        while i < RAR_SZ {
                            let e = self.entries[i];
                            if e.allocated
                                && e.tid == req.tid
                                && !e.is_nc_or_device
                                && lq_support::pure::mask_get(key_match, i)
                                && types::pure::is_after(e.lq_idx, req.lq_idx, self.lq_id_w)
                                && (e.released || lq_support::pure::mask_get(release_mmask, i))
                            {
                                // Single exclusive arm (RAR §3.4): a younger
                                // sibling uop holds a larger rob_idx per-uop
                                // and lies inside the squashed range; no
                                // anchor qualifier is produced.
                                violation = true;
                            }
                            i += 1;
                        }
                    }

                    // 3b. Allocation evaluation (§3.1).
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
                        if lq_support::pure::fl_can_allocate(
                            &self.free_list,
                            0,
                            alloc_confirmed,
                            false,
                            LOAD_PORTS,
                        ) {
                            let slot_id = lq_support::pure::fl_allocate_slot(
                                &self.free_list,
                                0,
                                alloc_confirmed,
                            );
                            alloc_confirmed += 1;
                            out_alloc_id = slot_id as u32;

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
                                !self.entries[slot_id].allocated,
                                "RAR: FreeList returned already-allocated slot"
                            );
                            self.entries[slot_id] = RarEntry {
                                allocated: true,
                                tid: req.tid,
                                rob_idx: req.rob_idx,
                                uop_idx: req.uop_idx,
                                lq_idx: req.lq_idx,
                                released: born_released,
                                is_nc_or_device: req.is_nc_or_device,
                            };
                            cam_writes[cam_write_len] = CamWriteReq {
                                valid: true,
                                entry_id: slot_id,
                                key: req_hash as u64,
                            };
                            cam_write_len += 1;
                        } else {
                            nacked = true;
                        }
                    }

                    self.resp_buf[req.slot] = RarResp {
                        valid: true,
                        alloc_id: out_alloc_id,
                        nacked,
                        violation,
                    };
                }
                r_idx += 1;
            }
        }

        // Step 4: Frees — revoke, liveness gate (stale_mask), and deq_not_block (§3.3).
        if let Some(rv) = self.pending_revoke.try_consume() {
            let mut k = 0;
            while k < rv.len {
                let item = rv.items[k];
                let eid = item.entry_id;
                assert!(eid < RAR_SZ, "RAR::revoke entry_id out of range");
                if self.entries[eid].allocated {
                    assert!(
                        self.entries[eid].tid == item.tid,
                        "RAR::revoke element.tid != entry.tid"
                    );
                    self.entries[eid].allocated = false;
                    free_mask = lq_support::pure::mask_set(free_mask, eid);
                }
                k += 1;
            }
        }

        let mut i = 0;
        while i < RAR_SZ {
            let e = self.entries[i];
            if e.allocated {
                let stale = lq_support::pure::mask_get(stale_mask, i);
                let deq_not_block =
                    !types::pure::is_before(ld_wb[e.tid], e.lq_idx, self.lq_id_w);
                if stale || deq_not_block {
                    self.entries[i].allocated = false;
                    free_mask = lq_support::pure::mask_set(free_mask, i);
                }
            }
            i += 1;
        }

        // Step 5: Commit FreeList, delayed-write CAM (delay=1), and last_release (1-cycle hold).
        lq_support::pure::fl_commit_step(&mut self.free_list, alloc_confirmed, free_mask, LOAD_PORTS);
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
