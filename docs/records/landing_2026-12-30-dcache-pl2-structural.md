---
kind: landing
date: 2026-12-30
topic: dcache-pl2-structural
queue-id: B3
blocks: [PL2CacheCL, O3Cpu]
supersedes: []
---

# DCache PL2 structural slices: sector RAMs, waiter reserve, reserved-way generation, grant scheduling

Baseline: the four slices were built on `b35c47a`; on
integration `origin/main` had moved 7 commits to
`e9fc313` (LSQv2 docs/code, no PL2 overlap), so the
target worktree fast-forwarded to `e9fc313` and the
slices integrated on that base in the order sector,
waiter, resvgen, sched. B3 stays open; the structural
residue narrows to the items at the end. No item
closes.

## Mechanism

- Sector organization (spec 2.1/7.1): `PL2CacheCL`
  gains geometry parameters `NUM_CLUSTERS` (C, default
  2), `NUM_BANKS` (K, 4), `SETS_PER_BANK` (D, 256),
  `NUM_SUBBANKS` (U, 2) and `TAG_ROWS` (128), refused
  at construct unless `NUM_SETS = C*K*D`,
  `D = U*TAG_ROWS` and every factor is a power of two.
  Tag/metadata RAMs are
  `[cluster][bank][subbank][tag row][way]`; data is
  one RAM per way and 16 B sector,
  `[cluster][bank][set][way][sector]`. The flat set
  index keeps its legacy value
  (`cluster + C*(bank + K*set)`), so tags, MSHR/delta
  indices and timing are unchanged. Mapped/scalar hit
  capture and masked merge enable only the selected
  sectors; full-line reads/writes enable every sector.
  Enables are counted in the debug probe counters
  `state_sector_rd_en` / `state_sector_wr_en`, and host
  peeks (`peek_way_*`) slice flat indices into the
  same coordinates. Twenty-one existing test files
  and `o3_cpu.rs` carry the explicit geometry.
- Waiter merging and reserve admission (spec
  2.3/3.3/3.10/7.2): compatible same-line demand
  merges as waiters on the live transaction entry,
  incompatible demand is retained and rechecked, an
  exact replay adds no second waiter, and a full
  waiter list backpressures instead of allocating a
  second entry. Allocation is reserve-admitted
  (`pure::alloc_admitted`, flat-pool ratio kept):
  demand cannot consume `WriteReserve`, writes cannot
  consume `DemandReserve`, hints use only the shared
  remainder; merging needs no allocation and is never
  reserve-gated. Confirmed demand promotes a hint
  acquisition before the next fill arbitration.
- Reserved way and generations (spec 2.3/3.3): one
  `ReservedWay` record per physical way (owner,
  generation, bank/row/way) beside the tag row, a
  victim snapshot per MSHR, and a per-way dirty
  generation bumped by every dirtying merge, dirty
  install and A/D patch. Acquisition at fill issue
  (dry-run probe at selection, grant at issue) picks
  the resident way or the best-ranked unreserved way;
  demand may revoke an unpromoted prefetch
  reservation; a generation that would alias a live
  reference drains instead of issuing. Install
  rechecks owner, generation, victim key, permission
  and dirty generation; a defeated check seeks another
  way or refreshes under a new generation. Copyback
  records carry the snapshot's dirty generation,
  location, permission and release phase.
- Grant scheduling (spec 2.2/7.2): a per-cycle grant
  ledger arbitrates tag-subbank and way/sector data
  RAMs (same-line operations coalesce, a second
  writer conflicts), service ports per cluster (2,
  one write-capable), load-lane and cluster return
  budgets, with rank/aging (`PL2_AGE_LIMIT`) and
  rotating tie-breaks. A contested grant defers the
  operation one cycle; the L2 latency slack absorbs
  hit-stage deferrals before the ready edge.

## Integration resolutions

- Sector storage is the base: every flat
  `state_*[index][way]` access introduced by the
  waiter/resvgen/sched slices was rewritten to the
  sector cluster/bank/subbank/tag-row coordinates
  (42 two-index and 10 row accesses in resvgen, one
  in sched). The new per-way metadata
  (`state_resv`, `state_dirty_gen`) is permuted into
  the same coordinates as the tag row, with
  `peek_way_resv` / `peek_way_dirty_gen` host peeks;
  `PL2StepDelta` carries the geometry parameters for
  the permuted `next_resv` table.
