---
kind: landing
date: 2026-12-28
topic: lsqv2-vector-lsu-cutover
queue-id: none
blocks: [DecodeCL, FUPoolCL, LSQv2_VectorLSQ, LSQv2_LoadUnit, LSQv2_MergeBuffer, LSQv2_LSQParentCL]
supersedes: []
---

# LSQv2 vector LSU: EEW != SEW data-path sizing and indexed idx_EEW != SEW splitting

Status: **landed, uncommitted.** Baseline `77a69f6`.

Owner direction, 2026-12-28: fix RV64GCV ACT4 Bucket 4 (`Vls` `EEW != SEW` and indexed `idx_EEW != SEW`) regressions in LSQv2 and record the landing per `hw-dev` skills.

## Defect classification

Model defects in the LSQv2 vector datapath and `DecodeCL` indexed splitting (two root causes):

1. **Data-width mismatch (`EEW != SEW` unit-stride / strided / segment):** `DecodeCL::build_vec_lsq_uop` populated `uop.eew` with the architectural data element width (`enc_eew` for unit-stride/strided, `sew` for indexed), but downstream LSQv2/FU blocks still sized chunk element counts and destination byte lanes by `sew` (or `max(eew, sew)`). Under `vle32.v` at `SEW = 64, vl = 1`, `LoadUnitCL` delivered 4 bytes (`0x000F`) while `MergeBufferCL` waited indefinitely for 8 bytes (`0x00FF`), deadlocking the pipeline.
2. **Indexed register splitting and lane mapping (`idx_EEW != SEW`):** Under `vluxei32.v` at `SEW = 64, LMUL = 2` (`EMUL_idx = 1`), `DecodeCL` stepped `vs2` by `k % chunks` (reading uninitialized `v27` on uop 1 instead of staying on `v26`), and `VectorLSQ::compute_flow_vaddr` always read local index lane `e` instead of offsetting by `chunk_base % (VLEN / idx_eew)`. Conversely, when `idx_EEW > SEW` (`EMUL_idx > LMUL`), one destination/store-data register requires multiple index registers and sub-register lane offsets (`local_e_base`).

## Sites changed

* `src/cl/lsq_v2/vector_lsq.rs`:
  * Changed `flow_num` and `elem_flow_count` to derive per-chunk flow count from `eew` (`VLEN / eew`) rather than `max(eew, sew)`.
  * Added `elem_flow_count_with_idx` and `flow_num_with_idx` (`VLEN / max(eew, idx_eew)` for indexed modes) and updated `validate_vec_uop` to check `flow_num_with_idx`.
  * Updated `compute_flow_vaddr` to compute `chunk_base = chunk_idx * fcnt` and `idx_lane = (chunk_base % (VLEN / idx_eew)) + e` for `VEC_MODE_INDEXED` and `VEC_MODE_SEGMENT_INDEXED`.
* `src/cl/lsq_v2/load_unit.rs`:
  * Updated `coalesce_vec_flows` (shared by `LoadUnitCL` and `StoreUnitCL`) to use `elem_flow_count_with_idx`, `eew_bytes`, `local_e_base` (for indexed `idx_eew > eew` sub-uops), and `reg_byte = local_e * eew_bytes + b`.
* `src/cl/lsq_v2/merge_buffer.rs` & `src/cl/lsq_v2/parent.rs`:
  * Added `idx_eew: u8` to `MbSlot` and `MbAllocSlotReq` (wired from `stamped_uop.idx_eew` in `LsqV2ParentCL`).
  * Added `pure::slot_flow_geom` and switched `participation_mask`, `elem_valid_from_bytes`, `chunk_first_active_elem`, vacuous/below-`vstart` completion, beat arrival, and tail-truncation alias detection from `slot.sew` to `slot.eew` + `slot_flow_geom`.
* `src/cl/fu_pool.rs`:
  * Switched `slice_vma_mask` width in `CatVecLoad` and `CatVecStore` from `inst.vec_uop.sew` to `max(inst.vec_uop.eew, inst.vec_uop.idx_eew)`.
* `src/cl/decode.rs`:
  * Updated `vec_lsu_split_plan` to size indexed `chunks` by `max(lmul_pow, emul_pow)`.
  * Updated `build_vec_lsq_uop` to call `flow_num_with_idx`.
  * Updated `cur_split_mode == 11` (indexed) source/dest register offset arithmetic to share `vs2` when `idx_eew < eew` and share `vd`/`vs3` across sub-uops when `idx_eew > eew`.
* `tests/lsqv2_store_vec.rs`:
  * Updated `flow_num(VEC_MODE_STRIDED, 16, 32, false)` expectation from `4` to `8`, added `idx_eew: 0` to `MbAllocSlotReq`, and added mechanical regression test `lsqv2_eew_ne_sew_and_indexed_sub_uop_geometry`.

## Judgment calls

* **Indexed `idx_eew > eew` sub-uop cracking in `DecodeCL` (`src/cl/decode.rs`):** Rather than widening `LoadUnitCL` / `StoreUnitCL` to read multiple index registers per uop, indexed ops with `idx_eew > eew` emit `chunks = idx_regs` uops targeting the same `vd`/`vs3` register with `local_e_base = chunk_base % (VLEN / eew)`, relying on existing `old_vd` chaining and `MergeBufferCL` byte-mask accumulation. Zero new PRF read ports or LSQ queue entries.

## Verification

* **Unit tests (Nova CL, release, cosim off):**
  * `cargo test --release --locked --test lsqv2_foundations --test lsqv2_queues --test lsqv2_ledgers --test lsqv2_store_vec --test lsqv2_pipelines --test lsqv2_integration` — **33 passed, 0 failed** (including new `lsqv2_eew_ne_sew_and_indexed_sub_uop_geometry`).
* **Sail `--cosim` (`nova_run --release`, `sail_riscv_sim` 0.16, `config/nova_rv64.sail.json`, `--max-cycles 1500000`, cosim on):**
  * 16/16 representative `Vls64` `EEW != SEW` ACT4 ELFs **PASS Green (0 mismatches, `exit=Some(1)`)**:
    * Non-segment: `Vls64-vle32.v-00`, `Vls64-vle16ff.v-00`, `Vls64-vlse16.v-00`, `Vls64-vse8.v-00`, `Vls64-vsse32.v-00`, `Vls64-vluxei32.v-00`, `Vls64-vloxei16.v-00`, `Vls64-vsuxei32.v-00`, `Vls64-vsoxei16.v-00`.
    * Segment: `Vls64-vlseg2e32.v-00`, `Vls64-vlsseg2e16.v-00`, `Vls64-vluxseg2ei32.v-00`, `Vls64-vsseg2e32.v-00`, `Vls64-vssseg2e16.v-00`, `Vls64-vsuxseg2ei32.v-00`, `Vls64-vsoxseg2ei16.v-00`.
* **Ratchet compiler check:** `/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml` — **PASS** (`exit 0`).
* **Record index gate:** `python3 tools/record_index.py` — **PASS** (`exit 0`).
* **Not yet run locally:** Full 2,839-ELF ACT4 suite across `Vls8`/`Vls16`/`Vls32`/`Vls64` (deferred to GitHub Actions `nova-ci.yaml` after commit/push). Also `Vls64-vssseg2e64.v-00` (`EEW == SEW` strided segment store) remains a separate Bucket 5 item.
