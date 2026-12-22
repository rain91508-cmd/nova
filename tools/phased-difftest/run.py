#!/usr/bin/env python3
"""Pillar-1b harness: original Sail execute vs phased compute vectors.

Drives every admitted-category compute vector from tests/isa_vectors/
through the ORIGINAL upstream Sail model's execute semantics (execute-only
driver, drive.cpp) and writes expected_execute.jsonl: one record per
vector (including not-drivable ones, classified, never dropped) with the
Sail outcome mapped to phased-compute result fields, plus a mechanical
comparison against the pyisa outcome stored in the vector.

Operand-faithful driving: phased compute operands are abstract values, not
tied to the register indices in the encoding word (a vector may carry a
nonzero src_val for an x0 source field, or two different values for
aliased source fields). The mini-state therefore injects operand values
into registers, rewriting a source/destination register *field* to a
scratch register when the as-encoded field cannot hold the operand
(x0 source with nonzero operand, aliased sources with different values,
x0 destination whose writeback would be suppressed). Every rewrite is
flagged in the record; opcode/immediate fields are never rewritten.
Legality tied to a register field is preserved: c.jr/c.jalr/c.addiw with
a zero register field stay as encoded and trap illegal, as in Sail.

Usage:
  run.py --drive <drive-binary> [--vectors tests/isa_vectors]
         [--config sail/config/nova_rv64_v128_e64.json]
         [--out expected_execute.jsonl] [--report divergence_report.md]
         [--work-dir DIR]

The RV32 config is derived from the RV64 config (see derive_rv32_config);
the derivation is written to the work dir for inspection.
Nova-authored; no licence claim (Nova licence unchosen).
"""
import argparse
import collections
import copy
import json
import os
import subprocess
import sys
import tempfile
import time

CATEGORIES = [
    "INT_ALU_RR", "INT_ALU_RI", "LUI_AUIPC", "INT_ALU_CM_MV", "BRANCH",
    "JUMP_JAL", "JUMP_JALR", "JUMP_CJ", "JUMP_CJR",
]
COMBO_NAMES = ["rv64_zcd", "rv32_zcd", "rv64_zcmp_space"]
BASE_PC = 0x80000000
SENTINEL = 0x5A5A5A5A5A5A5A5A

# Classes upstream Sail cannot execute at all: no Zcmt in the model
# (validate_config carries a TODO for it), and the jump-table entry is a
# memory read through the jvt CSR, which the mini-state does not supply.
NOT_DRIVABLE = {
    "Cm_jt": "extension_absent_upstream_zcmt",
    "Cm_jalt": "extension_absent_upstream_zcmt",
}
# Zero register field is an illegal encoding for these classes (Sail
# encdec guards rs1/rsd != zreg); preserve, do not rewrite to scratch.
ILLEGAL_ZERO_SRC = {"C_jr", "C_jalr", "C_addiw"}
# Zero destination field is a hint encoding for these classes; the phased
# result is recovered by shadow-rewriting the field to a scratch register.
HINT_ZERO_DEST = {"C_addi", "C_slli", "C_li", "C_lui", "C_mv", "C_add"}

