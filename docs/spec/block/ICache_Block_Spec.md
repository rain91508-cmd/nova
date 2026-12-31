# ICache — Instruction Cache Block Specification

All statements in this file are requirements. Words in the prose of
this file have the meanings in the project dictionary. Notation —
tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Concepts and Invariants. 1. Scope and Role.
2. Parameters and Configuration. 3. Interfaces (3.1 Fetch request
port. 3.2 Fetch response port. 3.3 Memory ports. 3.4 Translation
ports. 3.5 Flush port).

4. Mechanisms (4.1 Lookup. 4.2 Translation
contract. 4.3 Parking. 4.4 Miss entry and coalescing. 4.5 Line
fill.

4.6 Replacement. 4.7 Flush. 4.8 Backpressure. 4.8a Dual service.
4.8b Trace access and invalidation. 4.8c Prefetch install.
4.9 Reset).
5. Timing and Flows. 6. Prohibitions.

ICache serves instruction windows to Fetch (Fetch §3.4). ICache
owns the instruction cache lines. ICache owns miss tracking and
request coalescing. ICache translates each request through the
neighbour translation interface. One cycle accepts up to
`maxFetchReqPerCycle` requests. ICache predicts nothing and
steers nothing.

## 0. Concepts and Invariants (normative)

The dictionary defines cache line, cache set, cache way, tag,
miss entry, waiter, and line fill. This section states the ICache
invariants for those concepts. This section does not restate the
dictionary definitions.

The cache is virtually indexed and physically tagged. The set
index comes from the virtual address. The tag compare uses the
physical tag. Translation runs on every access. Translation runs
in parallel with the set lookup.

One request names one window. The window lies inside one cache
line. No request straddles a line. Validity stays
line-granular. The dual-request form splits data storage
into banks. One bank holds one window span of each line
half. Tag storage stands in each bank of a line pair. A successful data response carries the requested bytes.

Section §4.8b defines a check without data.

Every accepted request gets exactly one response. No accepted
request is lost. A response names its request by `txn_id`.
Responses can arrive out of order.

The execute permission comes from the fresh translation. No
permission stands in the tag. No address-space identity stands
in the tag. A stale permission cannot survive a fence.

The cache holds no dirty line. Invalidation needs no writeback.
Eviction is silent. No eviction notice exists.

## 1. Scope and Role

ICache is a neighbour of the frontend. ICache is not a frontend
child (Frontend §1). Fetch is the only request source. The
translation neighbour owns the instruction TLB. The memory
neighbour owns the backing store.

ICache owns line storage and tag storage. ICache owns the
replacement state. ICache owns each miss entry and waiter list.
ICache owns the translation-wait buffer. ICache owns the flush
epoch.

ICache does not own translation. ICache does not own the page
walk. ICache does not own fetch steering. ICache learns no fetch
target fact. ICache learns no prediction fact.

A reserved maintenance interface exists by name only. The ports
`cache_ctrl_cmd_icache` and `cache_ctrl_ack_icache` are reserved.
No such port is implemented. The flush port and the physical invalidation interface of §4.8b are independent.

## 2. Parameters and Configuration

Each default is the parity default. A shared parameter stands at
its home spec. This table references that home. The width
parameters name interface field widths. No width parameter
is a separate configuration input.

`PageOffsetWidth` is 12.
`AddrWidth` is 64. `FaultWidth` is 16. `TxnIdWidth` is 16.
These widths are fixed. No configuration sets a width.

| Parameter | Default | Meaning |
|---|---|---|
| `NumSets` | 4 | Cache sets in the array |
| `Assoc` | 2 | Ways in one set |
| `CacheLineWidth` | 64 | Bytes in one cache line |
| `CacheSize` | 512 | Total bytes, derived below |
| `NumMissEntries` | 4 | Miss entries in the tracker |
| `MaxWaiters` | 8 | Waiters on one miss entry |
| `NumBanks` | 4 in the dual-request form | Data banks. The single-request form has one bank |
| `TWBSize` | 4, or 8 in the dual-request form | Translation-wait buffer slots |
| `ResponseDepth` | 36, or 40 in the dual-request form | Response ring slots |
| `PageOffsetWidth` | 12 | Page offset bits |
| `AddrWidth` | 64 | Address width |
| `FaultWidth` | 16 | Fault cause width |
| `TxnIdWidth` | 16 | Transaction identity width |
| `FT_SIZE` | — | Shared parameter (BACv2 §2 `FT_SIZE`) |
| `ThreadIdWidth` | — | Shared parameter (Fetch §3 `ThreadIdWidth`) |
| `maxFetchReqPerCycle` | — | Shared parameter (Frontend §2 `maxFetchReqPerCycle`) |

