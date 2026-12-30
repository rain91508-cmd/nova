---
kind: landing
date: 2026-12-29
topic: fe-1-dual-ft
queue-id: FE-1
blocks: [ICache, Frontend]
supersedes: []
---

# FE-1 slice 2: ICache lane 2, banked arrays, dual resolution

Slice 2 of the ruled architecture in
`adjudication_2026-12-29-fe-1-dual-ft-architecture.md`, landed
uncommitted on whss5 on top of slice 1 (`c00f8be`). Nothing is
committed or pushed by this stream. FE-1 stays open; slice 3
(dual ITLB lookup, MMU coordination) remains.
`MAX_FETCH_REQ_PER_CYCLE` stays 1 by default (parity); the dual
form is exercised by `LANES=2` construction in tests.

## What landed

- `ICacheV2CL` gains `LANES` and `NUM_BANKS` const generics
  (defaults 1 and 1: the single form). Conditional defaults in
  `params.rs`: `ICACHE_NUM_BANKS` 4, `ICACHE_TWB_SIZE` 8,
  `ICACHE_RESP_DEPTH` 40 in the dual form; 1, 4, 36 single.
  Construction refuses `LANES` outside {1, 2}, non-power-of-two
  `NUM_BANKS`, and `NUM_BANKS` above `2 * NumSets`.
- Banked arrays `[bank][set in bank][way]`, one `FT_SIZE` half
  per entry. Bank index is the window chunk index modulo
  `NumBanks` (bits [6:5] at the dual default), from the virtual
  address in parallel with translation. A line stands as two
  halves in an adjacent bank pair with the tag duplicated in
  each bank. Replacement state stays once per original set;
  dual hits in one set merge older first. Fill and invalidation
  write and clear both halves.
- Dual acceptance: both lanes in different banks accept; a
  same-bank pair accepts the older lane only, the younger stays
  with Fetch, and `state_bank_conflict_count` counts the
  conflict (probe before any hash).
- Dual resolution and response: up to `LANES` resolutions per
  cycle in different banks, older first, parked entries before
  new translation responses, one skid slot per lane. Response
  delivery sends up to `LANES` per cycle, ring order first.
- Single miss allocation, older priority: a younger same-line
  miss coalesces as a waiter on the older lane's fresh entry; a
  younger different-line miss stays parked translated and
  retries next cycle. The memory line port stays single.
- Translation stays one ITLB port until slice 3: a same-page,
  same-context pair shares the older lane's translation (one
  request, response names both identities in ICache state); a
  different-page younger lane parks untranslated and issues in
  a later cycle. MMU spec and code untouched.

## Judgment calls

- `BANK_SETS` is an explicit const generic (default 8, the
  single-form value) because const-generic arithmetic in array
  dimensions is not stable Rust; construction asserts it equals
  `NumSets * (CacheLineWidth / FT_SIZE) / NumBanks`. The dual
  form constructs with `BANK_SETS=2`.
- Acceptance is capped by free TWB slots as a prefix, as in
  slice 1; a pair with one free slot accepts the older lane.
- A shared translation lost to a flush epoch retranslates each
  lane separately; re-sharing after a flush is not built.
- Fresh responses send only from an empty ring, as before; a
  one-entry ring sends one response that cycle.
- The composed core still constructs the single form; flipping
  the default is not part of this slice.

## Verification

New `tests/fe1_slice2.rs`, 13 directed tests: dual hit in
different banks at two responses per cycle, bank-conflict
refusal with counter and phase re-pairing, same-set replacement
merge order, dual miss with single allocation and parked
younger, same-line coalescing, flush by VA clearing both
halves, shared same-page translation, different-page
serialization, TWB 8 / ring 40 sizing, construction refusals
(`NumBanks` non-power-of-two and above `2 * NumSets`, ring
below formula, `LANES` above 2), single form unchanged.

The shared tree carries concurrent DCache/LSQ/neighbour work,
so verification ran in an isolated worktree at `c00f8be` plus
this slice (removed after): fe1_slice2 13, icache_v2 20,
fe1_slice1 9, ftq 14, fetch 13, frontend 1, frontend_l2 2,
bac_v2 4 — 76 passed, 0 failed. One pre-existing break at
`c00f8be` was excluded in the worktree only:
`src/tb/bare_metal_tb.rs` binds `async_fault_record`, which
exists only in the concurrent LSQ work. Main-tree compile
re-check is owed once that work lands.

## Remains

Slice 3: dual ITLB lookup in the dual form only, coordinated
with the MMU chat (MMU spec section 3.3 still states one
instruction request per cycle). FE-1 closes when slice 3 lands
and verifies.
