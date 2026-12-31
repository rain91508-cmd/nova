---
kind: landing
date: 2026-12-31
topic: paired-frontend-trace
---
# Landing Record: C14 (`FE-10`) Live Dispatch §2 Admission Rules & Paired Frontend / Trace Cache Closure

- **Date:** 2026-12-31
- **Branch:** `main`
- **Queue items closed:** `FE-10` (Plan closure slice `C14`; all `FE-1`–`FE-10` items are now landed live in `O3Core`)
- **Spec references:** `Dispatch_Block_Spec.md` §2, `IQ_Block_Spec.md`, `landing_2026-12-30-paired-frontend-trace-c9-wide-backend.md`, `landing_2026-12-30-paired-frontend-trace-c11-decoded-trace.md`

## Changes Landed

- **`C14` Live `DispatchCL` Admission & Readiness Refresh (`src/cl/dispatch.rs`, `tests/dispatch.rs`):**
  - Folded the remaining `IssueAdmissionCL` Dispatch §2 rules into live `DispatchCL`:
    - Enforced the minimum 2-free-slot gate at the start of any `CLUSTER_MEM` batch (`mem_batch_min_blocked`).
    - Enforced per-cluster insert caps against total allocated slots (`batch_cluster_slots[cid] + slot_cost > cap`) so atomic 2-slot store reservations stay within the `CLUSTER_MEM` cap.
    - Updated the Phase B pre-pass so any older producer in the same batch (`sf != 0` in `pre_flat`) clears both `ready_src_idx[s_idx]` and `insert_ready_bits[s_idx]`, overriding stale Rename readiness.
  - Added unit test `test_c14_dispatch_mem_min_two_slots_store_cap_and_intrabatch_raw_refresh` in `tests/dispatch.rs`.
- **Standalone Phase 1–5 Reference Harnesses Retained:**
  - The standalone Phase 1–5 unit/integration harnesses (18 test files covering the Phase 1–2 isolated specification blocks) are retained intact as regression fixtures rather than deleted, keeping their acceptance coverage active while `O3Core`/`O3Cpu` runs exclusively on live production blocks.

## Verification

- **Unit & integration tests (12/12 passed):** `dispatch` (4, including `test_c14_dispatch_mem_min_two_slots_store_cap_and_intrabatch_raw_refresh`), `iq` (3), `issue_admission` (2), `phase3e_backend_admission` (1), `phase4_core_integration_matrix` (2).
- **Ratchet hardware compiler (`../ratchet/compiler/check.sh --manifest-path Cargo.toml`):** 0 errors in `src/cl/dispatch.rs`.
- **Repo gates:** `sh tools/run_gates.sh` and `(cd docs/plans && python3 -B -m unittest discover)` (38/38) passed.
