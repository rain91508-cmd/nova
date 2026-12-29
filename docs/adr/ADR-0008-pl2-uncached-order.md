# ADR-0008 — Track overlapping uncached operations by endpoint and order

**Status** — Accepted PL2 target. Requested changes for the LSQ, L1DCache, MMU, CacheCtrl and CHI bridge.

## Decision and cost

One serialized slot makes an unrelated NC read wait for a slow peripheral.
A single outstanding device access per hart also loses overlap after an endpoint has accepted an ordered operation.
The selected policy pays for independent identities, byte overlap checks, endpoint records and predecessor tracking.
At the default width, 16 slots require 256 bytes for one payload each, before masks, control and response storage.
The endpoint table can limit the number of distinct active ranges without imposing a single-operation limit on one range.

[PL2 §§1.2, 1.5 and 6](../spec/block/PL2_Block_Spec.md) own the order cut, attribute boundary and uncached engine.
The LSQ remains responsible for the authorization of a side effect.
A fabric receipt cannot establish completion of a fence across independent endpoints.

## Interface requests and dependents

| Owner | Change and acceptance evidence |
|---|---|
| LSQv2 §§0, 3.8, 5, LRQ, LoadUnit and PSQ | Carry a comparable order position through both request streams. Expose unresolved predecessors and fence classes. Retain commit and drain gates. Use the existing tagged [PSQ response path](../../src/cl/lsq_v2/psq.rs#L1320). Test reordered errors and simultaneous fault reports without loss. |
| L1DCache §§0.1, 1.4–1.11, 1.17, 3.1–3.2 | Limit the universal cache-line split rule to cacheable accesses. Preserve one legal uncached logical request across a line boundary. Carry order metadata through arbitration and combine the fence cut with the existing Sbuffer status. |
| MMU, PMA map and address bridge | Preserve the physical region separately from the effective PBMT. Validate legal spans and expose endpoint ranges. Reject an unsupported side effect before retirement. Cover all five valid Nova encodings, including commit-gated device NC. |
| CacheCtrl, Commit and exclusive monitor | Join ordering completion across the cacheable and uncached paths. Retain external monitor identity and the per-hart LR gate. Check interrupts, exclusive failure and post-commit faults. |
| Fabric and testbench | Exercise two ordered operations to one endpoint before the first completion, two independent ranges, range-table exhaustion, overlapping bytes and an explicit cross-endpoint fence. Count side effects at the endpoint across RetryAck. |

The platform must describe any permitted NC mapping of coherent memory.
A page attribute alone cannot prove that another agent holds no dirty copy.
The [Svpbmt alias rules](https://docs.riscv.org/reference/isa/v20250508/_attachments/riscv-privileged.pdf#page=153) and
[CHI-E.b ordering and attributes](https://documentation-service.arm.com/static/6295e03db334256d9ea8ae86#page=118) constrain this integration.
