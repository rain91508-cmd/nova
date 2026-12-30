---
kind: landing
date: 2026-12-29
topic: l1d-pl2-uvm-verification
queue-id: B3
blocks: [PL2CacheCL]
supersedes: []
---

# Nova DCache I3-I6: PL2 speculative, inclusive CHI, service, NC order

Slices I3-I6 of the DCache gap-closure plan, integrated with I2
paired load in the main tree, uncommitted. Rulings: Q1 scalar
through Parent/LoadUnit, Q2 B63 DTLBProbe retire supersedes
ADR-0005 rework, Q3 CHI profile from PL2 spec defaults, Q5
production geometry — human-ruled 2026-12-29. A5/A6 semi-auto:
A5 fresh-at-send/fresh-at-response (correctness, spec stands;
H22/H23 fixed), A6 spec phasing stands, CLEAN preserves copy and
does not suppress refill push (PL2 conformed, probe-pinned).

I3/I4: src/cl/pl2_chi.rs CHI RN-F control plane — C1-C3
speculative capture/keep/cancel, way predictor, inclusive I/D
presence, back-invalidation, snoop families, DVM, txn/credit
obligations; legacy hooks presence bits + predictor training +
presence-ranked victim. I5/I6: PL2 service ports for
ICache/MMU/prefetch, PTE A/D CAS, NC endpoint/order-cut engine,
async faults, CHI seam defaults, production defaults 128 MSHR /
16 NC. V4: tests/pl2_chi_uvm.rs and tests/pl2_service_uvm.rs,
11/11 each; integrated cache suites 87/87.

Residue: neighbour wiring (LSQ joint acceptance, DTLB direct
lane, ICache/MMU/prefetch routing, async-fault LSQ delivery),
CHI flit encoding, PTE CAS snoop atomicity, NC platform endpoint
map, timing/FO4 V5. B3 stays open until L1 re-audit.
