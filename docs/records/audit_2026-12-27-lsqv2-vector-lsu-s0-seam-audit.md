---
kind: audit
date: 2026-12-27
topic: lsqv2-vector-lsu-cutover
queue-id: s0-seam-audit
blocks:
  - LSQv2_VectorLSQ
  - LSQv2_MergeBuffer
  - LSQv2_LoadUnit
  - LSQv2_StoreUnit
  - LSQv2_PhysicalStoreQueue
  - LSQv2_LSQParentCL
  - LSQv2_CoreBridge
  - DecodeCL
  - DispatchCL
  - IQCL
  - IEWAdapterCL
  - FUPoolCL
  - CommitCL
  - L1DCacheCL
supersedes: []
---

# Audit Record — LSQv2 Vector LSU S0 Seam Audit & Cutover Progress

## Fixed Comparison Point

- **`nova` base commit:** `da697c975416429c3893ba181a115733e0f7ac3e` (`main`)
- **`pyo3-ci` reference:** `32e9e9e` (`main`, Run `52044012546` — 1,176/1,176 PASS across `riscv-tests` 481/481, `ACT4` 601/601, `benchmarks` 10/10, `random` 80/80 including `rand_vec` 12/12 + `aapg_rv64gc` 20/20, and `block` 4/4)
- **Operative spec set:** `docs/spec/block/LSQv2_VectorLSQ_SubBlock_Spec.md`, `LSQv2_MergeBuffer_SubBlock_Spec.md`, `LSQv2_LoadUnit_SubBlock_Spec.md`, `LSQv2_StoreUnit_SubBlock_Spec.md`, `LSQv2_PhysicalStoreQueue_SubBlock_Spec.md`, `LSQv2_LSQParentCL_SubBlock_Spec.md`, `LSQv2_Block_Spec.md`, `DTLBProbeCL_SubBlock_Spec.md`
- **Implementation plan:** `docs/plans/2026-12-27-lsqv2-vector-lsu-cutover-plan.md`

## S0 Seam Audit (Spec vs. Current `nova` Code)

