---
kind: landing
date: 2027-01-01
topic: lrq-preselect
queue-id: LSQ-38
blocks: [LSQv2_LoadQueueReplay]
supersedes: []
---

# LRQ replay preselection

Human-ruled 2027-01-01, array read
audit, ordered scans 1-by-1: the
LRQ wake poll (R1, E60, B49, 2,940
endpoints) and banked selection
(per bank E20, B32, 640 endpoints)
pre-select a registered candidate,
the same form as the PSQ section
3.9 preselection. The pipelined
scan endpoints stand waived:
preselection is a timing fix, not
an endpoint reduction. Baseline
Nova 372f017 plus the uncommitted
banking, NSQ ring, pending
integration, held-dest, victim
presearch, LRQ counter, DTLB
tracker, W46 custody, retry
index, park rerun, redirect
clean, PSQ preselection, and
window-cancel batches.
Uncommitted at landing.

- Form: preselection and fire are
  separate cycles (LRQ 1.3, 2,
  3.3, 4). One candidate register
  serves each bank
  (`state_reissue_candidate
  [bank]`, `LoadPorts` registers).
  Each register holds identity
  only: valid, `lrq_idx`, `tid`,
  `lq_idx`, `rob_idx`, about 25
  bits at parity. No register
  holds a payload. The wake poll
  and the preselection scan share
  one cycle. The next cycle reads
  the entry by direct index,
  rechecks it, reads the payload
  (`resolved_addr`, `mb_link`,
  walk-fault detail) from the
  entry, and fires `reissue_out`.
  While one candidate fires, the
  scan preselects the next and
  excludes the firing `lrq_idx`,
  whose `pass_in_flight` bit is
  not yet committed. Steady-state
  throughput is unchanged: one
  re-issue per bank per cycle.
  The scans share no cycle with
  the payload read.
- Wake latching stays whole. The
  poll clears `blocking` for
  every woken entry in the scan
  cycle, winner and non-winner
  alike. A transient wake
  (`mdp_wakeup`, `C_TM`, a
  bank-full level that refills)
  therefore latches for every
  entry it wakes. No wake is
  lost because its entry did not
  win. The scan preselects among
  committed candidates and
  entries woken in that same
  cycle, the merged form. A wake
  in cycle N fires in cycle N+1,
  as an unpreselected selection
  does. An already-ready entry in
  an idle bank fires one cycle
  after its preselection scan.
  The selection visibility rule
  restates to that form: first
  preselection the next pass,
  first fire the pass after, with
  the poll wake merged.
- Fire recheck: the candidate
  drops, with no fire, when any
  candidate-predicate term fails
  at direct index: not allocated,
  `scheduled`, `blocking`, or
  `pass_in_flight` set,
  `head_gated`, `ready_gated`,
  `walk_fault_gated`, or
  `cause ∈ {C_KILLED, C_DONE}`.
  It also drops when `tid`,
  `lq_idx`, or `rob_idx` does not
  match. That identity triple
  cannot reincarnate without an
  LQ-id wrap, so no generation
  field stands in the register. A
  s3 fate that re-blocks the
  entry drops the candidate. A
  walk-fault detail replaced by
  an older fault drops the
  candidate: it no longer owns
  the detail record, and
  consumption of that record
  happens at fire, never at
  preselection. An NC/IO
  diversion that lands before
  the fire drops the candidate
  under `head_gated`. The payload
  reads at its newest value when
  the candidate does fire. A drop
  idles the bank for that cycle.
  No fallback scan runs in the
  fire cycle. A squash emitted in
  the fire cycle itself is not
  yet visible to the recheck.
  That race is the same race as
  an unpreselected fire, and IQ
  lazy squash with `kill_cflow`
  covers it.
- `C_DM` drop, not hold: a
  preselected `C_DM` candidate
  whose `dcache_load_pa_rdy`
  level falls before the fire
  drops at the recheck and
  reselects. It never holds the
  bank behind one NC retry. The
  s0 arbitration loss is the
  opposite arm: the candidate
  stays registered, presents
  again each cycle rechecked, and
  is never dropped for that loss.
  `pass_in_flight` sets only at
  s0 accept. No next preselection
  loads into the register until
  the held candidate fires or
  drops. A scan result from a
  held cycle is discarded.
