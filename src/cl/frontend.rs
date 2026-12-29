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
use crate::cl::bpred_unit_v2::transport::WindowTransport;
use crate::cl::bpred_unit_v2::{BPredConfig, BPredUnitV2CL};
use crate::cl::btb_bank_v2::BTBBankV2;
use crate::cl::btb_v2::BTBTargetedClearPair;
use crate::cl::decode::DecodeCL;
use crate::cl::fetch::FetchCL;
use crate::cl::ftq::FTQ;
use crate::cl::gshare_v2::GshareV2CL;
use crate::cl::indirect_pred::SimpleIndirectPredictor;
use crate::cl::params::{
    BPU_GHR_WIDTH, BTB_L2_WAYS, BTB_SETS, BTB_TAG_BITS, BTB_WAYS, CPRED_L1_BANKS,
    CPRED_L1_COUNTERS, CPRED_L2_BANKS, CPRED_L2_COUNTERS, CPRED_L2_TRAIN_BUF_DEPTH,
    FETCH_PDB_ENTRIES, FETCH_QUEUE_DEPTH, FT_SIZE, FT_SIZE_SLOTS, IPRED_ASSOC, IPRED_SETS,
    MAX_BPU_HISTORY_DEPTH, MAX_THREADS, RAS_DEPTH,
};
use crate::cl::ras::RAS;
use crate::cl::types::{
    BACBackwardCtrlBus, BranchType, DecodeBPUCorrectionReq, DecodeBackwardCtrl, FetchBackwardCtrl,
    FrontendBackwardCtrl, ICacheToFetchResp,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, Pending, Sim};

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
pub struct FrontendBridgeCL<const NT: usize = MAX_THREADS> {
    #[state(default = 0)]
    pub state_cycle_count: u64,
    #[state(default = false)]
    state_dec_corr_valid: bool,
    #[state(default = DEC_BPU_CORR_EMPTY)]
    state_dec_corr: DecodeBPUCorrectionReq,

    // Layer-1 pending inputs.
    #[pending(vis = bypass)]
    pending_bc: Pending<FrontendBackwardCtrl<NT>>,
    #[pending(vis = bypass)]
    pending_icache_resp: Pending<ICacheToFetchResp>,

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
}

