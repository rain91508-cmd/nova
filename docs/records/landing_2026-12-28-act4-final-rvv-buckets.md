---
kind: landing
date: 2026-12-28
topic: lsqv2-vector-lsu-cutover
queue-id: none
blocks: [SailPhasedISA, DecodeCL, LSQv2_StoreUnit, LSQv2_LSQParentCL]
supersedes: []
---

# RVV ACT4 final 3 buckets: StoreUnit VStd squash reclamation, >8 indexed segment uops, and in-place slide1down

Status: **landed.** Baseline `06d36b4`.

Owner direction, 2026-12-28: resolve the final 237 ACT4 failures from CI run `52292242984` across Bucket A (`StoreUnit: VStd table overflow`, 182 ELFs), Bucket B (indexed segment loads with `idx_eew > sew` and `fields * chunks > 8`, 51 ELFs), and Bucket C (in-place `vslide1down`/`vfslide1down`, 4 ELFs), and record the landing per `hw-dev` skills.

## Defect classification

Model defects across three layers:

1. **Bucket A — `StoreUnitCL` `vstd[]` entry leak on speculative squash (182 ELFs):** `StoreUnitCL::commit_state` cleared `self.vec_active` on `pending_squash`, but never reclaimed `self.vstd[]` entries (nor cleared squashed `sta_s0`/`sta_s1` latches or same-cycle `pending_sta_vec`/`pending_std`). Squashed vector stores never reached `is_last_cflow` leaving `sta_s1`, leaking 1 of 8 `VSTD_CAP` slots per squashed store until `StoreUnit: VStd table overflow` panicked.
2. **Bucket B — `DecodeCL::vec_lsu_split_plan` rejecting legal `fields * chunks > 8` indexed segment ops (51 ELFs):** `vec_lsu_split_plan` checked `uop_count = fields * chunks > 8` instead of the RVV 1.0 architectural bound `fields * data_regs <= 8` (`nf * LMUL <= 8` for indexed, `nf * EMUL <= 8` for non-indexed), wrongly marking legal `idx_eew > sew` segment loads/stores (e.g., `vloxseg8ei64.v` at `SEW = 32, LMUL = 1` -> `8 * 1 = 8` data regs, `16` uops) illegal.
3. **Bucket C — In-place `vslide1down` / `vfslide1down` (`vd == vs2`, `LMUL > 1`) clobbering `vs2[d]` before read (4 ELFs):** In `vec_run_slide_perm` (`is_sdn`, `is_s1dn`) and `TagVfslide1downVf`, writing the scalar/zero tail element on `s == 0` overwrote `vd[d][last_lane]` on uop `(d, 0)` before uop `(d, d)` read `vs2[d][last_lane]` when `vd == vs2` and `d >= 1`.

## Sites changed

* `src/cl/lsq_v2/store_unit.rs` & `src/cl/lsq_v2/parent.rs`:
  * Added `vsq_snap_pos: u64` to `StoreSquashReq` (wired from `sq.vsq_snap_pos` in `LsqV2ParentCL`).
  * On `pending_squash` in `StoreUnitCL::commit_state`, reclaim `self.vstd[i]` with `vsq_pos >= vsq_snap_pos`, clear matching `sta_s0`/`sta_s1` latches and `vec_active`, and drop same-cycle squashed `pending_sta_vec` / `pending_std`.
* `src/cl/decode.rs`:
  * In `vec_lsu_split_plan`, enforce `fields * data_regs <= 8` for architectural legality and allow `uop_count = fields * chunks <= 64` for indexed `idx_eew > sew` sub-uop cracking.
* `sail/model/phased/phased.sail` & `src/isa/gen/phased.rs`:
  * Changed `else if s == 0` to `else if s == regs - 1` for `is_sdn`, `is_s1dn`, and `TagVfslide1downVf`, and regenerated `src/isa/gen/phased.rs`.
* `tests/isa_vector.rs` & `tests/lsqv2_store_vec.rs`:
  * Added `vec_slide1down_in_place_lmul2_preserves_shifted_lanes` (Bucket C) and `store_unit_squash_reclaims_vstd_and_decode_allows_gt8_indexed_seg_uops` (Buckets A & B).

## Verification

* **Unit tests (Nova CL & ISA, release, cosim off):**
  * `cargo test --release --locked --test isa_vector` — **19 passed, 0 failed** (including `vec_slide1down_in_place_lmul2_preserves_shifted_lanes`).
  * `cargo test --release --locked --test lsqv2_foundations --test lsqv2_queues --test lsqv2_ledgers --test lsqv2_store_vec --test lsqv2_pipelines --test lsqv2_integration` — **35 passed, 0 failed** (including `store_unit_squash_reclaims_vstd_and_decode_allows_gt8_indexed_seg_uops`).
* **Sail `--cosim` (`nova_run --release`, `sail_riscv_sim` 0.16, `config/nova_rv64.sail.json`, `--max-cycles 1500000`, cosim on):**
  * `Vls64-vsseg4e32.v-00.elf` — **PASS Green** (`commits=18625, mismatches=0, exit=Some(1)`).
  * `Vls64-vssseg4e32.v-00.elf` — **PASS Green** (`commits=20286, mismatches=0, exit=Some(1)`).
* **Ratchet compiler check:** `/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml` — **PASS** (`exit 0`).
* **Record index gate:** `python3 tools/record_index.py` — **PASS** (`exit 0`).
* **Not yet run locally:** Full 2,839-ELF ACT4 suite across `Vf64`, `Vx{8,32,64}`, and `Vls{8,16,32}` (ELFs not present locally; deferred to GitHub Actions `nova-ci.yaml` after push).
