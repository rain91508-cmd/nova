//! LSQv2_LoadQueueRAW (RAW) — banked registration-based store-to-load violation detector
//! (`docs/spec/block/LSQv2_LoadQueueRAW_SubBlock_Spec.md`).
//!
//! Partitioned into `RAW_BANKS = 4` banks (depth `RAW_SZ / 4` per bank, `RAW_BANK_PORTS = 2`
//! query ports per bank, depth-`P0_SLOTS` per-bank `query_queue`), 24-bit folded PA CAM
//! (`num_w_delay = 2`), 8-bit chunk-summary mask CAM (`num_w_delay = 2`), per-channel
//! `settle_group[2]` FIFOs (depth `RAW_SETTLE_GROUP_DEPTH = 8`, zero-head pulse-before-overwrite),
//! and an 8-wide P0->P1->P2->P3 pipeline with FF-boundary logical-death bitmap and fused W3
//! `disposition_return`.

use crate::cl::lsq_v2::config::{
    LOAD_PORTS, P0_SLOTS, RAW_BANKS, RAW_BANK_PORTS, RAW_SETTLE_GROUP_DEPTH, RAW_W_DELAY,
};
use crate::cl::lsq_v2::lq_support::{
    self, CamState, CamWriteReq, EntryMask, FreeListState, CAM_WRITE_REQ_EMPTY, ENTRY_MASK_EMPTY,
};
use crate::cl::lsq_v2::types;
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Next, Pending};

pub const RAW_ALLOC_NONE: u32 = u32::MAX;
pub const RAW_CHAN_STA: u8 = 0;
pub const RAW_CHAN_DEFERRED: u8 = 1;
pub const RAW_BANK_MAX_CAP: usize = 32;
pub const RAW_PIPE_WIDTH: usize = RAW_BANKS * RAW_BANK_PORTS; // 8

const RAW_BANK_FL_BOOT: FreeListState<RAW_BANK_MAX_CAP> = FreeListState {
    list: [0; RAW_BANK_MAX_CAP],
    head: 0,
    tail: 0,
    count: 0,
    reg_count: 0,
    free_mask: ENTRY_MASK_EMPTY,
    allocated: ENTRY_MASK_EMPTY,
    boot: true,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RawEntry {
    pub allocated: bool,
    /// True while registering pass still holds bare `alloc_id` (LSQ-59, RAW §2/§3.2 #4).
    pub awaiting_disposition: bool,
    /// True once slot has been queued into its bank FreeList pending-free mask.
    pub free_queued: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub lq_idx: u32,
    pub sq_snap: u32,
    pub lrq_idx: usize,
    pub vsq_ref_valid: bool,
    pub vsq_ref: u32,
    pub sre_id: u32,
    /// Compatibility mirror for Parent W7 until DEV3-S10/S13 resolves `load_pc` from ROB.
    pub pc: u64,
}

pub const RAW_ENTRY_EMPTY: RawEntry = RawEntry {
    allocated: false,
    awaiting_disposition: false,
    free_queued: false,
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

/// Store-side RAW query slot (RAW §1.1: no store `rob_idx`, keyed by `vsq_id`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RawStoreSlot {
    pub valid: bool,
    pub tid: usize,
    pub vsq_id: u32,
    pub paddr: u64,
    pub byte_present: u64,
    /// `RAW_CHAN_STA` (site 1) or `RAW_CHAN_DEFERRED` (site 3).
    pub channel: u8,
}

pub const RAW_STORE_SLOT_EMPTY: RawStoreSlot = RawStoreSlot {
    valid: false,
    tid: 0,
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

/// Fused W3 `disposition_return` item (LSQ-59, RAW §1.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RawDispositionItem {
    pub tid: usize,
    pub entry_id: usize,
    pub is_revoke: bool,
}

pub const RAW_DISPOSITION_ITEM_EMPTY: RawDispositionItem = RawDispositionItem {
    tid: 0,
    entry_id: 0,
    is_revoke: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RawDispositionReq {
    pub len: usize,
    pub items: [RawDispositionItem; LOAD_PORTS],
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

/// Registered P0 / query-queue contributor slot (bank-local, 8-bit chunk summary mask).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RawP0Slot {
    pub valid: bool,
    pub bank: usize,
    pub tid: usize,
    pub vsq_id: u32,
    pub key: u32,
    pub summary_mask: u8,
    pub channel: u8,
    pub group_idx: u8,
    pub need_check: EntryMask,
    pub bypass_mask: EntryMask,
}

pub const RAW_P0_SLOT_EMPTY: RawP0Slot = RawP0Slot {
    valid: false,
    bank: 0,
    tid: 0,
    vsq_id: 0,
    key: 0,
    summary_mask: 0,
    channel: RAW_CHAN_STA,
    group_idx: 0,
    need_check: ENTRY_MASK_EMPTY,
    bypass_mask: ENTRY_MASK_EMPTY,
};

/// 5-bit contributor settle-group tracking carried through P1 -> P2 -> P3 (RAW §2/§3.3 #6).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RawContribMeta {
    pub valid: bool,
    pub channel: u8,
    pub group_idx: u8,
}

pub const RAW_CONTRIB_META_EMPTY: RawContribMeta = RawContribMeta {
    valid: false,
    channel: RAW_CHAN_STA,
    group_idx: 0,
};

/// One entry in `settle_group[channel]` FIFO (depth 8, RAW §2/§3.3 #6).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RawSettleGroup {
    pub valid: bool,
    pub remaining: u8,
}

