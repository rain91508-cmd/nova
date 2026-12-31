---
kind: audit
date: 2026-12-31
topic: mmu-census-recount
blocks: [MMU]
supersedes: []
---

# MMU strict census recount, 2026-12-31

Base: local stack head b0e337c on branch mmu-s1-b62
(class (i) alignment and GPA cluster e7f6d97, class
(ii) batch and HLVX/SPVP/MPV carriage b0e337c),
unpushed. Read-only recount; this record and INDEX
are the only changes, uncommitted. No fix, no commit,
no push. The main tree is untouched.

Method: prior counts and landing claims are not
trusted. Each group is re-verified from the spec
text, the code, the composed binds, and directed
tests. Covered strict means composed-integrated,
direct boundary evidence, and no residue. The prior
40-group list is not enumerated in the alignment
audit record, so the grouping below is a stated
regrouping: spec chapters split at mechanism
boundaries, 40 groups. Counts are not row-comparable
with the prior 29/11/0.

## Verdict

31 covered, 9 partial, 0 absent of 40 clause groups.
Every mechanism in the spec exists. Class (i) items
1 to 6 and class (ii) items ii.1 to ii.11 verify
closed at the MMU boundary: Sv39x4 guest stage with
41-bit canonical check, guest fault tail by re-walk
under ruled option C (no guest address field),
guest fence address scope over-invalidating combined
entries, non-canonical intake fault, cache block
maintenance read-or-write permission with no dirty
need, per-stage SUM and MXR sources, Svadu claim
aligned unsupported with unconditional update, Sv39
and Sv39x4 claim with root WARL legalization,
unbounded A/D compare-and-swap retry, identity
cache block platform check, modified machine
privilege identity, re-read leaf revalidation,
paired retry cap, hold-queue ready discipline, and
the global fold with pointer global accumulation.
The 9 partials are neighbour, testbench, paperwork,
or verification residues. No MMU datapath mechanism
is missing.

## Wiring verdict

Composed form is O3Cpu in the cachehier testbench.
The default bare-metal run has no MMU at all, by
design; no MMU clause claims that form.
- Instantiation: exact spec section 2 defaults
  (src/cl/mmu.rs:1728, src/cl/o3_cpu.rs:3301,
  build src/cl/o3_cpu.rs:3395). Platform PMA table
  injected at construction (src/cl/o3_cpu.rs:3404).
- D lanes: scalar load (load_execute selects
  load-execute, atomic half selects atomic write,
  src/cl/lsq_v2/load_unit.rs:1286), scalar store
  and cache block maintenance
  (src/cl/lsq_v2/store_unit.rs:666), vector load
  and store through the same parent queue
  (src/cl/lsq_v2/parent.rs:2336), store reissue
  (src/cl/lsq_v2/parent.rs:3588) and load reissue
  present direct; context sampled from the register
  file (src/cl/csr_file.rs:992,
  src/cl/lsq_v2/core_adapter.rs:380). Legacy stream
  merges in the direct lane under the four-lane cap
  (src/cl/o3_cpu.rs:4053). Results demultiplex by
  tag in the direct lane (src/cl/o3_cpu.rs:3552).
- Paired direct: bound composed, joint acceptance
  live (src/cl/o3_cpu.rs:3685, 3709). Retry
  re-presentation is capped at the three reserved
  lanes (tests/mmu_b63.rs:1045).
- I single and dual: both ports bound
  (src/cl/o3_cpu.rs:3509). Dual and paired are on
  in the default cachehier mode (dual lanes, paired
  true, src/bin/nova_run.rs:447, mode default
  src/cl/bpred_unit_v2.rs:86). The parameter
  defaults keep them off in other forms:
  MAX_FETCH_REQ_PER_CYCLE 1
  (src/cl/params.rs:23), PAIR_ENABLE_DEFAULT false
  (src/cl/params.rs:279), O3Cpu LANES and
  PAIR_ENABLE defaults (src/cl/o3_cpu.rs:3293).
  Frontend enable for a production form that does
  not select the dual paired mode is still owed.
  Caveat, not a census partial: the default
  composed form runs both.
