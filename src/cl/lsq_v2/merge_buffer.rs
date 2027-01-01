//! LSQv2_MergeBuffer — vector cflow-return stage, direct `vrf_partial_write`,
//! `instr_fault_state` first-fault tracking, vacuous/vstart-resume completion,
//! and `state_completion_q` arbitration (`docs/spec/block/LSQv2_MergeBuffer_SubBlock_Spec.md`).

use crate::cl::lsq_v2::config::{LOAD_INSERT_PORTS, LOAD_PORTS, UOP_NUM_MAX, VLENB, VLOAD_PORTS};
use crate::cl::lsq_v2::types;
use crate::cl::types::{FaultInfo, FAULT_NONE};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Next, Pending, PendingBatch, ProbeVal};

pub const MB_IDX_NONE: u16 = u16::MAX;
pub const MB_FS_IDX_NONE: u32 = u32::MAX;
pub const MB_VL_NEW_NONE: u16 = u16::MAX;
pub const MB_E_FIRST_NONE: u16 = u16::MAX;

/// Per-uop MergeBuffer slot state (MergeBuffer §2).
#[derive(Clone, Copy, Debug, ClTrace)]
pub struct MbSlot {
    pub valid: bool,
    pub marked_dead: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub field_idx: u8,
    pub chunk_idx: u8,
    pub seqnum: ProbeVal<u64>,
    pub dest_vec_reg: usize,
    pub ns_ls_elem: u8,
    pub sew: u8,
    pub eew: u8,
    pub idx_eew: u8,
    pub vma: bool,
    pub vta: bool,
    pub fof: bool,
    pub sext: bool,
    pub vl: u16,
    pub vstart: u16,
    pub vl_eff: u16,
    pub entry_id: u32,
    pub lq_pos: u64,
    pub fs_idx: u32,
    pub old_vd: [u8; VLENB],
    pub mask_bits: u16, // MaxFlowNum = 16 bits
    pub has_exec_context: bool,
    pub complete_pending: bool,
    pub done: bool,
    pub elem_valid: u16,   // MaxFlowNum = 16 bits
    pub byte_arrived: u16, // VLENB = 16 bits
    pub dst_initialised: bool,
    pub has_fault: bool,
    pub fault_elem: u16,
    pub fault_info: FaultInfo,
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
    ns_ls_elem: 0,
    sew: 8,
    eew: 8,
    idx_eew: 0,
    vma: false,
    vta: false,
    fof: false,
    sext: false,
    vl: 0,
    vstart: 0,
    vl_eff: 0,
    entry_id: 0,
    lq_pos: 0,
    fs_idx: MB_FS_IDX_NONE,
    old_vd: [0; VLENB],
    mask_bits: 0,
    has_exec_context: false,
    complete_pending: false,
    done: false,
    elem_valid: 0,
    byte_arrived: 0,
    dst_initialised: false,
    has_fault: false,
    fault_elem: MB_VL_NEW_NONE,
    fault_info: FAULT_NONE,
    vacuous_pending: false,
    is_below_vstart_resume: false,
};

/// Per-instruction fault state table entry (`instr_fault_state[VLQ_SZ]`, MergeBuffer §2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct InstrFaultState {
    pub valid: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub ctx_arrived: u8, // up to uopNum_max = 8 chunk bits
    pub e_first: u16,
    pub vl_new: u16,
    pub sib_expected: u8,
    pub sib_dispatched: u8,
}

pub const INSTR_FAULT_STATE_EMPTY: InstrFaultState = InstrFaultState {
    valid: false,
    tid: 0,
    rob_idx: 0,
    ctx_arrived: 0,
    e_first: MB_E_FIRST_NONE,
    vl_new: MB_VL_NEW_NONE,
    sib_expected: 0,
    sib_dispatched: 0,
};

/// Pending clean-completion queue record (`state_completion_q`, MergeBuffer §2).
#[derive(Clone, Copy, Debug, Default, ClTrace)]
pub struct MbCompRecord {
    pub valid: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub uop_idx: u8,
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
    pub ns_ls_elem: u8,
    pub sew: u8,
    pub eew: u8,
    pub idx_eew: u8,
    pub vma: bool,
    pub vta: bool,
    pub vl: u16,
    pub vstart: u16,
    pub fof: bool,
    pub sext: bool,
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbExecContextReq {
    pub tid: usize,
    pub mb_index: u16,
    /// Low `MaxFlowNum` bits are this uop's chunk-local mask slice (`all-ones` if `vm = 1`).
    pub vma_mask: u16,
    pub old_vd: [u8; VLENB],
}

/// One cflow return beat (`cflow_return_beat` / `flow_data`, MergeBuffer §1.1).
/// `dst_byte_mask` is the 16-bit destination byte mask in `dest_vec_reg` (one bit per VLENB byte).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbCflowBeatItem {
    pub valid: bool,
    pub mb_index: u16,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub entry_id: u32,
    pub dst_byte_mask: u16,
    pub data: [u8; VLENB],
}

