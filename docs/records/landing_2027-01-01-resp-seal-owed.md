---
kind: landing
date: 2027-01-01
topic: resp-seal-owed
queue-id: LSQ-50
blocks: [LSQv2_VirtualStoreQueue, LSQv2_PhysicalStoreQueue, LSQv2_LSQParentCL, LSQv2_Block]
supersedes: []
---

# Response seal bit and owed count

Human-ruled 2027-01-01, option (a),
audit blocker 2
(`audit_2027-01-01-nova-lsqv2.md`).
The reviewer recommendation agrees:
sticky end-of-issue plus
`owed_next` arithmetic.
Baseline Nova `9a08c02` plus the
uncommitted blocker 1 landing
(LSQ-49). Uncommitted at landing.

## Problem context

Each store uop holds one VSQ entry.
Its cflows drain to the D-Cache
as beats, at most
`DcacheWritePorts` in each cycle.
Each accepted beat owes a response.
Cacheable beats respond at Sbuffer
absorb. NC and device beats respond
from the hierarchy.
The VSQ bit `resp_pending`
summarized the outstanding beats.
The bit set at beat accept.
The bit cleared at the last response.
`resp_frontier` advanced over a
cleared prefix of that bit.
CBO and barrier beats wait for the
frontier to pass older entries.
A FENCE holds `drain` and
`visibility` until the frontier
passes it.

The bit reads clear in two windows
where no certificate exists.
Window one: before the first beat.
An unissued store reads clear.
Window two: between beats.
A partially drained vector store
reads clear after one response.
The frontier passed both windows.
A younger FENCE then released
before the older store drained.
FENCE ordering was void.
A same-cycle collision stood beside
the defect. A last response and a
new accept could land together.
No text stated which edge won.
A placeholder text also conflicted.
One section promised same-cycle
free after processing. The free
rule also required the frontier
past the FENCE. Both cannot hold
while older stores stand.

## Mechanism as landed

`resp_sealed` is one bit for each
VSQ entry (VSQ §2). A set bit means
no later beat can start.
Set arms, exhaustive:

- Placeholder: born sealed at the
  carve (`nsLsElem = 0`). It issues
  no beat in its whole life.
- Drainable entry: `uop_drained`
  sets the bit at the last pop.
  The chain is then empty.
  `has_exception` and `sc_failed`
  entries seal on the same pop.
  Their no-op pop issues no beat.
- Zero-participation store: a
  fault-free `set_executed` with no
  link list seals the entry.
  That fire is its declaration.

Clear arms: the carve clears the
bit for every non-placeholder.
Replay-free and window-cancel walk
arrival clear it with `sta_done`.
A replayable entry never seals on
an empty chain alone. Its chain
empties by replay-free, and the
clear applies. A cancel-marked
entry needs no seal. The frontier
skip term passes the mark. Its
accepted beats keep bookkeeping
until the last response drops.

`resp_owed[(tid, vsq_id)]` is the
PSQ per-owner count (PSQ §2).
Width `NsLsElemW`, 5 bits at parity.
One owner issues at most
`MaxFlowNum` beats.
Each accept increments the count.
Each consumed or dropped response
decrements the count.
`resp_pending` is its nonzero
summary. Each cycle computes
`owed_next = resp_owed + accepted
− consumed` for each owner.
Both terms fold before the zero
test. Simultaneous beats aggregate.
The pending bit clears exactly at
`owed_next` zero. A last response
plus a new accept keeps it set.
VSQ step 1a states set-wins as the
guard for that composition.

`resp_frontier` passes an entry
exactly when `resp_sealed ∧
¬resp_pending` holds (PSQ §3.8).
The worked unissued-store example
stands in that bullet.
The FENCE passes its own fold once
older entries complete. It is born
sealed, so it never waits for
itself. VSQ §3.6 rule 4 now states
the trigger-(b) free form. Pacing
can defer the landing.

Local Sbuffer absorb is the order
point (PSQ §3.5). The certificate
states absorb or hierarchy
response, in-order Sbuffer relay,
and no gated beat past an older
unacknowledged beat. It does not
state global visibility.
Sbuffer drain stays fire-and-forget.

## Judgment calls, flagged strikeable

- Zero-participation seal rides the
  fault-free, link-less
  `set_executed` fire. No new port
  stands. The alternative is a PSQ
  W19-listener seal edge.
- `resp_owed` lives in the PSQ
  per-key records, beside
  `sta_done`. The VSQ bit stays a
  summary. No count stands in VSQ.
- Replay-free clears seal and count
  defensively, with a zero assert.
  Drain needs `canWB`. A victim
  holds no `canWB`, so no accepted
  beat can stand at replay-free.
- Local absorb ratified now.
  Fabric-completion ack stands
  unadopted unless the litmus
  proof fails.

## Qualification cases owed

Unissued store before a FENCE.
Inter-beat gap with a gated CBO.
Last response plus new accept for
one owner in one cycle.
Multiple simultaneous beats of one
owner, accepts and responses mixed.
Delayed NC response past seal.
`has_exception` and `sc_failed`
no-beat seal with earlier beats owed.
Zero-participation seal.
Placeholder born sealed, FENCE
behind an unsealed older store.
Killed owner with a beat
outstanding: drop, decrement, free.
Replay-free unseal and re-drain.
Window-cancel mask hold, then
re-promotion and fresh seal.
Assert: no accepted beat names a
sealed owner. Assert: owed count
zero at every replay-free.

## Residue

LSQ-50: code conformance plus the
qualification cases above, owed
the deviation chat. The multicore
litmus proof for local absorb
stays owed: FENCE rw,rw and the
AMO serialization point. No
interface width changes. W20, W36,
and W37 keep their payloads.
