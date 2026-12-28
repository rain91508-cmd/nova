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
   enable_zcd, the rest from the Nova config). P5: Zcmp/Zcmt and
   Smrnmi are authored in this fork (extensions/Zcmp, Zcmt,
   Smrnmi); enable_zcd=false selects the cm.* encodings in the
   shared c.fsdsp space (cur.zcmp/cur.zcmt true, cur.zcd false),
   enable_zcd=true selects Zcd. Slot conventions for the P5
   forms: stack ops imm=stack_adj, rs1=rd=sp(2), mem_size=
   reg_bytes; double moves rs1/rs2 = sources, rd/rs3 =
   destinations (a0/a1 on the mva01s side); table jumps
   imm=index, rd=ra for cm.jalt else 0, mem_size=reg_bytes;
   M5Op (decode-only pseudo tag, no Sail clause) imm=M5FUNC,
   rs1/rs2/rd = raw encoding fields.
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
           mem_size = zeros(), is_compressed = is_compressed, rs3 = 0,
           aq = false, rl = false, tso = false, vm = true, nf = 0x00 }

function mk_mem(tag : Tag, category : Category, imm : bits(64),
                rs1 : range(0, 31), rs2 : range(0, 31),
                rd : range(0, 31), mem_size : bits(8),
                is_compressed : bool) -> Decoded =
  struct { tag = tag, category = category, status = DecodeAdmitted,
           imm = imm, rs1 = rs1, rs2 = rs2, rd = rd,
           mem_size = mem_size, is_compressed = is_compressed, rs3 = 0,
           aq = false, rl = false, tso = false, vm = true, nf = 0x00 }

/* P5 double moves: second destination rides rs3. */
function mk_decoded_rs3(tag : Tag, category : Category,
                        rs1 : range(0, 31), rs2 : range(0, 31),
                        rd : range(0, 31), rs3 : range(0, 31)) -> Decoded =
  struct { tag = tag, category = category, status = DecodeAdmitted,
           imm = zeros(), rs1 = rs1, rs2 = rs2, rd = rd,
           mem_size = zeros(), is_compressed = true, rs3 = rs3,
           aq = false, rl = false, tso = false, vm = true, nf = 0x00 }

function mk_mem_aqrl(tag : Tag, category : Category,
                     rs1 : range(0, 31), rs2 : range(0, 31),
                     rd : range(0, 31), mem_size : bits(8),
                     aq : bool, rl : bool) -> Decoded =
  struct { tag = tag, category = category, status = DecodeAdmitted,
           imm = zeros(), rs1 = rs1, rs2 = rs2, rd = rd,
           mem_size = mem_size, is_compressed = false, rs3 = 0,
           aq = aq, rl = rl, tso = false, vm = true, nf = 0x00 }


/* FP decode: imm carries the rm field (zero-extended) where the
   encoding has one, the fli constant index for FLI_*, else zero;
   rs3 is the FMA third source. Register slots are freg numbers
   for FP sources/destinations, xreg numbers where the encoding
   names an integer register. */
function mk_fpu(tag : Tag, category : Category, imm : bits(64),
                rs1 : range(0, 31), rs2 : range(0, 31),
                rd : range(0, 31)) -> Decoded =
  struct { tag = tag, category = category, status = DecodeAdmitted,
           imm = imm, rs1 = rs1, rs2 = rs2, rd = rd, rs3 = 0,
           mem_size = zeros(), is_compressed = false,
           aq = false, rl = false, tso = false, vm = true, nf = 0x00 }

function mk_fma(tag : Tag, rm : rounding_mode,
                rs1 : range(0, 31), rs2 : range(0, 31),
                rs3 : range(0, 31), rd : range(0, 31)) -> Decoded =
  struct { tag = tag, category = CatFpuFma, status = DecodeAdmitted,
           imm = zero_extend(encdec_rounding_mode(rm)),
           rs1 = rs1, rs2 = rs2, rd = rd, rs3 = rs3,
           mem_size = zeros(), is_compressed = false,
           aq = false, rl = false, tso = false, vm = true, nf = 0x00 }

/* ---- P4-lite vector decode helpers ----
   Slot convention: rs1 = vs1 / x-rs1 / fs1 source (0 for imm
   forms; the simm/uimm rides imm, sign-extended for simm5,
   zero-extended for uimm5; vsetivli uimm rides rs1 as a raw
   0..31 value and imm is the raw zimm), rs2 = vs2 (stride
   x-register for strided segment forms, rs2 for vsetvl),
   rd = vd / x-rd / f-rd, rs3 = vs3 for stores else 0.
   imm: simm5 sign-extended, uimm5 zero-extended, vset zimm raw
   (11 bits vsetvli, 10 bits vsetivli), nreg for vmv<nr>r.v,
   else zero. mem_size is the EEW in bytes for vector memory
   forms (1 for vlm/vsm, whose EEW is 8; 0 for vsre, which has
   no EEW field, and for non-memory forms). vm is the encoding
   mask bit where one exists, else its fixed encoding value
   (merge/carry-mask forms false, move/mask-logical/whole-reg
   true); nf is the field count for memory forms (1 for
   vlm/vsm), 0 elsewhere. Decode is SEW-faithful: encdec guards
   read enables.sew, so the owner stamps enables.sew from the
   current vtype before decode_snapshot; the decode() wrapper
   keeps the nova_enables sew=64 default. */
function vregidx_num(Vregidx(i) : vregidx) -> range(0, 31) = unsigned(i)

function nf_bits(nf : int) -> bits(8) = to_bits_truncate(8, nf)

function vlewidth_bytes(w : vlewidth) -> bits(8) = match w {
  VLE8 => 0x01, VLE16 => 0x02, VLE32 => 0x04, VLE64 => 0x08
}

function mk_vec(tag : Tag, category : Category, imm : bits(64),
                rs1 : range(0, 31), rs2 : range(0, 31),
                rd : range(0, 31), rs3 : range(0, 31),
                mem_size : bits(8), vm : bool, nf : bits(8)) -> Decoded =
  struct { tag = tag, category = category, status = DecodeAdmitted,
           imm = imm, rs1 = rs1, rs2 = rs2, rd = rd, rs3 = rs3,
           mem_size = mem_size, is_compressed = false,
           aq = false, rl = false, tso = false, vm = vm, nf = nf }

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
           is_compressed = is_compressed, rs3 = 0,
           aq = false, rl = false, tso = false, vm = true, nf = 0x00 }

