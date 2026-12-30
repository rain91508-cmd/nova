---
kind: landing
date: 2026-12-30
topic: lsqv2-deviation-resolution
queue-id: DEV-S2
blocks: [LSQv2_VectorLSQ, LSQv2_LSQParentCL]
supersedes: []
---

# DEV-S2 landing — `fs_idx` range identity, delete pc shadow

Ruling source: semi-auto-ruled (Category B, already ruled
ADR-0011; interface existence by usage), per
`adjudication_2026-12-30-lsqv2-deviation-grill.md`. Plan:
`docs/plans/2026-12-30-lsqv2-deviation-implementation-plan.md`
DEV-S2. No spec edit. Landed in working tree only, on top of
the uncommitted DEV-S1 stack at `304245e`; not committed, not
pushed (owner word owed, exact file list in the session
report). The untracked `=` file was left untouched.

## Defect (audit A1)

Sibling `fs_idx` inheritance keyed on
`rob_idx == latched || pc == latched` at both latch sites
(VectorLSQ dispatch latch, Parent shadow). Per-uop ROB makes
a sibling's `rob_idx = base + uop_idx`, so the rob arm never
fired and the 64-bit pc arm was load-bearing for every
multi-uop vector load. Pc is not injective: a `uop_idx > 0`
accept against a previous same-pc instance's latch (loop
iteration, mid-spread squash/redispatch, failed sibling-0
alloc) silently inherited the wrong fault record, defeating
VectorLSQ's protocol assert. Correct only by serial-dispatch
scheduling accident. VectorLSQ §2/§3.1 #2 and ADR-0011 state
range identity: match iff `rob_idx == base + uop_idx`, "No
`pc` matching exists."

## Changes

- `src/cl/lsq_v2/vector_lsq.rs`: `FsIdxLatch` drops the 64b
  `pc` field (latch is now {valid, base `rob_idx`, `fs_idx`},
  the §2 shape). Both match sites — same-cycle pending-accept
  scan and the latched-entry assert — compare
  `req.rob_idx == age_key(base + uop_idx, rob_id_w)` (ring
  form, no hard mask). `VecAcceptUopReq` drops its `pc`
  carriage field, whose only consumers were the two deleted
  equality arms.
- `src/cl/lsq_v2/parent.rs`: `state_fs_pc_shadow` (64b x NT)
  and every write/clear of it deleted (dispatch latch update,
  squash clear, tick latch). The inherit arm compares
  `il.rob_idx == age_key(cur_fs_rob + uop_idx, rob_id_w)`,
  guarded on a live latched `fs_idx`; a mismatch presents
  `MB_FS_IDX_NONE` on `alloc_slot`, which protocol-asserts
  loud instead of inheriting. Both `VecAcceptUopReq`
  constructions drop `pc`.
- `tests/lsqv2_uvm.rs` (DEV-S1 environment extended): load
  dispatch agent (`insert_load`) and MergeBuffer handle
  added; DEV-S2 directed scenarios and a clause coverpoint
  (below).
- `tests/lsqv2_store_vec.rs`: shared-`rob_idx` pin re-based
  to per-uop (sibling 1 `rob_idx` 7 -> 8 = base 7 + 1; the
  following store uop 8 -> 9 so it stays younger than both
  siblings); `pc` fields dropped from accept requests.
- `tests/lsqv2_integration.rs`: same-cycle sibling pin
  re-based to per-uop (`rob_idx` 3 -> 4 = base 3 + 1). This
  file is outside the plan's DEV-S2 file list; the pin was
  the same shared-`rob_idx` form and the ruled identity
  cannot pass it, so the re-base lands here and is flagged
  as a judgment call.

HW price (audit A1): negative — 64b latch x2 sites plus 64b
equality deleted; `base + uop_idx` in `rob_id_w` bits plus
ring equality added. No new field or CAM; bandwidth
untouched; no common-case merge-point deferral.

## Red evidence (before the fix)

`cargo test --release --locked --test lsqv2_uvm fs_idx` on
the pre-fix tree (DEV-S1 stack plus the new DEV-S2 tests):
1 passed, 3 failed.

- Correct base+uop with sibling pc varied (identity
  isolation): DUT fault `MergeBuffer::alloc_slot uop_idx>0
  invalid fs_idx` — neither the rob-equality arm (11 != 10)
  nor the pc arm matched, so the sibling presented no
  `fs_idx`. The range identity did not exist.
- Wrap base `0xFFFF`, sibling `rob_idx` 0, pc varied: same
  DUT fault.
- Same-pc different-base (base 30, sibling `rob_idx` 40):
  illegal bin `pc_shadow_inherit` — the sibling silently
  inherited `fs_idx` 0 from the previous instance's latch.
  The defect reproduced.
- Parent-level same-pc inherit passed pre-fix, through the
  pc arm; it is the realistic-form regression guard, not a
  red test.

## Verification (after the fix, exact configuration)

All on whss5, release profile, locked dependencies:

- `cargo test --release --locked --test lsqv2_uvm` — 12
  passed, 0 failed (6 DEV-S1 directed + DEV-S1 closure +
  4 DEV-S2 directed + DEV-S2 closure).
- `cargo test --release --locked --test lsqv2_store_vec` —
  6 passed, 0 failed.
- `cargo test --release --locked --test lsqv2_integration`
  — 12 passed, 0 failed (includes the same-cycle sibling
  dispatch test on the re-based per-uop pin, which exercises
  the same-cycle pending-accept match arm in VectorLSQ and
  the within-cycle Parent shadow).
- Gates: `tools/run_gates.sh` passed (record gate
  indexed=166 topics=37 unindexed=0, generated lint PASS,
  STE100 0 errors / 150 pre-existing warnings over 14
  files). The gates
  check record frontmatter/index, generated lint, and
  STE100 over the migrated spec set; they do not check LSQ
  behavior or coverage.
- No cosim ELF run: DEV-S2 plan verification is the two
  targeted suites above; the UVM suite is the owner-rule
  addition.

## Coverage

DEV-S2 clause coverpoint 4/4 bins hit, no waivers:
`vectorlsq_2_fs_latch_range_identity` (VectorLSQ §2 latch
match, pc varied so only range identity can inherit; both
MergeBuffer slots share one `fs_idx`, `sib_dispatched == 2`
on the one record, latch `fs_idx` equals sibling-0 slot),
`parent_w31_fs_inherit` (Parent W31 `alloc_slot` sibling
presentation, realistic same-pc form, cross-cycle through
the Parent shadow), `vectorlsq_2_fs_latch_wrap_base`
(base `0xFFFF` at `rob_id_w` 16, sibling `rob_idx` 0),
`vectorlsq_3_1_no_pc_matching_reject` (same-pc
different-base sibling protocol-rejects: the run fails with
the `invalid fs_idx` DUT fault and no `pc_shadow_inherit`).
Illegal bin `pc_shadow_inherit` hit only in the red run.
Scope honesty: dispatch identity at the `LsqV2Minimal` seam
only — no load execution, squash/redispatch of a mid-spread
instruction, or multi-thread latch separation (NT=1
environment; per-thread latch arrays are unchanged in
shape). `fs_idx` has no external port at this seam, so
checks peek MergeBuffer slots and the VectorLSQ latch, as
the integration suite does; stimulus goes through the
Parent `insert_load` port only.

## Judgment calls (strikeable)

- `VecAcceptUopReq.pc` carriage deleted with the latch, not
  just the equality arms: its only consumers were those
  arms, and a dead 64b carriage would re-arm the defect
  form. Touches both Parent constructions and the
  store-vec accept requests.
- Parent inherit arm guards on `cur_fs != MB_FS_IDX_NONE`
  in addition to the range match, so a cleared shadow
  (post-squash rob shadow 0) cannot present a stale index;
  outcome on mismatch is unchanged (`MB_FS_IDX_NONE`
  presented, MergeBuffer asserts).
- `tests/lsqv2_integration.rs` per-uop pin re-base (above),
  outside the plan file list.
- Identity-isolation stimulus varies the sibling pc in the
  range-identity and wrap scenarios. A real sibling shares
  the pc; varying it is what makes the tests discriminate
  range identity from pc matching, and §3.1 states no pc
  matching exists. The parent-level scenario keeps the
  realistic same-pc form.
- Queue row DEV-S4's "Blocked by DEV-S2" dropped with the
  DEV-S2 row removal, so the queue frontier reads true.

## Restatement sweep

Anchor terms swept over `src/cl/lsq_v2/` and `tests/`:
`.pc ==` (0 hits in `src/cl/lsq_v2/` after the fix),
`state_fs_pc_shadow` / `cur_fs_pc` (0 hits), `FsIdxLatch`
pc field (deleted; latch shape is the §2
{base_rob_idx, fs_idx}), shared sibling `rob_idx` pins
(store-vec 7/7 and integration 3/3, both re-based; the
queues-suite `uop_idx` items are RAR query items, not
dispatch siblings, and stay). The deviations record's
DEV-02 disposition line is series-closure hygiene (plan
Closure), not edited in this slice.

## Carried flag (owed, not edited here)

PSQ spec §1 (scalar-stores paragraph) still says "The
issuing pass presents the high line first", against PSQ
§3.1 and StoreUnit §3.6 #2 low-first — flagged in the
DEV-S1 landing record, carried forward here unedited under
the DEV-S2 no-spec-edit scope. Owed: a spec-land
conformance edit in a later slice.

## Plan versus actual

Plan DEV-S2 items all landed: range identity in `age_key`
form at both latch sites, pc latch and equality deleted at
both sites, red tests (shared-pin re-base, same-pc
different-base reject, wrap base, parent-level inherit),
targeted suites green. Additions beyond the plan text: the
UVM environment extension (owner rule, superseding the
plan's "no LSQ UVM environment exists" note), the
`VecAcceptUopReq.pc` carriage deletion, and the
integration pin re-base, each flagged above. Queue row
DEV-S2 removed with this record; records INDEX regenerated
by the gate script.
