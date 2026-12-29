---
kind: verification
date: 2026-12-29
topic: l1d-pl2-uvm-verification
queue-id: B3
blocks: [L1DCacheCL, PL2CacheCL]
supersedes: []
---

# Nova L1DCache and PL2 UVM verification (legacy interfaces)

## Scope and method

Verification of the uncommitted legacy-structure functional slices in
`src/cl/l1dcache.rs` and `src/cl/pl2_cache.rs` against
[L1DCache_Block_Spec.md](../spec/block/L1DCache_Block_Spec.md) and
[PL2_Block_Spec.md](../spec/block/PL2_Block_Spec.md), using hw-dev
`impl-verify` (the spec is the behavior truth; expected values derive
from spec text, never from the DUT; a green suite that did not run the
relevant tests is not evidence) and the Ratchet `ratchet-uvm-verify`
methodology (`ratchet-verify`: agents with sequencer/driver, tap
monitors feeding analysis ports, tagged scoreboards, a spec-derived
reference model, functional coverage with crosses and illegal bins,
constrained-random sequences, seed regression with caller-owned
coverage merge). hw-dev has no `uvm-verify` skill; `impl-verify` is
the applicable methodology skill and was used as such.

`ratchet-verify` exists at Nova's pinned Ratchet rev `ce873fe`
(`crates/ratchet-verify` in the workspace at that rev, identical to
the skill checkout). It was added as a dev-dependency at the same rev
in `Cargo.toml`; `Cargo.lock` was updated by Cargo. No DUT code was
changed by this verification. The empty untracked file named `=` at
the repository root was left untouched. Nothing was committed or
pushed.

Environments: `tests/l1d_uvm.rs` (4 sets x 2 ways, 2 read ports,
4-deep response FIFO, 4-entry Sbuffer) and `tests/pl2_uvm.rs`
(4 sets x 2 ways, 4 MSHRs, 4 waiters, 4 writebacks, 2 NC slots,
4-deep push queue, 16 response tokens). Each environment has one
active agent per input port (sequencer + ready/valid driver), a tap
monitor per output port feeding an analysis port, tagged scoreboards
for load/store/probe responses, in-order scoreboards for refill push
and CacheCtrl ack (PL2), a virtual sequence coordinating directed
and constrained-random stimulus, and a reactive memory-peer sequence
(PL2 random runs). Directed scenarios check the landed slices plus
the surrounding legacy behavior; constrained-random runs
(`run_regression`, seeds 1..=8 per block) drive sequential operations
against a reference model (resident lines, Sbuffer overlay ranks,
masked drain application, NC exactness against a byte model,
maintenance ack/departure rules) with stalled-drain bursts (L1D) and
a reactive memory peer (PL2).

The target-spec paired VA/PA load path, PL2 speculative lookup,
inclusive-peer snoops, MMU/prefetch service and CHI-E.b RN-F are not
present in the legacy DUT. Clauses for those mechanisms are mapped
below as unmatched, not as passes. Queue items L1D-1, L1D-2 and
PL2-1..PL2-6 remain the owners of that work; B3 remains open.

V1-V3 addendum (2026-12-29, human-ruled start; see
`landing_2026-12-29-dcache-v1-v3-verification.md`): coverage
sampling is monitor-observed with orthogonal class axes,
crosses and transition bins (V1); random breadth runs evicting
pools with concurrent, unaligned, exclusive/NC/IO/ZERO/probe/
bank-map stimulus, fault injection and sink stalls (V2); reset,
config rejection, default-geometry smoke, exactly-once
counters and payload-stability checks are added (V3). Clause
rows below are updated only where V1-V3 changed the evidence.
Unmatched paired, CHI, snoop, inclusive, service and timing
clauses remain unmatched; legacy coverage closure is not spec
closure. Four new red config probes are recorded under
"V1-V3 config findings" below.

