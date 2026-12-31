# MMU — Memory Management Unit Block Specification

All statements in this file are requirements. Words in the prose of
this file have the meanings in the project dictionary. Notation —
tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Concepts and Invariants. 1. Scope and Role.
Parameters and Configuration is chapter 2. Interfaces is
chapter 3, with data, instruction, page table, fence,
external invalidation, and standalone ports. Mechanisms is
chapter 4, with regime, match, hit path, last-page entry,
miss queue, L2 TLB, walk cache, page walk, two-stage walk,
leaf check, faults, fill, fence, external invalidation,
standalone form, backpressure, and reset. Timing and Flows
is chapter 5. Prohibitions is chapter 6.

MMU translates data addresses for the load-store queue. MMU
translates instruction addresses for ICache (ICache §3.4). MMU
owns the instruction TLB and the data TLB. MMU owns the shared
L2 TLB and the walk cache. MMU owns the walker pool. MMU
predicts nothing and steers nothing.

## 0. Concepts and Invariants (normative)

The dictionary defines TLB entry and leaf. The dictionary defines
pointer entry and walk cache. The dictionary defines page walk and
walker. The dictionary defines combined entry and tag scope. The
dictionary defines last-page entry and allow bit.

The dictionary defines fence generation and epoch kill. The dictionary
defines miss queue and duplicate miss. This section states the MMU
invariants for those concepts. This section does not restate the
dictionary definitions.

One MMU serves both sides. The instruction TLB and the data TLB
are separate arrays. The L2 TLB is shared. The walk cache is
shared. The walker pool is shared.

At most one entry matches one lookup. A multi-hit is a protocol
violation. No priority rule decides a multi-hit. An assertion
fails the run on a multi-hit.

Every accepted request gets exactly one response. An epoch kill
is the one exception. A killed request gets no response. The
requester issues that request again. No accepted request is
lost in any other case.

The context of a request is latched at acceptance. A later
control change does not move the walk. A fill carries the
latched context tags. MMU keeps no per-thread control state.

A fault fills no entry. A fault caches no pointer. A walk fault
makes a fault response. The walker never traps.

## 1. Scope and Role

MMU is a neighbour of the load-store queue. MMU is a neighbour
of ICache (ICache §1). The load-store queue connects directly
to the data TLB. No `DTLBProbe` block stands between them.

MMU owns translation on both sides. MMU owns the page walk.
MMU owns fence sweep state. MMU owns the external invalidation
barrier state. The memory neighbour owns the page tables. The
memory neighbour owns the backing store.

MMU does not own fetch steering. MMU does not own load or store
execution. MMU does not own trap delivery. MMU learns no
prediction fact.

The standalone instruction TLB is an alternate form. One form
owns the instruction TLB state in one composition. The two
forms never serve one requester at one time.

## 2. Parameters and Configuration

Each default is the parity default. A shared parameter stands
at its home spec. This table references that home. No width is
a configuration input. Each width below the table is fixed.

| Parameter | Default | Meaning |
|---|---|---|
| `DTLBEntries` | 64 | Data TLB entries in the array |
| `DTLBWays` | 4 | Ways in one data TLB set |
| `DTLBBanks` | 8 | Data TLB banks |
| `ITLBEntries` | 16 | Instruction TLB entries in the array |
| `ITLBWays` | 4 | Ways in one instruction TLB set |
| `L2Sets` | 256 | L2 TLB sets in the array |
| `L2Ways` | 8 | Ways in one L2 TLB set |
| `L2Banks` | 2 | L2 TLB banks |
| `L2ReqPerCycle` | 2 | L2 TLB requests in one cycle |
| `NumWalkers` | 4 | Walkers in the pool |
| `WalkCacheEntriesPerLevel` | 32 | Walk cache entries at one level |
| `WalkCacheLookupsPerCycle` | 1 | Walk cache lookups in one cycle |
| `MissQueueDepth` | 8 | Miss queue entries on one side |
| `RespQueueDepth` | 16 | Response queue entries on one side |
| `DTLBPorts` | 7 | Data request lanes in one cycle |

The address width `AddrWidth` is 64 bits. The page offset is
12 bits. The address-space identity is 16 bits. The
virtual-machine identity is 14 bits. The fault cause is 16
bits. No parameter changes a width. A different width is a
different block.

`L2ReqPerCycle` is in the range 1 to 7. `NumWalkers` is in the
range 1 to 8. `DTLBPorts` is in the range 1 to 16.
Construction refuses a value outside its range.
`WalkCacheEntriesPerLevel` is in the range 1 to 256. The
victim index is one byte. `WalkCacheLookupsPerCycle` is at
least 1. Construction refuses a value outside its range.

The data TLB set count is `DTLBEntries / DTLBWays`. The
instruction TLB set count is `ITLBEntries / ITLBWays`. Each
entry count is a multiple of its way count. Each entry count
is at least its way count. Each way count is 2, 4, or 8. Each
set count is a power of two. `L2Sets` is a power of two. The
set index is a mask of the address bits. Construction refuses
each other geometry.

`DTLBBanks` is a power of two. `L2Banks` is a power of two.
No bank count exceeds its set count. No bank count exceeds
64. The bank mask is one 64-bit word. Construction refuses
each other bank count.

`MissQueueDepth` is at least `NumWalkers`.
`RespQueueDepth` is at least `DTLBPorts + 1`. Construction
refuses a smaller depth.

The set count is a derived value. No set count is a
configuration input. Construction checks the derived value
against the entry count and the way count. Replacement state
holds one entry for each set. No replacement state stands
past the last set.

No dead parameter exists. No parameter names unused state.
Every structure in this spec has a read path. No write-only
state exists.

Two construction values stand beside the parameters. The
first value is `pma_regions`, the region table for memory
type classification. The table form and the platform table
stand at LSQ Block §2.5. The construction default covers
all physical memory as cacheable Memory. The composed core
injects the platform table at construction. A testbench
can replace the table after construction.

The second value is `pma_check_en`, the platform access
check enable. The default is off. The Sail cosimulation
testbench turns the check on. No other composed form turns
the check on. With the check on, MMU tests each access
against the platform map. Main memory at `0x8000_0000`,
size `0x8000_0000`, takes read, write, and fetch. The MMIO
range at `0x0200_0000`, size `0x1000_0000`, takes read and
write. The device tree range at `0x1000`, size `0x1000`,
takes read only. Cache block maintenance stands on the read
leg of that range. Each other access answers an access
fault (§4.11). The check map is fixed. A replaced region
table does not move the check map. With the check off, the
map makes no fault. Classification still runs.

