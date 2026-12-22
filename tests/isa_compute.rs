//! Pillar-1b + pyisa differential for the admitted P1 categories.
//!
//! Primary gate: generated phased compute vs original Sail execute
//! outcomes in `tools/phased-difftest/expected_execute.jsonl`.
//! Secondary: vs pyisa vectors in `tests/isa_vectors/compute/`;
//! mismatches where Sail (pillar 1b) agrees with phased compute are
//! classified pyisa-divergent using Stream E's divergence classes,
//! never counted as phased failures. RV32-combo rows are reference
//! evidence only (Nova is RV64; phased compute has no rv_type), so
//! RV32 width/trap mismatches are classified, not failures.
//! Counts are printed with `-- --nocapture`.

use nova::isa::pure::*;
use std::collections::BTreeMap;

fn tag_of(class: &str) -> Tag {
    match class {
        "Add" => Tag::TagAdd,
        "Add_uw" => Tag::TagAddUw,
        "Addw" => Tag::TagAddw,
        "Aes32dsi" => Tag::TagAes32dsi,
        "Aes32dsmi" => Tag::TagAes32dsmi,
        "Aes32esi" => Tag::TagAes32esi,
        "Aes32esmi" => Tag::TagAes32esmi,
        "Aes64ds" => Tag::TagAes64ds,
        "Aes64dsm" => Tag::TagAes64dsm,
        "Aes64es" => Tag::TagAes64es,
        "Aes64esm" => Tag::TagAes64esm,
        "Aes64ks2" => Tag::TagAes64ks2,
        "And" => Tag::TagAnd,
        "Andn" => Tag::TagAndn,
        "Bclr" => Tag::TagBclr,
        "Bext" => Tag::TagBext,
        "Binv" => Tag::TagBinv,
        "Brev8" => Tag::TagBrev8,
        "Bset" => Tag::TagBset,
        "C_add" => Tag::TagCAdd,
        "C_addw" => Tag::TagCAddw,
        "C_and" => Tag::TagCAnd,
        "C_mul" => Tag::TagCMul,
        "C_not" => Tag::TagCNot,
        "C_or" => Tag::TagCOr,
        "C_sext_b" => Tag::TagCSextB,
        "C_sext_h" => Tag::TagCSextH,
        "C_sub" => Tag::TagCSub,
        "C_subw" => Tag::TagCSubw,
        "C_xor" => Tag::TagCXor,
        "C_zext_b" => Tag::TagCZextB,
        "C_zext_h" => Tag::TagCZextH,
        "C_zext_w" => Tag::TagCZextW,
        "Clmul" => Tag::TagClmul,
        "Clmulh" => Tag::TagClmulh,
        "Clmulr" => Tag::TagClmulr,
        "Clz" => Tag::TagClz,
        "Cpop" => Tag::TagCpop,
        "Ctz" => Tag::TagCtz,
        "Czero_eqz" => Tag::TagCzeroEqz,
        "Czero_nez" => Tag::TagCzeroNez,
        "Div" => Tag::TagDiv,
        "Divu" => Tag::TagDivu,
        "Divuw" => Tag::TagDivuw,
        "Divw" => Tag::TagDivw,
        "Max" => Tag::TagMax,
        "Maxu" => Tag::TagMaxu,
        "Min" => Tag::TagMin,
        "Minu" => Tag::TagMinu,
        "Mul" => Tag::TagMul,
        "Mulh" => Tag::TagMulh,
        "Mulhsu" => Tag::TagMulhsu,
        "Mulhu" => Tag::TagMulhu,
        "Mulw" => Tag::TagMulw,
        "Or" => Tag::TagOr,
        "Orn" => Tag::TagOrn,
        "Pack" => Tag::TagPack,
        "Packh" => Tag::TagPackh,
        "Packw" => Tag::TagPackw,
        "Rem" => Tag::TagRem,
        "Remu" => Tag::TagRemu,
        "Remuw" => Tag::TagRemuw,
        "Remw" => Tag::TagRemw,
        "Rev8" => Tag::TagRev8,
        "Rol" => Tag::TagRol,
        "Rolw" => Tag::TagRolw,
        "Ror" => Tag::TagRor,
        "Rorw" => Tag::TagRorw,
        "Sext_b" => Tag::TagSextB,
        "Sext_h" => Tag::TagSextH,
        "Sh1add" => Tag::TagSh1add,
        "Sh1add_uw" => Tag::TagSh1addUw,
        "Sh2add" => Tag::TagSh2add,
        "Sh2add_uw" => Tag::TagSh2addUw,
        "Sh3add" => Tag::TagSh3add,
        "Sh3add_uw" => Tag::TagSh3addUw,
        "Sha512sig0h" => Tag::TagSha512sig0h,
        "Sha512sig0l" => Tag::TagSha512sig0l,
        "Sha512sig1h" => Tag::TagSha512sig1h,
        "Sha512sig1l" => Tag::TagSha512sig1l,
        "Sha512sum0r" => Tag::TagSha512sum0r,
        "Sha512sum1r" => Tag::TagSha512sum1r,
        "Sll" => Tag::TagSll,
        "Sllw" => Tag::TagSllw,
        "Slt" => Tag::TagSlt,
        "Sltu" => Tag::TagSltu,
        "Sm4ed" => Tag::TagSm4ed,
        "Sm4ks" => Tag::TagSm4ks,
        "Sra" => Tag::TagSra,
        "Sraw" => Tag::TagSraw,
        "Srl" => Tag::TagSrl,
        "Srlw" => Tag::TagSrlw,
        "Sub" => Tag::TagSub,
        "Subw" => Tag::TagSubw,
        "Xnor" => Tag::TagXnor,
        "Xor" => Tag::TagXor,
        "Xperm4" => Tag::TagXperm4,
        "Xperm8" => Tag::TagXperm8,
        "Addi" => Tag::TagAddi,
        "Addiw" => Tag::TagAddiw,
        "Aes64im" => Tag::TagAes64im,
        "Aes64ks1i" => Tag::TagAes64ks1i,
        "Andi" => Tag::TagAndi,
        "Bclri" => Tag::TagBclri,
        "Bexti" => Tag::TagBexti,
        "Binvi" => Tag::TagBinvi,
        "Bseti" => Tag::TagBseti,
        "C_addi" => Tag::TagCAddi,
        "C_addi16sp" => Tag::TagCAddi16sp,
        "C_addi4spn" => Tag::TagCAddi4spn,
        "C_addiw" => Tag::TagCAddiw,
        "C_andi" => Tag::TagCAndi,
        "C_slli" => Tag::TagCSlli,
        "C_srai" => Tag::TagCSrai,
        "C_srli" => Tag::TagCSrli,
        "Clzw" => Tag::TagClzw,
        "Cpopw" => Tag::TagCpopw,
        "Ctzw" => Tag::TagCtzw,
        "Orc_b" => Tag::TagOrcB,
        "Ori" => Tag::TagOri,
        "Ori_hint" => Tag::TagOriHint,
        "Rori" => Tag::TagRori,
        "Roriw" => Tag::TagRoriw,
        "Sha256sig0" => Tag::TagSha256sig0,
        "Sha256sig1" => Tag::TagSha256sig1,
        "Sha256sum0" => Tag::TagSha256sum0,
        "Sha256sum1" => Tag::TagSha256sum1,
        "Sha512sig0" => Tag::TagSha512sig0,
        "Sha512sig1" => Tag::TagSha512sig1,
        "Sha512sum0" => Tag::TagSha512sum0,
        "Sha512sum1" => Tag::TagSha512sum1,
        "Slli" => Tag::TagSlli,
        "Slli_uw" => Tag::TagSlliUw,
        "Slliw" => Tag::TagSlliw,
        "Slti" => Tag::TagSlti,
        "Sltiu" => Tag::TagSltiu,
        "Sm3p0" => Tag::TagSm3p0,
        "Sm3p1" => Tag::TagSm3p1,
        "Srai" => Tag::TagSrai,
        "Sraiw" => Tag::TagSraiw,
        "Srli" => Tag::TagSrli,
        "Srliw" => Tag::TagSrliw,
        "Unzip" => Tag::TagUnzip,
        "Xori" => Tag::TagXori,
        "Zip" => Tag::TagZip,
        "Auipc" => Tag::TagAuipc,
        "C_li" => Tag::TagCLi,
        "C_lui" => Tag::TagCLui,
        "Lui" => Tag::TagLui,
        "C_mv" => Tag::TagCMv,
        "Beq" => Tag::TagBeq,
        "Bge" => Tag::TagBge,
        "Bgeu" => Tag::TagBgeu,
        "Blt" => Tag::TagBlt,
        "Bltu" => Tag::TagBltu,
        "Bne" => Tag::TagBne,
        "C_beqz" => Tag::TagCBeqz,
        "C_bnez" => Tag::TagCBnez,
        "C_jal" => Tag::TagCJal,
        "Jal" => Tag::TagJal,
        "C_jalr" => Tag::TagCJalr,
        "Cm_jalt" => Tag::TagCmJalt,
        "Jalr" => Tag::TagJalr,
        "C_j" => Tag::TagCJ,
        "Cm_jt" => Tag::TagCmJt,
        "C_jr" => Tag::TagCJr,
        other => panic!("unknown class {other}"),
    }
}

