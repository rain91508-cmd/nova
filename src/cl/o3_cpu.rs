//! O3Cpu: Full-system single-core CPU wrapping the 35-component `O3Core`
//! with the complete memory & translation hierarchy:
//! - `O3Core` (35 components: `FrontendV2` [10] + `O3Control` [6] + `IEW` [19])
//! - `ICacheV2CL` (VIPT L1 instruction cache)
//! - `MMUCL` (DTLB + ITLB + walk cache + L2 TLB + Sv39 page-table walkers)
//! - `L1DCacheCL` (VIPT write-through/store-buffer L1 data cache)
//! - `PL2CacheCL` (private unified L2 cache with MSHRs & writebacks)
//! - `CacheCtrlCL` (coherency / cache-control / release FIFO coordinator)
//! - `O3CpuBridgeCL` (zero-drop registered FIFO response-channel bridge breaking
//!   all §5 cycles across Core <-> ICache <-> MMU <-> L1D <-> PL2, plus
//!   `StoreDCacheResp` -> `SQStoreCompleteReq` adaptation and the shared
//!   async-fault record ring)
//! - `AsyncFaultRecorderCL` (platform async-fault recorder, LSQ spec
//!   3.8: always-ready, payload log + count/overflow probes)
//! ICache fill requests and MMU walker PTE reads / Svadu A/D CAS
//! writes route to PL2 service ports; PL2 service responses return
//! through registered bridge FIFOs (+1 cycle). The only external
//! backing-memory port is `pl2.pl2_mem_req`, plus
//! `cache_ctrl.cache_ctrl_cmd` and `core.frontend.bac.set_pc` for
//! system/testbench integration. PL2 probes the L1D Sbuffer and
//! the bridge store queue at ICache/MMU/PTE service emission, so
//! undrained stores are visible to fetch and page walks. The
//! platform prefetcher boundary (`PrefetchPortCL`) sources IPF/DPF
//! requests and consumes feedback; the ICache installs epoch-
//! qualified prefetch pushes. `PREFETCH_PORT` (default included)
//! can exclude that port at elaboration: its request intake is
//! then never ready and nothing forwards to PL2. The
//! async-fault recorder raises the platform external interrupt
//! (mip.MEIP) while a record is
//! unacknowledged. Only order-cut completion stays on the counted
//! residual sink (LSQ order port not yet wired). Snoop and
//! back-invalidation traffic (PL2 spec 5.3/5.4) crosses the
//! bridge in registered queues ordered behind older refill /
//! ICache publications, so no stale copy can land after its
//! invalidation acknowledgment; the external snoop seam is
//! `SnoopPortCL`, the boundary the CHI adapter will drive.

use crate::cl::cache_ctrl::CacheCtrlCL;
use crate::cl::frontend::FrontendBridgeCL;
use crate::cl::icache_v2::ICacheV2CL;
use crate::cl::l1dcache::{L1DCacheCL, L1D_NUM_SBUF_LINES};
use crate::cl::lsq_v2::core_adapter::{LsqV2CoreBridgeCL, CORE_LQ_SZ, CORE_SQ_SZ};
use crate::cl::lsq_v2::psq::{PsqAsyncFaultOut, PSQ_ASYNC_FAULT_EMPTY};
use crate::cl::mmu::MMUCL;
use crate::cl::tlbi_controller::{TidSinkCL, TlbiControllerCL};
use crate::cl::bpred_unit_v2::CPRED_GSHARE;
use crate::cl::o3_core::O3Core;
use crate::cl::params::{
    CACHE_BLK_SIZE, COMMIT_WIDTH, DCACHE_READ_PORTS, L2_HIT_LAT, MAX_FETCH_REQ_PER_CYCLE, RESPONSE_BUFFER_DEPTH,
};
use crate::cl::csr_file::CSRFile;
use crate::cl::params::{NUM_PHYS_FFLAGS_REGS, WRITE_PORTS_FFLAGS};
use crate::cl::pl2_cache::{
    bind_pl2_service_sink_residual, AsyncFault, PL2AckSinkCL, ExtSnoopReq, ExtSnoopResp, IcPrefetchPush,
    PL2CacheCL, PL2ServiceSinkCL, PrefetchFeedback, EXT_SNOOP_RESP_EMPTY, IC_PREFETCH_PUSH_EMPTY,
    PrefetchReq, PF_DEST_ICACHE,
};
use crate::cl::types::{
    CacheCtrlAck, EvictNotify, ICacheFlushAck, ICacheMemResp, ICacheToFetchResp, ITLBResp,
    L1DPL2LoadResp, L1DPL2StoreResp, LoadDCacheResp, LoadToDCacheReq, MMUADResp, MMUPL2Resp,
    PL2RefillPush, SQStoreCompleteReq, PairedLoadResp, PairedLoadStatus, StoreDCacheResp,
    StoreToDCacheReq, TranslateReq, TranslateResult, UndrainedProbeResp, VAProbeResp,
    IcInvAck, IcInvReq, ReleaseAck, ReleaseEvent, SnoopInvAck, SnoopInvReq, IC_INV_ACK_EMPTY,
    IC_INV_REQ_EMPTY, RELEASE_EVENT_EMPTY, RELEASE_ID_NONE, SNOOP_INV_ACK_EMPTY,
    SNOOP_INV_REQ_EMPTY,
    WBFaultEvent, CACHE_LINE_ZERO, CBO_NONE, CBO_ZERO, MEM_TYPE_CACHEABLE,
    DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, ICACHE_MEM_RESP_EMPTY, ICACHE_TO_FETCH_RESP_EMPTY,
    ITLB_RESP_EMPTY, PL2_REFILL_PUSH_EMPTY, TRANSLATE_REQ_EMPTY, TRANSLATE_RESULT_EMPTY,
};
use ratchet::{
    bind, cl_component, cl_impl, probe, Caller, ClTrace, CompHandle, Pending, PendingBatch, ProbeState, Sim,
};

pub const BRIDGE_Q: usize = 16;

const LOAD_TO_DCACHE_REQ_EMPTY: LoadToDCacheReq = LoadToDCacheReq {
    paddr: 0,
    size: 0,
    idx: 0,
    is_frag1: false,
    memory_type: 0,
    cflow_hint: 0,
    bank_map: DCACHE_BANK_MAP_EMPTY,
    use_bank_map: false,
    excl: false,
};

