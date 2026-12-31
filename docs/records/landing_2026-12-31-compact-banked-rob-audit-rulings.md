---
kind: landing
date: 2026-12-31
topic: compact-banked-rob
queue-id: ROB-1
blocks: [ROB, Commit, Rename, RenameMap, WriteBack, Dispatch, BACv2, BPredUnitv2, LSQv2, CSRFile]
supersedes: [landing_2026-12-30-compact-banked-rob-adr.md]
---

# Compact banked ROB: audit adjudication and revised experiment contract

Scope: manual grill with diagrams of the
[independent audit](audit_2026-12-30-compact-banked-rob.md) (baseline
`fb765e5`). The owner approved documentation consolidation on December 31.
Source and existing requirements were checked at `b35c47a`. The audit's
severity and findings are retained as historical evidence; this record
does not claim the independent reviewer re-approved the revision.
No RTL/Ratchet model change or physical-layout selection. ROB-1 remains open; FE-9 checkpoint/trace integration landed on the concurrent main.

## Decisions and premises

The original direction (8 interleaved banks, per-uop ROB, static thread
partition and shared rare state) stands. The following records the actual
owner rulings with scope and separates review corrections or implementation
obligations from new decisions. Times below are local EST.

| Audit | Owner ruling / scope | Result, evidence, and qualification |
|---|---|---|
| B1 | “option 2” (Dec 30 23:53); amended Dec 31 “And for the load store frontier id, can we keep a shared one per bank of rob, and derive each members frontier”, then “Yes” (11:07). | Separate recovery-frontier storage; compress by aligned eight-slot row across banks, two pre-row age bases plus actual allocation masks. Prefix popcount reconstructs exact pre/post frontiers and allocation id. Existing LSQ Block §0/§2, Parent §3.2 remain semantically in force; direct per-entry snapshots are a baseline representation only. Capture accepted Dispatch positions, preserve partial masks, qualify generation/dispatch watermark and one overlapping wrap row. |
| B2 | “rule 2” (00:17). | Distributed generation-qualified WB checks from per-thread live ring state, before every effect, including early producers and buffered events; prove attempt/dest ownership and wrap lifetime. Audit baseline ROB and WB fail this qualification. Judgment: retain committed IO/NC LR/SC completion identities in LSQ so a legal post-retire write is not rejected by the live-ring predicate (I11, Parent §3.3/3.4). |
| B3 | Owner twice asked whether LSQv2 already ruled this. | Premise corrected: LSQv2 Block §3.5(a) #3 and VSQ §3.2 preserve field-major order and chunk-based trap grant/cancel. Existing landing per-uop-rob records inherited drain policy, no extra drain gate. No new decomposition or reorder ruling. Verify coherence of irrevocable older effects and chunk-based survival under LSQ-11; not automatically proved by ROB age. |
| B4 | “rule option 1” (01:03). | Reuse existing MergeBuffer instruction fault record and tagged notification/read through W46 lifetime; Commit owns precise VL/VSTART. Judgment correction: RVV FOF element-zero trap predicate (zeroth segment for segment FOF), later fault truncation even if zero masked; LSQ MergeBuffer §3.4 currently says first active. Fix all dependent clauses at LSQ-11 and compare to upstream golden Sail; no wide CSR payload. |
| B5 | “So like the normal trap or exception, we can keep only one copy of it of one vector load store”, “Yes” (11:05). | Reuse one vector-load instruction fault record for per-sibling alias-old disposition. Keep ordinary allocation ownership; for wholly truncated tail-undisturbed destination do not install new mapping or free old committed mapping, free newly allocated mapping only after repair. Committed RenameMap remains authoritative. Bitmap rather than one flag for all siblings is a judgment necessary for independent sibling outcomes. |
| B6 | “Rule 2” (12:32); instruction-start offset confirmed “Yes” (12:40). | Exact successor BB entry PC for taken, resolved terminal target fallback if not allocated/corrected, no stall on successor allocation; one actual-taken bit. PC offset encodes instruction start, keep size; existing last-halfword stamp and BPU key unchanged (Commit resolve/mispredict and BPU last2 calculations). H4 supersedes forced PC-span BB splits only. |
| B7 | “Fflags should be a separate fip, each class of renamed reg has their own fip. Isn't that”, “Yes” (13:25). | Per-thread FIP per INT/FP/VEC/fflags, accepted maximal walk prefix on all applicable class credits. Free all destinations of each uop atomically, mark reclaimed after acknowledgement, retry suffix; pop FIP only on FreeList accept. Current FIP is mixed-class; class partition and bandwidth must be implemented. |
| H1 | “Agree” (13:28). | Only definitive faults enter single oldest record, resolve same-owner cause/value priority before final completion, exclude killed candidate, unified decode/held/WB reduction. Revocation must squash every suppressed younger fault. Preserve producer provisional replay/FOF state. |
| H2 | “ok, agree” (14:04). | Separate ordinary sticky VS/FS dirty and VXSAT-set from reserved serialized explicit CSR/config/fence/xRET, LSQ vector effect and Commit-generated interrupt/trap paths. Derive ordinary FS from FP/fflags destinations, keep VS/VXSAT bits; verify destinationless effect and successful VSTART reset path. Architectural explicit CSR writes/clears at Commit, not speculative WB. |
| H3 | “agree” (14:26). | One persistent per-thread serialization owner blocks younger Rename until post-retirement action and required redirect/invalidation acknowledgements. Retain live actions across ROB retirement, cancel speculative killed owners, preserve ordinary LSQ fence rules. Rename §2 already requires stop; extend lifetime and conformance. |
| H4 | “can we not change BAC, instead has has a small pc base buffer to record the base if the offset overflows” (14:42); “then I think we need to stop dispatch when the pc base buffer is full” (14:47). | Supersede forced compression BB splits, keep real BB index, independent shared overflow PC-base buffer, parameterized credit-controlled admission. Actual uops only reserve bases; when next needs new base and none is available stall before its ROB acceptance; existing-base prefix proceeds. Preserve immutable origin independent of mutable FT base. No NOP placeholder added for this problem. Worst-case N bases for N live slots due to absorbed gaps; depth and selector are priced, not fixed by the ruling. |
| H5 | “Each instruction carry valid bb idx is already a requirement. We can have assertions make sure the probe PC is aligned with the derived PC from bb row” (14:53). | BACv2 §5.2 mandates a real reachable anchor; remove occupied-slot BB-valid. Assert exact reconstructed functional PC equals independent original probe for both base paths. Qualify BB and base lifetime, including boot/fault/empty-ROB paths and buffered consumers; probe never functional. |
| H6 | “I would prefer rob entries are 2^n so modulo is simple” (14:55). | Equal static per-thread power-of-two capacity at least eight, shared partition descriptor, per-thread committed base/boot checkpoint. 128/256 study replaces 192; reference executable unchanged. Explicit judgment: restrict equal active partitions to compatible power-of-two configuration or provision unused partitions. |
| H7 | “Does lsq spec require this rob bit? I guess not” (14:58). | LSQv2 I11 explicitly says no head-authorization output for device load; Parent §3.3 has SC/placeholder walk, §3.4 publishes slot-only head. Remove head_release; publish live qualified head and derive actual VSQ/VLQ allocation from B1. LSQ classifies and generates required notification. No slot-only SQ-first match; non-spec authorization differs from irrevocable post-commit access. |
| H8 | Owner asked “What's next?” after premise check (15:01). | Already in Rename spec: exact prefix capture, surviving checkpoint selection, checkpoint-relative replay. Conformance gate 1P/2G/2H; remove has_ckpt/ckpt_id, table owns lifetime. No separate fresh design ruling claimed. |
| H9 | “Yes” (15:02). | One accepted-prefix transaction across all Rename resources; map, scoreboard, reservations, trace tap, countdown, expansion only advance for accepted prefix. Retry unaccepted suffix unchanged. Use registered credits/reservations and price critical path. |
| H10 | “Yes and Put a per wb buffer to hold the wb events to ease the back pressure” (15:05). | Per-WB event buffer, explicit accept mask, fair retry, validated exactly-once effects. Commit also one accepted retirement transaction. Buffer depth and bank status bandwidth qualified, not ruled. |
| M1 | “Ok agree” (15:07). | Repurpose unused IndirectCond encoding for combined ReturnAndCall (RAS pop then push) in supported RISC-V; retain three bits. Decode currently loses call when return is also true. Sweep all frontend producers/consumers when implementing; no conditional indirect opcode in supported ISA. |
| M2 | “Leave this as a open questions for lsq,” (15:23). | Deferred to LSQ-10: existing §2.1/§3.5(a) eight-uop data-register contract vs current Decode max(data LMUL,index EMUL) and up-to-64 indexed segment chunks. Example NF=8, LMUL=1, SEW=8, index EEW=64 gives eight data regs and eight index chunks. No design choice between operand spanning/streaming and altered decomposition. Do not reject ISA-legal instructions merely due capacity. Full vector qualification waits for closure. |
| M3 | “Agree” (15:23). | Explicit retirement observation event, reconstructed functional PC, register/CSR effects, trap/interrupt, partial vector and FOF outcomes. Independent original PC probe assertion; never use it for functional PC. |
| M4 | “Isn't that already has solution in spec?” (15:33). | Corrected premise: ADR-0012 already names direct bank/row, banked window and narrow read views; Rename spec bounded walks. Keep as a conformance/measurement obligation, no full-ROB associative realization. No fresh design decision. |
| L1 | Documentation/config reconciliation by judgment. | Correct stated packed tag width and stale sibling range implementation status; defer executable configuration/width assertions and stale source comments to ROB-1 implementation. |

