---
kind: landing
date: 2026-12-28
topic: spec-migration-frontend
queue-id: B10
blocks: [Frontend, BPredUnitv2, CPredv2]
supersedes: []
---

# L1 CPred full-window banking

CPredv2 §2 specifies 4096 counters across 16 L1 banks. Frontend and
O3Core use that geometry by default. The existing counter-count
parameter still permits explicit frontend configurations.

The bank field depends on the last-two-byte key. The 16 granule keys
of an aligned window occupy distinct banks. Each prediction takes one
read per bank. A training operation in the same bank takes the second
read and one write under the existing 2R1W arbitration.

The change addresses the L1 counter geometry part of B10. It preserves
the one-cycle predict and insert sequence and the existing GHR and
checkpoint depths. Physical memory mapping and timing remain open.

## Verification

The composed frontend test observed all 16 reads per window on separate
banks. On the one-bank baseline it observed four port accesses for
32 requested reads. The CPred block test issued an aligned window read
and a same-bank training write together. It observed 17 read accesses,
one landed write, and zero read collisions.

The 11 focused tests passed across CPredv2, Frontend, O3Core, and the
O3Core bare-metal testbench. The repository gates passed.
