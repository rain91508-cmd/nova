---
kind: landing
date: 2026-12-28
topic: spec-migration-frontend
queue-id: B8, B57
blocks: [BACv2, BPredUnitv2, BTBv2, CPredv2]
supersedes: []
---

# Multi-cycle frontend transport seams

The L2 gshare window read returns counter values in request order.
The history image travels with the keys, so a read and any later
counter repair can address the same cells.

The in-flight ring holds provisional windows for the configured
prediction latency. A head becomes eligible to finalize in order.
The finalized skid carries the assigned row and the original FT
shape. An L2 abstention and a matching triple share the finalize
path. A retry discards the provisional ring after both repairs
are accepted. It preserves the older finalized skid. A redirect
void discards both.

Vetting applies the carried start and replay mask to the L2
members. It compares the terminal in absolute slot order and
keeps the unfiltered BTB image for refill. A valid zero target
participates in the triple comparison.

The paired BTB clear carries one key and the optional matched
way from each level. Both selected banks grant the read before
the match is retained. Both banks must grant completion before
either matched record changes. The grant observes the same
bank write plan used for installs and refills. A selected
bank conflict or flush cancels the pair.

The remaining BPU composition must connect the transport to
predictor selection, speculative provider state, finalize row
allocation, and the paired repairs. The default frontend remains
in one-cycle mode.
