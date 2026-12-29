---
kind: landing
date: 2026-12-29
topic: frontend-two-taken
queue-id: FE-1, FE-2, FE-3, FE-4, FE-5
blocks: [Frontend, BACv2, BPredUnitv2, BTBv2, CPredv2, TAGEv2, RAS, IndirectPred, FTQ, Fetch, ICache, MMU]
supersedes: [landing_2026-12-27-m7-8-maxftpercycle-scope.md]
---

# Two taken predictions, early FTQ insertion and independent Fetch width

The owner answered “yes, go” to consolidate the reviewed design
and keep implementation in the [queue](../queue.md#two-taken-frontend).
This changes the universal one-FT ceiling in [M7-8](landing_2026-12-27-m7-8-maxftpercycle-scope.md).
The whole-frontend scope and parity default of one remain.

## Rulings and sites

| Owner choice | Contract |
|---|---|
| [“b, and icache and fetch is decoupled, this can be logged as todo in queue for fetch side”](adjudication_2026-12-29-fe-1-two-taken.md) | Frontend §2 and BACv2 §6.2a allow two successive taken predictions from one thread. |
| [“B”](adjudication_2026-12-29-fe-2-early-ftq.md) | FTQ §§3.1a and 4.5a, BPredUnitv2 §4.6a and Fetch §4.2a allow early requests with suffix cancellation. |
| [“yes”](adjudication_2026-12-29-fe-2-pop-confirmation.md) | FTQ §3.3a and Fetch §4.4 require confirmed facts for both assembly stages. |
| [“rule C”](adjudication_2026-12-29-fe-2-s5-allocation.md) | BPredUnitv2 §6.6a and CPredv2 §4.4 defer allocation and forward successful S5 confirmation. |
| [“B”](adjudication_2026-12-29-fe-3-paired-direct-call.md) | BTBv2 §4.2a permits one direct call in either lane. |
| [“B”](adjudication_2026-12-29-fe-3-ras-forwarding.md) | RAS §4.1a forwards the youngest pending direct call to a scalar return. |
| [“D”](adjudication_2026-12-29-fe-4-lookahead-paired-btb.md) | BTBv2 §4.2a registers pair information from an earlier leader. |
| [“D2”](adjudication_2026-12-29-fe-4-d2-direction.md) | BPredUnitv2 §6.6b checks independent directions, confidence and a complete B suffix. |
| [“C”](adjudication_2026-12-29-fe-1-banked-fetch.md) | Fetch §4.5a merges adjacent confirmed FTs. ICache §4.8a and MMU §3.3 share compatible translations with independent checks. |
| [“B”](adjudication_2026-12-29-fe-5-sparse-validation.md) | TAGEv2 §4.4 reads all A keys and at most one B conditional. An uncovered reachable B key requires scalar B replay. |

[ADR-0009](../adr/ADR-0009-frontend-early-confirmation.md) records the
allocation tradeoff. The [dictionary](../spec/PROJECT_DICTIONARY.md)
defines provisional and confirmed ownership. The [study](../plans/bac-fetch-correction.md)
retains the baseline, diagram, research, alternatives and experiments.

## Engineering choices and corrections

- Frontend §2 keeps scalar defaults and separate mode switches for controlled comparisons. The five-stage pair needs ten lane slots, hence at least 16 power-of-two FTQ entries.
- FTQ keeps shared linked lists. Generation reuse requires drained references. An FT token distinguishes provisional entries without a row. No provisional entry can anchor recovery.
- IndirectPred §4.1 separates the scalar probe from allocation. This extends the same no-S1-checkpoint rule to indirect operations.
- BACv2 §0 requires an FT with a non-taken conditional to end its BB. The study now distinguishes that case from a branch-free continuation.
- TAGEv2 §4.6 and BPredUnitv2 §6.6b give reference counter and confidence rules for reproducibility. Table sizes, thresholds, physical ports and timing need measurement. The owner selected the policies.
- SC follows TAGE by one stage. Data can arrive first. A valid row and confirmation gate pop even on a cache hit. The S5 bypass depends on successful allocation or reuse and a matching token.

## Verification and scope

`sh tools/run_gates.sh` checks the record index, generated-code lint
and STE100 with references. The study tests run with
`python3 -B -m unittest discover -s docs/plans -p 'test_bac_fetch*.py'`.
Both passed, with 11 study tests. `git diff --check` passed.

These checks do not establish cycle-level correctness, IPC, accuracy,
port feasibility or the 8–10 FO4 target. No production implementation
changed. FE-1 through FE-5 stay open. FE-1 can proceed independently
of early-mode bring-up on scalar Fetch.
