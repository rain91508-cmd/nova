//! Upstream RISC-V Sail co-simulation support for `O3CoreBareMetalTb` (Nova).
//!
//! Uses an unmodified upstream `riscv-isa-sail` RV64 simulator (e.g.
//! `sail_riscv_sim` / `riscv_sim_RV64`, NOT the codegen-fork pyisa) to parse
//! commit events and compare them against Nova's retired instructions.

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::tb::bare_metal_tb::{BareMetalConfig, O3CoreBareMetalTb};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SailRegWrite {
    pub kind: u8, // 0 = int, 1 = fp
    pub reg: u32,
    pub val: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SailMemWrite {
    pub pa: u64,
    pub size: usize,
    pub data: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SailCommitEvent {
    pub pc: u64,
    pub insn: u32,
    pub priv_level: u8,
    pub trapped: bool,
    pub cause: u64,
    pub tval: u64,
    pub reg_writes: Vec<SailRegWrite>,
    pub mem_writes: Vec<SailMemWrite>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CosimMismatch {
    pub step_index: usize,
    pub field: &'static str,
    pub nova_val: String,
    pub sail_val: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SailCosimConfig {
    pub sail_bin: PathBuf,
    pub sail_config: Option<PathBuf>,
    pub trace_output: Option<PathBuf>,
    pub extra_args: Vec<String>,
    pub strict_insn: bool,
    pub strict_mem_writes: bool,
}

impl SailCosimConfig {
    pub fn from_env_or_default(sail_bin: impl Into<PathBuf>) -> Self {
        let sail_config = std::env::var_os("PYO3_SAIL_CONFIG").map(PathBuf::from);
        Self {
            sail_bin: sail_bin.into(),
            sail_config,
            trace_output: None,
            extra_args: Vec::new(),
            strict_insn: false,
            strict_mem_writes: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SailCosimResult {
    pub events_loaded: usize,
    pub compared_steps: usize,
    pub halted: bool,
    pub exit_code: Option<u64>,
    pub mismatches: Vec<CosimMismatch>,
}

fn parse_u64_flex(s: &str) -> Option<u64> {
    let t = s.trim().trim_matches('"');
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        t.parse::<u64>().ok()
    }
}

fn extract_json_u64(line: &str, key: &str) -> Option<u64> {
    let pat = format!("\"{key}\"");
    let idx = line.find(&pat)?;
    let rest = &line[idx + pat.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    if let Some(after_q) = after.strip_prefix('"') {
        let end_q = after_q.find('"')?;
        parse_u64_flex(&after_q[..end_q])
    } else {
        let end = after.find([',', '}', ']']).unwrap_or(after.len());
        parse_u64_flex(&after[..end])
    }
}

fn extract_json_bool(line: &str, key: &str) -> bool {
    let pat = format!("\"{key}\"");
    if let Some(idx) = line.find(&pat) {
        let rest = &line[idx + pat.len()..];
        if let Some(colon) = rest.find(':') {
            return rest[colon + 1..].trim_start().starts_with("true");
        }
    }
    false
}

/// Parse a single JSONL or text commit trace line from upstream Sail.
pub fn parse_sail_trace_line(line: &str) -> Option<SailCommitEvent> {
    let s = line.trim();
    if s.is_empty() {
        return None;
    }
    if s.starts_with('{') {
        let pc = extract_json_u64(s, "pc")?;
        let insn = extract_json_u64(s, "insn")
            .or_else(|| extract_json_u64(s, "inst"))
            .unwrap_or(0) as u32;
        let priv_level = extract_json_u64(s, "priv").unwrap_or(3) as u8;
        let trapped = extract_json_bool(s, "trapped");
        let cause = extract_json_u64(s, "cause").unwrap_or(0);
        let tval = extract_json_u64(s, "tval").unwrap_or(0);

        let mut reg_writes = Vec::new();
        if let Some(idx) = s.find("\"reg_writes\"") {
            let sub = &s[idx..];
            let mut pos = 0;
            while let Some(r_off) = sub[pos..].find("\"reg\"") {
                let r_slice = &sub[pos + r_off..];
                if let Some(reg) = extract_json_u64(r_slice, "reg") {
                    let kind = extract_json_u64(r_slice, "kind").unwrap_or(0) as u8;
                    let val = extract_json_u64(r_slice, "val").unwrap_or(0);
                    reg_writes.push(SailRegWrite {
                        kind,
                        reg: reg as u32,
                        val,
                    });
                }
                pos += r_off + 5;
            }
        }

        let mut mem_writes = Vec::new();
        if let Some(idx) = s.find("\"mem_writes\"") {
            let sub = &s[idx..];
            let mut pos = 0;
            while let Some(p_off) = sub[pos..].find("\"pa\"") {
                let p_slice = &sub[pos + p_off..];
                if let Some(pa) = extract_json_u64(p_slice, "pa") {
                    let size = extract_json_u64(p_slice, "size").unwrap_or(8) as usize;
                    let data = extract_json_u64(p_slice, "data")
                        .or_else(|| extract_json_u64(p_slice, "val"))
                        .unwrap_or(0);
                    mem_writes.push(SailMemWrite { pa, size, data });
                }
                pos += p_off + 4;
            }
        }

        return Some(SailCommitEvent {
            pc,
            insn,
            priv_level,
            trapped,
            cause,
            tval,
            reg_writes,
            mem_writes,
        });
    }

    // Text fallback: e.g. "0x80000000: insn=0x00a00093 x1 <- 0xa mem[0x80002000](8B) <- 0x2a"
    let pc = if let Some(pos) = s.find("0x").or_else(|| s.find("0X")) {
        let end = s[pos..]
            .find(|c: char| !c.is_ascii_hexdigit() && c != 'x' && c != 'X')
            .map(|i| pos + i)
            .unwrap_or(s.len());
        parse_u64_flex(&s[pos..end])?
    } else {
        return None;
    };

    let mut insn = 0u32;
    if let Some(pos) = s.find("insn=").or_else(|| s.find("inst=")) {
        let after = &s[pos + 5..];
        let end = after
            .find(|c: char| c.is_whitespace())
            .unwrap_or(after.len());
        insn = parse_u64_flex(&after[..end]).unwrap_or(0) as u32;
    }

    let mut reg_writes = Vec::new();
    let mut search_from = 0;
    while let Some(rel) = s[search_from..].find("x") {
        let abs = search_from + rel;
        let digits_start = abs + 1;
        let digits_end = s[digits_start..]
            .find(|c: char| !c.is_ascii_digit())
            .map(|i| digits_start + i)
            .unwrap_or(s.len());
        if digits_end > digits_start {
            if let Ok(reg) = s[digits_start..digits_end].parse::<u32>() {
                let rest = s[digits_end..].trim_start();
                if let Some(after_arrow) = rest.strip_prefix("<-") {
                    let val_str = after_arrow
                        .trim_start()
                        .split_whitespace()
                        .next()
                        .unwrap_or("");
                    if let Some(val) = parse_u64_flex(val_str) {
                        reg_writes.push(SailRegWrite {
                            kind: 0,
                            reg,
                            val,
                        });
                    }
                }
            }
        }
        search_from = digits_end;
    }

    let mut mem_writes = Vec::new();
    let mut m_from = 0;
    while let Some(rel) = s[m_from..].find("mem[") {
        let abs = m_from + rel + 4;
        if let Some(close) = s[abs..].find(']') {
            let addr_str = &s[abs..abs + close];
            if let Some(pa) = parse_u64_flex(addr_str) {
                let after_bracket = &s[abs + close + 1..];
                let mut size = 8usize;
                let mut arrow_search = after_bracket;
                if let Some(paren_open) = after_bracket.find('(') {
                    if let Some(paren_close) = after_bracket[paren_open..].find('B') {
                        if let Ok(sz) = after_bracket[paren_open + 1..paren_open + paren_close]
                            .trim()
                            .parse::<usize>()
                        {
                            size = sz;
                        }
                        arrow_search = &after_bracket[paren_open + paren_close + 1..];
                    }
                }
                if let Some(arrow) = arrow_search.find("<-") {
                    let val_str = arrow_search[arrow + 2..]
                        .trim_start()
                        .split_whitespace()
                        .next()
                        .unwrap_or("");
                    if let Some(data) = parse_u64_flex(val_str) {
                        mem_writes.push(SailMemWrite { pa, size, data });
                    }
                }
            }
            m_from = abs + close + 1;
        } else {
            break;
        }
    }

    Some(SailCommitEvent {
        pc,
        insn,
        priv_level: 3,
        trapped: false,
        cause: 0,
        tval: 0,
        reg_writes,
        mem_writes,
    })
}

pub fn load_sail_trace(path: &Path) -> std::io::Result<Vec<SailCommitEvent>> {
    let f = File::open(path)?;
    let reader = BufReader::new(f);
    let mut events = Vec::new();
    for line in reader.lines() {
        let l = line?;
        if let Some(ev) = parse_sail_trace_line(&l) {
            events.push(ev);
        }
    }
    Ok(events)
}

pub fn run_upstream_sail_trace(
    cfg: &SailCosimConfig,
    elf_path: &Path,
    trace_path: &Path,
) -> Result<Vec<SailCommitEvent>, String> {
    if !cfg.sail_bin.is_file() {
        return Err(format!(
            "upstream Sail simulator binary not found: {}",
            cfg.sail_bin.display()
        ));
    }
    let mut cmd = Command::new(&cfg.sail_bin);
    if let Some(ref scfg) = cfg.sail_config {
        cmd.arg("--config").arg(scfg);
    }
    cmd.arg("--trace-output").arg(trace_path);
    for arg in &cfg.extra_args {
        cmd.arg(arg);
    }
    cmd.arg(elf_path);

    let out = cmd
        .output()
        .map_err(|e| format!("failed to launch Sail simulator: {e}"))?;
    if !out.status.success() && !trace_path.exists() {
        return Err(format!(
            "Sail simulator exited with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    load_sail_trace(trace_path).map_err(|e| format!("failed to read Sail trace: {e}"))
}

/// Run Nova's `O3CoreBareMetalTb` in lockstep against pre-recorded or
/// freshly captured upstream Sail commit events.
pub fn run_cosim_with_sail_events(
    tb: &mut O3CoreBareMetalTb,
    cfg: &SailCosimConfig,
    events: &[SailCommitEvent],
) -> SailCosimResult {
    let mut mismatches = Vec::new();
    let mut compared_steps = 0usize;
    let mut last_committed = tb
        .core
        .control
        .commit
        .borrow()
        .state_committed_inst_count[0];
    let mut cycles_used = 0u64;
    let max_cycles = tb.cfg.max_cycles.max(1);

    while !tb.halted && compared_steps < events.len() && cycles_used < max_cycles {
        tb.sim_tick();
        cycles_used += 1;

        let now_committed = tb
            .core
            .control
            .commit
            .borrow()
            .state_committed_inst_count[0];
        if now_committed <= last_committed {
            continue;
        }
        let retired_delta = (now_committed - last_committed) as usize;
        last_committed = now_committed;

        let nova_next_pc = tb.core.control.commit.borrow().state_pc[0];
        let base_pc = nova_next_pc.wrapping_sub((retired_delta as u64) * 4);
        for r_idx in 0..retired_delta {
            if compared_steps >= events.len() {
                break;
            }
            let sev = &events[compared_steps];
            let nova_pc = base_pc.wrapping_add((r_idx as u64) * 4);
            if nova_pc != sev.pc && nova_next_pc != sev.pc {
                mismatches.push(CosimMismatch {
                    step_index: compared_steps,
                    field: "pc",
                    nova_val: format!("{nova_pc:#x}"),
                    sail_val: format!("{:#x}", sev.pc),
                });
            }
            if cfg.strict_insn && sev.insn != 0 {
                let nova_insn = tb.mem_read(nova_pc, 4) as u32;
                if nova_insn != sev.insn {
                    mismatches.push(CosimMismatch {
                        step_index: compared_steps,
                        field: "insn",
                        nova_val: format!("{nova_insn:#x}"),
                        sail_val: format!("{:#x}", sev.insn),
                    });
                }
            }
            for rw in &sev.reg_writes {
                if rw.kind == 0 && rw.reg > 0 && rw.reg < 32 {
                    let nova_val = tb.read_xreg(rw.reg as usize);
                    if nova_val != rw.val {
                        mismatches.push(CosimMismatch {
                            step_index: compared_steps,
                            field: "xreg",
                            nova_val: format!("x{}={nova_val:#x}", rw.reg),
                            sail_val: format!("x{}={:#x}", rw.reg, rw.val),
                        });
                    }
                }
            }
            if cfg.strict_mem_writes {
                for mw in &sev.mem_writes {
                    if mw.pa == tb.cfg.exit_addr {
                        continue;
                    }
                    let nova_val = tb.mem_read(mw.pa, mw.size);
                    if nova_val != mw.data {
                        mismatches.push(CosimMismatch {
                            step_index: compared_steps,
                            field: "mem_write",
                            nova_val: format!("pa={:#x} val={nova_val:#x}", mw.pa),
                            sail_val: format!("pa={:#x} val={:#x}", mw.pa, mw.data),
                        });
                    }
                }
            }
            compared_steps += 1;
        }
    }

    SailCosimResult {
        events_loaded: events.len(),
        compared_steps,
        halted: tb.halted,
        exit_code: tb.exit_code,
        mismatches,
    }
}

pub fn run_elf_cosim_with_sail(
    elf_path: &Path,
    tb_cfg: BareMetalConfig,
    sail_cfg: &SailCosimConfig,
) -> Result<SailCosimResult, String> {
    let events = if let Some(ref trace_path) = sail_cfg.trace_output {
        if trace_path.exists() {
            load_sail_trace(trace_path).map_err(|e| format!("failed to load trace: {e}"))?
        } else {
            run_upstream_sail_trace(sail_cfg, elf_path, trace_path)?
        }
    } else {
        let tmp_trace = std::env::temp_dir().join(format!(
            "nova_sail-cosim_{}.jsonl",
            std::process::id()
        ));
        let res = run_upstream_sail_trace(sail_cfg, elf_path, &tmp_trace);
        let _ = std::fs::remove_file(&tmp_trace);
        res?
    };

    let mut tb = O3CoreBareMetalTb::new(tb_cfg);
    tb.load_elf(elf_path)?;
    Ok(run_cosim_with_sail_events(&mut tb, sail_cfg, &events))
}
