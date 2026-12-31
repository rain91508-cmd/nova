---
kind: verification
date: 2026-12-29
topic: icache-uvm-verification
queue-id: FE-1
blocks: [ICache]
supersedes: []
---

# Nova ICache block UVM verification

## Scope and method

Block-level UVM-style verification of `ICacheV2CL` against
`docs/spec/block/ICache_Block_Spec.md` (631 lines), following the
hw-dev `uvm-verify` method and the Ratchet `ratchet-uvm-verify`
framework, with `tests/l1d_uvm.rs` / `tests/pl2_uvm.rs` as
precedents. The spec is the contract: the testplan census below is
derived from the spec statement by statement, the reference model
is written from the spec independently of DUT internals, directed
scenarios run before constrained-random, and every divergence is a
finding with evidence on both sides. Nothing in this verification
is committed or pushed.

Configurations exercised, both constructed directly at the block:

- Single form: `LANES=1`, `NumBanks=1`, `TWBSize=4`,
  `ResponseDepth=36`, `NumSets=4`, `Assoc=2`, `CacheLineWidth=64`,
  `NumMissEntries=4`, `MaxWaiters=8`.
- Dual form: `LANES=2`, `NumBanks=4`, `TWBSize=8`,
  `ResponseDepth=40`, otherwise the same.
- Directed variants: `NumBanks=2` dual, and `Assoc=4` / `NumSets=8`
  single.

The composed core still defaults to the single form
(`MAX_FETCH_REQ_PER_CYCLE=1`); composed dual enable remains open
under FE-1 and is not claimed here.

## Environment

`tests/icache_uvm.rs` (34 tests) builds a Ratchet-verify
environment per scenario:

- Agents: ready/valid drivers for Fetch request lanes, memory
  response, ITLB response lane 0/1, and flush request, each behind
  a sequencer; stallable sinks for Fetch response, memory request,
  ITLB request lanes, flush ack, and the MMU fence (with busy
  delay).
- Monitors: tap monitors on every port feed analysis ports.
  Protocol illegal bins are sampled in the monitors: fault response
  with nonzero data, data response carrying fault fields, memory
  request not one whole aligned line, response for unknown or
  duplicate txn, response naming the reserved txn, ITLB request
  access type not execute, duplicate outstanding memory request
  for one miss entry.
- Scoreboards: tagged by `txn_id` for Fetch responses (data,
  fault, fault address, tails); in-order boards for memory
  requests (paddr, size, tid), ITLB requests (full context,
  field-for-field), flush acks, and fence requests.
- Reference model: resident ways per set with tree-PLRU victim and
  update from spec 4.6, hit touch, install with optional stored
  victim, resident-tag guard, invalidate all / by VA / by range
  with fault-page skipping. It shares no state or code with the
  DUT.
- Peer model: the translation/memory neighbour. Manual mode for
  directed timing (late, reversed, same-cycle, held replies);
  auto mode with exact/page translation map, permission and fault
  injection, deterministic per-line memory data, memory-error
  lines, configurable delay/reorder, and held txn set.
- Coverage: 48 operation bins, config and outcome coverpoints,
  config-by-outcome cross, outcome transitions, illegal bins.
  Closure is merged across ten scenario runs in
  `uvm_coverage_closure`.

The pinned ratchet-verify revision has no `Ctx::send_one`; the
environment uses the one-item sub-sequence workaround from the
L1D/PL2 environments, and reactive sequences for peer replies so
dual ITLB responses can land in one cycle.

## Testplan census

Every normative statement group in the spec, classified
`covered` (directed or random stimulus with a checking scoreboard
or assertion), `partial` (some leg neighbour-owned, internal,
timing-model-only, or divergent under a finding), or
`impl-absent` (mechanism not in this block, whether mandated
absence or neighbour-owned). 95 statement groups: 55 covered,
33 partial, 7 impl-absent (after the F1-F6 fixes below). The partial mass is mostly
neighbour-owned translation/walk/fence legs, literal derived-width
fields the Rust types do not carry, and FO4/path-budget statements
with no timing model; each row names its reason.

