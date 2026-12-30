---
kind: landing
date: 2026-12-30
topic: dcache-fo4-stage-splits
queue-id: B3
blocks: [L1DCacheCL, PL2CacheCL]
supersedes: []
---

# DCache FO4 stage splits (L1D front, L1D back, PL2)

Baseline 3bb978a (demand miss/writeback/NC CHI wire). L1DCache
spec 4.2, PL2 spec 4.1/4.2 (High tier, 8-10 FO4). No spec text
changed and no externally visible schedule changes except the
named rare deltas below. B3 stays open. The PL2 relay overlay
stage split landed under the per-WAIT fresh snapshot ruling
(no +1 miss-echo cycle, no registered Sbuffer index).

FO4 figures are logic-depth estimates for the split stages, not
synthesis results.

| Stage | Before | After |
| --- | --- | --- |
| L1D C0 prologue | 15-16 | 8-9 |
| L1D C1 continuation | ~20 | ~8 |
| L1D C2 reduce/arbitrate | (in C1/C2 chain) | ~6 |
| L1D C3 payload register (common hit) | full lookup + overlay | ~6-8 (estimate) |
| L1D C4 presentation | 25-35 | 6-8 |
| L1D pool service | 18-25 | rank 7-8, scatter 5-6 |
| PL2 hit path | 14-18 | stages <= 6 |
| PL2 return arbitration | 26-38 | insert 7-8, route 3-4 |
| L1D PL2 relay overlay (B.5) | ~10-14 | ~7-9 |

## Mechanism

- L1D front (`l1dcache.rs`): C0 registers the fingerprint match
  vector, the selected tag-row snapshot and the byte-selection
  span and clear masks (~550 register bits per lane). C1 compares
  the physical tag against the snapshot and registers the
  tag-match vector; in parallel the Sbuffer CAM registers its
  fresh byte mask. C2 reduces the branch results (hit/way,
  coverage, miss, hazard retry) before bank arbitration. No
  outcome is consumed before its existing C2/C3/C4 slot.
- L1D back (`l1dcache.rs`): pool service order is a registered
  rank (fast first, then age, then slot) recomputed at the
  commit edge, with claim masks replacing the serial age-compare
  scan. A local demand registers its selected-byte payload, with
  the Sbuffer overlay applied, in the cycle before presentation
  eligibility (C3 for a fast return, the due-count cycle for a
  recovery return); presentation merges only the rank-1 store
  absorbed in its own cycle. Payload invalidation guards cover
  commits between registration and presentation (snoop,
  invalidation, Sbuffer drop or cover-removing drain, refill
  install or eviction of the payload way); an invalidated or
  unregistered payload resolves by the full pool lookup exactly
  as before.
- Front/back seam: the C3 payload registration consumes the
  front stage result directly for the common form, a hit whose
  selected bytes carry no Sbuffer overlay cover: hit and way come
  from the C2 reduction, cover from the C1-registered fresh mask,
  and C3 reads only the selected resident bytes at the reduced
  way, so neither the tag compare nor the Sbuffer CAM repeats at
  C3. Registration is refused, and the pool lookup decides
  exactly as an unregistered demand, when the selected bytes
  carry overlay cover (the front stage registers the fresh mask,
  not the fresh bytes), for cover-only demands, when a C2-cycle
  commit touched the line (same-line absorb intake, refill
  install, Sbuffer drain or drop, invalidation, snoop, recorded
  as a poison bit at C2), when the reduced way no longer holds
  the line, or when a C3 commit or absorb intake touches it.
  The fallback presentation cycle therefore still runs the full
  lookup in those forms; that is the named rare-case cost, and
  fast data timing is unchanged.
- PL2 (`pl2_cache.rs`): a hit token registers tag, data and byte
  select across the accept-to-ready window, with patch-maintained
  freshness against cover-removing events; return arbitration
  inserts into per-channel age-ordered queues at token creation,
  so emission reads the queue head instead of rescanning tokens
  and recomputing the freshest line. Hit latency, return
  width/order and AgeLimit are unchanged.

