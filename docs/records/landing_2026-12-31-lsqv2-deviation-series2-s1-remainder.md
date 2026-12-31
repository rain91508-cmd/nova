---
kind: landing
date: 2026-12-31
topic: lsqv2-deviation-series2-s1-remainder
queue-id: DEV2-S1
blocks: [LSQv2_Block, LSQv2_LSQParentCL, LSQv2_PhysicalStoreQueue]
supersedes: []
---

# LSQv2 deviation series 2 — DEV2-S1 remainder landing

Branch `deviation/dev2-s1`, base `1a75556` (origin/main
merged; findings (2)/(5) identity half already landed on
main in `5f16aae`/`f2217f1`). This landing is
uncommitted. Rulings:
`adjudication_2026-12-31-lsqv2-deviation-series2-grill.md`,
semi-auto-ruled (spec stands; width by actual value
range), plan slice DEV2-S1 remainder only: zero-participation
release, ROB identity, ring keys. No spec clause proved
functionally wrong; the implementation aligned to spec and
no spec text changed. No queue row is removed: DEV2-S1
keeps the u64 `pos` retirement residue named below.

## Zero-participation release (PSQ §3.0, §3.8)

The W19 release set `sta_done = true`. It now sets
neither `sta_done` nor `link_head`/`link_tail`: the
whole reservation returns, `psLsElem` latches 0, and a
new per-meta `zero_part` latch records the declaration.
The latch is the §3.8 settled-test record that
distinguishes a declared zero-participation uop from a
pre-STA uop (both read `sta_done` false, empty link
list); `frontiers_read` treats it as settled, so it
holds no frontier fold, contributes no `stores_to_wb`,
and does not keep the SQ non-empty. The §1.2 facts keep
their `sta_done` conjunct: `cflow-resident` and
`raw_check_complete` read false. Consumers that keyed
on the old `sta_done = true` moved to settled semantics,
named as such: `is_chain_complete` is vacuously true
(0 of 0 cflows unarrived, so a later STD scatters over
the empty chain and never parks; park preview/commit
take the same arm), and the bridge queries are renamed
`is_sta_settled_ext` / `is_raw_settled_ext` (adapter
`v2_psq_sta_settled` / `v2_psq_raw_settled`) for replay
suppression and the store-response gate. A data-only
park resident from an STD that preceded coalesce frees
on the declaration edge; a late `write_addr` for a
declared zero-participation owner drops on the
`zero_part` guard, so no chain can form after the
release. The release asserts no STA arrival preceded it.

## ROB identity `ROBIdxW + 2` end to end (Block §0, §2)

The adapter synthesized the LSQ `rob_idx` as
`alloc_no & 0xFFFF` at the four insert sites and built
the subsystem at `rob_id_w = 16`. Identity is now the
ROB-published extended key: `pure::rob_extended_key`
packs the 2-bit `rob_gen` over the `rob_idx` field
(the core `RobTag` pack), `ROB_IDX_W = 10` /
`ROB_ID_W = 12` are stated in `config.rs` as the
configuration value Block §2 leaves to the core, and
`LsqV2Core::build` passes `ROB_ID_W`. `alloc_no`
never truncates into the identity. The one numeric
`rob_idx` compare in Parent (latched commit heads
against the squash boundary) now runs
`is_not_before`/`is_after` sign-of-subtraction at
`rob_id_w`; it inverted at any key wrap before.

## Ring keys: sound half landed, `pos` retirement boundary

Landed: `types::pure::is_before` is the Block §0
sign-of-subtraction form `MSB((a - b) mod 2^m)` exactly.
The counted-forward form it replaced disagreed at the
half-ring point, outside the safe span but not the spec
form. Verified already in place, unchanged:
`VSQIdW`/`LQIdW = ceil_log2(per-thread depth) + 2`
derived at subsystem build and inside VSQ/VLQ, age keys
projected from the allocation counters at insert, and
the LRQ `stale_block_ref_mask` liveness gate (a stale
`block_ref` resolves instead of comparing; `sq_snap`
operands stay exempt as frontier bounds).