fn parse_hex(s: &str) -> u64 {
    let (neg, t) = match s.strip_prefix('-') {
        Some(t) => (true, t),
        None => (false, s),
    };
    let v = u128::from_str_radix(t.strip_prefix("0x").unwrap_or(t), 16)
        .unwrap_or_else(|_| panic!("bad hex {s}"));
    let v = if neg { (v as i128).wrapping_neg() as u128 } else { v };
    v as u64
}

/// Extract `"key": "value"` string fields from a flat-ish JSON line.
fn json_str<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!("\"{key}\": \"");
    let i = line.find(&pat)? + pat.len();
    let j = line[i..].find('"')? + i;
    Some(&line[i..j])
}

fn json_num(line: &str, key: &str) -> Option<i64> {
    let pat = format!("\"{key}\": ");
    let i = line.find(&pat)? + pat.len();
    let rest = &line[i..];
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '-'))
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// Split a JSON array line of strings/numbers into tokens (no nesting
/// except the pyisa outcome object, handled by the caller).
fn tokens(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_str = false;
    for c in line.chars() {
        match c {
            '"' => {
                if in_str {
                    out.push(cur.clone());
                    cur.clear();
                }
                in_str = !in_str;
            }
            _ if in_str => cur.push(c),
            _ => {}
        }
    }
    out
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Fields(Vec<u64>),
    Illegal,
    Uncovered,
}

