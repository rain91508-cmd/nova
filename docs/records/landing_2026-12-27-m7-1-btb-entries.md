---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: M7
blocks: [Frontend, BTBv2]
supersedes: []
---

# M7-1 BTBEntries meaning

Ruling (owner, 2026-12-27): "(a) BTBEntries = window entries
total (64x16x4)". The recommendation was (c) geometry only.
The owner chose (a).

## Sites

- Frontend section 2: `BTBEntries` row now states total window
  entries, derived, with reference to the BTBv2 home.
- BTBv2 section 2: `btbWindows` 64, `num_sets` 16, and `ways` 4
  are the primary geometry. `BTBEntries` is derived as
  `btbWindows * num_sets * ways`. Parity value 4096.
- BTBv2 section 4.1: storage statement conformed. Each way of
  each set holds `btbWindows` entries.
- Queue M7 scope: BTB capacity item removed. Remaining items
  stay open.

Sweep: `BTBEntries` and `btbWindows` occurrences in the frontend
set checked by occurrence count. No other restatement site
exists. BACv2 capacity-accounting mention names ownership only
and needs no change.

## Judgment calls

- Primary versus derived: geometry parameters are primary and
  `BTBEntries` is derived. The ruling formula fixes the product.
  A derived total cannot disagree with the geometry.
- `num_sets` promoted from indexing notation to a named
  parameter row at parity default 16, because the derivation
  needs a named factor.
- `btbWindows` meaning restated as entries in one way of one
  set, the reading the ruling formula requires.
