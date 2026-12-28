---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: B42
blocks: [Fetch]
supersedes: []
---

# Contradiction Fetch C4 C5 C6 C7 C8

Status: **landed, uncommitted, C6 escalated.**
Baseline `664f9ef`. Owner method 2026-12-27: spec stands
unless code form loses no correctness/observability
contract. Queue B42-B45; batch arithmetic 148 to 158
open, 144 Category B. Stray `=` untouched.

## C4 clear_states — spec stands, B42

Ledger destroyed, no cursor re-arm; seal, `delayedCommit`,
parked-fault state stand. Lost FTs never re-requested,
standing seal blocks assembly. B42 re-arm and leftover
clear, status/pointer untouched.

## C5 head response status — spec stands, B43

Fault-free head response overwrites any status, resumes
`Running`; trap/quiesce/idle erased. Spec transition is
`Running` only. B43 status guard.

## C6 parked fault — ESCALATED, no verdict

Park arm unreachable: queue-full break precedes fault
surfacing; `delayed_commit` leg gated out by `Squashing`.
Live stage-hold identity is stronger than spec parked
delivery form, correctness-free today. Hard leg: parked
form may serve S1 macroop/`delayedCommit` spec-ahead
work. Owner choice: conform stage-hold and delete dead
arm, or retain parked form and make it reachable with
carried fault PC/stamp. Nothing landed for C6.

## C7 ready drops — spec stands, B44

Pop, advance, reset, decode beats drop on not-ready;
decode entries popped before ready test, instructions
lost; advance re-claims presentation. B44 hold until
acceptance.

## C8 duplicate/reset — split, B45 plus conform

Duplicate response overwrites `DataValid` entry and
re-wakes; spec stands, B45 `Allocated`-only guard.
Reset index reuse conforms: spec states no outstanding
response at reset, system reset quiesces ICache. Warm
reset with outstanding responses would reopen this leg.