I1 addendum (2026-12-29; see
`landing_2026-12-29-dcache-i1-ordered-fields-exok.md`): F4
ordered-store fields (`beat_data`/`bank_map`/
`use_bank_map`/`excl`) and the `exok` relay, and F6
monitor verdict from the external endpoint (cacheable
`exok = 0`), are implemented in the legacy structure and
checked by the new ordered-store probe and the formerly red
F6 probe, both green. Clause rows below are updated where I1
changed the evidence. Residue: `barrier`/`tid` not carried
on the ordered transfer (paired/LSQ slice), multi-hart
monitor identity and fence cuts unmatched (CHI slice).

## Clause map: L1DCache

| Spec clause | Check / coverage bin | Status |
|---|---|---|
| 0.1 addressing, line masking | directed refill/load, `refill`, random pool lines | verified (legacy geometry) |
| 0.2 one valid way, store miss no allocate, prediction no authority | directed miss/refill/evict; prediction absent | verified except prediction unmatched |
| 0.3 transfer rules, keys | scoreboard keys `(idx,is_frag1)`, frag1 directed | verified for legacy keys; `tid` absent |
| 1.1/1.3/1.4 paired VA prologue, status slot, PA continuation | legacy probe trio only: `probe_hit/miss/cancel` | unmatched: paired path (L1D-1); F3 fixed in legacy probe |
| 1.5 store input | directed + random store agents | verified; `tid` absent |
| 1.6 load response, fault no data, scalar zero-extension | load scoreboard, illegal bin `fault_data_nonzero`, `fault_relay` | verified |
| 1.7 store response | store scoreboard, ordered-store probe `exok` relay | verified (F4 fixed, I1); `tid` absent |
| 1.8/1.9 PL2 load req/resp, `want_refill` | directed miss/NC/excl checks, random miss check | verified |
| 1.10/1.11 PL2 store drain vs ordered form | drain mask/data checks, ordered beat/bank-map/excl and `exok` checks (I1) | verified except `barrier`/`tid` not carried (F4 fixed) |
| 1.12 refill push | `refill`, `refill_suppressed`, `refill_evict` | verified |
| 1.13/1.14 CacheCtrl cmd/ack | `cbo_*`, `ctrl_ack`, tag checks | verified |
| 1.15 evict notify | departure checks incl. absent-line no-notice | verified |
| 1.16 `peek_line` | `peek_line` directed | verified for resident line |
| 1.17 `sbuf_empty` | directed empty/non-empty/after-drain | verified |
| 1.18 snoop port | none | unmatched (L1D-2/PL2-2) |
| 2.1 tag/data RAM banking, 1RW | none (structure) | unmatched (L1D-2 timing) |
| 2.2 tree PLRU, lowest invalid first | directed evict; refill invalid-way in existing tests | verified at legacy geometry |
| 2.3 staged fill | same-cycle refill visibility in existing tests; suppression directed | partially verified |
| 2.4/2.5/2.6 pipeline, response pool, control storage | backpressure held alloc/load | partially verified; fixed slots unmatched |
| 2.7/2.8 arbitration, publication | sequential, concurrent bursts, sink stalls (V2) | partially verified; priority/cycle order unmatched |
| 2.9 way prediction | none | unmatched (L1D-1/L1D-2) |
| 3.1 demand lookup, byte selection, bank map, NC/IO/excl bypass | `load_hit/miss/sbuf_full/sbuf_partial/nc/io/excl/bankmap`, orthogonal memclass x excl x bankmap x outcome, crosses 14/14 + 8/8 (V1), random breadth (V2) | verified (F1 fixed) |
| 3.2 store acceptance, ordered NC/excl, barrier | `store_absorb/merge/barrier/nc/excl`, ordering scenario, ordered-fields probe (I1) | verified except `barrier`/`tid` carriage (F4 fixed) |
| 3.3 VA prologue/PA continuation | legacy probe only | unmatched (L1D-1) |
| 3.4 line fill, suppression, departure capacity | `refill*`, dual-INval and flush suppression | verified for legacy form |
| 3.5 PL2 responses, fault/exok pass-through | relay directed, `fault_relay` | verified (F1 fixed); barrier drain order verified |
| 3.6 cache block operations | `cbo_inval/clean/flush`, `dual_inval`, `store_zero` | verified (F2 fixed) |
| 3.7 departure notice exactly once | evict log checks | verified for directed causes |
| 3.8 backpressure and progress | `full_sbuf_merge`, `held_alloc`, `ordered_reject_merge`, sink stalls, exactly-once + payload stability (V2/V3) | partially verified; deferral bounds unmatched |
| 3.9 Sbuffer and byte forwarding ranks | ordering scenario, burst random, `drain`, `drain_maint_prio` | verified (F1 fixed); barrier drain order verified |
| 3.10 external invalidation | none | unmatched (L1D-2/PL2-2) |
| 4 timing schedule | none (no cycle assertions) | unmatched (L1D-2) |
| 6.1 transaction states | directed flows, outcome transitions 9/9 + 9/9 (V1) | partially verified |
| 6.2 same-cycle precedence | suppression and dual-INval directed, concurrent bursts (V2) | partially verified |
| 6.3 reset | initial-state and mid-traffic reset, no response/ack/departure on reset (V3) | verified for legacy form |
| 7 parameters and constraints | small geometry, default 64/8/3/16/16 smoke, config rejection (V3) | partially verified; 3 red config probes (assoc=1, sets=1, resp depth < R x 4), composed geometry not run |

