---
kind: landing
date: 2026-12-29
topic: pl2-microarchitecture
queue-id: none
blocks: [PL2, L1DCache, ICache, LSQv2_Block, LSQv2_LoadUnit, MMUCL, CacheCtrl]
supersedes: []
---

# Nova private L2 specification

The [PL2 block specification](../spec/block/PL2_Block_Spec.md) is the new mechanism home.
Baseline was Nova `4120066` plus the working L1DCache spec, ADR-0005 and the existing documentation changes.
The legacy design in `nova-docs/block_spec_cl/PL2_Block_Spec.md` supplies the original waiter, drain, error and maintenance context.
The Rust implementation and peer specifications remain unchanged.

## Ruling sources

The user chose “semi-auto”. The discussion used hardware diagrams. Diagram inclusion was an editorial choice.
The user set “Top optimization goal is still latency with larger capacity, then power.”
The design inherits “Only 1RW port RAM can be used.” and “High frequency, 8–10 FO4 per stage”.
The final approval was “yes, go”.

| Grill | Human-ruled reply | Scope and home |
|---|---|---|
| 1 | “A” | Speculative PA lookup and resolution before CHI, §§1.1, 3.1 |
| 2 | “1 MiB” | Clustered default capacity, §§2.1, 7.1 |
| 3 | “A” | Inclusion, conservative presence and withdrawal, §§2.4, 5.4 |
| 4 | “b” | Two tag subbanks per data bank, §2.1 |
| 5 | “b, but keep those parameterized , we are discussing default values”, “c”, “c, how many grills left?” | Three fast lanes, two service ports with one write-capable, single speculative retry, §§2.2, 3.1, 7.2 |
| 6 | “i'd prefer decoupled data buffers and mshr transaction entries.” and “c2” | Early reservation, clean a dirty victim, check for later writes, bypass when safe and replay unresolved work, §§2.3, 3.3–3.5 |
| 7 | “b” | 128 transactions distributed by bank, §7.2 |
| 8 | “a” | Shared tag RAMs with separate snoop capacity, §§2.2, 5.3 |
| 9 | “a” | Atomic local PTE comparison under Unique permission, §3.6 |
| 10 | “b, selected by the prefetcher” | Source-selected ICache, L1DCache or PL2 destination, §§1.4, 3.7 |
| 11 | “b” | Confidence-gated way prediction, §§3.2, 4 |
| 12 | “c” | Multiple outstanding NC and device operations per endpoint, §6 |

## Semi-auto rulings and judgment calls

* Parameter and interface rules. The capacity, line size, ways and bank count derive the row counts and widths in §7. Raw tag bits exclude state and address space. Eight-bit byte units apply. A 32-byte CHI beat is a configurable profile choice.
* Timing and reuse rules. Low-order interleave, local arbitration, XOR predictor indexing, counter threshold, age threshold, waiter depth, reserve splits and buffer sizes are starting points. No macro characterization confirms C9 or the verified C10–C11 path. The 128 entries describe control capacity. Conflicts, IDs and protected sinks can reduce external concurrency.
* Rare-case and progress rules. PL2 §§3.3–3.4 use a clean read for discardable fills. Only a waiter that can finish without an L1 allocation can use bypass. No dirty transfer can rely on discard. Separate control and storage require credit and transient-state checks.
* Coherence rules. A store accepted while the line lacks permission stays buffered across a snoop. PL2 §5.4 distinguishes receipt of the snoop from acceptance of the local invalidation. This distinction avoids a circular wait for an upgrade.
* Usage rules. Preserve the LSQ commit gate for device NC even though its order class is weak. Preserve the monitor path for LR/SC. The uncached payload, endpoint records, EWA default and order metadata are design judgments under the concurrency ruling.

## Pose corrections and migration

