.section .text.init
.globl _start
_start:
    # Enable mstatus.VS = Initial (01 << 9 = 0x200)
    li t0, 0x200
    csrs mstatus, t0

    # ============================================================
    # 1. SEW=32, LMUL=1, vl=4: vsetivli, vmv.v.*, vadd/vsub/vrsub,
    #    logic, shifts, min/max, mul*, vmv.s.x, vmv.x.s
    # ============================================================
    vsetivli t1, 4, e32, m1, ta, ma
    li s0, 0x12345678
    li s1, -7
    vmv.v.x v1, s0
    vmv.v.x v2, s1
    vmv.v.i v3, -5
    vmv.v.v v4, v1

    vadd.vv v5, v1, v2
    vadd.vx v6, v1, s1
    vadd.vi v7, v2, 11
    vsub.vv v8, v1, v2
    vsub.vx v9, v1, s1
    vrsub.vx v10, v2, s0
    vrsub.vi v11, v3, 15

    vand.vv v12, v1, v2
    vand.vx v13, v1, s1
    vand.vi v14, v1, 15
    vor.vv  v15, v1, v2
    vor.vx  v16, v2, s0
    vor.vi  v17, v3, 7
    vxor.vv v18, v1, v2
    vxor.vx v19, v1, s1
    vxor.vi v20, v2, -1

    li s2, 3
    vmv.v.i v21, 2
    vsll.vv v22, v1, v21
    vsll.vx v23, v1, s2
    vsll.vi v24, v1, 5
    vsrl.vv v25, v2, v21
    vsrl.vx v26, v2, s2
    vsrl.vi v27, v2, 4
    vsra.vv v28, v2, v21
    vsra.vx v29, v2, s2
    vsra.vi v30, v2, 4

    vminu.vv v4, v1, v2
    vminu.vx v5, v1, s1
    vmin.vv  v6, v1, v2
    vmin.vx  v7, v1, s1
    vmaxu.vv v8, v1, v2
    vmaxu.vx v9, v1, s1
    vmax.vv  v10, v1, v2
    vmax.vx  v11, v1, s1

    vmul.vv    v12, v1, v2
    vmul.vx    v13, v1, s1
    vmulh.vv   v14, v1, v2
    vmulh.vx   v15, v1, s1
    vmulhu.vv  v16, v1, v2
    vmulhu.vx  v17, v1, s1
    vmulhsu.vv v18, v2, v1
    vmulhsu.vx v19, v2, s0

    # vmv.s.x & vmv.x.s (verify sign-extension on negative 32-bit element)
    li s3, 0x80000042
    vmv.s.x v20, s3
    vmv.x.s a0, v20
    vmv.x.s a1, v12

    # ============================================================
    # 2. Comparisons & Masked Execution + vmerge + Partial vl
    # ============================================================
    # Build mask in v0 via compare (SEW=32, vl=4): v0 = 0b0101 (5)
    li s4, 5
    vmv.s.x v0, s4

    # Masked vadd.vv / vsub.vx / vmerge.{vvm,vxm,vim}
    vmv.v.i v21, 10
    vmv.v.i v22, 3
    vmv.v.i v23, -1
    vadd.vv v23, v21, v22, v0.t
    vsub.vx v23, v21, s2, v0.t
    vmerge.vvm v24, v21, v22, v0
    vmerge.vxm v25, v21, s2, v0
    vmerge.vim v26, v21, -8, v0

    # Compares (unmasked and masked)
    vmseq.vv  v27, v23, v24
    vmseq.vx  v28, v21, s2
    vmseq.vi  v29, v21, 10
    vmsne.vv  v30, v23, v24, v0.t
    vmsne.vx  v31, v21, s2
    vmsne.vi  v27, v21, 10
    vmsltu.vv v28, v1, v2
    vmsltu.vx v29, v1, s1
    vmslt.vv  v30, v2, v1
    vmslt.vx  v31, v2, s0
    vmsleu.vv v27, v1, v2
    vmsleu.vx v28, v1, s1
    vmsleu.vi v29, v3, -5
    vmsle.vv  v30, v2, v1
    vmsle.vx  v31, v2, s1
    vmsle.vi  v27, v3, -5
    vmsgtu.vx v28, v2, s0
    vmsgtu.vi v29, v2, 3
    vmsgt.vx  v30, v1, s1
    vmsgt.vi  v31, v3, -6

    # Partial vl=2 via vsetvli (tail elements must stay undisturbed)
    li t2, 2
    vsetvli t3, t2, e32, m1, tu, mu
    vmv.v.i v1, 7
    vadd.vi v23, v1, 1

    # ============================================================
    # 3. SEW=8 (vl=16), SEW=16 (vl=8), SEW=64 (vl=2) + vsetvl
    # ============================================================
    # SEW=8 via vsetvli x0, x0 (or rs1=x0, rd!=x0 -> VLMAX=16)
    vsetvli t4, zero, e8, m1, ta, ma
    li s5, 0xAB
    vmv.v.x v1, s5
    vmv.v.i v2, 5
    vadd.vv v3, v1, v2
    vsra.vi v4, v1, 2
    vmulh.vv v5, v1, v2
    vmv.x.s a2, v3

    # SEW=16 via vsetvl (vtype = e16, m1, ta, ma = 0xC8)
    li t5, 8
    li t6, 0xC8
    vsetvl t4, t5, t6
    li s6, 0x8001
    vmv.v.x v6, s6
    vmv.v.i v7, 3
    vsub.vv v8, v6, v7
    vmulhu.vv v9, v6, v7
    vmv.x.s a3, v8

    # SEW=64 via vsetivli (vl=2)
    vsetivli t4, 2, e64, m1, ta, ma
    li s6, 0x0123456789ABCDEF
    li s7, -123456789
    vmv.v.x v10, s6
    vmv.v.x v11, s7
    vadd.vv v12, v10, v11
    vmulh.vv v13, v10, v11
    vmulhsu.vv v14, v11, v10
    vsra.vi v15, v11, 7
    vmv.x.s a4, v12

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
