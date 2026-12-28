---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: none
blocks: [BACv2]
supersedes: []
---

# Audit High-7 resolve intake order

Status: **landed, uncommitted.** Baseline `ebd7143`
(plus High-1 to High-6 dispositions, uncommitted).

## Ruling

Owner, 2026-12-27: "(b) Spec conforms: resolve after
P8/P0a, timing consideration" (audit BACv2 H2).
Recommendation (a) spec stands was not chosen.

## Landing

- BACv2 §5.2: resolve training intake moves after P8
  and P0a in the normative chain, still above every
  row truncation leg. Timing rationale stated: P8/P0a
  are short status and retry legs; intake carries
  anchor validation, filter query, and buffer work;
  the short legs do not wait on that path.
- BACv2 §5.3: intake position restated to match.
- Audit record H2 amended with disposition.
- No queue item. Arithmetic stays 132 open
  (14 Category A, 118 Category B).
