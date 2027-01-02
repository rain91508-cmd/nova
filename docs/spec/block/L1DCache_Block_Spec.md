# L1DCache — Level 1 data cache

All statements in this file are requirements. The project dictionary defines the terms in the prose. Tables, formulas and identifiers specify exact values.

## 0. Concepts and invariants

L1DCache serves the load and store queues. It uses virtual indexing and physical tags (VIPT).
It provides buffered write-through to PL2. PL2 owns miss tracking and coherence.

### 0.1 Addressing

A cacheable request names bytes in one physical cache line. The LSQ splits cacheable transfers at line boundaries.
An independent uncached access preserves the authorized span under PL2 §6.1.
Each fragment has its own translation. The following expressions use the parameters in §7.

| Field | Expression | Default bits |
|---|---|---|
| Line offset | `a[OffsetWidth-1:0]` | `[5:0]` |
| Set index | `a[OffsetWidth+IndexWidth-1:OffsetWidth]` | `[11:6]` |
| Physical tag | `pa[PAWidth-1:OffsetWidth+IndexWidth]` | `[49:12]` |
| Line address | `pa & ~(CacheBlkSize-1)` | `{pa[49:6], 6'b0}` |
| Sector index | `a[OffsetWidth-1:log2(SectorBytes)]` | `[5:4]` |

The VA prologue selects the set with the virtual address. Every physical access selects the same set with the physical address.
This rule includes stores, retries, fills, maintenance and snoops. These accesses need no reverse translation.
The PA continuation preserves the page offset of the prologue.

### 0.2 Invariants

* At most one valid way holds a physical line. Synonyms share that way.
* No way holds dirty state or translation permissions. The Sbuffer holds outstanding writes.
* Only a PL2 line fill can allocate a way. A store miss cannot allocate one.
* Each RAM has one port (`1RW`). In one cycle each RAM accepts one read, one write or no operation.
* A prediction cannot authorize an access, establish a physical hit or supply unverified data to a consumer.
* A VA prologue has no effect on PL2. Only the associated demand can cause a load request to PL2.

### 0.3 Transfer rules

An ordinary transfer occurs at a clock edge with both `valid` and `ready` high. A stalled source keeps its payload stable through acceptance.
The status and the reserved PA continuation transfer at their fixed edges without a ready signal.
An input refusal creates no state or response. Each lane has independent acceptance.

The load key is `(tid, cflow_hint)`. For loads, `cflow_hint = tlb_hint = lrq_idx`.
The fields `idx` and `is_frag1` route the result. The store key is `(tid, idx, is_frag1)` for one outstanding store beat.
The sender retains each key until all required status, translation and data responses return. A squash does not permit early reuse.

## 1. Interfaces and signals

The widths below count transfers per cycle. Each port has width one unless its row gives another width.
The value `R` denotes `DcacheReadPorts`. A byte at offset zero occupies the least significant eight bits.

### 1.1 LSQ input `lsq_dcache_va_probe_req`

`R × (tid, order, idx, is_frag1, cflow_hint, vaddr, size, use_bank_map, bank_map)`

The VA prologue starts one speculative load. The LSQ presents the same address and identity to the fast DTLB.
The field `tid` is the hart identity. The field `order` is the per-hart order position.
One LSQ allocator assigns the order position. The position is comparable across the paired, independent and store streams.
Positions start at 1. The value 0 means unordered.
The LSQ permits speculative access before it offers the prologue.

The DTLB receives the translation context and access class from the LSQ.
Scalar and vector loads share the lanes. Store address translation needs no load lane.
The lane follows §3.3 for joint acceptance.

### 1.3 LSQ output `lsq_dcache_va_probe_resp`

`R × (valid, tid, idx, is_frag1, cflow_hint, hit, data_on_time)`

Every accepted prologue has one status slot on its lane at `C3`. The LSQ consumes that slot unconditionally.
The status carries no load data. A bubble has `valid = 0`.

The field `hit` reports the verified line lookup in §3.1.
The field `data_on_time` reports a reserved fast return at `C4`.
A late kill or invalidation can revoke the use of that return.

### 1.4 PA input `lsq_dcache_load_pa_req`

