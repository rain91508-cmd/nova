# PL2 — Private level 2 cache

All statements in this file are requirements. Tables and formulas specify exact relations.
The default cycle numbers in §4 specify performance targets. They do not define a response deadline.

## 0. Role and invariants

PL2 is a physical, inclusive, write-back cache. One CHI-E.b RN-F represents the core and both L1 caches.
PL2 owns external coherence, physical line order, replacement and miss transactions.
The LSQ owns instruction order and authorization. The MMU and address bridge supply physical addresses and effective attributes.

```text
 LSQ -> L1DCache        ICache   MMU   I/D prefetchers   CacheCtrl
    |       |               |      |          |               |
    |       +---------------+------+----------+---------------+
    | fast lanes                   | service queues           |
    v                              v                          |
 +----------------------------------------------------------------+
 | PA route -> PL2 clusters                                       |
 |   per cluster                                                  |
 |    +---------------------+          +-----------------------+  |
 |    | tag subbanks        |--------->| tag and hazard checks |  |
 |    | PL2 way predictors  |--+       +-----------+-----------+  |
 |    +---------------------+  v                   v              |
 |                  sector RAMs ---------> verified return        |
 |    per bank   transaction entries, waiters, reserved ways       |
 +--------------------------+---------------------------+---------+
                            |                           |
 NC / IO -----------------> uncached slots              |
                            |     store, victim and refill buffers
                            |       snoop slots <-----> I/D invalidation
                            v                 v
                     RN-F TXREQ TXRSP TXDAT RXRSP RXDAT RXSNP
```

* The line key includes the aligned PA and the CHI address space. All local comparisons use the same key.
* At most one resident way and one primary acquisition exist for a key. A victim copy retains its own identity.
* A requester observes one ordered version of each byte. A speculative result cannot establish authority for a byte.
* Every RAM has one read or write port. A grant selects one operation per physical RAM per cycle.
* No resource for ordinary misses supplies the sole path for a compulsory snoop response.

### 0.1 Transfer and lifetime

An ordinary port transfers on an edge with both `valid` and `ready` high.
The source holds a stalled payload stable. Refusal creates no obligation.
A fixed slot transfers on its designated edge without backpressure. A bubble has no effect.
CHI uses link credits and protocol credits under §5.2.

The requester keeps each key unique until all its responses return.
An accepted demand reserves a result destination or a waiter with guaranteed access to that destination.
A killed requester consumes and discards its outstanding response.
No second consumer can reuse a key while any pipeline slot, retry or response still refers to it.

## 1. Interfaces

Widths count transfers per cycle at the block boundary. The default width is one.
The parameters in §7 determine field widths. An index into `N` objects uses `max(1,ceil(log2(N)))` bits.

A byte count represents zero through the maximum transfer size. Offset zero selects the low byte.
A mask has one bit per byte. Shared local ports carry a source identity.

### 1.1 Load lanes

The load key and transfer fields follow L1DCache §0.3 and L1DCache §1.8 `l1d_pl2_load_req`.
The identity of a speculative PL2 lookup also includes its lane and acceptance edge.

| Port | Direction | Width | Fields and transfer |
|---|---|---|---|
| `pl2_lookup` | in | R | C1 offer, load key, `order`, PA, byte selection, attributes |
| `pl2_lookup_taken` | out | R | C1 fixed capture bit per offer |
| `pl2_resolve` | in | R | C3 fixed slot per capture, key, keep, `order`, demand fields |
| `l1d_pl2_load_req` | in | R | Ordinary confirmed or independent PA transfer |
| `pl2_return_hint` | out | R | Optional pulse, key, expected result edge |
| `l1d_pl2_load_resp` | out | R | L1DCache §1.9, one result per accepted demand |
| `pl2_refill_push` | out | 1 | L1DCache §1.12, physical line and data |

L1DCache offers the PA and type from the LSQ read in L1DCache §1.4.
The offer requires no separate DTLB port or second LSQ transfer.

The C1 capture bit depends on local capacity. The first bank grant can fail independently.
A capture reserves the corresponding resolution slot and capacity for a possible confirmed request.
The PL2 resolution converts the capture to a demand on keep. Cancel releases the capture without a PL2 result.

The ordinary port excludes a demand that a keep already accepted.
Each demand returns its original identity, address, size, map, data, fault and exclusive verdict.
The push and result have independent acceptance. A push cannot settle a demand.

### 1.2 Stores, commands and coherence

| Port | Direction | Contract |
|---|---|---|
| `l1d_pl2_store_req` | in | L1DCache §1.10, masked drain or ordered operation |
| `l1d_pl2_store_resp` | out | L1DCache §1.11, one result per ordered operation |
| `cache_ctrl_cmd`, `cache_ctrl_ack` | in, out | `(op,line_addr,tag)`, `(tag)` after §3.8 |
| `snoop_inv_req`, `snoop_inv_ack` | out, in | L1DCache §1.18, physical line and snoop identity |
| `ic_inv_req`, `ic_inv_ack` | out, in | `(line_addr,snoop_id)`, `(snoop_id)` |
| `release_event`, `release_ack` | out, in | CacheCtrl to LSQ, `(line_addr,snoop_id)`, `(snoop_id)` |
| `order_req`, `order_done` | in, out | `(tid,cut,pred,succ,id)`, `(tid,id)` under §6.3 |
| `async_fault` | out | Event per platform error under §3.9 |

