---
kind: landing
date: 2026-12-30
topic: lsqv2-deviation-resolution
queue-id: none
blocks: [LSQv2_Block, LSQv2_MergeBuffer, LSQv2_LSQParentCL, LSQv2_VirtualLoadQueue, LSQv2_PhysicalStoreQueue, LSQv2_LoadQueueRAR, LSQv2_VectorLSQ]
supersedes: [deviations_2026-12-27-lsqv2-vector-lsu-cutover]
---

# LSQv2 deviation resolution — DEV-01 to DEV-08

Consolidated resolution record for the deviation ledger
`deviations_2026-12-27-lsqv2-vector-lsu-cutover.md`. Grill
2026-12-30, semi-auto, no diagram. Spec landings pushed:
Nova `763f6e0` (per-uop ROB), `b99fd46` (DEV-01/04/06),
`052ff93` (DEV-07/08); nova-docs `62ca824`, `c242201`,
`e7db758`. Gates exact baseline after each landing.

| Item | Resolution | Ruling source | Code owed |
|---|---|---|---|
| DEV-01 agnostic fill | Spec adopts undisturbed fill, both sets | human-ruled (a) | none, code conforms |
| DEV-02 per-uop ROB | Spec adopts per-uop ROB, ADR-0011 supersedes D-1=B/G-38 | human-ruled (a); squash per-uop (a), delete include_anchor (a), fs_idx range identity (a); identity/sizing/drain semi-auto | fs_idx range identity, delete pc shadow, delete include_anchor |
| DEV-03 dual-path drain gate | Retired, unified LSQv2 scalar cutover | prior landing | none |
| DEV-04 cancel-hole free edge | Folded into Parent + VLQ spec, both sets | semi-auto spec fold | none |
| DEV-05 insert_load MergeBuffer gate | Retired, scalar cutover | prior landing | none |
| DEV-06 PSQ link_tail chain | Folded into PSQ spec, both sets | semi-auto spec fold | scalar cross-line low-line-first presentation (V8) |
| DEV-07 fault_state_free caller | Spec adopts Parent auto-fire, four arms, last-sibling gated | human-ruled (a) after correctness probe | four-arm code fix: early-free and leak holes |
| DEV-08 vec_busy pacing | Spec stands, native backpressure | human-ruled (b) | MemIQ/VectorLSQ issue ready gated on s0a free, delete adapter latch/cooldown |

Code slices run in the LSQv2 code deviation chat under
hw-dev skills: deviation audit first, semi-auto grill,
implementation after rulings. This record closes when every
code-owed row lands and the deviation ledger dispositions
read closed.
