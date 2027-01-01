---
kind: landing
date: 2027-01-01
topic: nsq-ring
queue-id: LSQ-26
blocks: [LSQv2_Block, LSQv2_LSQParentCL, LSQv2_VectorLSQ, LSQv2_TestbenchInjection]
supersedes: []
---

# NSQ per-thread vsq-indexed ring

Human-ruled 2027-01-01: the NSQ identity
scan is unnecessary. The queue is VSQ-ordered.
Squash drains by range, not by scan. The
proposal was audited functionally correct with
conditions. Baseline Nova 372f017 plus the
uncommitted RAW, RAR, and StoreSet banking
batches. Uncommitted at landing.

Audit: a shared ring indexed by the low bits
of `vsq_id` is unsound. The id is a per-thread
age key. Two threads hold live entries with
equal low bits. The ring must partition per
thread like the VSQ. Partitioning loses no
capacity. A holder never outlives its VSQ
entry. The per-thread live holders are bounded
by the per-thread VSQ depth.

- `state_nsq[tid][slot]` is the per-thread
  ring (Parent 2, 3.6 rule 4). One slice holds
  `VSQSize / NumEnabledThreads` slots. The
  slices total `NSQSize = VSQSize`. The slot
  index is the low `SQIdxW` bits of `vsq_id`.
  One slot exists for each VSQ position. Each
  slot stores `valid`, the full `vsq_id` tag,
  the Instruction reference, and `nsLsElem`.
  No owner field exists. The slice index is
  the owner. Every read compares the tag.
- Parked, admitted, live, and released are
  derived. No holder state bit exists. A
  holder is live exactly when the slot is
  valid, the tag equals the read position, the
  VSQ entry is allocated and not marked, and
  the position is not before `psq_cmt_ptr`.
  A live holder is parked exactly when
  `psq_resv_ptr` is before its `vsq_id`.
  Release is the commit pointer passing the
  position. No release walk runs. No slot
  clear runs. A placeholder position writes
  no slot. The position is a hole. A stale
  slot at a hole fails the tag compare.
- The NSQ-full gate is deleted. The holder
  writes the slot of its own VSQ position.
  The position is unique among live VSQ
  entries. Dispatch stalls on `VSQ-full` only.
  The admission conjunction is four terms
  (Block 0 I1, Parent 3.1 #2). An assert guards
  the slot write. The slot tag is invalid,
  dead-derived, or exactly one slice depth
  older than the incoming `vsq_id`.
  Dead-derived means the slot still holds a
  stale tag, but the live conjunction above
  fails for that tag: its VSQ entry is
  marked, deallocated, or before
  `psq_cmt_ptr`. The stale contents stay in
  place until this write overwrites them.
- Squash runs no drop, no range clear, and no
  tail rewind. VSQ allocation is forward-only
  across squash. Squashed holders die by
  derivation through the VSQ `marked` bit.
  One pointer action runs (Parent 3.2 order
  7b). A head candidate inside the squashed
  range resets to the VSQ enqueue frontier.
  The whole parked suffix died with it.
- `state_nsq_head[tid]` is the promotion-head
  candidate position. The candidate is empty
  exactly at the VSQ enqueue frontier. The
  candidate skips placeholder holes, dead
  slots, released slots, and admitted slots by
  the chunked walk. Each cycle examines at
  most `NsqWalkChunk` positions (Block 2.3). The
  promotion fire checks the slot first. The
  slot must be valid, tag-matched, live, and
  parked-derived. A lagging candidate delays
  promotion only. The `own-head-empty` term
  reads the candidate. A candidate still
  skipping reads not-empty, so the lag never
  admits an arrival past a parked head.
- Replay reads the holder slot by direct index
  from the named `vsq_id`. The segment
  validation probe reads parked chunk fields
  at consecutive slot indices. Dispatch writes
  at most `StoreInsertPorts` distinct slot
  indices in one cycle. Slot reuse follows
  VSQ dealloc, which implies drained and
  outside every replay window. The tag compare
  rejects the stale slot before reuse.

Judgment calls, strikeable: a `psq_resv_ptr`
retreat resets the head candidate to the
oldest re-parked position, the victim on a
hit and the waiter on an empty search. The
audit named squash reset and chunked skip.
The retreat arm is the same form. Without it
the candidate stands past the re-parked
window and no promotion fires. The
`own-head-empty` lag form is conservative
parking during hole skip, bounded by the
chunk rate.

Code conformance is owed in the deviation
chat: ring partition, derived state, head
candidate with chunked skip, squash and
retreat candidate resets, and deletion of the
NSQ-full gate. Queue LSQ-26 carries the
residue.
