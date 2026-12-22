/* Phased ISA layer (Nova Sail P1): pure compute/decode shapes for the
   nine admitted categories (166 pyisa classes). Semantics are transcribed
   from the Sail execute clauses in this model (extensions/I, M, B, C, K,
   Zicond) with register/PC effects replaced by operands/results and traps
   replaced by Fault-as-data. Execute clauses are untouched; this layer
   calls only pure helpers from the model (AES/SM4 sbox helpers, brev8,
   rev8, carryless_mul/r, count_ones and the prelude rotate/count
   primitives). Width is pinned to 64 bits (Nova config xlen=64); the
   RV32-only forms admitted here (aes32*, sha512*sig/sum*r, zip, unzip)
   compute on the low 32 bits and zero-extend, matching the phased
   operand/result convention. Other 32-bit-result forms follow the Sail
   execute clause at xlen=64 (sign_extend where the clause sign-extends).
   Operand/result fields mirror the pyisa phase dataclasses, with three
   documented additions: `word` (encoding word; pyisa compute also reads
   word fields, e.g. aes32/sm4 bs, and reserved-encoding checks),
   `zca_enabled` on control categories (jump_to alignment fault), and
   the imm convention noted per category in README/API docs. */

enum Tag = {
  TagUnknown,
  /* INT_ALU_RR (98) */
  TagAdd, TagAddUw, TagAddw, TagAes32dsi, TagAes32dsmi, TagAes32esi,
  TagAes32esmi, TagAes64ds, TagAes64dsm, TagAes64es, TagAes64esm, TagAes64ks2,
  TagAnd, TagAndn, TagBclr, TagBext, TagBinv, TagBrev8,
  TagBset, TagCAdd, TagCAddw, TagCAnd, TagCMul, TagCNot,
  TagCOr, TagCSextB, TagCSextH, TagCSub, TagCSubw, TagCXor,
  TagCZextB, TagCZextH, TagCZextW, TagClmul, TagClmulh, TagClmulr,
  TagClz, TagCpop, TagCtz, TagCzeroEqz, TagCzeroNez, TagDiv,
  TagDivu, TagDivuw, TagDivw, TagMax, TagMaxu, TagMin,
  TagMinu, TagMul, TagMulh, TagMulhsu, TagMulhu, TagMulw,
  TagOr, TagOrn, TagPack, TagPackh, TagPackw, TagRem,
  TagRemu, TagRemuw, TagRemw, TagRev8, TagRol, TagRolw,
  TagRor, TagRorw, TagSextB, TagSextH, TagSh1add, TagSh1addUw,
  TagSh2add, TagSh2addUw, TagSh3add, TagSh3addUw, TagSha512sig0h, TagSha512sig0l,
  TagSha512sig1h, TagSha512sig1l, TagSha512sum0r, TagSha512sum1r, TagSll, TagSllw,
  TagSlt, TagSltu, TagSm4ed, TagSm4ks, TagSra, TagSraw,
  TagSrl, TagSrlw, TagSub, TagSubw, TagXnor, TagXor,
  TagXperm4, TagXperm8,
  /* INT_ALU_RI (47) */
  TagAddi, TagAddiw, TagAes64im, TagAes64ks1i, TagAndi, TagBclri,
  TagBexti, TagBinvi, TagBseti, TagCAddi, TagCAddi16sp, TagCAddi4spn,
  TagCAddiw, TagCAndi, TagCSlli, TagCSrai, TagCSrli, TagClzw,
  TagCpopw, TagCtzw, TagOrcB, TagOri, TagOriHint, TagRori,
  TagRoriw, TagSha256sig0, TagSha256sig1, TagSha256sum0, TagSha256sum1, TagSha512sig0,
  TagSha512sig1, TagSha512sum0, TagSha512sum1, TagSlli, TagSlliUw, TagSlliw,
  TagSlti, TagSltiu, TagSm3p0, TagSm3p1, TagSrai, TagSraiw,
  TagSrli, TagSrliw, TagUnzip, TagXori, TagZip,
  /* LUI_AUIPC (4) */
  TagAuipc, TagCLi, TagCLui, TagLui,
  /* INT_ALU_CM_MV (1) */
  TagCMv,
  /* BRANCH (8) */
  TagBeq, TagBge, TagBgeu, TagBlt, TagBltu, TagBne,
  TagCBeqz, TagCBnez,
  /* JUMP_JAL (2) */
  TagCJal, TagJal,
  /* JUMP_JALR (3) */
  TagCJalr, TagCmJalt, TagJalr,
  /* JUMP_CJ (2) */
  TagCJ, TagCmJt,
  /* JUMP_CJR (1) */
  TagCJr
}

enum Category = {
  CatIntAluRr, CatIntAluRi, CatLuiAuipc, CatIntAluCmMv, CatBranch,
  CatJumpJal, CatJumpJalr, CatJumpCj, CatJumpCjr, CatUnknown
}

union Fault = { IllegalInst : unit, Breakpoint : unit, Uncovered : Tag }

enum DecodeStatus = { DecodeAdmitted, DecodeNonAdmitted, DecodeIllegal }

