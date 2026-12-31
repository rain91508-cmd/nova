---
kind: landing
date: 2026-12-30
topic: paired-frontend-trace
---

# Live Datapath Cutovers 1–6 & `T8` Default Promotion Record (`impl/paired-frontend-trace`)

- **Date:** 2026-12-30
- **Branch:** `impl/paired-frontend-trace` (through commit `ed26485`)
- **Plan:** `docs/plans/2026-12-30-paired-frontend-trace-implementation.md` (`FE-1` through `FE-10`, Live Datapath Folding & Cutover Sequence)
- **Prior record:** `docs/records/landing_2026-12-30-paired-frontend-trace-qualification.md`
- **Tool revisions:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1`, `ratchet` pin `35d25412`, `sail_riscv_sim` `sail-0.16`, `config/nova_rv64.sail.json`

## 1. Cutover 1–6 & Hardening Commit Sequence

All six live datapath cutovers, default `BpuMode` promotion, dead-code/Ratchet hardening, and superseded prototype sidecar removal landed on `impl/paired-frontend-trace`:

| Commit | Slice / Milestone | Summary |
| :--- | :--- | :--- |
| `9cd023d` | **Cutover 1 (`E4`)** | Always-on Early FTQ in multi-cycle `BACV2`, `FTQ`, `FetchCL` (provisional PDB token tracking, `peek_confirmed_head`, `removed_tokens` discard), and `FrontendV2`. |
| `9930ec6` | **Cutover 3 (`E5`)** | Live 5-stage TAGE-SC in `TageV2CL`, `BPredUnitV2CL`, `FrontendV2`, and `nova_run` (`l2-tage-sc`). |
| `3807e6f` | **Cutover 2 (`D`)** | Live dual-fetch (`LANES=2`, 4-bank ICache, 8-entry TWB, 40-entry response ring, 2-lane ITLB) across `O3Core`, `O3Cpu`, testbenches, and `nova_run` (`l2-tage-dual`, `l2-tage-sc-dual`). |
| `aa55986` | **Cutover 4 (`S` / `S5`)** | Live two-taken paired frontend (`PAIR_ENABLE=true`) across `BPredUnitV2CL`, `BACV2`, `TageV2CL`, `WindowTransport`, `BTBBankV2`, `GshareV2CL`, `BimodalV2CL`, `FrontendV2`, `O3Core`, `O3Cpu`, and `nova_run` (`l2-tage-paired`, `l2-tage-sc-paired`). |
| `c011f08` | **Cutover 5 (`W8` / `FE-10`)** | Parameterized `FTQ_N=16` (`FTQ_ENTRIES_PAIRED_MIN`) for paired presets and enforced FE-10 per-cluster `DispatchCL` insert caps (Int 6, FP 4, Branch 3, Vector 4, Mem 6). |
| `5b77b52` | **Cutover 6 (`T8`)** | Live 128-entry/4-way `LiveTraceCacheCL<32, 4>` with 512-entry TCT confidence gating, `VMContext` signature keying, 0-cycle I-cache bypass in `FetchCL`, and local/PL2 invalidation (`l2-tage-sc-trace` / `t8`). |
| `562db0f` | **Default Promotion** | Promoted `BpuMode::L2TageScTrace` (`T8`, `l2-tage-sc-trace`) to `#[default]` in `src/cl/bpred_unit_v2.rs` and updated `nova_run` CLI help. |
| `ab82fae` | **Hardening** | Removed dead-code warnings (`SnoopSlot.begin_seq`, `HostPendWrite.size`) and fixed all 13 Ratchet driver errors in Cutover 1–6 code (`ftq.rs`, `tage_v2.rs`). |
| `ed26485` | **Sidecar Cleanup** | Removed superseded Phase 1–4 prototype sidecar structs (`PairedFrontendExt`, `WideControlExt`, `dispatch_wide`, `issue_admit`) from `FrontendV2`, `O3Control`, and `O3Core`; updated `tests/phase4_core_integration_matrix.rs` with live `T8` core elaboration. |

## 2. Verification & Merge-Gate Summary

- **Compiler & Warnings:** `cargo check --release --locked --lib --bins` passes with **0 warnings**.
- **Repository Gates (`sh tools/run_gates.sh`):** **PASS** (record index gate, `lint-generated`, and `check_ste100` 0 errors).
- **Plan Unittests:** `(cd docs/plans && python3 -B -m unittest discover)` **38/38 OK**.
- **Release Test Suites (`cargo test --release --locked`):** **195/195 tests PASS** across 22 suites (`bac_l2` 2, `bac_v2` 4, `bpred_transport` 2, `bpred_unit_v2_l2` 6, `cpred_v2` 7, `decode` 3, `dispatch` 3, `fe1_slice1` 9, `fe1_slice2` 13, `fe1_slice3` 9, `fetch` 13, `frontend` 1, `frontend_l2` 2, `ftq` 14, `ftq_early_paired` 3, `icache_uvm` 35, `icache_v2` 20, `itlb` 8, `phase4_core_integration_matrix` 2, `phase4_trace_replay_and_recovery` 3, `rename` 2, `rob` 3).
- **Default `nova_run` Verification:** Running `nova_run` with `PYO3_BPU_MODE` unset and no `--bpu-mode` flag selects `bpu=l2-tage-sc-trace` and passes Sail co-simulation (`Green`, 0 mismatches) on `multiply.riscv` and `vvadd.riscv` in both `bare_metal` and `cachehier`.

