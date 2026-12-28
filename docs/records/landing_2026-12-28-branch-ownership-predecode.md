---
kind: landing
date: 2026-12-28
topic: spec-migration-frontend
queue-id: B57
blocks: [Fetch, BACv2, FTQ, Frontend]
supersedes: []
---

# Branch ownership: pre-decode control-miss resteer

Status: **landed, uncommitted.** Baseline `664f9ef`
plus contradiction and code/spec-ahead stacks.

Owner ruling, 2026-12-28: "pre-decode control-miss
resteer, Decode owns rest; target check not at
predecode, only control miss".

## Spec

Fetch §4.7 states the mechanism. A control miss has
two forms. One form is a direct control instruction
with no member record in its FT. That instruction is
a BTB-miss direct branch. A leading member is no
control miss. The predictor predicts a leading member
not taken. The other form is a taken exit that is
not a control instruction.

Fetch resteers a control miss. The resteer bundle of
Fetch §3.5 is registered. BACv2 consumes the bundle
in the cycle after the detect cycle. A direct
control miss resteers to the direct target. The
direct target is the instruction PC plus the
sign-extended immediate. That resteer is a taken
prediction for a conditional branch. A taken-exit
control miss resteers to the fall-through PC. Fetch
queues the causing instruction and no younger
instruction from the old path.

No target check stands in pre-decode. Decode owns
target mismatch, branch type disagreement, stream
discontinuity, and indirect branch correction.
Commit owns the retired mispredict squash.

The detect path is about 5 to 7 FO4. An opcode class
compare costs about 5 FO4. A member and terminal
test costs about 1 to 2 FO4. That depth fits the
high-tier usable budget of 5 to 8 FO4. Immediate
extraction runs in parallel with the detect. The
target add runs in the resteer stage. No detect,
add, and compare chain stands in one cycle.

Restatements conform in Frontend §0, §4.2, and §5,
BACv2 §0 and §1, FTQ §4.1, and the project
dictionary. The dictionary gains the resteer term.
The control-miss term covers both forms.

## Queue and audit

New Category B row B57 queues the resteer code fix.
Arithmetic: 169 to 170 open, 14 Category A and 156
Category B. The B51 branch leg conforms. Narrow
direct-control pre-decode stands. Full decode
deletion stands in B51. Audit Fetch S2 and A1
dispositions amend from escalated to the ruling.
