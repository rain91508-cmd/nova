//! LSQv2_MergeBuffer — vector cflow-return stage, normalized LSQ-52 geometry,
//! on-demand VRF fill & s4 write schedule, `instr_fault_state[32]` FOF durability,
//! and `state_completion_q[32]` with per-thread `rr_ptr[tid]` 32b PE
//! (`docs/spec/block/LSQv2_MergeBuffer_SubBlock_Spec.md`).

use crate::cl::lsq_v2::config::{
    COMPLETION_QUEUE_ENTRIES, FAULT_RECORD_ENTRIES, LOAD_INSERT_PORTS, LOAD_PORTS, VLENB,
    VLOAD_PORTS,
};
use crate::cl::lsq_v2::load_unit::{LoadMbSchedHints, LOAD_MB_SCHED_HINTS_EMPTY};
use crate::cl::lsq_v2::types;
use crate::cl::types::{FaultInfo, FAULT_NONE};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Next, Pending, PendingBatch, ProbeVal};

pub const MB_IDX_NONE: u16 = u16::MAX;
pub const MB_FS_IDX_NONE: u32 = u32::MAX;
pub const MB_VL_NEW_NONE: u16 = u16::MAX;
pub const MB_E_FIRST_NONE: u16 = u16::MAX;
pub const MB_FAULT_SLOT_NONE: u8 = u8::MAX;

/// Per-uop MergeBuffer slot state (MergeBuffer §2, LSQ-52/87/93/96).
/// Deleted obsolete fields: `old_vd[16]`, `sext`, `vma`, `ns_ls_elem`, `elem_valid`, per-slot `fault_info`.
#[derive(Clone, Copy, Debug, ClTrace)]
pub struct MbSlot {
    pub valid: bool,
    pub marked_dead: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub uop_idx: u8,
    /// Narrowed to 3 bits (0..=7, LSQ-87).
    pub field_idx: u8,
    pub chunk_idx: u8,
    pub seqnum: ProbeVal<u64>,
    pub dest_vec_reg: usize,
    /// Previous physical vector register latched at `alloc_slot` for on-demand VRF fill (LSQ-80).
    pub prev_vec_reg: usize,
    pub sew: u8,
    pub eew: u8,
    pub idx_eew: u8,
    pub vta: bool,
    pub fof: bool,
    /// Cold-slice architectural `vl`/`vstart` (R=1 cold slice; static `mask_bits` computed once at W2a).
    pub vl: u16,
    pub vstart: u16,
    pub entry_id: u32,
    pub lq_pos: u64,
    pub fs_idx: u32,
    /// Precomputed static mask `arch_mask ∩ [vstart, vl) ∩ chunk` (16b, LSQ-93).
    pub mask_bits: u16,
    pub has_exec_context: bool,
    pub complete_pending: bool,
    pub done: bool,
    /// Arrived destination bytes in `dest_vec_reg` (16b; completion checks against `expected_byte_mask`).
    pub byte_arrived: u16,
    pub dst_initialised: bool,
    /// On-demand VRF fill pending/done flags (LSQ-80/85/91).
    pub fill_pending: bool,
    pub fill_done: bool,
    pub has_fault: bool,
    pub fault_elem: u16,
    pub vacuous_pending: bool,
    pub is_below_vstart_resume: bool,
}

pub const MB_SLOT_EMPTY: MbSlot = MbSlot {
    valid: false,
    marked_dead: false,
    tid: 0,
    rob_idx: 0,
    uop_idx: 0,
    field_idx: 0,
    chunk_idx: 0,
    seqnum: ProbeVal::new(0),
    dest_vec_reg: 0,
    prev_vec_reg: 0,
    sew: 8,
    eew: 8,
    idx_eew: 0,
    vta: false,
    fof: false,
    vl: 0,
    vstart: 0,
    entry_id: 0,
    lq_pos: 0,
    fs_idx: MB_FS_IDX_NONE,
    mask_bits: 0,
    has_exec_context: false,
    complete_pending: false,
    done: false,
    byte_arrived: 0,
    dst_initialised: false,
    fill_pending: false,
    fill_done: false,
    has_fault: false,
    fault_elem: MB_VL_NEW_NONE,
    vacuous_pending: false,
    is_below_vstart_resume: false,
};

/// Per-instruction fault state table entry (`instr_fault_state[32]`, MergeBuffer §2, LSQ-32/68/98).
/// Deleted `ctx_arrived` and `e_first`; added `sib_remaining_dispatch`, `sib_unsettled`,
/// `detail_missing`, 3-bit `next_release_chunk`, and durable `alias_old_mask`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct InstrFaultState {
    pub valid: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub fof: bool,
    pub vta: bool,
    pub vl_new: u16,
    /// Lowest active element in chunk 0 (architectural element index, for FOF trap vs. partial).
    pub first_active_elem: u16,
    /// Remaining siblings not yet dispatched (`sib_total - dispatched`).
    pub sib_remaining_dispatch: u8,
    /// Remaining siblings not yet settled (clean or faulted).
    pub sib_unsettled: u8,
    /// True if `state_fault_detail[tid]` was evicted by an older fault -> triggers re-latch squash (LSQ-68).
    pub detail_missing: bool,
    /// 3-bit chunk finality gate (`0..=7`): chunk `c` cannot release until `c <= next_release_chunk` (LSQ-98).
    pub next_release_chunk: u8,
    /// Bitmask of chunks whose siblings have all arrived / settled (`chunk_idx` bits).
    pub chunk_settled_mask: u8,
    /// Durable mask of sibling `uop_idx` values whose destination aliased old register (LSQ-98).
    pub alias_old_mask: u64,
    /// Lowest faulting `field_idx` for multi-field FOF carrier tie-break (LSQ-98).
    pub carrier_field_idx: u8,
    pub has_retry_fault: bool,
    pub retry_fault_elem: u16,
}

pub const INSTR_FAULT_STATE_EMPTY: InstrFaultState = InstrFaultState {
    valid: false,
    tid: 0,
    rob_idx: 0,
    fof: false,
    vta: false,
    vl_new: MB_VL_NEW_NONE,
    first_active_elem: MB_E_FIRST_NONE,
    sib_remaining_dispatch: 0,
    sib_unsettled: 0,
    detail_missing: false,
    next_release_chunk: 0,
    chunk_settled_mask: 0,
    alias_old_mask: 0,
    carrier_field_idx: 7,
    has_retry_fault: false,
    retry_fault_elem: MB_VL_NEW_NONE,
};

/// Per-thread oldest-wins fault detail register (`state_fault_detail[tid]`, LSQ-68/87).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbFaultDetail {
    pub valid: bool,
    pub fs_idx: u32,
    pub rob_idx: u32,
    pub fault_elem: u16,
    pub fault_info: FaultInfo,
}

pub const MB_FAULT_DETAIL_EMPTY: MbFaultDetail = MbFaultDetail {
    valid: false,
    fs_idx: MB_FS_IDX_NONE,
    rob_idx: 0,
    fault_elem: MB_VL_NEW_NONE,
    fault_info: FAULT_NONE,
};

/// Per-thread FOF carrier serialization state (`state_carrier_info[tid]`, LSQ-98).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbCarrierInfo {
    pub valid: bool,
    pub fs_idx: u32,
    pub rob_idx: u32,
    pub field_idx: u8,
}

pub const MB_CARRIER_INFO_EMPTY: MbCarrierInfo = MbCarrierInfo {
    valid: false,
    fs_idx: MB_FS_IDX_NONE,
    rob_idx: 0,
    field_idx: 7,
};

/// On-demand VRF fill read request issued by MergeBuffer (1/cycle, clock-gated, LSQ-80/85/91).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbVrfFillReadOut {
    pub valid: bool,
    pub tid: usize,
    pub mb_index: u16,
    pub entry_id: u32,
    pub prev_vec_reg: usize,
    pub dest_vec_reg: usize,
}

pub const MB_VRF_FILL_READ_EMPTY: MbVrfFillReadOut = MbVrfFillReadOut {
    valid: false,
    tid: 0,
    mb_index: MB_IDX_NONE,
    entry_id: 0,
    prev_vec_reg: 0,
    dest_vec_reg: 0,
};

/// Reservation for next-cycle VRF fill write (`state_fill_write_reserved`, LSQ-91/96).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbFillWriteReserved {
    pub valid: bool,
    pub tid: usize,
    pub mb_index: u16,
    pub entry_id: u32,
    pub dest_vec_reg: usize,
}

pub const MB_FILL_WRITE_RESV_EMPTY: MbFillWriteReserved = MbFillWriteReserved {
    valid: false,
    tid: 0,
    mb_index: MB_IDX_NONE,
    entry_id: 0,
    dest_vec_reg: 0,
};

/// Returned old_vd data for a previously issued `vrf_fill_read`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbVrfFillResp {
    pub valid: bool,
    pub tid: usize,
    pub mb_index: u16,
    pub entry_id: u32,
    pub old_vd: [u8; VLENB],
}

pub const MB_VRF_FILL_RESP_EMPTY: MbVrfFillResp = MbVrfFillResp {
    valid: false,
    tid: 0,
    mb_index: MB_IDX_NONE,
    entry_id: 0,
    old_vd: [0; VLENB],
};

