//! Unit & end-to-end ELF integration tests for `O3CoreCachehierTb`
//! (PyMTL3 `o3_core_cachehier_tb_cl.py` parity).

use nova::tb::bare_metal_tb::{build_minimal_elf, read_elf_entry};
use nova::tb::cachehier_tb::{run_elf, CacheHierConfig, O3CoreCachehierTb};

const NOP: u32 = 0x0000_0013;
const FENCE_I: u32 = 0x0000_100F;

fn addi(rd: u32, rs1: u32, imm: i32) -> u32 {
    (((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (rd << 7) | 0x13
}

fn lui(rd: u32, upper20: u32) -> u32 {
    (upper20 << 12) | (rd << 7) | 0x37
}

fn auipc(rd: u32, upper20: u32) -> u32 {
    (upper20 << 12) | (rd << 7) | 0x17
}

fn sw(rs2: u32, rs1: u32, imm: i32) -> u32 {
    let u = (imm as u32) & 0xFFF;
    let hi = (u >> 5) & 0x7F;
    let lo = u & 0x1F;
    (hi << 25) | (rs2 << 20) | (rs1 << 15) | (2 << 12) | (lo << 7) | 0x23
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

fn make_exit_elf(prefix: &[u32], code: i32) -> Vec<u8> {
    let mut prog = prefix.to_vec();
    prog.push(lui(10, 0x80001));
    prog.push(addi(11, 0, code));
    prog.push(sd(11, 10, 0));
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
        .expect("spawn cachehier tb test thread")
        .join()
        .expect("cachehier tb test thread panicked");
}

#[test]
fn test_cachehier_paged_memory_and_elf_loader() {
    run_on_large_stack(|| {
        let mut tb = O3CoreCachehierTb::new(CacheHierConfig::default());
        assert!(!tb.halted);
        assert_eq!(tb.exit_code, None);
        assert_eq!(tb.elf_entry, 0);

        assert_eq!(tb.mem_read(0x10000, 8), 0);
        tb.mem_write(0x10000, 8, 0xDEAD_BEEF_CAFE_BABE);
        assert_eq!(tb.mem_read(0x10000, 8), 0xDEAD_BEEF_CAFE_BABE);
        tb.mem_write(0x10002, 2, 0x1234);
        assert_eq!(tb.mem_read(0x10000, 8), 0xDEAD_BEEF_1234_BABE);

        let seg0 = [0x93u8, 0x00, 0x70, 0x00];
        let seg1 = [0xAAu8, 0xBB, 0xCC, 0xDD];
        let elf = build_minimal_elf(
            0x8000_0000,
            &[(0x8000_0000, &seg0, 16), (0x8000_2000, &seg1, 8)],
        );
        let path = std::env::temp_dir().join("nova_cachehier_loader_test.elf");
        std::fs::write(&path, &elf).unwrap();
        assert_eq!(read_elf_entry(&path).unwrap(), 0x8000_0000);
        assert_eq!(tb.load_elf(&path).unwrap(), 0x8000_0000);
        let _ = std::fs::remove_file(&path);

        assert_eq!(tb.mem_read(0x8000_0000, 4), 0x0070_0093);
        assert_eq!(tb.mem_read(0x8000_0004, 8), 0);
        assert_eq!(tb.mem_read(0x8000_2000, 4), 0xDDCC_BBAA);
        assert!(tb.is_addr_loaded(0x8000_0000));
        assert!(!tb.is_addr_loaded(0x8000_5000));
    });
}

#[test]
fn test_cachehier_run_elf_exit_zero_and_nonzero() {
    run_on_large_stack(|| {
        let path0 = std::env::temp_dir().join("nova_cachehier_exit0.elf");
        std::fs::write(&path0, make_exit_elf(&[NOP, NOP], 0)).unwrap();
        let rc0 = run_elf(
            &path0,
            CacheHierConfig {
                ic_mem_latency: 4,
                pl2_mem_latency: 4,
                max_cycles: 500,
                ..Default::default()
            },
        )
        .expect("exit-0 ELF should halt through cache hierarchy");
        let _ = std::fs::remove_file(&path0);
        assert_eq!(rc0, 0);

        let mut tb = O3CoreCachehierTb::new(CacheHierConfig {
            ic_mem_latency: 4,
            pl2_mem_latency: 4,
            max_cycles: 500,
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
    });
}

#[test]
fn test_cachehier_store_load_branch_freshness_and_fst() {
    run_on_large_stack(|| {
        let mut prog = vec![
            addi(1, 0, 10),
            addi(2, 1, 32),
            auipc(3, 2),       // PC=0x8000_0008 -> x3 = 0x8000_2008
            addi(3, 3, -8),    // x3 = 0x0000_0000_8000_2000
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

        let mut tb = O3CoreCachehierTb::new(CacheHierConfig {
            ic_mem_latency: 4,
            pl2_mem_latency: 4,
            max_cycles: 1000,
            ..Default::default()
        });
        tb.load_elf_bytes(&elf).unwrap();

        let fst_path = std::env::temp_dir().join(format!("nova_cachehier_branch_trace_{}.fst", std::process::id()));
        tb.trace_fst(&fst_path).unwrap();
        let rc = tb.run_until_halt().expect("branch+mem ELF should halt");
        tb.trace_finish().unwrap();

        assert_eq!(rc, 142);
        assert_eq!(tb.read_xreg(4), 42);
        assert_eq!(tb.read_xreg(5), 142);
        // Out-of-band freshness chain sees the store in L1D/PL2 even before eviction.
        assert_eq!(tb.d_fresh_word(0x8000_2000), 42);
        let fst_bytes = std::fs::read(&fst_path).unwrap();
        assert!(fst_bytes.len() > 100);
        let _ = std::fs::remove_file(&fst_path);
    });
}

#[test]
fn test_cachehier_self_modifying_code_fence_i_freshness() {
    run_on_large_stack(|| {
        // Patch the instruction at 0x8000_0040 (separate 64B cache line) from
        // `addi x5, x0, 1` to `addi x5, x0, 77`, execute `fence.i`, then fall
        // through to 0x8000_0040 and exit with x5.
        let patched_insn = addi(5, 0, 77); // 0x04d0_0293
        let upper = (patched_insn.wrapping_add(0x800)) >> 12;
        let lower = (patched_insn as i32) << 20 >> 20;

        let mut prog = vec![
            auipc(1, 0),                 // 0x00: x1 = 0x0000_0000_8000_0000
            lui(2, upper),               // 0x04: x2 = upper(patched_insn)
            addi(2, 2, lower),           // 0x08: x2 = patched_insn
            sw(2, 1, 0x40),              // 0x0c: patch word at 0x8000_0040 via L1D/PL2
            FENCE_I,                     // 0x10: flush ICacheV2
        ];
        while prog.len() < 16 {
            prog.push(NOP);
        }
        // 0x40 (line 1): originally `addi x5, x0, 1`, must execute as `addi x5, x0, 77`
        prog.push(addi(5, 0, 1));
        prog.push(lui(10, 0x80001));
        prog.push(sd(5, 10, 0));
        for _ in 0..16 {
            prog.push(NOP);
        }

        let bytes = words_to_bytes(&prog);
        let elf = build_minimal_elf(0x8000_0000, &[(0x8000_0000, &bytes, bytes.len())]);

        let mut tb = O3CoreCachehierTb::new(CacheHierConfig {
            ic_mem_latency: 4,
            pl2_mem_latency: 4,
            max_cycles: 1500,
            ..Default::default()
        });
        tb.load_elf_bytes(&elf).unwrap();
        let rc = tb
            .run_until_halt()
            .expect("self-modifying fence.i ELF should halt");
        assert_eq!(rc, 77, "ICache fill after fence.i must see L1D/PL2 store via d_fresh_line");
        assert_eq!(tb.read_xreg(5), 77);
    });
}

#[test]
fn test_cachehier_timeout_when_no_exit_store() {
    run_on_large_stack(|| {
        let nops = words_to_bytes(&[NOP; 32]);
        let elf = build_minimal_elf(0x8000_0000, &[(0x8000_0000, &nops, nops.len())]);
        let mut tb = O3CoreCachehierTb::new(CacheHierConfig {
            ic_mem_latency: 2,
            pl2_mem_latency: 2,
            max_cycles: 30,
            ..Default::default()
        });
        tb.load_elf_bytes(&elf).unwrap();
        let err = tb.run_until_halt().unwrap_err();
        assert!(err.contains("did not halt within 30 cycles"));
    });
}

#[test]
fn test_cachehier_rvv_cold_load_miss_and_store() {
    run_on_large_stack(|| {
        // Enable mstatus.VS = Initial (0x200), configure e64/m1/vl=2,
        // execute cold-miss vle64.v v1, (x3) from 0x8000_2000, store via
        // vse64.v v1, (x4) to 0x8000_2040, and read back both 64-bit lanes.
        let csrs_mstatus = |rs1: u32| -> u32 { (0x300u32 << 20) | (rs1 << 15) | (2 << 12) | 0x73 };
        let vsetivli_e64_m1_vl2: u32 = (3u32 << 30) | (0xD8u32 << 20) | (2u32 << 15) | (7u32 << 12) | 0x57;
        let vle64_v = |vd: u32, rs1: u32| -> u32 { (1u32 << 25) | (rs1 << 15) | (7u32 << 12) | (vd << 7) | 0x07 };
        let vse64_v = |vs3: u32, rs1: u32| -> u32 { (1u32 << 25) | (rs1 << 15) | (7u32 << 12) | (vs3 << 7) | 0x27 };

        let mut prog = vec![
            addi(1, 0, 0x200),        // 0x00: mstatus.VS = 01
            csrs_mstatus(1),          // 0x04: csrs mstatus, x1
            vsetivli_e64_m1_vl2,      // 0x08: vsetivli x0, 2, e64, m1, ta, ma
            auipc(3, 2),              // 0x0c: x3 = 0x8000_200c
            addi(3, 3, -12),          // 0x10: x3 = 0x8000_2000 (cold source)
            addi(4, 3, 0x40),         // 0x14: x4 = 0x8000_2040 (dest)
            vle64_v(1, 3),            // 0x18: cold L1D+PL2 miss vector load!
            vse64_v(1, 4),            // 0x1c: store v1 to 0x8000_2040
            ld(5, 4, 0),              // 0x20: lane 0
            ld(6, 4, 8),              // 0x24: lane 1
            (6u32 << 20) | (5u32 << 15) | (0b100u32 << 12) | (11u32 << 7) | 0x33, // xor x11, x5, x6
            lui(10, 0x80001),         // exit_addr
            sd(11, 10, 0),            // halt with lane0 ^ lane1
        ];
        for _ in 0..16 {
            prog.push(NOP);
        }
        let bytes = words_to_bytes(&prog);
        let elf = build_minimal_elf(0x8000_0000, &[(0x8000_0000, &bytes, bytes.len())]);

        let mut tb = O3CoreCachehierTb::new(CacheHierConfig {
            ic_mem_latency: 4,
            pl2_mem_latency: 4,
            max_cycles: 3000,
            ..Default::default()
        });
        tb.load_elf_bytes(&elf).unwrap();
        let lane0 = 0x1122_3344_5566_7788u64;
        let lane1 = 0xAABB_CCDD_EEFF_0011u64;
        tb.mem_write(0x8000_2000, 8, lane0);
        tb.mem_write(0x8000_2008, 8, lane1);

        let rc = tb.run_until_halt().expect("RVV cold-miss ELF should halt");
        assert_eq!(rc, lane0 ^ lane1, "exit code should equal lane0 ^ lane1");
        assert_eq!(tb.read_xreg(5), lane0, "RVV cold-miss vle64 lane 0 corrupted");
        assert_eq!(tb.read_xreg(6), lane1, "RVV cold-miss vle64 lane 1 corrupted");
    });
}

#[test]
fn test_cachehier_rvv_cold_miss_vle_vadd_vse() {
    run_on_large_stack(|| {
        let csrs_mstatus = |rs1: u32| (0x300u32 << 20) | (rs1 << 15) | (0b010 << 12) | 0x73;
        let vsetivli = |rd: u32, uimm: u32, zimm10: u32| {
            (0b11u32 << 30) | ((zimm10 & 0x3FF) << 20) | ((uimm & 0x1F) << 15) | (0b111 << 12) | (rd << 7) | 0x57
        };
        let vle64 = |vd: u32, rs1: u32| (1u32 << 25) | (rs1 << 15) | (0b111 << 12) | (vd << 7) | 0x07;
        let vadd_vv = |vd: u32, vs2: u32, vs1: u32| {
            (1u32 << 25) | (vs2 << 20) | (vs1 << 15) | (vd << 7) | 0x57
        };
        let vse64 = |vs3: u32, rs1: u32| (1u32 << 25) | (rs1 << 15) | (0b111 << 12) | (vs3 << 7) | 0x27;
        let add = |rd: u32, rs1: u32, rs2: u32| (rs2 << 20) | (rs1 << 15) | (rd << 7) | 0x33;

        // Enable mstatus.VS = Dirty (0x600), configure e64/m1 vl=2, load two cold 16B vectors
        // from 0x8000_2000 and 0x8000_2040 (forcing L1D+PL2 cold misses), add them, store to
        // 0x8000_2080, reload both lanes via scalar ld, and exit with lane0 + lane1.
        let mut prog = vec![
            addi(1, 0, 0x600),              // x1 = 0x600 (VS=Dirty)
            csrs_mstatus(1),                // csrs mstatus, x1
            vsetivli(0, 2, 0x0D8),          // vsetivli x0, 2, e64, m1, ta, ma
            auipc(3, 2),                    // PC=0x8000_000c -> x3 = 0x8000_200c
            addi(3, 3, -12),                // x3 = 0x8000_2000
            vle64(1, 3),                    // v1 = [10, 20] (cold L1D+PL2 miss)
            addi(4, 3, 0x40),               // x4 = 0x8000_2040
            vle64(2, 4),                    // v2 = [30, 40] (cold L1D+PL2 miss)
            vadd_vv(3, 1, 2),               // v3 = [40, 60]
            addi(5, 3, 0x80),               // x5 = 0x8000_2080
            vse64(3, 5),                    // mem[0x8000_2080..+16] = [40, 60]
            ld(6, 5, 0),                    // x6 = 40
            ld(7, 5, 8),                    // x7 = 60
            add(8, 6, 7),                   // x8 = 100
            lui(10, 0x80001),
            sd(8, 10, 0),                   // exit with code 100
        ];
        for _ in 0..16 {
            prog.push(NOP);
        }
        let code_bytes = words_to_bytes(&prog);
        let mut data_seg = vec![0u8; 0x100];
        data_seg[0x00..0x08].copy_from_slice(&10u64.to_le_bytes());
        data_seg[0x08..0x10].copy_from_slice(&20u64.to_le_bytes());
        data_seg[0x40..0x48].copy_from_slice(&30u64.to_le_bytes());
        data_seg[0x48..0x50].copy_from_slice(&40u64.to_le_bytes());

        let elf = build_minimal_elf(
            0x8000_0000,
            &[
                (0x8000_0000, &code_bytes, code_bytes.len()),
                (0x8000_2000, &data_seg, data_seg.len()),
            ],
        );

        let mut tb = O3CoreCachehierTb::new(CacheHierConfig {
            ic_mem_latency: 4,
            pl2_mem_latency: 4,
            max_cycles: 2500,
            ..Default::default()
        });
        tb.load_elf_bytes(&elf).unwrap();
        let rc = tb
            .run_until_halt()
            .expect("RVV cold-miss vle64/vadd/vse64 ELF should halt");
        assert_eq!(rc, 100, "RVV cold-miss load must return non-zero beat_data from PL2");
        assert_eq!(tb.read_xreg(6), 40);
        assert_eq!(tb.read_xreg(7), 60);
        assert_eq!(tb.d_fresh_word(0x8000_2080), 40);
        assert_eq!(tb.d_fresh_word(0x8000_2088), 60);
    });
}


#[test]
fn test_cachehier_cbo_inval_preserves_dirty_data() {
    run_on_large_stack(|| {
        // Store 0x5A5A to 0x8000_2000, execute `cbo.inval 0(x1)` on that line,
        // then reload 0x8000_2000 into x4 and exit with x4.
        // cbo.inval encoding: funct12=0x000, rs1=x1 (1), funct3=0x2, rd=0, opcode=0x0F.
        const CBO_INVAL_X1: u32 = (1u32 << 15) | (0x2u32 << 12) | 0x0F;
        let mut prog = vec![
            lui(1, 0x80002),          // x1 = 0x8000_2000
            addi(2, 0, 0x5A5),        // x2 = 0x5A5
            sd(2, 1, 0),              // *(0x8000_2000) = 0x5A5
            CBO_INVAL_X1,             // cbo.inval 0(x1) -> must flush dirty line, not discard
            ld(4, 1, 0),              // x4 = *(0x8000_2000) -> must read back 0x5A5
            lui(3, 0x80001),          // x3 = 0x8000_1000 (tohost)
            sd(4, 3, 0),              // halt with exit_code = x4
        ];
        for _ in 0..16 {
            prog.push(NOP);
        }
        let code_bytes = words_to_bytes(&prog);
        let elf = build_minimal_elf(0x8000_0000, &[(0x8000_0000, &code_bytes, code_bytes.len())]);

        let mut tb = O3CoreCachehierTb::new(CacheHierConfig {
            ic_mem_latency: 4,
            pl2_mem_latency: 4,
            max_cycles: 2000,
            ..Default::default()
        });
        tb.load_elf_bytes(&elf).unwrap();
        let rc = tb.run_until_halt().expect("cbo.inval test ELF should halt");
        assert_eq!(rc, 0x5A5, "cbo.inval must preserve dirty store data");
        assert_eq!(tb.read_xreg(4), 0x5A5);
    });
}
