.section .text.init
.globl _start
_start:
    # Enable mstatus.VS = Initial (01 << 9 = 0x200)
    li t0, 0x200
    csrs mstatus, t0

    # ============================================================
    # 1. LMUL=2, SEW=32 (vl=8): vadd.vv, vsub.vx, vmul.vv, masked v0.t, vmerge
    # ============================================================
    vsetivli t1, 8, e32, m2, ta, ma
    vmv.v.i v0, 5
    vmv.v.i v2, 10
    vmv.v.i v4, 3
    vadd.vv v6, v2, v4
    li s0, -2
    vsub.vx v8, v6, s0
    vmul.vv v10, v2, v4
    vmseq.vi v0, v4, 3
    vadd.vv v12, v2, v4, v0.t
    vmerge.vvm v14, v2, v4, v0

    # ============================================================
    # 2. LMUL=4, SEW=16 (vl=31): vadd.vv, vsub.vv, vmseq.vv
    # ============================================================
    li t2, 31
    vsetvli t1, t2, e16, m4, ta, ma
    vmv.v.i v0, 1
    vmv.v.i v4, 7
    vmv.v.i v8, 2
    vadd.vv v12, v4, v8
    vsub.vv v16, v12, v4
    vmseq.vv v0, v8, v16

    # ============================================================
    # 3. LMUL=8, SEW=8 (vl=31): vadd.vv, vxor.vi
    # ============================================================
    vsetvli t1, t2, e8, m8, ta, ma
    vmv.v.i v0, 3
    vmv.v.i v8, 4
    vadd.vv v16, v0, v8
    vxor.vi v24, v16, 1

    # ============================================================
    # 4. Fractional LMUL: mf2 (SEW=32, vl=2), mf4 (SEW=16, vl=4), mf8 (SEW=8, vl=8)
    # ============================================================
    vsetivli t1, 2, e32, mf2, ta, ma
    vmv.v.i v1, 11
    vadd.vi v2, v1, 2

    vsetivli t1, 4, e16, mf4, ta, ma
    vmv.v.i v3, 9
    li s1, -1
    vadd.vx v4, v3, s1

    vsetivli t1, 8, e8, mf8, ta, ma
    vmv.v.i v5, 6
    vadd.vi v6, v5, 3
    vmv.x.s a0, v6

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
