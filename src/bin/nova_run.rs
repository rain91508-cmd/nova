//! `nova_run` — CLI runner for Nova `O3CoreBareMetalTb` / `O3CoreCachehierTb`
//! and upstream RISC-V Sail co-simulation.
//!
//! Examples:
//!   # Standalone ELF execution. The default mode is trace (T8),
//!   # which defaults to the cachehier TB (live ICache); an
//!   # explicit bare-metal trace run warns loudly, because the
//!   # stub cannot validate trace.
//!   cargo run --release --bin nova_run -- --elf /path/to/rv64ui-p-add --max-cycles 20000
//!
//!   # Full memory-hierarchy TB (O3Cpu: ICacheV2 + MMU + L1D + PL2 + CacheCtrl)
//!   cargo run --release --bin nova_run -- --tb cachehier --elf /path/to/rv64ui-p-add --cosim \
//!     --sail-sim /workspace/sail-riscv-upstream/build/c_emulator/sail_riscv_sim \
//!     --sail-config /workspace/pyo3-ci/act4-config/nova-rv64gcv/sail.json

use std::path::PathBuf;
use std::process::ExitCode;

use nova::cl::bpred_unit_v2::{BpuMode, CPRED_BIMODAL, CPRED_GSHARE, CPRED_TAGE};
use nova::tb::bare_metal_tb::{BareMetalConfig, O3CoreBareMetalTb};
use nova::tb::cachehier_tb::{CacheHierConfig, O3CoreCachehierTb};
use nova::tb::sail_cosim::{
    run_elf_cachehier_cosim_with_sail_mode, run_elf_cosim_with_sail_mode, CosimVerdict,
    SailCosimConfig,
};

fn find_elf_symbol(path: &std::path::Path, sym_name: &str) -> Option<u64> {
    let data = std::fs::read(path).ok()?;
    if data.len() < 64 || &data[0..4] != b"\x7fELF" || data[4] != 2 || data[5] != 1 {
        return None;
    }
    let rd16 = |o: usize| -> Option<u16> {
        Some(u16::from_le_bytes(data.get(o..o + 2)?.try_into().ok()?))
    };
    let rd32 = |o: usize| -> Option<u32> {
        Some(u32::from_le_bytes(data.get(o..o + 4)?.try_into().ok()?))
    };
    let rd64 = |o: usize| -> Option<u64> {
        Some(u64::from_le_bytes(data.get(o..o + 8)?.try_into().ok()?))
    };
    let e_shoff = rd64(40)? as usize;
    let e_shentsize = rd16(58)? as usize;
    let e_shnum = rd16(60)? as usize;
    if e_shoff == 0 || e_shentsize < 64 {
        return None;
    }
    for s in 0..e_shnum {
        let sh = e_shoff + s * e_shentsize;
        let sh_type = rd32(sh + 4)?;
        if sh_type != 2 {
            continue; // SHT_SYMTAB
        }
        let sh_offset = rd64(sh + 24)? as usize;
        let sh_size = rd64(sh + 32)? as usize;
        let sh_link = rd32(sh + 40)? as usize;
        let sh_entsize = rd64(sh + 56)? as usize;
        if sh_entsize < 24 || sh_link >= e_shnum {
            continue;
        }
        let str_sh = e_shoff + sh_link * e_shentsize;
        let str_off = rd64(str_sh + 24)? as usize;
        let str_sz = rd64(str_sh + 32)? as usize;
        let strtab = data.get(str_off..str_off + str_sz)?;
        let nsyms = sh_size / sh_entsize;
        for k in 0..nsyms {
            let sym = sh_offset + k * sh_entsize;
            let st_name = rd32(sym)? as usize;
            let st_value = rd64(sym + 8)?;
            if st_name < strtab.len() {
                let end = strtab[st_name..].iter().position(|&b| b == 0).unwrap_or(0);
                if let Ok(name) = std::str::from_utf8(&strtab[st_name..st_name + end]) {
                    if name == sym_name {
                        return Some(st_value);
                    }
                }
            }
        }
    }
    None
}

