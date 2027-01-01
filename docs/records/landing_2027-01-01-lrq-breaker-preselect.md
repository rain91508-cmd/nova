---
kind: landing
date: 2027-01-01
topic: lrq-breaker-preselect
queue-id: LSQ-39
blocks: [LSQv2_LoadQueueReplay]
supersedes: []
---

# LRQ breaker preselection

Human-ruled 2027-01-01, array read
audit, ordered scans 1-by-1: the
LRQ breaker victim search (R1,
E60, B27, 1,620 endpoints)
pre-selects a registered
candidate, the same form as the
PSQ section 3.9 and LRQ section
3.3 preselections. The pipelined
scan endpoints stand waived:
preselection is a timing fix, not
an endpoint reduction. Baseline
Nova 372f017 plus the uncommitted
banking, NSQ ring, pending
integration, held-dest, victim
presearch, LRQ counter, DTLB
tracker, W46 custody, retry
index, park rerun, redirect
clean, PSQ preselection, window
cancel, and LRQ preselection
batches. Uncommitted at landing.

- Form: selection and fire are
  separate cycles (LRQ 2, 3.9, 4).
  One candidate register stands
  (`state_breaker_candidate`).
  It holds identity only: valid,
  `lrq_idx`, `tid`, `lq_idx`,
  `rob_idx`, class, about 26 bits
  at parity. No register holds a
  payload. The detection scan
  registers the victim in one
  cycle. The next cycle reads the
  entry by direct index, rechecks
  it, reads `sre_id` from the
  entry, and presents
  `violation_signal(kind=breaker)`
  on Parent W8. The scan shares
  no cycle with the presentation
  or the payload read. Detection
  runs only while `breaker_pending`
  is invalid and no candidate
  stands, so one jam still
  produces exactly one firing.
- Scan and fire sampling: the
  scan samples the refusal
  verdict of its own cycle at
  intra-pass step (5), after
  `generation_alloc`. The fire
  recheck reads the fire cycle's
  refusal verdict at the same
  step. Sources re-present
  refused elements every cycle,
  so a jam that persists presents
  a refusal in the fire cycle
  also. A newborn entry is no
  victim in its birth pass: its
  `memory_type` is invalid and
  its `blocking` is `False`.
- Fire recheck: the candidate
  drops, with no fire, when any
  term fails at direct index:
  `breaker_pending` valid, no
  refused element of the
  candidate thread at
  `free_count == 0` in the fire
  cycle, the entry not allocated,
  `tid`, `lq_idx`, or `rob_idx`
  not matching,
  `cause ∈ {C_KILLED, C_DONE}`,
  `uop.rob_idx == rob_head`, or
  the class predicate no longer
  holding. The class predicate is
  the uncommitted commit-gated
  test for class 1 and
  `blocking == True` for class 2.
  That identity triple cannot
  reincarnate without an LQ-id
  wrap, so no generation field
  stands in the register. A
  squash that marks the victim
  drops the candidate under
  `cause = C_KILLED`. A jam that
  discharges before the fire
  drops the candidate under the
  refusal term, and no squash
  fires for a jam that no longer
  stands. A drop runs no fallback
  scan in the fire step.
  Detection scans again in that
  same pass after the drop, and a
  new candidate fires in the cycle
  after.
- Order and cost: victim choice
  is oldest at preselection, in
  the existing rotation and class
  order. An older victim that
  appears after preselection
  waits for the next jam. The
  rotation state
  `breaker_last_victim` updates
  only on an actual fire, never
  on a preselection or a stale
  drop. The breaker is a rare jam
  discharge, so the one added
  cycle and the stale-drop bubble
  cost no common-case
  performance. Liveness is
  unchanged: a persistent jam
  re-presents its refusal every
  cycle, each drop rescans in the
  same pass, and the covering
  squash still clears
  `breaker_pending`.