## Storage and design consequences

Original table 50 bits; add actual_taken (B6), remove BB-valid (H5) and
head_release (H7): **49 + S**, where S is the PC-base selector width.
Reference encoding 0 selects immutable BB origin and 1..P selects one of P
per-thread overflow bases, S = ceil(log2(P+1)). Choosing the exact selector
encoding and depth is an engineering judgment for the experiment, not an
owner-set depth. P=7 is an example, not a default. PC/control uses 20+S,
mapping 24, status/sticky effects five. Separate row frontier sidecar at
VSQ128/VLQ120: 9+9+8+8=34 bits/eight slots, 4.25 bits/uop before shadows,
valid/dispatch state and ports. Shared storage costs and timing explicitly
include base buffer, immutable frontend origin and successor metadata,
FIPs, WB buffers, vector/shared fault/serialization and all port/overhead
structures. This is not an area estimate and cannot be compared as a
standalone 49-bit figure to the audit's 70-bit conservative estimate.

## Semantic sweep / changed and retained sites

Swept compact-PC/BB span and anchor validity, ROB depth/partition,
frontier snapshot and head authorization, WB/reclaim acceptance,
fault/serialization/CSR, vector expansion and branch classification
across ADRs, plan, queue, operative specs and historical records.

- ADR-0014 is the proposed mechanism home; its previous proposal is
  explicitly superseded, with the earlier landing record and audit preserved.
  ADR-0012 physical organization, plan phase 5E and ROB-1 now reference the
  revised experiment without overclaiming qualification.
