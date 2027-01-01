---
kind: landing
date: 2027-01-01
topic: chunk-indivisible-authorization
queue-id: LSQ-53
blocks: [LSQv2_Block, LSQv2_LSQParentCL, LSQv2_VirtualStoreQueue, LSQv2_PhysicalStoreQueue, LSQv2_StoreUnit]
supersedes: []
---

# Segment chunk indivisible authorization

Auto-ruled 2027-01-01 under the user
auto rule: adopt the reviewer
recommendation when hardware cost is
low under the hardware guidelines.
Stop for user judgment if an array,
CAM, scan, or index port is added.
Audit blocker 5
(`audit_2027-01-01-nova-lsqv2.md`),
reviewer fix 5.
Baseline Nova `9a08c02` plus
uncommitted blockers 1-4.
Those blockers are LSQ-49 to LSQ-52.
This landing is uncommitted.

## Problem context

A segment chunk holds `nf + 1` fields.
Parked fields validate by probe.
Admitted fields can grant and drain.
The old Parent form cut that chunk.
Field 16 could drain first.
Fields 18 to 23 could then regenerate.
Field 16 had no VSQ entry to join.
Survivors and new fields were not adjacent.
A late fault could restart the chunk.
That restart could repeat field 16.
A device effect could then repeat.

## Hardware cost check

No array, CAM, scan, or port added.
Authorization reuses the `canWB` bit.
The first grant is the evidence.
Validation reuses `validated` bits.
Validation reuses the `fault` bits.
The chunk range read already stands.
That read is conjunct 5 in VSQ.
The range holds at most 8 fields.
Reserve reuses credits and promotion.
Reserve reuses the per-thread floor.
Reserve reuses NSQ holder order.
Ordered reserve reuses group records.
Epoch scope reuses the cancel range.
No per-chunk record stands.
No all-resident PSQ form stands.
Cost is low.
The auto rule therefore applies.

## Mechanism

Home: Parent section 3.9.
Authorization is the first grant.
The grant is `set_can_wb`.
The grant names any chunk field.
Five terms gate that first grant.
Term 1: every field is present.
Fields hold consecutive VSQ positions.
Term 2: every field is validated.
Every `fault` bit is clear.
Checks cover address and permission.
Term 3: the chunk is non-speculative.
Retire, head grant, or trap grant proves it.
Term 4: the finish path is reserved.
Credit order and floor hold the path.
Term 5: no cut stands that cycle.
The cancel mark wins that cycle.

Before authorization, cuts round down.
The whole chunk cancels and regenerates.
Epoch clear covers that whole chunk.
The regenerated chunk validates again.
After authorization, cuts defer.
The boundary moves to chunk end.
Deferral ends at chunk-safe.
Chunk-safe is every field `canWB`.
Ordered activation is chunk-safe.
Physical drain can continue after that.
No globally atomic store is promised.
Partial chunk visibility is legal.

Fault before authorization traps at start.
No chunk byte has drained then.
Precise fault after authorization is excluded.
A late precise offer is an assert.
Drain response fault is asynchronous.
It causes no restart or regeneration.
TLBI before authorization clears epoch.
TLBI after authorization defers epoch.
Sync completion waits for chunk-safe.
Probe validation binds only under deferral.
Without deferral, authorization serializes.
No grant stands on a non-binding probe.

Second cut before authorization re-captures.
`attempt` increments at re-capture.
Second cut after authorization coalesces.
Deferred cuts take the chunk-end boundary.
Interrupt latency has no fixed bound.
Latency form is remaining chunk work.
Work is fields times cflows.
Drain width and response waits apply.
Credit, data, and walk waits apply.
Existing fairness assumptions apply.

Example: `nf = 7`, ordinals 16 to 23.
Boundary 18 before authorization rounds to 16.
Fields 16 to 23 regenerate whole.
First grant to field 16 authorizes.
Field 16 can drain and free.
Boundary 18 then defers to 24.
Fields 18 to 23 do not regenerate.
Field 16 never drains twice.

Sites: Parent 3.2 order 1b.
Sites: Parent 3.6 rule 7, 3.9.
Sites: VSQ 2, 3.2 conjunct 5.
Sites: VSQ trap grant, head grant.
Sites: Block 3.5(a), 6.4a, 6.7.
Sites: PSQ 3.4, 3.5.
Sites: StoreUnit 3.5a.
Sites: dictionary chunk terms.

## Judgment calls, strikeable

- Authorization event is first grant.
  A validated head chunk is not yet authorized.
  A cut then still discards it whole.
- Chunk-safe is every field `canWB`.
  Drain and responses can continue after.
  Interrupt also keeps the drain gate.
- Epoch clear scope is cancel range.
  The range extends to ungranted chunk start.
  Authorized chunks take no epoch clear.
- TLBI deferral is the protected context.
  MMU conformance is flagged, not landed.
  Without it, authorization must serialize.
- Reserve is credit order, not residency.
  Ordinary data path uses existing fairness.
  Younger `vstd` records must not starve it.
  That progress case needs qualification.
- Zero-participation authorization is vacuous.
  An `nf = 0` chunk needs no new form.
- External cut conformance is flagged.
  Commit, ROB, Rename, IQ, frontend owe it.
  No external file changed here.

## Qualification owed

- Boundary at each field, before grant.
- Boundary at each field, after grant.
- Second redirect at each field boundary.
- Old-attempt accept on capture edge.
- Interrupt between chunk fields.
- TLBI before and after authorization.
- Translation change after probe validation.
- Fault in each field before authorization.
- Drain fault after authorization.
- Maximal chunk over PSQ capacity.
- Parked fields with younger credit holders.
- Ordered chunk before activation.
- Ordered chunk after first grant.
- Device chunk with drained first field.
- Chunk 0 rounding to ordinal 0.
- Regenerated chunk second authorization.
- `vstd` pool full of younger records.
- Byte stream equals uninterrupted execution.
- Each effect stands exactly once.

Code conformance owed deviation chat.
External conformance owed Commit and MMU.