/// Pending clean-completion queue record (`state_completion_q[32]`, MergeBuffer §2).
#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct MbCompRecord {
    pub valid: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub chunk_idx: u8,
    pub fs_idx: u32,
    pub entry_id: u32,
    pub lq_pos: u64,
    pub dest_vec_reg: usize,
    pub seqnum: ProbeVal<u64>,
    pub squashed: bool,
    pub dest_alias_old: bool,
}

pub const MB_COMP_RECORD_EMPTY: MbCompRecord = MbCompRecord {
    valid: false,
    tid: 0,
    rob_idx: 0,
    uop_idx: 0,
    chunk_idx: 0,
    fs_idx: MB_FS_IDX_NONE,
    entry_id: 0,
    lq_pos: 0,
    dest_vec_reg: 0,
    seqnum: ProbeVal::new(0),
    squashed: false,
    dest_alias_old: false,
};

// ---- Callee request/response types (MergeBuffer §1.1) ----

#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct MbAllocSlotReq {
    pub tid: usize,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub field_idx: u8,
    pub chunk_idx: u8,
    pub seqnum: ProbeVal<u64>,
    pub dest_vec_reg: usize,
    pub prev_vec_reg: usize,
    pub sew: u8,
    pub eew: u8,
    pub idx_eew: u8,
    pub vta: bool,
    pub vl: u16,
    pub vstart: u16,
    pub fof: bool,
    pub entry_id: u32,
    pub lq_pos: u64,
    pub fs_idx: u32,
    pub sib_total: u8,
}

#[derive(Clone, Copy, Debug, Default, ClTrace)]
struct PendingMbAlloc {
    pub slot_idx: usize,
    pub req: MbAllocSlotReq,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbAllocSlotResp {
    pub ok: bool,
    pub mb_index: u16,
    pub fs_idx: u32,
}

/// W2a `vec_exec_context(tid, mb_index, vma_mask, vl, vstart)` (LSQ-93).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbExecContextReq {
    pub tid: usize,
    pub mb_index: u16,
    /// Low `MaxFlowNum` bits are this uop's chunk-local architectural mask slice (`all-ones` if `vm = 1`).
    pub vma_mask: u16,
    pub vl: u16,
    pub vstart: u16,
    /// When true, override `vl`/`vstart` from this request; when false, use alloc-latched values.
    pub override_vl_vstart: bool,
}

/// One cflow return beat (`cflow_return_beat` / `flow_data`, MergeBuffer §1.1, LSQ-96).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbCflowBeatItem {
    pub valid: bool,
    pub tid: usize,
    pub mb_index: u16,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub entry_id: u32,
    pub dst_byte_mask: u16,
    pub data: [u8; VLENB],
}

pub const MB_CFLOW_BEAT_EMPTY: MbCflowBeatItem = MbCflowBeatItem {
    valid: false,
    tid: 0,
    mb_index: 0,
    rob_idx: 0,
    uop_idx: 0,
    entry_id: 0,
    dst_byte_mask: 0,
    data: [0; VLENB],
};

/// One cflow fault arrival (`cflow_return_fault`, MergeBuffer §1.1, LSQ-96).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbCflowFaultItem {
    pub valid: bool,
    pub tid: usize,
    pub mb_index: u16,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub entry_id: u32,
    /// Minimum faulting architectural element index in this cflow.
    pub fault_elem: u16,
    pub fault_info: FaultInfo,
}

pub const MB_CFLOW_FAULT_EMPTY: MbCflowFaultItem = MbCflowFaultItem {
    valid: false,
    tid: 0,
    mb_index: 0,
    rob_idx: 0,
    uop_idx: 0,
    entry_id: 0,
    fault_elem: MB_VL_NEW_NONE,
    fault_info: FAULT_NONE,
};

