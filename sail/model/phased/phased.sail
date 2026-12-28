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
  TagXperm4, TagXperm8, TagMopRr,
  /* INT_ALU_RI (49) */
  TagAddi, TagAddiw, TagAes64im, TagAes64ks1i, TagAndi, TagBclri,
  TagBexti, TagBinvi, TagBseti, TagCAddi, TagCAddi16sp, TagCAddi4spn,
  TagCAddiw, TagCAndi, TagCSlli, TagCSrai, TagCSrli, TagClzw,
  TagCpopw, TagCtzw, TagOrcB, TagOri, TagOriHint, TagRori,
  TagRoriw, TagSha256sig0, TagSha256sig1, TagSha256sum0, TagSha256sum1, TagSha512sig0,
  TagSha512sig1, TagSha512sum0, TagSha512sum1, TagSlli, TagSlliUw, TagSlliw,
  TagSlti, TagSltiu, TagSm3p0, TagSm3p1, TagSrai, TagSraiw,
  TagSrli, TagSrliw, TagUnzip, TagXori, TagZip, TagMopR, TagCMop,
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
  TagCJr,
  /* LSU_INT_LOAD (26) */
  TagCLbu, TagCLd, TagCLdsp, TagCLh, TagCLhu, TagCLw, TagCLwsp,
  TagHlvB, TagHlvBu, TagHlvD, TagHlvH, TagHlvHu, TagHlvW, TagHlvWu,
  TagHlvxHu, TagHlvxWu, TagLb, TagLbu, TagLd, TagLh, TagLhu, TagLw,
  TagLwu, TagPrefetchI, TagPrefetchR, TagPrefetchW,
  /* LSU_INT_STORE (18) */
  TagCSb, TagCSd, TagCSdsp, TagCSh, TagCSw, TagCSwsp,
  TagCboClean, TagCboFlush, TagCboInval, TagCboZero,
  TagHsvB, TagHsvD, TagHsvH, TagHsvW, TagSb, TagSd, TagSh, TagSw,
  /* LSU_FLOAT_LOAD (7); c.flw/c.flwsp are Zcf (RV32 only, P5) */
  TagCFld, TagCFldsp, TagCFlw, TagCFlwsp, TagFld, TagFlh, TagFlw,
  /* LSU_FLOAT_STORE (7); c.fsw/c.fswsp are Zcf (RV32 only, P5) */
  TagCFsd, TagCFsdsp, TagCFsw, TagCFswsp, TagFsd, TagFsh, TagFsw,
  /* LSU_ATOMIC (18) */
  TagAmoaddD, TagAmoaddW, TagAmoandD, TagAmoandW, TagAmomaxD, TagAmomaxW,
  TagAmomaxuD, TagAmomaxuW, TagAmominD, TagAmominW, TagAmominuD,
  TagAmominuW, TagAmoorD, TagAmoorW, TagAmoswapD, TagAmoswapW,
  TagAmoxorD, TagAmoxorW,
  /* LSU_LR_SC (4) */
  TagLrD, TagLrW, TagScD, TagScW,
  /* CSR (6) */
  TagCsrrc, TagCsrrci, TagCsrrs, TagCsrrsi, TagCsrrw, TagCsrrwi,
  /* SYSTEM_FENCE (1), SYSTEM_FENCE_I (1) */
  TagFence, TagFenceI,
  /* SYSTEM_PRIV (15); mnret is Smrnmi (P5), pyisa sinval_vvma is Sail SINVAL_VMA */
  TagCEbreak, TagEbreak, TagEcall, TagHfenceGvma, TagHfenceVvma,
  TagHinvalGvma, TagHinvalVvma, TagMnret, TagMret, TagSfenceInvalIr,
  TagSfenceVma, TagSfenceWInval, TagSinvalVma, TagSret, TagWfi,
  /* FPU_RR (34) */
  TagFaddH, TagFsubH, TagFmulH, TagFdivH, TagFaddS, TagFsubS,
  TagFmulS, TagFdivS, TagFaddD, TagFsubD, TagFmulD, TagFdivD,
  TagFsgnjH, TagFsgnjnH, TagFsgnjxH, TagFminH, TagFmaxH, TagFsgnjS,
  TagFsgnjnS, TagFsgnjxS, TagFminS, TagFmaxS, TagFsgnjD, TagFsgnjnD,
  TagFsgnjxD, TagFminD, TagFmaxD, TagFminmH, TagFmaxmH, TagFminmS,
  TagFmaxmS, TagFminmD, TagFmaxmD, TagFmvpDX,
  /* FPU_RI (15) */
  TagFsqrtH, TagFsqrtS, TagFsqrtD, TagFcvtDH, TagFcvtDS, TagFcvtHD,
  TagFcvtHS, TagFcvtSD, TagFcvtSH, TagFroundH, TagFroundnxH, TagFroundS,
  TagFroundnxS, TagFroundD, TagFroundnxD,
  /* FPU_FMA (12) */
  TagFmaddH, TagFmsubH, TagFnmaddH, TagFnmsubH, TagFmaddS, TagFmsubS,
  TagFnmaddS, TagFnmsubS, TagFmaddD, TagFmsubD, TagFnmaddD, TagFnmsubD,
  /* FPU_COMPARE (15) */
  TagFeqH, TagFltH, TagFleH, TagFeqS, TagFltS, TagFleS,
  TagFeqD, TagFltD, TagFleD, TagFleqH, TagFltqH, TagFleqS,
  TagFltqS, TagFleqD, TagFltqD,
  /* FPU_FLOAT_TO_INT (20) */
  TagFclassH, TagFclassS, TagFclassD, TagFcvtWH, TagFcvtWuH, TagFcvtLH,
  TagFcvtLuH, TagFcvtWS, TagFcvtWuS, TagFcvtLS, TagFcvtLuS, TagFcvtWD,
  TagFcvtWuD, TagFcvtLD, TagFcvtLuD, TagFcvtmodWD, TagFmvXD, TagFmvXH,
  TagFmvXW, TagFmvhXD,
  /* FPU_INT_TO_FLOAT (15) */
  TagFcvtHW, TagFcvtHWu, TagFcvtHL, TagFcvtHLu, TagFcvtSW, TagFcvtSWu,
  TagFcvtSL, TagFcvtSLu, TagFcvtDW, TagFcvtDWu, TagFcvtDL, TagFcvtDLu,
  TagFmvDX, TagFmvHX, TagFmvWX,
  /* FPU_FLI (3) */
  TagFliD, TagFliH, TagFliS,
  /* CatVecCompute (316; last nine are the P5 Zvbb/Zvbc restore) */
  TagVaddVv, TagVsubVv, TagVminuVv, TagVminVv, TagVmaxuVv, TagVmaxVv,
  TagVandVv, TagVorVv, TagVxorVv, TagVrgatherVv, TagVrgatherei16Vv, TagVsadduVv,
  TagVsaddVv, TagVssubuVv, TagVssubVv, TagVsllVv, TagVsmulVv, TagVsrlVv,
  TagVsraVv, TagVssrlVv, TagVssraVv, TagVnsrlWv, TagVnsraWv, TagVnclipuWv,
  TagVnclipWv, TagVmergeVvm, TagVmvVv, TagVaddVx, TagVsubVx, TagVrsubVx,
  TagVminuVx, TagVminVx, TagVmaxuVx, TagVmaxVx, TagVandVx, TagVorVx,
  TagVxorVx, TagVsadduVx, TagVsaddVx, TagVssubuVx, TagVssubVx, TagVsllVx,
  TagVsmulVx, TagVsrlVx, TagVsraVx, TagVssrlVx, TagVssraVx, TagVnsrlWx,
  TagVnsraWx, TagVnclipuWx, TagVnclipWx, TagVslideupVx, TagVslidedownVx, TagVrgatherVx,
  TagVmergeVxm, TagVmvVx, TagVaddVi, TagVrsubVi, TagVandVi, TagVorVi,
  TagVxorVi, TagVsadduVi, TagVsaddVi, TagVsllVi, TagVsrlVi, TagVsraVi,
  TagVssrlVi, TagVssraVi, TagVnsrlWi, TagVnsraWi, TagVnclipuWi, TagVnclipWi,
  TagVslideupVi, TagVslidedownVi, TagVrgatherVi, TagVmergeVim, TagVmvVi, TagVmvNrV,
  TagVaadduVv, TagVaaddVv, TagVasubuVv, TagVasubVv, TagVmulVv, TagVmulhVv,
  TagVmulhuVv, TagVmulhsuVv, TagVdivuVv, TagVdivVv, TagVremuVv, TagVremVv,
  TagVmaccVv, TagVnmsacVv, TagVmaddVv, TagVnmsubVv, TagVwaddVv, TagVwsubVv,
  TagVwadduVv, TagVwsubuVv, TagVwmulVv, TagVwmuluVv, TagVwmulsuVv, TagVwaddWv,
  TagVwsubWv, TagVwadduWv, TagVwsubuWv, TagVwmaccuVv, TagVwmaccVv, TagVwmaccsuVv,
  TagVzextVf2, TagVsextVf2, TagVzextVf4, TagVsextVf4, TagVzextVf8, TagVsextVf8,
  TagVcompressVm, TagVaadduVx, TagVaaddVx, TagVasubuVx, TagVasubVx, TagVslide1upVx,
  TagVslide1downVx, TagVmulVx, TagVmulhVx, TagVmulhuVx, TagVmulhsuVx, TagVdivuVx,
  TagVdivVx, TagVremuVx, TagVremVx, TagVmaccVx, TagVnmsacVx, TagVmaddVx,
  TagVnmsubVx, TagVwaddVx, TagVwsubVx, TagVwadduVx, TagVwsubuVx, TagVwmulVx,
  TagVwmuluVx, TagVwmulsuVx, TagVwaddWx, TagVwsubWx, TagVwadduWx, TagVwsubuWx,
  TagVwmaccuVx, TagVwmaccVx, TagVwmaccusVx, TagVwmaccsuVx, TagVmvSx, TagVfaddVv,
  TagVfsubVv, TagVfminVv, TagVfmaxVv, TagVfsgnjVv, TagVfsgnjnVv, TagVfsgnjxVv,
  TagVfdivVv, TagVfmulVv, TagVfmaddVv, TagVfnmaddVv, TagVfmsubVv, TagVfnmsubVv,
  TagVfmaccVv, TagVfnmaccVv, TagVfmsacVv, TagVfnmsacVv, TagVfwaddVv, TagVfwsubVv,
  TagVfwmulVv, TagVfwmaccVv, TagVfwnmaccVv, TagVfwmsacVv, TagVfwnmsacVv, TagVfwaddWv,
  TagVfwsubWv, TagVfcvtXuFV, TagVfcvtXFV, TagVfcvtFXuV, TagVfcvtFXV, TagVfcvtRtzXuFV,
  TagVfcvtRtzXFV, TagVfwcvtXuFV, TagVfwcvtXFV, TagVfwcvtFXuV, TagVfwcvtFXV, TagVfwcvtFFV,
  TagVfwcvtRtzXuFV, TagVfwcvtRtzXFV, TagVfncvtXuFV, TagVfncvtXFV, TagVfncvtFXuV, TagVfncvtFXV,
  TagVfncvtFFV, TagVfncvtRodFFV, TagVfncvtRtzXuFV, TagVfncvtRtzXFV, TagVfsqrtV, TagVfrsqrt7V,
  TagVfrec7V, TagVfclassV, TagVfaddVf, TagVfsubVf, TagVfminVf, TagVfmaxVf,
  TagVfsgnjVf, TagVfsgnjnVf, TagVfsgnjxVf, TagVfdivVf, TagVfrdivVf, TagVfmulVf,
  TagVfrsubVf, TagVfslide1upVf, TagVfslide1downVf, TagVfmaddVf, TagVfnmaddVf, TagVfmsubVf,
  TagVfnmsubVf, TagVfmaccVf, TagVfnmaccVf, TagVfmsacVf, TagVfnmsacVf, TagVfwaddVf,
  TagVfwsubVf, TagVfwmulVf, TagVfwmaccVf, TagVfwnmaccVf, TagVfwmsacVf, TagVfwnmsacVf,
  TagVfwaddWf, TagVfwsubWf, TagVfmergeVfm, TagVfmvVf, TagVfmvSf, TagVfredosumVs,
  TagVfredusumVs, TagVfredmaxVs, TagVfredminVs, TagVfwredosumVs, TagVfwredusumVs, TagVmfeqVv,
  TagVmfleVv, TagVmfltVv, TagVmfneVv, TagVmfeqVf, TagVmfleVf, TagVmfltVf,
  TagVmfneVf, TagVmfgtVf, TagVmfgeVf, TagVmandMm, TagVmnandMm, TagVmandnMm,
  TagVmxorMm, TagVmorMm, TagVmnorMm, TagVmornMm, TagVmxnorMm, TagVmsbfM,
  TagVmsifM, TagVmsofM, TagViotaM, TagVidV, TagVwredsumuVs, TagVwredsumVs,
  TagVredsumVs, TagVredandVs, TagVredorVs, TagVredxorVs, TagVredminuVs, TagVredminVs,
  TagVredmaxuVs, TagVredmaxVs, TagVmadcVvm, TagVmsbcVvm, TagVmadcVv, TagVmsbcVv,
  TagVadcVvm, TagVsbcVvm, TagVmseqVv, TagVmsneVv, TagVmsltuVv, TagVmsltVv,
  TagVmsleuVv, TagVmsleVv, TagVmadcVxm, TagVmsbcVxm, TagVmadcVx, TagVmsbcVx,
  TagVadcVxm, TagVsbcVxm, TagVmseqVx, TagVmsneVx, TagVmsltuVx, TagVmsltVx,
  TagVmsleuVx, TagVmsleVx, TagVmsgtuVx, TagVmsgtVx, TagVmadcVim, TagVmadcVi,
  TagVadcVim, TagVmseqVi, TagVmsneVi, TagVmsleuVi, TagVmsleVi, TagVmsgtuVi,
  TagVmsgtVi,
  TagVandnVv, TagVwsllVv, TagVwsllVx, TagVwsllVi,
  TagVclmulVv, TagVclmulhVv,
  TagVandnVx, TagVclmulVx, TagVclmulhVx,
  /* CatVecExtract (4) */
  TagVmvXs, TagVfmvFs, TagVcpopM, TagVfirstM,
  /* CatVecLoad (7) */
  TagVlseg, TagVlsegff, TagVlsseg, TagVluxseg, TagVloxseg, TagVlre,
  TagVlm,
  /* CatVecStore (6) */
  TagVsseg, TagVssseg, TagVsuxseg, TagVsoxseg, TagVsre, TagVsm,
  /* CatVecConfig (3) */
  TagVsetvli, TagVsetvl, TagVsetivli,
  /* ZCMP_STACK (4), ZCMP_MV (2): Nova P5 scalar fringe */
  TagCmPush, TagCmPop, TagCmPopret, TagCmPopretz,
  TagCmMva01s, TagCmMvsa01,
  /* PSEUDO_OP (1): gem5 M5Op, decode-only pseudo tag (P5) */
  TagM5Op
}

enum Category = {
  CatIntAluRr, CatIntAluRi, CatLuiAuipc, CatIntAluCmMv, CatBranch,
  CatJumpJal, CatJumpJalr, CatJumpCj, CatJumpCjr,
  CatLsuIntLoad, CatLsuIntStore, CatLsuFloatLoad, CatLsuFloatStore,
  CatLsuAtomic, CatLsuLrSc, CatCsr, CatSystemFence, CatSystemFenceI,
  CatSystemPriv,
  CatFpuRr, CatFpuRi, CatFpuFma, CatFpuCompare, CatFpuFloatToInt,
  CatFpuIntToFloat, CatFpuFli,
  CatVecCompute, CatVecExtract, CatVecLoad, CatVecStore,
  CatVecConfig, CatZcmpStack, CatZcmpMv, CatPseudoOp, CatUnknown
}

enum Priv = { PrivU, PrivS, PrivM, PrivVu, PrivVs }

struct GuestFault = { tval : bits(64), tval2 : bits(64) }

union Fault = {
  IllegalInst : unit,
  VirtualInst : unit,
  Breakpoint : bits(64),
  EnvCall : Priv,
  LoadMisaligned : bits(64), LoadAccess : bits(64),
  LoadPage : bits(64), LoadGuestPage : GuestFault,
  StoreMisaligned : bits(64), StoreAccess : bits(64),
  StorePage : bits(64), StoreGuestPage : GuestFault,
  SamoMisaligned : bits(64), SamoAccess : bits(64),
  SamoPage : bits(64), SamoGuestPage : GuestFault,
  Uncovered : Tag
}

enum DecodeStatus = { DecodeAdmitted, DecodeNonAdmitted, DecodeIllegal }

/* Extension-enable snapshot: every currentlyEnabled query in sliced
   code is lowered by the sail-rust backend to `enables.cur.<ext>` and
   every hartSupports query to `enables.hs.<ext>` (primitive-cut
   substitution); an extension with no field here is a backend lint
   error, never a silent default. `cur` is the dynamic currentlyEnabled
   snapshot: the owner derives it per call from misa / mstatus.FS /
   mstatus.VS / envcfg state (an extension can be hart-supported yet
   currently disabled). `hs` is the static hartSupports (config) set.
   The two are split because CSR legality distinguishes them (e.g.
   Zaamo/Zalrsc/Zba are currentlyEnabled via A/B while hartSupports is
   config-off; Ziccamoc requires Zacas). xlen/sew/vm are decode
   parameters carried alongside. `zcd`/`zcf` encode the pyisa
   enable_zcd switch; see phased_decode.sail. */
struct ExtSet = {
  m : bool, a : bool, f : bool, d : bool, c : bool, b : bool,
  v : bool, s : bool, u : bool, h : bool, zca : bool, zcb : bool,
  zcd : bool, zcf : bool, zcmop : bool, zcmp : bool, zcmt : bool, zba : bool, zbb : bool, zbc : bool,
  zbs : bool, zbkb : bool, zbkc : bool, zbkx : bool, zkne : bool, zknd : bool,
  zknh : bool, zksed : bool, zksh : bool, zicond : bool, zicsr : bool, zifencei : bool,
  zimop : bool, zfa : bool, zfh : bool, zfhmin : bool, zfbfmin : bool, zfinx : bool, zdinx : bool,
  zhinx : bool, zhinxmin : bool, zicbom : bool,
  zicbop : bool, zicboz : bool, zicfilp : bool, zicfiss : bool, zmmul : bool, zaamo : bool,
  zabha : bool, zacas : bool, zalrsc : bool, za64rs : bool, za128rs : bool, zama16b : bool,
  ziccamoa : bool, ziccamoc : bool, ziccrse : bool, ziccif : bool, zicclsm : bool, zic64b : bool,
  zkt : bool, zkr : bool, sdtrig : bool, smstateen : bool, ssstateen : bool, smcsrind : bool,
  sscsrind : bool, sha : bool, shcounterenw : bool, shgatpa : bool, shlcofideleg : bool, shtvala : bool,
  shvsatpa : bool, shvstvala : bool, shvstvecd : bool, smcdeleg : bool, smcntrpmf : bool, smdbltrp : bool, smrnmi : bool,
  smmpm : bool, smnpm : bool, ss1p12 : bool, ss1p13 : bool, ssccfg : bool, ssccptr : bool,
  sscofpmf : bool, sscounterenw : bool, ssdbltrp : bool, ssnpm : bool, sspm : bool, ssqosid : bool,
  ssstrict : bool, sstc : bool, sstvala : bool, sstvecd : bool, ssu64xl : bool, supm : bool,
  sv32 : bool, sv39 : bool, sv48 : bool, sv57 : bool, svade : bool, svadu : bool,
  svbare : bool, svinval : bool, svnapot : bool, svpbmt : bool, svrsw60t59b : bool, svukte : bool,
  svvptc : bool, zawrs : bool, zibi : bool, zicntr : bool, zihintntl : bool, zihintpause : bool,
  zihpm : bool, zilx : bool, zve32f : bool, zve32x : bool, zve64d : bool, zve64f : bool,
  zve64x : bool, zvfh : bool, zvfhmin : bool, zvbb : bool, zvbc : bool, zvkb : bool,
  zvkg : bool, zvkn : bool, zvknc : bool, zvkned : bool, zvkng : bool, zvknha : bool,
  zvknhb : bool, zvks : bool, zvksc : bool, zvksed : bool, zvksg : bool, zvksh : bool,
  zvkt : bool, zvabd : bool, zvfbfmin : bool, zvfbfwma : bool, zvl32b : bool, zvl64b : bool,
  zvl128b : bool, zvl256b : bool, zvl512b : bool, zvl1024b : bool, zvl2048b : bool, zvl4096b : bool,
  zvl8192b : bool, zvl16384b : bool, zvl32768b : bool, zvl65536b : bool
}

struct Enables = {
  xlen : range(32, 64), sew : range(8, 64), vm : bool,
  cur : ExtSet, hs : ExtSet
}

