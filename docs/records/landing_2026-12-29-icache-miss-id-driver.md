---
kind: landing
date: 2026-12-29
topic: spec-migration-frontend
blocks: [ICache]
supersedes: []
---

# ICache miss identity mask compiler gate

The pinned Ratchet driver rejected the dynamic plain-integer shift in
`normalize_mem_resp` on unchanged Nova main (4120066). Express the
mask with explicit `wrapping_shl` and `wrapping_sub`. The width from
`log2_pow2` is at most `usize::BITS - 1`, so neither operation
wraps; width zero yields mask zero. This preserves the B28 interface
width and response data without changing the cache behavior or spec.

Verification on pinned Ratchet ce873fe6, nightly-2026-12-22:

- Release nova_run build passed.
- ICache block tests: 21 passed, including mask boundaries and unchanged
  response fields; Sail co-simulation tests: 5 passed.
- multiply.riscv: standalone and Sail co-simulation both passed in
  bare_metal (29678 cycles, 27478 instructions) and cachehier
  (29959 cycles, 27476 instructions), unchanged from before the fix.
- Ratchet compiler/check.sh passed.
