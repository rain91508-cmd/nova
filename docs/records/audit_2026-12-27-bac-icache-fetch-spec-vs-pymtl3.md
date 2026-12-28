---
kind: audit
date: 2026-12-27
topic: spec-migration-frontend
queue-id: none
blocks: [BACv2, ICache, Fetch]
---

# BACv2, ICache, and Fetch spec against PyMTL3 source — consolidated audit

Baseline is Nova `f589be9` on whss5. Three audit streams ran in
parallel. One stream covered BACv2. One stream covered ICache.
One stream covered Fetch. This record consolidates the three
streams. Line references were spot-checked. Stream findings stand
as reported.

This record changes no spec text. This record changes no code.
The queue is untouched. Candidate queue items are proposals in
this record only. No candidate is added to `docs/queue.md`.
The parity total stands at 126 open. No commit or push was made.

## Totals

73 findings stand in total. Severity counts are High 8,
Medium 42, and Low 23.

| Block | Total | High | Medium | Low |
|---|---|---|---|---|
| BACv2 | 22 | 2 | 9 | 11 |
| ICache | 20 | 1 | 15 | 4 |
| Fetch | 31 | 5 | 18 | 8 |
| Total | 73 | 8 | 42 | 23 |

Class counts per block:

- BACv2: spec-ahead 2, code-ahead 3, contradiction 3,
  parameter 3, interface 7, timing 4.
- ICache: contradiction 6, interface 5, timing 4,
  code-ahead 3, parameter 2.
- Fetch: contradiction 8, spec-ahead 4, code-ahead 4,
  parameter 5, interface 5, timing 5.

Class key: spec-ahead means the spec states behavior the code
does not carry. Code-ahead means the code carries behavior the
spec does not state. Contradiction means both sides state
incompatible behavior. Parameter, interface, and timing name
the surface of the divergence.

Known ruled divergences stand in a separate section below.
They are not counted in the 73 findings.

## BACv2 findings (22)

Spec file: `docs/spec/block/BACv2_Block_Spec.md`.
Code file: `bac_v2_cl.py`, unless another file is named.

- H1 [spec-ahead, High] Taken-terminal demote on
  `pred_target==0` is missing on all code paths.
  `BACv2_Block_Spec.md:300-303,1092-1102` against
  `bac_v2_cl.py:1898-1917,1881-1885,1184-1197`.
  Disposition (owner, 2026-12-27): ruling (c) add
  `target_valid` BPred→BAC and FTQ, drop sentinel
  (supersedes c2 tap). Spec amended; code fix queued
  as B19. See
  `landing_2026-12-27-audit-high6-target-valid.md`.
- H2 [timing, High] Resolve intake order differs after P8/P0a.
  `BACv2_Block_Spec.md:727-745,832-841` against
  `bac_v2_cl.py:2152-2176`.
  Disposition (owner, 2026-12-27): ruling (b) spec conforms,
  resolve after P8/P0a, timing consideration. Spec amended;
  no queue item. See
  `landing_2026-12-27-audit-high7-resolve-order.md`.
- M1 [contradiction, Medium] Companion hold is not cleared by
  `clear_states`. The census breaks.
  `BACv2_Block_Spec.md:1056-1058` against
  `bac_v2_cl.py:2006-2044,2113-2115`.
  Disposition 2026-12-27: owner ruling (a) spec stands,
  queue clear_states fix as B35. See
  `landing_2026-12-27-contradiction-bac-m1.md`.
- M2 [timing, Medium] Multi-cycle fullness entry test and
  Running-gated consume differ.
  `BACv2_Block_Spec.md:1202-1211` against
  `bac_v2_cl.py:1724-1726,2207-2212`.
- M3 [interface, Medium] The finalized record is not verbatim.
  Term fields are re-derived.
  `BACv2_Block_Spec.md:1199-1200,461-477` against
  `interfaces/bpu_predict_ifc_v2.py:210-239`,
  `bac_v2_cl.py:1162,1193-1228`.
  Disposition (interface batch, 2026-12-27): spec conforms;
  carried fields verbatim, BAC forms term kind/slot at
  consume. No new queue item; B19 carries target valid.
  See `landing_2026-12-27-interface-bac.md`.
- M4 [interface, Medium] `is_call` forwarding is inconsistent.
  `BACv2_Block_Spec.md:403-408` against
  `bac_v2_cl.py:1649,1513`.
  Disposition (interface batch, 2026-12-27): spec stands;
  dead `is_call` field deletion queued (proposal in
  landing record; coordinator adds row). See
  `landing_2026-12-27-interface-bac.md`.
- M5 [interface, Medium] Type 0 carries the full payload.
  Decode `inst_size` is unconverted.
  `BACv2_Block_Spec.md:775-776,403-405` against
  `bac_v2_cl.py:1487-1650`.
  Disposition (interface batch, 2026-12-27): spec conforms;
  type 0 inert payload stated, decode size is the 0/1
  encoding at the producer. No queue item. See
  `landing_2026-12-27-interface-bac.md`.