| Form | Payload | Acceptance |
|---|---|---|
| PA continuation | `(space, pa_valid, paddr, memory_type)` | Reserved lane at `C1` |
| Independent PA read | `(lane, space, tid, order, idx, is_split, is_frag1, cflow_hint, paddr, size, use_bank_map, bank_map, memory_type, excl)` | Ordinary handshake on an unreserved lane |

The forms share `R` lanes. The field `space` is the address space of the line key. Value 0 is the secure space. Value 1 is the non-secure space. The DTLB returns the translation to the LSQ.
The LSQ drives the speculative PA read on the lane that accepted the VA prologue.
L1DCache has no direct DTLB result port.

The lane and reserved edge identify the prologue. The LSQ preserves its load key and byte selection.
L1DCache combines the forwarded PA and type with the metadata from §1.1. A valid cacheable continuation supplies the physical tag and starts the demand.
No separate PA probe or probe cancellation port exists. The LSQ sends no second PA read for the same cacheable attempt.

An independent PA read has no prologue or status slot. It serves a resolved retry or an authorized uncached, exclusive or ordered access.
The field `lane` names one of the `R` shared lanes. A lane is reserved from prologue acceptance through its status slot.
The ready signal of a reserved lane is low. A refusal creates no state or response. The sender keeps the payload stable and presents it again.
The LSQ defers device and exclusive operations until the order rules permit access.
The LSQ sets `excl` for a noncacheable exclusive read. The system monitor supplies the exclusive verdict.

### 1.5 LSQ input `lsq_dcache_store_pa_req`

`(space, tid, order, idx, is_split, is_frag1, phys_addr, size, data, use_bank_map, beat_data, bank_map, memory_type, barrier, cbo_type, excl, amo_op)`

The PSQ supplies stores in program order after the store issue gates permit them.
The address is physical. The field `barrier` marks a store with release order. The field `order` is the per-hart order position. The field `tid` is the hart identity. The order position identifies an operation across the load and store streams.
The field `excl` selects an exclusive store (cacheable coherent SC or NC system-monitor SC). The 4-bit field `amo_op` (`0 = none`) selects a ROB-head coherent atomic RMW at the coherence serialization point. Older overlapping Sbuffer bytes drain or merge before an atomic or exclusive transaction.

### 1.6 LSQ output `lsq_dcache_load_resp`

`R × (tid, idx, is_frag1, cflow_hint, data, beat_data, fault, exok, retry)`

Each accepted demand has one response. A status transfer does not discharge this obligation.
A local success clears `fault` and `retry`.
The field `exok` has meaning only for an exclusive request.

A successful scalar result has the requested bytes at the low end of `data` and zeros above them.
A mapped result uses §3.1. A fault or `retry` supplies no usable data.

The LSQ reissues a live retry after the old echo returns. The LSQ discards the echo of a killed pass.

### 1.7 LSQ output `lsq_dcache_store_resp`

`(tid, idx, is_frag1, fault, exok, amo_old_data)`

Each accepted store has one response. Section §3.2 defines the completion event. For an atomic request (`amo_op != 0`), `amo_old_data` carries the 64-bit pre-update value from the coherence serialization point.
A store response does not certify that all prior writes reached PL2.

### 1.8 PL2 output `l1d_pl2_load_req`

`R × (tid, order, idx, is_split, is_frag1, cflow_hint, phys_addr, size, use_bank_map, bank_map, memory_type, excl, want_refill)`

The ordinary port carries the physical demand and its original byte selection.
For a paired load, the demand carries the `order` of the §1.1 prologue.
For a paired load, L1DCache offers the eligible PA read to PL2 under PL2 §1.1.
The offer uses the LSQ payload on the same edge. PL2 refusal cannot stall the PA read.
The field `want_refill` is one only for the cacheable miss in §3.1.

### 1.9 PL2 input `l1d_pl2_load_resp`

`R × (tid, idx, is_frag1, cflow_hint, phys_addr, size, use_bank_map, bank_map, data, beat_data, fault, exok)`

PL2 returns one result per accepted load. PL2 preserves the key, address and byte selection through miss coalescence.

### 1.10 PL2 output `l1d_pl2_store_req`

| Operation | Payload |
|---|---|
| Drain write | `(tid, order, barrier, line_addr, line_data, line_mask, size=CacheBlkSize, cbo_type=NONE, memory_type=CACHEABLE)` |
| Ordered store or maintenance | Store fields from §1.5, including `tid`, `order` and `barrier`, with `line_mask = 0` |

