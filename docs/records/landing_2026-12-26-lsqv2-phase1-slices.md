---
kind: landing
date: 2026-12-26
topic: lsqv2-implementation
queue-id: phase1-slices-1-6
blocks:
  - LSQv2_Block
  - LSQv2_LQSupport
  - LSQv2_VirtualLoadQueue
  - LSQv2_VirtualStoreQueue
  - LSQv2_StoreSetCL
  - LSQv2_LoadQueueRAR
  - LSQv2_LoadQueueRAW
  - LSQv2_LoadQueueReplay
  - LSQv2_PhysicalStoreQueue
  - LSQv2_MergeBuffer
  - LSQv2_VectorLSQ
  - DTLBProbeCL
  - LSQv2_LoadUnit
  - LSQv2_StoreUnit
  - LSQv2_LSQParentCL
  - LSQv2_TestbenchInjection
supersedes: []
---

# Landing Record — LSQv2 Phase 1 (Standalone Subsystem, Slices 1–6)

## Rulings Implemented

Implements ADR-0002 (`docs/adr/ADR-0002-lsqv2-implementation.md`) Phase 1 on branch `lsq-v2`:
- Clean-room 13-component LSQv2 subsystem under `src/cl/lsq_v2/` with plain `#[cl_component]` and `#[derive(ClTrace)]` payloads.
- Full E1–E4 feature set inside LSQv2 (`VLEN = 128` from `isa_config::VLEN`, const-generic queue capacities + `NT` supporting `Minimal`, `Parity`, and `NT = 2`).
- Upgraded `DtlbProbeV2CL` (E2, no epoch, `(is_sq, tlb_hint)` tracking, PMA+PBMT `classify_mem_type`, VIPT VA probe) owned inside `LsqV2Subsystem`.

## Files Added / Modified

- `docs/adr/ADR-0002-lsqv2-implementation.md`
- `docs/plans/2026-12-26-lsqv2-implementation-plan.md`
- `src/cl/mod.rs` (exported `pub mod lsq_v2;`)
- `src/cl/lsq_v2/{mod,config,types,lq_support,vlq,vsq,store_set,rar,raw,lrq,vector_lsq,merge_buffer,psq,dtlb_probe,load_unit,store_unit,parent}.rs`
- `tests/lsqv2_{foundations,ledgers,queues,store_vec,pipelines,integration}.rs`

## Judgment Calls (Strikeable)

1. **`LQSupport` dual form:** `FreeListState` and `CamState` are pure fixed-size structs embedded directly inside `RAR`, `RAW`, `LRQ`, and `PSQ` (avoiding extra cycle hops), with standalone `LqFreeListCL`, `LqPAddrModuleCL`, and `LqMaskModuleCL` wrappers provided for per-block tests and schedule-seed checks.
2. **Parent feedback channels:** Child-to-parent feedback ports (`fb_*`) and external intake ports (`pending_*`) on `LsqV2ParentCL` use `#[pending(vis = bypass)]` so child `up_emit` and external callers sequence deterministically before `LsqV2ParentCL::up_route` with zero Ratchet §5 combinational cycles.
3. **`LoadUnitCL` s1/s3 holds:** `LoadUnitCL` holds `s1_l[lane]` until a matching `translate_result` lands and holds `s3_l[lane]` while an accepted D-Cache PA read awaits `LoadPaResp` (LoadUnit §3.5), preventing multi-cycle external responders from being dropped.

## Gate Status (Landed, Uncommitted)

- **Committed / Pushed:** Not committed, not pushed (awaiting Phase 2 completion and explicit user word).
- **Unit & Integration Tests:** Pending completion of full 6-suite run (`lsqv2_foundations`..`lsqv2_integration`) after `LoadUnitCL` s1/s3 hold fix.
- **Ratchet Rustc Driver (`compiler/check.sh`):** Pending run once all 6 Phase 1 test suites report green.
- **Not yet covered by Phase 1:** `IEW` / `O3Core` / `O3CoreBareMetalTb` / `O3Cpu` cutover, `L1DCacheCL` E3 upgrade, LSQv1 retirement, and RV64GC Sail cosim (tracked in Slices 7–9).
