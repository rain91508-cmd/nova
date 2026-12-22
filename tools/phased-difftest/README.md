# Pillar-1b harness: original Sail execute vs phased compute

Verification pillar 1 is *refactor vs original Sail*. This harness
produces the expected execute outcomes, from the **original upstream
Sail model's execute semantics**, for the phased-compute vectors in
`tests/isa_vectors/compute/` for the admitted P1 categories, so the
generated Rust phased compute can be compared mechanically, vector by
vector. The pyisa outcomes stored in the vectors are the secondary
reference; where they diverge from Sail, the divergence is ledgered in
`divergence_report.md`, not absorbed.

Categories (166 classes, 24 vectors each, 3,984 vectors):
`INT_ALU_RR`, `INT_ALU_RI`, `LUI_AUIPC`, `INT_ALU_CM_MV`, `BRANCH`,
`JUMP_JAL`, `JUMP_JALR`, `JUMP_CJ`, `JUMP_CJR`.

## Files

- `drive.cpp` — execute-only driver linked against the generated C++
  model from the original upstream tree. Per job it fully resets the
  model (clean mini-state), injects register assignments and PC, then
  replicates the step preamble execute depends on (`PC`, `nextPC =
  PC + enc_len`, decode, execute, one `ExecuteAs` indirection for
  compressed expansion) without fetching.
- `build.sh` — builds `drive` from env-supplied model locations.
- `run.py` — generates jobs from the vectors, runs the driver, maps
  Sail outcomes to phased result fields, compares against pyisa, and
  writes the two outputs below.
- `expected_execute.jsonl` — generated. Header line, then one record
  per vector (all 3,984, including not-drivable ones): category, class,
  tag, index within the category file, word, combo, operands, pyisa
  outcome, status, driving flags, driven encoding, PC, register
  assignments, raw Sail outcome (kind, cause, next_pc, redirects,
  x-register writes, mem/CSR access counts), mapped `phased` fields,
  and the pyisa comparison verdict.
- `divergence_report.md` — generated summary: agreement table, driving
  flag counts, divergences grouped by class with examples, and the
  not-drivable ledger.

## Rerun

Requires a built original upstream sail-riscv tree (generated C++ model;
the model is config-independent, configs are supplied at run time).
From the repository root:

    SAIL_SRC=<upstream-sail-riscv> \
    SAIL_BUILD=<upstream-sail-riscv>/build \
    SAIL_RUNTIME_INCLUDE=<sail>/share/sail/lib \
      tools/phased-difftest/build.sh /tmp/phased-difftest-drive
    python3 tools/phased-difftest/run.py \
      --drive /tmp/phased-difftest-drive \
      --out tools/phased-difftest/expected_execute.jsonl \
      --report tools/phased-difftest/divergence_report.md

`run.py` defaults: `--vectors tests/isa_vectors`,
`--config sail/config/nova_rv64_v128_e64.json`. The RV32 config is
derived from the RV64 config in `run.py` (`derive_rv32_config`: xlen,
delegation widths, VM-mode sets, address/ASID/VMID widths, trigger
context widths, hpmevent width cap; extension enables unchanged, so
Zcd stays on for the `rv32_zcd` combo) and written to the work dir.

Costs observed: driver compile ~2 s against prebuilt model libraries;
3,936 driven vectors in ~3.5 s wall (full model reset per vector).

## Mini-state and operand-faithful driving

Reset state comes from the config (M-mode, misa/extension enables from
the Nova RV64/VLEN128 config, or its RV32 derivation for `rv32_zcd`
vectors). Per vector:

- Source registers (from `classes.json` register specs) are loaded with
  the `src_val_*` operands, masked to xlen. `imm` and other
  encoding-bound operands are not injected; Sail reads them from the
  encoding, as the phased compute body reads the word.
- PC is the `pc_val` operand where present (`LUI_AUIPC`, `BRANCH`,
  `JUMP_JAL`, `JUMP_CJ`); for `JUMP_JALR` it is `npc_val - enc_len`
  (the category carries no `pc_val`); otherwise a fixed base
  (`0x80000000`). Flagged per record.
