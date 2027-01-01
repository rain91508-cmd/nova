---
kind: landing
date: 2027-01-01
topic: psq-data-readout-waive
queue-id: LSQ-42
blocks: [LSQv2_PhysicalStoreQueue, LSQv2_LoadUnit]
supersedes: []
---

# PSQ data readout waive, s3 data kept

Human-ruled 2027-01-01, array read
audit, second tier 1-by-1, data-width
sites: the PSQ drain data readout
stands waived, and the forwarding
youngest-data readout stands waived
with data kept at s3. The user ruled
"Waive" for the drain site. For the
forwarding site the user ruled, in
substance: waive, keep s3, consider
the delay to an s4 data selection if
timing is not met, and record the
comment in the spec. Baseline Nova
21cbca8 plus the uncommitted LSQ-40
and LSQ-41 batches. Uncommitted at
landing.

- Sites and metrics at parity
  defaults: PSQ drain data readout,
  B128, R3, product 384 (PSQ 3.5);
  PSQ forwarding youngest-data
  readout, B128, R3, product 384
  (PSQ 3.3). Each site exceeds the
  indexed-readout budget B times R
  over 256. The excess stands waived
  for both sites.
- Drain form: each drain beat reads
  the entry data at issue, at most
  `DcacheWritePorts` beats in each
  cycle, `VLEN` bits for each beat,
  to the D-Cache write ports. The
  width is the bandwidth-coherence
  width: the drain rate matches the
  STD accept width. A narrower or
  pipelined readout puts a
  bottleneck on the drain path and
  buys no common-case gain. PSQ 3.5
  states the form and the waive.
- Forwarding form kept: stage three
  verifies the selected batch at
  load s3. The accumulator latches
  the youngest supplier data at
  verify. The response outcome and
  data therefore stand together at
  s3, and LoadUnit decides and
  completes at s3. No s4 data stage
  stands. PSQ 3.3 states the form
  and the waive.
- Amendment, human-ruled same day:
  like the staged hash selection,
  stage two also preselects the
  data of the selected candidates,
  at most `ForwardSelectWidth`
  candidates for each lane. The
  preselected data latches into
  per-slot data registers at the
  select edge, `ForwardSelectWidth`
  registers of `VLEN` bits for each
  load slot, 1,024 bits for each
  slot at parity defaults. Stage
  three selects the winner data
  from the preselected data only:
  an 8-to-1 mux for each lane at
  parity defaults, not a 64-to-1
  read of the entry data array.
  The wide data selection moves to
  the s2 select cycle. The s3
  readout stays B128 at R3, product
  384, and the waive stands. The
  preselected-valid bit sets only
  when `dataValid` holds at select
  with no SC resolution pending, so
  preselected data cannot go stale:
  a resolution write lands only on
  an entry without `dataValid` or
  with a pending SC. A youngest
  supplier without the bit takes
  the `data_invalid` arm and
  replays, also when its data lands
  between select and verify. A beat
  candidate preselects no data. A
  `cbo_zero` candidate preselects
  zeros. Code conformance is owed
  for the preselection form.
- Recorded fallback, not in force:
  if timing is not met on the s3
  verify-to-data-mux chain, data
  selection moves to s4. Stage s3
  then gives the outcome only: hit,
  miss, `data_invalid`, `incomplete`,
  or `cbo_blocked`, with `block_ref`
  and the winner entry. Stage s4
  then reads the pinned winner entry
  by direct index. The candidate pin
  holds one more cycle, so no drain
  pop, cancel free, or replay-free
  takes the winner before the s4
  read. Classification stays frozen
  at s3. Completion, writeback, and
  vector beat routing move to s4.
  The readout product stays 384, as
  a whole-cycle indexed readout with
  no verify chain ahead of it. The
  fallback takes a new ruling. This
  landing records the comment only.
- L1 misalignment noted: the
  L1DCache form gives status at C3
  with no load data, and the fast
  data result at C4. With C0 at load
  s0, L1 status stands at s3 and L1
  data stands at s4. LoadUnit s3
  consumes `LoadDCacheResp` with
  data and completes at s3. The s3
  data consumption therefore does
  not align with the composed L1
  path. Only the testbench producer
  meets the s3 form today. LoadUnit
  0 states the note. The
  misalignment stands noted, not
  resolved, under this ruling: s3
  data stays. L1 composition, or a
  timing failure, reopens the stage
  form, and the s4 fallback above is
  the recorded remedy shape for both
  the forwarding path and the L1
  path together, as one uniform data
  stage.
