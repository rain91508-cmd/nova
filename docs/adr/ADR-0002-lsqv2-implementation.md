# LSQv2 implementation boundary and cutover plan

Update 2026-12-29 (S5/B63): the probe sub-block retired; the subsystem has twelve child sub-blocks and the parent owns the direct data TLB lane queue. The text below is the historical decision.

Implement the 13-sub-block LSQv2 subsystem plus upgraded `DTLBProbeCL` under `src/cl/lsq_v2/` on branch `lsq-v2` in two phases: verify full E1–E4 LSQv2 standalone against the `TestbenchInjection` harness first, then cut `IEW` / `O3Core` / `O3CoreBareMetalTb` / `O3Cpu` over to LSQv2 for scalar memory + E1–E3 (upgrading `L1DCacheCL` to the E3 cflow-beat wire) and retire LSQv1.

## Considered Options

- **Standalone-only branch vs. phased standalone + core cutover in one branch:** Phased in one branch was chosen so the branch ships an end-to-end Sail-cosim-verified CPU on LSQv2 while still isolating LSQv2 bring-up from neighbor-seam changes during Phase 1.
- **Full E1–E4 core cutover vs. E1–E4 in standalone LSQv2 + scalar/E1–E3 core cutover:** Deferring E4 core-neighbor wiring (`DecodeCL`, `RenameCL`, `DispatchCL`, `IQCL`, `ReadOperand`, `WriteBack`) keeps Phase 2 focused on the LSQ cutover while still implementing and verifying all E4 vector machinery inside LSQv2.
- **Keep LSQv1 via Cargo feature flag vs. retire LSQv1 in Phase 2:** Retiring LSQv1 avoids maintaining dual `#[cfg]` bindings across `IEW`, `O3Core`, `O3Cpu`, and `CommitCL` (`main` retains LSQv1 for A/B comparison).
- **`#[cl_component(synth)]` vs. plain `#[cl_component]`:** Plain `#[cl_component]` (with full Ratchet rustc-driver enforcement and `#[derive(ClTrace)]` payloads) matches all 46 existing `nova` CL files and avoids `usize` conversion shims at the `IEW` boundary.
- **Keep `L1DCacheCL` on scalar `u64` bridge vs. upgrade `L1DCacheCL` to E3:** Upgrading `L1DCacheCL` (and shared D-Cache request/response structs in `types.rs`) directly to `VLENB` + `bank_map` + `excl`/`exok` avoids a throwaway scalar bridge and leaves the cache hierarchy E4-ready.
- **`DTLBProbeCL` external vs. owned inside `LSQv2ParentCL`:** Upgrading `DTLBProbeCL` to E2 and instantiating it inside `LSQv2ParentCL` matches the spec hierarchy 1-to-1 and enables VIPT speculative L1 probes in `O3Cpu` (`BareMetalAgentCL` supplies a minimal `hit = false` VA-probe responder).
- **`VLEN` const-generic vs. fixed to `isa_config::VLEN` (128):** Fixing `VLEN = 128` (`VLENB = 16`, `MaxFlowNum = 16`) matches `nova`'s single-source Sail ISA config, while queue sizes and `NT` remain const-generic (`MinimalLsqV2Config`, `Parity`, and `NT = 2`, with `O3Core`/`O3Cpu` defaulting to `MinimalLsqV2Config`).

## Homes

- `docs/spec/block/LSQv2_Block_Spec.md` (§2, §3, §4, §5)
- `docs/spec/block/LSQv2_LSQParentCL_SubBlock_Spec.md`
- `docs/spec/block/DTLBProbeCL_SubBlock_Spec.md`
- `docs/spec/block/LSQv2_TestbenchInjection_Spec.md`
