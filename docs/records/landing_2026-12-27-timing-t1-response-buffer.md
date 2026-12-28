---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: none
blocks: [Fetch]
supersedes: []
---

# Timing T1 Fetch response buffer

Status: **landed, uncommitted.** Baseline `ebd7143`
(plus High-1 to High-8 dispositions and the timing
analysis, uncommitted).

## Ruling

Owner, 2026-12-27: "(a) Keep buffer: timing wins,
+1 common" (audit Fetch T1, grill 1 of 3 on
common-case latency versus timing).

## Landing

- Fetch spec: the ICache response waits one cycle in
  its ledger entry. The fill runs in the cycle after
  the response. No same-cycle response-to-fill path
  exists.
- FO4 rationale, high tier (8-10 FO4, 5-8 usable):
  same-cycle form chains 16-bit `txn_id` equality
  (5), ledger write mux over the window data (2),
  head/status decode, and 8-entry stage read mux (6):
  13+ FO4 before setup. The buffer is a pipeline
  skid at full throughput.
- Cost stated in spec: +1 cycle on each response,
  hidden by lookahead in steady state, visible on
  refill and redirect. End to end, the +1 cancels
  the ruled same-cycle ICache hit gain when Fetch
  is starved; neither stage alone fits high tier
  merged.
- Audit record T1 amended with disposition.
- No queue item. Arithmetic stays 132 open
  (14 Category A, 118 Category B).
