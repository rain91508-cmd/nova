//! LSQv2_LoadQueueRAW (RAW) — registration-based store-to-load violation detector
//! (`docs/spec/block/LSQv2_LoadQueueRAW_SubBlock_Spec.md`).
//!
//! Pooled global table of `RAW_SZ` entries with prealloc FreeList, 24-bit folded
//! PA CAM (`num_w_delay = 2`), 64-bit byte-present mask CAM (`num_w_delay = 2`),
//! and a 3-stage P0->P1->P2->P3 detection pipeline (`P0_SLOTS = 4` contributors,
//! per-thread `nuke_out[tid]`, plus separate `settle_sta_pulse` and
//! `settle_deferred_pulse` on the P3 edge at N+3).

use crate::cl::lsq_v2::config::{LOAD_PORTS, P0_SLOTS, RAW_W_DELAY};
use crate::cl::lsq_v2::lq_support::{
    self, CamState, CamWriteReq, EntryMask, FreeListState, CAM_WRITE_REQ_EMPTY, ENTRY_MASK_EMPTY,
};
use crate::cl::lsq_v2::types;
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Next, Pending};

pub const RAW_ALLOC_NONE: u32 = u32::MAX;
pub const RAW_CHAN_STA: u8 = 0;
pub const RAW_CHAN_DEFERRED: u8 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RawEntry {
    pub allocated: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub lq_idx: u32,
    pub sq_snap: u32,
    pub lrq_idx: usize,
    pub vsq_ref_valid: bool,
    pub vsq_ref: u32,
    pub sre_id: u32,
    pub pc: u64,
    pub datavalid: bool,
}

