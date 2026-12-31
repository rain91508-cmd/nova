---
kind: landing
date: 2026-12-30
topic: lsqv2-deviation-resolution
queue-id: none
blocks: [LSQv2_LoadQueueReplay, LSQv2_LSQParentCL]
supersedes: []
---

# Residual breaker landing — `gen_stalled` derived in the LRQ from generation refusal

Ruling source: semi-auto-ruled (contradiction: spec stands;
remove unused carriage). LRQ §3.9 defines the stalled
thread: "A thread is stalled when its generation is held by
`free_count == 0`." Parent §3.5: "A breaker request comes
from the LRQ. Detection and selection are LRQ §3.9's." LRQ
§1.2 status reads list no stalled-thread input, and
`free_count` is LRQ-internal (§1.2, §3.8). The code instead
carried a `gen_stalled` bitmap on the Parent status tick,
hard-set `[false; NT]` in the Parent, so composed breaker
detection could never fire. This closes the residual
carried in `landing_2026-12-30-dev-s3-include-anchor.md`
(judgment calls) and
`landing_2026-12-30-dev-s6-sampled-shadows.md` (Residuals).
No queue row existed for the residual and none was added:
the queue holds open work only, and this record is the
closure. No spec edit. Landed in working tree only on
`main` `ab9e167`; not committed, not pushed (owner word
owed). The untracked `=` file was left untouched.

## Defect

`LrqStatusTick.gen_stalled` was the detection gate at LRQ
step (5b), and its only producer, the Parent status tick,
hard-set it false. The LRQ-seam DEV-S3 scenario fired only
because the testbench injected `gen_stalled: [true]` into
the status tick — a seam no composed producer drives. In
the composed core a full LRQ with a held generation and a
class-1 or class-2 victim produced no breaker presentation,
so the §3.9 liveness escape (§3.8) was dead.

## Changes

- `src/cl/lsq_v2/lrq.rs`: `gen_stalled` deleted from
  `LrqStatusTick` and its default. `generation_alloc`
  derives the stalled-thread bitmap from its own refused
  tail (items past the accepted prefix, valid, `tid < NT`)
  into a layer-1 `pending_gen_stalled` buffer; detection
  step (5b) consumes it every pass, fired or not, and gates
  the existing rotation/victim scan on it. The bitmap is
  never latched: it names this cycle's refused generation
  only, so a source that stops presenting cannot fire the
  breaker. Sources hold and re-present a refused cflow
  (§3.1, §3.8; the Parent replay-generation queue
  re-presents staged items until accepted), so a persistent
  jam re-presents the refusal until detection fires or a
  slot frees.
- `src/cl/lsq_v2/parent.rs`: the hard-set
  `gen_stalled: [false; NT]` line deleted from the status
  tick. No other Parent change; the breaker feedback path
  (kind `breaker`, `boundary_prev = true`, exempt from
  class-pending, non-training, Parent §3.5 rule 6) already
  existed and is now reachable composed.
- `tests/lsqv2_uvm.rs`: residual breaker scope (below).
  The DEV-S3 LRQ-seam scenario no longer injects a stalled
  bitmap; it fills the LRQ, checks no firing while no
  generation is held, then presents a generation the full
  LRQ refuses. New composed scenario and coverage
  coverpoint `lsqv2_residual_breaker_clause`.
- `tests/lsqv2_queues.rs`: status-tick construction drops
  the deleted field (one line).

HW price (rare-case rule, FO4 high tier 8–10): negative
carriage — NT bits deleted from the status tick. The
refusal-tail OR (at most `MAX_FLOW_NUM` items, tid decode
into NT bits) is roughly 4–5 FO4, computed in parallel with
the existing `free_count == 0` detection gate and feeding
only the rare-case detection enable; it is not in the
common generation-accept path (the accept prefix and
response are computed before it and unchanged) and adds no
field, CAM, or architectural state (the pending buffer is
the layer-1 form of a combinational signal from the
presented batch). No common-case merge point moves.

## Red evidence (before the fix)

Test edits landed first, on the pre-fix tree at `ab9e167`
(status tick still carried `gen_stalled`, set false, as the
Parent producer did):

- `cargo test --release --locked --test lsqv2_uvm breaker`
  — 0 passed, 3 failed:
  - `lsqv2_uvm_breaker_victim_under_lrq_full_stalled`:
    `exactly one breaker presentation expected, left: 0,
    right: 1` — LRQ full, class-1 IO/device victim resident,
    generation presented and refused, no firing.
  - `lsqv2_uvm_breaker_composed_parent_presentation`:
    `composed breaker never presented: LRQ full (allocated
    4), fifth load generation held, no violation in 120
    cycles (LRQ 3.9, Parent 3.5)`.
  - `lsqv2_uvm_residual_breaker_coverage_closure`: same
    LRQ-seam failure as the first.
- The no-fire legs (full LRQ, no held generation, both
  seams) passed pre-fix and post-fix: full alone is not
  the trigger, which discriminates this fix from a naive
  `free_count == 0`-only detection.

