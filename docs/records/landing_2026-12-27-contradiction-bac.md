---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: B36
blocks: [BACv2]
supersedes: []
---

# Contradiction BAC L6 L11

Status: **landed, uncommitted.** Baseline `664f9ef`.
Owner method 2026-12-27: spec stands unless code form
loses no correctness/observability contract. Both spec
stands; queue B36-B37 in batch arithmetic 148 to 158
open, 144 Category B. Stray `=` untouched.

## L6 training drops — spec stands, narrowed, B36

Drain/companion drops already counted (`stale_drop`,
`delivered`, `bac_v2_cl.py:871-912`); full resolve entry
already asserts (`bpred_unit_v2_cl.py:4619-4622`). Residue:
occupied presentation slot with no resolve or
`bc_resolve_valid` false skips by `continue` before census
intake (`bac_v2_cl.py:1276-1281`), outside every census
class. Spec: occupied entry carries one resolve; never
drop silently. Conforming licenses silent training loss on
producer break. B36 asserts malformed occupied slot.

## L11 invalid response, underflow — spec stands, B37

Code folds invalid/`None` response into hist-full reject
without reading `hist_full` (`bac_v2_cl.py:1890-1895`);
spec reject encoding is valid false with `hist_full` true
only. Other invalid becomes retry stall indistinguishable
from backpressure. Finalized consume saturates
`windows_in_flight` at zero (`bac_v2_cl.py:1179-1180`),
hiding lost increment or double-consume. B37 fail-loud
both, provisional leg included.