const STORE_TO_DCACHE_REQ_EMPTY: StoreToDCacheReq = StoreToDCacheReq {
    phys_addr: 0,
    size: 0,
    data: 0,
    cbo_type: 0,
    idx: 0,
    is_frag1: false,
    memory_type: 0,
    barrier: false,
    beat_data: DCACHE_BEAT_ZERO,
    bank_map: DCACHE_BANK_MAP_EMPTY,
    use_bank_map: false,
    excl: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct BridgePopCounts {
    ic: usize,
    itlb: usize,
    dtrans_req: usize,
    dtrans: usize,
    st_req: usize,
    ld_req: usize,
    ld: usize,
    st_comp: usize,
    pl2_ld: usize,
    pl2_st: usize,
    refill: usize,
    release: usize,
    ic_mem: usize,
    ic_pf: usize,
    mmu_resp: usize,
    ad_resp: usize,
    afault: usize,
    snoop_req: usize,
    ic_inv: usize,
    snoop_ack: usize,
    ic_ack: usize,
}

/// Zero-drop registered circular-FIFO bridge and boundary acknowledgement sink
/// for `O3Cpu`. Every request->response feedback loop across the memory
/// hierarchy crosses a `#[pending]` -> `#[commit]` -> `#[state]` ring FIFO
/// here, guaranteeing zero §5 combinational cycles and zero response drops
/// under downstream backpressure.
#[cl_component]
pub struct O3CpuBridgeCL {
    #[state(default = [ICACHE_TO_FETCH_RESP_EMPTY; BRIDGE_Q])]
    st_ic_resp: [ICacheToFetchResp; BRIDGE_Q],
    #[state(default = 0)]
    st_ic_head: usize,
    #[state(default = 0)]
    st_ic_count: usize,

    #[state(default = [ITLB_RESP_EMPTY; BRIDGE_Q])]
    st_itlb_resp: [ITLBResp; BRIDGE_Q],
    #[state(default = 0)]
    st_itlb_head: usize,
    #[state(default = 0)]
    st_itlb_count: usize,

    #[state(default = [TRANSLATE_REQ_EMPTY; BRIDGE_Q])]
    st_dtrans_req: [TranslateReq; BRIDGE_Q],
    #[state(default = 0)]
    st_dtrans_req_head: usize,
    #[state(default = 0)]
    st_dtrans_req_count: usize,

    #[state(default = [STORE_TO_DCACHE_REQ_EMPTY; BRIDGE_Q])]
    pub st_st_req: [StoreToDCacheReq; BRIDGE_Q],
    #[state(default = 0)]
    pub st_st_req_head: usize,
    #[state(default = 0)]
    pub st_st_req_count: usize,

    #[state(default = [LOAD_TO_DCACHE_REQ_EMPTY; BRIDGE_Q])]
    st_ld_req: [LoadToDCacheReq; BRIDGE_Q],
    #[state(default = 0)]
    st_ld_req_head: usize,
    #[state(default = 0)]
    st_ld_req_count: usize,

    #[state(default = [TRANSLATE_RESULT_EMPTY; BRIDGE_Q])]
    st_dtrans_resp: [TranslateResult; BRIDGE_Q],
    #[state(default = 0)]
    st_dtrans_head: usize,
    #[state(default = 0)]
    st_dtrans_count: usize,

    #[state(default = [LoadDCacheResp {
        idx: 0,
        is_frag1: false,
        data: 0,
        fault: 0,
        cflow_hint: 0,
        beat_data: DCACHE_BEAT_ZERO,
        exok: false,
    }; BRIDGE_Q])]
    st_ld_resp: [LoadDCacheResp; BRIDGE_Q],
    #[state(default = 0)]
    st_ld_head: usize,
    #[state(default = 0)]
    st_ld_count: usize,

    #[state(default = [SQStoreCompleteReq { tid: 0, idx: 0, fault: 0 }; BRIDGE_Q])]
    st_st_comp: [SQStoreCompleteReq; BRIDGE_Q],
    #[state(default = 0)]
    st_st_comp_head: usize,
    #[state(default = 0)]
    st_st_comp_count: usize,

    #[state(default = [L1DPL2LoadResp {
        idx: 0,
        is_frag1: false,
        data: 0,
        fault: 0,
        cflow_hint: 0,
        phys_addr: 0,
        size: 0,
        beat_data: DCACHE_BEAT_ZERO,
        bank_map: DCACHE_BANK_MAP_EMPTY,
        use_bank_map: false,
        exok: false,
    }; BRIDGE_Q])]
    st_pl2_ld_resp: [L1DPL2LoadResp; BRIDGE_Q],
    #[state(default = 0)]
    st_pl2_ld_head: usize,
    #[state(default = 0)]
    st_pl2_ld_count: usize,

    #[state(default = [L1DPL2StoreResp {
        idx: 0,
        is_frag1: false,
        fault: 0,
        exok: false,
    }; BRIDGE_Q])]
    st_pl2_st_resp: [L1DPL2StoreResp; BRIDGE_Q],
    #[state(default = 0)]
    st_pl2_st_head: usize,
    #[state(default = 0)]
    st_pl2_st_count: usize,

    #[state(default = [PL2_REFILL_PUSH_EMPTY; BRIDGE_Q])]
    st_refill: [PL2RefillPush; BRIDGE_Q],
    #[state(default = 0)]
    st_refill_head: usize,
    #[state(default = 0)]
    st_refill_count: usize,

    #[state(default = [RELEASE_EVENT_EMPTY; BRIDGE_Q])]
    st_release: [ReleaseEvent; BRIDGE_Q],
    #[state(default = 0)]
    st_release_head: usize,
    #[state(default = 0)]
    st_release_count: usize,

    // PL2 service responses to ICache/MMU (registered, +1 cycle).
    #[state(default = [ICACHE_MEM_RESP_EMPTY; BRIDGE_Q])]
    st_ic_mem_resp: [ICacheMemResp; BRIDGE_Q],
    #[state(default = 0)]
    st_ic_mem_head: usize,
    #[state(default = 0)]
    st_ic_mem_count: usize,

    // ICache prefetch push (registered, +1 cycle): direct
    // PL2 -> ICache would close a once-cycle through
    // ICache -> MMU -> PL2.
    #[state(default = [IC_PREFETCH_PUSH_EMPTY; BRIDGE_Q])]
    st_ic_pf: [IcPrefetchPush; BRIDGE_Q],
    #[state(default = 0)]
    st_ic_pf_head: usize,
    #[state(default = 0)]
    st_ic_pf_count: usize,

    #[state(default = [MMUPL2Resp { id: 0, data: 0, fault: 0 }; BRIDGE_Q])]
    st_mmu_resp: [MMUPL2Resp; BRIDGE_Q],
    #[state(default = 0)]
    st_mmu_resp_head: usize,
    #[state(default = 0)]
    st_mmu_resp_count: usize,

    #[state(default = [MMUADResp { id: 0, success: false, fault: 0 }; BRIDGE_Q])]
    st_ad_resp: [MMUADResp; BRIDGE_Q],
    #[state(default = 0)]
    st_ad_resp_head: usize,
    #[state(default = 0)]
    st_ad_resp_count: usize,

    // Shared async-fault record ring (LSQ + PL2 producers, LSQ
    // spec 3.8): producers are never back-pressured; a full ring
    // drops and counts overflow (recorder capacity policy).
    #[state(default = [PSQ_ASYNC_FAULT_EMPTY; BRIDGE_Q])]
    st_afault: [PsqAsyncFaultOut; BRIDGE_Q],
    #[state(default = 0)]
    st_afault_head: usize,
    #[state(default = 0)]
    st_afault_count: usize,

    // Snoop/back-invalidation registered queues (PL2 spec
    // 5.3/5.4): requests PL2 -> L1, acknowledgments L1 -> PL2.
    #[state(default = [SNOOP_INV_REQ_EMPTY; BRIDGE_Q])]
    st_snoop_req: [SnoopInvReq; BRIDGE_Q],
    #[state(default = 0)]
    st_snoop_req_head: usize,
    #[state(default = 0)]
    st_snoop_req_count: usize,
    #[state(default = [IC_INV_REQ_EMPTY; BRIDGE_Q])]
    st_ic_inv: [IcInvReq; BRIDGE_Q],
    #[state(default = 0)]
    st_ic_inv_head: usize,
    #[state(default = 0)]
    st_ic_inv_count: usize,
    #[state(default = [SNOOP_INV_ACK_EMPTY; BRIDGE_Q])]
    st_snoop_ack: [SnoopInvAck; BRIDGE_Q],
    #[state(default = 0)]
    st_snoop_ack_head: usize,
    #[state(default = 0)]
    st_snoop_ack_count: usize,
    #[state(default = [IC_INV_ACK_EMPTY; BRIDGE_Q])]
    st_ic_ack: [IcInvAck; BRIDGE_Q],
    #[state(default = 0)]
    st_ic_ack_head: usize,
    #[state(default = 0)]
    st_ic_ack_count: usize,

    #[probe(state, layer = "perf", default = 0)]
    pub state_flush_acks: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_wb_faults: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_release_count: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_ctrl_acks: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_afault_overflow: ProbeState<u64>,

    // Pop counts staged by `up_forward` and applied in `commit`.
    #[pending]
    next_pops: Pending<BridgePopCounts>,

    // Registered incoming batches (NO vis = bypass -> breaks all §5 cycles).
    #[pending]
    q_ic_resp: PendingBatch<ICacheToFetchResp, 8>,
    #[pending]
    q_itlb_resp: PendingBatch<ITLBResp, 8>,
    #[pending]
    q_dtrans_req: PendingBatch<TranslateReq, 8>,
    #[pending]
    q_st_req: PendingBatch<StoreToDCacheReq, 8>,
    #[pending]
    q_ld_req: PendingBatch<LoadToDCacheReq, 8>,
    #[pending]
    q_dtrans_resp: PendingBatch<TranslateResult, 8>,
    #[pending]
    q_ld_resp: PendingBatch<LoadDCacheResp, 8>,
    #[pending]
    q_st_resp: PendingBatch<StoreDCacheResp, 8>,
    #[pending]
    q_pl2_ld_resp: PendingBatch<L1DPL2LoadResp, 8>,
    #[pending]
    q_pl2_st_resp: PendingBatch<L1DPL2StoreResp, 8>,
    #[pending]
    q_refill: PendingBatch<PL2RefillPush, 8>,
    #[pending]
    q_flush_ack: PendingBatch<ICacheFlushAck, 4>,
    #[pending]
    q_va_probe: PendingBatch<VAProbeResp, 8>,
    // Paired VA/PA load outputs (I2): bound so the composed path
    // elaborates; the LSQ cutover (Q1) replaces this sink with
    // the Parent/LoadUnit status and echo consumers.
    #[pending]
    q_paired_status: PendingBatch<PairedLoadStatus, 8>,
    #[pending]
    q_paired_resp: PendingBatch<PairedLoadResp, 8>,
    #[pending]
    q_release: PendingBatch<ReleaseEvent, 8>,
    #[pending]
    q_snoop_req: PendingBatch<SnoopInvReq, 8>,
    #[pending]
    q_ic_inv: PendingBatch<IcInvReq, 8>,
    #[pending]
    q_snoop_ack: PendingBatch<SnoopInvAck, 8>,
    #[pending]
    q_ic_ack: PendingBatch<IcInvAck, 8>,
    #[pending]
    q_ctrl_ack: PendingBatch<CacheCtrlAck, 4>,
    #[pending]
    q_wb_fault: PendingBatch<WBFaultEvent, 8>,
    #[pending]
    q_ic_mem_resp: PendingBatch<ICacheMemResp, 8>,
    #[pending]
    q_ic_pf: PendingBatch<IcPrefetchPush, 8>,
    #[pending]
    q_mmu_resp: PendingBatch<MMUPL2Resp, 8>,
    #[pending]
    q_ad_resp: PendingBatch<MMUADResp, 8>,
    #[pending]
    q_afault_lsq: PendingBatch<PsqAsyncFaultOut, 8>,
    #[pending]
    q_afault_pl2: PendingBatch<PsqAsyncFaultOut, 8>,

    // Outbound registered response callers.
    #[caller]
    pub fe_icache_resp: Caller<ICacheToFetchResp, ()>,
    /// F6 second response lane; driven only in the dual-request form.
    #[caller]
    pub fe_icache_resp2: Caller<ICacheToFetchResp, ()>,
    #[caller]
    pub ic_itlb_resp: Caller<ITLBResp, ()>,
    /// FE-1 slice 3 second translation response lane; the ICache
    /// callee is ready only in the dual-request form.
    #[caller]
    pub ic_itlb_resp2: Caller<ITLBResp, ()>,
    #[caller]
    pub mmu_translate_req: Caller<TranslateReq, ()>,
    #[caller]
    pub l1d_store_pa_req: Caller<StoreToDCacheReq, ()>,
    #[caller]
    pub l1d_load_pa_req: Caller<LoadToDCacheReq, ()>,
    #[caller]
    pub lsq_translate_result: Caller<TranslateResult, ()>,
    #[caller]
    pub lq_dcache_resp: Caller<LoadDCacheResp, ()>,
    #[caller]
    pub sq_store_complete: Caller<SQStoreCompleteReq, ()>,
    #[caller]
    pub lsq_snoop_inv: Caller<EvictNotify, ()>,
    #[caller]
    pub l1d_pl2_load_resp: Caller<L1DPL2LoadResp, ()>,
    #[caller]
    pub l1d_pl2_store_resp: Caller<L1DPL2StoreResp, ()>,
    #[caller]
    pub l1d_refill_push: Caller<PL2RefillPush, ()>,
    #[caller]
    pub ic_mem_resp_out: Caller<ICacheMemResp, ()>,
    #[caller]
    pub ic_pf_push_out: Caller<IcPrefetchPush, ()>,
    #[caller]
    pub mmu_pl2_resp_out: Caller<MMUPL2Resp, ()>,
    #[caller]
    pub mmu_ad_resp_out: Caller<MMUADResp, ()>,
    #[caller]
    pub async_fault_record_out: Caller<PsqAsyncFaultOut, ()>,
    #[caller]
    pub l1d_snoop_inv_req_out: Caller<SnoopInvReq, ()>,
    #[caller]
    pub ic_inv_req_out: Caller<IcInvReq, ()>,
    #[caller]
    pub pl2_snoop_ack_out: Caller<SnoopInvAck, ()>,
    #[caller]
    pub pl2_ic_ack_out: Caller<IcInvAck, ()>,
    /// LSQ release acceptance returned to CacheCtrl (PL2 5.4).
    #[caller]
    pub release_ack_out: Caller<ReleaseAck, ()>,
}

impl O3CpuBridgeCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl O3CpuBridgeCL {
    #[callee(rdy = self.st_ic_count + self.q_ic_resp.len() < BRIDGE_Q)]
    pub fn icache_to_fetch_in(&mut self, resp: ICacheToFetchResp) {
        self.q_ic_resp.push(resp);
    }

    /// F6 second response lane into the same ordered queue.
    #[callee(rdy = self.st_ic_count + self.q_ic_resp.len() < BRIDGE_Q)]
    pub fn icache_to_fetch_in2(&mut self, resp: ICacheToFetchResp) {
        self.q_ic_resp.push(resp);
    }

    #[callee(rdy = self.st_itlb_count + self.q_itlb_resp.len() < BRIDGE_Q)]
    pub fn mmu_itlb_resp_in(&mut self, resp: ITLBResp) {
        self.q_itlb_resp.push(resp);
    }

    #[callee(rdy = self.st_dtrans_req_count + self.q_dtrans_req.len() < BRIDGE_Q)]
    pub fn lsq_translate_req_in(&mut self, req: TranslateReq) {
        self.q_dtrans_req.push(req);
    }

    #[callee(rdy = self.st_st_req_count + self.q_st_req.len() < BRIDGE_Q)]
    pub fn lsq_store_pa_req_in(&mut self, req: StoreToDCacheReq) {
        self.q_st_req.push(req);
    }

    #[callee(rdy = self.st_ld_req_count + self.q_ld_req.len() < BRIDGE_Q)]
    pub fn lsq_load_pa_req_in(&mut self, req: LoadToDCacheReq) {
        self.q_ld_req.push(req);
    }

    #[callee(rdy = self.st_dtrans_count + self.q_dtrans_resp.len() < BRIDGE_Q)]
    pub fn mmu_translate_result_in(&mut self, resp: TranslateResult) {
        self.q_dtrans_resp.push(resp);
    }