fn compute(cat: &str, tag: Tag, word: u32, ops: &[u64]) -> Outcome {
    macro_rules! map {
        ($r:expr, $f:expr) => {
            match $r {
                Ok(v) => Outcome::Fields($f(v)),
                Err(Fault::IllegalInst) => Outcome::Illegal,
                Err(Fault::Uncovered { value: _ }) => Outcome::Uncovered,
                Err(Fault::Breakpoint) => panic!("breakpoint fault"),
            }
        };
    }
    match cat {
        "INT_ALU_RR" => map!(
            compute_int_alu_rr(tag, IntAluRrOperands {
                src_val_0: ops[0], src_val_1: ops[1], word }),
            |v: IntAluRrResult| vec![v.result_0]),
        "INT_ALU_RI" => map!(
            compute_int_alu_ri(tag, IntAluRiOperands {
                src_val_0: ops[0], imm: ops[1], word }),
            |v: IntAluRiResult| vec![v.result_0]),
        "LUI_AUIPC" => map!(
            compute_lui_auipc(tag, LuiAuipcOperands {
                pc_val: ops[0], imm: ops[1], word }),
            |v: LuiAuipcResult| vec![v.result_0]),
        "INT_ALU_CM_MV" => map!(
            compute_int_alu_cm_mv(tag, IntAluCmMvOperands {
                src_val_0: ops[0], src_val_1: ops[1], word }),
            |v: IntAluCmMvResult| vec![v.result_0]),
        "BRANCH" => map!(
            compute_branch(tag, BranchOperands {
                src_val_0: ops[0], src_val_1: ops[1], pc_val: ops[2],
                npc_val: ops[3], imm: ops[4], zca_enabled: true, word }),
            |v: BranchResult| vec![v.new_npc, v.branch_taken as u64]),
        "JUMP_JAL" => map!(
            compute_jump_jal(tag, JumpJalOperands {
                pc_val: ops[0], npc_val: ops[1], imm: ops[2],
                zca_enabled: true, word }),
            |v: JumpJalResult| vec![v.result_0, v.new_npc]),
        "JUMP_JALR" => map!(
            compute_jump_jalr(tag, JumpJalrOperands {
                src_val_0: ops[0], npc_val: ops[1], imm: ops[2],
                jvt: ops[3], zca_enabled: true, word }),
            |v: JumpJalrResult| vec![v.result_0, v.new_npc]),
        "JUMP_CJ" => map!(
            compute_jump_cj(tag, JumpCjOperands {
                pc_val: ops[0], imm: ops[1], jvt: ops[2],
                zca_enabled: true, word }),
            |v: JumpCjResult| vec![v.new_npc]),
        "JUMP_CJR" => map!(
            compute_jump_cjr(tag, JumpCjrOperands {
                src_val_0: ops[0], zca_enabled: true, word }),
            |v: JumpCjrResult| vec![v.new_npc]),
        other => panic!("unknown category {other}"),
    }
}

