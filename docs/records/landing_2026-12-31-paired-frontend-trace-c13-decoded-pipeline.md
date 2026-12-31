---
kind: landing
date: 2026-12-31
topic: paired-frontend-trace
---
# Landing Record: C13 (`FE-8`, `FE-9`) Live Multi-FT Decoded Trace Pipeline, ADR-0011 Retirement Capture, and Stand-In Retirement

- **Date:** 2026-12-31
- **Branch:** `main`
- **Queue items closed:** `FE-8` and `FE-9` (Plan closure slice `C13`, landed across `C13a` `861a207`, `C13b` `538d187`, and `C13c`)
- **Spec references:** `TraceCache_Block_Spec.md` §§2–5, `Decode_Block_Spec.md` §§2–4, `Fetch_Block_Spec.md` §4.8b, `Rename_Block_Spec.md`, `ADR-0011-per-uop-rob.md`, `ADR-0012-rename-checkpoint-sharing.md`

## Changes Landed

- **`C13a` (`861a207`) Live `TraceBuilderCL` Capture & Retirement Publish (`src/cl/trace_builder.rs`, `src/cl/rename.rs`, `src/cl/commit.rs`, `src/cl/o3_control.rs`, `src/cl/o3_core.rs`, `tests/trace_builder.rs`):**
  - Wired `TraceBuilderCL<32, NT>::construct_live()` into `O3Control` when `TRACE_ENABLE` is active.
  - Added batched `RenameCL::trace_capture_accept` (`pure::build_trace_template`) and ADR-0011 `CommitCL::trace_capture_retire` hooks (`capture_accept_batch`, `observe_retire_batch`) to capture accepted micro-ops by ROB tag and auto-seal/publish candidates on retirement.
- **`C13b` (`538d187`) Live Multi-FT Pipeline Wiring (`src/cl/trace_directory.rs`, `src/cl/trace_buffer.rs`, `src/cl/trace_builder.rs`, `src/cl/fetch.rs`, `src/cl/frontend.rs`, `src/cl/o3_core.rs`, `src/cl/o3_cpu.rs`):**
  - Instantiated all 6 spec trace blocks in `FrontendV2` when `TRACE_ENABLE=true`: `TraceDirectoryCL<128, 4, 4, 2>`, `TraceBufferCL<128, 4, NT>`, `TraceCacheCL<NT>`, `DecodeTemplateSplitCL`, `DecodeArbCL<8>`, and `DeliveryQueueCL<24, W, 2, NT, 8>`.
  - Added `TraceBuilderCL::up_publish` (`dir_install`, `buf_install`) and `TraceDirectoryCL::install_alloc` so retired candidates publish directly into `TraceDirectoryCL` and 2-bank `TraceBufferCL`.
  - Wired local `fence.i`, `CheckMiss`, `line_ref` mismatch, and PL2 `ic_inv_req` invalidations into `TraceDirectoryCL` and `TraceCacheCL`.
- **`C13c` Stand-In Retirement & Live Cutover (`src/cl/types.rs`, `src/cl/trace_directory.rs`, `src/cl/trace_buffer.rs`, `src/cl/trace_cache.rs`, `src/cl/fetch.rs`, `src/cl/decode.rs`, `src/cl/frontend.rs`, `src/cl/o3_cpu.rs`, `src/cl/icache_v2.rs`, `tests/fetch.rs`, `tests/icache_v2.rs`, `tests/phase4_core_integration_matrix.rs`):**
  - Deleted `LiveTraceCacheCL`, `DecodedTraceCacheCL`, and all legacy stand-in request/entry types from `src/cl/trace_cache.rs`.
  - Switched `FetchCL` lookup to `TraceDirectoryCL::lookup_dual` (returning `line_ref0`) + `TraceBufferCL::read_entry_window`, marked trace-hit instructions with `DynInstFetchDecode::from_trace = true` so `DecodeCL` bypasses `ORD_DECODE_W` in `T4`/`T8`, and bound `ICacheV2CL::trace_revoke_out[0]` directly to `TraceDirectoryCL::invalidate_line_ref`.

## Verification

- **Unit & integration tests (61/61 passed across 14 targets):** `decode` (3), `delivery_queue` (2), `fetch` (14), `icache_v2` (22), `phase3c_trace_service` (1), `phase3d_delivery` (1), `phase4_core_integration_matrix` (2), `phase4_trace_replay_and_recovery` (3), `rename` (2), `rob` (3), `trace_buffer` (2), `trace_builder` (3, including `c13a_live_batched_capture_auto_seal_and_retire_publish` and `c13b_live_builder_publishes_into_directory_and_buffer`), `trace_cache` (1), `trace_directory` (2).
- **Binary build:** `cargo build --release --locked --bin nova_run` passed.
- **Ratchet hardware compiler (`../ratchet/compiler/check.sh --manifest-path Cargo.toml`):** 0 errors in all C13 files (`types.rs`, `trace_directory.rs`, `trace_buffer.rs`, `trace_cache.rs`, `trace_builder.rs`, `fetch.rs`, `decode.rs`, `rename.rs`, `commit.rs`, `frontend.rs`, `o3_control.rs`, `o3_core.rs`).
- **Repo gates:** `sh tools/run_gates.sh` and `(cd docs/plans && python3 -B -m unittest discover)` (38/38) passed.
