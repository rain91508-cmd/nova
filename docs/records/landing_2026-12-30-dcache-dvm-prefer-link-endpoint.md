---
kind: landing
date: 2026-12-30
topic: dcache-dvm-prefer-link-endpoint
queue-id: B3
blocks: [PL2CacheCL, SnoopPortCL, ChiSnoopWire, O3Cpu]
supersedes: []
---

# DCache residue integration: DVM flit, PreferUnique, link deactivation, NC endpoint map

Baseline eadaf3a (FO4 stage splits). The four named adapter
residues from the demand-wire and FO4 records land together:
DVM flit routing, the `prefer_unique_grant` wire decision,
link deactivation, and NC endpoint-map wiring. B3 stays
open for the residue named at the end; no item closes.

## Mechanism

- DVM flit (PL2 spec 5.3, `pl2_flit.rs`/`o3_cpu.rs`): RXSNP
  DVM parts decode under the in-profile payload packing
  (address plus `fwd_txn`-carried op/part/tid6), join by
  (src_node, txn_id) in four wire identities allocated from
  the shared snoop identity space, and refuse counted on
  duplicate part, mismatched second part, slot exhaustion
  or malformed packing, credit returned and any live
  identity retained. `SnoopPortCL` queues decoded parts and
  forwards one per cycle to the PL2 `ext_dvm_req` seam
  while its intake is ready, never dropped; the PL2
  `ext_dvm_resp` completion encodes back as one TXRSP
  SnpResp Resp=I (CHI has no SnpDVMOpResp opcode),
  queue-full retains the identity for retry, and a copy
  forwards to the participant count/last log.
- PreferUnique (5.3): SnpPreferUnique, including the Fwd
  variant, presents `prefer_unique_grant` true on the seam.
  PL2 makes the final Shared/Unique choice at its decision
  point: L1 presence or held-write/permission-upgrade
  activity for the line gates it to the Shared action,
  protecting active local use; otherwise the Unique action
  is taken. Wire and PL2 counters record the final action
  form. Grant false still forces Shared, always legal.
- Link deactivation (5.1/6.4): `LinkState` Down/Active/
  Deactivating in the adapter. `activate` returns `Result`
  and succeeds only from Down, restoring credit pools;
  a deactivate request in Active enters Deactivating, new
  issue holds in the port stash as backpressure, new RXSNP
  (snoop or DVM part) refuses counted `LinkDeactivating`
  with its arrival credit returned, and accepted work
  drains per channel -- live snoop, DVM and transaction
  identities, queued TX/done work and owed credit returns
  all gate the transition to Down, which counts the one
  completed deactivation. Down deactivate is idempotent;
  Deactivating deactivate and non-Down activate refuse
  `LinkBusy` counted. `SnoopPortCL` observes state on
  `state_link_state` / `state_link_deactivations_completed`
  and emits each change on `link_state_out`. Warm-shutdown
  ordering versus PL2 dirty clean/withdraw stays the
  platform/PL2 maintenance sequence; the handshake
  guarantees only no new offers plus drain and does not
  fake a PL2 flush. Held stashes issue after re-activation
  unless the platform withdraws them.
- NC endpoint map (1.5/6.1-6.3): `EndpointMap` is wired
  into PL2 NC acceptance. A mapped span takes the range
  order domain, home node, width cap and forced-order
  flag; an unmapped span keeps the exact fallback seam.
  Unsupported target/shape faults in the slot before any
  issue, exactly once. Mapped NC issue carries the home
  node on `WireTxnReq` (`tgt_node`/`tgt_valid`) into the
  TXREQ target/return node, and completions are accepted
  only from that node. The configure seam
  (`SnoopPortCL::endpoint_cfg_in` to PL2) installs a range
  only while no NC slot/record/intake is live, refused
  counted otherwise; it is PL2-side state, independent of
  link state, and creates no wire traffic.

## Integration decisions

- `WireError` codes: DVM `DuplicateDvm`/`NoDvmSlot`/
  `UnknownDvmResp` keep 22-24; link `LinkDeactivating`
  renumbers from 22 to 25. No test asserted the old code.
- Deactivation drain includes live DVM identities (the
  link slice predated them): a DVM accepted before the
  request completes and departs through Deactivating, and
  the link reaches Down only after it; a new DVM part in
  Deactivating refuses like any new RXSNP. Covered in
  `dcache_dvm_flit_uvm`.
- PreferUnique counters increment at completion encode,
  so an accepted PreferUnique draining through
  Deactivating still counts its final action; no new
  PreferUnique is accepted while deactivating.
- `activate()` returning `Result` is taken by every
  caller (unwrap in tests, counted refusal in the port).

## Verification

- New suites: `dcache_dvm_flit_uvm` 5/5,
  `dcache_prefer_unique_uvm` 6/6,
  `dcache_link_deact_uvm` 7/7,
  `dcache_nc_endpoint_uvm` 12/12 (30 new tests).
- Targeted suites green: `dcache_chi_wire_uvm` 6/6,
  `dcache_txreq_uvm` 7/7, `dcache_demand_wire_uvm` 7/7,
  `dcache_dvm_shared_uvm` 6/6, `dcache_cleanunique_uvm`
  13/13, `dcache_snoop_uvm` 11/11, `pl2_chi_uvm` 17/17,
  `pl2_uvm` 20/20, `neighbour_wiring` 3/3, `o3_cpu` 3/3,
  `dcache_v5_timing` 18/18.
- Full suite 970 pass / 2 fail / 1 ignored (baseline
  940/2/1 plus the 30 new tests); the failures are the
  pre-existing `decode_differential` and
  `test_mem_ro_std_routing_and_vec_lsu_pack`, outside
  this diff.
- Gates pass (record gate, generated lint, STE100).

B3 stays open. Residue now only: `PermUpdate` for an
absent line is ignored (the fill install carries its own
state; no absent-line join), warm-shutdown ordering
versus PL2 dirty clean/withdraw (platform/PL2 maintenance
sequence), hart/order position for uncached order (I6;
accept sequence is the PL2-local proxy, the LSQ seam must
supply the comparable position, order-cut completion
stays sunk), and the pl2_chi data-side residue
(sector-RAM datapath, waiter merging, reserved-way
generations, copyback/refill data buffers), plus the
older B3 H21/F-items.