    #[callee(rdy = self.st_ld_count + self.q_ld_resp.len() < BRIDGE_Q)]
    pub fn l1d_load_resp_in(&mut self, resp: LoadDCacheResp) {
        self.q_ld_resp.push(resp);
    }

    #[callee(rdy = self.st_st_comp_count + self.q_st_resp.len() < BRIDGE_Q)]
    pub fn l1d_store_resp(&mut self, resp: StoreDCacheResp) {
        self.q_st_resp.push(resp);
    }

    #[callee(rdy = self.st_pl2_ld_count + self.q_pl2_ld_resp.len() < BRIDGE_Q)]
    pub fn pl2_load_resp_in(&mut self, resp: L1DPL2LoadResp) {
        self.q_pl2_ld_resp.push(resp);
    }

    #[callee(rdy = self.st_pl2_st_count + self.q_pl2_st_resp.len() < BRIDGE_Q)]
    pub fn pl2_store_resp_in(&mut self, resp: L1DPL2StoreResp) {
        self.q_pl2_st_resp.push(resp);
    }

    #[callee(rdy = self.st_refill_count + self.q_refill.len() < BRIDGE_Q)]
    pub fn pl2_refill_push_in(&mut self, push: PL2RefillPush) {
        self.q_refill.push(push);
    }

    #[callee]
    pub fn icache_flush_ack(&mut self, ack: ICacheFlushAck) {
        self.q_flush_ack.push(ack);
    }

    #[callee]
    pub fn l1d_va_probe_resp(&mut self, resp: VAProbeResp) {
        self.q_va_probe.push(resp);
    }

    #[callee]
    pub fn l1d_paired_status(&mut self, status: PairedLoadStatus) {
        self.q_paired_status.push(status);
    }

    #[callee]
    pub fn l1d_paired_load_resp(&mut self, resp: PairedLoadResp) {
        self.q_paired_resp.push(resp);
    }

    #[callee(rdy = self.st_release_count + self.q_release.len() < BRIDGE_Q)]
    pub fn cache_ctrl_release(&mut self, ev: ReleaseEvent) {
        self.q_release.push(ev);
    }

    #[callee]
    pub fn cache_ctrl_ack(&mut self, ack: CacheCtrlAck) {
        self.q_ctrl_ack.push(ack);
    }

    #[callee]
    pub fn wb_fault(&mut self, ev: WBFaultEvent) {
        self.q_wb_fault.push(ev);
    }

    #[callee(rdy = self.st_ic_mem_count + self.q_ic_mem_resp.len() < BRIDGE_Q)]
    pub fn pl2_ic_mem_resp_in(&mut self, resp: ICacheMemResp) {
        self.q_ic_mem_resp.push(resp);
    }

    #[callee(rdy = self.st_ic_pf_count + self.q_ic_pf.len() < BRIDGE_Q)]
    pub fn pl2_ic_prefetch_push_in(&mut self, push: IcPrefetchPush) {
        self.q_ic_pf.push(push);
    }

    #[callee(rdy = self.st_mmu_resp_count + self.q_mmu_resp.len() < BRIDGE_Q)]
    pub fn pl2_mmu_resp_in(&mut self, resp: MMUPL2Resp) {
        self.q_mmu_resp.push(resp);
    }

    #[callee(rdy = self.st_ad_resp_count + self.q_ad_resp.len() < BRIDGE_Q)]
    pub fn pl2_ad_resp_in(&mut self, resp: MMUADResp) {
        self.q_ad_resp.push(resp);
    }

    #[callee(rdy = self.st_snoop_req_count + self.q_snoop_req.len() < BRIDGE_Q)]
    pub fn pl2_snoop_inv_req_in(&mut self, req: SnoopInvReq) {
        self.q_snoop_req.push(req);
    }

    #[callee(rdy = self.st_ic_inv_count + self.q_ic_inv.len() < BRIDGE_Q)]
    pub fn pl2_ic_inv_req_in(&mut self, req: IcInvReq) {
        self.q_ic_inv.push(req);
    }

    #[callee(rdy = self.st_snoop_ack_count + self.q_snoop_ack.len() < BRIDGE_Q)]
    pub fn l1d_snoop_ack_in(&mut self, ack: SnoopInvAck) {
        self.q_snoop_ack.push(ack);
    }

    #[callee(rdy = self.st_ic_ack_count + self.q_ic_ack.len() < BRIDGE_Q)]
    pub fn ic_inv_ack_in(&mut self, ack: IcInvAck) {
        self.q_ic_ack.push(ack);
    }

    /// LSQ async fault record intake (spec 3.8): always ready,
    /// emission is never back-pressured by the recorder.
    #[callee]
    pub fn lsq_async_fault_in(&mut self, ev: PsqAsyncFaultOut) {
        self.q_afault_lsq.push(ev);
    }

    /// PL2 async fault intake (PL2 spec 3.9): always ready.
    /// Converted to the unified record form; `tid` carries the
    /// all-ones hart sentinel PL2 already stamps (`hart`), `priv`
    /// is M (platform level), type encoding already matches.
    #[callee]
    pub fn pl2_async_fault_in(&mut self, ev: AsyncFault) {
        self.q_afault_pl2.push(PsqAsyncFaultOut {
            valid: true,
            tid: ev.hart,
            fault_type: ev.kind,
            addr: ev.line_addr,
            priv_mode: ev.priv_mode,
        });
    }

    /// Undrained-store probe (freshness): cacheable store bytes
    /// still queued in the bridge ring or this cycle's intake,
    /// oldest first. PL2 overlays these youngest, after the L1D
    /// Sbuffer probe. NC/IO, exclusive and maintenance stores do
    /// not ride the probe: they order through PL2 itself.
    #[callee]
    pub fn undrained_probe(&self, line_addr: u64) -> UndrainedProbeResp {
        let la = line_addr & !(CACHE_BLK_SIZE as u64 - 1);
        let mut data = CACHE_LINE_ZERO;
        let mut cover = 0u64;
        let total = self.st_st_req_count + self.q_st_req.len();
        let mut k = 0usize;
        while k < total {
            let st = if k < self.st_st_req_count {
                self.st_st_req[(self.st_st_req_head + k) % BRIDGE_Q]
            } else {
                self.q_st_req[k - self.st_st_req_count]
            };
            k += 1;
            if st.memory_type == MEM_TYPE_CACHEABLE
                && !st.excl
                && (st.cbo_type == CBO_NONE || st.cbo_type == CBO_ZERO)
                && (st.phys_addr & !(CACHE_BLK_SIZE as u64 - 1)) == la
            {
            if st.use_bank_map {
                let mut n = 0usize;
                while n < 16 {
                    if st.bank_map[n].present {
                        let off = n + 16 * (st.bank_map[n].bankaddr as usize);
                        if off < CACHE_BLK_SIZE {
                            data[off] = if st.cbo_type == CBO_ZERO {
                                0
                            } else {
                                st.beat_data[n]
                            };
                            cover |= 1u64 << off;
                        }
                    }
                    n += 1;
                }
            } else if st.cbo_type == CBO_ZERO && (st.size as usize) >= CACHE_BLK_SIZE {
                data = CACHE_LINE_ZERO;
                cover = u64::MAX;
            } else {
                let off = (st.phys_addr & (CACHE_BLK_SIZE as u64 - 1)) as usize;
                let sz = (st.size as usize).min(8);
                let mut i = 0usize;
                while i < sz && off + i < CACHE_BLK_SIZE {
                    data[off + i] = if st.cbo_type == CBO_ZERO {
                        0
                    } else {
                        ((st.data >> (i * 8)) & 0xFF) as u8
                    };
                    cover |= 1u64 << (off + i);
                    i += 1;
                }
            }
            }
        }
        UndrainedProbeResp { data, cover }
    }

