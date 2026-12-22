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
Generated Rust is checked in and rustfmt-formatted; hand edits are
rejected by the byte-identity gate.
