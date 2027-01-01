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