`CacheSize` equals `NumSets * Assoc * CacheLineWidth`. The value
is derived. No configuration sets it directly. `NumSets`, `Assoc`,
and `CacheLineWidth` are powers of two. `NumSets` is
the configuration input. Construction refuses a `NumSets`,
`Assoc`, or `CacheLineWidth` that is not a power of two.
Construction refuses `NumMissEntries`, `MaxWaiters`, or
`TWBSize` below 1.

`CacheLineWidth` is at most 64.
Construction refuses a larger value. `Assoc` is at most 32.
Construction refuses a larger value.

`MaxWaiters` is at most 8. Construction refuses a larger value.
`NumMissEntries` is a power of two. Construction refuses
another value.

Size fields carry a byte count. No log encoding stands on
any size field. The width of a size field is derived. The
width holds the largest count of that field. The request
size width is `log2(FT_SIZE) + 1`. The memory size width
is `log2(CacheLineWidth) + 1`. The request byte count is
at most `FT_SIZE`.

`IndexWidth` equals `log2(NumSets)`. `BlockOffsetWidth` equals
`log2(CacheLineWidth)`. The physical tag width is derived. It
equals `AddrWidth - IndexWidth - BlockOffsetWidth`.

`MissIdWidth` equals `log2(NumMissEntries)`. The parity width
is 2. `WaiterCountWidth` equals `log2(MaxWaiters) + 1`. The
parity width is 4. `ResponseDepth` is at least
`NumMissEntries * MaxWaiters + TWBSize`. Construction
refuses a smaller value.

The geometry constraint is `IndexWidth + BlockOffsetWidth <=
PageOffsetWidth`. Construction refuses a violation. The
constraint removes the synonym hazard. No synonym detection
exists. No aliasing is permitted at any configuration. The
other parameters are configurable inside their constraints.
Construction refuses each violation. No dead parameter exists.

The window constraint is `FT_SIZE <= CacheLineWidth`. Construction
refuses a violation. One request then lies in one line. No
runtime split exists.

`NumBanks` is a power of two. Construction refuses another
value. Construction refuses `NumBanks` above
`NumSets * CacheLineWidth / FT_SIZE`. The bank
granularity is one `FT_SIZE` window. The bank index is the window chunk index modulo
`NumBanks`. The chunk index is the virtual address divided
by `FT_SIZE`. At the dual-request default, address bits
`[6:5]` name the bank. The bank index comes from the
virtual address. Bank selection runs in parallel with
translation. The set index rule does not change. The
virtual index rule does not change. One line stands as
two halves in an adjacent bank pair. Each bank of the
pair holds the tag of the line. Replacement state stands
once for each set. No bank holds replacement state.

## 3. Interfaces

### 3.1 Fetch request port

The request and response signals in §3.1 and §3.2 apply per
lane. Frontend §2 defines `fetchFTWidth`. §4.8a defines dual
service. Each lane has independent valid and ready signals.

Fetch issues one initial window request per FT. Fetch §4.4a controls reissue.

Each request lane carries one request. Lane 0 carries the
older request. Acceptance is a prefix of the lanes. No
cycle accepts the younger lane and refuses the older lane.

Two lanes that name one bank conflict. The older lane
wins the bank. The younger lane stays unaccepted. Fetch
retains the younger request (Fetch §3.4).

The request carries the virtual-machine context. The translation
neighbour needs no other state. Fetch privilege is the actual
privilege. Modified-privilege controls do not apply to fetch.

| Signal | Width | Meaning |
|---|---|---|
| `icache_req_check_only[maxFetchReqPerCycle]` | 1 | Access and line check without a data read |
| `icache_req_valid[maxFetchReqPerCycle]` | 1 | Request is valid |
| `icache_req_ready[maxFetchReqPerCycle]` | 1 | ICache accepts the request |
| `icache_req_vaddr[maxFetchReqPerCycle]` | `AddrWidth` | Window-aligned virtual address |
| `icache_req_size[maxFetchReqPerCycle]` | `log2(FT_SIZE) + 1` | Requested byte count |
| `icache_req_tid[maxFetchReqPerCycle]` | `ThreadIdWidth` | Thread of the request |
| `icache_req_txn_id[maxFetchReqPerCycle]` | `TxnIdWidth` | Transaction identity |
| `icache_req_cur_priv[maxFetchReqPerCycle]` | 2 | Current privilege |
| `icache_req_satp[maxFetchReqPerCycle]` | 64 | First-stage translation root |
| `icache_req_mxr[maxFetchReqPerCycle]` | 1 | Make-executable-readable control |
| `icache_req_sum[maxFetchReqPerCycle]` | 1 | Supervisor user-access control |
| `icache_req_v[maxFetchReqPerCycle]` | 1 | Virtualization mode |
| `icache_req_force_virt[maxFetchReqPerCycle]` | 1 | Force-virtualized fetch |
| `icache_req_vsatp[maxFetchReqPerCycle]` | 64 | Virtual-supervisor translation root |
| `icache_req_hgatp[maxFetchReqPerCycle]` | 64 | Guest translation root |
| `icache_req_hade_m[maxFetchReqPerCycle]` | 1 | Machine access delegation |
| `icache_req_hade_h[maxFetchReqPerCycle]` | 1 | Hypervisor access delegation |
| `icache_req_menvcfg_pbmt[maxFetchReqPerCycle]` | 1 | Machine page-based memory type enable |
| `icache_req_henvcfg_pbmt[maxFetchReqPerCycle]` | 1 | Hypervisor page-based memory type enable |

