//! ROBCL: Reorder Buffer, converted from `rob_cl.py` (`ROB_Block_Spec.md`).
//!
//! Architecture & invariants:
//! - Per-thread circular ring buffer with SMT policy (`ROB_POLICY_DYNAMIC`,
//!   `ROB_POLICY_PARTITIONED`, `ROB_POLICY_THRESHOLD`), P1 `rob_idx` slot
//!   identity, P7 position-domain tracking (`alloc_count`, `last_retired_alloc_no`,
//!   `squashed_pos`, `walk_sq_pos`), and P8 2-bit `ckpt_gen` wrap counter.
//! - ADR-0034 / ADR-0046 SRE pool (`SRE_IDLE` / `SRE_ACTIVE` / `SRE_SQUASHING`):
//!   `rob_insert` allocates/extends the active SRE and backpressures (`ack=false`)
//!   on SRE exhaustion; `rob_squash` transitions/monotonically lowers SRE
//!   boundaries; `rob_retire` drains SREs when `last_retired_alloc_no >= youngest_pos`.
//! - ADR-0005 / P5 / P7 simultaneous 2-phase `rob_squash_walk`:
//!   * Phase 2 (forward replay): `head -> SQ_pos` oldest->youngest, not FIP-limited.
//!   * Phase 3 (free-on-complete): persistent full-window youngest->oldest rescan
//!     emitting `in_sre_union && can_commit && !reclaimed` (FIP-limited), stamping
//!     `reclaimed` for free-once across overlapping ranges.
//! - ADR-0040 Mechanism-1 (per-entry `trap_updates`) & Mechanism-2 (shared
//!   per-thread oldest non-squashed `FaultSlot`).
//! - ADR-0048 O(1) `rob_peek` with wrap-safe `in_window && !is_squashed` check,
//!   plus N-wide `rob_read_head` contiguous batch export.

use crate::cl::params::{
    COMMIT_WIDTH, INSERT_WIDTH, MAX_CHECKPOINTS, MAX_DEST_REGS, MAX_MISC_REGS, MAX_THREADS,
    MAX_WIDTH, ROB_SIZE, SQUASH_WIDTH,
};
use crate::cl::types::{
    FaultInfo, PhysRegId, ROBCkptRestoreReq, ROBCkptRestoreResp, ROBCkptSaveReq, ROBCkptSaveResp,
    ROBClearCanCommitReq, ROBClearCanCommitResp, ROBFindReq, ROBFindResp,
    ROBReadHeadReq, ROBReadHeadResp, ROBRetireReq, ROBRetireResp, ROBSquashReq,
    ROBSquashResp, RegId, RenameROBInsertReq, RenameROBInsertResp, RenameROBSquashWalkReq,
    RenameROBSquashWalkResp, SreShadowEntry, SreThreadShadow, TrapUpdateSet, WBToROBUpdate,
    FAULT_NONE, NUM_SRES, PHYS_REG_ZERO, REG_ID_ZERO, SRE_ACTIVE, SRE_IDLE,
    SRE_SHADOW_EMPTY, SRE_SQUASHING, SRE_THREAD_SHADOW_EMPTY,
};
use ratchet::{cl_component, cl_impl, probe, ClTrace, Pending, PendingBatch, ProbeState, ProbeVal};

pub const ROB_POLICY_DYNAMIC: u8 = 0;
pub const ROB_POLICY_PARTITIONED: u8 = 1;
pub const ROB_POLICY_THRESHOLD: u8 = 2;

pub const ROB_STATUS_IDLE: u8 = 0;
pub const ROB_STATUS_RUNNING: u8 = 1;
pub const ROB_STATUS_SQUASHING: u8 = 2;

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct FaultSlot {
    pub seqnum: ProbeVal<u64>,
    pub rob_idx: usize,
    pub rob_gen: u8,
    pub fault: FaultInfo,
    pub trap_updates: Option<TrapUpdateSet>,
}

