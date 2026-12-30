---
kind: adjudication
date: 2026-12-29
topic: frontend-two-taken
queue-id: FE-1
blocks: [Frontend, Fetch, FTQ, ICache, MMU]
supersedes: []
---

# Select banked Fetch with a shared same-page translation

Human-ruled. The owner answered “C” to the Fetch and ICache
organization choice. Keep Fetch decoupled from the predictor under
the [single-thread target](adjudication_2026-12-29-fe-1-two-taken.md).

Support two ordered assembly fills and an ordered merge into eight
instruction lanes. Consider adjacent FTs independently of their BAC
group. Read two 32-byte data banks selected by bit 5 with independent
tag lookups. Share one translation for compatible windows on the same
4 KiB virtual page. Keep protection checks, fault metadata and response
identities per request. Serialize incompatible accesses. Give the
older FT priority and retain an unaccepted younger FT without replaying A.

[FE-1](../queue.md#two-taken-frontend) tracks the [proposal and measurements](../plans/bac-fetch-correction.md#fetch-bandwidth-study).
The [Fetch audit](audit_2026-12-28-icache-fetch-dual-req.md) documents the alternatives.
Physical tag implementation, buffer sizing and miss arbitration
remain implementation studies. Production code and consolidated
specs remain unchanged.
