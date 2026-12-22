#!/usr/bin/env python3
"""Nova Sail P3 FP corpus generator + upstream-Sail oracle (stream C).

Generates directed edge + seeded-random FP vectors for the 7 FPU
categories (114 classes: F/D plus Zfh H and Zfa forms; config
sail/config/nova_rv64_v128_e64.json has F, D, Zfh, Zfa on), drives
each vector through the ORIGINAL upstream Sail execute via the P2
job protocol (tools/phased-difftest/drive_p2.cpp, built against the
unrefactored upstream tree), and writes expected result + final
fflags + trap cause. This is pillar 1 (refactor vs original Sail);
pyisa vectors are classified secondarily (--pyisa).

Outputs (this directory):
  fp_p3_directed.jsonl  directed edge corpus
  fp_p3_random.jsonl    seeded random bit-pattern corpus
  fp_p3_gates.jsonl     FS/priv/rm/frm/misa gate + trap corpus
  fp_p3_seq.jsonl       effect-replay sequences w/ upstream post-state
  fp_p3_pyisa.jsonl     pyisa FPU vectors classified vs upstream
  fp_p3_MANIFEST.md     counts, method, rerun instructions

Row format (directed/random/gates): header object, then arrays
  [class, word, fcsr_in, gate, [src0, src1, src2], outcome, label]
  word/fcsr_in/srcs are hex strings; srcs are raw 64-bit register
  values (f-reg NaN-boxed for H/S, x-reg for int sources; unused
  slots "0x0"). Sources sit in f1/f2/f3 or x1/x2, dest is f4/x4.
  gate is "M3" style: priv (U/S/M/VU/VS) + mstatus.FS digit, with
  optional suffixes: "v<fs>" vsstatus.FS, "m<bit>" misa bit cleared.
  outcome is [result_hex64, fflags_final] on retire or
  ["trap", cause] on trap. fflags_final is the architectural fflags
  after the instruction (fcsr_in low bits are the preset, so accrual
  is preset|raised == fflags_final). label is a directed-case tag
  ("" for random).
Seq format: header, then objects {id, kind, gate, fcsr_in, x, f, mem,
  insts, steps, final} with sparse initial regs/mem and upstream
  per-step kind/cause/writes plus final fcsr/mstatus/regs/mem-writes.

Usage:
  gen_fp_p3.py --drive <drive_p2 binary> [--config <json>]
               [--only directed,random,gates,seq,pyisa] [--check]
  --check regenerates into a temp dir and byte-compares (oracle
  determinism), without touching the checked-in files.
Seed: 20261222 (same epoch seed as the pyisa capture).
"""
import argparse
import collections
import glob
import json
import os
import random
import subprocess
import sys
import tempfile
from fractions import Fraction

SEED = 20261222
HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(os.path.join(HERE, "..", ".."))
MISA = (2 << 62) | sum(1 << b for b in (0, 1, 2, 3, 5, 7, 8, 12, 18, 20, 21))
RAM = 0x80001000

# ---------------- FP formats ----------------
# fmt -> (exp_bits, frac_bits)
FMT = {"h": (5, 10), "s": (8, 23), "d": (11, 52)}


def fbits(fmt, sign, exp, frac):
    eb, fb = FMT[fmt]
    return (sign << (eb + fb)) | (exp << fb) | frac


def bias(fmt):
    return (1 << (FMT[fmt][0] - 1)) - 1


def emin(fmt):
    return 1 - bias(fmt)


def emax(fmt):
    return bias(fmt)


def prec(fmt):
    return FMT[fmt][1] + 1


def box(fmt, bits):
    """NaN-box an H/S value into a 64-bit f-register; D is identity."""
    if fmt == "d":
        return bits & (1 << 64) - 1
    w = sum(FMT[fmt]) + 1
    return ((1 << 64) - 1) << w & ((1 << 64) - 1) | (bits & (1 << w) - 1)


def named(fmt):
    """Named edge values (raw format bits, unboxed)."""
    eb, fb = FMT[fmt]
    emaxf = (1 << eb) - 1
    v = {}
    v["pzero"] = fbits(fmt, 0, 0, 0)
    v["nzero"] = fbits(fmt, 1, 0, 0)
    v["pinf"] = fbits(fmt, 0, emaxf, 0)
    v["ninf"] = fbits(fmt, 1, emaxf, 0)
    v["qnan"] = fbits(fmt, 0, emaxf, 1 << (fb - 1))          # canonical
    v["qnan_max"] = fbits(fmt, 0, emaxf, (1 << fb) - 1)
    v["qnan_p1"] = fbits(fmt, 0, emaxf, (1 << (fb - 1)) | 1)
    v["qnan_neg"] = fbits(fmt, 1, emaxf, (1 << (fb - 1)) | 0x155 & ((1 << (fb - 1)) - 1))
    v["snan"] = fbits(fmt, 0, emaxf, 1)
    v["snan_max"] = fbits(fmt, 0, emaxf, (1 << (fb - 1)) - 1)
    v["snan_neg"] = fbits(fmt, 1, emaxf, 2)
    v["submin"] = fbits(fmt, 0, 0, 1)
    v["nsubmin"] = fbits(fmt, 1, 0, 1)
    v["sub2"] = fbits(fmt, 0, 0, 2)
    v["sub3"] = fbits(fmt, 0, 0, 3)
    v["submax"] = fbits(fmt, 0, 0, (1 << fb) - 1)
    v["nsubmax"] = fbits(fmt, 1, 0, (1 << fb) - 1)
    v["subhalf"] = fbits(fmt, 0, 0, 1 << (fb - 1))           # 2^(emin-1)
    v["minnorm"] = fbits(fmt, 0, 1, 0)
    v["nminnorm"] = fbits(fmt, 1, 1, 0)
    v["minnorm_p1"] = fbits(fmt, 0, 1, 1)
    v["maxfin"] = fbits(fmt, 0, emaxf - 1, (1 << fb) - 1)
    v["nmaxfin"] = fbits(fmt, 1, emaxf - 1, (1 << fb) - 1)
    b = bias(fmt)
    v["one"] = fbits(fmt, 0, b, 0)
    v["mone"] = fbits(fmt, 1, b, 0)
    v["one_pulp"] = fbits(fmt, 0, b, 1)
    v["one_mulp"] = fbits(fmt, 0, b - 1, (1 << fb) - 1)     # 1 - ulp/2
    v["two"] = fbits(fmt, 0, b + 1, 0)
    v["half"] = fbits(fmt, 0, b - 1, 0)
    v["onehalf"] = fbits(fmt, 0, b, 1 << (fb - 1))
    v["twohalf"] = fbits(fmt, 0, b + 1, 1 << (fb - 2))
    v["ntwohalf"] = fbits(fmt, 1, b + 1, 1 << (fb - 2))
    v["threehalf"] = fbits(fmt, 0, b, 3 << (fb - 2))
    v["ulp1"] = fbits(fmt, 0, b - fb, 0)                    # 2^-fb
    v["half_ulp1"] = fbits(fmt, 0, b - fb - 1, 0)           # tie at 1.0
    # half-ulp at 1.0 with sticky bits above/below the tie
    v["half_ulp1_sticky"] = fbits(fmt, 0, b - fb - 1, 1 << (fb - 1))
    v["half_ulp1_below"] = fbits(fmt, 0, b - fb - 2, (1 << fb) - 1)
    v["big"] = fbits(fmt, 0, b + 40 if fmt != "h" else emaxf - 2, 0)
    v["small"] = fbits(fmt, 0, b - 40 if fmt != "h" else 2, 0)
    v["pow_p"] = fbits(fmt, 0, b + prec(fmt), 0) if fmt != "h" else fbits(fmt, 0, emaxf - 2, 0)
    return v


