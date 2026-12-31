---
kind: landing
date: 2026-12-31
topic: paired-frontend-trace
---
# Landing Record: C12 (`FE-6`, `FE-7`) TCT Cleanup, Override Hint Preservation, and Cold-Entry Check-Only Gating

- **Date:** 2026-12-31
- **Branch:** `main` (base `f0b0cf9`)
- **Queue items closed:** `FE-6` and `FE-7` (Plan closure slice `C12`; builds on `C10` `4490bd7` and live FE-7 wiring `fef7937`)
- **Spec references:** `BACv2_SubBlock_Spec.md` §6.2b, `FTQ_SubBlock_Spec.md` §§3.1a/4.5a, `Fetch_Block_Spec.md` §§4.4a/4.8b, `ICache_Block_Spec.md` §4.8b

## Changes Landed

- **Sole TCT Authority (`src/cl/trace_cache.rs`):**
  - Removed the legacy `LIVE_TCT_ENTRIES`, `LIVE_TCT_THRESHOLD`, `tct_cnt`, `tct_idx()`, and `tct_cnt < LIVE_TCT_THRESHOLD` install filter from `LiveTraceCacheCL::commit()` so `TraceConfidenceCL` is the sole TCT authority.
- **BACv2 §6.2b Override Hint Preservation (`src/cl/ftq.rs`, `tests/ftq_early_paired.rs`):**
  - Updated `FTQ::override_ft` to clear `hints[lane_h].valid = false` and `hints[lane_h].prefer_trace = false` while preserving the original `token` and `index`, preventing branch correction from redirecting TCT feedback to another start.
  - Extended `provisional_override_and_retry_cuts_preserve_surviving_lane_and_clear_hints` to assert `token` and `index` preservation alongside `valid`/`prefer_trace` clearing.
- **Cold-Entry Established Trace-Mode Gating (`src/cl/fetch.rs`, `tests/fetch.rs`):**
  - Added per-thread `state_in_trace_mode: [bool; NT]` in `FetchCL` (cleared on squash, resteer, clear, `icache_flush`, trace miss, `CheckMiss`, `line_ref` mismatch, fault, or overridden hint).
  - Cold-entry trace hits issue ordinary `check_only = false` and enter trace mode; only requests issued in established trace mode set `req.check_only = true`.
  - Overridden hints (`!hint.valid && hint.token.valid`) force ordinary-only fetch without incrementing `tct_retry_inc`.
  - Updated `fe7_fetch_check_only_hit_and_check_miss_revoke_reissue` to verify cold-entry (`check_only = false`) -> established trace mode (`check_only = true` + `CheckHit`) -> `CheckMiss` (revoke + exit trace mode + `check_only = false` reissue).

## Verification

- **Unit & subsystem tests (104/104 passed, `--release --locked`):** `fetch` (14), `ftq` (14), `ftq_early_paired` (3), `icache_v2` (22), `icache_uvm` (35), `trace_cache` (1), `trace_confidence` (3), `frontend` (1), `frontend_l2` (2), `phase2_frontend_blocks` (4), `phase3b_ordinary_consumer` (1), `phase3c_trace_service` (1), `phase3f_preference_feedback` (1), `phase4_core_integration_matrix` (2).
- **Ratchet hardware compiler (`../ratchet/compiler/check.sh --manifest-path Cargo.toml`):** **0 errors** in all C12 touched files (`src/cl/trace_cache.rs`, `src/cl/ftq.rs`, `src/cl/fetch.rs`).
- **Repo gates:** `sh tools/run_gates.sh` and `(cd docs/plans && python3 -B -m unittest discover)` pass.
- **Note:** Standalone Phase 1–2 sidecars (`BacPreferencePortCL`, `FetchTraceArbCL`, `ICacheTraceMetaCL`) remain in place until `C14` test migration.
