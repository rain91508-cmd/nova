---
kind: landing
date: 2026-12-31
topic: dcache-prefetch-promotion-fix
queue-id: B3
blocks: [PL2]
supersedes: []
---

# DCache prefetch promotion timeout fix

Baseline: maintenance serialization and stored transaction
phases committed locally on the CHI platform binding commit,
with the neighbour reconciliation diff uncommitted and
preserved. This landing is uncommitted, no push. Block-level
tests only; core-level tests do not run in this landing.

## Defect

pl2_service_uvm was 9/11. The prefetch destination and
promotion scenario timed out waiting for the 0x2600 memory
request, and coverage closure failed on the same wait. The
failure was pre-existing in the pushed stack.

The 0x2500 data-prefetch fill had landed but never
installed. Its reserved victim way held the 0x2200 line
with ICache presence, so installation waited for the
victim withdrawal to clear presence. The withdrawal
acknowledgment latched, but the snoop completion capture
then lost its tag and data grant every cycle: the aged
fill-install claim and the hint capture service claim both
named the same tag subbank ahead of the snoop phase, and
each renewed claim blocked the withdrawal completion its
own progress waited for. Presence never cleared, the fill
never installed, the hint never captured, and the later
0x2600 promotion hint never issued.

## Fix

A snoop slot whose acknowledgments have latched now claims
its completion capture grant at rank 1, in acceptance
order, ahead of aged and rank-3 claims. The claim covers
the tag row and every data sector of the resident way.
The snoop phase peek coalesces with the same-line grant,
so completion, presence clear and slot free happen in
that cycle. A losing slot retries next cycle with its
acknowledgments latched. This covers internal victim and
maintenance withdrawals and external snoops in the same
wait-for-acknowledgment stage. No schedule change applies
to a slot whose acknowledgments have not latched.

## Verification

Block targeted tests, release profile, one invocation,
79/79: pl2_service_uvm 11/11 (both former failures pass),
dcache_snoop_uvm 11/11, dcache_snoop_evict_uvm 11/11,
dcache_struct_pl2sched_uvm 8/8, dcache_struct_aging_uvm
6/6, dcache_block_random_pl2_uvm 3/3, dcache_pl2_sched_uvm
9/9, dcache_chi_wire_uvm 6/6, dcache_speculative_pl2
14/14. Gates pass; see the landing report for the gate
result on the final tree.

## Residue

B3 and PL2-3 stay open. PL2-3 residue is the MMU to PL2
seam acceptance and the I/D prefetcher engine. The
neighbour reconciliation diff is preserved unchanged apart
from the PL2-3 queue clause and the regenerated index.
