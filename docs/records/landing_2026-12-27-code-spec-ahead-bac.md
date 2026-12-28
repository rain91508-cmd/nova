---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: none
blocks: [BACv2, BPredUnitv2]
supersedes: []
---

# Code-spec-ahead BAC L5 L7 L8

Status: **landed, uncommitted.** Baseline `664f9ef`.
Spec edits only. No code change. No gates run;
the coordinator runs gates. Queue, audit, and
index untouched. Stray `=` untouched.

## L5 drain multi-stale

BACv2 §5.3 drain text replaced. Delivery is at
most one entry for each thread in one cycle, to
the BPredUnitv2 resolve skid at depth 1.
`resolve_rdy_tid` gates delivery only. Drain
first removes each absent, negative, or
unreachable head entry in that same cycle, with
no gate. Each removal counts once in the stale
class. Drain then delivers the first reachable
head entry if ready. A false ready value leaves
that entry at the head. No stale removal raises
an error. A release can overtake a buffered
entry. The intake anchor raise does not repeat
at drain.

## L7 void whole transport

BACv2 §3.4 `bpu_void_inflight` row and void
scope paragraph conformed. BACv2 §6.2 void
restatement conformed. A void drops the whole
in-flight transport. The drop covers each
in-flight window and an emitted record in the
skid. Void triggers are squash, `set_pc`, and
`clear_states`, in multi-cycle mode only.
Deactivate is not a void trigger. BPredUnitv2
kill-law text swept: a squash or a front reset
discards an emitted record; the retry skid
survival statement stands.

## L8 global state and `_num_taken` removed

Global `Active`/`Inactive` state removed from
BACv2 spec. §5.1 generation tail now states
that no global active state exists. The
`updateBACStatus()` pseudocode line is removed.
The §8.3 global-state sentences are removed.
The `_num_taken` state row and paragraph are
removed.

## M7

Escalated. No edit.
