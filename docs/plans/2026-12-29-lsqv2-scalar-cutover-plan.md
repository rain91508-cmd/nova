# LSQv2 Scalar Load/Store Cutover Plan (Phase 4)

**Parent ADR:** `docs/adr/ADR-0002-lsqv2-implementation.md`
**Related ADRs:** `docs/adr/ADR-0005-l1d-paired-load.md` (neighbor seam note), `docs/records/deviations_2026-12-27-lsqv2-vector-lsu-cutover.md` (retires **DEV-03** and **DEV-05**)
**Prior Landing Records:**
- `docs/records/landing_2026-12-26-lsqv2-phase1-slices.md`
- `docs/records/landing_2026-12-26-lsqv2-phase2-cutover.md`
- `docs/records/landing_2026-12-27-lsqv2-vector-lsu-s4-s6-cutover.md`
**Operative Spec Set:** `docs/spec/block/LSQv2_Block_Spec.md`, `LSQv2_LSQParentCL_SubBlock_Spec.md`, `LSQv2_LoadUnit_SubBlock_Spec.md`, `LSQv2_StoreUnit_SubBlock_Spec.md`, `LSQv2_VirtualLoadQueue_SubBlock_Spec.md`, `LSQv2_VirtualStoreQueue_SubBlock_Spec.md`, `LSQv2_PhysicalStoreQueue_SubBlock_Spec.md`, `LSQv2_LoadQueueRAR_SubBlock_Spec.md`, `LSQv2_LoadQueueRAW_SubBlock_Spec.md`, `LSQv2_LoadQueueReplay_SubBlock_Spec.md`, `LSQv2_StoreSetCL_SubBlock_Spec.md`, `DTLBProbeCL_SubBlock_Spec.md`

---

## 1. Scope & Goal

Retire the interim scalar `self.lq` / `self.sq` shadow arrays in `LsqV2CoreBridgeCL` (`src/cl/lsq_v2/core_adapter.rs`, **DEV-03**) so **all** scalar memory operations (loads, stores, split-line/split-page accesses, `LR`/`SC`, `AMO`, `FENCE`/barriers, `Zicboz` `cbo.zero`, `Zicbom` `cbo.{clean,flush,inval}`, and NC/MMIO) execute through the unified 13-component `LsqV2Subsystem` alongside vector loads/stores, with:

- Live `PSQ::forward_query` store-to-load forwarding (STLF) across scalar↔scalar and scalar↔vector, retiring the DEV-03 conservative drain gate.
- Live `StoreSetV2CL` + `LoadQueueRAW` + `LoadQueueRAR` + `LoadQueueReplay` speculation, violation signaling, and replay.
- Exact `MemIQ` kill compensation (ADR-0033 §9) and `sail.json` architectural parity (2,986/2,986 ACT4, `riscv-tests`, benchmarks, and random suites under `--cosim`).

### Approved Category A Rulings (2026-12-29)
- **CA-1:** Unconditional `MemIQ` kill compensation for every in-flight `Lda`/`Amo`/`Sc` squashed *after* entering LSQ (including same-cycle `FUPool -> LSQ` handoff + `ic_squash` races; pre-LSQ squashes are handled by `FUPoolCL` Q12); queue spec wording update in `docs/queue.md`.
- **CA-2 (Option a):** Keep the bounded `state_kill_rc` drain queue in `LsqV2CoreBridgeCL` (up to `ISSUE_WIDTH`/cycle, no `IQCL`/`MemIQCL` interface churn) for Phase 4; defer `mask[IQSize]` to a dedicated `IQCL` slice.
- **CA-3:** Adopt misaligned atomic Access Fault codes (`5` for LR, `7` for AMO/SC), 4-valued `cmd` (`CMD_CBO_M = 3`), and `CBO_INVAL` → `CBO_FLUSH` promotion in `lsq_v2/`; queue spec updates in `docs/queue.md`.

### Non-Goals / Boundary with Open Queue Items
- **No `DTLBProbeV2CL` retirement here** (owned by `docs/queue.md` **B63**). Keep `CMD_CBO_M` as a clean 4-valued `cmd` on `DtlbTranslateReq` so B63's direct DTLB wiring inherits it cleanly.
- **No L1D paired-load, VIPT VA-probe early-complete (`B-6`), or PL2 timing refactor here** (owned by **L1D-1** / **PL2-1** / **B63**), and **no external TLBI sync (`B-8`)** (owned by **B60**).
- **No silent spec conformation:** Any spec contradiction (notably the Phase-2 kill-compensation items in `landing_2026-12-26-lsqv2-phase2-cutover.md`) is surfaced as a Category A grill / queue item rather than silently diverged.

