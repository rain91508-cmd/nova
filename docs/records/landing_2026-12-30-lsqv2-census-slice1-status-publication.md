---
kind: landing
date: 2026-12-30
topic: lsqv2-census-slice1-status-publication
queue-id: none
blocks: [LSQv2_LSQParentCL, LSQv2_LoadQueueReplay, LSQv2_PhysicalStoreQueue, LSQv2_VirtualStoreQueue, LSQv2_RAR, IEW, O3Control]
supersedes: []
---

# Census slice 1 — Parent status tick sources and status publication

Ruling source: semi-auto-ruled (spec stands on contradiction;
usage decides dead vs live surface; rare-case low-cost;
bandwidth coherence; FO4 high tier 8–10). Census
`lsqv2-uvm-census-2026-12-30` slice 1, implementation gaps
1–2. Landed in working tree only on `main` `f891659`; not
committed, not pushed (owner word owed). Untracked `=`
untouched. No spec edit.

## Defects (verified first-hand)

1. Parent LRQ status tick hard constants: `rob_head = 0`,
   `rar_full = raw_full = false`,
   `dcache_load_pa_rdy = [true; LOAD_PORTS]`, both stale
   masks empty. Consumers exist for every field (LRQ C_SO /
   C_RAR / C_RAW / C_DM selection, §3.9 breaker head-sparing,
   §3.2 stale liveness; RAR §3.3 #4 stale liveness), and
   real producers existed unbound (`rar_full()`,
   `raw_full()`, VLQ `entry_allocated`, VSQ `entry_live`).
   None was a spec-correct placeholder.
2. Status publication never written: `published` table
   existed with a `read_published` callee and no writer;
   no `bc_contribution` caller, no `sbuf_empty` input,
   PSQ frontier producer missing `retire_ready` /
   `resp_frontier` / `psq_cmt_ptr` / stores-to-wb count,
   and the VSQ retire walk received fake
   `retire_ready_pos = resp_frontier_pos = enq_ptr`.
   Consumers exist: Rename free LQ/SQ counts (hard-coded
   32/32 in `build_rename_bc`), IEW bc aggregation, VSQ
   retire/fence gates. Implemented, not deleted.
   Found en route: PSQ `sq_empty` counted drained meta as
   live, so it could never re-assert after the first store;
   drain frontier ignored pre-STA stores.

## Red evidence

Composed UVM scenarios in `tests/lsqv2_uvm.rs`
(`census1_*`, 7 tests; bc/sbuf surface toggled out for the
pre-fix compile, restored after). Pre-fix: 0 passed,
7 failed — tick `rob_head` 0 vs 5, breaker victim rob 2
(head) vs rob 3, `rar_full=false` at free_count 5,
`dcache_load_pa_rdy=[true;3]` with sink not ready, C_MA
load never woke after predicted store squash, RAR stale
registration never freed, published `sq_empty=true` with a
live store. Post-fix: 7/7.

## Changes

- Parent tick: `rob_head` latched per tid from the composed
  non-spec head notification (same signal LoadUnit latches;
  spec names no external producer — judgment below);
  `rar_full`/`raw_full` read from RAR/RAW callees;
  `dcache_load_pa_rdy` = external load-PA port ready (one
  composed port, all banks); stale masks computed by
  probing LRQ/RAR wait targets, reconstructing queue
  position from age key vs enqueue tip
  (`types::pure::pos_for_age_key`), and reading VSQ
  `entry_live` / VLQ `entry_allocated`. Tick timing
  unchanged (registered through LRQ/RAR commit).
- PSQ frontiers: `retire_ready_pos` (oldest non-granted
  store-byte meta not resident+RAW-complete; placeholders
  and drained form excluded), `psq_cmt_ptr` full-residency
  fold, `stores_to_wb` canWB-not-drained count; `sq_empty`
  drained-form fix; drain frontier holds pre-STA.
  VSQ `resp_frontier_pos` callee (oldest `resp_pending`,
  last-passed form).
- Publication: table written every cycle via `Next`
  (registers one cycle behind facts, PSQ §3.8 form) with
  six frontiers, `psq_cmt_ptr`, `sq_empty`, free counts
  (`free_sq = min(VSQ_free, free_credits)`), and
  `has_stores_to_wb = !sq_empty || !sbuf_empty`.
  `bc_contribution` fired every cycle
  (`iew_has_stores_to_wb` in count form
  `stores_to_wb > 0 || !sbuf_empty`), wired Parent →
  adapter → IEW bridge aggregation → `build_rename_bc`
  free counts, replacing hard-coded 32/32.
  `sbuf_empty` wired L1D §1.17 → adapter registered poll →
  Parent; default sink ties empty (TestbenchInjection
  §3.2) until composed neighbours rebind (last bind wins).
- Retire walk: real `retire_ready_pos`/`resp_frontier_pos`;
  commit heads latched per tid (union, squash-trimmed) and
  walk re-presented every cycle (Parent §3.3 re-run form),
  so a single early commit drains after STA/STD without a
  second commit event. Idempotent via retire pointer.
- Coverage: `lsqv2_census1_clause` coverpoint, 9 bins
  (rob_head C_SO, rar/raw tick, dcache rdy, stale wake,
  RAR stale free, publication values, bc/sbuf, retire hold
  single-commit, breaker head-sparing), illegal bin
  breaker victim at rob head; closure test asserts no
  unhit bin.

## HW price

No common-case merge-point deferral. Tick/publication are
registered status (existing discipline); stale masks are
parallel liveness wiring in hardware form, bounded probe
scans in the model (LRQ+RAR capacity, O(1) per entry, no
window scan). bc is a level contribution on existing
backward-control aggregation; no datapath/CAM added for
rare cases. FO4 high tier: no new combinational path into
selection beyond existing tick consumption.

## Judgment calls (strikeable)

- `rob_head` producer: spec set names no external producer;
  latched from non-spec head notification. Stale value
  after head advances to a non-memory instruction names a
  retired memory rob and cannot alias a live entry at
  composed widths; C_SO/breaker victims are loads and
  receive the notification at head.
- `dcache_load_pa_rdy`: per-bank distinction does not exist
  at the Parent boundary; all banks share the one external
  port ready. Adapter queueing may keep it asserted in the
  composed core — consumer form, not a Parent constant.
- Stale masks computed in Parent (not child-to-child commit
  reads) to keep frontier timing/order discipline.
- `has_stores_to_wb` published in SQ-not-empty form, bc in
  count form; Parent §3.4 states both, kept distinct.
- `sq_empty` barrier arm: zero-byte placeholder meta
  excluded (its `barrier_processed` fact is VSQ state the
  PSQ scan does not carry); placeholder alone reads empty.
- Commit-head latch capacity is the existing
  `VSQ_RETIRE_HEADS_MAX` union; overflow heads beyond the
  latch are dropped (adapter sends ≤4/event and the walk
  advances as frontiers clear).

## Residuals

- `resp_pending` has no composed producer (set/clear callees
  only); resp frontier fold is truthful but normally reads
  tip. Producer wiring is a later slice.
- Publication rows outside slice scope (`psq_resv_ptr`,
  `sc_verdict_pending`, `nc_sc_held_dests`, `mb_free_count`)
  not added; `read_published` still has no composed
  consumer (mesh readers are the bc/retire paths above).
- LoadUnit s2 `rar_full`/`raw_full` read form (Parent
  §1.2a) not added; s2 nack path unchanged.
- Commit interrupt gate consumer of `iew_has_stores_to_wb`
  not found in code; bc carries it to IEW aggregation only.
- Commit/push owed on owner word.

## Census count update

Baseline 148 groups: 22 covered / 108 partial /
11 verification-gap / 7 implementation-absent. Slice 1
closes the two implementation-absent groups (status tick,
publication) to partial — implemented with composed
coverage, residuals above keep them short of covered:
**148: 22 / 110 / 11 / 5**.

## Verification

Release, locked, whss5: `lsqv2_uvm` 59/59 (incl. census1
7/7 and closure), directed LSQ suites
(queues/pipelines/integration/foundations/ledgers/
store_vec/paired_neighbour) 46/46,
`o3_core_cachehier_tb` 8/8 (`--test-threads=2`).
`tools/run_gates.sh` exit 0 (INDEX 187/0, generated lint
pass, STE100 0 errors). Re-verified after orphaned-agent
handoff: one missing `LsqBackwardContrib` import in
`o3_control.rs` fixed, all counts above reproduced.
Ratchet/UVM framework issue: none observed in this slice
(phase rules — callee/commit make no interface calls —
shaped the adapter sbuf poll; worked within them).
