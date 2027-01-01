---
kind: landing
date: 2027-01-01
topic: lsqv2-vse32-early-wakeup-lane-block
queue-id: none
blocks: [LSQv2_LoadUnit, LSQv2_LSQParentCL]
supersedes: []
---

# LSQv2 vse32 FAIL — early-wakeup lane-block landing

Branch `fix/vse-fail`, base `77c62b3`, merged
`origin/main` twice during the debug (`14c1741`
round-3 residue spec batch, then `f2a0a26` DEV2-S8);
work preserved across both fast-forwards, no INDEX
conflict. This landing is uncommitted.

## Symptom and first wrong data

`Vls32-vse32.v-00.elf` on cachehier did not halt
within 400000 cycles (committed 314160, print-scan
PC), not the earlier 231k `exit_code=0x3` halt,
which did not reproduce at `77c62b3`. All 88
vse/vle compares pass; execution reaches the
epilogue. The first wrong data is not a store
drain, load-back, or compare: the epilogue scalar
`ld t1, Mtrap_sig` (`0x800061b8`, memory
`0x80020850`, fresh-line correct, paired echo
correct, LoadUnit completion correct, execute
response correct to dest phys 109) is consumed by
the dependent `sub` as the stale phys-109 value
`1`, so the trap-signature offset check fails
(`t1 = 1 - 0x80020850`), the summary prints, and
a repeating illegal-instruction trap in the print
scan prevents halt. Phys 109 is written with the
correct value at cycle 35611; the consumer read
at the early-wakeup promise (~35599).

## Root mechanism

The older same-lane load (`ld tp, final_sig_offset`,
lane 0, L1 miss, status not on time at 35581, echo
35603) parks lane 0 at s3. The younger on-time
paired load behind it on lane 0 (prologue 35590,
status hit/on-time 35593, echo 35594) holds in s2
behind the parked lane and completes only at
35608. Its blind early pop nevertheless fired
(Parent `wake_age == 2`, adapter `fu_early_complete`
35596) with no NACK, because the status promised
on-time data. LoadUnit section 3.8: consumers
read operands unconditionally at
`early + ISS_LAT + 1`, and the multi-piece
correctness invariant guarantees a complete
destination register at every consumer read. The
lane-block slip broke that invariant; the spec
names the invariant and the park/NACK discipline,
so the verdict is code violates spec. The
round-3 spec batch (`14c1741`: I21 bandwidth
coherence, W47/W48 dest-release widening and
load-side leg, row-6 `cbo_zero` fold, LR/AMO park
exit, echo-hold) does not change this clause or
the fix.

## Fix

Parent paired-accounting wakeup (`src/cl/lsq_v2/parent.rs`):
a lane-block guard computed over the paired
transactions — a pass behind an older same-lane
pass whose s3 fate has not settled gets no
standing early pop. The blind pop is cancelled
(`wake_cancelled`) instead of fired; the PL2
return-hint pop is suppressed the same way. The
consumer wakes on the real completion. No new
state, no pipeline stall, no datapath: a
16-entry combinational age/lane compare over
already-latched accounting fields, off the
critical path (FO4 high tier). Rare-case cost is
the lost early wakeup only when a lane is
blocked, per the rare-case rule; common-case
bandwidth is unchanged.

## Verification

- Red first:
  `wakeup_younger_hit_behind_older_miss_same_lane_no_standing_early`
  in `tests/lsqv2_paired_neighbour.rs` (the paired
  harness is the block level with a real L1D and a
  wakeup tap; the `lsqv2_uvm` subsystem sink is
  never-ready on the paired ports). Older miss
  with PL2 delay 20 parks lane 0; younger on-time
  hit behind it. Before the fix: wakes `[EARLY]`
  standing (early 27, younger echo 29, older echo
  43). After: no standing early.
- vse32 cachehier, 400000-cycle cap: PASS,
  `exit_code=0x1`, cycles 51812, insts 13539.
- `lsqv2_paired_neighbour` 4/4, `lsqv2_uvm`
  127/127, `o3_core_cachehier_tb` 8/8.
- Post-merge (`14c1741`) retest before the fix:
  vse capped run identical to pre-merge (36500
  cycles, committed 3879), `lsqv2_uvm` 121/121,
  cachehier 8/8.

## Boundaries and residuals

- The guard covers the blind pop and the PL2 hint
  pop. A lane block that forms after the pop
  (older pass fate unsettled at pop time is the
  only lane blocker, so this is the same case) and
  own-pass replay/park slips keep their existing
  NACK paths.
- Builds ran with `CARGO_TARGET_DIR=/tmp/vse-target`:
  `/Local` is 100% full (483M avail); cleanup of
  other worktrees targets is a user decision.
- No Ratchet/UVM framework issue found; format-arg
  conditional asserts in CL bodies worked as probes
  and were reverted.
