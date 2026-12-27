---
kind: landing
date: 2026-12-27
topic: lsqv2-vector-lsu-cutover
queue-id: VL-04
blocks:
  - LSQv2_VectorLSQ
  - LSQv2_MergeBuffer
  - LSQv2_LSQParentCL
supersedes: []
---

# Landing Record — LSQv2 Vector LSU Slice S2 (`VectorLsqCL` + `MergeBufferCL` + `LsqV2ParentCL` Wiring)

## Scope & Spec Sections Implemented

- **Queue item:** `VL-04` (Slice S2 of `docs/plans/2026-12-27-lsqv2-vector-lsu-cutover-plan.md`)
- **Branch:** `feat/lsqv2-vector-lsu-cutover` (on top of S1 `074e981`)
- **Operative spec sections:**
  - `LSQv2_MergeBuffer_SubBlock_Spec.md` §1.1 (`alloc_slot` multi-uop same-cycle dispatch, `fs_idx` sibling-0 allocation and `uop_idx > 0` latch, W46 `fault_state_free`), §2 (`instr_fault_state` `sib_expected` / `sib_dispatched`), §3.2 #1 (vacuous `vl == 0` policy fill and completion).
  - `LSQv2_VectorLSQ_SubBlock_Spec.md` §1.1, §2 (`fs_idx` per-thread dispatch latch across same-cycle and cross-cycle siblings), §3.1 (`accept_vec_uop` batching), §3.2 #4 (`free_load_on_exec`).
  - `LSQv2_LSQParentCL_SubBlock_Spec.md` §1.2b rows W1 (`insert_load` / `insert_store` `entry_id` stamping & `mb_free_shadow` batching), W2a (`vec_exec_context` + `MB_IDX_NONE` resolution from `state_pending_lq`), W5 (VLQ `mark_committed` on `ext_vec_resp`), and W46 (`fault_state_free` external port + child binding).

## Sites Changed

- `src/cl/lsq_v2/merge_buffer.rs`: Upgraded `pending_alloc` from `Pending<MbAllocSlotReq>` to `PendingBatch<PendingMbAlloc, LOAD_INSERT_PORTS>`, excluded same-cycle pending claims in `find_free_slot` / `find_free_fs`, latched exact `(slot_idx, req)` pairs in `alloc_slot`, and drained all pending allocations in `commit_state` with `wrapping_add` on `sib_dispatched`.
- `src/cl/lsq_v2/vector_lsq.rs`: Upgraded `pending_accept` from `Pending<VecAcceptUopReq>` to `PendingBatch<VecAcceptUopReq, 4>`, resolved same-cycle `uop_idx > 0` load accepts against `pending_accept` before falling back to `fs_latch[tid]`, and drained all accepted uops in `commit_state`.
- `src/cl/lsq_v2/parent.rs`:
  - Updated `insert_load` MergeBuffer admission check to `self.state_mb_free_shadow <= pending_vec_cnt`.
  - Added per-thread `state_fs_idx_shadow` / `state_fs_rob_shadow` and `next_ins_vec_meta: Pending<InsVecMeta>` so `up_route` stamps `entry_id = lq_idx` / `vsq_id`, threads `fs_idx` across same-cycle and cross-cycle siblings, and latches `mb_index` into `state_pending_lq`.
  - Resolved `v.mb_index == MB_IDX_NONE` from `state_pending_lq` in `up_route` before firing `c_lu_exec_vec` and `c_mb_ctx` (W2a).
  - Emitted `c_vlq_mark` (W5) when `staged_vec_resp` is accepted by `ext_vec_resp`.
  - Exposed `#[callee] pub fn fault_state_free` (`pending_fs_free` with `vis = bypass`) and bound `c_mb_fs_free` to `MergeBufferCL::fault_state_free_ref()` in `LsqV2Subsystem::build` (W46).
- `tests/lsqv2_integration.rs`: Added `lsqv2_s2_same_cycle_vec_load_dispatch_vacuous_exec_and_w46_free` covering same-cycle `LMUL = 2` (`uop_idx = 0, 1`) dispatch, distinct `mb_index` / shared `fs_idx` / `sib_dispatched == 2`, `MB_IDX_NONE` resolution on W2a, vacuous `vl == 0` `vrf_partial_write` + `ext_vec_resp` + W5 VLQ `committed` mark + `free_load_on_exec`, and W46 `fault_state_free`.

## Gate Results (`job-my5x3ap6-617b`)

- **Configuration:** `nova` branch `feat/lsqv2-vector-lsu-cutover`, `cosim=off`, `cargo test --locked` (debug) + `/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml` (`release`).
- **Tests:** 31/31 PASS across all 6 LSQv2 suites:
  - `tests/lsqv2_foundations.rs`: 14/14 PASS
  - `tests/lsqv2_integration.rs`: 3/3 PASS (including new S2 test)
  - `tests/lsqv2_ledgers.rs`: 5/5 PASS
  - `tests/lsqv2_pipelines.rs`: 3/3 PASS
  - `tests/lsqv2_queues.rs`: 3/3 PASS
  - `tests/lsqv2_store_vec.rs`: 3/3 PASS
- **Ratchet driver:** PASS (`release` profile, 0 errors).
- **Coverage caveat:** S2 verifies `VectorLsqCL`, `MergeBufferCL`, and `LsqV2ParentCL` inside the 13-component `LsqV2Subsystem`; non-vacuous cflow coalescing (`LoadUnitCL`/`StoreUnitCL`/`PSQ`) and live core cutover (`LsqV2CoreBridgeCL` + Sail `--cosim`) are covered by S3–S6.