- M6 [parameter, Medium] BPU geometry is hardcoded in code.
  Disposition (parameter batch, 2026-12-27): spec stands;
  `ipred_enabled` false added, dead latency/BTB-hit rows
  removed, B9/B10 amended. See
  `landing_2026-12-27-parameter-bac.md` M6.
  Code has `l2_ways` 4. Parameters state `L2Ways` 8 and
  indirect prediction off. See also queue B10.
  `BACv2_Block_Spec.md:211-214` against
  `bac_v2_cl.py:195-238`, `params.py:268`.
- M7 [code-ahead, Medium] Deactivate zeroes PC and FTQ reset
  state. The spec does not state this.
  `BACv2_Block_Spec.md:810-811` against
  `bac_v2_cl.py:2179-2190`.
  Disposition (owner, 2026-12-27): "(a) Delete deactivate
  port/leg/test". Spec removes deactivate; code deletion
  queued as B56; see
  `landing_2026-12-27-code-spec-ahead-bac-m7.md`.
- M8 [interface, Medium] An absent anchor reads as row 0.
  `BACv2_Block_Spec.md:586-604` against
  `interfaces/bac_ctrl_ifc.py:65-67,89`, `bac_v2_cl.py:613-704`.
  Disposition (interface batch, 2026-12-27): spec stands;
  absent-anchor encoding fix queued (proposal in landing
  record; coordinator adds row). See
  `landing_2026-12-27-interface-bac.md`.
- M9 [timing, Medium] Readiness is any-tid. This is a latent
  SMT divergence. `BACv2_Block_Spec.md:527-529` against
  `bac_v2_cl.py:2073,1785-1805`.
- L1 [timing, Low] A one-cycle ready gate stands in code.
  `BACv2_Block_Spec.md:1210-1211` against
  `bac_v2_cl.py:1793-1817`.
- L2 [parameter, Low] Shared parameters are duplicated as
  Disposition (parameter batch, 2026-12-27): spec already
  deduplicated; code dedup queued in B9. See
  `landing_2026-12-27-parameter-bac.md` L2.
  literals. The parameter file is unread.
  `bac_v2_cl.py:155-157` against `params.py:260,266,276`.
  Spec side: `BACv2_Block_Spec.md:211-214`.
- L3 [interface, Low] No `ftq_entry_valid` signal exists.
  `BACv2_Block_Spec.md:275-277` against
  `interfaces/ftq_ctrl_ifc.py:39-71`.
  Disposition (interface batch, 2026-12-27): spec conforms;
  insert call is the valid strobe, no valid field.
  No queue item. FTQ spec restatement flagged. See
  `landing_2026-12-27-interface-bac.md`.
- L4 [interface, Low] Extra ports and accessors stand in code.
  The `drain_complete` signature differs.
  `BACv2_Block_Spec.md:461-477` against
  `bac_v2_cl.py:447-526,1967-2054`.
  Disposition (interface batch, 2026-12-27): spec conforms
  for used ports and test accessors; dead drain wrapper
  deletion queued with M4 proposal. See
  `landing_2026-12-27-interface-bac.md`.
- L5 [code-ahead, Low] Drain carries multi stale and delivery
  behavior. The spec does not state it.
  `BACv2_Block_Spec.md:862-868` against `bac_v2_cl.py:895-913`.
  Disposition (code/spec-ahead batch, 2026-12-27): live and
  correct; spec states multi-stale drain. No queue item.
  See `landing_2026-12-27-code-spec-ahead-bac.md` L5.
- L6 [contradiction, Low] Training drops are silent in code.
  `BACv2_Block_Spec.md:504-507` against
  `bac_v2_cl.py:874-913,1276-1281`.
  Disposition (contradiction batch, 2026-12-27): spec
  stands, narrowed to malformed occupied presentation
  slot; drain/companion drops already counted. Code fix
  queued B36. See `landing_2026-12-27-contradiction-bac.md` L6.
- L7 [code-ahead, Low] Void covers the whole transport.
  The spec does not state this scope.
  `BACv2_Block_Spec.md:537-539` against
  `bac_v2_cl.py:1049-1096`.
  Disposition (code/spec-ahead batch, 2026-12-27): live and
  correct; spec states whole-transport void. No queue item.
  See `landing_2026-12-27-code-spec-ahead-bac.md` L7.
- L8 [spec-ahead, Low] Global Active/Inactive state is
  unmaintained. `_num_taken` is dead.
  `BACv2_Block_Spec.md:704-715` against
  `bac_v2_cl.py:2068-2072,2256-2261`.
  Disposition (code/spec-ahead batch, 2026-12-27): unneeded;
  spec removes global state and _num_taken. Deletion queued B47.
  See `landing_2026-12-27-code-spec-ahead-bac.md` L8.
