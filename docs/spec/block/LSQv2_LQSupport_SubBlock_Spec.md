# LSQv2_LQSupport — shared parts: FreeList + partial-PA hash CAM + mask CAM — SubBlock_Spec

All statements in this file are requirements. Words in the prose of this file have the meanings in the project dictionary. Notation — tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Decisions in Force. 1. Interfaces (1.1 FreeList. 1.1a The PSQ Boundary. 1.2 `LqPAddrModule`. 1.3 `LqMaskModule`. 1.4 CallerIfcCL Outputs). 2. Internal State. 3. Functionalities (3.1 The RAR Hash. 3.2 The RAW Key. 3.3 The Three Match Kinds. 3.4 Delayed-Write Visibility. 3.5 FreeList Two-Phase Allocation and the Pending-Free Drain. 3.6 The Shared Squash-Mark Rule). 4. Timing. 5. Simplifications and Explicitly Out of Scope.

> **Parent spec:** Block §0 (concepts and invariants — part of this spec by inclusion), Block §2 (sizes), Block §4 (sub-block map).

> **Consumers:** RAR, RAW, LRQ (the FreeList and the CAM modules), PSQ (the FreeList only).

> **Implementation:** `src/cl/lsq_v2/lq_support.rs`.

LQSupport is the parts library that RAR, RAW, LRQ, and the PSQ free list share. The library has three reusable components. The FreeList decouples physical entry numbers from program order. The `LqPAddrModule` is a hashed partial-PA CAM, the match key store for release and violation matching. The `LqMaskModule` does byte-overlap matching. One shared spec states the hash and the three match kinds once, for all consumers. The library is not itself a queue. The library holds no LSQ semantics beyond the match definitions. Exact match semantics (§3.1–§3.3) are a hard requirement. Section 5 relaxes only the micro-architecture.

The terms below are the set's common vocabulary (Block §0, part of this spec by inclusion). This file makes no self-containment claim, because the file is a parts library. The boundary against the structures that consume the library stands once, at §1.1a. A `cflow` is the vector-STA/LDU output unit: all active element bytes of one uop in one 64 B line, one dcache beat. This library's FreeList meters cflows at the PSQ's STA-time allocation. A `flow` is one element access inside one vector uop. The flow is the static reservation unit behind `nsLsElem`. `nsLsElem` is the uop's static worst-case PSQ-entry reservation. `psLsElem` is the uop's cflow count, known at STA. The relation `psLsElem ≤ nsLsElem` always holds. The ORB name survives only as the over-reserve depth parameter. The ORB boundary is stated at §1.1a. This library supplies only the free-list primitive for the PSQ. The VSQ id (≡ `sq_phys_idx`) is the per-uop store age key of the VSQ-id space. This library never sees a VSQ id. The age matrix is the VSQ's (§3.5). The credit counter's owner is the PSQ. The counter is `free_credits`, and the parent reads it (§1.1a).

## 0. Decisions in Force

The LSQv2 variant is declared at Block §0. This file follows that declaration.

- **Registration-based RAW and FreeList-based RAR.** Both structures consume this library.
- **I2.** Sizes reference Block §2: `RARSize`, `RAWSize`, `LRQSize`, `PSQSize`, `ORBSize`. `ORBSize` is the over-reserve depth parameter, not an array size. This file declares no local constants.
- **I5.** At most one call for each interface in each cycle. Multi-entry operations use match masks, free masks, or offset arrays. A match mask is multi-hot by design. Consumers OR-reduce it or select the oldest set bit.
- **I6.** Behavior is deterministic (`det = 1`). The CAM is a deterministic scan. Iteration is by entry index, with no dependence on dictionary order.
- **Hash match semantics.** The hash formulas, the match kinds, the write-delay values, and the pending-free mask with its `free_width` drain are reproduced exactly. Only the banked write ports are dropped (§5). The partial free group rule stands at §1.1. No banked RAW or RAR instance needs `size % free_width == 0`.
- **The PSQ consumes the FreeList primitive.** The PSQ consumes this FreeList primitive as one instance for each bank. The count is `PsqBanks` instances (PSQ §0). The `PSQCredits` counter, its initial value, its ownership, and this library's slot-id-only role stand at §1.1a. The counter decrements by `nsLsElem` at admission. The counter increments at the STA-time release and at drain frees.

