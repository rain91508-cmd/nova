---
kind: landing
date: 2026-12-30
topic: dcache-snoop-backinval-integration
queue-id: B3
blocks: [L1DCacheCL, PL2CacheCL, ICacheV2CL, CacheCtrlCL, O3CpuBridgeCL]
supersedes: []
---

# DCache snoop and back-invalidation integration

Baseline 418d069. Owner-directed slice: wire the internal
snoop and back-invalidation path into the integrated hierarchy
per L1DCache spec 1.18/3.10 and PL2 spec 1.2/2.4/3.8/5.3/5.4,
reusing the snoop decision table from the CHI control-plane
module instead of duplicating it. No spec text changed; no
spec correction or large unmandated hardware was required.
Full CHI flit integration remains residue (below), so B3 and
the RN-F integration item stay open.

## Mechanism

- Payloads: snoop request/ack, ICache invalidation
  request/ack and release event/ack types with empty values
  and a no-ack sentinel identity for legacy eviction notices.
- L1D: one snoop slot plus a two-entry ack queue. Intake is
  ready only with a free slot and ack room. While the slot is
  live, independent and paired demands for the line hold or
  retry, refill pushes for the line are suppressed, the
  physical probe reports a miss, and same-line maintenance
  holds. A drain that was selected but could not present to
  PL2 is a prerequisite: the snoop waits for it, and a
  simultaneous drain grant has precedence. An unsent buffered
  store is retained and follows the snoop; a snoop never
  discards buffered store bytes. Application clears the
  matching way and prediction validity through the existing
  invalidation commit path; `departed` is set exactly when a
  valid resident line was removed. The ack transfers exactly
  once and is stable under backpressure.
- ICache: one invalidation slot plus ack queue. Fetch lookup
  for the line parks, fill installation for the line is
  suppressed while older waiters still receive their
  response, prefetch pushes for the line drop, and parked
  translation entries for the line are not selected.
  Completion waits for live fill state for the line to drain,
  clears every matching way in the set (the VIPT index lies
  inside the page offset, so one set covers all synonyms),
  and acks exactly once.
- PL2: an eight-slot snoop engine (spec 7.2 default) with
  external, victim-withdrawal and maintenance-withdrawal
  slot kinds, ordered per line by creation sequence. An
  external snoop allocates before demand intake, so same-line
  demands block behind its order point; store drains stay
  open so a prerequisite drain can be accepted first. The
  order point waits for older same-line slots, in-flight
  fills, writebacks, atomic writes and held data-form stores,
  then applies the shared decision table to the resident
  state and presence bits. It purges queued refill pushes,
  revokes fill push obligations, resets captured service
  data for the line, and blocks new copies until completion.
  A fill installing in the order cycle counts as ordered
  before the snoop. Presence is set before a copy can be
  accepted on every publication path (refill push, service
  capture and emission, prefetch push, atomic push) and is
  cleared only on the matching acknowledgment. Victim
  replacement and FLUSH/INVAL maintenance withdraw presence
  copies before the way is reused or freed. Issue width is
  one request per channel per cycle.
- Release event: PL2 emits one release event per external
  invalidation that requires it, including an absent line,
  and for victim or maintenance withdrawal only when the D
  acknowledgment reports a departed copy. CacheCtrl queues
  the event with its identity beside legacy eviction
  notices; the composed bridge forwards it to the LSQ and
  returns the acknowledgment only when the LSQ accepts.
  PL2 completes an external snoop only after that
  acknowledgment. Judgment call: the event is sourced from
  PL2 for resident lines as well as absent lines, rather
  than from the D departure notice, because the notice
  carries no snoop identity to correlate. The LSQ-visible
  contract is unchanged: exactly one event, and completion
  waits for LSQ acceptance.
- Composed hierarchy: registered bridge queues carry snoop
  and invalidation requests and acks. A D snoop is forwarded
  only after queued refill pushes drain, and an I
  invalidation only after queued ICache publications drain,
  so an older publication installs first and is then
  invalidated instead of resurrecting the line. An external
  snoop port on the composed CPU is the adapter seam: it
  forwards requests to PL2 and retains the last response.
- Standalone harnesses: sink components auto-acknowledge
  snoop, invalidation and release requests with
  `departed = 0` (no L1 copy exists standalone), and bind
  helpers cover the new callers.

## Verification

New UVM-style suite `tests/dcache_snoop_uvm.rs`, 11 tests,
monitor taps on snoop, ack, release and refill channels with
coverage sampled from observed transfers: snoop hit departs
and clears exactly once; snoop miss reports `departed = 0`
with one release event; buffered store bytes reach the snoop
response; back-invalidation revokes an older fill and blocks
a new copy; ICache back-invalidation clears the copy and
presence; victim withdrawal precedes way reuse; maintenance
FLUSH withdraws both L1 copies; a stalled release holds
external completion; a stalled L1D drain precedes the snoop
ack; ack backpressure is exactly-once and stable; the
composed CPU departs the copy and keeps retiring.

Targeted suites all pass: cache_ctrl 6, dcache_snoop_uvm 11,
dcache_spec_b 7, dcache_v5_timing 18, icache_v2 20,
l1d_paired_uvm 3, l1d_uvm 24, l1dcache 9,
lsqv2_paired_neighbour 3, neighbour_wiring 3, o3_cpu 2,
pl2_cache 9, pl2_chi_uvm 17, pl2_service_uvm 11, pl2_uvm 20
(163 tests). Two existing harness expectations moved with
the mechanism: a duplicated service-sink bind in the PL2
direct harness (now a unique-call-site violation) was
removed, and the prefetch promotion scenario now completes
an earlier acquisition delayed by victim withdrawal and
expects the unused feedback at the fill that evicts the
tagged line.

Full suite: 774 passed, 2 failed, 1 ignored. Both failures are the pre-existing baseline failures (`decode_differential`, `test_mem_ro_std_routing_and_vec_lsu_pack`); no new failure.

## Residue and judgment calls

- No CHI flit or link integration: no RXSNP/TXRSP/TXDAT
  wire encoding, credits, forward-target data path or DVM
  wiring in the integrated hierarchy. The external seam
  carries the internal request and a response with data,
  departed, final-invalid and dirty-transfer outcomes for a
  future RN-F adapter.
- Permission state is not tracked per resident line: a
  resident PL2 line is decided as UniqueClean or
  UniqueDirty, an absent line as Invalid. Shared-state
  snoopee outcomes need CHI permission tracking first.
- The decision table is evaluated with no forward target.
- Drain ordering interpretation: a buffered store counts as
  a stalled prerequisite drain only after it was selected
  for drain and could not present; a never-selected store
  follows the snoop and is retained.
- Rare-case cost stays in the slot engines and queue holds;
  no new datapath width. Demand return bandwidth is
  unchanged; snoop traffic is one request per channel per
  cycle on dedicated channels.
