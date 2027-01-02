//! LSQv2_LQSupport — shared parts library: FreeList, `LqPAddrModule`, and
//! `LqMaskModule` (`docs/spec/block/LSQv2_LQSupport_SubBlock_Spec.md`).
//!
//! Provides both:
//! - Pure fixed-size state structs + `#[cl_pure]` step/query helpers (embedded
//!   directly in `RAR`, `RAW`, `LRQ`, `PSQ` with zero extra cycle hops).
//! - Standalone Ratchet `#[cl_component]` wrappers (`LqFreeListCL`,
//!   `LqPAddrModuleCL`, `LqMaskModuleCL`) for per-block verification, FST
//!   tracing, and schedule-seed invariance testing.

use ratchet::{cl_component, cl_impl, ClTrace, Pending, PendingBatch};

/// 128-bit entry bitset supporting queue sizes up to 128 (`RAR <= 96`,
/// `RAW <= 56`, `LRQ <= 120`, `PSQ <= 64`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct EntryMask {
    pub lo: u64,
    pub hi: u64,
}

pub const ENTRY_MASK_EMPTY: EntryMask = EntryMask { lo: 0, hi: 0 };

/// One CAM write request `(entry_id, key)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct CamWriteReq {
    pub valid: bool,
    pub entry_id: usize,
    pub key: u64,
}

pub const CAM_WRITE_REQ_EMPTY: CamWriteReq = CamWriteReq {
    valid: false,
    entry_id: 0,
    key: 0,
};

/// Fixed-size delayed-write CAM state (LQSupport §1.2, §1.3, §2, §3.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct CamState<const SIZE: usize, const W_CAP: usize> {
    pub read_keys: [u64; SIZE],
    pub cam_keys: [u64; SIZE],
    pub delay_buf: [CamWriteReq; W_CAP],
    pub delay_len: usize,
}

/// Fixed-size FreeList state (LQSupport §1.1, §2, §3.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct FreeListState<const SIZE: usize> {
    pub list: [usize; SIZE],
    pub head: u64,
    pub tail: u64,
    pub count: usize,
    /// Registered occupancy lagging by 1 cycle for pre-alloc mode (RAW).
    pub reg_count: usize,
    /// Pending-free bitset drained at `<= FREE_WIDTH` per cycle (FL-2).
    pub free_mask: EntryMask,
    /// Currently allocated bitset enforcing FL-1 (no double-alloc / double-free).
    pub allocated: EntryMask,
    /// Reset sentinel: `true` after reset until first commit initializes `0..SIZE`.
    pub boot: bool,
}

impl<const SIZE: usize> FreeListState<SIZE> {
    /// Construct-time initialized state (`0..SIZE` free, `boot = false`).
    pub fn initialized() -> Self {
        assert!(SIZE > 0 && SIZE <= 128, "FreeListState: SIZE must be in 1..=128");

        let mut s = Self {
            list: [0; SIZE],
            head: 0,
            tail: SIZE as u64,
            count: SIZE,
            reg_count: SIZE,
            free_mask: ENTRY_MASK_EMPTY,
            allocated: ENTRY_MASK_EMPTY,
            boot: false,
        };
        let mut i = 0;
        while i < SIZE {
            s.list[i] = i;
            i += 1;
        }
        s
    }
}

/// Pure helpers for `EntryMask`, RAR/RAW PA hashes, FreeList, and CAM matching.
#[ratchet::cl_pure]
pub mod pure {
    use super::{
        CamState, CamWriteReq, EntryMask, FreeListState, CAM_WRITE_REQ_EMPTY, ENTRY_MASK_EMPTY,
    };
    use crate::cl::lsq_v2::config::FREE_WIDTH;

    // ---- EntryMask helpers ----

    pub fn mask_get(m: EntryMask, idx: usize) -> bool {
        assert!(idx < 128, "EntryMask index out of range");
        if idx < 64 {
            (m.lo.wrapping_shr(idx as u32) & 1) != 0
        } else {
            (m.hi.wrapping_shr((idx - 64) as u32) & 1) != 0
        }
    }

