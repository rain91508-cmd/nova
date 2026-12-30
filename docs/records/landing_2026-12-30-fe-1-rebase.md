---
kind: landing
date: 2026-12-30
topic: fe-1-dual-ft
queue-id: FE-1
blocks: [Fetch, FTQ, ICache, MMU]
supersedes: []
---

# FE-1 stack rebase onto origin/main

Branch `fe1-rebased` in worktree `/Local/chenpeng/nova-fe1-rebased`,
rebased onto origin/main `418d069`, no push. Main checkout untouched
(still `4b076f7`, ahead 5 / behind 14, concurrent work intact).
Pre-rebase snapshot ref: `fe1-pre-rebase-snapshot` = `4b076f7`.

Stack: `0d66418` spec, `22c7e30` slice 1, `9e527e0` slice 2,
`70bb31f` slice 3, `0fad552` ICache UVM F1-F6.

Conflict resolutions, both sides survive:

- Spec (591b8a7 vs 83e865d FE-2..FE-5): origin `earlyFTQ` /
  `pairEnable` / `dualFetch` / `fetchFTWidth` retained;
  `fetchFTWidth` defined equal to `maxFetchReqPerCycle`, `dualFetch`
  true selects the dual-request form. FTQ pair-entry mechanism is
  normative; early/provisional text retained as early-mode form.
  Semantic reconciliation confirmed by the user 2026-12-30:
  FE-1 mechanism stands, FE-2..FE-5 parameters retained.
  ICache section 4.8a rewritten to the ruled form (no same-page
  or bit-5 gate, NumBanks parameter default 4, dual ITLB,
  walker single, shared fault younger own-vaddr, single miss
  allocation, ring credit, per-lane response ready). MMU
  section 3.3 tail reconciled (two translations per cycle in
  the dual-request form). Frontend section 2 states earlyFTQ,
  pairEnable, and dualFetch as independent enables, and
  provisional entry vs pair entry as orthogonal forms.
- Slice 1: import unions; auto-merge duplicate `st_async_faults`
  field removed.
- Slice 2: origin prefetch-push install adapted to banked halves
  (adjacent bank pair, duplicated tag, per-set replacement);
  `pf_install` carries line address. Request normalize/assert
  already per lane.
- Slice 3: MMU generics renamed/expanded by B59-B64 stack; `LANES`
  trailing after `NT`. Dual ITLB survives: `itlb_req2` with lane-0
  protocol asserts and fence/TLBI generation stamps,
  `pending_ireq2` tuple parity, I-side intake processes up to
  `LANES` sources in age order (hold, lane 0, lane 1) with the
  single hold slot, walker grant keeps one instruction walk in
  the dual form, response pop count 2. Test harness updated to
  new generic order, `mmu_tlbi_sweep_done` bound, PTE answers by
  address (walk cache skips levels), fence wait lengthened.
- UVM commit: import union in `o3_cpu.rs`.
- INDEX regenerated at each step (149 indexed, 27 topics).

Verification: targeted suites 113 passed / 0 failed (icache_uvm 35,
fe1_slice1 9, fe1_slice2 13, fe1_slice3 9, icache_v2 20, fetch 13,
frontend 1, frontend_l2 2, itlb 8, mmu 3). Full cargo test:
829 passed / 0 failed / 1 ignored, skipping two pre-existing
failures (isa_decode decode_differential, read_operand routing).
Gates pass: record gate,
generated lint, STE100 0 errors / 148 warnings. One pre-existing
dead-code warning (`begin_seq`).