- Fence: producer, fetch flush hold, ICache fence
  issue and wait, direct-lane routing, and MMU
  sweep are real (src/cl/fu_pool.rs:1458,
  src/cl/fetch.rs:825, src/cl/icache_v2.rs:2026,
  src/cl/o3_cpu.rs:3515, 3730). Two residues stand
  in group 9 below.
- External TLBI: DVM request, controller, squash,
  queue notice, MMU sweep, sync, and DVM completion
  to PL2 are real (src/cl/o3_cpu.rs:4145, 4162).
  Local TLBI has an entry point
  (src/cl/o3_cpu.rs:3030) but no in-core producer,
  and local completion ends in a count-only sink
  (src/cl/o3_cpu.rs:3432, 4168). Group 10.
- PL2 walk reads and A/D compare-and-swap: bound
  both ways through the bridge
  (src/cl/o3_cpu.rs:3563, 4085). PMA platform
  table injected composed; pma_check_en on only in
  Sail cosimulation (src/tb/sail-cosim.rs:2740),
  off by default (src/tb/cachehier_tb.rs:223, 358).
- PBMTE carriage register to MMU is live on D and
  I paths (src/cl/csr_file.rs:1030,
  src/cl/fetch.rs:426). Micro-TLB, L2 TLB, and walk
  cache are live in the composed form.
- Standalone ITLB: tests only, per spec sections
  3.7 and 4.15; no composed bind exists, by design.
- HLV carriage: decode classifies HLV, HLVX, HSV
  (src/cl/decode.rs:231, 247, 877); the
  load-execute bit and force-virtualized mark ride
  rename, dispatch, adapter, parent, load unit, and
  direct lane (src/cl/direct_dtlb_lane.rs:213,
  679); spvp presents from hstatus
  (src/cl/csr_file.rs:1011). mpv presents through
  the same paths but legalizes clear while the
  hypervisor extension is unsupported
  (config/nova_rv64.sail.json:366). Group 40.

## Census, 40 clause groups

Evidence triple per row: implementation; composed
wiring; direct boundary test. C is covered, P is
partial. Partial residue, owner, and class follow
the table.

