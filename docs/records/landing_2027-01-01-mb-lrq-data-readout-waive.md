---
kind: landing
date: 2027-01-01
topic: mb-lrq-data-readout-waive
queue-id: LSQ-43
blocks: [LSQv2_MergeBuffer, LSQv2_LoadQueueReplay]
supersedes: []
---

# MergeBuffer slot and LRQ resolved-address readout waive

Human-ruled 2027-01-01, array read
audit, second tier 1-by-1, data-width
sites: the MergeBuffer slot read
stands waived, and the LRQ
`resolved_addr` readout stands
waived. The user ruled "Waive" for
each site in turn. Baseline Nova
21cbca8 plus the uncommitted LSQ-40,
LSQ-41, and LSQ-42 batches.
Uncommitted at landing.

- Sites and metrics at parity
  defaults: MergeBuffer slot
  arrival and fault read, E16, B104,
  R3, product 312; LRQ
  `resolved_addr` readout, E60,
  B162, R3, product 486. Each site
  exceeds the indexed-readout budget
  B times R over 256. The excess
  stands waived for both sites.
- MergeBuffer form: each beat
  arrival merges into the slot state
  and each fault latch reads the
  slot state, by direct index, at
  most `LoadPorts` slots in each
  cycle. The slot is 104 bits at
  parity defaults and the array
  depth is `MergeBufferSize`, 16 at
  parity defaults. A pipelined
  readout delays beat merge and
  fault latch on the common vector
  load path and buys no common-case
  gain. MergeBuffer 2 states the
  form and the waive.
- LRQ form: the preselected
  candidate fires from its bank to
  its load pipeline, one bank for
  each of the `LoadPorts` pipelines.
  The fire cycle reads
  `resolved_addr`, the stored
  `{vaddr, line_paddr, bank_map}`,
  from the registered entry by
  direct index. The readout is B162
  at R3, product 486. The write side
  of the same field stands waived
  under the array write audit. This
  landing adds the read-side waive,
  which no earlier ruling stated. A
  pipelined readout adds one cycle
  to every replay round trip. LRQ
  3.3 states the form and the waive.
- Boundary of the waive: the waive
  covers the two named readouts
  only. A wider slot, a wider
  resolved address, more read ports,
  or a new consumer of either
  readout reopens the waive for that
  site.
- Sites conformed: MergeBuffer 2
  slot readout form, LRQ 3.3
  resolved-address readout form. No
  interface, port, payload width, or
  stage change. No code conformance
  is owed: the code already reads
  slot state at beat arrival and
  `resolved_addr` at replay fire. No
  external conformance stands.
- Judgment calls, flagged
  strikeable: one record and one
  queue row for the two sites, over
  one each; the reopening condition
  form.
- Residue: the second-tier read
  audit data-width sites stand
  closed with this landing and
  LSQ-42. The remaining second-tier
  items are the form statements,
  each under its own ruling. The L1
  s3-data misalignment stands open
  under LSQ-42.