Each ordered access carries hart (`tid`), order position (`order`) and access class through arbitration. Responses echo `tid` on the L1D load and store ports.
The order position identifies an operation across the load and store streams.
A drain transfers responsibility for its mask to PL2 at acceptance. It has no store response.
A coherent atomic (`amo_op != 0`) or cacheable exclusive (`excl == 1`) store acquires unique line ownership at the PL2 bank serialization point.
Until PL2 acquires unique ownership for a hart's single in-flight `excl == 1` store, PL2 tracks snoops and other local hart writes to that line.
An intervening snoop or conflicting local hart write aborts the store and returns `exok = 0`.
A bus or coherence fault takes priority over `exok`.
Otherwise PL2 performs the atomic update or exclusive write atomically and returns `amo_old_data` or `exok` on `l1d_pl2_store_resp` (L1DCache §1.11).
A transaction fault takes priority over `exok`.
A fence cut covers all prior drain bytes from its predecessor classes, including combined bytes from multiple harts.

### 1.3 Instruction and MMU service

| Port | Direction | Payload |
|---|---|---|
| `ic_mem_req` | in | ICache §3.3, physical line, size, miss identity and hart |
| `ic_mem_resp` | out | ICache §3.3, miss identity, line data and error |
| `ic_prefetch_push` | out | Physical line, line data and flush epoch |
| `mmu_pl2_req` | in | `(paddr,size,id)`, aligned PTE read |
| `mmu_pl2_resp` | out | `(id,data,fault)` |
| `mmu_pl2_ad_write` | in | `(paddr,expected_pte,new_pte,id)` |
| `mmu_pl2_ad_resp` | out | `(id,success,fault)` |

Each channel accepts one request per available grant. Each accepted request has one response on its paired port.
An instruction request carries the epoch of its miss. ICache retains that epoch with the miss identity.
ICache supplies the current epoch for a prefetch and cancels publication across a flush.
The MMU retains the walker identity through each response. §3.6 defines the PL2 PTE update.

### 1.4 Prefetch service

Each of `ipf_req` and `dpf_req` carries `(line_addr,destination,attributes,source_id)`.
The prefetch destination selects PL2, ICache or L1DCache. The fourth two-bit code is reserved.
The source supplies a translated, permitted, cacheable address and the final authority to issue.

The source port identifies the prefetcher. The request carries no architectural waiter.
The feedback ports `ipf_feedback` and `dpf_feedback` report `(source_id,event)` for §3.7.
A full feedback queue can lose a sample. It cannot delay demand traffic.

### 1.5 External port

The CHI link carries the channels in §5.1. The platform supplies the node IDs, address map and endpoint address ranges.
The map specifies the address space, snoopability, permitted widths, exclusive support and order domain.
Effective memory type and physical region attributes remain separate.
The requester checks access permission, alignment and the whole transfer span before issue.
No cacheable request targets a side-effect region.

## 2. Organization

### 2.1 Physical mapping

Let `L = floor(PA / B)`. A PL2 cluster owns a disjoint set of physical lines.
The default map uses the low bits first. All paths use the same map, including the snoop and victim paths.

| Field | Derivation | Default PA bits |
|---|---|---|
| Offset | `PA mod B` | 5:0 |
| Sector | `floor((PA mod B) / S)` | 5:4 |
| Cluster | `L mod C` | 6 |
| PL2 bank within cluster | `floor(L / C) mod K` | 8:7 |
| Set within bank | `floor(L / (C × K)) mod D` | 16:9 |
| PL2 tag subbank | `set_within_bank mod U` | 9 |
| Tag row | `floor(set_within_bank / U)` | 16:10 |
| Physical tag | `floor(L / NumSets)` | 49:17 |

The tag row holds all ways. Separate metadata holds coherence state, I/D presence, replacement state and reservation identity.
The address space participates in tag equality. A constant space needs no RAM bits.

Each bank has one data RAM per way and sector. The data row equals the set within the bank.
A mapped access enables each selected sector once. A full line read selects every sector of one way.
An operation with partial grants retains its byte mask and rechecks the line before use.

### 2.2 Local arbitration

Each PL2 fast load lane reaches every cluster. Each PL2 service port reaches the banks of its own cluster.
At most `R` fast offers enter the entire block per cycle.
A request uses only its target cluster. A write needs a write-capable port.

The service classes are drain, maintenance, instruction, MMU, confirmed retry and prefetch.
Snoops, fill writes and victim work have independent inputs to the local arbiters.

Each tag subbank grants at most one operation. Each bank checks data conflicts by way and sector.
An older accepted write to the same bytes supplies the new value or delays the reader.
A masked write uses byte enables or separate read and write grants under one line lock.
No operation retains a RAM port across a wait.

| Priority at a contested resource | Eligible work |
|---|---|
| 1 | Snoop response and work necessary to release a protocol credit or a blocked snoop |
| 2 | Protected retry, urgent drain, compulsory response capture, aged work |
| 3 | Confirmed demand, instruction fetch, MMU, ordinary drain, fill and maintenance |
| 4 | Speculative retry slot, then new speculative lookup |
| 5 | Prefetch and optional predictor update |

Independent grants proceed together. Equal ranks use rotating priority among sources and age within a queue.
After `AgeLimit` eligible losses, compulsory work enters rank 2.

Rank 1 includes only a bounded step for each dependency. Arbitration reserves progress for older compulsory work between snoop bursts.
A wait for a prerequisite transfers priority to that prerequisite.
Optional work can lose its opportunity without a retry.

### 2.3 Transactions and data

A PL2 transaction entry holds control for one acquisition in its bank.
The local lookup compares the line key against all live entries of that bank.
A match also checks victim, drain, atomic, snoop and return records for that key.

| Structure | Contents |
|---|---|
| Transaction | Key, phase, requested permission, current permission, reservation, waiter links, CHI identity, received mask, fault, buffer links |
| Waiter | Source, request identity, order, selection, destination, result credit |
| Reserved way | Bank, row, way, owner and generation |
| PL2 data buffer | Owner, key, valid bytes, dirty bytes, data and outstanding beat mask |
| Victim | Old key, dirty generation, location, permission, release phase and copyback identity |
| Return | Key, source, selected bytes, status, stale indication and output grant |

