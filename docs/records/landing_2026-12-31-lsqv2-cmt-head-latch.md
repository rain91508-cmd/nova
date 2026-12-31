---
kind: landing
date: 2026-12-31
topic: lsqv2-cmt-head-latch
queue-id: none
blocks: [LSQv2_VirtualStoreQueue, LSQv2_LSQParentCL]
supersedes: []
---

# Commit-head latch landing — latest batch replaces, no accumulation

Status: landed on user word 2026-12-31 (commit + merge
to main + push). Spec chat confirmed aligned.

Root: census slice 1 (ec3a073) Parent merged every commit
batch into state_cmt_heads width 8, never pruned; adapter
marked v2_cmt_sent, never re-presented. Later heads dropped,
retire walk never saw them, vsse32 stall committed=494.

Spec: VSQ 3.2 #1b / Parent W12 — retire_walk one vec call
per cycle carrying that cycle retiring heads, at most commit
width, monotone resume. Accumulation not specd; code violated.

Fix: Parent latest batch replaces latch; adapter re-presents
while not retired (same heads only, bounded by retirement).
No new state or fields. UVM lsqv2_uvm_cmt_head_latch_beyond_width
red without fix, green with; lsqv2_uvm 63/63 targeted.

Result: vsse32 progress stall fixed (committed 335752
wrong-result loop); vse data defect remains open.
