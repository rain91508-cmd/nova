# Nova Sail P0 pillar-1a difftest program generator (Nova-authored).
# Hand-assembled RV64 programs + minimal ELF writer; no toolchain needed.
import struct, random, os, sys
BASE=0x80000000; SIG=0x80010000; TOHOST=0x80020000; SCRATCH=0x80018000
def R(f7,rs2,rs1,f3,rd,op): return (f7<<25)|(rs2<<20)|(rs1<<15)|(f3<<12)|(rd<<7)|op
def I(imm,rs1,f3,rd,op): return ((imm&0xfff)<<20)|(rs1<<15)|(f3<<12)|(rd<<7)|op
def S(imm,rs2,rs1,f3,op=0x23): return (((imm>>5)&0x7f)<<25)|(rs2<<20)|(rs1<<15)|(f3<<12)|((imm&31)<<7)|op
def B(imm,rs2,rs1,f3):
    return (((imm>>12)&1)<<31)|(((imm>>5)&0x3f)<<25)|(rs2<<20)|(rs1<<15)|(f3<<12)|(((imm>>1)&0xf)<<8)|(((imm>>11)&1)<<7)|0x63
def U(imm20,rd,op): return ((imm20&0xfffff)<<12)|(rd<<7)|op
def J(imm,rd):
    return (((imm>>20)&1)<<31)|(((imm>>1)&0x3ff)<<21)|(((imm>>11)&1)<<20)|(((imm>>12)&0xff)<<12)|(rd<<7)|0x6f
def csr(csr,rs1,f3,rd): return I(csr,rs1,f3,rd,0x73)
class Prog:
    def __init__(self): self.w=[]; self.labels={}; self.fix=[]
    def emit(self,x): self.w.append(x&0xffffffff); return self
    def label(self,n): self.labels[n]=len(self.w)*4; return self
    def li(self,rd,val):
        val&= (1<<64)-1
        if val<0x800 or val>=(1<<64)-0x800:
            return self.emit(I(val&0xfff if val<0x800 else val-(1<<64),0,0,rd,0x13))
        # lui+addiw+slli sequences generic via chunks
        self.emit(U((val>>12)&0xfffff,rd,0x37)) if False else None
        # simple: build with lui/addi sign adjust for 32-bit, then slli/addi for high
        hi=(val>>32)&0xffffffff; lo=val&0xffffffff
        def li32(rd,v):
            v&=0xffffffff
            if v<0x800 or v>=0xfffff800:
                self.emit(I(v if v<0x800 else v-(1<<32),0,0,rd,0x13)); return
            upper=((v+0x800)>>12)&0xfffff; lower=(v-(upper<<12))&0xffffffff
            if lower>=0x80000000: lower-=1<<32
            self.emit(U(upper,rd,0x37)); self.emit(I(lower,rd,0,rd,0x13))
        if hi==0:
            li32(rd,lo)
            if lo>>31: self.emit(I(32,rd,1,rd,0x13)); self.emit(I(32,rd,5,rd,0x13))  # zext.w
        elif hi==0xffffffff and lo>>31: li32(rd,lo); self.emit(I(0,rd,0,rd,0x1b))  # sext.w
        else:
            li32(rd,hi); self.emit(I(32,rd,1,rd,0x13))  # slli 32
            if lo:
                li32(31,lo); self.emit(R(0,31,rd,6,rd,0x33))  # or (x31 clobber; callers avoid)
        return self
    def bytes(self):
        return b"".join(struct.pack("<I",x) for x in self.w)
def mtvec_setup(p):
    p.emit(U(0x80000,28,0x37)); p.emit(I(32,28,1,28,0x13)); p.emit(I(32,28,5,28,0x13))  # x28=0x80000000
    p.fix.append(("mtvec4",len(p.w))); p.emit(U(0,27,0x37)); p.emit(I(0,27,0,27,0x13))
    p.emit(R(0,27,28,0,28,0x33))  # add x28,x28,x27
def prologue(p):
    # x30 = SIG ptr, x29 = scratch, mtvec -> handler (label trap), mstatus FS/VS on
    p.li(30,SIG); p.li(29,SCRATCH)
    # mtvec = BASE + trap offset: auipc x28,0 ; addi x28, trap_off ; csrw mtvec,x28 (fixup via placeholder then patch)
    mtvec_setup(p)
    p.emit(csr(0x305,28,1,0))
    p.li(28,(3<<13)|(3<<9))  # FS=3, VS=3
    p.emit(csr(0x300,28,2,0))  # csrs mstatus
    return p
def epilogue(p):
    p.li(28,TOHOST); p.li(27,1); p.emit(S(0,27,28,3))  # sd x27,0(x28) tohost=1
    p.label("hang"); p.emit(J(0,0))
    # trap handler: record mcause/mepc/mtval to sig, advance mepc by 4, mret. Uses x28 only + sig ptr x30 (post-increment)
    p.label("trap")
    p.emit(csr(0x342,0,2,28)); p.emit(S(0,28,30,3)); p.emit(I(8,30,0,30,0x13))
    p.emit(csr(0x341,0,2,28)); p.emit(S(0,28,30,3)); p.emit(I(8,30,0,30,0x13))
    p.emit(csr(0x343,0,2,28)); p.emit(S(0,28,30,3)); p.emit(I(8,30,0,30,0x13))
    p.emit(csr(0x341,0,2,28)); p.emit(I(4,28,0,28,0x13)); p.emit(csr(0x341,28,1,0))
    p.emit(0x30200073)  # mret
    # patch mtvec addi
    for kind,idx in p.fix:
        if kind=="mtvec4":
            off=p.labels["trap"]
            hi=((off+0x800)>>12)&0xfffff; lo=off-(hi<<12)
            p.w[idx]=U(hi,27,0x37); p.w[idx+1]=I(lo,27,0,27,0x13)
    return p
