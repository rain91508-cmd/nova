---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: M7
blocks: [CPredv2, BPredUnitv2]
supersedes: []
---

# M7-5 CPred table size

Direction (owner, 2026-12-27): the CPred sizes are parameters
for the multi-cycle pipelined conditional branch predictor.
The L2 size seems too small. The size must stay
parameterizable. The parity defaults therefore stand at the
source values, and a sweep can raise the L2 count without a
spec change.

Evidence: the source model instantiates 4096 L1 counters and
8192 L2 counters. The L1 count serves the gshare engine and
the bimodal engine alike. The L2 table exists only with the
multi-cycle transport. The TAGE L2 alternative carries its
own geometry.

## Sites

- CPredv2 section 2: two parameters added. The L1 counter
  count defaults to 4096. The L2 counter count defaults to
  8192. Each count is a power of two. The index width of one
  table is log2 of its counter count. The bank count of one
  table does not exceed its counter count. The bank field
  stays the low index bits, as section 2 and section 4.2
  already state.
- CPredv2 section 2 prose: engine selection and existence
  conditions stated once. The L2 table exists only in the
  multi-cycle configuration. No L2 counter table exists in
  the TAGE configuration.
- CPredv2 section 4.1: table size N now names the counter
  count of the serving table, by reference to section 2.
- Queue M7 scope: CPred table size item removed. Remaining
  items stay open.

Sweep: counter-count and size restatements checked by
occurrence across the frontend set. No other site stated a
CPred table size. The 4096 sites in Frontend and BTBv2 name
BTB entries. The 8192 sites in LSQv2 name queue geometry.

## Judgment calls

- Parameter names follow the existing bank-count naming in
  the same table. The values live in the table only. Prose
  states conditions and derivations, not second copies.
- The small L2 default is retained for parity. Raising it
  is a configuration sweep, not a spec decision. A new
  parity default needs a new ruling.