Separate pools hold stores, copybacks, refill beats and snoop data.
An ordinary read consumes no line buffer for the duration of its external latency.
A waiter list can grow only with free waiter records. A full list delays a new demand before acceptance or retains its confirmed input.
A request that already owns a waiter needs no second waiter for replay.

Concurrent lookups can see the same free entry. One bank arbiter commits the allocation.
For equal keys it combines compatible waiters or retains the losing request for a new check.
For distinct keys each winner has a distinct entry. A single write port delays excess mutations.

Each bank protects `DemandReserve` entries for demand and `WriteReserve` for writes.
Prefetches use only the shared remainder. Eligible demands and writes also use free shared entries.
An accepted drain always owns storage for its bytes, even before acquisition.
The last store buffer remains available for a prerequisite drain.

The scheduler admits a local invalidation only with capacity for its prerequisite drain.
It reserves the path for that drain until acceptance.
A second snoop cannot consume the reserved path.
A transaction frees its control only after transfer or discharge of all waiter, data, reservation and protocol obligations.

### 2.4 Inclusive PL2

Each L1 presence bit means that the corresponding L1 can hold a copy.
PL2 sets the bit before an L1 can accept a line, including a speculative or stalled fill.
PL2 clears it only after proof of absence across residents, staged fills and transfers.
A silent L1 replacement can leave the bit set. A lost update cannot clear a concurrent set.

A back-invalidation blocks new copies and revokes every older fill for the key.
PL2 waits for the required acknowledgments before it releases a covered line.
An ICache acknowledgment covers all synonyms and pending publications.
A stalled response remains stable. A separate invalidation record prevents its stale publication at the receiver.
A demand for a line without PL2 coverage cannot allocate an L1 copy.

## 3. Operation

### 3.1 Speculative demand

The C1 offer applies to every eligible cacheable PA continuation. An independent PA read uses ordinary service on a miss.
A missing translation, fault, annulment or uncached memory type creates no offer.
C1 arbitration selects the reads for C2.
Each captured lane can retry a lost first grant once at C2 for a C3 read.
The slot retains the identity through C3 even when both grants fail.

| Outcome | Action |
|---|---|
| No capture | L1DCache sends an ordinary request only if the demand needs PL2. |
| Cancel | PL2 discards all lookup results for that identity. |
| Keep with live results | PL2 continues the verified demand path. |
| Keep without live results | PL2 places the same request in confirmed service. |

L1DCache cancels a local hit, complete local coverage or a revoked need for PL2.
A blocked line cancels the offer and follows L1DCache §3.10.
Otherwise L1DCache keeps a live miss with uncovered bytes. The capture cannot delay the L1 status.

Before keep, only lookup, comparison and temporary control can occur.
No data read, replacement change, predictor training, reservation, victim clean or CHI request can follow an unresolved offer.
A late result checks its identity and resolution before any effect.

A canceled lookup owes no PL2 echo. L1DCache retains its own echo obligation under L1DCache §3.3.
A kill after keep discards the consumer result only. PL2 still completes the accepted transfer.

### 3.2 Prediction and hit selection

Each tag subbank has one PL2 way predictor. Its index folds the physical line number by XOR into the predictor row width.
Each entry holds a valid bit, a way and a confidence counter with saturation.
At or above `Threshold`, a valid entry can select the requested sectors after keep.

A lost predictor grant or low confidence selects the verified path.
A predictor read has priority over training. A lost update has no functional effect.
The predictor stays idle for snoops, maintenance, copybacks and PL2-only prefetches.

PL2 compares all full tags and checks permissions, the latest stores and intervening line changes.
A correct prediction supplies data only after these checks.
A wrong prediction discards the data. A verified hit reads the correct way under a new grant.
A miss enters §3.3. A concurrent change forces a new check before delivery.

Only a verified demand hit trains the predictor.
A correct prediction increments confidence to saturation. A different way replaces the prediction with initial confidence one.
A hit on a matching low-confidence entry also increments confidence.
An invalid entry takes the verified way, initial confidence one and a valid bit.

PL2 selects requested bytes before an optional L1 fill.
A scalar result has zero extension. A mapped result preserves the original bank map.

A line push requires current data for all sectors. The result path need not wait for the push.
A conflicting write refreshes or suppresses a pending push before publication.
A stalled push keeps its bytes stable. L1DCache overlays newer bytes or suppresses that fill under L1DCache §3.4.
A delayed result preserves the byte order in L1DCache §3.9.

### 3.3 Acquisition and reservation

PL2 merges compatible requests for one key. A confirmed demand promotes a prefetch before the next arbitration.
A merge preserves every demand identity and byte order. A stronger permission waits for the current acquisition or upgrades its unissued request.
An acquisition cannot issue twice on a merge. No ordered device operation can join a line transaction.

PL2 selects an invalid unreserved way first. It then prefers a clean way without L1 copies.
The next candidates lack L1 copies. The last group contains the other eligible ways.
A tree pseudo-LRU choice breaks ties. Demand use and installation update the tree.

A canceled lookup, a failed prediction alone and a dropped prefetch leave it unchanged.
If no way qualifies, a demand waits or revokes a lower-priority prefetch reservation.
A prefetch without a candidate can drop before issue.

Before an allocating read leaves PL2, the transaction acquires a reserved way.
The old line remains valid until removal. The reservation gives no permission for the new key.
PL2 can start a dirty victim clean in parallel with the new read.

The clean owns a coherent snapshot and its dirty generation before issue.
An older write enters the snapshot. A later write retains its own bytes and dirty obligation.
A later store waits in a separate record until the clean permits local modification.
A successful clean clears only the obligation for the matching snapshot.
A line with new dirty bytes needs another clean or a copyback before removal.

For two selections of the same way, only the winning grant changes the owner.
A matching invalidation or a victim write defeats a stale installation check.
A completed installation before a snoop enters the snoop lookup as the new line.
An earlier snoop blocks installation until its decision permits publication.

