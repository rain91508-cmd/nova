---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: B34
blocks: [Fetch]
supersedes: []
---

# Parameter Fetch P1 P3 P4

Status: **landed, uncommitted.** Owner method applied.
No hard escalation. Queue B34 added; totals 146 to
147 open, 133 Category B.

## P1 ledger

Spec conforms to code: 8 entries, hard, per thread.
Default derives as 4 * CacheLineWidth / FT_SIZE.
No shared pool and no quota passing stand. Discarded
entries hold slots until response. Fetch queue quota
form likewise conforms: per-thread hard cap in shared
pool, power-of-two size.

## P3 no-counterpart parameters

Removed numThreads, numFetchingThreads, fetchPolicy,
maxInstSize, and both delay rows; fixed behavior
already stands in mechanism and timing text.
fetchWidth and decodeWidth defaults deduplicated to
MaxWidth. MaxThreads and MaxWidth shared rows added.

## P4 geometry homes

cacheBlkSize row removed. FT_SIZE shared from BACv2
and CacheLineWidth shared from ICache. No Fetch
parameter sets window or line width. Dead code knobs
queued for deletion in B34.
