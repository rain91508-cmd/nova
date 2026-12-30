---
kind: landing
date: 2026-12-30
topic: dcache-txreq-intake
queue-id: B3
blocks: [PL2CacheCL, SnoopPortCL, ChiWireSinkCL, O3Cpu]
supersedes: []
---

# DCache TXREQ issue and RXRSP/RXDAT transaction intake

Baseline 01394d3. PL2 spec 5.1-5.2, ADR-0006/7/8. No spec
text changed. B3 stays open: DVM flit routing and the PL2
miss/writeback reroute from the legacy memory port remain
residue (below).

## Mechanism

- Wire adapter transaction engine in `pl2_flit.rs`, extending
  `ChiSnoopWire`: `issue_txn` allocates a unique TxnID and
  one of sixteen transaction slots and queues the TXREQ flit
  for the modelled full-line forms (ReadClean/ReadUnique
  allocate, CleanUnique/MakeUnique permission,
  CleanShared/CleanInvalid/MakeInvalid/Evict maintenance,
  WriteCleanFull/WriteBackFull copyback). NC
  ReadNoSnp/WriteNoSnp forms refuse `UnsupportedOp`. A live
  same-line transaction refuses a second issue
  (`DuplicateTxn`, CHI hazard serialization); link-down,
  slot and queue exhaustion are caller backpressure with no
  identity consumed.
- RXRSP intake consumes Comp, CompDBIDResp, DBIDResp,
  DBIDRespOrd, ReadReceipt (ordering only), RespSepData,
  RetryAck and PCrdGrant; RXDAT intake assembles CompData
  and DataSepResp beats by DataID in either order and
  accepts SnpRespDataFwded forwarded fill data owing the
  home Comp. Final permission comes from the returned Resp
  state and dirty transfer (5.1); a state-inconsistent,
  duplicate, unknown-identity, wrong-target/source or
  pre-issue response is refused counted with the live
  transaction retained.
- Exactly-once completion through `pop_completion`: the slot
  and TxnID are retained until the completion pops and any
  CompAck, PCrdReturn or write-data beats have secured TX
  queue storage, so a late or duplicate response cannot
  alias a new owner. Write data is retained in the slot
  until the DBID enables the CopyBackWrData phase to the
  DBID source node; an early CompDBIDResp cannot release
  the payload. RetryAck/PCrdGrant pair in either order with
  matching credit type into one AllowRetry=0 retry; a grant
  held at completion returns as PCrdReturn; a required
  CompAck queues once naming the captured DBID. Pending TX
  obligations pump when queue storage frees.
- Credits per channel stay independent: TXREQ pop consumes
  one Req credit, replenished by LCRDV pulses
  (`grant_tx_req_credit`, no RXREQ channel exists for an
  LCrdReturn flit); TXRSP/TXDAT replenish from LCrdReturn
  flits as before. RXRSP/RXDAT arrivals consume one granted
  credit and return it as an owed pulse once consumed into
  slot state or refused; the slot is the sink secured
  before capacity returns (3.4). Link-down and credit
  overrun consume none. Deactivation and reconfigure refuse
  while snoops, transactions, queued flits or completions
  are live. Platform binding now carries (local node, home
  node, cap).
- Composed CPU: PL2 `perm_upgrade_req` rebinds from the
  auto-grant sink to `SnoopPortCL` (registered intake
  breaking the PL2 once-cycle; sink grant caller moves to
  the ack sink). A Shared-resident write issues CleanUnique
  on TXREQ and holds until the RXRSP Comp grant returns on
  `perm_upgrade_grant_out`; an error completion grants
  Invalid so the write re-requests or misses. The stash
  holds while the link is down or the adapter
  backpressures. A generic issue intake
  (`chi_txn_req_in`) carries the allocate/copyback forms;
  their completion routes the returned state to PL2 on
  `perm_update_out` and retains the assembled fill in the
  port for observation. TXREQ flits and RXRSP/RXDAT credit
  pulses leave on port callers bound to the counting sink
  until a platform binding replaces it.

## Verification

- New `tests/dcache_txreq_uvm.rs` (7 tests): CleanUnique
  grant, downgrade re-request, credits and link gate;
  ReadClean/ReadUnique CompData, RespSepData/DataSepResp
  and SnpRespDataFwded fill assembly with CompAck;
  WriteBackFull/WriteCleanFull DBID data phase including
  early CompDBIDResp payload retention; RetryAck/PCrdGrant
  pairing, retry and PCrdReturn; refusals, sixteen-slot
  table backpressure and channel independence; TXRSP/TXDAT
  storage backpressure pumps; composed CPU CleanUnique
  hold/grant plus generic allocate/copyback completion.