| ID | Normative statement group | Class | Test mapping |
|---|---|---|---|
| 0.1 | VIPT: VA set index, PA tag, translation every access in parallel | covered | core synonym/remap/perm; dual_hit |
| 0.2 | One window in one line; line-granular validity; dual bank halves with tag in each bank; response window | covered | core hit_lo/hi/narrow; dual_directed; flush both halves via dual flush_epoch |
| 0.3 | Every accepted request exactly one response named by txn_id; responses may be out of order | covered | resp monitor exactly-once illegal bins; reversed_translation; random_burst |
| 0.4 | Execute permission from fresh translation; no permission/ASID in tag; stale permission removed by fence | partial | perm_fresh_resident covered; tag contents and fence sweep are state/neighbour inspection, not block stimulus |
| 0.5 | No dirty lines, writeback, or eviction notice | impl-absent | mandated absence; interface census, no such port |
| 1.1 | Fetch is the only request source; translation and memory neighbours own their sides | partial | peer model stands in for neighbours; composed wiring not in block env |
| 1.2 | ICache owns lines/tags/replacement/miss entries/waiters/TWB/epoch | covered | directed scenarios + DUT state checks (TWB, bank-conflict counter) |
| 1.3 | No translation, walk, steering, or prediction ownership in ICache | impl-absent | mandated absence; peer model owns translation |
| 1.4 | Reserved cache_ctrl names only; maintenance is flush plus the `ic_inv` physical invalidation port (spec section 4.8b) | impl-absent | historical class; row text corrected 2026-12-31, `ic_inv` exists with directed and UVM evidence, reclassified partial in the audit record |
| 2.1 | Parameter defaults; dual form conditional on maxFetchReqPerCycle (banks/TWB/ring) | covered | CFG_SINGLE/CFG_DUAL checks; construction valid forms |
| 2.2 | CacheSize derived; pow2 refusals NumSets/Assoc/CacheLineWidth; NumMissEntries/MaxWaiters/TWBSize below 1 refused | covered | construction_refusals_and_valid_forms |
| 2.3 | Size fields are byte counts; derived widths; request size at most FT_SIZE | partial | protocol size asserts covered; Rust field types wider than derived widths, normalization masks |
| 2.4 | Index/block-offset/tag widths derived from geometry | partial | alt_geometry assoc4/sets8; literal width fields not present in Rust types |
| 2.5 | MissId/WaiterCount widths; ResponseDepth at least NumMissEntries*MaxWaiters+TWBSize, refused below | covered | construction ring refusal; ring sizing checks |
| 2.6 | Geometry IndexWidth+BlockOffsetWidth at most PageOffsetWidth refused above; no synonym detection | partial | geometry refusal + synonym hit covered; detection absence is mandated impl-absent |
| 2.7 | FT_SIZE at most CacheLineWidth refused above; no runtime window split | covered | construction refusal; protocol window asserts |
| 2.8 | NumBanks pow2, at most NumSets*CacheLineWidth/FT_SIZE; bank = window chunk mod NumBanks; dual bits [6:5]; line halves adjacent pair, duplicated tags, replacement once per set | covered | dual_directed bank conflict/merge; dual_banks2; banks=8 not exercised |
| 2.9 | Parameter caps (CacheLineWidth at most 64, Assoc at most 32, MaxWaiters at most 8, NumMissEntries pow2, NumBanks cap formula, widths fixed); construction refuses beyond a cap, accepts at cap | covered | config_parameter_caps_refuse_beyond_and_accept_at_caps |
| 3.1a | Lane 0 older; acceptance is a prefix; same-bank pair conflict older wins, younger unaccepted and retained | covered | dual_directed bank_conflict + re-presentation |
| 3.1b | VM context carried per request; actual privilege; MPRV not applicable | partial | context_latched full-context copy covered; privilege semantics neighbour-owned |
| 3.1c | Fetch request signal widths | partial | field-for-field board check; Rust types wider, normalization masks |
| 3.1d | Size pow2 and address aligned; violation is a protocol assertion, no HW check datapath | covered | protocol_size_not_pow2/zero/misaligned should_panic |
| 3.1e | All-ones txn_id reserved for flush; never accepted from Fetch, no translation/response | covered | core reserved_txn_refused; ready level represented by accepted-prefix count |
| 3.2a | Response lanes and fields | covered | per-lane caller fields after F6; f6_per_lane_resp_ready_partial_and_shared_fault_own_vaddr; dual monitors per lane |
| 3.2b | Fault 12 page / 1 access; guest fault and tails pass through; synthesized tails zero | covered | core translation_fault/guest_fault_tail/perm_fault; dual fault mix |
| 3.2c | Translation fault address passes through; synthesized fault carries request address; no fault fields on data response | covered | monitors + directed; shared-pair younger own-vaddr ruled and tested after F6 |
| 3.3a | Whole-line fetch at physical line address; response names the miss entry | covered | mem board + mem_req_shape illegal bin; mem_req_backpressure exactly-once |
| 3.3b | Memory signal widths; tid is the allocator | partial | board checks paddr/size/tid; Rust types wider |
| 3.3c | Memory response for invalid/free miss entry is a protocol violation | covered | spec_mem_resp_invalid_mshr_asserts green after F4 fix |
| 3.4a | One translation per accepted request; same-page same-context pair shares one; different-page pair two; up to maxFetchReqPerCycle per cycle | covered | shared_translation; dual_translation; diff-satp pair; single form one port |
| 3.4b | Page walk is single in the neighbour | impl-absent | neighbour mechanism; peer model only |
| 3.4c | Context copied to translation request; responses may be late and out of order | covered | context_latched; late_translation; reversed_translation |
| 3.4d | Translation signal/context widths | partial | full-context board equality; Rust types wider |
| 3.4e | Permission bits R/W/X = 0/1/2; ICache reads X only | covered | perm combos in core and dual shared perm fault |
| 3.4f | Translation identity is the pair txn_id; no miss-entry id on translation | covered | itlb board identity checks |
| 3.4g | Translation fault address is the translation request address | covered | single/shared-older pass through; shared younger own-vaddr per 3.2 after F6 |
| 3.4h | Exactly one response per translation; shared response serves both; live identity only; flush identity only in flush work | covered | protocol unknown/flush-identity asserts; protocol_duplicate_translation_resp_parked_asserts after F4 fix |
| 3.5a | Flush signals and context; fence form/scope fields | partial | flush behaviour covered; code carries Option<MMUFence> not literal fields (queue B13) |
| 3.5b | One flush waits in the port; ready falls while waiting | covered | flush_epoch serialization section |
| 4.1a | Accept cycle issues translation only; nominal next-cycle response; fault responds with no set read | partial | timing/no-mem covered; set-read absence is internal |
| 4.1b | Missing execute permission: access fault 1 with request address, no set read | covered | perm_fault on resident line |
| 4.1c | Fresh set/bank read and PA tag compare in response step; lanes resolve in own banks in parallel; same bank never resolves in one cycle, older first, younger parked | covered | parallel/resident covered; spec_dual_same_bank_resolution_must_serialize green after F1 fix |
| 4.1d | Hit extracts window, updates replacement, responds in the resolution cycle | covered | core/dual hit same-cycle-as-answer checks; replacement merge |
| 4.1e | Miss allocates with PA known; one allocation per cycle older first; younger different-line parks/retries; younger same-line coalesces | covered | dual_miss_park; parked_retry_alloc; dual_same_line_coalesce |
| 4.2a | Neighbour owns TLB/walk; contract only at this block | partial | peer model; neighbour implementation out of scope |
| 4.2b | PA/permission/fault in response; large-page native offset splice | partial | 4K splice covered by shared pair; large page neighbour-owned |
| 4.2c | Multi-hit is a violation with no priority; tid carries no AS state; context names the AS | partial | context copy covered; multi-hit neighbour-owned |
| 4.2d | Context latched at accept; later control changes do not move the walk; walk fault fills no TLB and faults Fetch | partial | latched retranslation covered; walk/TLB neighbour-owned |
| 4.3a | TWB slot per accepted request pinned by txn, records epoch, captures no cache state; resolution frees at the edge, no same-cycle reuse | partial | TWB capacity/epoch covered; slot-reuse edge timing internal |
| 4.3b | Translation arrival re-runs full fresh lookup; concurrent fill/evict stays correct; no revalidation | covered | late_translation; waiter retry hit; random_burst |
| 4.3c | Cannot allocate/coalesce: parked with held PA, retry fresh set, no new translation or permission recheck, never lost | covered | dual_miss_park; waiter_full_park; itlb count unchanged on retry |
| 4.3d | Epoch change voids held translation/permission; pre-epoch answer void on arrival; retranslate after flush idle and void response; new arrival re-looks-up | covered | epoch_void_retranslate; epoch_parked_translated after fix B1 |
| 4.3e | Parked priority: oldest parked before new responses; up to LANES resolutions, different banks; bounded wait | covered | spec_dual_same_bank_resolution_must_serialize + spec_parked_priority_must_not_starve green after F1 fix |
| 4.3f | Depth-1 skid per lane behind parked resolution; adds one cycle only; bounded wait on both paths | covered | skid single-form +1 cycle; aged-skid alternation bounds both waits (F1 fix) |
| 4.4a | One entry per physical line; coalescing key is line plus width; equal widths coalesce, narrower never joins wider | covered | coalesce_same_line; coalesce_width_separate |
| 4.4b | Two virtual names coalesce on one fill; each waiter gets its own VA window | covered | coalesce_synonym |
| 4.4c | One way per physical tag in a set; resident second miss does not allocate; no duplicate-tag detection | partial | fill_resident_guard + hit covered; detection absence mandated |
| 4.4d | Entry holds waiters/set/tag/epoch; mem fetch the cycle after allocation, waits for readiness, never dropped | covered | alloc+1 mem timing; mem_req_backpressure |
| 4.4e | Victim determined at allocation and stored; refill reads no tag/replacement state | partial | stored_victim behaviour covered; internal read absence not observable |
| 4.4f | Registered issue path budget adds one miss latency cycle | partial | latency class covered; FO4 budget has no timing model |
| 4.5a | Fill writes stored victim tag/data in both bank halves, valid, replacement update | covered | dual hi/lo hits after fill; replacement sequences |
| 4.5b | Fill guards: resident tag takes no second way; epoch must match; stored way does not move when replacement moves | covered | fill_resident_guard; epoch_stale_fill; stored_victim |
| 4.5c | Fill answers every waiter its own window and frees the entry; mem error access-faults every waiter, installs nothing | covered | coalesce windows; mem_error allocator+waiter, refetch misses |
| 4.5d | Stale-epoch fill installs nothing but answers pre-fence bytes and frees | covered | epoch_stale_fill |
| 4.5e | Ring holds ResponseDepth in generation order; fill answers precede same-cycle resolution answer; acceptance takes ring credit, owed never exceeds ResponseDepth, delivery returns credit | covered | ring_order_stall + fill-before-resolution + spec_ring_overflow_backpressure |
| 4.5f | Delivery up to LANES per cycle ring-head first; Fetch ready gates lanes; fresh queues behind ring; empty ring fresh sends in generation cycle | covered | ring_dual_delivery; per-lane ready partial acceptance after F6 |
| 4.6a | Tree PLRU, Assoc-1 bits, victim walk 0 left / 1 right | covered | replacement assoc2 sequence; alt_geometry assoc4 |
| 4.6b | Hit and fill update away from accessed way; same-set dual hits merge older then younger into one state | covered | replacement_merge eviction consequence |
| 4.7a | Form 0 invalidate all plus named fence; fence forms 0 none / 1 VM / 2 virtualized / 3 guest | partial | flush_all + fence ack covered; fence forms neighbour-executed, field form B13 |
| 4.7b | Fence scope, walk drain, TLB sweep; ack after fence completion | partial | ack waits fence covered; scope/drain/sweep neighbour-owned |
| 4.7c | Form 1 by VA via translation: set from VA, PA tag match, clear both halves; translation fault acks with no invalidation | covered | flush_va; flush_va_fault |
| 4.7d | Form 2 by VA range: each page translates, exactly intersecting lines, empty range no-op, fault page skipped | covered | flush_range; flush_range_fault_page; flush_empty_range |
| 4.7e | Forms 1/2 invalidate lines only and ignore fence fields | partial | form 1 fence-ignored covered; form 2 fence-ignored not separately driven |
| 4.7f | Form 3 is a protocol violation; fence form 3 guest is a separate namespace | partial | protocol_flush_form3_asserts covered; guest fence neighbour-owned |
| 4.7g | Zero root identity translation; flush shares translation ports and serializes Fetch; reserved identity | partial | serialization + reserved identity covered; identity translation peer-modelled |
| 4.7h | Epoch monotonic, increments at flush acceptance before invalidation; miss entry carries epoch; stale fill does not install; flush wins in-flight fill | covered | epoch_stale_fill; ack waits drain; refetch misses |
| 4.7i | Flush touches no miss entry or parked request directly; ack waits invalidation, fence, and miss-entry drain; post-flush fetch never coalesces onto a pre-flush entry | covered | flush_epoch stale/void/parked sections |
| 4.7j | Flush work starts the cycle after acceptance | partial | ack/fence timing covered; exact start cycle not asserted |
| 4.8a | Full miss entries, full TWB, and flush ownership deassert ready; bank conflict deasserts younger lane only; full waiter list alone deasserts no ready, coalescing request parks translated, stall deasserts ready while parked, retry after fill; Fetch holds and re-presents | covered | backpressure mshr/twb/waiter-full park + unrelated hit at full waiter list; flush/bank in flush_epoch/dual_directed |
| 4.8b | Backpressure names unaccepted requests only; accepted requests park and complete; reserved identity never accepted; exhausted ring credit deasserts ready, partial credit accepts older lane only | covered | accepted-park + spec_ring_overflow_backpressure |
| 4.9 | Reset invalidates tags in all banks, clears replacement, frees miss entries, empties park slots, clears flush state; neighbour resets TLB | partial | reset_clears_state block leg covered; neighbour TLB reset out of scope |
| 5.1 | Cycle 0 accept and translation issue; cycle 1 nominal translation response, tag compare, hit response; hit latency 1 | partial | same-cycle resolution covered; testbench send overhead prevents absolute accept+1 assertion |
| 5.2 | Miss adds memory latency, mem fetch one cycle after allocation; translation miss adds walk latency | partial | mem timing covered; walk latency neighbour-owned |
| 5.3 | Translation latency hides under hit path, not serial; flush adds a cycle before work | partial | late_translation covered; flush start cycle not asserted |
| 5.4 | Throughput up to LANES on different-bank hits and misses with capacity; bank conflict one acceptance; full capacity zero; translation miss blocks no other request | covered | dual_hit; dual_miss_park; backpressure; late_translation |
| 5.5 | Resolution throughput LANES, parked before new, skid one cycle, bounded wait, no starvation; response delivery matches | covered | throughput/skid covered; F1 probes green after scheduler conformance fix |
| 5.6 | Phase order: fill, accept/issue, translation response/lookup, parked retry, flush, mem issue, response send | partial | observable orderings covered; internal phases not directly probed |
| 5.7 | Each phase reads start-of-cycle state and writes next state; no same-cycle visibility | partial | directed same-cycle cases covered; not exhaustive |
| 5.8 | Exceptions: same-cycle translation response for just-accepted request; lookup skips same-cycle freed miss and parks; flush ack counts same-cycle free; response send carries same-cycle response | partial | freed-miss park after fix B2 and same-cycle send covered; just-accepted same-cycle response not driven |
| 5.9 | At the edge, flush invalidation applies after fill; flush wins a same-cycle fill | partial | stale-fill outcome covered; exact same-cycle edge not isolated |
| 5.10 | Order path budget; parked path is rare-case cost; common-case latency/throughput unchanged | impl-absent | no timing/FO4 model in block verification |
| 5.11 | Flows: hit, miss, late translation, fault, coalesce, flush | covered | core + flush_epoch directed flows |
| 6.1 | No dirty/writeback, permission-in-tag, ASID-in-tag, synonym or duplicate-tag detection, runtime window split | impl-absent | mandated absences; interface/state census |
| 6.2 | No guard beside ready or eviction notice; `ic_inv` snoop invalidation is the implemented maintenance port | impl-absent | historical class; row text corrected 2026-12-31, reclassified partial in the audit record on neighbour and mask legs |
| 6.3 | No accepted request or mem fetch dropped, no waiter answered twice, no stale fill install; protocol violations assert; no invented handling for unspecified input | covered | exactly-once monitors; F4 intake assertions (invalid mem resp, duplicate translation resp, duplicate outstanding txn) |

