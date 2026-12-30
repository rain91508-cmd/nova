# ADR-0010 — The LSQ drives both halves of a paired load

**Status** — Accepted. This supersedes the direct cache broadcast wording in the [paired-load ADR](ADR-0005-l1d-paired-load.md)
and the PA distribution instruction in [ADR-0006](ADR-0006-pl2-load-resolution.md).
The B63 decision to retire DTLBProbe remains in force.

The LSQ owns the load identity, squash decision and outstanding echo count.
It forwards the direct translation outcome to L1DCache on the reserved PA lane.
This gives the LSQ a single point to decide whether a live demand exists.
A second registered request would move the C1 deadline. A separate DTLB connection to L1DCache would duplicate the source of the lane decision.

## Homes and dependents

[L1DCache §§1.4 and 3.3](../spec/block/L1DCache_Block_Spec.md#14-pa-input-lsq_dcache_load_pa_req) define the transfer and its outcomes.
Only a live cacheable continuation creates a paired data obligation.
The NC and IO case in §3.3 supersedes the earlier general statement about a successful C1.
[PL2 §§1.1 and 3.1](../spec/block/PL2_Block_Spec.md#11-load-lanes) define the separate lookup acceptance and resolution.

The LSQ Parent routes the DTLB outcome to LoadUnit and drives the reserved continuation.
The MMU bridge must supply context and account for late translations independently of cache status.
The fixed C1 path requires timing validation through the LSQ and the PL2 input.
The older DTLBProbe join and subsequent PA issue apply only to the legacy fallback during migration.
The remaining interface and injection work belongs to B63, L1D-1 and PL2-1.