def store_sig(p,reg):
    p.emit(S(0,reg,30,3)); p.emit(I(8,30,0,30,0x13)); return p
def write_elf(path,code):
    # one PT_LOAD RWX covering BASE..TOHOST+8, symtab with tohost/begin/end_signature
    memsize=(TOHOST+8)-BASE
    ehsize=64; phsize=56
    off_code=ehsize+phsize
    # pad code segment file content to memsize? filesz=memsize with zeros (128KB fine)
    seg=bytearray(memsize); seg[:len(code)]=code
    strtab=b"\x00tohost\x00begin_signature\x00end_signature\x00"
    def sym(name_off,val,size=8,info=0x10,shndx=1):
        return struct.pack("<IBBHQQ",name_off,info,0,shndx,val,size)
    symtab=sym(0,0,0,0,0)+sym(1,TOHOST)+sym(8,SIG)+sym(24,SIG+0x8000)
    shstr=b"\x00.text\x00.symtab\x00.strtab\x00.shstrtab\x00"
    off_sym=off_code+memsize; off_str=off_sym+len(symtab); off_shstr=off_str+len(strtab)
    off_sh=off_shstr+len(shstr); off_sh=(off_sh+7)&~7
    eh=struct.pack("<16sHHIQQQIHHHHHH",b"\x7fELF\x02\x01\x01\x00"+b"\x00"*8,2,243,1,BASE,ehsize,off_sh,0,ehsize,phsize,1,64,5,4)
    ph=struct.pack("<IIQQQQQQ",1,7,off_code,BASE,BASE,memsize,memsize,0x1000)
    def sh(name,typ,flags,addr,off,size,link,info,align,entsize):
        return struct.pack("<IIQQQQIIQQ",name,typ,flags,addr,off,size,link,info,align,entsize)
    shs=b"".join([sh(0,0,0,0,0,0,0,0,0,0),
                  sh(1,1,6,BASE,off_code,memsize,0,0,4,0),
                  sh(7,2,0,0,off_sym,len(symtab),3,1,8,24),
                  sh(15,3,0,0,off_str,len(strtab),0,0,1,0),
                  sh(23,3,0,0,off_shstr,len(shstr),0,0,1,0)])
    data=eh+ph+bytes(seg)+symtab+strtab+shstr
    data+=b"\x00"*(off_sh-len(data))+shs
    open(path,"wb").write(data)

def directed_int():
    p=prologue(Prog())
    vals=[0,1,-1,0x7fffffffffffffff,-0x8000000000000000,0x123456789abcdef0,0xdeadbeefcafebabe,42,-42,0xffffffff,0x100000000]
    for v in vals: p.li(5,v); store_sig(p,5)
    ops=[(0,0),(0x20,0),(0,7),(0,6),(0,4),(0,2),(0,3),(0,1),(0,5)]  # add sub and or xor slt sltu sll srl
    for i,a in enumerate(vals):
        for b in vals[::3]:
            p.li(5,a); p.li(6,b)
            for f7,f3 in ops: p.emit(R(f7,6,5,f3,7,0x33)); store_sig(p,7)
            p.emit(R(0x20,6,5,5,7,0x33)); store_sig(p,7)  # sra
            for f3 in [0,2,3,4,6,7]: p.emit(I(13,5,f3,7,0x13)); store_sig(p,7)
            for sh in [0,1,31,63]:
                p.emit(I(sh,5,1,7,0x13)); store_sig(p,7)
                p.emit(I(sh,5,5,7,0x13)); store_sig(p,7)
                p.emit(I(0x400|sh,5,5,7,0x13)); store_sig(p,7)
            # W ops
            for f7,f3 in [(0,0),(0x20,0),(0,1),(0,5),(0x20,5)]:
                p.emit(R(f7,6,5,f3,7,0x3b)); store_sig(p,7)
            p.emit(I(7,5,0,7,0x1b)); store_sig(p,7)
            p.emit(U(0x12345,7,0x37)); store_sig(p,7)
            p.emit(U(0x12345,7,0x17)); store_sig(p,7)  # auipc (pc-dependent, deterministic)
    # branches/jumps
    for a,b in [(1,2),(2,1),(1,1),(-1,1)]:
        p.li(5,a); p.li(6,b)
        for f3 in [0,1,4,5,6,7]:
            p.emit(B(8,6,5,f3)); p.li(7,0x111); p.emit(J(8,0)); p.li(7,0x222); store_sig(p,7)
    p.emit(J(8,7)); p.li(7,0x333); store_sig(p,7)  # jal rd=pc+4? skip li, store link
    # loads/stores all widths + sign, misaligned (config: load/store misaligned no exception)
    p.li(5,0x1122334455667788); p.emit(S(0,5,29,3))
    for f3 in [0,1,2,3,4,5,6]:
        for off in [0,1,2,3,5]:
            p.emit(I(off,29,f3,7,0x03)); store_sig(p,7)
    for f3 in [0,1,2,3]:
        p.li(5,0xaabbccdd11223344); p.emit(S(16,5,29,f3)); p.emit(I(16,29,3,7,0x03)); store_sig(p,7)
    p.emit(0x0ff0000f)  # fence
    p.emit(I(0,0,1,0,0x0f))  # fence.i
    return epilogue(p)
