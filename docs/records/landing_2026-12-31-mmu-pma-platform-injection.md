---
kind: landing
date: 2026-12-31
topic: mmu-pma-platform-injection
blocks: [MMU, LSQv2]
supersedes: []
---

# MMU PMA platform injection landing

Branch mmu-s1-b62, base 580ddca. This landing is
uncommitted. It closes ranked gap 4 of
audit_2026-12-31-mmu-spec-wiring.md by user ruling
2026-12-31, option A: platform injection. No census
row changes. This slice re-audits no clause group.

## Verdict

The composed core now classifies against the Sail
platform map. Before this slice, no composed form
injected a PMA table. Each answer classified against
the all-cacheable default, so an MMIO access took the
cacheable path. The consumers already took device and
non-cacheable types: the LSQ side-effect and commit
gate, the L1D bypass, and the PL2 keying. No consumer
change stands in this slice.

## Table

One const table, `PMA_TABLE_PLATFORM`, in the LSQ
types beside the default table. Construction is a
const function, the same form as the default table.
The region list is the Sail map, single source
`config/nova_rv64.sail.json` (`memory.regions`).
`is_device_region` transcribes `mem_type`
`IOMemory`. `cacheable` transcribes the Sail
`cacheable` attribute. The classifier encoding is
LSQ Block section 5.1: cacheable Memory 0,
non-cacheable Memory 2, Device 7.

| Base | Size | Device | Cacheable | Classifies |
|---|---|---|---|---|
| 0 | full space | no | yes | 0, coverage tail |
| 0x1000 | 0x1000 | yes | yes | 7, device tree |
| 0x0200_0000 | 0x1000_0000 | yes | no | 7, MMIO |
| 0x8000_0000 | 0x8000_0000 | no | yes | 0, main memory |

The last match wins, so the full-space entry stands
first. It is the coverage tail: classification
asserts on an unmatched address, and the tail covers
each address outside the platform regions. The tail
is cacheable Memory. An address outside the platform
regions classifies as it did before this slice. A
device tail makes each stray address side-effecting
and commit-gated, a behaviour change with no platform
basis. The tail grants no access by itself: the
access check faults outside the platform regions
when a testbench enables it. The main-memory entry
is explicit although the tail agrees today. A tail
change must not move main memory with it.

The device tree range keeps the Sail cacheable bit.
The device arm of the classifier ignores that bit,
so the range classifies 7. The MMIO range holds the
CLINT at 0x0200_0000 and the interrupt generator at
0x0c00_0000.

## Injection

`O3Cpu::build` installs the platform table in the
composed MMU. The standalone construction default
stays all-cacheable. A testbench can replace
`pma_regions` after construction, composed or
standalone. Reset restores the construction default
and the check off state. A testbench that resets
re-injects. That reset rule now stands in MMU spec
section 4.17. It closes the audit partial note on
reset and injected PMA state as specified behaviour,
not as a code change.

## Access check

`pma_check_en` had no spec text. It now stands in
MMU spec sections 2, 3.2, 4.11, and 4.17 and LSQ
Block section 2.5. It is construction state. The
default is off. The Sail cosimulation testbench
turns it on. The check map is the platform region
list: main memory read, write, and fetch; MMIO read
and write; device tree read only. Each other access
answers an access fault, code 1, 5, or 7 by class.
The check map stays a fixed predicate in code. No
derivation of the map from the table stands in this
slice. A replaced table does not move the check map.
The spec states that fact at each site.

## Spec sites

- LSQ Block section 2.5: platform table, tail rule,
  standalone default, testbench replacement, reset
  rule, access check summary.
- MMU spec section 2: both construction values and
  the check map. Section 3.2: composed injection and
  the check gate. Section 4.11: check fault codes.
  Section 4.17: reset restores both values.
- LSQ testbench injection spec: introduction,
  section 0 table bullet, section 2 API, default, and
  access check rows.
- Audit record disposition closes gap 4. Gap 6
  stands. Queue B64 row records the landing. The
  PL2-4 row keeps its PMA classification residue:
  that residue is PL2 ordering work, not injection.

## Tests

Targeted only, by user ruling. The full suite goes
to CI. No cosimulation run stands in this slice.

- mmu_pma 18 of 18. Two tests are new. One test
  classifies each platform boundary and tail address
  against the const table. One test builds the
  composed core and proves the injected table, MMIO
  device, main memory cacheable, and the check off.
  The standalone default test stands unchanged.
- lsqv2_uvm 62 of 62.
- mmu_uvm 16 of 16.
- dcache_paired_composed_uvm 2 of 2.
- o3_cpu 3 of 3. The composed program fetches at
  0x1000, inside the device tree range, and stores
  and loads at 0x200, in the tail. Both stand.

Gates: `tools/run_gates.sh` passes, STE100 0 errors.
