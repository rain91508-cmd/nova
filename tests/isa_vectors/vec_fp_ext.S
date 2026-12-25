.section .text.init
.globl _start
_start:
    # Enable mstatus.FS = Dirty (0x6000) and mstatus.VS = Initial (0x200)
    li t0, 0x6200
    csrs mstatus, t0
    csrwi fcsr, 0

    # ============================================================
    # 1. SEW=32, LMUL=1 (vl=4 -> wide EMUL=2, FP32 -> FP64):
    #    Widening FP ALU & FMA (18 tags)
    # ============================================================
    vsetivli t1, 4, e32, m1, ta, ma
    li s0, 0x3fc00000      # 1.5f32
    li s1, 0xc0100000      # -2.25f32
    li s2, 0x40800000      # 4.0f32
    fmv.w.x f1, s0
    fmv.w.x f2, s1
    fmv.w.x f3, s2

    li s3, 0x05
    vmv.s.x v0, s3
    vfmv.v.f v1, f1
    vfmv.v.f v2, f2
    vfmerge.vfm v1, v1, f3, v0

    # Widening .vv and .vf (vd aligned to 2)
    vfwadd.vv  v4, v1, v2
    vfwsub.vv  v6, v1, v2
    vfwmul.vv  v8, v1, v2
    vfwadd.vf  v10, v1, f2
    vfwsub.vf  v12, v1, f2, v0.t
    vfwmul.vf  v14, v1, f3

    # Widening .wv and .wf (vs2 wide, vs1/fs1 narrow)
    vfwadd.wv  v16, v4, v2
    vfwsub.wv  v18, v6, v2
    vfwadd.wf  v16, v4, f1
    vfwsub.wf  v18, v6, f2

    # Widening FMA .vv and .vf (8 tags)
    vfwmacc.vv  v4, v1, v2
    vfwnmacc.vv v6, v1, v2
    vfwmsac.vv  v8, v1, v2
    vfwnmsac.vv v10, v1, v2
    vfwmacc.vf  v4, f1, v2
    vfwnmacc.vf v6, f2, v2
    vfwmsac.vf  v8, f3, v2
    vfwnmsac.vf v10, f1, v2

    # ============================================================
    # 2. Single-width, Widening & Narrowing FP Conversions (21 tags)
    # ============================================================
    # Single-width (SEW=32, LMUL=1): 6 tags
    vfcvt.xu.f.v     v20, v1
    vfcvt.x.f.v      v21, v2
    vfcvt.rtz.xu.f.v v22, v1
    vfcvt.rtz.x.f.v  v23, v2
    vfcvt.f.xu.v     v24, v20
    vfcvt.f.x.v      v25, v21

    # Widening conversions (SEW=32 -> 64, LMUL=1 -> EMUL=2): 7 tags
    vfwcvt.xu.f.v     v26, v1
    vfwcvt.x.f.v      v28, v2
    vfwcvt.rtz.xu.f.v v26, v1, v0.t
    vfwcvt.rtz.x.f.v  v28, v2
    vfwcvt.f.xu.v     v26, v20
    vfwcvt.f.x.v      v28, v21
    vfwcvt.f.f.v      v30, v1

    # Narrowing conversions (SEW=32 from 64, LMUL=1, vs2 EMUL=2): 8 tags
    vfncvt.xu.f.w     v20, v4
    vfncvt.x.f.w      v21, v6
    vfncvt.rtz.xu.f.w v22, v4
    vfncvt.rtz.x.f.w  v23, v6
    vfncvt.f.xu.w     v24, v26
    vfncvt.f.x.w      v25, v28
    vfncvt.f.f.w      v24, v30
    vfncvt.rod.f.f.w  v25, v30, v0.t

    # Also test SEW=16 -> 32 widening int->FP and SEW=32 -> 16 narrowing FP->int (saturating i16/u16)
    vsetivli t1, 8, e16, m1, ta, ma
    li s4, -42
    vmv.v.x v1, s4
    vfwcvt.f.x.v  v4, v1
    vfwcvt.f.xu.v v6, v1
    vfncvt.x.f.w  v2, v4
    vfncvt.xu.f.w v3, v6

    # ============================================================
    # 3. FP Reductions (6 tags): LMUL=1, LMUL=2, masked, vl=0
    # ============================================================
    vsetivli t1, 8, e32, m2, ta, ma
    li s5, 0x3f800000      # 1.0f32
    li s6, 0x40400000      # 3.0f32
    fmv.w.x f4, s5
    fmv.w.x f5, s6
    vfmv.v.f v2, f4        # [1.0 x 8] across v2, v3
    vfmv.s.f v1, f5        # init = 3.0f32
    li s7, 0x55
    vmv.s.x v0, s7

    vfredosum.vs  v8, v2, v1
    vfredusum.vs  v9, v2, v1
    vfredmax.vs   v10, v2, v1
    vfredmin.vs   v11, v2, v1
    vfredosum.vs  v12, v2, v1, v0.t

    # Widening FP reductions (FP32 -> FP64, LMUL=2, vl=8)
    vsetivli t1, 1, e32, m1, ta, ma
    vfwcvt.f.f.v  v14, v1  # scalar init 3.0f64 in v14[0]
    vsetivli t1, 8, e32, m2, ta, ma
    vfwredosum.vs v16, v2, v14
    vfwredusum.vs v17, v2, v14

    # vl=0 FP reduction must leave vd unchanged
    vsetivli t1, 0, e32, m1, ta, ma
    vfredosum.vs v8, v2, v1

    csrr a0, fflags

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
