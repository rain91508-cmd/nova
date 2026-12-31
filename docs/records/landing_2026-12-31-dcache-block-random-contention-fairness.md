---
kind: landing
date: 2026-12-31
topic: dcache-block-random-contention-fairness
queue-id: B3
blocks: [PL2, L1DCache]
supersedes: []
---

# DCache block random contention and fairness landing

Baseline 61640ce. The structural fidelity landing is
committed locally at 61640ce. No push occurs in this
landing. This landing is uncommitted. Block-level tests
only run. Core-level tests do not run. LSQ state does not
gate this landing.

## Random block tests

The L1D test uses five seeds and one replay seed. Each
seed presents independent loads on all lanes, paired
loads, stores, drains, refill pushes, and maintenance.
Hot-bank traffic and same-line traffic occur. The score
board checks data, identity, and exactly-once completion.
Each seed completes 238 loads, 37 paired loads, 36
stores, 36 drains, 32 refills, and 12 maintenance
commands. Lane completion counts differ by at most two.
Load latency stays at or below 18 cycles. Paired status
latency is three cycles. Paired response latency stays at
or below nine cycles.

The PL2 test uses six moderate seeds and one high
intensity seed. Each cycle can present demand loads, a
store, maintenance, instruction fetch, MMU, A/D, and
prefetch requests. A reactive memory peer returns data
with seeded delay. The score board checks data, identity,
and exactly-once completion for each source. The high
intensity seed completes 820 loads, 98 stores, 58
maintenance commands, 153 instruction requests, 158 MMU
requests, 96 A/D requests, 36 data prefetch requests,
and 35 instruction prefetch requests. Maximum latency is
14 cycles for loads, 13 for stores, 20 for maintenance,
25 for instruction fetch, 19 for MMU, 22 for A/D, 12 for
data prefetch, and 15 for instruction prefetch. Load
lane counts are 265, 277, and 278. Quiesce takes 13
cycles after the offer phase.

## Defects found and fixed

The L1D random test found 17 to 25 data RAM 1RW
violations per seed. A refill write or a drain merge
write overlapped a paired read reservation or another
write. The fix resolves write banks before read grants.
A fast slot that names a write bank loses its on-time
grant. A pool entry without a payload defers. A pool
entry with a payload presents from its register. A drain
defers as one unit against a granted read or a refill
write. A fill defers as one unit only against a promoted
pool entry or a promoted drain. Promotion bounds each
deferral. The violation count is now zero on all seeds.

The PL2 random test found a deadlock at high intensity.
Aged claims blocked each other in a circle. An aged drain
held no service port reservation. A younger A/D entry
held a reservation that no progress step spent. An aged
fill waited for a drain. The drain waited for the fill.
Aged maintenance held resources while its own hazard
blocked it. Aged prefetch had no aged claim. The fix
reserves the service port for an aged drain. Only the
oldest A/D entry reserves resources. Maintenance takes
no reservation while its hazard blocks it. An aged fill
install does not wait for the drain. Aged service skips
only a candidate that is blocked in that cycle. Aged
prefetch and aged done-service emission now claim
resources. The high intensity seed now completes. The
1RW violation count is zero.

## Verification

Targeted block tests pass. The L1D random test passes 2
of 2. Structural L1D RAM passes 5 of 5. Snoop evict
passes 11 of 11. V5 timing passes 18 of 18. Paired L1D
passes 3 of 3. L1D UVM passes 23 of 23. The PL2 random
test passes 3 of 3. Structural aging passes 6 of 6.
Structural PL2 scheduler passes 8 of 8. PL2 scheduler
passes 9 of 9.

B3 stays open. Composed concurrent random stays open.
This landing covers block random only. Maintenance-port
serialization, stored READY and REPLAY phases, CHI
platform binding, neighbour rows, and the cflow_hint
namespace residue stay open.
