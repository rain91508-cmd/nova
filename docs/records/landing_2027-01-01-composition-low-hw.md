---
kind: landing
date: 2027-01-01
topic: composition-low-hw
queue-id: LSQ-62
blocks: [LSQv2_Block, LSQv2_LoadQueueReplay, LSQv2_LoadUnit, LSQv2_VirtualStoreQueue, LSQv2_LSQParentCL, LSQv2_PhysicalStoreQueue, LSQv2_TestbenchInjection]
supersedes: []
---

# Composition conditions, low-HW form

Auto-ruled 2027-01-01 under the user
auto rule: adopt the reviewer
recommendation when hardware cost is
low under the hardware guidelines.
Stop for user judgment if an array,
CAM, scan, or index port is added.
Audit composition table
(`audit_2027-01-01-nova-lsqv2.md`),
items 3, 4, 6, and 7 only.
Baseline Nova `9a08c02` plus
uncommitted LSQ-49 to LSQ-61.
This landing is uncommitted.
Structure items stand held below.

## Problem context

Four composed-interface gaps stood.
A replay could fire while its old
D-Cache echo still stood outstanding.
Two demands then shared one identity.
A device load could replay after
its PA accept and issue twice.
A younger load could observe memory
before an older FENCE discharged.
A split store beat pair shared one
tag in the testbench contract.
That tag form contradicted the PSQ
unique-tag and response-match form.

## Hardware cost check

No array storage stands added.
No CAM stands added.
No scan stands added.
No index port stands added.
Item 3 reads the existing echo bit.
Item 4 deletes a RAW registration.
Item 7 uses the existing beat table.
Item 7 uses the existing tag pool.
Item 6 adds one small register.
That register is `1 + VSQIdW` bits
for each thread, 9 bits at parity.
The register judgment stands below.
No other register stands added.
Cost is low under that judgment.

## Mechanism

Item 3, replay echo gate.
Home: LRQ section 3.3.
The candidate predicate gains
the term `¬echo_pending`.
Preselection and fire both read it.
The fire recheck names `echo_gated`.
A wake latches while the echo stands.
The old response lands at the
discard sink, LoadUnit section 3.4.
That response completes no retry.
It consumes no retry credit.
It writes no register.
Its effects are echo clear and fill.
The retry issues after that clear.
One demand stands for each entry.

Item 4, irrevocable device access.
Homes: LoadUnit 3.3 and 3.4.
Block invariant I11 states the form.
An IO/device pass registers no RAW.
It takes no `C_RAW` cause.
It takes no RAW nuke.
The commit gate already passed
every older store before re-issue.
RAR and forwarding still run
before PA accept.
A pre-accept replay issues no access.
PA accept is the issued edge.
That accept sets `echo_pending`.
The set bit is the issued mark.
No replay fate stands after accept.
The pass holds in s3 for response.
The response takes completion
or the device fault arm.
A device store beat takes the
same accept form at PSQ 3.5.
No cancel withdraws an accepted beat.

Item 6, fence gate.
Homes: VSQ 3.6 rule 8 and
LoadUnit 3.3 number 1.
`state_fence_hold[tid]` holds
`{valid, vsq_id}` for each thread.
A FENCE allocation sets the hold.
A younger FENCE overwrites the id.
The hold clears when `resp_frontier`
stands past the held id.
LoadUnit holds a pass at s2 while
the hold stands and `resp_frontier`
stands before the load `sq_snap`.
A covered load has its snapshot
after the fence entry.
That load waits until the frontier
reaches its snapshot.
Every older store then stands
response-complete, fence included.
No fence class field stands.
Every younger load is covered.

Item 7, split beat tag.
Homes: PSQ 0, 2, and 3.5.
TestbenchInjection 3 and 4 number 7.
Each accepted cacheable beat
holds its own `idx` tag.
A cross-line split holds two tags.
Both beats can stand outstanding.
The owner key and beat address
in each record name the fragment.
Reversed responses attribute
to their own beats.
A fault attributes to its own beat.
Each response returns tag and
owed count exactly once.
The `tlb_hint` names translation only.
It never names a drain beat.

