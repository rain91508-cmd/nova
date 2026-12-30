---
kind: landing
date: 2026-12-29
topic: lsqv2-scalar-cutover
queue-id: LSQ-plan-s0
branch: feat/lsqv2-scalar-cutover
parent-plan: docs/plans/2026-12-29-lsqv2-scalar-cutover-plan.md
blocks:
  - LSQv2_Block
  - LSQv2_LSQParentCL
  - LSQv2_LoadUnit
  - LSQv2_StoreUnit
  - LSQv2_VirtualLoadQueue
  - LSQv2_VirtualStoreQueue
  - LSQv2_PhysicalStoreQueue
  - LSQv2_LoadQueueRAR
  - LSQv2_LoadQueueRAW
  - LSQv2_LoadQueueReplay
  - LSQv2_StoreSetCL
  - DTLBProbeCL
  - LsqV2CoreBridgeCL
  - MemIQCL
supersedes: []
---

# Landing Record — LSQv2 Scalar Cutover Plan, S0 Seam Audit & Category A Rulings (Phase 4)

## Scope Landed

1. **Dedicated Integration Worktree & Branch:**
   - Created worktree `the cutover worktree` on integration branch `feat/lsqv2-scalar-cutover` from `origin/main` (`94431e0`), keeping `the main checkout`'s local WIP untouched.
2. **Phase 4 Scalar Cutover Plan (`docs/plans/2026-12-29-lsqv2-scalar-cutover-plan.md`):**
   - Defined the 7-slice cutover graph (`S0`–`S7`) plus spec conformance (`LSQ-8`) and deferred IQ transport (`LSQ-9`) slices to retire `LsqV2CoreBridgeCL`'s shadow `self.lq` / `self.sq` arrays (**DEV-03**) and `v2_mb_free` scalar gating (**DEV-05**).
   - Mapped every code-audited gap (`G0-STA-TLB`, `G0-W3/W4`, `G1`–`G8`) and full-subsystem spec bypass (`B-1`–`B-8`) to owning slices and verification gates.
3. **S0 Seam Audit (`docs/records/audit_2026-12-29-lsqv2-scalar-s0-seam-audit.md`):**
   - Audited all 13 `src/cl/lsq_v2/` modules on `94431e0` against `docs/spec/block/LSQv2_*.md` and `DTLBProbeCL_SubBlock_Spec.md`.
   - Identified latent gaps shared by both scalar and vector paths (`G0-STA-TLB`, `G0-W3/W4`, `B-1`, `B-2`, `B-4`, `B-5`, `B-7`) as well as scalar-specific gaps (`G1-STD`, `G2-STA-VSQ`, `G3-NONSPEC`, `G3-AMO`, `G4-ALIGN`, `G5-CBO`, `B-3`, `G7-BRIDGE`).
4. **Owner-Approved Category A Rulings (2026-12-29):**
   - **CA-1 (narrowed):** Unconditional `MemIQ` `fu_real_complete` kill compensation for every in-flight `Lda`/`Amo`/`Sc` squashed *after* entering LSQ (including same-cycle `FUPool -> LSQ` handoff + `ic_squash` races; pre-LSQ squashes are already freed by `FUPoolCL` Q12 fast-path and never reach LSQ). Spec wording alignment queued in `LSQ-8`.
   - **CA-2 (Option a):** Keep the bounded `state_kill_rc` drain queue in `LsqV2CoreBridgeCL` (up to `ISSUE_WIDTH`/cycle, zero `IQCL`/`MemIQCL` interface churn) for Phase 4; defer `mask[IQSize]` (`LSQv2_Block_Spec.md` §2.3/§3.1) to `LSQ-9`.
   - **CA-3:** Adopt misaligned atomic Access Fault codes (`5` for `LR`, `7` for `AMO`/`SC` matching `config/nova_rv64.sail.json` and ACT4 `sail.json`), 4-valued `cmd ∈ {CMD_LD, CMD_ST, CMD_ATOM_W, CMD_CBO_M}` (`CMD_CBO_M = 3`), and `CBO_INVAL` → `CBO_FLUSH` promotion on `PSQ` drain. Spec updates queued in `LSQ-8`.
5. **Todo Queue Seeding (`docs/queue.md`):**
   - Added `## LSQv2 scalar cutover (Phase 4)` with 9 Category B queue items (`LSQ-1` through `LSQ-9`), preserving existing queue ownership for deferred items (`B-6` VIPT VA-probe / speculative early-complete → `L1D-1`/`B63`; `B-8` `tlbi_sync_comp` walk check → `B60`).

## Files Created / Modified

- `docs/plans/2026-12-29-lsqv2-scalar-cutover-plan.md` (created)
- `docs/records/audit_2026-12-29-lsqv2-scalar-s0-seam-audit.md` (created)
- `docs/queue.md` (updated with `LSQ-1`–`LSQ-9`)

## Status

- **Landed on worktree:** `the cutover worktree` (`feat/lsqv2-scalar-cutover`)
- **Committed / Pushed:** Not yet committed or pushed (awaiting explicit owner word per `hw-dev` discipline).
