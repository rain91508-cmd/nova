---
kind: audit
date: 2026-12-30
topic: icache-spec-wiring-audit
queue-id: FE-1
blocks: [ICache]
supersedes: []
---

# ICache implementation and core wiring audit

## Scope and method

Recheck at `136d065` on main, after C12 TCT and check-only
cleanup, C13 decoded trace pipeline, and C14 dispatch closure.
The audits at `7ef35b1` and `f0b0cf9` are superseded by this text. Census re-verification against the current 833-line
`ICache_Block_Spec.md`, the FE-1 adjudication, F1 to F6, B13,
FE-6, and FE-7. Wiring trace through `o3_cpu.rs`, `frontend.rs`,
`fetch.rs`, `mmu.rs`, `pl2_cache.rs`, `trace_directory.rs`,
`trace_builder.rs`, `rename.rs`, and `params.rs`. Targeted tests and gates run at this tip.
Read-only audit. This record is the only file written,
uncommitted.

## Headline verdict

The ICache design is wired into the core. The only ICache type
in any composed path is `ICacheV2CL` (`src/cl/mod.rs:21`).
No legacy ICache exists. Every ICache port is bound in
composition. Lane 2 ports are bound but never ready at
`LANES=1`. Stale comments say lane 2 is unbound
(`src/cl/icache_v2.rs:610-620`). The comments are wrong.

Trace is in the main component and the consumer is now the
spec trace directory, buffer, and builder. Check-only requests,
line references, generation state, a referenced flag, mask-set,
and revocation are live in `ICacheV2CL`. Capture still carries
no live line reference. The semantics do not yet match section
4.8b. Finding 1 and finding 2 give the gaps.

Update, 2026-12-31: finding 1 is human-ruled and fixed,
uncommitted on branch `icache-audit-fixes` in worktree
`nova-icache-audit`, based on `f98744c` (fetched
`origin/main`). Capture now carries the live line reference.
Finding 2 is fixed later the same day, also uncommitted.
Findings 3 and 4 are fixed later the same day, also
uncommitted: the dual defaults are parameter-driven, and a
default trace run uses cachehier instead of the stub.
Findings 5 to 7 are fixed later the same day, also
uncommitted: the fence port is flattened, prefetch install
is specified in section 4.8c, and the UVM environment covers
the trace, invalidation, and retry scenarios.
The disposition sections at the end of this record give the
mechanism, census effect, and evidence for these findings.
The audit text below stands as the `136d065` record.

## Wired form

| Form | Lanes, pair, trace | ICache geometry |
|---|---|---|
| Composed defaults | 1, false, false, FTQ 8 | 512 B, TWB 4, ring 36, 1 bank |
| `nova_run` default, bare metal | 2, true, true, FTQ 16 | No ICache. Host agent stub |
| `nova_run --tb cachehier`, default mode | 2, true, true, FTQ 16 | 512 B, TWB 8, ring 40, 4 banks |
| `nova_run` scalar modes | 1, false, false, FTQ 8 | 512 B, TWB 4, ring 36, 1 bank |
| `nova_run` dual and paired modes | 2, pair varies, false | 512 B, TWB 8, ring 40, 4 banks |

Evidence: composed defaults `src/cl/o3_cpu.rs:3233-3244`,
`src/cl/o3_core.rs:43-46`, `src/cl/frontend.rs:345-367`.
Run modes `src/bin/nova_run.rs:436-463`. The default run mode
is trace mode on bare metal. Bare metal has no ICache. Its
check-only path always returns a hit with an empty line
reference (`src/tb/bare_metal_tb.rs:1005-1014`). Real trace
integration runs only with `--tb cachehier`.

The ITLB is inside `MMUCL` with the lane count as a generic
(`src/cl/o3_cpu.rs:3245`). Lane 2 is ready only at `LANES=2`
(`src/cl/mmu.rs:1861`). The standalone `ITLBCL` is not
composed.

## Port wiring

- Fetch request lanes to ICache: bound, prefix acceptance,
  bank-conflict refusal (`src/cl/o3_cpu.rs:3416`,
  `src/cl/icache_v2.rs:855-946`).
- Response lanes 0 and 1 through bridges to Fetch: bound
  (`src/cl/o3_cpu.rs:3434-3443`, `src/cl/frontend.rs:615-616`).
- ITLB request and response lanes to the MMU: bound. Both
  response lanes merge into one bridge ring
  (`src/cl/o3_cpu.rs:3444-3445,3495-3505`).
- Memory request to PL2 and fill response back: bound
  (`src/cl/o3_cpu.rs:3460,3703-3707,4037`). Bare `O3Cpu`
  ends in a sink. The cachehier top rebinds a memory agent.
- Prefetch install from PL2: bound and consumed
  (`src/cl/o3_cpu.rs:3724-3728`, `src/cl/icache_v2.rs:991-995`).
  No shipped top drives the source. The spec has no prefetch
  statement.
- Physical invalidation `ic_inv_req` and ack: bound and live
  (`src/cl/o3_cpu.rs:3760-3764,4051,3461-3465`). The bridge
  also flushes the whole trace cache.
- Flush request and ack: bound. The local ack ends in a
  count-only sink (`src/cl/o3_cpu.rs:550,1067`). Fetch does
  not wait for the ack.
- MMU fence: bound through the direct DTLB lane. Issue is
  only on the invalidate-all path
  (`src/cl/icache_v2.rs:2022-2040`).
- Trace mask-set from Fetch: bound only with live trace
  (`src/cl/o3_cpu.rs:3417-3423`, producer
  `src/cl/fetch.rs:1011-1016`).
- Trace revocation to the trace directory: bound
  (`src/cl/o3_cpu.rs:3465-3467`, emit
  `src/cl/icache_v2.rs:2178-2183`).
- Check-only producer: Fetch, on a live trace hit
  (`src/cl/fetch.rs:1507-1515`). ICache returns check hit or
  check miss with no data read and no miss allocation
  (`src/cl/icache_v2.rs:1808-1856`).
- `twb_free_query` is unbound in composition. Test use only.

Trace consumers exist only with `TRACE_ENABLE`
(`src/cl/frontend.rs:603-606`): trace directory, trace buffer,
trace cache, decode split and arbiter, delivery queue, and
trace confidence. The builder is in `O3Control`. Standalone
trace components and `ICacheTraceMetaCL` are test-only and
never composed. C14 retains them as regression fixtures.

## Census

112 rows: 56 covered, 49 partial, 7 implementation-absent.
Method: the 95-row census from the UVM verification record
(55/33/7 at the 631-line spec), reclassified, plus 17 rows
for section 4.8a, section 4.8b, and `ic_inv`. No covered row
regressed except two reclassifications. Row 2.1 is partial:
dual defaults are not driven by `maxFetchReqPerCycle`. Row
3.2a is partial: the response has no mask field. Rows 1.4
and 6.2 moved from absent to partial: `ic_inv` exists with a
directed test, but no UVM scenario.

New section 4.8a rows: D5 and D6 covered. D1, D3, D4, and
D8 partial (Fetch-owned legs, shared-pair retranslation
untested, retry bound not directed-tested). New section 4.8b
rows: T4 covered. T1, T2, T3, T6, T8, T9, T10, and T11
partial. T5 and T7 absent in the main component: no window
or granule on mask-set, and no mask read path. The full
mechanism exists only in standalone `ICacheTraceMetaCL`.

