.section .text.init
.globl _start
_start:
    # Enable mstatus.VS = Initial (0x200)
    li t0, 0x200
    csrs mstatus, t0

    la s0, buf_a
    la s1, buf_b

    # ============================================================
    # 1. Unit-stride loads & stores (SEW=32, LMUL=1, vl=4) + masked + STLF
    # ============================================================
    vsetivli t1, 4, e32, m1, ta, ma
    vle32.v  v1, (s0)
    li t2, 10
    vadd.vx  v2, v1, t2
    vse32.v  v2, (s1)
    # Reload immediately after vector store (tests SQ->LQ ordering)
    vle32.v  v3, (s1)

    # Masked unit-stride load & store (v0 = 0b0101)
    li t3, 0x05
    vmv.s.x  v0, t3
    vle32.v  v4, (s0), v0.t
    vse32.v  v1, (s1), v0.t
    vle32.v  v5, (s1)

    # ============================================================
    # 2. Unit-stride LMUL=2 (SEW=32, vl=8) + byte/half/double EEW
    # ============================================================
    vsetivli t1, 8, e32, m2, ta, ma
    vle32.v  v6, (s0)
    vse32.v  v6, (s1)
    vle32.v  v8, (s1)

    vsetivli t1, 8, e8, m1, ta, ma
    vle8.v   v10, (s0)
    vse8.v   v10, (s1)
    vle8.v   v11, (s1)

    vsetivli t1, 4, e16, m1, ta, ma
    vle16.v  v12, (s0)
    vse16.v  v12, (s1)
    vle16.v  v13, (s1)

    vsetivli t1, 2, e64, m1, ta, ma
    vle64.v  v14, (s0)
    vse64.v  v14, (s1)
    vle64.v  v15, (s1)

    # ============================================================
    # 3. Strided load & store (vlse32.v / vsse32.v, stride = 8)
    # ============================================================
    vsetivli t1, 4, e32, m1, ta, ma
    li s2, 8
    vlse32.v v16, (s0), s2
    vsse32.v v16, (s1), s2
    vlse32.v v17, (s1), s2

    # ============================================================
    # 4. Indexed unordered & ordered load/store (vluxei32 / vloxei32 / vsuxei32 / vsoxei32)
    # ============================================================
    la s3, idx_tbl
    vle32.v    v18, (s3)        # offsets: [12, 4, 8, 0]
    vluxei32.v v19, (s0), v18
    vloxei32.v v20, (s0), v18
    vsuxei32.v v19, (s1), v18
    vle32.v    v21, (s1)
    vsoxei32.v v20, (s1), v18
    vle32.v    v22, (s1)

    # ============================================================
    # 5. Whole-register load & store (vl1re32.v, vl2re32.v, vs1r.v, vs2r.v)
    # ============================================================
    vl1re32.v v23, (s0)
    vs1r.v    v23, (s1)
    vl1re32.v v24, (s1)

    vl2re32.v v26, (s0)
    vs2r.v    v26, (s1)
    vl2re32.v v28, (s1)

    # ============================================================
    # 6. Mask load & store (vlm.v / vsm.v) + vl=0 load/store
    # ============================================================
    vsetivli t1, 16, e8, m1, ta, ma
    vlm.v    v25, (s0)
    vsm.v    v25, (s1)
    vlm.v    v30, (s1)

    vsetivli t1, 0, e32, m1, ta, ma
    vle32.v  v1, (s0)
    vse32.v  v1, (s1)

    # Exit cleanly via tohost = 1
    la t0, tohost
    li t1, 1
    sd t1, 0(t0)
1:  j 1b

.section .data
.align 4
buf_a:
    .word 0x11223344, 0x55667788, 0x99aabbcc, 0xddeeff00
    .word 0x01020304, 0x05060708, 0x090a0b0c, 0x0d0e0f10
idx_tbl:
    .word 12, 4, 8, 0
.align 4
buf_b:
    .space 64

.section .tohost, "aw", @progbits
.align 6
.globl tohost
tohost:
    .dword 0
.globl fromhost
fromhost:
    .dword 0