# Register spec -> (bit position, field width) in the encoding word.
# StackPointerReg/ReturnAddrReg have no field.
SPEC_FIELD = {
    "RS1": (15, 5), "RS2": (20, 5), "RD": (7, 5),
    "RC1": (7, 5), "RC2": (2, 5),
    "RP1 + 8": (7, 3), "RP2 + 8": (2, 3),
    "StackPointerReg": None, "ReturnAddrReg": None,
}
# Fixed encoding fields that the vector capture mutated while the pyisa
# decoder still decoded the class (its decode masks are looser than
# Sail's encdec guards). The as-encoded word is Sail-illegal; the driven
# encoding restores the canonical fixed field from the Sail encdec
# clause so the expected outcome is the class's execute semantics.
# Every such vector is flagged encoding_canonicalized and ledgered in
# the divergence report as a pyisa decode-mask divergence.
# Values are the imm12 field (bits 31:20), except Remuw (funct7).
CANONICAL_IMM12 = {
    "Clz": 0x600, "Ctz": 0x601, "Cpop": 0x602,
    "Sext_b": 0x604, "Sext_h": 0x605,
    "Clzw": 0x600, "Ctzw": 0x601, "Cpopw": 0x602,
    "Brev8": 0x687, "Orc_b": 0x287,
    "Zip": 0x08F, "Unzip": 0x08F,
    "Sha256sum0": 0x100, "Sha256sum1": 0x101,
    "Sha256sig0": 0x102, "Sha256sig1": 0x103,
    "Sha512sum0": 0x104, "Sha512sum1": 0x105,
    "Sha512sig0": 0x106, "Sha512sig1": 0x107,
    "Sm3p0": 0x108, "Sm3p1": 0x109,
    "Aes64im": 0x300,
}
# Rev8 imm12 differs by xlen in Sail encdec.
CANONICAL_IMM12_XLEN = {"Rev8": {64: 0x6B8, 32: 0x698}}
# Aes64ks1i imm12 = 0x310 | rnum, rnum from the imm operand (< 11 legal).
# Classes whose pyisa compute semantics diverge from Sail execute as a
# group (ledgered examples in the report; Sail result is expected).
CRYPTO_SEMANTICS_CLASSES = {
    "Aes32dsmi", "Aes32esmi", "Sm4ed", "Sm4ks",
    "Aes64ds", "Aes64dsm", "Aes64es", "Aes64esm", "Aes64ks2",
    "Aes64im", "Aes64ks1i",
    "Sha512sig0h", "Sha512sig0l", "Sha512sig1h", "Sha512sig1l",
    "Sha512sum0r", "Sha512sum1r",
}
SHIFT_IMM_CLASSES = {
    "Bclri", "Bexti", "Binvi", "Bseti", "Rori", "Roriw",
    "Slli", "Slliw", "Srli", "Srliw", "Srai", "Sraiw", "Slli_uw",
}

SCRATCH_5BIT = [31, 30, 29, 28, 27, 26, 25, 24]
SCRATCH_RP = [15, 14, 13, 12, 11, 10, 9, 8]


def spec_reg(spec, word):
    if spec == "StackPointerReg":
        return 2
    if spec == "ReturnAddrReg":
        return 1
    pos, width = SPEC_FIELD[spec]
    v = (word >> pos) & ((1 << width) - 1)
    return v + 8 if width == 3 else v


def set_field(word, spec, reg):
    pos, width = SPEC_FIELD[spec]
    v = reg - 8 if width == 3 else reg
    return (word & ~(((1 << width) - 1) << pos)) | (v << pos)


def hx(v):
    return "0x%x" % v


def parse_hex(s):
    return int(s, 16)


def derive_rv32_config(cfg64):
    """RV32 variant of the Nova RV64 config.

    Mirrors the field changes between the upstream model's rv64 and rv32
    reference configs (xlen, delegation bit widths, hypervisor/VM mode
    sets, physical address/ASID/VMID widths, trigger context widths),
    plus hpmevent width capped at 32 (the RV64 value requires Sscofpmf,
    which the Nova config disables). Extension enables are otherwise
    unchanged, so e.g. Zcd stays enabled (combo rv32_zcd) and Zcf stays
    disabled as in the Nova config.
    """
    cfg = copy.deepcopy(cfg64)

    def setp(path, val):
        d = cfg
        for k in path[:-1]:
            if k not in d:
                return
            d = d[k]
        if path[-1] in d:
            d[path[-1]] = val

    setp(["base", "xlen"], 32)
    setp(["base", "hpmevent_width_bits"], 32)
    setp(["base", "mideleg", "delegatable_bits", "value"], "0x0000_2222")
    setp(["base", "mideleg", "read_only_one_bits", "value"], "0x0000_0000")
    setp(["extensions", "H", "geilen"], 31)
    for k, v in [("Sv32x4", True), ("Sv39x4", False), ("Sv48x4", False),
                 ("Sv57x4", False)]:
        setp(["extensions", "H", "hgatp_modes", k], v)
    for k, v in [("Sv32", True), ("Sv39", False), ("Sv48", False),
                 ("Sv57", False)]:
        setp(["extensions", "H", "vsatp_modes", k], v)
    setp(["memory", "asidlen"], 9)
    setp(["memory", "physaddr_bits"], 34)
    setp(["memory", "vmidlen"], 7)
    for ext in ["Sv39", "Sv48", "Sv57", "Svnapot", "Svpbmt",
                "Svrsw60t59b", "Svukte"]:
        setp(["extensions", ext, "supported"], False)
    setp(["extensions", "Sv32", "supported"], True)
    setp(["extensions", "Sdtrig", "hcontext", "width"], 7)
    setp(["extensions", "Sdtrig", "scontext", "width"], 16)
    return cfg


