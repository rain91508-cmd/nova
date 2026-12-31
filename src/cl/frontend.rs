//! FrontendV2: Composed v2 Frontend pipeline (`BACV2` + `BPredUnitV2CL` +
//! `BTBBankV2` + `GshareV2CL` + `RAS` + `SimpleIndirectPredictor` + `FTQ` +
//! `FetchCL` + `DecodeCL` + `FrontendBridgeCL`), converted from
//! `frontend_cl.py` (`Frontend_Block_Spec.md` §§1-9, ADR-0004 / ADR-0047 /
//! ADR-0052).
//!
//! Architecture & invariants:
//! - `FrontendBridgeCL<NT>`: routes `FrontendBackwardCtrl<NT>` to `FetchCL`,
//!   `DecodeCL`, and `BACV2`, merging any registered `DecodeBPUCorrectionReq`
//!   from `DecodeCL` into `BACBackwardCtrlBus<NT>` (ADR-0004, F-41: registered
//!   1-cycle capture avoids any `FrontendBridgeCL <-> DecodeCL` §5 cycle).
//! - `FrontendV2::build(...)`: constructs and wires all 10 Frontend components
//!   in the documented attachment order (`BPU` -> `FTQ` -> `BAC` -> `Fetch` ->
//!   `Decode` -> `Bridge`) inside a `Sim`, leaving only the external ports
//!   (`icache_req`, `icache_flush`, `decode_to_rename`, `csr_read`,
//!   `csr_vm_read`) to be bound by the parent (`O3Core` or testbench).

use crate::cl::bac_v2::BACV2;
use crate::cl::btb_v2::LookaheadPairedBtbCL;
use crate::cl::pair_predict::PairPredictCL;
use crate::cl::bpred_unit_v2::transport::WindowTransport;
use crate::cl::bimodal_v2::{BimodalV2CL, CPredPerfCensus};
use crate::cl::bpred_unit_v2::{
    BPredConfig, BPredUnitV2CL, CPredEngine, CPRED_BIMODAL, CPRED_GSHARE, CPRED_TAGE,
};
use crate::cl::btb_bank_v2::BTBBankV2;
use crate::cl::btb_v2::BTBTargetedClearPair;
use crate::cl::decode::{DecodeArbCL, DecodeCL, DecodeTemplateSplitCL};
use crate::cl::delivery_queue::DeliveryQueueCL;
use crate::cl::fetch::FetchCL;
use crate::cl::ftq::FTQ;
use crate::cl::gshare_v2::GshareV2CL;
use crate::cl::indirect_pred::SimpleIndirectPredictor;
use crate::cl::params::{
    FrontendBuildPreset, FrontendTraceConfig, BPU_GHR_WIDTH, BTB_L2_WAYS, BTB_SETS, BTB_TAG_BITS,
    BTB_WAYS, CPRED_L1_BANKS, CPRED_L1_COUNTERS, CPRED_L2_BANKS, CPRED_L2_COUNTERS,
    CPRED_L2_TRAIN_BUF_DEPTH, FETCH_PDB_ENTRIES, FETCH_QUEUE_DEPTH, FT_SIZE, FT_SIZE_SLOTS,
    IPRED_ASSOC, IPRED_SETS, MAX_BPU_HISTORY_DEPTH, MAX_FETCH_REQ_PER_CYCLE, MAX_THREADS,
    RAS_DEPTH,
};
use crate::cl::ras::RAS;
use crate::cl::tage_v2::{TageV2CL, TAGE_BANKS, TAGE_TRAIN_BUF_DEPTH};
use crate::cl::trace_buffer::TraceBufferCL;
use crate::cl::trace_cache::{DecodedTraceCacheCL, LiveTraceCacheCL, TraceCacheCL};
use crate::cl::trace_directory::TraceDirectoryCL;
use crate::cl::trace_confidence::TraceConfidenceCL;
use crate::cl::types::{
    BACBackwardCtrlBus, BranchType, DecodeBPUCorrectionReq, DecodeBackwardCtrl, FetchBackwardCtrl,
    FrontendBackwardCtrl, ICacheToFetchResp,
};
use ratchet::{bind, cl_component, cl_impl, probe, Caller, CompHandle, Pending, ProbeState, Sim};

const DEC_BPU_CORR_EMPTY: DecodeBPUCorrectionReq = DecodeBPUCorrectionReq {
    squash: false,
    branch_mispredict: false,
    branch_taken: false,
    tid: 0,
    bb_idx: None,
    next_pc: 0,
    pc: 0,
    branch_type: BranchType::NoBranch,
    is_uncond: false,
    inst_size: 1,
};

#[ratchet::cl_pure]
pub mod pure {
    use crate::cl::types::{BACBackwardCtrlBus, BACCommitInfo, BranchType};

    pub fn empty_bac_bus<const NT: usize>() -> BACBackwardCtrlBus<NT> {
        BACBackwardCtrlBus {
            train_presentation: [None; crate::cl::params::ISSUE_WIDTH_BRANCH],
            train_companion: [None; NT],
            squash_alloc_no: [None; NT],
            commit: [BACCommitInfo {
                squash: false,
                pc: 0,
                mispredict: false,
                misp_pc: 0,
                branch_taken: false,
                misp_branch_type: BranchType::NoBranch,
                misp_is_uncond: false,
                misp_inst_size_bytes: 4,
                bb_idx: None,
                commit_bb_idx: None,
                serialize_after_squash: false,
            }; NT],
            dec_bpu_squash: false,
            dec_bpu_tid: 0,
            dec_bpu_next_pc: 0,
            dec_bpu_branch_mispredict: false,
            dec_bpu_branch_taken: false,
            dec_bpu_bb_idx: None,
            dec_bpu_inst_size: 1,
            dec_bpu_pc: 0,
            dec_bpu_branch_type: BranchType::NoBranch,
            dec_bpu_is_uncond: false,
        }
    }
}

#[cl_component]
pub struct FrontendBridgeCL<const NT: usize = MAX_THREADS, const LANES: usize = MAX_FETCH_REQ_PER_CYCLE> {
    #[probe(state, layer = "perf", default = 0)]
    pub state_cycle_count: ProbeState<u64>,
    #[state(default = false)]
    state_dec_corr_valid: bool,
    #[state(default = DEC_BPU_CORR_EMPTY)]
    state_dec_corr: DecodeBPUCorrectionReq,

    // Layer-1 pending inputs.
    #[pending(vis = bypass)]
    pending_bc: Pending<FrontendBackwardCtrl<NT>>,
    #[pending(vis = bypass)]
    pending_icache_resp: Pending<ICacheToFetchResp>,
    #[pending(vis = bypass)]
    pending_icache_resp2: Pending<ICacheToFetchResp>,

    // Registered Decode -> BAC correction (NO vis = bypass, breaks §5 cycle).
    #[pending]
    pending_dec_corr: Pending<DecodeBPUCorrectionReq>,