/* Extension-enable snapshot for decode: every currentlyEnabled /
   hartSupports query in the sliced encdec is lowered by the sail-rust
   backend to a field of this struct (primitive-cut substitution), and
   xlen reads are lowered to `xlen`. Field defaults for the Nova config
   are provided by the hand-written Rust seam. `zcd`/`zcmp_space` encode
   the pyisa enable_zcd switch; see phased_decode.sail. */
struct Enables = {
  xlen : range(32, 64), sew : range(8, 64),
  m : bool, a : bool, f : bool, d : bool, c : bool, b : bool, v : bool,
  s : bool, u : bool, h : bool,
  zca : bool, zcb : bool, zcd : bool, zcf : bool, zcmop : bool,
  zba : bool, zbb : bool, zbc : bool, zbs : bool,
  zbkb : bool, zbkc : bool, zbkx : bool,
  zkne : bool, zknd : bool, zknh : bool, zksed : bool, zksh : bool,
  zicond : bool, zicsr : bool, zifencei : bool, zimop : bool,
  zfa : bool, zfh : bool, zfhmin : bool, zfbfmin : bool,
  zicbom : bool, zicbop : bool, zicboz : bool,
  zicfilp : bool, zicfiss : bool, zmmul : bool,
  zalrsc : bool, svinval : bool, zve32x : bool, zvfh : bool,
  zfinx : bool, zdinx : bool, zhinx : bool, zhinxmin : bool,
  vm : bool, other : bool
}

struct Decoded = {
  tag : Tag, category : Category, status : DecodeStatus,
  imm : bits(64),
  rs1 : range(0, 31), rs2 : range(0, 31), rd : range(0, 31),
  mem_size : bits(8), is_compressed : bool
}

struct IntAluRrOperands = { src_val_0 : bits(64), src_val_1 : bits(64), word : bits(32) }
struct IntAluRrResult = { result_0 : bits(64) }
union IntAluRrOutcome = { OkIntAluRr : IntAluRrResult, ErrIntAluRr : Fault }

struct IntAluRiOperands = { src_val_0 : bits(64), imm : bits(64), word : bits(32) }
struct IntAluRiResult = { result_0 : bits(64) }
union IntAluRiOutcome = { OkIntAluRi : IntAluRiResult, ErrIntAluRi : Fault }

/* imm convention (pyisa snapshot): lui/auipc carry the raw imm20 field,
   c.lui carries imm already shifted left 12, c.li the sign-extended imm6. */
struct LuiAuipcOperands = { pc_val : bits(64), imm : bits(64), word : bits(32) }
struct LuiAuipcResult = { result_0 : bits(64) }
union LuiAuipcOutcome = { OkLuiAuipc : LuiAuipcResult, ErrLuiAuipc : Fault }

struct IntAluCmMvOperands = { src_val_0 : bits(64), src_val_1 : bits(64), word : bits(32) }
struct IntAluCmMvResult = { result_0 : bits(64) }
union IntAluCmMvOutcome = { OkIntAluCmMv : IntAluCmMvResult, ErrIntAluCmMv : Fault }

struct BranchOperands = { src_val_0 : bits(64), src_val_1 : bits(64), pc_val : bits(64), npc_val : bits(64), imm : bits(64), zca_enabled : bool, word : bits(32) }
struct BranchResult = { new_npc : bits(64), branch_taken : bool }
union BranchOutcome = { OkBranch : BranchResult, ErrBranch : Fault }

struct JumpJalOperands = { pc_val : bits(64), npc_val : bits(64), imm : bits(64), zca_enabled : bool, word : bits(32) }
struct JumpJalResult = { result_0 : bits(64), new_npc : bits(64) }
union JumpJalOutcome = { OkJumpJal : JumpJalResult, ErrJumpJal : Fault }

struct JumpJalrOperands = { src_val_0 : bits(64), npc_val : bits(64), imm : bits(64), jvt : bits(64), zca_enabled : bool, word : bits(32) }
struct JumpJalrResult = { result_0 : bits(64), new_npc : bits(64) }
union JumpJalrOutcome = { OkJumpJalr : JumpJalrResult, ErrJumpJalr : Fault }

struct JumpCjOperands = { pc_val : bits(64), imm : bits(64), jvt : bits(64), zca_enabled : bool, word : bits(32) }
struct JumpCjResult = { new_npc : bits(64) }
union JumpCjOutcome = { OkJumpCj : JumpCjResult, ErrJumpCj : Fault }

struct JumpCjrOperands = { src_val_0 : bits(64), zca_enabled : bool, word : bits(32) }
struct JumpCjrResult = { new_npc : bits(64) }
union JumpCjrOutcome = { OkJumpCjr : JumpCjrResult, ErrJumpCjr : Fault }

/* jump_to() alignment fault as data (ext_control_check_pc / Zicfilp is
   config-off in the Nova config and out of this slice). */
function jump_fault(target : bits(64), zca_enabled : bool) -> bool =
  bit_to_bool(target[1]) & not(zca_enabled)