## 1. Interfaces

### 1.1 FreeList

RAR instantiates one FreeList for each bank. RAW instantiates one FreeList for each bank. LRQ instantiates one FreeList at its generation edge. PSQ instantiates one FreeList for each bank. Each bank instance holds only that bank's slots.

| Method | Kind | Signature | Per-cycle bound |
|---|---|---|---|
| `can_allocate` | combinational read | `(offset) → bool` — `offset < available`, with `available` defined below | any (pure query) |
| `allocate_slot` | combinational read | `(offset) → entry_id` = `free_list[headPtr + offset]` | any |
| `do_allocate` | CalleeIfcCL | `(count)` — confirms allocation and advances `headPtr += count` at `@update_ff` | 1/cycle, `count ≤ alloc_width` |
| `free` | CalleeIfcCL | `(free_mask: size bits)` — the call accepts the whole mask at full width in one call (≤ `size` bits). A squash's frees land in one intra-pass step. The mask carries only the entries that the squash frees now. An entry whose TLB response is still in flight is marked, not freed. That entry enters the mask on a later step. A one-call return therefore covers `LRQSize` only when nothing is held (§3). The accepted bits go into the `state_free_mask` pending-free set (§2). `free_width` is the drain rate over that mask, not an accept bound. The drain pops at most `free_width` entries in each cycle until the mask is empty (§3). A slot becomes allocatable on the drain step that pops it. A slot never becomes allocatable on the burst's own edge (FL-2, per drained slot). A partial final group is legal. Its valid mask names only the popped bits (§3.5). No `size % free_width == 0` rule binds a banked RAW or RAR instance. | 1 call/cycle carrying a `size`-bit mask, draining ≤ `free_width`/cycle |
| `empty` / `valid_count` | combinational read | `free_slot_cnt == 0` / `size − free_slot_cnt` | any |

- **`prior_confirmed_this_cycle`** is the `can_allocate` formula's in-cycle term. The term counts the confirmations that `do_allocate` calls already made in this cycle. Those confirmations are not yet in `headPtr`, because `headPtr` advances at `@update_ff`. The exact form counts those confirmations against the tail. `headPtr` alone lags the confirmations by one cycle. The bank-local available count is `available = state_fl_count − prior_confirmed_this_cycle`. The count `state_fl_count` is registered state (§2). A confirmed allocation decrements it at the edge. A physically returned slot increments it at its drain edge. A pending-free bit adds nothing before its drain pop. For `k` requests to one bank, the grant is the first `min(k, available)` requests. The order is the presentation order in the call. No later request takes a slot while an earlier same-bank request waits. A denied request keeps its request at its presenter or in replay. The wake read `available > 0` is a hint only. The re-presented request re-arbitrates against the then-current count. No new counter stands. The existing `state_fl_count` is the count. No new array, CAM, scan, or index port stands.
- **Alloc width for each consumer:** RAR = `LoadPorts`, RAW = `LoadPorts`, LRQ = `MaxFlowNum`, PSQ = `MaxFlowNum`-derived. The PSQ width is a declared width, retained as an over-wide safe bound. `write_addr` is a per-cflow call. The call carries one slot for each call, at most `storeAddrPorts + VStoreAddrPorts` calls in each cycle. The PSQ aggregates each cycle's `write_addr` allocations and early-form park allocations into one `do_allocate` call for each FreeList instance in each cycle (PSQ §3.1, §3.2). The count is that cycle's allocations from that list, both forms together. The `write_addr` part is at most `storeAddrPorts + VStoreAddrPorts`, 3 at parity. The park part is at most `storeDataPorts + VStoreDataPorts`, 3 at parity. The count is therefore at most 6 at parity. The count stays within the declared width. `psLsElem` is the uop's total cflow count across its STA run, not the single-cycle `do_allocate` count. No `MaxFlowNum`-sized call reaches the PSQ instance. The width stands with no re-derivation (PSQ §1.1, §3.1). `free_width` takes its value at its Block §2.3 home. `free_width` is the drain rate over the `state_free_mask` pending-free set (§2, §3). `free_width` is not a per-call accept cap. An accept call carries the whole `size`-bit mask (the `free` row above).
- **Instance count.** RAW holds `RawBanks` instances. Each RAW instance has `size = RAWSize / RawBanks`. RAR holds `RarBanks` instances. Each RAR instance has `size = RARSize / RarBanks`. PSQ holds `PsqBanks` instances. Each PSQ instance has `size = PSQSize / PsqBanks`. LRQ holds one instance of `size = LRQSize`. No per-thread admission floor exists. No method takes a `tid` argument. A slot from a bank instance can go to either thread. The slot stays in its bank.
- **The pacing pair.** Two widths govern generation, and no cycle ever sums them. Block §2.3's `FlowIssueRate = 1` paces generation at 1 cflow per cycle per pipeline. LRQ FreeList's `alloc_width = MaxFlowNum` bounds the single combined `do_allocate(m)` request list. Each cycle confirms the longest prefix `m` fitting exact `free_count`. Sources re-present any refused tail next cycle.
  Under this pacer, a cycle's generation union holds at most `LoadPorts` events. Each LoadUnit instance presents at most one generation event per cycle. A frag1 half births in a later cycle than its head (LoadUnit §3.6 #2). A maximal uop's cflow set is born across `MaxFlowNum` cycles rather than in one cycle. Every request list satisfies `k ≤ MaxFlowNum`, and `k > MaxFlowNum` is a hard raise.
