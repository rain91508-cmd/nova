---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: none
blocks: [ICache]
supersedes: []
---

# Parameter ICache F1 F2

Status: **landed, uncommitted.** Owner method applied.
No hard escalation, no new queue row.

## F1 geometry

Spec 4 sets by 2 ways by 64 B equals 512 B stands.
That geometry is block-test and composed usage. The
256 B construct default has no caller. The 16 KiB
testbench geometry remains B11, not the parity
default. NumSets stated as configuration input;
CacheSize remains derived.

## F2 dead and missing parameters

Unused ASIDWidth and VMIDWidth rows removed; no port
field or consumer stands. Live ResponseDepth 36
added with minimum formula and refusal. ThreadIdWidth
home corrected to Fetch §3. Width parameters stated
as interface field widths, not separate inputs.
Construction refusal set completed: geometry factors
power of two; miss entries, waiters, and TWB at
least 1. Nova Rust already refuses that set.