function phased_div64(a : bits(64), b : bits(64), is_unsigned : bool) -> bits(64) = {
  let rs1_int = if is_unsigned then unsigned(a) else signed(a);
  let rs2_int = if is_unsigned then unsigned(b) else signed(b);
  let quotient = if rs2_int == 0 then -1 else quot_round_zero(rs1_int, rs2_int);
  let quotient = if not(is_unsigned) & quotient >= 2 ^ 63 then negate(2 ^ 63) else quotient;
  to_bits_truncate(64, quotient)
}

function phased_rem64(a : bits(64), b : bits(64), is_unsigned : bool) -> bits(64) = {
  let rs1_int = if is_unsigned then unsigned(a) else signed(a);
  let rs2_int = if is_unsigned then unsigned(b) else signed(b);
  let remainder = if rs2_int == 0 then rs1_int else rem_round_zero(rs1_int, rs2_int);
  to_bits_truncate(64, remainder)
}

function phased_div32(a : bits(64), b : bits(64), is_unsigned : bool) -> bits(64) = {
  let rs1_int = if is_unsigned then unsigned(a[31..0]) else signed(a[31..0]);
  let rs2_int = if is_unsigned then unsigned(b[31..0]) else signed(b[31..0]);
  let quotient = if rs2_int == 0 then -1 else quot_round_zero(rs1_int, rs2_int);
  let quotient = if not(is_unsigned) & quotient >= 2 ^ 31 then negate(2 ^ 31) else quotient;
  sign_extend(to_bits_truncate(32, quotient))
}

function phased_rem32(a : bits(64), b : bits(64), is_unsigned : bool) -> bits(64) = {
  let rs1_int = if is_unsigned then unsigned(a[31..0]) else signed(a[31..0]);
  let rs2_int = if is_unsigned then unsigned(b[31..0]) else signed(b[31..0]);
  let remainder = if rs2_int == 0 then rs1_int else rem_round_zero(rs1_int, rs2_int);
  sign_extend(to_bits_truncate(32, remainder))
}

/* aes32 and sm4: bs is word[31..30] (encdec field), as in pyisa compute. */
function phased_aes32(word : bits(32), a : bits(64), b : bits(64),
                      fwd : bool, mix : bool) -> bits(64) = {
  let shamt : bits(5) = word[31..30] @ 0b000;
  let si : bits(8) = (b[31..0] >> shamt)[7..0];
  let so : bits(8) = if fwd then aes_sbox_fwd(si) else aes_sbox_inv(si);
  let mixed : bits(32) =
    if mix then (if fwd then aes_mixcolumn_byte_fwd(so)
                 else aes_mixcolumn_byte_inv(so))
    else zero_extend(so);
  zero_extend(a[31..0] ^ (mixed <<< shamt))
}

function phased_sm4(word : bits(32), a : bits(64), b : bits(64),
                    ks : bool) -> bits(64) = {
  let shamt : bits(5) = word[31..30] @ 0b000;
  let sb_in : bits(8) = (b[31..0] >> shamt)[7..0];
  let x : bits(32) = 0x000000 @ sm4_sbox(sb_in);
  let y : bits(32) =
    if ks then x ^ ((x & 0x00000007) << 29) ^ ((x & 0x000000FE) << 7) ^
               ((x & 0x00000001) << 23) ^ ((x & 0x000000F8) << 13)
    else x ^ (x << 8) ^ (x << 2) ^ (x << 18) ^
             ((x & 0x0000003F) << 26) ^ ((x & 0x000000C0) << 10);
  sign_extend((y <<< shamt) ^ a[31..0])
}

function phased_xperm8(a : bits(64), b : bits(64)) -> bits(64) = {
  var result : bits(64) = zeros();
  foreach (i from 0 to 56 by 8) {
    let index = unsigned(b[i + 7 .. i]);
    if 8 * index < 64 then
      result = result | (zero_extend(a[8 * index + 7 .. 8 * index]) << i);
  };
  result
}

function phased_xperm4(a : bits(64), b : bits(64)) -> bits(64) = {
  var result : bits(64) = zeros();
  foreach (i from 0 to 60 by 4) {
    let index = unsigned(b[i + 3 .. i]);
    if 4 * index < 64 then
      result = result | (zero_extend(a[4 * index + 3 .. 4 * index]) << i);
  };
  result
}

function phased_zip(a : bits(64)) -> bits(64) = {
  var result : bits(32) = zeros();
  foreach (i from 0 to 15) {
    result = result | (zero_extend(a[i]) << (2 * i));
    result = result | (zero_extend(a[i + 16]) << (2 * i + 1));
  };
  zero_extend(result)
}

function phased_unzip(a : bits(64)) -> bits(64) = {
  var result : bits(32) = zeros();
  foreach (i from 0 to 15) {
    result = result | (zero_extend(a[2 * i]) << i);
    result = result | (zero_extend(a[2 * i + 1]) << (i + 16));
  };
  zero_extend(result)
}

function phased_orcb(a : bits(64)) -> bits(64) = {
  var result : bits(64) = zeros();
  foreach (i from 0 to 56 by 8) {
    if a[i + 7 .. i] != zeros() then
      result = result | (zero_extend(0xFF : bits(8)) << i);
  };
  result
}

