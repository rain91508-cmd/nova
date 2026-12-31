---
kind: audit
date: 2026-12-30
topic: dcache-b3-closure
queue-id: B3
blocks: [L1DCache, PL2]
supersedes: []
---

# DCache B3 closure audit

Baseline 3597dac, latest main at audit time. Read-only census of
spec, code and UVM. No DUT fix, no item closes, no commit.

## Verdict

B3 is not closable. Mechanism integration is essentially complete:
no spec subsection is wholly absent. Closure still fails on named
residue, neighbour-spec reconciliation rows L1D-1, L1D-2 and
PL2-1 to PL2-6 (all open), and the plan L1 step: a strict
clause-level coverage re-audit plus queue reconciliation.

## Spec census

Delta method from the V5 re-audit at 5350cac (79 subsections,
8 covered / 69 partial / 2 unmatched), reclassified against the
V5 fixes, snoop and speculative integration, CHI/DVM/shared/hint,
TXREQ and CleanUnique, demand wire, FO4 stage splits, and the
DVM/PreferUnique/link/NC-endpoint landing. A subsection counts
covered only when the mechanism is integrated in the composed
design with named test evidence and no known residue touches it.

| Block | Covered | Partial | Unmatched |
|---|---|---|---|
| L1DCache (46) | 27 | 19 | 0 |
| PL2 (33) | 13 | 20 | 0 |
| Total (79) | 40 | 39 | 0 |

Both V5 unmatched clauses moved: the L1D snoop port is covered;
the PL2 schedule is partial (FO4 splits landed, absolute
C9/C10-C11 edges are not the legacy datapath). This is a
mechanism-plus-evidence census, not the strict L1 census: the V5
verification-integrity gaps were never re-audited, so a strict
recount would put covered lower.

Partial subsections: L1D 0.2, 0.3, 1.5-1.11, 2.1, 2.5, 2.7,
3.2, 3.3, 3.5, 3.8, 6.1, 6.2, 7.1. PL2 0, 1.2, 1.5, 2.1, 2.2,
2.3, 3.1, 3.3, 3.4, 3.8, 3.10, 4.1, 4.2, 5.1, 5.2, 6.2, 6.3,
6.4, 7.1, 7.2.

## Original B3 items

Definitions in the 2026-12-26 parity consolidation record.

| Item | Verdict | Residue |
|---|---|---|
| H21 probe leg drop | Superseded in spec, open in legacy trio | Intake is ready-gated on registered FIFO count only; drain still consumes a leg whose push finds no room, track entry leaks, unmatched tag ignored. Closes by legacy removal at cutover or a held-leg fix |
| l1d F5 pop credit | Superseded | At most one cycle intake stall versus the source; no current-spec violation |
| l1d F6 ack depth | Closed | Ack queue depth 2 |
| l1d F8 second MSHR | Closed | Waiter-full late-conflict gate on load, store, service and prefetch allocators |
| l1d F10 cbo.zero NC | Closed | Zero data and beat on the ordered NC path, exact span by spec |
| l1d F11 fresher overlay | Superseded, now required | Spec rank table mandates the fresher value |
| l1d F12 token cursor | Open, narrowed | First-free allocation, same-ready tie-break is slot order, no rotating tie-break or unified return age |
| l1d F13 construct checks | Closed under current spec | Geometry, capacity and width checks with rejection probes |
| l1d F14/F15 asserts | Open, held in B7 | Assert counts rose (L1D 15, PL2 14) but no ledger recovery or re-derived row; split unverifiable |
| l1d F16 peek APIs | Closed | Fresh-overlay peek on both caches; PL2 name differs from spec text, no alias |

The queue B3 cell is stale as a current list: the blanket
F-items phrase overstates (only H21-legacy, F12, F14, F15
remain), and it omits barrier/tid carriage and the legacy
shared response storage below. Earlier in-cell residues are
history closed by later segments of the same cell.

## Code residue

- PermUpdate for an absent line is ignored, not joined; also
  dropped when the shared-ops cap is full. Demand-wire fill
  install carries returned state, so this bites only the
  generic path.
- Warm shutdown: spec PL2 6.4 wants stop offers, drain, clean
  dirty, withdraw copies, then link deactivation. Only the
  link handshake exists; no dirty-clean/withdraw sequencer.
- Uncached order: accept sequence is the PL2-local proxy;
  hart/order position is not on the L1D port, order-cut
  completion stays sunk in composition, fair rotation across
  harts absent.
- pl2_chi data side: sector-RAM datapath, waiter merging,
  reserved-way generations, copyback/refill buffers. The
  integrated PL2 is the legacy set structure; no cluster,
  bank, subbank or sector mapping; speculative grant
  contention is set granularity.
- Identity carriage: tid absent on legacy/independent and PL2
  load/store ports; barrier not carried on the ordered store
  request. The paired path carries tid.
- Legacy forms beside target forms: probe trio and independent
  PA read until cutover; combined paired plus legacy response
  width is not yet the single spec port; standalone PL2 keeps
  the legacy memory request and auto-grant sink.
- Arbitration and timing: PL2 aging unwired in integrated
  arbitration; NC/MSHR return-age unification open; L1D fill
  deferral bound absent; not every RAM access is 1RW
  arbitrated; FO4 figures are analytic estimates.
- Platform binding: composed TX flits end at a counting sink;
  CHI profile widths are constants to re-bind; wire transaction
  table 16 slots versus spec 128; one-entry demand stash
  head-of-line blocks in the named rare case.
- Config over-restriction: L1D associativity, Sbuffer depth
  and response depth caps reject configurations the spec
  permits.

## UVM census

256 core cache tests in 26 files (dcache 163, l1d 36, pl2 57),
plus 20 adjacent; zero ignored in cache scope; last full suite
970 pass, 2 pre-existing non-cache failures, 1 ignored.

Genuine closure models: l1d_uvm op 38 bins with crosses and
transitions, pl2_uvm op 42 with NCross and transitions,
l1d_paired_uvm outcome/prediction/transitions, pl2_service_uvm
op 39, lsq hint outcome and transitions. Fragmented elsewhere:
per-scenario bin sets and counter-only files with no unhit
closure. One pl2_chi flit closure is tautological (re-samples
every bin before asserting) and its snoop cross is printed, not
asserted. Test headers and the V5 record are stale: they still
describe paired, snoop and CHI as absent and spec probes as red.

Gaps: no composed concurrent random (random is standalone
only); hart/order identity carriage as above; no random
contention or fairness check, aging tests assert the constant
not starvation behaviour; neighbour legs partly fake or sunk
(order-cut sink, PermUpdate join, warm-shutdown ordering).

## Closure path

Small mechanism set: PermUpdate join or descope ruling,
warm-shutdown sequencer, LSQ hart/order seam with order-cut
consumer, H21 drain-side leg retention or legacy removal,
tid/barrier carriage at cutover, rotating tie-break. The
structural set (cluster/bank/sector RAM, waiter merging,
reserved-way generations, absolute schedule) likely needs a
descope ruling if B3 closes on the legacy structure. Either
way closure needs the L1 step: strict clause-level coverage
re-audit including verification integrity, neighbour rows
reconciled, and the queue B3 cell rewritten to the residue
above. B3 stays open.
