# Spec set registry

One consolidated spec set is the behavior truth. Spec sets nest by
level under `docs/spec/`; one project dictionary
(`PROJECT_DICTIONARY.md`) and this registry serve all sets. A new spec
set is a new subfolder plus a registry entry here (set name, level,
reference prefix), never a new top-level folder.

Reference direction: a lower set references an upper set by set name,
section, and identifier. An upper set references a lower set only as a
decomposition pointer, never restating mechanism. Numbering is
independent per file; gaps are preserved. The set name appears in
every cross-set reference.

LSQv2 source-set retirement (2026-12-30, ruling a): the Block set below is the sole LSQv2 spec. The former source set and its coverage ledger are frozen archive in nova-docs. Rulings land in this set plus records/ADR only.

## Registered sets

| set name | level | folder | reference prefix | contents |
|---|---|---|---|---|
| Top | top | `docs/spec/top/` | `Top` | Empty (placeholder only). No top-level spec exists yet; the O3 Execution parent spec named by block specs is not in this repo. |
| Block | block | `docs/spec/block/` | `Block` | 33 files: the LSQv2 block spec, its sub-block specs, the testbench-injection spec, the Frontend parent spec, the BACv2 spec, the BPredUnitv2 spec with its BTBv2, CPredv2, TAGEv2, RAS, and IndirectPred sub-block specs, the FTQ, Fetch, TraceCache, Decode, Rename and Dispatch specs, the ICache spec, the L1DCache spec, the PL2 spec, and the MMU spec. Sub-block specs live in this folder. Cross-references in the set use the form `Block §<section>` for the LSQv2 block spec, `Frontend §<section>` for the Frontend parent, `BACv2 §<section>`, `BPredUnitv2 §<section>`, `BTBv2 §<section>`, `CPredv2 §<section>`, `TAGEv2 §<section>`, `RAS §<section>`, `IndirectPred §<section>`, `FTQ §<section>`, `Fetch §<section>`, `TraceCache §<section>`, `Decode §<section>`, `Rename §<section>`, `Dispatch §<section>`, `ICache §<section>`, `L1DCache §<section>`, and `PL2 §<section>`, and `MMU §<section>` for those specs, and the sub-block name (for example `PSQ §<section>`, `Parent §<section>`) within the set. |
| SubBlock | subblock | `docs/spec/subblock/` | `SubBlock` | Empty (placeholder only). Sub-block specs currently live in the Block set folder; no file has moved here yet. |

## Planned Block files

No planned Block files stand open. The Frontend child specs are
in the set. The ICache, L1DCache, PL2 and MMU neighbour specs are in the set. Rename and Dispatch cover admission, recovery and issue queue insertion.

## Pointers

- Terms: `PROJECT_DICTIONARY.md` in this folder. A term defined at
  top level is used below, not redefined.
- Decisions: `docs/adr/` (ADR set, supersession chain).
- History: `docs/records/` (landing/review/consolidation/audit/
  adjudication records; `INDEX.md` there is generated from record
  frontmatter by `tools/record_index.py`).
- Open work: `docs/queue.md`. Plans: `docs/plans/`.

This file is the registry only. It states no requirements of its own;
normative statements live in the spec files of each set.
