---
kind: landing
date: 2026-12-31
topic: lsqv2-deviation-series2-s2-producers-frontier
queue-id: DEV2-S2
blocks: [LSQv2_Block, LSQv2_LSQParentCL, LSQv2_PhysicalStoreQueue, LSQv2_VirtualStoreQueue, LSQv2_LoadUnit]
supersedes: []
---

# LSQv2 deviation series 2 — DEV2-S2 producers + published frontier landing

Branch `deviation/dev2-s2`, base `fe0aa3f` (DEV2-S1
remainder). This landing is uncommitted. Rulings:
`adjudication_2026-12-31-lsqv2-deviation-series2-grill.md`
human-ruled Grill 1 (build the producers now, tie-off
rejected) and Grill 6 (published `visibility` is the
single frontier, no raw form); semi-auto B4/B5/B6 walk,
P5, Q1, Q10, S5 skip, S7 gate, A3 `sq_snap`. No spec
clause proved functionally wrong. Two spec sentences
contradicted the ruled bc count form and the dictionary
frontier entry described the pre-Grill-6 form; both
folded (below). No queue row exists for DEV2-S2 yet, so
none is removed.

## Composed producers (Grill 1)

- `resp_pending` W36/W37: PSQ emits a set event at drain
  beat accept (non-noop) and a clear event at the last
  outstanding response for the entry, over a new
  `out_resp_pending` caller; Parent forwards to VSQ
  `set_resp_pending`/`clear_resp_pending`. The event
  queue asserts on overflow, never overwrites.
