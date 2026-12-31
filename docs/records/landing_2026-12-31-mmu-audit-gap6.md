---
kind: landing
date: 2026-12-31
topic: mmu-audit-gap6
blocks: [MMU]
supersedes: []
---

# MMU audit gap 6 spec amendments landing

Base 245d6da. This landing is uncommitted. It dispositions
ranked gap 6 of audit_2026-12-31-mmu-spec-wiring.md in
semi-auto form. Six items land semi-auto. One item lands
by human ruling. No census row changes. This
slice re-audits no clause group.

## Items

1. Fan-out requeue and accessed/dirty union.
   Semi-auto-ruled: spec aligns to implemented and tested
   behaviour. Deciding rule: rare-case low cost. The
   primary command names the update need. No waiter command
   adds to the need. Fan-out answers each waiter that the
   primary outcome covers. A waiter that the outcome cannot
   cover re-queues as a normal miss and probes and walks
   again. A store-class waiter behind a load primary takes
   one extra walk for the dirty bit. The outcome is the
   same. A union scan of the miss queue at leaf check buys
   that rare walk with queue-wide class logic in each leaf
   path. Sections 4.5, 4.6, 4.10, 4.12, and 5 now state
   the requeue form, the split release, and the dirty-clear
   fill condition.

2. Geometry refusals. Semi-auto-ruled: spec aligns to
   implemented and tested behaviour. Deciding rule:
   implemented behaviour is hardware-sound. The accepted
   geometry space was narrower than section 2 stated, not
   wider. Set counts and `L2Sets` are powers of two, as the
   mask index needs. `DTLBPorts` is 1 to 16. Bank counts
   are at most 64, the bank mask width.
   `WalkCacheEntriesPerLevel` is 1 to 256, the one-byte
   victim index. Each refusal class already has a directed
   test in the B64 suite. Section 2 now states each bound.

3. Width parameters as fixed types. Semi-auto-ruled: spec
   aligns to implemented behaviour. Deciding rule:
   implemented behaviour is hardware-sound. Address,
   identity, and fault widths are fixed architectural
   widths in fixed types. No width was a parameter in code,
   and section 2 already said no width is a configuration
   input. The width rows leave the parameter table.
   Section 2 states each fixed width. A different width is
   a different block.

4. Dead PLRU tail. Semi-auto-ruled: code aligns to spec.
   Deciding rule: spec is functionally required and cost is
   small. Section 6 bars dead state. The data, instruction,
   and standalone PLRU arrays were sized by entries and
   indexed by set, so most bytes were dead. The arrays now
   size by set. The derived set count rides as a
   construction-checked value, the same form as the
   frontend bank-set value, because the language has no
   derived array length. Construction refuses a set count
   that differs from entries over ways. A red test first
   showed 64 bytes against 16 sets. The test now passes,
   with three mismatch refusals. Non-default test
   geometries name their derived set counts.

5. Phase order and same-cycle visibility. Semi-auto-ruled:
   spec aligns to implemented and tested behaviour.
   Deciding rule: implemented behaviour is hardware-sound.
   Section 5 stated a phase order the step does not run
   and a no-same-cycle-visibility rule the staged locals do
   not keep. Section 5 now states the run order: response
   send, data intake, instruction intake, table response
   and leaf check, fill and fan-out, update issue, L2
   probe, grant and table issue, fence and barrier work. A
   later phase sees each earlier phase write. Intake sees
   no same-cycle fill. The L2 probe sees a same-cycle fill.
   Response send reads the queue only, so a hit answer
   sends in a later cycle. The FO4 values now stand as
   targets only, with no synthesis claim behind them.

6. Standalone carve-outs. Semi-auto-ruled: spec aligns to
   implemented and tested behaviour. Deciding rule:
   implemented behaviour is hardware-sound for an alternate
   form that no composition uses. Sections 3.7 and 4.15
   now name four carve-outs. A non-canonical address
   answers a fetch page fault, with no protocol assert. A
   clear accessed bit faults, with no update port. The
   form holds no last-page entry. The form has no fence
   port, so an entry dies by overlap eviction or
   replacement only. A composition that needs a fence uses
   the integrated form. Blessing the carve-outs does not
   bless composing this form.

7. `hfence.vvma` VMID omission. Human-ruled: option (a),
   spec aligns. The user ruled on 2026-12-31. The fence
   producer supplies no VMID for `hfence.vvma`. The
   producer snapshot carries no guest root, so no VMID
   reaches the fence port. The sweep widens across VMIDs.
   The drain waits for any walker. Over-invalidation is
   architecturally sound. The cost is lost entries in
   other guests and a longer drain. No hardware cost
   stands. Sections 3.5, 4.13, 5, and 6 now state the
   widening and the drain over any walker. The address
   scope and the ASID scope still apply. No other scope
   widens. Options (b) producer VMID carriage and (c)
   guest root on the fence port do not land.

## Not in this batch

Two audit partials stand outside the gap 6 list and do not
change here: L2 probe side order under sustained data
misses, and hold-queue overflow asserts. The reset partial
closed with the platform table slice: section 4.17 states
the reset form.

## Verification

Targeted tests only. The full suite is CI work.

- `mmu_b59` 20, `mmu_b60` 13, `mmu_b61` 17, `mmu_b62` 16,
  `mmu_b63` 7, `mmu_b64` 60, `mmu_uvm` 16, `itlb` 10,
  `mmu_census` 9, `mmu` 4, `fe1_slice3` 9. Each suite
  passes with no failure.
- The PLRU size test failed before the code change at 64
  bytes against 16 sets and passes after it.
- Gates pass. The STE100 check reports 0 errors. The
  record index regenerates.

## Judgment calls

- The derived set count is a construction-checked value,
  not a section 2 parameter. Section 2 states that form.
- The standalone carve-outs document the alternate form.
  They do not make the form composable.
- The fan-out text states the outcome rule, not each
  answer-kind branch. The branch detail stays in code.
