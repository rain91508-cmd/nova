# BACv2 and Fetch implementation plan

The integration branch is `impl/bac-fetch-spec`, based on `99bdea4`.
The source of truth is the block spec under `docs/spec/block`.
Scope is all ruled BACv2 and Fetch behavior in the Ratchet model,
including the dependent calls into FTQ, BPU, BTB, Decode, and ICache.
A7 still governs composed-core SMT and Decode timing adaptations.

| Slice | Starts after | Spec and queue | Interface evidence |
|---|---|---|---|
| Fetch assembly and drain | Base | Fetch §§4.1, 4.5–4.6, 4.8–4.13. B14–B16, B21, B43, B46, B53, B58 | Decode beats across a full queue, older squash, successor start, sequential straddle, and tail fault. |
| BAC and prediction records | Base | BAC §§3.1–3.4, 5.2–5.7, 6.1. B19, B20, B25–B26, B35–B37, B47, B56, reached portions of B1 | FTQ insert and predictor calls with target zero, invalid target, suspended prediction, malformed response, full FTQ, and redirect. |
| Fetch requests and control | Fetch assembly | Fetch §§3.1–3.5, 4.2–4.4, 4.10, 4.12–4.14. B13 Fetch-facing leg, B17–B18, B22–B23, B42, B44–B45 | Request and response ownership, stale and duplicate replies, cursor retries, flush, and trap or interrupt recovery. |
| Fetch and Decode interfaces | Fetch requests | Fetch §§3.2–3.3, 3.6, 4.7–4.9, 6. B31–B34, B50–B52, B54–B55 | Compile consumers of lean ports and verify Decode derives operation and branch facts. |
| One-cycle control miss and replay | Fetch and BAC records | Fetch §§3.5, 4.5–4.10 and BAC §§3.3–3.6, 5.2–5.5, 6.1. B51 and B57 | Registered resteer, cause retained in Decode beat, first-cause priority, squash cancellation, retry across FTQ full, replay without successor bytes. |
| BTB clear and finalized replay | BAC records and one-cycle replay | BAC §6.2, BPredUnitv2 §§4, 6–7 and BTBv2 §4.6. B57 and required B8/B9 transport | L1/L2 key suppression through rejection, mismatch and final insertion. Clear arbitration against install, refill and flush. Recovery after dropped clear. |

The Fetch slices serialize changes to `fetch.rs`. The BAC and Fetch
streams can run independently until the resteer interface. Existing
guidance uses the high timing tier. Keep common-case cycle boundaries
and perform the clear through existing bank resources.

Run the focused block suites at each interface landing. Run the local
spec gates, locked Rust tests, and the Ratchet driver at the pinned
revision as applicable. Report the executed suites and predictor modes.
Record each verified ruling before closing its queue item. The queue
includes PyMTL3 findings. Close an item only after checking its remaining
scope, and link implementation evidence for the Nova portion otherwise.

## Follow-up after merging main

The follow-up starts from merge `594f5db`. The one-cycle path
uses the fixed-slot BTB read and parallel counter window read.
The remaining work splits by hardware ownership.

| Slice | Depends on | Verification seam |
|---|---|---|
| L1 counter banking | Fixed-slot prediction | A composed FT reads each of the 16 banks once. A same-bank training access fits the second read port. |
| Paired BTB clear | Existing L1 bank ports | A conflict at either level cancels both clears. A simultaneous miss excludes that level from write arbitration. |
| L2 window read and in-flight storage | Fixed-slot prediction | Read counter values at the carried image. Keep provisional rows unnamed, finalize in order, retain an older finalized record across retry, and void on redirect. |
| BAC multi-cycle control | Provisional, finalized, and retry messages | Advance lookahead on acceptance. Advance the committed PC on insert. Preserve replay suppression across a retry. |
| BPU multi-cycle effects and composition | L2 window transport, paired clear, BAC control | Couple finalize to row allocation and front history. Vet the L2 triple, perform mandatory repairs, and connect the selected engines and both arrays. |
| High-tier timing validation | Hardware mapping and implementation libraries | Measure each common path against its stage budget. |

The L2-enabled composition requires the engine selection and
configuration rules in B9. The default one-cycle configuration
remains the common-path verification target until the L2 ports are wired.

## Plan-versus-actual reconciliation (Nova)

| Follow-up slice | Status | Landing record / commit |
|---|---|---|
| L1 counter banking | Landed, gate-verified, pushed | `landing_2026-12-28-frontend-l1-cpred-banking.md` (`99ad5c7`, `80afe47`) |
| Paired BTB clear | Landed, gate-verified, pushed | `landing_2026-12-28-frontend-l2-seams.md` (`99ad5c7`, `80afe47`) |
| L2 window read and in-flight storage | Landed, gate-verified, pushed | `landing_2026-12-28-frontend-l2-seams.md` (`80afe47`) |
| BAC multi-cycle control | Landed, gate-verified, pushed | `landing_2026-12-28-frontend-l2-seams.md` (`80afe47`) |
| BPU multi-cycle effects and composition | Landed, gate-verified, pushed | `landing_2026-12-28-frontend-bpu-l2-composition.md` (`82d15c0`), `landing_2026-12-28-frontend-bpu-tage-bimodal.md` (`48eb380`) |
| B9/B10 geometry defaults and shared `BPredConfig` | Landed, gate-verified, pushed | `landing_2026-12-28-frontend-bpu-geometry-defaults.md` (`7c5c80f`) |
| High-tier timing validation | Open (requires synthesis / implementation libraries) | Deferred |

Full-core Sail `--cosim` verification on `impl/bac-fetch-spec` (`7c5c80f`):
`rv64ui-p-add`, `rv64ui-p-jal`, `rv64ui-p-bne`, `rv64uc-p-rvc`,
`rv64ui-v-bne` (bare_metal) and `rv64ui-p-jal` (cachehier) all passed
Green with 0 mismatches.