pub const FAULT_SLOT_EMPTY: FaultSlot = FaultSlot {
    seqnum: ProbeVal::new(0),
    rob_idx: 0,
    rob_gen: 0,
    fault: FAULT_NONE,
    trap_updates: None,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SreRecord {
    pub state: u8,
    pub youngest_pos: i64,
    pub boundary_pos: i64,
}

pub const SRE_RECORD_EMPTY: SreRecord = SreRecord {
    state: SRE_IDLE,
    youngest_pos: 0,
    boundary_pos: 0,
};

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct ROBEntry {
    pub seqnum: ProbeVal<u64>,
    pub rob_idx: usize,
    pub rob_gen: u8,
    pub tid: usize,
    pub pc: u64,
    pub bb_idx: Option<u8>,
    pub inst_size: u8,
    pub is_squashed: bool,
    pub is_executed: bool,
    pub can_commit: bool,
    pub reclaimed: bool,
    pub fault: FaultInfo,
    pub num_dests: usize,
    pub flat_dest_reg: [RegId; MAX_DEST_REGS],
    pub phys_dest_reg: [PhysRegId; MAX_DEST_REGS],
    pub allocated_new: [bool; MAX_DEST_REGS],
    pub is_store: bool,
    pub is_load: bool,
    pub is_atomic: bool,
    pub is_lr: bool,
    pub is_sc: bool,
    pub inst_word: u32,
    pub strictly_ordered: bool,
    pub serialize_after: bool,
    pub mmu_fence: Option<crate::cl::types::MMUFence>,
    pub num_misc_dests: usize,
    pub dest_misc_reg_idx: [u16; MAX_MISC_REGS],
    pub dest_misc_reg_val: [u64; MAX_MISC_REGS],
    pub dest_fflags_val: u8,
    pub trap_updates: Option<TrapUpdateSet>,
    pub branch_type: u8,
    pub is_uncond: bool,
    pub uop_idx: u8,
    pub is_last_uop: bool,
    pub has_ckpt: bool,
    pub ckpt_id: u8,
}

pub const ROB_ENTRY_EMPTY: ROBEntry = ROBEntry {
    uop_idx: 0,
    is_last_uop: true,
    has_ckpt: false,
    ckpt_id: 0,
    seqnum: ProbeVal::new(0),
    rob_idx: 0,
    rob_gen: 0,
    tid: 0,
    pc: 0,
    bb_idx: None,
    inst_size: 4,
    is_squashed: false,
    is_executed: false,
    can_commit: false,
    reclaimed: false,
    fault: FAULT_NONE,
    num_dests: 0,
    flat_dest_reg: [REG_ID_ZERO; MAX_DEST_REGS],
    phys_dest_reg: [PHYS_REG_ZERO; MAX_DEST_REGS],
    allocated_new: [false; MAX_DEST_REGS],
    is_store: false,
    is_load: false,
    is_atomic: false,
    is_lr: false,
    is_sc: false,
    inst_word: 0,
    strictly_ordered: false,
    serialize_after: false,
    mmu_fence: None,
    num_misc_dests: 0,
    dest_misc_reg_idx: [0; MAX_MISC_REGS],
    dest_misc_reg_val: [0; MAX_MISC_REGS],
    dest_fflags_val: 0,
    trap_updates: None,
    branch_type: 0,
    is_uncond: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct SreUpdate {
    tid: usize,
    sid: usize,
    pos: i64,
    is_alloc: bool,
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
struct PendingReplayWalk {
    tid: usize,
    ptr: usize,
    rem: usize,
    in_progress: bool,
    sq: ProbeVal<u64>,
    ckpt_seqnum: ProbeVal<u64>,
    tail: usize,
    sq_pos: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct PendingFreeWalk {
    tid: usize,
    in_progress: bool,
}

#[ratchet::cl_pure]
pub mod pure {
    use ratchet::ProbeVal;
    use super::{FaultSlot, ROBEntry, SreRecord, ROB_ENTRY_EMPTY};
    use crate::cl::csr_file::{TRAP_IDX_MSTATUS, TRAP_IDX_PRV, TRAP_IDX_VCSR, TRAP_IDX_VL, TRAP_IDX_VTYPE};
    use crate::cl::params::{MAX_DEST_REGS, MAX_MISC_REGS};
    use crate::cl::types::{
        FaultInfo, ROBFindResp, ROBHeadInst, ROBInsertInst, ROBReadHeadResp, ROBSquashResp,
        RenameROBInsertResp, RenameROBSquashWalkResp, FAULT_NONE, NUM_SRES, PHYS_REG_ZERO,
        REG_ID_ZERO, ROB_HEAD_INST_EMPTY, SRE_SQUASHING,
    };

    pub fn empty_read_head_resp<const CMT_W: usize, const NT: usize>() -> ROBReadHeadResp<CMT_W, NT> {
        ROBReadHeadResp {
            head_inst: ROB_HEAD_INST_EMPTY,
            head_valid: false,
            head_ready: false,
            head_batch_insts: [ROB_HEAD_INST_EMPTY; CMT_W],
            head_batch_valid: [false; CMT_W],
            head_valid_per_thread: [false; NT],
            head_ready_per_thread: [false; NT],
            free_entries_per_thread: [0; NT],
            is_empty_per_thread: [false; NT],
            entries_changed: [false; NT],
            youngest_seqnum: [ProbeVal::new(0); NT],
            done_squashing_per_thread: [true; NT],
            alloc_ptr_per_thread: [0; NT],
            gen_per_thread: [0; NT],
            alloc_count_per_thread: [0; NT],
            max_entries_per_thread: [0; NT],
            last_retired_alloc_no_per_thread: [-1; NT],
            can_commit: false,
        }
    }

    pub fn empty_find_resp() -> ROBFindResp {
        ROBFindResp {
            found: false,
            inst: ROB_HEAD_INST_EMPTY,
        }
    }

    pub fn empty_insert_resp<const W: usize, const NT: usize>() -> RenameROBInsertResp<W, NT> {
        RenameROBInsertResp {
            ack: [false; W],
            free_entries: 0,
            is_full: false,
            is_empty: false,
            is_full_per_thread: [false; NT],
            is_empty_per_thread: [false; NT],
            sre_id: [0; W],
            rob_idx: [0; W],
            rob_alloc_no: [0; W],
            rob_gen: [0; W],
        }
    }

    pub fn empty_squash_resp<const NT: usize>() -> ROBSquashResp<NT> {
        ROBSquashResp {
            ack: false,
            done: [false; NT],
        }
    }

    pub fn empty_walk_resp<const SQ_W: usize>() -> RenameROBSquashWalkResp<SQ_W> {
        RenameROBSquashWalkResp {
            valid: [false; SQ_W],
            seqnum: [ProbeVal::new(0); SQ_W],
            num_dests: [0; SQ_W],
            phase: [-1; SQ_W],
            arch_reg: [[REG_ID_ZERO; MAX_DEST_REGS]; SQ_W],
            allocated_new: [[false; MAX_DEST_REGS]; SQ_W],
            new_phys_reg: [[PHYS_REG_ZERO; MAX_DEST_REGS]; SQ_W],
            replay_walk_done: false,
            free_walk_done: false,
            abort: false,
        }
    }

    pub fn phys_index(policy: u8, rob_sz: usize, part_sz: usize, tid: usize, ptr: usize) -> usize {
        if policy == 0 {
            ptr % rob_sz
        } else {
            tid.wrapping_mul(part_sz).wrapping_add(ptr) % rob_sz
        }
    }

    pub fn alloc_no_of(
        rob_idx: usize,
        tail_ptr: usize,
        count: usize,
        max_e: usize,
        alloc_count: i64,
    ) -> i64 {
        if max_e == 0 {
            return 0;
        }
        let raw = tail_ptr.wrapping_add(max_e).wrapping_sub(rob_idx % max_e) % max_e;
        let age = if raw == 0 && count == max_e {
            max_e
        } else {
            raw
        };
        alloc_count.wrapping_sub(age as i64)
    }

    pub fn in_sre_union(sres: &[SreRecord; NUM_SRES], alloc_no: i64) -> bool {
        let mut sid = 0;
        while sid < NUM_SRES {
            let s = sres[sid];
            if s.state == SRE_SQUASHING && alloc_no > s.boundary_pos && alloc_no <= s.youngest_pos {
                return true;
            }
            sid += 1;
        }
        false
    }

    pub fn fill_head_inst(entry: &ROBEntry, slot: &FaultSlot, alloc_no: i64) -> ROBHeadInst {
        let mut h = ROB_HEAD_INST_EMPTY;
        h.seqnum = entry.seqnum;
        h.rob_idx = entry.rob_idx;
        h.rob_gen = entry.rob_gen;
        h.alloc_no = alloc_no;
        h.tid = entry.tid;
        h.pc = entry.pc;
        h.bb_idx = entry.bb_idx;
        h.inst_size = entry.inst_size;
        h.can_commit = entry.can_commit;
        h.status = if entry.is_squashed {
            2
        } else if entry.can_commit {
            1
        } else {
            0
        };
        h.executed = entry.is_executed;
        h.num_dests = entry.num_dests;
        h.flat_dest_reg = entry.flat_dest_reg;
        h.phys_dest_reg = entry.phys_dest_reg;
        h.allocated_new = entry.allocated_new;

        let use_slot =
            slot.fault.fault_valid && slot.rob_idx == entry.rob_idx && slot.rob_gen == entry.rob_gen;
        h.fault = if use_slot { slot.fault } else { entry.fault };
        let tu = if use_slot {
            slot.trap_updates
        } else {
            entry.trap_updates
        };
        if let Some(t) = tu {
            if t.present[TRAP_IDX_PRV] {
                h.trap_prv = Some(t.values[TRAP_IDX_PRV]);
            }
            if t.present[TRAP_IDX_MSTATUS] {
                h.trap_mstatus = Some(t.values[TRAP_IDX_MSTATUS]);
            }
            if t.present[TRAP_IDX_VL] {
                h.trap_vl = Some(t.values[TRAP_IDX_VL]);
            }
            if t.present[TRAP_IDX_VTYPE] {
                h.trap_vtype = Some(t.values[TRAP_IDX_VTYPE]);
            }
            if t.present[TRAP_IDX_VCSR] {
                h.trap_vcsr = Some(t.values[TRAP_IDX_VCSR]);
            }
        }

        h.is_store = entry.is_store;
        h.is_load = entry.is_load;
        h.is_atomic = entry.is_atomic;
        h.is_lr = entry.is_lr;
        h.is_sc = entry.is_sc;
        h.strictly_ordered = entry.strictly_ordered;
        h.serialize_after = entry.serialize_after;
        h.mmu_fence = entry.mmu_fence;
        h.num_misc_dests = entry.num_misc_dests;
        h.dest_misc_reg_idx = entry.dest_misc_reg_idx;
        h.dest_misc_reg_val = entry.dest_misc_reg_val;
        h.dest_fflags_val = entry.dest_fflags_val;
        h.branch_type = entry.branch_type;
        h.is_uncond = entry.is_uncond;
        h.uop_idx = entry.uop_idx;
        h.is_last_uop = entry.is_last_uop;
        h
    }

    pub fn build_entry(
        inst: &ROBInsertInst,
        rob_idx: usize,
        rob_gen: u8,
        set_can_commit: bool,
        set_executed: bool,
        allocated_new: [bool; MAX_DEST_REGS],
    ) -> ROBEntry {
        let mut e = ROB_ENTRY_EMPTY;
        e.seqnum = inst.seqnum;
        e.rob_idx = rob_idx;
        e.rob_gen = rob_gen;
        e.tid = inst.tid;
        e.pc = inst.pc;
        e.bb_idx = inst.bb_idx;
        e.inst_size = if inst.inst_size == 0 {
            4
        } else {
            inst.inst_size
        };
        e.num_dests = if inst.num_dests > MAX_DEST_REGS {
            MAX_DEST_REGS
        } else {
            inst.num_dests
        };
        e.flat_dest_reg = inst.flat_dest_reg;
        e.phys_dest_reg = inst.phys_dest_reg;
        e.allocated_new = allocated_new;
        e.is_store = inst.is_store;
        e.is_load = inst.is_load;
        e.is_atomic = inst.is_atomic;
        e.is_sc = inst.is_sc;
        e.inst_word = inst.inst_word;
        e.is_lr = inst.is_lr
            || ((inst.inst_word & 0x7F) == 0x2F && (inst.inst_word.wrapping_shr(27) & 0x1F) == 0x2);
        e.strictly_ordered = inst.strictly_ordered;
        e.serialize_after = inst.serialize_after;
        e.num_misc_dests = if inst.num_misc_dests > MAX_MISC_REGS {
            MAX_MISC_REGS
        } else {
            inst.num_misc_dests
        };
        e.dest_misc_reg_idx = inst.dest_misc_reg_idx;
        e.is_squashed = false;
        e.is_executed = set_executed;
        e.can_commit = set_can_commit;
        e.reclaimed = false;
        e.trap_updates = None;
        e.fault = if inst.fault != 0 {
            FaultInfo {
                fault_valid: true,
                fault_code: inst.fault,
                fault_addr: if inst.fault_addr != 0 {
                    inst.fault_addr
                } else {
                    inst.pc
                },
                fault_addr2: inst.fault_addr2,
                fault_inst: inst.fault_inst,
            }
        } else {
            FAULT_NONE
        };
        e.branch_type = inst.branch_type;
        e.is_uncond = inst.is_uncond;
        e.uop_idx = inst.uop_idx;
        e.is_last_uop = inst.is_last_uop;
        e
    }
}

#[cl_component]
pub struct ROBCL<
    const ROB_SZ: usize = ROB_SIZE,
    const NT: usize = MAX_THREADS,
    const INS_W: usize = INSERT_WIDTH,
    const CMT_W: usize = COMMIT_WIDTH,
    const SQ_W: usize = SQUASH_WIDTH,
    const NUM_CKPTS: usize = MAX_CHECKPOINTS,
> {
    // Per-thread ring pointers & occupancy.
    #[state(default = [0; NT])]
    pub state_head_ptr: [usize; NT],
    #[state(default = [0; NT])]
    pub state_tail_ptr: [usize; NT],
    #[state(default = [0; NT])]
    pub state_count: [usize; NT],
    #[state(default = [ROB_SZ; NT])]
    pub state_max_entries: [usize; NT],
    #[state(default = [ProbeVal::new(0); NT])]
    pub state_youngest_seqnum: [ProbeVal<u64>; NT],

    // P7 position-domain tracking.
    #[state(default = [0; NT])]
    pub state_alloc_count: [i64; NT],
    #[state(default = [-1; NT])]
    pub state_last_retired_alloc_no: [i64; NT],
    #[state(default = [0; NT])]
    pub state_squashed_pos: [i64; NT],
    #[state(default = [0; NT])]
    pub state_walk_sq_pos: [i64; NT],
    #[state(default = [-1; NT])]
    pub state_ckpt_alloc_no: [i64; NT],
    #[state(default = [0; NUM_CKPTS])]
    pub state_ckpt_alloc_no_slots: [i64; NUM_CKPTS],

    // Status, squash, walk, checkpoint metadata.
    #[state(default = [ROB_STATUS_IDLE; NT])]
    pub state_rob_status: [u8; NT],
    #[state(default = [true; NT])]
    pub state_done_squashing: [bool; NT],
    #[state(default = [ProbeVal::new(0); NT])]
    pub state_squashed_seqnum: [ProbeVal<u64>; NT],
    #[state(default = [0; NT])]
    pub state_squash_it: [usize; NT],
    #[state(default = [false; NT])]
    pub state_replay_walk_in_progress: [bool; NT],
    #[state(default = [false; NT])]
    pub state_free_walk_in_progress: [bool; NT],
    #[state(default = [0; NT])]
    pub state_replay_walk_ptr: [usize; NT],
    #[state(default = [0; NT])]
    pub state_replay_walk_rem: [usize; NT],
    #[state(default = [ProbeVal::new(0); NT])]
    pub state_walk_sq: [ProbeVal<u64>; NT],
    #[state(default = [ProbeVal::new(0); NT])]
    pub state_walk_ckpt_seqnum: [ProbeVal<u64>; NT],
    #[state(default = [0; NT])]
    pub state_walk_tail: [usize; NT],
    #[state(default = [ProbeVal::new(0); NT])]
    pub state_ckpt_seqnum: [ProbeVal<u64>; NT],
    #[state(default = [0; NT])]
    pub state_ckpt_slot_index: [usize; NT],
    #[state(default = [0; NT])]
    pub state_ckpt_gen: [u8; NT],
    #[state(default = [false; NT])]
    pub state_entries_changed: [bool; NT],
    #[probe(state, layer = "perf", default = 0)]
    pub state_perf_squashes: ProbeState<u64>,

    // ROB storage, ADR-0040 Mechanism-2 fault slot, and ADR-0034 SRE pool.
    #[state(default = [ROB_ENTRY_EMPTY; ROB_SZ])]
    pub state_rob_entries: [ROBEntry; ROB_SZ],
    #[state(default = [FAULT_SLOT_EMPTY; NT])]
    pub state_fault_info: [FaultSlot; NT],
    #[state(default = [[SRE_RECORD_EMPTY; NUM_SRES]; NT])]
    pub state_sre_list: [[SreRecord; NUM_SRES]; NT],
    #[state(default = [None; NT])]
    pub state_dispatching_sre_id: [Option<usize>; NT],
    #[state(default = [ProbeVal::new(0); NT])]
    pub state_committed_seqnum: [ProbeVal<u64>; NT],

    // Layer-1 pending buffers (written by #[callee], consumed by #[commit]).
    #[pending]
    pending_insert: Pending<(RenameROBInsertReq<INS_W>, [bool; INS_W])>,
    #[pending]
    pending_sre_updates: PendingBatch<SreUpdate, { 2 * INSERT_WIDTH }>,
    #[pending]
    pending_retire: Pending<ROBRetireReq>,
    #[pending]
    pending_squash: Pending<(ROBSquashReq, usize)>,
    #[pending]
    pending_clear_cc: Pending<ROBClearCanCommitReq>,
    #[pending]
    pending_wb_update: Pending<WBToROBUpdate<MAX_WIDTH, MAX_DEST_REGS>>,
    #[pending]
    pending_replay_walk: Pending<PendingReplayWalk>,
    #[pending]
    pending_free_walk: Pending<PendingFreeWalk>,
    #[pending]
    pending_reclaims: PendingBatch<(usize, usize), { 2 * SQUASH_WIDTH }>,
    #[pending]
    pending_ckpt_save: Pending<ROBCkptSaveReq>,
    #[pending]
    pending_ckpt_restore: Pending<ROBCkptRestoreReq>,

    // Construct-time configuration.
    pub policy: u8,
    pub partition_size: usize,
    pub smt_threshold: usize,
}

impl<
        const ROB_SZ: usize,
        const NT: usize,
        const INS_W: usize,
        const CMT_W: usize,
        const SQ_W: usize,
        const NUM_CKPTS: usize,
    > ROBCL<ROB_SZ, NT, INS_W, CMT_W, SQ_W, NUM_CKPTS>
{
    pub fn construct(policy: u8, smt_threshold: usize) -> Self {
        assert!(ROB_SZ >= 4 && NT >= 1 && INS_W >= 1 && CMT_W >= 1 && SQ_W >= 1);
        let partition_size = ROB_SZ.wrapping_add(NT.wrapping_sub(1)) / NT;
        let mut rob = Self::cl_new(policy, partition_size, smt_threshold);
        let max_e = if policy == ROB_POLICY_PARTITIONED {
            ROB_SZ / NT
        } else if policy == ROB_POLICY_THRESHOLD {
            smt_threshold.min(ROB_SZ)
        } else {
            ROB_SZ
        };
        let mut t = 0;
        while t < NT {
            rob.state_max_entries[t] = max_e;
            t += 1;
        }
        rob
    }
}

#[cl_impl]
impl<
        const ROB_SZ: usize,
        const NT: usize,
        const INS_W: usize,
        const CMT_W: usize,
        const SQ_W: usize,
        const NUM_CKPTS: usize,
    > ROBCL<ROB_SZ, NT, INS_W, CMT_W, SQ_W, NUM_CKPTS>
{
    fn is_full(&self, counts: &[usize; NT], tid: usize) -> bool {
        if self.policy == ROB_POLICY_DYNAMIC {
            let mut total = 0usize;
            let mut t = 0;
            while t < NT {
                total = total.wrapping_add(counts[t]);
                t += 1;
            }
            total >= ROB_SZ
        } else {
            counts[tid] >= self.state_max_entries[tid]
        }
    }

    fn free_entries(&self, counts: &[usize; NT], tid: usize) -> usize {
        if self.policy == ROB_POLICY_DYNAMIC {
            let mut total = 0usize;
            let mut t = 0;
            while t < NT {
                total = total.wrapping_add(counts[t]);
                t += 1;
            }
            let cap = ROB_SZ;
            cap.saturating_sub(total)
        } else {
            self.state_max_entries[tid].saturating_sub(counts[tid])
        }
    }

    #[callee]
    pub fn get_inflight_count(&self, tid: usize) -> usize {
        if tid < NT {
            self.state_count[tid]
        } else {
            0
        }
    }

    /// ADR-0034 §2/§6: combinational SRE shadow export for IQ & Commit.
    #[callee]
    pub fn rob_sre_query(&self) -> [SreThreadShadow; NT] {
        let mut out = [SRE_THREAD_SHADOW_EMPTY; NT];
        let mut t = 0;
        while t < NT {
            let mut entries = [SRE_SHADOW_EMPTY; NUM_SRES];
            let me = self.state_max_entries[t];
            let mut sid = 0;
            while sid < NUM_SRES {
                let s = self.state_sre_list[t][sid];
                entries[sid] = SreShadowEntry {
                    state: s.state,
                    boundary: s.boundary_pos as u64,
                    boundary_pos: s.boundary_pos,
                    alloc_count: self.state_alloc_count[t],
                    tail_ptr: self.state_tail_ptr[t] as i32,
                    max_entries: me as i32,
                };
                sid += 1;
            }
            out[t] = SreThreadShadow {
                valid: true,
                entries,
            };
            t += 1;
        }
        out
    }

    /// Combinational ROB head read + N-wide contiguous batch export.
    #[callee]
    pub fn rob_read_head(&self, req: ROBReadHeadReq) -> ROBReadHeadResp<CMT_W, NT> {
        let mut resp = pure::empty_read_head_resp::<CMT_W, NT>();
        let mut can_any = false;
        let mut t = 0;
        while t < NT {
            let cnt = self.state_count[t];
            resp.head_valid_per_thread[t] = cnt > 0;
            if cnt > 0 {
                let max_e = self.state_max_entries[t];
                let lp = if max_e > 0 {
                    self.state_head_ptr[t] % max_e
                } else {
                    0
                };
                let pi = pure::phys_index(self.policy, ROB_SZ, self.partition_size, t, lp);
                let ready = self.state_rob_entries[pi].can_commit;
                resp.head_ready_per_thread[t] = ready;
                if ready {
                    can_any = true;
                }
            }
            resp.free_entries_per_thread[t] = self.free_entries(&self.state_count, t);
            resp.is_empty_per_thread[t] = cnt == 0;
            resp.entries_changed[t] = self.state_entries_changed[t];
            resp.youngest_seqnum[t] = self.state_youngest_seqnum[t];
            resp.done_squashing_per_thread[t] = self.state_done_squashing[t];
            resp.alloc_ptr_per_thread[t] = self.state_tail_ptr[t];
            resp.gen_per_thread[t] = self.state_ckpt_gen[t];
            resp.alloc_count_per_thread[t] = self.state_alloc_count[t];
            resp.max_entries_per_thread[t] = self.state_max_entries[t];
            resp.last_retired_alloc_no_per_thread[t] = self.state_last_retired_alloc_no[t];
            t += 1;
        }
        resp.can_commit = can_any;

        let tid = req.tid;
        if tid < NT && self.state_count[tid] > 0 {
            let max_e = self.state_max_entries[tid];
            let lp0 = if max_e > 0 {
                self.state_head_ptr[tid] % max_e
            } else {
                0
            };
            let pi0 = pure::phys_index(self.policy, ROB_SZ, self.partition_size, tid, lp0);
            let e0 = self.state_rob_entries[pi0];
            let a0 = pure::alloc_no_of(
                e0.rob_idx,
                self.state_tail_ptr[tid],
                self.state_count[tid],
                max_e,
                self.state_alloc_count[tid],
            );
            resp.head_inst = pure::fill_head_inst(&e0, &self.state_fault_info[tid], a0);
            resp.head_valid = true;
            resp.head_ready = e0.can_commit;

            let mut bk = 0;
            while bk < CMT_W && bk < self.state_count[tid] {
                let lp = if max_e > 0 {
                    self.state_head_ptr[tid].wrapping_add(bk) % max_e
                } else {
                    0
                };
                let pi = pure::phys_index(self.policy, ROB_SZ, self.partition_size, tid, lp);
                let eb = self.state_rob_entries[pi];
                let ab = pure::alloc_no_of(
                    eb.rob_idx,
                    self.state_tail_ptr[tid],
                    self.state_count[tid],
                    max_e,
                    self.state_alloc_count[tid],
                );
                resp.head_batch_insts[bk] =
                    pure::fill_head_inst(&eb, &self.state_fault_info[tid], ab);
                resp.head_batch_valid[bk] = true;
                bk += 1;
            }
        }
        resp
    }

    /// Combinational scan lookup by `rob_idx`.
    #[callee]
    pub fn rob_find(&self, req: ROBFindReq) -> ROBFindResp {
        let mut resp = pure::empty_find_resp();
        let tid = req.tid;
        if tid < NT {
            let cnt = self.state_count[tid];
            let max_e = self.state_max_entries[tid];
            let mut i = 0;
            while i < cnt && i < ROB_SZ {
                let lp = if max_e > 0 {
                    self.state_head_ptr[tid].wrapping_add(i) % max_e
                } else {
                    0
                };
                let pi = pure::phys_index(self.policy, ROB_SZ, self.partition_size, tid, lp);
                let e = self.state_rob_entries[pi];
                if e.rob_idx == req.rob_idx {
                    let a = pure::alloc_no_of(
                        e.rob_idx,
                        self.state_tail_ptr[tid],
                        cnt,
                        max_e,
                        self.state_alloc_count[tid],
                    );
                    resp.inst = pure::fill_head_inst(&e, &self.state_fault_info[tid], a);
                    resp.found = true;
                    break;
                }
                i += 1;
            }
        }
        resp
    }

    /// ADR-0048 O(1) direct-indexed resolve-join peek with wrap safety.
    #[callee]
    pub fn rob_peek(&self, req: ROBFindReq) -> ROBFindResp {
        let mut resp = pure::empty_find_resp();
        let tid = req.tid;
        if tid >= NT {
            return resp;
        }
        let cnt = self.state_count[tid];
        let max_e = self.state_max_entries[tid];
        if max_e == 0 || cnt == 0 {
            return resp;
        }
        let lp = req.rob_idx % max_e;
        let pi = pure::phys_index(self.policy, ROB_SZ, self.partition_size, tid, lp);
        let e = self.state_rob_entries[pi];
        let dist = lp.wrapping_add(max_e).wrapping_sub(self.state_head_ptr[tid] % max_e) % max_e;
        if e.rob_idx == req.rob_idx && dist < cnt && !e.is_squashed {
            let a = pure::alloc_no_of(
                e.rob_idx,
                self.state_tail_ptr[tid],
                cnt,
                max_e,
                self.state_alloc_count[tid],
            );
            resp.inst = pure::fill_head_inst(&e, &self.state_fault_info[tid], a);
            resp.found = true;
        }
        resp
    }

    /// Insert renamed bundle: combinational ack + SRE ID + P1 `rob_idx` + P7 `alloc_no`.
    #[callee(rdy = !self.pending_insert.valid())]
    pub fn rob_insert(&mut self, req: RenameROBInsertReq<INS_W>) -> RenameROBInsertResp<INS_W, NT> {
        let mut resp = pure::empty_insert_resp::<INS_W, NT>();
        let tid = req.tid;
        if tid >= NT {
            resp.is_full = true;
            return resp;
        }

        let mut vcounts = self.state_count;
        let mut work_disp_sre = self.state_dispatching_sre_id[tid];
        let mut work_tail = self.state_tail_ptr[tid];
        let max_e = self.state_max_entries[tid];
        let mut work_alloc = self.state_alloc_count[tid];
        let mut work_gen = self.state_ckpt_gen[tid];

        let mut i = 0;
        while i < INS_W {
            if req.valid[i] && !self.is_full(&vcounts, tid) {
                let mut sre_opt = work_disp_sre;
                if sre_opt.is_none() {
                    let mut sid = 0;
                    while sid < NUM_SRES {
                        if self.state_sre_list[tid][sid].state == SRE_IDLE {
                            sre_opt = Some(sid);
                            work_disp_sre = Some(sid);
                            self.pending_sre_updates.push(SreUpdate {
                                tid,
                                sid,
                                pos: work_alloc,
                                is_alloc: true,
                            });
                            break;
                        }
                        sid += 1;
                    }
                }
                if let Some(sid) = sre_opt {
                    resp.ack[i] = true;
                    vcounts[tid] = vcounts[tid].wrapping_add(1);
                    resp.sre_id[i] = sid;
                    let slot_idx = if max_e > 0 { work_tail % max_e } else { 0 };
                    resp.rob_idx[i] = slot_idx;
                    resp.rob_alloc_no[i] = work_alloc;
                    resp.rob_gen[i] = work_gen;
                    self.pending_sre_updates.push(SreUpdate {
                        tid,
                        sid,
                        pos: work_alloc,
                        is_alloc: false,
                    });
                    if max_e > 0 && slot_idx.wrapping_add(1) == max_e {
                        work_gen = work_gen.wrapping_add(1) & 0x3;
                    }
                    work_tail = work_tail.wrapping_add(1);
                    work_alloc = work_alloc.wrapping_add(1);
                }
            }
            i += 1;
        }

        resp.free_entries = self.free_entries(&vcounts, tid);
        resp.is_full = self.is_full(&vcounts, tid);
        resp.is_empty = vcounts[tid] == 0;
        let mut t = 0;
        while t < NT {
            resp.is_full_per_thread[t] = self.is_full(&vcounts, t);
            resp.is_empty_per_thread[t] = vcounts[t] == 0;
            t += 1;
        }

        self.pending_insert.set((req, resp.ack));
        resp
    }

    #[callee(rdy = !self.pending_retire.valid())]
    pub fn rob_retire(&mut self, req: ROBRetireReq) -> ROBRetireResp {
        let mut retired = 0usize;
        let mut freed_ckpt_mask = 0u64;
        let tid = req.tid;
        if tid < NT {
            let limit = if req.count < CMT_W { req.count } else { CMT_W };
            let mut vhead = self.state_head_ptr[tid];
            let mut vcount = self.state_count[tid];
            let max_e = self.state_max_entries[tid];
            let mut i = 0;
            while i < CMT_W && retired < limit && vcount > 0 {
                let lp = if max_e > 0 { vhead % max_e } else { 0 };
                let pi = pure::phys_index(self.policy, ROB_SZ, self.partition_size, tid, lp);
                let e = self.state_rob_entries[pi];
                if !e.can_commit {
                    break;
                }
                if req.squashed_only && (!e.is_squashed || !e.reclaimed) {
                    break;
                }
                if !req.squashed_only && !e.is_squashed && e.has_ckpt && (e.ckpt_id as usize) < 64 {
                    freed_ckpt_mask |= 1u64.wrapping_shl(e.ckpt_id as u32);
                }
                if max_e > 0 {
                    vhead = vhead.wrapping_add(1) % max_e;
                }
                vcount = vcount.wrapping_sub(1);
                retired = retired.wrapping_add(1);
                i += 1;
            }
        }
        self.pending_retire.set(req);
        ROBRetireResp {
            ack: true,
            count_actual: retired,
            freed_ckpt_mask,
        }
    }

    #[callee(rdy = !self.pending_squash.valid())]
    pub fn rob_squash(&mut self, req: ROBSquashReq) -> ROBSquashResp<NT> {
        let mut resp = pure::empty_squash_resp::<NT>();
        resp.ack = true;
        let mut tail = 0usize;
        if req.tid < NT {
            if self.state_count[req.tid] == 0 {
                resp.done[req.tid] = true;
            }
            tail = self.state_tail_ptr[req.tid];
        }
        self.pending_squash.set((req, tail));
        resp
    }

    #[callee(rdy = !self.pending_clear_cc.valid())]
    pub fn rob_clear_can_commit(&mut self, req: ROBClearCanCommitReq) -> ROBClearCanCommitResp {
        self.pending_clear_cc.set(req);
        ROBClearCanCommitResp { ack: true }
    }

    #[callee(rdy = !self.pending_ckpt_save.valid())]
    pub fn rob_ckpt_save(&mut self, req: ROBCkptSaveReq) -> ROBCkptSaveResp {
        self.pending_ckpt_save.set(req);
        ROBCkptSaveResp { ack: true }
    }

    #[callee(rdy = !self.pending_ckpt_restore.valid())]
    pub fn rob_ckpt_restore(&mut self, req: ROBCkptRestoreReq) -> ROBCkptRestoreResp {
        self.pending_ckpt_restore.set(req);
        ROBCkptRestoreResp { ack: true }
    }

    #[callee(rdy = !self.pending_wb_update.valid())]
    pub fn rob_wb_update(&mut self, req: WBToROBUpdate<MAX_WIDTH, MAX_DEST_REGS>) {
        self.pending_wb_update.set(req);
    }

    /// ADR-0005 / P5 / P7 simultaneous 2-phase squash recovery walk.
    #[callee(rdy = !self.pending_replay_walk.valid() && !self.pending_free_walk.valid())]
    pub fn rob_squash_walk(
        &mut self,
        req: RenameROBSquashWalkReq,
    ) -> RenameROBSquashWalkResp<SQ_W> {
        let mut resp = pure::empty_walk_resp::<SQ_W>();
        let tid = req.tid;
        if tid >= NT {
            resp.replay_walk_done = true;
            resp.free_walk_done = true;
            return resp;
        }

        let cnt = self.state_count[tid];
        let max_e = self.state_max_entries[tid];

        if req.walk_req {
            let sq = req.start_seqnum;
            let ckpt_seq = req.ckpt_seqnum;
            let sq_pos = match req.start_rob_idx {
                Some(ridx) if cnt > 0 => {
                    let base = pure::alloc_no_of(
                        ridx,
                        self.state_tail_ptr[tid],
                        cnt,
                        max_e,
                        self.state_alloc_count[tid],
                    );
                    if req.boundary_prev {
                        base.wrapping_sub(1)
                    } else {
                        base
                    }
                }
                _ => self.state_last_retired_alloc_no[tid],
            };

            let abort = self.state_replay_walk_in_progress[tid]
                || self.state_free_walk_in_progress[tid];
            resp.abort = abort;

            if cnt == 0 {
                resp.replay_walk_done = true;
                resp.free_walk_done = true;
                self.pending_replay_walk.set(PendingReplayWalk {
                    tid,
                    ptr: 0,
                    rem: 0,
                    in_progress: false,
                    sq,
                    ckpt_seqnum: ckpt_seq,
                    tail: self.state_tail_ptr[tid],
                    sq_pos,
                });
                self.pending_free_walk.set(PendingFreeWalk {
                    tid,
                    in_progress: false,
                });
                return resp;
            }

            let mut replay_ptr = self.state_head_ptr[tid];
            let mut replay_rem = cnt;
            let walk_tail = self.state_tail_ptr[tid];
            if abort {
                self.pending_replay_walk.set(PendingReplayWalk {
                    tid,
                    ptr: replay_ptr,
                    rem: replay_rem,
                    in_progress: true,
                    sq,
                    ckpt_seqnum: ckpt_seq,
                    tail: walk_tail,
                    sq_pos,
                });
                self.pending_free_walk.set(PendingFreeWalk {
                    tid,
                    in_progress: true,
                });
                return resp;
            }

            let mut replay_done = false;
            let mut free_done = false;
            let mut beat_idx = 0usize;

            // Phase 2 (forward replay, head -> SQ_pos, not FIP-limited).
            let mut i = 0;
            while i < SQ_W && !replay_done {
                if replay_rem == 0 {
                    replay_done = true;
                    break;
                }
                let pi = pure::phys_index(self.policy, ROB_SZ, self.partition_size, tid, replay_ptr);
                let e = self.state_rob_entries[pi];
                let epos = pure::alloc_no_of(
                    e.rob_idx,
                    self.state_tail_ptr[tid],
                    cnt,
                    max_e,
                    self.state_alloc_count[tid],
                );
                if epos > sq_pos {
                    replay_done = true;
                    break;
                }
                if !e.is_squashed {
                    resp.valid[beat_idx] = true;
                    resp.seqnum[beat_idx] = e.seqnum;
                    resp.phase[beat_idx] = 0;
                    resp.num_dests[beat_idx] = e.num_dests;
                    resp.arch_reg[beat_idx] = e.flat_dest_reg;
                    resp.allocated_new[beat_idx] = e.allocated_new;
                    resp.new_phys_reg[beat_idx] = e.phys_dest_reg;
                    beat_idx = beat_idx.wrapping_add(1);
                }
                replay_ptr = if max_e > 0 {
                    replay_ptr.wrapping_add(1) % max_e
                } else {
                    0
                };
                replay_rem = replay_rem.wrapping_sub(1);
                i += 1;
            }

            // Phase 3 (persistent full-window free-on-complete rescan, FIP-limited).
            if !req.cmt_fip_full {
                let mut any_pending = false;
                let mut j = 0;
                while j < cnt && j < ROB_SZ {
                    let off = cnt.wrapping_sub(1).wrapping_sub(j);
                    let lp = if max_e > 0 {
                        self.state_head_ptr[tid].wrapping_add(off) % max_e
                    } else {
                        0
                    };
                    let pi = pure::phys_index(self.policy, ROB_SZ, self.partition_size, tid, lp);
                    let pe = self.state_rob_entries[pi];
                    if !pe.reclaimed {
                        let epos = pure::alloc_no_of(
                            pe.rob_idx,
                            self.state_tail_ptr[tid],
                            cnt,
                            max_e,
                            self.state_alloc_count[tid],
                        );
                        let in_range = epos > sq_pos
                            || pure::in_sre_union(&self.state_sre_list[tid], epos);
                        if in_range {
                            if pe.can_commit && beat_idx < SQ_W {
                                resp.valid[beat_idx] = true;
                                resp.seqnum[beat_idx] = pe.seqnum;
                                resp.phase[beat_idx] = 1;
                                resp.num_dests[beat_idx] = pe.num_dests;
                                resp.arch_reg[beat_idx] = pe.flat_dest_reg;
                                resp.allocated_new[beat_idx] = pe.allocated_new;
                                resp.new_phys_reg[beat_idx] = pe.phys_dest_reg;
                                self.pending_reclaims.push((tid, pe.rob_idx));
                                beat_idx = beat_idx.wrapping_add(1);
                            } else {
                                any_pending = true;
                            }
                        }
                    }
                    j += 1;
                }
                free_done = !any_pending;
            }

            resp.replay_walk_done = replay_done;
            resp.free_walk_done = free_done;
            self.pending_replay_walk.set(PendingReplayWalk {
                tid,
                ptr: replay_ptr,
                rem: replay_rem,
                in_progress: !replay_done,
                sq,
                ckpt_seqnum: ckpt_seq,
                tail: walk_tail,
                sq_pos,
            });
            self.pending_free_walk.set(PendingFreeWalk {
                tid,
                in_progress: !free_done,
            });
            return resp;
        }

        // Continue active walk(s).
        if self.state_replay_walk_in_progress[tid] || self.state_free_walk_in_progress[tid] {
            let sq_pos = self.state_walk_sq_pos[tid];
            let walk_tail = self.state_walk_tail[tid];
            let mut replay_ptr = self.state_replay_walk_ptr[tid];
            let mut replay_rem = self.state_replay_walk_rem[tid];
            let mut replay_done = !self.state_replay_walk_in_progress[tid];
            let mut free_done = !self.state_free_walk_in_progress[tid];
            let mut beat_idx = 0usize;

            let mut i = 0;
            while i < SQ_W && !replay_done {
                if replay_rem == 0 {
                    replay_done = true;
                    break;
                }
                let pi = pure::phys_index(self.policy, ROB_SZ, self.partition_size, tid, replay_ptr);
                let e = self.state_rob_entries[pi];
                let epos = pure::alloc_no_of(
                    e.rob_idx,
                    self.state_tail_ptr[tid],
                    cnt,
                    max_e,
                    self.state_alloc_count[tid],
                );
                if epos > sq_pos {
                    replay_done = true;
                    break;
                }
                if !e.is_squashed {
                    resp.valid[beat_idx] = true;
                    resp.seqnum[beat_idx] = e.seqnum;
                    resp.phase[beat_idx] = 0;
                    resp.num_dests[beat_idx] = e.num_dests;
                    resp.arch_reg[beat_idx] = e.flat_dest_reg;
                    resp.allocated_new[beat_idx] = e.allocated_new;
                    resp.new_phys_reg[beat_idx] = e.phys_dest_reg;
                    beat_idx = beat_idx.wrapping_add(1);
                }
                replay_ptr = if max_e > 0 {
                    replay_ptr.wrapping_add(1) % max_e
                } else {
                    0
                };
                replay_rem = replay_rem.wrapping_sub(1);
                i += 1;
            }

            if !req.cmt_fip_full && !free_done {
                let mut any_pending = false;
                let mut j = 0;
                while j < cnt && j < ROB_SZ {
                    let off = cnt.wrapping_sub(1).wrapping_sub(j);
                    let lp = if max_e > 0 {
                        self.state_head_ptr[tid].wrapping_add(off) % max_e
                    } else {
                        0
                    };
                    let pi = pure::phys_index(self.policy, ROB_SZ, self.partition_size, tid, lp);
                    let pe = self.state_rob_entries[pi];
                    if !pe.reclaimed {
                        let epos = pure::alloc_no_of(
                            pe.rob_idx,
                            self.state_tail_ptr[tid],
                            cnt,
                            max_e,
                            self.state_alloc_count[tid],
                        );
                        if pure::in_sre_union(&self.state_sre_list[tid], epos) {
                            if pe.can_commit && beat_idx < SQ_W {
                                resp.valid[beat_idx] = true;
                                resp.seqnum[beat_idx] = pe.seqnum;
                                resp.phase[beat_idx] = 1;
                                resp.num_dests[beat_idx] = pe.num_dests;
                                resp.arch_reg[beat_idx] = pe.flat_dest_reg;
                                resp.allocated_new[beat_idx] = pe.allocated_new;
                                resp.new_phys_reg[beat_idx] = pe.phys_dest_reg;
                                self.pending_reclaims.push((tid, pe.rob_idx));
                                beat_idx = beat_idx.wrapping_add(1);
                            } else {
                                any_pending = true;
                            }
                        }
                    }
                    j += 1;
                }
                free_done = !any_pending;
            }

            resp.replay_walk_done = replay_done;
            resp.free_walk_done = free_done;
            self.pending_replay_walk.set(PendingReplayWalk {
                tid,
                ptr: replay_ptr,
                rem: replay_rem,
                in_progress: !replay_done,
                sq: self.state_walk_sq[tid],
                ckpt_seqnum: self.state_walk_ckpt_seqnum[tid],
                tail: walk_tail,
                sq_pos,
            });
            self.pending_free_walk.set(PendingFreeWalk {
                tid,
                in_progress: !free_done,
            });
            return resp;
        }

        resp.replay_walk_done = true;
        resp.free_walk_done = true;
        resp
    }

    #[commit]
    pub fn commit(&mut self) {
        let mut t0 = 0;
        while t0 < NT {
            self.state_entries_changed[t0] = false;
            t0 += 1;
        }

        // 1. Commit walk state.
        if let Some(rw) = self.pending_replay_walk.try_consume() {
            if rw.tid < NT {
                self.state_replay_walk_ptr[rw.tid] = rw.ptr;
                self.state_replay_walk_rem[rw.tid] = rw.rem;
                self.state_replay_walk_in_progress[rw.tid] = rw.in_progress;
                self.state_walk_sq[rw.tid] = rw.sq;
                self.state_walk_ckpt_seqnum[rw.tid] = rw.ckpt_seqnum;
                self.state_walk_tail[rw.tid] = rw.tail;
                self.state_walk_sq_pos[rw.tid] = rw.sq_pos;
            }
        }
        if let Some(fw) = self.pending_free_walk.try_consume() {
            if fw.tid < NT {
                self.state_free_walk_in_progress[fw.tid] = fw.in_progress;
            }
        }

        // 1.5 Apply Phase-3 reclaim stamps (visible to step 7 retire gate).
        for (rc_tid, rc_idx) in self.pending_reclaims.drain() {
            if rc_tid < NT {
                let cnt = self.state_count[rc_tid];
                let max_e = self.state_max_entries[rc_tid];
                let mut rj = 0;
                while rj < cnt && rj < ROB_SZ {
                    let lp = if max_e > 0 {
                        self.state_head_ptr[rc_tid].wrapping_add(rj) % max_e
                    } else {
                        0
                    };
                    let pi = pure::phys_index(self.policy, ROB_SZ, self.partition_size, rc_tid, lp);
                    if self.state_rob_entries[pi].rob_idx == rc_idx {
                        self.state_rob_entries[pi].reclaimed = true;
                        break;
                    }
                    rj += 1;
                }
            }
        }

        // 2. Checkpoint save / restore metadata.
        let ckpt_save_opt = self.pending_ckpt_save.try_consume();
        if let Some(sreq) = ckpt_save_opt {
            if sreq.tid < NT {
                self.state_ckpt_seqnum[sreq.tid] = sreq.seqnum;
                let max_e = self.state_max_entries[sreq.tid];
                self.state_ckpt_slot_index[sreq.tid] = if max_e > 0 {
                    sreq.rob_idx % max_e
                } else {
                    0
                };
                self.state_ckpt_alloc_no[sreq.tid] = sreq.alloc_no;
                if sreq.ckpt_id < NUM_CKPTS {
                    self.state_ckpt_alloc_no_slots[sreq.ckpt_id] = sreq.alloc_no;
                }
            }
        }
        if let Some(rreq) = self.pending_ckpt_restore.try_consume() {
            if rreq.tid < NT {
                let rtid = rreq.tid;
                self.state_ckpt_seqnum[rtid] = rreq.seqnum;
                let cnt = self.state_count[rtid];
                let max_e = self.state_max_entries[rtid];
                let restore_pos = match rreq.restore_ckpt_id {
                    Some(cid) if cid < NUM_CKPTS => self.state_ckpt_alloc_no_slots[cid],
                    _ => match rreq.rob_idx {
                        Some(ridx) if cnt > 0 => {
                            let base = pure::alloc_no_of(
                                ridx,
                                self.state_tail_ptr[rtid],
                                cnt,
                                max_e,
                                self.state_alloc_count[rtid],
                            );
                            if rreq.rob_idx_prev {
                                base.wrapping_sub(1)
                            } else {
                                base
                            }
                        }
                        _ => self.state_last_retired_alloc_no[rtid],
                    },
                };
                let mut new_slot = self.state_head_ptr[rtid];
                let mut i = 0;
                while i < cnt && i < ROB_SZ {
                    let lp = if max_e > 0 {
                        self.state_head_ptr[rtid].wrapping_add(i) % max_e
                    } else {
                        0
                    };
                    let pi = pure::phys_index(self.policy, ROB_SZ, self.partition_size, rtid, lp);
                    let epos = pure::alloc_no_of(
                        self.state_rob_entries[pi].rob_idx,
                        self.state_tail_ptr[rtid],
                        cnt,
                        max_e,
                        self.state_alloc_count[rtid],
                    );
                    if epos > restore_pos {
                        new_slot = lp;
                        break;
                    }
                    i += 1;
                }
                self.state_ckpt_slot_index[rtid] = new_slot;
                self.state_ckpt_alloc_no[rtid] = restore_pos;
            }
        }

        // 3. Initiate squash + ADR-0034 SRE transitions.
        let squash_opt = self.pending_squash.try_consume();
        if let Some((sreq, squash_tail)) = squash_opt {
            probe!(self.state_perf_squashes += 1);
            let stid = sreq.tid;
            if stid < NT {
                self.state_youngest_seqnum[stid] = sreq.seqnum;
                let cnt = self.state_count[stid];
                let max_e = self.state_max_entries[stid];
                let boundary_pos = match sreq.rob_idx {
                    Some(ridx) if cnt > 0 => {
                        let base = pure::alloc_no_of(
                            ridx,
                            self.state_tail_ptr[stid],
                            cnt,
                            max_e,
                            self.state_alloc_count[stid],
                        );
                        if sreq.boundary_prev {
                            base.wrapping_sub(1)
                        } else {
                            base
                        }
                    }
                    _ => self.state_last_retired_alloc_no[stid],
                };
                if cnt == 0 {
                    self.state_done_squashing[stid] = true;
                    if self.state_rob_status[stid] == ROB_STATUS_IDLE {
                        self.state_rob_status[stid] = ROB_STATUS_RUNNING;
                    }
                } else {
                    self.state_rob_status[stid] = ROB_STATUS_SQUASHING;
                    self.state_done_squashing[stid] = false;
                    self.state_squashed_seqnum[stid] = sreq.seqnum;
                    self.state_squashed_pos[stid] = boundary_pos;
                    self.state_squash_it[stid] = if max_e > 0 {
                        self.state_tail_ptr[stid]
                            .wrapping_add(max_e)
                            .wrapping_sub(1)
                            % max_e
                    } else {
                        0
                    };
                    self.state_walk_tail[stid] = squash_tail;
                }

                // SRE state transitions (DISPATCHING -> SQUASHING, monotonic lower).
                let mut sid = 0;
                while sid < NUM_SRES {
                    if self.state_sre_list[stid][sid].state == SRE_ACTIVE {
                        if self.state_sre_list[stid][sid].youngest_pos >= boundary_pos {
                            self.state_sre_list[stid][sid].state = SRE_SQUASHING;
                            self.state_sre_list[stid][sid].boundary_pos = boundary_pos;
                        }
                    } else if self.state_sre_list[stid][sid].state == SRE_SQUASHING
                        && boundary_pos < self.state_sre_list[stid][sid].boundary_pos
                    {
                        self.state_sre_list[stid][sid].boundary_pos = boundary_pos;
                    }
                    sid += 1;
                }
                if let Some(disp) = self.state_dispatching_sre_id[stid] {
                    if self.state_sre_list[stid][disp].state == SRE_SQUASHING {
                        self.state_dispatching_sre_id[stid] = None;
                    }
                }
            }
        }

        // 4. Squash invalidation walk.
        let mut tid = 0;
        while tid < NT {
            if self.state_rob_status[tid] == ROB_STATUS_SQUASHING && !self.state_done_squashing[tid]
            {
                let exiting = match squash_opt {
                    Some((sr, _)) => sr.bc_thread_exiting,
                    None => false,
                };
                let walk_count = if exiting { self.state_count[tid] } else { SQ_W };
                let max_e = self.state_max_entries[tid];
                let cnt = self.state_count[tid];
                let mut i = 0;
                while i < walk_count && i < ROB_SZ {
                    let sq_it = self.state_squash_it[tid];
                    let lp = if max_e > 0 { sq_it % max_e } else { 0 };
                    let pi = pure::phys_index(self.policy, ROB_SZ, self.partition_size, tid, lp);
                    let e_ridx = self.state_rob_entries[pi].rob_idx;
                    let epos = pure::alloc_no_of(
                        e_ridx,
                        self.state_tail_ptr[tid],
                        cnt,
                        max_e,
                        self.state_alloc_count[tid],
                    );
                    if epos <= self.state_squashed_pos[tid] {
                        self.state_done_squashing[tid] = true;
                        break;
                    }
                    self.state_rob_entries[pi].is_squashed = true;
                    self.state_rob_entries[pi].has_ckpt = false;
                    if self.state_fault_info[tid].rob_idx == e_ridx {
                        self.state_fault_info[tid] = FAULT_SLOT_EMPTY;
                    }
                    self.state_rob_entries[pi].can_commit = true;
                    if sq_it == self.state_head_ptr[tid] {
                        self.state_done_squashing[tid] = true;
                        break;
                    }
                    if max_e > 0 {
                        self.state_squash_it[tid] =
                            sq_it.wrapping_add(max_e).wrapping_sub(1) % max_e;
                    }
                    i += 1;
                }
                if self.state_done_squashing[tid] {
                    self.state_rob_status[tid] = ROB_STATUS_RUNNING;
                }
            }
            tid += 1;
        }

        // 5. WB updates (match on (tid, rob_idx), Mechanism-2 oldest-fault slot).
        if let Some(wb) = self.pending_wb_update.try_consume() {
            let mut i = 0;
            while i < MAX_WIDTH {
                if wb.valid[i] {
                    let target_tid = wb.tid[i];
                    let target_idx = wb.rob_idx[i];
                    if target_tid < NT {
                        let cnt = self.state_count[target_tid];
                        let max_e = self.state_max_entries[target_tid];
                        let mut j = 0;
                        while j < cnt && j < ROB_SZ {
                            let lp = if max_e > 0 {
                                self.state_head_ptr[target_tid].wrapping_add(j) % max_e
                            } else {
                                0
                            };
                            let pi = pure::phys_index(
                                self.policy,
                                ROB_SZ,
                                self.partition_size,
                                target_tid,
                                lp,
                            );
                            if self.state_rob_entries[pi].rob_idx == target_idx {
                                if !self.state_rob_entries[pi].is_squashed {
                                    if wb.set_completed[i] {
                                        self.state_rob_entries[pi].is_executed = true;
                                        self.state_rob_entries[pi].can_commit = true;
                                    }
                                    if wb.set_can_commit[i] {
                                        self.state_rob_entries[pi].can_commit = true;
                                    }
                                    self.state_rob_entries[pi].fault = wb.fault[i];
                                    self.state_rob_entries[pi].trap_updates = wb.trap_updates[i];
                                    self.state_rob_entries[pi].mmu_fence = wb.mmu_fence[i];
                                    if wb.fault[i].fault_valid {
                                        let slot = self.state_fault_info[target_tid];
                                        let cand_gen = self.state_rob_entries[pi].rob_gen;
                                        let is_older = !slot.fault.fault_valid
                                            || crate::cl::types::pure::rob_tag_older(
                                                cand_gen,
                                                target_idx,
                                                slot.rob_gen,
                                                slot.rob_idx,
                                                max_e,
                                            );
                                        if is_older {
                                            self.state_fault_info[target_tid] = FaultSlot {
                                                seqnum: wb.seqnum[i],
                                                rob_idx: target_idx,
                                                rob_gen: cand_gen,
                                                fault: wb.fault[i],
                                                trap_updates: wb.trap_updates[i],
                                            };
                                        }
                                    }
                                    self.state_rob_entries[pi].dest_misc_reg_val =
                                        wb.misc_reg_val[i];
                                    self.state_rob_entries[pi].dest_fflags_val = wb.fflags_val[i];
                                }
                                break;
                            }
                            j += 1;
                        }
                    }
                }
                i += 1;
            }
        }

        // 6. Insert (respecting combinational acks + P8 ckpt_gen wrap + P7 alloc_count).
        if let Some((ireq, acks)) = self.pending_insert.try_consume() {
            let itid = ireq.tid;
            if itid < NT {
                let mut vcounts = self.state_count;
                let mut vtail = self.state_tail_ptr[itid];
                let mut vac = self.state_alloc_count[itid];
                let mut vgen = self.state_ckpt_gen[itid];
                let max_e = self.state_max_entries[itid];
                let mut inserted_any = false;
                let squashed_same = match squash_opt {
                    Some((sr, _)) => sr.tid == itid,
                    None => false,
                };

                let mut i = 0;
                while i < INS_W {
                    if ireq.valid[i] && acks[i] && !self.is_full(&vcounts, itid) {
                        let lp = if max_e > 0 { vtail % max_e } else { 0 };
                        let pi =
                            pure::phys_index(self.policy, ROB_SZ, self.partition_size, itid, lp);
                        self.state_rob_entries[pi] = pure::build_entry(
                            &ireq.inst[i],
                            lp,
                            vgen,
                            ireq.set_can_commit[i],
                            ireq.set_executed[i],
                            ireq.allocated_new[i],
                        );
                        if squashed_same {
                            self.state_rob_entries[pi].is_squashed = true;
                            self.state_rob_entries[pi].can_commit = true;
                        }
                        vcounts[itid] = vcounts[itid].wrapping_add(1);
                        if max_e > 0 {
                            if vtail.wrapping_add(1) == max_e {
                                vgen = vgen.wrapping_add(1) & 0x3;
                            }
                            vtail = vtail.wrapping_add(1) % max_e;
                        }
                        if !squashed_same {
                            self.state_youngest_seqnum[itid] = ireq.inst[i].seqnum;
                        }
                        vac = vac.wrapping_add(1);
                        inserted_any = true;
                    }
                    i += 1;
                }
                self.state_count[itid] = vcounts[itid];
                self.state_tail_ptr[itid] = vtail;
                self.state_ckpt_gen[itid] = vgen;
                self.state_alloc_count[itid] = vac;
                if squashed_same && inserted_any {
                    self.state_walk_tail[itid] = vtail;
                }
                if inserted_any {
                    self.state_entries_changed[itid] = true;
                    if self.state_rob_status[itid] == ROB_STATUS_IDLE {
                        self.state_rob_status[itid] = ROB_STATUS_RUNNING;
                    }
                }
            }
        }

        // 6.2 Stamp checkpoint ownership onto its ROB trigger entry (after Step 6 insert).
        if let Some(sreq) = ckpt_save_opt {
            if sreq.tid < NT && sreq.ckpt_id < NUM_CKPTS {
                let max_e = self.state_max_entries[sreq.tid];
                let lp = if max_e > 0 { sreq.rob_idx % max_e } else { 0 };
                let pi = pure::phys_index(self.policy, ROB_SZ, self.partition_size, sreq.tid, lp);
                if !self.state_rob_entries[pi].is_squashed {
                    self.state_rob_entries[pi].has_ckpt = true;
                    self.state_rob_entries[pi].ckpt_id = sreq.ckpt_id as u8;
                }
            }
        }

        // 6.5 Apply pending SRE allocations / youngest updates (including same-cycle squash).
        for upd in self.pending_sre_updates.drain() {
            if upd.tid < NT && upd.sid < NUM_SRES {
                let sq_same = match squash_opt {
                    Some((sr, _)) => sr.tid == upd.tid,
                    None => false,
                };
                if upd.is_alloc {
                    if sq_same {
                        self.state_sre_list[upd.tid][upd.sid].state = SRE_SQUASHING;
                        self.state_sre_list[upd.tid][upd.sid].boundary_pos =
                            self.state_squashed_pos[upd.tid];
                        self.state_sre_list[upd.tid][upd.sid].youngest_pos = upd.pos;
                        self.state_dispatching_sre_id[upd.tid] = None;
                    } else {
                        self.state_sre_list[upd.tid][upd.sid].state = SRE_ACTIVE;
                        self.state_sre_list[upd.tid][upd.sid].youngest_pos = upd.pos;
                        self.state_dispatching_sre_id[upd.tid] = Some(upd.sid);
                    }
                } else {
                    let st = self.state_sre_list[upd.tid][upd.sid].state;
                    if st == SRE_ACTIVE || (st == SRE_SQUASHING && sq_same) {
                        if upd.pos > self.state_sre_list[upd.tid][upd.sid].youngest_pos {
                            self.state_sre_list[upd.tid][upd.sid].youngest_pos = upd.pos;
                        }
                    }
                }
            }
        }

        // 7. Retire (with squashed_only + reclaimed gate + Mechanism-2 fault release).
        if let Some(rreq) = self.pending_retire.try_consume() {
            let rtid = rreq.tid;
            if rtid < NT {
                let limit = if rreq.count < CMT_W {
                    rreq.count
                } else {
                    CMT_W
                };
                let max_e = self.state_max_entries[rtid];
                let mut rhead = self.state_head_ptr[rtid];
                let mut rcount = self.state_count[rtid];
                let mut retired = 0usize;
                let mut last_seq = self.state_committed_seqnum[rtid];

                let mut i = 0;
                while i < CMT_W && retired < limit && rcount > 0 {
                    let lp = if max_e > 0 { rhead % max_e } else { 0 };
                    let pi = pure::phys_index(self.policy, ROB_SZ, self.partition_size, rtid, lp);
                    let e = self.state_rob_entries[pi];
                    if !e.can_commit {
                        break;
                    }
                    if rreq.squashed_only && (!e.is_squashed || !e.reclaimed) {
                        break;
                    }
                    self.state_last_retired_alloc_no[rtid] = pure::alloc_no_of(
                        lp,
                        self.state_tail_ptr[rtid],
                        rcount,
                        max_e,
                        self.state_alloc_count[rtid],
                    );
                    if self.state_fault_info[rtid].rob_idx == e.rob_idx
                        && self.state_fault_info[rtid].rob_gen == e.rob_gen
                    {
                        self.state_fault_info[rtid] = FAULT_SLOT_EMPTY;
                    }
                    last_seq = e.seqnum;
                    if max_e > 0 {
                        rhead = rhead.wrapping_add(1) % max_e;
                    }
                    rcount = rcount.wrapping_sub(1);
                    retired = retired.wrapping_add(1);
                    i += 1;
                }
                self.state_head_ptr[rtid] = rhead;
                self.state_count[rtid] = rcount;
                if retired > 0 {
                    self.state_entries_changed[rtid] = true;
                    self.state_committed_seqnum[rtid] = last_seq;
                    if rcount == 0 {
                        self.state_rob_status[rtid] = ROB_STATUS_IDLE;
                    }
                }
            }
        }

        // 7.5 SRE drain detection (position-domain).
        let mut dt = 0;
        while dt < NT {
            let mut sid = 0;
            while sid < NUM_SRES {
                if self.state_sre_list[dt][sid].state == SRE_SQUASHING
                    && self.state_last_retired_alloc_no[dt]
                        >= self.state_sre_list[dt][sid].youngest_pos
                {
                    self.state_sre_list[dt][sid] = SRE_RECORD_EMPTY;
                }
                sid += 1;
            }
            dt += 1;
        }

        // 8. Clear can_commit on head entry.
        if let Some(creq) = self.pending_clear_cc.try_consume() {
            let ctid = creq.tid;
            if ctid < NT && self.state_count[ctid] > 0 {
                let max_e = self.state_max_entries[ctid];
                let lp = if max_e > 0 {
                    self.state_head_ptr[ctid] % max_e
                } else {
                    0
                };
                let pi = pure::phys_index(self.policy, ROB_SZ, self.partition_size, ctid, lp);
                self.state_rob_entries[pi].can_commit = false;
            }
        }
    }
}

// ---- Phase 2G: Per-uop ROB & Commit Observations (ADR-0011, Rename §§3–4) ----
// Provides bounded `(gen, idx)` ROB tags, per-micro-op retirement up to
// `COMMIT_W` (8) across group boundaries and ring wrap, cuts between sibling
// micro-ops, stale completion rejection, precise trap retirement, and
// `TraceCaptureRetire` observations for TraceBuilder.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct PerUopRobSlot {
    pub valid: bool,
    pub rob_tag: u16,
    pub is_last_uop: bool,
    pub completed: bool,
    pub fault: bool,
    pub branch_taken: bool,
    pub actual_target: u64,
    pub ckpt_owner_slot: Option<u8>,
}

pub const PER_UOP_ROB_SLOT_EMPTY: PerUopRobSlot = PerUopRobSlot {
    valid: false,
    rob_tag: crate::cl::types::ROB_TAG_NONE,
    is_last_uop: false,
    completed: false,
    fault: false,
    branch_taken: false,
    actual_target: 0,
    ckpt_owner_slot: None,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct PerUopAllocReq {
    pub count: usize,
    pub is_last_uop: [bool; MAX_WIDTH],
    pub ckpt_owner_slot: [Option<u8>; MAX_WIDTH],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct PerUopCompleteReq {
    pub valid: bool,
    pub rob_tag: u16,
    pub fault: bool,
    pub branch_taken: bool,
    pub actual_target: u64,
}

const TRACE_CAP_RET_EMPTY: crate::cl::types::TraceCaptureRetire =
    crate::cl::types::TRACE_CAPTURE_RETIRE_EMPTY;

#[cl_component]
pub struct RobPerUopCommitCL<const SIZE: usize = 32, const COMMIT_W: usize = 8> {
    #[state(default = [PER_UOP_ROB_SLOT_EMPTY; SIZE])]
    pub entries: [PerUopRobSlot; SIZE],
    #[state(default = 0)]
    pub head: usize,
    #[state(default = 0)]
    pub tail: usize,
    #[state(default = 0)]
    pub count: usize,
    #[state(default = 0)]
    pub tail_gen: u8,
    #[state(default = [TRACE_CAP_RET_EMPTY; COMMIT_W])]
    pub last_retire_obs: [crate::cl::types::TraceCaptureRetire; COMMIT_W],
    #[state(default = 0)]
    pub last_retired_uops: usize,
    #[state(default = 0)]
    pub last_retired_orig_insts: usize,
    #[state(default = false)]
    pub last_trap_raised: bool,

    #[probe(state, layer = "perf", default = 0)]
    pub perf_stale_completions_ignored: ratchet::ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_retired_uops: ratchet::ProbeState<u64>,

    #[pending(vis = bypass)]
    pending_alloc: ratchet::Pending<PerUopAllocReq>,
    #[pending(vis = bypass)]
    pending_complete: ratchet::PendingBatch<PerUopCompleteReq, 8>,
    #[pending(vis = bypass)]
    pending_squash_after: ratchet::Pending<u16>,
    #[pending(vis = bypass)]
    pending_commit_step: ratchet::Pending<bool>,
}

impl<const SIZE: usize, const COMMIT_W: usize> RobPerUopCommitCL<SIZE, COMMIT_W> {
    pub fn construct() -> Self {
        assert!(SIZE >= COMMIT_W && COMMIT_W >= 1);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const SIZE: usize, const COMMIT_W: usize> RobPerUopCommitCL<SIZE, COMMIT_W> {
    #[callee(vis = bypass)]
    pub fn alloc_uops(&mut self, req: PerUopAllocReq) -> usize {
        let free = SIZE - self.count;
        let n = if req.count < free { req.count } else { free };
        let mut r = req;
        r.count = n;
        if n > 0 {
            self.pending_alloc.set(r);
        }
        n
    }

    #[callee(vis = bypass)]
    pub fn complete_uop(&mut self, req: PerUopCompleteReq) {
        if req.valid {
            self.pending_complete.push(req);
        }
    }

    /// Squash all entries strictly younger than `boundary_tag` (supports cuts between sibling uops).
    #[callee(vis = bypass)]
    pub fn squash_younger_than(&mut self, boundary_tag: u16) {
        self.pending_squash_after.set(boundary_tag);
    }

    #[callee(vis = bypass)]
    pub fn step_commit(&mut self) {
        self.pending_commit_step.set(true);
    }

    #[commit]
    pub fn apply(&mut self) {
        self.last_retire_obs = [TRACE_CAP_RET_EMPTY; COMMIT_W];
        self.last_retired_uops = 0;
        self.last_retired_orig_insts = 0;
        self.last_trap_raised = false;

        // 1. Apply completions (strict generation-checked ROB tag match; stale completions ignored).
        for comp in self.pending_complete.drain() {
            let idx = crate::cl::types::pure::rob_tag_unpack_idx(comp.rob_tag) % SIZE;
            if self.entries[idx].valid && self.entries[idx].rob_tag == comp.rob_tag {
                self.entries[idx].completed = true;
                self.entries[idx].fault = comp.fault;
                self.entries[idx].branch_taken = comp.branch_taken;
                self.entries[idx].actual_target = comp.actual_target;
            } else {
                ratchet::probe!(self.perf_stale_completions_ignored += 1);
            }
        }

        // 2. Squash strictly younger entries (works between sibling uops of one instruction).
        let squashed = self.pending_squash_after.try_consume();
        if let Some(btag) = squashed {
            let mut keep = 0usize;
            let mut found = false;
            let mut i = 0usize;
            while i < self.count {
                let pos = (self.head.wrapping_add(i)) % SIZE;
                keep = keep.wrapping_add(1);
                if self.entries[pos].valid && self.entries[pos].rob_tag == btag {
                    found = true;
                    break;
                }
                i = i.wrapping_add(1);
            }
            if found {
                let mut d = keep;
                while d < self.count {
                    let pos = (self.head.wrapping_add(d)) % SIZE;
                    self.entries[pos] = PER_UOP_ROB_SLOT_EMPTY;
                    d = d.wrapping_add(1);
                }
                self.count = keep;
                self.tail = (self.head.wrapping_add(keep)) % SIZE;
                let bpos = (self.head.wrapping_add(keep.wrapping_sub(1))) % SIZE;
                let bgen = crate::cl::types::pure::rob_tag_unpack_gen(self.entries[bpos].rob_tag);
                self.tail_gen = if self.tail == 0 {
                    bgen.wrapping_add(1) & 0x3
                } else {
                    bgen
                };
            }
        }

        // 3. Commit oldest eligible prefix up to COMMIT_W across group boundaries & ring wrap.
        if self.pending_commit_step.try_consume().unwrap_or(false) {
            let mut retired = 0usize;
            let mut origs = 0usize;
            while retired < COMMIT_W && self.count > 0 {
                let h = self.head;
                let e = self.entries[h];
                if !e.valid || !e.completed {
                    break;
                }
                if e.fault {
                    if retired == 0 {
                        self.last_trap_raised = true;
                        self.last_retire_obs[0] = crate::cl::types::TraceCaptureRetire {
                            valid: true,
                            tid: 0,
                            rob_tag: e.rob_tag,
                            is_last_uop: e.is_last_uop,
                            success: false,
                            fault: true,
                            branch_taken: false,
                            actual_target: 0,
                        };
                        self.entries[h] = PER_UOP_ROB_SLOT_EMPTY;
                        self.head = (h.wrapping_add(1)) % SIZE;
                        self.count = self.count.wrapping_sub(1);
                        retired = 1;
                    }
                    break;
                }
                self.last_retire_obs[retired] = crate::cl::types::TraceCaptureRetire {
                    valid: true,
                    tid: 0,
                    rob_tag: e.rob_tag,
                    is_last_uop: e.is_last_uop,
                    success: true,
                    fault: false,
                    branch_taken: e.branch_taken,
                    actual_target: e.actual_target,
                };
                if e.is_last_uop {
                    origs = origs.wrapping_add(1);
                }
                self.entries[h] = PER_UOP_ROB_SLOT_EMPTY;
                self.head = (h.wrapping_add(1)) % SIZE;
                self.count = self.count.wrapping_sub(1);
                retired = retired.wrapping_add(1);
            }
            self.last_retired_uops = retired;
            self.last_retired_orig_insts = origs;
            ratchet::probe!(self.perf_retired_uops += retired as u64);
        }

        // 4. Allocate new uops (skipped if squashed this cycle).
        if let Some(al) = self.pending_alloc.try_consume() {
            if squashed.is_none() {
                let mut i = 0usize;
                while i < al.count && self.count < SIZE {
                    let pos = self.tail;
                    let tag = crate::cl::types::pure::rob_tag_pack(self.tail_gen, pos);
                    self.entries[pos] = PerUopRobSlot {
                        valid: true,
                        rob_tag: tag,
                        is_last_uop: al.is_last_uop[i],
                        completed: false,
                        fault: false,
                        branch_taken: false,
                        actual_target: 0,
                        ckpt_owner_slot: al.ckpt_owner_slot[i],
                    };
                    let next_tail = (pos.wrapping_add(1)) % SIZE;
                    if next_tail == 0 {
                        self.tail_gen = self.tail_gen.wrapping_add(1) & 0x3;
                    }
                    self.tail = next_tail;
                    self.count = self.count.wrapping_add(1);
                    i = i.wrapping_add(1);
                }
            }
        }
    }
}
