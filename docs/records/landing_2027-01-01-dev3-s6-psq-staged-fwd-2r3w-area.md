---
kind: landing
date: 2027-01-01
topic: lsqv2-spec-conformance-series3
queue-id: DEV3-S6
blocks: [LSQv2_PhysicalStoreQueue]
supersedes: []
---

# DEV3-S6 Landing — `PSQ` Staged Forwarding (`s1`–`s4`), `2R3W` Bank Schedule & Zero-Port Area Compression

Landed `DEV3-S6` from `docs/plans/2027-01-01-lsqv2-spec-conformance-implementation-plan.md` against spec baseline `2eafc5e` (`main`).

## Ruling Source
* Human-ruled `2027-01-01` (`LSQ-44` staged forwarding `s1`–`s4` & overflow batches, `LSQ-54`–`55` `may_duplicate` incomplete & link-order drain, `LSQ-63`–`64` operand isolation, bank-local select & `s4` readout, `LSQ-69` `conflict_replay` & `C_SMF_SNAP`, `LSQ-84`/`LSQ-90`/`LSQ-95` `2R3W` bank schedule, `C_PSQ_BANK`, `drain_deny_cnt`, 1-cycle-ahead `VStd` prefetch, `LSQ-87`/`LSQ-93`/`LSQ-99` −7,936b zero-port area compression).

## Changes Made
* **`src/cl/lsq_v2/psq.rs`:**
  * **Zero-port area compression (−7,936 bits at parity):**
    * Replaced separate `vaddr`/`line_paddr` on `PsqEntry` with shared 12-bit `page_offset` beside 52-bit `vpn` and 38-bit `ppn` (−768b; asserts `vaddr[11:0] == line_paddr[11:0]` on valid translation hits).
    * Deleted stored `bank_map` on `PsqEntry` and derived per-bank `bankaddr` combinationally from `byte_present[64]` via `psq::pure::derive_bank_map_from_byte_present` at drain/readout (−2,048b).
    * Gated off redundant 128-bit raw vector park payload writes (`is_vec_park` on `WD_FORM_PARK`; clears `dataValid` on park reuse).
    * Compressed direct-indexed `outstanding_beats[tag]` with 2-bit `atomic_kind`, XOR-folded PA (`ppn_hi` + `page_offset` + `fwd_hash`, reconstructed via `psq::pure::reconstruct_paddr` on async faults), `chunk_present`, and no `byte_present[64]` (−5,120b).
  * **4-stage forwarding (`s1`–`s4`):**
    * `s1` `forward_prefilter`: compares `page_offset[11:6]` + 8-bit `chunk_present` across resident entries and `outstanding_beats` (beat compare clock-gated when empty).
    * `s2` `forward_query_staged`: tests `fwd_hash` (`ForwardHashBits = 10`) + eligibility + epoch side-check; settles matched beat or waiting-victim as `C_SMF_SNAP` (`block_ref = sq_snap`); selects bank-local batches of `ForwardSelectWidth = 8` (no data read); latches `conflict_replay` on step 1–4 removal collision; returns combinational `overflow[slot]`.
    * `s3` verify: checks high 28b PPN + exact 64b `byte_present` overlap + `may_duplicate` incomplete arm (and link-order drain) + youngest accumulator; runs **pre-pin `2R3W` bank arbitration** (`PSQ_DATA_READ_PORTS_PER_BANK` minus `drain_reserve_bank[bank]`, identical-winner coalescing, `lq_idx` age + cross-thread RR + lane tie-break → `FWD_OUT_PSQ_BANK` / `winner_pin`).
    * `s4` readout (`read_forward_s4`): direct-indexes `data[winner_ps_idx]` and releases `winner_pin` (aligned with L1D `C4`).
  * **`2R3W` physical schedule:** Added 1-cycle-ahead 64-bit `VStd` `elem_set` prefetch latch (`request_vstd_prefetch` / `read_vstd_latch`, invalidated on replay/cancel) and per-bank 3-bit saturating `drain_deny_cnt[PSQ_BANKS]` + `drain_reserve_bank[PSQ_BANKS]` + `bg_read_turn[PSQ_BANKS]` (`MaxDrainDenials = 4`).
* **`src/cl/lsq_v2/parent.rs`, `src/cl/lsq_v2/load_unit.rs`, `tests/lsqv2_pipelines.rs`:** Updated `PsqWriteAddrReq` (`may_duplicate`), `PsqWriteDataReq` (`is_vec_park`), `PsqFwdQueryItem` (`lq_idx`), and `PsqForwardResp` call sites.
* **`tests/lsqv2_store_vec.rs` & `tests/lsqv2_uvm.rs`:** Added `DEV3-S6` directed and UVM tests (304-case derived `bankaddr` equivalence, 100k-case XOR-folded PA reconstruction, 3-way same-bank `C_PSQ_BANK` + identical-winner coalescing, `VStd` 1-cycle-ahead prefetch, gated vector park write, `may_duplicate` incomplete arm, >8 multi-batch overflow, and beat potential-match `C_SMF_SNAP`).

## Verification
* `cargo test --release --locked --test lsqv2_store_vec`: **PASS** (10/10).
* `cargo test --release --locked --test lsqv2_uvm dev3_s6`: **PASS** (1/1).
* `python3 tools/lint-generated.py`: **PASS**.
* `/home/peng-chen/repo/ratchet/compiler/check.sh --manifest-path Cargo.toml`: **0 diagnostics** in `psq.rs` (exits 101 solely on pre-existing untouched repo-wide `overflow-checks` / raw-pointer diagnostics).
* Not run here: full `lsqv2_uvm`, ACT4, `riscv-tests` (deferred to CI).
