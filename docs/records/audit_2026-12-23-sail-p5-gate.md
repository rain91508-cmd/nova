---
kind: audit
date: 2026-12-23
topic: sail-p5-gate
queue-id: none
blocks: []
supersedes: []
---

# Sail route P5 gate report (scalar fringe + Zvbb/Zvbc + lint + CI)

Status: complete, all gates green, uncommitted for review.
Base HEAD 6749d69 (P4-lite gate PASS). Four streams merged
into one worktree: A scalar fringe, B Zvbb/Zvbc partial
restore, C emitted-code lint, D CI tiers. The Ratchet pin
was bumped with the merge (below). Nothing committed or
pushed; the index is left reset so the whole P5 diff is
worktree-only for review/slicing.

## Headline counts

Decode admission 710 -> 726 = 390 scalar + 336 vector tags
(DECODE metadata classes = 726 in the generated header).

| stream | delta | detail |
|---|---|---|
| A scalar fringe | +7 decode (383 -> 390 scalar) | +6 Zcmp stack/move tags, +1 M5Op pseudo tag; cm.jt/cm.jalt, mnret, the 4 Zcf forms, ori_hint and sinval.vma were already counted in the 710 but returned `Fault::Uncovered` (jt/jalt never decode-admitted) |
| B Zvbb/Zvbc | +9 vector tags (327 -> 336) | vandn.vv/vx, vwsll.vv/vx/vi, vclmul.vv/vx, vclmulh.vv/vx, all CatVecCompute (307 -> 316); VEC_COMPUTE classes 294 -> 303, VEC_UOP_PLAN 327 -> 336 |
| C lint | 0 | emitted-code subset lint, no admission change |
| D CI | 0 | three CI tiers, no admission change |

No admitted scalar class now returns `Fault::Uncovered`
from its dispatch entry; `compute_jump_cj/jalr` return
Uncovered for cm.jt/cm.jalt by design (dispatch by tag to
`compute_table_jump`). Vector bodies remain assert-fail
stubs (P4-lite ruling), including the nine new tags.

Honest basis vs the 919-class pyisa universe: 726 is NOT
726/919. The 919 counts pyisa classes; the scalar 390 is
comparable to that universe's scalar part, but the vector
336 are funct-expanded tags (P4-lite census: tags expand
inner funct/op matches; nf/EEW ride `Decoded`, not the
tag), and vector was never compared against pyisa (user
ruling, P4-lite). VEC_COMPUTE classes = 303 is the
class-shaped vector-compute count, still not a pyisa
class count. Do not quote a 919 percentage from 726.

## Fringe table (Stream A + B)

| item | classes/tags | form | semantics |
|---|---|---|---|
| Zcmp stack | 4 (cm.push/pop/popret/popretz) | real, authored Sail (absent upstream) | one sequence effect, all-or-nothing commit (below) |
| Zcmp moves | 2 (cm.mva01s/mvsa01) | real, authored Sail | both results + both dest regs |
| Zcmt table jump | 2 (cm.jt/jalt) | real, authored Sail | two-phase jvt table load |
| mnret (Smrnmi) | 1 (already counted) | real, authored Sail | SYSTEM_PRIV SysReturn effect + mn* CSRs |
| sinval.vvma | 0 delta | premise correction | no such encoding exists (below) |
| ori_hint | 1 (already counted) | distinct tag kept | ori semantics, result discarded via rd=x0 |
| M5Op (gem5) | 1 new | decode-only pseudo tag + owner effect | no Sail clause, by design (below) |
| Zcf | 4 (already counted) | real on RV32, illegal on RV64 | P2 float load/store effect, size 4, NaN-boxing via load_result |
| Zvbb/Zvbc | 9 new tags | restored verbatim from Sail pin, stub bodies | decode + uop plan real; compute assert-fails |

Zcmp/Zcmt = 8 real classes. Details:

- Sail additions (absent upstream, new extension dirs with
  encdec+execute, project/config gating consistent with
  existing extensions): `extensions/Zcmp/zcmp_insts.sail`
  (rlist>=4 guard, stack_adj =
  align16(nreg*reg_bytes)+spimm*16, register list at frame
  top, ra lowest; sreg field map 0->s0,1->s1,2->s2,...,
  7->s7; mvsa01 identical destinations reserved),
  `extensions/Zcmt/zcmt_insts.sail` (cm.jt index<32 /
  cm.jalt index>=32, jvt CSR 0x017, BASE bits XLEN-1:6,
  MODE WARL-zero — only jump-table mode implemented, table
  entry loaded with fetch permission, entry bit0 cleared,
  jalt links ra), `extensions/Smrnmi/smrnmi_insts.sail`
  (mnret + mnscratch/mnepc/mncause/mnstatus CSRs
  0x740/0x741/0x742/0x744; mnstatus WARL — MNPP legalised
  like MPP, MNPELP only with Zicfilp, NMIE sticky-set by
  software; mnepc legalised; NMI trap entry not modelled).
  Config: Zcmp/Zcmt/Smrnmi supported=true in the Nova
  JSON, schema, and backend config pins; validate_config
  dependency checks added. ExtSet gains zcmp/zcmt/smrnmi;
  SysState gains jvt/mnscratch/mnepc/mncause/mnstatus
  snapshot fields (backend sysstate_fields and
  known-extension list extended — the only backend
  changes for Stream A).
- Zcmp/Zcmt vs Zcd selector (ambiguity, recorded): the
  cm.* encodings reuse the c.fsdsp space; a hart
  implements Zcmp/Zcmt or Zcd, not both. The Nova config
  supports both and the phased decode `enable_zcd`
  parameter is the implementation choice:
  `currentlyEnabled(Zcmp/Zcmt)` requires
  `not(currentlyEnabled(Zcd))`, and `nova_enables` sets
  cur.zcmp/cur.zcmt = not(enable_zcd). This is a decode
  selector, not a claim that misa toggling switches
  worlds on a fixed hart.