pub const RAW_SETTLE_GROUP_EMPTY: RawSettleGroup = RawSettleGroup {
    valid: false,
    remaining: 0,
};

/// Per-thread nuke payload carried through P1 -> P2 -> P3 (`nuke_out[tid]`, RAW §1.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct RawNukeOut {
    pub valid: bool,
    pub tid: usize,
    pub load_rob_idx: u32,
    pub load_uop_idx: u8,
    /// Producer-computed inclusive vector restart boundary (LSQ-98, ADR-0014).
    pub boundary_rob_idx: u32,
    pub load_sre_id: u32,
    pub load_pc: u64,
    pub store_vsq_id: u32,
}

pub const RAW_NUKE_OUT_EMPTY: RawNukeOut = RawNukeOut {
    valid: false,
    tid: 0,
    load_rob_idx: 0,
    load_uop_idx: 0,
    boundary_rob_idx: 0,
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
    #[state(default = [RAW_BANK_FL_BOOT; RAW_BANKS])]
    pub bank_free_lists: [FreeListState<RAW_BANK_MAX_CAP>; RAW_BANKS],
    #[state(default = CamState {
        read_keys: [0; RAW_SZ],
        cam_keys: [0; RAW_SZ],
        delay_buf: [CAM_WRITE_REQ_EMPTY; LOAD_PORTS],
        delay_len: 0,
    })]
    pub paddr_cam: CamState<RAW_SZ, LOAD_PORTS>,
    /// 8-bit chunk-summary mask CAM (LSQ-63, RAW §0/§2).
    #[state(default = CamState {
        read_keys: [0; RAW_SZ],
        cam_keys: [0; RAW_SZ],
        delay_buf: [CAM_WRITE_REQ_EMPTY; LOAD_PORTS],
        delay_len: 0,
    })]
    pub mask_cam: CamState<RAW_SZ, LOAD_PORTS>,

    // Per-bank query FIFO (depth P0_SLOTS = 4 per bank, LSQ-23).
    #[state(default = [[RAW_P0_SLOT_EMPTY; P0_SLOTS]; RAW_BANKS])]
    pub query_queue: [[RawP0Slot; P0_SLOTS]; RAW_BANKS],
    #[state(default = [0; RAW_BANKS])]
    pub qq_head: [usize; RAW_BANKS],
    #[state(default = [0; RAW_BANKS])]
    pub qq_tail: [usize; RAW_BANKS],
    #[state(default = [0; RAW_BANKS])]
    pub qq_count: [usize; RAW_BANKS],

    // Per-channel settle-group FIFOs (depth 8, LSQ-23/LSQ-79/LSQ-84).
    #[state(default = [[RAW_SETTLE_GROUP_EMPTY; RAW_SETTLE_GROUP_DEPTH]; 2])]
    pub settle_group: [[RawSettleGroup; RAW_SETTLE_GROUP_DEPTH]; 2],
    #[state(default = [0; 2])]
    pub sg_head: [usize; 2],
    #[state(default = [0; 2])]
    pub sg_tail: [usize; 2],
    #[state(default = [0; 2])]
    pub sg_count: [usize; 2],

    // 8-wide detection pipeline (P0 -> P1 -> P2 -> P3 fire at N+3).
    #[state(default = [RAW_P0_SLOT_EMPTY; RAW_PIPE_WIDTH])]
    pub pipe_p0: [RawP0Slot; RAW_PIPE_WIDTH],
    #[state(default = [RAW_NUKE_OUT_EMPTY; NT])]
    pub pipe_p1: [RawNukeOut; NT],
    #[state(default = [RAW_CONTRIB_META_EMPTY; RAW_PIPE_WIDTH])]
    pub pipe_p1_meta: [RawContribMeta; RAW_PIPE_WIDTH],
    #[state(default = [RAW_NUKE_OUT_EMPTY; NT])]
    pub pipe_p2: [RawNukeOut; NT],
    #[state(default = [RAW_CONTRIB_META_EMPTY; RAW_PIPE_WIDTH])]
    pub pipe_p2_meta: [RawContribMeta; RAW_PIPE_WIDTH],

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
    #[state(default = [0; NT])]
    pub state_rob_head: [u32; NT],
    /// Accept bitmask of the most recent `store_addr_writeback` call (bit `i` = slot `i` accepted).
    #[state(default = 0)]
    pub last_wb_accept_mask: u8,
    /// Enables strict `awaiting_disposition` hold before physical FreeList return (LSQ-59).
    #[state(default = false)]
    pub disposition_wait_enable: bool,

    #[pending]
    pending_reg: Pending<RawRegisterReq<NT>>,
    #[pending]
    pending_wb: Pending<RawStoreWritebackReq>,
    #[pending]
    pending_disp: Pending<RawDispositionReq>,
    #[pending]
    pending_squash: Pending<RawSquashReq>,
    #[pending]
    pending_frontier: Pending<RawFrontierTick<NT>>,
    #[pending]
    pending_rob_head: Pending<[u32; NT]>,

    #[caller]
    pub out_p3: Caller<RawP3Output<NT>, ()>,

    pub vsq_id_w: u32,
    pub rob_id_w: u32,
}

