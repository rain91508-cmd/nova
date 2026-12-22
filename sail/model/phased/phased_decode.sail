/* decode_snapshot: reuse the model's encdec / encdec_compressed
   mappings backwards, then map admitted constructors to the snapshot
   shape. No encoding pattern is duplicated here: legality, extension
   guards and field extraction are exactly Sail's encdec clauses.
   The sail-rust backend lowers currentlyEnabled/hartSupports queries
   and xlen reads inside the sliced encdec to the Enables snapshot
   (primitive-cut substitution, threading `enables` through sliced
   functions), so the generated Rust is a pure function of
   (word, rv_type, enable_zcd, enables). `enables` is authoritative;
   rv_type/enable_zcd are carried for the API shape and the Rust seam
   constructs enables from them (xlen from rv_type, zcd/zcf from
   enable_zcd, the rest from the Nova config). Sail has no Zcmp/Zcmt:
   with enable_zcd=false the compressed FP-double space decodes as
   illegal/non-admitted here, where pyisa decodes cm.* forms; cm.jt /
   cm.jalt are therefore Uncovered in compute and never Admitted here.
   Non-admitted legal instructions and illegal encodings are explicit
   DecodeStatus outcomes, never a guessed tag. */

function regidx_num(Regidx(i) : regidx) -> range(0, 31) = unsigned(i)
function cregidx_num(Cregidx(i) : cregidx) -> range(0, 31) = 8 + unsigned(i)
function fregidx_num(Fregidx(i) : fregidx) -> range(0, 31) = unsigned(i)
function cfregidx_num(c : cfregidx) -> range(0, 31) =
  fregidx_num(cfregidx_to_fregidx(c))

function mk_decoded(tag : Tag, category : Category, imm : bits(64),
                    rs1 : range(0, 31), rs2 : range(0, 31),
                    rd : range(0, 31), is_compressed : bool) -> Decoded =
  struct { tag = tag, category = category, status = DecodeAdmitted,
           imm = imm, rs1 = rs1, rs2 = rs2, rd = rd,
           mem_size = zeros(), is_compressed = is_compressed,
           aq = false, rl = false, tso = false }

function mk_mem(tag : Tag, category : Category, imm : bits(64),
                rs1 : range(0, 31), rs2 : range(0, 31),
                rd : range(0, 31), mem_size : bits(8),
                is_compressed : bool) -> Decoded =
  struct { tag = tag, category = category, status = DecodeAdmitted,
           imm = imm, rs1 = rs1, rs2 = rs2, rd = rd,
           mem_size = mem_size, is_compressed = is_compressed,
           aq = false, rl = false, tso = false }

function mk_mem_aqrl(tag : Tag, category : Category,
                     rs1 : range(0, 31), rs2 : range(0, 31),
                     rd : range(0, 31), mem_size : bits(8),
                     aq : bool, rl : bool) -> Decoded =
  struct { tag = tag, category = category, status = DecodeAdmitted,
           imm = zeros(), rs1 = rs1, rs2 = rs2, rd = rd,
           mem_size = mem_size, is_compressed = false,
           aq = aq, rl = rl, tso = false }

function width_bits(w : int) -> bits(8) = match w {
  1 => 0x01, 2 => 0x02, 4 => 0x04, 8 => 0x08, _ => 0x00
}

function load_tag(w : int, unsigned_load : bool) -> Tag =
  match (w, unsigned_load) {
    (1, false) => TagLb, (1, true) => TagLbu,
    (2, false) => TagLh, (2, true) => TagLhu,
    (4, false) => TagLw, (4, true) => TagLwu,
    (8, false) => TagLd, _ => TagUnknown
  }

function store_tag(w : int) -> Tag = match w {
  1 => TagSb, 2 => TagSh, 4 => TagSw, 8 => TagSd, _ => TagUnknown
}

function fp_load_tag(w : int) -> Tag = match w {
  2 => TagFlh, 4 => TagFlw, 8 => TagFld, _ => TagUnknown
}

function fp_store_tag(w : int) -> Tag = match w {
  2 => TagFsh, 4 => TagFsw, 8 => TagFsd, _ => TagUnknown
}

function hlv_tag(w : int, op : hlvop, unsigned_load : bool) -> Tag =
  match (op, w, unsigned_load) {
    (HLV, 1, false) => TagHlvB, (HLV, 1, true) => TagHlvBu,
    (HLV, 2, false) => TagHlvH, (HLV, 2, true) => TagHlvHu,
    (HLV, 4, false) => TagHlvW, (HLV, 4, true) => TagHlvWu,
    (HLV, 8, false) => TagHlvD,
    (HLVX, 2, true) => TagHlvxHu, (HLVX, 4, true) => TagHlvxWu,
    _ => TagUnknown
  }

function hsv_tag(w : int) -> Tag = match w {
  1 => TagHsvB, 2 => TagHsvH, 4 => TagHsvW, 8 => TagHsvD,
  _ => TagUnknown
}

function amo_tag(op : amoop, w : int) -> Tag = match (op, w) {
  (AMOADD, 4) => TagAmoaddW, (AMOADD, 8) => TagAmoaddD,
  (AMOAND, 4) => TagAmoandW, (AMOAND, 8) => TagAmoandD,
  (AMOMAX, 4) => TagAmomaxW, (AMOMAX, 8) => TagAmomaxD,
  (AMOMAXU, 4) => TagAmomaxuW, (AMOMAXU, 8) => TagAmomaxuD,
  (AMOMIN, 4) => TagAmominW, (AMOMIN, 8) => TagAmominD,
  (AMOMINU, 4) => TagAmominuW, (AMOMINU, 8) => TagAmominuD,
  (AMOOR, 4) => TagAmoorW, (AMOOR, 8) => TagAmoorD,
  (AMOSWAP, 4) => TagAmoswapW, (AMOSWAP, 8) => TagAmoswapD,
  (AMOXOR, 4) => TagAmoxorW, (AMOXOR, 8) => TagAmoxorD,
  _ => TagUnknown
}

