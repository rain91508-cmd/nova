//! LSQv2_VectorLSQ — vector uop admission agent, contract validator, `flowNum`,
//! addressing-mode formulas, `fs_idx` dispatch latch, and per-uop `iq_idx` tracking
//! (`docs/spec/block/LSQv2_VectorLSQ_SubBlock_Spec.md`).

use crate::cl::lsq_v2::config::{MAX_DATA_UOPS, PARITY_VSTD_ENTRIES, VLOAD_PORTS};
use crate::cl::lsq_v2::lq_support::{self, EntryMask, ENTRY_MASK_EMPTY};
use crate::cl::lsq_v2::types::{self, UopId, VecLsqUop};
use ratchet::{cl_component, cl_impl, ClTrace, Pending, PendingBatch};

pub const VLSQ_FS_IDX_NONE: u32 = u32::MAX;

/// Per-uop `iq_idx` tracking entry (VectorLSQ §2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VecIqTrackEntry {
    pub valid: bool,
    pub is_load: bool,
    pub tid: usize,
    pub entry_id: u32,
    pub uop_idx: u8,
    pub rob_idx: u32,
    pub cluster_id: usize,
    pub iq_local_id: usize,
}

pub const VEC_IQ_TRACK_EMPTY: VecIqTrackEntry = VecIqTrackEntry {
    valid: false,
    is_load: false,
    tid: 0,
    entry_id: 0,
    uop_idx: 0,
    rob_idx: 0,
    cluster_id: 0,
    iq_local_id: 0,
};

/// Per-thread `fs_idx` dispatch latch for mid-spread vector load instructions (VectorLSQ §2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct FsIdxLatch {
    pub valid: bool,
    /// Sibling-0 `rob_idx`, the range-identity base (VectorLSQ §2):
    /// a sibling matches when `rob_idx == base + uop_idx` in
    /// `rob_id_w` ring arithmetic. No `pc` matching exists.
    pub rob_idx: u32,
    pub fs_idx: u32,
}