## Bugs fixed in this verification

Two small, clearly spec-versus-code fixes in
`src/cl/icache_v2.rs` (+33/-1 lines), each reproduced red before
the fix by a directed scenario that now passes:

- B1, parked translated entry lost across a flush. Spec 4.3
  (`ICache_Block_Spec.md:362`): an epoch change voids a held
  translation and the parked request retranslates; a parked
  request is never lost. The DUT collected parked entries only
  when `epoch == state_flush_epoch` and voided only on translation
  response arrival, so an entry that parked translated and then
  saw a flush stayed parked forever: request lost, TWB slot
  leaked. Reproduced in both forms (dual: younger different-line
  miss parks translated under miss-entry pressure, flush, drain;
  single: fifth miss parks translated, flush, drain). Fix: a scan
  in `up_step` adds stale-epoch translated TWB entries to the
  existing `twb_void` path, reusing void/retranslate; no new
  structure, bounded extra cycles only in the flush coincidence.
- B2, duplicate miss entry allocated against a same-cycle fill.
  Spec 4.3/4.4/5: one entry per physical line; a lookup that
  skips a same-cycle freed miss entry parks and retries against
  the installed line. The DUT skipped the freed entry in the
  coalescing match and then allocated a duplicate entry for the
  same line in the fill cycle (observed as a second memory fetch
  for the waiter-full ninth request instead of a retry hit). Fix:
  a same-line/same-width freed-entry match blocks allocation that
  cycle; the entry parks and hits next cycle. Memory-error and
  stale-epoch fills are unaffected (epoch/width match required),
  so post-error and post-flush refetch still allocate.

