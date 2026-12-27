---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: M7
blocks: [Frontend, BPredUnitv2, TAGEv2]
supersedes: []
---

# M7-2 History depth

Ruling (owner, 2026-12-27): "(b) One depth: both 64".
`MaxBPUHistoryDepth` 64 and `BBRowDepth` are one depth.
`BBRowDepth` conforms to 64. The prior value was 32.

Pose correction: the first recommendation was (a) distinct
depths, checkpoint depth 64 and BB rows 32. An owner probe
established that one checkpoint pairs with one BB row.
`CkDepth` already equaled `BBRowDepth`. Distinct depths cannot
hold under that pairing. Recommendation (a) was withdrawn.
The corrected pose offered one depth at 64 or at 32.

## Sites

- BPredUnitv2 section 2: `BBRowDepth` default is now
  `MaxBPUHistoryDepth`. Prose states one depth bounds rows and
  checkpoints. Parity depth is 64.
- TAGEv2 checkpoint store: default depth 32 conformed to 64.
  Depth already equaled `BBRowDepth` by statement.
- Frontend section 2: `MaxBPUHistoryDepth` 64 unchanged. It is
  the shared home of the parity value.
- Queue M7 scope: history depth item removed. Remaining items
  stay open.

Sweep: `BBRowDepth` (9 occurrences), `MaxBPUHistoryDepth`,
`CkDepth`, and history-depth phrasing checked across the
frontend set and dictionary by occurrence count. RAS and
IndirectPred checkpoint depths already equal `BBRowDepth`.
CPredv2 references `CkDepth` at its home. Dictionary history
depth definition carries no value. No other 32-row restatement
exists. `RASDepth` 32 is a separate structure.

## Width interaction

`BBRowIdxWidth` is `log2(BBRowDepth)` (BACv2 section 2,
BPredUnitv2 section 4). `CkIdxWidth` is `log2(CkDepth)`.
Depth 64 gives a derived index width of 6 bits. Depth 32 gave
5 bits. The derivation statements needed no edit. The M7 row
index width item stays open. Field width and absent-value
encoding are not prejudged by this landing.

## Judgment calls

- `BBRowDepth` is stated as equal to `MaxBPUHistoryDepth`,
  not as a second literal 64. One depth has one value home.
- Derived 6-bit index width is recorded here only. Spec text
  keeps the `log2` derivation until the row width item rules.