function phased_sha512r(a : bits(64), b : bits(64), tag : Tag) -> bits(64) = {
  let x : bits(32) = a[31..0];
  let y : bits(32) = b[31..0];
  let r : bits(32) = match tag {
    TagSha512sig0h => (x >> 1) ^ (x >> 7) ^ (x >> 8) ^ (y << 31) ^ (y << 24),
    TagSha512sig0l => (x >> 1) ^ (x >> 7) ^ (x >> 8) ^ (y << 31) ^ (y << 25) ^ (y << 24),
    TagSha512sig1h => (x << 3) ^ (x >> 6) ^ (x >> 19) ^ (y >> 29) ^ (y << 13),
    TagSha512sig1l => (x << 3) ^ (x >> 6) ^ (x >> 19) ^ (y >> 29) ^ (y << 26) ^ (y << 13),
    TagSha512sum0r => (x << 25) ^ (x << 30) ^ (x >> 28) ^ (y >> 7) ^ (y >> 2) ^ (y << 4),
    TagSha512sum1r => (x << 23) ^ (x >> 14) ^ (x >> 18) ^ (y >> 9) ^ (y << 18) ^ (y << 14),
    _ => zeros()
  };
  zero_extend(r)
}


$[nova {"category" = "INT_ALU_RR", "classes" = 98}]
function compute_int_alu_rr(tag : Tag, ops : IntAluRrOperands) -> IntAluRrOutcome = {
  let a = ops.src_val_0;
  let b = ops.src_val_1;
  let word = ops.word;
  match tag {
    TagAdd => OkIntAluRr(struct { result_0 = a + b }),
    TagAddUw => OkIntAluRr(struct { result_0 = zero_extend(a[31..0]) + b }),
    TagAddw => OkIntAluRr(struct { result_0 = sign_extend((a + b)[31..0]) }),
    TagAes32dsi => OkIntAluRr(struct { result_0 = phased_aes32(word, a, b, false, false) }),
    TagAes32dsmi => OkIntAluRr(struct { result_0 = phased_aes32(word, a, b, false, true) }),
    TagAes32esi => OkIntAluRr(struct { result_0 = phased_aes32(word, a, b, true, false) }),
    TagAes32esmi => OkIntAluRr(struct { result_0 = phased_aes32(word, a, b, true, true) }),
    TagAes64ds => OkIntAluRr(struct { result_0 = aes_apply_inv_sbox_to_each_byte(aes_rv64_shiftrows_inv(b, a)) }),
    TagAes64dsm => OkIntAluRr(struct { result_0 = { let sb = aes_apply_inv_sbox_to_each_byte(aes_rv64_shiftrows_inv(b, a)); aes_mixcolumn_inv(sb[63..32]) @ aes_mixcolumn_inv(sb[31..0]) } }),
    TagAes64es => OkIntAluRr(struct { result_0 = aes_apply_fwd_sbox_to_each_byte(aes_rv64_shiftrows_fwd(b, a)) }),
    TagAes64esm => OkIntAluRr(struct { result_0 = { let sb = aes_apply_fwd_sbox_to_each_byte(aes_rv64_shiftrows_fwd(b, a)); aes_mixcolumn_fwd(sb[63..32]) @ aes_mixcolumn_fwd(sb[31..0]) } }),
    TagAes64ks2 => OkIntAluRr(struct { result_0 = { let w0 : bits(32) = a[63..32] ^ b[31..0]; let w1 : bits(32) = a[63..32] ^ b[31..0] ^ b[63..32]; w1 @ w0 } }),
    TagAnd => OkIntAluRr(struct { result_0 = a & b }),
    TagAndn => OkIntAluRr(struct { result_0 = a & ~(b) }),
    TagBclr => OkIntAluRr(struct { result_0 = a & ~(zero_extend(0b1) << b[5..0]) }),
    TagBext => OkIntAluRr(struct { result_0 = zero_extend(bool_to_bit((a & (zero_extend(0b1) << b[5..0])) != zeros())) }),
    TagBinv => OkIntAluRr(struct { result_0 = a ^ (zero_extend(0b1) << b[5..0]) }),
    TagBrev8 => OkIntAluRr(struct { result_0 = brev8(a) }),
    TagBset => OkIntAluRr(struct { result_0 = a | (zero_extend(0b1) << b[5..0]) }),
    TagCAdd => OkIntAluRr(struct { result_0 = a + b }),
    TagCAddw => OkIntAluRr(struct { result_0 = sign_extend((a + b)[31..0]) }),
    TagCAnd => OkIntAluRr(struct { result_0 = a & b }),
    TagCMul => OkIntAluRr(struct { result_0 = to_bits_truncate(64, signed(a) * signed(b)) }),
    TagCNot => OkIntAluRr(struct { result_0 = ~(a) }),
    TagCOr => OkIntAluRr(struct { result_0 = a | b }),
    TagCSextB => OkIntAluRr(struct { result_0 = sign_extend(a[7..0]) }),
    TagCSextH => OkIntAluRr(struct { result_0 = sign_extend(a[15..0]) }),
    TagCSub => OkIntAluRr(struct { result_0 = a - b }),
    TagCSubw => OkIntAluRr(struct { result_0 = sign_extend((a - b)[31..0]) }),
    TagCXor => OkIntAluRr(struct { result_0 = a ^ b }),
    TagCZextB => OkIntAluRr(struct { result_0 = zero_extend(a[7..0]) }),
    TagCZextH => OkIntAluRr(struct { result_0 = zero_extend(a[15..0]) }),
    TagCZextW => OkIntAluRr(struct { result_0 = zero_extend(a[31..0]) }),
    TagClmul => OkIntAluRr(struct { result_0 = carryless_mul(a, b)[63..0] }),
    TagClmulh => OkIntAluRr(struct { result_0 = carryless_mul(a, b)[127..64] }),
    TagClmulr => OkIntAluRr(struct { result_0 = carryless_mulr(a, b) }),
    TagClz => OkIntAluRr(struct { result_0 = to_bits(64, count_leading_zeros(a)) }),
    TagCpop => OkIntAluRr(struct { result_0 = to_bits(64, count_ones(a)) }),
    TagCtz => OkIntAluRr(struct { result_0 = to_bits(64, count_trailing_zeros(a)) }),
    TagCzeroEqz => OkIntAluRr(struct { result_0 = if b == zeros() then zeros() else a }),
    TagCzeroNez => OkIntAluRr(struct { result_0 = if b != zeros() then zeros() else a }),
    TagDiv => OkIntAluRr(struct { result_0 = phased_div64(a, b, false) }),
    TagDivu => OkIntAluRr(struct { result_0 = phased_div64(a, b, true) }),
    TagDivuw => OkIntAluRr(struct { result_0 = phased_div32(a, b, true) }),
    TagDivw => OkIntAluRr(struct { result_0 = phased_div32(a, b, false) }),
    TagMax => OkIntAluRr(struct { result_0 = if a >_s b then a else b }),
    TagMaxu => OkIntAluRr(struct { result_0 = if a >_u b then a else b }),
    TagMin => OkIntAluRr(struct { result_0 = if a <_s b then a else b }),
    TagMinu => OkIntAluRr(struct { result_0 = if a <_u b then a else b }),
    TagMul => OkIntAluRr(struct { result_0 = to_bits_truncate(64, signed(a) * signed(b)) }),
    TagMulh => OkIntAluRr(struct { result_0 = to_bits_truncate(128, signed(a) * signed(b))[127..64] }),
    TagMulhsu => OkIntAluRr(struct { result_0 = to_bits_truncate(128, signed(a) * unsigned(b))[127..64] }),
    TagMulhu => OkIntAluRr(struct { result_0 = to_bits_truncate(128, unsigned(a) * unsigned(b))[127..64] }),
    TagMulw => OkIntAluRr(struct { result_0 = sign_extend(to_bits_truncate(32, signed(a[31..0]) * signed(b[31..0]))) }),
    TagOr => OkIntAluRr(struct { result_0 = a | b }),
    TagOrn => OkIntAluRr(struct { result_0 = a | ~(b) }),
    TagPack => OkIntAluRr(struct { result_0 = b[31..0] @ a[31..0] }),
    TagPackh => OkIntAluRr(struct { result_0 = zero_extend(b[7..0] @ a[7..0]) }),
    TagPackw => OkIntAluRr(struct { result_0 = sign_extend(b[15..0] @ a[15..0]) }),
    TagRem => OkIntAluRr(struct { result_0 = phased_rem64(a, b, false) }),
    TagRemu => OkIntAluRr(struct { result_0 = phased_rem64(a, b, true) }),
    TagRemuw => OkIntAluRr(struct { result_0 = phased_rem32(a, b, true) }),
    TagRemw => OkIntAluRr(struct { result_0 = phased_rem32(a, b, false) }),
    TagRev8 => OkIntAluRr(struct { result_0 = rev8(a) }),
    TagRol => OkIntAluRr(struct { result_0 = a <<< b[5..0] }),
    TagRolw => OkIntAluRr(struct { result_0 = sign_extend(a[31..0] <<< b[4..0]) }),
    TagRor => OkIntAluRr(struct { result_0 = a >>> b[5..0] }),
    TagRorw => OkIntAluRr(struct { result_0 = sign_extend(a[31..0] >>> b[4..0]) }),
    TagSextB => OkIntAluRr(struct { result_0 = sign_extend(a[7..0]) }),
    TagSextH => OkIntAluRr(struct { result_0 = sign_extend(a[15..0]) }),
    TagSh1add => OkIntAluRr(struct { result_0 = (a << 1) + b }),
    TagSh1addUw => OkIntAluRr(struct { result_0 = (zero_extend(a[31..0]) << 1) + b }),
    TagSh2add => OkIntAluRr(struct { result_0 = (a << 2) + b }),
    TagSh2addUw => OkIntAluRr(struct { result_0 = (zero_extend(a[31..0]) << 2) + b }),
    TagSh3add => OkIntAluRr(struct { result_0 = (a << 3) + b }),
    TagSh3addUw => OkIntAluRr(struct { result_0 = (zero_extend(a[31..0]) << 3) + b }),
    TagSha512sig0h => OkIntAluRr(struct { result_0 = phased_sha512r(a, b, tag) }),
    TagSha512sig0l => OkIntAluRr(struct { result_0 = phased_sha512r(a, b, tag) }),
    TagSha512sig1h => OkIntAluRr(struct { result_0 = phased_sha512r(a, b, tag) }),
    TagSha512sig1l => OkIntAluRr(struct { result_0 = phased_sha512r(a, b, tag) }),
    TagSha512sum0r => OkIntAluRr(struct { result_0 = phased_sha512r(a, b, tag) }),
    TagSha512sum1r => OkIntAluRr(struct { result_0 = phased_sha512r(a, b, tag) }),
    TagSll => OkIntAluRr(struct { result_0 = a << b[5..0] }),
    TagSllw => OkIntAluRr(struct { result_0 = sign_extend((a << b[4..0])[31..0]) }),
    TagSlt => OkIntAluRr(struct { result_0 = zero_extend(bool_to_bit(a <_s b)) }),
    TagSltu => OkIntAluRr(struct { result_0 = zero_extend(bool_to_bit(a <_u b)) }),
    TagSm4ed => OkIntAluRr(struct { result_0 = phased_sm4(word, a, b, false) }),
    TagSm4ks => OkIntAluRr(struct { result_0 = phased_sm4(word, a, b, true) }),
    TagSra => OkIntAluRr(struct { result_0 = shift_bits_right_arith(a, b[5..0]) }),
    TagSraw => OkIntAluRr(struct { result_0 = sign_extend(shift_bits_right_arith(a[31..0], b[4..0])) }),
    TagSrl => OkIntAluRr(struct { result_0 = a >> b[5..0] }),
    TagSrlw => OkIntAluRr(struct { result_0 = sign_extend(a[31..0] >> b[4..0]) }),
    TagSub => OkIntAluRr(struct { result_0 = a - b }),
    TagSubw => OkIntAluRr(struct { result_0 = sign_extend((a - b)[31..0]) }),
    TagXnor => OkIntAluRr(struct { result_0 = ~(a ^ b) }),
    TagXor => OkIntAluRr(struct { result_0 = a ^ b }),
    TagXperm4 => OkIntAluRr(struct { result_0 = phased_xperm4(a, b) }),
    TagXperm8 => OkIntAluRr(struct { result_0 = phased_xperm8(a, b) }),
    _ => ErrIntAluRr(Uncovered(tag))
  }
}

