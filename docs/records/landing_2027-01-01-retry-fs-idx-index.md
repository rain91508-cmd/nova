---
kind: landing
date: 2027-01-01
topic: retry-fs-idx-index
queue-id: LSQ-33
blocks: [LSQv2_Block, LSQv2_LoadUnit, LSQv2_LoadQueueReplay, LSQv2_MergeBuffer, LSQv2_VectorLSQ, LSQv2_TestbenchInjection]
supersedes: []
---

# Retry fault fs_idx direct index

Human-ruled 2027-01-01, array read audit:
the `set_retry_fault` owner match over
the MergeBuffer fault-record table
(R3 searches, E32, M about 11) is
deleted. Baseline Nova 372f017 plus the
uncommitted banking, NSQ ring,
pending-integration, held-dest, victim
presearch, LRQ counter, DTLB tracker,
and W46 custody batches. Uncommitted at
landing.

- Carrier: `fs_idx` rides
  `execute_vec_load` from the IQ dispatch
  echo that already holds it (Block
  3.5(a), LoadUnit 1.1, VectorLSQ 1.1,
  TestbenchInjection execute side). No
  new dispatch state stands. The
  coalesce stage writes `fs_idx` into
  the LRQ entry's `mb_link` at
  `generation_alloc`, beside `mb_index`
  (LRQ 2: stored minimum
  `{mb_index, fs_idx, bank_map}`,
  `IdxW(FaultRecordEntries)` wide, 5
  bits at parity for each of the
  `LRQSize` entries). A vector winner's
  `mb_link` rides `reissue_out` back to
  the presenting pass (LRQ 1.3). The
  presenting cflow's own LRQ entry is
  the carrier lifetime proof. The slot
  copy is gone exactly when the call
  fires, so no slot read stands.
- Direct index: `set_retry_fault` takes
  `(tid, fs_idx, uop_id, FaultInfo)`
  (MergeBuffer 1.1, 3.4 #9; LoadUnit 1.2,
  3.4 row 2, 3.7). MergeBuffer
  direct-indexes
  `instr_fault_state[fs_idx]`. `uop_id`
  stays for carrier identity and the
  tied-minimum lowest-`uop_idx` rule.
  The fault-record owner `(tid, rob_idx)`
  stays as the squash key and the guard
  datum (MergeBuffer 2). At most
  `LoadPorts` presentations in one cycle
  can name one record. Their `vl_new`
  updates merge by minimum in that
  cycle, in the merged-latch form.
- Guard: the update lands only if the
  indexed record is `valid` and its
  owner `tid` equals the presented
  `tid`. A presentation that fails the
  guard drops. Squash and redirect kill
  pipeline presentations in the same
  pass, before a same-cycle
  `set_retry_fault` commits. The guard
  converts the squash race into a drop.
  It never updates a reallocated record.
  A legal presentation always passes:
  fault-record custody and the
  retry-settlement gate keep the record
  live and unreallocated until the retry
  fault lands (MergeBuffer 3.4 #6a, #6b,
  #9). The former no-live-record hard
  error is deleted. The drop arm carries
  the case.
- Split replay: a regenerated sibling
  re-dispatches with the same `fs_idx`
  echo and names the same record. A
  pre-capture retry cflow dies in the
  capture squash (MergeBuffer 3.6).
  Same index, same record.
- Judgment call, strikeable: the
  guard-drop form over a hard error on
  a guard-failing presentation.
- Code conformance is owed by the
  deviation chat (LSQ-33). No external
  conformance stands: the IQ dispatch
  echo already carries `fs_idx`.
Clarity expansion (2027-01-01 audit, no mechanism change):
- Notation at Block 0. The deleted owner match is
  3 x 32 x about 11, about 1,056 endpoints. R3 is
  `LoadPorts`. E32 is `FaultRecordEntries`. M is
  the owner `(tid, rob_idx)` width, about 11 bits
  at parity. The exact split stands in
  MergeBuffer 2: the owner field is 11 bits.
- Carrier chain, one chain only: `alloc_slot`
  return, IQ dispatch echo, `execute_vec_load`,
  LRQ `mb_link` at `generation_alloc`,
  `reissue_out`, presenting pass, `set_retry_fault`.
  No slot read stands. A refused `generation_alloc`
  cflow holds no LRQ entry and carries no
  `mb_link`. The presenting cflow's own LRQ entry
  is the lifetime proof. A regenerated sibling
  re-dispatches with the same echo and names the
  same record. A pre-capture retry cflow dies in
  the capture squash.
- Legal arm: a retry fault after the delivery
  fire, record live under custody and the
  retry-settlement gate. It always passes the
  guard. Drop arm: guard failure drops, and no
  record field, counter, or detail record changes.
  No hard error stands. The guard tests `valid`
  and owner `tid` only. The guard alone does not
  prove incarnation. Custody, the settlement gate,
  and the same-pass squash kill of pipeline
  presentations carry that proof. A same-thread
  reallocated record is therefore unreachable by a
  legal presentation, not excluded by the guard.
- Merge: at most `LoadPorts` presentations name
  one record in one cycle. `vl_new` merges by
  minimum `fault_elem`, in internal SEW units.
  The one conversion to architectural units stands
  at the carrier fire alone. The detail offer and
  cover writes take the 3.4 #1 merged-latch form.
  A tied minimum takes the lowest `uop_idx`
  carrier. Counters do not move again. The sibling
  settled at its delivery fire.
- `uop_id` is `(entry_id, uop_idx)`, load side
  `(lq_idx, uop_idx)` (Block 0). It names the
  carrier sibling and the tied-minimum rule. It
  is not the record key, and no compare reads
  `rob_idx` on this call. The record key is
  `fs_idx` alone. The owner `(tid, rob_idx)` stays
  as squash key and guard datum.

