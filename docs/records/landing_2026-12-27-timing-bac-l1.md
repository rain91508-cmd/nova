---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: none
blocks: [BACv2]
supersedes: []
---

# Timing BAC L1 one-cycle ready gate

Status: **landed, uncommitted.** Baseline `9598857`.

## Ruling

Owner authorized 2026-12-27: code better, spec
conforms (audit BACv2 L1; FO4 analysis L1). No code
change. No queue item.

## Landing

- BACv2 spec §6.1 conformed: the predict guard
  test runs second, after the FTQ-full entry test
  and before the window read. BACv2 reads
  `predict_ft.rdy()`. A false guard value ends
  generation for the tick: no window read, no
  predict call, `bacPC` unchanged, status stays
  `Running`, identical generation retried next
  cycle. The §6.1 pseudocode carries the guard.
  Window read and predict call renumber to third
  and fourth.
- §6.2 conformed: the false statement that
  one-cycle `ready` is always true is removed.
  One-cycle generation gates on the
  `predict_ft.rdy()` guard. One-cycle
  backpressure after the predict call stays the
  `hist_full` reject. Multi-cycle generation
  gates on `ready` before the window read, with
  `lookaheadPC` unchanged on a false value.
- Naming: the dictionary term `ready` is the
  `predict_ft_accept.rdy()` level, so the
  one-cycle form is named the `predict_ft.rdy()`
  guard. No dictionary edit was needed.
- Code verified: `bac_v2_cl.py:1793-1805` selects
  `predict_ft_accept.rdy()` in multi-cycle mode
  and `predict_ft.rdy()` in one-cycle mode, and
  returns before the window read on a false value.
- FO4 rationale, high tier (8-10 FO4, 5-8 usable):
  the gate is a 1-2 FO4 valid OR-scan in front of
  the window RAM read (5-8 FO4). It protects the
  pending predict buffer from overwrite and
  prevents an MRU promotion on a held tick. The
  always-ready form needs per-thread pending
  buffering to stay safe on a second predict in
  one tick: area for a rare, SMT-latent case.
  Rare-case rule: keep the code form.
- Cost stated in spec: zero common-case cost at
  one thread. A false guard holds one tick.
- Audit, queue, and index untouched. Parent
  consolidates; gates run later.
