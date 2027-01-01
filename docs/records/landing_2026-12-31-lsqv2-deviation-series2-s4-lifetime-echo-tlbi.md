---
kind: landing
date: 2026-12-31
topic: lsqv2-deviation-series2-s4-lifetime-echo-tlbi
queue-id: DEV2-S4
blocks: [LSQv2_Block, LSQv2_LSQParentCL, LSQv2_PhysicalStoreQueue, LSQv2_VirtualLoadQueue, LSQv2_VirtualStoreQueue, LSQv2_LoadQueueReplay]
supersedes: []
---

# LSQv2 deviation series 2 — DEV2-S4 lifetime/echo/TLBI landing

Branch `deviation/dev2-s4`, base `f964faf` = `origin/main`
tip at fetch (2026-12-31); no merge needed. The S4 work
is uncommitted, no push. Ruling:
`adjudication_2026-12-31-lsqv2-deviation-series2-grill.md`
semi-auto S4 (spec stands, dedup); groups P1, P3, P4, P9,
P10, V2–V6, S2, S3, S8, Q7, Q9, A1, A4 squash half, A5
semi half; findings F-2, F-3, F-4, F-10, F-17, F-18.
Plan: `docs/plans/2026-12-31-lsqv2-deviation-series2-implementation-plan.md`
slice S4. No queue row exists for DEV2-S4, so none is
removed. No spec clause proved functionally wrong; one
payload fold lands (VSQ `is_atomic`, below).

## Lifetime / echo hold

- Squash free-edge: Parent fires the vacuous
  `lq_free_edge` only for a cancelled load with no echo
  obligation. Obligation = LRQ residency (new LRQ
  `resident(tid, lq_pos)` query), a paired transaction
  with echo/TLB owed or fate outstanding, or a DTLB
  tracker entry for the load (fresh hint is the load age
  key; an LRQ reissue hint is taken conservatively for
  the tid). An obligated load records an owed edge in
  Parent, slot-indexed by VLQ position; the edge fires
  when the obligation clears, racing the LRQ last-entry
  edge idempotently. Judgment: the composed legacy path
  can hold a DTLB echo with no LRQ residency yet, so
  residency alone is not the discriminator; the owed
  form is the authoritative one.
- LRQ free-edge batch widens 16 → 128 and merges behind
  an unsent staged batch instead of overwriting it; a
  bulk squash can no longer drop edges silently.
- AMO W38: `amo_hold` releases at the store half's VSQ
  free-by-drain edge, not at load s3 (fault arm included;
  a faulting AMO frees by squash). VSQ enq payload and
  entry gain `is_atomic` (`amo_op = 0` is SWAP, not
  none; spec fold in VSQ §1.1/§3.1), and the free-notify
  item carries `rob_idx`, `is_atomic`, `amo_pair_lq_idx`.
  Parent recovers the load position from the pair age
  key against the VLQ enqueue pointer; the held entry
  bounds the delta to the VLQ window. A cancel-marked
  atomic free also fires; the VLQ allocated guard drops
  it when the load half squashed.
- Latched heads clear on retire: VSQ emits
  `consumed_heads` (rob heads consumed by retire walk,
  trap/head grant, pending grant, marked skip; 16-wide,
  skid depth 4) and Parent clears its latch on that edge
  before merging new commit heads. A recycled `rob_idx`
  inherits no stale head. VSQ retire-walk batch widens
  2 → 4 so NT > 2 presentations are not dropped.
- Cancel safe arm both queues: VLQ already started at
  `max(boundary, deq_ptr)`; VSQ now starts at
  `max(vsq_snap, retire_ptr)`, so a boundary below the
  retire pointer marks zero retired entries and the
  canWB assert guards only the unretired range. The
  ledgers test that expected the old panic now asserts
  the safe arm.
- Setter guards: VLQ `dst_initialised` / `release_amo_hold`
  / `set_commit_gated` and VSQ exec/barrier/sc/dest/resp/
  link/drained setters require allocated, not marked,
  in-window; cancel-hole setters drop. The free edge is
  the exception: it releases the cancel hole itself.
  `clear_resp_pending` keeps the spec guard; a marked
  entry holds no `resp_pending` by construction (drain
  implies canWB, canWB never marks), so the wording is
  consistent, not functionally wrong.
- VSQ intra-pass order is cancel, retire, dealloc, enq
  (§4.1). Walk-visible side updates (executed, barrier,
  dest-release, link, recovering) apply after enq and
  read next cycle (§4.2). Judgment: dealloc-pacing
  updates (resp set/clear, sc verdict set/clear,
  `uop_drained`) apply at step 2a, which consumes this
  cycle's drained edge; delaying `resp_pending` past
  dealloc could free a slot before response pacing sees
  it.
