---
kind: audit
date: 2026-12-30
topic: dcache-l1-strict-census
queue-id: B3
blocks: [L1DCache, PL2]
supersedes: []
---

# DCache L1 strict census and neighbour reconciliation

Baseline 815055c, latest main at audit time. Plan step L1:
strict clause-level coverage re-audit including verification
integrity, neighbour rows reconciled, queue B3 rewritten.
No DUT fix, no item closes, no commit.

## Verdict

B3 is not closable. Mechanism integration is essentially
complete, but strict closure fails: the paired VIPT front end
never fires in composition, composed geometry and resources
are far below spec defaults, structural clauses are emulated,
and direct composed evidence is thin.

## Strict census

Covered means integrated in the composed design, direct
observable evidence at a real boundary, and no known residue.
Standalone-only, sink or auto-grant, self-labelled bins,
counter-only and tautological evidence downgrade to partial.
Counting differs from the earlier 79-subsection census: every
numbered subsection counts, including parameter sections.

| Block | Covered | Partial | Not integrated |
|---|---|---|---|
| L1DCache (47) | 8 | 39 | 0 |
| PL2 (35, 645 clauses) | 0 | 33 | 2 |
| Total (82) | 8 | 72 | 2 |

L1D covered: 1.7 store resp, 1.10 PL2 store req, 1.11 PL2
store resp, 1.12 refill push, 1.13 CacheCtrl cmd, 1.14 ack,
1.17 sbuf_empty, 3.2 store acceptance. Every other L1D
subsection is partial. PL2 sections 7.1 geometry and 7.2
resources are not integrated at spec default; all other PL2
subsections are partial.

## Headline residue

1. Paired path dead in composition. The LSQ Parent direct
   DTLB request stays bound to a never-ready sink, so joint
   acceptance never fires. Sections 1.1, 1.3, continuation,
   2.4, 2.9, 3.3 and 4.2 have standalone evidence only. The
   parent also forces use_bank_map false on prologues.
2. Composed geometry below spec. L1D composes 16 sets by 4
   ways (4 KiB) against 64 by 8 (32 KiB). PL2 composes
   32 sets by 4 ways (8 KiB), 8 entries, 2 NC slots against
   1 MiB, 128 entries, 16 NC slots. Default evidence is
   arithmetic and constant asserts, which are tautological.
3. Legacy forms retained. The probe trio contradicts the
   no-probe-port clause; independent PA read and combined
   response width remain until cutover. H21 machinery serves
   only the legacy trio.
4. Snoop departure notice missing. L1D queues the snoop ack
   with exact departed but emits no evict_notify, so the ack
   cannot wait for CacheCtrl notice acceptance.
5. Structural emulation. L1D tag replicas, maintenance
   replica, RAM banks, staged-fill slot and sector
   publication are register arrays, claim masks and
   same-cycle phases. PL2 one-port-per-RAM is a scheduler
   ledger; transaction phases are collapsed; predictor index
   folds flat before slicing.
6. CHI residue. No address space in the line key or request
   flit. MakeUnique, Evict and maintenance CMOs are
   encode-only, never issued. No critical-data bypass or
   early-sector delivery. Platform binding is a counting
   sink; wire table 16 slots against spec 128.
7. Identity and order gaps. Paired PL2 demands carry order
   zero; order positions exist only for tid below 4;
   independent load response lacks retry; store order is
   synthesized at drain; PL2 load-response intake is width
   one against R.
8. Extra-spec mechanisms. Host patch mutation, recent-drain
   post-acceptance overlay, extra prefetch feedback events,
   peek name and return-form differences, config caps that
   reject spec-legal configurations.

## Verification integrity

325 cache tests in 34 files, zero ignored in cache scope;
last full suite 1115 pass, 1 pre-existing failure, 1 ignored.
Only seven named composed tests cover the PL2 clause set;
most evidence is small-geometry standalone, often on the
legacy memory seam or auto-grant sink.

Downgrades applied: self-labelled outcome, prediction and
op bins; counter-only sector, scheduler, PreferUnique and
prefetch evidence; tautological geometry arithmetic,
predictor pure-versus-pure equivalence and flit round-trips;
characterisation latencies pinned as if deadlines; stale
test and code headers claiming paired, snoop and CHI absent.
No composed concurrent random exists. Random contention,
fairness and aging starvation behaviour are unproven.

## Neighbour reconciliation

No row closes as written. All eight narrow to exact residue;
queue rows are rewritten to this residue. A5 and A6 are
ruled; stale queue text saying they remain open is removed.

| Row | Residue |
|---|---|
| L1D-1 | Composed direct DTLB fixed-slot lane replacing the never-ready sink; MMU paired contract text; LSQ, Parent, LoadUnit and injection spec conformance; echo and wakeup tables in paired form |
| L1D-2 | CacheCtrl spec absent; MMU and bridge spec conformance; 1RW completeness; PL2 aging in integrated arbitration; fill deferral bound; analytic FO4; legacy forms until cutover |
| PL2-1 | Composed C1 offer and C3 resolve evidence after L1D-1; absolute C9 and C10-C11 edges; neighbour return-hint and keep-cancel tables; vector lead check |
| PL2-2 | ICache neighbour naming; LSQ release text; CacheCtrl, RAR and StoreUnit conformance; composed concurrent random for snoop progress |
| PL2-3 | MMU refused A/D and D-bit authority contract text and seam acceptance; I/D prefetcher engine generating targets and hints |
| PL2-4 | Order positions for tid 4 and above and paired demand; PMA classification; neighbour order-position text; async-fault IRQ platform integration |
| PL2-5 | Platform CHI binding replacing counting sink; profile widths; 128-slot wire table; demand-stash head-of-line; config caps; parity-fixture acceptance evidence |
| PL2-6 | Synthesis FO4 evidence; spec-geometry-sized scheduler arrays; hint-behind-hint service re-arbitration; fanout, CAM, return-route and buffer-pressure measurement |

## Closure path

The single gating item for L1D-1 and PL2-1 composed evidence
is the MMU direct-DTLB lane. PL2-5 gates on platform CHI
binding. B3 closure also needs composed spec geometry and
resources or a descope ruling, legacy-form removal at
cutover, snoop departure notice, composed concurrent random,
and neighbour-spec text. B3 stays open.
