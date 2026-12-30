---
kind: landing
date: 2026-12-30
topic: lsqv2-deviation-resolution
queue-id: DEV-S3
blocks: [LSQv2_LoadQueueRAR, LSQv2_LoadUnit, LSQv2_LSQParentCL]
supersedes: []
---

# DEV-S3 landing — delete `include_anchor` RAR arm, rename surviving bit `boundary_prev`

Ruling source: semi-auto-ruled (Category B, parameter: remove
unused; no interface widening), judgment J1 (surviving boundary
bit renamed `boundary_prev`, not deleted), per
`adjudication_2026-12-30-lsqv2-deviation-grill.md`. Plan:
`docs/plans/2026-12-30-lsqv2-deviation-implementation-plan.md`
DEV-S3. No spec edit. No Commit interface semantics change.
Landed in working tree only, on top of the uncommitted
DEV-S1+DEV-S2 stack at `304245e`; not committed, not pushed
(owner word owed, exact file list in the session report). The
untracked `=` file was left untouched.

## Defect (audit A2)

The RAR `include_anchor` arm (`e.rob_idx == req.rob_idx` in
the violation query) can never fire per-uop: a violation
requires a younger entry, and a younger sibling uop holds
`rob_idx = anchor + 1`. RAR therefore always presented the
exclusive `flushAfter` arm, which is the spec-correct single
arm (RAR §3.4, Block I14: the boundary form is distinguished
on `violation_signal.kind` alone, no anchor qualifier
exists). The dead bit was nevertheless produced in RAR and
carried through LoadUnit s3, the Parent violation signal, the
core adapter, and `IEWCommitLsqSquash` into Commit. Worse,
the same field name carried the live RAW-nuke / LRQ-breaker
include-self squash semantics (Parent hard-set `true`), so a
naive field deletion would have broken those arms.

## Changes

- `src/cl/lsq_v2/rar.rs`: `RarResp` drops the producer field;
  the query's `e.rob_idx == req.rob_idx` arm is deleted. The
  response carries the violation bit only.
- `src/cl/lsq_v2/load_unit.rs`: `LoadLaneS3Out` drops the
  `rar_include_anchor` carriage; s3 sets `rar_violation` only.
- `src/cl/lsq_v2/parent.rs`: `ParentViolationSignal`'s bit is
  renamed `boundary_prev` with kind-derived documentation.
  The Parent sets it by kind: `false` at the RAR s3 feed
  (always exclusive `flushAfter` per-uop), `true` at the
  RAW-nuke and LRQ-breaker hard-set sites (unchanged values).
- `src/cl/types.rs`: `IEWCommitLsqSquash` field renamed
  `boundary_prev`; the doc now states the kind-derived form
  (true RAW/breaker inclusive, false RAR exclusive). The
  empty constant keeps `true`.
- `src/cl/lsq_v2/core_adapter.rs`: carriage renamed;
  `next_pc` selection unchanged in form (inclusive boundary
  re-executes the anchor pc, exclusive resumes at the
  successor pc).
- `src/cl/commit.rs`: boundary derivation reads
  `lsq.boundary_prev` (one identifier; derivation, polarity,
  and every consumer unchanged — no Commit interface
  semantics change).
- `tests/lsqv2_queues.rs`: the intra-instruction pin
  (younger entry at the anchor's own `rob_idx`, impossible
  per-uop) is reworked to the per-uop sibling form: anchor
  rob 9, younger released entry rob 10 = anchor + 1, violation
  fires with no anchor qualifier on the response. Test
  renamed `rar_born_released_nc_exempt_exclusive_flush_after_per_uop`.
- `tests/lsqv2_pipelines.rs`: RAR response stimulus and s3
  assertion drop the deleted carriage.
- `tests/commit.rs`: field rename, plus a paired directed
  test `test_commit_lsq_squash_boundary_prev_exclusive_vs_inclusive`:
  exclusive form (anchor seq 2, `next_pc` successor) keeps
  the anchor, which retires after completion, with
  `squash_boundary_prev = false` and `squash_seqnum` at the
  anchor; inclusive form (`next_pc` anchor pc) squashes the
  anchor, `squash_boundary_prev = true`, `squash_seqnum` at
  the predecessor, only the older uop retires. Redirect pc
  equals the carried `next_pc` in both arms.
