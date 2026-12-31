---
kind: landing
date: 2026-12-30
topic: mmu-tlb-audit
queue-id: B63
blocks: [MMU, LSQv2]
supersedes: []
---

# MMU PMA classification landing

Worktree `nova-mmu`, branch `mmu-s1-b62`, at `origin/main`
`9c68213`. This landing is uncommitted. No push and no CI
ran. It closes the PMA classification residue named on
queue items B63 and B64. Spec sections: MMU 3.2; LSQ Block
2.5, 3.3, and 5.2.

## Census

The classifier already stood and was tested:
`PmaRegion`, `PmaTable`, and `pure::classify_mem_type` in
`src/cl/lsq_v2/types.rs`, with the truth table, overlap,
and panic tests in `tests/lsqv2_foundations.rs`. The MMU
never consumed it. Each data success answer classified by
PBMT alone through `pure::classify_pbmt`, at six sites:
last-page hit, data TLB hit, walk primary, coalesced
waiter, L2 hit primary, and L2 waiter. The identity path
answered with the default cacheable value. A grep of each
`TranslateResult` construction in `src/cl/mmu.rs` confirms
no other data success site stands; the remaining
constructions are faults and instruction responses.
`ITLBResp` carries no `memory_type`, so the instruction
path is untouched. The hardcoded access-permission map
`pma_allows` behind `pma_check_en` is a separate
mechanism and is unchanged.

## Per item

- Table state: `MMUCL` gains `pub pma_regions: PmaTable`,
  default `PmaTable::default_all_cacheable()`. The form
  follows `pma_check_en`: construction-time state, set by
  the testbench, not carried in the step delta. The
  composed core sets nothing, so the default all-cacheable
  table stands there and composed behavior is unchanged.
- Answer sites: the six sites and the identity site now
  call `classify_mem_type(&self.pma_regions, paddr, pbmt)`
  with the physical address each site already holds. The
  identity site passes `pbmt = 0`, the no-PTE form of LSQ
  Block section 5.2. `classify_pbmt` had no other user and
  is deleted, with its now-unused import.
- Construction refusals: `PmaTable::from_slice` refuses an
  empty range (size 0 at a nonzero base) and a range whose
  base plus size overflows the address space. The
  full-space form base 0, size 0 stays legal. Overlap
  stays legal with the last match winning, per Block
  section 2.5. No alignment refusal stands, because the
  spec states no alignment rule.
- Spec: MMU section 3.2 now names the classification home,
  LSQ Block sections 2.5 and 5.2, and the identity form.
- Queue: the PMA classification residue leaves B63 and
  B64. The Svpbmt conflict note stands on B64.
- Census: the section 3.2 row of
  `verification_2026-12-29-mmu-uvm.md` names the directed
  tests and the stopped Svpbmt item.

## Stopped: Svpbmt conflict

MMU spec section 4.8 faults a nonzero page-based memory
type, and the leaf parse faults `PTE_PBMT` today; the
`mmu_uvm` `pbmt_fault` case pins the fault. LSQ Block
section 5.2 assumes Svpbmt NC and IO inputs reach
`classify()`. The two specs disagree. This landing does
not enable Svpbmt. The pbmt value at each classify call
is 0 today, so PBMT precedence over the PMA cacheable bit
is exercised only by the classifier unit tests. Enabling
Svpbmt is a ruling item, stopped here and noted on queue
B64.

## Timing estimate

The classifier is at most 16 range compares in parallel,
a last-match priority select, and the encoding merge. It
merges at the response `memory_type` field only; it does
not gate the physical address, the permission answer, or
the hit decision, and it runs in parallel with the tag
compare on the hit path. Estimate: a 64-bit range compare
at 6 to 8 FO4, the priority select and encode at 4 to 6
FO4, for 10 to 14 FO4 on the `memory_type` output leg,
inside the medium tier. The default table has one region,
and a construction-constant table folds its compares
against constants. A Device answer is the rare case; no
field, datapath, or CAM cost stands behind it. This is an
estimate, not a measurement.

## Judgment calls

- A range ending exactly at the top of the address space
  refuses: base plus size overflows `u64`, and the task
  refusal names overflow with the full-space form as the
  one exception. The full-space form covers that case.
- An empty slice stays legal at construction; classify
  asserts on the unmatched address, the test-defect form
  of Block section 2.5.
