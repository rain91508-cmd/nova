---
kind: landing
date: 2027-01-01
topic: bank-grant-capacity
queue-id: LSQ-56
blocks: [LSQv2_Block, LSQv2_LQSupport, LSQv2_LoadQueueRAW, LSQv2_LoadQueueRAR, LSQv2_LoadQueueReplay, LSQv2_LSQParentCL, LSQv2_PhysicalStoreQueue]
supersedes: []
---

# Bank grant and capacity, partial

Auto-ruled 2027-01-01 under the user
auto rule: adopt the reviewer
recommendation when hardware cost is
low under the hardware guidelines.
Stop for user judgment if an array,
CAM, scan, or index port is added.
Audit blocker 10
(`audit_2027-01-01-nova-lsqv2.md`),
reviewer fix 10 step 1 only.
Contract cleanups from fix 10 also land.
Baseline Nova `9a08c02` plus
uncommitted LSQ-49 to LSQ-55.
This landing is uncommitted.
Settlement structure stands held.
The held part is named below.

## Problem context

Bank depths broke two capacity rules.
Parity RAW bank depth is 14.
Parity RAR bank depth is 24.
Minimal RAW bank depth is 3.
Minimal RAR bank depth is 6.
Depths 14, 3, and 6 fail divisibility.
The old rule required `size % 4 == 0`.
RAW admission also required headroom.
The rule required free above `LoadPorts`.
`LoadPorts` is 3 at both tiers.
A minimal RAW bank holds 3 entries.
That bank could never register.
RAW Nack also read empty alone.
One or two free slots could not
authorize a partial grant by that fact.
RAR wake required 3 free slots.
One or two free slots woke nobody.
The store slot carried `rob_idx`.
No consumer read that field.
The deferred site cannot form it.
The snapshot point read two ways.
One form used presentation cycle.
The banking form used queue entry.

## Hardware cost check

No array storage stands added.
No CAM stands added.
No scan stands added.
No index port stands added.
No counter stands added.
Each bank FreeList already holds
the registered count `state_fl_count`.
Each bank already holds its own
pending-free mask `state_free_mask`.
Confirmed allocations decrement the count.
Drain pops increment the count.
That count is the available count.
Prior confirms this cycle deduct once.
That term already stood in the formula.
The grant compare is offset against count.
That compare already stood per request.
The partial group uses the popped set.
That set already stood in the drain.
Its valid mask names the popped bits.
No padded bit stands.
RAW prealloc window state is removed.
That removal deletes state, adds none.
Wake reads already stood per bank.
Only the flag meaning changes.
Snapshot state already rode the record.
Only its sampling cycle is fixed.
Store `rob_idx` removal deletes a field.
Cost is low.
The auto rule therefore applies.

## Mechanism

Home: LQSupport section 1.1.
The available count stands there.
The instance count stands there.
RAW holds `RawBanks` instances.
RAR holds `RarBanks` instances.
PSQ holds `PsqBanks` instances.
LRQ holds one instance.
Each PSQ instance serves one bank.
That statement was missing or wrong.
PSQ section 0 now agrees with it.

For `k` requests to one bank,
grant the first `min(k, available)`.
The order is call presentation order.
No later lane skips a denied lane.
A denied lane keeps its request.
RAW and RAR denial goes to replay.
The wake term is `available > 0`.
That term is a hint only.
The woken lane re-arbitrates.
A lost grant Nacks and re-blocks.
`raw_bank_full` means available zero.
`rar_bank_full` means available zero.

RAW Nack reads actual available count.
Empty alone is not the test.
Example: minimal RAW bank, depth 3.
Available 3 registers three lanes.
Available 2 registers two lanes.
One lane Nacks in that case.
Available 1 registers one lane.
Two lanes Nack in that case.
Available 0 Nacks every lane.
No `free > LoadPorts` rule stands.

