---
kind: verification
date: 2026-12-30
topic: dcache-v5-timing
queue-id: B3
blocks: [L1DCache, PL2]
supersedes: []
---

# DCache V5 timing and coverage re-audit

Baseline 5350cac. Plan V5 plus L1 re-audit, no DUT fix, no commit.

## Timing

New tests/dcache_v5_timing.rs: 11 cycle-exact green, 7 ignored red
probes. Paired status C3 all classes, miss demand C2, fast C4,
recovery C5, throughput R per cycle, bank arbitration ascending
lane, stall stability exactly-once, oldest-first pool and drain,
store response accept+1, PL2 hit floor and return width, NC
oldest-ready, aging rank at AgeLimit 8.

Red probes: legacy load response width 6 over R; paired PL2
backlog 12 in one cycle; independent plus paired demands share
no budget; MaxDeferrals absent, drain starved by maintenance;
load response head-of-line blocked by stalled store response;
independent same-bank read violates 1RW reservation; PL2 return
age inversion from slot scan.

FO4 High tier 8 to 10: over budget at L1D C0 fingerprint match,
C1 tag compare plus Sbuffer CAM combined, C4 overlay, pool
service, PL2 C5 to C7 combined, PL2 return scan. Stage splits
named in the timing file header. Estimates analytic, plus or
minus 30 percent, not silicon claims.

Absent mechanism: PL2 speculative offer, capture, resolve and
return hint ports; aging rank unwired in PL2 arbitration.

## Coverage census

79 clauses: 8 covered, 69 partial, 2 unmatched. L1D 8/37/1,
PL2 0/32/1. Baseline 1/55/25 on 81. Unmatched collapse is
real; strict covered stays low because mechanisms landed as
seams beside the integrated DUT. Unmatched: L1D snoop port,
PL2 schedule clause.

Top gaps: integrated snoop and back-invalidation, speculative
lookup wiring and return hint, CHI RN-F integration,
arbitration and RAM structure, coverage integrity
(tautological sampling, vacuous illegal bins, stimulus labels),
composed concurrent random, identity carriage, stale
verification record.

## Regression

Full suite 651 pass, 2 fail, 8 ignored. Failures pre-existing
decode and read_operand. B3 stays open.
