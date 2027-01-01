---
kind: landing
date: 2027-01-01
topic: lrq-cflow-counter
queue-id: LSQ-30
blocks: [LSQv2_VirtualLoadQueue, LSQv2_LoadQueueReplay, LSQv2_LSQParentCL]
supersedes: []
---

# LRQ live-cflow counter in the VLQ entry

Human-ruled 2027-01-01, array read audit:
the `lq_free_edge` same-pass scan over LRQ
entries is replaced by a counter resident in
the VLQ entry. Baseline Nova 372f017 plus
the uncommitted banking, NSQ ring, and
pending-integration batches. Uncommitted at
landing.

- The VLQ entry carries `cflow_live_cnt`,
  cleared at `enq_alloc` (VLQ 2). The new
  port `cflow_live_delta` (Parent W50,
  VLQ 1.1) carries at most four aggregated
  deltas in a cycle. A generation accept
  adds its accepted cflow count. A normal
  LRQ free subtracts its freed count.
- The counter reaching zero, with no
  same-pass increment for the entry,
  delivers `lq_free_edge(lq_idx)` (VLQ 3.3,
  LRQ 3.5). The same-pass scan is deleted.
  The echo hold itself is unchanged: each
  LRQ entry is held until its echoes drop.
- A squash free subtracts nothing. The
  vacuous squash edge covers the flushed
  entry: once the squash frees leave no
  allocated LRQ entry for the `lq_idx`, the
  `squash_cancel` delivery releases the VLQ
  hold. The counter value plays no part in
  that delivery. The stale count dies at
  re-allocation. This keeps the delta port
  at write width four: no bulk squash
  decrement stands.
- Judgment call, strikeable: the
  no-same-pass-increment term. A generation
  accept and a last free for one entry in
  one pass net in the counter. Example: the
  count stands at 1, one cflow frees, and
  one new cflow accepts in the same pass.
  The count stays at 1 and no edge fires.
  The edge waits for the new cflow's free.
  The term reads the pass's increment, not
  the net delta.
- Code conformance is owed by the deviation
  chat (LSQ-30).