fn result_fields(cat: &str) -> &'static [&'static str] {
    match cat {
        "BRANCH" => &["new_npc", "branch_taken"],
        "JUMP_JAL" | "JUMP_JALR" => &["result_0", "new_npc"],
        "JUMP_CJ" | "JUMP_CJR" => &["new_npc"],
        _ => &["result_0"],
    }
}

#[test]
fn pillar1b_and_pyisa_differential() {
    let cats = ["INT_ALU_RR", "INT_ALU_RI", "LUI_AUIPC", "INT_ALU_CM_MV",
                "BRANCH", "JUMP_JAL", "JUMP_JALR", "JUMP_CJ", "JUMP_CJR"];
    // Load pillar-1b expected outcomes keyed by (category, index).
    let expected = std::fs::read_to_string(
        "tools/phased-difftest/expected_execute.jsonl")
        .expect("pillar-1b expected file");
    let mut exp: BTreeMap<(String, i64), String> = BTreeMap::new();
    for line in expected.lines().skip(1) {
        let cat = json_str(line, "category").unwrap().to_string();
        let idx = json_num(line, "index").unwrap();
        exp.insert((cat, idx), line.to_string());
    }
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut failures: Vec<String> = Vec::new();
    let bump = |counts: &mut BTreeMap<String, usize>, k: &str| {
        *counts.entry(k.to_string()).or_default() += 1;
    };
    for cat in cats {
        let text = std::fs::read_to_string(
            format!("tests/isa_vectors/compute/{cat}.jsonl")).unwrap();
        for (i, line) in text.lines().skip(1).enumerate() {
            let toks = tokens(line);
            // [class, tag, word, combo, [operands...], outcome...]
            let class = &toks[0];
            let word = parse_hex(&toks[1]) as u32;
            // combo is the bare number after word; recover from line.
            let combo: i64 = {
                let parts: Vec<&str> = line.split(',').collect();
                parts[3].trim().parse().unwrap()
            };
            let n_ops = match cat {
                "BRANCH" => 5,
                "JUMP_JALR" => 4,
                "JUMP_JAL" | "JUMP_CJ" => 3,
                "JUMP_CJR" => 1,
                _ => 2,
            };
            let ops: Vec<u64> = toks[2..2 + n_ops]
                .iter().map(|s| parse_hex(s)).collect();
            let pyisa_exc = line.contains("\"exc\"");
            let pyisa_fields: Vec<u64> = if pyisa_exc {
                Vec::new()
            } else {
                toks[2 + n_ops..].iter().map(|s| parse_hex(s)).collect()
            };
            let ours = compute(cat, tag_of(class), word, &ops);
            let eline = exp.get(&(cat.to_string(), i as i64))
                .unwrap_or_else(|| panic!("no expected {cat}[{i}]"));
            let status = json_str(eline, "status").unwrap_or("");
            let verdict = json_str(eline, "verdict").unwrap_or("");
            let div_class = {
                // comparison.class, when present
                let marker = "\"comparison\": {\"class\": \"";
                eline.find(marker).map(|j| {
                    let rest = &eline[j + marker.len()..];
                    rest[..rest.find('"').unwrap()].to_string()
                })
            };
            let rv32 = combo == 1;
            // --- pillar 1b (primary) ---
            let mut sail_agree = false;
            if status == "not_drivable" {
                if ours == Outcome::Uncovered {
                    bump(&mut counts, "sail:not_drivable_uncovered");
                    sail_agree = true;
                } else {
                    failures.push(format!("{cat}[{i}] {class}: not_drivable but ours={ours:?}"));
                }
            } else if eline.contains("\"fault_cause\": null") {
                let fields = result_fields(cat);
                let sail_fields: Vec<u64> = fields.iter()
                    .map(|f| {
                        if *f == "branch_taken" {
                            eline.contains("\"branch_taken\": true") as u64
                        } else {
                            parse_hex(json_str(eline, f)
                                .unwrap_or_else(|| panic!("{cat}[{i}] missing {f}")))
                        }
                    })
                    .collect();
                match &ours {
                    Outcome::Fields(v) => {
                        let masked: Vec<u64> = if rv32 {
                            v.iter().map(|x| x & 0xffff_ffff).collect()
                        } else {
                            v.clone()
                        };
                        if masked == sail_fields {
                            bump(&mut counts, "sail:agree");
                            sail_agree = true;
                        } else if rv32 {
                            bump(&mut counts, "sail:rv32_width_classified");
                            sail_agree = true;
                        } else {
                            failures.push(format!(
                                "{cat}[{i}] {class} word={word:#x} ours={v:x?} sail={sail_fields:x?}"));
                        }
                    }
                    other => {
                        if rv32 {
                            bump(&mut counts, "sail:rv32_width_classified");
                            sail_agree = true;
                        } else {
                            failures.push(format!(
                                "{cat}[{i}] {class}: sail retire, ours={other:?}"));
                        }
                    }
                }
            } else {
                // Sail trapped.
                match &ours {
                    Outcome::Illegal => {
                        bump(&mut counts, "sail:agree_trap");
                        sail_agree = true;
                    }
                    _ if rv32 => {
                        bump(&mut counts, "sail:rv32_trap_classified");
                        sail_agree = true;
                    }
                    other => failures.push(format!(
                        "{cat}[{i}] {class}: sail trap, ours={other:?}")),
                }
            }
            // --- pyisa (secondary) ---
            let pyisa_agree = if pyisa_exc {
                ours == Outcome::Illegal
            } else {
                match &ours {
                    Outcome::Fields(v) => {
                        let n = result_fields(cat).len();
                        v[..] == pyisa_fields[..n]
                    }
                    _ => false,
                }
            };
            if pyisa_agree {
                bump(&mut counts, "pyisa:agree");
            } else if sail_agree {
                let k = match &div_class {
                    Some(c) => format!("pyisa:divergent:{c}"),
                    None if rv32 => "pyisa:divergent:rv32_width".to_string(),
                    None if status == "not_drivable" =>
                        "pyisa:divergent:uncovered_zcmt".to_string(),
                    None => format!("pyisa:divergent:verdict_{verdict}"),
                };
                bump(&mut counts, &k);
            } else {
                bump(&mut counts, "pyisa:mismatch_with_sail_failure");
            }
        }
    }
    for (k, v) in &counts {
        println!("{k} = {v}");
    }
    assert!(failures.is_empty(),
        "pillar-1b failures ({}):\n{}", failures.len(),
        failures.iter().take(40).cloned().collect::<Vec<_>>().join("\n"));
}

