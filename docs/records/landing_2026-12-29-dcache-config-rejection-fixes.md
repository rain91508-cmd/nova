---
kind: landing
date: 2026-12-29
topic: l1d-pl2-uvm-verification
queue-id: B3
blocks: [L1DCacheCL, PL2CacheCL]
supersedes: []
---

# Nova DCache configuration rejection fixes 1-4

Ruling source: human-ruled fix of configuration findings 1-4 from
the V1-V3 verification record. Nothing committed or pushed; the
untracked file named `=` is untouched. Finding 5 (PL2 legacy
default capacity) remains open for a configuration ruling.

## Fixes

1. L1D associativity below two is rejected at construct
   (spec 7.1: powers of two and at least two).
2. L1D set count below two is rejected at construct (spec 7.1).
3. L1D response depth below R x 4 is rejected at construct
   (spec 7.1). The legacy default response depth rises from 4
   to the spec 7 default 16, and the small test geometry uses
   depth 8 at R=2.
4. PL2 zero waiter, response-slot, or read-port capacity is
   rejected at construct (spec 7.2: nonzero shared and
   protected capacities).

## Verification

All four red probes pass unmodified. Cache suites pass:
l1d_uvm 23/23, l1dcache 9/9, pl2_cache 9/9, pl2_uvm 19/20 with
the parked exclusive-verdict probe as the sole failure. Full
suite 587 pass / 3 fail / 1 ignored, reconciling against the
583/7/1 V1-V3 baseline plus the four fixed probes; remaining
failures are the parked exclusive-verdict probe and two
pre-existing non-cache failures. B3 stays open.