- L9 [parameter, Low] Configuration bounds are unenforced.
  Disposition (parameter batch, 2026-12-27): spec conforms
  on bounds; validation queued in B9. See
  `landing_2026-12-27-parameter-bac.md` L9.
  `BACv2_Block_Spec.md:229-264` against
  `bac_v2_cl.py:72-81,163`.
- L10 [interface, Low] The backward bundle structure differs.
  `BACv2_Block_Spec.md:374-442` against
  `bac_v2_cl.py:1245,1479-1527`.
  Disposition (interface batch, 2026-12-27): spec conforms;
  nested model record mapping stated. No queue item.
  See `landing_2026-12-27-interface-bac.md`.
- L11 [contradiction, Low] An invalid response and count
  underflow are silent in code.
  `BACv2_Block_Spec.md:1127-1134,676-681` against
  `bac_v2_cl.py:1179-1180,1890-1895`.
  Disposition (contradiction batch, 2026-12-27): spec
  stands; fail-loud encoding and count. Code fix queued
  B37. See `landing_2026-12-27-contradiction-bac.md` L11.

## ICache findings (20)

Spec file: `docs/spec/block/ICache_Block_Spec.md`.
Code file: `icache_v2_cl.py`, unless another file is named.

- F1 [parameter, Medium] Parity geometry is inverted. The
  Disposition (parameter batch, 2026-12-27): spec geometry
  stands; 256 B construct default unused, 16 KiB leg
  remains B11. See `landing_2026-12-27-parameter-icache.md` F1.
  default is 2 sets of 256 B. The spec states 4x2x64 = 512.
  The testbench geometry is 16 KiB. See also queue B11.
  `ICache_Block_Spec.md:80-97` against `icache_v2_cl.py:151-189`.
- F2 [parameter, Medium] Construction refusal is incomplete.
  Disposition (parameter batch, 2026-12-27): spec removes
  ASID/VMID widths, adds `ResponseDepth`, states refusal
  set. See `landing_2026-12-27-parameter-icache.md` F2.
  Dead and missing parameters stand.
  `ICache_Block_Spec.md:95-116` against `icache_v2_cl.py:225-252`.
- F3 [interface, Medium] The request size default is a whole
  line. It exceeds the field width. `FT_SIZE` is global.
  `ICache_Block_Spec.md:99-132` against
  `interfaces/fetch_icache_ifc.py:51,91`, `icache_v2_cl.py:241`.
  Disposition (interface batch, 2026-12-27): spec stands;
  request count bound stated. Code fix is a queue proposal
  in the landing record. See
  `landing_2026-12-27-interface-icache.md`.
- F4 [contradiction, Medium] Size and alignment raise a late
  exception. The power-of-two rule differs.
  `ICache_Block_Spec.md:37-43` against
  `icache_v2_cl.py:431-459,610-620`.
  Disposition (contradiction batch, 2026-12-27): spec
  conforms; power-of-two size and size alignment stated,
  producer contract. No queue item. See
  `landing_2026-12-27-contradiction-icache.md` F4.
- F5 [interface, Medium] Widths are unenforced. Plain ints
  carry the values. `ICache_Block_Spec.md:127-235` against
  `icache_v2_cl.py:205,423-441,863-864`.
  Disposition (interface batch, 2026-12-27): spec widths
  stand. Code enforcement is a queue proposal in the
  landing record. See
  `landing_2026-12-27-interface-icache.md`.
- F6 [interface, Low] Encodings are undefined. The gaps cover
  `TxnIdWidth`, `MissIdWidth`, data width, permission bits,
  and waiter count. `ICache_Block_Spec.md:85,134,158,184,210`
  against `icache_v2_cl.py:160,197`.
  Disposition (interface batch, 2026-12-27): spec conforms;
  widths and permission bits defined. No queue item.
  See `landing_2026-12-27-interface-icache.md`.
- F7 [interface, Medium] The ready form diverges. Memory data
  truncates through `_u64`.
  `ICache_Block_Spec.md:181-235,429-430` against
  `interfaces/icache_mem_ifc.py:21-66`, `icache_v2_cl.py:714-752`.
  Disposition (interface batch, 2026-12-27): spec conforms
  on flush ready. Memory-data and dead-ready-field code
  fix is a queue proposal in the landing record. See
  `landing_2026-12-27-interface-icache.md`.
- F8 [interface, Low] `icache_itlb_ifc.py` is stale VIVT.
  `ICache_Block_Spec.md:32-35,194-218` against
  `interfaces/icache_itlb_ifc.py` (whole file).
  Disposition (interface batch, 2026-12-27): spec conforms;
  transaction-keyed pair stated. Stale-file removal is a
  queue proposal in the landing record. See
  `landing_2026-12-27-interface-icache.md`.