A store, snoop or replacement can revoke a reservation. Revocation changes its identity and marks the acquisition for a new choice.
No generation value can alias a live reference. The controller drains old references before reuse at wrap.

At installation PL2 checks the owner, generation, victim key, permissions, dirty state and L1 acknowledgments again.
The check and the first destructive write share one exclusive grant for that way.
An old key loses visibility before its first overwritten byte. The new key becomes valid only after all required sectors arrive.

### 3.4 Return data and progress

For each admitted RXDAT beat, PL2 guarantees a sink before it returns the corresponding link capacity.
The sink can be a reserved sector, a PL2 data buffer or a result capture with a legal discard path.
PL2 tracks beat position by transaction and data identity. It accepts legal arrival orders.
No partial line supplies a normal tag hit.
A direct sector write cannot overwrite any live victim or destroy the only copy of dirty bytes.

PL2 can deliver a requested sector before the rest of the line.
The complete byte selection, permission, order and applicable error status must be final.
A later beat that can change the verdict prevents early delivery.
The transaction retains the remaining protocol obligations after a critical return.

| Condition at refill | Action |
|---|---|
| Reservation intact, victim clean or invalid | Complete the withdrawal in §2.4 and install. |
| Reservation lost or victim dirty again | Seek another way or secure a dirty copyback and repeat §3.3. |
| No safe installation, clean read, eligible waiters | Use critical-data bypass. Suppress both L1 and PL2 allocation. |
| No consumer of a clean prefetch | Discard the returned copy with the required protocol completion. |
| Ineligible waiter without a sink for installation | Drain a discardable acquisition and retain the unresolved waiter for protected replay. |
| Dirty responsibility, store merge or indivisible update | Preserve bytes and permission in the guaranteed sink. Complete or recover the operation before release. |

Critical-data bypass requires a read that can consume the returned bytes without an L1 copy.
An instruction demand that requires a line fill waits for coverage.
A bypass consumes each satisfied waiter once. An error follows §3.9.

An unresolved waiter retries after the old transaction can no longer supply a result.
A protected replay has priority over prefetch. It secures a way and all mandatory storage before reissue.
Ordinary allocation cannot revoke that protected way. A coherence conflict can force revalidation.

PL2 protects at least one victim and one refill resource for compulsory progress.
It secures an independent sink before any request that can transfer dirty responsibility.
It limits concurrent such requests to guaranteed sinks.
A blocked installation cannot hold the sole receive credit for traffic that can unblock it.
A snoop can obtain a response buffer without a free fill or store slot.

### 3.5 Drain writes and ownership

A cacheable drain records each selected byte in line order.
The latest accepted value wins for each byte. A barrier, conflicting observer or frozen snapshot separates merge groups.
PL2 supplies ordered bytes from the drain record until the array or a successor record owns them.
A pending write cannot hide an older load result or a snoop that precedes the write.

A Unique hit permits a local write. A Shared hit requires Unique permission before modification.
A partial miss obtains the missing bytes and permission. A full overwrite needs permission but needs no old data.
A full overwrite retains its mask and payload across ownership loss.

A store becomes globally visible only at its serialization point with write permission.
Local acceptance alone cannot satisfy an external ordering obligation.

### 3.6 Page walks

An aligned PTE read selects eight bytes. It can merge with compatible data and instruction reads.
The read can install a PL2 line. It requests no L1 fill.
The walker authorizes each update after the required leaf and permission checks.
A D-bit update for an explicit store requires non-speculative authorization.

One shared engine serves the update queue. It first obtains Unique permission for the current line.
It orders older writes, withdraws stale L1 copies and acquires a short local exclusion for the key.

It reads the latest PTE and compares all 64 bits with `expected_pte`.
On equality it writes `new_pte` under a separate RAM grant and marks the line dirty.
Only the authorized A and D bits can change.
The comparison and successful write form one atomic operation with respect to other accesses.

A snoop before the atomic point can force a restart. The engine releases local exclusion before any external wait.
A completed write precedes any later snoop data selection.

A mismatch returns `success=0,fault=0` without a write. The walker reads the PTE again.
An access error returns a fault. Success requires global visibility before the dependent access can become visible.
The walker enters its response wait only after request acceptance.

### 3.7 Prefetch policy

The two prefetch queues share service bandwidth after compulsory work.
A PL2 hit for a PL2 destination requires only the tag and control checks.
A request for an L1 destination can read a resident line or use the return of an acquisition.
The source selects the destination. PL2 can omit a speculative L1 copy if the push path lacks capacity.
A dropped hint cannot cancel a demand or consume its reserved capacity.

On a duplicate, PL2 merges compatible destination requests or drops redundant hints.
A demand destination has precedence. A successful L1 transfer follows §2.4.
A demand that promotes a hint consumes the late sample. Its fill carries no unused indication.

The source and an unused indication accompany an installed prefetch until first use or replacement.
The first demand use reports useful. A demand merge before the return reports late.
A replacement before use reports unused. A rejected hint has no architectural effect.

PL2 suppresses a speculative fill on error. Attached demands retain their ordinary error paths.

### 3.8 Maintenance and releases

Each key serializes maintenance with fills, writes, upgrades and snoops.
A store command and a CacheCtrl command have distinct origins and responses.
A command waits for all prerequisite local actions and external completion for its scope.
PL2 cannot acknowledge a command while an older transfer can restore a prohibited copy.

| Command | PL2 action |
|---|---|
| `CLEAN` | Preserve the line if permitted. Propagate prior dirty bytes to the required point. |
| `FLUSH` | Clean the prior version and remove all private copies. |
| `INVAL` | Remove copies. Discard dirty bytes only with explicit permission for destructive invalidation. Otherwise use flush semantics. |
| `ZERO` | Use the supplied zero bytes and mask under §3.5 or §6.1. |