class Vector:
    pass


def load_vectors(vectors_dir):
    with open(os.path.join(vectors_dir, "classes.json")) as f:
        classes = {c["class"]: c for c in json.load(f)["classes"]}
    out = []
    for cat in CATEGORIES:
        path = os.path.join(vectors_dir, "compute", cat + ".jsonl")
        with open(path) as f:
            lines = f.read().splitlines()
        hdr = json.loads(lines[0])
        assert hdr["category"] == cat, hdr
        for idx, line in enumerate(lines[1:]):
            name, tag, word, combo, operands, outcome = json.loads(line)
            v = Vector()
            v.category = cat
            v.index = idx
            v.name = name
            v.tag = tag
            v.word_raw = word
            v.word = parse_hex(word)
            v.combo = combo
            v.operand_names = hdr["operands"]
            v.result_names = hdr["results"]
            v.operands_raw = operands
            v.operands = dict(zip(hdr["operands"], operands))
            v.pyisa_outcome = outcome
            v.cls = classes[name]
            v.xlen = 32 if combo == 1 else 64
            v.mask = (1 << v.xlen) - 1
            v.enc_len = 2 if (v.word & 3) != 3 else 4
            out.append(v)
    return out


def operand_value(v, name, flags):
    """Operand as an xlen-bit register/PC value; flag out-of-range raws."""
    raw = parse_hex(v.operands[name])
    if raw >= (1 << v.xlen) or raw < -(1 << (v.xlen - 1)):
        flags.add("operand_out_of_xlen_range:" + name)
    return raw & v.mask


