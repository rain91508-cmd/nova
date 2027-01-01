---
kind: landing
date: 2027-01-01
topic: settle-group-fifo
queue-id: LSQ-60
blocks: [LSQv2_LoadQueueRAW, LSQv2_PhysicalStoreQueue, LSQv2_StoreUnit, LSQv2_Block, LSQv2_LSQParentCL]
supersedes: [landing_2027-01-01-bank-grant-capacity.md]
---

# RAW settle-group FIFO, pulse serialization

Human-ruled 2027-01-01.
The user accepted the priced cost.
Audit blocker 10
(`audit_2027-01-01-nova-lsqv2.md`),
reviewer fix 10 steps 2 to 4.
Step 1 landed under LSQ-56.
This landing closes the held part.
Baseline Nova `9a08c02` plus
uncommitted LSQ-49 to LSQ-59.
This landing is uncommitted.

## Problem context

RAW checks each store cflow address.
The check runs in a banked pipeline.
Two fire channels present slots.
Site 1 is the STA channel.
Site 3 is the deferred channel.
Each channel holds one settle pulse.
The pulse carries no tag.
PSQ reads the pulse as check complete.
PSQ matches the pulse to recorded slots.

Bank waits split one presentation.
Some slots enter a bank queue.
Other slots stall at the presenter.
The stalled slots enter later cycles.
The old text settled presentations.
No state held presentation order.
Two groups can finish together.
Different bank waits cause that case.
One pulse for each channel cannot
name two finishes in one cycle.
A delayed pulse also needs a home.
An idle P3 cycle must still pulse.
The 3-bit generation proof also failed.
The proof quoted a six-cycle bound.
Queue wait and pulse serialization
stood outside that derivation.

## Accepted hardware cost

Storage is about 264 bits at parity.
One group FIFO serves each channel.
The depth `RawSettleGroupDepth` is 8.
An STA entry holds valid and remaining.
Remaining is 2 bits at the defaults.
A deferred entry holds the same form.
Remaining is 1 bit at the defaults.
Head, tail, and count add about 16 bits.
Group FIFO storage is about 56 bits.
Each accepted record gains 5 bits.
The group index is 3 bits.
The member index is 2 bits.
Bank queues hold 16 records.
The pipeline holds at most 12 records.
Record fields add about 140 bits.
`alloc_gen` widens from 3 to 4 bits.
That widening adds 64 bits at parity.
Ports: one group allocation write
for each channel in each cycle.
P3 decrements at most 3 STA groups
and 1 deferred group in each cycle.
Each decrement is one small
read-modify-write into an 8-entry FIFO.
One head retire runs for each channel.
No CAM stands added.
No scan stands added.
No external port stands added.

## Mechanism

Home: RAW section 3.3 rule 6.
One settle group forms for each
channel in each cycle with at least
one successful bank queue entry.
The group holds exactly the slots
of that channel entering that cycle.
A refused slot joins no group.
The slot joins its later cycle group.
Original presentation, retry, and P0
cohorts never mix in one group.
Example: three STA slots present.
Two enter and form group G.
Remaining starts at 2.
One slot stalls and enters later.
That slot forms group G+1.
The pulse retires G before G+1.
That order stands when the G+1
member reaches P3 first.

Capacity reserves before acknowledgement.
A slot accepts only with bank queue
space and channel group FIFO space.
The test reads the committed count.
A same-cycle head retire funds
no same-cycle allocation.
A full FIFO clears every accept bit
of that channel in that cycle.
The other channel uses its own FIFO.
A full FIFO stalls new accepts only.
Bank queues and pipeline keep draining.
Group retire keeps firing.

Each accepted record carries the
group index and the member index.
The member index is presentation
slot order among entering slots.
Each accepted slot reaches P3 once.
No squash flushes a queued record.
Death masks clear and work advances.
At P3 the contributor decrements
its group remaining count by one.
An annulled selection decrements too.
Annulled work is completed work.
Same-cycle finishes can name
distinct groups on one channel.
Members of one group aggregate
into one decrement of that count.

Retire reads committed head remaining.
A zero head fires the channel pulse.
The head pops at that cycle edge.
At most one group retires for
each channel in each cycle.
Retire runs with no P3 result.
A ready group behind a busy head
waits in the FIFO.
A fully annulled or voided group
persists until its pulse.
No empty group allocates.
Allocation requires one entering slot.
Fairness is per-channel order.
No cross-channel arbitration exists.

