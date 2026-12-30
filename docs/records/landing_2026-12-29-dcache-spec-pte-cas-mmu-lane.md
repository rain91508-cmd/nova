---
kind: landing
date: 2026-12-29
topic: dcache-spec-pte-cas-mmu-lane
queue-id: B3
blocks: [PL2CacheCL, MMUCL, LsqV2ParentCL]
supersedes: []
---

# Nova DCache spec slice D: PTE A/D CAS snoop atomicity, direct MMU lane readiness

Uncommitted slice on 83e865d in /Local/chenpeng/nova-dcache-spec.
`src/cl/mmu.rs` untouched (MMU S5 active in nova-mmu branch
mmu-s1-b62; inspected read-only). Parallel scalar/freshness/CHI
slices own their files; this slice touches `src/cl/pl2_chi.rs`,
new `src/cl/direct_dtlb_lane.rs`, `src/cl/mod.rs` (one line),
new `tests/dcache_spec_pte_cas_mmu_lane.rs`, this record.

## PTE A/D CAS snoop atomicity (PL2 spec 3.6, 5.4)

Gap: the PL2CacheCL CAS engine compares+writes atomically
against PL2-local copies but has no snoop port; pl2_chi had
snoop slots and the 5.4 PTE-update race row but no CAS. The
seam between them is now the coherence contract in pl2_chi:

- Depth-2 queue, one shared engine, oldest first (`cas_submit`,
  `cas_grant_unique`, `cas_atomic_step`, `cas_retire`).
  Unaligned or non-A/D-changing requests fault with no write;
  mismatch is success=0/fault=0, no write (walker re-reads).
- No exclusion during the external Unique wait: a snoop for the
  key proceeds and, if it removes Unique permission, restart-
  marks the acquiring CAS (`cas_restart_pending`, counter
  `cas_restarts`). Grant is refused under a live snoop
  (`CasSnoopLive`) and without Unique directory state
  (`CasNoUnique`), so no CAS completes while a snoop for its
  key is live. After re-acquire the compare uses fresh data:
  a PTE changed under the snoop mismatches instead of being
  overwritten.
- Grant takes the short local exclusion. A snoop inside it is
  deferred (`CasExcluded`, counter `cas_snoops_deferred`),
  consuming no snoop slot and issuing no release event; it
  retries after the single atomic step, so snoop progress
  cannot deadlock behind an external wait.
- A completed write precedes later snoop data selection:
  `begin_snoop` snapshots the latest completed CAS word for the
  key; `snoop_pte_word` patches a stale supplied word at the
  same offset. Success marks the directory line UniqueDirty.
- Query, stash-decline, SnpOnce retaining Unique, and snoops
  on other lines do not restart the CAS.

Residue: wiring this seam to the PL2CacheCL datapath merge and
the CHI flit adapter is the CHI slice; the caller merges the
returned word into every authoritative copy in the atomic step
(PL2CacheCL phase 2b already does that merge locally).

## Composed paired MMU lane readiness (ADR-0005)

`DirectDtlbLane<N=3>` is the bridge-side adapter for the
DirectDtlbReq/Resp interface the LSQ Parent joint router
already issues. It does not duplicate MMU-chat work and does
not edit MMUCL:

- `ready()` is the direct-ready leg of C0 joint acceptance; a
  refusal creates no obligation.
- `accept(req, ctx)` returns the TranslateReq (load class,
  key echoed via tlb_hint, slot+generation tag). DirectDtlbReq
  carries no translation context, so the bridge supplies
  `DirectDtlbContext` (MMU spec 3.1 context rides each
  request); the adapter fabricates none of it.
- Result before `deadline()` is the C1 Hit/Fault broadcast.
  `deadline()` emits exactly one FastMiss per pending slot;
  the slot and echo stay live, and the late walk result is the
  final Hit/Fault, delivered once. Stale/duplicate results for
  a reused slot are dropped and counted.

MMU interface conflicts stopping composed wiring here (named,
not invented around):

1. Context source: DirectDtlbReq lacks cur_priv/mprv/mpp/
   sum/mxr/v/satp/vsatp/hgatp/hade/epoch. The composed bridge
   must supply per-tid context at C0, or the request type must
   grow the fields (LSQ/MMU owners).
2. C1 guarantee: MMUCL in this tree has one pending data
   request slot shared with the DTLBProbe path and a queued
   response path; no per-lane reservation, so a fixed C1 hit
   under contention is not guaranteed. ADR-0005 requires fixed
   load-side lanes or prologue rejection; that reservation is
   MMU-slice work (S5/B63 direct lanes in nova-mmu). The
   adapter is correct without it (FastMiss + replay) but the
   paired continuation would rarely fire in composition.
3. Arbitration of the shared MMU data port against store/
   vector translation needs a ruling at wiring time.

Composed binding (Parent ext_direct_dtlb_req currently sinks
never-ready; paired status/resp drain in the bridge) is
therefore left to the composed slice once 1-3 land.

## Verification

tests/dcache_spec_pte_cas_mmu_lane.rs: CAS success/mismatch/
non-A/D/unaligned faults, queue depth + one-engine ordering,
snoop-before-atomic-point restart (Unique and downgrade,
fresh-data mismatch, restart-then-success), snoop-during-
exclusion deferral + completed-write data patch, non-
restarting snoops; lane Hit/Fault/FastMiss+late-hit/
FastMiss+late-fault, context forwarding, capacity refusal,
mixed 3-lane group, stale-generation drop. Green 2026-12-29 (cargo --offline, ratchet env,
separate target dir to avoid the shared build lock):
dcache_spec_pte_cas_mmu_lane 6/6, pl2_chi_uvm 17/17,
pl2_service_uvm 11/11. An intermediate run was blocked by a
parallel freshness-slice compile break in pl2_cache.rs
(overlay_undrained), since fixed by that slice. B3 stays open.