- Phased shapes: Zcmp stack is one sequence effect, not
  count requests. `compute_zcmp_stack(tag, {sp, word},
  ctx)` returns count/size/base/new_sp/stack_adj/regs
  (packed byte-per-register in list order
  ra,s0,s1,s2,...,s11)/is_store/return_after/zero_a0/
  eff_priv/misaligned; the owner performs count accesses
  of size bytes at base+i*size in order. Commit is
  all-or-nothing: a fault at element i commits no
  register/sp/a0/pc update (push stores before i may be
  visible; sp unchanged, retry idempotent).
  `zcmp_stack_result(tag, eff, loaded_ra, zca_enabled)`
  returns new_sp/zero_a0/has_return/return_target (bit0
  cleared)/return_misaligned (data flag: the pop has
  committed before the return jump, so the alignment
  trap is the owner's, not a Fault here).
  `compute_zcmp_mv` returns both results and both
  destination register numbers (rd_0/rd_1); decode slots
  rs1/rs2 = sources, rd/rs3 = destinations.
  `compute_table_jump(tag, {pc_val, npc_val, word}, ctx)`
  reads ctx.jvt, checks MODE=0 and the index range,
  returns the table-entry load effect (addr/size/index/
  link/link_val/kind=KindLoadExecute/eff_priv/
  misaligned); `table_jump_result` clears entry bit0,
  faults IllegalInst on jump misalignment (no link
  write, as JAL/JALR), returns new_npc + ra link value.
  mnret: SYSTEM_PRIV SysReturn effect like mret/sret —
  target mnepc, privilege from MNPP/MNPV (MNPV ignored
  at MNPP=M), NMIE set, MNPP reset to U, MNPV cleared,
  MPRV cleared below M; MDT/ELP config-off, as
  mret_effect. Decode slots: stack imm=stack_adj,
  rs1=rd=sp, mem_size=reg_bytes; table imm=index, rd=ra
  for jalt, mem_size=reg_bytes; M5Op imm=M5FUNC, raw
  rs1/rs2/rd.
- sinval.vvma: task premise corrected. There is no
  architectural sinval.vvma encoding; Svinval has
  SINVAL.VMA, SFENCE.W.INVAL, SFENCE.INVAL.IR,
  HINVAL.VVMA, HINVAL.GVMA. Pyisa `sinval_vvma` uses the
  SINVAL.VMA encoding (P2 already recorded the misnomer).
  No distinct tag/encoding invented; directed test proves
  the pyisa encoding decodes to TagSinvalVma and compute
  returns SysTlbFlush with inval=true. Admission delta 0.
- ori_hint: distinct tag kept (not a metadata flag): the
  919-class universe counts Ori and Ori_hint separately
  and decode distinguishes rd=x0 minus Zicbop prefetch
  precedence. Semantics are ori; the result is discarded
  via rd=x0, which is the hint/nop behaviour.
- M5Op: decode-only pseudo tag + owner effect
  (`compute_pseudo_op` returns func/funct3/rs1/rs2/rd and
  source values), no Sail encdec/execute clause. The
  custom-3 encoding (opcode 0x7b, M5FUNC=word[31:25]) is
  one of the 919 classes, so explicit-illegal would break
  gem5 binaries under cosim; executing it in Sail would
  invent simulator state (exit/checkpoint) in the
  architectural model. The owner interprets the effect.
- Zcf: real semantics gated on cur.zcf, and
  illegal-on-RV64 even if a snapshot sets cur.zcf
  (encodings are c.ld/c.sd space there). Decode admits
  only under RV32+enable_zcd. Justification: the classes
  are counted in the 919 universe and the effect
  machinery already exists; RV64 remains the Nova target
  and must not admit them.
- Pyisa divergences (secondary reference, not followed):
  cm.push/pop stack_adj formula and spimm field,
  register order in the frame (reversed), pop load base,
  double-move sreg map and field rejection, cm.jt/jalt
  target (table address itself, no load), mnret return
  state (mepc instead of mnepc/mnstatus), sinval_vvma
  name. The gate is directed spec-derived vectors
  (`tests/isa_p5_fringe.rs`), not pyisa differential for
  these classes. The decode differential now maps the
  cm.*/M5Op pyisa classes to the new tags; remaining
  pyisa-only cells (reserved rlist, mvsa01 equal fields,
  pyisa looser masks) classify as enables divergence.

Zvbb/Zvbc (Stream B): minimal restore, not the whole
upstream `vector_crypto` directory (2050 lines):
`zvbb_insts.sail` (254 lines) and `zvbc_insts.sail`
(192 lines), constructors verbatim from the Sail pin,
execute clauses included verbatim (scattered-function
exhaustiveness; phased bodies still assert-fail). No
`zvk_utils.sail` needed. The three matching
`currentlyEnabled` clauses moved out of
`core/pruned_extension_stubs.sail` back into the restored
files (identical expressions); Zvk* stubs stay. Scope:
whole families for vandn/vwsll/vclmul/vclmulh; the rest
of Zvbb/Zvkb (vbrev/vbrev8/vrev8/vclz/vctz/vcpop/vrol/
vror) and all Zvk* remain pruned and decode illegal
(directed tests pin vbrev.v/vrol.vv). vandn's encdec
guard is Ext_Zvkb, not Ext_Zvbb; admitted because Zvbb
implies Zvkb in `currentlyEnabled`. Config Zvbb/Zvbc
supported=true; Zvkb stays false (cur zvbb/zvbc/zvkb=
true, hs zvbb/zvbc=true, hs zvkb=false). Decode arms are
plain mk_vec; SEW legality is Sail's encdec verbatim
(vandn any SEW, vclmul/vclmulh SEW=64 only, vwsll
SEW<=32 plus SEW=64 admitted by the guard — execute
traps it, vec_uop_plan faults it as widening past
SEW=32). All nine SplitClean; vwsll.* widening (dest
EMUL=2*LMUL, faults LMUL=8/SEW=64 in the plan).

Explicitly not modelled: NMI trap entry, Smstateen
gating of jvt, Zicfilp MNPELP/ELP restore, Smdbltrp MDT
clearing on mnret (all config-off or trap-entry
machinery, mirroring MRET). Sail execute clauses for the
authored extensions are typechecked and
phased-transcribed but have no pillar-1a execute
differential (no upstream oracle exists); directed
vectors gate the phased entries and decode.

## Lint (Stream C)

`tools/lint-generated.py` lints the emitted Rust plus the
hand-written seam (`src/isa/runtime.rs`, `src/isa/pure.rs`):
no heap types or `format!`, no host FP outside the
documented `#[cfg(test)]` oracle in runtime.rs, no bare
arithmetic (`wrapping_*` only; literal shifts and unary
-1 are the calibrated allowances), `panic!` only with
allowlisted messages in the generated file, no
`unsafe`/`static mut`/`thread_local!`, no
`std::`/`core::`/`alloc::` paths or I/O macros, `#[allow]`
limited to the backend's known set. Every allowlist entry
is justified in the script header; `--self-test` plants
one violation per class and asserts each is caught. Also
wired into `cargo test` via `tests/lint_generated.rs`
(2 tests), so it runs in CI tier 1. The P5 merged tree
needed NO allowlist extension: lint and self-test pass
as merged (numbers below).

## CI (Stream D) and the Ratchet pin finding

`.github/workflows/ci.yml`, three tiers:

| tier | job | trigger | what |
|---|---|---|---|
| 1 | test | push to main + PR | `cargo test --locked` on pinned stable 1.100.1 (includes the lint tests) |
| 2 | driver | push to main + PR | Ratchet rustc driver over this crate; Ratchet checked out at the exact `Cargo.toml` pin (extracted from Cargo.toml so it cannot drift), nightly-2026-12-22 + rustc-dev |
| 3 | regen | manual `workflow_dispatch` only | Sail->Rust byte-identity (`check-regen.sh`); OCaml 5.3.0 + Sail 0.20.3 from opam + z3, opam switch cached |

Tier 3 is manual-only by design: a cold opam switch build
is tens of minutes and the regen itself is ~5-6 minutes
warm, while tiers 1-2 already build and check the
checked-in generated code on every push. No secrets:
every dependency is public.

Pin finding: tier 2 as designed was RED at the pre-P5
`Cargo.toml` pin — the driver at that revision rejected
the generated ISA code (2 unchecked-shift errors in
MControl6_to_bits), while the driver at newer Ratchet
revisions passes. The merge therefore bumps the pin in
`Cargo.toml`/`Cargo.lock` to
`9607ba7510a1a60807145d249c77e4e4379acd84`, and the
driver at that pin passes over the merged P5 tree
(verified below; the stale tier-2-red notes in README
and ci.yml were rewritten to record the resolution).
Stay at this pin: it is the revision the driver was
verified at for this gate; moving the pin again needs
its own tier-1 + tier-2 re-verification.

Tier 3 has never run on GitHub: the workflow is
untested end-to-end (opam install path, cache key,
z3 version on the runner). First dispatch is a
verification event, not a formality — budget a fix-up
round for runner-environment surprises. Local
check-regen (below) is the byte-identity evidence until
then.

## PATCHES.md audit

`sail/PATCHES.md` was audited against the Sail pin
(63268e3e) and extended for P5: inventory baseline (248
files here, 407 upstream; 235 byte-identical, 3 modified
common files, 10 added, 31 model files deleted by the
prune, 138 upstream files not vendored), the exhaustive
config-off caveat (the drop-list is not the whole
`supported: false` set; subsumed/inapplicable entries
named), model line counts (.sail only: 186 files/39,334
lines upstream -> 156/36,128 pruned incl. stubs; 158/
39,838 with the phased layer, pre-P5), and new P5
sections for the authored Zcmp/Zcmt/Smrnmi extensions
and the Zvbb/Zvbc partial restore (scope boundary,
selector, phased shapes, admission contributions).
Fringe entries append to the baseline rather than
rewriting it. One recorded follow-up from the audit:
re-run the inventory audit now that the P5 additions
have landed (the baseline numbers above are pre-P5;
the P5 sections describe the delta but the headline
file counts have not been recounted).

## Measurements (merged tree, this gate)

| gate | result |
|---|---|
| Sail typecheck + regen (`tools/sail-rust/regen.sh`, Sail 0.20.3/dune 3.25.0/z3 4.14.1) | pass, 6m11 wall; generated `src/isa/gen/phased.rs` 13,740 lines / 1,953,416 bytes (P4-lite: 13,455 lines / 1,586,874 bytes); sliced 12,547 -> 4,017 defs |
| check-regen byte-identity (`tools/sail-rust/check-regen.sh`) | pass, byte-identical, 343s (5m43) script-reported; first attempt lost its SSH session mid-run, remote process completed and reported identical |
| lint (`tools/lint-generated.py`) | PASS, 1.3s, no allowlist extension needed (1,598 allowlisted panic! sites in gen) |
| lint self-test (`--self-test`) | PASS, 3 clean + 25 planted violations caught |
| cargo test --locked (stable 1.100.1, Ratchet pin 9607ba7) | 91 passed / 1 ignored, 0 warnings, 4m08 wall (lib 12, isa_compute 5+1 ignored, isa_decode 2, isa_p2_harness 1, isa_p3_harness 3, isa_p5_fringe 9, isa_vector 15, lint_generated 2, storage_manager 42) |
| Ratchet driver (checkout at pin 9607ba7, `compiler/check.sh --manifest-path Cargo.toml`) | exit 0, 1m59 |
| Directed spec vectors | tests/isa_p5_fringe.rs (9 tests): decode selector cm vs c.fsdsp both XLENs, full rlist x spimm stack matrix with packed register order, spec examples, popretz result/misalignment data flag, all sreg fields both move directions, jt/jalt index boundary 31/32 and 255, MODE reserved, RV32 table entries, mnret MNPP/MNPV/MPRV/NMIE matrix, jvt/mn* CSR WARL, sinval alias + hinval distinction, ori_hint vs ori vs prefetch precedence, M5Op decode/effect, Zcf RV32 semantics + RV64 illegal |
| Vector directed | tests/isa_vector.rs 15 tests incl. vec_crypto decode/plan/dispatch-to-stub; rest-of-crypto illegal pins |
| Existing decode differential | genuine 0; cm.* pyisa-only cells in the zcmp combo (push 45, pop 34, popret 39, popretz 35, mvsa01 17) are reserved-encoding cells pyisa decodes loosely, classified enables divergence |
| Generic/secrets sweep (changed files) | clean: no host names/paths, no credentials; only generic hits (CI "No secrets" comment, $HOME/.opam in tier 3, identifier "tokens") |

Build-time note: cargo test wall is dominated by
compiling the 1.95 MB generated file plus Ratchet at the
new pin (cold); the test binaries themselves run in
seconds. The generated-code crate split (below) is the
known lever if this bites.

## Remaining

- Vector compute bodies (full P4): all 336 tags still
  assert-fail in compute; decode + vec_uop_plan are
  real. The nine Zvbb/Zvbc tags join the same stub
  surface.
- Generated-code crate split: `src/isa/gen/phased.rs`
  (13,740 lines / 1.95 MB) compiles inside the nova
  crate; splitting it into its own crate was recommended
  before P4 growth and is still open.
- Pillar 2 (Nova model vs original Sail cosim
  commit-stream compare): not started; pillar 1
  (refactor vs original Sail) differentials are the
  current evidence, plus directed vectors for the
  authored fringe where no upstream oracle exists.
- CI tier 3 dispatch untested on GitHub (above); tiers
  1-2 likewise first run at push.
- PATCHES.md inventory recount after P5 additions
  (above).
- NMI trap entry / Smstateen jvt gating / Zicfilp
  MNPELP restore: config-off or trap-entry machinery,
  mirroring MRET; revisit only if the config changes.

## Recommendation

Commit in slices, then push, then dispatch CI tier 3
once manually to verify the regen workflow end-to-end:

1. Sail fringe + phased layer + regen (Stream A+B model
   files, config/schema/project, PATCHES.md, generated
   phased.rs, src/isa seam, fringe/vector/decode tests)
   — or split A and B if review prefers; they share the
   generated file, so a split needs an intermediate
   regen per slice.
2. Lint (tools/lint-generated.py, tests/lint_generated.rs,
   tools/sail-rust/README.md lint section).
3. CI + pin bump (.github/workflows/ci.yml, Cargo.toml,
   Cargo.lock, README status/pin notes, this gate report).

Push after slicing; expect tiers 1-2 green at the
9607ba7 pin (both verified locally above). Dispatch
tier 3 manually after the push and treat its first run
as verification of the workflow itself. Do not move the
Ratchet pin past 9607ba7 without re-running tiers 1-2.
