//! Unit & end-to-end ELF integration tests for `O3CoreBareMetalTb` (ADR 0012),
//! ported from `test_o3_core_bare_metal_tb_cl.py` and `test_integration_run_elf.py`.

use nova::tb::bare_metal_tb::{
    build_minimal_elf, read_elf_entry, run_elf, BareMetalConfig, O3CoreBareMetalTb,
};

// Minimal RV64I encoders for hand-crafted bare-metal ELF programs.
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

fn ld(rd: u32, rs1: u32, imm: i32) -> u32 {
    (((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (3 << 12) | (rd << 7) | 0x03
}

fn beq(rs1: u32, rs2: u32, offset: i32) -> u32 {
    let u = offset as u32;
    let b12 = (u >> 12) & 1;
    let b11 = (u >> 11) & 1;
    let b10_5 = (u >> 5) & 0x3F;
    let b4_1 = (u >> 1) & 0xF;
    (b12 << 31) | (b10_5 << 25) | (rs2 << 20) | (rs1 << 15) | (b4_1 << 8) | (b11 << 7) | 0x63
}

fn words_to_bytes(words: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(words.len() * 4);
    for &w in words {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

/// Build an ELF that writes `code` to `exit_addr = 0x8000_1000` after `prefix` instructions.
fn make_exit_elf(prefix: &[u32], code: i32) -> Vec<u8> {
    let mut prog = prefix.to_vec();
    // x10 = 0x8000_1000 via lui x10, 0x80001
    prog.push(lui(10, 0x80001));
    // x11 = code
    prog.push(addi(11, 0, code));
    // sd x11, 0(x10) -> magic exit store
    prog.push(sd(11, 10, 0));
    // Trailing NOPs so speculative fetch doesn't fault past the exit store.
    for _ in 0..16 {
        prog.push(NOP);
    }
    let bytes = words_to_bytes(&prog);
    build_minimal_elf(0x8000_0000, &[(0x8000_0000, &bytes, bytes.len())])
}

fn run_on_large_stack<F: FnOnce() + Send + 'static>(f: F) {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(f)
        .expect("spawn tb test thread")
        .join()
        .expect("tb test thread panicked");
}

#[test]
fn test_paged_sparse_memory_and_elf_loader() {
    run_on_large_stack(|| {
        let mut tb = O3CoreBareMetalTb::new(BareMetalConfig::default());
        assert!(!tb.halted);
        assert_eq!(tb.exit_code, None);
        assert_eq!(tb.elf_entry, 0);

        // Uninitialized page reads 0 and lazily allocates 4 KiB page.
        assert_eq!(tb.mem_read(0x10000, 8), 0);
        assert!(tb.pages.contains_key(&0x10));

        // Write + read back across byte boundaries without corrupting neighbors.
        tb.mem_write(0x10000, 8, 0xDEAD_BEEF_CAFE_BABE);
        assert_eq!(tb.mem_read(0x10000, 8), 0xDEAD_BEEF_CAFE_BABE);
        tb.mem_write(0x10002, 2, 0x1234);
        assert_eq!(tb.mem_read(0x10000, 8), 0xDEAD_BEEF_1234_BABE);

        // Multi-segment ELF64 with BSS zero-fill.
        let seg0 = [0x93u8, 0x00, 0x70, 0x00];
        let seg1 = [0xAAu8, 0xBB, 0xCC, 0xDD];
        let elf = build_minimal_elf(
            0x8000_0000,
            &[(0x8000_0000, &seg0, 16), (0x8000_2000, &seg1, 8)],
        );
        let path = std::env::temp_dir().join("nova_tb_loader_test.elf");
        std::fs::write(&path, &elf).unwrap();
        assert_eq!(read_elf_entry(&path).unwrap(), 0x8000_0000);
        assert_eq!(tb.load_elf(&path).unwrap(), 0x8000_0000);
        let _ = std::fs::remove_file(&path);

        assert_eq!(tb.mem_read(0x8000_0000, 4), 0x0070_0093);
        assert_eq!(tb.mem_read(0x8000_0004, 8), 0); // BSS zero-filled
        assert_eq!(tb.mem_read(0x8000_2000, 4), 0xDDCC_BBAA);
        assert!(tb.is_addr_loaded(0x8000_0000));
        assert!(!tb.is_addr_loaded(0x8000_5000));
    });
}

#[test]
fn test_run_elf_exit_zero_nonzero_and_magic_store_isolation() {
    run_on_large_stack(|| {
        // 1. Exit code 0 via top-level `run_elf`.
        let path0 = std::env::temp_dir().join("nova_tb_exit0.elf");
        std::fs::write(&path0, make_exit_elf(&[NOP, NOP], 0)).unwrap();
        let rc0 = run_elf(
            &path0,
            BareMetalConfig {
                max_cycles: 200,
                ..Default::default()
            },
        )
        .expect("exit-0 ELF should halt");
        let _ = std::fs::remove_file(&path0);
        assert_eq!(rc0, 0);

        // 2. Non-zero exit code 42 + verify exit_addr is NOT written to sparse memory.
        let mut tb = O3CoreBareMetalTb::new(BareMetalConfig {
            max_cycles: 200,
            ..Default::default()
        });
        tb.load_elf_bytes(&make_exit_elf(&[addi(1, 0, 7), addi(2, 1, 35)], 42))
            .unwrap();
        let rc42 = tb.run_until_halt().expect("exit-42 ELF should halt");
        assert_eq!(rc42, 42);
        assert!(tb.halted);
        assert_eq!(tb.exit_code, Some(42));
        assert_eq!(tb.read_xreg(1), 7);
        assert_eq!(tb.read_xreg(2), 42);
        assert_eq!(
            tb.mem_read(0x8000_1000, 8),
            0,
            "magic exit store must not write backing memory"
        );
    });
}

#[test]
fn test_run_elf_store_load_latencies_ic_rand_and_branch_mispredict_fst() {
    run_on_large_stack(|| {
        // Program:
        //   0x00: addi x1, x0, 10
        //   0x04: addi x2, x1, 32        -> x2 = 42
        //   0x08: lui  x3, 0x80002       -> x3 = 0x8000_2000 (data scratch)
        //   0x0c: sd   x2, 0(x3)         -> mem[0x8000_2000] = 42
        //   0x10: ld   x4, 0(x3)         -> x4 = 42
        //   0x14: beq  x2, x4, +8        -> taken! skips wrong-path addi x5, x0, 999
        //   0x18: addi x5, x0, 999       (wrong path — must be squashed)
        //   0x1c: addi x5, x4, 100       -> x5 = 142
        //   0x20: lui  x10, 0x80001
        //   0x24: sd   x5, 0(x10)        -> exit with code 142!
        let mut prog = vec![
            addi(1, 0, 10),
            addi(2, 1, 32),
            lui(3, 0x80002),
            sd(2, 3, 0),
            ld(4, 3, 0),
            beq(2, 4, 8),
            addi(5, 0, 999),
            addi(5, 4, 100),
            lui(10, 0x80001),
            sd(5, 10, 0),
        ];
        for _ in 0..16 {
            prog.push(NOP);
        }
        let bytes = words_to_bytes(&prog);
        let elf = build_minimal_elf(0x8000_0000, &[(0x8000_0000, &bytes, bytes.len())]);

        let mut tb = O3CoreBareMetalTb::new(BareMetalConfig {
            tlb_latency: 2,
            mem_latency: 2,
            ic_rand_en: true,
            ic_rand_seed: 7,
            max_cycles: 500,
            ..Default::default()
        });
        tb.load_elf_bytes(&elf).unwrap();

        let fst_path = std::env::temp_dir().join("nova_tb_branch_trace.fst");
        tb.trace_fst(&fst_path).unwrap();
        let rc = tb.run_until_halt().expect("branch+mem ELF should halt");
        tb.trace_finish().unwrap();

        assert_eq!(rc, 142);
        assert_eq!(tb.read_xreg(4), 42);
        assert_eq!(tb.read_xreg(5), 142);
        assert_eq!(tb.mem_read(0x8000_2000, 8), 42);
        let fst_bytes = std::fs::read(&fst_path).unwrap();
        assert!(fst_bytes.len() > 100);
        let _ = std::fs::remove_file(&fst_path);
    });
}

#[test]
fn test_run_elf_timeout_when_no_exit_store() {
    run_on_large_stack(|| {
        let nops = words_to_bytes(&[NOP; 32]);
        let elf = build_minimal_elf(0x8000_0000, &[(0x8000_0000, &nops, nops.len())]);
        let mut tb = O3CoreBareMetalTb::new(BareMetalConfig {
            max_cycles: 25,
            ..Default::default()
        });
        tb.load_elf_bytes(&elf).unwrap();
        let err = tb.run_until_halt().unwrap_err();
        assert!(err.contains("did not halt within 25 cycles"));
    });
}
