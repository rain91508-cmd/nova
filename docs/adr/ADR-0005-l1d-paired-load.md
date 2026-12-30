# ADR-0005 — Use the DTLB result as the L1D load address

**Amendment** — [ADR-0010](ADR-0010-lsq-pa-continuation.md) supersedes the PA source and paired response wording below.

**Status** — Requested interface update for LSQv2, the MMU and the CPU bridge.
Update 2026-12-29 (S5/B63): the probe block retired and the queue
connects directly to the data TLB. The paired fixed-slot answer
contract below is still not in the MMU spec and stays with queue
L1D-1; S5 did not invent that port.
The [L1DCache block spec](../spec/block/L1DCache_Block_Spec.md) defines the target.
The adjacent specifications and implementation still need to conform.

## Decision requested

Make a speculative cacheable load one transaction across two fixed slots.
The VA request is its prologue. A successful DTLB lookup drives the PA read directly.
The LSQ retains the translation result for address checks and forwarding.
A live slot without a PA at the deadline cancels the cache attempt. The walk and its translation echo remain live.
Remove the dedicated PA probe and cancel messages. No second PA request follows a successful paired access.

The acceptance and response rules live in L1DCache §§1.1, 1.3, 1.4, 1.6, 3.3 and 4.2.
The physical fallback remains available for resolved retries and ordered operations.

## Why the interface must change

The retired probe block joined probe completion and translation; its spec file was deleted in S5/B63.
The [LoadUnit §3.3](../spec/block/LSQv2_LoadUnit_SubBlock_Spec.md) issues a separate PA read after that join.
If that read supplies the physical tag for the probe, the two operations wait for each other.
The current composed scalar path also waits for older-store checks and uses queued request and return paths.
A queued hit can arrive late. Silence on that interface cannot identify a translation miss.

The alternative of a dedicated PA verification port retains both copies of the PA transfer.
It also requires independent matching, cancellation and capacity checks.
The paired form trades that flexibility for a reserved fast DTLB slot per accepted lane.
A fast result must arrive even if the data RAM loses arbitration.
A predictor error costs a local read. It cannot change the verified hit or trigger an extra PL2 access.

## Requested edits by owner

| Owner | Requested update |
|---|---|
| LSQv2 Block §§2–3, 5 | Update the interface census, translation groups and status semantics. Supply the byte map with the VA and keep load and store translations distinct. Remove the store dependency on a speculative load probe. |
| Parent §§1.1–1.3, 3.4 | Replace independent probe sends with per-lane joint acceptance. Reserve the PA and status slots. Preserve `sbuf_empty` in the store visibility aggregate. |
| MMU direct lane and LSQ parent (probe retired in S5/B63) | Separate translation from cache status. Remove `dcache_va_probe_pa`, `dcache_va_probe_cancel`, return-data plumbing and the join condition. Send faults and miss notifications to the LSQ. Never insert a walk result in a reserved fast slot. |
| MMU and CPU bridge | Provide fixed load-side translation lanes or reject the prologue. Keep variable-latency queues off the fast path. Distribute the same PA and classified attributes to the cache and LSQ. Prevent new reservations during conflicting translation updates. |
| LoadUnit §§3.1–3.5, 3.8 | Offer only eligible speculative loads. Start address checks and forwarding from the PA broadcast. Preserve order, PSQ forwarding and RAW/RAR checks before use. A late failure discards the result and uses the existing recovery mechanism. Use `data_on_time` for wakeup correction. |
| LoadQueueReplay and Parent §1.2b | Start `dcache_echo_issued` on a cacheable continuation or independent PA acceptance. Consume `dcache_echo_landed` on each result, including retry and discarded results. Keep status, translation and data obligations distinct. Hold the key until the last owed response. |
| StoreUnit, VSQ and PSQ | Retain PA store issue and independent store translation. Remove any wait for the speculative load status. Preserve release, exclusive, maintenance and fence gates. |
| CacheCtrl and LoadQueueRAR | Carry the external invalidation to the reservation and release logic even on a local miss. Deduplicate the departure and snoop events for a resident line. |
| TestbenchInjection | Replace the independent probe responders on the paired path. Model three concurrent accepts, PA bubbles and independent data stalls. Preserve standalone PA injection for retries and ordered accesses. |
| PL2 | Preserve byte selection, response identity, fault and exclusive verdicts. Support the physical snoop handshake and exclude stale data across drain, response and push races. |

## Integration constraints

* The scalar adapter currently uses a sequence number as the load hint. Map the adapter key to the live load slot before it enters the paired pipeline. Split fragments require distinct live keys.
* A C0 refusal creates no translation or cache obligation. A canceled C1 owes only C3 cache status. A successful C1 owes status and one data echo even if a PSQ hit wins. An independent PA acceptance owes only a data echo.
* The LSQ can defer a device access after it learns the memory type. It cannot suppress a successful PA broadcast to implement that deferral.
* A RAM conflict after acceptance belongs to L1DCache. An LSQ replay of the same live demand would issue twice.
* A snoop after status can still invalidate a data result. A late retry consumes the original echo before a new pass starts.

## Acceptance evidence for the requested cutover

Exercise three consecutive full-width groups with a miss between two hits on one lane.
Inject faults, squashes, a late walk response, NC and IO, full and partial forwarding, and an overlapping same-line store.
Check one C3 status per accepted prologue and none for a refusal. Count data echoes independently.
Force a tag write conflict, a data conflict and a wrong prediction. Check that the latter two preserve status timing.
Race invalidation against a hit, a stalled return, a pending drain and a fill.
Check system monitor results and per-byte vector scatter. Verify that an LSQ slot cannot consume a response for an older use.

The queue tracks this request separately from the existing PL2 freshness and cache phasing decisions.
No claim of implementation, physical timing closure or workload performance follows from this ADR.
