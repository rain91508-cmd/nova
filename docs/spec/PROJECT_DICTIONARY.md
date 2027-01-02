# Project Dictionary — STE100 spec set

This set is the sole LSQv2 spec since 2026-12-30. The former source set is archived in nova-docs. No dual landing applies.

This dictionary registers the coined terms of the spec set. Each entry gives one term, one part of speech, and one meaning. Within the LSQv2 main table, spec prose uses each term with exactly that meaning. The scoped tables below register home-tagged senses for other blocks. A scoped sense can differ from the main-table sense. Its home tag names the block where that sense applies. Identifiers in backticks (field names, port names, parameters) are notation, not dictionary terms.

The dictionary is complete for the LSQv2 set, the Frontend set, and the ICache, L1DCache, PL2 and MMU specs. The Frontend set is the parent spec and its child specs. The child specs are BACv2, BPredUnitv2 with its sub-blocks, FTQ, Fetch, TraceCache and Decode. Rename and Dispatch are neighbouring blocks. A new term is added here when a spec first uses it.

| Term | Part of speech | Meaning |
|---|---|---|
| absorb | verb | For a store responder to accept a drained data beat into its store buffer, which completes the beat at the absorption edge. |
| admission | noun | The all-or-nothing dispatch reservation of every structure a load uop needs, taken as one decision. |
| admission conjunction | noun | The full set of conditions a dispatch request must meet in one evaluation to take its entries and credits |
| admission order | noun | The order of one `generation_alloc` bundle: age order in each thread by rank from `ld_wb_ptr[tid]`, interleaved round-robin across threads. The LRQ accepts a prefix of the bundle, so the order decides which cflows take scarce LRQ slots (LoadUnit §3.1a #3). |
| age key | noun | The extended monotone form of a ring index, used for wrap-aware ordering tests. |
| allocation generation | noun | One slot's allocation count, held in the slot's `alloc_gen` counter, that identifies the slot's current allocation for a delayed match. |
| annul | verb | To kill an in-flight pass or selection in place, so it issues nothing further. |
| awaiting disposition | noun | The state of a RAW or RAR registration whose pass can still revoke it by bare `alloc_id`. Logical death can land in this state. Physical slot reuse waits for `revoke`, `disposition_done`, or a confirmed squash kill. |
| annulment | noun | The in-place kill of an in-flight pass or selection, including its revoke and tenancy release. |
| array-read endpoint | noun | One bit position of one entry presented to one consumer in one cycle. A scan or CAM search costs `R × E × B` endpoints. An indexed readout costs `B × R` (Block §0). |
| arbiter | noun | A block part that selects one presenter or head from several in one cycle under a stated priority |
| arrival | noun | The event of one cflow return beat or one cflow return fault reaching the MergeBuffer. |
| arrival edge | noun | The single evaluation pass that processes all arrivals for one slot in one cycle, after the same-cycle merge. |
| available count | noun | One bank FreeList grant count: registered `state_fl_count` minus this cycle's prior confirms. Pending-free bits join only at their drain pop (LQSupport §1.1). |
| bank | noun | The selection partition of the LRQ entries by `lrq_idx mod LoadPorts`. Each bank selects independently and fires into its own LoadUnit instance. The RAW entry partition by the low bits of the compared key field is also a bank (RAW §0). Each RAW bank holds its own entries, FreeList, and query queue. The RAR entry partition by the low bits of the hash key is also a bank (RAR §0). Each RAR bank holds its own entries, FreeList, and query ports. The SSIT row partition by the low bits of the SSIT index is also a bank (StoreSetCL §0). Each SSIT bank holds its own rows and read ports. The LFST row partition by the low bits of the SSID is also a bank (StoreSetCL §0). Each LFST bank holds its own rows and read ports. The PSQ entry partition by `ps_idx mod PsqBanks` is also a bank (PSQ §0). Each PSQ bank holds its own entries and FreeList instance. |
| bank conflict | noun | The condition in which two flows of one uop in one cycle target one D-Cache bank. The uop’s formation splits on a bank conflict. |
| barrier clause | noun | The barrier conjunct of the I18 forwarding condition (Block §0). |
| beat | noun | One data transfer at the bank width, completed in one cycle. |
| birth edge | noun | The `generation_alloc` edge at which a cflow's LRQ entry is allocated, in the cycle of the cflow's generation. |
| bitmap | noun | The per-element valid record of a slot, one bit for each element of the uop's chunk. |
| born-clean | adjective | Describing a new entry whose birth write sets or clears every per-occupancy field, so no field of the previous occupancy survives. |
| born-released | adjective | Describing a new entry whose initial `released` value the release fold sets at its allocation. |
| bypass | noun | The per-block configuration's direct firing of a Parent-routed call at the callee edge by a testbench driver, in place of the composed Parent's delivery. |
| byte-key set | noun | The set of per-byte keys a beat carries, one key for each byte, each key naming one destination element byte. |
| cancel return | noun | The credit quantity a cancelled uop gives back to the PSQ pool at its entry's free edge |
| cancel-marked hole | noun | An entry whose `allocated` bit a cancel mark cleared and whose physical free has not yet landed. The entry sits in the window until its echo hold clears. |
| candidate set | noun | The set of live entries that a frontier or a walk still considers for its advance, before any of them settles out. |
| carve | noun | The enq_alloc allocation write that writes or clears every per-occupancy field of a new entry at the admission edge. |
| census | verb | To count by construction: the bounded instances enumerate the cycle's items, so their count is the item count. |
| cflow | noun | One portion of one vector memory uop, sized to one line, that the pipeline handles as one unit from its entry to its completion. |
| cflow-arrived | adjective | Of a store uop: `sta_done` holds, the arrival count is complete, and every linked cflow holds a real entry. |
| cflow return beat | noun | The CalleeIfcCL call that delivers one cflow's data to the MergeBuffer. |
| cflow return fault | noun | The CalleeIfcCL call that reports one cflow's fault to the MergeBuffer. |
| cflow-resident | adjective | Of a store uop: every cflow of the uop is allocated in the PSQ. One of the two retire-gate facts. |
| chain | noun | The sequence of one uop's PSQ entries, linked from the VSQ entry's `link_head` through each entry's `link_next`. |
| chunk | noun | One uop's contiguous portion of a field, VLEN/SEW elements wide. A segment chunk is the `nf + 1` field uops of one element chunk (Parent §3.9). |
| chunk authorization | noun | The first `set_can_wb` grant to any field of a segment chunk, under whole-chunk validation and reserve terms. No cut stands inside the chunk after it until chunk-safe (Parent §3.9). |
| chunk-safe | adjective | Of a segment chunk: every field holds `canWB`. Physical drain and responses can still continue (Parent §3.9). |
| chunk summary | noun | The 8-bit summary of a 64-byte bitmap. One bit names each 8-byte part. A set bit means the part holds a set byte bit (PSQ §3.3). |
| class-pending bit | noun | A sticky bit that records that one violation class has a presentation waiting for the shared signal |
| coalesce | verb | To group a vector uop's active flows by line into cflows at the coalesce stage. |
| coalescing | noun | The merging of the flows that touch one line into one cflow. |
| commit | verb | To make one instruction's effects architectural at the ROB head, in program order. |
| commit gate | noun | The rule that holds a thread's whole commit stream behind a published pointer value |
| commit pointer | noun | The published pointer that names the youngest entry with all older entries' cflows allocated to the PSQ |
| commit-gated | adjective | Held until the uop commits: an entry or a read that the LRQ releases only after the commit walk retires the instruction. |
| committed-executed | adjective | Of a VLQ entry: executed, with the result valid (VLQ §0). The sense has no relation to ROB commit. |
| committed-retired | adjective | Of an LRQ entry: marked by the parent commit walk at ROB retire (LRQ §2). The mark releases the commit gate. |
| completion mark | noun | The VLQ uop completion edge that frees the uop's VLQ entry. |
| completion record | noun | The record a clean completion enqueues at its slot's release, carrying the VLQ identity, destination, and completion kind to the fire. |
| clock gate | noun | The enable term that stops a port or register clock while no work is owed. The gated port presents no request and consumes no grant. |
| convoy | noun | The promotion pattern under wait-behind: younger stores promote one per cycle at the grant rate while the parked head waits. |
| covered retry | noun | A same-class violation retry whose anchor is at or behind an older pending anchor |
| credit | noun | One unit of admission capacity. For PSQ this is the unit that a store uop reserves at dispatch. For Decode and Dispatch it reserves one FIFO position. |
| credit-blocked | adjective | Held only because the shared credit balance is below the entry's pre-decoded need |
| data condition | noun | The condition `allValid ∨ has_exception ∨ sc_failed ∨ nc_sc_ready` over a uop's cflows (PSQ §3.4). |
| data-only park | noun | A PSQ entry allocated before the uop’s STA lands, with no address or chain place. For a vector uop, the slot is storage and reservation only until reuse. The source stays in the `vstd` record (PSQ §3.2). |
| deferred candidate | noun | A thread's oldest violating load whose nuke lost the cross-thread merge and waits in the thread's deferred register for its next merge turn. |
| delivery target | noun | A numbered fan-out row that names where a mark lands, with no sequence meaning |
| dequeue scan | noun | The per-cycle scan that walks from the dequeue pointer and frees the maximal passable prefix of entries. |
| discard sink | noun | The s3 disposition for a matched response whose pass outcome is already settled. The response clears its echo and installs its fill. It completes no load and writes no register (LoadUnit §3.4). |
| dispatch latch | noun | The per-thread held entry that carries an instruction's fault record index across its dispatch spread. |
| dispatch spread | noun | The sequence of accepts that dispatches all uops of one instruction. |
| do-not-care | adjective | Carrying no required value: a reader must not depend on the value. |
| drain | verb | To empty a structure by removing its items at a bounded rate in a stated order. |
| drain frontier | noun | The published prefix pointer for the oldest entry whose cflows have not all drained and freed |
| driver | noun | One named testbench surface that drives one frozen port or one boundary input; an injector, a stub, and a responder each expose their actions as drivers. |
| early pair | noun | A uop's early completion signal and the one real completion that must settle it. |
| early-fired record | noun | The persistent record, per cflow on the scalar path and per uop on the vector path, that an early completion has fired and its compensating real is still owed. |
| echo | noun | A response to an earlier request, tracked from the request until the response is matched or dropped. |
| endpoint | noun | One bit position of one table entry presented to one consumer in one cycle. The array-read budgets price a read in endpoints (Block §0). |
| echo gate | noun | The LRQ candidate term `¬echo_pending`. No replay preselection or fire stands while a D-Cache echo is outstanding for the entry (LRQ §3.3). |
| echo hold | noun | The hold that keeps an LRQ slot allocated while a killed or complete-held entry has a set pass bit or a set echo bit. A pass bit covers a held lane pass that can still issue an echo. An echo bit covers an echo already issued under the entry index. The slot enters the free mask only when both pass bits and both echo bits are clear. No settlement is owed when no lane pass is held. |
| exec context | noun | The slot's mask, latched by one call behind one flag. |
| fan-out | noun | The broadcast of one squash signal to every subscribing block. |
| fate edge | noun | The s3 `enqueue` edge at which a pass ends: a complete fate frees the entry and a replay fate reuses the entry. |
| fence hold | noun | The per-thread register `{valid, vsq_id}` that names the youngest allocated FENCE entry. LoadUnit holds covered loads until `resp_frontier` reaches the load snapshot (VSQ §3.6 rule 8). |
| fault detail | noun | The one detailed fault record for each thread. The oldest trap-class fault owns the record. |
| fault record | noun | The per-instruction record that holds the truncation point and the sibling settlement counters. |
| fault-only-first | adjective | Describing a load that commits the elements before its first faulting element and truncates there, instead of trapping for the whole instruction. |
| fill read | noun | The on-demand read of the previous destination register that supplies a policy fill. At most one grant in each cycle. |
| fill-write reservation | noun | The one registered claim on a VRF write grant in the cycle after a fill read grant. Arrival offers cap below the grant bound in that cycle (MergeBuffer §3.1 #2). |
| field | noun | One register-sized portion of a segment load's destination, served by its own sibling uops. |
| fire | verb | To emit a call or a signal in one pass. |
| fire site | noun | One of the two sites that present store cflows for the RAW check: the STA s1 site or the deferred-fire site. |
| first-arrival initialisation | noun | The fill, owed from the first arrival or earlier, that writes every non-participating element from the policy value. |
| forward prefilter | noun | The first forwarding search stage. The stage tests line offset and chunk summary only (PSQ §3.3). |
| forwarding pin | noun | The hold a staged forwarding search places on a matched PSQ entry until its batch verifies or its owner pass drops (PSQ §3.3). |
| flow | noun | One element-sized unit of a uop before cflow formation. The flow count of a uop is its `nsLsElem`. A store uop in unit-stride mode reserves a cflow bound instead. |
| free edge | noun | The edge at which one uop's IQ entry residence ends and its tracking entry drops. |
| frontier | noun | The published exclusive first-unproven position F of one queue: every entry strictly older than F satisfies the frontier's condition, and the entry at F is unproven. F is the oldest holding entry itself, the first unexamined position when a walk budget runs out, or the enqueue tip if no entry holds. A snapshot bound S passes under `is_not_before(F, S)`. A named store X passes under `is_after(F, X)`. The published `visibility` frontier is the single frontier for RAW registration and release. |
| generation | noun | The formation of one cycle's new cflows at their sources, where each new cflow allocates its LRQ entry. |
| global park | noun | The condition in which one thread's credit-blocked head parks every later store dispatch in all threads |
| grant | verb | To accept one queued write for issue in the current pass. |
| head | noun | The oldest parked entry of one owner in the NSQ, read for promotion or release |
| head grant | noun | The VSQ §3.2 #1b grant under which the ROB-head walk sets `canWB` on the finished head uop. |
| head walk | noun | The ROB-head scan that advances one queue's entries in program order and applies the retire, drain, and trap actions of the scan. |
| held entry | noun | An entry a squash marks but does not free because a request under its index is still outstanding |
| holder | noun | The NSQ entry that keeps a dispatched store uop's Instruction reference until release |
| incarnation | noun | One issue of one uop. A replayed uop's re-issue is a new incarnation of the same uop, with its own delivery and completion. |
| index-last sibling | noun | The sibling uop whose `uop_idx` equals `uopNum − 1`. |
| initialising write | noun | A write in the policy-fill form: its byte-key set is an expanded fill range and its data is the policy value. |
| injector | noun | A testbench surface that drives one frozen port or boundary input with scripted, deterministic events. |
| kill settlement | noun | The LoadUnit presentation of one `pass_kill_settled` element for one held killed lane pass. The duty is created at the lane pass drop edge and can queue above the presentation width. The LRQ applies the element only to an allocated `C_KILLED` entry with matching `tid`. An applied element clears `scheduled` and `pass_in_flight` and clears no echo bit. |
| lane pass | noun | One cflow traversal of LoadUnit from generation or re-issue accept until fate, diversion, miss-notice release, or kill drop. A lane pass is not an evaluation pass. |
| pass bit | noun | `scheduled` or `pass_in_flight` on an LRQ entry. |
| echo bit | noun | `echo_pending` or `tlb_echo_pending` on an LRQ entry. |
| knob | noun | A test-only control on an injector, stub, or responder that selects an emitted value, a placement, or a watermark without adding a port or a functional path. |
| L1DCache | noun | The neighbouring level-1 data cache block. It owns the Sbuffer and the `sbuf_empty` signal. |
| latch | verb | To record a value in state at an edge, where it stays until a stated clear. |
| limbo node | noun | A link node with no resident PSQ entry, as after a replay-free. The drain cursor defers it and never stalls on it. |
| link head | noun | The first entry of one store uop’s PSQ link list. The drain cursor enters the list at the link head. |
| liveness gate | noun | The asserted live-window bound that keeps ring-id comparisons exact. No width change removes the gate. |
| mark pass | noun | The one cycle in which the parent writes a squash mark to every child |
| masked-off element | noun | An element the mask excludes: it forms no cflow and takes the mask policy value at initialisation. |
| match mask | noun | A bit mask over table entries with one bit set for each matching entry. The mask is multi-hot when several entries match. |
| may-duplicate | adjective | Of a store uop: the uop shape permits two elements to write one address. The bit derives from `vecMode` alone and does not state that a duplicate exists. The indexed and strided forms hold the bit (PSQ §2, StoreUnit §3.1a). |
| miss-born | adjective | Describing a storeList record that is inserted on an SSIT miss and carries no SSID. |
| NACK | verb | To refuse a presented request as a whole, so the requester retries the complete request. |
| nuke | noun | The invalidation of one load and the forced re-execution of that load, fired when an ordering hazard against the load is detected. |
| offer | verb | To present one write to the write port in a pass. |
| operand isolation | noun | The gating of compare or mux inputs for an invalid, unselected, or losing operand. The gated operand reads as no candidate and changes no result. |
| oracle | noun | The expected values a test asserts against, written by hand for the test and never derived from the model under test. |
| ordered | adjective | Of a vector uop: element accesses complete in ascending element order. An ordered indexed segment uses the element-major sequencer (StoreUnit §3.5a, LoadUnit §3.1a). |
| data_bits | noun | Architectural data element width: EEW for ordinary forms, SEW for indexed forms. One element index uses this width (VectorLSQ §2). |
| element-major sequencer | noun | The rare-path state machine for an ordered indexed segment. It serves all fields of one element before the next element. Field order inside one element is ascending. |
| over-reserve | noun | Reservation credits taken beyond the free list's current depth, bounded by the over-reserve counter's threshold. |
| overlay | noun | The merge of buffered store bytes into a younger load's returned data. The load reads accepted store bytes before global visibility. |
| owner filter | noun | A callee test that selects the shared-instance entries of one thread by the entry's tid field |
| owner match | noun | The test that an LFST slot's owner tid equals the caller's tid, applied at the dependence match and at each clear site. |
| park | verb | To hold an entry or a pass in place, not advancing, while a condition it waits on is unmet. |
| park-reuse | noun | The consumption of a data-only park entry in place as one of the uop’s own cflow entries at its STA. Reuse clears `dataValid`, even with raw source bytes in the buffer (PSQ §3.2). |
| parked | adjective | Held in place in the park state. |
| participating element | noun | An element inside the vector-length window, mask-active, and inside the uop's own element range. |
| participation set | noun | The set of a uop's elements that participate and so form cflows. |
| pass | noun | One evaluation of a block's update logic in one cycle. |
| entry marks | noun | The dispatch marks latched in a VLQ entry: ordering marks, AMO pairing, force_virt, and the load-execute mark, read through entry_marks |
| partial free group | noun | A free-list drain group with fewer than `free_width` popped bits. Its valid mask names only the popped bits (LQSupport §3.5). |
| pending-completion queue | noun | The queue of completion records whose slots have released and whose fires wait for arbitration. |
| pending-free set | noun | The set of entry ids that a `free` call has accepted and that the drain has not yet returned to the allocatable window. |
| PhysRegFile | noun | The neighbouring physical register file block. Its write ports accept byte-key masked partial writes. |
| PL2 | noun | The private level 2 cache and coherent request node for the core. |
| placeholder | noun | A queue entry that occupies a program-order position for an instruction with no memory access of its own, such as a fence or an acquire-load anchor. |
| policy value | noun | The value an undisturbed element takes: all-ones, or the previous register value, per the tail and mask policies. |
| potential match | noun | A matched forwarding candidate with no stable verify input, settled as a conservative incomplete outcome at stage two (PSQ §3.3). |
| preselected candidate | noun | The identity a selection scan registers in one cycle for a recheck and fire in the next cycle. The register holds no payload. |
| preselected data | noun | The data of a selected forwarding candidate, latched in the select cycle for the winner selection in the verify cycle. |
| promotion | noun | The NSQ edge that takes credits for a parked head and makes the uop issuable |
| promotion head | noun | The oldest parked entry of one owner, as the promotion candidate |
| raw-check-complete | adjective | Of a store uop: the uop’s RAW check has settled. One of the two retire-gate facts. |
| publication table | noun | The parent's per-thread table of frontiers and status values that consumers read through the mesh |
| re-issue | noun | A second issue of a cflow or of a completion, for an item already issued once. |
| re-translation | noun | A new translation for a cflow that already translated once, as on a Nack retry or replay. |
| read mesh | noun | The set of cross-child combinational reads that the parent routes between children |
| release fold | noun | The computation of a new entry's initial `released` value from the current cycle's pending release and the previous cycle's release. |
| Rename | noun | The block that assigns physical registers and owns map recovery. |
| rename checkpoint | noun | A saved speculative register map through one instruction boundary. Younger branches may recover from it by replaying surviving register mappings in order. |
| renamed destination | noun | The physical destination register a uop writes, as named at rename. |
| replay search | noun | The PSQ-owned search, triggered at a failed allocation or park edge, that returns the youngest eligible replay victim in the reservation window or an empty result. The STA form presearches the window mask at s0 and selects at s1. |
| held dest | noun | The one retired, unverdicted NC SC destination register a thread holds in the parent edge register until the verdict delivery. |
| replay-free | noun | The free of a replay search's victim uop, whose entries return to the free list and whose outstanding credit counter remainder is paid in the search's own pass. A window-cancel position takes the same free at walk arrival. |
| waiting victim | noun | A drain or cleanup target whose removal waits on a forwarding pin and which admits no new pin (PSQ §3.3). |
| window cancel | noun | The logical cancel of every granted store position younger than a replay search target, latched as a mask at search commit and physically cancelled by a chunked walk at `PsqWalkChunk` positions per cycle, with credit returning progressively at walk arrival. |
| replay-limbo entries | noun | Entries of a replay-freed store uop that waits for re-STA. They hold the commit pointer until the run is resident again. |
| reservation | noun | A recorded claim that holds a resource for one owner until its release condition is met. |
| reservation echo | noun | The `entry_id` that an allocation call returns at accept, which the requester validates. |
| reservation pointer | noun | The published pointer behind which no younger VSQ entry may schedule in the IQ |
| residence | noun | The lifetime of one entry in its queue, from the entry's allocation to the entry's free. |
| responder | noun | A testbench surface that answers a DUT request channel, records what it received, and holds the counters and samplers that tests assert against. |
| restore | noun | The completion-time write that puts the policy value back over elements at or after a truncation point. |
| resp_sealed | adjective | Of a VSQ entry: issue-closed, so no later drain beat can start for it. The response certificate is `resp_sealed ∧ ¬resp_pending` (PSQ §3.8). |
| retained carrier | noun | The one segment completion record that holds its credit after slot release until its finality-gated fire (MergeBuffer §3.4 #6a). |
| retire | verb | To advance one entry out of the queue at the ROB head after the uop commits: an event distinct from the entry's free. |
| retire walk | noun | The commit-side scan that retires entries at the ROB head in program order |
| retire watermark | noun | The highest load position that the ROB retire stream has reached, recorded by `pop_by_retire_pos` and used as an assert oracle. |
| return credit | noun | One unit of vector beat presentation allowance in a cycle. A reserved fill-write cycle issues `LoadPorts − 1` return credits. Launch and return arbitration respect that count. No credit counter stands. |
| reverse bank map | noun | The mapping from a byte's line and bank address to its destination element byte. |
| running balance | noun | The credit figure that each admitted request in one evaluation decrements for the next request |
| same-pass bypass | noun | The P0 match of a store against the same pass's pending `register` payload, which closes the CAM write-latency window for a same-cycle registration. |
| sampler | noun | A testbench read that records the value of a named frontier or counter at a scripted cycle, for later assertion. |
| Scoreboard | noun | The neighbouring block that owns destination-register readiness. MergeBuffer completions re-arm its consumers. |
| scoreboard | noun | The structure that tracks destination-register readiness per uop destination. |
| segment kind | noun | One of the three segment addressing forms: `SEGMENT`, `SEGMENT_STRIDED`, or `SEGMENT_INDEXED`. |
| settle group | noun | The successful RAW accepts of one channel in one cycle, held as one ordered unit for the channel settle pulse (RAW §3.3 #6). |
| settle pulse | noun | The per-channel pulse the RAW checker emits when the oldest settle group completes, signalling the check completed, violation or none. |
| settled | adjective | Having reached the final outcome of a check, with the outcome recorded and not changeable by a later event in that check. |
| settled escape | noun | The escape of a forward-data or address wait when the waited store’s data or address is settled (LRQ §3.8). |
| sibling uop | noun | One of the uops of one instruction, which share one instruction identity and one fault record. |
| skip term | noun | The frontier rule that a marked entry never holds a frontier and the walk advances over the mark |
| slice | noun | One 8-byte portion of a whole-chunk uop, carried by its own cflow. |
| slot | noun | The MergeBuffer's per-uop state entry, one for each in-flight vector load uop. |
| soft partition | noun | One table shared across threads with no rows reserved per thread: the thread is folded into the index or carried as an owner field, so one active thread can use the whole table. |
| squash | verb | To cancel an instruction range and everything younger than it. |
| squash mark | noun | The per-slot logical-death indication a squash sets in one pass, before the physical free. |
| sweep | noun | A periodic table clear that a cursor walks over bounded row chunks in successive cycles, at most `StoreSetWalkChunk` rows in each cycle (StoreSetCL §3.2 #5, §3.5). |
| squash-breaker | noun | The LRQ-full escape that fires one squash when the array is full and no resident entry can make progress. |
| stale arrival | noun | An arrival for a slot's earlier occupant, identified by a mismatched entry identity. |
| strict | adjective | Describing a load that waits for all older stores' addresses, not only a predicted producer. |
| stub | noun | A testbench surface that emits synthetic instructions or uops in place of an absent producer, conforming to the frozen payload that the real producer will carry. |
| suffix truncate | noun | A drop of all entries of one owner from a range start to the end of the queue |
| tail element | noun | An element at or after the vector length. |
| tail policy | noun | The rule that selects the policy value for tail elements: undisturbed (previous register value) for either `vta` value. |
| test probe | noun | A test-only read of DUT state with no functional reach: it observes a value and never drives or mutates the state it reads. |
| tracking entry | noun | The per-uop latched record of the iq idx, `rob_idx`, and `tid` that the free edges and the squash drop use. |
| trap grant | noun | The head walk’s `set_can_wb` grant to below-fault siblings at a store trap. Entry waits for settled cflows and the data condition (PSQ §3.4). |
| truncating uop | noun | The sibling uop whose fault sets an instruction's truncation point. |
| untracked | adjective | Describing a store with no LFST presence: a miss-born store, or a vector store under a closed VEC_LFST_ENABLE gate. A scalar store always has a record. |
| uop | noun | One dispatched portion of one instruction, with its own slot and its own completion. |
| vacuous completion | noun | A completion whose participating set is empty, so its condition holds with no arrival. |
| verdict | noun | The SC resolution outcome: the three-term reservation test for a cacheable SC, or the monitor's `exok` for an NC SC. |
| visibility condition | noun | The RAW registration release test: `is_not_before(visibility_frontier, sq_snap)` (PSQ §3.8). |
| waive | noun | A recorded ruling that keeps a form whose endpoint count exceeds its array-read budget. The waive covers the excess only and names a reopening condition (Block §0). |
| wait-behind | noun | The rule that a parked head parks every later arrival of its own thread behind the head |
| watermark | noun | A scripted fill level of a queue or credit pool, staged through emitted work, at which a test observes admission or drain behaviour. |
| willRevoke mask | noun | The same-cycle P0 exclusion of entries that this cycle's `revoke` call names, whose registrations are thereby declared void. |
| wrap-aware | adjective | Comparing extended indices so the order stays correct across ring wraps. |
| zero-participation | adjective | Describing a uop whose participation set is empty. |
| `winner_pin` | noun | The per-lane pin bit that holds a single verified s3 forwarding hit entry stable through its s4 data read (PSQ §2, §3.3). |
| `c3_status_sink` | noun | The per-lane LoadUnit register that unconditionally captures L1DCache C3 status even when s2 stalls on RAR denial or forwarding overflow (LoadUnit §2). |
| `disposition_return` | noun | The fused W3 return bus carrying both `revoke` (`is_revoke = True`) and `disposition_done` (`is_revoke = False`) over one `LoadPorts`-wide decoder set (RAW §1.1, RAR §1.1). |
| `PsqCleanNodesPerCycle` | noun | The per-cycle physical PSQ cflow-node cleanup cap for redirect clean and window cancel walks, default `free_width` (Block §2.3, PSQ §3.1, §3.7). |
| `chunk-atomic commit` | noun | The Commit rule that retires `field_idx == 0` of a segment load chunk only when all `nf + 1` fields are `can_commit` and fault-free (Block §3.5(a) #4). |
| `vec_retry_ordered` | noun | The per-thread 1-bit flag that runs a restarted vector load ordered at ROB head (`C_SO`) until `is_last_uop` commits (Block §3.5(a) #4, LoadUnit §3.3 #1). |
| `detached_free_cursor` | noun | The PSQ cursor that drains any remaining tail of a replay-freed chain exceeding `PsqCleanNodesPerCycle` nodes (PSQ §2, §3.1). |
| `s4_write_throttle_c1` | noun | The 1-bit MergeBuffer signal that caps C1 vector admission to `LoadPorts - 1` when all three s3 lanes hold vector hits and a policy fill or delayed PL2 miss is pending (MergeBuffer §3.1 #2, LoadUnit §3.1a #4). |
| `C_SMF_SNAP` | noun | The folded LRQ cause encoding (value 12) for snapshot-form `C_SMF` entries waking on `resp_frontier` (LRQ §0, §3.2). |
| `C_ST_FENCE` | noun | The folded LRQ cause encoding (value 13) for fence-parked loads waking on `¬state_fence_hold[tid].valid ∨ is_not_before(state_fence_hold[tid].vsq_id, block_ref)` (LRQ §0, §3.2). |
| `retry_mode` | noun | The 1-bit mode flag in `state_ord_seq[tid]` that runs a restarted multi-uop vector load in element-field order across any vector mode (LoadUnit §2, §3.1a #5). |
| `ELEM_COMMITTED` | noun | The persistent element-level commitment phase in `state_ord_seq[tid].dev_phase` held from pre-validation pass through field `nf` terminal fate on ordered device loads (LoadUnit §2, §3.1a #5). |
| `ord_store_active` | noun | The per-thread 1-bit qualification `state_ord_store_seq.valid ∧ (owner_tid == tid)` distributed from the core-wide ordered store sequencer (StoreUnit §2, §3.5a, LoadUnit §3.3 #1). |
| `drain_deny_cnt` | noun | The 3-bit saturating PSQ counter tracking consecutive bank-read denials of drain by s4 forwarding to trigger one-cycle `drain_reserve_bank` fairness (PSQ §2, §3.3). |
| `atomic_head_ready` | noun | The unified PSQ drain eligibility term authorizing a ROB-head coherent AMO, coherent SC, or NC SC to issue once on `dcache_store_pa_req` (PSQ §3.5). |
| `dep_seen` | noun | The 1-bit flag per L1DCache `ResponseBuffer` entry set when an accepted LSQ `snoop_inv` matches the entry's 6-bit `set_idx` during a live cacheable demand (L1DCache §2.5, §3.5). |
| `chunk_dev_committed` | noun | The 1-bit `state_ord_seq[tid]` flag deferring asynchronous interrupts and TLBI across elements of a chunk after its first irreversible device read until chunk retire or synchronous trap (LoadUnit §2, §3.1a #5). |
| `state_ord_store_fence` | noun | The per-thread 19-bit dispatch-latched ordered-store age barrier (`{valid, base_vsq_id, last_vsq_id}`) blocking younger loads from dispatch through `ord_drained` independently of ROB-head `state_ord_store_seq` claim (StoreUnit §2, §3.5a, LoadUnit §3.3 #1). |
| `ord_admit_pending` | noun | The 1-bit per-hart interlock set on post-commit `order_id` assignment and cleared on L1DCache/PL2 acceptance so younger ordered ops cannot overtake a refused older op (LoadUnit §1.2, PL2 §6.2). |
| `amo_old_data` | noun | The 64-bit pre-update atomic result returned from the PL2 coherence serialization point on `l1d_pl2_store_resp` and `lsq_dcache_store_resp` (L1DCache §1.7, §1.11, PL2 §1.2). |
| `MaxDepRetries` | noun | The consecutive set-only `retry = 1` threshold (default 4) after which L1DCache switches the oldest demand to exact line-address comparison against both pending queues (up to the captured tail cut) and `snoop_inv` (L1DCache §3.5). |
| `head_dep_retries` | noun | The 3-bit saturating L1DCache counter persisting across consecutive set-only `retry = 1` loops on the oldest demand until `MaxDepRetries` (L1DCache §3.5). |
| `C_PSQ_BANK` | noun | The spare LRQ cause encoding (value 14, `blocking = False`) for immediate fair structural retry after a PSQ s3 pre-pin bank-read loss (LRQ §0, §3.2, PSQ §3.3). |
| `vstd_credits` | noun | The dispatch-time vector store delivery credit counter (`VStdEntries`) reserving `nf + 1` delivery credits for an ordered indexed segment chunk at dispatch without allocating physical `vstd` slots before ROB head (Block §2.6, StoreUnit §3.5a). |
| `sib_remaining_exit` | noun | The 6-bit W46 pending exit counter in `state_w46_pending[tid]` replacing modular `release_rob_idx` so W46 free is alias-free on small ROB rings (Parent §2, §3.7 point 6, ADR-0014). |
| `next_release_chunk` | noun | The 3-bit per-instruction cursor in `instr_fault_state` gating MergeBuffer chunk release on earlier-chunk finality against late FOF truncation (MergeBuffer §2, §3.2 #3, ADR-0014). |
| `bank_to_elem` | noun | The 64-bit bank-indexed local element ordinal map (`VLENB × ElemIdxW`) preserving irregular indexed byte permutations in PSQ, VStd, and LRQ (PSQ §2, SU §3.5, LRQ §2). |
| `is_split` | noun | The 1-bit uncached request qualifier distinguishing both halves of a page-crossing split (`1`) from an unsplit access (`0`) (L1DCache §1.4, §1.5, PL2 §6.2). |

## Frontend terms

These terms serve the Frontend parent spec and its child specs.
Each home names the spec that owns the mechanism.

| Term | Part of speech | Meaning | Home |
|---|---|---|---|
| fetch target | noun | A byte span `[start_pc, end_pc)` in at most one aligned window. BACv2 makes fetch targets. Fetch consumes them in order. | BACv2 |
| FT | noun | The short name of a fetch target. | BACv2 |
| decoded trace | noun | A sequence of decoded instructions in execution order along one control-flow path. | Frontend |
| unified decoded trace cache | noun | One cache for sequential decoded traces and decoded traces that cross taken branches. | Frontend |
| delivery queue | noun | The per-thread FIFO of expanded micro-ops at the input to Rename. | Frontend |
| Trace Confidence Table | noun | The predictor alongside BACv2 that estimates the benefit of starting trace delivery at a fetch target. | BACv2 |
| TCT | noun | The short name of the Trace Confidence Table. | BACv2 |
| trace preference | noun | A source selection hint for one fetch target from the Trace Confidence Table. | BACv2 |
| trace mode | noun | The per-thread source selection state for established trace delivery. | Frontend |
| trace run | noun | A contiguous sequence of instructions supplied by the trace cache in one thread. | Frontend |
| vector instruction template | noun | The static description of one vector instruction before expansion into micro-ops using current vector state. | Frontend |
| trace demand miss | noun | The absence of a usable trace at an eligible instruction start requested for delivery. | Frontend |
| trace candidate | noun | A sequence of static instruction templates and path information awaiting qualification for trace cache installation. | Frontend |
| trace builder | noun | The logic that assembles decoded instructions and path information into trace cache entries. | Frontend |
| trace continuation | noun | A trace lookup at the first unserved instruction within the final FT of a preceding trace. | Frontend |
| resume granule | noun | The index of the first unserved instruction start in the current FT window, in units of two bytes. | Fetch |
| trace variant | noun | One of the distinct decoded paths with the same starting instruction address in the same execution context. | Frontend |
| trace tag bank | noun | An independently addressed partition of the trace directory that holds tags and path metadata. | Frontend |
| trace buffer | noun | The ordered storage for decoded instructions read from the trace cache before transfer to the delivery queue. | Frontend |
| trace buffer row | noun | An eight-position storage unit in the trace buffer for the payload of one trace bank. | Frontend |
| trace bank | noun | One of the two separately readable groups of eight instruction positions in a decoded trace entry. | Frontend |
| partial trace hit | noun | A match for an initial part of a decoded trace that ends at a fetch target boundary before the first mismatched fetch target. | Frontend |
| terminal | noun | The first BTB-resident branch in an FT that the predictor predicts taken. Any branch type can be a terminal. | BACv2 |
| member | noun | A BTB-resident branch record inside an FT. | BACv2 |
| leading member | noun | A direct conditional member that the predictor predicts not taken. Leading members come before the terminal. | BACv2 |
| ending FT | noun | An FT with at least one member. An ending FT ends its BB. | BACv2 |
| BB | noun | A group of FTs that ends at an ending FT or a redirect. One BB has one predictor history row. | BACv2 |
| BB row | noun | The one predictor history row of one BB. Each confirmed FT of the BB has the same row index. | BPredUnitv2 |
| window | noun | The aligned byte span that bounds one FT. The window is a key range of last-2-byte granules. | BACv2 |
| checkpoint | noun | In the frontend, the saved predictor state of one BB row. The checkpoint holds the history image of the BB. RAS and IndirectPred hold separate checkpoint lists. The sense differs from a rename checkpoint. | BPredUnitv2 |
| redirect | verb | To send fetch to a corrected PC after a squash. | Frontend |
| resteer | verb | To send BACv2 a corrected PC from Fetch after a control miss or false terminal. The resteer lands in the next cycle. | Fetch |
| steer | verb | To set the next fetch PC from a prediction or a correction. | BACv2 |
| demote | verb | To change a taken terminal with no valid target into a no-terminal FT end. The producer demotes at the FTQ boundary. | BACv2 |
| resolve training | noun | Predictor training at branch resolve time. Training uses the history image of the branch BB. | BPredUnitv2 |
| GHR | noun | The global history register. The register holds recent conditional branch directions. | CPredv2 |
| history depth | noun | The count of predictor history rows that the frontend retains. The depth bounds rows in flight. | BPredUnitv2 |
| history image | noun | The history value that one BB looks up and trains with. The value holds the GHR. In a TAGE configuration the value also holds path history and folds. All branches of the BB share one image. | BPredUnitv2 |
| last-2-byte address | noun | The address of the last 2-byte granule of a member. The address keys the member in its window. | BACv2 |
| granule | noun | One 2-byte unit of a window. Granules key members and the FT end. | BACv2 |
| member bitmap | noun | The absolute last-granule member set of one FT. The set is not the LSQv2 per-element bitmap. | BACv2 |
| window slot | noun | One absolute granule index inside a window. The index is not an LSQv2 slot. | FTQ |
| end kind | noun | The way one FT ends. The kinds are no-terminal and taken. | BACv2 |
| squash anchor | noun | The BB row of the instruction that causes a squash. Queue position never selects the anchor. A covering row can anchor a decode squash. | BACv2 |
| corrective | noun | The type-1 squash form. A corrective repairs predictor history at a resolved branch. A bulk squash is the type-0 form. | BACv2 |
| companion | noun | One resolve event that rides a squash beat. | BACv2 |
| resolve train buffer | noun | The BACv2 buffer that holds resolve events for training intake. The bare form train buffer is prohibited in frontend text. | BACv2 |
| bank train buffer | noun | The CPredv2 per-bank buffer that holds training occurrences. | CPredv2 |
| training presentation | noun | One resolve event presented to the predictor for training. | BACv2 |
| pending squash | noun | The oldest squash that BACv2 has not issued yet. | BACv2 |
| lookahead PC | noun | The next PC that BACv2 examines before the current FT closes. | BPredUnitv2 |
| early mode | noun | The multi-cycle configuration that inserts provisional FTs. | Frontend |
| prediction group | noun | One FT or two consecutive FTs of one thread that share one prediction issue. | BACv2 |
| paired mode | noun | Early mode with two prediction lanes. | Frontend |
| pair descriptor | noun | BTB information for a candidate prediction group after an earlier group. | BTBv2 |
| provisional FT | noun | An FT in the FTQ without confirmation or a BB row. | FTQ |
| confirmation | noun | The transfer of the final FT facts and valid row to a live FTQ entry. | FTQ |
| FTQ confirmation sidecar | noun | The storage for the BB row index and confirmation state of each FT in an FTQ entry. | FTQ |
| FT token | noun | The thread, pair entry slot, original FT offset and generation that identify one allocated FT. | FTQ |
| override | noun | A later prediction for a live provisional FT that changes its path or history. | BPredUnitv2 |
| statistical corrector | noun | The history-based direction predictor that can change the TAGE provider prediction. | TAGEv2 |
| SC | noun | The short name of the statistical corrector. | TAGEv2 |
| provisional response | noun | A predictor response that a later response can replace. | BACv2 |
| finalized record | noun | The predictor record that finalizes one FT outside early mode. The record is not an LSQv2 completion record. | BACv2 |
| reject | noun | A predictor refusal to accept new history. The refusal is not an LSQv2 NACK. | BACv2 |
| ready | noun | The short name of the predict guard level. The level is the `predict_ft_accept.rdy()` read. No separate guard signal exists. | BPredUnitv2 |
| serialize-after | adjective | Describing work that must wait for an older flush to complete. | BACv2 |
| covering FT | noun | The queued FT whose byte range contains a given PC. | BACv2 |
| covering entry | noun | The queued FTQ entry whose byte range contains a given PC. | FTQ |
| live row | noun | A BB row that no squash or release has freed yet. | BACv2 |
| resolve | noun | The event that reports the true outcome of one branch. The event is not LSQv2 verdict resolution. | BACv2 |
| fall-through FT | noun | An FT that ends at the window edge with no taken terminal. Fetch continues at the FT end. | BACv2 |
| straddle | verb | For one member to cross a window edge. One window owns the member. The noun use names that crossing. | BACv2 |
| targeted clear | noun | An optional removal of one BTB record by key across the enabled levels. | BTBv2 |
| false terminal | noun | A taken terminal at the first granule of a 4-byte instruction. | Fetch |
| boundary replay | noun | A resteer to the instruction start that excludes the false terminal for one FT. | Fetch |
| control miss | noun | A taken exit that is not a control instruction, or a direct control instruction with no member record in its FT. Fetch resteers both forms at pre-decode. | Fetch |
| filtered | adjective | Describing a training presentation that a filter drops by class. | BACv2 |
| stale | adjective | Describing a training presentation for a row that is no longer live. | BACv2 |
| pinned | adjective | Describing a training presentation that the buffer must retain. | BACv2 |
| `drop_oldest` | noun | The train buffer policy that drops the oldest presentation first. | BACv2 |
| drop-arrival | noun | The train buffer policy that drops the new presentation. | BACv2 |
| resolve skid | noun | The depth-1 entry that holds one resolve event. The bare form skid is prohibited in frontend text. | BPredUnitv2 |
| resolution skid | noun | The depth-1 entry that holds one new translation response behind a parked resolution. | ICache |
| in-flight skid | noun | The multi-cycle transport entry set. The depth equals the in-flight bound. | BPredUnitv2 |
| request cursor | noun | The FTQ read position that presents FTs to Fetch. The cursor has three seat states. | FTQ |
| seated | adjective | Describing a request cursor that names its own entry. | FTQ |
| never-seated | adjective | Describing a request cursor that names the head entry. | FTQ |
| parked cursor | noun | A request cursor past the tail. The cursor names nothing. The next append re-seats it. The phrase is not the LSQv2 park state. | FTQ |
| flush record | noun | The per-squash record of discarded rows. The record holds a mask and a sequence. | FTQ |
| pop | noun | The positional removal of a head FT at fill. | FTQ |
| fill | noun | The transfer of an FT and its final stamp to an assemble stage or validated trace buffer storage. | Fetch |
| stamp | noun | The final FT facts that Fetch takes at fill. | Fetch |
| ledger | noun | The Fetch queue of requested FTs. | Fetch |
| assemble stage | noun | The Fetch stage that holds filled bytes and stamp. | Fetch |
| provider | noun | In TAGEv2, the longest matching tagged table for one branch. The base table is the provider of last resort. | TAGEv2 |
| target provider | noun | The RAS, IndirectPred, or BTB source of a terminal target. | BPredUnitv2 |
| alternate | noun | The next-longest matching tagged table after the provider. The base table can be the alternate. | TAGEv2 |
| useful field | noun | The per-entry 2-bit field that gates allocation candidacy in a tagged table. | TAGEv2 |
| tagged table | noun | A counter table that a branch reaches by tag match. | TAGEv2 |
| base table | noun | The untagged counter table that a branch reaches by PC index. | TAGEv2 |
| path history | noun | The raw branch-key history. Table folds derive from the path history. | TAGEv2 |
| snapshot | noun | In TAGEv2, the per-slot provider, alternate and saturation record of one lookup stage. In Rename, the saved register map of a rename checkpoint. | TAGEv2, Rename |
| saturation bitmap | noun | The row bitmap of strict saturation for each member of one BB. | BPredUnitv2 |
| saturation filter | noun | The withholding of one training write. The decision precedes table addressing. | BPredUnitv2 |
| install admission | noun | The class-only condition set that gates one BTB install at resolve. | BPredUnitv2 |
| agreement | noun | A stored record that matches the resolved target, class, and flags. | BTBv2 |
| target pool | noun | The per-set shared target-address slots. Index 0 is the reserved null slot. | BTBv2 |
| slot consumer | noun | A branch class that holds one target-pool slot. | BTBv2 |
| occurrence | noun | One training write event that a bank train buffer retains. | CPredv2 |
| buffer merge | noun | A counter read that composes the array value with buffered occurrences. | BPredUnitv2 |
| read-first | adjective | Describing a same-cycle read that a shared port serves before the write. | CPredv2 |
| refill | noun | An L2-to-L1 window or counter repair write. The write is not a Fetch fill. | BPredUnitv2 |
| terminal triple | noun | The terminal index, end PC, and predicted target with its valid bit that finalize compares. | BPredUnitv2 |
| abstention | noun | An empty-L2 finalize that adopts the stage-1 triple. No compare or retry follows. | BPredUnitv2 |
| in-flight window | noun | An accepted window that multi-cycle transport has not finalized yet. | BPredUnitv2 |
| front view | noun | The committed history view in predictor transport. | BPredUnitv2 |
| lookahead view | noun | The speculative history view in predictor transport. | BPredUnitv2 |
| bulk squash | noun | A type-0 squash that truncates younger rows without history repair. | BPredUnitv2 |
| gshare | noun | The conditional counter engine that folds history into the index. | CPredv2 |
| bimodal | noun | The conditional counter engine that indexes by address only. | CPredv2 |
| window read | noun | One read of all granule counters or records in one window. | BTBv2 |
| assembly pointer | noun | The Fetch pointer that names the next byte span for assembly. | Fetch |
| fault seal | noun | The Fetch state that stops assembly after a fault. The seal is not a trap-pending state. | Fetch |
| pre-decode | noun | The Fetch examination of instruction boundaries before Decode. | Fetch |
| fetch queue | noun | The Fetch queue of assembled instruction groups for Decode. | Fetch |
| exit instruction | noun | The instruction at the exit slot of one FT. | Fetch |
| presentation | noun | One offered transfer form at a block boundary. The receiver decides acceptance. | Fetch |
| look-ahead | noun | The Fetch examination of bytes past the current window. | Fetch |
| seat | verb | For a pointer or cursor to name its own entry. The sense matches the FTQ seat states. | Fetch |
| translate | verb | For a pointer to move to the successor entry or granule. | Fetch |
| un-seat | verb | For a pointer or cursor to stop naming its own entry. | Fetch |
| used mark | noun | The mark that records that one slot or entry has a consumer. | Fetch |

The verb squash keeps its registered meaning in the main table.
A frontend squash cancels a fetch target range and all younger work.
The noun bank keeps its registered load-queue meaning in the main table. In the PSQ, a bank is one entry-array partition by `ps_idx mod PsqBanks`, with its own data-write budget (PSQ §0).
In the frontend, a bank is an array partition with its own ports and buffers.
A frontend bank owns whole sets or rows. The CPredv2 spec is the home.
The verb commit keeps its registered meaning in the main table.
The commit walk releases rows before the named row (BPredUnitv2 §6.3).
The noun head keeps its registered load-queue meaning in the main table.
In the frontend, head names the front entry of a thread list.
The noun slot keeps its registered LSQv2 meaning in the main table.
In the frontend, a slot is a predictor structure entry.
The main table registers compound record terms only. In the
frontend, a bare record is a predictor entry for one BB.

Regular inflection of a registered term is permitted.

| Term | Part of speech | Meaning | Home |
|---|---|---|---|
| checkpoint list | noun | The ordered checkpoint entries of one predictor structure. Allocation follows BB row order. | BPredUnitv2 |
| checkpoint index | noun | The index of one checkpoint list entry. The value -1 states no allocation. | BPredUnitv2 |
| finalize | verb | To close a multi-cycle prediction and make its FT final. | BPredUnitv2 |
| tick | noun | One BACv2 generation step for one thread. | BACv2 |
| leg | noun | One named part of a compound mechanism or condition. | BACv2 |
| admission | noun | In the frontend, acceptance of an entry, install, or training event by its structure. The sense differs from dispatch reservation. | BPredUnitv2 |
| beat | noun | In the frontend, one cycle group of instructions or squash events. The sense differs from a bank-width transfer. | Fetch |
| history list | noun | The BB-row linked list that holds checkpoint history entries. | BPredUnitv2 |
| row bitmap | noun | The member bitmap form that one BB row records. | BPredUnitv2 |
| priority chain | noun | The ordered list of BACv2 event classes. The first live class wins the tick. | BACv2 |
| retry notice | noun | The signal that a refused presentation needs a later offer. | BPredUnitv2 |
| Decode | noun | The frontend block for ordinary instruction decode, vector expansion and delivery. | Frontend |
| TraceCache | noun | The frontend block that owns the unified decoded trace cache. | Frontend |
| Dispatch | noun | The block that moves renamed micro-ops to the issue queues. | Dispatch |
| micro-op | noun | One operation from an instruction, also called a uop. | Decode |
| ROB | noun | The reorder buffer that holds accepted micro-ops in program order through retirement or cancellation. | Rename |
| FIFO | noun | A queue that removes entries in their order of insertion. | Decode, Dispatch |
| issue queue | noun | A queue that holds dispatched operations until issue or cancellation. | Dispatch |
| static instruction template | noun | The architectural facts for one instruction before dynamic state and register renaming. | Decode |
| trace directory | noun | The tags, path descriptors and source references for decoded traces. | TraceCache |
| line reference | noun | The set, way and generation that identify one occurrence of a resident instruction line. | ICache |
| trace fill | noun | The transfer of validated coverage and its stamp to the trace buffer. | Fetch |
| Commit | noun | The neighbour block that retires instructions. The neighbour spec is outside this set. | Frontend |
| Control | noun | The neighbour source of control redirects. The neighbour spec is outside this set. | Frontend |
| ICache | noun | The neighbour instruction cache block. | ICache |
| Frontend | noun | The frontend parent block. The Frontend spec is the parent spec of this set. | Frontend |
| BACv2 | noun | The branch address calculation block. BACv2 makes FTs and selects terminals. | Frontend |
| BPredUnitv2 | noun | The branch predictor unit block. BPredUnitv2 owns prediction, BB rows, checkpoints, and resolve training. | Frontend |
| BTBv2 | noun | The branch target buffer sub-block of BPredUnitv2. BTBv2 stores branch targets in windows. | Frontend |
| CPredv2 | noun | The conditional predictor sub-block of BPredUnitv2. CPredv2 owns conditional direction prediction and the GHR. | Frontend |
| TAGEv2 | noun | The tagged conditional predictor sub-block of BPredUnitv2. | Frontend |
| RAS | noun | The return address stack sub-block of BPredUnitv2. RAS predicts return addresses. | Frontend |
| IndirectPred | noun | The indirect predictor sub-block of BPredUnitv2. IndirectPred predicts indirect targets. | Frontend |
| FTQ | noun | The fetch target queue block. The FTQ holds FTs between BACv2 and Fetch. | Frontend |
| Fetch | noun | The fetch block. Fetch owns instruction fetch, pre-decode, and the fetch queue. | Frontend |
| BTB | noun | The branch target buffer structure that BTBv2 specifies. A BTB record is one resident branch entry. | BTBv2 |
| TAGE | noun | The tagged conditional direction engine that TAGEv2 specifies. The `cfg_cpred_l2_type` value `TAGE` selects the engine. | TAGEv2 |
| branch-less | adjective | Describing an FT or BB part with no member branch. | BACv2 |
| re-seat | verb | For a parked cursor to name the next appended entry. | FTQ |
| all-not-taken | adjective | Describing a window whose members all predict not taken. | BPredUnitv2 |
| BTB-miss | noun | A window read with no resident record for a branch. | BTBv2 |
| BTB-resident | adjective | Describing a branch record that the BTB holds. | BTBv2 |
| terminal-less | adjective | Describing an FT with no terminal. | Fetch |
| re-arm | verb | To make a spent mechanism ready for the next event. | Fetch |
| commit event | noun | One commit update event for a BB row. | BACv2 |
| commit squash | noun | A squash that Commit causes. | BACv2 |
| decode squash | noun | A squash that Decode causes. | BACv2 |
| corrective squash | noun | The type-1 squash form. The short form is corrective. | BACv2 |
| squash beat | noun | One cycle group of squash events. | BACv2 |
| BTB record | noun | One resident branch entry in the BTB. | BTBv2 |
| in-flight record | noun | One record of an accepted window in multi-cycle transport. | BPredUnitv2 |
| checkpoint image | noun | The saved predictor state image of one checkpoint. | BPredUnitv2 |
| conditional checkpoint | noun | The checkpoint of one BB row for conditional history. | BPredUnitv2 |
| anchor row | noun | The BB row that anchors a squash. The full term is squash anchor. | BACv2 |
| covering row | noun | The BB row of the covering FT. | BACv2 |
| terminal selection | noun | The choice of the terminal for one FT. | BACv2 |
| training intake | noun | The BACv2 intake path for resolve training events. | BACv2 |
| flush pulse | noun | One cycle pulse that flushes a structure. | BACv2 |
| slot fold | noun | The fold of window slots into a counter index. | CPredv2 |
| branch key | noun | The key that names one branch in its window. | BACv2 |
| window image | noun | The history image form that one window lookup uses. | BPredUnitv2 |
| companion hold | noun | The entry that holds one companion resolve event. | BACv2 |
| subset law | noun | The rule that a resident set is a subset of the window set. | BTBv2 |
| provider order | noun | The priority order of target providers. | BPredUnitv2 |
| apply pass | noun | One pass that applies queued FTQ operations. | FTQ |
| request lane | noun | One ordered fetch request position in one cycle. Lane 0 is the older FT. | Fetch |
| pair entry | noun | One FTQ entry that holds one FT or two FTs in program order. | FTQ |
| wait state | noun | A Fetch state that waits for an external response. | Fetch |
| fault instruction | noun | The instruction that carries a fetch fault. | Fetch |
| parity default | noun | The source default value that parity requires. | Frontend |
| decoupled mode | noun | The mode where BACv2 runs ahead of Fetch. | Frontend |
| exit test | noun | The test that decides whether an FT exits its window. | BACv2 |
| bare bitmap | noun | Prohibited form. Frontend text qualifies bitmap as member, row, or saturation. | Frontend |

## ICache terms

These terms serve the ICache spec. Each home names the spec that
owns the mechanism.

| Term | Part of speech | Meaning | Home |
|---|---|---|---|
| cache line | noun | The unit of storage and validity in a cache. | ICache, L1DCache, PL2 |
| cache set | noun | The group of ways that one set index names. | ICache |
| cache way | noun | One line slot inside one cache set. | ICache |
| ICache line generation | noun | The version that distinguishes successive occupants of an instruction cache line slot. | ICache |
| trace start mask | noun | A per-window bitmap of hashed instruction offsets that may start resident traces. | ICache |
| tag | noun | The physical address part that one way compares. | ICache |
| miss entry | noun | The tracker entry of one outstanding line fetch. | ICache |
| waiter | noun | A request that awaits the result of a tracked acquisition. | ICache, PL2 |
| line fill | noun | The install of one fetched line into one way. | ICache |
| translation-wait buffer | noun | The buffer that parks one request for translation. | ICache |
| flush epoch | noun | The monotonic counter that dates one flush. | ICache |
| coalescing | noun | The join of equal-width requests on one miss entry. | ICache |
| synonym | noun | A second virtual name of one physical line. | ICache |
| victim way | noun | The way that replacement selects for one fill. | ICache |

## L1DCache terms

The cache set, cache way, tag, synonym, line fill and victim way terms also apply to L1DCache.

| Term | Part of speech | Meaning | Home |
|---|---|---|---|
| CacheCtrl | noun | The controller that routes cache commands and line departure notices. | L1DCache §1.13 |
| VA prologue | noun | The accepted virtual address and byte selection that start one load on a reserved lane. | L1DCache §1.1 |
| PA continuation | noun | The LSQ transfer of the translation outcome on the reserved lane after a VA prologue. | L1DCache §1.4 |
| demand | noun | One physical load for which the cache owes a load response. | L1DCache §1.6 |
| status slot | noun | A fixed cycle and lane for the result of one prologue. | L1DCache §1.3 |
| replica | noun | A copy of an array that provides an independent read port. | L1DCache §2.1 |
| RAM bank | noun | One independently enabled memory with one shared read or write port. | L1DCache §2.1 |
| sector | noun | The portion of one cache line in one data RAM row. | L1DCache §2.1, PL2 §2.1 |
| touch | noun | An update of the replacement tree for a specified way. | L1DCache §2.2 |
| staged fill | noun | A line that the cache has accepted from PL2 and has yet to publish. | L1DCache §2.3 |
| fingerprint | noun | The short hash of the virtual page number for a load. | L1DCache §2.9 |
| microtag | noun | A stored fingerprint that predicts the way of a line. | L1DCache §2.9 |
| Sbuffer | noun | The write-combining buffer that holds stores after absorption. | L1DCache §3.9 |
| drain write | noun | One masked transfer of Sbuffer bytes to PL2. | L1DCache §1.10 |
| snoop | noun | A physical coherence request from the interconnect. | PL2 §5.3, L1DCache §3.10 |
| departure | noun | The removal of a valid physical line from the cache. | L1DCache §3.7 |

## PL2 terms

| Term | Part of speech | Meaning | Home |
|---|---|---|---|
| PL2 cluster | noun | A group of PL2 banks with local request arbitration and response routing. | PL2 |
| PL2 bank | noun | A partition of the PL2 sets with its own tag and data RAMs. | PL2 |
| PL2 tag subbank | noun | An independently accessible RAM that holds the physical tags for a subset of the sets in one PL2 bank. | PL2 |
| PL2 fast load lane | noun | A direct request path from a load source to the speculative tag lookup in one PL2 cluster. | PL2 |
| PL2 service port | noun | A request path from the local scheduler to a PL2 cluster for queued reads or writes. | PL2 |
| speculative PL2 lookup | noun | A physical tag lookup for a load whose need for PL2 service is unresolved. | PL2 |
| speculative retry slot | noun | A lane entry for a speculative PL2 lookup that lost its first tag arbitration. | PL2 |
| PL2 resolution | noun | The keep or cancel decision for one speculative PL2 lookup. | PL2 |
| PL2 transaction entry | noun | A control record for one outstanding PL2 transaction, separate from its line data. | PL2 |
| PL2 data buffer | noun | An independently allocated slot for temporary line data and its byte mask. | PL2 |
| reserved way | noun | The PL2 set and way assigned to an outstanding line fill. | PL2 |
| critical-data bypass | noun | Delivery of requested bytes from a returning line to eligible waiters without allocation of the line in PL2 or L1. | PL2 |
| inclusive PL2 | noun | A private second-level cache that covers every resident L1 instruction and data line. | PL2 |
| L1 presence bit | noun | A conservative indication that one specified L1 cache may hold a copy of a PL2 line. | PL2 |
| back-invalidation | noun | A request from PL2 to remove a copy from an L1 cache before PL2 releases the line. | PL2 |
| PL2 snoop slot | noun | A control record for one inbound coherence request, independent of the ordinary PL2 transaction table. | PL2 |
| PL2 PTE update | noun | An atomic comparison and conditional replacement of a page table entry in PL2 on behalf of the MMU. | PL2 |
| prefetch destination | noun | The cache level and instruction or data target that a prefetcher selects for a line. | PL2 |
| PL2 way predictor | noun | A table that associates a physical address hash with a predicted PL2 way and a confidence value. | PL2 |
| PL2 uncached slot | noun | A record for one non-cacheable memory or device access and its outstanding CHI transfers. | PL2 |
| endpoint address range | noun | A physical address range that identifies one endpoint for CHI ordering. | PL2 |
| line key | noun | The aligned physical address and address space of a coherent line. | PL2 §0 |
| dirty generation | noun | The identity of the writes that a snapshot of a dirty line covers. | PL2 §3.3 |
| protected replay | noun | A retry with reserved resources for completion of an unsatisfied request. | PL2 §3.4 |
| order cut | noun | The boundary between the predecessor and successor operations of a fence. | PL2 §6.3 |
| return hint | noun | A prediction of the result edge for an identified load. | PL2 §4.2 |

| coalescing | noun | The join of a duplicate miss to one in-flight walk. | MMU |
| waiter | noun | One request that waits on one in-flight walk. | MMU |
| TLB bank | noun | One partition of a TLB array. One bank serves one request in one cycle. | MMU |
| bank contention | noun | The condition in which two requests name one TLB bank in one cycle. | MMU |
| identity answer | noun | A translation answer with the virtual address as the physical address. | MMU |
| superpage | noun | A leaf page larger than the base page. The sizes are 2M and 1G. | MMU |
| guest stage | noun | One stage of a two-stage translation. | MMU |
| two-stage | adjective | Describing a translation through both guest stages. | MMU |
| set-associative | adjective | Describing an array that one index selects and ways compare. | MMU |
| leaf check | noun | The permission check of a leaf against the access command. | MMU |
| command union | noun | The access classes of a walker request and each waiter together. | MMU |
| split release | noun | The per-requester release on a dirty shortage with no delegation. | MMU |
| invalidation barrier | noun | The per-thread external invalidation sequence with sync completion. | MMU |
| parked result | noun | One walker completion held until delivery space exists. | MMU |
| response credit | noun | One reserved response queue slot for one accepted request. | MMU |

## MMU terms

These terms serve the MMU spec. Each home names the spec that
owns the mechanism.

| Term | Part of speech | Meaning | Home |
|---|---|---|---|
| MMU | noun | The memory management unit. The unit owns translation on both sides. | MMU |
| instruction TLB | noun | The L1 translation array for fetch addresses. | MMU |
| data TLB | noun | The L1 translation array for load and store addresses. | MMU |
| L2 TLB | noun | The shared second-level translation array. The array holds leaf entries only. | MMU |
| TLB entry | noun | One cached translation with tags, permission, and page size. | MMU |
| leaf | noun | A page table entry that ends a walk with a translation. | MMU |
| pointer entry | noun | A walk cache entry that names the next page table. | MMU |
| walk cache | noun | The cache of pointer entries, one array for each stage and level. | MMU |
| page walk | noun | The table read sequence that resolves one miss. | MMU |
| walker | noun | One walk engine slot. One walker serves one miss at a time. | MMU |
| combined entry | noun | One entry for a two-stage translation, with both identity tags. | MMU |
| single-stage entry | noun | One entry for a one-stage translation, with no virtual-machine identity. | MMU |
| tag scope | noun | The set of requests whose tags match one entry. | MMU |
| last-page entry | noun | The per-lane record of the last answered leaf range. | MMU |
| allow bit | noun | One pre-decoded permission bit for one class and privilege. | MMU |
| fence generation | noun | The counter that dates one fence. Queued work carries the counter value. | MMU |
| epoch kill | noun | The removal of queued work from before a fence or invalidation. | MMU |
| miss queue | noun | The per-side queue of misses that wait for a walker. | MMU |
| duplicate miss | noun | A miss with the key of an in-flight walk. The miss joins that walk. | MMU |
| `UnalignQueue` | Block §0, §1; Parent §1.2b, §5; PSQ §0, §5; RAR §0; StoreUnit §0, §3.6, §5; TestbenchInjection §0; VectorLSQ §0 |
| `amo_rec` | StoreUnit §3.3 |
| `preCommitPtr` | Parent §5; PSQ §5; VSQ §5 |
| `EnsbufferWidth` | VSQ §5 |
| `uq`, `uq_pending`, `xhold` | StoreUnit §3.6; PSQ §2; Parent §3.4; TestbenchInjection §0 |
| `LoadQueueUncache` | Block §0 I11, §1 |
| `C_UNCACHE` | LRQ §0, §5 |
| `C_DR`, `C_BC`, `C_NK`, `C_WF`, `C_MF` | Block §1; LRQ §5 |
| `MSHR` | Block §1; LoadUnit §5 |
| `WPU` | Block §1; LoadUnit §5 |
| `bacResteer` | Frontend §5 |
| `branchPlaceholder` | Frontend §5 |
| `seqnum` | Frontend §5 |
| `ftq_branch_taken` | Frontend §5 |
| `DTLBProbe` | MMU §1, §6 |
