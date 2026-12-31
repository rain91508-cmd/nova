---
kind: landing
date: 2026-12-31
topic: lsqv2-deviation-series2-s3-loss-paths
queue-id: DEV2-S3
blocks: [LSQv2_Block, LSQv2_LSQParentCL, LSQv2_PhysicalStoreQueue, LSQv2_VirtualStoreQueue, LSQv2_LoadQueueRaw, LSQv2_LoadQueueRar, LSQv2_LoadQueueReplay]
supersedes: []
---

# LSQv2 deviation series 2 — DEV2-S3 loss paths exactly-once landing

Branch `deviation/dev2-s3`, base `b219bd0` (DEV2-S2),
merged with `origin/main` `2294904` at `c2ece21`
(2026-12-31, user word; INDEX was the only conflict,
regenerated with `tools/record_index.py`). The S3 work
itself is uncommitted, no push. Ruling:
`adjudication_2026-12-31-lsqv2-deviation-series2-grill.md`
semi-auto S3 (spec stands, bandwidth coherence, rare-case
serial forms); groups B8, P6, S6, Q6 pacing half, Q8
staging half, C R9/W9/W10/N3/A4/A5-TLBI half. One spec
clause proved functionally wrong after the first S3
pass (PSQ §3.3 rule 1, vse32 load-back below); its fold
is in this landing. LSQ-10 streaming (`31b944c`, in the
merged main) touches uopNum sizing only; it does not
change PSQ §3.3 or RAW wording.
No queue row exists for DEV2-S3, so none is removed.

## Staged-output pacing (Root1 form extended)

- PSQ staged singles become skid queues (depth 8):
  drain PA, reissue TLB, deferred RAW, async fault, NC SC
  verdict; uop-drained batches queue depth 4. Emit is
  oldest-first 1/cycle per channel. Reissue and drain
  producers block at full (entry stays marked / pop held);
  fault and verdict append with fail-loud overflow.
- PSQ deferred fire: fresh TLB result sets
  `deferred_pending`; arbitration fires at most
  `DeferredFirePorts` per cycle, oldest VSQ position
  first (PSQ §3.9). A same-cycle burst drains multi-cycle
  instead of collapsing on the staged slot and clearing
  `no_valid_translation` without a fire.
- PSQ deferred settle pairs hold in a FIFO popped by the
  RAW deferred pulse, replacing the fixed 4-hop delay
  line: the merged presentation may queue in Parent, so a
  fixed delay would settle the wrong pair. Squash keeps
  the pair in the FIFO; the apply arm drops it on
  cancel-marked/generation, keeping pulse order exact.
- VSQ grant and trap/head grant flush a full 16-batch
  into the existing canWB skid and continue; positions
  past 16 drain multi-cycle, never mark-and-drop. The
  retire walk already stops at a full batch.
- Parent staged store PA / vec resp / VRF write / async
  fault become depth-4 skid queues. Store PA emits from
  the queue fed by `fb_psq_drain`; the PSQ poll path is
  removed, so an unready consumer holds the beat instead
  of the beat clearing in PSQ while Parent drops it.

## Violation exactly-once (Parent §3.5)

- Breaker queues behind the active payload
  (`breaker_held`, oldest-wins); it no longer overwrites
  an active RAW/RAR payload. Promotion order on ack:
  RAW, RAR, breaker.
- RAR second arrival: covered by an older-or-equal active
  RAR anchor drops; uncovered older holds oldest-wins;
  against RAW or breaker it always holds. `rar_pending`
  sets on activation. Same-cycle RAR presenters select
  the oldest by `rob_idx`, younger covered drop.
- RAW against an active breaker queues in `raw_held`
  with its StoreSet operand; a held RAW trains when it
  presents. RAW preempting RAR keeps the older of the
  preempted and already-held RAR payloads.
- W7 training owed queue depth 4 per thread behind the
  spec 1-deep carrier: a presentation while a training
  call is still owed queues, never overwrites. RAR and
  breaker never train (StoreSet §3.2).
