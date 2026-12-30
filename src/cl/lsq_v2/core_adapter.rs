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

use crate::cl::lsq_v2::config::{
    LOAD_INSERT_PORTS, LRSC_RSV_SET_EXP_DEFAULT, MINIMAL_LRQ_SIZE, MINIMAL_MERGE_BUFFER_SIZE,
    MINIMAL_ORB_SIZE, MINIMAL_PSQ_SIZE, MINIMAL_RAR_SIZE, MINIMAL_RAW_SIZE, MINIMAL_VLQ_SIZE,
    MINIMAL_VSQ_SIZE, STORE_INSERT_PORTS,
};
use crate::cl::lsq_v2::load_unit::{
    LoadPaReq, LoadPaResp, LoadUnitCL, ScalarExecLoadReq, VecExecLoadReq, LOAD_PA_REQ_EMPTY,
    VEC_EXEC_LOAD_EMPTY,
};
use crate::cl::lsq_v2::merge_buffer::{
    MbCreateVecLoadOut, MbVrfWriteBatch, MB_CREATE_VEC_LOAD_EMPTY, MB_IDX_NONE,
};
use crate::cl::lsq_v2::parent::{
    LsqV2ParentCL, LsqV2Subsystem, ParentCommitLoadsReq, ParentCommitStoresReq,
    ParentInsertLoadReq, ParentInsertStoreReq, ParentScalarRespOut, ParentSquashReq,
    ParentViolationSignal, ParentWakeupOut, PARENT_SCALAR_RESP_EMPTY, PARENT_WAKEUP_EMPTY,
    WAKE_EARLY, WAKE_NACK,
};
use crate::cl::lsq_v2::psq::{
    PhysicalStoreQueueCL, PsqAsyncFaultOut, PsqDcacheRespIn, PsqDrainPaReq,
    PSQ_ASYNC_FAULT_EMPTY, PSQ_DRAIN_PA_REQ_EMPTY,
};
use crate::cl::lsq_v2::vsq::{VirtualStoreQueueCL, VsqEntry, VsqEntryRef};
use crate::cl::lsq_v2::store_unit::{
    self, ExecStoreDataReq, StoreUnitCL, VecExecStoreReq, EXEC_STORE_DATA_EMPTY,
    VEC_EXEC_STORE_EMPTY,
};
use crate::cl::lsq_v2::types::{
    BankByteEntry, DtlbTranslateReq, DtlbTranslateResult, VecLsqUop, CFLOW_BEAT_EMPTY,
    CMD_ATOM_W, CMD_CBO_M, CMD_LD, CMD_ST, DTLB_TRANSLATE_REQ_EMPTY, VEC_LSQ_UOP_EMPTY,
};
use crate::cl::params::{CACHE_BLK_SIZE, MAX_DEST_REGS, MAX_THREADS};
use crate::cl::types::{
    EvictNotify, FUEarlyCompleteMsg, FaultInfo, IEWCommitLsqSquash, LQCommitLoadsReq,
    LSQExecLoadReq, LSQExecStoreReq, LSQExecVecLoadReq, LSQExecVecStoreReq, LSQExecuteRespBundle,
    LSQInsertLoadReq, LSQInsertStoreReq, LSQSquashReq, LoadDCacheResp, LoadToDCacheReq,
    SQCommitStoresReq, SQSetStoreDataReq, SQStoreCompleteReq, StoreToDCacheReq,
    TranslateReq, TranslateResult, VMContext, CBO_FLUSH, CBO_INVAL, CBO_NONE, CBO_ZERO,
    DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, FAULT_NONE, IEW_CMT_LSQ_SQ_EMPTY,
    MEM_TYPE_CACHEABLE,
};
use ratchet::{bind, cl_component, cl_impl, Caller, ClTrace, CompHandle, Pending, PendingBatch, Sim, ProbeVal};

pub const CORE_LQ_SZ: usize = MINIMAL_VLQ_SIZE; // 24
pub const CORE_SQ_SZ: usize = MINIMAL_VSQ_SIZE; // 32
pub const CORE_TRACK_CAP: usize = CORE_LQ_SZ + CORE_SQ_SZ; // 56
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
    amo_sq_idx: usize,
    has_amo_sq: bool,
    force_virt: bool,
    sq_snap: u64,

    // Execute / translate / D-Cache state
    exec_received: bool,
    xlate_epoch: u64,
    is_vec: bool,
    cluster_id: usize,
    iq_local_id: usize,
    vaddr: u64,
    is_split: bool,
    split_lo_bytes: u8,
    split_hi_vaddr: u64,
    pa_lo_valid: bool,
    pa_hi_valid: bool,
    xlate_lo_sent: bool,
    xlate_hi_sent: bool,
    phys_addr: u64,
    phys_addr_hi: u64,
    memory_type: u8,
    fault_info: FaultInfo,
    issued: bool,
    resp_lo_done: bool,
    resp_hi_done: bool,
    resp_lo_data: u64,
    resp_hi_data: u64,
    executed: bool,
    completed: bool,
    released: bool,

    // LSQv2 vector path metadata + accumulator
    v2_routed: bool,
    /// Scalar load routed through Parent/LoadUnit (Q1 cutover).
    v2_scalar_routed: bool,
    v2_lq_idx: u32,
    v2_lq_pos: u64,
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
    amo_sq_idx: 0,
    has_amo_sq: false,
    force_virt: false,
    sq_snap: 0,
    exec_received: false,
    xlate_epoch: 0,
    is_vec: false,
    cluster_id: 0,
    iq_local_id: 0,
    vaddr: 0,
    is_split: false,
    split_lo_bytes: 0,
    split_hi_vaddr: 0,
    pa_lo_valid: false,
    pa_hi_valid: false,
    xlate_lo_sent: false,
    xlate_hi_sent: false,
    phys_addr: 0,
    phys_addr_hi: 0,
    memory_type: MEM_TYPE_CACHEABLE,
    fault_info: FAULT_NONE,
    issued: false,
    resp_lo_done: false,
    resp_hi_done: false,
    resp_lo_data: 0,
    resp_hi_data: 0,
    executed: false,
    completed: false,
    released: false,
    v2_routed: false,
    v2_scalar_routed: false,
    v2_lq_idx: 0,
    v2_lq_pos: 0,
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
    barrier: bool,
    is_fence_store: bool,
    cache_maintenance: bool,
    cbo_type: u8,
    amo_op: u8,
    force_virt: bool,

    // Execute / translate / STD / drain state
    exec_received: bool,
    xlate_epoch: u64,
    is_vec: bool,
    cluster_id: usize,
    iq_local_id: usize,
    vaddr: u64,
    is_split: bool,
    split_lo_bytes: u8,
    split_hi_vaddr: u64,
    pa_lo_valid: bool,
    pa_hi_valid: bool,
    xlate_lo_sent: bool,
    xlate_hi_sent: bool,
    phys_addr: u64,
    phys_addr_hi: u64,
    memory_type: u8,
    fault_info: FaultInfo,
    eff_addr_valid: bool,
    store_data: u64,
    data_valid: bool,
    amo_resolved: bool,
    non_spec_released: bool,
    sc_resolved: bool,
    sc_succeeded: bool,
    exec_resp_sent: bool,
    can_wb: bool,
    drain_in_flight: bool,
    drain_completed: bool,

    // LSQv2 vector store metadata
    v2_routed: bool,
    v2_vsq_id: u32,
    v2_vsq_pos: u64,
    vec_uop: VecLsqUop,
    v2_cmt_sent: bool,
    v2_exec_pending: bool,
    v2_exec_sent: bool,
    v2_exec_req: VecExecStoreReq,
    v2_std_req: ExecStoreDataReq,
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
    barrier: false,
    is_fence_store: false,
    cache_maintenance: false,
    cbo_type: CBO_NONE,
    amo_op: 0,
    force_virt: false,
    exec_received: false,
    xlate_epoch: 0,
    is_vec: false,
    cluster_id: 0,
    iq_local_id: 0,
    vaddr: 0,
    is_split: false,
    split_lo_bytes: 0,
    split_hi_vaddr: 0,
    pa_lo_valid: false,
    pa_hi_valid: false,
    xlate_lo_sent: false,
    xlate_hi_sent: false,
    phys_addr: 0,
    phys_addr_hi: 0,
    memory_type: MEM_TYPE_CACHEABLE,
    fault_info: FAULT_NONE,
    eff_addr_valid: false,
    store_data: 0,
    data_valid: false,
    amo_resolved: false,
    non_spec_released: false,
    sc_resolved: false,
    sc_succeeded: false,
    exec_resp_sent: false,
    can_wb: false,
    drain_in_flight: false,
    drain_completed: false,
    v2_routed: false,
    v2_vsq_id: 0,
    v2_vsq_pos: 0,
    vec_uop: VEC_LSQ_UOP_EMPTY,
    v2_cmt_sent: false,
    v2_exec_pending: false,
    v2_exec_sent: false,
    v2_exec_req: VEC_EXEC_STORE_EMPTY,
    v2_std_req: EXEC_STORE_DATA_EMPTY,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct CoreRsv {
    valid: bool,
    addr: u64,
    alloc_no: i64,
    rob_idx: usize,
}

