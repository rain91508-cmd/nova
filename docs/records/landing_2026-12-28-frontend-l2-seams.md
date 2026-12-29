---
kind: landing
date: 2026-12-28
topic: spec-migration-frontend
queue-id: B8, B57
blocks: [BACv2, BPredUnitv2, BTBv2, CPredv2]
supersedes: []
---

# Multi-cycle frontend transport seams

The L2 gshare window read returns counter values in request order.
The history image travels with the keys, so a read and any later
counter repair can address the same cells.

The in-flight ring holds provisional windows for the configured
prediction latency. A head becomes eligible to finalize in order.
The finalized skid carries the assigned row and the original FT
shape. An L2 abstention and a matching triple share the finalize
path. A retry discards the provisional ring after both repairs
are accepted. It preserves the older finalized skid. A redirect
void discards both.

Vetting applies the carried start and replay mask to the L2
members. It compares the terminal in absolute slot order and
keeps the unfiltered BTB image for refill. A valid zero target
participates in the triple comparison.

The paired BTB clear carries one key and the optional matched
way from each level. Both selected banks grant the read before
the match is retained. Both banks must grant completion before
either matched record changes. The grant observes the same
bank write plan used for installs and refills. A selected
bank conflict or flush cancels the pair.

The remaining BPU composition must connect the transport to
predictor selection, speculative provider state, finalize row
allocation, and the paired repairs. The default frontend remains
in one-cycle mode.

## Verification

Stabilized the WIP checkpoint after merging `origin/main` (`fdf4414`):
- `WindowTransport`: replaced `taken_retry: Pending<usize>` with `PendingBatch<usize, NT>` and pure `#[state]` helpers so `accept` readiness never peeks pending payload; removed cross-slot `finish`/`repair` guards and asserted mutual exclusion in `commit`.
- `BACV2`: indexed optional L2 `Vec<Caller>` ports via dynamic index so one-cycle elaboration accepts empty L2 caller vectors.
- Aligned `bac_l2`, `cpred_v2`, and `cpred_v2_bimodal_window` tests with Ratchet COMMIT-before-ONCE cycle boundaries and removed `BranchTrainWork::default()` from the `bac_l2` callee stub.

All targeted suites passed (`cargo test --locked`): `--lib` (12/12), `bac_l2` (1/1), `bac_v2` (4/4), `bpred_transport` (2/2), `bpred_unit_v2` (1/1), `btb_v2` (27/27), `cpred_v2` (6/6), `cpred_v2_bimodal_window` (1/1), `fetch` (13/13), `ftq` (14/14), `frontend` (1/1), `o3_core` (1/1). `/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml` passed cleanly.