def fp_from_fraction(fmt, fr):
    """Round Fraction to fmt, round-to-nearest-even; return raw bits.
    Used only to construct boundary operands (not as an oracle)."""
    if fr == 0:
        return 0
    sign = 1 if fr < 0 else 0
    fr = abs(fr)
    eb, fb = FMT[fmt]
    # exponent of leading bit
    e = fr.numerator.bit_length() - fr.denominator.bit_length()
    if Fraction(2) ** e > fr:
        e -= 1
    # scale so significand has fb+1 bits (normal) or subnormal grid
    grid_exp = max(e - fb, emin(fmt) - fb)
    scaled = fr / Fraction(2) ** grid_exp
    n, d = scaled.numerator, scaled.denominator
    q, r = divmod(n, d)
    if 2 * r > d or (2 * r == d and q % 2 == 1):
        q += 1
    if q == 0:
        return fbits(fmt, sign, 0, 0)
    # renormalize after rounding carry
    while q >= (1 << (fb + 1)):
        q >>= 1
        grid_exp += 1
    e = grid_exp + fb
    if e > emax(fmt):
        return fbits(fmt, sign, (1 << eb) - 1, 0)
    if e < emin(fmt):
        return fbits(fmt, sign, 0, q)
    return fbits(fmt, sign, e + bias(fmt), q - (1 << fb))


def frac_of(fmt, bits):
    """Exact Fraction of a finite fmt value (for boundary checks)."""
    eb, fb = FMT[fmt]
    sign = -1 if bits >> (eb + fb) else 1
    exp = (bits >> fb) & ((1 << eb) - 1)
    frac = bits & ((1 << fb) - 1)
    if exp == 0:
        return sign * Fraction(frac) * Fraction(2) ** (emin(fmt) - fb)
    return sign * Fraction((1 << fb) | frac) * Fraction(2) ** (exp - bias(fmt) - fb)


# ---------------- class table ----------------
# Derived from classes.json (category/mnemonic) + a canonical base
# encoding per class taken from the pyisa compute vectors (combo
# rv64 where available; fmvh_x_d/fmvp_d_x are RV32-only forms, taken
# from the rv32 combo and expected to trap illegal on RV64).
# Register fields are rewritten to the corpus convention; the rs2
# field is only rewritten for true binary ops (for fcvt/fli/fround
# it is part of the opcode), and canonicalized to 0 for fmv_x/fclass
# where the pyisa capture field-mutated it past Sail's encdec guard.

RM_KINDS = {"arith", "fma", "sqrt", "fround", "fcvt_ff", "fcvt_fi", "fcvt_if"}


class Cls:
    pass


def load_classes():
    meta = json.load(open(os.path.join(HERE, "classes.json")))["classes"]
    base = {}
    for fn in sorted(glob.glob(os.path.join(HERE, "compute", "FPU_*.jsonl"))):
        for line in open(fn):
            r = json.loads(line)
            if isinstance(r, list) and (r[0] not in base or r[3] == 0):
                if r[0] not in base or base[r[0]][1] != 0:
                    base[r[0]] = (int(r[2], 16), r[3])
    out = []
    for m in meta:
        if not m["category"].startswith("FPU"):
            continue
        c = Cls()
        c.name = m["class"]
        c.mn = m["mnemonic"]
        c.cat = m["category"]
        c.base, c.base_combo = base[c.name]
        parts = c.mn.split("_")
        c.op = parts[0]
        c.fmt = parts[-1] if parts[-1] in FMT else None
        if c.op in ("fadd", "fsub", "fmul", "fdiv"):
            c.kind = "arith"
        elif c.op in ("fmin", "fmax", "fminm", "fmaxm"):
            c.kind = "minmax"
        elif c.op in ("fsgnj", "fsgnjn", "fsgnjx"):
            c.kind = "sgnj"
        elif c.op in ("fmadd", "fmsub", "fnmadd", "fnmsub"):
            c.kind = "fma"
        elif c.op == "fsqrt":
            c.kind = "sqrt"
        elif c.op in ("fround", "froundnx"):
            c.kind = "fround"
        elif c.op in ("feq", "flt", "fle", "fleq", "fltq"):
            c.kind = "cmp"
        elif c.op == "fclass":
            c.kind = "fclass"
        elif c.op == "fli":
            c.kind = "fli"
            c.dst_fmt = c.fmt
        elif c.op == "fcvtmod":
            c.kind = "fcvtmod"          # fcvtmod.w.d, rm fixed RTZ
            c.src_fmt, c.dst_int = "d", ("w", True)
        elif c.op == "fcvt":
            dst, src = parts[1], parts[2]
            if dst in FMT and src in FMT:
                c.kind, c.src_fmt, c.dst_fmt = "fcvt_ff", src, dst
            elif dst in FMT:
                c.kind, c.dst_fmt = "fcvt_if", dst
                c.src_int = (src[0], len(src) == 1)   # (w|l, signed)
            else:
                c.kind, c.src_fmt = "fcvt_fi", src
                c.dst_int = (dst[0], len(dst) == 1)
        elif c.mn in ("fmv_w_x", "fmv_h_x", "fmv_d_x"):
            c.kind = "fmv_ix"
            c.dst_fmt = {"fmv_w_x": "s", "fmv_h_x": "h", "fmv_d_x": "d"}[c.mn]
        elif c.mn in ("fmv_x_w", "fmv_x_h", "fmv_x_d", "fmvh_x_d"):
            c.kind = "fmv_xi"
            c.src_fmt = {"fmv_x_w": "s", "fmv_x_h": "h", "fmv_x_d": "d", "fmvh_x_d": "d"}[c.mn]
        elif c.mn == "fmvp_d_x":
            c.kind = "fmvp"
        else:
            raise AssertionError(c.mn)
        if c.kind in ("arith", "minmax", "sgnj", "fma", "sqrt", "fround",
                      "cmp", "fclass"):
            c.src_fmt = c.fmt
            c.dst_fmt = c.fmt
        if c.kind == "fcvtmod":
            # rm field is fixed 001 (RTZ); pyisa base word carries 000.
            c.base = set_field(c.base, 14, 12, 1)
        c.rm = c.kind in RM_KINDS
        c.x_dest = c.kind in ("cmp", "fclass", "fcvt_fi", "fcvtmod", "fmv_xi")
        c.n_src = {"fma": 3, "fmvp": 2}.get(
            c.kind, 2 if c.kind in ("arith", "minmax", "sgnj", "cmp") else
            0 if c.kind == "fli" else 1)
        out.append(c)
    assert len(out) == 114, len(out)
    return out


def set_field(word, hi, lo, val):
    mask = ((1 << (hi - lo + 1)) - 1) << lo
    return (word & ~mask) | ((val << lo) & mask)


def build_word(c, rm=None, fli_idx=0, rd=4, rs1=1, rs2=2, rs3=3):
    w = c.base
    w = set_field(w, 11, 7, rd)
    if c.kind == "fli":
        w = set_field(w, 19, 15, fli_idx)
    else:
        w = set_field(w, 19, 15, rs1)
    if c.kind in ("arith", "minmax", "sgnj", "cmp", "fmvp", "fma"):
        w = set_field(w, 24, 20, rs2)
    elif c.mn in ("fmv_x_w", "fmv_x_h", "fclass_s", "fclass_h",
                  "fclass_d"):
        # pyisa capture mutated rs2 past Sail encdec; canonical is 0.
        # (fmvh_x_d keeps rs2=1, fmv_x_d already has rs2=0.)
        w = set_field(w, 24, 20, 0)
    if c.kind == "fma":
        w = set_field(w, 31, 27, rs3)
    if rm is not None:
        assert c.rm, c.mn
        w = set_field(w, 14, 12, rm)
    return w


