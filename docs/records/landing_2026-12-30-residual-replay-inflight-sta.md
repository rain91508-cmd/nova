---
kind: landing
date: 2026-12-30
topic: lsqv2-deviation-resolution
queue-id: none
blocks: [LSQv2_StoreUnit, LSQv2_LSQParentCL]
supersedes: []
---

# Residual replay-in-flight STA — replay notify kind-split

Ruling source: semi-auto-ruled (contradiction: spec stands).
Pose correction on owner probe: StoreUnit 3.9 replay_freed
mark kills an in-flight STA/STD pass and 3.7 allows re-STA
only after replay-free reset. Verification showed that
frame covers self-replay/promotion only. The red scenario
is the park-victim hit: PSQ replay_search cancels
[victim, psq_resv_ptr), the waiting uop stays live, no
replay_freed mark on it, and 3.5 #4 / 3.7 re-present STD
only. The adapter replay notify carried no kind, so it
reset sta_sent for both kinds; with sta_done still clear
(first STA in flight) launch re-presented STA and both
write_addr passes pass the PSQ drop check (live, not
replay_freed) — duplicate chain/RAW/credit effects, not
presentation-only. A/B suppression options withdrawn.

Fix: ext_store_replay payload gains re_present_sta bit.
Parent: park-victim and write_addr-victim notifies false,
NSQ promotion true. Adapter resets sta/exec sent bits
only when true; std_sent always. HW: 1b payload, no
state/CAM, rare path.

Verification: lsqv2_uvm replay legs 3/3 (sta_done,
in-flight victim-hit, promotion fresh), lsqv2_uvm 52/52,
lsqv2_integration 12/12, cachehier ELF 8/8, gates pass.
Coverage lsqv2_residual_replay_sta_clause 2/2, illegal
replay_inflight_duplicate_sta unhit. No Ratchet/UVM
framework issue. Uncommitted on ab9e167, not pushed;
untracked = untouched. No queue row existed; none added.