fn parse_u64_arg(s: &str) -> Result<u64, String> {
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).map_err(|e| format!("invalid hex '{s}': {e}"))
    } else {
        s.parse::<u64>()
            .map_err(|e| format!("invalid integer '{s}': {e}"))
    }
}

fn usage() {
    eprintln!(
        "Usage: nova_run --elf <path> [options]\n\
         Options:\n\
         \x20 --elf <path>           RISC-V ELF64 binary to run (required)\n\
         \x20 --tb <mode>            Testbench: bare_metal or cachehier (or PYO3_TB; default: cachehier in trace modes, else bare_metal)\n\
         \x20 --bpu-mode <mode>      BPU config: l2-tage-sc-trace (t8, default), l2-tage-sc-paired (s5), l2-tage-paired (s), l2-tage-sc-dual, l2-tage-dual (d), l2-tage-sc (e5), l2-tage (e4), 1c-gshare, 1c-bimodal, l2-gshare, l2-bimodal (or PYO3_BPU_MODE)\n\
         \x20 --max-cycles <N>       Cycle budget (default: 100000)\n\
         \x20 --exit-addr <addr>     Magic tohost/exit store PA (default: 0x80001000)\n\
         \x20 --mem-latency <N>      Bare-metal D-Cache latency cycles (default: 0)\n\
         \x20 --tlb-latency <N>      Bare-metal TLB latency cycles (default: 0)\n\
         \x20 --ic-mem-lat <N>       Cachehier I-Cache backing mem latency (default: 10 / PYO3_IC_MEM_LAT)\n\
         \x20 --pl2-mem-lat <N>      Cachehier PL2 backing mem latency (default: 10 / PYO3_PL2_MEM_LAT)\n\
         \x20 --ic-rand              Enable 90/9/1 randomized I-Cache latency (bare_metal)\n\
         \x20 --ic-rand-seed <N>     PRNG seed for --ic-rand (default: 1)\n\
         \x20 --fst <path>           Dump Ratchet waveform trace to .fst file\n\
         \x20 --fst-range <spec>     FST cycle ROI window start:stop[,...] (or RATCHET_TRACE_RANGE)\n\
         \x20 --cosim                Enable upstream RISC-V Sail lockstep co-simulation\n\
         \x20 --sail-sim <path>      Path to upstream sail_riscv_sim (or PYO3_SAIL_SIM)\n\
         \x20 --sail-config <path>   Path to Sail JSON config (or PYO3_SAIL_CONFIG)\n\
         \x20 --sail-trace <path>    Pre-recorded or output Sail trace log\n\
         \x20 --strict-insn          Enforce instruction encoding comparison\n\
         \x20 --no-strict-csr        Disable CSR write-set comparison\n\
         \x20 --no-strict-mem        Disable store byte-lane comparison"
    );
}


fn run_standalone_bare_metal<
    const L2_ENABLE: bool,
    const LATENCY: usize,
    const L1_CPRED: u8,
    const L2_CPRED: u8,
    const LANES: usize,
    const PAIR_ENABLE: bool,
    const FTQ_N: usize,
    const TRACE_ENABLE: bool,
    const ORD_DECODE_W: usize,
