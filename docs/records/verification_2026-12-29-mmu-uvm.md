---
kind: verification
date: 2026-12-29
topic: mmu-uvm-verification
queue-id: B61
blocks: [MMU, ITLB, DTLB]
supersedes: []
---

# Nova MMU UVM verification (single-stage form)

## Scope and method

Verification of `MMUCL` on branch `mmu-s1-b62` at `b42b7fb`
(S1 correctness and S2 hit path) against
[MMU_Block_Spec.md](../spec/block/MMU_Block_Spec.md).
Method is hw-dev `uvm-verify` and `impl-verify` with the Ratchet
`ratchet-uvm-verify` framework.
The spec is the behavior truth.
Expected values derive from the spec text, never from the DUT.
A green suite over a subset is not spec coverage.
The clause census below states the subset in numbers.

The Ratchet pin moved from `a21d446` to `35d2541` for this work.
That rev adds the reactive responder, the comparator scoreboard
with epoch and timeout, transition and N-way coverage, sequence
kill, and captured-data assertions.
`ratchet-verify` is a dev-dependency at the same rev.
The bump gate ran before any testbench code:
`mmu_b61` 17/17, `mmu_b62` 16/16, `mmu` 3/3, `itlb` 6/6.
Findings F1 to F3 first stood red as defect evidence.
The owner then ruled F3 and ordered all three fixed.
The fix evidence stands in the findings section below.
Nothing is committed or pushed.

The environment is `tests/mmu_uvm.rs`.
Geometry is evicting: DTLB 16 entries, 4 ways, 4 banks.
ITLB is 8 entries, 2 ways.
L2 is 8 sets, 8 ways, 2 banks, 2 probes in one cycle.
Walkers are 2. Miss queue is 8. Response queue is 16.
Data lanes are 7.
A smoke test runs the section 2 default geometry.
Each input port has an active agent with sequencer and driver.
Each output port has a tap monitor and an analysis port.
The page-table memory peer is a reactive responder.
It has real compare-and-swap semantics for the A/D write.
It takes delay patterns and fault injection.
A tagged scoreboard checks data and instruction responses.
A comparator scoreboard checks the fence epoch stream.
It has a 500-cycle timeout and an epoch flush at the fence.
A quiescence counter holds the phase while work is outstanding.
The reference model walks the memory store from spec sections
4.1, 4.8, 4.10, and 4.11.
It shares no code with the DUT.
Coverage bins take labels from observed interface behavior.
Demand axes classify at acceptance taps.
Outcome and hit source classify at the response monitor.
Directed scenarios cover each implemented clause family.
Constrained-random rounds present 1 to 7 data lanes and one
fetch lane in one cycle, with responder delay 0 to 3 cycles.
Seeds 1 to 8 run in the sweep.
Fences run at quiescence in the random rounds.

## Clause census

Headline at the UVM slice: 17 of 29 clause rows covered,
7 partial, 5 unmatched because the implementation was absent.
After S3 the census stands at 19 covered, 6 partial, and
4 unmatched. The S3 rows cite `tests/mmu_b59.rs`.
After S4 the census stands at 20 covered, 7 partial, and
2 unmatched. The S4 rows cite `tests/mmu_b60.rs` and the
composed barrier test in `tests/o3_cpu.rs`.
After S5 the census stands at 23 covered, 6 partial, and
0 unmatched. The S5 rows cite `tests/mmu_b63.rs` and
`tests/itlb.rs`; this environment still does not drive the
standalone form itself.
After S6 the census stands at 25 covered, 4 partial, and
0 unmatched. The S6 rows cite `tests/mmu_b64.rs`: the
section 2 parameter census with one refusal test per class,
and walk-cache victim eviction observed by table-read
count. The partial rows that remain are section 0, 3.6,
4.14, and 4.15.
After the census-partials slice (2026-12-31,
`landing_2026-12-31-mmu-census-partials.md`) the census
stands at 27 covered, 2 partial, and 0 unmatched. The
section 0 and 4.15 rows cite `tests/mmu_census.rs`. The
partial rows that remain are 3.6 and 4.14, both fetch
restart PC, owned by the frontend.
Closure over the defined coverage bins is not spec closure.