- Trap/head grant (VSQ §3.2 #1b/#3): the retire walk is
  presented every cycle (grant must fire when commit is
  blocked or faulting) with `rob_head`, the oldest
  NSQ-parked `blocked_pos`, and `data_ready_pos` added
  to `VsqRetireWalkReq`. VSQ scans the retire prefix:
  marked entries skip, an unprocessed placeholder stops
  the scan, ready siblings (executed, no fault, not
  zero-participation, below `retire_ready_pos`) collect;
  the trap arm requires a faulting stopping sibling in a
  later chunk with the data condition met, the head arm
  a blocked sibling at or below the stop with the first
  sibling at the ROB head. Granted siblings take canWB
  through the same batch form `apply_grant` feeds and
  the retire pointer advances over the granted prefix.
  `apply_grant` itself stays as the callee form; the
  composed producer computes in the walk.
- `mark_dest_release_pending` W47: Parent callee forwards
  to VSQ; Parent publishes the NC SC held-dest list
  (`nc_sc_held_dests`, refreshed in the frontier poll
  from a new VSQ `held_dests` read); the adapter marks
  on a committing load/store whose dest overwrites a
  held SC dest from a younger alloc. Boundary: a
  non-memory (ALU) overwriter commit free-trigger in
  Commit is not wired; S7 owns the reader/push (W48).
- `excl_in_flight` W41: LoadUnit clears only on exok=0
  (exok=1 stays until SC Comp/orphan, per spec; it
  cleared on any NC LR response before). Parent mirrors
  the authoritative state from observable events: set at
  NC LR PA-read accept (rob/`sq_snap` from the pending
  record), resp-landed at s3 (exok=0 async fault or
  completed NC LR), clear on NC SC Comp, orphan clear
  when landed and drain is not before the LR `sq_snap`,
  squash clear if the boundary contains the LR rob.
  Parent forwards clears to LoadUnit `excl_clear`; a
  held post-commit NC LR pass proceeds the next cycle
  (judgment call against same-evaluation release).
- Pending `amo_std_done` (Parent §3.7): scalar STD
  routing marks the pending record whose
  `amo_sq_phys_idx` matches on PSQ accept (park/scatter,
  not Nacked). The LoadUnit C_ST consumer stays DEV2-S6.

## Adapter pairing/decode (hardwires deleted)

- `amo_pair_lq_idx`: from pairing — the pending AMO load
  half naming the store slot, age key from the VLQ
  enqueue tip plus pending order; fallback to the
  resident LQ entry's `v2_lq_idx`. Was hardwired 0.
- `strictly_ordered`: frozen at dispatch from decode
  (`rec.is_sc`) into `LSQInsertLoadReq`, carried through
  the adapter into Parent insert and the LQ entry, read
  at execute. Both `false` hardwires deleted.

## Frontiers: prefix folds, published visibility (Grill 6)

PSQ `frontiers_read` is a prefix fold with per-entry
hold predicates: cancel-marked entries skip every fold
(new `cancelled` meta latch, distinct from the
replay-freed victim which holds; cancel-marked stays an
`sq_empty` candidate until physical free),
zero-participation and placeholder entries settle,
`has_exception` cflows are vacuous for the addr/vis
terms, outstanding beats hold no drain/visibility fold
(drained at accept; `resp_frontier` tracks responses).
Keys publish min-1 with the tip sentinel; position
forms publish beside them. `raw_visibility` is deleted;
RAW registration/release read the published
`visibility`. Barrier arms fold in Parent from a new
VSQ `barrier_hold` read: `barrier_processed` holds
st_addr_ready/visibility, placeholder holds drain,
FENCE resp arm holds drain/visibility while
`resp_frontier` is below the fence; `sq_empty` ANDs no
placeholder hold. Non-spec release sets
`barrier_processed` for any barrier entry, not only
placeholders. `has_stores_to_wb` publishes the bc count
form (`stores_to_wb > 0` or sbuffer non-empty) in both
the table and bc contribution; the PSQ and Parent spec
sentences stating the SQ-not-empty form are folded to
the count form, and the dictionary frontier entry now
names the published min-1/tip form and the single
visibility frontier. Boundary: `resp_frontier` keeps
holding at marked entries (a cancelled accepted beat
must complete before a fence passes; a skip term would
break fence ordering), and the PSQ drain-issue gate for
CBO/barrier beats on `resp_frontier` is not built —
the frontier fold holds drain/visibility, beat issue
itself is ungated (pacing territory, DEV2-S3).

## Admission full I1 + `sq_snap` A3

- eorn: Parent binds PSQ `eorn_read`; dispatch admission
  and NSQ promotion both require post-take
  `free_credits >= IORN - eorn` with IORN = ORBSize.
- Insert room: Parent insert callees NACK on the
  Parent-owned free shadows less same-tid pending
  inserts (VLQ room for loads, VSQ room for stores; NSQ
  holder room is the same bound, holder indexed
  pos mod pt). A full queue never overwrites a live
  holder. MergeBuffer room stays the dispatch-side
  combinational gate.
- `sq_snap`: captured pre-own-reserve at dispatch in
  both Parent (enqueue tip plus same-cycle strictly
  older pending stores; equal-rob own AMO/aq half
  excluded) and the adapter (same rule in alloc order),
  stored, and read at execute with no recompute and no
  clamp at either execute site.

## Verification

Red first: four new UVM scenarios in `tests/lsqv2_uvm.rs`
(module `dev2`) were compile-red on the missing producer
APIs before the fix and pass after:
`dev2_s2_frontier_prefix_cancel_skip_zero_part_min1`
(cancel skip, zero-participation settle, min-1 keys,
tip sentinel, `sq_empty` candidate),
`dev2_s2_resp_pending_set_on_drain_clear_on_last_resp`
(W36 set at drain accept, W37 clear at last response),
`dev2_s2_vsq_barrier_hold_and_grant_prefix` (barrier
arms incl. fence resp arm, no grant past an unprocessed
fence, grant prefix exactly the ready siblings below
the fault/blocked sibling), and
`dev2_s2_admission_eorn_insert_room_sq_snap_amo_std`
(same-cycle older store in `sq_snap`, AMO pre-own
`sq_snap`, `amo_pair_lq_idx` latched, `amo_std_done` on
STD accept, eorn threshold parks in NSQ with
`free_credits` never below IORN-eorn, VLQ insert room
rejects past depth). Targeted suites green (release,
locked): `lsqv2_uvm` 77/77, `lsqv2_foundations` 14/14,
`lsqv2_integration` 12/12, `lsqv2_store_vec` 6/6,
`lsqv2_pipelines` 3/3, `lsqv2_queues` 3/3,
`lsqv2_paired_neighbour` 3/3, `lsqv2_ledgers` 5/5,
`dcache_identity_order_uvm` 3/3, cachehier TB 8/8
(composed behaviour changed: producers, frontiers,
admission). Census publication scenario updated to the
bc count form before canWB. Full suite and ACT4 stay
CI-tier. Gates: `tools/run_gates.sh` pass, INDEX
regenerated.

## Judgment calls

- Grant computed inside the VSQ retire walk rather than
  Parent presenting `apply_grant` batches: the walk owns
  the prefix state (retire pointer, chunk, fault) and
  the canWB batch; Parent supplies only head/blocked/
  data-ready facts. Same applied form.
- `resp_pending` events originate in PSQ (drain accept /
  last response are PSQ-local facts) rather than Parent
  tracking outstanding beats across the phase boundary.
- Insert-room gate reads the Parent free shadow: it can
  lag a same-cycle free by one cycle and false-reject
  conservatively; the adapter routes inserts a cycle
  after dispatch, so counts agree on the composed path.
- excl orphan/SC clears reach LoadUnit one cycle after
  the Parent event (owed-bit forward), so a held NC LR
  proceeds next cycle, not same evaluation.
- Frontier fold is predicate-form, not a literal prefix
  walk: min over correct per-entry hold predicates is
  the prefix fold; barrier arms fold in Parent because
  `barrier_processed`/`is_fence` are VSQ facts.

## Files touched (merge-conflict note)

`src/cl/lsq_v2/psq.rs`, `vsq.rs`, `parent.rs`,
`load_unit.rs`, `core_adapter.rs`, `src/cl/types.rs`,
`src/cl/dispatch.rs`, `tests/lsqv2_uvm.rs`,
`tests/lsqv2_ledgers.rs` (walk constructor fields),
`tests/lsqv2_store_vec.rs` and
`tests/dcache_identity_order_uvm.rs` (new caller binds
in standalone envs), spec folds in
`docs/spec/block/LSQv2_LSQParentCL_SubBlock_Spec.md`,
`docs/spec/block/LSQv2_PhysicalStoreQueue_SubBlock_Spec.md`,
`docs/spec/PROJECT_DICTIONARY.md`, this record, and
`docs/records/INDEX.md` (regenerated). `parent.rs`,
`psq.rs`, and `core_adapter.rs` are the likely conflict
surfaces against parallel LSQ work.