| # | Group | V | Evidence |
|---|---|---|---|
| 1 | 0 invariants, multi-hit, exactly one response | C | mmu.rs:2675, 2958, 4260, 4840 asserts; composed binds o3_cpu.rs:3509, 3552; tests/mmu_census.rs:680, 891, 984 |
| 2 | 1 scope, ownership, no probe block, alternate form | C | no DTLBProbe type in src; direct binds o3_cpu.rs:3709; tests/mmu_b63.rs:226 |
| 3 | 2 parameters, geometry, construction refusals | C | mmu.rs:1728, 2025, 2073; o3_cpu.rs:3301 defaults; tests/mmu_b64.rs:353, 474, refusal macros |
| 4 | 2 PMA table and check construction values | C | mmu.rs:1865, 1875; o3_cpu.rs:3404 inject, cachehier_tb.rs:358 enable; tests/mmu_pma.rs:638, 673 |
| 5 | 3.1 data request fields, commands, context producer | C | types.rs:4041 commands, core_adapter.rs:380 context; csr_file.rs:992 sample; tests/mmu_b59.rs:1552, 1608 |
| 6 | 3.2 data response, l1_hit source, memory type | C | mmu.rs:2641, 3835 classify; direct_lane result_in direct_dtlb_lane.rs:614; tests/mmu_pma.rs:378, 480, mmu_b64.rs:353 |
| 7 | 3.3 instruction ports, single and dual, same-page share | C | mmu.rs:2208, 2237; o3_cpu.rs:3509 both lanes, icache_v2.rs:406 share test; tests/mmu_b60.rs:875, 904 |
| 8 | 3.4 page table read and A/D ports, never dropped | C | mmu.rs:2285, 2294 hold ready; o3_cpu.rs:3563, 3769, 4085; tests/mmu_b62.rs:559, 599, 953 |
| 9 | 3.5 fence port forms, scopes, producer | P | mmu.rs:2260, fence_in_scope mmu.rs:1686; fu_pool.rs:1458 producer, fetch.rs:825 hold; tests/mmu_b60.rs:495, 473 |
| 10 | 3.6 external invalidation ports | P | tlbi_controller binds o3_cpu.rs:4145; DVM completion o3_cpu.rs:4172, local sink o3_cpu.rs:4168; tests/mmu_b60.rs:359, 633 |
| 11 | 3.7 standalone instruction ports | C | itlb.rs:389, 535; no composed bind by design; tests/itlb.rs:445, mmu_b63.rs:822 |
| 12 | 3.8 paired reservation, joint acceptance, tag space | C | direct_dtlb_lane.rs:467, 594; o3_cpu.rs:3685, 3709; tests/mmu_b63.rs:508, dcache_paired_composed_uvm 2 pass |
| 13 | 3.8 paired fast-miss, fault, re-presentation cap | C | direct_dtlb_lane.rs:625 fence routing; o3_cpu.rs:3730; tests/mmu_b63.rs:323, 1045 |
| 14 | 4.1 regime, identity, MPRV, SPVP and MPV forms | C | mmu.rs:529, 548, 557; csr_file.rs:992 context; tests/mmu_b62.rs:818, mmu_b59.rs:1552, 1674 |
| 15 | 4.1 canonical intake fault, Sv39x4 guest stage | C | mmu.rs:672, 1369 guest start; composed D and I intake mmu.rs:2170, 2208; tests/mmu_b62.rs:996, mmu_b59.rs:1194, 1524 |
| 16 | 4.2 entry match, tags, global, combined no guest field | C | mmu.rs:894, 1168 scope; entry type mmu.rs:95; tests/mmu_census.rs:754, 811, mmu_b59.rs:1354 |
| 17 | 4.3 hit path, allow bits, banks, seven lanes | C | mmu.rs:827, 855, 2650 probe; seven-lane port mmu.rs:1742; tests/mmu_b61.rs:350, 383, 617, 645 |
| 18 | 4.3 combined denial taxonomy, guest re-walk, fold | C | mmu.rs:624, 656 deny select; hit, L2, waiter paths mmu.rs:4260, 4503; tests/mmu_b59.rs:907, 990, 1057, 1094, 1245 |
| 19 | 4.4 last-page entry | C | mmu.rs:147 type, hit path mmu.rs:2557; per-lane state in composed form; tests/mmu_b61.rs:414, 437, 453 |
| 20 | 4.5 miss queue, coalescing, fan-out classes | C | mmu.rs:1129 join key, 1105 permission class; miss queues mmu.rs:1735; tests/mmu_b62.rs:486, 631, 649 |
| 21 | 4.6 L2 TLB probe, refill, 1G containing unit | C | mmu.rs:4191 probe, 4558 I side; shared array mmu.rs:1732; tests/mmu_b61.rs:482, 510, 754 |
| 22 | 4.7 walk cache | C | mmu.rs:1221 match, 4840 probe; shared arrays mmu.rs:1731; tests/mmu_b59.rs:618, mmu_b64.rs:406 |
| 23 | 4.8 page walk, PTE encoding, reserved, PBMT values | C | mmu.rs:1001 parse; PL2 bind o3_cpu.rs:3563; tests/mmu.rs:270, mmu_pma.rs:516, 530, itlb.rs:557 |
| 24 | 4.8 PBMTE gates, hit refusal re-walk | C | mmu.rs:1302, 1315; csr_file.rs:1030, fetch.rs:426 carriage; tests/mmu_b59.rs:750, 781, 810, 833, 863, mmu_pma.rs:546, 591, 613 |
| 25 | 4.9 two-stage walk, implicit and final, folds | C | mmu.rs:1369, 1406, 1487; nested walk in composed form; tests/mmu_b59.rs:430, 464, 524, 675, 1722 |
| 26 | 4.10 leaf permission per command and stage, SUM, MXR, CBO | C | mmu.rs:704, 501, 516 stage controls; store_unit.rs:666 CBO producer; tests/mmu_b59.rs:1440, 1503, mmu_b62.rs:337, 355, 414 |
| 27 | 4.10 A/D delegation, update, CAS re-read, no bound | C | mmu.rs:1383, 1580, 1615; PL2 CAS o3_cpu.rs:3564; tests/mmu_b59.rs:560, mmu_b62.rs:559, 578, 866, 883, 893 |
| 28 | 4.11 fault codes, tail fields, implicit class | C | mmu.rs:585, 595, 605, 1343, 1356; response ports mmu.rs:771, 786; tests/mmu_b59.rs:481, 524, 1274, 1315 |
| 29 | 4.11 and 2 platform access check classes | P | mmu.rs:677, 700 check legs; sail-cosim.rs:2740 enable; tests/mmu_b62.rs:785 identity CBO only |
| 30 | 4.12 fill, overlap eviction, replacement, completion park | C | mmu.rs:968, 1185, 915 victim; fill in composed form; tests/mmu_census.rs:680, mmu_b61.rs:542, 569, mmu_b62.rs:687, 705 |
| 31 | 4.13 fence gate, drain, sweep, epoch kill | C | mmu.rs:1686, 2260; direct-lane routing o3_cpu.rs:3730; tests/mmu_b62.rs:427, 459, 741, mmu_b59.rs:709, mmu_b64.rs:353 |
| 32 | 4.14 external invalidation barrier and sync | P | controller binds o3_cpu.rs:4145, sweep done o3_cpu.rs:4188; tests/mmu_b60.rs:359, 393, 414, 429, 460, 633, 667, 689, 710 |
| 33 | 4.15 standalone form and carve-outs | C | itlb.rs:535, 548 virtualized assert; tests only by design; tests/mmu_census.rs:922, 933, 943, mmu_b63.rs:852, itlb.rs:259, 512 |
| 34 | 4.16 backpressure, credits, hold, no ignored call | P | mmu.rs:2164 ready, 2280 hold ready; LSQ fan-out core_adapter.rs:1722; tests/mmu_b62.rs:486, 520, 911, 935, 953 |
| 35 | 4.17 reset, construction values restored | P | mmu.rs:1865, 1875 state defaults; cachehier sim_reset cachehier_tb.rs:712; tests/mmu_uvm.rs:2030 reset mid-traffic |
| 36 | 5 timing, latency, throughput, phase order | C | up_send mmu.rs:2302, up_mmu mmu.rs:2351 phase order; tests/mmu_b61.rs:350, mmu_uvm.rs:1574 directed timing |
| 37 | 5 FO4 targets | P | spec section 5 states targets only; no synthesis evidence in tree; no direct test exists |
| 38 | 6 prohibitions, no dead parameter, no write-only state | P | params.rs:32, 152 dead constants; no DTLBProbe in src; tests/mmu_b64.rs:474 PLRU sizing |
| 39 | Composed wiring and enable defaults | C | o3_cpu.rs:3301, 3395, 3509, 3552, 3709 binds; default cachehier dual paired nova_run.rs:447; tests/dcache_paired_composed_uvm.rs, mmu_pma.rs:673 |
| 40 | HLVX, SPVP, MPV carriage and legality | P | decode.rs:231, 247, csr_file.rs:1011, 1012, mmu.rs:529; direct lane direct_dtlb_lane.rs:213; tests/mmu_b59.rs:1552, 1608, 1674, decode 4 pass |

