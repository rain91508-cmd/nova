---
kind: landing
date: 2026-12-30
topic: dcache-chi-dvm-shared-hint
queue-id: B3
blocks: [PL2CacheCL, SnoopPortCL, DvmParticipantCL, LsqV2ParentCL, TlbiControllerCL, ICacheV2CL, O3Cpu]
supersedes: []
---

# DCache CHI wire, DVM/shared state, and LSQ return hint

Baseline 88a2ddc. Three slices plus their composed
integration: A CHI snoop wire (PL2 spec 5.1-5.3), B
shared-state permission and DVM wiring (PL2 spec
3.4/3.6/5.1/5.3/5.4), C LSQ consumption of the PL2 return
hint (PL2 spec 1.1/4.2/7.2). No spec text changed. B3
stays open: the TXREQ slice and DVM flit routing remain
residue (below).

## Mechanism

- Slice A, wire adapter `ChiSnoopWire` in `pl2_flit.rs`,
  driven by `SnoopPortCL` in the composed CPU: RXSNP flits
  decode into the PL2 external-snoop seam, the completion
  encodes onto TXRSP (`SnpResp`/`SnpRespFwded`) or TXDAT
  (two 32-byte `SnpRespData`/`SnpRespDataFwded` beats, plus
  `SnpRespFwded` to the home when data forwards), and the
  link-credit bank gates both directions. RXSNP capacity
  is granted only for the eight DUT snoop slots; a credit
  returns only after the completion TX flits have secured
  queue storage. TXRSP and TXDAT queues and credit pools
  are separate, so channel independence is structural.
  TX credits replenish from LCrdReturn flits on RXRSP/
  RXDAT; non-LCrdReturn RXRSP/RXDAT and DVM flits are
  refused counted, never silently dropped. Wire identity
  is (source node, transaction id); the adapter allocates
  the DUT snoop identity and retains forward identity
  until encode. The legacy internal snoop seam stays for
  block tests; its completions are logged, not encoded.
  TX flits and credit pulses leave on composed callers
  bound to a counting sink until a platform binding
  replaces it (last bind wins).
- Slice B, shared state: one shared bit per PL2 line
  beside valid/dirty gives the stable I/SC/UC/SD/UD state.
  A snoop final state is retained, the adapter reports a
  returned fill/grant state on `perm_update_req`, and a
  local write (drain, scalar store, CBO.ZERO merge, PTE
  A/D CAS) to a Shared resident holds behind
  `perm_upgrade_req` (the CleanUnique seam) until
  `perm_upgrade_grant` returns Unique; a Shared grant
  re-requests. A load fill installs UniqueClean until the
  adapter reports Shared; a store fill installs
  UniqueDirty. CleanShared discharges dirty responsibility
  to SharedClean; MakeInvalid discards a SharedDirty copy
  without data.
- Slice B, DVM: `ext_dvm_req` parts join in four slots
  with no data tag lookup; dispatch to the selected
  participant (TLBI barrier by thread, ICache flush, BTB
  flush) starts only after both parts arrive, and
  `ext_dvm_resp` waits for the participant completion.
  BTB flush has no ack port, so acceptance completes it;
  Sync needs only both parts.
- Integration, composed participants: `DvmParticipantCL`
  in the composed CPU merges each DVM source with its
  local source (platform TLBI request, Fetch `fence.i`
  flush, BAC serialize BTB flush) as the single calling
  action for the real TLBI barrier, ICache flush and BTB
  flush, and routes each identity-free completion only to
  its originator. TLBI keeps one active plus one queued
  barrier per thread as origin masks, coalescing exactly
  as the controller does; a completion may report to both
  origins when their requests coalesced into one sweep,
  which starts after both. ICache flush keeps a
  four-entry origin-tagged queue with one flush
  outstanding; the ack routes to the originator, so a
  local flush ack never completes a DVM invalidate and
  vice versa. BTB invalidate-all coalesces local and DVM
  requests pending in one cycle. Every adapter intake is
  registered, breaking the once-cycle through
  ICache/MMU/PL2. A DVM thread id outside the composed
  thread count is counted and never forwarded, so the DVM
  slot stays live instead of completing falsely.
  `ext_dvm_resp` is logged in the adapter until DVM flit
  routing gives it a TXRSP encode. Local TLBI barriers now
  enter through the adapter (`local_tlbi_req_in`) instead
  of driving the controller directly; the one composed
  test that drove the controller moved to that entry.
