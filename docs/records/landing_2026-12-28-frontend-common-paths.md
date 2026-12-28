---
kind: landing
date: 2026-12-28
topic: spec-migration-frontend
queue-id: B57
blocks: [BACv2, Fetch, FTQ, BPredUnitv2, BTBv2]
supersedes: []
---

# Frontend one-cycle prediction and Fetch walk

This follow-up implements the common-path decisions recorded in the
hardware review of the [BACv2 and Fetch landing](landing_2026-12-28-nova-bac-fetch-l1.md).

Fetch §4.5 computes instruction starts in four prefix rounds over the
16 parcel positions. Pre-decode classifies fixed candidate positions.
The start mask, first stop, and available queue space select the
accepted prefix. The last parcel uses a separate straddle path. The
selected pre-decode resteer registers its operands for the next-cycle
target sum.

The one-cycle BTB read selects the matching way and applies the start
and replay mask. It returns records in absolute parcel slots. The BTB
storage layout, replacement policy, and clear arbitration stay the
same. BPredUnitv2 issues the full-window direction read independently
of the BTB response. It masks directions with the returned bitmap and
priority-encodes the first taken slot. The FTQ receives the complete
eligible bitmap. The BB row receives the prefix ending at the terminal.

This change preserves the existing logical CPred table geometry.
Physical CPred banking, high-tier timing validation, and the L2 path
remain open.

## Verification

The 50 focused tests passed across BACv2, BPredUnitv2, BTBv2, CPredv2,
Fetch, Frontend, and the two O3 core suites. The Fetch start-mask test
covers every width mask and initial parcel position. The BTB test
covers sparse absolute slots, replay filtering, and a later visit.
The pinned Ratchet release driver passed at revision `4a547593`.

## High-tier timing review

The banking follow-up gives each CPred bank 256 counters. The
hardware guidelines estimate about 8 FO4 for a RAM at that depth.
The CPred read also needs index generation before the RAM and
masking, priority selection, and target selection after it.
The BTB array and CPred bank delays overlap. The serial logic
on either leg still consumes part of the same 8–10 FO4 stage.

The Fetch start mask has four dependent prefix rounds. Each
round composes two one-bit transforms with mux logic. Applying
the stop mask and forming queue write enables follow that
prefix. Pre-decode overlaps the prefix. The registered target
sum is outside the walk stage.

These paths need mapped circuit measurements for the high tier.
The workspace has the cycle model and the Ratchet checks. It has
no mapped netlist or timing libraries for these blocks.