impl<const RAW_SZ: usize, const NT: usize> LoadQueueRawCL<RAW_SZ, NT> {
    pub fn construct(vsq_id_w: u32, rob_id_w: u32) -> Self {
        assert!(
            RAW_SZ % RAW_BANKS == 0 && RAW_SZ / RAW_BANKS <= RAW_BANK_MAX_CAP,
            "RAW: RAW_SZ must divide evenly by RAW_BANKS and fit bank cap"
        );
        let mut s = Self::cl_new(vsq_id_w, rob_id_w);
        let bd = RAW_SZ / RAW_BANKS;
        let mut b = 0;
        while b < RAW_BANKS {
            lq_support::pure::fl_ensure_init_depth(&mut s.bank_free_lists[b], bd);
            b += 1;
        }
        s
    }

    pub fn construct_with_disposition(vsq_id_w: u32, rob_id_w: u32) -> Self {
        let mut s = Self::construct(vsq_id_w, rob_id_w);
        s.disposition_wait_enable = true;
        s
    }
}

#[cl_impl]
impl<const RAW_SZ: usize, const NT: usize> LoadQueueRawCL<RAW_SZ, NT> {
    fn bank_depth(&self) -> usize {
        RAW_SZ / RAW_BANKS
    }

    fn bank_of_key(&self, raw_key: u32) -> usize {
        // Bank select uses key[23:2] (line bits), never key[1:0] (RAW §0, LSQ-23).
        ((raw_key.wrapping_shr(2)) as usize) & (RAW_BANKS - 1)
    }

    fn channel_has_group_space(&self, ch: usize) -> bool {
        if self.sg_count[ch] < RAW_SETTLE_GROUP_DEPTH {
            return true;
        }
        // Zero-head replacement (LSQ-79, LSQ-84): a committed-zero head retiring this cycle funds a push.
        let head = self.sg_head[ch];
        self.settle_group[ch][head].valid && self.settle_group[ch][head].remaining == 0
    }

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

    /// Combinational preview of which slots in `req` will be accepted (bank queue & settle group space).
    #[callee]
    pub fn peek_wb_accept_mask(&self, req: RawStoreWritebackReq) -> u8 {
        let mut mask = 0u8;
        let mut q_rem = [0usize; RAW_BANKS];
        let mut b = 0;
        while b < RAW_BANKS {
            q_rem[b] = if self.qq_count[b] < P0_SLOTS { P0_SLOTS - self.qq_count[b] } else { 0 };
            b += 1;
        }
        let ch_ok = [
            self.channel_has_group_space(0),
            self.channel_has_group_space(1),
        ];
        let mut i = 0;
        while i < req.len && i < P0_SLOTS {
            let st = req.stores[i];
            if st.valid {
                let ch = if st.channel == RAW_CHAN_STA { 0 } else { 1 };
                let s_key = lq_support::pure::gen_partial_paddr_raw(st.paddr);
                let bank = self.bank_of_key(s_key);
                if ch_ok[ch] && q_rem[bank] > 0 {
                    mask |= 1u8.wrapping_shl(i as u32);
                    q_rem[bank] = q_rem[bank].wrapping_sub(1);
                }
            }
            i += 1;
        }
        mask
    }

