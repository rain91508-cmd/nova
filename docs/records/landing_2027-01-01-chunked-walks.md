---
kind: landing
date: 2027-01-01
topic: chunked-walks
queue-id: LSQ-16
blocks: [LSQv2_Block, LSQv2_LSQParentCL, LSQv2_MergeBuffer, LSQv2_PhysicalStoreQueue, LSQv2_VirtualLoadQueue, LSQv2_VirtualStoreQueue]
supersedes: []
---

# Chunked walks, marked-range jump

Human-ruled 2027-01-01 (array read audit follow-on):
chunk the scans that can walk in fixed chunks. Baseline
Nova 14c1741. Uncommitted at landing.

- Config: `FrontierWalkChunk` default 16 at every tier
  (Block 2.3, 2.4). Floor assert covers the sustained
  completion rate: store address width, drain width,
  commit width, store insert width (Block 2.6).
- Frontier folds: the six frontiers and `psq_cmt_ptr`
  are stored published pointers (PSQ 3.8, Parent 3.4,
  Block 0, Block 9). Each walk examines the next chunk
  from its pointer, advances the passing prefix, and
  stops at the holder. Prefix-only: no rotating scan
  publishes a stale result. A published pointer never
  passes the true fold, so every consumer stays
  conservative. Squash re-base applies at the mark edge.
- Dealloc clamp: each pointer is at least the dealloc
  pointer after the advance. An empty queue publishes
  its enqueue position. The clamp is one pointer maximum.
- Marked-range register: one register per thread in VSQ
  and VLQ names the oldest resident marked range. A
  frontier or retire pointer inside the VSQ range jumps
  to the range end. The jump examines no entry. The
  per-entry marked bit stays the truth for guards and
  liveness. Judgment, strikeable: a younger disjoint
  marked range waits behind the named range and skips
  by bit inside the chunk, because two disjoint ranges
  can be resident at once. The VLQ register bounds the
  marked run only. No jump passes a marked VLQ entry
  before its echo hold clears.
- Exact `sq_empty`: two parent counters replace the
  drain-walk by-product (Parent 3.4). One counts resident
  store-byte candidates. One counts resident barrier
  entries with the processed bit clear. Judgment,
  strikeable: counter form chosen over a live-candidate
  scan, because a chunked walk cannot prove emptiness.
- `psq_cmt_ptr`: stored and chunked. The commit gate
  and the NSQ-holder release read the same published
  pointer. Window cancel tests the can-write bit on
  each entry explicitly (PSQ 3.1). A lagging floor
  cannot cancel a retired entry.
- Retire walk: examines at most one chunk per call
  (VSQ 3.2). Retired entries per call stay at commit
  width. Unconsumed heads stay latched and present
  again. The trap grant and head grant keep their own
  rules and never wait on chunk progress.
- Drain walk: the cursor search examines at most one
  chunk of uops per cycle (PSQ 3.5). Issue width stays
  at the drain port count. The cursor position resumes
  the search.
- Free walk: VSQ free pacing caps at the smaller of
  the free-notify width and the chunk (VSQ 3.2). Both
  are 16 at the default configuration.
- Dequeue walk: the VLQ scan examines at most one
  chunk per cycle (VLQ 3.3). A lagging pointer delays
  slot return only.
- Completion scan: MergeBuffer arbitration examines at
  most one chunk of candidates per cycle (MergeBuffer
  3.2). A snapshot fixes the candidate count. One
  register holds the oldest candidate found. A fire
  waits for full snapshot coverage. Judgment,
  strikeable: snapshot scan chosen over window firing,
  because a younger record must not pass an older
  record outside the window.
- Not chunked: forwarding match, RAW/RAR match,
  candidate select, dispatch predictor reads. Those
  scans stay latency-critical forms.

Code conformance is owed in the deviation chat: stored
frontier pointers, chunk bounds, marked-range
registers, exact counters, explicit window-cancel test.

Clarity expansion (2027-01-01 audit, no mechanism change):
- The `FrontierWalkChunk` name in this record is
  superseded. LSQ-35 splits it into the per-queue
  `PsqWalkChunk`, `VsqWalkChunk`, `VlqWalkChunk`,
  `NsqWalkChunk`, and `MergeBufferWalkChunk`.
  Each defaults to 16. Each floor is in Block 2.6.
  The PSQ, VSQ, and VLQ floors are sustained-rate
  floors. The NSQ and MergeBuffer floors are
  progress floors only.
- Pointer form, stated at PSQ 3.8: the stored walk
  pointer names the first non-passing entry, or
  the enqueue position. The published value is
  that pointer minus one while a holder stands,
  and the enqueue position with no holder. The
  empty-queue sentence above reads in that form.
- The ready mask is per walk, not one chunk for
  seven walks at different pointers. Cycle order
  is re-base, marked-range jump, chunk advance,
  dealloc clamp. `psq_cmt_ptr` takes no re-base.
- A marked range is half-open [`lo`, `hi`). The
  jump target is `hi`. No scan promotes a younger
  disjoint range into the register. The VLQ
  register bounds the run and skips no entry.
- `sq_empty` counters move exactly once for each
  entry. The barrier count falls at the first of
  processed and free. A zero-participation store
  leaves the store-byte count at its declaration.
- The drain cursor search counts each examined
  uop once, skipped and deferred uops included.
  Beats from a found uop take no search count.
  The cursor resumes at the first unexamined uop.
  A search with no eligible uop in its chunk
  issues no beat that cycle and resumes at the
  next unexamined uop. It restarts at the oldest
  `canWB` uop only after it examines every
  resident candidate uop.

