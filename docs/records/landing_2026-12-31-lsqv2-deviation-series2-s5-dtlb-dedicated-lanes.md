---
kind: landing
date: 2026-12-31
topic: lsqv2-deviation-series2-s5-dtlb-dedicated-lanes
queue-id: DEV2-S5
blocks: [LSQv2_Block, LSQv2_LSQParentCL, LSQv2_PhysicalStoreQueue, LSQv2_LoadUnit, LSQv2_StoreUnit]
supersedes: []
---

# LSQv2 deviation series 2 — DEV2-S5 DTLB dedicated lanes landing

Branch `deviation/dev2-s5`, base `b219bd0` (DEV2-S2) with
`origin/main` `2294904` merged in first (owner steer;
MMU-side updates included, INDEX regenerated; the merge
is staged, this landing uncommitted on top). Rulings:
`adjudication_2026-12-31-lsqv2-deviation-series2-grill.md`
human-ruled Grill 4(b) (dedicated lanes stand, Parent
queue removed, Block queue text amended; queue+tracker
form rejected); semi-auto P7 tracker incarnation check
and Q8 remainder (PSQ TLB/deferred-fire form where it
touches the lanes), spec-stands deciding rule. No queue
row exists for DEV2-S5 yet, so none is removed. No MMU
change was needed: the MMU side already presents
`DTLBPorts = 7` data lanes with a shared ready level.

## Dedicated lanes (Grill 4)

- The Parent 16-deep DTLB queue is removed
  (`DTLB_QUEUE_DEPTH`, queue state, oldest-first drain).
  Each requester edge presents on its dedicated lane in
  the cycle its producer presents, while the downstream
  ready level and tracker room hold: 3 load lanes, 2 STA
  lanes, 1 vector STA lane (`STA_LANES` 0..2), 1
  entry-driven retry lane. No arbitration exists between
  lanes; peak presentation is one request per lane per
  cycle. A lane that cannot present holds in its
  producer: load/STA in s0 (ack / `tlb_sent` only on
  presentation), re-issue staged in PSQ.
- The retry lane carries a 1-deep presentation skid in
  Parent (its producer is entry-driven, with no s0 latch
  to hold in). The feedback callee admits only with the
  skid empty, so PSQ holds its staged re-issue under
  backpressure and no accepted re-issue drops. The retry
  lane presents ahead of fresh lanes, and fresh lanes
  reserve a tracker slot while a retry request is held
  or arriving (entry-driven priority).
- Tracker: 32 entries, sized to the lanes-in-flight
  population (judgment call below). Admission holds in
  the producer when the tracker is full; presentation
  records the request at the cycle edge, results free
  at the edge, `tlb_walk_done` reads the tracker as
  before. An unpresented lane request is not tracked.
- Incarnation (P7): a tracker entry keys on
  `(is_sq, tlb_hint)` plus incarnation identity
  (tid, tag, vaddr, cmd, force_virt, generation). An
  exact re-presentation reuses its entry; a recycled
  key from a new incarnation takes a fresh entry. A
  result frees only the oldest entry whose key and
  echoed tag match; a stale duplicate frees nothing.
  The older result can no longer free the newer
  request or raise `tlb_walk_done` early.

## PSQ form where it touches the lanes (Q8 remainder)

- Entry-driven re-issue fires oldest first: per thread
  in VSQ order, a thread's cflows in link-list order,
  across threads round-robin, one per cycle on the
  retry lane. Was physical slot scan order. Allocation
  is paced by the staged output: a new re-issue never
  overwrites an unsent staged one.
- Allocation priority: fresh `alloc_tlb_txn` reserves
  the slot a pending re-issue will take, so a same-cycle
  fresh alloc gets no-id when the re-issue takes the
  last slot (PSQ section 2); re-issue allocation skips
  slots reserved by same-cycle fresh calls. The two
  classes can no longer alias one slot.
- A Nack answer match-and-drops its txn slot and leaves
  the entry marked and retryable; the next re-issue
  takes a fresh slot. Was: slot held pending forever,
  entry never re-issued. Txn allocation scans from a
  cursor, so a just-freed slot is reused last and a
  stale duplicate answer cannot alias the next
  incarnation.
- Settle record: both lines are 3 stages (deferred was
  4); the STA settle pair pushes on nack and fault
  `write_addr` arms as well as the presenting arm
  (PSQ sections 2/3.1). Voiding loop bound follows.

## Spec folds

