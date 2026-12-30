---
kind: landing
date: 2026-12-29
topic: l1d-microarchitecture
queue-id: B3
blocks: [L1DCacheCL, PL2CacheCL]
supersedes: []
---

# Nova L1DCache and PL2 functional fixes (legacy structure)

Scope is functional-contradiction fixes inside the existing legacy
L1DCache and PL2 structures, checked against
[L1DCache_Block_Spec.md](../spec/block/L1DCache_Block_Spec.md) and
[PL2_Block_Spec.md](../spec/block/PL2_Block_Spec.md).
Four files change: `src/cl/l1dcache.rs`, `src/cl/pl2_cache.rs`,
`tests/l1dcache.rs`, `tests/pl2_cache.rs`
(1,676 insertions, 194 deletions at verification).
No interface, neighbour specification, or composed-core wiring changes.
This batch does not implement the paired VA/PA load path or the CHI
RN-F boundary, and it closes no queue item.

## L1DCache

* Sbuffer absorb eligibility is decided before reader overlay
  (spec section 3.9): a full buffer still accepts an eligible merge,
  a new-line allocation holds until a drain frees an entry, a barrier
  drains the live entry before acceptance, and no store merges into
  an ordered entry. Same-line loads hold with a blocked older store
  instead of completing around it. Drain selection is the maintenance
  prerequisite first, otherwise the oldest eligible entry.
* Exclusive loads and stores bypass the arrays and Sbuffer on the
  ordered path (sections 3.1, 3.2); L1DCache no longer fabricates
  `exok`, the PL2/system verdict stands.
* A suppressed refill is invisible to same-cycle readers and to the
  fill commit, installs nothing, and evicts nothing; refill accept
  reserves departure-queue room for same-cycle maintenance
  (section 3.4). Victim choice is the lowest invalid way first.
  Fill, CacheCtrl, and store line addresses are masked to the line.
* Store-channel and CacheCtrl `INVAL` in one cycle drop both Sbuffer
  entries, retire the recent-drain overlay for the dropped line, and
  serialize a same-line absorb after the invalidation (section 3.6).
  A faulted PL2 load response returns zero data and zero beat data.

## PL2

* NC/device transfers are exact, never widened to a line
  (PL2 spec section 6): a gap-free bank-map span issues as that span,
  a scattered normal-NC beat sequences exact byte transfers, and a
  scattered device/exclusive beat or an out-of-line map faults
  before issue. Zero-byte requests complete with no transfer.
* A `mem_id` is never reused while outstanding; issue stalls if the
  ID cycle is exhausted instead of aliasing a live response.
* A full waiter list backpressures the held load or store; no second
  same-line MSHR is allocated (PL2 spec section 2). A hit is accepted
  only with a reserved response token, so no response is dropped.
* A zero-mask cacheable scalar or `CBO.ZERO` store completes with a
  store response after install; an illegal shape faults before any
  side effect. The store channel no longer wedges on this form.
* Maintenance is backpressured while a same-line MSHR or writeback
  is live, the ack token is reserved before any side effect, and a
  dirty maintenance ack waits for writeback completion in memory,
  not merely writeback issue.

## Hardware cost

No new RAM, CAM, port, or interface field. New state is one
response-needed bit per PL2 waiter and a sequence flag plus lane
counter per NC slot. The added scans run over the existing Sbuffer,
MSHR, writeback, and NC pools in the legacy CL model; they are not
a timing claim. FO4 closure, 1RW mapping, and the paired/CHI
structures remain PL2-6 and L1D-2 work. No spec statement was found
incorrect in the sections above, and no large-HW mechanism was
introduced, so no escalation was raised.

## Verification

* `cargo test --locked --test l1dcache --test pl2_cache`:
  18 passed, 0 failed (9 + 9; 11 tests are new in this batch:
  five L1DCache Sbuffer/exclusive/refill/dual-INVAL tests and six
  PL2 NC-exact, mem-id, waiter-full, token-reservation, zero-mask,
  and maintenance-ack tests).
* `cargo test --locked --no-fail-fast` (full suite):
  545 passed, 2 failed, 1 ignored. The failures are
  `decode_differential` (`tests/isa_decode.rs`, genuine decode
  mismatches) and `test_mem_ro_std_routing_and_vec_lsu_pack`
  (`tests/read_operand.rs`, `num_operands` 10 vs 8). Neither test
  references the cache blocks and neither is in this diff; they were
  not re-verified at a clean HEAD, so they are recorded as outside
  this batch, not proven pre-existing.
* `sh tools/run_gates.sh`: passed. Record index regenerated,
  generated-code lint passed, STE100 check 14 files with 0 errors
  and 141 warnings on other migrated files.
* `git diff --check`: passed.

## Remaining slices and blockers

* Paired load path: L1D-1 (ADR-0005 neighbour specs, echo/wakeup
  reconciliation) and PL2-1 (ADR-0006 PA/result timing) remain open.
  B3 also remains open: H21 (probe PA/cancel leg dropped on
  FIFO-full, before/with MM5 wiring) and l1d F5/F6/F8/F10-F16 are
  untouched by this batch.
* CHI slices: PL2-2 (inclusive peers, ADR-0007), PL2-3 (walks and
  prefetch), PL2-4 (uncached ordering, ADR-0008), and PL2-5 (RN-F
  platform/CHI profile binding) remain open.
* Timing and hierarchy: L1D-2 and PL2-6 remain open. A5 (PL2
  freshness contract) and A6 (cache adaptation phasing) still gate
  the earlier implementation and parity questions.
* No commit or push was made. The empty untracked file named `=`
  at the repository root predates this batch and was left untouched.