---

## 2. Integration Branch & `hw-dev` Flow Discipline

- **Integration branch / worktree:** `feat/lsqv2-scalar-cutover` in `the cutover worktree` (branched from `origin/main` `94431e0`).
- **Slice execution (`impl-slice` + `tdd`):**
  - One slice = one block or one interface seam; independent frontier slices run in parallel worktrees, same-file slices serialize.
  - Every slice writes seam tests **first** (`tdd`), with expected values derived from the consolidated spec text or upstream Sail (`sail-riscv-0.16`), never recomputed from the implementation.
  - No merge to `main` slice by slice; all slices land on `feat/lsqv2-scalar-cutover` with gates green.
- **Hardware pricing (`hw-design-guidelines`):**
  - Rare-case rule: do not add CAMs, extra ports, or O(N) scans for rare cases (NC/MMIO, cross-page split, SC kill, CBO). Prefer serialize/replay/head-drain on rare cases.
  - Bandwidth coherence: preserve `LOAD_INSERT_PORTS` / `STORE_INSERT_PORTS` / `LOAD_PORTS` / `STORE_ADDR_PORTS` / `DC_W_PORTS = 2` common-case throughput; do not stall scalar `insert_load` on `MergeBuffer` free count (**DEV-05**).
  - Critical-path ordering: keep `vis=pipe` / next-cycle staging between `Parent` → `LoadUnit`/`StoreUnit`/`PSQ` and `CoreBridge`; do not chain associative lookups combinationally across two sub-blocks in one cycle.
- **Verification (`impl-verify`):**
  - Every verdict names exact model/testbench (`bare_metal` vs `cachehier`), `bpu_mode`, `cosim` on/off, and exact suite run.
  - Every found defect gets a mechanical regression test (block test or minimal synthetic ELF) guarding the **class**, not just the instance.
  - Divergences are classified (**translation defect**, **model defect**, or **spec defect**) before fixing.
- **Review & Landing (`impl-review` + `spec-land`):**
  - Two-axis review (Standards vs. Spec + ADR) on the integration branch before merging to `main`.
  - Commit and push only on explicit owner word; update `docs/records/` and `docs/queue.md` (run `python3 tools/record_index.py`).

---

## 3. Pre-Cutover Gaps Audited on `origin/main` (`94431e0`)