- **Exact prefix grant, no headroom rule.** Every consumer uses the exact form above. No consumer leaves headroom of one `alloc_width`. No rule requires `free > LoadPorts`. A bank with `available = 1` grants one request. A bank with `available = 3` grants three requests. The minimal RAW bank holds 3 entries. That bank can therefore register one, two, or three lanes. The grant never exceeds the slots physically returned. FL-1 therefore stands unchanged.
- **Wrap discipline.** The head, the tail, and the count are monotone extended counters. The counters never wrap. A bare modular `<` on wrapped pointers is wrong across a wrap. Every comparison uses the extended count space. A hardware realization carries the counters at `IdxW(size) + 2` bits. That width is the set's extended-position width discipline (Block §0). Only differences are ever compared. A live difference never exceeds `size`. The modulus is at least `4·size`. Every such difference therefore stays exact, and the wrap is unobservable. The CL model's unbounded counters state the same rule without the width. The age key over these positions follows the same projection law (Block §2).
- **Invariant FL-1 (never double-alloc).** An entry id between `headPtr` and `tailPtr` is handed out at most once in each generation. A `free` of an already-free id is a hard raise. Under the shared instances, a slot that one thread frees can go to the other thread. The exactly-once guard keys on the global id. The guard does not key on a per-thread id space.
- **Invariant FL-2 (freed-slot delay, per drained slot).** A slot accepted at cycle N is allocatable at N+2 at the earliest. The slot is allocatable only after the drain pops it. A burst of `k` freed entries becomes allocatable over `⌈k / free_width⌉` cycles. The burst becomes allocatable one drain step at a time. The burst never becomes allocatable all at once. The burst never becomes allocatable in the accept's own cycle.

### 1.1a The PSQ Boundary

