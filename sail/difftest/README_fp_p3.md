# P3 FP differential (stream C extension)

FP verification for the P3 phased categories, following the P1/P2
pillar-1 method: expected outcomes from the **original upstream
Sail execute** (unrefactored), phased compute compared mechanically.

- Corpus generator + oracle + pyisa classifier:
  `tests/isa_vectors/gen_fp_p3.py`
- Vectors: `tests/isa_vectors/fp_p3_{directed,random,gates,seq,
  pyisa}.jsonl`, manifest `tests/isa_vectors/fp_p3_MANIFEST.md`
  (counts, coverage, rerun, SoftFloat/TestFloat availability).
- Phased-side harness: `tests/isa_p3_harness.rs` (corpus self-check
  plus compute + sequence replay against the landed stream-A API:
  no frm operand, `{result_0, flags, delta}` results; see its
  header).

The oracle reuses the P2 job protocol and driver
(`tools/phased-difftest/drive_p2.cpp` + `build_p2.sh`, built
against the original upstream tree — see
`tools/phased-difftest/README.md`), one job per vector: injected
priv/FS/misa/fcsr state, f1-f3/x1-x2 sources, f4/x4 dest sentinel,
execute-only step; expected = dest writeback + final fflags or
trap cause. Sequences replay FP + fcsr-CSR + FP load/store streams
against upstream per-step outcomes and final architectural state.

Decode differential unchanged: `cargo test --test isa_decode`.
