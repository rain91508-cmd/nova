use std::path::PathBuf;

use nova::tb::bare_metal_tb::{BareMetalConfig, O3CoreBareMetalTb};
use nova::tb::sail_cosim::{
    load_sail_trace, parse_sail_trace_line, run_cosim_with_sail_events, SailCosimConfig,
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

#[test]
fn test_parse_sail_jsonl_and_text_events() {
    let j = parse_sail_trace_line(
        r#"{"pc":"0x80000000","insn":"0x00a00093","priv":3,"reg_writes":[{"kind":0,"reg":1,"val":"0xa"}]}"#,
    )
    .expect("jsonl event");
    assert_eq!(j.pc, 0x8000_0000);
    assert_eq!(j.insn, 0x00a0_0093);
    assert_eq!(j.reg_writes.len(), 1);
    assert_eq!(j.reg_writes[0].reg, 1);
    assert_eq!(j.reg_writes[0].val, 10);

    let t = parse_sail_trace_line(
        "0x80000004: insn=0x02008113 x2 <- 0x2a mem[0x80002000](8B) <- 0x2a",
    )
    .expect("text event");
    assert_eq!(t.pc, 0x8000_0004);
    assert_eq!(t.reg_writes[0].reg, 2);
    assert_eq!(t.reg_writes[0].val, 0x2a);
    assert_eq!(t.mem_writes[0].pa, 0x8000_2000);
    assert_eq!(t.mem_writes[0].size, 8);
    assert_eq!(t.mem_writes[0].data, 0x2a);
}

#[test]
fn test_nova_sail_cosim_lockstep_and_mismatch_detection() {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let prog = [
                addi(1, 0, 7),
                addi(2, 1, 35),
                lui(10, 0x80001),
                sd(2, 10, 0),
                NOP,
                NOP,
                NOP,
                NOP,
            ];
            let bytes = words_to_bytes(&prog);
            let elf = nova::tb::bare_metal_tb::build_minimal_elf(
                0x8000_0000,
                &[(0x8000_0000, &bytes, bytes.len())],
            );

            let trace_path = std::env::temp_dir().join("nova_sail-cosim_test.jsonl");
            let jsonl = concat!(
                "{\"pc\":\"0x80000000\",\"reg_writes\":[{\"kind\":0,\"reg\":1,\"val\":\"0x7\"}]}\n",
                "{\"pc\":\"0x80000004\",\"reg_writes\":[{\"kind\":0,\"reg\":2,\"val\":\"0x2a\"}]}\n",
                "{\"pc\":\"0x80000008\",\"reg_writes\":[{\"kind\":0,\"reg\":10,\"val\":\"0x80001000\"}]}\n",
                "{\"pc\":\"0x8000000c\",\"mem_writes\":[{\"pa\":\"0x80001000\",\"size\":8,\"data\":\"0x2a\"}]}\n",
            );
            std::fs::write(&trace_path, jsonl).unwrap();
            let events = load_sail_trace(&trace_path).unwrap();
            let _ = std::fs::remove_file(&trace_path);

            let mut tb = O3CoreBareMetalTb::new(BareMetalConfig {
                max_cycles: 200,
                ..Default::default()
            });
            tb.load_elf_bytes(&elf).unwrap();
            let cfg = SailCosimConfig {
                sail_bin: PathBuf::from("/bin/true"),
                sail_config: None,
                trace_output: None,
                extra_args: Vec::new(),
                strict_insn: false,
                strict_mem_writes: true,
            };
            let res = run_cosim_with_sail_events(&mut tb, &cfg, &events);
            assert!(res.halted, "expected halt on exit store");
            assert_eq!(res.exit_code, Some(42));
            assert_eq!(res.mismatches.len(), 1, "expected only x10 sign-extension mismatch: {:?}", res.mismatches);
            assert_eq!(res.mismatches[0].field, "xreg");
        })
        .expect("spawn cosim test")
        .join()
        .expect("cosim test panicked");
}