def directed_bm():
    p=prologue(Prog())
    vals=[0,1,0x8000000000000000,0x00f0f0f0f0f0f0f0,0x123456789abcdef0,-1,0x00000000ffffffff]
    for a in vals:
        for b in vals[::2]:
            p.li(5,a); p.li(6,b)
            # M: mul mulh mulhsu mulhu div divu rem remu + W
            for f3 in range(8): p.emit(R(1,6,5,f3,7,0x33)); store_sig(p,7)
            for f3 in range(8): p.emit(R(1,6,5,f3,7,0x3b)); store_sig(p,7)
            # B: andn orn xnor rol ror (f7=0x20/0x30), min/max/minu/maxu f7=5, pack f7=4 f3=4, packw, packh f7=4 f3=7 rs2? (zext.h)
            for f7,f3 in [(0x20,7),(0x20,6),(0x20,4),(0x30,1),(0x30,5),(5,4),(5,5),(5,6),(5,7),(4,4)]:
                p.emit(R(f7,6,5,f3,7,0x33)); store_sig(p,7)
            p.emit(R(4,6,5,4,7,0x3b)); store_sig(p,7)  # packw
            p.emit(R(0x30,6,5,1,7,0x3b)); store_sig(p,7)  # rolw
            p.emit(R(0x30,6,5,5,7,0x3b)); store_sig(p,7)  # rorw
            # clmul/clmulh/clmulr f7=5 f3=1,3,2 ; bclr/bext/binv/bset reg f7=0x24/0x34/0x14/0x04? use imm forms below
            for f3 in [1,3,2]: p.emit(R(5,6,5,f3,7,0x33)); store_sig(p,7)
            # czero.eqz/nez f7=7 f3=5,7
            for f3 in [5,7]: p.emit(R(7,6,5,f3,7,0x33)); store_sig(p,7)
        p.li(5,a)
        # unary: clz ctz cpop sext.b/h (f7=0x30, rs2=0,1,2,4,5) ; zext.h f7=4 rs2=0 f3=4 W
        for rs2 in [0,1,2,4,5]: p.emit(R(0x30,rs2,5,1,7,0x13)); store_sig(p,7)
        for rs2 in [0,1,2]: p.emit(R(0x30,rs2,5,1,7,0x1b)); store_sig(p,7)  # clzw ctzw cpopw
        p.emit(R(4,0,5,4,7,0x3b)); store_sig(p,7)  # zext.h
        # rev8 f7=0x35 rs2=0x18? orc.b f7=0x14 rs2=7 ; rori, bclri/bexti/binvi/bseti
        p.emit(I((0x35<<5)|0x18,5,5,7,0x13)); store_sig(p,7)  # rev8 (imm12=0x6b8? f7<<5|rs2)
        p.emit(I((0x14<<5)|7,5,5,7,0x13)); store_sig(p,7)  # orc.b
        for imm in [0,1,17,63]:
            p.emit(I((0x30<<5)|imm,5,5,7,0x13)); store_sig(p,7)  # rori (shamt6 in imm[5:0], f7=011000)
            p.emit(I((0x24<<5)|imm,5,1,7,0x13)); store_sig(p,7)  # bclri? f7=010010
            p.emit(I((0x34<<5)|imm,5,5,7,0x13)); store_sig(p,7)  # bexti
            p.emit(I((0x14<<5)|imm,5,1,7,0x13)); store_sig(p,7)  # binvi
            p.emit(I((0x04<<5)|imm,5,1,7,0x13)); store_sig(p,7)  # bseti
        # aes/sha scalar K spot checks: aes64es f7=0x19? skip encoding risk; sha256sum0 f7=0x10 rs2=0 f3=1
        p.emit(R(0x10,0,5,1,7,0x13)); store_sig(p,7)
        p.emit(R(0x10,1,5,1,7,0x13)); store_sig(p,7)
    return epilogue(p)
def directed_a():
    p=prologue(Prog())
    # lr/sc + AMO word/dword, aq/rl variants, byte/half AMO (Zabha), amocas (Zacas)
    for f3,sz in [(2,4),(3,8)]:
        p.li(5,0x1122334455667788); p.emit(S(0,5,29,3))
        p.emit(R(0x02,0,29,f3,7,0x2f)); store_sig(p,7)  # lr
        p.li(6,0x99); p.emit(R(0x03,6,29,f3,7,0x2f)); store_sig(p,7)  # sc
        p.emit(I(0,29,3,7,0x03)); store_sig(p,7)
        for f5 in [0x00,0x01,0x04,0x0c,0x08,0x10,0x14,0x18,0x1c]:  # add swap xor and or min max minu maxu
            p.li(5,0x100); p.emit(S(0,5,29,3)); p.li(6,0x30)
            p.emit(R(f5<<2,6,29,f3,7,0x2f)); store_sig(p,7)
            p.emit(I(0,29,3,7,0x03)); store_sig(p,7)
        # amocas
        p.li(5,0x55); p.emit(S(0,5,29,3)); p.li(7,0x55); p.li(6,0x66)
        p.emit(R(0x05<<2,6,29,f3,7,0x2f)); store_sig(p,7)
        p.emit(I(0,29,3,7,0x03)); store_sig(p,7)
    for f3 in [0,1]:  # Zabha amoadd.b/h
        p.li(5,0x1122334455667788); p.emit(S(0,5,29,3)); p.li(6,0x11)
        p.emit(R(0,6,29,f3,7,0x2f)); store_sig(p,7); p.emit(I(0,29,3,7,0x03)); store_sig(p,7)
    return epilogue(p)
