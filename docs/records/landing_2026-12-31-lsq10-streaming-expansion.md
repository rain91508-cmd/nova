---
kind: landing
date: 2026-12-31
topic: lsq10-streaming-expansion
queue-id: LSQ-10
blocks: [LSQv2_Block, LSQv2_MergeBuffer]
supersedes: []
---

# LSQ-10 streaming expansion

Human-ruled (a) 2026-12-31: indexed expansion streams up to
64 chunks, dispatch admission backpressure, capacities
unchanged. Widths derived: uopNum field 6 bits (count-1),
sibling indices 6 bits, sib counters 7 bits, ctx_arrived
64 bits, fault record 95 bits. MergeBuffer floor 8 resident
siblings. Queue LSQ-10 removed; ADR-0014 note conformed.
Code slice owed in deviation chat.