- Reserved-way coordinates map to the sector
  organization: `bank = cluster*NUM_BANKS + bank_of`,
  `row = set_in_bank_of`, inverse by
  `pure::flat_index`. `PL2_BANKS = 8` remains the
  spec-geometry bank count.
- The sched ledger index bits are the sector fields:
  `sched_cluster`/`sched_bank` slice with
  `pure::cluster_of`/`bank_of` at the spec geometry
  (`PL2_CLUSTERS` x `PL2_BANKS_PER_CLUSTER` x
  `PL2_TAG_SUBBANKS_PER_BANK`), `sched_tag_ram` packs
  cluster/bank/subbank low-to-high (the low four
  index bits at the spec geometry, folding for
  geometries under 16 sets), and `sched_data_ram`
  bank identity is `cluster*K + bank`, the same bank
  numbering as the reserved-way record. The duplicate
  `PL2_SECTOR_BYTES` definition from sched was
  dropped; the sector definition is the base.
- The new waiter/resvgen/sched test DUTs carry
  explicit sector geometry (16 sets C2/K4/D2/U2/T1,
  8 sets C2/K4/D1/U1/T1, 64 sets C2/K4/D8/U2/T4);
  flat indices and address mapping are unchanged.
- Return-candidate selection keeps both mechanisms:
  sched cluster return budgets with the waiter
  `is_load` predicate (not the base `drain_mask == 0`).
- Interaction fix (waiter x sched): a service record
  merged into a live acquisition re-arbitrated every
  cycle and consumed both service ports of its
  cluster, starving a same-cluster hint until the
  fill installed; the hint then tagged the resident
  line instead of reporting the late sample. A merged
  waiter now holds no service port while the fill is
  outstanding (`merged_waiting`, set for hints behind
  demand and for ICache/MMU merged into any live
  acquisition, promoting a hint as before) and
  arbitrates again for its capture grant once the
  fill lands or the entry retires.
- Interaction checks: a reserved way is acquired
  before the fill issues and the install write grant
  (tag row + every sector of the reserved victim
  way) defers on contention without releasing the
  reservation; waiter replay dedup happens before
  waiter admission, and same-line tag/data grants
  coalesce in the ledger; sector read enables are
  counted only after the way/sector data grant is
  won (a lost grant defers the stage and counts no
  enable), while a coalesced same-line capture still
  counts its own enables in the probe counters.

## Verification

- New suites: `dcache_pl2_sector_uvm` 8/8,
  `dcache_pl2_waiter_uvm` 11/11,
  `dcache_pl2_resvgen_uvm` 12/12,
  `dcache_pl2_sched_uvm` 9/9.
- Targeted: every `dcache_*` and `pl2_*` suite
  (31 suites, including `dcache_v5_timing` 18/18 and
  `dcache_fo4_pl2` 8/8) green, 289 passed / 0 failed.
- Full `cargo test --locked`: the plain run stopped
  at a `bac_v2` FST `NotFound` flake (unrelated to
  PL2; passed on rerun); the `--no-fail-fast` rerun
  completed 106 suites with 1115 passed / 1 failed /
  1 ignored, the only failure the pre-existing
  `decode_differential`.
- `tools/run_gates.sh`: pass.

## Residue

B3 stays open. Structural residue narrowed: the
sched ledger and service-port arrays are sized for
the spec geometry (C2/K4/U2, 16 tag RAMs, 2 service
ports per cluster) and fold for smaller geometries;
a geometry with more clusters/banks/subbanks than
the spec organization would need the ledger resized.
A hint merged behind a hint acquisition still
re-arbitrates for a service port (only demand-merged
waiters are port-free). Remaining B3 residue is
otherwise as before: L1 strict census, neighbour
rows L1D-1/L1D-2/PL2-1 to PL2-6, F14/F15 in B7,
legacy forms until cutover.
