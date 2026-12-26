# LSQv2 Implementation Plan (Branch `lsq-v2`)

**ADR:** `docs/adr/ADR-0002-lsqv2-implementation.md`
**Spec set:** `docs/spec/block/LSQv2_*_Spec.md` (15 files) + `docs/spec/block/DTLBProbeCL_SubBlock_Spec.md` + `docs/spec/PROJECT_DICTIONARY.md`

## Settled Decisions (from Grill)

1. **Phased in one branch (`lsq-v2`):** Phase 1 builds and verifies the full 13-component E1–E4 LSQv2 subsystem standalone; Phase 2 cuts `IEW` / `O3Core` / `O3CoreBareMetalTb` / `O3Cpu` over to LSQv2 (scalar + E1–E3) and retires LSQv1.
2. **Module tree:** `src/cl/lsq_v2/` (one file per sub-block spec + `config.rs`, `types.rs`), retiring `lsq_parent.rs`, `lq_core.rs`, `sq_store.rs`, `store_set.rs` in Phase 2.
3. **Ratchet mode:** Plain `#[cl_component]` with `#[derive(ClTrace)]` payloads, `add_named` hierarchy, and full Ratchet rustc-driver enforcement (`compiler/check.sh --manifest-path Cargo.toml`).
4. **Parameterization:** Const-generic queue sizes + `NT` supporting `Minimal`, `Parity`, and `NT = 2` (`VLEN = 128` fixed to `isa_config::VLEN`). `O3Core` / `O3Cpu` defaults to `MinimalLsqV2Config`.
5. **`DTLBProbeCL` ownership:** Upgraded to LSQv2 E2 and instantiated inside `LsqV2Subsystem` (`BareMetalAgentCL` supplies a minimal `hit = false` VA-probe responder).
6. **Phase 2 D-Cache wire:** Upgrade `src/cl/types.rs` D-Cache structs + `L1DCacheCL` (+ `PL2CacheCL` / tests) directly to the E3 `VLENB` + `bank_map` + `excl`/`exok` contract.

## Slice Queue & Status

| Slice | Scope | Blockers | Files | Status |
|---|---|---|---|---|
| **Slice 1** | Foundations (`config`, `types`, `lq_support`) | — | `src/cl/lsq_v2/{config,types,lq_support}.rs`, `tests/lsqv2_foundations.rs` | Implemented, 14/14 green |
| **Slice 2** | Order ledgers & StoreSet (`vlq`, `vsq`, `store_set`) | Slice 1 | `src/cl/lsq_v2/{vlq,vsq,store_set}.rs`, `tests/lsqv2_ledgers.rs` | Implemented, 5/5 green |
| **Slice 3** | Violation & replay queues (`rar`, `raw`, `lrq`) | Slice 1–2 | `src/cl/lsq_v2/{rar,raw,lrq}.rs`, `tests/lsqv2_queues.rs` | Implemented, re-verifying |
| **Slice 4** | Store body & vector gather (`vector_lsq`, `merge_buffer`, `psq`) | Slice 1–3 | `src/cl/lsq_v2/{vector_lsq,merge_buffer,psq}.rs`, `tests/lsqv2_store_vec.rs` | Implemented, re-verifying |
| **Slice 5** | Pipelines & DTLBProbe (`dtlb_probe`, `load_unit`, `store_unit`) | Slice 1–4 | `src/cl/lsq_v2/{dtlb_probe,load_unit,store_unit}.rs`, `tests/lsqv2_pipelines.rs` | Implemented, re-verifying |
| **Slice 6** | Parent + 13-component composer + `TestbenchInjection` harness | Slice 1–5 | `src/cl/lsq_v2/parent.rs`, `tests/lsqv2_integration.rs` | Implemented, re-verifying |
| **Slice 7** | Phase 2 E3 D-Cache upgrade + `CommitCL`/`ROBCL` `rar_flush_after` & squash snapshots | Slice 6 + driver green | `src/cl/{types,l1dcache,pl2_cache,commit,rob}.rs` | Pending |
| **Slice 8** | Phase 2 `IEW` / `O3Core` / `O3CoreBareMetalTb` / `O3Cpu` cutover & LSQv1 retirement | Slice 7 | `src/cl/{iew,o3_core,o3_cpu}.rs`, `src/tb/bare_metal_tb.rs`, remove v1 LSQ files | Pending |
| **Slice 9** | Final verification gate (`cargo test --locked`, Ratchet driver `check.sh`, RV64GC Sail cosim) | Slice 8 | Landing record + final report | Pending |
