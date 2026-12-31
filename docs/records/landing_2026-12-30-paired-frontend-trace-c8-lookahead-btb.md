---
kind: landing
date: 2026-12-30
topic: paired-frontend-trace
---
# Landing Record: C8 (`FE-4`) Lookahead Paired BTB & Pair Confidence Live Wiring

- **Date:** 2026-12-30
- **Branch:** `main` (base `0a48fd2`)
- **Queue item closed:** `FE-4` (Plan closure slice `C8`)
- **Spec references:** `BTBv2_SubBlock_Spec.md` §§4.2a–4.4, `BPredUnitv2_SubBlock_Spec.md` §6.6b, `adjudication_2026-12-29-fe-4-lookahead-paired-btb.md`, `adjudication_2026-12-29-fe-4-d2-direction.md`

## Changes Landed

- **`src/cl/pair_predict.rs` & `tests/pair_predict.rs`:** Extended `PairDescriptor` with B-window geometry fields (`b_term_slot`, `b_end_pc`, `b_slots_valid`, `b_member_prefix`, `b_conditional_mask`, `b_br_type`) so S1 constructs lane B directly from the registered descriptor without probing L1 BTB or L1 CPred a second time.
- **`src/cl/btb_v2.rs`:** Guarded `LookaheadPairedBtbCL::{read_leader_for_next, invalidate_candidate, learn_descriptor}` pending slots against same-cycle double-sets.
- **`src/cl/bpred_unit_v2.rs`:**
  - Replaced `PAIR_ENABLE` S1 double-probe ports (`btb_window_peek`, `cpred_batch_lookup_at_ghr`) with optional `Vec<Caller>` ports to `LookaheadPairedBtbCL` (`pair_btb_check`, `pair_btb_stage`, `pair_btb_invalidate`, `pair_btb_learn`) and `PairPredictCL` (`pair_pred_query`, `pair_pred_train`), indexed via runtime local `l2_port`.
  - Replaced S1 lane B lookup with `pair_btb_check` (registered leader candidate, full A member-prefix match, bit-5 bank separation) + `pair_pred_query` (pre-A pair confidence score 3 + post-A B conditional direction 0/3), staging the next leader PC at S1.
  - Added per-thread `state_pair_hist: [PairFinHist; NT]` to learn descriptors and train pair/B-direction counters from finalized windows (both paired and scalar paths, plus negative training on `b_mismatch`), and invalidated the registered candidate on `void_inflight` and L2 mismatch retries.
- **`src/cl/frontend.rs`:** Instantiated and bound `pair_btb` (`LookaheadPairedBtbCL<64, 2>`) and `pair_pred` (`PairPredictCL<NT>`) under `L2_ENABLE && PAIR_ENABLE`, removing the superseded L1 double-probe bindings.
- **Note on standalone Phase 1–2 structs:** `BacPairedSchedCL`, `BpuEarlyPairedCtrlCL`, `PairedTransportCL`, `TageScUnitCL`, and `HistoryScalarTargetCL` remain temporarily in place because standalone Phase 1–4 test binaries (`bac_paired_sched`, `bpred_paired_transport`, `tage_sc_v2`, `history_scalar_targets`, `phase2_frontend_blocks`, `phase3a_two_taken_producer`, `phase4_*`) still exercise them; they will be retired in a dedicated cleanup pass once those harnesses are migrated.

## Verification

- **Unit & subsystem tests (passed):** `btb_paired_lookahead`, `pair_predict`, `bpred_unit_v2`, `bpred_unit_v2_l2`, `phase2_frontend_blocks`, `phase3a_two_taken_producer`, `frontend`, `frontend_l2`.
- **Sail cosim (`sail-0.16`, default `T8` / `l2-tage-sc-trace`, 8/8 Green, 0 mismatches):**
  - `multiply.riscv` (`bare_metal` & `cachehier`, 27,477 commits)
  - `vvadd.riscv` (`bare_metal` & `cachehier`, 4,069 commits)
  - `median.riscv` (`bare_metal` & `cachehier`, 6,804 commits)
  - `memcpy.riscv` (`bare_metal` & `cachehier`, 25,673 commits)
- **Ratchet hardware compiler (`../ratchet/compiler/check.sh --manifest-path Cargo.toml`):** 0 errors in touched files (`btb_v2.rs`, `pair_predict.rs`, `bpred_unit_v2.rs`, `frontend.rs`).
- **Repo gates:** `sh tools/run_gates.sh` and `(cd docs/plans && python3 -B -m unittest discover)` pass.