$[nova {"category" = "INT_ALU_RI", "classes" = 47}]
function compute_int_alu_ri(tag : Tag, ops : IntAluRiOperands) -> IntAluRiOutcome = {
  let a = ops.src_val_0;
  let imm = ops.imm;
  /* Reserved encodings the Sail encdec rejects (imm=0 / rs1=x0) fault
     here, matching pyisa compute exceptions. */
  if (tag == TagCAddi16sp | tag == TagCAddi4spn) & imm == zeros()
  then ErrIntAluRi(IllegalInst())
  else if tag == TagCAddiw & ops.word[11..7] == zeros()
  then ErrIntAluRi(IllegalInst())
  else match tag {
    TagAddi => OkIntAluRi(struct { result_0 = a + imm }),
    TagAddiw => OkIntAluRi(struct { result_0 = sign_extend((a + imm)[31..0]) }),
    TagAes64im => OkIntAluRi(struct { result_0 = aes_mixcolumn_inv(a[63..32]) @ aes_mixcolumn_inv(a[31..0]) }),
    TagAes64ks1i => OkIntAluRi(struct { result_0 = { let subwords : bits(32) = aes_subword_fwd(a[63..32]); let r : bits(32) = if imm[3..0] == 0xA then subwords else (subwords >>> 8) ^ aes_decode_rcon(imm[3..0]); r @ r } }),
    TagAndi => OkIntAluRi(struct { result_0 = a & imm }),
    TagBclri => OkIntAluRi(struct { result_0 = a & ~(zero_extend(0b1) << imm[5..0]) }),
    TagBexti => OkIntAluRi(struct { result_0 = zero_extend(bool_to_bit((a & (zero_extend(0b1) << imm[5..0])) != zeros())) }),
    TagBinvi => OkIntAluRi(struct { result_0 = a ^ (zero_extend(0b1) << imm[5..0]) }),
    TagBseti => OkIntAluRi(struct { result_0 = a | (zero_extend(0b1) << imm[5..0]) }),
    TagCAddi => OkIntAluRi(struct { result_0 = a + imm }),
    TagCAddi16sp => OkIntAluRi(struct { result_0 = a + imm }),
    TagCAddi4spn => OkIntAluRi(struct { result_0 = a + imm }),
    TagCAddiw => OkIntAluRi(struct { result_0 = sign_extend((a + imm)[31..0]) }),
    TagCAndi => OkIntAluRi(struct { result_0 = a & imm }),
    TagCSlli => OkIntAluRi(struct { result_0 = a << imm[5..0] }),
    TagCSrai => OkIntAluRi(struct { result_0 = shift_bits_right_arith(a, imm[5..0]) }),
    TagCSrli => OkIntAluRi(struct { result_0 = a >> imm[5..0] }),
    TagClzw => OkIntAluRi(struct { result_0 = to_bits(64, count_leading_zeros(a[31..0])) }),
    TagCpopw => OkIntAluRi(struct { result_0 = to_bits(64, count_ones(a[31..0])) }),
    TagCtzw => OkIntAluRi(struct { result_0 = to_bits(64, count_trailing_zeros(a[31..0])) }),
    TagOrcB => OkIntAluRi(struct { result_0 = phased_orcb(a) }),
    TagOri => OkIntAluRi(struct { result_0 = a | imm }),
    TagOriHint => OkIntAluRi(struct { result_0 = a | imm }),
    TagRori => OkIntAluRi(struct { result_0 = a >>> imm[5..0] }),
    TagRoriw => OkIntAluRi(struct { result_0 = sign_extend(a[31..0] >>> imm[4..0]) }),
    TagSha256sig0 => OkIntAluRi(struct { result_0 = sign_extend((a[31..0] >>> 7) ^ (a[31..0] >>> 18) ^ (a[31..0] >> 3)) }),
    TagSha256sig1 => OkIntAluRi(struct { result_0 = sign_extend((a[31..0] >>> 17) ^ (a[31..0] >>> 19) ^ (a[31..0] >> 10)) }),
    TagSha256sum0 => OkIntAluRi(struct { result_0 = sign_extend((a[31..0] >>> 2) ^ (a[31..0] >>> 13) ^ (a[31..0] >>> 22)) }),
    TagSha256sum1 => OkIntAluRi(struct { result_0 = sign_extend((a[31..0] >>> 6) ^ (a[31..0] >>> 11) ^ (a[31..0] >>> 25)) }),
    TagSha512sig0 => OkIntAluRi(struct { result_0 = (a >>> 1) ^ (a >>> 8) ^ (a >> 7) }),
    TagSha512sig1 => OkIntAluRi(struct { result_0 = (a >>> 19) ^ (a >>> 61) ^ (a >> 6) }),
    TagSha512sum0 => OkIntAluRi(struct { result_0 = (a >>> 28) ^ (a >>> 34) ^ (a >>> 39) }),
    TagSha512sum1 => OkIntAluRi(struct { result_0 = (a >>> 14) ^ (a >>> 18) ^ (a >>> 41) }),
    TagSlli => OkIntAluRi(struct { result_0 = a << imm[5..0] }),
    TagSlliUw => OkIntAluRi(struct { result_0 = zero_extend(a[31..0]) << imm[5..0] }),
    TagSlliw => OkIntAluRi(struct { result_0 = sign_extend((a << imm[4..0])[31..0]) }),
    TagSlti => OkIntAluRi(struct { result_0 = zero_extend(bool_to_bit(a <_s imm)) }),
    TagSltiu => OkIntAluRi(struct { result_0 = zero_extend(bool_to_bit(a <_u imm)) }),
    TagSm3p0 => OkIntAluRi(struct { result_0 = sign_extend(a[31..0] ^ (a[31..0] <<< 9) ^ (a[31..0] <<< 17)) }),
    TagSm3p1 => OkIntAluRi(struct { result_0 = sign_extend(a[31..0] ^ (a[31..0] <<< 15) ^ (a[31..0] <<< 23)) }),
    TagSrai => OkIntAluRi(struct { result_0 = shift_bits_right_arith(a, imm[5..0]) }),
    TagSraiw => OkIntAluRi(struct { result_0 = sign_extend(shift_bits_right_arith(a[31..0], imm[4..0])) }),
    TagSrli => OkIntAluRi(struct { result_0 = a >> imm[5..0] }),
    TagSrliw => OkIntAluRi(struct { result_0 = sign_extend(a[31..0] >> imm[4..0]) }),
    TagUnzip => OkIntAluRi(struct { result_0 = phased_unzip(a) }),
    TagXori => OkIntAluRi(struct { result_0 = a ^ imm }),
    TagZip => OkIntAluRi(struct { result_0 = phased_zip(a) }),
    _ => ErrIntAluRi(Uncovered(tag))
  }
}