    /// Fused W3 `disposition_return` (LSQ-59, RAW §1.1).
    #[callee]
    pub fn disposition_return(&mut self, req: RawDispositionReq) {
        assert!(req.len <= LOAD_PORTS, "RAW::disposition_return len exceeds LOAD_PORTS");
        self.pending_disp.set(req);
    }

    /// Compatibility wrapper for `revoke` (maps to `disposition_return` with `is_revoke = true`).
    #[callee]
    pub fn revoke(&mut self, req: RawRevokeReq) {
        assert!(req.len <= LOAD_PORTS, "RAW::revoke len exceeds LOAD_PORTS");
        let mut items = [RAW_DISPOSITION_ITEM_EMPTY; LOAD_PORTS];
        let mut i = 0;
        while i < req.len {
            items[i] = RawDispositionItem {
                tid: req.items[i].tid,
                entry_id: req.items[i].entry_id,
                is_revoke: true,
            };
            i += 1;
        }
        self.pending_disp.set(RawDispositionReq { len: req.len, items });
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

    #[callee]
    pub fn set_rob_head(&mut self, head: [u32; NT]) {
        self.pending_rob_head.set(head);
    }

    // ---- Combinational reads (RAW §1.2, §1.4) ----

    #[callee]
    pub fn read_resp(&self, slot: usize) -> RawResp {
        assert!(slot < LOAD_PORTS, "RAW::read_resp slot out of range");
        self.resp_buf[slot]
    }

    #[callee]
    pub fn wb_accept_mask(&self) -> u8 {
        self.last_wb_accept_mask
    }

    #[callee]
    pub fn raw_bank_full(&self, bank: usize) -> bool {
        assert!(bank < RAW_BANKS, "RAW::raw_bank_full bank out of range");
        !lq_support::pure::fl_can_allocate_depth(
            &self.bank_free_lists[bank],
            self.bank_depth(),
            0,
            0,
            true,
            LOAD_PORTS,
        )
    }

    #[callee]
    pub fn raw_full(&self) -> bool {
        let bd = self.bank_depth();
        let mut b = 0;
        while b < RAW_BANKS {
            if lq_support::pure::fl_can_allocate_depth(
                &self.bank_free_lists[b],
                bd,
                0,
                0,
                true,
                LOAD_PORTS,
            ) {
                return false;
            }
            b += 1;
        }
        true
    }

    #[callee]
    pub fn free_count_bank(&self, bank: usize) -> usize {
        assert!(bank < RAW_BANKS, "RAW::free_count_bank bank out of range");
        lq_support::pure::fl_free_count_depth(&self.bank_free_lists[bank], self.bank_depth())
    }

    #[callee]
    pub fn free_count(&self) -> usize {
        let bd = self.bank_depth();
        let mut sum = 0usize;
        let mut b = 0;
        while b < RAW_BANKS {
            sum = sum.wrapping_add(lq_support::pure::fl_free_count_depth(
                &self.bank_free_lists[b],
                bd,
            ));
            b += 1;
        }
        sum
    }

    // ---- ONCE: emit P3 output (nuke_out[tid] + zero-head channel settle pulses) ----

    #[once]
    pub fn up_emit(&mut self) {
        let sta_head = self.sg_head[0];
        let def_head = self.sg_head[1];
        let sta_pulse = self.sg_count[0] > 0
            && self.settle_group[0][sta_head].valid
            && self.settle_group[0][sta_head].remaining == 0;
        let def_pulse = self.sg_count[1] > 0
            && self.settle_group[1][def_head].valid
            && self.settle_group[1][def_head].remaining == 0;
        let p3 = RawP3Output {
            nuke: self.pipe_p2,
            settle_sta_pulse: sta_pulse,
            settle_deferred_pulse: def_pulse,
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
            assert!(
                self.out_p3.try_call(p3).is_some(),
                "DEV2-S3 exactly-once: out_p3 refused a payload (callee capacity below producer rate)"
            );
        }
    }

    // ---- COMMIT: banked P0->P1->P2->P3 + settle_group + register + squash + FF death bitmap ----

    #[commit]
    pub fn commit_state(&mut self) {
        let bd = self.bank_depth();
        let mut b_init = 0;
        while b_init < RAW_BANKS {
            lq_support::pure::fl_ensure_init_depth(&mut self.bank_free_lists[b_init], bd);
            b_init += 1;
        }

        if let Some(rh) = self.pending_rob_head.try_consume() {
            self.state_rob_head = rh;
        }

        let mut bank_free_masks = [ENTRY_MASK_EMPTY; RAW_BANKS];
        let mut bank_alloc_cnt = [0usize; RAW_BANKS];
        let mut cam_writes_pa = [CAM_WRITE_REQ_EMPTY; LOAD_PORTS];
        let mut cam_writes_msk = [CAM_WRITE_REQ_EMPTY; LOAD_PORTS];
        let mut cam_write_len = 0usize;
        let mut newborn_mask = ENTRY_MASK_EMPTY;
        let mut death_mask = ENTRY_MASK_EMPTY;

        let mut s = 0;
        while s < LOAD_PORTS {
            self.resp_buf[s] = RAW_RESP_EMPTY;
            s += 1;
        }
        self.last_wb_accept_mask = 0;

        let mut vis = self.last_vis_frontier;
        if let Some(ft) = self.pending_frontier.try_consume() {
            vis = ft.visibility_frontier;
            self.last_vis_frontier = vis;
        }

        // Step 0: Zero-head settle_group retire (pulse already emitted in up_emit above;
        // pop committed-zero head BEFORE any new group overwrites its physical slot, LSQ-79/84).
        let mut ch_ret = 0usize;
        while ch_ret < 2 {
            if self.sg_count[ch_ret] > 0 {
                let h = self.sg_head[ch_ret];
                if self.settle_group[ch_ret][h].valid
                    && self.settle_group[ch_ret][h].remaining == 0
                {
                    self.settle_group[ch_ret][h] = RAW_SETTLE_GROUP_EMPTY;
                    self.sg_head[ch_ret] = (h + 1) % RAW_SETTLE_GROUP_DEPTH;
                    self.sg_count[ch_ret] = self.sg_count[ch_ret].wrapping_sub(1);
                }
            }
            ch_ret += 1;
        }

        // Step 1: Squash mark on entries AND in-pipe annulment of p1/p2 (RAW §3.2 #2, DEV2-S10).
        let sq_opt = self.pending_squash.try_consume();
        if let Some(sq) = sq_opt {
            let mut i = 0;
            while i < RAW_SZ {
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
                        death_mask = lq_support::pure::mask_set(death_mask, i);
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

        // Build willRevoke mask for queue-entry snapshot (RAW §3.3 #1).
        // NOTE: Revoke NEVER annuls pipe_p1 or pipe_p2 (DEV2-S10 Grill 8, RAW §3.2 #3).
        let mut revoking_mask = ENTRY_MASK_EMPTY;
        let disp_opt = self.pending_disp.try_consume();
        if let Some(disp) = disp_opt {
            let mut k = 0;
            while k < disp.len {
                let item = disp.items[k];
                assert!(item.entry_id < RAW_SZ, "RAW::disposition_return entry_id out of range");
                if item.is_revoke {
                    revoking_mask = lq_support::pure::mask_set(revoking_mask, item.entry_id);
                }
                k += 1;
            }
        }

        // Step 2: Advance 8-wide pipeline P1 -> P2 (and finish P1->P2 contributors in settle_group
        // via 1-hot group popcount so remaining==0 is committed for next cycle's up_emit), then P0 -> P1.
        self.pipe_p2 = self.pipe_p1;
        self.pipe_p2_meta = self.pipe_p1_meta;

        // 1-hot group popcount decrement over all 8 contributors entering P2 (ready for P3 emit next cycle).
        let mut ch_d = 0usize;
        while ch_d < 2 {
            let mut g = 0usize;
            while g < RAW_SETTLE_GROUP_DEPTH {
                if self.settle_group[ch_d][g].valid {
                    let mut dec = 0u8;
                    let mut ci = 0usize;
                    while ci < RAW_PIPE_WIDTH {
                        let m = self.pipe_p2_meta[ci];
                        if m.valid && (m.channel as usize) == ch_d && (m.group_idx as usize) == g {
                            dec = dec.wrapping_add(1);
                        }
                        ci += 1;
                    }
                    if dec > 0 {
                        assert!(
                            self.settle_group[ch_d][g].remaining >= dec,
                            "RAW settle_group remaining underflow"
                        );
                        self.settle_group[ch_d][g].remaining =
                            self.settle_group[ch_d][g].remaining.wrapping_sub(dec);
                    }
                }
                g += 1;
            }
            ch_d += 1;
        }

        // P0 -> P1: bank-local CAM match (24b PA kind 1 + 8b chunk summary) + bypass + intra-uop guard.
        let mut next_p1 = [RAW_NUKE_OUT_EMPTY; NT];
        let mut next_p1_meta = [RAW_CONTRIB_META_EMPTY; RAW_PIPE_WIDTH];
        let mut slot_i = 0;
        while slot_i < RAW_PIPE_WIDTH {
            let p0 = self.pipe_p0[slot_i];
            if p0.valid {
                next_p1_meta[slot_i] = RawContribMeta {
                    valid: true,
                    channel: p0.channel,
                    group_idx: p0.group_idx,
                };
                let b_start = p0.bank * bd;
                let b_end = b_start + bd;
                let pa_m =
                    lq_support::pure::cam_violation_match(&self.paddr_cam.cam_keys, p0.key);
                let msk_m = lq_support::pure::cam_overlap_match(
                    &self.mask_cam.cam_keys,
                    p0.summary_mask as u64,
                );
                let mut e_i = b_start;
                while e_i < b_end {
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
                                    boundary_rob_idx: lq_support::pure::compute_vec_restart_boundary(
                                        self.state_rob_head[e.tid],
                                        e.rob_idx,
                                        e.uop_idx,
                                        self.rob_id_w,
                                    ),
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
        self.pipe_p1_meta = next_p1_meta;

        // Step 3: Evaluate banked register requests (prealloc BankFreeList + newborn snapshot mask).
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
                        let raw_key = lq_support::pure::gen_partial_paddr_raw(req.paddr);
                        let bank = self.bank_of_key(raw_key);
                        let prior = bank_alloc_cnt[bank];
                        if lq_support::pure::fl_can_allocate_depth(
                            &self.bank_free_lists[bank],
                            bd,
                            0,
                            prior,
                            true,
                            LOAD_PORTS,
                        ) {
                            let local_slot = lq_support::pure::fl_allocate_slot_depth(
                                &self.bank_free_lists[bank],
                                bd,
                                0,
                                prior,
                            );
                            bank_alloc_cnt[bank] = prior.wrapping_add(1);
                            let global_slot = bank * bd + local_slot;
                            out_alloc_id = global_slot as u32;
                            reg_alloc_ids[r_idx] = out_alloc_id;
                            newborn_mask = lq_support::pure::mask_set(newborn_mask, global_slot);

                            assert!(
                                !self.entries[global_slot].allocated,
                                "RAW: BankFreeList returned already-allocated slot"
                            );
                            self.entries[global_slot] = RawEntry {
                                allocated: true,
                                awaiting_disposition: self.disposition_wait_enable,
                                free_queued: false,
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
                            };

                            cam_writes_pa[cam_write_len] = CamWriteReq {
                                valid: true,
                                entry_id: global_slot,
                                key: raw_key as u64,
                            };
                            cam_writes_msk[cam_write_len] = CamWriteReq {
                                valid: true,
                                entry_id: global_slot,
                                key: lq_support::pure::chunk_summary_8(req.byte_present) as u64,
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

        // Step 4: Accept store_addr_writeback into bank query_queue[bank] + settle_group[ch],
        // then dequeue up to RAW_BANK_PORTS (2) per bank into 8-wide pipe_p0.
        if let Some(wb) = self.pending_wb.try_consume() {
            let mut ch_members = [0u8; 2];
            let mut ch_gidx = [0usize; 2];
            let mut ch_allocated = [false; 2];
            let mut acc_mask = 0u8;

            // Check per-channel settle_group space (assert nonzero head never funds push).
            let mut ch_can_push = [false; 2];
            let mut c = 0usize;
            while c < 2 {
                if self.sg_count[c] < RAW_SETTLE_GROUP_DEPTH {
                    ch_can_push[c] = true;
                } else {
                    let h = self.sg_head[c];
                    assert!(
                        !(self.settle_group[c][h].valid && self.settle_group[c][h].remaining == 0),
                        "RAW: committed-zero head should have retired in Step 0"
                    );
                    ch_can_push[c] = false;
                }
                c += 1;
            }

            let mut s_i = 0;
            while s_i < wb.len && s_i < P0_SLOTS {
                let st = wb.stores[s_i];
                if st.valid {
                    assert!(st.tid < NT, "RAW::store_addr_writeback tid out of range");
                    let ch = if st.channel == RAW_CHAN_STA { 0 } else { 1 };
                    let s_key = lq_support::pure::gen_partial_paddr_raw(st.paddr);
                    let bank = self.bank_of_key(s_key);
                    if ch_can_push[ch] && self.qq_count[bank] < P0_SLOTS {
                        if !ch_allocated[ch] {
                            let t_idx = self.sg_tail[ch];
                            ch_gidx[ch] = t_idx;
                            ch_allocated[ch] = true;
                        }
                        let gidx = ch_gidx[ch];
                        ch_members[ch] = ch_members[ch].wrapping_add(1);
                        acc_mask |= 1u8.wrapping_shl(s_i as u32);

                        let s_line = s_key.wrapping_shr(2) & 0x003F_FFFF;
                        let s_sum = lq_support::pure::chunk_summary_8(st.byte_present);
                        let b_start = bank * bd;
                        let b_end = b_start + bd;

                        let mut need_check = ENTRY_MASK_EMPTY;
                        let mut bypass_mask = ENTRY_MASK_EMPTY;

                        // Bank-local snapshot over committed entries (excluding newborn_mask & revoking_mask).
                        let mut e_i = b_start;
                        while e_i < b_end {
                            let e = self.entries[e_i];
                            if e.allocated
                                && !lq_support::pure::mask_get(newborn_mask, e_i)
                                && e.tid == st.tid
                                && !lq_support::pure::mask_get(revoking_mask, e_i)
                                && types::pure::is_after(e.sq_snap, st.vsq_id, self.vsq_id_w)
                            {
                                need_check = lq_support::pure::mask_set(need_check, e_i);
                            }
                            e_i += 1;
                        }

                        // Same-pass bypass against freshly registered requests in this bank (RAW §3.3 #1).
                        if let Some(reg) = reg_opt {
                            let mut r_idx = 0;
                            while r_idx < reg.len {
                                let aid = reg_alloc_ids[r_idx];
                                if aid != RAW_ALLOC_NONE {
                                    let req = reg.reqs[r_idx];
                                    let r_key = lq_support::pure::gen_partial_paddr_raw(req.paddr);
                                    let r_line = r_key.wrapping_shr(2) & 0x003F_FFFF;
                                    let r_sum = lq_support::pure::chunk_summary_8(req.byte_present);
                                    if req.tid == st.tid
                                        && types::pure::is_after(req.sq_snap, st.vsq_id, self.vsq_id_w)
                                        && r_line == s_line
                                        && (s_sum & r_sum) != 0
                                    {
                                        bypass_mask =
                                            lq_support::pure::mask_set(bypass_mask, aid as usize);
                                    }
                                }
                                r_idx += 1;
                            }
                        }

                        let q_t = self.qq_tail[bank];
                        self.query_queue[bank][q_t] = RawP0Slot {
                            valid: true,
                            bank,
                            tid: st.tid,
                            vsq_id: st.vsq_id,
                            key: s_key,
                            summary_mask: s_sum,
                            channel: st.channel,
                            group_idx: gidx as u8,
                            need_check,
                            bypass_mask,
                        };
                        self.qq_tail[bank] = (q_t + 1) % P0_SLOTS;
                        self.qq_count[bank] = self.qq_count[bank].wrapping_add(1);
                    }
                }
                s_i += 1;
            }

            // Finalize allocated settle groups for this cycle.
            let mut cf = 0usize;
            while cf < 2 {
                if ch_allocated[cf] {
                    let t_idx = ch_gidx[cf];
                    self.settle_group[cf][t_idx] = RawSettleGroup {
                        valid: true,
                        remaining: ch_members[cf],
                    };
                    self.sg_tail[cf] = (t_idx + 1) % RAW_SETTLE_GROUP_DEPTH;
                    self.sg_count[cf] = self.sg_count[cf].wrapping_add(1);
                }
                cf += 1;
            }
            self.last_wb_accept_mask = acc_mask;
        }

        // Dequeue up to RAW_BANK_PORTS (2) per bank into 8-wide pipe_p0.
        let mut next_p0 = [RAW_P0_SLOT_EMPTY; RAW_PIPE_WIDTH];
        let mut p0_w = 0usize;
        let mut bank_dq = 0usize;
        while bank_dq < RAW_BANKS {
            let mut taken = 0usize;
            while taken < RAW_BANK_PORTS && self.qq_count[bank_dq] > 0 {
                let qh = self.qq_head[bank_dq];
                next_p0[p0_w] = self.query_queue[bank_dq][qh];
                self.query_queue[bank_dq][qh] = RAW_P0_SLOT_EMPTY;
                self.qq_head[bank_dq] = (qh + 1) % P0_SLOTS;
                self.qq_count[bank_dq] = self.qq_count[bank_dq].wrapping_sub(1);
                p0_w += 1;
                taken += 1;
            }
            bank_dq += 1;
        }
        self.pipe_p0 = next_p0;

        // Step 5: Fused W3 disposition_return + visibility-frontier release (§3.2 #1, #3, #4).
        if let Some(disp) = disp_opt {
            let mut k = 0;
            while k < disp.len {
                let item = disp.items[k];
                let eid = item.entry_id;
                if self.entries[eid].allocated || self.entries[eid].awaiting_disposition {
                    assert!(
                        self.entries[eid].tid == item.tid,
                        "RAW::disposition_return element.tid != entry.tid"
                    );
                    self.entries[eid].awaiting_disposition = false;
                    if item.is_revoke {
                        self.entries[eid].allocated = false;
                        death_mask = lq_support::pure::mask_set(death_mask, eid);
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
        while i < RAW_SZ {
            let e = self.entries[i];
            if e.allocated
                && !lq_support::pure::mask_get(newborn_mask, i)
                && types::pure::is_not_before(vis[e.tid], e.sq_snap, self.vsq_id_w)
            {
                self.entries[i].allocated = false;
                death_mask = lq_support::pure::mask_set(death_mask, i);
                if !self.entries[i].awaiting_disposition && !self.entries[i].free_queued {
                    let bank = i / bd;
                    let local = i % bd;
                    bank_free_masks[bank] =
                        lq_support::pure::mask_set(bank_free_masks[bank], local);
                    self.entries[i].free_queued = true;
                }
            }
            i += 1;
        }

        // Step 5b: Apply FF-boundary logical-death bitmap to query_queue & pipe_p0 masks (LSQ-60, RAW §3.3 #2).
        if !lq_support::pure::mask_is_empty(death_mask) {
            let alive_mask = EntryMask {
                lo: !death_mask.lo,
                hi: !death_mask.hi,
            };
            let mut b = 0;
            while b < RAW_BANKS {
                let mut qi = 0;
                while qi < P0_SLOTS {
                    if self.query_queue[b][qi].valid {
                        self.query_queue[b][qi].need_check = lq_support::pure::mask_and(
                            self.query_queue[b][qi].need_check,
                            alive_mask,
                        );
                        self.query_queue[b][qi].bypass_mask = lq_support::pure::mask_and(
                            self.query_queue[b][qi].bypass_mask,
                            alive_mask,
                        );
                    }
                    qi += 1;
                }
                b += 1;
            }
            let mut pi = 0;
            while pi < RAW_PIPE_WIDTH {
                if self.pipe_p0[pi].valid {
                    self.pipe_p0[pi].need_check =
                        lq_support::pure::mask_and(self.pipe_p0[pi].need_check, alive_mask);
                    self.pipe_p0[pi].bypass_mask =
                        lq_support::pure::mask_and(self.pipe_p0[pi].bypass_mask, alive_mask);
                }
                pi += 1;
            }
        }

        // Step 6: Commit per-bank FreeLists and delayed-write CAMs (delay = 2).
        let mut b_c = 0;
        while b_c < RAW_BANKS {
            let _ = lq_support::pure::fl_commit_step_depth(
                &mut self.bank_free_lists[b_c],
                bd,
                bank_alloc_cnt[b_c],
                bank_free_masks[b_c],
                LOAD_PORTS,
            );
            b_c += 1;
        }
        lq_support::pure::cam_commit_writes(
            &mut self.paddr_cam,
            &cam_writes_pa,
            cam_write_len,
            RAW_W_DELAY,
        );
        lq_support::pure::cam_commit_writes(
            &mut self.mask_cam,
            &cam_writes_msk,
            cam_write_len,
            RAW_W_DELAY,
        );
    }
}
