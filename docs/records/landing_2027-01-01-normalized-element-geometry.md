---
kind: landing
date: 2027-01-01
topic: normalized-element-geometry
queue-id: LSQ-52
blocks: [LSQv2_Block, LSQv2_VectorLSQ, LSQv2_LoadUnit, LSQv2_MergeBuffer, LSQv2_StoreUnit, LSQv2_VirtualLoadQueue, LSQv2_VirtualStoreQueue]
supersedes: []
---

# Normalized architectural element geometry

Auto-ruled 2027-01-01 under the user
auto rule: adopt the reviewer
recommendation when hardware cost is
low under the hardware guidelines.
Stop for user judgment if an array,
CAM, scan, or index port is added.
Audit blocker 4
(`audit_2027-01-01-nova-lsqv2.md`),
reviewer fix 4. Baseline Nova
`9a08c02` plus uncommitted blockers
1–3 (LSQ-49/50/51). This landing
reopens FC-1(a) SEW-lane geometry.

## Problem

SEW-lane mapping wrote wrong bytes
when EEW differed from SEW.
`vle8` at SEW 32 spread four bytes
to lanes 0, 4, 8, 12.
Architectural bytes are 0–3.
The inverse case capped `vl` wrong.
Mask, fault, FOF segment, and
VSTART replay used mixed units.

## Hardware cost check

No array, CAM, scan, or port added.
Flow count is `VLEN/data_bits`.
Its ceiling stays `MaxFlowNum`.
Mask storage stays `MaxFlowNum` bits.
Byte bitmap stays `VLENB` bits.
Element widths stay `VlmaxW`.
Conversion shifts and the extension
path are deleted. Cost is low.
The auto rule therefore applies.

## Mechanism

One architectural element index `i`.
Ordinary data width is EEW.
Indexed data width is SEW.
Index width is transport only.
Elements per register: `VLEN/data_bits`.
Data multiplier:
`LMUL × data_bits/SEW`.
Chunk is one destination register.
Byte offset is the register-local
element remainder times `data_bits/8`.
Mask, fault minimum, `vl_new`,
restart, and FOF all use `i`.
FOF segment zero is `i = 0`.
Segment 1 fault truncates to 1.
Presented `vstart` survives replay.
Commit alone updates it at trap.
Empty body accesses no element.
Whole-register and mask overrides stay.

Judgment calls, strikeable:
segment-indexed data width is SEW;
dead `sext` removal is code residue;
external decode normalization and
Commit VSTART ownership are flagged,
no external file changed.

## Qualification owed

Byte-array reference, all EEW/SEW/LMUL
pairs, sparse mask both ratios,
nonzero `vstart` replay, FOF segment 1,
whole-register and mask overrides,
empty body destination preserved.
Code conformance owed deviation chat.