| Clause | Check | Status |
|---|---|---|
| 0 invariants | exactly-once monitor, epoch kill, latched context, fault fills nothing | covered: multi-hit assert at each array lookup, fill enumeration and overlap orders in `tests/mmu_census.rs` (2026-12-31) |
| 1 scope | direct lane tests, parent queue test, standalone tests | covered: S5, `tests/mmu_b63.rs`, `tests/itlb.rs` |
| 2 parameters | config refusal probes, default smoke, walk-cache refusal probes | covered: S6 census and refusal tests, `tests/mmu_b64.rs` |
| 3.1 data request | echo fields, canonical assert in S1 tests, cmd classes | covered |
| 3.2 data response | scoreboard, reserved zero illegal bin | covered: PMA classification and Svpbmt directed tests (`tests/mmu_pma.rs`, 2026-12-30); leaf PBMT 1/2 classify, reserved 3 and pointer nonzero fault, fetch leaf PBMT stands; PBMTE gating directed tests 2026-12-31 (`landing_2026-12-31-mmu-pbmte-gating.md`) |
| 3.3 instruction ports | fetch walk, hit, fault, perm bits | covered |
| 3.4 page table ports | reactive responder, size assert, CAS, fault injection | covered |
| 3.5 fence port | form and scope as presented, ready gate, producer form and scope | covered: S4 producer presents true form and scope |
| 3.6 external ports | barrier ports, squash trigger, queue notice, sync aggregation | partial: completion consumer is a sink; fetch restart PC unsourced |
| 3.7 standalone ports | memory handshake stall, response hold, read fault | covered: S5, `tests/itlb.rs` |
| 4.1 regime and identity | bare, machine, MPRV, identity during fence, two-stage roots and bare stages | covered |
| 4.2 entry match | global, ASID isolation, superpage splice | covered |
| 4.3 hit path | hit, hit fault, A/D miss, 7 lanes, bank conflict | covered |
| 4.4 last-page entry | micro hit, offset splice, fence invalidation | covered |
| 4.5 miss queue and coalescing | duplicate join, waiter fault class, full hold | covered |
| 4.6 L2 TLB | refill, rate limit, no table read on L2 hit | covered |
| 4.7 walk cache | per-stage and per-level arrays, hit read count, fence kill | covered |
| 4.8 page walk | sizes, encoding faults, grant order | covered |
| 4.9 two-stage walk | nested walk, fold, superpages, bare stages, isolation | covered |
| 4.10 leaf check and A/D | perm matrix, delegation, CAS retry and bound, both stages | covered |
| 4.11 faults | page, access, and guest codes, tail fields, no fill | covered |
| 4.12 fill and replacement | overlap evict, PLRU victim, one completion | covered: S6 walk-cache victim eviction by read count, `tests/mmu_b64.rs` |
| 4.13 fence | scopes, epoch kill, held re-walk, sweep, combined entry | covered |
| 4.14 external invalidation | sync conditions, stale sync, queued request, sweep, epoch kill | partial: fetch resume after squash unproven, restart PC unsourced |
| 4.15 standalone form | regime and privilege before hit, superpage dedup, duplicate coalesce, hit behind walk | covered: single-stage only, virtualized presentation asserts, execute bit returns in perm walk and hit, `tests/mmu_census.rs` (2026-12-31) |
| 4.16 backpressure | response stall, miss queue full, A/D not ready | covered |
| 4.17 reset | initial state, mid-traffic reset, no response | covered |
| 5 timing and flows | hit latency 1 cycle, 7 answers, retry, rate | covered: FO4 is structural, not measured |
| 6 prohibitions | no drop, no stale answer, no identity cache, probe absence grep | covered: S5 retired both probe blocks |

## Coverage closure

Merged over directed scenarios and random seeds 1 to 4.
The closure test asserts no unhit bin in the defined set.

| Coverpoint | Bins |
|---|---|
| op | 53/53 |
| cmd | 5/5 |
| priv | 4/4 |
| outcome | 3/3 |
| source | 3/3 |
| cmd x priv x outcome | 16/16 |
| source x outcome | 6/6, 3 combinations ignored |
| outcome transitions | 4/4 |
| source transitions | 9/9 |

