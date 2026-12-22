# pyisa oracle vectors — manifest

Status: **secondary / regression reference**. The primary oracle for ISA semantics is the original Sail model (pillar 1: refactor vs original Sail; pillar 2: Nova vs original Sail cosim). These vectors capture the pyisa generated Python backend's behaviour as-is — including its stubs, raised-exception faults, and any divergence from Sail — for regression comparison, not as ground truth.

## Provenance

- Source: pyisa generated Python backend (`pyisa/out/riscv/isa_header.py` instruction classes + `decoder.py`), phased `compute(operands)` over the per-category operand dataclasses in `pyisa/riscv/phase_dataclasses.py`.
- Source tree git HEAD: `539475dd30c261deeba8bedecdd3c570985451b4`
- sha256 `pyisa/out/riscv/decoder.py`: `7c15ab23af68789d8f24e863527c07448c72e822859daa239cb5c2fdd58571e1`
- sha256 `pyisa/out/riscv/isa_header.py`: `8f926097e67ceba9775d09f5d55f5a583b363918f04ea7cf690560e295b27963`
- sha256 `pyisa/out/riscv/static_isa.codon.abi.json`: `de4a8671b8f7c07c20c305194cbabf81f048ee4466be3eeb5ba160d19a8f4b80`
- sha256 `pyisa/riscv/phase_dataclasses.py`: `8d93a3e99919117ccd427887c6664b21b7718e1110aeade6ae960a5dcef0bba0`
- sha256 `pyisa/riscv/phase_executor.py`: `73e2f74ed8485736d1d9d21b03aeb2382ef82c3460443e45b37f3162f8b6e1f5`
- sha256 `pyisa/riscv/runtime.py`: `10dfe7ad1300ec61fcfa738511de8bc7373d2573189f7b5caa9cc16124adc0ab`
- VLEN (generation-time): 128
- Instruction classes: 919 total, 797 covered by the static/Codon backend ABI (`static_isa.codon.abi.json` tags), 122 boundary (segment/group vector forms, absent from the ABI; Python `compute()` is a pass-through stub returning the old `vd`).
- Seed: 20261222 (per-class RNG seeded by (seed, tag); decode words by (seed, "decode32"))
- Capture: `tools/oracle/capture_pyisa_vectors.py --pyisa-root <dir-containing-pyisa>` (replay check: same command plus `--check`).

## API captured (exact)

- Registry: every `Instruction` subclass in the generated `isa_header` module (919 classes); covered set and tags from the static-backend ABI JSON.
- Decode: `Decoder().decode_inst(word_or_wrapper, rv_type=1)`; `rv_type` 1 = RV64, 0 = RV32 (the wrapper also accepts 64/32 in helpers, but the decoder compares against 0/1). `enable_zcd` is read off the machine-word wrapper: default enabled; disabling it switches the compressed FP-double encoding space to the Zcmp forms. Undecoded words return the base `Instruction` with mnemonic `"unknown"` and empty category — there is no illegal-instruction exception at decode time, and some reserved encodings (e.g. word 0) decode to a class.
- Decode snapshot per class (`classes.json`): mnemonic, category, ABI tag, opClass, numSrcRegs/numDestRegs, src/dest register spec strings, mem_size, true Is* flags. Register indices resolve from the spec strings against the word (`get_src_reg_idx`/`get_dest_reg_idx`).
- Compute: `inst.compute(operands)` where `inst` is the class instantiated with the encoding word and `operands` is the category dataclass below. Compute is not operands-only: bodies also read encoding fields from the word (imm, rm/funct3, register indices, simm5, jtindex, csr imm, vm, rlist/spimm) and `self.imm`; CSR compute also sets `self.csr_num` / `self.csr_write_valid` (captured as extra result fields). Every vector therefore carries its word.
- Faults: result dataclasses carry `fault_detect` / `fault_type`, but no generated compute body ever sets them; faults are raised exceptions (`IllegalInstFault`, `BreakpointFault`, and occasional Python errors such as `ZeroDivisionError` from vector FP divide by zero). Outcomes record the exception type and message. Exception census in this capture: {'error': 136, 'IllegalInstFault': 183, 'BreakpointFault': 24, 'ValueError': 58, 'OverflowError': 24, 'ZeroDivisionError': 40}.
- LSU compute is address-only: loads/atomics/LR-SC return `eff_addr` (load data transform happens in the memory-access phase, not captured); stores return `eff_addr` + truncated `store_data`. Vector LSU returns per-element `eff_addrs`/`elem_sizes` (and `store_data` list for stores).

## Format

