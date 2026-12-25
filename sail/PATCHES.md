# Sail model vendoring and prune record

## Provenance

- Upstream: riscv/sail-riscv, pinned commit
  `63268e3e764eba0fb5b2ae508a1ef15f25d35b33`
  ("Always report software-check exceptions in `xtval`").
- Vendored from upstream (BSD-2-Clause, see `LICENCE`; per-file headers
  kept): `model/` (Sail sources + `riscv.sail_project`), `c_emulator/`,
  `cmake/`, `dependencies/` (third-party, own licences), `sail_runtime/`,
  `config/` (upstream config templates), top-level `CMakeLists.txt`,
  `build_simulator.sh`, `LICENCE`. This directory is a mini upstream root
  and builds standalone with CMake given Sail 0.20.3 and Z3 on `PATH`.
  Of the 238 files present in both trees, 235 are byte-identical to the
  pin; the only modified common files are `CMakeLists.txt`,
  `model/CMakeLists.txt`, and `model/riscv.sail_project` (below).
- Not vendored (138 upstream files): `test/` (59), `handwritten_support/`
  (28), `doc/` (13), `.github/` (9), `os-boot/` (9), `lean_emulator/` (8),
  and 12 top-level files (`.clang-format`, `.clang-tidy`, `.codespellrc`,
  `.gitignore`, `.markdown-link-check.config`, `.pre-commit-config.yaml`,
  `CODE_STYLE.md`, `CONTRIBUTING.md`, `README.md`, `codspeed.yml`,
  `rocq-sail-riscv.cmake`, `rocq-sail-riscv.opam.in`). The vendored
  `CMakeLists.txt` therefore drops the `lean_emulator`, `test`, and
  `handwritten_support` subdirectories, the `check` target that depended
  on them, and the `cmake/packaging.cmake` include; `model/CMakeLists.txt`
  wraps the formal-backend targets in `if(FALSE)` (their
  `handwritten_support/` inputs are not vendored). Local build glue, not
  model semantics.
- Added files (10; Nova-authored unless noted, under Nova's BSD-2-Clause
  licence, repo-root LICENSE, matching upstream): this file,
  `config/nova_rv64_v128_e64.json`, `config/schema.json` (Sail-generated),
  `difftest/` (`README.md`, `README_fp_p3.md`, `gen.py`, `run.sh`),
  `model/core/pruned_extension_stubs.sail`, and the phased layer
  `model/phased/phased.sail` + `model/phased/phased_decode.sail`.

Inventory audit 2026-12-22 against the pin above (file-list and
content-hash diff of this tree vs upstream @63268e3e): 248 files here,
407 upstream; 235 byte-identical, 3 modified, 10 added, 31 model files
deleted by the prune below, 138 upstream files not vendored. Re-run the
audit after fringe (P5) additions land; fringe entries append to the
sections below rather than rewriting this baseline.

## Configuration (specialization, not a model edit)