    pub fn mask_set(m: EntryMask, idx: usize) -> EntryMask {
        assert!(idx < 128, "EntryMask index out of range");
        if idx < 64 {
            EntryMask {
                lo: m.lo | 1u64.wrapping_shl(idx as u32),
                hi: m.hi,
            }
        } else {
            EntryMask {
                lo: m.lo,
                hi: m.hi | 1u64.wrapping_shl((idx - 64) as u32),
            }
        }
    }

    pub fn mask_clear(m: EntryMask, idx: usize) -> EntryMask {
        assert!(idx < 128, "EntryMask index out of range");
        if idx < 64 {
            EntryMask {
                lo: m.lo & !1u64.wrapping_shl(idx as u32),
                hi: m.hi,
            }
        } else {
            EntryMask {
                lo: m.lo,
                hi: m.hi & !1u64.wrapping_shl((idx - 64) as u32),
            }
        }
    }

    pub fn mask_or(a: EntryMask, b: EntryMask) -> EntryMask {
        EntryMask {
            lo: a.lo | b.lo,
            hi: a.hi | b.hi,
        }
    }

    pub fn mask_and(a: EntryMask, b: EntryMask) -> EntryMask {
        EntryMask {
            lo: a.lo & b.lo,
            hi: a.hi & b.hi,
        }
    }

    pub fn mask_is_empty(m: EntryMask) -> bool {
        m.lo == 0 && m.hi == 0
    }

    pub fn mask_count(m: EntryMask) -> usize {
        (m.lo.count_ones() + m.hi.count_ones()) as usize
    }

    // ---- LQSupport §3.1 RAR 16-bit XOR-folded partial PA hash ----

    pub fn gen_partial_paddr_rar(paddr: u64) -> u16 {
        let mut low = 0u16;
        let mut i = 0u32;
        while i < 5 {
            let b0 = (paddr.wrapping_shr(6 + i) & 1) as u16;
            let b1 = (paddr.wrapping_shr(49 - i) & 1) as u16;
            low |= (b0 ^ b1).wrapping_shl(i);
            i += 1;
        }
        let mut high = 0u16;
        let mut j = 0u32;
        while j < 11 {
            let b0 = (paddr.wrapping_shr(6 + j) & 1) as u16;
            let b1 = (paddr.wrapping_shr(17 + j) & 1) as u16;
            let b2 = (paddr.wrapping_shr(28 + j) & 1) as u16;
            let b3 = (paddr.wrapping_shr(39 + j) & 1) as u16;
            high |= (b0 ^ b1 ^ b2 ^ b3).wrapping_shl(j);
            j += 1;
        }
        (high << 5) | low
    }

    // ---- LQSupport §3.2 RAW 24-bit folded partial PA key ----

    pub fn gen_partial_paddr_raw(paddr: u64) -> u32 {
        let mask22 = (1u64 << 22) - 1;
        let hi22 = ((paddr >> 6) ^ (paddr >> 28)) & mask22;
        let lo2 = (paddr >> 4) & 0x3;
        ((hi22 << 2) | lo2) as u32
    }

    // ---- FreeList pure queries & commit step (LQSupport §1.1, §3.5) ----

    pub fn fl_ensure_init<const SIZE: usize>(s: &mut FreeListState<SIZE>) {
        if s.boot {
            let mut i = 0;
            while i < SIZE {
                s.list[i] = i;
                i += 1;
            }
            s.head = 0;
            s.tail = SIZE as u64;
            s.count = SIZE;
            s.reg_count = SIZE;
            s.free_mask = ENTRY_MASK_EMPTY;
            s.allocated = ENTRY_MASK_EMPTY;
            s.boot = false;
        }
    }

    pub fn fl_can_allocate<const SIZE: usize>(
        s: &FreeListState<SIZE>,
        offset: usize,
        prior_confirmed: usize,
        enable_pre_alloc: bool,
        alloc_width: usize,
    ) -> bool {
        let head = if s.boot { 0 } else { s.head };
        let tail = if s.boot { SIZE as u64 } else { s.tail };
        let reg_count = if s.boot { SIZE } else { s.reg_count };
        let needed = prior_confirmed + offset;
        if enable_pre_alloc {
            reg_count > alloc_width && needed < (reg_count - alloc_width)
        } else {
            head + (needed as u64) < tail
        }
    }

