---
kind: landing
date: 2026-12-31
topic: mmu-tlb-audit
queue-id: B64
blocks: [MMU, ITLB, ICache, Fetch, LSQv2]
supersedes: []
---

# MMU PBMTE gating landing

Branch `mmu-s1-b62`, reset to `origin/main` `83c3e49`
(PMA and Svpbmt enable `e6cc5bc` stands below it). This
landing is uncommitted. No push and no CI ran; targeted
tests only, the full suite stands with CI. It closes the
PBMTE residue named in the addendum of
`landing_2026-12-30-mmu-pma-classification.md`: Svpbmt
stood enabled with no enable-bit gate. Spec sections:
MMU 3.1, 4.8, 4.9, and 4.15; ICache and Fetch request
tables.

## Census

- Storage: `menvcfg` (0x30A) and `henvcfg` (0x60A) stand
  as raw `u64` slots in the CSR file, reset 0, read back
  raw, written raw on the CSR write port. PBMTE is bit 62
  of each register. No field decode reached the MMU; the
  presentation context carried roots and delegation bits
  only.
- Writability defect: the Sail configuration named
  Svpbmt unsupported, so the generated enables carried
  `svpbmt: false` and the CSR legalization path forced
  menvcfg.PBMTE clear on every software write. A gate on
  that bit alone would fault each nonzero leaf value in
  composition with no software remedy. The configuration
  now names Svpbmt supported and the generated enables
  carry `svpbmt: true` in both extension sets; no other
  generated line moves. The henvcfg write path stays raw,
  so its bit can stand while the machine bit is clear;
  the stage rule below makes that state inert, matching
  the Sail `read_henvcfg` conjunction in effect. Raw
  henvcfg readback is a pre-existing contract, unchanged.
- Carriage found: one presentation context already rides
  each request. The CSR file presents it per thread
  (`read_vm_context`); the load-store adapter copies it
  onto the data request, Fetch copies it onto the ICache
  request, and ICache copies it onto the instruction
  request. The delegation bits ride exactly this path.
  No second snapshot path exists, and none was added.
- Regime: the walker stage names the regime. Stage 0 is
  the first stage (HS, U, and S requests, and the
  standalone form), stage 1 is the virtual-supervisor
  stage, and stage 2 is the guest stage, implicit guest
  translations included.
- Sail golden, in this repo: `vmem_pte.sail`
  `pte_is_invalid` faults a nonzero PBMT while
  `menvcfg[PBMTE]` is clear, or while
  `read_henvcfg()[PBMTE]` is clear on the
  virtual-supervisor stage; `read_henvcfg` presents the
  conjunction of the two stored bits. The
  virtual-supervisor stage therefore takes both bits,
  not the hypervisor bit alone. Reserved value 3 and a
  nonzero pointer value fault in each gate state. Fetch
  translates through the same parse
  (`postlude/fetch.sail`), so the gate stands on fetch.
- Hit under a later clear: the Sail TLB hit path
  re-runs `pte_is_invalid` on the held entry, with a
  comment naming exactly this class (an enable bit
  changed at runtime with no fence). A held nonzero
  value under a clear gate faults; no software fence is
  necessary. The entry itself stands.

## Per item

- Context: `menvcfg_pbmt` and `henvcfg_pbmt` bools join
  the presentation context and each request form on the
  carriage path: the CSR context, the data request, the
  fetch and flush requests, the instruction request, and
  the direct-lane context. The CSR file presents the raw
  bit 62 of each register. Fetch folds both bits into
  its context signature, and the ICache same-context
  compare and the MMU miss-coalescing keys name both
  bits, so no shared or joined translation crosses a
  gate change.
- Defaults: the request empty forms set both bits. That
  is the testbench harness default, stated here: a
  harness that does not name the gate keeps Svpbmt leaf
  values standing, and each pre-existing directed case
  keeps its meaning. Composed producers overwrite both
  fields from CSR state on each presentation, and the
  CSR reset value is clear. Composed behavior therefore
  changes by design: a nonzero leaf PBMT faults until
  software sets menvcfg.PBMTE, and the
  virtual-supervisor stage faults until both bits stand.
  That is the ISA contract the unconditional enable
  deviated from.
- Walker: the parse takes the stage enable. First and
  guest stages take the machine bit; the
  virtual-supervisor stage takes both bits. A nonzero
  leaf value faults in the stage taxonomy that already
  stood, so a virtual-supervisor refusal answers as a
  page fault and a guest refusal as a guest page fault,
  tail fields per section 4.11. An implicit guest
  translation takes the machine bit. The accessed and
  dirty re-read checks the gate on the new leaf value
  before a second swap.