>(
    elf: &std::path::Path,
    tb_cfg: BareMetalConfig,
    fst_path: &Option<PathBuf>,
    fst_range: &Option<String>,
    bpu_label: &str,
) -> u8 {
    let mut tb = O3CoreBareMetalTb::<L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED, LANES, PAIR_ENABLE, FTQ_N, TRACE_ENABLE, ORD_DECODE_W>::new_configured(tb_cfg);
    if let Err(e) = tb.load_elf(elf) {
        eprintln!("ERROR: failed to load ELF: {e}");
        return 2;
    }
    if let Some(ref fst) = fst_path {
        let range_res = match fst_range {
            Some(spec) => tb.trace_ranges_from_spec(spec),
            None => tb.trace_range_from_env().map(|_| ()),
        };
        if let Err(e) = range_res {
            eprintln!("ERROR: invalid FST trace range: {e}");
            return 2;
        }
        if let Err(e) = tb.trace_fst(fst) {
            eprintln!("ERROR: failed to start FST trace: {e}");
            return 2;
        }
    }
    let rc = tb.run_until_halt();
    if fst_path.is_some() {
        let _ = tb.trace_finish();
    }
    match rc {
        Ok(exit_code) => {
            let status = if exit_code == 0 || exit_code == 1 { "PASS" } else { "FAIL" };
            println!(
                "RESULT {}: {status} bpu={bpu_label} exit_code={exit_code:#x} cycles={} insts={}",
                elf.display(),
                tb.cycles,
                tb.committed_inst_count()
            );
            if exit_code == 0 || exit_code == 1 { 0 } else { 1 }
        }
        Err(e) => {
            eprintln!(
                "ERROR: {e} (bpu={bpu_label} cycles={} insts={} pc={:#x})",
                tb.cycles,
                tb.committed_inst_count(),
                tb.commit_pc()
            );
            2
        }
    }
}

fn run_standalone_cachehier<
    const L2_ENABLE: bool,
    const LATENCY: usize,
    const L1_CPRED: u8,
    const L2_CPRED: u8,
    const LANES: usize,
    const IC_TWB: usize,
    const IC_RESP: usize,
    const IC_BANKS: usize,
    const IC_BANK_SETS: usize,
    const PAIR_ENABLE: bool,
    const FTQ_N: usize,
    const TRACE_ENABLE: bool,
    const ORD_DECODE_W: usize,