The request size is a power of two. The request address is
aligned to the request size. A presentation that breaks
either rule is a protocol violation. The producer holds this
contract. No hardware check stands in the request path. An
assertion fails the run on a violation.

The all-ones `txn_id` is reserved. The flush path uses that
identity. ICache never accepts that identity from Fetch.

The ready level falls for that identity. No translation starts.
No response follows. The presentation is a protocol violation.

### 3.2 Fetch response port

| Signal | Width | Meaning |
|---|---|---|
| `icache_resp_valid[maxFetchReqPerCycle]` | 1 | Response is valid |
| `icache_resp_ready[maxFetchReqPerCycle]` | 1 | Fetch accepts the response |
| `icache_resp_data[maxFetchReqPerCycle]` | `CacheLineWidth * 8` | Bytes on a successful data response |
| `icache_resp_kind[maxFetchReqPerCycle]` | 2 | Data, check hit, check miss or fault |
| `icache_resp_line_valid[maxFetchReqPerCycle]` | 1 | Valid line reference |
| `icache_resp_line[maxFetchReqPerCycle]` | `lineRefWidth` | Line reference on a resident hit |
| `icache_resp_mask[maxFetchReqPerCycle]` | `traceMaskWidth` | Start mask for the selected window |
| `icache_resp_txn_id[maxFetchReqPerCycle]` | `TxnIdWidth` | Transaction identity |
| `icache_resp_fault[maxFetchReqPerCycle]` | `FaultWidth` | Fault cause, or 0 |
| `icache_resp_fault_addr[maxFetchReqPerCycle]` | `AddrWidth` | Fault address, or 0 |
| `icache_resp_fault_addr2[maxFetchReqPerCycle]` | `AddrWidth` | Second fault address, or 0 |
| `icache_resp_fault_inst[maxFetchReqPerCycle]` | `AddrWidth` | Fault instruction value, or 0 |

A fault value of 12 is an instruction page fault. A fault value
of 1 is an instruction access fault. Guest fault values pass
through from translation. The second address and instruction
value pass through with a guest fault. A synthesized fault
carries zero in both tail fields.

Each response lane has its own ready level. Lane 0 sends the
oldest response. Lane 1 sends the next response. Lane 1 sends
only in a cycle where lane 0 sends. A low lane 1 ready level
holds the second response. The first response still sends.

The translation fault address passes through to the lane that
issued the translation. A shared translation gives the younger
lane its own request address as the fault address. A synthesized
fault carries the request address. No fault field stands on
a data response.

### 3.3 Memory ports

A memory fetch always moves one whole line. The fetch names the
physical line address. The response names its miss entry.
The neighbour names the request port `ic_mem_req` and the
response port `ic_mem_resp`. The neighbour names the prefetch
push port `ic_prefetch_push`. The push carries the physical
line, the line data and the flush epoch. ICache cancels
publication of a pushed line across a flush.

| Signal | Width | Meaning |
|---|---|---|
| `mem_req_valid` | 1 | Fetch request is valid |
| `mem_req_ready` | 1 | Memory accepts the fetch |
| `mem_req_paddr` | `AddrWidth` | Physical line address |
| `mem_req_size` | `log2(CacheLineWidth) + 1` | Requested byte count, one line |
| `mem_req_mshr_id` | `MissIdWidth` | Miss entry identity |
| `mem_req_tid` | `ThreadIdWidth` | Thread of the allocator |
| `mem_resp_valid` | 1 | Fetch response is valid |
| `mem_resp_ready` | 1 | ICache accepts the response |
| `mem_resp_data` | `CacheLineWidth * 8` | Line bytes |
| `mem_resp_mshr_id` | `MissIdWidth` | Miss entry identity |
| `mem_resp_error` | 1 | Fetch failed |
| `pf_push_valid` | 1 | Prefetch push is valid |
| `pf_push_ready` | 1 | ICache accepts the prefetch push |
| `pf_push_paddr` | `AddrWidth` | Physical line address |
| `pf_push_data` | `CacheLineWidth * 8` | Line bytes |
| `pf_push_epoch` | fields | Flush epoch at issue, §4.8c |

