# Configuration parity implementation plan

Scope: the 22 issues gated by queue item A1, ruled 2026-12-27
"(b) Parity to source defaults/testbench geometry"
(`docs/adr/ADR-0003-configuration-parity.md`,
`docs/records/landing_2026-12-27-a1-configuration-parity.md`).
Issue IDs and verdicts are the consolidation record's
(`consolidation_2026-12-26-pymtl3-to-ratchet-feature-parity.md`
sections 3 and 5), validated at `439f6cc`. Source is the PyMTL3
snapshot in the nova-docs repository (`pyo3/pymtl3/`); source line
citations below use that record's shorthand (S = bpred unit
source, T = `src/cl/bpred_unit_v2.rs`, BAC = `src/cl/bac_v2.rs`,
FE = `src/cl/frontend.rs`). LSQ geometry is ADR-0002's and out of
scope. No slice has started; this plan is for stream selection.

Order: geometry/defaults first (S1, S2), because transport slices
build on final widths and table sizes and would otherwise be
re-cut when geometry changes; parameter surface next (S3), since
transport and predictor selection are gated by its knobs; then
predictor selection (S4) and L2/TAGE transport (S5, the large
one); knob legs last (S6), they are small and ride on S3–S5
surfaces. Parallel-clean pairs: S1 ∥ S2 (disjoint files), S4 ∥ S6
after S3, S5 internal legs serialize on `bpred_unit_v2.rs`.

Sizes are rough, one fresh context per slice: S ≈ 1 session,
M ≈ 2–3, L ≈ 4+.

## S1 — Composed BPU geometry to source defaults (B10)

- Issues: MM10 (High).
- Source mechanism: `o3/bac_v2_cl.py:195-238`, `o3/params.py:292-313`
  — hist 32, GHR 20, 4096 counters, RAS 32, iPred 64, BTB banks
  16. BTB geometry already matches.
- Current site: `src/cl/o3_core.rs:36` composed
  `FrontendV2<NT, MAX_WIDTH, 8, 16, 4, 16, 16, 16, 10, 256>`;
  `src/cl/frontend.rs:206-216` hist 16 / GHR 10 / 256 counters /
  RAS 16 / iPred 16 / banks 2 / train-buf 1.
- Seam test: composed-core elaboration test asserting each
  geometry parameter equals the source default; existing frontend
  block tests re-run at new geometry (expected values from source
  defaults, not recomputed).
- Blocking: none. Blocks S5 (transport widths).
- Size: S–M (parameter change; fallout in tests sized for the
  shrunk geometry is the risk).

## S2 — Testbench geometry: caches and ROB (B11)

- Issues: unified parameter issue (testbench-geometry legs:
  composed ICache 512 B vs testbench 16 KiB, L1D 4 KiB vs 32 KiB,
  PL2 vs 512 KiB, ROB composed 32 vs 192; store drain 2-wide vs
  source 1 write port; `L1_HIT_LAT=3` vs source 1 leg is
  spec-assumption territory — confirm against spec before
  changing, it may exit this slice as already-ruled).
- Source mechanism: composed testbench geometry in the snapshot;
  block defaults differ (ICache block default 256 B) — parity
  target is the testbench composition, per the ruling.
- Current site: `src/cl/o3_core.rs:31-36` (`ROB_SZ = 32` default
  vs `params.rs:27` `ROB_SIZE = 192`); cache sizes in
  `src/cl/params.rs` and cache construct sites.
- Seam test: composed-core geometry assert per structure;
  bare-metal TB test at testbench geometry; store-drain width
  test (1 write port) at the LSQ bridge seam.
- Blocking: none. Parallel-clean with S1. ROB geometry interacts
  with checkpoint window sizing (`params.rs:213-215`) — check
  derivations, no bare literals.
- Size: M.

## S3 — Parameter surface and validation (B9)

- Issues: F29 (`cfg_l2_enable` knobs/validation), MM24 (parameter
  branches absent), F42 knob leg (hard-coded knobs FE:213-216).
- Source mechanism: S:379-429 knob definitions and validation;
  parameter branches for BPU/L2/TAGE/commit policy, source
  defaults the inert path.