- The Svpbmt note stands on the B64 queue row, not a new
  Category A item: the queue totals count parity issues,
  and a new item would restate three total lines for a
  conflict the B64 row already carries as residue history.
  The ruling itself is posed outside this landing.

## Verification

- `tests/mmu_pma.rs`: 8 passed. Device walk answer and
  repeat hit answer classify 7; non-cacheable Memory range
  classifies 2; normal Memory classifies 0; Device range
  boundaries base-4, base, end-4, end classify 0, 7, 7, 0;
  bare identity into Device, non-cacheable, and normal
  ranges classifies 7, 2, 0; the default table classifies
  0 on the walk and identity paths; the two `from_slice`
  refusals panic as named; the legal full-space and
  overlap forms stand.
- Preservation: `mmu` 3, `mmu_b59` 10, `mmu_b60` 11,
  `mmu_b61` 17, `mmu_b62` 16, `mmu_b63` 7, `mmu_b64` 56,
  `mmu_uvm` 16, `itlb` 8, and `lsqv2_foundations` 14, all
  passed.
- Full suite at this base does not compile as one
  command: `neighbour_wiring` (const-generic inference in
  `O3CpuBridgeCL` construction) and
  `phase0_config_contracts` (missing `PHASE_0A_SHELL`
  constants) fail to compile in files outside this diff.
  Each other target compiled. The 133 compiled binaries
  (lib, bin, and 131 test targets) ran in parallel:
  1142 passed, 2 failed, 1 ignored. The failures are
  `isa_decode::decode_differential`, the known baseline
  failure, and `isa_compute::pillar1b_and_pyisa_differential`,
  which passes alone (5 passed, 1 ignored) and is a
  parallel-run flake. `phase4_core_integration_matrix`
  aborts with a stack overflow at the default test-thread
  stack; it constructs no MMU, and it passes 2 of 2 with
  `RUST_MIN_STACK=16777216`. Doc-tests: 0. With the two
  reruns, the suite stands at 1145 passed, the one known
  `decode_differential` failure, and 1 ignored, outside
  the two non-compiling targets. The prior 1041/1 count
  does not reconcile with this base and scope; the count
  above is the measured one.
- Gates: `tools/run_gates.sh` passed; STE100 0 errors
  (136 pre-existing warnings); the record index
  regenerated at 193 records.
- Grep: no `classify_pbmt` stands in `src/` or `tests/`.
  The composed core sets no table, so the default
  all-cacheable classification stands there.

## Addendum 2026-12-30: Svpbmt enabled

The stopped item above is ruled: enable Svpbmt in the MMU
spec, against amending LSQ Block section 5.2. This addendum
lands on the same uncommitted diff. No commit, no push, no
CI.

### Census

The ISA text stands in the Sail model in this repo.
`vmem_types.sail` maps PBMT 00 to PMA, 01 to NC, and 10 to
IO; 11 has no mapping. `vmem_pte.sail` `pte_is_invalid`
faults the reserved value 11 on any entry, faults a nonzero
PBMT on a non-leaf entry with the other extension bits, and
faults a nonzero leaf PBMT while `menvcfg.PBMTE` is clear,
or while `henvcfg.PBMTE` is clear on the virtual-supervisor
stage. `vmem.sail` `translateAddr` folds two stages by
select: a nonzero virtual-supervisor value overrides the
guest value, and a zero virtual-supervisor value takes the
guest value. Fetch takes the leaf value too
(`postlude/fetch.sail`); the instruction response here
carries no `memory_type`, so the value drops on that path.

Restatement sites swept: MMU spec sections 3.2, 4.4, 4.8,
and 4.9; LSQ Block sections 5.1 and 5.2; the queue B64 row;
the verification census row for section 3.2. LSQ Block
section 5.2 already assumed NC and IO inputs and named the
reserved-value fault; its section reference said MMU 4.6
and now says 4.8. The project dictionary carries no PBMT
term. The entry, last-page, L2, and walker state already
held a `pbmt` field from the two-stage fold, and the six
data answer sites plus the identity site already passed it
to `classify_mem_type`; the value was always 0 because the
parse faulted nonzero.

One defect stood behind the fault: the two-stage fold was a
bitwise OR. NC in one stage against IO in the other formed
the reserved value 3, which `classify_mem_type` refuses by
panic. The fold is now the Sail select.

### Per item

