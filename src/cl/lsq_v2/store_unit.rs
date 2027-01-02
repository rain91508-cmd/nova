//! LSQv2_StoreUnit — STA/STD pipelines + Vector-STA coalescing + folded VStd
//! + per-thread LL/SC reservations + AMO RMW package
//! (`docs/spec/block/LSQv2_StoreUnit_SubBlock_Spec.md`).

use crate::cl::lsq_v2::config::{
    DTLB_PORTS, LRSC_RSV_SET_EXP_DEFAULT, MAX_FLOW_NUM, PARITY_VSTD_ENTRIES, STORE_ADDR_PORTS,
    VLENB, VSTORE_ADDR_PORTS,
};
use crate::cl::lsq_v2::types::{DtlbTranslateReq, DtlbTranslateResult, DTLB_TRANSLATE_REQ_EMPTY, DTLB_TRANSLATE_RESULT_EMPTY};
use crate::cl::lsq_v2::load_unit::{OrdPaPair, ORD_PA_PAIR_EMPTY, 
    self, CoalescePlan, COALESCE_PLAN_EMPTY,
};
use crate::cl::lsq_v2::psq::{SC_STATE_FAILED, SC_STATE_SUCCEEDED};
use crate::cl::lsq_v2::types::{
    self, BankByteEntry, UopId, BANK_BYTE_EMPTY, CMD_ATOM_W, CMD_CBO_M, CMD_ST,
};
use crate::cl::types::{FaultInfo, CBO_NONE, CBO_ZERO, FAULT_NONE, MEM_TYPE_CACHEABLE};
use ratchet::{cl_component, cl_impl, ClTrace, Pending, PendingBatch};

pub const STA_LANES: usize = STORE_ADDR_PORTS + VSTORE_ADDR_PORTS; // 3
pub const VSTD_CAP: usize = PARITY_VSTD_ENTRIES; // 8

// RISC-V AMO opcodes (matching Nova ISA / StoreUnit §3.3 #3).
pub const AMO_OP_SWAP: u8 = 0;
pub const AMO_OP_ADD: u8 = 1;
pub const AMO_OP_XOR: u8 = 2;
pub const AMO_OP_AND: u8 = 3;
pub const AMO_OP_OR: u8 = 4;
pub const AMO_OP_MIN: u8 = 5;
pub const AMO_OP_MAX: u8 = 6;
pub const AMO_OP_MINU: u8 = 7;
pub const AMO_OP_MAXU: u8 = 8;

/// Scalar `execute_store_addr` v2 payload (Block §3.1, StoreUnit §1.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ScalarExecStoreAddrReq {
    pub valid: bool,
    pub tid: usize,
    pub vsq_id: u32,
    pub vsq_pos: u64,
    pub vaddr: u64,
    pub size: u8,
    pub rob_idx: u32,
    pub pc: u64,
    pub is_sc: bool,
    pub is_atomic: bool,
    pub is_release: bool,
    /// Grill 3 carriage: aq bit and dispatch-latched
    /// load-allocation frontier lq_snap (VSQ section
    /// 3.6 rule 7) ride execute_store_addr.
    pub is_acquire: bool,
    pub lq_snap: u32,
    pub is_cbo: bool,
    pub cbo_class: u8,
    pub barrier: bool,
    pub force_virt: bool,
    pub priv_mode: u8,
    pub cluster_id: usize,
    pub iq_local_id: usize,
}

pub const SCALAR_EXEC_STORE_ADDR_EMPTY: ScalarExecStoreAddrReq = ScalarExecStoreAddrReq {
    valid: false,
    tid: 0,
    vsq_id: 0,
    vsq_pos: 0,
    vaddr: 0,
    size: 0,
    rob_idx: 0,
    pc: 0,
    is_sc: false,
    is_atomic: false,
    is_release: false,
    is_acquire: false,
    lq_snap: 0,
    is_cbo: false,
    cbo_class: CBO_NONE,
    barrier: false,
    force_virt: false,
    priv_mode: 3,
    cluster_id: 0,
    iq_local_id: 0,
};

/// Vector `execute_vec_store` payload (Block §3.5(a), StoreUnit §1.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VecExecStoreReq {
    pub valid: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub uop_idx: u8,
    pub vsq_id: u32,
    pub vsq_pos: u64,
    pub base_vaddr: u64,
    pub stride: i64,
    pub idx_operand: u128,
    pub vma_mask: u16,
    pub vec_mode: u8,
    pub sew: u8,
    pub eew: u8,
    pub nf: u8,
    pub vl: u16,
    pub vstart: u16,
    pub ns_ls_elem: u8,
    pub field_idx: u8,
    pub chunk_idx: u8,
    pub ordered: bool,
    pub idx_eew: u8,
    pub force_virt: bool,
    pub priv_mode: u8,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    /// LSQ-15 indexed operand beat index (3-bit) & last-beat marker (chunk-major uopIdx = chunk*(nf+1)+field).
    pub idx_beat_idx: u8,
    pub idx_beat_last: bool,
}

pub const VEC_EXEC_STORE_EMPTY: VecExecStoreReq = VecExecStoreReq {
    valid: false,
    tid: 0,
    rob_idx: 0,
    uop_idx: 0,
    vsq_id: 0,
    vsq_pos: 0,
    base_vaddr: 0,
    stride: 0,
    idx_operand: 0,
    vma_mask: 0,
    vec_mode: 0,
    sew: 8,
    eew: 8,
    nf: 0,
    vl: 0,
    vstart: 0,
    ns_ls_elem: 0,
    field_idx: 0,
    chunk_idx: 0,
    ordered: false,
    idx_eew: 8,
    force_virt: false,
    priv_mode: 3,
    cluster_id: 0,
    iq_local_id: 0,
    idx_beat_idx: 0,
    idx_beat_last: true,
};

/// Scalar or vector `execute_store_data` payload (StoreUnit §1.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ExecStoreDataReq {
    pub valid: bool,
    pub is_vec: bool,
    pub tid: usize,
    pub vsq_id: u32,
    pub vsq_pos: u64,
    pub uop_idx: u8,
    pub scalar_data: u64,
    pub vec_value: [u8; VLENB],
    pub is_cross_line: bool,
    /// cbo.zero STD marker (section 3.3 #1): the
    /// write_data call carries cbo_zero and the
    /// entry data is zeros, never the operand.
    pub cbo_zero: bool,
}

pub const EXEC_STORE_DATA_EMPTY: ExecStoreDataReq = ExecStoreDataReq {
    valid: false,
    is_vec: false,
    tid: 0,
    vsq_id: 0,
    vsq_pos: 0,
    uop_idx: 0,
    scalar_data: 0,
    vec_value: [0; VLENB],
    is_cross_line: false,
    cbo_zero: false,
};

/// Guarded `set_reservation` request from LoadUnit s3 (StoreUnit §1.1, §3.4 #1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SetReservationReq {
    pub tid: usize,
    pub paddr: u64,
    pub size: u8,
    pub rob_idx: u32,
}

/// `amo_old_value` from LoadUnit s3 (Block §3.6, StoreUnit §1.1, §3.3 #3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct AmoOldValueReq {
    pub tid: usize,
    pub sq_phys_idx: u32,
    pub vsq_pos: u64,
    pub ps_idx: usize,
    pub alloc_gen: u8,
    pub line_off: usize,
    pub old_data: u64,
    pub rs2_data: u64,
    pub amo_op: u8,
    pub size: u8,
}

/// Computed AMO RMW output read by Parent to issue PSQ resolution `write_data` + VSQ `set_executed`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct AmoResOut {
    pub valid: bool,
    pub tid: usize,
    pub vsq_id: u32,
    pub vsq_pos: u64,
    pub ps_idx: usize,
    pub alloc_gen: u8,
    pub line_off: usize,
    pub size: u8,
    pub value: u64,
}

pub const AMO_RES_OUT_EMPTY: AmoResOut = AmoResOut {
    valid: false,
    tid: 0,
    vsq_id: 0,
    vsq_pos: 0,
    ps_idx: 0,
    alloc_gen: 0,
    line_off: 0,
    size: 0,
    value: 0,
};

/// Zero-participation vector store completion event (StoreUnit §3.1a, VectorLSQ §3.3 #3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ZeroPartEvent {
    pub valid: bool,
    pub tid: usize,
    pub uop_id: UopId,
    pub vsq_pos: u64,
    pub ns_ls_elem: u8,
}

pub const ZERO_PART_EVENT_EMPTY: ZeroPartEvent = ZeroPartEvent {
    valid: false,
    tid: 0,
    uop_id: UopId { entry_id: 0, uop_idx: 0 },
    vsq_pos: 0,
    ns_ls_elem: 0,
};

/// Per-thread LL/SC reservation state (StoreUnit §2, §3.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ReservationState {
    pub valid: bool,
    pub addr: u64,
    pub rob_idx: u32,
}

pub const RESERVATION_EMPTY: ReservationState = ReservationState {
    valid: false,
    addr: 0,
    rob_idx: 0,
};

