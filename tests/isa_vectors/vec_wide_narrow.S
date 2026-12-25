.section .text.init
.globl _start
_start:
    # Enable mstatus.VS = Initial (01 << 9 = 0x200)
    li t0, 0x200
    csrs mstatus, t0

    # ============================================================
    # 1. SEW=16, LMUL=1 (vl=8 -> EMUL_wide=2): widening add/sub/mul/macc
    # ============================================================
    vsetivli t1, 8, e16, m1, ta, ma
    li s0, 0x7FFF
    li s1, -200
    li s2, 300
    li s3, 0x55
    vmv.s.x v0, s3
    vmv.v.x v1, s0
    vmv.v.x v2, s1

    # Widening .vv and .vx (vd aligned to 2)
    vwaddu.vv v4, v1, v2
    vwadd.vv  v6, v1, v2
    vwsubu.vv v8, v1, v2
    vwsub.vv  v10, v1, v2
    vwaddu.vx v12, v1, s2
    vwadd.vx  v14, v1, s1, v0.t
    vwsubu.vx v16, v1, s2
    vwsub.vx  v18, v1, s1

    # Widening .wv and .wx (vs2 wide, vs1/rs1 narrow)
    vwaddu.wv v20, v4, v2
    vwadd.wv  v22, v6, v2
    vwsubu.wv v24, v8, v2
    vwsub.wv  v26, v10, v2
    vwaddu.wx v20, v4, s2
    vwadd.wx  v22, v6, s1
    vwsubu.wx v24, v8, s2
    vwsub.wx  v26, v10, s1

    # Widening multiply (.vv and .vx)
    vwmulu.vv  v4, v1, v2
    vwmul.vv   v6, v1, v2
    vwmulsu.vv v8, v2, v1
    vwmulu.vx  v10, v1, s2
    vwmul.vx   v12, v2, s1
    vwmulsu.vx v14, v2, s2

    # Widening multiply-add (.vv and .vx)
    vwmaccu.vv  v4, v1, v2
    vwmacc.vv   v6, v1, v2
    vwmaccsu.vv v8, v2, v1
    vwmaccu.vx  v10, s2, v1
    vwmacc.vx   v12, s1, v2
    vwmaccsu.vx v14, s1, v1
    vwmaccus.vx v16, s2, v2

    # ============================================================
    # 2. SEW=16, LMUL=1 (vl=8 -> vs2 EMUL=2): narrowing shifts & clips
    # ============================================================
    csrwi vxsat, 0
    csrwi vxrm, 0
    vmv.v.i v3, 4
    li s4, 3

    vnsrl.wv   v28, v4, v3
    vnsra.wv   v29, v6, v3
    vnsrl.wx   v30, v4, s4
    vnsra.wx   v31, v6, s4
    vnsrl.wi   v28, v4, 2
    vnsra.wi   v29, v6, 2, v0.t

    # Narrowing clips with saturation + vxrm=1 (rne)
    vnclipu.wv v28, v4, v3
    csrr a0, vxsat
    csrwi vxsat, 0
    csrwi vxrm, 1
    vnclip.wv  v29, v6, v3
    csrr a1, vxsat
    csrwi vxsat, 0
    vnclipu.wx v30, v4, s4
    vnclip.wx  v31, v6, s4
    vnclipu.wi v28, v4, 2
    vnclip.wi  v29, v6, 2
    csrr a2, vcsr

    # ============================================================
    # 3. Fractional LMUL=mf2 widening/narrowing (SEW=32, vl=2)
    # ============================================================
    vsetivli t1, 2, e32, mf2, ta, ma
    li s5, 0x70000000
    li s6, -12345
    vmv.v.x v1, s5
    vmv.v.x v2, s6
    vwadd.vv  v4, v1, v2
    vwmul.vv  v6, v1, v2
    vnsra.wi  v8, v6, 8
    vnclip.wi v9, v6, 16

    # ============================================================
    # 4. LMUL=2 widening & narrowing (SEW=8, vl=32 -> wide EMUL=4)
    # ============================================================
    li t2, 32
    vsetvli t1, t2, e8, m2, ta, ma
    li s5, 200
    li s6, -50
    vmv.v.x v2, s5
    vmv.v.x v4, s6
    vwaddu.vv v8, v2, v4
    vwmacc.vv v8, v2, v4
    vnsrl.wi  v6, v8, 4
    vnclipu.wi v12, v8, 2

    # ============================================================
    # 5. Integer extensions: vzext/vsext .vf2/.vf4/.vf8 (LMUL=1,2,4)
    # ============================================================
    # SEW=64, LMUL=1: vf2 (32->64), vf4 (16->64), vf8 (8->64)
    vsetivli t1, 2, e64, m1, ta, ma
    li s7, 0x8001FF808001FF80
    vmv.v.x v1, s7
    vzext.vf2 v2, v1
    vsext.vf2 v3, v1
    vzext.vf4 v4, v1
    vsext.vf4 v5, v1
    vzext.vf8 v6, v1
    vsext.vf8 v7, v1

    # SEW=32, LMUL=4 (vl=16): vf4 (8->32, 4 vd regs from 1 vs2 reg!)
    vsetivli t1, 16, e32, m4, ta, ma
    vzext.vf4 v16, v1
    vsext.vf4 v20, v1
    # SEW=32, LMUL=2 (vl=8): vf2 (16->32, 2 vd regs from 1 vs2 reg)
    vsetivli t1, 8, e32, m2, ta, ma
    vzext.vf2 v24, v1
    vsext.vf2 v26, v1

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