Section 4.8c defines the prefetch push. The memory neighbour
owns the push source (PL2 §1.3 `ic_prefetch_push`).

### 3.4 Translation ports

Each accepted request takes one translation. A
same-page pair with one context shares one translation.
The shared response serves both requests. A different-page
pair takes two translations. The neighbour accepts up to
`maxFetchReqPerCycle` translation requests in one cycle.
The single-request form takes one translation request.
The dual-request form takes two translation requests.
The page walk stays single. A walk serves one miss at a
time. The request copies the virtual-machine context. The response can
arrive late. The response can arrive out of order.

| Signal | Width | Meaning |
|---|---|---|
| `itlb_req_valid[maxFetchReqPerCycle]` | 1 | Translation request is valid |
| `itlb_req_ready[maxFetchReqPerCycle]` | 1 | Neighbour accepts the request |
| `itlb_req_txn_id[maxFetchReqPerCycle]` | `TxnIdWidth` | Transaction identity |
| `itlb_req_vaddr[maxFetchReqPerCycle]` | `AddrWidth` | Virtual address |
| `itlb_req_tid[maxFetchReqPerCycle]` | `ThreadIdWidth` | Thread of the request |
| `itlb_req_type[maxFetchReqPerCycle]` | 2 | Access type, execute is 0 |
| `itlb_resp_valid[maxFetchReqPerCycle]` | 1 | Translation response is valid |
| `itlb_resp_ready[maxFetchReqPerCycle]` | 1 | ICache accepts the response |
| `itlb_resp_txn_id[maxFetchReqPerCycle]` | `TxnIdWidth` | Transaction identity |
| `itlb_resp_paddr[maxFetchReqPerCycle]` | `AddrWidth` | Physical address |
| `itlb_resp_perm[maxFetchReqPerCycle]` | 3 | Read, write, execute permission |
| `itlb_resp_fault[maxFetchReqPerCycle]` | `FaultWidth` | Fault cause, or 0 |
| `itlb_resp_fault_addr[maxFetchReqPerCycle]` | `AddrWidth` | Fault address, or 0 |
| `itlb_resp_fault_addr2[maxFetchReqPerCycle]` | `AddrWidth` | Second fault address, or 0 |
| `itlb_resp_fault_inst[maxFetchReqPerCycle]` | `AddrWidth` | Fault instruction value, or 0 |

The context fields ride the translation request. Their names
replace the `icache_req_` prefix with `itlb_req_`. Their widths
and meanings match §3.1.

The permission bit order is read, write, execute. The bits are
0, 1, and 2 in that order. ICache reads the execute bit only.

The transaction identity names a translation request and its reply. No
miss-entry identity stands on the translation ports.

The translation fault address is the translation request
address. For a shared pair, the younger Fetch response carries
the younger request address. Section 3.2 states that rule.

Each translation request gets exactly one response. A
shared translation gives one response for the pair. The
response names both request identities in ICache state.
A response names a live request identity. The reserved
identity names live flush work only. A response with
another identity is a protocol violation. A flush
response outside flush work is a protocol violation.

### 3.5 Flush port

| Signal | Width | Meaning |
|---|---|---|
| `flush_req_valid` | 1 | Flush request is valid |
| `flush_req_ready` | 1 | ICache accepts the flush request |
| `flush_req_type` | 2 | Flush form, §4.7 |
| `flush_req_vaddr` | `AddrWidth` | First virtual address |
| `flush_req_vaddr_end` | `AddrWidth` | End virtual address, exclusive |
| `flush_req_tid` | `ThreadIdWidth` | Thread of the request |
| `flush_req_fence_form` | 2 | Fence form, §4.7 |
| `flush_req_fence_scope_addr` | `AddrWidth` | Fenced address, or none |
| `flush_req_fence_scope_asid` | fields | Fenced address-space identity, or none |
| `flush_req_fence_scope_vmid` | fields | Fenced virtual-machine identity, or none |
| `flush_ack` | 1 | Flush is complete |

The context fields ride the flush request. Their names replace
the `icache_req_` prefix with `flush_req_`. Their widths and
meanings match §3.1. One flush request waits in the port.
The ready level falls while that request waits.

One acknowledge answers each accepted flush request. The
acknowledge follows invalidation, fence completion, and
miss-entry drain (§4.7). A producer with a completion order
waits for the acknowledge.

The local Fetch producer does not wait. Flush ownership blocks
new fetch acceptance (§4.8). The
epoch voids each held translation (§4.3). The local acknowledge
is a completion notice only. An external producer waits for the
acknowledge as its completion.

## 4. Mechanisms

### 4.1 Lookup

