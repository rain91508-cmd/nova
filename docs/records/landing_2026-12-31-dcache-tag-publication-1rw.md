---
kind: landing
date: 2026-12-31
topic: dcache-tag-publication-1rw
queue-id: B3
blocks: [L1DCache]
supersedes: []
---

# DCache tag-publication 1RW arbitration

Baseline: MMU-PL2 A/D seam committed locally on the C9 pin
stack, no push. This landing is uncommitted, no push.
Block-level tests only; core-level tests do not run in
this landing, per the standing steer while LSQ issues are
open on main.

## Arbitration

Fill publication is split across two cycles. The scan
cycle reads the maintenance replica for victim selection
and writes the lane replicas and data sectors. The next
cycle writes the maintenance replica and sets the shared
valid bit last. A replacement clears the old valid bit
before the first overwrite. A refresh keeps its valid
bit. The fill slot stays occupied through publication,
so no second fill scans while the maintenance write is
pending.

The maintenance write claims its tag bank at cycle
start. Every maintenance lookup defers behind the claim
through its existing gate: independent reads, store and
CacheCtrl commands, drains, snoops, non-fast pool
lookups, and payload registration. No lookup reads the
stale replica row, and no invalidation acknowledges
ahead of the publication. The write defers only behind
a due fast pool lookup with no registered payload,
whose promised presentation keeps the bank; the bank
stays reserved while the write waits, and a fast entry
that meets a writing publication defers its presentation
one cycle as a bank retry.

A required tag update blocks a new prologue at intake
while the maintenance publication is pending. A prologue
accepted before the refill push in the scan cycle, on
the publication bank, keeps its lane tag read and its
resident hit status. That lane replica write defers to
the maintenance-write cycle, beside the maintenance
write. The maintenance write ages against fast
presentations and wins at MaxDeferrals, so a fast stream
cannot starve publication. The counted port-conflict
counter no longer increments for publication against a
same-cycle read.

Two arbitration fixes ride along, both found by the
block-random suite under the new timing. A promoted fill
wins its write banks outright: the reservation scan
withholds pool grants from them and the drain merge
defers whole, because a promoted drain and the fill
otherwise claim the maintenance bank against each
other's progress. A promoted independent read no longer
bypasses a promoted same-class queue head: classified
first by lane order, it claimed the bank every cycle,
lost the data bank to a promoted drain, and its queue
place never moved, starving the head, the drain, and a
queued fill. The head ages on each bypass loss and then
claims first, so the bypass stays bounded.

Judgment calls: publication delay is one cycle for the
valid bit and the departure-visible resident form; the
staged copy and deferred lookups cover the gap.
Prologue blocking is conservative across sets, matching
the existing pending-refill block. Fill throughput is
one publication per two cycles through the single slot.

## Verification

New block test in the structural L1D RAM suite: split
publication with deferred independent lookup, scan-cycle
prologue lane-write deferral, and CacheCtrl INVAL deferral
behind publication, each with zero counted conflicts.
The staged-precedence test now asserts zero conflicts.
The aging suite fill-write test now expects the read to
defer both publication cycles on the shared maintenance
bank. Block-targeted verification: 112 passed across
structural L1D RAM, maintenance serialization, paired,
snoop and snoop-evict, block-random L1D, L1D UVM, V5
timing, speculative PL2, structural aging, and FO4
front/back suites. The FO4 relay suite is 15 of 17; the
same two relay tests fail identically on the committed
baseline without this landing, so they are pre-existing
and not a regression here.

B3 stays open: composed concurrent random, neighbour
rows, and the cflow_hint namespace residue. L1D-2 loses
the tag-publication residue; CacheCtrl spec, bridge
text, analytic bounds, and FO4 re-estimate remain.
