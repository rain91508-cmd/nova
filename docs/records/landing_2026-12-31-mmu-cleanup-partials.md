---
kind: landing
date: 2026-12-31
topic: mmu-cleanup-partials
blocks: [MMU]
supersedes: []
---

# MMU cleanup partials landing

Worktree `nova-mmu`, branch `mmu-s1-b62`, head
`e7f91b3` (strict census recount 31/9/0). This
landing is uncommitted. No push and no CI ran;
targeted tests only, the full suite stands with
CI. The main tree is untouched. It closes census
groups 29 and 38 of
`audit_2026-12-31-mmu-census-recount.md`, which
now stands at 33 covered, 7 partial, 0 absent.

## Group 38, dead parameters

`ITLB_LANES` and `DTLB_PORTS = 5` in
`src/cl/params.rs` had no reader in code or
tests and are removed. Removal, not wiring, is
the census-consistent form: the live parameters
already stand at their homes. Instruction lanes
flow as `LANES`, defaulted from
`MAX_FETCH_REQ_PER_CYCLE` (Frontend spec section
2 `maxFetchReqPerCycle`, MMU spec section 3.3),
through `O3Cpu` into the MMU and ICache. Data
lanes are the MMU `DTLBPorts` parameter, default
7 (MMU spec section 2), instantiated as 7 in
`O3Cpu`. The LSQ `DTLB_PORTS` in
`src/cl/lsq_v2/config.rs` is a distinct live
constant, also 7, and stands. The spec already
states both live forms, so no spec text changes.
Historical records that name the dead constants
stand as history.

## Group 29, HLVX platform check fetch leg

New directed test `hlvx_pma_fetch_leg_check_on`
in `tests/mmu_b59.rs`, with `pma_check_en` on
(MMU spec sections 2 and 4.11). A guest leaf
with execute in each stage lands in the device
range: a plain HLV reads it, the HLVX
load-execute class takes the fetch leg and
faults with code 5 and a zero tail, on the hit
the load filled and on a walk with no prior
fill. In main memory the HLVX grants on the
walk and on the hit.

## Verification

Targeted suites only, all passed: `mmu_b59` 35
(one new), `mmu_uvm` 16, `itlb` 10. Gates:
`tools/run_gates.sh` passes, STE100 0 errors,
record index regenerated. No full suite ran.
