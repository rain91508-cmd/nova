---
kind: landing
date: 2027-01-01
topic: broadcast-squash-scan-waive
queue-id: LSQ-40
blocks: [LSQv2_Block, LSQv2_LoadQueueReplay, LSQv2_LoadQueueRAR, LSQv2_LoadQueueRAW, LSQv2_StoreSetCL, LSQv2_MergeBuffer]
supersedes: []
---

# Broadcast squash scan waive

Human-ruled 2027-01-01, array read
audit, second tier 1-by-1: the
broadcast squash predicate scans
stand waived as a class. The user
ruled "Waive" against the
waive-or-pipeline choice for this
class. Baseline Nova 21cbca8,
clean tree. Uncommitted at
landing.

- Class form: a squash fan-out
  call presents one boundary to
  every entry of the receiving
  table in one pass. Each entry
  compares its own identity
  against the boundary,
  independently of every other
  entry. No entry reads another
  entry. No order stands between
  entries. The form is a
  broadcast predicate scan, not
  an ordered prefix scan and not
  a CAM search: no data reads
  out, and no winner selects.
  Block 0 I22 states the form.
- Sites and metrics at parity
  defaults, R1 for each site:
  LRQ squash mark, E60, B35,
  2,100 endpoints (LRQ 3.5);
  RAR squash mark, E96, B11,
  1,056 endpoints; RAW squash
  mark, E56, B11, 616 endpoints;
  StoreSet storeList squash walk,
  E128, B16, 2,048 endpoints,
  and LFST squash clear, E64,
  B128, at most 8,192 endpoints
  (StoreSetCL 3.4); MergeBuffer
  completion purge, E32, B18,
  576 endpoints (MergeBuffer
  3.3). Each site exceeds the
  scan budget B times E over 512
  for one consumer. The excess
  stands waived for the class.
- Why the class waives: the
  predicate is narrow and the
  compare is per entry, so the
  cost is broadcast fan-out and
  per-entry compare endpoints,
  not a priority chain, a data
  mux, or a match network. The
  mark must land in the fan-out
  pass: logical death is
  immediate, and consumers guard
  on the mark by direct index in
  the same pass. A chunked walk
  delays the mark and reopens
  every guard that reads it. A
  pipelined broadcast staggers
  the mark by entry group and
  needs a conservative-lag proof
  at each consumer. Neither cost
  buys common-case performance:
  squash is not the common case,
  and the rare-case rule prices
  no mechanism for it.
- Boundary of the waive: the
  waive covers the squash-mark
  broadcast form only. It does
  not cover ordered prefix scans,
  priority selection scans, CAM
  searches, or indexed readouts,
  each of which keeps its own
  budget and its own ruling. A
  site that gains a data readout,
  a winner select, or an order
  dependence leaves the class and
  re-enters the audit.
- Reopening condition: entry
  count growth, a wider predicate,
  or a second consumer of the
  same broadcast reopens the
  waive for that site. The
  recorded remedy at reopening is
  a pipelined broadcast with
  group-staggered delivery, sound
  only where a lagging mark is
  conservative at every consumer,
  or an entry-count reduction.
- Sites conformed: Block 0 I22
  states the class form. No
  mechanism, interface, port, or
  payload width changes. No code
  conformance is owed: the code
  already marks by broadcast
  predicate, and this landing
  records the ruling only. No
  external conformance.
- Judgment calls, flagged
  strikeable: the I22 placement
  in Block 0 as the class home;
  the reopening condition form;
  the class boundary sentence.
- Residue: none. The second-tier
  read audit items that remain
  open are the rare-period
  StoreSet sweeps, the data-width
  B times R sites, and the
  remaining form statements, each
  under its own ruling.

## Clarity expansion, same day

User rule 2027-01-01: a spec landing
states enough context for
implementation. Concise text must not
leave the meaning ambiguous. This
record and its spec homes were audited
against that rule. No mechanism
changed. Derived readings are flagged
as derived. Residue is listed, not
invented.

- Budgets: B, E, and R had no
  definition in the spec set. Block 0
  now defines the three numbers, the
  endpoint, and the three budgets.
  Derived reading, flagged: the
  definitions are read from the audit
  arithmetic in the records. No record
  stated the definitions in words.

- Waive scope in the spec home: Block
  0 I22 named the form and the sites.
  I22 did not state the waive, the
  metrics, the boundary, or the
  reopening condition. I22 now states
  all four. The waive covers the
  excess over the scan budget 512
  only. The form, the mark timing, and
  every consumer guard stand
  unchanged. No code conformance is
  owed.

- Sites: I22 now lists each site with
  its parity-default metric, one
  consumer for each site: LRQ E60 B35
  2,100; RAR E96 B11 1,056; RAW E56
  B11 616; StoreSet storeList E128 B16
  2,048 and LFST E64 B128 at most
  8,192; MergeBuffer E32 B18 576.

- Boundary: the waive covers these
  sites in this form only. An ordered
  prefix scan, a priority selection
  scan, a CAM search, and an indexed
  readout keep their own budgets and
  rulings. A site that gains a data
  readout, a winner select, or an
  order dependence leaves the class
  and re-enters the audit.

- Reopening: entry-count growth, a
  wider predicate, or a second
  consumer reopens the waive for that
  site. The terms now state their
  tests. A parameter change that grows
  the entry count is growth. A wider
  identity compare is a wider
  predicate. A second reader of the
  boundary or the mark is a second
  consumer. The recorded remedy is a
  pipelined broadcast with group-
  staggered delivery, sound only where
  a lagging mark is conservative at
  every consumer, or an entry-count
  reduction. The remedy takes a new
  ruling and is not in force.

Residue: none for this class. The per-
site B derivations (the identity
widths behind B35, B11, B16, B128,
B18) stand in the audit record only as
products. No spec sentence derives
each B from its identity fields. That
derivation is listed here, not
invented.