All scalar integers are hex strings (`"0x..."`, `"-0x..."` for negatives) preserving the exact Python int (results may be signed, e.g. `eff_addr`; most register results are masked to 64 bits). Vector values are 128-bit hex strings (element 0 in the low bits). Lists are arrays of hex strings. Booleans are `"0x0"`/`"0x1"`.

`compute/<CATEGORY>.jsonl`: header object (operand/result field order, combos), then one array per vector: `[class, tag, word, combo, [operands...], outcome]`. `word` is a true encoding of the class (found by sweeping the decoder, then field-mutating encodings and keeping mutations that still decode to the same class); `combo` indexes `[[rv_type, enable_zcd], ...]` = `[[1, true], [0, true], [1, false]]` (rv64_zcd, rv32_zcd, rv64_zcmp_space). `outcome` is the result-field array or `{"exc": type, "msg": str}`.

Operand realizability: encoding-bound operand fields (imm, csr_num, fence succ/pred/fm, vm, Zcmp stack shape) are derived from the word; aliased fields (`base`=`src_val_0`=`scalar_val`, `vec_src`=`vec_src_0`, VV `scalar_val`=`src_val_0`) are equal; fields the Phase-A reader does not fill for a class (e.g. `vec_src_0` without a VS1 spec, `src_val_1` for single-source forms) are zero. `mstatus_tsr` is set consistent with `mstatus` bit 22 (the Phase-A reader leaves it 0). Zcmp `num_regs`/`stack_op` operands carry the encoding-derived values (reader fills 0; compute derives them from the word and ignores the operands).

`decode_random32.jsonl`: 100000 seeded random 32-bit words; `decode_compressed16.jsonl`: exhaustive 16-bit space. Line: `[word, class@rv64_zcd, class@rv32_zcd, class@rv64_zcmp_space]`, `"unknown"` when undecoded. Known/unknown counts: random32 [{'known': 84111, 'unknown': 15889}, {'known': 83349, 'unknown': 16651}, {'known': 72568, 'unknown': 27432}]; compressed16 [{'known': 57394, 'unknown': 8142}, {'known': 56554, 'unknown': 8982}, {'known': 49842, 'unknown': 15694}].

`boundary.jsonl`: the 122 uncovered classes with up to 4 true decode words each; compute marked `"uncovered"`.

## Coverage

24 vectors per covered class (12 directed edge + 12 seeded random), 19128 compute vectors total. Combo use: {'rv64_zcd': 16023, 'rv32_zcd': 2907, 'rv64_zcmp_space': 198}.
Every class (covered and boundary) has at least one true encoding from the decoder sweep; no class was unexercisable.