- F9 [timing, High] No registered hit stage exists. The hit
  response is same-cycle. The spec states two cycles.
  `ICache_Block_Spec.md:396-398` against
  `icache_v2_cl.py:610-620,1105-1115`.
  Disposition: High-8 ruling (b) 2026-12-27, spec conforms
  to same-cycle hit response; see
  `landing_2026-12-27-audit-high8-icache-hit.md`.
- F10 [timing, Medium] Phase order is permuted.
  `ICache_Block_Spec.md:408-413` against
  `icache_v2_cl.py:800-1119`.
- F11 [code-ahead, Medium] A response ring gives
  multi-response cycles. The spec does not state it.
  `ICache_Block_Spec.md:154-163,317-318` against
  `icache_v2_cl.py:206-220,1107-1115`.
  Disposition (code/spec-ahead batch, 2026-12-27): split.
  Spec states response ring, one response per cycle.
  Multi-delivery bypass deletion queued B48.
  See `landing_2026-12-27-code-spec-ahead-icache.md` F11.
- F12 [timing, Low] Memory issue and flush take one extra
  cycle. `ICache_Block_Spec.md:306-309,415-421` against
  `icache_v2_cl.py:993-1090`.
  Disposition: F12 ruling (a) 2026-12-27, keep +1 miss
  issue, timing wins; spec conforms. See
  `landing_2026-12-27-timing-f12-miss-issue.md`.
- F13 [contradiction, Medium] A reserved `txn_id` wedges the
  port. `ICache_Block_Spec.md:146-150` against
  `icache_v2_cl.py:692-709,860-868`.
  Disposition (contradiction batch, 2026-12-27): spec
  stands. Code fix queued B38. See
  `landing_2026-12-27-contradiction-icache.md` F13.
- F14 [contradiction, Medium] Range flush over-invalidates
  and under-invalidates.
  `ICache_Block_Spec.md:226-227,354-356` against
  `icache_v2_cl.py:669-683,1018-1075`.
  Disposition (contradiction batch, 2026-12-27): spec
  stands on exact coverage, conforms end-exclusive.
  Code fix queued B39. See
  `landing_2026-12-27-contradiction-icache.md` F14.
- F15 [contradiction, Medium] Flush serializes acceptance
  only. Parked entries install after the flush. See also
  queue B13 for the separate fence gap.
  `ICache_Block_Spec.md:359-372` against
  `icache_v2_cl.py:650-663,860-968`.
  Disposition (contradiction batch, 2026-12-27): spec
  stands; parked acceptance epoch. Code fix queued B40.
  See `landing_2026-12-27-contradiction-icache.md` F15.
- F16 [code-ahead, Medium] Every request parks in the TWB.
  Translation is cached with no revalidation.
  `ICache_Block_Spec.md:45-47,280-289` against
  `icache_v2_cl.py:877-885,1198-1204`.
  Disposition (code/spec-ahead batch, 2026-12-27): live and
  correct; spec states universal TWB parking and cached
  translation. Flush leg already queued B40. No new row.
  See `landing_2026-12-27-code-spec-ahead-icache.md` F16.
- F17 [timing, Medium] One resolution per cycle gives
  head-of-line starvation.
  `ICache_Block_Spec.md:404-406` against
  `icache_v2_cl.py:762-765,963-968`.
  Disposition 2026-12-27: owner ruled (a) parked-priority
  plus resolution skid for translation miss, victim way
  determined at allocation for cache miss. Spec normative,
  code fix queued B24. See
  `landing_2026-12-27-timing-f17-parked-priority.md`.
- F18 [contradiction, Medium] The fault address passes
  through. It is not the request address.
  `ICache_Block_Spec.md:171,245-247` against
  `icache_v2_cl.py:936-941`.
  Disposition (contradiction batch, 2026-12-27): spec
  conforms; pass-through with translation obligation
  stated. No queue item. See
  `landing_2026-12-27-contradiction-icache.md` F18.
- F19 [contradiction, Medium] A memory fetch is marked issued
  before send. An unsent fetch is lost.
  `ICache_Block_Spec.md:308-309,434` against
  `icache_v2_cl.py:1082-1119,1263-1265`.
  Disposition (contradiction batch, 2026-12-27): spec
  stands; issued on send. Code fix queued B41. See
  `landing_2026-12-27-contradiction-icache.md` F19.
- F20 [code-ahead, Low] Unspecified inputs get invented
  handling. `ICache_Block_Spec.md:338-357` against
  `icache_v2_cl.py:571-577,905-1022`.

  Disposition (code/spec-ahead batch, 2026-12-27): dead in
  composition; spec states protocol violations.
  Refusal queued B49. See `landing_2026-12-27-code-spec-ahead-icache.md` F20.
## Fetch findings (31)

Spec file: `docs/spec/block/Fetch_Block_Spec.md`.
Code files: `fetch_cl.py` and `per_thread_fetch_cl.py`,
unless another file is named.

