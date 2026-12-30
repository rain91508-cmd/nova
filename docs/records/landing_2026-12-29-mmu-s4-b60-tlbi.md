---
kind: landing
date: 2026-12-29
topic: mmu-tlb-audit
queue-id: B60
blocks: [MMU, ITLB, DTLB]
supersedes: []
---

# MMU external invalidation landing, S4 and B60

Slice S4 of `docs/plans/mmu-b59-b64-implementation.md` on branch
`mmu-s1-b62`, after S3 commit `6fb755c`.
No push, no cosim, and no CI ran.
Spec sections: 3.5, 3.6, and 4.14.
The instruction port keeps one request in one cycle.
The external ports name a thread only. No address, ASID, or
VMID scope form exists for the external notice. Each sweep
kills each entry of the thread in each structure.

## Per item

- M13 external invalidation absent, human-ruled in scope:
  `TlbiControllerCL` runs in the composed core. A request
  fires the squash trigger to commit, the notice to the
  queue, and the notice to the MMU sweep together.
- M14 queue false sync: the queue notice sets a pending
  flag and clears the sync output. Sync asserts only after
  the squash reaches the queue and no uncommitted entry
  stands. The bridge sync also waits for each response echo
  of a squashed entry to clear.
- M30 controller hazards, semi-auto: a sync report before
  the notice of the current barrier is stale and completes
  nothing. A request during a barrier queues for one next
  barrier. Further requests coalesce into that next barrier.
  A same-cycle request is never cleared by a completion.
- MMU sweep: the notice gates hits for the thread, epoch
  kills queued and held work, and sweeps the data TLB, the
  instruction TLB, the L2 TLB, the walk cache, and each
  last-page entry. An in-flight walk drains before the
  sweep. The late fill dies at the sweep. A request after
  acceptance holds and re-walks after the sweep. Work of a
  second thread is not gated and is not killed.
- Fence producer: decode names the address and identity
  operands as sources. Execute computes the true form and
  scope. Writeback and the ROB carry the value to commit.
  Commit presents the latched fence. A non-fence serialize
  presents no MMU fence. The virtualized fence and the
  guest fence each have a producer. A zero operand names
  no scope. A faulting fence presents no fence.
- Interaction: a notice during a fence gates and kills at
  once and sweeps after the fence sweep. A fence is not
  ready during the invalidation sweep. A repeated notice
  queues one next sweep. An empty queue completes through
  the same squash-done report.

## Sync condition as implemented

The barrier completes only after the notice and after three
reports for the current barrier: commit squash done, queue
sync complete, and MMU sweep done. Queue sync complete
means the queue squash epoch advanced after the notice, no
uncommitted load or store entry of the thread stands, and
no response echo of a squashed entry stands. No report
from a prior barrier completes a later barrier.

## Judgment calls

- The controller fans the notice out to the MMU sweep owner
  on an internal port. The spec names the queue notice and
  the completion. The sweep owner needs the same notice.
- The composed completion consumer is a sink. An external
  consumer binds the completion caller and reads the sink
  count until then.
- The bridge queue sync is the composed sync source. The
  bridge queue holds each vector-routed entry. The parent
  sync is honest standalone and is not aggregated.
- A non-fence serialize presents no MMU fence. The prior
  all-scope fence on each serialize is gone.
- Fence operand values capture at execute. A fence that a
  squash kills before commit presents nothing.

## Residue

- Fetch restart PC: commit state PC stays zero in the
  composed core. Decode does not populate the instruction
  PC. The squash restart therefore names PC zero. Barrier
  completion is proven in the composed core. Fetch resume
  after the squash is not proven. Options: populate the
  instruction PC in decode, or source the restart PC from
  the fetch queue row anchor. Each option is frontend work.
- The completion consumer is a sink, named above.
- Direct queue connection and probe retirement stay with
  S5 and B63. This slice does not pre-empt that design.

## Verification

Directed tests: `tests/mmu_b60.rs` 11 tests and
`tests/tlbi_controller.rs` 1 test, green.
Composed barrier test in `tests/o3_cpu.rs`, green.
Preserved suites: mmu, mmu_b59, mmu_b61, mmu_b62, mmu_uvm,
itlb, commit, decode, fu_pool, iew, and lsqv2_integration,
green.
Full locked suite: 601 passed, 2 failed, 1 ignored. The
failures are the pre-existing `isa_decode::decode_differential`
and read-operand routing tests.
Gates: `tools/run_gates.sh` passed. STE100 reports 0 errors.
Census after S4: 20 of 29 rows covered, 7 partial, and
2 unmatched. Sections 3.6 and 4.14 are partial for the
residue above. Section 3.5 is covered.
