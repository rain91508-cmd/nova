---
kind: landing
date: 2027-01-01
topic: lsqv2-accept-burst
queue-id: DEV2-S3
blocks: [Dispatch, LSQv2_Block, LSQv2_VectorLSQ, LSQv2_LSQParentCL]
supersedes: []
---

# LSQv2 accept burst — shared vector accept budget at dispatch

Branch `fix/accept-burst`, base `d26bb61`. The work is
uncommitted, no push. This closes the next-defect boundary
named in
`landing_2026-12-31-lsqv2-mergebuffer-orphan-sibling.md`:
`Vls32-vse32` on the cachehier testbench panicked between
28000 and 29000 cycles at Parent `c_vlsq_acc` refused
payload. No spec clause proved functionally wrong, and no
spec text changes: Block §2.3 and VectorLSQ §1.1 already
state the bound the producer now enforces.

## Defect

`accept_vec_uop` takes at most `VLoadPorts = 1` call per
cycle. The budget is shared: vector load and store uops
both count against it, across threads, with no `+1` slack
(Block §2.3, VectorLSQ §1.1 and §3.4). The dispatch
producer did not enforce it. The Phase A batch in
`src/cl/dispatch.rs` gated vector loads only on
MergeBuffer free slots (`batch_vec_loads`) and vector
stores only on PSQ credits, under a Mem cluster insert
cap of 6, so one dispatch cycle could insert several
vector load and store uops. The core adapter and the
Parent each buffer up to 4 load inserts and 4 store
inserts, and the Parent routing pass forwards every
pending vector insert to `accept_vec_uop` in one cycle.
A burst past the VectorLSQ `pending_accept` depth of 4
made `c_vlsq_acc` refuse the payload and tripped the
Parent exactly-once assert. A burst of 2 to 4 did not
panic, but still broke the spec bound and its premises
(one mid-spread vector load instruction per thread for
the `fs_idx` dispatch latch, VectorLSQ §2).

## Fix

- `src/cl/dispatch.rs`: Phase A counts vector accepts in
  the batch (`batch_vec_accepts`, outside the per-thread
  loop, so the budget is shared across threads). A record
  that will insert a vector uop into the LSQ — load or
  store, `vec_uop.isvec`, not malformed — consumes one
  slot. Past `VLOAD_PORTS` the record is blocked in the
  existing form: the per-thread scan breaks, the FSM
  takes `FSM_BLOCKED`, and the uop and the younger
  instructions behind it stay in the dispatch FIFO for
  the next cycle. A malformed record inserts nothing and
  consumes no slot. Scalar instructions in another thread
  still dispatch; that thread's vector uop is held by the
  same shared counter. A compile-time assert ties the
  dispatch-side `params::VLOAD_PORTS` to the LSQ-side
  `lsq_v2::config::VLOAD_PORTS`, the one Block §2.3 value
  in two parameter homes.
- `src/cl/lsq_v2/vector_lsq.rs`: defense at the callee.
  `accept_vec_uop` asserts `pending_accept` holds fewer
  than `VLOAD_PORTS` accepts this cycle, so a producer
  that breaks the bound is named at the accept port
  instead of overflowing the batch downstream.
  `pending_accept` depth stays 4; it is not enlarged to
  mask the burst.
- `tests/dispatch.rs`: new scenario
  `test_vec_accept_budget_shared_load_store_one_per_cycle`
  (below).

Hardware price at the high FO4 tier: one batch counter
and one compare in dispatch Phase A, beside the existing
MergeBuffer and PSQ batch counters. No field, datapath,
or CAM is added, and no common-case merge point moves:
scalar dispatch is unchanged, and the 1 vector uop per
cycle serialization is the accepted Block §2.3 costing,
not a new stall. Exactly-once is unchanged: a held uop
inserts once, in program order, in a later cycle; no
pipeline stall mechanism is added.

## Red / green

Red first: the new dispatch scenario presents
vector, opposite-direction vector, vector, scalar in one
rename bundle, in both load-first and store-first order,
against the spec bound (one vector insert in cycle 1 with
the rest held and `FSM_BLOCKED`; the opposite-direction
uop alone in cycle 2, proving the budget is shared, not
per direction; the third vector uop plus the scalar in
cycle 3). On the pre-fix tree it failed 0/1: 3 vector
inserts in the first dispatch cycle against the bound
of 1. After the fix it passes in both orders.

## Verification

Release profile, locked dependencies:

- `dispatch` full: 5 passed, 0 failed.
- `lsqv2_uvm` full: 110 passed, 0 failed. The callee
  defense assert is clean against the UVM presentations:
  no scenario presents a second accept in one cycle.
- Cachehier testbench (`o3_core_cachehier_tb`): 8/8.
- `Vls32-vse32` cachehier, 60000 cycles: the
  `c_vlsq_acc` refusal panic is gone. The run does not
  halt inside 60000 cycles; committed reaches 15837 at
  60000 cycles (pc `0x800219b8`), against the old panic
  between 28000 and 29000 cycles at about 2944 committed.
  A 400000-cycle run halts at 231375 cycles with
  171802 instructions committed and a test FAIL
  (`exit_code=0x3`), no panic: the next defect past the
  accept burst is a functional failure in the test, not
  a dispatch-rate refusal. Test correctness end to end
  is not proven by these runs.
- Gates: `tools/run_gates.sh` (record INDEX regen,
  generated lint, STE100 over its scope).

## Boundaries and residuals

- The budget binds the dispatch producer, the only
  composed-core producer of vector inserts. A testbench
  producer that presents inserts directly to the Parent
  still owes the same bound; the callee assert names a
  violation instead of absorbing it.
- The same-cycle `fs_idx` search in `accept_vec_uop`
  (sibling 0 accepted earlier in the same cycle) is now
  unreachable under a legal presentation. It is retained
  unchanged; removing it is a separate cleanup.
- The FSM blocked form is the pre-existing one: a thread
  already `FSM_BLOCKED` that dispatches one uop and then
  blocks again in the same cycle reports `FSM_RUNNING`.
  This slice does not change that form for any gate.
- Next defect past this slice: the `Vls32-vse32`
  functional FAIL above (`exit_code=0x3` at 231375
  cycles). It is not masked here; no data-path change
  is in this slice.
- Ratchet/UVM framework: no framework defect found.
