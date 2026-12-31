---
kind: landing
date: 2026-12-31
topic: mmu-census-partials
queue-id: B64
blocks: [MMU, ITLB]
supersedes: []
---

# MMU census partials landing

Branch `mmu-s1-b62`, reset to `origin/main` `f5149f9`
(PBMTE gating). A backup ref of the prior tip stands
before the reset. This landing is uncommitted. No push
and no CI ran; targeted tests only, the full suite
stands with CI. It closes the section 0 and section
4.15 partial rows of the verification census
(`verification_2026-12-29-mmu-uvm.md`). The section 3.6
and 4.14 partial rows stay partial: fetch restart PC
is frontend-owned and out of this slice.

Census before: 25 covered, 4 partial, 0 unmatched.
Census after: 27 covered, 2 partial, 0 unmatched.

## Section 0 multi-hit

The spec states the invariant and the mechanism: at
most one entry matches one lookup, a multi-hit is a
protocol violation, an assertion fails the run, and no
priority rule decides it (section 0); overlap eviction
precedes each fill and the single-hit invariant is
structural (section 4.12). The code held the eviction
half and not the assertion half: each array lookup
broke on the first match, a silent priority rule. No
multi-hit assertion existed at any lookup site.

Fill census, by site:

- L1 arrays (data and instruction, composed form):
  `l1_fill` evicts each same-scope overlapping entry in
  each set it writes before the write. A 4K fill writes
  its home set; a large-page fill writes one copy in
  each set, so the set one lookup probes holds no
  overlapping same-scope pair. Scope is kind, then
  global-or-ASID, then VMID for combined entries
  (`scope_overlap`), which matches the tag-scope
  intersection rules of section 4.2: a global entry
  intersects each ASID, kinds never match across, and
  combined entries of distinct VMID never match one
  lookup. The last-page entries are single copies,
  invalidated by each overlapping fill, and answer only
  on an exact context match.
- L2 TLB: walker fills, the guest-stage row fill, and
  L2 refill fills each evict overlapping same-scope
  entries in the probed set before the write. The set
  index comes from bits above the 2M offset, so each
  overlapping 4K or 2M entry shares the set; a 1G leaf
  enters as its containing 2M unit only. Refill into an
  L1 array runs the same `l1_fill` eviction.
- Walk cache: a pointer fill replaces the entry with
  the same stage, level, prefix, and identity tags, or
  takes the precomputed victim slot. No duplicate key
  stands in one array.
- Standalone form: the fill evicts each overlapping
  same-scope entry in each set, then writes one copy in
  each set at native size (4K writes its one set).
- Fence and refill: a fill in the fence drain dies at
  the sweep; a post-fence fill carries the new
  generation and never joins a pre-fence walk. The
  refill after a fence is the one resident entry for
  its scope.

Verdict: a multi-hit is unreachable through the fill
paths, by construction. The missing half was the
assertion. Each array lookup now counts its matches
and asserts at most one: data L1, instruction L1, L2
on each side, the L2 guest-stage probe, both walk
cache probes, and the standalone lookup. The count is
a simulation protocol check in the shape of the root
mode assert; it adds no datapath and no merge point.

Evidence in `tests/mmu_census.rs`: an enumeration of
ordered fill pairs and triples over size (4K, 2M, 1G),
ASID, global, kind, and VMID through `l1_fill`, with
eight probe contexts checked after each fill;
behavioral overlap orders in the composed form (4K
then 2M then global, and the reverse, across address
spaces); one virtual address resident under single
stage, VMID 5, and VMID 6 scopes at once; fence then
remap then refill; and direct preload of two matching
entries in each form, which now fails the section 0
assertion instead of answering by priority.

## Section 4.15 standalone form

The standalone walk is a first-stage walk and the
machine enable bit alone gates its leaf value
(section 4.15). First stage names the single-stage
tables: no guest request walks them (section 4.9),
and the virtual-supervisor stage takes both enable
bits (section 4.8). The entry carries no VMID and no
combined bit, and the form holds no guest fault
taxonomy. The form is single-stage only; two-stage
translation stands with the integrated form, and the
two forms never serve one requester at one time
(section 1).

The code identity-translated a virtualized request in
this form, which no clause assigns: identity stands
for a bare root, a machine-mode fetch, and two bare
guest roots in the integrated regime (section 4.1),
never for a virtualized presentation as such. That
residue is removed. A virtualized presentation (`v`
or `force_virt`) now asserts at presentation, in the
shape of the root mode protocol assert, and the
identity decode names bare and machine mode only.
Section 4.15 now states the single-stage boundary and
the assertion in the spec text.

Execute permission: the leaf permission bits return
in the response `perm` field on the walk answer and
on the hit answer, execute bit included. A leaf
without the execute bit fills and answers with the
bit clear; the instruction cache checks the bit.
This matches the recorded B63 judgment and now stands
in section 4.15. No code change was needed on this
clause; directed tests pin walk and hit, execute and
non-execute.

## Judgment calls

- The standalone boundary reads as single-stage only
  from the first-stage walk and machine-enable-only
  gate, against implementing a virtual-supervisor
  walk in this form. The alternative would duplicate
  the integrated two-stage walker, its combined entry,
  and its fault taxonomy in the alternate form, which
  section 1 assigns to one form at a time. If the
  owner rules the standalone form two-stage, this
  slice flips to that implementation and the assert
  comes out.
- The virtualized assert fires on presentation even
  with both guest roots bare. The producer presents a
  virtualized regime to the integrated form; the
  standalone form takes no virtualized presentation in
  any root state, so the boundary stays one check.
- Multi-hit counting covers the walk cache probes as
  well as the translation arrays. A pointer entry
  answers no translation, but section 0 states the
  invariant for one lookup without a structure
  exception, and the fill already dedups the key.
- New tests stand in `tests/mmu_census.rs`, not in a
  slice suite, because the slice spans the composed
  form, the standalone form, and the fill mechanism.

## Verification

Targeted suites only (`cargo test --locked --test
<suite>` each), all passed: `mmu_census` 9, `mmu` 4,
`itlb` 9, `mmu_uvm` 16, `mmu_b59` 15, `mmu_b60` 11,
`mmu_b61` 17, `mmu_b62` 16, `mmu_b63` 7, `mmu_b64`
56, `mmu_pma` 16. Two `mmu_b64` standalone tests now
expect the section 4.15 virtualized-presentation
assert in place of the guest root mode assert in this
form; the composed guest root mode asserts stand.
Gates: `tools/run_gates.sh` passes, STE100 0 errors,
record index regenerated. No full suite ran.
