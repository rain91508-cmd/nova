---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: M7
blocks: [BACv2, Fetch, FTQ]
supersedes: []
---

# M7-9 exit-test form

Ruling (owner, 2026-12-27): option (b).
The exit test is positional, by `term_slot`.
No address form decides the exit.

## Pose correction

The first pose recommended option (a), the address
form. The owner asked for the source model form.
The source Fetch test is positional. The exit test
compares the instruction slot with `term_slot`.
A valid terminal gates the test. `pred_taken`
derives from the exit mark. No address-form exit
test stands in the source model. Option (a) was
withdrawn before the ruling.

## Landing

Fetch §4.8 is the home of the test. The test
already stood there in positional form. BACv2 §0
stated an address form. That statement is now a
reference to the Fetch home. The window-edge and
crossing-instruction statements stand. The
greater-or-equal slot test covers the crossing
case. FTQ carries `term_slot` as a field. FTQ
states no exit test. No FTQ edit was necessary.

Queue M7 loses the exit-test item. One item
remains. The item is IndirectGHRWidth 12 against
20.