A drain write carries the youngest absorbed store identity. The field `barrier` marks an ordered entry. A drain write has one mask bit per byte. A set bit selects the corresponding byte of `line_data`.
PL2 accepts the selected bytes as one write. It returns no store response for this transfer.

### 1.11 PL2 input `l1d_pl2_store_resp`

`(tid, idx, is_frag1, fault, exok, amo_old_data)`

PL2 returns one result for each ordered store, coherent atomic, or maintenance transfer on §1.10. For an atomic request (`amo_op != 0`), `amo_old_data` holds the 64-bit pre-update value from PL2.

### 1.12 PL2 input `pl2_refill_push`

`(line_addr, line_data)`

The push supplies one aligned physical line. It has a handshake independent of §1.9.
PL2 preserves the byte order in §3.9 across both interfaces.

### 1.13 CacheCtrl input `cache_ctrl_cmd`

`(space, op, line_addr, tag)`

The command names an aligned physical line. The operation is `INVAL`, `CLEAN` or `FLUSH`.
The command tag identifies the command until acknowledgment.

### 1.14 CacheCtrl output `cache_ctrl_ack`

`(tag)`

L1DCache returns the command tag once after the local operation in §3.6.

### 1.15 CacheCtrl output `evict_notify`

`(space, line_addr, snoop_id)`

CacheCtrl routes each physical departure to the LSQ release path. The event follows §3.7.
The `snoop_id` field identifies a departure that a snoop caused. A plain departure carries the no-acknowledgment identity.
CacheCtrl uses the identity to return the LSQ acceptance acknowledgment to PL2 for a snoop departure.
The port transfers at most one notice in each cycle. CacheCtrl backpressures the port when its release queue has no room.
A refused notice stays at the head of the notice queue in §2.6. Its payload does not change. No notice drops.

### 1.16 Observation method `peek_line`

The method returns `(line_data, cover_mask)` for the physical line that contains the supplied address.
The mask has one bit per known byte. The method returns no value if the mask is zero.
The observer uses §3.9 and reads PL2 only for the remaining bytes.
The method changes no state and consumes no RAM port.

### 1.17 Status output `sbuf_empty`

This combinational bit is one if and only if the Sbuffer has no live entry.
The LSQ includes the complement of this bit in `has_stores_to_wb`.

### 1.18 PL2 snoop input and output

| Port | Payload |
|---|---|
| `snoop_inv_req` | `(space, line_addr, snoop_id, event)` |
| `snoop_inv_ack` | `(snoop_id, departed)` |

PL2 requests invalidation at the physical line address. PL2 supplies any external data response.
The acknowledgment carries no line data. The order follows §3.10.
The `event` field is one when PL2 waits for the LSQ acceptance acknowledgment of the departure event.
A downgrade departure with `event = 0` carries the no-acknowledgment identity on its notice.

## 2. Internal data structures

### 2.1 Tag and data arrays

Each load lane has a tag replica. A maintenance replica serves physical lookups, drains, fills, commands and snoops.

Each replica has two RAM banks. The low set bit selects the RAM bank. The other set bits select the row.
One row holds all physical tags of a set. All replicas share the valid bits in registers.

The data array has `Assoc × SectorsPerLine` RAM banks. Each row holds one sector.
The following mapping uses the default geometry. Here `s` is the set, `w` is the way and `q` is the sector index.

```text
group = w XOR s[2:0] XOR zero_extend(s[5])
slice = q XOR s[4:3]
bank  = {group, slice}
row   = s
```

For other geometries, the mapping is `bank = w × SectorsPerLine + q`, `row = s`.
The line fill selects all sectors of one way. A read activates only the RAM banks for its requested sectors.

### 2.2 Replacement state

Each set has a binary tree with `Assoc - 1` direction bits.
A victim search selects the lowest invalid way first. For a full set the search follows the bits from the root.
A zero selects the left child. A touch points each bit on the path away from the selected way.

Successful demand hits touch in ascending lane order. A line fill touches last.
A prediction alone causes no touch.

### 2.3 Staged fill

The fill slot holds `(valid, line_addr, line_data, way, written_sectors)`.
The slot owns its destination from victim selection through publication or suppression.
The owner protects the old tag until the departure decision.
During a refresh the staged copy supplies the line until publication.
A hazard that suppresses a partial refresh invalidates the affected resident copy.

