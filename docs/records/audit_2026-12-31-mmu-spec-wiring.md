---
kind: audit
date: 2026-12-31
topic: mmu-spec-wiring
blocks: [MMU]
supersedes: []
---

# Audit 2026-12-31 MMU spec and wiring

Base HEAD 14ddccf on branch mmu-s1-b62. Origin drift is paired
and frontend merges. No MMU file differs between HEAD and
origin. Audit is read-only. Targeted confirmation only:
mmu_census 9 and mmu_b59 15 pass.

## Verdict

Wired in: yes for the composed core paths. Spec census
27/2/0 does not survive strict re-verification. Independent
grouping gives 40 clause groups: 15 covered, 25 partial,
0 absent. Every mechanism exists and is directed-tested.
Two functional defects and one composition gap stand.

## Wired paths

- Instantiation: MMUCL at exact spec defaults, DTLB 64/4/8,
  ITLB 16/4, walk cache 32, L2 256x8/2/2, walkers 4,
  miss queue 8, response queue 16, ports 7 (o3_cpu.rs:3244).
- D lanes: scalar load, scalar store and AMO, vector load
  and store, and store reissue present direct to the DTLB
  and consume answers. No identity remnant in LSQ or L1D.
  No DTLBProbe code remains.
- I path: single form wired. Dual form wired but default
  LANES is 1, so lane 2 and same-page share are dead in
  default composition. Dual form runs in cosim variants.
- Fence producer, TLBI controller, PL2 walk and A/D binds
  are wired composed. Local TLBI completion ends in a
  count-only sink. DVM completion is real.
- PBMTE carriage CSR to MMU is wired on D and I paths.
- Micro-TLB, L2 TLB, and walk cache are live.

## Not wired

- Paired direct-DTLB lane: never-ready sink and unbound
  response. Paired path never issues composed. Scalar
  loads use the legacy direct lane. Owner MMU and LSQ.
- PMA table: nothing composed injects regions. Answers
  classify against the all-cacheable default. PBMT NC
  and IO still distinguish. Owner platform composition.
- Standalone ITLB: tests only, by design as alternate form.

## Functional defects

1. Combined-entry hit, L2, and waiter permission fault
   always reports the guest code. A VS-stage denial must
   report the VS code. The combined entry stores folded
   permission only, so the denying stage is unrecoverable
   at hit. Fix by per-stage bits or re-walk on allow fail.
2. Standalone ITLB reserved mask misses PTE bits 59 and
   60. It accepts entries the composed form faults.
3. Guest-stage L2 row fills before the denial check. A
   denied guest access leaves a filled row. No wrong
   answer results. It breaks the fault-fills-nothing rule.
4. Dual form second response pop has no fence-generation
   gate. A pre-fence second answer can deliver in a fence.
   No dual tests exist in the MMU suites.

## Partial groups, dispositionable

- Fan-out requeues waiters instead of one-fill answers.
  A/D need uses the primary command only. Outcome stays
  correct. Extra walks result. Implement union or amend.
- Fence producer supplies no VMID for hfence.vvma. The
  sweep widens across VMIDs. Drain waits for any walker.
- Width parameters exist as fixed types, not parameters.
  Geometry refusals are narrower than spec. PLRU arrays
  have a dead tail sized by entries, indexed by set.
- Phase order and same-cycle visibility differ from the
  spec text. FO4 claims have no synthesis evidence.
- Standalone form: non-canonical fault, A-bit fault with
  no update port, no last-page entry, no fence port. The
  spec states no carve-outs.
- L2 probe is D-first each cycle. Sustained D misses can
  starve I probes. PL2 hold queues assert on overflow.
  Reset clears injected PMA state.

## Rulings

B59 to B64, PMA block classification, Svpbmt and PBMTE,
multi-hit asserts, l1_hit source accuracy, dual ITLB
mechanism, and LSQ-owns-PA all stand as implemented.
Residuals are the defects and partials above. Restart
PC remains frontend-owned and partial in sections 3.6
and 4.14.

## Ranked gaps

