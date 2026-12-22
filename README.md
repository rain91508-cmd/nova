# Nova

Cycle-level (CL) hardware models written in
[Ratchet](https://github.com/rain91508-cmd/ratchet), converted block by
block from an existing PyMTL3 CL model. Each converted block preserves
the source block's observable cycle-level semantics — interface timing,
ready behavior, allocation order — and carries its block-level tests
across with the same test names.

## Layout

- `src/cl/` — the CL model, flat. One file per source block, named after
  it with the `_cl` suffix dropped (`storage_manager.rs` converts
  `storage_manager_cl.py`).
- `tests/` — block-level tests, one file per converted block.

Shared non-CL code (ISA, testbench) will live outside `src/cl/` as it
arrives.

## Build and test

```sh
cargo test
```

The Ratchet dependency is pinned by exact revision in `Cargo.toml`;
the base toolchain is pinned by exact version in
`rust-toolchain.toml`.

With a Ratchet checkout available, also run its rustc driver check
over this crate (storage and purity enforcement beyond the macros):

```sh
<ratchet>/compiler/check.sh --manifest-path Cargo.toml
```

## License

BSD-2-Clause (see LICENSE). The vendored Sail model under sail/
is upstream riscv/sail-riscv, also BSD-2-Clause, with per-file
headers retained; see sail/PATCHES.md for provenance.