Depth 8 covers full-rate accepts
at the defaults, also at
`RawBankPorts = 1`.
A member finishes at most 6 cycles
after queue entry at `P0Slots = 4`.
One group allocates in each cycle
for each channel at most.
One pulse retires in each cycle.
The pulse keeps pace by induction.
A smaller depth backpressures accepts.
Correctness stands at any depth
of at least 1 (Block section 2.6).

Presenter identity carries unchanged.
The STA lane holds `(tid, vsq_id,
ps_idx, alloc_gen)` with the payload.
Retry presents the same slot.
No second `write_addr` fires.
No second StoreSet mark fires.
Replay-free, window-cancel, or
redirect kill cancels the held slot.
The cancelled slot presents no more.
Re-STA is a fresh detection run.
The deferred candidate already holds
identity and rechecks each cycle.
A group FIFO stall holds it the same
as a bank queue stall (PSQ 3.9).

PSQ `settle_record` mirrors the form.
Two FIFOs hold accepted groups.
Depth is `RawSettleGroupDepth`.
A pair pushes on the accept edge.
A stalled slot pushes nothing.
The oldest group leaves at pulse.
The group leaves even when every
pair stands voided.
Redirect clean voids reached pairs.
Replay reset voids entry pairs.
Voided pairs set no settled bit.
The RAW group still pulses in order.

Generation form replaces void-all.
`alloc_gen` width is
`max(4, ceil(log2(P0Slots + 4)))`.
The width is 4 bits at defaults.
A pair pulses at most
`P0Slots + 3` cycles after entry.
Bank queue depth is `P0Slots`.
Each bank dequeues at least one
record in each cycle.
Member P3 stands at most
`P0Slots + 2` cycles after entry.
Group order induction gives the
pulse bound stated above.
A slot reallocates at most once
in each cycle of that window.
The modulus exceeds `P0Slots + 3`.
A fresh occupant never matches
an old pair.
No fresh allocation reads settled
from an old pulse.

Sites: RAW 0, 1.1, 1.3, 1.4, 2.
Sites: RAW 3.3 rules 4 and 6, 4.
Sites: PSQ 2, 3.9, 4.
Sites: StoreUnit 3.2 rule 1b, 4.
Sites: Block 2.3, 2.4, 2.6.
Sites: Parent W4 and W4b.
Sites: dictionary two terms.
Queue LSQ-60 stands open.
LSQ-56 held text now points here.

## Judgment calls, strikeable

- Parameter name and depth 8.
  The reviewer form left D open.
  The priced form used D = 8.
  Default stands at every tier.
- Pulse retire reads committed zero.
  The earliest pulse stands one cycle
  after the last member P3 edge.
  A same-edge pulse needs a
  combinational zero path to output.
- Generation widening over void-all.
  The reviewer preferred explicit
  voiding on every lifetime end.
  The priced form widened instead.
  Existing voiding arms stand.
  The modulus proof carries the rest.
- Member index is uniform 2 bits.
  The width derives from `P0Slots`.
  The deferred channel needs 1 bit
  at the default width of 1.
- Same-cycle retire funds no accept.
  Registered capacity keeps the
  reserve test off the retire path.
- Stale `rob_idx` sentence removed
  from Parent W4b.
  LSQ-56 removed that payload field.

## Qualification owed

- Partial admission, two of three.
- Refused slot in later group.
- Two groups finish together.
- Ready group behind busy head.
- Pulse in an idle P3 cycle.
- Group FIFO full, accepts stall.
- Drains continue while FIFO full.
- Other channel accepts while full.
- Annulled member decrements count.
- Fully voided group still pulses.
- Repeated replay-free, held slot.
- Stale presenter cancel on kill.
- Slot reallocates before pulse.
- Generation wrap bound at defaults.
- Worst legal `RawBankPorts = 1`.
- Deferred stall, then acceptance.
- Fresh occupant never settled
  by an old pulse.

Code conformance owed deviation chat.

## Gates

Gate results stand in the
landing report for this batch.
The record gate failure for
`audit_2027-01-01-issue-queue-review.md`
stands pre-existing.
That record holds no frontmatter.
This landing adds no such failure.
