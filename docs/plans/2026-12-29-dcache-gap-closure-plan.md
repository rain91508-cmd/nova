# DCache gap-closure plan (L1DCache + PL2)

Basis: UVM coverage audit 2026-12-29 — 1/81 spec clauses covered,
55 partial, 25 unmatched. Specs: `docs/spec/block/L1DCache_Block_Spec.md`,
`docs/spec/block/PL2_Block_Spec.md`. ADR: 0005 paired load,
0006 PL2 load resolution, 0007 PL2 inclusive RN-F, 0008 PL2
uncached order. Verification record:
`docs/records/verification_2026-12-29-l1d-pl2-uvm.md`.
Workflow: hw-dev impl-flow — slices, TDD at seams, verify
(impl-verify + uvm-verify), review, land. Spec is truth;
divergence classified before fixing.

## Slice graph

| Slice | Kind | Scope | Blockers | Parallel with |
|---|---|---|---|---|
| V1 | verification | Coverage semantics: transition bins, orthogonal crosses (access x class x outcome), monitor-observed sampling, spec-probe bins, access/class closure report | none | V2, V3 |
| V2 | verification | Random breadth: evicting pool, concurrent ops, fault injection, unaligned, excl/NC/ZERO/probe in random, sink stalls all ports | none | V1, V3 |
| V3 | verification | Reset + config rejection + default geometry smoke; exactly-once counters; payload stability under stall | none | V1, V2 |
| I1 | implementation | Ordered-store fields + exok (F4), excl monitor verdict (F6) | ADR-0005/0008 seam ruling | V1-V3 |
| I2 | implementation | Paired VA/PA load, tid/cflow key, status slot, way prediction, C0-C4 schedule | LSQ cutover unpark, Q2 DTLBProbe ruling | — |
| I3 | implementation | PL2 speculative lookup/resolve, predictor, C1-C11 schedule | I2 interface | — |
| I4 | implementation | Inclusive presence, back-invalidation, snoop, external invalidation, DVM | CHI profile + platform map ruling | I3 partial |
| I5 | implementation | ICache/MMU/prefetch service, PTE walk + A/D CAS | MMU B59-B64 frontier | I4 |
| I6 | implementation | NC concurrency/order/fences, endpoint domains | ADR-0008, platform map | I4 |
| V4 | verification | UVM env extension per I-slice: agents, scoreboards, coverage for paired/snoop/inclusive/NC-order; ADR acceptance evidence | each I-slice | — |
| V5 | verification | Timing/backpressure/arbitration cycle checks, MaxDeferrals, aging | I2, I3 | V4 |
| L1 | landing | Coverage re-audit vs spec, closure claim only at clause level, queue reconciliation | V1-V5, I1-I6 or descoped by ruling | — |

## Order

Frontier now: V1, V2, V3 in parallel (same test files —
serialize edits per file, L1D and PL2 streams parallel).
I1 next on ruling. I2-I6 gated on cutover unpark and
rulings below; each I-slice lands with its V4 extension
in the same slice — no implementation without its check.

## Stop gates (ask owner, do not code past)

- Spec functionally incorrect, or check/fix mandates large
  HW cost spec does not require.
- Q2: DTLBProbe retire (B63) vs ADR-0005 rework ownership.
- CHI profile binding: TxnID/NodeID/DBID/width/DVM/stash.
- Platform map: snoopability, NC order domains, excl support.
- A5 freshness / A6 phasing ruling or deferral boundary.
- Production geometry (1MiB, banks, 128 txn) vs reduced first.
- Destructive INVAL permission field; PTE CAS vs snoop
  atomicity; NC max transfer vs slot; async_fault codes.

## Records and queue

- Each slice: landing record with ruling source
  (human-ruled vs semi-auto-ruled + deciding rule),
  clause map delta, regression reconciled with exact
  configuration named.
- Queue: new items per slice appended to `docs/queue.md`
  on owner word; B3 stays open until L1. Progress state
  lives in queue, not chat.
- Plan-versus-actual reconciliation at L1: every slice
  maps to a landing record or explicit descope ruling.
- Nothing committed, pushed, or run long without owner word.
