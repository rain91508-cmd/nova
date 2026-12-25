.section .text.init
.globl _start
_start:
    # Enable mstatus.FS = Dirty (11 << 13 = 0x6000) and mstatus.VS = Initial (01 << 9 = 0x200)
    li t0, 0x6200
    csrs mstatus, t0
    csrwi fcsr, 0

    # ============================================================
    # 1. SEW=32, LMUL=1 (FP32, vl=4): move, merge, slide1, ALU, FMA, unary1, cmp
    # ============================================================
    vsetivli t1, 4, e32, m1, ta, ma

    # Load FP32 constants: f1=1.5 (0x3fc00000), f2=-2.25 (0xc0100000), f3=4.0 (0x40800000), f4=0.0
    li s0, 0x3fc00000
    li s1, 0xc0100000
    li s2, 0x40800000
    li s3, 0x00000000
    fmv.w.x f1, s0
    fmv.w.x f2, s1
    fmv.w.x f3, s2
    fmv.w.x f4, s3

    li s4, 0x05            # mask = 0b0101
    vmv.s.x v0, s4

    # vfmv.v.f, vfmv.s.f, vfmerge.vfm, vfmv.f.s
    vfmv.v.f    v1, f1
    vfmv.v.f    v2, f2
    vfmv.s.f    v2, f3
    vfmerge.vfm v3, v1, f2, v0
    vfmv.f.s    f5, v2

    # vfslide1up.vf / vfslide1down.vf
    vfslide1up.vf   v4, v3, f3
    vfslide1down.vf v5, v3, f1

    # Binary ALU .vv and .vf (all 20 tags)
    vfadd.vv   v6, v3, v2
    vfsub.vv   v7, v3, v2
    vfmul.vv   v8, v3, v2
    vfdiv.vv   v9, v3, v2
    vfmin.vv   v10, v3, v2
    vfmax.vv   v11, v3, v2
    vfsgnj.vv  v12, v3, v2
    vfsgnjn.vv v13, v3, v2
    vfsgnjx.vv v14, v3, v2

    vfadd.vf   v6, v3, f1, v0.t
    vfsub.vf   v7, v3, f2
    vfrsub.vf  v8, v3, f3
    vfmul.vf   v9, v3, f2
    vfdiv.vf   v10, v3, f1
    vfrdiv.vf  v11, v3, f3
    vfmin.vf   v12, v3, f1
    vfmax.vf   v13, v3, f2
    vfsgnj.vf  v14, v3, f2
    vfsgnjn.vf v15, v3, f2
    vfsgnjx.vf v16, v3, f2

    # FMA .vv and .vf (all 16 tags)
    vfmv.v.f   v17, f3
    vfmacc.vv  v17, v1, v2
    vfnmacc.vv v17, v1, v2
    vfmsac.vv  v17, v1, v2
    vfnmsac.vv v17, v1, v2
    vfmadd.vv  v17, v1, v2
    vfnmadd.vv v17, v1, v2
    vfmsub.vv  v17, v1, v2
    vfnmsub.vv v17, v1, v2

    vfmacc.vf  v17, f1, v2
    vfnmacc.vf v17, f2, v2
    vfmsac.vf  v17, f3, v2
    vfnmsac.vf v17, f1, v2
    vfmadd.vf  v17, f2, v2
    vfnmadd.vf v17, f3, v2
    vfmsub.vf  v17, f1, v2
    vfnmsub.vf v17, f2, v2

    # Unary1: vfsqrt.v, vfrsqrt7.v, vfrec7.v, vfclass.v
    vfmv.v.f   v18, f3
    vfsqrt.v   v19, v18
    vfrsqrt7.v v20, v18
    vfrec7.v   v21, v3
    vfclass.v  v22, v3

    # Compares .vv (4) and .vf (6)
    vmfeq.vv v23, v3, v2
    vmfle.vv v24, v3, v2
    vmflt.vv v25, v3, v2
    vmfne.vv v26, v3, v2
    vmfeq.vf v23, v3, f1
    vmfle.vf v24, v3, f1
    vmflt.vf v25, v3, f1
    vmfne.vf v26, v3, f1
    vmfgt.vf v27, v3, f2
    vmfge.vf v28, v3, f2

    # Check fflags after div-by-zero (DZ flag)
    csrwi fflags, 0
    vfdiv.vf v29, v1, f4
    csrr a0, fflags
    csrwi fflags, 0

    # ============================================================
    # 2. SEW=64, LMUL=2 (FP64, vl=4): multi-uop ALU, FMA, cmp, vfmv.f.s
    # ============================================================
    vsetivli t1, 4, e64, m2, ta, ma
    li s5, 0x4008000000000000   # 3.0f64
    li s6, 0x4014000000000000   # 5.0f64
    fmv.d.x f6, s5
    fmv.d.x f7, s6
    vfmv.v.f v2, f6
    vfmv.v.f v4, f7
    vfadd.vv v6, v2, v4
    vfmacc.vf v6, f6, v4
    vfsqrt.v v8, v6
    vmflt.vv v10, v2, v6
    vfmv.f.s f8, v6
    csrr a1, fflags

    # Exit cleanly via tohost = 1
    la t0, tohost
    li t1, 1
    sd t1, 0(t0)
1:  j 1b

.section .tohost, "aw", @progbits
.align 6
.globl tohost
tohost:
    .dword 0
.globl fromhost
fromhost:
    .dword 0
