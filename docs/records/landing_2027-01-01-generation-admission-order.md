---
kind: landing
date: 2027-01-01
topic: generation-admission-order
queue-id: LSQ-46
blocks: [LSQv2_LoadUnit, LSQv2_LoadQueueReplay, LSQv2_LSQParentCL, LSQv2_Block, LSQv2_VirtualLoadQueue]
supersedes: []
---

# Generation admission order: age plus round-robin

Human-ruled 2027-01-01, round-3
residue generation order, option
(b). Baseline Nova ad23f94 plus
the uncommitted echo-hold kill
settlement landing (LSQ-45).
Uncommitted at landing.

## The problem, with context

Every load cflow allocates one
LRQ entry at generation. Each
cycle, LoadUnit bundles the new
cflows of all load pipelines into
one `generation_alloc` call. When
fewer LRQ entries stand free than
cflows presented, the LRQ accepts
a prefix of the bundle and refuses
the tail. A refused cflow holds at
its source and re-presents in the
next cycle. The bundle order
therefore decides who takes scarce
LRQ slots and who waits.

The old order was ascending
numeric `(lq_idx, tid)`. That order
is not program age after the load
ring wraps. The oldest waiting
load can carry `lq_idx = 500`
while a younger load carries
`lq_idx = 10`. One free slot then
went to the younger load. Across
threads, `tid` broke only exact
ties, so a thread whose current
ids stood numerically small could
win scarce slots again and again.
No per-thread floor stood in the
rule.

A second leg was verdict identity.
LoadUnit already stated verdicts
by position in the call. The LRQ
interface row still spelled the
return as a list keyed by
`lq_idx`. Two cflows in one call
can carry one `lq_idx`: split
halves of one load, or vector
siblings of one uop. A keyed
verdict cannot name which element
took the slot. The reachable union
today is at most `LoadPorts`
elements, and one uop presents at
most one element in a cycle, so
the shared-id case stands outside
today's reachable form. The
declared call width is
`MaxFlowNum`, so the contract now
states the positional form at
every width and relies on no
unreachability.

The old form was not a correctness
hole. A refused cflow re-presents
every cycle. A full queue whose
residents wait on an ungenerated
head discharges through the
squash-breaker (LRQ §3.9). The
cost was delay and breaker
squashes that age order avoids.

## The landed form

LoadUnit §3.1a #3 is the ordering
home. The bundle stands in
admission order, in two legs.

Age order in each thread. The
union partitions by `tid`. Each
partition sorts by age rank
`(lq_idx - ld_wb_ptr[tid]) mod
2^LQIdW`, ascending. A smaller
rank is the older load.
`ld_wb_ptr[tid]` is the VLQ
dequeue pointer, the oldest
not-yet-completed load uop of the
thread. The rank reads its
committed value in the
presentation cycle. Every
presented `lq_idx` names a live
VLQ entry, so every rank stands
inside the live window. The sort
is a total order except for equal
ranks. Equal ranks keep source
assembly order: s0b emits, then
scalar accepts, then frag1
injections, and instance index
order inside each source class.
This is the same age relation LRQ
selection already uses (§3.3 stage
1), stated as a rank so the sort
needs no pairwise reference.

Round-robin across threads. The
per-thread age-sorted lists
interleave in cyclic `tid` order,
starting after
`state_generation_rr_last_served`
in LoadUnit §2. Each visit to a
thread takes that thread's oldest
remaining element. A thread with
no remaining element is skipped.
The skip does not advance the
rotation. Rounds repeat until
every element stands in the
bundle. A sole presenting thread
fills the whole bundle in its own
age order. At one enabled thread
the admission order is the age
order alone.

The rotation state is `TidW`
bits: 1 bit at two threads, 0
bits at one thread. Its reset
value is `NumEnabledThreads - 1`,
so the first rotation starts at
`tid` 0. When at least one
element accepts, the state takes
the `tid` of the last accepted
element in admission order, at
the call edge. An empty call and
an all-refused call leave it
unchanged. The next cycle starts
after the thread that took the
last scarce slot.