## 3. Interfaces

### 3.1 Data request port

The load-store queue presents at most `DTLBPorts` requests in
one cycle. Each lane presents at most one request. The context
fields ride each request. The producer can present a
non-canonical virtual address. That address is no protocol
violation. Section 4.1 faults that address at intake.

| Field | Width | Meaning |
|---|---|---|
| `tag` | derived | Routing identity of the request |
| `vaddr` | `AddrWidth` | Virtual address |
| `tid` | derived | Thread of the request |
| `cmd` | 3 | Access class, table below |
| `epoch` | derived | Requester era identity |
| `tlb_hint` | derived | Match identity of the request |
| `force_virt` | 1 | Force-virtualized access |
| `size` | derived | Access byte count |
| `cur_priv` | 2 | Current privilege |
| `mprv` | 1 | Modified-privilege control |
| `mpp` | 2 | Modified privilege value |
| `sum` | 1 | First-stage supervisor user-access control |
| `mxr` | 1 | First-stage and guest make-executable-readable control |
| `vs_sum` | 1 | Virtual-supervisor supervisor user-access control |
| `vs_mxr` | 1 | Virtual-supervisor make-executable-readable control |
| `spvp` | 1 | Force-virtualized effective privilege control |
| `mpv` | 1 | Modified-access virtualization control |
| `v` | 1 | Virtualization mode |
| `satp` | 64 | First-stage translation root |
| `vsatp` | 64 | Virtual-supervisor translation root |
| `hgatp` | 64 | Guest translation root |
| `hade_m` | 1 | Machine accessed-dirty delegation |
| `hade_h` | 1 | Hypervisor accessed-dirty delegation |
| `menvcfg_pbmt` | 1 | Machine page-based memory type enable |
| `henvcfg_pbmt` | 1 | Hypervisor page-based memory type enable |

| `cmd` | Access class |
|---|---|
| 0 | Load |
| 1 | Store |
| 2 | Atomic write |
| 3 | Cache block maintenance |
| 4 | Load-execute |

Store, atomic write, and cache block maintenance are the store
fault class. Load and load-execute are the load fault class.
The request class is the authority for fault class.
Permission names its own rule in section 4.10. Cache block
maintenance takes the load permission or the store
permission. That class needs no dirty bit. Load-execute
takes execute permission in each stage. That class needs
the accessed bit only. The platform attributes must grant
execute permission and read permission for that class.

The producer presents each control field from its named
register. The first-stage controls come from the machine
status register. The virtual-supervisor controls come from
the virtual-supervisor status register. The `spvp` field
comes from the hypervisor status register. The `mpv` field
comes from the machine status register. The delegation
fields present set in the composed form, under
section 4.10.

MMU echoes `tag` unchanged. MMU echoes `epoch` unchanged. MMU
echoes `tlb_hint` unchanged. MMU interprets none of the three
fields. The fields name the response only.

### 3.2 Data response port

MMU sends at most `DTLBPorts` data responses in one cycle. A
response names its request by the echoed fields. Responses can
arrive out of order.

| Field | Width | Meaning |
|---|---|---|
| `tag` | derived | Echo of the request field |
| `paddr` | `AddrWidth` | Physical address |
| `fault` | fields | Fault descriptor, §4.11 |
| `l1_hit` | 1 | The data TLB answered the request |
| `l1_data` | 64 | Reserved field, carried only |
| `memory_type` | derived | Memory type of the page |
| `epoch` | derived | Echo of the request field |
| `tlb_hint` | derived | Echo of the request field |

`l1_hit` is true on a data TLB hit only. An L2 TLB hit answers
with `l1_hit` false. A walk answer carries `l1_hit` false.
`l1_hit` names the answer source on a fault answer too.
A fault from the data TLB or the last-page entry carries
`l1_hit` true. A fault from the L2 TLB or a walk carries
`l1_hit` false. The
reserved field has no consumer. MMU drives the reserved field
with zero.

`memory_type` is valid on a success response. MMU classifies
the physical address at translation. The classification
takes the leaf page-based memory type as its second input
(§4.8, §4.9). The classification function and the region
table stand at the LSQ Block spec, sections 2.5 and 5.2.
The identity path has no page table entry. The identity
path classifies with the PMA value alone. The composed
core injects the platform table at construction (LSQ
Block §2.5). An MMIO address then classifies as a device
type. A main memory address classifies as cacheable. A
testbench can replace the table. The standalone default
stays all-cacheable.

The platform access check stands at §2. `pma_check_en`
gates the check. The default is off. The Sail cosimulation
testbench turns the check on. The check map is the
platform region list.

### 3.3 Instruction ports

ICache presents at most `maxFetchReqPerCycle` instruction
requests in one cycle (Frontend §2).

The single-request form presents one request on one port. The
dual-request form presents two requests on two ports. Each
port takes one request in one cycle.

The request fields and response fields match ICache §3.4. The
context fields ride each request. Their names replace the
`icache_req_` prefix with `itlb_req_`. Modified-privilege
controls do not apply to fetch.

Both lanes look up in the same cycle. A miss on each lane
queues in lane order. One instruction walk runs at a time in
the dual-request form. The older queued miss walks first. A
fence or invalidation voids each held lane answer alike.

The permission bit order is read, write, execute. The bits are
0, 1, and 2 in that order. A response names its request by
`txn_id`. Responses can arrive late. Responses can arrive out
of order.

A same-page pair with one context shares one translation
(ICache §3.4, §4.8a). The share is an optimization. A
different-page pair takes two translations in one cycle, one
on each instruction port. No page relation gates acceptance.

### 3.4 Page table ports

A walker reads one page table entry in one request. The read
names a physical address. The read size is 8 bytes. The walker
identity names the request pair.

| Field | Meaning |
|---|---|
| `mmu_pl2_req.paddr` | Page table entry address |
| `mmu_pl2_req.size` | Read byte count, 8 |
| `mmu_pl2_req.id` | Walker identity |
| `mmu_pl2_resp.id` | Walker identity |
| `mmu_pl2_resp.data` | Page table entry value |
| `mmu_pl2_resp.fault` | Read fault cause, or 0 |
| `mmu_pl2_ad_write.paddr` | Leaf entry address |
| `mmu_pl2_ad_write.expected_pte` | Expected leaf value |
| `mmu_pl2_ad_write.new_pte` | New leaf value |
| `mmu_pl2_ad_write.id` | Walker identity |
| `mmu_pl2_ad_resp.id` | Walker identity |
| `mmu_pl2_ad_resp.success` | The compare and swap succeeded |
| `mmu_pl2_ad_resp.fault` | Write fault cause, or 0 |