## Partial residues

- Group 9, fence producer. Residue: a virtual-memory
  fence instruction in virtualized mode presents
  form 0, not the virtualized form 1 of section
  3.5; the producer reads the opcode only and the
  instruction snapshot carries no virtualization
  bit (src/cl/fu_pool.rs:1467, snapshot fields
  src/cl/types.rs:1738). Guest translations can
  stay stale after that fence. Second residue:
  fetch holds one flush slot and a concurrent
  second fence payload drops
  (src/cl/fetch.rs:825); latent at one thread
  under serialize-after, unproven. Owner:
  execute and CSR for the form, frontend for the
  slot. Class: neighbour.
- Group 10, external invalidation ports. Residue:
  local TLBI completion is a count-only sink and
  no in-core producer drives the local entry; the
  external DVM path completes for real. Owner:
  platform. Class: neighbour.
- Group 29, platform access check. Residue: the
  load-execute fetch leg of section 4.11
  (src/cl/mmu.rs:700) has no direct boundary test
  with the check on; identity cache block
  maintenance is directed (tests/mmu_b62.rs:785),
  load-execute is directed only with the check
  off (tests/mmu_b59.rs:1608). Owner: MMU.
  Class: verification-only.
- Group 32, external invalidation barrier.
  Residue: fetch restart PC is unsourced in the
  composed core, so resume after the squash is
  unproven; barrier completion and a second
  barrier are proven (tests/o3_cpu.rs:183 note).
  Owner: frontend. Class: neighbour.