- VLQ retire asserts: one `pop_by_retire_pos` call spans
  at most the partition depth, and the watermark names
  an enqueued position. No VSQ retire-pos past-enqueue
  assert: the watermark is advisory and existing
  producers present values past the tip.
- Squash filter wrap-aware extended-key compare was
  already conforming (`ROB_ID_W = ROB_IDX_W + 2`, all
  filters through `is_not_before`/`is_after`); no change.
- Redirect logical death / physical free / credit at
  VSQ free edge was already conforming to PSQ §3.7; no
  change.

## NSQ / promotion / replay search

- NSQ holder releases when `psq_cmt_ptr` passes its
  position (Parent §3.6 rule 6); the VSQ-free clear
  stays as squash/cancel backstop. Parked holders hold
  the frontier and are never passed.
- Promotion is not suppressed by a replay-search fire.
  Judgment: a candidate inside the same cycle's retreat
  range waits one cycle, since the retreat re-parks it
  and a same-cycle reserve would double-count; other
  tids and older candidates promote in the search cycle.
- Replay search (PSQ §3.1): victim scan excludes W
  itself; a data-only park is eligible by its own entry
  with no chain test; the window cancel cancels every
  non-draining granted entry in the retreat range,
  canWB included, and frees data-only park slots in
  range with no park credit. Retreat floor form: one
  past the youngest draining (outstanding-beat)
  position, with the W window assert against it.
  Boundary: `in_flight` is never set in the composed
  path, so outstanding beats are the draining witness.

## TLBI authoritative

- Parent evaluates the full Block §6.7 set: no pending
  load record, no NSQ holder, no owed free edge, no
  paired echo/TLB/fate obligation, no DTLB tracker
  entry, no LRQ residency (`any_resident` query), no
  pending insert for the tid. Retired-but-undrained
  stores hold no NSQ holder after cmt-pass release and
  do not block. With nothing uncommitted, sync completes
  without a squash.
- Adapter shadow check removed (epoch/alloc/echo scan
  and its state). The adapter reports external sync only
  after the notice reached Parent in an earlier cycle
  (`tlbi_fwd_done`) and Parent `tlbi_sync_comp` reads
  true, so a stale prior sync never reports.

## Per-tid insert

- Insert callees price position with the per-tid pending
  count, not the global count. Load/store routing keeps
  global admission order for MergeBuffer/`vec_meta` and
  credit accounting, but positions and VLQ/VSQ/StoreSet/
  PSQ-reserve batches are per tid, one call per tid.
  Child VLQ/VSQ `pending_enq` becomes a batch of 4; PSQ
  `pending_reserve` widens 2 → 8 (per-tid dispatch plus
  promotion). NT = 1 behavior is unchanged.

## CAM removal (scoped, residual named)

Converted to indexed position walks: squash free-edge,
owed-edge and TLBI scans, NSQ has-parked / credit-blocked
head / promotion candidate / squash truncate / park
apply / cmt-pass release. Residual whole-window scans
remain in Parent vector fs-group collect-reduce and
commit-side pending-load clears; child `find_by_rob` /
held-dest walks already run `dealloc..enq`. The plan's
whole-window removal is therefore not claimed complete;
the S4 lifetime/TLBI/NSQ paths no longer scan
associatively.

## Verification

Red first: 8 new `dev2_s4_*` UVM tests in
`tests/lsqv2_uvm.rs` (echo hold vs vacuous, AMO W38,
stale latched head, cancel safe arm, TLBI authoritative,
replay data-only victim + canWB range, VSQ pass order +
setter guards, per-tid insert), bins: echo hold arms,
cancel shapes, pass-order visibility. Red run 0/8 for
the named reasons; one stimulus correction (legacy path
holds DTLB echo without LRQ residency — assert the
outstanding translate, keep the deq expectation).
Green: `dev2_s4_` 8/8; full `lsqv2_uvm` 98/98;
`lsqv2_ledgers` 5/5; `o3_core_cachehier_tb` 8/8.
Full suite and ACT4 to CI. Pre-existing on base:
`phase0_config_contracts` does not compile
(`PHASE_0A_SHELL` missing); untouched by S4.

Ratchet/UVM framework notes: a pure helper may not touch
caller storage, so the echo-obligation helper takes the
LRQ residency flag as an argument; a new `#[caller]`
field must be bound in every manual test environment
(VSQ consumed-heads sink in UVM + ledgers, bridge TLBI
sync stub), elaboration fails loud otherwise. No other
framework issue found.

## Boundaries

- Owed-edge tracker arm is conservative for reissue
  hints and recycled age keys: the edge can delay until
  that translate returns, never fire early. VLQ
  backpressure bounds the delay.
- Consumed-heads skid overflow asserts loud; Parent
  drains one batch per cycle, VSQ stages at most the
  walk width per pass.
- vse32 cachehier orphan-sibling residual from S3 is
  untouched; cachehier TB here is 8/8 as in S3.