1. Combined hit fault taxonomy. Owner MMU.
2. Standalone reserved mask. Owner MMU.
3. Paired direct lane wiring. Owner MMU and LSQ.
4. PMA table injection and pma_check_en spec silence.
   Owner platform and spec.
5. Guest row pre-fill and dual response fence gate.
   Owner MMU.
6. Spec amendments for fan-out, geometry, phase order,
   and standalone carve-outs. Owner spec.

## Disposition

Fix slices on the same base, uncommitted. Ranked gaps
1, 2, and 5 are closed. Defects 3 and 4 are fixed.
Ranked gap 3 is closed below. Ranked gap 4 is closed
below. Ranked gap 6 is closed below except one hard
residue item.

1. Combined hit fault taxonomy: fixed. The combined
   entry and the L2 row carry the virtual-supervisor
   permission bits, 3 bits in each entry. A hit, L2, or
   waiter denial answers the page code when that stage
   denies, alone or with the guest stage, and the guest
   code when the guest stage alone denies. The walk
   checks the virtual-supervisor leaf first, so the
   both-deny answer is the page code. Directed tests
   cover each denial class on the hit, L2, walker
   waiter, and L2 waiter paths.
2. Standalone reserved mask: fixed. The mask covers
   bits 60 to 54, the composed field. A directed test
   faults leaf bits 59 and 60 and a pointer bit 60.
3. Guest row pre-fill: fixed. The guest-stage L2 row
   fills only when the leaf grants the implicit purpose
   in force, under the same predicate the leaf check
   uses. A directed test denies, repeats the denial,
   grants in memory with no fence, and then succeeds.
4. Dual response fence gate: fixed. The second pop
   takes the head fence predicate; a gated second
   response stays queued. Directed dual tests cover
   the gate and the acceptance epoch kill.

The census grouping above stands as the audit-time
grouping. This slice re-audits no clause group, so no
census row changes here.

5. Paired direct lane wiring: closed 2026-12-31 by user
   ruling. The audit base predated the composed enable
   609388b. The direct lane adapter is bound composed,
   reserves three of seven data lanes, and fires. The
   contract now stands at MMU spec section 3.8. The LSQ
   stale producer text is corrected. L1D-1 residue is
   spec conformance and echo/wakeup tables only.

6. PMA table injection and `pma_check_en` spec silence:
   closed 2026-12-31 by user ruling, option A. The
   composed core injects the platform table at
   construction. The table is the Sail region list
   `config/nova_rv64.sail.json` (`memory.regions`) plus
   a full-space cacheable coverage entry first, so an
   address outside the platform regions classifies as
   before. The device tree range and the MMIO range
   classify device. Main memory classifies cacheable.
   The standalone default stays all-cacheable. A
   testbench can replace the table. `pma_check_en` now
   stands in MMU spec sections 2, 3.2, 4.11, and 4.17
   and LSQ Block section 2.5: construction state,
   default off, on in the Sail cosimulation testbench,
   check map equal to the platform regions. The check
   map stays a fixed predicate. No derivation from the
   table stands in this slice. Record:
   landing_2026-12-31-mmu-pma-platform-injection.md.

7. Ranked gap 6, spec amendments: closed 2026-12-31.
   Six items closed in semi-auto form. One item closed
   by human ruling. Fan-out requeue with
   primary-only accessed and dirty need, geometry refusal
   bounds, fixed widths, phase order with same-cycle
   visibility, and the standalone carve-outs now stand in
   the spec as implemented and tested. The dead PLRU tail
   is fixed in code: replacement state sizes by set, with
   the derived set count checked at construction. The
   `hfence.vvma` VMID omission closed by human ruling
   on 2026-12-31: option (a), spec states the widening.
   The producer carries no guest root, so the sweep
   widens across VMIDs and the drain waits for any
   walker. Producer carriage and a fence port change do
   not land. The L2 probe side order
   and hold-queue overflow partials stand outside gap 6
   and do not change. Record:
   landing_2026-12-31-mmu-audit-gap6.md.
