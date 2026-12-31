---
kind: landing
date: 2026-12-30
topic: paired-frontend-trace
---
# Landing Record: C9 (`FE-9`, `FE-10`) Wide Backend Controls Live Wiring

- **Date:** 2026-12-30
- **Branch:** `main` (base `90356fc`)
- **Queue items updated:** `FE-9` (landed live in `O3Core`), `FE-10` (Dispatch FIFO partial credits landed live; `W4`/`T4` comparative sweeps remain in `C11`)
- **Spec references:** `ADR-0012-rename-checkpoint-sharing.md`, `Rename_Block_Spec.md` §§1–4, `Dispatch_Block_Spec.md` §§1–2

## Changes Landed

- **ADR-0012 Prefix-Snapshot Checkpoint Sharing (`src/cl/types.rs`, `src/cl/rename_map.rs`, `src/cl/rename.rs`):**
  - Added `prefix_count: u8` to `RenameMapCheckpointSaveReq` and `inst_idx: [u8; RMAP_RENAME_WIDTH]` to `BypassApplyOp` in `RenameMapCL`. When `prefix_count > 0`, `RenameMapCL::commit` seeds `state_ckpt_map[sid]` with the pre-bypass `spec_map` and applies only lanes with `inst_idx < prefix_count` to the checkpoint, while `state_spec_map` receives the full bundle.
  - Updated `RenameCL` to remove the legacy C5 bundle stop on ordinary branches, skip ordinary requests on verified direct unconditional jumps/calls (`BranchType::DirectUncond`, `BranchType::CallDirect`), suppress ordinary saves when `rmap_ckpt_free_mask == 0` while stalling before mandatory boundaries (`next_ckpt_forced`, `CKPT_INTERVAL`, `serialize_*`), clear `next_ckpt_forced` only on accepted save, and track the accepted suffix count after the saved lane.
  - Updated `tests/rename.rs` (`test_rename_intra_bundle_raw_sb_unset_and_c5_branch_ckpt_stop`) to verify 3-wide shared-checkpoint admission and exact prefix snapshot isolation (`x1` captured, younger `x2` excluded).
- **FE-10 Partial Dispatch FIFO Credits (`src/cl/types.rs`, `src/cl/dispatch.rs`, `src/cl/iew.rs`, `src/cl/o3_control.rs`, `src/cl/rename.rs`):**
  - Added `free_disp_entries: [u8; NT]` to `DispatchBackwardContrib` and `RenameBackwardCtrl`, relaxed `DispatchCL::rename_space_ok` from `len + W <= FIFO_CAP` to `len < FIFO_CAP`, and added an explicit `assert!(len < FIFO_CAP)` overflow guard in `DispatchCL::commit`.
  - Bounded `RenameCL` admission by `free_disp_entries.saturating_sub(d1 + d2 + d3)` to cover the full registered `DispatchCL → IEWBridgeCL → O3ControlBridgeCL → RenameCL` hop without FIFO overflow.

## Verification

- **Unit & subsystem tests (passed):** `rename` (2), `rename_map` (4), `rob` (3), `dispatch`, `phase2_backend_blocks` (3), `phase3e_backend_admission` (1).
- **Sail cosim (`sail-0.16`, default `T8` / `l2-tage-sc-trace`, 8/8 Green, 0 mismatches):**
  - `multiply.riscv` (`bare_metal` & `cachehier`, 27,477 commits)
  - `vvadd.riscv` (`bare_metal` & `cachehier`, 4,069 commits)
  - `median.riscv` (`bare_metal` & `cachehier`, 6,804 commits)
  - `memcpy.riscv` (`bare_metal` & `cachehier`, 25,673 commits)
- **Ratchet hardware compiler (`../ratchet/compiler/check.sh --manifest-path Cargo.toml`):** 0 errors in touched files (`types.rs`, `rename_map.rs`, `rename.rs`, `dispatch.rs`, `iew.rs`, `o3_control.rs`).
- **Repo gates:** `sh tools/run_gates.sh` and `(cd docs/plans && python3 -B -m unittest discover)` pass.
