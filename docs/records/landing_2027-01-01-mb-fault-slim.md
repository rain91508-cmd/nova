---
kind: landing
date: 2027-01-01
topic: mb-fault-slim
queue-id: LSQ-19
blocks: [LSQv2_Block, LSQv2_MergeBuffer, LSQv2_VectorLSQ]
supersedes: []
---

# MergeBuffer fault record slim form

Human-ruled 2027-01-01, option B. Baseline Nova
14c1741 plus the uncommitted chunked-walks,
staged-PSQ-CAM, and LRQ-size landings.
Uncommitted at landing.

- Fault record: 314 bits to 34 bits at parity.
  Fields: `valid`, owner `(tid, rob_idx)`,
  `vl_new`, `sib_remaining_dispatch`, and
  `sib_unsettled` (MergeBuffer 2). The two
  counters witness undispatched and unsettled
  siblings. Finality is both counters at zero.
  The carrier settles at enqueue or chunk
  release, before its gated fire.
- Deleted: `ctx_arrived` and `e_first`. The
  counters, slot mask, and `has_exec_context`
  witness every former use. The trap predicate
  never read `e_first`.
- Depth: `FaultRecordEntries` config, default
  32 at every tier (Block 2.2, 2.4). The pool
  is shared across threads. A full pool NACKs
  sibling-0 `alloc_slot` and backpressures
  dispatch. Allocation is in dispatch order.
  Holders commit and free independent of the
  pool. SMT capacity floor:
  `FaultRecordEntries ≥ NumEnabledThreads`
  (Block 2.6, config-sweep assert, capacity
  only, no admission reservation).
- Chunk reservation: `state_chunk_reserved[tid]`,
  one 3-bit register for each thread
  (MergeBuffer 2). Dispatch spread holds at
  most one segment instruction for each thread.
- Continuation: `state_continuation[tid]`, one
  138-bit record for each thread (MergeBuffer
  2, 3.6). Fields: `cont_valid`,
  `cont_template`, `cont_vl`, `cont_vstart`,
  `cont_next_ordinal`, `cont_attempt`. The
  surviving prefix is the ordinals below
  `cont_next_ordinal`. No surviving map stands.
  Capture takes the template, `vl`, and
  `vstart` at the nuke. No template latches at
  sibling-0 dispatch. `cont_template` leaves
  the `alloc_slot` payload.
- External conformance flagged: the ROB/Decode
  template source must survive prefix
  retirement and present the template, `vl`,
  and `vstart` at capture. No ROB or Decode
  file changed here.
- Storage: fault table 34 by 32 = 1,088 bits.
  Continuation adds 138 bits for each enabled
  thread. The former form was about 39 Kb.

Code conformance is owed in the deviation chat:
record form, pool depth and floor assert,
per-thread registers, payload change, and
counter finality. ROB/Decode owns template
capture.

Clarity expansion (2027-01-01 audit, no mechanism change):
- `vl_new` resets to the all-ones sentinel. The
  sentinel reads as unset. No valid bit stands.
  A fault element never equals the sentinel.
- `sib_total` is the instruction uop count. Each
  sibling decrements `sib_unsettled` exactly
  once, at its first settle event. A retry fault
  after a delivery fire is no second settle.
- `alloc_slot` is bundle-atomic. A not-ok bundle
  changes no slot, credit, record, counter, or
  reservation. A squash that clears the chunk
  reservation returns each unspent reserved
  completion credit once.
- The 138-bit continuation form above predates
  the `cont_fs_idx` and release fields. The
  current record is 154 bits for each thread
  (MergeBuffer 2, 3.6). The storage total in
  MergeBuffer 2 excludes it in both forms.