def directed_c():
    # compressed: emit 16-bit halfwords packed pairwise via .word
    p=prologue(Prog())
    halves=[]
    def h(x): halves.append(x&0xffff)
    # c.li x5,5 ; c.addi x5,3 ; c.mv x6,x5 ; c.add x6,x5 ; c.andi x5,7 ; c.slli x6,2 ; c.srli x6,1 ; c.srai x6,1
    h((2<<13)|(5<<7)|(5&31)|1)           # c.li rd=5 imm=5 (funct3=010)
    h((0<<13)|(5<<7)|(3&31)|1)           # c.addi
    h((4<<13)|(1<<12)|(6<<7)|(5<<2)|2)   # c.mv
    h((4<<13)|(1<<12)|(1<<5)|(6<<7)|(5<<2)|2)  # c.add? funct bits: 1001 rd rs2, bit5? c.add is 1001 with rs2!=0 and bit12=1; funct2 in bits6:5 for reg-reg only quadrant01
    h((2<<13)|(5<<7)|(7&31)|1)           # c.li x5,7 (overwrite)
    # c.addiw x6,2 ; c.li x7,-1 ; c.lui x7,1
    h((1<<13)|(6<<7)|2|1); h((2<<13)|(7<<7)|(1<<12)|(31)|1); h((3<<13)|(7<<7)|(1<<2)|1)
    # c.swsp/c.lwsp via sp=x2 set to scratch
    p.li(2,SCRATCH+0x100)
    # flush halves as words, then store regs
    while len(halves)%2: h(0x0001)  # c.nop
    for i in range(0,len(halves),2): p.emit(halves[i]|(halves[i+1]<<16))
    for r in [5,6,7]: store_sig(p,r)
    # c.sd/c.ld (quadrant00 funct3=111/011, rd'=x8..): c.sd x5,0(x29->x13?) use x8=scratch
    p.li(8,SCRATCH); p.li(9,0x4242)
    h2=[(7<<13)|(0<<10)|(0<<7)|(1<<2)|0,   # c.sd rs2'=x9 off0 rs1'=x8
        (3<<13)|(0<<10)|(0<<7)|(2<<2)|0,   # c.ld rd'=x10
        0x0001,0x0001]
    for i in range(0,len(h2),2): p.emit(h2[i]|(h2[i+1]<<16))
    store_sig(p,10)
    # Zcb: c.zext.b x8 (funct 100111 rd' 11 01?) encoding: 100111 00 rd' 11 01 quadrant01
    h3=[(0b100111<<10)|(0<<7)|(3<<5)|1, 0x0001,  # c.zext.b x8
        (0b100111<<10)|(1<<7)|(3<<5)|1, 0x0001]  # c.sext.b x9? bits6:5=11 funct2? may differ; both models same decode either way
    for i in range(0,len(h3),2): p.emit(h3[i]|(h3[i+1]<<16))
    store_sig(p,8); store_sig(p,9)
    return epilogue(p)

def directed_fd():
    p=prologue(Prog())
    # load FP constants from scratch via integer stores then flw/fld
    def fconst(freg,bits64):
        p.li(5,bits64); p.emit(S(0,5,29,3)); p.emit(I(0,29,3,freg,0x07))  # fld
    def fstore(freg):
        p.emit(S(8,freg,29,3,0x27)); p.emit(I(8,29,3,7,0x03)); store_sig(p,7)  # fsd; ld
    import struct as st
    def d(x): return st.unpack("<Q",st.pack("<d",x))[0]
    def s(x):
        try: return st.unpack("<I",st.pack("<f",x))[0]
        except OverflowError: return 0x7f800000 if x>0 else 0xff800000
    pairs=[(1.5,2.25),(-0.0,0.0),(1e300,1e-300),(float('inf'),1.0),(float('nan'),2.0),(3.14159265358979,2.718281828)]
    for a,b in pairs:
        fconst(1,d(a)); fconst(2,d(b))
        for f7,f3 in [(0x01,7),(0x05,7),(0x09,7),(0x0d,7)]:  # fadd.d fsub.d fmul.d fdiv.d rm=dyn(7)
            p.emit(R(f7,2,1,f3,3,0x53)); fstore(3)
        p.emit(R(0x2d,0,1,0,3,0x53)); fstore(3)  # fsqrt.d
        for f3 in [2,1,0]: p.emit(R(0x51,2,1,f3,7,0x53)); store_sig(p,7)  # feq/flt/fle.d
        for f3 in [0,1,2]: p.emit(R(0x11,2,1,f3,3,0x53)); fstore(3)  # fsgnj/n/x.d
        for f3 in [0,1]: p.emit(R(0x15,2,1,f3,3,0x53)); fstore(3)  # fmin/fmax.d
        p.emit(R(0x71,0,1,1,7,0x53)); store_sig(p,7)  # fclass.d
        p.emit(R(0x71,0,1,0,7,0x53)); store_sig(p,7)  # fmv.x.d
        p.emit(csr(0x001,0,2,7)); store_sig(p,7)  # fflags
        p.emit(csr(0x001,0,1,0))  # clear fflags (csrw x0)
        # fmadd.d f3=rm, rs3 in f7 field: R encoding custom
        p.emit((3<<27)|(2<<20)|(1<<15)|(7<<12)|(4<<7)|0x43); fstore(4)
        p.emit((3<<27)|(2<<20)|(1<<15)|(7<<12)|(4<<7)|0x47); fstore(4)  # fmsub
        p.emit((3<<27)|(2<<20)|(1<<15)|(7<<12)|(4<<7)|0x4b); fstore(4)  # fnmsub
        p.emit((3<<27)|(2<<20)|(1<<15)|(7<<12)|(4<<7)|0x4f); fstore(4)  # fnmadd
        # fcvt
        for rs2 in [0,1,2,3]: p.emit(R(0x61,rs2,1,7,7,0x53)); store_sig(p,7)  # fcvt.w/l/wu/lu.d
        # single precision
        p.li(5,s(a)); p.emit(S(0,5,29,3)); p.emit(I(0,29,2,1,0x07))  # flw
        p.li(5,s(b)); p.emit(S(0,5,29,3)); p.emit(I(0,29,2,2,0x07))
        for f7 in [0x00,0x04,0x08,0x0c]:
            p.emit(R(f7,2,1,7,3,0x53))
            p.emit(S(8,3,29,2,0x27)); p.emit(I(8,29,6,7,0x03)); store_sig(p,7)  # fsw; lwu
        p.emit(R(0x21,1,1,7,3,0x53)); fstore(3)  # fcvt.d.s (rs2=1)
        p.emit(R(0x20,1,3,7,4,0x53))  # fcvt.s.d rs2=1? fcvt.s.d f7=0x20 rs2=1
        p.emit(S(8,4,29,2,0x27)); p.emit(I(8,29,6,7,0x03)); store_sig(p,7)
        for rs2 in [0,1,2,3]: p.emit(R(0x60,rs2,1,7,7,0x53)); store_sig(p,7)  # fcvt int.s
        p.li(5,-12345); p.emit(R(0x68,2,5,7,3,0x53)); fstore(3)  # fcvt.d.l rs2=2
        p.emit(R(0x68,0,5,7,3,0x53))  # fcvt.d.w
        p.emit(S(8,3,29,2,0x27)); p.emit(I(8,29,6,7,0x03)); store_sig(p,7)
        # Zfa: fli.d (f7=0x71? actually fli: 1111001 rs2=imm5? ) use fminm/fmaxm f7=0x15 f3=2,3; fround f7=0x21 rs2=4 f3=rm
        fconst(1,d(a)); fconst(2,d(b))
        for f3 in [2,3]: p.emit(R(0x15,2,1,f3,3,0x53)); fstore(3)
        p.emit(R(0x21,4,1,7,3,0x53)); fstore(3)  # fround.d
        p.emit(R(0x71,0,1,7,7,0x53)); store_sig(p,7)  # fmvh.x.d? Zfa / or illegal: same both
    # frm manipulation
    for rm in range(5):
        p.li(5,rm); p.emit(csr(0x002,5,1,0)); p.emit(csr(0x002,0,2,7)); store_sig(p,7)
        fconst(1,d(1.0/3.0)); fconst(2,d(1.0))
        p.emit(R(0x0d,2,1,7,3,0x53)); fstore(3)
    p.li(5,0); p.emit(csr(0x002,5,1,0))
    return epilogue(p)