Pre-existing partials are unchanged in class: neighbour
legs, derived widths in wider Rust types, timing-only legs
with no timing model, and the B13 fence port form.
Pre-existing absent rows are mandated or neighbour
absences. F1 to F6 are all present in code. FE-1 is
implemented except the parameter drive. B13 execution is
present. The flattened fence port form is absent. FE-6 and FE-7 are closed in the queue by C12. Their ICache
semantics stay partial under finding 1 and finding 2.

## Prior gaps closed by the trace landing

- Gap 1, section 4.8b absent from the main component:
  closed in function. Check-only, line reference, generation,
  referenced flag, mask-set, and revocation are live and
  wired. Semantics residue is finding 1 and finding 2.
- Gap 4, `ic_inv` without tests: partly closed. A directed
  test exists (`tests/icache_v2.rs:952`). No UVM scenario.
- Gap 2, dead parameters: open, unchanged.
- Gap 3, prefetch dormant and spec-silent: open. The port
  is composed. The source is test-only.
- Gap 5, B13: execution closed. Port form open. Queue text
  is stale.
- Gap 6, stubs and sinks: lane 2 is now bound. The other
  sinks remain.
- Gap 7, contents list omits section 4.8a and 4.8b: open.

## Findings, ranked for grill

1. Trace capture without a live line reference. FIXED
   2026-12-31, human-ruled; see the disposition section.
   Changed and stronger at this tip. Rename stamps every capture accept
   with an empty line reference (`src/cl/rename.rs:1353`).
   The builder publishes that empty reference into the trace
   directory (`src/cl/trace_builder.rs:658-677`). Fill-waiter
   data responses also carry an empty line reference
   (`src/cl/icache_v2.rs:1102,1115`). Fetch mask-set is gated
   on a valid reference (`src/cl/fetch.rs:1024`), so the
   referenced flag is never set by capture. A check hit
   accepts an invalid staged or response reference
   (`src/cl/fetch.rs:957`). Flush bumps generation but sends
   no revocation (`src/cl/icache_v2.rs:2583,2622,2651`).
   C12 cold-entry gating does not close this: established
   trace mode still checks against no live reference. Spec
   section 4.8b forbids capture without a live installation.
   Recommendation: carry the fetch line reference through
   decode and rename into capture, gate publish and check
   hit on validity, and revoke on flush. A gate alone stops
   all capture until the reference path exists.
2. Mask and generation semantics diverge from section 4.8b.
   FIXED 2026-12-31; see the disposition section.
   The mask is a 1-bit referenced flag per bank half
   (`src/cl/icache_v2.rs:2777`). The spec wants a 4-bit
   start mask per window with a granule fold. No mask
   returns in the response (`src/cl/types.rs:1923-1935`).
   Mask-set takes no window or granule and returns no
   failure (`src/cl/icache_v2.rs:1004-1006`). Generation is
   4-bit and wraps after 15 (`src/cl/icache_v2.rs:2413`).
   The spec wants 8 bits and a drain on wrap. Revocation
   is lossy: flush sends none, other paths send only if
   the flag is set and the depth-8 queue has room
   (`src/cl/icache_v2.rs:2396-2405`). A stalled ring
   response keeps a valid line reference after `ic_inv`.
   Hardware cost to conform is small: state is already
   byte-wide per entry. Recommendation: conform the main
   component and retire the standalone, or amend section
   4.8b to referenced-flag semantics. Do not keep both.
3. Dead parameter constants make the dual knob a trap.
   FIXED 2026-12-31; see the disposition section.
   `MAX_FT_PER_CYCLE`, the conditional ICache constants,
   and `ITLB_LANES` (`src/cl/params.rs:21-32`) have zero
   readers. The pair, trace, and dual defaults
   (`src/cl/params.rs:279-281`) also have zero readers.
   Tops hardcode literals. A flip of
   `MAX_FETCH_REQ_PER_CYCLE` alone composes two lanes with
   scalar TWB, ring, and one bank. The queue FE-1 text
   overstates the composed default. Hardware cost is zero.
   Recommendation: drive the defaults from the constants,
   or delete the constants and state literal composition.
4. The default run validates trace against a stub. FIXED
   2026-12-31; see the disposition section. Default
   mode is trace on bare metal. Check-only always hits.
   Mask-set is a no-op (`src/tb/bare_metal_tb.rs:142`).
   Green default runs say nothing about FE-7. Hardware
   cost is zero. Recommendation: default to cachehier in
   trace mode, or warn loudly.
5. B13 residue. FIXED 2026-12-31; see the disposition section. The fence payload carries form and scope
   (`src/cl/types.rs:4079-4082`) and execution waits
   correctly. The flattened port form is absent. A fence
   on an address or range flush drops silently. The local
   ack is a sink. Recommendation: assert on the silent
   drop, state the ack contract, close B13 as form-only
   or flatten the fields.
6. Prefetch install is extra-spec. FIXED 2026-12-31; see the disposition section. It is wired, suppressed
   by epoch and `ic_inv`, and revokes trace references
   like a fill. A refresh of a resident line revokes
   spuriously (`src/cl/icache_v2.rs:2474-2492`). No spec
   statement owns it. Recommendation: spec it, or ledger
   it as a PL2-owned neighbour mechanism.
7. Test and document gaps. FIXED 2026-12-31; see the disposition section. Shared-pair epoch
   retranslation, dual and fault check-only, `ic_inv`
   pending-fill ack and stalled ring, and the translation
   retry bound have no directed tests. The contents list
   still omits section 4.8a and 4.8b. C14 deliberately
   retains standalone duplicates as regression fixtures,
   so retirement is closed as a decision. No test covers
   capture line-reference validity. Recommendation: add
   UVM scenarios so rows move on evidence.

## Verification

Targeted tests at `136d065`: `icache_uvm` 35, `fe1_slice1`
9, `fe1_slice2` 13, `fe1_slice3` 9, `icache_v2` 22,
`icache_trace_meta` 2, `trace_builder` 3,
`trace_directory` 2, `trace_buffer` 2, `trace_cache` 1,
`trace_confidence` 3, `phase3b_ordinary_consumer` 1,
`phase3c_trace_service` 1,
`phase4_trace_replay_and_recovery` 3. Total 106 passed,
0 failed, 0 ignored. Gates pass: record gate, generated
lint, STE100 0 errors. The INDEX regeneration from gates
was restored. Tree state is unchanged except this record.

Census delta since `f0b0cf9`: none. Spec text is unchanged
at 833 lines. The count stays 56 covered, 49 partial, and
7 implementation-absent. C12 to C14 move no ICache row:
they close queue items and replace the consumer, while
finding 1 and finding 2 keep the section 4.8b rows partial
or absent. Grill restart point is finding 1.


## Finding 1 disposition (2026-12-31)

Human ruling: carry `line_ref` through capture, gate publish
and check-hit on validity, revoke on flush. Standing rule for
this grill: align implementation with spec unless a clause is
functionally wrong. No section 4.8b clause was found
functionally wrong. No spec text changed. Findings 2 to 7 are
untouched.

