---
kind: landing
date: 2026-12-30
topic: ratchet-pin-uvm
blocks: [MMU, ICache, L1DCache, PL2]
supersedes: []
---

# Ratchet pin bump and UVM workaround removal

Branch reset to origin main `eadaf3a` (backup ref retained for the
prior tip `65543fc`, whose stack is already on origin main). The
ratchet and ratchet-verify pins move together from
`35d2541283dc218f9b3eb67d1b6185aee77e536e` to
`a98b930d9c95d641cb4bee8c7d455d98e1f958da`, the ratchet origin main
tip; the lockfile carries the same revision for all four ratchet
crates. The new pin contains the tagged-scoreboard epoch and
timeout API and `Ctx::send_one` / `SeqCtx::send_one`, so the
framework-gap workarounds in the UVM environments retire:

- `tests/mmu_uvm.rs`: the fence epoch-kill scenario no longer
  routes through a comparator board because the tagged board had
  no epoch flush. The killed request registers its tagged
  expectation through the normal issue path, and
  `TaggedScoreboard::flush_epoch` drops exactly that entry at the
  fence boundary. The comparator board and its enable flag are
  removed.
- `tests/icache_uvm.rs`, `tests/l1d_uvm.rs`, `tests/pl2_uvm.rs`,
  `tests/l1d_paired_uvm.rs`, `tests/mmu_uvm.rs`: the one-item
  sub-sequence plus completion-flag poll helpers now send through
  `Ctx::send_one`. The ICache present helper returns after the
  tick that applies the combinational acceptance, so DUT state
  checks after a present observe the accepted item; without the
  tick the bank-conflict counter check reads pre-tick state.
- Residue: the ICache reactive peer helper still starts a
  reactive sequence. That is peer-responder form, not a send-one
  workaround, and stays.

API breakage from the pin bump is signature-only:
`TaggedScoreboard::check` now takes `&mut self` (it expires
timed-out entries), so eleven check sites switch from `borrow()`
to `borrow_mut()` across the five UVM environments. No semantic
breakage found; no DUT code changes.

Verification: targeted UVM suites pass — mmu_uvm 16, icache_uvm
35, l1d_uvm 24, pl2_uvm 20, l1d_paired_uvm 3. Full `cargo test
--no-fail-fast`: 940 passed, 2 failed, 1 ignored. Both failures
are the pre-existing pair (`isa_decode` decode_differential and
`read_operand` routing), unchanged by this batch. Gates:
`tools/run_gates.sh` passes (record gate, generated lint, STE100
0 errors).
