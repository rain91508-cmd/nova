---
kind: landing
date: 2026-12-31
topic: dcache-composed-geometry
queue-id: B3
blocks: [L1DCache, PL2]
supersedes: []
---

# DCache composed geometry to spec landing

Baseline origin/main at start. Uncommitted, no push.

Composed L1D is 64 sets x 8 ways x 64 B = 32 KiB.
Composed PL2 is 2048 sets x 8 ways x 64 B = 1 MiB, with
128 entries, 8 writeback slots, 16 NC slots, 64 response
slots, and cluster/bank geometry 2/4/256/2/128.
The CHI wire transaction table is 128 slots. TXREQ and
completion queue depths are 64; issue backpressures on
queue space and completions pop in composed service.
Depths of 128 overflowed the test thread stack through
by-value pure copies, so the table, not queue storage,
carries the spec entry count.

Verification: dcache_geometry_uvm 1/1,
dcache_paired_composed_uvm 2/2, dcache_txreq_uvm 8/8
(table-full segment now fills 128 live identities).
B3 stays open for legacy forms, snoop evict_notify,
CHI/platform, identity/order, structural fidelity, and
composed concurrent random.