- The destination register is preset to a sentinel (when it is not also
  a source) so a missing writeback is visible; the result is taken from
  the x-register write callback during execute.

Phased operands are abstract values, not tied to the encoding's
register indices: a vector may carry a nonzero `src_val` for an x0
source field, or two different values for aliased source fields, and
an x0 destination would suppress the writeback the phased result
needs. The driven encoding therefore rewrites a register *field* to a
scratch register in exactly those cases (`src_x0_rewritten`,
`src_alias_rewritten`, `dest_x0_shadow_rewritten`, plus
`hint_encoding_shadow` where the x0 destination is a hint encoding
such as `c.addi`/`c.mv`/`c.lui`). Opcode and immediate fields are
never rewritten except canonicalization below. Legality tied to a
register field is preserved: `c.jr`/`c.jalr`/`c.addiw` with a zero
register field stay as encoded and trap illegal
(`illegal_zero_src_preserved`), matching Sail and pyisa.

Canonicalization: the vector capture field-mutated some encodings past
Sail's `encdec` guards while the pyisa decoder still decoded the class
(looser decode masks: fixed imm12/funct7 fields of unary and crypto
instructions, e.g. `clz`, `orc.b`, `zip`, `sha256sig0`, `remuw`).
Those words are Sail-illegal as encoded. The driven encoding restores
the canonical fixed field from the Sail `encdec` clause (table in
`run.py`) so the expected outcome is the class's execute semantics;
every such vector is flagged `encoding_canonicalized` and counted as
a pyisa decode-mask divergence in the report (`agree_canonicalized`
when the result then matches). Compressed words with garbage above
bit 15 are driven as their low 16 bits (`word_high_bits_dropped`).

## Mapping to phased result fields

| category | phased fields from Sail |
|---|---|
| INT_ALU_RR, INT_ALU_RI, LUI_AUIPC, INT_ALU_CM_MV | `result_0` = destination writeback value |
| BRANCH | `new_npc` = nextPC; `branch_taken` = a redirect was signalled (taken even when the target is the fall-through address) |
| JUMP_JAL, JUMP_JALR | `result_0` = link writeback; `new_npc` = nextPC |
| JUMP_CJ, JUMP_CJR | `new_npc` = nextPC |
| all | `fault_cause` = trap cause code, or null on retire; result fields are null on trap |

Values are unsigned hex at xlen width. Comparison against pyisa
normalizes pyisa's signed/unbounded Python ints modulo xlen, and
separately flags raw values outside the xlen signed/unsigned range
(`pyisa_out_of_xlen_range`).

## Not drivable

48 vectors: `Cm_jt` (24) and `Cm_jalt` (24). Upstream Sail has no
Zcmt (its config validation carries a TODO for it), and the jump-table
entry is a memory read through the `jvt` CSR, which the mini-state
does not supply. They are recorded with
`status: "not_drivable"`, reason `extension_absent_upstream_zcmt`,
never dropped. All other 3,936 vectors are driven: 3,897 retire, 39
trap illegal (15 agreeing with pyisa `IllegalInstFault`, 24 RV32
shift-immediate vectors whose shamt is out of range for RV32 while
pyisa computes).

## Limitations (mini-state fidelity)

- Execute-only: no fetch, so fetch faults, PMP/translation on the PC,
  instruction triggers and interrupts are not modelled; PC values may
  be unmapped or odd. Jump-target alignment checks inside execute
  (`jump_to`) are modelled.
- Privilege/CSR state is the config reset state (M-mode) for every
  vector; no vector in these categories reads CSR state, and the
  driver records mem/CSR access counts (all zero for the driven set)
  to keep that honest.
- Extension enables are the Nova config's, not a maximal config:
  an instruction the Nova config disables traps illegal here even if
  upstream Sail could execute it under another config. That is the
  intended target semantics. Landing-pad (Zicfilp) checks are off in
  the Nova config.
- Register-field rewrites and fixed-field canonicalization (above)
  mean the driven encoding can differ from the vector word; both are
  recorded per vector (`word` vs `driven_enc`, flags). The expected
  outcome is the class's execute semantics for the vector's operands,
  which is what phased compute implements; as-encoded legality
  divergences are ledgered, not hidden.
