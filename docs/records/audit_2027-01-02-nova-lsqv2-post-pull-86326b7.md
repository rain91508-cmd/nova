---
kind: audit
date: 2027-01-02
topic: nova-lsqv2-revised-architecture
queue-id: none
blocks: [LSQv2, ROB, Commit, Rename, Dispatch, L1DCache, PL2]
supersedes: [audit_2027-01-01-nova-lsqv2-lsq94-99.md]
---

# Nova LSQv2 after the pull to 86326b7

**No additional specification findings closed in this pull relative to the last audit.** The local checkout caught up with the remote snapshot used for the [LSQ-94–99 audit](audit_2027-01-01-nova-lsqv2-lsq94-99.md). The earlier review used the correct specification. Keep functional sign-off on hold. Address indexed-vector byte routing, delayed NC SC issue, fault-only-first (FOF) publication and fixed-return capacity first. Keep the two PSQ banks and the common C4 hit path.

## Which revisions were compared?

| Reference | What changed |
|---|---|
| 0241e00 → 86326b7 | The local fast-forward changed 18 files under docs/spec and docs/adr, including LSQ-94–99. Comparing only these endpoints makes the last audit look stale. |
| [2eafc5e](https://github.com/rain91508-cmd/nova/commit/2eafc5e4f86b67cadb9e45f950d85259edf293f8) → [86326b7](https://github.com/rain91508-cmd/nova/commit/86326b71363bb323c95cfc331caa9911de14fab4) | The previous audit already read 2eafc5e. Zero changed files under docs/spec and docs/adr. Subsequent work added a conformance plan and DEV3-S1/S2 implementation landings. Both landing records name 2eafc5e as their spec baseline. |
| Local HEAD, origin/main, live GitHub main and default HEAD | All resolved to 86326b71363bb323c95cfc331caa9911de14fab4. No local overrides or new files in the specification or ADR directories. |

The docs/spec Git tree is `26b38873ea98df05dd71bf817ad287eb64aa3b13` at both audited commits. The docs/adr tree is `64c35f0d7d15f26ba0538929133e2cd071a9188f` at both. These comparisons include the full directories. The previous report was present locally as an untracked file. I left it intact.

This is a fresh read-only specification check under AGENTS.md and hw-dev hw-design-guidelines, spec-review and spec-land. References below are line numbers in the [block specifications at 86326b7](https://github.com/rain91508-cmd/nova/tree/86326b71363bb323c95cfc331caa9911de14fab4/docs/spec/block). Block means LSQv2, Parent means LSQParentCL, SU and LU mean StoreUnit and LoadUnit, MB means MergeBuffer. A identifies a design choice. B identifies reconciliation under an existing decision. The small enumerations below test abstract contracts. They make no claim about Ratchet, RTL, measured performance or timing closure.

## What the pull actually fixes relative to 0241e00

| Landing | Previously raised mechanism now present | Limits on closure |
|---|---|---|
| LSQ-94 | LU 172 and ADR-0014 423–437 defer irreversible device cuts through accepted last-field retirement. SU 227 and PSQ 440 explicitly end the empty ordered fence. | Device lifetime addressed. Empty refund, sealing and VStd credit return still need one owner. |
| LSQ-95 | Parent 95 aligns W6b at s4. PSQ 171, 382 count VStd and use pre-pin grants. LRQ 157, 274 provide structural retry. | The AMO precheck and competing background reads remain outside the complete service proof. |
| LSQ-96 | MB 135, 141 check thread identity. LU 235–238 correctly settles a forwarded split half even when cache retry arrives. L1DCache 403–408 extends fallback to pending notices. | Those specific split and identity examples close. Release-cut representation and fill service remain conditional. |
| LSQ-97 | PSQ 416, 424, 430 add coherent issue checks and retained state. PL2 104–109, 733–736 cover exclusion and ordered sibling identity. | NC issue after retirement, result ownership and split transport remain open. |
| LSQ-98 | ADR-0011, Rename 15 and Dispatch 52–53 separate ownership. Parent 164 introduces counted exit. VLQ 45, 107, 110, 189 separate physical position and exact normal retire checks. | W46 and VLQ still contain incompatible operative rules. FOF ownership remains incomplete. |
| LSQ-99 | PSQ 168, 297 derive bank addresses and suppress unused vector park payload writes. VLQ 107 drops the retirement-bit array. | The membership saving depends on the routing solution. Hardware totals still omit new state. |

## Rechecked findings and lowest-cost repairs

### 1. Blocking · A · Indexed vector routing still loses information

SU 143–147, 155–157, 217 and PSQ 35, 168, 171, 289 preserve membership and memory positions. To store distinct byte values A, B, C, addresses [0,1,2] require [A,B,C] in memory. Addresses [0,2,1] require [A,C,B]. Aligned base, first address, exact bitmap, sorted element list and bank addresses are identical. The ambiguity predates membership compression. Restoring the old sorted list would not fix it.

**Independent extension of the test.** I held offset 0 fixed and enumerated permutations of the remaining active offsets for 3, 4 and 8 bytes. The same set of enabled banks required 2, 6 and 5,040 distinct routing patterns respectively. A bank-indexed local ordinal reconstructed every case. This also tests the inverse map needed by LU 155, 161. LRQ 98, 100–102, 183 leaves the cflow descriptor opaque, so the load-side finding is missing proof of a preserved map. The store-side information loss follows directly from the specified fields.

**Repair.** Repurpose the existing fresh-entry 16×4-bit PSQ element-set tenancy as bank-indexed source ordinals. Use the exact mask for enables. On park reuse, keep a bank-ordered 64-bit map in VStd if another write and read of the PSQ would interfere. Otherwise put it in the reused entry at STA with explicit grants. Preserve the inverse mapping through LRQ replay and capture before C4. Keep ordinary scalar and contiguous accesses on their existing paths. Qualify masked, reversed, repeated and multi-beat indices in both directions with a replay between address and data.

### 2. High · A/B · Two-bank capacity is sound, service is conditional

PSQ 23, 41–53, 236–240, 283–291, 382 and 456 support one pool of 80 logical credits and two free lists of 32 physical slots at parity. Keep the global counter and separate detached debt. Physical capacity belongs to the actual bank. An unallocated credit carries no bank affinity.

**New check with preoccupied writes.** I enumerated free counts 0–32 in each bank, 0–3 already consumed write grants per bank and 0–6 independent fresh requests. Across 121,968 combinations the maximum legal grant count equaled

`min(requests, min(free0, 3-used0) + min(free1, 3-used1))`.

For example, with eight slots free only in bank 1 and two grants already used there, one new write fits now. More slots remain available on subsequent cycles. Confirm only granted free-list offsets. Stall for bandwidth, search for a victim only on true physical shortage. This test excludes paired and fixed-slot allocations and does not establish starvation freedom.

**Remaining fixes.** PSQ 47's whole-pair grant conflicts with sequential STA at PSQ 236 and SU 242. Use the two successive low/high address grants and retain the joint drain gate. Keep the paired data rule separate. At PSQ 382, one forward plus continuous drain can occupy both ports while VStd waits forever under an allowed fixed priority. The shared denial counter resets on drain service. Add a turn bit per bank between eligible drain and route reads, retain the selected operand across refusal and bound write-side denial too. Test one spare port, then no spare ports, with continuous mixed traffic. Five distinct reads cannot fit four ports, so promise bounded service rather than simultaneous service.

### 3. High · B · Ordered-store credits and empty completion

SU 151 refunds the empty field through W19 without sta_done. SU 229 and PSQ 440 also describe ord_validate releasing the reservation and setting sta_done. PSQ 442–444 use a last-accept seal, which an empty field cannot generate. Make the empty path mutually exclusive. Prefer ordinary vacuous W19/W19b plus linkless retirement, explicit matching fence clear and zero response debt. Never synthesize a beat or a second refund.

Block 421, 848 and Dispatch 53 require VStd credits while VectorLSQ 129 still admits stores on VSQ space alone. Charge a group once at field 0, convert held credits on delivery, return them once on disposition and preserve the older claim through replay. Check eight fields, partial dispatch, all-masked completion, late STD and a following fence. An aggregate 0–8 available count requires four bits if no existing counter is reusable.

### 4. Blocking for losslessness · B · Return bandwidth

- **W6b.** LU 192 adds s1 AMO success alongside the three s4 dispositions at Parent 95. Carry precheck success in the existing lane fate token or hold it behind s4 until granted. Reset precheck on paired replay. Suppress the composed load-side PA read. Check three returns and one s1 success with a concurrent redirect.
- **C4.** LU 133 retains a refused result and LU 161 promises unconditional fixed capture. Require a credited home for every accepted in-flight return including data, identity and pending effects. Reserve before the fixed obligation, bypass when ready and stop new launches before overflow. Test consecutive same-lane hits to a blocked WB bank. The gap is a missing capacity invariant, not proof that any particular FIFO depth fails.
- **W5 and W45.** Parent 93 describes deferring clean MB results. Apply the fourth-slot grant to faulted MB results too when three scalar marks coincide with an AMO mark. Parent 137 permits one clear. Hold a local SC failure behind another hart's reserved returning verdict. Count result, wake, mark and clear once each.
- **Fill service.** MB 141's 2k opening bound is meaningful. Its 4 + 2k − 1 cycle bound requires an opening every cycle after the first. Reserve future s4 capacity against independent reissues and forwards as well as C1 hits. Test two fast hits plus one independent return every cycle while fills and delayed misses contend.

### 5. Blocking · A/B · FOF repair and wakeup

MB 157 suppresses alias-old wake while 160 still fires vector sb_setReg with completion. MB 159 orders segment chunk release. It leaves the ordinary multi-register FOF case unclear. Let the younger register complete first and then lower VL on a positive-index fault in the first register. The old mapping can become necessary after its slot was freed.

Gate irreversible release on earlier finality for every multi-destination FOF. Permit speculative writes while retaining repair ownership. Suppress every wake of an unwritten alias until qualified repair. Source alias disposition from the durable bitmap even if the completion kind represents a carrier. MB 101, 193 should reserve the single FOF owner at sibling-0 admission before carrier enqueue, and use the same field tie-break for equal minima arriving on different cycles. Test reverse completion order, two FOF instructions on one thread, dependent issue and recovery. Keep non-FOF release unrestricted where otherwise legal.

### 6. Blocking · B · NC SC and coherent atomic lifetime

SU 205, Parent 232 and Block 794 allow an NC SC to retire awaiting verdict. PSQ 315, 321 say operand receipt precedes verdict and no NC resolve write occurs. PSQ 416 requires current ROB head on the unresolved path. If the port is refused until after retirement, the tag no longer matches and ordinary allValid cannot be assumed. A later successful SC response cannot supply the very predicate needed to send the request.

Use the qualified committed NC owner, pending status, captured operand, address and ordering gates to issue independently of the current ROB head. Require live head only on the pre-retirement coherent path. Hold the request and destination through refusal. Verify a retired NC SC, younger head, tag wrap and a delayed response.

For coherent operations make PSQ 424, 430 authoritative over SU 188, 200's response-pop wording. Consume the response tag once, hold the result until accepted, and return physical credit at actual terminal release. Do not reuse a pinned node at accept. Specify the net zero count delta on simultaneous mark and pop at Parent 159. Reconcile Block 792–794's closed loss list with L1DCache 341–344 and PL2 104–109. Include a same-core conflicting hart write and route failure through exactly one owner before, during and after the monitor handoff.

### 7. High · B · Uncached and departure metadata

PL2 733–736 requires split qualification. L1DCache 82, 100, 128, 144–148 supplies a half index. A low half and an unsplit request can both be zero. If the low half needs advance reservation, carry a needs-sibling bit from fragmentation. Otherwise prove unique nonzero order and complementary halves suffice. Group speculative halves by the same qualified owner with opposite fragment bits. Keep distinct response tags. Test unrelated order-zero loads and a refused second half across 255→1.

L1DCache 262–263, 270, 403–408 and PL2 660 require the fallback to cover both accepted and pending notices. A three-bit tail position alone aliases full and empty in the eight-entry queue. Reuse an existing phase or snapshot the owed count, including the four-entry upstream FIFO and same-edge transfers. Enforce exact comparison on the fresh escalated attempt's sticky update too. Test full/empty alias, blocked upstream releases, sustained unrelated same-set traffic and one true conflict. Reuse the serialized acceptance comparator where possible.

### 8. ROB compatibility · B · One retirement and recovery contract

[ADR-0011](../adr/ADR-0011-per-uop-rob.md) and [ADR-0014](../adr/ADR-0014-compact-banked-rob.md) remain compatible in principle with LSQv2. The reviewed tree has no standalone ROB or Commit block spec. The following interface decisions still matter.

| Operative sites | Residue and recommended action |
|---|---|
| Block 195, 549, 566, 810, 848 and ADR-0014 265, 413, 499 | Use one position per data uop and a single AMO position. Separate the 64 index accepts of eight fields × eight beats from eight data positions. Reconcile the stated maximum against bitmap widths. Convert Rename's serialization claim once at Dispatch. |
| RAW 39, 61, RAR 146, Parent 96–98 and Block 828 | Retain culprit and boundary through sticky arbitration, kill disqualified attempts and reclip on acceptance. Supply RAR with multi-uop classification for ordinal zero. Test single-uop exclusive versus sibling-zero inclusive recovery. |
| VLQ 188–195, Parent 101, 226–230 | Delete the stale hard raise on completed but undrained positions. Use normally accepted masks and qualified owners, keeping the watermark advisory. Test a completed load behind an AMO hold, canceled holes and slot recycle. |
| Parent 138, 164, 312, 318–324 and ADR-0014 444, 488 | Retain the exit counter and remove the competing release_rob_idx rule. Clamp to allocated exits still owed before subtracting accepted same-edge exits. Keep the duty until W46 accepts. |

**Independent W46 check.** For data-uop totals 1–8, I enumerated 330 combinations of already exited prefix, allocated prefix and newly granted suffix exits after cancellation. With E already exited, A allocated and G granted, the expected remainder is A−E−G. Clamping total−E to A−E before subtracting G agreed in all cases. At total 8, E=2, A=4, G=1, the correct remainder is one. Decrementing first and then clamping to the pre-grant suffix would leave two. Exercise this edge with a denied W46 transfer, another thread's retirement and an eight-position ROB wrap. The arithmetic check does not establish event uniqueness or walk fairness.

### 9. Area, timing and common-case performance

The landing's gross 2,552-bit deletion is 2,048 bank-address bits + 384 reuse-set bits + 120 retirement bits. At the stated widths, subtract 352 bits for the MB fault records, 64 for the route operand and six for the proposed departure controls. The VStd saving is conditional on preserving irregular byte routing.

| Calculation | Bits |
|---|---:|
| Gross deletion | 2,552 |
| Less 352 + 64 + 6 | 2,130 |
| Less the conditional 384 saving if a bank-ordered VStd map is retained | **1,746** |

Use the 1,746-bit subtotal for that option before charging identities, control, W46 storage and any load route map. MB 89 specifies 46 bits versus 35 in MB 115, 123. At 32 records, adding the difference to MB 127 gives 4,558 parity bits and 3,489 minimal bits if both use the same record width.

**Best remaining experiments**

1. Share VA and PA page offset in LRQ 100, 183 as PSQ 167 does, after verifying per-fragment byte address semantics. At 60 rows save 720 bits. Three readouts fall from 486 to 450 wires, still above the 256-bit screen. Concatenate locally without adding a replay stage.
2. Audit whether the 48-bit bank maps at LRQ 100 and 102 share storage. If physically duplicated, replacing one with a 64-bit return route costs 960 bits across 60 rows. If already shared, a separate route costs 3,840 bits. Do not claim both the removal and a free routing solution. Check simultaneous replay and response ports.
3. Keep staged metadata search and gate idle beat records with the epoch bypass intact. Two banks do not reduce all-lane searches. Three lanes × 128 records × 14 first-stage inputs give 5,376 endpoints. A 128-bit 2R3W bank has 256 read and 384 write wires. The latter exceeds the hw-dev write screen. A 32-way flop mux alone screens around 10 FO4. Preselect before data read and keep routing and arbitration off the same critical path. Compare mixed traffic with the same three-load and one-drain target.

**Release criteria.** Require the directed cases above, no extra common hit cycle, the same conflict-free issue width, bounded competing-bank waits and successful tag-wrap recovery. Treat IPC, slack, area and switching as unmeasured until the design is evaluated. This audit changes no specification, implementation, queue, index or earlier report.
