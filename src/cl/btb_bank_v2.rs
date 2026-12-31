//! BTBBankV2: one independently-ported bank of the v2 window-organized BTB,
//! converted from `btb_bank_v2_cl.py`.
//!
//! Storage model (BPredUnit_CL_v2_Block_Spec.md §3.6, ADR-0050 D1, ADR-0051):
//! - Owns `BANK_SETS = NUM_SETS_GLOBAL / NUM_BANKS` whole sets, addressed by
//!   local set index `global_set >> log2(NUM_BANKS)` (bank ownership asserted).
//! - Each way holds `SLOTS = FT_SIZE / 2` 2B-granule records keyed by each
//!   branch's last-2-byte address (`key = window_base + 2 * offset`).
//! - Per-set shared target-slot pool (`POOL = SLOTS + 1`, slot 0 = null slot)
//!   with occupancy recomputed live from valid slot-consuming records.
//! - 1R1W per bank: `fill -> update -> targeted clear` priority on the single write port;
//!   deferred install groups stay in `install_buf` and land on subsequent
//!   cycles; #76 way-hit eviction takes slots only from OTHER ways.

use crate::cl::params::{FT_SIZE, FT_SIZE_SLOTS};
use crate::cl::types::{
    BTBFixedWindowReq, BTBFixedWindowResp, BTBFlushReq, BTBUpdateReqV2, BTBWindowRecord, BTBWindowReq, BTBWindowResp, BranchType,
    BTB_UPDATE_EMPTY, BTB_WINDOW_REC_EMPTY,
};
use ratchet::{cl_component, cl_impl, probe, ClTrace, Pending, PendingBatch, ProbeState};

pub const BTB_V2_MIN_INST_SIZE: u64 = 2;
pub const BTB_V2_UPDATE_PENDING: usize = 8;

pub const BTB_V2_TYPE_COND: BranchType = BranchType::DirectCond;
pub const BTB_V2_TYPE_DIRECT: BranchType = BranchType::DirectUncond;
pub const BTB_V2_TYPE_CALL: BranchType = BranchType::CallDirect;
pub const BTB_V2_TYPE_INDIRECT: BranchType = BranchType::CallIndirect;
pub const BTB_V2_TYPE_RETURN: BranchType = BranchType::Return;

/// Internal §3.6 per-slot storage record (carries target-pool slot reference).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct BTBSlotRec {
    pub valid: bool,
    pub offset: u8,
    pub is_valid: bool,
    pub slot: u8,
    pub br_type: BranchType,
    pub is_call: bool,
    pub is_return: bool,
    pub is_indirect: bool,
    pub is_uncond: bool,
}

