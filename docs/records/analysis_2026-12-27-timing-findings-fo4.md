---
kind: analysis
date: 2026-12-27
topic: spec-migration-frontend
queue-id: none
blocks: [BACv2, ICache, Fetch]
---

# Timing findings judged at High tier, 8-10 FO4

Source findings: `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md`,
11 unresolved timing items (BACv2 M2/M9/L1, ICache F10/F12/F17,
Fetch T1-T5). Method: hw-design-guidelines, High tier. Stage
budget 8-10 FO4, register overhead 2-3, usable logic 5-8 FO4.
Estimates are state-to-state, slow form first, fast form on the
critical operators. Equality N-bit is 1+log2(N); a 2:1 mux is 2;
an N:1 mux or barrel shift is 2*log2(N); small RAM is ~5, medium
RAM ~8. This record changes no spec, code, or queue text.

## Verdict table

| ID | Path, spec form (FO4 logic) | Cycle diff code-spec | Verdict |
|---|---|---|---|
| M2 | fullness compare ~4, parallel fanout | ~0, rare refill | code better |
| M9 | bound compare ~4 + AND-reduce log T | 0 at 1 thread, SMT block | spec better |
| L1 | valid OR-scan 1-2 before window RAM 5-8 | 0 common, SMT hold | code better |
| F10 | tag eq 57b = 7, data mux 2, shift ~18 | 0 common, rare +1 | code better |
| F12 | resolve chain 7+7+mux into mem port >15 | +1 every miss, +1 flush | code better |
| F17 | second resolution duplicates full datapath | 0 common, parked +k unbounded | tradeoff, ruling |
| T1 | txn eq 16b = 5, ledger/stage mux 2+6, copy | +1 every response | code better |
| T2 | 8 serial granule extracts, each mux ~10 | +1 empty-queue drain | code better |
| T3 | T walks chained serially in one cycle | 0 at 1 thread, SMT fills T vs 1 | spec better |
| T4 | flags + status priority mux 2-3 | interrupt resume +1 | spec better |
| T5 | commit state to squash clears ~6-9 | -1 redirect cleanup | spec better |

Count: code better 6, spec better 4, tradeoff 1.

## BACv2

M2, code better. The fullness entry test is fanout of one small
count compare already computed for P9/P7/notify; Running-gated
consume adds a 2-bit status equality in parallel with the skid
read. Neither extends the state-to-state path past ~5 FO4. The
divergence is near-unreachable as composed: P9 already stops
generation on FTQ full, and a skid record cannot insert into a
full FTQ. Spec-side pre-issue would need generation decoupled
from FTQFull status, new control for a rare refill saving.
Rare-case rule: keep code form.

M9, spec better. Any-tid readiness AND-reduces per-thread bound
compares; per-tid readiness drops the reduction and adds a
log(T) select, equal or shallower, and per-tid pending slots
already exist. Cost is port arity only. At MaxThreads>1 the
code form lets one stalled thread close generation for all,
a bandwidth-coherence failure in SMT. Latent today, zero cost
to state per-tid. Note the cross-spec inconsistency: BPredUnitv2
spec states any-thread readiness explicitly, BACv2 spec is
silent; the finding is an omission, not only a code divergence.

L1, code better. The ready gate is a 1-2 FO4 valid OR-scan in
front of the window RAM read; it protects the pending predict
buffer from overwrite and avoids a BTB promotion side effect on
a held cycle. Zero common-case cost at one thread. Spec form
(always ready, hist_full reject) needs per-tid pending buffering
to be safe on a second predict in one tick: area for a rare,
SMT-latent case. Rare-case rule: keep code form.

## ICache

F10, code better. Code phases all read pre-edge state and write
next state, so each phase is its own register-bounded stage.
Spec phase order is only equivalent if later phases do not see
earlier phases same cycle; if they do, the chain is tag
equality 57-bit (7 FO4) plus data mux (2) plus window shift
(~18 as a barrel form) plus coalesce CAM equality 64-bit (7),
far past 5-8 usable. Coincident fill/translation divergence is
rare; worst case is a duplicate miss entry and re-fetch, or +1
parked cycle. Merge-point rule: keep code ordering, state the
visibility rule instead of the phase list.

