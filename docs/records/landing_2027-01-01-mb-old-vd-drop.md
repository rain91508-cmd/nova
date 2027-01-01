---
kind: landing
date: 2027-01-01
topic: mb-old-vd-drop
queue-id: LSQ-20
blocks: [LSQv2_Block, LSQv2_MergeBuffer, LSQv2_LoadUnit, LSQv2_VectorLSQ]
supersedes: []
---

# MergeBuffer saved destination value drop

Human-ruled 2027-01-01. Baseline Nova 14c1741
plus the uncommitted chunked-walks, staged
PSQ CAM, LRQ-size, and fault-slim landings.
Uncommitted at landing.

- No slot stores a saved destination value.
  The slot latches `prev_vec_reg` at
  `alloc_slot` (MergeBuffer 1.1, 2). The id is
  `PhysVecRegW` wide. The previous register
  stays live until the instruction commits,
  so the id is a stable read key for the slot
  life. At trap resume it names the committed
  pre-trap partial result.
- Policy fill reads on demand through
  `vrf_fill_read` (MergeBuffer 1.2, 3.1 #2):
  at most one grant in each cycle across all
  slots, arbitrated against issue reads,
  oldest owed fill first, request held until
  grant. The returned value is registered.
  The fill write offers in the next cycle.
  Fill bytes and beat bytes are disjoint, so
  order does not matter. Completion, slot
  release, and fault fire wait for the fill
  grant. A `fill_pending` flag tracks the
  owed fill. Squash drops the request.
- A fully participating uop owes no fill and
  fires no read. The request may fire at the
  `vec_exec_context` edge and no later than
  the first arrival. Vacuous completion,
  truncation restore, and fault cover owe
  fills in the same form. Fault cover
  serializes at one read grant in each cycle.
  A later fault lowering reads again. No
  covered value is stored.
- Agnostic policy is unchanged: masked and
  tail elements are undisturbed for either
  `vma` or `vta` value.
- Judgment call, strikeable: when
  `prev_vec_reg == dest_vec_reg`, no read and
  no fill write fire. The value already
  stands in the destination. The
  wholly-truncated `dest_alias_old` form is
  unchanged and owes no fill.
- Wires removed: the `VLEN` value leaves
  `execute_vec_load` and `vec_exec_context`
  in Block, LoadUnit, VectorLSQ, Parent W2a,
  and TestbenchInjection. Issue reads no
  destination value for a vector load.
- Storage: slot 240 bits to 120 bits at
  parity (116 minimal). The 128-bit value
  leaves. `prev_vec_reg` (7) and
  `fill_pending` (1) enter.
- External conformance flagged, no file
  changed there: Rename must keep the
  previous physical register id per vector
  load uop and Dispatch must deliver it in
  the dispatch payload for `alloc_slot`.
  ReadOperand must not read a destination
  value at vector load issue, and its
  source wording must name the previous
  register, not the allocated destination.
  PhysRegFile must arbitrate the one fill
  read grant in each cycle against issue
  reads.

Code conformance is owed in the deviation
chat: slot form, payload changes, fill read
arbitration, and fill-gated completion.

Clarity expansion (2027-01-01 audit, no mechanism change):
- `fill_pending` carries an owed byte set. A
  fault lowering that widens the set updates the
  request. A lowering after the read grant owes
  a second fill for the uncovered bytes. No fill
  coalesces across a grant boundary.
- The `prev_vec_reg == dest_vec_reg` arm covers
  the vacuous path too. That uop sets
  `dst_initialised` at context evaluation and
  enqueues with no grant wait.
- A repeat `dst_initialised_set` at a cover
  grant is idempotent. The first set is the
  initialization event.
- Cross-thread fill arbitration is any
  work-conserving round-robin order. Inside one
  thread, the oldest owed fill wins. The choice
  changes latency only.

