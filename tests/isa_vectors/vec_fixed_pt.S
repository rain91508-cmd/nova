.section .text.init
.globl _start
_start:
    # Enable mstatus.VS = Initial (01 << 9 = 0x200)
    li t0, 0x200
    csrs mstatus, t0

    # ============================================================
    # 1. SEW=8, LMUL=1 (vl=16): saturating add/sub (.vv, .vx, .vi) + vxsat sticky check
    # ============================================================
    vsetivli t1, 16, e8, m1, ta, ma
    csrwi vxsat, 0
    csrwi vxrm, 0

    li s0, 200
    li s1, 100
    li s2, 120
    li s3, -100
    li s4, 15
    vmv.v.x v1, s0
    vmv.v.x v2, s1
    vmv.v.x v3, s2
    vmv.v.x v4, s3

    # Unsigned saturating add (200+100 -> 255, sets vxsat=1)
    vsaddu.vv v5, v1, v2
    csrr a0, vxsat
    csrwi vxsat, 0

    # No saturation case (100+15 -> 115, vxsat stays 0)
    vsaddu.vi v6, v2, 15
    csrr a1, vxsat

    # Signed saturating add (120+100 -> 127, sets vxsat=1; -100+(-100) -> -128)
    vsadd.vv v7, v3, v2
    csrr a2, vxsat
    csrwi vxsat, 0
    vsadd.vx v8, v4, s3
    vsadd.vi v9, v4, -16
    csrr a3, vxsat
    csrwi vxsat, 0

    # Unsigned & signed saturating sub
    vssubu.vv v10, v2, v1
    csrr a4, vxsat
    csrwi vxsat, 0
    vssubu.vx v11, v2, s0
    vssub.vv  v12, v3, v4
    vssub.vx  v13, v4, s2
    csrr a5, vxsat
    csrwi vxsat, 0

    # ============================================================
    # 2. Averaging add/sub (vaaddu/vaadd/vasubu/vasub) across all 4 vxrm modes
    # ============================================================
    vsetivli t1, 8, e16, m1, ta, ma
    li s0, 5
    li s1, 2
    li s2, -3
    vmv.v.x v1, s0
    vmv.v.x v2, s1
    vmv.v.x v3, s2

    # vxrm = 0 (rnu)
    csrwi vxrm, 0
    vaaddu.vv v4, v1, v2
    vaaddu.vx v5, v1, s1
    vaadd.vv  v6, v1, v3
    vaadd.vx  v7, v1, s2
    vasubu.vv v8, v1, v2
    vasubu.vx v9, v1, s1
    vasub.vv  v10, v1, v3
    vasub.vx  v11, v1, s2

    # vxrm = 1 (rne)
    csrwi vxrm, 1
    vaaddu.vv v12, v1, v2
    vaadd.vv  v13, v1, v3
    vasubu.vv v14, v1, v2
    vasub.vv  v15, v1, v3

    # vxrm = 2 (rdn)
    csrwi vxrm, 2
    vaaddu.vv v16, v1, v2
    vasub.vv  v17, v1, v3

    # vxrm = 3 (rod)
    csrwi vxrm, 3
    vaaddu.vv v18, v1, v2
    vasub.vv  v19, v1, v3

    # ============================================================
    # 3. Scaling shifts (vssrl/vssra .vv/.vx/.vi) & fractional mul (vsmul)
    # ============================================================
    vsetivli t1, 4, e32, m1, ta, ma
    li s0, 0x00000015
    li s1, -21
    li s2, 2
    li s3, 0x80000000
    vmv.v.x v1, s0
    vmv.v.x v2, s1
    vmv.v.x v3, s2
    vmv.v.x v4, s3

    csrwi vxrm, 0
    vssrl.vv v5, v1, v3
    vssrl.vx v6, v1, s2
    vssrl.vi v7, v1, 2
    vssra.vv v8, v2, v3
    vssra.vx v9, v2, s2
    vssra.vi v10, v2, 2

    csrwi vxrm, 1
    vssrl.vi v11, v1, 2
    vssra.vi v12, v2, 2

    # vsmul: normal + INT32_MIN * INT32_MIN saturation
    csrwi vxsat, 0
    vsmul.vv v13, v1, v2
    vsmul.vx v14, v1, s1
    csrr a6, vxsat
    vsmul.vv v15, v4, v4
    csrr a7, vxsat
    csrwi vxsat, 0
    vsmul.vx v16, v4, s3
    csrr t2, vcsr

    # ============================================================
    # 4. LMUL=2, SEW=32 (vl=8): saturating + scaling shift + masked
    # ============================================================
    vsetivli t1, 8, e32, m2, ta, ma
    csrwi vxsat, 0
    csrwi vxrm, 0
    li s5, 0x55
    vmv.s.x v0, s5
    li s6, 0x7FFFFFF0
    li s7, 0x100
    vmv.v.x v2, s6
    vmv.v.x v4, s7
    vsadd.vv v6, v2, v4, v0.t
    vaaddu.vv v8, v2, v4
    vssra.vi v10, v2, 3
    csrr t3, vxsat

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
