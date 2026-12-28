---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: none
blocks: [BACv2]
supersedes: []
---

# Timing BAC M2 fullness entry test and consume gate

Status: **landed, uncommitted.** Baseline `9598857`.

## Ruling

Owner authorized 2026-12-27: code better, spec
conforms (audit BACv2 M2; FO4 analysis M2). No code
change. No queue item.

## Landing

- BACv2 spec §6.2 conformed: multi-cycle fullness
  checks run at two points. The generation entry
  test runs before the window read and sets
  `FTQFull` on a true full value, with no FT that
  tick. The finalize consume leg checks fullness
  after the insert, buffered insert included, and
  latches `FTQFull` on a true full value.
- The finalize consume leg runs only in `Running`
  state (§6.2, restated in §5.2). In `FTQFull`,
  `Squashing`, or `Idle` state BACv2 takes no
  delivery that tick: no insert from that record,
  no `bacPC` advance on it. A record that no
  squash or reset discards stays in the in-flight
  skid. P7 re-arms to `Running` after full clears,
  and the consume leg can take the held record in
  that same tick. The retry consume leg keeps no
  `Running` gate.
- Code verified: `bac_v2_cl.py:1724-1726` entry
  test, `bac_v2_cl.py:2207-2212` Running-gated
  consume, post-insert latch at
  `bac_v2_cl.py:1232-1235`.
- FO4 rationale, high tier (8-10 FO4, 5-8 usable):
  the entry test is fanout of one small fullness
  compare, about 4 FO4, already computed for
  P9/P7/notify. The consume gate adds a 2-bit
  status equality in parallel with the skid read.
  Neither path extends past about 5 FO4. The
  divergence is near-unreachable as composed: P9
  already stops generation on FTQ full, and a skid
  record cannot insert into a full FTQ. A spec-side
  pre-issue form needs generation decoupled from
  `FTQFull` status: new control for a rare refill
  saving. Rare-case rule: keep the code form.
- Cost stated in spec: a held finalized record
  waits for re-arm. Cycle difference is about 0,
  rare refill only.
- Audit, queue, and index untouched. Parent
  consolidates; gates run later.
