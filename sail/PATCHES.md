# Sail model vendoring and prune record

## Provenance

- Upstream: riscv/sail-riscv, pinned commit
  `63268e3e764eba0fb5b2ae508a1ef15f25d35b33`
  ("Always report software-check exceptions in `xtval`").
- Vendored verbatim (BSD-2-Clause, see `LICENCE`; per-file headers kept):
  `model/` (Sail sources + `riscv.sail_project`), `c_emulator/`, `cmake/`,
  `dependencies/` (third-party, own licences), `sail_runtime/`, `config/`
  (upstream config templates), top-level `CMakeLists.txt`,
  `build_simulator.sh`. This directory is a mini upstream root and builds
  standalone with CMake given Sail 0.20.3 and Z3 on `PATH`.
- Not vendored: `test/`, `doc/`, `os-boot/`, `lean_emulator/`,
  `handwritten_support/`, formal-backend build rules' inputs. The vendored
  `CMakeLists.txt` therefore drops the `lean_emulator`, `test`, and
  `handwritten_support` subdirectories and the `check` target that depended
  on them (local build glue, not model semantics).
- Nova-authored files in this directory (`config/nova_rv64_v128_e64.json`,
  `config/schema.json` is Sail-generated, `difftest/`, this file) carry no
  licence claim: Nova's licence is UNCHOSEN. Upstream files remain BSD-2.

## Configuration (specialization, not a model edit)