The FreeList primitive serves the PSQ free lists. The PSQ holds `PsqBanks` instances, one for each bank. Each instance allocates that bank's entries per cflow at STA time. Frees land at drain. This library supplies only the slot-id primitive: allocation, free, and the available-count judgment. The PSQ owns its policy. No ORB array exists, and no ORB policy home remains. The `PSQCredits` free counter is not a FreeList instance. The counter's initial value is `PSQSize + ORBSize`. The counter is `nsLsElem`-granular. The counter is the PSQ's own counter, `free_credits` (PSQ §2). The PSQ owns the counter. The parent reads the counter combinationally for its admission and NSQ-promotion tests. The parent holds no credit flip-flop (Parent §2). The FreeList meters actual entry ids at STA. The counter and the free list answer different questions. The counter answers: may I reserve. The free list answers: which slot do I take.

**Capacity bound.** The credit counter never exceeds the physical PSQ size plus the over-reserve depth parameter. The bound is not an equality. The credit counter moves at admission reserve while no free-list slot moves. No equality therefore holds at this library. The two-term conservation is the PSQ's statement, not this library's. The conservation adds the credit counter and the outstanding-reservation ledger. The sum equals the PSQ free lists' total `free_slot_cnt` plus the over-reserve parameter. The total sums the `PsqBanks` bank counts. The ledger's records are the PSQ's own (PSQ §3.7). This file owns the free-list primitive only. This file neither declares nor asserts the PSQ's ledger. The relation `psLsElem ≤ nsLsElem` holds by construction. The relation `nsLsElem ≤ MaxFlowNum` holds (Block §2.6).

### 1.2 `LqPAddrModule`

RAR and RAW instantiate this module with different key widths.

| Method | Kind | Signature | Bound |
|---|---|---|---|
| `write` | CalleeIfcCL | `(entry_id, key)` — the key becomes CAM-visible after `num_w_delay` cycles (RAR 1, RAW 2 — the delayed-write model) | 1/cycle, ≤ `num_write` keys |
| `read` | combinational read | `(entry_id) → key` — the read presents the committed key (1-cycle RegEnable semantics) | any |
| `violation_match` | combinational read | `(query_key) → match mask` — match kind 1 (§3.3) | 1/cycle for each P0 slot — ≤ `P0Slots`/cycle for the RAW instance |
| `release_violation_match` | combinational read | `(query_key) → match mask` — match kind 2 (§3.3) | ≤ `RarBankPorts`/cycle for each RAR bank; presentation ≤ `LoadPorts`/cycle |
| `release_match` | combinational read | `(hashed_line_key) → match mask` — match kind 3 (§3.3) | 1/cycle, in the key's bank only |

`num_write = 3` is the write-bank count. The count is recorded for write-delay timing and initial-value-fold timing. The read side and the match side have no cap of 3. Match ports are per kind per instance, as the table states. Each kind's bound stands in the table. The combined bound matches RAR §3.2's `LoadPorts` + 1 bound. The CL model scans the whole array for each query.

### 1.3 `LqMaskModule`

RAW instantiates this module.

| Method | Kind | Signature | Bound |
|---|---|---|---|
| `write` / `read` | as §1.2 | the key is the 8-bit chunk summary of the byte-present bitmap. The bitmap is the uniform forwarding key's 64-bit bitmap (Block §0, §2.1). The RAW entry stores the summary only (RAW §0, §2). | 1/cycle, ≤ `num_write` keys |
| `overlap_match` | combinational read | `(query_mask) → match mask` — an entry matches if and only if `(query_mask & entry_mask) != 0`. Both masks are 8-bit chunk summaries. The test is a necessary condition for byte overlap. | ≤ `RawBankPorts`/cycle for each RAW bank |

### 1.4 CallerIfcCL Outputs

**None.** LQSupport is purely reactive. Consumers query the library through CalleeIfcCL calls and combinational reads. The library drives no CallerIfcCL output.

## 2. Internal State