- Hit path: a matching entry whose held value the
  presented gate may refuse is a miss, at the last-page
  entry, both L1 arrays, both L2 probe sides, and the
  L2 guest-row consult. The walk then re-checks each
  stage leaf and faults in the refusing stage taxonomy,
  or answers where only the guest leaf holds a nonzero
  value and the machine bit stands. The fault answers
  with `l1_hit` clear, as a walk fault. The entry stands
  through the fault; a later set gate hits it with no
  fence.
- Standalone instruction form: the entry now holds the
  leaf PBMT value, the parse takes the machine bit, and
  a hit under a clear presented enable is a miss whose
  walk faults. The response still carries no memory
  type; the value drops on the answer.
- Reference forms: the bare-metal testbench walker and
  the UVM reference walk take the machine bit, so no
  reference disagrees with the DUT on a gated entry.
- Spec: MMU section 3.1 names both context fields;
  section 4.8 replaces the unconditional-enable text
  with the gate, the stage rule, the hit rule, and the
  fetch rule; section 4.9 names each stage gate;
  section 4.15 names the standalone gate. The ICache and
  Fetch request tables name both fields. Restatement
  sites swept: the MMU, ICache, and Fetch specs, the
  queue B64 row, and the verification census row for
  section 3.2. No other spec text named the
  unconditional enable.

## Judgment calls

- Refused hit as a miss over a source-stage bit in each
  entry: the combined entry holds the folded value and
  names no source stage. A direct hit fault would need
  one more bit in each L1 entry, each L2 row, and the
  last-page entry to fault a guest value under a clear
  hypervisor bit correctly, and to name the taxonomy.
  The gate change is the rare case; the re-walk pays
  table reads there and no entry field stands for it.
  The observable contract matches the Sail re-check:
  fault code, entry survival, and no fence necessary.
  Only fault latency and `l1_hit` name the walk.
- Raw bits on the context over a pre-conjoined
  hypervisor bit: the stage rule stands in one place in
  the MMU, the CSR presentation stays a raw bit copy
  like the delegation bits beside it, and a testbench
  can present each bit alone to pin the conjunction.
- Configuration flip over a legalization bypass: Svpbmt
  stands enabled by ruling, so the Sail configuration
  names it supported and the generated enables follow.
  No hand-written mask preserves the bit around the
  legalizer.
- Testbench defaults set, composed reset clear: above.
  The direct-lane context default stays clear, as a
  composed bridge supplies that context.

## Verification

Targeted tests only; no full suite.

- `tests/mmu_pma.rs`: 16 passed, 4 new. The first-stage
  matrix crosses leaf PBMT 0 to 3 with the machine bit
  set and clear, and pins the hypervisor bit as no
  first-stage gate; pointer values fault gate-clear; a
  hit under a later clear faults 13 from the walk and
  the entry hits again gate-set; fetch leaf and hit
  fault 12 gate-clear and stand gate-set.
- `tests/mmu_b59.rs`: 15 passed, 5 new. The
  virtual-supervisor matrix faults 13 with either bit
  clear; the guest matrix stands with the hypervisor
  bit clear and faults 21 with the machine bit clear;
  reserved 3 faults in stage taxonomy gate-clear; the
  combined hit under a clear hypervisor bit re-walks
  and stands for a guest source and faults 13 for a
  virtual-supervisor source; a clear machine bit faults
  21 and 13 in the two source cases.
- `tests/mmu_uvm.rs`: 16 passed. The reference walk
  takes the gate; a directed case faults the filled NC
  page under a clear machine bit, with a new
  `pbmt_gate_fault` coverage bin.
- `tests/itlb.rs`: 9 passed, 1 new: standalone fetch
  leaf and hit under the gate, entry survival proven by
  read counts.
- `tests/mmu.rs`: 4 passed. The parse test names the
  gate: leaf 1 and 2 fault gate-clear on both sides,
  value 0 stands, reserved 3 and pointer values fault.
- `tests/csr_file.rs`: 58 passed, 1 new: reset presents
  both bits clear, bit-62 writes present set, readback
  and clearing stand.
- Preservation: `mmu_b60` 11, `mmu_b61` 17, `mmu_b62`
  16, `mmu_b63` 7, `mmu_b64` 56, `fetch` 13,
  `icache_v2` 21, `icache_uvm` 35, `lsqv2_uvm` 59,
  `frontend` 1, `dcache_spec_pte_cas_mmu_lane` 6, and
  `dcache_dvm_shared_uvm` 6, all passed. The last two
  neighbour suites and `icache_uvm` gained the new
  fields in their request literals and expected-value
  form; no expectation moved.
- Gates: `tools/run_gates.sh` passed. Records indexed
  201, topics 50, unindexed 0; generated lint passed;
  STE100 18 files, 0 errors, 140 warnings.