/// Smallest-element fault latch (section 3.2 #4), keyed by
/// (tid, vsq_pos) incarnation; cleared on the first STA
/// s0 arrival of a run, folded at each faulting cflow s1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct FaultLatchRec {
    pub valid: bool,
    pub tid: usize,
    pub vsq_pos: u64,
    pub elem: u16,
    pub fault: FaultInfo,
}

pub const FAULT_LATCH_EMPTY: FaultLatchRec = FaultLatchRec {
    valid: false,
    tid: 0,
    vsq_pos: 0,
    elem: 0,
    fault: FAULT_NONE,
};

/// Pooled VStd delivery record (StoreUnit §2, §3.5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VstdRecord {
    pub valid: bool,
    pub tid: usize,
    pub uop_id: UopId,
    pub vsq_pos: u64,
    pub vs_value: [u8; VLENB],
    /// Set-only per occupancy (StoreUnit section 3.5 #3):
    /// bit per cflow delivered to the PSQ, whole-uop park /
    /// vec-uop delivery sets every bit.
    pub delivered_mask: u16,
    /// Cflow bits that must deliver before the record frees;
    /// latched at last-cflow STA departure.
    pub expected_mask: u16,
    pub sta_done: bool,
    /// Park-reused cflow element set latched at the reuse
    /// call (section 3.1a): the reused entry buffer holds
    /// parked bytes and takes no element-set write, so the
    /// set lives here for the routing loop.
    pub reuse_bank_to_elem: u64,
    pub reuse_valid: bool,
    /// Delivery complete: record retired, masks retained
    /// as the once-per-cflow tombstone so a re-STD of the
    /// same occupancy cannot overwrite delivered cflows
    /// (section 3.5 #3); slot reusable by a new occupancy.
    pub retired: bool,
}

/// Parent delivery notification for the vstd record: sets
/// `mask` bits in `delivered_mask` for the named occupancy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VstdDeliveredReq {
    pub tid: usize,
    pub vsq_id: u32,
    pub uop_idx: u8,
    pub vsq_pos: u64,
    pub mask: u16,
    /// Whole-uop delivery on a complete chain: STA already
    /// landed, so the free gate may close on this mark.
    pub sta_done: bool,
    /// Park-reuse element set carried on the reuse mark
    /// (section 3.1a); latched into the record when set.
    pub reuse_bank_to_elem: u64,
    pub reuse_valid: bool,
}

pub const VSTD_RECORD_EMPTY: VstdRecord = VstdRecord {
    valid: false,
    tid: 0,
    uop_id: UopId {
        entry_id: 0,
        uop_idx: 0,
    },
    vsq_pos: 0,
    vs_value: [0; VLENB],
    delivered_mask: 0,
    expected_mask: 0,
    sta_done: false,
    reuse_bank_to_elem: 0,
    reuse_valid: false,
    retired: false,
};

/// STA pipeline latch for one lane (s0 -> s1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct StaPassLatch {
    pub valid: bool,
    pub tid: usize,
    pub vsq_id: u32,
    pub vsq_pos: u64,
    pub uop_idx: u8,
    pub rob_idx: u32,
    pub is_vec: bool,
    pub ordered: bool,
    pub ns_ls_elem: u8,
    pub ps_ls_elem: u8,
    pub is_release_call: bool,
    pub is_last_cflow: bool,
    /// Vector cflow index within the uop (delivered_mask bit).
    pub cflow_idx: u8,
    pub vaddr: u64,
    pub line_paddr: u64,
    pub memory_type: u8,
    pub nack: bool,
    pub tlb_sent: bool,
    pub tlb_hint: u32,
    pub bank_map: [BankByteEntry; VLENB],
    pub bank_to_reg: [u8; VLENB],
    pub elem_set: [u8; MAX_FLOW_NUM],
    /// 64-bit bank-indexed local element ordinals (LSQ-100/106/115).
    pub bank_to_elem: u64,
    pub size: u8,
    pub cbo_class: u8,
    pub is_sc: bool,
    pub is_atomic: bool,
    pub force_virt: bool,
    pub priv_mode: u8,
    pub fault: FaultInfo,
    pub fault_elem: u16,
    /// Cflow first element (section 3.2 #4 TLB/NC fault
    /// elem form).
    pub first_elem: u16,
    pub cluster_id: usize,
    pub iq_local_id: usize,
}

pub const STA_PASS_LATCH_EMPTY: StaPassLatch = StaPassLatch {
    valid: false,
    tid: 0,
    vsq_id: 0,
    vsq_pos: 0,
    uop_idx: 0,
    rob_idx: 0,
    is_vec: false,
    ordered: false,
    ns_ls_elem: 0,
    ps_ls_elem: 0,
    is_release_call: false,
    is_last_cflow: false,
    cflow_idx: 0,
    vaddr: 0,
    line_paddr: 0,
    memory_type: MEM_TYPE_CACHEABLE,
    nack: false,
    tlb_sent: false,
    tlb_hint: 0,
    bank_map: [BANK_BYTE_EMPTY; VLENB],
    bank_to_reg: [0; VLENB],
    elem_set: [0; MAX_FLOW_NUM],
    bank_to_elem: 0,
    size: 0,
    cbo_class: CBO_NONE,
    is_sc: false,
    is_atomic: false,
    force_virt: false,
    priv_mode: 3,
    fault: FAULT_NONE,
    fault_elem: 0,
    first_elem: 0,
    cluster_id: 0,
    iq_local_id: 0,
};

/// Cacheable SC resolution request evaluated against `state_rsv[tid]` (StoreUnit §3.4 #2-#3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ScPollReq {
    pub tid: usize,
    pub paddr: u64,
    pub memory_type: u8,
    pub rob_idx: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ScPollResp {
    pub is_cacheable: bool,
    pub sc_outcome: u8,
    pub rd_val: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct StoreSquashReq {
    pub tid: usize,
    pub boundary_rob_idx: u32,
    pub vsq_snap_pos: u64,
    pub include_inst: bool,
}

/// Pure AMO RMW computation and LL/SC reservation-set matching helpers.
#[ratchet::cl_pure]
pub mod pure {
    use super::{
        AMO_OP_ADD, AMO_OP_AND, AMO_OP_MAX, AMO_OP_MAXU, AMO_OP_MIN, AMO_OP_MINU, AMO_OP_OR,
        AMO_OP_SWAP, AMO_OP_XOR,
    };

    /// Build `bank_to_reg` mapping for a scalar store slice at `(vaddr, byte_len)` starting at `reg_off`.
    pub fn build_scalar_bank_to_reg(vaddr: u64, byte_len: usize, reg_off: usize) -> [u8; super::VLENB] {
        let mut b2r = [0u8; super::VLENB];
        let line_off = (vaddr & 0x3F) as usize;
        let mut i = 0usize;
        while i < byte_len && i < super::VLENB {
            let bank = (line_off + i) % super::VLENB;
            b2r[bank] = (reg_off + i) as u8;
            i += 1;
        }
        b2r
    }

    /// `same_set(a, b)` over aligned `2^exp`-byte reservation set (StoreUnit §3.4 #3, Block §2.3).
    pub fn same_rsv_set(a: u64, b: u64, exp: u32) -> bool {
        a.wrapping_shr(exp) == b.wrapping_shr(exp)
    }

    /// Compute RISC-V AMO `f(old, rs2)` for 32-bit (`size == 4`) or 64-bit (`size == 8`).
    pub fn compute_amo_rmw(amo_op: u8, old_val: u64, rs2_val: u64, size: u8) -> u64 {
        if size == 4 {
            let a = old_val as u32;
            let b = rs2_val as u32;
            let res: u32 = match amo_op {
                AMO_OP_SWAP => b,
                AMO_OP_ADD => a.wrapping_add(b),
                AMO_OP_XOR => a ^ b,
                AMO_OP_AND => a & b,
                AMO_OP_OR => a | b,
                AMO_OP_MIN => {
                    if (a as i32) < (b as i32) {
                        a
                    } else {
                        b
                    }
                }
                AMO_OP_MAX => {
                    if (a as i32) > (b as i32) {
                        a
                    } else {
                        b
                    }
                }
                AMO_OP_MINU => {
                    if a < b {
                        a
                    } else {
                        b
                    }
                }
                AMO_OP_MAXU => {
                    if a > b {
                        a
                    } else {
                        b
                    }
                }
                _ => b,
            };
            res as u64
        } else {
            let a = old_val;
            let b = rs2_val;
            match amo_op {
                AMO_OP_SWAP => b,
                AMO_OP_ADD => a.wrapping_add(b),
                AMO_OP_XOR => a ^ b,
                AMO_OP_AND => a & b,
                AMO_OP_OR => a | b,
                AMO_OP_MIN => {
                    if (a as i64) < (b as i64) {
                        a
                    } else {
                        b
                    }
                }
                AMO_OP_MAX => {
                    if (a as i64) > (b as i64) {
                        a
                    } else {
                        b
                    }
                }
                AMO_OP_MINU => {
                    if a < b {
                        a
                    } else {
                        b
                    }
                }
                AMO_OP_MAXU => {
                    if a > b {
                        a
                    } else {
                        b
                    }
                }
                _ => b,
            }
        }
    }
}

/// StoreUnitCL: STA (`STA_LANES = 3`) + STD (`STORE_DATA_PORTS = 2`) + folded VStd
/// + per-thread `state_rsv[tid]` + AMO RMW computation.
// ---- DEV3-S9: Ordered Store Fence, Dispatch vstd_credits & Core-Wide ROB-Head Sequencer ----

/// Per-thread 19-bit dispatch-latched ordered store barrier (`StoreUnit.state_ord_store_fence[tid]`, LSQ-89/94).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct StoreOrdFenceState {
    pub valid: bool,
    pub base_vsq_id: u32,
    pub last_vsq_id: u32,
    pub rob_idx: u32,
}

