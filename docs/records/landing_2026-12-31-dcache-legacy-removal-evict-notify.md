---
kind: landing
date: 2026-12-31
topic: dcache-legacy-removal-evict-notify
queue-id: B3
blocks: [L1DCache, PL2, CacheCtrl]
supersedes: []
---

# DCache legacy probe removal and snoop departure notice landing

Baseline f007ed6. Uncommitted, no push. Targeted tests only.

## Legacy probe trio deleted

`VAProbeReq`/`VAProbePA`/`VAProbeCancel`/`VAProbeResp`, the L1D
probe track/held-leg state, Phase B.3/B.4 held-leg machinery,
response-FIFO probe arm, and the o3 bridge probe queue/drain/bind
are deleted. The spec 1.1/1.3 `va_probe` names denote the paired
prologue/status form, which the code already implements as
`paired_*`; spec 1.4 has no separate PA probe or cancel.
Response channel value 0 stays reserved so load/store values do
not renumber. Sink-only probe binds left nine test files; H21
probe tests are deleted (F12 kept), `l1dcache.rs` keeps its
CBO/FST segment with an independent PA hit substituted, and
`l1d_uvm` probe infrastructure/bins/scenarios are replaced by
independent-load operations preserving op numbering and coverage
closure. Stale LSQ spec contract text (Block, Parent subblock,
TestbenchInjection) now describes the paired form.
`VAProbe|va_probe|ProbeEntry|ProbeLeg` in `src`/`tests` is zero;
`undrained_probe` stays.

## Independent PA form conformance

`LoadDCacheResp` carries spec 1.6 `retry`. The independent path
always clears it exactly: snoop-blocked independent demands hold
and retry locally, and the PL2 relay has no independent retry
outcome, so no constructor invents one.

Combined load-response width is now R in total (spec 1.6):
paired presentations claim first, independent FIFO emission gets
the remainder. A retained independent result ages; at
`L1D_MAX_DEFERRALS` it reserves one slot against paired
presentations, so paired traffic cannot starve it.

Store results have independent storage (spec 2.5): a 4-entry
store FIFO (two pushes per cycle at most, one emission, spec
1.7), separate from load-result storage. Neither channel blocks
the other; both directions are directed-tested.

PL2 load-response intake is width R (spec 1.10): pending batch
plus R held slots, relayed in arrival order in Phase B.5, ready
refusing beyond held capacity so an accepted response is never
dropped. PL2 already emitted up to R per cycle; the composed
path was capped at one by the L1D intake.

Residue, exact: the independent request carries no lane identity
and there is no reserved-lane refusal. The batch callee ready
cannot inspect a payload lane, and the `core_adapter`
`v2_ld_pa_q` producer/bridge has no visibility into paired-lane
reservations; enforcing the unreserved-lane rule end to end
needs per-lane ports or an LSQ/bridge redesign. Internal held
slots and bank arbitration still prevent resource collision.
Producer first-pass independent use by vector/LR and identity
encodings also remain as mapped; not touched this slice.

## Snoop departure notice (spec 3.7/3.10)

Phase B.7 now queues one `EvictNotify` for a resident snoop
departure, deduplicated against same-cycle staged notices (two
causes, one notice; a shared notice upgrades its identity). An
older queued notice for the same address is a distinct earlier
departure and is not deduplicated. If notice staging/queue has
no room, the invalidation itself defers: slot held, line resident
and blocked, no ack, no dropped notice. Drain precedence,
buffered-store retention, and fill suppression are unchanged.

Identity encoding (spec payload amendment 1.15/1.18):
`EvictNotify` carries `snoop_id`; plain departures carry
`RELEASE_ID_NONE`. `SnoopInvReq` carries `event`, the
release-acknowledgment obligation: external invalidation event
or internal withdrawal sets it, a downgrade departure clears it
and its notice stamps the plain identity. CacheCtrl enqueues
the identity, so the LSQ acceptance acknowledgment returns to
PL2 for a snoop departure. PL2 with event-and-departed sends no
second release event, presets `release_sent`, and waits in
WAIT_RELEASE; an acceptance that overtakes a backpressured
snoop ack latches in WAIT_ACK. Absent lines are unchanged: no
L1D notice, PL2 supplies the event through CacheCtrl. The LSQ
gets exactly one event per resident snoop and one per absent.

Ack gating: each queued snoop ack carries a count of notice
transfers still owed (queued notices, this cycle's pop, staged
notices ahead, its own notice); each transfer decrements queued
waits, and the head ack emits only at zero, so the ack is in a
later cycle than CacheCtrl accepting the notice. Ack queue order
is FIFO; an absent ack behind a resident ack waits behind it.

## Verification (targeted, release)

dcache_snoop_evict_uvm 11/11 (new: resident notice-before-ack
under backpressure, absent ungated, same-cycle inval+snoop and
refill+snoop dedup, queue-full deferral, downgrade plain
identity, CacheCtrl exactly-one, shared width R, PL2 intake R,
both cross-channel stall directions), dcache_snoop_uvm 11/11,
l1d_paired_uvm 3/3, cache_ctrl 6/6, l1d_uvm 23/23, l1dcache
9/9, dcache_b3_h21_uvm 4/4 (F12), lsqv2_paired_neighbour 3/3,
dcache_v5_timing 18/18, dcache_b3_identity_uvm 4/4,
dcache_speculative_pl2 14/14, dcache_fo4_l1d_front 4/4,
dcache_fo4_l1d_back 7/7, dcache_fo4_relay 17/17,
dcache_paired_composed_uvm 2/2. No full suite.

B3 stays open for structural emulation, CHI/platform binding,
identity/order gaps including the independent lane residue
above, composed concurrent random, and neighbour rows. Legacy
forms and snoop evict_notify are no longer missing.
