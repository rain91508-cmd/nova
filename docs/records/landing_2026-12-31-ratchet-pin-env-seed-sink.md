---
kind: landing
date: 2026-12-31
topic: ratchet-pin-uvm
blocks: [MMU]
supersedes: []
---

# Ratchet pin bump and Env, seed, capped-sink adoption

Branch `mmu-s1-b62`, reset to `origin/main`
`6a03bad42d81ea51abd7f8535ca05ed5d6761dd5` (census
partials). A backup ref of the prior tip stands before
the reset; the prior tip and `origin/main` were the same
commit. This landing is uncommitted. No push and no CI
ran; targeted tests only, the full suite stands with CI.

The ratchet and ratchet-verify pins move together from
`a98b930d9c95d641cb4bee8c7d455d98e1f958da` to
`f9eed09722def02feea420c0bb8be7a4187bb47f`, the ratchet
origin main tip; the lockfile carries the same revision
for all four ratchet crates and no other lockfile entry
changes. The new pin contains the UVM environment
composition, seed discipline, and capped-sink work
(`5a090ff`) and, beyond it, formal coverage and
connectivity work and a frontend `copy_from_slice`
deref-coercion change. No DUT code changes.

## Adoption in `tests/mmu_uvm.rs`

- Environment composition: the hand-rolled wrapper
  environment (a boxed-agent vector, a manual child
  registration loop, and a boxed-component forwarder for
  every phase) retires. The MMU sub-environment and its
  three agents are children of the framework `Env`, in
  the same spawn order as before, with dotted component
  paths.
- Seed discipline: the scenario seed stays the default
  and the environment seed override now applies on top
  of it, so a regression failure replays from the
  report replay line without an edit to the test. A
  malformed override is a named error. The
  constrained-random scenario draws from the path-scoped
  RNG stream.
- Capped sink: the five monitor logs (data response,
  instruction response, data request, page-table read
  request, and A/D write) move from unbounded vectors to
  capped sinks. The cap has an order of magnitude of
  headroom over every scenario demand count. Overflow
  is a named error at first overflow under the
  sub-environment path and is restated in the check
  phase; no checker evidence truncates in silence.

## Non-adopted and residue

- The CL response sinks in the same file stay. They are
  CL components bound as callees, not testbench
  collectors, so the capped sink is not an equivalent
  replacement. Their fixed-size store still drops
  entries past its capacity without a report; that
  bound stands as named residue.
- The other UVM environments (`icache_uvm`, `l1d_uvm`,
  `pl2_uvm`, `lsqv2_uvm`, `l1d_paired_uvm`) keep the
  hand-rolled environment wrapper, unscoped RNG streams,
  seed constants without an override, and vector monitor
  logs. Adoption there is residue, not part of this
  slice. The pin bump needs no breakage fix in any of
  them: no signature or semantic breakage appears.

## Verification

Targeted suites pass: `mmu_uvm` 16, `icache_uvm` 35,
`l1d_uvm` 24, `pl2_uvm` 20, `lsqv2_uvm` 59,
`l1d_paired_uvm` 3, `mmu_census` 9; no failures and no
ignored tests. The seed override replays a random
scenario under an explicit seed, and a malformed
override fails with the named seed error. Gates:
`tools/run_gates.sh` passes (record gate with the index
regenerated, generated lint, STE100 0 errors).