- Order: oldest-first becomes
  oldest at preselection. An
  older entry that wakes after
  preselection fires after the
  preselected younger entry: at
  most one inversion for each
  preselection, at most one added
  cycle of delay, no starvation
  at pipeline depth 1. The
  round-robin rotation advances
  only on an actual fire, never
  on a preselection or a stale
  drop. Work-conserving text is
  qualified by the preselection
  cycle, the stale-drop bubble,
  and the s0 hold.
- Sites conformed: LRQ 1.1
  (`mdp_wakeup` row), 1.3, 2, 3.3,
  4 (timing rows, intra-pass
  steps 3 and 4, visibility rule,
  replay-free ordering). The
  dictionary `preselected
  candidate` term already stands
  from the PSQ landing. No
  interface, port, or payload
  width changes. No external
  conformance.
- Judgment calls, flagged
  strikeable: the merged
  poll-plus-preselect cycle over
  committed-state-only sampling
  (wake latency unchanged, the
  visibility rule restated for
  the preselect edge); the
  identity-only register fields
  and width, with no generation
  field; `pass_in_flight` set at
  s0 accept only; the waive of
  the pipelined scan endpoints
  (poll 2,940, selection 640 for
  each bank), human-ruled with
  the preselection ruling.
- Residue: code conformance owed
  to the deviation chat,
  stale-candidate qualification
  (squash, slot reallocation, s3
  re-block, detail replacement,
  diversion landing, `C_DM`
  ready fall, s0 hold, rotation
  on fire only, bounded
  inversion, wake latching for
  non-winners).
Clarity expansion (2027-01-01 audit, no mechanism change):
- Notation at Block 0. The wake poll is R1, E60,
  B49: 2,940 endpoints. Banked selection is E20,
  B32: 640 endpoints for each bank. The excess
  over the 512 scan budget stands waived.
  Preselection lowers no endpoint count. Residue:
  no per-field split of B49 or B32 stands in the
  spec.
- Wake: the step-(3) poll clears `blocking` for
  every woken entry, winner and non-winner alike.
  A transient wake latches. `mdp_wakeup`, `C_TM`,
  and a bank-full level that refills lose no woken
  entry. `C_DM` holds no `blocking` bit. Its ready
  gate is combinational in each cycle.
- Visibility timeline stands at LRQ 3.3 and 4. A
  poll wake in cycle N preselects in N and fires
  in N+1. A step-(0) event in N, `C_TM` pulse or
  `mdp_wakeup` hit, preselects in N+1 and fires in
  N+2. An s3 fate and an NC/IO diversion take the
  next-pass form. An already-ready entry in an
  idle bank fires one cycle after its scan.
  Removals drop a registered candidate at the
  same-pass fire recheck. The two wake latencies
  differ by entry path, not by wake strength.
- Hold: an s0 arbitration loss holds the candidate
  registered, rechecked in each cycle, never
  dropped for that loss. No next preselection loads
  until fire or drop. A held-cycle scan result is
  discarded. `pass_in_flight` sets only at s0
  accept. `C_DM` ready fall drops and never holds
  the bank. The two arms are opposites by design.
- Identity is `(lrq_idx, tid, lq_idx, rob_idx)`.
  No generation field stands. Reincarnation needs
  an LQ-id wrap. Payload reads at fire, newest
  value: `resolved_addr`, `mb_link`, walk-fault
  detail. Preselection consumes no detail record.
  An accepted born-fault fire consumes it. A
  detail replaced by an older fault, an s3
  re-block, and an NC/IO diversion landing each
  drop the candidate at the recheck.
- Inversion is inside one bank. Oldest is oldest
  at preselection. Cross-bank age is not compared.
  An older entry that wakes after preselection
  fires after the younger candidate, at most one
  added cycle in that bank. Rotation advances only
  on an actual fire.