## Findings

Five `spec_*` tests in `tests/icache_uvm.rs` were the repro for
each finding. F1 was human-ruled 2026-12-30 (conform the
scheduler to spec), F2 was human-ruled 2026-12-30 (gate
acceptance on ring credit), F3 was human-ruled 2026-12-30
(narrow spec parameter ranges to implemented caps), and F4 was
human-ruled 2026-12-30 (assert all three silent inputs at
intake), F5 was human-ruled 2026-12-30 (amend spec to
park-and-retry), and F6 was human-ruled 2026-12-30 (per-lane
caller array for SV-ready form, own-vaddr fault); all six are
fixed below.

- F1, resolution scheduler priority and same-bank serialization:
  FIXED, human-ruled conform-to-spec 2026-12-30. Spec 4.1/4.3/5:
  same-bank requests never resolve in one cycle, older first,
  younger parked; oldest parked resolves before new translation
  responses; bounded wait, no starvation. The DUT admitted two
  new translation responses without a bank check between them
  and let a parked miss lose to a stream of new same-bank miss
  responses. Fix: unified resolution selection in
  `src/cl/icache_v2.rs` — up to LANES resolutions in distinct
  banks, priority aged skid (waited behind parked; never behind
  a second parked resolution), oldest parked, unaged skid, new
  responses; bank-conflict younger parks translated, slot-full
  new response skids with an aged bit so parked and skid paths
  alternate with bounded wait; fault/permission/void responses
  read no bank and consume no slot. Different-bank dual
  resolution and single-form hit latency unchanged. Both F1
  probes green; no spec change.