| Seam / Spec Contract | Spec Home | Current `nova` State | Classification & Gap |
|---|---|---|---|
| `accept_vec_uop` + `validate_vec_uop` (`flow_num`, `nf=0` segment reject, `fof` unit-stride guard, `UNIT_STRIDE_WHOLE` `EEW=64`) | `LSQv2_VectorLSQ` §1.1, §2, §3.1 #1 | Implemented in `src/cl/lsq_v2/vector_lsq.rs` and bound in `parent.rs`. | **Unwired (S1):** `DispatchCL` routes vector LSU to `CLUSTER_MEM` without invoking `accept_vec_uop` reservation echo or threading `{cluster_id, iq_local_id}`. |
| `fs_idx` per-thread dispatch latch + `MergeBuffer` fault-record alloc at `uop_idx == 0` | `LSQv2_VectorLSQ` §2, §3.1 #2; `MergeBuffer` §1.1 | Implemented in `vector_lsq.rs` (`FsIdxLatch`) and `merge_buffer.rs` (`MbAllocSlotReq`). | **Unwired (S1/S2):** Not wired to `DispatchCL` / `ROB` sibling-0 echo or mismatch checks on live core execution. |
| W2 execute shape tuple (`uop_idx`, `field_idx`, `chunk_idx`, `ordered`, `idx_eew`) + Q-16(a) whole-reg/mask decode override | `LSQv2_VectorLSQ` §1.1, §2; `Block` §3.5(a) | `DecodeCL` has `state_split_*` FSM for `LMUL > 1` vector LSU; `fu_pool.rs` hardcodes `field: 0`, `elem_lo: 0`, `elem_hi: old_vl`. | **Partial (S1):** Missing `field_idx`/`chunk_idx`/`ordered`/`idx_eew` propagation and Q-16(a) override (`vl=VLMAX, vstart=0, mask=all-ones`). |
| `vec_exec_context` on W2a (parent-fired, chunk-sliced `vma_mask`, vacuous `vl==0` / `vstart==vl` completion) | `LSQv2_VectorLSQ` §1.2 (M17), §2 (R2); `MergeBuffer` §3.2 | Implemented in `merge_buffer.rs` (`vacuous_pending`) and bound in `parent.rs`. | **Bypassed (S2/S4):** Active core path in `core_adapter.rs` runs legacy element-by-element `vec_accum` loop instead of `LsqV2ParentCL` W2/W2a. |
| Cflow coalescing, `UNIT_STRIDE` store `ceil(VLENB/64)+1` credit arm, `nsLsElem - psLsElem` release, PSQ `elem -> cflow` map | `LSQv2_VectorLSQ` §2 (OPT-6), §3.3 #2; `StoreUnit`/`LoadUnit` §3.1a | Implemented in `load_unit.rs`, `store_unit.rs`, `psq.rs` (standalone tests pass). | **Bypassed (S3/S4):** `core_adapter.rs` drains elements 1-by-1 with un-translated `eff_addrs[k]` directly to `dcache_load_req`/`dcache_store_pa_req`. |
| `set_store_delivery_done(tid, uop_id)` (W19b, including coalesce-stage vacuous stores) | `LSQv2_VectorLSQ` §1.3, §3.3 #3 | Callee present in `vector_lsq.rs` and bound in `parent.rs`. | **Unwired (S3):** Not driving live core store IQ residence free edge. |
| DTLB / MMU translation + `fof` fault truncation | `DTLBProbeCL` §1–§3; `LoadUnit`/`StoreUnit` | Scalar loads/stores translate via `translate_req` with `xlate_epoch`; vector accesses bypass DTLB. | **Missing on active path (S4):** Virtual-memory vector loads/stores (Sv39/Sv48) and `vle*ff` `vl` truncation not wired. |
| Range squash `(tid, boundary_rob_idx, include_inst)` + `MemIQ` kill compensation | `LSQv2_VectorLSQ` §1.1 (W13), §3.5 | `CommitCL` has `state_active_squash_seqnum`; `core_adapter.rs` has `state_kill_rc` for scalar LQ/SC. | **Partial (S5):** Needs alignment across `VectorLSQ` `iq-idx` latches, `MergeBuffer`, and squashed/same-cycle-squashed vector loads. |

## Interim Working-Tree Experiments (Uncommitted, Not Pushed)

During baseline characterization of `tests/isa_vectors/vec_lsu.S` against upstream `sail_riscv_sim`, interim bridge edits were staged in the local working tree (on `main`, **not committed**, **not pushed**):

- `src/cl/fu_pool.rs`: populated `slot.vec_payload.active_mask` on `CatVecStore` (previously `0`, causing 0 vector store bytes to drain).
- `src/cl/lsq_v2/core_adapter.rs`: added `s.is_vec` overlap checks in `pure::store_overlaps_load`, SQ→LQ ordering for vector loads and scalar loads behind older vector stores, RAW violation checks on `pending_exec_vec_store`, `state_kill_rc` compensation on squashed vector loads, and `beat` packing in `s.is_vec` drain.

## Verification & Gate Results (`job-my5ozj5r-313d`)

- **Configuration:** `nova` working tree on top of `da697c9` (`release` binary `nova_run`, upstream `sail_riscv_sim`, `config/nova_rv64.sail.json`, `--max-cycles 200000`).
- **Standalone LSQv2 Block Suites (`cargo test --locked`):**
  - `tests/lsqv2_integration.rs`: **PASS** (2/2)
  - `tests/lsqv2_pipelines.rs`: **PASS** (3/3)
  - `tests/lsqv2_store_vec.rs`: **PASS** (3/3)