    #[once]
    pub fn up_forward(&mut self) {
        let mut pops = BridgePopCounts {
            ic: 0,
            itlb: 0,
            dtrans_req: 0,
            dtrans: 0,
            st_req: 0,
            ld_req: 0,
            ld: 0,
            st_comp: 0,
            pl2_ld: 0,
            pl2_st: 0,
            refill: 0,
            release: 0,
            ic_mem: 0,
            ic_pf: 0,
            mmu_resp: 0,
            ad_resp: 0,
            afault: 0,
            snoop_req: 0,
            ic_inv: 0,
            snoop_ack: 0,
            ic_ack: 0,
        };

        if pops.ic < self.st_ic_count && self.fe_icache_resp.rdy() {
            let idx = self.st_ic_head.wrapping_add(pops.ic) % BRIDGE_Q;
            self.fe_icache_resp.call(self.st_ic_resp[idx]);
            pops.ic = pops.ic.wrapping_add(1);
            if MAX_FETCH_REQ_PER_CYCLE == 2
                && pops.ic < self.st_ic_count
                && self.fe_icache_resp2.rdy()
            {
                let idx = self.st_ic_head.wrapping_add(pops.ic) % BRIDGE_Q;
                self.fe_icache_resp2.call(self.st_ic_resp[idx]);
                pops.ic = pops.ic.wrapping_add(1);
            }
        }
        if pops.itlb < self.st_itlb_count && self.ic_itlb_resp.rdy() {
            let idx = self.st_itlb_head.wrapping_add(pops.itlb) % BRIDGE_Q;
            self.ic_itlb_resp.call(self.st_itlb_resp[idx]);
            pops.itlb = pops.itlb.wrapping_add(1);
            if pops.itlb < self.st_itlb_count && self.ic_itlb_resp2.rdy() {
                let idx = self.st_itlb_head.wrapping_add(pops.itlb) % BRIDGE_Q;
                self.ic_itlb_resp2.call(self.st_itlb_resp[idx]);
                pops.itlb = pops.itlb.wrapping_add(1);
            }
        }
        while pops.dtrans_req < self.st_dtrans_req_count && self.mmu_translate_req.rdy() {
            let idx = self.st_dtrans_req_head.wrapping_add(pops.dtrans_req) % BRIDGE_Q;
            self.mmu_translate_req.call(self.st_dtrans_req[idx]);
            pops.dtrans_req = pops.dtrans_req.wrapping_add(1);
        }
        while pops.st_req < self.st_st_req_count && self.l1d_store_pa_req.rdy() {
            let idx = self.st_st_req_head.wrapping_add(pops.st_req) % BRIDGE_Q;
            self.l1d_store_pa_req.call(self.st_st_req[idx]);
            pops.st_req = pops.st_req.wrapping_add(1);
        }
        while pops.st_req == self.st_st_req_count
            && pops.ld_req < self.st_ld_req_count
            && self.l1d_load_pa_req.rdy()
        {
            let idx = self.st_ld_req_head.wrapping_add(pops.ld_req) % BRIDGE_Q;
            self.l1d_load_pa_req.call(self.st_ld_req[idx]);
            pops.ld_req = pops.ld_req.wrapping_add(1);
        }
        while pops.dtrans < self.st_dtrans_count && self.lsq_translate_result.rdy() {
            let idx = self.st_dtrans_head.wrapping_add(pops.dtrans) % BRIDGE_Q;
            self.lsq_translate_result.call(self.st_dtrans_resp[idx]);
            pops.dtrans = pops.dtrans.wrapping_add(1);
        }
        while pops.ld < self.st_ld_count && self.lq_dcache_resp.rdy() {
            let idx = self.st_ld_head.wrapping_add(pops.ld) % BRIDGE_Q;
            self.lq_dcache_resp.call(self.st_ld_resp[idx]);
            pops.ld = pops.ld.wrapping_add(1);
        }
        while pops.st_comp < self.st_st_comp_count && self.sq_store_complete.rdy() {
            let idx = self.st_st_comp_head.wrapping_add(pops.st_comp) % BRIDGE_Q;
            self.sq_store_complete.call(self.st_st_comp[idx]);
            pops.st_comp = pops.st_comp.wrapping_add(1);
        }
        while pops.pl2_ld < self.st_pl2_ld_count && self.l1d_pl2_load_resp.rdy() {
            let idx = self.st_pl2_ld_head.wrapping_add(pops.pl2_ld) % BRIDGE_Q;
            self.l1d_pl2_load_resp.call(self.st_pl2_ld_resp[idx]);
            pops.pl2_ld = pops.pl2_ld.wrapping_add(1);
        }
        while pops.pl2_st < self.st_pl2_st_count && self.l1d_pl2_store_resp.rdy() {
            let idx = self.st_pl2_st_head.wrapping_add(pops.pl2_st) % BRIDGE_Q;
            self.l1d_pl2_store_resp.call(self.st_pl2_st_resp[idx]);
            pops.pl2_st = pops.pl2_st.wrapping_add(1);
        }
        while pops.refill < self.st_refill_count && self.l1d_refill_push.rdy() {
            let idx = self.st_refill_head.wrapping_add(pops.refill) % BRIDGE_Q;
            self.l1d_refill_push.call(self.st_refill[idx]);
            pops.refill = pops.refill.wrapping_add(1);
        }
        while pops.release < self.st_release_count && self.lsq_snoop_inv.rdy() {
            let idx = self.st_release_head.wrapping_add(pops.release) % BRIDGE_Q;
            let ev = self.st_release[idx];
            // An external-invalidation event completes only when
            // the LSQ accepts it: hold the entry until the
            // acceptance can return to CacheCtrl in the same
            // transfer (PL2 spec 5.4).
            if ev.snoop_id != RELEASE_ID_NONE && !self.release_ack_out.rdy() {
                break;
            }
            self.lsq_snoop_inv
                .call(EvictNotify { line_addr: ev.line_addr });
            if ev.snoop_id != RELEASE_ID_NONE {
                self.release_ack_out.call(ReleaseAck {
                    snoop_id: ev.snoop_id,
                });
            }
            pops.release = pops.release.wrapping_add(1);
        }

        while pops.ic_mem < self.st_ic_mem_count && self.ic_mem_resp_out.rdy() {
            let idx = self.st_ic_mem_head.wrapping_add(pops.ic_mem) % BRIDGE_Q;
            self.ic_mem_resp_out.call(self.st_ic_mem_resp[idx]);
            pops.ic_mem = pops.ic_mem.wrapping_add(1);
        }
        while pops.ic_pf < self.st_ic_pf_count && self.ic_pf_push_out.rdy() {
            let idx = self.st_ic_pf_head.wrapping_add(pops.ic_pf) % BRIDGE_Q;
            self.ic_pf_push_out.call(self.st_ic_pf[idx]);
            pops.ic_pf = pops.ic_pf.wrapping_add(1);
        }
        while pops.mmu_resp < self.st_mmu_resp_count && self.mmu_pl2_resp_out.rdy() {
            let idx = self.st_mmu_resp_head.wrapping_add(pops.mmu_resp) % BRIDGE_Q;
            self.mmu_pl2_resp_out.call(self.st_mmu_resp[idx]);
            pops.mmu_resp = pops.mmu_resp.wrapping_add(1);
        }
        while pops.ad_resp < self.st_ad_resp_count && self.mmu_ad_resp_out.rdy() {
            let idx = self.st_ad_resp_head.wrapping_add(pops.ad_resp) % BRIDGE_Q;
            self.mmu_ad_resp_out.call(self.st_ad_resp[idx]);
            pops.ad_resp = pops.ad_resp.wrapping_add(1);
        }
        // Recorder is always ready: the shared ring drains fully.
        while pops.afault < self.st_afault_count && self.async_fault_record_out.rdy() {
            let idx = self.st_afault_head.wrapping_add(pops.afault) % BRIDGE_Q;
            self.async_fault_record_out.call(self.st_afault[idx]);
            pops.afault = pops.afault.wrapping_add(1);
        }

        // Back-invalidation requests order behind older L1
        // publications still in the bridge: a refill / ICache
        // fill or prefetch push accepted before the snoop must
        // install first and then be invalidated, never land
        // after the acknowledgment (PL2 spec 2.4).
        if pops.refill == self.st_refill_count && self.q_refill.len() == 0 {
            while pops.snoop_req < self.st_snoop_req_count && self.l1d_snoop_inv_req_out.rdy() {
                let idx = self.st_snoop_req_head.wrapping_add(pops.snoop_req) % BRIDGE_Q;
                self.l1d_snoop_inv_req_out.call(self.st_snoop_req[idx]);
                pops.snoop_req = pops.snoop_req.wrapping_add(1);
            }
        }
        if pops.ic_mem == self.st_ic_mem_count
            && pops.ic_pf == self.st_ic_pf_count
            && self.q_ic_mem_resp.len() == 0
            && self.q_ic_pf.len() == 0
        {
            while pops.ic_inv < self.st_ic_inv_count && self.ic_inv_req_out.rdy() {
                let idx = self.st_ic_inv_head.wrapping_add(pops.ic_inv) % BRIDGE_Q;
                self.ic_inv_req_out.call(self.st_ic_inv[idx]);
                pops.ic_inv = pops.ic_inv.wrapping_add(1);
            }
        }
        while pops.snoop_ack < self.st_snoop_ack_count && self.pl2_snoop_ack_out.rdy() {
            let idx = self.st_snoop_ack_head.wrapping_add(pops.snoop_ack) % BRIDGE_Q;
            self.pl2_snoop_ack_out.call(self.st_snoop_ack[idx]);
            pops.snoop_ack = pops.snoop_ack.wrapping_add(1);
        }
        while pops.ic_ack < self.st_ic_ack_count && self.pl2_ic_ack_out.rdy() {
            let idx = self.st_ic_ack_head.wrapping_add(pops.ic_ack) % BRIDGE_Q;
            self.pl2_ic_ack_out.call(self.st_ic_ack[idx]);
            pops.ic_ack = pops.ic_ack.wrapping_add(1);
        }

        self.next_pops.set(pops);
    }