- F2, response ring overflow under Fetch backpressure: FIXED,
  human-ruled ring-credit acceptance 2026-12-30. Spec 0/4.5: no
  accepted request is lost; the ring holds `ResponseDepth`
  responses and Fetch ready gates delivery. Acceptance was gated
  by TWB/miss-entry/waiter/flush state but not by ring space, so
  a stalled Fetch sink with a hit stream overflowed the ring.
  Fix: acceptance (ready level and accepted prefix, prefix rule
  preserved) is gated on free ring credit, where owed responses
  are derived from the structures themselves — ring occupancy
  plus valid TWB entries plus miss-entry waiters — so each owed
  response counts exactly once across hit, fault, fill-waiter,
  and epoch-void/retranslate paths, and delivery to Fetch
  returns credit. No separate counter. Spec 4.5/4.8 now state
  the credit rule. Common case unchanged: ring 36/40 against a
  Fetch ledger of 8 per thread. Probe green.
- F3, parameter range refused beyond parity: FIXED,
  human-ruled narrow-to-implemented-caps 2026-12-30. Spec 2
  permitted e.g. `CacheLineWidth=128` at `NumSets=1` and
  `MaxWaiters=16` under the stated constraints, while
  construction refused `LINE_BYTES` outside `[FT_SIZE, 64]`
  (data is fixed `Bits<512>`) and `MAX_WAITERS > 8`
  (`MAX_WAITERS_CAP`). A census of every section 2 parameter
  against construction refusals and fixed datapath widths
  narrowed each range that permitted an unbuildable value to
  its implemented cap, with construction refusal stated
  fail-loud: `CacheLineWidth` at most 64 (with the window
  constraint, `[FT_SIZE, 64]`); `MaxWaiters` at most 8;
  `Assoc` at most 32 (tree-PLRU state is one `u32`, so a
  wider tree silently wraps; construction now refuses above
  32); `NumMissEntries` a power of two (construction already
  refused another value for `MissIdWidth`, spec did not state
  it); `NumBanks` at most
  `NumSets * CacheLineWidth / FT_SIZE` (the old
  `2 * NumSets` cap permitted unbuildable bank counts at
  `CacheLineWidth = FT_SIZE`; the formula equals
  `2 * NumSets` at the 64-byte default); widths fixed
  (`PageOffsetWidth` 12, `AddrWidth` 64, `FaultWidth` 16,
  `TxnIdWidth` 16, none a configuration input). No datapath
  widening and no range narrowed below the implemented form:
  `NumSets` (geometry constraint), `TWBSize`, and
  `ResponseDepth` (formula floor) keep their ranges, and the
  shared parameters keep their home ranges (`FT_SIZE`,
  `ThreadIdWidth`, `maxFetchReqPerCycle` in {1, 2}). Fetch and
  Frontend restatements reference the ICache section 2 home
  and needed no edit. The red probe became
  `config_parameter_caps_refuse_beyond_and_accept_at_caps`:
  refusal beyond each cap, acceptance at each cap.