- Sites conformed: LRQ 2, 3.9, 4
  (timing row, intra-pass step
  (5)). The dictionary
  `preselected candidate` term
  already stands from the PSQ
  landing. No interface, port, or
  payload width changes. No
  external conformance.
- Judgment calls, flagged
  strikeable: the class bit in
  the candidate register, so the
  recheck tests the preselected
  class predicate and not the
  other class; the fire-cycle
  refusal term, so a discharged
  jam fires no squash; the
  same-pass rescan after a stale
  drop; the identity-only
  register fields and width, with
  no generation field; the waive
  of the pipelined scan endpoints
  (R1, E60, B27, 1,620),
  human-ruled with the
  preselection ruling.
- Residue: code conformance owed
  to the deviation chat,
  stale-candidate qualification
  (squash mark, slot
  reallocation, head arrival,
  class-predicate loss, jam
  discharge, rotation on fire
  only, one firing for each jam).

## Clarity expansion, same day

User rule 2027-01-01: a spec landing
states enough context for
implementation. Concise text must not
leave the meaning ambiguous. This
record and its spec homes were audited
against that rule. No mechanism
changed. Derived readings are flagged
as derived. Residue is listed, not
invented.

- Budgets: B, E, and R had no
  definition in the spec set. Block 0
  now defines the three numbers, the
  endpoint, the scan budget 512, the
  CAM budget 4,096, and the indexed-
  readout budget 256. Derived reading,
  flagged: the definitions are read
  from the audit arithmetic in the
  records (R1 E60 B27 = 1,620 here).
  No record stated the definitions in
  words.

- Waive in the spec home: LRQ 3.9 did
  not state the waive. The detection
  paragraph now states R1, E60, B27,
  1,620 endpoints, the excess over 512
  waived, and preselection as a timing
  fix with no endpoint reduction.

- Fire acceptance: the first text did
  not state when the fire completes
  against the sticky-and-ack port. LRQ
  3.9 and Parent 3.5 now state the
  form. The presentation loads the
  parent breaker payload register. The
  candidate clears and breaker_pending
  sets at the presentation. The
  acknowledgment retires the port
  presentation only. A late
  acknowledgment does not re-fire,
  hold the candidate, or clear
  breaker_pending. The covering squash
  clears breaker_pending. Derived
  reading, flagged: the acceptance
  point is read from the Parent 3.5
  register form and the one-firing
  gate. No text stated the acceptance
  point before.

- Newborn: the birth-pass exclusion
  stood in LRQ 4 step (5) only. LRQ
  3.9 now states the full timeline. A
  newborn entry is no victim in its
  birth pass. The entry can first
  stand as a victim in a later pass.
  An entry born in the fire cycle at
  the candidate index is not the
  candidate and drops the candidate on
  identity or cause.

- Identity: the register fields now
  state their roles. lrq_idx is the
  direct index. The triple tid,
  lq_idx, rob_idx is the match test.
  The class bit is the recheck
  selector. No sre_id or payload
  stands in the register. The LQ-id
  wrap limit stands as before.

- Jam: the jam fact now states its
  sampling form in LRQ 3.9. The
  verdict reads at step (5) after the
  accept prefix. An accepted element
  is not refused. Another thread's
  refusal does not stall this thread.
  A refusal above free_count zero is
  not this jam. Discharge forms are
  named: slot frees and the element
  accepts, the source stops
  presenting, or a squash removes the
  presenting uop. Each form drops the
  candidate under the refusal term.
  Another thread's refusal in the fire
  cycle does not hold the candidate.

- Parent gloss: Parent 3.5 named the
  victim as the oldest IO/device load.
  That gloss predates the two-class
  form. The gloss now states the LRQ
  3.9 selection and the parent
  presentation role. No mechanism
  changed.

Residue: code conformance and stale-
candidate qualification stand as
before. The acknowledgment attribution
sentence on the Commit side stands
owed with the Commit spec (Parent
3.5). That debt is not closed here.