The accept cycle issues the translation only. The nominal next
cycle brings the translation response. A fault response makes a
fault response to Fetch. No set read follows a fault.

A missing execute permission makes an access fault. The fault
cause is 1. The fault address is the request address. No set
read follows that fault.

Otherwise ICache reads the set fresh. The set index comes from
the virtual address. The bank index comes from the virtual
address (§2 `NumBanks`). The tag compare uses the physical tag. The
compare runs in the response step. No set read is held across
cycles. Each lane reads its own bank. Two lanes in
different banks read in parallel. Two lanes in one bank
never resolve in one cycle. The older lane resolves
first. The younger lane stays parked.

For a data request, a hit extracts the requested window. The hit updates replacement
state. The hit sends the response in that cycle. A data miss allocates a miss
entry. The physical address is already known at allocation.

One cycle allocates one miss entry at most. The older
miss allocates first. A younger different-line miss stays
parked. The younger miss retries in the next cycle. A
younger same-line request coalesces as a waiter. The
coalescing rule stands in §4.4.

### 4.2 Translation contract

Translation runs on every access. The neighbour owns the
instruction TLB. The neighbour owns the page walk. This spec
states the contract only.

The response gives one physical address. The response gives the
permission bits. The response gives a fault cause on failure.
Large pages translate at native size. The offset splice follows
the page size.

At most one TLB entry matches one request. A multi-hit is a
violation. No priority rule decides a multi-hit. The thread
identity carries no address-space state. The context fields name
the address space.

The context is latched at acceptance. A later control change
does not move the walk. A walk fault fills no TLB entry. A walk
fault makes a fault response to Fetch.

### 4.3 Parking

Each accepted window reserves a translation-wait buffer slot. The
slot is pinned by `txn_id`. The slot records the flush epoch at
acceptance (§4.7).

No cache state is captured in the slot. Resolution frees the slot at
the cycle edge. No same-cycle reuse of the slot occurs.

The translation arrival re-runs the full lookup. The re-lookup
reads the set fresh. A concurrent line fill stays correct. A
concurrent eviction stays correct. No revalidation step exists.

A request that cannot allocate a miss entry stays
parked. A request that cannot coalesce also stays
parked. The parked slot holds the translated physical
address. Each retry reads the set fresh. A retry issues
no new translation. A retry makes no permission
recheck. A parked request is never lost.

An epoch change voids a held translation. The void
discards the held physical address. The void also
discards the held permission. A translation from before
the epoch change is void on arrival. The request
retranslates after the flush returns to idle.
Retranslation also waits for the void response. The new
translation arrival re-runs the full lookup.

The resolution limits below apply to scalar service.

A parked translation-miss request has resolution priority. The
oldest parked requests resolve before new translation
responses. Up to `maxFetchReqPerCycle` resolutions run
each cycle. Resolutions in one cycle name different
banks. Priority bounds the parked wait by the park-slot count.

A depth-1 resolution skid stands for each request lane.
The skid holds one new translation response behind a
parked resolution. The skid adds one cycle to that
response only. No skid entry waits behind a second parked
resolution in sequence. Parked priority and the skid together
give bounded wait on both paths. Resolution lanes share
the miss allocation rule of §4.1.

### 4.4 Miss entry and coalescing

One miss entry tracks one physical line. The coalescing key is
the physical line. The key also names the requested width. Equal
widths coalesce. A narrower request never joins a wider entry.

Two virtual names of one line coalesce. One line fill serves
both names. Each waiter keeps its own virtual address. Each
waiter gets the window its address names.

One set holds at most one way for one physical tag. The
physical-line key gives that invariant. A second miss for a
resident line does not allocate. No duplicate-tag detection
exists.

The miss entry holds the waiter list. The entry holds the set
index and physical tag. The entry holds the flush epoch. The
memory fetch issues in the cycle after allocation. The fetch
then waits for memory readiness. The fetch is never dropped.

Allocation determines the victim way. The victim comes from
replacement state at allocation (§4.6). The miss entry holds
the victim way. A cache-miss refill reads no tag state. The
refill reads no replacement state. The stored way is the
refill way.

The registered issue breaks the allocation path. Same-cycle
issue chains translation, tag compare, and coalesce lookup
into the memory port. That path exceeds the high-tier budget.

The cost is one cycle on miss latency only.

### 4.5 Line fill

The memory response fills one line. The fill uses the victim
way stored at allocation (§4.4). The fill writes tag and data.
The fill writes both banks of the line pair. The fill
writes the tag in each bank of the pair. The fill marks the way valid. The fill updates replacement
state.

Two guards apply at fill. The coalescing key still names the
line. A resident line with that tag takes no second way. The
flush epoch still matches (§4.7). A stale epoch installs
nothing. Replacement state may move while the miss waits. The
stored way does not move. A worse replacement choice is the
accepted cost. No fill-time victim re-determination exists.