pub const MB_CFLOW_BEAT_EMPTY: MbCflowBeatItem = MbCflowBeatItem {
    valid: false,
    mb_index: 0,
    rob_idx: 0,
    uop_idx: 0,
    entry_id: 0,
    dst_byte_mask: 0,
    data: [0; VLENB],
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbCflowFaultItem {
    pub valid: bool,
    pub mb_index: u16,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub entry_id: u32,
    /// Minimum faulting global element index in this cflow.
    pub fault_elem: u16,
    pub fault_info: FaultInfo,
}

pub const MB_CFLOW_FAULT_EMPTY: MbCflowFaultItem = MbCflowFaultItem {
    valid: false,
    mb_index: 0,
    rob_idx: 0,
    uop_idx: 0,
    entry_id: 0,
    fault_elem: MB_VL_NEW_NONE,
    fault_info: FAULT_NONE,
};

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
    pub dest_vec_reg: usize,
    pub byte_enable: u16,
    pub data: [u8; VLENB],
}

pub const MB_VRF_WRITE_EMPTY: MbVrfPartialWrite = MbVrfPartialWrite {
    valid: false,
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
    pub emit_trunc_squash: bool,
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
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbDstInitItem {
    pub tid: usize,
    pub lq_pos: u64,
}

pub const MB_DST_INIT_EMPTY: MbDstInitItem = MbDstInitItem { tid: 0, lq_pos: 0 };

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbDstInitBatch {
    pub len: usize,
    pub items: [MbDstInitItem; LOAD_PORTS],
}

pub const MB_DST_INIT_BATCH_EMPTY: MbDstInitBatch = MbDstInitBatch {
    len: 0,
    items: [MB_DST_INIT_EMPTY; LOAD_PORTS],
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbDropNameItem {
    pub tid: usize,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub entry_id: u32,
}

pub const MB_DROP_NAME_EMPTY: MbDropNameItem = MbDropNameItem {
    tid: 0,
    rob_idx: 0,
    uop_idx: 0,
    entry_id: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MbDropNameBatch {
    pub len: usize,
    pub items: [MbDropNameItem; 16],
}

pub const MB_DROP_NAME_BATCH_EMPTY: MbDropNameBatch = MbDropNameBatch {
    len: 0,
    items: [MB_DROP_NAME_EMPTY; 16],
};

/// Pure helpers for MergeBuffer participation, policy fill, and element-valid derivation.
#[ratchet::cl_pure]
pub mod pure {
    use super::MbSlot;
    use crate::cl::lsq_v2::config::{VLEN, VLENB};

    /// Geometry element width for participation /
    /// `elem_valid` indexing (DEV2-S8, FC-1(a)): SEW
    /// in every arm — widening dest elements are SEW
    /// lanes, narrowing flows cover SEW spans
    /// (MergeBuffer section 2).
    pub fn slot_geom_width(slot: &MbSlot) -> u8 {
        slot.sew
    }

    /// Return `(geom_bytes, fcnt, chunk_base, local_e_base)`
    /// for `slot`, in geometry units (`slot_geom_width`).
    /// The data-element window per uop is `VLEN/idx_eew`
    /// for an indexed sub-uop (`idx_eew > eew`), else
    /// `VLEN/eew`; narrowing scales that window (count,
    /// chunk base, local lane base) by `eew/sew` into
    /// SEW units, other arms keep EEW units.
    pub fn slot_flow_geom(slot: &MbSlot) -> (usize, usize, usize, usize) {
        let geom = slot_geom_width(slot);
        let geom_bytes = (geom as usize) / 8;
        let elems_per_reg = VLEN / (slot.eew as usize);
        let is_idx_sub = slot.idx_eew > slot.eew;
        let max_geom = if slot.eew > slot.sew { slot.eew } else { slot.sew };
        let data_fcnt = if is_idx_sub {
            let idx_cnt = VLEN / (slot.idx_eew as usize);
            let base = VLEN / (max_geom as usize);
            if idx_cnt < base { idx_cnt } else { base }
        } else {
            VLEN / (max_geom as usize)
        };
        let ratio = if slot.eew > slot.sew {
            (slot.eew / slot.sew) as usize
        } else {
            1
        };
        let fcnt = data_fcnt.wrapping_mul(ratio);
        let chunk_base = (slot.chunk_idx as usize).wrapping_mul(fcnt);
        let local_e_base = if is_idx_sub {
            ((slot.chunk_idx as usize).wrapping_mul(data_fcnt) % elems_per_reg)
                .wrapping_mul(ratio)
        } else {
            0
        };
        (geom_bytes, fcnt, chunk_base, local_e_base)
    }

    /// Mask bit gating geometry element `i` of `slot`:
    /// narrowing flows cover `eew/sew` SEW elements and
    /// read the architectural EEW mask bit; other arms
    /// read mask bit `i` directly.
    pub fn geom_mask_bit(slot: &MbSlot, i: usize) -> bool {
        let bit = if slot.eew > slot.sew {
            i / ((slot.eew / slot.sew) as usize)
        } else {
            i
        };
        (slot.mask_bits.wrapping_shr(bit as u32) & 1) != 0
    }

    /// DEV2-S8 widening extension: extend each EEW-wide
    /// lane at a SEW lane base to the full SEW lane
    /// (MergeBuffer section 3.1 #2, FC-1(a)); `sext`
    /// selects sign fill, else zero fill. A lane whose
    /// upper bytes already carry beat data is untouched.
    pub fn extend_widening_lanes(
        data: [u8; VLENB],
        dst_byte_mask: u16,
        eew: u8,
        sew: u8,
        sext: bool,
    ) -> ([u8; VLENB], u16) {
        let mut out = data;
        let mut mask = dst_byte_mask;
        if eew >= sew {
            return (out, mask);
        }
        let eew_bytes = (eew as usize) / 8;
        let sew_bytes = (sew as usize) / 8;
        let mut lane = 0usize;
        while lane < VLENB {
            let low_mask = ((1u16.wrapping_shl(eew_bytes as u32)).wrapping_sub(1))
                .wrapping_shl(lane as u32);
            let lane_mask = ((1u16.wrapping_shl(sew_bytes as u32)).wrapping_sub(1))
                .wrapping_shl(lane as u32);
            if (dst_byte_mask & lane_mask) == low_mask {
                let sign = (data[lane + eew_bytes - 1] & 0x80) != 0;
                let fill = if sext && sign { 0xFF } else { 0x00 };
                let mut b = lane + eew_bytes;
                while b < lane + sew_bytes {
                    out[b] = fill;
                    mask |= 1u16.wrapping_shl(b as u32);
                    b += 1;
                }
            }
            lane += sew_bytes;
        }
        (out, mask)
    }

    /// Compute the local participation bitmask (`16` bits) for `slot` under
    /// LoadUnit §3.1a #1 / MergeBuffer §2.
    pub fn participation_mask(slot: &MbSlot) -> u16 {
        let (_, fcnt, chunk_base, local_e_base) = slot_flow_geom(slot);
        let lim = if slot.vl < slot.vl_eff {
            slot.vl as usize
        } else {
            slot.vl_eff as usize
        };
        let vstart = slot.vstart as usize;
        let mut pmask = 0u16;
        let mut i = 0usize;
        while i < fcnt {
            let e = chunk_base.wrapping_add(i);
            let local_e = local_e_base.wrapping_add(i);
            if e >= vstart && e < lim && geom_mask_bit(slot, i) {
                pmask |= 1u16.wrapping_shl(local_e as u32);
            }
            i += 1;
        }
        pmask
    }

    /// Derive local `elem_valid` bitmap from `byte_arrived` (16 bits) given data `eew`.
    pub fn elem_valid_from_bytes(byte_arrived: u16, eew: u8) -> u16 {
        let eew_bytes = (eew as usize) / 8;
        let elems = VLENB / eew_bytes;
        let elem_byte_mask = if eew_bytes == 16 {
            0xFFFFu16
        } else {
            1u16.wrapping_shl(eew_bytes as u32).wrapping_sub(1)
        };
        let mut ev = 0u16;
        let mut i = 0usize;
        while i < elems {
            let shift = i * eew_bytes;
            if (byte_arrived.wrapping_shr(shift as u32) & elem_byte_mask) == elem_byte_mask {
                ev |= 1u16.wrapping_shl(i as u32);
            }
            i += 1;
        }
        ev
    }

    /// Build whole-register policy initialization data for `slot` (MergeBuffer §3.1 #2).
    pub fn build_policy_fill(slot: &MbSlot, instr_vl_new: u16) -> [u8; VLENB] {
        let _ = instr_vl_new;
        // RVV 1.0 permits agnostic (vta/vma) elements to remain undisturbed (old_vd);
        // matching upstream RISC-V Sail and Nova's Sail-generated vector ALU.
        slot.old_vd
    }

    /// Find minimum participating global element in this chunk, or `MB_E_FIRST_NONE`.
    pub fn chunk_first_active_elem(slot: &MbSlot, vma_mask: u16) -> u16 {
        let (_, fcnt, chunk_base, _) = slot_flow_geom(slot);
        let lim = slot.vl as usize;
        let vstart = slot.vstart as usize;
        let mut i = 0usize;
        while i < fcnt {
            let e = chunk_base.wrapping_add(i);
            let bit = if slot.eew > slot.sew {
                i / ((slot.eew / slot.sew) as usize)
            } else {
                i
            };
            if e >= vstart && e < lim && (vma_mask.wrapping_shr(bit as u32) & 1) != 0 {
                return e as u16;
            }
            i += 1;
        }
        super::MB_E_FIRST_NONE
    }
}

/// MergeBufferCL: shared vector cflow-return stage.
/// `MB_SZ` = 8 (minimal) or 16 (parity); `VLQ_SZ` = 24 (minimal) or 120 (parity).
#[cl_component]
pub struct MergeBufferCL<
    const MB_SZ: usize = 8,
    const VLQ_SZ: usize = 24,
    const NT: usize = 1,
> {
    #[state(default = [MB_SLOT_EMPTY; MB_SZ])]
    pub slots: [MbSlot; MB_SZ],
    #[state(default = [INSTR_FAULT_STATE_EMPTY; VLQ_SZ])]
    pub instr_fault_state: [InstrFaultState; VLQ_SZ],
    #[state(default = [MB_COMP_RECORD_EMPTY; VLQ_SZ])]
    pub completion_q: [MbCompRecord; VLQ_SZ],
    #[state(default = 0)]
    pub rr_last_served: usize,

    // Staged outbound notifications emitted in #[once].
    #[state(default = MB_VRF_WRITE_BATCH_EMPTY)]
    staged_vrf_writes: MbVrfWriteBatch,
    #[next]
    staged_vrf_writes_next: Next<MbVrfWriteBatch>,

    #[state(default = MB_CREATE_VEC_LOAD_EMPTY)]
    staged_create: MbCreateVecLoadOut,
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
        assert!(MB_SZ >= UOP_NUM_MAX, "MergeBufferSize must be >= uopNum_max (8)");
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
        while i < VLQ_SZ {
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
                (req.fs_idx as usize) < VLQ_SZ,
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

    // ---- Combinational read (MergeBuffer §1.2) ----

    /// Combinational fault-record free count, mirroring
    /// `mb_free_count`: committed state only; the Parent
    /// admission conjunction subtracts this cycle's pending
    /// sibling-0 claims (Parent §3.1 #2/#3).
    #[callee]
    pub fn fs_free_count(&self) -> usize {
        let mut cnt = 0;
        let mut i = 0;
        while i < VLQ_SZ {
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
            if idx < VLQ_SZ && self.instr_fault_state[idx].valid {
                assert!(
                    self.instr_fault_state[idx].tid == ff.tid,
                    "MergeBuffer::fault_state_free tid mismatch"
                );
                self.instr_fault_state[idx] = INSTR_FAULT_STATE_EMPTY;
            }
        }

        // 2. Squash mark (§3.3): mark matching slots logically dead, drop completion_q records,
        //    emit drop naming for dropped queue records and faulted complete_pending slots.
        if let Some(sq) = self.pending_squash.try_consume() {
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
                    }
                }
                s_i += 1;
            }

            let mut q_i = 0;
            while q_i < VLQ_SZ {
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
                    }
                }
                q_i += 1;
            }

            // Fault records are excluded: squash here never
            // frees `instr_fault_state` (MergeBuffer §3.3); the
            // Parent W46 auto-fire is the only free.
        }
        if drop_batch.len > 0 {
            self.staged_drop_name = drop_batch;
        }

        // 3. Apply vec_exec_context (W2a, §1.1, §3.2 #1 vacuous check).
        if let Some(ctx) = self.pending_ctx.try_consume() {
            let idx = ctx.mb_index as usize;
            if idx < MB_SZ && self.slots[idx].valid && self.slots[idx].tid == ctx.tid {
                self.slots[idx].mask_bits = ctx.vma_mask;
                self.slots[idx].old_vd = ctx.old_vd;
                self.slots[idx].has_exec_context = true;

                // Update instr_fault_state ctx_arrived & e_first candidate (§2).
                let fs_i = self.slots[idx].fs_idx as usize;
                if fs_i < VLQ_SZ && self.instr_fault_state[fs_i].valid {
                    let cbit = 1u8.wrapping_shl((self.slots[idx].chunk_idx & 7) as u32);
                    self.instr_fault_state[fs_i].ctx_arrived |= cbit;
                    let cand = pure::chunk_first_active_elem(&self.slots[idx], ctx.vma_mask);
                    if cand < self.instr_fault_state[fs_i].e_first {
                        self.instr_fault_state[fs_i].e_first = cand;
                    }
                }

                // Check for vacuous / below-vstart-resume completion (§3.2 #1, §3.5).
                let pmask = pure::participation_mask(&self.slots[idx]);
                if pmask == 0 {
                    self.slots[idx].vacuous_pending = true;
                    let (_, fcnt, chunk_base, _) = pure::slot_flow_geom(&self.slots[idx]);
                    let chunk_end = chunk_base.wrapping_add(fcnt);
                    if chunk_end <= (self.slots[idx].vstart as usize) && self.slots[idx].vstart > 0 {
                        self.slots[idx].is_below_vstart_resume = true;
                    }
                }
            }
        }

        // 4. Process cflow_return_fault (§3.4 #1) before beats so minimum fault_elem wins.
        for flt in self.pending_faults.drain() {
            if !flt.valid {
                continue;
            }
            let idx = flt.mb_index as usize;
            if idx >= MB_SZ || !self.slots[idx].valid || self.slots[idx].entry_id != flt.entry_id {
                continue; // Stale-arrival filter (§3.1 #1)
            }
            assert!(
                self.slots[idx].has_exec_context,
                "MergeBuffer: fault arrived before vec_exec_context"
            );
            // DEV2-S8: fault_elem arrives in architectural
            // EEW units; latch it in internal SEW units
            // (narrowing arm), converted once here.
            let fault_elem_sew = crate::cl::lsq_v2::vector_lsq::pure::eew_count_to_sew(
                flt.fault_elem,
                self.slots[idx].eew,
                self.slots[idx].sew,
            );
            if !self.slots[idx].has_fault || fault_elem_sew < self.slots[idx].fault_elem {
                self.slots[idx].has_fault = true;
                self.slots[idx].fault_elem = fault_elem_sew;
                self.slots[idx].fault_info = flt.fault_info;
                let fs_i = self.slots[idx].fs_idx as usize;
                if fs_i < VLQ_SZ && self.instr_fault_state[fs_i].valid {
                    if fault_elem_sew < self.instr_fault_state[fs_i].vl_new {
                        self.instr_fault_state[fs_i].vl_new = fault_elem_sew;
                    }
                }
                // Fault-time policy re-initialization (§3.4 #1).
                let instr_vn = if fs_i < VLQ_SZ && self.instr_fault_state[fs_i].valid {
                    self.instr_fault_state[fs_i].vl_new
                } else {
                    MB_VL_NEW_NONE
                };
                let fill = pure::build_policy_fill(&self.slots[idx], instr_vn);
                if vrf_batch.len < LOAD_PORTS {
                    vrf_batch.writes[vrf_batch.len] = MbVrfPartialWrite {
                        valid: true,
                        dest_vec_reg: self.slots[idx].dest_vec_reg,
                        byte_enable: 0xFFFF,
                        data: fill,
                    };
                    vrf_batch.len += 1;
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

        // 5. Process cflow_return_beat (§3.1 #2-#3).
        for bt in self.pending_beats.drain() {
            if !bt.valid {
                continue;
            }
            let idx = bt.mb_index as usize;
            if idx >= MB_SZ || !self.slots[idx].valid || self.slots[idx].entry_id != bt.entry_id {
                continue; // Stale-arrival filter (§3.1 #1)
            }
            assert!(
                self.slots[idx].has_exec_context,
                "MergeBuffer: beat arrived before vec_exec_context"
            );

            let fs_i = self.slots[idx].fs_idx as usize;
            let instr_vn = if fs_i < VLQ_SZ && self.instr_fault_state[fs_i].valid {
                self.instr_fault_state[fs_i].vl_new
            } else {
                MB_VL_NEW_NONE
            };

            let first_arrival = !self.slots[idx].dst_initialised;
            let mut out_data = if first_arrival {
                pure::build_policy_fill(&self.slots[idx], instr_vn)
            } else {
                [0u8; VLENB]
            };
            let mut out_be = if first_arrival { 0xFFFFu16 } else { 0u16 };

            let (geom_bytes, _, chunk_base, local_e_base) =
                pure::slot_flow_geom(&self.slots[idx]);
            // DEV2-S8: widening extension in write path.
            let (beat_data, beat_mask) = pure::extend_widening_lanes(
                bt.data,
                bt.dst_byte_mask,
                self.slots[idx].eew,
                self.slots[idx].sew,
                self.slots[idx].sext,
            );

            let mut b = 0usize;
            while b < VLENB {
                if (beat_mask.wrapping_shr(b as u32) & 1) != 0 {
                    let local_e = b / geom_bytes;
                    let e = chunk_base.wrapping_add(local_e.saturating_sub(local_e_base));
                    let fault_drop =
                        self.slots[idx].has_fault && (e as u16) >= self.slots[idx].fault_elem;
                    if !fault_drop {
                        let trunc_tail = instr_vn != MB_VL_NEW_NONE && (e as u16) >= instr_vn;
                        if trunc_tail {
                            out_data[b] = self.slots[idx].old_vd[b];
                        } else {
                            out_data[b] = beat_data[b];
                        }
                        out_be |= 1u16.wrapping_shl(b as u32);
                        self.slots[idx].byte_arrived |= 1u16.wrapping_shl(b as u32);
                    }
                }
                b += 1;
            }

            self.slots[idx].elem_valid =
                pure::elem_valid_from_bytes(
                    self.slots[idx].byte_arrived,
                    pure::slot_geom_width(&self.slots[idx]),
                );

            if first_arrival {
                self.slots[idx].dst_initialised = true;
                if dst_init_batch.len < LOAD_PORTS {
                    dst_init_batch.items[dst_init_batch.len] = MbDstInitItem {
                        tid: self.slots[idx].tid,
                        lq_pos: self.slots[idx].lq_pos,
                    };
                    dst_init_batch.len += 1;
                }
            }
            if out_be != 0 && vrf_batch.len < LOAD_PORTS {
                vrf_batch.writes[vrf_batch.len] = MbVrfPartialWrite {
                    valid: true,
                    dest_vec_reg: self.slots[idx].dest_vec_reg,
                    byte_enable: out_be,
                    data: out_data,
                };
                vrf_batch.len += 1;
            }
        }

        // 6. Serve pending vacuous / below-vstart fills in slack VRF write slots (§3.2 #1).
        let mut s_i = 0;
        while s_i < MB_SZ && vrf_batch.len < LOAD_PORTS {
            if self.slots[s_i].valid && self.slots[s_i].vacuous_pending && !self.slots[s_i].has_fault
            {
                let fs_i = self.slots[s_i].fs_idx as usize;
                let instr_vn = if fs_i < VLQ_SZ && self.instr_fault_state[fs_i].valid {
                    self.instr_fault_state[fs_i].vl_new
                } else {
                    MB_VL_NEW_NONE
                };
                let fill = pure::build_policy_fill(&self.slots[s_i], instr_vn);
                vrf_batch.writes[vrf_batch.len] = MbVrfPartialWrite {
                    valid: true,
                    dest_vec_reg: self.slots[s_i].dest_vec_reg,
                    byte_enable: 0xFFFF,
                    data: fill,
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

        // 7. Clean completion detection -> release slot and enqueue into state_completion_q (§3.2 #3).
        let mut s_c = 0;
        while s_c < MB_SZ {
            let sl = self.slots[s_c];
            if sl.valid && sl.has_exec_context && !sl.has_fault && sl.dst_initialised {
                let pmask = pure::participation_mask(&sl);
                if (sl.elem_valid & pmask) == pmask {
                    // Check wholly-truncated sibling alias rule (§3.2 #3).
                    let fs_i = sl.fs_idx as usize;
                    let instr_vn = if fs_i < VLQ_SZ && self.instr_fault_state[fs_i].valid {
                        self.instr_fault_state[fs_i].vl_new
                    } else {
                        MB_VL_NEW_NONE
                    };
                    let (_, _, chunk_base, _) = pure::slot_flow_geom(&sl);
                    let dest_alias_old = !sl.is_below_vstart_resume
                        && instr_vn != MB_VL_NEW_NONE
                        && chunk_base >= (instr_vn as usize)
                        && !sl.vta;

                    // Enqueue clean completion record & release slot immediately (§3.2 #3).
                    let mut q_slot = VLQ_SZ;
                    let mut q = 0;
                    while q < VLQ_SZ {
                        if !self.completion_q[q].valid {
                            q_slot = q;
                            break;
                        }
                        q += 1;
                    }
                    assert!(q_slot < VLQ_SZ, "MergeBuffer: state_completion_q overflow");
                    self.completion_q[q_slot] = MbCompRecord {
                        valid: true,
                        tid: sl.tid,
                        rob_idx: sl.rob_idx,
                        uop_idx: sl.uop_idx,
                        entry_id: sl.entry_id,
                        lq_pos: sl.lq_pos,
                        dest_vec_reg: sl.dest_vec_reg,
                        seqnum: sl.seqnum,
                        squashed: sl.is_below_vstart_resume,
                        dest_alias_old,
                    };
                    self.slots[s_c] = MB_SLOT_EMPTY;
                }
            }
            s_c += 1;
        }

        // 8. Completion arbitration (<= VLoadPorts = 1 fire/cycle, faulted-first, §3.2 #6, §3.4).
        let _ = VLOAD_PORTS;
        // 8a. Faulted-first from live slots with complete_pending && !done.
        let mut fired_out = MB_CREATE_VEC_LOAD_EMPTY;
        let mut f_best_valid = [false; NT];
        let mut f_best_idx = [0usize; NT];
        let mut s_f = 0;
        while s_f < MB_SZ {
            let sl = self.slots[s_f];
            if sl.valid && sl.has_fault && sl.complete_pending && !sl.done && sl.has_exec_context {
                let fs_i = sl.fs_idx as usize;
                // Finality gate: all chunks < chunk_idx must have ctx_arrived (§3.4 #2).
                let need_ctx_mask = 1u8.wrapping_shl((sl.chunk_idx & 7) as u32).wrapping_sub(1);
                let fs = if fs_i < VLQ_SZ && self.instr_fault_state[fs_i].valid {
                    self.instr_fault_state[fs_i]
                } else {
                    INSTR_FAULT_STATE_EMPTY
                };
                let ctx_final = (fs.ctx_arrived & need_ctx_mask) == need_ctx_mask;
                let is_fof_partial = sl.fof && sl.fault_elem > fs.e_first;
                let partial_ready = if is_fof_partial {
                    let mut tmp = sl;
                    tmp.vl_eff = sl.fault_elem;
                    let pmask = pure::participation_mask(&tmp);
                    let sib_done = fs.sib_dispatched >= fs.sib_expected;
                    (sl.elem_valid & pmask) == pmask && sib_done
                } else {
                    true
                };
                if ctx_final && partial_ready {
                    let t = sl.tid;
                    if !f_best_valid[t]
                        || types::pure::is_before(
                            sl.rob_idx,
                            self.slots[f_best_idx[t]].rob_idx,
                            self.rob_id_w,
                        )
                        || (sl.rob_idx == self.slots[f_best_idx[t]].rob_idx
                            && types::pure::is_before(
                                sl.entry_id,
                                self.slots[f_best_idx[t]].entry_id,
                                self.lq_id_w,
                            ))
                    {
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

        if picked_fault_tid < NT {
            let win = f_best_idx[picked_fault_tid];
            let sl = self.slots[win];
            let fs_i = sl.fs_idx as usize;
            let fs = if fs_i < VLQ_SZ && self.instr_fault_state[fs_i].valid {
                self.instr_fault_state[fs_i]
            } else {
                INSTR_FAULT_STATE_EMPTY
            };
            let is_fof_partial = sl.fof && sl.fault_elem > fs.e_first;
            let carry_vl_new = is_fof_partial && sl.fault_elem == fs.vl_new;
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
                fault_info: if is_fof_partial {
                    FAULT_NONE
                } else {
                    sl.fault_info
                },
                vl_new_valid: carry_vl_new,
                // DEV2-S8: internal SEW count back to
                // architectural EEW units, once at fire.
                vl_new: if carry_vl_new {
                    crate::cl::lsq_v2::vector_lsq::pure::sew_count_to_eew(
                        sl.fault_elem, sl.eew, sl.sew,
                    )
                } else {
                    0
                },
                dest_alias_old: false,
                emit_trunc_squash: carry_vl_new && !sl.vta,
            };
            self.rr_last_served = picked_fault_tid;
            // Free faulted slot at fault fire (§3.4 #5).
            self.slots[win] = MB_SLOT_EMPTY;
        } else {
            // 8b. Clean completion queue arbitration (§3.2 #6).
            let mut c_best_valid = [false; NT];
            let mut c_best_idx = [0usize; NT];
            let mut q = 0;
            while q < VLQ_SZ {
                let rec = self.completion_q[q];
                if rec.valid {
                    let t = rec.tid;
                    if !c_best_valid[t]
                        || types::pure::is_before(
                            rec.rob_idx,
                            self.completion_q[c_best_idx[t]].rob_idx,
                            self.rob_id_w,
                        )
                        || (rec.rob_idx == self.completion_q[c_best_idx[t]].rob_idx
                            && types::pure::is_before(
                                rec.entry_id,
                                self.completion_q[c_best_idx[t]].entry_id,
                                self.lq_id_w,
                            ))
                    {
                        c_best_valid[t] = true;
                        c_best_idx[t] = q;
                    }
                }
                q += 1;
            }
            let mut picked_clean_tid = NT;
            let mut stp = 1;
            while stp <= NT {
                let t = (self.rr_last_served + stp) % NT;
                if c_best_valid[t] {
                    picked_clean_tid = t;
                    break;
                }
                stp += 1;
            }
            if picked_clean_tid < NT {
                let win = c_best_idx[picked_clean_tid];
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
                };
                self.rr_last_served = picked_clean_tid;
                self.completion_q[win] = MB_COMP_RECORD_EMPTY;
            }
        }
        if fired_out.valid {
            self.staged_create = fired_out;
        }

        // 9. Apply pending_alloc (slot + instr_fault_state birth, §1.1, §2).
        for pa in self.pending_alloc.drain() {
            let slot_idx = pa.slot_idx;
            let al = pa.req;
            let fs_i = al.fs_idx as usize;
            if al.uop_idx == 0 {
                self.instr_fault_state[fs_i] = InstrFaultState {
                    valid: true,
                    tid: al.tid,
                    rob_idx: al.rob_idx,
                    ctx_arrived: 0,
                    e_first: MB_E_FIRST_NONE,
                    vl_new: MB_VL_NEW_NONE,
                    sib_expected: al.sib_total,
                    sib_dispatched: 1,
                };
            } else if fs_i < VLQ_SZ && self.instr_fault_state[fs_i].valid {
                self.instr_fault_state[fs_i].sib_dispatched =
                    self.instr_fault_state[fs_i].sib_dispatched.wrapping_add(1);
            }
            self.slots[slot_idx] = MbSlot {
                valid: true,
                marked_dead: false,
                tid: al.tid,
                rob_idx: al.rob_idx,
                uop_idx: al.uop_idx,
                field_idx: al.field_idx,
                chunk_idx: al.chunk_idx,
                seqnum: al.seqnum,
                dest_vec_reg: al.dest_vec_reg,
                ns_ls_elem: al.ns_ls_elem,
                sew: al.sew,
                eew: al.eew,
                idx_eew: al.idx_eew,
                vma: al.vma,
                vta: al.vta,
                fof: al.fof,
                sext: al.sext,
                // DEV2-S8 single conversion site: vl and
                // vstart latch in SEW units on the
                // narrowing arm (MergeBuffer section 2);
                // every later comparison reads converted
                // values, vl_eff born converted.
                vl: crate::cl::lsq_v2::vector_lsq::pure::eew_count_to_sew(
                    al.vl, al.eew, al.sew,
                ),
                vstart: crate::cl::lsq_v2::vector_lsq::pure::eew_count_to_sew(
                    al.vstart, al.eew, al.sew,
                ),
                vl_eff: crate::cl::lsq_v2::vector_lsq::pure::eew_count_to_sew(
                    al.vl, al.eew, al.sew,
                ),
                entry_id: al.entry_id,
                lq_pos: al.lq_pos,
                fs_idx: al.fs_idx,
                old_vd: [0; VLENB],
                mask_bits: 0,
                has_exec_context: false,
                complete_pending: false,
                done: false,
                elem_valid: 0,
                byte_arrived: 0,
                dst_initialised: false,
                has_fault: false,
                fault_elem: MB_VL_NEW_NONE,
                fault_info: FAULT_NONE,
                vacuous_pending: false,
                is_below_vstart_resume: false,
            };
        }
    }
}
