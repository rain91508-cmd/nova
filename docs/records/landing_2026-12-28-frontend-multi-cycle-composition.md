---
kind: landing
date: 2026-12-28
topic: spec-migration-frontend
queue-id: B8, B57
blocks: [Frontend, BACv2, BPredUnitv2, BTBv2, Fetch, Decode]
supersedes: []
---

# Composed multi-cycle FrontendV2 and L1 hit-aware capacity refill

Composed the 14-component multi-cycle frontend (`FrontendV2MultiCycle`)
connecting `BACV2`, `BPredUnitV2CL`, `WindowTransport`, L1/L2 `BTBBankV2`,
`BTBTargetedClearPair`, L1/L2 `GshareV2CL`, `RAS`,
`SimpleIndirectPredictor`, `FTQ`, `FetchCL`, `DecodeCL`, and
`FrontendBridgeCL`.

## Changes

- **`FrontendV2MultiCycle` (`src/cl/frontend.rs`):** Added a composed
  multi-cycle frontend builder (`build_with_config`) wiring `BACV2`
  multi-cycle ports, `WindowTransport`, `BTBTargetedClearPair` across
  L1/L2 BTB banks, L1/L2 `GshareV2CL`, `RAS::peek_tos`, and
  `SimpleIndirectPredictor::peek_lookup` alongside `FetchCL` and
  `DecodeCL`. The default one-cycle `FrontendV2` remains unchanged.
- **L1 hit-aware capacity refill (`src/cl/types.rs`,
  `src/cl/btb_bank_v2.rs`, `src/cl/bpred_unit_v2/transport.rs`,
  `src/cl/bpred_unit_v2.rs`):**
  - Added `hit: bool` to `BTBFixedWindowResp` (`way.is_some()`) and
    carried `l1_hit: bool` on `StageOneWindow`.
  - Gated finalize capacity-driven L1 BTB refill on `!w.l1_hit` instead
    of `w.slots_valid == 0`. Previously, an L1-hit window whose entries
    were all behind `start_pc` (yielding `slots_valid == 0`) could
    trigger a spurious capacity refill from a pre-clear `l2_window`
    snapshot, resurrecting an entry that `BTBTargetedClearPair` had
    just cleared from both L1 and L2.

## Verification

- Added `tests/frontend_l2.rs` exercising:
  - `test_frontend_v2_multi_cycle_l2_repair_fetch_decode_and_jal_resteer`:
    L2 BTB/Gshare mismatch -> mandatory L1 repairs -> retry -> finalized
    taken branch -> Fetch/Decode -> Fetch JAL control-miss resteer.
  - `test_frontend_v2_multi_cycle_false_terminal_replays_and_clears_both_btb_levels`:
    L2-refilled bogus taken record -> Fetch false-terminal resteer ->
    `BTBTargetedClearPair` removes the record from both L1 and L2 BTB
    without resurrection while preserving the valid prefix.
- Targeted suites passed (`cargo test --locked`): `frontend_l2` (2/2),
  `frontend` (1/1), `bpred_unit_v2_l2` (6/6), `btb_v2` (27/27),
  `bpred_transport` (2/2), `o3_core` (1/1).
- `/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml`
  passed cleanly.
