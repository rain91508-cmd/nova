//! O3Core: Top-level out-of-order CPU core composing the 3 major subsystems:
//! - `FrontendV2` (10 components: `BACV2`, `BPredUnitV2CL`, `BTBBankV2`,
//!   `GshareV2CL`, `RAS`, `SimpleIndirectPredictor`, `FTQ`, `FetchCL`,
//!   `DecodeCL`, `FrontendBridgeCL`)
//! - `O3Control` (6 components: `RenameCL`, `CommitCL`, `ROBCL`, `RenameMapCL`,
//!   `FreeList`, `O3ControlBridgeCL`)
//! - `IEW` (19 components: `DispatchCL`, `IQCL` + 5 clusters, `ReadOperand[5]`,
//!   `FUPoolCL`, `WriteBack`, `LSQParentCL`, `LQCoreCL`, `SQStoreCL`, `StoreSet`,
//!   `PhysRegFile`, `Scoreboard`, `CSRFile`, `IEWBridgeCL`, `IEWAdapterCL`)
//! Total: 35 native Ratchet v0.22 CL components wired in a single `Sim`.

use crate::cl::bpred_unit_v2::{BPredConfig, CPRED_GSHARE};
use crate::cl::commit::CommitCL;
use crate::cl::csr_file::CSRFile;
use crate::cl::dispatch::{DispatchCL, DispatchWideFifoCL};
use crate::cl::frontend::{FrontendBridgeCL, FrontendV2};
use crate::cl::iew::{IEWBridgeCL, IEW};
use crate::cl::iq::{IssueAdmissionCL, IssueAdmissionLimits};
use crate::cl::lsq_v2::core_adapter::{LsqV2CoreBridgeCL, CORE_LQ_SZ, CORE_SQ_SZ};
use crate::cl::o3_control::{O3Control, O3ControlBridgeCL};
use crate::cl::params::{
    FrontendBuildPreset, FrontendTraceConfig, BPU_GHR_WIDTH, COMMIT_WIDTH, CPRED_L1_COUNTERS,
    FETCH_PDB_ENTRIES, FETCH_QUEUE_DEPTH, FTQ_ENTRIES, MAX_BPU_HISTORY_DEPTH,
    MAX_FETCH_REQ_PER_CYCLE, MAX_WIDTH,
    NUM_ARCH_REGS_PER_CLASS, NUM_PHYS_FFLAGS_REGS, NUM_PHYS_INT_REGS, NUM_PHYS_REGS_PER_CLASS,
    SQUASH_WIDTH, WRITE_PORTS_FFLAGS,
};
use crate::cl::rename::RenameCL;
use crate::cl::rename_map::RenameMapCL;
use crate::cl::rob::ROBCL;
use crate::cl::scoreboard::Scoreboard;
use ratchet::{bind, CompHandle, Sim};

/// Composed 35-component out-of-order CPU core.
pub struct O3Core<
    const NT: usize = 1,
    const ROB_SZ: usize = 32,
    const LQ_SZ: usize = 16,
    const SQ_SZ: usize = 16,
    const L2_ENABLE: bool = false,
    const LATENCY: usize = 2,
    const L1_CPRED: u8 = CPRED_GSHARE,
    const L2_CPRED: u8 = CPRED_GSHARE,
    const LANES: usize = MAX_FETCH_REQ_PER_CYCLE,
    const PAIR_ENABLE: bool = false,
    const FTQ_N: usize = FTQ_ENTRIES,
    const TRACE_ENABLE: bool = false,