The read stalls at issue on a full memory queue. The read is never
dropped. A response is claimable or held. A response is never dropped
unclaimable. An excess response batch is held.

No response needs a minimum latency. A same-cycle response is legal.

The accessed and dirty write is a store-class write. The write
has no bypass path. The memory neighbour performs the compare
and swap. The result returns on the response port.

A page table read sees each older retired store. The read
value is never older than a pre-fence store. The neighbour
owns the read composition. MMU states the requirement only.

### 3.5 Fence port

| Field | Meaning |
|---|---|
| `mmu_fence.form` | Fence form, table below |
| `mmu_fence.scope.addr` | Fenced address, or none |
| `mmu_fence.scope.asid` | Fenced address-space identity, or none |
| `mmu_fence.scope.vmid` | Fenced virtual-machine identity, or none |

| Form | Fence |
|---|---|
| 0 | Virtual-memory fence |
| 1 | Virtualized fence |
| 2 | Guest fence |

The producer presents the true form. The producer presents the true
scope. The form depends on virtualization. A virtual-memory fence
instruction in virtualized mode presents the virtualized form. The
same instruction outside virtualized mode presents the
virtual-memory form. MMU applies the form as presented. MMU applies
the scope as presented. No scope widens to all-scope. Two
exceptions stand. The producer presents no virtual-machine
identity for a virtualized fence. The producer snapshot carries no
guest root. The scope field for that identity is none. The sweep
of a virtualized fence widens across each virtual-machine
identity. The address scope still applies. The address-space scope
still applies. A guest fence address scope names a guest physical
address. A combined entry carries no guest physical address. The
sweep of a guest fence over-invalidates each combined entry in
virtual-machine scope. The address scope does not narrow that
kill. A guest-stage entry tests the address scope exactly. No
other scope widens.

A guest fence has a producer. A virtualized fence has a producer.

The fence ready level is high in the idle state only. The
ready level falls during a fence. Completion follows the
sweep in §4.13. The producer holds serialization until
completion.

### 3.6 External invalidation ports

| Port | Meaning |
|---|---|
| `tlbi_req` | External invalidation request, by `tid` |
| `tlbi_squash` | Squash trigger to commit, by `tid` |
| `lsq_tlbi_inv` | Invalidation notice to the queue, by `tid` |
| `lsq_tlbi_sync_comp` | Sync complete from the queue, by `tid` |
| `tlbi_complete` | Barrier complete, by `tid` |

The request comes from outside the core. No instruction in
this core caused the request. The request carries the thread
identity only. The invalidation barrier state is per thread.

### 3.7 Standalone instruction TLB ports

The standalone form takes the instruction request of §3.3. The
form returns the instruction response of §3.3. The form reads
page table entries on a memory port. The memory port has a
request handshake. The memory port has a response handshake.

| Field | Meaning |
|---|---|
| `itlb_mem_req_valid` | Read request is valid |
| `itlb_mem_req_ready` | Memory accepts the read |
| `itlb_mem_req_paddr` | Page table entry address |
| `itlb_mem_resp_valid` | Read response is valid |
| `itlb_mem_resp_ready` | The form accepts the response |
| `itlb_mem_resp_data` | Page table entry value |
| `itlb_mem_resp_fault` | Read fault cause, or 0 |

The standalone form has no fence port. The form has no
accessed-bit update port. The memory port reads only. The
carve-outs of section 4.15 name each difference from the
integrated form.

### 3.8 Paired load direct lane

The paired load path presents translation requests on the
data request port of section 3.1 through a direct lane
adapter. The adapter merges the paired direct stream with
the legacy queue stream in front of the data TLB. The
adapter is outside the MMU. The MMU sees one merged stream
on the section 3.1 port and answers on the section 3.2
port. No paired port exists on the MMU.

Three of the seven data lanes are reserved for paired load
presentation. Legacy presentation is capped at four lanes
in flight. Paired requests present first. The reservation
is fixed. A paired request never takes a legacy lane. A
legacy request never takes a reserved lane.

The paired tag space is disjoint from the legacy tag
space. One tag bit names the paired space. The remaining
tag bits carry a slot identity and a generation. The MMU
echoes the tag unchanged, per section 3.1. The adapter
demultiplexes each response by the tag bit. A store or
vector response never demultiplexes as a paired outcome.
A stale or duplicate paired response drops at the adapter
and counts. No paired response delivers twice.

Acceptance is joint. The cache prologue leg and the direct
translation leg accept together or not at all. A full
paired tracker refuses the request at presentation. The
refusal creates no translation obligation and no cache
obligation. A refused scalar load keeps the legacy
translation path. The fallback is the ordinary section 3.1
presentation.

The adapter samples context in the acceptance cycle. The
context fields of section 3.1 come from the control and
status register file. The epoch field comes from the queue
squash epoch. Both sources are the sources legacy
translation uses. The adapter fabricates no context field.

A data TLB hit answer drives the paired physical-address
continuation in the answer cycle. A slot with no answer at
its deadline emits one fast-miss notice with no physical
address. The late final answer then delivers once, with no
continuation. A fault answer delivers as a fault. No
continuation follows a fault.

Fence notices and external invalidation notices route
through the adapter before the MMU. Work that a fence or
an invalidation epoch-kills re-presents under the new kill
generation, paired and legacy alike. Identity work does
not re-present. Its answers continue, per section 4.13.
New paired presentation and paired re-presentation
together take at most the three reserved lanes in one
cycle. Excess re-presentation waits for a later cycle.
No re-presentation takes a legacy lane.

## 4. Mechanisms

### 4.1 Regime and identity

The latched context names the regime. A root mode of 0 is bare.
A first-stage root mode of 8 is Sv39. A virtual-supervisor root
mode of 8 is Sv39. A guest root mode of 8 is Sv39x4. No wider
mode stands in this block. The claim is Sv39 and Sv39x4 only.
Each other operative root mode is a protocol violation. An
assertion fails the run on that mode. No other mode
identity-translates.

An inoperative root carries no mode
requirement. Machine privilege identity-translates with an
inoperative first-stage root. A request outside virtualized
mode carries inoperative guest roots. The register neighbour
legalizes each root write. A write with an unsupported mode
leaves that root unchanged. No presented context then carries
an unsupported operative mode.

