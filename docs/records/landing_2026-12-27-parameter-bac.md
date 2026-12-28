---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: B9
blocks: [BACv2, BPredUnitv2]
supersedes: []
---

# Parameter BAC M6 L2 L9

Status: **landed, uncommitted.** Owner method: actual
usage, remove unused, deduplicate align code, defaults
align code; A1 source defaults normative where real.
No hard escalation. Queue B9/B10 amended, no new row.

## M6 BPU geometry

Aligned majority stands. Stale unread `params.py`
`L2Ways` 8 does not override spec/code 4. Ruled parity
geometry stands: history depth 64, BTBEntries 4096,
indirect entries 256; B10 targets amended to those
values. `ipred_enabled` false added at BPredUnitv2 §2
with IndirectPred reference; geometry applies when
enabled. Dead `requiresBTBHit`, `bpuLatency`, and
`BPULatency` rows removed; fixed BTB-record need and
pipeline depth stated in prose. FTQ capacity bound now
names `predict_latency`.

## L2 duplicated literals

Spec already has one home per knob. Code dedup queued
in B9: one default source across Core, Frontend, BAC,
and BPred; align bank defaults 16/32 before dropping
BAC literals.

## L9 bounds

FTQEntries range conforms to power of two, default 8.
Member cap stated derived only. Train buffer row
`train_buf_depth` 4 added with factor definitions.
Window bound names ICache `CacheLineWidth`; Fetch
construction raises. Validation for train depth and
MaxThreads power of two queued in B9.
