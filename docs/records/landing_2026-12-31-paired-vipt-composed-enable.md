---
kind: landing
date: 2026-12-31
topic: paired-vipt-composed-enable
queue-id: L1D-1
blocks: [L1DCache, MMU, LSQv2]
supersedes: []
---

# Paired VIPT composed enable landing

Baseline `815055c`. This landing is uncommitted. No push.
The pre-existing strict-census audit and its queue and index
edits are preserved and updated, not overwritten.

## Mechanism

- `DirectDtlbLaneCL` merges the Parent direct DTLB request
  with the legacy bridge translation stream in front of the
  real MMU, off the registered bridge queues. A DTLB hit
  answers at C1 and the Parent drives the reserved-lane PA
  continuation in that cycle; a slot with no result at the
  deadline emits exactly one `FastMiss` (`pa_valid = 0`),
  and the late final result delivers once with no
  continuation.
- Context is real: each direct request reads the CSR VM
  context on CSR read port 2 and the LSQ squash epoch from
  the core bridge in the acceptance cycle, the same sources
  legacy translation uses. Nothing is fabricated.
- Three of the seven MMU data lanes are reserved for direct
  load presentation. Legacy presentation is capped at four
  in flight, direct requests present first, and the direct
  tag space is disjoint from the legacy tag space, so store
  and vector results cannot demultiplex as direct outcomes.
- Joint refusal is the direct callee ready: a full
  12-slot tracker refuses at C0 and creates no translation
  or cache obligation. Exactly-once is by slot plus
  generation; stale or duplicate results drop and count.
- Fence and external-TLBI notices route through the lane
  before the MMU. Translated work the MMU epoch-kills
  (it answers nobody) re-presents under the new kill
  generation, direct and legacy alike; identity work,
  whose answers continue, does not re-present. Neither
  the tracker nor the legacy in-flight cap leaks.
- The paired prologue now carries `use_bank_map = true`
  with the candidate bank map, the mapped byte selection
  of L1DCache section 3.1, matching the independent PA
  form. It is real, not residue.
- Wakeup alignment: the Parent blind pop assumes C3
  status and C4 data at its own boundary, but composition
  registers status, echo and the scalar response through
  the core bridge. The bridge therefore holds an early pop
  until the composed data path can satisfy the operand
  read; a NACK arriving while its pop is held cancels
  both and never reaches the IQ. Without this, a dependent
  issued on the pop read stale data in composition.

## Evidence

- New `tests/dcache_paired_composed_uvm.rs` (2 tests):
  direct lane plus real MMU hit, fast-miss and late hit
  with mapped address proving CSR context, DTLB hit,
  late fault, legacy demux under the cap, tracker-full
  refusal with exactly-once drain, fence and TLBI
  epoch-kill re-presentation for direct and legacy work;
  composed `O3Cpu` prologue and continuation fire with
  hit data, status and echo accounting, no Parent
  deadline synthesis, and correct dependent results.
- Targeted suites pass: paired neighbour 3, o3_cpu 3,
  PTE-CAS MMU lane 6, LSQ hint 2, L1D paired 3, MMU UVM
  16, LSQv2 UVM 59.
- Broad run, library, binaries and every test target
  except the two below: 1186 passed, 1 failed, 1 ignored.
  The failure is `isa_decode` genuine decode mismatches,
  untouched by this slice. A plain full `cargo test`
  stops earlier at a compile failure, next item.
- `neighbour_wiring` and `phase0_config_contracts` do
  not compile at this baseline (const-generic inference
  and missing `PHASE_0A_SHELL` values, untouched by this
  slice); they are named here, not hidden.
- `tools/run_gates.sh` passes: record index, generated
  lint, STE100 check with warnings only.

## Residue

B3 and L1D-1 stay open. Remaining: MMU paired contract
text, LSQ/Parent/LoadUnit/injection spec conformance,
paired echo and wakeup tables, composed geometry and
resources below spec, legacy forms until cutover, snoop
`evict_notify`, structural emulation, CHI address-space,
CMO and platform binding, identity and order gaps, and
no composed concurrent random. The wakeup hold is a
composed-latency alignment, not the spec blind-pop timing
at the IQ boundary; the tables above own that gap.