- Adapter anchors by `sre_id`/`pc` identity, extended
  rob key as fallback corroboration. A different payload
  while the adapter hold is active queues oldest-first
  (depth 4/thread, overflow fail-loud) and presents
  exactly once on promotion; it is never an assert or a
  drop (vse32 cachehier panic, below). Sticky
  re-presentations of the held, queued, or just-acked
  payload dedup by (`sre_id`, extended rob key)
  identity. Squash clearing the hold, consumer ack, and
  absent-anchor (already squashed or retired) each add
  one ack owed to Parent, forwarded 1/cycle until
  accepted, exactly once per payload.

## vse32 load-back: PSQ forward rule 1 exception

- Defect: vse32 test80 vl14 load-back element 4+ read
  stale. RAW fired before the load registered; the
  committed store drained and left the PSQ before load
  s2; its beat was not visible to the PA read and no
  longer outstanding. The forward query missed
  (`best_found=false`, `ob_found=false`) with
  `visibility=246 < sq_snap=249`. RAW N-1 assumed the
  store PSQ-resident at load s2; committed fast drain
  breaks that residence condition.
- Fix (form A, refined): the query item carries the
  Parent-stamped `visibility` frontier. With no
  candidate, no outstanding beat, a drained store in
  (`visibility`, `sq_snap`), and
  `is_before(visibility, sq_snap)`, PSQ returns
  `incomplete` (LRQ `C_SMF`) with `block_ref` = the
  frontier holder key (`visibility + 1`, published
  frontier is min-1 form). The load replays after the
  frontier passes the holder and re-queries. The
  drained-store conjunct is load-bearing: without it
  every load behind a merely pre-STA store serializes
  on the frontier and RAW speculative completion dies
  (`lsqv2_uvm_raw_nuke_inclusive_boundary` caught
  exactly that). A pre-STA older store still misses
  speculatively; RAW registration catches its STA fire.
- Spec fold: PSQ §1.1 payload `visibility`, §3.3 rule 1
  exception; RAW N-1 residence condition stated, with
  the drained case routed to the PSQ exception.
  Restatements swept in both specs; Parent W3 and
  LoadUnit rows name no payload fields and stand.

## RAW merged call (Parent W4b)

- Site-1 STA and site-3 deferred share one `c_raw_wb`
  call per cycle: STA slots first, deferred oldest-first
  fills the rest of `P0Slots`; excess deferred queues in
  Parent state (depth 8, fail-loud overflow), never
  dropped. The separate per-item deferred call is gone.
  Merged-call refusal asserts (RAW pending slot occupied
  means a second call in the cycle, an invariant break).
- Conflict surface vs the parallel vle load-back RAW
  debug: Parent STA/deferred merge site and the RAW
  `out_p3` try_call assert. No probe duplicated.

## Release, TLBI, commit-head serialization

- Release: adapter snoop is a single pending slot with
  ready backpressure; exactly one release forwards per
  cycle into Parent/RAR. The batch-4 collapse path is
  removed (RAR §1.1, J3 depth-1 serialization).
- TLBI: adapter forwards at most 1/cycle from a depth-4
  queue into the Parent single pending slot (ready only
  when empty). A duplicate notice while one is pending
  coalesces and never resets squash-seen; a notice after
  sync queues a new cycle.
- Commit heads: Parent pending is a batch; same-cycle
  batches union into the latch up to
  `VSQ_RETIRE_HEADS_MAX`. Past the latch width the newest
  batch replaces and the producer re-presents unretired
  heads (backpressure, not loss). The adapter marks heads
  sent only when Parent accepts the batch; a refusal
  rolls the delta marks back for re-presentation. The
  adapter cap of 4 stays as delta width.

## try_call disposition

- 110 Parent, 13 adapter, 1 RAW ignored `try_call` sites
  now assert acceptance with a named exactly-once
  message: callee pending capacity covers the producer
  rate, so refusal is an invariant break, not a legal
  burst. Multi-fire producers against single pending
  callees were fixed first: VSQ retire walk (one per
  thread per cycle, batch 2, every walk processes), VLQ
  retire, LRQ MDP wake, LoadUnit kill (batch 4 each).
