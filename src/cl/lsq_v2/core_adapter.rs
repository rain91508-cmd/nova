//! LSQv2 Core Integration Adapter (`LsqV2CoreBridgeCL` + `LsqV2Core`).
//!
//! Instantiates the `LsqV2Minimal` subsystem (`vlq`, `vsq`,
//! `store_set`, `rar`, `raw`, `lrq`, `psq`, `merge_buffer`, `vector_lsq`,
//! `load_unit`, `store_unit`, `parent`) alongside
//! `LsqV2CoreBridgeCL`, exposing the frozen `IEW` / `O3Core` / `O3Cpu` /
//! `O3CoreBareMetalTb` ports (`LSQInsertLoadReq`, `LSQInsertStoreReq`,
//! `LSQExecLoadReq`, `LSQExecStoreReq`, `SQSetStoreDataReq`, `TranslateReq` /
//! `TranslateResult`, E3 `LoadToDCacheReq` / `StoreToDCacheReq`,
//! `LSQExecuteRespBundle`, `IEWCommitLsqSquash`, and E1 `snoop_inv`).
//!
//! Phase 4 (`LSQ-5`): All scalar AND vector memory operations execute through
//! `LsqV2Subsystem`. `LsqV2CoreBridgeCL` acts purely as a thin protocol/ID
//! adapter between Nova's frozen core ports and `LsqV2ParentCL`.

use crate::cl::lsq_v2::config::{
    LOAD_INSERT_PORTS, LOAD_PORTS, PARITY_LRQ_SIZE, PARITY_MERGE_BUFFER_SIZE, PARITY_ORB_SIZE,
    PARITY_PSQ_SIZE, PARITY_RAR_SIZE, PARITY_RAW_SIZE, PARITY_VLQ_SIZE, PARITY_VSQ_SIZE, ROB_ID_W,
    STORE_INSERT_PORTS,
};
use crate::cl::lsq_v2::load_unit::{
    LoadPaReq, LoadPaResp, LoadUnitCL, ScalarExecLoadReq, VecExecLoadReq, LOAD_PA_REQ_EMPTY,
    SCALAR_EXEC_LOAD_EMPTY, VEC_EXEC_LOAD_EMPTY,
};
use crate::cl::lsq_v2::merge_buffer::{
    MbCreateVecLoadOut, MbVrfWriteBatch, MB_CREATE_VEC_LOAD_EMPTY, MB_IDX_NONE,
};
use crate::cl::lsq_v2::parent::{
    LsqV2ParentCL, LsqV2Subsystem, PairedNeighbourSinkCL, ParentCommitLoadsReq,
    ParentCommitStoresReq,
    ParentBcContribution, ParentInsertLoadReq, ParentInsertStoreReq, ParentScalarRespOut,
    ParentSquashReq,
    ParentViolationSignal, ParentWakeupOut, PARENT_SCALAR_RESP_EMPTY, PARENT_VIOLATION_EMPTY,
    PARENT_WAKEUP_EMPTY,
    WAKE_EARLY, WAKE_NACK,
};
use crate::cl::lsq_v2::psq::{
    PhysicalStoreQueueCL, PsqAsyncFaultOut, PsqDcacheRespIn, PsqDrainPaReq, PsqUopKey,
    PSQ_ASYNC_FAULT_EMPTY, PSQ_DRAIN_PA_REQ_EMPTY,
};
use crate::cl::lsq_v2::store_unit::{
    ExecStoreDataReq, ScalarExecStoreAddrReq, StoreUnitCL, VecExecStoreReq,
    EXEC_STORE_DATA_EMPTY, SCALAR_EXEC_STORE_ADDR_EMPTY, VEC_EXEC_STORE_EMPTY,
};
use crate::cl::lsq_v2::types::{
    self, DtlbTranslateReq, DtlbTranslateResult, VecLsqUop, CFLOW_BEAT_EMPTY,
    DTLB_TRANSLATE_REQ_EMPTY, VEC_LSQ_UOP_EMPTY,
};
use crate::cl::lsq_v2::vsq::{VirtualStoreQueueCL, VsqEntry, VsqEntryRef, VsqHeldDests};
use crate::cl::mem_iq::{MEM_LANES, MEM_LANE_VECTOR_LOAD, MEM_LANE_VECTOR_STORE};
use crate::cl::params::{CACHE_BLK_SIZE, MAX_DEST_REGS, MAX_THREADS};
use crate::cl::pl2_cache::{OrderDone, OrderReq, ORDER_CLASS_CACHEABLE, ORDER_CLASS_IO, ORDER_CLASS_NC};
use crate::cl::types::{
    EvictNotify, FUEarlyCompleteMsg, FaultInfo, IEWCommitLsqSquash, LQCommitLoadsReq,
    LSQExecLoadReq, LSQExecStoreReq, LSQExecVecLoadReq, LSQExecVecStoreReq, LSQExecuteRespBundle,
    LSQInsertLoadReq, LSQInsertStoreReq, LSQSquashReq, LoadDCacheResp, LoadToDCacheReq,
    LsqBackwardContrib,
    SQCommitStoresReq, SQSetStoreDataReq, SQStoreCompleteReq, StoreToDCacheReq, TranslateReq,
    TranslateResult, VMContext, CBO_NONE, FAULT_NONE, IEW_CMT_LSQ_SQ_EMPTY,
};
use ratchet::{
    bind, cl_component, cl_impl, Caller, ClTrace, CompHandle, Next, Pending, PendingBatch,
    ProbeVal, Sim,
};

pub const CORE_LQ_SZ: usize = PARITY_VLQ_SIZE; // 120
pub const CORE_SQ_SZ: usize = PARITY_VSQ_SIZE; // 128
pub const CORE_TRACK_CAP: usize = CORE_LQ_SZ + CORE_SQ_SZ; // 248
const V2_TAG_BIT: usize = 1usize << 15;
const V2_DC_IDX_BIT: usize = 1usize << 15;

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct CoreLqEntry {
    valid: bool,
    tid: usize,
    seqnum: ProbeVal<u64>,
    alloc_no: i64,
    rob_idx: usize,
    rob_gen: u8,
    sre_id: i8,
    pc: u64,
    dest_phys_reg: usize,
    dest_valid: bool,
    mem_size: u8,
    is_signed: bool,
    is_lr: bool,
    is_atomic: bool,
    is_acquire: bool,
    strictly_ordered: bool,
    amo_sq_idx: usize,
    has_amo_sq: bool,
    force_virt: bool,
    load_execute: bool,
    sq_snap: u64,

    // Core/LSQv2 protocol mapping state
    exec_received: bool,
    is_vec: bool,
    cluster_id: usize,
    iq_local_id: usize,
    completed: bool,

    // LSQv2 subsystem handle & launch latches
    v2_lq_idx: u32,
    v2_lq_pos: u64,
    v2_rob_idx: u32,
    v2_sq_snap_pos: u64,
    v2_sc_exec_pending: bool,
    v2_sc_exec_sent: bool,
    v2_sc_exec_req: ScalarExecLoadReq,
    vec_uop: VecLsqUop,
    sib_total: u8,
    v2_exec_pending: bool,
    v2_exec_sent: bool,
    v2_exec_req: VecExecLoadReq,
    vec_accum: u128,
}

const CORE_LQ_EMPTY: CoreLqEntry = CoreLqEntry {
    valid: false,
    tid: 0,
    seqnum: ProbeVal::new(0),
    alloc_no: 0,
    rob_idx: 0,
    rob_gen: 0,
    sre_id: -1,
    pc: 0,
    dest_phys_reg: 0,
    dest_valid: false,
    mem_size: 0,
    is_signed: false,
    is_lr: false,
    is_atomic: false,
    is_acquire: false,
    strictly_ordered: false,
    amo_sq_idx: 0,
    has_amo_sq: false,
    force_virt: false,
    load_execute: false,
    sq_snap: 0,
    exec_received: false,
    is_vec: false,
    cluster_id: 0,
    iq_local_id: 0,
    completed: false,
    v2_lq_idx: 0,
    v2_lq_pos: 0,
    v2_rob_idx: 0,
    v2_sq_snap_pos: 0,
    v2_sc_exec_pending: false,
    v2_sc_exec_sent: false,
    v2_sc_exec_req: SCALAR_EXEC_LOAD_EMPTY,
    vec_uop: VEC_LSQ_UOP_EMPTY,
    sib_total: 1,
    v2_exec_pending: false,
    v2_exec_sent: false,
    v2_exec_req: VEC_EXEC_LOAD_EMPTY,
    vec_accum: 0,
};

#[derive(Clone, Copy, Debug, ClTrace)]
pub struct CoreSqEntry {
    valid: bool,
    tid: usize,
    seqnum: ProbeVal<u64>,
    alloc_no: i64,
    sq_alloc: u64,
    rob_idx: usize,
    rob_gen: u8,
    pc: u64,
    dest_phys_reg: usize,
    dest_valid: bool,
    mem_size: u8,
    is_atomic: bool,
    is_sc: bool,
    is_release: bool,
    is_acquire: bool,
    /// Dispatch load-allocation frontier (VSQ section
    /// 3.6 rule 7), captured at insert commit.
    v2_lq_snap_pos: u64,
    barrier: bool,
    is_fence_store: bool,
    order_cut_sent: bool,
    cache_maintenance: bool,
    cbo_type: u8,
    amo_op: u8,
    force_virt: bool,

    // Core/LSQv2 protocol mapping state
    exec_received: bool,
    is_vec: bool,
    cluster_id: usize,
    iq_local_id: usize,
    fault_info: FaultInfo,
    data_valid: bool,
    sta_resp_rcvd: bool,
    non_spec_pending: bool,
    non_spec_sent: bool,
    sc_resolved: bool,
    exec_resp_sent: bool,
    can_wb: bool,
    drain_completed: bool,

    // LSQv2 subsystem handle & launch latches
    v2_vsq_id: u32,
    v2_vsq_pos: u64,
    v2_rob_idx: u32,
    vec_uop: VecLsqUop,
    v2_cmt_sent: bool,
    v2_sta_pending: bool,
    v2_sta_sent: bool,
    v2_sta_req: ScalarExecStoreAddrReq,
    v2_std_pending: bool,
    v2_std_sent: bool,
    v2_std_req: ExecStoreDataReq,
    v2_exec_pending: bool,
    v2_exec_sent: bool,
    v2_exec_req: VecExecStoreReq,
}

