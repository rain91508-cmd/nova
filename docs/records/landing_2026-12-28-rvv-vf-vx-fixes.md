---
kind: landing
date: 2026-12-28
topic: sail-isa-integration
queue-id: none
blocks: [SailPhasedISA, SoftFloatRuntime]
supersedes: []
---

# RVV ISA fixes: vfmv.f.s mstatus.FS dirty, vfncvt.rod.f.f.w ROD rounding, and .vi shift uimm5 zero-extension

Status: **landed.** Baseline `7fa5f38`.

Owner direction, 2026-12-28: resolve Option A (remaining 8 `Vf*` and `Vx*` ACT4 failures: `vfmv.f.s` `mstatus.FS` dirty update, `vfncvt.rod.f.f.w` round-to-odd, and `Vx64` `.vi` shifts) and record the landing per `hw-dev` skills.

## Defect classification

Model defects in the Sail phased layer (`sail/model/phased/phased.sail`, `sail/model/phased/phased_decode.sail`) and SoftFloat runtime (`src/isa/runtime.rs`):

1. **`vfmv.f.s` missing `mstatus.FS` dirty update (`Vf32-vfmv.f.s`, `Vf64-vfmv.f.s`):** `compute_vec_extract` called `dirty_vs_state(ctx)` (`VS = 0b11`) but left `mstatus.FS` unchanged when writing floating-point destination `f[rd]`, causing `mstatus` / `sstatus` mismatches against upstream Sail when `FS` started Clean (`0b10`).
2. **`vfncvt.rod.f.f.w` missing `rm == 6` (`softfloat_round_odd`) (`Vf32-vfncvt.rod.f.f.w`):** `vec_fp_cvt_narrow_elem` passes `ff_rm = 0b110` (`6`, Berkeley SoftFloat's `softfloat_round_odd`), which fell through to the `RNE` fallback in `src/isa/runtime.rs` (`fp_round_inc` and `fp_round_pack` overflow), producing `+inf` (`0x7f80_0000`) instead of `FLT_MAX` (`0x7f7f_ffff`) and failing to jam inexact LSBs to `1`.
3. **`Vx64` `.vi` shifts sign-extending `uimm5` (`Vx64-{vsll,vsrl,vsra,vssrl,vssra}.vi`):** `VITYPE` in `phased_decode.sail` applied `sign_extend(simm)` to all `VITYPE` ops instead of `zero_extend(simm)` for the 5 shift instructions (`VI_VSLL`, `VI_VSRL`, `VI_VSRA`, `VI_VSSRL`, `VI_VSSRA`). At `SEW = 64`, `uimm5 >= 16` sign-extended bit 5 to `1`, shifting by `48..63` instead of `16..31`.

## Sites changed

* `sail/model/phased/phased.sail`:
  * In `compute_vec_extract` (`TagVfmvFs`), set `mstatus[14..13] = 0b11` (`FS = Dirty`) and `mstatus[63] = 1` (`SD = 1`) on the returned `delta`.
* `sail/model/phased/phased_decode.sail`:
  * In `VITYPE`, select `zero_extend(simm)` for `VI_VSLL`, `VI_VSRL`, `VI_VSRA`, `VI_VSSRL`, `VI_VSSRA` and retain `sign_extend(simm)` for all other `VITYPE` ops.
* `src/isa/gen/phased.rs`:
  * Regenerated from Sail (`nova_rv64_v128_e64.json` + `sail_rust.cmxs`).
* `src/isa/runtime.rs`:
  * In `fp_round_inc`, handle `rm == 6` (`!kept_odd && class != 0`, round-to-odd / JAM).
  * In `fp_round_pack` overflow handling, treat `rm == 6` alongside `rm == 1` (`to_inf = false`, clamping to `max_finite`).
* `tests/isa_vector.rs`:
  * Added 3 mechanical regression tests: `vec_vfmv_fs_dirties_mstatus_fs`, `vec_vfncvt_rod_f_f_w_rounds_odd_and_clamps_overflow`, and `vec_vi_shifts_zero_extend_uimm5_for_sew64`.

## Verification

* **Unit tests (Nova ISA, release, cosim off):**
  * `cargo test --release --locked --test isa_vector` — **18 passed, 0 failed** (including all 3 new regression tests).
* **Sail `--cosim` (`nova_run --release`, `sail_riscv_sim` 0.16, `config/nova_rv64.sail.json`, `--max-cycles 1500000`, cosim on):**
  * `Vf32-vfmv.f.s-00.elf` — **PASS Green** (`commits=15087, mismatches=0, exit=Some(1)`).
  * `Vf32-vfncvt.rod.f.f.w-00.elf` — **PASS Green** (`commits=20271, mismatches=0, exit=Some(1)`).
* **Ratchet compiler check:** `/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml` — **PASS** (`exit 0`).
* **Record index gate:** `python3 tools/record_index.py` — **PASS** (`exit 0`).
* **Not yet run locally:** `Vf64-vfmv.f.s-00.elf` and `Vx64-{vsll,vsrl,vsra,vssrl,vssra}.vi-00.elf` (not present in local `elfs/rv64i/`, covered by unit tests locally and deferred to GitHub Actions `nova-ci.yaml` after push).
