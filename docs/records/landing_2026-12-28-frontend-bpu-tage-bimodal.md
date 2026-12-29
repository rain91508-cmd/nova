---
kind: landing
date: 2026-12-28
topic: spec-migration-frontend
queue-id: B8, B9
blocks: [BPredUnitv2, TAGEv2, CPredv2]
supersedes: []
---

# BPU L2 TAGE and Bimodal engine wiring

Connected `TageV2CL<4>` (4-stage pipeline) and `BimodalV2CL` L1/L2
selection paths to `BPredUnitV2CL` under `BPredConfig::cpred_type` and
`BPredConfig::cpred_l2_type`.

## Changes

- **TAGE L2 transport and path ownership (`src/cl/bpred_unit_v2.rs`):**
  - Added conditional TAGE caller allocation in `construct_with_config`
    (`tage_window_at`, `tage_window_result`, `tage_flush_pipeline`,
    `tage_finalize_path`, `tage_retry_path`, `tage_squash_path`,
    `tage_checkpoint_image`, `tage_train_resolve`, `cpred_chkpt_write`,
    `cpred_chkpt_payload`) when `cpred_l2_type == CPredEngine::Tage`.
  - Wired Stage 1 `window_at_req`, finalize `window_result_req` +
    `checkpoint_image_req` -> `cpred_chkpt_write` + `finalize_path_req`,
    mismatch retry `flush_pipeline_req` + `retry_path_req`, void
    `flush_pipeline_req`, corrective squash `squash_path_req`, and
    resolve `train_resolve_req` (with `l2_counter_refusals`).
  - Added pure helpers `build_tage_window_req`,
    `tage_result_to_window_resp`, `build_tage_finalize_path`, and
    `build_tage_squash_path`.
- **Bimodal L1/L2 engine parity:** Verified `BimodalV2CL` drops into
  the L1 and L2 `BPredUnitV2CL` ports without extra adapters.

## Verification

- Expanded `tests/bpred_unit_v2_l2.rs` with
  `multi_cycle_bimodal_l1_l2_mismatch_repairs_and_finalizes` (latency 2)
  and `multi_cycle_tage_l2_latency4_mismatch_repairs_and_finalizes`
  (latency 4, verifying 4-stage pipeline alignment, mismatch repair/retry,
  and `TageCheckpoint` storage in L1 checkpoint SRAM).
- Targeted tests passed (`cargo test --locked`): `bpred_unit_v2` (1/1),
  `bpred_unit_v2_l2` (5/5), `frontend` (1/1).
- `/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml`
  passed cleanly.
