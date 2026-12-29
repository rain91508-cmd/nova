---
kind: audit
date: 2026-12-28
topic: l1d-microarchitecture
blocks: [L1DCacheCL, LSQv2_CoreBridge, LSQv2_LoadUnit, DTLBProbeCL, MMUCL, O3Cpu]
---
# Proposed Nova L1 D-cache microarchitecture

> **2026-12-29 update.** The [revised load interface](#one-load-transaction) supersedes the separate PA probe and later load issue in the original proposal. The VA probe is the prologue of one speculative PA read. The DTLB result supplies its PA directly.

I recommend a **32 KiB, 8-way, VIPT, buffered write-through L1D with replicated tag RAMs and a shared, banked data array**.

The key optimization for Nova is to exploit the separation between the speculative VA probe and the subsequent physical-address load request. The VA probe determines the hit and way. The PA request reads only the selected way.

This saves considerable data-array dynamic power while keeping address translation and cache lookup parallel.

I would design around your requirements of **8–10 FO4 per stage, exclusively 1RW SRAMs, and fixed-latency responses for every accepted VA probe**.

## 1. Proposed configuration

| Parameter | Recommendation |
|---|---|
| Capacity | 32 KiB |
| Associativity | 8 ways |
| Cache line | 64 B |
| Sets | 64 |
| Minimum page size | 4 KiB |
| Addressing | VIPT, physical tags |
| Write policy | Buffered write-through, no write-allocate |
| VA load probes | 3 per cycle |
| VA store probes | Opportunistic, lower priority |
| PA loads | 3 per cycle, subject to bank conflicts |
| PA stores | 1 per cycle |
| VA probe latency | Fixed 3 cycles from acceptance |
| Tag arrays | 3 probe replicas + 1 maintenance replica |
| Data arrays | 32 independently enabled 1RW banks |
| Data granularity | 16 B per bank access |
| Store buffer | 16 write-combining entries |
| Replacement | Tree-PLRU |
| Miss handling | PL2-owned MSHRs, push refill |
| Coherence | Clean L1 copies, physical-address invalidation |

The geometry matches the default [L1DCacheCL](/home/cp/repo/nova/src/cl/l1dcache.rs#L424). The composed [O3CPU](/home/cp/repo/nova/src/cl/o3_cpu.rs#L639) currently instantiates a smaller 16-set, 4-way configuration.

## 2. Overall architecture

```text
           Load AGU ×3                   Store AGU ×2
                │                             │
                ├────────── DTLB ─────────────┤
                │             │               │
                │ VA          │ PA            │
                ▼             │               │
        ┌─────────────────┐   │               │
        │ Probe admission │   │               │
        └────────┬────────┘   │               │
                 ▼            │               │
        ┌─────────────────┐   │               │
        │ Tag replica 0   │   │               │
        │ Tag replica 1   │   │               │
        │ Tag replica 2   │   │               │
        └────────┬────────┘   │               │
                 ▼            ▼               │
        ┌─────────────────────────┐           │
        │ Physical tag comparison │           │
        │ Hit + way + validity    │           │
        └────────────┬────────────┘           │
                     │                        │
             Fixed-latency response           │
                     │                        │
                     ▼                        ▼
        ┌──────────────────────────────────────────┐
        │                 LSQ                      │
        │   Load entry retains physical hit way    │
        └───────────┬───────────────────┬──────────┘
                    │ PA load ×3        │ PA store
                    ▼                   ▼
          ┌─────────────────┐  ┌─────────────────┐
          │ Data scheduler  │  │  Write-combining│
          │ + way validation│◄─┤  Sbuffer        │
          └────────┬────────┘  └────────┬────────┘
                   ▼                    │
          ┌────────────────────┐        │
          │ 32 × 1RW data RAM  │◄───────┤
          │ Single-way access  │        │
          └────────┬───────────┘        │
                   ▼                    │
          Forwarding / byte merge       │
                   │                    │
                   ▼                    ▼
                 LSQ                   PL2
                                        │
          ┌────────────────────┐        │
          │ Maintenance tags   │◄───────┤
          │ Refill / snoop /   │        │
          │ drain / CBO        │◄── External snoop
          └────────────────────┘
```

There are three independent activities that should overlap every cycle.

- Speculative tag lookup.
- Physical-address data access.
- Store draining, refill and maintenance.

Keeping them independent is important for both throughput and timing.

---

# 3. How VIPT handles VA, PA and external snoops

This part is relatively straightforward if we choose the correct geometry.

For Nova's 50-bit physical address, 64 sets and 64-byte cache lines:

```text
Virtual address

  63                     12 11          6 5             0
 ┌─────────────────────────┬─────────────┬───────────────┐
 │           VPN           │  Set index  │  Line offset  │
 └─────────────────────────┴─────────────┴───────────────┘
              │                   │              │
              ▼                   │              │
             DTLB                 │              │
              │                   │              │
              ▼                   ▼              ▼
 ┌─────────────────────────┬─────────────┬───────────────┐
 │     Physical tag        │  Set index  │  Line offset  │
 └─────────────────────────┴─────────────┴───────────────┘
  49                     12 11          6 5             0

Physical address
```

RISC-V Sv39 preserves the low 12 page-offset bits during translation, as specified in the [RISC-V privileged architecture](https://docs.riscv.org/reference/isa/priv/supervisor.html).

Therefore:

```text
VA[11:0] == PA[11:0]

set_index    = address[11:6]
line_offset  = address[5:0]
physical_tag = PA[49:12]
```

### All request sources use the same cache arrays

| Request source | Set index | Tag comparison | DTLB needed |
|---|---|---|---|
| VA load probe | VA[11:6] | Translated PA[49:12] | Yes |
| VA store probe | VA[11:6] | Translated PA[49:12] | Yes |
| LSQ PA load | PA[11:6] | PA[49:12] | No |
| LSQ PA store | PA[11:6] | PA[49:12] | No |
| PL2 refill | PA[11:6] | PA[49:12] | No |
| External snoop | PA[11:6] | PA[49:12] | No |
| CBO | PA[11:6] | PA[49:12] | No |

**A physical-address request accesses a VIPT cache exactly as it would access a PIPT cache.**

There is no reverse translation, VA search, ASID lookup or synonym directory required.

### Geometry restriction

The critical constraint is:

\[
N_{\text{sets}}\times \text{LineSize}\leq\text{MinimumPageSize}
\]

Equivalently:

\[
\text{CacheCapacity}\leq\text{Associativity}\times 4\text{ KiB}
\]

| Capacity | Associativity | Sets | Alias-safe VIPT |
|---|---:|---:|---|
| 16 KiB | 4 | 64 | Yes |
| **32 KiB** | **8** | **64** | **Yes** |
| 32 KiB | 4 | 128 | No |
| 48 KiB | 12 | 64 | Yes |
| 64 KiB | 8 | 128 | No |
| 64 KiB | 16 | 64 | Yes |

I would preserve this restriction as a construction-time assertion, as Nova already does in [l1dcache.rs](/home/cp/repo/nova/src/cl/l1dcache.rs#L542).

For Nova's latency and power objectives, 32 KiB / 8-way is my preferred starting point.

---

# 4. Tag-array architecture

## 4.1 Replicate tags, share data

With three VA probes per cycle, there are several possible organizations.

| Organization | VA bandwidth | Dynamic power | Area | Recommendation |
|---|---|---|---|---|
| Single banked tag array | Conflict-dependent | Low | Low | Area-oriented |
| Two replicated, banked tags | High | Moderate | Moderate | Alternative |
| Three replicated tags | Three independent reads | Moderate | Higher | **Recommended** |
| Replicate entire cache | Three independent reads | High | Very high | Avoid |

The tag size is small enough to make replication attractive.

For Nova:

```text
Physical tag width = 50 - 12 = 38 bits

One tag array
    = 64 sets × 8 ways × 38 bits
    = 19,456 bits
    = 2.375 KiB
```

Three probe replicas plus one maintenance replica require **9.5 KiB of raw tag storage**, excluding valid bits, protection and SRAM periphery.

This deserves an area review, but each probe activates only one replica.

### Physical organization

```text
                 VA0           VA1           VA2
                  │             │             │
                  ▼             ▼             ▼
              ┌───────┐     ┌───────┐     ┌───────┐
              │ TAG 0 │     │ TAG 1 │     │ TAG 2 │
              │ 1RW   │     │ 1RW   │     │ 1RW   │
              └───┬───┘     └───┬───┘     └───┬───┘
                  │             │             │
                  ▼             ▼             ▼
               Compare       Compare       Compare
                  ▲             ▲             ▲
                  │             │             │
                 PA0           PA1           PA2


       Snoop / drain / refill / CBO / PA fallback
                             │
                             ▼
                         ┌───────┐
                         │ TAG M │
                         │ 1RW   │
                         └───────┘

           Refill tag writes broadcast to all copies
```

I would physically divide each replica into two or four set banks, depending on the SRAM compiler.

For example:

```text
2 banks × 32 rows × 304 bits
```

This shortens the local SRAM access and allows a refill write and a probe read to proceed concurrently when they target different banks.

Keep the following metadata in small flip-flop arrays:

- Valid bits, 512 bits.
- Tree-PLRU, 448 bits.
- In-flight invalidation and replacement hazards.

A snoop invalidation can then clear a valid bit without writing every tag replica.

## 4.2 Handling 1RW read/write conflicts

All replicas must contain the same committed physical tags.

A replacement uses the following sequence:

1. Read the maintenance tag array.
2. Select the victim or existing matching way.
3. Invalidate the victim and block stale accesses.
4. Write the new data and broadcast the tag update to all replicas.
5. Publish the new valid bit once the required writes complete.

A refill write occupies the corresponding 1RW tag bank in every replica. Reject colliding probes **before acceptance**.

A small refill staging buffer provides forwarding while the new line is being installed.

This is much simpler than maintaining independently updated tag replicas with version reconciliation.

---

# 5. Fixed-latency VA probe pipeline

Your clarification makes the probe interface particularly suitable for a deterministic pipeline.

I recommend the following contract.

```text
Probe request
    valid
    ready
    vaddr
    probe_id

Translation leg
    probe_id
    pa_valid
    paddr
    cacheable
    cancel

Probe response
    valid
    probe_id
    hit
    hit_way[7:0]
```

The one-hot `hit_way` can remain internal to the cache/LSQ boundary if preferred.

### Timing proposal

| Stage | Operation |
|---|---|
| C0 | Accept VA, launch tag SRAM and DTLB lookup |
| C1 | Capture tag SRAM output, receive translated PA, perform partial tag comparisons |
| C2 | Reduce comparison results, qualify valid/cacheable state, check invalidation hazards |
| C3 | Deliver hit/miss and one-hot way |

```text
Cycle       0       1       2       3       4       5
          ─────────────────────────────────────────────
Probe A    TAG     CMP1    CMP2    RESP
Probe B            TAG     CMP1    CMP2    RESP
Probe C                    TAG     CMP1    CMP2    RESP
```

Each row represents up to three simultaneous probes.

### Acceptance rules

```text
probe_ready =
    tag_bank_available
    AND translation_pipeline_available
    AND response_slot_reserved
    AND no_blocking_maintenance
```

Once accepted, a probe must never encounter downstream backpressure.

| Event | Fixed-latency result |
|---|---|
| Valid cacheable tag match | Hit |
| Tag mismatch | Miss |
| DTLB miss | Miss/abort |
| Translation fault | Miss/abort |
| NC or IO address | Miss |
| Matching invalidation during lookup | Miss |
| Pipeline squash | Miss/abort |
| Tag bank unavailable before acceptance | Reject request |

A DTLB miss must not leave a speculative cache probe parked for the duration of a page walk.

The translation machinery continues independently. The LSQ can perform a PA lookup when translation eventually completes.

The proposed three-cycle latency assumes the fast DTLB delivers the physical tag in time for C1. If it cannot, the accepted-probe pipeline must use a later fixed deadline or conservatively return a miss when the translation misses that deadline.

### Important implementation detail

Use **three dedicated response lanes**, independent of the ordinary load/store response FIFO.

A shared response FIFO creates variable latency and head-of-line blocking. A fixed pipeline with a reserved consumer slot is both smaller and easier to time.

---

# 6. How to eliminate the second tag lookup

This is where I think Nova has a significant optimization opportunity.

The current [LoadUnit specification](/home/cp/repo/nova/docs/spec/block/LSQv2_LoadUnit_SubBlock_Spec.md#L165) uses `l1_hit` for speculation and subsequently issues a physical-address read. The [DTLBProbe specification](/home/cp/repo/nova/docs/spec/block/DTLBProbeCL_SubBlock_Spec.md#L85) reserves `l1_data`, which currently has no consumer.

I would extend the probe result with the resolved cache way.

```text
VA probe result
    hit
    way_onehot[7:0]
```

The LoadUnit retains that result alongside its resolved physical address.

```text
LSQ load entry
┌──────────────────────────────────────────┐
│ paddr                                    │
│ cflow_hint                               │
│ bank_map                                 │
│ cache_hit                                │
│ cache_way[7:0]                           │
│ cache_way_valid                          │
└──────────────────────────────────────────┘
```

The subsequent PA access becomes:

```text
if cache_way_valid && cache_hit:
    read selected data way
else if confirmed_miss:
    forward to PL2
else:
    perform physical tag lookup
```

This avoids three additional tag read ports for the normal PA load path.

### Preventing a stale way

A replacement or snoop may occur between the probe and the physical load.

For the initial implementation, I recommend a **short-lived way hint**.

- Pass the way through the normal load pipeline.
- Compare intervening replacement/invalidation events against the held set and way.
- Clear the hint on a match.
- Expire the hint on a long park or replay.
- Recheck the physical tags through the maintenance path when the hint expires.

Also check for same-line refill, invalidation and store-forwarding hazards at data access.

This avoids a large associative invalidation structure across the entire LSQ.

The architectural load still requires successful translation, permission checking, ordering checks and forwarding resolution.

---

# 7. Data RAM organization

## 7.1 Recommended 32-bank organization

Nova has 128-bit vector data paths and 16-byte `bank_map` beats. I would design around 16-byte physical data sectors.

```text
64-byte cache line

┌────────────┬────────────┬────────────┬────────────┐
│ Sector 0   │ Sector 1   │ Sector 2   │ Sector 3   │
│ 16 bytes   │ 16 bytes   │ 16 bytes   │ 16 bytes   │
└────────────┴────────────┴────────────┴────────────┘
```

A straightforward first organization is:

```text
8 ways × 4 sectors × 64 sets × 128 bits
```

Physically:

```text
             Sector 0   Sector 1   Sector 2   Sector 3

Way 0          RAM        RAM        RAM        RAM
Way 1          RAM        RAM        RAM        RAM
Way 2          RAM        RAM        RAM        RAM
Way 3          RAM        RAM        RAM        RAM
Way 4          RAM        RAM        RAM        RAM
Way 5          RAM        RAM        RAM        RAM
Way 6          RAM        RAM        RAM        RAM
Way 7          RAM        RAM        RAM        RAM
```

Each RAM is:

```text
64 rows × 128 bits
1RW
16 byte-write enables, if available
```

Total capacity is exactly 32 KiB.

An ordinary aligned scalar load activates one 128-bit SRAM. A full-line refill activates four SRAMs.

## 7.2 Hash the physical bank placement

A simple way/sector organization can have poor behavior when consecutive cache lines occupy the same way.

I would introduce a static set-dependent permutation.

One possible mapping is:

```text
set    = address[11:6]
sector = address[5:4]

group = way XOR set[2:0] XOR zero_extend(set[5])
slice = sector XOR set[4:3]

bank = {group, slice}
row  = set
```

This is a physical placement permutation. It does not change the logical cache index or associativity.

I checked this mapping across all 2,048 sectors of the proposed cache. Every sector maps to a unique `(bank, row)` pair, and every cache line occupies four distinct banks.

The XOR terms that depend only on address bits can be calculated before the tag comparison finishes.

### Expected conflict rate

For three independently distributed single-sector reads, assuming distinct rows and no writes:

| Banks | Probability all three proceed | Average reads granted per cycle |
|---:|---:|---:|
| 8 | 65.63% | 2.641 |
| 16 | 82.03% | 2.816 |
| **32** | **90.82%** | **2.907** |
| 64 | 95.36% | 2.953 |

These are analytical estimates. Actual workload behavior depends on strides, way placement, vector accesses and write traffic.

I would also implement **same-sector read multicast**. If two loads request the same physical sector, read the SRAM once and distribute the result to both lanes.

## 7.3 Vector and unaligned accesses

Nova's `bank_map` is important here. It can describe bytes at unrelated offsets within one cache line, as defined in the [LSQv2 specification](/home/cp/repo/nova/docs/spec/block/LSQv2_Block_Spec.md#L373).

A 16-byte vector beat can therefore require multiple physical sectors.

The data scheduler should derive a four-bit sector mask from the byte map.

| Access | Physical sectors |
|---|---:|
| Aligned scalar load | 1 |
| Scalar crossing a sector | 2 |
| Aligned 16-byte vector load | 1 |
| Unaligned vector load | 1–2 |
| Sparse vector cflow | 1–4 |
| Full-line refill | 4 |

For the first implementation, grant all required banks together or reject the PA request and retry through Nova's existing cacheable-load park mechanism.

This avoids introducing partial-read tracking for relatively uncommon conflicts.

---

# 8. Write-through design

I would preserve Nova's existing buffered write-through architecture.

```text
       Physical store from PSQ
                  │
                  ▼
        ┌─────────────────────┐
        │ 16-entry Sbuffer    │
        │                     │
        │ PA line address     │
        │ 64 B data           │
        │ 64-bit byte mask    │
        │ Ordering metadata   │
        └──────────┬──────────┘
                   │
          Combined masked drain
                   │
            ┌──────┴───────┐
            ▼              ▼
           PL2       L1D update on hit
```

### Store policy

| Operation | Behavior |
|---|---|
| Cacheable store hit | Absorb into Sbuffer |
| Cacheable store miss | Absorb into Sbuffer |
| Same-line store | Merge bytes |
| Sbuffer drain | Send masked line to PL2 |
| Drain hits L1 | Update resident data |
| Drain misses L1 | No allocation |
| NC/IO store | Ordered bypass |
| Eviction | Clean drop |

This has several benefits.

- No tag lookup on the ordinary store-absorption critical path.
- No data SRAM write for every individual store.
- Multiple stores to the same line can combine.
- Fewer conflicts with demand loads.
- No L1 dirty eviction traffic.

### Store-to-load forwarding

Every load must observe the freshest applicable bytes.

```text
Highest priority

    Older pending PSQ stores
    Accepted same-cycle Sbuffer store
    Existing Sbuffer bytes
    Pending drain bytes
    Staged refill / resident cache data

Lowest priority
```

The overlay is byte-granular and age-qualified where required.

For power, implement Sbuffer address/mask matching separately from its data storage. Activate the matching data segment only when a forwarding match exists.

If the Sbuffer fully covers a load, the data SRAM access can be suppressed when the forwarding result is available early enough.

### 1RW store updates

If SRAM byte-write enables are available, use masked writes directly.

Otherwise, partial updates require a read-modify-write sequence. Keep the pending drain data forwardable until the update completes, and prevent a stale update from overwriting a subsequently replaced line.

The availability of byte-write enables is one of the most important SRAM compiler details for this design.

---

# 9. External snoop architecture

I recommend placing the coherence serialization point at PL2, with L1D holding clean copies.

```text
            External coherent fabric
                       │
                       ▼
               ┌───────────────┐
               │ PL2 coherence │
               │ controller    │
               └───────┬───────┘
                       │ Physical line address
                       ▼
               ┌───────────────┐
               │ L1D snoop     │
               │ queue         │
               └───────┬───────┘
                       │
            ┌──────────┴──────────┐
            ▼                     ▼
      Maintenance tags       Pending state
            │              Sbuffer / refill
            ▼                     │
      Invalidate line             │
            │                     │
            └──────────┬──────────┘
                       ▼
             LSQ release notification
                       │
                       ▼
                  Snoop ACK
```

## 9.1 Snoop lookup

Suppose the external snoop carries a physical address.

```text
snoop_set = snoop_pa[11:6]
snoop_tag = snoop_pa[49:12]
```

Read the maintenance tag replica and perform the eight-way physical tag comparison.

On an invalidating hit:

```text
valid[snoop_set][hit_way] = 0
```

No data RAM access is normally necessary for a clean invalidation.

The maintenance replica allows an ordinary snoop lookup to overlap three VA probes.

## 9.2 The important corner cases

**Write-through does not eliminate coherence hazards.** The Sbuffer can contain newer bytes than PL2 currently holds.

| Snoop conflicts with | Required action |
|---|---|
| Resident clean line | Invalidate and notify LSQ |
| In-flight VA probe | Suppress stale hit |
| PA load awaiting data | Kill/replay if ordered after invalidation |
| Pending refill | Cancel or suppress stale installation |
| Pending Sbuffer bytes | Serialize with PL2 coherence ordering |
| Pending drain | Resolve ordering before acknowledging |
| LR/SC reservation | Clear matching reservation |
| Executed speculative load | Notify RAR machinery |

For a conflicting buffered store, PL2 must establish whether the local store is ordered before or after the snoop. Drain older stores as required by that ordering, or retain younger stores for a later write transaction.

**Never silently discard buffered stores because an external snoop invalidated the resident cache line.**

I would use a small physical-line hazard table or the outstanding snoop queue itself to block conflicting accesses until the operation reaches its serialization point.

Nova already has an `evict_notify → CacheCtrl → snoop_inv` path for LSQ release and reservation tracking in [cache_ctrl.rs](/home/cp/repo/nova/src/cl/cache_ctrl.rs#L4) and [core_adapter.rs](/home/cp/repo/nova/src/cl/lsq_v2/core_adapter.rs#L2067). Reuse that path for the architectural notification, with an explicit external snoop request/acknowledgement interface added at the cache hierarchy.

The exact snoop response and data obligations will depend on the future external coherence protocol.

---

# 10. Arbitration policy

There should be independent tag and data arbiters.

### Tag resources

| Priority | Operation |
|---:|---|
| 1 | Mandatory snoop/maintenance progress |
| 2 | Refill tag installation |
| 3 | VA load probes |
| 4 | PA fallback lookup |
| 5 | Opportunistic VA store probes |

The maintenance replica handles maintenance traffic independently whenever possible. Priority applies only on a resource conflict.

### Data resources

| Priority | Operation |
|---:|---|
| 1 | Previously reserved operations |
| 2 | Aged refill or store drain |
| 3 | Demand PA loads |
| 4 | Normal refill installation |
| 5 | Normal Sbuffer drain |

Provide starvation protection for refills and drains. If the Sbuffer approaches full occupancy, boost drain priority.

Do not allow a conflict on one data bank to stall every load port.

---

# 11. High-frequency timing considerations

At your **8–10 FO4** target, approximately 5–8 FO4 remains for logic after register overhead.

A conventional fully parallel eight-way cache access is challenging.

```text
SRAM read
    → physical tag compare
    → hit reduction
    → 8:1 data selection
    → forwarding
    → alignment
```

Approximate individual costs under Nova's hardware design guidelines are:

| Operation | Approximate FO4 |
|---|---:|
| Small SRAM access | 5–8 |
| 38-bit equality | 7 |
| Eight-way OR reduction | 3 |
| Eight-way data mux | 6 |
| Two-input forwarding mux | 2 |
| Register overhead | 2–3 |

These estimates motivate splitting tag comparison and removing the eight-way data mux from the common load path.

### Proposed high-frequency pipeline

| Cycle | Tag/translation path | Data path |
|---|---|---|
| C0 | VA launch, tag SRAM, DTLB | |
| C1 | Partial physical tag comparison | Prepare bank-address terms |
| C2 | Hit reduction and qualification | Prepare forwarding queries |
| C3 | Fixed probe response | PA request, bank selection and arbitration |
| C4 | Next probes proceed independently | Selected-way SRAM read |
| C5 | | Return routing and forwarding |
| C6 if required | | Alignment and writeback |

This is a preliminary timing partition. Macro timing, interconnect and placement must determine the final stage boundaries.

### If lower load-use latency is required

I would investigate a **small way predictor** as a second optimization.

- Predict one way during VA generation.
- Read only that way's data in parallel with translation and tag lookup.
- Verify the prediction against the physical tags.
- On a wrong prediction, issue the resolved-way data access.
- Disable speculative data reads on low-confidence predictions.

This can reduce common-case latency while retaining much of the single-way energy advantage.

I would evaluate the basic tag-first design before committing to prediction hardware, especially because Nova's speculative probe currently supplies only the hit indication to the LoadUnit.

---

# 12. Power optimization priorities

I would prioritize these optimizations in order.

| Priority | Optimization | Expected benefit |
|---:|---|---|
| 1 | Single-way data read | Avoid activating eight ways |
| 2 | Tag-only VA probe | Eliminate speculative data-array activity |
| 3 | Reuse resolved way on PA access | Eliminate repeated tag lookup |
| 4 | Sector-level SRAM enables | Avoid reading an entire 64 B line |
| 5 | Sbuffer write combining | Reduce array writes and PL2 traffic |
| 6 | Same-sector multicast | Avoid duplicate SRAM reads |
| 7 | Separate valid bits | Cheap invalidation |
| 8 | Idle-bank clock gating | Reduce switching activity |
| 9 | Forwarding-based read suppression | Avoid unnecessary cache reads |
| 10 | Confidence-gated way prediction | Reduce latency selectively |

For a common scalar access, the raw data-array activation comparison is:

| Organization | Data bits activated |
|---|---:|
| Eight ways, entire cache line | 4,096 |
| Eight ways, 16 B sector | 1,024 |
| **One way, 16 B sector** | **128** |
| Fully forwarded load | 0, if detected early |

This is an array-activity comparison. It does not imply an equivalent reduction in total cache energy, which also includes tags, routing, peripheral circuitry and forwarding logic.

---

# 13. Changes needed in the current Nova model

After examining the repository, I found several areas that should be addressed when implementing this architecture.

| Current implementation | Proposed change |
|---|---|
| [Probe tracking](/home/cp/repo/nova/src/cl/l1dcache.rs#L783) records the VA index | Launch an actual modeled tag SRAM access |
| [PA probe leg](/home/cp/repo/nova/src/cl/l1dcache.rs#L1158) performs tag and data lookup | Compare previously read physical tags |
| [Probe response drain](/home/cp/repo/nova/src/cl/l1dcache.rs#L1509) limits responses to one per cycle | Three independent fixed-latency responses |
| Shared response FIFO | Separate probe response pipeline |
| [VA probe interface](/home/cp/repo/nova/src/cl/types.rs#L622) returns data and hit | Add resolved-way information and transaction identity |
| [LSQ adapter](/home/cp/repo/nova/src/cl/lsq_v2/core_adapter.rs#L3104) binds probe outputs to a sink | Connect the actual L1D probe path |
| [LSQ adapter](/home/cp/repo/nova/src/cl/lsq_v2/core_adapter.rs#L1903) synthesizes a probe miss | Consume real probe responses |
| [DTLB probe emission](/home/cp/repo/nova/src/cl/lsq_v2/dtlb_probe.rs#L264) ignores failed probe calls | Explicit acceptance and retry handling |
| Unrestricted array reads in the CL model | Model physical 1RW bank contention |
| Existing release notification | Add external snoop request, serialization and ACK |

One additional detail is important. Use `(is_sq, tlb_hint)` or an equivalent unique transaction identity for probe matching, preserving Nova's existing lifetime rules. The routing tag alone cannot distinguish all simultaneous requests.

---

# My final recommendation

I would freeze the following architectural decisions first.

1. **32 KiB, 8-way, 64-set alias-safe VIPT.**
2. **Three independent VA tag-probe lanes with fixed three-cycle responses after acceptance.**
3. **A separate physical maintenance tag replica.**
4. **Tag-only speculative probes carrying a resolved way to the LSQ.**
5. **One shared 32-bank data array with independently enabled 1RW SRAMs.**
6. **Buffered write-through with write combining, update-on-drain and no store allocation.**
7. **Physical-address snoops serialized through PL2, with clean L1 invalidation.**
8. **Per-lane rejection and retry before acceptance, with no variable-latency accepted probes.**

The most valuable optimization for Nova is **carrying the resolved cache way from the VA probe into the PA load pipeline**. It allows the three speculative probes and three physical load accesses to overlap without requiring six tag read ports or replicated data arrays.

The remaining design decisions I would leave open until SRAM characterization are the tag banking factor, 16 versus 32 physical data banks, and whether way prediction earns its additional power and complexity.

This is a proposed microarchitecture. I have not modified the repository or performed SRAM synthesis or workload-level power measurements.

---

## Latency addendum

**Design proposal, 2026-12-29.** For ordinary cacheable loads, predict one data way from the VA and launch the PA read as soon as translation permits. Keep a fixed three-cycle probe response. A correct prediction moves the data read earlier. The physical tag comparison still determines the hit. The timing targets below start at probe acceptance and exclude address generation.

### Current Nova wiring

Source snapshot `4120066`. The composed CPU has two paths.

| Path | What happens today |
|---|---|
| Scalar | The [adapter](../../src/cl/lsq_v2/core_adapter.rs#L1290) sends a translation request. The [CPU bridge](../../src/cl/o3_cpu.rs#L386) routes it to the MMU and returns the translation to the LSQ. The [LQ records the PA](../../src/cl/lsq_v2/core_adapter.rs#L2683). A later [ready-load scan](../../src/cl/lsq_v2/core_adapter.rs#L1476) checks older stores and can forward. Otherwise an eligible load sends a [separate PA read](../../src/cl/lsq_v2/core_adapter.rs#L1603) through the bridge to L1D. |
| LSQv2 vector | The [adapter routes vector uops through the subsystem](../../src/cl/lsq_v2/core_adapter.rs#L2219). The [probe outputs terminate at a sink](../../src/cl/lsq_v2/core_adapter.rs#L3103) and the [adapter supplies a synthetic miss](../../src/cl/lsq_v2/core_adapter.rs#L1894). The [s2 PA request](../../src/cl/lsq_v2/load_unit.rs#L1051) reaches L1D through the [adapter queue](../../src/cl/lsq_v2/core_adapter.rs#L1152). |

The [existing LSQv2 specification](../spec/block/LSQv2_LoadUnit_SubBlock_Spec.md#L44) separates [`VAProbePA`](../../src/cl/types.rs#L629) from [`LoadToDCacheReq`](../../src/cl/types.rs#L2326). The proposed interface below removes that duplication.

Three structural changes matter before measuring way prediction.

1. The composed [MMU accepts one D-side request](../../src/cl/mmu.rs#L760) and [returns one D-side response](../../src/cl/mmu.rs#L790) per cycle. Provide three load-side fast translation lanes, with three result paths. A small replicated first-level DTLB can share the existing slower translation machinery. Coordinate fill and invalidation across copies. Reject before acceptance on a conflicting 1RW update. Budget store translations separately.
2. The scalar adapter currently selects at most two ready load entries per cycle. Replace that serial dependency on the ready-load scan with three pipelined load lanes. Let cache access proceed in parallel with older-store queries. Keep the forwarding, ordering, fault and replay checks on completion.
3. [DTLBProbeV2CL](../../src/cl/lsq_v2/dtlb_probe.rs#L438) currently joins translation with probe completion. Fork the fast translation result directly to L1D and the LSQ. Keep the final hit/abort response separate. Waiting for the join before issuing the PA read defeats the overlap. Keep the [queued bridge](../../src/cl/o3_cpu.rs#L396) off the fixed-latency path.

### One load transaction

For each of the three load lanes, the **VA probe is the prologue of the PA read**. The LSQ supplies the load metadata once. On a translation hit, the DTLB broadcasts the same PA and attributes to the LSQ and the L1D demand lane. L1D combines these fields with the registered prologue. That operation is the speculative PA read. It also supplies the physical tag for verification. Remove the dedicated `VAProbePA` port and the duplicate s2 load issue for this pass.

```text
C0  LSQ load lane ──┬── VA + VM context ─────────────► fast DTLB
                   └── VA + ID + size/byte map ─────► L1D tag and μTag read

C1  fast DTLB ─────┬── PA + attributes or fault ────► LSQ resolution and checks
                   └── same result ─────────────────► L1D PA read continuation

C3  L1D ────────────── fixed hit/miss ──────────────► LSQ speculative wake control
C4+ L1D ────────────── verified data or completion ─► LSQ demand response
```

At C0, jointly admit the DTLB lookup and L1D prologue. Reserve a C1 continuation slot on the same lane, a C3 status slot and capacity to hold a pending demand if data banks conflict. If capacity is unavailable, reject before C0 acceptance. C1 has no independent ready signal. Preserve each lane's position, including bubbles, so consecutive loads cannot consume one another's translation. Retain the transaction ID for later data, replay and squash handling.

| C1 outcome for an accepted prologue | L1D action | LSQ action |
|---|---|---|
| Valid PA, ordinary cacheable load | Consume the PA once, compare physical tags and schedule the predicted data way. | Run forwarding and ordering checks in parallel. |
| Live lane, no PA and no fault at the fixed deadline | Cancel locally, release the demand reservation and return miss at C3. No refill or data response. | Treat as a fast DTLB miss. Keep the walk alive and retry after resolution. |
| Translation fault or squash | Abort with miss at C3. Suppress the demand. | Take the fault or discard the killed pass. |
| Valid PA with NC, IO or restricted attributes | Consume the attributes and suppress speculative data access. Return miss at C3. | Use the appropriate ordered PA path. |
| Valid PA, bank conflict or wrong way | Preserve the verified C3 status. Retry the data access locally. | Keep one outstanding demand and correct any premature wakeup. |

The implicit miss rule requires a fixed, lossless fast DTLB interface. The current queued MMU path cannot distinguish a delayed hit from a miss by silence. If that transport stays, convey an explicit fast miss on the translation result. No separate PA probe or probe-cancel transaction is needed. A walk completion must never enter a newer prologue's C1 slot.

Full forwarding and an ordering hold can suppress downstream work after the PA arrives. Neither suppresses the PA continuation. For each admitted cacheable PA demand, retire its response credit exactly once, including when the LSQ discards the result or L1D returns a completion without data. A forwarded load must not complete twice. PA-only retries without a live prologue use the physical lookup path. Stores, maintenance and snoops remain independent physical operations.

### Zen 4 precedent and Nova predictor

AMD describes a linear-address microtag that selects a single L1D way before translation finishes. A prediction can be wrong in either direction. See [AMD Software Optimization Guide for the AMD Zen4 Microarchitecture, publication 57647, pp. 18–19](https://www.numberworld.org/blogs/2024_8_7_zen5_avx512_teardown/57647_zen4_sog.pdf#page=18). The following organization and schedule are proposals for Nova.

* Index by `VA[11:6]`. Compare eight 8-bit fingerprints of the virtual page number in parallel. Fold in a translation-context discriminator to reduce interference. Gate matches with predictor-valid and line-valid. Exactly one match selects a candidate. Zero or multiple matches use the resolved physical way.
* Use one 1RW predictor copy per VA load lane. Three copies of 64 sets × 8 ways × 8 bits cost 1,536 bytes of fingerprints. Shared predictor-valid state adds 512 bits. Clear on replacement or invalidation. Compare all physical tags on every accepted probe, including a predictor miss. Two VAs mapping to the same PA can use different fingerprints and still hit the same line.
* [PL2RefillPush](../../src/cl/types.rs#L2441) carries only a PA and data. Initially train on the first verified demand hit to an untrained line. For first-reuse latency, evaluate carrying the initiating fingerprint through the PL2 miss entry to the push. A PA alone cannot reconstruct it. Broadcast updates in idle 1RW slots and discard stale training on replacement. Suppress prediction on a predictor write conflict. Keep the physical tag probe running.
* Start with single-sector scalar loads. Use the known sector and predecode set-dependent bank permutations during translation. Retain the full `bank_map` path for sparse or multi-sector accesses. A PA-only access or external snoop needs no microtag.

### Proposed timing and acceptance

| Cycle | Probe and translation | Speculative demand |
|---|---|---|
| C0 | Reserve response, launch DTLB, physical-tag SRAM and microtag SRAM in parallel. | Capture identity, byte selection and sector predecode. |
| C1 | On a fast translation, start physical tag comparison and compare microtags in parallel. | Send PA and attributes directly to the demand lane. Start PSQ, Sbuffer and ordering checks. |
| C2 | Finish tag equality, validity and hazard checks. | Arbitrate the predicted bank for an eligible PA read. Suppress known kills, full forwards and disallowed accesses. |
| C3 | Return the fixed hit/miss with resolved way. | Read the granted 1RW bank. Cancel a known wrong grant if timing permits. Otherwise discard its output. Start recovery arbitration for a missed prediction. |
| C4 | | Route verified data, apply forwarding and qualify completion. Allow another stage if routing or alignment requires it. |

The baseline in §11 arbitrates in C3 and reads in C4. This schedule moves both operations one cycle earlier. A C2 SRAM launch could save a second cycle only if the C1 predictor comparison, arbitration and bank enable fit together. At 8–10 FO4 including registers, budget roughly 5–8 FO4 for logic. An 8-bit equality alone costs about 4 FO4. Keep arbitration separate initially. A two-cycle **verified** probe also needs the full PA compare, way reduction and qualification to meet that deadline. A microtag alone cannot establish that result.

### Response and recovery rules

* Reserve one response lane at C3 for each accepted C0 probe. A rejected probe has no response. A late translation, fault, squash or invalidation returns a miss with an internal abort indication at C3. Keep that outcome distinct from a verified physical miss. A probe never requests a refill.
* Identify both legs and the eventual demand response with the same live transaction. Preserve the LSQv2 hint and fragment lifetime. The current [scalar request](../../src/cl/lsq_v2/core_adapter.rs#L1606) uses a sequence number as its hint. Map that identity explicitly when unifying the paths. Retain killed slots until outstanding replies are consumed.
* A bank conflict, absent prediction or wrong way can coexist with a **probe hit**. Report the physical result on time. Read the verified way when granted, rechecking invalidation and replacement. Do not send a second demand request or allocate an MSHR for a prediction failure.
* Only C0 can reject the paired load. After a valid cacheable C1 continuation, L1D owns the one eventual response and any local retry. Keep `hit` and `data_on_time` independent. Use the latter to qualify [early wakeup and NACK](../spec/block/LSQv2_LoadUnit_SubBlock_Spec.md#L245). Never broadcast unverified data to dependents.
* Only an authorized cacheable demand with a confirmed physical miss and uncovered bytes may send one PL2 request. Recheck staged refills and buffered writes. Preserve the ordered path for NC, device, exclusive and maintenance operations. Apply existing RAW/RAR recovery to unresolved older dependencies. Reject stale data across snoops, replacements or conflicting writes.

### Evaluation

Compare three configurations under the same 1RW port constraints. First measure tag-first access, then early PA issue with resolved-way reads, then early PA issue with microtags. Measure dependent pointer-chase latency from AGU issue to consumer use, three-lane throughput, accepted-probe response deadlines, correct unique predictions on physical hits, wasted sector reads, bank retries, NACKs and energy per completed load. Exercise synonyms, context changes, a predicted hit with a physical miss, partial forwarding, a simultaneous refill and snoop, delayed translation and a killed request followed by slot reuse. A useful assertion is that each accepted probe produces exactly one result three cycles later regardless of demand-port occupancy.