class Vec:
    __slots__ = ("cls", "word", "fcsr_in", "gate", "srcs", "label", "outcome")

    def __init__(self, cls, word, srcs, rm=0, frm=0, fflags_in=0,
                 gate="M3", label=""):
        self.cls = cls
        self.word = word
        # fcsr_in: frm in bits 7:5, preset fflags in bits 4:0. For
        # rm-applicable ops the word carries rm (7 = DYN -> frm);
        # for other ops frm is still recorded (must be ignored).
        self.fcsr_in = (frm << 5) | fflags_in
        self.gate = gate
        self.srcs = (list(srcs) + [0, 0, 0])[:3]
        self.label = label
        self.outcome = None


def hx(v):
    return "0x%x" % v


# ---------------- directed corpus ----------------

def boxed_pool(fmt):
    return {k: box(fmt, v) for k, v in named(fmt).items()}


def improper_boxes(fmt):
    """S/H sources with wrong NaN-box: must read as canonical NaN.
    Returns raw f-register values for a 1.0 / sNaN payload."""
    if fmt == "d":
        return []
    one = named(fmt)["one"]
    snan = named(fmt)["snan"]
    w = sum(FMT[fmt]) + 1
    return [one,                                   # zero-extended
            ((1 << 64) - 1) << (w + 1) & ((1 << 64) - 1) | one,
            0xAAAAAAAAAAAAAAA0 & ~((1 << w) - 1) | snan,
            (1 << 63) | one]


SPECIALS = ["pzero", "nzero", "pinf", "ninf", "qnan", "snan",
            "one", "mone", "submin", "maxfin"]


def boundary_pairs(fmt):
    """(label, a_name_or_bits, b_name_or_bits) rounding/tininess pairs.
    Values are named-pool keys or raw format bits."""
    n = named(fmt)
    eb, fb = FMT[fmt]
    pairs = [
        ("tie_at_1", "one", "half_ulp1"),
        ("tie_at_1_neg", "mone", "half_ulp1"),
        ("above_tie", "one_pulp", "half_ulp1_sticky"),
        ("below_tie", "one_pulp", "half_ulp1_below"),
        ("exact_ulp", "one", "ulp1"),
        ("cancel_exact", "onehalf", "onehalf"),
        ("cancel_sub", "minnorm", "submax"),
        ("cancel_to_submin", "minnorm_p1", "minnorm"),
        ("sub_add_tie", "submin", "submin"),
        ("sub_add_max", "submax", "submin"),
        ("sub_add_carry", "submax", "submax"),
        ("overflow_tie", "maxfin", "maxfin"),
        ("overflow_half", "maxfin", "big"),
        ("underflow_prod", "minnorm", "half"),
        ("underflow_tie", "submin", "half"),
        ("underflow_below", "submin", "small"),
        ("div_zero", "one", "pzero"),
        ("div_zero_neg", "one", "nzero"),
        ("div_0_0", "pzero", "pzero"),
        ("div_inf_inf", "pinf", "pinf"),
        ("div_sub_tie", "sub3", "two"),
        ("div_sub_exact", "minnorm", "two"),
        ("div_overflow", "maxfin", "submin"),
        ("div_underflow", "submin", "maxfin"),
        ("mul_inf_zero", "pinf", "pzero"),
        ("mul_overflow", "maxfin", "two"),
        ("mul_overflow_edge", "maxfin", "one_pulp"),
        ("mul_sub_exact", "minnorm", "half"),
        ("mul_tie_sub", "sub3", "half"),
        ("mul_sticky", "one_pulp", "one_pulp"),
        ("add_inf_neginf", "pinf", "ninf"),
        ("add_zero_signs", "pzero", "nzero"),
        ("add_subnormal_sticky", "one", "submin"),
        ("add_huge_tiny", "maxfin", "submin"),
        ("qnan_payload_a", "qnan_max", "one"),
        ("qnan_payload_b", "one", "qnan_p1"),
        ("snan_a", "snan_max", "one"),
        ("snan_b", "one", "snan_neg"),
        ("snan_both", "snan", "snan_max"),
        ("qnan_neg", "qnan_neg", "two"),
    ]
    # overflow boundary: maxfin + half-ulp(maxfin) is the tie to inf;
    # half-ulp(maxfin) = 2^(emax-fb-1)
    half_ulp_max = fbits(fmt, 0, emax(fmt) - fb - 1 + bias(fmt), 0) \
        if emax(fmt) - fb - 1 >= emin(fmt) else n["subhalf"]
    pairs.append(("overflow_tie_exact", "maxfin", half_ulp_max))
    pairs.append(("overflow_below_tie", "maxfin",
                  fbits(fmt, 0, emax(fmt) - fb - 2 + bias(fmt), (1 << fb) - 1)
                  if emax(fmt) - fb - 2 >= emin(fmt) else n["submin"]))
    return pairs


def resolve(fmt, x):
    return box(fmt, named(fmt)[x] if isinstance(x, str) else x)


