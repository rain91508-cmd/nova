---
kind: landing
date: 2026-12-27
topic: spec-migration-icache
queue-id: M10
blocks: [ICache]
supersedes: []
---

# M10-5 duplicate-tag invariant

Status: **landed, uncommitted.** Baseline `70aeda8` plus
M10-1 to M10-4.

## Ruling

Owner, 2026-12-27: "(a) State invariant: at most one way
per tag, by coalescing".

## Mechanism

ICache §4.4 states the invariant at the coalescing home:
one set holds at most one way for one physical tag. The
physical-line coalescing key gives the invariant. A second
miss for a resident line does not allocate. §6 prohibition
form: no duplicate-tag detection exists. No detection
mechanism is added for a state coalescing prevents.

Queue M10: duplicate-tag hazard removed. Remaining: width
encodings. Parity arithmetic unchanged at 126 open, 14
Category A, 112 Category B.

## Verification

Gates pass. STE100 checker 0 errors. INDEX regenerated
byte-stable.