| Variable | Type | Description |
|---|---|---|
| `state_free_list[size]` | FF list[int] | Idle entry ids, reset to `0..size−1`. |
| `state_fl_head` / `state_fl_tail` | FF int (monotone extended) | alloc / recycle counters (never wrapped — the §1.1 wrap discipline). Per-uop VLQ allocation and the PSQ free list consume the same primitive. The discipline therefore covers every queue in the set. |
| `state_fl_count` | FF int | free slot count |
| `state_free_mask[size]` | FF bitset | the pending-free set. `free(mask)` writes the accepted bits here at full width (≤ `size` in one call). No accept-side cap exists, and no back-pressure queue exists. The drain (§3) pops at most `free_width` bits in each cycle. The drain pops in ascending entry-index order (det=1). A slot is not allocatable until its own drain step pops its bit. The mask, not the `free` call, gates reuse. Exactly once: a bit is delivered only for an entry that is not already pending here. Over one occupancy, an entry contributes exactly one free. A duplicate bit is a protocol bug and a hard assert. A duplicate bit is already pending, or the bit arrives again after its drain step returned the slot. A duplicate bit never returns the slot a second time. The producer-side precondition stands at LRQ §3.5: a producer frees only an entry that is still live. This primitive enforces the pending-side half. The mask is per-instance. A bank instance mask spans only that bank's slots. A producer sets bits only for its own queue's entries. A squash burst is a per-`tid` event. The burst sets exactly the bits of the entries that the event freed. Those entries are that `tid`'s entries, and no others. The burst never sets the other thread's entries. The two threads' entries share the mask. |
| `state_cam_key[consumer][size]` | FF int | committed keys (hashed PA / mask) |
| `state_cam_pending[(entry_id, key, visible_at)]` | FF list | in-flight delayed writes (the `num_w_delay` model) |

**State mutation discipline:** all `state_*` state mutates only in `@update_ff`. The `write`, `free`, and `do_allocate` calls buffer into pending lists (Layer 1). Queries read committed state combinationally.

## 3. Functionalities

### 3.1 The RAR Hash — `gen_partial_paddr_rar(paddr) → 16 bits`

The low 6 bits (the 64 B line offset) are dropped. Bit *i* of each field is an XOR fold:

```text
low[i]  = paddr[6+i] ^ paddr[49−i]           for i = 0..4      # paddr[6..10] ⊕ paddr[49..45]
high[i] = paddr[6+i] ^ paddr[17+i] ^ paddr[28+i] ^ paddr[39+i]  for i = 0..10     # covers paddr[6..49] once each within the high fold (the low fold re-folds [6..10] and [45..49]. The overlap is harmless: the hash stays a deterministic function of the PA, false positives only)
result  = (high << 5) | low
```

### 3.2 The RAW Key — `gen_partial_paddr_raw(paddr) → 24 bits`

The key is the folded 24-bit key. The key's `[23:2]` is `paddr[27:6] XOR paddr[49:28]`. The key's `[1:0]` is `paddr[5:4]`. A bare `paddr[27:4]` extraction drops the 4 sub-16 B-word bits below `DCacheVWordOffset`. The fold breaks the deterministic 256 MB alias. Bit 28 lands in the compared `[23:2]`. The remaining collisions are the fold's structural aliases and rare hash collisions. A structural alias is an address pair that differs in both bit `j` and bit `j+22`. The two differences cancel in the XOR. That aliasing is deterministic, not rare-random. The PA width is `PAWidth` = 50 bits (Block §2, the parameter home). The RAR hash (§3.1) already covers bit 49. The cache-line check (§3.3, kind 1) compares the folded line number `[23:2]` exactly. The key's `[1:0]` has no match consumer. Kind 1 compares `[23:2]` only. The bits `[1:0]` stay as part of the folded key.

### 3.3 The Three Match Kinds

| Kind | Semantics |
|---|---|
| **1. `violation_match`** (RAW store-side query) | an entry matches if and only if `entry_key[23:2] == query[23:2]` (the line number) — a pure line match. No word-equality term exists. No `whole_line` bypass exists. Byte-range intersection is `overlap_match` at P1. |
| **2. `release_violation_match`** (RAR query) | exact equality `entry_key == query_key` (the 16-bit hashed key) |
| **3. `release_match`** (RAR release marking) | exact equality against the hashed release line address |

