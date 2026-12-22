#!/usr/bin/env python3
"""Capture pyisa oracle vectors (secondary/regression reference).

Reads a pyisa tree (the directory that contains ``pyisa/``) supplied via
``--pyisa-root`` or the ``PYISA_ROOT`` environment variable; no default
location is baked in.  Writes deterministic vector files under
``tests/isa_vectors/`` (override with ``--out``):

  classes.json                  per-class decode snapshot table (all classes)
  boundary.jsonl                uncovered (segment/group) classes: decode
                                words only, compute marked uncovered
  compute/<CATEGORY>.jsonl      operands-in / result-or-fault-out vectors
                                for every covered class
  decode_random32.jsonl         seeded random 32-bit words x decode combos
  decode_compressed16.jsonl     exhaustive 16-bit space x decode combos
  MANIFEST.md                   provenance, format spec, coverage, hashes

``--check`` replays the stored vectors against the pyisa tree and
verifies every stored outcome (compute, decode, boundary words).

Vector line format (compute files): a JSON header object, then one JSON
array per vector:
  [class, tag, word, combo, [operands...], outcome]
``word`` is a true encoding of ``class`` found by sweeping the pyisa
decoder (see MANIFEST.md); ``combo`` indexes the header's
[rv_type, enable_zcd] list (rv_type 1 = RV64, 0 = RV32).  All scalar
integers are hex strings ("0x..." / "-0x...") preserving the exact
Python int; vector values are 128-bit hex strings; lists are arrays of
hex strings.  ``outcome`` is either the result-field array (header
order) or {"exc": type, "msg": str} when compute() raised.
"""

import argparse
import collections
import contextlib
import dataclasses
import hashlib
import io
import inspect
import json
import os
import random
import re
import subprocess
import sys
import time

SEED_DEFAULT = 20261222
COMBOS = [(1, True), (0, True), (1, False)]  # (rv_type, enable_zcd)
COMBO_NAMES = ["rv64_zcd", "rv32_zcd", "rv64_zcmp_space"]

# Category -> operand dataclass in pyisa.riscv.phase_dataclasses.
# Verified at runtime against the static-backend ABI operand lists.
OPERAND_DATACLASS = {
    "INT_ALU_RR": "IntAluRROperands",
    "INT_ALU_CM_MV": "IntAluRROperands",
    "PSEUDO_OP": "IntAluRROperands",
    "INT_ALU_RI": "IntAluRIOperands",
    "LUI_AUIPC": "LuiAuipcOperands",
    "LSU_INT_LOAD": "LsuIntLoadOperands",
    "LSU_INT_STORE": "LsuIntStoreOperands",
    "LSU_FLOAT_LOAD": "LsuFloatLoadOperands",
    "LSU_FLOAT_STORE": "LsuFloatStoreOperands",
    "LSU_ATOMIC": "LsuAtomicOperands",
    "LSU_LR_SC": "LsuLrScOperands",
    "FPU_RR": "FpuRROperands",
    "FPU_RI": "FpuRIOperands",
    "FPU_FMA": "FpuFMAOperands",
    "FPU_COMPARE": "FpuCompareOperands",
    "FPU_FLOAT_TO_INT": "FpuFloatToIntOperands",
    "FPU_INT_TO_FLOAT": "FpuIntToFloatOperands",
    "FPU_FLI": "FpuFliOperands",
    "BRANCH": "BranchOperands",
    "JUMP_JAL": "JumpJalOperands",
    "JUMP_JALR": "JumpJalrOperands",
    "JUMP_CJ": "JumpCJOperands",
    "JUMP_CJR": "JumpCJROperands",
    "CSR": "CsrOperands",
    "SYSTEM_PRIV": "SystemPrivOperands",
    "SYSTEM_FENCE": "SystemFenceOperands",
    "SYSTEM_FENCE_I": "SystemFenceIOperands",
    "SYSTEM_VSETVL": "SystemVsetvlOperands",
    "VEC_ALU_VV": "VecAluVVOperands",
    "VEC_EXTRACT_TO_SCALAR": "VecExtractToScalarOperands",
    "VEC_LSU_UNIT_STRIDE_LOAD": "VecLsuUnitStrideLoadOperands",
    "VEC_LSU_UNIT_STRIDE_STORE": "VecLsuUnitStrideStoreOperands",
    "ZCMP_MV": "IntAluCmMVSAOperands",
    "ZCMP_STACK": "LsuCmPushPopRetOperands",
}

VEC_FIELDS = {
    "vec_src_0", "vec_src_1", "vec_src_2", "vec_src", "v0", "vd",
    "vec_result",
}
MASK64 = (1 << 64) - 1


def hx(v):
    v = int(v)
    return ("-0x%x" % -v) if v < 0 else ("0x%x" % v)


def unhx(s):
    return int(s, 16)


def word_hx(w):
    return ("0x%04x" % w) if (w & 3) != 3 else ("0x%08x" % w)


class Pyisa:
    """Loaded pyisa backend: classes, decoder, dataclasses, ABI."""

    def __init__(self, root):
        self.root = root
        for p in (root, os.path.join(root, "pyisa", "out"),
                  os.path.join(root, "pyisa")):
            sys.path.insert(0, p)
        import riscv.isa_header as header
        from riscv.decoder import Decoder
        from pyisa.riscv.runtime import Instruction, MachInstWrapper
        import pyisa.riscv.phase_dataclasses as pd

        self.header = header
        self.decoder = Decoder()
        self.Instruction = Instruction
        self.MachInstWrapper = MachInstWrapper
        self.pd = pd
        self.classes = {
            n: c for n, c in vars(header).items()
            if inspect.isclass(c) and issubclass(c, Instruction)
            and c is not Instruction
        }
        abi_path = os.path.join(
            root, "pyisa", "out", "riscv", "static_isa.codon.abi.json")
        with open(abi_path) as f:
            self.abi = json.load(f)
        self.vlen = self.abi["vlen"]
        # class -> (category, tag) for the statically covered set
        self.covered = {}
        for cat, spec in self.abi["categories"].items():
            for name, tag in spec["tags"].items():
                self.covered[name] = (cat, tag)
        self.boundary = sorted(set(self.classes) - set(self.covered))
        # representative instance per class (word 0) for snapshot fields
        self.rep = {}
        for name, cls in self.classes.items():
            self.rep[name] = cls(MachInstWrapper(0, 1))
        self.category = {n: self.rep[n].category for n in self.classes}
        # sanity: ABI category agrees with the generated class
        for name, (cat, _tag) in self.covered.items():
            assert self.category[name] == cat, (name, cat)
            fields = [f.name for f in dataclasses.fields(
                getattr(pd, OPERAND_DATACLASS[cat]))]
            assert fields == self.abi["categories"][cat]["operands"], cat

    def wrap(self, word, combo):
        rv, zcd = COMBOS[combo]
        m = self.MachInstWrapper(word, rv)
        if not zcd:
            m.disable_extension("zcd")
        return m

    def decode(self, word, combo):
        return self.decoder.decode_inst(self.wrap(word, combo))

    def decode_name(self, word, combo):
        inst = self.decode(word, combo)
        name = type(inst).__name__
        return "unknown" if name == "Instruction" else name

    def instantiate(self, name, word, combo):
        return self.classes[name](self.wrap(word, combo))


# ---------------------------------------------------------------------------
# Decoder sweep: find true encodings per class
# ---------------------------------------------------------------------------

