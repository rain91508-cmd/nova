---
kind: landing
date: 2027-01-01
topic: echo-hold-kill-settlement
queue-id: LSQ-45
blocks: [LSQv2_LoadQueueReplay, LSQv2_LoadUnit, LSQv2_LSQParentCL]
supersedes: []
---

# Echo-hold kill settlement

Human-ruled 2027-01-01, round-3
residue echo-hold cancel leg,
option (a). The user confirmed the
form in the mechanism walk: a
squash cannot clear the scheduled
entry state; the squash clears the
entry's validity as a load, and the
entry stays until the TLB response
comes back. Baseline Nova ad23f94,
tree clean. Uncommitted at landing.

## The problem, with context

The LRQ holds one entry for each
load cflow, named by `lrq_idx`.
A pass in a LoadUnit lane can issue
two echoes under that index. A TLB
miss notice at s1 sets
`tlb_echo_pending`. An accepted
D-Cache PA read at s2 sets
`echo_pending`. The echo hold keeps
the slot allocated while either bit
stands. A late walk answer or PA
response then matches and drops
against the held index. It cannot
alias a reborn occupant.

The gap was the window before
issue. A squash in that window
marked `cause = C_KILLED` and
cleared `scheduled`. For a first
pass, `pass_in_flight` already
stood clear. Both echo bits stood
clear. The free rule therefore freed
the slot in the kill pass. The
killed pass could still advance in
its lane and issue a miss notice or
a PA read naming the freed
`lrq_idx`. That issue set an echo
bit on the new occupant. The later
landing could then clear the new
occupant's own echo bit early. That
is the aliasing the echo hold exists
to prevent, one generation later.

The re-issue arm had the mirror
defect. Squash did not clear
`pass_in_flight`. But a killed pass
drives no `enqueue`, and `enqueue`
was the only stated clearer beside
free. Read literally, a killed
re-issue either leaked its slot or
freed by an unstated path. The free
rule also named a `marked` term.
No such LRQ field exists. The
killed state is `cause = C_KILLED`.

## The landed form

- A squash mark and a `replay_kill`
  mark set `cause = C_KILLED` and
  clear neither `scheduled` nor
  `pass_in_flight` (LRQ 0, 1.1, 2,
  3.5). `cause = C_KILLED` states
  that the entry holds no valid
  load. A set pass bit states that a
  lane can still hold the killed
  pass. The two facts are separate.
- The free rule is `cause` in
  {`C_KILLED`, `C_DONE`} with
  `echo_pending`, `tlb_echo_pending`,
  `scheduled`, and `pass_in_flight`
  all clear (LRQ 3.5). The echo bits
  cover echoes already issued. The
  pass bits cover the window before
  issue.
- New port `pass_kill_settled`
  (LRQ 1.1, LoadUnit 1.2, Parent
  W53): one vec call per cycle,
  `(tid, settled: [(tid, lrq_idx)]`
  at most `LoadPorts`. LoadUnit
  presents one element for each
  killed pass it held, at that
  pass's drop edge. The element
  states that the pass is discarded
  and issues no further
  `tlb_echo_issued` or
  `dcache_echo_issued` for this
  occupancy. An echo issued at or
  before the drop edge stands in its
  echo bit. Section 4 step (0)
  applies echo sets before the
  settlement clear in the same pass.
  The settlement clears the pass bit
  only. The free still waits for
  both echo bits.
- Held-pass scope: a lane stage,
  `hold.park`, the s3
  accepted-response hold, and the
  vector coalesce plan before lane
  entry. A killed entry with no pass
  held needs no settlement. Its pass
  bits stand clear at the mark. A
  blocked or commit-gated entry
  frees at the mark pass when its
  echo bits stand clear. A pass that
  took the s1 miss-notice `enqueue`
  under `C_TM` needs no settlement.
  That fate cleared its pass bit and
  released the lane. Only
  `tlb_echo_pending` holds its slot.
  A step-(0) NC/IO diversion in the
  squash pass likewise owes no
  settlement. The diversion cleared
  `scheduled` and released the pass.
