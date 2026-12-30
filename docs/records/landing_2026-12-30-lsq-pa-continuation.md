---
kind: landing
date: 2026-12-30
topic: l1d-microarchitecture
queue-id: L1D-1
blocks: [L1DCache, PL2, LSQv2_LSQParentCL]
supersedes: []
---

# LSQ ownership of the paired PA read

Baseline `ae73283`. The user asked whether the LSQ speculative read forwards the TLB PA and ruled “yes, correct that and check if the functionality is coherent and correct”.
[ADR-0010](../adr/ADR-0010-lsq-pa-continuation.md) records the source correction to the L1D paired-load ADR and ADR-0006.
The PA continuation dictionary entry, L1DCache §§0.1, 0.3, 1.4, 1.6, 1.8, 3.1, 3.3 and 4, and PL2 §§0, 1.1 and 3.1 carry the edits.
Older records describe their own baselines. B63 still governs DTLBProbe retirement.

## Functional review

| Event | C3 status count | Paired L1D data responses | PL2 effect |
|---|---:|---:|---|
| C0 joint refusal | 0 | 0 | None |
| C1 missing, annulled or faulted | 1 | 0 | None, late translation cannot occupy another C1 |
| C1 NC or IO | 1 | 0 | Only a later authorized independent request can issue |
| Cacheable hit or complete local coverage | 1 | 1 | Cancel any capture |
| Live uncovered miss, PL2 captured | 1 | 1 | Keep supplies the sole demand even after two lost tag grants |
| Live uncovered miss, PL2 refused | 1 | 1 | Ordinary confirmed request |
| Squash after accepted cacheable read | 1 | 1 discarded | Resolve any capture and drain issued work |

The C1 edge belongs to the LSQ. The same-edge squash wins over a translation hit.
This boundary and the distinction between an NC classification and a cacheable demand are interface judgments under the existing cancellation rule.
A canceled speculative PL2 lookup does not settle an accepted L1D demand.
A blocked line follows L1DCache §3.10 and rechecks after release.
The cacheable line split excludes independent uncached spans under PL2 §6.1. Key reuse waits for all owed responses.

## Implementation review

* [LSQ Parent](../../src/cl/lsq_v2/parent.rs#L1707) constructs the continuation and accounts for a cacheable accepted demand. [L1D](../../src/cl/l1dcache.rs#L2762) checks the lane, key and offset.
* The Parent forms `pa_valid` from the hit outcome. Its direct response handler has no explicit same-edge squash check. Verify or add the guard under L1D-1 before composed enablement.
* [O3Cpu](../../src/cl/o3_cpu.rs#L1375) binds the paired cache ports. The [direct request binding](../../src/cl/lsq_v2/parent.rs#L4393) still targets a never-ready sink. The composed CPU retains fallback service. A standalone adapter does not establish a composed C1 guarantee.
* The legacy LSQ and DTLBProbe tables remain under L1D-1 and B63. PL2-1 covers end-to-end speculative lookup and return timing. No Rust code changed.

## Verification

All 28 tests passed in `lsqv2_paired_neighbour` (2), `l1d_paired_uvm` (3), `dcache_spec_pte_cas_mmu_lane` (6) and `pl2_chi_uvm` (17).
These suites cover individual blocks and selected seams. They do not prove composed timing or same-edge squash precedence.
The strict STE100 check on both cache specs and the repository gates passed. The wider gate reported 115 warnings and zero errors.
