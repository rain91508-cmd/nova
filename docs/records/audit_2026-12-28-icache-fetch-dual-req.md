---
kind: audit
date: 2026-12-28
topic: frontend-two-taken
queue-id: FE-1
blocks: [Fetch, FTQ, ICache, MMU]
supersedes: []
---

**D2 recorded.** [FE-1 dual-FT architecture adjudication](adjudication_2026-12-29-fe-1-dual-ft-architecture.md) and [FE-4 D2 direction](adjudication_2026-12-29-fe-4-d2-direction.md)

## Does Fetch need dual-FT support?

**Yes, for sustained two-FT throughput. However, the ICache doesn't necessarily need two fully independent read ports.**

The FTQ decouples prediction bandwidth from instruction delivery. It can absorb temporary bandwidth differences, but a sustained two-FT producer will eventually stall behind a single-FT consumer.

There is also an opportunity specific to our five-stage prediction pipeline.

| Cycle | BAC | Single-port ICache |
|---|---|---|
| N | S1 predicts A+B | — |
| N+1 | S2 | Request A |
| N+2 | S3 TAGE | Receive A, request B |
| N+3 | S4 SC | Receive B |
| N+4 | S5 confirmation | Fill both assembly stages |
| N+5 | | Deliver A+B to Decode |

An isolated pair can therefore incur **zero additional latency** with a single ICache port.

## My proposed architecture

```text
         Two-taken BAC
               │ 2 FT/cycle
        ┌──────▼──────┐
        │  FTQ (16)   │
        └──────┬──────┘
               │
       Dual request scheduler
               │
       Shared translation
          ┌────┴────┐
          ▼         ▼
       ICache    ICache
       Bank 0    Bank 1
        32B       32B
          └────┬────┘
               ▼
          PDB (8)
               │
       ┌───────┴───────┐
       ▼               ▼
   Predecode A     Predecode B
       └───────┬───────┘
               ▼
       Ordered merge
       ≤8 instructions
               │
             Decode
```

I suggest the following.

- **FTQ:** 16 entries, two inserts and two ordered pops.
- **Fetch:** Independently schedule the oldest two pending FTs, even across BAC prediction groups.
- **ICache:** Two independently addressed 32-byte data banks selected by address bit 5, with two tag lookups.
- **Translation:** Share one translation for compatible requests within the same 4 KiB page. Serialize different-page requests initially. Preserve per-window protection checks.
- **Assembly:** Two parallel predecode paths with ordered merging into eight instruction lanes.
- **Miss handling:** Retain single miss allocation initially. Give the older request priority.

A bank conflict stalls only the younger request.

## What the experiments show

I extended the D2 trace model with an FTQ, cache request scheduler, PDB and assembly bandwidth model.

Across nine benchmarks, the 2,150 successful D2 pairs showed:

| Property | Pairs | Coverage |
|---|---:|---:|
| Same 64-byte cache line | 446 | 20.7% |
| Same 4 KiB page | 2,150 | 100% |
| Opposite 32-byte banks | 2,150 | 100% |

Opposite-bank coverage follows from our current predictor eligibility restriction. Same-page coverage is workload dependent.

### Modeled frontend cycles

Lower is better.

| Benchmark | Scalar Fetch | Dual assembly, single request | Banked dual | Unrestricted dual |
|---|---:|---:|---:|---:|
| qsort | 30,416 | 29,603 | 29,137 | 29,137 |
| Dhrystone | 50,508 | 47,007 | 45,524 | 45,524 |
| median | 1,458 | 1,383 | 1,279 | 1,279 |
| multiply | 3,706 | 3,605 | 3,512 | 3,512 |
| rsort | 34,846 | 34,799 | 34,775 | 34,757 |

A synthetic sustained stream of 256 opposite-bank pairs took **516 cycles with one request port versus 261 cycles with banked Fetch**. Increasing FTQ depth alone did not improve sustained throughput.

These are hit-only scheduling estimates. They exclude wrong-path traffic, cache misses, translation stalls and backend pressure.