- ADR-0005 corrects packed producer tag documentation (12-bit packed
  representation from two generation plus ten index bits in types.rs).
  Distinguish logical tag width derived for a configuration from fixed
  baseline packed representation. ADR-0011 updates stale sibling matching
  status using VectorLSQ range join. The types.rs 14-slot comment versus
  actual 15 and cross-block width validation remain ROB-1 implementation work.
- LSQ-10 is owner-deferred vector expansion question. LSQ-11 is
  vector fault/FOF conformance including first-active discrepancy and exact
  effects. This is an open-work queue, not a second design decision.
- Deliberately unchanged baseline: LSQv2 Block/Parent/LoadQueueReplay/
  PhysicalStoreQueue/VSQ/VLQ/TestbenchInjection snapshot and head
  interfaces; Block and MergeBuffer eight-uop/first-active wording, Parent
  fault lifetime, StoreUnit and LoadUnit ordering. The candidate ADR
  changes representation and qualified interface for the experiment; these
  specifications remain the unbanked reference until ROB-1/LSQ-10/11 land
  the corresponding implementation-ready specification changes. Incorrect
  first-active wording is explicitly tracked rather than silently asserting
  conformance; B3 trap/drain policy must be proved with existing ordering.
- Deliberately unchanged baseline: BPredUnitv2, BTBv2, Fetch, Decode and
  project dictionary branch type encoding and last-halfword predictor
  convention. Combined RAS encoding and immutable base lifetime enter the
  experimental implementation contract; no artificial BB split. Rename
  checkpoint and bounded walk text already supplies the reference contract.
