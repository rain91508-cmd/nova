---
kind: landing
date: 2026-12-30
topic: lsqv2-deviation-resolution
queue-id: none
blocks: [MemIQCL, IntIQCL, DispatchCL, RenameCL]
supersedes: []
---

# Residual IQ non-spec gate — deleted (ruling C)

Ruling source: human-ruled C, 2026-12-30. Rejected A
(uniform PyMTL3 form: dispatch producer, all-cluster
fanout, commit predicate widened, CSR/FENCE head-only) —
architecture Nova spec never adopted, no IQ spec clause.

## Census and classification

- IQ carriage (deleted): `is_non_speculative` on
  DynInstDecodeRename, RenameInstRecord, InstSnapshot,
  IQDispatchReq; dead `non_spec` on SQCoreInsertReq;
  rename/dispatch copies; IntIQ/MemIQ entry `is_non_spec`,
  `pending_non_spec_release`, `schedule_non_spec` callee,
  select eligibility and oldest-merge terms, commit-side
  release application (incl. DEV-S5d pair-aware MemIQ leg).
- Decode never set the flag (always false), so rename
  `strictly_ordered` was already `is_sc` only and
  `set_can_commit` already nop/barrier only; both now
  state that directly. Behavior preserved by construction.
- LSQ spec mechanism (untouched, verified): Block §6.5 /
  Parent / VSQ `nonSpecInstReady` placeholder release,
  `barrier_processed`, SC verdict, post-commit drain,
  Commit `lsq_non_spec_release` producer and core-adapter
  forwarding. No lsq_v2, commit, or o3_core file changed
  by this slice.

## Verification (release, locked, whss5)

- mem_iq 15, int_iq 4, lsqv2_uvm 52, dispatch 3,
  commit 4, lsqv2_integration 12 (incl. non-spec head
  gate / SC verdict / strictly-ordered load legs),
  o3_core_cachehier_tb 8 — all passed, 0 failed.
- Absence tests: MemIQ ready loads issue in age order
  with no release call; IntIQ CSR entries issue on
  readiness, SRE squash marking preserved.
- `grep -rn is_non_spec|schedule_non_spec src tests` —
  zero. Remaining non_spec sites are LSQ spec mechanism.
- Gates: tools/run_gates.sh (see run output; INDEX
  regenerated).
- Ratchet/UVM framework issue: none observed.