A non-canonical address in an operative first stage faults at
intake. A non-canonical address in an operative
virtual-supervisor stage faults at intake. The fault is a page
fault in the access class. The fault fills no entry. The fault
reads no table. The fault answers in the hit latency.

A bare
virtual-supervisor stage presents a guest physical address.
The guest canonical check above owns that form. An identity
form takes the address as a physical address. That form
faults on no canonical rule.

The guest stage translates a 41-bit guest physical address. The
guest root index is 11 bits. Each other guest level index is 9
bits. The guest root table is 16 KiB and 16 KiB aligned. The low
two guest root page-number bits name no offset. A guest physical
address with a bit at or above bit 41 is not canonical. That
address makes a guest page fault. No table read runs for that
address. No cached entry answers that address.

A bare first-stage root identity-translates. A machine-mode
fetch identity-translates. A data access in machine privilege
identity-translates. The modified-privilege value names the
effective privilege. A modified access uses that privilege.

A force-virtualized access is virtualized at each presenting
privilege. The `spvp` control names its effective
privilege. A set control names virtual-supervisor
privilege. A clear control names virtual-user privilege.
The modified-privilege controls name no privilege for that
access. A modified access with the `mpv` control set is
virtualized at the modified privilege. That form stands
only below machine modified privilege. The `mpv` control
at machine modified privilege is ignored. That access
identity-translates.

A virtualized request names two roots. The virtual-supervisor
root names the first guest stage. The guest root names the
second guest stage. A bare guest root is an identity second
stage. A bare virtual-supervisor root is an identity first
stage. Two bare roots identity-translate.

An identity answer carries the virtual address. The answer
carries full read, write, and execute permission. No array is
probed. No walker is occupied. No entry is filled. Identity
is never cached.

Regime and privilege checks precede each hit. A cached entry
never answers a bare request. A cached entry never answers a
machine-mode fetch. A cached entry never answers a wrong
privilege request.

### 4.2 Entry match

Each TLB entry carries a virtual tag. Each entry carries a
physical page number. Each entry carries a page size. The
sizes are 4K, 2M, and 1G in the L1 arrays. The L2 TLB holds
4K and 2M sizes only.

Each entry carries an address-space identity. Each entry carries a
virtual-machine identity. Each entry carries a global bit. Each entry
carries a user bit. Each entry carries read, write, and execute
permission.

A combined entry carries the virtual-supervisor permission bits
too. Three bits stand in each entry. The fault path reads the
bits. The success path reads no extra bits. A combined entry
carries no guest physical address. No guest address field stands
in a combined entry. A guest-stage entry tags the guest physical
address range.

Each entry carries accessed and dirty bits. Each entry carries a
combined bit.

A global entry matches each address-space identity. A
non-global entry matches its own identity only. A combined
entry matches its own virtual-machine identity only. A
single-stage entry carries no virtual-machine identity. A
single-stage entry matches on no virtual-machine identity.

The entry size masks the virtual address. A 4K entry matches
one base page. A 2M entry matches its whole range. A 1G entry
matches its whole range. The physical address splices the
offset bits. The splice width follows the entry size.

Two entries share one tag scope in one case. The case is one
request tag matching both entries. A global entry intersects
each identity. A single-stage entry intersects each
virtual-machine identity. A combined entry intersects its own
identity only.

### 4.3 Hit path

The L1 arrays are set-associative and banked. The set index
comes from the virtual page number low bits. The lookup
compares the ways of one set only. A large-page fill writes
one copy in each set. One lookup probes one set. At most one
copy matches that lookup.

Tag compare runs in parallel with identity compare. Allow bit selection
inputs compare in parallel. Only hit select serializes after the
compares. Only the physical address mux serializes after hit select. The
hit completes in the accept cycle.

No registered hit stage exists. No merge point defers to a later cycle.

Permission pre-decodes at fill. The entry stores one allow bit for each
access class. The entry stores one allow bit for each privilege. The
supervisor user-access control of the checking stage selects a bit.
The make-executable-readable control selects a bit. Cache block
maintenance selects the load bit or the store bit. Two mux
selects and one OR form that answer. No extra allow state
stands for that class. Load-execute selects the fetch bit
of its privilege. At supervisor privilege the
supervisor user-access control adds the user fetch bit.
Two mux selects, one AND, and one OR form that answer. No
extra allow state stands for that class either.

The hit path is one mux. The hit path has no permission tree.

A combined entry checks with the virtual-supervisor
supervisor user-access control. A bare virtual-supervisor
root skips its stage under section 4.9. No such control
then gates the guest user page. That entry checks with the
machine make-executable-readable control. The folded check
grants past no stage. A folded denial with a granting
virtual-supervisor stage is a miss. That miss walks again.
The walk checks each stage with the controls of section 4.10.
The walk then answers the true outcome.

A matching entry with a clear allow bit faults. The fault answers in the
hit latency. No walk starts. No refill occurs. A matching entry can lack
the accessed bit.

A combined entry fault answers in the denying stage taxonomy. A
virtual-supervisor denial answers the page code in the hit
latency. A denial by both stages answers the page code in the
hit latency. The walk checks that stage first. A guest denial
alone is a miss. No fault answers from the entry. The request
goes to the miss path and walks again. The walk re-derives the
guest physical address. The walk answers the guest code with
the tail fields of section 4.11. The entry stands through that
walk. A later granted access hits the entry again.

A store match can lack the dirty bit. An atomic write match
can lack the dirty bit. Each such match is a miss. A cache
block maintenance match needs no dirty bit. The
request goes to the miss path. The entry is not answered. The entry is
not touched.

A data hit answers on its lane. Seven lanes answer in one
cycle. Hit bandwidth matches the lane count. Hit throughput
does not cap below the load ports. An instruction hit answers
on its one lane.

Two lanes can name one data TLB bank. One lane wins the bank. The other
lane queues. The queued lane retries in the next cycle. The oldest
queued lane wins first.

No lane request drops on bank contention. A last-page hit uses no bank.

### 4.4 Last-page entry

Each data lane holds one last-page entry. The instruction lane holds one
last-page entry. The entry holds one leaf range. The entry holds the
physical base. The entry holds the context tags.

The entry holds the allow bits. The entry holds the accessed and dirty
bits. The entry holds the memory type.