- `tests/lsqv2_uvm.rs` (DEV-S1/S2 environment extended):
  load-execute / D-Cache-load-resp / snoop / violation-ack
  agents, violation and load-PA monitor taps, DEV-S3 directed
  scenarios and a clause coverpoint (below).

HW price (audit A2): negative — 1 bit deleted from the RAR
response and LoadUnit s3 carriage, the RAR CAM equality input
deleted; the surviving bit is a rename. No new field or CAM;
bandwidth untouched; no common-case merge-point deferral.

## Red evidence (before the fix)

Test edits landed first, on the pre-fix tree (DEV-S1+S2 stack
plus the new DEV-S3 tests):

- `cargo test --release --locked --test lsqv2_uvm viol`:
  compile red, 3x `error[E0609]: no field boundary_prev on
  type &ParentViolationSignal` — the kind-derived boundary
  form did not exist under its ruled name.
- `cargo test --release --locked --test commit boundary_prev`:
  compile red, 2x `error[E0560]: struct IEWCommitLsqSquash
  has no field named boundary_prev`.
- The reworked queues pin and the pipelines assertion passed
  pre-fix: per-uop RAR behavior was already exclusive, which
  is exactly the audit finding — the arm was dead carriage,
  and the defect was the producer/carriage plus the
  impossible intra-instruction pin, not live boundary
  behavior. No behavioral red exists for a dead arm; the red
  is the ruled form's absence.

## Verification (after the fix, exact configuration)

All on whss5, release profile, locked dependencies:

- `cargo test --release --locked --test lsqv2_uvm` — 16
  passed, 0 failed (6 DEV-S1 directed + DEV-S1 closure +
  4 DEV-S2 directed + DEV-S2 closure + 3 DEV-S3 directed +
  DEV-S3 closure).
- `cargo test --release --locked --test lsqv2_queues` — 3
  passed, 0 failed.
- `cargo test --release --locked --test lsqv2_pipelines` —
  3 passed, 0 failed.
- `cargo test --release --locked --test commit` — 4 passed,
  0 failed (includes the paired boundary test).
- `grep -rn include_anchor src tests` — zero hits.
- Gates: `tools/run_gates.sh` passed (record gate, generated
  lint, STE100; exact counts in the session report). The
  gates check record frontmatter/index, generated lint, and
  STE100 over the migrated spec set; they do not check LSQ
  behavior or coverage.
- No cosim ELF run: DEV-S3 plan verification is the targeted
  suites above; the UVM suite is the owner-rule addition. One
  pre-existing lib warning (`pl2_chi.rs` dead field) is
  unrelated.

## Coverage

DEV-S3 clause coverpoint 4/4 bins hit, no waivers
(`lsqv2_dev_s3_viol_clause`, 4 samples):

- `rar_3_4_flush_after_exclusive_boundary`: younger sibling
  load (rob 3) executes and registers, snoop releases its
  line, older anchor load (rob 2) executes the same line;
  exactly one presentation, kind `rar_flush_after`, anchored
  at rob 2 with its pc, `boundary_prev = false`.
- `block_i14_rar_anchor_result_preserved`: the anchor's
  scalar result is observed on the response port across the
  flush.
- `parent_3_5_raw_nuke_inclusive_boundary`: older store
  unresolved, younger load executes speculatively and
  completes, store STA lands on its line; exactly one
  presentation, kind `raw_nuke`, anchored at the load,
  `boundary_prev = true`.
- `lrq_3_9_breaker_victim_under_full_stalled`: LRQ filled
  (24 entries), one uncommitted IO/device entry at rob 5 not
  at rob_head, `gen_stalled` asserted; exactly one breaker
  presentation anchored at the victim (rob/sre_id/lq_idx
  checked).

Illegal bins `rar_inclusive_boundary`,
`raw_exclusive_boundary`, `breaker_exclusive_boundary` name
the polarity defect signatures; none hit. The breaker
illegal bin is not reachable in the current environment
(below) and is kept as the named signature.

