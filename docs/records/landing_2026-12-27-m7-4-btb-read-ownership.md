---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: M7
blocks: [BPredUnitv2, BTBv2]
supersedes: []
---

# M7-4 multi-cycle BTB read ownership

Ruling (owner, 2026-12-27): "(a) BPredUnitv2 owns
transport/in-flight, BTBv2 arrays". BPredUnitv2 owns the
multi-cycle transport, the in-flight window records, and
finalize and retry. BTBv2 owns the arrays, window storage,
replacement state, and install agreement evaluation.

Evidence, requested by the owner from the source model: the
source branch predictor unit contains the BTB L1 and L2
instances internally and wires the per-bank request callers
itself. BTB is not a peer block. The sub-block placement in
this spec set matches the source hierarchy. The boundary is
therefore internal: transport state in the parent, arrays in
the sub-block. Finalize and retry also repair direction
counters, a structure BTBv2 does not own.

## Sites

- BPredUnitv2 section 6.6: ownership statement added at the
  head. Transport, in-flight records, and finalize and retry
  are parent state. No transport state lives in BTBv2.
- BTBv2 section 1: the transport reference now states the
  same boundary by reference to BPredUnitv2 section 6.6.
  BTBv2 owns the arrays only, beside its storage, slot
  accounting, replacement, and install agreement statements.
- BPredUnitv2 section 3: "window storage and admission"
  conformed to "window storage and install agreement
  evaluation". Install admission is parent state (section
  6.5); the old wording contradicted BTBv2 section 1.
- Queue M7 scope: multi-cycle BTB read ownership item
  removed. Remaining items stay open.

Sweep: ownership statements in BPredUnitv2 and BTBv2 checked
by occurrence. BPredUnitv2 section 1 already stated parent
ownership of the multi-cycle transport. In-flight record
form (section 4) and the void port consumer statements name
BPredUnitv2 as the record holder. No site places transport
or in-flight state in BTBv2.

## Judgment calls

- The boundary is stated once at its mechanism home
  (BPredUnitv2 section 6.6) and once by reference in the
  sub-block scope (BTBv2 section 1). No third restatement.
- The section 3 admission wording is treated as a
  restatement defect of the same boundary, not a separate
  decision. Admission conditions stay in section 6.5.