    // Outbound forwarders to Fetch, Decode, BAC.
    #[caller]
    pub call_fetch_bc: Caller<FetchBackwardCtrl<NT>, ()>,
    #[caller]
    pub call_decode_bc: Caller<DecodeBackwardCtrl<NT>, ()>,
    #[caller]
    pub call_bac_bc: Caller<BACBackwardCtrlBus<NT>, ()>,
    #[caller]
    pub call_fetch_icache: Caller<ICacheToFetchResp, ()>,
    /// F6 second response lane; driven only in the dual-request form.
    #[caller]
    pub call_fetch_icache2: Caller<ICacheToFetchResp, ()>,
}

impl<const NT: usize, const LANES: usize> FrontendBridgeCL<NT, LANES> {
    pub fn construct() -> Self {
        assert!(NT >= 1);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const NT: usize, const LANES: usize> FrontendBridgeCL<NT, LANES> {
    #[callee(rdy = !self.pending_bc.valid(), vis = bypass)]
    pub fn backward_ctrl(&mut self, req: FrontendBackwardCtrl<NT>) {
        self.pending_bc.set(req);
    }

    #[callee(rdy = !self.pending_icache_resp.valid(), vis = bypass)]
    pub fn icache_resp(&mut self, resp: ICacheToFetchResp) {
        self.pending_icache_resp.set(resp);
    }

    #[callee(
        rdy = LANES == 2 && !self.pending_icache_resp2.valid(),
        vis = bypass
    )]
    pub fn icache_resp2(&mut self, resp: ICacheToFetchResp) {
        self.pending_icache_resp2.set(resp);
    }

    /// Registered sink for DecodeCL::decode_bpu_correction (F-41).
    #[callee(rdy = !self.pending_dec_corr.valid())]
    pub fn decode_bpu_correction(&mut self, req: DecodeBPUCorrectionReq) {
        self.pending_dec_corr.set(req);
    }

    #[once]
    pub fn up_dispatch(&mut self) {
        // F6 per-lane forwarding, lane 0 first; a lane forwards
        // only when Fetch accepts it, else it stays pending and
        // the younger lane waits behind it (ring order).
        let mut lane0_sent = !self.pending_icache_resp.valid();
        if self.pending_icache_resp.valid() && self.call_fetch_icache.rdy() {
            let ir = self.pending_icache_resp.consume();
            self.call_fetch_icache.call(ir);
            lane0_sent = true;
        }
        if lane0_sent
            && self.pending_icache_resp2.valid()
            && self.call_fetch_icache2.rdy()
        {
            let ir = self.pending_icache_resp2.consume();
            self.call_fetch_icache2.call(ir);
        }

        let bc_opt = self.pending_bc.try_consume();
        let has_corr = self.state_dec_corr_valid;
        if bc_opt.is_some() || has_corr {
            let mut bac_bus = match bc_opt {
                Some(bc) => {
                    if self.call_fetch_bc.rdy() {
                        self.call_fetch_bc.call(bc.fetch);
                    }
                    if self.call_decode_bc.rdy() {
                        self.call_decode_bc.call(bc.decode);
                    }
                    bc.bac
                }
                None => pure::empty_bac_bus::<NT>(),
            };

            if has_corr {
                let c = self.state_dec_corr;
                bac_bus.dec_bpu_squash = c.squash;
                bac_bus.dec_bpu_tid = c.tid;
                bac_bus.dec_bpu_next_pc = c.next_pc;
                bac_bus.dec_bpu_branch_mispredict = c.branch_mispredict;
                bac_bus.dec_bpu_branch_taken = c.branch_taken;
                bac_bus.dec_bpu_bb_idx = match c.bb_idx {
                    Some(b) => Some(b as usize),
                    None => None,
                };
                bac_bus.dec_bpu_inst_size = c.inst_size;
                bac_bus.dec_bpu_pc = c.pc;
                bac_bus.dec_bpu_branch_type = c.branch_type;
                bac_bus.dec_bpu_is_uncond = c.is_uncond;
            }

            if self.call_bac_bc.rdy() {
                self.call_bac_bc.call(bac_bus);
            }
        }
    }

    #[commit]
    pub fn commit(&mut self) {
        probe!(self.state_cycle_count += 1);
        self.state_dec_corr_valid = false;
        if let Some(c) = self.pending_dec_corr.try_consume() {
            self.state_dec_corr_valid = true;
            self.state_dec_corr = c;
        }
    }
}

pub type GshL1T<const C: usize, const G: u32, const H: usize> =
    GshareV2CL<C, G, 2, 1, H, CPRED_L1_BANKS>;
pub type BimL1T<const C: usize, const H: usize> =
    BimodalV2CL<C, 2, 1, H, CPRED_L1_BANKS>;
pub type GshL2T<const C: usize, const G: u32, const H: usize> =
    GshareV2CL<C, G, 2, 1, H, CPRED_L2_BANKS, true, CPRED_L2_TRAIN_BUF_DEPTH>;
pub type BimL2T<const C: usize, const H: usize> =
    BimodalV2CL<C, 2, 1, H, CPRED_L2_BANKS, true, CPRED_L2_TRAIN_BUF_DEPTH>;
pub type BtbL1T =
    BTBBankV2<BTB_SETS, BTB_SETS, BTB_WAYS, BTB_TAG_BITS, FT_SIZE, FT_SIZE_SLOTS, 17, 1>;
pub type BtbL2T<const S: usize = 64> =
    BTBBankV2<S, S, BTB_L2_WAYS, BTB_TAG_BITS, FT_SIZE, FT_SIZE_SLOTS, 17, 1>;

/// Monomorphized L1 conditional predictor handle selected by `L1_CPRED`.
pub enum L1CPredHandle<const C: usize, const G: u32, const H: usize> {
    Gshare(CompHandle<GshL1T<C, G, H>>),
    Bimodal(CompHandle<BimL1T<C, H>>),
}

impl<const C: usize, const G: u32, const H: usize> L1CPredHandle<C, G, H> {
    pub fn as_gshare(&self) -> Option<&CompHandle<GshL1T<C, G, H>>> {
        match self {
            Self::Gshare(h) => Some(h),
            Self::Bimodal(_) => None,
        }
    }

    pub fn as_bimodal(&self) -> Option<&CompHandle<BimL1T<C, H>>> {
        match self {
            Self::Bimodal(h) => Some(h),
            Self::Gshare(_) => None,
        }
    }

    pub fn perf(&self) -> CPredPerfCensus {
        match self {
            Self::Gshare(h) => h.borrow().perf.get(),
            Self::Bimodal(h) => h.borrow().perf.get(),
        }
    }

    pub fn counter_count(&self) -> usize {
        match self {
            Self::Gshare(h) => h.borrow().state_counters.len(),
            Self::Bimodal(h) => h.borrow().state_counters.len(),
        }
    }
}

