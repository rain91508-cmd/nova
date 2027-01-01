---
kind: landing
date: 2027-01-01
topic: awaiting-disposition
queue-id: LSQ-59
blocks: [LSQv2_LoadQueueRAW, LSQv2_LoadQueueRAR, LSQv2_LoadUnit, LSQv2_LSQParentCL]
supersedes: []
---

# Awaiting-disposition bit separates revoke safety from queued snapshot safety

Human-ruled 2027-01-01, audit blocker 8, reviewer fix 8 accepted after cost review: 1 bit per RAW row (56 bits at parity) and per RAR row (96 bits at parity), one lane release indication, and a per-bank logical-death bitmap broadcast in RAW. No generation ID field and no reuse quarantine.

## Problem

A load pass registers in RAW and RAR at s2 and holds the bare `alloc_id` row index until its s3 fate. A frontier release can make the row logically dead while the pass still holds the id, for example in a forwarding-overflow stall or a long park. The slot then returned through the pending-free drain and a new load took the row. A late `revoke` by bare row and tid freed the replacement registration. The queued-snapshot form stood in RAW. A store queued with `need_check` and bypass masks indexed by row. The named registration died and the row took a new occupant, possibly of the other thread, before P1. P1 rechecked `allocated`, not the incarnation. A stale mask bit could match the foreign occupant, train or redirect from its payload, and displace a genuine victim. Visibility protected a registration against release by the store under check. It covered no other lifetime end.

## Mechanism

Each RAW and RAR entry gains `awaiting_disposition`, set at registration. Logical death and physical reuse separate. A frontier release, a liveness-gate free, a squash mark, or a revoke makes the entry logically dead at once. The slot enters the pending-free mask only when the entry is logically dead and `awaiting_disposition` is clear. No allocation takes the slot in between, so a late `revoke` names the same occupant.

The wait ends exactly once. `revoke` clears both bits and queues the free. The new `disposition_done` call, at most `LoadPorts` ids in one call on the W3 return path, clears only `awaiting_disposition` for a productive fate. If logical death already landed, that call queues the free. If the entry still stands allocated, the later frontier release queues it. A squash kill is a confirmed kill. The mark clears both bits, and the killed pass presents no later call. A same-cycle `revoke` after the mark drops on the dead entry. Reuse cannot precede that cycle. LoadUnit presents `revoke` at replay fates, `disposition_done` at fault, split-partial, and complete fates, and neither call at park entry. The park exit fate presents its row's call.

RAW queued snapshot safety is separate. Each bank forms a logical-death bitmap each cycle from frontier, squash, and revoke deaths. The bank broadcasts the bitmap to its query queue and to P0. The broadcast clears the named bits in every queued `need_check` mask, every queued bypass mask, and every P0 contributor mask before P1. Death wins over a standing bit. A bypass bit binds only to an actual allocation. A Nacked or ungranted request sets none. A P1 selection already made stands under the existing squash annulment rule. The mask clear reaches no selected payload.

## Judgment calls, strikeable

- `disposition_done` as a second W3 return call with the `revoke` payload shape, in place of a fate bit on `revoke`. The two calls keep opposite entry effects explicit.
- Squash mark as the confirmed kill that clears the wait, resting on the killed pass presenting no later call. The same-cycle drop covers the one presentation that can race the mark.
- Death bitmap broadcast to queue and P0 masks in place of quarantine. The broadcast width is one bank row count per bank. Mask clearing was accepted over measured quarantine depth loss on the three-row minimal bank.

## Qualification cases owed

Overflow stall past visibility release, row held, late `data_invalid` revoke frees the same occupant, and a same-thread replacement registration survives. Queued store with `RawBankPorts=1`, selected registration revoked and squashed before P1, row reallocated to the other thread, genuine second hit survives arbitration, zero redirects or revokes name the replacement. Bypass bit on a Nacked request never stands. Park past frontier free, requery matches no self entry, park exit `disposition_done` queues the free. Productive fate before frontier release, slot returns at the release. Squash kill with same-cycle revoke. Minimal three-row RAW bank effective free depth under a stalled pass.

Residue: code conformance and qualification owed deviation chat. No external interface change beyond the W3 return call.
