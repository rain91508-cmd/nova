---
kind: landing
date: 2026-12-31
topic: lsqv2-deviation-series2-s6-load-ordering
queue-id: DEV2-S6
blocks: [LSQv2_Block, LSQv2_LSQParentCL, LSQv2_LoadUnit, LSQv2_LoadQueueReplay, LSQv2_PhysicalStoreQueue]
supersedes: []
---

# LSQv2 deviation series 2 — DEV2-S6 load ordering landing

Branch `deviation/dev2-s6`, base `37e1020` (DEV2-S4).
Rulings:
`adjudication_2026-12-31-lsqv2-deviation-series2-grill.md`
human-ruled Grill 2 (carry-out latch, load half) and
Grill 3 (aq/rl queue-park, load half; the store rl gate
is DEV2-S7 and is not done here); semi-auto LU-3, LU-5,
LU-9, LU-10, LU-15, LU-16, LU-18, SS-2, spec-stands /
dead-field deciding rules. No queue row exists for
DEV2-S6, so none is removed. This landing is
uncommitted.

## Page-crossing gate and split classes

- A line-crossing scalar is a split candidate at s0
  with full size; the s1 `memory_type` decides the
  class (`scalar_crosses_page` wired). Cacheable
  line-crossings and NC page-crossings split; NC/device
  line-crossings inside one page stay one full-size
  cflow; a device page-crossing head faults at s1
  (cause 5) with no tail request and no PA read.
- `state_split_head_type` latches the head type at tail
  injection (with `page_cross` beside it). A
  page-crossing tail whose type mismatches the latched
  head class (cacheable head with NC/device tail, NC
  head with non-NC tail) faults at tail s1; matching
  tails proceed as ordinary frag1. The high side
  injects after head s1 into any free high-side hold;
  with no split record or hold free the head holds in
  s1 (rare-case form, no overwrite).
- Carry-out (Grill 2): the hi VA derives modulo 2^64;
  the carry-out latch in the split record forces a hi
  fault (cause 5) born latched, so the wrapped address
  never translates even when mapped. Spec fold in
  LoadUnit section 3.6 #2.
- Split identity reconstructs from the live split
  record on LRQ re-issue of either half.

## s2 ordering gate, C_AQ, generation gate