    pub fn fl_allocate_slot<const SIZE: usize>(
        s: &FreeListState<SIZE>,
        offset: usize,
        prior_confirmed: usize,
    ) -> usize {
        let head = if s.boot { 0 } else { s.head };
        let pos = ((head + (prior_confirmed + offset) as u64) as usize) % SIZE;
        if s.boot {
            pos
        } else {
            s.list[pos]
        }
    }

    pub fn fl_empty<const SIZE: usize>(s: &FreeListState<SIZE>) -> bool {
        if s.boot {
            false
        } else {
            s.count == 0
        }
    }

    pub fn fl_valid_count<const SIZE: usize>(s: &FreeListState<SIZE>) -> usize {
        if s.boot {
            0
        } else {
            SIZE - s.count
        }
    }

    pub fn fl_free_count<const SIZE: usize>(s: &FreeListState<SIZE>) -> usize {
        if s.boot {
            SIZE
        } else {
            s.count
        }
    }

    /// Commit one cycle's confirmed allocations and incoming free mask.
    /// Order:
    /// 1. Snapshot `reg_count` from pre-commit `count` (1-cycle registered lag).
    /// 2. Apply `do_alloc_count` (advancing `head`, setting `allocated`).
    /// 3. Drain up to `FREE_WIDTH` lowest set bits of existing `free_mask`
    ///    (FL-2: bits accepted this cycle never drain in the same cycle).
    /// 4. Merge `incoming_free` into `free_mask` with FL-1 double-free checks.
    pub fn fl_commit_step<const SIZE: usize>(
        s: &mut FreeListState<SIZE>,
        do_alloc_count: usize,
        incoming_free: EntryMask,
        alloc_width: usize,
    ) {
        let _ = fl_commit_step_ex(s, do_alloc_count, incoming_free, alloc_width);
    }

    /// Commit one cycle and return the `EntryMask` of drained slots (partial group legal, LSQ-56).
    /// Rejects freeing a same-cycle newborn allocation (DEV2-S10).
    pub fn fl_commit_step_ex<const SIZE: usize>(
        s: &mut FreeListState<SIZE>,
        do_alloc_count: usize,
        incoming_free: EntryMask,
        alloc_width: usize,
    ) -> EntryMask {
        fl_ensure_init(s);

        // 1. Capture pre-commit count for pre-alloc registered window.
        s.reg_count = s.count;

        // 2. Apply confirmed allocations and track newborn mask.
        assert!(
            do_alloc_count <= alloc_width,
            "FreeList: do_allocate count exceeds alloc_width"
        );
        assert!(
            s.head + (do_alloc_count as u64) <= s.tail,
            "FreeList: allocation underflow"
        );
        let mut newborn = ENTRY_MASK_EMPTY;
        let mut a = 0;
        while a < do_alloc_count {
            let slot = s.list[((s.head + a as u64) as usize) % SIZE];
            assert!(
                !mask_get(s.allocated, slot),
                "FreeList FL-1: double allocation of live slot"
            );
            s.allocated = mask_set(s.allocated, slot);
            newborn = mask_set(newborn, slot);
            a += 1;
        }
        s.head += do_alloc_count as u64;
        s.count -= do_alloc_count;

        // 3. Drain up to FREE_WIDTH previously pending free bits (ascending index, det=1).
        let mut drained = 0usize;
        let mut drained_mask = ENTRY_MASK_EMPTY;
        let mut idx = 0usize;
        while idx < SIZE && drained < FREE_WIDTH {
            if mask_get(s.free_mask, idx) {
                let tail_pos = (s.tail as usize) % SIZE;
                s.list[tail_pos] = idx;
                s.tail += 1;
                s.count += 1;
                s.free_mask = mask_clear(s.free_mask, idx);
                drained_mask = mask_set(drained_mask, idx);
                drained += 1;
            }
            idx += 1;
        }

        // 4. Accept incoming free mask at full width (becomes drain-eligible next cycle).
        if !mask_is_empty(incoming_free) {
            let mut b = 0usize;
            while b < 128 {
                if mask_get(incoming_free, b) {
                    assert!(b < SIZE, "FreeList free: index out of range");
                    assert!(
                        !mask_get(newborn, b),
                        "FreeList FL-1: cannot free newborn slot in same cycle"
                    );
                    assert!(
                        !mask_get(s.free_mask, b),
                        "FreeList FL-1: duplicate free while pending"
                    );
                    assert!(
                        mask_get(s.allocated, b),
                        "FreeList FL-1: free of already-free entry"
                    );
                    s.allocated = mask_clear(s.allocated, b);
                    s.free_mask = mask_set(s.free_mask, b);
                }
                b += 1;
            }
        }
        drained_mask
    }