- Spec: MMU section 4.8 states Svpbmt: leaf values 0, 1,
  and 2 stand, reserved 3 faults on leaf and pointer
  entries, a nonzero pointer value faults, the filled
  entry holds the value, classification takes it as the
  second input with LSQ Block section 5.2 precedence, and
  a fetch leaf value stands and drops. Section 4.9 states
  the select fold and the skipped-stage zero. Section 3.2
  names the leaf value as the second classification input.
- Code: `pure::sv39_parse_pte` in `src/cl/mmu.rs` faults
  reserved 3 on any entry and a nonzero pointer value, and
  returns leaf 1 and 2; the stage taxonomy at the walk
  site already names guest against page faults, so a guest
  reserved or pointer value answers as a guest page fault
  and a virtual-supervisor value as a page fault, with no
  new code. `combine_and_ad` folds by select. The
  standalone instruction parse in `src/cl/itlb.rs` and the
  testbench reference walker in `src/tb/bare_metal_tb.rs`
  take the same rule, so no second walker disagrees with
  the DUT on a legal entry.
- Queue: the B64 Svpbmt note records the ruling and the
  enable. Census: the section 3.2 row names the Svpbmt
  directed tests in place of the stopped note.

### PBMTE verdict

No PBMTE gate stands. `menvcfg` and `henvcfg` are stored
raw in the CSR file; no field decode reaches the MMU, the
MMU request ports carry no environment-configuration
field, and the MMU spec names no such field. Gating would
add port fields and change the CSR contract, so the enable
is unconditional and the spec states it in section 4.8:
the environment configuration fields gate nothing here.
Software that clears PBMTE and expects a fault on a nonzero
leaf PBMT gets the NC or IO classification instead. That
deviation from the Sail text stands until a PBMTE slice is
ruled; the CSR storage and readback contract is unchanged.

### Judgment calls

- Unconditional enable over a new PBMTE port: above. The
  alternative stopped the landing for a CSR-contract
  ruling; the spec text names the deviation instead.
- The testbench reference walker and the standalone
  instruction parse change with the DUT parse. Neither was
  named in the ruling; both faulted a legal Svpbmt entry,
  and a reference that disagrees with the spec is a defect
  in waiting.
- Coverage bins rename with the behavior: `pbmt_fault`
  leaves, `pbmt_nc_accept`, `pbmt_io_accept`,
  `pbmt_reserved_fault`, and `pbmt_pointer_fault` stand.

### Verification

- `tests/mmu_pma.rs`: 12 passed, 4 new. The matrix stamps
  leaf PBMT 1 and 2 against cacheable Memory, Device, and
  non-cacheable Memory regions and classifies 1, 5, 1 and
  2, 7, 2 on the walk answer; the repeat hit answer keeps
  the leaf value; reserved leaf 3 faults 13 twice with no
  fill; pointer PBMT 1, 2, and 3 fault 13.
- `tests/mmu_uvm.rs`: 16 passed. The reference walk takes
  the Svpbmt rule and predicts `memory_type` under the
  default table; the directed pin flips from fault to
  accept: NC leaf classifies 1, IO leaf classifies 2,
  reserved 3 faults 13 and fills nothing, a stamped root
  pointer faults 13 after a fence, and a fetch NC leaf
  stands. Coverage closure passes with the renamed bins.
- `tests/mmu.rs`: 4 passed. The upper-bit parse test now
  faults every reserved and napot bit on both entry kinds,
  faults a nonzero pointer PBMT, accepts leaf 1 and 2 on
  the data and fetch sides with the value returned, and
  faults reserved 3 on both kinds. A new fold test walks
  the 3 by 3 virtual-supervisor against guest matrix
  through `combine_and_ad` and parks success each time.
- Preservation: `mmu_b59` 10, `mmu_b60` 11, `mmu_b61` 17,
  `mmu_b62` 16, `mmu_b63` 7, `mmu_b64` 56, `itlb` 8, and
  `lsqv2_foundations` 14, all passed.
- Full suite, adjusted form as above (the two
  non-compiling targets excluded, `RUST_MIN_STACK` raised,
  `--no-fail-fast`): 133 binaries, 1150 passed, 1 failed,
  1 ignored. The failure is the known
  `isa_decode::decode_differential`. Against the PMA
  landing count of 1145 passed, the delta is the 5 new
  tests here, 4 in `mmu_pma` and 1 fold test in `mmu`; no
  parallel flake stood this run.
- Gates: `tools/run_gates.sh` passed; STE100 0 errors
  (137 warnings); the record index regenerated at 193
  records.