### 2.4 Load pipeline

Each lane retains the prologue through the PA slot. It retains the identity and lookup result through the status slot.
An empty lane advances as a bubble. No lane compresses the slots of another lane.
The pipeline records the predicted way, verified way, sector mask and hazards for each live access.

### 2.5 Response storage

The status pipeline is independent of load and store results.
The load result pool has `ResponseBufferDepth` entries. Each lane can reserve one entry per cycle.
A reservation covers the demand through a bank retry, a PL2 access and output backpressure.
Each live cacheable demand reservation stores its 6-bit `set_idx` (`paddr[11:6]`) and a 1-bit `dep_seen` flag from demand birth.
Every LSQ acceptance on `snoop_inv` covers both `evict_notify` and absent-line `release_event`. It compares its 6-bit set index against ordinary live entries and sets `dep_seen` on match. For an escalated head demand (`head_dep_retries >= MaxDepRetries`), `dep_seen` sets only on an exact 44-bit line-address match.
Store results have independent storage. No status waits for space in either result path.

### 2.6 Control storage

A command slot and a snoop slot each retain the physical address and the request identity until completion.
Separate queues hold departure notices and command acknowledgments.
The departure notice queue holds `EvictNotifyQueueDepth` notices, default 4. It is a first-in first-out queue.
One cycle stages at most `EvictStageCap` coincident departures, default 3. The three sources are the staged fill, the command slot and the snoop slot.
An operation reserves space for its notices before it removes a line. A removal without reserved space does not occur.

### 2.7 Intake and arbitration

The scheduler retains each accepted request until the next stage owns it.
Registers hold the load slots, Sbuffer entries and the independent response queues.
It computes the sector mask from every selected offset in §3.1.
An inactive RAM holds its enable low. A masked update activates only sectors with selected bytes.

Requests for identical physical sectors can share one RAM read. Each recipient retains its own byte selection.
A multi-sector demand acquires all required RAM banks together. A refusal leaves the complete demand pending.

### 2.8 Publication

The valid bit of a new line stays clear until all tag replicas and data sectors contain that line.
A replacement clears the old valid bit before the first overwrite.
A lookup never combines a tag of one line with data of another.

### 2.9 Way prediction

Each load lane has one microtag replica with one row per set and one fingerprint per way.
The fingerprint is the XOR of the `MicrotagWidth`-bit groups of the virtual page number.
The high group has zero extension. The replicas share one prediction-valid bit per way and set.

A unique valid fingerprint match selects one candidate. Zero or multiple matches select no candidate.
A missing candidate disables the speculative data read. The physical comparison still checks all ways.

A verified load hit can train the matching way with its fingerprint. Training updates all replicas together.
The update checks that the physical line still occupies the way. A conflict can discard the update.
Replacement and invalidation clear prediction validity. A predictor write conflict suppresses prediction for that lane.

## 3. Operations

### 3.1 Demand lookup and byte selection

A scalar request selects `size` consecutive bytes from the address. Its size is from one to `DataWidth / 8` bytes.

A mapped request selects the bytes with `bank_map[n].present = 1`.
For each selected lane, `offset = n + VLENB × bank_map[n].bankaddr`.
The transfer uses `beat_data[n]` for that byte. Unselected result lanes contain zero.
A mapped request has at least one selected byte. Every selected offset lies in the line.

A valid matching staged fill takes precedence over a resident way.
Otherwise a hit requires a valid way with an equal physical tag.
The status reports a hit only for an authorized cacheable continuation with a hit at the lookup decision.
A superseding invalidation excludes the affected copy.

| Condition | Action |
|---|---|
| Full coverage by the Sbuffer | Supply the requested bytes without a data read. Coverage alone does not set `hit`. |
| Staged hit | Use the staged line. |
| Resident hit with a correct prediction | Use the selected sector data after verification. |
| Resident hit without a correct prediction | Discard any incorrect result. Schedule the verified way. |
| Cacheable miss with incomplete coverage | Use one PL2 demand under PL2 §3.1 with `want_refill = 1`. A keep supplies that demand. |
| Authorized independent NC or IO read | Send one load to PL2 with `want_refill = 0`. Bypass the arrays and the Sbuffer. |