Partial free groups are legal.
The drain pops at most `free_width`.
The last group can hold fewer bits.
Its valid mask names popped bits only.
Example: parity RAW bank, depth 14.
A full burst drains 4, 4, 4, 2.
The last mask names 2 slots only.
No divisibility rule binds RAW banks.
No divisibility rule binds RAR banks.
Block section 2.6 states both depths.
Parity is RAW 14 and RAR 24.
Minimal is RAW 3 and RAR 6.

Snapshot stands at successful queue entry.
A denied presentation takes no snapshot.
The presenter keeps the slot.
It presents the slot again later.
Successful entry takes the snapshot then.
Queue wait after entry moves no snapshot.
The bypass mask samples the same cycle.

No store `rob_idx` rides the slot.
Both fire sites share one tuple.
The tuple is `(tid, vsq_id, paddr, byte_present)`.
Age and guard both read `vsq_id`.
Training reads `store_vsq_id`.
No real consumer existed.
No subpart stopped for that field.

Sites: LQSupport 0, 1.1, 1.1a, 2, 3.5.
Sites: RAW 0, 1.1, 1.2, 1.4, 2.
Sites: RAW 3.1, 3.3, 3.4, 4.
Sites: RAR 0, 1.3, 2, 3.1, 3.4, 3.5.
Sites: Block 2.3, 2.6.
Sites: Parent status rows 20, 21.
Sites: LRQ 1.2, 2, 3.2 wake rows.
Sites: PSQ 0, 2 free-list rows.
Sites: dictionary three terms, bank row.
Queue row LSQ-56 stands open.

## Held residue, exact additions

These parts need user judgment.
Each part adds storage or fields.
None of them lands here.

- One ordered group FIFO per channel.
  Group capacity reserves before ack.
- Group and member fields per slot.
  The fields ride each accepted record.
- Remaining-member count per group.
  P3 decrements by finishing members.
- Settlement pulse serialization.
  One ready head retires per channel.
  That rule covers an idle P3 cycle.
  Empty and voided groups persist.
- Generation or voiding redesign.
  Every slot lifetime end voids pairs.
  Or generation modulus exceeds reallocations.
  The wrap bound needs that proof.
- Store identity carry across retry.
  Stale presenter cancel on replay-free.
  Both bind to the group form above.

Current settle text stands unchanged.
Current generation text stands unchanged.
This landing proves no wrap bound.

## Judgment calls, strikeable

- Fair order is presentation order.
  The grant is a prefix of that order.
  No rotation counter stands added.
  Cross-cycle rotation needs state.
  That form stands for user judgment.
- RAW exact grant replaces prealloc.
  The registered count is the judgment.
  The window snapshot state is deleted.
  No headroom term remains.
- Drain rate is per FreeList instance.
  Each bank mask drains at `free_width`.
  A global drain arbiter adds structure.
  No such arbiter stands added.
- Bank-full means available zero.
  Status readers see the new meaning.
  Wake semantics need that meaning.
- Divisibility removal is bank-scoped.
  LRQ and PSQ depths still divide.
  No rule change was needed there.

## Qualification owed

- Minimal RAW bank, available 3, 2, 1, 0.
- Three lanes to one minimal bank.
- Denied lane wake and re-arbitration.
- Wake hint loses to a new lane.
- Parity RAW burst of 14 frees.
- Partial group mask of 2 bits.
- Minimal RAR bank, depth 6 drain.
- Concurrent returns during grant.
- Occupancy sweep, zero to bank depth.
- Snapshot after presenter stall.
- Registration during presenter stall.
- Deferred fire without store `rob_idx`.
- PSQ bank instance count check.
- Conservation of `state_fl_count`.

Code conformance owed deviation chat.

## Gates

Gate results stand in the
landing report for this batch.
The record gate failure for
`audit_2027-01-01-issue-queue-review.md`
stands pre-existing.
That record holds no frontmatter.
This landing adds no such failure.
