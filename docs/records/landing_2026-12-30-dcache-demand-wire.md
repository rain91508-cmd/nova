---
kind: landing
date: 2026-12-30
topic: dcache-demand-wire
queue-id: B3
blocks: [PL2CacheCL, SnoopPortCL, ChiSnoopWire, O3Cpu, ChiHomeMemCL]
supersedes: []
---

# DCache demand miss/writeback/NC on the CHI wire

Baseline b99fd46 (TXREQ intake 4537ce0, CHI wire 01394d3).
PL2 spec 3.9, 5.1-5.2, 6.1-6.3. No spec text changed. B3
stays open: DVM flit routing, the prefer_unique_grant wire
decision and link deactivation remain residue (below). This
closes the TXREQ landing residue "demand miss/writeback/NC
still on legacy PL2MemReq, MSHR-correlated fill installation
not done, NC exact-size on legacy".

## Mechanism

- Wire engine (`pl2_flit.rs`): `WireTxnReq`/`WireTxnDone`
  carry the PL2 owner mem-id plus exact size, Order,
  MemAttr and Excl. ReadNoSnp/WriteNoSnpFull/WriteNoSnpPtl
  issue exact-size (6.1): Size from the byte count, device
  attribute only, endpoint Order as selected, exclusive
  form preserved (6.3). Shape validation at issue refuses
  `BadFlit` with no identity consumed (non-power-of-two or
  line-crossing span, WriteNoSnpFull not a full aligned
  line, WriteNoSnpPtl full line, NC attributes beyond
  Device, exclusive on a coherent form). A live same-line
  transaction still serializes (`DuplicateTxn`); RXDAT
  beats outside the exact NC span are refused counted and
  the transaction retained. NC read completion presents
  span-relative data; the write data phase sends only
  touched beats as NonCopyBackWrData with exact byte
  enables. Copyback stays full-line CopyBackWrData with
  Resp I+PassDirty (WriteBackFull) or the retained UC Resp
  (WriteCleanFull).
- PL2 seam (`pl2_cache.rs`): `chi_demand_wire` elaboration
  config selects the issue sink. Standalone `construct()`
  keeps the legacy `PL2MemReq` form for block tests;
  `construct_demand_wire()` routes the three former legacy
  call sites through `chi_txn_req`: demand/service/prefetch
  fill ReadClean, store-merge fill ReadUnique (5.1),
  victim/FLUSH copyback WriteBackFull, retained CLEAN
  WriteCleanFull (retain flag on the WB entry), NC exact
  ReadNoSnp/WriteNoSnpFull/WriteNoSnpPtl with slot Order,
  Device attribute and exclusive flag. Issue arbitration
  (WB priority, 3-way RR) is unchanged; only the sink and
  the request form change, so common-case bandwidth is the
  existing one-issue-per-cycle budget and the 32-byte beat
  return path (bandwidth coherence).
- Completion correlation: `chi_txn_done` echoes the owner
  mem-id; PL2 matches it against the live MSHR/WB/NC slot
  and verifies opcode and address/size before any state
  change. A duplicate, stale or unsolicited completion
  matches no live issued slot and changes nothing, so fill
  installation is exactly-once at PL2 in addition to the
  adapter's exactly-once completion. Final permission comes
  from the returned Resp state and dirty transfer (5.1):
  Shared returns install Shared, dirty returns keep the
  dirty obligation, a store merge always dirties (a
  ReadUnique returning Shared installs SharedDirty so the
  accepted drain bytes are never lost; the next write
  upgrades). A fill error or an Invalid return faults the
  demand with no install (3.9). A faulted retained clean
  restores the dirty obligation on the resident way and
  records the WB async fault; it never certifies a clean
  copy.
- NC partitioning (6.1): a normal-NC span partitions into
  largest aligned power-of-two exact transfers within one
  line and assembles one span-relative result; scattered
  bank-map beats stay exact one-byte transfers. A device
  or exclusive span must be one legal exact transfer, else
  PL2 faults it before issue with no identity consumed and
  no wire traffic. An error mid-partition completes the
  slot with the fault and issues no further chunks (earlier
  normal-NC write chunks may already have side effects,
  inherent to partitioned normal NC). `exok` comes from
  RespErr ExOk on the single exclusive transfer (6.3).
