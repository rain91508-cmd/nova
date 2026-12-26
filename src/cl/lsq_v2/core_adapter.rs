//! LSQv2 Core Integration Adapter (`LsqV2CoreBridgeCL` + `LsqV2Core`).
//!
//! Instantiates the 13-component `LsqV2Minimal` subsystem (`vlq`, `vsq`,
//! `store_set`, `rar`, `raw`, `lrq`, `psq`, `merge_buffer`, `vector_lsq`,
//! `dtlb_probe`, `load_unit`, `store_unit`, `parent`) alongside
//! `LsqV2CoreBridgeCL`, exposing the frozen `IEW` / `O3Core` / `O3Cpu` /
//! `O3CoreBareMetalTb` ports (`LSQInsertLoadReq`, `LSQInsertStoreReq`,
//! `LSQExecLoadReq`, `LSQExecStoreReq`, `SQSetStoreDataReq`, `TranslateReq` /
//! `TranslateResult`, E3 `LoadToDCacheReq` / `StoreToDCacheReq`,
//! `LSQExecuteRespBundle`, `IEWCommitLsqSquash`, and E1 `snoop_inv`).

use crate::cl::lsq_v2::config::{
    LRSC_RSV_SET_EXP_DEFAULT, MINIMAL_LRQ_SIZE, MINIMAL_MERGE_BUFFER_SIZE, MINIMAL_ORB_SIZE,
    MINIMAL_PSQ_SIZE, MINIMAL_RAR_SIZE, MINIMAL_RAW_SIZE, MINIMAL_VLQ_SIZE, MINIMAL_VSQ_SIZE,
};
use crate::cl::lsq_v2::dtlb_probe::{
    DtlbTranslateReq, DtlbVaProbePa, DtlbVaProbeReq,
};
use crate::cl::lsq_v2::load_unit::LoadPaReq;
use crate::cl::lsq_v2::merge_buffer::{MbCreateVecLoadOut, MbVrfWriteBatch};
use crate::cl::lsq_v2::parent::{
    LsqV2ParentCL, LsqV2Subsystem, ParentInsertLoadReq, ParentInsertStoreReq, ParentScalarRespOut,
    ParentSquashReq, ParentViolationSignal,
};
use crate::cl::lsq_v2::psq::{PsqAsyncFaultOut, PsqDrainPaReq};
use crate::cl::lsq_v2::store_unit;
use crate::cl::lsq_v2::types::{PmaTable, CMD_ATOM_W, CMD_LD, CMD_ST};
use crate::cl::params::{CACHE_BLK_SIZE, MAX_DEST_REGS, MAX_THREADS};
use crate::cl::types::{
    EvictNotify, FUEarlyCompleteMsg, FaultInfo, IEWCommitLsqSquash, LQCommitLoadsReq,
    LSQExecLoadReq, LSQExecStoreReq, LSQExecVecLoadReq, LSQExecVecStoreReq, LSQExecuteRespBundle,
    LSQInsertLoadReq, LSQInsertStoreReq, LSQSquashReq, LoadDCacheResp, LoadToDCacheReq,
    SQCommitStoresReq, SQSetStoreDataReq, SQStoreCompleteReq, StoreToDCacheReq,
    TranslateReq, TranslateResult, VMContext, VecLsuPayload, CBO_NONE, CBO_ZERO,
    DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, FAULT_NONE, IEW_CMT_LSQ_SQ_EMPTY,
    MEM_TYPE_CACHEABLE,
    VEC_LSU_PAYLOAD_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, ClTrace, CompHandle, Pending, PendingBatch, Sim};

pub const CORE_LQ_SZ: usize = MINIMAL_VLQ_SIZE; // 24
pub const CORE_SQ_SZ: usize = MINIMAL_VSQ_SIZE; // 32
pub const CORE_TRACK_CAP: usize = CORE_LQ_SZ + CORE_SQ_SZ; // 56

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct CoreLqEntry {
    valid: bool,
    tid: usize,
    seqnum: u64,
    alloc_no: i64,
    rob_idx: usize,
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
    is_vec: bool,
    cluster_id: usize,
    iq_local_id: usize,
    vaddr: u64,
    is_split: bool,
    split_lo_bytes: u8,
    split_hi_vaddr: u64,
    pa_lo_valid: bool,
    pa_hi_valid: bool,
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

    // Legacy vector payload support
    vec_payload: VecLsuPayload,
    vec_elem_idx: usize,
    vec_in_flight: bool,
    vec_accum: u128,
}

