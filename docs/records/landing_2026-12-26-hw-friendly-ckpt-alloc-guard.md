---
kind: landing
date: 2026-12-26
topic: checkpoint-allocation-guard
branch: main
blocks:
  - ROBCL
  - CommitCL
  - RenameMapCL
  - RenameCL
  - O3ControlBridgeCL
supersedes:
  - 1ea93c1 (checkpoint alloc_no CAM & combinational ckpt_slot_pick portion)
---

# Landing Record — HW-Friendly Checkpoint Allocation Guard & Bounded P8 Tags

## Motivation

Commit `1ea93c1` fixed checkpoint-slot overwriting and wrong-path checkpoint selection, but introduced two hardware-unfriendly regressions that diverged from the PyMTL3 P8 design:
1. **Unbounded 64-bit `i64` age keys in RTL/CAM:** Stored `state_ckpt_alloc_no: [i64; NUM_CKPT]` in `RenameMapCL`, routed `rob_head_alloc_no: [i64; NT]` across `CommitCL -> O3ControlBridgeCL -> RenameCL -> RenameMapCL`, and ran `NUM_CKPT`-way 64-bit magnitude comparators in both `ckpt_slot_pick` and `checkpoint_restore`.
2. **Combinational cross-module stall path:** `RenameCL::up_rename` invoked `rmap_ckpt_slot_pick(tid, rob_head_alloc_no)` combinationally inside the rename loop, placing a `NUM_CKPT`-way 64-bit min-reduction tree in series with rename stall/dispatch logic.

## Design Implemented

### 1. Retire-Time Checkpoint Slot Freeing (`ROBCL -> CommitCL -> RenameMapCL`)
- **`ROBEntry` (`src/cl/rob.rs`):** Added `has_ckpt: bool` and `ckpt_id: u8` (~4 bits/entry for `NUM_CKPT = 8`).
  - Stamped `(has_ckpt = true, ckpt_id = sreq.ckpt_id as u8)` immediately after Step 6 (`Insert`) so same-cycle `rob_insert` + `rob_ckpt_save` always attaches to the newly inserted ROB entry.
  - Cleared `has_ckpt = false` in Step 4 (`Squash invalidation walk`) when an entry is marked `is_squashed`, preventing squashed drains from double-freeing a reused slot.
- **`ROBRetireResp` & `CommitRenameMapReq` (`src/cl/types.rs`):** Added `freed_ckpt_mask: u64`.
  - `ROBCL::rob_retire` ORs `1u64 << e.ckpt_id` for each non-squashed retiring entry with `e.has_ckpt`.
  - `CommitCL::up_commit` forwards `ret_resp.freed_ckpt_mask` onto `cmt_rmap_req` (calling `cmt_rmap_req` whenever `rmap_req.valid || freed_ckpt_mask != 0`).
- **`RenameMapCL::commit_state` Step 0 (`src/cl/rename_map.rs`):** Clears `state_ckpt_valid[fslot] = false` for every non-boot bit set in `co.freed_ckpt_mask`.

### 2. Registered Free-Mask Allocation Guard (0-Depth Read)
- **`RenameMapCL`:** Maintains registered `state_ckpt_free_mask: u64` (bit `s = 1` iff `!state_ckpt_valid[s] && !state_ckpt_boot[s]`, reserving slot `0` for the boot/arch snapshot when `NUM_CKPT > 1`), refreshed at the end of `commit_state` and exposed via `ckpt_free_mask(&self) -> u64` (0 combinational logic depth).
- **`RenameCL` (`src/cl/rename.rs`):** Replaces `rmap_ckpt_slot_pick` with `rmap_ckpt_free_mask()`. When a checkpoint save is triggered:
  - If `fmask == 0`, rename stalls (`ckpt_pending_stall = true; break;`) before rename / ROB insert / IEW dispatch until commit retires a checkpointed ROB entry.
  - Otherwise selects `slot = fmask.trailing_zeros() as usize` (a 7-bit priority encoder for `NUM_CKPT = 8`).
- **`O3Control` (`src/cl/o3_control.rs`):** Bound `RenameCL::rmap_ckpt_free_mask` to `RenameMapCL::ckpt_free_mask_ref()` and removed `rob_head_alloc_no` from `CommitOutputBus` and `RenameBackwardCtrl`.

### 3. Bounded P8 `(rob_idx, 2-bit gen)` Age Key Restored
- Removed 64-bit `state_ckpt_alloc_no`, `alloc_no`, `head_alloc_no`, and `boundary_alloc_no` from `RenameMapCL` and `src/cl/types.rs`.
- Added exact `rob_gen: [u8; W]` to `RenameROBInsertResp` so `RenameCL` stamps the exact P8 2-bit generation of the trigger ROB slot.
- Restored `p8_ckpt_ext` / `p8_boundary_ext` in `RenameMapCL::checkpoint_restore` and post-restore invalidation, using signed 2-bit generation delta (`d == 3 -> -1` for same-cycle wrong-path wrap). Because retire-time freeing guarantees every live non-boot checkpoint is strictly in-ROB (`1 <= ext_m <= ROB_M`), the 2-bit generation counter cannot wrap-alias and `state_ckpt_overflow` remains `false` by construction.

## Files Modified

- `src/cl/types.rs`
- `src/cl/rob.rs`
- `src/cl/commit.rs`
- `src/cl/o3_control.rs`
- `src/cl/rename.rs`
- `src/cl/rename_map.rs`
- `tests/rename.rs` (added `rmap_ckpt_free_mask` binding)

## Verification Results (Branch `main`)

- **Block & TB Unit Tests (`cargo test --locked`):**
  - `tests/commit.rs`: **2 / 2 passed**
  - `tests/rename.rs`: **2 / 2 passed**
  - `tests/rename_map.rs`: **4 / 4 passed**
  - `tests/rob.rs`: **2 / 2 passed**
  - `tests/sail-cosim.rs`: **5 / 5 passed**
  - `tests/o3_core_bare_metal_tb.rs`: **4 / 4 passed**
- **RV64GC Sail Lockstep Cosim (`nova_run --cosim` vs. upstream `sail_riscv_sim`) — 8 / 8 Green (`mismatches = 0`, `exit = Some(1)`):**
  - `rv64ui-p-slt` (463 commits)
  - `rv64ui-p-add` (474 commits)
  - `rv64ui-p-ld` (465 commits)
  - `rv64ui-p-sd` (637 commits, 272 lanes)
  - `rv64ua-p-lrsc` (6,286 commits, 4,108 lanes, `sc=1028/1028/0`)
  - `rv64ui-v-add` (6,671 commits, 6,244 lanes)
  - `rv64ui-v-ld` (11,382 commits, 10,808 lanes)
  - `rv64ui-v-sd` (14,623 commits, 19,740 lanes)
- **Ratchet Rustc Driver (`/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml`):** **0 errors** across all 6 modified files. *(The 5 errors reported by `check.sh` on `main` are pre-existing unchecked shifts in legacy `src/cl/lq_core.rs`, which was not touched.)*