> {
    pub frontend: FrontendV2<
        NT,
        MAX_WIDTH,
        FTQ_N,
        FETCH_QUEUE_DEPTH,
        FETCH_PDB_ENTRIES,
        16,
        16,
        MAX_BPU_HISTORY_DEPTH,
        BPU_GHR_WIDTH,
        CPRED_L1_COUNTERS,
        L2_ENABLE,
        LATENCY,
        L1_CPRED,
        L2_CPRED,
        LANES,
        PAIR_ENABLE,
        TRACE_ENABLE,
    >,
    pub control: O3Control<NT, ROB_SZ, COMMIT_WIDTH, 8, NUM_PHYS_INT_REGS>,
    pub iew: IEW<NT, LQ_SZ, SQ_SZ>,
    pub trace_cfg: FrontendTraceConfig,
    pub dispatch_wide: Option<CompHandle<DispatchWideFifoCL<16, MAX_WIDTH>>>,
    pub issue_admit: Option<CompHandle<IssueAdmissionCL<32>>>,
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
        const LANES: usize,
        const PAIR_ENABLE: bool,
        const FTQ_N: usize,
        const TRACE_ENABLE: bool,
    > O3Core<NT, ROB_SZ, LQ_SZ, SQ_SZ, L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED, LANES, PAIR_ENABLE, FTQ_N, TRACE_ENABLE>
{
    pub fn build(sim: &mut Sim, prefix: &str, trap_latency: usize, ipred_enabled: bool) -> Self {
        type FeT<
            const N: usize,
            const L2: bool,
            const LAT: usize,
            const C1: u8,
            const C2: u8,
            const L: usize,
            const P: bool,
            const F: usize,
            const TE: bool,
        > = FrontendV2<
            N,
            MAX_WIDTH,
            F,
            FETCH_QUEUE_DEPTH,
            FETCH_PDB_ENTRIES,
            16,
            16,
            MAX_BPU_HISTORY_DEPTH,
            BPU_GHR_WIDTH,
            CPRED_L1_COUNTERS,
            L2,
            LAT,
            C1,
            C2,
            L,
            P,
            TE,
        >;
        Self::build_with_config(
            sim,
            prefix,
            trap_latency,
            FeT::<NT, L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED, LANES, PAIR_ENABLE, FTQ_N, TRACE_ENABLE>::default_bpred_config(ipred_enabled),
        )
    }

    pub fn build_with_config(
        sim: &mut Sim,
        prefix: &str,
        trap_latency: usize,
        bpred_cfg: BPredConfig,
    ) -> Self {
        Self::build_with_preset(
            sim,
            prefix,
            trap_latency,
            bpred_cfg,
            FrontendBuildPreset::P,
        )
    }

    pub fn build_with_preset(
        sim: &mut Sim,
        prefix: &str,
        trap_latency: usize,
        bpred_cfg: BPredConfig,
        preset: FrontendBuildPreset,
    ) -> Self {
        let trace_cfg = FrontendTraceConfig::preset(preset);
        trace_cfg.assert_valid();
        type FeT<
            const N: usize,
            const L2: bool,
            const LAT: usize,
            const C1: u8,
            const C2: u8,
            const L: usize,
            const P: bool,
            const F: usize,
            const TE: bool,
        > = FrontendV2<
            N,
            MAX_WIDTH,
            F,
            FETCH_QUEUE_DEPTH,
            FETCH_PDB_ENTRIES,
            16,
            16,
            MAX_BPU_HISTORY_DEPTH,
            BPU_GHR_WIDTH,
            CPRED_L1_COUNTERS,
            L2,
            LAT,
            C1,
            C2,
            L,
            P,
            TE,
        >;
        type CtrlT<const N: usize, const R: usize> = O3Control<N, R, COMMIT_WIDTH, 8, NUM_PHYS_INT_REGS>;
        type IewT<const N: usize, const L: usize, const S: usize> = IEW<N, L, S>;
        type CsrT<const N: usize> = CSRFile<N, NUM_PHYS_FFLAGS_REGS, WRITE_PORTS_FFLAGS>;
        type RobT<const R: usize, const N: usize> =
            ROBCL<R, N, MAX_WIDTH, COMMIT_WIDTH, SQUASH_WIDTH, 8>;

        let num_phys = NUM_PHYS_REGS_PER_CLASS;
        let num_arch = NUM_ARCH_REGS_PER_CLASS;

        let frontend = FeT::<NT, L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED, LANES, PAIR_ENABLE, FTQ_N, TRACE_ENABLE>::build_with_preset(
            sim,
            &format!("{prefix}_fe"),
            bpred_cfg,
            preset,
        );
        let control = CtrlT::<NT, ROB_SZ>::build_with_preset(
            sim,
            &format!("{prefix}_ctrl"),
            trap_latency,
            num_phys,
            num_arch,
            preset,
        );
        let iew = IewT::<NT, LQ_SZ, SQ_SZ>::build(sim, &format!("{prefix}_iew"));

        // 1. Frontend -> Control & CSRFile (ports 5 for Fetch csr_read, 1 for Fetch csr_vm_read).
        bind(
            &mut frontend.decode.borrow_mut().decode_to_rename,
            &control.rename,
            RenameCL::<NT, 16, 8, ROB_SZ>::decode_from_ref(),
        );
        {
            let mut f = frontend.fetch.borrow_mut();
            bind(&mut f.csr_read, &iew.csr_file, CsrT::<NT>::read_ref(5));
            bind(
                &mut frontend.decode.borrow_mut().csr_read,
                &iew.csr_file,
                CsrT::<NT>::read_ref(7),
            );
            bind(
                &mut f.csr_vm_read,
                &iew.csr_file,
                CsrT::<NT>::read_vm_context_ref(1),
            );
        }

        // 2. Rename <-> Scoreboard (ADR 0010) & Dispatch.
        {
            let mut r = control.rename.borrow_mut();
            bind(&mut r.sb_unset, &iew.scoreboard, Scoreboard::unset_req_ref());
            bind(&mut r.sb_set, &iew.scoreboard, Scoreboard::set_req_ref());
            bind(&mut r.sb_query, &iew.scoreboard, Scoreboard::query_req_ref());
            bind(
                &mut r.rename_to_iew,
                &iew.dispatch,
                DispatchCL::<NT, MAX_WIDTH, { 2 * MAX_WIDTH }>::rename_to_iew_ref(),
            );
        }

        // 3. IEW -> Commit, ControlBridge, & ROB.
        {
            let mut br = iew.bridge.borrow_mut();
            bind(
                &mut br.iew_to_commit,
                &control.commit,
                CommitCL::<COMMIT_WIDTH, NT, 32>::iew_from_ref(),
            );
            bind(
                &mut br.bc_out,
                &control.bridge,
                O3ControlBridgeCL::<NT>::iew_bc_in_ref(),
            );
        }
        bind(
            &mut iew.write_back.borrow_mut().wb_rob_update,
            &control.rob,
            RobT::<ROB_SZ, NT>::rob_wb_update_ref(),
        );
        bind(
            &mut iew.iq.borrow_mut().rob_sre_query,
            &control.rob,
            RobT::<ROB_SZ, NT>::rob_sre_query_ref(),
        );

        // 4. ControlBridge -> FrontendBridge & IEWBridge.
        {
            let mut cb = control.bridge.borrow_mut();
            bind(
                &mut cb.call_fe_bc,
                &frontend.bridge,
                FrontendBridgeCL::<NT, LANES>::backward_ctrl_ref(),
            );
            bind(
                &mut cb.call_iew_squash,
                &iew.bridge,
                IEWBridgeCL::<NT>::ic_squash_ref(),
            );
        }

        // 5. Commit -> LSQ & CSRFile (port 6 for Commit csr_read).
        {
            let mut c = control.commit.borrow_mut();
            bind(
                &mut c.lsq_commit_loads,
                &iew.lsq,
                LsqV2CoreBridgeCL::<CORE_LQ_SZ, CORE_SQ_SZ, NT>::commit_loads_ref(),
            );
            bind(
                &mut c.lsq_commit_stores,
                &iew.lsq,
                LsqV2CoreBridgeCL::<CORE_LQ_SZ, CORE_SQ_SZ, NT>::commit_stores_ref(),
            );
            bind(
                &mut c.lsq_non_spec_release,
                &iew.lsq,
                LsqV2CoreBridgeCL::<CORE_LQ_SZ, CORE_SQ_SZ, NT>::non_spec_release_ref(),
            );
            bind(
                &mut c.lsq_violation_ack,
                &iew.lsq,
                LsqV2CoreBridgeCL::<CORE_LQ_SZ, CORE_SQ_SZ, NT>::violation_ack_ref(),
            );
            bind(&mut c.csr_read, &iew.csr_file, CsrT::<NT>::read_ref(6));
            bind(&mut c.csr_trap_write, &iew.csr_file, CsrT::<NT>::trap_write_ref());
            bind(&mut c.csr_fp_dirty, &iew.csr_file, CsrT::<NT>::fp_dirty_ref());
        }

        // 6. CSRFile mapped reads -> RenameMap (fflags) & Commit (instret).
        {
            let mut cs = iew.csr_file.borrow_mut();
            bind(
                &mut cs.fflags_arch_read,
                &control.rename_map,
                RenameMapCL::<NT, 8, 32, ROB_SZ>::fflags_arch_read_opt_ref(),
            );
            bind(
                &mut cs.instret_count_read,
                &control.commit,
                CommitCL::<COMMIT_WIDTH, NT, 32>::instret_count_read_ref(),
            );
        }

        let (dispatch_wide, issue_admit) = if preset == FrontendBuildPreset::P {
            (None, None)
        } else {
            (
                Some(sim.add_named(
                    &format!("{prefix}_disp_wide"),
                    DispatchWideFifoCL::<16, MAX_WIDTH>::construct(),
                )),
                Some(sim.add_named(
                    &format!("{prefix}_issue_admit"),
                    IssueAdmissionCL::<32>::construct(IssueAdmissionLimits {
                        total_width: trace_cfg.rename_width,
                        per_cluster: [
                            trace_cfg.int_insert_width,
                            trace_cfg.fp_insert_width,
                            trace_cfg.branch_insert_width,
                            trace_cfg.vector_insert_width,
                            trace_cfg.mem_insert_width,
                        ],
                    }),
                )),
            )
        };

        Self {
            frontend,
            control,
            iew,
            trace_cfg,
            dispatch_wide,
            issue_admit,
        }
    }
}