- Historical records, independent audit, existing unbanked parameter
  sources and archived trace-cache grill calculations retain their baseline
  meanings. Do not rewrite prior records/measurements. No Rust, Sail, core
  config, testbench or operative spec changed; implementation/timing and
  reference qualification are deliberately not landed by this documentation
  update. The dependent-site obligations are retireable only when the
  corresponding ROB-1/LSQ work and verification gates close.

## Concurrent-main reconciliation

Before push, fetched current main `4165bca`. Preserved its completed C13
FE-9 checkpoint/trace integration and AMO one-uop carve-out in ADR-0011.
The older 32/192 5E geometry tests in the existing qualification record
remain valid historical evidence but do not verify this changed layout.
The current Decode still has the indexed max(EMUL,LMUL) split and LSQv2
still specifies the eight-uop bound and first-active FOF predicate;
the open LSQ-10/11 follow-ups remain necessary. The compact physical
experiment is now independently queued as ROB-1 so the landed FE-9
record is not reopened or overwritten. No concurrent source/spec edit
was reverted. All source findings in this record are attributed to the
audited or inspected baseline, not claimed as a fresh source audit of
every concurrent implementation change.

## Gates

Documentation-only change. Check generated record index, generated lint,
STE100/reference gates, local relative links and table arithmetic. Verify
power-of-two slot/row/index derivations and shared frontier reconstruction.
Record actual results below. Do not infer RTL equivalence, compiler-driver,
Sail or performance qualification from these documentation gates.

- `tools/run_gates.sh`: PASS. Index 184 records / 45 topics, zero
  unindexed; generated lint PASS; STE100/reference check 18 files,
  zero errors and 136 warnings (no operative spec edits).
- ADR table and relative file links PASS. 49 numeric bits plus one
  parameterized selector; example and row-sidecar arithmetic verified.
- Exhaustive power-of-two reference check (32, 128, 256 per partition):
  9,495,040 live-slot generation comparisons, 83,360 head/occupancy
  states with at most one doubly-owned physical sidecar row, and
  conflict-free eight-slot windows. All 1,048,576 per-queue prefix
  checks over every nine-bit base and eight-bit allocation mask pass,
  including age wrap. These are arithmetic checks, not actual hardware
  identity, shadow lifetime or accepted-transaction proofs.
- `git diff --check`: PASS. Rust build, tests, co-sim and Ratchet driver
  not run for this documentation-only change. Measurement and ROB-1
  implementation gate stay open.
- Rebased on concurrent main `4165bca`: `tools/run_gates.sh` PASS
  (238 indexed records / 82 topics, zero unindexed; generated lint PASS;
  STE100 18 files, zero errors, 189 warnings in the merged baseline).
  Queue and index conflicts reconciled without overwriting FE-9 or
  concurrent records; no operative source/spec changes in this commit.
- Plan checks after rebase: 38/38 unit tests PASS.