An absent private copy does not suppress a required external maintenance request.
PL2 uses the appropriate CHI maintenance operation for the requested scope after local work.
A maintenance collision suppresses obsolete pushes and rechecks waiting demands.
A command cannot depend on its own blocked successor.

The observation method `peek_line(line_addr)` returns the current line bytes and one coverage bit per known byte.
It overlays accepted writes in line order and consults authoritative transient data.
It has no side effects, RAM grants or CHI transfers.

### 3.9 Faults

A read fault returns one error to each affected unresolved demand. Fault data cannot enter a valid line.
The instruction port returns its error indication. The MMU port returns the access fault.
An uncached result carries the fault and exclusive verdict to the original owner under §6.3.
A hint creates no instruction exception.

| Platform event | Detection point | Address |
|---|---|---|
| `store_writeback` | Failed copyback of visible dirty bytes | Victim record |
| `store_merge_fill` | Failed acquisition of missing bytes for an absorbed partial store | Merge record |

PL2 reports each platform event once at fault consumption.
The record uses the aligned physical line, the all-ones hart sentinel and machine privilege.
Independent detection sites have independent event capacity. No later instruction receives the platform fault as its own exception.

A failed clean cannot certify a clean copy. PL2 retains any remaining dirty obligation under the CHI error rules.
A failed merge installs no line. PL2 reports the lost absorbed bytes through the merge event.
A protocol retry is not an error.

### 3.10 Transaction states

Each entry tracks the local phase separately from the CHI obligations in §5.2.
A late beat, retry or snoop cannot redirect a response to a new owner.

| Local phase | Transition |
|---|---|
| FREE | A confirmed miss or authorized line acquisition takes the entry and enters SELECT. |
| SELECT | Merge waiters and secure the required resources. Enter READY when §3.3 permits issue. |
| READY | A send enters ACTIVE. A lost precondition returns to SELECT. |
| ACTIVE | Record beats, permissions and retry state. An installation decision or a terminal failure enters SETTLE. |
| SETTLE | Install, bypass or fault. A lost reservation with unresolved work enters REPLAY. |
| REPLAY | Preserve unresolved identities and clear the old CHI obligations. Enter SELECT with protected priority. |
| RETIRE | After settlement, release remaining resources when §2.3 permits and return to FREE. |

A settled entry with no unresolved work enters RETIRE.
A merged request for a stronger permission enters SELECT after discharge of the old acquisition.
An optional request without waiters can enter RETIRE before issue.
It cannot abandon an issued victim transaction.

## 4. Hit pipeline and scheduling

### 4.1 Reference schedule

C0 is the edge of the accepted L1DCache VA prologue.
The table assumes an available lane, first grants, a correct prediction and an uncontested return.

| Edge | Operation |
|---|---|
| C0 | L1DCache accepts the prologue. |
| C1 | Route the translated offer and capture the key. |
| C2 | Start the tag and predictor reads. Arbitrate the single retry for a lost grant. |
| C3 | Consume keep or cancel. Compare tag groups and select a predicted way. |
| C4 | Read granted predicted sectors. Complete full match and permission checks. |
| C5 | Capture data. Resolve transient conflicts and store coverage. |
| C6 | Select the local bytes. |
| C7 | Route the cluster result to L1DCache. |
| C8 | Apply the L1DCache overlay. |
| C9 | Deliver the result to the LSQ. |

The verified path targets C10 to C11. A wrong prediction can require a later grant.
The target stage budget is 8 to 10 FO4 with register overhead.
A slower RAM or additional route stage changes the target return edge.
Only the fixed control slots in §1.1 have unconditional timing.

### 4.2 Return arbitration

Each cluster can select up to `R` local load results.
The shared output admits up to `R` across hits, recovery, critical returns, uncached responses and replay.
An output conflict retains the losing result. A stalled output cannot lose its identity.
Age and rotating priority apply across clusters and the uncached engine.

A hint requires a verified hit, a reserved return path and sufficient lead for the LSQ.
It names the expected LSQ edge after local forwarding.
The LSQ suppresses an early wakeup if the hint arrives late or an earlier wakeup already fired.
A slip after wakeup uses the LSQ negative acknowledgment and recovery path.
An uncached access, unresolved prediction or unreserved result supplies no hint.
A hint cannot complete a load or release its identity.

## 5. CHI-E.b RN-F

### 5.1 Link and transaction selection

One RN-F terminates the CHI-E.b coherent interface. CHI-E.b determines legal flits, state transitions, response encodings and channel dependencies.
The link controller owns link activation, link credits and deactivation.
It accepts traffic only in the applicable link state. It preserves channel independence.

| Channel | PL2 use |
|---|---|
| TXREQ | Line acquisition, permission, copyback, eviction, maintenance, uncached transfer and protocol credit return |
| TXRSP | Snoop response without data, completion acknowledgment and required control responses |
| TXDAT | Copyback, uncached write data, snoop data and direct forwarded data |
| RXRSP | Completion, buffer identity, receipt, retry, protocol credit and separate response |
| RXDAT | Completion data and separate data with beat identity, response state and error |
| RXSNP | Snoop address, operation, source, identity, forward target and control |

PL2 uses full coherent lines. Stable states are Invalid, SharedClean, UniqueClean, SharedDirty and UniqueDirty.
The respective encodings in this file are `I`, `SC`, `UC`, `SD` and `UD`.

A valid clean copy has no dirty obligation. A dirty copy retains that obligation until a legal transfer or discard.
Only a Unique copy permits local modification. An incomplete acquisition has no stable tag hit.