## Clause map: PL2

| Spec clause | Check / coverage bin | Status |
|---|---|---|
| 0 role, inclusive write-back, one acquisition per key | coalesce, waiter-full, dirty WB | partially verified; inclusivity unmatched |
| 0.1 transfer/lifetime, key uniqueness | scoreboard keys, `mem_id_wrap`, `token_full` | verified for legacy ports |
| 1.1 paired lookup/resolve, return hint | none | unmatched (PL2-1) |
| 1.1 ordinary load req/resp, refill push | load/push scoreboards | verified |
| 1.2 stores, commands, coherence ports | store/ctrl directed; snoop/order/async-fault absent | partially verified; coherence unmatched |
| 1.3 instruction/MMU service | none | unmatched (PL2-3) |
| 1.4 prefetch service | none | unmatched (PL2-3) |
| 1.5 external CHI port | flat memory port only | unmatched (PL2-5) |
| 2.1 physical mapping, clusters/banks/sectors | legacy set mapping only | unmatched (PL2-6) |
| 2.2 local arbitration priorities | sequential + concurrent NC/load stimulus, sink stalls all ports (V2) | partially verified; priority order unmatched |
| 2.3 transactions, waiters, reserves | `load_coalesce`, `waiter_full`, `token_full` | verified for legacy pools; reserves unmatched |
| 2.4 inclusive PL2, presence bits | none | unmatched (PL2-2) |
| 3.1 speculative demand | none | unmatched (PL2-1) |
| 3.2 prediction and hit selection | hit/push directed; predictor absent | partially verified |
| 3.3 acquisition, merge, victim selection | coalesce, drain merge, dirty victim | verified (F9 fixed); L1-copy group unmatched (PL2-2) |
| 3.4 return data and progress | resp/push scoreboards, token-full, sink stalls, exactly-once + payload stability (V2/V3) | partially verified; CHI beats unmatched |
| 3.5 drain writes and ownership | `store_drain_partial/full`, scalar stores | partially verified; ownership unmatched |
| 3.6 page walks | none | unmatched (PL2-3) |
| 3.7 prefetch policy | none | unmatched (PL2-3) |
| 3.8 maintenance and releases | `cbo_*`, `wb_maint`, `maint_mshr_serialize`, `peek_fresh` | verified (F5/F7/F8 fixed) |
| 3.9 faults | `fill_fault`, NC fault, reactive-responder fault injection (V2), illegal fault-data bin | partially verified; platform events unmatched |
| 3.10 transaction states | implicit in directed flows | partially verified |
| 4 hit pipeline schedule | no cycle assertions (legacy latency floor in existing tests) | unmatched (PL2-6) |
| 5 CHI-E.b RN-F | none | unmatched (PL2-2/PL2-5) |
| 6.1 uncached classification and exact issue | `load_nc/io`, `nc_exact_scattered/span`, `nc_fault_before_issue`, `zero_byte`, illegal bin `nc_widened` | verified for legacy types (F7 fixed) |
| 6.2 concurrent uncached execution, endpoint order | concurrent NC/loads (V2), mem-id wrap, mem-req scoreboard + writeback payload | partially verified; endpoint ordering unmatched (PL2-4) |
| 6.3 fences, exclusives, completion | excl directed, monitor-verdict probe (I1) | exclusive verdict verified for legacy form (F6 fixed); fence cuts and multi-hart monitor identity unmatched (CHI slice) |
| 6.4 reset and quiescence | reset clears validity/identities, stale fill response inert (V3) | verified for legacy form; peer/CHI-coordinated reset unmatched |
| 7 parameters and resources | small geometry, spec 2048 x 8 x 64 = 1 MiB smoke, config rejection (V3) | partially verified; default 2048 sets x 8 x 64 B = 1 MiB per spec 7.1 (finding 5 fixed), config rejection fixed |

