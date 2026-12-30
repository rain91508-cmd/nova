---
kind: landing
date: 2026-12-29
topic: l1d-pl2-uvm-verification
queue-id: L1D-1
blocks: [LsqV2ParentCL, LoadUnitCL, LsqV2CoreBridgeCL, O3Cpu]
supersedes: []
---

# Nova DCache spec slice A: scalar Parent/LoadUnit cutover, wakeup correction, PSQ query wiring

Uncommitted slice on detached origin/main 83e865d (includes
fd50ef8 I2-I6 + neighbour wiring), in the shared worktree with
parallel CHI/PTE/freshness slices. Nothing committed or pushed.

Rulings applied: Q1(a) scalar loads route through
Parent/LoadUnit; Q2(a) B63 DTLBProbe retire supersedes the
ADR-0005 DTLBProbe ownership, so the paired continuation stays
the direct-DTLB PA broadcast form and DTLBProbe remains only
the refusal/ordered fallback until B63 lands. Judgment calls
below are semi-auto-ruled under the hw-dev class rules
(interface fields from spec payloads, rare-case cost,
bandwidth coherence); the direct-lane blocker is named, not
papered over.

## Scalar cutover (composed)

`LsqV2CoreBridgeCL` now routes eligible scalar loads through
Parent/LoadUnit instead of the legacy adapter translate/PA
path: at `execute_load`, a non-LR/AMO/acquire, single-line,
1-8 B scalar load with no older undrained legacy-SQ store and
no vector-store PA in flight is inserted into Parent and
executed on LoadUnit. Completion returns on
`ext_scalar_resp` (previously sunk) and completes the adapter
LQ entry through the same resp/`fu_real_complete`/`sb_set_reg`
path as legacy loads; commit-load and squash mirroring now
include scalar-routed entries. Ineligible loads (LR/AMO,
acquire, line-crossing, older undrained store, Parent insert
refusal) keep the legacy path as the named fallback: scalar
stores remain on the legacy SQ in this slice, so a routed
load must not need legacy forwarding or RAW replay. Removing
the fallback needs the scalar store/PSQ cutover plus RAW/RAR
query wiring, which are not in this slice.

`O3Cpu` binds the Parent paired prologue/continuation to the
L1D paired ports and routes L1D paired status/echo to the
Parent router instead of the bridge sink. Joint acceptance
still refuses in composition because `ext_direct_dtlb_req`
remains bound to the never-ready sink: the fixed direct DTLB
lane with per-request translation context and a C1 guarantee
is MMU-slice work (B63). Until it lands, composed scalar
loads take the Parent DTLBProbe fallback; no prologue, status
or echo obligation is created by a refusal.

## PSQ forward query through Parent

Parent now owns the W3 query bundle: it peeks each LoadUnit
s2 latch (`peek_s2_fwd_query`), issues one
`PsqForwardQueryReq` bundle per cycle, reads the registered
responses next cycle and delivers them to LoadUnit s3. The
LoadUnit fate gate parks s3 while a query response is owed,
so a data echo cannot complete a load before the PSQ has
ruled on older stores (PSQ section 3.3 order). LR/AMO passes
do not query (section 3.9: no forwarded-data completion).
Park-loop re-query is not implemented: an incomplete/data-
invalid outcome replays and the reissue pass queries again.
Scalar STD data now also reaches PSQ: Parent stashes STD
data / STA placement (whichever lands first) and emits the
CFLOW `write_data` placed by the STA bank map; previously
only vector STD wrote PSQ data, so a scalar store could
never be forwarded from.

## Wakeup correction from data_on_time

Parent emits `ParentWakeupOut` on `ext_wakeup`: blind
`WAKE_EARLY` pop 2 cycles after joint issue
(`L1_HIT_LAT - ISS_LAT`, fast data at C4, `ISS_LAT = 2`),
`WAKE_NACK` when the C3 status does not promise on-time data
(or the pass replays) after the pop, cancellation with no
signal when the status lands before the pop, and
compensating `WAKE_REAL` for a dropped pass. Completion
settles through `ext_scalar_resp`. The composed bridge routes
early/NACK/real to IQ `fu_early_complete`/`fu_nack`/
`fu_real_complete`. Split-load per-uop dedupe (LoadUnit 3.8)
is not implemented: line-crossing loads are not paired
candidates in this slice.

## Verification

New directed test `wakeup_correction_and_psq_query_wiring`
in `tests/lsqv2_paired_neighbour.rs`: recovery hit and miss
produce early+NACK, fast hit produces early only, and the
three paired passes issue exactly three PSQ queries through
Parent with three delivered responses; status/echo
scoreboards stay exactly-once. The directed closure case 8 now uses a real scalar store
resident in PSQ (no testbench forward injection; Parent is
the sole `deliver_fwd_resp` calling action) and the forward
data wins over the delayed echo exactly once.
Targeted suites (own target dir, shared tree):
`lsqv2_paired_neighbour` 2/2, `lsqv2_integration` 4/4,
`lsqv2_pipelines` 3/3, `lsqv2_store_vec` 3/3,
`lsqv2_queues` 6/6. Composed suites: `o3_cpu` 3/3,
`o3_core` 3/3, `o3_core_bare_metal_tb` 1/1,
`o3_core_cachehier_tb` 4/4, `neighbour_wiring` 8/8,
`l1d_paired_uvm` 1/1. Full suite not run; earlier runs in
this session were blocked by parallel-slice breakage
(PL2/CHI/prefetch elaboration), named in the session report,
not by this slice.

## Residue

- Direct DTLB lane/context/C1 guarantee (B63, MMU slice):
  composed paired acceptance refuses until it lands; the
  L1D/Parent binding and wakeup plumbing are in place.
- Scalar store cutover to StoreUnit/PSQ, RAW/RAR query
  wiring through Parent, and removal of the legacy scalar
  fallback (older-store, LR/AMO, acquire, line-crossing).
- `sq_snap` domain: routed loads snapshot the VSQ enqueue
  shadow; the legacy-SQ gate above covers scalar stores.
  A unified snapshot is owed with the store cutover.
- Split-load wakeup dedupe and park-loop PSQ re-query.
- L1D-1 stays open: spec neighbour tables (echo/wakeup)
  reconciliation is still owed.