The last row takes precedence for NC and IO. Cacheable rows apply in table order.
The overlay in §3.9 supplies the final cacheable bytes. The LSQ selects any younger applicable PSQ bytes over the L1DCache result.
The LSQ checks dependencies and order before use. A fully forwarded load still consumes its outstanding cache echo.

### 3.2 Store acceptance

An ordinary cacheable data store (`amo_op == 0`, `excl == 0`) requires space for its response and an eligible entry in §3.9.
Acceptance absorbs the bytes and completes the store locally with zero fault.
The first response opportunity is the next cycle. Absorption writes no data RAM.

An NC, IO, exclusive (`excl == 1`), or atomic (`amo_op != 0`) store bypasses local Sbuffer completion.
It waits for older conflicting Sbuffer entries to drain, and an NC or IO store waits for all older Sbuffer entries to drain.
L1DCache sends the ordered operation once on §1.10. Its response comes from §3.5.
A cacheable exclusive store checks local hart reservation state before issue.
Local reservation monitoring stays active across Sbuffer drain against snoops and other local hart writes.
If broken before PL2 acceptance, L1DCache aborts the store and returns `exok = 0`.
After PL2 acceptance, PL2 tracks the pending exclusive store until unique grant (PL2 §1.2 and PL2 §5.4).
An exclusive or atomic operation uses the ordered path only after the LSQ permits it.
Cache block operations follow §3.6.

### 3.3 VA prologue and PA continuation

At `C0` the lane requires a DTLB grant, the selected tag RAM, a free continuation slot and a free status slot.
It also requires a demand reservation in §2.5. The lane accepts only when all conditions hold.
The LSQ starts translation and the VA prologue together. L1DCache starts the tag read and available microtag read.
A refusal reserves no C1 or C3 slot.

The DTLB checks permissions and returns the PA and memory type or a miss or fault to the LSQ.
At `C1` the LSQ forwards the live result without an extra register stage.
It does not wait for a cache status, a data grant or the PSQ result.

An absent PA read at the reserved edge has the same effect as `pa_valid = 0`.
Only the reserved lane can complete this pair. No independent request can take that slot.

The LSQ clears `pa_valid` on a fast miss, a fault or a squash through the C1 edge.
The LSQ distinguishes these outcomes. L1DCache needs no reason code.
The LSQ sets `pa_valid` for each successful live translation, even for an NC or IO address.
The memory type controls the access to the arrays.

| Condition for an accepted lane | Demand | Status at `C3` |
|---|---|---|
| Squash or translation fault through C1 | None | `hit = 0, data_on_time = 0` |
| Live, fault-free lane with `pa_valid = 0` | Fast DTLB miss. Cancel the prologue. | `hit = 0, data_on_time = 0` |
| PA with NC or IO | None. The LSQ owns any later independent read. | `hit = 0, data_on_time = 0` |
| Valid ordinary cacheable PA | One speculative demand | Result of §3.1 |

The first applicable row wins. In the first three rows the slot releases the demand reservation.
No load echo or fill request arises from these rows.
A translation walk can continue after cancellation. Its eventual result cannot use the continuation slot of a later prologue.

A cacheable PA continuation starts the demand before the status. A squash after C1 leaves the echo obligation intact.
At C3 L1DCache resolves every captured offer under PL2 §3.1.
If PL2 refused the offer, an uncovered live miss uses the ordinary request port once.
Cancellation of a PL2 lookup preserves the L1DCache response obligation for an accepted demand.

An accepted independent PA read also requires one data response.
The LSQ discards killed results and cancels any speculative wakeup that loses its data.

### 3.4 Line fill

L1DCache accepts a push only with a free fill slot and capacity for a possible departure.
A simultaneous lookup sees the accepted line unless §6.2 suppresses it.
A resident match selects that way for refresh. Otherwise the tree in §2.2 selects a victim.

The fill applies §3.9 before each sector write. A concurrent store to an earlier sector remains visible through its Sbuffer entry.
A matching drain cannot retire until the fill includes its bytes or the fill loses the line.
The fill writes the physical tag to all replicas under one grant. The valid bit follows §2.8.

A suppressed fill releases its slot without publication. No unmodified victim leaves because of a suppressed selection.

Before tag publication, a refill compares its line address against pending entries in the departure notice queue and CacheCtrl release queue. A matching refill holds publication until that older departure notice reaches LSQ acceptance plus one cycle for RAR mark visibility. Departure drain never waits on demand sinks.