`config/nova_rv64_v128_e64.json` derives from upstream
`rv64d_v128_e64.json`: RV64, VLEN=128, ELEN=64, M/A/F/D/C/B/V/S/U/H plus
the Z* extensions in its ISA string. The following are turned OFF in
config (validated by the upstream emulator's config validation):

Sdtrig, vector crypto except the P5 Zvbb/Zvbc partial restore below
(Zvkb/Zvkg/Zvkned/Zvknha/Zvknhb/Zvksed/Zvksh/Zvkt stay off; Zvkb is
currentlyEnabled through Zvbb although config-off), Zicfilp, Zicfiss,
Smstateen, Ssstateen, Zfbfmin, Zvfbfmin,
Zvfbfwma, Zvabd, Smcsrind, Sscsrind, Ssnpm, Smnpm, Smmpm, Zilx, Zawrs,
Zibi, Zihintntl, Zihintpause, Smcdeleg, Sstc, Sscofpmf, Smcntrpmf,
Ssqosid, Zicntr, Zihpm — plus config dependents the validator forced off:
Shlcofideleg (requires Sscofpmf), Ssccfg (requires Smcdeleg), Sha
(requires Ssstateen). P2 additionally turns OFF Zabha, Zacas and Ziccamoc (the config
validator requires Zacas for Ziccamoc) to
match the 919-class pyisa universe: `amo.b`/`amo.h`/`amocas.*` are
then illegal in both the phased layer and the original model under
this config (decode differential covers the encodings).

The drop-list above is not the exhaustive `supported: false` set: the
config also sets Zmmul, Zaamo, Zalrsc, Zba, Zbb, Zbs, Zfinx, Zdinx,
Zhinx, Zhinxmin, Zcf, Smdbltrp, Ssdbltrp, Sv32, and the Sdtrig
`tcontrol` subfield false. Several are subsumed by a parent extension
(Zaamo/Zalrsc/Zba are currentlyEnabled through A/B while config-off;
see the P2 section) or inapplicable at RV64; no module is deleted for
any of them.

## Physical prune (module selection + deletion)

Removed from `model/riscv.sail_project` and deleted from the tree
(leaf instruction modules; no other module references their definitions;
config schema in `core/extensions.sail` still names them, so the config
file format is unchanged):

| Deleted | Lines | Class |
|---|---:|---|
| extensions/vector_crypto | 2050 | local (see fringe note; P5 partially restored, below) |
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
function is non-exhaustive and those queries fail at runtime.
Model (.sail files only): 186 files / 39,334 lines upstream -> 156
files / 36,128 lines after the prune including stubs; with the
phased layer (2 files / 3,710 lines) the current tree is 158 .sail
files / 39,838 lines.

Fringe note: `vclmul`/`vclmulh` (Zvbc), `vandn`/`vwsll` (Zvbb) exist
only in `extensions/vector_crypto` (checked against `extensions/V/`:
absent). P5 restored exactly `vandn.vv/vx`, `vwsll.vv/vx/vi`,
`vclmul.vv/vx` and `vclmulh.vv/vx` from the pin (see the P5 section at the
end); every other vector_crypto constructor stays deleted and decodes
illegal. Restoring more is the same operation — extract the
constructors verbatim from the pin, do not reimplement.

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
  No upstream .sail file is modified; the only upstream-file edit is
  the `riscv.sail_project` wiring (module entries above).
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

## P2 phased layer (LSU/AMO/LR-SC/CSR/SYSTEM; additive)

- Admitted: ten categories, 103 classes (LSU_INT_LOAD 26,
  LSU_INT_STORE 18, LSU_FLOAT_LOAD 7, LSU_FLOAT_STORE 7,
  LSU_ATOMIC 18, LSU_LR_SC 4, CSR 6, SYSTEM_FENCE 1,
  SYSTEM_FENCE_I 1, SYSTEM_PRIV 15). 98 admissible; Uncovered:
  `mnret` (absent from Sail; exact-word decode `0x70200073` to the
  tag, compute returns `Fault::Uncovered`) and the four Zcf RV32 FP
  forms `c.flw`/`c.flwsp`/`c.fsw`/`c.fswsp` (decode tags them under
  RV32+zcd via the `cur.zcf` selector; compute returns Uncovered).
  `sinval.vma` is pyisa `sinval_vvma`; `hinval.gvma`/`hinval.vvma`
  take Sail semantics (pyisa stubs them; ledgered divergence).
- Two-phase memory: `compute_lsu_*` returns a typed effect
  (`LoadRequest`/`StoreWrite`/`AmoEffect`/`LrScEffect`) after
  encoding/enables/EA/size/signed/aq-rl/cbo/prefetch/force-virt/
  effective-privilege (MPRV/MPV/SPVP) and FS/HU/virtual gates;
  `load_result` (extend + FP NaN-box) and `amo_result` (width-exact
  signed compares) own completion semantics. Phased does not fault
  load/store/AMO misalignment (`misaligned` flag only; MMU/PMA
  decides), generates no translation/PMP/page faults (the MMU
  produces those `Fault` variants; `fault_cause` maps causes), and
  does not decide reservation/SC success/AMO atomicity (LSQ/cache),
  fence/TLB execution (CL; sfence operands are carried in the
  effect), or trap entry (Commit). LR/SC misalignment is raised
  phased-side as an access fault (config-pinned; cause 5/7,
  tval=EA). Prefetch size is 1; CBO size is the 64-byte block.
  Decode fills `mem_size` (real HLV/HSV/compressed sizes, CBO=64;
  pyisa's 8 for HLV/prefetch is not followed), `aq`/`rl`, `tso`
  (`fence.tso` = fence tag + flag), sfence rs1/rs2, and FP fd/fs2
  in the rd/rs2 slots. CSR decode puts the CSR number in `imm`
  (rs1 slot = register or unsigned imm5); fence decode packs
  fm/pred/succ into `imm`.
- CSR is fully functionalized additively: `compute_csr` reuses
  `check_CSR_result` + the scattered `read_CSR`/`write_CSR` clauses
  (execute untouched, no transcription), including the doCSR
  mip/sip platform-inclusive `dest_val` vs read_CSR RMW base.
  Transcriptions that remain, by necessity: the CBO inval CBIE
  check/downgrade (`cbop_priv_check` is private to the execute
  module), xRET status transforms, `feature_enabled_for_priv` and
  FIOM expansion over snapshot envcfg bits. FS gate: mstatus.FS=0
  illegal, virtual-mode vsstatus.FS=0 virtual-instruction (Sail
  encdec would illegal some of these encodings; the spec choice is
  ledgered).
- Enables: widened to `ExtSet` (152 extension fields) split into
  `cur` (currentlyEnabled) and `hs` (hartSupports), because
  legality distinguishes them (e.g. Zaamo/Zalrsc/Zba currently
  enabled through A/B while config-off; Ziccamoc requires Zacas).
  `cur` is a dynamic snapshot the owner derives per call from
  misa/FS/VS/envcfg; `nova_enables` builds the config-default set.
  An extension missing from `ExtSet` is a backend lint error, never
  a silent default (the P1 `other` field is gone).
- Backend register cut: sliced register reads lower to `SysState`
  snapshot fields, writes thread through `__ctx` and surface in the
  effect `delta` (backend convention: `delta = ctx` in an effect
  struct means the threaded post-state). `cur_privilege` reads the
  snapshot privilege for P2 entries (decode-path mapping functions
  keep the P1 Machine pin / Enables misa rebuild); `misa` reads the
  snapshot on the CSR path. Vector registers lower to arrays;
  `pmpcfg_n` is raw bytes in the snapshot (the `Pmpcfg_ent`
  bitfield type is outside the phased module's requirements) and
  converts at the cut. Scattered and multi-clause functions
  dispatch in clause order with guards; bitfields lower to
  `{bits}` structs; `result` lowers to Rust `Result`.
- Backend cuts that are not model semantics: callbacks are no-ops
  (arguments not evaluated; observed arguments are pure
  reads/names), `csr_name_map`/string values lower to 0 (names and
  messages only), platform interrupt pending and seed entropy are
  snapshot inputs (`platform_pending` carries external-pending
  Minterrupts-shaped bits including SGEI, `guest_external` the
  hgeip-shaped bits), `internal_error` is a panic, Sail
  `undefined` lowers to zero bits, and the Sdtrig trigger list is
  config-pinned (4 configs, tselects 0..7) via
  `find_trigger_config_at`/`info_at_index` cuts. Registers owned
  outside the snapshot (`written_event_index`,
  `written_trigger_index`, `msip`, `sig_*`, htif, `pc_reset_address`)
  read as platform inputs/fixed and discard writes. Config reads
  lower to a pin table baked from `nova_rv64_v128_e64.json` in the
  backend; changing the config requires updating that table.
  Width fixes: signed compares and `signed()` are width-aware, the
  subrange mask is full-width safe, and full-width masks are
  literals (`cl_pure` rejects `u128::MAX` paths).

## P3 phased layer (scalar FP F/D/Zfh/Zfa; additive)

- Admitted: seven FPU categories, 114 classes (FPU_RR 34,
  FPU_RI 15, FPU_FMA 12, FPU_COMPARE 15, FPU_FLOAT_TO_INT 20,
  FPU_INT_TO_FLOAT 15, FPU_FLI 3), cross-checked against the
  919-class universe in `tests/isa_vectors/classes.json`. The
  config has F, D, Zfh, Zfhmin and Zfa on and Zfbfmin off, so
  the slice includes half-precision and the Zfa forms
  (fli/fminm/fmaxm/fround/froundnx/fleq/fltq/fcvtmod.w.d/
  fmvh.x.d/fmvp.d.x) and no BF16. FP loads/stores were
  admitted in P2. Decode admission rises 269 -> 383 classes;
  `Decoded` gains `rs3` (FMA third source, zero elsewhere) and
  FP `imm` carries the rm field, or the fli constant index.
- Shapes mirror the pyisa FPU dataclasses plus `word` and the
  SysState snapshot in place of the pyisa frm field:
  `compute_fpu_*(tag, ops, ctx)` reads frm/fflags/FS from the
  snapshot and returns `result_0` (raw destination bits, H/S
  NaN-boxed, W sign-extended), `flags` raised by the
  instruction, and `delta`, the threaded post-state. The
  model's own `accrue_fflags` (config precise FS-dirty policy)
  and `dirty_fd_context` are reused through the backend
  register cut, so delta dirties FS/SD exactly when execute
  writes an F register (X-destination forms dirty only via
  fflags accrual). Execute clauses are untouched.
- Legality order: tag outside the category is Uncovered;
  enables legality mirrors the encdec guard after cut
  substitution (cur.f/d/zfh/zfhmin/zfa, xlen for RV64-only L
  forms and fmv.x.d/fmv.d.x and RV32-only fmvh.x.d/fmvp.d.x,
  hs.zvfh in the fli.h guard as Sail writes it); then the P2
  FS gate (mstatus.FS=0 illegal, virtual vsstatus.FS=0
  virtual-instruction); then rounding-mode legality
  (instruction rm 101/110, or rm=dyn with frm in {101,110,111}
  under the config's Fcsr_RM_Illegal, is illegal). Zfinx/
  Zdinx/Zhinx register-file variants are not admitted
  (config-off): legality requires the F/D/Zfh path, as in P2.
  NaN-boxing follows the model (invalid H/S box unboxes to the
  canonical NaN; fmv.x.w/h and fmvh.x.d read raw bits).
- Transcriptions that remain, by necessity: fclass one-hot
  over the model's f_is_* predicates (the Sail-builtin
  float_classify is outside the backend subset), the fli
  constant tables, fmin/fmax/fminm/fmaxm and fsgnj over the
  model's fle_*/fsplit/fmake helpers, and rounding-mode
  selection over the snapshot frm. fcvtmod.w.d reuses
  fcvtmod_helper.
- Backend SoftFloat cut: 66 of the 67 vals in
  `core/softfloat_interface.sail` are reachable from the
  admitted slice (add/sub/mul/div/muladd/sqrt, int<->FP and
  FP<->FP conversions, eq/lt/le plus quiet lt/le, roundToInt,
  per H/S/D); each lowers to an exact-runtime call
  `crate::isa::pure::riscv_<snake_case>` (contract and
  signatures in the generated header and
  `tools/sail-rust/README.md`). The remaining val,
  `riscv_f32ToBF16`, is reachable from no admitted class
  (Zfbfmin config-off, bfloat16 module pruned) and is a named
  backend lint error if called; no SoftFloat val is
  vector-only (the vector FP modules use a 54-val subset of
  the same 66, so P4 needs no new runtime entry points).

## P4-lite phased layer (vector interface stubs; additive)

- Decode partition in, semantics out (user rulings: vector is
  integration-compatible interfaces with assert-fail bodies;
  no pyisa comparison for vector; partition phased vector
  per-register, uop split for LMUL>1 — Sail execute is
  whole-group, the uop split is a Nova phased partition on
  top). 89 vector constructors expand to 327 funct-expanded
  tags in five categories (VEC_COMPUTE 307, VEC_EXTRACT 4,
  VEC_LOAD 7, VEC_STORE 6, VEC_CONFIG 3); decode admission
  rises 383 -> 710. Memory nf/width ride Decoded.nf/mem_size,
  not the tag; indexed ordered/unordered split (distinct op
  forms). Decoded gains vm (encoding mask bit or its fixed
  value) and nf (field count, 0 = not vector memory).
  Decode is SEW-faithful via enables.sew; the decode()
  wrapper keeps sew=64. Zvbb/Zvbc/Zvk are pruned, so vector
  crypto encodings decode illegal.
- Interface: per-register uop bundles (bits(128) chunks,
  uop_idx/elem_lo/elem_hi, mask/old_vd/acc chunks), whole-
  group exception bundle for permute/gather/slide/compress
  (13 tags), accumulator threading for reductions (16),
  two-phase memory effects (16 element slots, field,
  fault_elem/vstart_restart partial-progress fields;
  provisional shape). compute_vec_* / vec_load_result bodies
  are internal_error skeletons; vec_uop_plan is real
  (tag class + vtype/vl/vstart/nf snapshot coherence,
  IllegalInst as data). Group alignment/overlap/vstart
  policy are dispatch checks, not per-uop.
- Backend: a literal internal_error message now threads
  into the generated panic! (Rust-escaped; concatenated
  messages keep the generic text), so stub panics name
  their category. No other backend change.

## P5 phased layer (scalar fringe; Zcmp/Zcmt/Smrnmi authored)

- Unlike P1-P4-lite, P5 adds Sail encdec+execute clauses for
  extensions absent upstream: `extensions/Zcmp/zcmp_insts.sail`
  (cm.push/pop/popret/popretz/mva01s/mvsa01),
  `extensions/Zcmt/zcmt_insts.sail` (cm.jt/jalt + jvt CSR
  0x017), `extensions/Smrnmi/smrnmi_insts.sail` (mnret +
  mnscratch/mnepc/mncause/mnstatus CSRs 0x740-0x744).
  Extension enum/hartSupports/currentlyEnabled/measure/ISA-
  string entries, config JSON + schema + backend config pins
  (Zcmp/Zcmt/Smrnmi supported=true), validate_config
  dependency checks (Zcmp/Zcmt require Zca, Zcmt requires
  Zicsr). Semantics follow the RISC-V Zc and privileged
  specifications; the gate is directed spec-derived vectors
  (`tests/isa_p5_fringe.rs`), not a pyisa differential --
  pyisa cm.* stack layout/order, double-move register map,
  table-jump target, and mnret return state all diverge from
  the specification (secondary reference only, labelled in
  docs/records/audit_2026-12-23-sail-p5-gate.md).
- Zcmp/Zcmt vs Zcd selector: the cm.* encodings reuse the
  c.fsdsp space and are architecturally incompatible with
  Zcd. The Nova config supports both; the phased decode
  `enable_zcd` parameter is the implementation choice,
  modelled as currentlyEnabled(Zcmp/Zcmt) requiring
  not(currentlyEnabled(Zcd)) and nova_enables cur.zcmp/
  cur.zcmt = not(enable_zcd). On a fixed hart this is not a
  dynamic misa toggle. ExtSet gains zcmp/zcmt/smrnmi;
  backend known-extension list likewise.
- Phased entries: compute_zcmp_stack/zcmp_stack_result (one
  sequence effect: count/size/base/new_sp/stack_adj/regs
  packed byte-per-register, all-or-nothing commit contract),
  compute_zcmp_mv, compute_table_jump/table_jump_result
  (two-phase jvt table load, KindLoadExecute; cm.jt/jalt
  keep JUMP_CJ/JUMP_JALR decode tags, dispatch by tag),
  compute_pseudo_op (gem5 M5Op decode-only pseudo tag +
  owner effect; deliberately no Sail clause for the custom-3
  space). SysState gains jvt/mnscratch/mnepc/mncause/
  mnstatus (same-named registers, backend sysstate_fields);
  compute_csr covers the new CSRs (jvt MODE WARL-zero,
  mnstatus WARL + NMIE sticky-set, mnepc legalised).
  mnret is a SYSTEM_PRIV SysReturn effect. Zcf gets real
  P2 float load/store semantics on RV32 and is illegal on
  RV64. ori_hint stays a distinct tag with ori semantics
  (result discarded via rd=x0). Pyisa sinval_vvma is Sail
  SINVAL_VMA; no distinct encoding exists, TagSinvalVma
  already carries the TlbFlush inval effect.
- Decode admission contribution 710 -> 717 (+6 Zcmp stack/move
  tags, +1 M5Op; cm.jt/jalt/mnret/Zcf/ori_hint/sinval were
  already counted); with the Zvbb/Zvbc restore below the P5
  total is 710 -> 726 (390 scalar + 336 vector tags). NMI trap entry, Smstateen gating of jvt, and
  Zicfilp MNPELP/ELP restore are not modelled (config-off /
  trap-entry machinery), mirroring MRET handling.

## P5 partial restore: Zvbb/Zvbc vector stubs (additive)

- Minimal restore, not the whole `vector_crypto` directory (2050
  lines upstream): `model/extensions/vector_crypto/zvbb_insts.sail`
  (254 lines: header + `currentlyEnabled` for Ext_Zvbb/Ext_Zvkb +
  `VANDN_VV/VX` + `VWSLL_VV/VX/VI`, verbatim from the pin) and
  `zvbc_insts.sail` (192 lines: header + `currentlyEnabled` for
  Ext_Zvbc + `VCLMUL_VV/VX` + `VCLMULH_VV/VX`, verbatim). Execute clauses
  are included verbatim (scattered-function exhaustiveness; the
  phased layer still assert-fails, below). No `zvk_utils.sail`: none
  of the nine constructors reference it, so the project modules are
  `vector_crypto.Zvbb/Zvbc` requiring `sys, V, K` only. The three
  matching `currentlyEnabled` clauses moved out of
  `core/pruned_extension_stubs.sail` back into the restored files
  (identical expressions); the Zvk* stubs stay.
- Scope boundary: whole instruction families for the restored
  mnemonics (vandn/vwsll/vclmul/vclmulh, all their forms); the rest of
  Zvbb/Zvkb (vbrev/vbrev8/vrev8/vclz/vctz/vcpop/vrol/vror) and all
  of Zvk* remain pruned and decode illegal (directed tests pin
  vbrev.v/vrol.vv). Note vandn's encdec guard
  is Ext_Zvkb, not Ext_Zvbb; it is admitted because Zvbb implies
  Zvkb in `currentlyEnabled`. Config: Zvbb and Zvbc supported=true
  in `config/nova_rv64_v128_e64.json` and in the backend config pin
  table; Zvkb stays supported=false, so `nova_enables` has
  cur zvbb/zvbc/zvkb=true, hs zvbb/zvbc=true, hs zvkb=false.
- Phased partition: nine new tags (TagVandnVv/Vx, TagVwsllVv/Vx/Vi,
  TagVclmulVv/Vx, TagVclmulhVv/Vx), all CatVecCompute (307 -> 316;
  vector tags 327 -> 336; VEC_COMPUTE classes 294 -> 303,
  VEC_UOP_PLAN 327 -> 336; decode-admission contribution
  710 -> 719, P5 total with the scalar fringe above
  710 -> 726, DECODE classes = 726). Decode
  arms are plain mk_vec: rs1=vs1/x-rs1 (0 for vwsll.vi, uimm
  zero-extended in imm), rs2=vs2, rd=vd, vm from the encoding bit,
  nf/mem_size/rs3 zero. SEW legality is Sail's encdec verbatim:
  vandn any SEW, vclmul/vclmulh SEW=64 only, vwsll SEW<=32 plus
  SEW=64 admitted by the guard (execute traps it via
  illegal_variable_width; vec_uop_plan faults it as widening past
  SEW=32). Bodies stay assert-fail: dispatch reaches the
  compute_vec_compute VEC_COMPUTE panic.
- Splitability: all nine SplitClean. vandn/vclmul/vclmulh (.vv/.vx) are
  elementwise (dest EMUL=LMUL; vclmulh is the high half of the
  carryless product at the same SEW, not widening). vwsll.* are
  widening (dest EMUL=2*LMUL) and join `vec_is_widening`, so the
  plan gives dest-register uops and faults LMUL=8 / SEW=64.
