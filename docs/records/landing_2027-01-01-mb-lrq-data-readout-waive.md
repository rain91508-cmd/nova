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
  arithmetic in the records.

- MergeBuffer derivation: MergeBuffer
  2 now derives B104 at the readout
  site. B is the slot width: 32 bits
  of slot data fields plus 72 bits of
  sized identity, shape, and flag
  fields, 104 at parity and 100 at
  minimal. R is LoadPorts 3. The depth
  MergeBufferSize 16 does not enter
  the product. The direct index
  selects the slot.

- LRQ derivation: LRQ 3.3 now derives
  B162 at the readout site.
  resolved_addr holds vaddr 64 bits,
  line_paddr at PAWidth 50 bits, and
  bank_map at VLENB times (1 +
  BankAddrW), 48 bits at VLEN 128. The
  sum is 162. R is LoadPorts 3.
  LRQSize does not enter the product.
  The readout covers the address field
  only. The reissue_out identity
  fields stand outside the product.
  Derived reading, flagged: the three
  field widths are read from Block 2
  and the bank geometry. No sentence
  summed them before.

- Reopening: each site now states its
  reopening terms in its spec home. A
  wider slot, more read ports, or a
  new consumer reopens the MergeBuffer
  waive. A wider VLEN or a wider
  physical vector register file is a
  wider slot. A wider resolved
  address, more read ports, or a new
  consumer reopens the LRQ waive. A
  wider PAWidth or VLEN is a wider
  resolved address. The LRQ waive is
  the read side only. The write side
  stands under the array write audit.

Residue: none for these two sites. The
L1 s3-data misalignment stands open
under LSQ-42, as before.