pub const STORE_ORD_FENCE_EMPTY: StoreOrdFenceState = StoreOrdFenceState {
    valid: false,
    base_vsq_id: 0,
    last_vsq_id: 0,
    rob_idx: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct OrdStoreFenceReq {
    pub tid: usize,
    pub base_vsq_id: u32,
    pub last_vsq_id: u32,
    pub rob_idx: u32,
    /// Number of `vstd_credits` reserved at dispatch (`nf + 1`, LSQ-94) without seizing physical `vstd` slots.
    pub vstd_credit_need: u8,
}

/// Core-wide ROB-head ordered store sequencer (`StoreUnit.state_ord_store_seq`, 16x94b PA pair, LSQ-78/83/89).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct OrdStoreSeqState {
    pub valid: bool,
    pub tid: usize,
    pub rob_idx: u32,
    pub base_vsq_id: u32,
    pub last_vsq_id: u32,
    pub nf: u8,
    pub cur_elem: u16,
    pub cur_field: u8,
    pub vl: u16,
    pub vstart: u16,
    pub pa_pairs: [OrdPaPair; MAX_FLOW_NUM],
    pub draining: bool,
    pub drained: bool,
    /// True when an all-empty ordered chunk bypassed `ord_validate` via vacuous W19/W19b (LSQ-101/108).
    pub ord_validate_bypassed: bool,
}