- Targeted: dcache_txreq_uvm 7, dcache_chi_wire_uvm 6,
  dcache_dvm_shared_uvm 6, dcache_snoop_uvm 11 and
  pl2_chi_uvm 17 passed, 0 failed.
- Full `cargo test --no-fail-fast`: 884 passed, 2 failed, 1 ignored across 87 suites; the failures are the pre-existing decode_differential and test_mem_ro_std_routing_and_vec_lsu_pack, unchanged from baseline.
- `tools/run_gates.sh`: record gate, generated lint and STE100 passed (0 errors); records INDEX regenerated.

## Residue and judgment calls

- DVM flit packing and the SnpDVMOpResp form still need a
  profile ruling; DVM flits stay refused counted
  (`dvm_refused`) with the credit returned, unchanged.
  `prefer_unique_grant` presentation, `do_not_go_to_sd`
  suppression and the full link-deactivation handshake
  remain residue, unchanged.
- PL2 demand miss, writeback and NC traffic still ride the
  legacy `PL2MemReq` memory port: rerouting them onto
  TXREQ needs the home-node platform binding and
  mem-id/MSHR correlation for fill installation, and would
  retire the composed RAM binding. The adapter issue forms,
  CompData assembly and returned-state report are in place
  behind that boundary; MSHR-correlated data installation
  is the named residue. NC exact-size transfers likewise
  stay on the memory port (the wire Size field cannot
  express them).
- Sixteen transaction slots bound the adapter (the PL2 MSHR
  pool remains the demand limiter); issue backpressures
  rather than dropping. RXRSP/RXDAT intake processing is
  immediate into slot state, so the granted RX credit is
  overrun detection at the boundary and returns in the same
  step; a blocked completion cannot hold the sole receive
  credit because the slot is the guaranteed sink.
- Per-operation final-state policing is deliberately not
  invented: the adapter records the returned state
  faithfully, checks consistency across completion forms,
  and delivers it; the consumer decides permission (5.1).
  DBID forms may come from a subordinate node and write
  data targets it; Comp/RespSepData/RetryAck/PCrdGrant must
  come from the configured home. WriteCleanFull data beats
  carry retained UniqueClean Resp; the completion Resp
  confirms the final state. A second RetryAck cycle after
  an AllowRetry=0 retry is refused.
- Rare-case cost stays in the slot table, queues and port
  stashes; no new datapath width and no demand-path merge
  point moves. Issue and completion drain are one per cycle
  on dedicated channels, so snoop response bandwidth and
  demand return bandwidth are unchanged.

## Integration note (merged with CleanUnique grant slice)

Merged 2026-12-30 into `nova-dcache-spec` on baseline
01394d3 (origin/main after fetch; no commit/push) with
`landing_2026-12-30-dcache-cleanunique-grant.md`. The
residue statements above naming `prefer_unique_grant`
presentation, `do_not_go_to_sd` suppression and the
auto-grant sink are superseded: `do_not_go_to_sd` is
forwarded `WireSnoopReq -> ExtSnoopReq -> PL2` and
suppressed in the DUT (`sd_suppression_owed` counts a
violation), SnpPreferUnique keeps the legal Shared wire
action with both PL2 actions honored at the seam, and
the composed CPU grants only through this wire path.
Identity wiring: `WireTxnReq`/`WireTxnSlot`/
`WireTxnDone` carry `upgrade_id` (zero for generic
issue, whose completion is a state report, never a
grant); one CleanUnique per accepted `PermUpgradeReq`,
exactly one grant echoing `upgrade_id`, `granted_state`
folded from Resp+PassDirty (SharedClean+PassDirty
grants SharedDirty), RetryAck/PCrd internal, and an
error completion or non-backpressure issue refusal
grants Invalid. Merged verification: targeted
dcache_txreq_uvm 7, dcache_cleanunique_uvm 13,
dcache_chi_wire_uvm 6, dcache_dvm_shared_uvm 6,
dcache_snoop_uvm 11, pl2_chi_uvm 17, dcache_v5_timing
18, all pass; full `cargo test --no-fail-fast`
897 passed / 2 failed / 1 ignored across 88 suites,
the pre-existing `decode_differential` and
`test_mem_ro_std_routing_and_vec_lsu_pack`. Residue
unchanged: DVM flits refused counted pending a profile
ruling; demand miss, writeback and NC traffic still
ride the legacy `PL2MemReq` port (MSHR-correlated fill
installation named); `prefer_unique_grant` wire
decision and the full link-deactivation handshake.
B3 stays open.
