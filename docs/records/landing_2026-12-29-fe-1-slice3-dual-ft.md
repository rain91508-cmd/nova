---
kind: landing
date: 2026-12-29
topic: fe-1-dual-ft
queue-id: FE-1
blocks: [ICache, MMU, Frontend]
supersedes: []
---

# FE-1 slice 3: dual ITLB lookup, single form unchanged

Slice 3 of the ruled architecture in
`adjudication_2026-12-29-fe-1-dual-ft-architecture.md`, landed
uncommitted on whss5 on top of slice 2 (`107a007`). Nothing is
committed or pushed by this stream. The user directed slice 3
with the current single-request configuration kept workable:
`MAX_FETCH_REQ_PER_CYCLE` stays 1 by default and the composed
core stays in the single form; the dual form is exercised by
`LANES=2` construction in tests.

## What landed

- Lane 1 translation ports are additive: `itlb_req2` /
  `itlb_resp2` on `ICacheV2CL` and `MMUCL`. Lane 0 ports,
  fields, and binds are unchanged. At `LANES=1` the second
  request callee is never ready, the second response callee is
  never ready, and the second request caller is never driven:
  exactly one instruction port, as before. Ratchet elaboration
  requires every caller bound, so the composed core binds lane
  1 through the existing bridge queue; in the single form it
  carries nothing.
- `MMUCL` gains a trailing `LANES` const generic (default 1);
  existing explicit type arguments are unchanged. Construction
  refuses `LANES` outside {1, 2}. `params.rs` adds
  `ITLB_LANES = MAX_FETCH_REQ_PER_CYCLE`.
- Dual form: both instruction lanes look up the same cycle,
  older lane first, so miss-queue order is lane order.
  Different-page pairs no longer serialize. Same-page,
  same-context pairs still share one lookup from the ICache
  side. Per-lane physical address, permission, and fault ride
  each response; responses deliver up to two per cycle.
- Walker: one active instruction walk at a time in the dual
  form; the younger queued miss waits for the older walk. The
  single form keeps its existing multi-walker grant behavior.
  Walker, TLBI, and fence logic are otherwise untouched.
- ICache parked translations issue oldest-first on up to two
  ports; epoch-voided lane answers retranslate per lane.
  Bank and resolution paths from slice 2 are unchanged.
- MMU spec section 3.3 now states instruction requests per
  cycle equal `maxFetchReqPerCycle`, conditional on the form,
  with same-cycle dual lookup, lane-ordered miss queueing, one
  instruction walk in the dual form, and fence voiding per
  lane. The section 3.3 contradiction with the ICache dual
  neighbour contract is closed.

## Judgment calls

- Second ports exist in the component types at `LANES=1` but
  are functionally absent (never ready, never driven); Ratchet
  has no optional-caller form, and a bundle port would have
  changed every existing bind and sink. This is the minimal
  additive form that keeps the single configuration workable.
- The one-instruction-walk restriction applies only at
  `LANES=2`, so single-form latency is unchanged.
- Composed bridge delivers the second response only when the
  ICache lane-1 callee is ready, which is dual-form only.

## Merge-conflict risk

MMU work continues on the `nova-mmu` worktree branch. This
slice edits `src/cl/mmu.rs` (generic list, lane-1 pending and
caller, I-side loop wrap, walker grant guard, response pop
count) and MMU spec section 3.3. Edits are additive or
wrapping; walker, TLBI, and fence bodies are untouched, but
the I-side processing block and generic lists will conflict
textually with any MMU-branch change in the same regions.
`src/cl/o3_cpu.rs` carries concurrent DCache/LSQ work; this
slice adds only lane-1 binds and bridge delivery there.

## Verification

New `tests/fe1_slice3.rs`, 9 directed tests: different-page
pair issues and resolves same cycle, per-lane fault mix,
same-page sharing, flush-epoch void and per-lane
retranslation, MMU dual identity pair, dual-miss walker
serialization older-first, fence voiding cached dual hits,
single form one port, `LANES` refusal. Slice 2
different-page test updated to dual issue.

Isolated worktree at `107a007` plus this slice (the shared
tree carries concurrent work; the pre-existing
`bare_metal_tb.rs` async-fault bind break at `107a007` was
excluded in the worktree only): fe1_slice3 9, fe1_slice2 13,
fe1_slice1 9, icache_v2 20, mmu 3, itlb 6, ftq 14, fetch 13,
frontend 1, frontend_l2 2, bac_v2 4 — 94 passed, 0 failed.
Main-tree compile re-check remains owed once concurrent work
lands. Gates run in the main tree; see the landing report.

## FE-1 closure assessment

All three ruled slices are implemented. FE-1 stays open for:
composed dual enable (`MAX_FETCH_REQ_PER_CYCLE` flip is
unruled), BAC dual production (FE-4), FE-2/FE-3, main-tree
compile re-check and full regression, and commit on the
user's word.