    #[commit]
    pub fn commit(&mut self) {
        let pops = self.next_pops.try_consume().unwrap_or(BridgePopCounts {
            ic: 0,
            itlb: 0,
            dtrans_req: 0,
            dtrans: 0,
            st_req: 0,
            ld_req: 0,
            ld: 0,
            st_comp: 0,
            pl2_ld: 0,
            pl2_st: 0,
            refill: 0,
            release: 0,
            ic_mem: 0,
            ic_pf: 0,
            mmu_resp: 0,
            ad_resp: 0,
            afault: 0,
            snoop_req: 0,
            ic_inv: 0,
            snoop_ack: 0,
            ic_ack: 0,
        });

        // 1. Pop forwarded items from ring FIFOs (O(1) head advance, no compaction).
        if pops.ic > 0 {
            self.st_ic_head = self.st_ic_head.wrapping_add(pops.ic) % BRIDGE_Q;
            self.st_ic_count = self.st_ic_count.wrapping_sub(pops.ic);
        }
        for m in self.q_ic_resp.drain() {
            if self.st_ic_count < BRIDGE_Q {
                let tail = self.st_ic_head.wrapping_add(self.st_ic_count) % BRIDGE_Q;
                self.st_ic_resp[tail] = m;
                self.st_ic_count = self.st_ic_count.wrapping_add(1);
            }
        }

        if pops.itlb > 0 {
            self.st_itlb_head = self.st_itlb_head.wrapping_add(pops.itlb) % BRIDGE_Q;
            self.st_itlb_count = self.st_itlb_count.wrapping_sub(pops.itlb);
        }
        for m in self.q_itlb_resp.drain() {
            if self.st_itlb_count < BRIDGE_Q {
                let tail = self.st_itlb_head.wrapping_add(self.st_itlb_count) % BRIDGE_Q;
                self.st_itlb_resp[tail] = m;
                self.st_itlb_count = self.st_itlb_count.wrapping_add(1);
            }
        }

        if pops.dtrans_req > 0 {
            self.st_dtrans_req_head = self.st_dtrans_req_head.wrapping_add(pops.dtrans_req) % BRIDGE_Q;
            self.st_dtrans_req_count = self.st_dtrans_req_count.wrapping_sub(pops.dtrans_req);
        }
        for m in self.q_dtrans_req.drain() {
            if self.st_dtrans_req_count < BRIDGE_Q {
                let tail = self.st_dtrans_req_head.wrapping_add(self.st_dtrans_req_count) % BRIDGE_Q;
                self.st_dtrans_req[tail] = m;
                self.st_dtrans_req_count = self.st_dtrans_req_count.wrapping_add(1);
            }
        }

        if pops.st_req > 0 {
            self.st_st_req_head = self.st_st_req_head.wrapping_add(pops.st_req) % BRIDGE_Q;
            self.st_st_req_count = self.st_st_req_count.wrapping_sub(pops.st_req);
        }
        for m in self.q_st_req.drain() {
            if self.st_st_req_count < BRIDGE_Q {
                let tail = self.st_st_req_head.wrapping_add(self.st_st_req_count) % BRIDGE_Q;
                self.st_st_req[tail] = m;
                self.st_st_req_count = self.st_st_req_count.wrapping_add(1);
            }
        }

        if pops.ld_req > 0 {
            self.st_ld_req_head = self.st_ld_req_head.wrapping_add(pops.ld_req) % BRIDGE_Q;
            self.st_ld_req_count = self.st_ld_req_count.wrapping_sub(pops.ld_req);
        }
        for m in self.q_ld_req.drain() {
            if self.st_ld_req_count < BRIDGE_Q {
                let tail = self.st_ld_req_head.wrapping_add(self.st_ld_req_count) % BRIDGE_Q;
                self.st_ld_req[tail] = m;
                self.st_ld_req_count = self.st_ld_req_count.wrapping_add(1);
            }
        }

        if pops.dtrans > 0 {
            self.st_dtrans_head = self.st_dtrans_head.wrapping_add(pops.dtrans) % BRIDGE_Q;
            self.st_dtrans_count = self.st_dtrans_count.wrapping_sub(pops.dtrans);
        }
        for m in self.q_dtrans_resp.drain() {
            if self.st_dtrans_count < BRIDGE_Q {
                let tail = self.st_dtrans_head.wrapping_add(self.st_dtrans_count) % BRIDGE_Q;
                self.st_dtrans_resp[tail] = m;
                self.st_dtrans_count = self.st_dtrans_count.wrapping_add(1);
            }
        }

        if pops.ld > 0 {
            self.st_ld_head = self.st_ld_head.wrapping_add(pops.ld) % BRIDGE_Q;
            self.st_ld_count = self.st_ld_count.wrapping_sub(pops.ld);
        }
        for m in self.q_ld_resp.drain() {
            if self.st_ld_count < BRIDGE_Q {
                let tail = self.st_ld_head.wrapping_add(self.st_ld_count) % BRIDGE_Q;
                self.st_ld_resp[tail] = m;
                self.st_ld_count = self.st_ld_count.wrapping_add(1);
            }
        }

        if pops.st_comp > 0 {
            self.st_st_comp_head = self.st_st_comp_head.wrapping_add(pops.st_comp) % BRIDGE_Q;
            self.st_st_comp_count = self.st_st_comp_count.wrapping_sub(pops.st_comp);
        }
        for r in self.q_st_resp.drain() {
            if !r.is_frag1 && self.st_st_comp_count < BRIDGE_Q {
                let tail = self.st_st_comp_head.wrapping_add(self.st_st_comp_count) % BRIDGE_Q;
                self.st_st_comp[tail] = SQStoreCompleteReq {
                    tid: 0,
                    idx: r.idx,
                    fault: r.fault,
                };
                self.st_st_comp_count = self.st_st_comp_count.wrapping_add(1);
            }
        }

        if pops.pl2_ld > 0 {
            self.st_pl2_ld_head = self.st_pl2_ld_head.wrapping_add(pops.pl2_ld) % BRIDGE_Q;
            self.st_pl2_ld_count = self.st_pl2_ld_count.wrapping_sub(pops.pl2_ld);
        }
        for m in self.q_pl2_ld_resp.drain() {
            if self.st_pl2_ld_count < BRIDGE_Q {
                let tail = self.st_pl2_ld_head.wrapping_add(self.st_pl2_ld_count) % BRIDGE_Q;
                self.st_pl2_ld_resp[tail] = m;
                self.st_pl2_ld_count = self.st_pl2_ld_count.wrapping_add(1);
            }
        }

        if pops.pl2_st > 0 {
            self.st_pl2_st_head = self.st_pl2_st_head.wrapping_add(pops.pl2_st) % BRIDGE_Q;
            self.st_pl2_st_count = self.st_pl2_st_count.wrapping_sub(pops.pl2_st);
        }
        for m in self.q_pl2_st_resp.drain() {
            if self.st_pl2_st_count < BRIDGE_Q {
                let tail = self.st_pl2_st_head.wrapping_add(self.st_pl2_st_count) % BRIDGE_Q;
                self.st_pl2_st_resp[tail] = m;
                self.st_pl2_st_count = self.st_pl2_st_count.wrapping_add(1);
            }
        }

        if pops.refill > 0 {
            self.st_refill_head = self.st_refill_head.wrapping_add(pops.refill) % BRIDGE_Q;
            self.st_refill_count = self.st_refill_count.wrapping_sub(pops.refill);
        }
        for m in self.q_refill.drain() {
            if self.st_refill_count < BRIDGE_Q {
                let tail = self.st_refill_head.wrapping_add(self.st_refill_count) % BRIDGE_Q;
                self.st_refill[tail] = m;
                self.st_refill_count = self.st_refill_count.wrapping_add(1);
            }
        }

        for _ in self.q_flush_ack.drain() {
            probe!(self.state_flush_acks += 1);
        }
        for _ in self.q_va_probe.drain() {}
        for _ in self.q_paired_status.drain() {}
        for _ in self.q_paired_resp.drain() {}

        if pops.release > 0 {
            self.st_release_head = self.st_release_head.wrapping_add(pops.release) % BRIDGE_Q;
            self.st_release_count = self.st_release_count.wrapping_sub(pops.release);
        }
        for ev in self.q_release.drain() {
            probe!(self.state_release_count += 1);
            if self.st_release_count < BRIDGE_Q {
                let tail = self.st_release_head.wrapping_add(self.st_release_count) % BRIDGE_Q;
                self.st_release[tail] = ev;
                self.st_release_count = self.st_release_count.wrapping_add(1);
            }
        }
        if pops.snoop_req > 0 {
            self.st_snoop_req_head =
                self.st_snoop_req_head.wrapping_add(pops.snoop_req) % BRIDGE_Q;
            self.st_snoop_req_count = self.st_snoop_req_count.wrapping_sub(pops.snoop_req);
        }
        for m in self.q_snoop_req.drain() {
            if self.st_snoop_req_count < BRIDGE_Q {
                let tail =
                    self.st_snoop_req_head.wrapping_add(self.st_snoop_req_count) % BRIDGE_Q;
                self.st_snoop_req[tail] = m;
                self.st_snoop_req_count = self.st_snoop_req_count.wrapping_add(1);
            }
        }
        if pops.ic_inv > 0 {
            self.st_ic_inv_head = self.st_ic_inv_head.wrapping_add(pops.ic_inv) % BRIDGE_Q;
            self.st_ic_inv_count = self.st_ic_inv_count.wrapping_sub(pops.ic_inv);
        }
        for m in self.q_ic_inv.drain() {
            if self.st_ic_inv_count < BRIDGE_Q {
                let tail = self.st_ic_inv_head.wrapping_add(self.st_ic_inv_count) % BRIDGE_Q;
                self.st_ic_inv[tail] = m;
                self.st_ic_inv_count = self.st_ic_inv_count.wrapping_add(1);
            }
        }
        if pops.snoop_ack > 0 {
            self.st_snoop_ack_head =
                self.st_snoop_ack_head.wrapping_add(pops.snoop_ack) % BRIDGE_Q;
            self.st_snoop_ack_count = self.st_snoop_ack_count.wrapping_sub(pops.snoop_ack);
        }
        for m in self.q_snoop_ack.drain() {
            if self.st_snoop_ack_count < BRIDGE_Q {
                let tail =
                    self.st_snoop_ack_head.wrapping_add(self.st_snoop_ack_count) % BRIDGE_Q;
                self.st_snoop_ack[tail] = m;
                self.st_snoop_ack_count = self.st_snoop_ack_count.wrapping_add(1);
            }
        }
        if pops.ic_ack > 0 {
            self.st_ic_ack_head = self.st_ic_ack_head.wrapping_add(pops.ic_ack) % BRIDGE_Q;
            self.st_ic_ack_count = self.st_ic_ack_count.wrapping_sub(pops.ic_ack);
        }
        for m in self.q_ic_ack.drain() {
            if self.st_ic_ack_count < BRIDGE_Q {
                let tail = self.st_ic_ack_head.wrapping_add(self.st_ic_ack_count) % BRIDGE_Q;
                self.st_ic_ack[tail] = m;
                self.st_ic_ack_count = self.st_ic_ack_count.wrapping_add(1);
            }
        }
        for _ in self.q_ctrl_ack.drain() {
            probe!(self.state_ctrl_acks += 1);
        }
        for _ in self.q_wb_fault.drain() {
            probe!(self.state_wb_faults += 1);
        }

        if pops.ic_mem > 0 {
            self.st_ic_mem_head = self.st_ic_mem_head.wrapping_add(pops.ic_mem) % BRIDGE_Q;
            self.st_ic_mem_count = self.st_ic_mem_count.wrapping_sub(pops.ic_mem);
        }
        for m in self.q_ic_mem_resp.drain() {
            if self.st_ic_mem_count < BRIDGE_Q {
                let tail = self.st_ic_mem_head.wrapping_add(self.st_ic_mem_count) % BRIDGE_Q;
                self.st_ic_mem_resp[tail] = m;
                self.st_ic_mem_count = self.st_ic_mem_count.wrapping_add(1);
            }
        }

        if pops.ic_pf > 0 {
            self.st_ic_pf_head = self.st_ic_pf_head.wrapping_add(pops.ic_pf) % BRIDGE_Q;
            self.st_ic_pf_count = self.st_ic_pf_count.wrapping_sub(pops.ic_pf);
        }
        for m in self.q_ic_pf.drain() {
            if self.st_ic_pf_count < BRIDGE_Q {
                let tail = self.st_ic_pf_head.wrapping_add(self.st_ic_pf_count) % BRIDGE_Q;
                self.st_ic_pf[tail] = m;
                self.st_ic_pf_count = self.st_ic_pf_count.wrapping_add(1);
            }
        }

        if pops.mmu_resp > 0 {
            self.st_mmu_resp_head = self.st_mmu_resp_head.wrapping_add(pops.mmu_resp) % BRIDGE_Q;
            self.st_mmu_resp_count = self.st_mmu_resp_count.wrapping_sub(pops.mmu_resp);
        }
        for m in self.q_mmu_resp.drain() {
            if self.st_mmu_resp_count < BRIDGE_Q {
                let tail = self.st_mmu_resp_head.wrapping_add(self.st_mmu_resp_count) % BRIDGE_Q;
                self.st_mmu_resp[tail] = m;
                self.st_mmu_resp_count = self.st_mmu_resp_count.wrapping_add(1);
            }
        }

        if pops.ad_resp > 0 {
            self.st_ad_resp_head = self.st_ad_resp_head.wrapping_add(pops.ad_resp) % BRIDGE_Q;
            self.st_ad_resp_count = self.st_ad_resp_count.wrapping_sub(pops.ad_resp);
        }
        for m in self.q_ad_resp.drain() {
            if self.st_ad_resp_count < BRIDGE_Q {
                let tail = self.st_ad_resp_head.wrapping_add(self.st_ad_resp_count) % BRIDGE_Q;
                self.st_ad_resp[tail] = m;
                self.st_ad_resp_count = self.st_ad_resp_count.wrapping_add(1);
            }
        }

        if pops.afault > 0 {
            self.st_afault_head = self.st_afault_head.wrapping_add(pops.afault) % BRIDGE_Q;
            self.st_afault_count = self.st_afault_count.wrapping_sub(pops.afault);
        }
        // Both producers merge into the shared ring; simultaneous
        // LSQ + PL2 records in one cycle are both kept.
        for ev in self.q_afault_lsq.drain() {
            if self.st_afault_count < BRIDGE_Q {
                let tail = self.st_afault_head.wrapping_add(self.st_afault_count) % BRIDGE_Q;
                self.st_afault[tail] = ev;
                self.st_afault_count = self.st_afault_count.wrapping_add(1);
            } else {
                probe!(self.state_afault_overflow += 1);
            }
        }
        for ev in self.q_afault_pl2.drain() {
            if self.st_afault_count < BRIDGE_Q {
                let tail = self.st_afault_head.wrapping_add(self.st_afault_count) % BRIDGE_Q;
                self.st_afault[tail] = ev;
                self.st_afault_count = self.st_afault_count.wrapping_add(1);
            } else {
                probe!(self.state_afault_overflow += 1);
            }
        }
    }
}

/// Platform async-fault recorder (LSQ spec 3.8 return path):
/// always-ready intake, payload log of the first
/// `AFAULT_LOG_DEPTH` records, total count and log-overflow
/// probes. Recording capacity and overflow policy are the
/// recorder's business per spec; overflow drops the payload,
/// never back-pressures a producer. The recorder raises the
/// platform external interrupt (`irq_out` level, mip.MEIP in the
/// composed CPU) while a record is unacknowledged; the handler
/// reads the log and pulses `irq_clear` to deassert. A record
/// arriving after the clear re-raises the line.
pub const AFAULT_LOG_DEPTH: usize = 16;

#[cl_component]
pub struct AsyncFaultRecorderCL {
    #[state(default = [PSQ_ASYNC_FAULT_EMPTY; AFAULT_LOG_DEPTH])]
    pub state_log: [PsqAsyncFaultOut; AFAULT_LOG_DEPTH],
    #[state(default = 0)]
    pub state_log_len: usize,
    #[probe(state, layer = "perf", default = 0)]
    pub state_count: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_overflow: ProbeState<u64>,
    /// Unacknowledged-record level driving `irq_out`.
    #[state(default = false)]
    pub state_irq_pending: bool,
    #[pending]
    q: PendingBatch<PsqAsyncFaultOut, 16>,
    #[pending]
    q_clear: PendingBatch<bool, 4>,
    /// External interrupt level to the core (tid, level).
    #[caller]
    pub irq_out: Caller<(usize, bool), ()>,
}

