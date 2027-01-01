---
kind: landing
date: 2027-01-01
topic: lsqv2-deviation-series2-s7-store-vse-rl
queue-id: DEV2-S7
blocks: [LSQv2_Block, LSQv2_LSQParentCL, LSQv2_StoreUnit, LSQv2_PhysicalStoreQueue, LSQv2_VirtualStoreQueue]
supersedes: []
---

# LSQv2 deviation series 2 — DEV2-S7 store / vse / rl landing

Branch `deviation/dev2-s7`, base `d26bb61` (DEV2-S6 +
MergeBuffer orphan fix). Rulings:
`adjudication_2026-12-31-lsqv2-deviation-series2-grill.md`
human-ruled Grill 2 (carry-out latch, store half) and
Grill 3 (aq/rl queue-park, rl store drain gate);
semi-auto SU-2, SU-4, SU-5, SU-6, SU-7, SU-8, SU-9,
SU-10, SU-11, SU-14, SU-15, SU-16, Q5, Q6 drain half
under spec-stands / HW-guideline deciding rules
(rare-case low cost, bandwidth coherence, FO4 high
8-10: every new gate reads a register or a latched
field, no new combinational chain). No queue row
exists for DEV2-S7, so none is removed. This landing
is uncommitted.

## Nack form (SU-2)

- `DtlbTranslateResult.nack` is the translate seam: a
  Nack lands a Nacked PSQ entry (`no_valid_translation`)
  through the existing retry machinery, the STA lane
  frees the next cycle, and `set_executed` waits for
  the retry settle. The walk-hold form is retired.
- Boundary: the MMU boundary produces no Nack today
  (the walk answers in-result), so the adapter ties
  `nack = false`. The LSQ seam is complete; the MMU
  Nack producer is the named remainder.

## vse data route, elem_set park-reuse, fault_latch

- One authoritative vse data route: per-cflow CFLOW
  `write_data` gated by `delivered_mask` on a complete
  chain (Parent reads the chain in link order); the
  park form only converts STD-before-STA and marks no
  bit at accept — each `write_addr` park consumption
  marks its cflow bit. The whole-uop scatter route is
  no longer used by Parent. Once per cflow by the
  mask; a re-STD after delivery overwrites nothing.
- The VStd record frees (retires) only when
  `delivered_mask` covers `expected_mask`; the retired
  record keeps its masks as the once-per-cflow
  tombstone until a new occupancy reuses the slot.
- `elem_set` park-reuse: a park-reused first cflow
  entry takes no element-set write; the set returns
  in the `write_addr` response and latches into the
  VStd record (`reuse_elem_set`).
- Ordered vec-STA formation is the continuous-run
  ascending form already in `coalesce_vec_flows`.
  "Mark per cflow" is the delivered-mark; the StoreSet
  addr-ready mark stays per-uop (StoreUnit section
  3.2 #1c).
- `fault_latch`: smallest-element fault wins over the
  last-cflow fault at `set_executed`; unordered vector
  NC/device access faults cause 7 at its first
  element.

## cbo.zero, forwarding, NC-SC dest-release

- `cbo_zero` wired true end to end (dispatch, adapter,
  STD): `write_data` forces zeros in park, vec-uop and
  per-cflow forms; CBO `byte_present` all-ones excludes
  `cbo.zero` in PSQ and in the Parent RAW slot.
- Forwarding: an `sc_failed` youngest falls through to
  the older supplier; the type gate classifies before
  the CBO blocker arm (blocker is cacheable
  maintenance only).
- NC-SC dest-release: the VSQ `dest_release_pending`
  field and mark producer (DEV2-S2) now have their
  reader — Parent pushes `(tid, dest_phys_reg)` on
  `ext_dest_release_push` at the async verdict. The
  adapter records pushes; boundary: the Commit
  deferred-free FIFO consumer is not composed yet.
  Any NC SC drain beat is exclusive.

## Drain and the rl gate (Grill 3, Q6 drain half)

- Drain cursor defers Nacked/limbo heads and considers
  the next uop; a data-not-arrived head stalls its
  thread; ordered uops drain in link order, unordered
  uops issue their first eligible node; at most one
  beat per cycle. Issue marks the entry `in_flight`;
  the downstream accept (`drain_ack`, mediated by
  Parent on the ext store-PA accept) pops the entry,
  returns its credit and sets `resp_pending`. A
  redirect never frees an `in_flight` entry.
- rl gate: `is_release` + dispatch-latched `lq_snap`
  ride insert (Parent stamps the load-allocation
  frontier, same-cycle load inserts included), the VSQ
  entry latch (section 3.6 rule 7), the NSQ holder and
  the PSQ meta. PSQ drain issue for an `is_release`
  entry waits for the registered `ld_wb_pos >=
  lq_snap_pos`; the entry parks in PSQ and younger
  stores keep program order behind it. No pipeline
  stall. `is_acquire` + `lq_snap` also ride
  `execute_store_addr` (SU-16 carriage).

## Carry-out store (Grill 2 store half)

- Split-store hi VA derives modulo 2^64; the carry-out
  latch forces a hi fault (cause 7) born latched, so
  the wrapped address never translates even when
  mapped. Spec fold: StoreUnit section 3.6 #2 twin
  clause beside the LoadUnit clause.

## Tests (red first, UVM-style block tests)

Eleven `dev2_s7_*` tests in `tests/lsqv2_uvm.rs`,
bins: nack form, vse mask arms, rl gate park/release,
forwarding matrix, carry-out store, cbo.zero,
fault_latch smallest, unordered NC fault, NC-SC dest
push, drain defer/unordered, ordered link order,
pop-on-accept. Illegal bins: STA lane held by TLB
miss, vse record freed mask-incomplete, rl drain
before older load completion, wrapped hi completion,
second write_data overwrite of a delivered cflow.
The first seven were confirmed red before the
implementation (7/7 fail); all eleven pass now.

- `lsqv2_uvm`: 121/121.
- Directed: foundations 14/14, integration 12/12,
  ledgers 5/5, paired_neighbour 3/3, pipelines 3/3,
  queues 3/3, store_vec 6/6.
- cachehier TB (`o3_core_cachehier_tb`): 8/8.
- Timing shift recorded: pop-on-accept returns the
  drain credit and `uop_drained` after the accept;
  one fixed-cycle PSQ test gained the accept cycles.
- Full suite / ACT4 to CI, not run locally.

## Boundaries and residuals

- MMU Nack producer absent (seam complete, tied
  false). Commit deferred-free FIFO consumer absent
  (push recorded in the adapter).
- Same-incarnation re-reserve meta reset and the
  adapter `sd.vec_value` latch identity (keys only
  `sq_idx`) remain named residuals outside S7 scope.
- No spec clause proved functionally wrong; no stop
  item.

## Ratchet notes

- Purity whitelist: `Option::map_or` with a closure is
  rejected in a CL body; rewritten with `is_none` /
  `unwrap`. A sink callee that must ack upstream needs
  `vis = pipe` on the callee plus a `#[once]` poll, or
  elaboration rejects the ambiguous slot ordering.