pub const FS_IDX_LATCH_EMPTY: FsIdxLatch = FsIdxLatch {
    valid: false,
    rob_idx: 0,
    fs_idx: VLSQ_FS_IDX_NONE,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VecAcceptUopReq {
    pub tid: usize,
    pub rob_idx: u32,
    pub is_load: bool,
    pub cluster_id: usize,
    pub iq_local_id: usize,
    pub uop: VecLsqUop,
    /// `fs_idx` returned by MergeBuffer `alloc_slot` on sibling-0 load accept.
    pub fs_idx: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VecAcceptUopResp {
    pub accepted: bool,
    pub entry_id: u32,
    pub fs_idx: u32,
    /// Segment field count `nf` (0..7) and 2-bit normalized `data_width_code` (LSQ-132/140).
    pub nf: u8,
    pub data_width_code: u8,
}

/// Event kinds for 4-bit `vstd_free_credits` ledger (`free + promised + occupied == 8`, LSQ-123/129/134/139).
pub const VSTD_EV_CLAIM_ORD: u8 = 0;       // Ordered field-0 dispatch claim (`nf + 1` credits -> promised)
pub const VSTD_EV_CLAIM_NORM: u8 = 1;      // Ordinary vector store dispatch claim (1 credit -> promised)
pub const VSTD_EV_OCCUPY: u8 = 2;          // Promised -> occupied (`cnt` credits)
pub const VSTD_EV_FREE_OCCUPIED: u8 = 3;   // Occupied -> free (`cnt` credits: drain/trap/vacuous/squash)
pub const VSTD_EV_FREE_PROMISED: u8 = 4;   // Promised -> free (`cnt` credits: squash/vacuous before occupy)
pub const VSTD_EV_REPLAY_TO_PROM: u8 = 5;  // Ordinary replay_free before vstd free: occupied -> promised
pub const VSTD_EV_REVOKE_ORD: u8 = 6;      // PSQ retreat revokes younger unbound ordered group (`nf + 1` -> free, sets ord_vstd_revoked)
pub const VSTD_EV_REACQ_ORD: u8 = 7;       // Atomic field-0 re-acquisition of revoked ordered group (`nf + 1` -> promised, clears ord_vstd_revoked)
pub const VSTD_EV_REVOKE_NORM_SWEEP: u8 = 8; // Retreat sweep revokes younger unbound ordinary promise (1 -> free, sets vstd_owed[tid][vsq_slot])
pub const VSTD_EV_REACQ_NORM_OWED: u8 = 9; // Joint reacquisition of owed ordinary store (1 -> promised, clears vstd_owed)
pub const VSTD_EV_CLEAR_OWED_KILL: u8 = 10; // Squash/invalidation clears vstd_owed (0 credit change)
/// LSQ-149 partial-squash sweep handling: `count != 0` means revoked ordered group G was killed (cancel sweep & clear ord_vstd_revoked);
/// `count == 0` means G survived a younger partial squash (keep sweep active clipped to surviving frontier, idempotent via vstd_owed).
pub const VSTD_EV_SQUASH_SWEEP_CLIP: u8 = 11;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VstdCreditEvent {
    pub kind: u8,
    pub tid: usize,
    pub vsq_slot: usize,
    pub count: u8,
    pub sweep_active: bool,
}

pub const VSTD_CREDIT_EVENT_EMPTY: VstdCreditEvent = VstdCreditEvent {
    kind: 0,
    tid: 0,
    vsq_slot: 0,
    count: 0,
    sweep_active: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VstdCreditLedgerState {
    pub free_credits: u8,
    pub promised_unbound: u8,
    pub occupied: u8,
    pub ord_vstd_revoked: bool,
    pub retreat_sweep_active: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VecFreeLoadReq {
    pub tid: usize,
    pub entry_id: u32,
    pub uop_idx: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VecStoreRelatchReq {
    pub tid: usize,
    pub entry_id: u32,
    pub uop_idx: u8,
    pub rob_idx: u32,
    pub cluster_id: usize,
    pub iq_local_id: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VecStoreDeliveryDoneReq {
    pub tid: usize,
    pub uop_id: UopId,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VecSquashReq {
    pub tid: usize,
    pub boundary_rob_idx: u32,
    pub include_inst: bool,
}

/// Pure `flowNum`, contract validator, and §3.4 addressing-mode formulas shared
/// with `LoadUnit` and `StoreUnit`.
#[ratchet::cl_pure]
pub mod pure {
    use crate::cl::lsq_v2::config::{MAX_FLOW_NUM, VLEN, VLENB};
        use crate::cl::lsq_v2::types::{
        VecLsqUop, VEC_MODE_INDEXED, VEC_MODE_SEGMENT, VEC_MODE_SEGMENT_INDEXED,
        VEC_MODE_SEGMENT_STRIDED, VEC_MODE_STRIDED, VEC_MODE_UNIT_STRIDE,
        VEC_MODE_UNIT_STRIDE_WHOLE,
    };

    /// Normalized data element width in bytes (VectorLSQ §2 / LSQ-52 / LSQ-140):
    /// indexed modes use `SEW / 8`; ordinary/strided/segment modes use `EEW / 8`.
    pub fn normalized_data_bytes(vec_mode: u8, eew: u8, sew: u8) -> u8 {
        let bits = if vec_mode == VEC_MODE_INDEXED || vec_mode == VEC_MODE_SEGMENT_INDEXED {
            sew
        } else {
            eew
        };
        let bytes = bits / 8;
        if bytes == 0 { 1 } else { bytes }
    }

    /// 2-bit `data_width_code` encoding: `0=1B, 1=2B, 2=4B, 3=8B` (LSQ-127/132/140).
    pub fn data_width_code(data_bytes: u8) -> u8 {
        match data_bytes {
            1 => 0,
            2 => 1,
            4 => 2,
            _ => 3,
        }
    }

    /// Static flow count `flowNum(vecMode, VLEN, EEW, SEW, nf)` (VectorLSQ §2).
    /// Note: for `UNIT_STRIDE` stores, `nsLsElem` reserves the cflow bound
    /// `ceil(VLENB / 64) + 1` (= 2 at VLEN=128) instead of the raw flow count.
    pub fn flow_num(vec_mode: u8, eew: u8, sew: u8, is_load: bool) -> u8 {
        assert!(
            eew == 8 || eew == 16 || eew == 32 || eew == 64,
            "VectorLSQ flow_num: invalid EEW"
        );
        assert!(
            sew == 8 || sew == 16 || sew == 32 || sew == 64,
            "VectorLSQ flow_num: invalid SEW"
        );
        if vec_mode == VEC_MODE_UNIT_STRIDE_WHOLE {
            assert!(is_load, "VectorLSQ: UNIT_STRIDE_WHOLE is load-only");
            assert!(eew == 64, "VectorLSQ: UNIT_STRIDE_WHOLE requires EEW == 64");
            return (VLENB / 8) as u8;
        }
        if vec_mode == VEC_MODE_UNIT_STRIDE && !is_load {
            let cflow_bound = ((VLENB + 63) / 64) + 1; // 2 at VLEN=128
            return cflow_bound as u8;
        }
        // DEV2-S8 / FC-1(a): VLEN/max(EEW,SEW). Widening
        // dest is SEW lanes (VLEN/SEW flows, EEW widened
        // per sext); narrowing VLEN/EEW flows each cover
        // EEW/SEW dest elements.
        let geom = if eew > sew { eew } else { sew };
        (VLEN / (geom as usize)) as u8
    }

    /// DEV2-S8 single conversion form: architectural
    /// EEW-unit count to internal SEW units. Exact when
    /// `eew >= sew` (scale by `eew / sew`); widening
    /// counts already stand in SEW units (identity).
    pub fn eew_count_to_sew(count: u16, eew: u8, sew: u8) -> u16 {
        if eew > sew {
            count.wrapping_mul((eew / sew) as u16)
        } else {
            count
        }
    }

    /// Inverse of `eew_count_to_sew` at the architectural
    /// boundary (MergeBuffer `vl_new` fire, section 3.4
    /// #6a): internal SEW count back to EEW units, once.
    pub fn sew_count_to_eew(count: u16, eew: u8, sew: u8) -> u16 {
        if eew > sew {
            count / ((eew / sew) as u16)
        } else {
            count
        }
    }

    /// Per-uop element flow count (used for §3.4 addressing regardless of store unit-stride credit bound).
    pub fn elem_flow_count(vec_mode: u8, eew: u8, sew: u8) -> usize {
        if vec_mode == VEC_MODE_UNIT_STRIDE_WHOLE {
            VLENB / 8
        } else {
            let geom = if eew > sew { eew } else { sew };
            VLEN / (geom as usize)
        }
    }

    /// Per-uop element flow count accounting for indexed `idx_eew > eew` sub-uop splitting.
    pub fn elem_flow_count_with_idx(vec_mode: u8, eew: u8, sew: u8, idx_eew: u8) -> usize {
        let base = elem_flow_count(vec_mode, eew, sew);
        if (vec_mode == VEC_MODE_INDEXED || vec_mode == VEC_MODE_SEGMENT_INDEXED)
            && idx_eew > eew
        {
            let idx_cnt = VLEN / (idx_eew as usize);
            if idx_cnt < base { idx_cnt } else { base }
        } else {
            base
        }
    }

    /// Static flow credit count for `VecLsqUop` (including indexed `idx_eew > eew` sub-uops).
    pub fn flow_num_with_idx(vec_mode: u8, eew: u8, sew: u8, idx_eew: u8, is_load: bool) -> u8 {
        if vec_mode == VEC_MODE_UNIT_STRIDE && !is_load {
            let cflow_bound = ((VLENB + 63) / 64) + 1; // 2 at VLEN=128
            return cflow_bound as u8;
        }
        elem_flow_count_with_idx(vec_mode, eew, sew, idx_eew) as u8
    }

    /// Enforce Block §3.5(a) #1–#4 and VectorLSQ §3.1 #1 contract assertions.
    pub fn validate_vec_uop(uop: VecLsqUop, is_load: bool) {
        assert!(uop.isvec, "VectorLSQ: non-vector uop passed to accept_vec_uop");
        let is_seg = uop.vec_mode == VEC_MODE_SEGMENT
            || uop.vec_mode == VEC_MODE_SEGMENT_STRIDED
            || uop.vec_mode == VEC_MODE_SEGMENT_INDEXED;
        if is_seg {
            assert!(
                uop.nf >= 1 && uop.nf <= 7,
                "VectorLSQ: segment mode requires nf in 1..=7 (nf=0 is non-segment)"
            );
        } else {
            assert!(uop.nf == 0, "VectorLSQ: non-segment mode requires nf == 0");
        }
        if uop.fof {
            assert!(
                is_load
                    && (uop.vec_mode == VEC_MODE_UNIT_STRIDE
                        || uop.vec_mode == VEC_MODE_SEGMENT),
                "VectorLSQ: fof pairs only with unit-stride load kinds"
            );
        }
        let expected_ns = flow_num_with_idx(uop.vec_mode, uop.eew, uop.sew, uop.idx_eew, is_load);
        assert!(
            uop.ns_ls_elem == expected_ns,
            "VectorLSQ: nsLsElem contract mismatch"
        );
        assert!(
            (uop.ns_ls_elem as usize) <= MAX_FLOW_NUM,
            "VectorLSQ: nsLsElem exceeds MaxFlowNum"
        );
        assert!(uop.vstart <= uop.vl, "VectorLSQ: vstart > vl");
        assert!((uop.vl as usize) <= VLEN, "VectorLSQ: vl > VLMAX");
    }

    /// Extract unsigned `idx_eew`-bit index element `e` from a 128-bit `idx_operand` slice.
    pub fn extract_index_elem(idx_operand: u128, e: usize, idx_eew: u8) -> u64 {
        let shift = e * (idx_eew as usize);
        assert!(shift < 128, "VectorLSQ: index element shift out of 128-bit operand");
        let mask = if idx_eew == 64 {
            u64::MAX
        } else {
            1u64.wrapping_shl(idx_eew as u32).wrapping_sub(1)
        };
        (idx_operand.wrapping_shr(shift as u32) as u64) & mask
    }

    /// VectorLSQ §3.4 addressing-mode formula: compute virtual address of flow `e`
    /// within this uop's chunk (`e ∈ [0, elem_flow_count)`).
    pub fn compute_flow_vaddr(
        vec_mode: u8,
        base_vaddr: u64,
        stride: i64,
        idx_operand: u128,
        eew: u8,
        sew: u8,
        idx_eew: u8,
        nf: u8,
        field_idx: u8,
        chunk_idx: u8,
        e: usize,
    ) -> u64 {
        let fcnt = elem_flow_count_with_idx(vec_mode, eew, sew, idx_eew);
        let chunk_base = (chunk_idx as usize).wrapping_mul(fcnt);
        let global_e = chunk_base.wrapping_add(e);
        let eew_bytes = (eew as u64) / 8;
        let fields = (nf as u64) + 1;
        match vec_mode {
            VEC_MODE_UNIT_STRIDE => {
                base_vaddr.wrapping_add((global_e as u64).wrapping_mul(eew_bytes))
            }
            VEC_MODE_UNIT_STRIDE_WHOLE => {
                let global_slice = (chunk_idx as u64) * ((VLENB / 8) as u64) + (e as u64);
                base_vaddr.wrapping_add(global_slice.wrapping_mul(8))
            }
            VEC_MODE_STRIDED => {
                let off = (global_e as i64).wrapping_mul(stride) as u64;
                base_vaddr.wrapping_add(off)
            }
            VEC_MODE_INDEXED => {
                let idx_per_reg = VLEN / (idx_eew as usize);
                let idx_lane = (chunk_base % idx_per_reg).wrapping_add(e);
                let idx_off = extract_index_elem(idx_operand, idx_lane, idx_eew);
                base_vaddr.wrapping_add(idx_off)
            }
            VEC_MODE_SEGMENT => {
                let elem_off = (global_e as u64)
                    .wrapping_mul(fields)
                    .wrapping_add(field_idx as u64);
                base_vaddr.wrapping_add(elem_off.wrapping_mul(eew_bytes))
            }
            VEC_MODE_SEGMENT_STRIDED => {
                let base_off = (global_e as i64).wrapping_mul(stride) as u64;
                let fld_off = (field_idx as u64).wrapping_mul(eew_bytes);
                base_vaddr.wrapping_add(base_off).wrapping_add(fld_off)
            }
            VEC_MODE_SEGMENT_INDEXED => {
                let idx_per_reg = VLEN / (idx_eew as usize);
                let idx_lane = (chunk_base % idx_per_reg).wrapping_add(e);
                let idx_off = extract_index_elem(idx_operand, idx_lane, idx_eew);
                let fld_off = (field_idx as u64).wrapping_mul(eew_bytes);
                base_vaddr.wrapping_add(idx_off).wrapping_add(fld_off)
            }
            _ => panic!("VectorLSQ: unknown vecMode"),
        }
    }
}

/// VectorLSQ component: tracks per-uop `iq_idx` latches and per-thread `fs_idx` dispatch latch.
/// `TRACK_CAP` is `VLQ_SZ + VSQ_SZ`.
#[cl_component]
pub struct VectorLsqCL<const TRACK_CAP: usize = 56, const NT: usize = 1> {
    #[state(default = [VEC_IQ_TRACK_EMPTY; TRACK_CAP])]
    pub iq_track: [VecIqTrackEntry; TRACK_CAP],
    #[state(default = [FS_IDX_LATCH_EMPTY; NT])]
    pub fs_latch: [FsIdxLatch; NT],

    // 4-bit shared vstd_free_credits ledger (LSQ-123/129/134/139/144): free + promised + occupied == 8.
    #[state(default = PARITY_VSTD_ENTRIES as u8)]
    pub vstd_free_credits: u8,
    #[state(default = 0)]
    pub vstd_promised_unbound: u8,
    #[state(default = 0)]
    pub vstd_occupied: u8,
    #[state(default = [false; NT])]
    pub ord_vstd_revoked: [bool; NT],
    #[state(default = [false; NT])]
    pub retreat_sweep_active: [bool; NT],
    /// Per-thread 1b/VSQ-slot current `vstd_owed` debt bitmap (LSQ-129/134).
    #[state(default = [ENTRY_MASK_EMPTY; NT])]
    pub vstd_owed: [EntryMask; NT],

    #[pending]
    pending_accept: PendingBatch<VecAcceptUopReq, 4>,
    #[pending]
    pending_vstd_ev: PendingBatch<VstdCreditEvent, 8>,
    #[pending]
    pending_free_load: PendingBatch<VecFreeLoadReq, 4>,
    #[pending]
    pending_relatch_store: PendingBatch<VecStoreRelatchReq, 4>,
    #[pending]
    pending_delivery_done: PendingBatch<VecStoreDeliveryDoneReq, 4>,
    #[pending]
    pending_squash: Pending<VecSquashReq>,

    pub rob_id_w: u32,
}

impl<const TRACK_CAP: usize, const NT: usize> VectorLsqCL<TRACK_CAP, NT> {
    pub fn construct(rob_id_w: u32) -> Self {
        Self::cl_new(rob_id_w)
    }
}

#[cl_impl]
impl<const TRACK_CAP: usize, const NT: usize> VectorLsqCL<TRACK_CAP, NT> {
    /// Dispatch accept: validates Block §3.5(a) contract, resolves/latches `fs_idx`,
    /// and buffers the `iq_idx` tracking entry (VectorLSQ §3.1).
    #[callee]
    pub fn accept_vec_uop(&mut self, req: VecAcceptUopReq) -> VecAcceptUopResp {
        assert!(req.tid < NT, "VectorLSQ::accept_vec_uop tid out of range");
        // Defense of the §1.1 bound at the callee: at most
        // VLoadPorts accepts per cycle, load and store shared.
        // Dispatch enforces the budget at the producer; a second
        // accept in one cycle is a producer protocol error, named
        // here instead of overflowing pending_accept downstream.
        assert!(
            self.pending_accept.len() < VLOAD_PORTS,
            "VectorLSQ::accept_vec_uop over VLoadPorts per cycle (shared vec load+store accept budget)"
        );
        pure::validate_vec_uop(req.uop, req.is_load);

        let resolved_fs_idx = if req.is_load {
            if req.uop.uop_idx == 0 {
                req.fs_idx
            } else {
                let mut same_cycle_fs = VLSQ_FS_IDX_NONE;
                for pa in self.pending_accept.iter() {
                    if pa.is_load
                        && pa.tid == req.tid
                        && pa.uop.uop_idx == 0
                        && req.rob_idx
                            == types::pure::age_key(
                                pa.rob_idx as u64 + req.uop.uop_idx as u64,
                                self.rob_id_w,
                            )
                    {
                        same_cycle_fs = pa.fs_idx;
                    }
                }
                if same_cycle_fs != VLSQ_FS_IDX_NONE {
                    same_cycle_fs
                } else {
                    let l = self.fs_latch[req.tid];
                    assert!(
                        l.valid
                            && req.rob_idx
                                == types::pure::age_key(
                                    l.rob_idx as u64 + req.uop.uop_idx as u64,
                                    self.rob_id_w,
                                ),
                        "VectorLSQ: uop_idx > 0 load accept with no matching fs_idx dispatch latch"
                    );
                    l.fs_idx
                }
            }
        } else {
            VLSQ_FS_IDX_NONE
        };

        let mut latched_req = req;
        latched_req.fs_idx = resolved_fs_idx;
        self.pending_accept.push(latched_req);

        let db = pure::normalized_data_bytes(req.uop.vec_mode, req.uop.eew, req.uop.sew);
        assert!(
            (req.uop.nf as usize) + 1 <= MAX_DATA_UOPS,
            "VectorLSQ: segment field count exceeds MAX_DATA_UOPS (8)"
        );
        VecAcceptUopResp {
            accepted: true,
            entry_id: req.uop.entry_id,
            fs_idx: resolved_fs_idx,
            nf: req.uop.nf,
            data_width_code: pure::data_width_code(db),
        }
    }

    #[callee]
    pub fn free_load_on_exec(&mut self, req: VecFreeLoadReq) {
        assert!(req.tid < NT, "VectorLSQ::free_load_on_exec tid out of range");
        self.pending_free_load.push(req);
    }

    #[callee]
    pub fn relatch_store_on_reissue(&mut self, req: VecStoreRelatchReq) {
        assert!(req.tid < NT, "VectorLSQ::relatch_store_on_reissue tid out of range");
        self.pending_relatch_store.push(req);
    }

    #[callee]
    pub fn set_store_delivery_done(&mut self, req: VecStoreDeliveryDoneReq) {
        assert!(req.tid < NT, "VectorLSQ::set_store_delivery_done tid out of range");
        self.pending_delivery_done.push(req);
    }

    /// Dispatch gate for younger same-thread vector stores (LSQ-139, LSQ-144):
    /// blocks while `retreat_sweep_active[tid]` or `ord_vstd_revoked[tid]` stands,
    /// leaving scalar, older work, and other threads unblocked.
    #[callee]
    pub fn can_dispatch_vec_store(&self, req: (usize, bool, u8)) -> bool {
        let (tid, is_ordered_field0, nf) = req;
        assert!(tid < NT, "VectorLSQ::can_dispatch_vec_store tid OOB");
        if self.retreat_sweep_active[tid] || self.ord_vstd_revoked[tid] {
            return false;
        }
        let need = if is_ordered_field0 { nf.wrapping_add(1) } else { 1 };
        self.vstd_free_credits >= need
    }

    #[callee]
    pub fn submit_vstd_credit_event(&mut self, ev: VstdCreditEvent) {
        assert!(ev.tid < NT, "VectorLSQ::submit_vstd_credit_event tid OOB");
        self.pending_vstd_ev.push(ev);
    }

    #[callee]
    pub fn set_retreat_sweep_active(&mut self, req: (usize, bool)) {
        let (tid, active) = req;
        assert!(tid < NT, "VectorLSQ::set_retreat_sweep_active tid OOB");
        self.pending_vstd_ev.push(VstdCreditEvent {
            kind: VSTD_EV_CLEAR_OWED_KILL,
            tid,
            vsq_slot: usize::MAX,
            count: 0,
            sweep_active: active,
        });
    }

    #[callee]
    pub fn read_vstd_ledger(&self, tid: usize) -> VstdCreditLedgerState {
        assert!(tid < NT, "VectorLSQ::read_vstd_ledger tid OOB");
        VstdCreditLedgerState {
            free_credits: self.vstd_free_credits,
            promised_unbound: self.vstd_promised_unbound,
            occupied: self.vstd_occupied,
            ord_vstd_revoked: self.ord_vstd_revoked[tid],
            retreat_sweep_active: self.retreat_sweep_active[tid],
        }
    }

    #[callee]
    pub fn is_vstd_owed(&self, req: (usize, usize)) -> bool {
        let (tid, vsq_slot) = req;
        assert!(tid < NT, "VectorLSQ::is_vstd_owed tid OOB");
        vsq_slot < 128 && lq_support::pure::mask_get(self.vstd_owed[tid], vsq_slot)
    }

    #[callee]
    pub fn squash(&mut self, req: VecSquashReq) {
        assert!(req.tid < NT, "VectorLSQ::squash tid out of range");
        self.pending_squash.set(req);
    }

    #[callee]
    pub fn live_track_count(&self) -> usize {
        let mut cnt = 0;
        let mut i = 0;
        while i < TRACK_CAP {
            if self.iq_track[i].valid {
                cnt += 1;
            }
            i += 1;
        }
        cnt
    }

    #[commit]
    pub fn commit_state(&mut self) {
        // 1. Squash drops latched iq_idx tracking entries in flushed instruction range (§3.5).
        if let Some(sq) = self.pending_squash.try_consume() {
            let mut i = 0;
            while i < TRACK_CAP {
                let e = self.iq_track[i];
                if e.valid && e.tid == sq.tid {
                    let killed = if sq.include_inst {
                        types::pure::is_not_before(e.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    } else {
                        types::pure::is_after(e.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                    };
                    if killed {
                        self.iq_track[i].valid = false;
                    }
                }
                i += 1;
            }
            let l = self.fs_latch[sq.tid];
            if l.valid {
                let killed = if sq.include_inst {
                    types::pure::is_not_before(l.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                } else {
                    types::pure::is_after(l.rob_idx, sq.boundary_rob_idx, self.rob_id_w)
                };
                if killed {
                    self.fs_latch[sq.tid] = FS_IDX_LATCH_EMPTY;
                }
            }
            // LSQ-144/149: cancel active retreat sweep on squash when no revoked ordered group G
            // is standing; when ord_vstd_revoked stands, VSTD_EV_SQUASH_SWEEP_CLIP governs
            // whether G died (cancel) or survived a younger partial squash (clip & hold).
            if !self.ord_vstd_revoked[sq.tid] {
                self.retreat_sweep_active[sq.tid] = false;
            }
        }

        // 2. Load free-at-accept edges (§3.2 #4).
        for fl in self.pending_free_load.drain() {
            let mut i = 0;
            while i < TRACK_CAP {
                let e = self.iq_track[i];
                if e.valid
                    && e.is_load
                    && e.tid == fl.tid
                    && e.entry_id == fl.entry_id
                    && e.uop_idx == fl.uop_idx
                {
                    self.iq_track[i].valid = false;
                    break;
                }
                i += 1;
            }
        }

        // 3. Store delivery-done free edges (§3.3 #3).
        for dd in self.pending_delivery_done.drain() {
            let mut i = 0;
            while i < TRACK_CAP {
                let e = self.iq_track[i];
                if e.valid
                    && !e.is_load
                    && e.tid == dd.tid
                    && e.entry_id == dd.uop_id.entry_id
                    && e.uop_idx == dd.uop_id.uop_idx
                {
                    self.iq_track[i].valid = false;
                    break;
                }
                i += 1;
            }
        }

        // 4. Replayed store re-latch (§1.1).
        for rl in self.pending_relatch_store.drain() {
            let mut slot = TRACK_CAP;
            let mut i = 0;
            while i < TRACK_CAP {
                let e = self.iq_track[i];
                if e.valid
                    && !e.is_load
                    && e.tid == rl.tid
                    && e.entry_id == rl.entry_id
                    && e.uop_idx == rl.uop_idx
                {
                    slot = i;
                    break;
                } else if !e.valid && slot == TRACK_CAP {
                    slot = i;
                }
                i += 1;
            }
            assert!(slot < TRACK_CAP, "VectorLSQ: iq_track overflow on relatch");
            self.iq_track[slot] = VecIqTrackEntry {
                valid: true,
                is_load: false,
                tid: rl.tid,
                entry_id: rl.entry_id,
                uop_idx: rl.uop_idx,
                rob_idx: rl.rob_idx,
                cluster_id: rl.cluster_id,
                iq_local_id: rl.iq_local_id,
            };
        }

        // 5. New dispatch accept (§3.1 #3).
        for acc in self.pending_accept.drain() {
            if acc.is_load && acc.uop.uop_idx == 0 {
                self.fs_latch[acc.tid] = FsIdxLatch {
                    valid: true,
                    rob_idx: acc.rob_idx,
                    fs_idx: acc.fs_idx,
                };
            }
            let mut slot = TRACK_CAP;
            let mut i = 0;
            while i < TRACK_CAP {
                if !self.iq_track[i].valid {
                    slot = i;
                    break;
                }
                i += 1;
            }
            assert!(slot < TRACK_CAP, "VectorLSQ: iq_track overflow on accept");
            self.iq_track[slot] = VecIqTrackEntry {
                valid: true,
                is_load: acc.is_load,
                tid: acc.tid,
                entry_id: acc.uop.entry_id,
                uop_idx: acc.uop.uop_idx,
                rob_idx: acc.rob_idx,
                cluster_id: acc.cluster_id,
                iq_local_id: acc.iq_local_id,
            };
        }

        // 6. VStd 4-bit credit ledger & vstd_owed (same-edge order: kill > old-owner > new claims, LSQ-123/129/134/139/144).
        let mut evs = [VSTD_CREDIT_EVENT_EMPTY; 8];
        let mut ev_len = 0usize;
        for ev in self.pending_vstd_ev.drain() {
            if ev_len < 8 {
                evs[ev_len] = ev;
                ev_len += 1;
            }
        }
        // Pass A: kills & frees & sweep-active updates
        let mut ei = 0usize;
        while ei < ev_len {
            let ev = evs[ei];
            if ev.kind == VSTD_EV_CLEAR_OWED_KILL {
                if ev.vsq_slot == usize::MAX {
                    self.retreat_sweep_active[ev.tid] = ev.sweep_active;
                } else if ev.vsq_slot < 128 {
                    self.vstd_owed[ev.tid] = lq_support::pure::mask_clear(self.vstd_owed[ev.tid], ev.vsq_slot);
                }
            } else if ev.kind == VSTD_EV_FREE_OCCUPIED {
                let c = ev.count.min(self.vstd_occupied);
                self.vstd_occupied -= c;
                self.vstd_free_credits += c;
            } else if ev.kind == VSTD_EV_FREE_PROMISED {
                if ev.vsq_slot < 128 && lq_support::pure::mask_get(self.vstd_owed[ev.tid], ev.vsq_slot) {
                    // Idempotent LSQ-149: already refunded during sweep -> clear debt bit, 0 credit change.
                    self.vstd_owed[ev.tid] = lq_support::pure::mask_clear(self.vstd_owed[ev.tid], ev.vsq_slot);
                } else {
                    let c = ev.count.min(self.vstd_promised_unbound);
                    self.vstd_promised_unbound -= c;
                    self.vstd_free_credits += c;
                }
            } else if ev.kind == VSTD_EV_SQUASH_SWEEP_CLIP {
                if ev.count != 0 {
                    // Revoked ordered group G killed by squash: cancel sweep & clear ord_vstd_revoked (0 refund for G).
                    self.retreat_sweep_active[ev.tid] = false;
                    self.ord_vstd_revoked[ev.tid] = false;
                } else {
                    // Younger partial squash while G survives: keep sweep active clipped to surviving frontier.
                    self.retreat_sweep_active[ev.tid] = ev.sweep_active;
                }
            }
            ei += 1;
        }
        // Pass B: old-owner transitions (occupy, replay_to_promised, revocations)
        ei = 0;
        while ei < ev_len {
            let ev = evs[ei];
            if ev.kind == VSTD_EV_OCCUPY {
                let c = ev.count.min(self.vstd_promised_unbound);
                self.vstd_promised_unbound -= c;
                self.vstd_occupied += c;
            } else if ev.kind == VSTD_EV_REPLAY_TO_PROM {
                let c = ev.count.min(self.vstd_occupied);
                self.vstd_occupied -= c;
                self.vstd_promised_unbound += c;
            } else if ev.kind == VSTD_EV_REVOKE_ORD {
                if !self.ord_vstd_revoked[ev.tid] {
                    let c = ev.count.min(self.vstd_promised_unbound);
                    self.vstd_promised_unbound -= c;
                    self.vstd_free_credits += c;
                    self.ord_vstd_revoked[ev.tid] = true;
                }
            } else if ev.kind == VSTD_EV_REVOKE_NORM_SWEEP {
                if ev.vsq_slot < 128 && !lq_support::pure::mask_get(self.vstd_owed[ev.tid], ev.vsq_slot) {
                    let c = 1u8.min(self.vstd_promised_unbound);
                    self.vstd_promised_unbound -= c;
                    self.vstd_free_credits += c;
                    self.vstd_owed[ev.tid] = lq_support::pure::mask_set(self.vstd_owed[ev.tid], ev.vsq_slot);
                }
                self.retreat_sweep_active[ev.tid] = ev.sweep_active;
            }
            ei += 1;
        }
        // Pass C: re-acquisitions (ahead of new dispatch claims)
        ei = 0;
        while ei < ev_len {
            let ev = evs[ei];
            if ev.kind == VSTD_EV_REACQ_ORD {
                if self.ord_vstd_revoked[ev.tid] && self.vstd_free_credits >= ev.count {
                    self.vstd_free_credits -= ev.count;
                    self.vstd_promised_unbound += ev.count;
                    self.ord_vstd_revoked[ev.tid] = false;
                }
            } else if ev.kind == VSTD_EV_REACQ_NORM_OWED {
                if ev.vsq_slot < 128
                    && lq_support::pure::mask_get(self.vstd_owed[ev.tid], ev.vsq_slot)
                    && self.vstd_free_credits >= 1
                {
                    self.vstd_free_credits -= 1;
                    self.vstd_promised_unbound += 1;
                    self.vstd_owed[ev.tid] = lq_support::pure::mask_clear(self.vstd_owed[ev.tid], ev.vsq_slot);
                }
            }
            ei += 1;
        }
        // Pass D: new dispatch claims
        ei = 0;
        while ei < ev_len {
            let ev = evs[ei];
            if ev.kind == VSTD_EV_CLAIM_ORD || ev.kind == VSTD_EV_CLAIM_NORM {
                let need = if ev.kind == VSTD_EV_CLAIM_ORD { ev.count } else { 1 };
                if !self.retreat_sweep_active[ev.tid]
                    && !self.ord_vstd_revoked[ev.tid]
                    && self.vstd_free_credits >= need
                {
                    self.vstd_free_credits -= need;
                    self.vstd_promised_unbound += need;
                }
            }
            ei += 1;
        }
        assert_eq!(
            self.vstd_free_credits as usize + self.vstd_promised_unbound as usize + self.vstd_occupied as usize,
            PARITY_VSTD_ENTRIES,
            "VectorLSQ: vstd_free_credits conservation invariant violated"
        );
    }
}
