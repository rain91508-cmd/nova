---
kind: landing
date: 2026-12-28
topic: spec-migration-frontend
queue-id: B8, B9
blocks: [Frontend, O3Core, O3Cpu, BPredUnitv2, BACv2]
supersedes: []
---

# Const-generic BPU predictor selection and full-core multi-cycle Sail cosim

Unified `FrontendV2` (folding in `FrontendV2MultiCycle`), `O3Core`,
`O3Cpu`, `O3CoreBareMetalTb`, and `O3CoreCachehierTb` around four
defaulted primitive const generics (`L2_ENABLE`, `LATENCY`, `L1_CPRED`,
`L2_CPRED`) and added `--bpu-mode` selection to `nova_run` and
`sail-cosim`.

## Changes

- **Engine codes and runtime mode (`src/cl/bpred_unit_v2.rs`):** Added
  `CPRED_GSHARE`, `CPRED_BIMODAL`, `CPRED_TAGE`, `CPredEngine::from_u8`,
  and `BpuMode` (`1c`, `1c-bimodal`, `l2-gshare`, `l2-bimodal`, `l2-tage`).
- **Unified `FrontendV2` (`src/cl/frontend.rs`):**
  - Replaced separate `FrontendV2MultiCycle` with `FrontendV2<..., L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED>` using `L1CPredHandle` (`Gshare` | `Bimodal`), `L2CPredHandle` (`Gshare` | `Bimodal` | `Tage`), and `Option<CompHandle<...>>` for L2-only blocks (`transport`, `btb_l2`, `clear_pair`, `l2_cpred`).
  - Added compile-time `const { assert!(...); }` B9 validation (power-of-two `NT`, L1 engine in `{Gshare, Bimodal}`, `TAGE` requiring `L2_ENABLE && LATENCY == 4`, multi-cycle `LATENCY` in `2..=255`).
  - Preserved zero-overhead 1-cycle instantiation when `L2_ENABLE == false`.
- **Full-core and testbench propagation (`src/cl/o3_core.rs`, `src/cl/o3_cpu.rs`, `src/tb/bare_metal_tb.rs`, `src/tb/cachehier_tb.rs`, `src/tb/sail-cosim.rs`, `src/bin/nova_run.rs`):**
  - Propagated the 4 defaulted const generics through `O3Core`, `O3Cpu`, `O3CoreBareMetalTb`, and `O3CoreCachehierTb` (`::new` keeps 1-cycle default; `::new_configured` constructs any monomorphized combination).
  - Generalized `CosimTestbench` to `control()` / `iew()` and added `run_elf_cosim_with_sail_mode` / `run_elf_cachehier_cosim_with_sail_mode`.
  - Added `--bpu-mode <1c|1c-bimodal|l2-gshare|l2-bimodal|l2-tage>` (and `PYO3_BPU_MODE`) to `nova_run`.

## Verification

- Targeted tests passed (`cargo test --locked`): `frontend` (1/1), `frontend_l2` (2/2).
- Release `nova_run --cosim` against upstream `sail_riscv_sim` (`config/nova_rv64.sail.json`) passed **Green** (0 mismatches) across all 5 modes:
  - `rv64ui-p-bne` (`bare_metal`): `1c`, `1c-bimodal`, `l2-gshare`, `l2-bimodal`, `l2-tage` (301 commits each).
  - `rv64uc-p-rvc` (`bare_metal`, 287 commits), `rv64ui-p-jal` (`bare_metal`, 97 commits), `rv64ui-v-bne` (`bare_metal`, 6,499 commits), and `rv64ui-p-jal` (`cachehier`, 95 commits) on both `l2-gshare` and `l2-tage`.
- `/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml` passed cleanly.
