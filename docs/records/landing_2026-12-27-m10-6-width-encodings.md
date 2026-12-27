---
kind: landing
date: 2026-12-27
topic: spec-migration-icache
queue-id: M10
blocks: [ICache, Fetch]
supersedes: []
---

# M10-6 width encodings

Status: **landed, uncommitted.** Baseline `70aeda8` plus
M10-1 to M10-5.

## Ruling

Owner, 2026-12-27: "(a) FaultWidth=16, size as byte count
width derived".

## Mechanism

ICache §2 parameter home states `FaultWidth` 16. Fetch §2
references that home. Size fields carry a byte count. No
log encoding stands on any size field. The request size
width is `log2(FT_SIZE) + 1`. The memory size width is
`log2(CacheLineWidth) + 1`. Each width holds the largest
count of that field. ICache §3.1 and §3.3 rows and the
Fetch restatement conform. Bare `count` width form for
size fields: 0 occurrences in the block set.

Queue M10: landed. All items M10-1 to M10-6 ruled and
landed. Parity arithmetic unchanged at 126 open, 14
Category A, 112 Category B.

## Verification

Gates pass. STE100 checker 0 errors. INDEX regenerated
byte-stable.