| Intent | Request and state condition |
|---|---|
| Normal read or prefetch miss | `ReadClean` from I. A retained result is SC or UC. |
| Partial write or PTE update from I | `ReadUnique` with guaranteed data storage |
| Upgrade a Shared copy | `CleanUnique` with a retained data source. Reacquire missing data after a conflicting invalidation. |
| Full overwrite | `MakeUnique` when legal with the full payload available |
| Retain a dirty victim after clean | `WriteCleanFull` from UD or SD. Successful retained state UC or SC. |
| Remove a dirty line | `WriteBackFull` with an independent copyback record |
| Remove a clean line | Silent removal when permitted, otherwise a legal `Evict` transaction |
| Maintenance | `CleanShared`, `CleanInvalid` or `MakeInvalid` as applicable under §3.8 |
| Uncached transfer | §6.1 |

A selected request checks the current state again at issue.
A snoop that changes the source state before issue forces a new selection.
A second acquisition for the same key waits for legal reuse under the CHI hazard rules.
PL2 uses the returned state and dirty transfer indication for the final permission.
A request opcode alone cannot grant permission.
PL2 retains a returned state for an absent line and applies it when the line becomes resident.
A full retention buffer applies backpressure to the returned-state report.
No returned-state report is discarded silently.

### 5.2 Identity, credits and responses

Each live outbound request has a unique RN transaction identity until CHI permits reuse.
A map associates the identity with an owner, operation, generation and obligations.
The victim clean and the new read have different identities even when they share a reservation.

A snoop uses the source and snoop transaction identity. Forward data uses the supplied forward destination and identity.
A write retains the returned destination and DBID for its data phase.
A response with no live owner is a protocol error.

| Event | Controller action |
|---|---|
| Initial request | Allocate identity and required sinks. Consume a TXREQ link credit at send. |
| `RetryAck` | Retain the logical operation. Match the source and protocol credit type. |
| `PCrdGrant` | Record the grant even if it precedes the retry. Consume it once on a matching retry or return it with `PCrdReturn`. |
| Retry issue | Use the granted type with `AllowRetry=0`. Preserve all relevant request attributes. |
| `DBIDResp`, `DBIDRespOrd` | Capture the write destination and DBID. Enable the associated data phase. |
| `CompDBIDResp` | Record both the completion and the buffer identity. |
| `Comp`, `CompData` | Record the completion status, state and any returned bytes. |
| `RespSepData`, `DataSepResp` | Track both obligations independently. Match all required data beats. |
| Required `CompAck` | Send once to the CHI acknowledgment target after the required responses and hazard protection. |

PL2 retains write data until all required transfers complete.
An early completion cannot release an unsent payload.
The controller tracks each granted protocol credit separately from link credits.
It does not issue a second logical device operation on retry.
An issued transaction survives local cancellation through its last CHI obligation.

### 5.3 Snoop processing

A PL2 snoop slot holds one accepted snoop until all response obligations have storage.
The intake grants link capacity only for available slots.
The scheduler checks the shared tag subbank, transaction entries, victim records and local writes in parallel.
The key remains under local arbitration through the coherence decision.
An absent tag alone cannot establish an absent line.

| Snoop family | Required action for a resident line |
|---|---|
| `SnpQuery` | Report the state without modification or data. |
| `SnpOnce` | Supply the required current data with a permitted retained state. |
| `SnpShared`, `SnpClean`, `SnpNotSharedDirty` | Remove Unique permission. Retain only a permitted Shared state or invalidate. |
| `SnpCleanShared` | Discharge dirty responsibility. Retain no dirty state. |
| `SnpUnique`, `SnpCleanInvalid`, `SnpUniqueStash` | Invalidate and transfer required data and dirty responsibility. |
| `SnpPreferUnique` | Apply the CHI exclusive-sequence rule and the corresponding Shared or Unique action. |
| `SnpMakeInvalid`, `SnpMakeInvalidStash` | Invalidate and discard the affected dirty copy without data. |
| `SnpStashUnique`, `SnpStashShared` | Preserve state and decline optional data pull. |
| Forward variants | Apply the base action and the CHI forward rules for the actual state and target. |

PL2 derives the response, final state, dirty transfer and data destinations from the CHI-E.b snoopee tables.
It honors `RetToSrc`, forward fields and permitted suppression of forwarding.
It uses the appropriate response with data, response without data or forwarded response.
It secures capacity for every required destination before it relinquishes the data source.

An enabled DVM path routes both parts of a DVM snoop to the system maintenance controller.
The controller returns completion only after the selected participants finish. A DVM operation has no data tag lookup.

### 5.4 Races and dependencies

| Live operation at snoop order | Rule |
|---|---|
| Unresolved lookup | Revoke the provisional match. Preserve the resolution slot. |
| Read before permission | Respond from the state ordered before the acquisition. Retain the acquisition. |
| Return with permission | Include all applicable transient state. Suppress obsolete publication and replay any unsatisfied demand. |
| Upgrade | Recheck the old copy and the eventual permission. Never modify a lost copy. |
| Dirty clean or eviction | Select the single authoritative version from the resident and copyback records under CHI copyback rules. |
| Deferred local write | Retain bytes without permission for later acquisition. Exclude them from an earlier snoop. |
| PTE update | Apply the rule in §3.6 at the atomic point. |

RXSNP intake and local invalidation acceptance are distinct edges.
PL2 accepts a prerequisite L1DCache drain into protected storage before the local invalidation handshake.
A simultaneous matching drain has precedence at that handshake.

PL2 includes a prior serialized write in the response.
A buffered store without ownership cannot modify snoop data. Its acquisition can follow the snoop.
No snoop waits for a permission response that depends on that snoop.

An external invalidation uses §2.4 and L1DCache §3.10.
For a D-cache departure, CacheCtrl uses the existing departure event.
For an absent D-cache line, PL2 supplies the event through CacheCtrl.

Exactly one event reaches the LSQ for each external invalidation, including an absent line.
PL2 waits for its acceptance and all required local acknowledgments before the final response.
The event path has independent capacity. It cannot wait for a demand response behind the snoop.