`config/nova_rv64_v128_e64.json` derives from upstream
`rv64d_v128_e64.json`: RV64, VLEN=128, ELEN=64, M/A/F/D/C/B/V/S/U/H plus
the Z* extensions in its ISA string. The following are turned OFF in
config (validated by the upstream emulator's config validation):

Sdtrig, vector crypto (Zvbb/Zvbc/Zvkg/Zvkned/Zvknha/Zvknhb/Zvksed/Zvksh/
Zvkt), Zicfilp, Zicfiss, Smstateen, Ssstateen, Zfbfmin, Zvfbfmin,
Zvfbfwma, Zvabd, Smcsrind, Sscsrind, Ssnpm, Smnpm, Smmpm, Zilx, Zawrs,
Zibi, Zihintntl, Zihintpause, Smcdeleg, Sstc, Sscofpmf, Smcntrpmf,
Ssqosid, Zicntr, Zihpm — plus config dependents the validator forced off:
Shlcofideleg (requires Sscofpmf), Ssccfg (requires Smcdeleg), Sha
(requires Ssstateen).

## Physical prune (module selection + deletion)

Removed from `model/riscv.sail_project` and deleted from the tree
(leaf instruction modules; no other module references their definitions;
config schema in `core/extensions.sail` still names them, so the config
file format is unchanged):

| Deleted | Lines | Class |
|---|---:|---|
| extensions/vector_crypto | 2050 | local (see fringe note) |
| extensions/bfloat16 | 326 | local |
| extensions/Zvabd | 282 | local |
| extensions/Smcdeleg | 121 | local |
| extensions/Zihpm | 78 | local |
| extensions/Sscofpmf | 76 | local |
| extensions/Zilx | 62 | local |
| extensions/Sstc | 61 | local |
| extensions/Zihintntl | 60 | local |
| extensions/Zibi | 55 | local |
| extensions/Zawrs | 41 | local |
| extensions/Ssqosid | 38 | local |
| extensions/rmem | 32 | local (RMEM variable was already false) |
| extensions/Zicntr | 30 | local |
| extensions/Zihintpause | 21 | local |
| extensions/I/jalr_rmem.sail | 18 | local (RMEM-only JALR variant; project conditional collapsed to jalr_seq) |

Total deleted: 31 files, 3351 lines. One Nova-authored file added back:
`model/core/pruned_extension_stubs.sail` (currentlyEnabled clauses for the
24 deleted extensions, upstream expressions verbatim, plus the Ssqosid
config-field declarations so the config schema matches upstream except
two source-location descriptions, and the 99 csr_name_map clauses so
trace disassembly of deleted-module CSRs matches upstream config-off). Kept core/sys code queries currentlyEnabled() for deleted
extensions (e.g. counters/interrupt_regs for Sscofpmf, sys_regs for
Smcdeleg/Ssccfg, FD for Zfbfmin); without the stubs the scattered
function is non-exhaustive and those queries fail at runtime. Model:
186 files / 39334 lines vendored -> 156 files / 36128 lines pruned
(including stubs).

Fringe note: `vclmul`/`vclmulh` (Zvbc), `vandn`/`vwsll` (Zvbb) exist
only in `extensions/vector_crypto` (checked against `extensions/V/`:
absent). Deleting vector_crypto removes their decode entirely; with the
Nova config they trap as illegal, matching upstream config-off behavior
(verified in difftest). If a future Nova target needs them, restore
`zvbb_insts.sail`/`zvbc_insts.sail` from the pin — do not reimplement.

## Kept but config-off (woven in; deletion is a refactor, not a prune)

These drop-list extensions are referenced from core/sys/postlude and
cannot be removed by module selection alone. They stay in the tree,
disabled by the Nova config. Reference counts are textual mentions
outside their own directory (indicative, includes config-schema names):

| Kept config-off | Lines | Woven into |
|---|---:|---|
| extensions/Sdtrig | 2600 | sys, postlude/step, vmem, A/V/Zicbo* instruction modules (trigger checks on memory ops) |
| extensions/cfi | 491 | core/sys_regs, sys, postlude, I (LPAD/SSP state) |
| extensions/Stateen | 431 | FD_core, Csrind, sys_control, platform_config |
| extensions/Csrind | 193 | core (csr_begin, xlen), postlude/csr_end |
| extensions/pointer_masking | 115 | core, sys/vmem, H, postlude |
| extensions/Smcntrpmf | 56 | sys, postlude (required modules) |

Removing any of these is a pillar-1 refactor: stub/replace the woven
call sites, then re-run the pillar-1a differential below. Sdtrig is the
big one (2600 lines, ~300 external mentions).

## Emulator-only parts (not model semantics)

`c_emulator/`, `cmake/`, `dependencies/`, `sail_runtime/`,
`model/CMakeLists.txt`, `config/CMakeLists.txt` + templates,
`model/main/` (62 lines, interpreter entry), `model/unit_tests/`
(24 lines), `model/postlude/device_tree.sail`, RVFI files in
`model/core/` (rvfi_dii*.sail), `core/callbacks.sail`,
`sys/callbacks.sail`, `sys/simple_interrupt_generator*.sail`,
`sys/platform.sail`, CLINT/HTIF platform behavior in `sys/`+`postlude/`.
Kept so the C emulator builds and runs for the differential gate;
a phased Nova backend should not depend on them.

## Verification (pillar 1a)

Reference: the ORIGINAL upstream sail-riscv @63268e3e C emulator
(unrefactored), run with the same Nova config. The pruned emulator is
built from this directory. `difftest/` holds the hand-assembled
directed + seeded-random programs and the runner; traces
(instr/arch-regs/CSR/mem/exception) and exit status must match exactly.
Results are recorded in the P0 report; re-run after any prune/refactor.

## P1 phased layer (additive; execute clauses untouched)

- `model/phased/phased.sail` + `model/phased/phased_decode.sail`,
  wired as the `phased` module in `model/riscv.sail_project`
  (`after postlude`, requires prelude/core/extensions/sys/postlude).
  No upstream file is modified.
- Compute: nine categories (INT_ALU_RR 98, INT_ALU_RI 47,
  LUI_AUIPC 4, INT_ALU_CM_MV 1, BRANCH 8, JUMP_JAL 2, JUMP_JALR 3,
  JUMP_CJ 2, JUMP_CJR 1 = 166 classes). 164 arms implemented from the
  execute-clause semantics; `cm.jt`/`cm.jalt` return
  `Fault::Uncovered` (Zcmt is absent from this Sail model).
  Operand/result shapes mirror the pyisa phase dataclasses plus
  documented additions: `word` (encoding word; aes32/sm4 `bs` and
  reserved-encoding checks read word fields) and `zca_enabled` on
  control categories (jump alignment fault). Reserved encodings
  (c.addi16sp/c.addi4spn/c.lui imm=0, c.addiw/c.jr rs1=x0) fault
  `IllegalInst`. Each compute function carries
  `$[nova {"category" = ..., "classes" = N}]` metadata.
- Decode: `decode_snapshot(word, rv_type, enable_zcd, enables)`
  reuses the model's own `encdec`/`encdec_compressed` mappings
  backwards; no encoding patterns are duplicated. The Rust backend
  primitive-cuts `currentlyEnabled`/`hartSupports`/`misa`/`xlen`/
  `get_sew` and friends to fields of the explicit `Enables`
  snapshot, threading it through the realised mapping functions.
  Admitted constructors map to `Decoded` (tag/category/regs/imm);
  other legal constructors are `DecodeNonAdmitted`, mapping
  fallbacks are `DecodeIllegal`. `nova_enables(rv_type, enable_zcd)`
  builds the snapshot for the Nova config; `decode` is the
  three-argument wrapper. Known snapshot restrictions:
  `validDoubleRegs` is cut to `!(zdinx && xlen == 32)` (Zdinx is off
  in the Nova config; the RV32 odd-register check is not
  represented), `sew` defaults to 64 (ELEN), and extension guards
  outside the named `Enables` fields read the `other` field.
- Backend: `tools/sail-rust/` (Sail plugin, regen + byte-identity
  check scripts). Generated Rust is checked in under `src/isa/gen/`
  inside a `#[ratchet::cl_pure]` module; outcome unions lower to
  `Result<T, Fault>`, unsupported constructs are lint errors, never
  silent skips.
- Verification: full-project typecheck; pillar-1b phased compute vs
  original Sail execute outcomes (3,883 agree + 15 agree-trap +
  48 not-drivable-uncovered + 38 RV32-classified of 3,984, zero
  genuine mismatches); decode differential vs pyisa vectors with
  zero genuine mismatches (divergences classified as
  enables/guard/pyisa-mask); regen byte-identical; cargo test and
  the Ratchet driver pass on the generated code.
