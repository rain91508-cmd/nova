---
kind: audit
date: 2026-12-29
topic: mmu-tlb-audit
queue-id: none
blocks: [MMU, ITLB, DTLBProbe, TlbiController]
---

# MMU and TLB HW-friendliness and functional audit

Audit first. Grill is step 2. No code fix is landed here.
No ruling is recorded here. Queue items are proposed only.

Targets at Nova `8a51106`: `src/cl/mmu.rs` (1552 lines),
`src/cl/itlb.rs` (612), `src/cl/dtlb_probe.rs` (627),
`src/cl/tlbi_controller.rs` (114), composition in
`o3_cpu.rs`, `commit.rs`, `fetch.rs`, `icache_v2.rs`,
`lsq_v2/`. PyMTL3 source in the private source tree.
DTLB spec: `docs/spec/block/DTLBProbeCL_SubBlock_Spec.md`.
No Nova MMU block spec exists yet. Method:
hw-design-guidelines, High tier 8 to 10 FO4 per stage,
5 to 8 usable, rare-case rule, bandwidth coherence.
Merge-point deferral is a ruling item, not silent.

## Summary

34 findings: High 18, Medium 12, Low 4.
Classes: contradiction 20, timing 4, interface 4,
spec-ahead 2, parameter 2, code-ahead 2.

Existing queue: A3 TLBI, A4 MMU scope, B4 MMU batch,
B13 fence (largely landed in code, residual below).

## High findings

- M1 [contradiction, High] Accepted request silently
  dropped on full response ring or miss queue
  (`mmu.rs:792,810,850,865,874,888,905,966`). Requester
  hangs. PyMTL3 holds pending until room. B4.
- M2 [contradiction, High] Walk completion dropped on
  full response ring, walker cleared anyway
  (`mmu.rs:1004-1291` terminal arms). Spec form parks
  one result per walker. B4.
- M3 [contradiction, High] Two-stage walk absent. Grant
  roots at `satp` even when two-stage (`mmu.rs:1347-73`);
  no nested G walk, no perm fold. Guest requests walk
  HS tables. A4.
- M4 [contradiction, High] Q30(a) fault taxonomy never
  produced: `fault_addr2`/`fault_inst` always 0. A4.
- M5 [contradiction, High] L2 TLB write-only, always
  way 0, no probe or replacement (`mmu.rs:1240-53`).
  256x8 rows dead state. A4.
- M6 [contradiction, High] I-side walk fill tagged
  ASID 0 (`mmu.rs:1020-22,1149-51,1221-23`): re-walk
  forever, or wrong-context hit at ASID 0. New.
- M7 [contradiction, High] Single-stage fill carries
  live VMID, reads as combined, survives `sfence.vma`
  (`mmu.rs:1023,1224,1249,488-94`). New.
- M8 [contradiction, High] Walk leaf never checks
  R/W/X against command, both sides. Store to R-only
  page walks, sets D, answers success (`mmu.rs:438-49,
  1169-1219`). PyMTL3 golden is wrong here. New.
- M9 [contradiction, High] `wait_ad` set before ready
  check (`mmu.rs:1210-19`): not-ready means no CAS in
  flight and no retry. Walker and fence hang. B4.
- M10 [interface, High] PL2/AD responses dropped if
  unclaimable; excess batch dropped (`mmu.rs:982-1105`).
  Real walker strands in wait state. New.
- M11 [timing, High] L1 TLB hit path over budget:
  64-entry fully associative CAM, masked compare,
  priority mux, perm merge in one stage, about 22-33
  FO4 D-side, 16-24 I-side (`mmu.rs:792-977`).
  Standalone ITLB hit about 11-14 FO4. Merge-point
  deferral ruling item: register way-select.
- M12 [contradiction, High] MMU hits during fence:
  accept and hit do not gate on `fence_active`
  (`mmu.rs:706-718,792,888,1389`); queued pre-fence
  responses and misses deliver or grant post-sweep
  with stale context. Captured generation never
  compared. Local SFENCE correctness hole. New.
- M13 [spec-ahead, High] External TLBI absent.
  Controller never instantiated; nobody drives
  `tlbi_inv`; no squash trigger or sync aggregation.
  Spec sync condition evaluated nowhere. A3.
- M14 [contradiction, High] LSQ TLBI stub reports
  sync complete same commit, never cleared or read
  (`lsq_v2/parent.rs:421-423,987-989`). False sync.