$[nova {"category" = "LUI_AUIPC", "classes" = 4}]
function compute_lui_auipc(tag : Tag, ops : LuiAuipcOperands) -> LuiAuipcOutcome =
  match tag {
    TagAuipc => OkLuiAuipc(struct { result_0 = ops.pc_val + sign_extend(ops.imm[19..0] @ 0x000) }),
    TagCLi => OkLuiAuipc(struct { result_0 = ops.imm }),
    TagCLui => if ops.imm == zeros() then ErrLuiAuipc(IllegalInst())
               else OkLuiAuipc(struct { result_0 = ops.imm }),
    TagLui => OkLuiAuipc(struct { result_0 = sign_extend(ops.imm[19..0] @ 0x000) }),
    _ => ErrLuiAuipc(Uncovered(tag))
  }

$[nova {"category" = "INT_ALU_CM_MV", "classes" = 1}]
function compute_int_alu_cm_mv(tag : Tag, ops : IntAluCmMvOperands) -> IntAluCmMvOutcome =
  match tag {
    /* C.MV execute is ExecuteAs(RTYPE(rs2, zreg, rd, ADD)). */
    TagCMv => OkIntAluCmMv(struct { result_0 = ops.src_val_0 }),
    _ => ErrIntAluCmMv(Uncovered(tag))
  }

