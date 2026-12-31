---
kind: landing
date: 2026-12-31
topic: lsqv2-pyo3ci-root1
queue-id: none
blocks: [LSQv2_VirtualStoreQueue, LSQv2_LSQParentCL, LSQv2_PhysicalStoreQueue, LSQv2_StoreSetCL]
supersedes: []
---

# Root 1 landing — free-notify pacing fold + listener overflow assert

Status: landed with Root 1 + Root 2 pyo3-ci fix on user
word 2026-12-31 (commit + merge back to main + push).

Ruling source: user word 2026-12-31 (land spec fold +
overflow assert with fix), on the audit verdict that the
spec covered the burst situation and the old code violated
it; only the transport/pacing form was unnamed.

## Spec fold (STE100)

- VSQ §3.2 #1a: new free-notify pacing paragraph. At most
  `VSQ_FREE_NOTIFY_MAX` (16) entries free in one pass
  across all triggers; the remainder stays allocated
  behind `state_dealloc_ptr` and frees in a later pass;
  no edge dropped; both listeners notified exactly once;
  pacing changes free latency only, logical death stays
  at the mark; landing-(c) rate is the smaller of the
  echo-drop rate and the notify width.
- Restatements swept: trigger (b) retire cycle is the
  earliest landing cycle; trigger (c) fires in a later
  pass under pacing; ordering invariant (ii) free at or
  after retire; §4.2 placeholder latency and walk-bound
  rows carry the pacing cap.
- Parent §3.2 orders 8b and 8c: listener queue depth at
  least the free-notify width; a wider burst spreads
  over successive passes at the VSQ; no `free_store` /
  `cancel_return` dropped or duplicated.

## Overflow assert (fail loud, class-retiring)

The silent-loss point was not the listener push:
Ratchet `PendingBatch::push` already hard-panics on a
full batch. Loss was Parent forwarding discarding
`try_call` results, where derived readiness includes
the capacity conjunct, so a full listener returned
`None` and the edge vanished. Now:

- Parent order 8b/8c forwarding asserts both
  `try_call` results are `Some`.
- PSQ `cancel_return` and StoreSet `free_store`
  callees assert the listener batch is not full before
  push, naming the listener in the message.

Reachability: VSQ stages at most one notify batch
(≤16) per pass and holds dealloc while a staged batch
is unsent; Parent forwards queued batches once per
`#[once]` pass and drains them in commit; PSQ and
StoreSet drain their listener batches once per commit.
One batch per pass into a 16-deep listener drained per
commit cannot overflow. The assert fires only if that
pass discipline breaks, which is the defect class it
retires. It did not fire in verification below.

## Verification

- `lsqv2_uvm` pyo3ci tests 3/3, including the extended
  cancel-burst scenario: two back-to-back 20-store bulk
  squash bursts, credits restored and no stale meta
  after each; new bin
  `parent_3_2_8c_cancel_return_two_burst_back_to_back`.
- Full `lsqv2_uvm` 55/55 at this base (pre-slice-1).
- Gates: see run at landing; STE100 gate scope does not
  yet include the LSQv2 set, manual check shows no new
  errors on edited lines (14 pre-existing errors in the
  two files, warnings only on the pacing paragraph).
- Full suite / ACT4 sample: CI, not run here. The vse
  data defect, AMO and Zicclsm hypotheses remain open
  and are not part of this landing.
