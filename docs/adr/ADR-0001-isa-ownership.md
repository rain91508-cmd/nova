# ISA ownership and migration plan

## Headline

Nova takes over ownership of the RISC-V ISA definition: the `.isa`
source files and the generator that turns them into decode and
phased-compute functions. Nova becomes the canonical ISA definition.
The generator gains a Rust backend that emits Ratchet pure functions
into `src/isa/`; the Python backend is kept only as a frozen
semantic oracle during migration and retired at parity; the Codon
static backend is not carried over. The pyo3 model that previously
owned this code is deprecated: its copy is frozen, and ISA fixes land
in Nova first.

This document is the plan of record for that migration. It does not
itself move any code.

Counts and sizes below come from a first-hand census of the pyo3
tree at the freeze candidate (gem5 branch `pycpu`, commit
`539475dd30`), taken before this plan was written. Where a number
matters for a gate, the phase that relies on it re-measures it.

## 1. Vision and ownership principle

- **Nova is canonical.** The `.isa` files in this repository are the
  ISA definition. Decode behavior, instruction semantics, category
  shapes, and the coverage boundary are whatever Nova's generator
  emits and Nova's tests pin.
- **pyo3 is frozen and deprecated.** Its copy of the ISA definition
  receives no new ISA work. During deprecation, a fix that pyo3
  still needs is made in Nova first and backported only if it is
  critical to a still-running pyo3 flow; backports are recorded in
  both trees so the divergence set stays enumerable. Once pyo3 is
  retired, the divergence set is closed by definition.
- **Fix the source, never the generated code.** A semantics defect
  is fixed in the `.isa` file or the generator, then regenerated.
  Hand-edits to generated Rust are rejected by the regen gate (§6).
- **Drop the "py" prefix.** The generator is `isa-gen`, the model
  code is `src/isa/`. Names that say "py" describe the previous
  owner, not this one; they survive only in provenance notes and in
  the frozen oracle while it exists.
- **Ownership includes the boundary.** The 122 uncovered
  register-group/segment vector forms (§2) and known decode defects
  in the `.isa` sources become Nova work items, not a permanent
  exception registry inherited from elsewhere.

## 2. What is being taken over

Measured census at the freeze candidate:

| Asset | Size | Notes |
|---|---:|---|
| `.isa` sources included from `main.isa` | ≈14,250 lines | `decoder.isa` alone is 10,320 lines: decode tree plus inline semantics snippets |
| `.isa` files on disk but not included | ≈7,000 lines | Unconverted upstream C++ forms; not imported as live source (§5, Phase 0) |
| Generator parser (`isa_parser.py` + support) | ≈4,266 lines | PLY grammar; format/template bodies execute Python at generation time |
| Codon static backend | 4,419 lines | Precedent for backend size; not carried over |
| Helper libraries (`runtime.py`, `rvk.py`, `fp.py`) | 5,979 lines | Simultaneously Python oracle and translation source |
| Phase shapes (`phase_dataclasses.py`) | 831 lines | 34 category operand/result shapes; the ABI source of truth |
| Generated Python backend | 93,745 lines | 919 instruction classes; checked in; becomes the frozen oracle |
| Generated Codon module | 35,009 lines | 797 compute functions; not carried over |

Semantic state at freeze:

- **919 instruction classes** over **34 categories**, each with a
  pure phased `compute(operands) -> result` form. That phased shape
  is the asset; any Nova route consumes it rather than reinventing
  a taxonomy.
- **Coverage 797/919.** Every non-vector category is at 100%;
  vector is 404/526. The 122 uncovered classes are exactly the
  register-group/segment forms (112 segment loads/stores, 3
  whole-register group loads, 4 group stores, 3 register-group
  moves) whose multi-destination shapes the single-result contract
  cannot represent. Uncovered compute currently raises; there is
  no fallback.
- **VLEN = 128 is a generation-time constant**, stamped into the
  generated ABI manifest. Changing it is a regeneration plus
  downstream rebuild, not a runtime setting.