function illegal_decoded(is_compressed : bool) -> Decoded =
  struct { tag = TagUnknown, category = CatUnknown,
           status = DecodeIllegal, imm = zeros(),
           rs1 = 0, rs2 = 0, rd = 0, mem_size = zeros(),
           is_compressed = is_compressed, rs3 = 0,
           aq = false, rl = false, tso = false, vm = true, nf = 0x00 }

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
    CM_PUSH(rlist, spimm) => mk_mem(TagCmPush, CatZcmpStack,
      to_bits_truncate(64, zcmp_stack_adj(rlist, spimm)), 2, 0, 2,
      width_bits(xlen_bytes), true),
    CM_POP(rlist, spimm) => mk_mem(TagCmPop, CatZcmpStack,
      to_bits_truncate(64, zcmp_stack_adj(rlist, spimm)), 2, 0, 2,
      width_bits(xlen_bytes), true),
    CM_POPRETZ(rlist, spimm) => mk_mem(TagCmPopretz, CatZcmpStack,
      to_bits_truncate(64, zcmp_stack_adj(rlist, spimm)), 2, 0, 2,
      width_bits(xlen_bytes), true),
    CM_POPRET(rlist, spimm) => mk_mem(TagCmPopret, CatZcmpStack,
      to_bits_truncate(64, zcmp_stack_adj(rlist, spimm)), 2, 0, 2,
      width_bits(xlen_bytes), true),
    CM_MVA01S(r1s, r2s) => mk_decoded_rs3(TagCmMva01s, CatZcmpMv,
      regidx_num(zcmp_sreg(r1s)), regidx_num(zcmp_sreg(r2s)), 10, 11),
    CM_MVSA01(r1s, r2s) => mk_decoded_rs3(TagCmMvsa01, CatZcmpMv,
      10, 11, regidx_num(zcmp_sreg(r1s)), regidx_num(zcmp_sreg(r2s))),
    ZCMOP(mop) => mk_decoded(TagCMop, CatIntAluRi,
      zero_extend(mop), 0, 0, 0, true),
    CM_JT(index) => mk_mem(TagCmJt, CatJumpCj,
      zero_extend(index), 0, 0, 0, width_bits(xlen_bytes), true),
    CM_JALT(index) => mk_mem(TagCmJalt, CatJumpJalr,
      zero_extend(index), 0, 0, 1, width_bits(xlen_bytes), true),
    C_EBREAK() => mk_decoded(TagCEbreak, CatSystemPriv,
      zeros(), 0, 0, 0, true),
    C_ILLEGAL(_) => illegal_decoded(true),
    _ => non_admitted(true)
  }