- F4, silent protocol inputs: FIXED, human-ruled assert-at-intake
  2026-12-30. Spec 3.3/3.4/6: protocol violations assert; no
  invented handling for unspecified input. Three silent inputs now
  assert. (1) A memory response naming an invalid/free miss
  entry. The spurious-path check: a stale-epoch entry is still
  valid (flush never frees a miss entry; the ack waits for drain)
  and its fill answers waiters without installing, so epoch
  staleness never trips the assertion; reset frees every entry
  and the composed neighbour/bridge queues reset with it, so a
  post-reset response naming a free entry is never a legitimate
  late arrival. (2) A duplicate translation response: a new
  response is asserted against the skid-held response, the other
  lane's same-cycle response, and entry state (only awaiting,
  not-yet-translated entries may be answered, at any epoch, so a
  pre-epoch answer still voids on arrival and the retranslation
  answer lands after re-issue; a parked translated entry, a
  voided entry awaiting re-issue, an unissued younger lane, and
  a response naming a shared younger lane all assert). The skid
  class is the one response reprocessed, never a duplicate.
  (3) A duplicate outstanding Fetch txn across cycles: intake
  asserts an accepted-prefix lane whose txn stands in the pending
  slot, TWB, skid, a miss-entry waiter list, or the response
  ring. A refused younger lane is not asserted until
  re-presented inside the accepted prefix. Fetch retains the
  ledger slot until the response arrives and txn_id is globally
  unique (Fetch spec 4.2; composed uniqueness remains queue
  B17, this block assertion complements it), and the composed
  response path queues through the bridge, so legitimate reuse
  always follows the commit that removes the txn. Probes:
  `spec_mem_resp_invalid_mshr_asserts`,
  `protocol_duplicate_translation_resp_parked_asserts`, and
  duplicate-txn probes for TWB, waiter, and ring residence.