impl AsyncFaultRecorderCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl AsyncFaultRecorderCL {
    #[callee]
    pub fn record(&mut self, ev: PsqAsyncFaultOut) {
        self.q.push(ev);
    }

    /// Handler acknowledgment: deassert the interrupt level. The
    /// log itself is retained for readout.
    #[callee]
    pub fn irq_clear(&mut self) {
        self.q_clear.push(true);
    }

    #[once]
    pub fn up_irq(&mut self) {
        // Level output, re-driven every cycle so the core's MEIP
        // always reflects the unacknowledged state.
        if self.irq_out.rdy() {
            self.irq_out.call((0, self.state_irq_pending));
        }
    }

    #[commit]
    pub fn commit(&mut self) {
        for _ in self.q_clear.drain() {
            self.state_irq_pending = false;
        }
        for ev in self.q.drain() {
            probe!(self.state_count += 1);
            self.state_irq_pending = true;
            if self.state_log_len < AFAULT_LOG_DEPTH {
                self.state_log[self.state_log_len] = ev;
                self.state_log_len = self.state_log_len.wrapping_add(1);
            } else {
                probe!(self.state_overflow += 1);
            }
        }
    }
}

/// Platform prefetcher boundary (PL2 spec 1.4): the composed CPU
/// has no internal prefetcher policy block, so IPF/DPF requests
/// enter here from the platform/testbench prefetcher, which owns
/// translation, permission and issue authority (spec 1.4: the
/// source supplies a translated, permitted, cacheable address).
/// Requests queue (IPF 8 / DPF 16, spec 7.2 depths) and forward to
/// PL2 one per class per cycle; an IPF request for the ICache
/// destination is stamped with the ICache's current flush epoch
/// at forward time (spec 1.3). Feedback returns to the source
/// here and is logged/counted; a full feedback log drops the
/// sample, never demand traffic (spec 1.4).
///
/// `ENABLE` (default `true`) is the elaboration-time inclusion
/// switch, threaded from `O3Cpu`'s `PREFETCH_PORT`. When
/// `false` the port is not included: both request intakes are
/// never ready, nothing is queued or forwarded to PL2, and
/// feedback stays always-ready as a sink so PL2 never stalls
/// on it. The component and its bindings stay in place, so
/// the composed wiring is identical either way.
pub const PF_PORT_IPF_DEPTH: usize = 8;
pub const PF_PORT_DPF_DEPTH: usize = 16;
pub const PF_FB_LOG_DEPTH: usize = 16;

#[cl_component]
pub struct PrefetchPortCL<const ENABLE: bool = true> {
    #[state(default = [PrefetchReq { line_addr: 0, destination: 0, attributes: 0, source_id: 0, epoch: 0 }; PF_PORT_IPF_DEPTH])]
    st_ipf: [PrefetchReq; PF_PORT_IPF_DEPTH],
    #[state(default = 0)]
    st_ipf_head: usize,
    #[state(default = 0)]
    pub st_ipf_count: usize,
    #[state(default = [PrefetchReq { line_addr: 0, destination: 0, attributes: 0, source_id: 0, epoch: 0 }; PF_PORT_DPF_DEPTH])]
    st_dpf: [PrefetchReq; PF_PORT_DPF_DEPTH],
    #[state(default = 0)]
    st_dpf_head: usize,
    #[state(default = 0)]
    pub st_dpf_count: usize,
    #[state(default = [PrefetchFeedback { source_id: 0, event: 0 }; PF_FB_LOG_DEPTH])]
    pub state_ipf_fb_log: [PrefetchFeedback; PF_FB_LOG_DEPTH],
    #[state(default = 0)]
    pub state_ipf_fb_len: usize,
    #[state(default = [PrefetchFeedback { source_id: 0, event: 0 }; PF_FB_LOG_DEPTH])]
    pub state_dpf_fb_log: [PrefetchFeedback; PF_FB_LOG_DEPTH],
    #[state(default = 0)]
    pub state_dpf_fb_len: usize,
    #[probe(state, layer = "perf", default = 0)]
    pub state_ipf_sent: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_dpf_sent: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub state_fb_overflow: ProbeState<u64>,

    #[pending]
    q_ipf: PendingBatch<PrefetchReq, 4>,
    #[pending]
    q_dpf: PendingBatch<PrefetchReq, 4>,
    #[pending]
    q_ipf_fb: PendingBatch<PrefetchFeedback, 4>,
    #[pending]
    q_dpf_fb: PendingBatch<PrefetchFeedback, 4>,
    #[pending]
    next_pops: Pending<(usize, usize)>,

    #[caller]
    pub ipf_req_out: Caller<PrefetchReq, ()>,
    #[caller]
    pub dpf_req_out: Caller<PrefetchReq, ()>,
    /// ICache flush-epoch query for IPF stamping (spec 1.3).
    #[caller]
    pub ic_epoch_query: Caller<(), u64>,
}

impl<const ENABLE: bool> PrefetchPortCL<ENABLE> {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl<const ENABLE: bool> PrefetchPortCL<ENABLE> {
    #[callee(rdy = ENABLE && self.st_ipf_count + self.q_ipf.len() < PF_PORT_IPF_DEPTH)]
    pub fn ipf_req_in(&mut self, req: PrefetchReq) {
        self.q_ipf.push(req);
    }

    #[callee(rdy = ENABLE && self.st_dpf_count + self.q_dpf.len() < PF_PORT_DPF_DEPTH)]
    pub fn dpf_req_in(&mut self, req: PrefetchReq) {
        self.q_dpf.push(req);
    }

    #[callee]
    pub fn ipf_feedback_in(&mut self, fb: PrefetchFeedback) {
        self.q_ipf_fb.push(fb);
    }

    #[callee]
    pub fn dpf_feedback_in(&mut self, fb: PrefetchFeedback) {
        self.q_dpf_fb.push(fb);
    }

    #[once]
    pub fn up_forward(&mut self) {
        let mut pops = (0usize, 0usize);
        if ENABLE && self.st_ipf_count > 0 && self.ipf_req_out.rdy() {
            let mut req = self.st_ipf[self.st_ipf_head];
            if req.destination == PF_DEST_ICACHE {
                if let Some(epoch) = self.ic_epoch_query.try_call(()) {
                    req.epoch = epoch;
                }
            }
            self.ipf_req_out.call(req);
            pops.0 = 1;
        }
        if ENABLE && self.st_dpf_count > 0 && self.dpf_req_out.rdy() {
            let req = self.st_dpf[self.st_dpf_head];
            self.dpf_req_out.call(req);
            pops.1 = 1;
        }
        self.next_pops.set(pops);
    }

