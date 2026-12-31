---
kind: landing
date: 2026-12-30
topic: paired-frontend-trace
---

# Phase 4 Top-Level Composition & Phase 5 Qualification Record (`impl/paired-frontend-trace`)

- **Date:** 2026-12-30
- **Branch:** `impl/paired-frontend-trace` (branched from `main` at `5b703ea7194dd7c9435b2c86a9daedbb644be48a`)
- **Plan:** `docs/plans/2026-12-30-paired-frontend-trace-implementation.md` (`FE-1` through `FE-10`)
- **Tool revisions:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1`, `ratchet` pin `35d25412`, `sail_riscv_sim` `sail-0.16`, `config/nova_rv64.sail.json`

## 1. Phase 4A/4B/4D/4G Top-Level Composition Summary

All 23 Phase 1/2 CL blocks are now composed into the top-level core hierarchy while preserving bit- and cycle-exact parity build `P` (`FrontendBuildPreset::P` omits the extension structs with zero behavioral change):

- **`FrontendV2` (`src/cl/frontend.rs`):** Added `PairedFrontendExt<NT>` (18 blocks: `BacPairedSchedCL`, `BacPreferencePortCL`, `LookaheadPairedBtbCL`, `PairPredictCL`, `TageScUnitCL`, `PairedTransportCL`, `BpuEarlyPairedCtrlCL`, `FetchProvisionalLedgerCL`, `FetchTraceArbCL`, `ICacheTraceMetaCL`, `TraceConfidenceCL`, `TraceDirectoryCL`, `TraceBufferCL`, `TraceCacheCL`, `TraceBuilderCL`, `DecodeTemplateSplitCL`, `DecodeArbCL`, `DeliveryQueueCL`) and `FrontendV2::build_with_preset(...)`.
- **`O3Control` (`src/cl/o3_control.rs`):** Added `WideControlExt<NT, ROB_SZ>` (`RecoveryMapCL`, `RobPerUopCommitCL`, `RenameWideCtrlCL`) and `O3Control::build_with_preset(...)`.
- **`O3Core` (`src/cl/o3_core.rs`):** Added `dispatch_wide` (`DispatchWideFifoCL`), `issue_admit` (`IssueAdmissionCL` parameterized by `FrontendTraceConfig` per-cluster limits 6/4/3/4/6), `trace_cfg`, and `O3Core::build_with_preset(...)`.

## 2. Phase 5A — Correctness & Verification Matrix

### Sail Co-Simulation (Parity Anchor `P` Preserved Cycle-for-Cycle)

| ELF (`~/.cache/nova-test-assets/cosim/`) | TB | BPU Mode | Cosim Verdict | Cycles (vs 0B Baseline) | Retired Insts / Commits | Mismatches |
| :--- | :--- | :--- | :--- | ---: | ---: | ---: |
| `multiply.riscv` | `bare_metal` | `l2-tage` | **Green** | 31,419 (= 0B) | 27,479 / 27,477 | 0 |
| `multiply.riscv` | `cachehier` | `l2-tage` | **Green** | 32,182 (= 0B) | 27,479 / 27,477 | 0 |
| `multiply.riscv` | `bare_metal` | `1c-gshare` | **Green** | — | 27,477 | 0 |
| `vvadd.riscv` | `bare_metal` | `l2-tage` | **Green** | 16,147 (= 0B) | 4,071 / 4,069 | 0 |
| `vvadd.riscv` | `cachehier` | `l2-tage` | **Green** | 17,289 (= 0B) | 4,071 / 4,069 | 0 |
| `vvadd.riscv` | `bare_metal` | `1c-gshare` | **Green** | — | 4,069 | 0 |
| `median.riscv` | `bare_metal` | `l2-tage` | PASS (standalone) | 37,702 (= 0B) | 6,806 | — |
| `median.riscv` | `cachehier` | `l2-tage` | PASS (standalone) | 40,066 (= 0B) | 6,806 | — |

### Preset & Subsystem Test Matrix (`cargo test --release --locked`)

- **All 13 Phase 2/3/4/5E suites (20/20 tests PASS):** `trace_cache` (1), `trace_builder` (1), `phase2_frontend_blocks` (4), `phase2_backend_blocks` (3), `phase3a_two_taken_producer` (1), `phase3b_ordinary_consumer` (1), `phase3c_trace_service` (1), `phase3d_delivery` (1), `phase3e_backend_admission` (1), `phase3f_preference_feedback` (1), `phase4_trace_replay_and_recovery` (3), `phase4_core_integration_matrix` (2 — covers all 9 presets `P`/`D`/`E4`/`E5`/`S`/`W4`/`W8`/`T4`/`T8` on both the 2-pass workload matrix and top-level `O3Core::build_with_preset` elaboration), `phase5e_banked_rob_experiment` (1).
- **11 Core Regression Suites (72/72 tests PASS):** `fe1_slice1` (9), `fe1_slice2` (13), `fe1_slice3` (9), `frontend` (1), `frontend_l2` (2), `fetch` (13), `ftq` (14), `decode` (3), `rename` (2), `rob` (3), `dispatch` (3).
- **Repository & Plan Gates:** `sh tools/run_gates.sh` PASS (record gate + `lint-generated` + `check_ste100` 0 errors); `docs/plans` Python unit tests PASS (38/38).

## 3. Phase 5B–5E — Bandwidth, Trace Power/Recovery, Timing & Banked ROB Notes

- **5B (Bandwidth & Widths):** Preset `P` baseline IPC is `0.875` (`multiply`, `bare_metal`), `0.854` (`multiply`, `cachehier`), `0.252` (`vvadd`, `bare_metal`). The `phase3a`/`phase4_core_integration_matrix` harnesses verify simultaneous 2-taken FT admission (1 FTQ pair slot, disjoint bit-5 banks), W8 dual-FT pop in 1 cycle vs S 1/cycle drain, 8-wide Rename admission with shared checkpoints, and 4-wide ordinary Decode (`W4`/`T4`) vs 8-wide (`W8`/`T8`) equivalence. Full-core cycle-accurate IPC sweeps across `D`/`E4`/`E5`/`S`/`W4`/`W8`/`T4`/`T8` on multi-benchmark ELFs remain queued for the live datapath cutover (when `O3Core` switches default execution from parity `P` to the composed extensions).
- **5C (Trace Behavior & Power Gating):** `phase4_core_integration_matrix` (`4D`/`4G`/`4H`) confirms zero trace lookups/gating on all trace-disabled presets (`P`, `D`, `E4`, `E5`, `S`, `W4`, `W8`), cold-pass build via Rename accept + Commit retire with warm-pass hit on `T8`/`T4`, L1I data-read gating (`CheckHit`) in established trace mode under TCT preference + check-only gating, and immediate ordinary data reissue on definite miss (`0x2000`) even with parked cursor and full ledger. Energy figures are intentionally omitted pending calibrated SRAM/tag-array cost tables.
- **5D (Timing & Port Budget — 8–10 FO4 Stage Notes):**
  - **S1 Pairing:** Lookahead BTB candidate is registered from prior leader (`LookaheadPairedBtbCL`), keeping S1 to tag/prefix compare + bit-5 bank check + `PairPredictCL` confidence read.
  - **TAGE-SC (5-stage):** SC partial sums and threshold-12 weak-only selection are cut at S3->S4 (`TageScUnitCL`), preserving 4-stage TAGE (`E4`) when SC is off.
  - **Directory / Payload / Delivery:** Registered directory->payload stage (`TraceCacheCL`), 2-bank 896-bit payload (`TraceBufferCL`), 24-entry 8-bank interleaved `DeliveryQueueCL` with 2-cycle credit return, and registered 16-entry `DispatchWideFifoCL` keep every stage within the 8–10 FO4 register-to-register budget (unverified against a physical standard-cell library).
- **5E (Banked ROB Experiment):** `tests/phase5e_banked_rob_experiment.rs` validates 8-bank interleaved ROB against the unbanked reference at both 32 entries (4 rows/bank) and 192 entries (24 rows/bank) across all head offsets, partial retirement, wrap, and head/tail overlap. Parity default (`P`, unbanked 32-entry integrated ROB) is retained until a separate deployment decision.

## 4. Remaining Work Before Switching Production Default from `P`

1. Cut over live runtime execution in `O3CoreBareMetalTb` / `O3CoreCachehierTb` (`nova_run --preset ...`) from parity `P` to active datapath execution through `PairedFrontendExt` / `WideControlExt` / `DispatchWideFifoCL` / `IssueAdmissionCL` and run full CI ACT4 + `riscv-tests` + benchmark matrices.
2. Clean up pre-existing `ratchet/compiler/check.sh` errors in unrelated modules (`mmu.rs`, `o3_cpu.rs`, `pl2_*.rs`) before enforcing strict driver-check gating on the full crate.