### 3.5 PL2 responses

Each result consumes its reserved destination. A successful cacheable load uses the returned bytes as the base for §3.9.
Before L1DCache returns PL2 miss bytes to the LSQ, it checks `dep_seen` (§2.5) and compares `set_idx` against pending entries in both `evict_notify` and CacheCtrl's `ReleaseQueue`. On a pending match, a 2-phase 5-bit serialized hold (`phase` 1b, `rem` 4b) tracks the matched notice to actual LSQ acceptance. The 5-bit hold (`phase` 1b, `rem` 4b) binds to one stable `ResponseBuffer` index until `retry = 1` acceptance or reset. Squash never clears the hold (LoadUnit defines no cache cancel port). A killed demand finishes its normal ordering wait and returns one response discarded at W40. An upstream or dual match computes `up_rem := evict_notify_count − up_transfer_this_cycle`. If `up_rem == 0`, it enters Phase 1 immediately with `down_next`, else Phase 0 starts at `up_rem`. On the final upstream transfer (`rem` reaching zero), Phase 1 loads post-transfer `down_next := down_old + upstream_push + absent_push − lsq_pop`. A downstream-only match starts directly in Phase 1 using `down_next`. In Phase 1, only accepted LSQ `snoop_inv` pops decrement `rem`. When Phase 1 reaches zero plus one cycle for RAR mark visibility, L1DCache returns `retry = 1` (§1.6). When `dep_seen` is set or a pending match clears, L1DCache returns `retry = 1` with no usable data (§1.6). A 3-bit saturating `head_dep_retries` counter persists across retries of the oldest demand and resets on owner change or success. Once `head_dep_retries` reaches `MaxDepRetries` (default 4), L1DCache applies exact 44-bit line-address comparison to both pending entries and `snoop_inv` `dep_seen` updates for that demand.
The LSQ reissues with a fresh RAR check after the mark is visible.
Departure drain never waits on demand sinks.
Receipt of a response cannot allocate a line. Receipt of a push cannot complete a PL2 load.

L1DCache passes through the PL2 fault and exclusive verdict. It never converts a fault into a hit.
A late drain fault belongs to the asynchronous error path of PL2. It generates no second store response.

### 3.6 Cache block operations

The store port and CacheCtrl use one local operation table. L1DCache serializes operations for the same line.

| Operation | Local action |
|---|---|
| `INVAL` | Discard unsent bytes of the line. Invalidate its copy and suppress a matching fill. |
| `CLEAN` | Drain the line first. Preserve the resident copy. |
| `FLUSH` | Drain the line first. Invalidate its copy and suppress a matching fill. |
| `ZERO` | The store port supplies zero bytes for the selected span. A full block selects every byte of the aligned line. |

A cacheable `ZERO` uses §3.2 as a data store. An uncached zero transfer carries explicit zero data at the correct address.
For the other operations the store port sends one maintenance transfer to PL2 after the local action.

It returns only the store response. CacheCtrl sends its own PL2 command. Its L1DCache command produces only §1.14.
A command never withdraws a drain that PL2 already accepted.
A presented drain retains its payload through acceptance. A conflicting command waits for that transfer.

### 3.7 Departure

Each valid line that leaves by replacement, invalidation or flush generates one notice with its old physical line address.
A refresh of the same line causes no departure. An absent line causes no departure.
Two causes for the same removal share one notice. An eviction sends no writeback.
The first opportunity for delivery is the cycle after removal.

The notice queue serializes coincident departures. It presents the oldest notice first, at most one notice in each cycle on `evict_notify` (§1.15).
CacheCtrl accepts a notice only when its release queue has room (§3.10, PL2 §5.4). A notice that CacheCtrl refuses stays queued. It presents again in a later cycle.
Queue space decides the full behavior for each source. No source drops a notice.
A fill that would evict a line without notice space suppresses. The fill installs nothing and evicts nothing.
A snoop that would remove a line without notice space defers. The line stays resident until space stands free.
A command that would remove a line without notice space waits. The command acknowledgment follows the removal.
The queue depth is a throughput value. A deeper queue absorbs a longer departure burst. It does not change the one-notice-per-cycle rate.

### 3.8 Backpressure and progress

