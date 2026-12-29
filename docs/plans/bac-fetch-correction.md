# BAC and Fetch proposal for late correction and two taken branches

The [spec landing](../records/landing_2026-12-29-fe-1-fe-5-frontend.md)
maps the ten decisions to the current contracts. Start with
[Frontend §2](../spec/block/Frontend_Block_Spec.md#2-parameters-and-configuration)
and the [datapath](#proposed-datapath). The implementation baseline
and experiments below describe Nova `1574908`. Proposed geometries,
thresholds and timing remain subject to measurement.
[FE-1 through FE-5](../queue.md#two-taken-frontend) track implementation.

## Design decisions

**[Selected target B](../records/adjudication_2026-12-29-fe-1-two-taken.md).**
One thread can predict two successive taken branches and insert two
ordered FTs into the FTQ in one cycle. Fetch and ICache remain decoupled.
Fetch can issue up to two requests when resources permit. BAC observes
FTQ capacity independently of current ICache grants. [FE-1](../queue.md#two-taken-frontend)
tracks Fetch bandwidth separately.

**[Selected correction policy](../records/adjudication_2026-12-29-fe-2-early-ftq.md).**
The fast prediction inserts provisional FTs. Fetch can start ICache
requests before TAGE and SC complete. Later predictions can override
the path. [FE-2](../queue.md#two-taken-frontend) includes the cancellation
protocol even with one request port. Remaining details are proposals.

**[Selected confirmation boundary](../records/adjudication_2026-12-29-fe-2-pop-confirmation.md).**
Fetch may buffer bytes or a fault in the PDB while an FT is provisional.
FTQ pop and assembly fill require a confirmed prediction and valid
history row. Confirmation can occur on the same edge as pop. This applies to AB0 and AB1,
including a successor that supplies the last halfword of an instruction.

**[Selected allocation policy C](../records/adjudication_2026-12-29-fe-2-s5-allocation.md).**
In the five-stage mode, S5 alone allocates new BB rows and checkpoints.
S1 reserves FTQ and predictor capacity only. S5 forwards a successful
confirmation to a matching pop without waiting for Fetch readiness.

**[Selected paired branches B](../records/adjudication_2026-12-29-fe-3-paired-direct-call.md).**
Pair direct conditional branches and direct jumps with at most one
direct call in either lane. Returns and indirect transfers remain scalar.
[FE-3](../queue.md#two-taken-frontend) tracks RAS handling.

**[Selected RAS forwarding B](../records/adjudication_2026-12-29-fe-3-ras-forwarding.md).**
A return can use a pending direct call in either lane or a scalar
prediction. Wait if the youngest older RAS effect cannot supply the top.

**[Selected successor source D](../records/adjudication_2026-12-29-fe-4-lookahead-paired-btb.md).**
Store pair information with the BTB. Read it using an earlier block
and register a candidate for parallel prediction of A and B.
[FE-4](../queue.md#two-taken-frontend) tracks implementation and verification.

**[Selected history policy D2](../records/adjudication_2026-12-29-fe-4-d2-direction.md).**
Predict both directions independently and gate the pair on confidence.
Use strong B direction confidence and allow a complete B fall-through.
The D-strict parameters below are an experimental configuration.

**[Selected Fetch organization C](../records/adjudication_2026-12-29-fe-1-banked-fetch.md).**
Read up to two windows from opposite 32-byte banks, with independent
tags and a shared same-page translation for compatible requests.
Predecode and merge adjacent confirmed FTs in order, across prediction
groups when possible. FE-1 remains independent of predictor bring-up.

**[Selected TAGE-SC bandwidth B](../records/adjudication_2026-12-29-fe-5-sparse-validation.md).**
Validate A's full window and at most one conditional key in B. Keep
the complete L2 BTB windows for both. An uncovered conditional in B's
reachable prefix requires full scalar replay of B. [FE-5](../queue.md#two-taken-frontend)
tracks the predictor changes.

For example, a branch at 0x1004 (32 bits, key 0x1006) jumps to 0x2020.
A compressed branch at 0x2024 jumps to 0x3000. The two FTs are
`[0x1000,0x1008)` and `[0x2020,0x2026)`. The next group starts at 0x3000.
A second taken bit at 0x100a would be unreachable. The second lookup must
use 0x2020 and the history after the first FT, even when the two branches
are in the same loop.

## What the current frontend can do

| Boundary | Observation and consequence |
|---|---|
| [Geometry](../../src/cl/params.rs) and [core](../../src/cl/o3_core.rs) | The core uses eight instruction lanes, 32-byte windows, 16 halfword keys, eight FTQ entries, eight prefetch data buffer (PDB) slots and a 16-instruction Fetch queue. The baseline produces one FT per cycle under the [M7 decision](../records/landing_2026-12-27-m7-8-maxftpercycle-scope.md). |
| [BAC](../../src/cl/bac_v2.rs) and [transport](../../src/cl/bpred_unit_v2/transport.rs) | Stage 1 advances lookahead. The due head finalizes in order into a held record. BAC advances its committed PC on FTQ insertion. A mismatch repairs L1 and retries the head. The current finalize assertion requires the provisional triple to survive unchanged. |
| [BPU](../../src/cl/bpred_unit_v2.rs) and [TAGE](../../src/cl/tage_v2.rs) | TAGE has three register boundaries before fourth-cycle vetting. L1 direction uses all 16 banks. One full TAGE window reads 16 of 32 banks in each of nine arrays. The top composes one BTB bank at each level. Two arbitrary independent windows cannot both use these ports. |
| [FTQ](../../src/cl/ftq.rs), [Fetch](../../src/cl/fetch.rs) and [ICache §5](../spec/block/ICache_Block_Spec.md) | One pending insert, one request cursor, one ICache request per cycle, one PDB fill/pop and one AB0 walk. AB1 supplies a sequential tail or a later head. A 512-bit response container carries the requested window. A second usable window needs its own contract. |

**BTB capacity check for costing.** [BTBv2 §2](../spec/block/BTBv2_SubBlock_Spec.md)
counts 4,096 L1 windows. The [frontend type](../../src/cl/frontend.rs#L215)
and [single instantiation](../../src/cl/frontend.rs#L436) select one bank
with [16 sets and four ways](../../src/cl/params.rs#L226).
The [bank arrays](../../src/cl/btb_bank_v2.rs#L192) hold one tag and one
16-slot window per set and way, or 64 tagged windows. The declared
`BTB_WINDOWS` factor does not appear in these dimensions. Check actual
capacity separately from the [geometry defaults](../records/landing_2026-12-28-frontend-bpu-geometry-defaults.md)
before extrapolating any per-window addition.

### Baseline checks before comparing accuracy

1. [Frontend composition](../../src/cl/frontend.rs#L260) passes `TageV2CL<4>`.
   The [first generic](../../src/cl/tage_v2.rs#L402) is table size. The
   [specified size](../spec/block/TAGEv2_SubBlock_Spec.md) is 1,024.
   A standalone probe built from the locked release library instantiated
   `O3CoreBareMetalTb<true, 4, CPRED_GSHARE, CPRED_TAGE>` and read
   `frontend.l2_cpred.as_tage()` through the configured handle. It found
   eight tagged tables of four entries each and four base entries.
   The assertion for 1,024 entries failed before any workload ran.
   Use the default geometry independently of the four-cycle latency. Test
   two different indices equal modulo four through the composed frontend.
2. Tie acceptance to **both** the predictor and transport. Today the BPU
   checks its in-flight count and registered stall, then conditionally calls
   `tage_window_at` but unconditionally calls transport accept. Exercise a
   full TAGE pipe on the first blocked finalize. No accepted window may lose
   its TAGE result. TAGE assigns a sequence number and transport uses a
   wrapping slot, so equality of those existing IDs cannot establish identity.
3. Check two independent training issues. The composed resolve constructs
   `use_snapshot: false` even for terminals. The refusal leg counts a failed
   train after consuming the pending resolve. Also, TAGE drains writes only
   when the entire read stage is idle. [TAGE §4.4](../spec/block/TAGEv2_SubBlock_Spec.md)
   requires per-bank progress and retry. Test a continuous hot loop with
   blocked writes and a terminal in a reused BB row. A biased baseline can
   look like an SC gain.

## Proposed datapath

```mermaid
flowchart TD
  R[Reset or redirect from Commit, Decode, Fetch] --> BAC
  BAC[BAC committed PC and lookahead PC] --> L1[Paired L1 BTB]
  L1 --> A[Fast prediction A]
  L1 -->|for the next accepted group| H[Registered pair candidate]
  H --> B[Candidate B at the saved A target]
  BAC -->|check leader| B
  V -->|invalidate| H
  A --> G{Accept one or two FTs}
  B --> G
  G --> Q[Provisional FTQ entries A and optional B]
  G --> W[Ordered window transport with lane validity and history]
  G --> P[Two L2 BTB windows, full A and sparse B direction reads]
  G -->|accepted RAS effect| T[Pending top per thread]
  V -->|rebuild from survivors| T
  BB -->|push or pop| RS[Registered RAS]
  RS --> RT{Return target or wait}
  T --> RT
  RT -->|scalar return| A
  P --> S[Provider selection and SC partial sums]
  S --> C[Registered corrected directions]
  W --> F{Oldest group finalize}
  C --> F
  F -->|repair lookahead or retry| BAC
  F -->|surviving prefix| BB[S5 row reuse or allocation and checkpoint write]
  S -->|TAGE override| V[Update live FT and truncate younger entries]
  C -->|SC override| V
  V --> Q
  V -->|restart lookahead| BAC
  V -->|cancel younger requests| D
  BB -->|validate existing entries| Q
  Q --> D[Fetch cursor and PDB by transaction ID]
  D --> I[Oldest two requests and same-page check]
  I --> X[Shared translation for compatible windows]
  I --> I0[Bank 0 data and tag]
  I --> I1[Bank 1 data and tag]
  I0 --> Y[Per-window checks and replies]
  I1 --> Y
  X --> Y
  Y --> D
  Q -->|stored confirmation| J{Oldest FT ready}
  BB -->|matching S5 confirmation| J
  D -->|matching bytes or fault| J
  J -->|assembly space| K[Pop FTQ and fill assembly stage]
  K --> L[Ordered assembly and boundary checks]
  L --> U[Eight instruction lanes to Decode]
  L -->|registered resteer| R
  E[IEW resolve through BAC] --> TR[Training with saved prediction metadata]
  TR --> P
```

### 1. Make correction a predictor operation

Keep existing one-cycle, L2 gshare, L2 bimodal and four-cycle TAGE modes
as controls. Give each engine an explicit base latency and optional
one-cycle correction capability. Derive the transport delay and capacity
from that selection. Start with a five-cycle TAGE-SC mode, one group per
cycle when unstalled. A pass-through corrector is a useful latency control.

| Cycle from acceptance | Five-cycle operation |
|---|---|
| N | S1 accepts one or two lanes only with FTQ and predictor capacity. Save the lookup images and insert provisional FTs with stable identities. Advance lookahead. |
| N+1 | S2 reads TAGE and SC for all A keys and zero or one B key. Fetch can request a newly visible provisional window under its own credits. |
| N+2 | S3 selects the TAGE provider and alternate. A changed prediction can override the provisional path. Carry the original token and partial SC sums. |
| N+3 | S4 qualifies the SC override against the latest live prediction. SC can reverse an earlier TAGE override. |
| N+4 | S5 confirms the oldest surviving prefix, assigns rows and advances front history once. Forward each matching final stamp for an eligible pop and assembly fill. Store any unconsumed confirmation. |
| N+5 | Assembly can walk a stage filled at N+4. A waiting FT can pop using its stored confirmation when Fetch is ready. |

This is an unstalled schedule. The four-cycle TAGE control can finalize
at N+3. The new SC stage adds one cycle to confirmation while the initial
request can overlap prediction. Compare with the [Fetch hit timeline](../spec/block/Fetch_Block_Spec.md#L1192).
With request acceptance at N+1, data can return at N+2 and the
ordinary fill opportunity is N+3. SC computes during N+3. S5 can use
the registered SC result at N+4. Same-cycle forwarding avoids waiting
until N+5 to read back confirmation. These are earliest cycles for an
empty frontend. No cycle count substitutes for readiness.

**S5 transfer.** Finalize the oldest live lanes whose required resources
are ready. Include row reuse, checkpoint ports and any terminal side
effects in this decision. Neither Fetch readiness nor free FTQ capacity
gates confirmation of an existing slot. For each candidate pop, select
the stored stamp or the stamp of a successful S5 transfer with the same
live FTQ index and generation. Never forward an allocation candidate alone.
An older confirmed head can pop while a different FT finalizes. In that
case retain the new stamp unless that FT also pops in the accepted prefix.
Pop retires the FTQ slot only. The history row stays live for later
training, squash and commit release.

**Pop and fill rule.** Accept only the oldest contiguous prefix with
all of the following conditions true for each lane.

* The FT survives this cycle's redirects and overrides.
* All predictor stages that can override that FT have finished. The
  final stamp names a valid history row.
* The PDB head for this lane holds the matching live response or fault.
* The destination assembly stage can accept it.

If A is ready and B waits, pop A only. If A waits, neither pops.
Keep a waiting response in the PDB until transfer or cancellation.
An override of A must suppress B even when B's data returns in that
cycle. A predictor override cannot reach a popped FT. Later Fetch,
Decode and Commit redirects retain their own recovery rules.

**Proposed FTQ ownership.** Keep a request cursor and a separate
confirmation cursor. Each S1 insert consumes one FTQ credit until
ordered pop or cancellation. Later stages update the same slot. Use a
separate per-slot validation and correction record so confirming older
entries can overlap new inserts. Count these write ports independently.
A full queue blocks admission but must still allow confirmation,
correction and pop. A provisional entry cannot anchor a squash.

Fetch currently [copies its stamp at request](../../src/cl/fetch.rs#L1032)
and [pops at stage fill](../../src/cl/fetch.rs#L1103). With early requests,
retain the FT token alongside the PDB transaction ID. At fill use the
confirmed FTQ head stamp, including the final end, member mask, target
and row. Keep bytes for a corrected lane when its requested window and
translation context remain valid. Suppress provisional faults, resteers
and Decode delivery. Preserve the existing row requirement for
[Fetch resteers](../spec/block/BACv2_Block_Spec.md#L626).

**Cancellation.** An override retains its own token, truncates the
younger FTQ suffix and cancels dependent predictor work. Reseat the
request cursor at the earliest surviving unrequested FT. Cancel unsent
requests, free killed buffered results and mark outstanding transactions
discarded until their responses drain. Do this before same-cycle
response matching or pop. Never reuse a live transaction ID. If SC
reverses a TAGE redirect, invalidate the replacement suffix too.
Returning to an old PC cannot revive a cancelled token.

**SC experiment.** Use a bounded signed sum as the first design point.
Three 1,024-entry tables of six-bit signed counters cost 18,432 bits
(2.25 KiB) before buffers and routing. Bank by the TAGE key field and
mix the remaining PC with folds of 0, 8 and 20 bits of the saved GHR.
Use a common pre-window image for every conditional of an FT. Budget
a full window for A and a single conditional for B. Gate inactive
reads when the mask arrives in time. Compute two partial sums in parallel with
provider selection. For a first experiment use
`score = sum(counters) + 4 * (2 * provider_counter - 3)`.
The range is −108 through +105, which fits a signed byte. Only a weak
provider (1 or 2) with a disagreeing score of magnitude at least 12 can
flip. Zero counters imply no cold flip. Sweep the threshold and history
lengths. These values are experimental, with no accuracy claim.

Keep the original TAGE prediction separate from the prediction sent to
Fetch. Train TAGE against its raw direction and the resolved outcome.
Train the SC on a wrong prediction or small margin by stepping its three
counters toward the outcome with saturation. An SC correction is never
an outcome. An L1 saturation exemption cannot suppress SC learning.
A simple exact starting point saves four per-row 16-bit maps for raw
direction, final direction, SC participation and low margin (512 bytes
for 64 rows). Recompute indices from the row image and last-halfword key.
Keep terminal provider metadata from the **final** slot. Drop evidence
outside the surviving member prefix. Preserve the original BB history
when the ending FT reuses an existing row. Account for refusal and replay
training atomically before the row can be recycled.

### 2. Replace a complete FT or replay it

Use a shared token (thread, FTQ index, slot generation) across FTQ,
transport and Fetch. Preserve lane order within a group. Stalls hold data, identity and validity together.
Recycle a generation only after killed producers have drained or have
been synchronously cleared. Give the oldest live override priority.
For the same token the later predictor stage wins. A matching final
answer confirms the existing entry without another redirect.

| Event | State transition |
|---|---|
| Reset, Commit squash, Decode squash or registered Fetch resteer | Preserve [BAC §5](../spec/block/BACv2_Block_Spec.md) priority and release ordering. Void affected predictor stages, held results and hints before any younger effect. |
| Empty L2 window | Preserve scalar abstention. A hint alone cannot authorize B. Require independent BTB evidence for the second lane. |
| Same final triple and same history effects | Finalize once. Compare the terminal key, exclusive end and valid target as well as member prefix, conditional pushes and terminal side effects. An equal next PC can hide a different history. |
| S3 or S4 exposes a missing B direction | Cancel B and younger work. Replay from B's start with a full window. Preserve valid A. |
| SC changes an FT with complete direction and direct-target evidence | Re-select over **all eligible slots**, including those after the provisional terminal. Rebuild branch ownership, masks, terminal metadata and history. Patch this FT in place, kill dependent younger work and restart lookahead at its successor. Preserve older FTQ entries. |
| Structural BTB disagreement, newly exposed indirect or absent evidence | Use existing mandatory repair and retry where applicable. Remove the affected provisional FT and its suffix. Restart from its exact start. Disable pairing for that attempt. Never require an unchanged SC decision to disappear on retry. |
| No free FTQ entry | Stop new inserts. Permit updates and confirmation of existing entries. With one free entry, admit A alone. |
| Short row or checkpoint pool | Hold confirmation without duplicating side effects. A confirmed A can stand while B waits. |

A change to A's target or history invalidates B. A change to B retains A.
For an early override reconstruct lookahead from the lane's saved
pre-image plus its corrected pushes. Include speculative effects of all
surviving older lanes. Retain enough path information to reconstruct
the full TAGE path, not just its folds. One option is a shared circular
history with a saved pointer per lane and space for unconfirmed pushes.
Restart at the corrected successor. Inhibit younger inserts in the kill
cycle. Advance committed BAC PC and front history only at ordered
confirmation. Keep boundary replay scalar and retain suppression through
provisional insertion and retry until confirmation or cancellation under
[ADR-0004](../adr/ADR-0004-frontend-boundary-replay.md).

Example with a provisional taken branch at slot 3 and a direct jump at
slot 9. If SC clears slot 3, slot 9 becomes terminal. The conditional
push is zero and the jump pushes no direction. A previously predicted
B at slot 3's target is invalid. Flipping only the taken flag would lose
the jump and leave the wrong path in flight.

### 3. Predict two linked targets without two serial lookups

**Selected successor source D.** [TAGE stage 1](../spec/block/TAGEv2_SubBlock_Spec.md#L235)
forms indices and folded history. B needs A's target and history prefix
early enough to perform that work. Producing two provisional FTs by the
end of S1 alone does not establish that both can reach S5 together.

| Option | Data available to B | Hardware and timing cost |
|---|---|---|
| A. Separate table indexed by the current group | Read alongside A's L1 lookup. Return both predicted targets by the S1 edge. | 1,776 bytes for 64 entries. A dependent B index calculation and L2 probe after this read risk the S1 budget. If pipelined, account for B verification one cycle behind A and contention with the next group. |
| B. Separate table indexed by the previous group | Read during the previous group's S1. Register a candidate for this group. Check its tag against the current start PC and short GHR. | Same table plus one 222-bit output register and six feedback index bits per outstanding group. Start B's index work in parallel with the tag check. A tag miss or absent predecessor gives scalar service. |
| C. One successor descriptor in each L1 BTB window | Reuse A's tag and target. Match the start offset and terminal before accepting B. | An example adds 99 bits per window, or 792 bytes for 64 windows and 49.5 KiB for 4,096. The L1 way and target selection precede B's lookup. Replacement and refill now affect pairing. |

**D. Lookahead paired BTB.** The table above retains the alternatives
for comparison. In the first experiment the owner is the L1 window of
the previous accepted group leader P. During P's S1, read the ordinary
BTB window and its descriptor for a possible A→B→C chain. At the next
issue compare the registered leader tag to A's actual start. Start B's
index work speculatively from the registered A target and prefix.
Simultaneously read A's L1 window for the following group. Even when
P paired, only its leader supplies this lookup. Do not add an L1 port
for P's second lane. Retaining the full 222-bit format
costs 1,776 bytes over 64 windows plus the output register. A single
descriptor per predecessor window can experience conflicts between
different start slots or paths. The 99-bit estimate for C assumes
that A's own entry supplies A's target and tag. It does not apply to
this experiment. The paired BTB trace study below compares tag choices.

Hold the registered candidate across backpressure. Discard it on
correction, redirect, context change or invalidation of its source.
Start scalar after restart until a fresh candidate arrives. A hit in
the previous window alone cannot authorize B. Check both the current
leader and the live prefix. Train only a still-matching owner. Carry
its set, way and incarnation to feedback. An eviction or refill that
changes the owner must invalidate old feedback even on a tag match.
Size generation fields against the maximum feedback lifetime or drain
before wrap. Test consecutive groups P→A/B→C/D and correction while held.

For C, remove the 63-bit PC tag and one 64-bit target from the 222-bit
format below and add a four-bit start slot. All sizes exclude ports,
alignment, update buffers and routing. A and B assume one read per
cycle and a buffered training write. For B, retain the candidate across
a hold. Discard it on redirect or correction. Update the exact index
that supplied the candidate, including when a group contains two FTs.
A registered hint avoids a serial lookup. Check tag, bank selection,
history alignment and steering against 8–10 FO4 before claiming timing.

**Proposed descriptor format.** Each entry describes a previously seen direct A→B→C
chain. Store the tag, both terminal slots, the two targets, up to one
conditional key per lane, its outcome and confidence. Limit training to
short pairs of at most eight instructions in total. Exclude split
instructions and active replay. Encode the call lane as none, A or B.
Validate the call type along with each target. Learn length
and control information from the actual instruction stream and confirm
outcomes at resolve. The descriptor supplies provisional evidence only.
Keep existing L2 validation and S5 ownership of history rows.

* For a tag with the next leader PC and six GHR bits, use a 63-bit PC,
  two full targets, two four-bit terminal slots, two six-bit conditional
  descriptions, six history bits, two confidence bits, two call lane
  bits and a valid bit. This costs 222 bits per entry or 1,776 bytes before alignment and ports.
  Use the selected lookup schedule above. A late or missing hint gives
  scalar service. Keep the lookup off A's response path.
* Use the hint to launch B at A's predicted target in parallel with A.
  Compute B's GHR and folded path from A's **hinted** prefix. For one
  conditional this is one direction shift and one 10-bit path insertion.
  Zero conditionals pass both histories through. A's observed prefix and
  target must validate both. Never index B from the pre-A image by default.
* A uses the usual L1 gshare. D2 predicts B's conditional direction
  with the post-A history and the registered key. The proposed small
  table avoids a second 16-bank L1 read. Validate B against a real L2 window
  and TAGE-SC. Split the L2 BTB by address bit 5. Each 32-byte window
  visits eight consecutive four-byte groups and the same groups XOR 16.
  Opposite bit 5 gives disjoint sets of 16 banks in each TAGE array.
  The selected full A plus sparse B path reads at most 17 keys
  across nine TAGE arrays and three proposed SC tables. Share
  bank arbitration with training and allow a forced write to suppress B.
  Charge the extra result routing, fold logic, comparisons and bypass.
* On a fast A mismatch cancel B before it steers if timing permits. If
  already steered, kill younger work and restart from A. On a B miss or
  conflict keep A and run B once on the full scalar path. A persistent
  bad hint cannot force a loop. A wrong C after a valid B only invalidates
  work after B when B's complete new decision is available.
* A can close a reused row. A surviving B after a taken A starts a new
  row. Allow up to two S5 row and checkpoint writes, with B's pre-image
  equal to A's post-image.
  Build two lane records in one held group. Use per-lane valid bits and
  stable IDs. A pair cannot produce two terminal keys in a single row.
  Release, training, squash and replay remain per row. Use a two-wide
  allocator with registered free IDs, avoiding two serial free-list scans.
  The candidates do not reserve pool entries. If S5 can finalize only
  A, retain B for the next transfer without repeating A's effects.

**Call handling.** A direct call is a JAL with link register x1 or x5.
If both lanes call, keep A and start the next prediction at its target.
Apply the same scalar fallback for an ineligible B. A surviving call
pushes `key + 2` once at S5 and records the [RAS checkpoint](../spec/block/RAS_SubBlock_Spec.md#L90)
on the calling row. A B-only override preserves A's call. An A override
that invalidates B removes B's pending call. Holding B after A finalizes
must never repeat A's push. A stalled call cannot confirm without its
RAS checkpoint.

**Younger return, selected policy B.** The [S1 lookup](../../src/cl/bpred_unit_v2.rs#L1604)
uses the [registered RAS top](../../src/cl/ras.rs#L139). In the proposed
pipeline an unstalled call at N pushes at N+4. Its address is visible
in the registered stack at N+5. A scalar return at N+1 through N+4 can
therefore see stale state. Backpressure can extend this interval.

Select by the youngest live older RAS effect of this thread.

| Effect still absent from the registered RAS | S1 scalar return |
|---|---|
| None | Use the registered top and existing empty-stack rule. |
| Direct call, scalar or paired | Forward the calling lane's `key + 2`, including the S5 push cycle. |
| Pop, indirect call or uncertain effect | Hold the return and younger work. Let older S5 transfers proceed. |

The bypass changes no stack or checkpoint. Insert a pending pop only
when the return is accepted. On a wait, hold before S1 admission so
no FTQ credit or history update repeats. A newer direct call hides
an older pending pop. If the newer call is removed, the pop again
requires a wait until visible. An older S5 push cannot clear a younger
effect. A new accepted effect takes precedence over clearing the old one.

**Proposed implementation.** Keep a registered two-bit selector
(stack, forward, wait), a 64-bit return address and the owning live
token per thread. Reuse the transport identity, including generation.
Update from accepted lanes and matching S5 transfers. Avoid a search
across in-flight groups on the normal return path. Give squash and
correction priority, discard affected dependents and rebuild from the
surviving pending lanes after same-edge S5 transfers. Include a changed
terminal on a retained token. On a full redirect wait for normal RAS
recovery. Inhibit a dependent restart until the selection is valid.
Measure rebuild latency and the S1 target mux against the timing budget.

### Slow predictor bandwidth for paired groups

**Selected policy B.** D2 limits the predicted conditional prefix per FT.
A later override can expose additional conditional branches. The
[current builder](../../src/cl/bpred_unit_v2.rs#L358) generates all
16 halfword keys even when only one conditional contributes history.
The [bank function](../../src/cl/tage_v2.rs#L258) places opposite
bit-5 windows in disjoint banks. The following peak counts assume
the intended 32 banks, eight tagged arrays plus base and three
proposed SC tables. Each count is a table-cell read, not a port count.

| Validation | Peak TAGE reads / cycle | Peak SC reads / cycle | Consequence |
|---|---:|---:|---|
| A. Serialize B behind A | 144 | 48 | One full window per cycle. A pair needs two service slots. B can slip beyond S5 and contend with the next A. |
| **B. Full A and at most one predicted conditional key for B** | 153 | 51 | One additional provider selection and SC result. An incomplete B requires scalar replay. |
| C. Two full windows | 288 | 96 | Up to 32 selections and SC results. Exposed B slots have evidence if both windows were read. All banks can be busy. |

For B, retain both complete L2 BTB windows. Launch the registered B
key using A's hinted prefix. Validate the key against B's L2 members.
Check a non-taken outcome all the way to the new terminal or window
end. An uncovered conditional in the required prefix, including one
exposed by S3 or S4, blocks B confirmation. Keep A if valid, discard
B and its suffix and restart from B's original start with a full scalar
lookup and pairing disabled for this attempt. Do not train, allocate
or pop an incomplete B. Apply this check again after each override.
Price per-bank write arbitration, key routing and the second BTB port
separately. Any variant must allow progress for training.

**Validity and refill.** The existing [TAGE result adapter](../../src/cl/bpred_unit_v2.rs#L386)
copies a dense sequence starting at slot zero. The [L2 vetter](../../src/cl/bpred_unit_v2/transport.rs#L131)
then consumes each conditional by its absolute slot and adds it to the
refill mask. A one-element response for slot 9 cannot use that path
unchanged. Carry B's absolute slot, a result-valid bit, lane token
and history identity. Match the full key and live token before use.
Never turn an absent counter into a not-taken vote, a saturation bit,
a provider snapshot or an L1 refill. On incomplete coverage, issue a
full scalar lookup before any mandatory counter repair. Preserve
[BPredUnitv2 §6.6](../spec/block/BPredUnitv2_Block_Spec.md#L777)
for an actual scalar mismatch. The sparse retry is a new case.

**Coverage check.** Filter L2 by start slot and suppression first.
Treat an uncovered conditional as a possible stop. Find the oldest
of those stops, a verified taken conditional or an unconditional
terminal. A missing direction at that oldest stop requires replay.
Later missing keys are unreachable and do not block confirmation.
With no stop, require complete evidence through the window end.
Apply D2 class, suffix and structural checks separately. This avoids
depending on a second serial direction lookup.

For example, B enters at slot 4 and L2 has conditionals at 6 and 9.
The direction result belongs to 6. A taken outcome at 6 hides 9.
If S3 or S4 clears 6, cancel B and all younger work and restart at
B's slot 4 with A's post-history. Never restart at slot 9. If S3
already cancelled B, ignore a late S4 reversal for that token. An
older A correction supersedes that restart. An intact A may confirm
at S5 even when replay waits. Do not repeat A's history or RAS effect.
The [coverage tests](test_bac_fetch_sparse.py) check the first-stop
rule against all assignments of missing directions in short windows.

The [D-strict trace model](bac_fetch_direction.py) reports 2,278
attempts on the nine kernels. Of these, 1,682 have a B conditional
key. On qsort, 34 of the 46 wrong B attempts after a matching A
execute a conditional outside the predicted B key. No other kernel
shows this case. The `extraBKeys` counter checks the executed path
only. It cannot estimate actual S3/S4 replay frequency, since the
trace has no wrong-path L2 records or TAGE and SC outcomes.

### 4. Carry the bandwidth to Fetch

There are three useful implementation points. All preserve the scalar
mode and independent FT stamps.

| Point | Required change | What it can deliver |
|---|---|---|
| Prediction only | Two-lane lookahead, one-lane verification and FTQ drain, small held suffix | Two provisional taken predictions in a burst. Sustainable finalized throughput stays at one FT/cycle. Useful as a cheap experiment. |
| Early paired insertion and banked Fetch (selected consumer) | Two provisional inserts, two in-place confirmations, two banked hit paths and two independent predecodes | Two ordered FTQ inserts can stand even if the cache accepts only one request this cycle. |
| General dual path | Two arbitrary BTB/CPred reads, multiport or replicated arrays, two translations, two target providers and ordered RAS/IPred updates | Wider coverage of arbitrary addresses and branch types. More ports and recovery cases. Even this keeps the eight-instruction limit. |

The spec retains shared linked lists. An alternative experiment
can evaluate a 16-entry circular FTQ for one thread with even and
odd banks by allocation position. Two consecutive entries always land in different
banks, including wrap. Two inserts and up to two independent cursor
advances and pops use ordered prefix counts. Retain row-based squash
and occupancy including pending inserts. Five stages times two requires
at least ten entries before power-of-two rounding under [FTQ §2](../spec/block/FTQ_Block_Spec.md).
Use 16 for the power-of-two constraint. Count transport groups and FT
lanes separately. Five full groups occupy ten provisional FTQ entries.
Those same entries remain occupied after confirmation until Fetch pops
them. Confirmation never reserves a second slot.

Fetch reserves one or two PDB slots and distinct transaction IDs. Keep
eight slots initially, which cover only four cycles at full pair rate.
Bank each 64-byte line into two independently addressed halves.
Two windows in different lines can use different tags with one
translation when their 4 KiB virtual page and execution context agree.
Otherwise issue A and retain B. Never infer the second window from unused response bits.
Require per-request permissions, response and discard accounting.
If only A is accepted, keep B pending without reissuing A. If Fetch
already advanced the cursor for B, its held request and PDB reservation
own the retry. Otherwise B stays at the cursor. Responses can
return in either order. Pop only on ordered stage fill. A younger
fault or late return from a killed path cannot become visible.

Use two parallel length/predecode paths with a registered ordered merge.
Lane A must reach its verified taken end and B must start at that target
before B can contribute. Cap the combined stream by eight and actual queue
space. Keep B's first unconsumed granule when partially used. Fall back to
the existing AB0/AB1 sequential tail path on a split. A fault, false
terminal, earlier miss or replay in A masks all of B. A fault in B
retains older A instructions and seals the queue exactly once. Preserve
the last-halfword stamp and Decode continuity check. This adds a possible
cycle for merge. Compare it against a design that predecodes on PDB fill.

**Timing limits.** Use the [8–10 FO4 stage target](../records/analysis_2026-12-27-timing-findings-fo4.md)
with 5–8 FO4 for logic. A 16:1 target mux alone is about 8 FO4. A
64-bit equality is about 7. Neither a second dependent prediction nor
a tag comparison followed by a full target mux fits that estimate.
Precompute candidate targets and use registered validation. Precompute
positive and negative SC threshold tests in parallel for both weak
provider cases. Stage 4 then selects a qualified override. Check the
adder tree, fold generation, two-row allocation, S5 stamp forwarding,
restart fanout and
Fetch merge separately in timing analysis. The cycle table is a CL
target, with no physical timing sign-off. Budget for banked writes and
measure the one-per-thread training drain in [BAC §5.3](../spec/block/BACv2_Block_Spec.md).
Two branch FUs do not imply two sustained training events per cycle.

## Trace experiment

[Companion script](bac_fetch_pairs.py) measures dynamic opportunities
on single-hart Spike 1.1.1-dev RV64GC commit logs. The measured interval
starts with the first mcycle read and ends before the next read at that
same PC. This excludes boot, printing and tohost polling. It includes
nested timers on Dhrystone. Segment at every aligned 32-byte boundary
and each taken transfer. Infer conditional taken from a nonsequential
successor, so a taken branch to fall-through is indistinguishable from
not taken. Count nonoverlapping pairs greedily, separately for each
column. These are correct-path opportunities, with ideal branch residency.

| Workload | Instructions | FTs | Any taken pair | Direct | Direct, same window | Joint | ≤1 conditional per FT | Opposite banks only |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| qsort | 122,899 | 29,599 | 8,893 | 8,891 | 5,209 | 3,374 | 3,188 | 3,156 |
| dhrystone | 213,019 | 47,003 | 7,500 | 500 | 0 | 500 | 500 | 500 |
| towers | 3,325 | 410 | 34 | 19 | 0 | 0 | 0 | 0 |
| median | 4,653 | 1,379 | 326 | 325 | 0 | 325 | 199 | 199 |

Direct excludes calls, indirects and straddles. Joint also requires an
eight-instruction fit, either a shared window or opposite banks, and no
TAGE bank overlap **among conditional keys actually needed**. This optimistic
case assumes sparse reads. For example a loop visiting the same conditional
twice needs two different history-indexed reads even if it shares bytes.
The last column restricts the preceding one to opposite windows by bit 5,
so full-window reads suffice. This retains 3,156/3,188 qsort pairs under
the limited policy. It bounds ideal FT issue beats saved at 10.7% on
qsort, 1.1% on Dhrystone, zero on towers and 14.4% on median. Different
restricting factors dominate each workload.

**Direct call sensitivity.** The script's `withCall` column repeats the
opposite-bank experiment while allowing at most one direct call in
either lane. Dhrystone rises from 500 to 1,499 disjoint pairs. Qsort,
towers and median remain at 3,156, zero and 199. This is an opportunity
count only. The first three hint columns retain the original baseline.
The fourth applies the selected call policy at confidence two.

**Can a small hint find them?** Each cell below gives correct / incorrect
attempts under the opposite-bank constraint. The cold 64-entry table learns every eligible
adjacent pair after eight correct-path FTs. A changed signature replaces
at confidence one, a repeat increments and an ineligible pair decrements
a matching tag. Confidence saturates at three. The first two columns issue
at two or higher. Correct attempts skip B as the next leader. Wrong
attempts resume at B without simulating a penalty. These are hint errors,
including ineligible pairs, before any fast validation.

| Workload | PC only | PC and six GHR bits | Same history, confidence three | Six GHR bits with calls |
|---|---:|---:|---:|---:|
| qsort | 1,811 / 1,015 | 1,608 / 863 | 1,087 / 465 | 1,608 / 863 |
| dhrystone | 0 / 0 | 498 / 0 | 497 / 0 | 1,493 / 0 |
| towers | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| median | 93 / 122 | 183 / 9 | 174 / 4 | 183 / 9 |

Even with perfect one-beat savings per correct hint, qsort at high
confidence loses the entire benefit if each wrong attempt costs three
beats (1,087 − 3 × 465 = −308). Do not let an unverified hint force
a five-cycle replay of A. Evaluate the cost of **surviving** wrong hints
after fast validation. No simulation here measures IPC, SC accuracy,
cache misses, timing, wrong-path pollution or resolve delay. Four small
kernels are insufficient to choose a production default.

**Current versus previous group.** For this comparison train only at
group starts, including scalar groups. In both cases tag by the actual
current leader and its six GHR bits. `current` indexes with that same
leader. `ahead` indexes with the previous leader and its six GHR bits,
then uses the snapshot read at that earlier issue. The first group has
no such snapshot. Both use 64 entries, confidence two, the same training
delay and the selected call policy. A correct pair skips B for both
issue and training. Counts are correct / incorrect attempts.

| Workload | Current group | Previous group |
|---|---:|---:|
| qsort | 1,597 / 870 | 744 / 417 |
| dhrystone | 1,493 / 0 | 1,493 / 0 |
| towers | 0 / 0 | 0 / 0 |
| median | 183 / 1 | 174 / 0 |

Earlier availability costs substantial qsort coverage. Neither model
charges redirect bubbles or measures the physical read path. Compare
surviving errors after validation before choosing a default. This
experiment does not model the integrated BTB option.

**Lookahead paired BTB (D).** The `paired_btb` experiment models 16
sets of four LRU windows, full window identity and a cold start. Install
a missing window eight correct-path FTs after observing a branch in it.
Only leaders read and promote L1. Save a snapshot for the next group.
Update the preceding leader's resident row eight FTs after the current
leader. Drop updates to a replaced row. Skip B as leader only on a
correct attempt. Use the same opposite-bank and direct-call filters.

| Policy per predecessor window | Extra data for 64 windows | qsort | Dhrystone | towers | median |
|---|---:|---:|---:|---:|---:|
| A. One descriptor, leader PC alone | 1,728 B | 1,415 / 936 | 497 / 0 | 0 / 0 | 93 / 98 |
| B. One descriptor, leader PC and six history bits | 1,776 B | 62 / 23 | 995 / 0 | 0 / 0 | 3 / 7 |
| C. One PC descriptor plus shared history-based enable counters | 1,968 B | 1,449 / 877 | 995 / 0 | 0 / 0 | 143 / 5 |
| Sensitivity only, two B descriptors | 3,552 B | 177 / 90 | 995 / 0 | 0 / 0 | 13 / 8 |

Cells give correct / incorrect attempts before validation. A and B use
two-bit per-descriptor confidence. Train up on a repeat, replace on a
changed eligible pair at confidence one, and decrement on an ineligible
matching context. Two slots replace the least recently positively
trained key. C removes the local counter and history tag. One 214-bit
descriptor per window holds the PC and payload. A shared 1,024 × 2-bit
table learns whether a pair is eligible at the current leader, even if
the descriptor has changed. Hash PC bits 1–10 and 11–20 with the low
six GHR bits. Saturate up on eligibility and down otherwise. Read this
table alongside A's prediction and gate issue at count two or higher.
It adds a read, a buffered update and an enable on the S1 path. It
stores no targets. All sizes exclude alignment, registers, owner
identity, replacement bookkeeping, arbitration and wiring.

With C, 61 qsort errors change A's signature and 816 survive a check
of that signature in the trace. A fast check of A alone cannot remove
most errors. At two lost cycles per wrong attempt, 1,449 correct
attempts cannot cover 877 errors. Measure actual B cancellation cost.
These results model neither wrong-path execution nor real fill timing,
target-pool contention, partial tag aliasing, invalidations or IPC.

**What went wrong in lane B?** On qsort, all 816 C attempts with a
matching A and a wrong B identified B's first conditional at the
correct halfword key. The descriptor predicted taken and the trace
continued past it (`ctxBFallthrough`). In 809 cases B encountered
another conditional in the same FT (`ctxBMoreCond`). These counters
use the trace's next-PC test for direction. They cannot distinguish
a taken jump to the sequential address from fall-through.

Compare a fourth policy for history use. Keep the PC-matched structural
descriptor and use B's conditional key with the post-A history to
predict its direction. A non-taken prediction at a required taken
terminal suppresses the pair. Keep A and process B from its original
start so no later conditional is skipped. One implementation uses
a dedicated 1,024 × 2-bit direction table instead of the shared
eligibility counters. This costs the same raw bits as C and needs
one direction read and buffered training using B's saved index and
actual outcome. Its index depends on A's prefix. Time the history
fold, read and enable separately.

A first control (`dirHit`, `dirBadA`, `dirBadB`) replaces C's enable
table with weakly taken two-bit counters indexed by the predicted
terminal key of B (bits 1–10 XOR 11–20) and ten low post-A GHR bits.
Derive the history from A's predicted prefix. Train on each observed
FT's first conditional after eight FTs. This assumes one training
sample per FT and ignores conflicts. An unconditional B terminal
passes without an enable check. No local confidence gate is active.

| Workload | Correct | Wrong A signature | Wrong B after matching A |
|---|---:|---:|---:|
| qsort | 1,668 | 605 | 1,118 |
| Dhrystone | 997 | 0 | 0 |
| towers | 0 | 0 | 0 |
| median | 197 | 0 | 27 |

The direct substitution admits many more wrong paths in qsort.
Keep C as a control. The [combined history experiment](#history-policy-d)
below adds confidence gating to independent lane directions. The
successor source is settled. The selected history policy is D2.

**Return dependencies.** `return_wait` greedily pairs every eligible
opposite-bank pair with calls enabled. Issue one group per cycle on the
correct path. Include scalar RAS operations. Make each effect readable
five cycles after issue. Count a wait only when a return would observe
a pending effect. The forwarding case handles only a direct call as
the latest effect. Treat a combined pop and push as a return requiring
a stack read. Ignore misses, recovery, stack capacity and all other stalls.

| Workload | Returns | Returns held / cycles waiting | With direct-call forwarding |
|---|---:|---:|---:|
| qsort | 2 | 0 / 0 | 0 / 0 |
| dhrystone | 7,001 | 6,500 / 21,000 | 1,500 / 3,000 |
| towers | 14 | 0 / 0 | 0 / 0 |
| median | 2 | 0 / 0 | 0 / 0 |

Dhrystone accounts for all observed waits. The other kernels execute
only 18 returns combined. The estimate measures exposure to a dependency
in this schedule. It cannot predict speedup or justify a full shadow RAS.

### History policy D

The [trace model](bac_fetch_direction.py) tests structural pairing with
independent directions and confidence gating. D2 is selected. The table
organization and confidence thresholds below are Nova proposals.
Keep the selected lookahead paired BTB, S1 provisional insertion, S3/S4
overrides and S5 confirmation. Only the admission decision changes.

```mermaid
flowchart LR
    P[Registered BTB pair] --> K[Leader and path check]
    A[Current PC and GHR] --> K
    A --> L[A gshare]
    A --> Q[Pair confidence]
    P --> H[Apply hinted A prefix to GHR]
    A --> H
    H --> B[B direction counter]
    K --> G{Admit B}
    L --> G
    Q --> G
    B --> G
    G -->|yes| T[Provisional A and B]
    G -->|no| U[Issue A only]
    T --> V[Check full live windows with L2 and TAGE-SC]
    V -->|B changes| W[Keep A and repair B]
```

**Direction checks.** Compare the current leader to the registered
descriptor. Model A with the [Nova gshare index](../../src/cl/gshare_v2.rs#L77)
and 4,096 two-bit counters over 16 banks, initialized to zero. If A
has one conditional, require its prediction to match the saved path.
Use the predicted prefix to index B concurrently with A. A taken
conditional appends one. A conditional before a jump or call appends
zero. No conditional leaves the GHR unchanged. B uses the same
1,024-counter hash as the direction-only control, now at B's first
conditional key. Both direction tables learn from each FT's first
conditional after the feedback delay. This is a proxy for the L1
checks. It omits L2 fills, later conditionals, port conflicts and actual
pipeline stalls. A late or conflicting check gives scalar service.

**When B falls through.** A taken A always ends its FT. TT denotes a
taken terminal in B as well. A separate result counts a complete B
with one non-taken conditional and a sequential end at the next 32-byte
boundary. Learn each path independently from resolved observations.
Only combine paths for the same A prefix, target and B conditional key.
Reserve a taken-valid bit and a sequential-tail-valid bit. A learned
non-taken path alone cannot supply a taken target. A tail never creates
a RAS operation. A non-taken conditional followed by a known direct
jump or call still counts as TT when that complete path matches.

For either result retain the eight-instruction limit, opposite windows
by bit 5, one conditional per FT, at most one direct call, and no split.
Never terminate B just after a non-taken branch. Require positive
evidence of the complete suffix. If absent, issue A and predict from B's
original start next. In hardware recheck all member slots and the end
against the live L2 window. A missing L2 window cannot prove a clear
suffix. If a second conditional appears, repair B or replay it scalar
before confirmation. Keep the correct A. A sequential B with a not-taken member ends its BB at the window
edge. Its zero direction bit and path key still count. Only a
member-free continuation can keep the BB open.
This also needs the normal code invalidation and owner lifetime checks.

**Confidence.** Read C's PC/history counters alongside the direction
checks. The basic gate learns if the resolved group was eligible.
The feedback variant instead rewards a complete correct prediction
when a descriptor matched, including the end, branch types, targets
and conditional prefix. Compute the candidate even when the confidence
gate refuses issue. This lets it recover. A weak or incompatible
answer counts against confidence. With no matching descriptor bootstrap
from eligibility. Carry the would-be answer and table index to feedback,
including suppressed attempts. Associate a suppressed attempt with the
next scalar successor only if A survives. Discard stale or squashed
evidence. Train on resolved instructions, never on an SC guess.

| Experiment | Admission rule | Added payload over the original L1 for 64 windows |
|---|---|---:|
| C, C-3 | Gate at 2 or 3 with A direction check. B repeats the stored TT path. | 1,968 B |
| D-TT-feedback | Gate at 3 with correctness feedback. B must predict the stored path. Only TT pairs. | 2,224 B |
| D-tail-feedback | Also allow a known complete B fall-through. Accept weak direction predictions. | 2,240 B |
| D-strict | Same, require counter 0 or 3 for a B conditional. | 2,240 B |
| D-small | Same strict checks with 512 counters per table. | 1,984 B |

D-strict uses 216 bits per window plus two 1,024 × 2-bit tables.
The extra 272 bytes over C exclude training buffers, registered outputs,
feedback identity and wiring. Budget one extra read for B's direction
and one update stream per table. Up to two direction samples per group
can arrive, so cost buffering, banking or arbitration. Precompute B's
key hash from the descriptor. Run short-history selection and XOR before
the B read, concurrently with A and the gate. Validate timing of the
final veto and FTQ enable against 8–10 FO4. Avoid placing a second
lookup after A's result. A failed timing check can suppress pairing.

**Results.** Each cell gives correct TT / correct sequential B / wrong
attempts. The first baseline above omitted A's fast check. The new
model verifies those raw counts before comparing all policies with
the same A check. The feedback delay is eight correct-path FTs.

| Kernel | C-3 | D-TT-feedback | D-tail-feedback | D-strict |
|---|---:|---:|---:|---:|
| qsort | 935 / 0 / 477 | 436 / 0 / 123 | 370 / 357 / 241 | 197 / 270 / 128 |
| Dhrystone | 993 / 0 / 0 | 989 / 0 / 0 | 989 / 495 / 0 | 989 / 495 / 0 |
| median | 128 / 0 / 1 | 107 / 0 / 0 | 107 / 0 / 0 | 105 / 0 / 0 |
| multiply | 96 / 0 / 0 | 94 / 0 / 0 | 94 / 0 / 0 | 94 / 0 / 0 |
| spmv | 3 / 0 / 10 | 0 / 0 / 0 | 0 / 0 / 0 | 0 / 0 / 0 |
| towers, rsort, memcpy, vvadd (each) | 0 / 0 / 0 | 0 / 0 / 0 | 0 / 0 / 0 | 0 / 0 / 0 |

**What changes the decision.** Give each complete pair one saved issue
cycle and charge an incremental cost per wrong attempt. On qsort,
D-strict gives up 468 correct pairs to avoid 349 wrong attempts versus
C-3. It wins above 1.34 cycles per error under equal costs. With two
cycles charged, D-tail-feedback leads at +245 versus D-strict at +211.
With three, D-strict leads at +83 versus +4. D-small gives +22 at three.
The looser C threshold of two gives 1,430 TT hits and 849 errors.
Giving C the same correctness feedback and threshold three gives 926
TT hits and 471 errors. Simply adding direction checks without changing
confidence training is insufficient on this trace.

| Qsort feedback delay (FTs) | 4 | 8 | 16 | 32 |
|---|---:|---:|---:|---:|
| C-3, net at three cycles | −483 | −496 | −497 | −456 |
| D-TT-feedback | +46 | +67 | +44 | +33 |
| D-tail-feedback | −89 | +4 | −83 | −79 |
| D-strict | +80 | +83 | +16 | +85 |

**Recommendation for the next experiment.** Use D-strict as the first
cycle-model configuration and retain C-3 and D-TT-feedback as controls.
Keep threshold and B strength selectable. D-strict loses many true TT
opportunities. It benefits when a complete sequential B saves work
and mistakes cost several cycles. Qsort's 128 wrong attempts include
82 wrong A signatures and 46 wrong B outcomes. Some A errors may
already cost the scalar machine a redirect. Some B repairs may be
hidden by FTQ slack. Measure the incremental penalties separately at
S1, S3, S4 and Fetch, and count actual useful decoded instructions.
A pair cannot save an issue cycle if the downstream bottleneck hides
it. These are sensitivity calculations. They do not measure IPC, prove
timing or establish Zen 5 behavior.

### Fetch bandwidth study

**Sustained bandwidth and burst tolerance.** With one request per FT,
a stream of two FTs per cycle needs two window services per cycle
on average. A queue can absorb a temporary rate mismatch. It cannot
sustain that mismatch indefinitely. One port can still serve an isolated
pair before S5. With two free PDB slots and no older requests, issue
A at N+1 and B at N+2. Their hits arrive at N+2 and N+3. Both can fill
at N+4 if S5 confirms both and Fetch has two fill paths. The next
walk can use both. If the data path remains scalar, a full pair must
take at least two service cycles even with simultaneous cache replies.

[Scalar Fetch](../spec/block/Fetch_Block_Spec.md#L653) admits one fill
and one FTQ pop per cycle. The walk uses AB1 only for a split and stops
at a taken terminal. [Scalar ICache](../spec/block/ICache_Block_Spec.md#L553)
accepts and resolves one request per cycle. Each request asks for one
32-byte window. A wider bus alone does not increase FT throughput.

**Selected consumer C.** Allow two adjacent, confirmed FTQ entries to
fill two PDB-to-assembly paths. Keep independent stamps and ordered
pop. Predecode both in parallel, then merge into at most eight lanes
after checking the older terminal and successor PC. Permit adjacent
entries to merge even if issued in separate prediction groups. Preserve
the younger remainder. Retain scalar split handling. Maintain two
logical requests and response identities even when sharing array work.

| Cache option | Hit path | Limitation |
|---|---|---|
| One request | Existing lookup plus wider downstream fill and walk | One window per cycle sustained |
| Same line | One translation and tag lookup, select both requested halves, two PDB writes | Different lines serialize |
| Same page, opposite banks (selected C) | Two 32-byte data banks selected by bit 5. Two independent tag reads for different lines. Share one translation result within one 4 KiB virtual page and context when permitted. | Check execute permission, protection and faults per window. Serialize different pages, incompatible contexts, bank conflicts and resource refusals. |
| Unrestricted dual | Two independent translation and tag paths and two arbitrary data reads | Extra ports or replication and more miss and recovery traffic |

Give the older window priority. Retain a refused younger request and
its identity. Do not replay A. A single miss allocator can defer the
second miss. A squash cancels only dependent deliveries and must drain
stale replies. A translation may be shared only if the entire access
is covered and its validity and invalidation checks hold independently.
This changes the current Fetch and ICache interface. Size the response
and PDB write paths for two completions or provide backpressure.
Neither cache arbitration nor same-page checks belong on BAC's S1 path.

**Implementation proposal for C.** The [composed CPU](../../src/cl/o3_cpu.rs#L638)
binds a 4-set, 2-way ICache to MMUCL. The [MMU instruction port](../spec/block/MMU_Block_Spec.md#L199)
accepts one request per cycle. [ICache](../../src/cl/icache_v2.rs#L666)
currently parks one translation per accepted window. This contract
must change explicitly at ICache. Keep the single MMU request port.

* Allocate a translation-wait record with two independent waiter IDs,
  virtual addresses, context and epoch. Use a stable live translation
  ID through the reply. Never free that ID merely because a prediction
  was cancelled. A surviving A must make progress if B is killed.
  Give the older request priority on a partial grant.
* Share only a successful mapping that covers both requests. Rebuild
  each physical address from the mapping and that window's own low
  twelve bits. Check execute permission and all access-specific
  restrictions separately. On a translation fault return A's exact
  result and translate B separately to obtain its own fault address
  and any guest-stage metadata. Never duplicate A's fault tuple.
  On a fence drain stale translation responses, then retranslate
  pending requests under the new epoch before a fresh lookup.
* Opposite halves of different lines still need two independent tag
  reads. One candidate implementation mirrors line tags per bank and
  broadcasts fills and invalidations to both copies. Each data bank
  needs one hit read. Arbitrate refill writes and update replacement
  state in program order when both lookups touch one set.
* Keep A and B completion state independent. Reserve sufficient response
  space or hold a result on backpressure. Coalesce same-line misses,
  retain individual waiter IDs and deliver each window's own bytes.
  With one new miss allocation per cycle, park a second different-line
  miss for a fresh lookup. Never discard an accepted B. A B hit can
  wait in the PDB behind a missing A. Drain exactly one response per
  accepted request, even if Fetch will discard it. Widen both the
  [CPU bridge](../../src/cl/o3_cpu.rs#L681) and the [frontend response path](../../src/cl/frontend.rs#L107)
  to avoid a hidden single-response bottleneck.

**Experiment.** [Hit-only scheduler](bac_fetch_bandwidth.py) replays
D-strict's correct-path groups. Admit a whole group per cycle to a
16-entry FTQ, hold a pair on insufficient credits and confirm four
cycles later. Model eight PDB credits, two assembly slots and an
eight-instruction walk. Issue in order from the oldest two unrequested
FTs regardless of group. A request can fill two cycles after issue
subject to confirmation. Reuse pop credits next cycle. Split FTs are
excluded from merging and charged by their trace instruction counts.
The model omits split-tail timing, mispredictions, wrong-path loads,
faults, misses, RAS waits, S5 contention, predecode merge latency and
downstream stalls. Results measure cycles through the final walk.
They are neither IPC nor measured Nova runtime.

| Kernel | Correct pairs | Same line | Scalar fill and walk, one request | Dual fill and adjacent walk, one request | Same line dual | Same page banked | Unrestricted dual |
|---|---:|---:|---:|---:|---:|---:|---:|
| qsort | 467 | 446 | 30,416 | 29,603 | 29,137 | 29,137 | 29,137 |
| Dhrystone | 1,484 | 0 | 50,508 | 47,007 | 45,524 | 45,524 | 45,524 |
| median | 105 | 0 | 1,458 | 1,383 | 1,322 | 1,279 | 1,279 |
| multiply | 94 | 0 | 3,706 | 3,605 | 3,512 | 3,512 | 3,512 |
| rsort | 0 | 0 | 34,846 | 34,799 | 34,781 | 34,775 | 34,757 |

The remaining four kernels show no difference between cache port
options. Every one of the 2,150 correct D2 pairs uses opposite banks
by construction and shares a 4 KiB page in these binaries. Only 446
share a line. Locality in these small kernels offers no guarantee for
larger programs. Same-line service can still help Dhrystone by serving
FTs from different groups. Restricting the walk to pairs from a single
BAC issue takes 49,024 Dhrystone cycles with either one or two requests.
Grouping the ready stream independently matters.

**Sustained stress.** A synthetic loop alternates 256 pairs of two
instructions per FT at addresses 0 and 96. Both banks can hit in one
page. One request takes 516 cycles for 512 FTs with FTQ depth 16, 32
or 64. The same-page banked path takes 261 including pipeline fill.
At addresses 0 and 4,128 it reverts to 516 while unrestricted dual
still takes 261. Measure page conflicts and actual stalls before
committing to a second translation path.

### Reproduce

Set `BENCH` to the directory containing the built riscv-tests benchmarks.
Use Spike with `dtc` on PATH and Python 3.10 or newer. Run these commands from the Nova root.

```sh
out=$(mktemp -d)
for name in qsort dhrystone towers median; do
    spike --instructions=300000 --log-commits --log="$out/$name.log" \
        -m128 "$BENCH/$name.riscv" > "$out/$name.out"
done
python3 docs/plans/bac_fetch_pairs.py "$out"/*.log
```

ELF SHA-256 prefixes in table order are `57e0f5aed3a6`, `9fb3ed1048e7`,
`ded5869e659a` and `bde6b5436508`. Different binary layouts change bank results.

For the history-policy comparison, append five more existing single-hart
riscv-tests kernels. The additional ELF hash prefixes in loop order are
`38bb1c8e22cf`, `d0060143ac96`, `a3fd55e52597`, `30dcef49492c` and
`14b6be205a83`.

```sh
for name in spmv multiply rsort memcpy vvadd; do
    spike --instructions=900000 --log-commits --log="$out/$name.log" -m128 "$BENCH/$name.riscv" > "$out/$name.out"
done
python3 -B docs/plans/test_bac_fetch_sparse.py
python3 -B docs/plans/test_bac_fetch_direction.py
python3 -B docs/plans/bac_fetch_direction.py "$out"/*.log
python3 -B docs/plans/bac_fetch_direction.py --sweep "$out/qsort.log"
python3 -B docs/plans/test_bac_fetch_bandwidth.py
python3 -B docs/plans/bac_fetch_bandwidth.py "$out"/*.log
```

## Proposed implementation order

[Queue FE-1 through FE-5](../queue.md#two-taken-frontend) stays open.
The sequence below separates functional dependencies from optional
throughput improvements. Keep a scalar reference at each step.

| Step | Scope | Evidence needed before moving on |
|---|---|---|
| 0 | Verify the composed TAGE and BTB geometry. Fix acceptance, snapshot and training gaps found in baseline tests. | Reach all intended predictor entries. Preserve every accepted prediction and resolved update under backpressure. |
| 1 | FE-2. Single FT per cycle, early FTQ, S3/S4 override and S5 allocation. Include Fetch token matching, cancellation and pop checks even with scalar ICache. | A five-stage pass-through corrector matches scalar decisions. Directed flips, reversals and late faults cannot escape into assembly. |
| 2 | FE-3, FE-4 and FE-5. Pair generation, D2 confidence, RAS forwarding, sparse B and ordered two-lane S5. Use a one-request consumer as a control. | Flattened FT stream matches full-window validation at matched decisions. Uncovered B slots replay without changing A. Check training progress and checkpoint lifetime. |
| 3 | FE-1. Dual ordered assembly, then two banked hit paths with compatible translation sharing. | Compare one and two requests with the same BAC. Verify miss and fault independence, fences, split instructions and partial grants. |

Step 3 can proceed independently once the FTQ and Fetch contracts
from step 1 are stable. A cycle model must still evaluate the added
SC stage, D2 thresholds, end-to-end useful bandwidth and timing risks.

## Experiments and decisions

1. **Baseline.** Test table geometry, lossless predictor/transport joins,
   write progress and resolve snapshots. Run the same instruction streams
   on the corrected four-cycle baseline before measuring variants.
2. **Correction.** Compare four-cycle TAGE, five-cycle pass-through and
   five-cycle SC. Count helpful and harmful overrides at resolve, MPKI,
   retry depth, lost issue beats, FTQ starvation, IPC and array activity.
   Test empty L2, both flip directions, a later exposed terminal, valid
   address zero, a blocked result and flush at every stage. Check that a
   full provisional FTQ can confirm its head. Race overrides against
   request acceptance and return. Test S3 changing A, S4 reversing it,
   and a late reply after reuse of the same FTQ index. Check early data
   and fault returns, delayed row allocation, AB1 tail use, and SC
   override on the earliest fill cycle. Assert one pop per accepted
   assembly fill and zero provisional fills. Test S5 bypass with the same
   token, a mismatched older head, a killed lane and no checkpoint space.
   Hold Fetch blocked across confirmation and count exactly one history
   advance for each accepted prefix. Check row reuse with an empty free list.
3. **Pairing.** Compare hint-only, dual finalize with scalar Fetch and
   dual banked Fetch. Count attempted, validated, finalized, requested,
   assembled and decoded pairs separately. Test A-only capacity, B-only
   correction, simultaneous redirect, wrap, reversed replies, a fault
   in each lane, compressed tails, pending training and row reclamation.
   Test calls in A and B, two consecutive calls, B killed by A,
   A preserved across B repair and a return during a stalled S5 push.
   Verify one push per surviving call and no stale forwarding after squash.
   Test a B result at every absolute slot, missing keys before and after
   a terminal, a late correction under a blocked S5 and a replay that
   meets an older redirect. Check that L1 repair sees only valid counters.
   Compare S1 against a reference stack with all live older effects.
   Cover a younger call hiding a pop, two returns, an older push retiring
   under a younger call, a replacement terminal with unchanged token,
   same-edge push and return, S5 backpressure and repeated S3/S4 repair.
   Differentially compare the flattened FT and instruction stream with
   scalar execution at matched predictor decisions. Check architectural
   retirement with Sail and run Ratchet checks before landing.
4. **Remaining decisions.** Size the descriptor and direction tables.
   Implement and verify selected banked Fetch separately under FE-1.
   Keep the existing modes available for comparison.

## Research basis

* [XiangShan TAGE-SC](https://docs.xiangshan.cc/projects/design/en/kunminghu-v2r2a/frontend/BPU/TAGE-SC/)
  and its [BPU overview](https://docs.xiangshan.cc/projects/design/en/kunminghu-v2/frontend/BPU/)
  motivate staged correction and parallel direction prediction. Two
  conditionals sharing one block history differ from Nova's dependent
  A→B history requirement.
### Single-thread precedent

[Yeh, Marr and Patt, §§3.1–3.3](https://hps.ece.utexas.edu/pub/yeh_ics7.pdf#page=3)
predict successive branches of **one instruction stream**. The two-branch
BAC uses one lookup at the last fetch address in the current group. Its
entry can supply six candidate addresses (T, N, TT, TN, NT, NN). The
global predictor considers the two possible histories following the first
branch in parallel. The first result selects the relevant second prediction.
For TT the next fetch addresses are T and TT. The interleaved ICache gives
the older block priority on conflicting requests. The paper's integer
result of 3.0 to 4.2 useful instructions fetched per cycle measures frontend
throughput on SPEC89. It cannot predict Nova retirement IPC.

[AMD’s Hot Chips 2024 slides, pp. 4–6](https://hc2024.hotchips.org/assets/program/conference/day2/24_HC2024.AMD.Cohen.Subramony.final.pdf#page=6)
give the Zen 5 peak of two taken predictions per cycle and two 32-byte
fetch streams. The [Zen 5 Software Optimization Guide, §§2.8.1 and 2.9](https://docs.amd.com/v/u/en-US/58455_1.00)
describes a BTB lookup using an earlier fetch block's address and two
branches sharing a BTB entry (§2.8.1, p. 27). Thus Zen 5 combines
BTB-resident pairs with lookahead. The guide does not identify the
earlier block as Nova's immediately preceding group or specify the
TAGE index schedule. [Mike Clark's interview](https://chipsandcheese.com/p/a-video-interview-with-mike-clark-chief-architect-of-zen-at-amd)
confirms that two-ahead and two-taken can coincide in some cases.

Both branch ends can share a 64-byte line
when the first is conditional. A direct non-call can also pair with a
branch ending in the line containing its target. Shared target encoding
can prevent pairing. The guide limits conventional decode to four
instructions per cycle per thread. The separate op cache can supply up
to twelve instructions per cycle. The published widths do not establish
two arbitrary L1I hits for a single thread every cycle.

### Pair structure and direction

The [Zen 5 guide, §§2.8.1–2.8.3, pp. 27–30](https://docs.amd.com/v/u/en-US/58455_1.00)
describes separate facts about target storage and direction prediction.
Crossing an aligned 16 MiB region prevents a branch sharing a BTB entry.
A conditional with no observed taken outcome is absent from the BTB and
defaults to fall-through. The first taken observation installs a static
taken prediction. A later fall-through makes it dynamic and eligible
for history-based direction prediction. A never-taken conditional does
not advance that global history. This does not establish how Zen 5
selects pairs by history, or that Nova should change its history rules.

AMD's [merged-entry patent, Figs. 2, 5 and 6](https://patents.google.com/patent/US12153927B2/en)
describes recording whether the second branch follows the first branch's
taken or fall-through path. A redirect can add a second branch subject
to location, type and target bit budget. A [second AMD patent, Fig. 6](https://patents.google.com/patent/US11416253B2/en)
illustrates two end offsets, variable-length target fields and static or
dynamic direction states. These are design examples. Neither patent
establishes Zen 5's physical entry layout, pairing confidence policy
or second-lane history image.

For Nova, measure with one active thread. A cached successor descriptor
can supply B’s PC and key even when B ultimately falls through. Compare
that option with the TT-only hint above. Count valid B predictions and
dual ICache grants separately. A data-bank conflict can delay the
younger fetch while preserving a verified B in the FTQ. Predictor bank
conflicts still require arbitration. The opposite-bank policy and SC
algorithm are Nova proposals. AMD does not specify them in these sources.
