---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: none
blocks: [Frontend]
supersedes: []
---

# Spec migration M0 — dictionary, registry, Frontend parent

Status: **landed uncommitted, for owner review. No code changed.**

## Ruling

Owner, 2026-12-27: "Accept D1-D7 recommendations, start M0." The
accepted recommendations: D1 instruction cache is a second slice,
out of the first target. D2 Frontend parent migrates now, thin.
D3 testplans stay private in the companion docs repo. D4 RAS and
indirect predictor get own sub-block files in a later slice. D5
sub-block files live in `docs/spec/block/`, per the LSQv2 precedent.
D6 v1 BAC and BPredUnit specs retire in place in the companion repo.
D7 gated Fetch-to-Decode and SMT statements migrate as source truth
with a queue flag, in the Fetch slice; A7 stays open and unresolved
in spec text.

## Sources

Frontend parent source (988 lines) in the companion docs repo,
self-declared superseded on predictor, BAC, and BTB statements by
the live v2 pair. Shared concepts from the BAC v2 source section 0
(1,099 lines), which the BPU v2 source (2,127 lines) includes by
reference; the dictionary is now the single home, ending the
duplication. Shared parameters from the Frontend source section 8,
stated at source defaults and configuration space per the
configuration-parity ruling; current composed values are queue
items, not spec. Form reference: the LSQv2 spec set.

## Sites

- `docs/spec/PROJECT_DICTIONARY.md`: header re-scoped; frontend
  terms section added; four prohibited terms added with Frontend
  section 5 as home.
- `docs/spec/block/Frontend_Block_Spec.md`: new thin parent —
  decomposition, shared parameters, shared flows, prohibitions.
  No child mechanism restated.
- `docs/spec/REQUIREMENTS.md`: Block set now 17 files; planned
  child files registered with reference prefixes.
- `docs/queue.md`: migration section M1–M5 added, separate from
  the 125 parity count.
- `docs/records/INDEX.md`: regenerated.

## Dictionary collision audit

- checkpoint: no prior entry. Frontend sense registered; rename
  sense named as different, not registered (no spec in set uses it).
- squash, commit, bank, drain: prior LSQv2 senses stand. Frontend
  uses squash and commit in the registered senses. Bank is barred
  from predictor use in a dictionary note. Drain is not used.
- window: no prior entry; frontend key-range sense registered.
  Queue-window prose in LSQv2 files uses the plain word, not the
  term; flagged for the M5 both-ways audit.

## Judgment calls

- Frontend terms stand in their own dictionary section with homes,
  not interleaved alphabetically, while child specs are pending.
  Strikeable; M5 can interleave.
- Decode listed as neighbour in the decomposition, not a planned
  file; its migration target is later and unscoped.
- `history image` registered beyond the tasked list; the parent
  spec uses it and the source concept needs a home.
- Parameter table carries defaults only; ranges beyond the source
  table (predictor geometry, table sizes) belong to child specs.

## What M1–M4 still owe

M1 BACv2 and M2 FTQ are parallel-clean next. M3 BPredUnitv2 with
five sub-block files is the long pole. M4 Fetch folds the delta
and carries the D7 queue flag. Each slice strips provenance,
states parity configuration, and leaves code divergences in the
parity queue. M5 closure audit checks references both ways.
