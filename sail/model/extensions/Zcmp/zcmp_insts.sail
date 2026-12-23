// =======================================================================================
// This Sail RISC-V architecture model, comprising all files and
// directories except where otherwise noted is subject the BSD
// two-clause license in the LICENSE file.
//
// SPDX-License-Identifier: BSD-2-Clause
// =======================================================================================

// Zcmp: push/pop stack operations and double moves (Nova P5,
// authored in this fork; absent upstream). Encodings and semantics
// follow the RISC-V Zc (code-size reduction) specification. The
// cm.push/pop/popret/popretz and cm.mva01s/mvsa01 encodings reuse
// the c.fsdsp encoding space, so Zcmp is architecturally
// incompatible with Zcd: a hart implements one or the other. The
// Nova config supports both and the phased decode API selects
// between them with its enable_zcd parameter, modelled here as
// currentlyEnabled(Zcmp) requiring not(currentlyEnabled(Zcd)).
// On a fixed hart that selector is the implementation choice, not
// a dynamic misa toggle; see sail/PATCHES.md (P5).
function clause currentlyEnabled(Ext_Zcmp) =
  hartSupports(Ext_Zcmp) & currentlyEnabled(Ext_Zca) &
  not(currentlyEnabled(Ext_Zcd))

// Register-list decoding: rlist 4..14 encodes 1..11 registers,
// rlist 15 encodes 13 ({ra, s0-s11}); rlist 0..3 is reserved.
// List order is ra, s0, s1, s2, ..., s11.
function zcmp_nreg(rlist : bits(4)) -> int =
  if rlist == 0xF then 13 else unsigned(rlist) - 3

function zcmp_reg(i : int) -> regidx =
  match i {
    0 => regidx_offset_range(zreg, 1),  // ra
    1 => regidx_offset_range(zreg, 8),  // s0
    2 => regidx_offset_range(zreg, 9),  // s1
    3 => regidx_offset_range(zreg, 18),  // s2
    4 => regidx_offset_range(zreg, 19),  // s3
    5 => regidx_offset_range(zreg, 20),  // s4
    6 => regidx_offset_range(zreg, 21),  // s5
    7 => regidx_offset_range(zreg, 22),  // s6
    8 => regidx_offset_range(zreg, 23),  // s7
    9 => regidx_offset_range(zreg, 24),  // s8
    10 => regidx_offset_range(zreg, 25), // s9
    11 => regidx_offset_range(zreg, 26), // s10
    _ => regidx_offset_range(zreg, 27)   // s11
  }

// stack_adj = align16(nreg * reg_bytes) + spimm * 16.
function zcmp_stack_adj(rlist : bits(4), spimm : bits(2)) -> int = {
  let frame = zcmp_nreg(rlist) * xlen_bytes;
  let aligned = quot_round_zero(frame + 15, 16) * 16;
  aligned + unsigned(spimm) * 16
}

// Double-move s-register field: 0->s0(x8), 1->s1(x9), 2->s2(x18),
// 3->s3(x19), ..., 7->s7(x23).
function zcmp_sreg(field : bits(3)) -> regidx =
  regidx_offset_range(zreg,
    if unsigned(field) < 2 then 8 + unsigned(field)
    else 16 + unsigned(field))

// cm.push: store the register list at the top of the new frame
// (ra at the lowest address, just below the old sp at the top),
// then sp -= stack_adj. Stores are performed in list order; on a
// fault sp is unchanged and earlier stores may be visible, so a
// retry from the unchanged sp is idempotent.
function zcmp_push(rlist : bits(4), spimm : bits(2)) -> ExecutionResult = {
  let nreg = zcmp_nreg(rlist);
  let adj = zcmp_stack_adj(rlist, spimm);
  var failed : option(ExecutionResult) = None();
  foreach (i from 0 to 12) {
    if i < nreg & failed == None() then {
      let offset : xlenbits =
        to_bits_truncate(xlen, (i - nreg) * xlen_bytes);
      let reg = zcmp_reg(i);
      let res : option(ExecutionResult) =
        if xlen == 32
        then match vmem_write(sp, offset, 4, X(reg)[31..0],
                              Store(Data), false, false, false) {
               Ok(_) => None(), Err(e) => Some(e) }
        else match vmem_write(sp, offset, 8, X(reg),
                              Store(Data), false, false, false) {
               Ok(_) => None(), Err(e) => Some(e) };
      failed = res;
    };
  };
  match failed {
    Some(e) => e,
    None() => {
      X(sp) = X(sp) - to_bits_truncate(xlen, adj);
      RETIRE_SUCCESS
    }
  }
}