## Findings (spec vs code)

Each finding except F4 has a named `spec_*` test that asserts the
spec text and currently fails (kept red as defect evidence); no DUT
code was changed. Line numbers are the uncommitted tree at
verification time.

- F1 L1D NC/exclusive relay overlays Sbuffer bytes. Spec
  `L1DCache_Block_Spec.md` 3.1 (NC/IO and exclusive bypass arrays and
  Sbuffer) and 3.5 (overlay on a successful cacheable load) vs
  `src/cl/l1dcache.rs:1366` and `:1371`, which apply Sbuffer bytes to
  every non-fault PL2 response; `L1DPL2LoadResp` at
  `src/cl/types.rs:2480` carries no memory-type/exclusive field to
  distinguish the cases. Observed: NC response data `0x11223344`
  replaced by buffered `0xaabbccdd`. Test:
  `spec_nc_relay_must_not_overlay_sbuffer`.
- F2 L1D partial CBO.ZERO absorbs payload data. Spec 3.6 (ZERO
  supplies zero bytes for the selected span) vs `is_zero_block` at
  `src/cl/l1dcache.rs:293` (full-block only) and `store_effect` at
  `:305`, which passes the payload data field through for a partial
  ZERO. Observed: partial ZERO with data `0xdeadbeef` reads back
  `0xdeadbeef`, not zero. Test:
  `spec_partial_cbo_zero_must_supply_zero_bytes`.
- F3 L1D probe hit includes Sbuffer coverage and carries data. Spec
  1.3/3.1 (`hit` is the verified line lookup, coverage alone does not
  set `hit`, status carries no data) vs probe PA leg at
  `src/cl/l1dcache.rs:1308` (`a_hit ||` full Sbuffer word coverage,
  data returned). Observed: Sbuffer-only word reports hit with data.
  Test: `spec_probe_hit_must_exclude_sbuffer_coverage`. The legacy
  probe trio is in any case superseded by the paired path (L1D-1).
- F4 L1D ordered-store interface drops fields. Spec 1.10/1.11
  (ordered store fields from 1.5, response `exok`) vs
  `L1DPL2StoreReq` at `src/cl/types.rs:2495` (no beat data, bank map
  or exclusive flag), `L1DPL2StoreResp` at `:2526` (no `exok`), and
  the relay at `src/cl/l1dcache.rs:1398` hardcoding `exok=false`.
  No test can assert a field that does not exist; directed tests
  record the legacy form. This is the audit D15 interface gap, still
  open.
- F5 PL2 partial CBO.ZERO zeroes the whole line. Spec PL2 3.8 /
  L1D 3.6 (zero bytes for the selected span) vs zero-mask rewrite at
  `src/cl/pl2_cache.rs:866`, which expands any cacheable CBO.ZERO to
  a full-line mask regardless of address/size. Observed: bytes
  outside a 16-byte span at offset 16 read back zero. Test:
  `spec_partial_cbo_zero_must_zero_span_only`.