/// Monomorphized L2 conditional predictor handle selected by `L2_CPRED` when `L2_ENABLE == true`.
pub type TageScL2T = TageV2CL<4, TAGE_BANKS, TAGE_TRAIN_BUF_DEPTH, true>;

pub enum L2CPredHandle<const C: usize, const G: u32, const H: usize> {
    Gshare(CompHandle<GshL2T<C, G, H>>),
    Bimodal(CompHandle<BimL2T<C, H>>),
    Tage(CompHandle<TageV2CL<4>>),
    TageSc(CompHandle<TageScL2T>),
}

impl<const C: usize, const G: u32, const H: usize> L2CPredHandle<C, G, H> {
    pub fn as_gshare(&self) -> Option<&CompHandle<GshL2T<C, G, H>>> {
        match self {
            Self::Gshare(h) => Some(h),
            _ => None,
        }
    }

    pub fn as_bimodal(&self) -> Option<&CompHandle<BimL2T<C, H>>> {
        match self {
            Self::Bimodal(h) => Some(h),
            _ => None,
        }
    }

    pub fn as_tage(&self) -> Option<&CompHandle<TageV2CL<4>>> {
        match self {
            Self::Tage(h) => Some(h),
            _ => None,
        }
    }

    pub fn as_tage_sc(&self) -> Option<&CompHandle<TageScL2T>> {
        match self {
            Self::TageSc(h) => Some(h),
            _ => None,
        }
    }
}

/// Composed FrontendV2 subsystem handles wired inside `Sim`.
///
/// Const-generic parameters `L2_ENABLE`, `LATENCY`, `L1_CPRED`, and `L2_CPRED`
/// select between the default 1-cycle (10-component) and multi-cycle L2
/// (14-component) topologies and conditional predictor engines at compile time.
pub struct FrontendV2<
    const NT: usize = 1,
    const W: usize = 4,
    const FTQ_N: usize = 8,
    const FQ_CAP: usize = FETCH_QUEUE_DEPTH,
    const PDB_CAP: usize = FETCH_PDB_ENTRIES,
    const PB_CAP: usize = 16,
    const DR_CAP: usize = 16,
    const HIST_DEPTH: usize = MAX_BPU_HISTORY_DEPTH,
    const GHR_WIDTH: u32 = BPU_GHR_WIDTH,
    const GSH_CTRS: usize = CPRED_L1_COUNTERS,
    const L2_ENABLE: bool = false,
    const LATENCY: usize = 2,
    const L1_CPRED: u8 = CPRED_GSHARE,
    const L2_CPRED: u8 = CPRED_GSHARE,
    const LANES: usize = MAX_FETCH_REQ_PER_CYCLE,
    const PAIR_ENABLE: bool = false,
    const TRACE_ENABLE: bool = false,
    const ORD_DECODE_W: usize = W,
> {
    pub bridge: CompHandle<FrontendBridgeCL<NT, LANES>>,
    pub bac: CompHandle<BACV2<NT, PAIR_ENABLE, TRACE_ENABLE>>,
    pub bpu: CompHandle<BPredUnitV2CL<HIST_DEPTH, NT, GHR_WIDTH, PAIR_ENABLE>>,
    pub btb: CompHandle<BtbL1T>,
    pub l1_cpred: L1CPredHandle<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>,
    pub transport: Option<CompHandle<WindowTransport<NT, LATENCY>>>,
    pub btb_l2: Option<CompHandle<BtbL2T<64>>>,
    pub pair_btb: Option<CompHandle<LookaheadPairedBtbCL<64, 2>>>,
    pub pair_pred: Option<CompHandle<PairPredictCL<NT>>>,
    pub clear_pair: Option<CompHandle<BTBTargetedClearPair>>,
    pub l2_cpred: Option<L2CPredHandle<CPRED_L2_COUNTERS, GHR_WIDTH, HIST_DEPTH>>,
    pub ras: CompHandle<RAS<RAS_DEPTH, NT, HIST_DEPTH>>,
    pub ipred: CompHandle<SimpleIndirectPredictor<IPRED_SETS, IPRED_ASSOC, NT, HIST_DEPTH>>,
    pub ftq: CompHandle<FTQ<FTQ_N, NT, LANES>>,
    pub fetch: CompHandle<FetchCL<NT, W, FQ_CAP, PDB_CAP, LANES, TRACE_ENABLE>>,
    pub live_trace: Option<CompHandle<LiveTraceCacheCL<32, 4>>>,
    pub decoded_trace: Option<CompHandle<DecodedTraceCacheCL<64, 4>>>,
    pub trace_dir: Option<CompHandle<TraceDirectoryCL<128, 4, 4, 2>>>,
    pub trace_buf: Option<CompHandle<TraceBufferCL<128, 4, NT>>>,
    pub trace_cache: Option<CompHandle<TraceCacheCL<NT>>>,
    pub decode_split: Option<CompHandle<DecodeTemplateSplitCL>>,
    pub decode_arb: Option<CompHandle<DecodeArbCL<8>>>,
    pub delivery_q: Option<CompHandle<DeliveryQueueCL<24, W, 2, NT, 8>>>,
    pub tct: Option<CompHandle<TraceConfidenceCL<512, NT, 2, 16, 4>>>,
    pub decode: CompHandle<DecodeCL<NT, W, PB_CAP, DR_CAP, ORD_DECODE_W, TRACE_ENABLE>>,
    pub trace_cfg: FrontendTraceConfig,
}