def directed(classes):
    vecs = []
    for c in classes:
        fmt = getattr(c, "src_fmt", None) or c.fmt
        pool = boxed_pool(fmt) if fmt else {}
        if c.kind == "arith":
            for i, a in enumerate(SPECIALS):
                for j, b in enumerate(SPECIALS):
                    rm = 0 if (i + j) % 4 else (i * 7 + j) % 5
                    vecs.append(Vec(c, build_word(c, rm=rm),
                                    [pool[a], pool[b]], label="specials"))
            for label, a, b in boundary_pairs(fmt):
                for rm in range(5):
                    vecs.append(Vec(c, build_word(c, rm=rm),
                                    [resolve(fmt, a), resolve(fmt, b)],
                                    label=label))
            for bad in improper_boxes(fmt):
                for rm in (0, 1):
                    vecs.append(Vec(c, build_word(c, rm=rm),
                                    [bad, pool["one"]], label="bad_box"))
                    vecs.append(Vec(c, build_word(c, rm=rm),
                                    [pool["one"], bad], label="bad_box"))
            # DYN: rm=7 with each frm, on a tie case
            for frm in range(5):
                vecs.append(Vec(c, build_word(c, rm=7),
                                [pool["one"], pool["half_ulp1"]],
                                frm=frm, label="dyn_frm"))
            # preset fflags accrual
            vecs.append(Vec(c, build_word(c, rm=0),
                            [pool["snan"], pool["one"]],
                            fflags_in=0x05, label="fflags_preset"))
        elif c.kind in ("minmax", "sgnj", "cmp"):
            keys = SPECIALS + ["qnan_max", "snan_max", "nzero", "submax",
                               "minnorm", "one_pulp"]
            for i, a in enumerate(keys):
                for j, b in enumerate(keys):
                    if (i * 16 + j) % 3 == 0 or a == b:
                        vecs.append(Vec(c, build_word(c),
                                        [pool[a], pool[b]],
                                        frm=(i + j) % 5, label="pairs"))
            for bad in improper_boxes(fmt):
                vecs.append(Vec(c, build_word(c), [bad, pool["one"]],
                                label="bad_box"))
                vecs.append(Vec(c, build_word(c), [pool["one"], bad],
                                label="bad_box"))
        elif c.kind == "fma":
            n = named(fmt)
            def neg(name):
                eb, fb = FMT[fmt]
                return n[name] | (1 << (eb + fb))
            triples = [
                ("exact_cancel", "two", "onehalf", fp_from_fraction(fmt, Fraction(-3))),
                ("cancel_to_submin", "one", "minnorm_p1", neg("minnorm")),
                ("tie", "one", "one", "half_ulp1"),
                ("above_tie", "one_pulp", "one_pulp", "half_ulp1"),
                ("inf_zero", "pinf", "pzero", "one"),
                ("inf_cancel", "pinf", "two", "ninf"),
                ("inf_prod_neg", "pinf", "mone", "pinf"),
                ("overflow_intermediate", "maxfin", "onehalf", "nmaxfin"),
                ("overflow_final", "maxfin", "two", "maxfin"),
                ("underflow", "minnorm", "half", "pzero"),
                ("underflow_tie", "submin", "half", "submin"),
                ("sub_exact", "minnorm", "half", "subhalf"),
                ("zero_signs", "pzero", "mone", "nzero"),
                ("zero_signs2", "nzero", "mone", "pzero"),
                ("snan_a", "snan", "one", "one"),
                ("snan_b", "one", "snan_max", "one"),
                ("snan_c", "one", "one", "snan_neg"),
                ("qnan_c", "one", "one", "qnan_max"),
                ("qnan_a", "qnan_p1", "two", "one"),
                ("sticky_prod", "one_pulp", "one_pulp", "nzero"),
                ("huge_tiny", "maxfin", "one", "submin"),
                ("exact_prod", "onehalf", "onehalf", "pzero"),
            ]
            # sign variants of the cancellation/tie cases ride the
            # fnmadd/fnmsub encodings themselves; add negated c too
            for label, a, b, d in triples:
                for rm in range(5):
                    vecs.append(Vec(c, build_word(c, rm=rm),
                                    [pool[a], pool[b], resolve(fmt, d)], label=label))
            for i, a in enumerate(SPECIALS):
                for j, b in enumerate(SPECIALS[::2]):
                    vecs.append(Vec(c, build_word(c, rm=(i + j) % 5),
                                    [pool[a], pool[b], pool["one"]],
                                    label="specials"))
            for bad in improper_boxes(fmt):
                vecs.append(Vec(c, build_word(c, rm=0),
                                [bad, pool["one"], pool["one"]],
                                label="bad_box"))
                vecs.append(Vec(c, build_word(c, rm=0),
                                [pool["one"], pool["one"], bad],
                                label="bad_box"))
            for frm in range(5):
                vecs.append(Vec(c, build_word(c, rm=7),
                                [pool["one"], pool["one"], pool["half_ulp1"]],
                                frm=frm, label="dyn_frm"))
        elif c.kind in ("sqrt", "fround"):
            keys = list(named(fmt).keys())
            for k in keys:
                for rm in range(5):
                    vecs.append(Vec(c, build_word(c, rm=rm), [pool[k]],
                                    label=k))
            # sqrt/fround specific magnitudes
            extra = []
            if c.kind == "sqrt":
                extra = [Fraction(2), Fraction(1, 2), Fraction(1, 4),
                         Fraction(10) ** -30 if fmt == "d" else Fraction(1, 2 ** 20),
                         Fraction(2) ** (emax(fmt) - 1),
                         Fraction(2) ** (emin(fmt) + 1)]
            else:
                extra = [Fraction(1, 2), Fraction(3, 2), Fraction(5, 2),
                         Fraction(-1, 2), Fraction(-3, 2),
                         Fraction(2) ** prec(fmt) + Fraction(1, 2),
                         Fraction(2) ** (prec(fmt) + 10)]
            for fr in extra:
                bits = fp_from_fraction(fmt, fr)
                for rm in range(5):
                    vecs.append(Vec(c, build_word(c, rm=rm),
                                    [box(fmt, bits)], label="magnitude"))
            for bad in improper_boxes(fmt):
                vecs.append(Vec(c, build_word(c, rm=0), [bad],
                                label="bad_box"))
            for frm in range(5):
                vecs.append(Vec(c, build_word(c, rm=7), [pool["twohalf"]],
                                frm=frm, label="dyn_frm"))
        elif c.kind in ("fclass", "fmv_xi"):
            for k in named(fmt):
                vecs.append(Vec(c, build_word(c), [pool[k]], label=k))
            for bad in improper_boxes(fmt):
                vecs.append(Vec(c, build_word(c), [bad], label="bad_box"))
            vecs.append(Vec(c, build_word(c), [pool["one"]], frm=3,
                            fflags_in=0x1F, label="frm_ignored"))
        elif c.kind == "fcvt_fi" or c.kind == "fcvtmod":
            w, signed = c.dst_int
            bits_w = 32 if w == "w" else 64
            lim = Fraction(2) ** (bits_w - 1) if signed else Fraction(2) ** bits_w
            vals = [Fraction(0), Fraction(-0), Fraction(1, 2), Fraction(-1, 2),
                    Fraction(3, 2), Fraction(-3, 2), Fraction(5, 2),
                    Fraction(-5, 2), Fraction(1), Fraction(-1),
                    lim - 1, lim - Fraction(1, 2), lim, lim + Fraction(1, 2),
                    lim + 1, lim * 2, -lim, -lim - Fraction(1, 2), -lim - 1,
                    -lim * 2, Fraction(2) ** 31 - 1, Fraction(2) ** 31,
                    Fraction(-2) ** 31, Fraction(2) ** 63 - 1,
                    Fraction(2) ** 63, Fraction(2) ** 64 - 1,
                    Fraction(123456789, 1000), Fraction(-123456789, 1000)]
            if c.kind == "fcvtmod":
                # modulo-2^32 semantics: fractional, huge, NaN/inf below
                vals += [Fraction(2) ** 40 + Fraction(3, 2),
                         Fraction(-2) ** 40 - Fraction(3, 2),
                         Fraction(2) ** 32 + 5, Fraction(-5)]
            rms = range(5) if c.rm else [None]
            for fr in vals:
                bits = fp_from_fraction(fmt, fr)
                for rm in rms:
                    vecs.append(Vec(c, build_word(c, rm=rm),
                                    [box(fmt, bits)], label="int_boundary"))
            for k in ("pzero", "nzero", "pinf", "ninf", "qnan", "qnan_max",
                      "snan", "submin", "nsubmin", "submax", "maxfin",
                      "nmaxfin"):
                for rm in rms:
                    vecs.append(Vec(c, build_word(c, rm=rm), [pool[k]],
                                    label=k))
            for bad in improper_boxes(fmt):
                vecs.append(Vec(c, build_word(c, rm=0 if c.rm else None),
                                [bad], label="bad_box"))
            if c.rm:
                for frm in range(5):
                    vecs.append(Vec(c, build_word(c, rm=7),
                                    [box(fmt, fp_from_fraction(fmt, Fraction(5, 2)))],
                                    frm=frm, label="dyn_frm"))
        elif c.kind == "fcvt_if":
            w, signed = c.src_int
            bits_w = 32 if w == "w" else 64
            p = prec(c.dst_fmt)
            ints = [0, 1, -1, 2, -2, 3, -3,
                    (1 << p) - 1, (1 << p), (1 << p) + 1, (1 << p) + 2,
                    (1 << (p + 1)) - 1, (1 << (p + 1)) + 1,
                    (1 << (bits_w - 1)) - 1, -(1 << (bits_w - 1)),
                    (1 << bits_w) - 1, 0x5555555555555555 & ((1 << bits_w) - 1),
                    0xAAAAAAAAAAAAAAAA & ((1 << bits_w) - 1),
                    1234567890123456789 & ((1 << bits_w) - 1)]
            for v in ints:
                for rm in range(5):
                    vecs.append(Vec(c, build_word(c, rm=rm),
                                    [v & (1 << 64) - 1], label="int_boundary"))
            for frm in range(5):
                vecs.append(Vec(c, build_word(c, rm=7),
                                [((1 << p) + 1) & (1 << 64) - 1],
                                frm=frm, label="dyn_frm"))
        elif c.kind == "fcvt_ff":
            sf, df = c.src_fmt, c.dst_fmt
            spool = boxed_pool(sf)
            for k in named(sf):
                for rm in range(5):
                    vecs.append(Vec(c, build_word(c, rm=rm), [spool[k]],
                                    label=k))
            # dst-range boundaries expressed in src format
            dmax = frac_of(df, named(df)["maxfin"])
            dminnorm = Fraction(2) ** emin(df)
            dsubmin = Fraction(2) ** (emin(df) - FMT[df][1])
            vals = [dmax, dmax + dmax * Fraction(2) ** (-prec(df)),
                    dmax * 2, -dmax, -dmax * 2,
                    dminnorm, dminnorm / 2, dminnorm * Fraction(3, 4),
                    dsubmin, dsubmin / 2, dsubmin * Fraction(3, 2),
                    dsubmin / 4, -dsubmin / 2, Fraction(1, 3),
                    Fraction(2) ** (emax(df) + 1)]
            for fr in vals:
                bits = fp_from_fraction(sf, fr)
                for rm in range(5):
                    vecs.append(Vec(c, build_word(c, rm=rm),
                                    [box(sf, bits)], label="dst_boundary"))
            for bad in improper_boxes(sf):
                vecs.append(Vec(c, build_word(c, rm=0), [bad],
                                label="bad_box"))
            for frm in range(5):
                vecs.append(Vec(c, build_word(c, rm=7), [spool["onehalf"]],
                                frm=frm, label="dyn_frm"))
        elif c.kind == "fmv_ix":
            pats = [0, 1, (1 << 64) - 1, 0x7FF8000000000000,
                    0xFFFFFFFF7F800001, 0x000000003F800000,
                    0x3FF0000000000000, 0x8000000000000000,
                    0xAAAAAAAAAAAAAAAA, 0x5555555555555555,
                    0x0000000000007E00, 0xFFFFFFFFFFFF7E00]
            for v in pats:
                vecs.append(Vec(c, build_word(c), [v], label="pattern"))
                vecs.append(Vec(c, build_word(c), [v], frm=4,
                                fflags_in=0x1F, label="frm_ignored"))
        elif c.kind == "fmvp":
            for a, b in [(0x3F800000, 0x40000000), (0, 0),
                         (0xFFFFFFFF, 0x7F800001), (0x80000000, 1)]:
                vecs.append(Vec(c, build_word(c), [a, b],
                                label="rv32_only_trap"))
        elif c.kind == "fli":
            for idx in range(32):
                vecs.append(Vec(c, build_word(c, fli_idx=idx), [],
                                label="idx%d" % idx))
            vecs.append(Vec(c, build_word(c, fli_idx=31), [], frm=2,
                            fflags_in=0x1F, label="frm_ignored"))
    return vecs


