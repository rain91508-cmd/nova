// =======================================================================================
// This Sail RISC-V architecture model, comprising all files and
// directories except where otherwise noted is subject the BSD
// two-clause license in the LICENSE file.
//
// SPDX-License-Identifier: BSD-2-Clause
// =======================================================================================

// Zcmt: table jumps cm.jt / cm.jalt (Nova P5, authored in this
// fork; absent upstream). Encodings and semantics follow the
// RISC-V Zc specification: index 0..31 is cm.jt, 32..255 is
// cm.jalt; the target is loaded from the jump table at
// jvt.BASE + index * (XLEN/8) with instruction-fetch permission,
// bit 0 of the entry is cleared, and cm.jalt links ra = pc + 2.
// Like Zcmp the encodings reuse the c.fsdsp space and are
// incompatible with Zcd; see zcmp_insts.sail for the selector
// modelling. Zcmt also requires Zicsr (the jvt CSR).
function clause currentlyEnabled(Ext_Zcmt) =
  hartSupports(Ext_Zcmt) & currentlyEnabled(Ext_Zca) &
  currentlyEnabled(Ext_Zicsr) & not(currentlyEnabled(Ext_Zcd))

// jvt CSR (0x017, URW): BASE in bits XLEN-1:6 (64-byte aligned),
// MODE in bits 5:0. Only MODE=0 (jump-table mode) is implemented;
// MODE is WARL and writes of other values are ignored (read as 0),
// so the table-jump instructions never see a reserved MODE via
// CSR writes. State-enable (Smstateen) gating of jvt is not
// modelled: the Nova config has Smstateen off.
register jvt : xlenbits

mapping clause csr_name_map = 0x017 <-> "jvt"
function clause is_CSR_accessible(0x017, _priv, _access_type) =
  currentlyEnabled(Ext_Zcmt)
function clause read_CSR(0x017) = jvt
function clause write_CSR(0x017, value) = {
  jvt = [value with 5..0 = 0b000000];
  Ok(jvt)
}

function zcmt_jump(index : bits(8), link : bool) -> ExecutionResult = {
  // MODE is WARL-zero in this model (see write_CSR above); the
  // check keeps the reserved-MODE behaviour explicit if the
  // register is ever seeded by other means.
  if jvt[5..0] != 0b000000 then Illegal_Instruction()
  else {
    let addr : xlenbits = [jvt with 5..0 = 0b000000] +
      to_bits_truncate(xlen, unsigned(index) * xlen_bytes);
    let res : result(xlenbits, ExecutionResult) =
      if xlen == 32
      then match vmem_read_addr(Virtaddr(addr), 4,
                                LoadExecute(Data),
                                default_access_info(LoadExecute(Data)),
                                false, false, false) {
             Ok(data) => Ok(zero_extend(data)), Err(e) => Err(e) }
      else vmem_read_addr(Virtaddr(addr), 8,
                          LoadExecute(Data),
                          default_access_info(LoadExecute(Data)),
                          false, false, false);
    match res {
      Err(e) => e,
      Ok(entry) => {
        let target : xlenbits = [entry with 0 = 0b0];
        match jump_to(target) {
          Retire_Success() => {
            if link then X(ra) = get_next_pc();
            Retire_Success()
          },
          failure => failure
        }
      }
    }
  }
}

union clause instruction = CM_JT : bits(8)

mapping clause encdec_compressed = CM_JT(index)
  <-> 0b101 @ 0b000 @ index @ 0b10
  when currentlyEnabled(Ext_Zcmt) & unsigned(index) < 32

function clause execute CM_JT(index) = zcmt_jump(index, false)

mapping clause assembly = CM_JT(index)
  <-> "cm.jt" ^ spc() ^ hex_bits_8(index)

// *****************************************************************
union clause instruction = CM_JALT : bits(8)

mapping clause encdec_compressed = CM_JALT(index)
  <-> 0b101 @ 0b000 @ index @ 0b10
  when currentlyEnabled(Ext_Zcmt) & unsigned(index) >= 32

function clause execute CM_JALT(index) = zcmt_jump(index, true)

mapping clause assembly = CM_JALT(index)
  <-> "cm.jalt" ^ spc() ^ hex_bits_8(index)