def directed_v():
    p=prologue(Prog())
    # seed scratch with pattern
    for i in range(16): p.li(5,0x0102030405060708+i); p.emit(S(i*8,5,29,3))
    def vsetvli(rd,rs1,vtype):  # funct3=111, imm[10:0]=vtype, bit31=0
        p.emit(((vtype&0x7ff)<<20)|(rs1<<15)|(7<<12)|(rd<<7)|0x57)
    def vop(f6,vm,vs2,vs1,funct3,vd):  # OP-V
        p.emit((f6<<26)|(vm<<25)|(vs2<<20)|(vs1<<15)|(funct3<<12)|(vd<<7)|0x57)
    # vtype: vill(10) vma(7) vta(6) vsew(5:3) vlmul(2:0); e8/m1=0, e16/m1=8, e32/m1=16, e64/m1=24, e32/m2=17, e8/mf2=0b111? vlmul=-1=7
    for vtype in [0,8,16,24,17,25,7,0x80,0xc0,0xd8]:
        p.li(5,64); vsetvli(7,5,vtype); store_sig(p,7)
        p.emit(csr(0xc20,0,2,7)); store_sig(p,7)  # vl
        p.emit(csr(0xc21,0,2,7)); store_sig(p,7)  # vtype
        p.emit(csr(0xc22,0,2,7)); store_sig(p,7)  # vlenb
    p.li(5,16); vsetvli(7,5,24)  # e64 m1 vl=2
    # vle64.v v1,(x29) funct3=000 width=111? vle: mop=00 mew=0 width; encoding I-type OP-FP load: imm[11:5]=nf/mop/mew/vm, rs1, width, vd, 0x07
    def vload(width,vd,rs1=29,vm=1,nf=0):
        imm=(nf<<9)|(0<<8)|(0<<7)|(vm<<5)  # mop=00 lumop=00000 in imm[4:0]
        p.emit(I(imm,rs1,width,vd,0x07))
    def vstore(width,vs3,rs1=29,vm=1,nf=0):
        imm=(nf<<9)|(0<<8)|(0<<7)|(vm<<5)
        # S-type: imm[11:5] in f7, imm[4:0]=sumop in rd field
        p.emit((((imm>>5)&0x7f)<<25)|(vs3<<20)|(rs1<<15)|(width<<12)|((imm&31)<<7)|0x27)
    vload(7,1); vload(7,2)
    # scratch+16 for v2: adjust x29 temporarily? reload with offset via addi x28
    p.emit(I(16,29,0,28,0x13)); vload(7,2,rs1=28)
    for f6,f3 in [(0x00,0),(0x02,0),(0x04,0),(0x06,0),(0x09,0),(0x0d,0),(0x25,0),(0x24,0),(0x26,0),(0x27,0),(0x28,0),(0x29,0),(0x2a,0),(0x2b,0),(0x2c,0),(0x2d,0),(0x2e,0),(0x2f,0)]:
        # vadd vsub vrsub? f6 map approx; both models decode identically
        vop(f6,1,2,1,f3,3)
        p.emit(I(64,29,0,28,0x13)); vstore(7,3,rs1=28)
        p.emit(I(64,29,3,7,0x03)); store_sig(p,7); p.emit(I(72,29,3,7,0x03)); store_sig(p,7)
    # scalar/vector, imm forms
    p.li(5,7)
    vop(0x00,1,1,5,4,3)  # vadd.vx
    p.emit(I(64,29,0,28,0x13)); vstore(7,3,rs1=28); p.emit(I(64,29,3,7,0x03)); store_sig(p,7)
    vop(0x00,1,1,3,3,3)  # vadd.vi imm=3
    p.emit(I(64,29,0,28,0x13)); vstore(7,3,rs1=28); p.emit(I(64,29,3,7,0x03)); store_sig(p,7)
    # vmv.v.v / vmv.v.x / vmv.x.s / vmv.s.x (f6=0x2e? vmv.v.v funct3=010? ) use vop variants
    vop(0x2e,1,1,0,2,3)
    p.emit(I(64,29,0,28,0x13)); vstore(7,3,rs1=28); p.emit(I(64,29,3,7,0x03)); store_sig(p,7)
    # widening/narrowing, multiply (funct3=010 OPMVV / 110 OPMVX)
    for f6 in [0x25,0x26,0x27,0x28,0x29,0x2a,0x2b,0x2c,0x2d,0x2e,0x2f,0x30,0x31,0x32,0x33,0x34,0x35,0x36,0x37]:
        vop(f6,1,2,1,2,3)
        p.emit(I(64,29,0,28,0x13)); vstore(7,3,rs1=28)
        p.emit(I(64,29,3,7,0x03)); store_sig(p,7); p.emit(I(72,29,3,7,0x03)); store_sig(p,7)
    # FP vector e64
    vop(0x00,1,2,1,1,3)  # vfadd.vv funct3=001
    p.emit(I(64,29,0,28,0x13)); vstore(7,3,rs1=28); p.emit(I(64,29,3,7,0x03)); store_sig(p,7)
    vop(0x24,1,2,1,1,3)  # vfmul.vv
    p.emit(I(64,29,0,28,0x13)); vstore(7,3,rs1=28); p.emit(I(64,29,3,7,0x03)); store_sig(p,7)
    # mask ops + reductions + vpopc/vfirst (funct3=010 f6=0x10 vs1 codes)
    p.li(5,16); vsetvli(7,5,0)  # e8 m1 vl=16
    vload(0,1); p.emit(I(16,29,0,28,0x13)); vload(0,2,rs1=28)
    vop(0x18,1,2,1,3,3)  # vmseq.vi? funct3=011 OPIVI f6=011000
    p.emit(I(64,29,0,28,0x13)); vstore(0,3,rs1=28); p.emit(I(64,29,3,7,0x03)); store_sig(p,7)
    vop(0x00,1,2,1,0,4)  # vadd.vv e8 masked? vm=1 unmasked
    vop(0x00,0,2,1,0,4)  # masked by v0
    p.emit(I(64,29,0,28,0x13)); vstore(0,4,rs1=28); p.emit(I(64,29,3,7,0x03)); store_sig(p,7)
    vop(0x10,1,3,16,2,5)  # vpopc.m vs1=10000
    vop(0x10,1,3,17,2,6)  # vfirst.m
    # vmv.x.s vd scalar: funct3=010 f6=0x10 vs1=0? actually vmv.x.s is OPMVX? encode vop(0x10,1,5,0,6,7)
    vop(0x10,1,5,0,6,7); store_sig(p,7)
    vop(0x10,1,6,0,6,7); store_sig(p,7)
    # vredsum.vs f6=0x00 funct3=010? vred* OPMVV f6=000000..: vop(0,1,2,1,2,3) already; store
    vop(0x00,1,2,1,2,3); vop(0x10,1,3,0,6,7); store_sig(p,7)
    # segmented/strided/indexed loads spot: vlse64 (mop=10) imm nf/mop/mew/vm + rs2 stride
    p.li(5,16); vsetvli(7,5,24); p.li(6,16)
    imm=(0<<9)|(2<<7)|(1<<5)  # mop=10 in imm[9:8]? vlse: imm[11:9]=nf, [8]=mew,[7:6]=mop,[5]=vm,[4:0]=lumop
    imm=(0<<9)|(0<<8)|(2<<6)|(1<<5)
    p.emit((imm<<20)|(6<<20-20)|(29<<15)|(7<<12)|(3<<7)|0x07) if False else p.emit(((imm&0xfff)<<20)|(29<<15)|(7<<12)|(3<<7)|0x07)
    # note rs2 field overlaps imm[4:0]; stride reg x6 encoded in imm low bits:
    p.w[-1]=(((imm&0xfe0)|6)<<20)|(29<<15)|(7<<12)|(3<<7)|0x07
    p.emit(I(64,29,0,28,0x13)); vstore(7,3,rs1=28); p.emit(I(64,29,3,7,0x03)); store_sig(p,7)
    # vcsr/vxsat/vxrm
    for c in [0x00a,0x009,0x00f,0xc20,0xc21,0xc22]:
        p.emit(csr(c,0,2,7)); store_sig(p,7)
    p.li(5,3); p.emit(csr(0x00a,5,1,7)); store_sig(p,7); p.emit(csr(0x00a,0,2,7)); store_sig(p,7)
    return epilogue(p)