# ---------------- random corpus ----------------

def rand_fp(rng, fmt):
    """Biased random raw format bits: exponent near boundaries,
    fraction patterns incl. NaN/subnormal-heavy draws."""
    eb, fb = FMT[fmt]
    sign = rng.getrandbits(1)
    r = rng.random()
    if r < 0.30:
        exp = rng.randrange(1 << eb)                    # uniform (incl NaN/inf)
    elif r < 0.50:
        exp = rng.choice([0, 1, 2, (1 << eb) - 2, (1 << eb) - 1])
    elif r < 0.75:
        exp = max(0, min((1 << eb) - 1, bias(fmt) + rng.randrange(-3, 4)))
    else:
        exp = max(0, min((1 << eb) - 1,
                         rng.choice([1, bias(fmt), (1 << eb) - 2])
                         + rng.randrange(-40, 41)))
    r = rng.random()
    if r < 0.55:
        frac = rng.getrandbits(fb)
    elif r < 0.70:
        frac = rng.choice([0, 1, 2, (1 << fb) - 1, (1 << fb) - 2,
                           1 << (fb - 1), (1 << (fb - 1)) | 1,
                           (1 << (fb - 1)) - 1])
    elif r < 0.85:
        frac = rng.getrandbits(fb) & rng.getrandbits(fb)   # sparse/sticky
    else:
        frac = rng.getrandbits(fb) | rng.getrandbits(fb)
    return fbits(fmt, sign, exp, frac)


def rand_src(rng, c, slot):
    if c.kind in ("fcvt_if", "fmv_ix", "fmvp"):
        w = 32 if getattr(c, "src_int", ("l",))[0] == "w" or c.kind == "fmvp" else 64
        r = rng.random()
        if r < 0.5:
            v = rng.getrandbits(64)
        elif r < 0.8:
            v = rng.choice([0, 1, (1 << 64) - 1, (1 << 63) - 1, 1 << 63,
                            (1 << 31) - 1, 1 << 31, (1 << 32) - 1]) \
                + rng.randrange(-3, 4)
        else:
            v = rng.getrandbits(w)
        return v & (1 << 64) - 1
    fmt = c.src_fmt
    bits = rand_fp(rng, fmt)
    if fmt != "d" and rng.random() < 0.08:
        # improper box variant
        return bits | (rng.getrandbits(64) & ~((1 << (sum(FMT[fmt]) + 1)) - 1))
    return box(fmt, bits)


RANDOM_COUNT = {"arith": 256, "fma": 256, "cmp": 256, "minmax": 192,
                "sgnj": 192, "sqrt": 256, "fround": 192, "fclass": 128,
                "fmv_xi": 128, "fmv_ix": 128, "fcvt_ff": 256,
                "fcvt_fi": 256, "fcvtmod": 256, "fcvt_if": 256,
                "fli": 0, "fmvp": 0}


def random_vecs(classes):
    vecs = []
    for c in classes:
        rng = random.Random("%d:%s" % (SEED, c.name))
        for i in range(RANDOM_COUNT[c.kind]):
            srcs = [rand_src(rng, c, s) for s in range(c.n_src)]
            if c.rm:
                if rng.random() < 0.15:
                    vecs.append(Vec(c, build_word(c, rm=7), srcs,
                                    frm=rng.randrange(5)))
                else:
                    vecs.append(Vec(c, build_word(c, rm=rng.randrange(5)),
                                    srcs, frm=rng.randrange(5)))
            else:
                vecs.append(Vec(c, build_word(c), srcs,
                                frm=rng.randrange(5)))
    return vecs


# ---------------- gate / trap corpus ----------------