- C1 [contradiction, High] Queue capacity gives no
  backpressure. Entries drop. See also queue B1.
  Disposition (owner, 2026-12-27): "(a) Spec stands, queue
  Fetch backpressure fix". Code fix queued as B14; see
  `landing_2026-12-27-audit-high1-fetch-backpressure.md`.
  `Fetch_Block_Spec.md:151-154,526-528` against
  `per_thread_fetch_cl.py:1580-1582`,
  `fetch_cl.py:794-800,1456-1466`.
- C2 [contradiction, High] Squashed entries drain in the same
  cycle. `Fetch_Block_Spec.md:706-746` against
  `fetch_cl.py:678-809,1361-1415`.
  Disposition (owner, 2026-12-27): ruling (a) spec stands;
  code fix queued as B15. See
  `landing_2026-12-27-audit-high2-squash-drain.md`.
- C3 [contradiction, High] A straddle fault has no seal and
  no `TrapPending`. The fault repeats.
  `Fetch_Block_Spec.md:551-557,766-798` against
  `per_thread_fetch_cl.py:2955-3016`.
  Disposition (owner, 2026-12-27): ruling (a) spec stands;
  code fix queued as B16. See
  `landing_2026-12-27-audit-high3-straddle-fault.md`.
- C4 [contradiction, Medium] `clear_states` does not re-arm.
  Per-thread leftovers stand.
  `Fetch_Block_Spec.md:124-127,914-918` against
  `per_thread_fetch_cl.py:3405-3428`, `fetch_cl.py:999-1011`.
  Disposition (contradiction batch, 2026-12-27): spec
  stands. Code fix queued B42. See
  `landing_2026-12-27-contradiction-fetch.md` C4.
- C5 [contradiction, Medium] A head response overwrites Trap,
  Quiesce, and Idle state.
  `Fetch_Block_Spec.md:849-891` against
  `per_thread_fetch_cl.py:2212-2213`, `fetch_cl.py:759-765`.
  Disposition (contradiction batch, 2026-12-27): spec
  stands. Code fix queued B43. See
  `landing_2026-12-27-contradiction-fetch.md` C5.
- C6 [contradiction, Medium] The parked-fault arm is
  unreachable. Fault identity is weak.
  `Fetch_Block_Spec.md:787-804` against
  `per_thread_fetch_cl.py:1462-1529,1580-1582`.
  Disposition (owner, 2026-12-27): "(a) Conform
  stage-hold, delete dead parked arm". Spec conformed to
  stage-hold form; dead-arm deletion queued B46. See
  `landing_2026-12-27-contradiction-fetch-c6.md`.
- C7 [contradiction, Medium] Pop, advance, reset, and decode
  beats drop when not ready.
  `Fetch_Block_Spec.md:112-127,453-488` against
  `fetch_cl.py:652-871,1382-1415`.
  Disposition (contradiction batch, 2026-12-27): spec
  stands. Code fix queued B44. See
  `landing_2026-12-27-contradiction-fetch.md` C7.
- C8 [contradiction, Low] Duplicate responses stand. Reset
  reuses transaction ids.
  `Fetch_Block_Spec.md:369-385` against
  `per_thread_fetch_cl.py:2752-2803,3377-3394`.
  Disposition (contradiction batch, 2026-12-27): split.
  Duplicate leg spec stands, code fix queued B45. Reset
  leg spec conforms, quiesce assumption stated. See
  `landing_2026-12-27-contradiction-fetch.md` C8.
- S1 [spec-ahead, Medium] Macroop, `delayedCommit`, quiesce,
  and `issuePipelined` are absent in code.
  `Fetch_Block_Spec.md:326-332,634-641,849-880` against
  `per_thread_fetch_cl.py:1388-1392,2564,3333-3339`.
  Disposition (code/spec-ahead batch, 2026-12-27): unneeded;
  spec removes all four. Deletion queued B50.
  See `landing_2026-12-27-code-spec-ahead-fetch.md` S1.
- S2 [spec-ahead, Medium] `dec_*` pre-decode is absent.
  Instruction size is hardcoded from `misa.C`.
  `Fetch_Block_Spec.md:594-625` against
  `per_thread_fetch_cl.py:1652-1653,2429-2476`.
  Disposition (code/spec-ahead batch, 2026-12-27): dec_* table
  deleted, size rule inline. Branch-fact ownership ESCALATED:
  Decode owns (usage form, recommended) or Fetch pre-decode
  owns (spec-intent form). See `landing_2026-12-27-code-spec-ahead-fetch.md` S2.
  Disposition (owner, 2026-12-28): pre-decode control-miss
  resteer, Decode owns the rest. No target check stands in
  pre-decode. Only a control miss resteers at pre-decode.
  Code fix queued as B57; B51 branch leg conformed. See
  `landing_2026-12-28-branch-ownership-predecode.md`.