$[nova {"category" = "BRANCH", "classes" = 8}]
function compute_branch(tag : Tag, ops : BranchOperands) -> BranchOutcome = {
  let taken : bool = match tag {
    TagBeq => ops.src_val_0 == ops.src_val_1,
    TagBge => ops.src_val_0 >=_s ops.src_val_1,
    TagBgeu => ops.src_val_0 >=_u ops.src_val_1,
    TagBlt => ops.src_val_0 <_s ops.src_val_1,
    TagBltu => ops.src_val_0 <_u ops.src_val_1,
    TagBne => ops.src_val_0 != ops.src_val_1,
    TagCBeqz => ops.src_val_0 == zeros(),
    TagCBnez => ops.src_val_0 != zeros(),
    _ => false
  };
  let admitted : bool = match tag {
    TagBeq => true, TagBge => true, TagBgeu => true, TagBlt => true,
    TagBltu => true, TagBne => true, TagCBeqz => true, TagCBnez => true,
    _ => false
  };
  let target = ops.pc_val + ops.imm;
  if not(admitted) then ErrBranch(Uncovered(tag))
  else if taken & jump_fault(target, ops.zca_enabled)
  then ErrBranch(IllegalInst())
  else OkBranch(struct { new_npc = if taken then target else ops.npc_val,
                          branch_taken = taken })
}

