# MMU and TLB implementation plan

Integration branch for this scope is `mmu-s1-b62`, based on
`origin/main` at `5a4f06d`.
The source of truth is `docs/spec/block/MMU_Block_Spec.md`.
Rulings are in
`docs/records/adjudication_2026-12-29-mmu-tlb-rulings.md`.
Findings are in
`docs/records/audit_2026-12-29-mmu-tlb-hw-and-functional.md`.
Slices serialize on `src/cl/mmu.rs`. No slice merges to main alone.
Commit, push, and long runs need the owner word for each instance.

| Slice | Starts after | Spec and queue | Seam tests |
|---|---|---|---|
| S1 correctness | Base | Sections 3.1, 3.4, 4.5, 4.10, 4.12, 4.13, 4.16. B62: M1, M2, M6, M7, M8, M9, M10, M12, M19, M20, M22, M33 | Leaf permission before dirty update; fence gate and epoch kill; full queue hold; fill tags; CAS retry; held page table responses; coalescing; overlap eviction; fence scope and sweep; canonical address assert |
| S2 hit path | S1 | Sections 4.3, 4.4, 4.6, 4.12. B61: M11, M23, M24, M25 | Bank conflict retry; seven lane hit rate; L2 request rate; victim choice; one completion each cycle |
| S3 two-stage | S1 | Sections 4.6, 4.7, 4.9, 4.11. B59: M3, M4, M5, M21 | Nested guest walk; permission fold; fault fields; walk cache hit; live L2 probe |
| S4 external invalidation | S1 | Sections 3.6, 4.14. B60: M13, M14, M30 | Squash trigger; sync conditions; stale sync; in-flight request |
| S5 direct data TLB | S1, S4 | Sections 3.7, 4.15, 6. B63: M15 to M18, M26 to M28 | Standalone instruction TLB checks; direct queue connection; no dropped call |
| S6 parameters and tests | S2 to S5 | Sections 2, 4.1, 4.17. B64: M29, M31, M32, M34 | Geometry census; derived widths; dead state; composed fence test |

Gate for each slice: targeted unit and block tests first, then the
broader locked Rust test suite when reasonable, then
`tools/run_gates.sh`. Each report names the exact suite and count.
A slice closes only with its landing record and queue update.
Findings that need a new decision return to the queue. A spec defect
stops the slice. Large unmandated hardware cost stops the slice.

## S1 detail

S1 changes `src/cl/mmu.rs` and MMU tests only. S1 changes no LSQ
interface. S1 retires no probe block. S1 adds no two-stage walk, no
external invalidation, and no hit path restructure.

Each B62 item gets a code check first. A real gap gets a directed
test. The test fails before the fix where feasible. An item that is
already correct gets a guard test and a record note.

Progress lives in `docs/queue.md` state for B62.

## S2 detail

S2 landed after S1 commit `3b10eb0`, record
`docs/records/landing_2026-12-29-mmu-s2-b61-hit-path.md`.
Banked set-associative L1 arrays, last-page entries, allow-bit
pre-decode, seven-lane hit bandwidth, live multi-bank L2 probe
at the parameterized rate, tree pseudo-LRU victims, one
completion per cycle, and the walker count bound are in.
Two-stage walk, external invalidation, direct data TLB, and
the parameter census stay with S3 to S6. UVM verification
follows S2 by owner ruling; directed tests only in this slice.

## UVM verification after S2

Owner ruling: UVM verification follows S2, before S3.
Record is `docs/records/verification_2026-12-29-mmu-uvm.md`.
Environment is `tests/mmu_uvm.rs` on Ratchet rev `35d2541`.
Census is 17 of 29 clause rows covered, 7 partial, 5 unmatched.
Unmatched rows stay with S3 to S5 and claim no coverage.
Findings F1 to F3 are fixed; the `spec_*` probes stay green
as regression tests. F3 is owner-ruled: `l1_hit` names the
fault answer source.
Each later slice extends the environment and the census.

## S3 detail

S3 landed after UVM commit `6d626c8`, record
`docs/records/landing_2026-12-29-mmu-s3-b59-two-stage.md`.
The nested guest walk, the permission and A/D fold, the Q30(a)
fault taxonomy, the per-stage and per-level walk cache at the
shared lookup rate, and L2 guest-stage rows are in.
External invalidation, direct data TLB, and the parameter
census stay with S4 to S6. The UVM census stands at 19 of 29
rows covered, 6 partial, and 4 unmatched.

## S4 detail

S4 landed uncommitted after S3 commit `6fb755c`, record
`docs/records/landing_2026-12-29-mmu-s4-b60-tlbi.md`.
The external barrier controller is driven in the composed
core. Commit squashes each uncommitted instruction of the
thread. The queue sync and the MMU sweep report to the
controller. The fence producer presents the true form and
scope for each fence instruction. The UVM census stands at
20 of 29 rows covered, 7 partial, and 2 unmatched.
Residue: the fetch restart PC is not sourced in the composed
core, and the completion consumer is a sink. Both stay with
the frontend and integration work, not with S5.

## S5 detail

S5 landed uncommitted after S4 commit `0839888`, record
`docs/records/landing_2026-12-29-mmu-s5-b63-dtlbprobe-retire.md`.
Both probe blocks and the probe spec are deleted. The parent
owns the direct data TLB lane queue and tracker; load lanes
hold in s0 until queue acceptance, store re-issues hold under
ready discipline, and scalar translations retry from the
entry. The standalone instruction TLB checks regime and
privilege before each hit, fills superpages at native size
with overlap eviction, coalesces duplicate misses, and reads
memory on a request and response handshake.
The paired per-lane fixed-slot answer contract is not in the
MMU spec; that item stopped and stays with queue L1D-1.
The UVM census stands at 23 of 29 rows covered, 6 partial,
and 0 unmatched.
Residue: PMA device-region classification, store first
translation in the subsystem, and virtualized standalone
identity stay named in the landing record.

## S6 detail

S6 landed uncommitted after S5 commit `1013aff`, record
`docs/records/landing_2026-12-30-mmu-s6-b64-parameters.md`.
Parameter names in code match spec section 2. The composed
geometry is the spec default set. Each construction refusal
class has a directed test. Dead walk-cache state and false
headers are deleted. Root modes other than bare and Sv39
assert at presentation on the data, instruction, and
standalone ports. The UVM census stands at 25 of 29 rows
covered, 4 partial, and 0 unmatched. Residue stands in the
landing record closure summary. Slices S1 to S6 close queue
items B59 to B64 with that residue.