| # | Area | Observed Gap in Code | Owning Slice |
|---|---|---|---|
| G0-STA-TLB | `StoreUnit` STA s0→s1 translation | `StoreUnitCL` does not call `PSQ::alloc_tlb_txn` / `DtlbProbeV2CL::translate_req`; `parent.rs:1566` writes `line_paddr: st.vaddr & !0x3F`, `MEM_TYPE_CACHEABLE`, `nack: false` directly to `PSQ::write_addr`. Breaks on non-identity Sv39 VAs and store page/access faults. | **S1** |
| G0-W3/W4 | `Parent` W3/W4 query & replay wiring | `parent.rs` does not wire LoadUnit s2 W3 (`RAR::alloc_and_query`, `RAW::register`, `PSQ::forward_query`), STA s1 W4 site-1 (`RAW::store_addr_writeback`, `StoreSet::mark_store_addr_ready`), or `s3.rar_violation` / `s3.is_replay` → `c_lrq_enq`. | **S1 / S4 / S6** |
| G1 | `Parent` scalar STD | `parent.rs:1502` only forwards `pending_exec_std` to `c_psq_wdata` when `std.is_vec`; scalar STD never writes `WD_FORM_SCALAR` into `PSQ`. | **S1** |
| G2 | `Parent` scalar STA → VSQ & fault | `parent.rs:1584` only emits `VsqSetExecutedReq` inside `if st.is_vec && wr.ok`; scalar STA never marks `VSQ.executed` or emits scalar store execute/fault responses on `ext_scalar_resp`. | **S1** |
| G3 | `Parent` `non_spec_inst_ready` | `parent.rs:2309` drains `pending_non_spec` as a no-op; NC/MMIO loads, `LR`/`SC`, `AMO`, and barrier/ordered stores have no non-speculative release path. | **S2** |
| G4 | Misaligned atomic fault codes | `load_unit.rs:1297,1349` stamps `fault_code: 4` and `store_unit.rs:891` stamps `fault_code: 6`; `sail.json` (`misaligned.exceptions.{amo,lrsc} = AccessFault`) requires `5` (LR) and `7` (AMO/SC). | **S3** |
| G5 | `CMD_CBO_M` & `CBO_INVAL` | `dtlb_probe.rs` only handles 3-valued `cmd ∈ {CMD_LD, CMD_ST, CMD_ATOM_W}` (missing `CMD_CBO_M = 3` for Sv39 `PTE.R\|PTE.W` without `PTE.D`), and `psq.rs` does not promote `CBO_INVAL` → `CBO_FLUSH` on drain. | **S3** |
| G6 | `MemIQ` kill compensation (Spec Category A) | `LoadUnit` gates scalar kill compensation on `state_early_fired` (leaking `MemIQ` slots on early-squashed or NC/MMIO loads), and `StoreUnit` does not emit compensating `fu_real_complete` on squashed `SC` or `squashed == true` arrivals (`landing_2026-12-26-lsqv2-phase2-cutover.md`). | **S0 (grill) + S4** |
| G7 | `LsqV2CoreBridgeCL` dual-path shadow | `core_adapter.rs` only routes `isvec` to `LsqV2Subsystem`, grounds `ext_scalar_resp`/`ext_violation`/`ext_async_fault` to `LsqV2InternalSinkCL`, omits `v2_exec_load`/`v2_exec_sta`/`v2_non_spec` callers, enforces DEV-03 drain gate, and gates scalar `insert_load` on `v2_mb_free` (DEV-05). | **S5** |
| G8 | Cross-domain STLF & RAW/RAR replay | Live `PSQ::forward_query` + `RAW` violation replay + `RAR` snoop violation must cover scalar↔scalar, scalar↔vector, and cross-line/split accesses without the DEV-03 drain gate. | **S6** (`LSQ-6`) |
| B-1 | `LoadRedirectFilter` (`c_lu_redir`, scalar+vector) | Bound in `parent.rs` but never called; in-flight `LoadUnit` s0–s3 passes are not killed by `LoadRedirectFilter` on squash. | **S4** (`LSQ-4`) |
| B-2 | `LRQ` residency & replay loop (scalar+vector) | `c_lrq_enq` never called; `LoadUnitCL` stamps `lrq_entry_id = lq_idx` without `LRQ::generation_alloc`; replay causes (`C_TM`/`C_FF`/`C_SMF`/`C_SO`/`C_ST`/`C_MA`/`C_DM`/`C_RAR`/`C_RAW`) inactive end-to-end. | **S1 / S4 / S6** (`LSQ-1`, `LSQ-4`, `LSQ-6`) |
| B-3 | Cross-line / cross-page scalar split load (`LoadUnit` §3.6) | `load_unit.rs:1344` builds a single-line `bank_map` (`is_frag1 = false`); never splits line-crossing scalar loads into low+high cflows or merges halves. | **S1** (`LSQ-1`) |
| B-4 | `LoadUnit` s2 ordering gate & s1 IO/NC-LR diversion (scalar+vector) | `load_unit.rs:1050–1085` skips `C_SO`/`C_ST`/`C_MA`/`excl_in_flight` at s2 and never diverts IO/device or NC LR to the LRQ commit gate at s1. | **S2** (`LSQ-2`) |
| B-5 | `StoreSetV2CL` prediction (`c_ss_check`) & W4 `mark_store_addr_ready` (scalar+vector) | `c_ss_check` never called in `parent.rs`; loads never query SSIT/LFST at dispatch. | **S4 / S6** (`LSQ-4`, `LSQ-6`) |
| B-6 | VIPT L1 VA probe & speculative early-complete (`fu_early_complete`/`fu_nack`) | `DtlbProbeV2CL::out_va_probe_{req,pa}` grounded to `LsqV2InternalSinkCL`; `LoadUnitCL` never emits `fu_early_complete`/`fu_nack`. | Deferred to **`L1D-1` / `B63`** (tracked in `docs/queue.md`) |
| B-7 | `WD_FORM_PARK` (STD-before-STA) & PSQ-full `replay_search` / NSQ re-promotion (scalar+vector) | `PSQ` implements `WD_FORM_PARK` and `replay_search` and `Parent` has `state_nsq`, but neither `StoreUnitCL` nor `Parent` invokes them yet. | **S1** (`WD_FORM_PARK`, `LSQ-1`) + **S4/S6** (`replay_search`/NSQ, `LSQ-4`/`LSQ-6`) |
| B-8 | `tlbi_sync_comp` walk check (`c_dtlb_walk_done`) | `c_dtlb_walk_done` never called in `parent.rs`. | Owned by **`B60`** (tracked in `docs/queue.md`) |

