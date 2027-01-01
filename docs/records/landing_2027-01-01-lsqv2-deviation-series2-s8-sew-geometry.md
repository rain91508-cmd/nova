---
kind: landing
date: 2027-01-01
topic: lsqv2-deviation-series2-s8-sew-geometry
queue-id: DEV2-S8
blocks: [LSQv2_VectorLSQ, LSQv2_LoadUnit, LSQv2_StoreUnit, LSQv2_MergeBuffer]
supersedes: []
---

# LSQv2 deviation series 2 — DEV2-S8 SEW geometry landing

Branch `deviation/dev2-s8`, base `14c1741` (merged origin/main, uncommitted preserved). Rulings:
`adjudication_2026-12-31-lsqv2-deviation-series2-grill.md`
semi-auto V-1, V-8, MB-2, MB-6, MB-14, LU-2, SS-6 and
the vse lane width in SU-15, under the spec-stands /
width-by-range deciding rule. FO4 high tier: every new
form reads latched slot fields or execute-port shape;
no combinational ready chain, no pipeline stall —
participation waits stay in the queues. No queue row
exists for DEV2-S8, so none is removed. This landing
is uncommitted.

## Landed: narrowing SEW conversion, one site

- Single conversion form in VectorLSQ pure helpers
  (`eew_count_to_sew` / `sew_count_to_eew`): exact on
  the narrowing arm (`EEW > SEW`, scale by `EEW/SEW`),
  identity otherwise.
- MergeBuffer alloc latch is the conversion site:
  slot `vl`, `vstart`, and `vl_eff` latch in SEW
  units on the narrowing arm; every later comparison
  (participation, below-`vstart`, truncation alias,
  fault guard) reads converted values, never
  re-converting. `fault_elem` latches in SEW units at
  the fault edge; `vl_new` converts back to
  architectural EEW units once at the carrying fire
  (MergeBuffer section 3.4 #6a).
- Elem geometry in SEW units on the narrowing arm:
  participation mask, `elem_valid` indexing, and
  `e_first` count SEW elements per chunk
  (`VLEN/SEW`); a flow covers `EEW/SEW` SEW elements
  and reads the architectural EEW mask bit.
  Destination byte offsets stay EEW-packed. The
  indexed sub-uop window (`idx_eew > eew`) scales
  the same way: data window `VLEN/idx_eew`, chunk
  base and local lane base multiplied by `EEW/SEW`
  (without this, indexed narrowing participation
  read vacuous 0 against the converted window).
- Coalesce input converts `vl`/`vstart` once to SEW
  units (`vl_eff` in SEW units); a flow is active
  when its SEW span meets `[vstart, vl_eff)`. The
  shared kernel serves load and store, so vse lane
  placement (EEW-packed lanes, `elem_set` flow
  indices) is the same form.
- `sext` is consumed in the MergeBuffer write path:
  an EEW lane presented at a SEW lane base sign-
  extends to the full SEW lane; a packed EEW lane
  (upper bytes already carrying beat data) is left
  untouched.

## Landed: widening SEW-lane layout (FC-1(a))

User ruling FC-1(a) 2026-12-25, reaffirmed for this
slice: SEW-lane destination, `VLEN/SEW` flows, EEW
widened; option (b) end-to-end SEW lanes; spec stands.
The earlier stopped-half analysis (EEW-packed dest)
is superseded by that ruling.

- `flow_num` / `elem_flow_count` = `VLEN/max(EEW,SEW)`
  (VectorLSQ section 2); `flow_num_with_idx` /
  `elem_flow_count_with_idx` take `sew`, indexed
  sub-uop count is the smaller of the base count and
  `VLEN/idx_eew`. Decode and `validate_vec_uop` pass
  `sew`, so `nsLsElem` credits shrink on widening.
- Coalesce (shared load/store kernel): flow `e` is
  dest/source element `e` at byte `e*(SEW/8)`, EEW
  bytes low in the lane; mask bit `e`; `vl`/`vstart`
  in SEW units. Store routing reads the SEW lane low
  EEW bytes (narrowing at routing).
- MergeBuffer geometry width is SEW in every arm:
  participation, `elem_valid`, `e_first` index SEW
  elements, chunk window `VLEN/SEW`.
- Widening extension always applies on the write
  path: `sext` selects sign fill, else zero fill
  (Block shape tuple: 0=zero, 1=sign). Decode ties
  `sext=false` today (zero-extend producer); no
  sign-extend encoding producer exists yet.
- Directed pin `lsqv2_eew_ne_sew_and_indexed_sub_uop_geometry`
  updated to the ruling (flow 2, reg mask `0x0F0F`,
  participation `0b11`); strided widening flow pin
  8 -> 4.

Residuals named: store `fault_latch` element stays
in architectural EEW units at the trap boundary
(internal SEW form is MergeBuffer-side only);
narrowing mask read replicates the architectural
EEW mask bit across the SEW span (composed mask
slice is EEW-indexed).

## Tests (red first, UVM-style block tests)

Six `dev2_s8_*` tests in `tests/lsqv2_uvm.rs` with
an `lsqv2_dev2_s8_clause` coverpoint (SEW/EEW
relation cross, conversion single-count; illegal
bins: double conversion, widening SEW-lane layout).
Red before the fix: 3 fail for the defect reason
(narrowing participation 0 vs `0xFF00`, alloc latch
`(2,1,2)` vs `(16,8,16)`, sext upper bytes old
value vs sign fill), 2 regression arms pass
(coalesce lane cross, `vl_new` single conversion).
Widening red first: flow count 16 vs 2, zext upper
bytes old_vd `0xAA` vs zero fill. Green after: 6/6.
The indexed-narrowing participation arm was likewise
red (0 vs `0xFF00`) against the first narrowing form
and green after the window scaling above.

- `lsqv2_uvm`: 127/127.
- Directed: foundations 14/14, ledgers 5/5,
  paired_neighbour 3/3, pipelines 3/3, queues 3/3,
  store_vec 6/6 (includes the EEW-geometry pin
  `lsqv2_eew_ne_sew_and_indexed_sub_uop_geometry`).
- Integration 11/12: the one failure
  (`lsqv2_s2_same_cycle_vec_load_dispatch_vacuous_exec_and_w46_free`,
  VectorLSQ accept-budget assert) reproduces
  identically on HEAD source without this slice;
  pre-existing, not S8-caused, left to its owner.
- cachehier TB (`o3_core_cachehier_tb`): 8/8.
- Full suite / ACT4 to CI, not run locally.

## Ratchet notes

None. Pure helpers stay in the existing `cl_pure`
modules; no framework gap found.
