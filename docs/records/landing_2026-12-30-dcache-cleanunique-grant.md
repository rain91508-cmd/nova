---
kind: landing
date: 2026-12-30
topic: dcache-cleanunique-grant
queue-id: B3
blocks: [PL2CacheCL, SnoopPortCL]
supersedes: []
---

# DCache CleanUnique grant semantics at the PL2 seam

Baseline 01394d3. PL2 spec 3.5/3.6/3.8, 5.1/5.3/5.4 and
ADR-0007 inclusive RN-F. The auto-grant sink placeholder
no longer defines grant semantics: the PL2 permission
seam now carries an identity-tagged CleanUnique
request/grant handshake the TXREQ wire layer can drive
unchanged. No spec text changed. B3 stays open: TXREQ
issue and RXRSP/RXDAT intake remain the parallel slice.

## Interface defined for the TXREQ integrator

In `src/cl/pl2_cache.rs`:

```rust
pub struct PermUpgradeReq {
    pub line_addr: u64,
    pub resident_state: CohState, // SC or SD at presentation
    pub upgrade_id: u16,          // nonzero, fresh per request
}
pub struct PermUpgradeGrant {
    pub line_addr: u64,
    pub granted_state: CohState,  // final permission, see below
    pub upgrade_id: u16,          // echo of the request
}
```

Ports (names/directions unchanged):
`PL2CacheCL::perm_upgrade_req: Caller<PermUpgradeReq, ()>`
out; callee `perm_upgrade_grant(&mut self,
grant: PermUpgradeGrant)`, ready while no grant is
pending (`vis = bypass`). The full contract is documented
on `PermUpgradeReq`; in short:

- PL2 allocates `upgrade_id`, unique among live requests,
  fresh on every re-request. At most four requests are
  live (`PL2_PERM_UPG_SLOTS = 4`); a fifth held write
  waits inside PL2 with no request presented (backpressure,
  no drop). Same-line held store and held A/D CAS coalesce
  on one request and release store-then-CAS on one grant.
- The adapter issues one CleanUnique per accepted request
  (retained data source; `resident_state` is SC/SD at
  presentation, recheck transaction state at issue) and
  returns exactly one grant per request echoing
  `line_addr`/`upgrade_id`. RetryAck/PCrd stays inside the
  adapter; a retry is not a second request or grant.
- `granted_state` is the final permission from the
  completion Resp plus dirty-transfer indication, never
  the opcode alone: UC/UD Unique grant, SC/SD refused or
  downgraded upgrade, Invalid copy lost to a conflicting
  invalidation. PassDirty folds into the dirty bit.
- A grant may arrive while a snoop is live or after the
  line was invalidated/downgraded/replaced; PL2 rechecks
  the resident copy and never modifies or resurrects a
  lost copy. A grant matching no live presented request
  (duplicate, stale, unsolicited) is ignored and changes
  no state.
- Rebind in composition: `dut.perm_upgrade_req` to the
  adapter request callee; the standalone sink grant caller
  to `PL2AckSinkCL` (one calling action on the PL2 grant
  callee); adapter grant caller to `dut.perm_upgrade_grant`
  (see `bind_pl2_perm_dvm_sink`).

Snoop seam: `ExtSnoopReq` gains `do_not_go_to_sd: bool`
(CHI DoNotGoToSD), forwarded by the wire adapter and
`SnoopPortCL`; `prefer_unique_grant` keeps its meaning
(adapter SnpPreferUnique exclusive-sequence outcome;
false is the always-legal Shared action).

## Mechanism

- Identity: each presented request occupies one of four
  upgrade slots (`PermUpgSlot { valid, line_addr, sent,
  upgrade_id }`); only a grant matching line and identity
  retires it, exactly once. A slot also retires on a
  conflicting final-invalid snoop or a store-fill install
  that reacquires Unique; an unpresented slot clears when
  the write merges or reacquires. A presented slot whose
  write merged through a permission report stays live
  until its owed grant retires it, so capacity is exact.
- Grant transitions: Unique grant clears Shared
  (SC->UC, SD->UD on the released merge); Shared grant
  retains the granted Shared state and the held write
  re-requests next cycle with a fresh identity and the
  updated resident state; Invalid retires the request, the
  held write reacquires as a miss if the copy is gone, and
  retains/re-requests if the copy is still resident. The
  dirty obligation is monotonic across a grant: retained
  dirty is resident-dirty OR granted-dirty, so an SD
  resident granted UC keeps its obligation and an SC
  resident refused SD becomes SD. Grant/update permission
  deltas order before a same-tick merge; snoop final-state
  deltas order after it.
- Snoop ordering (5.4): a snoop orders before an
  unpermissioned held write/CAS. It no longer waits for
  them (no snoop waits for a permission response that may
  depend on that snoop), its data excludes held-store
  bytes, and a merge/CAS step holds while a same-line
  snoop is past its order point, so a downgrade final
  state cannot clear a merge it never saw. PL2 presents no
  CleanUnique request while a same-line snoop is live.
  SnpPreferUnique honors both actions at the seam: Shared
  downgrade retained, Unique invalidate with data.
- DoNotGoToSD suppression in `snoop_decision`: a Shared,
  Clean or PreferUnique-Shared action whose retained state
  would be SD instead retains SC, transfers the dirty
  obligation, and returns data even with RetToSrc=0 and no
  forward (dirty responsibility cannot move without the
  bytes). The wire counter `sd_suppression_owed` now
  counts a DUT final-state violation, expected zero.