pub const ORD_STORE_SEQ_EMPTY: OrdStoreSeqState = OrdStoreSeqState {
    valid: false,
    tid: 0,
    rob_idx: 0,
    base_vsq_id: 0,
    last_vsq_id: 0,
    nf: 0,
    cur_elem: 0,
    cur_field: 0,
    vl: 0,
    vstart: 0,
    pa_pairs: [ORD_PA_PAIR_EMPTY; MAX_FLOW_NUM],
    draining: false,
    drained: false,
    ord_validate_bypassed: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct OrdStoreClaimReq {
    pub tid: usize,
    pub rob_idx: u32,
    pub base_vsq_id: u32,
    pub last_vsq_id: u32,
    pub nf: u8,
    pub vl: u16,
    pub vstart: u16,
    pub active_mask: u16,
    pub pa_pairs: [OrdPaPair; MAX_FLOW_NUM],
}

#[cl_component]
pub struct StoreUnitCL<const NT: usize = 1> {
    #[state(default = [STA_PASS_LATCH_EMPTY; STA_LANES])]
    pub sta_s0: [StaPassLatch; STA_LANES],
    #[state(default = [STA_PASS_LATCH_EMPTY; STA_LANES])]
    pub sta_s1: [StaPassLatch; STA_LANES],

    // Cross-line scalar high-side second-cycle holding latch (low line issues first, high second, §3.6 #2).
    #[state(default = [STA_PASS_LATCH_EMPTY; STORE_ADDR_PORTS])]
    pub scalar_high_hold: [StaPassLatch; STORE_ADDR_PORTS],
    // Bounded scalar STA intake queue so held s0 lanes never drop incoming requests.
    #[state(default = [SCALAR_EXEC_STORE_ADDR_EMPTY; 16])]
    pub scalar_sta_q: [ScalarExecStoreAddrReq; 16],
    #[state(default = 0)]
    pub scalar_sta_q_len: usize,

    // Deferred port-1 cross-line scalar STD slot (StoreUnit §3.3 #1 cross-line accept cap).
    #[state(default = EXEC_STORE_DATA_EMPTY)]
    pub std_port1_defer: ExecStoreDataReq,

    // Active vector STA coalesce stream (VStoreAddrPorts = 1).
    #[state(default = VEC_EXEC_STORE_EMPTY)]
    pub vec_active: VecExecStoreReq,
    #[state(default = COALESCE_PLAN_EMPTY)]
    pub vec_plan: CoalescePlan,
    #[state(default = 0)]
    pub vec_cursor: usize,
    // DEV-S5c lane skid (H2): one held vector store exec behind
    // the active plan, consumed only when the plan has drained
    // or been killed; not ready while occupied.
    #[state(default = VEC_EXEC_STORE_EMPTY)]
    pub vec_skid: VecExecStoreReq,
    #[state(default = false)]
    pub zero_part_fired: bool,
    #[state(default = UopId { entry_id: 0, uop_idx: 0 })]
    pub zero_part_uop_id: UopId,
    #[state(default = ZERO_PART_EVENT_EMPTY)]
    pub zero_part_event: ZeroPartEvent,

    // Folded VStd pooled table (VStdEntries = 8).
    #[state(default = [VSTD_RECORD_EMPTY; VSTD_CAP])]
    pub vstd: [VstdRecord; VSTD_CAP],

    // Smallest-element fault latches (section 3.2 #4).
    #[state(default = [FAULT_LATCH_EMPTY; 8])]
    pub fault_latch: [FaultLatchRec; 8],

    // Per-thread LL/SC reservation registers (StoreUnit §2, §3.4).
    #[state(default = [RESERVATION_EMPTY; NT])]
    pub state_rsv: [ReservationState; NT],

    // DEV3-S9: 19b dispatch-latched ordered store fence, dispatch vstd_credits, core-wide ROB-head sequencer.
    #[state(default = [STORE_ORD_FENCE_EMPTY; NT])]
    pub state_ord_store_fence: [StoreOrdFenceState; NT],
    #[state(default = VSTD_CAP)]
    pub vstd_credits: usize,
    #[state(default = [0; NT])]
    pub ord_vstd_reserved: [u8; NT],
    #[state(default = ORD_STORE_SEQ_EMPTY)]
    pub state_ord_store_seq: OrdStoreSeqState,
    #[state(default = [false; NT])]
    pub ord_store_active: [bool; NT],

    // Last computed AMO RMW output (consumed by Parent to issue resolution write_data).
    #[state(default = false)]
    pub amo_res_valid: bool,
    #[state(default = 0)]
    pub amo_res_tid: usize,
    #[state(default = 0)]
    pub amo_res_vsq_id: u32,
    #[state(default = 0)]
    pub amo_res_vsq_pos: u64,
    #[state(default = 0)]
    pub amo_res_ps_idx: usize,
    #[state(default = 0)]
    pub amo_res_alloc_gen: u8,
    #[state(default = 0)]
    pub amo_res_line_off: usize,
    #[state(default = 0)]
    pub amo_res_size: u8,
    #[state(default = 0)]
    pub amo_res_value: u64,

    // Layer-1 buffered callee inputs.
    #[pending]
    pending_sta_scalar: PendingBatch<ScalarExecStoreAddrReq, STORE_ADDR_PORTS>,
    #[pending]
    pending_sta_vec: Pending<VecExecStoreReq>,
    #[pending]
    pending_std: PendingBatch<ExecStoreDataReq, 3>,
    #[pending]
    pending_set_rsv: PendingBatch<SetReservationReq, 3>,
    #[pending]
    pending_snoop: Pending<u64>,
    #[pending]
    pending_amo_old: Pending<AmoOldValueReq>,
    #[pending]
    pending_squash: Pending<StoreSquashReq>,
    #[pending]
    pending_clear_rsv: PendingBatch<usize, 4>,
    #[pending]
    pending_tlb_sent: PendingBatch<(usize, u32), STA_LANES>,
    #[pending]
    pending_tlb_res: PendingBatch<DtlbTranslateResult, DTLB_PORTS>,
    #[pending]
    pending_vstd_delivered: PendingBatch<VstdDeliveredReq, 4>,
    #[pending]
    pending_ord_fence: PendingBatch<OrdStoreFenceReq, 2>,
    #[pending]
    pending_ord_claim: Pending<OrdStoreClaimReq>,
    #[pending]
    pending_ord_drain_done: PendingBatch<usize, 2>,

    pub rob_id_w: u32,
    pub rsv_set_exp: u32,
}

impl<const NT: usize> StoreUnitCL<NT> {
    pub fn construct(rob_id_w: u32, rsv_set_exp: u32) -> Self {
        assert!(
            (3..=6).contains(&rsv_set_exp),
            "StoreUnit: LRSCReservationSetSizeExp must be in 3..=6"
        );
        Self::cl_new(rob_id_w, rsv_set_exp)
    }

    pub fn construct_default(rob_id_w: u32) -> Self {
        Self::construct(rob_id_w, LRSC_RSV_SET_EXP_DEFAULT)
    }
}

#[cl_impl]
impl<const NT: usize> StoreUnitCL<NT> {
    #[callee]
    pub fn execute_store_addr(&mut self, req: ScalarExecStoreAddrReq) {
        assert!(req.tid < NT, "StoreUnit::execute_store_addr tid out of range");
        self.pending_sta_scalar.push(req);
    }

    #[callee(rdy = !self.pending_sta_vec.valid() && !self.vec_skid.valid)]
    pub fn execute_vec_store(&mut self, req: VecExecStoreReq) {
        assert!(req.tid < NT, "StoreUnit::execute_vec_store tid out of range");
        self.pending_sta_vec.set(req);
    }

    #[callee]
    pub fn execute_store_data(&mut self, req: ExecStoreDataReq) {
        assert!(req.tid < NT, "StoreUnit::execute_store_data tid out of range");
        self.pending_std.push(req);
    }

    #[callee]
    pub fn set_reservation(&mut self, req: SetReservationReq) {
        assert!(req.tid < NT, "StoreUnit::set_reservation tid out of range");
        self.pending_set_rsv.push(req);
    }

    #[callee]
    pub fn snoop_inv(&mut self, snoop_addr: u64) {
        self.pending_snoop.set(snoop_addr);
    }

    #[callee]
    pub fn amo_old_value(&mut self, req: AmoOldValueReq) {
        assert!(req.tid < NT, "StoreUnit::amo_old_value tid out of range");
        self.pending_amo_old.set(req);
    }

    #[callee]
    pub fn squash(&mut self, req: StoreSquashReq) {
        assert!(req.tid < NT, "StoreUnit::squash tid out of range");
        self.pending_squash.set(req);
    }

    #[callee]
    pub fn clear_reservation(&mut self, tid: usize) {
        assert!(tid < NT, "StoreUnit::clear_reservation tid out of range");
        self.pending_clear_rsv.push(tid);
    }

    /// Combinational cacheable SC verdict evaluation (StoreUnit §3.4 #2-#3).
    #[callee]
    pub fn eval_sc_verdict(&self, req: ScPollReq) -> ScPollResp {
        assert!(req.tid < NT, "StoreUnit::eval_sc_verdict tid out of range");
        let is_c = types::pure::is_cacheable(req.memory_type);
        if !is_c {
            return ScPollResp {
                is_cacheable: false,
                sc_outcome: SC_STATE_FAILED,
                rd_val: 1,
            };
        }
        let rsv = self.state_rsv[req.tid];
        let ok = rsv.valid
            && pure::same_rsv_set(rsv.addr, req.paddr, self.rsv_set_exp)
            && types::pure::is_after(req.rob_idx, rsv.rob_idx, self.rob_id_w);
        ScPollResp {
            is_cacheable: true,
            sc_outcome: if ok {
                SC_STATE_SUCCEEDED
            } else {
                SC_STATE_FAILED
            },
            rd_val: if ok { 0 } else { 1 },
        }
    }

    #[callee]
    pub fn scalar_sta_free(&self) -> usize {
        16usize.saturating_sub(self.scalar_sta_q_len)
    }

    #[callee]
    pub fn peek_s0_translate_req(&self, lane: usize, tag_idx_w: usize) -> (bool, DtlbTranslateReq) {
        assert!(lane < STA_LANES, "StoreUnit::peek_s0_translate_req lane OOB");
        let p = self.sta_s0[lane];
        if !p.valid || p.fault.fault_valid || p.tlb_sent {
            return (false, DTLB_TRANSLATE_REQ_EMPTY);
        }
        let mask = (1usize.wrapping_shl(tag_idx_w as u32)).wrapping_sub(1);
        let tag = types::pure::encode_req_tag(true, false, (p.vsq_id as usize) & mask, tag_idx_w);
        let cmd = if p.is_atomic || p.is_sc {
            CMD_ATOM_W
        } else if p.cbo_class != CBO_NONE && p.cbo_class != CBO_ZERO {
            CMD_CBO_M
        } else {
            CMD_ST
        };
        (
            true,
            DtlbTranslateReq {
                tag,
                vaddr: p.vaddr,
                tid: p.tid,
                cmd,
                tlb_hint: 0,
                force_virt: p.force_virt,
                is_sq: true,
            },
        )
    }

    #[callee]
    pub fn mark_s0_tlb_sent(&mut self, pair: (usize, u32)) {
        self.pending_tlb_sent.push(pair);
    }

    #[callee]
    pub fn deliver_tlb_result(&mut self, res: DtlbTranslateResult) {
        self.pending_tlb_res.push(res);
    }

    #[callee]
    pub fn read_sta_s1(&self, lane: usize) -> StaPassLatch {
        assert!(lane < STA_LANES, "StoreUnit::read_sta_s1 lane OOB");
        self.sta_s1[lane]
    }

    #[callee]
    pub fn read_zero_part(&self) -> ZeroPartEvent {
        self.zero_part_event
    }

    #[callee]
    pub fn read_amo_res(&self) -> AmoResOut {
        AmoResOut {
            valid: self.amo_res_valid,
            tid: self.amo_res_tid,
            vsq_id: self.amo_res_vsq_id,
            vsq_pos: self.amo_res_vsq_pos,
            ps_idx: self.amo_res_ps_idx,
            alloc_gen: self.amo_res_alloc_gen,
            line_off: self.amo_res_line_off,
            size: self.amo_res_size,
            value: self.amo_res_value,
        }
    }

    /// Record, value, delivered/expected masks, sta_done
    /// and reuse element set: the mask
    /// pair gates once-per-cflow delivery and the record
    /// free (section 3.5 #3).
    #[callee]
    pub fn read_vstd_for_uop(
        &self,
        key: (usize, u32, u8, u64),
    ) -> (bool, [u8; VLENB], u16, u16, bool, u64) {
        let (tid, vsq_id, uop_idx, vsq_pos) = key;
        let mut i = 0usize;
        while i < VSTD_CAP {
            let r = self.vstd[i];
            if r.valid
                && r.tid == tid
                && r.uop_id.entry_id == vsq_id
                && r.uop_id.uop_idx == uop_idx
                && r.vsq_pos == vsq_pos
            {
                return (
                    !r.retired,
                    r.vs_value,
                    r.delivered_mask,
                    r.expected_mask,
                    r.sta_done,
                    r.reuse_bank_to_elem,
                );
            }
            i = i.wrapping_add(1);
        }
        (false, [0u8; VLENB], 0, 0, false, 0)
    }

    /// Smallest-element fault latch read (section 3.2 #4).
    #[callee]
    pub fn read_fault_latch(&self, key: (usize, u64)) -> (bool, u16, FaultInfo) {
        let (tid, vsq_pos) = key;
        let mut i = 0usize;
        while i < 8 {
            let r = self.fault_latch[i];
            if r.valid && r.tid == tid && r.vsq_pos == vsq_pos && r.fault.fault_valid {
                return (true, r.elem, r.fault);
            }
            i = i.wrapping_add(1);
        }
        (false, 0, FAULT_NONE)
    }

    #[callee]
    pub fn mark_vstd_delivered(&mut self, req: VstdDeliveredReq) {
        assert!(req.tid < NT, "StoreUnit::mark_vstd_delivered tid out of range");
        assert!(
            !self.pending_vstd_delivered.is_full(),
            "StoreUnit::mark_vstd_delivered batch overflow: delivery edge would be lost"
        );
        self.pending_vstd_delivered.push(req);
    }

    /// Dispatch-latch `state_ord_store_fence[tid]` and reserve `nf + 1` `vstd_credits` without seizing physical `vstd` slots (LSQ-89/94).
    #[callee]
    pub fn set_ord_store_fence(&mut self, req: OrdStoreFenceReq) -> bool {
        assert!(req.tid < NT, "StoreUnit::set_ord_store_fence tid OOB");
        if (req.vstd_credit_need as usize) > self.vstd_credits {
            return false;
        }
        self.pending_ord_fence.push(req);
        true
    }

    /// Core-wide ROB-head claim for `state_ord_store_seq`; vacuous chunks (`vl=0`, all masked, or below `vstart`) clear the fence cleanly!
    #[callee]
    pub fn claim_ord_store_seq(&mut self, req: OrdStoreClaimReq) {
        assert!(req.tid < NT, "StoreUnit::claim_ord_store_seq tid OOB");
        self.pending_ord_claim.set(req);
    }

    /// Clear `state_ord_store_fence[tid]`, `ord_store_active[tid]`, and return reserved `vstd_credits` on `ord_drained`.
    #[callee]
    pub fn complete_ord_store_drain(&mut self, tid: usize) {
        assert!(tid < NT, "StoreUnit::complete_ord_store_drain tid OOB");
        self.pending_ord_drain_done.push(tid);
    }

    #[callee]
    pub fn read_ord_store_fence(&self, tid: usize) -> StoreOrdFenceState {
        assert!(tid < NT, "StoreUnit::read_ord_store_fence tid OOB");
        self.state_ord_store_fence[tid]
    }

    #[callee]
    pub fn read_ord_store_seq(&self) -> OrdStoreSeqState {
        self.state_ord_store_seq
    }

    #[callee]
    pub fn read_vstd_credits(&self) -> usize {
        self.vstd_credits
    }

    #[commit]
    pub fn commit_state(&mut self) {
        self.zero_part_fired = false;
        self.zero_part_event = ZERO_PART_EVENT_EMPTY;
        self.amo_res_valid = false;

        // 1. Reservation updates: set_reservation (age-guarded) -> squash clear -> snoop clear (wins!) -> explicit clear.
        for sr in self.pending_set_rsv.drain() {
            let cur = self.state_rsv[sr.tid];
            if !cur.valid
                || types::pure::is_not_before(sr.rob_idx, cur.rob_idx, self.rob_id_w)
            {
                self.state_rsv[sr.tid] = ReservationState {
                    valid: true,
                    addr: sr.paddr,
                    rob_idx: sr.rob_idx,
                };
            }
        }
        // ---- DEV3-S9: dispatch fence latch, vstd_credits, ROB-head sequencer, and ord_drained clear ----
        for of in self.pending_ord_fence.drain() {
            if of.tid < NT {
                let need = of.vstd_credit_need as usize;
                if need <= self.vstd_credits {
                    self.vstd_credits -= need;
                    self.ord_vstd_reserved[of.tid] =
                        self.ord_vstd_reserved[of.tid].wrapping_add(of.vstd_credit_need);
                    self.state_ord_store_fence[of.tid] = StoreOrdFenceState {
                        valid: true,
                        base_vsq_id: of.base_vsq_id,
                        last_vsq_id: of.last_vsq_id,
                        rob_idx: of.rob_idx,
                    };
                }
            }
        }
        if let Some(oc) = self.pending_ord_claim.try_consume() {
            if oc.tid < NT {
                let vacuous = oc.vl == 0 || oc.vstart >= oc.vl || oc.active_mask == 0;
                if vacuous {
                    // Empty vsoxseg (vl=0, all masked, or below vstart) bypasses ord_validate (LSQ-101/108)
                    // and clears fence & releases vstd_credits via vacuous W19/W19b cleanly!
                    self.state_ord_store_fence[oc.tid] = STORE_ORD_FENCE_EMPTY;
                    self.ord_store_active[oc.tid] = false;
                    let rel = self.ord_vstd_reserved[oc.tid] as usize;
                    self.ord_vstd_reserved[oc.tid] = 0;
                    self.vstd_credits = self.vstd_credits.saturating_add(rel).min(VSTD_CAP);
                    self.state_ord_store_seq.ord_validate_bypassed = true;
                } else if !self.state_ord_store_seq.valid {
                    self.ord_store_active[oc.tid] = true;
                    self.state_ord_store_seq = OrdStoreSeqState {
                        valid: true,
                        tid: oc.tid,
                        rob_idx: oc.rob_idx,
                        base_vsq_id: oc.base_vsq_id,
                        last_vsq_id: oc.last_vsq_id,
                        nf: oc.nf,
                        cur_elem: oc.vstart,
                        cur_field: 0,
                        vl: oc.vl,
                        vstart: oc.vstart,
                        pa_pairs: oc.pa_pairs,
                        draining: true,
                        drained: false,
                        ord_validate_bypassed: false,
                    };
                }
            }
        }
        for dtid in self.pending_ord_drain_done.drain() {
            if dtid < NT {
                self.state_ord_store_fence[dtid] = STORE_ORD_FENCE_EMPTY;
                self.ord_store_active[dtid] = false;
                let rel = self.ord_vstd_reserved[dtid] as usize;
                self.ord_vstd_reserved[dtid] = 0;
                self.vstd_credits = self.vstd_credits.saturating_add(rel).min(VSTD_CAP);
                if self.state_ord_store_seq.valid && self.state_ord_store_seq.tid == dtid {
                    self.state_ord_store_seq.draining = false;
                    self.state_ord_store_seq.drained = true;
                    self.state_ord_store_seq.valid = false;
                }
            }
        }

        let sq_opt = self.pending_squash.try_consume();
        if let Some(sq) = sq_opt {
            // Covering squash clears speculative state_ord_store_fence[tid] and returns reserved vstd_credits!
            let f = self.state_ord_store_fence[sq.tid];
            if f.valid {
                let fk = if sq.include_inst {
                    types::pure::is_not_before(f.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                } else {
                    types::pure::is_after(f.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                };
                if fk {
                    self.state_ord_store_fence[sq.tid] = STORE_ORD_FENCE_EMPTY;
                    self.ord_store_active[sq.tid] = false;
                    let rel = self.ord_vstd_reserved[sq.tid] as usize;
                    self.ord_vstd_reserved[sq.tid] = 0;
                    self.vstd_credits = self.vstd_credits.saturating_add(rel).min(VSTD_CAP);
                    if self.state_ord_store_seq.valid && self.state_ord_store_seq.tid == sq.tid {
                        self.state_ord_store_seq = ORD_STORE_SEQ_EMPTY;
                    }
                }
            }
            let cur = self.state_rsv[sq.tid];
            if cur.valid {
                let killed = if sq.include_inst {
                    types::pure::is_not_before(cur.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                } else {
                    types::pure::is_after(cur.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                };
                if killed {
                    self.state_rsv[sq.tid] = RESERVATION_EMPTY;
                }
            }
            if self.vec_active.valid && self.vec_active.tid == sq.tid {
                let killed = self.vec_active.vsq_pos >= sq.vsq_snap_pos
                    || if sq.include_inst {
                        types::pure::is_not_before(self.vec_active.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    } else {
                        types::pure::is_after(self.vec_active.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    };
                if killed {
                    self.vec_active = VEC_EXEC_STORE_EMPTY;
                    self.vec_cursor = 0;
                }
            }
            // DEV-S5c: squash kills the held skid valid too.
            if self.vec_skid.valid && self.vec_skid.tid == sq.tid {
                let killed = self.vec_skid.vsq_pos >= sq.vsq_snap_pos
                    || if sq.include_inst {
                        types::pure::is_not_before(self.vec_skid.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    } else {
                        types::pure::is_after(self.vec_skid.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    };
                if killed {
                    self.vec_skid = VEC_EXEC_STORE_EMPTY;
                }
            }
            let mut l = 0usize;
            while l < STA_LANES {
                if self.sta_s0[l].valid
                    && self.sta_s0[l].tid == sq.tid
                    && self.sta_s0[l].vsq_pos >= sq.vsq_snap_pos
                {
                    self.sta_s0[l] = STA_PASS_LATCH_EMPTY;
                }
                if self.sta_s1[l].valid
                    && self.sta_s1[l].tid == sq.tid
                    && self.sta_s1[l].vsq_pos >= sq.vsq_snap_pos
                {
                    self.sta_s1[l] = STA_PASS_LATCH_EMPTY;
                }
                if l < STORE_ADDR_PORTS
                    && self.scalar_high_hold[l].valid
                    && self.scalar_high_hold[l].tid == sq.tid
                    && self.scalar_high_hold[l].vsq_pos >= sq.vsq_snap_pos
                {
                    self.scalar_high_hold[l] = STA_PASS_LATCH_EMPTY;
                }
                l = l.wrapping_add(1);
            }
            let mut wq = 0usize;
            let mut rq = 0usize;
            while rq < self.scalar_sta_q_len {
                let q = self.scalar_sta_q[rq];
                if !(q.tid == sq.tid && q.vsq_pos >= sq.vsq_snap_pos) {
                    self.scalar_sta_q[wq] = q;
                    wq = wq.wrapping_add(1);
                }
                rq = rq.wrapping_add(1);
            }
            let mut zq = wq;
            while zq < self.scalar_sta_q_len {
                self.scalar_sta_q[zq] = SCALAR_EXEC_STORE_ADDR_EMPTY;
                zq = zq.wrapping_add(1);
            }
            self.scalar_sta_q_len = wq;
            let mut vi = 0usize;
            while vi < VSTD_CAP {
                let r = self.vstd[vi];
                if r.valid && r.tid == sq.tid && r.vsq_pos >= sq.vsq_snap_pos {
                    self.vstd[vi] = VSTD_RECORD_EMPTY;
                }
                vi = vi.wrapping_add(1);
            }
            let mut fi = 0usize;
            while fi < 8 {
                let r = self.fault_latch[fi];
                if r.valid && r.tid == sq.tid && r.vsq_pos >= sq.vsq_snap_pos {
                    self.fault_latch[fi] = FAULT_LATCH_EMPTY;
                }
                fi = fi.wrapping_add(1);
            }
        }
        // Snoop-clear wins over same-cycle set_reservation against newly set addr (§3.4 #5).
        if let Some(snoop_addr) = self.pending_snoop.try_consume() {
            let mut t = 0;
            while t < NT {
                if self.state_rsv[t].valid
                    && pure::same_rsv_set(self.state_rsv[t].addr, snoop_addr, self.rsv_set_exp)
                {
                    self.state_rsv[t] = RESERVATION_EMPTY;
                }
                t += 1;
            }
        }
        for tid in self.pending_clear_rsv.drain() {
            self.state_rsv[tid] = RESERVATION_EMPTY;
        }

        // 2. AMO RMW compute on amo_old_value arrival (§3.3 #3).
        if let Some(ao) = self.pending_amo_old.try_consume() {
            self.amo_res_valid = true;
            self.amo_res_tid = ao.tid;
            self.amo_res_vsq_id = ao.sq_phys_idx;
            self.amo_res_vsq_pos = ao.vsq_pos;
            self.amo_res_ps_idx = ao.ps_idx;
            self.amo_res_alloc_gen = ao.alloc_gen;
            self.amo_res_line_off = ao.line_off;
            self.amo_res_size = ao.size;
            self.amo_res_value =
                pure::compute_amo_rmw(ao.amo_op, ao.old_data, ao.rs2_data, ao.size);
        }

        // 2a. VStd delivery marks: set-only per occupancy,
        // incarnation-checked (StoreUnit section 3.5 #3).
        for dm in self.pending_vstd_delivered.drain() {
            let mut vi = 0usize;
            while vi < VSTD_CAP {
                let r = self.vstd[vi];
                if r.valid
                    && r.tid == dm.tid
                    && r.uop_id.entry_id == dm.vsq_id
                    && r.uop_id.uop_idx == dm.uop_idx
                    && r.vsq_pos == dm.vsq_pos
                {
                    self.vstd[vi].delivered_mask |= dm.mask;
                    if dm.reuse_valid {
                        self.vstd[vi].reuse_bank_to_elem = dm.reuse_bank_to_elem;
                        self.vstd[vi].reuse_valid = true;
                    }
                    if dm.sta_done {
                        self.vstd[vi].sta_done = true;
                        if self.vstd[vi].expected_mask == 0 {
                            self.vstd[vi].expected_mask = 0xFFFF;
                        }
                    }
                }
                vi = vi.wrapping_add(1);
            }
        }

        // 2b. Latch TLB-sent acknowledgements & drain incoming store-side DTLB results.
        for (lane_i, hint) in self.pending_tlb_sent.drain() {
            if lane_i < STA_LANES && self.sta_s0[lane_i].valid {
                self.sta_s0[lane_i].tlb_sent = true;
                self.sta_s0[lane_i].tlb_hint = hint;
            }
        }
        let mut tlb_resps = [DTLB_TRANSLATE_RESULT_EMPTY; DTLB_PORTS];
        let mut tlb_cnt = 0usize;
        for tr in self.pending_tlb_res.drain() {
            if tr.is_sq && tlb_cnt < DTLB_PORTS {
                tlb_resps[tlb_cnt] = tr;
                tlb_cnt = tlb_cnt.wrapping_add(1);
            }
        }

        // 3. Advance STA s0 -> s1 (latch VStd sta_done/expected
        // after final vector cflow leaves sta_s1; the record
        // frees only when delivered_mask completes, §3.5 #3).
        //    Non-faulting STA passes wait in sta_s0 until their DTLB translation result lands.
        let mut hold_s0 = [false; STA_LANES];
        let mut l = 0;
        while l < STA_LANES {
            let prev = self.sta_s1[l];
            if prev.valid && prev.is_vec && prev.fault.fault_valid {
                // Smallest-element fold (section 3.2 #4): a
                // smaller element replaces the held value.
                let elem = if prev.fault_elem != 0 {
                    prev.fault_elem
                } else {
                    prev.first_elem
                };
                let mut fi = 0usize;
                let mut slot = 8usize;
                while fi < 8 {
                    let r = self.fault_latch[fi];
                    if r.valid && r.tid == prev.tid && r.vsq_pos == prev.vsq_pos {
                        slot = fi;
                        break;
                    }
                    if !r.valid && slot == 8 {
                        slot = fi;
                    }
                    fi = fi.wrapping_add(1);
                }
                assert!(slot < 8, "StoreUnit fault_latch table overflow");
                let cur = self.fault_latch[slot];
                if !cur.valid
                    || cur.tid != prev.tid
                    || cur.vsq_pos != prev.vsq_pos
                    || elem < cur.elem
                {
                    self.fault_latch[slot] = FaultLatchRec {
                        valid: true,
                        tid: prev.tid,
                        vsq_pos: prev.vsq_pos,
                        elem,
                        fault: prev.fault,
                    };
                }
            }
            if prev.valid && prev.is_vec && prev.is_last_cflow {
                let n = prev.cflow_idx as u32 + 1;
                let expected: u16 = if n >= 16 {
                    0xFFFF
                } else {
                    ((1u32 << n) - 1) as u16
                };
                let mut vi = 0usize;
                while vi < VSTD_CAP {
                    let r = self.vstd[vi];
                    if r.valid
                        && r.tid == prev.tid
                        && r.uop_id.entry_id == prev.vsq_id
                        && r.uop_id.uop_idx == prev.uop_idx
                        && r.vsq_pos == prev.vsq_pos
                    {
                        self.vstd[vi].sta_done = true;
                        self.vstd[vi].expected_mask = expected;
                    }
                    vi = vi.wrapping_add(1);
                }
            }
            let mut cur = self.sta_s0[l];
            self.sta_s1[l] = STA_PASS_LATCH_EMPTY;
            if cur.valid {
                if cur.fault.fault_valid {
                    self.sta_s1[l] = cur;
                    self.sta_s0[l] = STA_PASS_LATCH_EMPTY;
                } else if cur.tlb_sent {
                    let mut matched = false;
                    let mut ti = 0usize;
                    while ti < tlb_cnt {
                        let tr = tlb_resps[ti];
                        if tr.tlb_hint == cur.tlb_hint {
                            cur.line_paddr = tr.paddr;
                            cur.memory_type = tr.memory_type;
                            cur.fault = tr.fault;
                            // Translate Nack (section 3.8): the
                            // pass lands as a Nacked PSQ entry;
                            // the STA lane frees and PSQ retry
                            // owns re-translation. No walk-hold.
                            cur.nack = tr.nack;
                            if tr.nack {
                                cur.fault = FAULT_NONE;
                            } else if cur.is_vec
                                && !cur.ordered
                                && !cur.fault.fault_valid
                                && !types::pure::is_cacheable(tr.memory_type)
                            {
                                // Unordered vector NC/device
                                // cflow faults (section 3.2 #4);
                                // ordered and scalar exempt.
                                cur.fault = FaultInfo {
                                    fault_valid: true,
                                    fault_code: 7,
                                    fault_addr: cur.vaddr,
                                    fault_addr2: 0,
                                    fault_inst: 0,
                                };
                                cur.fault_elem = cur.first_elem;
                            }
                            matched = true;
                            break;
                        }
                        ti = ti.wrapping_add(1);
                    }
                    if matched {
                        self.sta_s1[l] = cur;
                        self.sta_s0[l] = STA_PASS_LATCH_EMPTY;
                    } else {
                        hold_s0[l] = true;
                    }
                } else {
                    hold_s0[l] = true;
                }
            }
            l += 1;
        }

        // 4. Vector STA s0a coalesce intake (§3.1a).
        if let Some(vreq) = self.pending_sta_vec.try_consume() {
            let vreq_killed = match sq_opt {
                Some(sq) => vreq.tid == sq.tid && vreq.vsq_pos >= sq.vsq_snap_pos,
                None => false,
            };
            if vreq.valid && !vreq_killed {
                if self.vec_active.valid && self.vec_cursor < self.vec_plan.count {
                    // DEV-S5c: held in the lane skid behind the
                    // active plan (zero-participation included);
                    // consumed when the plan drains or is killed.
                    self.vec_skid = vreq;
                } else {
                let plan = load_unit::pure::coalesce_vec_flows(
                    vreq.vec_mode,
                    vreq.base_vaddr,
                    vreq.stride,
                    vreq.idx_operand,
                    vreq.vma_mask,
                    vreq.sew,
                    vreq.eew,
                    vreq.idx_eew,
                    vreq.nf,
                    vreq.vl,
                    vreq.vstart,
                    vreq.field_idx,
                    vreq.chunk_idx,
                    vreq.ordered,
                );
                if plan.count == 0 {
                    // Zero-participation store uop: vacuous completion at s0a (§3.1a).
                    let uid = UopId {
                        entry_id: vreq.vsq_id,
                        uop_idx: vreq.uop_idx,
                    };
                    self.zero_part_fired = true;
                    self.zero_part_uop_id = uid;
                    self.zero_part_event = ZeroPartEvent {
                        valid: true,
                        tid: vreq.tid,
                        uop_id: uid,
                        vsq_pos: vreq.vsq_pos,
                        ns_ls_elem: vreq.ns_ls_elem,
                    };
                    let mut vi = 0usize;
                    while vi < VSTD_CAP {
                        let r = self.vstd[vi];
                        if r.valid
                            && r.tid == vreq.tid
                            && r.uop_id.entry_id == vreq.vsq_id
                            && r.uop_id.uop_idx == vreq.uop_idx
                        {
                            self.vstd[vi] = VSTD_RECORD_EMPTY;
                        }
                        vi = vi.wrapping_add(1);
                    }
                } else {
                    self.vec_plan = plan;
                    self.vec_active = vreq;
                    self.vec_cursor = 0;
                }
                }
            }
        }

        // 5. STA s0 intake:
        //    - Lane 2 (VStoreAddrPorts): vector cflow stream (1 cflow/cycle).
        if !hold_s0[STORE_ADDR_PORTS] && self.vec_active.valid && self.vec_cursor < self.vec_plan.count {
            let cf = self.vec_plan.cflows[self.vec_cursor];
            let v = self.vec_active;
            let is_first = self.vec_cursor == 0;
            let is_last = self.vec_cursor + 1 == self.vec_plan.count;
            let flt = if cf.misaligned {
                FaultInfo {
                    fault_valid: true,
                    fault_code: 6, // Store/AMO address misaligned
                    fault_addr: cf.line_vaddr,
                    fault_addr2: 0,
                    fault_inst: 0,
                }
            } else {
                FAULT_NONE
            };
            self.sta_s0[STORE_ADDR_PORTS] = StaPassLatch {
                valid: true,
                tid: v.tid,
                vsq_id: v.vsq_id,
                vsq_pos: v.vsq_pos,
                uop_idx: v.uop_idx,
                rob_idx: v.rob_idx,
                is_vec: true,
                ordered: v.ordered,
                ns_ls_elem: v.ns_ls_elem,
                ps_ls_elem: self.vec_plan.count as u8,
                is_release_call: is_first,
                is_last_cflow: is_last,
                cflow_idx: self.vec_cursor as u8,
                vaddr: cf.line_vaddr,
                line_paddr: 0,
                memory_type: MEM_TYPE_CACHEABLE,
                nack: false,
                tlb_sent: false,
                tlb_hint: 0,
                bank_map: cf.bank_map,
                bank_to_reg: cf.bank_to_reg,
                elem_set: cf.elem_set,
                bank_to_elem: cf.bank_to_elem,
                size: crate::cl::lsq_v2::vector_lsq::pure::normalized_data_bytes(v.vec_mode, v.eew, v.sew),
                cbo_class: CBO_NONE,
                is_sc: false,
                is_atomic: false,
                force_virt: v.force_virt,
                priv_mode: v.priv_mode,
                fault: flt,
                fault_elem: cf.fault_elem,
                first_elem: cf.first_elem,
                cluster_id: v.cluster_id,
                iq_local_id: v.iq_local_id,
            };
            if is_first {
                // First-arrival clear (section 3.1): a fresh
                // run starts with a clean fault_latch.
                let mut fi = 0usize;
                while fi < 8 {
                    let r = self.fault_latch[fi];
                    if r.valid && r.tid == v.tid && r.vsq_pos == v.vsq_pos {
                        self.fault_latch[fi] = FAULT_LATCH_EMPTY;
                    }
                    fi = fi.wrapping_add(1);
                }
            }
            self.vec_cursor += 1;
            if self.vec_cursor >= self.vec_plan.count {
                self.vec_active.valid = false;
            }
        }

        //    - Lanes 0..STORE_ADDR_PORTS: scalar STA (high-line continuation beats new scalar;
        //      low line issues first and appends as link_head, high line second, §3.6 #2).
        for sr in self.pending_sta_scalar.drain() {
            let sr_killed = match sq_opt {
                Some(sq) => sr.tid == sq.tid && sr.vsq_pos >= sq.vsq_snap_pos,
                None => false,
            };
            let is_placeholder = sr.barrier && !sr.is_release && !sr.is_atomic && !sr.is_sc && !sr.is_cbo;
            if sr.valid && !is_placeholder && !sr_killed && self.scalar_sta_q_len < 16 {
                self.scalar_sta_q[self.scalar_sta_q_len] = sr;
                self.scalar_sta_q_len = self.scalar_sta_q_len.wrapping_add(1);
            }
        }
        let mut sc_used = 0usize;
        let mut lane = 0usize;
        while lane < STORE_ADDR_PORTS {
            if hold_s0[lane] {
                lane += 1;
                continue;
            }
            if self.scalar_high_hold[lane].valid {
                self.sta_s0[lane] = self.scalar_high_hold[lane];
                self.scalar_high_hold[lane] = STA_PASS_LATCH_EMPTY;
            } else if sc_used < self.scalar_sta_q_len {
                let sr = self.scalar_sta_q[sc_used];
                sc_used += 1;
                let atomic_misaligned = (sr.is_sc || sr.is_atomic)
                    && sr.size > 0
                    && (sr.vaddr % (sr.size as u64)) != 0;
                let crosses = !atomic_misaligned
                    && !sr.is_sc
                    && !sr.is_atomic
                    && !sr.is_cbo
                    && load_unit::pure::scalar_crosses_line(sr.vaddr, sr.size);
                if atomic_misaligned {
                    self.sta_s0[lane] = StaPassLatch {
                        valid: true,
                        tid: sr.tid,
                        vsq_id: sr.vsq_id,
                        vsq_pos: sr.vsq_pos,
                        uop_idx: 0,
                        rob_idx: sr.rob_idx,
                        is_vec: false,
                        ordered: false,
                        ns_ls_elem: 2,
                        ps_ls_elem: 1,
                        is_release_call: true,
                        is_last_cflow: true,
                        cflow_idx: 0,
                        vaddr: sr.vaddr,
                        line_paddr: 0,
                        memory_type: MEM_TYPE_CACHEABLE,
                        nack: false,
                        tlb_sent: false,
                        tlb_hint: 0,
                        bank_map: [BANK_BYTE_EMPTY; VLENB],
                        bank_to_reg: [0; VLENB],
                        elem_set: [0; MAX_FLOW_NUM],
                        bank_to_elem: 0,
                        size: sr.size,
                        cbo_class: sr.cbo_class,
                        is_sc: sr.is_sc,
                        is_atomic: sr.is_atomic,
                        force_virt: sr.force_virt,
                        priv_mode: sr.priv_mode,
                        fault: FaultInfo {
                            fault_valid: true,
                            fault_code: 7, // Store/AMO access fault (CA-3 / sail.json misaligned.exceptions.{amo,lrsc}=AccessFault)
                            fault_addr: sr.vaddr,
                            fault_addr2: 0,
                            fault_inst: 0,
                        },
                        fault_elem: 0,
                        first_elem: 0,
                        cluster_id: sr.cluster_id,
                        iq_local_id: sr.iq_local_id,
                    };
                } else if crosses {
                    let (bm_lo, lo_bytes) =
                        load_unit::pure::build_scalar_line_bank_map(sr.vaddr, sr.size);
                    let hi_vaddr = (sr.vaddr & !0x3F).wrapping_add(64);
                    // Grill 2 carry-out latch (section 3.6):
                    // hi VA derives modulo 2^64; a carry out
                    // of the top line forces a hi fault born
                    // latched, mapped wrapped page or not.
                    let carry_out = (sr.vaddr & !0x3F).checked_add(64).is_none();
                    let hi_bytes = (sr.size as usize) - lo_bytes;
                    let (bm_hi, _) =
                        load_unit::pure::build_scalar_line_bank_map(hi_vaddr, hi_bytes as u8);

                    // Low line issues first (release call: 2 - 2 = 0, appends as link_head,
                    // §3.6 #2); high line held for next cycle (is_last_cflow).
                    self.sta_s0[lane] = StaPassLatch {
                        valid: true,
                        tid: sr.tid,
                        vsq_id: sr.vsq_id,
                        vsq_pos: sr.vsq_pos,
                        uop_idx: 0,
                        rob_idx: sr.rob_idx,
                        is_vec: false,
                        ordered: false,
                        ns_ls_elem: 2,
                        ps_ls_elem: 2,
                        is_release_call: true,
                        is_last_cflow: false,
                        cflow_idx: 0,
                        vaddr: sr.vaddr,
                        line_paddr: 0,
                        memory_type: MEM_TYPE_CACHEABLE,
                        nack: false,
                        tlb_sent: false,
                        tlb_hint: 0,
                        bank_map: bm_lo,
                        bank_to_reg: pure::build_scalar_bank_to_reg(sr.vaddr, lo_bytes, 0),
                        elem_set: [0; MAX_FLOW_NUM],
                        bank_to_elem: 0,
                        size: lo_bytes as u8,
                        cbo_class: sr.cbo_class,
                        is_sc: false,
                        is_atomic: false,
                        force_virt: sr.force_virt,
                        priv_mode: sr.priv_mode,
                        fault: FAULT_NONE,
                        fault_elem: 0,
                        first_elem: 0,
                        cluster_id: sr.cluster_id,
                        iq_local_id: sr.iq_local_id,
                    };
                    self.scalar_high_hold[lane] = StaPassLatch {
                        valid: true,
                        tid: sr.tid,
                        vsq_id: sr.vsq_id,
                        vsq_pos: sr.vsq_pos,
                        uop_idx: 0,
                        rob_idx: sr.rob_idx,
                        is_vec: false,
                        ordered: false,
                        ns_ls_elem: 2,
                        ps_ls_elem: 2,
                        is_release_call: false,
                        is_last_cflow: true,
                        cflow_idx: 0,
                        vaddr: hi_vaddr,
                        line_paddr: 0,
                        memory_type: MEM_TYPE_CACHEABLE,
                        nack: false,
                        tlb_sent: false,
                        tlb_hint: 0,
                        bank_map: bm_hi,
                        bank_to_reg: pure::build_scalar_bank_to_reg(hi_vaddr, hi_bytes, lo_bytes),
                        elem_set: [0; MAX_FLOW_NUM],
                        bank_to_elem: 0,
                        size: hi_bytes as u8,
                        cbo_class: sr.cbo_class,
                        is_sc: false,
                        is_atomic: false,
                        force_virt: sr.force_virt,
                        priv_mode: sr.priv_mode,
                        fault: if carry_out {
                            FaultInfo {
                                fault_valid: true,
                                fault_code: 7,
                                fault_addr: hi_vaddr,
                                fault_addr2: 0,
                                fault_inst: 0,
                            }
                        } else {
                            FAULT_NONE
                        },
                        fault_elem: 0,
                        first_elem: 0,
                        cluster_id: sr.cluster_id,
                        iq_local_id: sr.iq_local_id,
                    };
                } else {
                    let (bm, cnt_b) = load_unit::pure::build_scalar_line_bank_map(sr.vaddr, sr.size);
                    self.sta_s0[lane] = StaPassLatch {
                        valid: true,
                        tid: sr.tid,
                        vsq_id: sr.vsq_id,
                        vsq_pos: sr.vsq_pos,
                        uop_idx: 0,
                        rob_idx: sr.rob_idx,
                        is_vec: false,
                        ordered: false,
                        ns_ls_elem: 2,
                        ps_ls_elem: 1,
                        is_release_call: true,
                        is_last_cflow: true,
                        cflow_idx: 0,
                        vaddr: sr.vaddr,
                        line_paddr: 0,
                        memory_type: MEM_TYPE_CACHEABLE,
                        nack: false,
                        tlb_sent: false,
                        tlb_hint: 0,
                        bank_map: bm,
                        bank_to_reg: pure::build_scalar_bank_to_reg(sr.vaddr, cnt_b, 0),
                        elem_set: [0; MAX_FLOW_NUM],
                        bank_to_elem: 0,
                        size: sr.size,
                        cbo_class: sr.cbo_class,
                        is_sc: sr.is_sc,
                        is_atomic: sr.is_atomic,
                        force_virt: sr.force_virt,
                        priv_mode: sr.priv_mode,
                        fault: FAULT_NONE,
                        fault_elem: 0,
                        first_elem: 0,
                        cluster_id: sr.cluster_id,
                        iq_local_id: sr.iq_local_id,
                    };
                }
            }
            lane += 1;
        }
        if sc_used > 0 {
            let rem = self.scalar_sta_q_len.saturating_sub(sc_used);
            let mut qi = 0usize;
            while qi < rem {
                self.scalar_sta_q[qi] = self.scalar_sta_q[qi.wrapping_add(sc_used)];
                qi = qi.wrapping_add(1);
            }
            while qi < self.scalar_sta_q_len {
                self.scalar_sta_q[qi] = SCALAR_EXEC_STORE_ADDR_EMPTY;
                qi = qi.wrapping_add(1);
            }
            self.scalar_sta_q_len = rem;
        }

        // 6. STD / VStd intake (with cross-line scalar STD accept cap, §3.3 #1).
        let mut cross_line_accepted = false;
        if self.std_port1_defer.valid {
            self.std_port1_defer = EXEC_STORE_DATA_EMPTY;
            cross_line_accepted = true;
        }
        for sd in self.pending_std.drain() {
            if !sd.valid {
                continue;
            }
            if let Some(sq) = sq_opt {
                if sd.tid == sq.tid && sd.vsq_pos >= sq.vsq_snap_pos {
                    continue;
                }
            }
            if sd.is_vec {
                // Skip allocating VStd if this uop already completed vacuously (zero-participation).
                if self.zero_part_fired
                    && self.zero_part_event.tid == sd.tid
                    && self.zero_part_event.uop_id.entry_id == sd.vsq_id
                    && self.zero_part_event.uop_id.uop_idx == sd.uop_idx
                {
                    continue;
                }
                // Allocate or overwrite VStd record (§3.5 #1).
                let mut free_i = VSTD_CAP;
                let mut retired_i = VSTD_CAP;
                let mut i = 0;
                while i < VSTD_CAP {
                    let r = self.vstd[i];
                    if r.valid
                        && r.tid == sd.tid
                        && r.uop_id.entry_id == sd.vsq_id
                        && r.uop_id.uop_idx == sd.uop_idx
                        && r.vsq_pos == sd.vsq_pos
                    {
                        free_i = i;
                        break;
                    }
                    if !r.valid && free_i == VSTD_CAP {
                        free_i = i;
                    }
                    if r.valid && r.retired && retired_i == VSTD_CAP {
                        retired_i = i;
                    }
                    i += 1;
                }
                if free_i == VSTD_CAP {
                    free_i = retired_i;
                }
                assert!(free_i < VSTD_CAP, "StoreUnit: VStd table overflow");
                let old = self.vstd[free_i];
                let same_occupancy = old.valid && old.vsq_pos == sd.vsq_pos;
                self.vstd[free_i] = VstdRecord {
                    valid: true,
                    tid: sd.tid,
                    uop_id: UopId {
                        entry_id: sd.vsq_id,
                        uop_idx: sd.uop_idx,
                    },
                    vsq_pos: sd.vsq_pos,
                    vs_value: sd.vec_value,
                    // Set-only per occupancy: a re-triggered STD
                    // never resets delivered bits (section 3.5 #3).
                    delivered_mask: if same_occupancy {
                        old.delivered_mask
                    } else {
                        0
                    },
                    expected_mask: if same_occupancy {
                        old.expected_mask
                    } else {
                        0
                    },
                    sta_done: same_occupancy && old.sta_done,
                    reuse_bank_to_elem: if same_occupancy {
                        old.reuse_bank_to_elem
                    } else {
                        0
                    },
                    reuse_valid: same_occupancy && old.reuse_valid,
                    retired: same_occupancy && old.retired,
                };
            } else if sd.is_cross_line {
                if cross_line_accepted {
                    self.std_port1_defer = sd;
                } else {
                    cross_line_accepted = true;
                }
            }
        }

        // DEV-S5c skid consumption: the held exec becomes the
        // active plan in the same commit the previous plan
        // drains or is killed (back-to-back spacing equals the
        // cflow count); a zero-participation skid fires its
        // vacuous completion here, not at intake behind a plan.
        if self.vec_skid.valid && !(self.vec_active.valid && self.vec_cursor < self.vec_plan.count)
        {
            let vreq = self.vec_skid;
            self.vec_skid = VEC_EXEC_STORE_EMPTY;
            let vreq_killed = match sq_opt {
                Some(sq) => vreq.tid == sq.tid && vreq.vsq_pos >= sq.vsq_snap_pos,
                None => false,
            };
            if vreq.valid && !vreq_killed {
                let plan = load_unit::pure::coalesce_vec_flows(
                    vreq.vec_mode,
                    vreq.base_vaddr,
                    vreq.stride,
                    vreq.idx_operand,
                    vreq.vma_mask,
                    vreq.sew,
                    vreq.eew,
                    vreq.idx_eew,
                    vreq.nf,
                    vreq.vl,
                    vreq.vstart,
                    vreq.field_idx,
                    vreq.chunk_idx,
                    vreq.ordered,
                );
                if plan.count == 0 {
                    let uid = UopId {
                        entry_id: vreq.vsq_id,
                        uop_idx: vreq.uop_idx,
                    };
                    self.zero_part_fired = true;
                    self.zero_part_uop_id = uid;
                    self.zero_part_event = ZeroPartEvent {
                        valid: true,
                        tid: vreq.tid,
                        uop_id: uid,
                        vsq_pos: vreq.vsq_pos,
                        ns_ls_elem: vreq.ns_ls_elem,
                    };
                    let mut vi = 0usize;
                    while vi < VSTD_CAP {
                        let r = self.vstd[vi];
                        if r.valid
                            && r.tid == vreq.tid
                            && r.uop_id.entry_id == vreq.vsq_id
                            && r.uop_id.uop_idx == vreq.uop_idx
                        {
                            self.vstd[vi] = VSTD_RECORD_EMPTY;
                        }
                        vi = vi.wrapping_add(1);
                    }
                } else {
                    self.vec_plan = plan;
                    self.vec_active = vreq;
                    self.vec_cursor = 0;
                }
            }
        }

        // VStd free: STA done and every expected cflow
        // delivered (StoreUnit section 3.5 #3). A record whose
        // delivery never completes stays resident and visible,
        // never silently reclaimed at STA departure.
        let mut vi = 0usize;
        while vi < VSTD_CAP {
            let r = self.vstd[vi];
            if r.valid
                && !r.retired
                && r.sta_done
                && r.expected_mask != 0
                && (r.delivered_mask & r.expected_mask) == r.expected_mask
            {
                self.vstd[vi].retired = true;
            }
            vi = vi.wrapping_add(1);
        }

        let _ = MEM_TYPE_CACHEABLE;
    }
}
