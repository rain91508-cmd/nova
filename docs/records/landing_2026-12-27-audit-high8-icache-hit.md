---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: none
blocks: [ICache]
supersedes: []
---

# Audit High-8 ICache hit response timing

Status: **landed, uncommitted.** Baseline `ebd7143`
(plus High-1 to High-7 dispositions, uncommitted).

## Ruling

Owner, 2026-12-27: "(b) Spec conforms: same-cycle hit
response" (audit ICache F9). Recommendation (b) chosen.

## Landing

- ICache §4.1: a hit sends the response in the
  translation-response cycle.
- ICache §5: cycle 0 accepts and issues translation;
  cycle 1 brings the nominal translation response,
  compares tags, and sends the hit response. Hit
  latency is one cycle. No registered hit stage exists.
- Timing restatements swept; no two-cycle hit form
  remains in the ICache spec.
- Audit record F9 amended with disposition.
- No queue item. Arithmetic stays 132 open
  (14 Category A, 118 Category B).

## Reaffirmation under FO4 pricing (grill 3/3)

Owner, 2026-12-27: "(a) Keep same-cycle hit: latency
wins" — High-8 revisited after High-tier (8-10 FO4,
5-8 usable) pricing of the timing findings. Ruling
reaffirmed; no spec change.

Rationale: parallel tag/data read is the standard
ICache form — data array read proceeds in parallel
with the 57-bit tag compare (~7 FO4), so the serial
tail is way-select mux (~2 FO4) plus window extract
mux tree, priceable inside budget with late
way-select. A registered hit stage would add +1
cycle to every hit and stack on the ruled Fetch T1
response buffer (+1), for +2 refill latency, to buy
timing the parallel form already closes.