- Boundary of the waive: the waive
  covers the two named data
  readouts only. The remaining
  data-width sites, the MergeBuffer
  slot read and the LRQ
  `resolved_addr` readout, keep
  their own rulings. A wider data
  width, more read ports, or a new
  consumer of either readout reopens
  the waive for that site.
- Sites conformed: PSQ 0 staged
  search summary, PSQ 2 per-slot
  forwarding state, PSQ 3.3 select,
  verify, accumulator, and data
  readout form, PSQ 3.5 drain data
  readout form, LoadUnit 0 stage map
  L1 timing note, dictionary
  `preselected data`. No interface,
  port, payload width, or stage
  change. The preselection registers
  are the one mechanism change. No
  code conformance is owed for the
  waive itself: the code already
  reads drain data at issue and
  forwarding data at s3. Code
  conformance is owed for the
  preselection form.
  External conformance flagged, no
  file changed there: L1DCache
  composed data timing against the
  LoadUnit s3 consumption, and, if
  the fallback is ever ruled in,
  WriteBack and register-file write
  timing one cycle later, early-fire
  constants, and testbench producer
  latency.
- Judgment calls, flagged
  strikeable: the fallback comment
  placement in PSQ 3.3 with the L1
  note in LoadUnit 0; the queue
  state open for the L1 residue
  rather than landed; the reopening
  condition form; the
  preselected-valid gate with the
  `data_invalid` replay arm for data
  landing between select and verify,
  over a stage-three fallback read
  of that one entry.
- Residue: the L1 s3-data
  misalignment stands open under
  LSQ-42. The second-tier read audit
  items that remain open after this
  landing are the MergeBuffer slot
  read, the LRQ `resolved_addr`
  readout, and the remaining form
  statements, each under its own
  ruling.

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

- Preselect mapping: PSQ 2 now states
  the register mapping. Register k of
  a load slot holds the data of the
  candidate at batch position k.
  Preselected-valid bit k belongs to
  the same candidate. A beat candidate
  holds its position and preselects no
  data; its register value is unread.
  A cbo_zero candidate preselects
  zeros. An overflow search reuses the
  registers for each batch, and the
  select edge overwrites the prior
  batch. The accumulator holds the
  youngest supplier data across
  batches.

- Sampling: the sampling point is the
  select cycle of the candidate's own
  batch, on committed entry state. A
  write_data landing in the select
  cycle does not enter that batch's
  preselected data. That landing is
  late for the batch and takes the
  data_invalid arm. A landing before
  the select cycle with dataValid set
  and no SC resolution pending sets
  the preselected-valid bit.

- Precedence: the preselected-valid
  bit, not verify-time dataValid
  alone, gates the hit arm. PSQ 3.3
  now states the precedence at settle.
  Arm 2(b) requires the preselected-
  valid bit or a cbo_zero candidate. A
  youngest supplier with dataValid at
  verify and no preselected-valid bit
  takes arm 2(c). Arm 2(c) wins over
  duplicate-pending. Classification
  still reads verify-time state. Only
  the data value and its valid bit
  stand at the select sample. A
  younger blocker or type-blocked
  match discards the accumulator
  supplier data with the count.

- Waive derivation: PSQ 3.3 and 3.5
  now derive each product. Forwarding:
  B is VLEN 128, R is LoadPorts 3.
  Drain: B is VLEN 128, R is
  DcacheWritePorts 3. The product
  counts output width for each
  consumer. The product does not count
  mux fan-in. The s3 fan-in is
  ForwardSelectWidth 8. A wider VLEN,
  more consumers, or a new consumer
  reopens each waive. Each readout
  holds its own waive.

- Fallback and L1: PSQ 3.3 now states
  the fallback in full and its non-
  force. S3 gives the outcome only, s4
  reads the pinned winner by direct
  index, the pin holds one more cycle,
  classification stays frozen at s3,
  and completion, writeback, and
  vector beat routing move to s4. No
  part of the fallback stands in the
  current form. LoadUnit 0 now states
  the L1 misalignment in full: status
  at C3, data at C4, s3 consumption of
  forwarding data and LoadDCacheResp
  data in one stage, no split decision
  in the current form, and the
  testbench producer shape as no
  evidence for composed timing. L1
  composition or a timing failure
  reopens the form under a new ruling.

Residue: the L1 s3-data misalignment
stands open under LSQ-42, as before.
One further residue is now stated in
PSQ 3.3, not solved: the waive covers
the s3 readout product. No budget
verdict stands for the s2 selection
read of the entry data array. That
read has no recorded metric or waive
in this landing.
