---
kind: landing
date: 2027-01-01
topic: w46-custody-elimination
queue-id: LSQ-32
blocks: [LSQv2_LSQParentCL, LSQv2_MergeBuffer, LSQv2_VirtualLoadQueue, LSQv2_Block]
supersedes: []
---

# W46 custody queue elimination

Human-ruled 2027-01-01, array read audit:
the Parent W46 custody queue and its dedup
CAM (R at most 16 searches, E32, M5) are
deleted. Baseline Nova 372f017 plus the
uncommitted banking, NSQ ring,
pending-integration, held-dest, victim
presearch, LRQ counter, and DTLB tracker
batches. Uncommitted at landing.

- The free duty has three states for each
  fault record: stamped, pending, freed
  (Parent 3.7 point 6). Exactly one state
  is the free source at each time. The
  VLQ `w46_duty` bit, the `w46_capture`
  read, and the custody queue are deleted
  (VLQ 1.1, 1.2, 2; Parent 1.2b W18a, 2).
- Stamp: the dispatch router stamps the
  sibling-0 ROB entry with `fs_idx` and
  `sib_total − 1` (6 bits) at the
  sibling-0 accept (Block 3.1). The stamp
  width is `valid` plus
  `IdxW(FaultRecordEntries)` plus 6.
  Younger siblings and regenerated suffix
  entries carry no stamp. The stale
  `IdxW(VLQSize)` stamp width is restated.
- Pending: one register for each thread,
  `state_w46_pending[tid]`, 17 bits at
  parity (`valid`, `fs_idx`,
  `release_rob_idx`, `awaiting_regen`).
  The sibling-0 retire presentation
  captures the register and retires the
  stamp as a free source in the same edge.
  `release_rob_idx` is the sibling-0
  `rob_idx` plus `sib_total − 1`. The
  register fires and clears when the
  authoritative retire head passes the
  release index. The advisory `retire_pos`
  is never the compare operand.
  Retire-batch exit events process in
  program order: a fire precedes a
  capture in the same batch.
- Whole squash: the ROB squash walk
  presents the sibling-0 stamp, atomic
  with the `reclaimed` mark or
  backpressured on parent acceptance. The
  presentation is exempt from any walk
  `can_commit` gate. Fault-retire and
  interrupt fire from the stamp at a
  sibling-0 head and from the pending
  register at a younger-sibling head.
  Partial squash and undisturbed-tail
  truncation take the delayed head-pass
  form: no carrier event stands. The
  detail-loss re-latch boundary names a
  live sibling 0 under the stated
  no-younger-retire proof.
- Split-replay capture: the continuation
  record gains `cont_fs_idx`,
  `cont_release_rob_idx`, and
  `cont_release_valid` (138 to 154 bits
  for each thread, MergeBuffer 2, 3.6).
  A capture requires a non-empty
  surviving prefix; an ordinal-0 nuke is
  a whole kill. `cont_capture` (W51) sets
  the awaiting-regeneration state on a
  matching pending register; the awaiting
  state disables the release compare.
  `cont_release` (W52) re-targets an
  awaiting register to the regenerated
  last sibling. A sibling-0 retire that
  names `cont_fs_idx` reads the capture
  state through mesh row 24 and transfers
  the awaiting state or the release index.
  A whole kill before sibling-0 retire
  cancels the continuation and fires from
  the stamp. A record free that names
  `cont_fs_idx` clears the capture state.
- `fault_state_free` is a vec call, at
  most `max(commitWidth, SquashWidth)`
  frees in each cycle (Parent 1.2b W46,
  MergeBuffer 1.1). A presentation source
  backpressures past the vec width. No
  skid queue stands. A same-cycle free
  and allocation of one `fs_idx` order
  free first, or the allocation excludes
  the freeing slot. Reset clears the
  pending register with no fire. Thread
  exit fires a standing pending free.
- The pending fire rests on the
  MergeBuffer custody claim: no sibling
  retires while its retry cflow or fault
  disposition is unsettled (MergeBuffer
  3.4 #6a, #9). The landing cites the
  reliance; it does not add to it.
- External conformance, flagged, no file
  changed there: Commit, ROB, and the
  dispatch router present the exit events
  in program order for each thread:
  retire-batch sibling-0 stamps with
  `sib_total − 1`, squash-walk sibling-0
  stamps, and the fault or interrupt head
  stamp. `SquashWidth` is the ROB walk
  presentation width. Commit never calls
  W46.
- Judgment calls, strikeable: the delayed
  truncation form over a carrier event;
  the `can_commit` exemption form for the
  walk presentation; capture state held
  in the continuation record with W51 and
  W52 notices over a parent-side capture
  register.
- Code conformance is owed by the
  deviation chat (LSQ-32). LSQ-27 residue
  is restated: its w46_duty and custody
  form is deleted by this landing.
Clarity expansion (2027-01-01 audit, no mechanism change):
- Notation at Block 0. The deleted CAM is at most
  16 x 32 x 5, at most 2,560 endpoints. M5 is the
  `fs_idx` match width at parity.
- The state table stands at Parent 3.7 point 6.
  Stamped, pending, and freed are the three free
  states. Awaiting-regeneration is a pending
  sub-state with the release compare disabled.
  Exactly one state is the free source at a time.
- The release index is inclusive. It names the
  last sibling itself. The head passes it only
  after that sibling retires. A whole load in one
  retire batch captures, then fires, inside the
  batch sequence. Derived reading, flagged: the
  spec words are head passes, capture and fire in
  that order, and fire before capture in a batch.
- Tid form: the pending register is per thread.
  Each vec item carries its own `tid`. At most
  one pending free stands for each thread, since
  retire is in order and at most one vector load
  is partially retired. Residue: the vec call
  also carries a leading `tid`. No spec sentence
  states whether one vec call mixes threads, or
  which `tid` value is authoritative. The item
  `tid` reading above is derived, flagged.
- W51 and W52 no-match arms: a notice that matches
  no pending or awaiting register is not lost.
  The continuation record holds `cont_fs_idx`,
  `cont_release_rob_idx`, and `cont_release_valid`
  until the sibling-0 retire presentation captures
  them through mesh row 24. A second capture
  overwrites that state and re-enters awaiting by
  W51. Residue: a W52 notice that matches a
  pending register outside the awaiting state
  stands in no spec sentence.
- Backpressure: a presentation source backpressures
  past the vec width `max(commitWidth,
  SquashWidth)`. The squash walk presentation is
  atomic with `reclaimed`, or the walk holds. No
  free drops. No skid queue stands. Residue: a
  pending-register fire that loses the vec width
  in its cycle stands in no spec sentence. The
  register-hold reading is derived, flagged, from
  no free drops.
- External presentations stand in the Parent 3.7
  table: dispatch-router stamp, retire-batch
  stamps, squash-walk stamp, fault or interrupt
  head. Commit never calls W46. Reset clears the
  pending register with no fire. The pool
  invalidates as a whole. No stamped or pending
  duty survives reset. Thread exit fires a
  standing pending free, then clears.

