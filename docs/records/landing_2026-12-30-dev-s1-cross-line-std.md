---
kind: landing
date: 2026-12-30
topic: lsqv2-deviation-resolution
queue-id: DEV-S1
blocks: [LSQv2_StoreUnit, LSQv2_LSQParentCL, LSQv2_PhysicalStoreQueue]
supersedes: []
---

# DEV-S1 landing — cross-line low-first + STD completeness

Ruling source: semi-auto-ruled (Category B, contradiction: spec
stands; already ruled V8), with judgment call J3 (vector-STD
partial-chain arm included, same completeness query, same defect
class), per
`adjudication_2026-12-30-lsqv2-deviation-grill.md`. Plan:
`docs/plans/2026-12-30-lsqv2-deviation-implementation-plan.md`
DEV-S1. No spec edit. Landed in working tree only; not committed,
not pushed (owner word owed, exact file list in the session
report).

## Defect (audit A3)

Scalar cross-line stores presented the high line first
(`scalar_low_hold` second), so the PSQ FIFO append chain was
[hi, lo] and drained hi-first, contra StoreUnit §3.6 #2 / PSQ
§3.1 low-line-first. Parent STD form selection keyed on
`sta_done` only, which sets on the first `write_addr`; an STD in
the partial-chain window scattered over the arrived prefix, the
unarrived line never received data, and the store never drained
(hang). The vector STD arm had the same form flaw and also fired
`set_store_delivery_done` on a partial chain.

## Changes

- `src/cl/lsq_v2/store_unit.rs`: cross-line presentation swap —
  low line issues first (`is_release_call`, appends as
  `link_head`), high line held in the renamed `scalar_high_hold`
  (`is_last_cflow`). Latch contents exchanged; no new state.
