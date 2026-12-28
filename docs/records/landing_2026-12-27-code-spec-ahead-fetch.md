---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
blocks: [Fetch]
supersedes: []
---

# Code-ahead and spec-ahead Fetch S1-S4 A1-A4

Status: **landed, uncommitted.** Baseline `664f9ef` plus
the uncommitted contradiction stack. Fetch spec edits
only. No queue edit. No audit edit. Stray `=` untouched.
No gates run.

## Spec-ahead conformance

- S1: macroop, `delayedCommit`, quiesce, and
  `issuePipelinedIfetch` removed. Sites: `fd_inst_is_macroop`
  row, state list, `wakeFromQuiesce` row, interrupt rows
  and sentences, requester veto 5, walk stops, build,
  priority 6 action `Set Running` only, cleanup sentences,
  section 4.11 delayed-commit stops, section 4.12
  interrupt paragraph and heading, section 4.13
  `QuiescePending` state and transitions and inactive leg,
  reset rows, clear-states wake sentence. Encoding 6
  stays as a stated hole. C6 residue removed with it:
  `fault_pending` state and reset rows, deferred-fault
  cleanup sentence. The full-queue fault stop stays.
- S2: `dec_*` pre-decode table deleted. Size rule stands
  inline in section 4.7: low two bits `11` give 4 bytes,
  other bits give 2 bytes. No pre-decode port exists.
  The `misa.C` 0 misaligned fault stands. Branch-fact
  ownership is escalated: section 3.3 branch rows and
  section 4.7 branch facts are unchanged.
- S3: `stalls.decode` removed from state, section 4.5
  walk stops, priority 1 row, and reset rows. Numbers
  1, 5, and 7 name no live arm. Section 6 states no
  drain-stall flag and no decode-stall flag.
- S4: the fault-seal count is narrow. A sealed cycle
  counts with a valid stamped `AB0` only. Sites:
  section 4.5, section 4.11, section 4.13 status row.

## Code-ahead conformance

- A1: section 4.7 ownership conformed. Decode owns
  register counts and indices, the operation class, and
  the NOP fact. Fetch sets the static opcode, the raw
  encoding.
- A2: section 3.4 carries the virtual-machine context
  rows of ICache section 3.1 and the fault tail response
  rows `icache_resp_fault_addr2` and
  `icache_resp_fault_inst`. Capture paragraph: context
  captured at request time from the CSR state of the
  request thread, travels with the request, held request
  keeps its capture, Fetch interprets no field. Tail
  fields store in the ledger entry and move at the fill.
  Section 1 states the context carriage.
- A3: section 3.3 live fields added with Set-by:
  `fd_inst_flat_src_reg`, `fd_inst_serialize_after`,
  `fd_inst_is_load`, `fd_inst_is_store`,
  `fd_inst_is_atomic`, `fd_inst_is_store_conditional`,
  `fd_inst_force_virt`, and `fd_inst_can_issue` set by
  Decode; `fd_inst_fault_addr`, `fd_inst_fault_addr2`,
  and `fd_inst_fault_inst` set by Fetch.
- A4: performance counters stand outside the contract
  in section 4.1. Global state is `instSeqNum` and
  `numInst`, the cycle budget. `Active` and `Inactive`
  are derived. No global status field exists. No
  time-buffer flag exists. The `isDrained()` paragraph
  is deleted.

## Dictionary

New prose terms checked. Virtual-machine context and
fault tail fields stand in ICache sections 3.1 and 3.2.
Performance counter, capture, derived, and hole are
plain words. No dictionary edit.
