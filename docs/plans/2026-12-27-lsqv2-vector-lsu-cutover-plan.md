# LSQv2 Vector LSU Cutover Plan (Phase 3)

**Parent ADR:** `docs/adr/ADR-0002-lsqv2-implementation.md`
**Prior Landing Records:** `docs/records/landing_2026-12-26-lsqv2-phase1-slices.md`, `docs/records/landing_2026-12-26-lsqv2-phase2-cutover.md`
**S0 Seam Audit:** `docs/records/audit_2026-12-27-lsqv2-vector-lsu-s0-seam-audit.md`
**Operative Spec Set:** `docs/spec/block/LSQv2_VectorLSQ_SubBlock_Spec.md`, `LSQv2_MergeBuffer_SubBlock_Spec.md`, `LSQv2_LoadUnit_SubBlock_Spec.md`, `LSQv2_StoreUnit_SubBlock_Spec.md`, `LSQv2_PhysicalStoreQueue_SubBlock_Spec.md`, `LSQv2_LSQParentCL_SubBlock_Spec.md`, `LSQv2_Block_Spec.md`, `DTLBProbeCL_SubBlock_Spec.md`

## Scope & Goal

Replace the legacy element-by-element vector load/store path in `LsqV2CoreBridgeCL` (`src/cl/lsq_v2/core_adapter.rs`) with the full spec-compliant **LSQv2 Vector LSU** cflow-coalescing pipeline (`VectorLsqCL` + `MergeBufferCL` + `LoadUnitCL` + `StoreUnitCL` + `PhysicalStoreQueueCL` + `DTLBProbeCL` + `L1DCacheCL`), including all correspondence changes in neighboring blocks (`DecodeCL`, `DispatchCL`, `IQCL`, `IEWAdapterCL`, `FUPoolCL`, `CommitCL`), verified end-to-end via Sail lockstep co-simulation (`tests/isa_vectors/vec_lsu.S` and expanded `pyo3-ci` `rand_vec`).

## Integration Branch & Flow Discipline

- **Integration branch:** `feat/lsqv2-vector-lsu-cutover` branched from `main` (`da697c9`).
- **Slice execution (`impl-slice` + `tdd`):** One slice per block or interface seam; independent frontier slices run in parallel worktrees, same-file slices serialize. Each slice builds red → green at spec interfaces with expected values taken from spec text.
- **Verification (`impl-verify`):** Every slice closes only when standalone block tests, Ratchet rustc-driver check (`/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml`), and relevant Sail `--cosim` tests pass; divergences are classified (translation / model / spec) before fixing.
- **Review & Landing (`impl-review` + `spec-land`):** Two-axis review (Standards vs. consolidated spec/ADR) on the integration branch diff before landing; commit and push only on explicit owner word.

## Slice Dependency Graph & Status

