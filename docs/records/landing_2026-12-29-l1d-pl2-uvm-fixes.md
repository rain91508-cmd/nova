---
kind: landing
date: 2026-12-29
topic: l1d-pl2-uvm-verification
queue-id: B3
blocks: [L1DCacheCL, PL2CacheCL]
supersedes: []
---

# Nova L1DCache and PL2 UVM finding fixes (F1-F3, F5, F7-F9)

Fixes for the spec divergences in
[verification_2026-12-29-l1d-pl2-uvm.md](verification_2026-12-29-l1d-pl2-uvm.md),
inside the existing legacy structures, against
[L1DCache_Block_Spec.md](../spec/block/L1DCache_Block_Spec.md) and
[PL2_Block_Spec.md](../spec/block/PL2_Block_Spec.md). Files changed
by this batch: `src/cl/l1dcache.rs`, `src/cl/pl2_cache.rs`, one
test expectation in `tests/l1dcache.rs` (below), and these records.
F4 (ordered-store interface fields) and F6 (exclusive verdict
source) are excluded: both belong to the paired/CHI slices
(L1D-1/PL2-1, PL2-2/PL2-5). No spec statement was found
functionally incorrect, and no fix required a large-HW mechanism,
so no escalation was raised. Nothing was committed or pushed; the
empty untracked file named `=` at the repository root is untouched.

## L1DCache

* F1 (spec 3.1/3.5): the PL2 response relay no longer overlays
  Sbuffer bytes onto NC/IO/exclusive responses. The response type
  carries no memory-type echo and spec 1.9 defines none, so L1DCache
  records each issued bypass key `(idx, is_frag1)` in an 8-entry
  table (`L1D_BYPASS_DEPTH`, covers the PL2 NC slot pool with
  margin); the relay matches the committed snapshot, relays system
  bytes unmodified for a bypass key, and applies the 3.9 overlay
  only to a successful cacheable load. A full table backpressures
  bypass issue rather than losing the classification (rare-case
  stall, no queue-depth CAM). Keys are not reused before their echo
  returns (spec 0.3), so key matching is exact.
* F2 (spec 3.6): CBO.ZERO supplies zero bytes at every span size.
  `store_effect` zeroes partial spans (full block unchanged), a
  bank-mapped ZERO absorbs a zero beat, and an uncached ZERO on the
  ordered path forwards explicit zero data. The payload field is
  never absorbed.
* F3 (spec 1.3/3.1): legacy probe `hit` is the verified line lookup
  only; Sbuffer coverage alone sets neither `hit` nor probe data.
  On a verified hit the legacy data word still carries the
  freshest bytes (3.9 overlay over the resident/staged line), which
  the directed probe-hit check pins; the target status slot carries
  no data and arrives with the paired path (L1D-1).

One block test asserted the F1 defect
(`test_bank_map_load_miss_pl2_relay_and_sbuf_overlay` expected
Sbuffer overlay on an exclusive relay). It now asserts no overlay
on the exclusive leg and keeps the overlay assertion on an added
ordinary cacheable-miss leg, so both relay classes are pinned.

## PL2

* F5 (spec 3.8, L1D 3.6): cacheable CBO.ZERO masks exactly the
  selected span; bytes outside a partial span survive. Zero-size
  ZERO completes with no transfer, a line-crossing span faults
  before any side effect, and an uncached ZERO transfers explicit
  zero bytes (oversize ZERO faults before issue).
* F7 (spec 6.1): maintenance (INVAL/CLEAN/FLUSH) on an NC/IO
  address faults (`fault=1`) with no side effect, instead of
  completing with `fault=0`. An unknown CBO on the NC path likewise
  faults instead of issuing as a data store.
* F8 (spec 3.8): INVAL discards dirty bytes only with explicit
  destructive permission; the legacy store command and CacheCtrl
  command carry no such permission, so a dirty INVAL now takes
  flush semantics on both triggers: writeback first, response/ack
  gated on writeback completion, line removed. This reuses the
  CLEAN/FLUSH writeback path; no new structure. If destructive
  PL2 INVAL is intended for a future interface, that interface must
  carry the permission explicitly (spec text already requires it).
* F9 (spec 3.3): install victim selection prefers an invalid way,
  then a clean way, then any eligible way, with the tree pseudo-LRU
  choice breaking ties inside the best group (`pure::victim_way`).
  The clean-without-L1-copies refinement needs presence bits
  (PL2-2) and way reservation is target structure; selection here
  is at install, so no way is reserved and clean is the finest
  group the legacy structure can state.

## Hardware cost

New state is the 8-entry L1D bypass-key table (valid + key per
entry, one match on the relay path; not a timing claim, FO4
closure remains L1D-2/PL2-6). Everything else is control/mask
logic on existing paths: zero-span masks, fault tokens, the
existing maintenance writeback path, and a group-ranked tree walk
over the existing valid/dirty bits. No new RAM, CAM beyond the key
table, port, or interface field. Bandwidth coherence holds: bypass
issue backpressure binds only past 8 outstanding NC/exclusive
loads, above the PL2 NC slot pool that already bounds that class;
dirty INVAL writeback bandwidth equals FLUSH.

## Verification

All runs `cargo test --offline` on the uncommitted tree (Ratchet
pinned `ce873fe6`, `ratchet-verify` dev-dependency as recorded in
the verification record):

* UVM tests, `--test l1d_uvm --test pl2_uvm --no-fail-fast`: L1D
  8 passed, 0 failed; PL2 8 passed, 1 failed. The seven fixed
  `spec_*` probes pass unmodified; the one failure is the excluded
  F6 probe `spec_excl_verdict_must_come_from_monitor`.
* Existing block tests, `--test l1dcache --test pl2_cache`:
  18 passed, 0 failed (9 + 9).
* Full suite, `--no-fail-fast`: 561 passed, 3 failed, 1 ignored.
  Reconciles with the verification baseline (554/10/1): seven
  probes fixed, no other change. The 3 failures are the F6 probe
  plus `decode_differential` (`tests/isa_decode.rs`) and
  `test_mem_ro_std_routing_and_vec_lsu_pack`
  (`tests/read_operand.rs`), the same two failures outside the
  cache diff recorded before this batch.
* Gates, `sh tools/run_gates.sh`: passed (record index regenerated, 108 indexed / 19 topics / 0 unindexed; generated lint passed; STE100 14 files, 0 errors, 141 warnings on other migrated files).
* `git diff --check`: passed.

## Remaining slices and blockers

* F4/F6, paired path (L1D-1, PL2-1), CHI slices (PL2-2..PL2-5),
  timing/hierarchy (L1D-2, PL2-6), and B3 (H21, l1d F-items)
  remain open; this batch closes no queue item. A5/A6 still gate
  the earlier parity questions.
