---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: none
blocks: [ICache]
supersedes: []
---

# Timing F12 ICache miss issue

Status: **landed, uncommitted.** Baseline `ebd7143`
(plus High-1 to High-8, timing analysis, and T1,
uncommitted).

## Ruling

Owner, 2026-12-27: "(a) Keep +1 miss issue: timing
wins" (audit ICache F12, grill 2 of 3 on common-case
latency versus timing).

## Landing

- ICache spec conformed: the memory fetch issues in
  the cycle after miss allocation, then waits for
  memory readiness. Flush work starts in the cycle
  after acceptance.
- FO4 rationale, high tier (8-10 FO4, 5-8 usable):
  same-cycle issue chains translation response, tag
  compare (7), coalesce CAM (7), and free-list select
  into the memory port: over 15 FO4 logic. Registered
  issue runs from state at about 5 FO4.
- Cost stated in spec: +1 cycle on miss latency only,
  a small fraction of memory latency. Hit path and
  one-per-cycle issue bandwidth stand. Flush +1 is a
  rare-event cost.
- Audit record F12 amended with disposition.
- No queue item. Arithmetic stays 132 open
  (14 Category A, 118 Category B).