def signature(inst, word, combo):
    return (
        combo,
        getattr(inst, "imm", 0),
        (word >> 12) & 7,          # funct3 / rm
        (word >> 7) & 31,          # rd / vd
        (word >> 15) & 31,         # rs1 / vs1
        (word >> 20) & 31,         # rs2 / vs2
        (word >> 25) & 1,          # vm
        getattr(inst, "mem_size", 0),
        (word >> 20) & 0xFFF,      # imm12 / csr
        (word >> 2) & 0x1F,        # compressed rc2/rdrs2 field
        (word >> 10) & 0x7,        # compressed funct field
    )


class CandidateSearch:
    def __init__(self, py):
        self.py = py
        self.cands = collections.defaultdict(dict)  # name -> sig -> (w, combo)
        self.decodes = 0

    def try_word(self, word, combo):
        self.decodes += 1
        inst = self.py.decode(word, combo)
        name = type(inst).__name__
        if name == "Instruction":
            return None
        bucket = self.cands[name]
        if len(bucket) < 64:
            sig = signature(inst, word, combo)
            if sig not in bucket:
                bucket[sig] = (word, combo)
        return name

    def sweep(self):
        # exhaustive compressed space, all combos (zcmp lives in the
        # enable_zcd=0 space; c.jal / c.flw are RV32-only)
        for combo in range(len(COMBOS)):
            for w in range(65536):
                self.try_word(w, combo)
        # structured 32-bit: funct7 x funct3 x opcode, distinct regs
        for combo in (0, 1):
            for opcode in range(0x03, 128, 4):
                for f3 in range(8):
                    for f7 in range(128):
                        self.try_word(
                            (f7 << 25) | (12 << 20) | (11 << 15)
                            | (f3 << 12) | (10 << 7) | opcode, combo)
        # rs2-as-funct5 spaces (crypto, fcvt, zip/sha512 RV32 forms...)
        for combo in (0, 1):
            for opcode in (0x33, 0x3B, 0x53, 0x13, 0x1B):
                for f3 in range(8):
                    for f7 in range(128):
                        for rs2 in range(32):
                            self.try_word(
                                (f7 << 25) | (rs2 << 20) | (11 << 15)
                                | (f3 << 12) | (10 << 7) | opcode, combo)
        # vector rs1-as-simm5/uimm space
        for f3 in range(8):
            for f7 in range(128):
                for rs1 in range(32):
                    self.try_word(
                        (f7 << 25) | (12 << 20) | (rs1 << 15)
                        | (f3 << 12) | (10 << 7) | 0x57, 0)
        # vector/fp/atomic rs2 variants
        for opcode in (0x57, 0x07, 0x27, 0x2F, 0x43, 0x47, 0x4B, 0x4F):
            for f3 in range(8):
                for f7 in range(128):
                    for rs2 in (0, 1, 2, 3, 4, 5, 8, 16, 31):
                        self.try_word(
                            (f7 << 25) | (rs2 << 20) | (11 << 15)
                            | (f3 << 12) | (10 << 7) | opcode, 0)
        # imm12 spaces (clz/cbo/prefetch/hint/vlm/vsm/fence/system...)
        for combo, opcodes in ((0, (0x13, 0x1B, 0x0F, 0x73, 0x07, 0x27)),
                               (1, (0x13, 0x1B))):
            for opcode in opcodes:
                for f3 in range(8):
                    for imm12 in range(4096):
                        self.try_word(
                            (imm12 << 20) | (11 << 15) | (f3 << 12)
                            | (10 << 7) | opcode, combo)
        for opcode in (0x13, 0x0F):  # rd = x0 forms (hint/prefetch/cbo)
            for f3 in range(8):
                for imm12 in range(4096):
                    self.try_word(
                        (imm12 << 20) | (11 << 15) | (f3 << 12) | opcode, 0)

    def mutate(self):
        """Field mutations of found encodings, kept only when the mutated
        word still decodes to the same class (true encodings with diverse
        imm / rm / register fields)."""
        seeds = {n: list(b.values())[:4] for n, b in self.cands.items()}
        for name, words in seeds.items():
            for word, combo in words:
                muts = []
                for rd in (0, 1, 8, 31):
                    muts.append((word & ~(31 << 7)) | (rd << 7))
                for rs1 in (0, 1, 5, 31):
                    muts.append((word & ~(31 << 15)) | (rs1 << 15))
                for rs2 in (0, 1, 6, 31):
                    muts.append((word & ~(31 << 20)) | (rs2 << 20))
                for f3 in range(8):
                    muts.append((word & ~(7 << 12)) | (f3 << 12))
                muts.append(word ^ (1 << 25))               # vm flip
                for imm12 in (0, 1, 0x7FF, 0x800, 0xFFF, 0x123, 0xF0F):
                    muts.append((word & 0xFFFFF) | (imm12 << 20))
                for imm20 in (0, 1, 0x7FFFF, 0x80000, 0xFFFFF, 0x12345):
                    muts.append((word & 0xFFF) | (imm20 << 12))
                if (word & 3) != 3:  # compressed imm/reg fields
                    for v in (0, 1, 0x1F, 0x3F, 0x1555, 0x2AAA):
                        muts.append((word & 0xE003) | ((v & 0x1FFF) << 2))
                for m in muts:
                    if self.py.decode_name(m, combo) == name:
                        self.try_word(m, combo)

    def select(self, name, limit=8, valid=None):
        """Greedy diversity selection over candidate signatures.
        ``valid`` is an optional set of (word, combo) whose compute()
        did not raise IllegalInstFault on benign operands; valid
        encodings are preferred, keeping at most 1 invalid one for
        fault coverage when enough valid encodings exist."""
        bucket = self.cands.get(name, {})
        items = sorted(bucket.items(),
                       key=lambda kv: (kv[1][1], kv[1][0]))
        if not items:
            return []
        if valid is not None:
            good = [it for it in items if it[1] in valid]
            bad = [it for it in items if it[1] not in valid]
            if len(good) >= 4:
                chosen = self._greedy(good, limit - min(1, len(bad)))
                chosen += self._greedy(bad, min(1, len(bad)),
                                       seed=chosen)
                return [wc for _sig, wc in chosen]
            items = good + bad
        return [wc for _sig, wc in self._greedy(items, limit)]

    @staticmethod
    def _greedy(items, limit, seed=()):
        if limit <= 0 or not items:
            return []
        chosen = list(seed)
        picked = []
        rest = list(items)
        if not chosen:
            picked.append(rest.pop(0))
            chosen = list(picked)
        while rest and len(picked) < limit:
            def score(item):
                sig = item[0]
                return min(
                    sum(1 for a, b in zip(sig, c[0]) if a != b)
                    for c in chosen)
            best = max(rest, key=lambda it: (score(it), -it[1][1],
                                             -it[1][0]))
            if score(best) == 0 and picked:
                break
            picked.append(best)
            chosen.append(best)
            rest.remove(best)
        return picked


# ---------------------------------------------------------------------------
# Operand generation (directed edges + seeded random)
# ---------------------------------------------------------------------------

