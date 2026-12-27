# Configuration parity to source defaults and testbench geometry

The composed core's configuration must reach parity with the PyMTL3
source: source defaults, testbench geometry, and the parameter
config space. The reduced composed configuration — one-cycle BPU
without L2/TAGE transport, gshare-only predictor, shrunk
BPU/cache/ROB geometry, no parameter branches — is not intended
scope; it is a parity gap to close. This settles queue item A1
(Configuration contract) from the parity consolidation record
(`docs/records/consolidation_2026-12-26-pymtl3-to-ratchet-feature-parity.md`
section 6), gating 22 issues: bpred F15–F29, MM10, MM17, MM20,
MM24, the unified parameter issue, lq F21, icache F7, and the F42
knob leg. Those issues move from Category A to Category B
implementation batches; they stay open until code lands and seam
tests prove parity.

Admission: hard to reverse (BPU L2/TAGE transport and parameter
branches shape frontend interfaces and composition), surprising
without context (the reduced configuration looks like a deliberate
scope cut; it is not), and a real trade-off among genuine
alternatives (below).

LSQ geometry is not reopened: ADR-0002 already ruled
`MinimalLsqV2Config` as the composed default with `Parity`
available, and queue sizes/`NT` const-generic. This decision is
everything else.

## Considered Options

- **(a) Reduced config is intended scope, ledger the 22:** Rejected.
  Costs nothing now and closes the 22 as ledgered exclusions, but
  any future configuration sweep (TAGE, geometry) starts from
  missing transport, and the parity claim would permanently exclude
  the source's default behavior.
- **(b) Parity to source defaults/testbench geometry:** Chosen by
  the owner, 2026-12-27, verbatim: "(b) Parity to source
  defaults/testbench geometry". The largest single work block in
  the queue — BPU transport plus parameter branches across
  bpred/cache/ROB — accepted as the price of a real parity claim.
- **(c) Hybrid: defaults parity, config space ledgered:** The
  recommendation posed; not chosen. Source-default behavior would
  match, alternate configurations ledgered until a customer needs
  them. Rejected in favor of full config-space parity, so no
  second ruling is needed when a configuration consumer appears.

## Homes

- `src/cl/params.rs` (configuration constants and knobs)
- `src/cl/frontend.rs` (composed frontend geometry, predictor
  binding)
- `src/cl/bpred_unit_v2.rs`, `src/cl/bac_v2.rs` (L2 transport,
  TAGE/checkpoint-image ports)
- `src/cl/o3_core.rs` (composed geometry defaults)
- `docs/queue.md` (A1 closed by this ruling; 22 issues in Category
  B batches B8–B12)
- `docs/plans/2026-12-27-configuration-parity-plan.md`
  (implementation slices)

## Dependents

- Parity consolidation record section 6 queue-out (A1 disposition)
- Category B batches B1 (frontend default-path) and B3 (caches),
  whose residue overlaps the F42 knob leg and cache geometry
- Any future configuration sweep or geometry change, which now
  starts from source-parity transport instead of rebuilding it