def prepare(v):
    """Build the driven encoding + mini-state for one vector.

    Returns dict with status and, when drivable, the job fields.
    """
    flags = set()
    rec = {
        "category": v.category, "class": v.name, "tag": v.tag,
        "index": v.index, "word": v.word_raw, "combo": v.combo,
        "combo_name": COMBO_NAMES[v.combo], "xlen": v.xlen,
        "operands": v.operands, "pyisa_outcome": v.pyisa_outcome,
        "result_fields": v.result_names,
    }
    if v.name in NOT_DRIVABLE:
        rec.update(status="not_drivable", reason=NOT_DRIVABLE[v.name],
                   flags=[])
        return rec

    enc = v.word
    if v.enc_len == 2 and enc > 0xFFFF:
        flags.add("word_high_bits_dropped")
        enc &= 0xFFFF
    canonical_imm = CANONICAL_IMM12.get(v.name)
    if v.name in CANONICAL_IMM12_XLEN:
        canonical_imm = CANONICAL_IMM12_XLEN[v.name][v.xlen]
    if v.name == "Aes64ks1i":
        rnum = parse_hex(v.operands["imm"])
        if rnum < 11:
            canonical_imm = 0x310 | rnum
    if canonical_imm is not None and (enc >> 20) & 0xFFF != canonical_imm:
        enc = (enc & 0xFFFFF) | (canonical_imm << 20)
        flags.add("encoding_canonicalized")
    canonical_funct7 = {"Remuw": 1, "Roriw": 0x30, "Sraiw": 0x20}.get(v.name)
    if canonical_funct7 is not None and (enc >> 25) & 0x7F != canonical_funct7:
        enc = (enc & 0x1FFFFFF) | (canonical_funct7 << 25)
        flags.add("encoding_canonicalized")

    src_specs = v.cls["src_reg_specs"]
    dest_specs = v.cls["dest_reg_specs"]
    assert len(dest_specs) <= 1, (v.name, dest_specs)
    dest_spec = dest_specs[0] if dest_specs else None
    dest_orig = spec_reg(dest_spec, enc) if dest_spec else None

    # Source operand values, in src-spec order. Categories carry
    # src_val_0[/src_val_1]; a single-source class uses src_val_0 and the
    # second field (when present) is filler.
    src_vals = []
    for i in range(len(src_specs)):
        src_vals.append(operand_value(v, "src_val_%d" % i, flags))

    assigned = {}  # reg -> value injected
    src_driven = []
    for i, (spec, val) in enumerate(zip(src_specs, src_vals)):
        orig = spec_reg(spec, enc)
        if spec == "StackPointerReg":
            driven = 2
        elif orig != 0 and assigned.get(orig, val) == val:
            driven = orig
        elif orig == 0 and v.name in ILLEGAL_ZERO_SRC:
            driven = 0
            flags.add("illegal_zero_src_preserved")
        else:
            pool = SCRATCH_RP if SPEC_FIELD[spec][1] == 3 else SCRATCH_5BIT
            driven = next(r for r in pool
                          if r not in assigned and r != dest_orig)
            enc = set_field(enc, spec, driven)
            flags.add("src_x0_rewritten" if orig == 0
                      else "src_alias_rewritten")
        src_driven.append(driven)
        if driven != 0:
            assigned[driven] = val

    # Destination: keep as encoded unless x0 (writeback suppressed) or the
    # destination field is the same field as a rewritten source.
    dest_driven = dest_orig
    if dest_spec is not None and SPEC_FIELD[dest_spec] is not None:
        same_field_src = [i for i, s in enumerate(src_specs)
                          if s == dest_spec]
        if same_field_src:
            dest_driven = src_driven[same_field_src[0]]
        elif dest_orig == 0:
            pool = (SCRATCH_RP if SPEC_FIELD[dest_spec][1] == 3
                    else SCRATCH_5BIT)
            dest_driven = next(r for r in pool if r not in assigned)
            enc = set_field(enc, dest_spec, dest_driven)
            flags.add("dest_x0_shadow_rewritten")
            if v.name in HINT_ZERO_DEST:
                flags.add("hint_encoding_shadow")
    if dest_driven not in (None, 0) and dest_driven not in assigned:
        assigned[dest_driven] = SENTINEL & v.mask

    # PC for the mini-state.
    if "pc_val" in v.operands:
        pc = operand_value(v, "pc_val", flags)
        flags.add("pc_from_operand")
        if "npc_val" in v.operands:
            npc = operand_value(v, "npc_val", flags)
            if npc != (pc + v.enc_len) & v.mask:
                flags.add("npc_operand_mismatch")
    elif v.category == "JUMP_JALR":
        npc = operand_value(v, "npc_val", flags)
        pc = (npc - v.enc_len) & v.mask
        flags.add("pc_from_npc_operand")
    else:
        pc = BASE_PC & v.mask
        flags.add("pc_fixed_base")

    rec.update(
        status="driven", flags=sorted(flags),
        driven_enc=hx(enc), enc_len=v.enc_len, pc=hx(pc),
        src_regs_original=[spec_reg(s, v.word & (0xFFFF if v.enc_len == 2
                                                 else 0xFFFFFFFF))
                           for s in src_specs],
        src_regs_driven=src_driven,
        dest_reg_original=dest_orig, dest_reg_driven=dest_driven,
        reg_assignments={str(r): hx(val) for r, val in
                         sorted(assigned.items())},
    )
    rec["_job"] = (v.xlen, enc, v.enc_len, pc, assigned)
    return rec


