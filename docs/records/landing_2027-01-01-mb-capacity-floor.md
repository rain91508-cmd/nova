---
kind: landing
date: 2027-01-01
topic: mb-capacity-floor
queue-id: LSQ-57
blocks: [LSQv2_Block, LSQv2_MergeBuffer]
supersedes: []
---

# MergeBuffer capacity floor, partial

Auto-ruled 2027-01-01 under the user
auto rule: adopt the reviewer
recommendation when hardware cost is
low under the hardware guidelines.
Stop for user judgment if an array,
CAM, scan, or index port is added.
Audit blocker 11
(`audit_2027-01-01-nova-lsqv2.md`),
capacity legality part only.
Baseline Nova `9a08c02` plus
uncommitted LSQ-49 to LSQ-56.
This landing is uncommitted.
Write and selection parts stand held.
The held part is named below.

## Problem context

Completion floor read thread count alone.
That floor was one credit per thread.
One thread with 4 credits stood legal.
An 8-field chunk cannot start there.
Chunk start reserves 8 credits at once.
Eight free slots change nothing.
Slot floor read 8 in total.
Two threads can each need 8 slots.
One shared pool of 8 holds one group.
The tuple form was missing.
A retained carrier also holds credit.
That carrier gates on later siblings.
The next chunk must admit first.
Its group credits reserve at once.
The carrier credit stands beside them.

## Hardware cost check

No array storage stands added.
No CAM stands added.
No scan stands added.
No index port stands added.
No register stands added.
No credit counter stands added.
This landing states legality only.
Config sweep rejects small tuples.
Defaults do not change.
Parity slots stay 16.
Minimal slots stay 8.
Credits stay 32 at both tiers.
Cost is zero in hardware.
The auto rule therefore applies.

## Mechanism

Home: Block section 2.6.
Two asserts stand there.
`MergeBufferSize ≥ 8 × NumEnabledThreads`.
`CompletionQueueEntries ≥ 9 × NumEnabledThreads`.
The legal tuple bullet names both.

One segment chunk group holds `nf+1` fields.
The field count is at most 8.
Chunk start reserves every slot at once.
Chunk start reserves every credit at once.
MergeBuffer section 1.1 states that rule.
Each enabled thread needs one group.
The slot term is therefore 8 per thread.
The credit group term is 8 per thread.

One carrier credit joins the tuple.
Exactly one carrier stands per instruction.
MergeBuffer section 3.4 #6a states that.
A segment carrier releases its slot.
Its record holds one credit until fire.
Fire waits for every sibling resolution.
Undispatched next-chunk siblings count.
The next chunk admits before carrier fire.
That chunk reserves up to 8 credits.
The tuple term is `8 + 1 = 9`.
No slot term joins the carrier.
The carrier already released its slot.

Example: one thread, 4 credits.
An 8-field chunk cannot start.
It needs 8 credits at once.
Example: retained carrier, next chunk.
The carrier holds 1 credit.
The next 8-field group needs 8 more.
The tuple needs 9 credits in total.
A pool of 8 credits deadlocks there.
Carrier fire waits undispatched siblings.
Those siblings wait group admission.
Admission waits the carrier credit.

Defaults pass the new floor.
Parity: 16 slots, 32 credits.
That passes at one or two threads.
Minimal: 8 slots, 32 credits.
That passes at one thread.
Four threads need 32 slots.
Four threads need 36 credits.
Smaller tuples are config-invalid.

Sites: Block 2.1, 2.2, 2.6.
Sites: MergeBuffer 0, 1.1.
Queue row LSQ-57 stands open.

## Held residue, exact additions

These parts need user judgment.
Each part adds storage or scan.
None of them lands here.

- One registered pending-fill record.
  It holds destination, owner, mask, payload.
  Fill read grants need return space.
  A future write grant may reserve.
- Winner trees for completion selection.
  Two local trees stand at parity.
  A final registered choice follows.
  Indexed recheck follows that choice.
- Dedicated carrier disposition record.
  It holds destination and owner.
  It holds repair obligations.
  Credit release waits lossless transfer.
- Retained population beyond one carrier.
  Older carriers can stack in credits.
  This floor bounds no such total.
  Admission backpressure covers the wait.
  A proved total needs new argument.

Current write text stands unchanged.
Current scan text stands unchanged.
Current carrier record stands unchanged.

## Judgment calls, strikeable

- Carrier allowance is 1 per thread.
  Proof covers the blocking carrier.
  That carrier gates on undispatched siblings.
  Older carriers gate on dispatched work.
  Their fire needs no new admission.
- Floor is aggregate, not reservation.
  The pool stays shared across threads.
  No per-thread credit floor stands.
  Admission order stays unchanged.
- Slot floor has no carrier term.
  Segment carrier releases its slot.
  Non-segment carrier holds its slot.
  Its group term already counts slots.
- Fault records keep the old floor.
  One record serves one instruction.
  No per-field record term stands.

## Qualification owed

- Four credits, 8-field chunk start.
- Eight credits, retained carrier case.
- Nine credits, carrier plus next group.
- Two threads, 16 slots, 18 credits.
- Four threads below both floors.
- Config sweep rejects each small tuple.
- Repeated squash credit conservation.
- Carrier fire after next chunk admits.
- Maximal segment, `nf = 7`, two chunks.

Code conformance owed deviation chat.
Config sweep conformance also owed.

## Gates

Gate results stand in the
landing report for this batch.
The record gate failure for
`audit_2027-01-01-issue-queue-review.md`
stands pre-existing.
That record holds no frontmatter.
This landing adds no such failure.