- S3 [spec-ahead, Low] `stalls.decode` has no writer.
  `Fetch_Block_Spec.md:718-737` against
  `fetch_cl.py:306,650,1154`.
  Disposition (code/spec-ahead batch, 2026-12-27): unneeded;
  spec removes stalls.decode. Deletion queued B52.
  See `landing_2026-12-27-code-spec-ahead-fetch.md` S3.
- S4 [spec-ahead, Low] The fault-seal count is narrow.
  `Fetch_Block_Spec.md:514-518,774-779` against
  `per_thread_fetch_cl.py:1165-1175,1904-1920`.
  Disposition (code/spec-ahead batch, 2026-12-27): spec
  conforms to narrow count. Nova counter queued B53.
  See `landing_2026-12-27-code-spec-ahead-fetch.md` S4.
- A1 [code-ahead, Medium] Fetch does full decode. Decode owns
  that work. `Fetch_Block_Spec.md:156-183` against
  `per_thread_fetch_cl.py:2434-2584`.
  Disposition (code/spec-ahead batch, 2026-12-27): dead
  duplicate decode; deletion queued B51, branch leg
  follows S2 ruling. See `landing_2026-12-27-code-spec-ahead-fetch.md` A1.
  Disposition (owner, 2026-12-28): branch leg conformed.
  Narrow direct-control pre-decode stands for the
  control-miss resteer. Full decode deletion stands in
  B51. Resteer code fix queued as B57. See
  `landing_2026-12-28-branch-ownership-predecode.md`.
- A2 [code-ahead, Medium] VM context and CSR state are
  unwired in FrontendV2.
  `Fetch_Block_Spec.md:53-58,196-245` against
  `fetch_cl.py:543-550,1107-1281`, `frontend_cl.py:143-202`.
  Disposition (code/spec-ahead batch, 2026-12-27): live and
  correct; spec states VM context and CSR binding.
  No queue item. See `landing_2026-12-27-code-spec-ahead-fetch.md` A2.
- A3 [code-ahead, Low] The bundle carries extra fields.
  `Fetch_Block_Spec.md:161-183` against
  `interfaces/fetch_decode_ifc.py:45-89`.
  Disposition (code/spec-ahead batch, 2026-12-27): split.
  Live fields stated in spec; dead fields deletion queued B54.
  See `landing_2026-12-27-code-spec-ahead-fetch.md` A3.
- A4 [code-ahead, Low] Dead and debug state stands.
  `Fetch_Block_Spec.md:326-332,993-1011` against
  `fetch_cl.py:1810-1873`, `per_thread_fetch_cl.py:3464-3474`.
  Disposition (code/spec-ahead batch, 2026-12-27): split.
  Perf counters stated testbench-only; dead state
  deletion queued B55. See `landing_2026-12-27-code-spec-ahead-fetch.md` A4.
- P1 [parameter, Medium] The ledger is 8 hard per thread.
  Disposition (parameter batch, 2026-12-27): spec conforms
  to 8 hard per-thread derived ledger. See
  `landing_2026-12-27-parameter-fetch.md` P1.
  The spec states 4 soft shared. The FTQ is not deeper.
  `Fetch_Block_Spec.md:76-100,341-345` against
  `params.py:22-29,156`, `per_thread_fetch_cl.py:311,399-401`.
- P2 [parameter, High] Latent SMT: `txn_id` is not global.
  Responses broadcast. `Fetch_Block_Spec.md:341-367` against
  `per_thread_fetch_cl.py:2752-2760`,
  `fetch_cl.py:413-422,759-765`.
  Disposition (owner, 2026-12-27): ruling (a) spec stands;
  code fix queued as B17. See
  `landing_2026-12-27-audit-high4-txn-id.md`.
- P3 [parameter, Medium] Spec parameters have no code
  Disposition (parameter batch, 2026-12-27): unused rows
  removed, defaults deduplicated, dead code knobs B34.
  See `landing_2026-12-27-parameter-fetch.md` P3.
  counterpart. `Fetch_Block_Spec.md:76-100` against
  `fetch_cl.py:95-105,154-169`,
  `per_thread_fetch_cl.py:303-312,385-388`.
- P4 [parameter, Medium] `ft_size` and `cache_blk_size` are
  Disposition (parameter batch, 2026-12-27): geometry homes
  BACv2/ICache, Fetch rows shared references, B34. See
  `landing_2026-12-27-parameter-fetch.md` P4.
  not the actual geometry.
  `Fetch_Block_Spec.md:85-95` against
  `per_thread_fetch_cl.py:183-190,353,382-402,515`.
