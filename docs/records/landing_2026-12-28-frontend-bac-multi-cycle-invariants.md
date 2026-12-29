---
kind: landing
date: 2026-12-28
topic: spec-migration-frontend
queue-id: B37, B7, B8
blocks: [BACv2, BPredUnitv2, IndirectPred]
supersedes: []
---

# Multi-cycle BAC invariants, Stage 1 IPred peek, and BPU diagnostics

Hardened multi-cycle `BACV2` accounting and `BPredUnitV2CL` Stage 1
non-allocation invariants against BACv2 §§4, 6.2 and BPredUnitv2 §§4.5, 6.6.

## Changes

- **BACv2 `windows_in_flight` accounting (`src/cl/bac_v2.rs`, B37 / BACv2 §§4, 6.2):**
  - Added `windows_in_flight: [usize; NT]` to `BACMultiState` and
    `BACV2::construct_multi_cycle_with_latency(predict_latency)` with
    in-flight bound `predict_latency + 1` (ring + held finalized skid).
  - Enforced increment on provisional accept (asserting
    `windows_in_flight <= l2_in_flight_bound`), positive-count assert
    before finalized consume decrement (underflow panics), zeroing on
    retry/void/`clear_states`, and `lookahead_pc == bac_pc` assertion
    when `windows_in_flight == 0` at generation.
- **Stage 1 non-allocating `IndirectPred` lookup (`src/cl/indirect_pred.rs`,
  `src/cl/bpred_unit_v2/transport.rs`, `src/cl/bpred_unit_v2.rs`):**
  - Added `SimpleIndirectPredictor::peek_lookup` (pure read, allocates
    no checkpoint) and bound `ipred_peek_lookup` for Stage 1.
  - Carried `terminal_br_type` on `StageOneWindow` and deferred
    `ipred_lookup` + `ipred_spec_update` (and `row.ind_ck` assignment)
    to finalize (both abstention and match paths).
- **BPredUnitV2CL diagnostic counters (`src/cl/bpred_unit_v2.rs`, BPredUnitv2 §4.5):**
  - Added `state_i1_violation` (checking reused row checkpoint GHR
    against live GHR) and `state_release_accounting_mismatch`.

## Verification

- Added `finalized_consume_with_zero_windows_in_flight_panics` in
  `tests/bac_l2.rs` and `multi_cycle_ipred_defers_checkpoint_alloc_from_stage1_to_finalize`
  in `tests/bpred_unit_v2_l2.rs`.
- Targeted tests passed (`cargo test --locked`): `bac_l2` (2/2),
  `bac_v2` (4/4), `bpred_unit_v2` (1/1), `bpred_unit_v2_l2` (6/6),
  `frontend` (1/1).
- `/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml`
  passed cleanly.