All three kinds return a match mask over entries. The mask is multi-hot when several entries match. The consumer applies its own `allocated`, age, and flag filters on top. **Fail-safe direction, for each match kind**. All three keys are deterministic functions of the PA. The same address therefore always matches. No false negatives exist. Dropping bits only merges addresses. A mismatch is therefore only a false positive. A false positive is a spurious flush or a spurious violation report. A false positive is never a missed violation. For kind 3, the false positive takes a specific form. The form is a spurious release mark on an entry that the release did not concern. The mark is set-only and non-consuming. The mark's only downstream manifestation is a spurious violation report at the consumer. RAR §5 documents that direction as benign. The kind-1 no-false-negatives property holds because no word-equality term exists. That term could miss a real cross-word partial overlap.

### 3.4 Delayed-Write Visibility

A `write` at cycle N makes the key visible to the three match queries at cycle `N + num_w_delay`. The `visible_at` list records that cycle for each in-flight write. A `read` presents committed keys (RegEnable semantics). A same-cycle double write to one entry is a hard raise. **This delay is behaviorally load-bearing**. RAR folds the release window into the entry's initial `released` value. RAR does so precisely because a just-written key is not yet matchable (RAR §3.1).

**Derived free-versus-visibility invariant.** No slot recycles before its written key is match-visible. The CAM consumers are RAR (delay 1) and RAW (delay 2). The earliest free of a written entry is write+1. A revoke reads the s3 response. A same-cycle squash is excluded by the registration condition. A frontier release contradicts the registration condition in the alloc cycle. FL-2 then makes the slot allocatable at free+2 at the earliest. That is write+3. Visibility lands at write+1 or write+2. Reuse therefore always follows visibility, the boundary cycle included. No kill-on-free rule and no exclusion window are needed.

### 3.5 FreeList Two-Phase Allocation and the Pending-Free Drain

Allocation is two-phase. The `can_allocate(offset)` and `allocate_slot(offset)` calls preview speculatively. The `do_allocate(count)` call confirms, and `state_fl_head` advances at the edge. The `free(mask)` call accepts at full width into `state_free_mask` (§2). The accepted slots recycle through the drain, at most `free_width` in each cycle (FL-2, per drained slot). Wrap uses monotone extended counters (§1.1). Wrap never uses modular pointer arithmetic on wrapped values.

**Free drain.** The `free(mask)` call accepts the mask at full width into `state_free_mask` in a single call. No accept-side width applies. No back-pressure queue exists. The drain pops at most `free_width` entries in each cycle. The drain pops the lowest set bits, in ascending entry-index order (det=1). The LRQ instance drain is fair instead: a rotating cursor starts each drain step after the last popped index and wraps. The cursor pops at most `free_width` set bits in cursor order. Every pending-free LRQ slot therefore pops within a bounded number of drain steps. Continuous low-index frees cannot starve a high-index slot. Other instances keep ascending order. The drain clears each popped bit from the mask. Each popped slot is allocatable from the following edge. The drain runs in every cycle until `state_free_mask == 0`. `free_width` is this drain rate, not a per-call accept cap (the §1.1 `free` row). No `size % free_width == 0` invariant binds a banked RAW or RAR instance. The parity RAW bank holds 14 entries. The parity RAR bank holds 24 entries. The minimal RAW bank holds 3 entries. The minimal RAR bank holds 6 entries. Depths 14, 3, and 6 do not divide by `free_width = 4`. Depth 24 does divide by 4. Each depth is legal under the partial group rule below. The burst delay stands at §1.1 (FL-2). That delay is the burst's only consequence. FL-2 holds per drained slot. Nothing outside this primitive observes the drain. No caller-visible back-pressure appears (LRQ §3.5). Under a bank instance, the lag computes against that bank depth. A burst is a per-`tid` event. The value `k` is therefore bounded by the bursting `tid`'s live entries in that bank. The drain serves each instance mask at `free_width = 4`. One thread's burst can therefore delay the other thread's slot reuse in that bank by the burst's full drain time. A burst in one bank delays no slot in another bank. Each bank mask drains on its own instance.

