# ADR-0013 — Transfer confirmed fetch targets to either assembly or a decoded trace

Accepted on 2026-12-30. The [design session](../plans/trace-cache-grill.md) records the alternatives and studies.

## Decision

One decoded store holds sequential paths and paths across taken branches. Give the conventional frontend four Decode lanes in the trace configuration. Both sources feed one vector expander and a queue that can supply eight micro-ops to Rename. Keep conventional Decode width configurable and preserve the trace-disabled comparison.

The predictor owns the path. A provisional FT can start a lookup, including the second arbitrary target of a pair. Preserve its allocation identity through correction. Attach the BB row at confirmation. Apply [ADR-0009](ADR-0009-frontend-early-confirmation.md) to both destinations. An FT transfers exactly once when the last part of its validated coverage reaches its destination. A cut inside an FT advances only the covered prefix. The first unserved granule stays with Fetch.

```text
  provisional FT ----+--> translation, protection and resident line check ----+
                     +--> directory, path match and payload ----------------+|
  confirmation ----------> final path and BB row -------------------------->||
                                                                            vv
                                              ordered transfer of coverage and stamp
                                               /                                 \
                               assembly and Decode                         trace buffer
                                               \                                 /
                                                 one source per append cycle
                                                            |
                                                   shared expansion
                                                            |
                                                   delivery queue
```

A trace can suppress a new L1I data read only after entry. Checks for translation, permission and the current physical line remain active. Miss recovery uses the same ledger owner. Separately, a delivery observation can train preference before retirement. Only successful retirement can authorize publication of the captured instruction sequence. A wrong-path observation can change a future power or bandwidth decision without granting an instruction any authority to execute.

## Alternatives and costs

- A cache of individual basic blocks still needs multiple tag and payload selections to reconstruct a taken path. The chosen organization spends capacity on path variants and sometimes discards a suffix after correction.
- Independent trace prediction would need its own repair and history agreement with BAC. Late BB allocation keeps one history owner and exposes stalls when confirmation lacks a row.
- Packing both sources into a single append would require cross-source boundary checks, steering and two sets of partial acceptance on the same edge. Single-source appends can leave lanes empty. The queue can still combine older and newer appends at Rename.
- Traces independent of L1I residency could survive replacement. They would require separate code identity and invalidation coverage. The resident design sacrifices those hits and retains tag and translation energy.

## Homes and dependents

- [Frontend §2.1](../spec/block/Frontend_Block_Spec.md), [BACv2 §6.2b](../spec/block/BACv2_Block_Spec.md) and [BPredUnitv2 §6.6a](../spec/block/BPredUnitv2_Block_Spec.md) separate preference from prediction and history.
- [FTQ §§3–4](../spec/block/FTQ_Block_Spec.md) and [Fetch §4.4a](../spec/block/Fetch_Block_Spec.md) own identity, the confirmed transfer and recovery of missing bytes. [Boundary replay](ADR-0004-frontend-boundary-replay.md) remains in force.
- [ICache §4.8b](../spec/block/ICache_Block_Spec.md) and [TraceCache §§2–5](../spec/block/TraceCache_Block_Spec.md) define lifetime and publication. The [inclusive PL2](ADR-0007-pl2-inclusive-rnf.md) must revoke every dependent copy.
- [Decode §§1–4](../spec/block/Decode_Block_Spec.md), [Rename](../spec/block/Rename_Block_Spec.md) and [Dispatch](../spec/block/Dispatch_Block_Spec.md) consume the stream. [ADR-0012](ADR-0012-rename-checkpoint-sharing.md) preserves independent recovery and retirement identities.
