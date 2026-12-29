---
kind: landing
date: 2026-12-28
topic: spec-migration-frontend
queue-id: B24,B38-B41,B48,B49
blocks: [ICache]
supersedes: []
---

# ICache audit rulings landing

Owner ruled all 20 ICache findings 2026-12-28 under the HW
design guidelines (high FO4 tier) and functional correctness.
Spec, code, and tests land together. Queue closes B24, B38,
B39, B40, B41, B48, B49: 167 to 160 open.

- Timing keep: F9 same-cycle hit response, no registered hit
  stage. F10 phase order stands. F12 miss issue and flush work
  one cycle after allocation or acceptance. F17 one resolution
  per cycle: skid first, then oldest parked, then new response
  skidded depth 1. Victim way is determined at allocation and
  stored in the miss entry. Fill uses the stored way, with a
  duplicate-tag guard.
- Contradiction: F4 producer contract, assertion only, no HW
  check. F13 reserved txn_id is never accepted. F14 range
  flush invalidates exactly the intersecting lines, empty
  range is a no-op. F15 parked entry carries acceptance
  epoch and context; a pre-epoch translation is void on
  arrival and the entry retranslates after flush idle.
  F18 fault address passes through from translation. F19
  issued flag sets only on actual memory send; ready low
  holds the fetch pending.
- Code-ahead keep: F11 response ring depth 36
  (4 miss entries x 8 waiters + 4 TWB), delivery at most one
  response per cycle. F16 every accepted request parks in
  the TWB. F20 protocol violations assert: flush form 3,
  unknown translation identity, flush identity outside the
  translate stage.
- Parameter: F1 no aliasing at any configuration
  (IndexWidth + BlockOffsetWidth <= PageOffsetWidth refused
  at construction); other parameters configurable inside
  their constraints. F2 dead parameters none; construction
  refuses bad geometry, non-power-of-two miss entries, and
  a response ring below miss waiters plus TWB.

Tests: tests/icache_v2.rs 19 passed, including exact range,
epoch retranslate to a fresh physical address, stored
victim, one response per cycle, issued-on-send under ready
low, parked priority, configurable geometry, and assertion
refusals. B13 flush fence fields remain open, separate.
