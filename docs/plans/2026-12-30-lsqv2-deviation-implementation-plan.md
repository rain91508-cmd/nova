---
kind: implementation-plan
date: 2026-12-30
topic: lsqv2-deviation-resolution
record: docs/records/adjudication_2026-12-30-lsqv2-deviation-grill.md
blocks: [LSQv2_LSQParentCL, LSQv2_LoadUnit, LSQv2_StoreUnit, LSQv2_MergeBuffer, LSQv2_VectorLSQ, MemIQCL, ReadOperandMemCL, IEWCL]
---

# Implementation plan — LSQv2 code deviation slices DEV-S1 to DEV-S6

Rulings: `adjudication_2026-12-30-lsqv2-deviation-grill.md`
(human-ruled H1–H4, semi-auto-ruled Category B). Audit
baseline `052ff93`; local main fast-forwarded to `781a1fa`
(precondition done). Queue rows DEV-S1 to DEV-S6 in
`docs/queue.md`; queue state column is the progress tracker.
Resume from this plan plus queue; reconcile plan versus
actual in each landing record.

Standing rules: one slice per mechanism; `parent.rs` is
touched by nearly every slice, so same-file slices serialize
in order DEV-S1 to DEV-S6. TDD red test at the spec seam
first, expected values from spec text; checker per defect;
landing record per slice naming ruling source
(`human-ruled` versus `semi-auto-ruled` plus deciding rule).
Commit and push only on explicit word, exact file list
proposed first, grant per instance. Short verification only
unless the owner words a long run: targeted
`cargo test --release --locked --test lsqv2_<name>`, one
representative `--cosim` ELF per failure class (vec_lsu),
Ratchet `check.sh` pre-push. Long runs (full cargo, ACT4,
riscv-tests, benchmarks, random sweeps) need explicit word.
FO4 high tier 8–10 (H4): registered lane ready; a common-case
merge-point deferral surfaces for ruling, never silent.
Stop and ask if the spec proves functionally wrong or a fix
implies large unmandated HW cost; an unsound half of a ruled
option lands the sound half, stops, names the boundary.
No LSQ UVM environment exists; block tests plus cosim only.

## DEV-S1 — Cross-line low-first + STD completeness (high)

Semi-auto-ruled (spec stands, V8); judgment J3 vector arm.
Files: `src/cl/lsq_v2/store_unit.rs`, `parent.rs` (STD form),
`psq.rs` (completeness callee), tests. No spec edit.
Work: presentation swap lo-first (exchange latch contents,
rename hold); STD form keys on completeness query
`addr_arrived_cnt >= ps_ls_elem_latched`, park on partial
chain, scalar and vector arms.
Red tests owed: cross-line 4B store drain lo-to-hi byte
split; STD before / partial-window / after (partial window
is the hang regression); invert the hi-first pin in
`lsqv2_pipelines`.
Verify: `lsqv2_pipelines`, `lsqv2_integration`,
`lsqv2_store_vec` targeted; one cosim ELF.

## DEV-S2 — `fs_idx` range identity, delete pc shadow (medium)

Semi-auto-ruled (ADR-0011). Files:
`src/cl/lsq_v2/vector_lsq.rs`, `parent.rs`,
`tests/lsqv2_store_vec.rs`. No spec edit.
Work: sibling inherits `fs_idx` iff
`rob_idx == base + uop_idx` (`age_key` form, not hard mask);
delete 64-bit pc latch and equality at both latch sites.
Red tests owed: re-base shared-`rob_idx` pins to per-uop;
same-pc different-base reject; wrap base; parent-level
inherit test (gap).
Verify: `lsqv2_store_vec`, `lsqv2_integration` targeted.

## DEV-S3 — Delete `include_anchor` RAR arm (low-medium)

Semi-auto-ruled (remove unused); judgment J1 rename.
Files: `rar.rs`, `load_unit.rs`, `parent.rs`,
`core_adapter.rs`, `types.rs`, `tests/lsqv2_queues.rs`,
`tests/lsqv2_pipelines.rs`, `tests/commit.rs`. No spec edit.
Work: delete RAR producer and carriage (RAR always exclusive
flushAfter per-uop); rename surviving RAW-nuke / breaker
boundary bit `boundary_prev`, Parent sets by kind; no Commit
interface change.
Red tests owed: rework intra-arm pins impossible per-uop;
paired RAR-exclusive / RAW-inclusive boundary plus `next_pc`
end-to-end (gap).
Verify: `lsqv2_queues`, `lsqv2_pipelines`, `commit` targeted.

