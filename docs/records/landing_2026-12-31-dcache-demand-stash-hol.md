---
kind: landing
date: 2026-12-31
topic: dcache-demand-stash-hol
queue-id: B3
blocks: [PL2]
supersedes: []
---

# DCache demand-stash head-of-line bypass

Baseline: main `53b8339` (tag-publication 1RW stack
pushed). Landed with this commit.
Block-level tests only; core-level tests do not run in
this landing, per the standing steer while LSQ issues
are open on main.

## Mechanism

The SnoopPort demand intake held one request. A demand
refused only by a live same-line transaction
(`DuplicateTxn` backpressure) occupied that stash and
head-of-line blocked every later demand until the live
transaction completed, although later independent lines
could issue at once.

The stash is now a 4-entry age-ordered demand queue
behind the registered intake, with a
`state_demand_queue_len` observation. Issue keeps the
existing priority (permission upgrade, then demand, then
generic, one per cycle) and scans the queue oldest
first:

- An entry held only by `DuplicateTxn` is bypassed by
  later independent demand.
- A later entry never overtakes an earlier entry for
  the same (space, line), so same-line demand keeps
  arrival order even while the head is hazard-held.
- A later endpoint-ordered entry (order `0b11`) never
  overtakes an earlier endpoint-ordered entry for the
  same target, so NC endpoint order is preserved;
  unordered demand may bypass both.
- Slot, TX-queue and link backpressure affects every
  entry and stops the scan; nothing is dropped.
- A malformed shape still returns exactly one error
  completion echoing the owner identity and leaves the
  queue; while the done stash is occupied the entry is
  held and later independent demand still issues.
- Queue full (four entries plus the registered intake)
  backpressures the producer; held demand drains in age
  order on link activation.

The registered intake now declares `vis = pipe`,
stating the existing contract (PL2 drives demand issue
from its once and consumes the completion in the same
once; the queue transfer reads the previous cycle
intake). This also lets a block bench drive the intake
standalone. The absolute C9/C10-C11 timing pin still
passes, so composed demand timing is unchanged.

Judgment calls: queue depth four is the rare-case cost
(one hazard window, no CAM; the scan compares at most
four entries). Permission-upgrade priority is unchanged:
a hazard-held upgrade still precedes demand issue for
that cycle, as the priority order states.

## Verification

Block-level targeted only, release:

- New `dcache_demand_stash_uvm` 3/3: hazard-held head
  bypassed by an independent line, same-line successor
  kept behind the held head and issued in order as each
  predecessor completes, exactly one done per owner;
  endpoint-ordered NC kept in order while unordered
  demand bypasses; queue-full backpressure with the
  link down, age-order drain on activation. Bins are
  sampled from observed TXREQ/done transfers.
- Adjacent, one invocation, 76/76: demand-wire 7,
  TXREQ 8, CleanUnique 13, CHI wire 6, link
  deactivation 7, speculative PL2 14 (absolute
  C9/C10-C11 pin), V5 timing 18, demand-stash 3.
- Doc gates pass; record INDEX regenerated.

## Residue

B3 and PL2-5 stay open: L1D config caps above spec
defaults, parity-fixture acceptance criteria and
evidence, composed concurrent random, neighbour rows,
`cflow_hint` namespace. The demand-stash head-of-line
residue from the demand-wire landing and the neighbour
reconciliation is closed by this landing.