impl<const NT: usize> FrontendBridgeCL<NT> {
    pub fn construct() -> Self {
        assert!(NT >= 1);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const NT: usize> FrontendBridgeCL<NT> {
    #[callee(rdy = !self.pending_bc.valid(), vis = bypass)]
    pub fn backward_ctrl(&mut self, req: FrontendBackwardCtrl<NT>) {
        self.pending_bc.set(req);
    }

    #[callee(rdy = !self.pending_icache_resp.valid(), vis = bypass)]
    pub fn icache_resp(&mut self, resp: ICacheToFetchResp) {
        self.pending_icache_resp.set(resp);
    }

    /// Registered sink for DecodeCL::decode_bpu_correction (F-41).
    #[callee(rdy = !self.pending_dec_corr.valid())]
    pub fn decode_bpu_correction(&mut self, req: DecodeBPUCorrectionReq) {
        self.pending_dec_corr.set(req);
    }

    #[once]
    pub fn up_dispatch(&mut self) {
        if let Some(ir) = self.pending_icache_resp.try_consume() {
            if self.call_fetch_icache.rdy() {
                self.call_fetch_icache.call(ir);
            }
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
        self.state_cycle_count = self.state_cycle_count.wrapping_add(1);
        self.state_dec_corr_valid = false;
        if let Some(c) = self.pending_dec_corr.try_consume() {
            self.state_dec_corr_valid = true;
            self.state_dec_corr = c;
        }
    }
}

type GshT<const C: usize, const G: u32, const H: usize> =
    GshareV2CL<C, G, 2, 1, H, CPRED_L1_BANKS>;

/// Composed FrontendV2 subsystem handles (all 10 blocks wired inside `Sim`).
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
> {
    pub bridge: CompHandle<FrontendBridgeCL<NT>>,
    pub bac: CompHandle<BACV2<NT>>,
    pub bpu: CompHandle<BPredUnitV2CL<HIST_DEPTH, NT, GHR_WIDTH>>,
    pub btb: CompHandle<BTBBankV2<BTB_SETS, BTB_SETS, BTB_WAYS, BTB_TAG_BITS, FT_SIZE, FT_SIZE_SLOTS, 17, 1>>,
    pub gsh: CompHandle<GshT<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>>,
    pub ras: CompHandle<RAS<RAS_DEPTH, NT, HIST_DEPTH>>,
    pub ipred: CompHandle<SimpleIndirectPredictor<IPRED_SETS, IPRED_ASSOC, NT, HIST_DEPTH>>,
    pub ftq: CompHandle<FTQ<FTQ_N, NT>>,
    pub fetch: CompHandle<FetchCL<NT, W, FQ_CAP, PDB_CAP>>,
    pub decode: CompHandle<DecodeCL<NT, W, PB_CAP, DR_CAP>>,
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
    > FrontendV2<NT, W, FTQ_N, FQ_CAP, PDB_CAP, PB_CAP, DR_CAP, HIST_DEPTH, GHR_WIDTH, GSH_CTRS>
{
    pub fn build(sim: &mut Sim, prefix: &str, ipred_enabled: bool) -> Self {
        Self::build_with_config(
            sim,
            prefix,
            BPredConfig {
                ipred_enabled,
                ..BPredConfig::default()
            },
        )
    }

    pub fn build_with_config(sim: &mut Sim, prefix: &str, cfg: BPredConfig) -> Self {
        cfg.validate::<NT>();
        assert!(
            !cfg.l2_enable,
            "FrontendV2 default builder is one-cycle; l2_enable requires multi-cycle composition"
        );
        type BacT<const N: usize> = BACV2<N>;
        type BpuT<const H: usize, const N: usize, const G: u32> = BPredUnitV2CL<H, N, G>;
        type BtbT = BTBBankV2<BTB_SETS, BTB_SETS, BTB_WAYS, BTB_TAG_BITS, FT_SIZE, FT_SIZE_SLOTS, 17, 1>;
        type RasT<const H: usize, const N: usize> = RAS<RAS_DEPTH, N, H>;
        type IpredT<const N: usize, const H: usize> =
            SimpleIndirectPredictor<IPRED_SETS, IPRED_ASSOC, N, H>;
        type FtqT<const F: usize, const N: usize> = FTQ<F, N>;
        type FetchT<const N: usize, const WW: usize, const FQ: usize, const PDB: usize> =
            FetchCL<N, WW, FQ, PDB>;
        type DecodeT<const N: usize, const WW: usize, const PB: usize, const DR: usize> =
            DecodeCL<N, WW, PB, DR>;
        type BridgeT<const N: usize> = FrontendBridgeCL<N>;

        let bridge = sim.add_named(&format!("{prefix}_bridge"), BridgeT::<NT>::construct());
        let bac = sim.add_named(&format!("{prefix}_bac"), BacT::<NT>::construct());
        let bpu = sim.add_named(
            &format!("{prefix}_bpu"),
            BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::construct_with_config(cfg),
        );
        let btb = sim.add_named(&format!("{prefix}_btb"), BtbT::construct(0));
        let gsh = sim.add_named(
            &format!("{prefix}_gsh"),
            GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::construct(),
        );
        let ras = sim.add_named(&format!("{prefix}_ras"), RasT::<HIST_DEPTH, NT>::construct());
        let ipred = sim.add_named(
            &format!("{prefix}_ipred"),
            IpredT::<NT, HIST_DEPTH>::construct_default(),
        );
        let ftq = sim.add_named(&format!("{prefix}_ftq"), FtqT::<FTQ_N, NT>::construct());
        let fetch = sim.add_named(
            &format!("{prefix}_fetch"),
            FetchT::<NT, W, FQ_CAP, PDB_CAP>::construct(),
        );
        let decode = sim.add_named(
            &format!("{prefix}_decode"),
            DecodeT::<NT, W, PB_CAP, DR_CAP>::construct_default(),
        );

        // 1. Bridge -> Fetch, Decode, BAC.
        {
            let mut br = bridge.borrow_mut();
            bind(&mut br.call_fetch_bc, &fetch, FetchT::<NT, W, FQ_CAP, PDB_CAP>::backward_ctrl_ref());
            bind(&mut br.call_decode_bc, &decode, DecodeT::<NT, W, PB_CAP, DR_CAP>::backward_ctrl_ref());
            bind(&mut br.call_bac_bc, &bac, BacT::<NT>::tick_req_ref());
            bind(&mut br.call_fetch_icache, &fetch, FetchT::<NT, W, FQ_CAP, PDB_CAP>::icache_resp_ref());
        }

        // 2. BAC <-> BTB, BPU, FTQ.
        {
            let mut b = bac.borrow_mut();
            bind(&mut b.btb_clear_req, &btb, BtbT::clear_req_ref());
            bind(&mut b.bpu_predict_ft, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::predict_ft_ref());
            bind(&mut b.bpu_update, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::update_ref());
            bind(&mut b.bpu_squash, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::squash_ref());
            bind(&mut b.bpu_is_reachable, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::is_reachable_ref());
            for tid in 0..NT {
                bind(&mut b.bpu_resolve[tid], &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::resolve_ref(tid));
            }
            bind(&mut b.bpu_train_filter, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::train_filter_ref());
            bind(&mut b.bpu_released_rows, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::released_rows_ref());
            bind(&mut b.bpu_btb_flush, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::btb_flush_req_ref());
            bind(&mut b.ftq_insert, &ftq, FtqT::<FTQ_N, NT>::bac_to_ftq_ref());
            bind(&mut b.ftq_squash, &ftq, FtqT::<FTQ_N, NT>::squash_ref());
            bind(&mut b.ftq_reset_state, &ftq, FtqT::<FTQ_N, NT>::reset_state_ref());
            bind(&mut b.ftq_is_full, &ftq, FtqT::<FTQ_N, NT>::is_full_ref());
            bind(&mut b.ftq_window_space, &ftq, FtqT::<FTQ_N, NT>::window_space_ref());
            bind(&mut b.ftq_is_ready, &ftq, FtqT::<FTQ_N, NT>::is_ready_ref());
            bind(&mut b.ftq_bb_idx_covering, &ftq, FtqT::<FTQ_N, NT>::bb_idx_covering_pc_ref());
        }

        // 3. BPU <-> BAC responses, BTB, Gshare, RAS, IPred.
        {
            let mut p = bpu.borrow_mut();
            bind(&mut p.predict_resp, &bac, BacT::<NT>::predict_resp_in_ref());
            bind(&mut p.squash_resp, &bac, BacT::<NT>::squash_resp_in_ref());
            bind(&mut p.btb_window_req, &btb, BtbT::fixed_window_req_ref());
            bind(&mut p.btb_update, &btb, BtbT::update_req_ref());
            bind(&mut p.btb_flush, &btb, BtbT::flush_req_ref());
            bind(&mut p.cpred_batch_lookup, &gsh, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::batch_lookup_req_ref());
            bind(&mut p.cpred_update_hist, &gsh, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::update_hist_req_ref());
            bind(&mut p.cpred_train, &gsh, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::train_req_ref());
            bind(&mut p.cpred_set_ghr, &gsh, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::set_ghr_req_ref());
            bind(&mut p.cpred_squash_to, &gsh, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::squash_to_req_ref());
            bind(&mut p.cpred_chkpt_alloc, &gsh, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::chkpt_alloc_ref());
            bind(&mut p.cpred_release_head, &gsh, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::release_head_req_ref());
            bind(&mut p.cpred_curr_ghr, &gsh, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::curr_ghr_ref());
            bind(&mut p.cpred_chkpt_ghr, &gsh, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::chkpt_ghr_at_ref());
            bind(&mut p.ras_push, &ras, RasT::<HIST_DEPTH, NT>::push_req_ref());
            bind(&mut p.ras_pop, &ras, RasT::<HIST_DEPTH, NT>::pop_req_ref());
            bind(&mut p.ras_squash_to, &ras, RasT::<HIST_DEPTH, NT>::squash_to_req_ref());
            bind(&mut p.ras_commit, &ras, RasT::<HIST_DEPTH, NT>::commit_req_ref());
            bind(&mut p.ipred_lookup, &ipred, IpredT::<NT, HIST_DEPTH>::lookup_req_ref());
            bind(&mut p.ipred_spec_update, &ipred, IpredT::<NT, HIST_DEPTH>::spec_update_req_ref());
            bind(&mut p.ipred_correct, &ipred, IpredT::<NT, HIST_DEPTH>::correct_req_ref());
            bind(&mut p.ipred_squash_to, &ipred, IpredT::<NT, HIST_DEPTH>::squash_to_req_ref());
            bind(&mut p.ipred_commit, &ipred, IpredT::<NT, HIST_DEPTH>::commit_req_ref());
        }

        // 4. Fetch <-> FTQ & Decode.
        {
            let mut f = fetch.borrow_mut();
            bind(&mut f.bac_resteer, &bac, BacT::<NT>::fetch_resteer_ref());
            bind(&mut f.fetch_to_decode, &decode, DecodeT::<NT, W, PB_CAP, DR_CAP>::fetch_from_ref());
            bind(&mut f.ftq_pop_head, &ftq, FtqT::<FTQ_N, NT>::pop_head_ref());
            bind(&mut f.ftq_peek_peek, &ftq, FtqT::<FTQ_N, NT>::ftq_peek_peek_ref());
            bind(&mut f.ftq_peek_valid, &ftq, FtqT::<FTQ_N, NT>::ftq_peek_valid_ref());
            bind(&mut f.ftq_peek_advance, &ftq, FtqT::<FTQ_N, NT>::ftq_peek_advance_ref());
            bind(&mut f.ftq_peek_reset, &ftq, FtqT::<FTQ_N, NT>::ftq_peek_reset_ref());
        }

        // 5. Decode <-> Fetch & Bridge.
        {
            let mut d = decode.borrow_mut();
            bind(&mut d.decode_squash_to_fetch, &fetch, FetchT::<NT, W, FQ_CAP, PDB_CAP>::decode_squash_to_fetch_ref());
            bind(&mut d.decode_bpu_correction, &bridge, BridgeT::<NT>::decode_bpu_correction_ref());
            bind(&mut d.decode_drain_sel, &fetch, FetchT::<NT, W, FQ_CAP, PDB_CAP>::decode_drain_sel_ref());
            bind(&mut d.fetch_tid_not_empty, &fetch, FetchT::<NT, W, FQ_CAP, PDB_CAP>::get_fd_tid_not_empty_ref());
        }

        Self {
            bridge,
            bac,
            bpu,
            btb,
            gsh,
            ras,
            ipred,
            ftq,
            fetch,
            decode,
        }
    }
}


type GshL2T<const C: usize, const G: u32, const H: usize> =
    GshareV2CL<C, G, 2, 1, H, CPRED_L2_BANKS, true, CPRED_L2_TRAIN_BUF_DEPTH>;

/// Composed 14-component multi-cycle FrontendV2 subsystem (`L2Enable = true`).
/// Wires `BACV2` + `BPredUnitV2CL` + `WindowTransport` + L1/L2 `BTBBankV2` +
/// `BTBTargetedClearPair` + L1/L2 `GshareV2CL` + `RAS` + `SimpleIndirectPredictor` +
/// `FTQ` + `FetchCL` + `DecodeCL` + `FrontendBridgeCL`.
pub struct FrontendV2MultiCycle<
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
    const GSH_L2_CTRS: usize = CPRED_L2_COUNTERS,
    const LATENCY: usize = 2,
    const BTB_L2_SETS: usize = 64,
> {
    pub bridge: CompHandle<FrontendBridgeCL<NT>>,
    pub bac: CompHandle<BACV2<NT>>,
    pub bpu: CompHandle<BPredUnitV2CL<HIST_DEPTH, NT, GHR_WIDTH>>,
    pub transport: CompHandle<WindowTransport<NT, LATENCY>>,
    pub btb_l1: CompHandle<BTBBankV2<BTB_SETS, BTB_SETS, BTB_WAYS, BTB_TAG_BITS, FT_SIZE, FT_SIZE_SLOTS, 17, 1>>,
    pub btb_l2: CompHandle<BTBBankV2<BTB_L2_SETS, BTB_L2_SETS, BTB_L2_WAYS, BTB_TAG_BITS, FT_SIZE, FT_SIZE_SLOTS, 17, 1>>,
    pub clear_pair: CompHandle<BTBTargetedClearPair>,
    pub gsh_l1: CompHandle<GshT<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>>,
    pub gsh_l2: CompHandle<GshL2T<GSH_L2_CTRS, GHR_WIDTH, HIST_DEPTH>>,
    pub ras: CompHandle<RAS<RAS_DEPTH, NT, HIST_DEPTH>>,
    pub ipred: CompHandle<SimpleIndirectPredictor<IPRED_SETS, IPRED_ASSOC, NT, HIST_DEPTH>>,
    pub ftq: CompHandle<FTQ<FTQ_N, NT>>,
    pub fetch: CompHandle<FetchCL<NT, W, FQ_CAP, PDB_CAP>>,
    pub decode: CompHandle<DecodeCL<NT, W, PB_CAP, DR_CAP>>,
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
        const GSH_L2_CTRS: usize,
        const LATENCY: usize,
        const BTB_L2_SETS: usize,
    >
    FrontendV2MultiCycle<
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
        GSH_L2_CTRS,
        LATENCY,
        BTB_L2_SETS,
    >
{
    pub fn build_with_config(sim: &mut Sim, prefix: &str, cfg: BPredConfig) -> Self {
        cfg.validate::<NT>();
        assert!(
            cfg.l2_enable && cfg.predict_latency == LATENCY,
            "FrontendV2MultiCycle requires l2_enable=true and cfg.predict_latency == LATENCY"
        );
        type BacT<const N: usize> = BACV2<N>;
        type BpuT<const H: usize, const N: usize, const G: u32> = BPredUnitV2CL<H, N, G>;
        type TransportT<const N: usize, const L: usize> = WindowTransport<N, L>;
        type BtbL1T = BTBBankV2<BTB_SETS, BTB_SETS, BTB_WAYS, BTB_TAG_BITS, FT_SIZE, FT_SIZE_SLOTS, 17, 1>;
        type BtbL2T<const S: usize> = BTBBankV2<S, S, BTB_L2_WAYS, BTB_TAG_BITS, FT_SIZE, FT_SIZE_SLOTS, 17, 1>;
        type RasT<const H: usize, const N: usize> = RAS<RAS_DEPTH, N, H>;
        type IpredT<const N: usize, const H: usize> =
            SimpleIndirectPredictor<IPRED_SETS, IPRED_ASSOC, N, H>;
        type FtqT<const F: usize, const N: usize> = FTQ<F, N>;
        type FetchT<const N: usize, const WW: usize, const FQ: usize, const PDB: usize> =
            FetchCL<N, WW, FQ, PDB>;
        type DecodeT<const N: usize, const WW: usize, const PB: usize, const DR: usize> =
            DecodeCL<N, WW, PB, DR>;
        type BridgeT<const N: usize> = FrontendBridgeCL<N>;

        let bridge = sim.add_named(&format!("{prefix}_bridge"), BridgeT::<NT>::construct());
        let bac = sim.add_named(
            &format!("{prefix}_bac"),
            BacT::<NT>::construct_multi_cycle_with_latency(LATENCY),
        );
        let bpu = sim.add_named(
            &format!("{prefix}_bpu"),
            BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::construct_with_config(cfg),
        );
        let transport = sim.add_named(
            &format!("{prefix}_transport"),
            TransportT::<NT, LATENCY>::construct(),
        );
        let btb_l1 = sim.add_named(&format!("{prefix}_btb_l1"), BtbL1T::construct(0));
        let btb_l2 = sim.add_named(&format!("{prefix}_btb_l2"), BtbL2T::<BTB_L2_SETS>::construct(0));
        let clear_pair = BTBTargetedClearPair::build(
            sim,
            &format!("{prefix}_btb_clear_pair"),
            &[btb_l1.clone()],
            &[btb_l2.clone()],
        );
        let gsh_l1 = sim.add_named(
            &format!("{prefix}_gsh_l1"),
            GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::construct(),
        );
        let gsh_l2 = sim.add_named(
            &format!("{prefix}_gsh_l2"),
            GshL2T::<GSH_L2_CTRS, GHR_WIDTH, HIST_DEPTH>::construct(),
        );
        let ras = sim.add_named(&format!("{prefix}_ras"), RasT::<HIST_DEPTH, NT>::construct());
        let ipred = sim.add_named(
            &format!("{prefix}_ipred"),
            IpredT::<NT, HIST_DEPTH>::construct_default(),
        );
        let ftq = sim.add_named(&format!("{prefix}_ftq"), FtqT::<FTQ_N, NT>::construct());
        let fetch = sim.add_named(
            &format!("{prefix}_fetch"),
            FetchT::<NT, W, FQ_CAP, PDB_CAP>::construct(),
        );
        let decode = sim.add_named(
            &format!("{prefix}_decode"),
            DecodeT::<NT, W, PB_CAP, DR_CAP>::construct_default(),
        );

        // 1. Bridge -> Fetch, Decode, BAC.
        {
            let mut br = bridge.borrow_mut();
            bind(&mut br.call_fetch_bc, &fetch, FetchT::<NT, W, FQ_CAP, PDB_CAP>::backward_ctrl_ref());
            bind(&mut br.call_decode_bc, &decode, DecodeT::<NT, W, PB_CAP, DR_CAP>::backward_ctrl_ref());
            bind(&mut br.call_bac_bc, &bac, BacT::<NT>::tick_req_ref());
            bind(&mut br.call_fetch_icache, &fetch, FetchT::<NT, W, FQ_CAP, PDB_CAP>::icache_resp_ref());
        }

        // 2. BAC <-> BTB clear pair, BPU, WindowTransport, FTQ.
        {
            let mut b = bac.borrow_mut();
            bind(&mut b.btb_clear_req, &clear_pair, BTBTargetedClearPair::clear_req_ref());
            bind(&mut b.bpu_predict_ft, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::predict_ft_ref());
            bind(&mut b.bpu_predict_ft_accept[0], &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::predict_ft_accept_ref());
            bind(&mut b.bpu_finalized_record[0], &transport, TransportT::<NT, LATENCY>::finalized_record_ref());
            bind(&mut b.bpu_consume_finalized[0], &transport, TransportT::<NT, LATENCY>::consume_finalized_ref());
            bind(&mut b.bpu_retry_pending[0], &transport, TransportT::<NT, LATENCY>::retry_pending_ref());
            bind(&mut b.bpu_void_inflight[0], &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::void_inflight_ref());
            bind(&mut b.bpu_notify_ftq_full[0], &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::notify_ftq_full_ref());
            bind(&mut b.bpu_update, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::update_ref());
            bind(&mut b.bpu_squash, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::squash_ref());
            bind(&mut b.bpu_is_reachable, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::is_reachable_ref());
            for tid in 0..NT {
                bind(&mut b.bpu_resolve[tid], &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::resolve_ref(tid));
            }
            bind(&mut b.bpu_train_filter, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::train_filter_ref());
            bind(&mut b.bpu_released_rows, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::released_rows_ref());
            bind(&mut b.bpu_btb_flush, &bpu, BpuT::<HIST_DEPTH, NT, GHR_WIDTH>::btb_flush_req_ref());
            bind(&mut b.ftq_insert, &ftq, FtqT::<FTQ_N, NT>::bac_to_ftq_ref());
            bind(&mut b.ftq_squash, &ftq, FtqT::<FTQ_N, NT>::squash_ref());
            bind(&mut b.ftq_reset_state, &ftq, FtqT::<FTQ_N, NT>::reset_state_ref());
            bind(&mut b.ftq_is_full, &ftq, FtqT::<FTQ_N, NT>::is_full_ref());
            bind(&mut b.ftq_window_space, &ftq, FtqT::<FTQ_N, NT>::window_space_ref());
            bind(&mut b.ftq_window_capacity[0], &ftq, FtqT::<FTQ_N, NT>::window_capacity_ref());
            bind(&mut b.ftq_is_ready, &ftq, FtqT::<FTQ_N, NT>::is_ready_ref());
            bind(&mut b.ftq_bb_idx_covering, &ftq, FtqT::<FTQ_N, NT>::bb_idx_covering_pc_ref());
        }

        // 3. BPU <-> BAC, WindowTransport, L1/L2 BTB, L1/L2 Gshare, RAS, IPred.
        {
            let mut p = bpu.borrow_mut();
            bind(&mut p.predict_resp, &bac, BacT::<NT>::predict_resp_in_ref());
            bind(&mut p.squash_resp, &bac, BacT::<NT>::squash_resp_in_ref());
            bind(&mut p.btb_window_req, &btb_l1, BtbL1T::fixed_window_req_ref());
            bind(&mut p.btb_update, &btb_l1, BtbL1T::update_req_ref());
            bind(&mut p.btb_flush, &btb_l1, BtbL1T::flush_req_ref());
            bind(&mut p.cpred_batch_lookup, &gsh_l1, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::batch_lookup_req_ref());
            bind(&mut p.cpred_update_hist, &gsh_l1, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::update_hist_req_ref());
            bind(&mut p.cpred_train, &gsh_l1, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::train_req_ref());
            bind(&mut p.cpred_set_ghr, &gsh_l1, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::set_ghr_req_ref());
            bind(&mut p.cpred_squash_to, &gsh_l1, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::squash_to_req_ref());
            bind(&mut p.cpred_chkpt_alloc, &gsh_l1, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::chkpt_alloc_ref());
            bind(&mut p.cpred_release_head, &gsh_l1, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::release_head_req_ref());
            bind(&mut p.cpred_curr_ghr, &gsh_l1, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::curr_ghr_ref());
            bind(&mut p.cpred_chkpt_ghr, &gsh_l1, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::chkpt_ghr_at_ref());
            bind(&mut p.ras_push, &ras, RasT::<HIST_DEPTH, NT>::push_req_ref());
            bind(&mut p.ras_pop, &ras, RasT::<HIST_DEPTH, NT>::pop_req_ref());
            bind(&mut p.ras_squash_to, &ras, RasT::<HIST_DEPTH, NT>::squash_to_req_ref());
            bind(&mut p.ras_commit, &ras, RasT::<HIST_DEPTH, NT>::commit_req_ref());
            bind(&mut p.ipred_lookup, &ipred, IpredT::<NT, HIST_DEPTH>::lookup_req_ref());
            bind(&mut p.ipred_spec_update, &ipred, IpredT::<NT, HIST_DEPTH>::spec_update_req_ref());
            bind(&mut p.ipred_correct, &ipred, IpredT::<NT, HIST_DEPTH>::correct_req_ref());
            bind(&mut p.ipred_squash_to, &ipred, IpredT::<NT, HIST_DEPTH>::squash_to_req_ref());
            bind(&mut p.ipred_commit, &ipred, IpredT::<NT, HIST_DEPTH>::commit_req_ref());

            // Multi-cycle L2 ports
            bind(&mut p.predict_provisional[0], &bac, BacT::<NT>::predict_provisional_in_ref());
            bind(&mut p.l2_transport_accept[0], &transport, TransportT::<NT, LATENCY>::accept_ref());
            bind(&mut p.l2_transport_due[0], &transport, TransportT::<NT, LATENCY>::due_head_ref());
            bind(&mut p.l2_transport_can_finalize[0], &transport, TransportT::<NT, LATENCY>::can_finalize_ref());
            bind(&mut p.l2_transport_finalize[0], &transport, TransportT::<NT, LATENCY>::finalize_ref());
            bind(&mut p.l2_transport_retry[0], &transport, TransportT::<NT, LATENCY>::retry_after_repair_ref());
            bind(&mut p.l2_transport_void[0], &transport, TransportT::<NT, LATENCY>::void_inflight_ref());
            bind(&mut p.btb_fill[0], &btb_l1, BtbL1T::fill_req_ref());
            bind(&mut p.btb_l2_window_req[0], &btb_l2, BtbL2T::<BTB_L2_SETS>::window_req_ref());
            bind(&mut p.btb_l2_update[0], &btb_l2, BtbL2T::<BTB_L2_SETS>::update_req_ref());
            bind(&mut p.btb_l2_flush[0], &btb_l2, BtbL2T::<BTB_L2_SETS>::flush_req_ref());
            bind(&mut p.cpred_fill[0], &gsh_l1, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::fill_req_ref());
            bind(&mut p.cpred_advance_front[0], &gsh_l1, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::advance_front_req_ref());
            bind(&mut p.cpred_retry_restore[0], &gsh_l1, GshT::<GSH_CTRS, GHR_WIDTH, HIST_DEPTH>::retry_restore_req_ref());
            bind(&mut p.cpred_l2_window_at[0], &gsh_l2, GshL2T::<GSH_L2_CTRS, GHR_WIDTH, HIST_DEPTH>::window_at_ref());
            bind(&mut p.cpred_l2_train[0], &gsh_l2, GshL2T::<GSH_L2_CTRS, GHR_WIDTH, HIST_DEPTH>::train_req_ref());
            bind(&mut p.cpred_l2_chkpt_alloc[0], &gsh_l2, GshL2T::<GSH_L2_CTRS, GHR_WIDTH, HIST_DEPTH>::chkpt_alloc_ref());
            bind(&mut p.cpred_l2_squash_to[0], &gsh_l2, GshL2T::<GSH_L2_CTRS, GHR_WIDTH, HIST_DEPTH>::squash_to_req_ref());
            bind(&mut p.cpred_l2_release_head[0], &gsh_l2, GshL2T::<GSH_L2_CTRS, GHR_WIDTH, HIST_DEPTH>::release_head_req_ref());
            bind(&mut p.ras_peek_tos[0], &ras, RasT::<HIST_DEPTH, NT>::peek_tos_ref());
            bind(&mut p.ipred_peek_lookup[0], &ipred, IpredT::<NT, HIST_DEPTH>::peek_lookup_ref());
        }

        // 4. Fetch <-> FTQ & Decode.
        {
            let mut f = fetch.borrow_mut();
            bind(&mut f.bac_resteer, &bac, BacT::<NT>::fetch_resteer_ref());
            bind(&mut f.fetch_to_decode, &decode, DecodeT::<NT, W, PB_CAP, DR_CAP>::fetch_from_ref());
            bind(&mut f.ftq_pop_head, &ftq, FtqT::<FTQ_N, NT>::pop_head_ref());
            bind(&mut f.ftq_peek_peek, &ftq, FtqT::<FTQ_N, NT>::ftq_peek_peek_ref());
            bind(&mut f.ftq_peek_valid, &ftq, FtqT::<FTQ_N, NT>::ftq_peek_valid_ref());
            bind(&mut f.ftq_peek_advance, &ftq, FtqT::<FTQ_N, NT>::ftq_peek_advance_ref());
            bind(&mut f.ftq_peek_reset, &ftq, FtqT::<FTQ_N, NT>::ftq_peek_reset_ref());
        }

        // 5. Decode <-> Fetch & Bridge.
        {
            let mut d = decode.borrow_mut();
            bind(&mut d.decode_squash_to_fetch, &fetch, FetchT::<NT, W, FQ_CAP, PDB_CAP>::decode_squash_to_fetch_ref());
            bind(&mut d.decode_bpu_correction, &bridge, BridgeT::<NT>::decode_bpu_correction_ref());
            bind(&mut d.decode_drain_sel, &fetch, FetchT::<NT, W, FQ_CAP, PDB_CAP>::decode_drain_sel_ref());
            bind(&mut d.fetch_tid_not_empty, &fetch, FetchT::<NT, W, FQ_CAP, PDB_CAP>::get_fd_tid_not_empty_ref());
        }

        Self {
            bridge,
            bac,
            bpu,
            transport,
            btb_l1,
            btb_l2,
            clear_pair,
            gsh_l1,
            gsh_l2,
            ras,
            ipred,
            ftq,
            fetch,
            decode,
        }
    }
}
