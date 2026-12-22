# Project Dictionary — LSQv2 STE100 spec set

This dictionary registers the coined terms of the STE100 twin set. Each entry gives one term, one part of speech, and one meaning. Twin prose uses each term with exactly that meaning. Identifiers in backticks (field names, port names, parameters) are notation, not dictionary terms.

Seed: the MergeBuffer pilot's terms. All batches merged 2026-12-05: the dictionary is complete for the 16-file set. Later twins add their terms here.

| Term | Part of speech | Meaning |
|---|---|---|
| absorb | verb | For a store responder to accept a drained data beat into its store buffer, which completes the beat at the absorption edge. |
| admission | noun | The all-or-nothing dispatch reservation of every structure a load uop needs, taken as one decision. |
| admission conjunction | noun | The full set of conditions a dispatch request must meet in one evaluation to take its entries and credits |
| age key | noun | The extended monotone form of a ring index, used for wrap-aware ordering tests. |
| allocation generation | noun | One slot's allocation count, held in the slot's `alloc_gen` counter, that identifies the slot's current allocation for a delayed match. |
| annul | verb | To kill an in-flight pass in place at a TLBI mark, so the pass issues nothing further and its stage latches die. |
| annulment | noun | The in-place kill of an in-flight pass at a TLBI mark, including its revoke and its tenancy release. |
| arbiter | noun | A block part that selects one presenter or head from several in one cycle under a stated priority |
| arrival | noun | The event of one cflow return beat or one cflow return fault reaching the MergeBuffer. |
| arrival edge | noun | The single evaluation pass that processes all arrivals for one slot in one cycle, after the same-cycle merge. |
| bank | noun | The selection partition of the LRQ entries by `lrq_idx mod LoadPorts`. Each bank selects independently and fires into its own LoadUnit instance. |
| bank conflict | noun | The condition in which two flows of one uop in one cycle target one D-Cache bank. The uop’s formation splits on a bank conflict. |
| barrier clause | noun | The barrier conjunct of the I18 forwarding condition (Block §0). |
| beat | noun | One data transfer at the bank width, completed in one cycle. |
| birth edge | noun | The `generation_alloc` edge at which a cflow's LRQ entry is allocated, in the cycle of the cflow's generation. |
| bitmap | noun | The per-element valid record of a slot, one bit for each element of the uop's chunk. |
| born-released | adjective | Describing a new entry whose initial `released` value the release fold sets at its allocation. |
| bypass | noun | The per-block configuration's direct firing of a Parent-routed call at the callee edge by a testbench driver, in place of the composed Parent's delivery. |
| byte-key set | noun | The set of per-byte keys a beat carries, one key for each byte, each key naming one destination element byte. |
| cancel return | noun | The credit quantity a cancelled uop gives back to the PSQ pool at its entry's free edge |
| cancel-marked hole | noun | An entry whose `allocated` bit a cancel mark cleared and whose physical free has not yet landed. The entry sits in the window until its echo hold clears. |
| candidate set | noun | The set of live entries that a frontier or a walk still considers for its advance, before any of them settles out. |
| carve | noun | The enq_alloc allocation write that writes or clears every per-occupancy field of a new entry at the admission edge. |
| census | verb | To count by construction: the bounded instances enumerate the cycle's items, so their count is the item count. |
| cflow | noun | One portion of one vector memory uop, sized to one line, that the pipeline handles as one unit from its entry to its completion. |
| cflow return beat | noun | The CalleeIfcCL call that delivers one cflow's data to the MergeBuffer. |
| cflow return fault | noun | The CalleeIfcCL call that reports one cflow's fault to the MergeBuffer. |
| cflow-resident | adjective | Of a store uop: every cflow of the uop is allocated in the PSQ. One of the two retire-gate facts. |
| chain | noun | The sequence of one uop's PSQ entries, linked from the VSQ entry's `link_head` through each entry's `link_next`. |
| chunk | noun | One uop's contiguous portion of a field, VLEN/SEW elements wide. |
| class-pending bit | noun | A sticky bit that records that one violation class has a presentation waiting for the shared signal |
| coalesce | verb | To group a vector uop's active flows by line into cflows at the coalesce stage. |
| coalescing | noun | The merging of the flows that touch one line into one cflow. |
| commit | verb | To make one instruction's effects architectural at the ROB head, in program order. |
| commit gate | noun | The rule that holds a thread's whole commit stream behind a published pointer value |
| commit pointer | noun | The published pointer that names the youngest entry with all older entries' cflows allocated to the PSQ |
| commit-gated | adjective | Held until the instruction commits: an entry or a read that the LRQ releases only after the commit walk retires the instruction. |
| completion mark | noun | The VLQ uop completion edge that frees the uop's VLQ entry. |
| completion record | noun | The record a clean completion enqueues at its slot's release, carrying the full completion payload to the fire. |
| condemn | verb | To mark an outstanding translate request so that its result drops on landing and does not clear the entry's stale mark. |
| covered retry | noun | A same-class violation retry whose anchor is at or behind an older pending anchor |
| credit | noun | One unit of the PSQ admission balance that a store uop reserves at dispatch. |
| credit-blocked | adjective | Held only because the shared credit balance is below the entry's pre-decoded need |
| data-only park | noun | A PSQ entry that holds store data and nothing else, allocated before the uop’s STA lands. |
| deferred candidate | noun | A thread's oldest violating load whose nuke lost the cross-thread merge and waits in the thread's deferred register for its next merge turn. |
| delivery target | noun | A numbered fan-out row that names where a mark lands, with no sequence meaning |
| dequeue scan | noun | The per-cycle scan that walks from the dequeue pointer and frees the maximal passable prefix of entries. |
| dispatch latch | noun | The per-thread held entry that carries an instruction's fault record index across its dispatch spread. |
| dispatch spread | noun | The sequence of accepts that dispatches all uops of one instruction. |
| do-not-care | adjective | Carrying no required value: a reader must not depend on the value. |
| drain | verb | To empty a structure by removing its items at a bounded rate in a stated order. |
| drain frontier | noun | The published prefix pointer for the oldest entry whose cflows have not all drained and freed |
| driver | noun | One named testbench surface that drives one frozen port or one boundary input; an injector, a stub, and a responder each expose their actions as drivers. |
| early pair | noun | A uop's early completion signal and the one real completion that must settle it. |
| early-fired record | noun | The persistent record, per cflow on the scalar path and per uop on the vector path, that an early completion has fired and its compensating real is still owed. |
| echo | noun | A response to an earlier request, tracked from the request until the response is matched or dropped. |
| echo hold | noun | The hold on an entry's free until every echo issued under the entry's uop has landed and been matched or dropped. |
| exec context | noun | The slot's mask and saved destination value, latched together by one call behind one flag. |
| fan-out | noun | The broadcast of one squash signal to every subscribing block. |
| fate edge | noun | The s3 `enqueue` edge at which a pass ends: a complete fate frees the entry and a replay fate reuses the entry. |
| fault record | noun | The per-instruction record that holds the first active element, the truncation point, and the context-arrival bits. |
| fault-only-first | adjective | Describing a load that commits the elements before its first faulting element and truncates there, instead of trapping for the whole instruction. |
| field | noun | One register-sized portion of a segment load's destination, served by its own sibling uops. |
| fire | verb | To emit a call or a signal in one pass. |
| fire site | noun | One of the two sites that present store cflows for the RAW check: the STA s1 site or the deferred-fire site. |
| first-arrival initialisation | noun | The write, made by a slot's first arrival, that fills every remaining element from the policy value. |
| flow | noun | One element-sized unit of a uop before cflow formation. The flow count of a uop is its `nsLsElem`. A store uop in unit-stride mode reserves a cflow bound instead. |
| free edge | noun | The edge at which one uop's IQ entry residence ends and its tracking entry drops. |
| frontier | noun | The prefix pointer of one queue: every entry below the pointer satisfies the frontier's condition, and no entry at or above the pointer does. |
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
| knob | noun | A test-only control on an injector, stub, or responder that selects an emitted value, a placement, or a watermark without adding a port or a functional path. |
| latch | verb | To record a value in state at an edge, where it stays until a stated clear. |
| link head | noun | The first entry of one store uop’s PSQ link list. The drain cursor enters the list at the link head. |
| liveness gate | noun | The asserted live-window bound that keeps ring-id comparisons exact. No width change removes the gate. |
| mark pass | noun | The one cycle in which the parent writes a squash mark to every child |
| masked-off element | noun | An element the mask excludes: it forms no cflow and takes the mask policy value at initialisation. |
| miss-born | adjective | Describing a storeList record that is inserted on an SSIT miss and carries no SSID. |
| NACK | verb | To refuse a presented request as a whole, so the requester retries the complete request. |
| nuke | noun | The invalidation of one load and the forced re-execution of that load, fired when an ordering hazard against the load is detected. |
| offer | verb | To present one write to the write port in a pass. |
| oracle | noun | The expected values a test asserts against, written by hand for the test and never derived from the model under test. |
| over-reserve | noun | Reservation credits taken beyond the free list's current depth, bounded by the over-reserve counter's threshold. |
| owner filter | noun | A callee test that selects the shared-instance entries of one thread by the entry's tid field |
| owner match | noun | The test that an LFST slot's owner tid equals the caller's tid, applied at the dependence match and at each clear site. |
| park | verb | To hold an entry or a pass in place, not advancing, while a condition it waits on is unmet. |
| park-reuse | noun | The consumption of a data-only park entry in place as one of the uop’s own cflow entries at its STA. |
| parked | adjective | Held in place in the park state. |
| participating element | noun | An element inside the vector-length window, mask-active, and inside the uop's own element range. |
| participation set | noun | The set of a uop's elements that participate and so form cflows. |
| pass | noun | One evaluation of a block's update logic in one cycle. |
| pending table | noun | The parent-owned dispatch-latched record table that carries ordering marks per in-flight load uop |
| pending-completion queue | noun | The queue of completion records whose slots have released and whose fires wait for arbitration. |
| pending-free set | noun | The set of entry ids that a `free` call has accepted and that the drain has not yet returned to the allocatable window. |
| placeholder | noun | A queue entry that occupies a program-order position for an instruction with no memory access of its own, such as a fence or an acquire-load anchor. |
| policy value | noun | The value an undisturbed element takes: all-ones, or the saved destination value, per the tail and mask policies. |
| promotion | noun | The NSQ edge that takes credits for a parked head and makes the uop issuable |
| promotion head | noun | The oldest parked entry of one owner, as the promotion candidate |
| raw-check-complete | adjective | Of a store uop: the uop’s RAW check has settled. One of the two retire-gate facts. |
| publication table | noun | The parent's per-thread table of frontiers and status values that consumers read through the mesh |
| re-issue | noun | A second issue of a cflow or of a completion, for an item already issued once. |
| re-translation | noun | A translate re-issue from a stale entry's stored VA after a TLBI mark, admitted by the stale selection class. |
| read mesh | noun | The set of cross-child combinational reads that the parent routes between children |
| release fold | noun | The computation of a new entry's initial `released` value from the current cycle's pending release and the previous cycle's release. |
| renamed destination | noun | The physical destination register a uop writes, as named at rename. |
| replay search | noun | The PSQ-owned search, triggered at a failed allocation or park edge, that walks the PSQ chain youngest-first and returns a replay victim or an empty result. |
| replay-free | noun | The free of a replay search's victim uop, whose entries return to the free list and whose credit residual is paid in the search's own pass. |
| reservation | noun | A recorded claim that holds a resource for one owner until its release condition is met. |
| reservation echo | noun | The `entry_id` that an allocation call returns at accept, which the requester validates. |
| reservation pointer | noun | The published pointer behind which no younger VSQ entry may schedule in the IQ |
| residence | noun | The lifetime of one entry in its queue, from the entry's allocation to the entry's free. |
| responder | noun | A testbench surface that answers a DUT request channel, records what it received, and holds the counters and samplers that tests assert against. |
| restore | noun | The completion-time write that puts the policy value back over elements at or after a truncation point. |
| retire | verb | To advance one entry out of the queue at the ROB head after its instruction commits: an event distinct from the entry's free. |
| retire walk | noun | The commit-side scan that retires entries at the ROB head in program order |
| retire watermark | noun | The highest load position that the ROB retire stream has reached, recorded by `pop_by_retire_pos` and used as an assert oracle. |
| reverse bank map | noun | The mapping from a byte's line and bank address to its destination element byte. |
| running balance | noun | The credit figure that each admitted request in one evaluation decrements for the next request |
| same-pass bypass | noun | The P0 match of a store against the same pass's pending `register` payload, which closes the CAM write-latency window for a same-cycle registration. |
| sampler | noun | A testbench read that records the value of a named frontier or counter at a scripted cycle, for later assertion. |
| scoreboard | noun | The structure that tracks destination-register readiness per uop destination. |
| segment kind | noun | One of the three segment addressing forms: `SEGMENT`, `SEGMENT_STRIDED`, or `SEGMENT_INDEXED`. |
| settle pulse | noun | The per-channel pulse the RAW checker emits 3 cycles after a presentation, signalling the check completed, violation or none. |
| settled | adjective | Having reached the final outcome of a check, with the outcome recorded and not changeable by a later event in that check. |
| settled escape | noun | The escape of a forward-data or address wait when the waited store’s data or address is settled (LRQ §3.8). |
| sibling uop | noun | One of the uops of one instruction, which share one instruction identity and one fault record. |
| skip term | noun | The frontier rule that a marked entry never holds a frontier and the walk advances over the mark |
| slice | noun | One 8-byte portion of a whole-chunk uop, carried by its own cflow. |
| slot | noun | The MergeBuffer's per-uop state entry, one for each in-flight vector load uop. |
| soft partition | noun | One table shared across threads with no rows reserved per thread: the thread is folded into the index or carried as an owner field, so one active thread can use the whole table. |
| squash | verb | To cancel an instruction range and everything younger than it. |
| squash mark | noun | The per-slot logical-death indication a squash sets in one pass, before the physical free. |
| squash-breaker | noun | The LRQ-full escape that fires one squash when the array is full and no resident entry can make progress. |
| stale arrival | noun | An arrival for a slot's earlier occupant, identified by a mismatched entry identity. |
| strict | adjective | Describing a load that waits for all older stores' addresses, not only a predicted producer. |
| stub | noun | A testbench surface that emits synthetic instructions or uops in place of an absent producer, conforming to the frozen payload that the real producer will carry. |
| suffix truncate | noun | A drop of all entries of one owner from a range start to the end of the queue |
| tail element | noun | An element at or after the vector length. |
| tail policy | noun | The rule that selects the policy value for tail elements: agnostic (ones) or undisturbed (saved value). |
| test probe | noun | A test-only read of DUT state with no functional reach: it observes a value and never drives or mutates the state it reads. |
| tracking entry | noun | The per-uop latched record of the iq idx, `rob_idx`, and `tid` that the free edges and the squash drop use. |
| trap grant | noun | The PSQ §3.5 guard’s grant of a fault edge to a trap-stepping head entry whose outcome is settled. |
| translation generation | noun | One entry's translation round, advanced when a mark forces the entry to translate again, so that a response is matched to the translation round that issued its request. |
| truncating uop | noun | The sibling uop whose fault sets an instruction's truncation point. |
| untracked | adjective | Describing a store with no LFST presence: a miss-born store, or a vector store under a closed VEC_LFST_ENABLE gate. A scalar store always has a record. |
| uop | noun | One dispatched portion of one instruction, with its own slot and its own completion. |
| vacuous completion | noun | A completion whose participating set is empty, so its condition holds with no arrival. |
| verdict | noun | The SC resolution outcome: the three-term reservation test for a cacheable SC, or the monitor's `exok` for an NC SC. |
| visibility condition | noun | The RAW registration release test: `is_not_before(visibility_frontier, sq_snap)` (PSQ §3.8). |
| wait-behind | noun | The rule that a parked head parks every later arrival of its own thread behind the head |
| watermark | noun | A scripted fill level of a queue or credit pool, staged through emitted work, at which a test observes admission or drain behaviour. |
| willRevoke mask | noun | The same-cycle P0 exclusion of entries that this cycle's `revoke` call names, whose registrations are thereby declared void. |
| wrap-aware | adjective | Comparing extended indices so the order stays correct across ring wraps. |
| zero-participation | adjective | Describing a uop whose participation set is empty. |