---

## 4. Slice Dependency Graph

| Slice | Queue ID | Scope | Blockers | Primary Files | Spec Sections / Seam Tests |
|---|---|---|---|---|---|
| **S0** | — | **Seam Audit & Category A Ruling Closure (`Done`; CA-1, CA-2(a), CA-3 approved 2026-12-29).** Audited `94431e0` and emitted `docs/records/audit_2026-12-29-lsqv2-scalar-s0-seam-audit.md` (G0–G8, B-1..B-8, CA-1..CA-3). | — | `docs/records/audit_2026-12-29-lsqv2-scalar-s0-seam-audit.md`, `docs/queue.md` | `LSQv2_Block_Spec.md` §§3–5, `LSQv2_LoadUnit` §3.9, `LSQv2_StoreUnit` §3.4/§3.9 |
| **S1** | `LSQ-1` | **STA s0→s1 Translation, Scalar STA/STD (`WD_FORM_PARK`), Split Load (B-3), & Load/STLF Plumbing.** Wire `StoreUnitCL` STA s0 `alloc_tlb_txn` → `DtlbProbeV2CL::translate_req` → STA s1 `translate_result` (G0-STA-TLB, scalar+vector); wire scalar `pending_exec_std` → `c_psq_wdata` (`WD_FORM_SCALAR` + `WD_FORM_PARK`, B-7), scalar `c_su_sta_s1` → `c_vsq_exec` + `ext_scalar_resp`, cross-line/cross-page scalar split load (B-3), W3 `PSQ::forward_query`, and `LRQ::generation_alloc` (B-2). | S0 | `src/cl/lsq_v2/{parent,psq,vsq,store_unit,load_unit,lrq}.rs`, `tests/lsqv2_integration.rs` | `LSQv2_LSQParentCL` §§3.1–3.4, `LSQv2_StoreUnit` §§3.1–3.3, `LSQv2_LoadUnit` §3.6, `LSQv2_PSQ` §3.2; block tests: Sv39 VA!=PA STA translate+fault, STD-before-STA park, split-line/page LD/ST, scalar STLF hit/partial/miss |
| **S2** | `LSQ-2` | **Non-Speculative Release (`non_spec_inst_ready`), `LR`/`SC`, `AMO`, Barriers, & LoadUnit s2 Ordering/Diversion (B-4).** Implement `pending_non_spec` in `LsqV2ParentCL` + `StoreUnitCL::poll_sc` + `AMO` RMW (`c_su_amo` → `amo_res_*` → `PSQ::write_data`); wire `LoadUnit` s2 ordering gate (`C_SO`/`C_ST`/`C_MA`/`excl_in_flight`) and s1 IO/device/NC-LR commit-gate diversion (B-4). | S0, S1 | `src/cl/lsq_v2/{parent,load_unit,store_unit,psq}.rs`, `tests/lsqv2_{pipelines,integration}.rs` | `LSQv2_LoadUnit` §3.2 #5/§3.3/§3.9, `LSQv2_StoreUnit` §§3.3–3.4, `LSQv2_PSQ` §3.5; block tests: `lr`/`sc` success+fail+snoop-cancel, `amo*` RMW, NC/IO load commit-gate diversion, `C_SO`/`C_ST`/`C_MA` gate, `fence` placeholder retirement |
| **S3** | `LSQ-3` | **Atomic Misalignment (`5`/`7`) & `Zicbom`/`Zicboz` (`CMD_CBO_M`, `CBO_INVAL`→`CBO_FLUSH`, CA-3).** Align misaligned `LR`/`AMO`/`SC` fault codes in `LoadUnitCL` (`5`/`7`) and `StoreUnitCL` (`7`) with `sail.json`; add `CMD_CBO_M = 3` through `StoreUnitCL` → `PSQ` → `DtlbProbeV2CL` → `MMUCL`/`O3CoreBareMetalTb`; promote `CBO_INVAL` → `CBO_FLUSH` on `PSQ` drain; verify `CBO_ZERO` 64B zeroing + STLF. | S0 | `src/cl/lsq_v2/{load_unit,store_unit,dtlb_probe,psq}.rs`, `tests/lsqv2_{pipelines,store_vec}.rs` | `DTLBProbeCL` §1, `LSQv2_PSQ` §3.4; block tests: misaligned `lr.w`/`sc.w`/`amoadd.w` fault codes+`tval`, Sv39 `cbo.{clean,flush,inval}` on RX/D=0 page, `cbo.zero` STLF |
| **S4** | `LSQ-4` | **Squash (`c_lu_redir`, B-1), `LRQ`/`RAW`/`RAR`/`StoreSet` Replay (B-2, B-5, B-7), & `MemIQ` Kill Compensation (CA-1/CA-2a).** Wire `c_lu_redir` redirect kill filter (B-1), W3 `RAR::alloc_and_query`/`RAW::register`, W4 site-1 `RAW::store_addr_writeback`/`StoreSet::mark_store_addr_ready`, `c_ss_check` (B-5), `c_lrq_enq` + `lrq_reissue` replay loop (B-2), PSQ-full `replay_search` + NSQ re-promotion (B-7), `ext_violation`/`ext_async_fault`, and unconditional `MemIQ` kill compensation via bridge `state_kill_rc` (CA-1/CA-2a). | S0, S1, S2 | `src/cl/lsq_v2/{parent,load_unit,store_unit,lrq,rar,raw,store_set,psq}.rs`, `tests/lsqv2_integration.rs` | `LSQv2_Block_Spec.md` §3.2, `LSQv2_LRQ` §3.5, `LSQv2_RAR`/`RAW` §3, `LSQv2_StoreSetCL` §3; block tests: `c_lu_redir` kill, `LRQ` replay (`C_TM`/`C_FF`/`C_ST`/`C_MA`), RAW/RAR violation (`include_anchor`), PSQ-full replay-search, `MemIQ` zero-leak stress |
| **S5** | `LSQ-5` | **`LsqV2CoreBridgeCL` Scalar Cutover & Shadow Array Removal.** Route scalar `insert_load`/`insert_store`, `execute_load`/`execute_store`/`execute_store_data`, `commit_loads`/`commit_stores`, `non_spec_release`, `violation_ack`, and `squash` into `LsqV2ParentCL`; bind `ext_scalar_resp`/`ext_violation`/`ext_async_fault` to the bridge (retiring `LsqV2InternalSinkCL` scalar sinks); lift `v2_mb_free` gate from scalar `insert_load` (retiring **DEV-05**); remove legacy `self.lq`/`self.sq` scalar execution paths. | S1, S2, S3, S4 | `src/cl/lsq_v2/core_adapter.rs`, `src/cl/iew.rs`, `src/cl/o3_core.rs`, `src/cl/o3_cpu.rs` | `LSQv2_Block_Spec.md` §1; integration tests: `iew`, `o3_core`, `o3_cpu`, `o3_core_bare_metal_tb`, `sail-cosim` |
| **S6** | `LSQ-6` | **Retire DEV-03 Conservative Drain Gate (Unified Scalar↔Vector STLF & Replay).** Remove the bridge's store-to-load drain hold between scalar and vector domains once live `PSQ::forward_query`, `RAW` violation replay, `LRQ` replay, and `StoreSet` prediction are verified across mixed scalar/vector memory streams; update `deviations_2026-12-27-lsqv2-vector-lsu-cutover.md` to mark **DEV-03** and **DEV-05** retired. | S5 | `src/cl/lsq_v2/{core_adapter,parent,psq,raw}.rs`, `docs/records/deviations_2026-12-27-lsqv2-vector-lsu-cutover.md` | Cross-domain STLF & RAW tests (scalar store → vector load, vector store → scalar load, overlapping partial bytes, mixed-domain replay) |
| **S7** | `LSQ-7` | **End-to-End Verification, Two-Axis `impl-review`, and Landing.** Run full local verification gate + CI (`bare_metal` and `cachehier` testbenches, `--cosim`), run `impl-review` (Standards vs. Spec + ADR) over the branch diff, close findings, and write final landing record + update `docs/records/INDEX.md` and `docs/queue.md`. | S5, S6 | `docs/records/landing_2026-12-29-lsqv2-scalar-cutover.md`, `docs/records/INDEX.md`, `docs/queue.md` | Full gate & CI evidence matrix (below) |
| **Spec** | `LSQ-8` | **LSQv2 Spec Conformance Batch (CA-1 & CA-3 rulings).** Update `LSQv2_LoadUnit_SubBlock_Spec.md` (§1.1/§3.8 unconditional kill compensation, §3.1/§3.9 Access Fault `5`/`7`), `LSQv2_StoreUnit_SubBlock_Spec.md` (§3.4/§3.9 SC kill compensation, §3.1 Access Fault `7`, `CMD_CBO_M`), `DTLBProbeCL_SubBlock_Spec.md` (4-valued `cmd`), and `LSQv2_PhysicalStoreQueue_SubBlock_Spec.md` (`CBO_INVAL`→`CBO_FLUSH`). | S0 | `docs/spec/block/{LSQv2_LoadUnit,LSQv2_StoreUnit,LSQv2_PhysicalStoreQueue,DTLBProbeCL}_SubBlock_Spec.md` | `spec-write` + `spec-land` restatement sweep |
| **IQ** | `LSQ-9` | **Deferred `fu_real_complete` `mask[IQSize]` Cutover (CA-2a follow-up).** Widen `IQCL`/`MemIQCL::fu_real_complete` from `PendingBatch<(usize, usize), ISSUE_WIDTH>` to `mask[IQSize]` per `LSQv2_Block_Spec.md` §2.3/§3.1 and retire bridge `state_kill_rc`. | S5 | `src/cl/{iq,mem_iq}.rs`, `src/cl/lsq_v2/{parent,core_adapter}.rs` | `LSQv2_Block_Spec.md` §2.3/§3.1 |

