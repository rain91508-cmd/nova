---
kind: audit
date: 2026-12-22
topic: sail-p0p1-gate
queue-id: none
blocks: []
supersedes: []
---

# Sail route P0+P1 decision gate report

Status: P0 and P1 complete, all gates green, uncommitted for review.
Route ruled 2026-12-22: Sail ownership, P0+P1 as priced decision gate
before committing P2-P5.

## Verification pillars (user direction, 2026-12-22)

1. **Refactor vs original Sail** (primary oracle): 1a pruned fork vs
   original upstream emulator; 1b phased layer vs original execute
   semantics. Pyisa vectors are secondary/regression reference only.
2. **Nova model vs original Sail cosim** (standing pillar for later
   phases): end-to-end cosimulation of the Nova CL core against
   original, unrefactored Sail whole-hart, commit-stream compare
   (PC, register writes, memory effects, traps). Not executable yet
   (no CL core); harness shape and pricing below. The P2
   effect-replay harness is its precursor.

## P0 — fork, prune, oracle capture: PASS

- Vendored sail-riscv at pin 63268e3e into `sail/` (mini upstream
  root: model, C emulator, config, cmake, dependencies, runtime;
  BSD-2 `LICENCE` and headers verbatim; provenance and every
  deletion/specialization inventoried in `sail/PATCHES.md`).
  Nova license is still unchosen; Nova-authored files carry no
  license claim. This must be settled before the fork is published.
- Model 186 files / 39,334 lines vendored, pruned to 156 files /
  36,128 lines. Physically deleted 31 files / 3,351 lines
  (vector_crypto, bfloat16, Zvabd, Smcdeleg, Zihpm, Sscofpmf, Zilx,
  Sstc, Zihintntl, Zibi, Zawrs, Ssqosid, rmem, Zicntr,
  Zihintpause, jalr_rmem). Kept config-off where woven into
  core/sys/postlude (Sdtrig, cfi, Stateen, Csrind, pointer_masking,
  Smcntrpmf). Fringe finding: vclmul/vclmulh (Zvbc) and
  vandn/vwsll (Zvbb) exist only in vector_crypto, so pruning makes
  them trap illegal, matching upstream config-off; restore-from-pin
  noted in PATCHES.md if those classes are admitted later.
- One Nova-authored model file: `pruned_extension_stubs.sail`
  (145 lines) keeping scattered functions exhaustive with upstream
  expressions verbatim.
- Config `sail/config/nova_rv64_v128_e64.json`: RV64, VLEN=128,
  ELEN=64, drop-list extensions off; validated by both emulators.
- Gate (a) typecheck: pass, 3m46 warm.
- Gate (b) pillar 1a differential: **28/28 programs exact, zero
  divergences, 143,557 trace lines identical** (instruction,
  architectural registers, CSRs, memory, exceptions, exit) between
  the pruned emulator and the **original upstream sail-riscv
  emulator at the pin, unrefactored**, same config and ELFs:
  8 directed (integer, B/M, A, C, FD, V, CSR, dropped-extension
  illegal traps) + 20 seeded-random programs. One cosmetic
  divergence class (CSR-name disassembly) found and fixed via stubs;
  no architectural divergence at any point.
- Oracle capture (secondary): `tools/oracle/` + `tests/isa_vectors/`
  (11.2 MB): 19,128 compute vectors (24 per class x 797 covered
  classes, directed edges + seeded random), 122 boundary classes
  decode-only, 100,000 random 32-bit + exhaustive 65,536 compressed
  decode words x 3 rv_type/enable_zcd combos. Full replay check
  0 mismatches; independent recapture byte-identical.

## P1 — phased integer/decode + backend skeleton: PASS

- Phased Sail layer `sail/model/phased/` (883 lines), additive
  beside execute (execute clauses untouched), 9 categories
  (INT_ALU_RR/RI, LUI_AUIPC, INT_ALU_CM_MV, BRANCH, JUMP_JAL/JALR/
  CJ/CJR): **164/166 classes admitted**; uncovered `cm.jt`/`cm.jalt`
  (Zcmt absent from Sail) return `Fault::Uncovered`.
- Backend `tools/sail-rust/`: OCaml plugin registering a `rust`
  target via `Libsail.Target`, **973 lines** (estimate was 3-6k).
  Call-graph slicing to phased entry points; subset lint rejects
  string/list/real/undefined/exceptions/register reads with
  locations; snapshot metadata rides Sail attributes.
- Decode: primitive-cut substitution succeeded — `decode_snapshot`
  reuses Sail's own encdec mappings backwards, with
  `currentlyEnabled`/`hartSupports`/`misa`/`xlen` and friends cut to
  an explicit `Enables` snapshot (153 enables reads in generated
  code, zero register/config reads). No encoding patterns
  duplicated, no pyisa-derived decode. A `decode` wrapper preserves
  the three-argument snapshot shape.
- Generated Rust `src/isa/gen/phased.rs`: **11,924 lines**
  (full-route estimate was 40-90k; the whole encdec slice is
  already included). Checked in; regen byte-identity gate green.
- Gates: full-project typecheck pass (3m20 warm); regen
  byte-identical (4m39); `cargo test` pass, 0 warnings;
  Ratchet driver exit 0 including generated code.
- Pillar 1b (primary): phased compute vs **original upstream
  execute** expected results for all 3,984 admitted-category
  vectors: **3,883 agree + 15 agree-trap + 48 not-drivable
  (Zcmt) + 38 RV32-classified = 3,984, zero genuine mismatches**.
  Two genuine bugs were caught by this gate and fixed at source
  (sha256 rotate transcription; backend subrange mask sizing).