The LRQ accepts the prefix
`m = min(k, free_count)` and
refuses the tail, as before. The
verdict list is positional: one
verdict for each presented
element, in presentation order,
an `lrq_idx` or a refusal. No
verdict is keyed by `lq_idx`. A
refused cflow holds no entry,
keeps no seniority state, and
re-presents in the next cycle's
fresh admission order. Only the
rotation carries fairness state
across cycles.

Worked examples stand in the spec
text. Wrap: `ld_wb_ptr = 490` at
`LQIdW = 9`, presented loads at
`lq_idx = 500` (rank 10, older)
and `lq_idx = 10` (rank 32,
younger); the older stands first,
where numeric order put it last.
Scarcity: threads A and B each
present one cflow, one slot stands
free, and the rotation last served
A; the order is B, then A, B
accepts, A re-presents, and the
next scarce cycle starts with A.

## Sites

LoadUnit §1.2 (positional verdicts,
admission-ordered union), §1.3
(`ld_wb_ptr[tid]` committed read),
§2 (`state_generation_rr_last_served`),
§3.1a #3 (admission order, prefix
accept, positional verdicts,
rotation update, examples). LRQ
§0 (admission-order decision),
§1.1 (bundle order and positional
verdict list), §3.1 (birth order,
positional verdicts, re-presentation),
§3.8 (prefix of the
admission-ordered bundle, liveness),
§4 step (5). Parent W6a. Block
§2.4a arbiter census gains the
generation admission home. VLQ §0
and §1.2 name LoadUnit as an
`ld_wb_ptr` consumer. Dictionary
gains `admission order`. Queue
row LSQ-46.

## Judgment calls, flagged strikeable

- Age rank from `ld_wb_ptr` over
  pairwise `is_before` sorting.
  The two agree inside the live
  window. The rank form states the
  total order directly and mirrors
  LRQ §3.3 stage 1.
- Rotation advances on every call
  with an accept, to the last
  accepted element's `tid`, not
  only under refusal. Recent
  service then counts when scarcity
  appears, and the form matches the
  Block §2.4a census rule that only
  a grant advances a rotation.
- Equal-rank tie-break is source
  assembly order. No reachable case
  needs it today; the declared-width
  contract states it so the order is
  total at every width.
- Reset value
  `NumEnabledThreads - 1` so the
  first rotation starts at `tid` 0,
  over an arbitrary first start.

## Residue

Code conformance and
admission-order qualification are
owed by the deviation chat
(LSQ-46). Qualification cases:
wrap-rank order with one free
slot; cross-thread scarcity
alternation across two cycles;
sole-thread bundle in age order;
all-accept rotation advance;
all-refused rotation hold;
equal `lq_idx` elements with
positional verdicts at declared
width; refused element
re-presentation in fresh order;
breaker detection unchanged under
refusal at `free_count = 0`. No
external conformance: no port,
payload, or width changes. The
breaker remains the liveness
backstop for a full queue.

## Clarity audit expansion (second audit)

Block `FlowIssueRate` no longer states `LoadPorts + 1`
events or seven same-cycle split cflows. Reachable union
is `k ≤ LoadPorts`. Declared `MaxFlowNum` is transport
ceiling only. `free_count_pre` is committed start-of-cycle
count. Same-cycle frees do not enter that count.
`free_count_post = free_count_pre - m`. Breaker
generation-held reads a refusal with `free_count_pre = 0`.
Partial refusal example stands in LRQ §3.9. Cross-thread
fairness claim is exact: first round offers one element
for each presenting thread. Element `tid` is authoritative.
Outer call `tid` has no semantics. Rotation width is
`IdxW(NumEnabledThreads)`. Enabled ids and successor
modulus stand in LoadUnit §2.

Residue needing ruling: declared-width equal-rank final
tie-break and sort-versus-assert form; refused-source
priority promotion if guaranteed re-presentation is meant;
combinational admission-path FO4 acceptability.