The fill answers every waiter. Each answer carries its own
window. The miss entry then frees. A memory error answers every
waiter with an access fault. The error installs no line. The
miss entry then frees.

A stale-epoch fill installs nothing (§4.7). The stale fill still
answers every waiter. The answers carry pre-fence bytes. The
miss entry then frees.

The response ring orders generated responses. The ring
holds `ResponseDepth` responses. Ring order is response
generation order. Fill answers precede a same-cycle
resolution answer in the ring.

Acceptance takes ring
credit. The ring occupancy and the accepted requests
without a response together name the owed responses. The
owed responses never exceed `ResponseDepth`. A delivered
response returns its credit. Ring overflow does not occur.

Delivery sends up to `maxFetchReqPerCycle` responses each
cycle. The ring head sends first. The next ring entry
sends second in the dual-request form. Fetch ready gates
each response lane. A fresh response queues behind ring entries. An empty ring sends fresh
responses in the generation cycle. A fresh response that
does not send enters the ring.

### 4.6 Replacement

Replacement is tree pseudo-LRU. One set holds `Assoc - 1` tree
bits. The victim walk follows the tree bits. A zero bit goes
left. A one bit goes right.

An access updates the tree bits. The bits point away from the
accessed way. A hit updates the bits. A line fill updates the
bits. Two hits in one set in one cycle merge the updates.
The merge applies the older update first. The merge then
applies the younger update. One replacement state stands
for the set after the merge.

### 4.7 Flush

Flush form 0 invalidates every line. Form 0 also issues the
named fence. Fence form 0 is no TLB fence. Fence form 1 is a
virtual-memory fence. Fence form 2 is a virtualized fence. Fence
form 3 is a guest fence.

The fence scope names the address and identity fields. The
scope forms follow the architecture. The fence drains in-scope
walks first. The sweep then clears the TLB structures. A fill
inside the drain dies at the sweep. The acknowledge waits for
fence completion.

Flush form 1 invalidates by virtual address. The address
translates first. The set index comes from the virtual address.
The physical tag must match in that set. Invalidation
clears both banks of the line pair. A translation fault
acknowledges with no invalidation.

Flush form 2 invalidates by virtual range. Each page translates
in turn. Exactly the lines that intersect the range invalidate.
No line outside the range invalidates. An empty range is a
no-op. A fault page is skipped.
Forms 1 and 2 touch cache lines only. A fence form stands
only with form 0. A nonzero fence form with form 1 or form 2
is a protocol violation. ICache asserts on that form. No fence
drops without a signal. A scope field with fence form 0 is a
protocol violation. ICache asserts on that scope.

Flush form 3 is a protocol violation. Flush form 3
aliases no other form. Fence form 3 is a separate field.

A zero translation root means identity translation. Flush
translations share the translation ports. Flush work serializes
against fetch work. No fetch lane accepts during flush
ownership. The reserved identity names flush work.

The flush epoch is monotonic. The epoch increments at flush
acceptance. The increment precedes invalidation. A miss entry
records its allocation epoch. An older epoch is stale at fill
time. Flush wins over an in-flight fill.

Flush touches no miss entry. Flush touches no parked request.
Parked translation void and retranslation follow §4.3.
The acknowledge waits for miss-entry drain. In-flight entries
add flush latency until they drain. A post-flush fetch never
coalesces onto a pre-flush miss entry. The acknowledge follows
invalidation, fence completion, and miss-entry drain.

Flush work starts in the cycle after acceptance. The added
cycle is a rare-event cost.

### 4.8 Backpressure

Full miss entries deassert the request ready levels. A full
translation-wait buffer deasserts those levels. A flush that owns
the translation ports deasserts those levels. A bank conflict
deasserts the younger lane ready level only. Fetch holds and
re-presents the request (Fetch §3.4).

A full waiter list alone deasserts no ready level. An unrelated
request proceeds. A request that coalesces onto a full waiter
list parks translated. The parked request is not lost. The stall
deasserts the request ready levels while the request parks. The
parked request retries after the fill. After a successful fill,
the retry hits the installed line. After an error fill, the retry
allocates a new miss entry.

Exhausted ring credit deasserts the request ready levels.
Partial ring credit accepts the older lane only in the
dual-request form. The younger lane waits for credit.
Delivery to Fetch returns credit (§4.5).

Backpressure names unaccepted requests only. An accepted
request parks or completes. No outstanding fetch transaction
blocks a new request. Full capacity blocks acceptance. Flush
ownership of the translation ports blocks acceptance. The
reserved flush identity is never accepted (§3.1).

### 4.8a Dual service

