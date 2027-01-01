---
kind: landing
date: 2027-01-01
topic: ordered-segment-sequencer
queue-id: LSQ-51
blocks: [LSQv2_Block, LSQv2_VectorLSQ, LSQv2_StoreUnit, LSQv2_PhysicalStoreQueue, LSQv2_VirtualStoreQueue, LSQv2_LoadUnit, LSQv2_LoadQueueReplay]
supersedes: []
---

# Ordered indexed segment element-major sequencer

Human-ruled 2027-01-01, option (a),
audit blocker 3
(`audit_2027-01-01-nova-lsqv2.md`).
The reviewer recommendation agrees:
serialize only the ordered indexed
forms initially, with one element
cursor and one field cursor.
Baseline Nova `9a08c02` plus the
uncommitted blocker 1 and blocker 2
landings (LSQ-49, LSQ-50).
Uncommitted at landing.

## Problem context

A segment instruction accesses
`nf + 1` fields for each element.
Decode splits it chunk-major.
One uop holds one field of one
chunk of elements.
Field uops hold consecutive VSQ
positions in field order.
Indexed addressing gives each
element its own index.
Two field accesses of different
elements can name one address.

The ordered form orders by element.
All fields of element `i` stand
before element `i + 1`.
Field order inside one element
is free in the ISA.
Witness: two fields, two elements,
offsets [0, 1].
Element 0 field 1 writes A at
base+1.
Element 1 field 0 writes B at
base+1.
Element order makes B the final
byte.
Field-major drain writes B first
and A second.
Memory then holds A, which is wrong.
Forwarding youngest-field selection
also gives A.
No RAW nuke repairs wrong memory.
The may-duplicate mechanism covers
duplicates inside one uop only.
This overlap stands across field
uops, each duplicate-free alone.

Loads held the same defect form.
Field uops issued independently.
Line coalescing merged elements.
Completion reached MergeBuffer out
of order.
Device access order and fault
order were therefore unsequenced.
The blanket loads-unordered text
needed a serialized path.

## Options considered

- (a) Element-major sequencer for
  ordered indexed segment stores
  and loads, with a conservative
  younger-load gate. Ruled.
- (b) Sequencer for stores only,
  with a proof that loads are safe
  unordered. Device access order
  and fault order defeat that proof.
- (c) Overlap detection at formation,
  serializing only on actual overlap.
  The cross-field compare is a CAM
  paid on every ordered segment.
- (d) Element-major decode re-split.
  It breaks chunk-major validation,
  continuation, and register order.
- (e) Parallel fields of one element
  with a completion mask. Sound and
  faster. It stands as the measured
  upgrade path, not in force.

## Mechanism as landed

**Cflow shape.** An ordered indexed
segment load forms element-field
cflows.
One cflow holds one element of
one field.
The load cflow count stays at most
the flow count.
No reservation bound changes.
The store form generates beats.
A maximal store chunk holds 128
element-field accesses at parity.
PSQ holds 64 entries at parity.
Chunk residency is impossible.
That bound forced the generation
form below.

**Store sequencer (StoreUnit §3.5a,
PSQ §3.5a).**
STA validates one element at a time.
It latches address and type in the
retained field `vstd` record.
No PSQ entry allocates.
Each validated element fires RAW.
Validation end releases the full
credit reservation through
`ord_validate`.
Group reservation takes `nf + 1`
`vstd` records at first STD accept.
One sequencer register stands for
each thread.
Activation needs every field
validated fault-free and `canWB`.
One generated beat stands in flight.
Element order governs generation.
Field order inside one element
is ascending.
That order matches Sail.
Response consumption is the
ordering point.
Cacheable completion is Sbuffer
absorb.
NC and device completion is the
hierarchy response.
Masked elements skip by active mask.
PSQ accepts each beat into drain
arbitration and response accounting.
Last accept for one owner seals it.
Seal and `resp_frontier` rules
stand unchanged.
Bypass frontier facts hold drain
and visibility at the chunk base.
The hold ends at last beat accept.
A younger overlapping load takes
the drained-window `incomplete` arm.
Re-query reads element-order memory.
Cancel before activation clears
field bindings only.
Regenerated fields rebind by index.
After activation every field holds
`canWB`, so no cancel stands.
Served elements never drain twice.