Mechanism, by leg:

- Fill-waiter responses carry the installed reference
  (`src/cl/icache_v2.rs`): set, victim or resident way, and
  the generation the fill installs at the cycle edge. Error,
  stale-epoch, and back-invalidation-suppressed fills install
  nothing and keep an empty reference. Hit and check-hit
  responses already carried the reference.
- Carriage: Fetch stores the response reference in the PDB
  entry, carries it through the assembly stage into
  `DynInstFetchDecode.line_ref`, Decode copies it to
  `DynInstDecodeRename`, and Rename stamps the capture accept
  with it (`from_trace` rides the same path). The assembly
  stage also owns `from_trace` now; the walk no longer reads
  it from a younger PDB entry.
- Publish gate (`src/cl/trace_builder.rs`): a sealed, retired
  candidate publishes only when every captured slot has a
  valid reference. An empty-reference candidate cancels,
  reclaims its slots, and counts `perf_empty_ref_cancels`.
  The mask-ack publish path has the same gate. An empty
  reference never publishes.
- Check-hit gate (`src/cl/fetch.rs`): a check hit requires a
  valid staged reference and a valid response reference with
  matching identity. An invalid reference on either side
  exits trace mode, revokes the staged entry, and reissues
  as ordinary data, as a check miss does.
- Flush revocation (`src/cl/icache_v2.rs` commit): flush-all,
  VA flush, and range flush enqueue a revocation for each
  trace-referenced line they kill, before the generation
  advance. A response generated in the same cycle as a flush
  or back-invalidation that kills its line forwards with an
  empty reference. A pre-flush trace cannot check-hit
  against a refilled line: the directory entry is revoked,
  and the refilled generation differs from the staged
  reference in any case.

Judgment calls:

- The publish gate checks every captured slot, not only the
  starting slot. Section 4.8b checks every source reference
  before publication.
- A refused candidate cancels instead of deferring. A
  deferred candidate wedges the builder; TraceCache section
  4 cancels candidates on a stale reference.
- Flush revocation keeps the existing mask gate and depth-8
  queue of the eviction and back-invalidation paths. A
  dropped revocation still cannot check-hit: the generation
  identity check rejects it. Lossy revocation itself is
  finding 2.
- A straddling instruction carries the starting window
  reference. The builder publishes the starting reference.
- The bare-metal stub returns empty references, so trace no
  longer installs in the default stub mode. That is the
  section 4.8b form; the stub default itself is finding 4.

Census effect: the capture, check-hit, and flush-revocation
legs of the section 4.8b rows are now covered in function.
The rows stay partial under finding 2 (mask form, generation
width and wrap, lossy revocation, stalled-ring reference).
No row moves class on this evidence alone. The count stays
56 covered, 49 partial, and 7 implementation-absent of 112.

Red-first evidence: four new tests failed before the fix
(fill-waiter reference, flush revocation, empty-reference
publish, invalid-reference check hit in the fetch suite) and
the carriage tests did not compile (no `line_ref` field on
the decode bundles). All pass after the fix.

Verification at `f98744c` plus this change, release profile:
`icache_uvm` 35, `fe1_slice1` 9, `fe1_slice2` 13,
`fe1_slice3` 9, `icache_v2` 24, `fetch` 14,
`trace_builder` 4, `trace_directory` 2, `trace_buffer` 2,
`trace_cache` 1, `trace_confidence` 3,
`phase3b_ordinary_consumer` 1, `phase3c_trace_service` 1,
`phase4_trace_replay_and_recovery` 3, `decode` 4,
`rename` 3, `icache_trace_meta` 2. Total 130 passed,
0 failed. Composed batch also green: `frontend` 1,
`frontend_l2` 2, `phase4_core_integration_matrix` 3,
`delivery_queue` 2, `o3_core_cachehier_tb` 8,
`o3_core_bare_metal_tb` 4, `phase2_frontend_blocks` 4,
`phase3a` 1, `phase3d` 1, `phase3e` 1, `phase3f` 1.
`phase0_config_contracts` does not compile at the base: it
names `PHASE_0A_SHELL` constants absent from `src/` at
`f98744c`. That failure pre-dates this change.

## Finding 2 disposition (2026-12-31)

Standing rule applied: align implementation with spec unless
a clause is functionally wrong. No section 4.8b clause was
found functionally wrong. No spec text changed. Finding 1
changes are preserved. Findings 3 to 7 are untouched.
Uncommitted on branch `icache-audit-fixes`.

Mechanism, by leg:

- Mask form (`src/cl/icache_v2.rs`, `src/cl/types.rs`): each
  window entry holds a 4-bit trace start mask. Mask-set
  carries the line reference, window, and granule, checks
  the live reference, and returns failure on a dead
  reference, a bad window, or a bad granule. Capacity waits
  on ready; it does not fail. The bit index folds the
  granule by XOR, `PC[2:1] XOR PC[4:3]` at the default
  width. Sets merge by OR into the selected window only.
  Mask apply runs before occupant changes at the edge, so
  a same-edge death sees the bit and revokes. Bits clear
  only on an occupant change; a trace victim never clears
  a shared bit.
- Response mask: `ICacheToFetchResp` carries `trace_mask`,
  the selected window mask, and `line_ref_usable`, the
  separate usability mark. Hit, check-hit, and fill-waiter
  responses carry both. A fresh occupant mask is 0. A
  resident fill keeps its mask. Fault and check-miss masks
  are 0.
- Mask producer moves to the builder
  (`src/cl/trace_builder.rs`, `src/cl/fetch.rs`): Fetch no
  longer sets the mask on a data response. The live builder
  sends one mask-set per distinct source window, starting
  window first, before publication. Every source reference
  is rechecked by its mask-set. A failure cancels the
  candidate and counts `perf_mask_fail_cancels`. Publication
  stages only after every accept. The directory path and
  the staged-publication record carry every distinct source
  reference, so a revocation of any source line cancels a
  staged publication. Invalidation wins on the publication
  edge.
- Generation: 8 bits, values 1 to 255, one generation per
  line across both windows. On wrap with a trace consumer
  present, the generation goes to 0, a broadcast revocation
  queues, and no usable reference issues for the resident
  line. Generation 1 is reused only after the broadcast is
  delivered to every fanout consumer. Without a trace
  consumer, wrap goes 255 to 1 directly, because no old
  reference exists in that composition.
- Lossless revocation: the queue depth is 16, at least the
  8 resident lines plus margin; `enable_trace_revoke`
  asserts the geometry. One entry fans out to the trace
  directory, the builder, the trace cache, and Fetch. The
  head pops only when every consumer accepts. Killing
  events reserve queue room in the up step, demand first.
  A fill that cannot revoke a referenced victim bypasses
  installation; waiters still get data, with no reference.
  Prefetch drops without room. Flush and `ic_inv` wait in
  their FSMs; the `ic_inv` ack waits with them. Flush-all
  and wrap use one broadcast entry, the
  `ICACHE_LINE_REF_ALL` sentinel, which also cancels
  builder in-flight captures that set no mask bit yet.
  Referenced means any window mask bit set.
