---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: B56
blocks: [BACv2]
supersedes: []
---

# Code-spec-ahead BAC M7 deactivate deletion

Status: **landed, uncommitted.** Baseline `664f9ef`
plus contradiction and code/spec-ahead stacks.

Owner ruling, 2026-12-27: "(a) Delete deactivate
port/leg/test".

## Spec

BACv2 removes deactivate. No deactivate port
exists. The chain order drops the deactivate leg.
Multi-cycle consume legs run after the status
legs. Section 5.7 is reset and reload only.
`set_pc` alone clears the pending squash entry
before a P0a retry.

No production caller exists. The code leg
resurrects the thread at PC 0 on the next tick
and ignores `initial_pc`. SMT thread lifecycle
re-adds only under an A7 ruling.

## Queue and audit

New Category B row B56 queues deletion of the
port, leg, and test in code. Arithmetic:
168 to 169 open, 14 Category A and 155
Category B. Audit M7 disposition amended from
escalated to ruling (a).