/// Direct-indexed `set_retry_fault(tid, fs_idx, uop_id, fault_elem, fault_info)` (LSQ-68/98).
/// Works even after the originating MB slot has been freed!
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbRetryFaultReq {
    pub tid: usize,
    pub fs_idx: u32,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub fault_elem: u16,
    pub fault_info: FaultInfo,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbFaultStateFreeReq {
    pub tid: usize,
    pub fs_idx: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbSquashReq {
    pub tid: usize,
    pub boundary_rob_idx: u32,
    pub include_inst: bool,
}

// ---- Outbound caller payloads (MergeBuffer §1.2) ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbVrfPartialWrite {
    pub valid: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub entry_id: u32,
    pub dest_vec_reg: usize,
    pub byte_enable: u16,
    pub data: [u8; VLENB],
}

pub const MB_VRF_WRITE_EMPTY: MbVrfPartialWrite = MbVrfPartialWrite {
    valid: false,
    tid: 0,
    rob_idx: 0,
    entry_id: 0,
    dest_vec_reg: 0,
    byte_enable: 0,
    data: [0; VLENB],
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbVrfWriteBatch {
    pub len: usize,
    pub writes: [MbVrfPartialWrite; LOAD_PORTS],
}

pub const MB_VRF_WRITE_BATCH_EMPTY: MbVrfWriteBatch = MbVrfWriteBatch {
    len: 0,
    writes: [MB_VRF_WRITE_EMPTY; LOAD_PORTS],
};

/// `create_vec_load` completion emission (`<= VLoadPorts = 1/cycle`, MergeBuffer §1.2).
#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct MbCreateVecLoadOut {
    pub valid: bool,
    pub seqnum: ProbeVal<u64>,
    pub tid: usize,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub entry_id: u32,
    pub lq_pos: u64,
    pub dest_vec_reg: usize,
    pub squashed: bool,
    pub fault_info: FaultInfo,
    pub vl_new_valid: bool,
    pub vl_new: u16,
    pub dest_alias_old: bool,
    /// True when FOF `vta = 0` truncation or `detail_missing` re-latch requires a flush-after squash.
    pub emit_trunc_squash: bool,
    pub detail_missing_squash: bool,
}

pub const MB_CREATE_VEC_LOAD_EMPTY: MbCreateVecLoadOut = MbCreateVecLoadOut {
    valid: false,
    seqnum: ProbeVal::new(0),
    tid: 0,
    rob_idx: 0,
    uop_idx: 0,
    entry_id: 0,
    lq_pos: 0,
    dest_vec_reg: 0,
    squashed: false,
    fault_info: FAULT_NONE,
    vl_new_valid: false,
    vl_new: 0,
    dest_alias_old: false,
    emit_trunc_squash: false,
    detail_missing_squash: false,
};

/// `set_dst_initialised` batch to VLQ (W18b).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbDstInitItem {
    pub tid: usize,
    pub lq_pos: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbDstInitBatch {
    pub len: usize,
    pub items: [MbDstInitItem; LOAD_PORTS],
}

pub const MB_DST_INIT_BATCH_EMPTY: MbDstInitBatch = MbDstInitBatch {
    len: 0,
    items: [MbDstInitItem { tid: 0, lq_pos: 0 }; LOAD_PORTS],
};

/// Squash-drop naming record (`(tid, rob_idx, uop_idx, entry_id)`, MergeBuffer §3.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbDropNameItem {
    pub tid: usize,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub entry_id: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbDropNameBatch {
    pub len: usize,
    pub items: [MbDropNameItem; 16],
}

pub const MB_DROP_NAME_BATCH_EMPTY: MbDropNameBatch = MbDropNameBatch {
    len: 0,
    items: [MbDropNameItem {
        tid: 0,
        rob_idx: 0,
        uop_idx: 0,
        entry_id: 0,
    }; 16],
};

/// Pure LSQ-52 normalized geometry, static mask, byte-mask completion, and 32b cyclic PE helpers.
#[ratchet::cl_pure]
pub mod pure {
    use super::{MbSlot, MB_E_FIRST_NONE};
    use crate::cl::lsq_v2::config::VLENB;

    /// LSQ-52 normalized architectural element width in bits:
    /// `EEW` for ordinary (unit-stride / strided / segment) loads, `SEW` for indexed loads.
    pub fn slot_data_bits(slot: &MbSlot) -> u8 {
        if slot.idx_eew > 0 {
            slot.sew
        } else {
            slot.eew
        }
    }

    /// LSQ-52 normalized geometry: `(elem_bytes, elems_in_chunk, chunk_base, local_e_base)`.
    pub fn slot_flow_geom(slot: &MbSlot) -> (usize, usize, usize, usize) {
        let data_bits = slot_data_bits(slot);
        let elem_bytes = if data_bits >= 8 { (data_bits / 8) as usize } else { 1 };
        let full_chunk = VLENB / elem_bytes;
        if slot.idx_eew > 0 && slot.idx_eew > data_bits {
            let idx_cnt = (VLENB * 8) / (slot.idx_eew as usize);
            let sub_cnt = if idx_cnt < full_chunk { idx_cnt } else { full_chunk };
            let sub_per_vreg = full_chunk / sub_cnt;
            let local_base = ((slot.chunk_idx as usize) % sub_per_vreg) * sub_cnt;
            (elem_bytes, sub_cnt, (slot.chunk_idx as usize) * sub_cnt, local_base)
        } else {
            (elem_bytes, full_chunk, (slot.chunk_idx as usize) * full_chunk, 0)
        }
    }

    /// Compute static participation mask `arch_mask ∩ [vstart, vl) ∩ chunk` once at `vec_exec_context` (LSQ-93).
    pub fn compute_static_mask(
        slot: &MbSlot,
        arch_mask: u16,
        vl: u16,
        vstart: u16,
    ) -> u16 {
        let (_, fcnt, chunk_base, local_base) = slot_flow_geom(slot);
        let mut pmask = 0u16;
        let mut i = 0usize;
        while i < fcnt {
            let e = chunk_base.wrapping_add(i);
            let active = e >= (vstart as usize)
                && e < (vl as usize)
                && (arch_mask.wrapping_shr(i as u32) & 1) != 0;
            if active {
                let bit = local_base.wrapping_add(i);
                if bit < 16 {
                    pmask |= 1u16.wrapping_shl(bit as u32);
                }
            }
            i += 1;
        }
        pmask
    }

    /// Expected arrived byte mask for a given element mask `elem_mask` and element byte width.
    pub fn expected_byte_mask(elem_mask: u16, elem_bytes: usize) -> u16 {
        let mut bmask = 0u16;
        let mut e = 0usize;
        while e < 16 {
            if (elem_mask.wrapping_shr(e as u32) & 1) != 0 {
                let base_b = e.wrapping_mul(elem_bytes);
                let mut k = 0usize;
                while k < elem_bytes {
                    let b = base_b.wrapping_add(k);
                    if b < VLENB {
                        bmask |= 1u16.wrapping_shl(b as u32);
                    }
                    k += 1;
                }
            }
            e += 1;
        }
        bmask
    }

    /// Participation mask with optional FOF `vl_eff` clamp (reads precomputed static `slot.mask_bits`).
    pub fn clamped_participation_mask(slot: &MbSlot, vl_clamp: u16) -> u16 {
        let (_, fcnt, chunk_base, local_base) = slot_flow_geom(slot);
        let mut pmask = 0u16;
        let mut i = 0usize;
        while i < fcnt {
            let bit = local_base.wrapping_add(i);
            let e = chunk_base.wrapping_add(i);
            if bit < 16 && (slot.mask_bits.wrapping_shr(bit as u32) & 1) != 0 && e < (vl_clamp as usize) {
                pmask |= 1u16.wrapping_shl(bit as u32);
            }
            i += 1;
        }
        pmask
    }

    /// Lowest active architectural element in this chunk, or `MB_E_FIRST_NONE` if vacuous.
    pub fn chunk_first_active_elem(slot: &MbSlot, static_mask: u16) -> u16 {
        let (_, fcnt, chunk_base, local_base) = slot_flow_geom(slot);
        let mut i = 0usize;
        while i < fcnt {
            let bit = local_base.wrapping_add(i);
            if bit < 16 && (static_mask.wrapping_shr(bit as u32) & 1) != 0 {
                return chunk_base.wrapping_add(i) as u16;
            }
            i += 1;
        }
        MB_E_FIRST_NONE
    }

    /// Shared 32-bit parallel masked/unmasked priority encoder starting at `rr_ptr` (LSQ-91).
    /// Returns `32` if `mask == 0`, else the first set index in `[rr_ptr..32)` wrapping to `[0..rr_ptr)`.
    pub fn pe32_cyclic(mask: u32, rr_ptr: u8) -> usize {
        if mask == 0 {
            return 32;
        }
        let ptr = (rr_ptr & 31) as u32;
        let hi_mask = mask & (!0u32).wrapping_shl(ptr);
        if hi_mask != 0 {
            hi_mask.trailing_zeros() as usize
        } else {
            mask.trailing_zeros() as usize
        }
    }
}

/// MergeBufferCL: shared vector cflow-return stage.
/// `MB_SZ` = 8 (minimal) or 16 (parity); `VLQ_SZ` retained for const-generic compatibility;
/// `instr_fault_state` is sized to `FAULT_RECORD_ENTRIES = 32` and `completion_q` to `COMPLETION_QUEUE_ENTRIES = 32`.
#[cl_component]
pub struct MergeBufferCL<
    const MB_SZ: usize = 8,
    const VLQ_SZ: usize = 24,
    const NT: usize = 1,
> {
    #[state(default = [MB_SLOT_EMPTY; MB_SZ])]
    pub slots: [MbSlot; MB_SZ],
    #[state(default = [INSTR_FAULT_STATE_EMPTY; FAULT_RECORD_ENTRIES])]
    pub instr_fault_state: [InstrFaultState; FAULT_RECORD_ENTRIES],
    #[state(default = [MB_FAULT_DETAIL_EMPTY; NT])]
    pub state_fault_detail: [MbFaultDetail; NT],
    #[state(default = [MB_CARRIER_INFO_EMPTY; NT])]
    pub state_carrier_info: [MbCarrierInfo; NT],
    #[state(default = [MB_COMP_RECORD_EMPTY; COMPLETION_QUEUE_ENTRIES])]
    pub completion_q: [MbCompRecord; COMPLETION_QUEUE_ENTRIES],
    #[state(default = COMPLETION_QUEUE_ENTRIES)]
    pub state_completion_credits: usize,
    #[state(default = [0; NT])]
    pub state_chunk_reserved: [u8; NT],
    /// Per-thread 5-bit `rr_ptr[tid]` sharing one 32b parallel masked/unmasked PE (LSQ-91).
    #[state(default = [0; NT])]
    pub rr_ptr: [u8; NT],
    #[state(default = 0)]
    pub rr_last_served: usize,
    /// Preselected 4-bit faulted-winner slot index (LSQ-91).
    #[state(default = MB_FAULT_SLOT_NONE)]
    pub preselected_fault_slot: u8,

    // On-demand VRF fill & s4 write scheduling state (LSQ-80/85/91/96).
    #[state(default = MB_VRF_FILL_READ_EMPTY)]
    pub vrf_fill_read_out: MbVrfFillReadOut,
    #[state(default = MB_FILL_WRITE_RESV_EMPTY)]
    pub state_fill_write_reserved: MbFillWriteReserved,
    #[state(default = false)]
    pub fill_vs_pl2_rr: bool,
    #[state(default = LOAD_MB_SCHED_HINTS_EMPTY)]
    pub lu_sched_hints: LoadMbSchedHints,
    #[state(default = false)]
    pub s4_write_throttle_c1: bool,
    /// Completion fire gates: R=1 VLQ live recheck, banked WB credit, W5 atomic deferral.
    #[state(default = true)]
    pub vlq_live_recheck_ok: bool,
    #[state(default = true)]
    pub wb_credit_avail: bool,
    #[state(default = false)]
    pub w5_defer_active: bool,

    // Staged outbound notifications emitted in #[once].
    #[state(default = MB_VRF_WRITE_BATCH_EMPTY)]
    pub staged_vrf_writes: MbVrfWriteBatch,
    #[next]
    staged_vrf_writes_next: Next<MbVrfWriteBatch>,

    #[state(default = MB_CREATE_VEC_LOAD_EMPTY)]
    pub staged_create: MbCreateVecLoadOut,
    #[next]
    staged_create_next: Next<MbCreateVecLoadOut>,

    #[state(default = MB_DST_INIT_BATCH_EMPTY)]
    staged_dst_init: MbDstInitBatch,
    #[next]
    staged_dst_init_next: Next<MbDstInitBatch>,

    #[state(default = MB_DROP_NAME_BATCH_EMPTY)]
    staged_drop_name: MbDropNameBatch,
    #[next]
    staged_drop_name_next: Next<MbDropNameBatch>,

    // Layer-1 buffered inputs.
    #[pending]
    pending_alloc: PendingBatch<PendingMbAlloc, LOAD_INSERT_PORTS>,
    #[pending]
    pending_ctx: Pending<MbExecContextReq>,
    #[pending]
    pending_beats: PendingBatch<MbCflowBeatItem, LOAD_PORTS>,
    #[pending]
    pending_faults: PendingBatch<MbCflowFaultItem, LOAD_PORTS>,
    #[pending]
    pending_retry_faults: PendingBatch<MbRetryFaultReq, 4>,
    #[pending]
    pending_fill_resp: Pending<MbVrfFillResp>,
    #[pending]
    pending_sched_hints: Pending<LoadMbSchedHints>,
    #[pending]
    pending_fire_gates: Pending<(bool, bool, bool)>,
    #[pending]
    pending_fs_free: PendingBatch<MbFaultStateFreeReq, 4>,
    #[pending]
    pending_squash: Pending<MbSquashReq>,

    #[caller]
    pub out_vrf_write: Caller<MbVrfWriteBatch, ()>,
    #[caller]
    pub out_create_vec_load: Caller<MbCreateVecLoadOut, ()>,
    #[caller]
    pub out_dst_init: Caller<MbDstInitBatch, ()>,
    #[caller]
    pub out_drop_name: Caller<MbDropNameBatch, ()>,

    pub rob_id_w: u32,
    pub lq_id_w: u32,
}

impl<const MB_SZ: usize, const VLQ_SZ: usize, const NT: usize> MergeBufferCL<MB_SZ, VLQ_SZ, NT> {
    pub fn construct(rob_id_w: u32, lq_id_w: u32) -> Self {
        assert!(MB_SZ >= 8 * NT, "MergeBufferSize must be >= 8 * NumEnabledThreads");
        let _ = VLQ_SZ;
        Self::cl_new(rob_id_w, lq_id_w)
    }
}

#[cl_impl]
impl<const MB_SZ: usize, const VLQ_SZ: usize, const NT: usize> MergeBufferCL<MB_SZ, VLQ_SZ, NT> {
    fn find_free_slot(&self) -> Option<usize> {
        let mut i = 0;
        while i < MB_SZ {
            if !self.slots[i].valid && !self.slots[i].marked_dead {
                let mut claimed = false;
                for pa in self.pending_alloc.iter() {
                    if pa.slot_idx == i {
                        claimed = true;
                        break;
                    }
                }
                if !claimed {
                    return Some(i);
                }
            }
            i = i.wrapping_add(1);
        }
        None
    }

    fn find_free_fs(&self) -> Option<usize> {
        let mut i = 0;
        while i < FAULT_RECORD_ENTRIES {
            if !self.instr_fault_state[i].valid {
                let mut claimed = false;
                for pa in self.pending_alloc.iter() {
                    if pa.req.uop_idx == 0 && (pa.req.fs_idx as usize) == i {
                        claimed = true;
                        break;
                    }
                }
                if !claimed {
                    return Some(i);
                }
            }
            i = i.wrapping_add(1);
        }
        None
    }

    // ---- CalleeIfcCL (MergeBuffer §1.1) ----

    #[callee]
    pub fn alloc_slot(&mut self, req: MbAllocSlotReq) -> MbAllocSlotResp {
        assert!(req.tid < NT, "MergeBuffer::alloc_slot tid out of range");
        // FOF carrier serialization (LSQ-98): reject a second FOF instruction while one is live for `tid`.
        if req.fof
            && req.uop_idx == 0
            && self.state_carrier_info[req.tid].valid
            && self.state_carrier_info[req.tid].rob_idx != req.rob_idx
        {
            return MbAllocSlotResp {
                ok: false,
                mb_index: MB_IDX_NONE,
                fs_idx: MB_FS_IDX_NONE,
            };
        }
        if self.pending_alloc.len() >= LOAD_INSERT_PORTS {
            return MbAllocSlotResp {
                ok: false,
                mb_index: MB_IDX_NONE,
                fs_idx: MB_FS_IDX_NONE,
            };
        }
        let slot_idx = match self.find_free_slot() {
            Some(i) => i,
            None => {
                return MbAllocSlotResp {
                    ok: false,
                    mb_index: MB_IDX_NONE,
                    fs_idx: MB_FS_IDX_NONE,
                };
            }
        };
        let fs_idx = if req.uop_idx == 0 {
            match self.find_free_fs() {
                Some(f) => f as u32,
                None => {
                    return MbAllocSlotResp {
                        ok: false,
                        mb_index: MB_IDX_NONE,
                        fs_idx: MB_FS_IDX_NONE,
                    };
                }
            }
        } else {
            assert!(
                (req.fs_idx as usize) < FAULT_RECORD_ENTRIES,
                "MergeBuffer::alloc_slot uop_idx>0 invalid fs_idx"
            );
            req.fs_idx
        };

        let mut latched = req;
        latched.fs_idx = fs_idx;
        self.pending_alloc.push(PendingMbAlloc {
            slot_idx,
            req: latched,
        });

        MbAllocSlotResp {
            ok: true,
            mb_index: slot_idx as u16,
            fs_idx,
        }
    }

    #[callee]
    pub fn vec_exec_context(&mut self, req: MbExecContextReq) {
        assert!(req.tid < NT, "MergeBuffer::vec_exec_context tid out of range");
        assert!(
            (req.mb_index as usize) < MB_SZ,
            "MergeBuffer::vec_exec_context mb_index OOB"
        );
        self.pending_ctx.set(req);
    }

    #[callee]
    pub fn cflow_return_beat(&mut self, req: MbCflowBeatItem) {
        self.pending_beats.push(req);
    }

    #[callee]
    pub fn cflow_return_fault(&mut self, req: MbCflowFaultItem) {
        self.pending_faults.push(req);
    }

    /// Direct-indexed post-slot-free retry fault latch (LSQ-68/98).
    #[callee]
    pub fn set_retry_fault(&mut self, req: MbRetryFaultReq) {
        assert!(req.tid < NT, "MergeBuffer::set_retry_fault tid out of range");
        self.pending_retry_faults.push(req);
    }

    /// Return old_vd for an on-demand `vrf_fill_read` (LSQ-80/85/91).
    #[callee]
    pub fn deliver_vrf_fill_resp(&mut self, resp: MbVrfFillResp) {
        self.pending_fill_resp.set(resp);
    }

    /// Deliver LoadUnit s4-write scheduling hints (`s3_vec_hit_count`, `pl2_vec_resp_pending`).
    #[callee]
    pub fn deliver_lu_sched_hints(&mut self, hints: LoadMbSchedHints) {
        self.pending_sched_hints.set(hints);
    }

    /// Configure completion fire gates: `(vlq_live_recheck_ok, wb_credit_avail, w5_defer_active)`.
    #[callee]
    pub fn deliver_fire_gates(&mut self, gates: (bool, bool, bool)) {
        self.pending_fire_gates.set(gates);
    }

    #[callee]
    pub fn fault_state_free(&mut self, req: MbFaultStateFreeReq) {
        assert!(req.tid < NT, "MergeBuffer::fault_state_free tid out of range");
        self.pending_fs_free.push(req);
    }

    #[callee]
    pub fn squash(&mut self, req: MbSquashReq) {
        assert!(req.tid < NT, "MergeBuffer::squash tid out of range");
        self.pending_squash.set(req);
    }

    // ---- Combinational reads (MergeBuffer §1.2) ----

    #[callee]
    pub fn fs_free_count(&self) -> usize {
        let mut cnt = 0;
        let mut i = 0;
        while i < FAULT_RECORD_ENTRIES {
            if !self.instr_fault_state[i].valid {
                cnt += 1;
            }
            i += 1;
        }
        cnt
    }

    #[callee]
    pub fn mb_free_count(&self) -> usize {
        let mut cnt = 0;
        let mut i = 0;
        while i < MB_SZ {
            if !self.slots[i].valid && !self.slots[i].marked_dead {
                cnt += 1;
            }
            i += 1;
        }
        cnt
    }

    #[callee]
    pub fn read_vrf_fill_read(&self) -> MbVrfFillReadOut {
        self.vrf_fill_read_out
    }

    #[callee]
    pub fn read_s4_write_throttle_c1(&self) -> bool {
        self.s4_write_throttle_c1
    }

    #[callee]
    pub fn can_accept_fof(&self, tid: usize) -> bool {
        tid < NT && !self.state_carrier_info[tid].valid
    }

    // ---- ONCE: emit staged outbound calls ----

    #[once]
    pub fn up_emit(&mut self) {
        if self.staged_vrf_writes.len > 0
            && self.out_vrf_write.try_call(self.staged_vrf_writes).is_some()
        {
            self.staged_vrf_writes_next.set(MB_VRF_WRITE_BATCH_EMPTY);
        }
        if self.staged_create.valid
            && self
                .out_create_vec_load
                .try_call(self.staged_create)
                .is_some()
        {
            self.staged_create_next.set(MB_CREATE_VEC_LOAD_EMPTY);
        }
        if self.staged_dst_init.len > 0
            && self.out_dst_init.try_call(self.staged_dst_init).is_some()
        {
            self.staged_dst_init_next.set(MB_DST_INIT_BATCH_EMPTY);
        }
        if self.staged_drop_name.len > 0
            && self.out_drop_name.try_call(self.staged_drop_name).is_some()
        {
            self.staged_drop_name_next.set(MB_DROP_NAME_BATCH_EMPTY);
        }
    }

    // ---- COMMIT ----

    #[commit]
    pub fn commit_state(&mut self) {
        let mut vrf_batch = MB_VRF_WRITE_BATCH_EMPTY;
        let mut dst_init_batch = MB_DST_INIT_BATCH_EMPTY;
        let mut drop_batch = MB_DROP_NAME_BATCH_EMPTY;

        if let Some(h) = self.pending_sched_hints.try_consume() {
            self.lu_sched_hints = h;
        }
        if let Some((vlq_ok, wb_ok, w5_def)) = self.pending_fire_gates.try_consume() {
            self.vlq_live_recheck_ok = vlq_ok;
            self.wb_credit_avail = wb_ok;
            self.w5_defer_active = w5_def;
        }

        // 0. Bulk-free previously squash-marked slots (1 cycle after mark pass, §3.3).
        let mut i = 0;
        while i < MB_SZ {
            if self.slots[i].marked_dead {
                self.slots[i] = MB_SLOT_EMPTY;
            }
            i += 1;
        }

        // 1. Free fault_state records via Parent W46 (§1.1).
        for ff in self.pending_fs_free.drain() {
            let idx = ff.fs_idx as usize;
            if idx < FAULT_RECORD_ENTRIES && self.instr_fault_state[idx].valid {
                assert!(
                    self.instr_fault_state[idx].tid == ff.tid,
                    "MergeBuffer::fault_state_free tid mismatch"
                );
                if self.state_fault_detail[ff.tid].valid
                    && self.state_fault_detail[ff.tid].fs_idx == ff.fs_idx
                {
                    self.state_fault_detail[ff.tid] = MB_FAULT_DETAIL_EMPTY;
                }
                if self.state_carrier_info[ff.tid].valid
                    && self.state_carrier_info[ff.tid].fs_idx == ff.fs_idx
                {
                    self.state_carrier_info[ff.tid] = MB_CARRIER_INFO_EMPTY;
                }
                self.instr_fault_state[idx] = INSTR_FAULT_STATE_EMPTY;
            }
        }

        // 2. Squash mark (§3.3 + DEV2-S9 owner squash-clear of staged writes & local lq_snap purge).
        if let Some(sq) = self.pending_squash.try_consume() {
            // DEV2-S9: owner squash-clear of staged_vrf_writes & state_fill_write_reserved!
            let mut keep_w = 0usize;
            let mut wi = 0usize;
            while wi < self.staged_vrf_writes.len {
                let w = self.staged_vrf_writes.writes[wi];
                let killed = w.valid
                    && w.tid == sq.tid
                    && if sq.include_inst {
                        types::pure::is_not_before(w.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    } else {
                        types::pure::is_after(w.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    };
                if !killed {
                    self.staged_vrf_writes.writes[keep_w] = w;
                    keep_w += 1;
                }
                wi += 1;
            }
            let mut zi = keep_w;
            while zi < LOAD_PORTS {
                self.staged_vrf_writes.writes[zi] = MB_VRF_WRITE_EMPTY;
                zi += 1;
            }
            self.staged_vrf_writes.len = keep_w;

            if self.state_fill_write_reserved.valid && self.state_fill_write_reserved.tid == sq.tid {
                let fidx = self.state_fill_write_reserved.mb_index as usize;
                if fidx < MB_SZ && self.slots[fidx].valid {
                    let fk = if sq.include_inst {
                        types::pure::is_not_before(self.slots[fidx].rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    } else {
                        types::pure::is_after(self.slots[fidx].rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    };
                    if fk {
                        self.state_fill_write_reserved = MB_FILL_WRITE_RESV_EMPTY;
                    }
                }
            }

            if self.state_carrier_info[sq.tid].valid {
                let ck = if sq.include_inst {
                    types::pure::is_not_before(
                        self.state_carrier_info[sq.tid].rob_idx,
                        sq.boundary_rob_idx,
                        self.rob_id_w,
                    )
                } else {
                    types::pure::is_after(
                        self.state_carrier_info[sq.tid].rob_idx,
                        sq.boundary_rob_idx,
                        self.rob_id_w,
                    )
                };
                if ck {
                    self.state_carrier_info[sq.tid] = MB_CARRIER_INFO_EMPTY;
                }
            }

            let mut s_i = 0;
            while s_i < MB_SZ {
                let sl = self.slots[s_i];
                if sl.valid && sl.tid == sq.tid {
                    let killed = if sq.include_inst {
                        types::pure::is_not_before(sl.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    } else {
                        types::pure::is_after(sl.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    };
                    if killed {
                        if sl.complete_pending && drop_batch.len < 16 {
                            drop_batch.items[drop_batch.len] = MbDropNameItem {
                                tid: sl.tid,
                                rob_idx: sl.rob_idx,
                                uop_idx: sl.uop_idx,
                                entry_id: sl.entry_id,
                            };
                            drop_batch.len += 1;
                        }
                        self.slots[s_i].valid = false;
                        self.slots[s_i].marked_dead = true;
                        self.slots[s_i].complete_pending = false;
                        self.slots[s_i].vacuous_pending = false;
                        self.slots[s_i].fill_pending = false;
                    }
                }
                s_i += 1;
            }

            // Local completion_q purge (0 VLQ reads) + credit return.
            let mut q_i = 0;
            while q_i < COMPLETION_QUEUE_ENTRIES {
                let rec = self.completion_q[q_i];
                if rec.valid && rec.tid == sq.tid {
                    let killed = if sq.include_inst {
                        types::pure::is_not_before(rec.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    } else {
                        types::pure::is_after(rec.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    };
                    if killed {
                        if drop_batch.len < 16 {
                            drop_batch.items[drop_batch.len] = MbDropNameItem {
                                tid: rec.tid,
                                rob_idx: rec.rob_idx,
                                uop_idx: rec.uop_idx,
                                entry_id: rec.entry_id,
                            };
                            drop_batch.len += 1;
                        }
                        self.completion_q[q_i] = MB_COMP_RECORD_EMPTY;
                        self.state_completion_credits = self.state_completion_credits.saturating_add(1);
                    }
                }
                q_i += 1;
            }
        }
        if drop_batch.len > 0 {
            self.staged_drop_name = drop_batch;
        }

        // 3. Apply vec_exec_context (W2a, LSQ-93 static mask precomputation, R=1 cold vl/vstart).
        if let Some(ctx) = self.pending_ctx.try_consume() {
            let idx = ctx.mb_index as usize;
            if idx < MB_SZ && self.slots[idx].valid && self.slots[idx].tid == ctx.tid {
                if ctx.override_vl_vstart {
                    self.slots[idx].vl = ctx.vl;
                    self.slots[idx].vstart = ctx.vstart;
                }
                let vl = self.slots[idx].vl;
                let vstart = self.slots[idx].vstart;
                let smask = pure::compute_static_mask(&self.slots[idx], ctx.vma_mask, vl, vstart);
                self.slots[idx].mask_bits = smask;
                self.slots[idx].has_exec_context = true;

                // Track lowest active architectural element on instr_fault_state for FOF partial vs. trap.
                let fs_i = self.slots[idx].fs_idx as usize;
                if fs_i < FAULT_RECORD_ENTRIES && self.instr_fault_state[fs_i].valid {
                    let cand = pure::chunk_first_active_elem(&self.slots[idx], smask);
                    if cand < self.instr_fault_state[fs_i].first_active_elem {
                        self.instr_fault_state[fs_i].first_active_elem = cand;
                    }
                }

                // On-demand fill check: skip VRF fill read if `prev_vec_reg == dest_vec_reg`!
                let needs_fill = self.slots[idx].prev_vec_reg != self.slots[idx].dest_vec_reg
                    && (smask != 0xFFFF || !self.slots[idx].vta);
                if needs_fill && !self.slots[idx].fill_done {
                    self.slots[idx].fill_pending = true;
                } else {
                    self.slots[idx].fill_pending = false;
                    self.slots[idx].fill_done = true;
                }

                if smask == 0 {
                    self.slots[idx].vacuous_pending = true;
                    let (_, fcnt, chunk_base, _) = pure::slot_flow_geom(&self.slots[idx]);
                    let chunk_end = chunk_base.wrapping_add(fcnt);
                    if chunk_end <= (vstart as usize) && vstart > 0 {
                        self.slots[idx].is_below_vstart_resume = true;
                    }
                }
            }
        }

        // 3b. Process returned on-demand VRF fill response (checked on `(tid, entry_id)`, LSQ-80/96).
        if let Some(fr) = self.pending_fill_resp.try_consume() {
            if fr.valid {
                let idx = fr.mb_index as usize;
                if idx < MB_SZ
                    && self.slots[idx].valid
                    && self.slots[idx].tid == fr.tid
                    && self.slots[idx].entry_id == fr.entry_id
                {
                    let (elem_bytes, _, _, _) = pure::slot_flow_geom(&self.slots[idx]);
                    let active_bytes = pure::expected_byte_mask(self.slots[idx].mask_bits, elem_bytes);
                    let fill_be = (!active_bytes) & (!self.slots[idx].byte_arrived);
                    let mut fill_data = fr.old_vd;
                    if self.slots[idx].vta {
                        // Tail-agnostic bytes above vl filled with 0xFF.
                        let mut b = 0usize;
                        while b < VLENB {
                            let local_e = b / elem_bytes;
                            let (_, _, chunk_base, local_base) = pure::slot_flow_geom(&self.slots[idx]);
                            let e = chunk_base.wrapping_add(local_e.saturating_sub(local_base));
                            if e >= (self.slots[idx].vl as usize) {
                                fill_data[b] = 0xFF;
                            }
                            b += 1;
                        }
                    }
                    if fill_be != 0 && vrf_batch.len < LOAD_PORTS {
                        vrf_batch.writes[vrf_batch.len] = MbVrfPartialWrite {
                            valid: true,
                            tid: self.slots[idx].tid,
                            rob_idx: self.slots[idx].rob_idx,
                            entry_id: self.slots[idx].entry_id,
                            dest_vec_reg: self.slots[idx].dest_vec_reg,
                            byte_enable: fill_be,
                            data: fill_data,
                        };
                        vrf_batch.len += 1;
                    }
                    self.slots[idx].fill_pending = false;
                    self.slots[idx].fill_done = true;
                    if !self.slots[idx].dst_initialised {
                        self.slots[idx].dst_initialised = true;
                        if dst_init_batch.len < LOAD_PORTS {
                            dst_init_batch.items[dst_init_batch.len] = MbDstInitItem {
                                tid: self.slots[idx].tid,
                                lq_pos: self.slots[idx].lq_pos,
                            };
                            dst_init_batch.len += 1;
                        }
                    }
                }
            }
            self.state_fill_write_reserved = MB_FILL_WRITE_RESV_EMPTY;
        }

        // 4. Process direct-indexed `set_retry_fault(tid, fs_idx, ...)` (works post-slot-free, LSQ-68/98).
        for rf in self.pending_retry_faults.drain() {
            let fsi = rf.fs_idx as usize;
            if fsi < FAULT_RECORD_ENTRIES
                && self.instr_fault_state[fsi].valid
                && self.instr_fault_state[fsi].tid == rf.tid
            {
                self.instr_fault_state[fsi].has_retry_fault = true;
                if rf.fault_elem < self.instr_fault_state[fsi].retry_fault_elem
                    || self.instr_fault_state[fsi].retry_fault_elem == MB_VL_NEW_NONE
                {
                    self.instr_fault_state[fsi].retry_fault_elem = rf.fault_elem;
                }
                if rf.fault_elem < self.instr_fault_state[fsi].vl_new {
                    self.instr_fault_state[fsi].vl_new = rf.fault_elem;
                }
                if rf.tid < NT {
                    let cur = self.state_fault_detail[rf.tid];
                    if !cur.valid {
                        self.state_fault_detail[rf.tid] = MbFaultDetail {
                            valid: true,
                            fs_idx: rf.fs_idx,
                            rob_idx: rf.rob_idx,
                            fault_elem: rf.fault_elem,
                            fault_info: rf.fault_info,
                        };
                    } else if cur.fs_idx == rf.fs_idx {
                        if rf.fault_elem < cur.fault_elem {
                            self.state_fault_detail[rf.tid].fault_elem = rf.fault_elem;
                            self.state_fault_detail[rf.tid].fault_info = rf.fault_info;
                        }
                    } else if types::pure::is_before(rf.rob_idx, cur.rob_idx, self.rob_id_w) {
                        let evicted = cur.fs_idx as usize;
                        if evicted < FAULT_RECORD_ENTRIES && self.instr_fault_state[evicted].valid {
                            self.instr_fault_state[evicted].detail_missing = true;
                        }
                        self.state_fault_detail[rf.tid] = MbFaultDetail {
                            valid: true,
                            fs_idx: rf.fs_idx,
                            rob_idx: rf.rob_idx,
                            fault_elem: rf.fault_elem,
                            fault_info: rf.fault_info,
                        };
                    } else {
                        let fsi_m = rf.fs_idx as usize;
                        if fsi_m < FAULT_RECORD_ENTRIES && self.instr_fault_state[fsi_m].valid {
                            self.instr_fault_state[fsi_m].detail_missing = true;
                        }
                    }
                }
            }
        }

        // 4b. Process cflow_return_fault (filtered by `(tid, entry_id)`, architectural element index, LSQ-52/68/96).
        for flt in self.pending_faults.drain() {
            if !flt.valid {
                continue;
            }
            let idx = flt.mb_index as usize;
            if idx >= MB_SZ
                || !self.slots[idx].valid
                || self.slots[idx].tid != flt.tid
                || self.slots[idx].entry_id != flt.entry_id
            {
                continue;
            }
            assert!(
                self.slots[idx].has_exec_context,
                "MergeBuffer: fault arrived before vec_exec_context"
            );
            let f_elem = flt.fault_elem;
            if !self.slots[idx].has_fault || f_elem < self.slots[idx].fault_elem {
                self.slots[idx].has_fault = true;
                self.slots[idx].fault_elem = f_elem;
                let fs_i = self.slots[idx].fs_idx as usize;
                let f_tid = self.slots[idx].tid;
                let f_rob = self.slots[idx].rob_idx;
                let f_fs = self.slots[idx].fs_idx;
                let f_field = self.slots[idx].field_idx & 0x7;
                if fs_i < FAULT_RECORD_ENTRIES && self.instr_fault_state[fs_i].valid {
                    if f_elem < self.instr_fault_state[fs_i].vl_new {
                        self.instr_fault_state[fs_i].vl_new = f_elem;
                        self.instr_fault_state[fs_i].carrier_field_idx = f_field;
                    } else if f_elem == self.instr_fault_state[fs_i].vl_new
                        && f_field < self.instr_fault_state[fs_i].carrier_field_idx
                    {
                        self.instr_fault_state[fs_i].carrier_field_idx = f_field;
                    }
                }
                if f_tid < NT {
                    let cur = self.state_fault_detail[f_tid];
                    if !cur.valid {
                        self.state_fault_detail[f_tid] = MbFaultDetail {
                            valid: true,
                            fs_idx: f_fs,
                            rob_idx: f_rob,
                            fault_elem: f_elem,
                            fault_info: flt.fault_info,
                        };
                    } else if cur.fs_idx == f_fs {
                        if f_elem < cur.fault_elem {
                            self.state_fault_detail[f_tid].fault_elem = f_elem;
                            self.state_fault_detail[f_tid].fault_info = flt.fault_info;
                        }
                    } else if types::pure::is_before(f_rob, cur.rob_idx, self.rob_id_w) {
                        let evicted = cur.fs_idx as usize;
                        if evicted < FAULT_RECORD_ENTRIES && self.instr_fault_state[evicted].valid {
                            self.instr_fault_state[evicted].detail_missing = true;
                        }
                        self.state_fault_detail[f_tid] = MbFaultDetail {
                            valid: true,
                            fs_idx: f_fs,
                            rob_idx: f_rob,
                            fault_elem: f_elem,
                            fault_info: flt.fault_info,
                        };
                    } else {
                        let fsi_m = f_fs as usize;
                        if fsi_m < FAULT_RECORD_ENTRIES && self.instr_fault_state[fsi_m].valid {
                            self.instr_fault_state[fsi_m].detail_missing = true;
                        }
                    }
                }
                if !self.slots[idx].dst_initialised {
                    self.slots[idx].dst_initialised = true;
                    if dst_init_batch.len < LOAD_PORTS {
                        dst_init_batch.items[dst_init_batch.len] = MbDstInitItem {
                            tid: self.slots[idx].tid,
                            lq_pos: self.slots[idx].lq_pos,
                        };
                        dst_init_batch.len += 1;
                    }
                }
                self.slots[idx].complete_pending = true;
            }
        }

        // 5. Process cflow_return_beat (filtered by `(tid, entry_id)`, DEV2-S9 same-cycle beat merge, LSQ-52/96).
        for bt in self.pending_beats.drain() {
            if !bt.valid {
                continue;
            }
            let idx = bt.mb_index as usize;
            if idx >= MB_SZ
                || !self.slots[idx].valid
                || self.slots[idx].tid != bt.tid
                || self.slots[idx].entry_id != bt.entry_id
            {
                continue;
            }
            assert!(
                self.slots[idx].has_exec_context,
                "MergeBuffer: beat arrived before vec_exec_context"
            );

            let fs_i = self.slots[idx].fs_idx as usize;
            let instr_vn = if fs_i < FAULT_RECORD_ENTRIES && self.instr_fault_state[fs_i].valid {
                self.instr_fault_state[fs_i].vl_new
            } else {
                MB_VL_NEW_NONE
            };

            let (elem_bytes, _, chunk_base, local_e_base) = pure::slot_flow_geom(&self.slots[idx]);
            let mut out_data = [0u8; VLENB];
            let mut out_be = 0u16;

            let mut b = 0usize;
            while b < VLENB {
                if (bt.dst_byte_mask.wrapping_shr(b as u32) & 1) != 0 {
                    let local_e = b / elem_bytes;
                    let e = chunk_base.wrapping_add(local_e.saturating_sub(local_e_base));
                    let fault_drop =
                        self.slots[idx].has_fault && (e as u16) >= self.slots[idx].fault_elem;
                    let trunc_tail = instr_vn != MB_VL_NEW_NONE && (e as u16) >= instr_vn;
                    if !fault_drop && !trunc_tail {
                        out_data[b] = bt.data[b];
                        out_be |= 1u16.wrapping_shl(b as u32);
                        self.slots[idx].byte_arrived |= 1u16.wrapping_shl(b as u32);
                    }
                }
                b += 1;
            }

            if !self.slots[idx].dst_initialised {
                self.slots[idx].dst_initialised = true;
                if dst_init_batch.len < LOAD_PORTS {
                    dst_init_batch.items[dst_init_batch.len] = MbDstInitItem {
                        tid: self.slots[idx].tid,
                        lq_pos: self.slots[idx].lq_pos,
                    };
                    dst_init_batch.len += 1;
                }
            }
            if out_be != 0 {
                // DEV2-S9: same-cycle beat merge into existing write entry for same `(tid, entry_id, dest_vec_reg)`!
                let mut merged = false;
                let mut wi = 0usize;
                while wi < vrf_batch.len {
                    let w = vrf_batch.writes[wi];
                    if w.valid
                        && w.tid == self.slots[idx].tid
                        && w.entry_id == self.slots[idx].entry_id
                        && w.dest_vec_reg == self.slots[idx].dest_vec_reg
                    {
                        let mut mb = 0usize;
                        while mb < VLENB {
                            if (out_be.wrapping_shr(mb as u32) & 1) != 0 {
                                vrf_batch.writes[wi].data[mb] = out_data[mb];
                            }
                            mb += 1;
                        }
                        vrf_batch.writes[wi].byte_enable |= out_be;
                        merged = true;
                        break;
                    }
                    wi += 1;
                }
                if !merged && vrf_batch.len < LOAD_PORTS {
                    vrf_batch.writes[vrf_batch.len] = MbVrfPartialWrite {
                        valid: true,
                        tid: self.slots[idx].tid,
                        rob_idx: self.slots[idx].rob_idx,
                        entry_id: self.slots[idx].entry_id,
                        dest_vec_reg: self.slots[idx].dest_vec_reg,
                        byte_enable: out_be,
                        data: out_data,
                    };
                    vrf_batch.len += 1;
                }
            }
        }

        // 6. Serve pending vacuous / below-vstart fills in slack VRF write slots (§3.2 #1).
        let mut s_i = 0;
        while s_i < MB_SZ && vrf_batch.len < LOAD_PORTS {
            if self.slots[s_i].valid
                && self.slots[s_i].vacuous_pending
                && !self.slots[s_i].has_fault
                && self.slots[s_i].fill_done
            {
                let fill_val = if self.slots[s_i].vta && !self.slots[s_i].is_below_vstart_resume {
                    [0xFFu8; VLENB]
                } else {
                    [0u8; VLENB]
                };
                vrf_batch.writes[vrf_batch.len] = MbVrfPartialWrite {
                    valid: true,
                    tid: self.slots[s_i].tid,
                    rob_idx: self.slots[s_i].rob_idx,
                    entry_id: self.slots[s_i].entry_id,
                    dest_vec_reg: self.slots[s_i].dest_vec_reg,
                    byte_enable: 0xFFFF,
                    data: fill_val,
                };
                vrf_batch.len += 1;
                self.slots[s_i].dst_initialised = true;
                self.slots[s_i].vacuous_pending = false;
                if dst_init_batch.len < LOAD_PORTS {
                    dst_init_batch.items[dst_init_batch.len] = MbDstInitItem {
                        tid: self.slots[s_i].tid,
                        lq_pos: self.slots[s_i].lq_pos,
                    };
                    dst_init_batch.len += 1;
                }
            }
            s_i += 1;
        }

        if vrf_batch.len > 0 {
            self.staged_vrf_writes = vrf_batch;
        }
        if dst_init_batch.len > 0 {
            self.staged_dst_init = dst_init_batch;
        }

        // 6b. On-demand VRF fill read scheduling + fill_vs_pl2_rr + s4_write_throttle_c1 (LSQ-80/85/91/96).
        //     Window invariant: `s3_vec_hit_count + pl2 + fill <= 4 + 2k - 1` -> assert `s4_write_throttle_c1`
        //     when fill is owed and fast hits + PL2 saturate the VRF write budget.
        self.vrf_fill_read_out = MB_VRF_FILL_READ_EMPTY;
        let mut oldest_fill_slot = MB_SZ;
        let mut fi = 0usize;
        while fi < MB_SZ {
            let sl = self.slots[fi];
            if sl.valid && sl.has_exec_context && sl.fill_pending && !sl.fill_done {
                if oldest_fill_slot == MB_SZ
                    || types::pure::is_before(
                        sl.rob_idx,
                        self.slots[oldest_fill_slot].rob_idx,
                        self.rob_id_w,
                    )
                {
                    oldest_fill_slot = fi;
                }
            }
            fi += 1;
        }
        let fill_owed = oldest_fill_slot < MB_SZ && !self.state_fill_write_reserved.valid;
        let pl2_owed = self.lu_sched_hints.pl2_vec_resp_pending;
        let fast_hits = self.lu_sched_hints.s3_vec_hit_count as usize;
        // Toggle `fill_vs_pl2_rr` ONLY on actual service!
        let fill_wins_rr = !pl2_owed || !self.fill_vs_pl2_rr;
        let can_issue_fill = fill_owed && fill_wins_rr && fast_hits < LOAD_PORTS;
        if can_issue_fill {
            let sl = self.slots[oldest_fill_slot];
            self.vrf_fill_read_out = MbVrfFillReadOut {
                valid: true,
                tid: sl.tid,
                mb_index: oldest_fill_slot as u16,
                entry_id: sl.entry_id,
                prev_vec_reg: sl.prev_vec_reg,
                dest_vec_reg: sl.dest_vec_reg,
            };
            self.state_fill_write_reserved = MbFillWriteReserved {
                valid: true,
                tid: sl.tid,
                mb_index: oldest_fill_slot as u16,
                entry_id: sl.entry_id,
                dest_vec_reg: sl.dest_vec_reg,
            };
            if pl2_owed {
                self.fill_vs_pl2_rr = !self.fill_vs_pl2_rr;
            }
        } else if pl2_owed && fill_owed && !fill_wins_rr && fast_hits < LOAD_PORTS {
            // PL2 took the alternating turn -> toggle RR for next cycle's fill!
            self.fill_vs_pl2_rr = !self.fill_vs_pl2_rr;
        }
        // Throttle C1 vector fast hits when fill is owed/reserved alongside fast hits + PL2.
        self.s4_write_throttle_c1 =
            (fill_owed || self.state_fill_write_reserved.valid) && (fast_hits >= LOAD_PORTS || pl2_owed);

        // 7. Clean completion detection (paced <= 3/cycle, chunk finality `next_release_chunk`, durable `alias_old_mask`).
        let mut enq_this_cycle = 0usize;
        let mut s_c = 0;
        while s_c < MB_SZ && enq_this_cycle < LOAD_PORTS {
            let sl = self.slots[s_c];
            if sl.valid
                && sl.has_exec_context
                && !sl.has_fault
                && sl.dst_initialised
                && sl.fill_done
            {
                let (elem_bytes, _, chunk_base, _) = pure::slot_flow_geom(&sl);
                let exp_bytes = pure::expected_byte_mask(sl.mask_bits, elem_bytes);
                if (sl.byte_arrived & exp_bytes) == exp_bytes {
                    let fs_i = sl.fs_idx as usize;
                    // Segment chunk release gate (LSQ-98): chunk `c` cannot release ahead of `next_release_chunk`!
                    let chunk_ready = if fs_i < FAULT_RECORD_ENTRIES && self.instr_fault_state[fs_i].valid {
                        sl.chunk_idx <= self.instr_fault_state[fs_i].next_release_chunk
                    } else {
                        true
                    };
                    if chunk_ready && self.state_completion_credits > 0 {
                        let instr_vn = if fs_i < FAULT_RECORD_ENTRIES && self.instr_fault_state[fs_i].valid {
                            self.instr_fault_state[fs_i].vl_new
                        } else {
                            MB_VL_NEW_NONE
                        };
                        let dest_alias_old = !sl.is_below_vstart_resume
                            && instr_vn != MB_VL_NEW_NONE
                            && chunk_base >= (instr_vn as usize)
                            && !sl.vta;
                        if dest_alias_old
                            && fs_i < FAULT_RECORD_ENTRIES
                            && self.instr_fault_state[fs_i].valid
                            && sl.uop_idx < 64
                        {
                            self.instr_fault_state[fs_i].alias_old_mask |=
                                1u64.wrapping_shl(sl.uop_idx as u32);
                        }
                        if fs_i < FAULT_RECORD_ENTRIES && self.instr_fault_state[fs_i].valid {
                            self.instr_fault_state[fs_i].sib_unsettled =
                                self.instr_fault_state[fs_i].sib_unsettled.saturating_sub(1);
                            let cbit = 1u8.wrapping_shl((sl.chunk_idx & 7) as u32);
                            self.instr_fault_state[fs_i].chunk_settled_mask |= cbit;
                            if sl.chunk_idx == self.instr_fault_state[fs_i].next_release_chunk
                                && self.instr_fault_state[fs_i].next_release_chunk < 7
                            {
                                self.instr_fault_state[fs_i].next_release_chunk =
                                    self.instr_fault_state[fs_i].next_release_chunk.wrapping_add(1);
                            }
                        }

                        // Enqueue into state_completion_q[32] & release slot immediately.
                        let mut q_slot = COMPLETION_QUEUE_ENTRIES;
                        let mut q = 0;
                        while q < COMPLETION_QUEUE_ENTRIES {
                            if !self.completion_q[q].valid {
                                q_slot = q;
                                break;
                            }
                            q += 1;
                        }
                        assert!(
                            q_slot < COMPLETION_QUEUE_ENTRIES,
                            "MergeBuffer: state_completion_q[32] overflow"
                        );
                        self.completion_q[q_slot] = MbCompRecord {
                            valid: true,
                            tid: sl.tid,
                            rob_idx: sl.rob_idx,
                            uop_idx: sl.uop_idx,
                            chunk_idx: sl.chunk_idx,
                            fs_idx: sl.fs_idx,
                            entry_id: sl.entry_id,
                            lq_pos: sl.lq_pos,
                            dest_vec_reg: sl.dest_vec_reg,
                            seqnum: sl.seqnum,
                            squashed: sl.is_below_vstart_resume,
                            dest_alias_old,
                        };
                        self.state_completion_credits =
                            self.state_completion_credits.saturating_sub(1);
                        self.slots[s_c] = MB_SLOT_EMPTY;
                        enq_this_cycle += 1;
                    }
                }
            }
            s_c += 1;
        }

        // 8. Completion arbitration (<= VLoadPorts = 1 fire/cycle, faulted-first, R=1 VLQ recheck + WB credit + W5 defer).
        let _ = VLOAD_PORTS;
        let mut fired_out = MB_CREATE_VEC_LOAD_EMPTY;
        let fire_allowed = self.vlq_live_recheck_ok && self.wb_credit_avail && !self.w5_defer_active;

        // 8a. Faulted-first from live slots with complete_pending && !done (lowest field_idx FOF carrier tie-break).
        let mut f_best_valid = [false; NT];
        let mut f_best_idx = [0usize; NT];
        let mut s_f = 0;
        while s_f < MB_SZ {
            let sl = self.slots[s_f];
            if sl.valid && sl.has_fault && sl.complete_pending && !sl.done && sl.has_exec_context {
                let fs_i = sl.fs_idx as usize;
                let fs = if fs_i < FAULT_RECORD_ENTRIES && self.instr_fault_state[fs_i].valid {
                    self.instr_fault_state[fs_i]
                } else {
                    INSTR_FAULT_STATE_EMPTY
                };
                let chunk_final = sl.chunk_idx <= fs.next_release_chunk;
                let is_fof_partial = sl.fof && sl.fault_elem > fs.first_active_elem;
                let partial_ready = if is_fof_partial {
                    let (elem_bytes, _, _, _) = pure::slot_flow_geom(&sl);
                    let pmask = pure::clamped_participation_mask(&sl, sl.fault_elem);
                    let exp_bytes = pure::expected_byte_mask(pmask, elem_bytes);
                    let sib_done = fs.sib_remaining_dispatch == 0;
                    (sl.byte_arrived & exp_bytes) == exp_bytes && sib_done
                } else {
                    true
                };
                if chunk_final && partial_ready {
                    let t = sl.tid;
                    let better = if !f_best_valid[t] {
                        true
                    } else {
                        let cur = self.slots[f_best_idx[t]];
                        if types::pure::is_before(sl.rob_idx, cur.rob_idx, self.rob_id_w) {
                            true
                        } else if sl.rob_idx == cur.rob_idx {
                            if (sl.field_idx & 0x7) != (cur.field_idx & 0x7) {
                                (sl.field_idx & 0x7) < (cur.field_idx & 0x7)
                            } else {
                                types::pure::is_before(sl.entry_id, cur.entry_id, self.lq_id_w)
                            }
                        } else {
                            false
                        }
                    };
                    if better {
                        f_best_valid[t] = true;
                        f_best_idx[t] = s_f;
                    }
                }
            }
            s_f += 1;
        }

        let mut picked_fault_tid = NT;
        let mut step = 1;
        while step <= NT {
            let t = (self.rr_last_served + step) % NT;
            if f_best_valid[t] {
                picked_fault_tid = t;
                break;
            }
            step += 1;
        }
        self.preselected_fault_slot = if picked_fault_tid < NT {
            f_best_idx[picked_fault_tid] as u8
        } else {
            MB_FAULT_SLOT_NONE
        };

        if fire_allowed && picked_fault_tid < NT {
            let win = f_best_idx[picked_fault_tid];
            let sl = self.slots[win];
            let fs_i = sl.fs_idx as usize;
            let fs = if fs_i < FAULT_RECORD_ENTRIES && self.instr_fault_state[fs_i].valid {
                self.instr_fault_state[fs_i]
            } else {
                INSTR_FAULT_STATE_EMPTY
            };
            let is_fof_partial = sl.fof && sl.fault_elem > fs.first_active_elem;
            let carry_vl_new = is_fof_partial
                && sl.fault_elem == fs.vl_new
                && (sl.field_idx & 0x7) == fs.carrier_field_idx;
            let f_detail = if self.state_fault_detail[sl.tid].valid
                && self.state_fault_detail[sl.tid].fs_idx == sl.fs_idx
            {
                self.state_fault_detail[sl.tid].fault_info
            } else {
                FAULT_NONE
            };
            let dm_squash = !is_fof_partial && fs.detail_missing;
            fired_out = MbCreateVecLoadOut {
                valid: true,
                seqnum: sl.seqnum,
                tid: sl.tid,
                rob_idx: sl.rob_idx,
                uop_idx: sl.uop_idx,
                entry_id: sl.entry_id,
                lq_pos: sl.lq_pos,
                dest_vec_reg: sl.dest_vec_reg,
                squashed: false,
                fault_info: if is_fof_partial || dm_squash {
                    FAULT_NONE
                } else {
                    f_detail
                },
                vl_new_valid: carry_vl_new,
                // LSQ-52: architectural element units directly (zero conversion!).
                vl_new: if carry_vl_new { sl.fault_elem } else { 0 },
                dest_alias_old: false,
                emit_trunc_squash: (carry_vl_new && !sl.vta) || dm_squash,
                detail_missing_squash: dm_squash,
            };
            self.rr_last_served = picked_fault_tid;
            if fs_i < FAULT_RECORD_ENTRIES && self.instr_fault_state[fs_i].valid {
                self.instr_fault_state[fs_i].sib_unsettled =
                    self.instr_fault_state[fs_i].sib_unsettled.saturating_sub(1);
                if sl.chunk_idx == self.instr_fault_state[fs_i].next_release_chunk
                    && self.instr_fault_state[fs_i].next_release_chunk < 7
                {
                    self.instr_fault_state[fs_i].next_release_chunk =
                        self.instr_fault_state[fs_i].next_release_chunk.wrapping_add(1);
                }
            }
            self.slots[win] = MB_SLOT_EMPTY;
        } else if fire_allowed {
            // 8b. Clean completion queue arbitration via per-thread 5-bit `rr_ptr[tid]` 32b PE (LSQ-91, boost off).
            let mut per_tid_mask = [0u32; NT];
            let mut q = 0usize;
            while q < COMPLETION_QUEUE_ENTRIES {
                let rec = self.completion_q[q];
                if rec.valid && rec.tid < NT {
                    per_tid_mask[rec.tid] |= 1u32.wrapping_shl(q as u32);
                }
                q += 1;
            }
            let mut picked_clean_tid = NT;
            let mut stp = 1usize;
            while stp <= NT {
                let t = (self.rr_last_served + stp) % NT;
                if per_tid_mask[t] != 0 {
                    picked_clean_tid = t;
                    break;
                }
                stp += 1;
            }
            if picked_clean_tid < NT {
                let win = pure::pe32_cyclic(per_tid_mask[picked_clean_tid], self.rr_ptr[picked_clean_tid]);
                if win < COMPLETION_QUEUE_ENTRIES {
                    let rec = self.completion_q[win];
                    fired_out = MbCreateVecLoadOut {
                        valid: true,
                        seqnum: rec.seqnum,
                        tid: rec.tid,
                        rob_idx: rec.rob_idx,
                        uop_idx: rec.uop_idx,
                        entry_id: rec.entry_id,
                        lq_pos: rec.lq_pos,
                        dest_vec_reg: rec.dest_vec_reg,
                        squashed: rec.squashed,
                        fault_info: FAULT_NONE,
                        vl_new_valid: false,
                        vl_new: 0,
                        dest_alias_old: rec.dest_alias_old,
                        emit_trunc_squash: false,
                        detail_missing_squash: false,
                    };
                    self.rr_last_served = picked_clean_tid;
                    // Advance per-thread 5-bit rr_ptr past the firing queue_index (LSQ-91)!
                    self.rr_ptr[picked_clean_tid] = ((win + 1) & (COMPLETION_QUEUE_ENTRIES - 1)) as u8;
                    self.completion_q[win] = MB_COMP_RECORD_EMPTY;
                    self.state_completion_credits =
                        self.state_completion_credits.saturating_add(1);
                }
            }
        }
        if fired_out.valid {
            self.staged_create = fired_out;
        }

        // 9. Apply pending_alloc (slot + instr_fault_state[32] + FOF carrier birth, §1.1, §2).
        for pa in self.pending_alloc.drain() {
            let slot_idx = pa.slot_idx;
            let al = pa.req;
            let fs_i = al.fs_idx as usize;
            if al.uop_idx == 0 {
                let rem_disp = al.sib_total.saturating_sub(1);
                self.instr_fault_state[fs_i] = InstrFaultState {
                    valid: true,
                    tid: al.tid,
                    rob_idx: al.rob_idx,
                    fof: al.fof,
                    vta: al.vta,
                    vl_new: MB_VL_NEW_NONE,
                    first_active_elem: MB_E_FIRST_NONE,
                    sib_remaining_dispatch: rem_disp,
                    sib_unsettled: al.sib_total,
                    detail_missing: false,
                    next_release_chunk: 0,
                    chunk_settled_mask: 0,
                    alias_old_mask: 0,
                    carrier_field_idx: 7,
                    has_retry_fault: false,
                    retry_fault_elem: MB_VL_NEW_NONE,
                };
                if al.fof {
                    self.state_carrier_info[al.tid] = MbCarrierInfo {
                        valid: true,
                        fs_idx: al.fs_idx,
                        rob_idx: al.rob_idx,
                        field_idx: al.field_idx & 0x7,
                    };
                }
            } else if fs_i < FAULT_RECORD_ENTRIES && self.instr_fault_state[fs_i].valid {
                self.instr_fault_state[fs_i].sib_remaining_dispatch =
                    self.instr_fault_state[fs_i].sib_remaining_dispatch.saturating_sub(1);
            }
            let same_reg = al.prev_vec_reg == al.dest_vec_reg;
            self.slots[slot_idx] = MbSlot {
                valid: true,
                marked_dead: false,
                tid: al.tid,
                rob_idx: al.rob_idx,
                uop_idx: al.uop_idx,
                field_idx: al.field_idx & 0x7,
                chunk_idx: al.chunk_idx,
                seqnum: al.seqnum,
                dest_vec_reg: al.dest_vec_reg,
                prev_vec_reg: al.prev_vec_reg,
                sew: al.sew,
                eew: al.eew,
                idx_eew: al.idx_eew,
                vta: al.vta,
                fof: al.fof,
                // LSQ-52: architectural vl/vstart directly (no EEW->SEW conversion!).
                vl: al.vl,
                vstart: al.vstart,
                entry_id: al.entry_id,
                lq_pos: al.lq_pos,
                fs_idx: al.fs_idx,
                mask_bits: 0,
                has_exec_context: false,
                complete_pending: false,
                done: false,
                byte_arrived: 0,
                dst_initialised: false,
                fill_pending: false,
                fill_done: same_reg,
                has_fault: false,
                fault_elem: MB_VL_NEW_NONE,
                vacuous_pending: false,
                is_below_vstart_resume: false,
            };
        }
    }
}
