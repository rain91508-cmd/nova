---
kind: landing
date: 2026-12-29
topic: l1d-pl2-uvm-verification
queue-id: B3
blocks: [L1DCacheCL, PL2CacheCL]
supersedes: []
---

# Nova DCache I1: ordered-store fields and exclusive verdict (F4+F6)

Slice I1 of `docs/plans/2026-12-29-dcache-gap-closure-plan.md`,
closing verification findings F4 and F6 in the legacy structure.
Nothing committed or pushed; the untracked file named `=` is
untouched.

## F4: ordered-store fields and `exok` relay

`L1DPL2StoreReq` (L1DCache spec 1.10) now carries the ordered
store fields `beat_data`, `bank_map`, `use_bank_map` and
`excl` beside the drain form. An ordered transfer
(`line_mask = 0`: NC/IO, exclusive, or maintenance) forwards
the 1.5 store fields unchanged, including a bank-mapped beat
and the exclusive flag; a drain write (`line_mask != 0`)
carries them empty/clear, so the two forms stay disjoint on
the shared port. `L1DPL2StoreResp` (spec 1.11) gains `exok`,
and L1D relays the PL2 verdict into the LSQ store response
(spec 1.7, 3.5) instead of hardcoding `exok = false`; the
load response likewise relays the PL2 `exok` for an
exclusive read. Exclusive stores keep the ordered path and
never absorb into the Sbuffer (spec 3.2).

## F6: monitor verdict from the external endpoint

PL2 no longer derives `exok` from the request flag (PL2 spec
6.3). `excl` is forwarded on the flat memory port
(`PL2MemReq.excl`, the legacy stand-in for the CHI exclusive
form) only for an authorized NC LR/SC from the NC slot; the
system reservation monitor at the memory endpoint returns the
verdict in `PL2MemResp.exok`, PL2 captures it in the NC slot
and relays it unchanged (clear on fault/error) into the
load/store response. A cacheable access performs no monitor
operation, so every cacheable hit and fill response carries
`exok = 0`; an NC exclusive whose endpoint grants nothing
reports unsupported/lost, distinct from a fault. PL2 holds no
reservation state. The composed testbench endpoint
(`src/tb/cachehier_tb.rs`) models the monitor: an exclusive
read registers the reservation and is granted unless faulted,
an exclusive write is performed only on an exact reservation
match, and an overlapping plain write revokes it.

## Residue

- `barrier` and `tid` are not carried on the ordered
  transfer: spec 1.5 names both and 1.10/1.11 inherit them,
  but the legacy keys have no `tid` and `L1DPL2StoreReq`
  has no `barrier` field. Both belong to the paired/LSQ
  slice (I2), not this interface slice.
- Multi-hart monitor identity is not preserved: the flat
  memory port carries no hart/monitor identity, so the
  testbench monitor holds one reservation, matching the one
  outstanding NC LR per hart only for a single hart. Identity
  preservation across the LR/SC pair (PL2 spec 6.3) belongs
  to the CHI slice. Fence order cuts (6.3) remain absent.

## Verification

New directed probe
`spec_ordered_store_must_carry_beat_bankmap_excl_and_relay_exok`
(L1D UVM) checks the NC bank-mapped ordered beat, an
exclusive frag1 beat with `exok = 1` relayed, an exclusive
fault with `exok = 0` relayed, maintenance fields, and the
empty ordered fields on a drain write. The parked F6 probe
`spec_excl_verdict_must_come_from_monitor` (PL2 UVM) now
passes unmodified: an NC exclusive load whose endpoint grants
nothing returns `exok = 0`.

Full suite `cargo test --offline --no-fail-fast` (Ratchet
env sourced): 589 pass / 2 fail / 1 ignored, reconciling
against the 587/3/1 baseline exactly — the F6 probe flips
fail to pass and the new ordered-store probe adds one pass;
no previously passing test regressed. Cache suites:
l1d_uvm 24/24, pl2_uvm 20/20, l1dcache 9/9, pl2_cache 9/9.
Remaining failures are the two pre-existing non-cache
failures, `decode_differential` and
`test_mem_ro_std_routing_and_vec_lsu_pack`. Gates
`tools/run_gates.sh` pass (record gate, generated lint,
STE100 14 files 0 errors) and regenerate
`docs/records/INDEX.md` (112 indexed, 19 topics,
0 unindexed). `git diff --check` passes. B3 stays open;
no item closes.