- P5 [parameter, High] Full-line storage is conditional.
  No shift or mask stands.
  `Fetch_Block_Spec.md:196-224,277-281` against
  `per_thread_fetch_cl.py:402,515,1652,3476-3497`.
  Disposition (owner, 2026-12-27): ruling (a) spec stands;
  code fix queued as B18. See
  `landing_2026-12-27-audit-high5-window-shift.md`.
- I1 [interface, Medium] Widths and encodings are absent.
  `bb_idx` can be None. The opclass mask is undefined.
  `Fetch_Block_Spec.md:156-183,653-657` against
  `interfaces/fetch_decode_ifc.py:35-103`,
  `per_thread_fetch_cl.py:2494-2557`.
  Disposition (owner method, 2026-12-27): determined.
  Widths by used value range and encodings landed in
  Fetch §3.3. `bb_idx` absence is out of band, row 0
  legal, width `BBRowIdxWidth`. Operation class is
  the Decode encoding, 0 to 70, width 7. Fetch sets
  no class. Code mask and Fetch class assignment are
  a queue proposal in
  `landing_2026-12-27-interface-fetch.md`. Queue
  arithmetic untouched by this stream.
- I2 [interface, Medium] `is_exit` and basic-block end are
  not carried. `Fetch_Block_Spec.md:643-686` against
  `per_thread_fetch_cl.py:2511-2573`.
  Disposition (owner method, 2026-12-27): determined,
  spec conforms. `is_exit`, `slot`, and `is_member`
  are internal facts. No BB-end field exists. Row
  release keys on row disagreement alone. The live
  stamp field `fd_inst_ftq_is_branch` stands in
  Fetch §3.3. See
  `landing_2026-12-27-interface-fetch.md`.
- I3 [interface, Medium] Occupancy signals are not
  continuous. `Fetch_Block_Spec.md:139-154` against
  `fetch_cl.py:469-479,1346-1414`.
  Disposition (owner method, 2026-12-27): determined,
  spec conforms. Beat `fd_tid_not_empty` states the
  queue after the drain. The continuous selection
  signal is the `get_fd_tid_not_empty(tid)` query.
  Count and not-full fields have no consumer and do
  not exist in the spec. Code deletion is a queue
  proposal in `landing_2026-12-27-interface-fetch.md`.
- I4 [interface, Low] The decode beat shape differs.
  `Fetch_Block_Spec.md:133-154` against
  `fetch_cl.py:1374-1415`, `interfaces/fetch_decode_ifc.py:195-235`.
  Disposition (owner method, 2026-12-27): determined,
  spec conforms. The beat is `decodeWidth` wide. A
  beat exists on a drain only. Valid bits form a
  prefix under `fd_size`. Directions stand apart. No
  beat thread field exists. See
  `landing_2026-12-27-interface-fetch.md`.
- I5 [interface, Low] The internal interface carries
  prohibited and dead fields.
  `Fetch_Block_Spec.md:53-58,322-324` against
  `interfaces/per_thread_fetch_ifc.py:160-211`.
  Disposition (owner method, 2026-12-27): determined.
  Fetch §3.6 states the live tick response fields
  only. State mirror, position, translation, and
  dead fields do not exist in the spec. Code
  deletion is a queue proposal in
  `landing_2026-12-27-interface-fetch.md`. Queue
  arithmetic untouched by this stream.
- T1 [timing, Medium] The ICache response is buffered one
  extra cycle. `Fetch_Block_Spec.md:922-966` against
  `fetch_cl.py:413-430,759-765,1643-1665`.
  Disposition: owner ruled 2026-12-27 "(a) Keep buffer:
  timing wins, +1 common". Spec conformed; see
  `landing_2026-12-27-timing-t1-response-buffer.md`.
- T2 [timing, Medium] An assembled entry cannot drain in the
  walk cycle. `Fetch_Block_Spec.md:133-137,922-932` against
  `per_thread_fetch_cl.py:2586-2588`,
  `fetch_cl.py:1219-1224,1367-1767`.
- T3 [timing, Medium] Latent SMT: multi walk and fill are
  sequential. `Fetch_Block_Spec.md:820-842,986-991` against
  `fetch_cl.py:767-779`, `per_thread_fetch_cl.py:1216-1217`.
- T4 [timing, Low] Interrupt and trap timing is asymmetric.
  `Fetch_Block_Spec.md:727-737,844-847` against
  `per_thread_fetch_cl.py:1324-1329`, `fetch_cl.py:741-751`.
- T5 [timing, Medium] Conditional backward and decode delays
  are unimplemented.
  `Fetch_Block_Spec.md:88-89,247-251,941-949` against
  `fetch_cl.py:663-731`, `frontend_cl.py:378-390`.

## Known ruled divergences

These divergences are already ruled. They stand outside the
73 findings. No new ruling is proposed for them here.

