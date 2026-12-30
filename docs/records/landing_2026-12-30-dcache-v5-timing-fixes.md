---
kind: landing
date: 2026-12-30
topic: dcache-v5-timing
queue-id: B3
blocks: [L1DCache, PL2]
supersedes: []
---

# DCache V5 timing fixes F1-F7

Baseline 5350cac plus the uncommitted V5 timing file and
verification record. Owner-directed slice: fix the seven red
probes per the L1DCache and PL2 block specs, HW guidelines
(rare-case, bandwidth coherence, FO4 high 8-10), no commit or
push. Probe assertions unchanged; probes unignored and renamed
`v5_red_*` to `v5_*`. No spec text changed: every probe was a
DUT divergence, none required a spec correction or large
unmandated HW.

## Fixes

- F1 load response width (L1D 1.6): legacy response emission
  now budgets per channel, load R per cycle, store 1, probe 1,
  scanning the shared storage in FIFO order per channel. A
  backlog drains R per cycle, never 6.
- F4 response independence (L1D 2.5, 4.3): the same scan
  retains a stalled channel's entries in order and emits the
  other channels; a stalled store response no longer
  head-of-line blocks a load response, and load/store can
  transfer in one cycle.
- F2 paired PL2 issue width and F7 combined width (L1D 1.8):
  one shared R-wide demand budget across independent, paired
  C2 and pool forms. Allocation order is promoted independent
  reads, then pool and C2 demands oldest first, then remaining
  independent reads in the same cycle. A C2 loser transfers to
  the pool as NEED_PL2 with its C3 status unchanged; a pool
  backlog issues R per cycle, never 12; independent plus
  paired demands together never exceed R.
- F3 drain MaxDeferrals (L1D 3.8, 7): each Sbuffer entry
  counts eligible losses of the PL2 store port to maintenance,
  ordered forms or another drain, saturating at MaxDeferrals
  8. A promoted drain wins the port and the victim selection;
  maintenance and ordered forms hold in the held-store slot.
  A stalled sink is not a loss. A same-line INVAL still drops
  the entry first (3.6 discard) and does not count against
  that operation.
- F5 independent same-bank read (L1D 0.2, 2.1, 2.7, 3.8):
  bank reservations for reads due this cycle (granted C3 fast
  returns and pool winners in P.1 order) defer a conflicting
  independent resident read; identical sectors share one
  independent read. The deferred read blocks the next fast
  grant on its banks, and pool reads defer behind independent
  and fast reads claimed this cycle, so each 1RW bank takes
  one read per cycle across forms.
- F6 PL2 return age (PL2 4.2): response-token emission
  selects the oldest eligible token by the existing
  ready_cycle field, slot order on ties, within per-channel
  budgets (load R, store 1, ack 1). A younger token reusing a
  low slot cannot overtake an older held token; a stalled
  channel never blocks another.
- Independent-read progress (L1D 3.8): a held independent read
  counts bank and demand-budget losses saturating at
  MaxDeferrals; a promoted read claims budget ahead of paired
  demands and may pass a pool recovery bank reservation (the
  pool entry defers), never a promised fast return. This
  bounds starvation under a continuous paired stream with
  4-bit counters per held slot, no new queue or CAM.

## Judgment calls

- Demand allocation order above: oldest paired work before new
  independent work, promotion as the starvation bound. The
  common case is unchanged: an uncontended independent miss
  still issues in its accept cycle, a paired miss at C2, fast
  data at C4, drain and maintenance one per cycle.
- Legacy response storage stays shared until LSQ cutover;
  per-channel emission gives the 2.5 independence semantics
  without building transitional per-channel queues for a
  retiring form. Paired and legacy load responses remain
  separate callers until cutover, so their combined width is
  not yet the single 1.6 port.
- PL2 age key is ready_cycle, already carried by every token;
  no age field was added. NC and MSHR-waiter returns keep
  their phase order after tokens; unifying age across return
  sources and rotating tie-breaks beyond slot order remain
  open.
- Test harness store sender now waits for store-port ready
  before presenting (0.3 handshake); the F3 maintenance stream
  backpressures one presentation behind the promoted drain
  instead of presenting into a not-ready port. No assertion
  changed.
- FO4 high tier: the new selects are parallel-form logic
  (budget grant, bank compare against the reserved set,
  per-channel emission scan, token age select over RESP_SLOTS).
  In CL form they are scans, as the existing pool, Sbuffer and
  push selects already are; the token age select plus
  fresh-at-response is the deepest new path and likely over
  8-10 FO4 as one stage. Analytic estimate only, no silicon
  claim; the verification record's over-budget paths and stage
  splits stand.

## Verification

- tests/dcache_v5_timing.rs 18/18, no ignored: 11 prior green
  plus F1-F7 unignored with unchanged assertions.
- Targeted cache and neighbour suites 130/130: cache_ctrl 6,
  dcache_spec_b 7, dcache_v5_timing 18, l1d_paired_uvm 3,
  l1d_uvm 24, l1dcache 9, lsqv2_paired_neighbour 3,
  neighbour_wiring 3, pl2_cache 9, pl2_chi_uvm 17,
  pl2_service_uvm 11, pl2_uvm 20.
- Full suite `cargo test --no-fail-fast`: 658 pass, 2 fail,
  1 ignored. Baseline was 651 pass, 2 fail, 8 ignored, so the
  delta is exactly the seven probes. Failures are the
  pre-existing decode_differential (isa_decode) and
  test_mem_ro_std_routing_and_vec_lsu_pack (read_operand),
  outside this diff.
- `tools/run_gates.sh` passed: record index 136 records, 24 topics, 0
  unindexed; generated lint pass; STE100 0 errors, 115 pre-existing
  warnings. Ratchet driver check exits nonzero on 10 pre-existing errors
  outside this diff (icache, LSQ parent, O3 bridge, PL2
  patch_consumers); no error in the changed L1D or PL2 regions, and two
  pre-existing L1D shift sites now use wrapping_shr.

## Residue

B3 stays open. Coverage census, speculative PL2 offer and
return-hint wiring, snoop integration, NC/MSHR return-age
unification, combined paired-plus-legacy response width,
independent reads against drain-merge, refill and probe RAM
accesses, fill MaxDeferrals (no arbitration-loss path exists
for fills today), and the FO4 stage splits remain open as
named in the verification record.