400 completions sample the merged coverage.
The ignored combinations are the access-fault source bins
and `identity x page_fault`.
Access faults need the PMA check, off in this environment.
`l1_hit x page_fault` is a live bin after the F3 fix.
A hit fault answers with `l1_hit` set, per section 3.2.
Illegal bins stand for reserved-field nonzero, duplicate
response, unknown-tag response, and success with fault.
No illegal bin fired.

## Findings

Each finding has a `spec_*` test that asserts the spec text.
Each test first failed as defect evidence.
The owner ruled F3 on 2026-12-29 and ordered F1 to F3 fixed.
All three probes now pass and stay as regression tests.

- F1, medium, section 2 config refusal was incomplete.
  Construction now refuses `MissQueueDepth` below
  `NumWalkers` and `RespQueueDepth` below `DTLBPorts + 1`.
  Evidence is the construct asserts in `src/cl/mmu.rs`.
  Tests: `spec_config_must_reject_missq_below_walkers` and
  `spec_config_must_reject_respq_below_ports_plus_one`.
  One geometry site stood below the new minimum.
  The B62 test geometry response queue went from 4 to 8.
  Its full-queue scenario now fills 8 entries.
  Queue B64 keeps the rest of the parameter census.
- F2, medium, section 4.1 root mode handling.
  Presentation now asserts the operative root mode.
  The mode is bare or Sv39, on each port.
  A guest root binds a virtualized request only.
  Machine privilege identity-translates with `satp`
  inoperative, so a stale root asserts nothing there.
  Identity decode names bare as mode 0 only.
  Test: `spec_root_mode_other_must_assert`.
  Mode 9 in supervisor privilege asserts at presentation.
- F3, low, section 3.2 fault source bit, owner-ruled.
  `l1_hit` is source-accurate on a fault answer.
  A fault from the data TLB or the last-page entry
  carries `l1_hit` true.
  A fault from the L2 TLB or a walk carries it false.
  Section 3.2 now states this in the spec.
  Directed checks cover the hit fault and the walk fault.
  The `l1_hit x page_fault` coverage bin is live again.

No functional mismatch fired in directed or random runs.
The scoreboards matched every non-injected expectation.
Fault-injection expectations are directed, by design.

## Ratchet gaps for the Ratchet owner

- `TaggedScoreboard` has no epoch flush and no timeout.
  The comparator board has both and is in-order only.
  Out-of-order responses with epoch kill need the tagged form.
  This testbench works around it with a killed-tag set and a
  separate in-order comparator stream for the fence scenario.
- No async send-one-item helper across sequencers exists.
  The virtual sequence spawns a one-item sub-sequence per item
  and polls its completion flag. The DCache bench hit this too.

## Commands and counts

Config: evicting geometry above, Ratchet rev `35d2541`,
no cosim, no CI.

- Bump gate: `cargo test --locked --test mmu_b61 --test
  mmu_b62 --test mmu --test itlb` — 17, 16, 3, 6 passed.
- UVM suite: `cargo test --locked --test mmu_uvm` —
  16 passed, 0 failed, after the F1 to F3 fixes.
  The suite first ran 13 passed and 3 failed.
  The 3 failures were the `spec_*` probes.
- Random sweep: seeds 1 to 8, each 12 concurrent rounds.
- Coverage closure: directed plus seeds 1 to 4, bins above.
- Fix gate: `mmu_b61` 17/17, `mmu_b62` 16/16, `mmu` 3/3,
  `itlb` 6/6, composed `o3_cpu` 1/1 and
  `o3_core_cachehier_tb` 8/8.
- Full suite: `cargo test --locked --no-fail-fast` —
  584 passed, 2 failed, 1 ignored. The failures are the
  2 pre-existing failures outside this diff
  (`isa_decode`, `read_operand`).
- Gates: `tools/run_gates.sh` passes, STE100 0 errors.

Residue after S3: S4 external TLBI and fence producer, S5
standalone form and probe retirement, and the S6 parameter
census.
Each later slice extends this environment and the census.