- Consumers: the directory invalidates on any path
  reference or the broadcast. The builder cancels
  in-flight candidates, a staged mask-set, and a staged
  publication. The trace cache clears staged selections
  and continuations, through a separate ext callee for the
  unique call site rule. Fetch clears staged PDB and
  assembly-stage references; its revocation input is
  registered, not bypass, because Fetch already calls the
  ICache in the same once phase. The check-hit usability
  gate covers the delivery cycle.
- Stalled ring response: a response delivered in the kill
  cycle, and a response held in the ring, keep their data
  and reference and lose only `line_ref_usable`. Fetch
  gates check-hit on usability and never carries an
  unusable reference into capture.
- Standalone duplicate: `ICacheTraceMetaCL` stays. The C14
  landing deliberately retained the Phase 1 to 5 harnesses
  as regression fixtures, and four phase fixture files
  drive its synthetic install, access, revalidate, and
  hold interface, which the main component does not
  expose. Migrating those fixtures is separate work. The
  main component is now the normative section 4.8b form;
  the standalone header says fixture only, and names its
  wrap limitation: it signals directory invalidation but
  does not drain before reuse.

Judgment calls:

- One mask-set per distinct source window, not only the
  starting window. Section 4.8b checks every source
  reference before publication, and the mask bit registers
  revocation interest for every source line. This closes
  the death-after-revalidate race for non-start lines.
- No Fetch mask-exclusion consumer yet. The response mask
  is returned, but Fetch stores no complete-mask state, so
  no start is excluded by mask. Exclusion is an optional
  optimization; a set bit never proves a hit. The rows
  that need exclusion evidence stay partial.
- A live builder without the mask port publishes directly.
  That is the fixture form for compositions with no ICache
  authority. Composed paths bind the port. The bare-metal
  stub returns mask-set failure, so trace does not publish
  in stub mode, as with empty references in finding 1.
- Revocation queues only when the fanout is enabled.
  Enabling it is the composition contract that trace
  references exist. A composition without trace consumers
  cannot deadlock on flush-all or wrap broadcasts.
- Bridge-held response copies are not visible to the ring
  marking. Fetch staged-reference clearing, the check-hit
  identity and usability gates, builder mask-set failure,
  and the generation-0 drain cover the composed paths.
  No stronger claim is made for bridge aliases.

Census effect: row 3.2a moves partial to covered; the
response now carries the mask, with directed evidence.
Rows T5 and T7 move absent to partial; window and granule
mask-set and the mask read path exist in the main
component with directed tests, but no UVM scenario and no
mask-exclusion consumer. Other section 4.8b rows stay
partial on UVM and neighbour evidence, not on mechanism.
The count moves from 56 covered, 49 partial, and 7
implementation-absent to 57 covered, 50 partial, and 5
implementation-absent of 112.

Red-first evidence: seven new tests were written first.
The ICache tests did not compile against the old form, 25
errors: no response mask, no usability mark, no fanout
ports, no broadcast sentinel, and the old mask-set form.
The builder tests named the absent mask port. All seven
pass after the fix: mask window, granule fold, OR merge,
failure return, and response mask; 8-bit wrap drain;
lossless queue backpressure at depth 16 with a held
`ic_inv`; flush-all broadcast; stalled ring usability;
builder mask-set before publication with failure cancel;
builder revocation of in-flight and staged publication.

Verification at `f98744c` plus findings 1 and 2, release
profile: `icache_uvm` 35, `fe1_slice1` 9, `fe1_slice2`
13, `fe1_slice3` 9, `icache_v2` 29, `fetch` 14,
`trace_builder` 6, `trace_directory` 2, `trace_buffer` 2,
`trace_cache` 1, `trace_confidence` 3,
`phase3b_ordinary_consumer` 1, `phase3c_trace_service` 1,
`phase4_trace_replay_and_recovery` 3, `decode` 4,
`rename` 3, `icache_trace_meta` 2. Total 137 passed,
0 failed. Composed batch also green: `frontend` 1,
`frontend_l2` 2, `phase4_core_integration_matrix` 3,
`delivery_queue` 2, `o3_core_cachehier_tb` 8,
`o3_core_bare_metal_tb` 4, `o3_core` 1,
`phase2_frontend_blocks` 4, `phase3a` 1, `phase3d` 1,
`phase3e` 1, `phase3f` 1. Total 29 passed, 0 failed.


## Findings 3 and 4 disposition (2026-12-31)

Standing rule applied: align implementation with spec unless
a clause is functionally wrong. No clause was found
functionally wrong. No spec text changed. Findings 1 and 2
changes are preserved. Findings 5 to 7 are untouched.
Uncommitted on branch `icache-audit-fixes`. The shipped
composed default stays scalar, and `nova_run` named modes
stay dual where they were dual.

Finding 3 mechanism, by leg:

- One knob: `MAX_FETCH_REQ_PER_CYCLE` in `src/cl/params.rs`
  is the composed-default selector. The conditional
  constants derive from it: `ICACHE_NUM_BANKS`,
  `ICACHE_TWB_SIZE`, `ICACHE_RESP_DEPTH`, the new
  `ICACHE_BANK_SETS` (8 half-sets spread over the banks, so
  total geometry is invariant), `ITLB_LANES`, and
  `DUAL_FETCH_DEFAULT`. `MAX_FT_PER_CYCLE` derives from
  `PAIR_ENABLE_DEFAULT`, and `MAX_TAKEN_PRED_PER_CYCLE`
  equals it: Frontend spec section 2 ties both to
  `pairEnable`, and pair and dual fetch are independent
  enables. Flipping the fetch knob alone does not enable
  pair or trace.
- Defaults read the constants, not literals: `ICacheV2CL`
  (TWB, ring, lanes, banks, bank sets), `MMUCL` (ITLB
  lanes), `O3Cpu` and its bridge, `O3Core`, `FrontendV2`,
  `FetchCL`, `BACV2`, `BPredUnitV2CL`, `DecodeCL`, and both
  testbench tops. In composition the MMU lane count follows
  the composed `LANES` generic, which defaults to the knob
  and equals `ITLB_LANES` there; an explicit composition
  keeps its chosen lane count on both sides.
- Named modes pin their geometry: `nova_run` mode dispatch
  already did, and the Sail cosim dispatch in
  `src/tb/sail-cosim.rs` now pins every parameter of every
  mode. Before this change, scalar cosim modes relied on
  the generic defaults for lanes and geometry, so a knob
  flip would have silently made a named scalar mode dual.
- Queue FE-1 text now states the actual composed default:
  scalar generic default, explicit dual geometry in named
  modes, one-constant flip to the coherent dual form. The
  earlier text claimed the dual form as the composed
  default.

Finding 4 mechanism, by leg:

- `nova_run`: a trace mode (T8/T4, the default mode is T8)
  with no explicit testbench choice defaults to cachehier,
  with a note on stderr. An explicit choice stands: the
  `--tb` flag or `PYO3_TB` counts as explicit. Scalar and
  paired modes keep the bare-metal default.
