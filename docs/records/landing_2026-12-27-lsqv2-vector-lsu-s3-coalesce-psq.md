---
kind: landing
date: 2026-12-27
topic: lsqv2-vector-lsu-cutover
queue-id: VL-05
blocks:
  - LSQv2_LoadUnit
  - LSQv2_StoreUnit
  - LSQv2_PhysicalStoreQueue
  - LSQv2_LSQParentCL
supersedes: []
---

# Landing Record — LSQv2 Vector LSU Slice S3 (`LoadUnitCL` + `StoreUnitCL` + `PhysicalStoreQueueCL` Coalescing, `OPT-6`, & W19b)

## Scope & Spec Sections Implemented

- **Queue item:** `VL-05` (Slice S3 of `docs/plans/2026-12-27-lsqv2-vector-lsu-cutover-plan.md`)
- **Branch:** `feat/lsqv2-vector-lsu-cutover` (on top of S2 `09ab80e`)
- **Operative spec sections:**
  - `LSQv2_LoadUnit_SubBlock_Spec.md` §3.1a (s0a line-membership + bank-conflict cflow coalescing, per-register-byte bank remapping on s3 return beats into `MergeBuffer`).
  - `LSQv2_StoreUnit_SubBlock_Spec.md` §3.1a (vector STA cflow stream, `ZeroPartEvent` vacuous store completion), §3.5 (`VStd` operand scatter into PSQ cflows).
  - `LSQv2_PhysicalStoreQueue_SubBlock_Spec.md` §3.0–§3.2 (`OPT-6` credit release on `is_release_call` and zero-participation `zero_participation_release`, `bank_to_reg` storage, `WD_FORM_VEC_UOP` chain scatter for late vector STD, `is_sta_done` query).
  - `LSQv2_LSQParentCL_SubBlock_Spec.md` §1.2b rows W19/W19b (`set_store_delivery_done` on last cflow + `VStd` present, late vector STD when `is_sta_done`, and zero-participation store completion).

## Sites Changed

- `src/cl/lsq_v2/load_unit.rs`: Added `reg_to_bank` and `bank_to_reg` to `CoalescedCflow` (populated in `coalesce_vec_flows`), carried `vec_reg_to_bank` on `LoadPassLatch`, and remapped `beat_data[bk]` -> `out.vec_beat_data[rb]` in s3 for vector loads.
- `src/cl/lsq_v2/store_unit.rs`: Added `bank_to_reg` on `StaPassLatch`, added `ZeroPartEvent` (`valid, tid, uop_id, vsq_pos, ns_ls_elem`) + `read_zero_part()`, and added `read_vstd_for_uop((tid, vsq_id, uop_idx))`.
- `src/cl/lsq_v2/psq.rs`: Added `bank_to_reg` on `PsqWriteAddrReq`/`PsqEntry`, added `WD_FORM_VEC_UOP` chain scatter for late vector STD, added combinational `is_sta_done((tid, vsq_pos))`, and set `uop_meta[mi].sta_done = true` in `zero_participation_release`.
- `src/cl/lsq_v2/parent.rs`:
  - Bound `c_psq_zero_part` (`zero_participation_release_ref`), `c_psq_is_sta_done`, `c_su_sta_s1`, `c_su_zero_part`, and `c_su_vstd`.
  - Polled `StoreUnitCL::read_zero_part()` to fire PSQ zero-participation credit release, VSQ `set_executed` (`zero_participation = true`), and W19b `set_store_delivery_done`.
  - Polled `StoreUnitCL::read_sta_s1` lanes -> `c_psq_waddr` -> `VStd` bank scatter (`WD_FORM_CFLOW`) -> VSQ `set_executed` on `is_last_cflow` -> W19b `set_store_delivery_done`.
  - Routed late vector `execute_store_data` via `WD_FORM_VEC_UOP` + conditional W19b when `c_psq_is_sta_done` is true.
- `tests/lsqv2_store_vec.rs`: Updated standalone `PsqWriteAddrReq` fixtures with `bank_to_reg: [0; 16]`.
- `tests/lsqv2_integration.rs`: Added `lsqv2_s3_unaligned_vec_load_bank_remap_and_vec_store_opt6_w19b` verifying:
  1. Unaligned `vle32.v` (`base_vaddr = 0x1004`, 16B across banks `4..15` + `0..3`) bank-to-reg remap into `MergeBuffer` `vrf_partial_write`.
  2. `OPT-6` `vse32.v` (`ns_ls_elem = 2`, `ps_ls_elem = 1` -> releases 1 credit, `VStd` bank scatter into PSQ, VSQ executed, W19b `set_store_delivery_done`).
  3. Zero-participation `vl = 0` vector store releasing all `2` credits + VSQ executed + W19b.

## Gate Results (`job-my5ylnyj-6f16`)

- **Configuration:** `nova` branch `feat/lsqv2-vector-lsu-cutover`, `cosim=off`, `cargo test --locked` (debug) + `/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml` (`release`).
- **Tests:** 32/32 PASS across all 6 LSQv2 suites:
  - `tests/lsqv2_foundations.rs`: 14/14 PASS
  - `tests/lsqv2_integration.rs`: 4/4 PASS (including new S3 test)
  - `tests/lsqv2_ledgers.rs`: 5/5 PASS
  - `tests/lsqv2_pipelines.rs`: 3/3 PASS
  - `tests/lsqv2_queues.rs`: 3/3 PASS
  - `tests/lsqv2_store_vec.rs`: 3/3 PASS
- **Ratchet driver:** PASS (`release` profile, 0 errors).
- **Coverage caveat:** S3 verifies vector coalescing, bank remapping, `OPT-6` credit accounting, and W19b inside `LsqV2Subsystem`; live core cutover through `LsqV2CoreBridgeCL` / `IEW` / `Commit` and Sail `--cosim` are covered by S4–S6.
