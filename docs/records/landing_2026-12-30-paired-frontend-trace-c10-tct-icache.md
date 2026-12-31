---
kind: landing
date: 2026-12-30
topic: paired-frontend-trace
---
# Landing Record: C10 (`FE-6`, `FE-7`) Real TCT Hints/Feedback & ICache Check-Only Ownership Live Wiring

- **Date:** 2026-12-30
- **Branch:** `main` (base `2b6ab42`)
- **Queue items closed:** `FE-6` and `FE-7` (Plan closure slice `C10`)
- **Spec references:** `BACv2_SubBlock_Spec.md`, `FTQ_SubBlock_Spec.md` §3.1a, `Fetch_Block_Spec.md` §4.8b, `ICache_Block_Spec.md` §4.8b, `landing_2026-12-30-decoded-trace-delivery.md`

## Changes Landed

- **`FE-6` Real TCT Hints & Feedback (`src/cl/bac_v2.rs`, `src/cl/trace_cache.rs`, `src/cl/fetch.rs`, `src/cl/frontend.rs`, `src/tb/bare_metal_tb.rs`, `src/tb/cachehier_tb.rs`):**
  - Parameterized `FrontendV2::bac` as `BACV2<NT, PAIR_ENABLE, TRACE_ENABLE>` and instantiated `TraceConfidenceCL<512, NT, 2, 16, 4>` when `TRACE_ENABLE=true`.
  - Added optional `tct_read: Vec<Caller<TctReadReq, TctReadResp>>` to `BACV2` to populate real `FTQEarlyInsertReq::hints` (replacing `TCT_HINT_BUNDLE_EMPTY`).
  - Removed the legacy internal `tct_cnt` threshold gate from `LiveTraceCacheCL::lookup`, and wired `FetchCL` (`tct_feedback`, `tct_retry_inc`) to gate trace lookups using `presentation.hints` and send ordered reward/penalty feedback and retry-opportunity counts to `TraceConfidenceCL`.
- **`FE-7` ICache Check-Only Ownership & Line Generations (`src/cl/types.rs`, `src/cl/icache_v2.rs`, `tests/icache_v2.rs`):**
  - Added `check_only: bool` to `FetchToICacheReq` and `check_status: ICacheCheckStatus` + `line_ref: ICacheLineRef` to `ICacheToFetchResp`.
  - Added per-way `state_line_gen` and `state_trace_mask` to `ICacheV2CL`: check-only hits return `CheckHit` + valid `line_ref` without reading the data array; check-only misses return `CheckMiss` immediately without allocating an MSHR; fills, prefetch installs, flushes, and PL2 back-invalidations bump `state_line_gen` (1..=15) and clear `state_trace_mask`.
  - Added unit test `fe7_check_only_miss_no_mshr_and_check_hit_line_ref_gen` in `tests/icache_v2.rs`.

## Verification

- **Unit & subsystem tests (75/75 passed):** `fetch` (13), `icache_uvm` (35), `icache_v2` (21), `trace_confidence` (3), `phase3b_ordinary_consumer` (1), `phase3c_trace_service` (1), `phase3f_preference_feedback` (1).
- **Sail cosim (`sail-0.16`, default `T8` / `l2-tage-sc-trace`, 8/8 Green, 0 mismatches):**
  - `multiply.riscv` (`bare_metal` & `cachehier`, 27,477 commits)
  - `vvadd.riscv` (`bare_metal` & `cachehier`, 4,069 commits)
  - `median.riscv` (`bare_metal` & `cachehier`, 6,804 commits)
  - `memcpy.riscv` (`bare_metal` & `cachehier`, 25,673 commits)
- **Ratchet hardware compiler (`../ratchet/compiler/check.sh --manifest-path Cargo.toml`):** 0 new errors in touched files (only the 2 pre-existing baseline errors in `icache_v2.rs` lines 397 and 1123).
- **Repo gates:** `sh tools/run_gates.sh` and `(cd docs/plans && python3 -B -m unittest discover)` pass.