BACv2 ruled items: `update_req` payload form, `maxFT` scope,
positional form, member cap, history depth 64 against code
`hist_depth=32`, BTB geometry, GHR width, `ready` naming, and
`ftq_full` form. The depth and BTB geometry gaps are ruled
parity gaps. They sit in queue B10 territory. They are not
new findings. BACv2 M6 above is a separate hardcoded-geometry
finding and cross-refers to B10.

ICache ruled items: fence fields with the code gap in queue
B13, ack after miss-entry drain, accept gating, fault tails,
the duplicate-tag invariant, and `FaultWidth` 16. ICache F15
above is separate from B13. F15 concerns parked installs
after a flush. B13 concerns the missing fence fields.

Fetch ruled items: positional form, `maxFT` scope, fence
fields under queue B13, and `FaultWidth` 16.

## Queue cross-references

The parity queue is untouched. The total stands at 126 open:
14 Category A and 112 Category B. This record adds no queue
row. This record changes no queue count.

Existing rows that touch these findings:

- B1, Frontend default-path: the natural home for BACv2 and
  Fetch default-path legs if candidates are queued. Fetch C1
  and the BACv2 resolve and training items (H2, L6) touch
  this territory.
- B10, Geometry defaults (BPU): BACv2 M6 and the ruled
  history-depth and BTB geometry gaps sit here.
- B11, Testbench geometry: ICache F1 sits here. Fetch P4
  geometry naming is adjacent.
- B13, ICache flush fence code gap: the ruled fence gap
  stands there. ICache F14 and F15 are adjacent flush
  findings. They are not the B13 gap.

## Proposed queue candidates

Proposals only. No candidate below is in `docs/queue.md`.
Grouping is by decision need. New High contradictions come
first.

Group 1 — High contradictions, ruling first:

- Fetch C1, C2, C3. Queue capacity and backpressure,
  same-cycle squashed drain, and straddle-fault sealing.
  Each needs a spec-or-code ruling before work starts.

Group 2 — remaining High findings:

- BACv2 H1 (spec-ahead demote) and H2 (resolve intake order).
- ICache F9 (registered hit stage).
- Fetch P2 (global `txn_id`, latent SMT) and P5 (full-line
  storage shift and mask).

Group 3 — Medium contradictions:

- BACv2 M1. ICache F4, F13, F14, F15, F18, F19.
  Fetch C4, C5, C6, C7. Flush items F14 and F15 should be
  read with B13. They do not merge into B13 without a ruling.

Group 4 — Medium spec-ahead and code-ahead:

- Spec-ahead: Fetch S1, S2.
- Code-ahead: BACv2 M7. ICache F11, F16. Fetch A1, A2.
  Each item needs a keep-in-spec or remove-from-code ruling.

Group 5 — Medium parameter, interface, and timing:

- Parameter: BACv2 M6 (with B10). ICache F1 (with B11), F2.
  Fetch P1, P3, P4.
- Interface: BACv2 M3, M4, M5, M8. ICache F3, F5, F7.
  Fetch I1, I2, I3. Frontend legs touch B1.
- Timing: BACv2 M2, M9. ICache F10, F17.
  Fetch T1, T2, T3, T5. BACv2 M9 and Fetch T3 are latent
  SMT items and pair with Fetch P2.

Group 6 — Low findings, batch after the above:

- BACv2 L1 to L11. ICache F6, F8, F12, F20.
  Fetch C8, S3, S4, A3, A4, I4, I5, T4.

## Verification

`tools/record_index.py` regenerated `docs/records/INDEX.md`.
A second run left the index byte-stable.
`tools/run_gates.sh` passed. The gate run covers the record
gate, the generated lint, and the STE100 check over the
frontend and ICache spec set. Gates passing does not prove
finding coverage.

The stray untracked file `=` in the Nova tree was left
untouched. The only tree changes from this record are this
file and the regenerated index. Both stand uncommitted.
  Disposition: timing verdict code-better 2026-12-27, spec conforms. See
  `landing_2026-12-27-timing-bac-m2.md`.
  Disposition: timing verdict spec-better 2026-12-27, code fix queued B20. See
  `landing_2026-12-27-timing-verdicts-queue.md`.
  Disposition: timing verdict code-better 2026-12-27, spec conforms. See
  `landing_2026-12-27-timing-bac-l1.md`.
  Disposition: timing verdict code-better 2026-12-27, spec conforms. See
  `landing_2026-12-27-timing-icache-f10.md`.
  Disposition: timing verdict code-better 2026-12-27, spec conforms. See
  `landing_2026-12-27-timing-fetch-t2.md`.
  Disposition: timing verdict spec-better 2026-12-27, code fix queued B21. See
  `landing_2026-12-27-timing-verdicts-queue.md`.
  Disposition: timing verdict spec-better 2026-12-27, code fix queued B22. See
  `landing_2026-12-27-timing-verdicts-queue.md`.
  Disposition: timing verdict spec-better 2026-12-27, code fix queued B23. See
  `landing_2026-12-27-timing-verdicts-queue.md`.