const CORE_RSV_EMPTY: CoreRsv = CoreRsv {
    valid: false,
    addr: 0,
    alloc_no: 0,
    rob_idx: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct CoreIssueDelta {
    ld_issued_cnt: usize,
    ld_issued: [usize; 4],
    ld_fwd_cnt: usize,
    ld_fwd: [usize; 4],
    vec_ld_done_cnt: usize,
    vec_ld_done: [usize; 4],
    st_drain_cnt: usize,
    st_drain: [usize; 4],
    st_resp_cnt: usize,
    st_resp: [usize; 8],
    sc_res_cnt: usize,
    sc_res: [(usize, bool); 4],
    ld_rc_sent_cnt: usize,
    ld_rc_sent: [usize; 8],
    sc_rc_sent_cnt: usize,
    sc_rc_sent: [usize; 4],
    kill_rc_drained: usize,
    v2_ld_ins_cnt: usize,
    v2_ld_ins: [(usize, u32, u64); 4],
    v2_st_ins_cnt: usize,
    v2_st_ins: [(usize, u32, u64); 4],
    v2_mmu_sent: usize,
    v2_afault_sent: usize,
    v2_ld_pa_sent: usize,
    v2_st_pa_sent: usize,
    v2_vec_resp_sent: usize,
    v2_scalar_resp_sent: usize,
    v2_wakeup_sent: usize,
    v2_sc_ins_cnt: usize,
    v2_sc_ins: [(usize, u32, u64); 4],
    v2_st_cmt_cnt: usize,
    v2_st_cmt: [usize; 4],
    v2_st_done_cnt: usize,
    v2_st_done: [usize; 4],
    v2_vec_ld_exec_valid: bool,
    v2_vec_ld_exec_slot: usize,
    v2_vec_st_exec_valid: bool,
    v2_vec_st_exec_slot: usize,
    v2_squash_sent: [bool; 4],
    ld_xlate_sent: [usize; 32],
    ld_xlate_sent_cnt: usize,
    st_xlate_sent: [usize; 32],
    st_xlate_sent_cnt: usize,
    v2_mb_free: usize,
    v2_psq_free: usize,
    v2_st_ins_credits: usize,
}

const CORE_ISSUE_DELTA_EMPTY: CoreIssueDelta = CoreIssueDelta {
    ld_issued_cnt: 0,
    ld_issued: [0; 4],
    ld_fwd_cnt: 0,
    ld_fwd: [0; 4],
    vec_ld_done_cnt: 0,
    vec_ld_done: [0; 4],
    st_drain_cnt: 0,
    st_drain: [0; 4],
    st_resp_cnt: 0,
    st_resp: [0; 8],
    sc_res_cnt: 0,
    sc_res: [(0, false); 4],
    ld_rc_sent_cnt: 0,
    ld_rc_sent: [0; 8],
    sc_rc_sent_cnt: 0,
    sc_rc_sent: [0; 4],
    kill_rc_drained: 0,
    v2_ld_ins_cnt: 0,
    v2_ld_ins: [(0, 0, 0); 4],
    v2_st_ins_cnt: 0,
    v2_st_ins: [(0, 0, 0); 4],
    v2_mmu_sent: 0,
    v2_afault_sent: 0,
    v2_ld_pa_sent: 0,
    v2_st_pa_sent: 0,
    v2_vec_resp_sent: 0,
    v2_scalar_resp_sent: 0,
    v2_wakeup_sent: 0,
    v2_sc_ins_cnt: 0,
    v2_sc_ins: [(0, 0, 0); 4],
    v2_st_cmt_cnt: 0,
    v2_st_cmt: [0; 4],
    v2_st_done_cnt: 0,
    v2_st_done: [0; 4],
    v2_vec_ld_exec_valid: false,
    v2_vec_ld_exec_slot: 0,
    v2_vec_st_exec_valid: false,
    v2_vec_st_exec_slot: 0,
    v2_squash_sent: [false; 4],
    ld_xlate_sent: [0; 32],
    ld_xlate_sent_cnt: 0,
    st_xlate_sent: [0; 32],
    st_xlate_sent_cnt: 0,
    v2_mb_free: 8,
    v2_psq_free: 16,
    v2_st_ins_credits: 0,
};

#[ratchet::cl_pure]
pub mod pure {
    use super::{CoreLqEntry, CoreSqEntry};
    use crate::cl::params::{FLAT_INDEX_BASE_FLOAT, FLAT_INDEX_BASE_VEC, MAX_DEST_REGS};
    use crate::cl::types::{
        FaultInfo, LSQExecuteRespBundle, TranslateReq, VMContext, CBO_ZERO,
        FAULT_NONE, LSQ_EXEC_RESP_EMPTY, TRANSLATE_REQ_EMPTY,
    };

    pub fn encode_tag(is_sq: bool, is_frag1: bool, idx: usize, tag_n: u32) -> usize {
        let mask = 1usize.wrapping_shl(tag_n).wrapping_sub(1);
        let sq_b = if is_sq {
            1usize.wrapping_shl(tag_n.wrapping_add(1))
        } else {
            0
        };
        let f1_b = if is_frag1 {
            1usize.wrapping_shl(tag_n)
        } else {
            0
        };
        sq_b | f1_b | (idx & mask)
    }

    pub fn decode_tag(tag: usize, tag_n: u32) -> (bool, bool, usize) {
        let mask = 1usize.wrapping_shl(tag_n).wrapping_sub(1);
        let is_sq = (tag.wrapping_shr(tag_n.wrapping_add(1)) & 1) != 0;
        let is_frag1 = (tag.wrapping_shr(tag_n) & 1) != 0;
        (is_sq, is_frag1, tag & mask)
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
        r.v = vctx.v;
        r.satp = vctx.satp;
        r.vsatp = vctx.vsatp;
        r.hgatp = vctx.hgatp;
        r.hade_m = vctx.hade_m;
        r.hade_h = vctx.hade_h;
        r
    }

    pub fn sign_extend(val: u64, size: u8, is_signed: bool) -> u64 {
        let n = if size > 8 { 8usize } else { size as usize };
        let masked = if n == 0 {
            0
        } else if n >= 8 {
            val
        } else {
            val & 1u64.wrapping_shl((n * 8) as u32).wrapping_sub(1)
        };
        if is_signed && n > 0 && n < 8 {
            let sign_bit = 1u64.wrapping_shl((n * 8 - 1) as u32);
            if (masked & sign_bit) != 0 {
                return masked | !1u64.wrapping_shl((n * 8) as u32).wrapping_sub(1);
            }
        }
        masked
    }

    pub fn finalize_load_data(val: u64, size: u8, is_signed: bool, dest_flat: usize) -> u64 {
        let mut out = sign_extend(val, size, is_signed);
        if dest_flat >= FLAT_INDEX_BASE_FLOAT && dest_flat < FLAT_INDEX_BASE_VEC {
            if size == 4 {
                out |= 0xFFFF_FFFF_0000_0000;
            } else if size == 2 {
                out |= 0xFFFF_FFFF_FFFF_0000;
            }
        }
        out
    }

    pub fn ranges_overlap(a_pa: u64, a_sz: u8, b_pa: u64, b_sz: u8) -> bool {
        if a_sz == 0 || b_sz == 0 {
            return false;
        }
        let a_end = a_pa.wrapping_add(a_sz as u64);
        let b_end = b_pa.wrapping_add(b_sz as u64);
        a_pa < b_end && b_pa < a_end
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

    pub fn to_dcache_bank_map(bm: &[super::BankByteEntry; 16]) -> [crate::cl::types::DcacheBankByte; 16] {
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

    /// Map legacy `types::AMO_OP_*` (ADD=0, SWAP=1, XOR=2, OR=3, AND=4, MIN=5, MAX=6, MINU=7, MAXU=8)
    /// to `crate::cl::lsq_v2::store_unit::AMO_OP_*` and compute the RMW result.
    pub fn compute_legacy_amo(amo_op: u8, old_val: u64, rs2_val: u64, size: u8) -> u64 {
        let mapped = match amo_op {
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
        };
        crate::cl::lsq_v2::store_unit::pure::compute_amo_rmw(mapped, old_val, rs2_val, size)
    }

    /// Extract single byte at `pa` from a store entry (handles `CBO_ZERO` and cross-line stores).
    pub fn store_byte_at(s: &CoreSqEntry, pa: u64) -> (bool, u8) {
        if s.cache_maintenance {
            if s.cbo_type == CBO_ZERO {
                let line = s.phys_addr & !63u64;
                if pa >= line && pa < line.wrapping_add(64) {
                    return (true, 0);
                }
            }
            return (false, 0);
        }
        if !s.is_split {
            if pa >= s.phys_addr && pa < s.phys_addr.wrapping_add(s.mem_size as u64) {
                let off = (pa.wrapping_sub(s.phys_addr)) as u32;
                return (true, (s.store_data.wrapping_shr(off.wrapping_mul(8)) & 0xFF) as u8);
            }
        } else {
            let lo_sz = s.split_lo_bytes as u64;
            let hi_sz = (s.mem_size as u64).wrapping_sub(lo_sz);
            if pa >= s.phys_addr && pa < s.phys_addr.wrapping_add(lo_sz) {
                let off = (pa.wrapping_sub(s.phys_addr)) as u32;
                return (true, (s.store_data.wrapping_shr(off.wrapping_mul(8)) & 0xFF) as u8);
            }
            if pa >= s.phys_addr_hi && pa < s.phys_addr_hi.wrapping_add(hi_sz) {
                let off = (pa.wrapping_sub(s.phys_addr_hi).wrapping_add(lo_sz)) as u32;
                return (true, (s.store_data.wrapping_shr(off.wrapping_mul(8)) & 0xFF) as u8);
            }
        }
        (false, 0)
    }

    pub fn store_overlaps_load(s: &CoreSqEntry, l_pa: u64, l_sz: u8) -> bool {
        if s.cache_maintenance {
            let line = s.phys_addr & !63u64;
            return ranges_overlap(line, 64, l_pa, l_sz);
        }
        if !s.is_split {
            ranges_overlap(s.phys_addr, s.mem_size, l_pa, l_sz)
        } else {
            let lo_sz = s.split_lo_bytes;
            let hi_sz = s.mem_size.wrapping_sub(lo_sz);
            ranges_overlap(s.phys_addr, lo_sz, l_pa, l_sz)
                || ranges_overlap(s.phys_addr_hi, hi_sz, l_pa, l_sz)
        }
    }

    pub fn fault_none() -> FaultInfo {
        FAULT_NONE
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
    /// Per-LQ-slot 8-bit wrapping generation tag for D-Cache load-response matching (ADR-0005).
    #[state(default = [0; LQ_SZ])]
    lq_gen: [u8; LQ_SZ],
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
    /// External TLBI sync state (MMU spec section 4.14).
    #[state(default = [false; NT])]
    pub tlbi_pending: [bool; NT],
    #[state(default = [0; NT])]
    tlbi_epoch_at_inv: [u64; NT],
    #[state(default = [-1; NT])]
    tlbi_cmt_alloc: [i64; NT],
    #[state(default = [CORE_RSV_EMPTY; NT])]
    state_rsv: [CoreRsv; NT],
    #[state(default = [IEW_CMT_LSQ_SQ_EMPTY; NT])]
    state_viol_hold: [IEWCommitLsqSquash; NT],
    #[state(default = [(0, 0); 16])]
    state_kill_rc: [(usize, usize); 16],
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
    #[state(default = [MB_CREATE_VEC_LOAD_EMPTY; 4])]
    v2_vec_resp_q: [MbCreateVecLoadOut; 4],
    #[state(default = 0)]
    v2_vec_resp_len: usize,
    #[state(default = [PARENT_SCALAR_RESP_EMPTY; 4])]
    v2_scalar_resp_q: [ParentScalarRespOut; 4],
    #[state(default = 0)]
    v2_scalar_resp_len: usize,
    #[state(default = [PARENT_WAKEUP_EMPTY; 8])]
    v2_wakeup_q: [ParentWakeupOut; 8],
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
    v2_lq_enq_shadow: [u64; NT],
    #[state(default = [0; NT])]
    v2_sq_enq_shadow: [u64; NT],
    #[state(default = 8)]
    v2_mb_free: usize,
    #[state(default = 0)]
    v2_mb_resync_cd: u8,
    #[state(default = 16)]
    v2_psq_free: usize,
    #[state(default = 0)]
    v2_psq_resync_cd: u8,
    #[state(default = 0)]
    v2_vec_ld_cooldown: u8,
    #[state(default = 0)]
    v2_vec_st_cooldown: u8,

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
    pending_snoop: PendingBatch<EvictNotify, 4>,
    #[pending(vis = bypass)]
    pending_tlbi_inv: PendingBatch<usize, 4>,
    #[pending]
    pending_tlbi_sync_sent: PendingBatch<usize, 4>,
    #[pending]
    next_issue: Pending<CoreIssueDelta>,
    // Layer-1 buffered callbacks from LsqV2Subsystem (no vis=bypass -> cycle-free!).
    #[pending]
    pending_v2_mmu: PendingBatch<DtlbTranslateReq, 8>,
    #[pending]
    pending_v2_ld_pa: PendingBatch<LoadPaReq, 4>,
    #[pending]
    pending_v2_st_pa: PendingBatch<PsqDrainPaReq, 4>,
    #[pending]
    pending_v2_vec_resp: PendingBatch<MbCreateVecLoadOut, 4>,
    #[pending(vis = bypass)]
    pending_v2_scalar_resp: PendingBatch<ParentScalarRespOut, 4>,
    #[pending(vis = bypass)]
    pending_v2_wakeup: PendingBatch<ParentWakeupOut, 8>,
    #[pending]
    pending_v2_vrf: PendingBatch<MbVrfWriteBatch, 4>,
    #[pending]
    pending_v2_afault: PendingBatch<PsqAsyncFaultOut, 8>,

    // Outbound callers to core & memory hierarchy.
    #[caller]
    pub csr_vm_read: Caller<usize, VMContext>,
    #[caller]
    pub translate_req: Caller<TranslateReq, ()>,
    #[caller]
    pub dcache_load_req: Caller<LoadToDCacheReq, ()>,
    #[caller]
    pub dcache_store_pa_req: Caller<StoreToDCacheReq, ()>,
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

    // Outbound callers into LsqV2ParentCL (live vector LSU path).
    #[caller]
    pub v2_insert_load: Caller<ParentInsertLoadReq, crate::cl::lsq_v2::parent::ParentInsertLoadResp>,
    #[caller]
    pub v2_insert_store: Caller<ParentInsertStoreReq, crate::cl::lsq_v2::parent::ParentInsertStoreResp>,
    #[caller]
    pub v2_exec_vec_load: Caller<VecExecLoadReq, ()>,
    #[caller]
    pub v2_exec_scalar_load: Caller<ScalarExecLoadReq, ()>,
    #[caller]
    pub v2_exec_vec_store: Caller<VecExecStoreReq, ()>,
    #[caller]
    pub v2_exec_store_data: Caller<ExecStoreDataReq, ()>,
    #[caller]
    pub v2_commit_loads: Caller<ParentCommitLoadsReq, ()>,
    #[caller]
    pub v2_commit_stores: Caller<ParentCommitStoresReq, ()>,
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
    pub v2_snoop: Caller<u64, bool>,
    #[caller]
    pub v2_mb_free_port: Caller<(), usize>,
    #[caller]
    pub v2_psq_free_port: Caller<(), usize>,
    #[caller]
    pub v2_psq_drained: Caller<(usize, u64), bool>,
    #[caller]
    pub v2_lu_vec_busy: Caller<(), bool>,
    #[caller]
    pub v2_su_vec_busy: Caller<(), bool>,
    #[caller]
    pub v2_vsq_entry_read: Caller<VsqEntryRef, VsqEntry>,

    pub lq_pt: usize,
    pub sq_pt: usize,
    pub tag_n: u32,
}

impl<const LQ_SZ: usize, const SQ_SZ: usize, const NT: usize> LsqV2CoreBridgeCL<LQ_SZ, SQ_SZ, NT> {
    pub fn construct() -> Self {
        assert!(LQ_SZ >= 2 && SQ_SZ >= 2 && NT >= 1);
        let lq_pt = LQ_SZ / NT;
        let sq_pt = SQ_SZ / NT;
        let max_sz = if LQ_SZ > SQ_SZ { LQ_SZ } else { SQ_SZ };
        let tag_n = crate::cl::lsq_v2::config::ceil_log2(max_sz) as u32;
        Self::cl_new(lq_pt, sq_pt, tag_n)
    }

}

#[cl_impl]
impl<const LQ_SZ: usize, const SQ_SZ: usize, const NT: usize> LsqV2CoreBridgeCL<LQ_SZ, SQ_SZ, NT> {
    #[callee]
    pub fn free_lq_entries(&self, tid: usize) -> usize {
        if tid < NT {
            self.lq_pt.saturating_sub(self.lq_count[tid])
        } else {
            0
        }
    }

    #[callee]
    pub fn free_sq_entries(&self, tid: usize) -> usize {
        if tid < NT {
            self.sq_pt.saturating_sub(self.sq_count[tid])
        } else {
            0
        }
    }

    #[callee(rdy = !self.v2_recovering[0] && self.pending_ins_load.len() < LOAD_INSERT_PORTS && self.v2_mb_free > self.pending_ins_load.len() && self.lq_count[0].wrapping_add(self.pending_ins_load.len()) < self.lq_pt, vis = bypass)]
    pub fn insert_load(&mut self, req: LSQInsertLoadReq) -> usize {
        let tid = req.tid;
        let base = tid.wrapping_mul(self.lq_pt);
        let pending_same = self.pending_ins_load.len();
        let slot = base.wrapping_add(self.lq_tail[tid].wrapping_add(pending_same) % self.lq_pt);
        let sq_snap = self.sq_alloc_counter[tid].wrapping_add(self.pending_ins_store.len() as u64);
        self.pending_ins_load.push((slot, sq_snap, req));
        slot
    }

    #[callee(rdy = !self.v2_recovering[0] && self.pending_ins_store.len() < STORE_INSERT_PORTS && self.v2_psq_free >= 16usize.wrapping_mul(self.pending_ins_store.len().wrapping_add(1)) && self.sq_count[0].wrapping_add(self.pending_ins_store.len()) < self.sq_pt, vis = bypass)]
    pub fn insert_store(&mut self, req: LSQInsertStoreReq) -> usize {
        let tid = req.tid;
        let base = tid.wrapping_mul(self.sq_pt);
        let pending_same = self.pending_ins_store.len();
        let slot = base.wrapping_add(self.sq_tail[tid].wrapping_add(pending_same) % self.sq_pt);
        let sq_alloc = self.sq_alloc_counter[tid].wrapping_add(pending_same as u64);
        self.pending_ins_store.push((slot, sq_alloc, req));
        slot
    }

    #[callee(vis = bypass)]
    pub fn execute_load(&mut self, req: LSQExecLoadReq) {
        self.pending_exec_load.push(req);
    }

    #[callee(vis = bypass)]
    pub fn execute_store(&mut self, req: LSQExecStoreReq) {
        self.pending_exec_store.push(req);
    }

    #[callee(vis = bypass)]
    pub fn execute_vec_load(&mut self, req: LSQExecVecLoadReq) {
        self.pending_exec_vec_load.push(req);
    }

    #[callee(vis = bypass)]
    pub fn execute_vec_store(&mut self, req: LSQExecVecStoreReq) {
        self.pending_exec_vec_store.push(req);
    }

    #[callee(vis = bypass)]
    pub fn execute_store_data(&mut self, req: SQSetStoreDataReq) {
        self.pending_store_data.push(req);
    }

    #[callee(rdy = self.pending_xlate_res.len() < 8, vis = bypass)]
    pub fn translate_result(&mut self, resp: TranslateResult) {
        self.pending_xlate_res.push(resp);
    }

    #[callee(vis = bypass)]
    pub fn dcache_load_resp(&mut self, resp: LoadDCacheResp) {
        self.pending_dc_load_resp.push(resp);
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

    #[callee(vis = bypass)]
    pub fn snoop_inv(&mut self, ev: EvictNotify) {
        self.pending_snoop.push(ev);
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
    pub fn v2_recv_store_pa(&mut self, r: PsqDrainPaReq) {
        self.pending_v2_st_pa.push(r);
    }
    #[callee]
    pub fn v2_recv_vec_resp(&mut self, r: MbCreateVecLoadOut) {
        self.pending_v2_vec_resp.push(r);
    }
    #[callee]
    pub fn v2_recv_scalar_resp(&mut self, r: ParentScalarRespOut) {
        self.pending_v2_scalar_resp.push(r);
    }
    #[callee]
    pub fn v2_recv_wakeup(&mut self, r: ParentWakeupOut) {
        self.pending_v2_wakeup.push(r);
    }
    #[callee]
    pub fn v2_recv_vrf_write(&mut self, r: MbVrfWriteBatch) {
        self.pending_v2_vrf.push(r);
    }
    /// Parent `ext_async_fault` intake: always ready (spec 3.8
    /// fire-and-forget); records stage in `v2_afault_q`.
    #[callee]
    pub fn v2_recv_async_fault(&mut self, r: PsqAsyncFaultOut) {
        self.pending_v2_afault.push(r);
    }

    // ---- ONCE: emit requests, completions, forwarding, and mirror events ----

    #[once]
    pub fn up_process(&mut self) {
        let mut delta = CORE_ISSUE_DELTA_EMPTY;
        // 0. Emit sticky violation signal if active, and drain queued kill fu_real_completes.
        let mut vt = 0;
        while vt < NT {
            if self.state_viol_hold[vt].valid && self.lsq_violation_squash.rdy() {
                self.lsq_violation_squash.call(self.state_viol_hold[vt]);
            }
            vt += 1;
        }

        // TLBI notice mirrors into the vector parent; the sync
        // report fires only when the squash epoch has advanced
        // past the notice, the queue holds no uncommitted entry
        // for the thread, and no pre-squash response echo stands.
        for tid in self.pending_tlbi_inv.iter() {
            let _ = self.v2_tlbi_inv.try_call(*tid);
        }
        {
            let mut t = 0;
            while t < NT {
                if self.tlbi_pending[t]
                    && self.state_epoch[t] != self.tlbi_epoch_at_inv[t]
                    && self.lsq_tlbi_sync_comp.rdy()
                {
                    let mut any_uncommitted = false;
                    let mut i = 0;
                    while i < LQ_SZ {
                        if self.lq[i].valid
                            && self.lq[i].tid == t
                            && self.lq[i].alloc_no > self.tlbi_cmt_alloc[t]
                        {
                            any_uncommitted = true;
                        }
                        i += 1;
                    }
                    let mut i = 0;
                    while i < SQ_SZ {
                        if self.sq[i].valid
                            && self.sq[i].tid == t
                            && self.sq[i].alloc_no > self.tlbi_cmt_alloc[t]
                            && !self.sq[i].can_wb
                        {
                            any_uncommitted = true;
                        }
                        i += 1;
                    }
                    let mut any_echo = false;
                    for tr in self.pending_xlate_res.iter() {
                        if tr.epoch < self.state_epoch[t] {
                            any_echo = true;
                        }
                    }
                    if !any_uncommitted && !any_echo {
                        self.lsq_tlbi_sync_comp.call(t);
                        self.pending_tlbi_sync_sent.push(t);
                    }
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

        // 1. Mirror E1 snoop_inv into LsqV2ParentCL.
        for ev in self.pending_snoop.iter() {
            let _ = self.v2_snoop.try_call(ev.line_addr);
        }

        // 2. Route vector load/store dispatches and executions into LsqV2ParentCL.
        for (slot, _sq_snap, req) in self.pending_ins_load.iter() {
            if req.vec_uop.isvec {
                let mut vu = req.vec_uop;
                vu.dest_vec_reg = req.dest_phys_reg;
                let resp = self.v2_insert_load.call(ParentInsertLoadReq {
                    tid: req.tid,
                    seqnum: req.seqnum,
                    pc: req.pc,
                    rob_idx: (req.alloc_no as u32) & 0xFFFF,
                    sre_id: req.sre_id.unwrap_or(0) as u32,
                    mem_size: req.mem_size,
                    is_signed: req.is_signed,
                    is_lr: req.is_lr,
                    is_atomic: req.is_atomic,
                    is_acquire: req.is_acquire,
                    strictly_ordered: false,
                    force_virt: req.force_virt,
                    dest_phys_reg: req.dest_phys_reg,
                    cluster_id: req.cluster_id,
                    iq_local_id: req.iq_local_id,
                    amo_sq_phys_idx: 0,
                    vec_uop: vu,
                    sib_total: req.sib_total,
                });
                if resp.accepted && delta.v2_ld_ins_cnt < 4 {
                    delta.v2_ld_ins[delta.v2_ld_ins_cnt] = (*slot, resp.lq_idx, resp.lq_pos);
                    delta.v2_ld_ins_cnt = delta.v2_ld_ins_cnt.wrapping_add(1);
                }
            }
        }
        for (slot, _sq_alloc, req) in self.pending_ins_store.iter() {
            if req.vec_uop.isvec {
                let resp = self.v2_insert_store.call(ParentInsertStoreReq {
                    tid: req.tid,
                    seqnum: req.seqnum,
                    pc: req.pc,
                    rob_idx: (req.alloc_no as u32) & 0xFFFF,
                    mem_size: req.mem_size,
                    is_sc: req.is_sc,
                    is_atomic: req.is_atomic,
                    is_release: req.is_release,
                    is_cbo: req.cache_maintenance,
                    cbo_type: req.cbo_type,
                    barrier: req.barrier,
                    is_fence: req.is_fence_store,
                    amo_op: req.amo_op,
                    amo_pair_lq_idx: 0,
                    force_virt: req.force_virt,
                    dest_phys_reg: req.dest_phys_reg,
                    cluster_id: req.cluster_id,
                    iq_local_id: req.iq_local_id,
                    vec_uop: req.vec_uop,
                });
                if resp.accepted && delta.v2_st_ins_cnt < 4 {
                    delta.v2_st_ins[delta.v2_st_ins_cnt] = (*slot, resp.vsq_id, resp.vsq_pos);
                    delta.v2_st_ins_cnt = delta.v2_st_ins_cnt.wrapping_add(1);
                    delta.v2_st_ins_credits = delta.v2_st_ins_credits.wrapping_add(req.vec_uop.ns_ls_elem as usize);
                }
            }
        }

        // Issue oldest ready v2_routed vector load once LoadUnit is not busy and older SQ stores have drained.
        if self.v2_vec_ld_cooldown == 0 && !self.v2_lu_vec_busy.call(()) {
            let mut best_li = LQ_SZ;
            let mut best_alloc = i64::MAX;
            let mut li = 0usize;
            while li < LQ_SZ {
                let e = self.lq[li];
                if e.valid && e.v2_routed && e.v2_exec_pending && !e.v2_exec_sent && !e.completed {
                    let mut blocked_by_store = false;
                    let mut si = 0usize;
                    while si < SQ_SZ {
                        let s = self.sq[si];
                        if s.valid && s.tid == e.tid && s.sq_alloc < e.sq_snap && !s.drain_completed {
                            blocked_by_store = true;
                            break;
                        }
                        si = si.wrapping_add(1);
                    }
                    if !blocked_by_store && e.alloc_no < best_alloc {
                        best_alloc = e.alloc_no;
                        best_li = li;
                    }
                }
                li = li.wrapping_add(1);
            }
            if best_li < LQ_SZ {
                let _ = self.v2_exec_vec_load.try_call(self.lq[best_li].v2_exec_req);
                delta.v2_vec_ld_exec_valid = true;
                delta.v2_vec_ld_exec_slot = best_li;
            }
        }
        // Issue oldest ready v2_routed vector store once StoreUnit is not busy.
        if self.v2_vec_st_cooldown == 0 && !self.v2_su_vec_busy.call(()) {
            let mut best_si = SQ_SZ;
            let mut best_alloc = i64::MAX;
            let mut si = 0usize;
            while si < SQ_SZ {
                let s = self.sq[si];
                if s.valid && s.v2_routed && s.v2_exec_pending && !s.v2_exec_sent {
                    if s.alloc_no < best_alloc {
                        best_alloc = s.alloc_no;
                        best_si = si;
                    }
                }
                si = si.wrapping_add(1);
            }
            if best_si < SQ_SZ {
                let _ = self.v2_exec_store_data.try_call(self.sq[best_si].v2_std_req);
                let _ = self.v2_exec_vec_store.try_call(self.sq[best_si].v2_exec_req);
                delta.v2_vec_st_exec_valid = true;
                delta.v2_vec_st_exec_slot = best_si;
            }
        }

        // Drain staged v2 MMU, D-Cache Load/Store PA, and MergeBuffer vector load completions.
        let mut m_i = 0usize;
        while m_i < self.v2_mmu_len && self.translate_req.rdy() {
            let mr = self.v2_mmu_q[m_i];
            let vctx = self.csr_vm_read.call(mr.tid);
            let mut tr = pure::build_translate_req(
                V2_TAG_BIT | (mr.tag & 0x7FFF),
                mr.vaddr,
                mr.tid,
                mr.cmd,
                self.state_epoch[mr.tid],
                mr.force_virt,
                16,
                vctx,
            );
            tr.tlb_hint = mr.tlb_hint as u64;
            self.translate_req.call(tr);
            m_i = m_i.wrapping_add(1);
        }
        delta.v2_mmu_sent = m_i;

        let mut lp_i = 0usize;
        while lp_i < self.v2_ld_pa_len && self.dcache_load_req.rdy() {
            let lr = self.v2_ld_pa_q[lp_i];
            self.dcache_load_req.call(LoadToDCacheReq {
                paddr: lr.paddr,
                size: 16,
                idx: V2_DC_IDX_BIT | (lr.idx & 0x7FFF),
                is_frag1: lr.is_frag1,
                memory_type: lr.memory_type,
                cflow_hint: lr.cflow_hint,
                bank_map: pure::to_dcache_bank_map(&lr.bank_map),
                use_bank_map: true,
                excl: false,
            });
            lp_i = lp_i.wrapping_add(1);
        }
        delta.v2_ld_pa_sent = lp_i;

        let mut sp_i = 0usize;
        while sp_i < self.v2_st_pa_len && self.dcache_store_pa_req.rdy() {
            let sr = self.v2_st_pa_q[sp_i];
            let enc_idx = V2_DC_IDX_BIT | (sr.idx & 0x7FFF);
            self.dcache_store_pa_req.call(StoreToDCacheReq {
                phys_addr: sr.phys_addr,
                size: sr.size,
                data: 0,
                cbo_type: sr.cbo_type,
                idx: enc_idx,
                is_frag1: sr.is_frag1,
                memory_type: sr.memory_type,
                barrier: false,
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

        let mut vr_i = 0usize;
        while vr_i < self.v2_vec_resp_len && self.lsq_execute_resp.rdy() {
            let vr = self.v2_vec_resp_q[vr_i];
            let mut j = 0usize;
            while j < LQ_SZ {
                let e = self.lq[j];
                if e.valid && e.v2_routed && !e.completed && e.tid == vr.tid && e.v2_lq_idx == vr.entry_id {
                    self.lsq_execute_resp
                        .call(pure::build_vec_load_resp(&e, e.vec_accum, vr.fault_info));
                    if self.fu_real_complete.rdy() {
                        self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                        if delta.ld_rc_sent_cnt < 8 {
                            delta.ld_rc_sent[delta.ld_rc_sent_cnt] = j;
                            delta.ld_rc_sent_cnt += 1;
                        }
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

        // Scalar Parent/LoadUnit completions (Q1 cutover): match
        // the routed LQ entry by (tid, rob domain) and complete
        // through the same resp/real/sb path as legacy loads.
        let mut sr_i = 0usize;
        while sr_i < self.v2_scalar_resp_len && self.lsq_execute_resp.rdy() {
            let sr = self.v2_scalar_resp_q[sr_i];
            let mut j = 0usize;
            while j < LQ_SZ {
                let e = self.lq[j];
                if e.valid
                    && e.v2_scalar_routed
                    && !e.completed
                    && e.tid == sr.tid
                    && ((e.alloc_no as u32) & 0xFFFF) == sr.rob_idx
                {
                    let res = pure::finalize_load_data(
                        sr.data,
                        e.mem_size,
                        e.is_signed,
                        e.dest_phys_reg,
                    );
                    let mut e2 = e;
                    e2.cluster_id = sr.cluster_id;
                    e2.iq_local_id = sr.iq_local_id;
                    self.lsq_execute_resp
                        .call(pure::build_load_resp(&e2, res, sr.fault));
                    if self.fu_real_complete.rdy() {
                        self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                        if delta.ld_rc_sent_cnt < 8 {
                            delta.ld_rc_sent[delta.ld_rc_sent_cnt] = j;
                            delta.ld_rc_sent_cnt = delta.ld_rc_sent_cnt.wrapping_add(1);
                        }
                    }
                    if e.dest_valid && !sr.fault.fault_valid && self.sb_set_reg.rdy() {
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
            sr_i = sr_i.wrapping_add(1);
        }
        delta.v2_scalar_resp_sent = sr_i;

        // Wakeup correction signals to IQ: early pop, NACK
        // retraction, compensating real for dropped passes.
        let mut wk_i = 0usize;
        while wk_i < self.v2_wakeup_len {
            let wk = self.v2_wakeup_q[wk_i];
            if wk.kind == WAKE_EARLY {
                if self.fu_early_complete.rdy() {
                    self.fu_early_complete.call(FUEarlyCompleteMsg {
                        cluster_id: wk.cluster_id,
                        iq_local_id: wk.iq_local_id,
                        seqnum: ProbeVal::new(0),
                    });
                }
            } else if wk.kind == WAKE_NACK {
                if self.fu_nack.rdy() {
                    self.fu_nack.call((wk.cluster_id, wk.iq_local_id));
                }
            } else if self.fu_real_complete.rdy() {
                self.fu_real_complete.call((wk.cluster_id, wk.iq_local_id));
            }
            wk_i = wk_i.wrapping_add(1);
        }
        delta.v2_wakeup_sent = wk_i;

        // Forward vector load commits to LsqV2ParentCL.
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
                        if e.v2_routed || e.v2_scalar_routed {
                            found = true;
                            max_pos = e.v2_lq_pos;
                            max_seq = e.seqnum;
                            last_rob = (e.alloc_no as u32) & 0xFFFF;
                        }
                    } else {
                        break;
                    }
                    k = k.wrapping_add(1);
                }
                if found {
                    let _ = self.v2_commit_loads.try_call(ParentCommitLoadsReq {
                        tid: cl.tid,
                        youngest_seqnum: max_seq,
                        retire_pos: max_pos as i64,
                        rob_idx: last_rob,
                        commit_priv: 3,
                    });
                }
            }
        }

        // 2b. Retry scalar translations that backpressure held at
        // execute time. The entry holds the request; no direct
        // data TLB call drops when the MMU side is not ready.
        {
            let mut li = 0usize;
            while li < LQ_SZ && self.translate_req.rdy() && delta.ld_xlate_sent_cnt < 16 {
                let e = self.lq[li];
                if e.valid
                    && e.exec_received
                    && !e.is_vec
                    && !e.v2_routed
                    && !e.completed
                    && !e.fault_info.fault_valid
                    && e.tid < NT
                    && e.xlate_epoch == self.state_epoch[e.tid]
                    && (!e.xlate_lo_sent || (e.is_split && !e.xlate_hi_sent))
                {
                    let vctx = self.csr_vm_read.call(e.tid);
                    let cmd = if e.is_atomic { CMD_ATOM_W } else { CMD_LD };
                    if !e.xlate_lo_sent {
                        let sz0 = if e.is_split { e.split_lo_bytes } else { e.mem_size };
                        self.translate_req.call(pure::build_translate_req(
                            pure::encode_tag(false, false, li, self.tag_n),
                            e.vaddr,
                            e.tid,
                            cmd,
                            e.xlate_epoch,
                            e.force_virt,
                            sz0,
                            vctx,
                        ));
                        if delta.ld_xlate_sent_cnt < 32 {
                            delta.ld_xlate_sent[delta.ld_xlate_sent_cnt] = li;
                            delta.ld_xlate_sent_cnt += 1;
                        }
                    } else if self.translate_req.rdy() {
                        self.translate_req.call(pure::build_translate_req(
                            pure::encode_tag(false, true, li, self.tag_n),
                            e.split_hi_vaddr,
                            e.tid,
                            cmd,
                            e.xlate_epoch,
                            e.force_virt,
                            e.mem_size.wrapping_sub(e.split_lo_bytes),
                            vctx,
                        ));
                        if delta.ld_xlate_sent_cnt < 32 {
                            delta.ld_xlate_sent[delta.ld_xlate_sent_cnt] = li + 128;
                            delta.ld_xlate_sent_cnt += 1;
                        }
                    }
                }
                li += 1;
            }
            let mut si = 0usize;
            while si < SQ_SZ && self.translate_req.rdy() && delta.st_xlate_sent_cnt < 16 {
                let e = self.sq[si];
                if e.valid
                    && e.exec_received
                    && !e.is_vec
                    && !e.v2_routed
                    && !e.is_fence_store
                    && !e.fault_info.fault_valid
                    && e.tid < NT
                    && e.xlate_epoch == self.state_epoch[e.tid]
                    && (!e.xlate_lo_sent || (e.is_split && !e.xlate_hi_sent))
                {
                    let vctx = self.csr_vm_read.call(e.tid);
                    let cmd = if e.is_atomic || e.is_sc {
                        CMD_ATOM_W
                    } else if e.cache_maintenance && e.cbo_type != CBO_ZERO {
                        CMD_CBO_M
                    } else {
                        CMD_ST
                    };
                    if !e.xlate_lo_sent {
                        let eff_sz = if e.cache_maintenance {
                            CACHE_BLK_SIZE as u8
                        } else {
                            e.mem_size
                        };
                        let sz0 = if e.is_split { e.split_lo_bytes } else { eff_sz };
                        self.translate_req.call(pure::build_translate_req(
                            pure::encode_tag(true, false, si, self.tag_n),
                            e.vaddr,
                            e.tid,
                            cmd,
                            e.xlate_epoch,
                            e.force_virt,
                            sz0,
                            vctx,
                        ));
                        if delta.st_xlate_sent_cnt < 32 {
                            delta.st_xlate_sent[delta.st_xlate_sent_cnt] = si;
                            delta.st_xlate_sent_cnt += 1;
                        }
                    } else if self.translate_req.rdy() {
                        self.translate_req.call(pure::build_translate_req(
                            pure::encode_tag(true, true, si, self.tag_n),
                            e.split_hi_vaddr,
                            e.tid,
                            cmd,
                            e.xlate_epoch,
                            e.force_virt,
                            e.mem_size.wrapping_sub(e.split_lo_bytes),
                            vctx,
                        ));
                        if delta.st_xlate_sent_cnt < 32 {
                            delta.st_xlate_sent[delta.st_xlate_sent_cnt] = si + 128;
                            delta.st_xlate_sent_cnt += 1;
                        }
                    }
                }
                si += 1;
            }
        }

        // 3. Issue TranslateReq for incoming execute_load & execute_store (unless squashed or misaligned).
        for el in self.pending_exec_load.iter() {
            if el.squashed {
                if self.fu_real_complete.rdy() {
                    self.fu_real_complete.call((el.cluster_id, el.iq_local_id));
                }
            } else if el.lq_idx < LQ_SZ && self.lq[el.lq_idx].valid {
                let e = self.lq[el.lq_idx];
                if sq_active && e.tid == sq_req.tid && e.alloc_no > sq_req.boundary_alloc_no {
                    continue;
                }
                let mis = (e.is_lr || e.is_atomic)
                    && e.mem_size > 0
                    && (el.eff_addr % (e.mem_size as u64)) != 0;
                if mis {
                    let flt = FaultInfo {
                        fault_valid: true,
                        fault_code: if e.is_atomic { 7 } else { 5 }, // Store/AMO or Load access fault
                        fault_addr: el.eff_addr,
                        fault_addr2: 0,
                        fault_inst: 0,
                    };
                    let mut e2 = e;
                    e2.cluster_id = el.cluster_id;
                    e2.iq_local_id = el.iq_local_id;
                    if self.lsq_execute_resp.rdy() {
                        self.lsq_execute_resp.call(pure::build_load_resp(&e2, 0, flt));
                    }
                    if self.fu_real_complete.rdy() {
                        self.fu_real_complete.call((el.cluster_id, el.iq_local_id));
                    }
                } else if !e.is_vec
                    && !e.is_lr
                    && !e.is_atomic
                    && !e.is_acquire
                    && e.mem_size >= 1
                    && e.mem_size <= 8
                    && ((el.eff_addr & 0x3F) + (e.mem_size as u64)) <= 64
                    && self.v2_st_pa_len == 0
                    && self.v2_st_inflight == 0
                    && delta.v2_sc_ins_cnt < 4
                    && {
                        // No older undrained scalar store: scalar
                        // stores stay on the legacy SQ in this
                        // slice, so a routed load must not need
                        // legacy forwarding or RAW replay. PSQ
                        // query (Parent W3) covers vector stores.
                        let mut older = false;
                        let mut si = 0usize;
                        while si < SQ_SZ {
                            let s = self.sq[si];
                            if s.valid
                                && s.tid == e.tid
                                && s.sq_alloc < e.sq_snap
                                && !s.drain_completed
                            {
                                older = true;
                                break;
                            }
                            si = si.wrapping_add(1);
                        }
                        !older
                    }
                {
                    // Q1 scalar cutover: insert + execute through
                    // Parent/LoadUnit. Refusal falls back to the
                    // legacy translate path below on a later
                    // execute presentation; the insert is the
                    // only state created before acceptance.
                    let resp = self.v2_insert_load.call(ParentInsertLoadReq {
                        tid: e.tid,
                        seqnum: e.seqnum,
                        pc: e.pc,
                        rob_idx: (e.alloc_no as u32) & 0xFFFF,
                        sre_id: if e.sre_id < 0 { 0 } else { e.sre_id as u32 },
                        mem_size: e.mem_size,
                        is_signed: e.is_signed,
                        is_lr: false,
                        is_atomic: false,
                        is_acquire: false,
                        strictly_ordered: false,
                        force_virt: e.force_virt,
                        dest_phys_reg: e.dest_phys_reg,
                        cluster_id: el.cluster_id,
                        iq_local_id: el.iq_local_id,
                        amo_sq_phys_idx: 0,
                        vec_uop: VEC_LSQ_UOP_EMPTY,
                        sib_total: 1,
                    });
                    if resp.accepted {
                        let _ = self.v2_exec_scalar_load.try_call(ScalarExecLoadReq {
                            valid: true,
                            tid: e.tid,
                            rob_idx: (e.alloc_no as u32) & 0xFFFF,
                            sre_id: if e.sre_id < 0 { 0 } else { e.sre_id as u32 },
                            pc: e.pc,
                            lq_idx: resp.lq_idx,
                            lq_pos: resp.lq_pos,
                            sq_snap: self.v2_sq_enq_shadow[e.tid] as u32,
                            vaddr: el.eff_addr,
                            size: e.mem_size,
                            is_signed: e.is_signed,
                            dest_phys_reg: e.dest_phys_reg,
                            is_lr: false,
                            is_amo_half: false,
                            strictly_ordered: false,
                            aq_class: false,
                            force_virt: e.force_virt,
                            ss_dep_valid: false,
                            ss_dep_sq_idx: 0,
                            ss_dep_strict: false,
                            cluster_id: el.cluster_id,
                            iq_local_id: el.iq_local_id,
                        });
                        delta.v2_sc_ins[delta.v2_sc_ins_cnt] =
                            (el.lq_idx, resp.lq_idx, resp.lq_pos);
                        delta.v2_sc_ins_cnt = delta.v2_sc_ins_cnt.wrapping_add(1);
                    } else if self.translate_req.rdy() {
                        let vctx = self.csr_vm_read.call(e.tid);
                        let tag0 = pure::encode_tag(false, false, el.lq_idx, self.tag_n);
                        self.translate_req.call(pure::build_translate_req(
                            tag0,
                            el.eff_addr,
                            e.tid,
                            CMD_LD,
                            self.state_epoch[e.tid],
                            e.force_virt,
                            e.mem_size,
                            vctx,
                        ));
                    }
                } else if self.translate_req.rdy() {
                    let vctx = self.csr_vm_read.call(e.tid);
                    let cmd = if e.is_atomic { CMD_ATOM_W } else { CMD_LD };
                    let tag0 = pure::encode_tag(false, false, el.lq_idx, self.tag_n);
                    let crosses = ((el.eff_addr & 0x3F) + (e.mem_size as u64)) > 64;
                    let sz0 = if crosses {
                        (64 - (el.eff_addr & 0x3F)) as u8
                    } else {
                        e.mem_size
                    };
                    self.translate_req.call(pure::build_translate_req(
                        tag0,
                        el.eff_addr,
                        e.tid,
                        cmd,
                        self.state_epoch[e.tid],
                        e.force_virt,
                        sz0,
                        vctx,
                    ));
                    if delta.ld_xlate_sent_cnt < 32 {
                        delta.ld_xlate_sent[delta.ld_xlate_sent_cnt] = el.lq_idx;
                        delta.ld_xlate_sent_cnt += 1;
                    }
                    if crosses && self.translate_req.rdy() {
                        let hi_va = (el.eff_addr & !63u64).wrapping_add(64);
                        let sz1 = e.mem_size.wrapping_sub(sz0);
                        let tag1 = pure::encode_tag(false, true, el.lq_idx, self.tag_n);
                        self.translate_req.call(pure::build_translate_req(
                            tag1,
                            hi_va,
                            e.tid,
                            cmd,
                            self.state_epoch[e.tid],
                            e.force_virt,
                            sz1,
                            vctx,
                        ));
                        if delta.ld_xlate_sent_cnt < 32 {
                            delta.ld_xlate_sent[delta.ld_xlate_sent_cnt] = el.lq_idx + 128;
                            delta.ld_xlate_sent_cnt += 1;
                        }
                    }
                }
            }
        }

        for es in self.pending_exec_store.iter() {
            if es.squashed {
                if es.sq_idx < SQ_SZ && self.sq[es.sq_idx].valid && self.sq[es.sq_idx].is_sc {
                    if self.fu_real_complete.rdy() {
                        self.fu_real_complete.call((es.cluster_id, es.iq_local_id));
                    }
                }
            } else if es.sq_idx < SQ_SZ && self.sq[es.sq_idx].valid {
                let e = self.sq[es.sq_idx];
                if sq_active && e.tid == sq_req.tid && !e.can_wb && e.alloc_no > sq_req.boundary_alloc_no {
                    continue;
                }
                if e.is_fence_store {
                    continue;
                }
                let mis = (e.is_sc || e.is_atomic)
                    && e.mem_size > 0
                    && (es.eff_addr % (e.mem_size as u64)) != 0;
                if mis {
                    let flt = FaultInfo {
                        fault_valid: true,
                        fault_code: 7, // Store/AMO access fault
                        fault_addr: es.eff_addr,
                        fault_addr2: 0,
                        fault_inst: 0,
                    };
                    let mut e2 = e;
                    e2.cluster_id = es.cluster_id;
                    e2.iq_local_id = es.iq_local_id;
                    if self.lsq_execute_resp.rdy() {
                        self.lsq_execute_resp.call(pure::build_store_resp(&e2, 0, flt));
                    }
                    if e.is_sc && self.fu_real_complete.rdy() {
                        self.fu_real_complete.call((es.cluster_id, es.iq_local_id));
                    }
                } else if self.translate_req.rdy() {
                    let vctx = self.csr_vm_read.call(e.tid);
                    let cmd = if e.is_atomic || e.is_sc {
                        CMD_ATOM_W
                    } else if e.cache_maintenance && e.cbo_type != CBO_ZERO {
                        CMD_CBO_M
                    } else {
                        CMD_ST
                    };
                    let eff_sz = if e.cache_maintenance {
                        CACHE_BLK_SIZE as u8
                    } else {
                        e.mem_size
                    };
                    let crosses =
                        !e.cache_maintenance && ((es.eff_addr & 0x3F) + (eff_sz as u64)) > 64;
                    let sz0 = if crosses {
                        (64 - (es.eff_addr & 0x3F)) as u8
                    } else {
                        eff_sz
                    };
                    let tag0 = pure::encode_tag(true, false, es.sq_idx, self.tag_n);
                    self.translate_req.call(pure::build_translate_req(
                        tag0,
                        es.eff_addr,
                        e.tid,
                        cmd,
                        self.state_epoch[e.tid],
                        e.force_virt,
                        sz0,
                        vctx,
                    ));
                    if delta.st_xlate_sent_cnt < 32 {
                        delta.st_xlate_sent[delta.st_xlate_sent_cnt] = es.sq_idx;
                        delta.st_xlate_sent_cnt += 1;
                    }
                    if crosses && self.translate_req.rdy() {
                        let hi_va = (es.eff_addr & !63u64).wrapping_add(64);
                        let sz1 = eff_sz.wrapping_sub(sz0);
                        let tag1 = pure::encode_tag(true, true, es.sq_idx, self.tag_n);
                        self.translate_req.call(pure::build_translate_req(
                            tag1,
                            hi_va,
                            e.tid,
                            cmd,
                            self.state_epoch[e.tid],
                            e.force_virt,
                            sz1,
                            vctx,
                        ));
                        if delta.st_xlate_sent_cnt < 32 {
                            delta.st_xlate_sent[delta.st_xlate_sent_cnt] = es.sq_idx + 128;
                            delta.st_xlate_sent_cnt += 1;
                        }
                    }
                }
            }
        }

        // 4. Mirror squash to LsqV2ParentCL only when live v2_routed entries are squashed,
        //    computing exact (boundary_rob_idx, lq_snap_pos, vsq_snap_pos) from LQ/SQ.
        if self.pending_squash.valid() {
            let sq = self.pending_squash.peek();
            let tid = sq.tid;
            if tid < NT {
                let mut any_v2_sq = false;
                let mut oldest_alloc = i64::MAX;
                let mut boundary_rob = 0u32;
                let mut lq_snap = self.v2_lq_enq_shadow[tid];
                let mut vsq_snap = self.v2_sq_enq_shadow[tid];

                let lbase = tid.wrapping_mul(self.lq_pt);
                let mut k = 0usize;
                while k < self.lq_pt {
                    let e = self.lq[lbase.wrapping_add(k)];
                    if e.valid
                        && (e.v2_routed || e.v2_scalar_routed)
                        && e.alloc_no > sq.boundary_alloc_no
                    {
                        any_v2_sq = true;
                        if e.v2_lq_pos < lq_snap {
                            lq_snap = e.v2_lq_pos;
                        }
                        if e.alloc_no < oldest_alloc {
                            oldest_alloc = e.alloc_no;
                            boundary_rob = (e.alloc_no as u32) & 0xFFFF;
                        }
                    }
                    k = k.wrapping_add(1);
                }

                let sbase = tid.wrapping_mul(self.sq_pt);
                let mut j = 0usize;
                while j < self.sq_pt {
                    let s = self.sq[sbase.wrapping_add(j)];
                    if s.valid && s.v2_routed && !s.can_wb && s.alloc_no > sq.boundary_alloc_no {
                        any_v2_sq = true;
                        if s.v2_vsq_pos < vsq_snap {
                            vsq_snap = s.v2_vsq_pos;
                        }
                        if s.alloc_no < oldest_alloc {
                            oldest_alloc = s.alloc_no;
                            boundary_rob = (s.alloc_no as u32) & 0xFFFF;
                        }
                    }
                    j = j.wrapping_add(1);
                }

                if any_v2_sq {
                    let _ = self.v2_squash.try_call(ParentSquashReq {
                        tid,
                        boundary_rob_idx: boundary_rob,
                        vsq_snap_pos: vsq_snap,
                        lq_snap_pos: lq_snap,
                        include_inst: true,
                    });
                    if tid < 4 {
                        delta.v2_squash_sent[tid] = true;
                    }
                }
            }
        }

        // 5. Issue ready loads (check store forwarding or D-Cache PA read) — up to 2/cycle.
        let mut ld_issued = 0usize;
        let mut i = 0;
        while i < LQ_SZ && ld_issued < 2 {
            let e = self.lq[i];
            let pa_ready = e.pa_lo_valid && (!e.is_split || e.pa_hi_valid);
            if e.valid && !e.is_vec && pa_ready && !e.issued && !e.completed && !e.fault_info.fault_valid
            {
                // Check AMO STD gate & AMO-DRAIN / acquire barrier / older store forwarding.
                let mut blocked = self.v2_st_pa_len > 0 || self.v2_st_inflight > 0;
                if e.is_atomic && e.has_amo_sq {
                    let sidx = e.amo_sq_idx;
                    if sidx < SQ_SZ && self.sq[sidx].valid && !self.sq[sidx].data_valid {
                        blocked = true;
                    }
                }
                let mut any_overlap = false;
                let mut fwd_val = 0u64;
                let mut fwd_cov = 0u8;

                let mut si = 0;
                while si < SQ_SZ && !blocked {
                    let s = self.sq[si];
                    if s.valid && s.tid == e.tid && s.sq_alloc < e.sq_snap {
                        let is_own_sq = e.has_amo_sq && e.amo_sq_idx == si;
                        if !is_own_sq {
                            if e.is_lr || e.is_atomic || s.is_vec || (s.is_fence_store && s.barrier) {
                                blocked = true;
                                break;
                            }
                            if s.eff_addr_valid
                                && !s.fault_info.fault_valid
                                && !s.is_fence_store
                                && !(s.is_sc && s.sc_resolved && !s.sc_succeeded)
                            {
                                let ov = if !e.is_split {
                                    pure::store_overlaps_load(&s, e.phys_addr, e.mem_size)
                                } else {
                                    pure::store_overlaps_load(&s, e.phys_addr, e.split_lo_bytes)
                                        || pure::store_overlaps_load(
                                            &s,
                                            e.phys_addr_hi,
                                            e.mem_size.wrapping_sub(e.split_lo_bytes),
                                        )
                                };
                                if ov {
                                    any_overlap = true;
                                    if e.is_split
                                        || !s.data_valid
                                        || (s.is_atomic && !s.amo_resolved)
                                        || (s.is_sc && !s.sc_resolved)
                                        || (s.cache_maintenance && s.cbo_type != CBO_ZERO)
                                    {
                                        blocked = true;
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    si += 1;
                }

                if !blocked && any_overlap && !e.is_split {
                    // Forward bytes in ascending sq_alloc order (youngest wins per byte).
                    let mut b = 0u8;
                    while b < e.mem_size && b < 8 {
                        let target_pa = e.phys_addr.wrapping_add(b as u64);
                        let mut found_b = false;
                        let mut best_alloc = 0u64;
                        let mut best_byte = 0u8;
                        let mut s2 = 0;
                        while s2 < SQ_SZ {
                            let s = self.sq[s2];
                            if s.valid
                                && s.tid == e.tid
                                && s.sq_alloc < e.sq_snap
                                && s.eff_addr_valid
                                && s.data_valid
                                && !s.fault_info.fault_valid
                                && !s.is_fence_store
                                && (!s.is_atomic || s.amo_resolved)
                                && !(s.is_sc && (!s.sc_resolved || !s.sc_succeeded))
                            {
                                let (hit, bv) = pure::store_byte_at(&s, target_pa);
                                if hit && (!found_b || s.sq_alloc > best_alloc) {
                                    found_b = true;
                                    best_alloc = s.sq_alloc;
                                    best_byte = bv;
                                }
                            }
                            s2 += 1;
                        }
                        if found_b {
                            fwd_val |= (best_byte as u64).wrapping_shl((b as u32).wrapping_mul(8));
                            fwd_cov |= 1u8.wrapping_shl(b as u32);
                        }
                        b += 1;
                    }
                    let full_mask = if e.mem_size >= 8 {
                        0xFFu8
                    } else {
                        1u8.wrapping_shl(e.mem_size as u32).wrapping_sub(1)
                    };
                    if fwd_cov == full_mask {
                        // Full store-to-load forward hit!
                        let res = pure::finalize_load_data(fwd_val, e.mem_size, e.is_signed, e.dest_phys_reg);
                        if self.lsq_execute_resp.rdy() {
                            self.lsq_execute_resp
                                .call(pure::build_load_resp(&e, res, FAULT_NONE));
                        }
                        if self.fu_real_complete.rdy() {
                            self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                            if delta.ld_rc_sent_cnt < 8 {
                                delta.ld_rc_sent[delta.ld_rc_sent_cnt] = i;
                                delta.ld_rc_sent_cnt += 1;
                            }
                        }
                        if e.dest_valid && self.sb_set_reg.rdy() {
                            self.sb_set_reg.call(e.dest_phys_reg);
                        }
                        if delta.ld_fwd_cnt < 4 {
                            delta.ld_fwd[delta.ld_fwd_cnt] = i;
                            delta.ld_fwd_cnt += 1;
                        }
                        ld_issued += 1;
                    }
                } else if !blocked && !any_overlap && self.dcache_load_req.rdy() {
                    let is_excl = e.is_lr && e.memory_type != MEM_TYPE_CACHEABLE;
                    if !e.is_split {
                        self.dcache_load_req.call(LoadToDCacheReq {
                            paddr: e.phys_addr,
                            size: e.mem_size,
                            idx: i,
                            is_frag1: false,
                            memory_type: e.memory_type,
                            cflow_hint: self.lq_gen[i] as usize,
                            bank_map: DCACHE_BANK_MAP_EMPTY,
                            use_bank_map: false,
                            excl: is_excl,
                        });
                    } else {
                        self.dcache_load_req.call(LoadToDCacheReq {
                            paddr: e.phys_addr,
                            size: e.split_lo_bytes,
                            idx: i,
                            is_frag1: false,
                            memory_type: e.memory_type,
                            cflow_hint: self.lq_gen[i] as usize,
                            bank_map: DCACHE_BANK_MAP_EMPTY,
                            use_bank_map: false,
                            excl: false,
                        });
                        if self.dcache_load_req.rdy() {
                            self.dcache_load_req.call(LoadToDCacheReq {
                                paddr: e.phys_addr_hi,
                                size: e.mem_size.wrapping_sub(e.split_lo_bytes),
                                idx: i,
                                is_frag1: true,
                                memory_type: e.memory_type,
                                cflow_hint: self.lq_gen[i] as usize,
                                bank_map: DCACHE_BANK_MAP_EMPTY,
                                use_bank_map: false,
                                excl: false,
                            });
                        }
                    }
                    if delta.ld_issued_cnt < 4 {
                        delta.ld_issued[delta.ld_issued_cnt] = i;
                        delta.ld_issued_cnt += 1;
                    }
                    ld_issued += 1;
                }
            }
            i += 1;
        }

        // 6. Drain committed SQ stores to D-Cache PA port (up to 2/cycle per thread).
        let cmt_st_valid = self.pending_cmt_stores.valid();
        let cmt_st_req = if cmt_st_valid {
            self.pending_cmt_stores.peek()
        } else {
            SQCommitStoresReq { tid: 0, up_to_alloc_no: -1 }
        };
        let mut t = 0;
        while t < NT {
            let base = t.wrapping_mul(self.sq_pt);
            let mut scanned = 0usize;
            let mut drained = 0usize;
            while scanned < self.sq_count[t] && drained < 2 && self.dcache_store_pa_req.rdy() {
                let hidx = base.wrapping_add(self.sq_head[t].wrapping_add(scanned) % self.sq_pt);
                let s = self.sq[hidx];
                scanned += 1;
                if !s.valid {
                    continue;
                }
                let eff_can_wb = s.can_wb
                    || (cmt_st_valid && cmt_st_req.tid == t && s.alloc_no <= cmt_st_req.up_to_alloc_no);
                if !eff_can_wb {
                    break;
                }
                if s.is_fence_store
                    || s.fault_info.fault_valid
                    || (s.is_sc && s.sc_resolved && !s.sc_succeeded)
                    || s.drain_completed
                {
                    continue;
                }
                let is_ordered = s.barrier || s.is_release || s.is_atomic || s.is_sc || s.is_vec || s.cache_maintenance;
                if s.drain_in_flight {
                    if is_ordered {
                        break;
                    }
                    continue;
                }
                if s.is_vec && s.v2_routed {
                    let ve = self.v2_vsq_entry_read.call(VsqEntryRef {
                        tid: t,
                        pos: s.v2_vsq_pos,
                    });
                    if !s.v2_cmt_sent
                        && s.v2_exec_sent
                        && ve.executed
                        && delta.v2_st_cmt_cnt < 4
                    {
                        let mut rh = [0u32; 8];
                        rh[0] = (s.alloc_no as u32) & 0xFFFF;
                        let _ = self.v2_commit_stores.try_call(ParentCommitStoresReq {
                            tid: t,
                            youngest_seqnum: s.seqnum,
                            retire_pos: s.v2_vsq_pos as i64,
                            rob_head_len: 1,
                            rob_heads: rh,
                        });
                        delta.v2_st_cmt[delta.v2_st_cmt_cnt] = hidx;
                        delta.v2_st_cmt_cnt = delta.v2_st_cmt_cnt.wrapping_add(1);
                    } else if s.v2_cmt_sent
                        && !s.drain_completed
                        && delta.v2_st_done_cnt < 4
                        && self.v2_st_pa_len == 0
                        && self.v2_st_inflight == 0
                        && ((ve.zero_participation && ve.retired)
                            || !ve.allocated
                            || self.v2_psq_drained.call((t, s.v2_vsq_pos)))
                    {
                        delta.v2_st_done[delta.v2_st_done_cnt] = hidx;
                        delta.v2_st_done_cnt = delta.v2_st_done_cnt.wrapping_add(1);
                    }
                    break;

                } else if s.eff_addr_valid
                    && (s.data_valid || s.cache_maintenance)
                    && (!s.is_atomic || s.amo_resolved)
                    && (!s.is_sc || s.sc_succeeded)
                {
                    let is_excl = s.is_sc && s.memory_type != MEM_TYPE_CACHEABLE;
                    if !s.is_split {
                        let sz = if s.cache_maintenance {
                            CACHE_BLK_SIZE as u8
                        } else {
                            s.mem_size
                        };
                        // RISC-V Zicbom §2.3 permits executing cbo.inval as a flush in all modes
                        // (and requires flush when xenvcfg.CBIE == 0b01). Promoting CBO_INVAL to
                        // CBO_FLUSH preserves dirty line data to backing RAM instead of discarding it.
                        let eff_cbo = if s.cbo_type == CBO_INVAL {
                            CBO_FLUSH
                        } else {
                            s.cbo_type
                        };
                        self.dcache_store_pa_req.call(StoreToDCacheReq {
                            phys_addr: s.phys_addr,
                            size: sz,
                            data: if s.cbo_type == CBO_ZERO { 0 } else { s.store_data },
                            cbo_type: eff_cbo,
                            idx: hidx,
                            is_frag1: false,
                            memory_type: s.memory_type,
                            barrier: s.barrier || s.is_release,
                            beat_data: DCACHE_BEAT_ZERO,
                            bank_map: DCACHE_BANK_MAP_EMPTY,
                            use_bank_map: false,
                            excl: is_excl,
                        });
                    } else {
                        let lo_sz = s.split_lo_bytes;
                        let hi_sz = s.mem_size.wrapping_sub(lo_sz);
                        let hi_data =
                            s.store_data.wrapping_shr((lo_sz as u32).wrapping_mul(8));
                        self.dcache_store_pa_req.call(StoreToDCacheReq {
                            phys_addr: s.phys_addr,
                            size: lo_sz,
                            data: s.store_data,
                            cbo_type: CBO_NONE,
                            idx: hidx,
                            is_frag1: false,
                            memory_type: s.memory_type,
                            barrier: s.barrier || s.is_release,
                            beat_data: DCACHE_BEAT_ZERO,
                            bank_map: DCACHE_BANK_MAP_EMPTY,
                            use_bank_map: false,
                            excl: false,
                        });
                        if self.dcache_store_pa_req.rdy() {
                            self.dcache_store_pa_req.call(StoreToDCacheReq {
                                phys_addr: s.phys_addr_hi,
                                size: hi_sz,
                                data: hi_data,
                                cbo_type: CBO_NONE,
                                idx: hidx,
                                is_frag1: true,
                                memory_type: s.memory_type,
                                barrier: false,
                                beat_data: DCACHE_BEAT_ZERO,
                                bank_map: DCACHE_BANK_MAP_EMPTY,
                                use_bank_map: false,
                                excl: false,
                            });
                        }
                    }
                    if delta.st_drain_cnt < 4 {
                        delta.st_drain[delta.st_drain_cnt] = hidx;
                        delta.st_drain_cnt += 1;
                    }
                    drained += 1;
                    if is_ordered {
                        break;
                    }
                } else {
                    break;
                }
            }
            t += 1;
        }

        // 7. Emit store execute responses & SC resolutions & load D-Cache completions.
        let mut s7_lo_done = [false; LQ_SZ];
        let mut s7_hi_done = [false; LQ_SZ];
        let mut s7_lo_data = [0u64; LQ_SZ];
        let mut s7_hi_data = [0u64; LQ_SZ];
        for resp in self.pending_dc_load_resp.iter() {
            if (resp.idx & V2_DC_IDX_BIT) != 0 {
                let mut beat = CFLOW_BEAT_EMPTY;
                beat.data = resp.beat_data;
                let _ = self.v2_dc_load_resp.try_call(LoadPaResp {
                    valid: true,
                    idx: resp.idx & 0x7FFF,
                    is_frag1: resp.is_frag1,
                    beat,
                    fault: resp.fault,
                    cflow_hint: resp.cflow_hint,
                    exok: resp.exok,
                });
                continue;
            }
            if resp.idx < LQ_SZ
                && self.lq[resp.idx].valid
                && self.lq[resp.idx].issued
                && !self.lq[resp.idx].completed
                && resp.cflow_hint == (self.lq_gen[resp.idx] as usize)
            {
                let e = self.lq[resp.idx];
                if !e.is_vec {
                    if !resp.is_frag1 {
                        s7_lo_done[resp.idx] = true;
                        s7_lo_data[resp.idx] = resp.data;
                    } else {
                        s7_hi_done[resp.idx] = true;
                        s7_hi_data[resp.idx] = resp.data;
                    }
                    let lo_done = e.resp_lo_done || s7_lo_done[resp.idx];
                    let hi_done = e.resp_hi_done || s7_hi_done[resp.idx];
                    let lo_d = if s7_lo_done[resp.idx] {
                        s7_lo_data[resp.idx]
                    } else {
                        e.resp_lo_data
                    };
                    let hi_d = if s7_hi_done[resp.idx] {
                        s7_hi_data[resp.idx]
                    } else {
                        e.resp_hi_data
                    };
                    if lo_done && (!e.is_split || hi_done) {
                        let raw_val = if !e.is_split {
                            lo_d
                        } else {
                            let lo_bits = (e.split_lo_bytes as u32).wrapping_mul(8);
                            let lo_mask = 1u64.wrapping_shl(lo_bits).wrapping_sub(1);
                            (lo_d & lo_mask) | hi_d.wrapping_shl(lo_bits)
                        };
                        let val = pure::finalize_load_data(raw_val, e.mem_size, e.is_signed, e.dest_phys_reg);
                        if self.lsq_execute_resp.rdy() {
                            self.lsq_execute_resp
                                .call(pure::build_load_resp(&e, val, FAULT_NONE));
                        }
                        if self.fu_real_complete.rdy() {
                            self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                            if delta.ld_rc_sent_cnt < 8 {
                                delta.ld_rc_sent[delta.ld_rc_sent_cnt] = resp.idx;
                                delta.ld_rc_sent_cnt += 1;
                            }
                        }
                        if e.dest_valid && self.sb_set_reg.rdy() {
                            self.sb_set_reg.call(e.dest_phys_reg);
                        }
                    }
                }
            }
        }

        // Emit load/store fault responses once per entry (deduplicating split-access dual-fragment faults).
        let mut s7_ld_faulted = [false; LQ_SZ];
        let mut s7_st_faulted = [false; SQ_SZ];
        for sc in self.pending_dc_store_comp.iter() {
            if (sc.idx & V2_DC_IDX_BIT) != 0 {
                let _ = self.v2_dc_store_resp.try_call(PsqDcacheRespIn {
                    tag_idx: sc.idx & 0x7FFF,
                    fault: sc.fault,
                    exok: false,
                });
            }
        }
        for tr in self.pending_xlate_res.iter() {
            if (tr.tag & V2_TAG_BIT) != 0 {
                // Direct data TLB result: the MMU answer goes to
                // the parent unchanged, with its memory type and
                // answer-source bit. No join stands in between.
                let raw_tag = tr.tag & 0x7FFF;
                let is_sq = (raw_tag.wrapping_shr(self.tag_n.wrapping_add(1)) & 1) != 0;
                let _ = self.v2_dtlb_resp.try_call(DtlbTranslateResult {
                    tag: raw_tag,
                    paddr: tr.paddr,
                    fault: tr.fault,
                    l1_hit: tr.l1_hit,
                    l1_data: tr.l1_data,
                    memory_type: tr.memory_type,
                    tlb_hint: tr.tlb_hint as u32,
                    is_sq,
                });
                continue;
            }
            let (is_sq, _is_frag1, idx) = pure::decode_tag(tr.tag, self.tag_n);
            if !is_sq && idx < LQ_SZ && self.lq[idx].valid {
                let e = self.lq[idx];
                if tr.epoch == e.xlate_epoch
                    && tr.fault.fault_valid
                    && !e.fault_info.fault_valid
                    && !e.completed
                    && !s7_ld_faulted[idx]
                {
                    s7_ld_faulted[idx] = true;
                    if self.lsq_execute_resp.rdy() {
                        self.lsq_execute_resp
                            .call(pure::build_load_resp(&e, 0, tr.fault));
                    }
                    if self.fu_real_complete.rdy() {
                        self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                        if delta.ld_rc_sent_cnt < 8 {
                            delta.ld_rc_sent[delta.ld_rc_sent_cnt] = idx;
                            delta.ld_rc_sent_cnt += 1;
                        }
                    }
                }
            } else if is_sq && idx < SQ_SZ && self.sq[idx].valid {
                let s = self.sq[idx];
                if tr.epoch == s.xlate_epoch
                    && tr.fault.fault_valid
                    && !s.fault_info.fault_valid
                    && !s.exec_resp_sent
                    && !s7_st_faulted[idx]
                {
                    s7_st_faulted[idx] = true;
                    if !s.is_fence_store && self.lsq_execute_resp.rdy() {
                        self.lsq_execute_resp
                            .call(pure::build_store_resp(&s, 0, tr.fault));
                    }
                    if s.is_sc && self.fu_real_complete.rdy() {
                        self.fu_real_complete.call((s.cluster_id, s.iq_local_id));
                        if delta.sc_rc_sent_cnt < 4 {
                            delta.sc_rc_sent[delta.sc_rc_sent_cnt] = idx;
                            delta.sc_rc_sent_cnt += 1;
                        }
                    }
                }
            }
        }

        // Emit normal store execute responses once both PA and data (or CBO) are committed in SQ.
        let mut sri = 0;
        while sri < SQ_SZ && delta.st_resp_cnt < 8 {
            let s = self.sq[sri];
            if s.valid
                && s.eff_addr_valid
                && (s.data_valid || s.cache_maintenance)
                && !s.fault_info.fault_valid
                && !s.is_sc
                && !s.is_atomic
                && !s.is_fence_store
                && !s.exec_resp_sent
                && !self.state_viol_hold[s.tid].valid
                && self.lsq_execute_resp.rdy()
            {
                self.lsq_execute_resp
                    .call(pure::build_store_resp(&s, 0, FAULT_NONE));
                delta.st_resp[delta.st_resp_cnt] = sri;
                delta.st_resp_cnt += 1;
            }
            sri += 1;
        }

        // Emit SC resolution once non_spec_released, eff_addr_valid, and data_valid are committed.
        let mut sci = 0;
        while sci < SQ_SZ && delta.sc_res_cnt < 4 {
            let s = self.sq[sci];
            if s.valid
                && s.is_sc
                && !s.sc_resolved
                && s.non_spec_released
                && s.eff_addr_valid
                && s.data_valid
                && !s.fault_info.fault_valid
                && !self.state_viol_hold[s.tid].valid
                && self.lsq_execute_resp.rdy()
            {
                let rsv = self.state_rsv[s.tid];
                let ok = rsv.valid
                    && store_unit::pure::same_rsv_set(
                        rsv.addr,
                        s.phys_addr,
                        LRSC_RSV_SET_EXP_DEFAULT,
                    )
                    && s.rob_idx != rsv.rob_idx;
                let rd_val = if ok { 0u64 } else { 1u64 };
                self.lsq_execute_resp
                    .call(pure::build_store_resp(&s, rd_val, FAULT_NONE));
                if self.fu_real_complete.rdy() {
                    self.fu_real_complete.call((s.cluster_id, s.iq_local_id));
                    if delta.sc_rc_sent_cnt < 4 {
                        delta.sc_rc_sent[delta.sc_rc_sent_cnt] = sci;
                        delta.sc_rc_sent_cnt += 1;
                    }
                }
                if s.dest_valid && self.sb_set_reg.rdy() {
                    self.sb_set_reg.call(s.dest_phys_reg);
                }
                delta.sc_res[delta.sc_res_cnt] = (sci, ok);
                delta.sc_res_cnt += 1;
                break;
            }
            sci += 1;
        }

        // Legacy vector store execute response.
        for vs in self.pending_exec_vec_store.iter() {
            if !vs.squashed && vs.sq_idx < SQ_SZ && self.sq[vs.sq_idx].valid {
                let s = self.sq[vs.sq_idx];
                if !s.exec_resp_sent && self.lsq_execute_resp.rdy() {
                    self.lsq_execute_resp
                        .call(pure::build_store_resp(&s, 0, FAULT_NONE));
                }
            }
        }

        // Drain queued killed-load fu_real_completes after live completions so live
        // completions always get first priority on fu_real_complete capacity.
        let mut kd = 0usize;
        while kd < self.state_kill_rc_len && kd < 4 && self.fu_real_complete.rdy() {
            self.fu_real_complete.call(self.state_kill_rc[kd]);
            kd += 1;
        }
        delta.kill_rc_drained = kd;
        delta.v2_mb_free = self.v2_mb_free_port.call(());
        delta.v2_psq_free = self.v2_psq_free_port.call(());
        self.next_issue.set(delta);
    }

    // ---- COMMIT: update all architectural LQ/SQ/reservation/violation state ----

    #[commit]
    pub fn commit_state(&mut self) {
        let pre_squash_epoch = self.state_epoch;
        let issue_delta = self.next_issue.try_consume();
        // Clear 1-cycle LSQv2 recovery gate before applying new squash delta.
        let mut rt = 0usize;
        while rt < NT {
            self.v2_recovering[rt] = false;
            rt = rt.wrapping_add(1);
        }

        // 0. Violation acks.
        for tid in self.pending_viol_ack.drain() {
            if tid < NT {
                self.state_viol_hold[tid] = IEW_CMT_LSQ_SQ_EMPTY;
            }
        }

        // 1. E1 snoop_inv: clear matching LL/SC reservations & mark RAR released.
        for ev in self.pending_snoop.drain() {
            let mut t = 0;
            while t < NT {
                if self.state_rsv[t].valid
                    && store_unit::pure::same_rsv_set(
                        self.state_rsv[t].addr,
                        ev.line_addr,
                        LRSC_RSV_SET_EXP_DEFAULT,
                    )
                {
                    self.state_rsv[t] = CORE_RSV_EMPTY;
                }
                t += 1;
            }
            let sline = ev.line_addr & !63u64;
            let mut li = 0;
            while li < LQ_SZ {
                if self.lq[li].valid
                    && self.lq[li].executed
                    && self.lq[li].memory_type == MEM_TYPE_CACHEABLE
                    && (self.lq[li].phys_addr & !63u64) == sline
                {
                    self.lq[li].released = true;
                }
                li += 1;
            }
        }

        // 2. Squash (rolls back LQ tail and non-can_wb SQ tail, increments epoch).
        if let Some(sq) = self.pending_squash.try_consume() {
            let tid = sq.tid;
            if tid < NT {
                self.state_epoch[tid] = self.state_epoch[tid].wrapping_add(1);
                if self.state_rsv[tid].valid && self.state_rsv[tid].alloc_no > sq.boundary_alloc_no
                {
                    self.state_rsv[tid] = CORE_RSV_EMPTY;
                }
                if self.state_viol_hold[tid].valid {
                    self.state_viol_hold[tid] = IEW_CMT_LSQ_SQ_EMPTY;
                }

                // Squash LQ entries with alloc_no > boundary_alloc_no.
                let lbase = tid.wrapping_mul(self.lq_pt);
                let mut lq_sq = 0usize;
                let mut k = 0;
                while k < self.lq_pt {
                    let idx = lbase.wrapping_add(k);
                    if self.lq[idx].valid && self.lq[idx].alloc_no > sq.boundary_alloc_no {
                        let mut already_rc = false;
                        if let Some(d) = issue_delta {
                            let mut ri = 0usize;
                            while ri < d.ld_rc_sent_cnt {
                                if d.ld_rc_sent[ri] == idx {
                                    already_rc = true;
                                    break;
                                }
                                ri += 1;
                            }
                        }
                        if self.lq[idx].exec_received
                            && !self.lq[idx].completed
                            && !already_rc
                            && self.state_kill_rc_len < 16
                        {
                            self.state_kill_rc[self.state_kill_rc_len] =
                                (self.lq[idx].cluster_id, self.lq[idx].iq_local_id);
                            self.state_kill_rc_len += 1;
                        }
                        self.lq[idx] = CORE_LQ_EMPTY;
                        lq_sq += 1;
                    }
                    k += 1;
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
                let mut j = 0;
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
                                ri += 1;
                            }
                        }
                        if self.sq[idx].is_sc
                            && self.sq[idx].exec_received
                            && !self.sq[idx].sc_resolved
                            && !self.sq[idx].fault_info.fault_valid
                            && !already_rc
                            && self.state_kill_rc_len < 16
                        {
                            self.state_kill_rc[self.state_kill_rc_len] =
                                (self.sq[idx].cluster_id, self.sq[idx].iq_local_id);
                            self.state_kill_rc_len += 1;
                        }
                        self.sq[idx] = CORE_SQ_EMPTY;
                        sq_sq += 1;
                    }
                    j += 1;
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

        // 3. Dispatch inserts (LQ and SQ).
        for (slot, sq_snap, req) in self.pending_ins_load.drain() {
            let tid = req.tid;
            self.lq_gen[slot] = self.lq_gen[slot].wrapping_add(1);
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
                amo_sq_idx: req.sq_idx.unwrap_or(0),
                has_amo_sq: req.sq_idx.is_some(),
                force_virt: req.force_virt,
                sq_snap,
                is_vec: req.vec_uop.isvec,
                v2_routed: req.vec_uop.isvec,
                vec_uop: req.vec_uop,
                sib_total: req.sib_total,
                ..CORE_LQ_EMPTY
            };
            self.lq_tail[tid] = self.lq_tail[tid].wrapping_add(1) % self.lq_pt;
            self.lq_count[tid] = self.lq_count[tid].wrapping_add(1);
        }

        for (slot, sq_alloc, req) in self.pending_ins_store.drain() {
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
                barrier: req.barrier,
                is_fence_store: req.is_fence_store,
                cache_maintenance: req.cache_maintenance,
                cbo_type: req.cbo_type,
                amo_op: req.amo_op,
                force_virt: req.force_virt,
                is_vec: req.vec_uop.isvec,
                v2_routed: req.vec_uop.isvec,
                vec_uop: req.vec_uop,
                ..CORE_SQ_EMPTY
            };
            self.sq_tail[tid] = self.sq_tail[tid].wrapping_add(1) % self.sq_pt;
            self.sq_count[tid] = self.sq_count[tid].wrapping_add(1);
            self.sq_alloc_counter[tid] = self.sq_alloc_counter[tid].wrapping_add(1);
        }

        // 4. Execute load / store / vec / store_data latches.
        for el in self.pending_exec_load.drain() {
            if !el.squashed && (el.lq_idx >= LQ_SZ || !self.lq[el.lq_idx].valid) {
                if self.state_kill_rc_len < 16 {
                    self.state_kill_rc[self.state_kill_rc_len] = (el.cluster_id, el.iq_local_id);
                    self.state_kill_rc_len += 1;
                }
            } else if !el.squashed && el.lq_idx < LQ_SZ && self.lq[el.lq_idx].valid {
                let idx = el.lq_idx;
                let e = self.lq[idx];
                self.lq[idx].exec_received = true;
                self.lq[idx].xlate_lo_sent = false;
                self.lq[idx].xlate_hi_sent = false;
                self.lq[idx].xlate_epoch = pre_squash_epoch[e.tid];
                self.lq[idx].vaddr = el.eff_addr;
                self.lq[idx].cluster_id = el.cluster_id;
                self.lq[idx].iq_local_id = el.iq_local_id;
                let mis = (e.is_lr || e.is_atomic)
                    && e.mem_size > 0
                    && (el.eff_addr % (e.mem_size as u64)) != 0;
                if mis {
                    self.lq[idx].fault_info = FaultInfo {
                        fault_valid: true,
                        fault_code: 4,
                        fault_addr: el.eff_addr,
                        fault_addr2: 0,
                        fault_inst: 0,
                    };
                    self.lq[idx].executed = true;
                    self.lq[idx].completed = true;
                } else {
                    let crosses = ((el.eff_addr & 0x3F) + (e.mem_size as u64)) > 64;
                    self.lq[idx].is_split = crosses;
                    if crosses {
                        self.lq[idx].split_lo_bytes = (64 - (el.eff_addr & 0x3F)) as u8;
                        self.lq[idx].split_hi_vaddr = (el.eff_addr & !63u64).wrapping_add(64);
                    }
                }
            }
        }

        for es in self.pending_exec_store.drain() {
            if !es.squashed && es.sq_idx < SQ_SZ && self.sq[es.sq_idx].valid {
                let idx = es.sq_idx;
                let s = self.sq[idx];
                self.sq[idx].exec_received = true;
                self.sq[idx].xlate_lo_sent = false;
                self.sq[idx].xlate_hi_sent = false;
                self.sq[idx].xlate_epoch = pre_squash_epoch[s.tid];
                self.sq[idx].vaddr = es.eff_addr;
                self.sq[idx].cluster_id = es.cluster_id;
                self.sq[idx].iq_local_id = es.iq_local_id;
                let mis = (s.is_sc || s.is_atomic)
                    && s.mem_size > 0
                    && (es.eff_addr % (s.mem_size as u64)) != 0;
                if mis {
                    self.sq[idx].fault_info = FaultInfo {
                        fault_valid: true,
                        fault_code: 6,
                        fault_addr: es.eff_addr,
                        fault_addr2: 0,
                        fault_inst: 0,
                    };
                    self.sq[idx].eff_addr_valid = true;
                    self.sq[idx].exec_resp_sent = true;
                } else if !s.is_fence_store {
                    let eff_sz = if s.cache_maintenance {
                        CACHE_BLK_SIZE as u8
                    } else {
                        s.mem_size
                    };
                    let crosses =
                        !s.cache_maintenance && ((es.eff_addr & 0x3F) + (eff_sz as u64)) > 64;
                    self.sq[idx].is_split = crosses;
                    if crosses {
                        self.sq[idx].split_lo_bytes = (64 - (es.eff_addr & 0x3F)) as u8;
                        self.sq[idx].split_hi_vaddr = (es.eff_addr & !63u64).wrapping_add(64);
                    }
                }
            }
        }

        // Scalar translation issue marks (fast path and retry).
        // Applied after the execute latches reset the marks, so a
        // same-cycle fast-path issue is not lost.
        if let Some(d) = &issue_delta {
            let mut k = 0;
            while k < d.ld_xlate_sent_cnt {
                let code = d.ld_xlate_sent[k];
                let idx = code % 128;
                if idx < LQ_SZ && self.lq[idx].valid {
                    if code >= 128 {
                        self.lq[idx].xlate_hi_sent = true;
                    } else {
                        self.lq[idx].xlate_lo_sent = true;
                    }
                }
                k += 1;
            }
            let mut k = 0;
            while k < d.st_xlate_sent_cnt {
                let code = d.st_xlate_sent[k];
                let idx = code % 128;
                if idx < SQ_SZ && self.sq[idx].valid {
                    if code >= 128 {
                        self.sq[idx].xlate_hi_sent = true;
                    } else {
                        self.sq[idx].xlate_lo_sent = true;
                    }
                }
                k += 1;
            }
        }

        for vl in self.pending_exec_vec_load.drain() {
            if !vl.squashed && vl.lq_idx < LQ_SZ && self.lq[vl.lq_idx].valid {
                let idx = vl.lq_idx;
                self.lq[idx].is_vec = true;
                self.lq[idx].exec_received = true;
                self.lq[idx].cluster_id = vl.cluster_id;
                self.lq[idx].iq_local_id = vl.iq_local_id;
                if self.lq[idx].v2_routed {
                    let e = self.lq[idx];
                    let mut req = VEC_EXEC_LOAD_EMPTY;
                    req.valid = true;
                    req.tid = e.tid;
                    req.rob_idx = (e.alloc_no as u32) & 0xFFFF;
                    req.uop_idx = e.vec_uop.uop_idx;
                    req.lq_idx = e.v2_lq_idx;
                    req.lq_pos = e.v2_lq_pos;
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
        }

        for vs in self.pending_exec_vec_store.drain() {
            if !vs.squashed && vs.sq_idx < SQ_SZ && self.sq[vs.sq_idx].valid {
                let idx = vs.sq_idx;
                self.sq[idx].is_vec = true;
                self.sq[idx].exec_received = true;
                self.sq[idx].eff_addr_valid = true;
                self.sq[idx].data_valid = true;
                self.sq[idx].exec_resp_sent = true;
                if self.sq[idx].v2_routed {
                    let s = self.sq[idx];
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
                    st.rob_idx = (s.alloc_no as u32) & 0xFFFF;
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
        }

        for sd in self.pending_store_data.drain() {
            if sd.idx < SQ_SZ && self.sq[sd.idx].valid {
                let idx = sd.idx;
                self.sq[idx].store_data = sd.data;
                self.sq[idx].data_valid = true;

            }
        }

        // 6. Apply exact issue/forward/drain/resp delta recorded by up_process.
        if let Some(d) = issue_delta {
            if d.kill_rc_drained > 0 {
                let rem = self.state_kill_rc_len.saturating_sub(d.kill_rc_drained);
                let mut r = 0usize;
                while r < rem {
                    self.state_kill_rc[r] = self.state_kill_rc[r.wrapping_add(d.kill_rc_drained)];
                    r += 1;
                }
                let mut z = rem;
                while z < 16 {
                    self.state_kill_rc[z] = (0, 0);
                    z += 1;
                }
                self.state_kill_rc_len = rem;
            }
            let mut k = 0;
            while k < d.ld_fwd_cnt {
                let li = d.ld_fwd[k];
                if li < LQ_SZ && self.lq[li].valid {
                    self.lq[li].executed = true;
                    self.lq[li].completed = true;
                }
                k += 1;
            }
            let mut k = 0;
            while k < d.ld_issued_cnt {
                let li = d.ld_issued[k];
                if li < LQ_SZ && self.lq[li].valid {
                    self.lq[li].issued = true;
                }
                k += 1;
            }
            let mut k = 0;
            while k < d.vec_ld_done_cnt {
                let li = d.vec_ld_done[k];
                if li < LQ_SZ && self.lq[li].valid {
                    self.lq[li].executed = true;
                    self.lq[li].completed = true;
                }
                k += 1;
            }
            let mut k = 0;
            while k < d.st_drain_cnt {
                let si = d.st_drain[k];
                if si < SQ_SZ && self.sq[si].valid {
                    self.sq[si].drain_in_flight = true;
                }
                k += 1;
            }
            let mut k = 0;
            while k < d.st_resp_cnt {
                let si = d.st_resp[k];
                if si < SQ_SZ && self.sq[si].valid {
                    self.sq[si].exec_resp_sent = true;
                }
                k += 1;
            }
            let mut k = 0;
            while k < d.sc_res_cnt {
                let (si, ok) = d.sc_res[k];
                if si < SQ_SZ && self.sq[si].valid {
                    let tid = self.sq[si].tid;
                    if tid < NT {
                        self.state_rsv[tid] = CORE_RSV_EMPTY;
                    }
                    self.sq[si].sc_resolved = true;
                    self.sq[si].sc_succeeded = ok;
                    self.sq[si].can_wb = true;
                    self.sq[si].exec_resp_sent = true;
                }
                k += 1;
            }
            let mut any_sq = false;
            let mut t_sq = 0usize;
            while t_sq < NT && t_sq < 4 {
                if d.v2_squash_sent[t_sq] {
                    self.v2_recovering[t_sq] = true;
                    any_sq = true;
                }
                t_sq = t_sq.wrapping_add(1);
            }
            if d.v2_ld_ins_cnt > 0 {
                self.v2_mb_free = self.v2_mb_free.saturating_sub(d.v2_ld_ins_cnt);
                self.v2_mb_resync_cd = 2;
            } else if any_sq {
                self.v2_mb_resync_cd = 2;
            } else if self.v2_mb_resync_cd > 0 {
                self.v2_mb_resync_cd = self.v2_mb_resync_cd.wrapping_sub(1);
            } else {
                self.v2_mb_free = d.v2_mb_free;
            }
            if d.v2_st_ins_credits > 0 {
                self.v2_psq_free = self.v2_psq_free.saturating_sub(d.v2_st_ins_credits);
                self.v2_psq_resync_cd = 2;
            } else if any_sq {
                self.v2_psq_resync_cd = 2;
            } else if self.v2_psq_resync_cd > 0 {
                self.v2_psq_resync_cd = self.v2_psq_resync_cd.wrapping_sub(1);
            } else {
                self.v2_psq_free = d.v2_psq_free;
            }
            let mut k = 0;
            while k < d.v2_ld_ins_cnt {
                let (slot, lq_idx, lq_pos) = d.v2_ld_ins[k];
                if slot < LQ_SZ && self.lq[slot].valid {
                    self.lq[slot].v2_lq_idx = lq_idx;
                    self.lq[slot].v2_lq_pos = lq_pos;
                    let tid = self.lq[slot].tid;
                    if tid < NT && lq_pos.wrapping_add(1) > self.v2_lq_enq_shadow[tid] {
                        self.v2_lq_enq_shadow[tid] = lq_pos.wrapping_add(1);
                    }
                }
                k = k.wrapping_add(1);
            }
            let mut k = 0;
            while k < d.v2_sc_ins_cnt {
                let (slot, lq_idx, lq_pos) = d.v2_sc_ins[k];
                if slot < LQ_SZ && self.lq[slot].valid {
                    self.lq[slot].v2_scalar_routed = true;
                    self.lq[slot].v2_lq_idx = lq_idx;
                    self.lq[slot].v2_lq_pos = lq_pos;
                    self.lq[slot].issued = true;
                    let tid = self.lq[slot].tid;
                    if tid < NT && lq_pos.wrapping_add(1) > self.v2_lq_enq_shadow[tid] {
                        self.v2_lq_enq_shadow[tid] = lq_pos.wrapping_add(1);
                    }
                }
                k = k.wrapping_add(1);
            }
            let mut k = 0;
            while k < d.v2_st_ins_cnt {
                let (slot, vsq_id, vsq_pos) = d.v2_st_ins[k];
                if slot < SQ_SZ && self.sq[slot].valid {
                    self.sq[slot].v2_vsq_id = vsq_id;
                    self.sq[slot].v2_vsq_pos = vsq_pos;
                    let tid = self.sq[slot].tid;
                    if tid < NT && vsq_pos.wrapping_add(1) > self.v2_sq_enq_shadow[tid] {
                        self.v2_sq_enq_shadow[tid] = vsq_pos.wrapping_add(1);
                    }
                }
                k = k.wrapping_add(1);
            }
            let mut k = 0;
            while k < d.v2_st_cmt_cnt {
                let si = d.v2_st_cmt[k];
                if si < SQ_SZ && self.sq[si].valid {
                    self.sq[si].v2_cmt_sent = true;
                }
                k = k.wrapping_add(1);
            }
            let mut k = 0;
            while k < d.v2_st_done_cnt {
                let si = d.v2_st_done[k];
                if si < SQ_SZ && self.sq[si].valid {
                    self.sq[si].drain_completed = true;
                }
                k = k.wrapping_add(1);
            }
            self.v2_vec_ld_cooldown = self.v2_vec_ld_cooldown.saturating_sub(1);
            self.v2_vec_st_cooldown = self.v2_vec_st_cooldown.saturating_sub(1);
            if d.v2_vec_ld_exec_valid && d.v2_vec_ld_exec_slot < LQ_SZ && self.lq[d.v2_vec_ld_exec_slot].valid {
                self.lq[d.v2_vec_ld_exec_slot].v2_exec_sent = true;
                self.v2_vec_ld_cooldown = 2;
            }
            if d.v2_vec_st_exec_valid && d.v2_vec_st_exec_slot < SQ_SZ && self.sq[d.v2_vec_st_exec_slot].valid {
                self.sq[d.v2_vec_st_exec_slot].v2_exec_sent = true;
                self.v2_vec_st_cooldown = 2;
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
            if d.v2_vec_resp_sent > 0 {
                let rem = self.v2_vec_resp_len.saturating_sub(d.v2_vec_resp_sent);
                let mut r = 0usize;
                while r < rem {
                    self.v2_vec_resp_q[r] = self.v2_vec_resp_q[r.wrapping_add(d.v2_vec_resp_sent)];
                    r = r.wrapping_add(1);
                }
                self.v2_vec_resp_len = rem;
            }
            if d.v2_scalar_resp_sent > 0 {
                let rem = self.v2_scalar_resp_len.saturating_sub(d.v2_scalar_resp_sent);
                let mut r = 0usize;
                while r < rem {
                    self.v2_scalar_resp_q[r] =
                        self.v2_scalar_resp_q[r.wrapping_add(d.v2_scalar_resp_sent)];
                    r = r.wrapping_add(1);
                }
                self.v2_scalar_resp_len = rem;
            }
            if d.v2_wakeup_sent > 0 {
                let rem = self.v2_wakeup_len.saturating_sub(d.v2_wakeup_sent);
                let mut r = 0usize;
                while r < rem {
                    self.v2_wakeup_q[r] = self.v2_wakeup_q[r.wrapping_add(d.v2_wakeup_sent)];
                    r = r.wrapping_add(1);
                }
                self.v2_wakeup_len = rem;
            }
        }

        // Drain incoming LsqV2Subsystem callbacks into staged queues & VRF accumulator.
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
        for vb in self.pending_v2_vrf.drain() {
            let mut w = 0usize;
            while w < vb.len {
                let wr = vb.writes[w];
                if wr.valid {
                    let mut li = 0usize;
                    while li < LQ_SZ {
                        if self.lq[li].valid
                            && self.lq[li].v2_routed
                            && !self.lq[li].completed
                            && self.lq[li].dest_phys_reg == (wr.dest_vec_reg as usize)
                        {
                            self.lq[li].vec_accum =
                                pure::merge_vrf_bytes(self.lq[li].vec_accum, wr.byte_enable, &wr.data);
                            break;
                        }
                        li = li.wrapping_add(1);
                    }
                }
                w = w.wrapping_add(1);
            }
        }
        for af in self.pending_v2_afault.drain() {
            if af.valid && self.v2_afault_len < 8 {
                self.v2_afault_q[self.v2_afault_len] = af;
                self.v2_afault_len = self.v2_afault_len.wrapping_add(1);
            }
        }
        for vr in self.pending_v2_vec_resp.drain() {
            if vr.valid && self.v2_vec_resp_len < 4 {
                self.v2_vec_resp_q[self.v2_vec_resp_len] = vr;
                self.v2_vec_resp_len = self.v2_vec_resp_len.wrapping_add(1);
            }
        }
        for sr in self.pending_v2_scalar_resp.drain() {
            if sr.valid && self.v2_scalar_resp_len < 4 {
                self.v2_scalar_resp_q[self.v2_scalar_resp_len] = sr;
                self.v2_scalar_resp_len = self.v2_scalar_resp_len.wrapping_add(1);
            }
        }
        for wk in self.pending_v2_wakeup.drain() {
            if wk.valid && self.v2_wakeup_len < 8 {
                self.v2_wakeup_q[self.v2_wakeup_len] = wk;
                self.v2_wakeup_len = self.v2_wakeup_len.wrapping_add(1);
            }
        }

        // 5. Commit translate results + RAW violation detection.
        for tr in self.pending_xlate_res.drain() {
            if (tr.tag & V2_TAG_BIT) != 0 {
                continue;
            }
            let (is_sq, is_frag1, idx) = pure::decode_tag(tr.tag, self.tag_n);
            if !is_sq && idx < LQ_SZ && self.lq[idx].valid {
                if tr.epoch == self.lq[idx].xlate_epoch {
                    if tr.fault.fault_valid {
                        self.lq[idx].fault_info = tr.fault;
                        self.lq[idx].executed = true;
                        self.lq[idx].completed = true;
                    } else if !is_frag1 {
                        self.lq[idx].phys_addr = tr.paddr;
                        self.lq[idx].memory_type = tr.memory_type;
                        self.lq[idx].pa_lo_valid = true;
                    } else {
                        self.lq[idx].phys_addr_hi = tr.paddr;
                        self.lq[idx].pa_hi_valid = true;
                    }
                }
            } else if is_sq && idx < SQ_SZ && self.sq[idx].valid {
                let tid = self.sq[idx].tid;
                if tr.epoch == self.sq[idx].xlate_epoch {
                    if tr.fault.fault_valid {
                        self.sq[idx].fault_info = tr.fault;
                        self.sq[idx].eff_addr_valid = true;
                        self.sq[idx].exec_resp_sent = true;
                    } else {
                        if !is_frag1 {
                            self.sq[idx].phys_addr = tr.paddr;
                            self.sq[idx].memory_type = tr.memory_type;
                            self.sq[idx].pa_lo_valid = true;
                        } else {
                            self.sq[idx].phys_addr_hi = tr.paddr;
                            self.sq[idx].pa_hi_valid = true;
                        }
                        if self.sq[idx].pa_lo_valid
                            && (!self.sq[idx].is_split || self.sq[idx].pa_hi_valid)
                        {
                            self.sq[idx].eff_addr_valid = true;

                            // RAW violation check against younger executed loads!
                            let s = self.sq[idx];
                            let mut li = 0;
                            while li < LQ_SZ {
                                let l = self.lq[li];
                                if l.valid
                                    && l.tid == tid
                                    && (l.issued || l.executed)
                                    && !l.fault_info.fault_valid
                                    && l.sq_snap > s.sq_alloc
                                    && !(l.is_atomic && l.has_amo_sq && l.amo_sq_idx == idx)
                                {
                                    let ov = if !l.is_split {
                                        pure::store_overlaps_load(&s, l.phys_addr, l.mem_size)
                                    } else {
                                        pure::store_overlaps_load(&s, l.phys_addr, l.split_lo_bytes)
                                            || pure::store_overlaps_load(
                                                &s,
                                                l.phys_addr_hi,
                                                l.mem_size.wrapping_sub(l.split_lo_bytes),
                                            )
                                    };
                                    if ov {
                                        let cur = self.state_viol_hold[tid];
                                        if !cur.valid
                                            || crate::cl::types::pure::rob_tag_older(
                                                l.rob_gen,
                                                l.rob_idx,
                                                cur.rob_gen,
                                                cur.rob_idx,
                                                crate::cl::params::ROB_PARTITION_SIZE,
                                            )
                                        {
                                            self.state_viol_hold[tid] = IEWCommitLsqSquash {
                                                valid: true,
                                                seqnum: l.seqnum,
                                                tid,
                                                next_pc: l.pc,
                                                rob_idx: l.rob_idx,
                                                rob_gen: l.rob_gen,
                                                sre_id: l.sre_id,
                                                include_anchor: true,
                                            };
                                        }
                                    }
                                }
                                li += 1;
                            }
                        }
                    }
                }
            }
        }

        // 7. Commit D-Cache load responses (LR reservation, AMO RMW compute, RAR check).
        for resp in self.pending_dc_load_resp.drain() {
            if resp.idx < LQ_SZ
                && self.lq[resp.idx].valid
                && self.lq[resp.idx].issued
                && !self.lq[resp.idx].completed
                && resp.cflow_hint == (self.lq_gen[resp.idx] as usize)
            {
                let idx = resp.idx;
                let e = self.lq[idx];
                if !e.is_vec {
                    if !resp.is_frag1 {
                        self.lq[idx].resp_lo_done = true;
                        self.lq[idx].resp_lo_data = resp.data;
                    } else {
                        self.lq[idx].resp_hi_done = true;
                        self.lq[idx].resp_hi_data = resp.data;
                    }
                    if self.lq[idx].resp_lo_done && (!e.is_split || self.lq[idx].resp_hi_done) {
                        self.lq[idx].executed = true;
                        self.lq[idx].completed = true;
                        let raw_val = if !e.is_split {
                            self.lq[idx].resp_lo_data
                        } else {
                            let lo_bits = (e.split_lo_bytes as u32).wrapping_mul(8);
                            let lo_mask = 1u64.wrapping_shl(lo_bits).wrapping_sub(1);
                            (self.lq[idx].resp_lo_data & lo_mask)
                                | self.lq[idx].resp_hi_data.wrapping_shl(lo_bits)
                        };
                        let old_val = pure::sign_extend(raw_val, e.mem_size, e.is_signed);

                        // LR reservation: younger LR in program order overwrites older LR.
                        if e.is_lr && e.memory_type == MEM_TYPE_CACHEABLE {
                            let cur = self.state_rsv[e.tid];
                            if !cur.valid || e.alloc_no >= cur.alloc_no {
                                self.state_rsv[e.tid] = CoreRsv {
                                    valid: true,
                                    addr: e.phys_addr,
                                    alloc_no: e.alloc_no,
                                    rob_idx: e.rob_idx,
                                };
                            }
                        }

                        // AMO RMW resolution (StoreUnit §3.3 #3).
                        if e.is_atomic && e.has_amo_sq {
                            let sidx = e.amo_sq_idx;
                            if sidx < SQ_SZ && self.sq[sidx].valid {
                                let new_val = pure::compute_legacy_amo(
                                    self.sq[sidx].amo_op,
                                    old_val,
                                    self.sq[sidx].store_data,
                                    e.mem_size,
                                );
                                self.sq[sidx].store_data = new_val;
                                self.sq[sidx].amo_resolved = true;
                            }
                        }

                        // RAR violation check against younger released loads on same line!
                        if e.memory_type == MEM_TYPE_CACHEABLE {
                            let my_line = e.phys_addr & !63u64;
                            let mut j = 0;
                            while j < LQ_SZ {
                                let y = self.lq[j];
                                if y.valid
                                    && y.tid == e.tid
                                    && y.released
                                    && crate::cl::types::pure::rob_tag_older(
                                        e.rob_gen,
                                        e.rob_idx,
                                        y.rob_gen,
                                        y.rob_idx,
                                        crate::cl::params::ROB_PARTITION_SIZE,
                                    )
                                    && (y.phys_addr & !63u64) == my_line
                                {
                                    let cur = self.state_viol_hold[e.tid];
                                    if !cur.valid {
                                        self.state_viol_hold[e.tid] = IEWCommitLsqSquash {
                                            valid: true,
                                            seqnum: e.seqnum,
                                            tid: e.tid,
                                            next_pc: e.pc.wrapping_add(4),
                                            rob_idx: e.rob_idx,
                                            rob_gen: e.rob_gen,
                                            sre_id: e.sre_id,
                                            include_anchor: false, // RAR flushAfter preserves anchor!
                                        };
                                    }
                                    break;
                                }
                                j += 1;
                            }
                        }
                    }
                }
            }
        }

        // 8. Commit non_spec_release (FENCE/aq-load placeholders + latch SC release).
        if let Some(ridx) = self.pending_non_spec.try_consume() {
            let mut si = 0;
            while si < SQ_SZ {
                let s = self.sq[si];
                if s.valid && s.rob_idx == ridx {
                    self.sq[si].barrier = false;
                    self.sq[si].non_spec_released = true;
                    break;
                }
                si += 1;
            }
        }

        for tid in self.pending_tlbi_inv.drain() {
            if tid < NT {
                self.tlbi_pending[tid] = true;
                self.tlbi_epoch_at_inv[tid] = self.state_epoch[tid];
            }
        }
        for tid in self.pending_tlbi_sync_sent.drain() {
            if tid < NT {
                self.tlbi_pending[tid] = false;
            }
        }

        // 9. Commit loads (pop LQ head entries with alloc_no <= up_to_alloc_no).
        if let Some(cl) = self.pending_cmt_loads.try_consume() {
            if cl.tid < NT && cl.up_to_alloc_no > self.tlbi_cmt_alloc[cl.tid] {
                self.tlbi_cmt_alloc[cl.tid] = cl.up_to_alloc_no;
            }
            let tid = cl.tid;
            if tid < NT {
                let base = tid.wrapping_mul(self.lq_pt);
                while self.lq_count[tid] > 0 {
                    let hidx = base.wrapping_add(self.lq_head[tid]);
                    if self.lq[hidx].valid && self.lq[hidx].alloc_no <= cl.up_to_alloc_no {
                        self.lq[hidx] = CORE_LQ_EMPTY;
                        self.lq_head[tid] = self.lq_head[tid].wrapping_add(1) % self.lq_pt;
                        self.lq_count[tid] = self.lq_count[tid].wrapping_sub(1);
                    } else {
                        break;
                    }
                }
            }
        }

        // 10. Commit stores (mark can_wb for entries with alloc_no <= up_to_alloc_no).
        if let Some(cs) = self.pending_cmt_stores.try_consume() {
            if cs.tid < NT && cs.up_to_alloc_no > self.tlbi_cmt_alloc[cs.tid] {
                self.tlbi_cmt_alloc[cs.tid] = cs.up_to_alloc_no;
            }
            let tid = cs.tid;
            if tid < NT {
                let base = tid.wrapping_mul(self.sq_pt);
                let mut k = 0;
                while k < self.sq_pt {
                    let idx = base.wrapping_add(k);
                    if self.sq[idx].valid
                        && !self.sq[idx].can_wb
                        && self.sq[idx].alloc_no <= cs.up_to_alloc_no
                    {
                        self.sq[idx].can_wb = true;
                    }
                    k += 1;
                }
            }
        }

        // 11. Mark head store drain_in_flight & pop no-op head entries (placeholders, faults, failed SC).
        let mut t = 0;
        while t < NT {
            let base = t.wrapping_mul(self.sq_pt);
            while self.sq_count[t] > 0 {
                let hidx = base.wrapping_add(self.sq_head[t]);
                let s = self.sq[hidx];
                if !s.valid {
                    self.sq_head[t] = self.sq_head[t].wrapping_add(1) % self.sq_pt;
                    self.sq_count[t] = self.sq_count[t].wrapping_sub(1);
                    continue;
                }
                if s.can_wb
                    && (s.is_fence_store
                        || s.fault_info.fault_valid
                        || (s.is_sc && s.sc_resolved && !s.sc_succeeded))
                {
                    self.sq[hidx] = CORE_SQ_EMPTY;
                    self.sq_head[t] = self.sq_head[t].wrapping_add(1) % self.sq_pt;
                    self.sq_count[t] = self.sq_count[t].wrapping_sub(1);
                } else if s.can_wb && s.is_vec && s.v2_routed {
                    if s.drain_completed {
                        self.sq[hidx] = CORE_SQ_EMPTY;
                        self.sq_head[t] = self.sq_head[t].wrapping_add(1) % self.sq_pt;
                        self.sq_count[t] = self.sq_count[t].wrapping_sub(1);
                        continue;
                    }
                    break;

                } else {
                    break;
                }
            }
            t += 1;
        }

        // 12. Commit D-Cache store completions (advance vec element or mark scalar completed) & FIFO pop.
        for sc in self.pending_dc_store_comp.drain() {
            if (sc.idx & V2_DC_IDX_BIT) != 0 {
                self.v2_st_inflight = self.v2_st_inflight.saturating_sub(1);
                continue;
            }
            if sc.idx < SQ_SZ && self.sq[sc.idx].valid {
                let idx = sc.idx;
                if !self.sq[idx].is_vec {
                    self.sq[idx].drain_in_flight = false;
                    self.sq[idx].drain_completed = true;
                }
            }
        }
        let mut pt = 0;
        while pt < NT {
            let base = pt.wrapping_mul(self.sq_pt);
            while self.sq_count[pt] > 0 {
                let hidx = base.wrapping_add(self.sq_head[pt]);
                if !self.sq[hidx].valid || self.sq[hidx].drain_completed {
                    self.sq[hidx] = CORE_SQ_EMPTY;
                    self.sq_head[pt] = self.sq_head[pt].wrapping_add(1) % self.sq_pt;
                    self.sq_count[pt] = self.sq_count[pt].wrapping_sub(1);
                } else {
                    break;
                }
            }
            pt += 1;
        }
    }
}

/// Internal boundary sink for `LsqV2Subsystem` external callers when composed inside `O3Core`.
#[cl_component]
pub struct LsqV2InternalSinkCL {}

impl LsqV2InternalSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl LsqV2InternalSinkCL {
    #[callee]
    pub fn recv_scalar(&mut self, _r: ParentScalarRespOut) {}
    #[callee]
    pub fn recv_vec(&mut self, _r: MbCreateVecLoadOut) {}
    #[callee]
    pub fn recv_vrf(&mut self, _r: MbVrfWriteBatch) {}
    #[callee]
    pub fn recv_viol(&mut self, _r: ParentViolationSignal) {}
    #[callee]
    pub fn recv_load_pa(&mut self, _r: LoadPaReq) {}
    #[callee]
    pub fn recv_store_pa(&mut self, _r: PsqDrainPaReq) {}
    #[callee]
    pub fn recv_afault(&mut self, _r: PsqAsyncFaultOut) {}
}

/// Composed LSQv2 core handle: `LsqV2Minimal` subsystem + `LsqV2CoreBridgeCL`.
pub struct LsqV2Core<const NT: usize = 1> {
    pub bridge: CompHandle<LsqV2CoreBridgeCL<CORE_LQ_SZ, CORE_SQ_SZ, NT>>,
    pub sink: CompHandle<LsqV2InternalSinkCL>,
    pub sub: LsqV2Subsystem<
        MINIMAL_VLQ_SIZE,
        MINIMAL_VSQ_SIZE,
        MINIMAL_PSQ_SIZE,
        MINIMAL_ORB_SIZE,
        MINIMAL_LRQ_SIZE,
        MINIMAL_RAR_SIZE,
        MINIMAL_RAW_SIZE,
        MINIMAL_MERGE_BUFFER_SIZE,
        CORE_TRACK_CAP,
        NT,
    >,
}

impl<const NT: usize> LsqV2Core<NT> {
    pub fn build(sim: &mut Sim, prefix: &str) -> Self {
        let sub = LsqV2Subsystem::<
            MINIMAL_VLQ_SIZE,
            MINIMAL_VSQ_SIZE,
            MINIMAL_PSQ_SIZE,
            MINIMAL_ORB_SIZE,
            MINIMAL_LRQ_SIZE,
            MINIMAL_RAR_SIZE,
            MINIMAL_RAW_SIZE,
            MINIMAL_MERGE_BUFFER_SIZE,
            CORE_TRACK_CAP,
            NT,
        >::build(sim, prefix, 16);
        let bridge = sim.add_named(
            &format!("{prefix}.core_bridge"),
            LsqV2CoreBridgeCL::<CORE_LQ_SZ, CORE_SQ_SZ, NT>::construct(),
        );
        let sink = sim.add_named(
            &format!("{prefix}.ext_sink"),
            LsqV2InternalSinkCL::construct(),
        );

        {
            type ParT<const N: usize> = LsqV2ParentCL<
                MINIMAL_VLQ_SIZE,
                MINIMAL_VSQ_SIZE,
                MINIMAL_PSQ_SIZE,
                MINIMAL_ORB_SIZE,
                N,
            >;
            let mut b = bridge.borrow_mut();
            bind(&mut b.v2_insert_load, &sub.parent, ParT::<NT>::insert_load_ref());
            bind(&mut b.v2_insert_store, &sub.parent, ParT::<NT>::insert_store_ref());
            bind(&mut b.v2_exec_vec_load, &sub.parent, ParT::<NT>::execute_vec_load_ref());
            bind(
                &mut b.v2_exec_scalar_load,
                &sub.parent,
                ParT::<NT>::execute_load_ref(),
            );
            bind(&mut b.v2_exec_vec_store, &sub.parent, ParT::<NT>::execute_vec_store_ref());
            bind(&mut b.v2_exec_store_data, &sub.parent, ParT::<NT>::execute_store_data_ref());
            bind(&mut b.v2_commit_loads, &sub.parent, ParT::<NT>::commit_loads_ref());
            bind(&mut b.v2_commit_stores, &sub.parent, ParT::<NT>::commit_stores_ref());
            bind(&mut b.v2_dc_load_resp, &sub.parent, ParT::<NT>::dcache_load_resp_ref());
            bind(&mut b.v2_dc_store_resp, &sub.parent, ParT::<NT>::dcache_store_resp_ref());
            bind(&mut b.v2_dtlb_resp, &sub.parent, ParT::<NT>::dtlb_result_ref());
            bind(&mut b.v2_squash, &sub.parent, ParT::<NT>::ic_squash_ref());
            bind(&mut b.v2_tlbi_inv, &sub.parent, ParT::<NT>::tlbi_inv_ref());
            bind(&mut b.v2_snoop, &sub.parent, ParT::<NT>::snoop_inv_ref());
            bind(&mut b.v2_mb_free_port, &sub.parent, ParT::<NT>::mb_free_read_ref());
            bind(&mut b.v2_psq_free_port, &sub.psq, PhysicalStoreQueueCL::<MINIMAL_PSQ_SIZE, MINIMAL_ORB_SIZE, MINIMAL_VSQ_SIZE, NT>::free_credits_read_ext_ref());
            bind(&mut b.v2_psq_drained, &sub.psq, PhysicalStoreQueueCL::<MINIMAL_PSQ_SIZE, MINIMAL_ORB_SIZE, MINIMAL_VSQ_SIZE, NT>::is_uop_globally_drained_ref());
            bind(&mut b.v2_lu_vec_busy, &sub.load_unit, LoadUnitCL::<NT>::vec_busy_ref());
            bind(&mut b.v2_su_vec_busy, &sub.store_unit, StoreUnitCL::<NT>::vec_busy_ref());
            bind(&mut b.v2_vsq_entry_read, &sub.vsq, VirtualStoreQueueCL::<MINIMAL_VSQ_SIZE, NT>::entry_read_ref());
        }
        {
            type BrT<const N: usize> = LsqV2CoreBridgeCL<CORE_LQ_SZ, CORE_SQ_SZ, N>;
            let mut p = sub.parent.borrow_mut();
            bind(
                &mut p.ext_scalar_resp,
                &bridge,
                BrT::<NT>::v2_recv_scalar_resp_ref(),
            );
            bind(&mut p.ext_wakeup, &bridge, BrT::<NT>::v2_recv_wakeup_ref());
            bind(&mut p.ext_vec_resp, &bridge, BrT::<NT>::v2_recv_vec_resp_ref());
            bind(&mut p.ext_vrf_write, &bridge, BrT::<NT>::v2_recv_vrf_write_ref());
            bind(&mut p.ext_violation, &sink, LsqV2InternalSinkCL::recv_viol_ref());
            bind(&mut p.ext_dcache_load_pa, &bridge, BrT::<NT>::v2_recv_load_pa_ref());
            bind(&mut p.ext_dcache_store_pa, &bridge, BrT::<NT>::v2_recv_store_pa_ref());
            bind(&mut p.ext_async_fault, &bridge, BrT::<NT>::v2_recv_async_fault_ref());
        }
        {
            type BrT<const N: usize> = LsqV2CoreBridgeCL<CORE_LQ_SZ, CORE_SQ_SZ, N>;
            let mut p = sub.parent.borrow_mut();
            bind(&mut p.ext_dtlb_req, &bridge, BrT::<NT>::v2_recv_mmu_req_ref());
        }

        Self { bridge, sink, sub }
    }
}