A same-range access compares one entry. The compare checks the range.
The compare checks the context tags. The compare selects the allow bit.
A hit answers in the accept cycle.

A clear allow bit faults in the accept cycle. One case is a
miss. A guest denial alone on a combined entry is a miss under
section 4.3. A deficient accessed or dirty bit is a miss.

A success answer updates the lane entry. A fault answer updates no
entry. An identity answer updates no entry. A fence invalidates each
last-page entry. An external invalidation invalidates each entry.

A context change invalidates the entry. An overlap eviction invalidates
a covered entry.

### 4.5 Miss queue and coalescing

A miss enters the miss queue of its side. The queue holds the
latched context. The queue holds the fence generation. A full
queue backpressures the requester. No miss is dropped. The
requester holds and re-presents the request.

A duplicate miss joins an in-flight walk. The join key is the page or
block. The key includes the latched context. The key includes the fence
generation. A different context walks separately.

A newer generation walks separately. The duplicate occupies no walker.

Each waiter keeps its own identity fields. Each waiter keeps its own
virtual address. Each waiter keeps its own access class. The fill occurs
once. Each answer recomposes its own offset. No answer copies
the walker offset.

Fan-out answers each waiter that the primary outcome covers.
Permission and the accessed and dirty bits cover the waiter
class for a success answer. A permission denial answers a
waiter of the same permission class with a fault. Load,
store, cache block maintenance, and load-execute are
separate permission classes. A waiter of another class re-queues and walks to
its own outcome. Each fault carries its own class. An
access fault outcome answers each waiter. One case re-queues.
A guest denial alone re-queues that waiter as a normal miss.
That waiter walks again. The walk re-derives the guest physical
address for the tail fields. A guest fault outcome re-queues
each waiter the same way. The primary tail names the primary
guest address. No waiter copies that tail.

A waiter that the primary outcome cannot cover re-queues as
a normal miss. That waiter probes and walks again. A full
response queue also re-queues the waiter. The re-queued
waiter keeps its identity fields. No waiter is answered
twice. No waiter is lost. An epoch-killed waiter is removed
under section 4.13.

The miss path runs below hit bandwidth. Coalescing narrows
the miss stream. The L2 TLB request rate bounds the stream.
The walker count bounds the stream. A hit never waits behind
a miss. A miss blocks no hit lane.

### 4.6 L2 TLB

An L1 miss probes the shared L2 TLB. The set index comes from
bits above the 2M offset. One index rule serves both sizes. A
4K entry matches size-masked in its set. A 2M entry matches
size-masked in its set. Identity match follows §4.2.

At most `L2ReqPerCycle` requests probe in one cycle. The sets partition
into `L2Banks` banks. One bank serves one request in one cycle. Two
requests can name one bank. One request wins the bank.

The other request queues and retries. No request drops to the walker on
contention. No request is lost on contention.

An L2 hit refills the requesting L1 array. The refill keeps
the native size. The answer comes from the refilled entry.
Permission check follows §4.3. Accessed and dirty check
follows §4.3. A deficient bit goes to the walk. A guest denial
alone goes to the walk. No refill stands for that denial. The
walk answers the guest code with the tail fields.

A 1G leaf never enters the L2 TLB. The walk fills the L1
array with the native 1G entry. The L2 TLB takes the
containing 2M unit only. The unit derives from the same leaf.
Later units enter on demand. No eager splinter exists.

A waiter on an L2 outcome follows section 4.5. A deficient
accessed or dirty bit re-queues that waiter to the walk. The
waiter does not probe the L2 TLB again for that outcome.

An L2 miss goes to the walker pool. The L2 TLB is not probed
again for that request. A fill lands before a new probe. The
read path is live on each miss. No write-only L2 state
exists.

### 4.7 Walk cache

The walk cache holds pointer entries only. A pointer entry
names the next table. A pointer entry answers no translation.
The cache holds one array for each stage. The cache holds one
array for each pointer level. Each array holds
`WalkCacheEntriesPerLevel` entries.

The key names the stage. The key names the level. The key
names the address prefix. The key names the identity tags. A
first-stage pointer and a guest pointer never alias. A
virtual-supervisor pointer and a guest pointer never alias.
Each entry holds the global bit of its pointer entry. A
global pointer matches each identity of its stage. A hit
gives that bit to the walk. The fill evicts each pointer
with an intersecting identity scope.

A walker consults the cache before each table read. A hit supplies the
next table base. That table read is skipped. The walk descends one
level. A miss reads the table.

Each pointer read fills the cache. Both pointer levels fill.

At most `WalkCacheLookupsPerCycle` lookups run in one cycle.
The walkers share the lookup bandwidth. An excess walker
waits. The walker retries in a later cycle. No lookup drops.
No walk restarts on lookup contention.

A faulting pointer fills no entry. A completed pointer fill
stands after a later fault. A fence sweep kills in-scope
pointers. The covered range names the scope test.

### 4.8 Page walk

A free walker takes the oldest queued miss. Grant alternates sides
round-robin. An idle side is skipped. No walker idles on a queued miss.
Within one side, grant is oldest first.

One walker serves one miss. Coalesced waiters attach to that walker.

The walk starts at the latched root. The level starts at the root level.
The walker consults the walk cache. A cache miss reads the table entry.
The walker waits for the response.

No timeout exists. No cancellation exists.

A table entry descends one level. A leaf entry ends the walk. The leaf
size follows the level. Root level gives 1G. Middle level gives 2M.

Bottom level gives 4K. One walker issues one read in one cycle. Each
read depends on the prior pointer.

A table entry must be valid. A reserved combination faults. A
write-without-read leaf faults. A misaligned superpage leaf faults. A
nonzero reserved field faults. The reserved field is bits 60 to
54. Each form checks the full field. The standalone form checks
the same field.

A nonzero napot bit faults.

Svpbmt stands. The leaf entry holds the page-based memory
type in bits 62 and 61. Value 0 names the PMA table. Value
1 names non-cacheable memory. Value 2 names I/O memory.
Value 3 is reserved. Value 3 faults on a leaf entry. Value
3 faults on a pointer entry. A nonzero value on a pointer
entry faults.

The filled entry holds the value. The data response
classification takes the value as its second input. The
precedence rule stands at LSQ Block section 5.2. A nonzero
value overrides the cacheable bit of the region.

An enable bit gates the value. The field `menvcfg_pbmt`
carries the machine enable bit. The field `henvcfg_pbmt`
carries the hypervisor enable bit. The context fields ride
each request. The walk uses the latched fields. A later
register write does not move the walk.

