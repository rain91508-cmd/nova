---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: M7
blocks: [Frontend, BACv2, BPredUnitv2, Fetch, FTQ]
supersedes: []
---

# M7-8 maxFTPerCycle scope

Ruling (owner, 2026-12-27): option (b).
`maxFTPerCycle` is 1 for the whole frontend.
The bound is not one FT for each thread.

## Pose correction

The first pose recommended option (a), one FT for
each thread. The owner probe broke that premise.
Frontend structures are single instances. Thread
partition governs list capacity accounting and
status. Partition is not replication. FTQ storage
has one write port. A per-thread bound needs write
ports that do not exist. Option (a) stands
withdrawn. Option (b) is the ruling.

## Sites

- Frontend section 2: the parameter meaning states
  whole-frontend scope. The prose states the value,
  the scope, and the partition distinction. This
  section is the one home for the bound.
- BACv2 section 2: the value restatement is removed.
  The text references the Frontend section 2 home.
  The one-terminal consequence stands.
- BPredUnitv2 section 2: the value restatement is
  removed. The text references the home. The
  in-flight bound statement stands.
- Fetch section 2: the per-thread request statement
  is corrected. The bound covers the whole frontend.
  The total is one FT in a cycle.
- FTQ section 2: the capacity formula stands. The
  insert bound states whole-frontend scope. The one
  write port statement stands at FTQ section 4.2.
- Queue M7 scope: the `maxFTPerCycle` item is
  removed. Exit-test form and IndirectGHRWidth
  remain open.

Sweep: `maxFTPerCycle` occurs 10 times in the block
spec set. The value 1 stands at the Frontend home
only. Each other site references that home.

## Judgment calls

- The scope statement lives at the parameter home.
  Child specs carry references, not restatements.
- Capacity accounting and status name the partition
  role. Throughput names the whole-frontend bound.
  The two statements do not mix.
