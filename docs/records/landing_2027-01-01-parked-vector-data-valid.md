---
kind: landing
date: 2027-01-01
topic: parked-vector-data-valid
queue-id: LSQ-55
blocks: [LSQv2_Block, LSQv2_PhysicalStoreQueue, LSQv2_StoreUnit]
supersedes: []
---

# Parked vector data validity

Auto-ruled 2027-01-01 under the user
auto rule: adopt the reviewer
recommendation when hardware cost is
low under the hardware guidelines.
Stop for user judgment if an array,
CAM, scan, or index port is added.
Audit blocker 9
(`audit_2027-01-01-nova-lsqv2.md`),
reviewer fix 9.
Baseline Nova `9a08c02` plus
uncommitted blockers 1-6.
Those blockers are LSQ-49 to LSQ-54.
Blockers 7 and 8 stand held.
This landing is uncommitted.
No stopped arm stands.
The alternative source-valid state
stands not taken.
That arm would add state.

## Problem context

A vector store can deliver data
before its STA lands.
The early form then parks the data
in one data-only PSQ slot.
At STA, one cflow reuses that slot.
The other cflows take fresh slots.
A scatter routes each source byte
to a line bank position.
Raw register position is not
bank position.
Raw byte 0 can belong at bank 5.
The PSQ data row said `dataValid`
stood on reuse.
The PSQ control row cleared
`dataValid` at reuse allocation.
StoreUnit routed the reused
cflow last.
A load could therefore select
raw bytes at register positions.
Those bytes are unrelated data
at the queried bank positions.
A second write to valid data
also stood as a hard error.
One validity rule had to govern.

## Hardware cost check

No array storage stands added.
No CAM stands added.
No scan stands added.
No index port stands added.
No state bit stands added.
No source-valid bit stands added.
The `vstd` record already holds
`vs_value[VLEN]` for each uop.
That record already holds the
`delivered` bitmap.
That record already holds
`reuse_elem_set`.
Its pool bound is `VStdEntries`.
Its free edge already stood after
every cflow `write_data` call.
That edge also required STA landing.
A park acceptance now stands
explicit as no free edge.
The parked PSQ slot already exists.
That slot becomes reservation only.
No park buffer read port stands.
The implied read-out path is gone.
The `write_data` port already exists.
Bank arbitration already stalls
a losing presentation in `vstd`.
The grant edge already lands bytes.
`dataValid` already exists per entry.
Preselected-valid already exists
per forwarding slot register.
Preselection already gates that bit
on `dataValid` at select.
Pool occupancy can last through
STA and the routing loop.
That lifetime already stood in
the completion rule above.
A full pool stalls a younger STD.
STA needs no new `vstd` record.
STA latches the reuse set into
the record that already stands.
No wait cycle follows.
Cost is low.
The auto rule therefore applies.

## Mechanism

Home: PSQ section 3.2.
The parked vector validity rules
and the worked example stand there.
Producer home: StoreUnit section 3.5.
Source retention, routing order,
grant advance, and free stand there.

One forwardable-valid bit stands.
That bit is the entry `dataValid`.
The control row is authoritative.
The data row now conforms to it.
The whole source stays in the
existing `vstd` record `vs_value`.
Retention runs through the
last routed bank grant.
The parked PSQ slot is storage
and reservation only until reuse.
At reuse, allocation clears
`dataValid` and `data_arrived`.
The clear stands even when the
buffer holds raw source bytes.
No element set writes into
the park-reused buffer.
STA latches `reuse_elem_set`
in the `vstd` record at reuse.
The other cflows route first.
The park-reused cflow routes last.
Each routed byte slices from
`vs_value` by its element set.
Where reuse does not apply,
the park slot releases at STA.
The source still stays in `vstd`.
Each fresh cflow routes from it.
Each grant sets that entry bit.

