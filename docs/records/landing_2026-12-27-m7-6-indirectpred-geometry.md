---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: M7
blocks: [IndirectPred, BPredUnitv2]
supersedes: []
---

# M7-6 IndirectPred geometry

Ruling (owner, 2026-12-27): option (a), add geometry
parameters. The parity defaults are 256 entries, 4 ways,
and 12 tag bits. Each parameter is parameterizable.

Evidence: the source configuration carries those values.
The source derives the set count from entries and ways.
The source requires a power-of-two set count. The source
path history width is 12 bits. The migrated spec lacked
a path history width parameter.

## Sites

- IndirectPred section 2: four parameters added. The
  entry count defaults to 256. The associativity defaults
  to 4 ways. The tag width defaults to 12 bits. The path
  history width defaults to 12 bits.
- IndirectPred section 2 prose: the set count is derived.
  The parity set count is 64. The division is exact. The
  set count is a power of two.
- Queue M7 scope: the IndirectPred geometry item is
  removed. Remaining items stay open.

Sweep: geometry restatements checked by occurrence across
the frontend set. No other site stated an IndirectPred
entry count, associativity, or tag width.

## Judgment calls

- Parameter names take the existing Ind prefix of the
  same table. The values live in the table only. Prose
  states the derivation and the constraints.
- Exact division is stated with the derived set count.
  A remainder would make the derivation inexact. The
  power-of-two set count is the source requirement.