    // ---- Banked FreeList helpers (LSQ-56, DEV3-S3: arbitrary bank_depth <= CAP) ----

    pub fn fl_ensure_init_depth<const CAP: usize>(s: &mut FreeListState<CAP>, depth: usize) {
        assert!(depth > 0 && depth <= CAP && depth <= 128, "BankFreeList: invalid depth");
        if s.boot {
            let mut i = 0;
            while i < depth {
                s.list[i] = i;
                i += 1;
            }
            s.head = 0;
            s.tail = depth as u64;
            s.count = depth;
            s.reg_count = depth;
            s.free_mask = ENTRY_MASK_EMPTY;
            s.allocated = ENTRY_MASK_EMPTY;
            s.boot = false;
        }
    }

    pub fn fl_free_count_depth<const CAP: usize>(s: &FreeListState<CAP>, depth: usize) -> usize {
        if s.boot {
            depth
        } else {
            s.count
        }
    }

    pub fn fl_can_allocate_depth<const CAP: usize>(
        s: &FreeListState<CAP>,
        depth: usize,
        offset: usize,
        prior_confirmed: usize,
        pre_alloc: bool,
        alloc_width: usize,
    ) -> bool {
        let _ = alloc_width;
        let base = if s.boot {
            depth
        } else if pre_alloc {
            s.reg_count
        } else {
            s.count
        };
        let avail = base.saturating_sub(prior_confirmed);
        offset < avail
    }

    pub fn fl_allocate_slot_depth<const CAP: usize>(
        s: &FreeListState<CAP>,
        depth: usize,
        offset: usize,
        prior_confirmed: usize,
    ) -> usize {
        if s.boot {
            let idx = offset.wrapping_add(prior_confirmed);
            assert!(idx < depth, "BankFreeList: allocate_slot out of range");
            return idx;
        }
        let pos = s.head.wrapping_add((offset.wrapping_add(prior_confirmed)) as u64);
        assert!(pos < s.tail, "BankFreeList: allocate_slot underflow");
        s.list[(pos as usize) % depth]
    }

    pub fn fl_commit_step_depth<const CAP: usize>(
        s: &mut FreeListState<CAP>,
        depth: usize,
        do_alloc_count: usize,
        incoming_free: EntryMask,
        alloc_width: usize,
    ) -> EntryMask {
        fl_ensure_init_depth(s, depth);
        s.reg_count = s.count;

        assert!(
            do_alloc_count <= alloc_width,
            "BankFreeList: do_allocate count exceeds alloc_width"
        );
        assert!(
            s.head.wrapping_add(do_alloc_count as u64) <= s.tail,
            "BankFreeList: allocation underflow"
        );
        let mut newborn = ENTRY_MASK_EMPTY;
        let mut a = 0;
        while a < do_alloc_count {
            let slot = s.list[(s.head.wrapping_add(a as u64) as usize) % depth];
            assert!(
                !mask_get(s.allocated, slot),
                "BankFreeList FL-1: double allocation of live slot"
            );
            s.allocated = mask_set(s.allocated, slot);
            newborn = mask_set(newborn, slot);
            a += 1;
        }
        s.head = s.head.wrapping_add(do_alloc_count as u64);
        s.count = s.count.wrapping_sub(do_alloc_count);

        let mut drained = 0usize;
        let mut drained_mask = ENTRY_MASK_EMPTY;
        let mut idx = 0usize;
        while idx < depth && drained < FREE_WIDTH {
            if mask_get(s.free_mask, idx) {
                let tail_pos = (s.tail as usize) % depth;
                s.list[tail_pos] = idx;
                s.tail = s.tail.wrapping_add(1);
                s.count = s.count.wrapping_add(1);
                s.free_mask = mask_clear(s.free_mask, idx);
                drained_mask = mask_set(drained_mask, idx);
                drained += 1;
            }
            idx += 1;
        }

        if !mask_is_empty(incoming_free) {
            let mut b = 0usize;
            while b < depth {
                if mask_get(incoming_free, b) {
                    assert!(
                        !mask_get(newborn, b),
                        "BankFreeList FL-1: cannot free newborn slot in same cycle"
                    );
                    assert!(
                        !mask_get(s.free_mask, b),
                        "BankFreeList FL-1: duplicate free while pending"
                    );
                    assert!(
                        mask_get(s.allocated, b),
                        "BankFreeList FL-1: free of already-free entry"
                    );
                    s.allocated = mask_clear(s.allocated, b);
                    s.free_mask = mask_set(s.free_mask, b);
                }
                b += 1;
            }
        }
        drained_mask
    }

