---
kind: landing
date: 2027-01-01
topic: lsqv2-spec-conformance-series3
queue-id: DEV3-S3
blocks: [LSQv2_LoadQueueRAR, LSQv2_LoadQueueRAW, LSQv2_StoreSetCL, LSQv2_LQSupport]
supersedes: []
---

# DEV3-S3 Landing — Banked `RAR`, `RAW` & `StoreSet`

Landed `DEV3-S3` from `docs/plans/2027-01-01-lsqv2-spec-conformance-implementation-plan.md` against spec baseline `2eafc5e` (`main`).

## Ruling Source
* Human-ruled `2027-01-01` (`LSQ-23`, `LSQ-24`, `LSQ-25`, `LSQ-41`, `LSQ-56`, `LSQ-59`, `LSQ-60`, `LSQ-63` RAW/StoreSet halves, `LSQ-68` RAR half, `LSQ-69` RAW/StoreSet halves, `LSQ-73` RAW bound, `LSQ-79` RAW zero-head, `LSQ-84` RAW pulse order, `LSQ-98` producer restart boundary, `DEV2-S10`).

## Changes Made
* **`src/cl/lsq_v2/lq_support.rs`:** Added arbitrary-depth banked FreeList helpers (`fl_ensure_init_depth`, `fl_free_count_depth`, `fl_can_allocate_depth`, `fl_allocate_slot_depth`, `fl_commit_step_depth` supporting depths 3, 6, 14, 24), `chunk_summary_8` (8-bit chunk summary of 64-bit `byte_present`), and `compute_vec_restart_boundary` (`max_age(rob_head, rob_idx - uop_idx)`).
* **`src/cl/lsq_v2/rar.rs`:**
  * Partitioned into `RAR_BANKS = 4, RAR_BANK_PORTS = 2` with per-bank `FreeListState`, longest-waiting bank query port arbitration (`waiting_age` + `denied` response), dedicated per-bank release port, and `rar_bank_full[bank]` / `free_count_bank[bank]` exports (`LSQ-24`, `LSQ-56`).
  * Added `awaiting_disposition` + fused W3 `disposition_return` (`is_revoke` / `disposition_done`, keeping legacy `revoke` wrapper) (`LSQ-59`).
  * Dropped redundant VLQ liveness cross-read (`LSQ-68`, hole equivalence via `deq_not_block` + `squash_cancel`).
  * Added `DEV2-S10` newborn snapshot exclusion and `requery` handle validation, plus producer-computed `(culprit_rob_idx, boundary_rob_idx)` on `RarResp` (`LSQ-98`).
* **`src/cl/lsq_v2/raw.rs`:**
  * Partitioned into `RAW_BANKS = 4, RAW_BANK_PORTS = 2` with per-bank `FreeListState`, depth-`P0_SLOTS` per-bank `query_queue[4]`, `settle_group[2]` (depth `RAW_SETTLE_GROUP_DEPTH = 8`, zero-head pulse-before-overwrite, asserting nonzero head never funds push), and 8-wide P0–P3 pipeline with 1-hot group popcount (`LSQ-23`, `LSQ-56`, `LSQ-73`, `LSQ-79`, `LSQ-84`).
  * Replaced 64-bit mask CAM with 8-bit `chunk_summary_8` mask (`LSQ-63`), added FF-boundary logical-death bitmap (`LSQ-60`), added `awaiting_disposition` + fused W3 `disposition_return` (`LSQ-59`), deleted `RawEntry.datavalid` and `RawStoreSlot.rob_idx`, preserved `DEV2-S10` Grill 8 (revoke does not annul P1/P2) and same-cycle squash P1/P2 annulment, and emitted producer-computed `boundary_rob_idx` on `RawNukeOut` (`LSQ-98`).
* **`src/cl/lsq_v2/store_set.rs`:**
  * Banked into `SSIT_BANKS = 4, SSIT_BANK_PORTS = 4`, `LFST_BANKS = 4, LFST_BANK_PORTS = 4` (denial returns miss / no producer without stalling dispatch, SSIT `strict` preserved on LFST denial) with `check_inst_bundle` 7-pair adjacent `ssit_idx` coalescing and SSIT-hit LFST operand isolation (`LSQ-25`, `LSQ-63`, `LSQ-69`).
  * Implemented shared `STORE_SET_WALK_CHUNK = 16` sweep engine for threshold clear (priority 0, LFST snapshot exemption) and strict reset (`LSQ-41`).
  * Added `store_set_enable` parameter and `DEV2-S10` Grill 9 same-index load-strict priority mux.
* **`src/cl/lsq_v2/parent.rs`, `tests/lsqv2_queues.rs`, `tests/lsqv2_uvm.rs`:** Updated `RawStoreSlot` callers and UVM test pokes; added `DEV3-S3` directed and UVM tests covering 3-way same-bank RAR denial + longest-waiting fairness, `awaiting_disposition` hold/release, producer vector restart boundary, cycle-8 zero-head RAW settle-group replacement + 8-wide P3 bursts, Grill 8 revoke vs. squash annulment, 7-pair StoreSet coalescing, same-bank SSIT denial, Grill 9 same-index load-strict, and chunked threshold/strict sweep with LFST exemption.

## Verification
* `cargo test --release --locked --test lsqv2_queues --test lsqv2_ledgers`: **PASS** (6/6 + 8/8).
* `cargo test --release --locked --test lsqv2_uvm dev3_s3`: **PASS** (2/2).
* `python3 tools/lint-generated.py`: **PASS**.
* `/home/peng-chen/repo/ratchet/compiler/check.sh --manifest-path Cargo.toml`: **0 new diagnostics** in `lq_support.rs`, `rar.rs`, `raw.rs`, `store_set.rs`, and touched `parent.rs` lines (exits 101 solely on pre-existing untouched repo-wide `overflow-checks` / raw-pointer diagnostics).
* Not run here: full `lsqv2_uvm`, ACT4, `riscv-tests` (deferred to CI).