def gate_vecs(classes):
    """FS/priv/virtual-FS/misa gates, reserved rm/frm, per class where
    the gate is class-relevant; representative classes get the full
    priv x FS matrix."""
    vecs = []
    rep = {"Fadd_s", "Fadd_d", "Fadd_h", "Fcvt_w_s", "Feq_d", "Fli_s",
           "Fmadd_d", "Fmv_x_w", "Fclass_s"}
    for c in classes:
        fmt = getattr(c, "src_fmt", None) or c.fmt
        pool = boxed_pool(fmt) if fmt else {}
        srcs = [pool.get("onehalf", 0x3FF8000000000000)] * max(c.n_src, 0)
        if c.kind in ("fcvt_if", "fmv_ix", "fmvp"):
            srcs = [0x3FF8000000000000] * c.n_src
        if c.kind == "fli":
            word = build_word(c, fli_idx=16)
        elif c.rm:
            word = build_word(c, rm=0)
        else:
            word = build_word(c)
        # FS=0 illegal for every FP class, M and U
        for gate in ("M0", "U0", "S0"):
            vecs.append(Vec(c, word, srcs, gate=gate, label="fs_off"))
        # FS=1 (Initial) and FS=2 (Clean) retire; FS=3 covered directed
        for gate in ("M1", "M2", "U3", "S3"):
            vecs.append(Vec(c, word, srcs, gate=gate, label="fs_on"))
        if c.name in rep:
            for priv in ("U", "S", "M", "VU", "VS"):
                for fs in range(4):
                    for vfs in ((0, 3) if priv in ("VU", "VS") else (3,)):
                        gate = "%s%dv%d" % (priv, fs, vfs)
                        vecs.append(Vec(c, word, srcs, gate=gate,
                                        label="priv_fs_matrix"))
            # misa F/D cleared (bit 5 / bit 3)
            for bit in (5, 3):
                vecs.append(Vec(c, word, srcs, gate="M3m%d" % bit,
                                label="misa_cleared"))
        if c.rm:
            for rm in (5, 6):
                vecs.append(Vec(c, build_word(c, rm=rm), srcs,
                                label="rm_reserved"))
            for frm in (5, 6, 7):
                vecs.append(Vec(c, build_word(c, rm=7), srcs, frm=frm,
                                label="frm_reserved_dyn"))
            # reserved frm is harmless when rm is static
            vecs.append(Vec(c, build_word(c, rm=0), srcs, frm=7,
                            label="frm_reserved_static_rm"))
    return vecs


# ---------------- upstream oracle (drive_p2 protocol) ----------------

def gate_state(gate):
    priv = gate.rstrip("0123456789vm")
    rest = gate[len(priv):]
    fs = int(rest[0])
    vfs, misa = 3, MISA
    i = 1
    while i < len(rest):
        if rest[i] == "v":
            vfs = int(rest[i + 1]); i += 2
        elif rest[i] == "m":
            misa &= ~(1 << int(rest[i + 1])); i += 2
        else:
            raise AssertionError(gate)
    mstatus = 0xA00000000 | (fs << 13) | (1 << 9)       # FS, VS=1
    vsstatus = 0x200000000 | (vfs << 13) | (1 << 9)
    return priv, mstatus, vsstatus, misa


def render_job(jid, gate, fcsr_in, x, f, mem, insts):
    priv, mstatus, vsstatus, misa = gate_state(gate)
    out = ["job %s" % jid,
           "state priv=%s pc=0x80000000 misa=0x%x mstatus=0x%x "
           "vsstatus=0x%x hstatus=0x200000200 fcsr=0x%x "
           "mtvec=0x80002000 stvec=0x80003000 vstvec=0x80004000 "
           "medeleg=0x0 hedeleg=0x0" % (priv, misa, mstatus, vsstatus, fcsr_in)]
    if x:
        out.append("x " + " ".join("%d=0x%x" % kv for kv in sorted(x.items())))
    if f:
        out.append("f " + " ".join("%d=0x%x" % kv for kv in sorted(f.items())))
    for addr, data in sorted((mem or {}).items()):
        out.append("mem 0x%x:%s" % (addr, data.hex()))
    for w in insts:
        out.append("inst 0x%x 4" % w)
    out.append("end")
    return "\n".join(out) + "\n"


def run_driver(drive, config, jobs_text):
    p = subprocess.run([drive, config], input=jobs_text.encode(),
                       stdout=subprocess.PIPE, check=True)
    return [json.loads(l) for l in p.stdout.decode().splitlines() if l.strip()]


def oracle_vecs(drive, config, vecs):
    """Fill vec.outcome from upstream execute, chunked."""
    for base in range(0, len(vecs), 4000):
        chunk = vecs[base:base + 4000]
        text = []
        for i, v in enumerate(chunk):
            x = {1: v.srcs[0], 2: v.srcs[1], 4: 0x5A5A5A5A5A5A5A5A}
            f = {1: v.srcs[0], 2: v.srcs[1], 3: v.srcs[2],
                 4: 0x5A5A5A5A5A5A5A5A}
            text.append(render_job(base + i, v.gate, v.fcsr_in, x, f,
                                   None, [v.word]))
        results = run_driver(drive, config, "".join(text))
        assert len(results) == len(chunk)
        for v, r in zip(chunk, results):
            step = r["steps"][0]
            if step["kind"] != "retire":
                v.outcome = ["trap", step["cause"]]
                continue
            writes = step["xwrites"] if v.cls.x_dest else step["fwrites"]
            dest = [w for reg, w in writes if reg == 4]
            assert len(dest) == 1, (v.cls.mn, v.label, step)
            fflags = v.fcsr_in & 0x1F
            for csr, val in step["csr_writes"]:
                if csr == 3:                     # fcsr
                    fflags = int(val, 16) & 0x1F
            v.outcome = [dest[0], fflags]
    return vecs


def write_vecs(path, vecs, kind):
    counts = collections.Counter(v.cls.cat for v in vecs)
    traps = sum(1 for v in vecs if v.outcome[0] == "trap")
    with open(path, "w") as fh:
        fh.write(json.dumps(
            {"format": "nova-fp-p3/1", "kind": kind, "seed": SEED,
             "vectors": len(vecs), "traps": traps,
             "by_category": dict(sorted(counts.items())),
             "oracle": "original upstream Sail execute via drive_p2",
             "row": "[class, word, fcsr_in, gate, [src0,src1,src2], "
                    "outcome, label]"},
            separators=(",", ":")) + "\n")
        for v in vecs:
            fh.write(json.dumps(
                [v.cls.name, hx(v.word), hx(v.fcsr_in), v.gate,
                 [hx(s) for s in v.srcs], v.outcome, v.label],
                separators=(",", ":")) + "\n")
    return counts, traps


# ---------------- effect-replay sequences ----------------

def enc_csr(csr, rs1, funct3, rd):
    return (csr << 20) | (rs1 << 15) | (funct3 << 12) | (rd << 7) | 0x73


def enc_fload(fmt, rd, rs1, imm):
    f3 = {"h": 1, "s": 2, "d": 3}[fmt]
    return ((imm & 0xFFF) << 20) | (rs1 << 15) | (f3 << 12) | (rd << 7) | 0x07


def enc_fstore(fmt, rs2, rs1, imm):
    f3 = {"h": 1, "s": 2, "d": 3}[fmt]
    return (((imm >> 5) & 0x7F) << 25) | (rs2 << 20) | (rs1 << 15) | \
        (f3 << 12) | ((imm & 0x1F) << 7) | 0x27