Not landed, boundary named with evidence: retiring u64
`pos` from stored/routed state (J1) is too large to
land soundly in this slice. Census at `1a75556`: 325
`vsq_pos`/`lq_pos` references across 7 LSQ files, 77
u64/i64 `pos`/`_ptr`/`snap_pos`/`retire_pos` fields,
28 squash-snap range compares, 180 test references in 8
test files. Three structural reasons it is not a rename:
the VLQ slot is `pos mod 120`, not derivable from the
`LQIdW` key (Block §2: slot and key are independent
projections), so routed load identity needs slot+key
carriage; frontier state returns positions
(`retire_ready_pos`, `psq_cmt_ptr`, `retire_pos`
watermarks) whose consumers walk indexed pointers; and
the enqueue/dealloc counters in VLQ/VSQ/Parent/adapter
are the age-key source itself, so their ring form needs
the liveness window re-derived at every walk. Proposed
sub-slices, each red-first at the minimal tier
(`VSQIdW = LQIdW = 7`, wrap inside 128 allocations):
S1a squash-snap ring conversion (snap operands become
ring keys; StoreUnit gains a `vsq_id_w` construct
parameter), S1b identity equality `pos` to ring+slot
with liveness (PSQ meta/entry, Parent pending records,
LRQ/MergeBuffer load identity), S1c frontier/pointer
state (VLQ/VSQ counters, PSQ frontier returns, adapter
enqueue pointers, `retire_pos` watermarks).

## Verification

Red first: two new UVM scenarios in `tests/lsqv2_uvm.rs`
(module `dev2`) failed before the fix for the defect
reasons (zero-participation release set `sta_done`;
half-ring sign point) and pass after:
`dev2_psq_zero_participation_release_sets_neither_sta_done_nor_link_head`
(park-before-declaration frees, folds held only by the
pre-STA sibling, settled bridge queries, §1.2 facts
false) and `dev2_ring_key_sign_of_subtraction_wrap_boundary`
(wrap at width 9, half points at 9 and 12, ROB gen-wrap
key order). Targeted suites green (release, locked):
`lsqv2_uvm` 73/73, `lsqv2_foundations` 14/14,
`lsqv2_integration` 12/12, `lsqv2_store_vec` 6/6,
`lsqv2_pipelines` 3/3, `lsqv2_queues` 3/3,
`lsqv2_paired_neighbour` 3/3, `lsqv2_ledgers` 5/5,
`dcache_identity_order_uvm` 3/3 (adapter caller
rename), cachehier TB 8/8 (composed behaviour changed:
ROB identity and the zero-participation response gate).
Full suite and ACT4 stay CI-tier. Gates:
`tools/run_gates.sh` pass, INDEX regenerated.

## Judgment calls

- `zero_part` is one latch bit per PSQ meta, the
  declaration record for the §3.8 settled test; the
  alternative (deriving settled from reservation counters)
  aliases replay-freed metas.
- Bridge settled queries are renamed rather than widening
  `sta_done`/`raw_check_complete` semantics: the spec
  facts keep their conjuncts, the bridge names its own
  vacuity.
- `ROB_IDX_W = 10` is the core `RobTag` field width,
  not `IdxW(ROB_SIZE)`: the ROB publishes that pack, so
  the LSQ consumes the published form (Block §2).

## Files touched (merge-conflict note)

Parallel vse loop analysis runs read-only in another
worktree. This slice touches `src/cl/lsq_v2/psq.rs`,
`core_adapter.rs`, `parent.rs` (one compare),
`types.rs` (one predicate), `config.rs` (two
constants), `tests/lsqv2_uvm.rs`,
`tests/dcache_identity_order_uvm.rs` (caller rename
only), this record, and `docs/records/INDEX.md`
(regenerated). `parent.rs` and `core_adapter.rs` are
the likely conflict surfaces against vse work.