struct Decoded = {
  tag : Tag, category : Category, status : DecodeStatus,
  imm : bits(64),
  rs1 : range(0, 31), rs2 : range(0, 31), rd : range(0, 31),
  rs3 : range(0, 31),
  mem_size : bits(8), is_compressed : bool,
  aq : bool, rl : bool, tso : bool,
  /* P4-lite vector: vm is the encoding mask bit (true =
     unmasked; true also where no mask bit exists, incl.
     non-vector), nf the memory field count (1..8; 0 =
     not a vector memory form). */
  vm : bool, nf : bits(8)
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
    TagMopRr => OkIntAluRr(struct { result_0 = zeros() }),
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
    /* ori_hint (P5 ruling): distinct tag, not a metadata flag --
       the 919-class universe counts Ori and Ori_hint as separate
       classes, and decode already distinguishes rd=x0 (hint space,
       minus the Zicbop prefetch encodings which take precedence).
       Semantics are ori; the result is discarded because the
       decode snapshot names rd=x0, which is exactly the hint/nop
       architectural behaviour. No separate nop result shape. */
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
    TagMopR => OkIntAluRi(struct { result_0 = zeros() }),
    TagCMop => OkIntAluRi(struct { result_0 = zeros() }),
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
     cm.jalt keeps its JUMP_JALR decode category/tag for class
     accounting but dispatches to compute_table_jump (two-phase
     jvt table load, P5); this entry returns Uncovered for it. */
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
    /* C.J execute is ExecuteAs(JAL(imm, zreg)); cm.jt dispatches
       to compute_table_jump (P5), Uncovered here. */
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

/* ================= P2: LSU/AMO/LR-SC/CSR/SYSTEM effects =================
   Two-phase memory: the request phase (compute_*) checks encoding /
   enables / EA / size / signed / aq-rl / cbo / prefetch / force-virt /
   effective privilege (MPRV/MPV/SPVP) / FS / TVM / TSR / TW / HU /
   virtual gates and returns a typed effect; the completion transform
   (load_result / amo_result) owns data semantics. Phased does NOT
   fault load/store/AMO misalignment (misaligned flag only; MMU/PMA
   decides), does no translation/PMP/page-fault generation (the MMU
   produces those Fault variants), and does not decide reservation /
   SC success / AMO atomicity (LSQ/cache), fence/TLB execution (CL),
   or trap entry (Commit). LR/SC misalignment is the one exception:
   config pins it to an access fault, raised here (cause 5/7, tval=EA).
   CSR compute reuses check_CSR_result + read_CSR/write_CSR scattered
   clauses additively; the backend register-cuts register reads to
   SysState snapshot fields and writes to the threaded delta. */

struct SysState = {
  priv : Priv, enables : Enables,
  pc : bits(64), next_pc : bits(64), cur_inst : bits(64),
  misa : Misa, mstatus : Mstatus, hstatus : Hstatus, vsstatus : Mstatus,
  menvcfg : MEnvcfg, senvcfg : SEnvcfg, henvcfg : HEnvcfg,
  mseccfg : Seccfg,
  mie : Minterrupts, mip : Minterrupts, hvip : Minterrupts,
  medeleg : Medeleg, mideleg : Minterrupts,
  hedeleg : Medeleg, hideleg : Minterrupts,
  hgeie : bits(64), vsie : bits(64), vsip : bits(64),
  mcounteren : Counteren, scounteren : Counteren, hcounteren : Counteren,
  mcountinhibit : Counterin,
  satp : bits(64), vsatp : bits(64), hgatp : bits(64),
  fcsr : Fcsr, vcsr : Vcsr, vstart : bits(7), vl : bits(8), vtype : Vtype,
  mcycle : bits(64), minstret : bits(64), minstret_increment : bool,
  mhpmcounter : vector(32, bits(64)), mhpmevent : vector(32, bits(64)),
  pmpaddr_n : vector(64, bits(64)), pmpcfg_n : vector(64, bits(8)),
  mscratch : bits(64), sscratch : bits(64), vsscratch : bits(64),
  mepc : bits(64), sepc : bits(64), vsepc : bits(64),
  mcause : Mcause, scause : Mcause, vscause : Mcause,
  mtval : bits(64), stval : bits(64), vstval : bits(64),
  mtval2 : bits(64), htval : bits(64), mtinst : bits(64), htinst : bits(64),
  mtvec : Mtvec, stvec : Mtvec, vstvec : Mtvec,
  mvendorid : bits(32), marchid : bits(64), mimpid : bits(64),
  mhartid : bits(64), mconfigptr : bits(64),
  htimedelta : bits(64), stimecmp : bits(64), vstimecmp : bits(64),
  mstateen0 : Mstateen0, mstateen1 : Mstateen1,
  mstateen2 : Mstateen2, mstateen3 : Mstateen3,
  hstateen0 : Hstateen0, hstateen1 : Hstateen1,
  hstateen2 : Hstateen2, hstateen3 : Hstateen3,
  sstateen0 : Sstateen0, sstateen1 : Sstateen1,
  sstateen2 : Sstateen2, sstateen3 : Sstateen3,
  miselect : bits(64), siselect : bits(64), vsiselect : bits(64),
  mcyclecfg : CountSmcntrpmf, minstretcfg : CountSmcntrpmf,
  tselect : bits(64), tcontrol : TControl,
  mcontext : MContext, scontext : SContext,
  triggers : vector(8, Trigger), tinfos : vector(8, TInfo),
  ssp : bits(64), elp : bits(1),
  platform_pending : bits(64), guest_external : bits(64),
  seed_entropy : bits(16), vmid : bits(14),
  mtime : bits(64), mtimecmp : bits(64),
  /* P5: Zcmt jvt and Smrnmi mn* CSRs, same-named Sail registers
     (extensions/Zcmt, extensions/Smrnmi); compute_csr reads/writes
     them through the snapshot/delta, compute_table_jump reads
     jvt, compute_system_priv mnret reads mnstatus/mnepc. */
  jvt : bits(64), mnscratch : bits(64), mnepc : bits(64),
  mncause : bits(64), mnstatus : bits(64)
}

enum AccessKind = {
  KindLoad, KindStore, KindLoadExecute, KindAtomic,
  KindLoadReserved, KindStoreConditional, KindCbo,
  KindPrefetchI, KindPrefetchR, KindPrefetchW
}

enum CboKind = { CboNone, CboCleanK, CboFlushK, CboInvalK, CboZeroK }

struct LoadRequest = {
  vaddr : bits(64), size : bits(8), signed : bool, kind : AccessKind,
  aq : bool, rl : bool, force_virt : bool, eff_priv : Priv,
  suppress_fault : bool, misaligned : bool
}

struct StoreWrite = {
  vaddr : bits(64), size : bits(8), data : bits(64), kind : AccessKind,
  aq : bool, rl : bool, force_virt : bool, eff_priv : Priv,
  suppress_fault : bool, misaligned : bool, cbo : CboKind
}

enum AmoOp = {
  AmoSwap, AmoAdd, AmoXor, AmoAnd, AmoOr, AmoMin, AmoMax, AmoMinu, AmoMaxu
}

struct AmoEffect = {
  vaddr : bits(64), size : bits(8), op : AmoOp, operand : bits(64),
  aq : bool, rl : bool, eff_priv : Priv, misaligned : bool
}

struct AmoResult = { rd_val : bits(64), mem_val : bits(64) }

union LrScEffect = { LrReq : LoadRequest, ScReq : StoreWrite }

struct CsrEffect = {
  dest_val : bits(64), delta : SysState, csr : bits(12),
  read : bool, write : bool
}

struct FenceEffect = {
  pred : bits(4), succ : bits(4), fm : bits(4), tso : bool
}

enum TlbScope = { TlbS, TlbVs, TlbG }

struct TlbEffect = {
  scope : TlbScope, addr_valid : bool, addr : bits(64),
  asid_valid : bool, asid : bits(16),
  vmid_valid : bool, vmid : bits(14), inval : bool
}

struct ReturnEffect = {
  target : bits(64), new_priv : Priv, delta : SysState
}

struct TrapEffect = {
  target : bits(64), new_priv : Priv, is_supervisor : bool, delta : SysState
}

struct InvalBarrierEffect = { ir : bool }

union SystemEffect = {
  SysFence : FenceEffect, SysFenceI : unit, SysTlbFlush : TlbEffect,
  SysReturn : ReturnEffect, SysWait : unit,
  SysInvalBarrier : InvalBarrierEffect, SysNop : unit
}

struct LsuIntLoadOperands = { src_val_0 : bits(64), imm : bits(64), word : bits(32) }
union LsuIntLoadOutcome = { OkLsuIntLoad : LoadRequest, ErrLsuIntLoad : Fault }
struct LsuIntStoreOperands = { src_val_0 : bits(64), src_val_1 : bits(64), imm : bits(64), word : bits(32) }
union LsuIntStoreOutcome = { OkLsuIntStore : StoreWrite, ErrLsuIntStore : Fault }
struct LsuFloatLoadOperands = { src_val_0 : bits(64), imm : bits(64), word : bits(32) }
union LsuFloatLoadOutcome = { OkLsuFloatLoad : LoadRequest, ErrLsuFloatLoad : Fault }
struct LsuFloatStoreOperands = { src_val_0 : bits(64), src_val_1 : bits(64), imm : bits(64), word : bits(32) }
union LsuFloatStoreOutcome = { OkLsuFloatStore : StoreWrite, ErrLsuFloatStore : Fault }
struct LsuAtomicOperands = { src_val_0 : bits(64), src_val_1 : bits(64), aq : bool, rl : bool, word : bits(32) }
union LsuAtomicOutcome = { OkLsuAtomic : AmoEffect, ErrLsuAtomic : Fault }
struct LsuLrScOperands = { src_val_0 : bits(64), src_val_1 : bits(64), aq : bool, rl : bool, word : bits(32) }
union LsuLrScOutcome = { OkLsuLrSc : LrScEffect, ErrLsuLrSc : Fault }
struct CsrOperands = {
  src_val_0 : bits(64), csr : bits(12),
  rd_is_x0 : bool, rs1_imm_is_zero : bool, word : bits(32)
}
union CsrOutcome = { OkCsr : CsrEffect, ErrCsr : Fault }
struct SystemFenceOperands = { pred : bits(4), succ : bits(4), fm : bits(4), tso : bool, word : bits(32) }
union SystemFenceOutcome = { OkSystemFence : SystemEffect, ErrSystemFence : Fault }
struct SystemFenceIOperands = { word : bits(32) }
union SystemFenceIOutcome = { OkSystemFenceI : SystemEffect, ErrSystemFenceI : Fault }
struct SystemPrivOperands = {
  src_val_0 : bits(64), src_val_1 : bits(64),
  rs1_is_x0 : bool, rs2_is_x0 : bool, pc_val : bits(64), word : bits(32)
}
union SystemPrivOutcome = { OkSystemPriv : SystemEffect, ErrSystemPriv : Fault }
union AmoResultOutcome = { OkAmoResult : AmoResult, ErrAmoResult : Fault }
struct LoadResultVal = { result_0 : bits(64) }
union LoadResultOutcome = { OkLoadResult : LoadResultVal, ErrLoadResult : Fault }
struct FaultCauseVal = { result_0 : bits(64) }
union FaultCauseOutcome = { OkFaultCause : FaultCauseVal, ErrFaultCause : Fault }

function priv_is_virtual(p : Priv) -> bool = p == PrivVu | p == PrivVs

function priv_to_sail(p : Priv) -> Privilege = match p {
  PrivU => User, PrivS => Supervisor, PrivM => Machine,
  PrivVu => VirtualUser, PrivVs => VirtualSupervisor
}

function sail_to_priv(p : Privilege) -> Priv = match p {
  User => PrivU, Supervisor => PrivS, Machine => PrivM,
  VirtualUser => PrivVu, VirtualSupervisor => PrivVs
}

/* Nominal privilege bits + virtual bit to Priv (privLevel_bits). */
function priv_of_bits(nom : bits(2), virt : bool) -> Priv =
  match (nom, virt) {
    (0b00, false) => PrivU, (0b00, true) => PrivVu,
    (0b01, false) => PrivS, (0b01, true) => PrivVs,
    (0b11, _) => PrivM,
    _ => PrivU
  }

function bit_at(x : bits(64), n : range(0, 63)) -> bool = x[n] == 0b1

function set_bit(x : bits(64), n : range(0, 63), v : bool) -> bits(64) =
  if v then x | (zero_extend(0b1) << n)
  else x & ~(zero_extend(0b1) << n)

/* Effective privilege for a data access: MPRV/MPV when in M-mode
   (effectivePrivilege in sys_control.sail; MPV ignored when MPP=3). */
function eff_priv_of(ctx : SysState) -> Priv =
  if ctx.priv == PrivM & bit_at(ctx.mstatus.bits, 17)
  then priv_of_bits(ctx.mstatus.bits[12..11],
                    ctx.mstatus.bits[12..11] != 0b11 &
                    bit_at(ctx.mstatus.bits, 39))
  else ctx.priv

function misaligned_of(vaddr : bits(64), size : bits(8)) -> bool =
  match size {
    0x01 => false,
    0x02 => bit_at(vaddr, 0),
    0x04 => vaddr[1..0] != 0b00,
    0x08 => vaddr[2..0] != 0b000,
    _ => false
  }

/* FS gate: mstatus.FS=0 illegal; in virtual mode vsstatus.FS=0 is a
   virtual-instruction fault. Enables.cur.f is owner-derived from FS,
   this checks the snapshot fields directly. */
function fs_fault(ctx : SysState) -> option(Fault) =
  if ctx.mstatus.bits[14..13] == 0b00 then Some(IllegalInst())
  else if priv_is_virtual(ctx.priv) & ctx.vsstatus.bits[14..13] == 0b00
  then Some(VirtualInst())
  else None()

/* feature_enabled_for_priv (sys_regs.sail) over snapshot envcfg bits. */
function feature_fault(ctx : SysState, m_bit : bool, s_bit : bool,
                       h_bit : bool) -> option(Fault) =
  match ctx.priv {
    PrivM => None(),
    PrivS => if m_bit then None() else Some(IllegalInst()),
    PrivU => if m_bit & (not(ctx.enables.cur.s) | s_bit)
             then None() else Some(IllegalInst()),
    PrivVs => if not(m_bit) then Some(IllegalInst())
              else if not(h_bit) then Some(VirtualInst())
              else None(),
    PrivVu => if not(m_bit) then Some(IllegalInst())
              else if not(h_bit) | not(s_bit) then Some(VirtualInst())
              else None()
  }

function envcfg_bit(x : bits(64), n : range(0, 63)) -> bool = bit_at(x, n)

/* (size, signed) for integer loads; size 0 = not an int-load tag. */
function int_load_info(tag : Tag) -> (bits(8), bool) = match tag {
  TagLb => (0x01, true), TagLbu => (0x01, false),
  TagLh => (0x02, true), TagLhu => (0x02, false),
  TagLw => (0x04, true), TagLwu => (0x04, false),
  TagLd => (0x08, true),
  TagCLbu => (0x01, false), TagCLh => (0x02, true),
  TagCLhu => (0x02, false), TagCLw => (0x04, true),
  TagCLwsp => (0x04, true), TagCLd => (0x08, true),
  TagCLdsp => (0x08, true),
  TagHlvB => (0x01, true), TagHlvBu => (0x01, false),
  TagHlvH => (0x02, true), TagHlvHu => (0x02, false),
  TagHlvW => (0x04, true), TagHlvWu => (0x04, false),
  TagHlvD => (0x08, true),
  TagHlvxHu => (0x02, false), TagHlvxWu => (0x04, false),
  TagPrefetchI => (0x01, false), TagPrefetchR => (0x01, false),
  TagPrefetchW => (0x01, false),
  _ => (0x00, false)
}

function is_hlv(tag : Tag) -> bool = match tag {
  TagHlvB => true, TagHlvBu => true, TagHlvH => true, TagHlvHu => true,
  TagHlvW => true, TagHlvWu => true, TagHlvD => true,
  TagHlvxHu => true, TagHlvxWu => true, _ => false
}

function is_hlvx(tag : Tag) -> bool =
  tag == TagHlvxHu | tag == TagHlvxWu

function is_hsv(tag : Tag) -> bool = match tag {
  TagHsvB => true, TagHsvH => true, TagHsvW => true, TagHsvD => true,
  _ => false
}

/* HLV/HSV gate (hext_insts.sail): virtual mode is a virtual fault,
   U-mode without hstatus.HU is illegal. */
function hlv_hsv_fault(ctx : SysState) -> option(Fault) =
  if priv_is_virtual(ctx.priv) then Some(VirtualInst())
  else if ctx.priv == PrivU & not(bit_at(ctx.hstatus.bits, 9))
  then Some(IllegalInst())
  else None()

function hlv_eff_priv(ctx : SysState) -> Priv =
  if bit_at(ctx.hstatus.bits, 8) then PrivVs else PrivVu

$[nova {"category" = "LSU_INT_LOAD", "classes" = 26}]
function compute_lsu_int_load(tag : Tag, ops : LsuIntLoadOperands,
                              ctx : SysState) -> LsuIntLoadOutcome = {
  let (size, is_signed) = int_load_info(tag);
  let en = ctx.enables.cur;
  let enabled : bool = match tag {
    TagCLbu => en.zcb, TagCLh => en.zcb, TagCLhu => en.zcb,
    TagCLw => en.zca, TagCLwsp => en.zca, TagCLd => en.zca,
    TagCLdsp => en.zca,
    TagPrefetchI => en.zicbop, TagPrefetchR => en.zicbop,
    TagPrefetchW => en.zicbop,
    _ => if is_hlv(tag) then en.h else size != 0x00
  };
  let vaddr = ops.src_val_0 + ops.imm;
  if size == 0x00 then ErrLsuIntLoad(Uncovered(tag))
  else if not(enabled) then ErrLsuIntLoad(IllegalInst())
  else if is_hlv(tag) then
    match hlv_hsv_fault(ctx) {
      Some(f) => ErrLsuIntLoad(f),
      None() => OkLsuIntLoad(struct {
        vaddr = vaddr, size = size, signed = is_signed,
        kind = if is_hlvx(tag) then KindLoadExecute else KindLoad,
        aq = false, rl = false, force_virt = true,
        eff_priv = hlv_eff_priv(ctx), suppress_fault = false,
        misaligned = misaligned_of(vaddr, size) })
    }
  else OkLsuIntLoad(struct {
    vaddr = vaddr, size = size, signed = is_signed,
    kind = match tag {
      TagPrefetchI => KindPrefetchI, TagPrefetchR => KindPrefetchR,
      TagPrefetchW => KindPrefetchW, _ => KindLoad },
    aq = false, rl = false, force_virt = false,
    eff_priv = eff_priv_of(ctx),
    suppress_fault = match tag {
      TagPrefetchI => true, TagPrefetchR => true,
      TagPrefetchW => true, _ => false },
    misaligned = misaligned_of(vaddr, size) })
}

function int_store_size(tag : Tag) -> bits(8) = match tag {
  TagSb => 0x01, TagSh => 0x02, TagSw => 0x04, TagSd => 0x08,
  TagCSb => 0x01, TagCSh => 0x02, TagCSw => 0x04, TagCSwsp => 0x04,
  TagCSd => 0x08, TagCSdsp => 0x08,
  TagHsvB => 0x01, TagHsvH => 0x02, TagHsvW => 0x04, TagHsvD => 0x08,
  TagCboClean => 0x40, TagCboFlush => 0x40,
  TagCboInval => 0x40, TagCboZero => 0x40,
  _ => 0x00
}

function trunc_data(data : bits(64), size : bits(8)) -> bits(64) =
  match size {
    0x01 => zero_extend(data[7..0]),
    0x02 => zero_extend(data[15..0]),
    0x04 => zero_extend(data[31..0]),
    _ => data
  }

/* cbo.inval CBIE check + downgrade (cbop_priv_check, zicbom_insts):
   returns Some(fault) or None with the effective cbo kind. */
function cbo_inval_check(ctx : SysState) -> (option(Fault), CboKind) = {
  let m_cbie = ctx.menvcfg.bits[5..4];
  let s_cbie = if ctx.enables.cur.s then ctx.senvcfg.bits[5..4]
               else m_cbie;
  let h_cbie = if ctx.enables.cur.h then ctx.henvcfg.bits[5..4]
               else m_cbie;
  let p = ctx.priv;
  if (p != PrivM & m_cbie == 0b00) | (p == PrivU & s_cbie == 0b00)
  then (Some(IllegalInst()), CboInvalK)
  else if (p == PrivVs & h_cbie == 0b00) |
          (p == PrivVu & (h_cbie == 0b00 | s_cbie == 0b00))
  then (Some(VirtualInst()), CboInvalK)
  else if (p != PrivM & m_cbie == 0b01) |
          (p == PrivU & s_cbie == 0b01) |
          (p == PrivVs & h_cbie == 0b01) |
          (p == PrivVu & (h_cbie == 0b01 | s_cbie == 0b01))
  then (None(), CboFlushK)
  else (None(), CboInvalK)
}

$[nova {"category" = "LSU_INT_STORE", "classes" = 18}]
function compute_lsu_int_store(tag : Tag, ops : LsuIntStoreOperands,
                               ctx : SysState) -> LsuIntStoreOutcome = {
  let size = int_store_size(tag);
  let en = ctx.enables.cur;
  let enabled : bool = match tag {
    TagCSb => en.zcb, TagCSh => en.zcb,
    TagCSw => en.zca, TagCSwsp => en.zca, TagCSd => en.zca,
    TagCSdsp => en.zca,
    TagCboClean => en.zicbom, TagCboFlush => en.zicbom,
    TagCboInval => en.zicbom, TagCboZero => en.zicboz,
    _ => if is_hsv(tag) then en.h else size != 0x00
  };
  let vaddr = ops.src_val_0 + ops.imm;
  let is_cbo = tag == TagCboClean | tag == TagCboFlush |
               tag == TagCboInval | tag == TagCboZero;
  /* envcfg feature gates: CBCFE (bit 6) clean/flush, CBZE (bit 7) zero */
  let gate : option(Fault) =
    if tag == TagCboClean | tag == TagCboFlush
    then feature_fault(ctx, envcfg_bit(ctx.menvcfg.bits, 6),
                       envcfg_bit(ctx.senvcfg.bits, 6),
                       envcfg_bit(ctx.henvcfg.bits, 6))
    else if tag == TagCboZero
    then feature_fault(ctx, envcfg_bit(ctx.menvcfg.bits, 7),
                       envcfg_bit(ctx.senvcfg.bits, 7),
                       envcfg_bit(ctx.henvcfg.bits, 7))
    else if is_hsv(tag) then hlv_hsv_fault(ctx)
    else None();
  let (inval_fault, inval_kind) = cbo_inval_check(ctx);
  let gate = if tag == TagCboInval then inval_fault else gate;
  if size == 0x00 then ErrLsuIntStore(Uncovered(tag))
  else if not(enabled) then ErrLsuIntStore(IllegalInst())
  else match gate {
    Some(f) => ErrLsuIntStore(f),
    None() => OkLsuIntStore(struct {
      vaddr = vaddr, size = size,
      data = if is_cbo then zeros()
             else trunc_data(ops.src_val_1, size),
      kind = if is_cbo then KindCbo else KindStore,
      aq = false, rl = false, force_virt = is_hsv(tag),
      eff_priv = if is_hsv(tag) then hlv_eff_priv(ctx)
                 else eff_priv_of(ctx),
      suppress_fault = false,
      misaligned = if is_cbo then false
                   else misaligned_of(vaddr, size),
      cbo = match tag {
        TagCboClean => CboCleanK, TagCboFlush => CboFlushK,
        TagCboZero => CboZeroK,
        TagCboInval => inval_kind, _ => CboNone } })
  }
}

function float_load_size(tag : Tag) -> bits(8) = match tag {
  TagFlh => 0x02, TagFlw => 0x04, TagFld => 0x08,
  TagCFld => 0x08, TagCFldsp => 0x08,
  TagCFlw => 0x04, TagCFlwsp => 0x04, _ => 0x00
}

$[nova {"category" = "LSU_FLOAT_LOAD", "classes" = 7}]
function compute_lsu_float_load(tag : Tag, ops : LsuFloatLoadOperands,
                                ctx : SysState) -> LsuFloatLoadOutcome = {
  let size = float_load_size(tag);
  let en = ctx.enables.cur;
  let enabled : bool = match tag {
    TagFlh => en.zfh, TagFlw => en.f, TagFld => en.d,
    TagCFld => en.zcd, TagCFldsp => en.zcd,
    TagCFlw => en.zcf, TagCFlwsp => en.zcf, _ => false
  };
  let vaddr = ops.src_val_0 + ops.imm;
  /* Zcf (P5 ruling): implement the real semantics -- the P2 float
     load effect already carries size-4 NaN-boxing via load_result
     -- but Zcf is RV32-only: on RV64 the encodings are c.ld/c.sd
     space and the tags are illegal even if a snapshot sets
     cur.zcf. Decode admits them only under RV32+enable_zcd. */
  if (tag == TagCFlw | tag == TagCFlwsp) & ctx.enables.xlen != 32
  then ErrLsuFloatLoad(IllegalInst())
  else if size == 0x00 then ErrLsuFloatLoad(Uncovered(tag))
  else if not(enabled) then ErrLsuFloatLoad(IllegalInst())
  else match fs_fault(ctx) {
    Some(f) => ErrLsuFloatLoad(f),
    None() => OkLsuFloatLoad(struct {
      vaddr = vaddr, size = size, signed = false, kind = KindLoad,
      aq = false, rl = false, force_virt = false,
      eff_priv = eff_priv_of(ctx), suppress_fault = false,
      misaligned = misaligned_of(vaddr, size) })
  }
}

function float_store_size(tag : Tag) -> bits(8) = match tag {
  TagFsh => 0x02, TagFsw => 0x04, TagFsd => 0x08,
  TagCFsd => 0x08, TagCFsdsp => 0x08,
  TagCFsw => 0x04, TagCFswsp => 0x04, _ => 0x00
}

$[nova {"category" = "LSU_FLOAT_STORE", "classes" = 7}]
function compute_lsu_float_store(tag : Tag, ops : LsuFloatStoreOperands,
                                 ctx : SysState) -> LsuFloatStoreOutcome = {
  let size = float_store_size(tag);
  let en = ctx.enables.cur;
  let enabled : bool = match tag {
    TagFsh => en.zfh, TagFsw => en.f, TagFsd => en.d,
    TagCFsd => en.zcd, TagCFsdsp => en.zcd,
    TagCFsw => en.zcf, TagCFswsp => en.zcf, _ => false
  };
  let vaddr = ops.src_val_0 + ops.imm;
  /* Zcf RV32-only, as in compute_lsu_float_load (P5). */
  if (tag == TagCFsw | tag == TagCFswsp) & ctx.enables.xlen != 32
  then ErrLsuFloatStore(IllegalInst())
  else if size == 0x00 then ErrLsuFloatStore(Uncovered(tag))
  else if not(enabled) then ErrLsuFloatStore(IllegalInst())
  else match fs_fault(ctx) {
    Some(f) => ErrLsuFloatStore(f),
    None() => OkLsuFloatStore(struct {
      vaddr = vaddr, size = size,
      data = trunc_data(ops.src_val_1, size), kind = KindStore,
      aq = false, rl = false, force_virt = false,
      eff_priv = eff_priv_of(ctx), suppress_fault = false,
      misaligned = misaligned_of(vaddr, size), cbo = CboNone })
  }
}

function amo_info(tag : Tag) -> (bits(8), AmoOp) = match tag {
  TagAmoaddW => (0x04, AmoAdd), TagAmoaddD => (0x08, AmoAdd),
  TagAmoandW => (0x04, AmoAnd), TagAmoandD => (0x08, AmoAnd),
  TagAmomaxW => (0x04, AmoMax), TagAmomaxD => (0x08, AmoMax),
  TagAmomaxuW => (0x04, AmoMaxu), TagAmomaxuD => (0x08, AmoMaxu),
  TagAmominW => (0x04, AmoMin), TagAmominD => (0x08, AmoMin),
  TagAmominuW => (0x04, AmoMinu), TagAmominuD => (0x08, AmoMinu),
  TagAmoorW => (0x04, AmoOr), TagAmoorD => (0x08, AmoOr),
  TagAmoswapW => (0x04, AmoSwap), TagAmoswapD => (0x08, AmoSwap),
  TagAmoxorW => (0x04, AmoXor), TagAmoxorD => (0x08, AmoXor),
  _ => (0x00, AmoSwap)
}

$[nova {"category" = "LSU_ATOMIC", "classes" = 18}]
function compute_lsu_atomic(tag : Tag, ops : LsuAtomicOperands,
                            ctx : SysState) -> LsuAtomicOutcome = {
  let (size, op) = amo_info(tag);
  if size == 0x00 then ErrLsuAtomic(Uncovered(tag))
  else if not(ctx.enables.cur.zaamo) then ErrLsuAtomic(IllegalInst())
  else OkLsuAtomic(struct {
    vaddr = ops.src_val_0, size = size, op = op,
    operand = trunc_data(ops.src_val_1, size),
    aq = ops.aq, rl = ops.rl, eff_priv = eff_priv_of(ctx),
    misaligned = misaligned_of(ops.src_val_0, size) })
}

$[nova {"category" = "LSU_LR_SC", "classes" = 4}]
function compute_lsu_lr_sc(tag : Tag, ops : LsuLrScOperands,
                           ctx : SysState) -> LsuLrScOutcome = {
  let size : bits(8) = match tag {
    TagLrW => 0x04, TagScW => 0x04, TagLrD => 0x08, TagScD => 0x08,
    _ => 0x00
  };
  let vaddr = ops.src_val_0;
  if size == 0x00 then ErrLsuLrSc(Uncovered(tag))
  else if not(ctx.enables.cur.zalrsc) then ErrLsuLrSc(IllegalInst())
  else if misaligned_of(vaddr, size) then
    /* config-pinned: LR/SC misalignment is an access fault here */
    if tag == TagLrW | tag == TagLrD
    then ErrLsuLrSc(LoadAccess(vaddr))
    else ErrLsuLrSc(StoreAccess(vaddr))
  else if tag == TagLrW | tag == TagLrD
  then OkLsuLrSc(LrReq(struct {
    vaddr = vaddr, size = size, signed = true,
    kind = KindLoadReserved, aq = ops.aq, rl = ops.rl,
    force_virt = false, eff_priv = eff_priv_of(ctx),
    suppress_fault = false, misaligned = false }))
  else OkLsuLrSc(ScReq(struct {
    vaddr = vaddr, size = size,
    data = trunc_data(ops.src_val_1, size),
    kind = KindStoreConditional, aq = ops.aq, rl = ops.rl,
    force_virt = false, eff_priv = eff_priv_of(ctx),
    suppress_fault = false, misaligned = false, cbo = CboNone }))
}

/* Completion transform: AMO data semantics (zaamo execute clause).
   old/operand are the size-truncated memory/register values; rd_val
   is sign-extended from size, mem_val truncated to size. */
$[nova {"category" = "LSU_ATOMIC_RESULT", "classes" = 18}]
function amo_result(op : AmoOp, size : bits(8), old : bits(64),
                    operand : bits(64)) -> AmoResultOutcome = {
  let o = trunc_data(old, size);
  let v = trunc_data(operand, size);
  let mem : bits(64) = match op {
    AmoSwap => v,
    AmoAdd => o + v,
    AmoXor => o ^ v,
    AmoAnd => o & v,
    AmoOr => o | v,
    AmoMin => if size == 0x04
              then if o[31..0] <_s v[31..0] then o else v
              else if o <_s v then o else v,
    AmoMax => if size == 0x04
              then if o[31..0] >_s v[31..0] then o else v
              else if o >_s v then o else v,
    AmoMinu => if o <_u v then o else v,
    AmoMaxu => if o >_u v then o else v
  };
  if size != 0x04 & size != 0x08 then ErrAmoResult(IllegalInst())
  else OkAmoResult(struct {
    rd_val = if size == 0x04 then sign_extend(o[31..0]) else o,
    mem_val = trunc_data(mem, size) })
}

/* Completion transform: load data semantics. Integer/LR loads sign-
   or zero-extend from size; FP loads NaN-box below FLEN=64. */
$[nova {"category" = "LOAD_RESULT", "classes" = 37}]
function load_result(tag : Tag, size : bits(8), is_signed : bool,
                     raw : bits(64)) -> LoadResultOutcome = {
  let is_fp = float_load_size(tag) != 0x00;
  let ext : bits(64) = match size {
    0x01 => if is_signed then sign_extend(raw[7..0])
            else zero_extend(raw[7..0]),
    0x02 => if is_signed then sign_extend(raw[15..0])
            else zero_extend(raw[15..0]),
    0x04 => if is_signed then sign_extend(raw[31..0])
            else zero_extend(raw[31..0]),
    _ => raw
  };
  let boxed : bits(64) = match size {
    0x02 => ones(48) @ raw[15..0],
    0x04 => ones(32) @ raw[31..0],
    _ => raw
  };
  OkLoadResult(struct { result_0 = if is_fp then boxed else ext })
}

$[nova {"category" = "FAULT_CAUSE", "classes" = 1}]
function fault_cause(fault : Fault) -> FaultCauseOutcome =
  OkFaultCause(struct { result_0 = match fault {
    IllegalInst() => zero_extend(0x02), VirtualInst() => zero_extend(0x16), Breakpoint(_) => zero_extend(0x03),
    EnvCall(p) => match p {
      PrivU => zero_extend(0x08), PrivVu => zero_extend(0x08), PrivS => zero_extend(0x09), PrivVs => zero_extend(0x0a), PrivM => zero_extend(0x0b) },
    LoadMisaligned(_) => zero_extend(0x04), LoadAccess(_) => zero_extend(0x05),
    LoadPage(_) => zero_extend(0x0d), LoadGuestPage(_) => zero_extend(0x15),
    StoreMisaligned(_) => zero_extend(0x06), StoreAccess(_) => zero_extend(0x07),
    StorePage(_) => zero_extend(0x0f), StoreGuestPage(_) => zero_extend(0x17),
    SamoMisaligned(_) => zero_extend(0x06), SamoAccess(_) => zero_extend(0x07),
    SamoPage(_) => zero_extend(0x0f), SamoGuestPage(_) => zero_extend(0x17),
    Uncovered(_) => zero_extend(0x02)
  } })

/* FIOM expansion (is_fiom_active): when active, pred/succ gain the
   R/W bits implied by I/O bits. */
function fiom_active(ctx : SysState) -> bool = match ctx.priv {
  PrivM => false,
  PrivS => envcfg_bit(ctx.menvcfg.bits, 0),
  PrivU => envcfg_bit(ctx.menvcfg.bits, 0) |
           envcfg_bit(ctx.senvcfg.bits, 0),
  PrivVs => envcfg_bit(ctx.menvcfg.bits, 0) |
            envcfg_bit(ctx.henvcfg.bits, 0),
  PrivVu => envcfg_bit(ctx.menvcfg.bits, 0) |
            envcfg_bit(ctx.henvcfg.bits, 0) |
            envcfg_bit(ctx.senvcfg.bits, 0)
}

$[nova {"category" = "SYSTEM_FENCE", "classes" = 1}]
function compute_system_fence(tag : Tag, ops : SystemFenceOperands,
                              ctx : SysState) -> SystemFenceOutcome =
  if tag != TagFence then ErrSystemFence(Uncovered(tag))
  else OkSystemFence(SysFence(struct {
    pred = if fiom_active(ctx)
           then ops.pred[3..2] @ (ops.pred[1..0] | ops.pred[3..2])
           else ops.pred,
    succ = if fiom_active(ctx)
           then ops.succ[3..2] @ (ops.succ[1..0] | ops.succ[3..2])
           else ops.succ,
    fm = ops.fm, tso = ops.tso }))

$[nova {"category" = "SYSTEM_FENCE_I", "classes" = 1}]
function compute_system_fence_i(tag : Tag, ops : SystemFenceIOperands,
                                ctx : SysState) -> SystemFenceIOutcome =
  if tag != TagFenceI then ErrSystemFenceI(Uncovered(tag))
  else if not(ctx.enables.cur.zifencei)
  then ErrSystemFenceI(IllegalInst())
  else OkSystemFenceI(SysFenceI(()))

function tlb_effect(scope : TlbScope, ops : SystemPrivOperands,
                    ctx : SysState, inval : bool) -> SystemEffect =
  SysTlbFlush(struct {
    scope = scope,
    addr_valid = not(ops.rs1_is_x0), addr = ops.src_val_0,
    asid_valid = not(ops.rs2_is_x0), asid = ops.src_val_1[15..0],
    vmid_valid = scope == TlbVs | scope == TlbG,
    vmid = ctx.vmid, inval = inval })

/* xRET status transforms mirror base_insts.sail execute clauses;
   delta carries the post-state snapshot (priv + status fields). */
function mret_effect(ctx : SysState) -> SystemPrivOutcome = {
  let ms = ctx.mstatus.bits;
  let mpp = ms[12..11];
  let mpv = mpp != 0b11 & bit_at(ms, 39);
  let new_priv = priv_of_bits(mpp, mpv);
  let ms1 = set_bit(ms, 3, bit_at(ms, 7));
  let ms2 = set_bit(ms1, 7, true);
  let ms3 = set_bit(set_bit(ms2, 12, false), 11, false);
  let ms4 = set_bit(ms3, 39, false);
  let ms5 = if new_priv != PrivM then set_bit(ms4, 17, false)
            else ms4;
  OkSystemPriv(SysReturn(struct {
    target = ctx.mepc, new_priv = new_priv,
    delta = {ctx with priv = new_priv,
             mstatus = Mk_Mstatus(ms5)} }))
}

function sret_effect(ctx : SysState) -> SystemPrivOutcome =
  if ctx.priv == PrivVs then {
    let vs = ctx.vsstatus.bits;
    let new_priv = if bit_at(vs, 8) then PrivVs else PrivVu;
    let vs1 = set_bit(vs, 1, bit_at(vs, 5));
    let vs2 = set_bit(vs1, 5, true);
    let vs3 = set_bit(vs2, 8, false);
    OkSystemPriv(SysReturn(struct {
      target = ctx.vsepc, new_priv = new_priv,
      delta = {ctx with priv = new_priv,
               vsstatus = Mk_Mstatus(vs3)} }))
  } else {
    let ms = ctx.mstatus.bits;
    let spp = bit_at(ms, 8);
    let spv = bit_at(ctx.hstatus.bits, 7);
    let new_priv = priv_of_bits(if spp then 0b01 else 0b00,
                                spp & spv);
    let ms1 = set_bit(ms, 1, bit_at(ms, 5));
    let ms2 = set_bit(ms1, 5, true);
    let ms3 = set_bit(ms2, 8, false);
    let ms4 = if new_priv != PrivM then set_bit(ms3, 17, false)
              else ms3;
    let hs = set_bit(ctx.hstatus.bits, 7, false);
    OkSystemPriv(SysReturn(struct {
      target = ctx.sepc, new_priv = new_priv,
      delta = {ctx with priv = new_priv,
               mstatus = Mk_Mstatus(ms4),
               hstatus = Mk_Hstatus(hs)} }))
  }

/* mnret (Smrnmi, P5): mirror of the MNRET execute clause in
   extensions/Smrnmi. Target mnepc, privilege from MNPP/MNPV
   (MNPV ignored when MNPP=11), NMIE set, MNPP reset to U (M if
   no U), MNPV cleared, MPRV cleared when returning below M.
   MDT/SDT double-trap and ELP restore are config-off
   (Smdbltrp/Zicfilp), as in mret_effect. The snapshot mnstatus
   is the post-legalisation CSR value; a reserved MNPP=10 in a
   hand-built snapshot maps to U via priv_of_bits. */
function mnret_effect(ctx : SysState) -> SystemPrivOutcome = {
  let ms = ctx.mnstatus;
  let mnpp = ms[12..11];
  let mnpv = mnpp != 0b11 & bit_at(ms, 7);
  let new_priv = priv_of_bits(mnpp, mnpv);
  let mnpp_reset : bits(2) =
    if ctx.enables.cur.u then 0b00 else 0b11;
  let ms1 = set_bit(set_bit(ms, 12, bit_at(zero_extend(mnpp_reset), 1)),
                    11, bit_at(zero_extend(mnpp_reset), 0));
  let ms2 = set_bit(set_bit(ms1, 7, false), 3, true);
  let mstatus_bits =
    if new_priv != PrivM
    then set_bit(ctx.mstatus.bits, 17, false)
    else ctx.mstatus.bits;
  OkSystemPriv(SysReturn(struct {
    target = ctx.mnepc, new_priv = new_priv,
    delta = {ctx with priv = new_priv, mnstatus = ms2,
             mstatus = Mk_Mstatus(mstatus_bits)} }))
}

/* Trap entry (exception or interrupt): delegates to S-mode when
   S is enabled, cur_priv != M, and the corresponding medeleg/mideleg
   bit is set; otherwise traps to M-mode. Mirrors sys_control.sail
   exception_delegatee + trap_handler_inner + prepare_trap_vector
   purely over SysState without simulator logging callbacks. */
$[nova {"category" = "TRAP_ENTRY", "classes" = 1}]
function compute_trap_entry(cause_code : bits(8), is_interrupt : bool,
                            trap_pc : bits(64), trap_val : bits(64),
                            ctx : SysState) -> TrapEffect = {
  let en = ctx.enables.cur;
  let cur_p = ctx.priv;
  let cur_bits : bits(2) = match cur_p {
    PrivU  => 0b00,
    PrivS  => 0b01,
    PrivM  => 0b11,
    PrivVu => 0b00,
    PrivVs => 0b01
  };
  let cause_low : bits(6) = cause_code[5..0];
  let mideleg64 : bits(64) = zero_extend(ctx.mideleg.bits);
  let deleg_bits : bits(64) = if is_interrupt then mideleg64 else ctx.medeleg.bits;
  let deleg_s = en.s & (cur_p != PrivM) & (unsigned(cause_code) < 64)
                & bit_at(deleg_bits, unsigned(cause_low));
  let cause64 : bits(64) = zero_extend(cause_code);
  let new_cause : Mcause =
    [Mk_Mcause(zeros()) with IsInterrupt = bool_to_bit(is_interrupt),
                             Cause = zero_extend(cause_code)];
  if deleg_s then {
    let ms = ctx.mstatus.bits;
    let spp_bit = (cur_p == PrivS) | (cur_p == PrivVs);
    let ms1 = set_bit(ms, 5, bit_at(ms, 1));
    let ms2 = set_bit(ms1, 1, false);
    let ms3 = set_bit(ms2, 8, spp_bit);
    let stvec_bits : bits(64) = zero_extend(ctx.stvec.bits);
    let stvec_base = stvec_bits & 0xFFFFFFFFFFFFFFFC;
    let stvec_mode = stvec_bits[1..0];
    let tvec_target : bits(64) =
      if is_interrupt & stvec_mode == 0b01
      then stvec_base + (cause64 << 2)
      else stvec_base;
    struct {
      target = tvec_target,
      new_priv = PrivS,
      is_supervisor = true,
      delta = {ctx with
        priv = PrivS,
        mstatus = Mk_Mstatus(ms3),
        sepc = trap_pc,
        scause = new_cause,
        stval = trap_val
      }
    }
  } else {
    let ms = ctx.mstatus.bits;
    let ms1 = set_bit(ms, 7, bit_at(ms, 3));
    let ms2 = set_bit(ms1, 3, false);
    let ms3 = set_bit(set_bit(ms2, 12, bit_at(zero_extend(cur_bits), 1)),
                      11, bit_at(zero_extend(cur_bits), 0));
    let mtvec_bits : bits(64) = zero_extend(ctx.mtvec.bits);
    let mtvec_base = mtvec_bits & 0xFFFFFFFFFFFFFFFC;
    let mtvec_mode = mtvec_bits[1..0];
    let tvec_target : bits(64) =
      if is_interrupt & mtvec_mode == 0b01
      then mtvec_base + (cause64 << 2)
      else mtvec_base;
    struct {
      target = tvec_target,
      new_priv = PrivM,
      is_supervisor = false,
      delta = {ctx with
        priv = PrivM,
        mstatus = Mk_Mstatus(ms3),
        mepc = trap_pc,
        mcause = new_cause,
        mtval = trap_val
      }
    }
  }
}

$[nova {"category" = "SYSTEM_PRIV", "classes" = 15}]
function compute_system_priv(tag : Tag, ops : SystemPrivOperands,
                             ctx : SysState) -> SystemPrivOutcome = {
  let p = ctx.priv;
  let en = ctx.enables.cur;
  let virt = priv_is_virtual(p);
  let tvm = bit_at(ctx.mstatus.bits, 20);
  let tsr = bit_at(ctx.mstatus.bits, 22);
  let tw = bit_at(ctx.mstatus.bits, 21);
  match tag {
    TagMnret =>
      if not(en.smrnmi) then ErrSystemPriv(IllegalInst())
      else if p != PrivM then ErrSystemPriv(IllegalInst())
      else mnret_effect(ctx),
    TagEcall => ErrSystemPriv(EnvCall(p)),
    TagEbreak => ErrSystemPriv(Breakpoint(ops.pc_val)),
    TagCEbreak => ErrSystemPriv(Breakpoint(ops.pc_val)),
    TagMret => if p != PrivM then ErrSystemPriv(IllegalInst())
               else mret_effect(ctx),
    TagSret =>
      if p == PrivVu then ErrSystemPriv(VirtualInst())
      else if p == PrivVs & bit_at(ctx.hstatus.bits, 22)
      then ErrSystemPriv(VirtualInst())
      else if p == PrivU then ErrSystemPriv(IllegalInst())
      else if not(en.s) then ErrSystemPriv(IllegalInst())
      else if p == PrivS & tsr then ErrSystemPriv(IllegalInst())
      else sret_effect(ctx),
    TagWfi =>
      if p == PrivU then ErrSystemPriv(IllegalInst())
      else if p == PrivVu & tw then ErrSystemPriv(IllegalInst())
      else if p == PrivVu then ErrSystemPriv(VirtualInst())
      else OkSystemPriv(SysWait(())),
    TagSfenceVma =>
      if p == PrivU then ErrSystemPriv(IllegalInst())
      else if p == PrivS & tvm then ErrSystemPriv(IllegalInst())
      else if p == PrivVu then ErrSystemPriv(VirtualInst())
      else if p == PrivVs & bit_at(ctx.hstatus.bits, 20)
      then ErrSystemPriv(VirtualInst())
      else OkSystemPriv(tlb_effect(
        if p == PrivVs then TlbVs else TlbS, ops, ctx, false)),
    TagSinvalVma =>
      if not(en.svinval) then ErrSystemPriv(IllegalInst())
      else if p == PrivU then ErrSystemPriv(IllegalInst())
      else if p == PrivS & tvm then ErrSystemPriv(IllegalInst())
      else if p == PrivVu then ErrSystemPriv(VirtualInst())
      else if p == PrivVs & bit_at(ctx.hstatus.bits, 20)
      then ErrSystemPriv(VirtualInst())
      else OkSystemPriv(tlb_effect(
        if p == PrivVs then TlbVs else TlbS, ops, ctx, true)),
    TagHfenceVvma =>
      if not(en.h) then ErrSystemPriv(IllegalInst())
      else if virt then ErrSystemPriv(VirtualInst())
      else if p == PrivU then ErrSystemPriv(IllegalInst())
      else OkSystemPriv(tlb_effect(TlbVs, ops, ctx, false)),
    TagHinvalVvma =>
      if not(en.h) | not(en.svinval)
      then ErrSystemPriv(IllegalInst())
      else if virt then ErrSystemPriv(VirtualInst())
      else if p == PrivU then ErrSystemPriv(IllegalInst())
      else OkSystemPriv(tlb_effect(TlbVs, ops, ctx, true)),
    TagHfenceGvma =>
      if not(en.h) then ErrSystemPriv(IllegalInst())
      else if virt then ErrSystemPriv(VirtualInst())
      else if p == PrivU then ErrSystemPriv(IllegalInst())
      else if p == PrivS & tvm then ErrSystemPriv(IllegalInst())
      else OkSystemPriv(tlb_effect(TlbG, ops, ctx, false)),
    TagHinvalGvma =>
      if not(en.h) | not(en.svinval)
      then ErrSystemPriv(IllegalInst())
      else if virt then ErrSystemPriv(VirtualInst())
      else if p == PrivU then ErrSystemPriv(IllegalInst())
      else if p == PrivS & tvm then ErrSystemPriv(IllegalInst())
      else OkSystemPriv(tlb_effect(TlbG, ops, ctx, true)),
    TagSfenceWInval =>
      if not(en.svinval) then ErrSystemPriv(IllegalInst())
      else if p == PrivU then ErrSystemPriv(IllegalInst())
      else if p == PrivVu then ErrSystemPriv(VirtualInst())
      else OkSystemPriv(SysInvalBarrier(struct { ir = false })),
    TagSfenceInvalIr =>
      if not(en.svinval) then ErrSystemPriv(IllegalInst())
      else if p == PrivU then ErrSystemPriv(IllegalInst())
      else if p == PrivVu then ErrSystemPriv(VirtualInst())
      else OkSystemPriv(SysInvalBarrier(struct { ir = true })),
    _ => ErrSystemPriv(Uncovered(tag))
  }
}

/* CSR: full functionalization over the model's scattered clauses.
   check_CSR_result decides legality (privilege bits, read-only,
   is_CSR_accessible, stateen); read_CSR/write_CSR give values and
   post-state, register-cut by the backend to SysState/delta. The
   dest_val for mip/sip includes platform interrupts (doCSR), while
   the RMW base is the read_CSR value. */
$[nova {"category" = "CSR", "classes" = 6}]
function compute_csr(tag : Tag, ops : CsrOperands,
                     ctx : SysState) -> CsrOutcome = {
  let op : csrop = match tag {
    TagCsrrw => CSRRW, TagCsrrwi => CSRRW,
    TagCsrrs => CSRRS, TagCsrrsi => CSRRS,
    TagCsrrc => CSRRC, TagCsrrci => CSRRC, _ => CSRRW
  };
  let is_imm = tag == TagCsrrwi | tag == TagCsrrsi | tag == TagCsrrci;
  let src : bits(64) = if is_imm then zero_extend(ops.word[19..15])
            else ops.src_val_0;
  let access = csr_access_type(op, ops.rd_is_x0, ops.rs1_imm_is_zero);
  let known = tag == TagCsrrw | tag == TagCsrrwi | tag == TagCsrrs |
              tag == TagCsrrsi | tag == TagCsrrc | tag == TagCsrrci;
  if not(known) then ErrCsr(Uncovered(tag))
  else if not(ctx.enables.cur.zicsr) then ErrCsr(IllegalInst())
  else if not(ext_check_CSR(ops.csr, priv_to_sail(ctx.priv), access))
  then ErrCsr(IllegalInst())
  else match check_CSR_result(ops.csr, priv_to_sail(ctx.priv), access) {
    CSR_Illegal() => ErrCsr(IllegalInst()),
    CSR_Virtual() => ErrCsr(VirtualInst()),
    CSR_Check_OK() => {
      let read_val : bits(64) =
        if access == CSRWrite then zeros()
        else zero_extend(read_CSR(ops.csr));
      let dest_val : bits(64) =
        if ops.csr == 0x344
        then zero_extend(read_mip(IncludePlatformInterrupts).bits)
        else if ops.csr == 0x144
        then zero_extend(read_sip(IncludePlatformInterrupts).bits)
        else read_val;
      if access == CSRRead then
        OkCsr(struct { dest_val = dest_val, delta = ctx,
                       csr = ops.csr, read = true, write = false })
      else {
        let write_val : bits(64) = match op {
          CSRRW => src,
          CSRRS => read_val | src,
          CSRRC => read_val & ~(src)
        };
        match write_CSR(ops.csr, to_bits_truncate(xlen, unsigned(write_val))) {
          Err(()) => ErrCsr(IllegalInst()),
          Ok(_) => OkCsr(struct {
            dest_val = dest_val, delta = ctx, csr = ops.csr,
            read = access != CSRWrite, write = true })
        }
      }
    }
  }
}

/* ================= P5: scalar fringe =================
   Zcmp stack ops / double moves, Zcmt table jumps, gem5 M5Op.
   (mnret lives in compute_system_priv, Zcf in the P2 float
   load/store entries, ori_hint in compute_int_alu_ri, and
   pyisa sinval_vvma is Sail SINVAL_VMA -- there is no distinct
   sinval.vvma encoding; TagSinvalVma already carries the
   SysTlbFlush inval=true eff. See docs/records/audit_2026-12-23-sail-p5-gate.md.)

   Zcmp stack two-phase shape: compute_zcmp_stack validates the
   encoding/enables and returns ONE sequence effect, not count
   separate requests: the owner performs `count` accesses of
   `size` bytes at base + i*size for i in 0..count-1, in list
   order (regs byte i of the packed bits(128) is the register
   number of element i; list order ra, s0, s1, s2, ..., s11).
   Push stores the owner's current register values; pop loads
   into owner temporaries. Fault contract is all-or-nothing for
   architectural state: on a fault at element i the owner
   commits no register, sp, a0 or pc update (push stores before
   i may be visible in memory, but sp is unchanged so retry is
   idempotent; pop loads are side-effect free). On success the
   owner calls zcmp_stack_result with the loaded ra value
   (zero-extended XLEN value; ignored for push/pop) and applies
   new_sp, the popped registers, a0=0 if zero_a0, and the return
   jump if has_return. return_misaligned reports the jump_to
   alignment condition (target bit1 set without Zca): the pop
   has already committed architecturally at that point, so it
   is data for the owner's fetch-align trap, not a Fault here.
   eff_priv/misaligned follow the P2 LSU convention (flag only,
   MMU/PMA decides); translation/PMP/page faults are the MMU's.

   Zcmt table jump two-phase shape: compute_table_jump reads
   the jvt snapshot field (SysState.jvt, added P5) and returns
   the table-entry load effect (kind KindLoadExecute: fetch
   permission, data endianness); table_jump_result clears
   entry bit 0, applies the jump alignment fault (IllegalInst,
   no link write, mirroring JAL/JALR), and returns the ra link
   value for cm.jalt. cm.jt/cm.jalt keep their JUMP_CJ /
   JUMP_JALR decode tags/categories for class accounting;
   dispatch is by tag to these entries.

   M5Op ruling: decode-only pseudo tag + owner effect, no Sail
   encdec/execute clause. The encoding is the gem5 custom-3
   pseudo-instruction space (opcode 0x7b, M5FUNC=word[31:25]);
   it is one of the 919 pyisa classes, so explicit-illegal
   would break gem5 binaries under cosim, while executing it in
   the Sail model would invent simulator state (exit/checkpoint
   side effects) in the architectural model. compute_pseudo_op
   therefore returns the decoded function/fields as an effect
   for the owner (gem5 cosim interprets; a standalone owner may
   nop or trap by policy). Phased never executes it. */

struct ZcmpStackOperands = { sp : bits(64), word : bits(32) }
struct ZcmpStackEffect = {
  count : bits(8), size : bits(8), base : bits(64),
  new_sp : bits(64), stack_adj : bits(16), regs : bits(128),
  is_store : bool, return_after : bool, zero_a0 : bool,
  eff_priv : Priv, misaligned : bool
}
union ZcmpStackOutcome = {
  OkZcmpStack : ZcmpStackEffect, ErrZcmpStack : Fault
}
struct ZcmpStackResult = {
  count : bits(8), regs : bits(128), new_sp : bits(64),
  zero_a0 : bool, has_return : bool, return_target : bits(64),
  return_misaligned : bool
}
union ZcmpStackResultOutcome = {
  OkZcmpStackResult : ZcmpStackResult, ErrZcmpStackResult : Fault
}

struct ZcmpMvOperands = {
  src_val_0 : bits(64), src_val_1 : bits(64), word : bits(32)
}
struct ZcmpMvResult = {
  result_0 : bits(64), result_1 : bits(64),
  rd_0 : bits(8), rd_1 : bits(8)
}
union ZcmpMvOutcome = { OkZcmpMv : ZcmpMvResult, ErrZcmpMv : Fault }

struct TableJumpOperands = {
  pc_val : bits(64), npc_val : bits(64), word : bits(32)
}
struct TableJumpEffect = {
  addr : bits(64), size : bits(8), index : bits(8),
  link : bool, link_val : bits(64), kind : AccessKind,
  eff_priv : Priv, misaligned : bool
}
union TableJumpOutcome = {
  OkTableJump : TableJumpEffect, ErrTableJump : Fault
}
struct TableJumpResult = {
  new_npc : bits(64), result_0 : bits(64), link : bool
}
union TableJumpResultOutcome = {
  OkTableJumpResult : TableJumpResult, ErrTableJumpResult : Fault
}

struct PseudoOperands = {
  src_val_0 : bits(64), src_val_1 : bits(64), word : bits(32)
}
struct PseudoEffect = {
  func : bits(8), funct3 : bits(8),
  rs1 : bits(8), rs2 : bits(8), rd : bits(8),
  src_val_0 : bits(64), src_val_1 : bits(64), word : bits(32)
}
union PseudoOutcome = { OkPseudo : PseudoEffect, ErrPseudo : Fault }

function zcmp_reg_num(i : int) -> int = match i {
  0 => 1, 1 => 8, 2 => 9, 3 => 18, 4 => 19, 5 => 20, 6 => 21,
  7 => 22, 8 => 23, 9 => 24, 10 => 25, 11 => 26, _ => 27
}

function zcmp_regs_packed(count : int) -> bits(128) = {
  var packed : bits(128) = zeros();
  foreach (i from 0 to 12) {
    if i < count then
      packed = packed | (to_bits_truncate(128, zcmp_reg_num(i)) << (8 * i));
  };
  packed
}

function zcmp_sreg_num(field : bits(3)) -> bits(8) =
  if field[2..1] == 0b00 then zero_extend(0b01 @ field)
  else zero_extend(0b10 @ field)

function mask_xlen(ctx : SysState, v : bits(64)) -> bits(64) =
  if ctx.enables.xlen == 32 then zero_extend(v[31..0]) else v

$[nova {"category" = "ZCMP_STACK", "classes" = 4}]
function compute_zcmp_stack(tag : Tag, ops : ZcmpStackOperands,
                            ctx : SysState) -> ZcmpStackOutcome = {
  let word = ops.word;
  let rlist = word[7..4];
  let spimm = word[3..2];
  let known : bool = tag == TagCmPush | tag == TagCmPop |
              tag == TagCmPopret | tag == TagCmPopretz;
  let prefix_ok : bool =
    word[15..13] == 0b101 & word[1..0] == 0b10 &
    (match tag {
      TagCmPush => word[12..8] == 0b11000,
      TagCmPop => word[12..8] == 0b11010,
      TagCmPopretz => word[12..8] == 0b11100,
      TagCmPopret => word[12..8] == 0b11110,
      _ => false
    });
  let reg_bytes : int = if ctx.enables.xlen == 32 then 4 else 8;
  let count = zcmp_nreg(rlist);
  let frame = count * reg_bytes;
  let adj = quot_round_zero(frame + 15, 16) * 16 + unsigned(spimm) * 16;
  let sp_val = mask_xlen(ctx, ops.sp);
  let is_store : bool = tag == TagCmPush;
  let new_sp_val = mask_xlen(ctx,
    if is_store then sp_val - to_bits_truncate(64, adj)
    else sp_val + to_bits_truncate(64, adj));
  let base = mask_xlen(ctx,
    if is_store then sp_val - to_bits_truncate(64, frame)
    else new_sp_val - to_bits_truncate(64, frame));
  let size : bits(8) = if reg_bytes == 4 then 0x04 else 0x08;
  if not(known) then ErrZcmpStack(Uncovered(tag))
  else if not(ctx.enables.cur.zcmp) then ErrZcmpStack(IllegalInst())
  else if not(prefix_ok) | unsigned(rlist) < 4
  then ErrZcmpStack(IllegalInst())
  else OkZcmpStack(struct {
    count = to_bits_truncate(8, count), size = size, base = base,
    new_sp = new_sp_val, stack_adj = to_bits_truncate(16, adj),
    regs = zcmp_regs_packed(count), is_store = is_store,
    return_after = tag == TagCmPopret | tag == TagCmPopretz,
    zero_a0 = tag == TagCmPopretz, eff_priv = eff_priv_of(ctx),
    misaligned = misaligned_of(base, size) })
}

$[nova {"category" = "ZCMP_STACK_RESULT", "classes" = 4}]
function zcmp_stack_result(tag : Tag, eff : ZcmpStackEffect,
                           loaded_ra : bits(64),
                           zca_enabled : bool)
                           -> ZcmpStackResultOutcome = {
  let known : bool = tag == TagCmPush | tag == TagCmPop |
              tag == TagCmPopret | tag == TagCmPopretz;
  let consistent : bool =
    eff.is_store == (tag == TagCmPush) &
    eff.return_after == (tag == TagCmPopret |
                            tag == TagCmPopretz) &
    eff.zero_a0 == (tag == TagCmPopretz);
  let target : bits(64) = [loaded_ra with 0 = 0b0];
  if not(known) then ErrZcmpStackResult(Uncovered(tag))
  else if not(consistent) then ErrZcmpStackResult(IllegalInst())
  else OkZcmpStackResult(struct {
    count = eff.count, regs = eff.regs,
    new_sp = eff.new_sp, zero_a0 = eff.zero_a0,
    has_return = eff.return_after, return_target = target,
    return_misaligned = eff.return_after &
                        jump_fault(target, zca_enabled) })
}

$[nova {"category" = "ZCMP_MV", "classes" = 2}]
function compute_zcmp_mv(tag : Tag, ops : ZcmpMvOperands,
                         ctx : SysState) -> ZcmpMvOutcome = {
  let word = ops.word;
  let r1s = word[9..7];
  let r2s = word[4..2];
  let known : bool = tag == TagCmMva01s | tag == TagCmMvsa01;
  let prefix_ok : bool =
    word[15..10] == 0b101011 & word[1..0] == 0b10 &
    (match tag {
      TagCmMva01s => word[6..5] == 0b11,
      TagCmMvsa01 => word[6..5] == 0b01,
      _ => false
    });
  if not(known) then ErrZcmpMv(Uncovered(tag))
  else if not(ctx.enables.cur.zcmp) then ErrZcmpMv(IllegalInst())
  else if not(prefix_ok) then ErrZcmpMv(IllegalInst())
  else if tag == TagCmMvsa01 & r1s == r2s
  then ErrZcmpMv(IllegalInst())
  else if tag == TagCmMva01s
  then OkZcmpMv(struct {
    result_0 = ops.src_val_0, result_1 = ops.src_val_1,
    rd_0 = 0x0A, rd_1 = 0x0B })
  else OkZcmpMv(struct {
    result_0 = ops.src_val_0, result_1 = ops.src_val_1,
    rd_0 = zcmp_sreg_num(r1s), rd_1 = zcmp_sreg_num(r2s) })
}

$[nova {"category" = "ZCMT_TABLE_JUMP", "classes" = 2}]
function compute_table_jump(tag : Tag, ops : TableJumpOperands,
                            ctx : SysState) -> TableJumpOutcome = {
  let word = ops.word;
  let index = word[9..2];
  let known : bool = tag == TagCmJt | tag == TagCmJalt;
  let prefix_ok : bool = word[15..10] == 0b101000 & word[1..0] == 0b10;
  let index_ok : bool = match tag {
    TagCmJt => unsigned(index) < 32,
    TagCmJalt => unsigned(index) >= 32,
    _ => false
  };
  let reg_bytes : int = if ctx.enables.xlen == 32 then 4 else 8;
  let size : bits(8) = if reg_bytes == 4 then 0x04 else 0x08;
  let base = mask_xlen(ctx, ctx.jvt[63..6] @ 0b000000);
  let addr = mask_xlen(ctx,
    base + to_bits_truncate(64, unsigned(index) * reg_bytes));
  if not(known) then ErrTableJump(Uncovered(tag))
  else if not(ctx.enables.cur.zcmt) then ErrTableJump(IllegalInst())
  else if not(prefix_ok) | not(index_ok)
  then ErrTableJump(IllegalInst())
  else if ctx.jvt[5..0] != 0b000000
  then ErrTableJump(IllegalInst())
  else OkTableJump(struct {
    addr = addr, size = size, index = index,
    link = tag == TagCmJalt,
    link_val = mask_xlen(ctx, ops.npc_val),
    kind = KindLoadExecute, eff_priv = eff_priv_of(ctx),
    misaligned = misaligned_of(addr, size) })
}

$[nova {"category" = "ZCMT_TABLE_JUMP_RESULT", "classes" = 2}]
function table_jump_result(tag : Tag, eff : TableJumpEffect,
                           entry : bits(64), zca_enabled : bool)
                           -> TableJumpResultOutcome = {
  let known : bool = tag == TagCmJt | tag == TagCmJalt;
  let raw = if eff.size == 0x04 then zero_extend(entry[31..0])
            else entry;
  let target : bits(64) = [raw with 0 = 0b0];
  if not(known) then ErrTableJumpResult(Uncovered(tag))
  else if eff.link != (tag == TagCmJalt)
  then ErrTableJumpResult(IllegalInst())
  else if jump_fault(target, zca_enabled)
  then ErrTableJumpResult(IllegalInst())
  else OkTableJumpResult(struct {
    new_npc = target, result_0 = eff.link_val,
    link = eff.link })
}

$[nova {"category" = "PSEUDO_OP", "classes" = 1}]
function compute_pseudo_op(tag : Tag, ops : PseudoOperands)
                           -> PseudoOutcome = {
  let word = ops.word;
  if tag != TagM5Op then ErrPseudo(Uncovered(tag))
  else if word[6..0] != 0b1111011 then ErrPseudo(IllegalInst())
  else OkPseudo(struct {
    func = zero_extend(word[31..25]),
    funct3 = zero_extend(word[14..12]),
    rs1 = zero_extend(word[19..15]),
    rs2 = zero_extend(word[24..20]),
    rd = zero_extend(word[11..7]),
    src_val_0 = ops.src_val_0, src_val_1 = ops.src_val_1,
    word = word })
}

/* ================= P3: scalar FP (F/D/Zfh/Zfa) =================
   Seven FPU categories, 114 classes (FPU_RR 34, FPU_RI 15,
   FPU_FMA 12, FPU_COMPARE 15, FPU_FLOAT_TO_INT 20,
   FPU_INT_TO_FLOAT 15, FPU_FLI 3): F and D plus Zfh half and the
   Zfa forms, matching the Nova config (Zfh/Zfhmin/Zfa on,
   Zfbfmin off; no BF16 classes in the 919-class universe, and
   riscv_f32ToBF16 is the one SoftFloat val no admitted class
   reaches). FP loads/stores were admitted in P2. Zfinx/Zdinx/
   Zhinx register-file variants are not admitted (config-off):
   legality requires the F/D/Zfh currentlyEnabled path, exactly
   as the P2 FP load/store entries check enables.cur.

   Operand/result shapes mirror the pyisa FPU dataclasses
   (src_val_* are raw 64-bit register values, H/S NaN-boxed;
   result_0 is the raw 64-bit destination value, H/S results
   NaN-boxed, W results sign-extended) plus `word` (the rm field
   is read from word[14..12] where the encoding has one; the tag
   selects the operation) and, in place of the pyisa frm field,
   the SysState snapshot: frm/fflags/FS come from ctx (fcsr,
   mstatus/vsstatus FS), following the P2 CSR pattern. The
   result carries `flags` (fflags raised by this instruction)
   and `delta`, the threaded post-state snapshot (backend
   convention delta = ctx): fflags accrued via the model's own
   accrue_fflags (precise FS-dirty policy from config) and FS/SD
   dirtied via dirty_fd_context exactly when execute writes an
   F register (all FPU_RR/RI/FMA/INT_TO_FLOAT/FLI results;
   X-destination categories dirty only through accrue_fflags).
   The owner applies delta (or flags) at commit; result_0 goes
   to the destination register the decode snapshot names.

   Legality, in order: tag outside the category is
   Fault::Uncovered; enables legality mirrors the encdec guard
   after primitive-cut substitution (cur.f/d/zfh/zfhmin/zfa,
   xlen for the RV64-only L forms and fmv.x.d/fmv.d.x and the
   RV32-only fmvh.x.d/fmvp.d.x, hs.zvfh in the fli.h guard as
   Sail writes it) and faults IllegalInst; then the P2 FS gate
   (mstatus.FS=0 IllegalInst, virtual vsstatus.FS=0
   VirtualInst); then rounding-mode legality: an instruction rm
   of 101/110 (no encdec clause) or rm=dyn with frm in
   {101,110,111} (config Fcsr_RM_Illegal) faults IllegalInst.
   NaN-boxing follows the model: H/S sources unbox to the
   canonical NaN when the box is invalid, except the transfer
   forms (fmv.x.w/h, fmvh.x.d read raw low/high bits); H/S
   results box with ones. SoftFloat vals are called by their
   Sail names; the backend lowers each to the exact FP runtime
   (see tools/sail-rust/README.md for the runtime contract).
   fmin/fmax/fminm/fmaxm and fsgnj reuse the model's fle and
   fsplit/fmake helpers; fclass transcribes float_classify's
   one-hot encoding over the model's f_is_* predicates (the
   Sail-builtin classifier is outside the backend subset);
   fcvtmod.w.d reuses fcvtmod_helper; the fli constant tables
   are transcribed from the execute clauses. */

struct FpuRrOperands = { src_val_0 : bits(64), src_val_1 : bits(64), word : bits(32) }
struct FpuRiOperands = { src_val_0 : bits(64), word : bits(32) }
struct FpuFmaOperands = { src_val_0 : bits(64), src_val_1 : bits(64), src_val_2 : bits(64), word : bits(32) }
struct FpuCompareOperands = { src_val_0 : bits(64), src_val_1 : bits(64), word : bits(32) }
struct FpuFloatToIntOperands = { src_val_0 : bits(64), word : bits(32) }
struct FpuIntToFloatOperands = { src_val_0 : bits(64), word : bits(32) }
struct FpuFliOperands = { imm : bits(64), word : bits(32) }

struct FpuRrResult = { result_0 : bits(64), flags : bits(5), delta : SysState }
union FpuRrOutcome = { OkFpuRr : FpuRrResult, ErrFpuRr : Fault }
struct FpuRiResult = { result_0 : bits(64), flags : bits(5), delta : SysState }
union FpuRiOutcome = { OkFpuRi : FpuRiResult, ErrFpuRi : Fault }
struct FpuFmaResult = { result_0 : bits(64), flags : bits(5), delta : SysState }
union FpuFmaOutcome = { OkFpuFma : FpuFmaResult, ErrFpuFma : Fault }
struct FpuCompareResult = { result_0 : bits(64), flags : bits(5), delta : SysState }
union FpuCompareOutcome = { OkFpuCompare : FpuCompareResult, ErrFpuCompare : Fault }
struct FpuFloatToIntResult = { result_0 : bits(64), flags : bits(5), delta : SysState }
union FpuFloatToIntOutcome = { OkFpuFloatToInt : FpuFloatToIntResult, ErrFpuFloatToInt : Fault }
struct FpuIntToFloatResult = { result_0 : bits(64), flags : bits(5), delta : SysState }
union FpuIntToFloatOutcome = { OkFpuIntToFloat : FpuIntToFloatResult, ErrFpuIntToFloat : Fault }
struct FpuFliResult = { result_0 : bits(64), flags : bits(5), delta : SysState }
union FpuFliOutcome = { OkFpuFli : FpuFliResult, ErrFpuFli : Fault }

function fp_unbox_h(x : bits(64)) -> bits(16) =
  if x[63..16] == ones() then x[15..0] else 0x7e00
function fp_unbox_s(x : bits(64)) -> bits(32) =
  if x[63..32] == ones() then x[31..0] else 0x7fc00000
function fp_box_h(x : bits(16)) -> bits(64) = ones(48) @ x
function fp_box_s(x : bits(32)) -> bits(64) = ones(32) @ x

/* Rounding-mode selection (select_instr_or_fcsr_rm over the
   snapshot frm; config pins the reserved-frm behavior to
   illegal). None() is an illegal instruction. */
function fp_select_rm(word : bits(32), frm : bits(3)) -> option(bits(3)) = {
  let irm = word[14..12];
  if irm == 0b111
  then if valid_rounding_mode(frm) & frm != 0b111 then Some(frm) else None()
  else if valid_rounding_mode(irm) then Some(irm)
  else None()
}

function fp_sgnj_h(a : bits(16), b : bits(16), mode : int) -> bits(16) = {
  let (s1, e1, m1) = fsplit_H(a);
  let (s2, _, _) = fsplit_H(b);
  fmake_H(match mode { 0 => s2, 1 => 0b1 ^ s2, _ => s1 ^ s2 }, e1, m1)
}
function fp_sgnj_s(a : bits(32), b : bits(32), mode : int) -> bits(32) = {
  let (s1, e1, m1) = fsplit_S(a);
  let (s2, _, _) = fsplit_S(b);
  fmake_S(match mode { 0 => s2, 1 => 0b1 ^ s2, _ => s1 ^ s2 }, e1, m1)
}
function fp_sgnj_d(a : bits(64), b : bits(64), mode : int) -> bits(64) = {
  let (s1, e1, m1) = fsplit_D(a);
  let (s2, _, _) = fsplit_D(b);
  fmake_D(match mode { 0 => s2, 1 => 0b1 ^ s2, _ => s1 ^ s2 }, e1, m1)
}

/* fmin/fmax (is_m = false) and Zfa fminm/fmaxm (is_m = true:
   either NaN gives the canonical NaN), transcribed from the
   execute clauses over the model's fle_* helpers. */
function fp_min_h(a : bits(16), b : bits(16), is_m : bool) -> (bits(5), bits(16)) = {
  let (le, fflags) = fle_H(a, b, true);
  let r = if (is_m & (f_is_NaN_H(a) | f_is_NaN_H(b))) |
             (f_is_NaN_H(a) & f_is_NaN_H(b)) then 0x7e00
          else if f_is_NaN_H(a) then b
          else if f_is_NaN_H(b) then a
          else if f_is_neg_zero_H(a) & f_is_pos_zero_H(b) then a
          else if f_is_neg_zero_H(b) & f_is_pos_zero_H(a) then b
          else if le then a else b;
  (fflags, r)
}
function fp_max_h(a : bits(16), b : bits(16), is_m : bool) -> (bits(5), bits(16)) = {
  let (le, fflags) = fle_H(b, a, true);
  let r = if (is_m & (f_is_NaN_H(a) | f_is_NaN_H(b))) |
             (f_is_NaN_H(a) & f_is_NaN_H(b)) then 0x7e00
          else if f_is_NaN_H(a) then b
          else if f_is_NaN_H(b) then a
          else if f_is_neg_zero_H(a) & f_is_pos_zero_H(b) then b
          else if f_is_neg_zero_H(b) & f_is_pos_zero_H(a) then a
          else if le then a else b;
  (fflags, r)
}
function fp_min_s(a : bits(32), b : bits(32), is_m : bool) -> (bits(5), bits(32)) = {
  let (le, fflags) = fle_S(a, b, true);
  let r = if (is_m & (f_is_NaN_S(a) | f_is_NaN_S(b))) |
             (f_is_NaN_S(a) & f_is_NaN_S(b)) then 0x7fc00000
          else if f_is_NaN_S(a) then b
          else if f_is_NaN_S(b) then a
          else if f_is_neg_zero_S(a) & f_is_pos_zero_S(b) then a
          else if f_is_neg_zero_S(b) & f_is_pos_zero_S(a) then b
          else if le then a else b;
  (fflags, r)
}
function fp_max_s(a : bits(32), b : bits(32), is_m : bool) -> (bits(5), bits(32)) = {
  let (le, fflags) = fle_S(b, a, true);
  let r = if (is_m & (f_is_NaN_S(a) | f_is_NaN_S(b))) |
             (f_is_NaN_S(a) & f_is_NaN_S(b)) then 0x7fc00000
          else if f_is_NaN_S(a) then b
          else if f_is_NaN_S(b) then a
          else if f_is_neg_zero_S(a) & f_is_pos_zero_S(b) then b
          else if f_is_neg_zero_S(b) & f_is_pos_zero_S(a) then a
          else if le then a else b;
  (fflags, r)
}
function fp_min_d(a : bits(64), b : bits(64), is_m : bool) -> (bits(5), bits(64)) = {
  let (le, fflags) = fle_D(a, b, true);
  let r = if (is_m & (f_is_NaN_D(a) | f_is_NaN_D(b))) |
             (f_is_NaN_D(a) & f_is_NaN_D(b)) then 0x7ff8000000000000
          else if f_is_NaN_D(a) then b
          else if f_is_NaN_D(b) then a
          else if f_is_neg_zero_D(a) & f_is_pos_zero_D(b) then a
          else if f_is_neg_zero_D(b) & f_is_pos_zero_D(a) then b
          else if le then a else b;
  (fflags, r)
}
function fp_max_d(a : bits(64), b : bits(64), is_m : bool) -> (bits(5), bits(64)) = {
  let (le, fflags) = fle_D(b, a, true);
  let r = if (is_m & (f_is_NaN_D(a) | f_is_NaN_D(b))) |
             (f_is_NaN_D(a) & f_is_NaN_D(b)) then 0x7ff8000000000000
          else if f_is_NaN_D(a) then b
          else if f_is_NaN_D(b) then a
          else if f_is_neg_zero_D(a) & f_is_pos_zero_D(b) then b
          else if f_is_neg_zero_D(b) & f_is_pos_zero_D(a) then a
          else if le then a else b;
  (fflags, r)
}

/* fclass one-hot (float_class_onehot_bits order) over the
   model's f_is_* predicates. */
function fp_class_h(x : bits(16)) -> bits(64) = zero_extend(
  if f_is_neg_inf_H(x) then 0b0000000001
  else if f_is_neg_norm_H(x) then 0b0000000010
  else if f_is_neg_subnorm_H(x) then 0b0000000100
  else if f_is_neg_zero_H(x) then 0b0000001000
  else if f_is_pos_zero_H(x) then 0b0000010000
  else if f_is_pos_subnorm_H(x) then 0b0000100000
  else if f_is_pos_norm_H(x) then 0b0001000000
  else if f_is_pos_inf_H(x) then 0b0010000000
  else if f_is_SNaN_H(x) then 0b0100000000
  else 0b1000000000)
function fp_class_s(x : bits(32)) -> bits(64) = zero_extend(
  if f_is_neg_inf_S(x) then 0b0000000001
  else if f_is_neg_norm_S(x) then 0b0000000010
  else if f_is_neg_subnorm_S(x) then 0b0000000100
  else if f_is_neg_zero_S(x) then 0b0000001000
  else if f_is_pos_zero_S(x) then 0b0000010000
  else if f_is_pos_subnorm_S(x) then 0b0000100000
  else if f_is_pos_norm_S(x) then 0b0001000000
  else if f_is_pos_inf_S(x) then 0b0010000000
  else if f_is_SNaN_S(x) then 0b0100000000
  else 0b1000000000)
function fp_class_d(x : bits(64)) -> bits(64) = zero_extend(
  if f_is_neg_inf_D(x) then 0b0000000001
  else if f_is_neg_norm_D(x) then 0b0000000010
  else if f_is_neg_subnorm_D(x) then 0b0000000100
  else if f_is_neg_zero_D(x) then 0b0000001000
  else if f_is_pos_zero_D(x) then 0b0000010000
  else if f_is_pos_subnorm_D(x) then 0b0000100000
  else if f_is_pos_norm_D(x) then 0b0001000000
  else if f_is_pos_inf_D(x) then 0b0010000000
  else if f_is_SNaN_D(x) then 0b0100000000
  else 0b1000000000)

/* fli constant tables, transcribed from the Zfa execute clauses. */
function fp_fli_h(idx : bits(5)) -> bits(16) = match idx {
  0b00000 => 0xbc00, 0b00001 => 0x0400, 0b00010 => 0x0100, 0b00011 => 0x0200,
  0b00100 => 0x1c00, 0b00101 => 0x2000, 0b00110 => 0x2c00, 0b00111 => 0x3000,
  0b01000 => 0x3400, 0b01001 => 0x3500, 0b01010 => 0x3600, 0b01011 => 0x3700,
  0b01100 => 0x3800, 0b01101 => 0x3900, 0b01110 => 0x3a00, 0b01111 => 0x3b00,
  0b10000 => 0x3c00, 0b10001 => 0x3d00, 0b10010 => 0x3e00, 0b10011 => 0x3f00,
  0b10100 => 0x4000, 0b10101 => 0x4100, 0b10110 => 0x4200, 0b10111 => 0x4400,
  0b11000 => 0x4800, 0b11001 => 0x4c00, 0b11010 => 0x5800, 0b11011 => 0x5c00,
  0b11100 => 0x7800, 0b11101 => 0x7c00, 0b11110 => 0x7c00, 0b11111 => 0x7e00
}
function fp_fli_s(idx : bits(5)) -> bits(32) = match idx {
  0b00000 => 0xbf800000, 0b00001 => 0x00800000, 0b00010 => 0x37800000, 0b00011 => 0x38000000,
  0b00100 => 0x3b800000, 0b00101 => 0x3c000000, 0b00110 => 0x3d800000, 0b00111 => 0x3e000000,
  0b01000 => 0x3e800000, 0b01001 => 0x3ea00000, 0b01010 => 0x3ec00000, 0b01011 => 0x3ee00000,
  0b01100 => 0x3f000000, 0b01101 => 0x3f200000, 0b01110 => 0x3f400000, 0b01111 => 0x3f600000,
  0b10000 => 0x3f800000, 0b10001 => 0x3fa00000, 0b10010 => 0x3fc00000, 0b10011 => 0x3fe00000,
  0b10100 => 0x40000000, 0b10101 => 0x40200000, 0b10110 => 0x40400000, 0b10111 => 0x40800000,
  0b11000 => 0x41000000, 0b11001 => 0x41800000, 0b11010 => 0x43000000, 0b11011 => 0x43800000,
  0b11100 => 0x47000000, 0b11101 => 0x47800000, 0b11110 => 0x7f800000, 0b11111 => 0x7fc00000
}
function fp_fli_d(idx : bits(5)) -> bits(64) = match idx {
  0b00000 => 0xbff0000000000000, 0b00001 => 0x0010000000000000,
  0b00010 => 0x3ef0000000000000, 0b00011 => 0x3f00000000000000,
  0b00100 => 0x3f70000000000000, 0b00101 => 0x3f80000000000000,
  0b00110 => 0x3fb0000000000000, 0b00111 => 0x3fc0000000000000,
  0b01000 => 0x3fd0000000000000, 0b01001 => 0x3fd4000000000000,
  0b01010 => 0x3fd8000000000000, 0b01011 => 0x3fdc000000000000,
  0b01100 => 0x3fe0000000000000, 0b01101 => 0x3fe4000000000000,
  0b01110 => 0x3fe8000000000000, 0b01111 => 0x3fec000000000000,
  0b10000 => 0x3ff0000000000000, 0b10001 => 0x3ff4000000000000,
  0b10010 => 0x3ff8000000000000, 0b10011 => 0x3ffc000000000000,
  0b10100 => 0x4000000000000000, 0b10101 => 0x4004000000000000,
  0b10110 => 0x4008000000000000, 0b10111 => 0x4010000000000000,
  0b11000 => 0x4020000000000000, 0b11001 => 0x4030000000000000,
  0b11010 => 0x4060000000000000, 0b11011 => 0x4070000000000000,
  0b11100 => 0x40e0000000000000, 0b11101 => 0x40f0000000000000,
  0b11110 => 0x7ff0000000000000, 0b11111 => 0x7ff8000000000000
}

function fp_category_of(tag : Tag) -> Category = match tag {
    TagFaddH => CatFpuRr,
    TagFsubH => CatFpuRr,
    TagFmulH => CatFpuRr,
    TagFdivH => CatFpuRr,
    TagFaddS => CatFpuRr,
    TagFsubS => CatFpuRr,
    TagFmulS => CatFpuRr,
    TagFdivS => CatFpuRr,
    TagFaddD => CatFpuRr,
    TagFsubD => CatFpuRr,
    TagFmulD => CatFpuRr,
    TagFdivD => CatFpuRr,
    TagFsgnjH => CatFpuRr,
    TagFsgnjnH => CatFpuRr,
    TagFsgnjxH => CatFpuRr,
    TagFminH => CatFpuRr,
    TagFmaxH => CatFpuRr,
    TagFsgnjS => CatFpuRr,
    TagFsgnjnS => CatFpuRr,
    TagFsgnjxS => CatFpuRr,
    TagFminS => CatFpuRr,
    TagFmaxS => CatFpuRr,
    TagFsgnjD => CatFpuRr,
    TagFsgnjnD => CatFpuRr,
    TagFsgnjxD => CatFpuRr,
    TagFminD => CatFpuRr,
    TagFmaxD => CatFpuRr,
    TagFminmH => CatFpuRr,
    TagFmaxmH => CatFpuRr,
    TagFminmS => CatFpuRr,
    TagFmaxmS => CatFpuRr,
    TagFminmD => CatFpuRr,
    TagFmaxmD => CatFpuRr,
    TagFmvpDX => CatFpuRr,
    TagFsqrtH => CatFpuRi,
    TagFsqrtS => CatFpuRi,
    TagFsqrtD => CatFpuRi,
    TagFcvtDH => CatFpuRi,
    TagFcvtDS => CatFpuRi,
    TagFcvtHD => CatFpuRi,
    TagFcvtHS => CatFpuRi,
    TagFcvtSD => CatFpuRi,
    TagFcvtSH => CatFpuRi,
    TagFroundH => CatFpuRi,
    TagFroundnxH => CatFpuRi,
    TagFroundS => CatFpuRi,
    TagFroundnxS => CatFpuRi,
    TagFroundD => CatFpuRi,
    TagFroundnxD => CatFpuRi,
    TagFmaddH => CatFpuFma,
    TagFmsubH => CatFpuFma,
    TagFnmaddH => CatFpuFma,
    TagFnmsubH => CatFpuFma,
    TagFmaddS => CatFpuFma,
    TagFmsubS => CatFpuFma,
    TagFnmaddS => CatFpuFma,
    TagFnmsubS => CatFpuFma,
    TagFmaddD => CatFpuFma,
    TagFmsubD => CatFpuFma,
    TagFnmaddD => CatFpuFma,
    TagFnmsubD => CatFpuFma,
    TagFeqH => CatFpuCompare,
    TagFltH => CatFpuCompare,
    TagFleH => CatFpuCompare,
    TagFeqS => CatFpuCompare,
    TagFltS => CatFpuCompare,
    TagFleS => CatFpuCompare,
    TagFeqD => CatFpuCompare,
    TagFltD => CatFpuCompare,
    TagFleD => CatFpuCompare,
    TagFleqH => CatFpuCompare,
    TagFltqH => CatFpuCompare,
    TagFleqS => CatFpuCompare,
    TagFltqS => CatFpuCompare,
    TagFleqD => CatFpuCompare,
    TagFltqD => CatFpuCompare,
    TagFclassH => CatFpuFloatToInt,
    TagFclassS => CatFpuFloatToInt,
    TagFclassD => CatFpuFloatToInt,
    TagFcvtWH => CatFpuFloatToInt,
    TagFcvtWuH => CatFpuFloatToInt,
    TagFcvtLH => CatFpuFloatToInt,
    TagFcvtLuH => CatFpuFloatToInt,
    TagFcvtWS => CatFpuFloatToInt,
    TagFcvtWuS => CatFpuFloatToInt,
    TagFcvtLS => CatFpuFloatToInt,
    TagFcvtLuS => CatFpuFloatToInt,
    TagFcvtWD => CatFpuFloatToInt,
    TagFcvtWuD => CatFpuFloatToInt,
    TagFcvtLD => CatFpuFloatToInt,
    TagFcvtLuD => CatFpuFloatToInt,
    TagFcvtmodWD => CatFpuFloatToInt,
    TagFmvXD => CatFpuFloatToInt,
    TagFmvXH => CatFpuFloatToInt,
    TagFmvXW => CatFpuFloatToInt,
    TagFmvhXD => CatFpuFloatToInt,
    TagFcvtHW => CatFpuIntToFloat,
    TagFcvtHWu => CatFpuIntToFloat,
    TagFcvtHL => CatFpuIntToFloat,
    TagFcvtHLu => CatFpuIntToFloat,
    TagFcvtSW => CatFpuIntToFloat,
    TagFcvtSWu => CatFpuIntToFloat,
    TagFcvtSL => CatFpuIntToFloat,
    TagFcvtSLu => CatFpuIntToFloat,
    TagFcvtDW => CatFpuIntToFloat,
    TagFcvtDWu => CatFpuIntToFloat,
    TagFcvtDL => CatFpuIntToFloat,
    TagFcvtDLu => CatFpuIntToFloat,
    TagFmvDX => CatFpuIntToFloat,
    TagFmvHX => CatFpuIntToFloat,
    TagFmvWX => CatFpuIntToFloat,
    TagFliD => CatFpuFli,
    TagFliH => CatFpuFli,
    TagFliS => CatFpuFli,
    _ => CatUnknown
  }

function fp_enabled(tag : Tag, cur : ExtSet, hs : ExtSet, xlen : range(32, 64)) -> bool = match tag {
    TagFaddH => cur.zfh,
    TagFsubH => cur.zfh,
    TagFmulH => cur.zfh,
    TagFdivH => cur.zfh,
    TagFaddS => cur.f,
    TagFsubS => cur.f,
    TagFmulS => cur.f,
    TagFdivS => cur.f,
    TagFaddD => cur.d,
    TagFsubD => cur.d,
    TagFmulD => cur.d,
    TagFdivD => cur.d,
    TagFsgnjH => cur.zfh,
    TagFsgnjnH => cur.zfh,
    TagFsgnjxH => cur.zfh,
    TagFminH => cur.zfh,
    TagFmaxH => cur.zfh,
    TagFsgnjS => cur.f,
    TagFsgnjnS => cur.f,
    TagFsgnjxS => cur.f,
    TagFminS => cur.f,
    TagFmaxS => cur.f,
    TagFsgnjD => cur.d,
    TagFsgnjnD => cur.d,
    TagFsgnjxD => cur.d,
    TagFminD => cur.d,
    TagFmaxD => cur.d,
    TagFminmH => cur.zfh & cur.zfa,
    TagFmaxmH => cur.zfh & cur.zfa,
    TagFminmS => cur.zfa,
    TagFmaxmS => cur.zfa,
    TagFminmD => cur.d & cur.zfa,
    TagFmaxmD => cur.d & cur.zfa,
    TagFmvpDX => cur.d & cur.zfa & xlen == 32,
    TagFsqrtH => cur.zfh,
    TagFsqrtS => cur.f,
    TagFsqrtD => cur.d,
    TagFcvtDH => cur.zfhmin & cur.d,
    TagFcvtDS => cur.d,
    TagFcvtHD => cur.zfhmin & cur.d,
    TagFcvtHS => cur.zfhmin,
    TagFcvtSD => cur.d,
    TagFcvtSH => cur.zfhmin,
    TagFroundH => cur.zfh & cur.zfa,
    TagFroundnxH => cur.zfh & cur.zfa,
    TagFroundS => cur.zfa,
    TagFroundnxS => cur.zfa,
    TagFroundD => cur.d & cur.zfa,
    TagFroundnxD => cur.d & cur.zfa,
    TagFmaddH => cur.zfh,
    TagFmsubH => cur.zfh,
    TagFnmaddH => cur.zfh,
    TagFnmsubH => cur.zfh,
    TagFmaddS => cur.f,
    TagFmsubS => cur.f,
    TagFnmaddS => cur.f,
    TagFnmsubS => cur.f,
    TagFmaddD => cur.d,
    TagFmsubD => cur.d,
    TagFnmaddD => cur.d,
    TagFnmsubD => cur.d,
    TagFeqH => cur.zfh,
    TagFltH => cur.zfh,
    TagFleH => cur.zfh,
    TagFeqS => cur.f,
    TagFltS => cur.f,
    TagFleS => cur.f,
    TagFeqD => cur.d,
    TagFltD => cur.d,
    TagFleD => cur.d,
    TagFleqH => cur.zfh & cur.zfa,
    TagFltqH => cur.zfh & cur.zfa,
    TagFleqS => cur.zfa,
    TagFltqS => cur.zfa,
    TagFleqD => cur.d & cur.zfa,
    TagFltqD => cur.d & cur.zfa,
    TagFclassH => cur.zfh,
    TagFclassS => cur.f,
    TagFclassD => cur.d,
    TagFcvtWH => cur.zfh,
    TagFcvtWuH => cur.zfh,
    TagFcvtLH => cur.zfh & xlen == 64,
    TagFcvtLuH => cur.zfh & xlen == 64,
    TagFcvtWS => cur.f,
    TagFcvtWuS => cur.f,
    TagFcvtLS => cur.f & xlen == 64,
    TagFcvtLuS => cur.f & xlen == 64,
    TagFcvtWD => cur.d,
    TagFcvtWuD => cur.d,
    TagFcvtLD => cur.d & xlen == 64,
    TagFcvtLuD => cur.d & xlen == 64,
    TagFcvtmodWD => cur.d & cur.zfa,
    TagFmvXD => cur.d & xlen == 64,
    TagFmvXH => cur.zfhmin | cur.zfbfmin,
    TagFmvXW => cur.f,
    TagFmvhXD => cur.d & cur.zfa & xlen == 32,
    TagFcvtHW => cur.zfh,
    TagFcvtHWu => cur.zfh,
    TagFcvtHL => cur.zfh & xlen == 64,
    TagFcvtHLu => cur.zfh & xlen == 64,
    TagFcvtSW => cur.f,
    TagFcvtSWu => cur.f,
    TagFcvtSL => cur.f & xlen == 64,
    TagFcvtSLu => cur.f & xlen == 64,
    TagFcvtDW => cur.d,
    TagFcvtDWu => cur.d,
    TagFcvtDL => cur.d & xlen == 64,
    TagFcvtDLu => cur.d & xlen == 64,
    TagFmvDX => cur.d & xlen == 64,
    TagFmvHX => cur.zfhmin | cur.zfbfmin,
    TagFmvWX => cur.f,
    TagFliD => cur.d & cur.zfa,
    TagFliH => (cur.zfh | hs.zvfh) & cur.zfa,
    TagFliS => cur.zfa,
    _ => false
  }

function fp_needs_rm(tag : Tag) -> bool = match tag {
    TagFaddH => true,
    TagFsubH => true,
    TagFmulH => true,
    TagFdivH => true,
    TagFaddS => true,
    TagFsubS => true,
    TagFmulS => true,
    TagFdivS => true,
    TagFaddD => true,
    TagFsubD => true,
    TagFmulD => true,
    TagFdivD => true,
    TagFsqrtH => true,
    TagFsqrtS => true,
    TagFsqrtD => true,
    TagFcvtDH => true,
    TagFcvtDS => true,
    TagFcvtHD => true,
    TagFcvtHS => true,
    TagFcvtSD => true,
    TagFcvtSH => true,
    TagFroundH => true,
    TagFroundnxH => true,
    TagFroundS => true,
    TagFroundnxS => true,
    TagFroundD => true,
    TagFroundnxD => true,
    TagFmaddH => true,
    TagFmsubH => true,
    TagFnmaddH => true,
    TagFnmsubH => true,
    TagFmaddS => true,
    TagFmsubS => true,
    TagFnmaddS => true,
    TagFnmsubS => true,
    TagFmaddD => true,
    TagFmsubD => true,
    TagFnmaddD => true,
    TagFnmsubD => true,
    TagFcvtWH => true,
    TagFcvtWuH => true,
    TagFcvtLH => true,
    TagFcvtLuH => true,
    TagFcvtWS => true,
    TagFcvtWuS => true,
    TagFcvtLS => true,
    TagFcvtLuS => true,
    TagFcvtWD => true,
    TagFcvtWuD => true,
    TagFcvtLD => true,
    TagFcvtLuD => true,
    TagFcvtHW => true,
    TagFcvtHWu => true,
    TagFcvtHL => true,
    TagFcvtHLu => true,
    TagFcvtSW => true,
    TagFcvtSWu => true,
    TagFcvtSL => true,
    TagFcvtSLu => true,
    TagFcvtDW => true,
    TagFcvtDWu => true,
    TagFcvtDL => true,
    TagFcvtDLu => true,
    _ => false
  }

$[nova {"category" = "FPU_RR", "classes" = 34}]
function compute_fpu_rr(tag : Tag, ops : FpuRrOperands, ctx : SysState) -> FpuRrOutcome = {
  let a = ops.src_val_0;
  let a_h = fp_unbox_h(a);
  let a_s = fp_unbox_s(a);
  let b = ops.src_val_1;
  let b_h = fp_unbox_h(b);
  let b_s = fp_unbox_s(b);
  if fp_category_of(tag) != CatFpuRr then ErrFpuRr(Uncovered(tag))
  else if not(fp_enabled(tag, ctx.enables.cur, ctx.enables.hs, ctx.enables.xlen))
  then ErrFpuRr(IllegalInst())
  else match fs_fault(ctx) {
    Some(f) => ErrFpuRr(f),
    None() => match if fp_needs_rm(tag)
                    then fp_select_rm(ops.word, ctx.fcsr.bits[7..5])
                    else Some(0b000) {
      None() => ErrFpuRr(IllegalInst()),
      Some(rm) => {
        let (flags, result) : (bits(5), bits(64)) = match tag {
    TagFaddH => { let (f, r) = riscv_f16Add(rm, a_h, b_h); (f, fp_box_h(r)) },
    TagFsubH => { let (f, r) = riscv_f16Sub(rm, a_h, b_h); (f, fp_box_h(r)) },
    TagFmulH => { let (f, r) = riscv_f16Mul(rm, a_h, b_h); (f, fp_box_h(r)) },
    TagFdivH => { let (f, r) = riscv_f16Div(rm, a_h, b_h); (f, fp_box_h(r)) },
    TagFaddS => { let (f, r) = riscv_f32Add(rm, a_s, b_s); (f, fp_box_s(r)) },
    TagFsubS => { let (f, r) = riscv_f32Sub(rm, a_s, b_s); (f, fp_box_s(r)) },
    TagFmulS => { let (f, r) = riscv_f32Mul(rm, a_s, b_s); (f, fp_box_s(r)) },
    TagFdivS => { let (f, r) = riscv_f32Div(rm, a_s, b_s); (f, fp_box_s(r)) },
    TagFaddD => { let (f, r) = riscv_f64Add(rm, a, b); (f, r) },
    TagFsubD => { let (f, r) = riscv_f64Sub(rm, a, b); (f, r) },
    TagFmulD => { let (f, r) = riscv_f64Mul(rm, a, b); (f, r) },
    TagFdivD => { let (f, r) = riscv_f64Div(rm, a, b); (f, r) },
    TagFsgnjH => (zeros(), fp_box_h(fp_sgnj_h(a_h, b_h, 0))),
    TagFsgnjnH => (zeros(), fp_box_h(fp_sgnj_h(a_h, b_h, 1))),
    TagFsgnjxH => (zeros(), fp_box_h(fp_sgnj_h(a_h, b_h, 2))),
    TagFminH => { let (f, r) = fp_min_h(a_h, b_h, false); (f, fp_box_h(r)) },
    TagFmaxH => { let (f, r) = fp_max_h(a_h, b_h, false); (f, fp_box_h(r)) },
    TagFsgnjS => (zeros(), fp_box_s(fp_sgnj_s(a_s, b_s, 0))),
    TagFsgnjnS => (zeros(), fp_box_s(fp_sgnj_s(a_s, b_s, 1))),
    TagFsgnjxS => (zeros(), fp_box_s(fp_sgnj_s(a_s, b_s, 2))),
    TagFminS => { let (f, r) = fp_min_s(a_s, b_s, false); (f, fp_box_s(r)) },
    TagFmaxS => { let (f, r) = fp_max_s(a_s, b_s, false); (f, fp_box_s(r)) },
    TagFsgnjD => (zeros(), fp_sgnj_d(a, b, 0)),
    TagFsgnjnD => (zeros(), fp_sgnj_d(a, b, 1)),
    TagFsgnjxD => (zeros(), fp_sgnj_d(a, b, 2)),
    TagFminD => { let (f, r) = fp_min_d(a, b, false); (f, r) },
    TagFmaxD => { let (f, r) = fp_max_d(a, b, false); (f, r) },
    TagFminmH => { let (f, r) = fp_min_h(a_h, b_h, true); (f, fp_box_h(r)) },
    TagFmaxmH => { let (f, r) = fp_max_h(a_h, b_h, true); (f, fp_box_h(r)) },
    TagFminmS => { let (f, r) = fp_min_s(a_s, b_s, true); (f, fp_box_s(r)) },
    TagFmaxmS => { let (f, r) = fp_max_s(a_s, b_s, true); (f, fp_box_s(r)) },
    TagFminmD => { let (f, r) = fp_min_d(a, b, true); (f, r) },
    TagFmaxmD => { let (f, r) = fp_max_d(a, b, true); (f, r) },
    TagFmvpDX => (zeros(), b[31..0] @ a[31..0]),
          _ => (zeros(), zeros())
        };
        accrue_fflags(flags);
      dirty_fd_context();
        OkFpuRr(struct { result_0 = result, flags = flags, delta = ctx })
      }
    }
  }
}

$[nova {"category" = "FPU_RI", "classes" = 15}]
function compute_fpu_ri(tag : Tag, ops : FpuRiOperands, ctx : SysState) -> FpuRiOutcome = {
  let a = ops.src_val_0;
  let a_h = fp_unbox_h(a);
  let a_s = fp_unbox_s(a);
  if fp_category_of(tag) != CatFpuRi then ErrFpuRi(Uncovered(tag))
  else if not(fp_enabled(tag, ctx.enables.cur, ctx.enables.hs, ctx.enables.xlen))
  then ErrFpuRi(IllegalInst())
  else match fs_fault(ctx) {
    Some(f) => ErrFpuRi(f),
    None() => match if fp_needs_rm(tag)
                    then fp_select_rm(ops.word, ctx.fcsr.bits[7..5])
                    else Some(0b000) {
      None() => ErrFpuRi(IllegalInst()),
      Some(rm) => {
        let (flags, result) : (bits(5), bits(64)) = match tag {
    TagFsqrtH => { let (f, r) = riscv_f16Sqrt(rm, a_h); (f, fp_box_h(r)) },
    TagFsqrtS => { let (f, r) = riscv_f32Sqrt(rm, a_s); (f, fp_box_s(r)) },
    TagFsqrtD => { let (f, r) = riscv_f64Sqrt(rm, a); (f, r) },
    TagFcvtDH => { let (f, r) = riscv_f16ToF64(rm, a_h); (f, r) },
    TagFcvtDS => { let (f, r) = riscv_f32ToF64(rm, a_s); (f, r) },
    TagFcvtHD => { let (f, r) = riscv_f64ToF16(rm, a); (f, fp_box_h(r)) },
    TagFcvtHS => { let (f, r) = riscv_f32ToF16(rm, a_s); (f, fp_box_h(r)) },
    TagFcvtSD => { let (f, r) = riscv_f64ToF32(rm, a); (f, fp_box_s(r)) },
    TagFcvtSH => { let (f, r) = riscv_f16ToF32(rm, a_h); (f, fp_box_s(r)) },
    TagFroundH => { let (f, r) = riscv_f16roundToInt(rm, a_h, false); (f, fp_box_h(r)) },
    TagFroundnxH => { let (f, r) = riscv_f16roundToInt(rm, a_h, true); (f, fp_box_h(r)) },
    TagFroundS => { let (f, r) = riscv_f32roundToInt(rm, a_s, false); (f, fp_box_s(r)) },
    TagFroundnxS => { let (f, r) = riscv_f32roundToInt(rm, a_s, true); (f, fp_box_s(r)) },
    TagFroundD => { let (f, r) = riscv_f64roundToInt(rm, a, false); (f, r) },
    TagFroundnxD => { let (f, r) = riscv_f64roundToInt(rm, a, true); (f, r) },
          _ => (zeros(), zeros())
        };
        accrue_fflags(flags);
      dirty_fd_context();
        OkFpuRi(struct { result_0 = result, flags = flags, delta = ctx })
      }
    }
  }
}

$[nova {"category" = "FPU_FMA", "classes" = 12}]
function compute_fpu_fma(tag : Tag, ops : FpuFmaOperands, ctx : SysState) -> FpuFmaOutcome = {
  let a = ops.src_val_0;
  let a_h = fp_unbox_h(a);
  let a_s = fp_unbox_s(a);
  let b = ops.src_val_1;
  let b_h = fp_unbox_h(b);
  let b_s = fp_unbox_s(b);
  let c = ops.src_val_2;
  let c_h = fp_unbox_h(c);
  let c_s = fp_unbox_s(c);
  if fp_category_of(tag) != CatFpuFma then ErrFpuFma(Uncovered(tag))
  else if not(fp_enabled(tag, ctx.enables.cur, ctx.enables.hs, ctx.enables.xlen))
  then ErrFpuFma(IllegalInst())
  else match fs_fault(ctx) {
    Some(f) => ErrFpuFma(f),
    None() => match if fp_needs_rm(tag)
                    then fp_select_rm(ops.word, ctx.fcsr.bits[7..5])
                    else Some(0b000) {
      None() => ErrFpuFma(IllegalInst()),
      Some(rm) => {
        let (flags, result) : (bits(5), bits(64)) = match tag {
    TagFmaddH => { let (f, r) = riscv_f16MulAdd(rm, a_h, b_h, c_h); (f, fp_box_h(r)) },
    TagFmsubH => { let (f, r) = riscv_f16MulAdd(rm, a_h, b_h, negate_H(c_h)); (f, fp_box_h(r)) },
    TagFnmaddH => { let (f, r) = riscv_f16MulAdd(rm, negate_H(a_h), b_h, negate_H(c_h)); (f, fp_box_h(r)) },
    TagFnmsubH => { let (f, r) = riscv_f16MulAdd(rm, negate_H(a_h), b_h, c_h); (f, fp_box_h(r)) },
    TagFmaddS => { let (f, r) = riscv_f32MulAdd(rm, a_s, b_s, c_s); (f, fp_box_s(r)) },
    TagFmsubS => { let (f, r) = riscv_f32MulAdd(rm, a_s, b_s, negate_S(c_s)); (f, fp_box_s(r)) },
    TagFnmaddS => { let (f, r) = riscv_f32MulAdd(rm, negate_S(a_s), b_s, negate_S(c_s)); (f, fp_box_s(r)) },
    TagFnmsubS => { let (f, r) = riscv_f32MulAdd(rm, negate_S(a_s), b_s, c_s); (f, fp_box_s(r)) },
    TagFmaddD => { let (f, r) = riscv_f64MulAdd(rm, a, b, c); (f, r) },
    TagFmsubD => { let (f, r) = riscv_f64MulAdd(rm, a, b, negate_D(c)); (f, r) },
    TagFnmaddD => { let (f, r) = riscv_f64MulAdd(rm, negate_D(a), b, negate_D(c)); (f, r) },
    TagFnmsubD => { let (f, r) = riscv_f64MulAdd(rm, negate_D(a), b, c); (f, r) },
          _ => (zeros(), zeros())
        };
        accrue_fflags(flags);
      dirty_fd_context();
        OkFpuFma(struct { result_0 = result, flags = flags, delta = ctx })
      }
    }
  }
}

$[nova {"category" = "FPU_COMPARE", "classes" = 15}]
function compute_fpu_compare(tag : Tag, ops : FpuCompareOperands, ctx : SysState) -> FpuCompareOutcome = {
  let a = ops.src_val_0;
  let a_h = fp_unbox_h(a);
  let a_s = fp_unbox_s(a);
  let b = ops.src_val_1;
  let b_h = fp_unbox_h(b);
  let b_s = fp_unbox_s(b);
  if fp_category_of(tag) != CatFpuCompare then ErrFpuCompare(Uncovered(tag))
  else if not(fp_enabled(tag, ctx.enables.cur, ctx.enables.hs, ctx.enables.xlen))
  then ErrFpuCompare(IllegalInst())
  else match fs_fault(ctx) {
    Some(f) => ErrFpuCompare(f),
    None() => match if fp_needs_rm(tag)
                    then fp_select_rm(ops.word, ctx.fcsr.bits[7..5])
                    else Some(0b000) {
      None() => ErrFpuCompare(IllegalInst()),
      Some(_) => {
        let (flags, result) : (bits(5), bits(64)) = match tag {
    TagFeqH => { let (f, r) = riscv_f16Eq(a_h, b_h); (f, zero_extend(bool_to_bit(r))) },
    TagFltH => { let (f, r) = riscv_f16Lt(a_h, b_h); (f, zero_extend(bool_to_bit(r))) },
    TagFleH => { let (f, r) = riscv_f16Le(a_h, b_h); (f, zero_extend(bool_to_bit(r))) },
    TagFeqS => { let (f, r) = riscv_f32Eq(a_s, b_s); (f, zero_extend(bool_to_bit(r))) },
    TagFltS => { let (f, r) = riscv_f32Lt(a_s, b_s); (f, zero_extend(bool_to_bit(r))) },
    TagFleS => { let (f, r) = riscv_f32Le(a_s, b_s); (f, zero_extend(bool_to_bit(r))) },
    TagFeqD => { let (f, r) = riscv_f64Eq(a, b); (f, zero_extend(bool_to_bit(r))) },
    TagFltD => { let (f, r) = riscv_f64Lt(a, b); (f, zero_extend(bool_to_bit(r))) },
    TagFleD => { let (f, r) = riscv_f64Le(a, b); (f, zero_extend(bool_to_bit(r))) },
    TagFleqH => { let (f, r) = riscv_f16Le_quiet(a_h, b_h); (f, zero_extend(bool_to_bit(r))) },
    TagFltqH => { let (f, r) = riscv_f16Lt_quiet(a_h, b_h); (f, zero_extend(bool_to_bit(r))) },
    TagFleqS => { let (f, r) = riscv_f32Le_quiet(a_s, b_s); (f, zero_extend(bool_to_bit(r))) },
    TagFltqS => { let (f, r) = riscv_f32Lt_quiet(a_s, b_s); (f, zero_extend(bool_to_bit(r))) },
    TagFleqD => { let (f, r) = riscv_f64Le_quiet(a, b); (f, zero_extend(bool_to_bit(r))) },
    TagFltqD => { let (f, r) = riscv_f64Lt_quiet(a, b); (f, zero_extend(bool_to_bit(r))) },
          _ => (zeros(), zeros())
        };
        accrue_fflags(flags);
        OkFpuCompare(struct { result_0 = result, flags = flags, delta = ctx })
      }
    }
  }
}

$[nova {"category" = "FPU_FLOAT_TO_INT", "classes" = 20}]
function compute_fpu_float_to_int(tag : Tag, ops : FpuFloatToIntOperands, ctx : SysState) -> FpuFloatToIntOutcome = {
  let a = ops.src_val_0;
  let a_h = fp_unbox_h(a);
  let a_s = fp_unbox_s(a);
  if fp_category_of(tag) != CatFpuFloatToInt then ErrFpuFloatToInt(Uncovered(tag))
  else if not(fp_enabled(tag, ctx.enables.cur, ctx.enables.hs, ctx.enables.xlen))
  then ErrFpuFloatToInt(IllegalInst())
  else match fs_fault(ctx) {
    Some(f) => ErrFpuFloatToInt(f),
    None() => match if fp_needs_rm(tag)
                    then fp_select_rm(ops.word, ctx.fcsr.bits[7..5])
                    else Some(0b000) {
      None() => ErrFpuFloatToInt(IllegalInst()),
      Some(rm) => {
        let (flags, result) : (bits(5), bits(64)) = match tag {
    TagFclassH => (zeros(), fp_class_h(a_h)),
    TagFclassS => (zeros(), fp_class_s(a_s)),
    TagFclassD => (zeros(), fp_class_d(a)),
    TagFcvtWH => { let (f, r) = riscv_f16ToI32(rm, a_h); (f, sign_extend(r)) },
    TagFcvtWuH => { let (f, r) = riscv_f16ToUi32(rm, a_h); (f, sign_extend(r)) },
    TagFcvtLH => { let (f, r) = riscv_f16ToI64(rm, a_h); (f, r) },
    TagFcvtLuH => { let (f, r) = riscv_f16ToUi64(rm, a_h); (f, r) },
    TagFcvtWS => { let (f, r) = riscv_f32ToI32(rm, a_s); (f, sign_extend(r)) },
    TagFcvtWuS => { let (f, r) = riscv_f32ToUi32(rm, a_s); (f, sign_extend(r)) },
    TagFcvtLS => { let (f, r) = riscv_f32ToI64(rm, a_s); (f, r) },
    TagFcvtLuS => { let (f, r) = riscv_f32ToUi64(rm, a_s); (f, r) },
    TagFcvtWD => { let (f, r) = riscv_f64ToI32(rm, a); (f, sign_extend(r)) },
    TagFcvtWuD => { let (f, r) = riscv_f64ToUi32(rm, a); (f, sign_extend(r)) },
    TagFcvtLD => { let (f, r) = riscv_f64ToI64(rm, a); (f, r) },
    TagFcvtLuD => { let (f, r) = riscv_f64ToUi64(rm, a); (f, r) },
    TagFcvtmodWD => { let (f, r) = fcvtmod_helper(a); (f, sign_extend(r)) },
    TagFmvXD => (zeros(), a),
    TagFmvXH => (zeros(), sign_extend(a[15..0])),
    TagFmvXW => (zeros(), sign_extend(a[31..0])),
    TagFmvhXD => (zeros(), sign_extend(a[63..32])),
          _ => (zeros(), zeros())
        };
        accrue_fflags(flags);
        OkFpuFloatToInt(struct { result_0 = result, flags = flags, delta = ctx })
      }
    }
  }
}

$[nova {"category" = "FPU_INT_TO_FLOAT", "classes" = 15}]
function compute_fpu_int_to_float(tag : Tag, ops : FpuIntToFloatOperands, ctx : SysState) -> FpuIntToFloatOutcome = {
  let a = ops.src_val_0;
  let a_h = fp_unbox_h(a);
  let a_s = fp_unbox_s(a);
  if fp_category_of(tag) != CatFpuIntToFloat then ErrFpuIntToFloat(Uncovered(tag))
  else if not(fp_enabled(tag, ctx.enables.cur, ctx.enables.hs, ctx.enables.xlen))
  then ErrFpuIntToFloat(IllegalInst())
  else match fs_fault(ctx) {
    Some(f) => ErrFpuIntToFloat(f),
    None() => match if fp_needs_rm(tag)
                    then fp_select_rm(ops.word, ctx.fcsr.bits[7..5])
                    else Some(0b000) {
      None() => ErrFpuIntToFloat(IllegalInst()),
      Some(rm) => {
        let (flags, result) : (bits(5), bits(64)) = match tag {
    TagFcvtHW => { let (f, r) = riscv_i32ToF16(rm, a[31..0]); (f, fp_box_h(r)) },
    TagFcvtHWu => { let (f, r) = riscv_ui32ToF16(rm, a[31..0]); (f, fp_box_h(r)) },
    TagFcvtHL => { let (f, r) = riscv_i64ToF16(rm, a); (f, fp_box_h(r)) },
    TagFcvtHLu => { let (f, r) = riscv_ui64ToF16(rm, a); (f, fp_box_h(r)) },
    TagFcvtSW => { let (f, r) = riscv_i32ToF32(rm, a[31..0]); (f, fp_box_s(r)) },
    TagFcvtSWu => { let (f, r) = riscv_ui32ToF32(rm, a[31..0]); (f, fp_box_s(r)) },
    TagFcvtSL => { let (f, r) = riscv_i64ToF32(rm, a); (f, fp_box_s(r)) },
    TagFcvtSLu => { let (f, r) = riscv_ui64ToF32(rm, a); (f, fp_box_s(r)) },
    TagFcvtDW => { let (f, r) = riscv_i32ToF64(rm, a[31..0]); (f, r) },
    TagFcvtDWu => { let (f, r) = riscv_ui32ToF64(rm, a[31..0]); (f, r) },
    TagFcvtDL => { let (f, r) = riscv_i64ToF64(rm, a); (f, r) },
    TagFcvtDLu => { let (f, r) = riscv_ui64ToF64(rm, a); (f, r) },
    TagFmvDX => (zeros(), a),
    TagFmvHX => (zeros(), fp_box_h(a[15..0])),
    TagFmvWX => (zeros(), fp_box_s(a[31..0])),
          _ => (zeros(), zeros())
        };
        accrue_fflags(flags);
      dirty_fd_context();
        OkFpuIntToFloat(struct { result_0 = result, flags = flags, delta = ctx })
      }
    }
  }
}

$[nova {"category" = "FPU_FLI", "classes" = 3}]
function compute_fpu_fli(tag : Tag, ops : FpuFliOperands, ctx : SysState) -> FpuFliOutcome = {
  if fp_category_of(tag) != CatFpuFli then ErrFpuFli(Uncovered(tag))
  else if not(fp_enabled(tag, ctx.enables.cur, ctx.enables.hs, ctx.enables.xlen))
  then ErrFpuFli(IllegalInst())
  else if ops.imm[63..5] != zeros() then ErrFpuFli(IllegalInst())
  else match fs_fault(ctx) {
    Some(f) => ErrFpuFli(f),
    None() => match if fp_needs_rm(tag)
                    then fp_select_rm(ops.word, ctx.fcsr.bits[7..5])
                    else Some(0b000) {
      None() => ErrFpuFli(IllegalInst()),
      Some(_) => {
        let (flags, result) : (bits(5), bits(64)) = match tag {
    TagFliD => (zeros(), fp_fli_d(ops.imm[4..0])),
    TagFliH => (zeros(), fp_box_h(fp_fli_h(ops.imm[4..0]))),
    TagFliS => (zeros(), fp_box_s(fp_fli_s(ops.imm[4..0]))),
          _ => (zeros(), zeros())
        };
        accrue_fflags(flags);
      dirty_fd_context();
        OkFpuFli(struct { result_0 = result, flags = flags, delta = ctx })
      }
    }
  }
}

/* ================= P4-lite: vector interface stubs =================
   User rulings: vector is integration-compatible interfaces with
   assert-fail bodies; the Sail phased partition and the decode
   partition are in, vector semantics are out; no pyisa comparison
   for vector. Partition is PER-REGISTER (uop split for LMUL>1):
   Sail execute works on whole register groups, so the uop split
   is a Nova phased partition on top of it. The phased compute
   unit is one destination register chunk (VLEN=128, ELEN=64).
   Dispatch (owner side) decodes, checks group legality once
   (register-group alignment, overlap rules, illegal vstart
   policy, reserved encodings: none of these is rechecked
   per-uop), calls vec_uop_plan, and stamps one operand bundle
   per uop: uop_idx, the element range [elem_lo, elem_hi) this
   chunk covers (already intersected with [vstart, vl); compute
   trusts it), the mask chunk for that range, source chunks at
   their EMUL offsets, and the old_vd chunk (tail/mask-undisturbed
   and inactive-element policy read it). Result is the vd chunk
   plus flags (fflags/vxrm accrual bits, layout owned by the
   full P4 bodies) and the threaded SysState delta (vl/vtype/
   vstart/vcsr live in SysState; config results also return
   new_vl/new_vtype explicitly for commit-ordered update).

   EMUL mapping (uop_idx is the destination chunk index):
   - elementwise EMUL=LMUL: source chunk index = uop_idx.
   - widening (dest EMUL=2*LMUL, dest SEW=2*SEW): source chunk
     = uop_idx/2, element half selected by uop_idx%2.
   - narrowing (source EMUL=2*LMUL): uop_idx is the dest chunk;
     the widened source chunk is uop_idx, taking the half the
     encoding selects. Extension (vzext/vsext) is the inverse:
     source EMUL=LMUL/2, source chunk = uop_idx/2.
   - fractional LMUL<1: single uop, elements in the low part of
     the chunk; elems_per_uop scales down with LMUL.
   - mask-destination ops: dest LMUL=1, single uop (SplitNoSplit),
     elems_per_uop = vl (mask bits are per-element).
   - reductions (SplitAccumulator): uop per source chunk, acc
     carries the running accumulator chunk in/out; the final
     uop's result is written to vd (element 0), earlier uops
     only thread acc. vs1 chunk is the seed on uop 0 (dispatch
     stamps acc from vs1 element 0 there).
   - permute/gather/slide/compress (SplitWholeGroup): sources
     cross chunk boundaries, so the exception bundle carries
     whole groups (vector(8, bits(128))) and one uop covers
     [vstart, vl); old_vd stays a chunk (dest chunk uop_idx=0
     only in this shape; dispatch writes the group result).
   - segment load/store: uop per (field, register chunk),
     uop_idx = field * dest_regs + chunk, field in the bundle;
     nf is the field count. Whole-register load/store/move:
     per-register clean, nf = nreg, vl/vtype ignored.
   - vsetvl/vsetvli/vsetivli: no split (SplitNoSplit).

   Memory is two-phase like the scalar LSU: compute_vec_load /
   compute_vec_store return a per-uop effect (up to 16 element
   addresses/data slots: VLEN/EEW8), vec_load_result owns the
   completion transform. fault_elem/vstart_restart are the
   partial-progress contract: on a memory fault at element e
   the owner records vstart_restart = e (the element to restart
   from, architecturally written to vstart) and fault_elem = e;
   elements below e are complete. The effect shape is
   provisional until the full P4 memory bodies land.

   Every compute body below is an assert-fail skeleton
   (internal_error, lowered to a panic naming the category):
   calling one is a dispatch bug until full P4 replaces the
   bodies. vec_uop_plan is real: it depends only on the tag
   class and the vtype/vl/vstart/nf snapshot. */

type VecGroup = vector(8, bits(128))

struct VecComputeOperands = {
  vs1 : bits(128), vs2 : bits(128), vs3 : bits(128),
  mask : bits(128), old_vd : bits(128), acc : bits(128),
  scalar : bits(64), fscalar : bits(64), imm : bits(64),
  uop_idx : bits(8), elem_lo : bits(16), elem_hi : bits(16),
  vm : bool, nf : bits(8), word : bits(32)
}
type VecExtractOperands = VecComputeOperands
struct VecComputeResult = {
  result : bits(128), flags : bits(8), delta : SysState
}
union VecComputeOutcome = {
  OkVecCompute : VecComputeResult, ErrVecCompute : Fault
}
struct VecExtractResult = {
  result_0 : bits(64), flags : bits(8), delta : SysState
}
union VecExtractOutcome = {
  OkVecExtract : VecExtractResult, ErrVecExtract : Fault
}

/* Whole-group exception bundle (SplitWholeGroup only). */
struct VecComputeGroupOperands = {
  vs1 : VecGroup, vs2 : VecGroup, vs3 : VecGroup,
  mask : bits(128), old_vd : bits(128), acc : bits(128),
  scalar : bits(64), fscalar : bits(64), imm : bits(64),
  uop_idx : bits(8), elem_lo : bits(16), elem_hi : bits(16),
  vm : bool, nf : bits(8), word : bits(32)
}

struct VecLoadOperands = {
  base : bits(64), stride : bits(64), index : bits(128),
  mask : bits(128), old_vd : bits(128),
  uop_idx : bits(8), elem_lo : bits(16), elem_hi : bits(16),
  field : bits(8), imm : bits(64), vm : bool, nf : bits(8),
  eew : bits(8), word : bits(32)
}
struct VecMemEffect = {
  addrs : vector(16, bits(64)), count : bits(8),
  elem_size : bits(8), field : bits(8), uop_idx : bits(8),
  elem_lo : bits(16), elem_hi : bits(16), mask : bits(128),
  old_vd : bits(128), misaligned : bool, fault_elem : bits(16),
  vstart_restart : bits(16), nf : bits(8), vm : bool
}
union VecLoadOutcome = { OkVecLoad : VecMemEffect, ErrVecLoad : Fault }

struct VecStoreOperands = {
  base : bits(64), stride : bits(64), index : bits(128),
  data : bits(128), mask : bits(128),
  uop_idx : bits(8), elem_lo : bits(16), elem_hi : bits(16),
  field : bits(8), imm : bits(64), vm : bool, nf : bits(8),
  eew : bits(8), word : bits(32)
}
struct VecStoreEffect = {
  addrs : vector(16, bits(64)), data : vector(16, bits(64)),
  count : bits(8), elem_size : bits(8), field : bits(8),
  uop_idx : bits(8), elem_lo : bits(16), elem_hi : bits(16),
  mask : bits(128), misaligned : bool, fault_elem : bits(16),
  vstart_restart : bits(16), nf : bits(8), vm : bool
}
union VecStoreOutcome = {
  OkVecStore : VecStoreEffect, ErrVecStore : Fault
}

struct VecConfigOperands = {
  src_val_0 : bits(64), src_val_1 : bits(64), imm : bits(64),
  word : bits(32)
}
struct VecConfigResult = {
  new_vl : bits(64), new_vtype : bits(64), delta : SysState
}
union VecConfigOutcome = {
  OkVecConfig : VecConfigResult, ErrVecConfig : Fault
}

enum VecSplitKind = {
  SplitClean, SplitAccumulator, SplitWholeGroup, SplitNoSplit
}
struct VecUopPlan = {
  uop_count : bits(8), elems_per_uop : bits(16),
  split_kind : VecSplitKind
}
union VecUopPlanOutcome = {
  OkVecUopPlan : VecUopPlan, ErrVecUopPlan : Fault
}

function vec_split_kind(tag : Tag) -> VecSplitKind = match tag {
  TagVrgatherVv => SplitWholeGroup, TagVrgatherei16Vv => SplitWholeGroup, TagVslideupVx => SplitWholeGroup, TagVslidedownVx => SplitWholeGroup, TagVrgatherVx => SplitWholeGroup, TagVslideupVi => SplitWholeGroup, TagVslidedownVi => SplitWholeGroup, TagVrgatherVi => SplitWholeGroup, TagVcompressVm => SplitWholeGroup, TagVslide1upVx => SplitWholeGroup, TagVslide1downVx => SplitWholeGroup, TagVfslide1upVf => SplitWholeGroup, TagVfslide1downVf => SplitWholeGroup, TagVredsumVs => SplitAccumulator, TagVredandVs => SplitAccumulator, TagVredorVs => SplitAccumulator, TagVredxorVs => SplitAccumulator, TagVredminuVs => SplitAccumulator, TagVredminVs => SplitAccumulator, TagVredmaxuVs => SplitAccumulator, TagVredmaxVs => SplitAccumulator, TagVwredsumuVs => SplitAccumulator, TagVwredsumVs => SplitAccumulator, TagVfredosumVs => SplitAccumulator, TagVfredusumVs => SplitAccumulator, TagVfredmaxVs => SplitAccumulator, TagVfredminVs => SplitAccumulator, TagVfwredosumVs => SplitAccumulator, TagVfwredusumVs => SplitAccumulator, TagVmseqVv => SplitNoSplit, TagVmsneVv => SplitNoSplit, TagVmsltuVv => SplitNoSplit, TagVmsltVv => SplitNoSplit, TagVmsleuVv => SplitNoSplit, TagVmsleVv => SplitNoSplit, TagVmseqVx => SplitNoSplit, TagVmsneVx => SplitNoSplit, TagVmsltuVx => SplitNoSplit, TagVmsltVx => SplitNoSplit, TagVmsleuVx => SplitNoSplit, TagVmsleVx => SplitNoSplit, TagVmsgtuVx => SplitNoSplit, TagVmsgtVx => SplitNoSplit, TagVmseqVi => SplitNoSplit, TagVmsneVi => SplitNoSplit, TagVmsleuVi => SplitNoSplit, TagVmsleVi => SplitNoSplit, TagVmsgtuVi => SplitNoSplit, TagVmsgtVi => SplitNoSplit, TagVmfeqVv => SplitNoSplit, TagVmfleVv => SplitNoSplit, TagVmfltVv => SplitNoSplit, TagVmfneVv => SplitNoSplit, TagVmfeqVf => SplitNoSplit, TagVmfleVf => SplitNoSplit, TagVmfltVf => SplitNoSplit, TagVmfneVf => SplitNoSplit, TagVmfgtVf => SplitNoSplit, TagVmfgeVf => SplitNoSplit, TagVmadcVv => SplitNoSplit, TagVmsbcVv => SplitNoSplit, TagVmadcVx => SplitNoSplit, TagVmsbcVx => SplitNoSplit, TagVmadcVi => SplitNoSplit, TagVmandMm => SplitNoSplit, TagVmnandMm => SplitNoSplit, TagVmandnMm => SplitNoSplit, TagVmxorMm => SplitNoSplit, TagVmorMm => SplitNoSplit, TagVmnorMm => SplitNoSplit, TagVmornMm => SplitNoSplit, TagVmxnorMm => SplitNoSplit, TagVmsbfM => SplitNoSplit, TagVmsifM => SplitNoSplit, TagVmsofM => SplitNoSplit, TagVsetvli => SplitNoSplit, TagVsetvl => SplitNoSplit, TagVsetivli => SplitNoSplit, TagVmvXs => SplitNoSplit, TagVfmvFs => SplitNoSplit, TagVcpopM => SplitNoSplit, TagVfirstM => SplitNoSplit, TagVlm => SplitNoSplit, TagVsm => SplitNoSplit, _ => SplitClean
}

function vec_is_widening(tag : Tag) -> bool = match tag {
  TagVwaddVv => true, TagVwsubVv => true, TagVwadduVv => true, TagVwsubuVv => true, TagVwmulVv => true, TagVwmuluVv => true, TagVwmulsuVv => true, TagVwaddWv => true, TagVwsubWv => true, TagVwadduWv => true, TagVwsubuWv => true, TagVwaddVx => true, TagVwsubVx => true, TagVwadduVx => true, TagVwsubuVx => true, TagVwmulVx => true, TagVwmuluVx => true, TagVwmulsuVx => true, TagVwaddWx => true, TagVwsubWx => true, TagVwadduWx => true, TagVwsubuWx => true, TagVwmaccuVv => true, TagVwmaccVv => true, TagVwmaccsuVv => true, TagVwmaccuVx => true, TagVwmaccVx => true, TagVwmaccusVx => true, TagVwmaccsuVx => true, TagVfwaddVv => true, TagVfwsubVv => true, TagVfwmulVv => true, TagVfwaddWv => true, TagVfwsubWv => true, TagVfwaddVf => true, TagVfwsubVf => true, TagVfwmulVf => true, TagVfwaddWf => true, TagVfwsubWf => true, TagVfwmaccVv => true, TagVfwnmaccVv => true, TagVfwmsacVv => true, TagVfwnmsacVv => true, TagVfwmaccVf => true, TagVfwnmaccVf => true, TagVfwmsacVf => true, TagVfwnmsacVf => true, TagVfwcvtXuFV => true, TagVfwcvtXFV => true, TagVfwcvtFXuV => true, TagVfwcvtFXV => true, TagVfwcvtFFV => true, TagVfwcvtRtzXuFV => true, TagVfwcvtRtzXFV => true, TagVwsllVv => true, TagVwsllVx => true, TagVwsllVi => true, _ => false
}

function vec_is_narrowing(tag : Tag) -> bool = match tag {
  TagVnclipuWv => true, TagVnclipWv => true, TagVnsrlWv => true, TagVnsraWv => true, TagVnclipuWx => true, TagVnclipWx => true, TagVnsrlWx => true, TagVnsraWx => true, TagVnclipuWi => true, TagVnclipWi => true, TagVnsrlWi => true, TagVnsraWi => true, TagVfncvtXuFV => true, TagVfncvtXFV => true, TagVfncvtFXuV => true, TagVfncvtFXV => true, TagVfncvtFFV => true, TagVfncvtRodFFV => true, TagVfncvtRtzXuFV => true, TagVfncvtRtzXFV => true, _ => false
}

function vec_is_mem_segment(tag : Tag) -> bool = match tag {
  TagVlseg => true, TagVlsegff => true, TagVsseg => true, TagVlsseg => true, TagVssseg => true, TagVluxseg => true, TagVloxseg => true, TagVsuxseg => true, TagVsoxseg => true, _ => false
}

function vec_is_whole_reg(tag : Tag) -> bool = match tag {
  TagVlre => true, TagVsre => true, TagVmvNrV => true, _ => false
}

function vec_is_config(tag : Tag) -> bool = match tag {
  TagVsetvli => true, TagVsetvl => true, TagVsetivli => true, _ => false
}

function vec_is_extract(tag : Tag) -> bool = match tag {
  TagVmvXs => true, TagVfmvFs => true, TagVcpopM => true, TagVfirstM => true, _ => false
}

function vec_mandatory_vstart(tag : Tag) -> bool = match tag {
  TagVredsumVs => true, TagVredandVs => true, TagVredorVs => true, TagVredxorVs => true, TagVredminuVs => true, TagVredminVs => true, TagVredmaxuVs => true, TagVredmaxVs => true, TagVwredsumuVs => true, TagVwredsumVs => true, TagVfredosumVs => true, TagVfredusumVs => true, TagVfredmaxVs => true, TagVfredminVs => true, TagVfwredosumVs => true, TagVfwredusumVs => true, TagVcompressVm => true, TagVmsbfM => true, TagVmsifM => true, TagVmsofM => true, TagViotaM => true, TagVcpopM => true, TagVfirstM => true, _ => false
}

/* Real uop plan. Precondition: tag is a vector tag (dispatch
   gates on Decoded.category). Legality here is snapshot
   coherence only: vill (except config and whole-register
   forms, which ignore vtype), reserved vsew/vlmul encodings,
   vl above VLMAX, widening/narrowing past EMUL=8 or SEW=64,
   nf outside 1..8 for segment/whole-register forms, and
   nonzero vstart for the mandatory-trap classes (reductions,
   vcompress, mask-prefix, viota, vcpop/vfirst). Alignment,
   overlap and the configurable arithmetic vstart policy are
   dispatch checks (they need register numbers / config this
   helper does not take). elems_per_uop is the nominal element
   span of one uop in destination elements (source elements
   for accumulator uops, vl for no-split/whole-group, 0 where
   not applicable: config and whole-register). For memory
   uops it is the SEW-element span of the chunk; EEW scaling
   of elem_lo/elem_hi is dispatch work (eew rides the bundle).
   vstart does not change the plan shape: dispatch intersects
   [elem_lo, elem_hi) with [vstart, vl) per uop. */
$[nova {"category" = "VEC_UOP_PLAN", "classes" = 336}]
function vec_uop_plan(tag : Tag, vtype_val : bits(64), vl_val : bits(16),
                      vstart_val : bits(16), nf_val : bits(8))
                      -> VecUopPlanOutcome = {
  let kind = vec_split_kind(tag);
  if vec_is_config(tag)
  then OkVecUopPlan(struct { uop_count = 0x01, elems_per_uop = zeros(),
                             split_kind = SplitNoSplit })
  else if vec_is_whole_reg(tag)
  then if nf_val == zeros() | unsigned(nf_val) > 8
       then ErrVecUopPlan(IllegalInst())
       else OkVecUopPlan(struct { uop_count = nf_val, elems_per_uop = zeros(),
                                  split_kind = SplitClean })
  else {
    let vill = bit_to_bool(vtype_val[63]);
    let sew : int = match vtype_val[5..3] {
      0b000 => 8, 0b001 => 16, 0b010 => 32, 0b011 => 64, _ => 0
    };
    /* LMUL * 8, so fractional LMUL stays integral. */
    let lmul_x8 : int = match vtype_val[2..0] {
      0b000 => 8, 0b001 => 16, 0b010 => 32, 0b011 => 64,
      0b101 => 1, 0b110 => 2, 0b111 => 4, _ => 0
    };
    if vill | sew == 0 | lmul_x8 == 0
       | (vec_mandatory_vstart(tag) & vstart_val != zeros())
       | ((vec_is_widening(tag) | vec_is_narrowing(tag))
          & (lmul_x8 > 32 | sew > 32))
       | (vec_is_mem_segment(tag)
          & (nf_val == zeros() | unsigned(nf_val) > 8))
    then ErrVecUopPlan(IllegalInst())
    else {
      let regs = if lmul_x8 < 8 then 1 else quot_round_zero(lmul_x8, 8);
      let chunk_elems = if lmul_x8 < 8
        then quot_round_zero(quot_round_zero(128, sew) * lmul_x8, 8)
        else quot_round_zero(128, sew);
      if unsigned(vl_val) > chunk_elems * regs
      then ErrVecUopPlan(IllegalInst())
      else {
        let count : int = match kind {
          SplitNoSplit => 1,
          SplitWholeGroup => 1,
          SplitAccumulator => regs,
          SplitClean =>
            if vec_is_mem_segment(tag) then unsigned(nf_val) * regs
            else if vec_is_widening(tag)
            then if lmul_x8 < 4 then 1 else quot_round_zero(lmul_x8, 4)
            else regs
        };
        let elems : int = match kind {
          SplitNoSplit =>
            if tag == TagVmvXs | tag == TagVfmvFs then 1
            else unsigned(vl_val),
          SplitWholeGroup => unsigned(vl_val),
          SplitAccumulator => chunk_elems,
          SplitClean =>
            if vec_is_widening(tag) & lmul_x8 >= 8
            then quot_round_zero(chunk_elems, 2)
            else chunk_elems
        };
        OkVecUopPlan(struct {
          uop_count = to_bits_truncate(8, count),
          elems_per_uop = to_bits_truncate(16, elems),
          split_kind = kind })
      }
    }
  }
}

/* VS gate: mstatus.VS=0 illegal; in virtual mode vsstatus.VS=0 is VirtualInst. */
function vs_fault(ctx : SysState) -> option(Fault) =
  if ctx.mstatus.bits[10..9] == 0b00 then Some(IllegalInst())
  else if priv_is_virtual(ctx.priv) & ctx.vsstatus.bits[10..9] == 0b00
  then Some(VirtualInst())
  else None()

function dirty_vs_state(ctx : SysState) -> SysState = {
  let ms = set_bit(set_bit(set_bit(ctx.mstatus.bits, 9, true), 10, true), 63, true);
  { ctx with mstatus = Mk_Mstatus(ms), vstart = zeros() }
}

function vec_sew_pow_of(sew_bits : bits(3)) -> int = match sew_bits {
  0b000 => 3,
  0b001 => 4,
  0b010 => 5,
  0b011 => 6,
  _ => 0
}

function vec_lmul_pow_of(lmul_bits : bits(3)) -> int = match lmul_bits {
  0b000 => 0,
  0b001 => 1,
  0b010 => 2,
  0b011 => 3,
  0b101 => -3,
  0b110 => -2,
  0b111 => -1,
  _ => -99
}

function vec_pow2_vlmax(exp : int) -> int = match exp {
  0 => 1,
  1 => 2,
  2 => 4,
  3 => 8,
  4 => 16,
  5 => 32,
  6 => 64,
  7 => 128,
  _ => 0
}

/* Single-element integer arithmetic / compare helpers on SEW-bit values
   widened to 64 bits (low SEW bits valid, upper bits zero for unsigned
   or sign-extended via helpers). */
function vec_sext_elem(v : bits(64), sew : int) -> int = match sew {
  8 => signed(v[7..0]),
  16 => signed(v[15..0]),
  32 => signed(v[31..0]),
  _ => signed(v)
}

function vec_zext_elem(v : bits(64), sew : int) -> int = match sew {
  8 => unsigned(v[7..0]),
  16 => unsigned(v[15..0]),
  32 => unsigned(v[31..0]),
  _ => unsigned(v)
}

function vec_mask_sew(v : bits(64), sew : int) -> bits(64) = match sew {
  8 => zero_extend(v[7..0]),
  16 => zero_extend(v[15..0]),
  32 => zero_extend(v[31..0]),
  _ => v
}

function vec_sra_elem(a : bits(64), sh : int, sew : int) -> bits(64) = match sew {
  8 => zero_extend(shift_bits_right_arith(a[7..0], to_bits_truncate(3, sh))),
  16 => zero_extend(shift_bits_right_arith(a[15..0], to_bits_truncate(4, sh))),
  32 => zero_extend(shift_bits_right_arith(a[31..0], to_bits_truncate(5, sh))),
  _ => shift_bits_right_arith(a, to_bits_truncate(6, sh))
}

function vec_srl_elem(a : bits(64), sh : int, sew : int) -> bits(64) = match sew {
  8 => zero_extend(a[7..0] >> to_bits_truncate(3, sh)),
  16 => zero_extend(a[15..0] >> to_bits_truncate(4, sh)),
  32 => zero_extend(a[31..0] >> to_bits_truncate(5, sh)),
  _ => a >> to_bits_truncate(6, sh)
}

function vec_sll_elem(a : bits(64), sh : int, sew : int) -> bits(64) = match sew {
  8 => zero_extend(a[7..0] << to_bits_truncate(3, sh)),
  16 => zero_extend(a[15..0] << to_bits_truncate(4, sh)),
  32 => zero_extend(a[31..0] << to_bits_truncate(5, sh)),
  _ => a << to_bits_truncate(6, sh)
}

function vec_mulh_elem(a : bits(64), b : bits(64), sew : int, sa : bool, sb : bool) -> bits(64) = {
  let ai : int = if sa then vec_sext_elem(a, sew) else vec_zext_elem(a, sew);
  let bi : int = if sb then vec_sext_elem(b, sew) else vec_zext_elem(b, sew);
  let prod : bits(128) = to_bits_truncate(128, ai * bi);
  match sew {
    8 => zero_extend(prod[15..8]),
    16 => zero_extend(prod[31..16]),
    32 => zero_extend(prod[63..32]),
    _ => prod[127..64]
  }
}

function vec_fixed_round_incr(v : bits(128), d : int, vxrm : bits(2)) -> int = {
  if d <= 0 then 0
  else {
    let v_dm1 : bool = ((v >> (d - 1))[0..0]) == 0b1;
    let v_d : bool = ((v >> d)[0..0]) == 0b1;
    let low_nz : bool = if d <= 1 then false else {
      let m : bits(128) = (zero_extend(0b1) << (d - 1)) - zero_extend(0b1);
      (v & m) != zeros()
    };
    match vxrm {
      0b00 => if v_dm1 then 1 else 0,
      0b01 => if v_dm1 & (low_nz | v_d) then 1 else 0,
      0b10 => 0,
      _ => if not(v_d) & (v_dm1 | low_nz) then 1 else 0
    }
  }
}

function vec_fixed_elem(tag : Tag, a : bits(64), b : bits(64), sew : int,
                        vxrm : bits(2)) -> (bits(64), bool) = {
  let au = vec_zext_elem(a, sew);
  let bu = vec_zext_elem(b, sew);
  let as_ = vec_sext_elem(a, sew);
  let bs = vec_sext_elem(b, sew);
  let sh : int = match sew {
    8 => unsigned(b[2..0]),
    16 => unsigned(b[3..0]),
    32 => unsigned(b[4..0]),
    _ => unsigned(b[5..0])
  };
  let umax : int = match sew {
    8 => 255,
    16 => 65535,
    32 => 4294967295,
    _ => 18446744073709551615
  };
  let smax : int = match sew {
    8 => 127,
    16 => 32767,
    32 => 2147483647,
    _ => 9223372036854775807
  };
  let smin : int = match sew {
    8 => -128,
    16 => -32768,
    32 => -2147483648,
    _ => negate(9223372036854775808)
  };
  let (raw, sat) : (bits(64), bool) = match tag {
    TagVsadduVv => if au + bu > umax then (to_bits_truncate(64, umax), true) else (to_bits_truncate(64, au + bu), false),
    TagVsadduVx => if au + bu > umax then (to_bits_truncate(64, umax), true) else (to_bits_truncate(64, au + bu), false),
    TagVsadduVi => if au + bu > umax then (to_bits_truncate(64, umax), true) else (to_bits_truncate(64, au + bu), false),
    TagVsaddVv => {
      let s = as_ + bs;
      if s > smax then (to_bits_truncate(64, smax), true)
      else if s < smin then (to_bits_truncate(64, smin), true)
      else (to_bits_truncate(64, s), false)
    },
    TagVsaddVx => {
      let s = as_ + bs;
      if s > smax then (to_bits_truncate(64, smax), true)
      else if s < smin then (to_bits_truncate(64, smin), true)
      else (to_bits_truncate(64, s), false)
    },
    TagVsaddVi => {
      let s = as_ + bs;
      if s > smax then (to_bits_truncate(64, smax), true)
      else if s < smin then (to_bits_truncate(64, smin), true)
      else (to_bits_truncate(64, s), false)
    },
    TagVssubuVv => if au < bu then (zeros(), true) else (to_bits_truncate(64, au - bu), false),
    TagVssubuVx => if au < bu then (zeros(), true) else (to_bits_truncate(64, au - bu), false),
    TagVssubVv => {
      let s = as_ - bs;
      if s > smax then (to_bits_truncate(64, smax), true)
      else if s < smin then (to_bits_truncate(64, smin), true)
      else (to_bits_truncate(64, s), false)
    },
    TagVssubVx => {
      let s = as_ - bs;
      if s > smax then (to_bits_truncate(64, smax), true)
      else if s < smin then (to_bits_truncate(64, smin), true)
      else (to_bits_truncate(64, s), false)
    },
    TagVaadduVv => {
      let v : bits(128) = to_bits_truncate(128, au + bu);
      let r = vec_fixed_round_incr(v, 1, vxrm);
      ((v >> 1)[63..0] + to_bits_truncate(64, r), false)
    },
    TagVaadduVx => {
      let v : bits(128) = to_bits_truncate(128, au + bu);
      let r = vec_fixed_round_incr(v, 1, vxrm);
      ((v >> 1)[63..0] + to_bits_truncate(64, r), false)
    },
    TagVaaddVv => {
      let v : bits(128) = to_bits_truncate(128, as_ + bs);
      let r = vec_fixed_round_incr(v, 1, vxrm);
      ((v >> 1)[63..0] + to_bits_truncate(64, r), false)
    },
    TagVaaddVx => {
      let v : bits(128) = to_bits_truncate(128, as_ + bs);
      let r = vec_fixed_round_incr(v, 1, vxrm);
      ((v >> 1)[63..0] + to_bits_truncate(64, r), false)
    },
    TagVasubuVv => {
      let v : bits(128) = to_bits_truncate(128, au - bu);
      let r = vec_fixed_round_incr(v, 1, vxrm);
      ((v >> 1)[63..0] + to_bits_truncate(64, r), false)
    },
    TagVasubuVx => {
      let v : bits(128) = to_bits_truncate(128, au - bu);
      let r = vec_fixed_round_incr(v, 1, vxrm);
      ((v >> 1)[63..0] + to_bits_truncate(64, r), false)
    },
    TagVasubVv => {
      let v : bits(128) = to_bits_truncate(128, as_ - bs);
      let r = vec_fixed_round_incr(v, 1, vxrm);
      ((v >> 1)[63..0] + to_bits_truncate(64, r), false)
    },
    TagVasubVx => {
      let v : bits(128) = to_bits_truncate(128, as_ - bs);
      let r = vec_fixed_round_incr(v, 1, vxrm);
      ((v >> 1)[63..0] + to_bits_truncate(64, r), false)
    },
    TagVsmulVv => {
      if as_ == smin & bs == smin then (to_bits_truncate(64, smax), true)
      else {
        let v : bits(128) = to_bits_truncate(128, as_ * bs);
        let d = sew - 1;
        let r = vec_fixed_round_incr(v, d, vxrm);
        ((v >> d)[63..0] + to_bits_truncate(64, r), false)
      }
    },
    TagVsmulVx => {
      if as_ == smin & bs == smin then (to_bits_truncate(64, smax), true)
      else {
        let v : bits(128) = to_bits_truncate(128, as_ * bs);
        let d = sew - 1;
        let r = vec_fixed_round_incr(v, d, vxrm);
        ((v >> d)[63..0] + to_bits_truncate(64, r), false)
      }
    },
    TagVssrlVv => {
      let v : bits(128) = zero_extend(a);
      let r = vec_fixed_round_incr(v, sh, vxrm);
      (vec_srl_elem(a, sh, sew) + to_bits_truncate(64, r), false)
    },
    TagVssrlVx => {
      let v : bits(128) = zero_extend(a);
      let r = vec_fixed_round_incr(v, sh, vxrm);
      (vec_srl_elem(a, sh, sew) + to_bits_truncate(64, r), false)
    },
    TagVssrlVi => {
      let v : bits(128) = zero_extend(a);
      let r = vec_fixed_round_incr(v, sh, vxrm);
      (vec_srl_elem(a, sh, sew) + to_bits_truncate(64, r), false)
    },
    TagVssraVv => {
      let v : bits(128) = zero_extend(a);
      let r = vec_fixed_round_incr(v, sh, vxrm);
      (vec_sra_elem(a, sh, sew) + to_bits_truncate(64, r), false)
    },
    TagVssraVx => {
      let v : bits(128) = zero_extend(a);
      let r = vec_fixed_round_incr(v, sh, vxrm);
      (vec_sra_elem(a, sh, sew) + to_bits_truncate(64, r), false)
    },
    TagVssraVi => {
      let v : bits(128) = zero_extend(a);
      let r = vec_fixed_round_incr(v, sh, vxrm);
      (vec_sra_elem(a, sh, sew) + to_bits_truncate(64, r), false)
    },
    _ => (zeros(), false)
  };
  (vec_mask_sew(raw, sew), sat)
}

function vec_is_int_fixed(tag : Tag) -> bool = match tag {
  TagVsadduVv => true, TagVsadduVx => true, TagVsadduVi => true,
  TagVsaddVv => true, TagVsaddVx => true, TagVsaddVi => true,
  TagVssubuVv => true, TagVssubuVx => true,
  TagVssubVv => true, TagVssubVx => true,
  TagVaadduVv => true, TagVaadduVx => true,
  TagVaaddVv => true, TagVaaddVx => true,
  TagVasubuVv => true, TagVasubuVx => true,
  TagVasubVv => true, TagVasubVx => true,
  TagVsmulVv => true, TagVsmulVx => true,
  TagVssrlVv => true, TagVssrlVx => true, TagVssrlVi => true,
  TagVssraVv => true, TagVssraVx => true, TagVssraVi => true,
  _ => false
}

function vec_div_elem(a : bits(64), b : bits(64), sew : int,
                      is_unsigned : bool, is_rem : bool) -> bits(64) = {
  let num : int = if is_unsigned then vec_zext_elem(a, sew) else vec_sext_elem(a, sew);
  let den : int = if is_unsigned then vec_zext_elem(b, sew) else vec_sext_elem(b, sew);
  if is_rem then {
    let r : int = if den == 0 then num else rem_round_zero(num, den);
    to_bits_truncate(64, r)
  } else {
    let q0 : int = if den == 0 then -1 else quot_round_zero(num, den);
    let elem_max : int = match sew {
      8 => 127,
      16 => 32767,
      32 => 2147483647,
      _ => 9223372036854775807
    };
    let elem_min : int = match sew {
      8 => -128,
      16 => -32768,
      32 => -2147483648,
      _ => negate(9223372036854775808)
    };
    let q : int = if not(is_unsigned) & q0 > elem_max then elem_min else q0;
    to_bits_truncate(64, q)
  }
}

function vec_mac_elem(tag : Tag, a : bits(64), b : bits(64), d : bits(64), sew : int) -> bits(64) = {
  let as_ = vec_sext_elem(a, sew);
  let bs = vec_sext_elem(b, sew);
  let ds = vec_sext_elem(d, sew);
  let raw : bits(64) = match tag {
    TagVmaccVv => to_bits_truncate(64, bs * as_ + ds),
    TagVmaccVx => to_bits_truncate(64, bs * as_ + ds),
    TagVnmsacVv => to_bits_truncate(64, ds - bs * as_),
    TagVnmsacVx => to_bits_truncate(64, ds - bs * as_),
    TagVmaddVv => to_bits_truncate(64, bs * ds + as_),
    TagVmaddVx => to_bits_truncate(64, bs * ds + as_),
    TagVnmsubVv => to_bits_truncate(64, as_ - bs * ds),
    TagVnmsubVx => to_bits_truncate(64, as_ - bs * ds),
    _ => zeros()
  };
  vec_mask_sew(raw, sew)
}

function vec_int_alu_elem(tag : Tag, a : bits(64), b : bits(64), sew : int) -> bits(64) = {
  let au = vec_zext_elem(a, sew);
  let bu = vec_zext_elem(b, sew);
  let as_ = vec_sext_elem(a, sew);
  let bs = vec_sext_elem(b, sew);
  let sh : int = match sew {
    8 => unsigned(b[2..0]),
    16 => unsigned(b[3..0]),
    32 => unsigned(b[4..0]),
    _ => unsigned(b[5..0])
  };
  let raw : bits(64) = match tag {
    TagVaddVv => a + b,
    TagVaddVx => a + b,
    TagVaddVi => a + b,
    TagVsubVv => a - b,
    TagVsubVx => a - b,
    TagVrsubVx => b - a,
    TagVrsubVi => b - a,
    TagVandVv => a & b,
    TagVandVx => a & b,
    TagVandVi => a & b,
    TagVorVv => a | b,
    TagVorVx => a | b,
    TagVorVi => a | b,
    TagVxorVv => a ^ b,
    TagVxorVx => a ^ b,
    TagVxorVi => a ^ b,
    TagVsllVv => vec_sll_elem(a, sh, sew),
    TagVsllVx => vec_sll_elem(a, sh, sew),
    TagVsllVi => vec_sll_elem(a, sh, sew),
    TagVsrlVv => vec_srl_elem(a, sh, sew),
    TagVsrlVx => vec_srl_elem(a, sh, sew),
    TagVsrlVi => vec_srl_elem(a, sh, sew),
    TagVsraVv => vec_sra_elem(a, sh, sew),
    TagVsraVx => vec_sra_elem(a, sh, sew),
    TagVsraVi => vec_sra_elem(a, sh, sew),
    TagVminuVv => if au < bu then a else b,
    TagVminuVx => if au < bu then a else b,
    TagVminVv => if as_ < bs then a else b,
    TagVminVx => if as_ < bs then a else b,
    TagVmaxuVv => if au > bu then a else b,
    TagVmaxuVx => if au > bu then a else b,
    TagVmaxVv => if as_ > bs then a else b,
    TagVmaxVx => if as_ > bs then a else b,
    TagVmulVv => to_bits_truncate(64, as_ * bs),
    TagVmulVx => to_bits_truncate(64, as_ * bs),
    TagVmulhVv => vec_mulh_elem(a, b, sew, true, true),
    TagVmulhVx => vec_mulh_elem(a, b, sew, true, true),
    TagVmulhuVv => vec_mulh_elem(a, b, sew, false, false),
    TagVmulhuVx => vec_mulh_elem(a, b, sew, false, false),
    TagVmulhsuVv => vec_mulh_elem(a, b, sew, true, false),
    TagVmulhsuVx => vec_mulh_elem(a, b, sew, true, false),
    TagVdivuVv => vec_div_elem(a, b, sew, true, false),
    TagVdivuVx => vec_div_elem(a, b, sew, true, false),
    TagVdivVv => vec_div_elem(a, b, sew, false, false),
    TagVdivVx => vec_div_elem(a, b, sew, false, false),
    TagVremuVv => vec_div_elem(a, b, sew, true, true),
    TagVremuVx => vec_div_elem(a, b, sew, true, true),
    TagVremVv => vec_div_elem(a, b, sew, false, true),
    TagVremVx => vec_div_elem(a, b, sew, false, true),
    TagVmvVv => b,
    TagVmvVx => b,
    TagVmvVi => b,
    _ => zeros()
  };
  vec_mask_sew(raw, sew)
}


function vec_int_cmp_elem(tag : Tag, a : bits(64), b : bits(64), sew : int) -> bool = {
  let au = vec_zext_elem(a, sew);
  let bu = vec_zext_elem(b, sew);
  let as_ = vec_sext_elem(a, sew);
  let bs = vec_sext_elem(b, sew);
  match tag {
    TagVmseqVv => au == bu,
    TagVmseqVx => au == bu,
    TagVmseqVi => au == bu,
    TagVmsneVv => au != bu,
    TagVmsneVx => au != bu,
    TagVmsneVi => au != bu,
    TagVmsltuVv => au < bu,
    TagVmsltuVx => au < bu,
    TagVmsltVv => as_ < bs,
    TagVmsltVx => as_ < bs,
    TagVmsleuVv => au <= bu,
    TagVmsleuVx => au <= bu,
    TagVmsleuVi => au <= bu,
    TagVmsleVv => as_ <= bs,
    TagVmsleVx => as_ <= bs,
    TagVmsleVi => as_ <= bs,
    TagVmsgtuVx => au > bu,
    TagVmsgtuVi => au > bu,
    TagVmsgtVx => as_ > bs,
    TagVmsgtVi => as_ > bs,
    _ => false
  }
}

function vec_is_int_cmp(tag : Tag) -> bool = match tag {
  TagVmseqVv => true, TagVmsneVv => true, TagVmsltuVv => true, TagVmsltVv => true,
  TagVmsleuVv => true, TagVmsleVv => true,
  TagVmseqVx => true, TagVmsneVx => true, TagVmsltuVx => true, TagVmsltVx => true,
  TagVmsleuVx => true, TagVmsleVx => true, TagVmsgtuVx => true, TagVmsgtVx => true,
  TagVmseqVi => true, TagVmsneVi => true, TagVmsleuVi => true, TagVmsleVi => true,
  TagVmsgtuVi => true, TagVmsgtVi => true,
  _ => false
}

function vec_is_int_merge(tag : Tag) -> bool = match tag {
  TagVmergeVvm => true, TagVmergeVxm => true, TagVmergeVim => true, _ => false
}

function vec_is_int_mac(tag : Tag) -> bool = match tag {
  TagVmaccVv => true, TagVnmsacVv => true, TagVmaddVv => true, TagVnmsubVv => true,
  TagVmaccVx => true, TagVnmsacVx => true, TagVmaddVx => true, TagVnmsubVx => true,
  _ => false
}

function vec_is_int_adc_sbc(tag : Tag) -> bool = match tag {
  TagVadcVvm => true, TagVsbcVvm => true,
  TagVadcVxm => true, TagVsbcVxm => true,
  TagVadcVim => true,
  _ => false
}

function vec_is_int_carry_out(tag : Tag) -> bool = match tag {
  TagVmadcVvm => true, TagVmsbcVvm => true, TagVmadcVv => true, TagVmsbcVv => true,
  TagVmadcVxm => true, TagVmsbcVxm => true, TagVmadcVx => true, TagVmsbcVx => true,
  TagVmadcVim => true, TagVmadcVi => true,
  _ => false
}

function vec_is_int_carry_in(tag : Tag) -> bool = match tag {
  TagVadcVvm => true, TagVsbcVvm => true, TagVmadcVvm => true, TagVmsbcVvm => true,
  TagVadcVxm => true, TagVsbcVxm => true, TagVmadcVxm => true, TagVmsbcVxm => true,
  TagVadcVim => true, TagVmadcVim => true,
  _ => false
}

function vec_is_int_sub_carry(tag : Tag) -> bool = match tag {
  TagVsbcVvm => true, TagVmsbcVvm => true, TagVmsbcVv => true,
  TagVsbcVxm => true, TagVmsbcVxm => true, TagVmsbcVx => true,
  _ => false
}

function vec_is_int_vv(tag : Tag) -> bool = match tag {
  TagVaddVv => true, TagVsubVv => true, TagVandVv => true, TagVorVv => true,
  TagVxorVv => true, TagVsllVv => true, TagVsrlVv => true, TagVsraVv => true,
  TagVminuVv => true, TagVminVv => true, TagVmaxuVv => true, TagVmaxVv => true,
  TagVmulVv => true, TagVmulhVv => true, TagVmulhuVv => true, TagVmulhsuVv => true,
  TagVdivuVv => true, TagVdivVv => true, TagVremuVv => true, TagVremVv => true,
  TagVmaccVv => true, TagVnmsacVv => true, TagVmaddVv => true, TagVnmsubVv => true,
  TagVadcVvm => true, TagVsbcVvm => true,
  TagVmadcVvm => true, TagVmsbcVvm => true, TagVmadcVv => true, TagVmsbcVv => true,
  TagVsadduVv => true, TagVsaddVv => true, TagVssubuVv => true, TagVssubVv => true,
  TagVaadduVv => true, TagVaaddVv => true, TagVasubuVv => true, TagVasubVv => true,
  TagVsmulVv => true, TagVssrlVv => true, TagVssraVv => true,
  TagVmvVv => true, TagVmergeVvm => true,
  TagVmseqVv => true, TagVmsneVv => true, TagVmsltuVv => true, TagVmsltVv => true,
  TagVmsleuVv => true, TagVmsleVv => true,
  _ => false
}

function vec_is_int_vx(tag : Tag) -> bool = match tag {
  TagVaddVx => true, TagVsubVx => true, TagVrsubVx => true,
  TagVandVx => true, TagVorVx => true, TagVxorVx => true,
  TagVsllVx => true, TagVsrlVx => true, TagVsraVx => true,
  TagVminuVx => true, TagVminVx => true, TagVmaxuVx => true, TagVmaxVx => true,
  TagVmulVx => true, TagVmulhVx => true, TagVmulhuVx => true, TagVmulhsuVx => true,
  TagVdivuVx => true, TagVdivVx => true, TagVremuVx => true, TagVremVx => true,
  TagVmaccVx => true, TagVnmsacVx => true, TagVmaddVx => true, TagVnmsubVx => true,
  TagVadcVxm => true, TagVsbcVxm => true,
  TagVmadcVxm => true, TagVmsbcVxm => true, TagVmadcVx => true, TagVmsbcVx => true,
  TagVsadduVx => true, TagVsaddVx => true, TagVssubuVx => true, TagVssubVx => true,
  TagVaadduVx => true, TagVaaddVx => true, TagVasubuVx => true, TagVasubVx => true,
  TagVsmulVx => true, TagVssrlVx => true, TagVssraVx => true,
  TagVmvVx => true, TagVmergeVxm => true,
  TagVmseqVx => true, TagVmsneVx => true, TagVmsltuVx => true, TagVmsltVx => true,
  TagVmsleuVx => true, TagVmsleVx => true, TagVmsgtuVx => true, TagVmsgtVx => true,
  _ => false
}

function vec_is_int_vi(tag : Tag) -> bool = match tag {
  TagVaddVi => true, TagVrsubVi => true,
  TagVandVi => true, TagVorVi => true, TagVxorVi => true,
  TagVsllVi => true, TagVsrlVi => true, TagVsraVi => true,
  TagVadcVim => true, TagVmadcVim => true, TagVmadcVi => true,
  TagVsadduVi => true, TagVsaddVi => true, TagVssrlVi => true, TagVssraVi => true,
  TagVmvVi => true, TagVmergeVim => true,
  TagVmseqVi => true, TagVmsneVi => true, TagVmsleuVi => true, TagVmsleVi => true,
  TagVmsgtuVi => true, TagVmsgtVi => true,
  _ => false
}

function vec_get_elem128(v : bits(128), idx : int, sew : int) -> bits(64) = match sew {
  8 => {
    let sh = idx * 8;
    zero_extend((v >> sh)[7..0])
  },
  16 => {
    let sh = idx * 16;
    zero_extend((v >> sh)[15..0])
  },
  32 => {
    let sh = idx * 32;
    zero_extend((v >> sh)[31..0])
  },
  _ => {
    let sh = idx * 64;
    (v >> sh)[63..0]
  }
}

function vec_set_bit128(v : bits(128), idx : int, b : bool) -> bits(128) =
  if b then v | (zero_extend(0b1) << idx)
  else v & ~(zero_extend(0b1) << idx)

function vec_bit128(v : bits(128), idx : int) -> bool =
  ((v >> idx)[0..0]) == 0b1

function vec_reg_aligned(r : bits(5), regs : int) -> bool = match regs {
  2 => r[0..0] == 0b0,
  4 => r[1..0] == 0b00,
  8 => r[2..0] == 0b000,
  _ => true
}

function vec_cmp_overlap_ok(rs : int, rd : int, regs : int) -> bool =
  if regs <= 1 then true
  else (rd <= rs) | (rd >= rs + regs)

function vec_run_int_alu(tag : Tag, ops : VecComputeOperands, sew : int,
                         vl_int : int, vlmax : int, vxrm : bits(2)) -> (bits(128), bool) = {
  let is_vv = vec_is_int_vv(tag);
  let is_vx = vec_is_int_vx(tag);
  let is_merge = vec_is_int_merge(tag);
  let is_cmp = vec_is_int_cmp(tag);
  let is_mac = vec_is_int_mac(tag);
  let is_adc_sbc = vec_is_int_adc_sbc(tag);
  let is_carry_out = vec_is_int_carry_out(tag);
  let is_carry_in = vec_is_int_carry_in(tag);
  let is_sub_carry = vec_is_int_sub_carry(tag);
  let num_elem : int = match sew { 8 => 16, 16 => 8, 32 => 4, _ => 2 };
  let sew_lim : int = match sew {
    8 => 256,
    16 => 65536,
    32 => 4294967296,
    _ => 18446744073709551616
  };
  let base_g : int = unsigned(ops.uop_idx) * num_elem;
  let lim : int = if vl_int < vlmax then vl_int else vlmax;
  if is_cmp | is_carry_out then {
    var out : bits(128) = ops.old_vd;
    foreach (i from 0 to 15) {
      if i < num_elem then {
        let g = base_g + i;
        if g < lim & g < 128 then {
          let active = if is_carry_out then true else (ops.vm | vec_bit128(ops.mask, g));
          if active then {
            let a = vec_get_elem128(ops.vs2, i, sew);
            let b = if is_vv then vec_get_elem128(ops.vs1, i, sew)
                    else if is_vx then vec_mask_sew(ops.scalar, sew)
                    else vec_mask_sew(ops.imm, sew);
            let c : bool = if is_carry_out then {
              let au = vec_zext_elem(a, sew);
              let bu = vec_zext_elem(b, sew);
              let cin : int = if is_carry_in & vec_bit128(ops.mask, g) then 1 else 0;
              if is_sub_carry then (au - bu - cin) < 0
              else (au + bu + cin) >= sew_lim
            } else vec_int_cmp_elem(tag, a, b, sew);
            out = vec_set_bit128(out, g, c);
          };
        };
      };
    };
    (out, false)
  } else {
    let is_fixed = vec_is_int_fixed(tag);
    var out : bits(128) = zeros();
    var any_sat : bool = false;
    foreach (i from 0 to 15) {
      if i < num_elem then {
        let g = base_g + i;
        let old_e = vec_get_elem128(ops.old_vd, i, sew);
        let elem_val : bits(64) =
          if g >= lim then old_e
          else if is_merge then {
            let a = vec_get_elem128(ops.vs2, i, sew);
            let b = if is_vv then vec_get_elem128(ops.vs1, i, sew)
                    else if is_vx then vec_mask_sew(ops.scalar, sew)
                    else vec_mask_sew(ops.imm, sew);
            if vec_bit128(ops.mask, g) then b else a
          } else if is_adc_sbc then {
            let a = vec_get_elem128(ops.vs2, i, sew);
            let b = if is_vv then vec_get_elem128(ops.vs1, i, sew)
                    else if is_vx then vec_mask_sew(ops.scalar, sew)
                    else vec_mask_sew(ops.imm, sew);
            let cin : bits(64) = if vec_bit128(ops.mask, g) then 0x0000000000000001 else zeros();
            let raw = if is_sub_carry then a - b - cin else a + b + cin;
            vec_mask_sew(raw, sew)
          } else {
            let active = ops.vm | vec_bit128(ops.mask, g);
            if not(active) then old_e
            else {
              let a = vec_get_elem128(ops.vs2, i, sew);
              let b = if is_vv then vec_get_elem128(ops.vs1, i, sew)
                      else if is_vx then vec_mask_sew(ops.scalar, sew)
                      else vec_mask_sew(ops.imm, sew);
              if is_mac then vec_mac_elem(tag, a, b, old_e, sew)
              else if is_fixed then {
                let (fv, sat) = vec_fixed_elem(tag, a, b, sew, vxrm);
                if sat then any_sat = true;
                fv
              } else vec_int_alu_elem(tag, a, b, sew)
            }
          };
        let sh = i * sew;
        out = out | (zero_extend(elem_val) << sh);
      };
    };
    (out, any_sat)
  }
}

function vec_is_widen_vv(tag : Tag) -> bool = match tag {
  TagVwadduVv => true, TagVwaddVv => true, TagVwsubuVv => true, TagVwsubVv => true,
  TagVwmuluVv => true, TagVwmulsuVv => true, TagVwmulVv => true,
  TagVwmaccuVv => true, TagVwmaccVv => true, TagVwmaccsuVv => true,
  _ => false
}

function vec_is_widen_vx(tag : Tag) -> bool = match tag {
  TagVwadduVx => true, TagVwaddVx => true, TagVwsubuVx => true, TagVwsubVx => true,
  TagVwmuluVx => true, TagVwmulsuVx => true, TagVwmulVx => true,
  TagVwmaccuVx => true, TagVwmaccVx => true, TagVwmaccsuVx => true, TagVwmaccusVx => true,
  _ => false
}

function vec_is_widen_wv(tag : Tag) -> bool = match tag {
  TagVwadduWv => true, TagVwaddWv => true, TagVwsubuWv => true, TagVwsubWv => true,
  _ => false
}

function vec_is_widen_wx(tag : Tag) -> bool = match tag {
  TagVwadduWx => true, TagVwaddWx => true, TagVwsubuWx => true, TagVwsubWx => true,
  _ => false
}

function vec_is_narrow_wv(tag : Tag) -> bool = match tag {
  TagVnsrlWv => true, TagVnsraWv => true, TagVnclipuWv => true, TagVnclipWv => true,
  _ => false
}

function vec_is_narrow_wx(tag : Tag) -> bool = match tag {
  TagVnsrlWx => true, TagVnsraWx => true, TagVnclipuWx => true, TagVnclipWx => true,
  _ => false
}

function vec_is_narrow_wi(tag : Tag) -> bool = match tag {
  TagVnsrlWi => true, TagVnsraWi => true, TagVnclipuWi => true, TagVnclipWi => true,
  _ => false
}

function vec_is_int_ext(tag : Tag) -> bool = match tag {
  TagVzextVf2 => true, TagVsextVf2 => true,
  TagVzextVf4 => true, TagVsextVf4 => true,
  TagVzextVf8 => true, TagVsextVf8 => true,
  _ => false
}

function vec_widen_elem(tag : Tag, a : bits(64), b : bits(64), d : bits(64),
                        sew : int, sew2 : int) -> bits(64) = {
  let au = vec_zext_elem(a, sew);
  let bu = vec_zext_elem(b, sew);
  let as_ = vec_sext_elem(a, sew);
  let bs = vec_sext_elem(b, sew);
  let a2u = vec_zext_elem(a, sew2);
  let a2s = vec_sext_elem(a, sew2);
  let raw : bits(64) = match tag {
    TagVwadduVv => to_bits_truncate(64, au + bu),
    TagVwadduVx => to_bits_truncate(64, au + bu),
    TagVwaddVv  => to_bits_truncate(64, as_ + bs),
    TagVwaddVx  => to_bits_truncate(64, as_ + bs),
    TagVwsubuVv => to_bits_truncate(64, au - bu),
    TagVwsubuVx => to_bits_truncate(64, au - bu),
    TagVwsubVv  => to_bits_truncate(64, as_ - bs),
    TagVwsubVx  => to_bits_truncate(64, as_ - bs),
    TagVwadduWv => to_bits_truncate(64, a2u + bu),
    TagVwadduWx => to_bits_truncate(64, a2u + bu),
    TagVwaddWv  => to_bits_truncate(64, a2s + bs),
    TagVwaddWx  => to_bits_truncate(64, a2s + bs),
    TagVwsubuWv => to_bits_truncate(64, a2u - bu),
    TagVwsubuWx => to_bits_truncate(64, a2u - bu),
    TagVwsubWv  => to_bits_truncate(64, a2s - bs),
    TagVwsubWx  => to_bits_truncate(64, a2s - bs),
    TagVwmuluVv => to_bits_truncate(64, au * bu),
    TagVwmuluVx => to_bits_truncate(64, au * bu),
    TagVwmulVv  => to_bits_truncate(64, as_ * bs),
    TagVwmulVx  => to_bits_truncate(64, as_ * bs),
    TagVwmulsuVv => to_bits_truncate(64, as_ * bu),
    TagVwmulsuVx => to_bits_truncate(64, as_ * bu),
    TagVwmaccuVv => to_bits_truncate(64, bu * au) + d,
    TagVwmaccuVx => to_bits_truncate(64, bu * au) + d,
    TagVwmaccVv  => to_bits_truncate(64, bs * as_) + d,
    TagVwmaccVx  => to_bits_truncate(64, bs * as_) + d,
    TagVwmaccsuVv => to_bits_truncate(64, bs * au) + d,
    TagVwmaccsuVx => to_bits_truncate(64, bs * au) + d,
    TagVwmaccusVx => to_bits_truncate(64, bu * as_) + d,
    _ => zeros()
  };
  vec_mask_sew(raw, sew2)
}

function vec_run_widen(tag : Tag, ops : VecComputeOperands, sew : int,
                       vl_int : int, vlmax : int) -> bits(128) = {
  let sew2 = sew * 2;
  let num_elem_w : int = match sew2 { 16 => 8, 32 => 4, _ => 2 };
  let is_wv = vec_is_widen_wv(tag);
  let is_wx = vec_is_widen_wx(tag);
  let is_wide_vs2 = is_wv | is_wx;
  let is_vec_vs1 = vec_is_widen_vv(tag) | is_wv;
  let k = unsigned(ops.uop_idx);
  let half_off : int = (k % 2) * num_elem_w;
  let base_g : int = k * num_elem_w;
  let lim : int = if vl_int < vlmax then vl_int else vlmax;
  var out : bits(128) = zeros();
  foreach (i from 0 to 7) {
    if i < num_elem_w then {
      let g = base_g + i;
      let old_e = vec_get_elem128(ops.old_vd, i, sew2);
      let elem_val : bits(64) =
        if g >= lim then old_e
        else {
          let active = ops.vm | vec_bit128(ops.mask, g);
          if not(active) then old_e
          else {
            let a = if is_wide_vs2 then vec_get_elem128(ops.vs2, i, sew2)
                    else vec_get_elem128(ops.vs2, half_off + i, sew);
            let b = if is_vec_vs1 then vec_get_elem128(ops.vs1, half_off + i, sew)
                    else vec_mask_sew(ops.scalar, sew);
            vec_widen_elem(tag, a, b, old_e, sew, sew2)
          }
        };
      let sh = i * sew2;
      out = out | (zero_extend(elem_val) << sh);
    };
  };
  out
}

function vec_narrow_elem(tag : Tag, a : bits(64), b : bits(64), sew : int,
                         sew2 : int, vxrm : bits(2)) -> (bits(64), bool) = {
  let sh : int = match sew2 {
    16 => unsigned(b[3..0]),
    32 => unsigned(b[4..0]),
    _ => unsigned(b[5..0])
  };
  let umax : int = match sew {
    8 => 255,
    16 => 65535,
    _ => 4294967295
  };
  let smax : int = match sew {
    8 => 127,
    16 => 32767,
    _ => 2147483647
  };
  let smin : int = match sew {
    8 => -128,
    16 => -32768,
    _ => -2147483648
  };
  let is_srl = tag == TagVnsrlWv | tag == TagVnsrlWx | tag == TagVnsrlWi;
  let is_sra = tag == TagVnsraWv | tag == TagVnsraWx | tag == TagVnsraWi;
  let is_clipu = tag == TagVnclipuWv | tag == TagVnclipuWx | tag == TagVnclipuWi;
  if is_srl then {
    (vec_mask_sew(vec_srl_elem(a, sh, sew2), sew), false)
  } else if is_sra then {
    (vec_mask_sew(vec_sra_elem(a, sh, sew2), sew), false)
  } else if is_clipu then {
    let v : bits(128) = zero_extend(vec_mask_sew(a, sew2));
    let r = vec_fixed_round_incr(v, sh, vxrm);
    let shifted : int = vec_zext_elem(vec_srl_elem(a, sh, sew2), sew2) + r;
    if shifted > umax then (to_bits_truncate(64, umax), true)
    else (vec_mask_sew(to_bits_truncate(64, shifted), sew), false)
  } else {
    let v : bits(128) = zero_extend(vec_mask_sew(a, sew2));
    let r = vec_fixed_round_incr(v, sh, vxrm);
    let shifted : int = vec_sext_elem(vec_sra_elem(a, sh, sew2), sew2) + r;
    if shifted > smax then (to_bits_truncate(64, smax), true)
    else if shifted < smin then (vec_mask_sew(to_bits_truncate(64, smin), sew), true)
    else (vec_mask_sew(to_bits_truncate(64, shifted), sew), false)
  }
}

function vec_run_narrow(tag : Tag, ops : VecComputeOperands, sew : int,
                        vl_int : int, vlmax : int, vxrm : bits(2)) -> (bits(128), bool) = {
  let sew2 = sew * 2;
  let num_elem_w : int = match sew2 { 16 => 8, 32 => 4, _ => 2 };
  let is_wv = vec_is_narrow_wv(tag);
  let is_wx = vec_is_narrow_wx(tag);
  let k = unsigned(ops.uop_idx);
  let half_off : int = (k % 2) * num_elem_w;
  let base_g : int = k * num_elem_w;
  let lim : int = if vl_int < vlmax then vl_int else vlmax;
  let elem_mask : bits(128) = match sew {
    8 => zero_extend(0xFF : bits(8)),
    16 => zero_extend(0xFFFF : bits(16)),
    _ => zero_extend(0xFFFFFFFF : bits(32))
  };
  var out : bits(128) = ops.old_vd;
  var any_sat : bool = false;
  foreach (i from 0 to 7) {
    if i < num_elem_w then {
      let g = base_g + i;
      if g < lim then {
        let active = ops.vm | vec_bit128(ops.mask, g);
        if active then {
          let dst_i = half_off + i;
          let a = vec_get_elem128(ops.vs2, i, sew2);
          let b = if is_wv then vec_get_elem128(ops.vs1, dst_i, sew)
                  else if is_wx then ops.scalar
                  else ops.imm;
          let (nv, sat) = vec_narrow_elem(tag, a, b, sew, sew2, vxrm);
          if sat then any_sat = true;
          let sh = dst_i * sew;
          out = (out & ~(elem_mask << sh)) | (zero_extend(nv) << sh);
        };
      };
    };
  };
  (out, any_sat)
}

function vec_run_ext(tag : Tag, ops : VecComputeOperands, sew : int,
                     frac_pow : int, is_signed : bool,
                     vl_int : int, vlmax : int) -> bits(128) = {
  let sew_src : int = match frac_pow {
    1 => if sew == 16 then 8 else if sew == 32 then 16 else 32,
    2 => if sew == 32 then 8 else 16,
    _ => 8
  };
  let num_elem : int = match sew { 16 => 8, 32 => 4, _ => 2 };
  let k = unsigned(ops.uop_idx);
  let sub : int = match frac_pow { 1 => k % 2, 2 => k % 4, _ => k % 8 };
  let src_off : int = sub * num_elem;
  let base_g : int = k * num_elem;
  let lim : int = if vl_int < vlmax then vl_int else vlmax;
  var out : bits(128) = zeros();
  foreach (i from 0 to 7) {
    if i < num_elem then {
      let g = base_g + i;
      let old_e = vec_get_elem128(ops.old_vd, i, sew);
      let elem_val : bits(64) =
        if g >= lim then old_e
        else {
          let active = ops.vm | vec_bit128(ops.mask, g);
          if not(active) then old_e
          else {
            let raw = vec_get_elem128(ops.vs2, src_off + i, sew_src);
            let ext : bits(64) = if is_signed then to_bits_truncate(64, vec_sext_elem(raw, sew_src))
                                 else raw;
            vec_mask_sew(ext, sew)
          }
        };
      let sh = i * sew;
      out = out | (zero_extend(elem_val) << sh);
    };
  };
  out
}

function vec_is_mask_logical(tag : Tag) -> bool = match tag {
  TagVmandMm => true, TagVmnandMm => true, TagVmandnMm => true, TagVmxorMm => true,
  TagVmorMm => true, TagVmnorMm => true, TagVmornMm => true, TagVmxnorMm => true,
  _ => false
}

function vec_is_mask_setbit(tag : Tag) -> bool = match tag {
  TagVmsbfM => true, TagVmsifM => true, TagVmsofM => true, _ => false
}

function vec_is_int_red(tag : Tag) -> bool = match tag {
  TagVredsumVs => true, TagVredandVs => true, TagVredorVs => true, TagVredxorVs => true,
  TagVredminuVs => true, TagVredminVs => true, TagVredmaxuVs => true, TagVredmaxVs => true,
  TagVwredsumuVs => true, TagVwredsumVs => true,
  _ => false
}

function vec_is_slide_perm(tag : Tag) -> bool = match tag {
  TagVslideupVx => true, TagVslideupVi => true,
  TagVslidedownVx => true, TagVslidedownVi => true,
  TagVslide1upVx => true, TagVslide1downVx => true,
  TagVrgatherVv => true, TagVrgatherei16Vv => true,
  TagVrgatherVx => true, TagVrgatherVi => true,
  TagVcompressVm => true,
  _ => false
}

function vec_run_mask_logical(tag : Tag, ops : VecComputeOperands, vl_int : int) -> bits(128) = {
  let lim : int = if vl_int < 128 then vl_int else 128;
  var out : bits(128) = ops.old_vd;
  foreach (i from 0 to 127) {
    if i < lim then {
      let a = vec_bit128(ops.vs2, i);
      let b = vec_bit128(ops.vs1, i);
      let r : bool = match tag {
        TagVmandMm  => a & b,
        TagVmnandMm => not(a & b),
        TagVmandnMm => a & not(b),
        TagVmxorMm  => a != b,
        TagVmorMm   => a | b,
        TagVmnorMm  => not(a | b),
        TagVmornMm  => a | not(b),
        _           => a == b
      };
      out = vec_set_bit128(out, i, r);
    };
  };
  out
}

function vec_run_mask_setbit(tag : Tag, ops : VecComputeOperands, vl_int : int) -> bits(128) = {
  let lim : int = if vl_int < 128 then vl_int else 128;
  var out : bits(128) = ops.old_vd;
  var found : bool = false;
  foreach (i from 0 to 127) {
    if i < lim then {
      let active = ops.vm | vec_bit128(ops.mask, i);
      if active then {
        let s = vec_bit128(ops.vs2, i);
        let r : bool = match tag {
          TagVmsbfM => {
            if s then found = true;
            not(found)
          },
          TagVmsifM => {
            let res = not(found);
            if s then found = true;
            res
          },
          _ => {
            if s & not(found) then {
              found = true;
              true
            } else false
          }
        };
        out = vec_set_bit128(out, i, r);
      };
    };
  };
  out
}

function vec_run_viota_vid(tag : Tag, ops : VecComputeOperands, sew : int,
                           vl_int : int, vlmax : int) -> bits(128) = {
  let num_elem : int = match sew { 8 => 16, 16 => 8, 32 => 4, _ => 2 };
  let base_g : int = unsigned(ops.uop_idx) * num_elem;
  let lim : int = if vl_int < vlmax then vl_int else vlmax;
  var sum : int = 0;
  if tag == TagViotaM then {
    foreach (p from 0 to 127) {
      if p < base_g & p < lim then {
        if (ops.vm | vec_bit128(ops.mask, p)) & vec_bit128(ops.vs2, p) then sum = sum + 1;
      };
    };
  };
  var out : bits(128) = zeros();
  foreach (i from 0 to 15) {
    if i < num_elem then {
      let g = base_g + i;
      let old_e = vec_get_elem128(ops.old_vd, i, sew);
      let elem_val : bits(64) =
        if g >= lim then old_e
        else {
          let active = ops.vm | vec_bit128(ops.mask, g);
          if not(active) then old_e
          else if tag == TagViotaM then {
            let v = vec_mask_sew(to_bits_truncate(64, sum), sew);
            if vec_bit128(ops.vs2, g) then sum = sum + 1;
            v
          } else {
            vec_mask_sew(to_bits_truncate(64, g), sew)
          }
        };
      let sh = i * sew;
      out = out | (zero_extend(elem_val) << sh);
    };
  };
  out
}

function vec_run_int_red(tag : Tag, ops : VecComputeOperands, sew : int,
                         vl_int : int, vlmax : int) -> bits(128) = {
  if vl_int == 0 then return ops.old_vd;
  let is_wide = tag == TagVwredsumuVs | tag == TagVwredsumVs;
  let acc_sew : int = if is_wide then sew * 2 else sew;
  let num_elem : int = match sew { 8 => 16, 16 => 8, 32 => 4, _ => 2 };
  let base_g : int = unsigned(ops.uop_idx) * num_elem;
  let lim : int = if vl_int < vlmax then vl_int else vlmax;
  var acc : bits(64) = if ops.uop_idx == zeros()
                       then vec_get_elem128(ops.vs1, 0, acc_sew)
                       else vec_get_elem128(ops.old_vd, 0, acc_sew);
  foreach (i from 0 to 15) {
    if i < num_elem then {
      let g = base_g + i;
      if g < lim then {
        let active = ops.vm | vec_bit128(ops.mask, g);
        if active then {
          let e = vec_get_elem128(ops.vs2, i, sew);
          let eu = vec_zext_elem(e, sew);
          let es = vec_sext_elem(e, sew);
          let au = vec_zext_elem(acc, acc_sew);
          let as_ = vec_sext_elem(acc, acc_sew);
          let next_acc : bits(64) = match tag {
            TagVredsumVs   => acc + e,
            TagVredandVs   => acc & e,
            TagVredorVs    => acc | e,
            TagVredxorVs   => acc ^ e,
            TagVredminuVs  => if eu < au then e else acc,
            TagVredminVs   => if es < as_ then e else acc,
            TagVredmaxuVs  => if eu > au then e else acc,
            TagVredmaxVs   => if es > as_ then e else acc,
            TagVwredsumuVs => to_bits_truncate(64, au + eu),
            _              => to_bits_truncate(64, as_ + es)
          };
          acc = vec_mask_sew(next_acc, acc_sew);
        };
      };
    };
  };
  let elem_mask : bits(128) = match acc_sew {
    8  => zero_extend(0xFF : bits(8)),
    16 => zero_extend(0xFFFF : bits(16)),
    32 => zero_extend(0xFFFFFFFF : bits(32)),
    _  => zero_extend(0xFFFFFFFFFFFFFFFF : bits(64))
  };
  (ops.old_vd & ~(elem_mask)) | zero_extend(acc)
}

function vec_run_slide_perm(tag : Tag, ops : VecComputeOperands, sew : int,
                            vl_int : int, vlmax : int, regs : int, lmul_pow : int) -> bits(128) = {
  let num_elem : int = match sew { 8 => 16, 16 => 8, 32 => 4, _ => 2 };
  let elem_mask : bits(128) = match sew {
    8  => zero_extend(0xFF : bits(8)),
    16 => zero_extend(0xFFFF : bits(16)),
    32 => zero_extend(0xFFFFFFFF : bits(32)),
    _  => zero_extend(0xFFFFFFFFFFFFFFFF : bits(64))
  };
  let lim : int = if vl_int < vlmax then vl_int else vlmax;
  let dh_b : bits(8) = match regs {
    2 => zero_extend(ops.uop_idx[7..1]),
    4 => zero_extend(ops.uop_idx[7..2]),
    8 => zero_extend(ops.uop_idx[7..3]),
    _ => ops.uop_idx
  };
  let s : int = match regs {
    2 => unsigned(ops.uop_idx[0..0]),
    4 => unsigned(ops.uop_idx[1..0]),
    8 => unsigned(ops.uop_idx[2..0]),
    _ => 0
  };
  let is_gei16 = tag == TagVrgatherei16Vv;
  let is_gei16_e8_split = is_gei16 & (sew == 8) & (lmul_pow >= 0);
  let d_b : bits(8) = if is_gei16_e8_split then zero_extend(dh_b[7..1]) else dh_b;
  let d : int = unsigned(d_b);
  let half : int = if is_gei16_e8_split then unsigned(dh_b[0..0]) else 0;
  let base_d : int = d * num_elem;
  let base_s : int = s * num_elem;
  if tag == TagVcompressVm then {
    var out : bits(128) = ops.old_vd;
    var dst_idx : int = 0;
    foreach (j from 0 to 127) {
      if j < base_s & j < lim then {
        if vec_bit128(ops.vs1, j) then {
          dst_idx = dst_idx + 1;
        };
      };
    };
    foreach (i from 0 to 15) {
      if i < num_elem then {
        let src_g = base_s + i;
        if src_g < lim & vec_bit128(ops.vs1, src_g) then {
          if dst_idx >= base_d & dst_idx < base_d + num_elem then {
            let di = dst_idx - base_d;
            let e = vec_get_elem128(ops.vs2, i, sew);
            let sh = di * sew;
            out = (out & ~(elem_mask << sh)) | (zero_extend(e) << sh);
          };
          dst_idx = dst_idx + 1;
        };
      };
    };
    out
  } else {
    let uimm5 : int = unsigned(ops.word[19..15]);
    let off_u : int = match tag {
      TagVslideupVi   => uimm5,
      TagVslidedownVi => uimm5,
      TagVrgatherVi   => uimm5,
      _               => unsigned(ops.scalar)
    };
    let is_sup = tag == TagVslideupVx | tag == TagVslideupVi;
    let is_sdn = tag == TagVslidedownVx | tag == TagVslidedownVi;
    let is_s1up = tag == TagVslide1upVx;
    let is_s1dn = tag == TagVslide1downVx;
    let is_gvv = tag == TagVrgatherVv;
    var out : bits(128) = ops.old_vd;
    foreach (i from 0 to 15) {
      let lane_ok : bool = if is_gei16_e8_split then (i >= half * 8 & i < half * 8 + 8) else (i < num_elem);
      if lane_ok then {
        let g = base_d + i;
        if g < lim then {
          let active = ops.vm | vec_bit128(ops.mask, g);
          if active & not(is_sup & g < off_u) then {
            let sh = i * sew;
            if is_sup then {
              let src_g = g - off_u;
              if src_g >= base_s & src_g < base_s + num_elem then {
                let e = vec_get_elem128(ops.vs2, src_g - base_s, sew);
                out = (out & ~(elem_mask << sh)) | (zero_extend(e) << sh);
              };
            } else if is_sdn then {
              let src_g = g + off_u;
              if src_g < vlmax then {
                if src_g >= base_s & src_g < base_s + num_elem then {
                  let e = vec_get_elem128(ops.vs2, src_g - base_s, sew);
                  out = (out & ~(elem_mask << sh)) | (zero_extend(e) << sh);
                };
              } else if s == regs - 1 then {
                out = out & ~(elem_mask << sh);
              };
            } else if is_s1up then {
              if g == 0 then {
                if s == 0 then {
                  let e = vec_mask_sew(ops.scalar, sew);
                  out = (out & ~(elem_mask << sh)) | (zero_extend(e) << sh);
                };
              } else {
                let src_g = g - 1;
                if src_g >= base_s & src_g < base_s + num_elem then {
                  let e = vec_get_elem128(ops.vs2, src_g - base_s, sew);
                  out = (out & ~(elem_mask << sh)) | (zero_extend(e) << sh);
                };
              };
            } else if is_s1dn then {
              if g + 1 < lim then {
                let src_g = g + 1;
                if src_g >= base_s & src_g < base_s + num_elem then {
                  let e = vec_get_elem128(ops.vs2, src_g - base_s, sew);
                  out = (out & ~(elem_mask << sh)) | (zero_extend(e) << sh);
                };
              } else if s == regs - 1 then {
                let e = vec_mask_sew(ops.scalar, sew);
                out = (out & ~(elem_mask << sh)) | (zero_extend(e) << sh);
              };
            } else {
              let idx : int = if is_gvv then vec_zext_elem(vec_get_elem128(ops.vs1, i, sew), sew)
                              else if is_gei16 then {
                                let idx_lane : int = match sew {
                                  8  => if lmul_pow >= 0 then i - half * 8 else i,
                                  16 => i,
                                  32 => unsigned(d_b[0..0]) * 4 + i,
                                  _  => unsigned(d_b[1..0]) * 2 + i
                                };
                                vec_zext_elem(vec_get_elem128(ops.vs1, idx_lane, 16), 16)
                              } else off_u;
              if idx < vlmax then {
                if idx >= base_s & idx < base_s + num_elem then {
                  let e = vec_get_elem128(ops.vs2, idx - base_s, sew);
                  out = (out & ~(elem_mask << sh)) | (zero_extend(e) << sh);
                };
              } else if s == 0 then {
                out = out & ~(elem_mask << sh);
              };
            };
          };
        };
      };
    };
    out
  }
}

function vec_is_fp_vv(tag : Tag) -> bool = match tag {
  TagVfaddVv => true, TagVfsubVv => true, TagVfminVv => true, TagVfmaxVv => true,
  TagVfsgnjVv => true, TagVfsgnjnVv => true, TagVfsgnjxVv => true,
  TagVfdivVv => true, TagVfmulVv => true,
  TagVfmaddVv => true, TagVfnmaddVv => true, TagVfmsubVv => true, TagVfnmsubVv => true,
  TagVfmaccVv => true, TagVfnmaccVv => true, TagVfmsacVv => true, TagVfnmsacVv => true,
  TagVmfeqVv => true, TagVmfleVv => true, TagVmfltVv => true, TagVmfneVv => true,
  _ => false
}

function vec_is_fp_vf(tag : Tag) -> bool = match tag {
  TagVfaddVf => true, TagVfsubVf => true, TagVfrsubVf => true,
  TagVfminVf => true, TagVfmaxVf => true,
  TagVfsgnjVf => true, TagVfsgnjnVf => true, TagVfsgnjxVf => true,
  TagVfdivVf => true, TagVfrdivVf => true, TagVfmulVf => true,
  TagVfmaddVf => true, TagVfnmaddVf => true, TagVfmsubVf => true, TagVfnmsubVf => true,
  TagVfmaccVf => true, TagVfnmaccVf => true, TagVfmsacVf => true, TagVfnmsacVf => true,
  TagVmfeqVf => true, TagVmfleVf => true, TagVmfltVf => true, TagVmfneVf => true,
  TagVmfgtVf => true, TagVmfgeVf => true,
  TagVfmergeVfm => true, TagVfmvVf => true,
  _ => false
}

function vec_is_fp_unary1(tag : Tag) -> bool = match tag {
  TagVfsqrtV => true, TagVfrsqrt7V => true, TagVfrec7V => true, TagVfclassV => true,
  _ => false
}

function vec_is_fp_cmp(tag : Tag) -> bool = match tag {
  TagVmfeqVv => true, TagVmfleVv => true, TagVmfltVv => true, TagVmfneVv => true,
  TagVmfeqVf => true, TagVmfleVf => true, TagVmfltVf => true, TagVmfneVf => true,
  TagVmfgtVf => true, TagVmfgeVf => true,
  _ => false
}

function vec_is_fp_fma(tag : Tag) -> bool = match tag {
  TagVfmaddVv => true, TagVfnmaddVv => true, TagVfmsubVv => true, TagVfnmsubVv => true,
  TagVfmaccVv => true, TagVfnmaccVv => true, TagVfmsacVv => true, TagVfnmsacVv => true,
  TagVfmaddVf => true, TagVfnmaddVf => true, TagVfmsubVf => true, TagVfnmsubVf => true,
  TagVfmaccVf => true, TagVfnmaccVf => true, TagVfmsacVf => true, TagVfnmsacVf => true,
  _ => false
}

function vec_fp_unbox_scalar(fs : bits(64), sew : int) -> bits(64) = match sew {
  16 => zero_extend(fp_unbox_h(fs)),
  32 => zero_extend(fp_unbox_s(fs)),
  _  => fs
}

function vec_fp_neg(x : bits(64), sew : int) -> bits(64) = match sew {
  16 => x ^ 0x0000000000008000,
  32 => x ^ 0x0000000080000000,
  _  => x ^ 0x8000000000000000
}

function vec_fp_bin_elem(tag : Tag, a : bits(64), b : bits(64), sew : int,
                         rm : bits(3)) -> (bits(5), bits(64)) = {
  let is_add = tag == TagVfaddVv | tag == TagVfaddVf;
  let is_sub = tag == TagVfsubVv | tag == TagVfsubVf;
  let is_rsub = tag == TagVfrsubVf;
  let is_mul = tag == TagVfmulVv | tag == TagVfmulVf;
  let is_div = tag == TagVfdivVv | tag == TagVfdivVf;
  let is_rdiv = tag == TagVfrdivVf;
  let is_min = tag == TagVfminVv | tag == TagVfminVf;
  let is_max = tag == TagVfmaxVv | tag == TagVfmaxVf;
  let is_sgnj = tag == TagVfsgnjVv | tag == TagVfsgnjVf;
  let is_sgnjn = tag == TagVfsgnjnVv | tag == TagVfsgnjnVf;
  let is_sgnjx = tag == TagVfsgnjxVv | tag == TagVfsgnjxVf;
  if sew == 16 then {
    let ah = a[15..0];
    let bh = b[15..0];
    let (fl, r) : (bits(5), bits(16)) =
      if is_add then riscv_f16Add(rm, ah, bh)
      else if is_sub then riscv_f16Sub(rm, ah, bh)
      else if is_rsub then riscv_f16Sub(rm, bh, ah)
      else if is_mul then riscv_f16Mul(rm, ah, bh)
      else if is_div then riscv_f16Div(rm, ah, bh)
      else if is_rdiv then riscv_f16Div(rm, bh, ah)
      else if is_min then fp_min_h(ah, bh, false)
      else if is_max then fp_max_h(ah, bh, false)
      else if is_sgnj then (zeros(), fp_sgnj_h(ah, bh, 0))
      else if is_sgnjn then (zeros(), fp_sgnj_h(ah, bh, 1))
      else if is_sgnjx then (zeros(), fp_sgnj_h(ah, bh, 2))
      else (zeros(), bh);
    (fl, zero_extend(r))
  } else if sew == 32 then {
    let as_ = a[31..0];
    let bs = b[31..0];
    let (fl, r) : (bits(5), bits(32)) =
      if is_add then riscv_f32Add(rm, as_, bs)
      else if is_sub then riscv_f32Sub(rm, as_, bs)
      else if is_rsub then riscv_f32Sub(rm, bs, as_)
      else if is_mul then riscv_f32Mul(rm, as_, bs)
      else if is_div then riscv_f32Div(rm, as_, bs)
      else if is_rdiv then riscv_f32Div(rm, bs, as_)
      else if is_min then fp_min_s(as_, bs, false)
      else if is_max then fp_max_s(as_, bs, false)
      else if is_sgnj then (zeros(), fp_sgnj_s(as_, bs, 0))
      else if is_sgnjn then (zeros(), fp_sgnj_s(as_, bs, 1))
      else if is_sgnjx then (zeros(), fp_sgnj_s(as_, bs, 2))
      else (zeros(), bs);
    (fl, zero_extend(r))
  } else {
    let (fl, r) : (bits(5), bits(64)) =
      if is_add then riscv_f64Add(rm, a, b)
      else if is_sub then riscv_f64Sub(rm, a, b)
      else if is_rsub then riscv_f64Sub(rm, b, a)
      else if is_mul then riscv_f64Mul(rm, a, b)
      else if is_div then riscv_f64Div(rm, a, b)
      else if is_rdiv then riscv_f64Div(rm, b, a)
      else if is_min then fp_min_d(a, b, false)
      else if is_max then fp_max_d(a, b, false)
      else if is_sgnj then (zeros(), fp_sgnj_d(a, b, 0))
      else if is_sgnjn then (zeros(), fp_sgnj_d(a, b, 1))
      else if is_sgnjx then (zeros(), fp_sgnj_d(a, b, 2))
      else (zeros(), b);
    (fl, r)
  }
}

function vec_fp_fma_elem(tag : Tag, vs2_e : bits(64), vs1_e : bits(64), vd_e : bits(64),
                         sew : int, rm : bits(3)) -> (bits(5), bits(64)) = {
  let is_macc_family = tag == TagVfmaccVv | tag == TagVfnmaccVv | tag == TagVfmsacVv | tag == TagVfnmsacVv
                     | tag == TagVfmaccVf | tag == TagVfnmaccVf | tag == TagVfmsacVf | tag == TagVfnmsacVf;
  let op1 = vs1_e;
  let op2 = if is_macc_family then vs2_e else vd_e;
  let op3 = if is_macc_family then vd_e else vs2_e;
  let neg_p = tag == TagVfnmaccVv | tag == TagVfnmsacVv | tag == TagVfnmaddVv | tag == TagVfnmsubVv
            | tag == TagVfnmaccVf | tag == TagVfnmsacVf | tag == TagVfnmaddVf | tag == TagVfnmsubVf;
  let neg_a = tag == TagVfnmaccVv | tag == TagVfmsacVv | tag == TagVfnmaddVv | tag == TagVfmsubVv
            | tag == TagVfnmaccVf | tag == TagVfmsacVf | tag == TagVfnmaddVf | tag == TagVfmsubVf;
  let p1 = if neg_p then vec_fp_neg(op1, sew) else op1;
  let p3 = if neg_a then vec_fp_neg(op3, sew) else op3;
  if sew == 16 then {
    let (fl, r) = riscv_f16MulAdd(rm, p1[15..0], op2[15..0], p3[15..0]);
    (fl, zero_extend(r))
  } else if sew == 32 then {
    let (fl, r) = riscv_f32MulAdd(rm, p1[31..0], op2[31..0], p3[31..0]);
    (fl, zero_extend(r))
  } else {
    riscv_f64MulAdd(rm, p1, op2, p3)
  }
}

function vec_rsqrt7_lut(idx : int) -> int = {
  let table : vector(128, int) = [
      52, 51, 50, 48, 47, 46, 44, 43,
      42, 41, 40, 39, 38, 36, 35, 34,
      33, 32, 31, 30, 30, 29, 28, 27,
      26, 25, 24, 23, 23, 22, 21, 20,
      19, 19, 18, 17, 16, 16, 15, 14,
      14, 13, 12, 12, 11, 10, 10, 9,
      9, 8, 7, 7, 6, 6, 5, 4,
      4, 3, 3, 2, 2, 1, 1, 0,
      127, 125, 123, 121, 119, 118, 116, 114,
      113, 111, 109, 108, 106, 105, 103, 102,
      100, 99, 97, 96, 95, 93, 92, 91,
      90, 88, 87, 86, 85, 84, 83, 82,
      80, 79, 78, 77, 76, 75, 74, 73,
      72, 71, 70, 70, 69, 68, 67, 66,
      65, 64, 63, 63, 62, 61, 60, 59,
      59, 58, 57, 56, 56, 55, 54, 53];
  if idx >= 0 & idx < 128 then table[127 - idx] else 0
}

function vec_recip7_lut(idx : int) -> int = {
  let table : vector(128, int) = [
      127, 125, 123, 121, 119, 117, 116, 114,
      112, 110, 109, 107, 105, 104, 102, 100,
      99, 97, 96, 94, 93, 91, 90, 88,
      87, 85, 84, 83, 81, 80, 79, 77,
      76, 75, 74, 72, 71, 70, 69, 68,
      66, 65, 64, 63, 62, 61, 60, 59,
      58, 57, 56, 55, 54, 53, 52, 51,
      50, 49, 48, 47, 46, 45, 44, 43,
      42, 41, 40, 40, 39, 38, 37, 36,
      35, 35, 34, 33, 32, 31, 31, 30,
      29, 28, 28, 27, 26, 25, 25, 24,
      23, 23, 22, 21, 21, 20, 19, 19,
      18, 17, 17, 16, 15, 15, 14, 14,
      13, 12, 12, 11, 11, 10, 9, 9,
      8, 8, 7, 7, 6, 5, 5, 4,
      4, 3, 3, 2, 2, 1, 1, 0];
  if idx >= 0 & idx < 128 then table[127 - idx] else 0
}

function vec_clz_sig(sig : bits(64), s : int) -> int = {
  var cnt : int = 0;
  var found : bool = false;
  foreach (i from 0 to 51) {
    if i < s & not(found) then {
      let b_pos = (s - 1) - i;
      if ((sig >> b_pos) & 0x0000000000000001) != zeros() then found = true
      else cnt = cnt + 1;
    };
  };
  cnt
}

function vec_fp_rsqrt7(v : bits(64), sew : int) -> (bits(5), bits(64)) = {
  let e : int = match sew { 16 => 5, 32 => 8, _ => 11 };
  let s : int = match sew { 16 => 10, 32 => 23, _ => 52 };
  let exp_max : int = match sew { 16 => 31, 32 => 255, _ => 2047 };
  let bias : int = match sew { 16 => 15, 32 => 127, _ => 1023 };
  let sign : bits(1) = match sew { 16 => [v[15]], 32 => [v[31]], _ => [v[63]] };
  let exp_u : int = match sew { 16 => unsigned(v[14..10]), 32 => unsigned(v[30..23]), _ => unsigned(v[62..52]) };
  let sig : bits(64) = match sew { 16 => zero_extend(v[9..0]), 32 => zero_extend(v[22..0]), _ => zero_extend(v[51..0]) };
  let sig_mask : bits(64) = match sew { 16 => 0x00000000000003FF, 32 => 0x00000000007FFFFF, _ => 0x000FFFFFFFFFFFFF };
  let qnan : bits(64) = match sew { 16 => 0x0000000000007E00, 32 => 0x000000007FC00000, _ => 0x7FF8000000000000 };
  let pinf : bits(64) = match sew { 16 => 0x0000000000007C00, 32 => 0x000000007F800000, _ => 0x7FF0000000000000 };
  let ninf : bits(64) = match sew { 16 => 0x000000000000FC00, 32 => 0x00000000FF800000, _ => 0xFFF0000000000000 };
  let is_qnan_bit = ((sig >> (s - 1)) & 0x0000000000000001) != zeros();
  if exp_u == exp_max then {
    if sig != zeros() then {
      if is_qnan_bit then (zeros(), qnan) else (0b10000, qnan)
    } else if sign == 0b1 then (0b10000, qnan)
    else (zeros(), zeros())
  } else if exp_u == 0 & sig == zeros() then {
    if sign == 0b1 then (0b01000, ninf) else (0b01000, pinf)
  } else if sign == 0b1 then {
    (0b10000, qnan)
  } else {
    let sub = exp_u == 0;
    let lz = if sub then vec_clz_sig(sig, s) else 0;
    let norm_exp : int = if sub then 0 - lz else exp_u;
    let norm_sig : bits(64) = if sub then (sig << (1 + lz)) & sig_mask else sig;
    let exp_lsb : int = if (to_bits_truncate(64, norm_exp) & 0x0000000000000001) != zeros() then 1 else 0;
    let sig_top6 : int = unsigned((norm_sig >> (s - 6)) & 0x000000000000003F);
    let idx = exp_lsb * 64 + sig_top6;
    let lut_v = vec_rsqrt7_lut(idx);
    let out_sig : bits(64) = to_bits_truncate(64, lut_v) << (s - 7);
    let out_exp_i : int = tdiv_int(3 * bias - 1 - norm_exp, 2);
    let out_exp : bits(64) = to_bits_truncate(64, out_exp_i) << s;
    let res : bits(64) = out_exp | out_sig;
    (zeros(), res)
  }
}

function vec_fp_recip7(v : bits(64), rm : bits(3), sew : int) -> (bits(5), bits(64)) = {
  let one64 : bits(64) = to_bits_truncate(64, 1);
  let e : int = match sew { 16 => 5, 32 => 8, _ => 11 };
  let s : int = match sew { 16 => 10, 32 => 23, _ => 52 };
  let exp_max : int = match sew { 16 => 31, 32 => 255, _ => 2047 };
  let bias : int = match sew { 16 => 15, 32 => 127, _ => 1023 };
  let sign : bits(1) = match sew { 16 => [v[15]], 32 => [v[31]], _ => [v[63]] };
  let sign_sh : bits(64) = if sign == 0b1 then (one64 << (sew - 1)) else zeros();
  let exp_u : int = match sew { 16 => unsigned(v[14..10]), 32 => unsigned(v[30..23]), _ => unsigned(v[62..52]) };
  let sig : bits(64) = match sew { 16 => zero_extend(v[9..0]), 32 => zero_extend(v[22..0]), _ => zero_extend(v[51..0]) };
  let sig_mask : bits(64) = match sew { 16 => 0x00000000000003FF, 32 => 0x00000000007FFFFF, _ => 0x000FFFFFFFFFFFFF };
  let exp_mask : bits(64) = match sew { 16 => 0x000000000000001F, 32 => 0x00000000000000FF, _ => 0x00000000000007FF };
  let qnan : bits(64) = match sew { 16 => 0x0000000000007E00, 32 => 0x000000007FC00000, _ => 0x7FF8000000000000 };
  let pinf : bits(64) = match sew { 16 => 0x0000000000007C00, 32 => 0x000000007F800000, _ => 0x7FF0000000000000 };
  let max_fin : bits(64) = match sew { 16 => 0x0000000000007BFF, 32 => 0x000000007F7FFFFF, _ => 0x7FEFFFFFFFFFFFFF };
  let is_qnan_bit = ((sig >> (s - 1)) & 0x0000000000000001) != zeros();
  if exp_u == exp_max then {
    if sig != zeros() then {
      if is_qnan_bit then (zeros(), qnan) else (0b10000, qnan)
    } else (zeros(), sign_sh)
  } else if exp_u == 0 & sig == zeros() then {
    (0b01000, sign_sh | pinf)
  } else {
    let sub = exp_u == 0;
    let lz = if sub then vec_clz_sig(sig, s) else 0;
    if sub & lz > 1 then {
      let round_to_max = rm == 0b001 | (rm == 0b010 & sign == 0b0) | (rm == 0b011 & sign == 0b1);
      let res = sign_sh | (if round_to_max then max_fin else pinf);
      (0b00101, res)
    } else {
      let norm_exp : int = if sub then 0 - lz else exp_u;
      let norm_sig : bits(64) = if sub then (sig << (1 + lz)) & sig_mask else sig;
      let idx : int = unsigned((norm_sig >> (s - 7)) & 0x000000000000007F);
      let lut_v = vec_recip7_lut(idx);
      let mid_exp_b : bits(64) = to_bits_truncate(64, 2 * bias - 1 - norm_exp) & exp_mask;
      let mid_sig : bits(64) = to_bits_truncate(64, lut_v) << (s - 7);
      let (out_exp_b, out_sig) : (bits(64), bits(64)) =
        if mid_exp_b == zeros() then {
          (zeros(), (mid_sig >> 1) | (one64 << (s - 1)))
        } else if mid_exp_b == exp_mask then {
          (zeros(), (mid_sig >> 2) | (one64 << (s - 2)))
        } else {
          (mid_exp_b, mid_sig)
        };
      (zeros(), sign_sh | (out_exp_b << s) | out_sig)
    }
  }
}

function vec_fp_unary1_elem(tag : Tag, a : bits(64), sew : int,
                            rm : bits(3)) -> (bits(5), bits(64)) = {
  if tag == TagVfrsqrt7V then vec_fp_rsqrt7(a, sew)
  else if tag == TagVfrec7V then vec_fp_recip7(a, rm, sew)
  else if sew == 16 then {
    let ah = a[15..0];
    if tag == TagVfsqrtV then { let (fl, r) = riscv_f16Sqrt(rm, ah); (fl, zero_extend(r)) }
    else (zeros(), fp_class_h(ah))
  } else if sew == 32 then {
    let as_ = a[31..0];
    if tag == TagVfsqrtV then { let (fl, r) = riscv_f32Sqrt(rm, as_); (fl, zero_extend(r)) }
    else (zeros(), fp_class_s(as_))
  } else {
    if tag == TagVfsqrtV then riscv_f64Sqrt(rm, a)
    else (zeros(), fp_class_d(a))
  }
}

function vec_fp_cmp_elem(tag : Tag, a : bits(64), b : bits(64), sew : int) -> (bits(5), bool) = {
  let is_eq = tag == TagVmfeqVv | tag == TagVmfeqVf;
  let is_ne = tag == TagVmfneVv | tag == TagVmfneVf;
  let is_lt = tag == TagVmfltVv | tag == TagVmfltVf;
  let is_le = tag == TagVmfleVv | tag == TagVmfleVf;
  let is_gt = tag == TagVmfgtVf;
  if sew == 16 then {
    let ah = a[15..0]; let bh = b[15..0];
    if is_eq then riscv_f16Eq(ah, bh)
    else if is_ne then { let (fl, r) = riscv_f16Eq(ah, bh); (fl, not(r)) }
    else if is_lt then riscv_f16Lt(ah, bh)
    else if is_le then riscv_f16Le(ah, bh)
    else if is_gt then { let (fl, r) = riscv_f16Le(ah, bh); (fl, if fl == 0b10000 then false else not(r)) }
    else { let (fl, r) = riscv_f16Lt(ah, bh); (fl, if fl == 0b10000 then false else not(r)) }
  } else if sew == 32 then {
    let as_ = a[31..0]; let bs = b[31..0];
    if is_eq then riscv_f32Eq(as_, bs)
    else if is_ne then { let (fl, r) = riscv_f32Eq(as_, bs); (fl, not(r)) }
    else if is_lt then riscv_f32Lt(as_, bs)
    else if is_le then riscv_f32Le(as_, bs)
    else if is_gt then { let (fl, r) = riscv_f32Le(as_, bs); (fl, if fl == 0b10000 then false else not(r)) }
    else { let (fl, r) = riscv_f32Lt(as_, bs); (fl, if fl == 0b10000 then false else not(r)) }
  } else {
    if is_eq then riscv_f64Eq(a, b)
    else if is_ne then { let (fl, r) = riscv_f64Eq(a, b); (fl, not(r)) }
    else if is_lt then riscv_f64Lt(a, b)
    else if is_le then riscv_f64Le(a, b)
    else if is_gt then { let (fl, r) = riscv_f64Le(a, b); (fl, if fl == 0b10000 then false else not(r)) }
    else { let (fl, r) = riscv_f64Lt(a, b); (fl, if fl == 0b10000 then false else not(r)) }
  }
}

function vec_run_fp_base(tag : Tag, ops : VecComputeOperands, sew : int,
                         vl_int : int, vlmax : int, rm : bits(3)) -> (bits(5), bits(128)) = {
  let num_elem : int = match sew { 16 => 8, 32 => 4, _ => 2 };
  let base_g : int = unsigned(ops.uop_idx) * num_elem;
  let lim : int = if vl_int < vlmax then vl_int else vlmax;
  let is_vv = vec_is_fp_vv(tag);
  let is_u1 = vec_is_fp_unary1(tag);
  let is_fma = vec_is_fp_fma(tag);
  let fs_e = vec_fp_unbox_scalar(ops.fscalar, sew);
  var fflags_acc : bits(5) = zeros();
  if vec_is_fp_cmp(tag) then {
    var out : bits(128) = ops.old_vd;
    foreach (i from 0 to 7) {
      if i < num_elem then {
        let g = base_g + i;
        if g < lim then {
          let active = ops.vm | vec_bit128(ops.mask, g);
          if active then {
            let a = vec_get_elem128(ops.vs2, i, sew);
            let b = if is_vv then vec_get_elem128(ops.vs1, i, sew) else fs_e;
            let (fl, bit_v) = vec_fp_cmp_elem(tag, a, b, sew);
            fflags_acc = fflags_acc | fl;
            out = vec_set_bit128(out, g, bit_v);
          };
        };
      };
    };
    (fflags_acc, out)
  } else {
    var out : bits(128) = zeros();
    foreach (i from 0 to 7) {
      if i < num_elem then {
        let g = base_g + i;
        let old_e = vec_get_elem128(ops.old_vd, i, sew);
        let elem_val : bits(64) =
          if g >= lim then old_e
          else if tag == TagVfmergeVfm then {
            if vec_bit128(ops.mask, g) then fs_e else vec_get_elem128(ops.vs2, i, sew)
          } else if tag == TagVfmvVf then {
            fs_e
          } else {
            let active = ops.vm | vec_bit128(ops.mask, g);
            if not(active) then old_e
            else {
              let a = vec_get_elem128(ops.vs2, i, sew);
              let (fl, r) : (bits(5), bits(64)) =
                if is_u1 then vec_fp_unary1_elem(tag, a, sew, rm)
                else if is_fma then {
                  let b = if is_vv then vec_get_elem128(ops.vs1, i, sew) else fs_e;
                  vec_fp_fma_elem(tag, a, b, old_e, sew, rm)
                } else {
                  let b = if is_vv then vec_get_elem128(ops.vs1, i, sew) else fs_e;
                  vec_fp_bin_elem(tag, a, b, sew, rm)
                };
              fflags_acc = fflags_acc | fl;
              vec_mask_sew(r, sew)
            }
          };
        let sh = i * sew;
        out = out | (zero_extend(elem_val) << sh);
      };
    };
    (fflags_acc, out)
  }
}

function vec_is_fp_widen_vv(tag : Tag) -> bool = match tag {
  TagVfwaddVv => true, TagVfwsubVv => true, TagVfwmulVv => true,
  TagVfwmaccVv => true, TagVfwnmaccVv => true, TagVfwmsacVv => true, TagVfwnmsacVv => true,
  _ => false
}

function vec_is_fp_widen_vf(tag : Tag) -> bool = match tag {
  TagVfwaddVf => true, TagVfwsubVf => true, TagVfwmulVf => true,
  TagVfwmaccVf => true, TagVfwnmaccVf => true, TagVfwmsacVf => true, TagVfwnmsacVf => true,
  _ => false
}

function vec_is_fp_widen_wv(tag : Tag) -> bool = match tag {
  TagVfwaddWv => true, TagVfwsubWv => true, _ => false
}

function vec_is_fp_widen_wf(tag : Tag) -> bool = match tag {
  TagVfwaddWf => true, TagVfwsubWf => true, _ => false
}

function vec_is_fp_cvt_single(tag : Tag) -> bool = match tag {
  TagVfcvtXuFV => true, TagVfcvtXFV => true, TagVfcvtFXuV => true, TagVfcvtFXV => true,
  TagVfcvtRtzXuFV => true, TagVfcvtRtzXFV => true,
  _ => false
}

function vec_is_fp_cvt_widen(tag : Tag) -> bool = match tag {
  TagVfwcvtXuFV => true, TagVfwcvtXFV => true, TagVfwcvtFXuV => true, TagVfwcvtFXV => true,
  TagVfwcvtFFV => true, TagVfwcvtRtzXuFV => true, TagVfwcvtRtzXFV => true,
  _ => false
}

function vec_is_fp_cvt_narrow(tag : Tag) -> bool = match tag {
  TagVfncvtXuFV => true, TagVfncvtXFV => true, TagVfncvtFXuV => true, TagVfncvtFXV => true,
  TagVfncvtFFV => true, TagVfncvtRodFFV => true, TagVfncvtRtzXuFV => true, TagVfncvtRtzXFV => true,
  _ => false
}

function vec_is_fp_red(tag : Tag) -> bool = match tag {
  TagVfredosumVs => true, TagVfredusumVs => true, TagVfredmaxVs => true, TagVfredminVs => true,
  TagVfwredosumVs => true, TagVfwredusumVs => true,
  _ => false
}

function vec_fp_widen_val(x : bits(64), sew : int, rm : bits(3)) -> (bits(5), bits(64)) = {
  if sew == 16 then {
    let (fl, r) = riscv_f16ToF32(rm, x[15..0]);
    (fl, zero_extend(r))
  } else {
    riscv_f32ToF64(rm, x[31..0])
  }
}

function vec_fp_widen_elem(tag : Tag, a : bits(64), b : bits(64), d : bits(64),
                           sew : int, sew2 : int, rm : bits(3)) -> (bits(5), bits(64)) = {
  let is_wide_a = vec_is_fp_widen_wv(tag) | vec_is_fp_widen_wf(tag);
  let (fl_a, aw) : (bits(5), bits(64)) = if is_wide_a then (zeros(), a) else vec_fp_widen_val(a, sew, rm);
  let (fl_b, bw) : (bits(5), bits(64)) = vec_fp_widen_val(b, sew, rm);
  let is_add = tag == TagVfwaddVv | tag == TagVfwaddVf | tag == TagVfwaddWv | tag == TagVfwaddWf;
  let is_sub = tag == TagVfwsubVv | tag == TagVfwsubVf | tag == TagVfwsubWv | tag == TagVfwsubWf;
  let is_mul = tag == TagVfwmulVv | tag == TagVfwmulVf;
  let (fl_op, r) : (bits(5), bits(64)) =
    if is_add then {
      if sew2 == 32 then { let (f, v) = riscv_f32Add(rm, aw[31..0], bw[31..0]); (f, zero_extend(v)) }
      else riscv_f64Add(rm, aw, bw)
    } else if is_sub then {
      if sew2 == 32 then { let (f, v) = riscv_f32Sub(rm, aw[31..0], bw[31..0]); (f, zero_extend(v)) }
      else riscv_f64Sub(rm, aw, bw)
    } else if is_mul then {
      if sew2 == 32 then { let (f, v) = riscv_f32Mul(rm, aw[31..0], bw[31..0]); (f, zero_extend(v)) }
      else riscv_f64Mul(rm, aw, bw)
    } else {
      let neg_p = tag == TagVfwnmaccVv | tag == TagVfwnmsacVv | tag == TagVfwnmaccVf | tag == TagVfwnmsacVf;
      let neg_a = tag == TagVfwnmaccVv | tag == TagVfwmsacVv | tag == TagVfwnmaccVf | tag == TagVfwmsacVf;
      let p1 = if neg_p then vec_fp_neg(bw, sew2) else bw;
      let p3 = if neg_a then vec_fp_neg(d, sew2) else d;
      if sew2 == 32 then { let (f, v) = riscv_f32MulAdd(rm, p1[31..0], aw[31..0], p3[31..0]); (f, zero_extend(v)) }
      else riscv_f64MulAdd(rm, p1, aw, p3)
    };
  (fl_a | fl_b | fl_op, vec_mask_sew(r, sew2))
}

function vec_run_fp_widen(tag : Tag, ops : VecComputeOperands, sew : int,
                          vl_int : int, vlmax : int, rm : bits(3)) -> (bits(5), bits(128)) = {
  let sew2 = sew * 2;
  let num_elem_w : int = match sew2 { 32 => 4, _ => 2 };
  let is_wv = vec_is_fp_widen_wv(tag);
  let is_wf = vec_is_fp_widen_wf(tag);
  let is_wide_vs2 = is_wv | is_wf;
  let is_vec_vs1 = vec_is_fp_widen_vv(tag) | is_wv;
  let fs_e = vec_fp_unbox_scalar(ops.fscalar, sew);
  let k = unsigned(ops.uop_idx);
  let half_off : int = (k % 2) * num_elem_w;
  let base_g : int = k * num_elem_w;
  let lim : int = if vl_int < vlmax then vl_int else vlmax;
  var fflags_acc : bits(5) = zeros();
  var out : bits(128) = zeros();
  foreach (i from 0 to 3) {
    if i < num_elem_w then {
      let g = base_g + i;
      let old_e = vec_get_elem128(ops.old_vd, i, sew2);
      let elem_val : bits(64) =
        if g >= lim then old_e
        else if not(ops.vm | vec_bit128(ops.mask, g)) then old_e
        else {
          let a = if is_wide_vs2 then vec_get_elem128(ops.vs2, i, sew2)
                  else vec_get_elem128(ops.vs2, half_off + i, sew);
          let b = if is_vec_vs1 then vec_get_elem128(ops.vs1, half_off + i, sew)
                  else fs_e;
          let (fl, r) = vec_fp_widen_elem(tag, a, b, old_e, sew, sew2, rm);
          fflags_acc = fflags_acc | fl;
          r
        };
      let sh = i * sew2;
      out = out | (zero_extend(elem_val) << sh);
    };
  };
  (fflags_acc, out)
}

function vec_sat_i16_from_i32(fl : bits(5), x : bits(32)) -> (bits(5), bits(64)) = {
  let s = signed(x);
  if s > 32767 then (0b10000, 0x0000000000007FFF)
  else if s < -32768 then (0b10000, 0x0000000000008000)
  else (fl, zero_extend(x[15..0]))
}

function vec_sat_u16_from_u32(fl : bits(5), x : bits(32)) -> (bits(5), bits(64)) = {
  if unsigned(x) > 65535 then (0b10000, 0x000000000000FFFF)
  else (fl, zero_extend(x[15..0]))
}

function vec_sat_i8_from_i32(fl : bits(5), x : bits(32)) -> (bits(5), bits(64)) = {
  let s = signed(x);
  if s > 127 then (0b10000, 0x000000000000007F)
  else if s < -128 then (0b10000, 0x0000000000000080)
  else (fl, zero_extend(x[7..0]))
}

function vec_sat_u8_from_u32(fl : bits(5), x : bits(32)) -> (bits(5), bits(64)) = {
  if unsigned(x) > 255 then (0b10000, 0x00000000000000FF)
  else (fl, zero_extend(x[7..0]))
}

function vec_fp_cvt_single_elem(tag : Tag, a : bits(64), sew : int,
                                rm : bits(3)) -> (bits(5), bits(64)) = {
  let r_mode : bits(3) = if tag == TagVfcvtRtzXuFV | tag == TagVfcvtRtzXFV then 0b001 else rm;
  let is_xu_f = tag == TagVfcvtXuFV | tag == TagVfcvtRtzXuFV;
  let is_x_f = tag == TagVfcvtXFV | tag == TagVfcvtRtzXFV;
  let is_f_xu = tag == TagVfcvtFXuV;
  if sew == 16 then {
    if is_xu_f then { let (fl, r) = riscv_f16ToUi32(r_mode, a[15..0]); vec_sat_u16_from_u32(fl, r) }
    else if is_x_f then { let (fl, r) = riscv_f16ToI32(r_mode, a[15..0]); vec_sat_i16_from_i32(fl, r) }
    else if is_f_xu then { let (fl, r) = riscv_ui32ToF16(rm, zero_extend(a[15..0])); (fl, zero_extend(r)) }
    else { let (fl, r) = riscv_i32ToF16(rm, sign_extend(a[15..0])); (fl, zero_extend(r)) }
  } else if sew == 32 then {
    if is_xu_f then { let (fl, r) = riscv_f32ToUi32(r_mode, a[31..0]); (fl, zero_extend(r)) }
    else if is_x_f then { let (fl, r) = riscv_f32ToI32(r_mode, a[31..0]); (fl, zero_extend(r)) }
    else if is_f_xu then { let (fl, r) = riscv_ui32ToF32(rm, a[31..0]); (fl, zero_extend(r)) }
    else { let (fl, r) = riscv_i32ToF32(rm, a[31..0]); (fl, zero_extend(r)) }
  } else {
    if is_xu_f then riscv_f64ToUi64(r_mode, a)
    else if is_x_f then riscv_f64ToI64(r_mode, a)
    else if is_f_xu then riscv_ui64ToF64(rm, a)
    else riscv_i64ToF64(rm, a)
  }
}

function vec_run_fp_cvt_single(tag : Tag, ops : VecComputeOperands, sew : int,
                               vl_int : int, vlmax : int, rm : bits(3)) -> (bits(5), bits(128)) = {
  let num_elem : int = match sew { 16 => 8, 32 => 4, _ => 2 };
  let base_g : int = unsigned(ops.uop_idx) * num_elem;
  let lim : int = if vl_int < vlmax then vl_int else vlmax;
  var fflags_acc : bits(5) = zeros();
  var out : bits(128) = zeros();
  foreach (i from 0 to 7) {
    if i < num_elem then {
      let g = base_g + i;
      let old_e = vec_get_elem128(ops.old_vd, i, sew);
      let elem_val : bits(64) =
        if g >= lim then old_e
        else if not(ops.vm | vec_bit128(ops.mask, g)) then old_e
        else {
          let a = vec_get_elem128(ops.vs2, i, sew);
          let (fl, r) = vec_fp_cvt_single_elem(tag, a, sew, rm);
          fflags_acc = fflags_acc | fl;
          vec_mask_sew(r, sew)
        };
      let sh = i * sew;
      out = out | (zero_extend(elem_val) << sh);
    };
  };
  (fflags_acc, out)
}

function vec_fp_cvt_widen_elem(tag : Tag, a : bits(64), sew : int,
                               rm : bits(3)) -> (bits(5), bits(64)) = {
  let r_mode : bits(3) = if tag == TagVfwcvtRtzXuFV | tag == TagVfwcvtRtzXFV then 0b001 else rm;
  let is_xu_f = tag == TagVfwcvtXuFV | tag == TagVfwcvtRtzXuFV;
  let is_x_f = tag == TagVfwcvtXFV | tag == TagVfwcvtRtzXFV;
  let is_f_xu = tag == TagVfwcvtFXuV;
  let is_f_x = tag == TagVfwcvtFXV;
  if is_xu_f then {
    if sew == 16 then { let (fl, r) = riscv_f16ToUi32(r_mode, a[15..0]); (fl, zero_extend(r)) }
    else riscv_f32ToUi64(r_mode, a[31..0])
  } else if is_x_f then {
    if sew == 16 then { let (fl, r) = riscv_f16ToI32(r_mode, a[15..0]); (fl, zero_extend(r)) }
    else riscv_f32ToI64(r_mode, a[31..0])
  } else if is_f_xu then {
    if sew == 8 then { let (fl, r) = riscv_ui32ToF16(rm, zero_extend(a[7..0])); (fl, zero_extend(r)) }
    else if sew == 16 then { let (fl, r) = riscv_ui32ToF32(rm, zero_extend(a[15..0])); (fl, zero_extend(r)) }
    else riscv_ui32ToF64(rm, a[31..0])
  } else if is_f_x then {
    if sew == 8 then { let (fl, r) = riscv_i32ToF16(rm, sign_extend(a[7..0])); (fl, zero_extend(r)) }
    else if sew == 16 then { let (fl, r) = riscv_i32ToF32(rm, sign_extend(a[15..0])); (fl, zero_extend(r)) }
    else riscv_i32ToF64(rm, a[31..0])
  } else {
    if sew == 16 then { let (fl, r) = riscv_f16ToF32(rm, a[15..0]); (fl, zero_extend(r)) }
    else riscv_f32ToF64(rm, a[31..0])
  }
}

function vec_run_fp_cvt_widen(tag : Tag, ops : VecComputeOperands, sew : int,
                              vl_int : int, vlmax : int, rm : bits(3)) -> (bits(5), bits(128)) = {
  let sew2 = sew * 2;
  let num_elem_w : int = match sew2 { 16 => 8, 32 => 4, _ => 2 };
  let k = unsigned(ops.uop_idx);
  let half_off : int = (k % 2) * num_elem_w;
  let base_g : int = k * num_elem_w;
  let lim : int = if vl_int < vlmax then vl_int else vlmax;
  var fflags_acc : bits(5) = zeros();
  var out : bits(128) = zeros();
  foreach (i from 0 to 7) {
    if i < num_elem_w then {
      let g = base_g + i;
      let old_e = vec_get_elem128(ops.old_vd, i, sew2);
      let elem_val : bits(64) =
        if g >= lim then old_e
        else if not(ops.vm | vec_bit128(ops.mask, g)) then old_e
        else {
          let a = vec_get_elem128(ops.vs2, half_off + i, sew);
          let (fl, r) = vec_fp_cvt_widen_elem(tag, a, sew, rm);
          fflags_acc = fflags_acc | fl;
          vec_mask_sew(r, sew2)
        };
      let sh = i * sew2;
      out = out | (zero_extend(elem_val) << sh);
    };
  };
  (fflags_acc, out)
}

function vec_fp_cvt_narrow_elem(tag : Tag, a : bits(64), sew : int,
                                rm : bits(3)) -> (bits(5), bits(64)) = {
  let r_mode : bits(3) = if tag == TagVfncvtRtzXuFV | tag == TagVfncvtRtzXFV then 0b001 else rm;
  let is_xu_f = tag == TagVfncvtXuFV | tag == TagVfncvtRtzXuFV;
  let is_x_f = tag == TagVfncvtXFV | tag == TagVfncvtRtzXFV;
  let is_f_xu = tag == TagVfncvtFXuV;
  let is_f_x = tag == TagVfncvtFXV;
  let is_rod = tag == TagVfncvtRodFFV;
  if is_xu_f then {
    if sew == 8 then { let (fl, r) = riscv_f16ToUi32(r_mode, a[15..0]); vec_sat_u8_from_u32(fl, r) }
    else if sew == 16 then { let (fl, r) = riscv_f32ToUi32(r_mode, a[31..0]); vec_sat_u16_from_u32(fl, r) }
    else { let (fl, r) = riscv_f64ToUi32(r_mode, a); (fl, zero_extend(r)) }
  } else if is_x_f then {
    if sew == 8 then { let (fl, r) = riscv_f16ToI32(r_mode, a[15..0]); vec_sat_i8_from_i32(fl, r) }
    else if sew == 16 then { let (fl, r) = riscv_f32ToI32(r_mode, a[31..0]); vec_sat_i16_from_i32(fl, r) }
    else { let (fl, r) = riscv_f64ToI32(r_mode, a); (fl, zero_extend(r)) }
  } else if is_f_xu then {
    if sew == 16 then { let (fl, r) = riscv_ui32ToF16(rm, a[31..0]); (fl, zero_extend(r)) }
    else { let (fl, r) = riscv_ui64ToF32(rm, a); (fl, zero_extend(r)) }
  } else if is_f_x then {
    if sew == 16 then { let (fl, r) = riscv_i32ToF16(rm, a[31..0]); (fl, zero_extend(r)) }
    else { let (fl, r) = riscv_i64ToF32(rm, a); (fl, zero_extend(r)) }
  } else {
    let ff_rm : bits(3) = if is_rod then 0b110 else rm;
    if sew == 16 then { let (fl, r) = riscv_f32ToF16(ff_rm, a[31..0]); (fl, zero_extend(r)) }
    else { let (fl, r) = riscv_f64ToF32(ff_rm, a); (fl, zero_extend(r)) }
  }
}

function vec_run_fp_cvt_narrow(tag : Tag, ops : VecComputeOperands, sew : int,
                               vl_int : int, vlmax : int, rm : bits(3)) -> (bits(5), bits(128)) = {
  let sew2 = sew * 2;
  let num_elem_w : int = match sew2 { 16 => 8, 32 => 4, _ => 2 };
  let k = unsigned(ops.uop_idx);
  let half_off : int = (k % 2) * num_elem_w;
  let base_g : int = k * num_elem_w;
  let lim : int = if vl_int < vlmax then vl_int else vlmax;
  let elem_mask : bits(128) = match sew {
    8  => zero_extend(0xFF : bits(8)),
    16 => zero_extend(0xFFFF : bits(16)),
    _  => zero_extend(0xFFFFFFFF : bits(32))
  };
  var fflags_acc : bits(5) = zeros();
  var out : bits(128) = ops.old_vd;
  foreach (i from 0 to 7) {
    if i < num_elem_w then {
      let g = base_g + i;
      if g < lim & (ops.vm | vec_bit128(ops.mask, g)) then {
        let dst_i = half_off + i;
        let a = vec_get_elem128(ops.vs2, i, sew2);
        let (fl, nv) = vec_fp_cvt_narrow_elem(tag, a, sew, rm);
        fflags_acc = fflags_acc | fl;
        let sh = dst_i * sew;
        out = (out & ~(elem_mask << sh)) | (zero_extend(vec_mask_sew(nv, sew)) << sh);
      };
    };
  };
  (fflags_acc, out)
}

function vec_run_fp_red(tag : Tag, ops : VecComputeOperands, sew : int,
                        vl_int : int, vlmax : int, rm : bits(3)) -> (bits(5), bits(128)) = {
  if vl_int == 0 then return (zeros(), ops.old_vd);
  let is_wide = tag == TagVfwredosumVs | tag == TagVfwredusumVs;
  let acc_sew : int = if is_wide then sew * 2 else sew;
  let num_elem : int = match sew { 16 => 8, 32 => 4, _ => 2 };
  let base_g : int = unsigned(ops.uop_idx) * num_elem;
  let lim : int = if vl_int < vlmax then vl_int else vlmax;
  var fflags_acc : bits(5) = zeros();
  var acc : bits(64) = if ops.uop_idx == zeros()
                       then vec_get_elem128(ops.vs1, 0, acc_sew)
                       else vec_get_elem128(ops.old_vd, 0, acc_sew);
  foreach (i from 0 to 7) {
    if i < num_elem then {
      let g = base_g + i;
      if g < lim & (ops.vm | vec_bit128(ops.mask, g)) then {
        let e = vec_get_elem128(ops.vs2, i, sew);
        let (fl, next_acc) : (bits(5), bits(64)) =
          if is_wide then {
            let (fl_w, ew) = vec_fp_widen_val(e, sew, rm);
            let (fl_a, r) : (bits(5), bits(64)) =
              if acc_sew == 32 then { let (f, v) = riscv_f32Add(rm, acc[31..0], ew[31..0]); (f, zero_extend(v)) }
              else riscv_f64Add(rm, acc, ew);
            (fl_w | fl_a, r)
          } else if tag == TagVfredminVs then {
            if sew == 16 then { let (f, v) = fp_min_h(acc[15..0], e[15..0], false); (f, zero_extend(v)) }
            else if sew == 32 then { let (f, v) = fp_min_s(acc[31..0], e[31..0], false); (f, zero_extend(v)) }
            else fp_min_d(acc, e, false)
          } else if tag == TagVfredmaxVs then {
            if sew == 16 then { let (f, v) = fp_max_h(acc[15..0], e[15..0], false); (f, zero_extend(v)) }
            else if sew == 32 then { let (f, v) = fp_max_s(acc[31..0], e[31..0], false); (f, zero_extend(v)) }
            else fp_max_d(acc, e, false)
          } else {
            if sew == 16 then { let (f, v) = riscv_f16Add(rm, acc[15..0], e[15..0]); (f, zero_extend(v)) }
            else if sew == 32 then { let (f, v) = riscv_f32Add(rm, acc[31..0], e[31..0]); (f, zero_extend(v)) }
            else riscv_f64Add(rm, acc, e)
          };
        fflags_acc = fflags_acc | fl;
        acc = vec_mask_sew(next_acc, acc_sew);
      };
    };
  };
  let elem_mask : bits(128) = match acc_sew {
    16 => zero_extend(0xFFFF : bits(16)),
    32 => zero_extend(0xFFFFFFFF : bits(32)),
    _  => zero_extend(0xFFFFFFFFFFFFFFFF : bits(64))
  };
  (fflags_acc, (ops.old_vd & ~(elem_mask)) | zero_extend(acc))
}

$[nova {"category" = "VEC_COMPUTE", "classes" = 303}]
function compute_vec_compute(tag : Tag, ops : VecComputeOperands,
                             ctx : SysState) -> VecComputeOutcome = {
  match vs_fault(ctx) {
    Some(f) => return ErrVecCompute(f),
    None() => ()
  };
  let vill = ctx.vtype[vill] == 0b1;
  let sew_pow = vec_sew_pow_of(ctx.vtype[vsew]);
  let lmul_pow = vec_lmul_pow_of(ctx.vtype[vlmul]);
  if vill | sew_pow == 0 | lmul_pow == -99 | sew_pow > lmul_pow + 6 | ctx.vstart != zeros()
  then return ErrVecCompute(IllegalInst());
  let sew : int = match sew_pow { 3 => 8, 4 => 16, 5 => 32, _ => 64 };
  let regs : int = match lmul_pow { 1 => 2, 2 => 4, 3 => 8, _ => 1 };
  let vlmax = vec_pow2_vlmax(lmul_pow + 7 - sew_pow);
  let vl_int = unsigned(ctx.vl);
  let delta = dirty_vs_state(ctx);
  if tag == TagVmvSx then {
    let out : bits(128) = if vl_int == 0 then ops.old_vd else match sew {
      8 => (ops.old_vd & ~(zero_extend(0xFF : bits(8)))) | zero_extend(ops.scalar[7..0]),
      16 => (ops.old_vd & ~(zero_extend(0xFFFF : bits(16)))) | zero_extend(ops.scalar[15..0]),
      32 => (ops.old_vd & ~(zero_extend(0xFFFFFFFF : bits(32)))) | zero_extend(ops.scalar[31..0]),
      _ => (ops.old_vd & ~(zero_extend(0xFFFFFFFFFFFFFFFF : bits(64)))) | zero_extend(ops.scalar)
    };
    OkVecCompute(struct { result = out, flags = zeros(), delta = delta })
  } else if tag == TagVmvNrV then {
    let vd_b = ops.word[11..7];
    let vs2_b = ops.word[24..20];
    let nreg : int = unsigned(ops.word[17..15]) + 1;
    if not(vec_reg_aligned(vd_b, nreg)) | not(vec_reg_aligned(vs2_b, nreg))
    then return ErrVecCompute(IllegalInst());
    OkVecCompute(struct { result = ops.vs2, flags = zeros(), delta = delta })
  } else if vec_is_int_vv(tag) | vec_is_int_vx(tag) | vec_is_int_vi(tag) then {
    let vd_b = ops.word[11..7];
    let vs1_b = ops.word[19..15];
    let vs2_b = ops.word[24..20];
    let vd_i = unsigned(vd_b);
    let vs1_i = unsigned(vs1_b);
    let vs2_i = unsigned(vs2_b);
    let is_vv = vec_is_int_vv(tag);
    let is_mask_dst = vec_is_int_cmp(tag) | vec_is_int_carry_out(tag);
    let is_merge = vec_is_int_merge(tag);
    let is_adc_sbc = vec_is_int_adc_sbc(tag);
    let has_vs2 = (tag != TagVmvVv) & (tag != TagVmvVx) & (tag != TagVmvVi);
    let has_vs1 = is_vv;
    let align_bad =
      (not(is_mask_dst) & not(vec_reg_aligned(vd_b, regs)))
      | (has_vs2 & not(vec_reg_aligned(vs2_b, regs)))
      | (has_vs1 & not(vec_reg_aligned(vs1_b, regs)));
    let mask_overlap_bad = not(is_mask_dst) & (not(ops.vm) | is_merge | is_adc_sbc) & (vd_i == 0);
    let cmp_overlap_bad = is_mask_dst & (
      (has_vs2 & not(vec_cmp_overlap_ok(vs2_i, vd_i, regs)))
      | (has_vs1 & not(vec_cmp_overlap_ok(vs1_i, vd_i, regs)))
    );
    if align_bad | mask_overlap_bad | cmp_overlap_bad
    then return ErrVecCompute(IllegalInst());
    let (out, sat) = vec_run_int_alu(tag, ops, sew, vl_int, vlmax, ctx.vcsr[vxrm]);
    let delta2 : SysState = if sat then { delta with vcsr = Mk_Vcsr(delta.vcsr.bits | 0b001) } else delta;
    OkVecCompute(struct { result = out, flags = zeros(), delta = delta2 })
  } else if vec_is_widen_vv(tag) | vec_is_widen_vx(tag) | vec_is_widen_wv(tag) | vec_is_widen_wx(tag) then {
    if sew >= 64 | lmul_pow >= 3 then return ErrVecCompute(IllegalInst());
    let vd_b = ops.word[11..7];
    let vs1_b = ops.word[19..15];
    let vs2_b = ops.word[24..20];
    let vd_i = unsigned(vd_b);
    let regs2 : int = match lmul_pow + 1 { 1 => 2, 2 => 4, 3 => 8, _ => 1 };
    let is_wide_vs2 = vec_is_widen_wv(tag) | vec_is_widen_wx(tag);
    let has_vs1 = vec_is_widen_vv(tag) | vec_is_widen_wv(tag);
    let vs2_regs : int = if is_wide_vs2 then regs2 else regs;
    if not(vec_reg_aligned(vd_b, regs2))
       | not(vec_reg_aligned(vs2_b, vs2_regs))
       | (has_vs1 & not(vec_reg_aligned(vs1_b, regs)))
       | (not(ops.vm) & (vd_i == 0))
    then return ErrVecCompute(IllegalInst());
    let out = vec_run_widen(tag, ops, sew, vl_int, vlmax);
    OkVecCompute(struct { result = out, flags = zeros(), delta = delta })
  } else if vec_is_narrow_wv(tag) | vec_is_narrow_wx(tag) | vec_is_narrow_wi(tag) then {
    if sew >= 64 | lmul_pow >= 3 then return ErrVecCompute(IllegalInst());
    let vd_b = ops.word[11..7];
    let vs1_b = ops.word[19..15];
    let vs2_b = ops.word[24..20];
    let vd_i = unsigned(vd_b);
    let regs2 : int = match lmul_pow + 1 { 1 => 2, 2 => 4, 3 => 8, _ => 1 };
    let has_vs1 = vec_is_narrow_wv(tag);
    if not(vec_reg_aligned(vd_b, regs))
       | not(vec_reg_aligned(vs2_b, regs2))
       | (has_vs1 & not(vec_reg_aligned(vs1_b, regs)))
       | (not(ops.vm) & (vd_i == 0))
    then return ErrVecCompute(IllegalInst());
    let (out, sat) = vec_run_narrow(tag, ops, sew, vl_int, vlmax, ctx.vcsr[vxrm]);
    let delta2 : SysState = if sat then { delta with vcsr = Mk_Vcsr(delta.vcsr.bits | 0b001) } else delta;
    OkVecCompute(struct { result = out, flags = zeros(), delta = delta2 })
  } else if vec_is_int_ext(tag) then {
    let frac_pow : int = match tag {
      TagVzextVf2 => 1, TagVsextVf2 => 1,
      TagVzextVf4 => 2, TagVsextVf4 => 2,
      _ => 3
    };
    let is_signed = tag == TagVsextVf2 | tag == TagVsextVf4 | tag == TagVsextVf8;
    let sew_src_ok = (frac_pow == 1 & sew >= 16)
                   | (frac_pow == 2 & sew >= 32)
                   | (frac_pow == 3 & sew >= 64);
    let lmul_src_pow = lmul_pow - frac_pow;
    if not(sew_src_ok) | lmul_src_pow < -3 then return ErrVecCompute(IllegalInst());
    let vd_b = ops.word[11..7];
    let vs2_b = ops.word[24..20];
    let vd_i = unsigned(vd_b);
    let src_regs : int = match lmul_src_pow { 1 => 2, 2 => 4, 3 => 8, _ => 1 };
    if not(vec_reg_aligned(vd_b, regs))
       | not(vec_reg_aligned(vs2_b, src_regs))
       | (not(ops.vm) & (vd_i == 0))
    then return ErrVecCompute(IllegalInst());
    let out = vec_run_ext(tag, ops, sew, frac_pow, is_signed, vl_int, vlmax);
    OkVecCompute(struct { result = out, flags = zeros(), delta = delta })
  } else if vec_is_mask_logical(tag) then {
    let out = vec_run_mask_logical(tag, ops, vl_int);
    OkVecCompute(struct { result = out, flags = zeros(), delta = delta })
  } else if vec_is_mask_setbit(tag) then {
    let vd_b = ops.word[11..7];
    let vs2_b = ops.word[24..20];
    if (vd_b == vs2_b) | (not(ops.vm) & (unsigned(vd_b) == 0))
    then return ErrVecCompute(IllegalInst());
    let out = vec_run_mask_setbit(tag, ops, vl_int);
    OkVecCompute(struct { result = out, flags = zeros(), delta = delta })
  } else if tag == TagViotaM | tag == TagVidV then {
    let vd_b = ops.word[11..7];
    let vs2_b = ops.word[24..20];
    let vd_i = unsigned(vd_b);
    let vs2_i = unsigned(vs2_b);
    let overlap_bad = (tag == TagViotaM) & (vs2_i >= vd_i) & (vs2_i < vd_i + regs);
    if not(vec_reg_aligned(vd_b, regs)) | (not(ops.vm) & (vd_i == 0)) | overlap_bad
    then return ErrVecCompute(IllegalInst());
    let out = vec_run_viota_vid(tag, ops, sew, vl_int, vlmax);
    OkVecCompute(struct { result = out, flags = zeros(), delta = delta })
  } else if vec_is_int_red(tag) then {
    let is_wide = tag == TagVwredsumuVs | tag == TagVwredsumVs;
    let vs2_b = ops.word[24..20];
    if (is_wide & sew >= 64) | not(vec_reg_aligned(vs2_b, regs))
    then return ErrVecCompute(IllegalInst());
    let out = vec_run_int_red(tag, ops, sew, vl_int, vlmax);
    OkVecCompute(struct { result = out, flags = zeros(), delta = delta })
  } else if vec_is_slide_perm(tag) then {
    let vd_b = ops.word[11..7];
    let vs1_b = ops.word[19..15];
    let vs2_b = ops.word[24..20];
    let vd_i = unsigned(vd_b);
    let vs1_i = unsigned(vs1_b);
    let vs2_i = unsigned(vs2_b);
    let is_gvv = tag == TagVrgatherVv;
    let is_gei16 = tag == TagVrgatherei16Vv;
    let emul_vs1_pow : int = lmul_pow + 4 - sew_pow;
    let gei16_emul_bad : bool = is_gei16 & (emul_vs1_pow < -3 | emul_vs1_pow > 3);
    let vs1_regs : int = if is_gei16 then (match emul_vs1_pow { 1 => 2, 2 => 4, 3 => 8, _ => 1 })
                         else if is_gvv then regs else 1;
    let align_bad = not(vec_reg_aligned(vd_b, regs))
                  | not(vec_reg_aligned(vs2_b, regs))
                  | ((is_gvv | is_gei16) & not(vec_reg_aligned(vs1_b, vs1_regs)));
    let no_overlap = tag == TagVslideupVx | tag == TagVslideupVi | tag == TagVslide1upVx
                   | is_gvv | is_gei16
                   | tag == TagVrgatherVx | tag == TagVrgatherVi
                   | tag == TagVcompressVm;
    let compress_overlap = (tag == TagVcompressVm) & (vs1_i >= vd_i & vs1_i < vd_i + regs);
    let gather_vv_overlap = (is_gvv | is_gei16) & (vd_i < vs1_i + vs1_regs & vs1_i < vd_i + regs);
    if gei16_emul_bad | align_bad | (no_overlap & (vd_i == vs2_i)) | compress_overlap | gather_vv_overlap
       | (tag != TagVcompressVm & not(ops.vm) & (vd_i == 0))
    then return ErrVecCompute(IllegalInst());
    let out = vec_run_slide_perm(tag, ops, sew, vl_int, vlmax, regs, lmul_pow);
    OkVecCompute(struct { result = out, flags = zeros(), delta = delta })
  } else if tag == TagVfmvSf then {
    let sew_ok = (sew == 16 & ctx.enables.cur.zvfh)
               | (sew == 32 & ctx.enables.cur.zve32f)
               | (sew == 64 & ctx.enables.cur.zve64d);
    if not(sew_ok) | ctx.mstatus[FS] == 0b00 then return ErrVecCompute(IllegalInst());
    let fs_e = vec_fp_unbox_scalar(ops.fscalar, sew);
    let out : bits(128) = if vl_int == 0 then ops.old_vd else match sew {
      16 => (ops.old_vd & ~(zero_extend(0xFFFF : bits(16)))) | zero_extend(fs_e[15..0]),
      32 => (ops.old_vd & ~(zero_extend(0xFFFFFFFF : bits(32)))) | zero_extend(fs_e[31..0]),
      _  => (ops.old_vd & ~(zero_extend(0xFFFFFFFFFFFFFFFF : bits(64)))) | zero_extend(fs_e)
    };
    OkVecCompute(struct { result = out, flags = zeros(), delta = delta })
  } else if tag == TagVfslide1upVf | tag == TagVfslide1downVf then {
    let sew_ok = (sew == 16 & ctx.enables.cur.zvfh)
               | (sew == 32 & ctx.enables.cur.zve32f)
               | (sew == 64 & ctx.enables.cur.zve64d);
    let vd_b = ops.word[11..7];
    let vs2_b = ops.word[24..20];
    if not(sew_ok) | ctx.mstatus[FS] == 0b00
       | not(vec_reg_aligned(vd_b, regs)) | not(vec_reg_aligned(vs2_b, regs))
       | ((tag == TagVfslide1upVf) & (vd_b == vs2_b))
       | (not(ops.vm) & (unsigned(vd_b) == 0))
    then return ErrVecCompute(IllegalInst());
    let fs_e = vec_fp_unbox_scalar(ops.fscalar, sew);
    let num_elem : int = match sew { 16 => 8, 32 => 4, _ => 2 };
    let elem_mask : bits(128) = match sew {
      16 => zero_extend(0xFFFF : bits(16)),
      32 => zero_extend(0xFFFFFFFF : bits(32)),
      _  => zero_extend(0xFFFFFFFFFFFFFFFF : bits(64))
    };
    let lim : int = if vl_int < vlmax then vl_int else vlmax;
    let d : int = match regs {
      2 => unsigned(ops.uop_idx[7..1]),
      4 => unsigned(ops.uop_idx[7..2]),
      8 => unsigned(ops.uop_idx[7..3]),
      _ => 0
    };
    let s : int = match regs {
      2 => unsigned(ops.uop_idx[0..0]),
      4 => unsigned(ops.uop_idx[1..0]),
      8 => unsigned(ops.uop_idx[2..0]),
      _ => 0
    };
    let base_d : int = d * num_elem;
    let base_s : int = s * num_elem;
    var out : bits(128) = ops.old_vd;
    foreach (i from 0 to 7) {
      if i < num_elem then {
        let g = base_d + i;
        if g < lim & (ops.vm | vec_bit128(ops.mask, g)) then {
          let sh = i * sew;
          if tag == TagVfslide1upVf then {
            if g == 0 then {
              if s == 0 then {
                out = (out & ~(elem_mask << sh)) | (zero_extend(fs_e) << sh);
              };
            } else {
              let src_g = g - 1;
              if src_g >= base_s & src_g < base_s + num_elem then {
                let e = vec_get_elem128(ops.vs2, src_g - base_s, sew);
                out = (out & ~(elem_mask << sh)) | (zero_extend(e) << sh);
              };
            };
          } else {
            if g + 1 < lim then {
              let src_g = g + 1;
              if src_g >= base_s & src_g < base_s + num_elem then {
                let e = vec_get_elem128(ops.vs2, src_g - base_s, sew);
                out = (out & ~(elem_mask << sh)) | (zero_extend(e) << sh);
              };
            } else if s == regs - 1 then {
              out = (out & ~(elem_mask << sh)) | (zero_extend(fs_e) << sh);
            };
          };
        };
      };
    };
    OkVecCompute(struct { result = out, flags = zeros(), delta = delta })
  } else if vec_is_fp_vv(tag) | vec_is_fp_vf(tag) | vec_is_fp_unary1(tag) then {
    let sew_ok = (sew == 16 & ctx.enables.cur.zvfh)
               | (sew == 32 & ctx.enables.cur.zve32f)
               | (sew == 64 & ctx.enables.cur.zve64d);
    let rm : bits(3) = ctx.fcsr[FRM];
    let rm_bad = unsigned(rm) > 4;
    if not(sew_ok) | ctx.mstatus[FS] == 0b00 | rm_bad
    then return ErrVecCompute(IllegalInst());
    let vd_b = ops.word[11..7];
    let vs1_b = ops.word[19..15];
    let vs2_b = ops.word[24..20];
    let vd_i = unsigned(vd_b);
    let vs1_i = unsigned(vs1_b);
    let vs2_i = unsigned(vs2_b);
    let is_vv = vec_is_fp_vv(tag);
    let is_cmp = vec_is_fp_cmp(tag);
    let has_vs2 = tag != TagVfmvVf;
    let align_bad = (not(is_cmp) & not(vec_reg_aligned(vd_b, regs)))
                  | (has_vs2 & not(vec_reg_aligned(vs2_b, regs)))
                  | (is_vv & not(vec_reg_aligned(vs1_b, regs)));
    let mask_overlap_bad = not(is_cmp) & (not(ops.vm) | tag == TagVfmergeVfm) & (vd_i == 0);
    let cmp_overlap_bad = is_cmp & (
      (has_vs2 & not(vec_cmp_overlap_ok(vs2_i, vd_i, regs)))
      | (is_vv & not(vec_cmp_overlap_ok(vs1_i, vd_i, regs)))
    );
    if align_bad | mask_overlap_bad | cmp_overlap_bad
    then return ErrVecCompute(IllegalInst());
    let (fl, out) = vec_run_fp_base(tag, ops, sew, vl_int, vlmax, rm);
    OkVecCompute(struct { result = out, flags = zero_extend(fl), delta = delta })
  } else if vec_is_fp_widen_vv(tag) | vec_is_fp_widen_vf(tag) | vec_is_fp_widen_wv(tag) | vec_is_fp_widen_wf(tag) then {
    let sew_ok = (sew == 16 & ctx.enables.cur.zvfh) | (sew == 32 & ctx.enables.cur.zve64d);
    let rm : bits(3) = ctx.fcsr[FRM];
    if not(sew_ok) | lmul_pow >= 3 | ctx.mstatus[FS] == 0b00 | unsigned(rm) > 4
    then return ErrVecCompute(IllegalInst());
    let vd_b = ops.word[11..7];
    let vs1_b = ops.word[19..15];
    let vs2_b = ops.word[24..20];
    let regs2 : int = match lmul_pow + 1 { 1 => 2, 2 => 4, 3 => 8, _ => 1 };
    let is_wide_vs2 = vec_is_fp_widen_wv(tag) | vec_is_fp_widen_wf(tag);
    let has_vs1 = vec_is_fp_widen_vv(tag) | vec_is_fp_widen_wv(tag);
    let vs2_regs : int = if is_wide_vs2 then regs2 else regs;
    if not(vec_reg_aligned(vd_b, regs2))
       | not(vec_reg_aligned(vs2_b, vs2_regs))
       | (has_vs1 & not(vec_reg_aligned(vs1_b, regs)))
       | (not(ops.vm) & (unsigned(vd_b) == 0))
    then return ErrVecCompute(IllegalInst());
    let (fl, out) = vec_run_fp_widen(tag, ops, sew, vl_int, vlmax, rm);
    OkVecCompute(struct { result = out, flags = zero_extend(fl), delta = delta })
  } else if vec_is_fp_cvt_single(tag) then {
    let sew_ok = (sew == 16 & ctx.enables.cur.zvfh)
               | (sew == 32 & ctx.enables.cur.zve32f)
               | (sew == 64 & ctx.enables.cur.zve64d);
    let rm : bits(3) = ctx.fcsr[FRM];
    if not(sew_ok) | ctx.mstatus[FS] == 0b00 | unsigned(rm) > 4
    then return ErrVecCompute(IllegalInst());
    let vd_b = ops.word[11..7];
    let vs2_b = ops.word[24..20];
    if not(vec_reg_aligned(vd_b, regs)) | not(vec_reg_aligned(vs2_b, regs)) | (not(ops.vm) & (unsigned(vd_b) == 0))
    then return ErrVecCompute(IllegalInst());
    let (fl, out) = vec_run_fp_cvt_single(tag, ops, sew, vl_int, vlmax, rm);
    OkVecCompute(struct { result = out, flags = zero_extend(fl), delta = delta })
  } else if vec_is_fp_cvt_widen(tag) then {
    let is_f_int = tag == TagVfwcvtFXuV | tag == TagVfwcvtFXV;
    let sew_ok : bool = if is_f_int then {
      (sew == 8 & ctx.enables.cur.zvfh) | (sew == 16 & ctx.enables.cur.zve32f) | (sew == 32 & ctx.enables.cur.zve64d)
    } else {
      (sew == 16 & ctx.enables.cur.zvfh) | (sew == 32 & ctx.enables.cur.zve64d)
    };
    let rm : bits(3) = ctx.fcsr[FRM];
    if not(sew_ok) | lmul_pow >= 3 | ctx.mstatus[FS] == 0b00 | unsigned(rm) > 4
    then return ErrVecCompute(IllegalInst());
    let vd_b = ops.word[11..7];
    let vs2_b = ops.word[24..20];
    let regs2 : int = match lmul_pow + 1 { 1 => 2, 2 => 4, 3 => 8, _ => 1 };
    if not(vec_reg_aligned(vd_b, regs2)) | not(vec_reg_aligned(vs2_b, regs)) | (not(ops.vm) & (unsigned(vd_b) == 0))
    then return ErrVecCompute(IllegalInst());
    let (fl, out) = vec_run_fp_cvt_widen(tag, ops, sew, vl_int, vlmax, rm);
    OkVecCompute(struct { result = out, flags = zero_extend(fl), delta = delta })
  } else if vec_is_fp_cvt_narrow(tag) then {
    let is_int_f = tag == TagVfncvtXuFV | tag == TagVfncvtXFV | tag == TagVfncvtRtzXuFV | tag == TagVfncvtRtzXFV;
    let sew_ok : bool = if is_int_f then {
      (sew == 8 & ctx.enables.cur.zvfh) | (sew == 16 & ctx.enables.cur.zve32f) | (sew == 32 & ctx.enables.cur.zve64d)
    } else {
      (sew == 16 & ctx.enables.cur.zvfh) | (sew == 32 & ctx.enables.cur.zve64d)
    };
    let rm : bits(3) = ctx.fcsr[FRM];
    if not(sew_ok) | lmul_pow >= 3 | ctx.mstatus[FS] == 0b00 | unsigned(rm) > 4
    then return ErrVecCompute(IllegalInst());
    let vd_b = ops.word[11..7];
    let vs2_b = ops.word[24..20];
    let regs2 : int = match lmul_pow + 1 { 1 => 2, 2 => 4, 3 => 8, _ => 1 };
    if not(vec_reg_aligned(vd_b, regs)) | not(vec_reg_aligned(vs2_b, regs2)) | (not(ops.vm) & (unsigned(vd_b) == 0))
    then return ErrVecCompute(IllegalInst());
    let (fl, out) = vec_run_fp_cvt_narrow(tag, ops, sew, vl_int, vlmax, rm);
    OkVecCompute(struct { result = out, flags = zero_extend(fl), delta = delta })
  } else if vec_is_fp_red(tag) then {
    let is_wide = tag == TagVfwredosumVs | tag == TagVfwredusumVs;
    let sew_ok : bool = if is_wide then {
      (sew == 16 & ctx.enables.cur.zvfh) | (sew == 32 & ctx.enables.cur.zve64d)
    } else {
      (sew == 16 & ctx.enables.cur.zvfh) | (sew == 32 & ctx.enables.cur.zve32f) | (sew == 64 & ctx.enables.cur.zve64d)
    };
    let rm : bits(3) = ctx.fcsr[FRM];
    let vs2_b = ops.word[24..20];
    if not(sew_ok) | ctx.mstatus[FS] == 0b00 | unsigned(rm) > 4 | not(vec_reg_aligned(vs2_b, regs))
    then return ErrVecCompute(IllegalInst());
    let (fl, out) = vec_run_fp_red(tag, ops, sew, vl_int, vlmax, rm);
    OkVecCompute(struct { result = out, flags = zero_extend(fl), delta = delta })
  } else {
    internal_error(__FILE__, __LINE__, "vector not implemented: VEC_COMPUTE")
  }
}

$[nova {"category" = "VEC_COMPUTE_GROUP", "classes" = 13}]
function compute_vec_group(tag : Tag, ops : VecComputeGroupOperands,
                           ctx : SysState) -> VecComputeOutcome =
  internal_error(__FILE__, __LINE__,
                 "vector not implemented: VEC_COMPUTE_GROUP")

$[nova {"category" = "VEC_EXTRACT", "classes" = 4}]
function compute_vec_extract(tag : Tag, ops : VecExtractOperands,
                             ctx : SysState) -> VecExtractOutcome = {
  match vs_fault(ctx) {
    Some(f) => return ErrVecExtract(f),
    None() => ()
  };
  let vill = ctx.vtype[vill] == 0b1;
  let sew_pow = vec_sew_pow_of(ctx.vtype[vsew]);
  if vill | sew_pow == 0 | ctx.vstart != zeros()
  then return ErrVecExtract(IllegalInst());
  let delta = dirty_vs_state(ctx);
  match tag {
    TagVmvXs => {
      let r : bits(64) = match sew_pow {
        3 => sign_extend(ops.vs2[7..0]),
        4 => sign_extend(ops.vs2[15..0]),
        5 => sign_extend(ops.vs2[31..0]),
        _ => ops.vs2[63..0]
      };
      OkVecExtract(struct { result_0 = r, flags = zeros(), delta = delta })
    },
    TagVcpopM => {
      let vl_int = unsigned(ctx.vl);
      let lim : int = if vl_int < 128 then vl_int else 128;
      var cnt : int = 0;
      foreach (i from 0 to 127) {
        if i < lim & (ops.vm | vec_bit128(ops.mask, i)) & vec_bit128(ops.vs2, i)
        then cnt = cnt + 1;
      };
      OkVecExtract(struct { result_0 = to_bits_truncate(64, cnt), flags = zeros(), delta = delta })
    },
    TagVfirstM => {
      let vl_int = unsigned(ctx.vl);
      let lim : int = if vl_int < 128 then vl_int else 128;
      var res : bits(64) = 0xFFFFFFFFFFFFFFFF;
      var found : bool = false;
      foreach (i from 0 to 127) {
        if not(found) & i < lim & (ops.vm | vec_bit128(ops.mask, i)) & vec_bit128(ops.vs2, i) then {
          res = to_bits_truncate(64, i);
          found = true;
        };
      };
      OkVecExtract(struct { result_0 = res, flags = zeros(), delta = delta })
    },
    TagVfmvFs => {
      let sew : int = match sew_pow { 3 => 8, 4 => 16, 5 => 32, _ => 64 };
      let sew_ok = (sew == 16 & ctx.enables.cur.zvfh)
                 | (sew == 32 & ctx.enables.cur.zve32f)
                 | (sew == 64 & ctx.enables.cur.zve64d);
      if not(sew_ok) | ctx.mstatus[FS] == 0b00 then return ErrVecExtract(IllegalInst());
      let r : bits(64) = match sew {
        16 => fp_box_h(ops.vs2[15..0]),
        32 => fp_box_s(ops.vs2[31..0]),
        _  => ops.vs2[63..0]
      };
      let ms_fs = set_bit(set_bit(set_bit(delta.mstatus.bits, 13, true), 14, true), 63, true);
      let delta_fs = { delta with mstatus = Mk_Mstatus(ms_fs) };
      OkVecExtract(struct { result_0 = r, flags = zeros(), delta = delta_fs })
    },
    _ => internal_error(__FILE__, __LINE__, "vector not implemented: VEC_EXTRACT")
  }
}

function nova_vec_vlmax(sew_pow : int, lmul_pow : int) -> int = {
  let sew_bits : int = match sew_pow { 3 => 8, 4 => 16, 5 => 32, _ => 64 };
  let base : int = tdiv_int(128, sew_bits);
  if lmul_pow >= 0 then base * (2 ^ lmul_pow)
  else tdiv_int(base, 2 ^ (0 - lmul_pow))
}

function vec_lsu_emul_ok(sew_bytes : int, eew_bytes : int, lmul_pow : int) -> (bool, int) = {
  let eew_pow : int = match eew_bytes { 1 => 0, 2 => 1, 4 => 2, _ => 3 };
  let sew_pow_b : int = match sew_bytes { 1 => 0, 2 => 1, 4 => 2, _ => 3 };
  let emul_pow = lmul_pow + eew_pow - sew_pow_b;
  (emul_pow >= -3 & emul_pow <= 3, emul_pow)
}

function vec_lsu_regs(emul_pow : int) -> int = match emul_pow {
  1 => 2,
  2 => 4,
  3 => 8,
  _ => 1
}

$[nova {"category" = "VEC_LOAD", "classes" = 7}]
function compute_vec_load(tag : Tag, ops : VecLoadOperands,
                          ctx : SysState) -> VecLoadOutcome = {
  match vs_fault(ctx) {
    Some(f) => return ErrVecLoad(f),
    None() => ()
  };
  if tag == TagVlre then {
    let eew_b : int = match unsigned(ops.eew) { 1 => 1, 2 => 2, 4 => 4, _ => 8 };
    let nf_i : int = unsigned(ops.nf);
    let vd_b = ops.word[11..7];
    if not(nf_i == 1 | nf_i == 2 | nf_i == 4 | nf_i == 8) | not(vec_reg_aligned(vd_b, nf_i))
    then return ErrVecLoad(IllegalInst());
    let num_elem : int = match eew_b { 1 => 16, 2 => 8, 4 => 4, _ => 2 };
    let reg_base : bits(64) = ops.base + to_bits_truncate(64, unsigned(ops.uop_idx) * 16);
    var addrs : vector(16, bits(64)) = [zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros()];
    var amask : bits(128) = zeros();
    foreach (i from 0 to 15) {
      if i < num_elem then {
        addrs[i] = reg_base + to_bits_truncate(64, i * eew_b);
        amask = vec_set_bit128(amask, i, true);
      };
    };
    return OkVecLoad(struct {
      addrs = addrs, count = to_bits_truncate(8, num_elem),
      elem_size = to_bits_truncate(8, eew_b), field = ops.field, uop_idx = ops.uop_idx,
      elem_lo = ops.elem_lo, elem_hi = ops.elem_hi, mask = amask,
      old_vd = ops.old_vd, misaligned = false, fault_elem = zeros(),
      vstart_restart = zeros(), nf = ops.nf, vm = true
    })
  };
  if ctx.vtype[vill] == 0b1 then return ErrVecLoad(IllegalInst());
  let vl_int : int = unsigned(ctx.vl);
  if tag == TagVlm then {
    let evl : int = tdiv_int(vl_int + 7, 8);
    var addrs : vector(16, bits(64)) = [zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros()];
    var amask : bits(128) = zeros();
    foreach (i from 0 to 15) {
      if i < evl then {
        addrs[i] = ops.base + to_bits_truncate(64, i);
        amask = vec_set_bit128(amask, i, true);
      };
    };
    return OkVecLoad(struct {
      addrs = addrs, count = to_bits_truncate(8, evl),
      elem_size = 0x01, field = zeros(), uop_idx = zeros(),
      elem_lo = zeros(), elem_hi = to_bits_truncate(16, evl), mask = amask,
      old_vd = ops.old_vd, misaligned = false, fault_elem = zeros(),
      vstart_restart = zeros(), nf = 0x01, vm = true
    })
  };
  let vt_bits : xlenbits = ctx.vtype.bits;
  let sew_pow = vec_sew_pow_of(vt_bits[5..3]);
  let lmul_pow = vec_lmul_pow_of(vt_bits[2..0]);
  if sew_pow < 0 | lmul_pow < -3 | lmul_pow > 3 then return ErrVecLoad(IllegalInst());
  let sew : int = match sew_pow { 3 => 8, 4 => 16, 5 => 32, _ => 64 };
  let sew_b : int = match sew_pow { 3 => 1, 4 => 2, 5 => 4, _ => 8 };
  let vlmax : int = nova_vec_vlmax(sew_pow, lmul_pow);
  let lim : int = if vl_int < vlmax then vl_int else vlmax;
  let is_indexed = tag == TagVluxseg | tag == TagVloxseg;
  let eew_b : int = match unsigned(ops.eew) { 1 => 1, 2 => 2, 4 => 4, _ => 8 };
  let data_b : int = if is_indexed then sew_b else eew_b;
  let idx_bits : int = eew_b * 8;
  let (emul_ok, emul_pow) = vec_lsu_emul_ok(sew_b, eew_b, lmul_pow);
  if not(emul_ok) then return ErrVecLoad(IllegalInst());
  let vd_b = ops.word[11..7];
  let vd_regs = vec_lsu_regs(if is_indexed then lmul_pow else emul_pow);
  if not(vec_reg_aligned(vd_b, vd_regs)) | (not(ops.vm) & (unsigned(vd_b) == 0))
  then return ErrVecLoad(IllegalInst());
  let num_elem : int = match data_b { 1 => 16, 2 => 8, 4 => 4, _ => 2 };
  let base_g : int = unsigned(ops.uop_idx) * num_elem;
  let nf_i : int = if unsigned(ops.nf) == 0 then 1 else unsigned(ops.nf);
  let fld : int = unsigned(ops.field);
  var addrs : vector(16, bits(64)) = [zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros()];
  var amask : bits(128) = zeros();
  foreach (i from 0 to 15) {
    if i < num_elem then {
      let g = base_g + i;
      if g < lim & (ops.vm | vec_bit128(ops.mask, g)) then {
        let addr : bits(64) =
          if tag == TagVlsseg then {
            ops.base + (to_bits_truncate(64, g * unsigned(ops.stride)) + to_bits_truncate(64, fld * data_b))
          } else if is_indexed then {
            let idx_v = vec_get_elem128(ops.index, i, idx_bits);
            ops.base + idx_v + to_bits_truncate(64, fld * data_b)
          } else {
            ops.base + to_bits_truncate(64, (g * nf_i + fld) * data_b)
          };
        addrs[i] = addr;
        amask = vec_set_bit128(amask, i, true);
      };
    };
  };
  OkVecLoad(struct {
    addrs = addrs, count = to_bits_truncate(8, num_elem),
    elem_size = to_bits_truncate(8, data_b), field = ops.field, uop_idx = ops.uop_idx,
    elem_lo = ops.elem_lo, elem_hi = ops.elem_hi, mask = amask,
    old_vd = ops.old_vd, misaligned = false, fault_elem = zeros(),
    vstart_restart = zeros(), nf = ops.nf, vm = ops.vm
  })
}

$[nova {"category" = "VEC_LOAD_RESULT", "classes" = 7}]
function vec_load_result(tag : Tag, data : vector(16, bits(64)),
                         count : bits(8), old_vd : bits(128),
                         ctx : SysState) -> VecComputeOutcome = {
  let sew_pow = vec_sew_pow_of((ctx.vtype.bits : xlenbits)[5..3]);
  let sew : int = match sew_pow { 3 => 8, 4 => 16, 5 => 32, _ => 64 };
  let elem_mask : bits(128) = match sew {
    8  => zero_extend(0xFF : bits(8)),
    16 => zero_extend(0xFFFF : bits(16)),
    32 => zero_extend(0xFFFFFFFF : bits(32)),
    _  => zero_extend(0xFFFFFFFFFFFFFFFF : bits(64))
  };
  let cnt = unsigned(count);
  var out : bits(128) = old_vd;
  foreach (i from 0 to 15) {
    if i < cnt then {
      let sh = i * sew;
      out = (out & ~(elem_mask << sh)) | ((zero_extend(data[i]) & elem_mask) << sh);
    };
  };
  let delta = { ctx with mstatus = [ctx.mstatus with VS = 0b11, SD = 0b1], vstart = zeros() };
  OkVecCompute(struct { result = out, flags = zeros(), delta = delta })
}

$[nova {"category" = "VEC_STORE", "classes" = 6}]
function compute_vec_store(tag : Tag, ops : VecStoreOperands,
                           ctx : SysState) -> VecStoreOutcome = {
  match vs_fault(ctx) {
    Some(f) => return ErrVecStore(f),
    None() => ()
  };
  if tag == TagVsre then {
    let nf_i : int = unsigned(ops.nf);
    let vs3_b = ops.word[11..7];
    if not(nf_i == 1 | nf_i == 2 | nf_i == 4 | nf_i == 8) | not(vec_reg_aligned(vs3_b, nf_i))
    then return ErrVecStore(IllegalInst());
    let reg_base : bits(64) = ops.base + to_bits_truncate(64, unsigned(ops.uop_idx) * 16);
    var addrs : vector(16, bits(64)) = [zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros()];
    var sdata : vector(16, bits(64)) = [zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros()];
    addrs[0] = reg_base;
    sdata[0] = ops.data[63..0];
    addrs[1] = reg_base + 0x0000000000000008;
    sdata[1] = ops.data[127..64];
    return OkVecStore(struct {
      addrs = addrs, data = sdata, count = 0x02,
      elem_size = 0x08, field = ops.field, uop_idx = ops.uop_idx,
      elem_lo = ops.elem_lo, elem_hi = ops.elem_hi, mask = zeros(),
      misaligned = false, fault_elem = zeros(), vstart_restart = zeros(),
      nf = ops.nf, vm = true
    })
  };
  if ctx.vtype[vill] == 0b1 then return ErrVecStore(IllegalInst());
  let vl_int : int = unsigned(ctx.vl);
  if tag == TagVsm then {
    let evl : int = tdiv_int(vl_int + 7, 8);
    var addrs : vector(16, bits(64)) = [zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros()];
    var sdata : vector(16, bits(64)) = [zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros()];
    foreach (i from 0 to 15) {
      if i < evl then {
        addrs[i] = ops.base + to_bits_truncate(64, i);
        sdata[i] = vec_get_elem128(ops.data, i, 8);
      };
    };
    return OkVecStore(struct {
      addrs = addrs, data = sdata, count = to_bits_truncate(8, evl),
      elem_size = 0x01, field = zeros(), uop_idx = zeros(),
      elem_lo = zeros(), elem_hi = to_bits_truncate(16, evl), mask = zeros(),
      misaligned = false, fault_elem = zeros(), vstart_restart = zeros(),
      nf = 0x01, vm = true
    })
  };
  let vt_bits : xlenbits = ctx.vtype.bits;
  let sew_pow = vec_sew_pow_of(vt_bits[5..3]);
  let lmul_pow = vec_lmul_pow_of(vt_bits[2..0]);
  if sew_pow < 0 | lmul_pow < -3 | lmul_pow > 3 then return ErrVecStore(IllegalInst());
  let sew : int = match sew_pow { 3 => 8, 4 => 16, 5 => 32, _ => 64 };
  let sew_b : int = match sew_pow { 3 => 1, 4 => 2, 5 => 4, _ => 8 };
  let vlmax : int = nova_vec_vlmax(sew_pow, lmul_pow);
  let lim : int = if vl_int < vlmax then vl_int else vlmax;
  let is_indexed = tag == TagVsuxseg | tag == TagVsoxseg;
  let eew_b : int = match unsigned(ops.eew) { 1 => 1, 2 => 2, 4 => 4, _ => 8 };
  let data_b : int = if is_indexed then sew_b else eew_b;
  let data_bits : int = data_b * 8;
  let idx_bits : int = eew_b * 8;
  let (emul_ok, emul_pow) = vec_lsu_emul_ok(sew_b, eew_b, lmul_pow);
  if not(emul_ok) then return ErrVecStore(IllegalInst());
  let vs3_b = ops.word[11..7];
  let vs3_regs = vec_lsu_regs(if is_indexed then lmul_pow else emul_pow);
  if not(vec_reg_aligned(vs3_b, vs3_regs)) then return ErrVecStore(IllegalInst());
  let num_elem : int = match data_b { 1 => 16, 2 => 8, 4 => 4, _ => 2 };
  let base_g : int = unsigned(ops.uop_idx) * num_elem;
  let nf_i : int = if unsigned(ops.nf) == 0 then 1 else unsigned(ops.nf);
  let fld : int = unsigned(ops.field);
  var addrs : vector(16, bits(64)) = [zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros()];
  var sdata : vector(16, bits(64)) = [zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros(), zeros()];
  var out_cnt : int = 0;
  foreach (i from 0 to 15) {
    if i < num_elem then {
      let g = base_g + i;
      if g < lim & (ops.vm | vec_bit128(ops.mask, g)) then {
        let addr : bits(64) =
          if tag == TagVssseg then {
            ops.base + (to_bits_truncate(64, g * unsigned(ops.stride)) + to_bits_truncate(64, fld * data_b))
          } else if is_indexed then {
            let idx_v = vec_get_elem128(ops.index, i, idx_bits);
            ops.base + idx_v + to_bits_truncate(64, fld * data_b)
          } else {
            ops.base + to_bits_truncate(64, (g * nf_i + fld) * data_b)
          };
        let c : int = out_cnt;
        if c >= 0 & c < 16 then {
          addrs[c] = addr;
          sdata[c] = vec_get_elem128(ops.data, i, data_bits);
          out_cnt = c + 1;
        };
      };
    };
  };
  OkVecStore(struct {
    addrs = addrs, data = sdata, count = to_bits_truncate(8, out_cnt),
    elem_size = to_bits_truncate(8, data_b), field = ops.field, uop_idx = ops.uop_idx,
    elem_lo = ops.elem_lo, elem_hi = ops.elem_hi, mask = zeros(),
    misaligned = false, fault_elem = zeros(), vstart_restart = zeros(),
    nf = ops.nf, vm = ops.vm
  })
}

$[nova {"category" = "VEC_CONFIG", "classes" = 3}]
function compute_vec_config(tag : Tag, ops : VecConfigOperands,
                            ctx : SysState) -> VecConfigOutcome = {
  match vs_fault(ctx) {
    Some(f) => return ErrVecConfig(f),
    None() => ()
  };
  let rs1_idx = ops.word[19..15];
  let rd_idx = ops.word[11..7];
  let vtype_in : bits(64) = match tag {
    TagVsetvli => zero_extend(ops.word[30..20]),
    TagVsetivli => zero_extend(ops.word[29..20]),
    _ => ops.src_val_1
  };
  let (avl, requires_fixed_vlmax) : (bits(64), bool) = match tag {
    TagVsetivli => (zero_extend(rs1_idx), false),
    _ =>
      if rs1_idx != 0b00000 then (ops.src_val_0, false)
      else if rd_idx != 0b00000 then (ones(), false)
      else (zero_extend(ctx.vl), true)
  };
  let lmul_pow = vec_lmul_pow_of(vtype_in[2..0]);
  let sew_pow = vec_sew_pow_of(vtype_in[5..3]);
  let old_vill = ctx.vtype[vill] == 0b1;
  let old_lmul_pow = vec_lmul_pow_of(ctx.vtype[vlmul]);
  let old_sew_pow = vec_sew_pow_of(ctx.vtype[vsew]);
  let bad_vtype = (vtype_in[63..8] != zeros())
    | (lmul_pow == -99)
    | (sew_pow == 0)
    | (sew_pow > 6)
    | (sew_pow > lmul_pow + 6)
    | (requires_fixed_vlmax & (old_vill | (old_lmul_pow - old_sew_pow != lmul_pow - sew_pow)));
  let (new_vl, new_vtype) : (bits(64), bits(64)) = if bad_vtype then {
    (zeros(), 0x8000000000000000)
  } else {
    let vlmax = vec_pow2_vlmax(lmul_pow + 7 - sew_pow);
    let avl_u = unsigned(avl);
    let vl_u = if avl_u <= vlmax then avl_u else vlmax;
    (to_bits_truncate(64, vl_u), zero_extend(vtype_in[7..0]))
  };
  let delta0 = dirty_vs_state(ctx);
  let delta = { delta0 with vl = new_vl[7..0], vtype = Mk_Vtype(to_bits_truncate(xlen, unsigned(new_vtype))) };
  OkVecConfig(struct { new_vl = new_vl, new_vtype = new_vtype, delta = delta })
}