- F6 PL2 exclusive verdict is fabricated. Spec 6.3 (PL2 returns the
  system monitor verdict in `exok`) vs `src/cl/pl2_cache.rs:1431`,
  `:2331` and `:2402`, deriving `exok` from the request flag and
  fault only; the flat memory port carries no verdict. Observed:
  NC exclusive load with no monitor grant returns `exok=1`. Test:
  `spec_excl_verdict_must_come_from_monitor`.
- F7 PL2 NC maintenance completes with fault=0. Spec 6.1
  (unsupported shape faults before side effect) vs maintenance
  intake at `src/cl/pl2_cache.rs:1086`, which creates a fault=0
  store token for non-cacheable maintenance. Test:
  `spec_nc_maintenance_must_fault`.
- F8 PL2 INVAL discards dirty bytes. Spec 3.8 (INVAL discards dirty
  bytes only with explicit destructive permission, otherwise flush
  semantics) vs writeback condition at `src/cl/pl2_cache.rs:1132`
  and `:1569` (writeback only for CLEAN/FLUSH). Observed: dirty line
  invalidated with no writeback; the dirty byte is absent from the
  memory version afterwards. Note the layer distinction: L1D 3.6
  INVAL discards unsent Sbuffer bytes, which is a different layer;
  if destructive PL2 INVAL is intended, the PL2 spec text needs a
  ruling change rather than silent conformance. Test:
  `spec_inval_must_not_discard_dirty_bytes`.
- F9 PL2 victim selection ignores invalid ways. Spec 3.3 (invalid
  unreserved way first, then clean ways without L1 copies, tree
  tie-break) vs install victim choice at `src/cl/pl2_cache.rs:1841`
  (existing way, else tree PLRU only). Observed: valid way evicted
  while an invalid way was available. Test:
  `spec_victim_must_prefer_invalid_way`.

A barrier-drain-order probe (younger store must not drain before an
ordered barrier entry, spec 3.2/3.9) passes: oldest-eligible drain
selection preserves release order in the legacy structure. It is
kept as `uvm_barrier_drain_order`, not a finding.

No spec statement was found functionally incorrect, and no check
required a large-HW mechanism to state; F4 and F6 are interface
gaps whose fixes belong to the paired/CHI slices, not to a local
patch. The remaining findings are local functional divergences in
the legacy structure, in the same class as the landed functional
fixes; fixing them was outside this verification task.

## Fix landing (2026-12-29, same uncommitted tree)

F1, F2, F3, F5, F7, F8 and F9 are fixed in the legacy structure;
see `landing_2026-12-29-l1d-pl2-uvm-fixes.md` for mechanism,
judgment calls and hardware cost. Their `spec_*` probes now pass
unmodified. F4 (ordered-store interface fields) and F6 (exclusive
verdict source) were then open for the paired/CHI slices, the F6
probe red as defect evidence; both are fixed by slice I1
(2026-12-29, `landing_2026-12-29-dcache-i1-ordered-fields-exok.md`):
ordered fields and the `exok` relay land on the legacy ports,
the verdict comes from the external endpoint monitor with
cacheable `exok = 0`, and both probes pass. Residue
`barrier`/`tid` carriage and multi-hart monitor identity
stay with the paired/CHI slices. One pre-existing block test
asserted the F1 defect (Sbuffer overlay on an exclusive relay);
it now asserts no overlay for the exclusive leg and keeps the
overlay assertion on an ordinary cacheable miss leg.

## V1-V3 config findings (2026-12-29, kept red)

No DUT code was changed by V1-V3. Line numbers are the
uncommitted tree at verification time.

- L1D `spec_config_must_reject_assoc_one` and
  `spec_config_must_reject_sets_one`: spec 7.1 line 555
  requires set count and associativity powers of two and at
  least two; `src/cl/l1dcache.rs:573-574` checks
  power-of-two only, so assoc=1 and sets=1 construct.
