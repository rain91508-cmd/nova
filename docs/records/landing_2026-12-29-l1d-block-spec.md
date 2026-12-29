---
kind: landing
date: 2026-12-29
topic: l1d-microarchitecture
queue-id: none
blocks: [L1DCache, LSQv2_Block, DTLBProbeCL, LSQv2_LoadUnit, LSQv2_LSQParentCL]
supersedes: []
---

# Nova L1DCache block specification

Scope is the cache block specification. The previous document in
`nova-docs/block_spec_cl/L1DCache_Block_Spec.md` and Nova's
[audit](audit_2026-12-28-dcache-march-opt.md) supply design context.
The [new block specification](../spec/block/L1DCache_Block_Spec.md)
owns L1DCache behavior. [ADR-0005](../adr/ADR-0005-l1d-paired-load.md)
requests the adjacent interface changes. No Rust component or neighbour
specification changes in this batch.

## User decisions

* “Only 1RW port RAM can be used.” Apply to all cache RAMs.
* “guarantee all VA probes return hit or miss in fix latency (it has no refill on probe), but it can reject probe request”
* “So VA probe is the prologue of the PA read.There's no dedicated PA probe.”
* “if LSQ interface is not optimal, you can request update in ADR”

The user also specified VIPT, write-through, multiple VA read lanes,
physical access on the other LSQ ports, speculative PA reads and
8–10 FO4 stages. Latency and power have priority.

## Design judgments

The audit supplies the 32 KiB geometry, three load lanes, C1 fast
translation, C3 status and conditional C4 data schedule. These are
design targets. No SRAM, interconnect or FO4 measurement establishes
timing closure. The eight-bit XOR predictor, two-way partition of
each tag replica, 32 sector RAMs and eight-loss arbitration threshold
are initial choices. A predictor conflict can forgo a prediction.

The status reports physical residency independently of full buffer
coverage. A cacheable continuation creates one mandatory echo even
when forwarding wins. A retry bit covers stale data after invalidation.
The store order rule drains a matching entry before a barrier merge.
The PL2 snoop acknowledgment distinguishes a departure from a miss.
These are engineering choices, subject to interface review.

## Migration and remaining scope

* Sections 1.2 and 1.2a of the source retire. Sections 1.1, 1.3, 1.4
  and 3.3 own the paired access. Section 2.4 replaces parked probes.
  Section 2.5 separates fixed status from backpressured results.
* Sections 1.16, 1.17 and 3.9 retain the observation, fence and
  forwarding contracts. The observation mask follows Nova's one bit
  per byte. The physical tag uses the LSQ's 50-bit PA.
* The source's §4.4 timing rationale, §5 example flows and §§8–11
  implementation, test and history material do not enter the functional
  spec. The corresponding behavior lives in §§1–4, 6 and 7.
* The dictionary, registry and STE100 gate include the block.
  The record index is generated from frontmatter.

The neighbour sweep counted occurrences of
`VAProbePA|va_probe_pa|VAProbeCancel|va_probe_cancel|dcache_load_pa_req|dcache_echo_issued|l1_data|l1_hit|sbuf_empty|Sbuffer|snoop_inv|dcache_va_probe_req`
in the LSQv2 and DTLBProbe files at `4120066`. The interface group
covers DTLBProbe (35), Block (27), Parent (13), LoadUnit (14),
LoadQueueReplay (4) and TestbenchInjection (11). The store, release
and status group covers PSQ (10), VSQ (3), StoreUnit (2) and
LoadQueueRAR (5). Counts include compatible references.
All ten files remain in the requested conformance sweep under L1D-1.
Existing inbound L1DCache section references in Parent, TestbenchInjection
and Block still resolve to §§1.17 and 3.9.

Queue item L1D-2 covers the other peers. A5 and A6 stay open.
The cache requires byte freshness after local forwarding ends. The
mechanism in PL2, CLEAN interaction with an incoming fill and legacy
issue phasing remain separate decisions. B2, B3 and B11 remain open.
Neither the reduced composed cache nor the queued MMU implements the
timing contract yet.

## Checks

The local gate covers the record index, generated-source lint and the
migrated STE100 files. A separate strict check covers L1DCache.
The configuration check covers the default bank mapping and the
registered set size. These checks do not simulate cache behavior.


### Gate results

The strict hw-dev check passed with no errors or warnings on the new
block. The local gates passed with 141 warnings on other migrated files.
The additional checks resolved the local and inbound section references,
verified the 28-file registry, and checked 2,048 unique sector locations.
Each line uses four different RAM banks. No commit or push was made.