pub const RAW_ENTRY_EMPTY: RawEntry = RawEntry {
    allocated: false,
    tid: 0,
    rob_idx: 0,
    uop_idx: 0,
    lq_idx: 0,
    sq_snap: 0,
    lrq_idx: 0,
    vsq_ref_valid: false,
    vsq_ref: 0,
    sre_id: 0,
    pc: 0,
    datavalid: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RawRegItem {
    pub valid: bool,
    pub tid: usize,
    pub slot: usize,
    pub lq_idx: u32,
    pub lrq_idx: usize,
    pub sq_snap: u32,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub vsq_ref_valid: bool,
    pub vsq_ref: u32,
    pub sre_id: u32,
    pub pc: u64,
    pub paddr: u64,
    pub byte_present: u64,
}

pub const RAW_REG_ITEM_EMPTY: RawRegItem = RawRegItem {
    valid: false,
    tid: 0,
    slot: 0,
    lq_idx: 0,
    lrq_idx: 0,
    sq_snap: 0,
    rob_idx: 0,
    uop_idx: 0,
    vsq_ref_valid: false,
    vsq_ref: 0,
    sre_id: 0,
    pc: 0,
    paddr: 0,
    byte_present: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RawRegisterReq<const NT: usize = 1> {
    pub len: usize,
    pub reqs: [RawRegItem; LOAD_PORTS],
    pub visibility_frontier: [u32; NT],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RawResp {
    pub valid: bool,
    pub alloc_id: u32,
    pub nacked: bool,
}

pub const RAW_RESP_EMPTY: RawResp = RawResp {
    valid: false,
    alloc_id: RAW_ALLOC_NONE,
    nacked: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RawStoreSlot {
    pub valid: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub vsq_id: u32,
    pub paddr: u64,
    pub byte_present: u64,
    /// `RAW_CHAN_STA` (site 1) or `RAW_CHAN_DEFERRED` (site 3).
    pub channel: u8,
}

pub const RAW_STORE_SLOT_EMPTY: RawStoreSlot = RawStoreSlot {
    valid: false,
    tid: 0,
    rob_idx: 0,
    vsq_id: 0,
    paddr: 0,
    byte_present: 0,
    channel: RAW_CHAN_STA,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RawStoreWritebackReq {
    pub len: usize,
    pub stores: [RawStoreSlot; P0_SLOTS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RawRevokeItem {
    pub tid: usize,
    pub entry_id: usize,
}

pub const RAW_REVOKE_ITEM_EMPTY: RawRevokeItem = RawRevokeItem {
    tid: 0,
    entry_id: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RawRevokeReq {
    pub len: usize,
    pub items: [RawRevokeItem; LOAD_PORTS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RawSquashReq {
    pub tid: usize,
    pub boundary_rob_idx: u32,
    pub include_inst: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RawFrontierTick<const NT: usize = 1> {
    pub visibility_frontier: [u32; NT],
}

/// Registered P0 contributor slot (latched at cycle N, matched at P1 = N+1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RawP0Slot {
    pub valid: bool,
    pub tid: usize,
    pub vsq_id: u32,
    pub key: u32,
    pub byte_present: u64,
    pub need_check: EntryMask,
    pub bypass_mask: EntryMask,
}

pub const RAW_P0_SLOT_EMPTY: RawP0Slot = RawP0Slot {
    valid: false,
    tid: 0,
    vsq_id: 0,
    key: 0,
    byte_present: 0,
    need_check: ENTRY_MASK_EMPTY,
    bypass_mask: ENTRY_MASK_EMPTY,
};

/// Per-thread nuke payload carried through P1 -> P2 -> P3 (`nuke_out[tid]`, RAW §1.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RawNukeOut {
    pub valid: bool,
    pub tid: usize,
    pub load_rob_idx: u32,
    pub load_uop_idx: u8,
    pub load_sre_id: u32,
    pub load_pc: u64,
    pub store_vsq_id: u32,
}

pub const RAW_NUKE_OUT_EMPTY: RawNukeOut = RawNukeOut {
    valid: false,
    tid: 0,
    load_rob_idx: 0,
    load_uop_idx: 0,
    load_sre_id: 0,
    load_pc: 0,
    store_vsq_id: 0,
};

/// P3 edge output bundle (nuke per thread + separate channel settle pulses).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RawP3Output<const NT: usize = 1> {
    pub nuke: [RawNukeOut; NT],
    pub settle_sta_pulse: bool,
    pub settle_deferred_pulse: bool,
}

#[cl_component]
pub struct LoadQueueRawCL<const RAW_SZ: usize = 12, const NT: usize = 1> {
    #[state(default = [RAW_ENTRY_EMPTY; RAW_SZ])]
    pub entries: [RawEntry; RAW_SZ],
    #[state(default = FreeListState {
        list: [0; RAW_SZ],
        head: 0,
        tail: 0,
        count: 0,
        reg_count: 0,
        free_mask: ENTRY_MASK_EMPTY,
        allocated: ENTRY_MASK_EMPTY,
        boot: true,
    })]
    pub free_list: FreeListState<RAW_SZ>,
    #[state(default = CamState {
        read_keys: [0; RAW_SZ],
        cam_keys: [0; RAW_SZ],
        delay_buf: [CAM_WRITE_REQ_EMPTY; LOAD_PORTS],
        delay_len: 0,
    })]
    pub paddr_cam: CamState<RAW_SZ, LOAD_PORTS>,
    #[state(default = CamState {
        read_keys: [0; RAW_SZ],
        cam_keys: [0; RAW_SZ],
        delay_buf: [CAM_WRITE_REQ_EMPTY; LOAD_PORTS],
        delay_len: 0,
    })]
    pub mask_cam: CamState<RAW_SZ, LOAD_PORTS>,

    // 3-stage detection pipeline (P0 -> P1 -> P2 -> P3 fire at N+3).
    #[state(default = [RAW_P0_SLOT_EMPTY; P0_SLOTS])]
    pub pipe_p0: [RawP0Slot; P0_SLOTS],
    #[state(default = false)]
    pub pipe_p0_sta_valid: bool,
    #[state(default = false)]
    pub pipe_p0_def_valid: bool,

    #[state(default = [RAW_NUKE_OUT_EMPTY; NT])]
    pub pipe_p1: [RawNukeOut; NT],
    #[state(default = false)]
    pub pipe_p1_sta_valid: bool,
    #[state(default = false)]
    pub pipe_p1_def_valid: bool,

    #[state(default = [RAW_NUKE_OUT_EMPTY; NT])]
    pub pipe_p2: [RawNukeOut; NT],
    #[state(default = false)]
    pub pipe_p2_sta_valid: bool,
    #[state(default = false)]
    pub pipe_p2_def_valid: bool,

    #[state(default = RawP3Output {
        nuke: [RAW_NUKE_OUT_EMPTY; NT],
        settle_sta_pulse: false,
        settle_deferred_pulse: false,
    })]
    pub staged_p3: RawP3Output<NT>,
    #[next]
    staged_p3_next: Next<RawP3Output<NT>>,

    #[state(default = [RAW_RESP_EMPTY; LOAD_PORTS])]
    pub resp_buf: [RawResp; LOAD_PORTS],
    #[state(default = [0; NT])]
    pub last_vis_frontier: [u32; NT],

    #[pending]
    pending_reg: Pending<RawRegisterReq<NT>>,
    #[pending]
    pending_wb: Pending<RawStoreWritebackReq>,
    #[pending]
    pending_revoke: Pending<RawRevokeReq>,
    #[pending]
    pending_squash: Pending<RawSquashReq>,
    #[pending]
    pending_frontier: Pending<RawFrontierTick<NT>>,

    #[caller]
    pub out_p3: Caller<RawP3Output<NT>, ()>,

    pub vsq_id_w: u32,
    pub rob_id_w: u32,
}

