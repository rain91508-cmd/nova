---
kind: landing
date: 2026-12-29
topic: l1d-pl2-uvm-verification
queue-id: L1D-1
blocks: [LsqV2ParentCL, LoadUnitCL, L1DCacheCL]
supersedes: []
---

# Nova neighbour wiring: LSQ paired load slice (standalone)

This slice implements the LSQ side of ADR-0005 in the
standalone subsystem. Nothing is committed or pushed. The
diff is left uncommitted in the worktree. The composed
binding in the core adapter and the CPU top level is a
parallel slice and is not touched here.

## Types

`DirectDtlbReq` and `DirectDtlbResp` sit beside the paired
load types in `src/cl/types.rs`. The change there is
additive only. The outcome is hit, fault, or fast miss. A
fast miss keeps the walk and its translation echo live. The
late walk result is a second response with a final outcome.
It must never consume a continuation slot.

## LoadUnit

Each pass latch records paired sent, paired demand, status
seen, hit, and data on time. `peek_s0_paired_candidate`
offers an eligible scalar load at s0. Vector, store, LR,
AMO, and strictly ordered loads keep the DTLBProbe path.
Delivery callees take the accepted key, the status, the
data echo, and the direct outcome. S2 suppresses the
independent PA read only on paired demand. An NC hit sends
no demand, so s2 still issues the independent read. S3
parks for the echo on paired demand. A forward hit wins
over the echo. A retry echo replays. A fault echo
completes with the fault.

## Parent joint router

The router checks all ready conditions before it issues
either neighbour call. It checks the prologue ready, the
direct ready, a free transaction slot, and the LRQ key
allocation. Only then does it issue the prologue and the
direct request in the same cycle. A refusal creates no
state and no obligation. The pass then uses the legacy
DTLBProbe path. This fallback stays until the composed
slice can guarantee joint acceptance.

The LRQ key is allocated at joint issue and becomes the
`cflow_hint`. The router binds LRQ generation allocation,
write address, and TLB and dcache echo issued and landed.
One transaction record per key holds the status, echo, and
fate obligations. A duplicate status, echo, or direct
result is dropped and counted. A status or echo that lands
after the s3 fate is accounted in the router. It is not
delivered to a later pass that reuses the key. A PSQ hit
therefore still consumes exactly one echo and cannot
complete twice.

The fast direct result drives the C1 continuation. Only a
hit sets `pa_valid`. A cacheable hit creates the demand and
the dcache echo obligation. A fault, a fast miss, and an
NC hit create no paired demand. A fast miss replays on the
translation echo. The late walk result lands the TLB echo,
writes the address, and wakes the entry. It sends no
continuation. S3 replay fates are enqueued to the LRQ. A
fresh replay first allocates a key, then enqueues.

Status and echo inputs are registered in the router. The
L1D emits them from its process step while the router reads
the prologue ready. A bypass path would close a
combinational cycle. The s3 park absorbs the extra cycle.
The direct result stays bypass because the C1 deadline
needs it. The status callee is always ready.

The subsystem build binds the paired external callers to a
never-ready sink by default. Joint acceptance therefore
refuses in the composed path today, and scalar loads keep
the legacy path. The composed slice rebinds the real L1D
paired ports and the direct DTLB lane in place of the sink.

## Verification

`tests/lsqv2_paired_neighbour.rs` composes the full LSQ
subsystem with a real L1D and a testbench direct DTLB
responder. Tap monitors feed a tagged scoreboard keyed by
thread, index, and occurrence. Functional coverage has an
outcome coverpoint with illegal bins and outcome
transitions. The directed run covers hit recovery, hit
fast, cacheable miss to PL2, direct fault, fast miss with
late walk and reissue, NC independent read, refusal with
legacy fallback, PSQ hit with echo still landing, and a
three-lane group with a miss between hits. Status and echo
are exactly once in every case. The continuation is at C1
and the status tap is at C3.

LSQ and cache suites pass: foundations 14, integration 4,
ledgers 5, pipelines 3, queues 3, store and vector 6,
paired neighbour 1, DTLBProbe 26, L1D paired 3, L1D 9,
L1D UVM 24, PL2 9, PL2 UVM 20, PL2 CHI UVM 11, PL2
service UVM 11, cache control 6, neighbour wiring 3. The
full suite is 627 passed, 3 failed, 1 ignored in the
shared worktree. The failures are the composed IEW test
with an unbound core bridge caller, the decode
differential, and a read operand pack width assert. None
is in the LSQ or cache suites above. The 615 passed, 2
failed, 1 ignored target is not met in this worktree
state because parallel slices add tests and one composed
failure.

## Residue

- Composed binding of the L1D paired ports and the direct
  DTLB lane, and removal of the scalar legacy fallback,
  belong to the composed slice. Store and vector keep
  DTLBProbe.
- `data_on_time` is latched from the status. Wakeup
  correction from it is not implemented.
- The PSQ forward query is not wired through the router.
  The PSQ hit case injects the forward response at the
  LoadUnit delivery callee.
- L1D-1 stays open. The spec neighbour changes and the
  echo and wakeup table reconciliation are still owed
  before cutover.
