//! Tests for Nova's upstream RISC-V Sail co-simulation driver (`src/tb/sail-cosim.rs`).
//!
//! Covers:
//! 1. JSONL and text trace parsing (GPR, FPR, CSR, mem writes, traps).
//! 2. Provenance guard rejecting Nova's in-tree codegen Sail fork paths.
//! 3. Pure architectural helpers (ADR-0012 NOP predicate, M3/P19 CSR views,
//!    P25 trap cause mapping, M14 counter read & ALU source taint).
//! 4. End-to-end lockstep `O3CoreBareMetalTb` runs:
//!    - Multi-wide batch retirement + store byte-lane stream + exit-cell exclusion
//!    - D11/D12 true-NOP absorption
//!    - Register-write mismatch detection (raw 64-bit sign-extended `lui`)
//!    - Store byte-lane data mismatch detection.

use std::path::{Path, PathBuf};

use nova::tb::bare_metal_tb::{build_minimal_elf, BareMetalConfig, O3CoreBareMetalTb};
use nova::tb::sail_cosim::{
    adr0012_nop_eligible, arch_trap_cause, counter_read_rd, int_value_sources, is_counter_csr,
    is_fetch_fault_code, load_sail_trace, mask_encoding, norm_pa, parse_sail_trace_line, parse_sail_trace_lines,
    run_cosim_with_sail_events, sstatus_read_view, validate_upstream_sail_bin, view_value,
    CosimVerdict, SailCommitEvent, SailCosimConfig, SailMemWrite, SailRegWrite, CSR_FCSR,
    CSR_FFLAGS, CSR_FRM, CSR_SSTATUS,
};

const NOP: u32 = 0x0000_0013;