    #[commit]
    pub fn commit(&mut self) {
        let pops = self.next_pops.try_consume().unwrap_or((0, 0));
        if pops.0 > 0 {
            probe!(self.state_ipf_sent += 1);
            self.st_ipf_head = (self.st_ipf_head + 1) % PF_PORT_IPF_DEPTH;
            self.st_ipf_count -= 1;
        }
        for req in self.q_ipf.drain() {
            if ENABLE && self.st_ipf_count < PF_PORT_IPF_DEPTH {
                let tail = (self.st_ipf_head + self.st_ipf_count) % PF_PORT_IPF_DEPTH;
                self.st_ipf[tail] = req;
                self.st_ipf_count += 1;
            }
        }
        if pops.1 > 0 {
            probe!(self.state_dpf_sent += 1);
            self.st_dpf_head = (self.st_dpf_head + 1) % PF_PORT_DPF_DEPTH;
            self.st_dpf_count -= 1;
        }
        for req in self.q_dpf.drain() {
            if ENABLE && self.st_dpf_count < PF_PORT_DPF_DEPTH {
                let tail = (self.st_dpf_head + self.st_dpf_count) % PF_PORT_DPF_DEPTH;
                self.st_dpf[tail] = req;
                self.st_dpf_count += 1;
            }
        }
        for fb in self.q_ipf_fb.drain() {
            if self.state_ipf_fb_len < PF_FB_LOG_DEPTH {
                self.state_ipf_fb_log[self.state_ipf_fb_len] = fb;
                self.state_ipf_fb_len += 1;
            } else {
                probe!(self.state_fb_overflow += 1);
            }
        }
        for fb in self.q_dpf_fb.drain() {
            if self.state_dpf_fb_len < PF_FB_LOG_DEPTH {
                self.state_dpf_fb_log[self.state_dpf_fb_len] = fb;
                self.state_dpf_fb_len += 1;
            } else {
                probe!(self.state_fb_overflow += 1);
            }
        }
    }
}


/// External snoop boundary (PL2 spec 5.3): the internal seam
/// the CHI RN-F adapter drives. Request intake forwards to PL2
/// with backpressure; the completion is always accepted, counted
/// and retained as the last response for the adapter/testbench.
/// CHI flit decode/encode and forward-target data remain the
/// adapter residue.
#[cl_component]
pub struct SnoopPortCL {
    #[state(default = 0)]
    pub state_resp_count: u64,
    #[state(default = EXT_SNOOP_RESP_EMPTY)]
    pub state_last_resp: ExtSnoopResp,
    #[pending(vis = bypass)]
    pending_req: Pending<ExtSnoopReq>,
    #[pending]
    q_resp: PendingBatch<ExtSnoopResp, 8>,
    #[pending]
    next_req_pop: Pending<bool>,
    #[caller]
    pub ext_snoop_req_out: Caller<ExtSnoopReq, ()>,
}

impl SnoopPortCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl SnoopPortCL {
    #[callee(rdy = !self.pending_req.valid())]
    pub fn ext_snoop_req_in(&mut self, req: ExtSnoopReq) {
        self.pending_req.set(req);
    }
    #[callee]
    pub fn ext_snoop_resp_in(&mut self, resp: ExtSnoopResp) {
        self.q_resp.push(resp);
    }
    #[once]
    pub fn up_forward(&mut self) {
        if self.pending_req.valid() && self.ext_snoop_req_out.rdy() {
            let req = self.pending_req.peek();
            self.ext_snoop_req_out.call(req);
            self.next_req_pop.set(true);
        }
    }
    #[commit]
    pub fn commit(&mut self) {
        if let Some(pop) = self.next_req_pop.try_consume() {
            if pop {
                let _ = self.pending_req.try_consume();
            }
        }
        for resp in self.q_resp.drain() {
            self.state_resp_count = self.state_resp_count.wrapping_add(1);
            self.state_last_resp = resp;
        }
    }
}

/// Composed full-system O3 CPU (`O3Core` [35] + `ICacheV2CL` +
/// `MMUCL` + `L1DCacheCL` + `PL2CacheCL` + `CacheCtrlCL` +
/// `O3CpuBridgeCL` + residual service sink + async-fault recorder).
/// `PREFETCH_PORT` (default `true`, last so existing positional
/// instantiations are unchanged) includes or excludes the
/// platform prefetch port; see `PrefetchPortCL`.
pub struct O3Cpu<
    const NT: usize = 1,
    const ROB_SZ: usize = 32,
    const LQ_SZ: usize = 16,
    const SQ_SZ: usize = 16,
    const L2_ENABLE: bool = false,
    const LATENCY: usize = 2,
    const L1_CPRED: u8 = CPRED_GSHARE,
    const L2_CPRED: u8 = CPRED_GSHARE,
    const PREFETCH_PORT: bool = true,
> {
    pub core: O3Core<NT, ROB_SZ, LQ_SZ, SQ_SZ, L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED>,
    pub icache: CompHandle<ICacheV2CL<4, 2, CACHE_BLK_SIZE, 4, 8, 4, 36>>,
    pub mmu: CompHandle<MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7>>,
    pub l1d: CompHandle<
        L1DCacheCL<16, 4, DCACHE_READ_PORTS, RESPONSE_BUFFER_DEPTH, L1D_NUM_SBUF_LINES>,
    >,
    pub pl2: CompHandle<PL2CacheCL<32, 4, 8, 8, 4, 2, 8, DCACHE_READ_PORTS, L2_HIT_LAT, 32>>,
    pub cache_ctrl: CompHandle<CacheCtrlCL<8, CACHE_BLK_SIZE>>,
    pub bridge: CompHandle<O3CpuBridgeCL>,
    /// PL2 residual service boundary sink: order-cut completion
    /// is counted here until the LSQ order port is wired.
    /// ICache/MMU service responses route to their owners via the
    /// bridge; the ICache prefetch push installs in the ICache.
    pub pl2_service_sink: CompHandle<PL2ServiceSinkCL>,
    /// Platform async-fault recorder (LSQ spec 3.8): LSQ and PL2
    /// records merge in the bridge ring and drain here; the
    /// recorder raises mip.MEIP while a record is unacknowledged.
    pub async_fault_recorder: CompHandle<AsyncFaultRecorderCL>,
    /// Platform prefetcher boundary (PL2 spec 1.4): IPF/DPF
    /// request intake and feedback log for the external source.
    /// Excluded when `PREFETCH_PORT` is `false`: intake is then
    /// never ready and nothing forwards to PL2.
    pub prefetch_port: CompHandle<PrefetchPortCL<PREFETCH_PORT>>,
    /// External TLBI barrier controller (MMU spec 3.6/4.14).
    /// Drive `tlbi_req` on this handle; completion reports land
    /// in `tlbi_complete_sink` until an external consumer binds.
    pub tlbi: CompHandle<TlbiControllerCL<NT>>,
    pub tlbi_complete_sink: CompHandle<TidSinkCL>,
    /// External snoop seam (PL2 spec 5.3): drive
    /// `ext_snoop_req_in`; completions land in the port log.
    pub snoop_port: CompHandle<SnoopPortCL>,
}

impl<
        const NT: usize,
        const ROB_SZ: usize,
        const LQ_SZ: usize,
        const SQ_SZ: usize,
        const L2_ENABLE: bool,
        const LATENCY: usize,
        const L1_CPRED: u8,
        const L2_CPRED: u8,
        const PREFETCH_PORT: bool,
    > O3Cpu<
        NT,
        ROB_SZ,
        LQ_SZ,
        SQ_SZ,
        L2_ENABLE,
        LATENCY,
        L1_CPRED,
        L2_CPRED,
        PREFETCH_PORT,
    >
{
    pub fn build(sim: &mut Sim, prefix: &str, trap_latency: usize, ipred_enabled: bool) -> Self {
        type IcT = ICacheV2CL<4, 2, CACHE_BLK_SIZE, 4, 8, 4, 36>;
        // Spec section 2 default geometry, in parameter order:
    // DTLBEntries 64, ITLBEntries 16, WalkCacheEntriesPerLevel 32,
    // L2Sets 256, L2Ways 8, NumWalkers 4, MissQueueDepth 8,
    // RespQueueDepth 16, DTLBWays 4, DTLBBanks 8, ITLBWays 4,
    // L2Banks 2, L2ReqPerCycle 2, DTLBPorts 7. The last two
    // parameters keep defaults: WalkCacheLookupsPerCycle 1, NT.
        type MmuT = MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7>;
        type L1dT =
            L1DCacheCL<16, 4, DCACHE_READ_PORTS, RESPONSE_BUFFER_DEPTH, L1D_NUM_SBUF_LINES>;
        type Pl2T = PL2CacheCL<32, 4, 8, 8, 4, 2, 8, DCACHE_READ_PORTS, L2_HIT_LAT, 32>;
        type CcT = CacheCtrlCL<8, CACHE_BLK_SIZE>;

        let core = O3Core::<NT, ROB_SZ, LQ_SZ, SQ_SZ, L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED>::build(
            sim,
            &format!("{prefix}_core"),
            trap_latency,
            ipred_enabled,
        );
        let icache = sim.add_named(&format!("{prefix}_icache"), IcT::construct());
        let mmu = sim.add_named(&format!("{prefix}_mmu"), MmuT::construct());
        let l1d = sim.add_named(&format!("{prefix}_l1d"), L1dT::construct());
        let pl2 = sim.add_named(&format!("{prefix}_pl2"), Pl2T::construct());
        let cache_ctrl = sim.add_named(&format!("{prefix}_cctrl"), CcT::construct());
        let bridge = sim.add_named(&format!("{prefix}_bridge"), O3CpuBridgeCL::construct());
        let pl2_service_sink =
            sim.add_named(&format!("{prefix}_pl2_service_sink"), PL2ServiceSinkCL::construct());
        let pl2_ack_sink =
            sim.add_named(&format!("{prefix}_pl2_ack_sink"), PL2AckSinkCL::construct());
        bind_pl2_service_sink_residual(&pl2, &pl2_service_sink, &pl2_ack_sink);
        let async_fault_recorder = sim.add_named(
            &format!("{prefix}_async_fault_recorder"),
            AsyncFaultRecorderCL::construct(),
        );
        let prefetch_port = sim.add_named(
            &format!("{prefix}_prefetch_port"),
            PrefetchPortCL::<PREFETCH_PORT>::construct(),
        );
        let tlbi = sim.add_named(
            &format!("{prefix}_tlbi"),
            TlbiControllerCL::<NT>::construct(),
        );
        let tlbi_complete_sink = sim.add_named(
            &format!("{prefix}_tlbi_complete"),
            TidSinkCL::construct(),
        );
        let snoop_port = sim.add_named(
            &format!("{prefix}_snoop_port"),
            SnoopPortCL::construct(),
        );

        // 1. Frontend Fetch -> ICacheV2CL -> MMUCL (forward requests); responses via Bridge.
        {
            let mut f = core.frontend.fetch.borrow_mut();
            bind(&mut f.icache_req, &icache, IcT::icache_from_fetch_ref());
            bind(&mut f.icache_flush, &icache, IcT::flush_req_ref());
        }
        {
            let mut ic = icache.borrow_mut();
            bind(
                &mut ic.icache_to_fetch,
                &bridge,
                O3CpuBridgeCL::icache_to_fetch_in_ref(),
            );
            bind(
                &mut ic.icache_to_fetch2,
                &bridge,
                O3CpuBridgeCL::icache_to_fetch_in2_ref(),
            );
            bind(&mut ic.itlb_req, &mmu, MmuT::itlb_req_ref());
            bind(&mut ic.itlb_req2, &mmu, MmuT::itlb_req2_ref());
            bind(&mut ic.mmu_fence, &mmu, MmuT::mmu_fence_ref());
            bind(
                &mut ic.flush_ack,
                &bridge,
                O3CpuBridgeCL::icache_flush_ack_ref(),
            );
            // ICache fill requests route to the PL2 service port.
            bind(&mut ic.mem_req, &pl2, Pl2T::ic_mem_req_ref());
            bind(
                &mut ic.ic_inv_ack,
                &bridge,
                O3CpuBridgeCL::ic_inv_ack_in_ref(),
            );
        }

        // 2. Commit & LSQ -> MMUCL (forward requests); responses via Bridge.
        bind(
            &mut core.iew.lsq.borrow_mut().translate_req,
            &bridge,
            O3CpuBridgeCL::lsq_translate_req_in_ref(),
        );
        {
            let mut m = mmu.borrow_mut();
            bind(
                &mut m.translate_result,
                &bridge,
                O3CpuBridgeCL::mmu_translate_result_in_ref(),
            );
            bind(
                &mut m.itlb_resp,
                &bridge,
                O3CpuBridgeCL::mmu_itlb_resp_in_ref(),
            );
            // Walker PTE reads and Svadu A/D CAS route to PL2.
            bind(&mut m.mmu_pl2_req, &pl2, Pl2T::mmu_pl2_req_ref());
            bind(&mut m.mmu_pl2_ad_write, &pl2, Pl2T::mmu_pl2_ad_write_ref());
            bind(
                &mut m.itlb_resp2,
                &bridge,
                O3CpuBridgeCL::mmu_itlb_resp_in_ref(),
            );
        }

        // 3. LSQ -> L1DCacheCL -> PL2CacheCL & CacheCtrlCL; responses via Bridge.
        bind(
            &mut core.iew.lsq.borrow_mut().dcache_load_req,
            &bridge,
            O3CpuBridgeCL::lsq_load_pa_req_in_ref(),
        );
        bind(
            &mut core.iew.lsq.borrow_mut().dcache_store_pa_req,
            &bridge,
            O3CpuBridgeCL::lsq_store_pa_req_in_ref(),
        );
        {
            let mut d = l1d.borrow_mut();
            bind(
                &mut d.lsq_dcache_va_probe_resp,
                &bridge,
                O3CpuBridgeCL::l1d_va_probe_resp_ref(),
            );
            bind(
                &mut d.lsq_dcache_load_resp,
                &bridge,
                O3CpuBridgeCL::l1d_load_resp_in_ref(),
            );
            // Paired status/echo route to the LSQ Parent router
            // (ADR-0005), not the bridge sink. The Parent paired
            // prologue/continuation bind to L1D below; joint
            // acceptance still refuses until the direct DTLB lane
            // (MMU slice, B63) replaces the never-ready sink, so
            // scalar loads keep the Parent direct-lane fallback.
            bind(
                &mut d.lsq_dcache_paired_status,
                &core.iew.lsq_v2.sub.parent,
                crate::cl::lsq_v2::parent::LsqV2ParentCL::<
                    { crate::cl::lsq_v2::config::PARITY_VLQ_SIZE },
                    { crate::cl::lsq_v2::config::PARITY_VSQ_SIZE },
                    { crate::cl::lsq_v2::config::PARITY_PSQ_SIZE },
                    { crate::cl::lsq_v2::config::PARITY_ORB_SIZE },
                    NT,
                >::paired_status_ref(),
            );
            bind(
                &mut d.lsq_dcache_paired_load_resp,
                &core.iew.lsq_v2.sub.parent,
                crate::cl::lsq_v2::parent::LsqV2ParentCL::<
                    { crate::cl::lsq_v2::config::PARITY_VLQ_SIZE },
                    { crate::cl::lsq_v2::config::PARITY_VSQ_SIZE },
                    { crate::cl::lsq_v2::config::PARITY_PSQ_SIZE },
                    { crate::cl::lsq_v2::config::PARITY_ORB_SIZE },
                    NT,
                >::paired_resp_ref(),
            );
            bind(
                &mut d.lsq_dcache_store_resp,
                &bridge,
                O3CpuBridgeCL::l1d_store_resp_ref(),
            );
            bind(&mut d.l1d_pl2_load_req, &pl2, Pl2T::l1d_pl2_load_req_ref());
            // Speculative PL2 demand (PL2 spec 1.1): C1 offer and
            // C3 resolution ride the paired pipeline directly.
            bind(&mut d.pl2_lookup, &pl2, Pl2T::pl2_lookup_ref());
            bind(&mut d.pl2_resolve, &pl2, Pl2T::pl2_resolve_ref());
            bind(
                &mut d.l1d_pl2_store_req,
                &pl2,
                Pl2T::l1d_pl2_store_req_ref(),
            );
            bind(
                &mut d.cache_ctrl_ack,
                &cache_ctrl,
                CcT::cache_ctrl_ack_l1d_ref(),
            );
            bind(&mut d.evict_notify, &cache_ctrl, CcT::evict_notify_ref());
            bind(
                &mut d.snoop_inv_ack,
                &bridge,
                O3CpuBridgeCL::l1d_snoop_ack_in_ref(),
            );
        }
        {
            let mut p = core.iew.lsq_v2.sub.parent.borrow_mut();
            bind(
                &mut p.ext_paired_prologue,
                &l1d,
                L1dT::lsq_dcache_paired_prologue_ref(),
            );
            bind(
                &mut p.ext_paired_continuation,
                &l1d,
                L1dT::lsq_dcache_paired_continuation_ref(),
            );
        }
        {
            let mut l2 = pl2.borrow_mut();
            bind(
                &mut l2.l1d_pl2_load_resp,
                &bridge,
                O3CpuBridgeCL::pl2_load_resp_in_ref(),
            );
            bind(
                &mut l2.l1d_pl2_store_resp,
                &bridge,
                O3CpuBridgeCL::pl2_store_resp_in_ref(),
            );
            bind(
                &mut l2.pl2_refill_push,
                &bridge,
                O3CpuBridgeCL::pl2_refill_push_in_ref(),
            );
            bind(
                &mut l2.cache_ctrl_ack,
                &cache_ctrl,
                CcT::cache_ctrl_ack_pl2_ref(),
            );
            // Service responses return via registered bridge FIFOs.
            bind(
                &mut l2.ic_mem_resp,
                &bridge,
                O3CpuBridgeCL::pl2_ic_mem_resp_in_ref(),
            );
            bind(
                &mut l2.mmu_pl2_resp,
                &bridge,
                O3CpuBridgeCL::pl2_mmu_resp_in_ref(),
            );
            bind(
                &mut l2.mmu_pl2_ad_resp,
                &bridge,
                O3CpuBridgeCL::pl2_ad_resp_in_ref(),
            );
            bind(
                &mut l2.async_fault,
                &bridge,
                O3CpuBridgeCL::pl2_async_fault_in_ref(),
            );
            // Prefetch delivery/feedback to their real consumers.
            bind(
                &mut l2.ic_prefetch_push,
                &bridge,
                O3CpuBridgeCL::pl2_ic_prefetch_push_in_ref(),
            );
            bind(
                &mut l2.ipf_feedback,
                &prefetch_port,
                PrefetchPortCL::<PREFETCH_PORT>::ipf_feedback_in_ref(),
            );
            bind(
                &mut l2.dpf_feedback,
                &prefetch_port,
                PrefetchPortCL::<PREFETCH_PORT>::dpf_feedback_in_ref(),
            );
            // Freshness probes: undrained L1D/bridge store bytes
            // overlay PL2 ICache/MMU/PTE service responses.
            bind(
                &mut l2.l1d_undrained_probe,
                &l1d,
                L1dT::undrained_probe_ref(),
            );
            bind(
                &mut l2.bridge_undrained_probe,
                &bridge,
                O3CpuBridgeCL::undrained_probe_ref(),
            );
            // Snoop/back-invalidation (PL2 spec 5.3/5.4): requests
            // and acknowledgments cross registered bridge queues;
            // the release event routes through CacheCtrl to the
            // LSQ, the external completion to the snoop port.
            bind(
                &mut l2.snoop_inv_req,
                &bridge,
                O3CpuBridgeCL::pl2_snoop_inv_req_in_ref(),
            );
            bind(
                &mut l2.ic_inv_req,
                &bridge,
                O3CpuBridgeCL::pl2_ic_inv_req_in_ref(),
            );
            bind(
                &mut l2.release_event,
                &cache_ctrl,
                CcT::release_event_ref(),
            );
            bind(
                &mut l2.ext_snoop_resp,
                &snoop_port,
                SnoopPortCL::ext_snoop_resp_in_ref(),
            );
        }
        bind(
            &mut snoop_port.borrow_mut().ext_snoop_req_out,
            &pl2,
            Pl2T::ext_snoop_req_ref(),
        );
        // Platform prefetcher source into PL2; IPF epoch stamping
        // reads the ICache flush epoch at forward time.
        {
            let mut pf = prefetch_port.borrow_mut();
            bind(&mut pf.ipf_req_out, &pl2, Pl2T::ipf_req_ref());
            bind(&mut pf.dpf_req_out, &pl2, Pl2T::dpf_req_ref());
            bind(
                &mut pf.ic_epoch_query,
                &icache,
                IcT::flush_epoch_query_ref(),
            );
        }
        // Recorder IRQ level into the core CSR file (mip.MEIP).
        bind(
            &mut async_fault_recorder.borrow_mut().irq_out,
            &core.iew.csr_file,
            CSRFile::<NT, NUM_PHYS_FFLAGS_REGS, WRITE_PORTS_FFLAGS>::ext_irq_in_ref(),
        );
        // LSQ async fault records (spec 3.8) into the shared ring.
        bind(
            &mut core.iew.lsq.borrow_mut().async_fault_record,
            &bridge,
            O3CpuBridgeCL::lsq_async_fault_in_ref(),
        );
        {
            let mut cc = cache_ctrl.borrow_mut();
            bind(
                &mut cc.release,
                &bridge,
                O3CpuBridgeCL::cache_ctrl_release_ref(),
            );
            bind(&mut cc.cache_ctrl_cmd_l1d, &l1d, L1dT::cache_ctrl_cmd_ref());
            bind(&mut cc.cache_ctrl_cmd_pl2, &pl2, Pl2T::cache_ctrl_cmd_ref());
            bind(
                &mut cc.cache_ctrl_ack,
                &bridge,
                O3CpuBridgeCL::cache_ctrl_ack_ref(),
            );
            bind(&mut cc.release_ack_out, &pl2, Pl2T::release_ack_ref());
        }

        // 4. Bridge outbound registered response channels & WriteBack fault sink.
        {
            let mut br = bridge.borrow_mut();
            bind(
                &mut br.fe_icache_resp,
                &core.frontend.bridge,
                FrontendBridgeCL::<NT>::icache_resp_ref(),
            );
            bind(
                &mut br.fe_icache_resp2,
                &core.frontend.bridge,
                FrontendBridgeCL::<NT>::icache_resp2_ref(),
            );
            bind(&mut br.ic_itlb_resp, &icache, IcT::itlb_resp_ref());
            bind(&mut br.ic_itlb_resp2, &icache, IcT::itlb_resp2_ref());
            bind(&mut br.mmu_translate_req, &mmu, MmuT::translate_req_ref());
            bind(
                &mut br.l1d_store_pa_req,
                &l1d,
                L1dT::lsq_dcache_store_pa_req_ref(),
            );
            bind(
                &mut br.l1d_load_pa_req,
                &l1d,
                L1dT::lsq_dcache_load_pa_req_ref(),
            );
            bind(
                &mut br.lsq_translate_result,
                &core.iew.lsq,
                LsqV2CoreBridgeCL::<CORE_LQ_SZ, CORE_SQ_SZ, NT>::translate_result_ref(),
            );
            bind(
                &mut br.lq_dcache_resp,
                &core.iew.lsq,
                LsqV2CoreBridgeCL::<CORE_LQ_SZ, CORE_SQ_SZ, NT>::dcache_load_resp_ref(),
            );
            bind(
                &mut br.sq_store_complete,
                &core.iew.lsq,
                LsqV2CoreBridgeCL::<CORE_LQ_SZ, CORE_SQ_SZ, NT>::dcache_store_complete_ref(),
            );
            bind(
                &mut br.lsq_snoop_inv,
                &core.iew.lsq,
                LsqV2CoreBridgeCL::<CORE_LQ_SZ, CORE_SQ_SZ, NT>::snoop_inv_ref(),
            );
            bind(
                &mut br.l1d_pl2_load_resp,
                &l1d,
                L1dT::l1d_pl2_load_resp_ref(),
            );
            bind(
                &mut br.l1d_pl2_store_resp,
                &l1d,
                L1dT::l1d_pl2_store_resp_ref(),
            );
            bind(&mut br.l1d_refill_push, &l1d, L1dT::pl2_refill_push_ref());
            bind(&mut br.ic_mem_resp_out, &icache, IcT::mem_resp_ref());
            bind(&mut br.ic_pf_push_out, &icache, IcT::ic_prefetch_push_ref());
            bind(&mut br.mmu_pl2_resp_out, &mmu, MmuT::mmu_pl2_resp_ref());
            bind(&mut br.mmu_ad_resp_out, &mmu, MmuT::mmu_pl2_ad_resp_ref());
            bind(
                &mut br.async_fault_record_out,
                &async_fault_recorder,
                AsyncFaultRecorderCL::record_ref(),
            );
            bind(
                &mut br.l1d_snoop_inv_req_out,
                &l1d,
                L1dT::snoop_inv_req_ref(),
            );
            bind(&mut br.ic_inv_req_out, &icache, IcT::ic_inv_req_ref());
            bind(
                &mut br.pl2_snoop_ack_out,
                &pl2,
                Pl2T::snoop_inv_ack_ref(),
            );
            bind(&mut br.pl2_ic_ack_out, &pl2, Pl2T::ic_inv_ack_ref());
            bind(
                &mut br.release_ack_out,
                &cache_ctrl,
                CcT::release_ack_in_ref(),
            );
        }
        bind(
            &mut core.iew.write_back.borrow_mut().wb_fault,
            &bridge,
            O3CpuBridgeCL::wb_fault_ref(),
        );

        // 5. External TLBI barrier: squash trigger to commit,
        // notice to the queue and the MMU sweep, sync reports
        // back from commit, queue, and MMU (spec 3.6/4.14).
        {
            use crate::cl::commit::CommitCL;
            let mut tc = tlbi.borrow_mut();
            bind(
                &mut tc.tlbi_squash,
                &core.control.commit,
                CommitCL::<COMMIT_WIDTH, NT, 32>::tlbi_squash_ref(),
            );
            bind(
                &mut tc.lsq_tlbi_inv,
                &core.iew.lsq,
                LsqV2CoreBridgeCL::<CORE_LQ_SZ, CORE_SQ_SZ, NT>::lsq_tlbi_inv_ref(),
            );
            bind(&mut tc.mmu_tlbi_inv, &mmu, MmuT::mmu_tlbi_inv_ref());
            bind(
                &mut tc.tlbi_complete,
                &tlbi_complete_sink,
                TidSinkCL::recv_ref(),
            );
        }
        bind(
            &mut core.control.commit.borrow_mut().tlbi_squash_done,
            &tlbi,
            TlbiControllerCL::<NT>::tlbi_squash_done_ref(),
        );
        bind(
            &mut core.iew.lsq.borrow_mut().lsq_tlbi_sync_comp,
            &tlbi,
            TlbiControllerCL::<NT>::lsq_tlbi_sync_comp_ref(),
        );
        bind(
            &mut mmu.borrow_mut().mmu_tlbi_sweep_done,
            &tlbi,
            TlbiControllerCL::<NT>::mmu_tlbi_sweep_done_ref(),
        );

        Self {
            core,
            icache,
            mmu,
            l1d,
            pl2,
            cache_ctrl,
            bridge,
            pl2_service_sink,
            async_fault_recorder,
            prefetch_port,
            tlbi,
            tlbi_complete_sink,
            snoop_port,
        }
    }
}