- Pyisa differential (secondary): 3,475 agree, 509 divergent and
  classified — all pyisa-side: crypto semantics 389 (AES/SM4/SHA512
  forms where pyisa omits transforms), missing sign-extend32 39,
  compressed branch_taken unset 25, decode-mask-looser 8, Zcmt 48.
  Sail semantics win; these are ledgered divergences, not phased
  failures. This is direct evidence for the route: the pyisa
  semantics Nova would have owned contain real bugs in exactly the
  classes Sail maintains upstream.
- Decode differential: 165,536 words x 3 combos, zero genuine
  mismatches; pyisa-only decodes are reserved/hint encodings Sail
  encdec rejects, plus RV32 shamt rejections proving the xlen cut
  is live.
- Performance spot-check (release): add 10 ns/op, div 26 ns/op,
  branch 1.7 ns/op, vs 137 ns execute-only in the adapter probe.
  Generated compute is not a bottleneck.

## Measurements vs estimates

| item | estimate | measured |
|---|---|---|
| backend OCaml (full route) | 3-6k lines | 973 lines at P1 scope |
| generated Rust (full route) | 40-90k lines | 11,924 at P1 incl. full encdec |
| phased Sail | (in refactor) | 883 lines for 164 classes |
| scalar compute | <=137 ns | 2-26 ns |
| regen | unverified | 3m15-4m22, typecheck-dominated |
| build cost | compile-time risk | ~62 s incremental lib rebuild, ~2 min full cargo test, driver 54 s |

The main price found is build time, not backend size: every
lib-touching rebuild pays about a minute for the cl_pure macro and
typechecking 12k generated lines, and it will grow with FP/vector
categories. Splitting generated code into its own crate is the
mitigation; it needs a Cargo decision.

## API deviations (documented in source and PATCHES.md)

Operand structs add `word: u32` (compute reads word fields);
control categories add `zca_enabled`; `decode_snapshot` takes an
explicit `Enables`; immediate conventions mirror pyisa; RV32-only
forms compute low-32 zero-extended (Nova is RV64; RV32 rows
classified); generated shapes follow Ratchet pin constraints
(struct-style enum variants, i128 for range/nat fields).

## Pillar 2 cosim harness (standing, priced into P2-P5)

Shape: Nova CL core and original Sail whole-hart run the same
program (ACT4 / riscv-tests ELFs, later directed and random
programs); compare per commit: PC, destination register write,
memory effects (address, size, data), trap cause and handler PC.
Memory model shared or mirrored with identical initial contents;
interrupts and timers injected identically or masked in both;
CSR state compared at checkpoints, not every commit (WPRI and
counter CSRs differ legitimately). The P2 effect-replay harness
(phased effects replayed against original execute) is the
precursor: it builds the state-injection and effect-compare
machinery at instruction granularity that cosim reuses at commit
granularity. Pricing: harness itself is days-scale once a core
exists; the recurring cost is divergence triage, budgeted inside
each phase below rather than as a separate line.

## Re-priced remaining phases (estimates)

| phase | plan estimate | re-priced | basis |
|---|---|---|---|
| P2 LSU/AMO/CSR/system effects | 2-3 wks | 1.5-2.5 wks | backend smaller than feared; CSR legality extraction still the hard core; effect-replay = pillar-2 precursor |
| P3 FP (67 SoftFloat replacements) | 2-4 wks | 2-4 wks | unchanged; exact-arithmetic core is the work, backend proven |
| P4 vector incl. 122 boundary | 3-5 wks | 2.5-4 wks | decode/backend proven; variable-width lowering and legality parameterization remain unproven at vector scale |
| P5 fringe + lint + CI | 1-2 wks | 1-2 wks | Zcmt/Zcmp/mnret/sinval_vvma clauses; regen CI needs Sail+OCaml, cache generated output |
| total remaining | 8-14 wks | 7-12.5 wks | plus build-time mitigation (own crate) when FP/vector land |

## Risks and unverified

- Vector-scale backend lowering (variable widths, element loops)
  still unproven until P4; P1 proved scalar + full encdec.
- CSR legality extraction fidelity (P2) unproven.
- Build/regen times grow with categories; own-crate split undecided.
- Snapshot restrictions: sew default and unknown-extension enables
  default need revisiting when FP/vector admitted; classification
  buckets in the decode differential already measure the change.
- Plugin ABI pinned to Sail 0.20.3 / OCaml 5.3.0 exact; Sail
  upgrades are backend-maintenance events.
- Upstream rebase cost unmeasured until first pin bump.
- Zvbc/Zvbb classes (vclmul/vandn/vwsll) currently trap illegal
  after vector_crypto prune; admitting them means restoring that
  module or authoring clauses (P5 fringe decision).

## Recommendation

**Continue the Sail route into P2.** The decision-gate evidence
favors it more strongly than the plan expected: backend and
generated size came in well under estimate, decode needed no
duplication, pillar-1 differentials are exact, and the secondary
oracle turned out to contain semantic bugs (crypto classes) that
the .isa route would have inherited as Nova-owned truth. The
remaining price is FP exact arithmetic, vector lowering, CSR
extraction, and build time — all bounded and gated per phase.

Open decisions: (1) Nova license — needed before publishing the
fork; (2) generated code in its own crate vs lib module (build
time); (3) Zvbc/Zvbb admission vs illegal-trap; (4) commit/push of
P0+P1 work as-is or in slices.