- The bare-metal stub cannot validate trace, loudly:
  constructing `O3CoreBareMetalTb` with trace enabled
  prints `TRACE_STUB_WARNING`, which names the missing
  ICache authority and the cachehier remedy. This covers
  explicit bare-metal trace in `nova_run`, in Sail cosim,
  and in library use. Check-only in the stub now returns
  `CheckMiss`, never an always-hit, in the same form as
  the mask-set failure from finding 2. No trace installs
  in stub mode, and no green stub run can be read as trace
  evidence.

Judgment calls:

- Defaulting trace to cachehier, not only warning: the
  queue states T8 as the default mode and FE-7 as landed
  live, so the default run must exercise the live ICache
  path. Warning alone would keep the default green run
  silent about trace. Explicit bare-metal trace remains
  available for frontend-only work, with the warning.
- `EARLY_FTQ_DEFAULT` still has no reader. No composed
  generic carries an early enable; early operation is
  selected by predictor latency in the named modes. The
  constant is left as the Phase 0A contract value rather
  than wired to a structure that does not own it. It is
  outside the finding 3 constant list.
- `FrontendTraceConfig` presets keep literal geometry.
  They are named build presets, not composed defaults, and
  a knob flip must not rewrite a named preset.

Census effect: row 2.1 moves partial to covered. The dual
defaults are now driven by `maxFetchReqPerCycle`, with
directed evidence at both values. Finding 4 moves no
census row: the stub default was a run-configuration
defect, not a spec row, and the section 4.8b rows stay
partial on UVM evidence. The count moves from 57 covered,
50 partial, and 5 implementation-absent to 58 covered, 49
partial, and 5 implementation-absent of 112.

Red-first evidence: the new `frontend_defaults` test was
written first. With the knob temporarily flipped to 2
against the old code, it failed with 5 type-mismatch
errors (ICache, MMU, `O3Cpu`, and both testbench tops
composed two lanes with scalar geometry) plus the absent
trace-mode and stub-warning surface. After the fix, the
same test passes at knob value 2 and at the restored
shipped value 1. The type-identity assertions pin each
top default to the constants, so a future literal default
that disagrees fails to compile.

Verification at `f98744c` plus findings 1 to 4, release
profile. At knob value 2 (temporary flip, then restored):
`frontend_defaults` 4, `o3_core_bare_metal_tb` 4, and
`o3_core_cachehier_tb` 8 passed, so the coherent dual
default elaborates and runs. At the shipped scalar value:
`frontend_defaults` 4, `fe1_slice1` 9, `fe1_slice2` 13,
`fe1_slice3` 9, `icache_v2` 29, `fetch` 14, `frontend` 1,
`frontend_l2` 2, `phase4_core_integration_matrix` 3,
`icache_uvm` 35, `o3_core_bare_metal_tb` 4,
`o3_core_cachehier_tb` 8, `trace_builder` 6, `decode` 4,
`rename` 3, `bac_l2` 2, and `bpred_unit_v2` 1. Total 151
passed, 0 failed. `nova_run` builds and was smoke-run on
a minimal exit ELF in four forms: default trace selects
cachehier with the note and passes; explicit bare-metal
trace and `PYO3_TB=bare_metal` trace pass with the stub
warning; scalar mode keeps bare metal with no warning.


## Findings 5 to 7 disposition (2026-12-31)

Standing rule applied: align implementation with spec unless
a clause is functionally wrong. One clause was functionally
wrong. Section 4.7 said forms 1 and 2 ignore the fence
fields. A fence dropped without a signal leaves stale TLB
entries in place. Every composed producer attaches a fence
only to flush form 0. The spec now makes a nonzero fence
form on form 1 or form 2 a protocol violation, and the code
asserts at intake. Findings 1 to 4 changes are preserved.
Uncommitted on branch `icache-audit-fixes`. Main is
untouched. Queue B13 closes on this record.

Finding 5 mechanism, by leg:

- Flattened port form (`src/cl/types.rs`): `ICacheFlushReq`
  carries `fence_form`, `fence_scope_addr`,
  `fence_scope_asid`, and `fence_scope_vmid`. No
  `Option<MMUFence>` stands on the port. Port form 0 is no
  fence. Forms 1 to 3 are the virtual-memory, virtualized,
  and guest fences of spec section 4.7. The MMU neighbour
  form is the port form minus one. Fetch flattens the commit
  fence bundle at presentation. The PL2 DVM producer and the
  bare-metal stub use the flattened fields. Intake masks the
  form to two bits.
- Silent-drop assert (`src/cl/icache_v2.rs` flush intake): a
  nonzero fence form on a by-VA or range flush asserts. A
  scope field without a fence form asserts. No fence drops
  without a signal.
- Ack contract (spec section 3.5 and the flush intake
  comment): one acknowledge answers each accepted request,
  after invalidation, fence completion, and miss-entry
  drain. A producer with a completion order waits for the
  acknowledge. The local Fetch producer does not wait. Flush
  ownership blocks new fetch acceptance and the epoch voids
  held translations, so the local acknowledge is a
  completion notice only. The DVM producer waits for the
  acknowledge as its completion, through the participant
  adapter to PL2.
- Spec section 3.5 lists the scope fields. Section 4.7
  states the fence placement rule above.

Finding 6 mechanism, by leg:

- Spec section 4.8c now owns prefetch install, in STE100
  form. Section 3.3 lists the push port. The contents list
  names sections 4.8a, 4.8b, and 4.8c.
- Accept and suppress: a push installs only in the idle
  flush state with a matching flush epoch. A stale epoch,
  flush work in flight, or a physical invalidation for the
  same line drops the push. The invalidation wins in the
  same cycle. A later push is a new copy and can install
  after the invalidation acknowledge. A push without
  revocation room drops. No revocation drops for a push.
- Install and revoke: a new line installs in the victim
  way, writes both banks, updates replacement, clears both
  trace masks, and advances the generation. A referenced
  victim revokes before use, as a demand fill does.
- Resident refresh fix (`src/cl/icache_v2.rs` commit): a
  push for a resident line updates the bytes only. The
  occupant, generation, trace masks, and live line
  reference stand. No revocation sends. Before this fix the
  refresh revoked the live reference, advanced the
  generation, and cleared the masks.

Finding 7 mechanism, by leg:

- The UVM environment (`tests/icache_uvm.rs`) gains agents
  for physical invalidation, prefetch push, and mask-set,
  monitors for the invalidation acknowledge and the
  revocation fanout, and ten coverage bins. The revocation
  fanout is live in every scenario whose geometry fits the
  queue depth. The alt-geometry form runs without a trace
  consumer, as its resident lines exceed the queue depth.
- `trace_dual` covers dual check-only on both lanes, dual
  check fault with check miss, shared-pair epoch
  retranslation as separate lane requests, and the
  parked-retry bound under new hit work on the parked bank.
- `trace_single` covers capture line-reference validity for
  a fill waiter, a hit, a check miss, a translation fault,
  and a permission fault. It covers prefetch install,
  resident refresh, and stale-epoch suppression. It covers
  physical invalidation against a pending fill, with the
  acknowledge held until the fill answers, and against a
  stalled ring response, with data and reference stable and
  usability cleared.
- Defect found by the new scenarios: the revocation enable
  was resettable state. The UVM reset cycle cleared it, so
  no revocation delivered in that environment. The same
  hazard stood in any composed run that ticks reset after
  composition. The enable is structural now. The fanout
  caller vectors are empty without a trace consumer and
  hold one bound caller each with one. No resettable enable
  flag stands. A directed test ticks reset after
  composition and checks revocation delivery.