- Slice C, return hint: the LSQ Parent consumes
  `pl2_return_hint` (rebound from the residual sink in the
  composed CPU) and arms a second early wakeup pop for a
  paired load whose L1 status was not on time, firing at
  `expected_edge - PL2_HINT_LEAD` (2) on the common cycle
  counter. The hint is suppressed when late, duplicate,
  keyed to no live paired load, or while an earlier wakeup
  is still live; a slip after the pop NACKs it exactly
  once after grace edges for the echo path. A hint never
  completes the load or releases its identity.

## Verification

New UVM-style suites, coverage sampled from observed
transfers: `dcache_chi_wire_uvm` 6/6 (response/data
encode with CHI-E.b literal opcodes, Resp and DataID;
forward variants; link credits gate both directions;
refusals and link state; TX queue full is all-or-nothing;
composed CPU wire snoop with departure, data, Resp
encoding and credit backpressure), `dcache_dvm_shared_uvm`
6/6 (downgrade to Shared retained and write upgrades;
perm-update SharedClean scalar store and CAS hold;
CleanShared discharges SharedDirty and MakeInvalid
discards; DVM TLBI waits both parts and the real barrier;
DVM ICache/BP/Sync participants; seeded shared-state
scoreboard sweep), `dcache_lsq_hint_uvm` 2/2 (directed
hint wakeup; lead sweep with suppression and slip NACK).
Composed integration test
`test_o3_cpu_composed_dvm_participants` in `o3_cpu` (3/3
with the existing composed tests): DVM TLBI completes
through the real barrier without landing in the local
completion sink, a local barrier completes without a DVM
response, DVM physical ICache invalidate advances the
flush epoch with the ack routed to PL2, DVM BP invalidate
forwards to the BPU, Sync waits for both parts, and
overlapping local plus DVM TLBI on one thread each
complete to their own originator.

Full suite `cargo test --no-fail-fast`: 876 passed, 2
failed, 1 ignored. Both failures are the pre-existing
baseline failures (`decode_differential`,
`test_mem_ro_std_routing_and_vec_lsu_pack`); no new
failure. `tools/run_gates.sh` passes (record gate,
generated lint, STE100). The Ratchet driver check remains
red on 49 errors in code this landing does not touch
(ftq, mmu, itlb, icache, bridge undrained probe, PL2
`patch_consumers`); the flit pack/unpack arithmetic that
slice A made reachable from checked code now spells
wrapping operations, and no driver error names the new
wire, participant or hint code.

## Residue and judgment calls

- Permission-upgrade grant stays on the auto-grant sink in
  the composed CPU. The real CleanUnique is the TXREQ
  issue slice, not a rebind: home-node platform binding,
  TXREQ queue and credit return, transaction identity,
  RetryAck/PCrd handling and RXRSP Comp intake (PL2 spec
  5.2) do not exist yet, and an adapter-side auto-grant
  would only move the fake. The seam, hold and re-request
  behaviour are verified against directed grants.
- DVM flit routing to `ExtDvmReq` is not wired. The
  SnpFlit link profile carries no DVM payload packing
  (operation, part, thread and address have no defined
  field positions) and `ChiRspOp` has no SnpDVMOpResp
  form, so routing needs a profile ruling first; inventing
  the packing inside this landing would silently fix an
  unruled wire format. DVM flits are refused counted
  (`dvm_refused`) with the credit returned. The internal
  DVM seam and composed participants are complete behind
  that boundary.
- TXREQ issue and RXRSP/RXDAT transaction intake remain
  residue; only their LCrdReturn forms are consumed.
  `prefer_unique_grant` is presented false (Shared action,
  always legal); the exclusive-sequence grant decision and
  `do_not_go_to_sd` suppression are counted residue in the
  wire adapter. Link deactivation is refused while busy;
  the full handshake is residue.
- Rare-case cost stays in the slot engines, the adapter
  queues and the hint arm state; no new datapath width.
  Demand return bandwidth is unchanged; snoop, DVM and
  hint traffic ride dedicated one-per-cycle channels, and
  flush serialization in the adapter only delays rare
  maintenance operations.