## DEV-S4 — DEV-07 coupled free mechanisms (high)

Human-ruled H1 collapse; semi-auto F1/F3/F4; judgment J2.
Files: `parent.rs`, `merge_buffer.rs`,
`tests/lsqv2_integration.rs`, `tests/lsqv2_store_vec.rs`;
spec fold: Parent/MergeBuffer presentation guarantee (H1).
Work, one coupled slice: owner bit latch (`sib_total` present
at latch site, unlatched today); commit-release of last
surviving sibling only (F1); squash-no-survivor free with
owner promotion; delete MergeBuffer bulk squash free in the
same slice (F2); lossless free delivery with retention
(batch depth 4 below commit width 8, discarded `try_call`
leaks) and alloc `ok:false` NACKs whole dispatch (F3);
exactly-once by construction, payload stays `(tid, fs_idx)`
(F4, J2); delete external `fault_state_free` callee.
Red tests owed: last-sibling-only free; no realloc under live
siblings; partial-squash promotion; no-survivor free;
fault-retire and interrupt under presentation guarantee;
8-free burst lossless; bulk squash drain; table-full NACK;
double-free alias; arm-by-shape coverage bins.
Verify: `lsqv2_integration`, `lsqv2_store_vec` targeted;
one cosim vec_lsu ELF; spec gates after fold.

## DEV-S5 — Pipeline matching (DEV-08 d′′)

Human-ruled H2, H3, H4. Sub-slices in order; each lands
green before the next; same-file parts serialize.
Files: `mem_iq.rs`, `read_operand.rs`, `iew.rs`,
`fu_pool.rs`, `core_adapter.rs`, `parent.rs`,
`load_unit.rs`, `store_unit.rs`, tests; spec folds: lane
contract (H2), `alloc_slot` producer conformance (H3,
MergeBuffer/VectorLSQ statements to Parent W31 form,
VectorLSQ keeps `fs_idx` echo).
- S5a MemIQ per-lane select: oldest ready per pipeline class
  (scalar load, scalar STA, vector load, vector store);
  blocked class unissued, retry next cycle, other classes
  proceed; registered lane ready (H4), no combinational
  ready chain into age-matrix select.
- S5b Operand-read separation: scalar RO lanes matching
  load/STA ports (GPR rs1/rs2, STD data lane as today);
  vector RO lane(s) matching vector load/store entry
  (base/stride scalar, index/data/mask VRF, existing pack).
  RF read ports and bypass comparators per lane; squash and
  completion accounting per lane.
- S5c Lane backpressure and skid: valid/ready RO to FUPool
  to adapter to LSQ entry per lane; LSQ pending latch as
  lane skid, consumed only when plan drained or killed;
  squash kills held valids; no credit counter.
- S5d Deletions and collisions: delete `vec_busy` query,
  adapter latch and cooldown; verify FENCE/barrier gate
  coverage, store replay reroute (MemIQ STA deallocs at
  issue), STD+STA pairing and `mb_index` carriage under lane
  form; zero-participation load must not overwrite active
  plan.
Red tests owed (zero exist today): back-to-back 2-cflow
load/store interval equals cflow count; 1-cflow no +2 tax;
zero-participation behind active plan; squash release of
held lane; scalar past blocked vector; store replay;
FENCE-to-vector ordering; STD+STA pairing.
Verify: targeted lsqv2 suites per sub-slice, `mem_iq` /
read-operand / IEW suites; one cosim vec_lsu ELF; spec
gates after folds. Merge-point deferrals surface per H4.

## DEV-S6 — Sampled shadows C-M1 (low-medium)

Semi-auto-ruled (spec stands). Files: `parent.rs`,
`core_adapter.rs`, dispatch consumer check, tests.
No spec edit.
Work: delete `state_mb_free_shadow` accept gate (false
reject, adapter silently drops) and
`state_free_credits_shadow` response path; combinational
`free_credits`, response equals admission; dispatch shadows
and resync cooldown bubbles removed or justified against
spec.
Red tests owed: same-cycle free-to-admit; response equals
admission (both gaps today).
Verify: `lsqv2_integration`, `lsqv2_ledgers` targeted.

## Closure

Each slice: landing record, queue row removed only when its
closing record exists, records INDEX regenerated, gates run
and named with what they do not check. Series closes when
DEV-S1 to DEV-S6 land and the consolidated deviation ledger
dispositions read closed.
