---
kind: landing
date: 2027-01-01
topic: lsqv2-spec-conformance-series3
queue-id: DEV3-S7
blocks: [LSQv2_LoadUnit]
supersedes: []
---

# DEV3-S7 Landing — `LoadUnit` 5-Stage (`s0`–`s4`) Alignment & Unified `s4` Disposition

Landed `DEV3-S7` from `docs/plans/2027-01-01-lsqv2-spec-conformance-implementation-plan.md` against spec baseline `2eafc5e` (`main`).

## Ruling Source
* Human-ruled `2027-01-01` (`LSQ-33`–`34`, `LSQ-45`–`46`, `LSQ-58`, `LSQ-64`, `LSQ-69`, `LSQ-73`, `LSQ-75`, `LSQ-79`–`80`, `LSQ-84`–`86`, `LSQ-90`–`92`, `LSQ-95`–`96`, `LSQ-98` LoadUnit halves).

## Changes Made
* **`src/cl/lsq_v2/load_unit.rs`:**
  * Added stage-4 latch `s4_l[LOAD_PORTS]` (`LoadS4Latch`: `winner_ps_idx`, `winner_cbo_zero`, `forward_hit`, `data_on_time`, `s4_fate`, `s4_is_revoke`, `committed_owner`, `wb_bank_hold`), unconditional `c3_status_sink[LOAD_PORTS]`, automatic `s3 -> s4_l` staging, and row-1 structural kill exclusion (`¬committed_owner`, surviving half-range ROB tag wrap).
  * Added `peek_s1_fwd_prefilter` (refiring on pre-grant `s2` holds) and `peek_s1_c1_continuation` (`pa_valid = 0` on miss/fault/squash/NC/IO), plus `s2` forwarding-overflow speculative C4 echo discard (`discard_spec_c4_echo`).
  * Deleted park forwarding reruns from `peek_s2_fwd_query` (`LSQ-34`; `hold_park` retries unaccepted PA reads and RAR `requery` only).
  * Unified `W6b` (`read_w6b_bundle`, priority `s4 > s1 miss`, holding `s1_miss_notice` on saturation and clearing on covering redirect), fused `W3` `disposition_return`, and `W53` `pass_kill_settled` on `LoadLaneS4Out` (`read_s4_out`).
  * Derived unified `usable_data := forward_hit || (dcache_resp_valid && !dcache_resp_retry)` across rows `5c`/`5d`/`5f`/`6` (row `5f` departure retry → `C_RAR`), and exported `read_mb_sched_hints` (`s3_vec_hit_count`, `pl2_vec_resp_pending`, `s4_write_throttle_c1`).
  * Added per-uop `state_coalesce[16]` with empty-vector `W50a` zero-count close coupled before age+RR `generation_alloc` (`read_gen_alloc_bundle`, `displaced_births`), enforced `state_ord_store_fence[tid]` (`C_ST`) and `state_fence_hold[tid]` (`C_ST_FENCE`) at `s2`, and folded `C_ST_FENCE`, `C_SMF_SNAP`, and `C_PSQ_BANK` into `cause_priority`.
* **`tests/lsqv2_pipelines.rs` & `tests/lsqv2_uvm.rs`:** Added `DEV3-S7` directed and UVM tests covering 5-stage `s4` `usable_data` (rows `5c` & `5f`), `committed_owner` kill exclusion + W53 drop + WB bank hold, `W6b` `s4 > s1 miss` priority & redirect clear, `s2` fence gates (`C_ST` & `C_ST_FENCE`), `s2` forwarding overflow C1 discard, coupled empty-vector `W50a` displacing 3rd birth, and MergeBuffer scheduling hints.

## Verification
* `cargo test --release --locked --test lsqv2_pipelines`: **PASS** (4/4).
* `cargo test --release --locked --test lsqv2_uvm dev3_s7`: **PASS** (1/1).
* `python3 tools/lint-generated.py`: **PASS**.
* `/home/peng-chen/repo/ratchet/compiler/check.sh --manifest-path Cargo.toml`: **0 new diagnostics** in `load_unit.rs`.
* Not run here: full `lsqv2_uvm`, ACT4, `riscv-tests` (deferred to CI).