function snapshot_word(word : bits(32)) -> Decoded =
  /* M5Op (P5 ruling): gem5 custom-3 pseudo-instruction space
     (opcode 0x7b) admitted decode-only as TagM5Op; there is
     deliberately no Sail encdec/execute clause, so this exact
     opcode check is the admission (cf. the pre-P5 mnret
     exact-word admission, now a real Smrnmi encdec clause).
     compute_pseudo_op returns the owner effect. */
  if word[6..0] == 0b1111011
  then mk_decoded(TagM5Op, CatPseudoOp, zero_extend(word[31..25]),
                  unsigned(word[19..15]), unsigned(word[24..20]),
                  unsigned(word[11..7]), false)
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
      ZEXTH => mk_decoded(TagPackw, CatIntAluRr, zeros(),
        regidx_num(rs1), 0, regidx_num(rd), false)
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
    ZIMOP_MOP_R(mop, rs1, rd) => mk_decoded(TagMopR, CatIntAluRi,
      zero_extend(mop), regidx_num(rs1), 0, regidx_num(rd), false),
    ZIMOP_MOP_RR(mop, rs2, rs1, rd) => mk_decoded(TagMopRr, CatIntAluRr,
      zero_extend(mop), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), false),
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
      mem_size = zeros(), is_compressed = false, rs3 = 0,
      aq = false, rl = false, tso = false, vm = true, nf = 0x00 },
    FENCE_TSO() => struct {
      tag = TagFence, category = CatSystemFence,
      status = DecodeAdmitted, imm = zero_extend(0x833),
      rs1 = 0, rs2 = 0, rd = 0, mem_size = zeros(),
      is_compressed = false, rs3 = 0, aq = false, rl = false, tso = true, vm = true, nf = 0x00 },
    FENCEI(imm, rs1, rd) => mk_decoded(TagFenceI, CatSystemFenceI,
      sign_extend(imm), regidx_num(rs1), 0, regidx_num(rd), false),
    ECALL() => mk_decoded(TagEcall, CatSystemPriv, zeros(), 0, 0, 0, false),
    EBREAK() => mk_decoded(TagEbreak, CatSystemPriv, zeros(), 0, 0, 0, false),
    MRET() => mk_decoded(TagMret, CatSystemPriv, zeros(), 0, 0, 0, false),
    MNRET() => mk_decoded(TagMnret, CatSystemPriv, zeros(), 0, 0, 0, false),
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
    F_MADD_TYPE_S(rs3, rs2, rs1, rm, rd, op) => mk_fma(
      match op { FMADD_S => TagFmaddS, FMSUB_S => TagFmsubS, FNMSUB_S => TagFnmsubS, FNMADD_S => TagFnmaddS }, rm,
      fregidx_num(rs1), fregidx_num(rs2), fregidx_num(rs3), fregidx_num(rd)),
    F_BIN_RM_TYPE_S(rs2, rs1, rm, rd, op) => mk_fpu(
      match op { FADD_S => TagFaddS, FSUB_S => TagFsubS, FMUL_S => TagFmulS, FDIV_S => TagFdivS }, CatFpuRr,
      zero_extend(encdec_rounding_mode(rm)), fregidx_num(rs1), fregidx_num(rs2), fregidx_num(rd)),
    F_BIN_TYPE_F_S(rs2, rs1, rd, op) => mk_fpu(
      match op { FSGNJ_S => TagFsgnjS, FSGNJN_S => TagFsgnjnS, FSGNJX_S => TagFsgnjxS, FMIN_S => TagFminS, FMAX_S => TagFmaxS }, CatFpuRr,
      zeros(), fregidx_num(rs1), fregidx_num(rs2), fregidx_num(rd)),
    F_BIN_TYPE_X_S(rs2, rs1, rd, op) => mk_fpu(
      match op { FEQ_S => TagFeqS, FLT_S => TagFltS, FLE_S => TagFleS }, CatFpuCompare,
      zeros(), fregidx_num(rs1), fregidx_num(rs2), regidx_num(rd)),
    F_UN_RM_FF_TYPE_S(rs1, rm, rd, op) => mk_fpu(
      match op { FSQRT_S => TagFsqrtS }, CatFpuRi,
      zero_extend(encdec_rounding_mode(rm)), fregidx_num(rs1), 0, fregidx_num(rd)),
    F_UN_RM_FX_TYPE_S(rs1, rm, rd, op) => mk_fpu(
      match op { FCVT_W_S => TagFcvtWS, FCVT_WU_S => TagFcvtWuS, FCVT_L_S => TagFcvtLS, FCVT_LU_S => TagFcvtLuS }, CatFpuFloatToInt,
      zero_extend(encdec_rounding_mode(rm)), fregidx_num(rs1), 0, regidx_num(rd)),
    F_UN_RM_XF_TYPE_S(rs1, rm, rd, op) => mk_fpu(
      match op { FCVT_S_W => TagFcvtSW, FCVT_S_WU => TagFcvtSWu, FCVT_S_L => TagFcvtSL, FCVT_S_LU => TagFcvtSLu }, CatFpuIntToFloat,
      zero_extend(encdec_rounding_mode(rm)), regidx_num(rs1), 0, fregidx_num(rd)),
    F_UN_TYPE_X_S(rs1, rd, op) => mk_fpu(
      match op { FCLASS_S => TagFclassS, FMV_X_W => TagFmvXW }, CatFpuFloatToInt,
      zeros(), fregidx_num(rs1), 0, regidx_num(rd)),
    F_UN_TYPE_F_S(rs1, rd, op) => mk_fpu(
      match op { FMV_W_X => TagFmvWX }, CatFpuIntToFloat,
      zeros(), regidx_num(rs1), 0, fregidx_num(rd)),
    F_MADD_TYPE_D(rs3, rs2, rs1, rm, rd, op) => mk_fma(
      match op { FMADD_D => TagFmaddD, FMSUB_D => TagFmsubD, FNMSUB_D => TagFnmsubD, FNMADD_D => TagFnmaddD }, rm,
      fregidx_num(rs1), fregidx_num(rs2), fregidx_num(rs3), fregidx_num(rd)),
    F_BIN_RM_TYPE_D(rs2, rs1, rm, rd, op) => mk_fpu(
      match op { FADD_D => TagFaddD, FSUB_D => TagFsubD, FMUL_D => TagFmulD, FDIV_D => TagFdivD }, CatFpuRr,
      zero_extend(encdec_rounding_mode(rm)), fregidx_num(rs1), fregidx_num(rs2), fregidx_num(rd)),
    F_BIN_F_TYPE_D(rs2, rs1, rd, op) => mk_fpu(
      match op { FSGNJ_D => TagFsgnjD, FSGNJN_D => TagFsgnjnD, FSGNJX_D => TagFsgnjxD, FMIN_D => TagFminD, FMAX_D => TagFmaxD }, CatFpuRr,
      zeros(), fregidx_num(rs1), fregidx_num(rs2), fregidx_num(rd)),
    F_BIN_X_TYPE_D(rs2, rs1, rd, op) => mk_fpu(
      match op { FEQ_D => TagFeqD, FLT_D => TagFltD, FLE_D => TagFleD }, CatFpuCompare,
      zeros(), fregidx_num(rs1), fregidx_num(rs2), regidx_num(rd)),
    F_UN_RM_FF_TYPE_D(rs1, rm, rd, op) => mk_fpu(
      match op { FSQRT_D => TagFsqrtD, FCVT_S_D => TagFcvtSD, FCVT_D_S => TagFcvtDS }, CatFpuRi,
      zero_extend(encdec_rounding_mode(rm)), fregidx_num(rs1), 0, fregidx_num(rd)),
    F_UN_RM_FX_TYPE_D(rs1, rm, rd, op) => mk_fpu(
      match op { FCVT_W_D => TagFcvtWD, FCVT_WU_D => TagFcvtWuD, FCVT_L_D => TagFcvtLD, FCVT_LU_D => TagFcvtLuD }, CatFpuFloatToInt,
      zero_extend(encdec_rounding_mode(rm)), fregidx_num(rs1), 0, regidx_num(rd)),
    F_UN_RM_XF_TYPE_D(rs1, rm, rd, op) => mk_fpu(
      match op { FCVT_D_W => TagFcvtDW, FCVT_D_WU => TagFcvtDWu, FCVT_D_L => TagFcvtDL, FCVT_D_LU => TagFcvtDLu }, CatFpuIntToFloat,
      zero_extend(encdec_rounding_mode(rm)), regidx_num(rs1), 0, fregidx_num(rd)),
    F_UN_X_TYPE_D(rs1, rd, op) => mk_fpu(
      match op { FCLASS_D => TagFclassD, FMV_X_D => TagFmvXD }, CatFpuFloatToInt,
      zeros(), fregidx_num(rs1), 0, regidx_num(rd)),
    F_UN_F_TYPE_D(rs1, rd, op) => mk_fpu(
      match op { FMV_D_X => TagFmvDX }, CatFpuIntToFloat,
      zeros(), regidx_num(rs1), 0, fregidx_num(rd)),
    F_MADD_TYPE_H(rs3, rs2, rs1, rm, rd, op) => mk_fma(
      match op { FMADD_H => TagFmaddH, FMSUB_H => TagFmsubH, FNMSUB_H => TagFnmsubH, FNMADD_H => TagFnmaddH }, rm,
      fregidx_num(rs1), fregidx_num(rs2), fregidx_num(rs3), fregidx_num(rd)),
    F_BIN_RM_TYPE_H(rs2, rs1, rm, rd, op) => mk_fpu(
      match op { FADD_H => TagFaddH, FSUB_H => TagFsubH, FMUL_H => TagFmulH, FDIV_H => TagFdivH }, CatFpuRr,
      zero_extend(encdec_rounding_mode(rm)), fregidx_num(rs1), fregidx_num(rs2), fregidx_num(rd)),
    F_BIN_F_TYPE_H(rs2, rs1, rd, op) => mk_fpu(
      match op { FSGNJ_H => TagFsgnjH, FSGNJN_H => TagFsgnjnH, FSGNJX_H => TagFsgnjxH, FMIN_H => TagFminH, FMAX_H => TagFmaxH }, CatFpuRr,
      zeros(), fregidx_num(rs1), fregidx_num(rs2), fregidx_num(rd)),
    F_BIN_X_TYPE_H(rs2, rs1, rd, op) => mk_fpu(
      match op { FEQ_H => TagFeqH, FLT_H => TagFltH, FLE_H => TagFleH }, CatFpuCompare,
      zeros(), fregidx_num(rs1), fregidx_num(rs2), regidx_num(rd)),
    F_UN_RM_FF_TYPE_H(rs1, rm, rd, op) => mk_fpu(
      match op { FSQRT_H => TagFsqrtH, FCVT_H_S => TagFcvtHS, FCVT_H_D => TagFcvtHD, FCVT_S_H => TagFcvtSH, FCVT_D_H => TagFcvtDH }, CatFpuRi,
      zero_extend(encdec_rounding_mode(rm)), fregidx_num(rs1), 0, fregidx_num(rd)),
    F_UN_RM_FX_TYPE_H(rs1, rm, rd, op) => mk_fpu(
      match op { FCVT_W_H => TagFcvtWH, FCVT_WU_H => TagFcvtWuH, FCVT_L_H => TagFcvtLH, FCVT_LU_H => TagFcvtLuH }, CatFpuFloatToInt,
      zero_extend(encdec_rounding_mode(rm)), fregidx_num(rs1), 0, regidx_num(rd)),
    F_UN_RM_XF_TYPE_H(rs1, rm, rd, op) => mk_fpu(
      match op { FCVT_H_W => TagFcvtHW, FCVT_H_WU => TagFcvtHWu, FCVT_H_L => TagFcvtHL, FCVT_H_LU => TagFcvtHLu }, CatFpuIntToFloat,
      zero_extend(encdec_rounding_mode(rm)), regidx_num(rs1), 0, fregidx_num(rd)),
    F_UN_X_TYPE_H(rs1, rd, op) => mk_fpu(
      match op { FCLASS_H => TagFclassH, FMV_X_H => TagFmvXH }, CatFpuFloatToInt,
      zeros(), fregidx_num(rs1), 0, regidx_num(rd)),
    F_UN_F_TYPE_H(rs1, rd, op) => mk_fpu(
      match op { FMV_H_X => TagFmvHX }, CatFpuIntToFloat,
      zeros(), regidx_num(rs1), 0, fregidx_num(rd)),
    FLI_H(constantidx, rd) => mk_fpu(TagFliH, CatFpuFli,
      zero_extend(constantidx), 0, 0, fregidx_num(rd)),
    FMINM_H(rs2, rs1, rd) => mk_fpu(TagFminmH, CatFpuRr,
      zeros(), fregidx_num(rs1), fregidx_num(rs2), fregidx_num(rd)),
    FMAXM_H(rs2, rs1, rd) => mk_fpu(TagFmaxmH, CatFpuRr,
      zeros(), fregidx_num(rs1), fregidx_num(rs2), fregidx_num(rd)),
    FROUND_H(rs1, rm, rd) => mk_fpu(TagFroundH, CatFpuRi,
      zero_extend(encdec_rounding_mode(rm)), fregidx_num(rs1), 0, fregidx_num(rd)),
    FROUNDNX_H(rs1, rm, rd) => mk_fpu(TagFroundnxH, CatFpuRi,
      zero_extend(encdec_rounding_mode(rm)), fregidx_num(rs1), 0, fregidx_num(rd)),
    FLEQ_H(rs2, rs1, rd) => mk_fpu(TagFleqH, CatFpuCompare,
      zeros(), fregidx_num(rs1), fregidx_num(rs2), regidx_num(rd)),
    FLTQ_H(rs2, rs1, rd) => mk_fpu(TagFltqH, CatFpuCompare,
      zeros(), fregidx_num(rs1), fregidx_num(rs2), regidx_num(rd)),
    FLI_S(constantidx, rd) => mk_fpu(TagFliS, CatFpuFli,
      zero_extend(constantidx), 0, 0, fregidx_num(rd)),
    FMINM_S(rs2, rs1, rd) => mk_fpu(TagFminmS, CatFpuRr,
      zeros(), fregidx_num(rs1), fregidx_num(rs2), fregidx_num(rd)),
    FMAXM_S(rs2, rs1, rd) => mk_fpu(TagFmaxmS, CatFpuRr,
      zeros(), fregidx_num(rs1), fregidx_num(rs2), fregidx_num(rd)),
    FROUND_S(rs1, rm, rd) => mk_fpu(TagFroundS, CatFpuRi,
      zero_extend(encdec_rounding_mode(rm)), fregidx_num(rs1), 0, fregidx_num(rd)),
    FROUNDNX_S(rs1, rm, rd) => mk_fpu(TagFroundnxS, CatFpuRi,
      zero_extend(encdec_rounding_mode(rm)), fregidx_num(rs1), 0, fregidx_num(rd)),
    FLEQ_S(rs2, rs1, rd) => mk_fpu(TagFleqS, CatFpuCompare,
      zeros(), fregidx_num(rs1), fregidx_num(rs2), regidx_num(rd)),
    FLTQ_S(rs2, rs1, rd) => mk_fpu(TagFltqS, CatFpuCompare,
      zeros(), fregidx_num(rs1), fregidx_num(rs2), regidx_num(rd)),
    FLI_D(constantidx, rd) => mk_fpu(TagFliD, CatFpuFli,
      zero_extend(constantidx), 0, 0, fregidx_num(rd)),
    FMINM_D(rs2, rs1, rd) => mk_fpu(TagFminmD, CatFpuRr,
      zeros(), fregidx_num(rs1), fregidx_num(rs2), fregidx_num(rd)),
    FMAXM_D(rs2, rs1, rd) => mk_fpu(TagFmaxmD, CatFpuRr,
      zeros(), fregidx_num(rs1), fregidx_num(rs2), fregidx_num(rd)),
    FROUND_D(rs1, rm, rd) => mk_fpu(TagFroundD, CatFpuRi,
      zero_extend(encdec_rounding_mode(rm)), fregidx_num(rs1), 0, fregidx_num(rd)),
    FROUNDNX_D(rs1, rm, rd) => mk_fpu(TagFroundnxD, CatFpuRi,
      zero_extend(encdec_rounding_mode(rm)), fregidx_num(rs1), 0, fregidx_num(rd)),
    FLEQ_D(rs2, rs1, rd) => mk_fpu(TagFleqD, CatFpuCompare,
      zeros(), fregidx_num(rs1), fregidx_num(rs2), regidx_num(rd)),
    FLTQ_D(rs2, rs1, rd) => mk_fpu(TagFltqD, CatFpuCompare,
      zeros(), fregidx_num(rs1), fregidx_num(rs2), regidx_num(rd)),
    FMVH_X_D(rs1, rd) => mk_fpu(TagFmvhXD, CatFpuFloatToInt,
      zeros(), fregidx_num(rs1), 0, regidx_num(rd)),
    FMVP_D_X(rs2, rs1, rd) => mk_fpu(TagFmvpDX, CatFpuRr,
      zeros(), regidx_num(rs1), regidx_num(rs2), fregidx_num(rd)),
    FCVTMOD_W_D(rs1, rd) => mk_fpu(TagFcvtmodWD, CatFpuFloatToInt,
      zeros(), fregidx_num(rs1), 0, regidx_num(rd)),
    VVTYPE(funct6, vm, vs2, vs1, vd) => mk_vec(match funct6 { VV_VADD => TagVaddVv, VV_VSUB => TagVsubVv, VV_VMINU => TagVminuVv, VV_VMIN => TagVminVv, VV_VMAXU => TagVmaxuVv, VV_VMAX => TagVmaxVv, VV_VAND => TagVandVv, VV_VOR => TagVorVv, VV_VXOR => TagVxorVv, VV_VRGATHER => TagVrgatherVv, VV_VRGATHEREI16 => TagVrgatherei16Vv, VV_VSADDU => TagVsadduVv, VV_VSADD => TagVsaddVv, VV_VSSUBU => TagVssubuVv, VV_VSSUB => TagVssubVv, VV_VSLL => TagVsllVv, VV_VSMUL => TagVsmulVv, VV_VSRL => TagVsrlVv, VV_VSRA => TagVsraVv, VV_VSSRL => TagVssrlVv, VV_VSSRA => TagVssraVv }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    NVSTYPE(funct6, vm, vs2, vs1, vd) => mk_vec(match funct6 { NVS_VNSRL => TagVnsrlWv, NVS_VNSRA => TagVnsraWv }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    NVTYPE(funct6, vm, vs2, vs1, vd) => mk_vec(match funct6 { NV_VNCLIPU => TagVnclipuWv, NV_VNCLIP => TagVnclipWv }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    MASKTYPEV(vs2, vs1, vd) => mk_vec(TagVmergeVvm, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), false, 0x00),
    MOVETYPEV(vs1, vd) => mk_vec(TagVmvVv, CatVecCompute,
      zeros(), vregidx_num(vs1), 0, vregidx_num(vd), 0, zeros(), true, 0x00),
    VXTYPE(funct6, vm, vs2, rs1, vd) => mk_vec(match funct6 { VX_VADD => TagVaddVx, VX_VSUB => TagVsubVx, VX_VRSUB => TagVrsubVx, VX_VMINU => TagVminuVx, VX_VMIN => TagVminVx, VX_VMAXU => TagVmaxuVx, VX_VMAX => TagVmaxVx, VX_VAND => TagVandVx, VX_VOR => TagVorVx, VX_VXOR => TagVxorVx, VX_VSADDU => TagVsadduVx, VX_VSADD => TagVsaddVx, VX_VSSUBU => TagVssubuVx, VX_VSSUB => TagVssubVx, VX_VSLL => TagVsllVx, VX_VSMUL => TagVsmulVx, VX_VSRL => TagVsrlVx, VX_VSRA => TagVsraVx, VX_VSSRL => TagVssrlVx, VX_VSSRA => TagVssraVx }, CatVecCompute,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    NXSTYPE(funct6, vm, vs2, rs1, vd) => mk_vec(match funct6 { NXS_VNSRL => TagVnsrlWx, NXS_VNSRA => TagVnsraWx }, CatVecCompute,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    NXTYPE(funct6, vm, vs2, rs1, vd) => mk_vec(match funct6 { NX_VNCLIPU => TagVnclipuWx, NX_VNCLIP => TagVnclipWx }, CatVecCompute,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VXSG(funct6, vm, vs2, rs1, vd) => mk_vec(match funct6 { VX_VSLIDEUP => TagVslideupVx, VX_VSLIDEDOWN => TagVslidedownVx, VX_VRGATHER => TagVrgatherVx }, CatVecCompute,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    MASKTYPEX(vs2, rs1, vd) => mk_vec(TagVmergeVxm, CatVecCompute,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), false, 0x00),
    MOVETYPEX(rs1, vd) => mk_vec(TagVmvVx, CatVecCompute,
      zeros(), regidx_num(rs1), 0, vregidx_num(vd), 0, zeros(), true, 0x00),
    VITYPE(funct6, vm, vs2, simm, vd) => {
      let imm_v : bits(64) = match funct6 {
        VI_VSLL => zero_extend(simm), VI_VSRL => zero_extend(simm),
        VI_VSRA => zero_extend(simm), VI_VSSRL => zero_extend(simm),
        VI_VSSRA => zero_extend(simm), _ => sign_extend(simm)
      };
      mk_vec(match funct6 { VI_VADD => TagVaddVi, VI_VRSUB => TagVrsubVi, VI_VAND => TagVandVi, VI_VOR => TagVorVi, VI_VXOR => TagVxorVi, VI_VSADDU => TagVsadduVi, VI_VSADD => TagVsaddVi, VI_VSLL => TagVsllVi, VI_VSRL => TagVsrlVi, VI_VSRA => TagVsraVi, VI_VSSRL => TagVssrlVi, VI_VSSRA => TagVssraVi }, CatVecCompute,
        imm_v, 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00)
    },
    NISTYPE(funct6, vm, vs2, uimm, vd) => mk_vec(match funct6 { NIS_VNSRL => TagVnsrlWi, NIS_VNSRA => TagVnsraWi }, CatVecCompute,
      zero_extend(uimm), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    NITYPE(funct6, vm, vs2, uimm, vd) => mk_vec(match funct6 { NI_VNCLIPU => TagVnclipuWi, NI_VNCLIP => TagVnclipWi }, CatVecCompute,
      zero_extend(uimm), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VISG(funct6, vm, vs2, simm, vd) => mk_vec(match funct6 { VI_VSLIDEUP => TagVslideupVi, VI_VSLIDEDOWN => TagVslidedownVi, VI_VRGATHER => TagVrgatherVi }, CatVecCompute,
      sign_extend(simm), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    MASKTYPEI(vs2, simm, vd) => mk_vec(TagVmergeVim, CatVecCompute,
      sign_extend(simm), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), false, 0x00),
    MOVETYPEI(vd, simm) => mk_vec(TagVmvVi, CatVecCompute,
      sign_extend(simm), 0, 0, vregidx_num(vd), 0, zeros(), true, 0x00),
    VMVRTYPE(vs2, nreg, vd) => mk_vec(TagVmvNrV, CatVecCompute,
      to_bits_truncate(64, nreg), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), true, 0x00),
    MVVTYPE(funct6, vm, vs2, vs1, vd) => mk_vec(match funct6 { MVV_VAADDU => TagVaadduVv, MVV_VAADD => TagVaaddVv, MVV_VASUBU => TagVasubuVv, MVV_VASUB => TagVasubVv, MVV_VMUL => TagVmulVv, MVV_VMULH => TagVmulhVv, MVV_VMULHU => TagVmulhuVv, MVV_VMULHSU => TagVmulhsuVv, MVV_VDIVU => TagVdivuVv, MVV_VDIV => TagVdivVv, MVV_VREMU => TagVremuVv, MVV_VREM => TagVremVv }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    MVVMATYPE(funct6, vm, vs2, vs1, vd) => mk_vec(match funct6 { MVV_VMACC => TagVmaccVv, MVV_VNMSAC => TagVnmsacVv, MVV_VMADD => TagVmaddVv, MVV_VNMSUB => TagVnmsubVv }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    WVVTYPE(funct6, vm, vs2, vs1, vd) => mk_vec(match funct6 { WVV_VADD => TagVwaddVv, WVV_VSUB => TagVwsubVv, WVV_VADDU => TagVwadduVv, WVV_VSUBU => TagVwsubuVv, WVV_VWMUL => TagVwmulVv, WVV_VWMULU => TagVwmuluVv, WVV_VWMULSU => TagVwmulsuVv }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    WVTYPE(funct6, vm, vs2, vs1, vd) => mk_vec(match funct6 { WV_VADD => TagVwaddWv, WV_VSUB => TagVwsubWv, WV_VADDU => TagVwadduWv, WV_VSUBU => TagVwsubuWv }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    WMVVTYPE(funct6, vm, vs2, vs1, vd) => mk_vec(match funct6 { WMVV_VWMACCU => TagVwmaccuVv, WMVV_VWMACC => TagVwmaccVv, WMVV_VWMACCSU => TagVwmaccsuVv }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VEXTTYPE(funct6, vm, vs2, vd) => mk_vec(match funct6 { VEXT2_ZVF2 => TagVzextVf2, VEXT2_SVF2 => TagVsextVf2, VEXT4_ZVF4 => TagVzextVf4, VEXT4_SVF4 => TagVsextVf4, VEXT8_ZVF8 => TagVzextVf8, VEXT8_SVF8 => TagVsextVf8 }, CatVecCompute,
      zeros(), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VMVXS(vs2, rd) => mk_vec(TagVmvXs, CatVecExtract,
      zeros(), 0, vregidx_num(vs2), regidx_num(rd), 0, zeros(), true, 0x00),
    MVVCOMPRESS(vs2, vs1, vd) => mk_vec(TagVcompressVm, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), true, 0x00),
    MVXTYPE(funct6, vm, vs2, rs1, vd) => mk_vec(match funct6 { MVX_VAADDU => TagVaadduVx, MVX_VAADD => TagVaaddVx, MVX_VASUBU => TagVasubuVx, MVX_VASUB => TagVasubVx, MVX_VSLIDE1UP => TagVslide1upVx, MVX_VSLIDE1DOWN => TagVslide1downVx, MVX_VMUL => TagVmulVx, MVX_VMULH => TagVmulhVx, MVX_VMULHU => TagVmulhuVx, MVX_VMULHSU => TagVmulhsuVx, MVX_VDIVU => TagVdivuVx, MVX_VDIV => TagVdivVx, MVX_VREMU => TagVremuVx, MVX_VREM => TagVremVx }, CatVecCompute,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    MVXMATYPE(funct6, vm, vs2, rs1, vd) => mk_vec(match funct6 { MVX_VMACC => TagVmaccVx, MVX_VNMSAC => TagVnmsacVx, MVX_VMADD => TagVmaddVx, MVX_VNMSUB => TagVnmsubVx }, CatVecCompute,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    WVXTYPE(funct6, vm, vs2, rs1, vd) => mk_vec(match funct6 { WVX_VADD => TagVwaddVx, WVX_VSUB => TagVwsubVx, WVX_VADDU => TagVwadduVx, WVX_VSUBU => TagVwsubuVx, WVX_VWMUL => TagVwmulVx, WVX_VWMULU => TagVwmuluVx, WVX_VWMULSU => TagVwmulsuVx }, CatVecCompute,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    WXTYPE(funct6, vm, vs2, rs1, vd) => mk_vec(match funct6 { WX_VADD => TagVwaddWx, WX_VSUB => TagVwsubWx, WX_VADDU => TagVwadduWx, WX_VSUBU => TagVwsubuWx }, CatVecCompute,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    WMVXTYPE(funct6, vm, vs2, rs1, vd) => mk_vec(match funct6 { WMVX_VWMACCU => TagVwmaccuVx, WMVX_VWMACC => TagVwmaccVx, WMVX_VWMACCUS => TagVwmaccusVx, WMVX_VWMACCSU => TagVwmaccsuVx }, CatVecCompute,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VMVSX(rs1, vd) => mk_vec(TagVmvSx, CatVecCompute,
      zeros(), regidx_num(rs1), 0, vregidx_num(vd), 0, zeros(), true, 0x00),
    FVVTYPE(funct6, vm, vs2, vs1, vd) => mk_vec(match funct6 { FVV_VADD => TagVfaddVv, FVV_VSUB => TagVfsubVv, FVV_VMIN => TagVfminVv, FVV_VMAX => TagVfmaxVv, FVV_VSGNJ => TagVfsgnjVv, FVV_VSGNJN => TagVfsgnjnVv, FVV_VSGNJX => TagVfsgnjxVv, FVV_VDIV => TagVfdivVv, FVV_VMUL => TagVfmulVv }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    FVVMATYPE(funct6, vm, vs2, vs1, vd) => mk_vec(match funct6 { FVV_VMADD => TagVfmaddVv, FVV_VNMADD => TagVfnmaddVv, FVV_VMSUB => TagVfmsubVv, FVV_VNMSUB => TagVfnmsubVv, FVV_VMACC => TagVfmaccVv, FVV_VNMACC => TagVfnmaccVv, FVV_VMSAC => TagVfmsacVv, FVV_VNMSAC => TagVfnmsacVv }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    FWVVTYPE(funct6, vm, vs2, vs1, vd) => mk_vec(match funct6 { FWVV_VADD => TagVfwaddVv, FWVV_VSUB => TagVfwsubVv, FWVV_VMUL => TagVfwmulVv }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    FWVVMATYPE(funct6, vm, vs1, vs2, vd) => mk_vec(match funct6 { FWVV_VMACC => TagVfwmaccVv, FWVV_VNMACC => TagVfwnmaccVv, FWVV_VMSAC => TagVfwmsacVv, FWVV_VNMSAC => TagVfwnmsacVv }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    FWVTYPE(funct6, vm, vs2, vs1, vd) => mk_vec(match funct6 { FWV_VADD => TagVfwaddWv, FWV_VSUB => TagVfwsubWv }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VFUNARY0(vm, vs2, vfunary0, vd) => mk_vec(match vfunary0 { FV_CVT_XU_F => TagVfcvtXuFV, FV_CVT_X_F => TagVfcvtXFV, FV_CVT_F_XU => TagVfcvtFXuV, FV_CVT_F_X => TagVfcvtFXV, FV_CVT_RTZ_XU_F => TagVfcvtRtzXuFV, FV_CVT_RTZ_X_F => TagVfcvtRtzXFV }, CatVecCompute,
      zeros(), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VFWUNARY0(vm, vs2, vfwunary0, vd) => mk_vec(match vfwunary0 { FWV_CVT_XU_F => TagVfwcvtXuFV, FWV_CVT_X_F => TagVfwcvtXFV, FWV_CVT_F_XU => TagVfwcvtFXuV, FWV_CVT_F_X => TagVfwcvtFXV, FWV_CVT_F_F => TagVfwcvtFFV, FWV_CVT_RTZ_XU_F => TagVfwcvtRtzXuFV, FWV_CVT_RTZ_X_F => TagVfwcvtRtzXFV }, CatVecCompute,
      zeros(), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VFNUNARY0(vm, vs2, vfnunary0, vd) => mk_vec(match vfnunary0 { FNV_CVT_XU_F => TagVfncvtXuFV, FNV_CVT_X_F => TagVfncvtXFV, FNV_CVT_F_XU => TagVfncvtFXuV, FNV_CVT_F_X => TagVfncvtFXV, FNV_CVT_F_F => TagVfncvtFFV, FNV_CVT_ROD_F_F => TagVfncvtRodFFV, FNV_CVT_RTZ_XU_F => TagVfncvtRtzXuFV, FNV_CVT_RTZ_X_F => TagVfncvtRtzXFV }, CatVecCompute,
      zeros(), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VFUNARY1(vm, vs2, vfunary1, vd) => mk_vec(match vfunary1 { FVV_VSQRT => TagVfsqrtV, FVV_VRSQRT7 => TagVfrsqrt7V, FVV_VREC7 => TagVfrec7V, FVV_VCLASS => TagVfclassV }, CatVecCompute,
      zeros(), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VFMVFS(vs2, rd) => mk_vec(TagVfmvFs, CatVecExtract,
      zeros(), 0, vregidx_num(vs2), fregidx_num(rd), 0, zeros(), true, 0x00),
    FVFTYPE(funct6, vm, vs2, rs1, vd) => mk_vec(match funct6 { VF_VADD => TagVfaddVf, VF_VSUB => TagVfsubVf, VF_VMIN => TagVfminVf, VF_VMAX => TagVfmaxVf, VF_VSGNJ => TagVfsgnjVf, VF_VSGNJN => TagVfsgnjnVf, VF_VSGNJX => TagVfsgnjxVf, VF_VDIV => TagVfdivVf, VF_VRDIV => TagVfrdivVf, VF_VMUL => TagVfmulVf, VF_VRSUB => TagVfrsubVf, VF_VSLIDE1UP => TagVfslide1upVf, VF_VSLIDE1DOWN => TagVfslide1downVf }, CatVecCompute,
      zeros(), fregidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    FVFMATYPE(funct6, vm, vs2, rs1, vd) => mk_vec(match funct6 { VF_VMADD => TagVfmaddVf, VF_VNMADD => TagVfnmaddVf, VF_VMSUB => TagVfmsubVf, VF_VNMSUB => TagVfnmsubVf, VF_VMACC => TagVfmaccVf, VF_VNMACC => TagVfnmaccVf, VF_VMSAC => TagVfmsacVf, VF_VNMSAC => TagVfnmsacVf }, CatVecCompute,
      zeros(), fregidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    FWVFTYPE(funct6, vm, vs2, rs1, vd) => mk_vec(match funct6 { FWVF_VADD => TagVfwaddVf, FWVF_VSUB => TagVfwsubVf, FWVF_VMUL => TagVfwmulVf }, CatVecCompute,
      zeros(), fregidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    FWVFMATYPE(funct6, vm, rs1, vs2, vd) => mk_vec(match funct6 { FWVF_VMACC => TagVfwmaccVf, FWVF_VNMACC => TagVfwnmaccVf, FWVF_VMSAC => TagVfwmsacVf, FWVF_VNMSAC => TagVfwnmsacVf }, CatVecCompute,
      zeros(), fregidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    FWFTYPE(funct6, vm, vs2, rs1, vd) => mk_vec(match funct6 { FWF_VADD => TagVfwaddWf, FWF_VSUB => TagVfwsubWf }, CatVecCompute,
      zeros(), fregidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VFMERGE(vs2, rs1, vd) => mk_vec(TagVfmergeVfm, CatVecCompute,
      zeros(), fregidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), false, 0x00),
    VFMV(rs1, vd) => mk_vec(TagVfmvVf, CatVecCompute,
      zeros(), fregidx_num(rs1), 0, vregidx_num(vd), 0, zeros(), true, 0x00),
    VFMVSF(rs1, vd) => mk_vec(TagVfmvSf, CatVecCompute,
      zeros(), fregidx_num(rs1), 0, vregidx_num(vd), 0, zeros(), true, 0x00),
    RFVVTYPE(funct6, vm, vs2, vs1, vd) => mk_vec(match funct6 { FVV_VFREDOSUM => TagVfredosumVs, FVV_VFREDUSUM => TagVfredusumVs, FVV_VFREDMAX => TagVfredmaxVs, FVV_VFREDMIN => TagVfredminVs }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    RFWVVTYPE(funct6, vm, vs2, vs1, vd) => mk_vec(match funct6 { FVV_VFWREDOSUM => TagVfwredosumVs, FVV_VFWREDUSUM => TagVfwredusumVs }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    FVVMTYPE(funct6, vm, vs2, vs1, vd) => mk_vec(match funct6 { FVVM_VMFEQ => TagVmfeqVv, FVVM_VMFLE => TagVmfleVv, FVVM_VMFLT => TagVmfltVv, FVVM_VMFNE => TagVmfneVv }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    FVFMTYPE(funct6, vm, vs2, rs1, vd) => mk_vec(match funct6 { VFM_VMFEQ => TagVmfeqVf, VFM_VMFLE => TagVmfleVf, VFM_VMFLT => TagVmfltVf, VFM_VMFNE => TagVmfneVf, VFM_VMFGT => TagVmfgtVf, VFM_VMFGE => TagVmfgeVf }, CatVecCompute,
      zeros(), fregidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    MMTYPE(funct6, vs2, vs1, vd) => mk_vec(match funct6 { MM_VMAND => TagVmandMm, MM_VMNAND => TagVmnandMm, MM_VMANDN => TagVmandnMm, MM_VMXOR => TagVmxorMm, MM_VMOR => TagVmorMm, MM_VMNOR => TagVmnorMm, MM_VMORN => TagVmornMm, MM_VMXNOR => TagVmxnorMm }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), true, 0x00),
    VCPOP_M(vm, vs2, rd) => mk_vec(TagVcpopM, CatVecExtract,
      zeros(), 0, vregidx_num(vs2), regidx_num(rd), 0, zeros(), bit_to_bool(vm), 0x00),
    VFIRST_M(vm, vs2, rd) => mk_vec(TagVfirstM, CatVecExtract,
      zeros(), 0, vregidx_num(vs2), regidx_num(rd), 0, zeros(), bit_to_bool(vm), 0x00),
    VMSBF_M(vm, vs2, vd) => mk_vec(TagVmsbfM, CatVecCompute,
      zeros(), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VMSIF_M(vm, vs2, vd) => mk_vec(TagVmsifM, CatVecCompute,
      zeros(), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VMSOF_M(vm, vs2, vd) => mk_vec(TagVmsofM, CatVecCompute,
      zeros(), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VIOTA_M(vm, vs2, vd) => mk_vec(TagViotaM, CatVecCompute,
      zeros(), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VID_V(vm, vd) => mk_vec(TagVidV, CatVecCompute,
      zeros(), 0, 0, vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VLSEGTYPE(nf, vm, rs1, width, vd) => mk_vec(TagVlseg, CatVecLoad,
      zeros(), regidx_num(rs1), 0, vregidx_num(vd), 0, vlewidth_bytes(width), bit_to_bool(vm), nf_bits(nf)),
    VLSEGFFTYPE(nf, vm, rs1, width, vd) => mk_vec(TagVlsegff, CatVecLoad,
      zeros(), regidx_num(rs1), 0, vregidx_num(vd), 0, vlewidth_bytes(width), bit_to_bool(vm), nf_bits(nf)),
    VSSEGTYPE(nf, vm, rs1, width, vs3) => mk_vec(TagVsseg, CatVecStore,
      zeros(), regidx_num(rs1), 0, 0, vregidx_num(vs3), vlewidth_bytes(width), bit_to_bool(vm), nf_bits(nf)),
    VLSSEGTYPE(nf, vm, rs2, rs1, width, vd) => mk_vec(TagVlsseg, CatVecLoad,
      zeros(), regidx_num(rs1), regidx_num(rs2), vregidx_num(vd), 0, vlewidth_bytes(width), bit_to_bool(vm), nf_bits(nf)),
    VSSSEGTYPE(nf, vm, rs2, rs1, width, vs3) => mk_vec(TagVssseg, CatVecStore,
      zeros(), regidx_num(rs1), regidx_num(rs2), 0, vregidx_num(vs3), vlewidth_bytes(width), bit_to_bool(vm), nf_bits(nf)),
    VLXSEGTYPE(nf, vm, vs2, rs1, width, vd, mop) => mk_vec(match mop { INDEXED_UNORDERED => TagVluxseg, INDEXED_ORDERED => TagVloxseg }, CatVecLoad,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, vlewidth_bytes(width), bit_to_bool(vm), nf_bits(nf)),
    VSXSEGTYPE(nf, vm, vs2, rs1, width, vs3, mop) => mk_vec(match mop { INDEXED_UNORDERED => TagVsuxseg, INDEXED_ORDERED => TagVsoxseg }, CatVecStore,
      zeros(), regidx_num(rs1), vregidx_num(vs2), 0, vregidx_num(vs3), vlewidth_bytes(width), bit_to_bool(vm), nf_bits(nf)),
    VLRETYPE(nf, rs1, width, vd) => mk_vec(TagVlre, CatVecLoad,
      zeros(), regidx_num(rs1), 0, vregidx_num(vd), 0, vlewidth_bytes(width), true, nf_bits(nf)),
    VSRETYPE(nf, rs1, vs3) => mk_vec(TagVsre, CatVecStore,
      zeros(), regidx_num(rs1), 0, 0, vregidx_num(vs3), zeros(), true, nf_bits(nf)),
    VMTYPE(rs1, vd_or_vs3, VLM) => mk_vec(TagVlm, CatVecLoad,
      zeros(), regidx_num(rs1), 0, vregidx_num(vd_or_vs3), 0,
      0x01, true, 0x01),
    VMTYPE(rs1, vd_or_vs3, VSM) => mk_vec(TagVsm, CatVecStore,
      zeros(), regidx_num(rs1), 0, 0, vregidx_num(vd_or_vs3),
      0x01, true, 0x01),
    RIVVTYPE(funct6, vm, vs2, vs1, vd) => mk_vec(match funct6 { IVV_VWREDSUMU => TagVwredsumuVs, IVV_VWREDSUM => TagVwredsumVs }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    RMVVTYPE(funct6, vm, vs2, vs1, vd) => mk_vec(match funct6 { MVV_VREDSUM => TagVredsumVs, MVV_VREDAND => TagVredandVs, MVV_VREDOR => TagVredorVs, MVV_VREDXOR => TagVredxorVs, MVV_VREDMINU => TagVredminuVs, MVV_VREDMIN => TagVredminVs, MVV_VREDMAXU => TagVredmaxuVs, MVV_VREDMAX => TagVredmaxVs }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VVMTYPE(funct6, vs2, vs1, vd) => mk_vec(match funct6 { VVM_VMADC => TagVmadcVvm, VVM_VMSBC => TagVmsbcVvm }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), false, 0x00),
    VVMCTYPE(funct6, vs2, vs1, vd) => mk_vec(match funct6 { VVMC_VMADC => TagVmadcVv, VVMC_VMSBC => TagVmsbcVv }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), true, 0x00),
    VVMSTYPE(funct6, vs2, vs1, vd) => mk_vec(match funct6 { VVMS_VADC => TagVadcVvm, VVMS_VSBC => TagVsbcVvm }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), false, 0x00),
    VVCMPTYPE(funct6, vm, vs2, vs1, vd) => mk_vec(match funct6 { VVCMP_VMSEQ => TagVmseqVv, VVCMP_VMSNE => TagVmsneVv, VVCMP_VMSLTU => TagVmsltuVv, VVCMP_VMSLT => TagVmsltVv, VVCMP_VMSLEU => TagVmsleuVv, VVCMP_VMSLE => TagVmsleVv }, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VXMTYPE(funct6, vs2, rs1, vd) => mk_vec(match funct6 { VXM_VMADC => TagVmadcVxm, VXM_VMSBC => TagVmsbcVxm }, CatVecCompute,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), false, 0x00),
    VXMCTYPE(funct6, vs2, rs1, vd) => mk_vec(match funct6 { VXMC_VMADC => TagVmadcVx, VXMC_VMSBC => TagVmsbcVx }, CatVecCompute,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), true, 0x00),
    VXMSTYPE(funct6, vs2, rs1, vd) => mk_vec(match funct6 { VXMS_VADC => TagVadcVxm, VXMS_VSBC => TagVsbcVxm }, CatVecCompute,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), false, 0x00),
    VXCMPTYPE(funct6, vm, vs2, rs1, vd) => mk_vec(match funct6 { VXCMP_VMSEQ => TagVmseqVx, VXCMP_VMSNE => TagVmsneVx, VXCMP_VMSLTU => TagVmsltuVx, VXCMP_VMSLT => TagVmsltVx, VXCMP_VMSLEU => TagVmsleuVx, VXCMP_VMSLE => TagVmsleVx, VXCMP_VMSGTU => TagVmsgtuVx, VXCMP_VMSGT => TagVmsgtVx }, CatVecCompute,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VIMTYPE(funct6, vs2, simm, vd) => mk_vec(match funct6 { VIM_VMADC => TagVmadcVim }, CatVecCompute,
      sign_extend(simm), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), false, 0x00),
    VIMCTYPE(funct6, vs2, simm, vd) => mk_vec(match funct6 { VIMC_VMADC => TagVmadcVi }, CatVecCompute,
      sign_extend(simm), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), true, 0x00),
    VIMSTYPE(funct6, vs2, simm, vd) => mk_vec(match funct6 { VIMS_VADC => TagVadcVim }, CatVecCompute,
      sign_extend(simm), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), false, 0x00),
    VICMPTYPE(funct6, vm, vs2, simm, vd) => mk_vec(match funct6 { VICMP_VMSEQ => TagVmseqVi, VICMP_VMSNE => TagVmsneVi, VICMP_VMSLEU => TagVmsleuVi, VICMP_VMSLE => TagVmsleVi, VICMP_VMSGTU => TagVmsgtuVi, VICMP_VMSGT => TagVmsgtVi }, CatVecCompute,
      sign_extend(simm), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VSETVLI(vtr, ma, ta, sew, lmul, rs1, rd) => mk_vec(TagVsetvli, CatVecConfig,
      zero_extend(0b0 @ vtr @ ma @ ta @ sew @ lmul), regidx_num(rs1), 0, regidx_num(rd), 0, zeros(), true, 0x00),
    VSETVL(rs2, rs1, rd) => mk_vec(TagVsetvl, CatVecConfig,
      zeros(), regidx_num(rs1), regidx_num(rs2), regidx_num(rd), 0, zeros(), true, 0x00),
    VSETIVLI(vtr, ma, ta, sew, lmul, uimm, rd) => mk_vec(TagVsetivli, CatVecConfig,
      zero_extend(vtr[1..0] @ ma @ ta @ sew @ lmul), unsigned(uimm), 0, regidx_num(rd), 0, zeros(), true, 0x00),
    VANDN_VV(vm, vs1, vs2, vd) => mk_vec(TagVandnVv, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VWSLL_VV(vm, vs2, vs1, vd) => mk_vec(TagVwsllVv, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VWSLL_VX(vm, vs2, rs1, vd) => mk_vec(TagVwsllVx, CatVecCompute,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VWSLL_VI(vm, vs2, uimm, vd) => mk_vec(TagVwsllVi, CatVecCompute,
      zero_extend(uimm), 0, vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VCLMUL_VV(vm, vs2, vs1, vd) => mk_vec(TagVclmulVv, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VCLMULH_VV(vm, vs2, vs1, vd) => mk_vec(TagVclmulhVv, CatVecCompute,
      zeros(), vregidx_num(vs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VANDN_VX(vm, vs2, rs1, vd) => mk_vec(TagVandnVx, CatVecCompute,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VCLMUL_VX(vm, vs2, rs1, vd) => mk_vec(TagVclmulVx, CatVecCompute,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    VCLMULH_VX(vm, vs2, rs1, vd) => mk_vec(TagVclmulhVx, CatVecCompute,
      zeros(), regidx_num(rs1), vregidx_num(vs2), vregidx_num(vd), 0, zeros(), bit_to_bool(vm), 0x00),
    ILLEGAL(_) => illegal_decoded(false),
    _ => non_admitted(false)
  }

$[nova {"category" = "DECODE", "classes" = 726}]
function decode_snapshot(word : bits(32), rv_type : bits(8),
                         enable_zcd : bool, enables : Enables) -> Decoded =
  if word[1..0] != 0b11
  then snapshot_compressed(word[15..0])
  else snapshot_word(word)

/* Enables snapshot for the Nova config (sail/config), with the two
   runtime decode parameters applied: rv_type 1=RV64 / 0=RV32 sets
   xlen, enable_zcd=false clears zcd (and zcf, already off) and
   sets cur.zcmp/cur.zcmt so the shared c.fsdsp space decodes as
   cm.* (P5 selector); enable_zcd=true is the Zcd world.
   cur.smrnmi is on (config-supported, no dynamic gate). cur mirrors currentlyEnabled with misa bits on and FS/VS enabled:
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
      zcd = enable_zcd, zcf = rv_type == 0x00 & enable_zcd, zcmop = true,
      zcmp = not(enable_zcd), zcmt = not(enable_zcd), zba = true,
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
      smrnmi = true, smmpm = false, smnpm = false, ss1p12 = true, ss1p13 = true,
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
      zvfhmin = true, zvbb = true, zvbc = true, zvkb = true,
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
      zcd = true, zcf = false, zcmop = true, zcmp = true, zcmt = true, zba = false,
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
      smrnmi = true, smmpm = false, smnpm = false, ss1p12 = true, ss1p13 = true,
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
      zvfhmin = true, zvbb = true, zvbc = true, zvkb = false,
      zvkg = false, zvkn = false, zvknc = false, zvkned = false,
      zvkng = false, zvknha = false, zvknhb = false, zvks = false,
      zvksc = false, zvksed = false, zvksg = false, zvksh = false,
      zvkt = false, zvabd = false, zvfbfmin = false, zvfbfwma = false,
      zvl32b = true, zvl64b = true, zvl128b = true, zvl256b = false,
      zvl512b = false, zvl1024b = false, zvl2048b = false, zvl4096b = false,
      zvl8192b = false, zvl16384b = false, zvl32768b = false, zvl65536b = false
    }
  }

$[nova {"category" = "DECODE", "classes" = 726}]
function decode(word : bits(32), rv_type : bits(8),
                enable_zcd : bool) -> Decoded =
  decode_snapshot(word, rv_type, enable_zcd,
                  nova_enables(rv_type, enable_zcd))
