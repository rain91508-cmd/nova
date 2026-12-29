---
kind: adjudication
date: 2026-12-29
topic: mmu-tlb-audit
queue-id: A3,A4,B4,B59-B64
blocks: [MMU, ITLB, DTLBProbe, TlbiController]
supersedes: []
---

# MMU and TLB audit rulings

Semi-auto grill with HW block diagram, 2026-12-29, over
`audit_2026-12-29-mmu-tlb-hw-and-functional.md` (34 findings).
Rulings recorded only. No code, spec, or test landing here.
Implementation queues as B59 to B64 plus the B4 MMU batch.
Each item names its ruling source: `human-ruled` by the
owner, or `semi-auto-ruled` by a named class rule. A later
human ruling on the same item supersedes.

## Human-ruled

- A4 (M3, M4) `human-ruled`: two-stage walk is in scope
  now. Nested G walk with permission fold; guest requests
  do not walk HS tables. Q30(a) fault taxonomy is produced,
  not always zero.
- A3 (M13, M14) `human-ruled`: external TLBI is in scope
  now. The controller is instantiated and driven, squash
  trigger and sync aggregation exist, and the LSQ stub
  false sync is removed.
- M11 `human-ruled`: hit-path timing by techniques 1 to 4
  together, same cycle, no merge-point deferral:
  1. parallelize compare paths (CAM tag, ASID/VMID, and
     permission inputs compare in parallel; only hit select
     and PA mux serialize);
  2. pre-decode permissions at fill (per-privilege allow
     bits stored; hit path is one mux, not the
     R/W/X/U/SUM/MXR tree);
  3. set-associative banked TLB (index by VPN low bits,
     compare ways only, with a bank conflict rule);
  4. last-page fast path (one compare for same-page
     accesses, invalidated on fence and context change).
  Estimate at ruling: same-page about 4 to 6 FO4, banked
  hit about 8 to 12 FO4, inside the High tier.
- M24 `human-ruled`: TLB hit bandwidth matches the lane
  bandwidth presented (7 DTLB lanes are common case);
  the miss path to the L2 TLB and walker in the MMU runs
  at lower bandwidth with coalescing. Hit throughput does
  not cap below the load ports.
- M24 L2 TLB form human-ruled (amended 2026-12-29):
  L2 TLB requests per cycle is a parameter, range 1 to 7,
  default 2. The L2 TLB is multi-bank to support it; bank
  number is also a parameter. Bank conflict queues and
  retries; no request drops to the walker on conflict.
- Walker count human-ruled (amended 2026-12-29): number
  of walkers is a parameter, range 1 to 8, default 4.
  Implementation queues under B59 and B61.
- Walk cache human-ruled (amended 2026-12-29): the walk
  cache is implemented, per page-table level, not deleted
  as dead state. Capacity per level is a parameter,
  default 32 entries per level. Lookup bandwidth is a
  parameter, default 1 lookup per cycle, shared by the
  walkers on the miss path. This supersedes the M21
  semi-auto disposition below. Implementation queues
  under B59.
- M8 `human-ruled`: fix both sides. The walk leaf checks
  R/W/X against the command before setting D or answering
  success; a store to an R-only page faults. The PyMTL3
  golden is wrong here and is noted as a golden defect,
  not matched.
- M12 `human-ruled`: fence gates hits and epoch-kills
  queued stale work. No hit, queued response, or miss
  grant from before the fence delivers after the sweep
  with stale context.
- DTLBProbe retirement human-ruled (amended 2026-12-29):
  DTLBProbe retires. The LSQ connects directly to the
  DTLB; no probe block stands between them. This
  supersedes the M16, M18, and M28 semi-auto dispositions
  below for DTLBProbe. Implementation queues under B63.

## Semi-auto-ruled bulk

Class rules (hw-dev grill skill): interface — width by
actual used value range, field existence by actual usage,
encoding by critical path or align with code; parameter —
remove unused, deduplicate and defaults align with code;
contradiction — spec stands unless correctness-free;
code/spec-ahead — usage decides; timing — hw-design
guidelines (FO4 tier, rare-case cost, bandwidth coherence).

- Contradiction, spec stands: M1 accepted requests hold
  under backpressure, never silently drop on a full ring
  or miss queue. M2 walk completion parks one result per
  walker, never drops. M6 I-side fill carries the live
  ASID. M7 single-stage fill carries no VMID and does not
  read as combined. M9 `wait_ad` sets only with a CAS in
  flight; not-ready retries. M15 standalone ITLB checks
  bare, M-mode, and privilege before a hit and stores the
  U bit, if the block is kept. M19 duplicate misses
  coalesce. M20 fill dedups overlap so no stale entry
  shadows a good one. M22 fence scope (address, ASID,
  HFENCE producer) is preserved, not widened to all-scope.
  M26 superpage fill and dedup/coalescing match the
  composed contract. M28 DTLBProbe disposition is superseded by the
  human-ruled DTLBProbe retirement above. M30 TLBI controller sync, in-flight
  request, and same-cycle request bugs fix to the spec
  sync condition. M33 canonical VA is a stated producer
  contract with assertion, no silent pass.
- Interface, existence and width by usage: M10 PL2/AD
  responses are claimable or backpressured, never dropped
  unclaimable. M17 no ignored `try_call` results and no
  panic backpressure; protocol violations assert. M27
  standalone ITLB memory read carries a handshake and
  stall; hits do not head-of-line block behind one
  pending slot.
- Code/spec-ahead, usage decides: M5 no write-only L2 TLB
  state stands — the read path is wired where the ruled
  miss design uses it, else the state is deleted. M16 DTLBProbe disposition is superseded by the
  human-ruled DTLBProbe retirement above. M21 walk cache disposition is superseded by the
  human-ruled walk cache above; no dead CAM. M32 dead PBMT classify, headers,
  and whole-state copy are deleted; Sv48 refuses or
  asserts, never silently identity-translates. M34 tests
  cover composed geometry and end-to-end SFENCE; tests
  guarding deleted blocks go with them.
- Parameter, remove unused and align with code: M29
  geometry and port counts align with the spec census and
  source defaults (with B11). M31 hardcoded widths and
  modulo datapaths take derived widths by value range;
  construction asserts refuse bad geometry.
- Timing, hw-design guidelines: M18 DTLBProbe cost is moot under the human-ruled
  DTLBProbe retirement above. M22 fence sweep is a multi-cycle FSM
  (rare case). M23 victim is PLRU or precomputed, not a
  64-wide true-LRU min-tree on the fill path. M25 walker
  completions park and serialize one per cycle.

## Queue

A3 and A4 are ruled; their implementation, with the
semi-auto bulk, queues as B59 (two-stage and taxonomy),
B60 (external TLBI), B61 (hit timing and bandwidth),
B62 (MMU correctness), B63 (standalone ITLB and
DTLBProbe retirement with direct DTLB connection),
and B64 (parameter, dead state, tests).
M1, M2, M9, M19, and M20 also ride the existing B4 MMU
batch. No item closes here; closure needs its landing
record.