def sequences(classes):
    by_mn = {c.mn: c for c in classes}
    seqs = []

    def fp(mn, rm=0, rd=8, rs1=5, rs2=6, rs3=7, fli_idx=16):
        c = by_mn[mn]
        return build_word(c, rm=rm if c.rm else None, rd=rd, rs1=rs1,
                          rs2=rs2, rs3=rs3, fli_idx=fli_idx)

    base_f = {5: box("s", named("s")["onehalf"]),
              6: box("s", named("s")["twohalf"]),
              7: box("d", named("d")["onehalf"]),
              9: box("h", named("h")["snan"])}
    base_x = {5: 0x3F800000, 6: -7 & (1 << 64) - 1, 10: RAM,
              13: (3 << 13), 14: 0x1F}
    mem = {RAM: bytes(range(64))}

    def add(kind, insts, gate="M3", fcsr_in=0, x=None, f=None, m=None):
        seqs.append({"id": "seq%d" % len(seqs), "kind": kind, "gate": gate,
                     "fcsr_in": fcsr_in, "x": x or dict(base_x),
                     "f": f or dict(base_f), "mem": m or dict(mem),
                     "insts": insts})

    # directed: flag accrual + CSR views
    add("directed", [fp("fadd_s", rd=8), enc_csr(0x001, 0, 2, 11),   # csrrs fflags
                     fp("fmul_s", rd=8, rs1=9),                      # sNaN-ish box
                     enc_csr(0x003, 0, 2, 12),                       # csrrs fcsr
                     enc_csr(0x001, 14, 1, 0),                       # csrrw fflags=x14
                     fp("fdiv_s", rd=8, rs1=5, rs2=5),
                     enc_csr(0x002, 2, 5, 0),                        # csrrwi frm=2
                     fp("fadd_s", rm=7, rd=8),
                     enc_csr(0x002, 0, 2, 11)])
    # directed: FS off -> trap -> restore via mstatus write
    add("directed", [enc_csr(0x300, 13, 3, 0),                       # csrrc mstatus, FS bits
                     fp("fadd_s", rd=8),
                     enc_csr(0x300, 13, 2, 0),                       # csrrs mstatus
                     fp("fadd_s", rd=8),
                     enc_csr(0x300, 0, 2, 11)])
    # directed: FP load/store + NaN-box through memory, all widths
    add("directed", [enc_fload("d", 8, 10, 0), enc_fload("s", 9, 10, 8),
                     enc_fload("h", 11, 10, 12), fp("fadd_d", rd=12, rs1=8, rs2=7),
                     enc_fstore("d", 12, 10, 16), enc_fstore("s", 9, 10, 24),
                     enc_fstore("h", 11, 10, 28), fp("fmv_x_d", rd=11, rs1=12),
                     fp("fmv_d_x", rd=13, rs1=11)])
    # directed: conversions + compares feeding int regs
    add("directed", [fp("fcvt_d_s", rd=8), fp("fcvt_w_d", rd=11, rs1=8),
                     fp("fcvt_s_w", rd=9, rs1=11), fp("feq_s", rd=12, rs1=9, rs2=5),
                     fp("fclass_s", rd=13, rs1=9), fp("fsgnj_s", rd=14, rs1=9, rs2=6),
                     fp("fmin_s", rd=15, rs1=9, rs2=6), fp("fmaxm_s", rd=16, rs1=9, rs2=9)])
    # directed: fli + fround + fcvtmod
    add("directed", [fp("fli_s", rd=8, fli_idx=31), fp("fli_d", rd=9, fli_idx=30),
                     fp("fround_s", rm=0, rd=11, rs1=5), fp("froundnx_d", rm=4, rd=12, rs1=7),
                     fp("fcvtmod_w_d", rd=13, rs1=7), fp("fsqrt_d", rd=14, rs1=7)])
    # directed: reserved frm via CSR then DYN trap, static rm ok
    add("directed", [enc_csr(0x002, 7, 5, 0), fp("fadd_s", rm=7, rd=8),
                     fp("fadd_s", rm=0, rd=8), enc_csr(0x002, 0, 5, 0),
                     fp("fadd_s", rm=7, rd=8)])
    # directed: virtual FS gate
    add("directed", [fp("fadd_s", rd=8)], gate="VU3v0")
    add("directed", [fp("fadd_s", rd=8), fp("fmul_d", rd=9, rs1=7, rs2=7)],
        gate="VS3v3")

    rng = random.Random("%d:seq" % SEED)
    fp_mns = [c.mn for c in classes if c.mn not in ("fmvh_x_d", "fmvp_d_x")]
    for _ in range(200):
        insts = []
        for _ in range(rng.randrange(8, 25)):
            r = rng.random()
            if r < 0.70:
                mn = rng.choice(fp_mns)
                rd = rng.randrange(5, 17)
                if by_mn[mn].x_dest and rd == 10:
                    rd = 11          # keep x10 = RAM base for ld/st
                insts.append(fp(mn, rm=rng.randrange(5), rd=rd,
                                rs1=rng.randrange(5, 17),
                                rs2=rng.randrange(5, 17),
                                rs3=rng.randrange(5, 17),
                                fli_idx=rng.randrange(32)))
            elif r < 0.85:
                csr = rng.choice([0x001, 0x002, 0x003])
                insts.append(enc_csr(csr, rng.choice([0, 5, 14]),
                                     rng.choice([1, 2, 3, 5, 6, 7]),
                                     rng.choice([0, 11, 12])))
            else:
                fmt = rng.choice("hsd")
                if rng.random() < 0.5:
                    insts.append(enc_fload(fmt, rng.randrange(5, 17), 10,
                                           rng.choice([0, 8, 16, 24, 32, 40])))
                else:
                    insts.append(enc_fstore(fmt, rng.randrange(5, 17), 10,
                                            rng.choice([0, 8, 16, 24, 32, 40])))
        f = {i: box(rng.choice("hsd"), rand_fp(rng, rng.choice("hsd")))
             for i in range(5, 17)}
        x = dict(base_x)
        x.update({i: rng.getrandbits(64) for i in (5, 6, 11, 12)})
        add("random", insts, fcsr_in=rng.randrange(5) << 5,
            x=x, f=f)
    return seqs