Dual service is the dual-request form. `dualFetch` true
selects that form (Frontend §2). `maxFetchReqPerCycle`
and `fetchFTWidth` are 2 in that form. The single-request
form serves one lane.

This section adds no requirement to
that form.

Acceptance is the oldest feasible prefix of the lanes.
Two requests need distinct `txn_id` values. Both lanes
belong to the granted thread. No page relation gates
acceptance. No context relation gates acceptance.

A refused lane stays with Fetch. Fetch retains the refused
request and re-presents it (Fetch §3.4). A Fetch
cancellation cannot release an accepted transaction.

`NumBanks` is a parameter. The dual-request default is
4. The bank index is the window chunk index modulo
`NumBanks` (§2). Two lanes that name one bank
conflict. Acceptance then takes the older lane only.
Lanes in distinct banks can both accept.
A conflict reduces the accepted count in that cycle.

The refused younger request can pair with the next request at re-presentation.

Each lane has a translation port in the dual-request
form. A different-page pair translates in parallel.
Each lane gets its own physical address, permission,
and fault.

A same-page pair with one context shares
one translation (§3.4). The share is an optimization.
The share is never an acceptance precondition. The
shared response serves both requests. Each physical
address takes its own low 12 bits. Execute permission
checks independently for each window.

A shared fault
gives the younger lane its own request address as the
fault address (§3.2). No separate younger
translation follows a shared fault.

The page walk stays single. One walk serves one
instruction miss at a time. A second lane miss queues
behind the walk. Translation misses serialize at the
walker.

Translation hits do not serialize. Retries and
new work share the translation ports with bounded wait
under downstream progress.

The epoch checks of §4.3 apply to both lanes. An
epoch change voids a held translation on each lane.
The request retranslates after the flush. A shared
pair retranslates as separate lane requests after an
epoch void.

Each bank permits one tag read and at most one data read per cycle. Resolutions in one cycle name distinct banks
(§4.3). Both hits can complete in one cycle, also
for different lines. Same-set replacement updates
merge in request order, older first (§4.6). Fills
and invalidations update both banks of the line pair.

A parked retry has priority over a new lookup on its
bank (§4.3).

A same-bank younger resolution parks
translated and retries with parked priority.

Miss allocation stays single. The older miss allocates
first. A same-line younger miss coalesces as a waiter
on that entry. A different-line younger miss parks
translated and retries. The retry allocates after the
older allocation.

The memory line port stays single.
A younger hit can complete before an older miss.

Acceptance takes ring credit (§4.5). Partial ring
credit accepts the older lane only (§4.8). Queued
responses send before fresh responses. Each response
lane has its own ready level (§3.2). Lane 1 sends
only in a cycle where lane 0 sends. A low lane 1
ready level holds the second response in the ring.
Each accepted window returns exactly once.

### 4.8b Trace access and invalidation

| Parameter | Reference value | Meaning |
|---|---|---|
| `lineGenerationWidth` | 8 | Bits of the ICache line generation |
| `traceMaskWidth` | 4 | Power of two, bits per window |
| `lineRefWidth` | Derived | `IndexWidth + ceil(log2(Assoc)) + lineGenerationWidth` |

Each resident line has one generation across all its banks.
Each window has a separate trace start mask.
A line reference contains set, way and generation.

ICache verifies the physical tag against the current translation.
No reference conveys execute permission.
A data response without a live installation cannot authorize trace capture.
The response carries a line reference validity bit for this purpose.

A request with `icache_req_check_only` uses the ordinary translation, permission and bank rules.
A fault returns the ordinary fault fields.
Otherwise a resident physical hit returns a check hit with its line reference and mask.

An absence returns a check miss.
Neither result reads data, allocates a miss nor joins an existing miss.
All kinds use the same response credits and transaction rules.
The data field has meaning only for a successful data request.

The trace builder sends the starting line reference, window and granule before publication.
Set the corresponding mask bit only on a live reference.
At the default width the bit index is `PC[2:1] XOR PC[4:3]`.
For other widths fold the four offset bits by XOR into `log2(traceMaskWidth)` bits.
A width of one always selects bit zero.

Merge concurrent sets by OR. A trace victim never clears a shared bit.
A mask update can wait or fail. Failure cancels the installation.

The bit must be visible at publication.
Only a complete current mask can exclude a start.
A set bit never proves a hit. A late mask cannot delay demand service.

ICache checks every source reference again before publication and before transfer.
Both checks use the current line identity. A conflict defers the optional work.
Replacement, flush and invalidation revoke all affected references before use.

Clear both masks and advance the generation on a change of occupant.
Prevent reuse of a generation until all old references die.
A wrap can invalidate the trace directory and drain old captures before reuse.
An instruction synchronization event also cancels affected transient work.