## Coverage

`lsqv2_residual_breaker_clause` 3/3 bins hit, no waivers,
illegal bin `breaker_fire_without_held_generation` not hit:

- `lrq_3_9_no_fire_full_without_held_generation`: sampled
  at both seams after the full-LRQ no-firing checks.
- `lrq_3_9_breaker_class1_on_generation_refusal`: LRQ seam,
  24 entries filled, uncommitted IO/device victim at rob 5
  not at `rob_head`; one refused generation presentation
  fires exactly one breaker anchored at rob 5 (sre_id and
  lq_idx checked). The DEV-S3 viol-clause bin
  `lrq_3_9_breaker_victim_under_full_stalled` is sampled by
  the same scenario.
- `lrq_3_9_class2_parent_3_5_breaker_composed_inclusive`:
  composed small-LRQ subsystem (LRQ 4) through Parent ports
  only. An unresolved older store holds four loads in C_MA
  replay residence (class-2 blocking waiters, LRQ full); a
  fifth load's replay generation is held against the full
  LRQ and re-presented by the Parent queue. The Parent
  presents kind `breaker` anchored at the oldest blocking
  waiter (rob 2, sre_id 0) with `boundary_prev = true`;
  every logged presentation is that same victim (one
  firing, sticky until ack).

Scope honesty: the composed geometry is LRQ 4, below the
spec `LRQSize ≥ MaxFlowNum` configuration bound (Block
§2.6), because at the minimal tier (LRQ 24, VLQ 24) a 25th
load cannot insert, so no held generation can be presented
from Parent ports alone. The mechanism under test —
refusal-derived stalled bitmap, class-2 selection, Parent
presentation — is size-independent; the LRQ-seam scenario
covers the spec geometry (24) for class 1. Stimulus
synchronization peeks LRQ occupancy only; checks are on
the sink-observed Parent presentation. The squash range
itself remains Commit's (Commit §3.7), checked paired in
`tests/commit.rs` under DEV-S3.

## Verification (after the fix, exact configuration)

All on whss5, release profile, locked dependencies:

- `cargo test --release --locked --test lsqv2_uvm breaker`
  — 3 passed, 0 failed.
- `cargo test --release --locked --test lsqv2_uvm` — 49
  passed, 0 failed, 0 ignored.
- `cargo test --release --locked --test lsqv2_queues` — 3
  passed, 0 failed.
- `cargo test --release --locked --test lsqv2_pipelines` —
  3 passed, 0 failed.
- `cargo test --release --locked --test lsqv2_integration`
  — 12 passed, 0 failed.
- `cargo test --release --locked --test commit` — 4
  passed, 0 failed.
- `cargo test --release --locked --test
  o3_core_cachehier_tb -- --test-threads=2` — 8 passed, 0
  failed (ELF tests through the cache hierarchy).
- `grep -rn gen_stalled src tests` — only the LRQ-internal
  derivation (`pending_gen_stalled` and its two uses); no
  status-tick field or producer remains.
- Gates: `tools/run_gates.sh` passed (record gate with
  INDEX regeneration, generated lint, STE100). The gates
  check record frontmatter/index, generated lint, and
  STE100; they do not check LSQ behavior or coverage.
- Ratchet/UVM framework issue: none observed. The
  `Pending<[bool; NT]>` layer-1 buffer follows the existing
  `o3_control` precedent; no unique-call-site or elaboration
  issue. Pre-existing lib warnings (11, including
  `pl2_chi.rs` dead field) are outside this slice.

## Judgment calls (strikeable)

- Stalled bitmap derived inside the LRQ from the refusal
  tail, rather than computed in the Parent and carried on
  the status tick (which would need a previous-cycle latch
  in the Parent, because the tick is sent before the joint
  generation router in the same pass, plus a stale-bit
  clear discipline). The LRQ-internal form is the spec
  form: detection is the LRQ's, `free_count` and the
  refusal are LRQ-internal, and §1.2 lists no such read.
- No latch: detection consumes this cycle's refusal only.
  A partial accept that fills the last slots and refuses a
  tail therefore fires on the source's next re-presentation
  (the free list commits after detection in the existing
  pass order), one cycle later than the filling refusal.
  Rare-case latency only; spending datapath on same-pass
  effective-free accounting was rejected under the
  rare-case rule.
- Composed scenario at LRQ 4 geometry, for the scope
  reasons above, instead of a 24-entry composed fill that
  Parent ports cannot present a held generation against.

## Residuals (carried, not touched)

- The Parent status tick still hard-sets `rob_head` to
  `[0; NT]` (and `rar_full`/`raw_full` false,
  `dcache_load_pa_rdy` true). Breaker head-sparing
  therefore compares against rob 0 composed, not the
  published ROB head (Parent §3.4). Pre-existing, outside
  this residual item; the composed scenario's victim
  (rob 2) does not discriminate it. It needs its own slice.
- Commit/push of this slice on owner word. The untracked
  file named `=` was not touched.
