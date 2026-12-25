# Nova

Cycle-level (CL) hardware models written in
[Ratchet](https://github.com/rain91508-cmd/ratchet), converted block by
block from an existing PyMTL3 CL model. Each converted block preserves
the source block's observable cycle-level semantics — interface timing,
ready behavior, allocation order — and carries its block-level tests
across with the same test names.

Nova also owns the ISA layer: a phased (pure compute/decode) RISC-V
model generated from a vendored, pruned fork of the Sail RISC-V model
(`sail/`, upstream riscv/sail-riscv, BSD-2-Clause; see
`sail/PATCHES.md` for provenance and the prune record). The Sail
phased layer is the source of truth; the generated Rust is checked in
and a byte-identity regen gate rejects hand edits.

## Status

ISA phased layer, by phase (gate reports in `docs/records/audit_*-sail-p*-gate.md`):

- Scalar integer/control (P1): 9 categories, 166 classes,
  all implemented (`cm.jt`/`cm.jalt` landed with P5 below).
- Scalar memory/CSR/system (P2): 10 categories, 103 classes
  (LSU int/FP, AMO, LR/SC, CSR, fence, SYSTEM_PRIV), all admissible
  (`mnret` and the four Zcf RV32 FP forms landed with P5 below). Memory is two-phase: compute returns a typed effect,
  a completion function owns the data semantics.
- Scalar FP (P3): 7 categories, 114 classes (F/D plus Zfh half and
  Zfa forms; Zfbfmin is config-off, no BF16 class is admitted).
  SoftFloat lowers to an exact-integer FP runtime — no host FP.
- Vector (P4-lite): decode partition plus per-register uop interface
  stubs. 336 funct-expanded tags in 5 categories (compute 316,
  extract 4, load 7, store 6, config 3). Vector compute bodies
  are assert-fail skeletons that panic naming their category — no
  vector semantics yet; decode and `vec_uop_plan` are real.
- Fringe (P5): scalar admission 383 -> 390 and vector tags
  327 -> 336, for decode admission of 726 classes in total
  (390 scalar + 336 vector). Real semantics for the Zcmp stack/
  double-move and Zcmt table-jump classes (8), `mnret` (Smrnmi),
  `ori_hint` (distinct tag, ori semantics), and the Zcf forms on
  RV32 (illegal on RV64); gem5 M5Op is a decode-only pseudo tag
  plus owner effect; pyisa `sinval_vvma` is Sail SINVAL.VMA (no
  distinct encoding, delta 0). Zvbb/Zvbc partially restored from
  the Sail pin: `vandn`/`vwsll`/`vclmul`/`vclmulh` (9 tags) decode
  and plan as vector stubs; the rest of vector crypto stays
  pruned and decodes illegal. See `docs/records/audit_2026-12-23-sail-p5-gate.md`.

CL model: `storage_manager` is converted and tested; further blocks
convert one at a time.

## Layout

- `src/cl/` — the CL model, flat. One file per source block, named
  after it with the `_cl` suffix dropped (`storage_manager.rs`
  converts `storage_manager_cl.py`).
- `src/isa/` — the phased ISA layer. `gen/phased.rs` is generated
  from the Sail phased layer and checked in; `runtime.rs` is the
  exact FP runtime; `pure.rs` re-exports both under the `pure` path
  CL actions call.
- `sail/` — vendored Sail RISC-V model (pinned upstream commit,
  pruned; `sail/PATCHES.md` is the inventory) plus the Nova phased
  layer in `sail/model/phased/` and the Nova config in
  `sail/config/nova_rv64_v128_e64.json` (RV64, VLEN=128, ELEN=64).
- `tools/sail-rust/` — the Sail-to-Rust backend (OCaml plugin) and
  the regen / byte-identity scripts.
- `tests/` — block-level tests, one file per converted block, plus
  ISA compute/decode/vector tests and harnesses.
- `docs/` — phase gate reports, design records, and the Sail ISA integration & single-source `sail.json` tracker (`docs/records/audit_2026-12-25-sail-isa-integration.md`).

## Build and test

```sh
cargo test --locked
```

The Ratchet dependency is pinned by exact revision in `Cargo.toml`;
the base toolchain is pinned by exact version in
`rust-toolchain.toml` (stable 1.100.1; rustup installs it on first
use). No Sail/OCaml toolchain is needed for this: the generated ISA
code is checked in.

With a Ratchet checkout at the pinned revision available, also run
its rustc driver check over this crate (storage and purity
enforcement beyond the macros; the driver builds on Ratchet's pinned
nightly with `rustc-dev`):

```sh
<ratchet>/compiler/check.sh --manifest-path Cargo.toml
```

The `Cargo.toml` Ratchet pin was bumped with P5 to
`9607ba7510a1a60807145d249c77e4e4379acd84`: the driver at the
previous pin rejected the generated ISA code (unchecked-shift
errors), while the driver at this pin passes over the P5 tree.

CI (`.github/workflows/ci.yml`) runs both of the above on every push
and pull request: tier 1 `cargo test --locked`, tier 2 the driver
check with Ratchet checked out at the `Cargo.toml` pin.

## Regenerating the ISA layer

Only needed after touching `sail/model/phased/` or
`tools/sail-rust/`. Prerequisites: Sail 0.20.3 and dune from opam
under OCaml 5.3.0 exactly (the backend plugin links Libsail; Sail
upgrades are backend-maintenance events), and `z3` on `PATH`.

```sh
tools/sail-rust/regen.sh        # writes src/isa/gen/phased.rs
tools/sail-rust/check-regen.sh  # byte-identity gate
```

See `tools/sail-rust/README.md` for the backend contract. The regen
gate is CI tier 3, manual-only (`workflow_dispatch`): a cold
OCaml/Sail opam build is tens of minutes and the regen itself is
~5 minutes, while tiers 1–2 already build and check the checked-in
generated code on every push.

## License

BSD-2-Clause (see LICENSE). The vendored Sail model under `sail/`
is upstream riscv/sail-riscv, also BSD-2-Clause, with per-file
headers retained; see `sail/PATCHES.md` for provenance.