- **Only two runtime decode parameters** exist (`rv_type`,
  `enable_zcd`); every other extension is compiled into the decode
  tree unconditionally. Enable checks live in the model, not the
  ISA library. Nova keeps this split unless a phase below rules
  otherwise.
- **The Python backend is the semantic oracle.** No executable
  static-vs-Python differential harness exists in the source tree;
  historical differentials are records, not rerunnable gates. Nova
  must therefore capture its own golden vectors while the oracle
  is still live (§5, Phase 0; §6).

## 3. Target layout

```
nova/
  isa/
    riscv/*.isa            ISA source of truth (imported verbatim, then owned)
  tools/
    isa-gen/               generator: parser, Rust backend, regen check
  src/
    cl/                    Ratchet CL model (existing; flat, 1:1 stems)
    isa/
      mod.rs               Tag, Category, Fault, Decoded types; re-exports
      pure.rs              #[cl_pure] entry points: decode, compute dispatch
      runtime.rs           hand-written helpers: sext/mask, rounding, big-int
      gen/                 generated per-category compute + decode modules
  tests/
    isa_decode.rs          random-word decode differential
    isa_compute.rs         per-class compute differential vs golden vectors
    isa_vectors/           checked-in golden vectors captured from the oracle
  docs/
    ADR-0001-isa-ownership.md  this plan; provenance and divergence record
```

Justification, per directory:

- `isa/` at the top level, not under `src/`: the `.isa` files are
  the definition, not Rust source. They are inputs to a generator,
  reviewed as ISA semantics, and versioned like a specification.
- `tools/isa-gen/`: the generator is a build-time tool. It starts
  as Python because the parser being taken over is Python
  (≈4,266 lines) and rewriting it before the Rust backend exists
  would spend the migration budget on the wrong risk. It is not
  model code and is never linked into the simulator.
- `src/isa/` beside `src/cl/`: ISA compute/decode is shared across
  abstraction levels, so it does not live inside `cl/`. Generated
  code is quarantined in `src/isa/gen/` so hand-written and
  generated Rust are never confused in review; `pure.rs` and
  `runtime.rs` are the hand-written seam.
- `tests/isa_vectors/`: golden vectors are data captured from the
  oracle, checked in so semantics stay pinned after the oracle is
  retired (§5, Phase 4).

## 4. Target API shape

Phased compute is already pure — operands in, result out, no state.
The Ratchet form is therefore **pure functions, not components**:
no pending slots, no schedule, callable from any CL action.

```rust
// src/isa/pure.rs, inside a #[ratchet::cl_pure] module
pub fn decode(word: u32, rv_type: u8, enable_zcd: bool) -> Decoded;

pub fn compute_int_alu_rr(
    tag: Tag,
    ops: IntAluRrOperands,
) -> Result<IntAluRrResult, Fault>;
// ... one compute_<category> per category, 34 in total
```

Types and rules:

- `Tag` enumerates the 919 classes plus `Unknown`; `Category`
  enumerates the 34 phased shapes. Per-category operand/result
  structs mirror the phase dataclass shapes field for field, all
  fixed-size plain data (`Copy`), so they can cross CL action
  boundaries and be stored in component fields.
- `Decoded` is the snapshot shape the model consumes: tag,
  category, immediate, register specifiers, op-class and flag bits
  — the same information the previous snapshot tables carried,
  as a typed struct instead of packed integer slots.
- `Fault` is an enum (`IllegalInst`, `Breakpoint`, and
  `Uncovered(Tag)`). Faults are results, never panics and never a
  global fault slot; the previous seam's non-reentrant global does
  not carry over. An uncovered class returns
  `Fault::Uncovered(tag)` explicitly — visible at the call site,
  enumerable in tests, and retired class by class in Phase 3.
