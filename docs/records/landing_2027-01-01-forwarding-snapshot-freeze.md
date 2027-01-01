---
kind: landing
date: 2027-01-01
topic: forwarding-snapshot-freeze
queue-id: LSQ-54
blocks: [LSQv2_PhysicalStoreQueue, LSQv2_LoadUnit, LSQv2_LoadQueueReplay, LSQv2_LSQParentCL]
supersedes: []
---

# Forwarding snapshot freeze

Auto-ruled 2027-01-01 under the user
auto rule: adopt the reviewer
recommendation when hardware cost is
low under the hardware guidelines.
Stop for user judgment if an array,
CAM, scan, or index port is added.
Audit blocker 6
(`audit_2027-01-01-nova-lsqv2.md`),
reviewer fix 6.
The replay-on-conflict arm stands.
Baseline Nova `9a08c02` plus
uncommitted blockers 1-5.
Those blockers are LSQ-49 to LSQ-53.
This landing is uncommitted.
No stopped arm stands.
Every arm took a form with no new
array, CAM, scan, or index port.

## Problem context

Forwarding runs in three stages.
Stage one at load s1 tests offset
and chunk summary.
Stage two at load s2 tests hash.
Stage two also selects one batch.
Stage three at load s3 verifies.
Stage three also selects winner data.
Inputs can disappear between stages.
A RAR denial holds stage two.
Changes then escape a one-cycle check.
A drain pop can remove an entry.
A replay-free can remove a victim.
A freed slot can take a new owner.
A beat response can consume early.
Its tag can then name a new beat.
A pin can hold a drain head.
New searches can renew that pin.
Cleanup can wait on prior pins.
The old text bounded none of these.

## Hardware cost check

No array storage stands added.
No CAM stands added.
No scan stands added.
No index port stands added.
No changed-position mask stands.
No accumulated winner record stands.
No new snapshot register stands.
The prefilter refire reuses W49.
The refire reuses the slot mask.
Slot ownership reuses the staged record.
Mutation priority reuses pass order.
Removal visibility is a mask condition.
The potential arm reuses the response.
The wake reuses `resp_frontier`.
That frontier already stands published.
The LRQ reads one more published value.
Anti-renewal reuses cursor state.
Anti-renewal reuses the pin masks.
Their union is a combinational read.
Kill release reuses the record clear.
Cleanup hold reuses the walk cursor.
Cost is low.
The auto rule therefore applies.

## Mechanism

Home: PSQ section 3.3.
The snapshot freeze rules stand there.
The query epoch is step 7.
That step runs in the grant cycle.
Slot removals in steps 1 to 4 win.
Slot additions enter the next cycle.
The outcome equals the epoch snapshot.
One conservative `incomplete` is the
only other outcome form.
Old hash and new payload never mix.

A held pass refires the prefilter.
The refire runs in each held cycle.
RAR denial is the main hold form.
The mask at grant is one cycle old.
The side check covers that cycle.
Visibility stamps in the grant cycle.
Eligibility tests run fresh at grant.
No PA read starts before grant.
No paired cache demand stands then.
A replay takes a new observation.
The slot record has one owner pass.
A younger pass holds at s1.
It fires no prefilter into that record.
Normal same-cycle reuse stands.
Query evaluation runs before latch.

A matched beat is a potential match.
It settles `incomplete` at stage two.
No batch forms for that search.
No pin stands for that search.
Exact byte overlap is not tested.
A younger supplier does not supersede.
`block_ref` is the query `sq_snap`.
LRQ `C_SMF` snapshot form waits.
The wake is `resp_frontier` cover.
The form test is `block_ref` equality
with the entry `sq_snap`.
A named blocker stands before `sq_snap`.
The two forms therefore never alias.
After the wake, bytes read absorbed.
The cache handoff guarantee applies.
No expired beat tag reads again.
Response acceptance never waits search.
A device query keeps its miss arm.
That arm covers a type-blocked beat.

A drain-waiting head is a waiting victim.
A standing pin blocks new pins.
A new match takes the potential arm.
The first reader pins in normal form.
Later readers cannot renew the pin.
Drain step 2 precedes forwarding step 7.
The head pops after pin release.
No new pin forms before that pop.
Marked entries admit no new pin.
Window-cancel positions admit none.
A potential match never becomes a miss.
Existing readers finish lane-local.
That finish needs no removal event.
The last reader is independent.
That independence is an assert form.

Pin release is exactly once.
Batch verify releases its batch pins.
Kill drop clears the staged record.
That clear releases standing pins once.
A queued settlement releases none again.
Superseded pins release at own verify.
Accumulator data stands after release.
Redirect cleanup holds at a pin.
Its latency is scan plus pin wait.
Window cleanup defers and revisits.
Its latency adds the revisit sweep.
Replay search rescans a pinned victim.
A second failure self-replays W.
Discarded cache data keeps its echo.
`dcache_echo_landed` fires exactly once.
The LRQ slot holds until that landing.

Examples stand in PSQ section 3.3.
Nine candidates with one beat settle
at stage two, before batch two.
A same-cycle pop leaves its beat.
The beat takes the potential arm.
Three denial cycles refire prefilter.
Landings in held cycles stay covered.

Sites: PSQ 0, 1.1, 2, 3.1, 3.3.
Sites: PSQ 3.5, 3.7, 4.
Sites: LoadUnit 1.0, 1.2, 3.3.
Sites: LoadUnit 3.4, 3.5, 4.
Sites: LRQ 0, 1.2, 3.2.
Sites: Parent W49, publication table.
Sites: dictionary three new terms.

## Judgment calls, strikeable

- Beat precedence is conservative.
  A younger hit supplier does not win.
  The replay reads it after the wake.
  This avoids a youngest-beat encode.
- Snapshot wake uses `sq_snap` equality.
  No cause bit or entry field stands.
  Named blockers stand before `sq_snap`.
- Removal visibility is pass-order form.
  Steps 1 to 4 removals guard step 7.
  Additions stay next-cycle visible.
  The bypass path needs timing proof.
- Redirect mark guards at verify.
  The mark does not guard same-cycle select.
  The pinned candidate drops at verify.
  Cleanup then waits for pin release.
- Younger s1 passes hold on slot ownership.
  Denial and overflow add that bubble.
  Normal pipeline flow keeps its rate.
- Redirect cleanup holds in place.
  Later range positions wait behind it.
  No deferred-position mask stands.
- Cache handoff visibility is external.
  D-Cache conformance stands flagged.
  Absorb overlay must serve later reads.
- NC and device visibility is external.
  Hierarchy response must serve later reads.

## Qualification owed

- Nine candidates, beat selected last.
- Beat response before second verify.
- Beat tag reuse before second verify.
- Same-cycle pop against selection.
- Same-cycle replay-free against selection.
- Same-cycle slot reuse after pop.
- Window mask latch against selection.
- Redirect mark against a pinned candidate.
- RAR denial for several cycles.
- Store landing in each denial cycle.
- Store drain in a denial cycle.
- Replay-free in a denial cycle.
- Overflow batches with a late response.
- Kill during overflow with pins standing.
- Kill during RAR denial, no pins.
- Continuous same-line load stream.
- Drain head pin renewal attempt.
- Cleanup behind a pinned position.
- Window revisit after pin release.
- Discarded cache response in each arm.
- Snapshot wake before and after cover.
- Device query against a type-blocked beat.
- Hash false positive beat replay.
- Exact snapshot oracle comparison.
- Permuted batch, drain, and squash order.

Code conformance owed deviation chat.
External conformance owed D-Cache.
