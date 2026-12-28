---
kind: audit
date: 2026-12-28
topic: sail-isa-integration
queue-id: none
blocks: [SailPhasedISA, DecodeCL, FUPoolCL, CommitCL]
supersedes: []
---

# Sail generated code integration + HW-friendliness (Nova de64b26)

## Verdict
HW-friendly as CL pure functions, not as synthesizable RTL datapath. Integration is disciplined: generated code is stateless, allocation-free, width-typed, lint-gated. But semantics are instruction-granular (whole compute_* per category), i128-heavy, panic-bearing, loop-bearing — a golden ISA oracle inside the model, not a hardware structure. FO4 pricing does not apply to it; it applies to where CL calls it (decode/FU/commit paths inherit its combinational depth if ever synthesized literally, which they must not).

## Pipeline
- Source: sail/model/ (upstream Sail RISC-V, patched; PATCHES.md) + sail/model/phased/{phased,phased_decode}.sail hand-written phased layer.
- Backend: tools/sail-rust/plugin/rust_backend.ml OCaml Sail compiler plugin, --rust target, callgraph slice to entry fns, primitives as cuts.
- Output: src/isa/gen/phased.rs 14,408 lines, checked in, byte-identity gate check-regen.sh (regen 5-13min, CI/nightly cadence, not per-commit); lint-generated.py cheap gate in cargo test.
- Config: config/nova_rv64.sail.json -> tools/gen_isa_config.py -> src/isa/gen/isa_config.rs 346 lines.
- Seam: src/isa/pure.rs 194 lines re-export; src/isa/runtime.rs 1,864 lines exact SoftFloat FP runtime; src/isa/mod.rs admission census 726 tags.

## Integration points
- Generated inside #[ratchet::cl_pure] module pure (phased.rs:75); CL actions call pure::compute_*/decode_snapshot.
- Decode: src/cl/decode.rs:344 decode_snapshot; rename.rs:126,147.
- Execute: fu_pool.rs compute_* per category; commit.rs:271 compute_trap_entry, :1088 eligible interrupt.
- Interface form: snapshot in (Enables, SysState, operands struct), typed effect/result out (LoadRequest/StoreWrite/CsrEffect/...). No global state reads: currentlyEnabled/hartSupports/xlen cut to Enables fields; misa rebuilt from Enables; privilege pinned Machine in slice.
- Two-phase memory: compute_lsu_* legality/EA only, load_result completion; no translation/PMP/trap-entry decision inside phased.

## HW-friendly properties
- No heap/dyn/alloc/String/Vec/Box in generated+seam (lint-enforced: no format!, unsafe, static mut, std paths, host FP).
- Width truth mostly: bits(n<=128)->u8..u128, vector->[T;n], structs/enums typed; wrapping_* only arithmetic idiom.
- Pure functions of snapshot: deterministic, replayable, formal/CL friendly; encdec patterns emitted from Sail verbatim, no duplicated decode tables.
- Admission explicit: DecodeStatus admitted/non-admitted/illegal, enumerated census (726 tags: 390 scalar + 336 vector). Vector compute bodies are implemented (LMUL>1 multi-uop splitting, slide/gather/compress, RVV fixes landed 2026-12-28); ACT4 cosim regression passed 2839/2839 (run 52325885867). Remaining panic sites are non-exhaustive match guards, not stub bodies.

## Not HW-friendly
- i128/u128 pervasive: 1,203 mentions — Sail int/range/nat lower to i128; far wider than any datapath, synthesis would explode.
- 433 panic! sites (allowlisted match fallthrough/reserved guards): control flow assumes unreachable, HW needs total functions.
- 34 while/loop sites: unbounded-looking iteration from Sail helpers, no cycle bound stated.
- Whole-instruction granularity: compute_* does legality+EA+effect in one combinational blob; no pipeline staging, no FO4 budget, common-case merge points everywhere if taken literally.
- SysState snapshot copying: wide struct passed by value per call — fine in model, not a HW interface; carriage cost unpriced.
- FP via SoftFloat runtime calls (riscv_f64_add etc): exact semantics, multi-cycle HW unit in reality, single call in model.
- Regen cost/toolchain: Sail+dune+z3, minutes; generated file review-hostile (14k lines), trust rests on byte-identity + lint + cosim, not reading.

## Bottom line
Right shape for ISA ownership/cosim pillar: one Sail truth, pure snapshot interface, CL-callable. Wrong shape to synthesize: treat compute_* as specification of FU/decode behavior, implement HW structures separately and verify against it (ACT4/cosim), never inline literally into a timed path.