A nonzero leaf value faults while the stage enable is
clear. The first stage takes the machine bit. The guest
stage takes the machine bit. The virtual-supervisor stage
takes both bits. A clear bit in either field faults that
stage. Value 0 stands in each case. Value 3 faults in each
case. A nonzero pointer value faults in each case.

A hit checks the presented fields first. A nonzero held
value with a clear presented enable is a miss. No hit
answer stands for that request. The walk checks each stage
leaf again. The walk faults in the taxonomy of the
refusing stage. The walk answers where only the guest leaf
holds a nonzero value and the machine bit stands. The
entry stands through the fault. A later request with the
enable set hits the entry. No fence is necessary for the
gate change alone.

The instruction response carries no memory type. A fetch
leaf value of 1 or 2 stands under the same gate. The value
then drops. A fetch leaf faults while the stage enable is
clear. The fetch answer names no memory type.

The user bit checks against privilege. A user page faults for
supervisor fetch. A user page faults for supervisor data
access without the control. A supervisor page faults for user
access. The check runs at the leaf. The check runs before
any update.

A global bit on a pointer entry makes each leaf under it
global. The walk holds the bit from each level of its
stage. The leaf entry holds the sum of those bits and its
own global bit.

### 4.9 Two-stage walk

A virtualized request walks the virtual-supervisor tables. The
walk roots at the virtual-supervisor root. No guest request
walks the first-stage tables. The first-stage root names no
guest table.

Each guest table address is a guest physical address. A nested
guest walk translates that address. The nested walk roots at
the guest root. The guest stage is Sv39x4 under section 4.1.
Each guest address takes the canonical check of section 4.1.
The check covers the final guest address. The check covers each
implicit table address. The check covers the implicit update
address. The nested walk consults the walk cache. The nested
walk consults the L2 TLB. The table read uses the host physical
address.

The guest leaf gives a guest physical address. A final guest walk
translates that address. The effective permission is the intersection of
both stages. The accessed bit is the intersection of both leaves. The
dirty bit is the intersection of both leaves.

The combined global bit is the virtual-supervisor global
bit. That bit governs address-space matching, per section
4.2. The virtual-machine identity binds a combined entry
in each case. The guest global bit folds no entry bit. A
bare virtual-supervisor stage folds a global bit.

Each stage leaf checks its own gate. The
virtual-supervisor leaf takes both enable bits. The guest
leaf takes the machine bit. An implicit guest translation
takes the machine bit too.

The page-based memory type folds by select. A nonzero
virtual-supervisor value stands. A zero virtual-supervisor
value takes the guest value. A skipped stage folds value
0. The fold forms no reserved value.

One combined entry fills once. The entry carries both identity tags. One
lookup answers later requests.

A bare virtual-supervisor root skips its stage. The guest
stage translates the address directly. A bare guest root
skips its stage. The guest physical address is the physical
address. Each skipped stage folds full permission.

The worst case is nine dependent table reads. Cache hits
shorten the walk. A warm walk cache leaves the leaf reads. A
completed guest sub-walk fill stands after a fault. The
faulting translation fills nothing.

### 4.10 Leaf check and accessed and dirty update

The leaf check precedes each update. The leaf read, write, and execute
bits check against the command. A load needs the read bit. The
make-executable-readable control admits the execute bit. A store
needs the write bit. An atomic write needs the write bit. Cache
block maintenance needs the read bit or the write bit. The
make-executable-readable leg admits the execute bit for that
class too. Load-execute needs the execute bit in each
stage. Read permission names no grant for that class. The
make-executable-readable control admits nothing for that
class. The user bit and the supervisor user-access control
check for that class as for a load.

The supervisor user-access control has one source for each
stage. The first stage takes the machine status control. The
virtual-supervisor stage takes the virtual-supervisor status
control. The guest stage checks at user privilege. That stage
takes no such control. A bare virtual-supervisor root
skips its stage. No control then gates the guest user
page. A fetch in that form checks the guest user bit at
user privilege.

The make-executable-readable control
has one source for each stage. The first stage takes the
machine status control. The guest stage takes the machine
status control. The virtual-supervisor stage takes the machine
status control or the virtual-supervisor status control. An
implicit guest access takes no such control.

A fetch needs the execute bit. Each stage leaf checks in a two-stage
walk.

A store to a read-only page faults. The fault precedes the
dirty update. No dirty bit sets on that fault. No success
answer follows that fault. No entry fills on that fault.

The primary command names the update need. No waiter command
adds to the need. The accessed bit must set for the primary
access. The dirty bit must set for a store primary access.
The dirty bit must set for an atomic write primary access.
Cache block maintenance needs the accessed bit only. That
class neither checks nor sets the dirty bit. Load-execute
needs the accessed bit only. That class neither checks
nor sets the dirty bit either. A clear required bit needs
an update.

A store waiter behind a load primary can need the dirty
bit. An atomic write waiter can need that bit too. A cache
block maintenance waiter needs no dirty bit. That waiter re-queues under section 4.5. The next
walk names the dirty need as its primary need. The outcome
is the same. One extra walk can result.

Delegation gates the update. Machine delegation gates the
first stage. Machine delegation gates the guest stage.
Hypervisor delegation gates the virtual-supervisor stage. A
clear delegation faults on a clear bit. The split release
below names that fault. No accessed-dirty delegation
extension stands in the claim. Each delegation field presents
set in the composed form. The walk updates each stage itself.
The delegation bits in the environment configuration registers
read clear. A future claim change names that extension first.

An accessed shortage faults the primary requester. A waiter
in the primary class faults with its own class. A waiter in
the other class re-queues. No entry fills. A dirty shortage
faults a dirty-need primary requester. A load waiter
releases normally when the accessed bit covers that waiter.
A cache block maintenance waiter releases the same way.

The entry fills with the dirty bit clear only when such a
waiter releases from that fill. A pure dirty shortage faults
each dirty-need requester. No entry fills in that case.

The update is one leaf compare and swap. The compare value is
the value read. The new value sets the required bits. The
write completes before the fill. The write completes before
the answer. The update is visible before the access.

The wait state sets with a swap in flight only. A not-ready memory port
retries the issue. No wait state stands without a swap. A swap mismatch
re-reads the leaf. The walker retries the update.

