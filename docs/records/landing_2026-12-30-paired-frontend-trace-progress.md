---
kind: landing
date: 2026-12-30
topic: paired-frontend-trace
---
# Progress Landing Record: Two-Taken BAC, Decoded Traces & Wide Delivery (`impl/paired-frontend-trace`)

- **Date:** 2026-12-30
- **Branch:** `impl/paired-frontend-trace` (branched from `main` at `5b703ea7194dd7c9435b2c86a9daedbb644be48a`)
- **Plan:** `docs/plans/2026-12-30-paired-frontend-trace-implementation.md` (`FE-1` through `FE-10`)
- **Committed tip before Phase 2/3/4/5E snapshot:** `42f78bc`

## Summary of Implemented Blocks & Harnesses

### Phase 0 (Committed in `49ff407`)
- `src/cl/params.rs`: `FrontendBuildPreset` (`P`, `D`, `E4`, `E5`, `S`, `W8`, `W4`, `T8`, `T4`) and `FrontendTraceConfig::validate`.
- `src/cl/types.rs`: Bounded `FtToken`, `BtbOwnerRef`, `ICacheLineRef`, confirmation/override/retry/TCT/ICache check-only bundles, 112-bit `TraceTemplate` pack/unpack, capture/retire taps, and `FrontendEventRecord`.
- `src/cl/mod.rs`: Predeclared module shells (`pair_predict`, `trace_confidence`, `trace_directory`, `trace_buffer`, `delivery_queue`, `trace_cache`, `trace_builder`).
- `tests/phase0_config_contracts.rs`, `tests/phase0_pred_fetch_oracle.rs`, `tests/phase0_delivery_backend_oracle.rs`.
- `docs/records/landing_2026-12-30-paired-frontend-trace-phase0.md` (0B baseline: 21 targeted suites 183/183 pass; `multiply` & `vvadd` cosim Green; `towers` mismatch and `dhrystone` error noted as pre-existing).

### Phase 1 (Committed in `05d55bf`, `08a1e84`, `ea674f0`, `4a264a5`, `c13eb95`, `247dc05`, `42f78bc`)
- **1A** (`src/cl/bac_v2.rs`): `BacPairedSchedCL` + `tests/bac_paired_sched.rs`.
- **1B** (`src/cl/btb_v2.rs`): `LookaheadPairedBtbCL` + `tests/btb_paired_lookahead.rs`.
- **1C** (`src/cl/pair_predict.rs`): `PairPredictCL` + `tests/pair_predict.rs`.
- **1D** (`src/cl/tage_v2.rs`): `TageScUnitCL` (5-stage SC + sparse B) + `tests/tage_sc_v2.rs`.
- **1E** (`src/cl/bpred_unit_v2/transport.rs`): `PairedTransportCL` + `tests/bpred_paired_transport.rs`.
- **1F** (`src/cl/ras.rs`): Early-mode pending RAS effect queue, forwarding, same-cycle finalize + `tests/ras_early_mode.rs`.
- **1G** (`src/cl/gshare_v2.rs`): `HistoryScalarTargetCL` + `tests/history_scalar_targets.rs`.
- **1H** (`src/cl/ftq.rs`): Pair slots, per-lane tokens/hints, `early_insert_pair`, `confirm_ft` bypass, provisional cuts + `tests/ftq_early_paired.rs`.
- **1I** (`src/cl/fetch.rs`): `FetchProvisionalLedgerCL` + `tests/fetch_provisional_ledger.rs`.
- **1J** (`src/cl/icache_v2.rs`): `ICacheTraceMetaCL` + `tests/icache_trace_meta.rs`.
- **1K** (`src/cl/trace_confidence.rs`): `TraceConfidenceCL` + `tests/trace_confidence.rs`.
- **1L** (`src/cl/trace_directory.rs`): `TraceDirectoryCL` + `tests/trace_directory.rs`.
- **1M** (`src/cl/trace_buffer.rs`): `TraceBufferCL` + `tests/trace_buffer.rs`.
- **1N** (`src/cl/decode.rs`): `DecodeTemplateSplitCL` + `tests/decode_template_split.rs`.
- **1O** (`src/cl/delivery_queue.rs`): `DeliveryQueueCL` + `tests/delivery_queue.rs`.
- **1P** (`src/cl/rename_map.rs`): `RecoveryMapCL` + `tests/recovery_map.rs`.
- **1Q** (`src/cl/iq.rs`): `IssueAdmissionCL` + `tests/issue_admission.rs`.

### Phase 2, 3, 4 & 5E (Uncommitted working tree on `impl/paired-frontend-trace`)
- **Phase 2 blocks:** `BpuEarlyPairedCtrlCL` (`bpred_unit_v2.rs`), `BacPreferencePortCL` (`bac_v2.rs`), `FetchTraceArbCL` (`fetch.rs`), `TraceCacheCL` (`trace_cache.rs`), `TraceBuilderCL` (`trace_builder.rs`), `DecodeArbCL` (`decode.rs`), `RobPerUopCommitCL` (`rob.rs`), `RenameWideCtrlCL` (`rename.rs`), `DispatchWideFifoCL` (`dispatch.rs`).
- **Phase 3 harnesses:** `phase3a_two_taken_producer.rs`, `phase3b_ordinary_consumer.rs`, `phase3c_trace_service.rs`, `phase3d_delivery.rs`, `phase3e_backend_admission.rs`, `phase3f_preference_feedback.rs`.
- **Phase 4 harnesses:** `phase4_trace_replay_and_recovery.rs` (`4C`, `4E`, `4F`, `4I`), `phase4_core_integration_matrix.rs` (`4D`, `4G`, `4H`).
- **Phase 5E experiment:** `phase5e_banked_rob_experiment.rs` (8-bank ROB vs unbanked reference at 32 and 192 entries).

## Verification Status & Remaining Work

- `cargo check --lib` passed with 0 errors (2 pre-existing warnings in `pl2_chi.rs` and `cachehier_tb.rs`).
- All Phase 2/3 test targets except `tests/trace_builder.rs` passed on the prior run; `trace_builder.rs` hit a `Pending` overwrite panic on `pending_seal_cand`, which was patched to `PendingBatch<(usize, usize), 2>` and awaits a clean rerun.
- `tests/phase4_*.rs` and `tests/phase5e_banked_rob_experiment.rs` have not yet been executed in the test runner.
- Top-level `FrontendV2`, `O3Control`, and `O3Core` composition wiring (Phase 4A/4B/4D/4G), full `ratchet/compiler/check.sh` cleanup (pre-existing errors in `mmu.rs`/`o3_cpu.rs`/`pl2_*.rs`), and Phase 5A–5D qualification remain open.
