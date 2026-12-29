---
kind: landing
date: 2026-12-29
topic: fe-1-dual-ft
queue-id: FE-1
blocks: [Frontend, FTQ, Fetch, ICache]
supersedes: []
---

# FE-1 slice 1: two-lane interface, FTQ pair entry, Fetch dual assembly

Slice 1 of the ruled architecture in
`adjudication_2026-12-29-fe-1-dual-ft-architecture.md`, landed
uncommitted on whss5. Nothing is committed or pushed. FE-1
stays open; slices 2 (lane 2, banks, dual resolution and
response, TWB 8, response ring 40) and 3 (dual ITLB lookup,
MMU coordination) remain.

## What landed

- `MAX_FETCH_REQ_PER_CYCLE` in `src/cl/params.rs`, default 1,
  const-asserted in {1, 2}. It is the `LANES` const generic on
  `FTQ`, `FetchCL`, and `FrontendV2`; construction refuses
  other values. The single-request form is the default and
  behaves as before.
- FTQ pair entry: one entry holds up to `LANES` FTs with a
  count field and a popped mask. Dual push
  (`bac_to_ftq_pair`) is atomic and ready on one free entry;
  the BAC producer still inserts count-1 entries through
  `bac_to_ftq`. Depth stays 8 pair entries. The FTQ presents
  the oldest up-to-`LANES` unconsumed FTs across entry
  boundaries (`ftq_peek_pair`); the cursor is an entry index
  plus a half offset. Advance and pop take counts
  (`ftq_peek_advance_count`, `pop_head_count`); a pop may span
  an entry boundary and an entry frees when all its FTs have
  popped. Squash flush capture and covering-PC lookup scan
  both halves. Fetch holds no FT copy.
- Fetch dual scheduler: one grant serves all threads and both
  lanes belong to the granted thread. The presentation pair
  is offered as one `FetchReqLanes` bundle; acceptance is a
  prefix count. A refused younger FT stays at the cursor and
  pairs with its successor in the next presentation (phase
  recovery inside the FTQ). When the cache port is not ready,
  accepted FTs stand in per-lane pending slots and
  re-present unchanged; a squash frees unsent slot entries.
  The ledger stays 8 entries per thread.
- Dual fill: up to `LANES` oldest `DataValid` ledger entries
  fill empty-or-used stages in order, including both stages
  in the cycle the walk consumes both, with one pop-by-count.
- Cross-boundary walk: the walk extends across AB0 to AB1
  past a taken terminal while fetch width and queue space
  remain, with per-stage stamp, fault, and row attribution.
  An AB1 fault surfaces only after the AB0 prefix queues (it
  is handled when AB1 shifts into AB0); an AB1 resteer is
  taken only after the AB0 prefix is in the queue; the
  oldest suspect wins. A straddle at the AB1 edge stalls for
  shift and fill, then completes exactly once. Two stages
  only.
- ICache accepts at most one lane in slice 1:
  `icache_from_fetch(FetchReqLanes) -> usize` accepts the
  older lane only and returns the accepted prefix count.
  Banks, dual resolution and response, and TWB 8 are slice
  2 and are not implemented. Translation is unchanged:
  single ITLB port, different-page pairs serialize through
  the one accepted lane.
- Interface consumers updated to the lane bundle:
  `src/tb/bare_metal_tb.rs` and the fetch, frontend,
  frontend_l2, o3_core, and icache_v2 test sinks. The
  `o3_cpu.rs` bind line is unchanged because both ends of
  the port changed type together; no concurrent DCache or
  LSQ file was edited by this slice.

## Judgment calls

- Lane bundle and pair types live in their owning modules
  (`FetchReqLanes` in `icache_v2.rs`, pair and presentation
  types in `ftq.rs`) because `src/cl/types.rs` carries
  concurrent DCache work.
- Acceptance is sampled at grant: a ready cache port returns
  the accepted prefix and the refused younger FT stays at
  the cursor; a not-ready port takes the candidates into
  the pending slots (Fetch spec 3.4 hold). Both forms keep
  the request and its `txn_id` unchanged, with no duplicate
  and no prediction replay.
- Single and pair push use separate pending slots with one
  allocation at commit; both in one cycle panics as a
  producer protocol violation. Two bypass writers on one
  pending slot form a schedule cycle when both ports bind.
- Perf counters count FTs, not pair entries. `size()` still
  counts pair entries for capacity; `ft_size()` counts FTs.

## Verification

New `tests/fe1_slice1.rs`, 9 directed tests in UVM-style
shape (environment harness, acceptance-capped ICache agent,
ordered scoreboard assertions at the Decode drain):
pair-entry presentation across a boundary with advance and
pop counts, partial acceptance with phase recovery and no
duplicate, dual fill pop count with reversed replies and
cross-boundary walk, AB1 fault after the AB0 prefix, AB1
resteer after the prefix, AB1-edge straddle stall and
completion, squash with outstanding dual requests, ICache
one-lane acceptance cap, and single-version one request per
cycle.

Run in an isolated worktree at `591b8a7` plus this slice
(the shared tree carries concurrent LSQ work that does not
compile at the time of the run: `macro_rules!` purity error
in `src/cl/lsq_v2/load_unit.rs`):

```
cargo test --offline --test fe1_slice1 --test ftq \
  --test fetch --test icache_v2 --test frontend \
  --test frontend_l2 --test bac_v2
fe1_slice1 9 passed; ftq 14; fetch 13; icache_v2 20;
frontend 1; frontend_l2 2; bac_v2 4. 63 passed, 0 failed.
```

`tests/o3_core.rs` does not compile in the isolated
worktree because it references the concurrent
`async_fault_record` LSQ field; that dependency is not part
of this slice. No long regression was run.
