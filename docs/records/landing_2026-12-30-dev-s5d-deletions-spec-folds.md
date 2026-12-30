---
kind: landing
date: 2026-12-30
topic: lsqv2-deviation-resolution
queue-id: DEV-S5
blocks: [LsqV2CoreBridgeCL, LsqV2ParentCL, LoadUnitCL, StoreUnitCL, MemIQCL, MergeBufferCL, VectorLSQCL]
supersedes: []
---

# DEV-S5d landing — deletions, collisions, spec folds

Ruling source: human-ruled H2 (full pipeline matching, delete
the `vec_busy` query and the adapter latch/cooldown, no credit
counter), H3 (`alloc_slot` producer is the Parent at dispatch
insert, Parent W31 form; VectorLSQ keeps the sibling `fs_idx`
latch echo only), and H4 (registered lane ready, high FO4
tier), per `adjudication_2026-12-30-lsqv2-deviation-grill.md`.
Plan: `docs/plans/2026-12-30-lsqv2-deviation-implementation-plan.md`
DEV-S5 sub-slice S5d only. Landed in working tree only, on top
of the uncommitted DEV-S1 to DEV-S5c stack at `304245e`; not
committed, not pushed (owner word owed). This slice closes
DEV-S5; the queue row is removed with this record.

## Deletions

- `vec_busy` callee deleted from LoadUnit and StoreUnit.
- Adapter `v2_lu_vec_busy` / `v2_su_vec_busy` callers, their
  binds, the `v2_vec_ld_cooldown` / `v2_vec_st_cooldown` state,
  the cooldown decrement/set-to-2, and both launch gates
  (`cooldown == 0 && !vec_busy`) deleted from
  `src/cl/lsq_v2/core_adapter.rs`. Launch sites now carry
  DEV-S5d comments at `core_adapter.rs:1374` (vector load) and
  `core_adapter.rs:1426` (vector store): pacing deleted, the
  lane skid chain holds a launch the Parent cannot accept.