**Consumer stages.** The LRQ allocates at the generation edge in one combined `do_allocate(m)` in each cycle. The value `m` is the accepted prefix of the cycle's generation list. The list itself is `k`, the cflows generated in this cycle. The declared bound is `k ≤ MaxFlowNum` (§1.1, the pacing pair). The generator presents only the cycle's generation union. The union's bounds stand at §1.1 (the pacing pair). The declared width is a ceiling that sizes the call. The declared width is not a required call width. The scalar-instance form stands at §1.1. The accept is partial. The confirm covers only the prefix that the exact `free_count` admits. The refused tail is re-presented by its sources in the next cycle. The LRQ does not allocate per pipeline pass at s2 or s3. The PSQ allocates one cflow for each `write_addr` call. Here `psLsElem` is the number of calls that constitute one uop's allocation. The aggregation and its count bound stand at §1.1. Per-call `allocate_slot(offset)` previews accompany the aggregate confirm. The PSQ's declared `alloc_width = MaxFlowNum` is an over-wide safe bound. The PSQ width is not a required call width (§1.1).

**Out of scope here: the VSQ-id age matrix.** The VSQ-id age relation is the VSQ's. The VSQ owns and exports the relation, as `age_matrix(a, b)` (VSQ §1.3, §3.4). The relation is the Block §0 predicate, exported combinationally. No matrix is stored. The VSQ-id space is the VSQ's own. This library never sees a VSQ id. The matrix's consumers are the PSQ's forwarding youngest-match (PSQ §3.3) and the frontier predicate `is_not_before(frontier, sq_snap)` (Block §0). Those consumers do not make the matrix PSQ state or parent state. The parent only cross-references the matrix (Parent §2). The PSQ §2 state list holds no `age_matrix`. The matrix is not a support-library primitive. The matrix keys on VSQ ids, and its build site is VSQ enqueue. This cross-reference keeps the shared-infra inventory complete.

**Drain update formulas.** The §1.1 table names (`headPtr`, `tailPtr`, `free_list`) are §2's state (`state_fl_head`, `state_fl_tail`, `state_free_list`). In each cycle, the drain step pops P. P is the at most `free_width` lowest set bits of `state_free_mask`, in ascending entry-index order. The popped set is the free group. Its valid mask is exactly P. A group with fewer than `free_width` bits is a partial group. A partial group is valid in full. No padded bit stands. No slot outside P returns in that step. Example: a parity RAW bank holds 14 entries. A burst frees all 14 entries. The groups pop 4, 4, 4, and then 2 entries. The last valid mask names 2 slots only. Those 2 slots return at that drain edge. No divisibility rule rejects the depth 14. For each popped bit `b`, in that order, the step does three updates and one clear. The step writes `state_free_list[state_fl_tail mod size] = b`. The step increments `state_fl_tail` by 1. The step increments `state_fl_count` by 1. The step clears `b` from the mask. All of these commit at `@update_ff`. A popped slot joins the allocatable window (`state_fl_head`..`state_fl_tail`) from the following edge (FL-2). The drain never advances the tail over a bit that a `free` call sets in that same cycle. A `free` call only sets mask bits. A bit becomes drain-eligible in the cycle after the bit is set. Bits set in earlier cycles drain normally in a cycle where a `free` call lands. Allocation is the mirror. The `do_allocate(count)` call commits `state_fl_head += count` and `state_fl_count -= count` at `@update_ff`. The call hands out `state_free_list[(state_fl_head + i) mod size]` for `i` in [0, count). **Modulo-index rule:** every free-list access indexes by the extended counter modulo `size`. The counters themselves never wrap. All comparisons use the extended values.

### 3.6 The Shared Squash-Mark Rule (RAR and RAW)

**Scope.** RAR and RAW share this rule. The LRQ's squash is a different mechanism, its kill-filter (LRQ §3.5). The LRQ does not use this rule. RAR §0 and §1.1 and RAW §0 and §1.1 cite this section. Those files state only their structure-specific pointers.