- The contents list names sections 4.8a and 4.8b, and the
  new section 4.8c with them.

Judgment calls:

- The fence assert replaces the ignore clause, for the
  stale-TLB reason above. No producer needed a change of
  behaviour. Fetch already attaches a fence only to flush
  form 0, and the DVM producer sends no fence.
- A resident refresh updates the bytes and keeps the line
  identity. The push source owns byte coherence for the
  resident line, as PL2 owns the line it pushes. A refresh
  with different bytes under a live trace is a producer
  coherence fact, not an occupant change.
- The revocation-room reserve stays conservative for a
  resident refresh. A push can still drop when the queue
  has no room, even though a refresh sends no revocation.
  Prefetch is speculative. The spec states the drop.
- Capture validity is checked at the ICache boundary in the
  UVM scenario. Builder publish and Fetch check-hit gates
  keep their directed tests from finding 1.

Census effect: row 3.5a moves partial to covered. The
flush port carries the literal fence form and scope fields.
Row 4.7e moves partial to covered. Both by-VA and range
forms assert on a fence, with directed evidence, and the
UVM flush scenario checks form 1 issues no fence. Section
4.8c adds two rows. P1, accept and suppress by epoch,
flush state, and physical invalidation, is covered. P2,
install with victim revocation and resident refresh, is
covered. The dual, trace, and invalidation legs named in
finding 7 now have UVM evidence. Their rows stay partial
on Fetch-owned, neighbour, and mask-exclusion legs. No row
moves on a leg this record does not define. The final
count is 62 covered, 47 partial, and 5
implementation-absent of 114.

Red-first evidence: the finding 5 tests did not compile
against the old port form, 7 errors for the absent
flattened fields. The resident-refresh test failed with 4
revocations delivered where none may send. The reset test
failed with no revocation after a reset cycle. All pass
after the fixes. The shared-pair retranslation, dual and
fault check-only, invalidation, retry-bound, and capture
scenarios passed on first run against the finding 1 and 2
mechanism, apart from the revocation-enable defect above.

Verification at `f98744c` plus findings 1 to 7, release
profile: `icache_uvm` 37, `icache_v2` 35, `fetch` 14,
`fe1_slice1` 9, `fe1_slice2` 13, `fe1_slice3` 9,
`frontend_defaults` 4, `frontend` 1, `frontend_l2` 2,
`trace_builder` 6, `trace_directory` 2, `decode` 4,
`rename` 3, `commit` 4, `dcache_dvm_shared_uvm` 6,
`o3_core_bare_metal_tb` 4, `o3_core_cachehier_tb` 8.
Total 161 passed, 0 failed. `nova_run` builds.
`cargo check --all-targets` shows only the pre-existing
`phase0_config_contracts` failure at the base. Gates pass:
record gate, generated lint, STE100 0 errors.

## Residue disposition (2026-12-31)

Standing rule applied: align implementation with spec unless
a clause is functionally wrong. No residue clause is
functionally wrong, and no residue row is a functional
deviation, so no code changes. All 52 residue rows
(47 partial, 5 implementation-absent of 114) disposition
below. Uncommitted on branch `icache-audit-fixes`, on top
of `b8fc1ab`. No push.

| Class | Rows | Count | Disposition |
|---|---|---|---|
| Mandated absence | 0.5, 1.3, 6.1 | 3 | Spec forbids the mechanism: no dirty lines, writeback, or eviction notice; no translation, walk, steering, or prediction ownership; no permission or ASID in tag, synonym or duplicate-tag detection, or runtime window split. Absence is conformance. Adding hardware violates spec. |
| Neighbour absence | 3.4b | 1 | Single page walk is MMU-owned. ICache environment uses a peer model. Verify in the MMU census, not here. |
| Timing unverified | 5.10 | 1 | Order path budget and rare-case parked cost have no FO4 or timing model in block verification. Stated unverified-by-model. No functional claim rests on it. |
| Neighbour-owned partial | 0.4, 1.1, 3.1b, 4.2a to 4.2d, 4.7a, 4.7b, 4.7f, 4.7g, 4.9, D1, D3, D4 | 15 | ICache leg verified. Closure needs composed or neighbour evidence from the owning block: fence sweep, composed wiring, privilege and TLB semantics, guest fence, identity translation, Fetch retention and phase recovery. Routed to owners. No ICache code owed. |
| Verification-depth partial | 4.1a, 4.3a, 4.4e, 4.4f, 4.7j, 5.1, 5.2, 5.3, 5.6, 5.7, 5.8, 5.9, 1.4, 6.2, D8, T1, T2, T3, T6, T8, T9, T10, T11 | 23 | Mechanism conforms. Residue is internal phase, exact-cycle, and neighbour evidence depth, plus the bridge-alias claim this record does not make. Rows 1.4 and 6.2: `ic_inv` exists with directed and UVM evidence; stale row text in the UVM verification record is corrected, historical class and counts there stand. |
| Mask-exclusion deferred | T5, T7 | 2 | Mask-set window and granule and the response mask read path landed in finding 2. No Fetch complete-mask exclusion consumer exists. Spec section 4.8b line 755 constrains exclusion only: only a complete current mask can exclude a start, and a set bit never proves a hit. No clause mandates exclusion, so the constraint is vacuously satisfied. Deferred as an optional optimization that saves check-only traffic only. |
| Derived-width form | 2.3, 2.4, 3.1c, 3.3b, 3.4d | 5 | Rust field types are wider than spec derived widths. Normalization masks make values functionally aligned. Literal width fields defer to SV emission, where widths materialize. |
| Mandated-absence legs | 2.6, 4.4c | 2 | No synonym detection and no duplicate-tag detection inside partial rows. Absence is conformance, as above. |

Count check: 3 + 1 + 1 absent, and 15 + 23 + 2 + 5 + 2
partial. Total residue 52. Census counts are unchanged
and stated honestly: 62 covered, 47 partial, and
5 implementation-absent of 114. The absent label splits
as 3 mandated absence, 1 neighbour absence, and
1 timing-unverified. No absent row is missing hardware.
Absent does not mean unimplemented feature.

## Composed dual+trace cachehier evidence (2026-12-31)

New test tests/composed_trace_cachehier.rs runs one hot-loop
program on the cachehier testbench. The form is dual lanes,
paired prediction, trace on, 4 banks, TWB 8, ring 40, FTQ 16.
The program runs 800 iterations in two phases. A fence.i separates the phases. A sum check sets the exit code.
The trace-off dual baseline runs the same program.

First run found a defect. Capture and publish worked:
208 published, 208 directory installs. Trace service never
engaged: 0 check-only requests, 0 check hits, cycles equal
to baseline. Two causes, both spec deviations outside ICache:

1. Fetch gated directory lookup on TCT preference and sent
   negative TCT feedback on each directory miss. Cold misses
   trained 28 confidence entries from 2 to 1. Lookup then
   stayed off. BACv2 section 6.2b: preference gates only the
   ownership switch of an eligible start, and a miss or
   refusal is not a negative update. Fetch section 4.4a
   starts the lookup beside the window access. Fix: lookup
   is ungated, a miss sends no feedback, and entry on a hit
   uses the section 6.2b decision with retry trial. The
   scalar-override rule needs Decode prefix facts and stays
   unimplemented in Fetch.
