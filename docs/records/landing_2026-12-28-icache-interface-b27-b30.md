---
kind: landing
date: 2026-12-28
topic: spec-migration-frontend
queue-id: B27-B30
blocks: [ICache]
supersedes: []
---

# ICache interface B27-B30 code fix

Owner ruled fix as rule 2026-12-28. Nova Rust form.

- B27: fetch request empty size is FT_SIZE 32, not whole
  line 64. Window extract range at most FT_SIZE. Block
  tests whole-line legs re-base to window size 32.
- B28: intake masks plain-int fields to section 3 widths:
  tid 4, cur_priv 2, request size 6, flush type 2,
  perm 3, miss identity log2 entries. Fault fields are
  u16, FaultWidth 16.
- B29: memory response data is Bits 512 full line, upper
  half preserved in test. No ready data field stands on
  fetch or translation structs; ready is callee rdy form.
- B30: no stale VIVT interface file in Nova; translation
  structs carry txn_id, no miss-entry identity.

Tests: cargo test --test icache_v2, 8 passed.
Queue B27-B30 closed, totals 171 to 167 open.