| Slice | Scope | Blockers | Primary Files | Status |
|---|---|---|---|---|
| **S0** | Spec & seam audit across `LSQv2_*` and `nova` core blocks | — | `docs/records/audit_2026-12-27-lsqv2-vector-lsu-s0-seam-audit.md` | **Done** |
| **S1** | Decode, Dispatch & IQ seams (`accept_vec_uop`, `{cluster_id, iq_local_id}` echo, `fs_idx` latch, W2 shape tuple `uop_idx/field_idx/chunk_idx/ordered/idx_eew`, Q-16(a) whole-reg/mask override, `nf=0` & `fof` guards) | S0 | `src/cl/{decode,rename,dispatch,mem_iq,int_iq,read_operand,types}.rs` | **Done** (`landing_2026-12-27-lsqv2-vector-lsu-s1-seams.md`) |
| **S2** | `VectorLsqCL` + `MergeBufferCL` wiring (`alloc_slot`, `sib_total`, W2a `vec_exec_context` with chunk-sliced `vma_mask`, vacuous `vl==0` / `vstart==vl` completion) | S0 | `src/cl/lsq_v2/{vector_lsq,merge_buffer,parent}.rs` | **Done** (`landing_2026-12-27-lsqv2-vector-lsu-s2-vec-mb-parent.md`) |
| **S3** | `LoadUnitCL` + `StoreUnitCL` + `PhysicalStoreQueueCL` cflow coalescing (`OPT-6` `ceil(VLENB/64)+1` store credit arm, `nsLsElem - psLsElem` release, PSQ `elem -> cflow` map, W19b `set_store_delivery_done`) | S0 | `src/cl/lsq_v2/{load_unit,store_unit,psq,parent}.rs` | **Done** (`landing_2026-12-27-lsqv2-vector-lsu-s3-coalesce-psq.md`) |
| **S4** | DTLB/MMU vector translation, `fof` fault truncation, `L1DCacheCL` `bank_map` beat drain, and `LsqV2CoreBridgeCL` cutover (retiring legacy element loop) | S1, S2, S3 | `src/cl/lsq_v2/{dtlb_probe,core_adapter}.rs`, `src/cl/{l1dcache,fu_pool}.rs` | **Done** (`landing_2026-12-27-lsqv2-vector-lsu-s4-s6-cutover.md`) |
| **S5** | Range squash `(tid, boundary_rob_idx, include_inst)` across `VectorLsqCL` `iq-idx` latches + `MergeBufferCL` and `MemIQ` kill compensation (`state_kill_rc`) | S2, S3, S4 | `src/cl/commit.rs`, `src/cl/lsq_v2/{parent,core_adapter}.rs` | **Done** (`landing_2026-12-27-lsqv2-vector-lsu-s4-s6-cutover.md`) |
| **S6** | End-to-end Sail `--cosim` (`vec_lsu.S`), `pyo3-ci/scripts/gen_random_elfs.py` RVV LSU expansion in `rand_vec`, two-axis `impl-review`, and final landing record | S4, S5 | `src/tb/sail-cosim.rs`, `pyo3-ci/scripts/gen_random_elfs.py`, `docs/records/landing_*.md` | **Done (nova) / `pyo3-ci` `rand_vec` next** |

## Correspondence Changes Required in Neighboring Blocks

1. **`DecodeCL` (`src/cl/decode.rs`):** Emit `uop_idx`, `field_idx`, `chunk_idx`, `ordered`, and `idx_eew` for vector LSU uops; apply Q-16(a) override (`vl = VLMAX, vstart = 0, mask = all-ones`) for whole-register and mask loads; reject `nf = 0` on segment modes and `fof` on non-unit-stride modes.
2. **`DispatchCL` / `IQCL` (`src/cl/dispatch.rs`, `src/cl/iq.rs`):** Thread `{cluster_id, iq_local_id}` into `accept_vec_uop` (W1) and latch `{entry_id, mb_index, dest_vec_reg}` on the IQ entry; forward sibling-0 `fs_idx` to ROB.
3. **`IEWAdapterCL` / `FUPoolCL` (`src/cl/iew.rs`, `src/cl/fu_pool.rs`):** Preserve shift-FIFO backpressure protection; deliver W2 execute payloads without double-firing `vec_exec_context` (parent W2a owns it).
4. **`CommitCL` / `LsqV2ParentCL` (`src/cl/commit.rs`, `src/cl/lsq_v2/parent.rs`):** Keep instruction-range squash `(tid, boundary_rob_idx, include_inst)` aligned across `VectorLsqCL`, `MergeBufferCL`, and `MemIQ` kill compensation.
5. **`DTLBProbeCL` / `L1DCacheCL` (`src/cl/lsq_v2/dtlb_probe.rs`, `src/cl/l1dcache.rs`):** Translate vector cflows with `xlate_epoch` and drain `bank_map` beats cleanly under partial squashes.

## Verification & Exit Criteria

- All 6 standalone LSQv2 test suites (`lsqv2_{foundations,ledgers,queues,store_vec,pipelines,integration}`) + `iew`, `o3_core`, `o3_cpu`, `commit`, `l1dcache`, `sail-cosim` pass.
- `/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml` passes with 0 errors.
- `tests/isa_vectors/vec_lsu.S` (unit-stride, masked, LMUL=2, strided, indexed unordered/ordered, whole-register, mask, `vl=0`) passes `nova_run --cosim` **Green** (0 mismatches).
- Expanded `rand_vec` (with RVV LSU) passes local and CI Sail `--cosim` **Green**.
- Two-axis `impl-review` findings closed and final `docs/records/landing_*.md` written.
