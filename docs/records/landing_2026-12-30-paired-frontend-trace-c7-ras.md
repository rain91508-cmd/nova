---
kind: landing
date: 2026-12-30
topic: paired-frontend-trace
---
# Landing Record: C7 (`FE-3`) Early-Mode RAS Live Wiring

- **Date:** 2026-12-30
- **Branch:** `main` (base `9c68213`)
- **Queue item closed:** `FE-3` (Plan closure slice `C7`)
- **Spec references:** `RAS_SubBlock_Spec.md` §4.1a, `BPredUnitv2_SubBlock_Spec.md` §6.6a, `adjudication_2026-12-29-fe-3-paired-direct-call.md`, `adjudication_2026-12-29-fe-3-ras-forwarding.md`

## Changes Landed

- **`src/cl/ras.rs`:** Widened `pending_cancel_effect` to `PendingBatch<RasPendingCancelReq, 4>` and added full thread-clear semantics when `token.valid == false` so retries and voids cleanly clear all in-flight pending RAS effects alongside selective token-ordered suffix cancels.
- **`src/cl/bpred_unit_v2.rs`:**
  - Replaced finalize-only `ras_peek_tos` with early-mode `ras_forward_return`, `ras_enqueue_pending`, `ras_finalize_pending`, and `ras_cancel_pending` optional L2 `Vec<Caller>` ports (indexed via runtime local `l2_port`).
  - Enabled one direct call (`BranchType::CallDirect`) in either lane A or lane B under `PAIR_ENABLE=true`, while serializing two calls, returns, indirects, and indirect calls.
  - Enqueued token-ordered `RasPendingEffect` records on S1 admission, pushed/finalized surviving calls/returns at S5 in both paired and scalar finalize paths (with `ras_ready_p` gating), and cleared pending effects on `void_inflight` and L2 mismatch retries (`a_mismatch`, `b_mismatch`, scalar mismatch).
- **`src/cl/frontend.rs` & `tests/bpred_unit_v2_l2.rs`:** Bound the four early-mode RAS L2 ports on `BPredUnitV2CL`.

## Verification

- **Unit & subsystem tests (13/13 passed):** `ras_early_mode` (2), `bpred_unit_v2` (1), `bpred_unit_v2_l2` (6), `phase3a_two_taken_producer` (1), `frontend` (1), `frontend_l2` (2).
- **Sail cosim (`sail-0.16`, default `T8` / `l2-tage-sc-trace`, 8/8 Green, 0 mismatches):**
  - `multiply.riscv` (`bare_metal` & `cachehier`, 27,477 commits)
  - `vvadd.riscv` (`bare_metal` & `cachehier`, 4,069 commits)
  - `median.riscv` (`bare_metal` & `cachehier`, 6,804 commits)
  - `memcpy.riscv` (`bare_metal` & `cachehier`, 25,673 commits)
- **Ratchet hardware compiler (`../ratchet/compiler/check.sh --manifest-path Cargo.toml`):** 0 errors in touched files (`ras.rs`, `bpred_unit_v2.rs`, `frontend.rs`).
- **Repo gates:** `sh tools/run_gates.sh` and `(cd docs/plans && python3 -B -m unittest discover)` pass.