- **Numeric domain.** Scalar compute uses `i128`/`u128` with an
  explicit masking/sign-extension discipline where the Codon
  backend relied on arbitrary-width `Int[128]`; the emitter inserts
  wraps at the points the snippet semantics require, and
  `runtime.rs` owns the shared helpers. Vector values are
  `Bits<128>` at VLEN 128. FP exact arithmetic uses a fixed
  `[u64; 64]` big-int in `runtime.rs` (4096-bit exact domain,
  matching the previous backend's exactness) — Rust has no
  arbitrary-width integer type, so this type is hand-written,
  pure, and separately tested. No heap types anywhere in
  `src/isa/`; list-shaped results become fixed arrays with a
  length.
- **Generated code is checked in** (open decision §8, recommended
  here): reviewers see semantics changes as diffs, builds need no
  generator, and the regen gate (§6) proves the checked-in code is
  exactly what the `.isa` sources produce.

## 5. Migration phases

Each phase has an entry condition and an exit gate. A phase does
not start until the previous gate is green; gates are executable
checks, not reviews.

| Phase | Work | Exit gate |
|---|---|---|
| 0. Import | Verbatim import + oracle freeze + vector capture | Regen byte-identity inside Nova; vectors captured for all 797 covered classes |
| 1. Probe | Hand-emit one integer category + decode subset | `#[cl_pure]` + driver + compile-time verdicts recorded |
| 2. Rust backend | Emitter, staged by category group | Per-group differential vs oracle green; regen gate green |
| 3. Parity + boundary | 797/919 parity, then 122 group/segment forms, VLEN socket | Coverage registry empty or explicitly re-ruled; VLEN regen proven at a second value |
| 4. Retire | Remove Python + Codon backends from Nova | Golden vectors + external checks green with oracle absent |
| 5. Dialect | Restrict/enforce snippet subset; optional generator-in-Rust | Generator rejects out-of-dialect snippets with located errors |

### Phase 0 — verbatim import and oracle freeze

Import the included `.isa` tree (≈14,250 lines), the parser, the
helper libraries, the phase shapes, and the generated Python
backend, unmodified except for path/name adjustments recorded in
the import commit. The not-included upstream C++ `.isa` forms are
not imported as live source; if kept at all, they are kept as a
clearly marked reference snapshot. Record the freeze point (source
repository, branch, commit) in this document's provenance section
(§7) in the same commit.

Exit gate, all three:

1. Regeneration inside Nova reproduces the imported generated
   artifacts byte-identically (the existing regen-check discipline,
   ported).
2. Golden differential vectors are captured from the Python oracle
   while pyo3 is live: directed plus randomized operands for every
   covered class (797), and random-word decode vectors across both
   `rv_type` values and both `enable_zcd` values. Vector format is
   language-neutral data under `tests/isa_vectors/`.
3. The divergence/backport policy (§1) is in force from the import
   commit onward.

Phase 0 is the load-bearing phase: after pyo3 deprecation the
oracle is maintained by nobody, so anything not captured here is
re-derived later at full price.

### Phase 1 — probe

Hand-emit (or minimally generate) one integer category — integer
ALU register-register is the natural choice, 98 classes — plus the
decode path needed to reach it, in the exact target shape of §4.
The probe exists to kill unverified premises (§7) cheaply:

- Does `#[cl_pure]` checking accept generated-scale modules, and
  what module granularity does it need (one module, per-category
  modules, per-class functions)?
- Does the Ratchet driver check large generated code in acceptable
  time, and does it reject anything the emitter would naturally
  produce?
- Compile time and incremental rebuild behavior with tens of
  thousands of generated lines in the crate.
- Which snippet idioms (dynamic locals, sign dances, list results,
  helper-call shapes) Rust typing rejects, censused over the
  category rather than sampled.

Exit gate: a written verdict per premise, with measurements, and
any resulting change to §4 recorded in this document. A failed
premise re-prices Phase 2 before it starts; it does not get
discovered inside it.

### Phase 2 — Rust backend, staged

Build `tools/isa-gen/`'s Rust backend: AST-translate the generated
phased `compute()` bodies and the decode tree, as the Codon backend
did, emitting `src/isa/gen/`. Admission is by explicit allowlist
per category group, deferring loudly with located reasons — never
silently approximating a body the emitter cannot translate.

Stage order, each stage gated by §6 differentials before the next
begins:

1. Decode + snapshot for all 919 tags (including `Unknown`).
2. Integer, LSU, CSR, system, fence, Zcmp categories.
3. Scalar FP, including the `[u64; 64]` exact-arithmetic core and
   translation of the FP helper closure.
4. Vector categories (404 covered classes), including vector-FP
   mapping onto the exact FP core.

Helper libraries follow the same rule as before: the reachable
closure of the integer/crypto helpers is translated by the
backend; flat hand-written replacements are allowed only where
the source form cannot translate, each one named in the generator
and covered by the differential.

### Phase 3 — parity, boundary, VLEN

Parity is 797/919 with the differential green — the same coverage
the Codon backend had, no regression dressed as migration. Then,
as Nova-owned ISA work:

- The 122 register-group/segment forms: extend the result contract
  to multi-destination shapes (or rule a different contract), write
  the missing `.isa` semantics where bodies are stubs, and retire
  `Fault::Uncovered` class by class. Each retirement needs oracle
  vectors first; where no oracle exists (segment bodies are stubs
  upstream), semantics are authored against the RISC-V
  specification and checked against an external reference (§6).
- VLEN config socket: one configuration source threaded through
  parser, emitter, and `Bits<128>`-shaped types, proven by a
  throwaway regeneration at a second VLEN value that builds and
  passes its differentials. Model-side VLEN baking outside the ISA
  library is censused in this phase, not assumed.

### Phase 4 — retire the old backends

Remove the Python backend, the Codon backend, and the ctypes/dialect
seam concepts from the Nova tree. What remains: `.isa` sources,
`isa-gen` with the Rust backend, generated Rust, golden vectors.
Exit gate: full test suite and differentials green with the oracle
absent, plus external checks (§6) wired so semantics stay pinned
without it. The frozen oracle remains available in history; it is
not maintained.

### Phase 5 — snippet dialect

Restrict the snippet language to the subset the Rust backend
enforces: the generator rejects out-of-dialect constructs with
located errors at generation time, so snippets stop being "Python
that happens to translate" and become a defined language with a
checked boundary. Only after this is stable is rewriting the
generator itself in Rust worth pricing; it is optional and last,
because a build-time Python tool costs little and a parser rewrite
risks the semantics it parses.

## 6. Verification strategy

- **Differential vs oracle (Phases 0–3).** For every covered class:
  directed operands (boundaries, sign edges, NaN payloads and
  rounding modes for FP, element-width edges for vector) plus
  randomized operands, comparing every result field and the fault
  outcome against the Python oracle vectors captured in Phase 0.
  Decode: random 16/32-bit words plus directed encodings per class,
  across `rv_type` × `enable_zcd`, comparing tag and every
  `Decoded` field. A class is admitted to the allowlist only when
  its differential is green; coverage claims are counts of green
  classes, reconciled against the class list.
- **Regen gate (all phases).** Regenerating from `isa/` must
  reproduce `src/isa/gen/` byte-identically; CI fails on drift.
  This is what makes checked-in generated code safe.
- **Model-side gates.** `cargo test` green with zero warnings;
  Ratchet driver check clean on the Nova crate, including
  generated code. Generated code is held to the same purity rules
  as hand-written code — no exemptions by directory.
- **External checks (Phase 3 onward, load-bearing in Phase 4).**
  Golden vectors remain after oracle retirement; in addition,
  architectural tests (ACT4) and cosimulation against a reference
  simulator (Spike) through the converted core pin semantics
  independently of anything Nova generated.
- **CI shape.** Three jobs: regen check (generator + byte-compare),
  `cargo test` on the pinned stable toolchain, Ratchet driver
  check. No Codon toolchain, no bundled binary artifacts, no
  host-baseline gates — that whole class of build risk retires
  with the static backend.

## 7. Provenance, licensing, risks

### Provenance and licensing

- The imported `.isa` files carry BSD-style copyright headers
  (RISC-V Foundation, University of Virginia, and per-file
  holders). **Headers are retained verbatim on every imported
  file**, including after later edits; new Nova-authored `.isa`
  files carry Nova's own header once the license decision (§8) is
  made.
- The freeze point (source repository, branch, commit) and the
  import commit are recorded here when Phase 0 lands, together
  with any path/name adjustments made during import. The
  divergence/backport log (§1) lives in this section thereafter.
- Generated Rust files carry a header naming the generator, the
  `.isa` source, and "do not edit — regenerate", plus the same
  attribution the source files carry where the generator copies
  snippet text into output.
- **Nova's own license is still unchosen.** This plan does not
  choose it. It must be chosen before Phase 0 publishes imported
  code under Nova's name, because the import commit is the first
  point where Nova's license and the imported BSD terms sit side
  by side in one tree.

### Risks and unverified premises

Explicitly unverified at plan time; Phase 1 exists to settle the
first three:

1. `#[cl_pure]` and the Ratchet driver at generated scale
   (module granularity, check time, rejection surface).
2. Compile time of ~35k lines of generated Rust in the model
   crate, and incremental behavior when one `.isa` file changes.
3. Snippet-idiom census for Rust typing: how much of the 797
   bodies translates directly, how much needs emitter type
   inference, how much needs `.isa` source changes. The Codon
   dialect absorbed idioms Rust will reject; the size of that set
   is unknown until censused.
4. FP big-int core: correctness of a hand-written 4096-bit exact
   domain and its simulation performance. Mitigated by the FP
   differential (directed NaN/rounding vectors) and by keeping the
   exact-arithmetic surface small and separately tested.
5. Oracle capture completeness: vectors captured in Phase 0 are
   the only oracle after deprecation. A class or corner missed
   there is verified later only against external references.
   Mitigated by capturing per class with coverage reconciliation,
   not sampling.
6. VLEN change cost beyond the ISA library (model register-file
   widths and consumers) is not censused; Phase 3 prices it before
   promising the socket.
7. Generator-in-Python longevity: format/template bodies execute
   Python at generation time, so the `.isa` language is partly
   Python by construction until Phase 5. Accepted deliberately;
   the alternative (parser rewrite first) risks semantics for no
   model-side gain.

## 8. Open decisions

For the project owner; this plan recommends where it has a basis
and flags where it does not.

1. **Nova's license.** Unchosen. Needed before Phase 0 publishes
   the import. No recommendation recorded here.
2. **Generated code checked in vs build-time generation.**
   Recommended: checked in, with the regen gate (§4, §6). Builds
   stay generator-free, semantics changes review as diffs, and
   drift is a CI failure rather than a build difference. Build-time
   generation would make every consumer run the Python generator
   and hide semantics changes from review.
3. **Generator language, long term.** Python through Phase 4;
   Rust rewrite optional in Phase 5, priced then. Deciding now
   would price a parser rewrite before the backend it serves
   exists.
4. **CI timing.** Recommended: regen + `cargo test` + driver jobs
   land with Phase 0, so the import itself is gated; waiting until
   the Rust backend exists leaves the oracle freeze unguarded.
5. **Not-included upstream `.isa` forms** (≈7,000 lines): import as
   marked reference, or leave behind entirely. Recommended: leave
   behind; Nova's source of truth should contain only live source,
   and history retains the rest.

## 9. Pricing

Estimates, order-of-magnitude, grounded in the measured sizes in
§2 and the 4,419-line Codon backend precedent. They are estimates,
not commitments; Phase 1 measurements re-price Phase 2.

| Phase | Estimate | Basis |
|---|---|---|
| 0. Import + freeze + vectors | Days | Mechanical import; vector capture harness is the real work |
| 1. Probe | Days | One category (98 classes) + decode subset, hand-emitted |
| 2. Rust backend | Several weeks, staged | Emitter + runtime plausibly 5–10k lines; FP/vector-FP long tail |
| 3. Parity + boundary + VLEN | Weeks, separable | 122 forms need new result contract and some authored semantics |
| 4. Retire backends | Days | Deletion plus gate rewiring, once parity holds |
| 5. Dialect enforcement | Weeks, optional tail | Generator rejection surface + snippet cleanups it forces |

The expensive mistake this plan is shaped to avoid is discovering
a Phase 2 premise failure (purity at scale, compile time, idiom
census) after the emitter is built, or an oracle gap after pyo3 is
gone. Phase 0 and Phase 1 are cheap insurance against both, in
that order.