INT_EDGES = [
    0, 1, 2, 3, 7, 31, 32, 33, 63, 64, 65, 0x7F, 0x80, 0xFF, 0x100,
    0x7FFF, 0x8000, 0xFFFF, 0x7FFFFFFF, 0x80000000, 0xFFFFFFFF,
    0x100000000, 0x7FFFFFFFFFFFFFFF, 0x8000000000000000,
    0xFFFFFFFFFFFFFFFE, 0xFFFFFFFFFFFFFFFF, 0x5555555555555555,
    0xAAAAAAAAAAAAAAAA, 0x0123456789ABCDEF, 0xFEDCBA9876543210,
]
INT_PAIRS = [  # directed (a, b) for two-source integer ops
    (0, 0), (1, 0), (0, 1), (1, 1), (0xFFFFFFFFFFFFFFFF, 1),
    (0x8000000000000000, 0xFFFFFFFFFFFFFFFF), (0x7FFFFFFFFFFFFFFF, 1),
    (0xFFFFFFFF, 1), (5, 3), (3, 5), (0xFFFFFFFFFFFFFFF8, 2),
    (1, 63),
]
ADDRS = [
    0x1000, 0x1004, 0x0, 0x80000000, 0x7FFFFFFFF000,
    0xFFFFFFFFFFFFF000, 0xDEADBEEF000, 0x123456789A0, 0x1001, 0x1FF8,
    0xFFFFFFFFFFFFFFF8, 0x40,
]
PCS = [
    0x80000000, 0x1000, 0x0, 0xFFFFFFFE, 0x7FFFFFFFFF00, 0x12345678,
    0x80001002, 0x4, 0xFFFFFFFFFFFFFFFC, 0x2000, 0x10000, 0x6,
]

# float bit patterns per width (value in the low bits of the reg)
FP_PATTERNS = {
    16: [0x0000, 0x8000, 0x3C00, 0xBC00, 0x4000, 0x3800, 0x7BFF,
         0x0001, 0x7C00, 0xFC00, 0x7E00, 0x7D00, 0x3E00, 0x3555,
         0x0400, 0x7BFE],
    32: [0x00000000, 0x80000000, 0x3F800000, 0xBF800000, 0x40000000,
         0x3F000000, 0x7F7FFFFF, 0x00000001, 0x7F800000, 0xFF800000,
         0x7FC00000, 0x7F800001, 0x3FC00000, 0x40490FDB, 0x00800000,
         0x7F7FFFFE],
    64: [0x0000000000000000, 0x8000000000000000, 0x3FF0000000000000,
         0xBFF0000000000000, 0x4000000000000000, 0x3FE0000000000000,
         0x7FEFFFFFFFFFFFFF, 0x0000000000000001, 0x7FF0000000000000,
         0xFFF0000000000000, 0x7FF8000000000000, 0x7FF0000000000001,
         0x3FF8000000000000, 0x400921FB54442D18, 0x0010000000000000,
         0x7FEFFFFFFFFFFFFE],
}
FP_PAIRS_IDX = [(2, 2), (2, 4), (0, 0), (8, 2), (2, 8), (10, 2),
                (11, 3), (6, 6), (7, 7), (1, 2), (12, 5), (13, 13)]


def fp_width(name):
    if name.endswith("_h"):
        return 16
    if name.endswith("_d"):
        return 64
    return 32  # _s and everything else


def fp_reg(name, idx, boxed=False):
    """Float operand as a 64-bit register value (NaN-boxed if narrow)."""
    w = fp_width(name)
    pat = FP_PATTERNS[w][idx % len(FP_PATTERNS[w])]
    if w == 64:
        return pat
    if boxed:
        return pat | (MASK64 << w) & MASK64
    return pat


def rand_int(rng):
    r = rng.random()
    if r < 0.35:
        return rng.choice(INT_EDGES)
    if r < 0.55:
        return rng.getrandbits(rng.choice([8, 16, 32, 33, 63]))
    return rng.getrandbits(64)


def rand_addr(rng):
    if rng.random() < 0.5:
        return rng.choice(ADDRS)
    return (rng.getrandbits(40) << 3) | rng.choice([0, 0, 1, 2, 4])


def rand_fp_reg(name, rng):
    w = fp_width(name)
    if rng.random() < 0.6:
        return fp_reg(name, rng.randrange(16),
                      boxed=rng.random() < 0.15)
    pat = rng.getrandbits(w)
    if w == 64:
        return pat
    r = rng.random()
    if r < 0.85:
        upper = 0
    elif r < 0.95:
        upper = MASK64 << w & MASK64  # NaN-boxed
    else:
        upper = rng.getrandbits(64 - w) << w
    return pat | upper


# (sew, lmul, vta, vma, vl_mode) directed vtype/vl combinations
VTYPE_COMBOS = [
    (8, 1, 1, 1, "full"), (16, 1, 1, 1, "full"), (32, 1, 1, 1, "full"),
    (64, 1, 1, 1, "full"), (32, 2, 0, 0, "half"), (8, 8, 1, 0, "full"),
    (64, 2, 0, 1, "one"), (32, 0.5, 1, 1, "full"), (16, 4, 0, 0, "zero"),
    (8, 1, 0, 0, "three"), (32, 4, 1, 1, "full-1"), (64, 8, 1, 1, "full"),
]


def make_vtype(sew, lmul, vta, vma):
    vsew = {8: 0, 16: 1, 32: 2, 64: 3}[sew]
    vlmul = {1: 0, 2: 1, 4: 2, 8: 3, 0.125: 5, 0.25: 6, 0.5: 7}[lmul]
    return (vma << 7) | (vta << 6) | (vsew << 3) | vlmul


def vlmax(sew, lmul, vlen=128):
    return int(vlen * lmul / sew)


def directed_vtype_vl(idx, vl_cap=None):
    sew, lmul, vta, vma, mode = VTYPE_COMBOS[idx % len(VTYPE_COMBOS)]
    vm = vlmax(sew, lmul)
    vl = {"full": vm, "half": vm // 2, "one": 1, "zero": 0,
          "three": 3, "full-1": max(vm - 1, 0)}[mode]
    if vl_cap is not None:
        vl = min(vl, vl_cap)
    return make_vtype(sew, lmul, vta, vma), vl, sew