$[nova {"category" = "JUMP_JAL", "classes" = 2}]
function compute_jump_jal(tag : Tag, ops : JumpJalOperands) -> JumpJalOutcome = {
  let target = ops.pc_val + ops.imm;
  match tag {
    TagCJal => if jump_fault(target, ops.zca_enabled)
               then ErrJumpJal(IllegalInst())
               else OkJumpJal(struct { result_0 = ops.npc_val, new_npc = target }),
    TagJal => if jump_fault(target, ops.zca_enabled)
              then ErrJumpJal(IllegalInst())
              else OkJumpJal(struct { result_0 = ops.npc_val, new_npc = target }),
    _ => ErrJumpJal(Uncovered(tag))
  }
}

$[nova {"category" = "JUMP_JALR", "classes" = 3}]
function compute_jump_jalr(tag : Tag, ops : JumpJalrOperands) -> JumpJalrOutcome = {
  /* jalr_seq.sail: target = (X(rs1) + sign_extend(imm)) with bit 0 cleared.
     cm.jalt (Zcmt) has no Sail execute/encdec clause: Uncovered. */
  let raw = ops.src_val_0 + ops.imm;
  let target = [raw with 0 = 0b0];
  match tag {
    TagCJalr => if jump_fault(target, ops.zca_enabled)
                then ErrJumpJalr(IllegalInst())
                else OkJumpJalr(struct { result_0 = ops.npc_val, new_npc = target }),
    TagCmJalt => ErrJumpJalr(Uncovered(tag)),
    TagJalr => if jump_fault(target, ops.zca_enabled)
               then ErrJumpJalr(IllegalInst())
               else OkJumpJalr(struct { result_0 = ops.npc_val, new_npc = target }),
    _ => ErrJumpJalr(Uncovered(tag))
  }
}

$[nova {"category" = "JUMP_CJ", "classes" = 2}]
function compute_jump_cj(tag : Tag, ops : JumpCjOperands) -> JumpCjOutcome = {
  let target = ops.pc_val + ops.imm;
  match tag {
    /* C.J execute is ExecuteAs(JAL(imm, zreg)); cm.jt (Zcmt) Uncovered. */
    TagCJ => if jump_fault(target, ops.zca_enabled)
             then ErrJumpCj(IllegalInst())
             else OkJumpCj(struct { new_npc = target }),
    TagCmJt => ErrJumpCj(Uncovered(tag)),
    _ => ErrJumpCj(Uncovered(tag))
  }
}

$[nova {"category" = "JUMP_CJR", "classes" = 1}]
function compute_jump_cjr(tag : Tag, ops : JumpCjrOperands) -> JumpCjrOutcome = {
  let raw = ops.src_val_0;
  let target = [raw with 0 = 0b0];
  match tag {
    /* C.JR execute is ExecuteAs(JALR(0, rs1, zreg)); rs1=x0 is reserved. */
    TagCJr => if ops.word[11..7] == zeros() then ErrJumpCjr(IllegalInst())
              else if jump_fault(target, ops.zca_enabled)
              then ErrJumpCjr(IllegalInst())
              else OkJumpCjr(struct { new_npc = target }),
    _ => ErrJumpCjr(Uncovered(tag))
  }
}