- F5, waiter-full ready is reactive: FIXED, human-ruled
  amend-spec 2026-12-30. Spec 4.8 said a full waiter list
  deasserts ready; the DUT stall flag rises only after a request
  has tried to coalesce onto the full list and parked. Proactive
  deassertion cannot know pre-translation whether an incoming
  request coalesces onto that entry, so it would block unrelated
  hits. Spec 4.8 now states the implemented semantics: a full
  waiter list alone deasserts no ready level and an unrelated
  request proceeds; a request that coalesces onto a full waiter
  list parks translated and is not lost; the stall deasserts the
  request ready levels while the request parks; the parked
  request retries after the fill, hits the installed line after
  a successful fill, and allocates a new miss entry after an
  error fill. The backpressure scenario now also asserts ready
  stays up and an unrelated hit completes at a full waiter list,
  before the ninth same-line request parks and ready falls.
  Census 4.8a partial to covered.
- F6, interface-form divergences: FIXED, human-ruled
  per-lane caller array plus own-vaddr fault 2026-12-30.
  Ratchet chat confirmed sequential multi-call on one caller is
  legal CL with per-call ready, but SV ports stand per call
  site, so the loop form does not emit a two-wide port. Fix:
  `icache_to_fetch2` caller field beside lane 0 (additive
  `itlb_req2` pattern; unbound and never checked or called at
  LANES=1, exactly one response port in the single form),
  distinct call site per lane, lane 1 sends only after lane 0
  sends in the same cycle, so lane-1 backpressure gives
  partial acceptance with ring order kept and F2 credit
  accounting unchanged. Fetch gains `icache_resp2` (ready only
  at LANES=2, same pending batch after lane 0); the frontend
  bridge and O3 bridge carry the second lane end to end, gated
  on the dual-request form, and a bridge lane now forwards
  only when Fetch accepts it instead of consuming then
  dropping. Spec 3.2 states per-lane ready and the shared-pair
  younger fault address as its own request address; 3.4
  cross-references it. Directed test
  `f6_per_lane_resp_ready_partial_and_shared_fault_own_vaddr`
  covers lane-1 stall partial acceptance, order after ready,
  and shared fault own-vaddr; UVM monitors tap both lanes.
  Census 3.2a/3.2c/3.4g/4.5f partial to covered. Flush fence
  form/scope fields remain the queued B13 gap (code carries
  `Option<MMUFence>`), untouched.

## Coverage closure

Merged across core single, core dual, dual directed, flush single,
flush dual, backpressure single, backpressure dual, replacement,
random sequential single seed 1, and random burst dual seed 1
(`uvm_coverage_closure`):

- Operation bins: 48/48.
- Config coverpoint: 2/2 (single, dual).
- Outcome coverpoint: 5/5 (hit, miss, coalesce, fault, parked).
- Config-by-outcome cross: 10/10.
- Outcome transitions: 22/22 reachable bins. Three transitions
  are waived as unreachable under ring generation order, with the
  reason recorded in the environment: `hit->coalesce`,
  `hit->parked`, `fault->coalesce` cannot be adjacent in response
  order because a coalesce/parked response is always preceded in
  generation order by its allocator or fill response.
- Illegal bins: 7 defined, 0 sampled in passing runs.

## Regression evidence

Targeted runs only, in an isolated worktree at `afb1ab6` plus the
files below. HEAD alone does not compile: `src/tb/bare_metal_tb.rs`
binds `async_fault_record`, which exists only in concurrent
uncommitted neighbour work in the shared tree. The worktree
carried a four-line stub caller for that field, used for test
evidence only and not part of the deliverable; the shared tree was
not touched for it.

- Baseline before fixes, existing directed tests:
  `icache_v2` 20, `fe1_slice1` 9, `fe1_slice2` 13,
  `fe1_slice3` 9; all passed.
- `tests/icache_uvm.rs` before the F1 fix: 30 tests, 25 passed,
  5 failed, exactly the red probes F1 (two tests), F2, F3, F4.
- After the F1 fix: 30 tests, 27 passed, 3 failed, exactly the
  F2/F3/F4 red probes. No other failure, no ignored tests, no
  warnings.
- After the F2 fix: 30 tests, 28 passed, 2 failed, exactly the
  F3/F4 red probes.
- After the F3 fix: 30 tests, 29 passed, 1 failed, exactly the
  F4 red probe. Run in the shared tree, which compiled with
  concurrent work present; no stub needed for this run.
- After the F4 fix: 34 tests (the F4 probe plus four new
  duplicate-input probes), 34 passed, 0 failed, no ignored
  tests, no warnings. Run in the shared tree with concurrent
  work present; no stub needed.
- After the F6 fix: 35 tests (34 plus the F6 per-lane probe),
  35 passed, 0 failed, no warnings, shared tree.
