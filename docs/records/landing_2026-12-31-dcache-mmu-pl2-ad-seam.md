---
kind: landing
date: 2026-12-31
topic: dcache-mmu-pl2-ad-seam
queue-id: B3
blocks: [MMU, PL2]
supersedes: []
---

# DCache MMU-PL2 A/D seam acceptance test

Baseline: absolute C9 and C10-C11 pin committed locally on
the pushed neighbour reconciliation stack. This landing is
uncommitted, no push. Block-level tests only; core-level
tests do not run in this landing, per the standing steer
while LSQ issues are open on main.

## Seam

`tests/dcache_mmu_pl2_ad_seam_uvm.rs` binds a real MMU
walker to a real PL2 service port pair. Requests and A/D
writes bind directly. Responses return through a registered
relay queue, mirroring the composed bridge: a direct
response bind elaborates a combinational schedule cycle
between the MMU and PL2 once blocks, which is why the
composed CPU registers that direction. A reactive backing
memory serves the PL2 legacy memory port and absorbs
writebacks. No core, LSQ or bridge component is present,
so each A/D compare-and-swap is executed by PL2 and each
response the walker consumes is the PL2 response. This
closes the PL2-3 seam acceptance leg that the MMU-local
fake CAS peer and the PL2-local stimulus each covered only
from one side.

Checked, per PL2 spec 3.6 and MMU spec 3.4 and 4.10:

- Load walk, A clear, delegation set: exactly one A/D
  write naming the leaf address, the observed leaf as the
  expected value, and a new value that changes only A/D
  bits and sets A. PL2 answers success with the walker
  identity echoed. The translation completes.
- Fence, then re-walk: the updated leaf is visible through
  the dirty resident PL2 line, not the stale backing store,
  and no second A/D write issues.
- Store walk, A set and D clear, delegation set: exactly
  one A/D write sets D and keeps A, success echoed.
- Refused A/D: with delegation clear, a load A shortage
  faults with code 13 and a store D shortage faults with
  code 15, and neither issues an A/D write. A load over
  the D-clear leaf succeeds with no write.
- Two concurrent store walks over distinct A/D-clear
  leaves each issue exactly one A/D write and both
  succeed.
- Invariants over all observed traffic: page-table reads
  are 8 bytes, each request has exactly one response with
  identity echoed, A/D writes name aligned leaves, change
  only A/D bits, and only set them.

Scenario pages are spaced eight apart so each leaf
occupies its own PL2 line; a backing-store edit to a
resident line is otherwise invisible to the walker.

## Verification

Block targeted, release: new seam suite 2/2; adjacent
`pl2_service_uvm` 11/11, `dcache_spec_pte_cas_mmu_lane`
6/6, `mmu` 4/4. Gates pass, STE100 0 errors.

## Residue

B3 and PL2-3 stay open: the I/D prefetcher engine remains
platform-sourced. CAS mismatch retry and write-fault legs
remain covered from each side locally (MMU fake peer, PL2
stimulus); no mismatch is injected at the seam because
changing the leaf between the walker read and the PL2
compare needs a second writer racing the same line, which
no composed producer does today.
