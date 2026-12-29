---
kind: landing
date: 2026-12-29
topic: l1d-pl2-uvm-verification
queue-id: B3
blocks: [L1DCacheCL]
supersedes: []
---

# Nova DCache I2: paired VA/PA load slice (L1D side)

Slice I2 of `docs/plans/2026-12-29-dcache-gap-closure-plan.md`
with its V4 verification extension, implementing the L1D side of
the paired load in `docs/spec/block/L1DCache_Block_Spec.md`
(1.1/1.3/1.4/1.6, 2.4/2.5/2.9, 3.3, 4.2) and
`docs/adr/ADR-0005-l1d-paired-load.md`. Nothing committed or
pushed; the diff is left uncommitted in the worktree.

Rulings applied: Q1 scalar loads route through Parent/LoadUnit
at cutover, so this slice is the L1D interface target only and
does not edit `lsq_v2`, `dtlb_probe` or `mmu`; Q2 B63 DTLBProbe
retire supersedes the ADR-0005 DTLBProbe rework, so the
continuation is the direct DTLB PA broadcast form; Q5 production
geometry defaults stand (spec 7: 64 sets x 8 ways, R=3,
ResponseBufferDepth=16, NumSbufLines=16). A6 semi-auto: spec
phasing stands. Judgment calls below are semi-auto-ruled under
the hw-dev class rules (interface fields from spec payloads,
rare-case cost, bandwidth coherence); no hard seam needed a
human ruling inside the standalone L1D boundary.

## Interface (additive types, legacy path live)

`PairedLoadPrologue` (1.1), `PairedLoadContinuation` (1.4 PA
continuation form), `PairedLoadStatus` (1.3) and
`PairedLoadResp` (1.6) are additive in `src/cl/types.rs`; the
legacy probe trio and independent PA read stay live for the
composed path until cutover. The load key is `(tid, cflow_hint)`
with `idx`/`is_frag1` routing (0.3); `lane` encodes the port
index. Encoding deviations, all documented at the types: the
continuation repeats the slot key so a late walk result cannot
consume a later slot (ADR-0005 integration constraint), an
absent continuation call in the C1 cycle is the `pa_valid = 0`
bubble, and status bubbles are absent calls (only `valid = 1`
slots are emitted; their C3 timing is exact). The composed
bridge (`src/cl/o3_cpu.rs`) binds the two new callers to a sink
pending the Q1 consumer; elaboration requires every caller
bound, so the legacy test environments bind sinks too.

## Pipeline and schedule

Each lane is a fixed shift register (2.4): C0 prologue
acceptance, C1 continuation, C2 hazard/bank arbitration, C3
unconditional status, C4 reserved fast return from the response
pool (2.5). Joint acceptance (3.3) is the prologue ready
condition: a free demand reservation and no tag update in
flight (conservatively any pending refill or CacheCtrl command,
not only same-set; 3.8); continuation/status slots are
structural and the DTLB grant is the neighbour side of the
joint acceptance. A refusal creates no state or response (0.3).
Cancelled, faulted, annulled and NC/IO continuations owe only
the C3 status with `hit = 0, data_on_time = 0` and release the
reservation (3.3 table); a cacheable continuation creates one
demand and exactly one data echo, independent of the status.

Lookup follows 3.1 table order: staged fill, resident hit,
full Sbuffer coverage without setting `hit`, cacheable miss to
PL2 with `want_refill = 1` issued at C2 before the status, NC/IO
no demand. Byte selection, bank-map scatter and the 3.9 overlay
ranks reuse the legacy paths; presentation repeats the physical
lookup so refresh, invalidation and Sbuffer state at result
selection decide the bytes. A superseding invalidation at
C1/C2/C3 clears `hit`/`data_on_time` and the demand retries
locally (3.10 local-retry form; `retry = 1` echoes are not
produced); an invalidation after the status revokes the fast
return the same way (1.3). PL2 responses consume the reserved
pool entry by `(idx, is_frag1, cflow_hint)`, relay fault/exok
and take the Sbuffer overlay (3.5); the pool holds the `tid`
the PL2 port does not carry yet.

## Way prediction

