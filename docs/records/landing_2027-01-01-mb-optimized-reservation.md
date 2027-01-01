---
kind: landing
date: 2027-01-01
topic: mb-optimized-reservation
queue-id: LSQ-61
blocks: [LSQv2_Block, LSQv2_MergeBuffer, LSQv2_LoadUnit]
supersedes: [landing_2027-01-01-mb-capacity-floor.md]
---

# MergeBuffer optimized reservation

Human-ruled 2027-01-01.
The user accepted the optimized form.
Audit blocker 11
(`audit_2027-01-01-nova-lsqv2.md`),
held write and selection parts.
Capacity legality landed under LSQ-57.
That floor stands unchanged.
This landing closes the held part
in optimized form only.
The reviewer full forms do not land.
Baseline Nova `9a08c02` plus
uncommitted LSQ-49 to LSQ-60.
This landing is uncommitted.

## Problem context

A fill read grant in cycle N
owed a fill write in cycle N+1.
Three arrival writes in cycle N+1
plus that fill need four grants.
The grant bound is `LoadPorts = 3`.
Disjoint bytes create no fourth port.
The vacuous-only deferral
covered no non-vacuous fill.
The write promise had no reservation.

A clean snapshot of 32 records
scanned 16 records in each cycle.
One winner fired after two cycles.
Sustained rate was 0.5 fires
in each cycle in that state.
The wait proof claimed one fire
in each cycle.
That claim stood overpromised.

The carrier leg stood held
for a dedicated disposition record.
The credit floor already counts it.
Eight credits reserve the next group.
One credit holds the carrier.
The floor is 9 for each thread.

## Accepted hardware cost

Storage adds 31 bits at parity.
Storage adds 26 bits at minimal.
No array storage stands added.
No CAM stands added.
No index port stands added.
No winner tree stands added.
No pending-fill payload record stands.
No dedicated carrier record stands.
No return-credit counter stands.

- Fill-write reservation, 14 bits.
  Fields are `valid`, `entry_id`,
  and `mb_index`.
  Widths are 1, 9, and 4 bits.
  Minimal width is 11 bits.
- Completion candidate, 17 bits.
  Fields are `valid`, `queue_index`,
  `entry_id`, and `kind`.
  Widths are 1, 5, 9, and 2 bits.
  Minimal width is 15 bits.
- Carrier leg, 0 bits.
  The `kind` value and credit stand.
  The floor stands at 9 per thread.

The scan width stands unchanged.
`MergeBufferWalkChunk` stays 16.
The scan cursor and rotation state
are existing scan state.
The registered fill read return
rides existing write staging.
Totals move to 3,844 bits parity
and 2,911 bits minimal.

## Mechanism

Home: MergeBuffer sections 0, 1, 2,
3.1 #2, 3.2 #1, 3.2 #6, 3.3,
3.4 #1, 3.4 #5, 3.4 #6a, and 4.
Home: LoadUnit section 3.1a #4
and section 3.4 row 6.
Home: Block I21, section 2.3,
section 2.6, and section 6.4 step 4.
Dictionary gains two terms.
The terms are fill-write reservation
and return credit.

### Reserved fill write grant

The oldest owed fill wins
the one fill read grant in a cycle.
That grant sets the reservation
for the next cycle.
The next cycle is the fill-write cycle.
One write grant stands reserved
for that fill.
Merged arrival offers that cycle
number at most `LoadPorts − 1`.
Total offers number at most `LoadPorts`.
Example: three grants, one fill,
at most two arrival offers.
A third arrival holds at its presenter.
It presents in the next cycle.

Launch arbitration respects the cap.
In the grant cycle, vector launches
number at most `LoadPorts − 1`.
A launch is an s2 PA issue,
a park retry issue,
or a replay presentation.
Excess launches hold at the presenter.
Return presentation respects the cap
in the fill-write cycle.
That cycle issues `LoadPorts − 1`
return credits.
No credit counter stands.
The registered reservation
is the credit source.
Scalar traffic takes no part.
A fault presentation takes no credit.
Its cover fill takes a reservation.

The reservation holds identity only.
At the write cycle, the slot
at `mb_index` supplies destination.
The slot supplies the owed byte set.
The owed set evaluates that cycle.
A widening after the read grant
stands covered by the same write.
The registered read return
supplies the policy value.
An `entry_id` mismatch drops the write.
The reserved grant stands unused.
No write lands in a recycled slot.
Owner squash clears the reservation.
A fault lowering in the write cycle
owes a second fill.
That fill takes its own reservation.
Back-to-back fills pipeline
at one fill write in each cycle.
Vacuous fills take this reservation.
No slack-cycle deferral stands.
Cover fills take this reservation.
Cover writes grant one in each cycle.

