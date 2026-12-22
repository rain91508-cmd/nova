# Pillar-1a differential (pruned vs original upstream)

Reference: the ORIGINAL upstream sail-riscv @63268e3e C emulator
(unrefactored). Candidate: emulator built from this `sail/` tree
(pruned model). Both run the same Nova config
(`../config/nova_rv64_v128_e64.json`) and the same ELFs; instruction,
architectural-register, CSR, memory, and exception traces plus exit
status must match exactly, and both must report SUCCESS (HTIF tohost).

Programs are hand-assembled by `gen.py` (no RISC-V toolchain needed):
8 directed (int, B/M, A, C, FD, V, CSR, dropped-extension illegal
traps) + 20 seeded-random (400 mixed ops each: int/B/M, load/store,
FD, V, CSR, branch, AMO). Each stores results to a signature buffer
and traps are recorded (mcause/mepc/mtval) by an M-mode handler.

Run:

    python3 gen.py elfs
    ./run.sh <upstream_sail_riscv_sim> <pruned_sail_riscv_sim> \
        ../config/nova_rv64_v128_e64.json elfs out

Nova-authored; no licence claim (Nova licence unchosen).
