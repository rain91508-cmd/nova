---
kind: landing
date: 2026-12-31
topic: lsqv2-aq-rl-queue-park
queue-id: none
blocks: [LSQv2_Block, LSQv2_LoadUnit, LSQv2_LoadQueueReplay, LSQv2_VirtualStoreQueue, LSQv2_PhysicalStoreQueue, LSQv2_StoreUnit, LSQv2_LSQParentCL]
supersedes: []
---

# AMO aq/rl queue-park ordering — spec fold (draft)

Status: draft, uncommitted. Spec only, no code.
User ruled do spec fold 2026-12-31. Spec chat confirmed
residue not covered: aq younger load, rl vs older load.

Direction: no pipeline stall, queue wait only, stall on
resource exhaustion. Program order, no address match.

Covered already: C_ST rl older store drain; aq anchor
placeholder younger store.

Fold: C_AQ LRQ park, aq_ref wake ld_wb_ptr past ref;
rl PSQ drain gate is_release + lq_snap vs ld_wb_ptr;
is_acquire + lq_snap carriage execute_store_addr.
