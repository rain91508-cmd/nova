---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: M7
blocks: [FTQ, BACv2, BPredUnitv2, Frontend, IndirectPred]
supersedes: []
---

# M7-7 Row index width

Ruling (owner, 2026-12-27): option (a), derived width,
absent out of band. `BBRowIdxWidth` equals
`log2(BBRowDepth)`. The parity width is 6 bits at depth
64. Absence carries no sentinel value. Validity stands
apart from the index.

## Sites

- FTQ section 2: the fixed 8-bit `BasicBlockIdxWidth`
  parameter is removed. `BBRowIdxWidth` stands as a
  shared derived width. The home is BPredUnitv2 section 4.
- FTQ sections 3.1 and 4.1: `ftq_bb_idx` and `bb_idx`
  widths conform to `BBRowIdxWidth`.
- FTQ section 4.1: absence is out of band. No sentinel
  states absence. The checkpoint index value -1 is a
  separate encoding. That encoding states no checkpoint
  allocation (BPredUnitv2 section 3).
- FTQ section 4.5: the flush mask width equals
  `BBRowDepth`. One bit stands for one row. The parity
  mask width is 64 bits. The old 8-bit row statement is
  removed.
- BACv2 section 2: the width row is a shared reference.
  The derivation lives at the BPredUnitv2 section 4 home
  only.
- Queue M7 scope: the row index width item is removed.
  The IndirectGHRWidth item below is added. Remaining
  items stay open.

Sweep: `BasicBlockIdxWidth` occurs zero times in the
spec set. `BBRowIdxWidth` occurs 13 times. The
derivation `log2(BBRowDepth)` occurs once, at the home.
No 8-bit row statement remains in FTQ.

## IndirectGHRWidth check

Verdict: not a migration conflation. The value stands.
An owner decision is still open.

Evidence: the source spec states `IndirectGHRWidth` 12.
The source parameter table also states 12. That
parameter has no consumer in the source model. The
instantiated indirect predictor hardcodes a GHR width
of 20. The path history width is 12 in both forms.
The migration carried the source spec value faithfully.

Judgment: the spec value 12 is left unchanged. A change
to 20 would overrule the source spec, not repair the
migration. The divergence is a source spec against
instantiated model question. M7-6 took instantiated
geometry values. That precedent points to 20. The
source spec text points to 12. Queue M7 now carries
the item for an owner ruling.

## Judgment calls

- BPredUnitv2 owns BB rows. The width derivation home
  is BPredUnitv2 section 4 notation. BACv2 and FTQ
  reference that home.
- The flush mask width follows the depth, not the
  index width. One bit per row needs `BBRowDepth`
  bits. The old statement tied the mask to the fixed
  8-bit index form.