*Parallelism note:* After **S0**, **S1** and **S3** can proceed in parallel if `psq.rs`/`store_unit.rs` edits are partitioned or serialized at merge; **S2** depends on **S1**; **S4** depends on **S1**+**S2**; **S5**–**S7** run sequentially on the integration branch.

---

## 5. Verification & Gate Criteria

Every slice merge onto `feat/lsqv2-scalar-cutover` must pass:
1. **Ratchet compiler check:** `the ratchet checkout/compiler/check.sh --manifest-path Cargo.toml` (0 errors).
2. **Standalone LSQv2 unit/integration tests (release, cosim off):** all 6 suites (`lsqv2_foundations`, `lsqv2_ledgers`, `lsqv2_queues`, `lsqv2_store_vec`, `lsqv2_pipelines`, `lsqv2_integration`) plus new seam tests added in the slice.
3. **Core & TB tests (release):** `iew`, `o3_core`, `o3_cpu`, `commit`, `l1dcache`, `o3_core_bare_metal_tb`, `sail-cosim`.
4. **Representative local `--cosim` ELFs (`nova_run --cosim` vs. upstream `the sail-riscv upstream checkout`):**
   - Scalar load/store/split/STLF: `rv64ui-p-ld`, `rv64ui-p-sd`, `rv64ui-p-lb`, `rv64ui-p-sb`, `rv64ui-p-fence`
   - Atomics & reservations: `rv64ua-p-amoadd_d`, `rv64ua-p-lrsc`, `Sv_ExceptionsZaamo_sv39_exceptions_Zaamo_Smode-00.elf`, `Sv_ExceptionsZalrsc_sv39_exceptions_Zalrsc_Smode-00.elf`
   - Virtual memory & CBO: `rv64ui-v-ld`, `rv64ui-v-sd`, `Sv_Zicbo_sv39_zicbom_exceptions_Smode-00.elf`, `Zicboz-cbo.zero-00.elf`
   - Mixed scalar↔vector: `tests/isa_vectors/vec_lsu.S` + 1 `Vls*` ACT4 ELF
5. **Final CI Sign-Off (`pyo3-ci` on `feat/lsqv2-scalar-cutover` or pre-merge):**
   - `bare_metal` + `--cosim`: **2,986 / 2,986 ACT4**, `riscv-tests`, `benchmarks`, and `random` (`rand_vec` + `aapg`) **Green**.
   - `cachehier` + `--cosim`: representative `riscv-tests` / ACT4 / `Sv` smoke **Green** (verifying `L1DCacheCL` + `PL2CacheCL` + `CacheCtrlCL` snoop/reservation/drain interaction).
6. **Clean-tree & worktree hygiene:** `impl-review` findings closed, landing record indexed (`python3 tools/record_index.py`), commit/push only on explicit owner word, and slice worktrees cleaned up after merge.