def map_phased(rec, sail):
    """Sail outcome -> phased-compute result fields for the category."""
    cat = rec["category"]
    retire = sail["kind"] == "retire"
    phased = {}
    dest = rec["dest_reg_driven"]
    write = None
    for reg, val in sail["xwrites"]:
        if reg == dest:
            write = val
    if cat in ("INT_ALU_RR", "INT_ALU_RI", "LUI_AUIPC", "INT_ALU_CM_MV"):
        phased["result_0"] = write if retire else None
    elif cat == "BRANCH":
        phased["new_npc"] = sail["next_pc"] if retire else None
        phased["branch_taken"] = bool(sail["redirects"]) if retire else None
    elif cat in ("JUMP_JAL", "JUMP_JALR"):
        phased["result_0"] = write if retire else None
        phased["new_npc"] = sail["next_pc"] if retire else None
    elif cat in ("JUMP_CJ", "JUMP_CJR"):
        phased["new_npc"] = sail["next_pc"] if retire else None
    phased["fault_cause"] = None if retire else sail["cause"]
    return phased


def compare(rec, phased):
    """Mechanical pyisa-vs-Sail comparison; returns verdict dict."""
    outcome = rec["pyisa_outcome"]
    mask = (1 << rec["xlen"]) - 1
    sail_fault = phased["fault_cause"]
    if isinstance(outcome, dict):
        if outcome.get("exc") == "IllegalInstFault" and sail_fault == 2:
            return {"verdict": "agree_trap"}
        if sail_fault is not None:
            return {"verdict": "diverge",
                    "class": "both_fault_different",
                    "detail": "pyisa exc=%s sail cause=%s"
                              % (outcome.get("exc"), sail_fault)}
        return {"verdict": "diverge", "class": "pyisa_raises_sail_retires",
                "detail": "pyisa exc=%s msg=%s"
                          % (outcome.get("exc"), outcome.get("msg"))}
    if sail_fault is not None:
        cls = "sail_traps_pyisa_computes"
        if (rec["xlen"] == 32 and rec["class"] in SHIFT_IMM_CLASSES
                and "imm" in rec["operands"]
                and parse_hex(rec["operands"]["imm"]) >= 32):
            cls = "rv32_shamt_out_of_range"
        return {"verdict": "diverge", "class": cls,
                "detail": "sail cause=%s" % sail_fault}
    pyisa = dict(zip(rec["result_fields"], outcome))
    mismatched = []
    out_of_range = []
    for field in ("result_0", "new_npc"):
        if field in phased and field in pyisa:
            raw = parse_hex(pyisa[field])
            if raw >= (1 << rec["xlen"]) or raw < -(1 << (rec["xlen"] - 1)):
                out_of_range.append(field)
            if phased[field] is None or parse_hex(phased[field]) != raw & mask:
                mismatched.append(field)
    if "branch_taken" in phased and "branch_taken" in pyisa:
        if phased["branch_taken"] != bool(parse_hex(pyisa["branch_taken"])):
            mismatched.append("branch_taken")
    if mismatched:
        cls = "field_mismatch:" + ",".join(mismatched)
        if mismatched == ["branch_taken"] and rec["class"] in (
                "C_beqz", "C_bnez"):
            cls = "pyisa_branch_taken_not_set_compressed"
        elif rec["class"] in CRYPTO_SEMANTICS_CLASSES:
            cls = "pyisa_crypto_semantics"
        elif (mismatched == ["result_0"] and rec["xlen"] == 64
                and phased["result_0"] is not None
                and parse_hex(pyisa["result_0"]) < (1 << 32)
                and parse_hex(phased["result_0"])
                == (parse_hex(pyisa["result_0"]) | 0xFFFFFFFF00000000)):
            cls = "pyisa_missing_sign_extend32"
        elif rec["xlen"] == 32:
            # pyisa compute uses 64-bit width semantics for these RV32
            # vectors (unmasked operands and/or 64-bit operation width).
            cls = "pyisa_rv32_width_semantics"
        return {"verdict": "diverge", "class": cls,
                "detail": "pyisa=%s sail=%s"
                          % ({k: pyisa[k] for k in mismatched},
                             {k: phased[k] for k in mismatched})}
    if out_of_range:
        return {"verdict": "diverge",
                "class": "pyisa_out_of_xlen_range:" + ",".join(out_of_range),
                "detail": "agree modulo xlen; pyisa raw %s"
                          % {k: pyisa[k] for k in out_of_range}}
    if "encoding_canonicalized" in rec["flags"]:
        return {"verdict": "agree_canonicalized",
                "class": "pyisa_decode_mask_looser_than_sail"}
    return {"verdict": "agree"}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--drive", required=True, help="drive binary path")
    ap.add_argument("--vectors", default="tests/isa_vectors")
    ap.add_argument("--config", default="sail/config/nova_rv64_v128_e64.json")
    ap.add_argument("--out", default="expected_execute.jsonl")
    ap.add_argument("--report", default="divergence_report.md")
    ap.add_argument("--work-dir", default=None)
    args = ap.parse_args()

    work = args.work_dir or tempfile.mkdtemp(prefix="phased-difftest-")
    os.makedirs(work, exist_ok=True)
    with open(args.config) as f:
        cfg64 = json.load(f)
    cfg32_path = os.path.join(work, "config_rv32_derived.json")
    with open(cfg32_path, "w") as f:
        json.dump(derive_rv32_config(cfg64), f, indent=1, sort_keys=True)

    vectors = load_vectors(args.vectors)
    records = [prepare(v) for v in vectors]
    driven = [r for r in records if r["status"] == "driven"]
    # Sort jobs by xlen so the driver switches config once.
    driven_sorted = sorted(driven, key=lambda r: r["xlen"])
    job_lines = []
    for job_id, rec in enumerate(driven_sorted):
        rec["_job_id"] = job_id
        xlen, enc, enc_len, pc, assigned = rec["_job"]
        regs = ",".join("%d=%x" % (r, val)
                        for r, val in sorted(assigned.items())) or "-"
        job_lines.append("%d %d %x %d %x %s"
                         % (job_id, xlen, enc, enc_len, pc, regs))
    t0 = time.time()
    proc = subprocess.run([args.drive, args.config, cfg32_path],
                          input="\n".join(job_lines) + "\n",
                          capture_output=True, text=True)
    drive_seconds = time.time() - t0
    if proc.returncode != 0:
        sys.stderr.write(proc.stderr[-4000:])
        raise SystemExit("drive failed rc=%d" % proc.returncode)
    results = {}
    for line in proc.stdout.splitlines():
        r = json.loads(line)
        results[r["id"]] = r
    assert len(results) == len(driven_sorted), (len(results),
                                                 len(driven_sorted))

    for rec in driven:
        sail = results[rec["_job_id"]]
        del sail["id"]
        rec["sail"] = sail
        rec["phased"] = map_phased(rec, sail)
        rec["comparison"] = compare(rec, rec["phased"])
        del rec["_job"], rec["_job_id"]
    for rec in records:
        if rec["status"] == "not_drivable":
            rec["sail"] = None
            rec["phased"] = None
            rec["comparison"] = {"verdict": "not_drivable",
                                 "class": rec["reason"]}

    category_fields = {}
    for v in vectors:
        category_fields[v.category] = {
            "operands": v.operand_names, "results": v.result_names}
    for rec in records:
        del rec["result_fields"]
    header = {
        "format": "phased-difftest-expected-execute/1",
        "category_fields": category_fields,
        "verdicts": dict(collections.Counter(
            r["comparison"]["verdict"] for r in records)),
        "categories": CATEGORIES,
        "vectors": len(records),
        "driven": len(driven),
        "not_drivable": len(records) - len(driven),
        "source_vectors": "tests/isa_vectors/compute/<CATEGORY>.jsonl",
        "oracle": "original upstream Sail execute (execute-only driver)",
        "config_rv64": args.config,
        "config_rv32": "derived from config_rv64 (see run.py)",
    }
    with open(args.out, "w") as f:
        f.write(json.dumps(header, sort_keys=True) + "\n")
        for rec in records:
            f.write(json.dumps(rec, sort_keys=True) + "\n")

    write_report(args.report, records, drive_seconds)
    counts = collections.Counter(r["comparison"]["verdict"] for r in records)
    print("vectors=%d driven=%d not_drivable=%d drive=%.2fs %s"
          % (len(records), len(driven), len(records) - len(driven),
             drive_seconds, dict(counts)))


