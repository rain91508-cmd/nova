# Keep boundary replay independent of BTB repair

A stale taken prediction can split a 32-bit instruction before Fetch
can assemble it. IEW cannot resolve an instruction that never reaches
execution, and a non-control instruction produces no branch resolve.
We chose local replay with one-shot key suppression for progress and
a best-effort targeted clear to reduce repeat resteers.

## Considered options

- **Wait for a BTB update.** This can stall indefinitely on the
  very instruction needed to produce the update.
- **Flush both BTB levels.** This reuses the global flush port but
  discards unrelated predictions across all threads.
- **Replay alone.** This avoids competition for bank ports but
  leaves the same stale record available on every later visit.
- **Require a targeted clear before replay.** This makes recovery
  depend on bank availability and puts pressure on refills and
  real installs. The chosen split lets both keep priority.

## Consequences

The extra control crosses Fetch, BAC and both prediction levels.
A refused clear can cost another resteer on a future visit. The
prediction path must therefore handle the stale record even when
the clear normally succeeds. Evidence of a bad boundary says
nothing about the actual direction of a conditional branch.
Direction training remains tied to the IEW result.

## Homes and dependents

- Fetch §§3.5, 4.6, 4.7 and 4.10 own detection, emission and cleanup.
- BACv2 §§5.2, 5.4, 5.5, 6.1 and 6.2 own winner selection and replay.
- BTBv2 §§3.4 and 4.6 own the targeted clear and bank arbitration.
- BPredUnitv2 §§4.6, 6.5 and 6.6 consume the decision at resolve and finalize.
- Frontend §4.2 and FTQ §§4.4–4.5 define the surrounding redirect and cursor contracts.

The [landing record](../records/landing_2026-12-28-bac-fetch-boundary-replay.md)
tracks the owner ruling, scope, verification and implementation queue.
