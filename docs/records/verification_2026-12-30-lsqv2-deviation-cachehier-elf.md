---
kind: verification
date: 2026-12-30
topic: lsqv2-deviation-resolution
queue-id: none
blocks: [LsqV2ParentCL, LoadUnitCL, StoreUnitCL, MemIqCL, ReadOperandMemCL]
supersedes: []
---

# DEV-S1..S6 cache-hierarchy TB ELF verification

Scope: uncommitted DEV-S1..S6 stack on 304245e, run before
commit on owner word. No code change in this verification.

Commands (release, locked):

- cargo test --release --locked --test o3_core_cachehier_tb
  -- --test-threads=2
- cargo test --release --locked --test sail-cosim
  -- --test-threads=2

Results, reconciled:

- o3_core_cachehier_tb: 8 passed, 0 failed, 0 ignored,
  0 timeout. ELF tests through O3CoreCachehierTb: loader,
  exit zero/nonzero, store-load-branch freshness and FST,
  self-modifying fence.i freshness, timeout on no exit
  store, RVV cold load miss and store, RVV cold miss
  vle/vadd/vse, cbo.inval preserves dirty data.
- sail-cosim: 5 passed, 0 failed, 0 ignored.

Cosim vec_lsu ELF: no such ELF or suite exists in repo
(searched tests/, scripts/, src/tb/); plan wording names a
representative class, not a runnable artifact. The two RVV
cachehier ELF tests cover vector load/store through the
cache hierarchy end to end. Full Sail lockstep on a vector
LSU ELF remains unrun.

Ratchet/UVM framework issues: none observed in this run.
One pre-existing dead-code warning in pl2_chi (begin_seq),
outside this stack scope.

State: stack remains uncommitted; commit/push on owner word.
