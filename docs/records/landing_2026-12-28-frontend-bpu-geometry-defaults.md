---
kind: landing
date: 2026-12-28
topic: spec-migration-frontend
queue-id: B9, B10
blocks: [Frontend, BPredUnitv2, BTBv2, CPredv2, IndirectPred, RAS]
supersedes: []
---

# BPU parity geometry defaults and shared BPredConfig

Unified the composed `FrontendV2` and `O3Core` BPU geometry and
configuration defaults to match Frontend §2, BPredUnitv2 §2,
BTBv2 §2, CPredv2 §2, IndirectPred §2, and RAS §2.

## Changes

- **Canonical geometry constants (`src/cl/params.rs`):** Added
  `BPU_GHR_WIDTH = 20`, `CPRED_L2_COUNTERS = 8192`,
  `CPRED_L2_BANKS = 32`, `CPRED_L1_TRAIN_BUF_DEPTH = 2`,
  `CPRED_L2_TRAIN_BUF_DEPTH = 4`, `BTB_WINDOWS = 64`,
  `BTB_SETS = 16`, `BTB_L2_WAYS = 4`, `IPRED_ENTRIES = 256`,
  `IPRED_ASSOC = 4`, and `IPRED_SETS = 64`.
- **Composed `FrontendV2` defaults (`src/cl/frontend.rs`):**
  - Updated default generics to `HIST_DEPTH = MAX_BPU_HISTORY_DEPTH`
    (64), `GHR_WIDTH = BPU_GHR_WIDTH` (20), `RAS<RAS_DEPTH, NT, HIST_DEPTH>`
    (32 entries, 64 checkpoints), and `SimpleIndirectPredictor<IPRED_SETS,
    IPRED_ASSOC, NT, HIST_DEPTH>` (64 sets × 4 ways = 256 entries, 64
    checkpoints; also fixing the prior 3-argument const-generic omission
    of `ASSOC`).
  - Added `FrontendV2::build_with_config(sim, prefix, cfg: BPredConfig)`
    validating `cfg` through the single `BPredConfig` source.
- **Core builder (`src/cl/o3_core.rs`):** Added
  `O3Core::build_with_config(sim, prefix, trap_latency, bpred_cfg)`
  with `O3Core::build` delegating to `BPredConfig::default()`.

## Verification

- Added parity geometry assertions in `tests/frontend.rs`
  (`state_rows = 64`, `state_counters = 4096`, `ipred = 64×4`,
  `ipred.ckpt_data = 64`).
- Targeted suites passed (`cargo test --locked`): `bpred_unit_v2` (1/1),
  `bpred_unit_v2_l2` (5/5), `frontend` (1/1), `o3_core` (1/1).
- `/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml`
  passed cleanly.