def write_report(path, records, drive_seconds):
    lines = []
    lines.append("# Pillar-1b divergence report (generated by run.py)")
    lines.append("")
    lines.append("Original Sail execute vs pyisa compute outcomes for the "
                 "admitted P1 categories. Sail is the oracle; a divergence "
                 "is evidence about pyisa (or about vector realizability), "
                 "ledgered here, not absorbed.")
    lines.append("")
    by_cat = collections.defaultdict(collections.Counter)
    for r in records:
        by_cat[r["category"]][r["comparison"]["verdict"]] += 1
    lines.append("| category | vectors | agree | agree_canonicalized | "
                 "agree_trap | diverge | not_drivable |")
    lines.append("|---|---:|---:|---:|---:|---:|---:|")
    for cat in CATEGORIES:
        c = by_cat[cat]
        lines.append("| %s | %d | %d | %d | %d | %d | %d |"
                     % (cat, sum(c.values()), c["agree"],
                        c["agree_canonicalized"], c["agree_trap"],
                        c["diverge"], c["not_drivable"]))
    tot = collections.Counter(r["comparison"]["verdict"] for r in records)
    lines.append("| **total** | **%d** | **%d** | **%d** | **%d** | **%d** "
                 "| **%d** |"
                 % (len(records), tot["agree"], tot["agree_canonicalized"],
                    tot["agree_trap"], tot["diverge"],
                    tot["not_drivable"]))
    lines.append("")
    lines.append("`agree_canonicalized`: pyisa result matches Sail execute "
                 "semantics, but the vector word's fixed encoding field "
                 "was mutated past Sail's encdec guard (Sail-illegal as "
                 "encoded; pyisa decode mask looser). The driven encoding "
                 "restores the canonical field; see "
                 "`encoding_canonicalized` flags.")
    lines.append("")
    lines.append("Driver wall time: %.2f s for %d driven vectors "
                 "(full model reset per vector)."
                 % (drive_seconds,
                    sum(1 for r in records if r["status"] == "driven")))
    lines.append("")
    flag_counts = collections.Counter()
    for r in records:
        for fl in r["flags"]:
            flag_counts[fl.split(":")[0]] += 1
    lines.append("## Driving flags")
    lines.append("")
    for fl, n in sorted(flag_counts.items()):
        lines.append("- `%s`: %d" % (fl, n))
    lines.append("")
    lines.append("## Divergences by class")
    lines.append("")
    div = [r for r in records if r["comparison"]["verdict"] == "diverge"]
    by_class = collections.defaultdict(list)
    for r in div:
        by_class[(r["comparison"]["class"], r["class"])].append(r)
    if not div:
        lines.append("None.")
    for (cls, name), rs in sorted(by_class.items(),
                                  key=lambda kv: -len(kv[1])):
        lines.append("### `%s` — %s (%d)" % (cls, name, len(rs)))
        lines.append("")
        for r in rs[:3]:
            lines.append("- %s[%d] word=%s combo=%s operands=%s "
                         "pyisa=%s sail_kind=%s phased=%s detail=%s"
                         % (r["category"], r["index"], r["word"],
                            r["combo_name"], r["operands"],
                            r["pyisa_outcome"],
                            r["sail"]["kind"] if r["sail"] else None,
                            r["phased"],
                            r["comparison"].get("detail", "")))
        lines.append("")
    nd = [r for r in records if r["status"] == "not_drivable"]
    lines.append("## Not drivable")
    lines.append("")
    for (reason, name), n in sorted(collections.Counter(
            (r["reason"], r["class"]) for r in nd).items()):
        lines.append("- `%s` — %s: %d" % (reason, name, n))
    lines.append("")
    with open(path, "w") as f:
        f.write("\n".join(lines))


if __name__ == "__main__":
    main()
