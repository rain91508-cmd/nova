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
  `config/schema.json` is Sail-generated, `difftest/`, this file) are under Nova's
  BSD-2-Clause licence (repo-root LICENSE), matching upstream.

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
(requires Ssstateen). P2 additionally turns OFF Zabha, Zacas and Ziccamoc (the config
validator requires Zacas for Ziccamoc) to
match the 919-class pyisa universe: `amo.b`/`amo.h`/`amocas.*` are
then illegal in both the phased layer and the original model under
this config (decode differential covers the encodings).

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