fn addi(rd: u32, rs1: u32, imm: i32) -> u32 {
    (((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (rd << 7) | 0x13
}

fn lui(rd: u32, upper20: u32) -> u32 {
    (upper20 << 12) | (rd << 7) | 0x37
}

fn sd(rs2: u32, rs1: u32, imm: i32) -> u32 {
    let u = (imm as u32) & 0xFFF;
    let hi = (u >> 5) & 0x7F;
    let lo = u & 0x1F;
    (hi << 25) | (rs2 << 20) | (rs1 << 15) | (3 << 12) | (lo << 7) | 0x23
}

fn words_to_bytes(words: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(words.len() * 4);
    for &w in words {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

fn run_on_large_stack<F: FnOnce() + Send + 'static>(f: F) {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(f)
        .expect("spawn cosim test thread")
        .join()
        .expect("cosim test thread panicked");
}

#[test]
fn test_parse_sail_jsonl_and_text_events() {
    let j = parse_sail_trace_line(
        r#"{"pc":"0x80000000","insn":"0x00a00093","priv":3,"reg_writes":[{"kind":0,"reg":1,"val":"0xa"},{"kind":1,"reg":2,"val":"0x3ff0000000000000"}],"csr_writes":[{"csr":"0x001","val":"0x1"}],"mem_writes":[{"pa":"0x80002000","size":8,"data":"0xdeadbeef"}]}"#,
    )
    .expect("jsonl event");
    assert_eq!(j.pc, 0x8000_0000);
    assert_eq!(j.insn, 0x00a0_0093);
    assert_eq!(j.insn_len, 4);
    assert_eq!(j.priv_level, 3);
    assert_eq!(j.reg_writes.len(), 2);
    assert_eq!(j.reg_writes[0], SailRegWrite { kind: 0, reg: 1, val: 10, vec_val: 10 });
    assert_eq!(
        j.reg_writes[1],
        SailRegWrite {
            kind: 1,
            reg: 2,
            val: 0x3ff0_0000_0000_0000,
                vec_val: 0x3ff0_0000_0000_0000,
        }
    );
    assert_eq!(j.csr_writes.len(), 1);
    assert_eq!(j.csr_writes[0].csr_num, CSR_FFLAGS);
    assert_eq!(j.csr_writes[0].val, 1);
    assert_eq!(
        j.mem_writes[0],
        SailMemWrite {
            pa: 0x8000_2000,
            size: 8,
            data: 0xdead_beef
        }
    );

    let t = parse_sail_trace_line(
        "0x80000004: insn=0x02008113 x2 <- 0x2a f3 <- 0x4000000000000000 csr[0x300] <- 0x1800 mem[0x80002000](8B) <- 0x2a",
    )
    .expect("text event");
    assert_eq!(t.pc, 0x8000_0004);
    assert_eq!(t.reg_writes.len(), 2);
    assert_eq!(t.reg_writes[0], SailRegWrite { kind: 0, reg: 2, val: 0x2a, vec_val: 0x2a });
    assert_eq!(
        t.reg_writes[1],
        SailRegWrite {
            kind: 1,
            reg: 3,
            val: 0x4000_0000_0000_0000,
                vec_val: 0x4000_0000_0000_0000,
        }
    );
    assert_eq!(t.csr_writes.len(), 1);
    assert_eq!(t.csr_writes[0].csr_num, 0x300);
    assert_eq!(t.csr_writes[0].val, 0x1800);
    assert_eq!(t.mem_writes[0].pa, 0x8000_2000);
    assert_eq!(t.mem_writes[0].size, 8);
    assert_eq!(t.mem_writes[0].data, 0x2a);
}

#[test]
fn test_upstream_sail_provenance_and_helpers() {
    assert!(validate_upstream_sail_bin(Path::new("/workspace/sail-riscv/build/sail_riscv_sim")).is_ok());
    assert!(validate_upstream_sail_bin(Path::new("/workspace/nova/sail/c_emulator/sail_riscv_sim")).is_err());
    assert!(validate_upstream_sail_bin(Path::new("/workspace/nova/tools/sail-rust/bin/sail")).is_err());
    assert!(validate_upstream_sail_bin(Path::new("/tmp/pyisa_sim")).is_err());

    // Masking & normalization
    assert_eq!(norm_pa(0xffff_ffff_8000_1000), 0x8000_1000);
    assert_eq!(mask_encoding(0x1234_0001, 2), 0x0001);
    assert_eq!(mask_encoding(0x1234_0013, 4), 0x1234_0013);

    // P25 trap causes & fetch-fault codes
    assert_eq!(arch_trap_cause(0x100), 0);
    assert_eq!(arch_trap_cause(0xFF), 0x13);
    assert_eq!(arch_trap_cause(2), 2);
    assert!(is_fetch_fault_code(0x00C));
    assert!(!is_fetch_fault_code(2));

    // M1 counter CSRs & M14 taint
    assert!(is_counter_csr(0xC00)); // cycle
    assert!(is_counter_csr(0xB02)); // minstret
    assert!(!is_counter_csr(0x300)); // mstatus
    // csrr x5, cycle (0xC00022F3)
    assert_eq!(counter_read_rd(0xC000_22F3, 4), Some(5));
    assert_eq!(counter_read_rd(addi(5, 0, 1), 4), None);
    assert_eq!(int_value_sources(addi(2, 1, 35), 4), [Some(1), None]);

    // M3 / P19 CSR views
    assert_eq!(view_value(CSR_FFLAGS, 0xFF), 0x1F);
    assert_eq!(view_value(CSR_FRM, 0xFF), 0x07);
    assert_eq!(view_value(CSR_FCSR, 0x1FF), 0xFF);
    // FS == Dirty (0x6000) sets SD bit 63; XS (0x18000) forced to 0.
    let sstat = sstatus_read_view(0x6000 | 0x18000 | 0x2);
    assert_eq!(sstat & (1u64 << 63), 1u64 << 63);
    assert_eq!(sstat & 0x18000, 0);
    assert_eq!(view_value(CSR_SSTATUS, 0x6000), sstatus_read_view(0x6000));

    // D11/D12 ADR-0012 NOP predicate
    assert!(adr0012_nop_eligible(NOP, 4));
    assert!(adr0012_nop_eligible(0x0001, 2)); // c.nop / c.addi x0, 0
    assert!(!adr0012_nop_eligible(addi(1, 0, 1), 4)); // writes x1
}

#[test]
fn test_nova_sail_cosim_green_store_lanes_and_nop_absorption() {
    run_on_large_stack(|| {
        // Program:
        //   0x00: addi x1, x0, 7
        //   0x04: addi x2, x1, 35          -> x2 = 42
        //   0x08: lui  x3, 0x80002         -> x3 = 0xffffffff80002000 (scratch)
        //   0x0c: sd   x2, 0(x3)           -> mem[0x80002000] = 42 (checked via byte lanes)
        //   0x10: lui  x10, 0x80001        -> x10 = 0xffffffff80001000 (exit_addr)
        //   0x14: sd   x2, 0(x10)          -> magic exit store (excluded from lane stream)
        let prog = [
            addi(1, 0, 7),
            addi(2, 1, 35),
            lui(3, 0x80002),
            sd(2, 3, 0),
            lui(10, 0x80001),
            sd(2, 10, 0),
            NOP,
            NOP,
            NOP,
            NOP,
        ];
        let bytes = words_to_bytes(&prog);
        let elf = build_minimal_elf(0x8000_0000, &[(0x8000_0000, &bytes, bytes.len())]);

        // Include a synthetic true-NOP Sail event before 0x8000_0008 to exercise D11/D12 absorption.
        let trace_path = std::env::temp_dir().join("nova_sail-cosim_green.jsonl");
        let jsonl = format!(
            concat!(
                "{{\"pc\":\"0x80000000\",\"insn\":\"{:#x}\",\"priv\":3,\"reg_writes\":[{{\"kind\":0,\"reg\":1,\"val\":\"0x7\"}}]}}\n",
                "{{\"pc\":\"0x80000004\",\"insn\":\"{:#x}\",\"priv\":3,\"reg_writes\":[{{\"kind\":0,\"reg\":2,\"val\":\"0x2a\"}}]}}\n",
                "{{\"pc\":\"0x80000006\",\"next_pc\":\"0x8000000a\",\"insn\":\"0x00000013\",\"priv\":3}}\n",
                "{{\"pc\":\"0x80000008\",\"insn\":\"{:#x}\",\"priv\":3,\"reg_writes\":[{{\"kind\":0,\"reg\":3,\"val\":\"0xffffffff80002000\"}}]}}\n",
                "{{\"pc\":\"0x8000000c\",\"insn\":\"{:#x}\",\"priv\":3,\"mem_writes\":[{{\"pa\":\"0x80002000\",\"size\":8,\"data\":\"0x2a\"}}]}}\n",
                "{{\"pc\":\"0x80000010\",\"insn\":\"{:#x}\",\"priv\":3,\"reg_writes\":[{{\"kind\":0,\"reg\":10,\"val\":\"0xffffffff80001000\"}}]}}\n",
                "{{\"pc\":\"0x80000014\",\"insn\":\"{:#x}\",\"priv\":3,\"mem_writes\":[{{\"pa\":\"0x80001000\",\"size\":8,\"data\":\"0x2a\"}}]}}\n",
            ),
            prog[0], prog[1], prog[2], prog[3], prog[4], prog[5]
        );
        std::fs::write(&trace_path, jsonl).unwrap();
        let events = load_sail_trace(&trace_path).unwrap();
        let _ = std::fs::remove_file(&trace_path);

        let mut tb = O3CoreBareMetalTb::new(BareMetalConfig {
            max_cycles: 200,
            ..Default::default()
        });
        tb.load_elf_bytes(&elf).unwrap();
        let mut cfg = SailCosimConfig::from_env_or_default(PathBuf::from("/bin/true"));
        cfg.strict_insn = true;
        cfg.strict_mem_writes = true;

        let res = run_cosim_with_sail_events(&mut tb, &cfg, &events);
        assert_eq!(res.verdict, CosimVerdict::Green, "report:\n{}", res.report);
        assert!(res.halted);
        assert_eq!(res.exit_code, Some(42));
        assert_eq!(res.compared_steps, 6);
        assert!(res.cycles > 0);
        assert!(res.instructions > 0);
        assert_eq!(res.cycles, tb.cycles);
        assert_eq!(res.instructions, tb.committed_inst_count());
        assert_eq!(res.nop_absorbed, 1);
        assert_eq!(res.lanes_matched, 8);
        assert!(res.mismatches.is_empty(), "unexpected mismatches: {:?}", res.mismatches);
    });
}

#[test]
fn test_nova_sail_cosim_detects_reg_and_store_lane_mismatches() {
    run_on_large_stack(|| {
        let prog = [
            addi(1, 0, 7),
            lui(3, 0x80002),
            sd(1, 3, 0),
            lui(10, 0x80001),
            sd(1, 10, 0),
            NOP,
            NOP,
            NOP,
            NOP,
        ];
        let bytes = words_to_bytes(&prog);
        let elf = build_minimal_elf(0x8000_0000, &[(0x8000_0000, &bytes, bytes.len())]);

        // Deliberately inject:
        //  - wrong x1 value (0x99 instead of 0x7)
        //  - wrong store data byte (0x55 instead of 0x7)
        let events = vec![
            SailCommitEvent {
                pc: 0x8000_0000,
                next_pc: None,
                insn: prog[0],
                insn_len: 4,
                priv_level: 3,
                trapped: false,
                cause: 0,
                tval: 0,
                tval2: 0,
                tinst: 0,
                reg_writes: vec![SailRegWrite {
                    kind: 0,
                    reg: 1,
                    val: 0x99,
                    vec_val: 0,
                }],
                csr_writes: Vec::new(),
                mem_writes: Vec::new(),
            },
            SailCommitEvent {
                pc: 0x8000_0004,
                next_pc: None,
                insn: prog[1],
                insn_len: 4,
                priv_level: 3,
                trapped: false,
                cause: 0,
                tval: 0,
                tval2: 0,
                tinst: 0,
                reg_writes: vec![SailRegWrite {
                    kind: 0,
                    reg: 3,
                    val: 0xffff_ffff_8000_2000,
                    vec_val: 0,
                }],
                csr_writes: Vec::new(),
                mem_writes: Vec::new(),
            },
            SailCommitEvent {
                pc: 0x8000_0008,
                next_pc: None,
                insn: prog[2],
                insn_len: 4,
                priv_level: 3,
                trapped: false,
                cause: 0,
                tval: 0,
                tval2: 0,
                tinst: 0,
                reg_writes: Vec::new(),
                csr_writes: Vec::new(),
                mem_writes: vec![SailMemWrite {
                    pa: 0x8000_2000,
                    size: 8,
                    data: 0x55,
                }],
            },
            SailCommitEvent {
                pc: 0x8000_000c,
                next_pc: None,
                insn: prog[3],
                insn_len: 4,
                priv_level: 3,
                trapped: false,
                cause: 0,
                tval: 0,
                tval2: 0,
                tinst: 0,
                reg_writes: vec![SailRegWrite {
                    kind: 0,
                    reg: 10,
                    val: 0xffff_ffff_8000_1000,
                    vec_val: 0,
                }],
                csr_writes: Vec::new(),
                mem_writes: Vec::new(),
            },
            SailCommitEvent {
                pc: 0x8000_0010,
                next_pc: None,
                insn: prog[4],
                insn_len: 4,
                priv_level: 3,
                trapped: false,
                cause: 0,
                tval: 0,
                tval2: 0,
                tinst: 0,
                reg_writes: Vec::new(),
                csr_writes: Vec::new(),
                mem_writes: vec![SailMemWrite {
                    pa: 0x8000_1000,
                    size: 8,
                    data: 0x7,
                }],
            },
        ];

        let mut tb = O3CoreBareMetalTb::new(BareMetalConfig {
            max_cycles: 200,
            ..Default::default()
        });
        tb.load_elf_bytes(&elf).unwrap();
        let cfg = SailCosimConfig::from_env_or_default(PathBuf::from("/bin/true"));
        let res = run_cosim_with_sail_events(&mut tb, &cfg, &events);
        assert_eq!(res.verdict, CosimVerdict::Mismatch);
        assert_eq!(res.cycles, tb.cycles);
        assert_eq!(res.instructions, tb.committed_inst_count());
        assert!(res.mismatches.iter().any(|m| m.field == "x1"));
        assert!(
            res.mismatches
                .iter()
                .any(|m| m.field.starts_with("store-stream:")),
            "expected store-stream mismatch, got: {:?}",
            res.mismatches
        );
    });
}

#[test]
fn test_parse_upstream_sail_multiline_trace() {
    let log = [
        "[0] [M]: 0x0000000080000000 (0x00700093) addi x1, x0, 7",
        "x1 <- 0x0000000000000007",
        "",
        "[1] [M]: 0x0000000080000004 (0x0011B023) sd x1, 0(x3)",
        "mem[W,0x0000000080002000] <- 0x0000000000000007",
        "mem[R,0x0000000080002000] -> 0x0000000000000007",
        "",
        "[2] [M]: 0x0000000080000008 (0x00000073) ecall",
        "trapping from M to M to handle E_M_EnvCall",
        "CSR mepc (0x341) <- 0x0000000080000008",
        "CSR mcause (0x342) <- 0x000000000000000B",
        "CSR mtval (0x343) <- 0x0000000000000000",
        "CSR mstatus (0x300) -> 0x0000000A00000000",
    ];
    let evs = parse_sail_trace_lines(log);
    assert_eq!(evs.len(), 3);
    assert_eq!(evs[0].pc, 0x8000_0000);
    assert_eq!(evs[0].insn, 0x0070_0093);
    assert_eq!(evs[0].insn_len, 4);
    assert_eq!(evs[0].priv_level, 3);
    assert_eq!(evs[0].reg_writes, vec![SailRegWrite { kind: 0, reg: 1, val: 7, vec_val: 7 }]);

    assert_eq!(evs[1].pc, 0x8000_0004);
    assert_eq!(
        evs[1].mem_writes,
        vec![SailMemWrite {
            pa: 0x8000_2000,
            size: 8,
            data: 7
        }]
    );

    assert_eq!(evs[2].pc, 0x8000_0008);
    assert!(evs[2].trapped);
    assert_eq!(evs[2].cause, 11);
    assert_eq!(evs[2].tval, 0);
    assert_eq!(evs[2].csr_writes.len(), 3);
}