- **Cosim (`/workspace/vec_lsu_test/vec_lsu.elf`, Sail `--cosim`):** **FAIL (Mismatch)** at step 11 (`cyc=79..88`, `0x80002030..0x8000203f`): `store-stream` reports `nova=0x00` vs. `sail=0x4e/0x33/0x22/0x11...` (`mismatches=16`, `lanes=0`). *(Defect classification: model/bridge defect — `BareMetalAgentCL` / `drain_cl_store_events` vs. `StoreToDCacheReq` data path on vector stores needs inspection or replacement by the full LSQv2 cflow path.)*
- **Ratchet Rustc Driver (`/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml`):** **FAIL** (1 error) at `src/cl/lsq_v2/core_adapter.rs:1304` — unchecked plain-integer arithmetic `((elem_data >> (8 * b)) & 0xFF)` in `#[once] up_process` (must use `wrapping_*` or `Bits<N>`).
- **Coverage Caveat (per `impl-verify`):** The passing standalone `lsqv2_*` tests verify internal LSQv2 sub-blocks in isolation; they do **not** exercise live core vector load/store execution through `IEW`/`LsqV2ParentCL`, virtual-memory vector translation, or multi-field segment (`nf > 1`) / `fof` instructions.

## Todo Queue & Next Frontier

| Queue ID | Class | Item | Status |
|---|---|---|---|
| `VL-01` | B (Judgment) | Create integration branch `feat/lsqv2-vector-lsu-cutover` from clean `da697c9` (decide whether to drop or fix interim `core_adapter.rs` bridge edits). | **Open** |
| `VL-02` | B (Judgment) | Fix Ratchet driver unchecked-arithmetic error (`wrapping_mul`/`wrapping_shr`) if keeping `core_adapter.rs` bridge edits, and diagnose `vec_lsu.elf` step-11 `0x00` store-stream mismatch. | **Open** |
| `VL-03` | B (Judgment) | **Slice S1:** Wire `DecodeCL` / `DispatchCL` / `IQCL` / `IEW` for `accept_vec_uop`, `{cluster_id, iq_local_id}` echo, `fs_idx` latch, W2 shape tuple, and Q-16(a) decode override. | **Open (Frontier)** |
| `VL-04` | B (Judgment) | **Slice S2:** Wire `VectorLsqCL` + `MergeBufferCL` (`alloc_slot`, W2a `vec_exec_context`, chunk-sliced `vma_mask`, vacuous completion). | **Open (Frontier)** |
| `VL-05` | B (Judgment) | **Slice S3:** Wire `LoadUnitCL` + `StoreUnitCL` + `PhysicalStoreQueueCL` cflow coalescing, `OPT-6` credit bound, and W19b `set_store_delivery_done`. | **Open (Frontier)** |
| `VL-06` | B (Judgment) | **Slice S4–S5:** Cut over `LsqV2CoreBridgeCL` + `DTLBProbeCL` + `L1DCacheCL` + `CommitCL` range squash / `state_kill_rc` compensation; retire legacy element-by-element vector loop. | **Blocked on VL-03..VL-05** |
| `VL-07` | B (Judgment) | **Slice S6:** Verify `vec_lsu.S` Green in Sail `--cosim`, add RVV LSU cases to `pyo3-ci/scripts/gen_random_elfs.py` (`rand_vec`), run two-axis `impl-review`, and write final landing record. | **Blocked on VL-06** |

## State Summary

- **Landed & Committed (`main`):** `docs/plans/2026-12-27-lsqv2-vector-lsu-cutover-plan.md`, `docs/records/audit_2026-12-27-lsqv2-vector-lsu-s0-seam-audit.md`
- **Reverted (off-path legacy bridge experiments):** `src/cl/fu_pool.rs`, `src/cl/lsq_v2/core_adapter.rs` restored to `da697c9` before branching `feat/lsqv2-vector-lsu-cutover`.
- **Pushed:** Not pushed (local commit only).