Sites: LRQ 2, 3.3.
Sites: LoadUnit 1.3, 3.3, 3.4, 3.5.
Sites: VSQ 0, 1.3, 2, 3.6.
Sites: Parent 1.2a row 25, 3.4.
Sites: Block 0 I11, 6.5.
Sites: PSQ 0, 2, 3.5.
Sites: TestbenchInjection 3, 4.
Sites: dictionary three terms.
Queue row LSQ-62 stands open.

## Held structure residue

These parts need user judgment.
Each part adds structure or a
neighbour contract change.
None of them lands here.

- Composition item 1, C1 order.
  A per-attempt status sink reserve.
  A data sink for each continuation.
  Or ordering reserve before prologue.
  L1D composition stands owed.
- Composition item 2, release order.
  A per-line pending-release directory.
  Or a global line-transition barrier.
  Release acknowledgment queues
  with independent drain progress.
- Composition item 5, AMO and SC.
  A head-authorized indivisible request
  at the coherent owner.
  Or exclusive ownership with
  conflict detection and restart.
  Dependent publication hold state.
- Item 7 uncached split leg.
  One logical uncached access form
  with pre-issue legality check.
  Endpoint order position carriage.
- Item 6 narrowing legs.
  Fence predecessor and successor
  class fields and class gates.
  Speculative cache read validation.
  A younger store drain gate form.
- TLB echo replay gate.
  A `¬tlb_echo_pending` candidate term.
  That term stands outside item 3.
  The `C_TM` blocking form covers
  the named walk-wait arm only.
- NC LR replay after PA accept.
  The exclusive read duplicate arm.
  Item 4 names IO/device only.
- Physical structure items.
  The list stands in LSQ-63 record
  `landing_2027-01-01-physical-form.md`.

## Judgment calls, strikeable

- The fence register counts low-HW.
  It is one register for each thread.
  No array, CAM, scan, or port stands.
  If the user counts it as structure,
  item 6 stands held instead.
  The held form is this register
  plus the LoadUnit gate predicate.
- The fence predicate is stronger
  than frontier past the fence.
  A covered load waits frontier
  at its own snapshot.
  Stores between fence and load
  also discharge before the load.
  An older load can wait while
  a younger fence hold stands.
  That arm is conservative.
  Its wait target is response
  completion of older stores only.
  No store waits on that load
  for its own response completion.
  The multi-fence case stays sound.
  The youngest hold plus snapshot
  bound covers every older fence.
- The fence gate is a lane hold.
  No new LRQ replay cause stands.
  A younger same-lane pass waits.
  Vector generation reads the verdict.
- Item 4 exempt form reads as
  RAW exemption plus response hold.
  The accepted-response hold stands.
  Device data needs that response.
- Item 4 scope is IO/device load
  plus device store beat accept.
  NC LR stands in held residue.
- Item 7 scope is cacheable split.
  The uncached leg stands held.

## Qualification owed

- Replay wake before old echo lands.
- Old data after wake, before retry.
- Retry credit count stays one.
- Forward hit complete with echo set.
- Device PA accept, then replay cause.
- Device bank Nack before accept.
- Interrupt across device accept.
- Device fault response, one record.
- Store-buffering fence litmus.
- Two fences with a middle load.
- Older load under a fence hold.
- Fence cancel with hold standing.
- Split beats, reversed responses.
- Split beat fault attribution.
- Early tag reuse attempt fails.
- Device store beat cancel attempt.

Code conformance owed deviation chat.
The fence litmus proof also needs
the local-absorb order point proof.
That proof stands owed under LSQ-50.

## Gates

Gate results stand in the
landing report for this batch.