- L1D relay (`l1dcache.rs`): a demand entering WAIT_PL2
  (C2 issue, C3 spec-captured keep, pool NEED_PL2 issue,
  local-retry miss) registers a selected-byte snapshot of
  the Sbuffer-fresh view: scalar word, mapped beat,
  per-position cover, and a 2-bit per-position source age
  (older recent-drain, newer recent-drain, live/absorbed).
  Only selected bytes are stored; the overlay needs no
  others, and the snapshot payload reuses the pool entry's
  existing data/beat/cover/patch-generation fields, so the
  incremental cost is 57 bits per pool entry (valid, scalar
  cover, 24 ages), 912 bits at the default depth 16. An
  independent cacheable demand carries the same snapshot in
  a 16-entry side table allocated at issue (435 bits per
  entry, 6,960 bits; key, selection and payload included),
  freed at relay; allocation never backpressures issue.
  Maintenance runs at the cycle edge in parallel across
  entries: an absorb stamps its selected bytes live (newer
  recent when it merged into the draining entry), a drain
  demotes live bytes to the newer recent form, older
  recent bytes expire, and a drop clears covered bytes
  (the commit retires the recent forms with a live drop;
  an INVAL with no live entry leaves the recent form to
  expire, exactly the prior fresh view). Blocked absorbs
  (barrier/ordered, snoop, INVAL-serialize, full buffer)
  never reach the snapshot, matching the rank-1 rule.
  Capture runs the CAM and selected-byte mux as a parallel
  branch in the issue cycle, registering at WAIT entry;
  absorb-side maintenance is a per-entry line compare plus
  byte mux, ~5-6 FO4, off the relay path. The relay cycle
  itself is key match, snapshot read, rank-1 intake merge
  and the overlay mux, ~7-9 FO4, with no Sbuffer CAM and
  no line-wide fresh mux, and the echo schedule unchanged.

## Bounds

Construct bounds reconcile to the tightest correct form:
L1D `ASSOC <= 8` (tag-row snapshot width; the pool claim-mask
bound `ASSOC <= 32` is subsumed), `NUM_SBUF <= 32` (CAM match
width), `RESP_DEPTH <= 256` (pool rank width).

## Rare deltas

- L1D front: an invalidation/CBO hazard coinciding with a hit
  offers the speculative PL2 lookup at C1 and cancels at C3,
  instead of suppressing the offer; no demand, status or data
  timing changes.
- L1D back: the fallback full-lookup presentation cycle remains
  for payload-invalidated and overlay-covered forms; fast
  `data_on_time` cannot defer, so that cycle carries the lookup
  depth in the rare case.
- PL2: a refresh push leaves at the data stage, accept+1, still
  ahead of the result. Install and flush maintenance against a
  pending tag stage defer one cycle (rare interlock).
- L1D relay: the full Sbuffer-fresh lookup remains in the
  relay cycle only when the snapshot cannot decide: a host
  patch since capture, echo fields mismatching the demand
  selection, or an independent demand issued while the
  snapshot table was full. No schedule change in any form.

## Verification

- New cycle tests: `dcache_fo4_l1d_front` 4/4,
  `dcache_fo4_l1d_back` 7/7 (including the integrated seam case:
  a store absorbed at C2 or C3 reaches the C4 fast data),
  `dcache_fo4_pl2` 8/8, `dcache_fo4_relay` 17/17 (capture at
  every WAIT entry form and independent issue; absorb after
  WAIT and in the relay cycle; drain recent window and
  expiry; drop clearing live and recent forms; layered
  expiry under a live entry; mapped beat; fault; ZERO and
  blocked absorb; independent overlay and full-table
  fallback; snoop retry recapture; host-patch and
  echo-mismatch fallbacks).
- Targeted suites green: `dcache_v5_timing` 18/18, `l1d_uvm`
  24/24, `l1d_paired_uvm` 3/3, `pl2_uvm` 20/20, `pl2_chi_uvm`
  17/17, `dcache_speculative_pl2` 14/14, `dcache_snoop_uvm`
  11/11, `dcache_demand_wire_uvm` 7/7, `neighbour_wiring` 3/3.
- Full suite 940 pass / 2 fail / 1 ignored; the failures are
  the pre-existing `decode_differential` and
  `test_mem_ro_std_routing_and_vec_lsu_pack`, outside this diff.
- Gates pass (record gate, generated lint, STE100).

B3 stays open for the prior residue (DVM flit routing, the
prefer_unique_grant wire decision, link deactivation, NC
endpoint-map wiring).
