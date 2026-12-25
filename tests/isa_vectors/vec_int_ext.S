.section .text.init
.globl _start
_start:
    # Enable mstatus.VS = Initial (01 << 9 = 0x200)
    li t0, 0x200
    csrs mstatus, t0

    # ============================================================
    # 1. SEW=32, LMUL=1 (vl=4): vadc/vsbc, vmadc/vmsbc, vmacc*, vdiv*/vrem*
    # ============================================================
    vsetivli t1, 4, e32, m1, ta, ma
    li s0, 0xFFFFFFFF
    li s1, 1
    li s2, 5
    li s3, 0x80000000
    li s4, -1
    li s5, 7

    # Carry-in mask in v0 = 0b0101 (5)
    vmv.s.x v0, s2
    vmv.v.x v1, s0
    vmv.v.x v2, s1

    # vadc / vsbc
    vadc.vvm v3, v1, v2, v0
    vadc.vxm v4, v1, s1, v0
    vadc.vim v5, v1, 1, v0
    vsbc.vvm v6, v2, v1, v0
    vsbc.vxm v7, v2, s0, v0

    # vmadc / vmsbc (with and without carry-in)
    vmadc.vvm v8, v1, v2, v0
    vmadc.vxm v9, v1, s1, v0
    vmadc.vim v10, v1, 1, v0
    vmadc.vv  v11, v1, v2
    vmadc.vx  v12, v1, s1
    vmadc.vi  v13, v1, 0
    vmsbc.vvm v14, v2, v1, v0
    vmsbc.vxm v15, v2, s0, v0
    vmsbc.vv  v16, v2, v1
    vmsbc.vx  v17, v2, s0

    # Multiply-add: vmacc, vnmsac, vmadd, vnmsub (.vv and .vx, unmasked & masked)
    vmv.v.i v18, 10
    vmv.v.i v19, 3
    vmv.v.i v20, 4
    vmacc.vv  v18, v19, v20
    vnmsac.vv v18, v19, v20
    vmadd.vv  v18, v19, v20
    vnmsub.vv v18, v19, v20
    vmacc.vx  v18, s5, v20, v0.t
    vnmsac.vx v18, s5, v20
    vmadd.vx  v18, s5, v20
    vnmsub.vx v18, s5, v20

    # Div/Rem (.vv and .vx): normal, div-by-zero, and INT_MIN / -1 overflow
    vmv.v.x v21, s3
    vmv.v.x v22, s4
    vmv.v.i v23, 0
    vdivu.vv v24, v21, v22
    vdiv.vv  v25, v21, v22
    vremu.vv v26, v21, v22
    vrem.vv  v27, v21, v22
    vdivu.vx v28, v21, s5
    vdiv.vx  v29, v21, s5
    vremu.vx v30, v21, s5
    vrem.vx  v31, v21, s5
    # div by zero
    vdivu.vv v24, v21, v23
    vdiv.vv  v25, v21, v23
    vremu.vv v26, v21, v23
    vrem.vv  v27, v21, v23

    # Whole-register moves (vmv1r.v, vmv2r.v, vmv4r.v)
    vmv1r.v v1, v18
    vmv2r.v v2, v24
    vmv4r.v v4, v28

    # ============================================================
    # 2. LMUL=2, SEW=32 (vl=8): carry-out chaining, vmacc, vdiv, vmv2r.v
    # ============================================================
    vsetivli t1, 8, e32, m2, ta, ma
    li s6, 0x55
    vmv.s.x v0, s6
    vmv.v.x v2, s0
    vmv.v.i v4, 1
    vadc.vvm  v6, v2, v4, v0
    vmadc.vvm v8, v2, v4, v0
    vmacc.vv  v6, v2, v4
    vdiv.vx   v10, v6, s5
    vmv2r.v   v12, v10

    # ============================================================
    # 3. SEW=8 & SEW=64 edge cases (INT8_MIN/-1, INT64_MIN/-1)
    # ============================================================
    vsetivli t1, 16, e8, m1, ta, ma
    li s7, -128
    vmv.v.x v1, s7
    vmv.v.i v2, -1
    vdiv.vv v3, v1, v2
    vrem.vv v4, v1, v2
    vmv.x.s a0, v3

    vsetivli t1, 2, e64, m1, ta, ma
    li s7, 1
    slli s7, s7, 63
    vmv.v.x v5, s7
    vmv.v.i v6, -1
    vdiv.vv v7, v5, v6
    vrem.vv v8, v5, v6
    vmv.x.s a1, v7

    # Whole-register move with vl=0 still copies full register
    vsetivli t1, 0, e64, m1, ta, ma
    vmv1r.v v9, v7
    vmv.x.s a2, v9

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