A re-read leaf with a change past the accessed and dirty
bits is a new leaf. The stale leaf fills no entry. The
stale leaf answers no request. The walk starts again. The
new walk checks the current leaf. A guest-stage row from
the stale leaf dies before that walk. A change in the
accessed and dirty bits alone retries the swap in place.

No retry bound stands. A mismatch re-reads and retries until
the swap lands or the leaf changes. No mismatch count faults.
No restart bound stands. Contention invents no fault. The
walker stays occupied through that retry. Each other walker
still serves its miss. A write fault answers at once. A write
fault never enters the retry loop.

An accessed update can be speculative. A dirty update is
exact. A dirty update is never speculative. The dirty-need
demand is non-speculative at the walker.

A two-stage update is an implicit store. The store targets the
virtual-supervisor table page. Guest write permission checks before the
swap. A denial faults with the guest code. The fault fields follow
§4.11.

An implicit table fetch checks guest read permission. A denial faults
the same way.

### 4.11 Faults

Faults answer on the response ports. The descriptor carries
five fields. The fields are valid, code, address, second
address, and instruction value. A success response carries a
clear valid field.

| Access | Page fault | Access fault | Guest page fault |
|---|---|---|---|
| Fetch | 12 | 1 | 20 |
| Load | 13 | 5 | 21 |
| Load-execute | 13 | 5 | 21 |
| Store class | 15 | 7 | 23 |

A non-canonical address faults with the page code of its
access class. That fault clears the tail fields. The fault
address is the request address. A two-stage fault
address is the guest virtual address. A table read fault
carries the access code. The code follows the original access
class. A table write fault carries the access code. One case
differs. An access fault of an implicit access takes the
implicit class. A table fetch denial of access answers the load
access code. An update store denial of access answers the store
access code. The tail fields are zero on each access fault.

A virtual-supervisor stage failure clears the tail fields. The
second address is zero. The instruction value is zero. A
single-stage fault clears the tail fields. A hit fault clears
the tail fields. A final guest stage failure fills the second
address. The second address is the guest physical address
shifted right two. The instruction value is zero.

An implicit fetch denial fills the tail fields. The second
address is the table guest address shifted right two. The
instruction value is `0x3000`. An implicit store denial fills
the tail fields. The second address is the leaf guest address
shifted right two. The instruction value is `0x3020`. A zero
second address carries a zero instruction value. No
pseudoinstruction stands with a zero second address.

A hit fault, an L2 fault, and a waiter fault follow the same
rule. The denying stage names the code. A denial by both stages
answers the page code. A guest denial alone answers from a new
walk under sections 4.3, 4.5, and 4.6. That answer carries the
guest tail fields. No answer copies a tail from a primary
request to a waiter.

No fill follows a fault. No pointer caches on a fault. The
requester takes the fault at its normal point. The walker
does not re-read the leaf. The fault answer needs no second
response.

The platform access check makes an access fault. The check
is §2 `pma_check_en`. The fault code follows the access
class in the table above. A fetch outside main memory
faults with code 1. A load outside the map faults with
code 5. A store class access outside the map faults with
code 7. Load-execute takes the fetch leg of the check.
That class faults with code 5 outside main memory. The
check is off by default, so the map makes no fault in the
composed form.

### 4.12 Fill and replacement

A walk fill writes the requesting L1 array. The fill writes
the L2 TLB under §4.6. The fill writes walk cache pointers
under §4.7. An instruction walk fills the instruction array.
A data walk fills the data array. No fill writes the other
L1 array.

An instruction fill carries the live identity. The identity
comes from the latched root. No fill carries identity zero by
default. A single-stage fill carries no virtual-machine
identity. The combined bit is clear on that fill. A
virtual-memory fence kills that entry.

Overlap eviction precedes each fill. The fill evicts each same-scope
entry in the array. The evicted range overlaps the new range. The sweep
runs on walker fills. The sweep runs on L2 refill fills.

No stale entry shadows a good entry. The single-hit invariant is
structural.

Victim choice is pseudo-LRU. One set holds tree bits. The victim walk
follows the tree bits. An access updates the tree bits. A fill updates
the tree bits.

No timestamp array exists. No wide minimum tree exists. The L2 TLB
victim is pseudo-LRU in its set. The walk cache victim is precomputed.

Walker completions park one result per walker. One completion
fills in one cycle. One completion fans out in one cycle.
Excess completions wait in their walkers. A completion
delivers when one response slot is free. A waiter with no
response slot re-queues under section 4.5. No completion
drops.

### 4.13 Fence

Fence acceptance increments the fence generation. Acceptance
gates each hit answer. Acceptance gates each miss grant.
Identity answers continue. The gate holds until the sweep
ends. No hit answers during a fence.

The fence drain waits for each walker. The drain waits for a walk
of any scope. The fence cancels no walk. A fill in the drain
dies at the sweep. The sweep follows the drain. A virtualized
fence sweep kills each in-scope entry of each
virtual-machine identity, under section 3.5. The address scope
still applies. The address-space scope still applies.

The sweep is a multi-cycle state machine. The sweep visits each
structure in turn. The sweep kills each in-scope entry. The structures
are both L1 arrays. The structures include the L2 TLB.

The structures include the walk cache. The sweep invalidates each
last-page entry.

An address scope kills each covering entry. A larger covering entry
dies. An identity scope kills each matching entry. A global entry dies
to an all-identity fence only. An all-scope fence kills each entry in
stage scope. A guest fence address scope names a guest physical
address. That scope over-invalidates each combined entry in
virtual-machine scope under section 3.5. That scope kills each
covering guest-stage entry exactly. That scope kills each covering
guest pointer exactly.

A combined entry dies to a virtualized fence. A combined entry dies to a
guest fence. A single-stage entry dies to a virtual-memory fence.

Epoch kill removes pre-fence queued work. A queued response
from before the fence never delivers. A queued miss from
before the fence never grants. A walk answer from before the
fence never delivers. No stale context delivers after the
sweep. The requester issues each killed request again.

A post-fence miss carries the new generation. That miss never
joins a pre-fence walk. That miss grants after the sweep.
The fill of that miss survives the sweep. Completion follows
the sweep. The ready level rises after completion.

A root change is no fence. A root change flushes nothing. The
mandatory fence kills stale fills. Stale fills carry latched
tags. The fence scope matches those tags.

### 4.14 External invalidation

The controller is instantiated. The controller is driven. A
request starts one invalidation barrier for its thread. The controller
fires the squash trigger. The controller fires the queue
notice. The invalidation is effective on acceptance.