function non_admitted(is_compressed : bool) -> Decoded =
  struct { tag = TagUnknown, category = CatUnknown,
           status = DecodeNonAdmitted, imm = zeros(),
           rs1 = 0, rs2 = 0, rd = 0, mem_size = zeros(),
           is_compressed = is_compressed,
           aq = false, rl = false, tso = false }

function illegal_decoded(is_compressed : bool) -> Decoded =
  struct { tag = TagUnknown, category = CatUnknown,
           status = DecodeIllegal, imm = zeros(),
           rs1 = 0, rs2 = 0, rd = 0, mem_size = zeros(),
           is_compressed = is_compressed,
           aq = false, rl = false, tso = false }

function snapshot_compressed(half : bits(16)) -> Decoded =
  match encdec_compressed(half) {
    C_ADDI4SPN(rdc, nzimm) => mk_decoded(TagCAddi4spn, CatIntAluRi,
      zero_extend(nzimm @ 0b00), 2, 0, cregidx_num(rdc), true),
    C_ADDI(imm, rsd) => mk_decoded(TagCAddi, CatIntAluRi,
      sign_extend(imm), regidx_num(rsd), 0, regidx_num(rsd), true),
    C_JAL(imm) => mk_decoded(TagCJal, CatJumpJal,
      sign_extend(imm @ 0b0), 0, 0, 1, true),
    C_ADDIW(imm, rsd) => mk_decoded(TagCAddiw, CatIntAluRi,
      sign_extend(imm), regidx_num(rsd), 0, regidx_num(rsd), true),
    C_LI(imm, rd) => mk_decoded(TagCLi, CatLuiAuipc,
      sign_extend(imm), 0, 0, regidx_num(rd), true),
    C_ADDI16SP(imm) => mk_decoded(TagCAddi16sp, CatIntAluRi,
      sign_extend(imm @ 0x0), 2, 0, 2, true),
    C_LUI(imm, rd) => mk_decoded(TagCLui, CatLuiAuipc,
      sign_extend(imm @ 0x000), 0, 0, regidx_num(rd), true),
    C_SRLI(shamt, rsd) => mk_decoded(TagCSrli, CatIntAluRi,
      zero_extend(shamt), cregidx_num(rsd), 0, cregidx_num(rsd), true),
    C_SRAI(shamt, rsd) => mk_decoded(TagCSrai, CatIntAluRi,
      zero_extend(shamt), cregidx_num(rsd), 0, cregidx_num(rsd), true),
    C_ANDI(imm, rsd) => mk_decoded(TagCAndi, CatIntAluRi,
      sign_extend(imm), cregidx_num(rsd), 0, cregidx_num(rsd), true),
    C_SUB(rsd, rs2) => mk_decoded(TagCSub, CatIntAluRr,
      zeros(), cregidx_num(rsd), cregidx_num(rs2), cregidx_num(rsd), true),
    C_XOR(rsd, rs2) => mk_decoded(TagCXor, CatIntAluRr,
      zeros(), cregidx_num(rsd), cregidx_num(rs2), cregidx_num(rsd), true),
    C_OR(rsd, rs2) => mk_decoded(TagCOr, CatIntAluRr,
      zeros(), cregidx_num(rsd), cregidx_num(rs2), cregidx_num(rsd), true),
    C_AND(rsd, rs2) => mk_decoded(TagCAnd, CatIntAluRr,
      zeros(), cregidx_num(rsd), cregidx_num(rs2), cregidx_num(rsd), true),
    C_SUBW(rsd, rs2) => mk_decoded(TagCSubw, CatIntAluRr,
      zeros(), cregidx_num(rsd), cregidx_num(rs2), cregidx_num(rsd), true),
    C_ADDW(rsd, rs2) => mk_decoded(TagCAddw, CatIntAluRr,
      zeros(), cregidx_num(rsd), cregidx_num(rs2), cregidx_num(rsd), true),
    C_J(imm) => mk_decoded(TagCJ, CatJumpCj,
      sign_extend(imm @ 0b0), 0, 0, 0, true),
    C_BEQZ(imm, rs) => mk_decoded(TagCBeqz, CatBranch,
      sign_extend(imm @ 0b0), cregidx_num(rs), 0, 0, true),
    C_BNEZ(imm, rs) => mk_decoded(TagCBnez, CatBranch,
      sign_extend(imm @ 0b0), cregidx_num(rs), 0, 0, true),
    C_SLLI(shamt, rsd) => mk_decoded(TagCSlli, CatIntAluRi,
      zero_extend(shamt), regidx_num(rsd), 0, regidx_num(rsd), true),
    C_JR(rs1) => mk_decoded(TagCJr, CatJumpCjr,
      zeros(), regidx_num(rs1), 0, 0, true),
    C_JALR(rs1) => mk_decoded(TagCJalr, CatJumpJalr,
      zeros(), regidx_num(rs1), 0, 1, true),
    C_MV(rd, rs2) => mk_decoded(TagCMv, CatIntAluCmMv,
      zeros(), regidx_num(rs2), 0, regidx_num(rd), true),
    C_ADD(rsd, rs2) => mk_decoded(TagCAdd, CatIntAluRr,
      zeros(), regidx_num(rsd), regidx_num(rs2), regidx_num(rsd), true),
    C_ZEXT_B(rsdc) => mk_decoded(TagCZextB, CatIntAluRr,
      zeros(), cregidx_num(rsdc), 0, cregidx_num(rsdc), true),
    C_SEXT_B(rsdc) => mk_decoded(TagCSextB, CatIntAluRr,
      zeros(), cregidx_num(rsdc), 0, cregidx_num(rsdc), true),
    C_ZEXT_H(rsdc) => mk_decoded(TagCZextH, CatIntAluRr,
      zeros(), cregidx_num(rsdc), 0, cregidx_num(rsdc), true),
    C_SEXT_H(rsdc) => mk_decoded(TagCSextH, CatIntAluRr,
      zeros(), cregidx_num(rsdc), 0, cregidx_num(rsdc), true),
    C_ZEXT_W(rsdc) => mk_decoded(TagCZextW, CatIntAluRr,
      zeros(), cregidx_num(rsdc), 0, cregidx_num(rsdc), true),
    C_NOT(rsdc) => mk_decoded(TagCNot, CatIntAluRr,
      zeros(), cregidx_num(rsdc), 0, cregidx_num(rsdc), true),
    C_MUL(rsdc, rs2) => mk_decoded(TagCMul, CatIntAluRr,
      zeros(), cregidx_num(rsdc), cregidx_num(rs2), cregidx_num(rsdc), true),
    C_LW(uimm, rs1, rd) => mk_mem(TagCLw, CatLsuIntLoad,
      zero_extend(uimm @ 0b00), cregidx_num(rs1), 0, cregidx_num(rd), 0x04, true),
    C_LD(uimm, rs1, rd) => mk_mem(TagCLd, CatLsuIntLoad,
      zero_extend(uimm @ 0b000), cregidx_num(rs1), 0, cregidx_num(rd), 0x08, true),
    C_SW(uimm, rs1, rs2) => mk_mem(TagCSw, CatLsuIntStore,
      zero_extend(uimm @ 0b00), cregidx_num(rs1), cregidx_num(rs2), 0, 0x04, true),
    C_SD(uimm, rs1, rs2) => mk_mem(TagCSd, CatLsuIntStore,
      zero_extend(uimm @ 0b000), cregidx_num(rs1), cregidx_num(rs2), 0, 0x08, true),
    C_LWSP(uimm, rd) => mk_mem(TagCLwsp, CatLsuIntLoad,
      zero_extend(uimm @ 0b00), 2, 0, regidx_num(rd), 0x04, true),
    C_LDSP(uimm, rd) => mk_mem(TagCLdsp, CatLsuIntLoad,
      zero_extend(uimm @ 0b000), 2, 0, regidx_num(rd), 0x08, true),
    C_SWSP(uimm, rs2) => mk_mem(TagCSwsp, CatLsuIntStore,
      zero_extend(uimm @ 0b00), 2, regidx_num(rs2), 0, 0x04, true),
    C_SDSP(uimm, rs2) => mk_mem(TagCSdsp, CatLsuIntStore,
      zero_extend(uimm @ 0b000), 2, regidx_num(rs2), 0, 0x08, true),
    C_LBU(uimm, rd, rs1) => mk_mem(TagCLbu, CatLsuIntLoad,
      zero_extend(uimm), cregidx_num(rs1), 0, cregidx_num(rd), 0x01, true),
    C_LHU(uimm, rd, rs1) => mk_mem(TagCLhu, CatLsuIntLoad,
      zero_extend(uimm), cregidx_num(rs1), 0, cregidx_num(rd), 0x02, true),
    C_LH(uimm, rd, rs1) => mk_mem(TagCLh, CatLsuIntLoad,
      zero_extend(uimm), cregidx_num(rs1), 0, cregidx_num(rd), 0x02, true),
    C_SB(uimm, rs1, rs2) => mk_mem(TagCSb, CatLsuIntStore,
      zero_extend(uimm), cregidx_num(rs1), cregidx_num(rs2), 0, 0x01, true),
    C_SH(uimm, rs1, rs2) => mk_mem(TagCSh, CatLsuIntStore,
      zero_extend(uimm), cregidx_num(rs1), cregidx_num(rs2), 0, 0x02, true),
    C_FLD(uimm, rs1, rd) => mk_mem(TagCFld, CatLsuFloatLoad,
      zero_extend(uimm @ 0b000), cregidx_num(rs1), 0, cfregidx_num(rd), 0x08, true),
    C_FLDSP(uimm, rd) => mk_mem(TagCFldsp, CatLsuFloatLoad,
      zero_extend(uimm @ 0b000), 2, 0, fregidx_num(rd), 0x08, true),
    C_FSD(uimm, rs1, rs2) => mk_mem(TagCFsd, CatLsuFloatStore,
      zero_extend(uimm @ 0b000), cregidx_num(rs1), cfregidx_num(rs2), 0, 0x08, true),
    C_FSDSP(uimm, rs2) => mk_mem(TagCFsdsp, CatLsuFloatStore,
      zero_extend(uimm @ 0b000), 2, fregidx_num(rs2), 0, 0x08, true),
    C_FLW(uimm, rs1, rd) => mk_mem(TagCFlw, CatLsuFloatLoad,
      zero_extend(uimm @ 0b00), cregidx_num(rs1), 0, cfregidx_num(rd), 0x04, true),
    C_FLWSP(uimm, rd) => mk_mem(TagCFlwsp, CatLsuFloatLoad,
      zero_extend(uimm @ 0b00), 2, 0, fregidx_num(rd), 0x04, true),
    C_FSW(uimm, rs1, rs2) => mk_mem(TagCFsw, CatLsuFloatStore,
      zero_extend(uimm @ 0b00), cregidx_num(rs1), cfregidx_num(rs2), 0, 0x04, true),
    C_FSWSP(uimm, rs2) => mk_mem(TagCFswsp, CatLsuFloatStore,
      zero_extend(uimm @ 0b00), 2, fregidx_num(rs2), 0, 0x04, true),
    C_EBREAK() => mk_decoded(TagCEbreak, CatSystemPriv,
      zeros(), 0, 0, 0, true),
    C_ILLEGAL(_) => illegal_decoded(true),
    _ => non_admitted(true)
  }

