---
kind: landing
date: 2026-12-27
topic: spec-migration-icache
queue-id: M10
blocks: [ICache, Fetch]
supersedes: []
---

# M10-4 fault tails

Status: **landed, uncommitted.** Baseline `70aeda8` plus
M10-1 to M10-3.

## Ruling

Owner, 2026-12-27: "(a) Add fault_addr2/fault_inst tails
to spec".

## Mechanism

ICache §3.2 response table gains `icache_resp_fault_addr2`
(second fault address) and `icache_resp_fault_inst` (fault
instruction value). Guest fault values and both tails pass
through from translation. A synthesized fault carries zero
in both tail fields. No fault field stands on a data
response.

Translation §3.4 gains the matching tail rows, so the
pass-through contract is stated on both sides.

Judgment call: translation-side rows added for consistency;
the source translation response carries no tail fields yet,
so tail supply is part of the same code-side gap as the
response tails, which the source ICache leaves at zero.

Queue M10: response fault fields removed. Remaining:
duplicate-tag hazard; width encodings. Parity arithmetic
unchanged at 126 open, 14 Category A, 112 Category B.

## Verification

Gates pass. STE100 checker 0 errors. INDEX regenerated
byte-stable.
