---
kind: landing
date: 2026-12-30
topic: dev07-fault-state-free
queue-id: dev07
blocks: [LSQv2_LSQParentCL, LSQv2_MergeBuffer, LSQv2_Block, LSQv2_TestbenchInjection]
supersedes: []
---

# DEV-07 Parent auto-fire fault_state_free; DEV-08 spec stands

Grill 2026-12-30, semi-auto, no diagram. DEV-07 human-ruled (a):
Parent auto-fires `fault_state_free` once per vector load
instruction on exactly one of four disjoint arms — commit release
of the last sibling, squash cancel of sibling 0, fault-retire,
interrupt take. Explicit Commit W46 caller deleted from spec both
sets (Parent W46, MergeBuffer §1.1/§2/§3.3, Block external deps,
TBI driver row; source Commit step 12, fault-retire and interrupt
notes, ROB squash walk conformed). Commit presents events, never
calls W46.

Holes in current code, named for the owed code slice:
early-free — code fires when retire position passes sibling 0,
so the record can free and reallocate under live younger siblings
still consulting vl_new/e_first; leak — squash, fault-retire, and
interrupt arms missing, record leaks until table full NACKs
sibling-0 alloc_slot. DEV-07 disposition: spec adopted, code fix
owed.

DEV-08 human-ruled (b): spec stands on native backpressure
(MemIQ/VectorLSQ issue ready gated on s0a free); adapter latch,
vec_busy pacing, and launch cooldown retire in code slice.
Disposition updated in deviations record.