function snapshot_word(word : bits(32)) -> Decoded =
  /* mnret (0x70200073) has no Sail encdec/execute clause; it is
     admitted at decode so compute can return Uncovered(TagMnret). */
  if word == 0x70200073
  then mk_decoded(TagMnret, CatSystemPriv, zeros(), 0, 0, 0, false)
  else match encdec(word) {
    UTYPE(imm, rd, op) => mk_decoded(
      match op { LUI => TagLui, AUIPC => TagAuipc },
      CatLuiAuipc, zero_extend(imm), 0, 0, regidx_num(rd), false),
    JAL(imm, rd) => mk_decoded(TagJal, CatJumpJal,
      sign_extend(imm), 0, 0, regidx_num(rd), false),
    JALR(imm, rs1, rd) => mk_decoded(TagJalr, CatJumpJalr,
      sign_extend(imm), regidx_num(rs1), 0, regidx_num(rd), false),
    BTYPE(imm, rs2, rs1, op) => mk_decoded(
      match op { BEQ => TagBeq, BNE => TagBne, BLT => TagBlt,
                 BGE => TagBge, BLTU => TagBltu, BGEU => TagBgeu },
      CatBranch, sign_extend(imm), regidx_num(rs1), regidx_num(rs2), 0, false),
    ITYPE(imm, rs1, rd, op) => mk_decoded(
      match op { ADDI => TagAddi, SLTI => TagSlti, SLTIU => TagSltiu,
                 XORI => TagXori,
                 ORI => if regidx_num(rd) == 0 then TagOriHint else TagOri,
                 ANDI => TagAndi },
      CatIntAluRi, sign_extend(imm), regidx_num(rs1), 0, regidx_num(rd), false),
    SHIFTIOP(shamt, rs1, rd, op) => mk_decoded(
      match op { SLLI => TagSlli, SRLI => TagSrli, SRAI => TagSrai },
      CatIntAluRi, zero_extend(shamt), regidx_num(rs1), 0, regidx_num(rd), false),
    RTYPE(rs2, rs1, rd, op) => mk_decoded(
      match op { ADD => TagAdd, SUB => TagSub, SLL => TagSll, SLT => TagSlt,
                 SLTU => TagSltu, XOR => TagXor, SRL => TagSrl, SRA => TagSra,
                 OR => TagOr, AND => TagAnd },
      CatIntAluRr, zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    ADDIW(imm, rs1, rd) => mk_decoded(TagAddiw, CatIntAluRi,
      sign_extend(imm), regidx_num(rs1), 0, regidx_num(rd), false),
    RTYPEW(rs2, rs1, rd, op) => mk_decoded(
      match op { ADDW => TagAddw, SUBW => TagSubw, SLLW => TagSllw,
                 SRLW => TagSrlw, SRAW => TagSraw },
      CatIntAluRr, zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    SHIFTIWOP(shamt, rs1, rd, op) => mk_decoded(
      match op { SLLIW => TagSlliw, SRLIW => TagSrliw, SRAIW => TagSraiw },
      CatIntAluRi, zero_extend(shamt), regidx_num(rs1), 0, regidx_num(rd), false),
    MUL(rs2, rs1, rd, mul_op) => mk_decoded(
      match (mul_op.result_part, mul_op.signed_rs1, mul_op.signed_rs2) {
        (Low, _, _) => TagMul,
        (High, Signed, Signed) => TagMulh,
        (High, Signed, Unsigned) => TagMulhsu,
        (High, Unsigned, Unsigned) => TagMulhu,
        _ => TagUnknown
      },
      CatIntAluRr, zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    DIV(rs2, rs1, rd, is_unsigned) => mk_decoded(
      if is_unsigned then TagDivu else TagDiv,
      CatIntAluRr, zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    REM(rs2, rs1, rd, is_unsigned) => mk_decoded(
      if is_unsigned then TagRemu else TagRem,
      CatIntAluRr, zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    MULW(rs2, rs1, rd) => mk_decoded(TagMulw, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    DIVW(rs2, rs1, rd, is_unsigned) => mk_decoded(
      if is_unsigned then TagDivuw else TagDivw,
      CatIntAluRr, zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    REMW(rs2, rs1, rd, is_unsigned) => mk_decoded(
      if is_unsigned then TagRemuw else TagRemw,
      CatIntAluRr, zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    SLLIUW(shamt, rs1, rd) => mk_decoded(TagSlliUw, CatIntAluRi,
      zero_extend(shamt), regidx_num(rs1), 0, regidx_num(rd), false),
    ZBA_RTYPEUW(rs2, rs1, rd, shamt) => mk_decoded(
      match shamt { 0b00 => TagAddUw, 0b01 => TagSh1addUw,
                    0b10 => TagSh2addUw, 0b11 => TagSh3addUw },
      CatIntAluRr, zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    ZBA_RTYPE(rs2, rs1, rd, shamt) => mk_decoded(
      match shamt { 0b01 => TagSh1add, 0b10 => TagSh2add,
                    0b11 => TagSh3add, _ => TagUnknown },
      CatIntAluRr, zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    RORIW(shamt, rs1, rd) => mk_decoded(TagRoriw, CatIntAluRi,
      zero_extend(shamt), regidx_num(rs1), 0, regidx_num(rd), false),
    RORI(shamt, rs1, rd) => mk_decoded(TagRori, CatIntAluRi,
      zero_extend(shamt), regidx_num(rs1), 0, regidx_num(rd), false),
    ZBB_RTYPEW(rs2, rs1, rd, op) => mk_decoded(
      match op { ROLW => TagRolw, RORW => TagRorw },
      CatIntAluRr, zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    ZBB_RTYPE(rs2, rs1, rd, op) => mk_decoded(
      match op { ANDN => TagAndn, ORN => TagOrn, XNOR => TagXnor,
                 MAX => TagMax, MAXU => TagMaxu, MIN => TagMin,
                 MINU => TagMinu, ROL => TagRol, ROR => TagRor },
      CatIntAluRr, zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    ZBB_EXTOP(rs1, rd, op) => match op {
      SEXTB => mk_decoded(TagSextB, CatIntAluRr, zeros(),
        regidx_num(rs1), 0, regidx_num(rd), false),
      SEXTH => mk_decoded(TagSextH, CatIntAluRr, zeros(),
        regidx_num(rs1), 0, regidx_num(rd), false),
      ZEXTH => non_admitted(false)
    },
    REV8(rs1, rd) => mk_decoded(TagRev8, CatIntAluRr,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    ORCB(rs1, rd) => mk_decoded(TagOrcB, CatIntAluRi,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    CPOP(rs1, rd) => mk_decoded(TagCpop, CatIntAluRr,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    CPOPW(rs1, rd) => mk_decoded(TagCpopw, CatIntAluRi,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    CLZ(rs1, rd) => mk_decoded(TagClz, CatIntAluRr,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    CLZW(rs1, rd) => mk_decoded(TagClzw, CatIntAluRi,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    CTZ(rs1, rd) => mk_decoded(TagCtz, CatIntAluRr,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    CTZW(rs1, rd) => mk_decoded(TagCtzw, CatIntAluRi,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    CLMUL(rs2, rs1, rd) => mk_decoded(TagClmul, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    CLMULH(rs2, rs1, rd) => mk_decoded(TagClmulh, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    CLMULR(rs2, rs1, rd) => mk_decoded(TagClmulr, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    ZBS_IOP(shamt, rs1, rd, op) => mk_decoded(
      match op { BCLRI => TagBclri, BEXTI => TagBexti,
                 BINVI => TagBinvi, BSETI => TagBseti },
      CatIntAluRi, zero_extend(shamt), regidx_num(rs1), 0, regidx_num(rd), false),
    ZBS_RTYPE(rs2, rs1, rd, op) => mk_decoded(
      match op { BCLR => TagBclr, BEXT => TagBext,
                 BINV => TagBinv, BSET => TagBset },
      CatIntAluRr, zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    ZBKB_RTYPE(rs2, rs1, rd, op) => mk_decoded(
      match op { PACK => TagPack, PACKH => TagPackh },
      CatIntAluRr, zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    ZBKB_PACKW(rs2, rs1, rd) => mk_decoded(TagPackw, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    ZIP(rs1, rd) => mk_decoded(TagZip, CatIntAluRi,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    UNZIP(rs1, rd) => mk_decoded(TagUnzip, CatIntAluRi,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    BREV8(rs1, rd) => mk_decoded(TagBrev8, CatIntAluRr,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    XPERM8(rs2, rs1, rd) => mk_decoded(TagXperm8, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    XPERM4(rs2, rs1, rd) => mk_decoded(TagXperm4, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    SHA256SIG0(rs1, rd) => mk_decoded(TagSha256sig0, CatIntAluRi,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    SHA256SIG1(rs1, rd) => mk_decoded(TagSha256sig1, CatIntAluRi,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    SHA256SUM0(rs1, rd) => mk_decoded(TagSha256sum0, CatIntAluRi,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    SHA256SUM1(rs1, rd) => mk_decoded(TagSha256sum1, CatIntAluRi,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    AES32ESMI(_, rs2, rs1, rd) => mk_decoded(TagAes32esmi, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    AES32ESI(_, rs2, rs1, rd) => mk_decoded(TagAes32esi, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    AES32DSMI(_, rs2, rs1, rd) => mk_decoded(TagAes32dsmi, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    AES32DSI(_, rs2, rs1, rd) => mk_decoded(TagAes32dsi, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    SHA512SIG0L(rs2, rs1, rd) => mk_decoded(TagSha512sig0l, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    SHA512SIG0H(rs2, rs1, rd) => mk_decoded(TagSha512sig0h, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    SHA512SIG1L(rs2, rs1, rd) => mk_decoded(TagSha512sig1l, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    SHA512SIG1H(rs2, rs1, rd) => mk_decoded(TagSha512sig1h, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    SHA512SUM0R(rs2, rs1, rd) => mk_decoded(TagSha512sum0r, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    SHA512SUM1R(rs2, rs1, rd) => mk_decoded(TagSha512sum1r, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    AES64KS1I(rnum, rs1, rd) => mk_decoded(TagAes64ks1i, CatIntAluRi,
      zero_extend(rnum), regidx_num(rs1), 0, regidx_num(rd), false),
    AES64KS2(rs2, rs1, rd) => mk_decoded(TagAes64ks2, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    AES64IM(rs1, rd) => mk_decoded(TagAes64im, CatIntAluRi,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    AES64ESM(rs2, rs1, rd) => mk_decoded(TagAes64esm, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    AES64ES(rs2, rs1, rd) => mk_decoded(TagAes64es, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    AES64DSM(rs2, rs1, rd) => mk_decoded(TagAes64dsm, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    AES64DS(rs2, rs1, rd) => mk_decoded(TagAes64ds, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    SHA512SIG0(rs1, rd) => mk_decoded(TagSha512sig0, CatIntAluRi,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    SHA512SIG1(rs1, rd) => mk_decoded(TagSha512sig1, CatIntAluRi,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    SHA512SUM0(rs1, rd) => mk_decoded(TagSha512sum0, CatIntAluRi,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    SHA512SUM1(rs1, rd) => mk_decoded(TagSha512sum1, CatIntAluRi,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    SM3P0(rs1, rd) => mk_decoded(TagSm3p0, CatIntAluRi,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    SM3P1(rs1, rd) => mk_decoded(TagSm3p1, CatIntAluRi,
      zero_extend(word[31..20]), regidx_num(rs1), 0, regidx_num(rd), false),
    SM4ED(_, rs2, rs1, rd) => mk_decoded(TagSm4ed, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    SM4KS(_, rs2, rs1, rd) => mk_decoded(TagSm4ks, CatIntAluRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    ZICOND_RTYPE(rs2, rs1, rd, op) => mk_decoded(
      match op { CZERO_EQZ => TagCzeroEqz, CZERO_NEZ => TagCzeroNez },
      CatIntAluRr, zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
    LOAD(imm, rs1, rd, is_unsigned, width) =>
      if load_tag(width, is_unsigned) == TagUnknown
      then non_admitted(false)
      else mk_mem(load_tag(width, is_unsigned), CatLsuIntLoad,
        sign_extend(imm), regidx_num(rs1), 0, regidx_num(rd),
        width_bits(width), false),
    STORE(imm, rs2, rs1, width) =>
      if store_tag(width) == TagUnknown then non_admitted(false)
      else mk_mem(store_tag(width), CatLsuIntStore,
        sign_extend(imm), regidx_num(rs1), regidx_num(rs2), 0,
        width_bits(width), false),
    LOAD_FP(imm, rs1, rd, width) =>
      if fp_load_tag(width) == TagUnknown then non_admitted(false)
      else mk_mem(fp_load_tag(width), CatLsuFloatLoad,
        sign_extend(imm), regidx_num(rs1), 0, fregidx_num(rd),
        width_bits(width), false),
    STORE_FP(imm, rs2, rs1, width) =>
      if fp_store_tag(width) == TagUnknown then non_admitted(false)
      else mk_mem(fp_store_tag(width), CatLsuFloatStore,
        sign_extend(imm), regidx_num(rs1), fregidx_num(rs2), 0,
        width_bits(width), false),
    HLVTYPE(width, op, is_unsigned, rs1, rd) =>
      if hlv_tag(width, op, is_unsigned) == TagUnknown
      then non_admitted(false)
      else mk_mem(hlv_tag(width, op, is_unsigned), CatLsuIntLoad,
        zeros(), regidx_num(rs1), 0, regidx_num(rd),
        width_bits(width), false),
    HSV(width, rs1, rs2) =>
      if hsv_tag(width) == TagUnknown then non_admitted(false)
      else mk_mem(hsv_tag(width), CatLsuIntStore,
        zeros(), regidx_num(rs1), regidx_num(rs2), 0,
        width_bits(width), false),
    AMO(op, aq, rl, rs2, rs1, width, rd) =>
      if amo_tag(op, width) == TagUnknown then non_admitted(false)
      else mk_mem_aqrl(amo_tag(op, width), CatLsuAtomic,
        regidx_num(rs1), regidx_num(rs2), regidx_num(rd),
        width_bits(width), aq, rl),
    LOADRES(aq, rl, rs1, width, rd) =>
      if width != 4 & width != 8 then non_admitted(false)
      else mk_mem_aqrl(if width == 4 then TagLrW else TagLrD,
        CatLsuLrSc, regidx_num(rs1), 0, regidx_num(rd),
        width_bits(width), aq, rl),
    STORECON(aq, rl, rs2, rs1, width, rd) =>
      if width != 4 & width != 8 then non_admitted(false)
      else mk_mem_aqrl(if width == 4 then TagScW else TagScD,
        CatLsuLrSc, regidx_num(rs1), regidx_num(rs2), regidx_num(rd),
        width_bits(width), aq, rl),
    ZICBOM(op, rs1) => mk_mem(
      match op { CBO_CLEAN => TagCboClean, CBO_FLUSH => TagCboFlush,
                 CBO_INVAL => TagCboInval },
      CatLsuIntStore, zeros(), regidx_num(rs1), 0, 0, 0x40, false),
    ZICBOZ(rs1) => mk_mem(TagCboZero, CatLsuIntStore,
      zeros(), regidx_num(rs1), 0, 0, 0x40, false),
    ZICBOP(op, rs1, offset) => mk_mem(
      match op { PREFETCH_I => TagPrefetchI, PREFETCH_R => TagPrefetchR,
                 PREFETCH_W => TagPrefetchW },
      CatLsuIntLoad, sign_extend(offset), regidx_num(rs1), 0, 0,
      0x01, false),
    CSRReg(csr, rs1, rd, op) => mk_decoded(
      match op { CSRRW => TagCsrrw, CSRRS => TagCsrrs, CSRRC => TagCsrrc },
      CatCsr, zero_extend(csr), regidx_num(rs1), 0, regidx_num(rd), false),
    CSRImm(csr, imm, rd, op) => mk_decoded(
      match op { CSRRW => TagCsrrwi, CSRRS => TagCsrrsi,
                 CSRRC => TagCsrrci },
      CatCsr, zero_extend(csr), unsigned(imm), 0, regidx_num(rd), false),
    FENCE(fm, pred, succ, rs1, rd) => struct {
      tag = TagFence, category = CatSystemFence,
      status = DecodeAdmitted,
      imm = zero_extend(fm @ pred @ succ),
      rs1 = regidx_num(rs1), rs2 = 0, rd = regidx_num(rd),
      mem_size = zeros(), is_compressed = false,
      aq = false, rl = false, tso = false },
    FENCE_TSO() => struct {
      tag = TagFence, category = CatSystemFence,
      status = DecodeAdmitted, imm = zero_extend(0x833),
      rs1 = 0, rs2 = 0, rd = 0, mem_size = zeros(),
      is_compressed = false, aq = false, rl = false, tso = true },
    FENCEI(imm, rs1, rd) => mk_decoded(TagFenceI, CatSystemFenceI,
      sign_extend(imm), regidx_num(rs1), 0, regidx_num(rd), false),
    ECALL() => mk_decoded(TagEcall, CatSystemPriv, zeros(), 0, 0, 0, false),
    EBREAK() => mk_decoded(TagEbreak, CatSystemPriv, zeros(), 0, 0, 0, false),
    MRET() => mk_decoded(TagMret, CatSystemPriv, zeros(), 0, 0, 0, false),
    SRET() => mk_decoded(TagSret, CatSystemPriv, zeros(), 0, 0, 0, false),
    WFI() => mk_decoded(TagWfi, CatSystemPriv, zeros(), 0, 0, 0, false),
    SFENCE_VMA(rs1, rs2) => mk_decoded(TagSfenceVma, CatSystemPriv,
      zeros(), regidx_num(rs1), regidx_num(rs2), 0, false),
    SINVAL_VMA(rs1, rs2) => mk_decoded(TagSinvalVma, CatSystemPriv,
      zeros(), regidx_num(rs1), regidx_num(rs2), 0, false),
    HFENCE_VVMA(rs1, rs2) => mk_decoded(TagHfenceVvma, CatSystemPriv,
      zeros(), regidx_num(rs1), regidx_num(rs2), 0, false),
    HFENCE_GVMA(rs1, rs2) => mk_decoded(TagHfenceGvma, CatSystemPriv,
      zeros(), regidx_num(rs1), regidx_num(rs2), 0, false),
    HINVAL_VVMA(rs1, rs2) => mk_decoded(TagHinvalVvma, CatSystemPriv,
      zeros(), regidx_num(rs1), regidx_num(rs2), 0, false),
    HINVAL_GVMA(rs1, rs2) => mk_decoded(TagHinvalGvma, CatSystemPriv,
      zeros(), regidx_num(rs1), regidx_num(rs2), 0, false),
    SFENCE_W_INVAL() => mk_decoded(TagSfenceWInval, CatSystemPriv,
      zeros(), 0, 0, 0, false),
    SFENCE_INVAL_IR() => mk_decoded(TagSfenceInvalIr, CatSystemPriv,
      zeros(), 0, 0, 0, false),
    ILLEGAL(_) => illegal_decoded(false),
    _ => non_admitted(false)
  }

$[nova {"category" = "DECODE", "classes" = 269}]
function decode_snapshot(word : bits(32), rv_type : bits(8),
                         enable_zcd : bool, enables : Enables) -> Decoded =
  if word[1..0] != 0b11
  then snapshot_compressed(word[15..0])
  else snapshot_word(word)

/* Enables snapshot for the Nova config (sail/config), with the two
   runtime decode parameters applied: rv_type 1=RV64 / 0=RV32 sets
   xlen, enable_zcd=false clears zcd (and zcf, already off) so the
   compressed FP-double space is not decoded as Zcd. cur mirrors currentlyEnabled with misa bits on and FS/VS enabled:
   B and its sub-extensions are on through misa.B (Zba/Zbb/Zbs
   config-off in hs but true in cur, likewise Zaamo/Zalrsc via A and
   Zmmul via M); Zabha/Zacas are config-off (P2 ruling: match the
   919-class universe, amo.b/h and amocas are illegal), so Ziccamoc
   cur is false although hs is true; Zicfilp/Zicfiss/Zfbfmin and
   stateen/csrind/sdtrig are config-off in both sets. sew=64 (ELEN) is the
   reset vtype SEW upper bound used by vector encdec guards. */
function nova_enables(rv_type : bits(8), enable_zcd : bool) -> Enables =
  struct {
    xlen = if rv_type == 0x00 then 32 else 64, sew = 64, vm = true,
    cur = struct {
      m = true, a = true, f = true, d = true,
      c = true, b = true, v = true, s = true,
      u = true, h = true, zca = true, zcb = true,
      zcd = enable_zcd, zcf = rv_type == 0x00 & enable_zcd, zcmop = true, zba = true,
      zbb = true, zbc = true, zbs = true, zbkb = true,
      zbkc = true, zbkx = true, zkne = true, zknd = true,
      zknh = true, zksed = true, zksh = true, zicond = true,
      zicsr = true, zifencei = true, zimop = true, zfa = true,
      zfh = true, zfhmin = true, zfbfmin = false, zfinx = false, zdinx = false,
      zhinx = false, zhinxmin = false, zicbom = true,
      zicbop = true, zicboz = true, zicfilp = false, zicfiss = false,
      zmmul = true, zaamo = true, zabha = false, zacas = false,
      zalrsc = true, za64rs = false, za128rs = false, zama16b = true,
      ziccamoa = true, ziccamoc = false, ziccrse = true, ziccif = true,
      zicclsm = true, zic64b = true, zkt = true, zkr = true,
      sdtrig = false, smstateen = false, ssstateen = false, smcsrind = false,
      sscsrind = false, sha = false, shcounterenw = true, shgatpa = true,
      shlcofideleg = false, shtvala = true, shvsatpa = true, shvstvala = true,
      shvstvecd = true, smcdeleg = false, smcntrpmf = false, smdbltrp = false,
      smmpm = false, smnpm = false, ss1p12 = true, ss1p13 = true,
      ssccfg = false, ssccptr = true, sscofpmf = false, sscounterenw = true,
      ssdbltrp = false, ssnpm = false, sspm = false, ssqosid = false,
      ssstrict = true, sstc = false, sstvala = true, sstvecd = true,
      ssu64xl = true, supm = false, sv32 = false, sv39 = true,
      sv48 = true, sv57 = true, svade = true, svadu = true,
      svbare = true, svinval = true, svnapot = true, svpbmt = true,
      svrsw60t59b = true, svukte = true, svvptc = true, zawrs = false,
      zibi = false, zicntr = false, zihintntl = false, zihintpause = false,
      zihpm = false, zilx = false, zve32f = true, zve32x = true,
      zve64d = true, zve64f = true, zve64x = true, zvfh = true,
      zvfhmin = true, zvbb = false, zvbc = false, zvkb = false,
      zvkg = false, zvkn = false, zvknc = false, zvkned = false,
      zvkng = false, zvknha = false, zvknhb = false, zvks = false,
      zvksc = false, zvksed = false, zvksg = false, zvksh = false,
      zvkt = false, zvabd = false, zvfbfmin = false, zvfbfwma = false,
      zvl32b = true, zvl64b = true, zvl128b = true, zvl256b = false,
      zvl512b = false, zvl1024b = false, zvl2048b = false, zvl4096b = false,
      zvl8192b = false, zvl16384b = false, zvl32768b = false, zvl65536b = false
    },
    hs = struct {
      m = true, a = true, f = true, d = true,
      c = true, b = true, v = true, s = true,
      u = true, h = true, zca = true, zcb = true,
      zcd = true, zcf = false, zcmop = true, zba = false,
      zbb = false, zbc = true, zbs = false, zbkb = true,
      zbkc = true, zbkx = true, zkne = true, zknd = true,
      zknh = true, zksed = true, zksh = true, zicond = true,
      zicsr = true, zifencei = true, zimop = true, zfa = true,
      zfh = true, zfhmin = true, zfbfmin = false, zfinx = false, zdinx = false,
      zhinx = false, zhinxmin = false, zicbom = true,
      zicbop = true, zicboz = true, zicfilp = false, zicfiss = false,
      zmmul = false, zaamo = false, zabha = false, zacas = false,
      zalrsc = false, za64rs = false, za128rs = false, zama16b = true,
      ziccamoa = true, ziccamoc = true, ziccrse = true, ziccif = true,
      zicclsm = true, zic64b = true, zkt = true, zkr = true,
      sdtrig = false, smstateen = false, ssstateen = false, smcsrind = false,
      sscsrind = false, sha = false, shcounterenw = true, shgatpa = true,
      shlcofideleg = false, shtvala = true, shvsatpa = true, shvstvala = true,
      shvstvecd = true, smcdeleg = false, smcntrpmf = false, smdbltrp = false,
      smmpm = false, smnpm = false, ss1p12 = true, ss1p13 = true,
      ssccfg = false, ssccptr = true, sscofpmf = false, sscounterenw = true,
      ssdbltrp = false, ssnpm = false, sspm = false, ssqosid = false,
      ssstrict = true, sstc = false, sstvala = true, sstvecd = true,
      ssu64xl = true, supm = false, sv32 = false, sv39 = true,
      sv48 = true, sv57 = true, svade = true, svadu = true,
      svbare = true, svinval = true, svnapot = true, svpbmt = true,
      svrsw60t59b = true, svukte = true, svvptc = true, zawrs = false,
      zibi = false, zicntr = false, zihintntl = false, zihintpause = false,
      zihpm = false, zilx = false, zve32f = true, zve32x = true,
      zve64d = true, zve64f = true, zve64x = true, zvfh = true,
      zvfhmin = true, zvbb = false, zvbc = false, zvkb = false,
      zvkg = false, zvkn = false, zvknc = false, zvkned = false,
      zvkng = false, zvknha = false, zvknhb = false, zvks = false,
      zvksc = false, zvksed = false, zvksg = false, zvksh = false,
      zvkt = false, zvabd = false, zvfbfmin = false, zvfbfwma = false,
      zvl32b = true, zvl64b = true, zvl128b = true, zvl256b = false,
      zvl512b = false, zvl1024b = false, zvl2048b = false, zvl4096b = false,
      zvl8192b = false, zvl16384b = false, zvl32768b = false, zvl65536b = false
    }
  }

$[nova {"category" = "DECODE", "classes" = 269}]
function decode(word : bits(32), rv_type : bits(8),
                enable_zcd : bool) -> Decoded =
  decode_snapshot(word, rv_type, enable_zcd,
                  nova_enables(rv_type, enable_zcd))