impl<
        const NT: usize,
        const W: usize,
        const FTQ_N: usize,
        const FQ_CAP: usize,
        const PDB_CAP: usize,
        const PB_CAP: usize,
        const DR_CAP: usize,
        const HIST_DEPTH: usize,
        const GHR_WIDTH: u32,
        const GSH_CTRS: usize,
        const L2_ENABLE: bool,
        const LATENCY: usize,
        const L1_CPRED: u8,
        const L2_CPRED: u8,
        const LANES: usize,
        const PAIR_ENABLE: bool,
        const TRACE_ENABLE: bool,
        const ORD_DECODE_W: usize,
    >
    FrontendV2<
        NT,
        W,
        FTQ_N,
        FQ_CAP,
        PDB_CAP,
        PB_CAP,
        DR_CAP,
        HIST_DEPTH,
        GHR_WIDTH,
        GSH_CTRS,
        L2_ENABLE,
        LATENCY,
        L1_CPRED,
        L2_CPRED,
        LANES,
        PAIR_ENABLE,
        TRACE_ENABLE,
        ORD_DECODE_W,
    >
{
    pub const fn default_bpred_config(ipred_enabled: bool) -> BPredConfig {
        BPredConfig {
            ipred_enabled,
            cfg_update_btb_at_resolve: true,
            l2_enable: L2_ENABLE,
            predict_latency: LATENCY,
            cpred_type: CPredEngine::from_u8(L1_CPRED),
            cpred_l2_type: CPredEngine::from_u8(L2_CPRED),
            train_buf_depth: 2,
        }
    }

    pub fn build(sim: &mut Sim, prefix: &str, ipred_enabled: bool) -> Self {
        Self::build_with_preset(
            sim,
            prefix,
            Self::default_bpred_config(ipred_enabled),
            FrontendBuildPreset::P,
        )
    }

    pub fn build_with_config(sim: &mut Sim, prefix: &str, cfg: BPredConfig) -> Self {
        Self::build_with_preset(sim, prefix, cfg, FrontendBuildPreset::P)
    }

    pub fn build_with_preset(
        sim: &mut Sim,
        prefix: &str,
        cfg: BPredConfig,
        preset: FrontendBuildPreset,
    ) -> Self {
        let trace_cfg = FrontendTraceConfig::preset(preset);
        trace_cfg.assert_valid();
        const {
            assert!(NT >= 1 && NT.is_power_of_two(), "MaxThreads must be a power of two");
            assert!(
                L1_CPRED == CPRED_GSHARE || L1_CPRED == CPRED_BIMODAL,
                "L1_CPRED must be CPRED_GSHARE or CPRED_BIMODAL"
            );
            assert!(
                L2_CPRED == CPRED_GSHARE || L2_CPRED == CPRED_BIMODAL || L2_CPRED == CPRED_TAGE,
                "L2_CPRED must be CPRED_GSHARE, CPRED_BIMODAL, or CPRED_TAGE"
            );
            if L2_CPRED == CPRED_TAGE {
                assert!(
                    L2_ENABLE && (LATENCY == 4 || LATENCY == 5),
                    "CPRED_TAGE requires L2_ENABLE=true and LATENCY=4 (TAGE) or 5 (TAGE-SC)"
                );
            }
            if L2_ENABLE {
                assert!(
                    LATENCY >= 2 && LATENCY <= u8::MAX as usize,
                    "multi-cycle LATENCY must be in 2..=255"
                );
            }
        }
        cfg.validate::<NT>();
        assert_eq!(cfg.l2_enable, L2_ENABLE, "cfg.l2_enable must match L2_ENABLE");
        assert_eq!(cfg.predict_latency, LATENCY, "cfg.predict_latency must match LATENCY");
        assert_eq!(
            cfg.cpred_type,
            CPredEngine::from_u8(L1_CPRED),
            "cfg.cpred_type must match L1_CPRED"
        );
        assert_eq!(
            cfg.cpred_l2_type,
            CPredEngine::from_u8(L2_CPRED),
            "cfg.cpred_l2_type must match L2_CPRED"
        );

        type BacT<const N: usize, const P: bool, const T: bool> = BACV2<N, P, T>;
        type BpuT<const H: usize, const N: usize, const G: u32, const P: bool> = BPredUnitV2CL<H, N, G, P>;
        type TransportT<const N: usize, const L: usize> = WindowTransport<N, L>;
        type RasT<const H: usize, const N: usize> = RAS<RAS_DEPTH, N, H>;
        type IpredT<const N: usize, const H: usize> =
            SimpleIndirectPredictor<IPRED_SETS, IPRED_ASSOC, N, H>;
        type FtqT<const F: usize, const N: usize, const L: usize> = FTQ<F, N, L>;
        type FetchT<
            const N: usize,
            const WW: usize,
            const FQ: usize,
            const PDB: usize,
            const L: usize,
            const TE: bool,
        > = FetchCL<N, WW, FQ, PDB, L, TE>;
        type DecodeT<
            const N: usize,
            const WW: usize,
            const PB: usize,
            const DR: usize,
            const OW: usize,
            const TE: bool,
        > = DecodeCL<N, WW, PB, DR, OW, TE>;
        type BridgeT<const N: usize, const L: usize> = FrontendBridgeCL<N, L>;

        let bridge = sim.add_named(&format!("{prefix}_bridge"), BridgeT::<NT, LANES>::construct());
        let bac = sim.add_named(
            &format!("{prefix}_bac"),
            if L2_ENABLE {
                BacT::<NT, PAIR_ENABLE, TRACE_ENABLE>::construct_multi_cycle_with_latency(LATENCY)
            } else {
                BacT::<NT, PAIR_ENABLE, TRACE_ENABLE>::construct()
            },
        );
        let bpu = sim.add_named(
            &format!("{prefix}_bpu"),
            BpuT::<HIST_DEPTH, NT, GHR_WIDTH, PAIR_ENABLE>::construct_with_config(cfg),
        );
        let btb = sim.add_named(&format!("{prefix}_btb"), BtbL1T::construct(0));
        let l1_cpred = match L1_CPRED {
            CPRED_GSHARE => L1CPredHandle::Gshare(sim.add_named(
                &format!("{prefix}_gsh"),
                GshL1T::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::construct(),
            )),
            CPRED_BIMODAL => L1CPredHandle::Bimodal(sim.add_named(
                &format!("{prefix}_bim"),
                BimL1T::<GSH_CTRS, HIST_DEPTH>::construct(),
            )),
            _ => unreachable!(),
        };

        let (transport, btb_l2, clear_pair, l2_cpred, pair_btb, pair_pred) = if L2_ENABLE {
            let tr = sim.add_named(
                &format!("{prefix}_transport"),
                TransportT::<NT, LATENCY>::construct(),
            );
            let bl2 = sim.add_named(&format!("{prefix}_btb_l2"), BtbL2T::<64>::construct(0));
            let cp = BTBTargetedClearPair::build(
                sim,
                &format!("{prefix}_btb_clear_pair"),
                &[btb.clone()],
                &[bl2.clone()],
            );
            let c2 = match L2_CPRED {
                CPRED_GSHARE => L2CPredHandle::Gshare(sim.add_named(
                    &format!("{prefix}_gsh_l2"),
                    GshL2T::<CPRED_L2_COUNTERS, GHR_WIDTH, HIST_DEPTH>::construct(),
                )),
                CPRED_BIMODAL => L2CPredHandle::Bimodal(sim.add_named(
                    &format!("{prefix}_bim_l2"),
                    BimL2T::<CPRED_L2_COUNTERS, HIST_DEPTH>::construct(),
                )),
                CPRED_TAGE => if LATENCY == 5 {
                    L2CPredHandle::TageSc(sim.add_named(
                        &format!("{prefix}_tage_sc_l2"),
                        TageScL2T::construct(),
                    ))
                } else {
                    L2CPredHandle::Tage(sim.add_named(
                        &format!("{prefix}_tage_l2"),
                        TageV2CL::<4>::construct(),
                    ))
                },
                _ => unreachable!(),
            };
            let (pbtb, ppred) = if PAIR_ENABLE {
                let pb = sim.add_named(
                    &format!("{prefix}_pair_btb"),
                    LookaheadPairedBtbCL::<64, 2>::construct(),
                );
                let pp = sim.add_named(
                    &format!("{prefix}_pair_pred"),
                    PairPredictCL::<NT>::construct(),
                );
                (Some(pb), Some(pp))
            } else {
                (None, None)
            };
            (Some(tr), Some(bl2), Some(cp), Some(c2), pbtb, ppred)
        } else {
            (None, None, None, None, None, None)
        };

        let ras = sim.add_named(&format!("{prefix}_ras"), RasT::<HIST_DEPTH, NT>::construct());
        let ipred = sim.add_named(
            &format!("{prefix}_ipred"),
            IpredT::<NT, HIST_DEPTH>::construct_default(),
        );
        let ftq = sim.add_named(&format!("{prefix}_ftq"), FtqT::<FTQ_N, NT, LANES>::construct());
        let fetch = sim.add_named(
            &format!("{prefix}_fetch"),
            FetchT::<NT, W, FQ_CAP, PDB_CAP, LANES, TRACE_ENABLE>::construct(),
        );
        let (live_trace, decoded_trace, trace_dir, trace_buf, trace_cache, decode_split, decode_arb, delivery_q, tct) = if TRACE_ENABLE {
            let lt = sim.add_named(&format!("{prefix}_live_trace"), LiveTraceCacheCL::<32, 4>::construct());
            let dt = sim.add_named(&format!("{prefix}_decoded_trace"), DecodedTraceCacheCL::<64, 4>::construct());
            let tdir = sim.add_named(&format!("{prefix}_trace_dir"), TraceDirectoryCL::<128, 4, 4, 2>::construct());
            let tbuf = sim.add_named(&format!("{prefix}_trace_buf"), TraceBufferCL::<128, 4, NT>::construct());
            let tcache = sim.add_named(&format!("{prefix}_trace_cache"), TraceCacheCL::<NT>::construct());
            let dsplit = sim.add_named(&format!("{prefix}_decode_split"), DecodeTemplateSplitCL::construct());
            let darb = sim.add_named(&format!("{prefix}_decode_arb"), DecodeArbCL::<8>::construct());
            let dq = sim.add_named(&format!("{prefix}_delivery_q"), DeliveryQueueCL::<24, W, 2, NT, 8>::construct());
            let tc = sim.add_named(&format!("{prefix}_tct"), TraceConfidenceCL::<512, NT, 2, 16, 4>::construct(true));
            (Some(lt), Some(dt), Some(tdir), Some(tbuf), Some(tcache), Some(dsplit), Some(darb), Some(dq), Some(tc))
        } else {
            (None, None, None, None, None, None, None, None, None)
        };
        let decode = sim.add_named(
            &format!("{prefix}_decode"),
            DecodeT::<NT, W, PB_CAP, DR_CAP, ORD_DECODE_W, TRACE_ENABLE>::construct_default(),
        );

        // 1. Bridge -> Fetch, Decode, BAC.
        {
            let mut br = bridge.borrow_mut();
            bind(&mut br.call_fetch_bc, &fetch, FetchT::<NT, W, FQ_CAP, PDB_CAP, LANES, TRACE_ENABLE>::backward_ctrl_ref());
            bind(&mut br.call_decode_bc, &decode, DecodeT::<NT, W, PB_CAP, DR_CAP, ORD_DECODE_W, TRACE_ENABLE>::backward_ctrl_ref());
            bind(&mut br.call_bac_bc, &bac, BacT::<NT, PAIR_ENABLE, TRACE_ENABLE>::tick_req_ref());
            bind(&mut br.call_fetch_icache, &fetch, FetchT::<NT, W, FQ_CAP, PDB_CAP, LANES, TRACE_ENABLE>::icache_resp_ref());
            bind(&mut br.call_fetch_icache2, &fetch, FetchT::<NT, W, FQ_CAP, PDB_CAP, LANES, TRACE_ENABLE>::icache_resp2_ref());
        }

        // 2. BAC <-> BTB (or paired clear), BPU, WindowTransport (if L2), FTQ.
        {
            let mut b = bac.borrow_mut();
            if let Some(ref cp) = clear_pair {
                bind(&mut b.btb_clear_req, cp, BTBTargetedClearPair::clear_req_ref());
            } else {
                bind(&mut b.btb_clear_req, &btb, BtbL1T::clear_req_ref());
            }
            bind(&mut b.bpu_predict_ft, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH, PAIR_ENABLE>::predict_ft_ref());
            if let Some(ref tr) = transport {
                bind(&mut b.bpu_predict_ft_accept[0], &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH, PAIR_ENABLE>::predict_ft_accept_ref());
                bind(&mut b.bpu_finalized_record[0], tr, TransportT::<NT, LATENCY>::finalized_record_ref());
                if PAIR_ENABLE {
                    bind(&mut b.bpu_finalized_record_b[0], tr, TransportT::<NT, LATENCY>::finalized_record_b_ref());
                }
                bind(&mut b.bpu_consume_finalized[0], tr, TransportT::<NT, LATENCY>::consume_finalized_ref());
                bind(&mut b.bpu_retry_pending[0], tr, TransportT::<NT, LATENCY>::retry_pending_ref());
                bind(&mut b.bpu_void_inflight[0], &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH, PAIR_ENABLE>::void_inflight_ref());
                bind(&mut b.bpu_notify_ftq_full[0], &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH, PAIR_ENABLE>::notify_ftq_full_ref());
                bind(&mut b.ftq_window_capacity[0], &ftq, FtqT::<FTQ_N, NT, LANES>::window_capacity_ref());
                bind(&mut b.ftq_early_insert_pair[0], &ftq, FtqT::<FTQ_N, NT, LANES>::early_insert_pair_ref());
                bind(&mut b.ftq_confirm_ft[0], &ftq, FtqT::<FTQ_N, NT, LANES>::confirm_ft_ref());
                bind(&mut b.ftq_override_ft[0], &ftq, FtqT::<FTQ_N, NT, LANES>::override_ft_ref());
                bind(&mut b.ftq_retry_ft[0], &ftq, FtqT::<FTQ_N, NT, LANES>::retry_ft_ref());
                if let Some(ref tc) = tct {
                    bind(&mut b.tct_read[0], tc, TraceConfidenceCL::<512, NT, 2, 16, 4>::read_hints_ref());
                }
            }
            bind(&mut b.bpu_update, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH, PAIR_ENABLE>::update_ref());
            bind(&mut b.bpu_squash, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH, PAIR_ENABLE>::squash_ref());
            bind(&mut b.bpu_is_reachable, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH, PAIR_ENABLE>::is_reachable_ref());
            for tid in 0..NT {
                bind(&mut b.bpu_resolve[tid], &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH, PAIR_ENABLE>::resolve_ref(tid));
            }
            bind(&mut b.bpu_train_filter, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH, PAIR_ENABLE>::train_filter_ref());
            bind(&mut b.bpu_released_rows, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH, PAIR_ENABLE>::released_rows_ref());
            bind(&mut b.bpu_btb_flush, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH, PAIR_ENABLE>::btb_flush_req_ref());
            bind(&mut b.ftq_insert, &ftq, FtqT::<FTQ_N, NT, LANES>::bac_to_ftq_ref());
            bind(&mut b.ftq_squash, &ftq, FtqT::<FTQ_N, NT, LANES>::squash_ref());
            bind(&mut b.ftq_reset_state, &ftq, FtqT::<FTQ_N, NT, LANES>::reset_state_ref());
            bind(&mut b.ftq_is_full, &ftq, FtqT::<FTQ_N, NT, LANES>::is_full_ref());
            bind(&mut b.ftq_window_space, &ftq, FtqT::<FTQ_N, NT, LANES>::window_space_ref());
            bind(&mut b.ftq_is_ready, &ftq, FtqT::<FTQ_N, NT, LANES>::is_ready_ref());
            bind(&mut b.ftq_bb_idx_covering, &ftq, FtqT::<FTQ_N, NT, LANES>::bb_idx_covering_pc_ref());
        }

        // 3. BPU <-> BAC, L1/L2 BTB, L1/L2 CPred, RAS, IPred, WindowTransport.
        {
            let mut p = bpu.borrow_mut();
            bind(&mut p.predict_resp, &bac, BacT::<NT, PAIR_ENABLE, TRACE_ENABLE>::predict_resp_in_ref());
            bind(&mut p.squash_resp, &bac, BacT::<NT, PAIR_ENABLE, TRACE_ENABLE>::squash_resp_in_ref());
            bind(&mut p.btb_window_req, &btb, BtbL1T::fixed_window_req_ref());
            bind(&mut p.btb_update, &btb, BtbL1T::update_req_ref());
            bind(&mut p.btb_flush, &btb, BtbL1T::flush_req_ref());

            match &l1_cpred {
                L1CPredHandle::Gshare(gsh) => {
                    type G1<const C: usize, const G: u32, const H: usize> = GshL1T<C, G, H>;
                    bind(&mut p.cpred_batch_lookup, gsh, G1::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::batch_lookup_req_ref());
                    bind(&mut p.cpred_update_hist, gsh, G1::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::update_hist_req_ref());
                    bind(&mut p.cpred_train, gsh, G1::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::train_req_ref());
                    bind(&mut p.cpred_set_ghr, gsh, G1::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::set_ghr_req_ref());
                    bind(&mut p.cpred_squash_to, gsh, G1::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::squash_to_req_ref());
                    bind(&mut p.cpred_chkpt_alloc, gsh, G1::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::chkpt_alloc_ref());
                    bind(&mut p.cpred_release_head, gsh, G1::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::release_head_req_ref());
                    bind(&mut p.cpred_curr_ghr, gsh, G1::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::curr_ghr_ref());
                    bind(&mut p.cpred_chkpt_ghr, gsh, G1::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::chkpt_ghr_at_ref());
                    if L2_ENABLE {
                        bind(&mut p.cpred_fill[0], gsh, G1::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::fill_req_ref());
                        bind(&mut p.cpred_advance_front[0], gsh, G1::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::advance_front_req_ref());
                        bind(&mut p.cpred_retry_restore[0], gsh, G1::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::retry_restore_req_ref());
                        if L2_CPRED == CPRED_TAGE {
                            bind(&mut p.cpred_chkpt_write[0], gsh, G1::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::chkpt_write_ref());
                            bind(&mut p.cpred_chkpt_payload[0], gsh, G1::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::chkpt_payload_at_ref());
                        }
                    }
                }
                L1CPredHandle::Bimodal(bim) => {
                    type B1<const C: usize, const H: usize> = BimL1T<C, H>;
                    bind(&mut p.cpred_batch_lookup, bim, B1::<GSH_CTRS, HIST_DEPTH>::batch_lookup_req_ref());
                    bind(&mut p.cpred_update_hist, bim, B1::<GSH_CTRS, HIST_DEPTH>::update_hist_req_ref());
                    bind(&mut p.cpred_train, bim, B1::<GSH_CTRS, HIST_DEPTH>::train_req_ref());
                    bind(&mut p.cpred_set_ghr, bim, B1::<GSH_CTRS, HIST_DEPTH>::set_ghr_req_ref());
                    bind(&mut p.cpred_squash_to, bim, B1::<GSH_CTRS, HIST_DEPTH>::squash_to_req_ref());
                    bind(&mut p.cpred_chkpt_alloc, bim, B1::<GSH_CTRS, HIST_DEPTH>::chkpt_alloc_ref());
                    bind(&mut p.cpred_release_head, bim, B1::<GSH_CTRS, HIST_DEPTH>::release_head_req_ref());
                    bind(&mut p.cpred_curr_ghr, bim, B1::<GSH_CTRS, HIST_DEPTH>::curr_ghr_ref());
                    bind(&mut p.cpred_chkpt_ghr, bim, B1::<GSH_CTRS, HIST_DEPTH>::chkpt_ghr_at_ref());
                    if L2_ENABLE {
                        bind(&mut p.cpred_fill[0], bim, B1::<GSH_CTRS, HIST_DEPTH>::fill_req_ref());
                        bind(&mut p.cpred_advance_front[0], bim, B1::<GSH_CTRS, HIST_DEPTH>::advance_front_req_ref());
                        bind(&mut p.cpred_retry_restore[0], bim, B1::<GSH_CTRS, HIST_DEPTH>::retry_restore_req_ref());
                        if L2_CPRED == CPRED_TAGE {
                            bind(&mut p.cpred_chkpt_write[0], bim, B1::<GSH_CTRS, HIST_DEPTH>::chkpt_write_ref());
                            bind(&mut p.cpred_chkpt_payload[0], bim, B1::<GSH_CTRS, HIST_DEPTH>::chkpt_payload_at_ref());
                        }
                    }
                }
            }

            bind(&mut p.ras_push, &ras, RasT::<HIST_DEPTH, NT>::push_req_ref());
            bind(&mut p.ras_pop, &ras, RasT::<HIST_DEPTH, NT>::pop_req_ref());
            bind(&mut p.ras_squash_to, &ras, RasT::<HIST_DEPTH, NT>::squash_to_req_ref());
            bind(&mut p.ras_commit, &ras, RasT::<HIST_DEPTH, NT>::commit_req_ref());
            bind(&mut p.ipred_lookup, &ipred, IpredT::<NT, HIST_DEPTH>::lookup_req_ref());
            bind(&mut p.ipred_spec_update, &ipred, IpredT::<NT, HIST_DEPTH>::spec_update_req_ref());
            bind(&mut p.ipred_correct, &ipred, IpredT::<NT, HIST_DEPTH>::correct_req_ref());
            bind(&mut p.ipred_squash_to, &ipred, IpredT::<NT, HIST_DEPTH>::squash_to_req_ref());
            bind(&mut p.ipred_commit, &ipred, IpredT::<NT, HIST_DEPTH>::commit_req_ref());

            if L2_ENABLE {
                let tr = transport.as_ref().unwrap();
                let bl2 = btb_l2.as_ref().unwrap();
                bind(&mut p.predict_provisional[0], &bac, BacT::<NT, PAIR_ENABLE, TRACE_ENABLE>::predict_provisional_in_ref());
                bind(&mut p.l2_transport_accept[0], tr, TransportT::<NT, LATENCY>::accept_ref());
                bind(&mut p.l2_transport_due[0], tr, TransportT::<NT, LATENCY>::due_head_ref());
                bind(&mut p.l2_transport_can_finalize[0], tr, TransportT::<NT, LATENCY>::can_finalize_ref());
                bind(&mut p.l2_transport_finalize[0], tr, TransportT::<NT, LATENCY>::finalize_ref());
                bind(&mut p.l2_transport_retry[0], tr, TransportT::<NT, LATENCY>::retry_after_repair_ref());
                bind(&mut p.l2_transport_void[0], tr, TransportT::<NT, LATENCY>::void_inflight_ref());
                bind(&mut p.btb_fill[0], &btb, BtbL1T::fill_req_ref());
                bind(&mut p.btb_l2_window_req[0], bl2, BtbL2T::<64>::window_req_ref());
                bind(&mut p.btb_l2_update[0], bl2, BtbL2T::<64>::update_req_ref());
                bind(&mut p.btb_l2_flush[0], bl2, BtbL2T::<64>::flush_req_ref());
                bind(&mut p.ras_forward_return[0], &ras, RasT::<HIST_DEPTH, NT>::forward_return_ref());
                bind(&mut p.ras_enqueue_pending[0], &ras, RasT::<HIST_DEPTH, NT>::enqueue_pending_effect_ref());
                bind(&mut p.ras_finalize_pending[0], &ras, RasT::<HIST_DEPTH, NT>::finalize_pending_effect_ref());
                bind(&mut p.ras_cancel_pending[0], &ras, RasT::<HIST_DEPTH, NT>::cancel_pending_from_ref());
                bind(&mut p.ipred_peek_lookup[0], &ipred, IpredT::<NT, HIST_DEPTH>::peek_lookup_ref());
                if PAIR_ENABLE {
                    bind(&mut p.predict_provisional_pair[0], &bac, BacT::<NT, PAIR_ENABLE, TRACE_ENABLE>::predict_provisional_pair_in_ref());
                    bind(&mut p.l2_transport_accept_pair[0], tr, TransportT::<NT, LATENCY>::accept_pair_ref());
                    bind(&mut p.l2_transport_due_b[0], tr, TransportT::<NT, LATENCY>::due_head_b_ref());
                    bind(&mut p.l2_transport_finalize_pair[0], tr, TransportT::<NT, LATENCY>::finalize_pair_ref());
                    bind(&mut p.l2_transport_finalize_a_retry_b[0], tr, TransportT::<NT, LATENCY>::finalize_a_retry_b_ref());
                    bind(&mut p.btb_l2_window_peek[0], bl2, BtbL2T::<64>::committed_window_ref());
                    let pbtb = pair_btb.as_ref().unwrap();
                    let ppred = pair_pred.as_ref().unwrap();
                    bind(&mut p.pair_btb_check[0], pbtb, LookaheadPairedBtbCL::<64, 2>::check_candidate_ref());
                    bind(&mut p.pair_btb_stage[0], pbtb, LookaheadPairedBtbCL::<64, 2>::read_leader_for_next_ref());
                    bind(&mut p.pair_btb_invalidate[0], pbtb, LookaheadPairedBtbCL::<64, 2>::invalidate_candidate_ref());
                    bind(&mut p.pair_btb_learn[0], pbtb, LookaheadPairedBtbCL::<64, 2>::learn_descriptor_ref());
                    bind(&mut p.pair_pred_query[0], ppred, PairPredictCL::<NT>::query_ref());
                    bind(&mut p.pair_pred_train[0], ppred, PairPredictCL::<NT>::train_ref());
                }

                match l2_cpred.as_ref().unwrap() {
                    L2CPredHandle::Gshare(g2) => {
                        type G2<const C: usize, const G: u32, const H: usize> = GshL2T<C, G, H>;
                        bind(&mut p.cpred_l2_window_at[0], g2, G2::<CPRED_L2_COUNTERS, GHR_WIDTH, HIST_DEPTH>::window_at_ref());
                        bind(&mut p.cpred_l2_train[0], g2, G2::<CPRED_L2_COUNTERS, GHR_WIDTH, HIST_DEPTH>::train_req_ref());
                        bind(&mut p.cpred_l2_chkpt_alloc[0], g2, G2::<CPRED_L2_COUNTERS, GHR_WIDTH, HIST_DEPTH>::chkpt_alloc_ref());
                        bind(&mut p.cpred_l2_squash_to[0], g2, G2::<CPRED_L2_COUNTERS, GHR_WIDTH, HIST_DEPTH>::squash_to_req_ref());
                        bind(&mut p.cpred_l2_release_head[0], g2, G2::<CPRED_L2_COUNTERS, GHR_WIDTH, HIST_DEPTH>::release_head_req_ref());
                    }
                    L2CPredHandle::Bimodal(b2) => {
                        type B2<const C: usize, const H: usize> = BimL2T<C, H>;
                        bind(&mut p.cpred_l2_window_at[0], b2, B2::<CPRED_L2_COUNTERS, HIST_DEPTH>::window_at_ref());
                        bind(&mut p.cpred_l2_train[0], b2, B2::<CPRED_L2_COUNTERS, HIST_DEPTH>::train_req_ref());
                        bind(&mut p.cpred_l2_chkpt_alloc[0], b2, B2::<CPRED_L2_COUNTERS, HIST_DEPTH>::chkpt_alloc_ref());
                        bind(&mut p.cpred_l2_squash_to[0], b2, B2::<CPRED_L2_COUNTERS, HIST_DEPTH>::squash_to_req_ref());
                        bind(&mut p.cpred_l2_release_head[0], b2, B2::<CPRED_L2_COUNTERS, HIST_DEPTH>::release_head_req_ref());
                    }
                    L2CPredHandle::Tage(t2) => {
                        bind(&mut p.tage_window_at[0], t2, TageV2CL::<4>::window_at_req_ref());
                        bind(&mut p.tage_window_result[0], t2, TageV2CL::<4>::window_result_req_ref());
                        if PAIR_ENABLE {
                            bind(&mut p.tage_window_result_b[0], t2, TageV2CL::<4>::window_result_b_req_ref());
                        }
                        bind(&mut p.tage_flush_pipeline[0], t2, TageV2CL::<4>::flush_pipeline_req_ref());
                        bind(&mut p.tage_finalize_path[0], t2, TageV2CL::<4>::finalize_path_req_ref());
                        bind(&mut p.tage_retry_path[0], t2, TageV2CL::<4>::retry_path_req_ref());
                        bind(&mut p.tage_squash_path[0], t2, TageV2CL::<4>::squash_path_req_ref());
                        bind(&mut p.tage_checkpoint_image[0], t2, TageV2CL::<4>::checkpoint_image_req_ref());
                        bind(&mut p.tage_train_resolve[0], t2, TageV2CL::<4>::train_resolve_req_ref());
                    }
                    L2CPredHandle::TageSc(t2) => {
                        bind(&mut p.tage_window_at[0], t2, TageScL2T::window_at_req_ref());
                        bind(&mut p.tage_window_result[0], t2, TageScL2T::window_result_req_ref());
                        if PAIR_ENABLE {
                            bind(&mut p.tage_window_result_b[0], t2, TageScL2T::window_result_b_req_ref());
                        }
                        bind(&mut p.tage_flush_pipeline[0], t2, TageScL2T::flush_pipeline_req_ref());
                        bind(&mut p.tage_finalize_path[0], t2, TageScL2T::finalize_path_req_ref());
                        bind(&mut p.tage_retry_path[0], t2, TageScL2T::retry_path_req_ref());
                        bind(&mut p.tage_squash_path[0], t2, TageScL2T::squash_path_req_ref());
                        bind(&mut p.tage_checkpoint_image[0], t2, TageScL2T::checkpoint_image_req_ref());
                        bind(&mut p.tage_train_resolve[0], t2, TageScL2T::train_resolve_req_ref());
                    }
                }
            }
        }

        // 4. Fetch <-> FTQ & Decode.
        {
            let mut f = fetch.borrow_mut();
            bind(&mut f.bac_resteer, &bac, BacT::<NT, PAIR_ENABLE, TRACE_ENABLE>::fetch_resteer_ref());
            bind(&mut f.fetch_to_decode, &decode, DecodeT::<NT, W, PB_CAP, DR_CAP, ORD_DECODE_W, TRACE_ENABLE>::fetch_from_ref());
            bind(&mut f.ftq_pop_head, &ftq, FtqT::<FTQ_N, NT, LANES>::pop_head_count_ref());
            bind(&mut f.ftq_peek_peek, &ftq, FtqT::<FTQ_N, NT, LANES>::ftq_peek_peek_ref());
            bind(&mut f.ftq_peek_pair, &ftq, FtqT::<FTQ_N, NT, LANES>::ftq_peek_pair_ref());
            bind(&mut f.ftq_peek_pair_tokens, &ftq, FtqT::<FTQ_N, NT, LANES>::ftq_peek_pair_tokens_ref());
            bind(&mut f.ftq_peek_confirmed_head, &ftq, FtqT::<FTQ_N, NT, LANES>::peek_confirmed_head_committed_ref());
            bind(&mut f.ftq_removed_tokens, &ftq, FtqT::<FTQ_N, NT, LANES>::get_removed_tokens_ref());
            bind(&mut f.ftq_peek_valid, &ftq, FtqT::<FTQ_N, NT, LANES>::ftq_peek_valid_ref());
            bind(&mut f.ftq_peek_advance, &ftq, FtqT::<FTQ_N, NT, LANES>::ftq_peek_advance_count_ref());
            bind(&mut f.ftq_peek_reset, &ftq, FtqT::<FTQ_N, NT, LANES>::ftq_peek_reset_ref());
            if let Some(ref lt) = live_trace {
                bind(&mut f.trace_lookup[0], lt, LiveTraceCacheCL::<32, 4>::lookup_ref());
                bind(&mut f.trace_install[0], lt, LiveTraceCacheCL::<32, 4>::install_ref());
                bind(&mut f.trace_revoke[0], lt, LiveTraceCacheCL::<32, 4>::revoke_line_ref_ref());
                bind(&mut f.trace_flush[0], lt, LiveTraceCacheCL::<32, 4>::flush_all_ref());
            }
            if let Some(ref dt) = decoded_trace {
                bind(&mut f.decoded_trace_flush[0], dt, DecodedTraceCacheCL::<64, 4>::flush_all_ref());
            }
            if let Some(ref tdir) = trace_dir {
                bind(&mut f.trace_dir_inv_all[0], tdir, TraceDirectoryCL::<128, 4, 4, 2>::invalidate_all_ref());
                bind(&mut f.trace_dir_inv_line[0], tdir, TraceDirectoryCL::<128, 4, 4, 2>::invalidate_line_ref_ref());
            }
            if let Some(ref tcache) = trace_cache {
                bind(&mut f.trace_cache_inv_line[0], tcache, TraceCacheCL::<NT>::invalidate_line_ref());
                bind(&mut f.trace_cache_cancel[0], tcache, TraceCacheCL::<NT>::cancel_thread_ref());
            }
            if let Some(ref tc) = tct {
                bind(&mut f.tct_feedback[0], tc, TraceConfidenceCL::<512, NT, 2, 16, 4>::push_feedback_ref());
                bind(&mut f.tct_retry_inc[0], tc, TraceConfidenceCL::<512, NT, 2, 16, 4>::record_retry_opportunity_ref());
            }
        }

        // 5. Decode <-> Fetch & Bridge.
        {
            let mut d = decode.borrow_mut();
            bind(&mut d.decode_squash_to_fetch, &fetch, FetchT::<NT, W, FQ_CAP, PDB_CAP, LANES, TRACE_ENABLE>::decode_squash_to_fetch_ref());
            bind(&mut d.decode_bpu_correction, &bridge, BridgeT::<NT, LANES>::decode_bpu_correction_ref());
            bind(&mut d.decode_drain_sel, &fetch, FetchT::<NT, W, FQ_CAP, PDB_CAP, LANES, TRACE_ENABLE>::decode_drain_sel_ref());
            bind(&mut d.fetch_tid_not_empty, &fetch, FetchT::<NT, W, FQ_CAP, PDB_CAP, LANES, TRACE_ENABLE>::get_fd_tid_not_empty_ref());
            if let Some(ref dt) = decoded_trace {
                bind(&mut d.decoded_trace_lookup[0], dt, DecodedTraceCacheCL::<64, 4>::lookup_ref());
                bind(&mut d.decoded_trace_install[0], dt, DecodedTraceCacheCL::<64, 4>::install_ref());
            }
        }

        Self {
            bridge,
            bac,
            bpu,
            btb,
            l1_cpred,
            transport,
            btb_l2,
            pair_btb,
            pair_pred,
            clear_pair,
            l2_cpred,
            ras,
            ipred,
            ftq,
            fetch,
            live_trace,
            decoded_trace,
            trace_dir,
            trace_buf,
            trace_cache,
            decode_split,
            decode_arb,
            delivery_q,
            tct,
            decode,
            trace_cfg,
        }
    }
}