- L1D `spec_config_must_reject_response_depth_below_r_times_4`:
  spec 7.1 line 560 requires response depth at least `R x 4`
  (default 16); `src/cl/l1dcache.rs:581` requires only at
  least 1, and the legacy default
  `RESPONSE_BUFFER_DEPTH = 4` (`src/cl/params.rs:141`)
  violates the bound at `R = 3`.
- PL2 `spec_zero_capacity_config_must_be_rejected`: spec 7.2
  line 809 requires nonzero shared and protected capacities;
  `src/cl/pl2_cache.rs:661-665` accepts `MAX_W = 0`,
  `RESP_SLOTS = 0` and `N_RD = 0`.
- PL2 default capacity was 512 KiB (1024 sets) against
  spec 7.1 (1 MiB, 2048 sets). Human-ruled to the spec
  default and fixed: `NUM_SETS` default is 2048, pinned by
  the geometry smoke. Composed instances still pass
  explicit smaller generics.
- Documented over-restriction, not a finding: L1D rejects a
  non-power-of-two Sbuffer depth although spec 7.1 requires
  only a positive depth.

## Coverage closure

Coverage is defined over the legacy mechanisms above, not over the
unmatched target mechanisms. Closure runs merge directed, ordering /
resource-limit, and random seed 1..=8 coverage per block.

- L1D: op coverpoint 33/33 bins, access x class cross 8/8 bins,
  merged over directed core, Sbuffer ordering, and random seeds
  1..=8 (120 ops per seed). `uvm_coverage_closure` asserts no unhit
  bin and passes.
- PL2: op coverpoint 31/31 bins, access x class cross 6/6 bins,
  merged over directed core, resource limits, and random seeds
  1..=8 (100 ops per seed). Store x bankmap and store x excl cross
  combinations are ignored: the legacy PL2 store port has no
  bank-map or exclusive field. `uvm_coverage_closure` asserts no
  unhit bin and passes.
- Illegal bins `fault_data_nonzero` (both blocks) and `nc_widened`
  (PL2) were sampled on every response/memory request and never hit.

V1-V3 closure (supersedes the bin counts above; same legacy
scope, monitor-observed sampling, orthogonal axes, every axis
closure-reported individually):

- L1D: `op` 37/37, access x memclass x outcome cross 14/14,
  access x excl x bankmap cross 8/8, outcome transitions
  9/9 + 9/9, spec-probe bins sampled after spec checks.
  `uvm_coverage_closure` merges directed, ordering, fault
  matrix, spec probes, stall/reset scenarios, random seeds
  1..=8 and breadth seeds 1..=4, and asserts no unhit bin.
- PL2: `op` 42/42, access x memclass x outcome NCross 12/12,
  access x excl and access x form crosses, monitor transitions
  13/13, spec-probe bins sampled. `uvm_coverage_closure`
  merges directed, resource limits, orthogonal crosses, sink
  stalls, random seeds 1..=8, breadth seeds 1..=4 and spec
  probes (the red F6 probe is not absorbed), and asserts no
  unhit bin. `uvm_require_closure_gate_fires` exercises the
  `require_closure` gate.
- Illegal bins above remain sampled and never hit. Closure
  over this legacy model does not close unmatched clauses.

## Regression

All runs on the uncommitted tree, `cargo test --offline`
(dev-dependency resolved from the local Cargo git cache at the
pinned rev; `Cargo.lock` gained only the `ratchet-verify` entry).

- New UVM tests, `cargo test --offline --test l1d_uvm --test
  pl2_uvm --no-fail-fast`: L1D 5 passed, 3 failed, 0 ignored
  (directed core, Sbuffer order, barrier drain order, random seed
  sweep 8/8 seeds, coverage closure pass; the 3 failures are the
  F1/F2/F3 `spec_*` probes). PL2 4 passed, 5 failed, 0 ignored
  (directed core, resource limits, random seed sweep 8/8 seeds,
  coverage closure pass; the 5 failures are the F5/F6/F7/F8/F9
  `spec_*` probes). The red probes are the findings above, kept
  un-ignored so the divergence stays visible; they are not
  regressions in the landed slices.