- Existing directed tests after the B1/B2 and F1-F6 fixes:
  icache_v2 20, fe1_slice1 9, fe1_slice2 13, fe1_slice3 9,
  fetch 13, frontend 1, frontend_l2 2, all passed.
- Random: sequential seeds 1..=8 per configuration, 60 operations
  each (fetch/flush-all/flush-VA/flush-range/remap/permission and
  memory-error toggles, page remaps, two satp contexts);
  burst seeds 1..=4 per configuration, 6 batches of 8 requests
  with delayed/reordered peer replies and stalled response sink
  on odd batches. Data/fault scoreboard exact in both; burst
  memory-request board relaxed for concurrent allocation order,
  with a strict post-burst flush and refetch.

## Files

- `tests/icache_uvm.rs`: new UVM environment, directed and
  constrained-random scenarios, construction/protocol/reset
  tests, five `spec_*` finding probes (all green after the
  F1-F4 fixes), and four F4 duplicate-input probes.
- `src/cl/icache_v2.rs`: B1 parked-translated epoch void scan, B2
  freed-miss duplicate-allocation block, the F1 resolution
  scheduler conformance rework, the F2 ring-credit
  acceptance gate, the F3 construction cap refusals
  (`Assoc` at most 32, `NumBanks` cap formula, named
  `MaxWaiters` refusal), and the F4 intake protocol assertions
  (invalid/free miss-entry memory response, duplicate
  translation response, duplicate outstanding Fetch txn).
- `docs/spec/block/ICache_Block_Spec.md`: F2 ring-credit
  sentences in 4.5/4.8; F3 parameter caps and fixed widths
  in section 2; F5 waiter-full park-and-retry in 4.8; F6
  per-lane ready and shared fault own-vaddr in 3.2/3.4.
- F6 code: `src/cl/icache_v2.rs` lane-1 response caller,
  `src/cl/fetch.rs` `icache_resp2`, `src/cl/frontend.rs` and
  `src/cl/o3_cpu.rs` second-lane bridge path and binds;
  lane-1 binds in `tests/fe1_slice2.rs`, `tests/fe1_slice3.rs`,
  `tests/icache_v2.rs`.
- This record.

No queue line was edited: there is no dedicated
ICache-verification queue item (FE-1 carries the remaining dual
work), and concurrent queue/INDEX edits in the shared tree were
preserved. Gates were run in the isolated worktree; see the
landing report for the result and for INDEX handling.

## Remains

- B13 fence form/scope fields (queued; F6 closed).
- Composed dual enable under FE-1; neighbour-owned legs (walk,
  fence drain/sweep, large-page splice, TLB reset) verified only
  through the peer model here.

## Section 4.8a and 4.8b row definitions (2026-12-31)

The D and T census labels in the audit record had no
written row table. This section defines them by spec
paragraph order. Rows D1, D3, and D4 are added
2026-12-31 with the Fetch-leg batch in the audit record;
their class at definition was partial. Anchors: T4 check miss with no
allocation is covered. T5 is mask-set window and
granule. T7 is the mask read path and exclusion.

| Row | Statement group | Class at definition |
|---|---|---|
| D1 | Acceptance is the oldest feasible prefix; distinct `txn_id` values; both lanes belong to the granted thread; no page or context relation gates acceptance | partial |
| D3 | A refused lane stays with Fetch; Fetch retains and re-presents it; a Fetch cancellation cannot release an accepted transaction | partial |
| D4 | Two lanes that name one bank conflict and acceptance takes the older lane only; the refused younger request can pair with the next request at re-presentation | partial |
| D8 | Retries and new work share translation ports with bounded wait; parked retry priority | partial |
| T1 | Generation and mask parameters; reference fields; one generation across banks; separate mask per window | partial |
| T2 | Tag verification against current translation; no permission from a reference; capture validity bit | partial |
| T3 | Check-only ordinary translation, permission, and bank rules; fault fields; hit returns reference and mask | partial |
| T6 | Mask OR merge; victim never clears a shared bit; mask-set wait or failure cancels installation | partial |
| T8 | Source reference recheck before publication and transfer; replacement, flush, and invalidation revoke before use | partial |
| T9 | Occupant change clears masks and advances generation; generation reuse prevention and wrap drain; synchronization cancels transient work | partial |
| T10 | Physical invalidation blocks new copies, revokes aliases and pending fills, and marks stalled responses unusable | partial |
| T11 | Invalidation ack after no older copy can become usable; concurrent install or transfer loses; no epoch reliance | partial |

Remaining legs are named in the audit record batch
section. Several legs cannot close in the block
environment: non-default mask width is code form, the
bridge alias and transfer legs are neighbour evidence,
concurrent mask-set has one composed producer, and
per-fanout revocation delivery is unobservable with one
shared sink. Those legs need neighbour or composed
evidence, a form change, or a permanent-exclusion
ruling. The verification-depth label alone understates
that split.
