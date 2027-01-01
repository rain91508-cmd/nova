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
//! through registered bridge FIFOs (+1 cycle). The sole external
//! memory interface is the CHI wire on `snoop_port`
//! (TXREQ/TXRSP/TXDAT out, RXSNP/RXRSP/RXDAT in): demand fill,
//! writeback and NC issue from PL2 through the wire adapter and
//! complete by owner identity; the legacy `pl2.pl2_mem_req` port
//! is unbound here and remains a standalone/TB form only. Plus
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
//! `SnoopPortCL`, the CHI wire boundary (RXSNP/RXRSP/RXDAT
//! in, TXREQ/TXRSP/TXDAT out, link credits; PL2 spec
//! 5.1-5.3). DVM participants are the real TLBI barrier,
//! ICache flush and BTB flush, merged with their local
//! sources in `DvmParticipantCL` with origin-tracked
//! completions (PL2 spec 5.3); the permission-upgrade grant
//! is the TXREQ CleanUnique completion through the same
//! wire port, echoing the identity-tagged seam
//! (`PermUpgradeReq` contract in `pl2_cache`), not the
//! standalone auto-grant sink. Demand miss/writeback/NC
//! likewise issue through the wire port by owner identity;
//! no legacy memory port leaves the composed CPU.

use crate::cl::bpred_unit_v2::{BPredUnitV2CL, CPRED_GSHARE};
use crate::cl::cache_ctrl::CacheCtrlCL;
use crate::cl::csr_file::CSRFile;
use crate::cl::direct_dtlb_lane::DirectDtlbLaneCL;
use crate::cl::frontend::FrontendBridgeCL;
use crate::cl::icache_v2::ICacheV2CL;
use crate::cl::l1dcache::{L1DCacheCL, L1D_NUM_SBUF_LINES};
use crate::cl::lsq_v2::core_adapter::{LsqV2CoreBridgeCL, CORE_LQ_SZ, CORE_SQ_SZ};
use crate::cl::lsq_v2::types::PMA_TABLE_PLATFORM;
use crate::cl::lsq_v2::psq::{PsqAsyncFaultOut, PSQ_ASYNC_FAULT_EMPTY};
use crate::cl::mmu::MMUCL;
use crate::cl::o3_core::O3Core;
use crate::cl::params::{
    MAX_WIDTH,
    BPU_GHR_WIDTH, CACHE_BLK_SIZE, COMMIT_WIDTH, DCACHE_READ_PORTS, L2_HIT_LAT,
    FETCH_PDB_ENTRIES, FETCH_QUEUE_DEPTH, FTQ_ENTRIES, ICACHE_BANK_SETS, ICACHE_NUM_BANKS,
    ICACHE_RESP_DEPTH, ICACHE_TWB_SIZE, MAX_BPU_HISTORY_DEPTH, MAX_FETCH_REQ_PER_CYCLE,
    PAIR_ENABLE_DEFAULT, RESPONSE_BUFFER_DEPTH, TRACE_ENABLE_DEFAULT,
};
use crate::cl::params::{NUM_PHYS_FFLAGS_REGS, WRITE_PORTS_FFLAGS};
use crate::cl::pl2_cache::{
    bind_pl2_service_sink_residual, AsyncFault, ExtDvmReq, ExtDvmResp, ExtSnoopReq, ExtSnoopResp,
    IcPrefetchPush, PL2AckSinkCL, PL2CacheCL, PL2ServiceSinkCL, PermUpdate, PermUpgradeGrant,
    PermUpgradeReq, PrefetchFeedback, PrefetchReq, EXT_SNOOP_REQ_EMPTY, EXT_SNOOP_RESP_EMPTY,
    IC_PREFETCH_PUSH_EMPTY, PERM_UPDATE_EMPTY, PERM_UPGRADE_GRANT_EMPTY, PERM_UPGRADE_REQ_EMPTY,
    PF_DEST_ICACHE,
};
use crate::cl::fetch::FetchCL;
use crate::cl::trace_builder::TraceBuilderCL;
use crate::cl::trace_cache::TraceCacheCL;
use crate::cl::trace_directory::TraceDirectoryCL;
use crate::cl::pl2_chi::{ChiReqOp, CohState};
use crate::cl::pl2_flit::{
    pure, ChiPlatformBinding, ChiSnoopWire, EndpointRange, LinkState, RespErr, WireCritBeat,
    WireDvmResp, WireError,
    WireSnoopResp, WireTxnDone, WireTxnReq, PA_BITS, SNP_OP_DVM, WIRE_CRIT_BEAT_EMPTY,
    WIRE_TXN_DONE_EMPTY, WIRE_TXN_REQ_EMPTY,
};
use crate::cl::tlbi_controller::{TidSinkCL, TlbiControllerCL};
use crate::cl::types::{
    BTBFlushReq, CacheCtrlAck, EvictNotify, ICacheFlushAck, ICacheFlushReq, ICacheMemResp,
    ICacheToFetchResp, ITLBResp, IcInvAck, IcInvReq, L1DPL2LoadResp, L1DPL2StoreResp,
    LoadDCacheResp, LoadToDCacheReq, MMUADResp, MMUPL2Resp, PL2MemReq, PL2RefillPush,
    PairedLoadResp, PairedLoadStatus, ReleaseAck, ReleaseEvent, SQStoreCompleteReq, SnoopInvAck,
    SnoopInvReq, StoreDCacheResp, StoreToDCacheReq, TranslateReq, TranslateResult,
    UndrainedProbeResp, WBFaultEvent, CACHE_LINE_ZERO, CBO_NONE, CBO_ZERO,
    DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, ICACHE_FLUSH_REQ_EMPTY, ICACHE_MEM_RESP_EMPTY,
    ICACHE_TO_FETCH_RESP_EMPTY, IC_INV_ACK_EMPTY, IC_INV_REQ_EMPTY, ITLB_RESP_EMPTY,
    MEM_TYPE_CACHEABLE, PL2_REFILL_PUSH_EMPTY, RELEASE_EVENT_EMPTY, RELEASE_ID_NONE,
    SNOOP_INV_ACK_EMPTY, SNOOP_INV_REQ_EMPTY, TRANSLATE_REQ_EMPTY, TRANSLATE_RESULT_EMPTY,
};
use ratchet::{
    bind, cl_component, cl_impl, probe, Caller, ClTrace, CompHandle, Pending, PendingBatch,
    ProbeState, Sim,
};

pub const BRIDGE_Q: usize = 16;

