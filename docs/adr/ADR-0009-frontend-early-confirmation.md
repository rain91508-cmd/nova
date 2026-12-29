# Confirm predictions before assembly

In early mode, Fetch can request a window before the slow predictor
selects its final path. The FTQ keeps the FT token stable while TAGE
and SC can still change the member prefix. Only a confirmed entry
with a real BB row can move into assembly. A matching confirmation
can supply the final stamp on the pop edge.

## Alternatives and consequences

Waiting for final prediction before insertion simplifies cancellation
but postpones translation and the cache read. Allocating history at
early insertion could run in parallel with that insertion. It would
also make late corrections reclaim provisional rows and checkpoints,
including a partially surviving pair.

Deferred allocation keeps the recovery boundary before assembly.
In five-stage mode S5 needs the resources for each lane it confirms.
A shortage holds that lane even when its bytes have arrived. A full
FTQ must allow confirmation and pop. An accepted obsolete request
retains its transaction identity until the reply drains.

## Homes and dependents

- BACv2 §6.2a and BPredUnitv2 §6.6a own correction, replay and allocation.
- FTQ §§3.1a, 3.3a and 4.5a own identity, confirmation and cancellation.
- Fetch §§4.2a and 4.4 consume the final stamp and drain obsolete replies.
- TAGEv2 §4.4, CPredv2 §4.4, RAS §4.1a and IndirectPred §4.1
  keep predictor effects consistent with the surviving prefix.
- ICache §4.8a preserves response identity when windows share translation.

The [landing record](../records/landing_2026-12-29-fe-1-fe-5-frontend.md)
links the rulings and scope. [Boundary replay](ADR-0004-frontend-boundary-replay.md)
continues to apply after assembly detects a bad prediction.