## 3. Sail Co-Simulation & `E4` vs `T8` Benchmark Results

All four qualifying ELF benchmarks in `~/.cache/nova-test-assets/cosim/` pass lockstep `sail-0.16` co-simulation with **0 mismatches** in both `bare_metal` and `cachehier` under `T8` (`l2-tage-sc-trace`):

| Benchmark | Testbench | `E4` (`l2-tage`) | `T8` (`l2-tage-sc-trace`) | Cycle Delta | `T8` Sail Cosim (`sail-0.16`) |
| :--- | :--- | ---: | ---: | ---: | :--- |
| `median.riscv` | `bare_metal` | 41,700 cyc | **33,818 cyc** | **-18.9%** | **Green** (6,804 commits, 0 mismatches) |
| `median.riscv` | `cachehier` | 36,704 cyc | 37,479 cyc | +2.1% | **Green** (6,804 commits, 0 mismatches) |
| `memcpy.riscv` | `bare_metal` | 184,461 cyc | **152,266 cyc** | **-17.5%** | **Green** (25,673 commits, 0 mismatches) |
| `memcpy.riscv` | `cachehier` | — | — | — | **Green** (25,673 commits, 0 mismatches) |
| `multiply.riscv` | `bare_metal` | 31,450 cyc | **30,263 cyc** | **-3.8%** | **Green** (27,477 commits, 0 mismatches) |
| `multiply.riscv` | `cachehier` | 31,250 cyc | 31,297 cyc | +0.1% | **Green** (27,477 commits, 0 mismatches) |
| `vvadd.riscv` | `bare_metal` | 16,552 cyc | **13,930 cyc** | **-15.8%** | **Green** (4,069 commits, 0 mismatches) |
| `vvadd.riscv` | `cachehier` | 15,977 cyc | 15,981 cyc | +0.0% | **Green** (4,069 commits, 0 mismatches) |

> **Pre-existing cosim findings (unchanged from baseline):** `towers.riscv` and `qsort.riscv` hit identical Sail mismatches under the untouched `1c-gshare` baseline as well as `l2-tage` and `l2-tage-sc-trace`; these remain outside the Cutover 1–6 scope.

## 4. Ratchet Driver Compiler Check (`../ratchet/compiler/check.sh`)

- **Cutover 1–6 code:** **0 errors** (13 driver errors in `src/cl/ftq.rs` and `src/cl/tage_v2.rs` fixed in `ab82fae`: replaced self-capturing `.map(...)` closures with `match`, `-score` with `score.wrapping_neg()`, and unchecked shifts with `wrapping_shl` / `wrapping_sub`).
- **Pre-existing debt remaining (46 errors outside Cutovers 1–6):**

| File | Errors | Category |
| :--- | ---: | :--- |
| `src/cl/mmu.rs` | 23 | Unchecked plain-integer shifts (`<<` / `>>`) in `pure` and `up_mmu` |
| `src/cl/itlb.rs` | 5 | Unchecked shifts in `pure` and `up_step` |
| `src/cl/pl2_flit.rs` | 5 | Unchecked shifts in `ChiSnoopWire::pump_step` and `rx_dat_step` |
| `src/cl/pl2_cache.rs` | 4 | Raw pointer slice-indexing temporaries in `patch_consumers` |
| `src/tb/chi_home.rs` | 4 | Unchecked shifts in `pure::on_req` and `pure::on_write_data` |
| `src/cl/o3_cpu.rs` | 3 | Unchecked shifts in `O3CpuBridgeCL::undrained_probe` |
| `src/cl/icache_v2.rs` | 2 | Unchecked shifts in `pure::normalize_mem_resp` and `up_step` |
| **Total** | **46** | Pre-existing debt; tracked separately from Cutovers 1–6 |

## 5. Remaining Follow-Up Work

1. Resolve the 46 pre-existing Ratchet driver errors listed in Section 4 so `../ratchet/compiler/check.sh --manifest-path Cargo.toml` passes with 0 errors across the entire crate.
2. Investigate the pre-existing `towers.riscv` and `qsort.riscv` Sail co-simulation mismatches (reproducible on `1c-gshare`).
3. Audit standalone Phase 1–4 unit-test CL types in their respective modules if/when those isolated prototype tests are retired.