- M15 [contradiction, High] Standalone ITLB hit
  precedes bare, M-mode, and privilege checks; entries
  store no U bit (`itlb.rs:38-45,403-431`). Cached
  S-page hits for U fetch. Block is uncomposed.
- M16 [spec-ahead, High] DTLBProbe v1 implements the
  retired contract: tag-keyed identity with silent
  overwrite, `is_load` not command class, no
  `memory_type` classify, probe cap leaked for whole
  walk on miss (`dtlb_probe.rs:30-38,337-510`).
  Live LSQv2 probe is a separate block; v1 should be
  marked legacy or deleted.
- M17 [interface, High] DTLBProbe dropped calls and
  panic backpressure: ignored `try_call` results,
  queue overflow asserts, unchecked indexing and
  token underflow (`dtlb_probe.rs:332-616`).
- M18 [timing, High] DTLBProbe as HW about 18-30 FO4:
  128-entry array multi-write, 128-wide popcount,
  shift queues (`dtlb_probe.rs:300-627`).

## Medium findings

- M19 [contradiction, Medium] Duplicate-miss
  coalescing absent; duplicates race AD CAS and fill
  duplicate entries. B4.
- M20 [contradiction, Medium] L1 fill overlap eviction
  absent; first-match lookup lets stale entry shadow
  good one. B4.
- M21 [contradiction, Medium] Walk cache written at
  index 0, never read (`mmu.rs:1152-63`). Dead CAM. A4.
- M22 [contradiction, Medium] Fence sweep covers D/I
  L1 only, drain waits all walkers; every serialize
  emits all-scope SFENCE, address and ASID scope lost,
  HFENCE has no producer. Sweep about 12-18 FO4 in
  one cycle; rare case wants multi-cycle FSM.
- M23 [timing, Medium] True LRU: 64-bit timestamps,
  64-wide min-tree victim about 24-36 FO4 on fill
  path. PLRU or precomputed victim; rare-case rule.
- M24 [interface, Medium] Bandwidth incoherence: LSQ
  presents 7 DTLB lanes, MMU accepts 1 D + 1 I per
  cycle, returns 1+1. Hit throughput caps below load
  ports. Interface ruling, not blind widening.
- M25 [timing, Medium] Same-cycle multi-walker
  completion: up to 4 fills serially in one stage;
  PyMTL3 plans victims from snapshot and overwrites.
  Park and serialize 1 completion per cycle.
- M26 [contradiction, Medium] Standalone ITLB
  superpages fill exact 4K subpage only; no fill
  dedup or miss coalescing, stale duplicate can win.
- M27 [interface, Medium] Standalone ITLB memory read
  is combinational, no handshake or stall; single
  pending slot head-of-line blocks hits.
- M28 [contradiction, Medium] DTLBProbe context latched
  at service not acceptance; L1 response attributed by
  tag not oldest outstanding; duplicate response
  unguarded.
- M29 [parameter, Medium] Geometry gaps: DTLB ports 5
  vs spec census 7; composed MMU 16-entry vs default
  64; parameter parity folded into A4/B11.
- M30 [contradiction, Medium] TLBI controller latent
  bugs: stale sync completes next barrier, request
  during flight lost, same-cycle request cleared.

## Low findings

- M31 [parameter, Low] Hardcoded widths and latency,
  modulo datapaths, weak construction asserts.
- M32 [code-ahead, Low] Dead state: PBMT classify
  unreachable, walk-cache global never set, whole-state
  delta copy each tick, headers claim unimplemented
  features. Sv48 mode silently identity-translates.
- M33 [contradiction, Low] No Sv39 canonical VA check
  either side; needs stated upstream contract.
- M34 [code-ahead, Low] Test gap: MMU 2 tests vs
  PyMTL3 106; no end-to-end SFENCE test; standalone
  ITLB and DTLBProbe tests guard uncomposed blocks.

## Parity verified

Identity and bare regime, D hit perm with SUM/MXR and
A/D-as-miss, I hit perm return, Sv39 PTE parse modulo
M8, fault code families, PL2 stall-not-drop at issue,
AD CAS bounded retry, round-robin grant, split miss
queues, fence generation stamping, memory type
classify on hit and walk. I-side flush ordering via
ICache accept gating is sound.

## Proposed queue

A: M3/M4/M5/M21 scope (A4), M13/M14 TLBI (A3),
M11/M24 hit staging and bandwidth ruling.
B: rest, with M1/M2/M9/M19/M20 in B4 batch.
M6/M7 one-line tag fixes ride B4. M12 fence gating
is required for local SFENCE correctness today.