impl<const RAW_SZ: usize, const NT: usize> LoadQueueRawCL<RAW_SZ, NT> {
    pub fn construct(vsq_id_w: u32, rob_id_w: u32) -> Self {
        let mut s = Self::cl_new(vsq_id_w, rob_id_w);
        s.free_list = FreeListState::initialized();
        s
    }
}

#[cl_impl]
impl<const RAW_SZ: usize, const NT: usize> LoadQueueRawCL<RAW_SZ, NT> {
    #[callee]
    pub fn register(&mut self, req: RawRegisterReq<NT>) {
        assert!(req.len <= LOAD_PORTS, "RAW::register len exceeds LOAD_PORTS");
        self.pending_reg.set(req);
    }

    #[callee]
    pub fn store_addr_writeback(&mut self, req: RawStoreWritebackReq) {
        assert!(req.len <= P0_SLOTS, "RAW::store_addr_writeback len exceeds P0_SLOTS");
        self.pending_wb.set(req);
    }

    #[callee]
    pub fn revoke(&mut self, req: RawRevokeReq) {
        assert!(req.len <= LOAD_PORTS, "RAW::revoke len exceeds LOAD_PORTS");
        self.pending_revoke.set(req);
    }

    #[callee]
    pub fn squash_cancel(&mut self, req: RawSquashReq) {
        assert!(req.tid < NT, "RAW::squash_cancel tid out of range");
        self.pending_squash.set(req);
    }

    #[callee]
    pub fn update_frontier(&mut self, req: RawFrontierTick<NT>) {
        self.pending_frontier.set(req);
    }

    // ---- Combinational reads (RAW §1.2, §1.4) ----

    #[callee]
    pub fn read_resp(&self, slot: usize) -> RawResp {
        assert!(slot < LOAD_PORTS, "RAW::read_resp slot out of range");
        self.resp_buf[slot]
    }

    /// Prealloc registered full judgment (LQSupport §1.1, RAW §1.4).
    #[callee]
    pub fn raw_full(&self) -> bool {
        !lq_support::pure::fl_can_allocate(&self.free_list, 0, 0, true, LOAD_PORTS)
    }

    #[callee]
    pub fn free_count(&self) -> usize {
        lq_support::pure::fl_free_count(&self.free_list)
    }

    // ---- ONCE: emit staged P3 output (nuke_out[tid] + settle pulses) ----

    #[once]
    pub fn up_emit(&mut self) {
        let p3 = RawP3Output {
            nuke: self.pipe_p2,
            settle_sta_pulse: self.pipe_p2_sta_valid,
            settle_deferred_pulse: self.pipe_p2_def_valid,
        };
        let mut any = p3.settle_sta_pulse || p3.settle_deferred_pulse;
        let mut t = 0;
        while t < NT {
            if p3.nuke[t].valid {
                any = true;
            }
            t += 1;
        }
        if any {
            assert!(self.out_p3.try_call(p3).is_some(), "DEV2-S3 exactly-once: out_p3 refused a payload (callee capacity below producer rate)");
        }
    }

    // ---- COMMIT: P0->P1->P2->P3 pipeline + register + squash + visibility release ----