CacheCtrl consolidates the two event sources into one release queue. The queue holds `ReleaseQueueDepth` events, default 8, a power of two of at least 2. The L1D edge is `evict_notify(space, line_addr, snoop_id)`, valid and ready, at most one transfer in each cycle. The PL2 absent-line edge is the second source below, valid and ready, at most one transfer in each cycle. CacheCtrl presents at most one event to the LSQ in each cycle on `snoop_inv`. The LSQ address is the event `line_addr`. The `space` field does not enter RAR or reservation matching. That matching is by physical line address only. A plain departure carries the no-ack identity and owes no `release_ack`. A snoop event carries its `snoop_id`. CacheCtrl returns `release_ack(snoop_id)` only after LSQ acceptance of that snoop event. The ack presents at most once in each cycle, in LSQ-acceptance order. CacheCtrl holds the ack stable until PL2 accepts it. LSQ acceptance frees the release-queue entry. Ack acceptance does not free that entry again.
The first source is the L1DCache departure notice on `evict_notify` (L1DCache §1.15, §3.7). It covers a resident line departure, plain or snoop-caused.
The second source is the PL2 `release_event` for an absent line. It always carries a snoop identity.
Each source transfers at most one event in each cycle. CacheCtrl backpressures a source when the queue has no room for its event.
A backpressured event stays at its source. No event drops. A plain departure and an absent-line event never both occur for one external invalidation.
The queue presents events to the LSQ in queue order, at most one event in each cycle. The LSQ boundary accepts one event in each cycle and acknowledges acceptance in that cycle.
When both sources present in one cycle, the departure notice enters the queue before the absent-line event. Queue order is the only order between the two sources.
A snoop event returns `release_ack` with its `snoop_id` only after the LSQ accepts the event. CacheCtrl holds the acknowledgment until PL2 accepts it.
A plain departure carries the no-acknowledgment identity. It returns no `release_ack`.
The acknowledgment means LSQ acceptance. It does not mean the LSQ order mark is visible. The mark registers at acceptance and is visible to queries in the next cycle. A registration born in the acceptance cycle takes the born-released fold (RAR §3.1).
The queue depth is a throughput value. Sustained departures above one in each cycle fill the queue and backpressure fills, snoops and commands. No event is lost.

On a local replacement PL2 also waits for each required L1 withdrawal.
A D-cache departure supplies its own release event. An absent D-cache copy creates no synthetic external event for local replacement.
CacheCtrl exposes the pending release-queue line addresses to L1DCache fill publication. A refill matching a queued departure holds publication until LSQ accepts that older release event plus one cycle (L1DCache §3.4).

## 6. Uncached transactions

### 6.1 Classification and issue

The LSQ supplies the effective three-bit memory type.
An independent PA transfer carries all authorization after translation.
The C1 continuation for an uncached address supplies only the classification to the paired path.
It creates no PL2 lookup. The ordinary C3 status still occurs.

| Type | Class | Earliest load issue |
|---|---|---|
| `000` | Cacheable | §3.1 or confirmed service |
| `001` | Normal NC | After the ordinary order and authorization checks, before retirement if eligible |
| `010` | Memory with IO attributes | Commit mark and required prior drains |
| `101` | Device with NC attributes | Commit mark and required prior drains, weak memory order |
| `111` | Device IO | Commit mark and required prior drains |

An NC exclusive read also needs commit authorization.
Stores require retirement and the older Sbuffer drain under L1DCache §3.2.
The uncached engine bypasses the data arrays, tag arrays, replacement state, predictor and cacheable transaction entries.
It permits no prefetch, cache fill or speculative early wakeup.

For a non-snoopable range PL2 uses `ReadNoSnp` or the applicable `WriteNoSnpFull` or `WriteNoSnpPtl`.
The default attributes are `SnpAttr=0, Cacheable=0, Allocate=0, EWA=0`.
Device and IO transfers set `Device=1`. Normal NC sets `Device=0`.

A device transfer preserves the exact address, size and byte enables.
PL2 neither combines nor widens these operations. A device read obtains its data from the endpoint.

The physical map must permit the selected access and CHI attributes.
An effective NC type alone cannot authorize a non-snoopable route to a coherent alias.
The platform supplies a safe route and the required cache maintenance for each permitted change of cacheability.
The baseline permits the non-snoopable path only under that contract.
Software serializes mixed-cacheability use with the required fences and cache flush.
An unsupported target or transfer shape requires a fault before commitment to a side effect.

A logical normal NC transfer can span a cache line.
The bridge partitions it into legal CHI requests within the translated span and assembles one result.
It reserves all required tracking before the first issue. A device access requires one legal exact transaction.
The LSQ handles page crossings and rejects an illegal device span before issue.

### 6.2 Concurrent execution

Each PL2 uncached slot holds the source key, hart, order position, class, endpoint, PA, size, mask, payload and exclusive flag.
It also holds dependency, issue, CHI identity, error, beat and completion state.
Independent slots can issue and complete out of order. Multiple slots can name the same endpoint.
A full slot table applies backpressure before acceptance.

An endpoint record remains live until no slot or ordering acknowledgment refers to it.
An address match reuses its record. A new range waits for a free record.

The endpoint key comes from the platform address map. It includes the ordering source.
A range cannot split across independent records for one source.
A new endpoint cannot displace a live ordering obligation.

The scheduler checks the byte span against older active operations and outstanding ordering obligations.
A conflicting write, required read order or exclusive dependency blocks issue until its condition holds.
The LSQ assigns nonzero `order` values (`1..255`, wrapping `255 → 1`) at post-commit authorization and holds `ord_admit_pending` across both split halves until PL2 admission.
Speculative normal NC reads carry `order = 0` and execute without ordered predecessor waits. They still enforce byte-conflict and fence dependencies.
Ordered page-crossing halves carry `is_split = 1` and match by live nonzero `(tid, order)` with opposite `is_frag1` bits, keeping independent `idx` response tags.
Speculative `order = 0` load halves carry `is_split = 1` and match by `(tid, lq_idx)` with opposite `is_frag1` bits. Unsplit requests carry `is_split = 0` and never pair.
The scheduler selects the oldest ready operation with fair rotation across harts.