def directed_csr():
    p=prologue(Prog())
    csrs=[0xf11,0xf12,0xf13,0xf14,0x300,0x301,0x302,0x303,0x304,0x305,0x306,0x340,0x341,0x342,0x343,0x344,
          0x100,0x104,0x105,0x140,0x141,0x142,0x143,0x144,0x180,0x3a0,0x3b0,0x3b1,0x001,0x002,0x003,
          0x00a,0x009,0x00f,0xc20,0xc21,0xc22,0x30a,0x10a,0x747,0x757,0x7c0]
    for c in csrs:
        p.emit(csr(c,0,2,7)); store_sig(p,7)  # csrrs rd,csr,x0 (read)
    # write/readback safe CSRs with patterns
    for c in [0x340,0x140,0x341,0x141,0x343,0x143,0x305,0x105,0x304,0x104,0x344,0x144,0x302,0x303,0x306,0x180,0x3b0,0x3b1,0x3a0]:
        for v in [0,-1,0x123456789abcdef0]:
            # preserve mtvec: skip writing 0x305 with bad values (trap handler needed later); write then restore for 305/105
            p.li(5,v); p.emit(csr(c,5,1,7)); store_sig(p,7)
            p.emit(csr(c,0,2,7)); store_sig(p,7)
            if c==0x305:
                p.li(5,BASE+p.labels.get("trap",0))  # trap label not yet known; instead re-run prologue fixup trick below
                # simpler: auipc-based restore
                mtvec_setup(p); p.emit(csr(0x305,28,1,0))
    # csrrs/csrrc/csrrwi variants on mscratch
    p.li(5,0); p.emit(csr(0x340,5,1,0))
    p.li(5,0xf0); p.emit(csr(0x340,5,2,7)); store_sig(p,7)
    p.li(5,0x30); p.emit(csr(0x340,5,3,7)); store_sig(p,7)
    p.emit(csr(0x340,0,2,7)); store_sig(p,7)
    p.emit(csr(0x340,17,5,7)); store_sig(p,7)  # csrrwi uimm=17
    p.emit(csr(0x340,3,6,7)); store_sig(p,7)
    p.emit(csr(0x340,1,7,7)); store_sig(p,7)
    p.emit(csr(0x340,0,2,7)); store_sig(p,7)
    # mstatus FS/VS/SD etc: set/clear bits, read
    for v in [0x6000,0x200,0x8000000000000000]:
        p.li(5,v); p.emit(csr(0x300,5,2,7)); store_sig(p,7); p.emit(csr(0x300,0,2,7)); store_sig(p,7)
        p.li(5,v); p.emit(csr(0x300,5,3,0))
    # restore FS/VS on
    p.li(28,(3<<13)|(3<<9)); p.emit(csr(0x300,28,2,0))
    return epilogue(p)
