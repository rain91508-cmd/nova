---
kind: landing
date: 2026-12-27
topic: lsqv2-vector-lsu-cutover
queue-id: VL-03
blocks:
  - DecodeCL
  - RenameCL
  - DispatchCL
  - MemIQCL
  - IntIQCL
  - ReadOperandCL
  - LSQv2_VectorLSQ
supersedes: []
---

# Landing Record — LSQv2 Vector LSU Slice S1 (Decode, Dispatch & IQ Seams)

## Scope & Spec Sections Implemented

- **Queue item:** `VL-03` (Slice S1 of `docs/plans/2026-12-27-lsqv2-vector-lsu-cutover-plan.md`)
- **Branch:** `feat/lsqv2-vector-lsu-cutover` (base `784711d`)
- **Operative spec sections:**
  - `LSQv2_Block_Spec.md` §2.1 (`uopNum = (nf + 1) * chunks <= 8`, reject `> 8` as illegal), §3.5(a) (`VecLsqUop` dispatch hand-off payload, `nf = 0` non-segment vs `nf in 1..=7` segment, `fof` unit-stride load guard).
  - `LSQv2_VectorLSQ_SubBlock_Spec.md` §1.1, §2 (`Q-16(a)` whole-register/mask decode override, `VEC-1` `UNIT_STRIDE_WHOLE` `EEW = 64` load-only, `OPT-6` `UNIT_STRIDE` store `nsLsElem = ceil(VLENB/64) + 1`), §3.1 #1.

## Sites Changed

- `src/cl/types.rs`: Threaded `vec_uop: VecLsqUop` and `vec_uop_count: u8` through `DynInstDecodeRename`, `RenameInstRecord`, `InstSnapshot`, `LSQInsertLoadReq` (+ `sib_total`, `cluster_id`, `iq_local_id`), and `LSQInsertStoreReq` (+ `cluster_id`, `iq_local_id`); added `LSQ_INSERT_{LOAD,STORE}_REQ_EMPTY`; added `mb_index: Option<usize>` and `fs_idx: Option<usize>` to `IQDispatchReq`, `IQIssueReq`, and `FUOperandReq`.
- `src/cl/decode.rs`: Added `pure::vec_lsu_split_plan` and `pure::build_vec_lsq_uop` (delegating `ns_ls_elem` to `vector_lsq::pure::flow_num`), stamped `dr_inst.vec_uop` and `dr_inst.vec_uop_count`, and added indexed-segment `vs2` advancement by `chunk_idx` (`cur_split_mode == 11`).
- `src/cl/rename.rs`: Propagated `vec_uop` and `vec_uop_count` in `build_rename_record`.
- `src/cl/dispatch.rs`: Propagated `vec_uop` and `vec_uop_count` in `build_iq_req` and into `LSQInsertLoadReq` (`dest_vec_reg = dest_phys`, `sib_total = rec.vec_uop_count`, `cluster_id`) and `LSQInsertStoreReq`.
- `src/cl/mem_iq.rs`, `src/cl/int_iq.rs`, `src/cl/read_operand.rs`: Latched `mb_index` / `fs_idx` on `MemIQEntry` and forwarded them through `IQIssueReq` → `ReadOperandCL` → `FUOperandReq`.
- `tests/decode.rs`: Added `test_decode_vec_lsu_s1_split_plan_and_uop_contracts` verifying all vector LSU modes, `Q-16(a)`, `VEC-1`, `OPT-6`, `fof`, and `uopNum > 8` rejection against `vector_lsq::pure::validate_vec_uop`.
- `tests/mem_iq.rs`: Added `test_mem_iq_preserves_vec_mb_index_and_fs_idx_to_issue`.
- `tests/dispatch.rs`: Updated `MockLSQ` defaults to `LSQ_INSERT_{LOAD,STORE}_REQ_EMPTY`.

## Judgment Calls

- **`DispatchCL` `iq_local_id = 0` placeholder during S1:** `DispatchCL` currently calls `lsq_insert_load`/`lsq_insert_store` in Phase A before `iq_dispatch` assigns `local_indices` in Phase B. Echoing the real `{cluster_id, iq_local_id}` and `mb_index`/`fs_idx` back from LSQv2 W1 is deferred to S2/S4 where `LsqV2ParentCL` / `LsqV2CoreBridgeCL` W1 reservation is cut over.

## Gate Results (`job-my5qc66t-9a81`)

- **Configuration:** `nova` branch `feat/lsqv2-vector-lsu-cutover`, `cosim=off`, `cargo test --locked` (debug) + `/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml` (`release`).
- **Tests:** 25/25 PASS (`decode` 3/3, `rename` 2/2, `dispatch` 3/3, `mem_iq` 4/4, `int_iq` 4/4, `iq` 3/3, `iew` 1/1, `lsqv2_store_vec` 3/3, `lsqv2_integration` 2/2).
- **Ratchet driver:** PASS (0 errors).
- **Coverage caveat:** Live core vector execution through `LsqV2ParentCL` W1/W2a and Sail `--cosim` are not yet wired (covered by S2–S6).