- `src/cl/lsq_v2/psq.rs`: new completeness callee
  `is_chain_complete(tid, vsq_pos)` =
  `live && sta_done && addr_arrived_cnt >= ps_ls_elem_latched`.
  Park-form `write_data` now scatters the arrived prefix and
  retains the data-only park entry whenever the chain is null or
  partial (previously it scattered only when `sta_done` or a
  chain head existed and retained nothing, losing unarrived
  cflows' data); each later `write_addr` consumes the park, and
  step 12 frees it once the chain completes.
- `src/cl/lsq_v2/parent.rs`: scalar and vector STD form keys on
  `c_psq_is_chain_complete` (park on null/partial, scatter on
  complete); the dead `c_psq_is_sta_done` caller and its bind are
  removed so the defect form cannot be re-selected. Vector
  delivery-done fires from the STD arm only on a complete chain;
  on a partial chain the existing last-cflow STA arm fires it
  when the VStd record is present (VectorLSQ §3.3 #3
  `sta_acked && std_trigger_delivered`).
- `tests/lsqv2_uvm.rs` (new): UVM environment per owner rule,
  following `tests/l1d_uvm.rs` / `mmu_uvm.rs` / `icache_uvm.rs`
  and the Ratchet UVM framework — active agents
  (sequencer/driver) per Parent input port, tap monitors
  (drain, DTLB request, scalar response) feeding analysis ports,
  tagged drain-beat scoreboard against a spec-derived reference
  model, functional coverage (clause coverpoint with illegal
  bins, kind and STD-timing coverpoints, kind x timing cross).
  Directed scenarios: scalar 4B cross-line store at `0x…3E`
  with STD before / partial-window / after the chain (drain
  lo-to-hi byte split checked per beat), vector 8x16b
  unit-stride store crossing a line with STD before / partial /
  after, partial-window scenarios bounded at 80 cycles after
  commit as the hang regression, plus a coverage-closure test
  merging all six scenarios.
- `tests/lsqv2_pipelines.rs`: the hi-first pin is inverted to
  low-first/high-second. The pin was pinning the defect
  (StoreUnit §3.6 #2 states low first); noted here per plan.

## Red evidence (before the fix)

`cargo test --release --locked --test lsqv2_uvm` on the
pre-fix tree: 2 passed, 5 failed.

- Scalar before/after: illegal bin `hi_first_drain` (high line
  `0x80001040` drained before low line `0x80001000`), scoreboard
  mismatch on both beats (order reversed, byte split itself
  correct).
- Scalar partial: `hi_first_drain` plus illegal bin
  `partial_std_hang` — 1 of 2 beats drained in 80 cycles after
  commit; the low line never received data. Hang reproduced.
- Vector partial: delivery-done fired on the partial-chain STD
  (uop freed before STA fully landed). Drain still completed
  via the StoreUnit VStd cflow path, which masks the PSQ park
  loss on the vector arm; the free-edge check is what pins it.
- Vector before/after passed pre-fix (coalesce enumeration is
  already low-to-high; complete-chain scatter is correct).
- Coverage closure failed on the scalar scenarios above.

## Verification (after the fix, exact configuration)

All on whss5, release profile, locked dependencies:

- `cargo test --release --locked --test lsqv2_uvm` — 7 passed,
  0 failed (6 directed scenarios + coverage closure).
- `cargo test --release --locked --test lsqv2_pipelines` —
  3 passed, 0 failed.
- `cargo test --release --locked --test lsqv2_integration` —
  12 passed, 0 failed.
- `cargo test --release --locked --test lsqv2_store_vec` —
  6 passed, 0 failed.
- Cosim vec_lsu ELF: skipped. No prebuilt `vec_lsu.elf` exists
  in the tree and neither the RISC-V ELF toolchain nor
  `sail_riscv_sim` is on PATH on whss5, so the harness is not
  quick; building the ELF, rebuilding `nova_run`, and locating
  the Sail simulator is a long setup, outside the short-run
  scope. Owed with the next cosim run.
- Gates: `tools/run_gates.sh` passed (record gate indexed=165
  topics=37 unindexed=0, generated lint PASS, STE100 0 errors /
  150 pre-existing warnings over 14 files). The gates check
  record frontmatter/index, generated lint, and STE100 over the
  migrated spec set; they do not check LSQ behavior or coverage.

## Coverage

Clause coverpoint 6/6 bins hit, no waivers:
`storeunit_3_6_low_first_drain`, `psq_3_1_low_first_link_order`,
`storeunit_3_3_1_scalar_park_partial`,
`storeunit_3_5_2_vector_park_partial`,
`psq_3_2_partial_chain_park`,
`vectorlsq_3_3_3_no_early_delivery_done`. Kind 2/2, STD timing
3/3, kind x timing cross 6/6. Illegal bins `hi_first_drain` and
`partial_std_hang` hit only in the red run. Scope honesty: the
environment covers the DEV-S1 clauses at the `LsqV2Minimal`
subsystem seam only — no loads, squash/replay, fault/Nack,
forwarding, or drain arbitration. Two stimulus synchronizations
peek DUT state (PSQ arrival counters to land the STD in the
partial window; VectorLSQ `iq_track` for the free edge, which
has no external port); pass/fail checks are monitor-observed
drain beats plus that free-edge check.

## Judgment calls (strikeable)

- J3 (from adjudication): vector-STD arm included.
- PSQ park-form retains the park entry in addition to scattering
  the arrived prefix, rather than park-only. The arrived prefix
  keeps `data_valid` (forwarding/drain eligibility unchanged);
  the retained park supplies later cflows. Park-only would also
  work for drain but would leave arrived entries data-invalid
  until chain completion.
- Vector delivery-done gated on completeness in the STD arm,
  relying on the existing last-cflow STA arm to fire it after a
  partial-chain STD. No new producer.
- Dead `c_psq_is_sta_done` Parent caller removed; the PSQ
  `is_sta_done` callee itself stays (direct test use and the
  `_ext` bridge surface are untouched).
- Drain-beat `size` is not pinned by the scoreboard: its
  semantics (element size on vector cflows) are outside DEV-S1
  scope and no spec clause in scope states it.

## Restatement sweep

Anchor terms swept over `src/cl/lsq_v2/` and `tests/`:
`scalar_low_hold` (9 sites, all renamed), hi-first/low-first
comments in StoreUnit (3 sites, conformed), `sta_done` form
selection in Parent (both arms conformed, caller removed).
One spec restatement found and left untouched under the
no-spec-edit scope: PSQ spec §1 (scalar-stores paragraph) still
says "The issuing pass presents the high line first", against
PSQ §3.1 and StoreUnit §3.6 #2 low-first. Flagged for a
spec-land conformance edit in a later slice; code now follows
the §3.1/§3.6 form the ruling adopted.

## Plan versus actual

Plan DEV-S1 items all landed: presentation swap with hold
rename, completeness query, park on partial chain scalar and
vector, red tests (cross-line drain byte split, STD
before/partial/after, hi-first pin inverted), targeted suites
green. Additions beyond the plan text, both required for the
ruled form to work: PSQ park-entry retention (Parent form alone
still scattered in PSQ and lost the unarrived line) and the
UVM environment (owner rule, superseding the plan's "no LSQ UVM
environment exists" note). Cosim ELF skipped as recorded above.
Queue row DEV-S1 removed with this record; records INDEX
regenerated by the gate script.
