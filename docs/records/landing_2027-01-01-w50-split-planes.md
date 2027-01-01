---
kind: landing
date: 2027-01-01
topic: w50-split-planes
queue-id: LSQ-58
blocks: [LSQv2_LSQParentCL, LSQv2_VirtualLoadQueue, LSQv2_LoadQueueReplay, LSQv2_LoadUnit, LSQv2_LQSupport]
supersedes: []
---

# W50 split into birth and return planes

Human-ruled 2027-01-01, audit blocker 7, reviewer fix 7 accepted after cost review: 7 index update ports in place of 4, no storage array added.

## Problem

The VLQ entry `cflow_live_cnt` counts the live LRQ cflows of one load uop. The count reaching zero delivers `lq_free_edge` and releases the VLQ echo hold. One port, W50 `cflow_live_delta`, carried every update, at most 4 aggregated keys in each cycle. Three scalar births at s0 and three unrelated scalar completions at s3 name six VLQ entries in one legal full-pipeline cycle. Two updates therefore dropped or stalled with no stated rule. A second hole stood in the same mechanism. A squash free subtracted nothing. A position with one echo outstanding failed the vacuous-edge no-entry test at the squash. Its late killed free never decremented the counter, so the edge never fired.

## Mechanism

W50 splits into two planes with separate key budgets. `cflow_live_birth` (W50a) carries generation accepts, at most `LoadPorts` aggregated keys in each cycle. `cflow_live_return` (W50b) carries pending-free drain pops, at most `free_width` aggregated keys in each cycle. At parity the cost is three increments and four decrements on separate planes. Births and returns for one `lq_idx` aggregate inside each plane.

A logical free leaves the parent key `(tid, lq_idx)` and the return obligation in the LRQ slot. The pending-free mask bit is the obligation. The drain reads the key from the slot before the slot recycles, and the pop subtracts one through the return plane. No slot recycles before its return is counted. Every occupancy returns exactly once: normal, killed, and `replay_kill` occupancies take the same return path after settlement and echo landing. The late killed return therefore decrements the counter and fires the edge at its pop. The vacuous squash edge now covers only a genuinely childless position: no allocated LRQ entry and no return owed.

The edge rule gains a generation-closed term. `entries[i].cflow_gen_done` (1 bit per VLQ entry) sets on the birth element that completes generation, and on `cancel_after` for marked entries. A birth without `gen_done` clears the bit and re-arms the hold. The edge fires only at counter zero with `cflow_gen_done` set and no same-pass birth for the entry. A zero count mid-generation fires no edge. An AMO `replay_kill` keeps its children counted against the held parent until their pops. A re-promotion birth adds the new attempt's children to the same counter.

The LRQ pending-free drain is fair. A rotating cursor starts each drain step after the last popped index and wraps, popping at most `free_width` set bits in cursor order. Continuous low-index frees cannot starve a high-index obligation. Other FreeList instances keep ascending order.

## Judgment calls, strikeable

- `cflow_gen_done` as one VLQ bit fed by a `gen_done` flag on the birth element, in place of an expected-total count. LoadUnit already tracks generation completion in its coalesce record.
- Fair drain as a rotating cursor on the LRQ instance only, in place of mask-entry age order. The cursor needs one index register in the LRQ FreeList instance.
- Return obligation rides the existing pending-free mask bit and the slot's stored parent key. No new per-slot field stands.

## Qualification cases owed

Six-key cycle (three births, three returns) repeated every cycle with no dropped update; two births plus three returns; squash with one echo outstanding and late killed return; full squash overlay with late echoes; AMO `replay_kill` with child outstanding, then re-promotion birth before and after the old return; zero count mid-generation with later birth; last return and birth for one entry in one pass; continuous low-index frees against one high-index obligation; W53 settlement backlog delaying a killed return; childless squash vacuous edge.

Residue: code conformance and qualification owed deviation chat. No external interface change.