def random_vtype_vl(rng, vl_cap=None):
    sew = rng.choice([8, 16, 32, 64])
    lmul = rng.choice([1, 2, 4, 8, 0.5, 0.25])
    if vlmax(sew, lmul) == 0:
        lmul = 1
    vtype = make_vtype(sew, lmul, rng.randrange(2), rng.randrange(2))
    vm = vlmax(sew, lmul)
    vl = rng.choice([0, 1, vm, vm // 2, rng.randrange(vm + 1)])
    if vl_cap is not None:
        vl = min(vl, vl_cap)
    return vtype, vl, sew


def vec_pattern(kind, sew, rng=None):
    """128-bit vector value with element-wise directed patterns."""
    n = 128 // sew
    mask = (1 << sew) - 1
    if kind == 0:
        elems = [0] * n
    elif kind == 1:
        elems = [mask] * n
    elif kind == 2:  # incrementing small values
        elems = [(i + 1) & mask for i in range(n)]
    elif kind == 3:  # sign boundaries alternating
        elems = [((1 << (sew - 1)) if i % 2 else mask >> 1) for i in range(n)]
    elif kind == 4:  # float-ish / alternating bits
        elems = [(0xAAAAAAAAAAAAAAAA & mask) if i % 2
                 else (0x5555555555555555 & mask) for i in range(n)]
    elif kind == 5:  # edge cycle
        pool = [0, 1, mask, mask >> 1, 1 << (sew - 1), 2, mask - 1, 3]
        elems = [pool[i % len(pool)] for i in range(n)]
    elif kind == 6:  # byte increment (index-vector like)
        return int.from_bytes(bytes(range(16)), "little")
    else:
        elems = [rng.getrandbits(sew) for _ in range(n)]
    v = 0
    for i, e in enumerate(elems):
        v |= (e & mask) << (i * sew)
    return v


def vec_fp_pattern(name, sew, idx):
    """Vector of float patterns at the class's float width if it fits."""
    w = fp_width(name)
    if sew != w:
        return vec_pattern(idx % 6, sew)
    n = 128 // sew
    v = 0
    for i in range(n):
        v |= FP_PATTERNS[w][(idx + i) % 16] << (i * sew)
    return v


def gen_operands(py, cat, name, inst, word, idx, n_directed, rng):
    """Operand dict for one vector.  Encoding-bound fields (imm, csr_num,
    fence fields, vm, stack shape) are derived from the word/instance so
    the vector is realizable from (word, architectural state); aliased
    fields (base/src_val_0/scalar_val, vec_src/vec_src_0) are kept equal,
    and fields the Phase-A reader does not fill for this class are zero.
    """
    d = idx < n_directed
    i = idx
    ops = {}

    def pair():
        if d:
            return INT_PAIRS[i % len(INT_PAIRS)]
        return rand_int(rng), rand_int(rng)

    def single():
        return INT_EDGES[i % len(INT_EDGES)] if d else rand_int(rng)

    def addr():
        return ADDRS[i % len(ADDRS)] if d else rand_addr(rng)

    def pc():
        return PCS[i % len(PCS)] if d else (rand_addr(rng) & ~1)

    def frm():
        if d:
            return [0, 1, 2, 3, 4, 0, 7, 0, 1, 2, 3, 4][i % 12]
        return rng.randrange(5)

    def fp_pair():
        if d:
            a, b = FP_PAIRS_IDX[i % len(FP_PAIRS_IDX)]
            boxed = (i % 12 == 5)
            return fp_reg(name, a, boxed), fp_reg(name, b, boxed)
        return rand_fp_reg(name, rng), rand_fp_reg(name, rng)

    imm = getattr(inst, "imm", 0)
    ilen = 2 if (word & 3) != 3 else 4

    if cat in ("INT_ALU_RR", "INT_ALU_CM_MV", "PSEUDO_OP", "ZCMP_MV"):
        a, b = pair()
        if cat == "PSEUDO_OP":
            a, b = (0, 0) if d else (rand_int(rng), rand_int(rng))
        ops = {"src_val_0": a, "src_val_1": b}
        if inst.numSrcRegs < 2:
            ops["src_val_1"] = 0
    elif cat == "INT_ALU_RI":
        ops = {"src_val_0": single(), "imm": imm}
    elif cat == "LUI_AUIPC":
        ops = {"pc_val": pc(), "imm": imm}
    elif cat in ("LSU_INT_LOAD", "LSU_FLOAT_LOAD"):
        ops = {"src_val_0": addr()}
    elif cat == "LSU_INT_STORE":
        ops = {"src_val_0": addr(), "src_val_1": single()}
    elif cat == "LSU_FLOAT_STORE":
        ops = {"src_val_0": addr(),
               "src_val_1": fp_reg(name, i) if d
               else rand_fp_reg(name, rng)}
    elif cat in ("LSU_ATOMIC", "LSU_LR_SC"):
        a, b = addr(), single()
        ops = {"src_val_0": a, "src_val_1": b}
        if inst.numSrcRegs < 2:
            ops["src_val_1"] = 0
    elif cat == "FPU_RR":
        a, b = fp_pair()
        ops = {"src_val_0": a, "src_val_1": b, "frm": frm()}
    elif cat == "FPU_RI":
        ops = {"src_val_0": fp_reg(name, i, i % 12 == 5) if d
               else rand_fp_reg(name, rng), "frm": frm()}
    elif cat == "FPU_FMA":
        a, b = fp_pair()
        c = fp_reg(name, i + 5) if d else rand_fp_reg(name, rng)
        ops = {"src_val_0": a, "src_val_1": b, "src_val_2": c,
               "frm": frm()}
    elif cat == "FPU_COMPARE":
        a, b = fp_pair()
        ops = {"src_val_0": a, "src_val_1": b}
    elif cat == "FPU_FLOAT_TO_INT":
        ops = {"src_val_0": fp_reg(name, i, i % 12 == 5) if d
               else rand_fp_reg(name, rng), "frm": frm()}
    elif cat == "FPU_INT_TO_FLOAT":
        ops = {"src_val_0": single(), "frm": frm()}
    elif cat == "FPU_FLI":
        ops = {"imm": imm}
    elif cat == "BRANCH":
        a, b = pair()
        p = pc()
        ops = {"src_val_0": a, "src_val_1": b, "pc_val": p,
               "npc_val": (p + ilen) & MASK64, "imm": imm}
        if inst.numSrcRegs < 2:
            ops["src_val_1"] = 0
    elif cat == "JUMP_JAL":
        p = pc()
        ops = {"pc_val": p, "npc_val": (p + ilen) & MASK64, "imm": imm}
    elif cat == "JUMP_JALR":
        p = pc()
        ops = {"src_val_0": addr() if inst.numSrcRegs > 0 else 0,
               "npc_val": (p + ilen) & MASK64, "imm": imm,
               "jvt": addr()}
    elif cat == "JUMP_CJ":
        ops = {"pc_val": pc(), "imm": imm, "jvt": addr()}
    elif cat == "JUMP_CJR":
        ops = {"src_val_0": addr()}
    elif cat == "CSR":
        ops = {"src_val_0": single(),
               "csr_val": INT_EDGES[(i + 7) % len(INT_EDGES)] if d
               else rand_int(rng),
               "csr_num": (word >> 20) & 0xFFF}
    elif cat == "SYSTEM_PRIV":
        priv = [3, 1, 0, 3, 1, 0, 3, 3, 1, 0, 3, 1][i % 12] if d \
            else rng.choice([0, 1, 3])
        mstatus = [0, 1 << 22, 0x8000000A00001800, MASK64,
                   (1 << 22) | (3 << 11), 0x1888][i % 6] if d \
            else rand_int(rng)
        ops = {"priv_mode": priv, "mepc": pc(), "sepc": pc(),
               "mstatus": mstatus,
               "mstatus_tsr": (mstatus >> 22) & 1}
    elif cat == "SYSTEM_FENCE":
        ops = {"succ": (word >> 20) & 0xF, "pred": (word >> 24) & 0xF,
               "fm": (word >> 28) & 0xF}
    elif cat == "SYSTEM_FENCE_I":
        ops = {}
    elif cat == "SYSTEM_VSETVL":
        avl = [0, 1, 8, 16, 128, 255, MASK64, 64, 3, 1024, 2, 32][i % 12] \
            if d else rng.choice([0, 1, 7, 16, 64, 256, MASK64])
        new_vtype = [make_vtype(s, l, 1, 1) for s, l in
                     [(8, 1), (16, 1), (32, 1), (64, 1), (32, 2), (8, 8),
                      (64, 8), (32, 0.5), (16, 4), (8, 0.25), (64, 2),
                      (32, 4)]][i % 12] if d else \
            make_vtype(rng.choice([8, 16, 32, 64]),
                       rng.choice([1, 2, 4, 8, 0.5]),
                       rng.randrange(2), rng.randrange(2))
        if d and i == 11:
            new_vtype |= 1 << 31  # vill
        old_vtype, old_vl, _ = directed_vtype_vl(i + 3) if d \
            else random_vtype_vl(rng)
        ops = {"src_val_0": avl, "src_val_1": new_vtype,
               "vtype_val": old_vtype, "csr_vl": old_vl}
    elif cat == "ZCMP_STACK":
        sp = (ADDRS[i % len(ADDRS)] & ~0xF) if d \
            else (rand_addr(rng) & ~0xF)
        rlist = (word >> 4) & 0xF
        num_regs = 12 if rlist == 15 else max(rlist - 3, 0)
        stack_op = {"Cm_push": 0, "Cm_pop": 1, "Cm_popret": 2,
                    "Cm_popretz": 3}[name]
        ops = {"sp": sp, "num_regs": num_regs, "stack_op": stack_op,
               "src_val_0": sp}
    elif cat in ("VEC_ALU_VV", "VEC_EXTRACT_TO_SCALAR",
                 "VEC_LSU_UNIT_STRIDE_LOAD",
                 "VEC_LSU_UNIT_STRIDE_STORE"):
        vl_cap = 16 if "LSU" in cat else None
        if d:
            vtype, vl, sew = directed_vtype_vl(i, vl_cap)
        else:
            vtype, vl, sew = random_vtype_vl(rng, vl_cap)
        is_fp = name.startswith("Vf") or name.startswith("Vfw") \
            or name.startswith("Vfn")
        # FP vector ops have no sew=8 form; crypto forms are sew=32.
        # Keep vtype in the plausible set (other sew values mostly
        # raise Python packing errors in compute).
        want_sew = None
        if name.startswith(("Vaes", "Vsha", "Vsm", "Vclmul", "Vghsh")):
            want_sew = 32
        elif is_fp and sew == 8:
            want_sew = 32
        if want_sew is not None and sew != want_sew:
            lmul = {0: 1, 1: 2, 2: 4, 3: 8, 5: 0.125, 6: 0.25,
                    7: 0.5}[vtype & 7]
            vtype = make_vtype(want_sew, lmul, (vtype >> 6) & 1,
                               (vtype >> 7) & 1)
            vl = min(vl, vlmax(want_sew, lmul))
            if vl_cap is not None:
                vl = min(vl, vl_cap)
            sew = want_sew

        def vec(kind_off):
            if d:
                if is_fp:
                    return vec_fp_pattern(name, sew, i + kind_off)
                return vec_pattern((i + kind_off) % 7, sew)
            if rng.random() < 0.4:
                return vec_pattern(rng.randrange(7), sew, rng)
            return rng.getrandbits(128)

        mask = vec_pattern(1 if i % 3 else 4, 8) if d \
            else rng.getrandbits(128)
        specs = inst.srcRegSpecs or []
        if cat == "VEC_ALU_VV":
            if "RS1" not in specs:
                scalar = 0
            elif is_fp and sew in FP_PATTERNS:
                scalar = FP_PATTERNS[sew][i % 16] if d else \
                    rng.choice(FP_PATTERNS[sew])
            else:
                scalar = single()
            ops = {
                "vec_src_0": vec(0) if "VS1" in specs else 0,
                "vec_src_1": vec(2) if "VS2" in specs else 0,
                "vl": vl, "vtype": vtype, "vm": (word >> 25) & 1,
                "v0": mask, "scalar_val": scalar, "src_val_0": scalar,
                "vec_src_2": vec(4) if ("VS3" in specs
                                        or "VD" in specs) else 0,
                "vd": vec(1) if (inst.destRegSpecs
                                 and inst.destRegSpecs[0] == "VD") else 0,
            }
        elif cat == "VEC_EXTRACT_TO_SCALAR":
            ops = {"vec_src_1": vec(0), "v0": mask, "vl": vl,
                   "vtype": vtype}
        elif cat == "VEC_LSU_UNIT_STRIDE_LOAD":
            base = addr()
            stride = [0, 1, 8, 16, MASK64 - 7, 64, 0x1000, 4, 2, 32,
                      MASK64, 128][i % 12] if d else rand_int(rng)
            ops = {"base": base, "vl": vl, "v0": mask,
                   "src_val_0": base,
                   "src_val_1": stride if "RS2" in specs else 0,
                   "scalar_val": base, "vtype": vtype,
                   "vec_src_1": vec_pattern(6, 8) if "VS2" in specs
                   else 0}
            if not d and "VS2" in specs:
                ops["vec_src_1"] = rng.getrandbits(128)
        else:  # vector store
            base = addr()
            stride = [0, 1, 8, 16, MASK64 - 7, 64, 0x1000, 4, 2, 32,
                      MASK64, 128][i % 12] if d else rand_int(rng)
            data = vec(0) if "VS3" in specs else 0
            ops = {"base": base, "vec_src": data, "vl": vl, "v0": mask,
                   "src_val_0": base,
                   "src_val_1": stride if "RS2" in specs else 0,
                   "scalar_val": base, "vtype": vtype,
                   "vec_src_0": data,
                   "vec_src_1": vec_pattern(6, 8) if "VS2" in specs
                   else 0}
            if not d and "VS2" in specs:
                ops["vec_src_1"] = rng.getrandbits(128)
    else:
        raise ValueError("no operand generator for category " + cat)
    return ops


def build_operands(py, cat, ops):
    dc = getattr(py.pd, OPERAND_DATACLASS[cat])
    kwargs = {}
    for f in dataclasses.fields(dc):
        v = ops[f.name]
        if f.name in VEC_FIELDS:
            v = py.pd.VecBits(v & ((1 << 128) - 1), 128, 8)
        kwargs[f.name] = v
    return dc(**kwargs)


def encode_value(field, v):
    if field in VEC_FIELDS:
        return "0x%032x" % (int(getattr(v, "value", v)) & ((1 << 128) - 1))
    if isinstance(v, list):
        return [hx(x) for x in v]
    return hx(v)


def run_compute(py, cat, name, word, combo, ops):
    """Returns (result_fields, outcome) where outcome is the encoded
    result array or an exception dict.  Result fields are the result
    dataclass fields, plus CSR side-effect attrs (matching the ABI)."""
    inst = py.instantiate(name, word, combo)
    operands = build_operands(py, cat, ops)
    buf = io.StringIO()
    try:
        with contextlib.redirect_stdout(buf):
            result = inst.compute(operands)
    except Exception as e:  # fault representation: raised exception
        msg = re.sub(r"0x[0-9a-fA-F]{6,}", "0xADDR", str(e))[:160]
        out = {"exc": type(e).__name__, "msg": msg}
        if buf.getvalue():
            out["stdout"] = buf.getvalue()[:160]
        return None, out
    fields = [f.name for f in dataclasses.fields(result)]
    values = [encode_value(f, getattr(result, f)) for f in fields]
    if cat == "CSR":
        fields = fields + ["self_csr_num", "self_csr_write_valid"]
        values = values + [hx(inst.csr_num), hx(inst.csr_write_valid)]
    if buf.getvalue():
        return fields, {"result": values,
                        "stdout": buf.getvalue()[:160]}
    return fields, values


# ---------------------------------------------------------------------------
# Capture
# ---------------------------------------------------------------------------

def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def source_identity(root):
    ident = {}
    for rel in ("pyisa/out/riscv/isa_header.py",
                "pyisa/out/riscv/decoder.py",
                "pyisa/out/riscv/static_isa.codon.abi.json",
                "pyisa/riscv/phase_dataclasses.py",
                "pyisa/riscv/phase_executor.py",
                "pyisa/riscv/runtime.py"):
        ident[rel] = sha256_file(os.path.join(root, rel))
    try:
        head = subprocess.run(
            ["git", "-C", root, "rev-parse", "HEAD"],
            capture_output=True, text=True, timeout=30)
        if head.returncode == 0:
            ident["git_head"] = head.stdout.strip()
    except Exception:
        pass
    return ident


def snapshot(py, name):
    inst = py.rep[name]
    cat, tag = py.covered.get(name, (py.category[name], None))
    flags = sorted(k for k, v in vars(inst).items()
                   if k.startswith("Is") and v is True)
    return {
        "class": name,
        "mnemonic": inst.mnemonic,
        "category": cat,
        "tag": tag,
        "covered": name in py.covered,
        "op_class": inst.opClass,
        "num_src_regs": inst.numSrcRegs,
        "num_dest_regs": inst.numDestRegs,
        "src_reg_specs": list(inst.srcRegSpecs),
        "dest_reg_specs": list(inst.destRegSpecs),
        "mem_size": getattr(inst, "mem_size", 0),
        "flags": flags,
    }


def capture(py, out_dir, seed, n_vectors, n_decode):
    t0 = time.time()
    os.makedirs(os.path.join(out_dir, "compute"), exist_ok=True)
    search = CandidateSearch(py)
    search.sweep()
    search.mutate()
    print("decoder sweep: %d decodes, candidates for %d/%d classes, %.1fs"
          % (search.decodes, len(search.cands), len(py.classes),
             time.time() - t0))
    chosen = {}
    for n in py.classes:
        if n not in py.covered:
            chosen[n] = search.select(n)
            continue
        cat = py.covered[n][0]
        valid = set()
        for word, combo in search.cands.get(n, {}).values():
            inst = py.instantiate(n, word, combo)
            ops = gen_operands(py, cat, n, inst, word, 1, 12,
                               random.Random("validate"))
            _f, outcome = run_compute(py, cat, n, word, combo, ops)
            if not (isinstance(outcome, dict)
                    and outcome.get("exc") == "IllegalInstFault"):
                valid.add((word, combo))
        chosen[n] = search.select(n, valid=valid)
    no_word = sorted(n for n, c in chosen.items() if not c)
    if no_word:
        print("WARNING: no true encoding found for:", no_word)

    stats = {
        "seed": seed, "vectors_per_class": n_vectors,
        "directed_per_class": n_vectors // 2,
        "decode_words": n_decode, "sweep_decodes": search.decodes,
        "no_true_encoding": no_word,
        "per_category": {}, "exceptions": collections.Counter(),
        "stdout_vectors": 0, "result_fields": {},
        "combo_use": collections.Counter(),
    }

    # ---- compute vectors, per category ----
    by_cat = collections.defaultdict(list)
    for name, (cat, tag) in py.covered.items():
        by_cat[cat].append((tag, name))
    for cat in sorted(by_cat):
        op_fields = py.abi["categories"][cat]["operands"]
        path = os.path.join(out_dir, "compute", cat + ".jsonl")
        n_vec = 0
        result_fields = None
        lines = []
        for tag, name in sorted(by_cat[cat]):
            words = chosen[name] or [(0, 0)]
            rng = random.Random("%d:%d" % (seed, tag))
            for idx in range(n_vectors):
                word, combo = words[idx % len(words)]
                stats["combo_use"][COMBO_NAMES[combo]] += 1
                inst = py.instantiate(name, word, combo)
                ops = gen_operands(py, cat, name, inst, word, idx,
                                   n_vectors // 2, rng)
                fields, outcome = run_compute(py, cat, name, word,
                                              combo, ops)
                if fields is not None:
                    if result_fields is None:
                        result_fields = fields
                    assert fields == result_fields, (cat, name, fields)
                if isinstance(outcome, dict):
                    if "exc" in outcome:
                        stats["exceptions"][outcome["exc"]] += 1
                    if "stdout" in outcome:
                        stats["stdout_vectors"] += 1
                lines.append(json.dumps(
                    [name, tag, word_hx(word), combo,
                     [encode_value(f, ops[f]) for f in op_fields],
                     outcome], separators=(",", ":")))
                n_vec += 1
        if result_fields is None:
            result_fields = py.abi["categories"][cat]["results"]
        stats["result_fields"][cat] = result_fields
        header = {
            "format": "pyisa-oracle-compute/1", "category": cat,
            "operand_dataclass": OPERAND_DATACLASS[cat],
            "operands": op_fields, "results": stats["result_fields"][cat],
            "combos": [[rv, zcd] for rv, zcd in COMBOS],
            "classes": len(by_cat[cat]), "vectors": n_vec,
        }
        with open(path, "w") as f:
            f.write(json.dumps(header, separators=(",", ":")) + "\n")
            f.write("\n".join(lines) + "\n")
        stats["per_category"][cat] = {
            "classes": len(by_cat[cat]), "vectors": n_vec}
        print("%-32s %4d classes %6d vectors" % (cat, len(by_cat[cat]),
                                                 n_vec))

    # ---- class snapshot table ----
    classes_doc = {
        "format": "pyisa-oracle-classes/1",
        "vlen": py.vlen,
        "combos": [[rv, zcd] for rv, zcd in COMBOS],
        "combo_names": COMBO_NAMES,
        "classes": [snapshot(py, n) for n in sorted(py.classes)],
    }
    with open(os.path.join(out_dir, "classes.json"), "w") as f:
        json.dump(classes_doc, f, indent=1, sort_keys=False)
        f.write("\n")

    # ---- boundary classes: decode words only ----
    with open(os.path.join(out_dir, "boundary.jsonl"), "w") as f:
        f.write(json.dumps({
            "format": "pyisa-oracle-boundary/1",
            "note": "compute uncovered (stub in the Python backend, "
                    "absent from the static-backend ABI); decode "
                    "words only",
            "combos": [[rv, zcd] for rv, zcd in COMBOS],
        }, separators=(",", ":")) + "\n")
        for name in py.boundary:
            words = [[word_hx(w), c] for w, c in chosen[name][:4]]
            f.write(json.dumps(
                [name, py.rep[name].mnemonic, py.category[name],
                 words, "uncovered"], separators=(",", ":")) + "\n")

    # ---- random 32-bit decode vectors ----
    rng = random.Random("%d:decode32" % seed)
    words = [rng.getrandbits(32) for _ in range(n_decode)]
    outcome_counts = [collections.Counter() for _ in COMBOS]
    with open(os.path.join(out_dir, "decode_random32.jsonl"), "w") as f:
        f.write(json.dumps({
            "format": "pyisa-oracle-decode/1", "word_bits": 32,
            "seed": seed, "count": n_decode,
            "combos": [[rv, zcd] for rv, zcd in COMBOS],
            "combo_names": COMBO_NAMES,
            "line": "[word, class@combo0, class@combo1, class@combo2]",
        }, separators=(",", ":")) + "\n")
        for w in words:
            names = [py.decode_name(w, c) for c in range(len(COMBOS))]
            for c, nm in enumerate(names):
                outcome_counts[c]["unknown" if nm == "unknown"
                                  else "known"] += 1
            f.write(json.dumps(["0x%08x" % w] + names,
                               separators=(",", ":")) + "\n")
    stats["decode32_outcomes"] = [dict(c) for c in outcome_counts]

    # ---- exhaustive compressed decode vectors ----
    outcome_counts = [collections.Counter() for _ in COMBOS]
    with open(os.path.join(out_dir, "decode_compressed16.jsonl"),
              "w") as f:
        f.write(json.dumps({
            "format": "pyisa-oracle-decode/1", "word_bits": 16,
            "count": 65536,
            "combos": [[rv, zcd] for rv, zcd in COMBOS],
            "combo_names": COMBO_NAMES,
            "line": "[word, class@combo0, class@combo1, class@combo2]",
        }, separators=(",", ":")) + "\n")
        for w in range(65536):
            names = [py.decode_name(w, c) for c in range(len(COMBOS))]
            for c, nm in enumerate(names):
                outcome_counts[c]["unknown" if nm == "unknown"
                                  else "known"] += 1
            f.write(json.dumps(["0x%04x" % w] + names,
                               separators=(",", ":")) + "\n")
    stats["decode16_outcomes"] = [dict(c) for c in outcome_counts]
    stats["elapsed_s"] = round(time.time() - t0, 1)
    return stats


FIELD_WIDTHS = {
    "vec_src_0": "vec128", "vec_src_1": "vec128", "vec_src_2": "vec128",
    "vec_src": "vec128", "v0": "vec128", "vd": "vec128",
    "vec_result": "vec128",
    "frm": "u3", "vm": "u1", "vl": "int", "vtype": "int",
    "vtype_val": "int", "csr_vl": "int", "csr_num": "u12",
    "self_csr_num": "u12", "priv_mode": "u2", "succ": "u4",
    "pred": "u4", "fm": "u4", "num_regs": "int", "stack_op": "u2",
    "fault_detect": "bool", "fault_type": "int",
    "branch_taken": "bool", "trap_detect": "bool", "trap_type": "int",
    "trap_cause": "int", "flags": "u5", "self_csr_write_valid": "bool",
    "eff_addrs": "list<int>", "elem_sizes": "list<int>",
    "store_data": "int|list<int>", "reg_list": "list<int>",
    "reg_values": "list<int>",
}


def field_width(f):
    return FIELD_WIDTHS.get(f, "int64")


def write_manifest(py, out_dir, stats, ident):
    files = []
    for dirpath, _dirs, names in os.walk(out_dir):
        for n in sorted(names):
            if n == "MANIFEST.md":
                continue
            p = os.path.join(dirpath, n)
            files.append((os.path.relpath(p, out_dir),
                          os.path.getsize(p), sha256_file(p)))
    files.sort()
    total = sum(s for _n, s, _h in files)
    covered_n = len(py.covered)
    boundary_n = len(py.boundary)
    total_vec = sum(v["vectors"] for v in stats["per_category"].values())

    L = []
    L.append("# pyisa oracle vectors — manifest")
    L.append("")
    L.append("Status: **secondary / regression reference**. The primary "
             "oracle for ISA semantics is the original Sail model "
             "(pillar 1: refactor vs original Sail; pillar 2: Nova vs "
             "original Sail cosim). These vectors capture the pyisa "
             "generated Python backend's behaviour as-is — including "
             "its stubs, raised-exception faults, and any divergence "
             "from Sail — for regression comparison, not as ground "
             "truth.")
    L.append("")
    L.append("## Provenance")
    L.append("")
    L.append("- Source: pyisa generated Python backend "
             "(`pyisa/out/riscv/isa_header.py` instruction classes + "
             "`decoder.py`), phased `compute(operands)` over the "
             "per-category operand dataclasses in "
             "`pyisa/riscv/phase_dataclasses.py`.")
    if "git_head" in ident:
        L.append("- Source tree git HEAD: `%s`" % ident["git_head"])
    for rel in sorted(k for k in ident if k != "git_head"):
        L.append("- sha256 `%s`: `%s`" % (rel, ident[rel]))
    L.append("- VLEN (generation-time): %d" % py.vlen)
    L.append("- Instruction classes: %d total, %d covered by the "
             "static/Codon backend ABI (`static_isa.codon.abi.json` "
             "tags), %d boundary (segment/group vector forms, absent "
             "from the ABI; Python `compute()` is a pass-through stub "
             "returning the old `vd`)."
             % (len(py.classes), covered_n, boundary_n))
    L.append("- Seed: %d (per-class RNG seeded by (seed, tag); decode "
             "words by (seed, \"decode32\"))" % stats["seed"])
    L.append("- Capture: `tools/oracle/capture_pyisa_vectors.py "
             "--pyisa-root <dir-containing-pyisa>` "
             "(replay check: same command plus `--check`).")
    L.append("")
    L.append("## API captured (exact)")
    L.append("")
    L.append("- Registry: every `Instruction` subclass in the generated "
             "`isa_header` module (%d classes); covered set and tags "
             "from the static-backend ABI JSON." % len(py.classes))
    L.append("- Decode: `Decoder().decode_inst(word_or_wrapper, "
             "rv_type=1)`; `rv_type` 1 = RV64, 0 = RV32 (the wrapper "
             "also accepts 64/32 in helpers, but the decoder compares "
             "against 0/1). `enable_zcd` is read off the machine-word "
             "wrapper: default enabled; disabling it switches the "
             "compressed FP-double encoding space to the Zcmp forms. "
             "Undecoded words return the base `Instruction` with "
             "mnemonic `\"unknown\"` and empty category — there is no "
             "illegal-instruction exception at decode time, and some "
             "reserved encodings (e.g. word 0) decode to a class.")
    L.append("- Decode snapshot per class (`classes.json`): mnemonic, "
             "category, ABI tag, opClass, numSrcRegs/numDestRegs, "
             "src/dest register spec strings, mem_size, true Is* "
             "flags. Register indices resolve from the spec strings "
             "against the word (`get_src_reg_idx`/`get_dest_reg_idx`).")
    L.append("- Compute: `inst.compute(operands)` where `inst` is the "
             "class instantiated with the encoding word and "
             "`operands` is the category dataclass below. Compute is "
             "not operands-only: bodies also read encoding fields "
             "from the word (imm, rm/funct3, register indices, "
             "simm5, jtindex, csr imm, vm, rlist/spimm) and "
             "`self.imm`; CSR compute also sets `self.csr_num` / "
             "`self.csr_write_valid` (captured as extra result "
             "fields). Every vector therefore carries its word.")
    L.append("- Faults: result dataclasses carry `fault_detect` / "
             "`fault_type`, but no generated compute body ever sets "
             "them; faults are raised exceptions "
             "(`IllegalInstFault`, `BreakpointFault`, and occasional "
             "Python errors such as `ZeroDivisionError` from vector "
             "FP divide by zero). Outcomes record the exception type "
             "and message. Exception census in this capture: %s."
             % (dict(stats["exceptions"]) or "none"))
    L.append("- LSU compute is address-only: loads/atomics/LR-SC return "
             "`eff_addr` (load data transform happens in the "
             "memory-access phase, not captured); stores return "
             "`eff_addr` + truncated `store_data`. Vector LSU "
             "returns per-element `eff_addrs`/`elem_sizes` (and "
             "`store_data` list for stores).")
    L.append("")
    L.append("## Format")
    L.append("")
    L.append("All scalar integers are hex strings (`\"0x...\"`, "
             "`\"-0x...\"` for negatives) preserving the exact Python "
             "int (results may be signed, e.g. `eff_addr`; most "
             "register results are masked to 64 bits). Vector values "
             "are 128-bit hex strings (element 0 in the low bits). "
             "Lists are arrays of hex strings. Booleans are "
             "`\"0x0\"`/`\"0x1\"`.")
    L.append("")
    L.append("`compute/<CATEGORY>.jsonl`: header object (operand/result "
             "field order, combos), then one array per vector: "
             "`[class, tag, word, combo, [operands...], outcome]`. "
             "`word` is a true encoding of the class (found by "
             "sweeping the decoder, then field-mutating encodings and "
             "keeping mutations that still decode to the same class); "
             "`combo` indexes `[[rv_type, enable_zcd], ...]` = "
             "`%s` (%s). `outcome` is the result-field array or "
             "`{\"exc\": type, \"msg\": str}`."
             % (json.dumps([[r, z] for r, z in COMBOS]),
                ", ".join(COMBO_NAMES)))
    L.append("")
    L.append("Operand realizability: encoding-bound operand fields "
             "(imm, csr_num, fence succ/pred/fm, vm, Zcmp stack "
             "shape) are derived from the word; aliased fields "
             "(`base`=`src_val_0`=`scalar_val`, "
             "`vec_src`=`vec_src_0`, VV `scalar_val`=`src_val_0`) are "
             "equal; fields the Phase-A reader does not fill for a "
             "class (e.g. `vec_src_0` without a VS1 spec, `src_val_1` "
             "for single-source forms) are zero. `mstatus_tsr` is set "
             "consistent with `mstatus` bit 22 (the Phase-A reader "
             "leaves it 0). Zcmp `num_regs`/`stack_op` operands carry "
             "the encoding-derived values (reader fills 0; compute "
             "derives them from the word and ignores the operands).")
    L.append("")
    L.append("`decode_random32.jsonl`: %d seeded random 32-bit words; "
             "`decode_compressed16.jsonl`: exhaustive 16-bit space. "
             "Line: `[word, class@rv64_zcd, class@rv32_zcd, "
             "class@rv64_zcmp_space]`, `\"unknown\"` when undecoded. "
             "Known/unknown counts: random32 %s; compressed16 %s."
             % (stats["decode_words"], stats["decode32_outcomes"],
                stats["decode16_outcomes"]))
    L.append("")
    L.append("`boundary.jsonl`: the %d uncovered classes with up to 4 "
             "true decode words each; compute marked `\"uncovered\"`."
             % boundary_n)
    L.append("")
    L.append("## Coverage")
    L.append("")
    L.append("%d vectors per covered class (%d directed edge + %d "
             "seeded random), %d compute vectors total. Combo use: %s."
             % (stats["vectors_per_class"],
                stats["directed_per_class"],
                stats["vectors_per_class"] - stats["directed_per_class"],
                total_vec, dict(stats["combo_use"])))
    if stats["no_true_encoding"]:
        L.append("Classes with no true encoding found by the decoder "
                 "sweep (word 0 substituted): %s"
                 % ", ".join(stats["no_true_encoding"]))
    else:
        L.append("Every class (covered and boundary) has at least one "
                 "true encoding from the decoder sweep; no class was "
                 "unexercisable.")
    L.append("")
    L.append("| category | classes | vectors | operand dataclass | "
             "operands (width) | results (width) |")
    L.append("|---|---:|---:|---|---|---|")
    for cat in sorted(stats["per_category"]):
        v = stats["per_category"][cat]
        ops = ", ".join("%s (%s)" % (f, field_width(f))
                        for f in py.abi["categories"][cat]["operands"])
        res = ", ".join("%s (%s)" % (f, field_width(f))
                        for f in (stats["result_fields"][cat] or []))
        L.append("| %s | %d | %d | %s | %s | %s |"
                 % (cat, v["classes"], v["vectors"],
                    OPERAND_DATACLASS[cat], ops, res))
    L.append("| **total covered** | **%d** | **%d** | | | |"
             % (covered_n, total_vec))
    L.append("| boundary (VEC_ALU_VV segment/group) | %d | decode only "
             "| VecAluVVOperands | — | — |" % boundary_n)
    L.append("")
    L.append("Directed edges: integer zeros/ones/sign and 32-bit "
             "boundaries, shift amounts, divide-by-zero pairings; FP "
             "+/-0, +/-1, inf, qNaN, sNaN, subnormals, max finite, "
             "narrow values zero-extended (the form compute "
             "expects; one directed NaN-boxed case per class, which "
             "some bodies reject with a Python packing error), "
             "frm 0-4 plus reserved frm=7; "
             "vector sew 8/16/32/64 x lmul 1/2/4/8 and fractional, "
             "vta/vma, vl 0/1/partial/full, masked (vm from word) "
             "with patterned v0, element edge patterns; addresses "
             "and PCs at alignment/wrap boundaries; priv modes "
             "U/S/M with TSR set/clear. Vector LSU vl is capped at "
             "16 to bound list-result size.")
    L.append("")
    L.append("## Files")
    L.append("")
    L.append("Total %d bytes (excluding this manifest)." % total)
    L.append("")
    L.append("| file | bytes | sha256 |")
    L.append("|---|---:|---|")
    for name, size, h in files:
        L.append("| %s | %d | `%s` |" % (name, size, h))
    L.append("")
    with open(os.path.join(out_dir, "MANIFEST.md"), "w") as f:
        f.write("\n".join(L) + "\n")
    return total


# ---------------------------------------------------------------------------
# Replay check
# ---------------------------------------------------------------------------

def check(py, out_dir, sample=0):
    t0 = time.time()
    rng = random.Random(0)
    checked = {"compute": 0, "decode": 0, "boundary": 0}
    bad = []

    compute_dir = os.path.join(out_dir, "compute")
    for fn in sorted(os.listdir(compute_dir)):
        with open(os.path.join(compute_dir, fn)) as f:
            header = json.loads(f.readline())
            lines = [json.loads(x) for x in f if x.strip()]
        cat = header["category"]
        if sample and len(lines) > sample:
            lines = rng.sample(lines, sample)
        for name, tag, word, combo, ops_enc, outcome in lines:
            ops = {}
            for field, enc in zip(header["operands"], ops_enc):
                ops[field] = unhx(enc)
            _fields, got = run_compute(py, cat, name, unhx(word),
                                       combo, ops)
            checked["compute"] += 1
            if got != outcome:
                bad.append((fn, name, word, outcome, got))
                if len(bad) >= 10:
                    break
    for fn in ("decode_random32.jsonl", "decode_compressed16.jsonl"):
        with open(os.path.join(out_dir, fn)) as f:
            f.readline()
            lines = [json.loads(x) for x in f if x.strip()]
        if sample and len(lines) > sample:
            lines = rng.sample(lines, sample)
        for row in lines:
            w = unhx(row[0])
            got = [py.decode_name(w, c) for c in range(len(COMBOS))]
            checked["decode"] += 1
            if got != row[1:]:
                bad.append((fn, row[0], row[1:], got))
                if len(bad) >= 10:
                    break
    with open(os.path.join(out_dir, "boundary.jsonl")) as f:
        f.readline()
        for line in f:
            if not line.strip():
                continue
            name, _mn, _cat, words, _mark = json.loads(line)
            for word, combo in words:
                got = py.decode_name(unhx(word), combo)
                checked["boundary"] += 1
                if got != name:
                    bad.append(("boundary", name, word, got))
    elapsed = time.time() - t0
    print("check: %s in %.1fs, %d mismatches"
          % (checked, elapsed, len(bad)))
    for b in bad:
        print("MISMATCH", b)
    return 1 if bad else 0


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--pyisa-root",
                    default=os.environ.get("PYISA_ROOT"),
                    help="directory containing pyisa/ "
                         "(or set PYISA_ROOT)")
    ap.add_argument("--out", default=None,
                    help="output dir (default: <repo>/tests/isa_vectors)")
    ap.add_argument("--seed", type=int, default=SEED_DEFAULT)
    ap.add_argument("--vectors-per-class", type=int, default=24)
    ap.add_argument("--decode-words", type=int, default=100000)
    ap.add_argument("--check", action="store_true",
                    help="replay stored vectors and verify outcomes")
    ap.add_argument("--check-sample", type=int, default=0,
                    help="with --check, sample N lines per file "
                         "(0 = full replay)")
    args = ap.parse_args()
    if not args.pyisa_root:
        ap.error("--pyisa-root or PYISA_ROOT is required")
    out = args.out
    if out is None:
        repo = os.path.dirname(os.path.dirname(os.path.dirname(
            os.path.abspath(__file__))))
        out = os.path.join(repo, "tests", "isa_vectors")
    py = Pyisa(args.pyisa_root)
    print("classes %d, covered %d, boundary %d, VLEN %d"
          % (len(py.classes), len(py.covered), len(py.boundary),
             py.vlen))
    if args.check:
        return check(py, out, args.check_sample)
    stats = capture(py, out, args.seed, args.vectors_per_class,
                    args.decode_words)
    ident = source_identity(args.pyisa_root)
    total = write_manifest(py, out, stats, ident)
    print("wrote %s (%.1f MB excl. manifest) in %.1fs; exceptions %s"
          % (out, total / 1e6, stats["elapsed_s"],
             dict(stats["exceptions"])))
    return 0


if __name__ == "__main__":
    sys.exit(main())