pub const BTB_SLOT_REC_EMPTY: BTBSlotRec = BTBSlotRec {
    valid: false,
    offset: 0,
    is_valid: false,
    slot: 0,
    br_type: BranchType::NoBranch,
    is_call: false,
    is_return: false,
    is_indirect: false,
    is_uncond: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct BTBWayV2 {
    pub valid: bool,
    pub tag: u64,
}

pub const BTB_WAY_EMPTY: BTBWayV2 = BTBWayV2 {
    valid: false,
    tag: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub(super) struct TargetedClearMatch {
    pub(super) key: u64,
    pub(super) way: usize,
}

#[derive(Clone, Copy)]
pub(super) enum ClearBankUse {
    Read,
    Write { matched: bool },
}

#[derive(Clone, Copy)]
pub(super) struct ClearBankCheck {
    pub(super) key: u64,
    pub(super) use_port: ClearBankUse,
}

#[derive(Clone, Copy, ClTrace)]
struct BankWritePlan {
    installs: [BTBUpdateReqV2; BTB_V2_UPDATE_PENDING],
    write_set: Option<usize>,
    refill_writes: bool,
    install_leader: Option<usize>,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{
        BTB_V2_MIN_INST_SIZE, BTB_V2_TYPE_CALL, BTB_V2_TYPE_COND, BTB_V2_TYPE_INDIRECT,
        BTB_V2_TYPE_RETURN,
    };
    use crate::cl::types::BranchType;

    /// BAC v2 §0.2(1) / ADR-0051: the branch's last-2-byte address key.
    /// `is_4byte`: `true` = 4-byte instruction, `false` = 2-byte RVC.
    pub fn last2byte_key(pc: u64, is_4byte: bool) -> u64 {
        let sz = if is_4byte { 4u64 } else { 2u64 };
        (pc + sz - 1) & !1u64
    }

    /// Last-2-byte key from raw byte length (2 or 4).
    pub fn key_from_bytes(pc: u64, nbytes: u64) -> u64 {
        pc + nbytes - 2
    }

    /// Inverse of `last2byte_key` (recover instruction start from key + size).
    pub fn start_from_key(key: u64, is_4byte: bool) -> u64 {
        if is_4byte {
            key - 2
        } else {
            key
        }
    }

    /// `align_down(pc, ft_size)` for power-of-2 `ft_size`.
    pub fn align_down(pc: u64, ft_size: u64) -> u64 {
        pc & !(ft_size - 1)
    }

    /// Effective branch type (`br_type` authoritative; legacy flags honored).
    pub fn slot_type(
        br_type: BranchType,
        is_call: bool,
        is_return: bool,
        is_indirect: bool,
    ) -> BranchType {
        if is_return {
            return BTB_V2_TYPE_RETURN;
        }
        if br_type == BTB_V2_TYPE_COND {
            return BTB_V2_TYPE_COND;
        }
        if is_indirect {
            return BTB_V2_TYPE_INDIRECT;
        }
        if is_call {
            return BTB_V2_TYPE_CALL;
        }
        br_type
    }

    /// §3.6 / ADR-0047: direct-target branches consume a per-set target slot;
    /// returns and indirects ride metadata only (slot = 0).
    pub fn wants_slot(
        br_type: BranchType,
        is_call: bool,
        is_return: bool,
        is_indirect: bool,
    ) -> bool {
        let rt = slot_type(br_type, is_call, is_return, is_indirect);
        rt != BTB_V2_TYPE_RETURN
            && rt != BTB_V2_TYPE_INDIRECT
            && rt != BranchType::IndirectCond
            && rt != BranchType::IndirectUncond
    }

    /// Slot offset (0..slots-1) of a last-2-byte `key` inside its window.
    pub fn slot_of_key(key: u64, ft_size: u64, slots: usize) -> usize {
        let wb = align_down(key, ft_size);
        let off = ((key - wb) / BTB_V2_MIN_INST_SIZE) as usize;
        assert!(
            off < slots,
            "BTBBankV2 ADR-0051: key {:#x} maps to slot {} >= {}",
            key,
            off,
            slots
        );
        off
    }
}

#[cl_component]
pub struct BTBBankV2<
    const NUM_SETS_GLOBAL: usize = 16,
    const BANK_SETS: usize = 16,
    const WAYS: usize = 4,
    const TAG_BITS: usize = 16,
    const FT_SZ: usize = FT_SIZE,
    const SLOTS: usize = FT_SIZE_SLOTS,
    const POOL: usize = { FT_SIZE_SLOTS + 1 },
    const NUM_BANKS: usize = 1,
> {
    // Bank storage arrays.
    #[state(default = [[BTB_WAY_EMPTY; WAYS]; BANK_SETS])]
    pub ways: [[BTBWayV2; WAYS]; BANK_SETS],
    #[state(default = [[[BTB_SLOT_REC_EMPTY; SLOTS]; WAYS]; BANK_SETS])]
    pub records: [[[BTBSlotRec; SLOTS]; WAYS]; BANK_SETS],
    #[state(default = [[0; POOL]; BANK_SETS])]
    pub targets: [[u64; POOL]; BANK_SETS],
    #[state(default = [[0; WAYS]; BANK_SETS])]
    pub lru: [[usize; WAYS]; BANK_SETS],
    #[state(default = true)]
    boot: bool,
    #[state(default = None)]
    clear_match: Option<TargetedClearMatch>,

    // Persistent write buffers for deferred installs & depth-1 whole-window fills.
    #[state(default = [BTB_UPDATE_EMPTY; BTB_V2_UPDATE_PENDING])]
    pub install_buf: [BTBUpdateReqV2; BTB_V2_UPDATE_PENDING],
    #[state(default = 0)]
    pub install_buf_count: usize,
    #[state(default = [BTB_UPDATE_EMPTY; SLOTS])]
    pub fill_buf: [BTBUpdateReqV2; SLOTS],
    #[state(default = false)]
    pub fill_buf_valid: bool,

    // Port censuses.
    #[probe(state, layer = "perf", default = 0)]
    pub port_defer_cycles: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub way_hit_evictions: ProbeState<u64>,

    // Per-bank input pending ports (1R1W).
    #[pending(vis = bypass)]
    pending_prediction_read: Pending<(usize, Option<usize>)>,
    #[pending]
    pending_clear: Pending<u64>,
    #[pending]
    pending_paired_clear: Pending<TargetedClearMatch>,
    #[pending(vis = bypass)]
    pending_flush: Pending<()>,
    #[pending(vis = bypass)]
    pending_installs: PendingBatch<BTBUpdateReqV2, BTB_V2_UPDATE_PENDING>,
    #[pending(vis = bypass)]
    pending_fill: Pending<BTBWindowResp<SLOTS>>,
    #[pending(vis = bypass)]
    write_plan: Pending<BankWritePlan>,

    // Construct-time address geometry (read-only).
    pub bank_id: usize,
    pub ft_shift: u32,
    pub set_shift: u32,
    pub bank_shift: u32,
    pub tag_mask: u64,
    pub bank_mask: usize,
}

impl<
        const NUM_SETS_GLOBAL: usize,
        const BANK_SETS: usize,
        const WAYS: usize,
        const TAG_BITS: usize,
        const FT_SZ: usize,
        const SLOTS: usize,
        const POOL: usize,
        const NUM_BANKS: usize,
    > BTBBankV2<NUM_SETS_GLOBAL, BANK_SETS, WAYS, TAG_BITS, FT_SZ, SLOTS, POOL, NUM_BANKS>
{
    pub fn construct(bank_id: usize) -> Self {
        assert!(
            NUM_BANKS.is_power_of_two(),
            "BTBBankV2: NUM_BANKS={NUM_BANKS} must be a power of 2"
        );
        assert!(
            NUM_SETS_GLOBAL.is_power_of_two(),
            "BTBBankV2: NUM_SETS_GLOBAL={NUM_SETS_GLOBAL} must be a power of 2"
        );
        assert!(
            NUM_BANKS <= NUM_SETS_GLOBAL,
            "BTBBankV2: NUM_BANKS={NUM_BANKS} exceeds NUM_SETS_GLOBAL={NUM_SETS_GLOBAL}"
        );
        assert_eq!(
            BANK_SETS * NUM_BANKS,
            NUM_SETS_GLOBAL,
            "BTBBankV2: BANK_SETS * NUM_BANKS must equal NUM_SETS_GLOBAL"
        );
        assert!(
            bank_id < NUM_BANKS,
            "BTBBankV2: bank_id={bank_id} outside NUM_BANKS={NUM_BANKS}"
        );
        assert!(
            FT_SZ.is_power_of_two() && FT_SZ >= 2,
            "BTBBankV2: FT_SZ={FT_SZ} must be power of 2 >= 2"
        );
        assert_eq!(SLOTS, FT_SZ / 2, "BTBBankV2: SLOTS must equal FT_SZ / 2");
        assert_eq!(POOL, SLOTS + 1, "BTBBankV2: POOL must equal SLOTS + 1");

        let ft_shift = FT_SZ.trailing_zeros();
        let set_shift = NUM_SETS_GLOBAL.trailing_zeros();
        let bank_shift = NUM_BANKS.trailing_zeros();
        let tag_mask = if TAG_BITS >= 64 {
            u64::MAX
        } else {
            (1u64.wrapping_shl(TAG_BITS as u32)).wrapping_sub(1)
        };
        let bank_mask = NUM_BANKS - 1;

        let mut s = Self::cl_new(bank_id, ft_shift, set_shift, bank_shift, tag_mask, bank_mask);
        let mut set_idx = 0;
        while set_idx < BANK_SETS {
            let mut w = 0;
            while w < WAYS {
                s.lru[set_idx][w] = w;
                w += 1;
            }
            set_idx += 1;
        }
        s.boot = false;
        s
    }
}

#[cl_impl]
impl<
        const NUM_SETS_GLOBAL: usize,
        const BANK_SETS: usize,
        const WAYS: usize,
        const TAG_BITS: usize,
        const FT_SZ: usize,
        const SLOTS: usize,
        const POOL: usize,
        const NUM_BANKS: usize,
    > BTBBankV2<NUM_SETS_GLOBAL, BANK_SETS, WAYS, TAG_BITS, FT_SZ, SLOTS, POOL, NUM_BANKS>
{
    fn global_set_of(&self, pc: u64) -> usize {
        let win = pure::align_down(pc, FT_SZ as u64).wrapping_shr(self.ft_shift);
        (win as usize) & (NUM_SETS_GLOBAL - 1)
    }

    fn win_index(&self, pc: u64) -> usize {
        let gset = self.global_set_of(pc);
        assert!(
            (gset & self.bank_mask) == self.bank_id,
            "BTBBankV2 bank {}: asked for set {} of {:#x}, which belongs to bank {} — misrouted",
            self.bank_id,
            gset,
            pc,
            gset & self.bank_mask
        );
        gset.wrapping_shr(self.bank_shift)
    }

    fn win_tag(&self, pc: u64) -> u64 {
        let win = pure::align_down(pc, FT_SZ as u64).wrapping_shr(self.ft_shift);
        win.wrapping_shr(self.set_shift) & self.tag_mask
    }

    fn find_way(&self, set_idx: usize, tag: u64) -> Option<usize> {
        let mut w = 0;
        while w < WAYS {
            let way = self.ways[set_idx][w];
            if way.valid && way.tag == tag {
                return Some(w);
            }
            w += 1;
        }
        None
    }

    fn record_agrees(&self, old: BTBSlotRec, inst: BTBUpdateReqV2, set_idx: usize) -> bool {
        if !old.valid {
            return false;
        }
        if old.br_type != inst.br_type
            || old.is_call != inst.is_call
            || old.is_return != inst.is_return
            || old.is_indirect != inst.is_indirect
            || old.is_uncond != inst.is_uncond
        {
            return false;
        }
        if pure::wants_slot(inst.br_type, inst.is_call, inst.is_return, inst.is_indirect) {
            if !old.is_valid || old.slot == 0 {
                return false;
            }
            self.targets[set_idx][old.slot as usize] == inst.target
        } else {
            true
        }
    }

    fn fill_records(&self, resp: BTBWindowResp<SLOTS>) -> [BTBUpdateReqV2; SLOTS] {
        let mut records = [BTB_UPDATE_EMPTY; SLOTS];
        let mut slot = 0;
        while slot < SLOTS && slot < resp.count {
            let rec = resp.records[slot];
            records[slot] = BTBUpdateReqV2 {
                valid: true,
                key: resp.window_base.wrapping_add(
                    BTB_V2_MIN_INST_SIZE * rec.offset as u64,
                ),
                target: rec.target,
                tid: 0,
                br_type: rec.br_type,
                is_call: rec.is_call,
                is_return: rec.is_return,
                is_indirect: rec.is_indirect,
                is_uncond: rec.is_uncond,
            };
            slot += 1;
        }
        records
    }

    fn fill_agrees(
        &self,
        records: &[BTBUpdateReqV2; SLOTS],
        set_idx: usize,
        way: Option<usize>,
    ) -> bool {
        let Some(way) = way else {
            return false;
        };
        let mut slot = 0;
        while slot < SLOTS {
            let inst = records[slot];
            if inst.valid {
                let off = pure::slot_of_key(inst.key, FT_SZ as u64, SLOTS);
                if !self.record_agrees(self.records[set_idx][way][off], inst, set_idx) {
                    return false;
                }
            }
            slot += 1;
        }
        true
    }

    fn place_installs(
        &self,
        incoming: &[BTBUpdateReqV2],
    ) -> [BTBUpdateReqV2; BTB_V2_UPDATE_PENDING] {
        let mut installs = self.install_buf;
        let mut slot = 0;
        for req in incoming {
            while slot < BTB_V2_UPDATE_PENDING && installs[slot].valid {
                slot += 1;
            }
            assert!(slot < BTB_V2_UPDATE_PENDING, "BTBBankV2: install_buf overflow");
            installs[slot] = *req;
            slot += 1;
        }
        installs
    }

    /// Arbiter result before a clear. A fill wins, then the first install
    /// group with a changed record, in install-buffer order.
    fn plan_write(
        &self,
        installs: [BTBUpdateReqV2; BTB_V2_UPDATE_PENDING],
        fill: &[BTBUpdateReqV2; SLOTS],
    ) -> BankWritePlan {
        let mut plan = BankWritePlan {
            installs,
            write_set: None,
            refill_writes: false,
            install_leader: None,
        };
        if fill[0].valid {
            let key = fill[0].key;
            let set_idx = self.win_index(key);
            if !self.fill_agrees(fill, set_idx, self.find_way(set_idx, self.win_tag(key))) {
                plan.write_set = Some(set_idx);
                plan.refill_writes = true;
                return plan;
            }
        }

        let mut windows = [None; BTB_V2_UPDATE_PENDING];
        let mut changed = [false; BTB_V2_UPDATE_PENDING];
        let mut i = 0;
        while i < BTB_V2_UPDATE_PENDING {
            let inst = installs[i];
            if inst.valid {
                let set_idx = self.win_index(inst.key);
                let tag = self.win_tag(inst.key);
                windows[i] = Some((set_idx, tag));
                changed[i] = match self.find_way(set_idx, tag) {
                    Some(way) => {
                        let offset = pure::slot_of_key(inst.key, FT_SZ as u64, SLOTS);
                        !self.record_agrees(self.records[set_idx][way][offset], inst, set_idx)
                    }
                    None => true,
                };
            }
            i += 1;
        }

        i = 0;
        while i < BTB_V2_UPDATE_PENDING {
            if let Some((set_idx, _)) = windows[i] {
                let mut j = i;
                while j < BTB_V2_UPDATE_PENDING {
                    if windows[i] == windows[j] && changed[j] {
                        plan.write_set = Some(set_idx);
                        plan.install_leader = Some(i);
                        return plan;
                    }
                    j += 1;
                }
            }
            i += 1;
        }
        plan
    }

    fn clear_match_at(&self, key: u64) -> Option<TargetedClearMatch> {
        let set_idx = self.win_index(key);
        let way = self.find_way(set_idx, self.win_tag(key))?;
        let offset = pure::slot_of_key(key, FT_SZ as u64, SLOTS);
        if self.records[set_idx][way][offset].valid {
            Some(TargetedClearMatch { key, way })
        } else {
            None
        }
    }

    fn read_record(&self, set_idx: usize, way: usize, off: usize) -> BTBWindowRecord {
        let rec = self.records[set_idx][way][off];
        if !rec.valid {
            return BTB_WINDOW_REC_EMPTY;
        }
        if pure::wants_slot(rec.br_type, rec.is_call, rec.is_return, rec.is_indirect) {
            assert!(
                rec.is_valid && rec.slot >= 1,
                "BTBBankV2: slot-consuming record holds no slot claim in set {} offset {}",
                set_idx,
                off
            );
        }
        let tgt = if rec.slot >= 1 && (rec.slot as usize) < POOL {
            self.targets[set_idx][rec.slot as usize]
        } else {
            0
        };
        BTBWindowRecord {
            valid: true,
            offset: rec.offset,
            target: tgt,
            br_type: rec.br_type,
            is_call: rec.is_call,
            is_return: rec.is_return,
            is_indirect: rec.is_indirect,
            is_uncond: rec.is_uncond,
        }
    }

    fn read_window_committed(&self, wbase: u64, set_idx: usize, way: usize) -> BTBWindowResp<SLOTS> {
        let mut resp = BTBWindowResp {
            window_base: wbase,
            records: [BTB_WINDOW_REC_EMPTY; SLOTS],
            count: 0,
        };
        let mut off = 0;
        while off < SLOTS {
            let rec = self.read_record(set_idx, way, off);
            if rec.valid {
                resp.records[resp.count] = rec;
                resp.count += 1;
            }
            off += 1;
        }
        resp
    }

    fn free_slot_count(&self, set_idx: usize) -> usize {
        let mut n = 0;
        let mut j = 1usize;
        while j < POOL {
            let mut taken = false;
            let mut w = 0;
            while w < WAYS {
                let mut off = 0;
                while off < SLOTS {
                    let rec = self.records[set_idx][w][off];
                    if rec.valid
                        && rec.is_valid
                        && (rec.slot as usize) == j
                        && pure::wants_slot(
                            rec.br_type,
                            rec.is_call,
                            rec.is_return,
                            rec.is_indirect,
                        )
                    {
                        taken = true;
                    }
                    off += 1;
                }
                w += 1;
            }
            if !taken {
                n += 1;
            }
            j += 1;
        }
        n
    }

    fn first_free_slot(&self, set_idx: usize) -> Option<u8> {
        let mut j = 1usize;
        while j < POOL {
            let mut taken = false;
            let mut w = 0;
            while w < WAYS {
                let mut off = 0;
                while off < SLOTS {
                    let rec = self.records[set_idx][w][off];
                    if rec.valid
                        && rec.is_valid
                        && (rec.slot as usize) == j
                        && pure::wants_slot(
                            rec.br_type,
                            rec.is_call,
                            rec.is_return,
                            rec.is_indirect,
                        )
                    {
                        taken = true;
                    }
                    off += 1;
                }
                w += 1;
            }
            if !taken {
                return Some(j as u8);
            }
            j += 1;
        }
        None
    }

    fn cell_need(&self, set_idx: usize, way_opt: Option<usize>, inst: BTBUpdateReqV2) -> usize {
        let off = pure::slot_of_key(inst.key, FT_SZ as u64, SLOTS);
        if !pure::wants_slot(inst.br_type, inst.is_call, inst.is_return, inst.is_indirect) {
            return 0;
        }
        if let Some(way) = way_opt {
            let rec = self.records[set_idx][way][off];
            if rec.valid
                && rec.is_valid
                && pure::wants_slot(rec.br_type, rec.is_call, rec.is_return, rec.is_indirect)
            {
                return 0;
            }
        }
        1
    }

    // ---- Ports (§1.2, §1.6.1, ADR-0050 D1) ----

    /// A prediction consumes the bank's read port even on a miss.
    #[callee]
    pub fn window_req(&mut self, req: BTBWindowReq) -> BTBWindowResp<SLOTS> {
        let wbase = pure::align_down(req.start_pc, FT_SZ as u64);
        let set_idx = self.win_index(wbase);
        let tag = self.win_tag(wbase);
        let way = self.find_way(set_idx, tag);
        self.pending_prediction_read.set((set_idx, way));
        match way {
            None => BTBWindowResp {
                window_base: wbase,
                records: [BTB_WINDOW_REC_EMPTY; SLOTS],
                count: 0,
            },
            Some(way) => self.read_window_committed(wbase, set_idx, way),
        }
    }

    /// Prediction view. Each record keeps its absolute slot after start filtering.
    #[callee]
    pub fn fixed_window_req(&mut self, req: BTBFixedWindowReq) -> BTBFixedWindowResp<SLOTS> {
        assert!(SLOTS <= 16, "fixed BTB window exceeds its slot mask");
        let wbase = pure::align_down(req.start_pc, FT_SZ as u64);
        let first = (req.start_pc.wrapping_sub(wbase).wrapping_shr(1) as usize)
            .wrapping_add(req.suppress_start as usize);
        let set_idx = self.win_index(wbase);
        let way = self.find_way(set_idx, self.win_tag(wbase));
        self.pending_prediction_read.set((set_idx, way));
        let mut resp = BTBFixedWindowResp {
            records: [BTB_WINDOW_REC_EMPTY; SLOTS],
            slots_valid: 0,
            hit: way.is_some(),
        };
        if let Some(way) = way {
            let mut slot = 0;
            while slot < SLOTS {
                if slot >= first {
                    let rec = self.read_record(set_idx, way, slot);
                    resp.records[slot] = rec;
                    resp.slots_valid |= (rec.valid as u16).wrapping_shl(slot as u32);
                }
                slot += 1;
            }
        }
        resp
    }

    /// Read-only fixed window peek for lane B (no MRU side effect).
    #[callee]
    pub fn fixed_window_peek(&self, req: BTBFixedWindowReq) -> BTBFixedWindowResp<SLOTS> {
        assert!(SLOTS <= 16, "fixed BTB window exceeds its slot mask");
        let wbase = pure::align_down(req.start_pc, FT_SZ as u64);
        let first = (req.start_pc.wrapping_sub(wbase).wrapping_shr(1) as usize)
            .wrapping_add(req.suppress_start as usize);
        let set_idx = self.win_index(wbase);
        let way = self.find_way(set_idx, self.win_tag(wbase));
        let mut resp = BTBFixedWindowResp {
            records: [BTB_WINDOW_REC_EMPTY; SLOTS],
            slots_valid: 0,
            hit: way.is_some(),
        };
        if let Some(way) = way {
            let mut slot = 0;
            while slot < SLOTS {
                if slot >= first {
                    let rec = self.read_record(set_idx, way, slot);
                    resp.records[slot] = rec;
                    resp.slots_valid |= (rec.valid as u16).wrapping_shl(slot as u32);
                }
                slot += 1;
            }
        }
        resp
    }

    /// 2A.4' T5 pure committed window read with NO MRU side effect.
    #[callee]
    pub fn committed_window(&self, start_pc: u64) -> BTBWindowResp<SLOTS> {
        let wbase = pure::align_down(start_pc, FT_SZ as u64);
        let set_idx = self.win_index(wbase);
        let tag = self.win_tag(wbase);
        match self.find_way(set_idx, tag) {
            None => BTBWindowResp {
                window_base: wbase,
                records: [BTB_WINDOW_REC_EMPTY; SLOTS],
                count: 0,
            },
            Some(way) => self.read_window_committed(wbase, set_idx, way),
        }
    }

    /// 2A.4' T5 `L1 ⊆ L2` predicate: does committed storage already say `inst`?
    #[callee]
    pub fn agrees_committed(&self, inst: BTBUpdateReqV2) -> bool {
        let wbase = pure::align_down(inst.key, FT_SZ as u64);
        let set_idx = self.win_index(wbase);
        let tag = self.win_tag(wbase);
        let Some(way) = self.find_way(set_idx, tag) else {
            return false;
        };
        let off = pure::slot_of_key(inst.key, FT_SZ as u64, SLOTS);
        self.record_agrees(self.records[set_idx][way][off], inst, set_idx)
    }

    /// §1.6.1 per-branch install (<= 8 pending per bank, coalesced by window).
    #[callee(rdy = self.install_buf_count + self.pending_installs.len() < BTB_V2_UPDATE_PENDING)]
    pub fn update_req(&mut self, req: BTBUpdateReqV2) {
        if req.valid {
            self.pending_installs.push(req);
        }
    }

    /// ADR-0050 D1 / R3 whole-window L1 <- L2 fill port (depth 1 whole window).
    #[callee(rdy = !self.fill_buf_valid)]
    pub fn fill_req(&mut self, resp: BTBWindowResp<SLOTS>) {
        self.pending_fill.set(resp);
    }

    /// §1.6.1 invalidate-all flush port.
    #[callee]
    pub fn flush_req(&mut self, req: BTBFlushReq) {
        if req.valid {
            self.pending_flush.set(());
        }
    }

    /// BTBv2 §3.4 best-effort clear of a last-2-byte address.
    #[callee]
    pub fn clear_req(&mut self, key: u64) {
        self.pending_clear.set(key);
    }

    /// Paired clear observes the selected bank after the high-priority
    /// users have offered their requests for this cycle.
    #[callee]
    pub(super) fn check_clear_port(&self, check: ClearBankCheck) -> bool {
        if self.pending_flush.valid() {
            return false;
        }
        let read = match check.use_port {
            ClearBankUse::Read => true,
            ClearBankUse::Write { .. } => false,
        };
        if read && self.pending_prediction_read.valid() {
            return false;
        }

        let plan = self.write_plan.peek();
        for inst in &plan.installs {
            if inst.valid && inst.key == check.key {
                return false;
            }
        }
        if let ClearBankUse::Write { matched: false } = check.use_port {
            return true;
        }

        if read {
            plan.write_set != Some(self.win_index(check.key))
        } else {
            plan.write_set.is_none()
        }
    }

    /// Read the selected record after both levels grant the offer.
    #[callee]
    pub(super) fn paired_clear_read(&self, key: u64) -> Option<usize> {
        if let Some(matched) = self.clear_match_at(key) {
            Some(matched.way)
        } else {
            None
        }
    }

    /// Authorize a write after both levels grant completion.
    #[callee]
    pub(super) fn paired_clear_write(&mut self, matched: TargetedClearMatch) {
        self.pending_paired_clear.set(matched);
    }

    #[once]
    pub fn up_plan_write(&mut self) {
        let installs = self.place_installs(self.pending_installs.as_slice());
        let fill = if self.pending_fill.valid() {
            self.fill_records(self.pending_fill.peek())
        } else {
            self.fill_buf
        };
        let plan = self.plan_write(installs, &fill);
        self.write_plan.set(plan);
    }

    // ---- COMMIT: flush > (fill -> update -> clear) write pass > read MRU ----

    #[commit]
    pub fn commit(&mut self) {
        let prediction_read = self.pending_prediction_read.try_consume();
        let clear_offer = self.pending_clear.try_consume();
        let paired_clear = self.pending_paired_clear.try_consume();
        let write_plan = match self.write_plan.try_consume() {
            Some(plan) => plan,
            None => BankWritePlan {
                installs: self.install_buf,
                write_set: None,
                refill_writes: false,
                install_leader: None,
            },
        };
        if self.pending_flush.try_consume().is_some() {
            let mut s = 0;
            while s < BANK_SETS {
                let mut w = 0;
                while w < WAYS {
                    self.ways[s][w] = BTB_WAY_EMPTY;
                    self.lru[s][w] = w;
                    let mut off = 0;
                    while off < SLOTS {
                        self.records[s][w][off] = BTB_SLOT_REC_EMPTY;
                        off += 1;
                    }
                    w += 1;
                }
                let mut p = 0;
                while p < POOL {
                    self.targets[s][p] = 0;
                    p += 1;
                }
                s += 1;
            }
            let mut i = 0;
            while i < BTB_V2_UPDATE_PENDING {
                self.install_buf[i] = BTB_UPDATE_EMPTY;
                i += 1;
            }
            self.install_buf_count = 0;
            let mut k = 0;
            while k < SLOTS {
                self.fill_buf[k] = BTB_UPDATE_EMPTY;
                k += 1;
            }
            self.fill_buf_valid = false;
            self.pending_installs.clear();
            let _ = self.pending_fill.try_consume();
            self.clear_match = None;
            self.boot = false;
            return;
        }

        // The offer reads committed state before this edge's writes. A prediction,
        // including a miss, owns the read port instead if it ran in that cycle.
        assert!(
            paired_clear.is_none() || self.clear_match.is_none(),
            "BTBBankV2: paired and local clear must share one requester"
        );
        let mut clear_write = if paired_clear.is_some() {
            paired_clear
        } else {
            self.clear_match
        };
        let mut clear_read = None;
        if let Some(key) = clear_offer {
            if prediction_read.is_none() {
                clear_read = self.clear_match_at(key);
            }
        }

        if self.boot {
            let mut s = 0;
            while s < BANK_SETS {
                let mut w = 0;
                while w < WAYS {
                    self.lru[s][w] = w;
                    w += 1;
                }
                s += 1;
            }
            self.boot = false;
        }

        // 1. Absorb incoming pending_fill into fill_buf.
        if let Some(resp) = self.pending_fill.try_consume() {
            assert!(
                !self.fill_buf_valid,
                "BTBBankV2 §3.9/D1: fill arrived while fill_buf occupied"
            );
            self.fill_buf = self.fill_records(resp);
            self.fill_buf_valid = resp.count > 0;
        }

        // 2. Absorb incoming pending_installs into free slots of install_buf.
        self.install_buf = write_plan.installs;
        self.pending_installs.clear();

        // A matching real install cancels either stage even if the write pass
        // later removes the install as an agreement no-op.
        if clear_read.is_some() || clear_write.is_some() {
            let mut i = 0;
            while i < BTB_V2_UPDATE_PENDING {
                let inst = self.install_buf[i];
                if inst.valid {
                    if let Some(matched) = clear_read {
                        if matched.key == inst.key {
                            clear_read = None;
                        }
                    }
                    if let Some(matched) = clear_write {
                        if matched.key == inst.key {
                            clear_write = None;
                        }
                    }
                }
                i += 1;
            }
        }

        // 3. Write pass: 1 merged window write per bank per cycle, fills FIRST (§3.9).
        let mut written_set = None;

        // 3a. Fill leg.
        if self.fill_buf_valid {
            let wbase = pure::align_down(self.fill_buf[0].key, FT_SZ as u64);
            let set_idx = self.win_index(wbase);
            let tag = self.win_tag(wbase);
            let way_opt = self.find_way(set_idx, tag);

            if !write_plan.refill_writes {
                let mut k = 0;
                while k < SLOTS {
                    self.fill_buf[k] = BTB_UPDATE_EMPTY;
                    k += 1;
                }
                self.fill_buf_valid = false;
            } else {
                written_set = Some(set_idx);
                let mut needed = 0usize;
                let mut k = 0;
                while k < SLOTS {
                    if self.fill_buf[k].valid {
                        needed += self.cell_need(set_idx, way_opt, self.fill_buf[k]);
                    }
                    k += 1;
                }

                let way = match way_opt {
                    None => {
                        let mut free = self.free_slot_count(set_idx);
                        let mut chosen = None;
                        let mut ev = 0;
                        while ev < WAYS {
                            if free >= needed {
                                break;
                            }
                            let v = self.lru[set_idx][WAYS - 1 - ev];
                            self.ways[set_idx][v] = BTB_WAY_EMPTY;
                            let mut off = 0;
                            while off < SLOTS {
                                self.records[set_idx][v][off] = BTB_SLOT_REC_EMPTY;
                                off += 1;
                            }
                            chosen = Some(v);
                            free = self.free_slot_count(set_idx);
                            ev += 1;
                        }
                        assert!(free >= needed, "BTBBankV2: evict-to-admit failed (fill)");
                        match chosen {
                            Some(v) => v,
                            None => {
                                let mut w_pick = self.lru[set_idx][WAYS - 1];
                                let mut w = 0;
                                while w < WAYS {
                                    if !self.ways[set_idx][w].valid {
                                        w_pick = w;
                                    }
                                    w += 1;
                                }
                                w_pick
                            }
                        }
                    }
                    Some(keep_way) => {
                        if self.free_slot_count(set_idx) < needed {
                            let mut free = self.free_slot_count(set_idx);
                            let mut ev = 0;
                            while ev < WAYS {
                                if free >= needed {
                                    break;
                                }
                                let victim = self.lru[set_idx][WAYS - 1 - ev];
                                if victim != keep_way {
                                    self.ways[set_idx][victim] = BTB_WAY_EMPTY;
                                    let mut off = 0;
                                    while off < SLOTS {
                                        self.records[set_idx][victim][off] = BTB_SLOT_REC_EMPTY;
                                        off += 1;
                                    }
                                    free = self.free_slot_count(set_idx);
                                }
                                ev += 1;
                            }
                            assert!(
                                free >= needed,
                                "BTBBankV2: way-hit eviction failed (fill)"
                            );
                            probe!(self.way_hit_evictions += 1);
                        }
                        keep_way
                    }
                };

                // Mark way live (destroy old cells on re-tag, ruling 1).
                let old_way = self.ways[set_idx][way];
                if !old_way.valid || old_way.tag != tag {
                    let mut off = 0;
                    while off < SLOTS {
                        self.records[set_idx][way][off] = BTB_SLOT_REC_EMPTY;
                        off += 1;
                    }
                }
                self.ways[set_idx][way] = BTBWayV2 { valid: true, tag };

                // Write all fill cells.
                let mut k = 0;
                while k < SLOTS {
                    if self.fill_buf[k].valid {
                        let inst = self.fill_buf[k];
                        let off = pure::slot_of_key(inst.key, FT_SZ as u64, SLOTS);
                        let old = self.records[set_idx][way][off];
                        if !self.record_agrees(old, inst, set_idx) {
                            let mut newrec = BTBSlotRec {
                                valid: true,
                                offset: off as u8,
                                is_valid: false,
                                slot: 0,
                                br_type: inst.br_type,
                                is_call: inst.is_call,
                                is_return: inst.is_return,
                                is_indirect: inst.is_indirect,
                                is_uncond: inst.is_uncond,
                            };
                            if pure::wants_slot(
                                newrec.br_type,
                                newrec.is_call,
                                newrec.is_return,
                                newrec.is_indirect,
                            ) {
                                let reuse = old.valid
                                    && old.is_valid
                                    && pure::wants_slot(
                                        old.br_type,
                                        old.is_call,
                                        old.is_return,
                                        old.is_indirect,
                                    );
                                let slot = if reuse {
                                    old.slot
                                } else {
                                    match self.first_free_slot(set_idx) {
                                        Some(sl) => sl,
                                        None => panic!(
                                            "BTBBankV2: target-slot pool exhausted (fill)"
                                        ),
                                    }
                                };
                                newrec.slot = slot;
                                newrec.is_valid = true;
                                self.targets[set_idx][slot as usize] = inst.target;
                            }
                            self.records[set_idx][way][off] = newrec;
                        }
                        self.fill_buf[k] = BTB_UPDATE_EMPTY;
                    }
                    k += 1;
                }
                self.fill_buf_valid = false;

                // MRU promote `way`.
                let old_lru = self.lru[set_idx];
                let mut pos = 0;
                let mut m = 0;
                while m < WAYS {
                    if old_lru[m] == way {
                        pos = m;
                    }
                    m += 1;
                }
                let mut row = [0usize; WAYS];
                let mut m = 0;
                while m < WAYS {
                    if m == 0 {
                        row[m] = way;
                    } else if m <= pos {
                        row[m] = old_lru[m - 1];
                    } else {
                        row[m] = old_lru[m];
                    }
                    m += 1;
                }
                self.lru[set_idx] = row;
            }
        }

        // 3b. Install leg: group by (set_idx, tag), 1 merged window write per cycle.
        let mut deferred = false;
        let mut i = 0;
        while i < BTB_V2_UPDATE_PENDING {
            if self.install_buf[i].valid {
                let wbase = pure::align_down(self.install_buf[i].key, FT_SZ as u64);
                let set_idx = self.win_index(wbase);
                let tag = self.win_tag(wbase);

                // Check if `i` is the group leader (no earlier slot in same window).
                let mut is_leader = true;
                let mut j = 0;
                while j < i {
                    if self.install_buf[j].valid {
                        let wb_j = pure::align_down(self.install_buf[j].key, FT_SZ as u64);
                        if self.win_index(wb_j) == set_idx && self.win_tag(wb_j) == tag {
                            is_leader = false;
                            break;
                        }
                    }
                    j += 1;
                }

                if is_leader {
                    let way_opt = self.find_way(set_idx, tag);

                    // Before the selected write, only its chosen group can
                    // differ. After a write, recheck any deferred group against
                    // the array view, since that write may have evicted a way.
                    let group_agrees = if written_set.is_none() {
                        write_plan.install_leader != Some(i)
                    } else if let Some(way) = way_opt {
                        let mut agrees = true;
                        let mut k = 0;
                        while k < BTB_V2_UPDATE_PENDING {
                            if self.install_buf[k].valid {
                                let wb_k =
                                    pure::align_down(self.install_buf[k].key, FT_SZ as u64);
                                if self.win_index(wb_k) == set_idx && self.win_tag(wb_k) == tag {
                                    let off = pure::slot_of_key(
                                        self.install_buf[k].key,
                                        FT_SZ as u64,
                                        SLOTS,
                                    );
                                    if !self.record_agrees(
                                        self.records[set_idx][way][off],
                                        self.install_buf[k],
                                        set_idx,
                                    ) {
                                    agrees = false;
                                        break;
                                    }
                                }
                            }
                            k += 1;
                        }
                        agrees
                    } else {
                        false
                    };

                    if group_agrees {
                        let mut k = 0;
                        while k < BTB_V2_UPDATE_PENDING {
                            if self.install_buf[k].valid {
                                let wb_k =
                                    pure::align_down(self.install_buf[k].key, FT_SZ as u64);
                                if self.win_index(wb_k) == set_idx && self.win_tag(wb_k) == tag {
                                    self.install_buf[k] = BTB_UPDATE_EMPTY;
                                }
                            }
                            k += 1;
                        }
                    } else if written_set.is_some() {
                        deferred = true;
                    } else {
                        written_set = Some(set_idx);
                        let mut needed = 0usize;
                        let mut k = 0;
                        while k < BTB_V2_UPDATE_PENDING {
                            if self.install_buf[k].valid {
                                let wb_k =
                                    pure::align_down(self.install_buf[k].key, FT_SZ as u64);
                                if self.win_index(wb_k) == set_idx && self.win_tag(wb_k) == tag {
                                    needed += self.cell_need(set_idx, way_opt, self.install_buf[k]);
                                }
                            }
                            k += 1;
                        }

                        let way = match way_opt {
                            None => {
                                let mut free = self.free_slot_count(set_idx);
                                let mut chosen = None;
                                let mut ev = 0;
                                while ev < WAYS {
                                    if free >= needed {
                                        break;
                                    }
                                    let v = self.lru[set_idx][WAYS - 1 - ev];
                                    self.ways[set_idx][v] = BTB_WAY_EMPTY;
                                    let mut off = 0;
                                    while off < SLOTS {
                                        self.records[set_idx][v][off] = BTB_SLOT_REC_EMPTY;
                                        off += 1;
                                    }
                                    chosen = Some(v);
                                    free = self.free_slot_count(set_idx);
                                    ev += 1;
                                }
                                assert!(
                                    free >= needed,
                                    "BTBBankV2: evict-to-admit failed (install)"
                                );
                                match chosen {
                                    Some(v) => v,
                                    None => {
                                        let mut w_pick = self.lru[set_idx][WAYS - 1];
                                        let mut w = 0;
                                        while w < WAYS {
                                            if !self.ways[set_idx][w].valid {
                                                w_pick = w;
                                            }
                                            w += 1;
                                        }
                                        w_pick
                                    }
                                }
                            }
                            Some(keep_way) => {
                                if self.free_slot_count(set_idx) < needed {
                                    let mut free = self.free_slot_count(set_idx);
                                    let mut ev = 0;
                                    while ev < WAYS {
                                        if free >= needed {
                                            break;
                                        }
                                        let victim = self.lru[set_idx][WAYS - 1 - ev];
                                        if victim != keep_way {
                                            self.ways[set_idx][victim] = BTB_WAY_EMPTY;
                                            let mut off = 0;
                                            while off < SLOTS {
                                                self.records[set_idx][victim][off] =
                                                    BTB_SLOT_REC_EMPTY;
                                                off += 1;
                                            }
                                            free = self.free_slot_count(set_idx);
                                        }
                                        ev += 1;
                                    }
                                    assert!(
                                        free >= needed,
                                        "BTBBankV2: way-hit eviction failed (install)"
                                    );
                                    probe!(self.way_hit_evictions += 1);
                                }
                                keep_way
                            }
                        };

                        // Mark way live (destroy old cells on re-tag, ruling 1).
                        let old_way = self.ways[set_idx][way];
                        if !old_way.valid || old_way.tag != tag {
                            let mut off = 0;
                            while off < SLOTS {
                                self.records[set_idx][way][off] = BTB_SLOT_REC_EMPTY;
                                off += 1;
                            }
                        }
                        self.ways[set_idx][way] = BTBWayV2 { valid: true, tag };

                        // Write all members of this window group and clear their slots.
                        let mut k = 0;
                        while k < BTB_V2_UPDATE_PENDING {
                            if self.install_buf[k].valid {
                                let inst = self.install_buf[k];
                                let wb_k = pure::align_down(inst.key, FT_SZ as u64);
                                if self.win_index(wb_k) == set_idx && self.win_tag(wb_k) == tag {
                                    let off = pure::slot_of_key(inst.key, FT_SZ as u64, SLOTS);
                                    let old = self.records[set_idx][way][off];
                                    if !self.record_agrees(old, inst, set_idx) {
                                        let mut newrec = BTBSlotRec {
                                            valid: true,
                                            offset: off as u8,
                                            is_valid: false,
                                            slot: 0,
                                            br_type: inst.br_type,
                                            is_call: inst.is_call,
                                            is_return: inst.is_return,
                                            is_indirect: inst.is_indirect,
                                            is_uncond: inst.is_uncond,
                                        };
                                        if pure::wants_slot(
                                            newrec.br_type,
                                            newrec.is_call,
                                            newrec.is_return,
                                            newrec.is_indirect,
                                        ) {
                                            let reuse = old.valid
                                                && old.is_valid
                                                && pure::wants_slot(
                                                    old.br_type,
                                                    old.is_call,
                                                    old.is_return,
                                                    old.is_indirect,
                                                );
                                            let slot = if reuse {
                                                old.slot
                                            } else {
                                                match self.first_free_slot(set_idx) {
                                                    Some(sl) => sl,
                                                    None => panic!(
                                                        "BTBBankV2: target-slot pool exhausted"
                                                    ),
                                                }
                                            };
                                            newrec.slot = slot;
                                            newrec.is_valid = true;
                                            self.targets[set_idx][slot as usize] = inst.target;
                                        }
                                        self.records[set_idx][way][off] = newrec;
                                    }
                                    self.install_buf[k] = BTB_UPDATE_EMPTY;
                                }
                            }
                            k += 1;
                        }

                        // MRU promote `way`.
                        let old_lru = self.lru[set_idx];
                        let mut pos = 0;
                        let mut m = 0;
                        while m < WAYS {
                            if old_lru[m] == way {
                                pos = m;
                            }
                            m += 1;
                        }
                        let mut row = [0usize; WAYS];
                        let mut m = 0;
                        while m < WAYS {
                            if m == 0 {
                                row[m] = way;
                            } else if m <= pos {
                                row[m] = old_lru[m - 1];
                            } else {
                                row[m] = old_lru[m];
                            }
                            m += 1;
                        }
                        self.lru[set_idx] = row;
                    }
                }
            }
            i += 1;
        }
        if deferred {
            probe!(self.port_defer_cycles += 1);
        }

        // Update install_buf_count for update_req.rdy().
        let mut cnt = 0usize;
        let mut i = 0;
        while i < BTB_V2_UPDATE_PENDING {
            if self.install_buf[i].valid {
                cnt += 1;
            }
            i += 1;
        }
        self.install_buf_count = cnt;

        // 4. Clear only on a free write port. The held physical match is valid
        // because a write to its set in the read cycle cancels it below.
        assert_eq!(written_set, write_plan.write_set);
        assert!(
            paired_clear.is_none() || (clear_write.is_some() && written_set.is_none()),
            "BTBBankV2: paired clear grant disagrees with write arbitration"
        );
        if let Some(matched) = clear_write {
            if written_set.is_none() {
                let set_idx = self.win_index(matched.key);
                let offset = pure::slot_of_key(matched.key, FT_SZ as u64, SLOTS);
                self.records[set_idx][matched.way][offset] = BTB_SLOT_REC_EMPTY;
                let mut any_valid = false;
                let mut i = 0;
                while i < SLOTS {
                    any_valid |= self.records[set_idx][matched.way][i].valid;
                    i += 1;
                }
                if !any_valid {
                    self.ways[set_idx][matched.way] = BTB_WAY_EMPTY;
                }
                written_set = Some(set_idx);
            }
        }
        self.clear_match = None;
        if let Some(matched) = clear_read {
            if written_set != Some(self.win_index(matched.key)) {
                self.clear_match = Some(matched);
            }
        }

        // 5. Apply prediction MRU promotion AFTER the write pass.
        if let Some((set_idx, Some(way))) = prediction_read {
            let old_lru = self.lru[set_idx];
            let mut pos = 0;
            let mut m = 0;
            while m < WAYS {
                if old_lru[m] == way {
                    pos = m;
                }
                m += 1;
            }
            let mut row = [0usize; WAYS];
            let mut m = 0;
            while m < WAYS {
                if m == 0 {
                    row[m] = way;
                } else if m <= pos {
                    row[m] = old_lru[m - 1];
                } else {
                    row[m] = old_lru[m];
                }
                m += 1;
            }
            self.lru[set_idx] = row;
        }
    }
}