// cm.pop / cm.popret / cm.popretz: load the register list from
// the top of the frame (base = sp + stack_adj - nreg*reg_bytes),
// sp += stack_adj; popret/popretz then jump to the loaded ra
// (bit 0 cleared), popretz also zeroes a0. Loads commit
// all-or-nothing: on a fault no register or sp update is visible.
function zcmp_pop(rlist : bits(4), spimm : bits(2),
                  ret : bool, zero_a0 : bool) -> ExecutionResult = {
  let nreg = zcmp_nreg(rlist);
  let adj = zcmp_stack_adj(rlist, spimm);
  var loaded : vector(13, xlenbits) = vector_init(zeros());
  var failed : option(ExecutionResult) = None();
  foreach (i from 0 to 12) {
    if i < nreg & failed == None() then {
      let offset : xlenbits =
        to_bits_truncate(xlen, adj + (i - nreg) * xlen_bytes);
      let res : result(xlenbits, ExecutionResult) =
        if xlen == 32
        then match vmem_read(sp, offset, 4, Load(Data),
                             false, false, false) {
               Ok(data) => Ok(sign_extend(data)), Err(e) => Err(e) }
        else vmem_read(sp, offset, 8, Load(Data), false, false, false);
      match res {
        Ok(data) => loaded[i] = data,
        Err(e) => failed = Some(e)
      };
    };
  };
  match failed {
    Some(e) => e,
    None() => {
      foreach (i from 0 to 12) {
        if i < nreg then X(zcmp_reg(i)) = loaded[i];
      };
      X(sp) = X(sp) + to_bits_truncate(xlen, adj);
      if zero_a0 then X(regidx_offset_range(zreg, 10)) = zeros(); // a0
      if ret then jump_to([loaded[0] with 0 = 0b0])
      else RETIRE_SUCCESS
    }
  }
}

union clause instruction = CM_PUSH : (bits(4), bits(2))

mapping clause encdec_compressed = CM_PUSH(rlist, spimm)
  <-> 0b101 @ 0b11000 @ rlist @ spimm @ 0b10
  when currentlyEnabled(Ext_Zcmp) & unsigned(rlist) >= 4

function clause execute CM_PUSH(rlist, spimm) = zcmp_push(rlist, spimm)

mapping clause assembly = CM_PUSH(rlist, spimm)
  <-> "cm.push" ^ spc() ^ hex_bits_8(rlist @ spimm @ 0b00)

// *****************************************************************
union clause instruction = CM_POP : (bits(4), bits(2))

mapping clause encdec_compressed = CM_POP(rlist, spimm)
  <-> 0b101 @ 0b11010 @ rlist @ spimm @ 0b10
  when currentlyEnabled(Ext_Zcmp) & unsigned(rlist) >= 4

function clause execute CM_POP(rlist, spimm) =
  zcmp_pop(rlist, spimm, false, false)

mapping clause assembly = CM_POP(rlist, spimm)
  <-> "cm.pop" ^ spc() ^ hex_bits_8(rlist @ spimm @ 0b00)

// *****************************************************************
union clause instruction = CM_POPRETZ : (bits(4), bits(2))

mapping clause encdec_compressed = CM_POPRETZ(rlist, spimm)
  <-> 0b101 @ 0b11100 @ rlist @ spimm @ 0b10
  when currentlyEnabled(Ext_Zcmp) & unsigned(rlist) >= 4

function clause execute CM_POPRETZ(rlist, spimm) =
  zcmp_pop(rlist, spimm, true, true)

mapping clause assembly = CM_POPRETZ(rlist, spimm)
  <-> "cm.popretz" ^ spc() ^ hex_bits_8(rlist @ spimm @ 0b00)

// *****************************************************************
union clause instruction = CM_POPRET : (bits(4), bits(2))

mapping clause encdec_compressed = CM_POPRET(rlist, spimm)
  <-> 0b101 @ 0b11110 @ rlist @ spimm @ 0b10
  when currentlyEnabled(Ext_Zcmp) & unsigned(rlist) >= 4

function clause execute CM_POPRET(rlist, spimm) =
  zcmp_pop(rlist, spimm, true, false)

mapping clause assembly = CM_POPRET(rlist, spimm)
  <-> "cm.popret" ^ spc() ^ hex_bits_8(rlist @ spimm @ 0b00)

// *****************************************************************
// cm.mva01s: a0 <- sreg1, a1 <- sreg2 (identical sources allowed).
union clause instruction = CM_MVA01S : (bits(3), bits(3))

mapping clause encdec_compressed = CM_MVA01S(r1s, r2s)
  <-> 0b101011 @ r1s @ 0b11 @ r2s @ 0b10
  when currentlyEnabled(Ext_Zcmp)

function clause execute CM_MVA01S(r1s, r2s) = {
  let v1 = X(zcmp_sreg(r1s));
  let v2 = X(zcmp_sreg(r2s));
  X(regidx_offset_range(zreg, 10)) = v1; // a0
  X(regidx_offset_range(zreg, 11)) = v2; // a1
  RETIRE_SUCCESS
}

mapping clause assembly = CM_MVA01S(r1s, r2s)
  <-> "cm.mva01s" ^ spc() ^ hex_bits_8(0b00 @ r1s @ r2s)

// *****************************************************************
// cm.mvsa01: sreg1 <- a0, sreg2 <- a1 (destinations must differ).
union clause instruction = CM_MVSA01 : (bits(3), bits(3))

mapping clause encdec_compressed = CM_MVSA01(r1s, r2s)
  <-> 0b101011 @ r1s @ 0b01 @ r2s @ 0b10
  when currentlyEnabled(Ext_Zcmp) & r1s != r2s

function clause execute CM_MVSA01(r1s, r2s) = {
  let v1 = X(regidx_offset_range(zreg, 10)); // a0
  let v2 = X(regidx_offset_range(zreg, 11)); // a1
  X(zcmp_sreg(r1s)) = v1;
  X(zcmp_sreg(r2s)) = v2;
  RETIRE_SUCCESS
}

mapping clause assembly = CM_MVSA01(r1s, r2s)
  <-> "cm.mvsa01" ^ spc() ^ hex_bits_8(0b00 @ r1s @ r2s)
