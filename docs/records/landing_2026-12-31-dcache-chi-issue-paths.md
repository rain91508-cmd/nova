---
kind: landing
date: 2026-12-31
topic: dcache-chi-issue-paths
queue-id: B3
blocks: [PL2, L1DCache, CacheCtrl]
supersedes: []
---

# DCache CHI issue paths, address space, critical bypass landing

Baseline e14529c (legacy probe removal committed locally, no
push). This landing is uncommitted, no push. Targeted tests only.

## MakeUnique, Evict, CMO issue

The wire adapter already issued and completed these operations;
origination and completion handling now live in PL2. The record
pool generalizes: each record carries its CHI operation and an
optional following CMO, so copyback, CMO and Evict share
exactly-once owner identity, acknowledgement gating and same-line
serialization. Only copyback records carry data; zero-data records
never overlay freshness or block snoops.

A full-overwrite store miss issues MakeUnique (mask union
rechecked at issue: full MakeUnique, partial ReadUnique, else
ReadClean) instead of fabricating a UniqueDirty install; a
Shared-resident full overwrite presents the MakeUnique form of
the permission seam, partial writes and CAS keep CleanUnique.
Error or Invalid installs nothing; a Shared return installs
SharedDirty with the held bytes. No grant is fabricated.

Maintenance issues externally: clean or absent CLEAN is
CleanShared, FLUSH and plain INVAL are CleanInvalid, and
destructive INVAL is MakeInvalid with no copyback. A dirty
resident copies back first and the CMO follows from the same
record; the acknowledgement waits for CMO completion, and a
failed copyback suppresses the CMO and restores dirty. The
destructive permission is a distinct operation value; no composed
originator presents it yet, so architectural destructive
invalidation remains residue. A clean victim at install issues
Evict when a record slot is free and falls back to permitted
silent removal under pool pressure; dirty victims still write
back, and warm-shutdown removal stays silent for link liveness.

## Address space

The line key is aligned PA plus CHI address space (spec 0/2.1);
the only named space is NS, Secure or Non-secure. No PASpace,
Realm or Root form is invented, and ASID/VMID stay translation
identities outside cache tags. Every boundary form carries
`space` with a clean PA; inside L1D and PL2 the space is one tag
bit in the internal key, so tag, MSHR, victim, writeback, snoop,
push, waiter and store-buffer comparisons are full-key and the
same PA in both spaces coexists with distinct data. REQ and SNP
flits pack NS, retries preserve it, the duplicate-transaction
rule keys on space plus line, space above 1 refuses, an NS DVM
flit refuses as reserved, and endpoint classification is per
space. Default space 0 preserves prior behavior and flit bits.
No local producer presents Non-secure yet because no clause names
a secure-state source; carriage, matching and wire handling are
live for inbound NS snoops and a future producer. The ICache tag
carries no space per its spec.

## Critical-data bypass

Spec 3.4 permits sector delivery before the rest of the line
when selection, permission, order and error status are final.
The wire queues one critical-beat event per owner-correlated
allocating read only with a final non-Invalid verdict, no error
on received beats, and the line still incomplete; data ahead of
its separate response queues nothing until that response lands.
The event carries space, and PL2 matches it against the live load
entry full key. A waiter returns early only when its complete
byte selection lies inside the received beats, under the same
return budget, exactly once; installation, push, retirement and
snoop ordering still wait for the full line. A later error beat
faults only unresolved demands and suppresses installation.
Queue overflow drops the early event counted; completion remains
the guarantee. Store merges and service demands settle at
install.

## Verification

New directed tests: `dcache_chi_issue_uvm` 4/4,
`dcache_chi_addrspace_uvm` 5/5, `dcache_chi_crit_uvm` 3/3.
Adjacent targeted: demand wire 7/7, CleanUnique 13/13, TXREQ
8/8, snoop evict 11/11, snoop 11/11, PL2 CHI 17/17, NC endpoint
12/12, link deactivation 7/7, paired composed 2/2, CHI wire 6/6,
warm shutdown 5/5. The warm-shutdown and CHI-wire composed waits
now budget the spec-geometry scan (2048 sets, two passes); the
prior budgets were unsatisfiable at composed geometry and failed
at baseline. No full suite run.

## Residue

B3 stays open: destructive-INVAL originator, Non-secure producer
source, ICache space aliasing if a fetch source presents
Non-secure, DVM address-space semantics, testbench home memory
keyed by PA only, composed cycle-level early-return assertion,
MMU service early return, structural emulation, platform
binding, identity/order gaps, composed concurrent random.