- Grep proof: `grep -rn "vec_busy\|cooldown" src/ tests/`
  returns zero hits. Docs hits are historical only, named:
  the plan, the adjudication record, the deviation ledger
  `deviations_2026-12-27-lsqv2-vector-lsu-cutover.md`, landing
  records S4-S6 cutover, DEV-07, S5a, S5b, S5c, and the
  deviation-resolution record. One live spec hit is the new
  negative statement in the Block §2.3 lane contract ("No
  `vec_busy` query exists. No launch cooldown exists.").

Judgment, strikeable: the adapter exec pending/sent latch is
retained. H2/plan wording says delete the adapter latch, but
S5c made the unsent pending latch part of lane-skid occupancy,
the queue S5d row scoped the deletion to `vec_busy`/cooldown,
and the latch is the sole re-presentation carrier for store
replay (MemIQ STA/STD dealloc at issue) and the FENCE hold.
Deleting it would contradict the S5c skid form. What was
deleted is the pacing latch role: no state paces a launch.

## Collision verdicts (DEV-08 audit)

- FENCE/barrier, load side: covered, no fix. Adapter scalar
  and vector load launch both hold behind an older undrained
  fence store (`is_fence_store && barrier`, `sq_alloc <
  e.sq_snap`). Directed: no vector load launch for 8 ticks
  behind the fence; launch after commit plus non-spec release.
- FENCE/barrier, store side: launch ungated is spec form.
  VSQ §3.6 makes FENCE/aq anchors VSQ-only placeholders;
  ordering is retire walk plus PSQ visibility frontier
  (`st_addr_ready` / `visibility` holds at `barrier &&
  !barrier_processed`). No vector-store launch gate added.
  Directed: vector store behind a fence does not drain before
  its own commit, drains after.
- MemIQ `is_non_spec`: gate existed, release was dead. Select
  eligibility already excluded `is_non_spec` entries, but
  `schedule_non_spec` was a no-op stub, so a producer setting
  the flag would hang the entry. Fixed to the integer-IQ form
  (`src/cl/mem_iq.rs:567`, applied at `mem_iq.rs:819`):
  pending release by `rob_idx`, pair-aware clearing so a split
  STA/STD pair releases together. Residual, named: no
  production producer sets `is_non_speculative` and no caller
  binds MemIQ `schedule_non_spec`; fence routes to the INT
  cluster. That wiring is outside S5d.
- Store replay reroute: bug found and fixed. MemIQ STA/STD
  dealloc at issue, so replay re-presents only through the
  adapter SQ latch. Replay after STA already done in PSQ reset
  `v2_sta_sent` and fired a duplicate STA, which can allocate
  a second PSQ chain and trip the PSQ duplicate-STA release
  assert. Fix: launch-side guard on the existing
  `v2_psq_sta_done` query (`core_adapter.rs:1293` scalar,
  `core_adapter.rs:1455` vector). STA-done scalar marks sent
  without firing; STA-done vector re-presents store-data only.
  A replay-freed victim reports `sta_done == false`, so full
  re-presentation still fires. STD re-presentation stays;
  duplicate STD is idempotent. Residual, pre-existing: replay
  while STA is merely in flight in StoreUnit (not yet
  `sta_done`) can still duplicate STA; `sta_done` alone cannot
  separate that case from a replay-freed victim, and StoreUnit
  has no dedup. Not fixed in S5d.
- STD+STA pairing: preserved, no fix. MemIQ splits the store
  into STA/STD entries with `paired_idx`; the halves travel
  separate lanes, latch independently in the adapter SQ entry,
  and Parent/PSQ pairing is by `vsq_pos`. Directed both
  orders (STD-first store A, STA-first store B): both drain
  own data at own address.
- `mb_index` carriage: Parent pending table is the carrier in
  lane form. The adapter presents `MB_IDX_NONE`; the Parent
  forward path fills `mb_index` from its pending-table record
  matched by `tid`/`lq_idx`; the handle was latched at dispatch
  insert from the Parent `alloc_slot` call. The lane itself
  carries no `mb_index` field. Directed: both launches carry
  `MB_IDX_NONE`, LoadUnit plans carry distinct non-NONE slots.
- Zero-participation: holds at the adapter. Active 2-cflow
  vector load, zero-participation vector load, 1-cflow vector
  load launch one cycle apart; cflow lines 2/0/1, the active
  plan is never overwritten.

## Spec folds

No MemIQ, ReadOperand, or IEW spec files exist under
`docs/spec/`; the lane contract home is the LSQ Block spec and
only LSQ homes were folded/swept.

H2 lane contract, new home `LSQv2_Block_Spec.md` §2.3 (bullet
form): per-class lanes equal to LSQ port counts, operand-read
lane set, valid/ready with one-entry skid per stage, LSQ
pending latch as last skid, registered ready, no combinational
ready path to issue select, blocked class retries next cycle
while other classes issue, no credit counter, no `vec_busy`
query, no launch cooldown, squash kills held valid,
back-to-back vector launch spacing, cflow plan spacing with no
extra bubble, zero-participation skid behavior. Restatements
swept: Parent W2 row (lane valid/ready + skid + squash kill),
LoadUnit `execute_vec_load` row and StoreUnit
`execute_vec_store` row (ready while pending latch and skid
empty, held uop starts on drain/kill). Block execute rows
already state per-cycle port rates; §2.3 is the contract home,
no change there. No contradictory pacing statement existed in
the LSQ specs; LRQ cooldown mentions are the unrelated replay
cooldown.

H3 `alloc_slot` producer, conformed to Parent W31: Parent W31
row strengthened (Parent sole producer at dispatch insert,
admission/allocation atomic, VectorLSQ `fs_idx` echo only).
MergeBuffer: Consumes line, `alloc_slot` caller row, and
producer row now name Parent (Parent W31); the `fs_idx` echo
statement stays. VectorLSQ: Produces line, per-uop products,
`vec_replay` identity, `alloc_slot` port row (marked not
produced here), `vec_exec_context` `mb_index` source, §2
dispatch latch, load admission, and timing row all conformed;
VectorLSQ keeps the sibling `fs_idx` latch echo only, Parent
pending table latches `mb_index` and presents it on
`execute_vec_load`. Block `dest_vec_reg` comment now names the
Parent as the `alloc_slot` caller. TestbenchInjection already
stated the composed Parent fires W31 itself; unchanged.

STE100: changed spec lines checked with
`tools/check_ste100.py --dictionary docs/spec/PROJECT_DICTIONARY.md`,
filtered to S5d-touched lines. Clean except two pre-existing
row findings on lines S5d also touched (StoreUnit row
sentence-too-long in the pre-existing payload text, VectorLSQ
§2 row semicolon in the pre-existing latch text); the lane
contract was put in bullet form to clear paragraph-too-long.
The gates STE100 scope does not include the LSQ block set, so
gates passing alone does not prove these lines clean.

## Red first

`tests/lsqv2_uvm.rs` DEV-S5d adapter seam (plain-Sim
`AdapterEnv`: bridge plus subsystem, tap-observed launches)
and `tests/mem_iq.rs` non-spec test were written before the
code fix. Clean red run, 2026-12-30:

- `lsqv2_uvm dev_s5d`: 8 tests, 4 passed, 4 failed. Vector
  load interval 3 cycles (expected 1), vector store interval
  3, zero-participation launch gaps 3 each (cflow correctness
  itself passed), store replay `sta_cnt 2` (expected 1,
  duplicate STA). Passed pre-fix: fence vector-load gate,
  fence vector-store drain, STD+STA pairing, coverage census.
- `mem_iq dev_s5d`: 1 failed. Issued seqs `[11]`, expected
  `[11, 10]`; the stub release never released the held entry.

Harness notes: replay injection into the composed env is
impossible (Parent is the unique caller of bridge
`v2_recv_store_replay`), so the replay scenario uses a
bridge-only seam with a stub Parent; its pre-fix `vec_busy`
stub binds were removed with the interface. The DTLB responder
must echo `tlb_hint` (StoreUnit matches it). These were harness
fixes, not defect reds.

## Verification

Coverage: coverpoint `lsqv2_dev_s5d_clause`, 8 bins
(`h2_adapter_vec_load_interval_no_plus2`,
`h2_adapter_vec_store_interval_no_plus2`,
`fence_vec_load_gate_holds_until_drain`,
`fence_vec_store_drain_after_fence`,
`store_replay_represent_std_no_duplicate_sta`,
`std_sta_pairing_both_orders_drain`,
`mb_index_parent_pending_table_carriage`,
`zero_participation_adapter_behind_active`), 7 illegal bins
(`adapter_interval_plus2_tax`, `fence_vec_load_launched_early`,
`fence_vec_store_drained_early`, `replay_duplicate_sta`,
`std_sta_pairing_lost`, `mb_index_wrong_slot`,
`zero_part_adapter_overwrites`). Closure test merges every
scenario Coverage and asserts no unhit S5d bin.

Targeted suites, `cargo test --release --locked --test <s>`,
2026-12-30, all green: `lsqv2_uvm` 41/41 (8 S5d), `mem_iq`
15/15, `iq` 3/3, `iew` 1/1, `fu_pool` 5/5, `read_operand`
14/14, `lsqv2_integration` 12/12, `lsqv2_pipelines` 3/3,
`lsqv2_queues` 3/3, `lsqv2_store_vec` 6/6,
`lsqv2_foundations` 14/14, `lsqv2_ledgers` 5/5,
`lsqv2_paired_neighbour` 3/3. No long, full, ACT4,
riscv-tests, benchmark, or random runs.

Cosim `vec_lsu`: skipped. Only `tests/isa_vectors/vec_lsu.S`
exists; no built ELF and no runner naming `vec_lsu` was found.
Building and running cosim exceeds the short targeted scope.

## Plan versus actual

Plan S5d items all landed: deletions, FENCE/barrier coverage,
store replay reroute, STD+STA pairing and `mb_index` carriage
under lane form, fence-to-vector ordering, zero-participation,
H2 lane-contract fold, H3 producer fold, STE100 changed lines.
Deviations named above: adapter latch retained as skid/replay
carrier (judgment), MemIQ non-spec release fixed but no
production producer/caller wired (residual), replay-in-flight
duplicate STA risk left pre-existing (residual). DEV-S5 queue
row removed; DEV-S6 remains open, its "Blocked by DEV-S5"
text left as-is for the owner to re-scope.