F12, code better. Issuing memory fetch in the allocation cycle
chains translation response, tag compare (7), coalesce CAM (7),
and free-list select into the memory port: >15 FO4 logic. Code
registers the miss entry and issues next cycle from state with
a 4-entry priority encode and address mux, ~5 FO4. The +1 is
on miss latency only; hit path and 1-per-cycle issue bandwidth
are preserved. Flush ack +1 is a rare event. Merge-point and
rare-case rules: keep code form. This is the same shape as the
ruled ICache hit form in reverse: there the same-cycle path was
translation-to-response only; here allocation adds CAM and
arbitration serially.

F17, tradeoff needs ruling. One resolution per cycle meets the
1-per-cycle throughput contract; a second parallel resolution
duplicates tag compare, data mux, window extract, coalesce CAM,
and allocation, plus conflict arbitration: not justified for a
rare parking trigger. But fresh-response priority starves a
parked entry unboundedly under a sustained fetch stream, and
the oldest fetch target blocking while later ones complete is
a coherence failure once parked. The cheap middle form is
parked-priority or round-robin with a skid holding the fresh
translation response, priced at one response register and +1
nominal hit latency only while a parked entry exists. That
spends common-case latency conditionally, so per merge-point
rule it is surfaced for ruling, not silently chosen.

## Fetch

T1, code better. Conforming same-cycle response-to-stage chains
txn equality 16-bit (5), ledger write mux over 512-bit data
(2), head/status decode, and 8-entry stage read mux (6) into
the stage register: 13+ FO4 before setup. Code buffer is a
pipeline skid, the guideline buffering choice for timing
decoupling at full throughput. Cost is +1 response latency,
hidden by lookahead in steady state, visible on refill and
redirect. Note end-to-end: this +1 cancels the ruled same-cycle
ICache hit gain when Fetch is starved; the pair should be
priced together in any future latency work, but neither stage
alone fits High tier merged.

Note (grill 3/3, 2026-12-27): owner reaffirmed the
same-cycle hit under this pricing — parallel tag/data
read, late way-select; a registered stage would stack
+1 on the T1 buffer for +2 refill latency.

T2, code better. Same-cycle walk-to-drain merges up to 8 serial
granule extracts (each a wide mux, ~10 FO4) with dependent
pointer advance, instruction build, queue-head mux, and serial
sequence assignment into the Decode register. No partition of
that chain fits 5-8 usable FO4; the shared queue as FIFO buffer
is the correct boundary. Cost is +1 only when the queue is
empty; throughput is unchanged with entries queued. Bandwidth
coherence holds.

T3, spec better. Code ticks threads sequentially in one model
cycle, chaining T walks and T 512-bit stage fills
combinationally; literal hardware form multiplies the walk path
by T. Spec form arbitrates one walk and one fill per cycle:
priority encode over eligible threads is log(T) depth, and the
shared fetch-width budget already caps assembled instructions
at 8. Latent at MaxThreads=1; spec form is the only form that
scales to SMT at High tier.

T4, spec better. Interrupt resume +1 against trap resume is a
pending-flag clear-dominance asymmetry; conformance is a few
gates on 1-bit flags and the status priority mux, 2-3 FO4, no
wide datapath. Rare events, but symmetry costs nothing and
removes a special case. No timing reason to keep code form.

T5, spec better. Code consumes commit/Decode squash same cycle,
chaining Commit/Decode state through squash priority into clear
enables for both 512-bit stages, ledger, cursor, and shared
queue flush: ~6-9 FO4 and crossing block boundaries, the
longest control path in Fetch. Spec 1-cycle delay registers
are ~5 bits per thread at the Fetch boundary and break that
path cleanly. Cost is +1 redirect cleanup latency on rare
squash events; rare-case rule trades rare latency for common
timing closure. Keep spec form; code form is a timing risk at
High tier for a rare-case gain.

## Summary

At High tier the code form wins where it registers a boundary
the spec merges (M2, L1, F10, F12, T1, T2): each merged spec
path estimates 13 FO4 or more of logic against 5-8 usable.
The spec form wins where conformance is shallow or arbitrated
(M9, T3, T4) and where the spec delay is itself the register
boundary (T5). F17 alone needs a ruling: starvation fairness
against a conditional +1 hit latency. No verdict here changes
spec, code, or queue; dispositions remain owner rulings.