    /// 8-bit chunk summary of a 64-bit line `byte_present` bitmap (RAW §0, LSQ-63).
    pub fn chunk_summary_8(byte_present: u64) -> u8 {
        let mut out = 0u8;
        let mut c = 0u32;
        while c < 8 {
            if (byte_present.wrapping_shr(c * 8) & 0xFF) != 0 {
                out |= 1u8.wrapping_shl(c);
            }
            c += 1;
        }
        out
    }

    /// Producer-computed inclusive restart boundary for multi-uop vector loads (LSQ-98, ADR-0014):
    /// `max_age(rob_head, rob_idx - uop_idx)` in `rob_id_w` ring space.
    pub fn compute_vec_restart_boundary(
        rob_head: u32,
        rob_idx: u32,
        uop_idx: u8,
        rob_id_w: u32,
    ) -> u32 {
        let mask = 1u32.wrapping_shl(rob_id_w).wrapping_sub(1);
        let base = rob_idx.wrapping_sub(uop_idx as u32) & mask;
        let head = rob_head & mask;
        if crate::cl::lsq_v2::types::pure::is_before(base, head, rob_id_w) {
            head
        } else {
            base
        }
    }

    // ---- CAM match helpers (LQSupport §3.3) ----

    /// Kind 1 (`violation_match`, RAW): compare `key[23:2]` (line number) only.
    pub fn cam_violation_match<const SIZE: usize>(keys: &[u64; SIZE], query_key: u32) -> EntryMask {
        let q_line = (query_key >> 2) & ((1u32 << 22) - 1);
        let mut out = ENTRY_MASK_EMPTY;
        let mut i = 0;
        while i < SIZE {
            let e_line = ((keys[i] as u32) >> 2) & ((1u32 << 22) - 1);
            if e_line == q_line {
                out = mask_set(out, i);
            }
            i += 1;
        }
        out
    }

    /// Kind 2 & 3 (`release_violation_match` / `release_match`, RAR): exact 16-bit hash equality.
    pub fn cam_exact_match_16<const SIZE: usize>(keys: &[u64; SIZE], query_key: u16) -> EntryMask {
        let q = query_key as u64;
        let mut out = ENTRY_MASK_EMPTY;
        let mut i = 0;
        while i < SIZE {
            if (keys[i] & 0xFFFF) == q {
                out = mask_set(out, i);
            }
            i += 1;
        }
        out
    }

    /// Mask CAM (`overlap_match`, RAW): `(query_mask & entry_mask) != 0`.
    pub fn cam_overlap_match<const SIZE: usize>(masks: &[u64; SIZE], query_mask: u64) -> EntryMask {
        let mut out = ENTRY_MASK_EMPTY;
        let mut i = 0;
        while i < SIZE {
            if (masks[i] & query_mask) != 0 {
                out = mask_set(out, i);
            }
            i += 1;
        }
        out
    }