- Parent pushes a registered frontier snapshot
  (`LoadGateTick`: drain, st_addr_ready, ld_wb_ptr,
  rob_head + valid, id widths) every cycle; LoadUnit
  evaluates the per-uop gate (section 3.3 #1) on that
  snapshot at s1-to-s2 advance, in spec else-chain
  order C_SO, C_ST, C_AQ, C_MA. A blocked verdict
  latches the LRQ replay park; no ordering wait stalls
  the pipeline. Strictly-ordered loads now park C_SO
  instead of holding s2; the side-effect / NC-LR commit
  gate still holds s2 (section 3.3 excl form).
- Published frontiers are min-1 form, so frontier
  bounds compare at `sq_snap - 1`: C_ST clears when
  every strictly older store drained, never waiting on
  the AMO own half at `sq_snap`; strict C_MA likewise.
  Non-strict C_MA names a store entry and keeps the
  entry compare, with the dispatch-stamped VSQ
  liveness clearing a stale target at the gate.
  `ss_dep` is no longer an unconditional fresh-pass
  C_MA; re-issue passes re-evaluate the full gate from
  marks carried on the LRQ entry.
- `aq_class` wires to C_ST drain; an AMO half also
  waits `amo_std_done`. Parent stamps the
  dispatch-latched marks (`aq_class`, `aq_ref`,
  `ss_dep` + liveness, AMO pair identity and STD mark)
  onto scalar and vector execute forwards from the
  pending table. The STD accept mark propagates to the
  pending record, the in-flight LoadUnit pass, and the
  parked LRQ entry, so the C_ST wake sees it.
- `aq_ref` carriage (Grill 3): Parent latches the
  youngest older aq load-half `lq_idx` per tid at
  insert, in insert order, into the pending record. A
  reference `ld_wb_ptr` already passed at insert is
  dropped, so a stale reference cannot re-block after
  ring wrap. Younger loads park C_AQ (cause 11, new in
  LRQ) with `block_ref` the aq `lq_idx`, waking when
  `ld_wb_ptr` passes the reference; no address compare.
- Generation gate: vector cflow generation holds until
  the per-uop gate clears, through a registered ready
  bit evaluated each commit from the snapshot; the
  first cflow emits the cycle after the verdict
  registers. Spec fold in LoadUnit section 3.1a #3.
  Ordering-gated passes create no paired demand ahead
  of the verdict.

## Park refresh, AMO forms

- Park refresh (section 3.5): Parent reports PA-read
  acceptance per lane; a parked cacheable pass whose
  PA read is unaccepted re-presents it each cycle and
  re-issues a fresh `forward_query` and query-only RAR
  `requery` against the live registration. Refresh
  offers start at park age 1 and refresh RAR responses
  attribute to the parked pass from age 2, clear of the
  held s2 response slot. Registrations persist; no
  re-registering.
- NC-AMO cause unified to 7 on both translate-result
  landing paths (s0-held and s1-held) and at the s1
  type gate.
- `amo_is_capture` is driven at the scalar STD site
  from the pending AMO pair identity; the PSQ park form
  records the capture state and holds `data_valid` off
  on new and existing park entries.
- AMO.W sign-extension at completion, independent of
  decode `is_signed` (SS-2). Spec fold in LoadUnit
  section 3.9.

## Tests

Red first: 10 new `dev2_s6_*` UVM tests failed against
the base (device head tail issued, NC in-page split,
younger PA before aq wake, aq PA before drain, C_SO
pipeline hold, park query count 1, AMO.W zero-extended,
NC-AMO s0 cause, capture park state none, carry-out
pair unsettled); the generation-gate test was added
with its new mark fields. Bins: page-cross arms
{device-head fault, NC in-page no-split, NC split
tail-type mismatch, carry-out}, C_AQ park/wake, C_ST
drain, C_SO park, strict C_MA frontier, park refresh
{FWD requery, PA retry}, NC-AMO both paths, AMO.W
sign-extension, capture park, generation ready
held/released. Illegal bins: tail after device head
fault, younger completion before aq wake, wrapped hi
completion.

The DEV2-S4 AMO-hold test stimulus conforms to the STD
gate (STD capture before load-half execution); its W38
assertions are unchanged.

- `lsqv2_uvm`: 109/109 (11 new `dev2_s6_*`).
- Directed suites: foundations 14/14, integration
  12/12, ledgers 5/5, paired_neighbour 3/3, pipelines
  3/3, queues 3/3, store_vec 6/6.
- cachehier TB (`o3_core_cachehier_tb`): 8/8.
- `tools/run_gates.sh`: PASS (record index 250/93/0, generated lint, STE100 0 errors).

## Boundaries and residuals

- Store rl gate is DEV2-S7, not done. A younger store
  after an rl atomic does not park in this slice.
- NC/device in-page line-crossing one-cflow form: the
  forward-query and RAW byte set covers the low line
  only, so an older store covering only high-line bytes
  does not forward or RAW-match this cflow. The spec
  one-line query form has no second byte set; named
  residual, not silently claimed covered.
- `aq_ref` naming a squashed aq load: the younger load
  waits until `ld_wb_ptr` passes the squashed slot;
  conservative, no address compare, bounded by VLQ
  deq.
- Side-effect diversion to the LRQ commit gate keeps
  the existing s2 commit-gate hold form; only the
  ordering waits moved to LRQ parks.
- Ratchet phase rules shaped two forms, reported for
  the Ratchet chat: a `#[once]` action cannot write
  `#[state]` (the ld_wb snapshot rides a `#[next]`
  pair), a `#[commit]` action cannot call caller
  interfaces (the AMO STD mark propagates from
  `up_route`), and a pure helper cannot write component
  fields (the s1 type gate returns its record and
  high-side latch for the commit to apply).

## Files

`src/cl/lsq_v2/load_unit.rs`, `src/cl/lsq_v2/lrq.rs`,
`src/cl/lsq_v2/parent.rs`, `src/cl/lsq_v2/psq.rs`,
`tests/lsqv2_uvm.rs`, `tests/lsqv2_integration.rs`
(stimulus conforming only),
`docs/spec/block/LSQv2_LoadUnit_SubBlock_Spec.md`,
this record, regenerated `docs/records/INDEX.md`.
