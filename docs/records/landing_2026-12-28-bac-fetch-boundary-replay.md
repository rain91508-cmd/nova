---
kind: landing
date: 2026-12-28
topic: spec-migration-frontend
queue-id: B57
blocks: [BACv2, Fetch, Frontend, FTQ, BPredUnitv2, BTBv2]
supersedes: []
---

# BAC and Fetch boundary replay and targeted clear

Spec baseline `77a69f6`. Comparison baseline nova-docs `cfd4e2f`.
This change covers documents. Implementation and physical timing remain open.

[ADR-0004](../adr/ADR-0004-frontend-boundary-replay.md) records the
trade-off between guaranteed recovery and optional BTB repair.
The spec files at the integration parent `286c0f7` match the review baseline.

## Owner decisions

The owner accepted local replay with one-shot suppression ("1 is OK")
and then specified the additional BTB action.

> Add a best-effort targeted clear on a false terminal or taken non-control exit. Give real installs and refills priority, and keep direction training at IEW resolve.

The pre-decode ownership ruling in
`landing_2026-12-28-branch-ownership-predecode.md` remains in effect.
The additional action removes a record. It supplies no branch outcome.
IEW produces the actual result and Commit forwards the resolve through
BAC. A non-control instruction can never supply that result.

## Mechanism sweep

- Fetch §§3.5, 4.5–4.8, 4.10 and 6 distinguish three cases.
  A taken terminal on a 4-byte start replays that PC without emission.
  A taken non-control exit emits once and predicts fall-through.
  Both offer the stamped terminal key for removal. A missed direct
  branch emits once with its direct prediction and clears no key.
  A normal edge straddle waits for the sequential tail. The replay
  case cannot wait for bytes from the predicted target.
- BACv2 §§0.1, 3.3–3.6, 4, 5.1–5.7, 6.1–6.2, 7 and 8.2 cover
  winner priority, retry, anchor identity, the member filter, replay
  lifetime and commit release. Older Commit or Decode winners cancel
  a Fetch request. P0a never repeats the BTB offer.
- BTBv2 §§3.4 and 4.6 define the optional clear. BPredUnitv2
  §§4.1, 4.6, 6.1–6.6 and 7 cover guard, bulk allocation, training,
  L2 comparison and arbitration. The previous global flush cannot
  remove just one key. Release uses the walk of §6.3 throughout.
- Frontend §§0, 4.1–4.3, FTQ §§4.1, 4.5, 4.8 and the dictionary
  conform on cursor, anchor, release and recovery. A pop suppresses
  advance only if it moves the cursor, per FTQ §4.4 and
  `storage_manager_cl.py` 891–899. A valid FT has no slot sentinel.
- Fetch §§3.1–3.4, 4.1–4.4, 4.9–4.14 and 5 cover the unentered
  successor, global response identity, discarded replies, resource
  grants, held beats, fault seal, cleanup and timing. A fault on the
  tail uses the successor row and preserves the instruction PC.
  BACv2 §7.2 now measures visibility. Fetch §5 starts at cache
  acceptance and uses ICache §5 for the nominal response.

## Engineering choices and limits

The replay PC is the suspect key. One bit per thread selects the
exclusive lower bound for one FT. The filter uses a widened slot
threshold. In multi-cycle mode the replay carries one bit and
temporarily holds younger predictions for that thread through
finalized insertion. This trades rare-case latency for simpler retry
state. The two levels filter the same key without editing refill data.

The clear uses the existing bank read and write paths on consecutive
cycles. A conflict cancels the whole offer across levels. A miss at
one level permits a clear at the other. An intervening set write,
flush or same-key install can cancel the operation. The request
cannot guarantee permanent removal. A later refill or install can
restore the slot. Finite tags can alias. The replay bit guarantees
progress past the false boundary even on a dropped clear.

The registered operands feed the resteer sum and the cause's earliest
drain together. The nominal 32-byte window has 16 two-byte keys.
An eight-instruction issue limit cannot cap the predictor reads at
eight. Parallel lane tests and queue isolation keep the cycle contract.
The target add, priority selection, queue lane routing and BTB bank
arbitration still need timing analysis against the high-tier budget.
No new common-case pipeline cycle is assumed.

## Queue and verification

B57 includes the new port and replay work. B58 tracks the observed
0x101c to 0x1024 successor error. B18 retains provider verification.
Both reference caches already extract a sized upper window
(`icache_cl.py` 386–419 and `icache_v2_cl.py` 431–459).
A second offset at Fetch would be incorrect. B14–B17 remain open.
The parity queue gains one issue, from 170 to 171 (14 A and 157 B).

The record index, generated lint, STE100 and reference gates passed.
The eleven-file check reports 138 warnings, down from 252 at baseline.
BACv2 and Fetch have zero warnings. Whitespace checks passed.
Local checks covered all nine stage-state pairs and the membership
formula for every 16-bit bitmap, 16 start slots and both suppression
values. These checks do not simulate the new implementation.

Implementation tests must combine replay with a full FTQ, rejected
predict, L2 mismatch, late response, same-key install, lost clear,
older redirect and reset. Verify a taken non-control straddle clears
the successor slot, an ordinary direct miss clears nothing, and a
valid target of zero remains taken.