- Same-key serialization (3.8): maintenance waits for a
  same-line held store, live upgrade slot or unfinished
  CAS; a victim way under a live upgrade is not reused for
  another key; load/store/CAS reacquisition for a key with
  a presented CleanUnique waits for its grant retirement
  (one acquisition per key). A load waiter that responded
  from fill data no longer retires its MSHR before a
  deferred install, so the install is never lost.
- The standalone service sink remains only as the composed
  boundary placeholder until the TXREQ slice rebinds; it
  echoes the request identity and grants UD for an SD/UD
  resident, else UC. It defines no semantics.

## Verification

- New `tests/dcache_cleanunique_uvm.rs`: 13 tests. Directed
  SC identity/refusal/stale/duplicate exactly-once; SD
  dirty obligation across SC refusal and UC grant; Invalid
  retain/re-request and SD refused grant; snoop before held
  write with held bytes excluded (CleanShared, SnpUnique
  reacquire); CAS+store coalescing on one request,
  exactly-once responses; DoNotGoToSD from UD and SD;
  SnpPreferUnique both actions plus suppression; same-line
  load waits and sees the merge; maintenance serializes;
  victim under live upgrade not reused; four-slot capacity
  backpressure; seeded scoreboard sweep with per-line
  state model and fresh-identity check. Coverage bins are
  sampled from monitor-observed transfers.
- Targeted: dcache_cleanunique_uvm 13/13,
  dcache_dvm_shared_uvm 6/6, dcache_snoop_uvm 11/11,
  pl2_chi_uvm 17/17; pl2_cache, pl2_uvm, pl2_service_uvm,
  dcache_chi_wire_uvm, dcache_speculative_pl2,
  dcache_spec_pte_cas_mmu_lane, dcache_v5_timing all pass
  (84 tests).
- Full suite `cargo test --no-fail-fast`: 890 passed,
  2 failed, 1 ignored. The failures are the pre-existing
  `decode_differential` and
  `test_mem_ro_std_routing_and_vec_lsu_pack` (same pair as
  the 876/2/1 baseline record; +13 new tests here).
- Gates `tools/run_gates.sh`: pass (record INDEX
  regenerated, indexed=159, unindexed=0; generated lint
  PASS; STE100 0 errors).

## Residue and judgment calls

- TXREQ issue, home binding, wire transaction identity,
  RetryAck/PCrd and RXRSP/RXDAT completion intake are the
  parallel integrator slice; the composed CPU still binds
  the standalone sink until it rebinds the seam above.
- `prefer_unique_grant` wire presentation stays false (the
  legal Shared action); the exclusive-sequence decision is
  adapter residue. No prefer-unique fill behavior was
  added: PL2 5.1 specifies ReadClean, ReadUnique and
  CleanUnique only, so there is no fill-side preference to
  honor.
- Link deactivation handshake remains residue, outside
  this seam.
- PermUpdate for an absent line is still dropped: the
  TXREQ/RXDAT intake must join the returned fill state
  before a fill can be modified (load fill installs UC,
  store fill UD, until the adapter reports otherwise).
- Invalid grant with the copy still resident retains the
  copy and re-requests rather than discarding dirty bytes;
  the adapter contract presents Invalid only as the
  completion after a conflicting invalidation.
- Four concurrent upgrade slots: the held store and held
  CAS heads are the main requesters, the rest is overlap
  headroom; beyond capacity, held writes backpressure in
  PL2. No new datapath width.
- B3 stays open. No commit or push in this slice.

## Integration note (merged with TXREQ intake slice)

Merged 2026-12-30 into `nova-dcache-spec` on baseline
01394d3 (origin/main after fetch; no commit/push) with
`landing_2026-12-30-dcache-txreq-intake.md`. The residue
statements above naming TXREQ issue, RXRSP/RXDAT intake
and the composed standalone sink are superseded: the
composed CPU rebinds `perm_upgrade_req` to
`SnoopPortCL` and `perm_upgrade_grant_out` to PL2 (the
sink grant caller moves to the ack sink; the sink
remains standalone-only and echoes identity). The wire
adapter issues one CleanUnique per accepted request,
carries `upgrade_id` through its transaction slot and
completion, and returns exactly one grant echoing it,
with `granted_state` folded from Resp+PassDirty,
RetryAck/PCrd internal, and error as an Invalid grant;
generic `chi_txn_req_in` issue carries no identity and
completes as a `perm_update_out` state report, never a
grant. Merged verification: targeted
dcache_cleanunique_uvm 13, dcache_txreq_uvm 7,
dcache_chi_wire_uvm 6, dcache_dvm_shared_uvm 6,
dcache_snoop_uvm 11, pl2_chi_uvm 17, dcache_v5_timing
18, all pass; full `cargo test --no-fail-fast`
897 passed / 2 failed / 1 ignored across 88 suites,
the pre-existing `decode_differential` and
`test_mem_ro_std_routing_and_vec_lsu_pack`. Residue:
DVM flits refused counted pending a profile ruling;
demand miss, writeback and NC traffic still ride the
legacy `PL2MemReq` port; `prefer_unique_grant` wire
decision, link deactivation, and the PermUpdate
absent-line fill join. B3 stays open.