| category | classes | vectors | operand dataclass | operands (width) | results (width) |
|---|---:|---:|---|---|---|
| BRANCH | 8 | 192 | BranchOperands | src_val_0 (int64), src_val_1 (int64), pc_val (int64), npc_val (int64), imm (int64) | new_npc (int64), branch_taken (bool), fault_detect (bool), fault_type (int) |
| CSR | 6 | 144 | CsrOperands | src_val_0 (int64), csr_val (int64), csr_num (u12) | result_0 (int64), new_csr_val (int64), csr_num (u12), fault_detect (bool), fault_type (int), self_csr_num (u12), self_csr_write_valid (bool) |
| FPU_COMPARE | 15 | 360 | FpuCompareOperands | src_val_0 (int64), src_val_1 (int64) | result_0 (int64), flags (u5), fault_detect (bool), fault_type (int) |
| FPU_FLI | 3 | 72 | FpuFliOperands | imm (int64) | result_0 (int64), flags (u5), fault_detect (bool), fault_type (int) |
| FPU_FLOAT_TO_INT | 20 | 480 | FpuFloatToIntOperands | src_val_0 (int64), frm (u3) | result_0 (int64), flags (u5), fault_detect (bool), fault_type (int) |
| FPU_FMA | 12 | 288 | FpuFMAOperands | src_val_0 (int64), src_val_1 (int64), src_val_2 (int64), frm (u3) | result_0 (int64), flags (u5), fault_detect (bool), fault_type (int) |
| FPU_INT_TO_FLOAT | 15 | 360 | FpuIntToFloatOperands | src_val_0 (int64), frm (u3) | result_0 (int64), flags (u5), fault_detect (bool), fault_type (int) |
| FPU_RI | 15 | 360 | FpuRIOperands | src_val_0 (int64), frm (u3) | result_0 (int64), flags (u5), fault_detect (bool), fault_type (int) |
| FPU_RR | 34 | 816 | FpuRROperands | src_val_0 (int64), src_val_1 (int64), frm (u3) | result_0 (int64), flags (u5), fault_detect (bool), fault_type (int) |
| INT_ALU_CM_MV | 1 | 24 | IntAluRROperands | src_val_0 (int64), src_val_1 (int64) | result_0 (int64), fault_detect (bool), fault_type (int) |
| INT_ALU_RI | 47 | 1128 | IntAluRIOperands | src_val_0 (int64), imm (int64) | result_0 (int64), fault_detect (bool), fault_type (int) |
| INT_ALU_RR | 98 | 2352 | IntAluRROperands | src_val_0 (int64), src_val_1 (int64) | result_0 (int64), fault_detect (bool), fault_type (int) |
| JUMP_CJ | 2 | 48 | JumpCJOperands | pc_val (int64), imm (int64), jvt (int64) | new_npc (int64), fault_detect (bool), fault_type (int) |
| JUMP_CJR | 1 | 24 | JumpCJROperands | src_val_0 (int64) | new_npc (int64), fault_detect (bool), fault_type (int) |
| JUMP_JAL | 2 | 48 | JumpJalOperands | pc_val (int64), npc_val (int64), imm (int64) | result_0 (int64), new_npc (int64), fault_detect (bool), fault_type (int) |
| JUMP_JALR | 3 | 72 | JumpJalrOperands | src_val_0 (int64), npc_val (int64), imm (int64), jvt (int64) | result_0 (int64), new_npc (int64), fault_detect (bool), fault_type (int) |
| LSU_ATOMIC | 18 | 432 | LsuAtomicOperands | src_val_0 (int64), src_val_1 (int64) | eff_addr (int64), fault_detect (bool), fault_type (int) |
| LSU_FLOAT_LOAD | 7 | 168 | LsuFloatLoadOperands | src_val_0 (int64) | eff_addr (int64), fault_detect (bool), fault_type (int) |
| LSU_FLOAT_STORE | 7 | 168 | LsuFloatStoreOperands | src_val_0 (int64), src_val_1 (int64) | eff_addr (int64), store_data (int|list<int>), fault_detect (bool), fault_type (int) |
| LSU_INT_LOAD | 26 | 624 | LsuIntLoadOperands | src_val_0 (int64) | eff_addr (int64), fault_detect (bool), fault_type (int) |
| LSU_INT_STORE | 18 | 432 | LsuIntStoreOperands | src_val_0 (int64), src_val_1 (int64) | eff_addr (int64), store_data (int|list<int>), fault_detect (bool), fault_type (int) |
| LSU_LR_SC | 4 | 96 | LsuLrScOperands | src_val_0 (int64), src_val_1 (int64) | eff_addr (int64), fault_detect (bool), fault_type (int) |
| LUI_AUIPC | 4 | 96 | LuiAuipcOperands | pc_val (int64), imm (int64) | result_0 (int64), fault_detect (bool), fault_type (int) |
| PSEUDO_OP | 1 | 24 | IntAluRROperands | src_val_0 (int64), src_val_1 (int64) | result_0 (int64), fault_detect (bool), fault_type (int) |
| SYSTEM_FENCE | 1 | 24 | SystemFenceOperands | succ (u4), pred (u4), fm (u4) | fault_detect (bool), fault_type (int) |
| SYSTEM_FENCE_I | 1 | 24 | SystemFenceIOperands |  | fault_detect (bool), fault_type (int) |
| SYSTEM_PRIV | 15 | 360 | SystemPrivOperands | priv_mode (u2), mepc (int64), sepc (int64), mstatus (int64), mstatus_tsr (int64) | new_npc (int64), trap_detect (bool), trap_type (int), trap_cause (int), fault_detect (bool), fault_type (int) |
| SYSTEM_VSETVL | 3 | 72 | SystemVsetvlOperands | src_val_0 (int64), src_val_1 (int64), vtype_val (int), csr_vl (int) | result_0 (int64), new_vtype (int64), new_vl (int64), fault_detect (bool), fault_type (int) |
| VEC_ALU_VV | 321 | 7704 | VecAluVVOperands | vec_src_0 (vec128), vec_src_1 (vec128), vl (int), vtype (int), vm (u1), v0 (vec128), scalar_val (int64), src_val_0 (int64), vec_src_2 (vec128), vd (vec128) | vec_result (vec128), fault_detect (bool), fault_type (int) |
| VEC_EXTRACT_TO_SCALAR | 4 | 96 | VecExtractToScalarOperands | vec_src_1 (vec128), v0 (vec128), vl (int), vtype (int) | result_0 (int64), fault_detect (bool), fault_type (int) |
| VEC_LSU_UNIT_STRIDE_LOAD | 62 | 1488 | VecLsuUnitStrideLoadOperands | base (int64), vl (int), v0 (vec128), src_val_0 (int64), src_val_1 (int64), scalar_val (int64), vtype (int), vec_src_1 (vec128) | eff_addrs (list<int>), elem_sizes (list<int>), fault_detect (bool), fault_type (int) |
| VEC_LSU_UNIT_STRIDE_STORE | 17 | 408 | VecLsuUnitStrideStoreOperands | base (int64), vec_src (vec128), vl (int), v0 (vec128), src_val_0 (int64), src_val_1 (int64), scalar_val (int64), vtype (int), vec_src_0 (vec128), vec_src_1 (vec128) | eff_addrs (list<int>), elem_sizes (list<int>), store_data (int|list<int>), fault_detect (bool), fault_type (int) |
| ZCMP_MV | 2 | 48 | IntAluCmMVSAOperands | src_val_0 (int64), src_val_1 (int64) | result_0 (int64), result_1 (int64), fault_detect (bool), fault_type (int) |
| ZCMP_STACK | 4 | 96 | LsuCmPushPopRetOperands | sp (int64), num_regs (int), stack_op (u2), src_val_0 (int64) | result_0 (int64), new_npc (int64), stack_op (u2), num_regs (int), reg_list (list<int>), reg_values (list<int>), mem_base (int64), fault_detect (bool), fault_type (int) |
| **total covered** | **797** | **19128** | | | |
| boundary (VEC_ALU_VV segment/group) | 122 | decode only | VecAluVVOperands | — | — |