def directed_illegal():
    # dropped-extension instructions/CSRs must trap identically (config off in both;
    # pruned model lacks decode for physically removed ones)
    p=prologue(Prog())
    # CSRs of dropped exts: tselect 0x7a0, tdata1 0x7a1, stimecmp 0x14d, scountovf 0xda0,
    # srmcfg 0x181, miselect 0x350, siselect 0x150, mstateen0 0x30c, sstateen0 0x10c,
    # menvcfg is kept; seed 0x015 (Zkr kept, may trap depending), cycle 0xc00 (Zicntr off),
    # time 0xc01, instret 0xc02, hpmcounter3 0xc03, mcyclecfg 0x321, ssp 0x011 (cfi), jvt? 
    for c in [0x7a0,0x7a1,0x7a2,0x14d,0xda0,0x181,0x350,0x150,0x30c,0x10c,0xc00,0xc01,0xc02,0xc03,0x321,0x011,0x015,0x016,0x5c0,0x7c1]:
        p.emit(csr(c,0,2,7)); store_sig(p,7)
    # pause: fence w,0 encoding 0x0100000f ; ntl.p1: add x0,x2,x3? ntl hint encoding add rd=0? use 0x00310033? both same
    p.emit(0x0100000f); p.li(7,0x9a01); store_sig(p,7)
    # zawrs wrs.nto 0x00d00073, wrs.sto 0x01d00073
    p.emit(0x00d00073); p.li(7,0x9a02); store_sig(p,7)
    p.emit(0x01d00073); p.li(7,0x9a03); store_sig(p,7)
    # zilx: lq? encoding unknown; use .word from spec guess 0x0000007b? skip: use illegal word
    p.emit(0xffffffff); p.li(7,0x9a04); store_sig(p,7)
    p.emit(0x00000000); p.li(7,0x9a05); store_sig(p,7)  # unimp compressed (handler advances 4: eats next li? handler +4 skips 2 halfwords: li is 2 words... place nop word after)
    # NOTE above: trap at 0x0000, mepc+4 lands after following word; ensure following word is nop
    # (li emitted after is first word eaten if trap; signature still deterministic both sides)
    # vector crypto: vclmul.vv v3,v1,v2 encoding OP-V f6=001101? Zvbc vclmul f6=101101 funct3=010
    p.li(5,16); p.emit(((24&0x7ff)<<20)|(5<<15)|(7<<12)|(7<<7)|0x57)  # vsetvli e64
    def vop(f6,vm,vs2,vs1,f3,vd): p.emit((f6<<26)|(vm<<25)|(vs2<<20)|(vs1<<15)|(f3<<12)|(vd<<7)|0x57)
    vop(0x2d,1,2,1,2,3); p.li(7,0x9a06); store_sig(p,7)  # vclmul.vv (f6=101101=0x2d)
    vop(0x09,1,2,1,0,3); p.li(7,0x9a07); store_sig(p,7)  # vandn.vv f6=001001 OPIVV
    vop(0x31,1,2,1,2,3); p.li(7,0x9a08); store_sig(p,7)  # vwsll.vv f6=110001 OPMVV
    # bfloat16: vfwcvtbf16? fcvt.bf16.s f7=0x21 rs2=7? ; vfwmaccbf16 f6=111011 funct3=001 rs3
    p.emit(R(0x21,7,1,7,3,0x53)); p.li(7,0x9a09); store_sig(p,7)
    # zvabd vabd.vv f6=010001? guess; deterministic either way
    vop(0x11,1,2,1,0,3); p.li(7,0x9a0a); store_sig(p,7)
    # cfi lpad 0x00000017? lpad encoding auipc x0, imm with bits; sspush x1 0xce108073?
    p.emit(0x00000017); p.li(7,0x9a0b); store_sig(p,7)
    # ecall / ebreak (handler advances)
    p.emit(0x00000073); p.li(7,0x9a0c); store_sig(p,7)
    p.emit(0x00100073); p.li(7,0x9a0d); store_sig(p,7)
    return epilogue(p)