- Kept ignored with named reason: Parent sticky
  violation emit (re-presents until ack) and adapter
  `lsq_bc_out` (free-count snapshot, re-presented every
  cycle). Staged outputs clear only on accept.

## Boundaries and residuals

- S2 leftover PSQ CBO/barrier drain-issue gate on
  `resp_frontier` is not in the S3 plan text; it remains
  a named residual for a later slice.
- Breaker-vs-RAR held promotion order is not explicit in
  spec; RAW > RAR is explicit, breaker last is the
  judgment call recorded here.
- Second breaker while one is held merges oldest-wins
  (1-deep per channel per plan); a younger breaker
  covered by the held anchor drops.
- Adapter absent-anchor ack: if the anchor can arrive
  after the violation in some composition, acking loses
  that redirect. No such ordering was found composed
  (anchor entry is dispatched before its load executes);
  named here for review.
- Queue depths (PSQ 8, Parent staged 4, deferred excess
  8, train 4, adapter violation 4/thread) are
  producer-rate sized with fail-loud overflow; sustained
  downstream stall past depth asserts rather than drops.
- PSQ rule 1 exception needs the drained store's meta
  still live at query time. A drained store whose meta
  already freed takes the plain miss arm; its beat
  response has then landed, which is the visibility
  argument for that arm. Named for review.
- vse32 cachehier still panics after both fixes, at a
  third site: `MergeBuffer::alloc_slot uop_idx>0
  invalid fs_idx` between 25k and 30k cycles
  (committed 2608, pc `0x8000416c` at 25k; sibling 1
  rob 3072 pc `0x800045b4`, latch base rob 2079, so
  sibling 0 never set the latch or a squash cleared it
  before sibling 1 presented). The fs latch now clears
  only when sibling 0 is squashed, and the sibling rob
  compare is ring-distance form; neither removed the
  panic, and no Parent insert rejection precedes it.
  Orphan-sibling presentation after redirect is the
  open defect; it is not masked by allocating a fault
  record for the orphan (VectorLSQ §2 protocol error).
- Ratchet/UVM framework: testbench cannot be a second
  caller for child feedback callees (unique call site),
  so violation/RAW scenarios poke child staged state.
  Purity rejects `VsqRetireWalkReq::default()` in a CL
  body; an explicit empty const is used. Neither is a
  framework defect; both are recorded for test authors.

## Verification

- Red first: 5 new `dev2_s3_*` UVM scenarios in
  `tests/lsqv2_uvm.rs` (PSQ staged reissue/deferred
  burst, breaker behind active RAW, deferred burst into
  RAW P0, release serialization backpressure, TLBI
  single pending + commit-head merge) failed 0/5 for the
  defect reasons, then pass 5/5.
- Red first, vse fixes: 2 new `dev2_s3_*` UVM scenarios
  (PSQ forward incomplete with drained store in window,
  adapter second violation queued exactly once) failed
  0/2 pre-fix (miss vs incomplete; adapter panic
  `second violation payload while hold active`), then
  pass. A third scenario (fs latch survives younger
  squash) passes with its fix.
- After the `origin/main` merge: `lsqv2_uvm` 85/85
  (82 + 3), foundations 14/14, integration 12/12,
  store_vec 6/6, pipelines 3/3, queues 3/3,
  paired_neighbour 3/3, ledgers 5/5,
  dcache_identity_order_uvm 3/3, cachehier TB
  (`o3_core_cachehier_tb`) 8/8. Full suite and ACT4 to CI.
- vse32 cachehier 60k (`timeout 110`, release binary
  prebuilt): no second-violation panic; panics at the
  MergeBuffer fs_idx site above before 30k cycles.
  The 60k run does not complete; test80 correctness is
  not proven end to end by this run.
- Gates: `tools/run_gates.sh` (record INDEX regen,
  generated lint, STE100 over its scope; LSQ block specs
  are outside that STE100 scope).