A blocked output retains its identity and payload. A retry of a local RAM operation cannot duplicate an accepted PL2 transfer.
A pending response cannot prevent a reserved status transfer.
A stalled result occupies its lane. The scheduler excludes that lane from new fast return grants.

For a shared RAM the scheduler honors prior reservations first. A required tag update blocks a new conflicting prologue.
An independent PA read that loses `MaxDeferrals` admission decisions reserves the next available PA slot.
The reservation blocks a new prologue on that lane.
Among ordinary data requests the oldest demand wins. Equal ages use ascending lane order.

A pending drain or fill gets priority after `MaxDeferrals` eligible losses.
The oldest such operation wins. A multi-sector winner reserves all its sectors before younger grants.

Commands, snoops, drains, fills and independent reads share the maintenance replica in arrival order.
A command that waits for a drain yields the replica to its prerequisite.

A retry has its original age. A stalled PL2 consumer cannot hold a RAM grant across idle cycles.
With downstream service, every accepted operation makes progress.

### 3.9 Sbuffer and byte forwarding

Each live entry holds `(line_addr, line_data, line_mask, ordered, age, drain_state)`.
At most one entry names a physical line. A free entry accepts a new line.
A matching entry accepts a merge unless a drain owns its payload.
A full buffer can still accept an eligible merge. A live entry never serves as a victim.

Later stores replace earlier bytes under the store mask. The entry retains the union of the masks.
A barrier marks the entry ordered. An ordered entry drains only after every older store outside that entry reaches PL2.

If a barrier targets an existing entry, L1DCache drains that entry before it accepts the barrier.
A later store cannot merge into an ordered entry. Age follows allocation order.

The scheduler selects an eligible entry each time the store port and local resources permit a drain.
A maintenance prerequisite has priority among eligible entries. Otherwise the oldest eligible entry wins.
The selected entry freezes its payload until PL2 accepts the write.

A resident match receives a masked update. A miss causes no local allocation.
Without byte write enables, the update reserves separate read and write cycles and rechecks the way before the write.
The entry stays live until PL2 accepts the write and the local update completes or loses its copy.

The byte source with the lowest rank supplies each requested byte that it covers.

| Rank | Source |
|---|---|
| 1 | A store that L1DCache absorbs in this cycle |
| 2 | A live Sbuffer byte, including a byte in a pending drain |
| 3 | The selected base from the staged fill, resident line or PL2 response |

Only stores older than the load can supply its bytes. The PSQ preserves this relation at absorption.
A slot with no known base supplies only its covered bytes.
A delayed push or response cannot undo a prior ordered store.
The PL2 boundary preserves the store value or a later value for every affected byte after local forwarding ends.

### 3.10 External invalidation

PL2 orders the snoop relative to writes and fills for its physical line.
A drain that PL2 accepts before the snoop precedes the snoop.
An unsent write follows the snoop.
A simultaneous grant for the same line gives the drain precedence.

PL2 allows all prerequisite drain writes to progress before it waits for the acknowledgment.
A stalled drain for the line prevents snoop acceptance until PL2 accepts the drain.
L1DCache blocks new accesses to that line during the invalidation.
A continuation for a blocked line reports `hit = 0` and `data_on_time = 0` at the fixed deadline.
Its demand waits for release of the line and repeats the physical lookup.

L1DCache completes older ordered drains and retains later buffered stores for subsequent issue.
A snoop never discards a buffered store. L1DCache clears the matching way and prediction validity.
It suppresses every older fill that could restore the line.
PL2 excludes stale pushes after acknowledgment.

A demand that loses its copy before result selection discards the stale data.
It retries locally or returns `retry = 1`. An ordered device operation never retries after issue.
A result already on a stalled output retains its payload.
The LSQ accounts for that result in the load order checks before it accepts the invalidation event.

The LSQ receives the physical invalidation for reservation loss and load order checks even when the line is absent.
A departure notice carries this event once for a resident line.
For an absent line PL2 supplies the event to the LSQ through CacheCtrl.
The acknowledgment sets `departed` exactly when the snoop removes a valid line.

The acknowledgment waits for local invalidation and protection against stale results.
For a resident line the acknowledgment also waits for CacheCtrl to accept the notice.
PL2 completes the external operation only after the LSQ accepts the event.

## 4. Timing

### 4.1 Clock convention