- Existing block tests, `cargo test --offline --test l1dcache
  --test pl2_cache`: 18 passed, 0 failed, 0 ignored (9 + 9),
  matching the landing record.
- Full suite, `cargo test --offline --no-fail-fast`: 554 passed,
  10 failed, 1 ignored across all test binaries. The 10 failures
  reconcile exactly: the 8 `spec_*` probes above (F1/F2/F3/F5/F6/
  F7/F8/F9), plus `decode_differential` in `tests/isa_decode.rs`
  and `test_mem_ro_std_routing_and_vec_lsu_pack` in
  `tests/read_operand.rs`, the same two failures the landing record
  reports outside the cache diff. No other failure, and no
  previously passing cache test regressed.
- Gates, `sh tools/run_gates.sh`: passed (record index regenerated,
  107 indexed / 19 topics / 0 unindexed; generated lint passed;
  STE100 14 files, 0 errors, 141 warnings on other migrated files).
  `git diff --check` passed.

Post-fix regression (same commands, after the fix landing above):

- UVM tests: L1D 8 passed, 0 failed; PL2 8 passed, 1 failed (the
  F6 `spec_excl_verdict_must_come_from_monitor` probe only).
- Existing block tests: 18 passed, 0 failed (9 + 9).
- Full suite and gates: see the landing record for the reconciled
  counts of the final tree.

Post-V1-V3 regression (2026-12-29, uncommitted tree,
`cargo test --offline --no-fail-fast`, Ratchet and
`ratchet-verify` pinned at rev
`35d2541283dc218f9b3eb67d1b6185aee77e536e`; small legacy
geometries as above, default-geometry smoke as in the V1-V3
landing record):

- L1D UVM: 23 tests, 20 passed, 3 failed (the new red config
  probes). `tests/l1dcache.rs`: 9 passed, 0 failed.
- PL2 UVM: 20 tests, 18 passed, 2 failed (parked F6 probe and
  the new red zero-capacity config probe).
- Full suite: 583 passed, 7 failed, 1 ignored. The 7 failures
  are the 3 L1D config probes, the PL2 zero-capacity probe,
  the F6 probe, `decode_differential` and
  `test_mem_ro_std_routing_and_vec_lsu_pack`. Against the
  post-fix baseline (561/3/1), V1-V3 add 22 passing tests and
  4 red probes; no previously passing test regressed.
- Gates and index: see
  `landing_2026-12-29-dcache-v1-v3-verification.md`.

Post-I1 regression (2026-12-29, uncommitted tree,
`cargo test --offline --no-fail-fast`): 589 passed, 2 failed,
1 ignored. Against the 587/3/1 baseline (F6 probe plus
`decode_differential` and
`test_mem_ro_std_routing_and_vec_lsu_pack`), the F6 probe
flips to pass and the new ordered-store probe adds one pass
(l1d_uvm 24/24, pl2_uvm 20/20, l1dcache 9/9, pl2_cache 9/9);
the two remaining failures are the pre-existing non-cache
pair. Gates and index: see the I1 landing record.

## Framework gaps encountered

- No async send-one-item-and-wait-acceptance helper across
  sequencers: a virtual sequence must spawn a one-item sub-sequence
  per item and poll completion (worked around in both environments).
- Scoreboard actual feeding from an analysis-port subscriber needs a
  `Ctx` captured at monitor-spawn time; there is no ctx-free
  subscriber adapter for scoreboards.
- Coverage merge is caller-owned with no merged-report helper;
  closure tests merge manually per coverpoint and cross.
- Declarative constrained-random (feature `crg`) was not enabled: it
  needs an SMT solver at runtime. Stimulus uses constructive
  `Rng` distributions and `Randc` size cycling instead.
- RAL is not applicable: neither block has a register interface.
- Transition bins are now used (V1: L1D 9/9 + 9/9, PL2 13/13);
  wildcard bins are still unused, so same-cycle precedence
  corners remain directed checks rather than coverage crosses.
- Held ready/valid payload is not tap-observable, so payload
  stability under stall is checked at acceptance (exact
  payload, exactly once), not during the stall (V3 limit).