Parent section 1.2a row 19 stands unchanged. Queue
text amended to the dedicated-lane form: Block I21,
section 3.3, section 5.3 owner row; Parent intro and
tracker row (incarnation identity, lanes-in-flight
sizing); LoadUnit s0b stage row and `translate_req`
port row; StoreUnit `translate_req` port row. PSQ
section 3.9 gains the re-issue order and Nack-retryable
sentences. No other spec clause proved wrong.

## Tests

Red-first in `tests/lsqv2_uvm.rs` dev2 scope, all five
failing before the fix: 
`dev2_s5_peak_lanes_present_same_cycle_no_queue_delay`
(3 load + 2 STA lanes present in one cycle at s0-poll
latency, no queue cycle, no duplicate),
`dev2_s5_retry_lane_presents_without_queue_delay`
(retry presents in 1 tick, answer clears the mark, no
second re-issue),
`dev2_s5_tracker_dup_hint_incarnation_not_freed_by_old_result`
(recycled hint, old result does not free the new
incarnation, `tlb_walk_done` after both),
`dev2_s5_psq_reissue_oldest_order_and_fresh_alloc_priority`
(oldest VSQ first from reverse physical order; fresh
alloc no-id at the last slot, re-issue takes it),
`dev2_s5_psq_nack_result_leaves_retryable_and_settle_push_arms`
(Nack leaves retryable with a fresh slot; settle lines
3 stages; STA pair pushes on nack and fault arms).
Coverage bins: lane census, retry priority, nack retry
liveness, tracker incarnation, settle push arms.
`tests/mmu_b63.rs` Parent backpressure expectation
conformed to the lane form (unpresented request holds
in s0, not tracked).

Targeted suites green (release, locked):
`lsqv2_uvm` 82/82, `lsqv2_paired_neighbour` 3/3,
cachehier TB 8/8, `mmu_b63` 8/8 (MMU DTLB-port side
retested after the main merge), `lsqv2_integration`
12/12, `lsqv2_store_vec` 6/6, `lsqv2_queues` 3/3,
`lsqv2_pipelines` 3/3, `lsqv2_ledgers` 5/5. Full
suite and ACT4 stay CI-tier. Gates:
`tools/run_gates.sh` pass, INDEX regenerated.

## Judgment calls and boundaries

- Tracker depth stays 32. Grill 4 sizes the tracker to
  "lanes in flight"; read as the in-flight population,
  not the lane count. A 7-entry tracker would block
  every lane behind walk latency and behind hit-result
  latency, breaking bandwidth coherence (Block I21);
  `DTLBPorts` bounds presentation rate, not outstanding
  population (Block section 2.3, TLBTxn note). The
  spec tracker row now states this reading.
- Downstream ready is one shared level (adapter queue
  space composed, MMU hold/resp/miss space at the MMU
  port). When it cannot take a peak cycle, lanes
  present in producer order (retry, STA, load) and the
  rest hold in s0; that is backpressure, not lane
  arbitration, but partial acceptance order is fixed.
  The core adapter still stages lane requests in its
  8-deep `v2_mmu_q` before the MMU port; removing that
  staging is bridge work outside this slice, and it
  bounds composed peak presentation below 7/cycle
  sustained. Named here, not silently absorbed.
- Retry re-issue allocation paces on the staged output
  drain, so a burst of marked entries re-issues at the
  staged-drain rate rather than overwriting unsent
  staged requests (the old form could lose one).
- Result fan-out is unchanged: consumer-side
  incarnation checks (LRQ `tlb_hint_id`, PSQ txn slot)
  still drop stale results; Parent now also refuses to
  free a tracker entry for an unmatched result.

## Ratchet/UVM framework notes

Two purity rejections en route, both worked around in
form, no framework change made: a closure call inside a
`cl_impl` helper is rejected (incarnation compare
inlined), and a plain helper touching caller storage is
rejected as a pure helper (lane presentation inlined at
each producer site). Reported for the Ratchet chat.

## Files touched

`src/cl/lsq_v2/parent.rs`, `src/cl/lsq_v2/psq.rs`,
`src/cl/lsq_v2/types.rs` (lane comments),
`tests/lsqv2_uvm.rs`, `tests/mmu_b63.rs`, spec folds
in `LSQv2_Block_Spec.md`,
`LSQv2_LSQParentCL_SubBlock_Spec.md`,
`LSQv2_LoadUnit_SubBlock_Spec.md`,
`LSQv2_StoreUnit_SubBlock_Spec.md`,
`LSQv2_PhysicalStoreQueue_SubBlock_Spec.md`, this
record, and `docs/records/INDEX.md` (regenerated).
Plus the staged `origin/main` merge (2294904) under
this landing; `parent.rs` and `psq.rs` are the likely
conflict surfaces against parallel LSQ work.