def oracle_seqs(drive, config, seqs):
    text = "".join(render_job(s["id"], s["gate"], s["fcsr_in"], s["x"],
                              s["f"], s["mem"], s["insts"]) for s in seqs)
    results = run_driver(drive, config, text)
    assert len(results) == len(seqs)
    out = []
    for s, r in zip(seqs, results):
        steps = [{"kind": st["kind"], "cause": st["cause"],
                  "xwrites": st["xwrites"], "fwrites": st["fwrites"]}
                 for st in r["steps"]]
        mem_writes = {}
        for st in r["steps"]:
            for _priv, _kind, paddr, _w, hexv in st["mem_writes"]:
                base = int(paddr, 16)
                for i in range(len(hexv) // 2):
                    mem_writes[hx(base + i)] = hexv[2 * i:2 * i + 2]
        out.append({
            "id": s["id"], "kind": s["kind"], "gate": s["gate"],
            "fcsr_in": hx(s["fcsr_in"]),
            "x": {str(k): hx(v) for k, v in sorted(s["x"].items())},
            "f": {str(k): hx(v) for k, v in sorted(s["f"].items())},
            "mem": {hx(k): v.hex() for k, v in sorted(s["mem"].items())},
            "insts": [hx(w) for w in s["insts"]],
            "steps": steps,
            "final": {"priv": r["final"]["priv"],
                      "fcsr": r["final"]["state"]["fcsr"],
                      "mstatus": r["final"]["state"]["mstatus"],
                      "x": r["final"]["x"], "f": r["final"]["f"],
                      "mem_writes": mem_writes}})
    return out


# ---------------- pyisa secondary classification ----------------

def classify_pyisa(drive, config, classes):
    """Drive the pyisa FPU vectors (24/class) through upstream Sail
    as-encoded (regs from src_val operands, NaN-boxed when narrow;
    fcsr frm from the frm operand) and classify vs the pyisa outcome."""
    by_name = {c.name: c for c in classes}
    rows = []
    jobs = []
    for fn in sorted(glob.glob(os.path.join(HERE, "compute", "FPU_*.jsonl"))):
        for line in open(fn):
            r = json.loads(line)
            if not isinstance(r, list):
                continue
            cls, _tag, word, combo, ops, outcome = r
            rows.append((by_name[cls], int(word, 16), combo, ops, outcome))
    vecs = []
    for c, word, combo, ops, outcome in rows:
        srcs = []
        for i in range(3):
            v = int(ops[i], 16) if i < len(ops) and c.kind != "fli" else 0
            fmt = getattr(c, "src_fmt", None)
            if fmt and fmt != "d" and c.kind not in ("fcvt_if", "fmv_ix", "fmvp") \
                    and v < (1 << (sum(FMT[fmt]) + 1)):
                v = box(fmt, v)
            srcs.append(v)
        frm = int(ops[-1], 16) & 7 if c.cat != "FPU_COMPARE" \
            and c.kind != "fli" and len(ops) > c.n_src else 0
        v = Vec(c, word, srcs, frm=frm)
        # pyisa dest/source regs are wherever the capture put them;
        # rewrite fields to corpus convention (opcode fields kept).
        rm = (word >> 12) & 7 if c.rm else None
        v.word = build_word(c, rm=rm,
                            fli_idx=(word >> 15) & 31)
        vecs.append(v)
    oracle_vecs(drive, config, vecs)
    verdicts = collections.Counter()
    per_class = collections.defaultdict(collections.Counter)
    examples = collections.defaultdict(list)
    for (c, word, combo, ops, outcome), v in zip(rows, vecs):
        if isinstance(outcome, dict):
            verdict = "pyisa_exc_upstream_" + \
                ("trap" if v.outcome[0] == "trap" else "retire")
        elif v.outcome[0] == "trap":
            verdict = "upstream_trap_pyisa_result"
        else:
            py_res, py_flags = int(outcome[0], 16) & (1 << 64) - 1, \
                int(outcome[1], 16)
            up_res, up_flags = int(v.outcome[0], 16), v.outcome[1]
            # pyisa narrow FP results may be unboxed; box to compare
            fmt = getattr(c, "dst_fmt", None)
            if fmt and fmt != "d" and not c.x_dest and \
                    py_res < (1 << (sum(FMT[fmt]) + 1)):
                py_res = box(fmt, py_res)
            if py_res == up_res and py_flags == up_flags:
                verdict = "agree"
            elif py_res == up_res:
                verdict = "flags_diff"
            elif fmt and _is_nan(fmt, py_res) and _is_nan(fmt, up_res):
                verdict = "nan_payload_diff"
            else:
                verdict = "result_diff"
            if verdict != "agree" and c.rm and ((word >> 12) & 7) != 7 \
                    and ((word >> 12) & 7) != v.fcsr_in >> 5:
                verdict += "+rm_source"
            sfmt = getattr(c, "src_fmt", None)
            if verdict.startswith("result_diff") and sfmt and sfmt != "d":
                w = sum(FMT[sfmt]) + 1
                if any(int(ops[i], 16) >> w not in (0, (1 << (64 - w)) - 1)
                       for i in range(min(c.n_src, len(ops)))):
                    verdict += "+nan_box_input"
        if combo != 0:
            verdict += "@rv32" if combo == 1 else "@zcmp_space"
        verdicts[verdict] += 1
        per_class[c.name][verdict] += 1
        if not verdict.startswith("agree") and len(examples[c.name]) < 2:
            examples[c.name].append(
                {"word": hx(word), "combo": combo, "ops": ops,
                 "pyisa": outcome, "upstream": v.outcome,
                 "verdict": verdict})
    return verdicts, per_class, examples


def _is_nan(fmt, reg):
    eb, fb = FMT[fmt]
    w = eb + fb + 1
    bits = reg & (1 << w) - 1
    return (bits >> fb) & ((1 << eb) - 1) == (1 << eb) - 1 and \
        bits & ((1 << fb) - 1) != 0


# ---------------- main ----------------

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--drive", required=True,
                    help="drive_p2 binary built against ORIGINAL upstream")
    ap.add_argument("--config",
                    default=os.path.join(REPO, "sail/config/"
                                         "nova_rv64_v128_e64.json"))
    ap.add_argument("--only", default="directed,random,gates,seq,pyisa")
    ap.add_argument("--out-dir", default=HERE)
    ap.add_argument("--check", action="store_true",
                    help="regenerate to temp dir and byte-compare")
    args = ap.parse_args()
    only = set(args.only.split(","))
    out_dir = tempfile.mkdtemp(prefix="fp_p3_check_") if args.check \
        else args.out_dir
    classes = load_classes()
    summary = {}
    for kind, gen in (("directed", directed), ("random", random_vecs),
                      ("gates", gate_vecs)):
        if kind not in only:
            continue
        vecs = gen(classes)
        oracle_vecs(args.drive, args.config, vecs)
        counts, traps = write_vecs(
            os.path.join(out_dir, "fp_p3_%s.jsonl" % kind), vecs, kind)
        per_kind = collections.Counter(v.cls.kind for v in vecs)
        summary[kind] = {"vectors": len(vecs), "traps": traps,
                         "by_category": dict(sorted(counts.items())),
                         "by_kind": dict(sorted(per_kind.items()))}
        print(kind, len(vecs), "traps", traps, dict(sorted(counts.items())))
    if "seq" in only:
        seqs = oracle_seqs(args.drive, args.config, sequences(classes))
        with open(os.path.join(out_dir, "fp_p3_seq.jsonl"), "w") as fh:
            fh.write(json.dumps(
                {"format": "nova-fp-p3-seq/1", "seed": SEED,
                 "sequences": len(seqs),
                 "insts": sum(len(s["insts"]) for s in seqs)},
                separators=(",", ":")) + "\n")
            for s in seqs:
                fh.write(json.dumps(s, separators=(",", ":")) + "\n")
        summary["seq"] = {"sequences": len(seqs),
                          "insts": sum(len(s["insts"]) for s in seqs)}
        print("seq", summary["seq"])
    if "pyisa" in only:
        verdicts, per_class, examples = classify_pyisa(
            args.drive, args.config, classes)
        with open(os.path.join(out_dir, "fp_p3_pyisa.jsonl"), "w") as fh:
            fh.write(json.dumps(
                {"format": "nova-fp-p3-pyisa/1",
                 "verdicts": dict(sorted(verdicts.items()))},
                separators=(",", ":")) + "\n")
            for name in sorted(per_class):
                fh.write(json.dumps(
                    {"class": name,
                     "verdicts": dict(sorted(per_class[name].items())),
                     "examples": examples.get(name, [])},
                    separators=(",", ":")) + "\n")
        summary["pyisa"] = dict(sorted(verdicts.items()))
        print("pyisa", summary["pyisa"])
    if args.check:
        bad = []
        for fn in sorted(os.listdir(out_dir)):
            a = open(os.path.join(out_dir, fn), "rb").read()
            b_path = os.path.join(HERE, fn)
            b = open(b_path, "rb").read() if os.path.exists(b_path) else b""
            if a != b:
                bad.append(fn)
        print("check:", "IDENTICAL" if not bad else "DIFFERS %s" % bad)
        return 1 if bad else 0
    return 0


if __name__ == "__main__":
    sys.exit(main())