- RV32 vectors are driven on an RV32 derivation of the Nova config;
  Nova itself is RV64-only, so RV32 rows are reference evidence about
  pyisa width semantics, not Nova target behaviour.

Nova-authored; no licence claim (Nova licence unchosen).

## P2 harness (LSU / CSR / system)

`drive_p2.cpp` + `build_p2.sh` (upstream side), `run_p2.py`
(orchestrator/comparator), and `tests/isa_p2_harness.rs` (phased
side: P2 compute functions + a test MMU/PMP/PMA/reservation model
that applies the returned effects) implement the P2 pillar-1
differential. Both sides consume the same job protocol (reset +
injected priv/CSR/register/memory state + one or more instruction
words) and emit the same JSON outcome shape; comparison is exact
on step kind/cause/tval/tval2/excinst/gva/next-PC/post-step priv,
register writes, memory-write byte effects, and the full final
architectural state. CSR read/write *callback* streams are
ledgered as notes, not compared exact: upstream callbacks include
tracing extras (trap entry writes, read callback only on pure
reads), and final-state exactness is the stronger criterion.

Gates (`run_p2.py directed|seq|csr|pyisa|pillar1a|all`):

- `directed`: class x priv {U,S,M,VU,VS} matrix over the 103 P2
  classes plus gate variants (FS/TVM/VTVM/TSR/VTSR/TW/VTW/HU,
  envcfg CBO bits, MPRV/SPVP, delegation), misalign offsets,
  cross-page, IO/no-region EAs, aq/rl, register aliasing,
  config-off encodings (amo.b/h, amocas, lr.b, sc.h illegal in
  both), and directed Sv39/Sv48 + G-stage page/access/guest
  faults (leaf variants, SUM/MXR, A/D update, PBMT, superpage,
  PMP, implicit VS-stage PTW guest faults).
- `seq`: effect-replay sequences (directed LR/SC, AMO, CSR RMW,
  ecall/xret, fence/sfence, CBO + seeded-random streams) replayed
  phased-effects + test MMU vs upstream whole-hart execute
  stepping. Execute-only both sides: PC is tracked but does not
  fetch/select the next instruction; a sequence is an instruction
  stream applied in order. Fetch, interrupt dispatch, triggers
  and minstret increment are not modelled on either side.
- `csr`: 0..4095 x priv5 x {Read,Write,ReadWrite} = 61,440 cells
  with full dest/final-state comparison, targeted profiles (TVM,
  VTVM, FS/VS off, misa bits cleared, mseccfg seed bits,
  counteren, platform/guest-external pending inputs), and a value
  differential over the live CSRs.
- `pyisa`: P2 categories vs `tests/isa_vectors`, divergences
  classified (see the P2 section of `divergence_report.md`).
- `pillar1a`: pruned-vs-upstream program differential under the
  P2 config when both simulators are supplied
  (`PRUNED_SIM`/`UPSTREAM_SIM`).

Classified boundaries (counted, not hidden):

- FS-dirty on FP load retire is a commit obligation of the owner:
  `LoadRequest` carries no delta, so the harness applies
  FS=Dirty/SD (and vsstatus when virtual) and flags it
  (`fs_dirty_commit_obligation`). FP stores do not dirty.
- `mnret` and the four Zcf forms are Uncovered/non-admitted;
  agreement is upstream-illegal vs phased-uncovered.
- envcfg CBIE=2 is reserved and unreachable through CSR
  legalization; injecting it makes upstream execute hit
  `internal_error`, so it is excluded from the matrix. The phased
  transcription treats it as flush.
- Enables are an owner-derived snapshot per call: `cur` from
  misa/FS/VS/priv/envcfg (including the VS-gated zve chain and
  `enables.vm`), SGEI/VSEI in `platform_pending` from
  guest-external + hgeie/VGEIN. After a misa write the backend
  re-derives enables for the CSR updates in the same instruction;
  `delta.enables` remains the pre-write snapshot echo and the
  owner re-derives on the next call.