The physical invalidation port accepts `ic_inv_req(line_addr, snoop_id)` from PL2 §2.4.
Block new copies for that physical line and revoke every alias and pending fill.
Invalidate the associated trace dependencies, even for a stalled response.
Hold the response stable and mark its reference unusable separately.

TraceCache §5 cancels affected transfers and pending publications.
Return `ic_inv_ack(snoop_id)` only after no older copy can become usable.
A concurrent install or transfer loses to invalidation.
This path does not rely on a translation epoch change.

### 4.8c Prefetch install

The memory neighbour pushes one physical line with its bytes.
The push carries the flush epoch at issue. ICache supplies the
current epoch to the source. The push has no waiter. The push
gets no response. A dropped push is silent.

ICache accepts a push only in the idle flush state. The epoch
must match the current flush epoch. A stale epoch drops the
push. Flush work in flight drops the push. A physical
invalidation for the same line drops the push (§4.8b). The
invalidation wins in the same cycle. A later push is a new
copy. A later push can install after the invalidation
acknowledge.

A push for a new line installs in the victim way (§4.6). The
set index comes from the physical address. The index bits lie
inside the page offset. The install writes tag and data in
both banks of the line pair. The install updates replacement state.

The new occupant clears both trace masks. The new
occupant advances the generation (§4.8b). A referenced victim
revokes its line reference before use. A push without
revocation room drops. No revocation drops for a push.

A push for a resident line refreshes the resident bytes. The
occupant does not change. The generation stands. Both trace
masks stand. The live line reference stands.

No revocation sends for a refresh. The refresh updates
replacement state.

A demand fill in the same cycle applies first. A same-line
push then refreshes the filled line. No push answers a waiter.
No push allocates a miss entry. No push reads a tag for a
demand response.

### 4.9 Reset

Reset invalidates every tag in every bank. Reset clears the replacement bits.
Reset frees every miss entry. Reset empties every park slot.
Reset clears the flush state. The neighbour resets its TLB.

## 5. Timing and Flows

Cycle 0 accepts and issues translation. Cycle 1 brings the
nominal translation response. Cycle 1 compares tags on a hit
path. Cycle 1 sends the hit response. Hit latency is one cycle.
No registered hit stage exists.

A miss adds the memory latency. The memory fetch issues one
cycle after miss allocation. A translation miss adds the walk
latency.

Translation latency hides inside the hit path. No serial
translation step exists. Flush adds one cycle before flush
work starts.

Throughput is up to `maxFetchReqPerCycle` requests each
cycle. The rate holds on hits in different banks. A bank
conflict gives one acceptance in that cycle. The rate holds on misses with capacity. Full capacity gives a
zero rate. A translation miss blocks no other request.

Resolution throughput is up to `maxFetchReqPerCycle` each
cycle. Parked translation-miss requests resolve before
new responses. A resolution skid holds a new response
one cycle. The parked wait is bounded. Starvation does not occur.
Response delivery throughput matches the request bound.

The phase order is fixed each cycle. Memory response and
line fill run first. Acceptance and translation issue run
second. Translation response and lookup run third. Parked
retry runs fourth.

Flush runs fifth. Memory issue runs sixth. Response send
runs seventh.

Each phase reads the state at the start of the cycle. Each
phase writes next state only. State changes at the cycle
edge. A phase does not see a same-cycle state change.

Four exceptions apply. A same-cycle translation response
can resolve a just-accepted request. Lookup skips a miss
entry that a same-cycle fill frees. That request parks
and retries in the next cycle. Flush acknowledge counts
a same-cycle miss-entry free. Response send can carry a
same-cycle response.

At the edge, flush invalidation applies after line fill.
Flush wins over a same-cycle fill.

The order keeps each phase inside one register boundary. A
merged order chains tag compare, data select, window
shift, and coalesce lookup. That path exceeds the
high-tier budget. The cost is one parked cycle in the rare
coincident case. Common-case latency does not change.
Throughput does not change.

A hit flow reads one set and answers. A miss flow allocates,
fetches, fills, and answers. A late-translation flow parks and
re-looks-up.

A fault flow answers with cause and address. A
coalescing flow answers each waiter from one fill. A flush flow
invalidates, fences, and acknowledges.

## 6. Prohibitions

No dirty line exists. No writeback path exists. No permission
stands in a tag. No address-space identity stands in a tag. No
synonym or duplicate-tag detection exists. No runtime request split exists.

No separate guard signal exists beside ready. No eviction
notice exists. The reserved maintenance names have no effect.
Section §4.8b defines the separate physical invalidation port.

No accepted request is dropped. No memory fetch is dropped. No
waiter is answered twice. No stale-epoch fill installs a line.
A protocol violation fails an assertion. No invented handling
stands for an unspecified input.