Per-lane microtag replicas with shared prediction-valid bits
(2.9): 8-bit XOR-of-VPN-groups fingerprint, unique valid match
selects the candidate, zero/multiple selects none and disables
the speculative read. A verified resident hit trains all
replicas at commit only if the line still occupies the way;
replacement and invalidation clear prediction validity, a
same-line refresh keeps it, and a predictor/tag write conflict
in the prologue cycle suppresses the candidate. The fast case
(4.2) requires a single sector, correct prediction, verified
resident hit, data-bank grant (2.1 bank mapping, ascending lane
order) and a free return lane; wrong/no prediction, multi-
sector, bank conflict, Sbuffer cover and hazard retry return
by recovery no earlier than C5. A stalled result occupies its
lane and blocks new fast grants (3.8); blocked output payload
is snapshotted.

## Verification (V4)

New `tests/l1d_paired_uvm.rs`: agents/sequencers for prologue,
continuation, refill, store, CacheCtrl, PL2 response and legacy
load; tap monitors with cycle timestamps; tagged scoreboards on
`(tid, cflow_hint)` for status and echo with exactly-once and
illegal-bin checks (`data_on_time` without `hit`); outcome,
prediction and status-class coverpoints, a prediction x status
cross and outcome transition bins. Directed closure covers
cancel, NC no-demand plus legacy independent NC read, miss
issued at C2, train/recovery at C5, fast at C4, wrong
prediction, multi-match, bank conflict, multi-sector mapped
beat, Sbuffer cover, C2 invalidation retry, post-status
revocation, late-continuation drop, pool-full refusal with no
status, stalled return lane, three consecutive groups with a
miss between hits, PL2 fault echo, staged-fill hit, partial
overlay, and same `cflow_hint` on two tids. A seeded random
sequence (6 seeds x 60 groups) checks status hit/routing and
echo data against a resident-set reference model. A bare-Sim
test pins the schedule at production geometry and reset
clearing residency/prediction (6.3).

Cache suites (Ratchet env sourced, `--offline --no-fail-fast`):
`l1d_paired_uvm` 3/3 with directed coverage closed (outcome
16/16, prediction 4/4, status class 4/4, cross 13/13,
transitions 18/18), `l1d_uvm` 24/24, `l1dcache` 9/9,
`pl2_cache` 9/9, `pl2_uvm` 20/20. Full suite
`cargo test --offline --no-fail-fast`: 593 pass / 2 fail /
1 ignored; the two failures are the pre-existing non-cache
failures named in the I1 record (`decode_differential`,
`test_mem_ro_std_routing_and_vec_lsu_pack`). No previously
passing test regressed.

## Clause delta

Against `verification_2026-12-29-l1d-pl2-uvm.md`: 1.1/1.3/1.4
paired prologue, status slot and PA continuation move from
unmatched to verified standalone; 2.4 load pipeline, 2.5
response storage (paired pool), 2.9 way prediction, 3.3
prologue/continuation, 4.1/4.2 schedule and 6.1 paired
transaction states move from unmatched/partial to verified
standalone. 1.6 gains the paired echo form with `tid`/`retry`
fields; 0.3 keying is verified on the paired path. No clause
closes end-to-end: every paired clause still needs the
LSQ/DTLB/MMU neighbours at cutover.

## Residue and hard seams for cutover

- Neighbour ownership (Q1/Q2): LSQ joint acceptance with the
  fast DTLB lane, PA broadcast to LSQ and L1D, echo/wakeup
  accounting (`dcache_echo_issued/landed`, `data_on_time`
  wakeup correction), PSQ forwarding order, and DTLBProbe
  retirement are not in this slice; `lsq_v2`/`dtlb_probe`/`mmu`
  are untouched. The bridge sink is the placeholder consumer.
- `tid` is not carried on the PL2 load port (1.8/1.9) or the
  legacy independent PA read/store ports; the paired pool
  holds it. Store `tid`/`barrier` residue from I1 stands.
- Arbitration is paired-vs-paired only: legacy loads, drains,
  fills and maintenance do not claim data banks against the
  fast grant, and there is no MaxDeferrals/aging yet (V5).
  Tag-write refusal is conservative (any refill/Ctrl), and a
  store-port CBO tag write does not refuse a prologue.
- The legacy response FIFO and the paired pool are separate
  `ResponseBufferDepth` structures until cutover replaces the
  FIFO; combined occupancy can exceed the spec pool.
- Snoop/inclusive behaviour (1.18/3.10 external form) is I4;
  only local invalidation hazards are handled here. PL2
  speculative lookup is I3 and needs this interface.
- Protocol violations (duplicate lane in a cycle, byte
  selection out of form, lane out of range) assert in the
  model rather than refusing; a page-offset-mismatched
  continuation cancels the slot.