- Port routing (`o3_cpu.rs`): SnoopPortCL gains a
  registered demand intake and one-entry demand/completion
  stashes. Issue priority per cycle is CleanUnique upgrade,
  then PL2 demand, then generic intake (whose identity is
  forced clear, so generic completions stay state-report
  only). Backpressure holds the stash; a non-backpressure
  refusal synthesizes exactly one error completion echoing
  the owner identity, so no MSHR/WB/NC waiter hangs on a
  refused shape. Completions route by identity: owner to
  PL2, upgrade_id to the grant stash, otherwise the
  generic update/fill observation. Issue addresses are
  masked to the profile PA width at the port (the core PA
  form may be sign-extended; owner identity, not address
  form, correlates completion, and PL2 verifies the
  PA-masked address). One stash is the
  rare-case cost: same-line duplicate or link-down demand
  head-of-line blocks later demand issue until it clears,
  with no extra fields, datapath or CAM.
- Composed CPU: PL2 is built demand-wire and bound to the
  port; the CHI wire is the sole external memory
  interface. The legacy port binds the named
  `PL2LegacyMemSinkCL` count sink (must stay zero) only to
  satisfy elaboration and make legacy use observable.
- Platform responders: `src/tb/chi_home.rs` is the reusable
  CHI home memory (config/link drive, CompData fills, DBID
  write phases with byte enables, CleanUnique/maintenance
  Comp, exact NoSnp with the exclusive monitor, credit
  returns on every channel, TX logs, manual peer-drive
  merge for held grants/LCrdReturn/deactivation, error and
  RetryAck injection). Composed harnesses (o3_cpu,
  neighbour_wiring, dcache_spec_b, dcache_snoop_uvm,
  dcache_chi_wire_uvm, dcache_txreq_uvm) bind it instead of
  the legacy RAM; access-class assertions became opcode
  assertions, since access class does not cross CHI
  (fetch/walker/data reads are ReadClean, store-merge fill
  is ReadUnique). The cachehier TB host is now a CHI home
  over its sparse paged memory with the modeled latency,
  FIFO order and exclusive monitor preserved; PMA intent
  comes from the opcode (ReadUnique/write forms
  store-intent, so store-to-ROM still faults as
  store_merge_fill; fetch execute permission is
  MMU-enforced, fetch and data ReadClean being one wire
  form, so the responder no longer faults fetch of an
  unloaded line by class).

## Verification

- New `tests/dcache_demand_wire_uvm.rs` 7/7: wire exact
  NoSnp forms/refusals/out-of-span beat/owner echo; PL2
  demand-wire fill returned-state install and duplicate
  completion ignored; fill DataError and Invalid return
  fault without install; victim WriteBackFull distinct
  identity with merged byte; retained WriteCleanFull
  success and error dirty restoration; NC scalar/store
  exact, 3-byte partition assembly, device exact and
  shape fault before issue, exclusive ExOk pair, NC error;
  composed CPU sole-wire with legacy sink zero. Coverage
  bins sampled from observed transfers, all closed.
- Targeted: dcache_txreq_uvm 7/7, dcache_cleanunique_uvm
  13/13, dcache_chi_wire_uvm 6/6, dcache_snoop_uvm 11/11,
  dcache_dvm_shared_uvm 6/6, pl2_chi_uvm 14/14, pl2_uvm
  18/18, pl2_service_uvm 17/17, dcache_v5_timing 20/20,
  dcache_speculative_pl2 11/11, o3_cpu 3/3,
  neighbour_wiring 3/3, dcache_spec_b 7/7, pl2_cache 9/9.
- Full suite `cargo test --no-fail-fast`: 904 passed /
  2 failed / 1 ignored; failures are the pre-existing
  `decode_differential` and
  `test_mem_ro_std_routing_and_vec_lsu_pack` pair from the
  TXREQ landing baseline (897/2/1; +7 new demand-wire
  tests). Doc gates `tools/run_gates.sh` pass (record
  INDEX regenerated).

## Residue

- DVM flits still refused pending the profile ruling;
  prefer_unique_grant wire decision and link deactivation
  unchanged from the TXREQ landing.
- Endpoint-record wiring for NC order domains (6.2) stays
  as selected by memory type at the PL2 slot; no endpoint
  map is consulted on the wire yet.
- One-entry demand stash head-of-line blocking under
  same-line hazard or link-down (rare case, named above).
- Cachehier fetch-unloaded-line class faulting is gone by
  construction (one ReadClean form); MMU PMA remains the
  fetch execute gate.
- B3 stays open (H21, F-items, DVM flit routing).
