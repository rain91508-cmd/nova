---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: M7
blocks: [Frontend, CPredv2, IndirectPred, TAGEv2]
supersedes: []
---

# M7-10 shared GHR width

Ruling (owner, 2026-12-27): agreed shared form.
One GHR serves all predictors. The width is 20.
Predictors take views or folds of the GHR.
Path history is a separate register. Its width
is 12.

## Evidence

The checkpoint history image is shared. Consumers
read one checkpoint image. No predictor holds a
private GHR copy. Each instantiated GHR width in
the source model is 20. That set covers gshare,
the L2 conditional stage, and IndirectPred. The
source-spec IndirectPred width 12 has no consumer.
That value is superseded. It does not repair a
migration error. The migration carried it faithfully.

## Landing

Frontend §2 is the parameter home. `GHRWidth`
replaces `GshareGHRWidth` and `IndirectGHRWidth`.
The parity default is 20. The parameter is
parameterizable. CPredv2 §2 and IndirectPred §2
reference the shared parameter. TAGEv2 checkpoint
payload width is `GHRWidth`. Its parity total
stands at 568 bits plus valid.

Queue M7 is landed. All M7 items stand ruled
and landed. Closure re-audit remains. M6 residue
remains. M1 to M4 close after those items.