2. Builder install carried an empty translation context.
   Lookup carried the current privilege and roots. Identity
   never matched. TraceCache spec: identity includes the
   translation context, and the builder records context.
   Fix: context rides Fetch to Decode to Rename to capture
   to install, beside the line reference.

A dead directory lookup probe also gained its increment.
Red first: the composed test failed on 0 check-only
requests before the fix and passes after it.

Evidence after the fix, trace on: exit 0, 7217 committed,
6647 cycles. Directory lookups 1940, installs 208,
invalidations 4. Published 208, empty-reference cancels 0,
mask cancels 0. Check-only sent 1629, check hits 1618,
check misses 0, revokes 0. The fence phase invalidates and
re-publishes; service resumes. Baseline trace off: exit 0,
7217 committed, 6647 cycles. Cycles are equal: check-only
service has the same latency path in this model, so this
run proves correctness and engagement, not a cycle gain.
TCT feedback is per check hit (1616 applied, 2 dropped),
not the section 6.2b threshold observation. That residue
stays open for the TCT owner.

Row mapping, 15 neighbour-owned partials: row 1.1 composed
wiring closes. Rows 0.4, D1, D3, D4 gain composed fence and
dual-lane evidence and stay partial on owner legs. Rows
3.1b, 4.2a to 4.2d, 4.7a, 4.7b, 4.7f, 4.7g, 4.9 stay
partial: this run is M-mode bare translation and does not
exercise privilege, paging, guest fence, or identity
translation. Census moves to 63 covered, 46 partial, and
5 implementation-absent of 114.

## Composed Sv39 paging cachehier evidence (2026-12-31)

New test tests/composed_paging_cachehier.rs runs one program
on the cachehier testbench. The form is dual lanes, paired
prediction, trace on, 4 banks, TWB 8, ring 40, FTQ 16.
M-mode boot writes satp for an Sv39 root with ASID 1. Boot
then drops to S-mode with mret. S-mode executes through the
ICache under translation. No code change was necessary. No
defect was found. The first hang was a test defect: MPRV
stayed set for the M-mode exit store, and the store faulted
as a user access. The program now records that fault as
evidence and clears MPRV before data access.

Evidence, exit 0, 7774 committed, 13857 cycles. Phase
bitmap 0x7FF: all 11 phases pass. Trace under paging:
published 228, directory installs 228, directory lookups
4825, invalidations 26. Check-only sent 1652, check hits
1631, check misses 0, revokes 0. The hot loop runs 800
iterations in S-mode with fence.i between the halves. The
sum check passes. Trace identity matches under the S-mode
translation context.

Privilege and context: M-mode fetch continues with satp
set and MPRV set with MPP as user. A data load in that
state faults with cause 13. Fetch uses actual privilege.
MPRV applies to data only. In S-mode, a user page with
execute permission faults on fetch. A supervisor page
executes. An ASID switch to a second root changes the alt
page target. The global page gives the same target under
both ASIDs. A return to ASID 1 gives the first target.

Translation: a 2 MiB megapage leaf serves two stubs at
offset 0 and offset 0x8000. The offset splice is native.
Fetch faults: a no-execute leaf, an unmapped page, and a
user page each trap to the S handler with cause 12. The
handler records scause and stval, sets sepc to the resume
address in sscratch, and returns with sret. Four faults
in total. The fourth fault is the permission phase below.
The composed fault cause is 12 from the neighbour walk.
The block access fault cause 1 leg stays with its block
evidence.

Fence scope and sweep: a PTE remap with no fence gives the
stale target. A scoped sfence.vma by address and ASID
exposes the new target. A remap with an other-ASID
sfence.vma keeps the stale target. An sfence.vma with no
scope exposes the new target. An address-only sfence.vma
exposes a remapped global page. Execute permission
removal: the alt page executes, the PTE loses execute
permission, a scoped sfence.vma runs, and fetch faults
with cause 12 and stval at the alt address. Permission
restoration and a scoped fence make the page execute
again. No stale permission survives the fence. The global
retention observation is not asserted: an address and
ASID fence exposed the remapped global target in this
run, by sweep or by eviction. The architecture permits
either result.

Fence.i in S-mode: a store changes a resident stub word.
A call before fence.i gives the old marker. A call after
fence.i gives the new marker. Identity: an S-mode stub at
a virtual address equal to its physical address clears
satp, fetches with a bare root, restores satp, and
returns. Paging works after the excursion. M-mode boot
is also identity fetch with satp set.

Guest forms are not reachable in the composed form.
misa reads 0x800000000034112f. The H bit is clear.
hfence.vvma and hfence.gvma in M-mode trap with cause 2,
illegal instruction. The handler records the cause and
skips each instruction. sfence.vma in M-mode executes.
Guest translation and the guest fence need the H
extension in the composed configuration. That is a
configuration fact, not an ICache defect. The MMU
two-stage mechanism keeps its MMU census evidence.

Reset: a second test runs the same program, then resets.
Before reset: ITLB 3 valid, DTLB 1 valid, ICache tags 16
valid, flush epoch 58. After reset: ITLB 0, DTLB 0, L2
TLB 0, ICache tags 0, replacement bits 0, epoch 0. The
neighbour TLB reset is observable composed.

Row mapping, neighbour rows from the composed trace
section. Rows 0.4, 3.1b, 4.2a, 4.2b, 4.7b, and 4.9 close.
Row 0.4: fresh permission and fence sweep are composed;
tag contents keep the state census. Row 3.1b: context,
actual privilege, and MPRV are composed. Row 4.2a: the
neighbour TLB and walk run composed. Row 4.2b: response
permission, fault, and megapage splice are composed.
Row 4.7b: scope selectivity and sweep are composed; ack
waits fence in block evidence; walk drain is MMU-internal
with MMU fence evidence. Row 4.9: reset of tags,
replacement, and neighbour TLBs is composed; miss entry
and park slot legs keep block evidence.

Rows 4.2c, 4.2d, 4.7a, 4.7f, 4.7g, D1, D3, and D4 stay
partial. Row 4.2c: context names the address space
composed; a multi-hit is a neighbour violation and is
not composed. Row 4.2d: walk fault to Fetch is composed;
context latch at acceptance and no TLB fill on walk fault
keep block and MMU evidence. Row 4.7a: fence form 1 is
composed; virtualized and guest forms need H. Row 4.7f:
the guest fence is not reachable composed, per misa
above. Row 4.7g: identity fetch is composed; a flush by
virtual address with a zero root has no composed
producer. Rows D1, D3, and D4 gain dual-lane paging,
fault, and fence evidence and stay partial on Fetch
retention and phase legs.

Census moves to 69 covered, 40 partial, and 5
implementation-absent of 114. Six rows close. No row
regresses.

Verification, release profile: composed_paging_cachehier
2, composed_trace_cachehier 1, icache_uvm 37, fetch 14,
frontend_defaults 4, mmu 4, itlb 10, mmu_uvm 16. Total 88
passed, 0 failed. Gates pass. Uncommitted on branch
icache-audit-fixes. No push.