    /// Apply delayed-write batch to a CAM (`DELAY == 1` for RAR, `DELAY == 2` for RAW).
    /// Asserts no same-cycle double write to the same `entry_id` (LQSupport §3.4).
    pub fn cam_commit_writes<const SIZE: usize, const W_CAP: usize>(
        s: &mut CamState<SIZE, W_CAP>,
        incoming: &[CamWriteReq; W_CAP],
        incoming_len: usize,
        num_w_delay: usize,
    ) {
        assert!(
            num_w_delay == 1 || num_w_delay == 2,
            "LqPAddrModule/LqMaskModule: num_w_delay must be 1 or 2"
        );

        // Check for same-cycle double write to one entry_id.
        let mut seen = ENTRY_MASK_EMPTY;
        let mut i = 0;
        while i < incoming_len {
            let req = incoming[i];
            if req.valid {
                assert!(req.entry_id < SIZE, "CAM write entry_id out of range");
                assert!(
                    !mask_get(seen, req.entry_id),
                    "CAM write: same-cycle double write to same entry_id"
                );
                seen = mask_set(seen, req.entry_id);
            }
            i += 1;
        }

        if num_w_delay == 1 {
            let mut k = 0;
            while k < incoming_len {
                let req = incoming[k];
                if req.valid {
                    s.read_keys[req.entry_id] = req.key;
                    s.cam_keys[req.entry_id] = req.key;
                }
                k += 1;
            }
        } else {
            // Delay 2: previous cycle's delay_buf becomes CAM-visible now.
            let mut d = 0;
            while d < s.delay_len {
                let req = s.delay_buf[d];
                if req.valid {
                    s.cam_keys[req.entry_id] = req.key;
                }
                s.delay_buf[d] = CAM_WRITE_REQ_EMPTY;
                d += 1;
            }
            s.delay_len = 0;

            // Incoming writes update read_keys (1-cycle RegEnable) and enter delay_buf.
            let mut k = 0;
            while k < incoming_len {
                let req = incoming[k];
                if req.valid {
                    s.read_keys[req.entry_id] = req.key;
                    s.delay_buf[s.delay_len] = req;
                    s.delay_len += 1;
                }
                k += 1;
            }
        }
    }
}

// ---- Standalone Ratchet CL components for per-block tests & composition ----

/// Standalone Ratchet CL FreeList component (LQSupport §1.1).
#[cl_component]
pub struct LqFreeListCL<const SIZE: usize, const ALLOC_W: usize> {
    #[state(default = FreeListState {
        list: [0; SIZE],
        head: 0,
        tail: 0,
        count: 0,
        reg_count: 0,
        free_mask: ENTRY_MASK_EMPTY,
        allocated: ENTRY_MASK_EMPTY,
        boot: true,
    })]
    pub state: FreeListState<SIZE>,

    #[pending]
    pending_alloc: Pending<usize>,
    #[pending]
    pending_free: Pending<EntryMask>,

    pub enable_pre_alloc: bool,
}

impl<const SIZE: usize, const ALLOC_W: usize> LqFreeListCL<SIZE, ALLOC_W> {
    pub fn construct(enable_pre_alloc: bool) -> Self {
        let mut s = Self::cl_new(enable_pre_alloc);
        s.state = FreeListState::initialized();
        s
    }
}

#[cl_impl]
impl<const SIZE: usize, const ALLOC_W: usize> LqFreeListCL<SIZE, ALLOC_W> {
    #[callee]
    pub fn can_allocate(&self, offset: usize) -> bool {
        pure::fl_can_allocate(&self.state, offset, 0, self.enable_pre_alloc, ALLOC_W)
    }

    #[callee]
    pub fn allocate_slot(&self, offset: usize) -> usize {
        pure::fl_allocate_slot(&self.state, offset, 0)
    }

    #[callee]
    pub fn do_allocate(&mut self, count: usize) {
        self.pending_alloc.set(count);
    }

    #[callee]
    pub fn free(&mut self, mask: EntryMask) {
        self.pending_free.set(mask);
    }

    #[callee]
    pub fn empty(&self) -> bool {
        pure::fl_empty(&self.state)
    }

    #[callee]
    pub fn valid_count(&self) -> usize {
        pure::fl_valid_count(&self.state)
    }

    #[commit]
    pub fn commit_state(&mut self) {
        let alloc_cnt = self.pending_alloc.try_consume().unwrap_or(0);
        let free_mask = self.pending_free.try_consume().unwrap_or(ENTRY_MASK_EMPTY);
        pure::fl_commit_step(&mut self.state, alloc_cnt, free_mask, ALLOC_W);
    }
}

