---
kind: landing
date: 2026-12-31
topic: dcache-maint-serial-txn-phases
queue-id: B3
blocks: [L1DCache, PL2]
supersedes: []
---

# DCache maintenance serialization and transaction phases

Baseline 0897d96 (CHI platform binding committed locally, no
push). This landing is uncommitted, no push. Block-level
tests only. Core-level tests do not run in this landing.

## Maintenance replica serialization

Each maintenance tag bank has a FIFO queue. Fill,
independent read, store command, CacheCtrl, drain, snoop,
and non-fast paired-pool lookups take a queue place. One
gated lookup uses a bank in one cycle. A loser defers whole
in its held slot. It has no partial side effect. It
completes exactly once, in arrival order. Same-cycle
arrivals keep the existing phase order.

A command or snoop that waits for a prerequisite drain
yields the port to that drain. A blocked contender yields
its place to the operation it waits on. A work-conserving
bypass keeps the head place. Maintenance losses count
toward MaxDeferrals. A promoted contender bypasses only
when it cannot starve an eligible head. Queue overflow
drops the place, never the operation. Aging is the progress
path.

The paired schedule does not move. Lane replicas do not
change. A due fast pool entry reserves its maintenance bank
at cycle start. Each maintenance user defers behind it.
The promised echo keeps its cycle. Fill suppression is
decided before the gate. A deferred suppressor cannot let
a fill install behind it. Independent-read classification
uses deferral age, then lane. A probe counter reports
maintenance deferrals.

Judgment calls: serialization is per tag bank, not one
lookup across both banks. The non-fast pool lookup is a
maintenance contender. A fill that loses write banks keeps
the queue head. Scheduler prediction scans and host reads
stay lookahead. They do not claim the port. Fill-publication
tag writes can still count a port conflict against a
same-cycle read claim.

## Stored transaction phases

Each PL2 entry stores its local phase. The scheduler reads
the stored phase. It does not derive the phase. Allocation
enters SELECT. Fill selection enters READY for the one
entry that issue permits. A send enters ACTIVE. A lost
precondition returns READY to SELECT. Fill landing and
terminal fault enter SETTLE. Install enters RETIRE.
Retirement enters FREE. The slot is reusable.

A lost reservation with unresolved work enters REPLAY. The
entry keeps waiter identities, order, and result credits.
It clears the old CHI obligation. A protected entry enters
SELECT ahead of ordinary settle work. It secures a way and
reaches the install decision. It does not reissue. The
returned line stays in the fill sink. Other deferrals stay
in SETTLE.

An uncontested allocation runs SELECT, READY, and ACTIVE in
its issue cycle. READY is stored only when the send waits.
No common-case deferral is added. A protected retry
installs ahead of a younger arrival settle. That contended
order is a judgment call.

Residue: an optional request without waiters has no
RETIRE-before-issue trigger today. A stronger-permission
request has no same-entry SELECT trigger today. No drop
path is invented. An issued prefetch that loses its
reservation enters REPLAY and installs.

## Verification

New block tests: maintenance serialization 7 of 7 and
transaction phases 5 of 5. Adjacent block suites run in
one invocation after integration. The count is in the
landing report.

B3 stays open: composed concurrent random, neighbour rows,
and the cflow_hint namespace residue.
