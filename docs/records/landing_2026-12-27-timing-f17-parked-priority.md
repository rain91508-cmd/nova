---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: B24
blocks: [ICache]
supersedes: []
---

# F17 parked priority and victim at allocation

Status: **landed, uncommitted.** Baseline `9598857`.

Owner ruled 2026-12-27: "(a) Parked-priority + skid middle
form for TLB miss, and replace way determine on miss for
cache miss" (audit ICache F17, timing Medium, High tier
8-10 FO4 tradeoff).

Translation miss: parked requests resolve oldest-first
before a new translation response. One resolution per
cycle stands. A depth-1 resolution skid holds one new
response behind a parked resolution, +1 cycle to that
response only. Parked wait bounded by park-slot count.
No parallel resolution datapath, no duplicate tag datapath
for the rare coincident case.

Cache miss: victim way determined at miss allocation from
replacement state, stored in the miss entry. Fill uses the
stored way, reads no tag or replacement state at refill.
Guards at fill: coalescing key still names the line, no
second way for a resident tag; flush epoch still matches,
stale epoch installs nothing. Replacement state may move
while the miss waits; stored way does not. Worse
replacement choice accepted; no fill-time victim
re-determination.

Spec sites: ICache section 4.3 priority and skid, 4.4
victim at allocation, 4.5 stored-way fill and guards,
section 5 resolution throughput restatement. Dictionary
adds resolution skid. Audit F17 disposition amended.

Code fix queued Category B B24. Arithmetic: 136 to 137
open, 14 Category A, 122 to 123 Category B.
