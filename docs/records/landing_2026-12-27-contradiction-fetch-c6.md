---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: B46
blocks: [Fetch]
supersedes: []
---

# Contradiction Fetch C6 parked fault

Status: **landed, uncommitted.** Baseline `664f9ef` plus
contradiction stack. Owner ruling 2026-12-27: "(a) Conform
stage-hold, delete dead parked arm". Queue arithmetic
158 to 159 open, 14 Category A, 145 Category B. Stray `=`
untouched.

## Evidence

Code fault-pending valid is never set. The parked-fault
delivery arm cannot execute. Queue-full break precedes fault
surfacing in the walk. The `delayedCommit` leg gates out
under `Squashing`. Live form is stage-hold: fault waits in
its stage stamp, walk surfaces it when queue room and
`delayedCommit` clear, full stage stamp, `TrapPending`
and seal at surfacing.

## Landing

- Fetch spec section 4.11 conformed: no separate parked-fault
  state, no delivery-time stamp, surfacing is the only exit.
  Restatements in status table note and fault flow conformed.
- Dictionary: `parked fault` term removed.
- Queue B42 wording conformed: held-fault stage state.
- Queue B46: delete dead parked-fault arm and fault-pending
  state from code.
- Audit C6 disposition amended from escalated to ruling (a).

Dead mechanism for unruled macroop future is not retained.
Re-add only on a macroop ruling.