const CORE_SQ_EMPTY: CoreSqEntry = CoreSqEntry {
    valid: false,
    tid: 0,
    seqnum: ProbeVal::new(0),
    alloc_no: 0,
    sq_alloc: 0,
    rob_idx: 0,
    rob_gen: 0,
    pc: 0,
    dest_phys_reg: 0,
    dest_valid: false,
    mem_size: 0,
    is_atomic: false,
    is_sc: false,
    is_release: false,
    is_acquire: false,
    v2_lq_snap_pos: 0,
    barrier: false,
    is_fence_store: false,
    order_cut_sent: false,
    cache_maintenance: false,
    cbo_type: CBO_NONE,
    amo_op: 0,
    force_virt: false,
    exec_received: false,
    is_vec: false,
    cluster_id: 0,
    iq_local_id: 0,
    fault_info: FAULT_NONE,
    data_valid: false,
    sta_resp_rcvd: false,
    non_spec_pending: false,
    non_spec_sent: false,
    sc_resolved: false,
    exec_resp_sent: false,
    can_wb: false,
    drain_completed: false,
    v2_vsq_id: 0,
    v2_vsq_pos: 0,
    v2_rob_idx: 0,
    vec_uop: VEC_LSQ_UOP_EMPTY,
    v2_cmt_sent: false,
    v2_sta_pending: false,
    v2_sta_sent: false,
    v2_sta_req: SCALAR_EXEC_STORE_ADDR_EMPTY,
    v2_std_pending: false,
    v2_std_sent: false,
    v2_std_req: EXEC_STORE_DATA_EMPTY,
    v2_exec_pending: false,
    v2_exec_sent: false,
    v2_exec_req: VEC_EXEC_STORE_EMPTY,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct CoreIssueDelta<const NT: usize> {
    sc_ld_done_cnt: usize,
    sc_ld_done: [usize; 4],
    vec_ld_done_cnt: usize,
    vec_ld_done: [usize; 4],
    st_sta_rcvd_cnt: usize,
    st_sta_rcvd: [(usize, FaultInfo); 4],
    st_resp_cnt: usize,
    st_resp: [usize; 8],
    sc_res_cnt: usize,
    sc_res: [(usize, FaultInfo); 4],
    sc_rc_sent_cnt: usize,
    sc_rc_sent: [usize; 4],
    kill_rc_drained: usize,
    v2_ld_ins_cnt: usize,
    v2_ld_ins: [(usize, u32, u64, u64); 4], // (slot, lq_idx, lq_pos, sq_snap_pos)
    v2_st_ins_cnt: usize,
    v2_st_ins: [(usize, u32, u64); 4],
    v2_sc_ld_exec_cnt: usize,
    v2_sc_ld_exec: [usize; 4],
    v2_sc_sta_exec_cnt: usize,
    v2_sc_sta_exec: [usize; 4],
    v2_sc_std_exec_cnt: usize,
    v2_sc_std_exec: [usize; 4],
    v2_non_spec_sq_cnt: usize,
    v2_non_spec_sq: [usize; 4],
    v2_mmu_sent: usize,
    v2_afault_sent: usize,
    v2_ld_pa_sent: usize,
    v2_st_pa_sent: usize,
    v2_sc_resp_sent: usize,
    v2_vec_resp_sent: usize,
    v2_wakeup_drop_mask: u32,
    v2_st_cmt_cnt: usize,
    v2_st_cmt: [usize; 4],
    v2_st_done_cnt: usize,
    v2_st_done: [usize; 4],
    v2_vec_ld_exec_valid: bool,
    v2_vec_ld_exec_slot: usize,
    v2_vec_st_exec_valid: bool,
    v2_vec_st_exec_slot: usize,
    v2_squash_sent: [bool; NT],
    order_next: [u64; NT],
    order_live: [bool; NT],
    order_cut_id: [usize; NT],
    order_release_sent: [bool; NT],
    order_cut_sent_cnt: usize,
    order_cut_sent: [usize; NT],
    viol_ack_sent: [bool; NT],
    tlbi_fwd_sent: bool,
}

impl<const NT: usize> CoreIssueDelta<NT> {
    const EMPTY: Self = CoreIssueDelta {
    sc_ld_done_cnt: 0,
    sc_ld_done: [0; 4],
    vec_ld_done_cnt: 0,
    vec_ld_done: [0; 4],
    st_sta_rcvd_cnt: 0,
    st_sta_rcvd: [(0, FAULT_NONE); 4],
    st_resp_cnt: 0,
    st_resp: [0; 8],
    sc_res_cnt: 0,
    sc_res: [(0, FAULT_NONE); 4],
    sc_rc_sent_cnt: 0,
    sc_rc_sent: [0; 4],
    kill_rc_drained: 0,
    v2_ld_ins_cnt: 0,
    v2_ld_ins: [(0, 0, 0, 0); 4],
    v2_st_ins_cnt: 0,
    v2_st_ins: [(0, 0, 0); 4],
    v2_sc_ld_exec_cnt: 0,
    v2_sc_ld_exec: [0; 4],
    v2_sc_sta_exec_cnt: 0,
    v2_sc_sta_exec: [0; 4],
    v2_sc_std_exec_cnt: 0,
    v2_sc_std_exec: [0; 4],
    v2_non_spec_sq_cnt: 0,
    v2_non_spec_sq: [0; 4],
    v2_mmu_sent: 0,
    v2_afault_sent: 0,
    v2_ld_pa_sent: 0,
    v2_st_pa_sent: 0,
    v2_sc_resp_sent: 0,
    v2_vec_resp_sent: 0,
    v2_wakeup_drop_mask: 0,
    v2_st_cmt_cnt: 0,
    v2_st_cmt: [0; 4],
    v2_st_done_cnt: 0,
    v2_st_done: [0; 4],
    v2_vec_ld_exec_valid: false,
    v2_vec_ld_exec_slot: 0,
    v2_vec_st_exec_valid: false,
    v2_vec_st_exec_slot: 0,
    v2_squash_sent: [false; NT],
    order_next: [0; NT],
    order_live: [false; NT],
    order_cut_id: [0; NT],
    order_release_sent: [false; NT],
    order_cut_sent_cnt: 0,
    order_cut_sent: [0; NT],
    viol_ack_sent: [false; NT],
    tlbi_fwd_sent: false,
    };
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{CoreLqEntry, CoreSqEntry};
    use crate::cl::lsq_v2::types::BankByteEntry;
    use crate::cl::params::{FLAT_INDEX_BASE_FLOAT, FLAT_INDEX_BASE_VEC, MAX_DEST_REGS};
    use crate::cl::types::{
        FaultInfo, LSQExecuteRespBundle, TranslateReq, VMContext, LSQ_EXEC_RESP_EMPTY,
        TRANSLATE_REQ_EMPTY,
    };

    /// Extended ROB identity key, `ROBIdxW + 2` end to end
    /// (Block §0, §2): the ROB-published 2-bit `rob_gen` over
    /// the slot-ring `rob_idx` field. `ROBIdxW` is the ring
    /// index width, so consecutive allocations carry
    /// consecutive keys across the ring wrap. Every LSQ
    /// `rob_idx` payload carries this key and every compare
    /// runs sign-of-subtraction at `ROB_ID_W`; `alloc_no`
    /// never truncates into the identity.
    pub fn rob_extended_key(rob_gen: u8, rob_idx: usize) -> u32 {
        (((rob_gen & 0x3) as u32) << crate::cl::lsq_v2::config::ROB_IDX_W)
            | ((rob_idx as u32) & ((1u32 << crate::cl::lsq_v2::config::ROB_IDX_W) - 1))
    }

    pub fn build_translate_req(
        tag: usize,
        vaddr: u64,
        tid: usize,
        cmd: u8,
        epoch: u64,
        force_virt: bool,
        size: u8,
        vctx: VMContext,
    ) -> TranslateReq {
        let mut r = TRANSLATE_REQ_EMPTY;
        r.tag = tag;
        r.vaddr = vaddr;
        r.tid = tid;
        r.cmd = cmd;
        r.epoch = epoch;
        r.tlb_hint = tag as u64;
        r.force_virt = force_virt;
        r.size = size;
        r.cur_priv = vctx.cur_priv;
        r.mprv = vctx.mprv;
        r.mpp = vctx.mpp;
        r.sum = vctx.sum;
        r.mxr = vctx.mxr;
        r.vs_sum = vctx.vs_sum;
        r.vs_mxr = vctx.vs_mxr;
        r.spvp = vctx.spvp;
        r.mpv = vctx.mpv;
        r.v = vctx.v;
        r.satp = vctx.satp;
        r.vsatp = vctx.vsatp;
        r.hgatp = vctx.hgatp;
        r.hade_m = vctx.hade_m;
        r.hade_h = vctx.hade_h;
        r.menvcfg_pbmt = vctx.menvcfg_pbmt;
        r.henvcfg_pbmt = vctx.henvcfg_pbmt;
        r
    }

    /// Map legacy `types::AMO_OP_*` (ADD=0, SWAP=1, XOR=2, OR=3, AND=4, MIN=5, MAX=6, MINU=7, MAXU=8)
    /// to `store_unit::AMO_OP_*` (SWAP=0, ADD=1, XOR=2, AND=3, OR=4, MIN=5, MAX=6, MINU=7, MAXU=8).
    pub fn map_legacy_amo_op(amo_op: u8) -> u8 {
        match amo_op {
            0 => crate::cl::lsq_v2::store_unit::AMO_OP_ADD,
            1 => crate::cl::lsq_v2::store_unit::AMO_OP_SWAP,
            2 => crate::cl::lsq_v2::store_unit::AMO_OP_XOR,
            3 => crate::cl::lsq_v2::store_unit::AMO_OP_OR,
            4 => crate::cl::lsq_v2::store_unit::AMO_OP_AND,
            5 => crate::cl::lsq_v2::store_unit::AMO_OP_MIN,
            6 => crate::cl::lsq_v2::store_unit::AMO_OP_MAX,
            7 => crate::cl::lsq_v2::store_unit::AMO_OP_MINU,
            8 => crate::cl::lsq_v2::store_unit::AMO_OP_MAXU,
            _ => crate::cl::lsq_v2::store_unit::AMO_OP_SWAP,
        }
    }

    /// Apply RV64F/H NaN-boxing on FP load destinations (LoadUnit already sign/zero-extends).
    pub fn finalize_scalar_load_data(val: u64, size: u8, dest_flat: usize) -> u64 {
        let mut out = val;
        if dest_flat >= FLAT_INDEX_BASE_FLOAT && dest_flat < FLAT_INDEX_BASE_VEC {
            if size == 4 {
                out |= 0xFFFF_FFFF_0000_0000;
            } else if size == 2 {
                out |= 0xFFFF_FFFF_FFFF_0000;
            }
        }
        out
    }

    /// Extract exact byte-aligned PA and up-to-8B scalar payload from a `bank_map` + `beat_data`
    /// so `O3CoreBareMetalTb` / `sail-cosim` `tohost` exit-address matching works seamlessly.
    pub fn extract_drain_pa_and_data(
        line_paddr: u64,
        bm: &[BankByteEntry; 16],
        beat: &[u8; 16],
    ) -> (u64, u64) {
        let line = line_paddr & !63u64;
        let mut min_off = 64usize;
        let mut n = 0usize;
        while n < 16 {
            if bm[n].present {
                let off = n.wrapping_add(16usize.wrapping_mul(bm[n].bankaddr as usize));
                if off < min_off {
                    min_off = off;
                }
            }
            n = n.wrapping_add(1);
        }
        if min_off >= 64 {
            return (line_paddr, 0);
        }
        let mut data = 0u64;
        let mut k = 0usize;
        while k < 16 {
            if bm[k].present {
                let off = k.wrapping_add(16usize.wrapping_mul(bm[k].bankaddr as usize));
                if off >= min_off && off < min_off.wrapping_add(8) {
                    let sh = (off.wrapping_sub(min_off) as u32).wrapping_mul(8);
                    data |= (beat[k] as u64).wrapping_shl(sh);
                }
            }
            k = k.wrapping_add(1);
        }
        (line.wrapping_add(min_off as u64), data)
    }

    pub fn build_load_resp(
        e: &CoreLqEntry,
        result: u64,
        fault: FaultInfo,
    ) -> LSQExecuteRespBundle<MAX_DEST_REGS> {
        let mut r = LSQ_EXEC_RESP_EMPTY;
        r.valid = true;
        r.seqnum = e.seqnum;
        r.tid = e.tid;
        r.rob_idx = e.rob_idx;
        r.rob_gen = e.rob_gen;
        r.alloc_no = e.alloc_no as u64;
        r.result = result;
        r.fault_info = fault;
        r.dest_count = if e.dest_valid && !fault.fault_valid { 1 } else { 0 };
        r.dest_valid = e.dest_valid && !fault.fault_valid;
        let mut wb = r.wbinfo;
        if r.dest_valid {
            wb.dest_phys_reg[0] = e.dest_phys_reg;
        }
        wb.cluster_id = e.cluster_id;
        wb.iq_local_id = e.iq_local_id;
        r.wbinfo = wb;
        r.cluster_id = e.cluster_id;
        r.iq_local_id = e.iq_local_id;
        r
    }

    pub fn build_vec_load_resp(
        e: &CoreLqEntry,
        vec_val: u128,
        fault: FaultInfo,
    ) -> LSQExecuteRespBundle<MAX_DEST_REGS> {
        let mut r = build_load_resp(e, 0, fault);
        r.vec_result = vec_val;
        r.vec_result_valid = !fault.fault_valid;
        r
    }

    pub fn build_store_resp(
        e: &CoreSqEntry,
        result: u64,
        fault: FaultInfo,
    ) -> LSQExecuteRespBundle<MAX_DEST_REGS> {
        let mut r = LSQ_EXEC_RESP_EMPTY;
        r.valid = true;
        r.seqnum = e.seqnum;
        r.tid = e.tid;
        r.rob_idx = e.rob_idx;
        r.rob_gen = e.rob_gen;
        r.alloc_no = e.alloc_no as u64;
        r.result = result;
        r.fault_info = fault;
        r.is_sc = e.is_sc;
        let write_dest = e.is_sc && e.dest_valid && !fault.fault_valid;
        r.dest_count = if write_dest { 1 } else { 0 };
        r.dest_valid = write_dest;
        let mut wb = r.wbinfo;
        if write_dest {
            wb.dest_phys_reg[0] = e.dest_phys_reg;
        }
        wb.cluster_id = e.cluster_id;
        wb.iq_local_id = e.iq_local_id;
        r.wbinfo = wb;
        r.cluster_id = e.cluster_id;
        r.iq_local_id = e.iq_local_id;
        r
    }

    pub fn to_dcache_bank_map(
        bm: &[BankByteEntry; 16],
    ) -> [crate::cl::types::DcacheBankByte; 16] {
        let mut out = crate::cl::types::DCACHE_BANK_MAP_EMPTY;
        let mut i = 0usize;
        while i < 16 {
            out[i] = crate::cl::types::DcacheBankByte {
                present: bm[i].present,
                bankaddr: bm[i].bankaddr,
            };
            i = i.wrapping_add(1);
        }
        out
    }

    pub fn merge_vrf_bytes(accum: u128, byte_enable: u16, data: &[u8; 16]) -> u128 {
        let mut out = accum;
        let mut b = 0usize;
        while b < 16 {
            if (byte_enable.wrapping_shr(b as u32) & 1) != 0 {
                let sh = b.wrapping_mul(8) as u32;
                let clr = !(0xFFu128.wrapping_shl(sh));
                out = (out & clr) | ((data[b] as u128).wrapping_shl(sh));
            }
            b = b.wrapping_add(1);
        }
        out
    }
}

/// Core-facing LSQv2 bridge component wired into `IEW`, `O3Core`, `O3Cpu`, and `O3CoreBareMetalTb`.
#[cl_component]
pub struct LsqV2CoreBridgeCL<
    const LQ_SZ: usize = CORE_LQ_SZ,
    const SQ_SZ: usize = CORE_SQ_SZ,
    const NT: usize = MAX_THREADS,
> {
    #[state(default = [CORE_LQ_EMPTY; LQ_SZ])]
    lq: [CoreLqEntry; LQ_SZ],
    #[state(default = [CORE_SQ_EMPTY; SQ_SZ])]
    sq: [CoreSqEntry; SQ_SZ],
    #[state(default = [0; NT])]
    lq_head: [usize; NT],
    #[state(default = [0; NT])]
    lq_tail: [usize; NT],
    #[state(default = [0; NT])]
    lq_count: [usize; NT],
    #[state(default = [0; NT])]
    sq_head: [usize; NT],
    #[state(default = [0; NT])]
    sq_tail: [usize; NT],
    #[state(default = [0; NT])]
    sq_count: [usize; NT],
    #[state(default = [0; NT])]
    sq_alloc_counter: [u64; NT],
    #[state(default = [1; NT])]
    state_epoch: [u64; NT],
    /// Per-hart order position tracking (PL2 spec 1.2/6.2):
    /// one past the highest Parent-stamped position this
    /// bridge has drained, comparable across the load and
    /// store streams. The Parent is the allocator; the fence
    /// cut snapshots its allocator through `v2_order_cut`,
    /// so paired predecessors are included even before their
    /// demand drains here. Positions start at 1; 0 means
    /// unordered.
    #[state(default = [1; NT])]
    pub order_next: [u64; NT],
    /// A fence order cut is live at PL2 for this hart: hold
    /// successor DCache requests until `order_done` (spec 6.3).
    #[state(default = [false; NT])]
    pub order_live: [bool; NT],
    #[state(default = [0; NT])]
    pub order_live_id: [usize; NT],
    /// `order_done` cleared the live cut in commit; the
    /// release still has to reach the Parent allocator so
    /// paired successors resume. Forwarded once in
    /// `up_process`, cleared through the issue delta.
    #[state(default = [false; NT])]
    pub order_release_pending: [bool; NT],
    /// External TLBI sync state (MMU spec section 4.14).
    #[state(default = [false; NT])]
    pub tlbi_pending: [bool; NT],
    /// DEV2-S4: notice forwarded to Parent in an earlier
    /// cycle; only then may Parent's authoritative sync
    /// report (never a stale prior sync).
    #[state(default = [false; NT])]
    tlbi_fwd_done: [bool; NT],
    #[state(default = [IEW_CMT_LSQ_SQ_EMPTY; NT])]
    state_viol_hold: [IEWCommitLsqSquash; NT],
    /// DEV2-S3: acks owed to Parent after a hold clears
    /// (consumer ack, squash clear, or absent anchor);
    /// forwarded 1/cycle until Parent accepts, exactly
    /// once per payload. Count form: a queued second
    /// payload can clear while a prior ack is still owed.
    #[state(default = [0; NT])]
    state_viol_ack_owed: [usize; NT],
    /// Distinct violation payloads presented while the
    /// hold is active, oldest-first (depth 4/thread:
    /// Parent presents 1 distinct payload/cycle/thread
    /// and advances only on ack, so 4 bounds the ack-rate
    /// burst; overflow fails loud, never drops).
    #[state(default = [[PARENT_VIOLATION_EMPTY; 4]; NT])]
    state_viol_q: [[ParentViolationSignal; 4]; NT],
    #[state(default = [0; NT])]
    state_viol_q_len: [usize; NT],
    /// Identity (valid, sre_id, extended rob key) of the
    /// last acked payload: Parent re-presents sticky
    /// until the ack lands, and a re-presentation must
    /// not re-latch the hold or re-arm the ack. Clears
    /// after a commit cycle with no presentation.
    #[state(default = [(false, 0i8, 0u32); NT])]
    state_viol_acked: [(bool, i8, u32); NT],
    /// DEV2-S3 TLBI forward queue: at most 1/cycle into
    /// the Parent pending slot.
    #[state(default = [0; 4])]
    state_tlbi_fwd_q: [usize; 4],
    #[state(default = 0)]
    state_tlbi_fwd_len: usize,
    #[state(default = [(0, 0); 32])]
    state_kill_rc: [(usize, usize); 32],
    #[state(default = 0)]
    state_kill_rc_len: usize,

    // Staged outbound queues from LsqV2Subsystem (latched in commit_state, drained in up_process).
    #[state(default = [DTLB_TRANSLATE_REQ_EMPTY; 8])]
    v2_mmu_q: [DtlbTranslateReq; 8],
    #[state(default = 0)]
    v2_mmu_len: usize,
    #[state(default = [LOAD_PA_REQ_EMPTY; 8])]
    v2_ld_pa_q: [LoadPaReq; 8],
    #[state(default = 0)]
    v2_ld_pa_len: usize,
    #[state(default = [PSQ_DRAIN_PA_REQ_EMPTY; 8])]
    v2_st_pa_q: [PsqDrainPaReq; 8],
    #[state(default = 0)]
    v2_st_pa_len: usize,
    #[state(default = 0)]
    v2_st_inflight: usize,
    #[state(default = [PARENT_SCALAR_RESP_EMPTY; 8])]
    v2_sc_resp_q: [ParentScalarRespOut; 8],
    #[state(default = 0)]
    v2_sc_resp_len: usize,
    #[state(default = [MB_CREATE_VEC_LOAD_EMPTY; 4])]
    v2_vec_resp_q: [MbCreateVecLoadOut; 4],
    #[state(default = 0)]
    v2_vec_resp_len: usize,
    // Wakeup queue with per-entry age. The Parent blind pop
    // assumes the C4 fast-data / C3 status timing at its own
    // boundary; composition registers status, echo and the
    // scalar response through this bridge, so an early pop
    // forwarded at once would issue dependents before the
    // data (or its NACK) can land. Early pops therefore hold
    // here until the composed data path can satisfy the
    // operand read; a NACK that arrives while its early pop
    // is held cancels both and never reaches the IQ.
    #[state(default = [PARENT_WAKEUP_EMPTY; 16])]
    v2_wakeup_q: [ParentWakeupOut; 16],
    #[state(default = [0usize; 16])]
    v2_wakeup_age: [usize; 16],
    #[state(default = 0)]
    v2_wakeup_len: usize,
    // Staged async-fault records (LSQ spec 3.8): fire-and-forget,
    // never back-pressured; drained to `async_fault_record`.
    #[state(default = [PSQ_ASYNC_FAULT_EMPTY; 8])]
    v2_afault_q: [PsqAsyncFaultOut; 8],
    #[state(default = 0)]
    v2_afault_len: usize,
    #[state(default = [false; NT])]
    v2_recovering: [bool; NT],
    #[state(default = [0; NT])]
    v2_lq_enq_ptr: [u64; NT],
    #[state(default = [0; NT])]
    v2_sq_enq_ptr: [u64; NT],

    // Layer-1 buffered inputs from core & memory hierarchy.
    #[pending(vis = bypass)]
    pending_ins_load: PendingBatch<(usize, u64, LSQInsertLoadReq), 8>,
    #[pending(vis = bypass)]
    pending_ins_store: PendingBatch<(usize, u64, LSQInsertStoreReq), 8>,
    #[pending(vis = bypass)]
    pending_exec_load: PendingBatch<LSQExecLoadReq, 8>,
    #[pending(vis = bypass)]
    pending_exec_store: PendingBatch<LSQExecStoreReq, 8>,
    #[pending(vis = bypass)]
    pending_exec_vec_load: PendingBatch<LSQExecVecLoadReq, 4>,
    #[pending(vis = bypass)]
    pending_exec_vec_store: PendingBatch<LSQExecVecStoreReq, 4>,
    #[pending(vis = bypass)]
    pending_store_data: PendingBatch<SQSetStoreDataReq, 8>,
    #[pending(vis = bypass)]
    pending_xlate_res: PendingBatch<TranslateResult, 8>,
    #[pending(vis = bypass)]
    pending_dc_load_resp: PendingBatch<LoadDCacheResp, 8>,
    #[pending(vis = bypass)]
    pending_dc_store_comp: PendingBatch<SQStoreCompleteReq, 8>,
    // Registered (no bypass): PL2 once -> LSQ once would
    // close a combinational loop through Parent/L1D back to
    // PL2; completion releases successors next cycle.
    #[pending(vis = pipe)]
    pending_order_done: PendingBatch<OrderDone, NT>,
    #[pending(vis = bypass)]
    pending_cmt_loads: Pending<LQCommitLoadsReq>,
    #[pending(vis = bypass)]
    pending_cmt_stores: Pending<SQCommitStoresReq>,
    #[pending(vis = bypass)]
    pending_non_spec: Pending<usize>,
    #[pending(vis = bypass)]
    pending_viol_ack: PendingBatch<usize, 4>,
    #[pending(vis = bypass)]
    pending_squash: Pending<LSQSquashReq>,
    #[pending(vis = bypass)]
    pending_snoop: Pending<EvictNotify>,
    #[pending(vis = bypass)]
    pending_tlbi_inv: PendingBatch<usize, 4>,
    #[pending]
    pending_tlbi_sync_sent: PendingBatch<usize, 4>,
    #[pending]
    next_issue: Pending<CoreIssueDelta<NT>>,

    // Layer-1 buffered callbacks from LsqV2Subsystem (no vis=bypass -> cycle-free).
    #[pending]
    pending_v2_mmu: PendingBatch<DtlbTranslateReq, 8>,
    #[pending]
    pending_v2_ld_pa: PendingBatch<LoadPaReq, 4>,
    #[pending]
    pending_v2_st_pa: PendingBatch<PsqDrainPaReq, 4>,
    #[pending]
    pending_v2_sc_resp: PendingBatch<ParentScalarRespOut, 8>,
    #[pending]
    pending_v2_vec_resp: PendingBatch<MbCreateVecLoadOut, 4>,
    #[pending]
    pending_v2_vrf: PendingBatch<MbVrfWriteBatch, 4>,
    #[pending(vis = bypass)]
    pending_v2_wakeup: PendingBatch<ParentWakeupOut, 8>,
    #[pending]
    pending_v2_viol: PendingBatch<ParentViolationSignal, 4>,
    #[pending]
    pending_v2_afault: PendingBatch<PsqAsyncFaultOut, 8>,
    #[pending]
    pending_v2_kill_rc: PendingBatch<(usize, usize), 16>,
    #[pending]
    pending_v2_store_replay: PendingBatch<(usize, u64, bool), 8>,
    #[pending]
    pending_v2_dest_release: PendingBatch<(usize, usize), 4>,
    #[pending]
    pending_v2_bc: Pending<ParentBcContribution<NT>>,
    /// Registered L1D Sbuffer-empty status: polled in the
    /// once pass (callee bodies make no interface calls),
    /// read combinationally by the Parent query.
    #[state(default = true)]
    state_sbuf_empty: bool,
    #[next]
    state_sbuf_empty_next: Next<bool>,
    /// Recorded NC SC dest-release pushes (Parent W48);
    /// Commit deferred-free FIFO consumer not composed.
    #[state(default = 0)]
    pub state_dest_release_push_cnt: usize,
    #[state(default = (0, 0))]
    pub state_dest_release_last: (usize, usize),

    // Outbound callers to core & memory hierarchy.
    #[caller]
    pub csr_vm_read: Caller<usize, VMContext>,
    #[caller]
    pub translate_req: Caller<TranslateReq, ()>,
    #[caller]
    pub dcache_load_req: Caller<LoadToDCacheReq, ()>,
    #[caller]
    pub dcache_store_pa_req: Caller<StoreToDCacheReq, ()>,
    /// Fence order cut to PL2 (spec 6.3); unbound in
    /// compositions without PL2, where no cut is issued and
    /// no successor is held.
    #[caller]
    pub order_req: Caller<OrderReq, ()>,
    #[caller]
    pub lsq_execute_resp: Caller<LSQExecuteRespBundle<MAX_DEST_REGS>, ()>,
    #[caller]
    pub fu_real_complete: Caller<(usize, usize), ()>,
    #[caller]
    pub fu_early_complete: Caller<FUEarlyCompleteMsg, ()>,
    #[caller]
    pub fu_nack: Caller<(usize, usize), ()>,
    #[caller]
    pub sb_set_reg: Caller<usize, ()>,
    #[caller]
    pub lsq_violation_squash: Caller<IEWCommitLsqSquash, ()>,
    /// Async fault record output (LSQ spec 3.8): core->platform,
    /// fire-and-forget, never back-pressured by the recorder.
    #[caller]
    pub async_fault_record: Caller<PsqAsyncFaultOut, ()>,
    /// TLBI queue sync-complete report to the controller.
    #[caller]
    pub lsq_tlbi_sync_comp: Caller<usize, ()>,
    /// LSQ backward-control contribution to the IEW
    /// bridge (Parent §3.4).
    #[caller]
    pub lsq_bc_out: Caller<LsqBackwardContrib<NT>, ()>,
    /// L1D Sbuffer-empty status query (L1DCache §1.17),
    /// bound by the core composer; unbound reads empty
    /// (testbench tie).
    #[caller]
    pub sbuf_empty_in: Caller<(), bool>,

    // Outbound callers into LsqV2ParentCL (unified scalar + vector path).
    #[caller]
    pub v2_insert_load: Caller<ParentInsertLoadReq, crate::cl::lsq_v2::parent::ParentInsertLoadResp>,
    #[caller]
    pub v2_insert_store: Caller<ParentInsertStoreReq, crate::cl::lsq_v2::parent::ParentInsertStoreResp>,
    #[caller]
    pub v2_exec_load: Caller<ScalarExecLoadReq, ()>,
    #[caller]
    pub v2_exec_store_addr: Caller<ScalarExecStoreAddrReq, ()>,
    #[caller]
    pub v2_exec_vec_load: Caller<VecExecLoadReq, ()>,
    #[caller]
    pub v2_exec_vec_store: Caller<VecExecStoreReq, ()>,
    #[caller]
    pub v2_exec_store_data: Caller<ExecStoreDataReq, ()>,
    #[caller]
    pub v2_commit_loads: Caller<ParentCommitLoadsReq, ()>,
    #[caller]
    pub v2_commit_stores: Caller<ParentCommitStoresReq, ()>,
    #[caller]
    pub v2_non_spec: Caller<(usize, u32), ()>,
    #[caller]
    pub v2_held_dests: Caller<usize, VsqHeldDests>,
    #[caller]
    pub v2_dest_rel: Caller<VsqEntryRef, ()>,
    #[caller]
    pub v2_violation_ack: Caller<usize, ()>,
    #[caller]
    pub v2_dc_load_resp: Caller<LoadPaResp, ()>,
    #[caller]
    pub v2_dc_store_resp: Caller<PsqDcacheRespIn, ()>,
    #[caller]
    pub v2_dtlb_resp: Caller<DtlbTranslateResult, ()>,
    #[caller]
    pub v2_squash: Caller<ParentSquashReq, ()>,
    #[caller]
    pub v2_tlbi_inv: Caller<usize, ()>,
    #[caller]
    pub v2_tlbi_sync_comp: Caller<usize, bool>,
    #[caller]
    pub v2_snoop: Caller<u64, bool>,
    #[caller]
    pub v2_psq_drained: Caller<(usize, u64), bool>,
    #[caller]
    pub v2_psq_sta_settled: Caller<(usize, u64), bool>,
    #[caller]
    pub v2_psq_raw_settled: Caller<PsqUopKey, bool>,
    #[caller]
    pub v2_lu_ld_free: Caller<(), usize>,
    #[caller]
    pub v2_su_sta_free: Caller<(), usize>,
    #[caller]
    pub v2_vsq_entry_read: Caller<VsqEntryRef, VsqEntry>,
    /// Fence order-cut snapshot query to the Parent
    /// allocator: returns the cut and marks it live there.
    #[caller]
    pub v2_order_cut: Caller<usize, u64>,
    /// Fence order-cut release to the Parent allocator
    /// after PL2 `order_done`: `(tid, id)`.
    #[caller]
    pub v2_order_release: Caller<(usize, usize), ()>,

    pub lq_pt: usize,
    pub sq_pt: usize,
    pub vsq_id_w: u32,
    pub lq_id_w: u32,
    /// Width of the index field in Parent direct-DTLB tags
    /// (`types::pure::encode_req_tag`); mirrors the subsystem
    /// build's per-thread max queue depth so `is_sq` decodes
    /// from the tag exactly as Parent encoded it.
    pub req_tag_idx_w: usize,
}

impl<const LQ_SZ: usize, const SQ_SZ: usize, const NT: usize> LsqV2CoreBridgeCL<LQ_SZ, SQ_SZ, NT> {
    pub fn construct() -> Self {
        assert!(LQ_SZ >= 2 && SQ_SZ >= 2 && NT >= 1);
        let lq_pt = LQ_SZ / NT;
        let sq_pt = SQ_SZ / NT;
        let vsq_id_w = (crate::cl::lsq_v2::config::ceil_log2(PARITY_VSQ_SIZE) + 2) as u32;
        let lq_id_w = (crate::cl::lsq_v2::config::ceil_log2(lq_pt) + 2) as u32;
        let max_pt = if lq_pt > sq_pt { lq_pt } else { sq_pt };
        let req_tag_idx_w = crate::cl::lsq_v2::config::ceil_log2(max_pt);
        Self::cl_new(lq_pt, sq_pt, vsq_id_w, lq_id_w, req_tag_idx_w)
    }
}

#[cl_impl]
impl<const LQ_SZ: usize, const SQ_SZ: usize, const NT: usize> LsqV2CoreBridgeCL<LQ_SZ, SQ_SZ, NT> {
    // Dispatch free counts are combinational leaf reads:
    // Dispatch binds `mb_free_count` / `free_credits_read_ext`
    // directly (DEV-S6 C-M1). No adapter shadow, no resync
    // bubble, and no callee-side port read (a callee body
    // makes no interface calls).

    // DEV-05 retired: scalar insert_load no longer gates on MergeBuffer free count!
    #[callee(rdy = !self.v2_recovering[0] && self.pending_ins_load.len() < LOAD_INSERT_PORTS && self.lq_count[0].wrapping_add(self.pending_ins_load.len()) < self.lq_pt, vis = bypass)]
    pub fn insert_load(&mut self, req: LSQInsertLoadReq) -> usize {
        let tid = req.tid;
        let base = tid.wrapping_mul(self.lq_pt);
        let pending_same = self.pending_ins_load.len();
        let slot = base.wrapping_add(self.lq_tail[tid].wrapping_add(pending_same) % self.lq_pt);
        // Pre-own-reserve sq_snap (Parent §3.7): VSQ tip
        // plus same-cycle strictly older pending stores;
        // own AMO/aq half (equal alloc_no) excluded.
        // Stored at dispatch, never recomputed or clamped.
        let mut older = 0u64;
        for (_s, _a, ps) in self.pending_ins_store.iter() {
            if ps.tid == tid && ps.alloc_no < req.alloc_no {
                older = older.wrapping_add(1);
            }
        }
        let sq_snap = self.v2_sq_enq_ptr[tid].wrapping_add(older);
        self.pending_ins_load.push((slot, sq_snap, req));
        slot
    }

    #[callee(rdy = !self.v2_recovering[0] && self.pending_ins_store.len() < STORE_INSERT_PORTS && self.sq_count[0].wrapping_add(self.pending_ins_store.len()) < self.sq_pt, vis = bypass)]
    pub fn insert_store(&mut self, req: LSQInsertStoreReq) -> usize {
        let tid = req.tid;
        let base = tid.wrapping_mul(self.sq_pt);
        let pending_same = self.pending_ins_store.len();
        let slot = base.wrapping_add(self.sq_tail[tid].wrapping_add(pending_same) % self.sq_pt);
        let sq_alloc = self.sq_alloc_counter[tid].wrapping_add(pending_same as u64);
        self.pending_ins_store.push((slot, sq_alloc, req));
        slot
    }

    // DEV-S5c valid/ready: exec callees are ready by pending
    // batch room; the FUPool lane slot holds its valid while
    // not ready instead of the batch silently dropping it.
    #[callee(rdy = self.pending_exec_load.len() < 8, vis = bypass)]
    pub fn execute_load(&mut self, req: LSQExecLoadReq) {
        self.pending_exec_load.push(req);
    }

    #[callee(rdy = self.pending_exec_store.len() < 8, vis = bypass)]
    pub fn execute_store(&mut self, req: LSQExecStoreReq) {
        self.pending_exec_store.push(req);
    }

    #[callee(rdy = self.pending_exec_vec_load.len() < 4, vis = bypass)]
    pub fn execute_vec_load(&mut self, req: LSQExecVecLoadReq) {
        self.pending_exec_vec_load.push(req);
    }

    #[callee(rdy = self.pending_exec_vec_store.len() < 4, vis = bypass)]
    pub fn execute_vec_store(&mut self, req: LSQExecVecStoreReq) {
        self.pending_exec_vec_store.push(req);
    }

    #[callee(rdy = self.pending_store_data.len() < 8, vis = bypass)]
    pub fn execute_store_data(&mut self, req: SQSetStoreDataReq) {
        self.pending_store_data.push(req);
    }

    /// DEV-S5c per-lane skid occupancy query for the MemIQ
    /// registered lane-ready presentation: vector lanes are not
    /// ready while an unsent exec pending latch (the adapter
    /// lane skid) is held; scalar lanes are gated by the
    /// operand-read slot occupancy and downstream batch ready,
    /// not by unsent count (common-case bubble otherwise).
    #[callee]
    pub fn lane_skid_ready(&mut self) -> [bool; MEM_LANES] {
        let mut ready = [true; MEM_LANES];
        let mut li = 0usize;
        while li < LQ_SZ {
            let e = self.lq[li];
            if e.valid && e.is_vec && e.v2_exec_pending && !e.v2_exec_sent {
                ready[MEM_LANE_VECTOR_LOAD] = false;
            }
            li = li.wrapping_add(1);
        }
        let mut si = 0usize;
        while si < SQ_SZ {
            let e = self.sq[si];
            if e.valid && e.is_vec && e.v2_exec_pending && !e.v2_exec_sent {
                ready[MEM_LANE_VECTOR_STORE] = false;
            }
            si = si.wrapping_add(1);
        }
        ready
    }

    /// Squash epoch for `tid`, the same era identity legacy
    /// translation stamps on `TranslateReq`. The composed
    /// direct DTLB lane reads it in the acceptance cycle so a
    /// paired request carries the current epoch, never a
    /// fabricated one.
    #[callee]
    pub fn direct_epoch_read(&self, tid: usize) -> u64 {
        if tid < NT {
            self.state_epoch[tid]
        } else {
            0
        }
    }

    #[callee(rdy = self.pending_xlate_res.len() < 8, vis = bypass)]
    pub fn translate_result(&mut self, resp: TranslateResult) {
        self.pending_xlate_res.push(resp);
    }

    #[callee(vis = bypass)]
    pub fn dcache_load_resp(&mut self, resp: LoadDCacheResp) {
        self.pending_dc_load_resp.push(resp);
    }

    /// PL2 order-cut completion (spec 6.3): releases held
    /// successors for the hart in `up_process`.
    #[callee]
    pub fn order_done_in(&mut self, resp: OrderDone) {
        self.pending_order_done.push(resp);
    }

    #[callee(vis = bypass)]
    pub fn dcache_store_complete(&mut self, resp: SQStoreCompleteReq) {
        self.pending_dc_store_comp.push(resp);
    }

    #[callee(rdy = !self.pending_cmt_loads.valid(), vis = bypass)]
    pub fn commit_loads(&mut self, req: LQCommitLoadsReq) {
        self.pending_cmt_loads.set(req);
    }

    #[callee(rdy = !self.pending_cmt_stores.valid(), vis = bypass)]
    pub fn commit_stores(&mut self, req: SQCommitStoresReq) {
        self.pending_cmt_stores.set(req);
    }

    #[callee(rdy = !self.pending_non_spec.valid(), vis = bypass)]
    pub fn non_spec_release(&mut self, rob_idx: usize) {
        self.pending_non_spec.set(rob_idx);
    }

    #[callee(vis = bypass)]
    pub fn violation_ack(&mut self, tid: usize) {
        self.pending_viol_ack.push(tid);
    }

    #[callee(rdy = !self.pending_squash.valid(), vis = bypass)]
    pub fn squash(&mut self, req: LSQSquashReq) {
        self.pending_squash.set(req);
    }

    /// External invalidation notice for tid (MMU spec 4.14).
    #[callee(vis = bypass)]
    pub fn lsq_tlbi_inv(&mut self, tid: usize) {
        assert!(tid < NT, "LsqV2CoreBridge lsq_tlbi_inv tid out of range");
        self.pending_tlbi_inv.push(tid);
    }

    /// Release serialization (RAR §1.1): one pending
    /// release, producer backpressures on ready.
    #[callee(rdy = !self.pending_snoop.valid(), vis = bypass)]
    pub fn snoop_inv(&mut self, ev: EvictNotify) {
        self.pending_snoop.set(ev);
    }

    /// Direct data TLB lane request from the parent. Ready only
    /// with queue room, so the parent queue holds under
    /// backpressure and no lane request drops.
    #[callee(rdy = self.v2_mmu_len + self.pending_v2_mmu.len() < 8)]
    pub fn v2_recv_mmu_req(&mut self, r: DtlbTranslateReq) {
        self.pending_v2_mmu.push(r);
    }
    #[callee]
    pub fn v2_recv_load_pa(&mut self, r: LoadPaReq) {
        self.pending_v2_ld_pa.push(r);
    }
    #[callee]
    pub fn v2_recv_bc(&mut self, bc: ParentBcContribution<NT>) {
        self.pending_v2_bc.set(bc);
    }
    #[callee]
    pub fn v2_sbuf_empty(&self) -> bool {
        self.state_sbuf_empty
    }
    #[callee]
    pub fn v2_recv_store_pa(&mut self, r: PsqDrainPaReq) {
        self.pending_v2_st_pa.push(r);
    }
    #[callee]
    pub fn v2_recv_scalar_resp(&mut self, r: ParentScalarRespOut) {
        self.pending_v2_sc_resp.push(r);
    }
    #[callee]
    pub fn v2_recv_vec_resp(&mut self, r: MbCreateVecLoadOut) {
        self.pending_v2_vec_resp.push(r);
    }
    #[callee]
    pub fn v2_recv_vrf_write(&mut self, r: MbVrfWriteBatch) {
        self.pending_v2_vrf.push(r);
    }
    #[callee]
    pub fn v2_recv_violation(&mut self, r: ParentViolationSignal) {
        self.pending_v2_viol.push(r);
    }
    #[callee]
    pub fn v2_recv_wakeup(&mut self, r: ParentWakeupOut) {
        self.pending_v2_wakeup.push(r);
    }
    /// Parent `ext_async_fault` intake: always ready (spec 3.8
    /// fire-and-forget); records stage in `v2_afault_q`.
    #[callee]
    pub fn v2_recv_async_fault(&mut self, r: PsqAsyncFaultOut) {
        self.pending_v2_afault.push(r);
    }
    #[callee]
    pub fn v2_recv_kill_rc(&mut self, r: (usize, usize)) {
        self.pending_v2_kill_rc.push(r);
    }
    #[callee]
    pub fn v2_recv_store_replay(&mut self, r: (usize, u64, bool)) {
        self.pending_v2_store_replay.push(r);
    }
    /// NC SC dest-release push sink (Parent W48): records
    /// the push; the Commit deferred-free FIFO consumer
    /// is not composed in this bridge yet.
    #[callee]
    pub fn v2_recv_dest_release(&mut self, r: (usize, usize)) {
        self.pending_v2_dest_release.push(r);
    }

    // ---- ONCE: route all scalar + vector events through LsqV2ParentCL ----

    #[once]
    pub fn up_process(&mut self) {
        // Registered sbuf status poll + bc forward (once
        // phase owns interface calls).
        self.state_sbuf_empty_next
            .set(self.sbuf_empty_in.try_call(()).unwrap_or(true));
        if let Some(bc) = self.pending_v2_bc.try_consume() {
            let _ = self.lsq_bc_out.try_call(LsqBackwardContrib {
                free_lq_entries: bc.free_lq_entries,
                free_sq_entries: bc.free_sq_entries,
                iew_has_stores_to_wb: bc.iew_has_stores_to_wb,
            });
        }
        let mut delta = CoreIssueDelta::<NT>::EMPTY;
        // Order-cut consumer state (PL2 spec 6.3): a registered
        // completion releases held successors; commit clears
        // the live flag.
        let mut ord_next = [1u64; NT];
        let mut ord_live = [false; NT];
        let mut ord_live_set = [false; NT];
        {
            let mut t = 0usize;
            while t < NT {
                ord_next[t] = self.order_next[t];
                ord_live[t] = self.order_live[t];
                t = t.wrapping_add(1);
            }
        }
        // Forward a completed cut's release to the Parent
        // allocator (paired successors resume this cycle;
        // the drain hold below already cleared in commit).
        {
            let mut t = 0usize;
            while t < NT {
                if self.order_release_pending[t]
                    && self
                        .v2_order_release
                        .try_call((t, self.order_live_id[t]))
                        .is_some()
                {
                    delta.order_release_sent[t] = true;
                }
                t = t.wrapping_add(1);
            }
        }

        // 0. Emit sticky violation signal if active, and forward violation acks.
        let mut vt = 0usize;
        while vt < NT {
            if self.state_viol_hold[vt].valid && self.lsq_violation_squash.rdy() {
                self.lsq_violation_squash.call(self.state_viol_hold[vt]);
            }
            vt = vt.wrapping_add(1);
        }
        {
            let mut at = 0usize;
            while at < NT {
                if self.state_viol_ack_owed[at] > 0
                    && self.v2_violation_ack.try_call(at).is_some()
                {
                    delta.viol_ack_sent[at] = true;
                }
                at = at.wrapping_add(1);
            }
        }

        // 1. Forward E1 snoop_inv into LsqV2ParentCL:
        // exactly one release per cycle (DEV2-S3).
        if self.pending_snoop.valid() {
            let ev = self.pending_snoop.peek();
            assert!(
                self.v2_snoop
                    .try_call(ev.line_addr | ((ev.space as u64 & 1) << 63))
                    .is_some(),
                "LsqV2CoreBridge: Parent snoop slot refused a serialized release"
            );
        }

        // TLBI notice mirrors into the parent; sync is
        // authoritative in Parent (DEV2-S4, Block §6.7).
        // The adapter holds no shadow condition: it
        // reports only after the notice reached Parent in
        // an earlier cycle and Parent sync reads true.
        if self.state_tlbi_fwd_len > 0
            && self.v2_tlbi_inv.try_call(self.state_tlbi_fwd_q[0]).is_some()
        {
            delta.tlbi_fwd_sent = true;
        }
        {
            let mut t = 0;
            while t < NT {
                if self.tlbi_pending[t]
                    && self.tlbi_fwd_done[t]
                    && self.lsq_tlbi_sync_comp.rdy()
                    && self.v2_tlbi_sync_comp.try_call(t) == Some(true)
                {
                    self.lsq_tlbi_sync_comp.call(t);
                    self.pending_tlbi_sync_sent.push(t);
                }
                t += 1;
            }
        }

        let sq_active = self.pending_squash.valid();
        let sq_req = if sq_active {
            self.pending_squash.peek()
        } else {
            LSQSquashReq { tid: 0, boundary_alloc_no: i64::MAX }
        };

        // 2. Route ALL store & load dispatches (scalar + vector) into LsqV2ParentCL.
        //    Stores first so AMO loads know their paired store's vsq_id/vsq_pos.
        let mut st_ins_alloc = [0i64; 4];
        let mut st_ins_tid = [0usize; 4];
        for (slot, _sq_alloc, req) in self.pending_ins_store.iter() {
            if sq_active && req.tid == sq_req.tid && req.alloc_no > sq_req.boundary_alloc_no {
                continue;
            }
            let v2_rob = pure::rob_extended_key(req.rob_gen, req.rob_idx);
            let resp = self.v2_insert_store.call(ParentInsertStoreReq {
                tid: req.tid,
                seqnum: req.seqnum,
                pc: req.pc,
                rob_idx: v2_rob,
                mem_size: req.mem_size,
                is_sc: req.is_sc,
                is_atomic: req.is_atomic,
                is_release: req.is_release,
                is_acquire: req.is_acquire,
                lq_snap_pos: 0,
                is_cbo: req.cache_maintenance,
                cbo_type: req.cbo_type,
                barrier: req.barrier,
                is_fence: req.is_fence_store,
                amo_op: pure::map_legacy_amo_op(req.amo_op),
                amo_pair_lq_idx: {
                    // Pairing: pending AMO load half naming
                    // this store slot; its VLQ age key from
                    // the enqueue tip plus pending order.
                    let mut pair_idx = 0u32;
                    if req.is_atomic {
                        let mut li = 0u64;
                        for (_ls, _snap, lr) in self.pending_ins_load.iter() {
                            if lr.tid == req.tid
                                && lr.is_atomic
                                && lr.sq_idx == Some(*slot)
                            {
                                pair_idx = types::pure::age_key(
                                    self.v2_lq_enq_ptr[req.tid].wrapping_add(li),
                                    self.lq_id_w,
                                );
                                break;
                            }
                            if lr.tid == req.tid {
                                li = li.wrapping_add(1);
                            }
                        }
                        if pair_idx == 0 {
                            let mut i = 0usize;
                            while i < LQ_SZ {
                                let e = self.lq[i];
                                if e.valid && e.has_amo_sq && e.amo_sq_idx == *slot {
                                    pair_idx = e.v2_lq_idx;
                                    break;
                                }
                                i = i.wrapping_add(1);
                            }
                        }
                    }
                    pair_idx
                },
                force_virt: req.force_virt,
                dest_phys_reg: req.dest_phys_reg,
                cluster_id: req.cluster_id,
                iq_local_id: req.iq_local_id,
                vec_uop: req.vec_uop,
            });
            if resp.accepted && delta.v2_st_ins_cnt < 4 {
                st_ins_alloc[delta.v2_st_ins_cnt] = req.alloc_no;
                st_ins_tid[delta.v2_st_ins_cnt] = req.tid;
                delta.v2_st_ins[delta.v2_st_ins_cnt] = (*slot, resp.vsq_id, resp.vsq_pos);
                delta.v2_st_ins_cnt = delta.v2_st_ins_cnt.wrapping_add(1);
            }
        }

        for (slot, sq_snap, req) in self.pending_ins_load.iter() {
            if sq_active && req.tid == sq_req.tid && req.alloc_no > sq_req.boundary_alloc_no {
                continue;
            }
            let mut vu = req.vec_uop;
            vu.dest_vec_reg = req.dest_phys_reg;
            let v2_rob = pure::rob_extended_key(req.rob_gen, req.rob_idx);
            // Stored dispatch capture (pre-own-reserve);
            // never recomputed in the router.
            let sq_snap_pos = *sq_snap;
            let mut amo_vsq_id = 0u32;
            if req.is_atomic {
                if let Some(sidx) = req.sq_idx {
                    let mut si = 0usize;
                    while si < delta.v2_st_ins_cnt {
                        if delta.v2_st_ins[si].0 == sidx {
                            amo_vsq_id = delta.v2_st_ins[si].1;
                            break;
                        }
                        si = si.wrapping_add(1);
                    }
                    if amo_vsq_id == 0 && sidx < SQ_SZ && self.sq[sidx].valid {
                        amo_vsq_id = self.sq[sidx].v2_vsq_id;
                    }
                }
            }
            let resp = self.v2_insert_load.call(ParentInsertLoadReq {
                tid: req.tid,
                seqnum: req.seqnum,
                pc: req.pc,
                rob_idx: v2_rob,
                sre_id: req.sre_id.unwrap_or(0) as u32,
                mem_size: req.mem_size,
                is_signed: req.is_signed,
                is_lr: req.is_lr,
                is_atomic: req.is_atomic,
                is_acquire: req.is_acquire,
                strictly_ordered: req.strictly_ordered,
                force_virt: req.force_virt,
                load_execute: req.load_execute,
                dest_phys_reg: req.dest_phys_reg,
                cluster_id: req.cluster_id,
                iq_local_id: req.iq_local_id,
                amo_sq_phys_idx: amo_vsq_id,
                vec_uop: vu,
                sib_total: req.sib_total,
            });
            if resp.accepted && delta.v2_ld_ins_cnt < 4 {
                delta.v2_ld_ins[delta.v2_ld_ins_cnt] = (*slot, resp.lq_idx, resp.lq_pos, sq_snap_pos);
                delta.v2_ld_ins_cnt = delta.v2_ld_ins_cnt.wrapping_add(1);
            }
        }

        // 3. Handle squashed execute_load / execute_store arrivals immediately for MemIQ kill-rc.
        for el in self.pending_exec_load.iter() {
            if el.squashed && self.fu_real_complete.rdy() {
                self.fu_real_complete.call((el.cluster_id, el.iq_local_id));
            }
        }
        for es in self.pending_exec_store.iter() {
            if es.squashed && es.sq_idx < SQ_SZ && self.sq[es.sq_idx].valid && self.sq[es.sq_idx].is_sc {
                if self.fu_real_complete.rdy() {
                    self.fu_real_complete.call((es.cluster_id, es.iq_local_id));
                }
            }
        }

        // 4. Launch ready scalar STD, scalar STA, scalar Load, vector Load, vector Store into LsqV2ParentCL.

        // 4a. Scalar STD -> v2_exec_store_data (up to 4/cycle).
        let mut si = 0usize;
        while si < SQ_SZ && delta.v2_sc_std_exec_cnt < 4 {
            let s = self.sq[si];
            if s.valid
                && !s.is_vec
                && s.v2_std_pending
                && !s.v2_std_sent
                && !(sq_active && s.tid == sq_req.tid && !s.can_wb && s.alloc_no > sq_req.boundary_alloc_no)
            {
                // DEV-S5c: sent marking only on accepted launch;
                // a not-ready Parent lane leaves the pending
                // latch held for retry.
                if self.v2_exec_store_data.try_call(s.v2_std_req).is_some() {
                    delta.v2_sc_std_exec[delta.v2_sc_std_exec_cnt] = si;
                    delta.v2_sc_std_exec_cnt = delta.v2_sc_std_exec_cnt.wrapping_add(1);
                }
            }
            si = si.wrapping_add(1);
        }

        // 4b. Scalar STA -> v2_exec_store_addr (up to 2/cycle, backpressured by StoreUnitCL::scalar_sta_q).
        let sta_budget = self.v2_su_sta_free.call(()).saturating_sub(4).min(2);
        let mut si = 0usize;
        while si < SQ_SZ && delta.v2_sc_sta_exec_cnt < sta_budget {
            let s = self.sq[si];
            if s.valid
                && !s.is_vec
                && !s.is_fence_store
                && s.v2_sta_pending
                && !s.v2_sta_sent
                && !(sq_active && s.tid == sq_req.tid && !s.can_wb && s.alloc_no > sq_req.boundary_alloc_no)
            {
                if self.v2_psq_sta_settled.call((s.tid, s.v2_vsq_pos)) {
                    // DEV-S5d store replay: STA already settled
                    // in PSQ, so this pending latch is a replay
                    // re-presentation. Mark sent without firing;
                    // a duplicate STA allocates a second PSQ
                    // chain. STD re-presentation (4a) is the
                    // idempotent half. A replay-freed victim
                    // reports sta_done false and re-fires here.
                    delta.v2_sc_sta_exec[delta.v2_sc_sta_exec_cnt] = si;
                    delta.v2_sc_sta_exec_cnt = delta.v2_sc_sta_exec_cnt.wrapping_add(1);
                    si = si.wrapping_add(1);
                    continue;
                }
                let mut req = s.v2_sta_req;
                let vctx = self.csr_vm_read.call(s.tid);
                req.priv_mode = vctx.cur_priv;
                if self.v2_exec_store_addr.try_call(req).is_some() {
                    delta.v2_sc_sta_exec[delta.v2_sc_sta_exec_cnt] = si;
                    delta.v2_sc_sta_exec_cnt = delta.v2_sc_sta_exec_cnt.wrapping_add(1);
                }
            }
            si = si.wrapping_add(1);
        }

        // 4c. Scalar Load -> v2_exec_load (up to LOAD_PORTS = 2/cycle, backpressured by LoadUnitCL::scalar_ld_q).
        let ld_budget = self.v2_lu_ld_free.call(()).saturating_sub(LOAD_PORTS * 2).min(LOAD_PORTS);
        let mut li = 0usize;
        while li < LQ_SZ && delta.v2_sc_ld_exec_cnt < ld_budget {
            let e = self.lq[li];
            if e.valid
                && !e.is_vec
                && e.v2_sc_exec_pending
                && !e.v2_sc_exec_sent
                && !e.completed
                && !(sq_active && e.tid == sq_req.tid && e.alloc_no > sq_req.boundary_alloc_no)
            {
                let mut blocked = false;
                // AMO load-half waits for its paired store-half STA+STD in PSQ so W18 finds ps_idx & rs2_data.
                if e.is_atomic && e.has_amo_sq {
                    let sidx = e.amo_sq_idx;
                    if sidx < SQ_SZ && self.sq[sidx].valid {
                        let s = self.sq[sidx];
                        if !s.fault_info.fault_valid {
                            if !s.v2_sta_sent
                                || !s.v2_std_sent
                                || !self.v2_psq_sta_settled.call((e.tid, s.v2_vsq_pos))
                            {
                                blocked = true;
                            }
                        }
                    }
                }
                // Check older SQ stores for architectural barriers (FENCE) and LR/AMO ordering
                // (DEV-03 conservative drain gate retired: scalar<->vector STLF + RAW handles data deps).
                if !blocked {
                    let mut sk = 0usize;
                    while sk < SQ_SZ {
                        let s = self.sq[sk];
                        if s.valid && s.tid == e.tid && s.sq_alloc < e.sq_snap && !s.drain_completed {
                            let is_own_amo = e.has_amo_sq && e.amo_sq_idx == sk;
                            if !is_own_amo
                                && (e.is_lr
                                    || e.is_atomic
                                    || (s.is_fence_store && s.barrier))
                            {
                                blocked = true;
                                break;
                            }
                        }
                        sk = sk.wrapping_add(1);
                    }
                }
                if !blocked {
                    if self.v2_exec_load.try_call(e.v2_sc_exec_req).is_some() {
                        delta.v2_sc_ld_exec[delta.v2_sc_ld_exec_cnt] = li;
                        delta.v2_sc_ld_exec_cnt = delta.v2_sc_ld_exec_cnt.wrapping_add(1);
                    }
                }
            }
            li = li.wrapping_add(1);
        }

        // 4d. Vector Load -> v2_exec_vec_load (DEV-S5d: pacing
        // deleted; the lane skid chain holds a launch the
        // Parent lane cannot accept, and the FENCE gate below
        // holds a launch behind an undrained fence).
        {
            let mut best_li = LQ_SZ;
            let mut best_alloc = i64::MAX;
            let mut vli = 0usize;
            while vli < LQ_SZ {
                let e = self.lq[vli];
                if e.valid
                    && e.is_vec
                    && e.v2_exec_pending
                    && !e.v2_exec_sent
                    && !e.completed
                    && !(sq_active && e.tid == sq_req.tid && e.alloc_no > sq_req.boundary_alloc_no)
                {
                    let mut blocked_by_barrier = false;
                    let mut sk = 0usize;
                    while sk < SQ_SZ {
                        let s = self.sq[sk];
                        if s.valid
                            && s.tid == e.tid
                            && s.sq_alloc < e.sq_snap
                            && !s.drain_completed
                            && s.is_fence_store
                            && s.barrier
                        {
                            blocked_by_barrier = true;
                            break;
                        }
                        sk = sk.wrapping_add(1);
                    }
                    if !blocked_by_barrier && e.alloc_no < best_alloc {
                        best_alloc = e.alloc_no;
                        best_li = vli;
                    }
                }
                vli = vli.wrapping_add(1);
            }
            if best_li < LQ_SZ
                && self
                    .v2_exec_vec_load
                    .try_call(self.lq[best_li].v2_exec_req)
                    .is_some()
            {
                delta.v2_vec_ld_exec_valid = true;
                delta.v2_vec_ld_exec_slot = best_li;
            }
        }

        // 4e. Vector Store -> v2_exec_store_data + v2_exec_vec_store
        // (DEV-S5d: pacing deleted; lane skid chain holds).
        {
            let mut best_si = SQ_SZ;
            let mut best_alloc = i64::MAX;
            let mut vsi = 0usize;
            while vsi < SQ_SZ {
                let s = self.sq[vsi];
                if s.valid
                    && s.is_vec
                    && s.v2_exec_pending
                    && !s.v2_exec_sent
                    && !(sq_active && s.tid == sq_req.tid && !s.can_wb && s.alloc_no > sq_req.boundary_alloc_no)
                {
                    if s.alloc_no < best_alloc {
                        best_alloc = s.alloc_no;
                        best_si = vsi;
                    }
                }
                vsi = vsi.wrapping_add(1);
            }
            // DEV-S5c: both lane callees ready before either
            // fires, so a held vector-store lane retries
            // atomically without a duplicate store-data launch.
            if best_si < SQ_SZ
                && self.v2_psq_sta_settled.call((
                    self.sq[best_si].tid,
                    self.sq[best_si].v2_vsq_pos,
                ))
            {
                // DEV-S5d store replay, vector arm: STA plan
                // already settled in PSQ (sta_done or declared
                // zero-participation); re-present store data
                // only, never a duplicate vector STA plan.
                if self.v2_exec_store_data.try_call(self.sq[best_si].v2_std_req).is_some() {
                    delta.v2_vec_st_exec_valid = true;
                    delta.v2_vec_st_exec_slot = best_si;
                }
            } else if best_si < SQ_SZ
                && self.v2_exec_store_data.rdy()
                && self.v2_exec_vec_store.rdy()
            {
                assert!(self.v2_exec_store_data.try_call(self.sq[best_si].v2_std_req).is_some(), "DEV2-S3 exactly-once: v2_exec_store_data refused a payload (callee capacity below producer rate)");
                assert!(self.v2_exec_vec_store.try_call(self.sq[best_si].v2_exec_req).is_some(), "DEV2-S3 exactly-once: v2_exec_vec_store refused a payload (callee capacity below producer rate)");
                delta.v2_vec_st_exec_valid = true;
                delta.v2_vec_st_exec_slot = best_si;
            }
        }

        // 5. Forward non_spec_release (mapped to the extended v2_rob_idx key) to LsqV2ParentCL.
        if self.pending_non_spec.valid() {
            let ridx = self.pending_non_spec.peek();
            let mut found = false;
            let mut sj = 0usize;
            while sj < SQ_SZ {
                let s = self.sq[sj];
                if s.valid && s.rob_idx == ridx {
                    if !s.is_sc || (s.data_valid && s.v2_std_sent) {
                        assert!(self.v2_non_spec.try_call((s.tid, s.v2_rob_idx)).is_some(), "DEV2-S3 exactly-once: v2_non_spec refused a payload (callee capacity below producer rate)");
                        if delta.v2_non_spec_sq_cnt < 4 {
                            delta.v2_non_spec_sq[delta.v2_non_spec_sq_cnt] = sj;
                            delta.v2_non_spec_sq_cnt = delta.v2_non_spec_sq_cnt.wrapping_add(1);
                        }
                    }
                    found = true;
                    break;
                }
                sj = sj.wrapping_add(1);
            }
            if !found {
                let mut lj = 0usize;
                while lj < LQ_SZ {
                    let e = self.lq[lj];
                    if e.valid && e.rob_idx == ridx {
                        assert!(self.v2_non_spec.try_call((e.tid, e.v2_rob_idx)).is_some(), "DEV2-S3 exactly-once: v2_non_spec refused a payload (callee capacity below producer rate)");
                        break;
                    }
                    lj = lj.wrapping_add(1);
                }
            }
        }
        // Also release any SC whose non_spec_release arrived before STD finished.
        let mut sj = 0usize;
        while sj < SQ_SZ && delta.v2_non_spec_sq_cnt < 4 {
            let s = self.sq[sj];
            if s.valid
                && s.is_sc
                && s.non_spec_pending
                && !s.non_spec_sent
                && s.data_valid
                && s.v2_std_sent
            {
                assert!(self.v2_non_spec.try_call((s.tid, s.v2_rob_idx)).is_some(), "DEV2-S3 exactly-once: v2_non_spec refused a payload (callee capacity below producer rate)");
                delta.v2_non_spec_sq[delta.v2_non_spec_sq_cnt] = sj;
                delta.v2_non_spec_sq_cnt = delta.v2_non_spec_sq_cnt.wrapping_add(1);
            }
            sj = sj.wrapping_add(1);
        }

        // 6. Drain staged v2 MMU, D-Cache Load PA, and D-Cache Store PA requests.
        let mut m_i = 0usize;
        while m_i < self.v2_mmu_len && self.translate_req.rdy() {
            let mr = self.v2_mmu_q[m_i];
            let vctx = self.csr_vm_read.call(mr.tid);
            // Clamp TranslateReq::size so PMA checks never cross a cache-line / page boundary.
            let line_rem = 64u64.wrapping_sub(mr.vaddr & 63u64);
            let req_sz = if line_rem < 8 { line_rem as u8 } else { 8u8 };
            let mut tr = pure::build_translate_req(
                V2_TAG_BIT | (mr.tag & 0x7FFF),
                mr.vaddr,
                mr.tid,
                mr.cmd,
                self.state_epoch[mr.tid],
                mr.force_virt,
                req_sz,
                vctx,
            );
            tr.tlb_hint = mr.tlb_hint as u64;
            self.translate_req.call(tr);
            m_i = m_i.wrapping_add(1);
        }
        delta.v2_mmu_sent = m_i;

        let mut sp_i = 0usize;
        while sp_i < self.v2_st_pa_len && self.dcache_store_pa_req.rdy() {
            let sr = self.v2_st_pa_q[sp_i];
            if sr.tid < NT && ord_live[sr.tid] {
                break;
            }
            let sr_order = sr.order;
            if sr.tid < NT && sr_order >= ord_next[sr.tid] {
                ord_next[sr.tid] = sr_order.wrapping_add(1);
            }
            assert!(sr.idx < V2_DC_IDX_BIT, "core_adapter: store idx aliases V2_DC_IDX_BIT");
            let enc_idx = V2_DC_IDX_BIT | (sr.idx & 0x7FFF);
            let (exact_pa, scalar_data) = if sr.cbo_type == CBO_NONE {
                pure::extract_drain_pa_and_data(sr.phys_addr, &sr.beat.bank_map, &sr.beat.data)
            } else {
                (sr.phys_addr, 0u64)
            };
            self.dcache_store_pa_req.call(StoreToDCacheReq { space: 0,tid: sr.tid, order: sr_order,
                phys_addr: exact_pa,
                size: sr.size,
                data: scalar_data,
                cbo_type: sr.cbo_type,
                idx: enc_idx,
                is_frag1: sr.is_frag1,
                memory_type: sr.memory_type,
                barrier: sr.barrier,
                beat_data: sr.beat.data,
                bank_map: pure::to_dcache_bank_map(&sr.beat.bank_map),
                use_bank_map: true,
                excl: sr.excl,
            });
            sp_i = sp_i.wrapping_add(1);
        }
        delta.v2_st_pa_sent = sp_i;

        let mut af_i = 0usize;
        while af_i < self.v2_afault_len && self.async_fault_record.rdy() {
            self.async_fault_record.call(self.v2_afault_q[af_i]);
            af_i = af_i.wrapping_add(1);
        }
        delta.v2_afault_sent = af_i;

        let mut lp_i = 0usize;
        while lp_i < self.v2_ld_pa_len && self.dcache_load_req.rdy() {
            let lr = self.v2_ld_pa_q[lp_i];
            if lr.tid < NT && ord_live[lr.tid] {
                break;
            }
            let lr_order = lr.order;
            if lr.tid < NT && lr_order >= ord_next[lr.tid] {
                ord_next[lr.tid] = lr_order.wrapping_add(1);
            }
            assert!(lr.idx < V2_DC_IDX_BIT, "core_adapter: load idx aliases V2_DC_IDX_BIT");
            assert!(lr.lane < LOAD_PORTS, "core_adapter: independent load lane out of range");
            self.dcache_load_req.call(LoadToDCacheReq { lane: lr.lane, space: 0,tid: lr.tid, order: lr_order,
                paddr: lr.paddr,
                size: if lr.size > 0 { lr.size } else { 16 },
                idx: V2_DC_IDX_BIT | (lr.idx & 0x7FFF),
                is_frag1: lr.is_frag1,
                memory_type: lr.memory_type,
                cflow_hint: lr.cflow_hint,
                bank_map: pure::to_dcache_bank_map(&lr.bank_map),
                use_bank_map: true,
                excl: lr.excl,
            });
            lp_i = lp_i.wrapping_add(1);
        }
        delta.v2_ld_pa_sent = lp_i;

        // 7. Forward incoming MMU translate results and D-Cache load/store responses to LsqV2Subsystem.
        for tr in self.pending_xlate_res.iter() {
            if (tr.tag & V2_TAG_BIT) != 0 {
                // Direct data TLB result: the MMU answer goes to
                // the parent unchanged, with its memory type and
                // answer-source bit. No join stands in between.
                let raw_tag = tr.tag & 0x7FFF;
                let is_sq =
                    (raw_tag.wrapping_shr((self.req_tag_idx_w + 1) as u32) & 1) != 0;
                assert!(self.v2_dtlb_resp.try_call(DtlbTranslateResult {
                    nack: false,
                    tag: raw_tag,
                    paddr: tr.paddr,
                    fault: tr.fault,
                    l1_hit: tr.l1_hit,
                    l1_data: tr.l1_data,
                    memory_type: tr.memory_type,
                    tlb_hint: tr.tlb_hint as u32,
                    is_sq,
                }).is_some(), "DEV2-S3 exactly-once: v2_dtlb_resp refused a payload (callee capacity below producer rate)");
            }
        }
        for resp in self.pending_dc_load_resp.iter() {
            if (resp.idx & V2_DC_IDX_BIT) != 0 {
                let mut beat = CFLOW_BEAT_EMPTY;
                beat.data = resp.beat_data;
                assert!(self.v2_dc_load_resp.try_call(LoadPaResp {
                    valid: true,
                    idx: resp.idx & 0x7FFF,
                    is_frag1: resp.is_frag1,
                    beat,
                    fault: resp.fault,
                    cflow_hint: resp.cflow_hint,
                    exok: resp.exok,
                }).is_some(), "DEV2-S3 exactly-once: v2_dc_load_resp refused a payload (callee capacity below producer rate)");
            }
        }
        for sc in self.pending_dc_store_comp.iter() {
            if (sc.idx & V2_DC_IDX_BIT) != 0 {
                assert!(self.v2_dc_store_resp.try_call(PsqDcacheRespIn {
                    tag_idx: sc.idx & 0x7FFF,
                    fault: sc.fault,
                    exok: sc.fault == 0,
                }).is_some(), "DEV2-S3 exactly-once: v2_dc_store_resp refused a payload (callee capacity below producer rate)");
            }
        }

        // 8. Drain staged scalar responses (loads, STA completions/faults, SC verdicts) to IEW/ROB.
        let mut sr_i = 0usize;
        while sr_i < self.v2_sc_resp_len && self.lsq_execute_resp.rdy() {
            let sr = self.v2_sc_resp_q[sr_i];
            if !sr.is_store {
                // Scalar load response
                let mut j = 0usize;
                while j < LQ_SZ {
                    let e = self.lq[j];
                    if e.valid && !e.is_vec && !e.completed && e.tid == sr.tid && e.v2_rob_idx == sr.rob_idx {
                        let val = if sr.fault.fault_valid {
                            0u64
                        } else {
                            pure::finalize_scalar_load_data(sr.data, e.mem_size, e.dest_phys_reg)
                        };
                        self.lsq_execute_resp
                            .call(pure::build_load_resp(&e, val, sr.fault));
                        if self.fu_real_complete.rdy() {
                            self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                        }
                        if e.dest_valid && !sr.fault.fault_valid && self.sb_set_reg.rdy() {
                            self.sb_set_reg.call(e.dest_phys_reg);
                        }
                        if delta.sc_ld_done_cnt < 4 {
                            delta.sc_ld_done[delta.sc_ld_done_cnt] = j;
                            delta.sc_ld_done_cnt = delta.sc_ld_done_cnt.wrapping_add(1);
                        }
                        break;
                    }
                    j = j.wrapping_add(1);
                }
            } else {
                // Scalar store / SC / CBO response
                let mut j = 0usize;
                while j < SQ_SZ {
                    let s = self.sq[j];
                    if s.valid && !s.is_vec && s.tid == sr.tid && s.v2_rob_idx == sr.rob_idx {
                        if sr.is_sc {
                            if !s.sc_resolved {
                                self.lsq_execute_resp
                                    .call(pure::build_store_resp(&s, sr.data, sr.fault));
                                if self.fu_real_complete.rdy() {
                                    self.fu_real_complete.call((s.cluster_id, s.iq_local_id));
                                    if delta.sc_rc_sent_cnt < 4 {
                                        delta.sc_rc_sent[delta.sc_rc_sent_cnt] = j;
                                        delta.sc_rc_sent_cnt = delta.sc_rc_sent_cnt.wrapping_add(1);
                                    }
                                }
                                if s.dest_valid && !sr.fault.fault_valid && self.sb_set_reg.rdy() {
                                    self.sb_set_reg.call(s.dest_phys_reg);
                                }
                                if delta.sc_res_cnt < 4 {
                                    delta.sc_res[delta.sc_res_cnt] = (j, sr.fault);
                                    delta.sc_res_cnt = delta.sc_res_cnt.wrapping_add(1);
                                }
                            }
                        } else if sr.fault.fault_valid {
                            if !s.is_atomic && !s.exec_resp_sent {
                                self.lsq_execute_resp
                                    .call(pure::build_store_resp(&s, 0, sr.fault));
                                if delta.st_resp_cnt < 8 {
                                    delta.st_resp[delta.st_resp_cnt] = j;
                                    delta.st_resp_cnt = delta.st_resp_cnt.wrapping_add(1);
                                }
                            }
                            if delta.st_sta_rcvd_cnt < 4 {
                                delta.st_sta_rcvd[delta.st_sta_rcvd_cnt] = (j, sr.fault);
                                delta.st_sta_rcvd_cnt = delta.st_sta_rcvd_cnt.wrapping_add(1);
                            }
                        } else if delta.st_sta_rcvd_cnt < 4 {
                            delta.st_sta_rcvd[delta.st_sta_rcvd_cnt] = (j, FAULT_NONE);
                            delta.st_sta_rcvd_cnt = delta.st_sta_rcvd_cnt.wrapping_add(1);
                        }
                        break;
                    }
                    j = j.wrapping_add(1);
                }
            }
            sr_i = sr_i.wrapping_add(1);
        }
        delta.v2_sc_resp_sent = sr_i;

        // Wakeup correction signals to IQ: early pop held for
        // composed data-path alignment (see queue state), NACK
        // retraction, compensating real for dropped passes. A
        // NACK matching a held early pop cancels both; the IQ
        // never saw the pop, so no retraction is owed there.
        let mut drop_mask = 0u32;
        let mut wk_i = 0usize;
        while wk_i < self.v2_wakeup_len {
            let wk = self.v2_wakeup_q[wk_i];
            if wk.kind != WAKE_EARLY && drop_mask & (1u32 << wk_i) == 0 {
                let mut held_at = 16usize;
                let mut hj = 0usize;
                while hj < wk_i {
                    let h = self.v2_wakeup_q[hj];
                    if h.kind == WAKE_EARLY
                        && h.cluster_id == wk.cluster_id
                        && h.iq_local_id == wk.iq_local_id
                        && drop_mask & (1u32 << hj) == 0
                    {
                        held_at = hj;
                        break;
                    }
                    hj += 1;
                }
                if wk.kind == WAKE_NACK && held_at < 16 {
                    drop_mask |= (1u32 << wk_i) | (1u32 << held_at);
                } else if wk.kind == WAKE_NACK {
                    if self.fu_nack.rdy() {
                        self.fu_nack.call((wk.cluster_id, wk.iq_local_id));
                        drop_mask |= 1u32 << wk_i;
                    }
                } else if self.fu_real_complete.rdy() {
                    self.fu_real_complete.call((wk.cluster_id, wk.iq_local_id));
                    drop_mask |= 1u32 << wk_i;
                    if held_at < 16 {
                        drop_mask |= 1u32 << held_at;
                    }
                }
            }
            wk_i += 1;
        }
        let mut wk_i = 0usize;
        while wk_i < self.v2_wakeup_len {
            let wk = self.v2_wakeup_q[wk_i];
            if wk.kind == WAKE_EARLY
                && self.v2_wakeup_age[wk_i] >= 3
                && drop_mask & (1u32 << wk_i) == 0
                && self.fu_early_complete.rdy()
            {
                self.fu_early_complete.call(FUEarlyCompleteMsg {
                    cluster_id: wk.cluster_id,
                    iq_local_id: wk.iq_local_id,
                    seqnum: ProbeVal::new(0),
                });
                drop_mask |= 1u32 << wk_i;
            }
            wk_i += 1;
        }
        delta.v2_wakeup_drop_mask = drop_mask;

        // Emit normal scalar + vector store execute responses once STA + STD (or CBO) AND RAW P0->P3 settle (VSQ §3.2).
        let mut sri = 0usize;
        while sri < SQ_SZ && delta.st_resp_cnt < 8 {
            let s = self.sq[sri];
            if s.valid
                && ((!s.is_vec && s.sta_resp_rcvd) || (s.is_vec && s.v2_exec_sent))
                && (s.data_valid || s.cache_maintenance)
                && !s.fault_info.fault_valid
                && !s.is_sc
                && !s.is_atomic
                && !s.is_fence_store
                && !s.exec_resp_sent
                && !self.state_viol_hold[s.tid].valid
                && self.v2_psq_raw_settled.call(PsqUopKey { tid: s.tid, vsq_pos: s.v2_vsq_pos })
                && self.lsq_execute_resp.rdy()
            {
                self.lsq_execute_resp
                    .call(pure::build_store_resp(&s, 0, FAULT_NONE));
                delta.st_resp[delta.st_resp_cnt] = sri;
                delta.st_resp_cnt = delta.st_resp_cnt.wrapping_add(1);
            }
            sri = sri.wrapping_add(1);
        }

        // Vector load completions from MergeBuffer.
        let mut vr_i = 0usize;
        while vr_i < self.v2_vec_resp_len && self.lsq_execute_resp.rdy() {
            let vr = self.v2_vec_resp_q[vr_i];
            let mut j = 0usize;
            while j < LQ_SZ {
                let e = self.lq[j];
                if e.valid && e.is_vec && !e.completed && e.tid == vr.tid && e.v2_lq_idx == vr.entry_id {
                    self.lsq_execute_resp
                        .call(pure::build_vec_load_resp(&e, e.vec_accum, vr.fault_info));
                    if self.fu_real_complete.rdy() {
                        self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                    }
                    if e.dest_valid && !vr.fault_info.fault_valid && self.sb_set_reg.rdy() {
                        self.sb_set_reg.call(e.dest_phys_reg);
                    }
                    if delta.vec_ld_done_cnt < 4 {
                        delta.vec_ld_done[delta.vec_ld_done_cnt] = j;
                        delta.vec_ld_done_cnt = delta.vec_ld_done_cnt.wrapping_add(1);
                    }
                    break;
                }
                j = j.wrapping_add(1);
            }
            vr_i = vr_i.wrapping_add(1);
        }
        delta.v2_vec_resp_sent = vr_i;

        // Vector store execute responses are gated above on v2_exec_sent + v2_psq_raw_settled (VSQ §3.2).

        // 9. Forward load commits (scalar + vector) to LsqV2ParentCL.
        if self.pending_cmt_loads.valid() {
            let cl = self.pending_cmt_loads.peek();
            if cl.tid < NT {
                let base = cl.tid.wrapping_mul(self.lq_pt);
                let mut found = false;
                let mut max_pos = 0u64;
                let mut max_seq = ProbeVal::new(0u64);
                let mut last_rob = 0u32;
                let mut k = 0usize;
                while k < self.lq_count[cl.tid] {
                    let hidx = base.wrapping_add(self.lq_head[cl.tid].wrapping_add(k) % self.lq_pt);
                    let e = self.lq[hidx];
                    if e.valid && e.alloc_no <= cl.up_to_alloc_no {
                        found = true;
                        max_pos = e.v2_lq_pos;
                        max_seq = e.seqnum;
                        last_rob = e.v2_rob_idx;
                    } else {
                        break;
                    }
                    k = k.wrapping_add(1);
                }
                // W47: committing load overwriting an NC SC
                // held dest marks dest_release_pending.
                {
                    let held = self.v2_held_dests.call(cl.tid);
                    if held.len > 0 {
                        let mut k2 = 0usize;
                        while k2 < self.lq_count[cl.tid] {
                            let hidx = base
                                .wrapping_add(self.lq_head[cl.tid].wrapping_add(k2) % self.lq_pt);
                            let e = self.lq[hidx];
                            if e.valid && e.alloc_no <= cl.up_to_alloc_no && e.dest_valid {
                                let mut hi = 0usize;
                                while hi < held.len {
                                    let hd = held.items[hi];
                                    if hd.valid && hd.dest_phys_reg == e.dest_phys_reg {
                                        let mut si = 0usize;
                                        while si < SQ_SZ {
                                            let se = self.sq[si];
                                            if se.valid
                                                && se.tid == cl.tid
                                                && se.v2_vsq_pos == hd.pos
                                                && se.alloc_no < e.alloc_no
                                            {
                                                assert!(self.v2_dest_rel.try_call(
                                                    VsqEntryRef {
                                                        tid: cl.tid,
                                                        pos: hd.pos,
                                                    },
                                                ).is_some(), "DEV2-S3 exactly-once: v2_dest_rel refused a payload (callee capacity below producer rate)");
                                            }
                                            si = si.wrapping_add(1);
                                        }
                                    }
                                    hi = hi.wrapping_add(1);
                                }
                            }
                            k2 = k2.wrapping_add(1);
                        }
                    }
                }
                if found {
                    let vctx = self.csr_vm_read.call(cl.tid);
                    assert!(self.v2_commit_loads.try_call(ParentCommitLoadsReq {
                        tid: cl.tid,
                        youngest_seqnum: max_seq,
                        retire_pos: max_pos as i64,
                        rob_idx: last_rob,
                        commit_priv: vctx.cur_priv,
                    }).is_some(), "DEV2-S3 exactly-once: v2_commit_loads refused a payload (callee capacity below producer rate)");
                }
            }
        }

        // 10. Forward store commits (scalar + vector + placeholders) to LsqV2ParentCL & track drain completion.
        let cmt_st_valid = self.pending_cmt_stores.valid();
        let cmt_st_req = if cmt_st_valid {
            self.pending_cmt_stores.peek()
        } else {
            SQCommitStoresReq { tid: 0, up_to_alloc_no: -1 }
        };
        let mut t = 0usize;
        while t < NT {
            let base = t.wrapping_mul(self.sq_pt);
            let mut scanned = 0usize;
            let cmt_delta_start = delta.v2_st_cmt_cnt;
            let mut rh = [0u32; 8];
            let mut rh_len = 0usize;
            let mut rh_max_pos = 0u64;
            let mut rh_max_seq = ProbeVal::new(0u64);
            while scanned < self.sq_count[t] {
                let hidx = base.wrapping_add(self.sq_head[t].wrapping_add(scanned) % self.sq_pt);
                let s = self.sq[hidx];
                scanned = scanned.wrapping_add(1);
                if !s.valid {
                    continue;
                }
                let eff_can_wb = s.can_wb
                    || (cmt_st_valid && cmt_st_req.tid == t && s.alloc_no <= cmt_st_req.up_to_alloc_no);
                if !eff_can_wb {
                    break;
                }
                if s.drain_completed || s.fault_info.fault_valid {
                    continue;
                }
                let ve = self.v2_vsq_entry_read.call(VsqEntryRef {
                    tid: t,
                    pos: s.v2_vsq_pos,
                });
                if s.is_fence_store && !ve.barrier_processed && !s.non_spec_sent && delta.v2_non_spec_sq_cnt < 4 {
                    assert!(self.v2_non_spec.try_call((t, s.v2_rob_idx)).is_some(), "DEV2-S3 exactly-once: v2_non_spec refused a payload (callee capacity below producer rate)");
                    delta.v2_non_spec_sq[delta.v2_non_spec_sq_cnt] = hidx;
                    delta.v2_non_spec_sq_cnt = delta.v2_non_spec_sq_cnt.wrapping_add(1);
                    break;
                }
                // Fence order cut (PL2 spec 6.3): once the
                // placeholder is processed, every older selected
                // operation has been accounted for by the LSQ
                // gates; issue one cut covering all classes
                // (fence pred/succ bits are not carried past the
                // barrier flag) and hold successors until
                // `order_done`. Unbound `order_req` (no PL2 in
                // the composition) issues nothing and holds
                // nothing.
                if s.is_fence_store
                    && ve.barrier_processed
                    && !s.order_cut_sent
                    && !ord_live[t]
                    && self.order_req.rdy()
                    && self.v2_order_cut.rdy()
                    && delta.order_cut_sent_cnt < NT
                {
                    // Snapshot the Parent allocator: the cut
                    // includes paired predecessors, and the
                    // Parent holds paired successors from
                    // this cycle until the release forward.
                    let cut = self.v2_order_cut.call(t);
                    self.order_req.call(OrderReq {
                        tid: t,
                        cut,
                        pred: ORDER_CLASS_CACHEABLE | ORDER_CLASS_NC | ORDER_CLASS_IO,
                        succ: ORDER_CLASS_CACHEABLE | ORDER_CLASS_NC | ORDER_CLASS_IO,
                        id: cut as usize,
                    });
                    ord_live[t] = true;
                    ord_live_set[t] = true;
                    delta.order_cut_id[t] = cut as usize;
                    if cut >= ord_next[t] {
                        ord_next[t] = cut.wrapping_add(1);
                    }
                    delta.order_cut_sent[delta.order_cut_sent_cnt] = hidx;
                    delta.order_cut_sent_cnt = delta.order_cut_sent_cnt.wrapping_add(1);
                }
                if !ve.retired {
                    let ready_for_retire = if s.is_fence_store {
                        ve.barrier_processed
                    } else {
                        ve.executed
                    };
                    if ready_for_retire && rh_len < 4 && delta.v2_st_cmt_cnt < 4 {
                        rh[rh_len] = s.v2_rob_idx;
                        rh_len = rh_len.wrapping_add(1);
                        rh_max_pos = s.v2_vsq_pos;
                        rh_max_seq = s.seqnum;
                        delta.v2_st_cmt[delta.v2_st_cmt_cnt] = hidx;
                        delta.v2_st_cmt_cnt = delta.v2_st_cmt_cnt.wrapping_add(1);
                    } else {
                        break;
                    }
                } else if !s.drain_completed && delta.v2_st_done_cnt < 4 {
                    let drained = (s.is_fence_store && (ve.retired || !ve.allocated))
                        || (ve.zero_participation && ve.retired)
                        || !ve.allocated
                        || (self.v2_st_pa_len == 0
                            && self.v2_st_inflight == 0
                            && self.v2_psq_drained.call((t, s.v2_vsq_pos)));
                    if drained {
                        delta.v2_st_done[delta.v2_st_done_cnt] = hidx;
                        delta.v2_st_done_cnt = delta.v2_st_done_cnt.wrapping_add(1);
                    }
                }
            }
            // W47: committing store overwriting an NC SC
            // held dest marks dest_release_pending.
            if cmt_st_valid && cmt_st_req.tid == t {
                let held = self.v2_held_dests.call(t);
                if held.len > 0 {
                    let mut k2 = 0usize;
                    while k2 < self.sq_count[t] {
                        let hidx =
                            base.wrapping_add(self.sq_head[t].wrapping_add(k2) % self.sq_pt);
                        let e = self.sq[hidx];
                        if e.valid && e.alloc_no <= cmt_st_req.up_to_alloc_no && e.dest_valid {
                            let mut hi = 0usize;
                            while hi < held.len {
                                let hd = held.items[hi];
                                if hd.valid
                                    && hd.dest_phys_reg == e.dest_phys_reg
                                    && hd.pos != e.v2_vsq_pos
                                {
                                    let mut si = 0usize;
                                    while si < SQ_SZ {
                                        let se = self.sq[si];
                                        if se.valid
                                            && se.tid == t
                                            && se.v2_vsq_pos == hd.pos
                                            && se.alloc_no < e.alloc_no
                                        {
                                            assert!(self.v2_dest_rel.try_call(VsqEntryRef {
                                                tid: t,
                                                pos: hd.pos,
                                            }).is_some(), "DEV2-S3 exactly-once: v2_dest_rel refused a payload (callee capacity below producer rate)");
                                        }
                                        si = si.wrapping_add(1);
                                    }
                                }
                                hi = hi.wrapping_add(1);
                            }
                        }
                        k2 = k2.wrapping_add(1);
                    }
                }
            }
            if rh_len > 0
                && self
                    .v2_commit_stores
                    .try_call(ParentCommitStoresReq {
                        tid: t,
                        youngest_seqnum: rh_max_seq,
                        retire_pos: rh_max_pos as i64,
                        rob_head_len: rh_len,
                        rob_heads: rh,
                    })
                    .is_none()
            {
                // Not accepted: heads stay unmarked and
                // re-present next cycle (DEV2-S3).
                delta.v2_st_cmt_cnt = cmt_delta_start;
            }
            t = t.wrapping_add(1);
        }

        // 11. Forward squash to LsqV2ParentCL whenever any live LQ/SQ entry is squashed.
        if sq_active {
            let tid = sq_req.tid;
            if tid < NT {
                let mut any_v2_sq = false;
                let mut oldest_alloc = i64::MAX;
                let mut boundary_rob = 0u32;
                let mut lq_snap = self.v2_lq_enq_ptr[tid];
                let mut vsq_snap = self.v2_sq_enq_ptr[tid];

                let lbase = tid.wrapping_mul(self.lq_pt);
                let mut k = 0usize;
                while k < self.lq_pt {
                    let e = self.lq[lbase.wrapping_add(k)];
                    if e.valid && e.alloc_no > sq_req.boundary_alloc_no {
                        any_v2_sq = true;
                        if e.v2_lq_pos < lq_snap {
                            lq_snap = e.v2_lq_pos;
                        }
                        if e.alloc_no < oldest_alloc {
                            oldest_alloc = e.alloc_no;
                            boundary_rob = e.v2_rob_idx;
                        }
                    }
                    k = k.wrapping_add(1);
                }

                let sbase = tid.wrapping_mul(self.sq_pt);
                let mut j = 0usize;
                while j < self.sq_pt {
                    let s = self.sq[sbase.wrapping_add(j)];
                    if s.valid && !s.can_wb && s.alloc_no > sq_req.boundary_alloc_no {
                        any_v2_sq = true;
                        if s.v2_vsq_pos < vsq_snap {
                            vsq_snap = s.v2_vsq_pos;
                        }
                        if s.alloc_no < oldest_alloc {
                            oldest_alloc = s.alloc_no;
                            boundary_rob = s.v2_rob_idx;
                        }
                    }
                    j = j.wrapping_add(1);
                }

                if any_v2_sq {
                    assert!(self.v2_squash.try_call(ParentSquashReq {
                        tid,
                        boundary_rob_idx: boundary_rob,
                        vsq_snap_pos: vsq_snap,
                        lq_snap_pos: lq_snap,
                        include_inst: true,
                    }).is_some(), "DEV2-S3 exactly-once: v2_squash refused a payload (callee capacity below producer rate)");
                    delta.v2_squash_sent[tid] = true;
                }
            }
        }

        // 12. Drain queued kill-rc fu_real_completes (CA-2a bounded drain queue).
        let mut kd = 0usize;
        while kd < self.state_kill_rc_len && kd < 4 && self.fu_real_complete.rdy() {
            self.fu_real_complete.call(self.state_kill_rc[kd]);
            kd = kd.wrapping_add(1);
        }
        delta.kill_rc_drained = kd;

        // Dispatch free counts are combinational port reads
        // (DEV-S6); no free-count sampling step exists.
        delta.order_next = ord_next;
        // order_live in the delta marks only cuts issued this
        // cycle (set at issue below via ord_live_set).
        delta.order_live = ord_live_set;
        self.next_issue.set(delta);
    }

    // ---- COMMIT: update bridge metadata & staged queues ----

    #[commit]
    pub fn commit_state(&mut self) {
        let issue_delta = self.next_issue.try_consume();

        // Clear 1-cycle recovery gate before applying new squash delta.
        let mut rt = 0usize;
        while rt < NT {
            self.v2_recovering[rt] = false;
            rt = rt.wrapping_add(1);
        }

        // 0. Violation acks & snoop drain.
        for tid in self.pending_viol_ack.drain() {
            if tid < NT && self.state_viol_hold[tid].valid {
                let h = self.state_viol_hold[tid];
                self.state_viol_acked[tid] = (
                    true,
                    h.sre_id,
                    pure::rob_extended_key(h.rob_gen, h.rob_idx),
                );
                self.state_viol_hold[tid] = IEW_CMT_LSQ_SQ_EMPTY;
                self.state_viol_ack_owed[tid] += 1;
            }
        }
        let _ = self.pending_snoop.try_consume();

        // 1. Squash (rolls back LQ tail and non-can_wb SQ tail, increments epoch).
        let sq_commit_opt = self.pending_squash.try_consume();
        if let Some(sq) = sq_commit_opt {
            let tid = sq.tid;
            if tid < NT {
                self.state_epoch[tid] = self.state_epoch[tid].wrapping_add(1);
                if self.state_viol_hold[tid].valid {
                    let h = self.state_viol_hold[tid];
                    self.state_viol_acked[tid] = (
                        true,
                        h.sre_id,
                        pure::rob_extended_key(h.rob_gen, h.rob_idx),
                    );
                    self.state_viol_hold[tid] = IEW_CMT_LSQ_SQ_EMPTY;
                    // Squash clearing a hold acks Parent
                    // (DEV2-S3), else Parent re-presents
                    // forever and blocks later violations.
                    self.state_viol_ack_owed[tid] += 1;
                }

                // Squash LQ entries with alloc_no > boundary_alloc_no.
                // Loads already sent to LsqV2ParentCL receive kill-rc via ext_kill_rc (CA-1);
                // loads still buffered in bridge (exec_received && !sent) get kill-rc here.
                let lbase = tid.wrapping_mul(self.lq_pt);
                let mut lq_sq = 0usize;
                let mut k = 0usize;
                while k < self.lq_pt {
                    let idx = lbase.wrapping_add(k);
                    if self.lq[idx].valid && self.lq[idx].alloc_no > sq.boundary_alloc_no {
                        let e = self.lq[idx];
                        let sent_to_v2 = e.v2_sc_exec_sent || e.v2_exec_sent;
                        if e.exec_received && !e.completed && !sent_to_v2 && self.state_kill_rc_len < 32 {
                            self.state_kill_rc[self.state_kill_rc_len] = (e.cluster_id, e.iq_local_id);
                            self.state_kill_rc_len = self.state_kill_rc_len.wrapping_add(1);
                        }
                        self.lq[idx] = CORE_LQ_EMPTY;
                        lq_sq = lq_sq.wrapping_add(1);
                    }
                    k = k.wrapping_add(1);
                }
                if lq_sq > 0 {
                    self.lq_count[tid] = self.lq_count[tid].saturating_sub(lq_sq);
                    self.lq_tail[tid] = self.lq_tail[tid]
                        .wrapping_add(self.lq_pt)
                        .wrapping_sub(lq_sq % self.lq_pt)
                        % self.lq_pt;
                }

                // Squash non-can_wb SQ entries with alloc_no > boundary_alloc_no.
                let sbase = tid.wrapping_mul(self.sq_pt);
                let mut sq_sq = 0usize;
                let mut j = 0usize;
                while j < self.sq_pt {
                    let idx = sbase.wrapping_add(j);
                    if self.sq[idx].valid
                        && !self.sq[idx].can_wb
                        && self.sq[idx].alloc_no > sq.boundary_alloc_no
                    {
                        let mut already_rc = false;
                        if let Some(d) = issue_delta {
                            let mut ri = 0usize;
                            while ri < d.sc_rc_sent_cnt {
                                if d.sc_rc_sent[ri] == idx {
                                    already_rc = true;
                                    break;
                                }
                                ri = ri.wrapping_add(1);
                            }
                        }
                        if self.sq[idx].is_sc
                            && self.sq[idx].exec_received
                            && !self.sq[idx].sc_resolved
                            && !self.sq[idx].fault_info.fault_valid
                            && !already_rc
                            && self.state_kill_rc_len < 32
                        {
                            self.state_kill_rc[self.state_kill_rc_len] =
                                (self.sq[idx].cluster_id, self.sq[idx].iq_local_id);
                            self.state_kill_rc_len = self.state_kill_rc_len.wrapping_add(1);
                        }
                        self.sq[idx] = CORE_SQ_EMPTY;
                        sq_sq = sq_sq.wrapping_add(1);
                    }
                    j = j.wrapping_add(1);
                }
                if sq_sq > 0 {
                    self.sq_count[tid] = self.sq_count[tid].saturating_sub(sq_sq);
                    self.sq_tail[tid] = self.sq_tail[tid]
                        .wrapping_add(self.sq_pt)
                        .wrapping_sub(sq_sq % self.sq_pt)
                        % self.sq_pt;
                }
            }
        }

        // 2. Dispatch inserts (LQ and SQ metadata).
        for (slot, sq_snap, req) in self.pending_ins_load.drain() {
            if let Some(sq) = sq_commit_opt {
                if req.tid == sq.tid && req.alloc_no > sq.boundary_alloc_no {
                    continue;
                }
            }
            let tid = req.tid;
            self.lq[slot] = CoreLqEntry {
                valid: true,
                tid,
                seqnum: req.seqnum,
                alloc_no: req.alloc_no,
                rob_idx: req.rob_idx,
                rob_gen: req.rob_gen,
                sre_id: req.sre_id.map(|v| v as i8).unwrap_or(-1),
                pc: req.pc,
                dest_phys_reg: req.dest_phys_reg,
                dest_valid: req.dest_valid,
                mem_size: req.mem_size,
                is_signed: req.is_signed,
                is_lr: req.is_lr,
                is_atomic: req.is_atomic,
                is_acquire: req.is_acquire,
                strictly_ordered: req.strictly_ordered,
                amo_sq_idx: req.sq_idx.unwrap_or(0),
                has_amo_sq: req.sq_idx.is_some(),
                force_virt: req.force_virt,
                load_execute: req.load_execute,
                sq_snap,
                is_vec: req.vec_uop.isvec,
                v2_rob_idx: pure::rob_extended_key(req.rob_gen, req.rob_idx),
                vec_uop: req.vec_uop,
                sib_total: req.sib_total,
                ..CORE_LQ_EMPTY
            };
            self.lq_tail[tid] = self.lq_tail[tid].wrapping_add(1) % self.lq_pt;
            self.lq_count[tid] = self.lq_count[tid].wrapping_add(1);
        }

        for (slot, sq_alloc, req) in self.pending_ins_store.drain() {
            if let Some(sq) = sq_commit_opt {
                if req.tid == sq.tid && req.alloc_no > sq.boundary_alloc_no {
                    continue;
                }
            }
            let tid = req.tid;
            self.sq[slot] = CoreSqEntry {
                valid: true,
                tid,
                seqnum: req.seqnum,
                alloc_no: req.alloc_no,
                sq_alloc,
                rob_idx: req.rob_idx,
                rob_gen: req.rob_gen,
                pc: req.pc,
                dest_phys_reg: req.dest_phys_reg,
                dest_valid: req.dest_valid,
                mem_size: req.mem_size,
                is_atomic: req.is_atomic,
                is_sc: req.is_sc,
                is_release: req.is_release,
                is_acquire: req.is_acquire,
                v2_lq_snap_pos: self.v2_lq_enq_ptr[tid],
                barrier: req.barrier,
                is_fence_store: req.is_fence_store,
                cache_maintenance: req.cache_maintenance,
                cbo_type: req.cbo_type,
                amo_op: req.amo_op,
                force_virt: req.force_virt,
                is_vec: req.vec_uop.isvec,
                v2_rob_idx: pure::rob_extended_key(req.rob_gen, req.rob_idx),
                vec_uop: req.vec_uop,
                ..CORE_SQ_EMPTY
            };
            self.sq_tail[tid] = self.sq_tail[tid].wrapping_add(1) % self.sq_pt;
            self.sq_count[tid] = self.sq_count[tid].wrapping_add(1);
            self.sq_alloc_counter[tid] = self.sq_alloc_counter[tid].wrapping_add(1);
        }

        // 3. Apply issue_delta from up_process (v2_lq_idx/pos, v2_vsq_id/pos, sent flags, queues).
        if let Some(d) = issue_delta {
            {
                let mut at = 0usize;
                while at < NT {
                    if d.viol_ack_sent[at] && self.state_viol_ack_owed[at] > 0 {
                        self.state_viol_ack_owed[at] -= 1;
                    }
                    at = at.wrapping_add(1);
                }
                if d.tlbi_fwd_sent && self.state_tlbi_fwd_len > 0 {
                    self.tlbi_fwd_done[self.state_tlbi_fwd_q[0]] = true;
                    let mut qi = 1usize;
                    while qi < self.state_tlbi_fwd_len {
                        self.state_tlbi_fwd_q[qi - 1] = self.state_tlbi_fwd_q[qi];
                        qi = qi.wrapping_add(1);
                    }
                    self.state_tlbi_fwd_len -= 1;
                }
            }
            {
                let mut t = 0usize;
                while t < NT {
                    if d.order_next[t] > self.order_next[t] {
                        self.order_next[t] = d.order_next[t];
                    }
                    if d.order_live[t] && !self.order_live[t] {
                        self.order_live[t] = true;
                        self.order_live_id[t] = d.order_cut_id[t];
                    }
                    t = t.wrapping_add(1);
                }
                let mut t_rel = 0usize;
                while t_rel < NT {
                    if d.order_release_sent[t_rel] {
                        self.order_release_pending[t_rel] = false;
                    }
                    t_rel = t_rel.wrapping_add(1);
                }
                let mut k = 0usize;
                while k < d.order_cut_sent_cnt {
                    let slot = d.order_cut_sent[k];
                    if slot < SQ_SZ && self.sq[slot].valid {
                        self.sq[slot].order_cut_sent = true;
                    }
                    k = k.wrapping_add(1);
                }
            }
            if d.kill_rc_drained > 0 {
                let rem = self.state_kill_rc_len.saturating_sub(d.kill_rc_drained);
                let mut r = 0usize;
                while r < rem {
                    self.state_kill_rc[r] = self.state_kill_rc[r.wrapping_add(d.kill_rc_drained)];
                    r = r.wrapping_add(1);
                }
                let mut z = rem;
                while z < 32 {
                    self.state_kill_rc[z] = (0, 0);
                    z = z.wrapping_add(1);
                }
                self.state_kill_rc_len = rem;
            }
            let mut k = 0usize;
            while k < d.v2_ld_ins_cnt {
                let (slot, lq_idx, lq_pos, sq_snap_pos) = d.v2_ld_ins[k];
                if slot < LQ_SZ && self.lq[slot].valid {
                    self.lq[slot].v2_lq_idx = lq_idx;
                    self.lq[slot].v2_lq_pos = lq_pos;
                    self.lq[slot].v2_sq_snap_pos = sq_snap_pos;
                    let tid = self.lq[slot].tid;
                    if tid < NT && lq_pos.wrapping_add(1) > self.v2_lq_enq_ptr[tid] {
                        self.v2_lq_enq_ptr[tid] = lq_pos.wrapping_add(1);
                    }
                }
                k = k.wrapping_add(1);
            }
            let mut k = 0usize;
            while k < d.v2_st_ins_cnt {
                let (slot, vsq_id, vsq_pos) = d.v2_st_ins[k];
                if slot < SQ_SZ && self.sq[slot].valid {
                    self.sq[slot].v2_vsq_id = vsq_id;
                    self.sq[slot].v2_vsq_pos = vsq_pos;
                    let tid = self.sq[slot].tid;
                    if tid < NT && vsq_pos.wrapping_add(1) > self.v2_sq_enq_ptr[tid] {
                        self.v2_sq_enq_ptr[tid] = vsq_pos.wrapping_add(1);
                    }
                }
                k = k.wrapping_add(1);
            }
            let mut k = 0usize;
            while k < d.v2_sc_ld_exec_cnt {
                let li = d.v2_sc_ld_exec[k];
                if li < LQ_SZ && self.lq[li].valid {
                    self.lq[li].v2_sc_exec_sent = true;
                }
                k = k.wrapping_add(1);
            }
            let mut k = 0usize;
            while k < d.v2_sc_sta_exec_cnt {
                let si = d.v2_sc_sta_exec[k];
                if si < SQ_SZ && self.sq[si].valid {
                    self.sq[si].v2_sta_sent = true;
                }
                k = k.wrapping_add(1);
            }
            let mut k = 0usize;
            while k < d.v2_sc_std_exec_cnt {
                let si = d.v2_sc_std_exec[k];
                if si < SQ_SZ && self.sq[si].valid {
                    self.sq[si].v2_std_sent = true;
                }
                k = k.wrapping_add(1);
            }
            let mut k = 0usize;
            while k < d.v2_non_spec_sq_cnt {
                let si = d.v2_non_spec_sq[k];
                if si < SQ_SZ && self.sq[si].valid {
                    self.sq[si].non_spec_sent = true;
                    self.sq[si].non_spec_pending = false;
                }
                k = k.wrapping_add(1);
            }
            let mut k = 0usize;
            while k < d.sc_ld_done_cnt {
                let li = d.sc_ld_done[k];
                if li < LQ_SZ && self.lq[li].valid {
                    self.lq[li].completed = true;
                }
                k = k.wrapping_add(1);
            }
            let mut k = 0usize;
            while k < d.vec_ld_done_cnt {
                let li = d.vec_ld_done[k];
                if li < LQ_SZ && self.lq[li].valid {
                    self.lq[li].completed = true;
                }
                k = k.wrapping_add(1);
            }
            let mut k = 0usize;
            while k < d.st_sta_rcvd_cnt {
                let (si, flt) = d.st_sta_rcvd[k];
                if si < SQ_SZ && self.sq[si].valid {
                    self.sq[si].sta_resp_rcvd = true;
                    if flt.fault_valid {
                        self.sq[si].fault_info = flt;
                    }
                }
                k = k.wrapping_add(1);
            }
            let mut k = 0usize;
            while k < d.st_resp_cnt {
                let si = d.st_resp[k];
                if si < SQ_SZ && self.sq[si].valid {
                    self.sq[si].exec_resp_sent = true;
                }
                k = k.wrapping_add(1);
            }
            let mut k = 0usize;
            while k < d.sc_res_cnt {
                let (si, flt) = d.sc_res[k];
                if si < SQ_SZ && self.sq[si].valid {
                    self.sq[si].sc_resolved = true;
                    self.sq[si].exec_resp_sent = true;
                    if flt.fault_valid {
                        self.sq[si].fault_info = flt;
                    }
                }
                k = k.wrapping_add(1);
            }
            let mut k = 0usize;
            while k < d.v2_st_cmt_cnt {
                let si = d.v2_st_cmt[k];
                if si < SQ_SZ && self.sq[si].valid {
                    self.sq[si].v2_cmt_sent = true;
                }
                k = k.wrapping_add(1);
            }
            let mut k = 0usize;
            while k < d.v2_st_done_cnt {
                let si = d.v2_st_done[k];
                if si < SQ_SZ && self.sq[si].valid {
                    self.sq[si].drain_completed = true;
                }
                k = k.wrapping_add(1);
            }
            let mut t_sq = 0usize;
            while t_sq < NT {
                if d.v2_squash_sent[t_sq] {
                    self.v2_recovering[t_sq] = true;
                }
                t_sq = t_sq.wrapping_add(1);
            }
            if d.v2_vec_ld_exec_valid
                && d.v2_vec_ld_exec_slot < LQ_SZ
                && self.lq[d.v2_vec_ld_exec_slot].valid
            {
                self.lq[d.v2_vec_ld_exec_slot].v2_exec_sent = true;
            }
            if d.v2_vec_st_exec_valid
                && d.v2_vec_st_exec_slot < SQ_SZ
                && self.sq[d.v2_vec_st_exec_slot].valid
            {
                self.sq[d.v2_vec_st_exec_slot].v2_exec_sent = true;
            }
            if d.v2_mmu_sent > 0 {
                let rem = self.v2_mmu_len.saturating_sub(d.v2_mmu_sent);
                let mut r = 0usize;
                while r < rem {
                    self.v2_mmu_q[r] = self.v2_mmu_q[r.wrapping_add(d.v2_mmu_sent)];
                    r = r.wrapping_add(1);
                }
                self.v2_mmu_len = rem;
            }
            if d.v2_afault_sent > 0 {
                let rem = self.v2_afault_len.saturating_sub(d.v2_afault_sent);
                let mut r = 0usize;
                while r < rem {
                    self.v2_afault_q[r] = self.v2_afault_q[r.wrapping_add(d.v2_afault_sent)];
                    r = r.wrapping_add(1);
                }
                self.v2_afault_len = rem;
            }
            if d.v2_ld_pa_sent > 0 {
                let rem = self.v2_ld_pa_len.saturating_sub(d.v2_ld_pa_sent);
                let mut r = 0usize;
                while r < rem {
                    self.v2_ld_pa_q[r] = self.v2_ld_pa_q[r.wrapping_add(d.v2_ld_pa_sent)];
                    r = r.wrapping_add(1);
                }
                self.v2_ld_pa_len = rem;
            }
            if d.v2_st_pa_sent > 0 {
                let rem = self.v2_st_pa_len.saturating_sub(d.v2_st_pa_sent);
                let mut r = 0usize;
                while r < rem {
                    self.v2_st_pa_q[r] = self.v2_st_pa_q[r.wrapping_add(d.v2_st_pa_sent)];
                    r = r.wrapping_add(1);
                }
                self.v2_st_pa_len = rem;
                self.v2_st_inflight = self.v2_st_inflight.wrapping_add(d.v2_st_pa_sent);
            }
            if d.v2_sc_resp_sent > 0 {
                let rem = self.v2_sc_resp_len.saturating_sub(d.v2_sc_resp_sent);
                let mut r = 0usize;
                while r < rem {
                    self.v2_sc_resp_q[r] = self.v2_sc_resp_q[r.wrapping_add(d.v2_sc_resp_sent)];
                    r = r.wrapping_add(1);
                }
                self.v2_sc_resp_len = rem;
            }
            if d.v2_vec_resp_sent > 0 {
                let rem = self.v2_vec_resp_len.saturating_sub(d.v2_vec_resp_sent);
                let mut r = 0usize;
                while r < rem {
                    self.v2_vec_resp_q[r] = self.v2_vec_resp_q[r.wrapping_add(d.v2_vec_resp_sent)];
                    r = r.wrapping_add(1);
                }
                self.v2_vec_resp_len = rem;
            }
            {
                let mut kept = 0usize;
                let mut r = 0usize;
                while r < self.v2_wakeup_len {
                    if d.v2_wakeup_drop_mask & (1u32 << r) == 0 {
                        self.v2_wakeup_q[kept] = self.v2_wakeup_q[r];
                        self.v2_wakeup_age[kept] =
                            self.v2_wakeup_age[r].wrapping_add(1);
                        kept += 1;
                    }
                    r += 1;
                }
                self.v2_wakeup_len = kept;
            }
        }

        // Order-cut completion clears the live flag. This runs
        // after the issue-delta live-set above: a fast sink can
        // complete the cut in the same commit that sets live.
        for done in self.pending_order_done.drain() {
            if done.tid < NT
                && self.order_live[done.tid]
                && self.order_live_id[done.tid] == done.id
            {
                self.order_live[done.tid] = false;
                self.order_release_pending[done.tid] = true;
            }
        }

        // 4. Latch incoming execute_load / execute_store / execute_vec_* / execute_store_data.
        for el in self.pending_exec_load.drain() {
            if !el.squashed && (el.lq_idx >= LQ_SZ || !self.lq[el.lq_idx].valid) {
                if self.state_kill_rc_len < 32 {
                    self.state_kill_rc[self.state_kill_rc_len] = (el.cluster_id, el.iq_local_id);
                    self.state_kill_rc_len = self.state_kill_rc_len.wrapping_add(1);
                }
            } else if !el.squashed && el.lq_idx < LQ_SZ && self.lq[el.lq_idx].valid {
                let idx = el.lq_idx;
                let e = self.lq[idx];
                self.lq[idx].exec_received = true;
                self.lq[idx].cluster_id = el.cluster_id;
                self.lq[idx].iq_local_id = el.iq_local_id;
                let mut req = SCALAR_EXEC_LOAD_EMPTY;
                req.valid = true;
                req.tid = e.tid;
                req.rob_idx = e.v2_rob_idx;
                req.sre_id = if e.sre_id >= 0 { e.sre_id as u32 } else { 0 };
                req.pc = e.pc;
                req.lq_idx = e.v2_lq_idx;
                req.lq_pos = e.v2_lq_pos;
                // Stored sq_snap, never clamped at execute.
                req.sq_snap = types::pure::age_key(e.v2_sq_snap_pos, self.vsq_id_w);
                req.vaddr = el.eff_addr;
                req.size = e.mem_size;
                req.is_signed = e.is_signed;
                req.dest_phys_reg = e.dest_phys_reg;
                req.is_lr = e.is_lr;
                req.is_amo_half = e.is_atomic;
                req.strictly_ordered = e.strictly_ordered;
                req.aq_class = e.is_acquire || e.is_atomic;
                req.force_virt = e.force_virt;
                req.load_execute = e.load_execute;
                req.cluster_id = el.cluster_id;
                req.iq_local_id = el.iq_local_id;
                self.lq[idx].v2_sc_exec_req = req;
                self.lq[idx].v2_sc_exec_pending = true;
                self.lq[idx].v2_sc_exec_sent = false;
            }
        }

        for es in self.pending_exec_store.drain() {
            if !es.squashed && es.sq_idx < SQ_SZ && self.sq[es.sq_idx].valid {
                let idx = es.sq_idx;
                let s = self.sq[idx];
                self.sq[idx].exec_received = true;
                self.sq[idx].cluster_id = es.cluster_id;
                self.sq[idx].iq_local_id = es.iq_local_id;
                if !s.is_fence_store {
                    let mut req = SCALAR_EXEC_STORE_ADDR_EMPTY;
                    req.valid = true;
                    req.tid = s.tid;
                    req.vsq_id = s.v2_vsq_id;
                    req.vsq_pos = s.v2_vsq_pos;
                    req.vaddr = es.eff_addr;
                    req.size = if s.cache_maintenance {
                        CACHE_BLK_SIZE as u8
                    } else {
                        s.mem_size
                    };
                    req.rob_idx = s.v2_rob_idx;
                    req.pc = s.pc;
                    req.is_sc = s.is_sc;
                    req.is_atomic = s.is_atomic;
                    req.is_release = s.is_release;
                    req.is_acquire = s.is_acquire;
                    req.lq_snap = types::pure::age_key(s.v2_lq_snap_pos, self.lq_id_w);
                    req.is_cbo = s.cache_maintenance;
                    req.cbo_class = s.cbo_type;
                    req.barrier = s.barrier;
                    req.force_virt = s.force_virt;
                    req.cluster_id = es.cluster_id;
                    req.iq_local_id = es.iq_local_id;
                    self.sq[idx].v2_sta_req = req;
                    self.sq[idx].v2_sta_pending = true;
                    self.sq[idx].v2_sta_sent = false;
                }
            }
        }

        for vl in self.pending_exec_vec_load.drain() {
            if !vl.squashed && (vl.lq_idx >= LQ_SZ || !self.lq[vl.lq_idx].valid) {
                // DEV-S5c: exec arriving after its entry was
                // squashed queues kill-rc like the scalar load
                // path, instead of a silent drop leaking the IQ
                // entry.
                if self.state_kill_rc_len < 32 {
                    self.state_kill_rc[self.state_kill_rc_len] =
                        (vl.cluster_id, vl.iq_local_id);
                    self.state_kill_rc_len = self.state_kill_rc_len.wrapping_add(1);
                }
            } else if !vl.squashed && vl.lq_idx < LQ_SZ && self.lq[vl.lq_idx].valid {
                let idx = vl.lq_idx;
                let e = self.lq[idx];
                self.lq[idx].is_vec = true;
                self.lq[idx].exec_received = true;
                self.lq[idx].cluster_id = vl.cluster_id;
                self.lq[idx].iq_local_id = vl.iq_local_id;
                let mut req = VEC_EXEC_LOAD_EMPTY;
                req.valid = true;
                req.tid = e.tid;
                req.rob_idx = e.v2_rob_idx;
                req.uop_idx = e.vec_uop.uop_idx;
                req.lq_idx = e.v2_lq_idx;
                req.lq_pos = e.v2_lq_pos;
                req.sq_snap = types::pure::age_key(e.v2_sq_snap_pos, self.vsq_id_w);
                req.sre_id = if e.sre_id >= 0 { e.sre_id as u32 } else { 0 };
                req.pc = e.pc;
                req.mb_index = MB_IDX_NONE;
                req.base_vaddr = vl.base_vaddr;
                req.stride = vl.stride;
                req.idx_operand = vl.idx_operand;
                req.vma_mask = vl.vma_mask;
                req.old_vd = vl.old_vd;
                req.vec_mode = e.vec_uop.vec_mode;
                req.sew = e.vec_uop.sew;
                req.eew = e.vec_uop.eew;
                req.nf = e.vec_uop.nf;
                req.vl = e.vec_uop.vl;
                req.vstart = e.vec_uop.vstart;
                req.field_idx = e.vec_uop.field_idx;
                req.chunk_idx = e.vec_uop.chunk_idx;
                req.ordered = e.vec_uop.ordered;
                req.idx_eew = e.vec_uop.idx_eew;
                req.cluster_id = vl.cluster_id;
                req.iq_local_id = vl.iq_local_id;
                self.lq[idx].v2_exec_req = req;
                self.lq[idx].v2_exec_pending = true;
                self.lq[idx].v2_exec_sent = false;
            }
        }

        for vs in self.pending_exec_vec_store.drain() {
            if !vs.squashed && vs.sq_idx < SQ_SZ && self.sq[vs.sq_idx].valid {
                let idx = vs.sq_idx;
                let s = self.sq[idx];
                self.sq[idx].is_vec = true;
                self.sq[idx].exec_received = true;
                self.sq[idx].data_valid = true;

                let mut sd = EXEC_STORE_DATA_EMPTY;
                sd.valid = true;
                sd.tid = s.tid;
                sd.vsq_id = s.v2_vsq_id;
                sd.vsq_pos = s.v2_vsq_pos;
                sd.uop_idx = s.vec_uop.uop_idx;
                sd.is_vec = true;
                sd.vec_value = vs.vec_value;

                let mut st = VEC_EXEC_STORE_EMPTY;
                st.valid = true;
                st.tid = s.tid;
                st.rob_idx = s.v2_rob_idx;
                st.uop_idx = s.vec_uop.uop_idx;
                st.vsq_id = s.v2_vsq_id;
                st.vsq_pos = s.v2_vsq_pos;
                st.base_vaddr = vs.base_vaddr;
                st.stride = vs.stride;
                st.idx_operand = vs.idx_operand;
                st.vma_mask = vs.vma_mask;
                st.vec_mode = s.vec_uop.vec_mode;
                st.sew = s.vec_uop.sew;
                st.eew = s.vec_uop.eew;
                st.nf = s.vec_uop.nf;
                st.vl = s.vec_uop.vl;
                st.vstart = s.vec_uop.vstart;
                st.ns_ls_elem = s.vec_uop.ns_ls_elem;
                st.field_idx = s.vec_uop.field_idx;
                st.chunk_idx = s.vec_uop.chunk_idx;
                st.ordered = s.vec_uop.ordered;
                st.idx_eew = s.vec_uop.idx_eew;
                st.force_virt = s.force_virt;
                st.priv_mode = vs.priv_mode;
                st.cluster_id = vs.cluster_id;
                st.iq_local_id = vs.iq_local_id;

                self.sq[idx].v2_std_req = sd;
                self.sq[idx].v2_exec_req = st;
                self.sq[idx].v2_exec_pending = true;
                self.sq[idx].v2_exec_sent = false;
            }
        }

        for sd in self.pending_store_data.drain() {
            if sd.idx < SQ_SZ && self.sq[sd.idx].valid {
                let idx = sd.idx;
                let s = self.sq[idx];
                self.sq[idx].data_valid = true;
                let mut req = EXEC_STORE_DATA_EMPTY;
                req.valid = true;
                req.is_vec = false;
                req.tid = s.tid;
                req.vsq_id = s.v2_vsq_id;
                req.vsq_pos = s.v2_vsq_pos;
                req.uop_idx = 0;
                req.scalar_data = sd.data;
                req.cbo_zero = s.cbo_type == crate::cl::types::CBO_ZERO;
                self.sq[idx].v2_std_req = req;
                self.sq[idx].v2_std_pending = true;
                self.sq[idx].v2_std_sent = false;
            }
        }

        // 5. Drain incoming LsqV2Subsystem callbacks into staged queues.
        for mr in self.pending_v2_mmu.drain() {
            if self.v2_mmu_len < 8 {
                self.v2_mmu_q[self.v2_mmu_len] = mr;
                self.v2_mmu_len = self.v2_mmu_len.wrapping_add(1);
            }
        }
        for lr in self.pending_v2_ld_pa.drain() {
            if self.v2_ld_pa_len < 8 {
                self.v2_ld_pa_q[self.v2_ld_pa_len] = lr;
                self.v2_ld_pa_len = self.v2_ld_pa_len.wrapping_add(1);
            }
        }
        for sr in self.pending_v2_st_pa.drain() {
            if self.v2_st_pa_len < 8 {
                self.v2_st_pa_q[self.v2_st_pa_len] = sr;
                self.v2_st_pa_len = self.v2_st_pa_len.wrapping_add(1);
            }
        }
        for sr in self.pending_v2_sc_resp.drain() {
            if sr.valid && self.v2_sc_resp_len < 8 {
                self.v2_sc_resp_q[self.v2_sc_resp_len] = sr;
                self.v2_sc_resp_len = self.v2_sc_resp_len.wrapping_add(1);
            }
        }
        for vb in self.pending_v2_vrf.drain() {
            let mut w = 0usize;
            while w < vb.len {
                let wr = vb.writes[w];
                if wr.valid {
                    let mut li = 0usize;
                    while li < LQ_SZ {
                        if self.lq[li].valid
                            && self.lq[li].is_vec
                            && !self.lq[li].completed
                            && self.lq[li].dest_phys_reg == (wr.dest_vec_reg as usize)
                        {
                            self.lq[li].vec_accum = pure::merge_vrf_bytes(
                                self.lq[li].vec_accum,
                                wr.byte_enable,
                                &wr.data,
                            );
                            break;
                        }
                        li = li.wrapping_add(1);
                    }
                }
                w = w.wrapping_add(1);
            }
        }
        for vr in self.pending_v2_vec_resp.drain() {
            if vr.valid && self.v2_vec_resp_len < 4 {
                self.v2_vec_resp_q[self.v2_vec_resp_len] = vr;
                self.v2_vec_resp_len = self.v2_vec_resp_len.wrapping_add(1);
            }
        }
        // Violation intake: distinct payloads queue
        // oldest-first behind the active hold and present
        // exactly once on promotion; sticky
        // re-presentations of the held, queued, or
        // just-acked payload dedup by (sre_id, extended
        // rob key) identity. A second distinct payload
        // while the hold is active is queued, never an
        // assert or a drop.
        let viol_acked_at_start = self.state_viol_acked;
        let mut viol_presented = [false; NT];
        for v in self.pending_v2_viol.drain() {
            if v.valid && v.tid < NT {
                viol_presented[v.tid] = true;
                let h = self.state_viol_hold[v.tid];
                let same_hold = h.valid
                    && h.sre_id == v.load_sre_id as i8
                    && pure::rob_extended_key(h.rob_gen, h.rob_idx) == v.load_rob_idx;
                let acked = self.state_viol_acked[v.tid];
                let same_acked = acked.0
                    && acked.1 == v.load_sre_id as i8
                    && acked.2 == v.load_rob_idx;
                let mut same_queued = false;
                let mut qi = 0usize;
                while qi < self.state_viol_q_len[v.tid] {
                    let q = self.state_viol_q[v.tid][qi];
                    if q.load_sre_id as i8 == v.load_sre_id as i8
                        && q.load_rob_idx == v.load_rob_idx
                    {
                        same_queued = true;
                    }
                    qi += 1;
                }
                if !same_hold && !same_acked && !same_queued {
                    assert!(
                        self.state_viol_q_len[v.tid] < 4,
                        "LsqV2CoreBridge: violation queue overflow, payload would be lost"
                    );
                    let qi = self.state_viol_q_len[v.tid];
                    self.state_viol_q[v.tid][qi] = v;
                    self.state_viol_q_len[v.tid] += 1;
                }
            }
        }
        // Promotion: oldest queued payload latches the
        // hold when it is empty. Anchor by sre_id/pc
        // identity, extended rob key as corroboration
        // (DEV2-S3). An absent anchor (squashed or
        // retired) acks Parent exactly once and promotes
        // the next queued payload, so the sticky channel
        // cannot block.
        let mut vt2 = 0usize;
        while vt2 < NT {
            while !self.state_viol_hold[vt2].valid && self.state_viol_q_len[vt2] > 0 {
                let v = self.state_viol_q[vt2][0];
                let mut qi = 1usize;
                while qi < self.state_viol_q_len[vt2] {
                    self.state_viol_q[vt2][qi - 1] = self.state_viol_q[vt2][qi];
                    qi += 1;
                }
                self.state_viol_q_len[vt2] -= 1;
                let mut found = LQ_SZ;
                let mut lj = 0usize;
                while lj < LQ_SZ {
                    let l = self.lq[lj];
                    if l.valid
                        && l.tid == v.tid
                        && l.sre_id == v.load_sre_id as i8
                        && (v.load_pc == 0 || l.pc == v.load_pc)
                    {
                        found = lj;
                        break;
                    }
                    lj = lj.wrapping_add(1);
                }
                if found >= LQ_SZ {
                    let mut lj = 0usize;
                    while lj < LQ_SZ {
                        let l = self.lq[lj];
                        if l.valid && l.tid == v.tid && l.v2_rob_idx == v.load_rob_idx {
                            found = lj;
                            break;
                        }
                        lj = lj.wrapping_add(1);
                    }
                }
                if found < LQ_SZ {
                    let l = self.lq[found];
                    self.state_viol_hold[vt2] = IEWCommitLsqSquash {
                        valid: true,
                        seqnum: l.seqnum,
                        tid: v.tid,
                        next_pc: if v.boundary_prev {
                            l.pc
                        } else {
                            l.pc.wrapping_add(4)
                        },
                        rob_idx: l.rob_idx,
                        rob_gen: l.rob_gen,
                        sre_id: l.sre_id,
                        boundary_prev: v.boundary_prev,
                    };
                } else {
                    self.state_viol_acked[vt2] = (
                        true,
                        v.load_sre_id as i8,
                        v.load_rob_idx,
                    );
                    self.state_viol_ack_owed[vt2] += 1;
                }
            }
            // Acked-identity dedup expires after a commit
            // cycle with no presentation for the thread,
            // unless it was recorded this cycle (the ack
            // has not reached Parent yet, so the sticky
            // re-presentation is still in flight).
            if !viol_presented[vt2]
                && self.state_viol_acked[vt2] == viol_acked_at_start[vt2]
            {
                self.state_viol_acked[vt2] = (false, 0, 0);
            }
            vt2 += 1;
        }
        for af in self.pending_v2_afault.drain() {
            if af.valid && self.v2_afault_len < 8 {
                self.v2_afault_q[self.v2_afault_len] = af;
                self.v2_afault_len = self.v2_afault_len.wrapping_add(1);
            }
        }
        for wk in self.pending_v2_wakeup.drain() {
            if wk.valid && self.v2_wakeup_len < 16 {
                self.v2_wakeup_q[self.v2_wakeup_len] = wk;
                self.v2_wakeup_age[self.v2_wakeup_len] = 0;
                self.v2_wakeup_len = self.v2_wakeup_len.wrapping_add(1);
            }
        }
        for rc in self.pending_v2_kill_rc.drain() {
            if self.state_kill_rc_len < 32 {
                self.state_kill_rc[self.state_kill_rc_len] = rc;
                self.state_kill_rc_len = self.state_kill_rc_len.wrapping_add(1);
            }
        }
        for (rtid, rpos, re_present_sta) in self.pending_v2_store_replay.drain() {
            // Kind-split (StoreUnit 3.5 #4 / 3.7 / 3.9): a
            // park-victim hit re-presents STD only; the waiting
            // uop stays live, no replay_freed mark, its STA pass
            // (done or in flight) must not re-present. NSQ
            // promotion after self-replay re-presents STA+STD
            // fresh. Payload bit carries the kind.
            let mut si = 0usize;
            while si < SQ_SZ {
                let s = self.sq[si];
                if s.valid && s.tid == rtid && s.v2_vsq_pos == rpos && !s.can_wb {
                    if re_present_sta {
                        self.sq[si].v2_sta_sent = false;
                        self.sq[si].v2_exec_sent = false;
                        self.sq[si].sta_resp_rcvd = false;
                    }
                    self.sq[si].v2_std_sent = false;
                    break;
                }
                si = si.wrapping_add(1);
            }
        }

        for dr in self.pending_v2_dest_release.drain() {
            self.state_dest_release_push_cnt =
                self.state_dest_release_push_cnt.wrapping_add(1);
            self.state_dest_release_last = dr;
        }

        // 6. Drain remaining external response buffers.
        for _ in self.pending_xlate_res.drain() {}
        for _ in self.pending_dc_load_resp.drain() {}
        for sc in self.pending_dc_store_comp.drain() {
            if (sc.idx & V2_DC_IDX_BIT) != 0 {
                self.v2_st_inflight = self.v2_st_inflight.saturating_sub(1);
            }
        }

        // 7. Latch pending non_spec_release for SC if STD hasn't arrived yet.
        if let Some(ridx) = self.pending_non_spec.try_consume() {
            let mut si = 0usize;
            while si < SQ_SZ {
                let s = self.sq[si];
                if s.valid && s.rob_idx == ridx && s.is_sc && !s.non_spec_sent {
                    self.sq[si].non_spec_pending = true;
                    break;
                }
                si = si.wrapping_add(1);
            }
        }

        for tid in self.pending_tlbi_inv.drain() {
            if tid < NT {
                if !self.tlbi_pending[tid] {
                    self.tlbi_pending[tid] = true;
                    self.tlbi_fwd_done[tid] = false;
                    assert!(
                        self.state_tlbi_fwd_len < 4,
                        "LsqV2CoreBridge: TLBI forward queue overflow"
                    );
                    self.state_tlbi_fwd_q[self.state_tlbi_fwd_len] = tid;
                    self.state_tlbi_fwd_len += 1;
                }
            }
        }
        for tid in self.pending_tlbi_sync_sent.drain() {
            if tid < NT {
                self.tlbi_pending[tid] = false;
                self.tlbi_fwd_done[tid] = false;
            }
        }

        // 8. Commit loads (pop LQ head entries with alloc_no <= up_to_alloc_no).
        if let Some(cl) = self.pending_cmt_loads.try_consume() {
            let tid = cl.tid;
            if tid < NT {
                let base = tid.wrapping_mul(self.lq_pt);
                while self.lq_count[tid] > 0 {
                    let hidx = base.wrapping_add(self.lq_head[tid]);
                    if self.lq[hidx].valid && self.lq[hidx].alloc_no <= cl.up_to_alloc_no {
                        self.lq[hidx] = CORE_LQ_EMPTY;
                        self.lq_head[tid] = self.lq_head[tid].wrapping_add(1) % self.lq_pt;
                        self.lq_count[tid] = self.lq_count[tid].saturating_sub(1);
                    } else {
                        break;
                    }
                }
            }
        }

        // 9. Commit stores (mark can_wb for entries with alloc_no <= up_to_alloc_no).
        if let Some(cs) = self.pending_cmt_stores.try_consume() {
            let tid = cs.tid;
            if tid < NT {
                let base = tid.wrapping_mul(self.sq_pt);
                let mut k = 0usize;
                while k < self.sq_pt {
                    let idx = base.wrapping_add(k);
                    if self.sq[idx].valid
                        && !self.sq[idx].can_wb
                        && self.sq[idx].alloc_no <= cs.up_to_alloc_no
                    {
                        self.sq[idx].can_wb = true;
                    }
                    k = k.wrapping_add(1);
                }
            }
        }

        // 10. FIFO pop drained or retired-placeholder SQ head entries.
        let mut pt = 0usize;
        while pt < NT {
            let base = pt.wrapping_mul(self.sq_pt);
            while self.sq_count[pt] > 0 {
                let hidx = base.wrapping_add(self.sq_head[pt]);
                if !self.sq[hidx].valid || self.sq[hidx].drain_completed {
                    self.sq[hidx] = CORE_SQ_EMPTY;
                    self.sq_head[pt] = self.sq_head[pt].wrapping_add(1) % self.sq_pt;
                    self.sq_count[pt] = self.sq_count[pt].saturating_sub(1);
                } else {
                    break;
                }
            }
            pt = pt.wrapping_add(1);
        }
    }
}

/// Boundary sink for the fence order cut in compositions
/// without PL2: completes each cut the next cycle so held
/// successors release. The composed CPU rebinds
/// `order_req` to PL2 and this sink completion caller to
/// the PL2 service sink (last bind wins).
#[cl_component]
pub struct OrderCutSinkCL {
    #[state(default = 0)]
    pub state_count: u64,
    #[pending(vis = bypass)]
    pending_req: PendingBatch<OrderReq, 4>,
    #[caller]
    pub order_done_out: Caller<OrderDone, ()>,
}
impl OrderCutSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl OrderCutSinkCL {
    #[callee(rdy = self.pending_req.len() < 4, vis = bypass)]
    pub fn order_req_in(&mut self, req: OrderReq) {
        self.pending_req.push(req);
    }
    #[once]
    pub fn up_once(&mut self) {
        for req in self.pending_req.iter() {
            if self.order_done_out.rdy() {
                self.order_done_out.call(OrderDone {
                    tid: req.tid,
                    id: req.id,
                });
            }
        }
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.pending_req.drain() {
            self.state_count = self.state_count.wrapping_add(1);
        }
    }
}

/// Composed LSQv2 core handle: `LsqV2Parity` subsystem + `LsqV2CoreBridgeCL`.
pub struct LsqV2Core<const NT: usize = 1> {
    pub bridge: CompHandle<LsqV2CoreBridgeCL<CORE_LQ_SZ, CORE_SQ_SZ, NT>>,
    pub order_cut_sink: CompHandle<OrderCutSinkCL>,
    pub bc_sink: CompHandle<PairedNeighbourSinkCL<NT>>,
    pub sub: LsqV2Subsystem<
        PARITY_VLQ_SIZE,
        PARITY_VSQ_SIZE,
        PARITY_PSQ_SIZE,
        PARITY_ORB_SIZE,
        PARITY_LRQ_SIZE,
        PARITY_RAR_SIZE,
        PARITY_RAW_SIZE,
        PARITY_MERGE_BUFFER_SIZE,
        CORE_TRACK_CAP,
        NT,
    >,
}

impl<const NT: usize> LsqV2Core<NT> {
    pub fn build(sim: &mut Sim, prefix: &str) -> Self {
        let sub = LsqV2Subsystem::<
            PARITY_VLQ_SIZE,
            PARITY_VSQ_SIZE,
            PARITY_PSQ_SIZE,
            PARITY_ORB_SIZE,
            PARITY_LRQ_SIZE,
            PARITY_RAR_SIZE,
            PARITY_RAW_SIZE,
            PARITY_MERGE_BUFFER_SIZE,
            CORE_TRACK_CAP,
            NT,
        >::build(sim, prefix, ROB_ID_W);
        let bridge = sim.add_named(
            &format!("{prefix}.core_bridge"),
            LsqV2CoreBridgeCL::<CORE_LQ_SZ, CORE_SQ_SZ, NT>::construct(),
        );
        let order_cut_sink = sim.add_named(
            &format!("{prefix}.order_cut_sink"),
            OrderCutSinkCL::construct(),
        );
        bind(
            &mut bridge.borrow_mut().order_req,
            &order_cut_sink,
            OrderCutSinkCL::order_req_in_ref(),
        );
        bind(
            &mut order_cut_sink.borrow_mut().order_done_out,
            &bridge,
            LsqV2CoreBridgeCL::<CORE_LQ_SZ, CORE_SQ_SZ, NT>::order_done_in_ref(),
        );
        // Default bc/sbuf neighbours: contribution dropped
        // and sbuf tied empty until the composed IEW bridge
        // and L1D are bound in their place (last bind wins).
        let bc_sink = sim.add_named(
            &format!("{prefix}.bc_sink"),
            PairedNeighbourSinkCL::<NT>::construct(),
        );
        bind(
            &mut bridge.borrow_mut().lsq_bc_out,
            &bc_sink,
            PairedNeighbourSinkCL::<NT>::recv_lsq_bc_ref(),
        );
        bind(
            &mut bridge.borrow_mut().sbuf_empty_in,
            &bc_sink,
            PairedNeighbourSinkCL::<NT>::sbuf_empty_ref(),
        );

        {
            type ParT<const N: usize> = LsqV2ParentCL<
                PARITY_VLQ_SIZE,
                PARITY_VSQ_SIZE,
                PARITY_PSQ_SIZE,
                PARITY_ORB_SIZE,
                N,
            >;
            let mut b = bridge.borrow_mut();
            bind(&mut b.v2_insert_load, &sub.parent, ParT::<NT>::insert_load_ref());
            bind(&mut b.v2_insert_store, &sub.parent, ParT::<NT>::insert_store_ref());
            bind(&mut b.v2_exec_load, &sub.parent, ParT::<NT>::execute_load_ref());
            bind(&mut b.v2_exec_store_addr, &sub.parent, ParT::<NT>::execute_store_addr_ref());
            bind(&mut b.v2_exec_vec_load, &sub.parent, ParT::<NT>::execute_vec_load_ref());
            bind(&mut b.v2_exec_vec_store, &sub.parent, ParT::<NT>::execute_vec_store_ref());
            bind(&mut b.v2_exec_store_data, &sub.parent, ParT::<NT>::execute_store_data_ref());
            bind(&mut b.v2_commit_loads, &sub.parent, ParT::<NT>::commit_loads_ref());
            bind(&mut b.v2_commit_stores, &sub.parent, ParT::<NT>::commit_stores_ref());
            bind(&mut b.v2_non_spec, &sub.parent, ParT::<NT>::non_spec_inst_ready_ref());
            bind(&mut b.v2_held_dests, &sub.parent, ParT::<NT>::nc_sc_held_dests_ref());
            bind(&mut b.v2_dest_rel, &sub.parent, ParT::<NT>::mark_dest_release_pending_ref());
            bind(&mut b.v2_violation_ack, &sub.parent, ParT::<NT>::violation_ack_ref());
            bind(&mut b.v2_dc_load_resp, &sub.parent, ParT::<NT>::dcache_load_resp_ref());
            bind(&mut b.v2_dc_store_resp, &sub.parent, ParT::<NT>::dcache_store_resp_ref());
            bind(&mut b.v2_dtlb_resp, &sub.parent, ParT::<NT>::dtlb_result_ref());
            bind(&mut b.v2_squash, &sub.parent, ParT::<NT>::ic_squash_ref());
            bind(&mut b.v2_tlbi_inv, &sub.parent, ParT::<NT>::tlbi_inv_ref());
            bind(&mut b.v2_tlbi_sync_comp, &sub.parent, ParT::<NT>::tlbi_sync_comp_ref());
            bind(&mut b.v2_snoop, &sub.parent, ParT::<NT>::snoop_inv_ref());
            bind(
                &mut b.v2_psq_drained,
                &sub.psq,
                PhysicalStoreQueueCL::<PARITY_PSQ_SIZE, PARITY_ORB_SIZE, PARITY_VSQ_SIZE, NT>::is_uop_globally_drained_ref(),
            );
            bind(
                &mut b.v2_psq_sta_settled,
                &sub.psq,
                PhysicalStoreQueueCL::<PARITY_PSQ_SIZE, PARITY_ORB_SIZE, PARITY_VSQ_SIZE, NT>::is_sta_settled_ext_ref(),
            );
            bind(
                &mut b.v2_psq_raw_settled,
                &sub.psq,
                PhysicalStoreQueueCL::<PARITY_PSQ_SIZE, PARITY_ORB_SIZE, PARITY_VSQ_SIZE, NT>::is_raw_settled_ext_ref(),
            );
            bind(&mut b.v2_lu_ld_free, &sub.load_unit, LoadUnitCL::<NT>::scalar_ld_free_ref());
            bind(&mut b.v2_su_sta_free, &sub.store_unit, StoreUnitCL::<NT>::scalar_sta_free_ref());
            bind(
                &mut b.v2_vsq_entry_read,
                &sub.vsq,
                VirtualStoreQueueCL::<PARITY_VSQ_SIZE, NT>::entry_read_ref(),
            );
            bind(&mut b.v2_order_cut, &sub.parent, ParT::<NT>::order_cut_ref());
            bind(
                &mut b.v2_order_release,
                &sub.parent,
                ParT::<NT>::order_release_ref(),
            );
        }
        {
            type BrT<const N: usize> = LsqV2CoreBridgeCL<CORE_LQ_SZ, CORE_SQ_SZ, N>;
            let mut p = sub.parent.borrow_mut();
            bind(&mut p.ext_scalar_resp, &bridge, BrT::<NT>::v2_recv_scalar_resp_ref());
            bind(&mut p.ext_wakeup, &bridge, BrT::<NT>::v2_recv_wakeup_ref());
            bind(&mut p.ext_vec_resp, &bridge, BrT::<NT>::v2_recv_vec_resp_ref());
            bind(&mut p.ext_vrf_write, &bridge, BrT::<NT>::v2_recv_vrf_write_ref());
            bind(&mut p.ext_violation, &bridge, BrT::<NT>::v2_recv_violation_ref());
            bind(&mut p.ext_dcache_load_pa, &bridge, BrT::<NT>::v2_recv_load_pa_ref());
            bind(&mut p.ext_dcache_store_pa, &bridge, BrT::<NT>::v2_recv_store_pa_ref());
            bind(&mut p.ext_async_fault, &bridge, BrT::<NT>::v2_recv_async_fault_ref());
            bind(&mut p.ext_kill_rc, &bridge, BrT::<NT>::v2_recv_kill_rc_ref());
            bind(&mut p.ext_store_replay, &bridge, BrT::<NT>::v2_recv_store_replay_ref());
            bind(
                &mut p.ext_dest_release_push,
                &bridge,
                BrT::<NT>::v2_recv_dest_release_ref(),
            );
            bind(&mut p.ext_bc_contribution, &bridge, BrT::<NT>::v2_recv_bc_ref());
            bind(&mut p.ext_sbuf_empty, &bridge, BrT::<NT>::v2_sbuf_empty_ref());
        }
        {
            type BrT<const N: usize> = LsqV2CoreBridgeCL<CORE_LQ_SZ, CORE_SQ_SZ, N>;
            let mut p = sub.parent.borrow_mut();
            bind(&mut p.ext_dtlb_req, &bridge, BrT::<NT>::v2_recv_mmu_req_ref());
        }

        Self {
            bridge,
            order_cut_sink,
            bc_sink,
            sub,
        }
    }
}
