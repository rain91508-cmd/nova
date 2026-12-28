---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: none
blocks: [ICache]
supersedes: []
---

# Code-ahead ICache F11 F16 F20

Status: **landed, uncommitted.** Baseline `664f9ef`,
uncommitted stack preserved, stray `=` untouched.
No commit or push. No queue or audit edit. No gates.

Audit: `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md`
F11, F16, F20, all code-ahead. Spec now states the
code mechanism. No code fix is queued by this landing.

## F11 response ring — §4.5

After the fill-answers-waiters text. The response ring
orders generated responses in generation order. Fill
answers precede a same-cycle resolution answer. Delivery
sends one response each cycle. The ring head sends when
Fetch is ready. A fresh response queues behind ring
entries. An empty ring sends one fresh response in its
generation cycle. A fresh response that does not send
enters the ring. Ring depth is the existing
`ResponseDepth` parameter (§2).

## F16 TWB parking — §4.3

Every accepted request takes a TWB slot. The slot is
pinned by `txn_id` and records the acceptance flush
epoch. No cache state is captured. Resolution frees the
slot at the cycle edge, with no same-cycle reuse.
Translation arrival re-runs the full lookup on a fresh
set read. A request that cannot allocate or coalesce
stays parked, holding the translated physical address.
Retry reads the set fresh, with no new translation and
no permission recheck. A parked request is never lost.

Flush epoch: checked against B40 / audit F15 and
`landing_2026-12-27-contradiction-icache.md`. That text
stood in the queue and records only; the spec carried
no parked-epoch rule. One home now stands in §4.3: an
epoch change voids the held translation, physical
address, and permission; a pre-change translation is
void on arrival; retranslation waits for flush idle and
for the void response, then re-runs the full lookup.
§4.7 carries a cross-reference only. B40 remains the
code fix; this landing does not edit the queue.

## F20 unspecified inputs — §3.4 and §4.7

§3.4: exactly one response per translation request. A
response names a live request identity. The reserved
identity names live flush work only. Another identity
is a protocol violation. A flush response outside flush
work is a protocol violation.

§4.7: flush form 3 is a protocol violation. It aliases
no other form. Fence form 3 is a separate field.