const LOAD_TO_DCACHE_REQ_EMPTY: LoadToDCacheReq = LoadToDCacheReq { lane: 0, space: 0,tid: 0, order: 0,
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

const STORE_TO_DCACHE_REQ_EMPTY: StoreToDCacheReq = StoreToDCacheReq { space: 0,tid: 0, order: 0,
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
pub struct O3CpuBridgeCL<
    const LANES: usize = MAX_FETCH_REQ_PER_CYCLE,
    const TRACE_ENABLE: bool = TRACE_ENABLE_DEFAULT,
> {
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

    #[state(default = [LoadDCacheResp {tid: 0,
        idx: 0,
        is_frag1: false,
        data: 0,
        fault: 0,
        cflow_hint: 0,
        beat_data: DCACHE_BEAT_ZERO,
        exok: false,
        retry: false,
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

    #[state(default = [L1DPL2LoadResp { space: 0,tid: 0,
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

    #[state(default = [L1DPL2StoreResp {tid: 0,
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
    /// Independent PA read, one caller per shared read
    /// lane (L1DCache spec 1.4): ready is per lane, low
    /// while the lane holds a live paired reservation.
    #[caller]
    pub l1d_load_pa_req: [Caller<LoadToDCacheReq, ()>; DCACHE_READ_PORTS],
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
    pub trace_dir_flush_inv_out: Vec<Caller<(), ()>>,
    #[caller]
    pub pl2_snoop_ack_out: Caller<SnoopInvAck, ()>,
    #[caller]
    pub pl2_ic_ack_out: Caller<IcInvAck, ()>,
    /// LSQ release acceptance returned to CacheCtrl (PL2 5.4).
    #[caller]
    pub release_ack_out: Caller<ReleaseAck, ()>,
}

impl<const LANES: usize, const TRACE_ENABLE: bool> O3CpuBridgeCL<LANES, TRACE_ENABLE> {
    pub fn construct() -> Self {
        let mut b = Self::cl_new();
        if TRACE_ENABLE {

            b.trace_dir_flush_inv_out = vec![Caller::unbound()];
        }
        b
    }
}

#[cl_impl]
impl<const LANES: usize, const TRACE_ENABLE: bool> O3CpuBridgeCL<LANES, TRACE_ENABLE> {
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
                && ((st.phys_addr & !(CACHE_BLK_SIZE as u64 - 1))
                    | ((st.space as u64 & 1) << 63))
                    == la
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
            if LANES == 2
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
        // Independent PA reads drain in FIFO order on the
        // lane each request names (spec 1.4); a head request
        // whose lane is reserved by a live paired prologue
        // holds the queue until the reservation ends, so
        // order across lanes is preserved and no request
        // drops on refusal.
        while pops.st_req == self.st_st_req_count && pops.ld_req < self.st_ld_req_count {
            let idx = self.st_ld_req_head.wrapping_add(pops.ld_req) % BRIDGE_Q;
            let req = self.st_ld_req[idx];
            assert!(
                req.lane < DCACHE_READ_PORTS,
                "bridge: independent load lane out of range"
            );
            if !self.l1d_load_pa_req[req.lane].rdy() {
                break;
            }
            self.l1d_load_pa_req[req.lane].call(req);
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
            self.lsq_snoop_inv.call(EvictNotify {
                space: ev.space,
                line_addr: ev.line_addr,
                snoop_id: ev.snoop_id,
            });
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
                if TRACE_ENABLE {
                    let tc_port = 0usize;

                    if self.trace_dir_flush_inv_out[tc_port].rdy() {
                        self.trace_dir_flush_inv_out[tc_port].call(());
                    }
                }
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
            self.st_dtrans_req_head =
                self.st_dtrans_req_head.wrapping_add(pops.dtrans_req) % BRIDGE_Q;
            self.st_dtrans_req_count = self.st_dtrans_req_count.wrapping_sub(pops.dtrans_req);
        }
        for m in self.q_dtrans_req.drain() {
            if self.st_dtrans_req_count < BRIDGE_Q {
                let tail = self
                    .st_dtrans_req_head
                    .wrapping_add(self.st_dtrans_req_count)
                    % BRIDGE_Q;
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
            self.st_snoop_req_head = self.st_snoop_req_head.wrapping_add(pops.snoop_req) % BRIDGE_Q;
            self.st_snoop_req_count = self.st_snoop_req_count.wrapping_sub(pops.snoop_req);
        }
        for m in self.q_snoop_req.drain() {
            if self.st_snoop_req_count < BRIDGE_Q {
                let tail = self.st_snoop_req_head.wrapping_add(self.st_snoop_req_count) % BRIDGE_Q;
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
            self.st_snoop_ack_head = self.st_snoop_ack_head.wrapping_add(pops.snoop_ack) % BRIDGE_Q;
            self.st_snoop_ack_count = self.st_snoop_ack_count.wrapping_sub(pops.snoop_ack);
        }
        for m in self.q_snoop_ack.drain() {
            if self.st_snoop_ack_count < BRIDGE_Q {
                let tail = self.st_snoop_ack_head.wrapping_add(self.st_snoop_ack_count) % BRIDGE_Q;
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
    #[state(default = [PrefetchReq { space: 0, line_addr: 0, destination: 0, attributes: 0, source_id: 0, epoch: 0 }; PF_PORT_IPF_DEPTH])]
    st_ipf: [PrefetchReq; PF_PORT_IPF_DEPTH],
    #[state(default = 0)]
    st_ipf_head: usize,
    #[state(default = 0)]
    pub st_ipf_count: usize,
    #[state(default = [PrefetchReq { space: 0, line_addr: 0, destination: 0, attributes: 0, source_id: 0, epoch: 0 }; PF_PORT_DPF_DEPTH])]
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

const EXT_DVM_REQ_EMPTY: ExtDvmReq = ExtDvmReq {
    dvm_id: 0,
    op: 0,
    part: 0,
    tid: 0,
    addr: 0,
};
const EXT_DVM_RESP_EMPTY: ExtDvmResp = ExtDvmResp { dvm_id: 0, op: 0 };

/// CHI wire boundary (PL2 spec 5.1-5.3): RXSNP flits decode
/// in `ChiSnoopWire` and forward to PL2 with backpressure;
/// the DUT completion encodes onto TXRSP/TXDAT under
/// link-credit gating, and RX credit-return pulses leave on
/// the per-channel credit callers (the platform drives
/// LCRDV). Outbound transactions issue on TXREQ: the PL2
/// permission-upgrade seam becomes one CleanUnique (or
/// MakeUnique for a full-overwrite held write) per
/// accepted request whose completion returns exactly one
/// grant echoing `upgrade_id`, with `granted_state` folded
/// from the Resp state and PassDirty (an error completion
/// or a non-backpressure issue refusal grants Invalid, so
/// the held write re-requests or misses; RetryAck/PCrd
/// stays inside the adapter), and the generic
/// issue intake carries the modelled allocate/copyback forms
/// whose completion routes the returned state to PL2 on
/// `perm_update_out` and retains the assembled fill for
/// observation; PL2 joins a report for an absent line
/// and backpressures this port when its join buffer is
/// full; the held report never drops, and demand/grant
/// completions bypass it in the drain (same-line order
/// preserved) so an install can free a join entry. The
/// demand intake carries PL2 fill/copyback/NC requests by owner mem-id; their
/// exactly-once completion returns on `demand_txn_done_out` for MSHR-correlated fill
/// installation, writeback release and NC assembly. DVM
/// snoop parts (5.3) decode into a bounded adapter queue and
/// forward one per cycle to the PL2 `ext_dvm_req` seam while
/// its intake is ready, never dropped; the PL2
/// `ext_dvm_resp` completion encodes back through the wire
/// as SnpResp Resp=I (queue-full retains it for retry) and a
/// copy forwards to the participant count/last log.
/// Platform NC endpoint ranges arrive on
/// `endpoint_cfg_in` and forward to PL2, which installs
/// them only while no NC work is live (refused counted
/// there); this is PL2-side state, independent of link
/// state. Link deactivation (5.1/6.4) is requested with
/// `chi_link_cmd_in(false)` and sequenced as a warm
/// shutdown: while the link is `Active` the port first
/// requests PL2 quiescence on `warm_shutdown_req_out`
/// (PL2 stops new offers, drains accepted work, cleans
/// dirty state and withdraws private copies) and keeps
/// the link `Active`, so copyback issue and snoop/DVM
/// service continue; generic platform issue holds in its
/// stash meanwhile, PL2 permission/demand issue drains.
/// Only the exactly-once `warm_shutdown_done_in` from PL2
/// deactivates the wire: the adapter enters
/// `Deactivating`, new issue holds and new RXSNP is
/// refused counted, accepted work drains per channel, and
/// completion is the transition to `Down`, observed on
/// `state_link_state` /
/// `state_link_deactivations_completed` and emitted on
/// `link_state_out` at each state change. A duplicate
/// deactivate or an activate during the shutdown is
/// refused counted (`LinkBusy`), never a second sequence;
/// deactivate in `Down` stays idempotent and deactivate
/// in `Deactivating` already-in-progress. Activation from
/// `Down` also resumes PL2 offers on
/// `warm_shutdown_resume_out`; held stashes issue after
/// re-activation unless the platform withdraws them.
/// A request stash holds while the link is down or the
/// adapter backpressures; nothing is dropped. The legacy
/// internal seam (`ext_snoop_req_in`) stays for block-level
/// tests; its completions are counted/logged but not
/// wire-encoded. One flit per channel per cycle crosses the
/// port; channel independence is preserved by the adapter's
/// separate TX queues and credit pools.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct SnoopPortDelta {
    wire: ChiSnoopWire,
    pop_legacy_req: bool,
    pop_rx_snp: bool,
    pop_rx_rsp: bool,
    pop_rx_dat: bool,
    pop_link_cmd: bool,
    pop_ws_done: bool,
    ws_pending: bool,
    ws_req_hold: bool,
    ws_resume_hold: bool,
    ws_done_count: u64,
    ws_refused_count: u64,
    pop_config: bool,
    pop_platform: bool,
    pop_endpoint_cfg: bool,
    platform_binding: ChiPlatformBinding,
    endpoint_cfg_refused_count: u64,
    pop_perm_req: bool,
    pop_txn_req: bool,
    pop_demand_req: bool,
    pop_tx_req_credit: bool,
    resp_pop: bool,
    wire_req_valid: bool,
    wire_req: ExtSnoopReq,
    perm_req_valid: bool,
    perm_req: PermUpgradeReq,
    txn_req_valid: bool,
    txn_req: WireTxnReq,
    demand_q: [WireTxnReq; 4],
    demand_head: usize,
    demand_count: usize,
    done_valid: bool,
    done: WireTxnDone,
    crit_valid: bool,
    crit: WireCritBeat,
    grant_valid: bool,
    grant: PermUpgradeGrant,
    update_valid: bool,
    update: PermUpdate,
    dvm_q: [ExtDvmReq; 8],
    dvm_head: usize,
    dvm_count: usize,
    dvm_resp_q: [ExtDvmResp; 8],
    dvm_resp_head: usize,
    dvm_resp_count: usize,
    dvm_log_valid: bool,
    dvm_log: ExtDvmResp,
    dvm_part_count: u64,
    dvm_resp_done_count: u64,
    last_dvm_id: u16,
    last_dvm_op: u8,
    dvm_overflow: u64,
    credit_pulses: u8,
    credit_pulses_rsp: u8,
    credit_pulses_dat: u8,
    link_state: LinkState,
    link_deactivations_completed: u64,
    link_state_out_valid: bool,
    link_state_out: LinkState,
    wire_error_count: u64,
    last_wire_error: u8,
    txn_done_count: u64,
    fill_count: u64,
    last_fill_addr: u64,
    last_fill_state: CohState,
    last_fill_data: [u8; 64],
}

#[cl_component]
pub struct SnoopPortCL {
    #[state(default = 0)]
    pub state_resp_count: u64,
    #[state(default = EXT_SNOOP_RESP_EMPTY)]
    pub state_last_resp: ExtSnoopResp,
    #[state(default = ChiSnoopWire::DEFAULT)]
    pub state_wire: ChiSnoopWire,
    /// Platform binding in force (identities, cap, bound
    /// widths), mirrored from the wire each cycle.
    #[state(default = ChiPlatformBinding::DEFAULT)]
    pub state_platform_binding: ChiPlatformBinding,
    /// Endpoint ranges refused at this port because their
    /// home node does not fit the bound node width (never
    /// forwarded to PL2, popped counted).
    #[state(default = 0)]
    pub state_endpoint_cfg_refused_count: u64,
    #[state(default = false)]
    st_wire_req_valid: bool,
    #[state(default = EXT_SNOOP_REQ_EMPTY)]
    st_wire_req: ExtSnoopReq,
    // DVM part queue: decoded parts held while the PL2 DVM
    // intake backpressures (bounded, counted, never dropped;
    // RXSNP decode of a DVM flit gates on room here).
    #[state(default = [EXT_DVM_REQ_EMPTY; 8])]
    st_dvm_q: [ExtDvmReq; 8],
    #[state(default = 0)]
    st_dvm_head: usize,
    #[state(default = 0)]
    st_dvm_count: usize,
    #[state(default = 0)]
    pub state_dvm_queue_len: usize,
    #[state(default = 0)]
    pub state_dvm_part_count: u64,
    // DVM completion queue + participant-log stash: a
    // completion holds here while TXRSP storage or the log
    // forward backpressures.
    #[state(default = [EXT_DVM_RESP_EMPTY; 8])]
    st_dvm_resp_q: [ExtDvmResp; 8],
    #[state(default = 0)]
    st_dvm_resp_head: usize,
    #[state(default = 0)]
    st_dvm_resp_count: usize,
    #[state(default = false)]
    st_dvm_log_valid: bool,
    #[state(default = EXT_DVM_RESP_EMPTY)]
    st_dvm_log: ExtDvmResp,
    #[state(default = 0)]
    pub state_dvm_resp_count: u64,
    #[state(default = 0)]
    pub state_last_dvm_id: u16,
    #[state(default = 0)]
    pub state_last_dvm_op: u8,
    #[state(default = 0)]
    pub state_dvm_overflow: u64,
    #[state(default = [EXT_SNOOP_RESP_EMPTY; 8])]
    st_resp_q: [ExtSnoopResp; 8],
    #[state(default = 0)]
    st_resp_head: usize,
    #[state(default = 0)]
    st_resp_count: usize,
    #[state(default = 0)]
    pub state_resp_overflow: u64,
    #[state(default = 0)]
    pub state_credit_pulses: u8,
    #[state(default = 0)]
    pub state_credit_pulses_rsp: u8,
    #[state(default = 0)]
    pub state_credit_pulses_dat: u8,
    #[state(default = 0)]
    pub state_wire_error_count: u64,
    /// Link state observation (5.1): `Down` / `Active` /
    /// `Deactivating`; deactivation completes at `Down`.
    #[state(default = LinkState::Down)]
    pub state_link_state: LinkState,
    #[state(default = 0)]
    pub state_link_deactivations_completed: u64,
    /// Warm shutdown in progress (spec 6.4): PL2 quiescence
    /// requested, link still `Active` for copyback/snoop
    /// service, wire deactivation owed on PL2 done.
    #[state(default = false)]
    pub state_ws_pending: bool,
    #[state(default = false)]
    st_ws_req_hold: bool,
    #[state(default = false)]
    st_ws_resume_hold: bool,
    #[state(default = 0)]
    pub state_ws_done_count: u64,
    #[state(default = 0)]
    pub state_ws_refused_count: u64,
    #[state(default = false)]
    st_link_state_out_valid: bool,
    #[state(default = LinkState::Down)]
    st_link_state_out: LinkState,
    #[state(default = 0)]
    pub state_last_wire_error: u8,
    #[state(default = false)]
    st_perm_req_valid: bool,
    #[state(default = PERM_UPGRADE_REQ_EMPTY)]
    st_perm_req: PermUpgradeReq,
    #[state(default = false)]
    st_txn_req_valid: bool,
    #[state(default = WIRE_TXN_REQ_EMPTY)]
    st_txn_req: WireTxnReq,
    // Demand issue queue (4 entries): a demand held by a
    // same-line live transaction no longer head-of-line
    // blocks later independent demand; issue scans oldest
    // first and bypasses only DuplicateTxn-held entries,
    // preserving same-line and endpoint-order order.
    #[state(default = [WIRE_TXN_REQ_EMPTY; 4])]
    st_demand_q: [WireTxnReq; 4],
    #[state(default = 0)]
    st_demand_head: usize,
    #[state(default = 0)]
    st_demand_count: usize,
    #[state(default = 0)]
    pub state_demand_queue_len: usize,
    #[state(default = false)]
    st_done_valid: bool,
    #[state(default = WIRE_TXN_DONE_EMPTY)]
    st_done: WireTxnDone,
    #[state(default = false)]
    st_crit_valid: bool,
    #[state(default = WIRE_CRIT_BEAT_EMPTY)]
    st_crit: WireCritBeat,
    #[state(default = false)]
    st_grant_valid: bool,
    #[state(default = PERM_UPGRADE_GRANT_EMPTY)]
    st_grant: PermUpgradeGrant,
    #[state(default = false)]
    st_update_valid: bool,
    #[state(default = PERM_UPDATE_EMPTY)]
    st_update: PermUpdate,
    #[state(default = 0)]
    pub state_txn_done_count: u64,
    #[state(default = 0)]
    pub state_fill_count: u64,
    #[state(default = 0)]
    pub state_last_fill_addr: u64,
    #[state(default = CohState::Invalid)]
    pub state_last_fill_state: CohState,
    #[state(default = [0; 64])]
    pub state_last_fill_data: [u8; 64],
    #[pending(vis = bypass)]
    pending_req: Pending<ExtSnoopReq>,
    #[pending(vis = bypass)]
    pending_rx_snp: Pending<[u64; 2]>,
    #[pending(vis = bypass)]
    pending_rx_rsp: Pending<u64>,
    #[pending(vis = bypass)]
    pending_rx_dat: Pending<[u64; 6]>,
    #[pending(vis = bypass)]
    pending_link_cmd: Pending<bool>,
    // Registered (not bypass): PL2 done deactivates the
    // wire the next cycle; a bypass pending here would
    // close a combinational cycle with the bypass
    // warm-shutdown request into PL2.
    #[pending(vis = pipe)]
    pending_ws_done: Pending<bool>,
    #[pending(vis = bypass)]
    pending_config: Pending<(u16, u16, u8)>,
    #[pending(vis = bypass)]
    pending_platform: Pending<ChiPlatformBinding>,
    #[pending(vis = bypass)]
    pending_endpoint_cfg: Pending<EndpointRange>,
    // Registered intake: PL2 drives the CleanUnique seam
    // from its once and consumes the grant in the same once,
    // so a bypass edge here would close a combinational loop
    // through the port (the DvmParticipantCL rule).
    #[pending]
    pending_perm_req: Pending<PermUpgradeReq>,
    #[pending(vis = bypass)]
    pending_txn_req: Pending<WireTxnReq>,
    // Registered intake, as the permission seam: PL2 drives
    // demand issue from its once and consumes the completion
    // in the same once. Pipe states that contract: the
    // queue transfer reads the previous cycle intake.
    #[pending(vis = pipe)]
    pending_demand_req: Pending<WireTxnReq>,
    #[pending(vis = bypass)]
    pending_tx_req_credit: Pending<u8>,
    #[pending]
    q_resp: PendingBatch<ExtSnoopResp, 8>,
    // Registered intake, as the snoop completion: PL2 drives
    // `ext_dvm_resp` from its once, so no bypass edge may
    // enter this once. Ready while the completion queue has
    // room for everything already accepted, so PL2 holds an
    // acked DVM slot instead of the port dropping a
    // completion.
    #[pending]
    q_dvm_resp: PendingBatch<ExtDvmResp, 4>,
    #[pending]
    next_delta: Pending<SnoopPortDelta>,
    #[caller]
    pub ext_snoop_req_out: Caller<ExtSnoopReq, ()>,
    /// Decoded DVM part into the PL2 DVM seam (5.3).
    #[caller]
    pub ext_dvm_req_out: Caller<ExtDvmReq, ()>,
    /// Copy of each PL2 DVM completion for the participant
    /// count/last log, after the wire encode is secured (or
    /// refused counted).
    #[caller]
    pub ext_dvm_resp_log_out: Caller<ExtDvmResp, ()>,
    /// TXREQ flit words (outbound transaction issue/retry).
    #[caller]
    pub tx_req_out: Caller<[u64; 2], ()>,
    /// TXRSP flit words (SnpResp / SnpRespFwded / CompAck).
    #[caller]
    pub tx_rsp_out: Caller<u64, ()>,
    /// TXDAT flit words (snoop data / copyback beats).
    #[caller]
    pub tx_dat_out: Caller<[u64; 6], ()>,
    /// RXSNP credit-return pulse count for LCRDV.
    #[caller]
    pub rx_snp_credit_out: Caller<u8, ()>,
    /// RXRSP credit-return pulse count for LCRDV.
    #[caller]
    pub rx_rsp_credit_out: Caller<u8, ()>,
    /// RXDAT credit-return pulse count for LCRDV.
    #[caller]
    pub rx_dat_credit_out: Caller<u8, ()>,
    /// CleanUnique/MakeUnique completion grant into PL2.
    #[caller]
    pub perm_upgrade_grant_out: Caller<PermUpgradeGrant, ()>,
    /// Returned fill/grant state report into PL2; held
    /// while PL2 backpressures a full absent-line join
    /// buffer, never dropped.
    #[caller]
    pub perm_update_out: Caller<PermUpdate, ()>,
    /// Demand completion into PL2, echoing the owner mem-id
    /// exactly once per accepted demand request.
    #[caller]
    pub demand_txn_done_out: Caller<WireTxnDone, ()>,
    /// Critical-data bypass beat into PL2 (spec 3.4), ahead
    /// of the demand completion; held while PL2 backpressures.
    #[caller]
    pub demand_crit_out: Caller<WireCritBeat, ()>,
    /// Link state at each change (5.1): `Deactivating` on an
    /// accepted deactivate request that must drain, `Down`
    /// when deactivation completes, `Active` on activation.
    /// Held while the sink is not ready; a newer change
    /// replaces a held older state (state observation, not
    /// an event queue -- the completed count is exact).
    #[caller]
    pub link_state_out: Caller<LinkState, ()>,
    /// Platform NC endpoint range into PL2 (PL2 spec
    /// 1.5/6.1); PL2 installs it only while no NC work is
    /// live, refused counted there.
    #[caller]
    pub endpoint_cfg_out: Caller<EndpointRange, ()>,
    /// Warm-shutdown request into PL2 (spec 6.4), held
    /// until PL2 accepts it (its sequencer is idle).
    #[caller]
    pub warm_shutdown_req_out: Caller<(), ()>,
    /// PL2 offer resume on link re-activation (spec 6.4),
    /// held until PL2 accepts it.
    #[caller]
    pub warm_shutdown_resume_out: Caller<(), ()>,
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
    /// PL2 DVM completion: held in the completion queue
    /// until the wire encodes it (or refuses it counted).
    #[callee(rdy = self.q_dvm_resp.len() + self.st_dvm_resp_count < 8)]
    pub fn ext_dvm_resp_in(&mut self, resp: ExtDvmResp) {
        self.q_dvm_resp.push(resp);
    }
    /// Platform binding (local node, home node, link cap);
    /// accepted only while the link is down and idle, else a
    /// wire error is logged.
    #[callee(rdy = !self.pending_config.valid())]
    pub fn chi_config_in(&mut self, cfg: (u16, u16, u8)) {
        self.pending_config.set(cfg);
    }
    /// Platform binding with bound link widths (7.2);
    /// accepted only while the link is down and idle, else
    /// a wire error is logged, exactly as `chi_config_in`.
    /// The tuple path stays for production-width platforms.
    #[callee(rdy = !self.pending_platform.valid())]
    pub fn chi_platform_in(&mut self, binding: ChiPlatformBinding) {
        self.pending_platform.set(binding);
    }
    /// Platform binding (NC endpoint address map, PL2 spec
    /// 1.5/6.1): one endpoint range per call, forwarded to
    /// PL2, which installs it only while no NC slot/record/
    /// intake is live (refused counted there, map
    /// unchanged). A range whose home node does not fit the
    /// bound node width refuses here instead: counted
    /// (`state_endpoint_cfg_refused_count` + wire-error
    /// log), never forwarded, popped. Default empty map:
    /// exact fallback ordering/routing.
    #[callee(rdy = !self.pending_endpoint_cfg.valid())]
    pub fn endpoint_cfg_in(&mut self, range: EndpointRange) {
        self.pending_endpoint_cfg.set(range);
    }
    /// PL2 CleanUnique seam: held in the stash until the
    /// adapter issues it (link up, slot and queue storage).
    #[callee(rdy = !self.pending_perm_req.valid())]
    pub fn perm_upgrade_req_in(&mut self, req: PermUpgradeReq) {
        self.pending_perm_req.set(req);
    }
    /// Generic outbound issue intake for the modelled
    /// allocate/copyback forms; one request held at a time.
    #[callee(rdy = !self.pending_txn_req.valid())]
    pub fn chi_txn_req_in(&mut self, req: WireTxnReq) {
        self.pending_txn_req.set(req);
    }
    /// PL2 demand issue intake (fill/copyback/NC): held in
    /// the 4-entry demand queue until the adapter issues it
    /// (link up, slot and queue storage, same-line hazard
    /// clear; a hazard-held entry is bypassed by later
    /// independent demand). The
    /// completion returns on `demand_txn_done_out` echoing
    /// the owner identity; a malformed shape returns an
    /// error completion instead of dropping the demand.
    #[callee(rdy = !self.pending_demand_req.valid())]
    pub fn demand_txn_req_in(&mut self, req: WireTxnReq) {
        self.pending_demand_req.set(req);
    }
    /// Peer TXREQ credit return (LCRDV pulse count).
    #[callee(rdy = !self.pending_tx_req_credit.valid())]
    pub fn tx_req_credit_in(&mut self, pulses: u8) {
        self.pending_tx_req_credit.set(pulses);
    }
    /// Link activation (`true`, legal only from `Down`,
    /// also resumes PL2 offers) / deactivation request
    /// (`false`: warm shutdown -- PL2 quiescence first
    /// while the link stays `Active`, then `Deactivating`
    /// drains accepted wire work to `Down`; idempotent in
    /// `Down`, already-in-progress in `Deactivating` or
    /// during the shutdown).
    #[callee(rdy = !self.pending_link_cmd.valid())]
    pub fn chi_link_cmd_in(&mut self, up: bool) {
        self.pending_link_cmd.set(up);
    }
    /// PL2 warm-shutdown completion (spec 6.4): exactly one
    /// per accepted shutdown request; deactivates the wire.
    /// An unsolicited completion is refused counted and
    /// deactivates nothing.
    #[callee(rdy = !self.pending_ws_done.valid())]
    pub fn warm_shutdown_done_in(&mut self, _done: ()) {
        self.pending_ws_done.set(true);
    }
    #[callee(rdy = !self.pending_rx_snp.valid())]
    pub fn rx_snp_in(&mut self, words: [u64; 2]) {
        self.pending_rx_snp.set(words);
    }
    #[callee(rdy = !self.pending_rx_rsp.valid())]
    pub fn rx_rsp_in(&mut self, word: u64) {
        self.pending_rx_rsp.set(word);
    }
    #[callee(rdy = !self.pending_rx_dat.valid())]
    pub fn rx_dat_in(&mut self, words: [u64; 6]) {
        self.pending_rx_dat.set(words);
    }
    #[once]
    pub fn up_forward(&mut self) {
        let mut wire = self.state_wire;
        let mut delta = SnoopPortDelta {
            wire,
            pop_legacy_req: false,
            pop_rx_snp: false,
            pop_rx_rsp: false,
            pop_rx_dat: false,
            pop_link_cmd: false,
            pop_ws_done: false,
            ws_pending: self.state_ws_pending,
            ws_req_hold: self.st_ws_req_hold,
            ws_resume_hold: self.st_ws_resume_hold,
            ws_done_count: self.state_ws_done_count,
            ws_refused_count: self.state_ws_refused_count,
            pop_config: false,
            pop_platform: false,
            pop_endpoint_cfg: false,
            platform_binding: self.state_platform_binding,
            endpoint_cfg_refused_count: self.state_endpoint_cfg_refused_count,
            pop_perm_req: false,
            pop_txn_req: false,
            pop_demand_req: false,
            pop_tx_req_credit: false,
            resp_pop: false,
            wire_req_valid: self.st_wire_req_valid,
            wire_req: self.st_wire_req,
            perm_req_valid: self.st_perm_req_valid,
            perm_req: self.st_perm_req,
            txn_req_valid: self.st_txn_req_valid,
            txn_req: self.st_txn_req,
            demand_q: self.st_demand_q,
            demand_head: self.st_demand_head,
            demand_count: self.st_demand_count,
            done_valid: self.st_done_valid,
            done: self.st_done,
            crit_valid: self.st_crit_valid,
            crit: self.st_crit,
            grant_valid: self.st_grant_valid,
            grant: self.st_grant,
            update_valid: self.st_update_valid,
            update: self.st_update,
            dvm_q: self.st_dvm_q,
            dvm_head: self.st_dvm_head,
            dvm_count: self.st_dvm_count,
            dvm_resp_q: self.st_dvm_resp_q,
            dvm_resp_head: self.st_dvm_resp_head,
            dvm_resp_count: self.st_dvm_resp_count,
            dvm_log_valid: self.st_dvm_log_valid,
            dvm_log: self.st_dvm_log,
            dvm_part_count: self.state_dvm_part_count,
            dvm_resp_done_count: self.state_dvm_resp_count,
            last_dvm_id: self.state_last_dvm_id,
            last_dvm_op: self.state_last_dvm_op,
            dvm_overflow: self.state_dvm_overflow,
            credit_pulses: self.state_credit_pulses,
            credit_pulses_rsp: self.state_credit_pulses_rsp,
            credit_pulses_dat: self.state_credit_pulses_dat,
            link_state: self.state_link_state,
            link_deactivations_completed: self.state_link_deactivations_completed,
            link_state_out_valid: self.st_link_state_out_valid,
            link_state_out: self.st_link_state_out,
            wire_error_count: self.state_wire_error_count,
            last_wire_error: self.state_last_wire_error,
            txn_done_count: self.state_txn_done_count,
            fill_count: self.state_fill_count,
            last_fill_addr: self.state_last_fill_addr,
            last_fill_state: self.state_last_fill_state,
            last_fill_data: self.state_last_fill_data,
        };
        if self.pending_config.valid() {
            let (node, home, cap) = self.pending_config.peek();
            let (w, r) = pure::ChiSnoopWire::configure_step(wire, node, home, cap);
            wire = w;
            if let Err(e) = r {
                delta.wire_error_count = delta.wire_error_count.wrapping_add(1);
                delta.last_wire_error = pure::wire_error_code(e);
            }
            delta.pop_config = true;
        }
        if self.pending_platform.valid() {
            let (w, r) =
                pure::ChiSnoopWire::configure_binding_step(wire, self.pending_platform.peek());
            wire = w;
            if let Err(e) = r {
                delta.wire_error_count = delta.wire_error_count.wrapping_add(1);
                delta.last_wire_error = pure::wire_error_code(e);
            }
            delta.pop_platform = true;
        }
        if self.pending_endpoint_cfg.valid() {
            let range = self.pending_endpoint_cfg.peek();
            let widths = pure::ChiSnoopWire::binding(wire).widths;
            if !pure::ChiLinkWidths::fits_node(widths, range.home_node) {
                // Home outside the bound node width: refused
                // counted, never forwarded, popped.
                delta.endpoint_cfg_refused_count = delta.endpoint_cfg_refused_count.wrapping_add(1);
                delta.wire_error_count = delta.wire_error_count.wrapping_add(1);
                delta.last_wire_error = pure::wire_error_code(WireError::BadFlit);
                delta.pop_endpoint_cfg = true;
            } else if self.endpoint_cfg_out.rdy() {
                self.endpoint_cfg_out.call(range);
                delta.pop_endpoint_cfg = true;
            }
        }
        // Warm-shutdown sequencing (spec 6.4): a deactivate
        // command in `Active` requests PL2 quiescence first
        // and keeps the link up for copyback/snoop service;
        // only PL2 done deactivates the wire. Duplicate
        // deactivate / activate during the shutdown refuse
        // counted, never a second sequence.
        if self.pending_ws_done.valid() {
            if delta.ws_pending {
                let (w, r) = pure::ChiSnoopWire::deactivate_step(wire);
                wire = w;
                if let Err(e) = r {
                    delta.wire_error_count = delta.wire_error_count.wrapping_add(1);
                    delta.last_wire_error = pure::wire_error_code(e);
                }
                delta.ws_pending = false;
                delta.ws_done_count = delta.ws_done_count.wrapping_add(1);
            } else {
                delta.ws_refused_count = delta.ws_refused_count.wrapping_add(1);
            }
            delta.pop_ws_done = true;
        }
        if self.pending_link_cmd.valid() {
            if self.pending_link_cmd.peek() {
                if delta.ws_pending {
                    delta.wire_error_count = delta.wire_error_count.wrapping_add(1);
                    delta.last_wire_error = pure::wire_error_code(WireError::LinkBusy);
                    delta.ws_refused_count = delta.ws_refused_count.wrapping_add(1);
                } else {
                    let (w, r) = pure::ChiSnoopWire::activate_step(wire);
                    wire = w;
                    match r {
                        Ok(()) => delta.ws_resume_hold = true,
                        Err(e) => {
                            delta.wire_error_count = delta.wire_error_count.wrapping_add(1);
                            delta.last_wire_error = pure::wire_error_code(e);
                        }
                    }
                }
            } else if pure::ChiSnoopWire::link_state(wire) == LinkState::Active {
                if delta.ws_pending {
                    delta.wire_error_count = delta.wire_error_count.wrapping_add(1);
                    delta.last_wire_error = pure::wire_error_code(WireError::LinkBusy);
                    delta.ws_refused_count = delta.ws_refused_count.wrapping_add(1);
                } else {
                    delta.ws_pending = true;
                    delta.ws_req_hold = true;
                }
            } else {
                // `Down` idempotent / `Deactivating`
                // already-in-progress, counted in the wire.
                let (w, r) = pure::ChiSnoopWire::deactivate_step(wire);
                wire = w;
                if let Err(e) = r {
                    delta.wire_error_count = delta.wire_error_count.wrapping_add(1);
                    delta.last_wire_error = pure::wire_error_code(e);
                }
            }
            delta.pop_link_cmd = true;
        }
        if delta.ws_req_hold && self.warm_shutdown_req_out.rdy() {
            self.warm_shutdown_req_out.call(());
            delta.ws_req_hold = false;
        }
        if delta.ws_resume_hold && self.warm_shutdown_resume_out.rdy() {
            self.warm_shutdown_resume_out.call(());
            delta.ws_resume_hold = false;
        }
        if self.pending_tx_req_credit.valid() {
            wire = pure::ChiSnoopWire::grant_tx_req_credit_step(
                wire,
                self.pending_tx_req_credit.peek(),
            );
            delta.pop_tx_req_credit = true;
        }
        if self.pending_rx_rsp.valid() {
            let (w, r) = pure::ChiSnoopWire::rx_rsp_step(wire, self.pending_rx_rsp.peek());
            wire = w;
            if let Err(e) = r {
                delta.wire_error_count = delta.wire_error_count.wrapping_add(1);
                delta.last_wire_error = pure::wire_error_code(e);
            }
            delta.pop_rx_rsp = true;
        }
        if self.pending_rx_dat.valid() {
            let (w, r) = pure::ChiSnoopWire::rx_dat_step(wire, self.pending_rx_dat.peek());
            wire = w;
            if let Err(e) = r {
                delta.wire_error_count = delta.wire_error_count.wrapping_add(1);
                delta.last_wire_error = pure::wire_error_code(e);
            }
            delta.pop_rx_dat = true;
        }
        // Completion encode first: it frees the snoop slot and
        // returns the RXSNP credit before new intake decodes.
        if self.st_resp_count > 0 {
            let resp = self.st_resp_q[self.st_resp_head];
            if pure::ChiSnoopWire::owns_snoop(wire, resp.snoop_id) {
                let (w, r) = pure::ChiSnoopWire::on_snoop_resp_step(
                    wire,
                    WireSnoopResp {
                        snoop_id: resp.snoop_id,
                        data_valid: resp.data_valid,
                        line_data: resp.line_data,
                        final_state: resp.final_state,
                        dirty_transfer: resp.dirty_transfer,
                    },
                );
                wire = w;
                match r {
                    Ok(()) => delta.resp_pop = true,
                    // TX storage backpressure: hold the
                    // completion, retry next cycle.
                    Err(WireError::TxQueueFull) => {}
                    Err(e) => {
                        delta.wire_error_count = delta.wire_error_count.wrapping_add(1);
                        delta.last_wire_error = pure::wire_error_code(e);
                        delta.resp_pop = true;
                    }
                }
            } else {
                // Legacy-seam completion: logged at arrival,
                // not wire-encoded.
                delta.resp_pop = true;
            }
        }
        // DVM completion encode (5.3): SnpResp Resp=I through
        // the wire, freeing the identity and returning the
        // held credit. The participant log copy forwards
        // first so its stash is free; queue-full retains the
        // completion at the head for retry, an unknown or
        // mismatched completion is refused counted and
        // logged, never encoded twice.
        if delta.dvm_log_valid && self.ext_dvm_resp_log_out.rdy() {
            self.ext_dvm_resp_log_out.call(delta.dvm_log);
            delta.dvm_log_valid = false;
        }
        if delta.dvm_resp_count > 0 && !delta.dvm_log_valid {
            let resp = delta.dvm_resp_q[delta.dvm_resp_head];
            let (w, r) = pure::ChiSnoopWire::on_dvm_resp_step(
                wire,
                WireDvmResp {
                    dvm_id: resp.dvm_id,
                    op: resp.op,
                },
            );
            wire = w;
            match r {
                Ok(()) => {
                    delta.dvm_resp_head = (delta.dvm_resp_head + 1) % 8;
                    delta.dvm_resp_count -= 1;
                    delta.dvm_log = resp;
                    delta.dvm_log_valid = true;
                    delta.dvm_resp_done_count = delta.dvm_resp_done_count.wrapping_add(1);
                    delta.last_dvm_id = resp.dvm_id;
                    delta.last_dvm_op = resp.op;
                }
                // TX storage backpressure: hold the
                // completion, retry next cycle.
                Err(WireError::TxQueueFull) => {}
                Err(e) => {
                    delta.wire_error_count = delta.wire_error_count.wrapping_add(1);
                    delta.last_wire_error = pure::wire_error_code(e);
                    delta.dvm_resp_head = (delta.dvm_resp_head + 1) % 8;
                    delta.dvm_resp_count -= 1;
                    delta.dvm_log = resp;
                    delta.dvm_log_valid = true;
                    delta.dvm_resp_done_count = delta.dvm_resp_done_count.wrapping_add(1);
                    delta.last_dvm_id = resp.dvm_id;
                    delta.last_dvm_op = resp.op;
                }
            }
        }
        // RXSNP decode into the one-deep seam stash (snoop)
        // or the bounded DVM part queue; the pending flit
        // buffer holds intake while the destination for its
        // form is full, so a decoded part is never dropped.
        // The peek only selects the gate: decode, refusal and
        // credit rules stay in the adapter step.
        let rx_snp_room = if self.pending_rx_snp.valid() {
            match pure::SnpFlit::decode(self.pending_rx_snp.peek()) {
                Ok(f) if f.opcode == SNP_OP_DVM => delta.dvm_count < 8,
                _ => !delta.wire_req_valid,
            }
        } else {
            false
        };
        if rx_snp_room {
            let (w, r) = pure::ChiSnoopWire::rx_snp_step(wire, self.pending_rx_snp.peek());
            wire = w;
            match r {
                Ok(req) if req.dvm_valid => {
                    if delta.dvm_count < 8 {
                        let tail = (delta.dvm_head + delta.dvm_count) % 8;
                        delta.dvm_q[tail] = ExtDvmReq {
                            dvm_id: req.dvm.dvm_id,
                            op: req.dvm.op,
                            part: req.dvm.part,
                            tid: req.dvm.tid,
                            addr: req.dvm.addr,
                        };
                        delta.dvm_count += 1;
                        delta.dvm_part_count = delta.dvm_part_count.wrapping_add(1);
                    } else {
                        delta.dvm_overflow = delta.dvm_overflow.wrapping_add(1);
                    }
                }
                Ok(req) => {
                    delta.wire_req = ExtSnoopReq {
                        space: req.space,
                        line_addr: req.line_addr,
                        snoop_id: req.snoop_id,
                        op: req.op,
                        ret_to_src: req.ret_to_src,
                        prefer_unique_grant: req.prefer_unique_grant,
                        do_not_go_to_sd: req.do_not_go_to_sd,
                    };
                    delta.wire_req_valid = true;
                }
                Err(e) => {
                    delta.wire_error_count = delta.wire_error_count.wrapping_add(1);
                    delta.last_wire_error = pure::wire_error_code(e);
                }
            }
            delta.pop_rx_snp = true;
        }
        // Outbound issue, one per cycle while `Active`:
        // permission upgrade,
        // then PL2 demand, then generic. Backpressure holds
        // the stash; a malformed generic request is dropped
        // counted. A permission or demand request is never
        // dropped: a non-backpressure refusal returns one
        // Invalid grant / error completion echoing its
        // identity (held while the routing stash is
        // occupied), so no waiter hangs on a refused shape.
        if self.pending_perm_req.valid() && !delta.perm_req_valid {
            delta.perm_req = self.pending_perm_req.peek();
            delta.perm_req_valid = true;
            delta.pop_perm_req = true;
        }
        if self.pending_txn_req.valid() && !delta.txn_req_valid {
            delta.txn_req = self.pending_txn_req.peek();
            delta.txn_req_valid = true;
            delta.pop_txn_req = true;
        }
        if self.pending_demand_req.valid() && delta.demand_count < 4 {
            let tail = (delta.demand_head + delta.demand_count) % 4;
            delta.demand_q[tail] = self.pending_demand_req.peek();
            delta.demand_count += 1;
            delta.pop_demand_req = true;
        }
        let link_active = pure::ChiSnoopWire::link_state(wire) == LinkState::Active;
        if delta.perm_req_valid && link_active {
            let (w, r) = pure::ChiSnoopWire::issue_txn_step(
                wire,
                WireTxnReq {
                    space: delta.perm_req.space,
                    op: if delta.perm_req.make_unique {
                        ChiReqOp::MakeUnique
                    } else {
                        ChiReqOp::CleanUnique
                    },
                    line_addr: delta.perm_req.line_addr & ((1u64 << PA_BITS) - 1),
                    data: [0; 64],
                    exp_comp_ack: false,
                    qos: 0,
                    upgrade_id: delta.perm_req.upgrade_id,
                    owner_id: 0,
                    owner_valid: false,
                    size: 64,
                    order: 0,
                    mem_attr: 0,
                    excl: false,
                    tgt_node: 0,
                    tgt_valid: false,
                },
            );
            wire = w;
            match r {
                Ok(_) => delta.perm_req_valid = false,
                Err(WireError::LinkDown)
                | Err(WireError::LinkDeactivating)
                | Err(WireError::NoTxnSlot)
                | Err(WireError::TxQueueFull)
                | Err(WireError::DuplicateTxn) => {}
                Err(e) => {
                    if !delta.grant_valid {
                        delta.wire_error_count = delta.wire_error_count.wrapping_add(1);
                        delta.last_wire_error = pure::wire_error_code(e);
                        delta.grant = PermUpgradeGrant {
                            space: delta.perm_req.space,
                            line_addr: delta.perm_req.line_addr & ((1u64 << PA_BITS) - 1),
                            granted_state: CohState::Invalid,
                            upgrade_id: delta.perm_req.upgrade_id,
                        };
                        delta.grant_valid = true;
                        delta.perm_req_valid = false;
                    }
                }
            }
        } else if delta.demand_count > 0 && link_active {
            // Demand issue carries the PL2 owner identity and
            // no upgrade identity; its completion routes to
            // PL2 exactly once by that identity. Scan oldest
            // first: an entry held only by a live same-line
            // transaction (`DuplicateTxn`) is bypassed by
            // later independent demand, so one hazard does
            // not head-of-line block the queue. A later entry
            // never overtakes an earlier entry for the same
            // (space, line), nor an earlier endpoint-ordered
            // entry for the same target. Slot/queue/link
            // backpressure affects every entry and stops the
            // scan; a malformed shape returns its error
            // completion (held while the done stash is
            // occupied, later independent demand still
            // issues) and leaves the queue exactly once.
            let mut scan = 0usize;
            while scan < delta.demand_count {
                let idx = (delta.demand_head + scan) % 4;
                let mut demand_req = delta.demand_q[idx];
                // Core PA form may be sign-extended; the wire
                // carries the profile PA width. Owner identity,
                // not the address form, correlates completion.
                demand_req.line_addr &= (1u64 << PA_BITS) - 1;
                let mut ordered_behind = false;
                let mut earlier = 0usize;
                while earlier < scan {
                    let old = delta.demand_q[(delta.demand_head + earlier) % 4];
                    let old_line = (old.line_addr & ((1u64 << PA_BITS) - 1)) & !63;
                    if old.space == demand_req.space
                        && old_line == (demand_req.line_addr & !63)
                    {
                        ordered_behind = true;
                    }
                    if old.order == 0b11
                        && demand_req.order == 0b11
                        && old.tgt_valid == demand_req.tgt_valid
                        && (!old.tgt_valid || old.tgt_node == demand_req.tgt_node)
                    {
                        ordered_behind = true;
                    }
                    earlier += 1;
                }
                if ordered_behind {
                    scan += 1;
                    continue;
                }
                demand_req.upgrade_id = 0;
                demand_req.owner_valid = true;
                let (w, r) = pure::ChiSnoopWire::issue_txn_step(wire, demand_req);
                wire = w;
                match r {
                    Ok(_) => {
                        // Remove the issued entry, closing the
                        // gap so age order is preserved.
                        let mut shift = scan;
                        while shift + 1 < delta.demand_count {
                            let dst = (delta.demand_head + shift) % 4;
                            let src = (delta.demand_head + shift + 1) % 4;
                            delta.demand_q[dst] = delta.demand_q[src];
                            shift += 1;
                        }
                        delta.demand_count -= 1;
                        break;
                    }
                    Err(WireError::DuplicateTxn) => {
                        scan += 1;
                    }
                    Err(WireError::LinkDown)
                    | Err(WireError::LinkDeactivating)
                    | Err(WireError::NoTxnSlot)
                    | Err(WireError::TxQueueFull) => break,
                    Err(e) => {
                        if delta.done_valid {
                            scan += 1;
                            continue;
                        }
                        delta.wire_error_count = delta.wire_error_count.wrapping_add(1);
                        delta.last_wire_error = pure::wire_error_code(e);
                        delta.done = WireTxnDone {
                            space: demand_req.space,
                            txn_id: 0,
                            upgrade_id: 0,
                            owner_id: demand_req.owner_id,
                            owner_valid: true,
                            op: demand_req.op,
                            line_addr: demand_req.line_addr,
                            size: demand_req.size,
                            state: CohState::Invalid,
                            dirty_transfer: false,
                            resp_err: RespErr::NonDataError,
                            data_valid: false,
                            line_data: [0; 64],
                            dbid_valid: false,
                            dbid: 0,
                            read_receipt: false,
                        };
                        delta.done_valid = true;
                        let mut shift = scan;
                        while shift + 1 < delta.demand_count {
                            let dst = (delta.demand_head + shift) % 4;
                            let src = (delta.demand_head + shift + 1) % 4;
                            delta.demand_q[dst] = delta.demand_q[src];
                            shift += 1;
                        }
                        delta.demand_count -= 1;
                        break;
                    }
                }
            }
        } else if delta.txn_req_valid && link_active && !delta.ws_pending {
            // Generic issue carries no identity: its
            // completion is a state report, never a grant or
            // a demand completion.
            let mut txn_req = delta.txn_req;
            txn_req.line_addr &= (1u64 << PA_BITS) - 1;
            txn_req.upgrade_id = 0;
            txn_req.owner_valid = false;
            let (w, r) = pure::ChiSnoopWire::issue_txn_step(wire, txn_req);
            wire = w;
            match r {
                Ok(_) => delta.txn_req_valid = false,
                Err(WireError::LinkDown)
                | Err(WireError::LinkDeactivating)
                | Err(WireError::NoTxnSlot)
                | Err(WireError::TxQueueFull)
                | Err(WireError::DuplicateTxn) => {}
                Err(e) => {
                    delta.wire_error_count = delta.wire_error_count.wrapping_add(1);
                    delta.last_wire_error = pure::wire_error_code(e);
                    delta.txn_req_valid = false;
                }
            }
        }
        // Critical-beat drain, one per cycle into the held
        // stash (spec 3.4): a partial fill with a final
        // verdict forwards to PL2 ahead of its completion,
        // with PassDirty folded into the state as for a
        // completion. Backpressure holds the stash; the
        // adapter queue holds the rest.
        if !delta.crit_valid {
            let (w, crit) = pure::ChiSnoopWire::pop_crit_step(wire);
            wire = w;
            if let Some(mut crit) = crit {
                if crit.state == CohState::SharedClean && crit.dirty_transfer {
                    crit.state = CohState::SharedDirty;
                }
                delta.crit = crit;
                delta.crit_valid = true;
            }
        }
        // Exactly-once completion drain, one per cycle: the
        // oldest completion whose routing stash is free
        // (bypass), so a returned-state report held by a
        // full PL2 absent-line join buffer does not stall
        // the demand/grant completions behind it whose
        // install frees a join entry. Same-line order is
        // preserved against held stashes and earlier queued
        // completions; the rest hold in the adapter queue.
        {
            let (w, done) = pure::ChiSnoopWire::take_completion_step(
                wire,
                !delta.grant_valid,
                !delta.update_valid,
                !delta.done_valid,
                [delta.grant_valid, delta.update_valid, delta.done_valid],
                [
                    delta.grant.line_addr,
                    delta.update.line_addr,
                    delta.done.line_addr,
                ],
            );
            wire = w;
            if let Some(done) = done {
                delta.txn_done_count = delta.txn_done_count.wrapping_add(1);
                let failed =
                    done.resp_err == RespErr::DataError || done.resp_err == RespErr::NonDataError;
                // Final permission folds PassDirty into the
                // dirty bit (5.1): SharedClean with dirty
                // transfer is SharedDirty; UniqueDirty and
                // SharedDirty already carry it, Invalid stays.
                let final_state = if done.state == CohState::SharedClean && done.dirty_transfer {
                    CohState::SharedDirty
                } else {
                    done.state
                };
                if done.owner_valid {
                    // Demand completion: PL2 installs/releases
                    // by owner identity; the returned state
                    // folds PassDirty as for a grant.
                    let mut routed = done;
                    routed.state = if failed {
                        CohState::Invalid
                    } else {
                        final_state
                    };
                    delta.done = routed;
                    delta.done_valid = true;
                    if done.data_valid && !failed {
                        delta.fill_count = delta.fill_count.wrapping_add(1);
                        delta.last_fill_addr = done.line_addr;
                        delta.last_fill_state = final_state;
                        delta.last_fill_data = done.line_data;
                    }
                } else if done.upgrade_id != 0 {
                    // The one grant owed to this request,
                    // echoing its identity exactly once.
                    delta.grant = PermUpgradeGrant {
                        space: done.space,
                        line_addr: done.line_addr,
                        granted_state: if failed {
                            CohState::Invalid
                        } else {
                            final_state
                        },
                        upgrade_id: done.upgrade_id,
                    };
                    delta.grant_valid = true;
                } else {
                    if done.data_valid && !failed {
                        delta.fill_count = delta.fill_count.wrapping_add(1);
                        delta.last_fill_addr = done.line_addr;
                        delta.last_fill_state = final_state;
                        delta.last_fill_data = done.line_data;
                    }
                    if final_state != CohState::Invalid && !failed {
                        delta.update = PermUpdate {
                            space: done.space,
                            line_addr: done.line_addr,
                            state: final_state,
                        };
                        delta.update_valid = true;
                    }
                }
            }
        }
        if delta.grant_valid && self.perm_upgrade_grant_out.rdy() {
            self.perm_upgrade_grant_out.call(delta.grant);
            delta.grant_valid = false;
        }
        if delta.update_valid && self.perm_update_out.rdy() {
            self.perm_update_out.call(delta.update);
            delta.update_valid = false;
        }
        if delta.done_valid && self.demand_txn_done_out.rdy() {
            self.demand_txn_done_out.call(delta.done);
            delta.done_valid = false;
        }
        if delta.crit_valid && self.demand_crit_out.rdy() {
            self.demand_crit_out.call(delta.crit);
            delta.crit_valid = false;
        }
        // One DVM part per cycle into PL2 while its intake
        // is ready; backpressure holds the part in the queue.
        if delta.dvm_count > 0 && self.ext_dvm_req_out.rdy() {
            self.ext_dvm_req_out.call(delta.dvm_q[delta.dvm_head]);
            delta.dvm_head = (delta.dvm_head + 1) % 8;
            delta.dvm_count -= 1;
        }
        // One seam request per cycle into PL2, wire first.
        if delta.wire_req_valid && self.ext_snoop_req_out.rdy() {
            self.ext_snoop_req_out.call(delta.wire_req);
            delta.wire_req_valid = false;
        } else if self.pending_req.valid() && self.ext_snoop_req_out.rdy() {
            self.ext_snoop_req_out.call(self.pending_req.peek());
            delta.pop_legacy_req = true;
        }
        // TX send, one flit per channel; a credit is consumed
        // only when the platform sink accepts the flit.
        if self.tx_req_out.rdy() {
            let (w, words) = pure::ChiSnoopWire::pop_tx_req_step(wire);
            wire = w;
            if let Some(words) = words {
                self.tx_req_out.call(words);
            }
        }
        if self.tx_rsp_out.rdy() {
            let (w, word) = pure::ChiSnoopWire::pop_tx_rsp_step(wire);
            wire = w;
            if let Some(word) = word {
                self.tx_rsp_out.call(word);
            }
        }
        if self.tx_dat_out.rdy() {
            let (w, words) = pure::ChiSnoopWire::pop_tx_dat_step(wire);
            wire = w;
            if let Some(words) = words {
                self.tx_dat_out.call(words);
            }
        }
        let (w, pulses) = pure::ChiSnoopWire::take_rx_snp_credit_returns_step(wire);
        wire = w;
        delta.credit_pulses = delta.credit_pulses.saturating_add(pulses);
        if delta.credit_pulses > 0 && self.rx_snp_credit_out.rdy() {
            self.rx_snp_credit_out.call(delta.credit_pulses);
            delta.credit_pulses = 0;
        }
        let (w, pulses) = pure::ChiSnoopWire::take_rx_rsp_credit_returns_step(wire);
        wire = w;
        delta.credit_pulses_rsp = delta.credit_pulses_rsp.saturating_add(pulses);
        if delta.credit_pulses_rsp > 0 && self.rx_rsp_credit_out.rdy() {
            self.rx_rsp_credit_out.call(delta.credit_pulses_rsp);
            delta.credit_pulses_rsp = 0;
        }
        let (w, pulses) = pure::ChiSnoopWire::take_rx_dat_credit_returns_step(wire);
        wire = w;
        delta.credit_pulses_dat = delta.credit_pulses_dat.saturating_add(pulses);
        if delta.credit_pulses_dat > 0 && self.rx_dat_credit_out.rdy() {
            self.rx_dat_credit_out.call(delta.credit_pulses_dat);
            delta.credit_pulses_dat = 0;
        }
        // Link state observation: mirror the adapter state
        // and completed count, and emit each change. Owed
        // credit returns flush from the adapter into the
        // credit-pulse stashes above before `Down` can
        // complete; pulse emission itself may lag sink
        // readiness in the stash.
        delta.link_state = pure::ChiSnoopWire::link_state(wire);
        delta.link_deactivations_completed = wire.link_deactivations_completed;
        if delta.link_state != self.state_link_state {
            delta.link_state_out = delta.link_state;
            delta.link_state_out_valid = true;
        }
        if delta.link_state_out_valid && self.link_state_out.rdy() {
            self.link_state_out.call(delta.link_state_out);
            delta.link_state_out_valid = false;
        }
        delta.platform_binding = pure::ChiSnoopWire::binding(wire);
        delta.wire = wire;
        self.next_delta.set(delta);
    }
    #[commit]
    pub fn commit(&mut self) {
        if let Some(delta) = self.next_delta.try_consume() {
            self.state_wire = delta.wire;
            if delta.pop_legacy_req {
                let _ = self.pending_req.try_consume();
            }
            if delta.pop_rx_snp {
                let _ = self.pending_rx_snp.try_consume();
            }
            if delta.pop_rx_rsp {
                let _ = self.pending_rx_rsp.try_consume();
            }
            if delta.pop_rx_dat {
                let _ = self.pending_rx_dat.try_consume();
            }
            if delta.pop_link_cmd {
                let _ = self.pending_link_cmd.try_consume();
            }
            if delta.pop_ws_done {
                let _ = self.pending_ws_done.try_consume();
            }
            self.state_ws_pending = delta.ws_pending;
            self.st_ws_req_hold = delta.ws_req_hold;
            self.st_ws_resume_hold = delta.ws_resume_hold;
            self.state_ws_done_count = delta.ws_done_count;
            self.state_ws_refused_count = delta.ws_refused_count;
            if delta.pop_config {
                let _ = self.pending_config.try_consume();
            }
            if delta.pop_platform {
                let _ = self.pending_platform.try_consume();
            }
            self.state_platform_binding = delta.platform_binding;
            self.state_endpoint_cfg_refused_count = delta.endpoint_cfg_refused_count;
            if delta.pop_endpoint_cfg {
                let _ = self.pending_endpoint_cfg.try_consume();
            }
            if delta.pop_perm_req {
                let _ = self.pending_perm_req.try_consume();
            }
            if delta.pop_txn_req {
                let _ = self.pending_txn_req.try_consume();
            }
            if delta.pop_demand_req {
                let _ = self.pending_demand_req.try_consume();
            }
            if delta.pop_tx_req_credit {
                let _ = self.pending_tx_req_credit.try_consume();
            }
            if delta.resp_pop && self.st_resp_count > 0 {
                self.st_resp_head = (self.st_resp_head + 1) % 8;
                self.st_resp_count -= 1;
            }
            self.st_wire_req_valid = delta.wire_req_valid;
            self.st_wire_req = delta.wire_req;
            self.st_dvm_q = delta.dvm_q;
            self.st_dvm_head = delta.dvm_head;
            self.st_dvm_count = delta.dvm_count;
            self.state_dvm_queue_len = delta.dvm_count;
            self.state_dvm_part_count = delta.dvm_part_count;
            self.st_dvm_resp_q = delta.dvm_resp_q;
            self.st_dvm_resp_head = delta.dvm_resp_head;
            self.st_dvm_resp_count = delta.dvm_resp_count;
            self.st_dvm_log_valid = delta.dvm_log_valid;
            self.st_dvm_log = delta.dvm_log;
            self.state_dvm_resp_count = delta.dvm_resp_done_count;
            self.state_last_dvm_id = delta.last_dvm_id;
            self.state_last_dvm_op = delta.last_dvm_op;
            self.state_dvm_overflow = delta.dvm_overflow;
            self.st_perm_req_valid = delta.perm_req_valid;
            self.st_perm_req = delta.perm_req;
            self.st_txn_req_valid = delta.txn_req_valid;
            self.st_txn_req = delta.txn_req;
            self.st_demand_q = delta.demand_q;
            self.st_demand_head = delta.demand_head;
            self.st_demand_count = delta.demand_count;
            self.state_demand_queue_len = delta.demand_count;
            self.st_done_valid = delta.done_valid;
            self.st_done = delta.done;
            self.st_crit_valid = delta.crit_valid;
            self.st_crit = delta.crit;
            self.st_grant_valid = delta.grant_valid;
            self.st_grant = delta.grant;
            self.st_update_valid = delta.update_valid;
            self.st_update = delta.update;
            self.state_credit_pulses = delta.credit_pulses;
            self.state_credit_pulses_rsp = delta.credit_pulses_rsp;
            self.state_credit_pulses_dat = delta.credit_pulses_dat;
            self.state_link_state = delta.link_state;
            self.state_link_deactivations_completed = delta.link_deactivations_completed;
            self.st_link_state_out_valid = delta.link_state_out_valid;
            self.st_link_state_out = delta.link_state_out;
            self.state_wire_error_count = delta.wire_error_count;
            self.state_last_wire_error = delta.last_wire_error;
            self.state_txn_done_count = delta.txn_done_count;
            self.state_fill_count = delta.fill_count;
            self.state_last_fill_addr = delta.last_fill_addr;
            self.state_last_fill_state = delta.last_fill_state;
            self.state_last_fill_data = delta.last_fill_data;
        }
        for resp in self.q_dvm_resp.drain() {
            if self.st_dvm_resp_count < 8 {
                let tail = (self.st_dvm_resp_head + self.st_dvm_resp_count) % 8;
                self.st_dvm_resp_q[tail] = resp;
                self.st_dvm_resp_count += 1;
            } else {
                // The callee ready gate bounds accepted
                // completions to the queue; counted if a
                // direct drive ever overruns it.
                self.state_dvm_overflow = self.state_dvm_overflow.wrapping_add(1);
            }
        }
        for resp in self.q_resp.drain() {
            self.state_resp_count = self.state_resp_count.wrapping_add(1);
            self.state_last_resp = resp;
            if self.st_resp_count < 8 {
                let tail = (self.st_resp_head + self.st_resp_count) % 8;
                self.st_resp_q[tail] = resp;
                self.st_resp_count += 1;
            } else {
                self.state_resp_overflow = self.state_resp_overflow.wrapping_add(1);
            }
        }
    }
}

/// Named legacy sink for PL2's standalone/TB memory port in
/// the composed CPU: demand traffic crosses the CHI wire, so
/// this count must stay zero; the port is bound here only to
/// satisfy elaboration and to make any legacy use observable.
#[cl_component]
pub struct PL2LegacyMemSinkCL {
    #[state(default = 0)]
    pub state_req_count: u64,
    #[pending]
    q: PendingBatch<PL2MemReq, 4>,
}
impl PL2LegacyMemSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl PL2LegacyMemSinkCL {
    #[callee]
    pub fn pl2_mem_req_in(&mut self, _req: PL2MemReq) {
        self.q.push(_req);
    }
    #[commit]
    pub fn commit(&mut self) {
        for _req in self.q.drain() {
            self.state_req_count = self.state_req_count.wrapping_add(1);
        }
    }
}

/// Default platform sink for the CHI wire port in the composed
/// CPU: counts TX flits and credit pulses, retains the last
/// of each, and records link-state changes (a `Down`
/// emission is one completed deactivation), until a
/// platform/testbench binding replaces it (last bind wins,
/// as with the PL2 return hint).
#[cl_component]
pub struct ChiWireSinkCL {
    #[state(default = 0)]
    pub state_tx_req_count: u64,
    #[state(default = [0; 2])]
    pub state_last_tx_req: [u64; 2],
    #[state(default = 0)]
    pub state_tx_rsp_count: u64,
    #[state(default = 0)]
    pub state_last_tx_rsp: u64,
    #[state(default = 0)]
    pub state_tx_dat_count: u64,
    #[state(default = [0; 6])]
    pub state_last_tx_dat: [u64; 6],
    #[state(default = 0)]
    pub state_credit_pulses: u64,
    #[state(default = 0)]
    pub state_credit_pulses_rsp: u64,
    #[state(default = 0)]
    pub state_credit_pulses_dat: u64,
    #[state(default = LinkState::Down)]
    pub state_link_state: LinkState,
    #[state(default = 0)]
    pub state_link_deactivation_count: u64,
    /// Warm-shutdown requests/resumes sunk standalone (the
    /// composed CPU binds them to PL2 instead).
    #[state(default = 0)]
    pub state_ws_req_count: u64,
    #[state(default = 0)]
    pub state_ws_resume_count: u64,
    #[pending]
    q_req: PendingBatch<[u64; 2], 4>,
    #[pending]
    q_ws_req: PendingBatch<(), 4>,
    #[pending]
    q_ws_resume: PendingBatch<(), 4>,
    #[pending]
    q_rsp: PendingBatch<u64, 4>,
    #[pending]
    q_dat: PendingBatch<[u64; 6], 4>,
    #[pending]
    q_credit: PendingBatch<u8, 4>,
    #[pending]
    q_credit_rsp: PendingBatch<u8, 4>,
    #[pending]
    q_credit_dat: PendingBatch<u8, 4>,
    #[pending]
    q_link_state: PendingBatch<LinkState, 4>,
}
impl ChiWireSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ChiWireSinkCL {
    #[callee]
    pub fn tx_req_in(&mut self, words: [u64; 2]) {
        self.q_req.push(words);
    }
    #[callee]
    pub fn tx_rsp_in(&mut self, word: u64) {
        self.q_rsp.push(word);
    }
    #[callee]
    pub fn tx_dat_in(&mut self, words: [u64; 6]) {
        self.q_dat.push(words);
    }
    #[callee]
    pub fn credit_in(&mut self, pulses: u8) {
        self.q_credit.push(pulses);
    }
    #[callee]
    pub fn credit_rsp_in(&mut self, pulses: u8) {
        self.q_credit_rsp.push(pulses);
    }
    #[callee]
    pub fn credit_dat_in(&mut self, pulses: u8) {
        self.q_credit_dat.push(pulses);
    }
    #[callee]
    pub fn link_state_in(&mut self, state: LinkState) {
        self.q_link_state.push(state);
    }
    #[callee]
    pub fn warm_shutdown_req_in(&mut self, _req: ()) {
        self.q_ws_req.push(());
    }
    #[callee]
    pub fn warm_shutdown_resume_in(&mut self, _req: ()) {
        self.q_ws_resume.push(());
    }
    #[commit]
    pub fn commit(&mut self) {
        for words in self.q_req.drain() {
            self.state_tx_req_count = self.state_tx_req_count.wrapping_add(1);
            self.state_last_tx_req = words;
        }
        for word in self.q_rsp.drain() {
            self.state_tx_rsp_count = self.state_tx_rsp_count.wrapping_add(1);
            self.state_last_tx_rsp = word;
        }
        for words in self.q_dat.drain() {
            self.state_tx_dat_count = self.state_tx_dat_count.wrapping_add(1);
            self.state_last_tx_dat = words;
        }
        for pulses in self.q_credit.drain() {
            self.state_credit_pulses = self.state_credit_pulses.wrapping_add(pulses as u64);
        }
        for pulses in self.q_credit_rsp.drain() {
            self.state_credit_pulses_rsp = self.state_credit_pulses_rsp.wrapping_add(pulses as u64);
        }
        for pulses in self.q_credit_dat.drain() {
            self.state_credit_pulses_dat = self.state_credit_pulses_dat.wrapping_add(pulses as u64);
        }
        for _ in self.q_ws_req.drain() {
            self.state_ws_req_count = self.state_ws_req_count.wrapping_add(1);
        }
        for _ in self.q_ws_resume.drain() {
            self.state_ws_resume_count = self.state_ws_resume_count.wrapping_add(1);
        }
        for state in self.q_link_state.drain() {
            self.state_link_state = state;
            if state == LinkState::Down {
                self.state_link_deactivation_count =
                    self.state_link_deactivation_count.wrapping_add(1);
            }
        }
    }
}

/// DVM participant merge (PL2 spec 5.3): the composed CPU's
/// real TLBI barrier, ICache flush and BTB flush each have a
/// local source (platform TLBI request, Fetch `fence.i`, BAC
/// serialize flush) and a PL2 DVM source, but one callee and
/// an identity-free completion. This adapter is the single
/// calling action for each participant and tracks request
/// origin, so a completion is routed only to its originator:
/// a local completion never completes a DVM operation and a
/// DVM completion never reports as a local one.
///
/// - TLBI: per thread, one active barrier plus one queued
///   barrier, each an origin mask (bit 0 local, bit 1 DVM).
///   A request during a barrier coalesces into the queued
///   barrier exactly as the controller itself coalesces, and
///   the queued sweep starts after every coalesced request,
///   so one completion may report to both origins. A DVM
///   thread id outside `NT` is a protocol error: counted,
///   never forwarded (the controller would assert), and the
///   DVM slot stays live rather than completing falsely.
/// - ICache flush: a four-entry origin-tagged queue, one
///   flush outstanding; the ack routes to the originator.
///   Serializing flushes is free: flush is a rare maintenance
///   operation and Fetch does not wait on the ack.
/// - BTB flush: invalidate-all with no ack port; local and
///   DVM requests pending in the same cycle coalesce into
///   one flush, which satisfies both.
/// - `ext_dvm_resp` is wire-encoded by `SnoopPortCL` as
///   SnpResp Resp=I; the count/last log here receives a
///   forwarded copy of each completion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct DvmParticipantDelta<const NT: usize> {
    tlbi_active: [u8; NT],
    tlbi_queued: [u8; NT],
    tlbi_fwd: [bool; NT],
    tlbi_complete_hold: [usize; 16],
    tlbi_complete_len: usize,
    ic_q: [(ICacheFlushReq, bool); 4],
    ic_q_len: usize,
    ic_out_valid: bool,
    ic_out_dvm: bool,
    ic_ack_hold: bool,
    bp_local_hold: bool,
    bp_dvm_hold: bool,
    tlbi_local_done: u64,
    tlbi_dvm_done: u64,
    ic_local_done: u64,
    ic_dvm_done: u64,
    bp_fwd: u64,
    bp_dvm_fwd: u64,
}

#[cl_component]
pub struct DvmParticipantCL<const NT: usize = 1> {
    #[state(default = [0; NT])]
    st_tlbi_active: [u8; NT],
    #[state(default = [0; NT])]
    st_tlbi_queued: [u8; NT],
    #[state(default = [false; NT])]
    st_tlbi_fwd: [bool; NT],
    #[state(default = [0; 16])]
    st_tlbi_complete_hold: [usize; 16],
    #[state(default = 0)]
    st_tlbi_complete_len: usize,
    #[state(default = [(ICACHE_FLUSH_REQ_EMPTY, false); 4])]
    st_ic_q: [(ICacheFlushReq, bool); 4],
    #[state(default = 0)]
    st_ic_q_len: usize,
    #[state(default = false)]
    st_ic_out_valid: bool,
    #[state(default = false)]
    st_ic_out_dvm: bool,
    #[state(default = false)]
    st_ic_ack_hold: bool,
    #[state(default = false)]
    st_bp_local_hold: bool,
    #[state(default = false)]
    st_bp_dvm_hold: bool,
    #[state(default = 0)]
    pub state_bad_tid: u64,
    #[state(default = 0)]
    pub state_tlbi_local_done: u64,
    #[state(default = 0)]
    pub state_tlbi_dvm_done: u64,
    #[state(default = 0)]
    pub state_ic_local_done: u64,
    #[state(default = 0)]
    pub state_ic_dvm_done: u64,
    #[state(default = 0)]
    pub state_bp_fwd: u64,
    #[state(default = 0)]
    pub state_bp_dvm_fwd: u64,
    #[state(default = 0)]
    pub state_dvm_resp_count: u64,
    #[state(default = 0)]
    pub state_last_dvm_id: u16,
    #[state(default = 0)]
    pub state_last_dvm_op: u8,
    #[state(default = 0)]
    pub state_overflow: u64,
    // Every intake is registered: the adapter sits on paths
    // that loop back through ICache/MMU/PL2 and Fetch/BAC in
    // one cycle, so no bypass edge may enter its once.
    #[pending]
    pending_local_tlbi: Pending<usize>,
    #[pending]
    pending_dvm_tlbi: Pending<usize>,
    #[pending]
    pending_local_ic: Pending<ICacheFlushReq>,
    #[pending]
    pending_dvm_ic: Pending<ICacheFlushReq>,
    #[pending]
    pending_local_bp: Pending<BTBFlushReq>,
    #[pending]
    pending_dvm_bp: Pending<BTBFlushReq>,
    #[pending]
    q_tlbi_complete: PendingBatch<usize, 8>,
    #[pending]
    q_ic_ack: PendingBatch<ICacheFlushAck, 2>,
    #[pending]
    q_dvm_resp: PendingBatch<ExtDvmResp, 4>,
    #[pending]
    next_delta: Pending<DvmParticipantDelta<NT>>,
    #[caller]
    pub tlbi_req_out: Caller<usize, ()>,
    #[caller]
    pub local_tlbi_complete_out: Caller<usize, ()>,
    #[caller]
    pub dvm_tlbi_complete_out: Caller<usize, ()>,
    #[caller]
    pub ic_flush_out: Caller<ICacheFlushReq, ()>,
    #[caller]
    pub local_ic_ack_out: Caller<ICacheFlushAck, ()>,
    #[caller]
    pub dvm_ic_ack_out: Caller<ICacheFlushAck, ()>,
    #[caller]
    pub bp_flush_out: Caller<BTBFlushReq, ()>,
}

impl<const NT: usize> DvmParticipantCL<NT> {
    pub fn construct() -> Self {
        assert!(NT >= 1, "DvmParticipantCL: NT must be >= 1");
        Self::cl_new()
    }
}

#[cl_impl]
impl<const NT: usize> DvmParticipantCL<NT> {
    /// Local (platform) TLBI barrier request; the composed
    /// entry point that replaces driving the controller
    /// directly, so origin tracking sees every barrier.
    #[callee(rdy = !self.pending_local_tlbi.valid())]
    pub fn local_tlbi_req_in(&mut self, tid: usize) {
        self.pending_local_tlbi.set(tid);
    }
    #[callee(rdy = !self.pending_dvm_tlbi.valid())]
    pub fn dvm_tlbi_req_in(&mut self, tid: usize) {
        self.pending_dvm_tlbi.set(tid);
    }
    #[callee]
    pub fn tlbi_complete_in(&mut self, tid: usize) {
        self.q_tlbi_complete.push(tid);
    }
    #[callee(rdy = !self.pending_local_ic.valid() && self.st_ic_q_len < 3)]
    pub fn local_ic_flush_in(&mut self, req: ICacheFlushReq) {
        self.pending_local_ic.set(req);
    }
    #[callee(rdy = !self.pending_dvm_ic.valid() && self.st_ic_q_len < 3)]
    pub fn dvm_ic_flush_in(&mut self, req: ICacheFlushReq) {
        self.pending_dvm_ic.set(req);
    }
    #[callee]
    pub fn ic_flush_ack_in(&mut self, ack: ICacheFlushAck) {
        self.q_ic_ack.push(ack);
    }
    #[callee(rdy = !self.pending_local_bp.valid())]
    pub fn local_bp_flush_in(&mut self, req: BTBFlushReq) {
        self.pending_local_bp.set(req);
    }
    #[callee(rdy = !self.pending_dvm_bp.valid())]
    pub fn dvm_bp_flush_in(&mut self, req: BTBFlushReq) {
        self.pending_dvm_bp.set(req);
    }
    #[callee(rdy = self.q_dvm_resp.len() < 4)]
    pub fn ext_dvm_resp_in(&mut self, resp: ExtDvmResp) {
        self.q_dvm_resp.push(resp);
    }
    #[once]
    pub fn up_forward(&mut self) {
        let mut d = DvmParticipantDelta {
            tlbi_active: self.st_tlbi_active,
            tlbi_queued: self.st_tlbi_queued,
            tlbi_fwd: self.st_tlbi_fwd,
            tlbi_complete_hold: self.st_tlbi_complete_hold,
            tlbi_complete_len: self.st_tlbi_complete_len,
            ic_q: self.st_ic_q,
            ic_q_len: self.st_ic_q_len,
            ic_out_valid: self.st_ic_out_valid,
            ic_out_dvm: self.st_ic_out_dvm,
            ic_ack_hold: self.st_ic_ack_hold,
            bp_local_hold: self.st_bp_local_hold,
            bp_dvm_hold: self.st_bp_dvm_hold,
            tlbi_local_done: self.state_tlbi_local_done,
            tlbi_dvm_done: self.state_tlbi_dvm_done,
            ic_local_done: self.state_ic_local_done,
            ic_dvm_done: self.state_ic_dvm_done,
            bp_fwd: self.state_bp_fwd,
            bp_dvm_fwd: self.state_bp_dvm_fwd,
        };
        // TLBI completions first: promote the queued barrier
        // before new intake coalesces behind it.
        let mut ci = 0usize;
        while ci < d.tlbi_complete_len {
            let tid = d.tlbi_complete_hold[ci];
            let mask = if tid < NT { d.tlbi_active[tid] } else { 0 };
            let local_ok = mask & 1 == 0 || self.local_tlbi_complete_out.rdy();
            let dvm_ok = mask & 2 == 0 || self.dvm_tlbi_complete_out.rdy();
            if !local_ok || !dvm_ok {
                break;
            }
            if mask & 1 != 0 {
                self.local_tlbi_complete_out.call(tid);
                d.tlbi_local_done = d.tlbi_local_done.wrapping_add(1);
            }
            if mask & 2 != 0 {
                self.dvm_tlbi_complete_out.call(tid);
                d.tlbi_dvm_done = d.tlbi_dvm_done.wrapping_add(1);
            }
            if tid < NT {
                d.tlbi_active[tid] = d.tlbi_queued[tid];
                d.tlbi_queued[tid] = 0;
                if d.tlbi_active[tid] != 0 {
                    d.tlbi_fwd[tid] = true;
                }
            }
            ci += 1;
        }
        if ci > 0 {
            let mut i = 0usize;
            while i + ci < d.tlbi_complete_len {
                d.tlbi_complete_hold[i] = d.tlbi_complete_hold[i + ci];
                i += 1;
            }
            d.tlbi_complete_len -= ci;
        }
        let mut tid = 0usize;
        while tid < NT {
            if d.tlbi_fwd[tid] && self.tlbi_req_out.rdy() {
                self.tlbi_req_out.call(tid);
                d.tlbi_fwd[tid] = false;
            }
            tid += 1;
        }
        // ICache flush ack: route to the originator only.
        if d.ic_ack_hold {
            let routed = if d.ic_out_valid && d.ic_out_dvm {
                if self.dvm_ic_ack_out.rdy() {
                    self.dvm_ic_ack_out.call(ICacheFlushAck { flush_ack: true });
                    d.ic_dvm_done = d.ic_dvm_done.wrapping_add(1);
                    true
                } else {
                    false
                }
            } else if self.local_ic_ack_out.rdy() {
                self.local_ic_ack_out
                    .call(ICacheFlushAck { flush_ack: true });
                d.ic_local_done = d.ic_local_done.wrapping_add(1);
                true
            } else {
                false
            };
            if routed {
                d.ic_ack_hold = false;
                d.ic_out_valid = false;
                d.ic_out_dvm = false;
            }
        }
        if !d.ic_out_valid && d.ic_q_len > 0 && self.ic_flush_out.rdy() {
            let (req, dvm) = d.ic_q[0];
            self.ic_flush_out.call(req);
            let mut i = 0usize;
            while i + 1 < d.ic_q_len {
                d.ic_q[i] = d.ic_q[i + 1];
                i += 1;
            }
            d.ic_q_len -= 1;
            d.ic_out_valid = true;
            d.ic_out_dvm = dvm;
        }
        // BTB flush merge: invalidate-all coalesces.
        if (d.bp_local_hold || d.bp_dvm_hold) && self.bp_flush_out.rdy() {
            self.bp_flush_out.call(BTBFlushReq { valid: true });
            d.bp_fwd = d.bp_fwd.wrapping_add(1);
            if d.bp_dvm_hold {
                d.bp_dvm_fwd = d.bp_dvm_fwd.wrapping_add(1);
            }
            d.bp_local_hold = false;
            d.bp_dvm_hold = false;
        }
        self.next_delta.set(d);
    }
    #[commit]
    pub fn commit(&mut self) {
        if let Some(d) = self.next_delta.try_consume() {
            self.st_tlbi_active = d.tlbi_active;
            self.st_tlbi_queued = d.tlbi_queued;
            self.st_tlbi_fwd = d.tlbi_fwd;
            self.st_tlbi_complete_hold = d.tlbi_complete_hold;
            self.st_tlbi_complete_len = d.tlbi_complete_len;
            self.st_ic_q = d.ic_q;
            self.st_ic_q_len = d.ic_q_len;
            self.st_ic_out_valid = d.ic_out_valid;
            self.st_ic_out_dvm = d.ic_out_dvm;
            self.st_ic_ack_hold = d.ic_ack_hold;
            self.st_bp_local_hold = d.bp_local_hold;
            self.st_bp_dvm_hold = d.bp_dvm_hold;
            self.state_tlbi_local_done = d.tlbi_local_done;
            self.state_tlbi_dvm_done = d.tlbi_dvm_done;
            self.state_ic_local_done = d.ic_local_done;
            self.state_ic_dvm_done = d.ic_dvm_done;
            self.state_bp_fwd = d.bp_fwd;
            self.state_bp_dvm_fwd = d.bp_dvm_fwd;
        }
        // Registered intake merges after the once delta, so a
        // request arriving in a completion cycle coalesces
        // behind the promoted barrier (an extra sweep, never
        // a missed one). TLBI origin: local bit 0, DVM bit 1.
        if let Some(tid) = self.pending_local_tlbi.try_consume() {
            if tid < NT {
                if self.st_tlbi_active[tid] == 0 {
                    self.st_tlbi_active[tid] = 1;
                    self.st_tlbi_fwd[tid] = true;
                } else {
                    self.st_tlbi_queued[tid] |= 1;
                }
            } else {
                self.state_bad_tid = self.state_bad_tid.wrapping_add(1);
            }
        }
        if let Some(tid) = self.pending_dvm_tlbi.try_consume() {
            if tid < NT {
                if self.st_tlbi_active[tid] == 0 {
                    self.st_tlbi_active[tid] = 2;
                    self.st_tlbi_fwd[tid] = true;
                } else {
                    self.st_tlbi_queued[tid] |= 2;
                }
            } else {
                self.state_bad_tid = self.state_bad_tid.wrapping_add(1);
            }
        }
        if let Some(req) = self.pending_local_ic.try_consume() {
            if self.st_ic_q_len < 4 {
                self.st_ic_q[self.st_ic_q_len] = (req, false);
                self.st_ic_q_len += 1;
            } else {
                self.state_overflow = self.state_overflow.wrapping_add(1);
            }
        }
        if let Some(req) = self.pending_dvm_ic.try_consume() {
            if self.st_ic_q_len < 4 {
                self.st_ic_q[self.st_ic_q_len] = (req, true);
                self.st_ic_q_len += 1;
            } else {
                self.state_overflow = self.state_overflow.wrapping_add(1);
            }
        }
        if self.pending_local_bp.try_consume().is_some() {
            self.st_bp_local_hold = true;
        }
        if self.pending_dvm_bp.try_consume().is_some() {
            self.st_bp_dvm_hold = true;
        }
        for tid in self.q_tlbi_complete.drain() {
            if self.st_tlbi_complete_len < 16 {
                self.st_tlbi_complete_hold[self.st_tlbi_complete_len] = tid;
                self.st_tlbi_complete_len += 1;
            } else {
                self.state_overflow = self.state_overflow.wrapping_add(1);
            }
        }
        for _ack in self.q_ic_ack.drain() {
            if self.st_ic_ack_hold {
                self.state_overflow = self.state_overflow.wrapping_add(1);
            }
            self.st_ic_ack_hold = true;
        }
        for resp in self.q_dvm_resp.drain() {
            self.state_dvm_resp_count = self.state_dvm_resp_count.wrapping_add(1);
            self.state_last_dvm_id = resp.dvm_id;
            self.state_last_dvm_op = resp.op;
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
    const LANES: usize = MAX_FETCH_REQ_PER_CYCLE,
    const IC_TWB: usize = ICACHE_TWB_SIZE,
    const IC_RESP: usize = ICACHE_RESP_DEPTH,
    const IC_BANKS: usize = ICACHE_NUM_BANKS,
    const IC_BANK_SETS: usize = ICACHE_BANK_SETS,
    const PAIR_ENABLE: bool = PAIR_ENABLE_DEFAULT,
    const FTQ_N: usize = FTQ_ENTRIES,
    const TRACE_ENABLE: bool = TRACE_ENABLE_DEFAULT,
    const ORD_DECODE_W: usize = MAX_WIDTH,
> {
    pub core: O3Core<NT, ROB_SZ, LQ_SZ, SQ_SZ, L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED, LANES, PAIR_ENABLE, FTQ_N, TRACE_ENABLE, ORD_DECODE_W>,
    pub icache: CompHandle<ICacheV2CL<4, 2, CACHE_BLK_SIZE, 4, 8, IC_TWB, IC_RESP, LANES, IC_BANKS, IC_BANK_SETS>>,
    pub mmu: CompHandle<MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7, 1, NT, LANES>>,
    pub l1d:
        CompHandle<L1DCacheCL<64, 8, DCACHE_READ_PORTS, RESPONSE_BUFFER_DEPTH, L1D_NUM_SBUF_LINES>>,
    pub pl2: CompHandle<PL2CacheCL<2048, 8, 128, 8, 8, 16, 8, DCACHE_READ_PORTS, L2_HIT_LAT, 64, 2, 4, 256, 2, 128>>,
    pub cache_ctrl: CompHandle<CacheCtrlCL<8, CACHE_BLK_SIZE>>,
    pub bridge: CompHandle<O3CpuBridgeCL<LANES, TRACE_ENABLE>>,
    /// Composed paired-load direct DTLB lane (ADR-0005/0010):
    /// Parent direct requests merge with the legacy bridge
    /// translation stream here, off the registered bridge
    /// queues, with three reserved MMU load lanes and a
    /// disjoint direct tag space.
    pub direct_lane: CompHandle<DirectDtlbLaneCL<NT>>,
    /// PL2 residual service boundary sink: order-cut completion
    /// routes to the LSQ (rebound in build); only the return
    /// hint stays counted here.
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
    /// Drive local barriers through `dvm_participant`
    /// (`local_tlbi_req_in`) so DVM and local completions stay
    /// origin-separated; local completion reports land in
    /// `tlbi_complete_sink`.
    pub tlbi: CompHandle<TlbiControllerCL<NT>>,
    pub tlbi_complete_sink: CompHandle<TidSinkCL>,
    /// DVM participant merge (PL2 spec 5.3): real TLBI/ICache/
    /// BTB participants with origin-tracked completions;
    /// `ext_dvm_resp` wire-encodes in `snoop_port` and a copy
    /// lands in the count/last log here.
    pub dvm_participant: CompHandle<DvmParticipantCL<NT>>,
    /// CHI wire port (PL2 spec 5.1-5.3): drive
    /// `rx_snp_in`/`rx_rsp_in`/`rx_dat_in` after
    /// `chi_config_in`/`chi_link_cmd_in`; TXREQ/TXRSP/TXDAT
    /// and credit pulses leave on its callers, bound to
    /// `chi_wire_sink` until rebound.
    pub snoop_port: CompHandle<SnoopPortCL>,
    pub chi_wire_sink: CompHandle<ChiWireSinkCL>,
    /// Legacy PL2 memory-port sink (standalone/TB form only;
    /// count stays zero in composition, sole external wire).
    pub pl2_legacy_mem_sink: CompHandle<PL2LegacyMemSinkCL>,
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
        const LANES: usize,
        const IC_TWB: usize,
        const IC_RESP: usize,
        const IC_BANKS: usize,
        const IC_BANK_SETS: usize,
        const PAIR_ENABLE: bool,
        const FTQ_N: usize,
        const TRACE_ENABLE: bool,
        const ORD_DECODE_W: usize,
    > O3Cpu<NT, ROB_SZ, LQ_SZ, SQ_SZ, L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED, PREFETCH_PORT, LANES, IC_TWB, IC_RESP, IC_BANKS, IC_BANK_SETS, PAIR_ENABLE, FTQ_N, TRACE_ENABLE, ORD_DECODE_W>
{
    pub fn build(sim: &mut Sim, prefix: &str, trap_latency: usize, ipred_enabled: bool) -> Self {
        type IcT<const TWB: usize, const RD: usize, const L: usize, const B: usize, const BS: usize> =
            ICacheV2CL<4, 2, CACHE_BLK_SIZE, 4, 8, TWB, RD, L, B, BS>;
        type MmuT<const N: usize, const L: usize> =
            MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7, 1, N, L>;
        type L1dT = L1DCacheCL<64, 8, DCACHE_READ_PORTS, RESPONSE_BUFFER_DEPTH, L1D_NUM_SBUF_LINES>;
        type Pl2T = PL2CacheCL<2048, 8, 128, 8, 8, 16, 8, DCACHE_READ_PORTS, L2_HIT_LAT, 64, 2, 4, 256, 2, 128>;
        type CcT = CacheCtrlCL<8, CACHE_BLK_SIZE>;
        type BrT<const L: usize, const TE: bool> = O3CpuBridgeCL<L, TE>;

        let core =
            O3Core::<NT, ROB_SZ, LQ_SZ, SQ_SZ, L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED, LANES, PAIR_ENABLE, FTQ_N, TRACE_ENABLE, ORD_DECODE_W>::build(
                sim,
                &format!("{prefix}_core"),
                trap_latency,
                ipred_enabled,
            );
        let mut ic_comp = IcT::<IC_TWB, IC_RESP, LANES, IC_BANKS, IC_BANK_SETS>::construct();
        if TRACE_ENABLE {
            ic_comp.enable_trace_revoke();
        }
        let icache = sim.add_named(&format!("{prefix}_icache"), ic_comp);
        let mmu = sim.add_named(&format!("{prefix}_mmu"), MmuT::<NT, LANES>::construct());
        // Platform PMA injection (LSQ Block section 2.5,
        // MMU spec section 3.2): the composed core
        // classifies against the Sail platform map, not
        // the all-cacheable construction default. A
        // testbench can replace `pma_regions` after build;
        // reset restores the construction default, so a
        // testbench that resets re-injects (MMU spec
        // section 4.17).
        mmu.borrow_mut().pma_regions = PMA_TABLE_PLATFORM;
        let l1d = sim.add_named(&format!("{prefix}_l1d"), L1dT::construct());
        let pl2 = sim.add_named(&format!("{prefix}_pl2"), Pl2T::construct_demand_wire());
        let cache_ctrl = sim.add_named(&format!("{prefix}_cctrl"), CcT::construct());
        let bridge = sim.add_named(&format!("{prefix}_bridge"), BrT::<LANES, TRACE_ENABLE>::construct());
        let direct_lane = sim.add_named(
            &format!("{prefix}_direct_dtlb_lane"),
            DirectDtlbLaneCL::<NT>::construct(),
        );
        let pl2_service_sink = sim.add_named(
            &format!("{prefix}_pl2_service_sink"),
            PL2ServiceSinkCL::construct(),
        );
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
        let tlbi_complete_sink =
            sim.add_named(&format!("{prefix}_tlbi_complete"), TidSinkCL::construct());
        let snoop_port = sim.add_named(&format!("{prefix}_snoop_port"), SnoopPortCL::construct());
        let chi_wire_sink = sim.add_named(
            &format!("{prefix}_chi_wire_sink"),
            ChiWireSinkCL::construct(),
        );
        let pl2_legacy_mem_sink = sim.add_named(
            &format!("{prefix}_pl2_legacy_mem_sink"),
            PL2LegacyMemSinkCL::construct(),
        );
        bind(
            &mut pl2.borrow_mut().pl2_mem_req,
            &pl2_legacy_mem_sink,
            PL2LegacyMemSinkCL::pl2_mem_req_in_ref(),
        );
        let dvm_participant = sim.add_named(
            &format!("{prefix}_dvm_participant"),
            DvmParticipantCL::<NT>::construct(),
        );
        // DVM participants are real (PL2 spec 5.3): the sink
        // auto-completion callers move to the ack sink so each
        // PL2 completion callee keeps exactly one calling
        // action (the participant adapter). The permission
        // upgrade likewise moves to the TXREQ CleanUnique
        // transaction in the wire port (bound below); the
        // sink auto-grant caller moves to the ack sink.
        {
            let mut sk = pl2_service_sink.borrow_mut();
            bind(
                &mut sk.dvm_tlbi_complete_out,
                &pl2_ack_sink,
                PL2AckSinkCL::dvm_tlbi_complete_in_ref(),
            );
            bind(
                &mut sk.dvm_ic_flush_ack_out,
                &pl2_ack_sink,
                PL2AckSinkCL::dvm_ic_flush_ack_in_ref(),
            );
            bind(
                &mut sk.perm_upgrade_grant_out,
                &pl2_ack_sink,
                PL2AckSinkCL::perm_upgrade_grant_in_ref(),
            );
        }

        // 1. Frontend Fetch -> ICacheV2CL -> MMUCL (forward requests); responses via Bridge.
        {
            let mut f = core.frontend.fetch.borrow_mut();
            bind(&mut f.icache_req, &icache, IcT::<IC_TWB, IC_RESP, LANES, IC_BANKS, IC_BANK_SETS>::icache_from_fetch_ref());
            // Fetch fence.i flush merges with DVM ICache flush
            // in the participant adapter (origin-tracked ack).
            bind(
                &mut f.icache_flush,
                &dvm_participant,
                DvmParticipantCL::<NT>::local_ic_flush_in_ref(),
            );
        }
        {
            let mut ic = icache.borrow_mut();
            bind(
                &mut ic.icache_to_fetch,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::icache_to_fetch_in_ref(),
            );
            bind(
                &mut ic.icache_to_fetch2,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::icache_to_fetch_in2_ref(),
            );
            bind(&mut ic.itlb_req, &mmu, MmuT::<NT, LANES>::itlb_req_ref());
            bind(&mut ic.itlb_req2, &mmu, MmuT::<NT, LANES>::itlb_req2_ref());
            // Fence notices route through the direct lane so
            // epoch-killed translation re-presents instead of
            // leaking a direct slot or legacy in-flight entry.
            bind(
                &mut ic.mmu_fence,
                &direct_lane,
                DirectDtlbLaneCL::<NT>::fence_in_ref(),
            );
            bind(
                &mut ic.flush_ack,
                &dvm_participant,
                DvmParticipantCL::<NT>::ic_flush_ack_in_ref(),
            );
            // ICache fill requests route to the PL2 service port.
            bind(&mut ic.mem_req, &pl2, Pl2T::ic_mem_req_ref());
            bind(
                &mut ic.ic_inv_ack,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::ic_inv_ack_in_ref(),
            );
            if let Some(ref tdir) = core.frontend.trace_dir {
                // Lossless revocation fanout (ICache spec 4.8b):
                // directory, builder in-flight work, staged
                // trace transfer, and Fetch staged references.
                // The queue head pops only when all accept.
                bind(
                    &mut ic.trace_revoke_out[0],
                    tdir,
                    TraceDirectoryCL::<128, 4, 4, 2>::invalidate_line_ref_ext_ref(),
                );
                if let Some(ref tb) = core.control.trace_builder {
                    bind(
                        &mut ic.trace_revoke_builder_out[0],
                        tb,
                        TraceBuilderCL::<32, NT>::invalidate_line_ref(),
                    );
                }
                if let Some(ref tc) = core.frontend.trace_cache {
                    bind(
                        &mut ic.trace_revoke_cache_out[0],
                        tc,
                        TraceCacheCL::<NT>::invalidate_line_ext_ref(),
                    );
                }
                bind(
                    &mut ic.trace_revoke_fetch_out[0],
                    &core.frontend.fetch,
                    FetchCL::<NT, MAX_WIDTH, FETCH_QUEUE_DEPTH, FETCH_PDB_ENTRIES, LANES, TRACE_ENABLE>::trace_revoke_in_ref(),
                );
            }
        }

        // Trace builder is the mask producer (ICache spec 4.8b):
        // mask-set before publication, failure cancels.
        if let Some(ref tb) = core.control.trace_builder {
            let mut tbm = tb.borrow_mut();
            bind(
                &mut tbm.icache_mask_set[0],
                &icache,
                IcT::<IC_TWB, IC_RESP, LANES, IC_BANKS, IC_BANK_SETS>::set_trace_mask_ref(),
            );
        }

        // 2. Commit & LSQ -> MMUCL (forward requests); responses via Bridge.
        bind(
            &mut core.iew.lsq.borrow_mut().translate_req,
            &bridge,
            BrT::<LANES, TRACE_ENABLE>::lsq_translate_req_in_ref(),
        );
        {
            let mut m = mmu.borrow_mut();
            // MMU data results demultiplex in the direct lane
            // by tag identity: direct outcomes reach the Parent
            // in the response cycle (C1 hit), legacy results
            // forward into the registered bridge queue.
            bind(
                &mut m.translate_result,
                &direct_lane,
                DirectDtlbLaneCL::<NT>::result_in_ref(),
            );
            bind(
                &mut m.itlb_resp,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::mmu_itlb_resp_in_ref(),
            );
            // Walker PTE reads and Svadu A/D CAS route to PL2.
            bind(&mut m.mmu_pl2_req, &pl2, Pl2T::mmu_pl2_req_ref());
            bind(&mut m.mmu_pl2_ad_write, &pl2, Pl2T::mmu_pl2_ad_write_ref());
            bind(
                &mut m.itlb_resp2,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::mmu_itlb_resp_in_ref(),
            );
        }

        // 3. LSQ -> L1DCacheCL -> PL2CacheCL & CacheCtrlCL; responses via Bridge.
        bind(
            &mut core.iew.lsq.borrow_mut().dcache_load_req,
            &bridge,
            BrT::<LANES, TRACE_ENABLE>::lsq_load_pa_req_in_ref(),
        );
        bind(
            &mut core.iew.lsq.borrow_mut().dcache_store_pa_req,
            &bridge,
            BrT::<LANES, TRACE_ENABLE>::lsq_store_pa_req_in_ref(),
        );
        // Fence order cut (PL2 spec 6.3): LSQ issues the cut,
        // PL2 completion returns to the LSQ, which holds
        // successors until it arrives. This rebinds
        // `order_done` from the residual service sink (last
        // bind wins); the sink count stays zero composed.
        bind(
            &mut core.iew.lsq.borrow_mut().order_req,
            &pl2,
            Pl2T::order_req_ref(),
        );
        // L1D Sbuffer-empty status (L1DCache §1.17) feeds
        // the LSQ has_stores_to_wb publication/bc term.
        bind(
            &mut core.iew.lsq.borrow_mut().sbuf_empty_in,
            &l1d,
            L1dT::sbuf_empty_ref(),
        );
        bind(
            &mut pl2.borrow_mut().order_done,
            &core.iew.lsq,
            LsqV2CoreBridgeCL::<CORE_LQ_SZ, CORE_SQ_SZ, NT>::order_done_in_ref(),
        );
        bind(
            &mut core.iew.lsq_v2.order_cut_sink.borrow_mut().order_done_out,
            &pl2_service_sink,
            PL2ServiceSinkCL::order_done_in_ref(),
        );
        {
            let mut d = l1d.borrow_mut();
            bind(
                &mut d.lsq_dcache_load_resp,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::l1d_load_resp_in_ref(),
            );
            // Paired status/echo route to the LSQ Parent router
            // (ADR-0005), not the bridge sink. The Parent paired
            // prologue/continuation bind to L1D below and the
            // direct DTLB request binds to the composed direct
            // lane, so joint acceptance fires in composition.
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
                BrT::<LANES, TRACE_ENABLE>::l1d_store_resp_ref(),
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
                BrT::<LANES, TRACE_ENABLE>::l1d_snoop_ack_in_ref(),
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
            // Joint acceptance direct leg: replaces the
            // subsystem never-ready sink (last bind wins).
            bind(
                &mut p.ext_direct_dtlb_req,
                &direct_lane,
                DirectDtlbLaneCL::<NT>::direct_req_in_ref(),
            );
        }
        {
            // Direct lane context and result routing. Context
            // reads the CSR file on its own read port and the
            // squash epoch from the LSQ core bridge: the same
            // sources legacy LSQ translation uses, sampled in
            // the acceptance cycle.
            let mut dl = direct_lane.borrow_mut();
            bind(
                &mut dl.csr_vm_read,
                &core.iew.csr_file,
                CSRFile::<NT, NUM_PHYS_FFLAGS_REGS, WRITE_PORTS_FFLAGS>::read_vm_context_ref(2),
            );
            bind(
                &mut dl.epoch_read,
                &core.iew.lsq,
                LsqV2CoreBridgeCL::<CORE_LQ_SZ, CORE_SQ_SZ, NT>::direct_epoch_read_ref(),
            );
            bind(
                &mut dl.mmu_translate_req,
                &mmu,
                MmuT::<NT, LANES>::translate_req_ref(),
            );
            bind(
                &mut dl.parent_direct_resp,
                &core.iew.lsq_v2.sub.parent,
                crate::cl::lsq_v2::parent::LsqV2ParentCL::<
                    { crate::cl::lsq_v2::config::PARITY_VLQ_SIZE },
                    { crate::cl::lsq_v2::config::PARITY_VSQ_SIZE },
                    { crate::cl::lsq_v2::config::PARITY_PSQ_SIZE },
                    { crate::cl::lsq_v2::config::PARITY_ORB_SIZE },
                    NT,
                >::direct_dtlb_resp_ref(),
            );
            bind(
                &mut dl.legacy_result_out,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::mmu_translate_result_in_ref(),
            );
            bind(
                &mut dl.mmu_fence_out,
                &mmu,
                MmuT::<NT, LANES>::mmu_fence_ref(),
            );
            bind(
                &mut dl.mmu_tlbi_out,
                &mmu,
                MmuT::<NT, LANES>::mmu_tlbi_inv_ref(),
            );
        }
        {
            let mut l2 = pl2.borrow_mut();
            bind(
                &mut l2.l1d_pl2_load_resp,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::pl2_load_resp_in_ref(),
            );
            bind(
                &mut l2.l1d_pl2_store_resp,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::pl2_store_resp_in_ref(),
            );
            bind(
                &mut l2.pl2_refill_push,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::pl2_refill_push_in_ref(),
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
                BrT::<LANES, TRACE_ENABLE>::pl2_ic_mem_resp_in_ref(),
            );
            bind(
                &mut l2.mmu_pl2_resp,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::pl2_mmu_resp_in_ref(),
            );
            bind(
                &mut l2.mmu_pl2_ad_resp,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::pl2_ad_resp_in_ref(),
            );
            bind(
                &mut l2.async_fault,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::pl2_async_fault_in_ref(),
            );
            // Prefetch delivery/feedback to their real consumers.
            bind(
                &mut l2.ic_prefetch_push,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::pl2_ic_prefetch_push_in_ref(),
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
                BrT::<LANES, TRACE_ENABLE>::undrained_probe_ref(),
            );
            // Snoop/back-invalidation (PL2 spec 5.3/5.4): requests
            // and acknowledgments cross registered bridge queues;
            // the release event routes through CacheCtrl to the
            // LSQ, the external completion to the snoop port.
            bind(
                &mut l2.snoop_inv_req,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::pl2_snoop_inv_req_in_ref(),
            );
            bind(
                &mut l2.ic_inv_req,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::pl2_ic_inv_req_in_ref(),
            );
            bind(&mut l2.release_event, &cache_ctrl, CcT::release_event_ref());
            bind(
                &mut l2.ext_snoop_resp,
                &snoop_port,
                SnoopPortCL::ext_snoop_resp_in_ref(),
            );
            // PL2 return hint (PL2 spec 4.2) to the LSQ Parent
            // early-wakeup consumer; rebinds the residual sink
            // bound above (last bind wins).
            bind(
                &mut l2.pl2_return_hint,
                &core.iew.lsq_v2.sub.parent,
                crate::cl::lsq_v2::parent::LsqV2ParentCL::<120, 128, 64, 16, NT>::pl2_return_hint_ref(),
            );
            // DVM dispatch to the real participants through
            // the origin-tracking adapter (PL2 spec 5.3);
            // rebinding the residual auto-complete sink.
            bind(
                &mut l2.dvm_tlbi_req,
                &dvm_participant,
                DvmParticipantCL::<NT>::dvm_tlbi_req_in_ref(),
            );
            bind(
                &mut l2.dvm_ic_flush_req,
                &dvm_participant,
                DvmParticipantCL::<NT>::dvm_ic_flush_in_ref(),
            );
            bind(
                &mut l2.dvm_bp_flush_req,
                &dvm_participant,
                DvmParticipantCL::<NT>::dvm_bp_flush_in_ref(),
            );
            // DVM completion to the wire port for the SnpResp
            // encode; a copy forwards to the participant log.
            bind(
                &mut l2.ext_dvm_resp,
                &snoop_port,
                SnoopPortCL::ext_dvm_resp_in_ref(),
            );
        }
        // Participant adapter outputs: ICache flush/ack split
        // by origin, BTB flush merged with the BAC serialize
        // flush into the BPU.
        {
            let mut dp = dvm_participant.borrow_mut();
            bind(&mut dp.ic_flush_out, &icache, IcT::<IC_TWB, IC_RESP, LANES, IC_BANKS, IC_BANK_SETS>::flush_req_ref());
            bind(
                &mut dp.local_ic_ack_out,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::icache_flush_ack_ref(),
            );
            bind(&mut dp.dvm_ic_ack_out, &pl2, Pl2T::dvm_ic_flush_ack_ref());
            bind(
                &mut dp.bp_flush_out,
                &core.frontend.bpu,
                BPredUnitV2CL::<MAX_BPU_HISTORY_DEPTH, NT, BPU_GHR_WIDTH, PAIR_ENABLE>::btb_flush_req_ref(),
            );
        }
        bind(
            &mut core.frontend.bac.borrow_mut().bpu_btb_flush,
            &dvm_participant,
            DvmParticipantCL::<NT>::local_bp_flush_in_ref(),
        );
        bind(
            &mut snoop_port.borrow_mut().ext_snoop_req_out,
            &pl2,
            Pl2T::ext_snoop_req_ref(),
        );
        // Decoded DVM parts into PL2; completion log copy to
        // the participant adapter.
        bind(
            &mut snoop_port.borrow_mut().ext_dvm_req_out,
            &pl2,
            Pl2T::ext_dvm_req_ref(),
        );
        bind(
            &mut snoop_port.borrow_mut().ext_dvm_resp_log_out,
            &dvm_participant,
            DvmParticipantCL::<NT>::ext_dvm_resp_in_ref(),
        );
        {
            let mut sp = snoop_port.borrow_mut();
            bind(
                &mut sp.tx_req_out,
                &chi_wire_sink,
                ChiWireSinkCL::tx_req_in_ref(),
            );
            bind(
                &mut sp.tx_rsp_out,
                &chi_wire_sink,
                ChiWireSinkCL::tx_rsp_in_ref(),
            );
            bind(
                &mut sp.tx_dat_out,
                &chi_wire_sink,
                ChiWireSinkCL::tx_dat_in_ref(),
            );
            bind(
                &mut sp.rx_snp_credit_out,
                &chi_wire_sink,
                ChiWireSinkCL::credit_in_ref(),
            );
            bind(
                &mut sp.rx_rsp_credit_out,
                &chi_wire_sink,
                ChiWireSinkCL::credit_rsp_in_ref(),
            );
            bind(
                &mut sp.rx_dat_credit_out,
                &chi_wire_sink,
                ChiWireSinkCL::credit_dat_in_ref(),
            );
            bind(
                &mut sp.link_state_out,
                &chi_wire_sink,
                ChiWireSinkCL::link_state_in_ref(),
            );
            // CleanUnique grant and returned-state report into
            // PL2 (rebinds the residual auto-grant sink).
            bind(
                &mut sp.perm_upgrade_grant_out,
                &pl2,
                Pl2T::perm_upgrade_grant_ref(),
            );
            bind(&mut sp.perm_update_out, &pl2, Pl2T::perm_update_req_ref());
            // Demand completion into PL2 by owner identity.
            bind(&mut sp.demand_txn_done_out, &pl2, Pl2T::chi_txn_done_ref());
            bind(&mut sp.demand_crit_out, &pl2, Pl2T::chi_crit_beat_ref());
            // Platform NC endpoint map into PL2 (default
            // empty; ranges install only while NC is idle).
            bind(&mut sp.endpoint_cfg_out, &pl2, Pl2T::endpoint_cfg_in_ref());
        }
        // PL2 permission-upgrade seam into the wire port: a
        // Shared-resident write issues CleanUnique on TXREQ
        // and holds until the Comp grant returns.
        bind(
            &mut pl2.borrow_mut().perm_upgrade_req,
            &snoop_port,
            SnoopPortCL::perm_upgrade_req_in_ref(),
        );
        // PL2 demand seam into the wire port: fill, copyback
        // and NC issue on TXREQ; the legacy memory port stays
        // unbound in the composed CPU (sole external wire).
        bind(
            &mut pl2.borrow_mut().chi_txn_req,
            &snoop_port,
            SnoopPortCL::demand_txn_req_in_ref(),
        );
        // Warm-shutdown sequencing (PL2 spec 6.4): the port
        // requests PL2 quiescence on deactivate while the
        // link stays Active, PL2 done deactivates the wire,
        // and activation resumes PL2 offers. The done caller
        // rebinds the residual service sink (last bind wins).
        bind(
            &mut snoop_port.borrow_mut().warm_shutdown_req_out,
            &pl2,
            Pl2T::warm_shutdown_req_ref(),
        );
        bind(
            &mut snoop_port.borrow_mut().warm_shutdown_resume_out,
            &pl2,
            Pl2T::warm_shutdown_resume_ref(),
        );
        bind(
            &mut pl2.borrow_mut().warm_shutdown_done,
            &snoop_port,
            SnoopPortCL::warm_shutdown_done_in_ref(),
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
                IcT::<IC_TWB, IC_RESP, LANES, IC_BANKS, IC_BANK_SETS>::flush_epoch_query_ref(),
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
            BrT::<LANES, TRACE_ENABLE>::lsq_async_fault_in_ref(),
        );
        {
            let mut cc = cache_ctrl.borrow_mut();
            bind(
                &mut cc.release,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::cache_ctrl_release_ref(),
            );
            bind(&mut cc.cache_ctrl_cmd_l1d, &l1d, L1dT::cache_ctrl_cmd_ref());
            bind(&mut cc.cache_ctrl_cmd_pl2, &pl2, Pl2T::cache_ctrl_cmd_ref());
            bind(
                &mut cc.cache_ctrl_ack,
                &bridge,
                BrT::<LANES, TRACE_ENABLE>::cache_ctrl_ack_ref(),
            );
            bind(&mut cc.release_ack_out, &pl2, Pl2T::release_ack_ref());
        }

        // 4. Bridge outbound registered response channels & WriteBack fault sink.
        {
            let mut br = bridge.borrow_mut();
            bind(
                &mut br.fe_icache_resp,
                &core.frontend.bridge,
                FrontendBridgeCL::<NT, LANES>::icache_resp_ref(),
            );
            bind(
                &mut br.fe_icache_resp2,
                &core.frontend.bridge,
                FrontendBridgeCL::<NT, LANES>::icache_resp2_ref(),
            );
            bind(&mut br.ic_itlb_resp, &icache, IcT::<IC_TWB, IC_RESP, LANES, IC_BANKS, IC_BANK_SETS>::itlb_resp_ref());
            bind(&mut br.ic_itlb_resp2, &icache, IcT::<IC_TWB, IC_RESP, LANES, IC_BANKS, IC_BANK_SETS>::itlb_resp2_ref());
            // Legacy translation merges in the direct lane
            // under its four-lane in-flight cap; the three
            // direct load lanes stay reserved (ADR-0005).
            bind(
                &mut br.mmu_translate_req,
                &direct_lane,
                DirectDtlbLaneCL::<NT>::legacy_req_in_ref(),
            );
            bind(
                &mut br.l1d_store_pa_req,
                &l1d,
                L1dT::lsq_dcache_store_pa_req_ref(),
            );
            for lane in 0..DCACHE_READ_PORTS {
                bind(
                    &mut br.l1d_load_pa_req[lane],
                    &l1d,
                    L1dT::lsq_dcache_load_pa_req_ref(lane),
                );
            }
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
            bind(&mut br.ic_mem_resp_out, &icache, IcT::<IC_TWB, IC_RESP, LANES, IC_BANKS, IC_BANK_SETS>::mem_resp_ref());
            bind(&mut br.ic_pf_push_out, &icache, IcT::<IC_TWB, IC_RESP, LANES, IC_BANKS, IC_BANK_SETS>::ic_prefetch_push_ref());
            bind(&mut br.mmu_pl2_resp_out, &mmu, MmuT::<NT, LANES>::mmu_pl2_resp_ref());
            bind(&mut br.mmu_ad_resp_out, &mmu, MmuT::<NT, LANES>::mmu_pl2_ad_resp_ref());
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
            bind(&mut br.ic_inv_req_out, &icache, IcT::<IC_TWB, IC_RESP, LANES, IC_BANKS, IC_BANK_SETS>::ic_inv_req_ref());
            if let Some(ref tdir) = core.frontend.trace_dir {
                bind(&mut br.trace_dir_flush_inv_out[0], tdir, TraceDirectoryCL::<128, 4, 4, 2>::invalidate_all_ext_ref());
            }
            bind(&mut br.pl2_snoop_ack_out, &pl2, Pl2T::snoop_inv_ack_ref());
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
            BrT::<LANES, TRACE_ENABLE>::wb_fault_ref(),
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
            bind(
                &mut tc.mmu_tlbi_inv,
                &direct_lane,
                DirectDtlbLaneCL::<NT>::tlbi_in_ref(),
            );
            bind(
                &mut tc.tlbi_complete,
                &dvm_participant,
                DvmParticipantCL::<NT>::tlbi_complete_in_ref(),
            );
        }
        {
            let mut dp = dvm_participant.borrow_mut();
            bind(
                &mut dp.tlbi_req_out,
                &tlbi,
                TlbiControllerCL::<NT>::tlbi_req_ref(),
            );
            bind(
                &mut dp.local_tlbi_complete_out,
                &tlbi_complete_sink,
                TidSinkCL::recv_ref(),
            );
            bind(
                &mut dp.dvm_tlbi_complete_out,
                &pl2,
                Pl2T::dvm_tlbi_complete_ref(),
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
            direct_lane,
            pl2_service_sink,
            async_fault_recorder,
            prefetch_port,
            tlbi,
            tlbi_complete_sink,
            dvm_participant,
            snoop_port,
            chi_wire_sink,
            pl2_legacy_mem_sink,
        }
    }
}
