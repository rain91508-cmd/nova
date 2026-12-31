---
kind: landing
date: 2026-12-31
topic: dcache-identity-order
queue-id: B3
blocks: [PL2, L1DCache, LSQv2]
supersedes: []
---

# DCache identity and order completion landing

Baseline 2d8e077 (CHI issue paths committed locally, no push).
This landing is uncommitted, no push. Targeted tests only.

## One order allocator

The LSQ Parent is the single per-hart order allocator. It stamps
paired prologues at joint acceptance and independent load and
store PA requests in its route pass, for every hart in NT.
Positions start at 1. The bridge forwards stamps unchanged,
snapshots the allocator for a fence cut, holds successors while
the cut is live, and forwards one release after order_done.
A paired successor during a live cut takes the independent form
with a post-cut stamp. Burned gaps from refused joint issue
carry no obligation.

The prologue payload gains order (L1DCache section 1.1). The
paired PL2 demand and the speculative offer and resolve carry
that order. A keep with a mismatched order cancels.

## PL2 order table

The order table is a parameter, NUM_ORDER, default 16. Intake
consumes a cut only when a slot is free and no live entry has
the same identity. A duplicate identity waits in the intake
register and completes as its own acceptance after the first.
No accepted cut is dropped. NC rotation covers hart 4 and above.

## Independent lane identity

The independent PA read gains lane (L1DCache section 1.4). The
port is a family callee by lane. A lane with a live paired
reservation, prologue acceptance through the C3 status slot,
refuses the independent form with ready low and no state.
Producers stamp the pipeline lane. The bridge drains in order
on the named lane and holds on refusal.

## Verification

New targeted tests: identity order 3 of 3, PL2 order capacity
5 of 5, independent lane 2 of 2. Adjacent targeted regression
156 of 156: lsqv2, paired, identity, neighbour, speculative,
timing, snoop evict, paired composed, neighbour wiring, L1D,
PL2 service, warm shutdown.

## Residue

B3 stays open. The cflow_hint namespaces of first-pass scalar,
split, vector and paired forms overlap and none except paired
is an LRQ slot; a hint collision is a live wrong-match risk at
LoadUnit s3 and needs LRQ allocation or a spec amendment.
Same-cycle presentation of both forms on one lane is an LSQ
joint-acceptance obligation. No starvation bound exists for a
bridge head lane under continuous paired prologues. Structural
emulation, CHI platform binding and composed concurrent random
remain.