- Rate and queue: at most
  `LoadPorts` settlements present in
  one cycle. Settlements owed above
  that width queue in LoadUnit and
  present in later cycles. No
  settlement drops. The queue delays
  only the physical free of killed
  entries. It stalls no live pass.
- Guard: the LRQ applies a
  settlement element only to an
  allocated entry with
  `cause = C_KILLED` and a matching
  `tid`. Any other named entry drops
  the element with no write. A late
  or duplicate settlement therefore
  cannot clear a reborn occupant's
  pass bit. Birth never writes
  `C_KILLED`, so the guard separates
  occupancies without a generation
  field.
- `replay_kill` takes the identical
  path (LRQ 1.1, 3.5). The AMO
  load-half entry marks `C_KILLED`,
  keeps its pass bit, and frees only
  after settlement and echo landing.
- Kill compensation and kill
  settlement are separate duties
  (LRQ 1.4, 3.7; LoadUnit 1.1). The
  first settles `fu_real_complete`.
  The second clears the LRQ pass
  bit. Neither discharges the other.
- Timeline in spec (LRQ 3.5): squash
  at s1 in cycle N marks and frees
  nothing; the lane drop and
  settlement in cycle N+1 clear
  `scheduled` at step (0) and free
  at step (1). The re-issue form
  substitutes `pass_in_flight`. The
  issued-echo form frees at the
  echo-landing pass instead.

## Judgment calls, flagged strikeable

1. Settlement width `LoadPorts`
   with a LoadUnit queue, over a
   wider vec. In-flight passes are
   lane-bounded in the common case.
   A wide squash over coalesce-plan
   cflows can owe more. The queue
   form prices that rare case as
   delayed frees, not wire width.
2. Guard form `allocated` and
   `C_KILLED` and `tid` match, over
   an assert on every element. The
   queue makes late presentation a
   legal form, so drop is the stated
   disposition, not an error.
3. No `kill_cflow` payload change.
   LoadUnit decides the settlement
   duty from its own pass records.
   The LRQ pass bits remain the free
   authority.

## Qualification cases owed

With LSQ-45 code conformance:

1. Squash a first pass at s0 and at
   s1 before any echo. Assert no
   free at the mark, settlement at
   the drop edge, free in the
   settlement pass.
2. Squash a re-issue pass in flight.
   Assert `pass_in_flight` holds the
   slot until settlement.
3. Squash after a miss notice and
   after an accepted PA read. Assert
   settlement clears the pass bit
   only, and the free waits for the
   landing.
4. Squash a parked pass, with and
   without an accepted PA read.
5. Squash a blocked entry and a
   commit-gated entry. Assert free
   at the mark pass, no settlement.
6. `replay_kill` an AMO load half
   with a pass in flight and with no
   pass held.
7. Present a settlement after the
   slot freed and reborn. Assert the
   reborn pass bit stands.
8. Owe more settlements than
   `LoadPorts` in one cycle. Assert
   queued presentation, no drop, and
   frees in presentation order.
9. Same-pass echo issue and
   settlement. Assert the echo bit
   stands after step (0).

Residue: code conformance and
kill-settlement qualification under
LSQ-45. No external conformance.
The MMU and L1 echo contracts do
not change. No hint width changes.

## Clarity audit expansion (second audit)

Parent §3.2 order 5 contradicted this landing. That row
now states the mark, four-bit free-mask rule, settlement,
echo landing, and physical-free distinction. Kill
compensation and kill settlement are separate duties.
Settlement duty creation at the drop edge is distinct from
queued presentation. Dictionary `lane pass`, `pass bit`,
and `echo bit` now separate lane traversal from evaluation
pass. `echo hold` and `kill settlement` state the guard
and no-held-pass case.

Residue needing ruling, not invented here: per-stage drop
points and issue suppression; born versus unborn coalesce
plan cflows; `replay_kill` compensation discriminator and
call multiplicity; late fate and birth-after-mark races;
echo-landing producer after pass drop; duplicate settlement
against a killed reborn occupant; `replay_kill` free-edge
and counter class; settlement tie-break and reset form.
Qualification cases must split live-reborn and killed-reborn
settlement arms and name free-mask entry versus physical free.