A presentation is not a delivery.
A bank stall holds the same cflow.
The stall sets no `dataValid` bit.
The stall sets no delivered bit.
The stall advances no loop position.
The bank grant lands the bytes
at their bank positions.
That grant sets the delivered bit.
That grant advances the loop.
The final routed grant sets
`dataValid` for the reused entry.
Resolution gates still apply.
A two-write first write holds
the bit clear until resolution.
The park form is not the entry
completing cflow write.
The final routed write is the
one completing write for it.

Forwarding preselection reads
committed `dataValid` at select.
Before the final routed grant,
that bit reads clear.
Preselected-valid stays clear.
Raw buffer bytes forward nothing.
A youngest park-reused supplier
takes `data_invalid` and replays.
A select in the grant cycle
still reads the old clear bit.
A select in the next cycle
reads the set bit.
That select can set
preselected-valid and forward.
Replay-free destroys the old
routing state as one reset.
Source, reuse set, and delivered
bitmap reset together.
No old routed write lands after it.
Assert: each selected valid byte
passed its final routing write.

Example stands in PSQ section 3.2.
Raw byte 0 belongs at bank 5.
A load selects before the grant.
That load takes `data_invalid`.
The final scatter stalls twice.
Each stall keeps the bit clear.
The grant writes buffer byte 5.
The next select forwards from bank 5.

Sites: PSQ 0, 1.1, 2, 3.1, 3.2.
Sites: PSQ 3.3, 4.
Sites: StoreUnit 2, 3.1a, 3.5.
Sites: StoreUnit 3.7, 4.
Sites: Block 3.5(c), 6.4a.
Sites: dictionary two terms.
Queue row LSQ-55 stands open
for code conformance.

## Judgment calls, strikeable

- Vector scope only.
  The scalar park consumption text
  stands unchanged in this landing.
  No `vstd` source stands claimed
  for a scalar park.
  A scalar final-write producer,
  if one is owed, is separate residue.
  Audit blocker 9 names the
  parked vector scatter form.
- Loop position is derived state.
  The delivered bitmap and chain
  order name the next cflow.
  No cursor register stands named.
  No cursor register stands added.
  Existing text held no such field.
- Park form write classification.
  The park form writes raw bytes
  into a reservation slot only.
  It is not a completing cflow write.
  The final routed write therefore
  breaks no once-per-entry assert.
- Resolution gates stand generic.
  A vector reused entry is no
  SC or AMO entry in this form.
  The two-write hold still stands
  in the shared `dataValid` rule.
- Same-cycle select form stands.
  A grant-cycle select reads clear.
  That form follows the existing
  committed-state preselection rule.
  The next-cycle select reads set.
- Reuse-not-apply arm stands.
  Slot release frees no source.
  Each fresh entry grant sets
  that entry `dataValid` bit.
- Ordered segment arm stands apart.
  Its record frees under section 3.5a.
  This landing changes no beat form.

## Qualification owed

- Raw byte 0 to bank 5 scatter.
- Reuse clear with raw bytes present.
- Load preselect before final grant.
- Load preselect in the grant cycle.
- Load preselect after grant landing.
- Stalled final scatter, many cycles.
- Concurrent matching load in stall.
- Delivered bit across a bank stall.
- Loop position across a bank stall.
- Single-cflow park-reused uop.
- Partial chain at park time.
- Reuse does not apply at STA.
- Nacked cflow in the routed chain.
- Faulting cflow in the routed chain.
- Replay-free before reuse.
- Replay-free during routing.
- Replay-free at a stalled final write.
- Park Nack, then retry, then reuse.
- Overflow batch with reused candidate.
- Younger supplier over reused entry.
- Second-write assert on final write.
- `vstd` pool full with a parked uop.
- Ordered segment record free form.
- Selected-valid-byte assert check.
- Exact bank-position data oracle.

Code conformance owed deviation chat.

## Gates

Gate results stand in the
landing report for this batch.
The record gate failure for
`audit_2027-01-01-issue-queue-review.md`
stands pre-existing.
That record holds no frontmatter.
This landing adds no such failure.