/// Standalone Ratchet CL `LqPAddrModule` component (LQSupport §1.2).
#[cl_component]
pub struct LqPAddrModuleCL<const SIZE: usize, const W_CAP: usize = 4> {
    #[state(default = CamState {
        read_keys: [0; SIZE],
        cam_keys: [0; SIZE],
        delay_buf: [CAM_WRITE_REQ_EMPTY; W_CAP],
        delay_len: 0,
    })]
    pub cam: CamState<SIZE, W_CAP>,

    #[pending]
    pending_writes: PendingBatch<CamWriteReq, W_CAP>,

    pub num_w_delay: usize,
}

impl<const SIZE: usize, const W_CAP: usize> LqPAddrModuleCL<SIZE, W_CAP> {
    pub fn construct(num_w_delay: usize) -> Self {
        assert!(
            num_w_delay == 1 || num_w_delay == 2,
            "LqPAddrModuleCL: num_w_delay must be 1 (RAR) or 2 (RAW)"
        );
        Self::cl_new(num_w_delay)
    }
}

#[cl_impl]
impl<const SIZE: usize, const W_CAP: usize> LqPAddrModuleCL<SIZE, W_CAP> {
    #[callee]
    pub fn write(&mut self, req: CamWriteReq) {
        self.pending_writes.push(req);
    }

    #[callee]
    pub fn read(&self, entry_id: usize) -> u64 {
        assert!(entry_id < SIZE, "LqPAddrModuleCL::read out of range");
        self.cam.read_keys[entry_id]
    }

    #[callee]
    pub fn violation_match(&self, query_key: u32) -> EntryMask {
        pure::cam_violation_match(&self.cam.cam_keys, query_key)
    }

    #[callee]
    pub fn release_violation_match(&self, query_key: u16) -> EntryMask {
        pure::cam_exact_match_16(&self.cam.cam_keys, query_key)
    }

    #[callee]
    pub fn release_match(&self, hashed_line_key: u16) -> EntryMask {
        pure::cam_exact_match_16(&self.cam.cam_keys, hashed_line_key)
    }

    #[commit]
    pub fn commit_writes(&mut self) {
        let mut incoming = [CAM_WRITE_REQ_EMPTY; W_CAP];
        let mut len = 0usize;
        for req in self.pending_writes.drain() {
            incoming[len] = req;
            len += 1;
        }
        pure::cam_commit_writes(&mut self.cam, &incoming, len, self.num_w_delay);
    }
}

/// Standalone Ratchet CL `LqMaskModule` component (LQSupport §1.3).
#[cl_component]
pub struct LqMaskModuleCL<const SIZE: usize, const W_CAP: usize = 4> {
    #[state(default = CamState {
        read_keys: [0; SIZE],
        cam_keys: [0; SIZE],
        delay_buf: [CAM_WRITE_REQ_EMPTY; W_CAP],
        delay_len: 0,
    })]
    pub cam: CamState<SIZE, W_CAP>,

    #[pending]
    pending_writes: PendingBatch<CamWriteReq, W_CAP>,

    pub num_w_delay: usize,
}

impl<const SIZE: usize, const W_CAP: usize> LqMaskModuleCL<SIZE, W_CAP> {
    pub fn construct(num_w_delay: usize) -> Self {
        assert!(
            num_w_delay == 1 || num_w_delay == 2,
            "LqMaskModuleCL: num_w_delay must be 1 or 2"
        );
        Self::cl_new(num_w_delay)
    }
}

#[cl_impl]
impl<const SIZE: usize, const W_CAP: usize> LqMaskModuleCL<SIZE, W_CAP> {
    #[callee]
    pub fn write(&mut self, req: CamWriteReq) {
        self.pending_writes.push(req);
    }

    #[callee]
    pub fn read(&self, entry_id: usize) -> u64 {
        assert!(entry_id < SIZE, "LqMaskModuleCL::read out of range");
        self.cam.read_keys[entry_id]
    }

    #[callee]
    pub fn overlap_match(&self, query_mask: u64) -> EntryMask {
        pure::cam_overlap_match(&self.cam.cam_keys, query_mask)
    }

    #[commit]
    pub fn commit_writes(&mut self) {
        let mut incoming = [CAM_WRITE_REQ_EMPTY; W_CAP];
        let mut len = 0usize;
        for req in self.pending_writes.drain() {
            incoming[len] = req;
            len += 1;
        }
        pure::cam_commit_writes(&mut self.cam, &incoming, len, self.num_w_delay);
    }
}