    #[commit]
    pub fn commit_state(&mut self) {
        lq_support::pure::fl_ensure_init(&mut self.free_list);

        let mut free_mask = ENTRY_MASK_EMPTY;
        let mut pa_writes = [CAM_WRITE_REQ_EMPTY; LOAD_PORTS];
        let mut msk_writes = [CAM_WRITE_REQ_EMPTY; LOAD_PORTS];
        let mut cam_write_len = 0usize;
        let mut alloc_confirmed = 0usize;

        let mut s = 0;
        while s < LOAD_PORTS {
            self.resp_buf[s] = RAW_RESP_EMPTY;
            s += 1;
        }

        let mut vis = self.last_vis_frontier;
        if let Some(ft) = self.pending_frontier.try_consume() {
            vis = ft.visibility_frontier;
            self.last_vis_frontier = vis;
        }

        // Step 1: Squash mark on entries AND in-pipe annulment of p1/p2 (RAW §3.2 #2).
        let sq_opt = self.pending_squash.try_consume();
        if let Some(sq) = sq_opt {
            let mut i = 0;
            while i < RAW_SZ {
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
            // Annul in-pipe p1/p2 selections in covered range (revoke never annuls).
            if self.pipe_p1[sq.tid].valid {
                let r = self.pipe_p1[sq.tid].load_rob_idx;
                let killed = if sq.include_inst {
                    types::pure::is_not_before(r, sq.boundary_rob_idx, self.rob_id_w)
                } else {
                    types::pure::is_after(r, sq.boundary_rob_idx, self.rob_id_w)
                };
                if killed {
                    self.pipe_p1[sq.tid] = RAW_NUKE_OUT_EMPTY;
                }
            }
            if self.pipe_p2[sq.tid].valid {
                let r = self.pipe_p2[sq.tid].load_rob_idx;
                let killed = if sq.include_inst {
                    types::pure::is_not_before(r, sq.boundary_rob_idx, self.rob_id_w)
                } else {
                    types::pure::is_after(r, sq.boundary_rob_idx, self.rob_id_w)
                };
                if killed {
                    self.pipe_p2[sq.tid] = RAW_NUKE_OUT_EMPTY;
                }
            }
        }

        // Build willRevoke mask for P0 (RAW §3.3 #1).
        let mut revoking_mask = ENTRY_MASK_EMPTY;
        let rv_opt = self.pending_revoke.try_consume();
        if let Some(rv) = rv_opt {
            let mut k = 0;
            while k < rv.len {
                let eid = rv.items[k].entry_id;
                assert!(eid < RAW_SZ, "RAW::revoke entry_id out of range");
                revoking_mask = lq_support::pure::mask_set(revoking_mask, eid);
                k += 1;
            }
        }

        // Step 2: Advance pipeline P2 -> P3, P1 -> P2, P0 -> P1 (reading committed CAMs).
        // P2 -> P3 (cycle N+3 fire).
        self.staged_p3 = RawP3Output {
            nuke: self.pipe_p2,
            settle_sta_pulse: self.pipe_p2_sta_valid,
            settle_deferred_pulse: self.pipe_p2_def_valid,
        };

        // P1 -> P2.
        self.pipe_p2 = self.pipe_p1;
        self.pipe_p2_sta_valid = self.pipe_p1_sta_valid;
        self.pipe_p2_def_valid = self.pipe_p1_def_valid;

        // P0 -> P1: CAM match + bypass + intra-uop guard + per-thread oldest-wins merge.
        let mut next_p1 = [RAW_NUKE_OUT_EMPTY; NT];
        let mut slot_i = 0;
        while slot_i < P0_SLOTS {
            let p0 = self.pipe_p0[slot_i];
            if p0.valid {
                let pa_m =
                    lq_support::pure::cam_violation_match(&self.paddr_cam.cam_keys, p0.key);
                let msk_m =
                    lq_support::pure::cam_overlap_match(&self.mask_cam.cam_keys, p0.byte_present);
                let mut e_i = 0;
                while e_i < RAW_SZ {
                    let e = self.entries[e_i];
                    if e.allocated {
                        let byp = lq_support::pure::mask_get(p0.bypass_mask, e_i);
                        let cam_hit = lq_support::pure::mask_get(p0.need_check, e_i)
                            && lq_support::pure::mask_get(pa_m, e_i)
                            && lq_support::pure::mask_get(msk_m, e_i);
                        let intra_uop_ok = !(e.vsq_ref_valid && e.vsq_ref == p0.vsq_id);
                        if (byp || cam_hit) && intra_uop_ok {
                            let cur = next_p1[p0.tid];
                            let better = if !cur.valid {
                                true
                            } else if types::pure::is_before(
                                e.rob_idx,
                                cur.load_rob_idx,
                                self.rob_id_w,
                            ) {
                                true
                            } else {
                                e.rob_idx == cur.load_rob_idx && e.uop_idx < cur.load_uop_idx
                            };
                            if better {
                                next_p1[p0.tid] = RawNukeOut {
                                    valid: true,
                                    tid: e.tid,
                                    load_rob_idx: e.rob_idx,
                                    load_uop_idx: e.uop_idx,
                                    load_sre_id: e.sre_id,
                                    load_pc: e.pc,
                                    store_vsq_id: p0.vsq_id,
                                };
                            }
                        }
                    }
                    e_i += 1;
                }
            }
            slot_i += 1;
        }
        self.pipe_p1 = next_p1;
        self.pipe_p1_sta_valid = self.pipe_p0_sta_valid;
        self.pipe_p1_def_valid = self.pipe_p0_def_valid;

        // Step 3: Evaluate register requests (prealloc FreeList + same-pass bypass inputs).
        let reg_opt = self.pending_reg.try_consume();
        let mut reg_alloc_ids = [RAW_ALLOC_NONE; LOAD_PORTS];
        if let Some(reg) = reg_opt {
            vis = reg.visibility_frontier;
            self.last_vis_frontier = vis;
            let mut r_idx = 0;
            while r_idx < reg.len {
                let req = reg.reqs[r_idx];
                if req.valid {
                    assert!(req.tid < NT, "RAW::register req.tid out of range");
                    assert!(req.slot < LOAD_PORTS, "RAW::register req.slot out of range");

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

                    let need_enqueue =
                        types::pure::is_before(vis[req.tid], req.sq_snap, self.vsq_id_w)
                            && !same_cycle_cancel;

                    let mut out_alloc_id = RAW_ALLOC_NONE;
                    let mut nacked = false;

                    if need_enqueue {
                        if lq_support::pure::fl_can_allocate(
                            &self.free_list,
                            0,
                            alloc_confirmed,
                            true,
                            LOAD_PORTS,
                        ) {
                            let slot_id = lq_support::pure::fl_allocate_slot(
                                &self.free_list,
                                0,
                                alloc_confirmed,
                            );
                            alloc_confirmed += 1;
                            out_alloc_id = slot_id as u32;
                            reg_alloc_ids[r_idx] = out_alloc_id;

                            assert!(
                                !self.entries[slot_id].allocated,
                                "RAW: FreeList returned already-allocated slot"
                            );
                            self.entries[slot_id] = RawEntry {
                                allocated: true,
                                tid: req.tid,
                                rob_idx: req.rob_idx,
                                uop_idx: req.uop_idx,
                                lq_idx: req.lq_idx,
                                sq_snap: req.sq_snap,
                                lrq_idx: req.lrq_idx,
                                vsq_ref_valid: req.vsq_ref_valid,
                                vsq_ref: req.vsq_ref,
                                sre_id: req.sre_id,
                                pc: req.pc,
                                datavalid: true,
                            };

                            let raw_key = lq_support::pure::gen_partial_paddr_raw(req.paddr);
                            pa_writes[cam_write_len] = CamWriteReq {
                                valid: true,
                                entry_id: slot_id,
                                key: raw_key as u64,
                            };
                            msk_writes[cam_write_len] = CamWriteReq {
                                valid: true,
                                entry_id: slot_id,
                                key: req.byte_present,
                            };
                            cam_write_len += 1;
                        } else {
                            nacked = true;
                        }
                    }

                    self.resp_buf[req.slot] = RawResp {
                        valid: true,
                        alloc_id: out_alloc_id,
                        nacked,
                    };
                }
                r_idx += 1;
            }
        }

        // Step 4: Latch new store_addr_writeback into P0 (with same-pass bypass, §3.3 #1).
        let mut next_p0 = [RAW_P0_SLOT_EMPTY; P0_SLOTS];
        let mut next_p0_sta = false;
        let mut next_p0_def = false;
        if let Some(wb) = self.pending_wb.try_consume() {
            let mut s_i = 0;
            while s_i < wb.len {
                let st = wb.stores[s_i];
                if st.valid {
                    assert!(st.tid < NT, "RAW::store_addr_writeback tid out of range");
                    if st.channel == RAW_CHAN_STA {
                        next_p0_sta = true;
                    } else {
                        next_p0_def = true;
                    }
                    let s_key = lq_support::pure::gen_partial_paddr_raw(st.paddr);
                    let s_line = (s_key >> 2) & ((1u32 << 22) - 1);

                    let mut need_check = ENTRY_MASK_EMPTY;
                    let mut bypass_mask = ENTRY_MASK_EMPTY;

                    // Committed entries (excluding newly registered slots handled by bypass).
                    let mut e_i = 0;
                    while e_i < RAW_SZ {
                        let e = self.entries[e_i];
                        if e.allocated
                            && e.tid == st.tid
                            && !lq_support::pure::mask_get(revoking_mask, e_i)
                            && types::pure::is_after(e.sq_snap, st.vsq_id, self.vsq_id_w)
                        {
                            need_check = lq_support::pure::mask_set(need_check, e_i);
                        }
                        e_i += 1;
                    }

                    // Same-pass bypass against freshly registered requests (RAW §3.3 #1).
                    if let Some(reg) = reg_opt {
                        let mut r_idx = 0;
                        while r_idx < reg.len {
                            let aid = reg_alloc_ids[r_idx];
                            if aid != RAW_ALLOC_NONE {
                                let req = reg.reqs[r_idx];
                                let r_key = lq_support::pure::gen_partial_paddr_raw(req.paddr);
                                let r_line = (r_key >> 2) & ((1u32 << 22) - 1);
                                if req.tid == st.tid
                                    && types::pure::is_after(req.sq_snap, st.vsq_id, self.vsq_id_w)
                                    && r_line == s_line
                                    && (st.byte_present & req.byte_present) != 0
                                {
                                    bypass_mask =
                                        lq_support::pure::mask_set(bypass_mask, aid as usize);
                                }
                            }
                            r_idx += 1;
                        }
                    }

                    next_p0[s_i] = RawP0Slot {
                        valid: true,
                        tid: st.tid,
                        vsq_id: st.vsq_id,
                        key: s_key,
                        byte_present: st.byte_present,
                        need_check,
                        bypass_mask,
                    };
                }
                s_i += 1;
            }
        }
        self.pipe_p0 = next_p0;
        self.pipe_p0_sta_valid = next_p0_sta;
        self.pipe_p0_def_valid = next_p0_def;

        // Step 5: Revoke & visibility-frontier release (§3.2 #1, #3).
        if let Some(rv) = rv_opt {
            let mut k = 0;
            while k < rv.len {
                let item = rv.items[k];
                let eid = item.entry_id;
                if self.entries[eid].allocated {
                    assert!(
                        self.entries[eid].tid == item.tid,
                        "RAW::revoke element.tid != entry.tid"
                    );
                    self.entries[eid].allocated = false;
                    free_mask = lq_support::pure::mask_set(free_mask, eid);
                }
                k += 1;
            }
        }

        let mut i = 0;
        while i < RAW_SZ {
            let e = self.entries[i];
            if e.allocated
                && types::pure::is_not_before(vis[e.tid], e.sq_snap, self.vsq_id_w)
            {
                self.entries[i].allocated = false;
                free_mask = lq_support::pure::mask_set(free_mask, i);
            }
            i += 1;
        }

        // Step 6: Commit FreeList and delayed-write CAMs (delay = 2).
        lq_support::pure::fl_commit_step(&mut self.free_list, alloc_confirmed, free_mask, LOAD_PORTS);
        lq_support::pure::cam_commit_writes(
            &mut self.paddr_cam,
            &pa_writes,
            cam_write_len,
            RAW_W_DELAY,
        );
        lq_support::pure::cam_commit_writes(
            &mut self.mask_cam,
            &msk_writes,
            cam_write_len,
            RAW_W_DELAY,
        );
    }
}
