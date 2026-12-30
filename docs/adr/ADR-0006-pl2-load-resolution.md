# ADR-0006 — Resolve the speculative PL2 lookup on the L1D status edge

**Amendment** — [ADR-0010](ADR-0010-lsq-pa-continuation.md) supersedes the PA source and paired response wording below.

**Status** — Accepted PL2 target. Requested interface changes for L1DCache, LSQv2 and the CPU bridge.
This extends [ADR-0005](ADR-0005-l1d-paired-load.md). The paired translation and cache echo remain in force. Update 2026-12-29 (S5/B63): the probe block retired; read each probe owner below as the MMU direct lane and LSQ parent.

## Decision and cost

The PA reaches PL2 early enough to overlap routing and the tag read with the end of the L1 lookup.
Waiting for an ordinary L1 miss request loses that overlap. Starting a data read for every PA would spend sector bandwidth on L1 hits.
The design pays for provisional capture, one retry opportunity, resolution capacity and a confidence table.
The default table uses 16 × 128 × 6 bits. A wrong prediction costs another sector grant.

The [PL2 specification](../spec/block/PL2_Block_Spec.md) owns the handshake in §§1.1 and 3.1, predictor in §3.2 and return schedule in §4.
The baseline in the [legacy model](../../src/cl/pl2_cache.rs#L14) counted cycles from PL2 acceptance.
The new target counts from the VA prologue. Substituting nine for ten in a fixed shift register would use the wrong origin and ignore contention.

## Interface requests and dependents

| Owner | Change and acceptance evidence |
|---|---|
| L1DCache §§0.2, 1.4, 1.8, 3.1, 3.3, 4 | Drive the C1 offer from the PA continuation and retain its key through C3. Count a kept capture as the existing one PL2 demand. Exercise a lost second grant, a refusal, a late squash and a complete Sbuffer hit. |
| MMU direct lane, LSQ Parent and CPU bridge | Fan out the authorized PA and type once. Preserve the original map, lane identity and fixed status slot under PL2 backpressure. Extend the ADR-0005 port census. |
| LoadUnit §§3.3–3.5, 3.8, LRQ, MergeBuffer and IQ | Replace the fixed L2 early trigger with the keyed return hint. Check the scalar and vector lead separately. A late or absent hint falls back to real completion. Test NACK and one early event per eligible consumer. |
| TestbenchInjection, cache hierarchy and timing tests | Distinguish lookup acceptance, keep, result and push. Check no CHI or destructive effect on cancel. Vary result readiness independently of the C3 deadline. |

The C3 outcome resolves whether PL2 must serve the demand. A subsequent instruction squash cannot undo an issued CHI request.
Fixed L1 status, architectural permission, external issue and the LSQ order check remain separate decisions.
