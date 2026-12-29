---
kind: landing
date: 2026-12-29
topic: l1d-pl2-uvm-verification
queue-id: B3
blocks: [PL2CacheCL]
supersedes: []
---

# Nova PL2 default capacity to spec 1 MiB

Ruling source: human-ruled option (a), PL2 default follows
the spec, for configuration finding 5 from the V1-V3
verification record. Nothing committed or pushed; the
untracked file named `=` is untouched.

## Change

`PL2CacheCL` default `NUM_SETS` rises from 1024 to 2048
(`src/cl/pl2_cache.rs`). With the default 8 ways and 64 B
lines the type default capacity is 2048 x 8 x 64 B = 1 MiB,
the spec 7.1 default (`NumSets = Capacity / (W x B) = 2048`).
No other default changes. Composed instances keep their
explicit smaller generics; composed geometry remains a
separate configuration-parity item.

## Verification

The geometry smoke in `tests/pl2_uvm.rs` now pins the type
default directly: 2048 sets, 8 ways, 11 index bits, then
smokes the default instance (miss fill, hit, dirty flush
writeback payload, exactly one ack) beside the explicit
spec-resource shape. Results: `default_geometry_smoke`
pass, pl2_cache 9/9, pl2_uvm 19/20 with the parked
exclusive-verdict probe (F6) as the sole failure. Full
suite 587 pass / 3 fail / 1 ignored, unchanged from the
configuration-fixes baseline; remaining failures are F6
and two pre-existing non-cache failures. B3 stays open.