Admission reserves a slot and an endpoint record together for each new ordered stream.
A blocked younger operation cannot take the last resource that an unaccepted predecessor needs.
A full table still accepts responses and ordering indications for live operations.

An ordered device stream uses Endpoint Order, `Order=0b11`, at the RN.
For the same source and endpoint, PL2 waits for the preceding ordering indication before the next ordered issue.
A read uses `ReadReceipt` or a permitted `RespSepData`.

A write uses the permitted DBID response, including a combined completion and DBID.
A stronger CHI hazard or architectural dependency still applies.
A receipt does not complete a read. A buffer grant alone does not complete a write.

An independent normal NC access can use `Order=0b00`.
Cross-endpoint dependencies require local enforcement under §6.3.
An older strongly ordered IO operation to a different endpoint blocks a younger ordered IO operation from that hart until completion.
A local conflict can require full completion even after an ordering acknowledgment.
PL2 retains each slot through the last required response and payload transfer or transfers those obligations to independent storage.

### 6.3 Fences, exclusives and completion

The order cut identifies the last predecessor in hart order.
The LSQ issues a cut only after it accounts for all older selected operations, including unissued predecessors.
It holds affected successors until `order_done`.
PL2 tracks the selected predecessor classes across local writes, accepted drains and external transactions.
It completes the cut after each reaches the observation point for the requested scope.

A device write with `EWA=0` waits for endpoint completion.
An empty predecessor set completes immediately. Unrelated classes can proceed.
A full queue cannot prevent a cut from observing prior completions.

An authorized NC LR or SC uses the CHI exclusive form and the system monitor.
The adapter preserves the monitor identity across the pair.
The LSQ allows one outstanding NC LR per hart. PL2 returns the monitor verdict in `exok`.

Unsupported registration and external faults remain distinct outcomes.
NC and device AMOs fault before issue. The exclusive rule applies only to eligible LR and SC operations.

A rejected offer can retry. An accepted device operation creates exactly one architectural outcome.
A late squash of an ordinary NC read cannot cancel a CHI obligation.
A plain NC fault follows its load response.

The LSQ consumes a committed device read error as zero data and one `device_load` event.
The PSQ records `nc_store_comp` on a failed committed store.
The LSQ records `nc_lr_unsupported` on an unsupported NC registration.
PL2 cannot duplicate these events through §3.9.

### 6.4 Reset and quiescence

Cold reset clears all validity, outstanding identities, presence bits, arbitration state and predictions.
Invalid RAM data has no effect. The system coordinates reset with the peers and the CHI link.
A warm shutdown stops new offers, drains accepted work, cleans dirty state and withdraws private copies before link deactivation.
Snoop service continues until the link permits withdrawal.
A local reset cannot abandon a credit, dirty obligation or accepted external transfer.

## 7. Parameters

### 7.1 Geometry

| Parameter | Default or derivation |
|---|---|
| Capacity, clusters `C`, banks per cluster `K` | 1 MiB, 2, 4 |
| Ways `W`, line bytes `B`, sector bytes `S` | 8, 64, 16 |
| `PAWidth`, tag subbanks per bank `U` | 50 bits, 2 |
| `NumSets`, sets per bank `D` | `Capacity / (W × B) = 2048`, `NumSets / (C × K) = 256` |
| Cluster capacity, bank capacity | `Capacity / C = 512 KiB`, `Capacity / (C × K) = 128 KiB` |
| Tag width `T` | `PAWidth - log2(B × NumSets) = 33` |
| Tag RAMs, raw bits per row | `C × K × U = 16`, `D / U = 128` rows, `W × T = 264` bits plus separate metadata |
| Data RAMs, shape | `C × K × W × B / S = 256`, `D × (8 × S) = 256 × 128` bits |
| Presence storage | `2 × Capacity / B = 32768` bits |
| Predictor RAMs, shape | One per tag subbank, `D / U × (1 + log2(W) + ConfidenceBits) = 128 × 6` bits |
| `ConfidenceBits`, `Threshold`, total predictor bits | 2, 2, `NumSets × (1 + log2(W) + ConfidenceBits) = 12288` |

Geometry factors are powers of two. All quotients are integral. The line size matches the coherent granule and both L1 caches.
Additional clusters increase capacity with fixed local depth. The physical tag width follows the new set count.

### 7.2 Resources

| Parameter | Default or derivation |
|---|---|
| `R`, service ports per cluster, write-capable subset | 3, 2, 1 |
| `AgeLimit`, speculative retry slots | 8 losses, one per fast lane |
| Entries per bank `M`, total | 16, `C × K × M = 128` |
| `DemandReserve`, `WriteReserve`, shared per bank | 2, 2, `M - DemandReserve - WriteReserve = 12` |
| Waiters per bank | `2 × M = 32` |
| Store, copyback, refill and snoop data buffers | 16, 8, 8, 4 line equivalents per RN |
| Snoop intake depth, PL2 snoop slots, issue width | 8, 8, 1 per cycle |
| Instruction and data prefetch queue depths | 8, 16 |
| PTE update depth, PTE width | 2, 64 bits |
| PL2 uncached slots, endpoint records, issue width | 16, 8, 1 per cycle |
| Uncached payload bytes, mask bits | `S = 16`, `S = 16` |
| CHI data bytes per beat, beats per full line | `F = 32`, `B / F = 2` |

The link configuration determines transaction ID, node ID and DBID widths.
Local identities retain the full width of their producer fields.
The return hint uses the common cycle counter. The comparison window stays below half its modulus.

The transaction allocator limits issue to available IDs and response capacity.
The protected resources in §3.4 form part of the stated totals.
A configuration requires nonzero shared and protected capacities and a legal CHI link width.