MMU sweeps each structure on the notice. The sweep kills each
entry. The sweep invalidates each last-page entry. Epoch kill
removes queued work for the thread. No later translation hits
a pre-invalidation entry. A late fill for the thread dies.

Sync completes on three conditions. Commit reports the squash done. The
queue holds no uncommitted entry for the thread. No response echo stands
for a squashed entry. An empty thread completes without a squash.

No sync asserts before the conditions hold. No false sync exists.

The barrier completes after the notice. The barrier completes after
sync. A stale sync completes no later barrier. A request in flight
queues for the next barrier. A same-cycle request is never cleared.

One barrier runs for one thread at a time. The next barrier starts after
completion.

### 4.15 Standalone instruction TLB

The standalone form checks regime before each hit. A bare request
identity-translates. A machine-mode fetch identity-translates. A
privilege check precedes the hit. The entry stores the user bit.
The standalone walk is a first-stage walk. The machine enable
bit gates a nonzero leaf value. The entry holds the value. A
hit with a clear presented enable is a miss. The walk then
faults.

The standalone form is single-stage only. A virtualized request
never presents to this form. That presentation is a protocol
violation. An assertion fails the run on that presentation. No
identity answer stands for a virtualized request in this form.
The integrated form owns two-stage translation.

The entry stores the page size. The entry stores the allow bits.
The response permission bits carry the execute bit. A leaf
without the execute bit fills and answers. The instruction
cache checks the execute bit in the response.

A superpage fill keeps the native size. The fill dedups
overlap under §4.12. A duplicate miss coalesces under §4.5.
No stale duplicate wins a lookup. The single-hit invariant
holds in this form.

The memory read has a handshake. The read stalls on a full memory queue.
The response is claimable or held. A hit answers behind a pending walk.
No head-of-line block stands behind one pending slot.

Responses hold under backpressure. No response drops.

Three carve-outs stand for this form. First, a clear accessed
bit faults the walk. This form has no update port. Software
sets the accessed bit, or the access faults. Second, this
form holds no last-page entry. Each hit probes the array.
Third, this form has no fence port. An entry dies by
overlap eviction or by replacement only. A composition that
needs a fence uses the integrated form. A non-canonical
address answers a fetch page fault in each form, under
section 4.1.

### 4.16 Backpressure

Acceptance needs a response credit. Acceptance needs miss
queue space on a miss. A full response queue lowers the ready
level. A full miss queue lowers the ready level. The
requester holds the request. The requester re-presents the
request. The ready level names the queue state at
presentation. A hit burst on each lane accepts in one
cycle, per section 4.3. Work accepted past the queue
space holds under the rule below.

An accepted request holds under backpressure. No accepted
request drops on a full ring. No accepted request drops on a
full miss queue. A walk completion parks under §4.12. A page
table response holds under §3.4.

Every presented call is accepted or refused. A refusal is a
ready level only. No call result is ignored. No overflow
asserts as backpressure. A protocol violation asserts. No
invented handling stands for an unspecified input.

### 4.17 Reset

Reset invalidates each TLB entry. Reset invalidates each walk cache
entry. Reset invalidates each last-page entry. Reset empties each miss
queue. Reset empties each response queue.

Reset idles each walker. Reset clears the fence generation. Reset clears
each barrier state. No entry is pre-filled.

Reset restores each construction value (§2). The region
table returns to the all-cacheable default. The access
check returns to off. A testbench that resets after
construction injects the table again. A testbench that
resets sets `pma_check_en` again.

## 5. Timing and Flows

Cycle 0 accepts a request. The lookup completes in cycle 0. Cycle 1
sends the hit response. Hit latency is one cycle. A last-page hit has
the same latency.

An identity answer has the same latency. A permission fault has the same
latency.

The same-page path is about 4 to 6 FO4. The banked hit path is about 8
to 12 FO4. Each path fits the high tier. No path defers a merge point.
The FO4 values are targets only.
Throughput is seven data hits in one cycle.

Throughput is one instruction hit in one cycle. Bank contention retries
the excess lane. The retry adds one cycle.

An L2 TLB hit adds the probe latency. At most `L2ReqPerCycle` probes run
in one cycle. Bank contention queues the excess probe. A walk adds the
table read latencies. A walk cache hit removes one table read.

At most `NumWalkers` walks run at one time. One completion fills in one
cycle.

A fence gates hits for its duration. The drain length is the
longest walk of any scope. The sweep adds its visit cycles. An
external invalidation adds the squash latency. Sync waits for
the queue conditions. No bound is stated for either latency.

The phase order is fixed each cycle. Response send runs
first. Data acceptance and lookup run second. Instruction
acceptance and lookup run third. Table response and leaf
check run fourth. Fill and fan-out run fifth.

The accessed and dirty update issue runs sixth. The L2 TLB
probe runs seventh. Walker grant and table issue run eighth.
Fence and barrier work run ninth.

A later phase sees each earlier phase write of the same
cycle. State changes at the cycle edge. Response send reads
the queue only. A hit answer of this cycle sends in a later
cycle. Acceptance and lookup see no fill of the same cycle.
That request misses and queues. The L2 TLB probe sees a fill
of the same cycle. A fill lands before a new probe.

A hit flow probes one set and answers. A last-page flow
compares one entry and answers. An L2 flow refills and
answers. A walk flow reads tables and fills. A coalesced
flow answers each covered waiter from one fill. A waiter
that the fill cannot cover re-queues under section 4.5.

A fault flow answers with code and address. A fence flow
gates, drains, sweeps, and completes. An invalidation flow
squashes, sweeps, syncs, and completes. An identity flow
answers with no array probe.

## 6. Prohibitions

No `DTLBProbe` block exists. No probe block stands between the
queue and the data TLB. The queue connects directly to the
data TLB. No second translation owner exists.

No accepted request is dropped. No miss is dropped. No walk
completion is dropped. No page table response is dropped. No
waiter is answered twice. No stale answer delivers after a
sweep.

No write-only state exists. No dead parameter exists. No
identity entry is cached. No 1G entry stands in the L2 TLB.
No pointer entry answers a translation. No multi-hit priority
rule exists.

No false sync exists. No scope widens to all-scope. Two
widenings stand in section 3.5. The first widening is the
virtualized fence identity scope. The second widening is the
guest fence address scope over combined entries. No guest
physical address field stands in a combined entry.
No guest request walks the first-stage tables. No store sets the dirty
bit before the leaf check. A protocol violation fails an
assertion.