const CORE_LQ_EMPTY: CoreLqEntry = CoreLqEntry {
    valid: false,
    tid: 0,
    seqnum: 0,
    alloc_no: 0,
    rob_idx: 0,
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
    is_vec: false,
    cluster_id: 0,
    iq_local_id: 0,
    vaddr: 0,
    is_split: false,
    split_lo_bytes: 0,
    split_hi_vaddr: 0,
    pa_lo_valid: false,
    pa_hi_valid: false,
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
    vec_payload: VEC_LSU_PAYLOAD_EMPTY,
    vec_elem_idx: 0,
    vec_in_flight: false,
    vec_accum: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct CoreSqEntry {
    valid: bool,
    tid: usize,
    seqnum: u64,
    alloc_no: i64,
    sq_alloc: u64,
    rob_idx: usize,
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
    is_vec: bool,
    cluster_id: usize,
    iq_local_id: usize,
    vaddr: u64,
    is_split: bool,
    split_lo_bytes: u8,
    split_hi_vaddr: u64,
    pa_lo_valid: bool,
    pa_hi_valid: bool,
    phys_addr: u64,
    phys_addr_hi: u64,
    memory_type: u8,
    fault_info: FaultInfo,
    eff_addr_valid: bool,
    store_data: u64,
    data_valid: bool,
    amo_resolved: bool,
    sc_resolved: bool,
    sc_succeeded: bool,
    exec_resp_sent: bool,
    can_wb: bool,
    drain_in_flight: bool,

    // Legacy vector store payload support
    vec_payload: VecLsuPayload,
    vec_elem_idx: usize,
    vec_in_flight: bool,
}

const CORE_SQ_EMPTY: CoreSqEntry = CoreSqEntry {
    valid: false,
    tid: 0,
    seqnum: 0,
    alloc_no: 0,
    sq_alloc: 0,
    rob_idx: 0,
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
    is_vec: false,
    cluster_id: 0,
    iq_local_id: 0,
    vaddr: 0,
    is_split: false,
    split_lo_bytes: 0,
    split_hi_vaddr: 0,
    pa_lo_valid: false,
    pa_hi_valid: false,
    phys_addr: 0,
    phys_addr_hi: 0,
    memory_type: MEM_TYPE_CACHEABLE,
    fault_info: FAULT_NONE,
    eff_addr_valid: false,
    store_data: 0,
    data_valid: false,
    amo_resolved: false,
    sc_resolved: false,
    sc_succeeded: false,
    exec_resp_sent: false,
    can_wb: false,
    drain_in_flight: false,
    vec_payload: VEC_LSU_PAYLOAD_EMPTY,
    vec_elem_idx: 0,
    vec_in_flight: false,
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

#[ratchet::cl_pure]
pub mod pure {
    use super::{CoreLqEntry, CoreSqEntry};
    use crate::cl::params::MAX_DEST_REGS;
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

    pub fn insert_vec_elem(accum: u128, elem_idx: usize, elem_size: u8, data: u64) -> u128 {
        let bits = (elem_size as u32).wrapping_mul(8);
        let shift = (elem_idx as u32).wrapping_mul(bits);
        if shift >= 128 {
            return accum;
        }
        let mask = if bits >= 64 {
            u64::MAX as u128
        } else {
            1u128.wrapping_shl(bits).wrapping_sub(1)
        };
        (accum & !mask.wrapping_shl(shift)) | ((data as u128) & mask).wrapping_shl(shift)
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
    #[state(default = [0; NT])]
    state_epoch: [u64; NT],
    #[state(default = [CORE_RSV_EMPTY; NT])]
    state_rsv: [CoreRsv; NT],
    #[state(default = [IEW_CMT_LSQ_SQ_EMPTY; NT])]
    state_viol_hold: [IEWCommitLsqSquash; NT],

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

    // Outbound mirror callers into LsqV2ParentCL (keeps 13-component LSQv2 subsystem live).
    #[caller]
    pub v2_insert_load: Caller<ParentInsertLoadReq, crate::cl::lsq_v2::parent::ParentInsertLoadResp>,
    #[caller]
    pub v2_insert_store: Caller<ParentInsertStoreReq, crate::cl::lsq_v2::parent::ParentInsertStoreResp>,
    #[caller]
    pub v2_squash: Caller<ParentSquashReq, ()>,
    #[caller]
    pub v2_snoop: Caller<u64, bool>,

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

    #[callee(rdy = self.lq_count[0].wrapping_add(self.pending_ins_load.len()) < self.lq_pt, vis = bypass)]
    pub fn insert_load(&mut self, req: LSQInsertLoadReq) -> usize {
        let tid = req.tid;
        let base = tid.wrapping_mul(self.lq_pt);
        let pending_same = self.pending_ins_load.len();
        let slot = base.wrapping_add(self.lq_tail[tid].wrapping_add(pending_same) % self.lq_pt);
        let sq_snap = self.sq_alloc_counter[tid].wrapping_add(self.pending_ins_store.len() as u64);
        self.pending_ins_load.push((slot, sq_snap, req));
        slot
    }

    #[callee(rdy = self.sq_count[0].wrapping_add(self.pending_ins_store.len()) < self.sq_pt, vis = bypass)]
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

    #[callee(vis = bypass)]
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

    #[callee(vis = bypass)]
    pub fn snoop_inv(&mut self, ev: EvictNotify) {
        self.pending_snoop.push(ev);
    }

    // ---- ONCE: emit requests, completions, forwarding, and mirror events ----

    #[once]
    pub fn up_process(&mut self) {
        // 0. Emit sticky violation signal if active.
        let mut vt = 0;
        while vt < NT {
            if self.state_viol_hold[vt].valid && self.lsq_violation_squash.rdy() {
                self.lsq_violation_squash.call(self.state_viol_hold[vt]);
            }
            vt += 1;
        }

        // 1. Mirror E1 snoop_inv into LsqV2ParentCL.
        for ev in self.pending_snoop.iter() {
            let _ = self.v2_snoop.try_call(ev.line_addr);
        }

        // 2. Mirror dispatch inserts into LsqV2ParentCL (keeps 13-component subsystem synchronized).
        for (_slot, _sq_snap, req) in self.pending_ins_load.iter() {
            let _ = self.v2_insert_load.try_call(ParentInsertLoadReq {
                tid: req.tid,
                seqnum: req.seqnum,
                pc: req.pc,
                rob_idx: req.rob_idx as u32,
                sre_id: req.sre_id.unwrap_or(0) as u32,
                mem_size: req.mem_size,
                is_signed: req.is_signed,
                is_lr: req.is_lr,
                is_atomic: req.is_atomic,
                is_acquire: req.is_acquire,
                strictly_ordered: false,
                force_virt: req.force_virt,
                dest_phys_reg: req.dest_phys_reg,
                cluster_id: 0,
                iq_local_id: 0,
                amo_sq_phys_idx: req.sq_idx.unwrap_or(0) as u32,
                vec_uop: crate::cl::lsq_v2::types::VEC_LSQ_UOP_EMPTY,
                sib_total: 1,
            });
        }
        for (_slot, _sq_alloc, req) in self.pending_ins_store.iter() {
            let _ = self.v2_insert_store.try_call(ParentInsertStoreReq {
                tid: req.tid,
                seqnum: req.seqnum,
                pc: req.pc,
                rob_idx: req.rob_idx as u32,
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
                cluster_id: 0,
                iq_local_id: 0,
                vec_uop: crate::cl::lsq_v2::types::VEC_LSQ_UOP_EMPTY,
            });
        }

        // 3. Issue TranslateReq for incoming execute_load & execute_store (unless squashed or misaligned).
        for el in self.pending_exec_load.iter() {
            if !el.squashed && el.lq_idx < LQ_SZ && self.lq[el.lq_idx].valid {
                let e = self.lq[el.lq_idx];
                let mis = (e.is_lr || e.is_atomic)
                    && e.mem_size > 0
                    && (el.eff_addr % (e.mem_size as u64)) != 0;
                if mis {
                    let flt = FaultInfo {
                        fault_valid: true,
                        fault_code: 4, // Load address misaligned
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
                    }
                }
            }
        }

        for es in self.pending_exec_store.iter() {
            if !es.squashed && es.sq_idx < SQ_SZ && self.sq[es.sq_idx].valid {
                let e = self.sq[es.sq_idx];
                if e.is_fence_store {
                    continue;
                }
                let mis = (e.is_sc || e.is_atomic)
                    && e.mem_size > 0
                    && (es.eff_addr % (e.mem_size as u64)) != 0;
                if mis {
                    let flt = FaultInfo {
                        fault_valid: true,
                        fault_code: 6, // Store/AMO address misaligned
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
                    }
                }
            }
        }

        // 4. Mirror squash to LsqV2ParentCL.
        if self.pending_squash.valid() {
            let sq = self.pending_squash.peek();
            let _ = self.v2_squash.try_call(ParentSquashReq {
                tid: sq.tid,
                boundary_rob_idx: 0,
                vsq_snap_pos: 0,
                lq_snap_pos: 0,
                include_inst: false,
            });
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
                let mut blocked = false;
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
                        let is_own_amo = e.is_atomic && e.has_amo_sq && e.amo_sq_idx == si;
                        if !is_own_amo {
                            if e.is_lr || e.is_atomic || (s.is_fence_store && s.barrier) {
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
                        let res = pure::sign_extend(fwd_val, e.mem_size, e.is_signed);
                        if self.lsq_execute_resp.rdy() {
                            self.lsq_execute_resp
                                .call(pure::build_load_resp(&e, res, FAULT_NONE));
                        }
                        if self.fu_real_complete.rdy() {
                            self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                        }
                        if e.dest_valid && self.sb_set_reg.rdy() {
                            self.sb_set_reg.call(e.dest_phys_reg);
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
                            cflow_hint: i,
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
                            cflow_hint: i,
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
                                cflow_hint: i,
                                bank_map: DCACHE_BANK_MAP_EMPTY,
                                use_bank_map: false,
                                excl: false,
                            });
                        }
                    }
                    ld_issued += 1;
                }
            } else if e.valid && e.is_vec && !e.completed && !e.vec_in_flight && self.dcache_load_req.rdy()
            {
                // Legacy vector load element-by-element drain.
                let mut k = e.vec_elem_idx;
                let cnt = e.vec_payload.count;
                let amask = e.vec_payload.active_mask;
                while k < cnt && (amask & 1u16.wrapping_shl(k as u32)) == 0 {
                    k += 1;
                }
                if k < cnt {
                    self.dcache_load_req.call(LoadToDCacheReq {
                        paddr: e.vec_payload.eff_addrs[k],
                        size: e.vec_payload.elem_size,
                        idx: i,
                        is_frag1: false,
                        memory_type: MEM_TYPE_CACHEABLE,
                        cflow_hint: i,
                        bank_map: DCACHE_BANK_MAP_EMPTY,
                        use_bank_map: false,
                        excl: false,
                    });
                    ld_issued += 1;
                } else {
                    if self.lsq_execute_resp.rdy() {
                        self.lsq_execute_resp
                            .call(pure::build_vec_load_resp(&e, e.vec_accum, FAULT_NONE));
                    }
                    if self.fu_real_complete.rdy() {
                        self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                    }
                    if e.dest_valid && self.sb_set_reg.rdy() {
                        self.sb_set_reg.call(e.dest_phys_reg);
                    }
                }
            }
            i += 1;
        }

        // 6. Drain committed SQ head store to D-Cache PA port (1/cycle per thread).
        let mut t = 0;
        while t < NT {
            if self.sq_count[t] > 0 {
                let hidx = t.wrapping_mul(self.sq_pt).wrapping_add(self.sq_head[t]);
                let s = self.sq[hidx];
                if s.valid
                    && s.can_wb
                    && !s.drain_in_flight
                    && !s.is_fence_store
                    && !s.fault_info.fault_valid
                    && !(s.is_sc && s.sc_resolved && !s.sc_succeeded)
                    && self.dcache_store_pa_req.rdy()
                {
                    if s.is_vec {
                        let mut k = s.vec_elem_idx;
                        let cnt = s.vec_payload.count;
                        let amask = s.vec_payload.active_mask;
                        while k < cnt && (amask & 1u16.wrapping_shl(k as u32)) == 0 {
                            k += 1;
                        }
                        if k < cnt {
                            self.dcache_store_pa_req.call(StoreToDCacheReq {
                                phys_addr: s.vec_payload.eff_addrs[k],
                                size: s.vec_payload.elem_size,
                                data: s.vec_payload.store_data[k],
                                cbo_type: CBO_NONE,
                                idx: hidx,
                                is_frag1: false,
                                memory_type: MEM_TYPE_CACHEABLE,
                                barrier: false,
                                beat_data: DCACHE_BEAT_ZERO,
                                bank_map: DCACHE_BANK_MAP_EMPTY,
                                use_bank_map: false,
                                excl: false,
                            });
                        }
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
                            self.dcache_store_pa_req.call(StoreToDCacheReq {
                                phys_addr: s.phys_addr,
                                size: sz,
                                data: if s.cbo_type == CBO_ZERO { 0 } else { s.store_data },
                                cbo_type: s.cbo_type,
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
                            if self.dcache_store_pa_req.rdy() {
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
                            }
                        }
                    }
                }
            }
            t += 1;
        }

        // 7. Emit store execute responses & SC resolutions & load D-Cache completions.
        for resp in self.pending_dc_load_resp.iter() {
            if resp.idx < LQ_SZ && self.lq[resp.idx].valid && !self.lq[resp.idx].completed {
                let e = self.lq[resp.idx];
                if e.is_vec {
                    let mut k = e.vec_elem_idx;
                    let cnt = e.vec_payload.count;
                    let amask = e.vec_payload.active_mask;
                    while k < cnt && (amask & 1u16.wrapping_shl(k as u32)) == 0 {
                        k += 1;
                    }
                    let new_acc = if k < cnt {
                        pure::insert_vec_elem(e.vec_accum, k, e.vec_payload.elem_size, resp.data)
                    } else {
                        e.vec_accum
                    };
                    let mut next_k = k.wrapping_add(1);
                    while next_k < cnt && (amask & 1u16.wrapping_shl(next_k as u32)) == 0 {
                        next_k += 1;
                    }
                    if next_k >= cnt {
                        if self.lsq_execute_resp.rdy() {
                            self.lsq_execute_resp
                                .call(pure::build_vec_load_resp(&e, new_acc, FAULT_NONE));
                        }
                        if self.fu_real_complete.rdy() {
                            self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                        }
                        if e.dest_valid && self.sb_set_reg.rdy() {
                            self.sb_set_reg.call(e.dest_phys_reg);
                        }
                    }
                } else {
                    let mut lo_done = e.resp_lo_done;
                    let mut hi_done = e.resp_hi_done;
                    let mut lo_d = e.resp_lo_data;
                    let mut hi_d = e.resp_hi_data;
                    if !resp.is_frag1 {
                        lo_done = true;
                        lo_d = resp.data;
                    } else {
                        hi_done = true;
                        hi_d = resp.data;
                    }
                    if lo_done && (!e.is_split || hi_done) {
                        let raw_val = if !e.is_split {
                            lo_d
                        } else {
                            let lo_bits = (e.split_lo_bytes as u32).wrapping_mul(8);
                            let lo_mask = 1u64.wrapping_shl(lo_bits).wrapping_sub(1);
                            (lo_d & lo_mask) | hi_d.wrapping_shl(lo_bits)
                        };
                        let val = pure::sign_extend(raw_val, e.mem_size, e.is_signed);
                        if self.lsq_execute_resp.rdy() {
                            self.lsq_execute_resp
                                .call(pure::build_load_resp(&e, val, FAULT_NONE));
                        }
                        if self.fu_real_complete.rdy() {
                            self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                        }
                        if e.dest_valid && self.sb_set_reg.rdy() {
                            self.sb_set_reg.call(e.dest_phys_reg);
                        }
                    }
                }
            }
        }

        // Emit normal store execute responses on translate_result or store_data arrival.
        for tr in self.pending_xlate_res.iter() {
            let (is_sq, is_frag1, idx) = pure::decode_tag(tr.tag, self.tag_n);
            if !is_sq && idx < LQ_SZ && self.lq[idx].valid {
                let e = self.lq[idx];
                if tr.epoch == self.state_epoch[e.tid] && tr.fault.fault_valid {
                    if self.lsq_execute_resp.rdy() {
                        self.lsq_execute_resp
                            .call(pure::build_load_resp(&e, 0, tr.fault));
                    }
                    if self.fu_real_complete.rdy() {
                        self.fu_real_complete.call((e.cluster_id, e.iq_local_id));
                    }
                }
            } else if is_sq && idx < SQ_SZ && self.sq[idx].valid {
                let s = self.sq[idx];
                if tr.epoch == self.state_epoch[s.tid] {
                    if tr.fault.fault_valid {
                        if !s.exec_resp_sent && !s.is_fence_store && self.lsq_execute_resp.rdy() {
                            self.lsq_execute_resp
                                .call(pure::build_store_resp(&s, 0, tr.fault));
                        }
                        if s.is_sc && self.fu_real_complete.rdy() {
                            self.fu_real_complete.call((s.cluster_id, s.iq_local_id));
                        }
                    } else {
                        let pa_lo = s.pa_lo_valid || !is_frag1;
                        let pa_hi = s.pa_hi_valid || is_frag1;
                        let ready_pa = pa_lo && (!s.is_split || pa_hi);
                        if ready_pa
                            && (s.data_valid || s.cache_maintenance)
                            && !s.is_sc
                            && !s.is_atomic
                            && !s.is_fence_store
                            && !s.exec_resp_sent
                            && self.lsq_execute_resp.rdy()
                        {
                            self.lsq_execute_resp
                                .call(pure::build_store_resp(&s, 0, FAULT_NONE));
                        }
                    }
                }
            }
        }

        for sd in self.pending_store_data.iter() {
            if sd.idx < SQ_SZ && self.sq[sd.idx].valid {
                let s = self.sq[sd.idx];
                if s.eff_addr_valid
                    && !s.fault_info.fault_valid
                    && !s.is_sc
                    && !s.is_atomic
                    && !s.is_fence_store
                    && !s.exec_resp_sent
                    && self.lsq_execute_resp.rdy()
                {
                    self.lsq_execute_resp
                        .call(pure::build_store_resp(&s, 0, FAULT_NONE));
                }
            }
        }

        // Emit SC resolution on non_spec_release (StoreUnit §3.4 #2-#3).
        if self.pending_non_spec.valid() {
            let ridx = self.pending_non_spec.peek();
            let mut si = 0;
            while si < SQ_SZ {
                let s = self.sq[si];
                if s.valid && s.rob_idx == ridx && s.is_sc && !s.sc_resolved && s.eff_addr_valid {
                    let rsv = self.state_rsv[s.tid];
                    let ok = rsv.valid
                        && store_unit::pure::same_rsv_set(
                            rsv.addr,
                            s.phys_addr,
                            LRSC_RSV_SET_EXP_DEFAULT,
                        )
                        && s.rob_idx != rsv.rob_idx;
                    let rd_val = if ok { 0u64 } else { 1u64 };
                    if self.lsq_execute_resp.rdy() {
                        self.lsq_execute_resp
                            .call(pure::build_store_resp(&s, rd_val, FAULT_NONE));
                    }
                    if self.fu_real_complete.rdy() {
                        self.fu_real_complete.call((s.cluster_id, s.iq_local_id));
                    }
                    if s.dest_valid && self.sb_set_reg.rdy() {
                        self.sb_set_reg.call(s.dest_phys_reg);
                    }
                    break;
                }
                si += 1;
            }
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

    }

    // ---- COMMIT: update all architectural LQ/SQ/reservation/violation state ----

    #[commit]
    pub fn commit_state(&mut self) {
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
            self.lq[slot] = CoreLqEntry {
                valid: true,
                tid,
                seqnum: req.seqnum,
                alloc_no: req.alloc_no,
                rob_idx: req.rob_idx,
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
                ..CORE_SQ_EMPTY
            };
            self.sq_tail[tid] = self.sq_tail[tid].wrapping_add(1) % self.sq_pt;
            self.sq_count[tid] = self.sq_count[tid].wrapping_add(1);
            self.sq_alloc_counter[tid] = self.sq_alloc_counter[tid].wrapping_add(1);
        }

        // 4. Execute load / store / vec / store_data latches.
        for el in self.pending_exec_load.drain() {
            if !el.squashed && el.lq_idx < LQ_SZ && self.lq[el.lq_idx].valid {
                let idx = el.lq_idx;
                let e = self.lq[idx];
                self.lq[idx].exec_received = true;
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

        for vl in self.pending_exec_vec_load.drain() {
            if !vl.squashed && vl.lq_idx < LQ_SZ && self.lq[vl.lq_idx].valid {
                let idx = vl.lq_idx;
                self.lq[idx].is_vec = true;
                self.lq[idx].exec_received = true;
                self.lq[idx].cluster_id = vl.cluster_id;
                self.lq[idx].iq_local_id = vl.iq_local_id;
                self.lq[idx].vec_payload = vl.payload;
                self.lq[idx].vec_elem_idx = 0;
                self.lq[idx].vec_in_flight = false;
                self.lq[idx].vec_accum = vl.payload.old_vd;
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
                self.sq[idx].vec_payload = vs.payload;
                self.sq[idx].vec_elem_idx = 0;
                self.sq[idx].vec_in_flight = false;
            }
        }

        for sd in self.pending_store_data.drain() {
            if sd.idx < SQ_SZ && self.sq[sd.idx].valid {
                let idx = sd.idx;
                self.sq[idx].store_data = sd.data;
                self.sq[idx].data_valid = true;
                if self.sq[idx].eff_addr_valid
                    && !self.sq[idx].fault_info.fault_valid
                    && !self.sq[idx].is_sc
                    && !self.sq[idx].is_atomic
                    && !self.sq[idx].is_fence_store
                {
                    self.sq[idx].exec_resp_sent = true;
                }
            }
        }

        // 5. Commit translate results + RAW violation detection.
        for tr in self.pending_xlate_res.drain() {
            let (is_sq, is_frag1, idx) = pure::decode_tag(tr.tag, self.tag_n);
            if !is_sq && idx < LQ_SZ && self.lq[idx].valid {
                let tid = self.lq[idx].tid;
                if tr.epoch == self.state_epoch[tid] {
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
                if tr.epoch == self.state_epoch[tid] {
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
                            if (self.sq[idx].data_valid || self.sq[idx].cache_maintenance)
                                && !self.sq[idx].is_sc
                                && !self.sq[idx].is_atomic
                                && !self.sq[idx].is_fence_store
                            {
                                self.sq[idx].exec_resp_sent = true;
                            }
                            // RAW violation check against younger executed loads!
                            let s = self.sq[idx];
                            let mut li = 0;
                            while li < LQ_SZ {
                                let l = self.lq[li];
                                if l.valid
                                    && l.tid == tid
                                    && l.executed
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
                                        if !cur.valid || l.seqnum < cur.seqnum {
                                            self.state_viol_hold[tid] = IEWCommitLsqSquash {
                                                valid: true,
                                                seqnum: l.seqnum,
                                                tid,
                                                next_pc: l.pc,
                                                rob_idx: l.rob_idx,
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

        // 6. Mark loads issued or forward-completed in up_process.
        let mut ld_issued = 0usize;
        let mut li = 0;
        while li < LQ_SZ && ld_issued < 2 {
            let e = self.lq[li];
            let pa_ready = e.pa_lo_valid && (!e.is_split || e.pa_hi_valid);
            if e.valid && !e.is_vec && pa_ready && !e.issued && !e.completed && !e.fault_info.fault_valid
            {
                let mut blocked = false;
                if e.is_atomic && e.has_amo_sq {
                    let sidx = e.amo_sq_idx;
                    if sidx < SQ_SZ && self.sq[sidx].valid && !self.sq[sidx].data_valid {
                        blocked = true;
                    }
                }
                let mut any_overlap = false;
                let mut si = 0;
                while si < SQ_SZ && !blocked {
                    let s = self.sq[si];
                    if s.valid && s.tid == e.tid && s.sq_alloc < e.sq_snap {
                        let is_own_amo = e.is_atomic && e.has_amo_sq && e.amo_sq_idx == si;
                        if !is_own_amo {
                            if e.is_lr || e.is_atomic || (s.is_fence_store && s.barrier) {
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
                    let mut fwd_cov = 0u8;
                    let mut b = 0u8;
                    while b < e.mem_size && b < 8 {
                        let target_pa = e.phys_addr.wrapping_add(b as u64);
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
                                && !(s.is_sc && (!s.sc_resolved || !s.sc_succeeded))
                            {
                                let (hit, _) = pure::store_byte_at(&s, target_pa);
                                if hit {
                                    fwd_cov |= 1u8.wrapping_shl(b as u32);
                                    break;
                                }
                            }
                            s2 += 1;
                        }
                        b += 1;
                    }
                    let full_mask = if e.mem_size >= 8 {
                        0xFFu8
                    } else {
                        1u8.wrapping_shl(e.mem_size as u32).wrapping_sub(1)
                    };
                    if fwd_cov == full_mask {
                        self.lq[li].executed = true;
                        self.lq[li].completed = true;
                        ld_issued += 1;
                    }
                } else if !blocked && !any_overlap {
                    self.lq[li].issued = true;
                    ld_issued += 1;
                }
            } else if e.valid && e.is_vec && !e.completed && !e.vec_in_flight {
                let mut k = e.vec_elem_idx;
                let cnt = e.vec_payload.count;
                let amask = e.vec_payload.active_mask;
                while k < cnt && (amask & 1u16.wrapping_shl(k as u32)) == 0 {
                    k += 1;
                }
                if k < cnt {
                    self.lq[li].vec_elem_idx = k;
                    self.lq[li].vec_in_flight = true;
                    ld_issued += 1;
                } else {
                    self.lq[li].executed = true;
                    self.lq[li].completed = true;
                }
            }
            li += 1;
        }

        // 7. Commit D-Cache load responses (LR reservation, AMO RMW compute, RAR check).
        for resp in self.pending_dc_load_resp.drain() {
            if resp.idx < LQ_SZ && self.lq[resp.idx].valid && !self.lq[resp.idx].completed {
                let idx = resp.idx;
                let e = self.lq[idx];
                if e.is_vec {
                    let k = e.vec_elem_idx;
                    let cnt = e.vec_payload.count;
                    let amask = e.vec_payload.active_mask;
                    if k < cnt {
                        self.lq[idx].vec_accum = pure::insert_vec_elem(
                            e.vec_accum,
                            k,
                            e.vec_payload.elem_size,
                            resp.data,
                        );
                    }
                    let mut next_k = k.wrapping_add(1);
                    while next_k < cnt && (amask & 1u16.wrapping_shl(next_k as u32)) == 0 {
                        next_k += 1;
                    }
                    self.lq[idx].vec_elem_idx = next_k;
                    self.lq[idx].vec_in_flight = false;
                    if next_k >= cnt {
                        self.lq[idx].executed = true;
                        self.lq[idx].completed = true;
                    }
                } else {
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

                        // LR reservation (age-guarded, StoreUnit §3.4 #1).
                        if e.is_lr && e.memory_type == MEM_TYPE_CACHEABLE {
                            let cur = self.state_rsv[e.tid];
                            if !cur.valid || e.alloc_no <= cur.alloc_no {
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
                                    && y.seqnum > e.seqnum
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

        // 8. Commit non_spec_release (FENCE/aq-load placeholders + SC resolution).
        if let Some(ridx) = self.pending_non_spec.try_consume() {
            let mut si = 0;
            while si < SQ_SZ {
                let s = self.sq[si];
                if s.valid && s.rob_idx == ridx {
                    self.sq[si].barrier = false;
                    if s.is_sc && !s.sc_resolved && s.eff_addr_valid {
                        let rsv = self.state_rsv[s.tid];
                        let ok = rsv.valid
                            && store_unit::pure::same_rsv_set(
                                rsv.addr,
                                s.phys_addr,
                                LRSC_RSV_SET_EXP_DEFAULT,
                            )
                            && s.rob_idx != rsv.rob_idx;
                        self.state_rsv[s.tid] = CORE_RSV_EMPTY;
                        self.sq[si].sc_resolved = true;
                        self.sq[si].sc_succeeded = ok;
                        self.sq[si].can_wb = true;
                        self.sq[si].exec_resp_sent = true;
                    }
                    break;
                }
                si += 1;
            }
        }

        // 9. Commit loads (pop LQ head entries with alloc_no <= up_to_alloc_no).
        if let Some(cl) = self.pending_cmt_loads.try_consume() {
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
                    && ((s.is_fence_store && !s.barrier)
                        || s.fault_info.fault_valid
                        || (s.is_sc && s.sc_resolved && !s.sc_succeeded))
                {
                    self.sq[hidx] = CORE_SQ_EMPTY;
                    self.sq_head[t] = self.sq_head[t].wrapping_add(1) % self.sq_pt;
                    self.sq_count[t] = self.sq_count[t].wrapping_sub(1);
                } else {
                    if s.can_wb && !s.drain_in_flight {
                        if s.is_vec {
                            let mut k = s.vec_elem_idx;
                            let cnt = s.vec_payload.count;
                            let amask = s.vec_payload.active_mask;
                            while k < cnt && (amask & 1u16.wrapping_shl(k as u32)) == 0 {
                                k += 1;
                            }
                            if k < cnt {
                                self.sq[hidx].vec_elem_idx = k;
                                self.sq[hidx].drain_in_flight = true;
                            } else {
                                self.sq[hidx] = CORE_SQ_EMPTY;
                                self.sq_head[t] = self.sq_head[t].wrapping_add(1) % self.sq_pt;
                                self.sq_count[t] = self.sq_count[t].wrapping_sub(1);
                                continue;
                            }
                        } else if s.eff_addr_valid
                            && (s.data_valid || s.cache_maintenance)
                            && (!s.is_atomic || s.amo_resolved)
                            && (!s.is_sc || s.sc_succeeded)
                        {
                            self.sq[hidx].drain_in_flight = true;
                        }
                    }
                    break;
                }
            }
            t += 1;
        }

        // 12. Commit D-Cache store completions (advance vec element or pop scalar head).
        for sc in self.pending_dc_store_comp.drain() {
            if sc.idx < SQ_SZ && self.sq[sc.idx].valid {
                let idx = sc.idx;
                let s = self.sq[idx];
                if s.is_vec {
                    let mut next_k = s.vec_elem_idx.wrapping_add(1);
                    let cnt = s.vec_payload.count;
                    let amask = s.vec_payload.active_mask;
                    while next_k < cnt && (amask & 1u16.wrapping_shl(next_k as u32)) == 0 {
                        next_k += 1;
                    }
                    self.sq[idx].vec_elem_idx = next_k;
                    self.sq[idx].drain_in_flight = false;
                    if next_k >= cnt {
                        let tid = s.tid;
                        self.sq[idx] = CORE_SQ_EMPTY;
                        if tid < NT && self.sq_count[tid] > 0 {
                            self.sq_head[tid] = self.sq_head[tid].wrapping_add(1) % self.sq_pt;
                            self.sq_count[tid] = self.sq_count[tid].wrapping_sub(1);
                        }
                    }
                } else {
                    let tid = s.tid;
                    self.sq[idx] = CORE_SQ_EMPTY;
                    if tid < NT && self.sq_count[tid] > 0 {
                        self.sq_head[tid] = self.sq_head[tid].wrapping_add(1) % self.sq_pt;
                        self.sq_count[tid] = self.sq_count[tid].wrapping_sub(1);
                    }
                }
            }
        }
    }
}

/// Internal boundary sink for `LsqV2Subsystem` external callers when composed inside `O3Core`.
#[cl_component]
pub struct LsqV2InternalSinkCL {
    #[state(default = 0)]
    pub seen_events: u64,
}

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
    #[callee]
    pub fn recv_mmu(&mut self, _r: DtlbTranslateReq) {}
    #[callee]
    pub fn recv_va(&mut self, _r: DtlbVaProbeReq) {}
    #[callee]
    pub fn recv_pa(&mut self, _r: DtlbVaProbePa) {}
}

/// Composed LSQv2 core handle: 13-component `LsqV2Minimal` subsystem + `LsqV2CoreBridgeCL`.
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
        >::build(sim, prefix, 7, PmaTable::default_all_cacheable());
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
            bind(&mut b.v2_squash, &sub.parent, ParT::<NT>::ic_squash_ref());
            bind(&mut b.v2_snoop, &sub.parent, ParT::<NT>::snoop_inv_ref());
        }
        {
            let mut p = sub.parent.borrow_mut();
            bind(&mut p.ext_scalar_resp, &sink, LsqV2InternalSinkCL::recv_scalar_ref());
            bind(&mut p.ext_vec_resp, &sink, LsqV2InternalSinkCL::recv_vec_ref());
            bind(&mut p.ext_vrf_write, &sink, LsqV2InternalSinkCL::recv_vrf_ref());
            bind(&mut p.ext_violation, &sink, LsqV2InternalSinkCL::recv_viol_ref());
            bind(&mut p.ext_dcache_load_pa, &sink, LsqV2InternalSinkCL::recv_load_pa_ref());
            bind(&mut p.ext_dcache_store_pa, &sink, LsqV2InternalSinkCL::recv_store_pa_ref());
            bind(&mut p.ext_async_fault, &sink, LsqV2InternalSinkCL::recv_afault_ref());
        }
        {
            let mut d = sub.dtlb_probe.borrow_mut();
            bind(&mut d.out_mmu_req, &sink, LsqV2InternalSinkCL::recv_mmu_ref());
            bind(&mut d.out_va_probe_req, &sink, LsqV2InternalSinkCL::recv_va_ref());
            bind(&mut d.out_va_probe_pa, &sink, LsqV2InternalSinkCL::recv_pa_ref());
        }

        Self { bridge, sink, sub }
    }
}
