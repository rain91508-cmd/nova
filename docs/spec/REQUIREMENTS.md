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

## Registered sets

| set name | level | folder | reference prefix | contents |
|---|---|---|---|---|
| Top | top | `docs/spec/top/` | `Top` | Empty (placeholder only). No top-level spec exists yet; the O3 Execution parent spec named by block specs is not in this repo. |
| Block | block | `docs/spec/block/` | `Block` | 17 files: the LSQv2 block spec, its sub-block specs, the DTLBProbe sub-block spec, the testbench-injection spec, and the Frontend parent spec. Sub-block specs live in this folder. Cross-references in the set use the form `Block §<section>` for the LSQv2 block spec, `Frontend §<section>` for the Frontend parent, and the sub-block name (for example `PSQ §<section>`, `Parent §<section>`) within the set. |
| SubBlock | subblock | `docs/spec/subblock/` | `SubBlock` | Empty (placeholder only). Sub-block specs currently live in the Block set folder; no file has moved here yet. |

## Planned Block files

These files are planned. They are not in the set yet. Each planned
name is its reference prefix when the file lands.

| planned file | reference prefix | parent |
|---|---|---|
| `BACv2_Block_Spec.md` | `BACv2` | Frontend |
| `BPredUnitv2_Block_Spec.md` | `BPredUnitv2` | Frontend |
| `BTBv2_SubBlock_Spec.md` | `BTBv2` | BPredUnitv2 |
| `CPredv2_SubBlock_Spec.md` | `CPredv2` | BPredUnitv2 |
| `TAGEv2_SubBlock_Spec.md` | `TAGEv2` | BPredUnitv2 |
| `RAS_SubBlock_Spec.md` | `RAS` | BPredUnitv2 |
| `IndirectPred_SubBlock_Spec.md` | `IndirectPred` | BPredUnitv2 |
| `FTQ_Block_Spec.md` | `FTQ` | Frontend |
| `Fetch_Block_Spec.md` | `Fetch` | Frontend |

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