- Group 34, backpressure. Residue: the LSQ
  adapter result fan-out discards the call result
  with no assert (src/cl/lsq_v2/core_adapter.rs:1722)
  against section 4.16 no-ignored-call wording;
  the parent batch holds 8 and the MMU sends at
  most 7 in one cycle, so loss is likely
  unreachable and unproven. Owner: LSQ.
  Class: neighbour, verification-only.
- Group 35, reset. Residue: reset restores the
  all-cacheable table and check off, and the
  cachehier testbench reset does not re-inject
  the platform table or the check enable against
  section 4.17 (src/tb/cachehier_tb.rs:712); no
  caller of that reset stands in the tree, so the
  residue is latent. Owner: testbench.
  Class: neighbour.
- Group 37, FO4 targets. Residue: figures are
  targets with no synthesis evidence. Owner: MMU.
  Class: verification-only.
- Group 38, prohibitions. Residue: dead constants
  ITLB_LANES (src/cl/params.rs:32) and
  DTLB_PORTS 5 (src/cl/params.rs:152, against the
  7-lane form) stand unused against sections 2
  and 6. Owner: MMU and platform parameters.
  Class: paperwork.
- Group 40, HLV carriage. Residue: mpv legalizes
  clear while the hypervisor extension is
  unsupported, so no composed access presents it
  set; the MMU check and directed test stand
  (tests/mmu_b59.rs:1674). The legality trap for
  the hypervisor load and store forms (virtual
  instruction in virtualization mode, illegal
  instruction at user privilege with the HU
  control clear) is not raised by the composed
  execute path. Owner: CSR and ISA configuration
  for mpv, execute for legality. Class: neighbour.

## Caveats that do not change a row

- Dual and paired parameter defaults are off;
  the default cachehier mode runs both. A form
  that selects neither has dead lane-2 and paired
  producer paths by configuration, not by defect.
- L2 probe side order flips only on walker grant
  (src/cl/mmu.rs:4203, 5040); sustained data
  misses with walkers full can starve instruction
  probes. The spec states no fairness rule.
  Silence, not deviation.
- Implicit fault class matches the golden form:
  an implicit access fault takes the implicit
  class, load for a table fetch and store for an
  update (src/cl/mmu.rs:1356, 3136, 3197), the
  tail instruction value is zero with a zero tail
  address (src/cl/mmu.rs:1343), and the directed
  test pins both (tests/mmu_b59.rs:1315). The
  golden config claims guest fault tail write and
  transformed instruction forms
  (config/nova_rv64.sail.json:366). No residue.
- Atomic write checks write permission in the
  MMU; read permission is enforced because the
  load half presents separately. One spec sentence
  would state it. Paperwork only.
- The bare-metal form has no MMU. The standalone
  form is tests only. Each form stands as the
  spec states it.

## Evidence run

Targeted suites only, this recount, all pass:
mmu 4, mmu_b59 34, mmu_b60 13, mmu_b61 17,
mmu_b62 24, mmu_b63 8, mmu_b64 60, mmu_census 9,
mmu_pma 18, mmu_uvm 16, itlb 10 (213 total);
csr_file 62, decode 4, dcache_paired_composed_uvm
2, dcache_spec_pte_cas_mmu_lane 6. No full suite
ran; the full suite stands with CI. Gates and the
exact uncommitted file list stand in the recount
report.

## Disposition

No code or spec change in this recount. The nine
partials are the queue: two MMU-owned
verification and paperwork items (groups 29, 37,
38 in part), the rest neighbour-owned. The next
MMU mechanism work has no open clause; the
neighbour residues name their owners above.
