---
kind: landing
date: 2026-12-28
topic: spec-migration-frontend
queue-id: B57
blocks: [BACv2, Fetch, Frontend, FTQ, BPredUnitv2, BTBv2, ICache]
supersedes: []
---

# Nova BACv2 and Fetch implementation

This record covers the uncommitted Ratchet changes on
`impl/bac-fetch-spec` against `99bdea4`. The
[implementation plan](../plans/bac-fetch-spec-implementation.md)
sets the wider scope. The owner accepted replay with one-shot suppression
and asked for a best-effort targeted clear with install and refill
priority. The ruling remains in the
[boundary replay record](landing_2026-12-28-bac-fetch-boundary-replay.md).

## Implemented behavior

- BACv2 §§5.2–5.7 and 6.1 pair the window with the predictor response
  in the issue cycle. The FTQ sees the completed insert at the next
  edge. The issue guard reads committed capacity and the insert leg
  reads effective fullness. Redirect retry keeps source priority and
  the replay bit survives until a successful insert.
- Fetch §§4.1–4.11 use the completing stamp for a straddle, seat the
  successor at its own start, and surface a tail fault once. A direct
  control miss carries the registered PC and addend. A false terminal
  replays without reading the successor. The replay preserves the
  older queue prefix. A taken non-control exit keeps the instruction
  and redirects to fall-through.
- Fetch §4.2 uses a global transaction index and a per-thread live
  chain. Free entries use the same next link and allocate by popping
  a per-thread free-list head, matching the PyMTL3 allocator. Squash
  detaches the live chain. Sent entries reserve their own
  slots until the late responses arrive. A duplicate response cannot
  replace accepted data. Request allocation and cursor advance,
  and stage fill and FTQ pop, each commit together.
- Fetch §§3.2 and 4.9 drain the cycle-entry prefix and retain the
  beat limit under refusal. Commit and Decode squash cancel that
  thread's drain. The existing per-thread queue storage gives each
  thread its full allowance. The sum of the allowances equals the
  shared capacity stated in the spec.
- The BAC and Fetch stamps carry target validity. A valid target of
  zero stays taken. L1 BTB clears use the existing bank read and
  write paths. Collision and flush tests cover both clear cycles.
- The Commit-to-Fetch flush carries the named fence through ICache.
  ICache waits for the MMU's fence port to reopen before acknowledging.
  The MMU's existing drain and sweep determine completion.
- Branch resolves cross WriteBack, IEW, and Commit to the BAC train
  buffer and per-thread predictor skids. Commit checks sequence identity
  against the live ROB slot.
  A winning corrective carries its companion resolve. The corrective
  repairs predictor history. The resolve owns direction training and
  the BTB install. The release walk retains the named retiring row.

## Verification

The locked focused runs passed 105 distinct tests across `bac_v2`,
`bpred_unit_v2`, `btb_v2`, `commit`, `decode`, `fetch`, `frontend`,
`ftq`, `icache_v2`, `iew`, `mmu`, `o3_core`,
`o3_core_bare_metal_tb`, `o3_cpu`, `sail-cosim`, and `write_back`.
The composed predictor configuration was L1 gshare. The Fetch
ownership test ran with two threads at the block seam. The Sail
cosim tests used trace fixtures. The Ratchet driver passed in the
release profile at pinned revision `4a547593`, using
`nightly-2026-12-22`.

Wellen confirmed one queued older instruction at trace index 4,
followed at index 5 by a replay with next PC and clear key both
`0x101e`. The BAC replay test also checks progress when the clear
port refuses the offer, and a later visit sees the original record. Fetch tests cover aligned
and interior targets with both staged and delayed successors, a late
response after squash, and the completing key of a taken non-control
straddle. The BAC clear test confirms that a canceled companion
installs nothing.

## Open implementation scope

BACv2 §6.2 and the cross-level part of BTBv2 §4.6 still need the
L2 transport and predictor selection from B8 and B9. The composed
model currently has one BTB level. The tests above exercise neither
multi-cycle L2 finalize and retry nor atomic clears across two levels.
Composed-core SMT remains under A7. This record tracks Nova changes.
The PyMTL3 source items stay in the shared queue. No physical
timing, live Sail comparison, or full regression result is claimed.

## Hardware structure review

The default path follows the PyMTL3 control, predict, and insert cycle
and the two-stage assembly arrangement. The spec adds Fetch resteer
and the best-effort BTB repair. The resteer target sum uses registered
operands. The clear competes for existing bank access in the model.

The executable Fetch walk carries the parcel pointer through the
lanes in order. Fetch §4.5 requires parallel parcel size tests and a
prefix selection. The BAC filter retains the PyMTL3 compacted record
format and places the counter request after the BTB read in the model.
BACv2 §7.1 requires parallel BTB and counter reads. Those paths need
hardware restructuring and timing evidence against the high-tier budget.

After restoring the ledger free list, all 16 Fetch, Frontend, and
bare-metal tests passed. The pinned Ratchet release driver also passed
on that revision of the working tree.
