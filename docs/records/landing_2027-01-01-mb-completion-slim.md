---
kind: landing
date: 2027-01-01
topic: mb-completion-slim
queue-id: LSQ-21
blocks: [LSQv2_Block, LSQv2_MergeBuffer, LSQv2_LoadUnit, LSQv2_VirtualLoadQueue]
supersedes: []
---

# MergeBuffer completion queue slimming

Human-ruled 2027-01-01 (option C). Baseline
Nova 14c1741 plus the uncommitted
chunked-walks, staged PSQ CAM, LRQ-size,
fault-slim, and old-vd-drop landings.
Uncommitted at landing.

- Completion record identity is the VLQ
  entry: `{tid, entry_id, dest_vec_reg,
  kind}`, 18 bits at parity (`entry_id` 9,
  `dest_vec_reg` 7, `kind` 2; `tid`
  symbolic). `kind` encodes `clean`,
  `squashed`, `dest_alias_old`, or
  `carrier`, mutually exclusive. No
  `rob_idx`, `uop_idx`, or `seqnum` stands
  in the record. Arbitration and squash
  read `rob_idx` and `fs_idx` through the
  VLQ entry; the entry stays resident and
  readable while the record stands, and
  the squash purge covers the whole queue
  in the squash pass, so no record
  outlives its entry into re-allocation.
  Fire gates on the VLQ entry reading
  `allocated` and not marked.
- Depth is a dispatch credit:
  `CompletionQueueEntries` config, default
  32 at every tier, shared pool, SMT floor
  `CompletionQueueEntries >=
  NumEnabledThreads` as a capacity assert
  only. Each accepted uop takes one credit
  at `alloc_slot`; no credit NACKs
  dispatch. Segment chunk groups reserve
  credits with chunk-group slots. A clean
  enqueue transfers the slot credit to the
  record; fire, squash drop, fault fire,
  and squash slot death return it.
  In-order dispatch gives the oldest uop
  its credit first, so a gated carrier
  cannot starve undispatched siblings.
  Storage: 18 bits x 32 = 576 bits at
  parity, against the VLQ-sized queue
  before.
- `seqnum` is a probe: diagnostic echo on
  `alloc_slot` and `create_vec_load`,
  write-only in design, testbench-readable,
  excluded from functional storage and
  totals, never a match key. The signature
  position stays.
- Carrier leg stated: the segment
  `vl_new` carrier enqueues a
  `carrier`-kind record at chunk release.
  At fire it reads `fs_idx` through its
  VLQ entry and the pending `vl_new` and
  finality counters from the fault record,
  carries `vl_new` only on the
  partial-success disposition, and fires
  bare on a trap disposition. It holds its
  completion credit until fire or squash
  drop. This closes the unstated carrier
  record form.
- LoadUnit coalesce re-keys from
  `(tid, entry_id, uop_idx)` to
  `(tid, entry_id)`; drop naming carries
  `(tid, entry_id)` only, at most
  `CompletionQueueEntries +
  MergeBufferSize` names in one squash
  pass.

Code conformance is owed in the deviation
chat: record form, credit admission,
probe classification, carrier fire gate,
and the coalesce re-key.

Clarity expansion (2027-01-01 audit, no mechanism change):
- One completion scan selects up to `VLoadPorts`
  winners from its snapshot. The chunk bound
  counts candidates examined, not fires. No
  winner fires before the scan covers the
  snapshot.
- A squash-dropped candidate leaves the snapshot
  and never fires. If it held the oldest
  register, the scan restarts on the remainder.
  A faulted arrival during a clean scan pauses
  the clean scan. The clean snapshot resumes
  after a faulted scan finds no ready faulted
  completion.
- The `carrier`, `dest_alias_old`, and `squashed`
  conditions are disjoint by construction. An
  overlap is a hard assert. No precedence rule
  stands.
- A squash that clears a chunk reservation
  returns each unspent reserved credit once.
  The credit invariant is: free credits, plus
  slot-held credits, plus record-held credits,
  plus unspent reserved credits, equals
  `CompletionQueueEntries`.