- Current site: `src/cl/params.rs` (no knobs); `src/cl/frontend.rs:213-216`
  hard-coded.
- Form: const-generic configuration parameters on the composed
  blocks (Ratchet fixed-size discipline), defaults = source
  defaults; validation as construct-time asserts mirroring source
  checks. No env vars (durable gates live in construct
  parameters).
- Seam test: construct tests per knob — default equals source
  default, each non-default value elaborates or fails validation
  exactly where the source rejects it.
- Blocking: S1 (geometry names settle first). Blocks S4, S5, S6.
- Size: M.

## S4 — Predictor selection: cpred type and L2 type (B9)

- Issues: F27 (`cfg_cpred_type` fixed gshare; bimodal unbound),
  F28 (`cfg_cpred_l2_type` + TAGE checks absent), MM17
  checkpoint-image sharing + cPred/RAS/iPred ports (advance-front
  leg is B1/F42, not here).
- Source mechanism: S:195,766-810 predictor selection; S:202,
  302-341,848-902 L2 type and TAGE checks; S:838-844,1811-1875
  checkpoint-image sharing ports.
- Current site: `src/cl/frontend.rs:214,256-259` hard-wires
  gshare; `src/cl/bimodal_v2.rs` and `src/cl/tage_v2.rs` exist
  unbound; T:210-253 caller set lacks the MM17 ports.
- Seam test: frontend elaboration per `cfg_cpred_type` value with
  predict/train/squash directed tests per predictor; TAGE check
  tests from source conditions.
- Blocking: S3 (knobs). TAGE datapath proper is S5; S4 lands
  selection + checks, S5 the transport that feeds it.
  Parallel-clean with S6.
- Size: M.

## S5 — BPU L2/TAGE transport (B8)

- Issues: F15–F25 L2 transport legs (accept/ring/finalize/vet/
  retry/probe/fill/skid/void/ftq-full/TAGE; = MM12), F26 atomic
  dual BTB install + refusal counters.
- Source mechanism: S:3222,3260+,3843,3412,3716,2211,3331,4558,
  4339,4364,849-902 transport pipeline; S:543-700 dual install
  under `cfg_l2_enable`.
- Current site: absent in T/BAC/FE; `tage_v2.rs` never
  instantiated (`frontend.rs:249-273`); T:481-492 single install,
  correct for the dark default, no counters.
- Seam test: per-leg directed tests at the BPU interface seam
  (accept→ring→finalize ordering, vet/retry, probe/fill, skid,
  void, FTQ-full backpressure), then an L2-enabled composed
  frontend test; dual-install atomicity + refusal counter tests.
  Expected values from source behavior.
- Blocking: S1 (widths), S3 (enable knob), S4 (TAGE selection).
  Legs serialize on `bpred_unit_v2.rs`; split into sub-slices
  per leg group if one context cannot hold it.
- Size: L — the largest slice in the queue. Dark-default path
  must stay behavior-identical when L2 is disabled (regression
  seam: existing frontend tests unchanged).

## S6 — Remaining knob legs (B12)

- Issues: lq F21 (block-size/dep-check-shift parameters; defaults
  agree, hard-coded 64/masks), icache F7 (widths capped at
  constants; non-default geometries unreachable), MM20 (RV64E
  unreachable in composed core; decode/CSR accept 16, core never
  passes it).
- Source mechanism: parameter definitions in the snapshot;
  arch-reg count configuration on the core build.
- Current site: LSQ bridge hard-coded block size/masks;
  `src/cl/icache_v2.rs` width constants; `src/cl/o3_core.rs`
  build path (no arch-reg config).
- Seam test: non-default geometry elaboration + directed test per
  knob; RV64E composed-core test (16 arch regs end to end).
- Blocking: S3 for the knob form. Parallel-clean with S4.
  MM20 touches rename/free-list sizing — check against
  `params.rs` arch-reg tables before starting.
- Size: S–M.

## Closure

Each slice closes with gates green on the integration branch
(cargo test + Ratchet driver; Sail regen untouched unless a slice
changes generated code), a landing record naming queue batch and
issue IDs closed, and `docs/queue.md` state updated. Plan-versus-
actual reconciliation at scope end: every slice maps to a landing
record or an explicit descope ruling.
