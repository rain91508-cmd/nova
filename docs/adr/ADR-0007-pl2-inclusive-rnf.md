# ADR-0007 — Make PL2 the inclusive coherence owner for both L1 caches

**Status** — Accepted PL2 target. Requested changes for ICache, L1DCache, CacheCtrl, MMU, the prefetchers and the system bridge.

## Decision and alternatives

A single RN-F needs to locate every possible private copy during a snoop.
Two conservative presence bits per line cost 4 KiB at the default capacity.
False positives spend an invalidation handshake. A false negative can leave a stale instruction or data line.
An exclusive hierarchy would need a second location directory or unconditional L1 probes.

The other expensive boundary is the lifetime of a miss.
A line per transaction would dedicate 8 KiB of payload to 128 requests before masks and control.
Separate storage permits long prefetch flight times. The cost is a reservation generation, a second dirty check and a protected recovery path.
The cache must accept returning data even when the original victim becomes unavailable.
A dirty acquisition needs a guaranteed sink. Clean bypass alone cannot provide that guarantee.

## Homes and dependent changes

The [PL2 specification](../spec/block/PL2_Block_Spec.md) owns the directory and storage in §§2.3–2.4, the reservation in §§3.3–3.5 and coherence in §5.
Sections 1.2–1.4 and 3.6–3.9 own the other service contracts.

| Owner | Requested change and seam test |
|---|---|
| ICache §§1, 3.3, 4.4–4.7, 6 | Route the physical miss port to PL2. Add a physical invalidation and acknowledgment independent of the translation flush. Add epoch-qualified prefetch delivery. Race a flush, a stalled response and a synonym invalidation. |
| L1DCache §§1.12, 1.18, 3.4, 3.9–3.10 | Include unconsumed pushes in the withdrawal check. Keep a blocked payload stable and suppress stale publication. Separate drain acceptance from external ownership. Exercise a full Sbuffer during an upgrade snoop. |
| CacheCtrl, RAR and StoreUnit | Join departure and absent-line notifications by snoop identity. Check one LSQ event per external invalidation, even on a miss. Keep the event and drain paths independent of the blocked demand. |
| MMU and walker bridge | Connect both PTE channels, retain an unaccepted update, and authorize exact D-bit changes. The [walker](../../src/cl/mmu.rs#L1323) can enter its wait before acceptance. Exercise refusal, another hart changing the PTE and a snoop between compare and write. |
| I/D prefetchers | Supply permitted physical targets and destination hints separately from the Fetch ledger. Account for a later demand promotion without a second external fetch. Test push refusal, throttling and an error on a promoted hint. |
| RN-F adapter and fabric | Validate the negotiated link profile, address map, IDs and transient response matrix. Exercise early credits, split responses, forwarded snoops, copyback conflicts and blocked return paths. |

The production geometry in PL2 §7 is the design target. Retain the source parity and reduced test configurations tracked by ADR-0003 as separate configurations.
The profile must preserve coherence capacity and ordering even when the test configuration reduces the arrays.

## Protocol references

The integration baseline is [Arm IHI 0050E.b](https://documentation-service.arm.com/static/6295e03db334256d9ea8ae86), particularly chapters 2, 4 and 6.
The walker contract follows the [RISC-V privileged architecture, supervisor address translation](https://docs.riscv.org/reference/isa/v20250508/_attachments/riscv-privileged.pdf#page=142).