**Load sequencer (LoadUnit §3.1a #5).**
One `state_ord_seq[tid]` register
stands for each thread.
It orders one instruction at
a time, across chunks.
Generation and execution cursors
hold element and field.
A record presents only at its
generation turn.
At most one ordered cflow
presents in each cycle.
LRQ refusal leaves cursors fixed.
Masked elements skip whole.
Held records occupy no lane.
Non-device execution advances at
terminal fate only.
Park and replay advance nothing.
Beats reach MergeBuffer in
element order.
MergeBuffer state stands unchanged.
A fault stops younger generation.
Sibling fields complete on the
prefix before the fault.
Existing fault finality governs.
Ordered form implies no
fault-only-first form.

**Device loads.** An IO or device
cflow diverts at s1.
Diversion advances generation only.
The LRQ entry carries `ord_seq`.
Post-commit selection gates on
the execution cursor sequence.
Only the matching entry selects.
Terminal fate advances execution.
Device reads execute in element
order.
Retire-ready form stands unchanged.
No commit deadlock stands.
Plain NC does not divert.

**Lifetime.** Squash, reset, and
thread exit clear each sequencer.
Store clear stands at chunk end.
Load clear stands at instruction
end or fault disposition.
A split continuation keeps the
load sequencer and its cursors.
A regenerated suffix re-presents
at the cursor turn.

## Judgment calls, flagged strikeable

- Load element-field cflows and store
  beat generation instead of beat
  splitting or chunk residency.
  Maximal chunk geometry exceeds
  PSQ capacity, so residency is
  unformable. Cross-line element
  split needs no form: a naturally
  aligned element never straddles
  a 64 B line, and a misaligned
  element faults at validation.
- Ascending field order inside one
  element, matching Sail, over the
  ISA-free field order.
- Serial fields, one beat or access
  in flight, over parallel fields
  with a completion mask (option e).
- Store sequencer per chunk in
  StoreUnit with PSQ beat sink;
  load sequencer per instruction in
  LoadUnit. Drain order already
  orders store chunks. Load issue
  order does not order chunks.
- Younger-load gate through drain
  and visibility frontier hold plus
  drained-window incomplete, over a
  gate FIFO or per-element release.
- Device arm: `ord_seq` stamp plus
  LRQ selection gate, over post-
  commit generation of the remainder.
- Scope is segment form only.
  Non-segment ordered loads keep
  unordered cflow freedom. That
  residue needs its own ruling if
  device or fault order is priced
  for the non-segment form.

## Residue

- Code conformance and qualification
  owed to the deviation chat.
- Retry fault after a delivery fire
  can fault after younger elements
  accessed. Existing MergeBuffer
  retry rules govern disposition.
  Strict access order in that corner
  is not closed by the cursor.
- Split continuation capture after a
  device access with no terminal fate
  can duplicate the effect on
  regeneration. Exactly-once there
  belongs with audit blocker 5.
- Trap resume re-accesses the
  faulting chunk from its base.
  Device idempotence there is the
  existing assumption, unchanged.
- Parallel-fields upgrade (option e)
  only on measured latency.

## Qualification cases owed

- Audit witness through memory:
  final byte B after drain.
- Maximal chunk nf=7, EEW=8,
  16 active elements, scatter
  addresses: no residency deadlock.
- Credit-blocked later field with
  younger stores holding credits.
- Two ordered chunks, two threads.
- Audit witness through forwarding:
  immediate load, then later read.
- Duplicate indices within one chunk
  and across chunks, store and load.
- Masked element between active
  elements, and masked element 0.
- Cross-line and cross-page segment,
  field fault in the later page.
- Fault at field f of element e:
  no element e+1 access, trap detail
  names field f.
- Replay between fields: park,
  forward-incomplete, walk park.
- LRQ-full refusal at the cursor.
- Two resident chunks, two ordered
  instructions on one thread.
- Device segment load through the
  commit gate, element order held.
- NC segment store response order.
- FENCE behind a sequencing chunk.
- Continuation capture mid-element.
- Squash before activation, and
  squash of a held load instruction.

## Gates

Recorded in the landing report.
The pulled audit record without
frontmatter fails the record gate
before this landing, as in LSQ-50.
