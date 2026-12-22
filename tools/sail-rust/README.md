# sail-rust: Sail -> Rust backend for the phased ISA layer

`plugin/rust_backend.ml` is a Sail compiler plugin (OCaml, Libsail
`Target` API) registering a `--rust` target. It slices the typechecked
model AST to the entry functions (`Callgraph.filter_ast_ids`, with
listed primitives as cuts), then emits Rust for the admitted subset:

- `bits(n<=128)` -> `u8/u16/u32/u64/u128`, `range`/`nat` -> `i128`,
  `int` -> `i128`, `vector(n,T)` -> `[T; n]` (literals reversed: Sail
  vector literals are indexed high-to-low), structs/enums/unions ->
  Rust structs/enums, `Ok*`/`Err*` outcome unions -> `Result<T, Fault>`.
- Primitive lowerings for prelude/model helpers (rotate, count_*,
  rev8/brev8, carryless multiply, sign/zero extend, subrange, concat,
  sbox table access, ...). Anything outside the subset is a lint error
  with a source location; silent skips are errors unless the definition
  is a listed primitive/cut. Entry functions must carry
  `$[nova {...}]` metadata, which is validated and emitted as a comment.
- Primitive-cut substitution for decode: `currentlyEnabled` /
  `hartSupports` calls and `xlen`/`log2_xlen`/`xlen_bytes` reads in
  sliced code are lowered to fields of an `enables: Enables` parameter
  threaded through sliced functions (the decode entry already takes
  it). State-reading encdec guard helpers (`get_sew`, `in32BitMode`,
  `virtual_memory_supported`, `zicfiss_xSSE`, `validDoubleRegs`) are
  cut to Enables fields the same way; `misa` reads are rebuilt
  from Enables bits and `cur_privilege` is pinned to Machine. Realised
  mapping backwards clauses (vector-concat patterns) lower to
  extraction bindings plus literal/sub-mapping conditions, so encdec
  patterns are emitted from Sail, never duplicated. This is what
  makes the generated `decode_snapshot` a pure function of its snapshot inputs while
  reusing Sail's `encdec`/`encdec_compressed` clauses verbatim.

## Regenerate / gate

    tools/sail-rust/regen.sh        # writes src/isa/gen/phased.rs
    tools/sail-rust/check-regen.sh  # byte-identity gate

Discovery is by env var (generic paths only): `SAIL`, `DUNE`,
`RUSTFMT` binaries (default: from `PATH`), `SAIL_MEMO_Z3_PATH` for the
z3 memo cache, `OUT` for the output path. `z3` must be on `PATH`.
Generated Rust is checked in unformatted (rustfmt is
pathological on the dispatch functions; see regen.sh); hand
edits are rejected by the byte-identity gate. Hex/bin bits
literals above i32 range are emitted with their Sail width
suffix (`0xbff0...u64`): in a context with no expected type
(match arms cast afterwards, e.g. the fli.d table) a bare
literal falls back to i32 and is out of range.

## FP runtime contract (P3)

SoftFloat vals (`sail/model/core/softfloat_interface.sail`)
are primitive cuts: a call `riscv_f32Add(rm, a, b)` in phased
Sail lowers to `crate::isa::pure::riscv_f32_add(rm, a, b)`.
The name is the Sail val in snake_case (`_` before an
uppercase letter following a lowercase letter or digit, and
in `f16/f32/f64round`: `riscv_f32MulAdd` ->
`riscv_f32_mul_add`, `riscv_f32roundToInt` ->
`riscv_f32_round_to_int`, `riscv_f32ToI32` ->
`riscv_f32_to_i32`, `riscv_f16Le_quiet` ->
`riscv_f16_le_quiet`). Types follow the bits mapping:
rm/fflags `bits(3/5)` -> `u8`, H/BF16 `bits(16)` -> `u16`,
S/W `bits(32)` -> `u32`, D/L `bits(64)` -> `u64`;
comparisons return `(u8, bool)`, everything else returns
`(fflags, result)`. The exact FP runtime implements these in
`src/isa/runtime.rs` inside a `#[ratchet::cl_pure] pub mod
pure`; `src/isa/pure.rs` re-exports them under the `pure`
path the generated code calls, the same convention as the
generated `compute_*` functions, together with their
`#[cl_pure]` summary descriptors (`__cl_summary_riscv_*`),
which the macro-emitted call-site lookup resolves under
that same path. 66 of the 67 vals are
admitted and listed with full signatures in the generated
header; `riscv_f32ToBF16` is a backend lint error (Zfbfmin
config-off, no admitted class reaches it), as is any
`riscv_*` name not in the interface file.