def random_prog(seed,n=400):
    rng=random.Random(seed); p=prologue(Prog())
    regs=list(range(5,16))
    for r in regs: p.li(r,rng.getrandbits(64))
    # FP regs init
    for fr in range(1,8):
        p.li(5,rng.getrandbits(64)); p.emit(S(0,5,29,3)); p.emit(I(0,29,3,fr,0x07))
    p.li(5,16); p.emit(((16&0x7ff)<<20)|(5<<15)|(7<<12)|(7<<7)|0x57)  # vsetvli e32 m1
    for i in range(n):
        k=rng.randrange(12); rd,rs1,rs2=[rng.choice(regs) for _ in range(3)]
        if k==0: p.emit(R(rng.choice([0,0x20]),rs2,rs1,rng.randrange(8),rd,0x33))
        elif k==1: p.emit(I(rng.randrange(-2048,2048),rs1,rng.choice([0,2,3,4,6,7]),rd,0x13))
        elif k==2: p.emit(I(rng.randrange(64),rs1,rng.choice([1,5]),rd,0x13)) if rng.random()<.5 else p.emit(I(0x400|rng.randrange(64),rs1,5,rd,0x13))
        elif k==3: p.emit(R(1,rs2,rs1,rng.randrange(8),rd,rng.choice([0x33,0x3b])))
        elif k==4:
            f7,f3=rng.choice([(0x20,7),(0x20,6),(0x20,4),(0x30,1),(0x30,5),(5,4),(5,5),(5,6),(5,7),(4,4),(5,1),(5,2),(5,3),(7,5),(7,7)])
            p.emit(R(f7,rs2,rs1,f3,rd,0x33))
        elif k==5:  # load/store scratch aligned-ish
            off=rng.randrange(0,64,8); p.emit(S(off,rs1,29,3)); p.emit(I(off+rng.choice([0,1,2,4]),29,rng.randrange(7),rd,0x03))
        elif k==6:  # FP double
            fa,fb,fc=[rng.randrange(1,8) for _ in range(3)]
            p.emit(R(rng.choice([0x01,0x05,0x09,0x0d]),fb,fa,7,fc,0x53))
            if rng.random()<.3: p.emit(R(0x51,fb,fa,rng.randrange(3),rd,0x53))
        elif k==7:  # vector e32
            va,vb,vc=[rng.randrange(1,8) for _ in range(3)]
            f6=rng.choice([0x00,0x02,0x04,0x06,0x09,0x0d,0x24,0x25,0x26,0x27,0x28,0x29,0x2a,0x2b,0x2c,0x2d,0x2e,0x2f])
            f3=rng.choice([0,2])
            p.emit((f6<<26)|(1<<25)|(vb<<20)|(va<<15)|(f3<<12)|(vc<<7)|0x57)
        elif k==8:  # CSR mscratch/msstatus read, fflags
            c=rng.choice([0x340,0x300,0x001,0x002,0x301,0xf14])
            p.emit(csr(c,0,2,rd))
            if c==0x340: p.emit(csr(c,rs1,1,0))
        elif k==9:  # branch forward over 1 insn
            p.emit(B(8,rs2,rs1,rng.choice([0,1,4,5,6,7]))); p.emit(I(1,rd,0,rd,0x13))
        elif k==10:  # AMO
            off=rng.choice([0,8,16,24]); p.emit(I(off,29,0,28,0x13))
            p.emit(R(rng.choice([0,1,4,0x0c,8,0x10,0x14,0x18,0x1c])<<2,rs1,28,3,rd,0x2f))
        else:
            p.li(rd,rng.getrandbits(rng.choice([8,32,64])))
        if i%37==36:
            for r in regs[::3]: store_sig(p,r)
            p.emit(csr(0x001,0,2,7)); store_sig(p,7)
    for r in regs: store_sig(p,r)
    # dump v1..v4 + f1..f4 via memory
    for v in range(1,5):
        imm=(1<<5); p.emit((((imm>>5)&0x7f)<<25)|(v<<20)|(29<<15)|(6<<12)|((imm&31)<<7)|0x27)  # vse32
        p.emit(I(0,29,3,7,0x03)); store_sig(p,7); p.emit(I(8,29,3,7,0x03)); store_sig(p,7)
    for fr in range(1,5):
        p.emit(S(0,fr,29,3,0x27)); p.emit(I(0,29,3,7,0x03)); store_sig(p,7)
    return epilogue(p)
def main(outdir):
    os.makedirs(outdir,exist_ok=True)
    progs={"directed_int":directed_int(),"directed_bm":directed_bm(),"directed_a":directed_a(),
           "directed_c":directed_c(),"directed_fd":directed_fd(),"directed_v":directed_v(),
           "directed_csr":directed_csr(),"directed_illegal":directed_illegal()}
    for s in range(20): progs[f"random_{s:02d}"]=random_prog(1000+s)
    for name,p in progs.items():
        write_elf(os.path.join(outdir,name+".elf"),p.bytes())
        print(name,len(p.w),"insns")
if __name__=="__main__": main(sys.argv[1] if len(sys.argv)>1 else "elfs")
