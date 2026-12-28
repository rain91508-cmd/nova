---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: B38
blocks: [ICache]
supersedes: []
---

# Contradiction ICache F4 F13 F14 F15 F18 F19

Status: **landed, uncommitted.** Baseline `664f9ef`.
Owner method 2026-12-27: spec stands unless code form
loses no correctness/observability contract. Conform
F4, F18, F14 end wording; queue B38-B41. Batch
arithmetic 148 to 158 open, 144 Category B.

## F4 size/alignment — spec conforms

Producer always sends size `FT_SIZE`, power of two,
window-aligned (`fetch_cl.py:1268,1286`). Spec now states
power-of-two size and size-aligned address; violation is
protocol violation. No composed loss; B27 whole-line
default stays separate.

## F13 reserved txn_id — spec stands, B38

Ready never inspects identity; reserved presentation
buffers, never clears, port wedges forever
(`icache_v2_cl.py:692-709,860-868`). B38 rejection with
slot clear, legal request proceeds.

## F14 range flush — spec stands, end conforms, B39

Code matches one page-base tag across sets; at parity
geometry only first 256 B of page invalidates, partial
pages over-invalidate, empty range applies once. Spec
exact range stands. `flush_req_vaddr_end` stated
exclusive, code/test form. B39 exact invalidation.

## F15 parked flush epoch — spec stands, B40

Parked entries carry no epoch; allocation stamps current
epoch, so pre-flush parked request installs on stale
translation/permission after flush and after ack. B40
acceptance epoch, retranslate after flush idle. B13
fence fields separate.

## F18 fault address — spec conforms

Translation producers set fault address to translation
request address, guest included; pass-through equals
request address composed. Spec states pass-through,
synthesized fault request address, translation
obligation. No queue item.

## F19 issued before send — spec stands, B41

Issued flag commits from issue stage; ready falling
before forward loses fetch and waiters, ack drain
wedges. B41 issued only on actual send, retry while
ready low.