Scope honesty: the squash range itself (anchor survives /
younger squashed) and redirect `next_pc` are Commit's
(Commit §3.7) and are checked paired in `tests/commit.rs`,
not in the UVM environment; the UVM checks the Parent
presentation (kind, anchor identity, boundary polarity) and
anchor-result preservation at the `LsqV2Minimal` seam. The
adapter's `next_pc` selection has no unit seam below the
composed core (it needs a composed LQ entry matching the
violation), so it is covered by the rename-only diff plus
the commit pc check given each `next_pc` form, not by an
end-to-end adapter test. The breaker Parent presentation is
not driven: composed detection cannot fire today (Parent
status tick hard-sets `gen_stalled` false) and the Parent
feedback port has exactly one calling action (the LRQ), so
testbench injection violates unique-call-site (elaboration
error observed). The Parent hard-set `boundary_prev = true`
for `breaker` is the same form as the `raw_nuke` arm
verified end-to-end here.

## Judgment calls (strikeable)

- Breaker directed scenario at the LRQ seam instead of the
  Parent presentation seam, for the scope reasons above; the
  bin is named for what it checks
  (`lrq_3_9_breaker_victim_under_full_stalled`), not for the
  Parent form. The `gen_stalled` hard-false in the Parent
  status tick is a pre-existing composed-detection gap,
  flagged here, not fixed in DEV-S3 (remove-unused + J1
  scope); it needs its own slice/ruling.
- Commit paired test added beyond the plan's rename-only
  commit touch: it is the owed paired exclusive/inclusive
  boundary + `next_pc` check at the seam that owns the
  squash range.
- RAR UVM stimulus uses the younger sibling at anchor + 1
  (rob 3 vs anchor rob 2), the per-uop form of the deleted
  intra-instruction arm, so the scenario discriminates the
  single exclusive arm from any revived anchor qualifier.

## Restatement sweep

`grep -rn include_anchor src tests` is zero after the fix.
Historical docs hits remain, exempt and unedited:
`docs/adr/ADR-0005-hw-ordering-tag-and-debug-seqnum.md:46`,
`docs/plans/2026-12-26-lsqv2-implementation-plan.md:25`,
`docs/plans/2026-12-29-lsqv2-scalar-cutover-plan.md:87`,
`docs/plans/2026-12-30-lsqv2-deviation-implementation-plan.md:68`,
`docs/records/landing_2026-12-26-lsqv2-phase2-cutover.md:27`,
`docs/records/landing_2026-12-30-lsqv2-deviation-resolution.md:22`,
`docs/records/adjudication_2026-12-30-lsqv2-deviation-grill.md`
(lines 34, 45, 125, 158), and the landed LSQ-4 row in
`docs/queue.md`. The DEV-S3 queue row is removed with this
record. Spec text carries no `include_anchor` hit (RAR §3.4
and Block I14 already state the single arm).

## Carried flag (owed, not edited here)

PSQ spec §1 (scalar-stores paragraph) still says "The
issuing pass presents the high line first", against PSQ
§3.1 and StoreUnit §3.6 #2 low-first — flagged in the
DEV-S1 landing record, carried through DEV-S2, carried
forward here unedited under the DEV-S3 no-spec-edit scope.
Owed: a spec-land conformance edit in a later slice.

## Plan versus actual

Plan DEV-S3 items all landed: RAR producer and carriage
deleted (RAR always exclusive `flushAfter` per-uop),
surviving RAW-nuke/breaker bit renamed `boundary_prev` with
the Parent setting it by kind, no Commit interface change,
intra-arm pins reworked, paired RAR-exclusive / RAW-inclusive
boundary plus `next_pc` checked at the Commit seam,
targeted suites green. Additions beyond the plan text: the
UVM environment extension (owner rule, superseding the
plan's "no LSQ UVM environment exists" note), the commit
paired test, and the LRQ-seam breaker scenario with the
`gen_stalled` gap flagged, each named above. Queue row
DEV-S3 removed with this record; records INDEX regenerated
by the gate script.