## Verification-depth legs batch (2026-12-31)

Rebased onto origin/main preserving the paging evidence
commit as 23d9be6. Uncommitted batch on top. No production
code change. No defect found. No spec clause is functionally
wrong.

New exact-cycle test exact_cycle_timing_legs in
tests/icache_uvm.rs uses the Mini bare-Sim harness. Each
Mini method is one tick. Tick counting is the cycle
assertion. Combined-input ticks drive same-cycle
coincidences deterministically. State reads in Mini lag
the delta commit by one tick. Output timing is the
assertion. State assertions read one tick later.

Legs driven: hit latency one cycle with translation issue
in the accept cycle and no accept-cycle response (5.1,
4.1a). Fault answer responds in the answer cycle with no
miss allocation and replacement and tag state unchanged
(4.1a). Late translation responds in the answer cycle
with no serial cycle (5.3). A same-cycle translation
response resolves a just-accepted request in the accept
cycle (5.8). A miss allocates in the answer cycle, the
memory fetch issues exactly one cycle after allocation,
silence holds during memory latency, and the fill
response lands in the memory-response cycle (5.2 ICache
leg, 5.8). The stored victim way is read before the fill
and the fill installs in that way (4.4e). A TWB slot
frees at the resolution edge: answering one held request
and presenting a fifth in the same cycle refuses the
fifth, and the next cycle accepts it. Held entries record
the accept epoch (4.3a). Flush work starts the cycle
after acceptance: form 0 invalidation and ack cycles are
exact, and form 1 flush translation issues in accept+1
(4.7j, 5.3 flush leg). A fill in the flush-done state
answers the waiter and acknowledges in that same cycle,
and the stale fill installs nothing (5.8, 5.9). A
same-tick fill and flush acceptance answers the waiter
that cycle, and flush invalidation wins at the edge with
exact ack timing (5.9). A check-only request against a
pending miss returns check miss in its answer cycle,
joins no miss entry, allocates none, and the fill answers
only the data waiter (section 4.8b). A translation answer
in the fill cycle for its line skips the freed miss
entry, parks, and hits next cycle with no second memory
fetch (5.6, 5.7).

Rows closing: 4.1a, 4.3a, 4.4e, 4.7j, 5.1, 5.3, 5.6,
5.7, 5.8, 5.9, 1.4, and 6.2. The internal legs close on
structural evidence stated here: a pure set read and a
refill tag or replacement read leave no observable trace,
the TWB entry field census captures no cache state, the
phase order is the literal up_step phase sequence with
commit applying fill before flush invalidation, and
rows 1.4 and 6.2 rest on the directed, UVM, and composed
ic_inv evidence plus the interface census. No stimulus
can prove those legs. Keeping them partial would state a
verification gap that does not exist.

Rows staying partial from this batch, with reasons:
4.4f, the FO4 order-path budget has no timing model and
stays unverified-by-model, as row 5.10 states. 5.2, the
walk-latency leg is neighbour-owned; the ICache leg is
exact above. D8 and T1, T2, T3, T6, T8, T9, T10, and
T11 stay partial on Fetch-owned, neighbour, and
bridge-alias legs that block evidence does not define;
the trace mechanism legs gain the check-only pending-miss
evidence above. No row regresses.

Census moves to 81 covered, 28 partial, and 5
implementation-absent of 114. Twelve rows close.

Verification, release profile: icache_uvm 38 passed,
0 failed, including the new exact-cycle test. Gates and
targeted counts are in the batch report. Uncommitted on
branch icache-audit-fixes. No push.

Row definitions for D8 and T1 to T11 now stand in the
UVM verification record, section 4.8a and 4.8b row
definitions. The remaining legs split three ways:
block-driveable evidence depth, neighbour or composed
evidence, and code-form or permanent-exclusion rulings.
Census counts above are unchanged by the definitions.

## Fetch legs D1, D3, D4 and trace legs T8, T11 (2026-12-31)

Uncommitted batch on branch `icache-audit-fixes`, on top of
`146e4df` (`origin/main`). No spec clause is functionally
wrong. One defect was found and fixed. Row definitions for
D1, D3, and D4 now stand in the UVM verification record
beside D8 and T1 to T11; they had no written definitions
before this batch. T8 and T11 keep their definitions there:
source reference recheck before publication and transfer
with revocation before use, and invalidation ack after no
older copy can become usable with concurrent install or
transfer losing and no epoch reliance.

Fetch evidence, new test
`dual_bank_conflict_refused_younger_represents_with_successor`
in `tests/fetch.rs`. The sink models the ICache bank
refusal; ICache acceptance itself keeps its block evidence
in `icache_uvm` and `fe1_slice2`. A taken FT A at window
`0x1000` and its target B at `0x1080` name bank 0. B's
fallthrough C at `0x10a0` names bank 1. A and B arrive as
one pair insert. The first presentation is A+B and accepts
A only, the oldest feasible prefix (D1, D4). B stays at the
FTQ cursor. The next cycle presents B+C and both accept:
retention, re-presentation, and phase recovery with no
bubble (D3, D4). A is presented exactly once. No resteer
reaches the predictor, so no prediction replay occurs. The
cancellation leg of D3 rests on the interface census: no
Fetch cancellation port can release an accepted ICache
transaction, and the discarded-transaction Fetch test
keeps the slot until the late response.

Revocation fanout evidence, new test
`t8_t11_revocation_fanout_head_pops_only_when_all_accept`
in `tests/icache_v2.rs`. The harness now binds four
separate sinks: directory, builder, trace-cache, and
Fetch. Per-fanout delivery was unobservable with one
shared sink before this batch. With only the Fetch
consumer stalled, a physical invalidation of a referenced
line sends its ack, a check-only request then misses, and
mask-set on the dead reference fails. No older copy can
become usable before delivery, which is the T11 ack
condition, and publication recheck loses (T8). No consumer
receives a partial delivery and the queue head does not
pop. On release, each consumer receives the same
reference exactly once and the queue empties.

Transfer evidence, new test
`t8_t11_transfer_recheck_dead_ref_and_same_cycle_revoke_win`
in `tests/trace_cache.rs`. A dead second source reference
at transfer recheck revokes the whole transfer; no live
prefix becomes usable. A revocation with no validation
that cycle clears the staged selection. Red first: a
selection staged in the same cycle as its revocation
survived, because `TraceCacheCL` cleared staged selections
before staging new ones in one commit. A later validation
with stale live facts could then transfer a dead trace.
The fix moves the revocation clear after staging in
`src/cl/trace_cache.rs`, so invalidation wins a concurrent
staging, as section 4.8b requires. The composed transfer
path is the Fetch check-only path, not `TraceCacheCL`
validation, which has no composed producer; composed
evidence stands in the composed trace section above and
the Fetch check-hit gate test. This batch does not claim
composed `TraceCacheCL` transfer.

Rows D1, D3, D4, T8, and T11 close. Census moves to 86
covered, 23 partial, and 5 implementation-absent of 114.
Five rows close. No row regresses.

Verification, release profile, exact counts are in the
batch report. Gates pass. Uncommitted on branch
`icache-audit-fixes`. No push.
