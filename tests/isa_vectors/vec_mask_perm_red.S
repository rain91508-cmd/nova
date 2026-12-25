.section .text.init
.globl _start
_start:
    # Enable mstatus.VS = Initial (01 << 9 = 0x200)
    li t0, 0x200
    csrs mstatus, t0

    # ============================================================
    # 1. Mask logical (8), vmsbf/vmsif/vmsof (3), vcpop/vfirst (2)
    # ============================================================
    vsetivli t1, 8, e16, m1, ta, ma
    li s0, 0x5A
    li s1, 0x3C
    li s2, 0xF0
    li s3, 0x00
    vmv.s.x v0, s2
    vmv.s.x v1, s0
    vmv.s.x v2, s1
    vmv.s.x v3, s3

    vmand.mm  v4, v1, v2
    vmnand.mm v5, v1, v2
    vmandn.mm v6, v1, v2
    vmxor.mm  v7, v1, v2
    vmor.mm   v8, v1, v2
    vmnor.mm  v9, v1, v2
    vmorn.mm  v10, v1, v2
    vmxnor.mm v11, v1, v2

    # vmsbf / vmsif / vmsof (unmasked & masked)
    vmsbf.m v12, v1
    vmsif.m v13, v1
    vmsof.m v14, v1
    vmsbf.m v15, v1, v0.t
    vmsif.m v16, v1, v0.t
    vmsof.m v17, v1, v0.t

    # vcpop.m / vfirst.m (unmasked, masked, and all-zero -> -1)
    vcpop.m  a0, v1
    vcpop.m  a1, v1, v0.t
    vfirst.m a2, v1
    vfirst.m a3, v1, v0.t
    vfirst.m a4, v3

    # ============================================================
    # 2. vid.v & viota.m (LMUL=1 and LMUL=2)
    # ============================================================
    vid.v   v18
    vid.v   v19, v0.t
    viota.m v20, v1
    viota.m v21, v1, v0.t

    vsetivli t1, 16, e16, m2, ta, ma
    li s4, 0xA55A
    vmv.s.x v1, s4
    vid.v   v2
    viota.m v4, v1

    # ============================================================
    # 3. Integer reductions (10 tags): LMUL=1, LMUL=2, masked, vl=0
    # ============================================================
    vsetivli t1, 4, e32, m1, ta, ma
    vid.v v2
    vadd.vi v2, v2, 10         # [10, 11, 12, 13]
    li s5, 100
    vmv.s.x v1, s5             # scalar init = 100
    li s6, 0x5
    vmv.s.x v0, s6             # mask = 0b0101

    vredsum.vs   v3, v2, v1
    vredand.vs   v4, v2, v1
    vredor.vs    v5, v2, v1
    vredxor.vs   v6, v2, v1
    vredminu.vs  v7, v2, v1
    vredmin.vs   v8, v2, v1
    vredmaxu.vs  v9, v2, v1
    vredmax.vs   v10, v2, v1
    vredsum.vs   v11, v2, v1, v0.t

    # Widening reductions (SEW=16 -> 32, LMUL=2, vl=16)
    vsetivli t1, 16, e16, m2, ta, ma
    vid.v v12                  # [0..15] across v12, v13
    li s7, 1000
    vmv.s.x v14, s7
    vredsum.vs    v15, v12, v14
    vwredsumu.vs  v16, v12, v14
    vwredsum.vs   v17, v12, v14

    # vl=0 reduction must leave vd unchanged
    vsetivli t1, 0, e32, m1, ta, ma
    vredsum.vs v3, v2, v1

    # ============================================================
    # 4. Slides, Gather & Compress (11 tags, LMUL=1, SEW=32, vl=4)
    # ============================================================
    vsetivli t1, 4, e32, m1, ta, ma
    vid.v v2
    vadd.vi v2, v2, 1          # [1, 2, 3, 4]
    vmv.v.i v3, 7              # old_vd = [7, 7, 7, 7]
    li s0, 2
    li s1, 99
    li s2, 0x0A                # mask = 0b1010
    vmv.s.x v0, s2

    # vslideup / vslidedown (.vx and .vi)
    vslideup.vx   v3, v2, s0
    vmv.v.i       v4, 8
    vslideup.vi   v4, v2, 1, v0.t
    vslidedown.vx v5, v2, s0
    vslidedown.vi v6, v2, 1

    # vslide1up / vslide1down (.vx)
    vslide1up.vx   v7, v2, s1
    vslide1down.vx v8, v2, s1

    # vrgather (.vv, .vx, .vi) & vrgatherei16.vv
    vmv.v.i        v9, 3
    vsub.vv        v9, v9, v2          # [2, 1, 0, -1(out of range -> 0)]
    vrgather.vv    v10, v2, v9
    vrgather.vx    v11, v2, s0
    vrgather.vi    v12, v2, 3
    # Build 16-bit indices [3, 1, 2, 0] in v13 for vrgatherei16.vv
    li s3, 0x0000000200010003
    vmv.v.x        v13, s3
    vrgatherei16.vv v14, v2, v13

    # vcompress.vm (mask in v0 = 0b1010 -> selects elems 1 and 3 -> [2, 4, old, old])
    vmv.v.i      v15, -1
    vcompress.vm v15, v2, v0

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
