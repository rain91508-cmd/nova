---
kind: landing
date: 2026-12-30
topic: round3-lite-semi-auto
queue-id: none
blocks: [LSQv2_Block, LSQv2_LSQParentCL, LSQv2_VirtualLoadQueue, LSQv2_VirtualStoreQueue, LSQv2_PhysicalStoreQueue, LSQv2_LoadUnit, LSQv2_LoadQueueReplay]
supersedes: []
---

# Round-3 lite semi-auto batch

Semi-auto-ruled 2026-12-30, user go after HW-cost screen
(14 lite, 6 small, 0 large). Deciding rules: rare-case HW
rule, bandwidth coherence I21, born-clean I20, structure
reuse, prior-ruling alignment (ADR-0011, A5, V44, g-7).

Items landed: 1 identity guard conjuncts; 2 is_fence bit
plus real-barrier setter; 3 drain ¬in_flight; 5 aq/rl
dispatch decode mapping, aq_class only .aq; 7 dedicated
TLB lanes, queue text deleted; 8 replay clear mask; 9a
vector STD yields at write_data bound; 9c snoop producer
contract; 12 speculative byte set trim at s1; 13 split
half enqueue-complete; 14 stage ready guards, park wins
slot; 18 echo hold ¬scheduled ∧ ¬pass_in_flight; 20
positional generation verdicts.

Human residue remains: 4, 6, 9b, 10, 11, 15, 16, 17, 19.
Gates new baseline exact. No commit in this landing step.
