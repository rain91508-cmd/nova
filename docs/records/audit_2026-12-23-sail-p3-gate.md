---
kind: audit
date: 2026-12-23
topic: sail-p3-gate
queue-id: none
blocks: []
supersedes: []
---

# Sail route P3 gate report (scalar FP F/D/Zfh/Zfa)

Status: P3 complete, all gates green (genuine mismatches 0),
uncommitted for review. Route: Sail ownership; P0+P1 and P2
gates PASS (docs/records/audit_2026-12-22-sail-p0p1-gate.md, docs/records/audit_2026-12-23-sail-p2-gate.md),
user ruled continue into P3 2026-12-22. HEAD 4d733b3 (P2).

## Verification pillars

1. Refactor vs original Sail (primary): phased FP compute +
   effect replay vs original upstream execute (1b). Pyisa
   secondary. The exact FP runtime additionally carries a
   direct differential vs pinned Berkeley SoftFloat (the
   oracle's own arithmetic), below.
2. Nova model vs original Sail cosim (standing): P3 sequence
   replay extends the P2 effect-replay precursor with FP
   state (fcsr accrual, FS/SD dirty, NaN-box through memory).

## Scope admitted

7 categories, 114 classes: FPU_RR 34, FPU_RI 15, FPU_FMA 12,
FPU_COMPARE 15, FPU_FLOAT_TO_INT 20, FPU_INT_TO_FLOAT 15,
FPU_FLI 3. Config F/D/Zfh/Zfhmin/Zfa on, Zfbfmin off: half
precision and the Zfa forms (fli/fminm/fmaxm/fround/
froundnx/fleq/fltq/fcvtmod.w.d/fmvh.x.d/fmvp.d.x) admitted,
no BF16. fmvh.x.d/fmvp.d.x are RV32-only and trap illegal
on RV64 (45 directed + 128 random trap rows). Decode
admission rises 269 -> 383 of the 919-class universe;
Decoded gains rs3 and FP imm (rm field / fli index). FP
loads/stores were admitted in P2. Zfinx/Zdinx/Zhinx
register-file variants not admitted (config-off).

## Compute API and legality boundary

compute_fpu_*(tag, ops, ctx) mirrors the pyisa FPU operand
shapes plus word, with the SysState snapshot in place of
the pyisa frm field: frm/fflags/FS read from ctx.fcsr /
ctx.mstatus. Returns result_0 (raw destination bits, H/S
NaN-boxed, W sign-extended), flags raised by the
instruction, and delta, the threaded post-state. The
model's own accrue_fflags (precise FS-dirty policy) and
dirty_fd_context are reused through the backend register
cut, so delta dirties FS/SD exactly when execute writes an
F register (X-destination forms dirty only via fflags
accrual); owner threads delta, no separate accrual step.
Execute clauses untouched.

Legality order: tag outside category is Uncovered; enables
legality mirrors the encdec guard after cut substitution
(cur.f/d/zfh/zfhmin/zfa, xlen for RV64-only L forms and
fmv.x.d/fmv.d.x, RV32-only fmvh.x.d/fmvp.d.x, hs.zvfh in
the fli.h guard as Sail writes it); then the P2 FS gate
(mstatus.FS=0 illegal, virtual vsstatus.FS=0
virtual-instruction); then rounding-mode legality
(instruction rm 101/110, or rm=dyn with frm in {101,110,
111} under Fcsr_RM_Illegal, is illegal). NaN-boxing follows
the model (invalid H/S box unboxes to canonical NaN;
fmv.x.w/h, fmvh.x.d read raw bits). Transcriptions that
remain: fclass one-hot over f_is_* predicates, fli
constant tables, fmin/fmax/fminm/fmaxm and fsgnj over
fle_*/fsplit/fmake, rm selection over snapshot frm.
fcvtmod.w.d reuses fcvtmod_helper. See sail/PATCHES.md.

## Exact FP runtime (SoftFloat replacement)

66 of the 67 softfloat_interface.sail vals are reachable
from the admitted slice; each is a backend primitive cut
lowering to crate::isa::pure::riscv_<snake_case> (contract
in the generated header and tools/sail-rust/README.md).
riscv_f32ToBF16 is unreachable (Zfbfmin off) and a named
backend lint error if called. No val is vector-only: the
vector FP modules use a 54-val subset of the same 66, so
P4 needs no new runtime entry points.

Implementation (src/isa/runtime.rs, #[ratchet::cl_pure]
pub mod pure, re-exported via src/isa/pure.rs together
with the __cl_summary_riscv_* descriptors the generated
call sites resolve): exact integer core, no host FP, no
heap. Finite operands unpack to sign + <=53-bit
significand + LSB exponent; add/sub/FMA align exact
significands in a fixed [u64; 72] magnitude, mul is exact
u128, div/sqrt produce >=62-bit floor significand plus
sticky from the exact remainder; one fp_round_pack rounds
once and derives OF/UF/NX. RISC-V SoftFloat configuration
replicated: rm encoding coincides (0 RNE..4 RMM), fflags
layout verbatim, tininess after rounding, canonical NaN
results (sign/payload discarded, NV iff sNaN input or
invalid operation), FP-to-int rounds then range-checks
(NV only, saturate; NaN -> max), round_to_int exact flag
gates NX (fround vs froundnx). Invalid rm reaching the
runtime (5/6/7 unresolved) is treated as RNE; phased
legality rejects it before any call, so the fallback is
unreachable from admitted compute (unverified, below).

Differential vs pinned Berkeley SoftFloat 3e (afdc157,
RISC-V specialization, as the oracle executes): 4,512,440
cases, 0 mismatches, plus 12 unit tests in-tree. Runtime
changes at integration were wrapping/indentation and two
const-path literals (u64::MAX/u128::MAX, cl_pure rejects
const paths) — no arithmetic change, so the differential
stands; unit tests re-ran green in the full suite.

## Gates (pillar 1 primary)

| gate | cells/jobs | genuine |
|---|---|---|
| Directed FP corpus vs upstream execute | 17,763 (45 traps) | 0 |
| Random FP corpus (seed 20261222) | 25,152 (128 traps) | 0 |
| Gates corpus (FS x priv x virtual, misa, rm/frm) | 1,446 (794 traps) | 0 |
| Effect-replay sequences (8 directed + 200 random) | 208 seq / 3,222 insts | 0 |
| SoftFloat differential (runtime vs Berkeley) | 4,512,440 cases | 0 |
| Decode differential | 165,536 words x 3 combos | 0 |

Comparison exact on destination writeback (NaN-boxed),
raised fflags and delta.fcsr accrual (frm preserved), trap
cause; sequences additionally on per-step kind/cause,
final fcsr, mstatus FS/SD, x/f files and memory writes.
Directed coverage: qNaN/sNaN payloads per operand
position, inf/zero/subnormal boundaries, improper
NaN-boxes (472 rows), rounding ties incl. overflow tie,
underflow tininess, div/sqrt specials, FMA cancellation
and inf cases, conversion saturation and 2^31/2^32/2^63/
2^64 boundaries, fcvtmod, fclass, fli all 32 indices x 3
formats, all rm 0-4 plus DYN x frm 0-4, preset-fflags
accrual. Gates: FS=0..3 x U/S/M every class, virtual FS
matrix, misa F/D cleared, rm=5/6, frm=5/6/7 with DYN
(trap) and static rm (retire). Corpus and oracle method:
tests/isa_vectors/fp_p3_MANIFEST.md; harness
tests/isa_p3_harness.rs.

Integration fixes, all at source: cl_pure wiring (runtime
FP section wrapped, summaries re-exported; the 66 E0425
were the only wiring errors); backend bits-literal width
suffix above i32 range (33 literal-out-of-range errors in
the fli.d table — bare literals in cast-afterwards match
arms fall back to i32; pattern literals not covered, none
currently exceed range); isa_decode admitted_tag +114 FP
classes; seq harness trap-entry mstatus mirror (MPP/MPIE/
MIE/MPV, as P2) and oracle boot a1=0x1000 init — the
first seq run's 5 diffs were exactly these two harness
obligations, zero phased divergences.

Model gates: cargo test 65 passed / 1 ignored, 0 warnings
(lib fp_tests 12, storage 42, isa_compute 5, isa_decode 2,
isa_p2_harness 1, isa_p3_harness 3); Ratchet driver exit
0 incl. generated code and runtime pure module; regen
byte-identity pass (Sail typecheck via regen, 4m07 regen /
4m23 check-regen); hand-written Rust in house style
(generated file unformatted per P2; HEAD hand-written
files are not rustfmt-default-clean either, so no rustfmt
pass was applied).

Pyisa secondary: 2,736 FPU vectors driven through upstream
as-encoded: agree 2,241 + agree@rv32 258; pyisa
IllegalInstFault agreeing with upstream trap 150 (reserved
rm); remaining divergences all classified, none
unexplained: result_diff + nan_box_input 7 and + rm_source
+ nan_box_input 5 (pyisa src_val garbage above the
NaN-box), pyisa packing exception vs upstream retire 27
(boxed S operand), RV32-only fmvh/fmvp upstream-trap@rv32
48. Ledger tests/isa_vectors/fp_p3_pyisa.jsonl. Sail wins.

## Measurements

| item | P2 | P3 |
|---|---|---|
| phased Sail | 2,066 lines | 3,113 lines (phased 2,323 + decode 790; +895/+152) |
| backend OCaml | 2,307 | 2,535 (+228: SoftFloat cut, literal suffix) |
| generated Rust | 11,936 lines, 1.41 MB | 12,817 lines, 1.52 MB, 1,173 pub fn |
| FP runtime | — | runtime.rs 164 -> 1,853 lines (pure module ~1,227 + tests) |
| harness | P2 difftest | +714 lines isa_p3_harness, +1,200 gen_fp_p3.py, corpus ~5.4 MB jsonl |
| build | ~85 s incremental lib | 69 s incremental lib (touch runtime.rs, dev); cargo test 1m05; driver release check 1m21 |
| FP compute | — | fadd.d 438, fdiv.d 168, fmadd.d 453 ns/op (release, 4M ops over 1,024 normal operand pairs, black_box; add/FMA pay the [u64; 72] alignment) |

Build time remains the main price. Crate-split
recommendation: split generated code + FP runtime into
their own crate (nova-isa) before P4 — gen is 1.52 MB /
12.8k lines and every hand-written touch already pays a
~69 s whole-crate rebuild; P4 vector growth lands in the
same module. Split cost is a Cargo.toml/workspace edit
plus path renames (crate::isa::pure contract becomes
nova_isa::pure); do it as its own change, not folded into
P4. Not done here. FP perf is not gated; if CL simulation
throughput needs it, a narrow fast path (u128 alignment
when exponent difference is small) is the obvious lever,
priced separately.

## Re-priced remaining (estimates)

| phase | was | re-priced | basis |
|---|---|---|---|
| P4 vector + 122 boundary | 2.5-4 wks | 2.5-4 wks | unchanged: no new SoftFloat entry points needed (54-val subset); variable-width lowering still unproven; crate split recommended first |
| P5 fringe + CI | 1-2 wks | 1-2 wks | unchanged: mnret/Zcmp/Zcmt/sinval partly settled; Zvbc/Zvbb decision; BF16 runtime fn already written (riscv_f32_to_bf16) if Zfbfmin admitted |
| total | 5.5-10 wks | 3.5-6 wks | P3 landed inside its 2-4 wk envelope |

## Risks and unverified

- Invalid rm fallback in the runtime (treated as RNE) is
  unreachable from phased legality and unverified against
  SoftFloat; a direct runtime caller must resolve DYN and
  reject 5/6, as phased does.
- Execute-only stepping both sides: no fetch, interrupt
  dispatch, triggers, minstret increment. G-stage FP
  sequences not run; virtual FS gate is directed +
  gates-corpus coverage. Trap-entry mirror in the seq
  harness covers mstatus fields only (mepc/mtval not
  compared).
- Pattern literals above i32 range would hit the same
  backend literal bug the expression fix closed; none in
  the current slice, P4 vector patterns may add some.
- SysState owner burden unchanged from P2 (enables.cur
  derivation, snapshot coherence); FP adds fcsr/FS fields
  the owner must stamp per call.
- Generated file unformatted long lines; compile time
  grows (crate split, above).

## Recommendation

Continue into P4 (vector + boundary), with the crate
split as a separable first step. Scalar FP — the last
SoftFloat-dependent slice — landed with exact arithmetic
owned in-tree, zero genuine mismatches across 44,361
oracle vectors, 208 sequences and 4.51M SoftFloat cases,
and no new runtime surface needed for vector FP.

Open decisions: (1) generated-code crate split before P4
(recommended above); (2) Zvbc/Zvbb admission (P5);
(3) commit P3 in slices + push, as P0+P1/P2.