### Preselected completion winner

One candidate register holds
the next clean winner identity.
Each scan examines at most 16
eligible queue records.
Eligible means resident, VLQ live,
and carrier gates met.
Examination starts at the cursor.
The cursor wraps and advances.
Each examined record reads
its VLQ entry by direct index.
At most 16 such reads land
in each cycle.
The winner is oldest among examined,
under cross-thread round-robin.
The winner registers as candidate.
The candidate fires next cycle
after a recheck.
Recheck reads the pool position.
Identity, VLQ state, and carrier
gates must still stand.
No ready faulted completion preempts.
A pass fires and returns credit.
Rotation advances on actual fire.
A fail clears the candidate.
No clean fire lands that cycle.
That cycle is a stale bubble.
No fallback scan fire stands.
The scan that cycle preselects next.

The scan in each fire cycle
preselects the next winner.
Scan latency hides behind the fire.
After one warm-up cycle,
one clean fire lands in each cycle
while eligible records stand
and the candidate stays fresh.
Named exceptions stand in spec.
The exceptions are warm-up,
stale bubble, faulted preemption,
and empty eligible set.
Age order is oldest among examined.
An unexamined older record
can fire after a younger record.
Rotation examines each eligible record
at least once in each two cycles
at 32 records and chunk 16.
Inversion delay stands bounded
by rotation plus faulted preemption.
Ready faulted completions preempt.
The faulted scan covers the slot
table in one cycle at chunk 16.
The candidate holds through preemption.
The scan pauses while it holds.

### Carrier floor kept

No dedicated carrier record stands.
The carrier leg is the `kind` value.
Its one credit holds until fire.
Eight credits reserve the next group.
One credit holds the carrier.
The floor is 9 for each thread.
That floor landed under LSQ-57.
This landing adds 0 carrier bits.
Retained population argument
stands as in the LSQ-57 record.
Admission backpressure covers waits
past the one blocking carrier.

## Judgment calls, strikeable

- Arrival cap counts merged offers.
  Same-slot beats merge to one offer.
  The cap is on write offers.
  The cap is not on raw beats.
- Launch cap is conservative.
  It caps grant-cycle launches
  with no return-time prediction.
  A miss return wastes no correctness.
  The throttle lasts one cycle.
- Held beat fate waits presentation.
  Echo settlement waits with it.
  The fault guard evaluates
  in the presentation cycle.
- Owed byte set evaluates late.
  The write cycle set governs.
  No byte-mask snapshot stands.
  Same-cycle widening owes refill.
- Age order is windowed.
  Oldest among examined wins.
  Global oldest can wait rotation.
  Commit order stands at ROB.
  Per-uop fire order is free.
- Candidate holds through preemption.
  No rescan replaces it.
  Older clean arrivals wait behind it.
  The wait is faulted-count bounded.
- Pool positions do not compact.
  Fire and drop clear one position.
  Candidate index stays stable.
- Smaller scan chunk keeps progress.
  Sustained rate then falls.
  Same-cycle faulted form falls.
  The spec names that fall.

## Qualification owed

- Fill write plus three arrivals.
- Fill write plus two arrivals.
- Back-to-back fills, five cycles.
- Vacuous fill under full arrivals.
- Cover fills under full arrivals.
- Squash in read grant cycle.
- Squash in fill-write cycle.
- Slot recycle before fill write.
- Widening after read grant.
- Fault lowering in write cycle.
- Launch cap at s2, park, replay.
- Held beat fault guard order.
- Scalar traffic in reserved cycle.
- Full queue, 32 eligible records.
- Sustained fire, ten cycles.
- Warm-up cycle after empty queue.
- Stale candidate by squash drop.
- Faulted preemption of candidate.
- Carrier candidate gate recheck.
- Two threads, rotation on fire.
- Retained carrier plus next group.
- Nine credits, carrier case.
- Repeated squash credit conservation.

Code conformance owed deviation chat.
LoadUnit hold conformance also owed.

## Gates

Gate results stand in the
landing report for this batch.
The record gate failure for
`audit_2027-01-01-issue-queue-review.md`
stands pre-existing.
That record holds no frontmatter.
This landing adds no such failure.
INDEX regeneration still runs.