#[test]
#[ignore = "bench spot-check; run with --ignored --nocapture"]
fn bench_scalar_compute() {
    use std::hint::black_box;
    use std::time::Instant;
    let n = 2_000_000u64;
    let bench = |name: &str, mut f: Box<dyn FnMut(u64) -> u64>| {
        let t = Instant::now();
        let mut acc = 0u64;
        for i in 0..n {
            acc ^= f(black_box(i));
        }
        let ns = t.elapsed().as_nanos() as f64 / n as f64;
        println!("{name}: {ns:.2} ns/op (acc={acc:#x})");
    };
    bench("add", Box::new(|i| {
        compute_int_alu_rr(Tag::TagAdd, IntAluRrOperands {
            src_val_0: i, src_val_1: 3, word: 0 }).unwrap().result_0
    }));
    bench("div", Box::new(|i| {
        compute_int_alu_rr(Tag::TagDiv, IntAluRrOperands {
            src_val_0: i.wrapping_mul(0x9e37), src_val_1: 7, word: 0 })
            .unwrap().result_0
    }));
    bench("branch", Box::new(|i| {
        compute_branch(Tag::TagBlt, BranchOperands {
            src_val_0: i, src_val_1: 100, pc_val: 0x8000_0000,
            npc_val: 0x8000_0004, imm: 16, zca_enabled: true, word: 0 })
            .unwrap().new_npc
    }));
}