**The rule.** On `squash_cancel`, MARK every entry whose `rob_idx` is in the marked instruction range. With `include_inst`, the test is `is_not_before(entries[i].rob_idx, boundary_rob_idx)`. The boundary instruction dies. The test is the wrap-aware at-or-younger test (Block §0). Without `include_inst`, the test is `is_after(entries[i].rob_idx, boundary_rob_idx)`. The boundary survives. The test is the wrap-aware strictly-younger test. The boundary is a ROB slot. The boundary rides in the extended `m = ROBIdxW + 2` form that the ROB publishes. No squash source emits a `uop_idx`. The test therefore keys on `rob_idx` alone. The wrap-aware predicate form used here is Block §0's ring comparison. The reservation-pointer interval test reuses that same form. No new predicate is introduced for that test.

**MARK is not free.** The mark is the whole logical effect. The entry is logically dead at its release's mark. The mark lands in one cycle. The physical FreeList return is asynchronous. The return drains under FL-2 (§1.1, §3), at most `free_width` entries in each cycle.

**Structure-specific pointers.** The pointers stand at the consumers, not here. For RAR, the mark's free law is RAR §3.3 #2 (the squash-mark arm). For RAW, the mark's free law is RAW §3.2 #2. RAW's P0 gates and nuke gates are RAW §3.3.

## 4. Timing

| Operation | Latency |
|---|---|
| `can_allocate` / `allocate_slot` / match queries / `read` | combinational (same cycle) |
| `do_allocate` / `free` commit | 1 edge |
| freed slot re-allocatable | the edge after its own drain step (FL-2, per drained slot — ≤ `free_width` slots in each cycle, §3. A `k`-entry burst takes `⌈k / free_width⌉` cycles) |
| written key matchable | `num_w_delay` cycles (RAR 1, RAW 2) |

Phase ordering: queries in `@update_once` see committed keys only. A key written in this cycle is invisible, regardless of the delay model. The delay is at least 1 by construction.

## 5. Simplifications and Explicitly Out of Scope

- **No banked write ports.** The CL CAM is a list scan. Banking (`numWBank = 8`) is a hardware floorplanning concern. Only the delay and the match semantics are modeled, because those are behavioral.
- **`LqVAddrModule` is not built.** The virtual-address CAM has no users.
- **No age selection lives here.** Oldest-wins and youngest-wins live in the consumers (RAW §3, RAR §3). The VSQ-id age matrix is the VSQ's (§3.5). The matrix is not a support-library primitive, and the matrix is not PSQ state.
- **No multi-port arbitration exists.** One query of each kind in each cycle suffices for the CL consumers. Each query runs on its own lane or bank port. The only arbitration is the RAR bank grant and the RAW bank queue (RAR §0, RAW §0). For the RAR instance, the query rule applies per bank query port. At most `RarBankPorts` queries search one bank in each cycle. Presentation stays `LoadPorts` queries plus 1 release. An excess query stalls at its presenter lane (RAR §0). No staging array exists. For the RAW instance, the rule applies per bank query port. `violation_match` and `overlap_match` are each evaluated once for each contributor latched at P0. At most `RawBankPorts` of each are evaluated for one bank in each cycle at P1. The total presentation width stays `P0Slots` (RAW §3.3).
- **No separate generic data module.** The `LqRawDataModule` as a separate generic base is collapsed into the two concrete modules.
- **The `PSQCredits` counter is not here (§1.1a).** Credit arithmetic lives with the counter's owner, the PSQ (`free_credits`, PSQ §2). The parent reads the counter for admission. The cancel-path return is also the PSQ's. The PSQ computes `credit_return` from its own `nsLsElem` and `psLsElem` records. The `redirect_clean` payload carries no `credit_return` field (§1.1a). This library provides the slot-id primitive only.
- **RAR and RAW keys stay fragment-free.** RAW runs at line granularity, with one payload slot for each cflow. The 24-bit key and the mask CAM serve that granularity. No key variant and no mask variant is added for per-fragment payload slots.