Directed edges: integer zeros/ones/sign and 32-bit boundaries, shift amounts, divide-by-zero pairings; FP +/-0, +/-1, inf, qNaN, sNaN, subnormals, max finite, narrow values zero-extended (the form compute expects; one directed NaN-boxed case per class, which some bodies reject with a Python packing error), frm 0-4 plus reserved frm=7; vector sew 8/16/32/64 x lmul 1/2/4/8 and fractional, vta/vma, vl 0/1/partial/full, masked (vm from word) with patterned v0, element edge patterns; addresses and PCs at alignment/wrap boundaries; priv modes U/S/M with TSR set/clear. Vector LSU vl is capped at 16 to bound list-result size.

## Files

Total 11187610 bytes (excluding this manifest).

| file | bytes | sha256 |
|---|---:|---|
| boundary.jsonl | 15467 | `0e9bd6861d0eb6ca86a42ed440a5c8e213ed7c9ca0e6e8fe7faa8240fd53b86b` |
| classes.json | 315454 | `347fd9d29b64a778b08b5afa2dfd80f7c293d41251e3142fc68b8af57a4fdc43` |
| compute/BRANCH.jsonl | 22587 | `03f221df66f671d26491e8a47e5810e47d959d003bae12d93e7d21a483a95da0` |
| compute/CSR.jsonl | 16892 | `d2aaa8ca6927f7d5dbfaa07ce2cabbe3416979e7458a2c60a5bb22fb07572a47` |
| compute/FPU_COMPARE.jsonl | 32012 | `4d416eba9d488e216edcf0d1bd3482166f9b6259ab2c9899c5c25611b100456c` |
| compute/FPU_FLI.jsonl | 5351 | `9d0b94a8d35c0d2c7ec426f3fd9fc486fd53d9c259575808b9cf33c22355514c` |
| compute/FPU_FLOAT_TO_INT.jsonl | 42227 | `bf4063230f25bd5fa9270d56a3f33152d16912792105b8af0fb4488e35bf4e8a` |
| compute/FPU_FMA.jsonl | 33567 | `3b9585396e2347e43326f64bcda365a452c78fe9c4b9313879ab6fff3fe605f8` |
| compute/FPU_INT_TO_FLOAT.jsonl | 31681 | `b6b6369271a9bbadc128067ff4f97422e870812a439839ac1ddeba1790b92b1e` |
| compute/FPU_RI.jsonl | 33347 | `f43592c7c6914a3aff5107122385a90bd3bbbae136aa22f8a23ece1b66efaf90` |
| compute/FPU_RR.jsonl | 83135 | `0b7faece8bb827a9f62aed0f3d485e39232736ff99052be81fc0a906fa90a989` |
| compute/INT_ALU_CM_MV.jsonl | 1940 | `a786d9ef962ee2fd3ad1c95fae5fc17b1111f203f0cba636e58520acb816d20f` |
| compute/INT_ALU_RI.jsonl | 84169 | `b382d7c8a60d123aa8b9b3ef022c9e41b9bc2e4686f2b0096772e2341405a5a4` |
| compute/INT_ALU_RR.jsonl | 190706 | `118fd5e9ed45dcbbbdd70f5212ed617b3b0e43c8a87a407152ca3d81f11400d1` |
| compute/JUMP_CJ.jsonl | 4358 | `e9c3ebe62dd4b9478c8b37fc58ef8bc171bd66f3c985861788da847e65eafaf9` |
| compute/JUMP_CJR.jsonl | 1834 | `d02094bdb12b11f362fae4588a46198249b8e49fd0713d82be6b8888eea8ec85` |
| compute/JUMP_JAL.jsonl | 4955 | `db64fc2071253e0fde0310c7b688d2f17ce538cf7320889f252a6eab03c09670` |
| compute/JUMP_JALR.jsonl | 8156 | `2223367322c0d0495244c77c46174ebab15f250fe418a6e996b247943a62da1a` |
| compute/LSU_ATOMIC.jsonl | 36996 | `7aff872584454abcd8b6a31acb9947963c65af1effe2d5b67f3abf712758396b` |
| compute/LSU_FLOAT_LOAD.jsonl | 11486 | `d6fbe9d42c5679bd00c859b6fa8ef2014a76795ecb5f5b4bd4eaa7c8ce85c0d3` |
| compute/LSU_FLOAT_STORE.jsonl | 15678 | `451cf2ea79c6bc95e413affda3df969edd152ed290750e59982582422ac8de84` |
| compute/LSU_INT_LOAD.jsonl | 43383 | `f95d2ac3849ce40bf45eef0db882a8f90e096ceed37844e09d8ec75ff1708e0b` |
| compute/LSU_INT_STORE.jsonl | 38451 | `fee6f7ab8c894b6e2706d4b9f8df864bdcf5e11b526cc2b4abc4fd12d1e26402` |
| compute/LSU_LR_SC.jsonl | 7789 | `e7e96a689dd7a4d3c27e17bf34addee36d3680ad650191c2c12c425c3175d69a` |
| compute/LUI_AUIPC.jsonl | 6990 | `4a8b0876b3ec5d96e7d69117a0e27055ea2e767d5faab567e32f5e1a171d2c66` |
| compute/PSEUDO_OP.jsonl | 1858 | `9f57b0cf363b768fcf8ce447f843adeb537c097080c85219e47dc402fcc39a08` |
| compute/SYSTEM_FENCE.jsonl | 1752 | `598896fca558dbaca15a83974e1d9d5f58cbe462c214ba47c85e2b2c03d52bd1` |
| compute/SYSTEM_FENCE_I.jsonl | 1377 | `c68accb648df6e98d79f5762d9168e37473ccc5d36007321c0650e8b8678b7f7` |
| compute/SYSTEM_PRIV.jsonl | 47345 | `a645f5656b45edb3f1682fddb5a62ffdab44e8ba1ae544a0d2c88bf8b3a860bc` |
| compute/SYSTEM_VSETVL.jsonl | 7123 | `9dd7b6532d45722ed54eb11ab2aee3b9174a620b92ff6315e7ba6f38b41df6bc` |
| compute/VEC_ALU_VV.jsonl | 2364998 | `b6b8ad3a51902e1e2b27d98fb1a866852c29eb17c28d5153f5a5996241d9fa0b` |
| compute/VEC_EXTRACT_TO_SCALAR.jsonl | 14052 | `d6c434e7863c018f8e64d51d89e95ecee319cacff1358f25e83149a59708d3f3` |
| compute/VEC_LSU_UNIT_STRIDE_LOAD.jsonl | 896474 | `a0a2e8d2e84235f19db4d817c2fb1801dfe19a0d2c8770d15a3ccafe46a91dbd` |
| compute/VEC_LSU_UNIT_STRIDE_STORE.jsonl | 173620 | `0be206fddaacafbc48c6bfe8528ad42cda4e87e2756846a3eed51ea65d38814c` |
| compute/ZCMP_MV.jsonl | 4801 | `64dee3ebe7704c931e104a60f7d845dcc018cbf3efc6b9f80db1a77195480867` |
| compute/ZCMP_STACK.jsonl | 14472 | `8300a017878239eb60f3f6f068c6e93032faf4bd74592f731c7a15976261092d` |
| decode_compressed16.jsonl | 2434933 | `30700f7d6c04444b2cc802fdc67a41fb3aef5f326055acea346214fd73735614` |
| decode_random32.jsonl | 4136194 | `2d2573ca14d29820efd32cf8a5a5301b54cb36dd8235b0ab838542446abcb4d8` |

