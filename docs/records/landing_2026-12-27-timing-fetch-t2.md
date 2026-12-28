---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: none
blocks: [Fetch]
supersedes: []
---

# Timing T2 Fetch assembled entry drain

Status: **landed, uncommitted.** Baseline `9598857`.

## Ruling

Owner authorized, 2026-12-27: audit Fetch T2 is
code better. The spec conforms. An assembled entry
cannot drain in the walk cycle. T3, T4, and T5 are
spec better and queue only. This landing does not
touch them.

## Verification

PyMTL3 source in `nova-docs/pyo3/pymtl3/o3/`:

- `per_thread_fetch_cl.py:2586-2588`: the build
  pushes to the next-cycle fetch queue ring buffer
  (`_fq_next_push`, pending state, latched at the
  edge).
- `per_thread_fetch_cl.py:1049-1053`: the drain
  interface ready gate reads the committed queue
  count. A queue empty at the cycle start cannot
  drain an entry assembled in that cycle.
- `fetch_cl.py:1219-1224,792-800,1367-1415`: the
  per-thread drain into the shared pool and the
  shared-queue drain to Decode serve entries queued
  at the cycle start.

## Landing

- Fetch spec §3.2, §4.9, and §5: an instruction
  assembled in a cycle drains in a later cycle.
  The drain set of a cycle is the queue at the
  start of the cycle. No same-cycle walk-to-drain
  path exists.
- FO4 rationale, high tier (8-10 FO4, 5-8 usable):
  same-cycle walk-to-drain merges up to 8 serial
  granule extracts, each a wide mux (~10 FO4),
  with dependent pointer advance, instruction
  build, queue-head mux, and serial sequence
  assignment into the Decode register. No partition
  of that chain fits 5-8 usable FO4. The shared
  queue as FIFO buffer is the correct boundary.
- Cost stated in spec: +1 cycle only when the
  queue is empty. Throughput is unchanged with
  entries queued. Bandwidth coherence holds.
- No queue item. The queue, the audit record, and
  the records index are untouched by this landing.