`C0` denotes the acceptance edge of the prologue. `Cn` denotes the edge `n` cycles later.
The lookup pipeline accepts a fresh group each cycle when §3.3 permits it.

### 4.2 Load schedule

| Edge | Work |
|---|---|
| `C0` | Start the lookup in §3.3. Capture the byte selection. |
| `C1` | Consume the LSQ continuation. Compare the fingerprints and the physical tag groups in parallel. |
| `C2` | Reduce physical matches and check hazards. Arbitrate the predicted sectors. |
| `C3` | Deliver the status in §1.3. Read the granted RAM banks. Start recovery for a wrong prediction. |
| `C4` | Present the fast result to the LSQ. |

The fast case requires a single sector, a correct prediction, a RAM grant and an available result lane.
It also requires a verified hit without a superseding hazard.
The scheduler reserves the return lane before it sets `data_on_time`.
A blocked consumer can delay acceptance of a result. A bank retry, a wrong way or a miss can delay its presentation.

### 4.3 Independent transfers

The independent cacheable path performs a physical lookup before a resident read.
The maintenance replica accepts one lookup per free cycle. An independent PA read has no fixed latency.
The load response path and the store response path can transfer in the same cycle.

## 6. Control and reset

### 6.1 Transaction states

| State | Next state and condition |
|---|---|
| `FREE` | `PROLOGUE` on joint acceptance or `DEMAND` on independent PA acceptance |
| `PROLOGUE` | `DEMAND` or `FREE` according to §3.3. The status pipeline advances independently. |
| `DEMAND` | Hold for local service, enter `WAIT_PL2` on PL2 acceptance or enter `RESULT` on a local outcome. |
| `WAIT_PL2` | Enter `RESULT` on the matching response. |
| `RESULT` | Return to `FREE` on result acceptance. |

### 6.2 Same-cycle precedence

Reset has first priority. An invalidation wins over publication of a matching fill.
A valid staged fill wins over the previous resident data.
The store overlay in §3.9 applies before result selection or a fill write.
A selected drain cannot free a byte before the last required local use.
A delayed way selection checks for intervening replacement, invalidation and refresh before data use.

### 6.3 Reset

A synchronous reset clears all line validity, prediction validity, replacement bits, reservations, queues, pipeline slots and Sbuffer entries.
The contents of invalid RAM rows have no effect. Reset produces no response or departure.
The system resets the peers with the cache or quiesces outstanding traffic before reset.

## 7. Design parameters

| Parameter | Default or derivation |
|---|---|
| `L1DSize`, `Assoc`, `CacheBlkSize` | `32768 B`, `8`, `64 B` |
| `NumSets` | `L1DSize / (Assoc × CacheBlkSize) = 64` |
| `PAWidth`, `PageOffsetWidth`, `DataWidth` | `50`, `12`, `64` bits |
| `OffsetWidth`, `IndexWidth` | `log2(CacheBlkSize) = 6`, `log2(NumSets) = 6` |
| `TagWidth` | `PAWidth - OffsetWidth - IndexWidth = 38` bits |
| `DcacheReadPorts`, `DcacheWritePorts` | `3`, `1` |
| `VLENB`, `SectorBytes`, `SectorsPerLine` | `16 B`, `VLENB`, `CacheBlkSize / SectorBytes = 4` |
| Data RAM count and shape | `Assoc × SectorsPerLine = 32`, each `NumSets × (8 × SectorBytes) = 64 × 128 bits` |
| Tag replicas and RAM shape | `R + 1 = 4`, each `2 × (NumSets / 2) × (Assoc × TagWidth) = 2 × 32 × 304 bits` |
| `MicrotagWidth`, microtag replicas | `8` bits, `R = 3` |
| `NumSbufLines`, `ResponseBufferDepth` | `16`, `16` |
| `EvictNotifyQueueDepth`, `EvictStageCap` | `4`, `3` |
| `MaxDeferrals` | `8` eligible losses |

### 7.1 Configuration constraints

The configuration rejects a fractional set count. The set count and associativity are powers of two and at least two.
The capacity per way satisfies `NumSets × CacheBlkSize ≤ 2^PageOffsetWidth`.
The physical tag has positive width. The line size is 64 bytes and the sector size divides it exactly.

The store width is one. The load width and Sbuffer depth are positive.
The response pool holds at least `R × 4` entries. All replicas use identical geometry.
