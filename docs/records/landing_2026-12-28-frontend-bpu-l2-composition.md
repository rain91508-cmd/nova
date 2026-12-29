---
kind: landing
date: 2026-12-28
topic: spec-migration-frontend
queue-id: B8, B9
blocks: [BPredUnitv2, RAS, CPredv2, BTBv2]
supersedes: []
---

# BPU multi-cycle effects and composition

`BPredUnitV2CL` now connects `WindowTransport` to Stage 1 lookahead
prediction, in-order finalization, L2 vetting, mandatory L1 repairs,
and B9 predictor configuration validation while keeping the default
one-cycle configuration unchanged.

## Changes

- **`BPredConfig` and `CPredEngine` (B9 / BPredUnitv2 §2):** Added
  shared configuration validation enforcing power-of-two `MaxThreads`,
  `train_buf_depth >= 1`, L1 engine limited to `gshare`/`bimodal`,
  `TAGE` requiring `l2_enable = true` and `predict_latency = 4`, and
  multi-cycle `predict_latency` in `2..=255`.
- **Stage 1 provisional path (§6.6):** `predict_ft_accept` reads L1
  CPred, L1 BTB, L2 BTB, and non-mutating `RAS::peek_tos`, advances
  lookahead GHR only, pushes `StageOneWindow` into `WindowTransport`,
  and returns the provisional triple to `BACV2` without allocating an
  ANB row, checkpoint, or RAS entry.
- **Finalize, L2 vetting, and mandatory repairs (§6.6):** Due heads
  finalize strictly in order when FTQ and allocation pools are ready.
  L2 abstentions adopt the provisional triple; non-empty L2 windows
  vet against L2 CPred at the carried history image. Matches allocate
  the ANB row and lockstep L1/L2 checkpoints, advance front GHR,
  absorb terminal RAS push/pop, and trigger capacity-driven L1 BTB
  refill on L1 miss. Mismatches issue both mandatory L1 BTB window
  refill and L1 CPred counter fills at the carried history image,
  restore lookahead GHR from front GHR (`retry_restore`), and raise
  `WindowTransport::retry_after_repair`.
- **Supporting sub-block hooks:** Added `RAS::peek_tos`, synchronized
  `GshareV2CL::state_ghr_front` on `set_ghr_req`, and added
  `WindowTransport::can_finalize` plus terminal/member metadata on
  `StageOneWindow`.
- **Resolve dual-level accounting:** Multi-cycle resolve routes
  counter training and BTB installs to both L1 and L2 with separate
  L2 refusal counters (`state_perf_l2_counter_refusals`,
  `state_perf_l2_install_refusals`).

## Verification

- Added `tests/bpred_unit_v2_l2.rs` covering B9 config validation,
  multi-cycle L2 abstention + in-order FTQ insertion, and L2 mismatch
  -> mandatory L1 BTB + CPred repair -> retry -> taken branch
  finalization (3/3 passed).
- Regression suites passed (`cargo test --locked`): `bac_l2` (1/1),
  `bac_v2` (4/4), `bpred_transport` (2/2), `bpred_unit_v2` (1/1),
  `bpred_unit_v2_l2` (3/3), `frontend` (1/1), `o3_core` (1/1).
- `/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml`
  passed cleanly.