* The legacy hit schedule starts at PL2 acceptance. The target starts at the VA prologue. [ADR-0006](../adr/ADR-0006-pl2-load-resolution.md) requests the keyed wakeup change. A confirmed retry remains necessary after a lost speculative grant.
* Incoming data and speculative outbound work have different credit requirements. [ADR-0007](../adr/ADR-0007-pl2-inclusive-rnf.md) covers the inclusive peers, reservation lifetime and CHI validation. ICache §§1 and 6 explicitly lack the required physical path.
* The walker sets its A/D wait before a possible refusal in `src/cl/mmu.rs` near line 1323. PL2 §3.6 requires acceptance first. Queue PL2-3 tracks the requester correction.
* [ADR-0008](../adr/ADR-0008-pl2-uncached-order.md) replaces the proposed per-hart serialization limit with endpoint tracking. The L1DCache §0.1 universal line split needs the LSQ uncached exception. A single logical operation can require multiple legal Normal transfers. Device accesses need an exact legal transfer.
* The former D-side model used a testbench memory port. PL2 §§1 and 5 define the RN-F boundary. The source timing, examples, test plan and implementation notes remain outside normative text. PL2 §3.9 preserves the inbound LSQv2 §3.8 fault reference.
* A5 and A6 remain open for source parity and the earlier implementation. The drained-store freshness requirement in L1DCache §3.9 still applies. No existing implementation issue closes on this specification alone.

## Neighbour sweep

Counts are case-insensitive, non-overlapping occurrences within each expression over full files in the pre-PL2 Block set and ADRs 0001–0005.
The three columns use the following expressions in order.

```text
pl2|l2_hit_lat|want_refill|l2_hit|dcache_load_pa_req|data_on_time|pa continuation|L2 latency
back.invalidation|snoop|refill.push|prefetch|sbuf_empty|miss entry|mem_req|mem_resp|flush epoch|store_merge_fill|store_writeback|ad_write
\bNC\b|\bIO\b|\bMMIO\b|non.?cacheable|uncached|device|exok|side_effect|memory_type|excl_in_flight|nc_slot
```

| Site | Lookup | Coherence | Ordered | Disposition |
|---|---:|---:|---:|---|
| DTLBProbeCL | 2 | 0 | 20 | PL2-1, PL2-4 |
| FTQ and Fetch | 0 | 4 | 0 | Existing instruction lookahead ledger, separate from hardware hints |
| ICache | 0 | 35 | 0 | PL2-2 |
| L1DCache | 68 | 18 | 24 | PL2-1, PL2-2, PL2-4 |
| LSQv2 Block | 24 | 29 | 137 | PL2-1, PL2-2, PL2-4, fault home retained |
| LSQ Parent | 4 | 6 | 45 | PL2-1, PL2-4 |
| LoadQueueRAR | 2 | 10 | 46 | PL2-2, PL2-4 |
| LoadQueueReplay | 3 | 0 | 63 | PL2-1, PL2-4 |
| LoadUnit | 11 | 1 | 121 | PL2-1, PL2-4 |
| MergeBuffer | 0 | 0 | 3 | PL2-1, PL2-4 |
| PhysicalStoreQueue | 1 | 0 | 41 | PL2-4 |
| StoreUnit | 0 | 16 | 40 | PL2-2, PL2-4 |
| TestbenchInjection | 4 | 7 | 34 | PL2-1, PL2-4 |
| VirtualLoadQueue and VirtualStoreQueue | 0 | 1 | 7 | Existing order and retention dependencies under PL2-4 |
| ADR-0002 and ADR-0005 | 4 | 4 | 4 | Historical decisions retained, ADR-0006 extends the paired lookup |
| Total | 123 | 131 | 585 | Counts include compatible references |

The registry, dictionary, gate list and queue change with this landing.
The index derives from frontmatter. PL2-5 and PL2-6 retain protocol, model and physical checks.

## Verification

* `sh tools/run_gates.sh` passed the generated index, generated-code lint and STE100 reference checks. The index has 101 records in 16 topics with zero unindexed records.
* Strict STE100 on the PL2 file passed with zero warnings. The full 13-file gate had zero errors and 141 warnings. The same run on the other 12 files alone produced all 141 warnings.
* Local checks covered Markdown targets, section references, all 26 PL2 dictionary entries, the 12 decision rows, sweep totals and the 29-file registry. The map check enumerated all 2,048 sets at three tag values. Capacity, predictor, presence and transaction arithmetic matched §7.
* `git diff --check` passed. No RTL, Rust, protocol simulation, timing analysis or synthesis ran. The design review is a local consistency check. It does not establish CHI compliance or deadlock freedom.