>(
    elf: &std::path::Path,
    ch_cfg: CacheHierConfig,
    fst_path: &Option<PathBuf>,
    fst_range: &Option<String>,
    bpu_label: &str,
) -> u8 {
    let mut tb = O3CoreCachehierTb::<L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED, LANES, IC_TWB, IC_RESP, IC_BANKS, IC_BANK_SETS, PAIR_ENABLE, FTQ_N, TRACE_ENABLE, ORD_DECODE_W>::new_configured(ch_cfg);
    if let Err(e) = tb.load_elf(elf) {
        eprintln!("ERROR: failed to load ELF: {e}");
        return 2;
    }
    if let Some(ref fst) = fst_path {
        let range_res = match fst_range {
            Some(spec) => tb.trace_ranges_from_spec(spec),
            None => tb.trace_range_from_env().map(|_| ()),
        };
        if let Err(e) = range_res {
            eprintln!("ERROR: invalid FST trace range: {e}");
            return 2;
        }
        if let Err(e) = tb.trace_fst(fst) {
            eprintln!("ERROR: failed to start FST trace: {e}");
            return 2;
        }
    }
    let rc = tb.run_until_halt();
    if fst_path.is_some() {
        let _ = tb.trace_finish();
    }
    match rc {
        Ok(exit_code) => {
            let status = if exit_code == 0 || exit_code == 1 { "PASS" } else { "FAIL" };
            println!(
                "RESULT {}: {status} tb=cachehier bpu={bpu_label} exit_code={exit_code:#x} cycles={} insts={} releases={}",
                elf.display(),
                tb.cycles,
                tb.committed_inst_count(),
                tb.dcache_release_count()
            );
            if exit_code == 0 || exit_code == 1 { 0 } else { 1 }
        }
        Err(e) => {
            eprintln!(
                "ERROR: {e} (tb=cachehier bpu={bpu_label} cycles={} insts={} pc={:#x})",
                tb.cycles,
                tb.committed_inst_count(),
                tb.commit_pc()
            );
            2
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        usage();
        return ExitCode::from(2);
    }

    let mut elf_path: Option<PathBuf> = None;
    // An explicit testbench choice (flag or PYO3_TB) stands.
    // Without one, trace modes default to cachehier below: the
    // bare-metal stub has no ICache authority, so a default
    // trace run there would validate nothing about trace.
    let mut tb_explicit = std::env::var_os("PYO3_TB").is_some();
    let mut use_cachehier = std::env::var("PYO3_TB")
        .map(|v| v.eq_ignore_ascii_case("cachehier"))
        .unwrap_or(false);
    let mut bpu_mode = std::env::var("PYO3_BPU_MODE")
        .ok()
        .and_then(|v| BpuMode::parse(&v).ok())
        .unwrap_or_default();
    let mut tb_cfg = BareMetalConfig {
        max_cycles: 100_000,
        ..Default::default()
    };
    let mut ch_cfg = CacheHierConfig {
        max_cycles: 100_000,
        ..CacheHierConfig::from_env()
    };
    let mut exit_addr_explicit = false;
    let mut fst_path: Option<PathBuf> = None;
    let mut fst_range: Option<String> = None;
    let mut cosim = false;
    let mut sail_sim: Option<PathBuf> = std::env::var_os("PYO3_SAIL_SIM").map(PathBuf::from);
    let mut sail_config: Option<PathBuf> = std::env::var_os("PYO3_SAIL_CONFIG").map(PathBuf::from);
    let mut sail_trace: Option<PathBuf> = None;
    let mut strict_insn = false;
    let mut strict_csr = true;
    let mut strict_mem = true;

    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let next_val = |idx: &mut usize, name: &str| -> Result<String, String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| format!("missing value for {name}"))
        };
        let parsed = match flag {
            "--elf" => next_val(&mut i, "--elf").map(|v| elf_path = Some(PathBuf::from(v))),
            "--bpu-mode" => next_val(&mut i, "--bpu-mode").and_then(|v| {
                bpu_mode = BpuMode::parse(&v)?;
                Ok(())
            }),
            "--tb" => next_val(&mut i, "--tb").and_then(|v| match v.as_str() {
                "bare_metal" | "bare-metal" | "core" => {
                    use_cachehier = false;
                    tb_explicit = true;
                    Ok(())
                }
                "cachehier" | "cpu" => {
                    use_cachehier = true;
                    tb_explicit = true;
                    Ok(())
                }
                other => Err(format!(
                    "unknown --tb mode '{other}' (expected bare_metal or cachehier)"
                )),
            }),
            "--max-cycles" => next_val(&mut i, "--max-cycles")
                .and_then(|v| parse_u64_arg(&v))
                .map(|n| {
                    tb_cfg.max_cycles = n;
                    ch_cfg.max_cycles = n;
                }),
            "--exit-addr" => next_val(&mut i, "--exit-addr")
                .and_then(|v| parse_u64_arg(&v))
                .map(|a| {
                    tb_cfg.exit_addr = a;
                    ch_cfg.exit_addr = a;
                    exit_addr_explicit = true;
                }),
            "--mem-latency" => next_val(&mut i, "--mem-latency")
                .and_then(|v| parse_u64_arg(&v))
                .map(|n| tb_cfg.mem_latency = n as usize),
            "--tlb-latency" => next_val(&mut i, "--tlb-latency")
                .and_then(|v| parse_u64_arg(&v))
                .map(|n| tb_cfg.tlb_latency = n as usize),
            "--ic-mem-lat" => next_val(&mut i, "--ic-mem-lat")
                .and_then(|v| parse_u64_arg(&v))
                .map(|n| ch_cfg.ic_mem_latency = (n as usize).max(1)),
            "--pl2-mem-lat" => next_val(&mut i, "--pl2-mem-lat")
                .and_then(|v| parse_u64_arg(&v))
                .map(|n| ch_cfg.pl2_mem_latency = (n as usize).max(1)),
            "--ic-rand" => {
                tb_cfg.ic_rand_en = true;
                Ok(())
            }
            "--ic-rand-seed" => next_val(&mut i, "--ic-rand-seed")
                .and_then(|v| parse_u64_arg(&v))
                .map(|n| tb_cfg.ic_rand_seed = n),
            "--fst" => next_val(&mut i, "--fst").map(|v| fst_path = Some(PathBuf::from(v))),
            "--fst-range" => next_val(&mut i, "--fst-range").map(|v| fst_range = Some(v)),
            "--cosim" => {
                cosim = true;
                Ok(())
            }
            "--sail-sim" => {
                next_val(&mut i, "--sail-sim").map(|v| sail_sim = Some(PathBuf::from(v)))
            }
            "--sail-config" => {
                next_val(&mut i, "--sail-config").map(|v| sail_config = Some(PathBuf::from(v)))
            }
            "--sail-trace" => {
                next_val(&mut i, "--sail-trace").map(|v| sail_trace = Some(PathBuf::from(v)))
            }
            "--strict-insn" => {
                strict_insn = true;
                Ok(())
            }
            "--no-strict-csr" => {
                strict_csr = false;
                Ok(())
            }
            "--no-strict-mem" => {
                strict_mem = false;
                Ok(())
            }
            other => Err(format!("unknown argument: {other}")),
        };
        if let Err(e) = parsed {
            eprintln!("ERROR: {e}");
            usage();
            return ExitCode::from(2);
        }
        i += 1;
    }

    if bpu_mode.trace_enable() && !use_cachehier {
        if tb_explicit {
            // Explicit choice stands; the bare-metal TB itself
            // warns loudly at construction (TRACE_STUB_WARNING).
        } else {
            use_cachehier = true;
            eprintln!(
                "note: trace mode {} defaults to --tb cachehier (live ICache); \
                 the bare-metal stub cannot validate trace",
                bpu_mode.as_str()
            );
        }
    }

    let Some(elf) = elf_path else {
        eprintln!("ERROR: --elf <path> is required");
        usage();
        return ExitCode::from(2);
    };
    if !exit_addr_explicit {
        if let Some(tohost) = find_elf_symbol(&elf, "tohost") {
            tb_cfg.exit_addr = tohost;
            ch_cfg.exit_addr = tohost;
        }
    }

    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || -> u8 {
            if cosim {
                let Some(bin) = sail_sim else {
                    eprintln!("ERROR: --cosim requires --sail-sim <path> or PYO3_SAIL_SIM");
                    return 2;
                };
                let mut scfg = SailCosimConfig::from_env_or_default(bin);
                if sail_config.is_some() {
                    scfg.sail_config = sail_config;
                }
                scfg.trace_output = sail_trace;
                scfg.strict_insn = strict_insn;
                scfg.strict_csr = strict_csr;
                scfg.strict_mem_writes = strict_mem;
                let cosim_res = if use_cachehier {
                    run_elf_cachehier_cosim_with_sail_mode(&elf, ch_cfg, &scfg, bpu_mode)
                } else {
                    run_elf_cosim_with_sail_mode(&elf, tb_cfg, &scfg, bpu_mode)
                };
                match cosim_res {
                    Ok(res) => {
                        print!("{}", res.report);
                        println!(
                            "RESULT {}: {:?} (tb={} bpu={} halted={} exit={:?})",
                            elf.display(),
                            res.verdict,
                            if use_cachehier { "cachehier" } else { "bare_metal" },
                            bpu_mode.as_str(),
                            res.halted,
                            res.exit_code
                        );
                        match res.verdict {
                            CosimVerdict::Green => 0,
                            CosimVerdict::Mismatch => 1,
                            CosimVerdict::Error => 2,
                        }
                    }
                    Err(e) => {
                        eprintln!("ERROR: {e}");
                        2
                    }
                }
            } else if use_cachehier {
                match bpu_mode {
                    BpuMode::OneCycleGshare => run_standalone_cachehier::<false, 2, CPRED_GSHARE, CPRED_GSHARE, 1, 4, 36, 1, 8, false, 8, false, 8>(&elf, ch_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::OneCycleBimodal => run_standalone_cachehier::<false, 2, CPRED_BIMODAL, CPRED_BIMODAL, 1, 4, 36, 1, 8, false, 8, false, 8>(&elf, ch_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2Gshare => run_standalone_cachehier::<true, 2, CPRED_GSHARE, CPRED_GSHARE, 1, 4, 36, 1, 8, false, 8, false, 8>(&elf, ch_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2Bimodal => run_standalone_cachehier::<true, 2, CPRED_BIMODAL, CPRED_BIMODAL, 1, 4, 36, 1, 8, false, 8, false, 8>(&elf, ch_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2Tage => run_standalone_cachehier::<true, 4, CPRED_GSHARE, CPRED_TAGE, 1, 4, 36, 1, 8, false, 8, false, 8>(&elf, ch_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2TageSc => run_standalone_cachehier::<true, 5, CPRED_GSHARE, CPRED_TAGE, 1, 4, 36, 1, 8, false, 8, false, 8>(&elf, ch_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2TageDual => run_standalone_cachehier::<true, 4, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, false, 8, false, 8>(&elf, ch_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2TageScDual => run_standalone_cachehier::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, false, 8, false, 8>(&elf, ch_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2TagePaired => run_standalone_cachehier::<true, 4, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, true, 16, false, 8>(&elf, ch_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2TageScPaired => run_standalone_cachehier::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, true, 16, false, 8>(&elf, ch_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2TageScPaired4 => run_standalone_cachehier::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, true, 16, false, 4>(&elf, ch_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2TageScTrace => run_standalone_cachehier::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, true, 16, true, 8>(&elf, ch_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2TageScTrace4 => run_standalone_cachehier::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, true, 16, true, 4>(&elf, ch_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                }
            } else {
                match bpu_mode {
                    BpuMode::OneCycleGshare => run_standalone_bare_metal::<false, 2, CPRED_GSHARE, CPRED_GSHARE, 1, false, 8, false, 8>(&elf, tb_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::OneCycleBimodal => run_standalone_bare_metal::<false, 2, CPRED_BIMODAL, CPRED_BIMODAL, 1, false, 8, false, 8>(&elf, tb_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2Gshare => run_standalone_bare_metal::<true, 2, CPRED_GSHARE, CPRED_GSHARE, 1, false, 8, false, 8>(&elf, tb_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2Bimodal => run_standalone_bare_metal::<true, 2, CPRED_BIMODAL, CPRED_BIMODAL, 1, false, 8, false, 8>(&elf, tb_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2Tage => run_standalone_bare_metal::<true, 4, CPRED_GSHARE, CPRED_TAGE, 1, false, 8, false, 8>(&elf, tb_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2TageSc => run_standalone_bare_metal::<true, 5, CPRED_GSHARE, CPRED_TAGE, 1, false, 8, false, 8>(&elf, tb_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2TageDual => run_standalone_bare_metal::<true, 4, CPRED_GSHARE, CPRED_TAGE, 2, false, 8, false, 8>(&elf, tb_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2TageScDual => run_standalone_bare_metal::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, false, 8, false, 8>(&elf, tb_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2TagePaired => run_standalone_bare_metal::<true, 4, CPRED_GSHARE, CPRED_TAGE, 2, true, 16, false, 8>(&elf, tb_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2TageScPaired => run_standalone_bare_metal::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, true, 16, false, 8>(&elf, tb_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2TageScPaired4 => run_standalone_bare_metal::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, true, 16, false, 4>(&elf, tb_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2TageScTrace => run_standalone_bare_metal::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, true, 16, true, 8>(&elf, tb_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                    BpuMode::L2TageScTrace4 => run_standalone_bare_metal::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, true, 16, true, 4>(&elf, tb_cfg, &fst_path, &fst_range, bpu_mode.as_str()),
                }
            }
        })
        .expect("spawn nova_run thread");

    ExitCode::from(handle.join().unwrap_or(2))
}
