#!/usr/bin/env python3
"""Nova Sail P2 pillar-1b verification harness.

Drives the same job protocol (see drive_p2.cpp) through:
  * the original upstream Sail execute (drive_p2.cpp), and
  * the phased compute API + test MMU/trap-entry replay
    (tests/isa_p2_harness.rs),
then compares outcomes step-by-step and final-state-exact.

Gates: directed | csr | seq | pyisa | pillar1a | all
Outputs land in --work (default /tmp/nova-p2-difftest); the summary
report is written to --report when given.

Environment:
  SAIL_SRC, SAIL_BUILD, SAIL_RUNTIME_INCLUDE  upstream artifacts
  NOVA_CONFIG                                 config json path
"""
import argparse
import collections
import json
import os
import random
import subprocess
import sys
import time

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
RAM = 0x80001000
DATA = 0x1122334455667788
MISA = (2 << 62) | sum(1 << b for b in (0, 1, 2, 3, 5, 7, 8, 12, 18, 20, 21))
PRIVS = ["U", "S", "M", "VU", "VS"]


def base_state(priv="M", **over):
    """Full explicit snapshot both sides start from (upstream reset
    state and phased zero state differ, so nothing is left default)."""
    st = {
        "priv": priv, "pc": 0x80000000, "misa": MISA,
        "mstatus": 0xA00000000 | (1 << 13) | (1 << 9),      # FS=1 VS=1
        "hstatus": 0x200000000 | (1 << 9),                  # VSXL=2 HU=1
        "vsstatus": 0x200000000 | (1 << 13) | (1 << 9),
        "menvcfg": 0xD1, "senvcfg": 0xD1, "henvcfg": 0xD1,  # FIOM+CBCFE+CBZE+CBIE=1
        "mseccfg": 0, "mie": 0, "mip": 0, "hvip": 0,
        "medeleg": 0, "mideleg": 0, "hedeleg": 0, "hideleg": 0,
        "hgeie": 0, "vsie": 0, "vsip": 0,
        "mcounteren": 0xFFFFFFFF, "scounteren": 0xFFFFFFFF,
        "hcounteren": 0xFFFFFFFF, "mcountinhibit": 0,
        "satp": 0, "vsatp": 0, "hgatp": 0,
        "fcsr": 0, "vcsr": 0, "vstart": 0, "vl": 0,
        "vtype": 1 << 63,
        "mcycle": 0x1111, "minstret": 0x2222, "minstret_increment": 0,
        "mscratch": 0xAAAA0001, "sscratch": 0xAAAA0002,
        "vsscratch": 0xAAAA0003,
        "mepc": 0x80000100, "sepc": 0x80000200, "vsepc": 0x80000300,
        "mcause": 0, "scause": 0, "vscause": 0,
        "mtval": 0, "stval": 0, "vstval": 0, "mtval2": 0, "htval": 0,
        "mtinst": 0, "htinst": 0,
        "mtvec": 0x80002000, "stvec": 0x80003000, "vstvec": 0x80004000,
        "mvendorid": 0, "marchid": 0, "mimpid": 0, "mhartid": 0,
        "mconfigptr": 0, "htimedelta": 0, "stimecmp": 0, "vstimecmp": 0,
        "mstateen0": (1 << 64) - 1, "mstateen1": (1 << 64) - 1,
        "mstateen2": (1 << 64) - 1, "mstateen3": (1 << 64) - 1,
        "hstateen0": (1 << 64) - 1, "hstateen1": (1 << 64) - 1,
        "hstateen2": (1 << 64) - 1, "hstateen3": (1 << 64) - 1,
        "sstateen0": 0xFFFFFFFF, "sstateen1": 0xFFFFFFFF,
        "sstateen2": 0xFFFFFFFF, "sstateen3": 0xFFFFFFFF,
        "miselect": 0, "siselect": 0, "vsiselect": 0,
        "mcyclecfg": 0, "minstretcfg": 0,
        "tselect": 0, "tcontrol": 0, "mcontext": 0, "scontext": 0,
        "ssp": 0, "elp": 0, "platform_pending": 0, "guest_external": 0,
        "seed_entropy": 0x1234, "vmid": 0, "mtime": 0x4444,
        "mtimecmp": 0, "cur_inst": 0,
        "pmpcfg0": 0x1F, "pmpaddr0": (1 << 54) - 1,  # NAPOT RWX all
    }
    for i in range(1, 64):
        st[f"pmpcfg{i}"] = 0
        st[f"pmpaddr{i}"] = 0
    for i in range(32):
        st[f"mhpmcounter{i}"] = 0x3000 + i
        st[f"mhpmevent{i}"] = 0
    st.update(over)
    return st


def base_regs(over=None):
    x = {i: 0x5A5A0000 + i for i in range(32)}
    x[2] = RAM
    for i in range(8, 16):
        x[i] = RAM
    x[5] = RAM
    x[7] = DATA
    x.update(over or {})
    f = {i: 0x3FF0000000000000 + i for i in range(32)}
    f[7] = DATA
    return x, f


def seed_mem(extra=None):
    mem = {RAM: bytes((0x11 * (i + 1)) & 0xFF for i in range(128))}
    if extra:
        mem.update(extra)
    return mem


class Job:
    __slots__ = ("id", "state", "x", "f", "mem", "insts", "label")

    def __init__(self, jid, state, x, f, mem, insts, label=""):
        self.id, self.state, self.x, self.f = jid, state, x, f
        self.mem, self.insts, self.label = mem, insts, label

    def render(self):
        out = [f"job {self.id}"]
        st = " ".join(
            f"{k}={v}" if k == "priv" else f"{k}=0x{v:x}"
            for k, v in self.state.items())
        out.append("state " + st)
        out.append("x " + " ".join(f"{i}=0x{v:x}" for i, v in self.x.items()))
        out.append("f " + " ".join(f"{i}=0x{v:x}" for i, v in self.f.items()))
        for addr, data in sorted(self.mem.items()):
            out.append(f"mem 0x{addr:x}:{data.hex()}")
        for word, length in self.insts:
            out.append(f"inst 0x{word:x} {length}")
        out.append("end")
        return "\n".join(out) + "\n"


def run_both(jobs, work, name, upstream_bin, config):
    """Run jobs through upstream + phased; return (up, ph) dicts by id."""
    os.makedirs(work, exist_ok=True)
    jobs_path = os.path.join(work, f"{name}.jobs")
    with open(jobs_path, "w") as fh:
        for j in jobs:
            fh.write(j.render())
    up_path = os.path.join(work, f"{name}.upstream.jsonl")
    ph_path = os.path.join(work, f"{name}.phased.jsonl")
    t0 = time.time()
    with open(jobs_path) as fin, open(up_path, "w") as fout:
        subprocess.run([upstream_bin, config], stdin=fin, stdout=fout,
                       check=True)
    t_up = time.time() - t0
    env = dict(os.environ, NOVA_P2_JOBS=jobs_path, NOVA_P2_OUT=ph_path)
    t0 = time.time()
    subprocess.run(["cargo", "test", "-q", "--test", "isa_p2_harness"],
                   cwd=REPO, env=env, check=True,
                   stdout=subprocess.DEVNULL)
    t_ph = time.time() - t0
    def load(p):
        return {json.loads(l)["id"]: json.loads(l)
                for l in open(p) if l.strip()}
    print(f"[{name}] {len(jobs)} jobs upstream {t_up:.1f}s "
          f"phased {t_ph:.1f}s", file=sys.stderr)
    return load(up_path), load(ph_path)


# ---------- comparison ----------

def norm_writes(accs):
    """Byte-effect map of mem write callbacks."""
    m = {}
    for _priv, _kind, paddr, _w, hexv in accs:
        base = int(paddr, 16)
        for i in range(len(hexv) // 2):
            m[base + i] = hexv[2 * i:2 * i + 2]
    return m


def compare_job(up, ph):
    """Return (classification, [diff strings]).

    classification: agree | classified:<name> | genuine
    """
    diffs = []
    notes = []
    if len(up["steps"]) != len(ph["steps"]):
        return "genuine", [f"step count {len(up['steps'])} vs "
                           f"{len(ph['steps'])}"]
    for i, (a, b) in enumerate(zip(up["steps"], ph["steps"])):
        eff = b.get("effect", "")
        if b["kind"] == "non_admitted":
            if a["kind"] == "illegal":
                notes.append("non_admitted_illegal")
                continue
            diffs.append(f"step{i} phased non_admitted, upstream "
                         f"{a['kind']} ({eff})")
            continue
        if eff.startswith("uncovered") and a["kind"] == "illegal":
            notes.append("uncovered_illegal")
            continue
        for k in ("kind", "cause", "tval", "tval2", "excinst", "gva",
                  "next_pc", "priv", "xwrites", "fwrites"):
            if a[k] != b[k]:
                diffs.append(f"step{i} {k}: upstream {a[k]} vs "
                             f"phased {b[k]} ({eff})")
        # Memory write byte effects exact.
        if norm_writes(a["mem_writes"]) != norm_writes(b["mem_writes"]):
            diffs.append(f"step{i} mem_write bytes: upstream "
                         f"{norm_writes(a['mem_writes'])} vs phased "
                         f"{norm_writes(b['mem_writes'])} ({eff})")
        # Memory reads: data reads exact; PTE reads as a set.
        def reads(accs, pte):
            return sorted(tuple(x) for x in accs
                          if (":pte" in x[1]) == pte)
        if reads(a["mem_reads"], False) != reads(b["mem_reads"], False):
            # Prefetch/CBO callback presence is a classified boundary.
            if "Prefetch" in eff or "Cbo" in eff or "cbo" in eff:
                notes.append("prefetch_cbo_callbacks")
            else:
                diffs.append(f"step{i} mem_reads: upstream "
                             f"{a['mem_reads']} vs phased "
                             f"{b['mem_reads']} ({eff})")
        if reads(a["mem_reads"], True) != reads(b["mem_reads"], True):
            notes.append("pte_read_callbacks")
        if b.get("fs_dirty"):
            notes.append("fs_dirty_commit_obligation")
        if a["csr_writes"] != b["csr_writes"]:
            notes.append("csr_write_callbacks")
        if a["csr_reads"] != b["csr_reads"]:
            notes.append("csr_read_callbacks")
    # Final state exact (both dumps carry the same field set).
    fa, fb = up["final"], ph["final"]
    if fa["priv"] != fb["priv"] or fa["pc"] != fb["pc"]:
        diffs.append(f"final priv/pc {fa['priv']}/{fa['pc']} vs "
                     f"{fb['priv']}/{fb['pc']}")
    for k in sorted(set(fa["state"]) | set(fb["state"])):
        if fa["state"].get(k) != fb["state"].get(k):
            diffs.append(f"final state {k}: upstream "
                         f"{fa['state'].get(k)} vs phased "
                         f"{fb['state'].get(k)}")
    if fa["x"] != fb["x"]:
        diffs.append(f"final x: upstream {fa['x']} vs phased {fb['x']}")
    if fa["f"] != fb["f"]:
        diffs.append(f"final f: upstream {fa['f']} vs phased {fb['f']}")
    if diffs:
        return "genuine", diffs
    if notes:
        return "classified:" + ",".join(sorted(set(notes))), []
    return "agree", []


def compare_all(jobs, up, ph, show=25):
    counts = collections.Counter()
    genuine = []
    labels = {j.id: j.label for j in jobs}
    for jid in up:
        cls, diffs = compare_job(up[jid], ph[jid])
        counts[cls.split(":")[0]] += 1
        if cls.startswith("classified"):
            for n in cls.split(":", 1)[1].split(","):
                counts[f"note:{n}"] += 1
        if cls == "genuine":
            genuine.append((jid, labels.get(jid, ""), diffs))
    for jid, label, diffs in genuine[:show]:
        print(f"GENUINE {jid} {label}")
        for d in diffs[:6]:
            print(f"    {d}")
    if len(genuine) > show:
        print(f"... and {len(genuine) - show} more genuine")
    return counts, genuine

# ---------- encoders / class templates ----------

def enc_i(imm, rs1, f3, rd, op):
    return ((imm & 0xFFF) << 20) | (rs1 << 15) | (f3 << 12) | (rd << 7) | op

def enc_s(imm, rs2, rs1, f3, op=0x23):
    return (((imm >> 5) & 0x7F) << 25) | (rs2 << 20) | (rs1 << 15) \
        | (f3 << 12) | ((imm & 0x1F) << 7) | op

def enc_amo(f5, aq, rl, rs2, rs1, f3, rd):
    return (f5 << 27) | (aq << 26) | (rl << 25) | (rs2 << 20) \
        | (rs1 << 15) | (f3 << 12) | (rd << 7) | 0x2F

def enc_csr(csr, rs1, f3, rd):
    return (csr << 20) | (rs1 << 15) | (f3 << 12) | (rd << 7) | 0x73

P2_CATS = ["LSU_INT_LOAD", "LSU_INT_STORE", "LSU_FLOAT_LOAD",
           "LSU_FLOAT_STORE", "LSU_ATOMIC", "LSU_LR_SC", "CSR",
           "SYSTEM_FENCE", "SYSTEM_FENCE_I", "SYSTEM_PRIV"]


def class_templates():
    """One combo-0 encoding per P2 class from the pyisa vectors."""
    out = {}
    for cat in P2_CATS:
        path = os.path.join(REPO, "tests/isa_vectors/compute",
                            f"{cat}.jsonl")
        for line in open(path):
            row = json.loads(line)
            if isinstance(row, dict):
                continue
            cls, _tag, enc, combo = row[0], row[1], row[2], row[3]
            if combo == 0 and cls not in out:
                word = int(enc, 16)
                length = 2 if word & 0x3 != 0x3 else 4
                out[cls] = (cat, word, length)
    return out


def retarget(word, length, rs1=None, rs2=None, rd=None, imm=None,
             aq=None, rl=None):
    """Rewrite register/imm/aq-rl fields of a 32-bit template."""
    if length == 2:
        return word
    if rs1 is not None:
        word = (word & ~(0x1F << 15)) | (rs1 << 15)
    if rs2 is not None:
        word = (word & ~(0x1F << 20)) | (rs2 << 20)
    if rd is not None:
        word = (word & ~(0x1F << 7)) | (rd << 7)
    if aq is not None:
        word = (word & ~(1 << 26)) | (aq << 26)
    if rl is not None:
        word = (word & ~(1 << 25)) | (rl << 25)
    if imm is not None:
        op = word & 0x7F
        if op in (0x23, 0x27):  # S-type
            word = (word & ~((0x7F << 25) | (0x1F << 7))) \
                | (((imm >> 5) & 0x7F) << 25) | ((imm & 0x1F) << 7)
        else:  # I-type
            word = (word & ~(0xFFF << 20)) | ((imm & 0xFFF) << 20)
    return word


MEM_CATS = {"LSU_INT_LOAD", "LSU_INT_STORE", "LSU_FLOAT_LOAD",
            "LSU_FLOAT_STORE", "LSU_ATOMIC", "LSU_LR_SC"}

# Valid compressed encodings (rs1'=x8 / sp=x2 base, rd'/rs2' = x9,
# small nonzero offset). Pyisa templates for sp forms carry rd=0
# (illegal), so directed coverage needs these.
COMPRESSED = {
    "C_lw": 0x4488, "C_ld": 0x6488, "C_lwsp": 0x4332,
    "C_ldsp": 0x6332, "C_lbu": 0x8024, "C_lhu": 0x8444,
    "C_lh": 0x8464, "C_sw": 0xC488, "C_sd": 0xE488,
    "C_swsp": 0xC41C, "C_sdsp": 0xE41C, "C_sb": 0x8824,
    "C_sh": 0x8C44, "C_fld": 0x2488, "C_fldsp": 0x2332,
    "C_fsd": 0xA488, "C_fsdsp": 0xA41C, "C_ebreak": 0x9002,
    "C_flw": 0x4488, "C_flwsp": 0x4332, "C_fsw": 0xC488,
    "C_fswsp": 0xC41C,
}


def retarget_class(cls, cat, word, length, imm=16):
    """Rewrite a class template to rs1=x5 rs2=x7 rd=x6 without
    corrupting funct fields that share register positions."""
    if length == 2:
        return COMPRESSED.get(cls, word), 2
    if cls.startswith("Prefetch") or cls.startswith("Cbo"):
        return retarget(word, 4, rs1=5), 4
    if cls.startswith("Hlv"):
        return retarget(word, 4, rs1=5, rd=6), 4
    if cls.startswith("Hsv"):
        return retarget(word, 4, rs1=5, rs2=7), 4
    if cat in ("LSU_ATOMIC", "LSU_LR_SC"):
        return retarget(word, 4, rs1=5, rs2=7, rd=6), 4
    if cat == "CSR":
        return enc_csr(0x340, 7, (word >> 12) & 7, 6), 4
    if cat.startswith("SYSTEM"):
        if cls in ("Sfence_vma", "Sinval_vvma", "Hfence_vvma",
                   "Hfence_gvma", "Hinval_vvma", "Hinval_gvma"):
            return retarget(word, 4, rs1=5, rs2=7, rd=0), 4
        return word, 4
    return retarget(word, 4, rs1=5, rs2=7, rd=6, imm=imm), 4
FP_CATS = {"LSU_FLOAT_LOAD", "LSU_FLOAT_STORE"}


def mk_job(jid, label, insts, priv="M", state_over=None, x_over=None,
           mem_extra=None):
    x, f = base_regs(x_over)
    return Job(jid, base_state(priv, **(state_over or {})), x, f,
               seed_mem(mem_extra), insts, label)


def directed_jobs():
    jobs = []
    n = [0]

    def add(label, insts, **kw):
        n[0] += 1
        jobs.append(mk_job(f"d{n[0]}", label, insts, **kw))

    templates = class_templates()
    # A. class x priv, Bare, EA in RAM. 32-bit templates retargeted
    # to rs1=x5(EA) rs2=x7(data) rd=x6 imm=16 where the format has
    # an immediate; AMO/LR/SC/CBO/HLV/HSV keep imm=0.
    for cls, (cat, word, length) in sorted(templates.items()):
        w, length = retarget_class(cls, cat, word, length)
        for priv in PRIVS:
            add(f"{cls} priv={priv}", [(w, length)], priv=priv)

    # B. gate variants.
    def cls_word(cls, imm=16):
        cat, word, length = templates[cls]
        return retarget_class(cls, cat, word, length, imm=imm)

    fs0 = {"mstatus": 0xA00000000 | (1 << 9)}
    fs_dirty = {"mstatus": 0xA00000000 | (3 << 13) | (1 << 9) | (1 << 63)}
    vsfs0 = {"vsstatus": 0x200000000 | (1 << 9)}
    for cls, (cat, _w, _l) in sorted(templates.items()):
        if cat in FP_CATS or cls.startswith("C_f"):
            w, length = cls_word(cls)
            for priv in PRIVS:
                add(f"{cls} FS=0 priv={priv}", [(w, length)], priv=priv,
                    state_over=fs0)
                add(f"{cls} FS=dirty priv={priv}", [(w, length)],
                    priv=priv, state_over=fs_dirty)
            for priv in ("VU", "VS"):
                add(f"{cls} vsFS=0 priv={priv}", [(w, length)],
                    priv=priv, state_over=vsfs0)
    # TVM / VTVM / TSR / VTSR / TW / VTW / HU
    sfence, _ = cls_word("Sfence_vma")
    sinval, _ = cls_word("Sinval_vvma")
    sret, _ = cls_word("Sret")
    wfi, _ = cls_word("Wfi")
    satp_rd = enc_csr(0x180, 0, 2, 6)
    tvm = {"mstatus": 0xA00000000 | (1 << 13) | (1 << 9) | (1 << 20)}
    tsr = {"mstatus": 0xA00000000 | (1 << 13) | (1 << 9) | (1 << 22)}
    tw = {"mstatus": 0xA00000000 | (1 << 13) | (1 << 9) | (1 << 21)}
    vtvm = {"hstatus": 0x200000000 | (1 << 9) | (1 << 20)}
    vtsr = {"hstatus": 0x200000000 | (1 << 9) | (1 << 22)}
    vtw = {"hstatus": 0x200000000 | (1 << 9) | (1 << 21)}
    for priv in ("S", "VS", "M"):
        add(f"sfence TVM priv={priv}", [(sfence, 4)], priv=priv,
            state_over=tvm)
        add(f"sinval TVM priv={priv}", [(sinval, 4)], priv=priv,
            state_over=tvm)
        add(f"satp-read TVM priv={priv}", [(satp_rd, 4)], priv=priv,
            state_over=tvm)
    for priv in ("VS", "VU"):
        add(f"sfence VTVM priv={priv}", [(sfence, 4)], priv=priv,
            state_over=vtvm)
        add(f"satp-read VTVM priv={priv}", [(satp_rd, 4)], priv=priv,
            state_over=vtvm)
        add(f"sret VTSR priv={priv}", [(sret, 4)], priv=priv,
            state_over=vtsr)
        add(f"wfi VTW priv={priv}", [(wfi, 4)], priv=priv,
            state_over=vtw)
    for priv in ("S", "VS", "M", "U"):
        add(f"sret TSR priv={priv}", [(sret, 4)], priv=priv,
            state_over=tsr)
        add(f"wfi TW priv={priv}", [(wfi, 4)], priv=priv,
            state_over=tw)
    hu0 = {"hstatus": 0x200000000}
    for cls in ("Hlv_d", "Hlvx_wu", "Hsv_d"):
        w, length = cls_word(cls)
        for priv in ("U", "S", "M", "VU", "VS"):
            add(f"{cls} HU=0 priv={priv}", [(w, length)], priv=priv,
                state_over=hu0)
    # envcfg CBO gates: CBIE in {0,1,2,3}, CBCFE/CBZE off.
    for cls in ("Cbo_clean", "Cbo_flush", "Cbo_inval", "Cbo_zero"):
        w, length = cls_word(cls)
        for cbie in (0, 3):  # CBIE=2 reserved/unreachable: Sail internal_error on injection
            env = 0xC1 | (cbie << 4)
            over = {"menvcfg": env, "senvcfg": env, "henvcfg": env}
            for priv in ("U", "S", "M", "VS", "VU"):
                add(f"{cls} CBIE={cbie} priv={priv}", [(w, length)],
                    priv=priv, state_over=over)
        for name, env in (("CBCFE=0", 0x91), ("CBZE=0", 0x51),
                          ("all0", 0)):
            over = {"menvcfg": env, "senvcfg": env, "henvcfg": env}
            for priv in ("U", "S", "M", "VS"):
                add(f"{cls} {name} priv={priv}", [(w, length)],
                    priv=priv, state_over=over)
        # menvcfg permissive, senvcfg/henvcfg restrictive
        over = {"menvcfg": 0xD1, "senvcfg": 0, "henvcfg": 0}
        for priv in ("U", "S", "VS", "VU"):
            add(f"{cls} menv-only priv={priv}", [(w, length)],
                priv=priv, state_over=over)
    # Fence fm/pred/succ + tso + FIOM.
    for fm, pred, succ in ((0, 0xF, 0xF), (0, 0, 0), (8, 3, 3),
                           (1, 0xF, 0xF), (0, 1, 2)):
        w = enc_i((fm << 8) | (pred << 4) | succ, 0, 0, 0, 0x0F)
        for priv in PRIVS:
            add(f"fence fm={fm} pred={pred} succ={succ} priv={priv}",
                [(w, 4)], priv=priv)
            add(f"fence FIOM=0 priv={priv}", [(w, 4)], priv=priv,
                state_over={"menvcfg": 0xD0, "senvcfg": 0xD0,
                            "henvcfg": 0xD0})
    # MPRV / MPV / SPVP effective-privilege.
    for cls in ("Ld", "Sd", "Amoadd_d", "Lr_d", "Cbo_zero", "Hlv_d",
                "Fld", "Prefetch_r"):
        w, length = cls_word(cls)
        for mpp, mpv in ((0, 0), (1, 0), (0, 1), (1, 1)):
            ms = 0xA00000000 | (1 << 13) | (1 << 9) | (1 << 17) \
                | (mpp << 11) | (mpv << 39)
            add(f"{cls} MPRV mpp={mpp} mpv={mpv}", [(w, length)],
                priv="M", state_over={"mstatus": ms})
    hlv, _ = cls_word("Hlv_d")
    add("hlv SPVP=1 priv=S", [(hlv, 4)], priv="S",
        state_over={"hstatus": 0x200000000 | (1 << 9) | (1 << 8)})
    # Delegation: medeleg/hedeleg route traps to S/VS.
    ecall, _ = cls_word("Ecall")
    ld, _ = cls_word("Ld")
    for priv in ("U", "S", "VU", "VS"):
        add(f"ecall medeleg priv={priv}", [(ecall, 4)], priv=priv,
            state_over={"medeleg": 0xFFFF})
        add(f"ecall medeleg+hedeleg priv={priv}", [(ecall, 4)],
            priv=priv, state_over={"medeleg": 0xFFFF,
                                   "hedeleg": 0xFFFF})
        add(f"ld-access-fault medeleg priv={priv}", [(ld, 4)],
            priv=priv, state_over={"medeleg": 0xFFFF},
            x_over={5: 0x40000000})
        add(f"ld-access-fault medeleg+hedeleg priv={priv}", [(ld, 4)],
            priv=priv, state_over={"medeleg": 0xFFFF,
                                   "hedeleg": 0xFFFF},
            x_over={5: 0x40000000})

    # C. misalign offsets + page/region crossing (Bare).
    for cls, (cat, _w, _l) in sorted(templates.items()):
        if cat not in MEM_CATS:
            continue
        w, length = cls_word(cls, imm=0)
        for off in (1, 2, 3, 4, 7):
            for priv in ("M", "S"):
                add(f"{cls} misalign+{off} priv={priv}", [(w, length)],
                    priv=priv, x_over={5: RAM + off, 2: RAM + off,
                                       8: RAM + off, 9: RAM + off,
                                       10: RAM + off})
        add(f"{cls} cross-page", [(w, length)], priv="M",
            x_over={5: RAM + 0xFFC, 2: RAM + 0xFFC, 8: RAM + 0xFFC})
        add(f"{cls} io-region", [(w, length)], priv="M",
            x_over={5: 0x2000000, 2: 0x2000000, 8: 0x2000000})
        add(f"{cls} no-region", [(w, length)], priv="M",
            x_over={5: 0x40000000, 2: 0x40000000, 8: 0x40000000})

    # D. aq/rl combinations.
    for cls, (cat, word, length) in sorted(templates.items()):
        if cat not in ("LSU_ATOMIC", "LSU_LR_SC"):
            continue
        for aq in (0, 1):
            for rl in (0, 1):
                w = retarget(word, length, rs1=5, rs2=7, rd=6,
                             aq=aq, rl=rl)
                add(f"{cls} aq={aq} rl={rl}", [(w, length)], priv="M")
                add(f"{cls} aq={aq} rl={rl} priv=VS", [(w, length)],
                    priv="VS")

    # E. aliasing (32-bit forms).
    for cls in ("Ld", "Sd", "Amoadd_d", "Lr_d", "Sc_d", "Fld", "Fsd",
                "Hlv_d", "Cbo_zero"):
        cat, word, length = templates[cls]
        base = cls_word(cls)[0]
        variants = {
            "rd=rs1": retarget(base, 4, rd=5),
            "rd=rs2": retarget(base, 4, rd=7),
            "rs1=rs2": retarget(base, 4, rs2=5),
            "rd=x0": retarget(base, 4, rd=0),
        }
        for name, w in variants.items():
            add(f"{cls} alias {name}", [(w, 4)], priv="M")
    ld_imm = enc_i(16, 0, 3, 6, 0x03)
    add("ld rs1=x0 imm=16", [(ld_imm, 4)], priv="M")
    csr_alias = enc_csr(0x340, 6, 1, 6)
    add("csrrw rd=rs1", [(csr_alias, 4)], priv="M",
        x_over={6: 0x7777})

    # G. config-off encodings: amo.b/h, amocas.w/d/q illegal in both.
    for name, w in (
            ("amoadd.b", enc_amo(0, 0, 0, 7, 5, 0, 6)),
            ("amoadd.h", enc_amo(0, 0, 0, 7, 5, 1, 6)),
            ("amoswap.b", enc_amo(1, 0, 0, 7, 5, 0, 6)),
            ("amocas.w", enc_amo(5, 0, 0, 7, 5, 2, 6)),
            ("amocas.d", enc_amo(5, 0, 0, 7, 5, 3, 6)),
            ("amocas.q", enc_amo(5, 0, 0, 8, 5, 4, 6)),
            ("lr.b", enc_amo(2, 0, 0, 0, 5, 0, 6)),
            ("sc.h", enc_amo(3, 0, 0, 7, 5, 1, 6))):
        for priv in ("M", "S", "VS"):
            add(f"{name} config-off priv={priv}", [(w, 4)], priv=priv)
    return jobs

# ---------- Sv39 / G-stage directed ----------

def pte(ppn, r=1, w=1, x=1, u=0, g=0, a=1, d=1, v=1, pbmt=0, n=0):
    return (ppn << 10) | (d << 7) | (a << 6) | (g << 5) | (u << 4) \
        | (x << 3) | (w << 2) | (r << 1) | v | (pbmt << 61) | (n << 63)


def pt_mem(root, va, pa, leaf_pte, levels=3):
    """Page-table pages for va->pa with given leaf PTE; returns
    (mem dict, satp value). Intermediate tables at root+0x1000*i."""
    mem = {}
    ppn = root >> 12
    for level in range(levels - 1, 0, -1):
        idx = (va >> (12 + 9 * level)) & 0x1FF
        table = root + 0x1000 * (levels - 1 - level)
        nxt = table + 0x1000
        entry = pte(nxt >> 12, r=0, w=0, x=0, a=0, d=0)
        page = bytearray(4096)
        page[idx * 8:idx * 8 + 8] = entry.to_bytes(8, "little")
        mem[table] = bytes(page)
        ppn = nxt >> 12
    idx = (va >> 12) & 0x1FF
    table = root + 0x1000 * (levels - 1)
    page = bytearray(4096)
    page[idx * 8:idx * 8 + 8] = leaf_pte.to_bytes(8, "little")
    mem[table] = bytes(page)
    mode = {3: 8, 4: 9, 5: 10}[levels]
    return mem, (mode << 60) | (root >> 12)


def sv39_jobs():
    jobs = []
    n = [0]

    def add(label, insts, **kw):
        n[0] += 1
        jobs.append(mk_job(f"v{n[0]}", label, insts, **kw))

    templates = class_templates()
    VA = 0x40001000
    PA = RAM
    root = 0x80010000

    def word_of(cls, imm=0):
        cat, word, length = templates[cls]
        return retarget_class(cls, cat, word, length, imm=imm)

    cases = [
        ("valid-rwx-s", pte(PA >> 12), "S", {}),
        ("valid-rwx-u", pte(PA >> 12, u=1), "U", {}),
        ("invalid", pte(PA >> 12, v=0), "S", {}),
        ("no-r", pte(PA >> 12, r=0, w=1, x=1), "S", {}),
        ("no-w", pte(PA >> 12, r=1, w=0, x=1), "S", {}),
        ("no-x", pte(PA >> 12, r=1, w=1, x=0), "S", {}),
        ("u-page-in-s", pte(PA >> 12, u=1), "S", {}),
        ("u-page-in-s-sum", pte(PA >> 12, u=1), "S",
         {"mstatus": 0xA00000000 | (1 << 13) | (1 << 9) | (1 << 18)}),
        ("s-page-in-u", pte(PA >> 12, u=0), "U", {}),
        ("mxr", pte(PA >> 12, r=0, w=0, x=1), "S",
         {"mstatus": 0xA00000000 | (1 << 13) | (1 << 9) | (1 << 19)}),
        ("a0", pte(PA >> 12, a=0), "S", {}),
        ("a0-adue", pte(PA >> 12, a=0), "S",
         {"menvcfg": 0xD1 | (1 << 61)}),
        ("d0", pte(PA >> 12, d=0), "S", {}),
        ("d0-adue", pte(PA >> 12, d=0), "S",
         {"menvcfg": 0xD1 | (1 << 61)}),
        ("reserved-rw", pte(PA >> 12, r=0, w=1, x=0), "S", {}),
        ("pbmt-io", pte(PA >> 12, pbmt=1), "S",
         {"menvcfg": 0xD1 | (1 << 62)}),
        ("pbmt-reserved", pte(PA >> 12, pbmt=3), "S",
         {"menvcfg": 0xD1 | (1 << 62)}),
        ("pa-io", pte(0x2000000 >> 12), "S", {}),
        ("pa-no-region", pte(0x40000000 >> 12), "S", {}),
        ("pa-dtb", pte(0x1000 >> 12), "S", {}),
    ]
    for cls in ("Ld", "Sd", "Amoadd_d", "Lr_d", "Sc_d", "Fld",
                "Cbo_clean", "Cbo_inval", "Cbo_zero", "Prefetch_r",
                "Prefetch_w"):
        w, length = word_of(cls)
        for name, leaf, priv, over in cases:
            mem, satp = pt_mem(root, VA, PA, leaf)
            state = {"satp": satp}
            state.update(over)
            add(f"sv39 {cls} {name} priv={priv}", [(w, length)],
                priv=priv, state_over=state, x_over={5: VA},
                mem_extra=mem)
    # HLVX needs X; HLV/HSV force-virt through vsatp+hgatp.
    for cls in ("Hlv_d", "Hlvx_wu", "Hsv_d"):
        w, length = word_of(cls)
        for name, leaf, over in (
                ("valid", pte(PA >> 12, u=1), {}),
                ("no-x", pte(PA >> 12, u=1, x=0), {}),
                ("no-r", pte(PA >> 12, u=1, r=0), {}),
                ("invalid", pte(PA >> 12, u=1, v=0), {}),
                ("s-page", pte(PA >> 12, u=0), {})):
            mem, vsatp = pt_mem(root, VA, PA, leaf)
            state = {"vsatp": vsatp, "hgatp": 0}
            state.update(over)
            for priv in ("S", "M", "VS"):
                add(f"hlv {cls} {name} priv={priv}", [(w, length)],
                    priv=priv, state_over=state, x_over={5: VA},
                    mem_extra=mem)
    # Guest: VS-stage VA->GPA 0x80001000, G-stage GPA->PA.
    GPA = 0x80001000
    for cls in ("Ld", "Sd", "Amoadd_d", "Hlv_d", "Hsv_d"):
        w, length = word_of(cls)
        for name, vs_leaf, g_leaf in (
                ("both-valid", pte(GPA >> 12, u=1), pte(PA >> 12, u=1)),
                ("g-invalid", pte(GPA >> 12, u=1),
                 pte(PA >> 12, u=1, v=0)),
                ("g-no-w", pte(GPA >> 12, u=1),
                 pte(PA >> 12, u=1, w=0)),
                ("g-no-r", pte(GPA >> 12, u=1),
                 pte(PA >> 12, u=1, r=0)),
                ("g-s-page", pte(GPA >> 12, u=1), pte(PA >> 12, u=0)),
                ("vs-invalid", pte(GPA >> 12, u=1, v=0),
                 pte(PA >> 12, u=1)),
                ("g-a0", pte(GPA >> 12, u=1), pte(PA >> 12, u=1, a=0)),
                ("g-a0-adue", pte(GPA >> 12, u=1),
                 pte(PA >> 12, u=1, a=0))):
            mem1, vsatp = pt_mem(root, VA, GPA, vs_leaf)
            # G-stage root at 0x80020000; GPA index path differs.
            mem2, hgatp = pt_mem(0x80020000, GPA, PA, g_leaf)
            mem = dict(mem1)
            mem.update(mem2)
            over = {}
            if name == "g-a0-adue":
                over = {"menvcfg": 0xD1 | (1 << 61)}
            state = {"vsatp": vsatp, "hgatp": hgatp}
            state.update(over)
            priv = "S" if cls.startswith(("Hlv", "Hsv")) else "VS"
            add(f"guest {cls} {name} priv={priv}", [(w, length)],
                priv=priv, state_over=state, x_over={5: VA},
                mem_extra=mem)
    # Superpage (2MiB leaf at level 1) + misaligned superpage PPN.
    for name, leaf in (("superpage", pte((PA & ~0x1FFFFF) >> 12)),
                       ("superpage-misaligned-ppn",
                        pte((PA >> 12) | 0x10))):
        mem = {}
        va = 0x40201000
        root_page = bytearray(4096)
        root_page[1 * 8:1 * 8 + 8] = pte(0x80011, r=0, w=0, x=0,
                                          a=0, d=0).to_bytes(8, "little")
        l1 = bytearray(4096)
        idx = (va >> 21) & 0x1FF
        l1[idx * 8:idx * 8 + 8] = leaf.to_bytes(8, "little")
        mem[root] = bytes(root_page)
        mem[0x80011000] = bytes(l1)
        w, length = word_of("Ld")
        add(f"sv39 {name}", [(w, length)], priv="S",
            state_over={"satp": (8 << 60) | (root >> 12)},
            x_over={5: va}, mem_extra=mem)
    # Noncanonical VA + PMP deny + PMP locked M.
    w, length = word_of("Ld")
    mem, satp = pt_mem(root, VA, PA, pte(PA >> 12))
    add("sv39 noncanonical-va", [(w, length)], priv="S",
        state_over={"satp": satp}, x_over={5: 0x0000800000001000},
        mem_extra=mem)
    add("pmp-deny-s", [(w, length)], priv="S",
        state_over={"pmpcfg0": 0x18, "pmpaddr0": (1 << 54) - 1})
    add("pmp-deny-m-unlocked", [(w, length)], priv="M",
        state_over={"pmpcfg0": 0x18, "pmpaddr0": (1 << 54) - 1})
    add("pmp-deny-m-locked", [(w, length)], priv="M",
        state_over={"pmpcfg0": 0x98, "pmpaddr0": (1 << 54) - 1})
    add("pmp-tor-deny", [(w, length)], priv="S",
        state_over={"pmpcfg0": 0x0F, "pmpaddr0": 0x80001000 >> 2,
                    "pmpcfg1": 0x08,
                    "pmpaddr1": 0x80002000 >> 2})
    # Sv48 valid + invalid.
    mem, satp = pt_mem(root, VA, PA, pte(PA >> 12), levels=4)
    add("sv48 valid", [(w, length)], priv="S",
        state_over={"satp": satp}, x_over={5: VA}, mem_extra=mem)
    mem, satp = pt_mem(root, VA, PA, pte(PA >> 12, v=0), levels=4)
    add("sv48 invalid", [(w, length)], priv="S",
        state_over={"satp": satp}, x_over={5: VA}, mem_extra=mem)
    return jobs


# ---------- sequences ----------

def seq_jobs():
    jobs = []
    n = [0]
    templates = class_templates()

    def W(cls, imm=0, rs1=5, rs2=7, rd=6, aq=0, rl=0):
        cat, word, length = templates[cls]
        if length == 2:
            return COMPRESSED.get(cls, word), 2
        if cls.startswith(("Prefetch", "Cbo")):
            return retarget(word, 4, rs1=rs1), 4
        if cls.startswith("Hlv"):
            return retarget(word, 4, rs1=rs1, rd=rd), 4
        if cls.startswith("Hsv"):
            return retarget(word, 4, rs1=rs1, rs2=rs2), 4
        if cat in ("LSU_ATOMIC", "LSU_LR_SC"):
            return retarget(word, 4, rs1=rs1, rs2=rs2, rd=rd,
                            aq=aq, rl=rl), 4
        if cat.startswith("SYSTEM"):
            if cls in ("Sfence_vma", "Sinval_vvma", "Hfence_vvma",
                       "Hfence_gvma", "Hinval_vvma", "Hinval_gvma"):
                return retarget(word, 4, rs1=rs1, rs2=rs2), 4
            return word, 4
        return retarget(word, 4, rs1=rs1, rs2=rs2, rd=rd, imm=imm), 4

    def add(label, insts, **kw):
        n[0] += 1
        jobs.append(mk_job(f"s{n[0]}", label, insts, **kw))

    add("lr-sc-success", [W("Lr_d"), W("Sc_d")])
    add("lr-sc-fail-twice", [W("Lr_d"), W("Sc_d"), W("Sc_d")])
    add("lr-store-sc", [W("Lr_d"), W("Sd"), W("Sc_d")])
    add("lr-sc-wrong-addr", [W("Lr_d", rs1=5), W("Sc_d", rs1=8)],
        x_over={8: RAM + 0x40})
    add("lr-sc-same-set", [W("Lr_d", rs1=5), W("Sc_d", rs1=8)],
        x_over={8: RAM + 4})
    add("lr-lr-sc", [W("Lr_d"), W("Lr_d", rs1=8), W("Sc_d")],
        x_over={8: RAM + 0x40})
    add("amo-chain", [W("Amoadd_d"), W("Amoswap_d"), W("Amoxor_d"),
                      W("Ld")])
    add("store-load", [W("Sd"), W("Ld"), W("Lw", imm=4), W("Lb", imm=7)])
    add("misalign-store-load", [W("Sd"), W("Ld")],
        x_over={5: RAM + 3})
    add("csr-rmw-chain", [W("Csrrw"), W("Csrrs"), W("Csrrc"),
                          W("Csrrwi")])
    # CSR templates retargeted to mscratch in directed; here rebuild.
    jobs[-1].insts = [(enc_csr(0x340, 7, 1, 6), 4),
                      (enc_csr(0x340, 7, 2, 6), 4),
                      (enc_csr(0x340, 7, 3, 6), 4),
                      (enc_csr(0x340, 0x15, 5, 6), 4)]
    add("ecall-mret", [W("Ecall"), W("Mret")], priv="U")
    add("ebreak-mret", [W("Ebreak"), W("Mret")], priv="S")
    add("fence-sfence-load", [W("Fence"), W("Sfence_vma"), W("Ld")])
    add("cbo-zero-load", [W("Cbo_zero"), W("Ld"), W("Ld", imm=56)])
    add("fp-store-load", [W("Fsd"), W("Fld")])
    add("wfi-load", [W("Wfi"), W("Ld")], priv="M")
    add("sinval-sfence", [W("Sinval_vvma"), W("Sfence_w_inval"),
                          W("Sfence_inval_ir")], priv="S")
    add("hfence-hinval", [W("Hfence_vvma"), W("Hfence_gvma"),
                          W("Hinval_vvma"), W("Hinval_gvma")], priv="S")
    add("sret-load", [W("Sret"), W("Ld")], priv="S",
        state_over={"mstatus": 0xA00000000 | (1 << 13) | (1 << 9)
                    | (1 << 8)})
    add("lr-ecall-sc", [W("Lr_d"), W("Ecall"), W("Sc_d")], priv="U")
    add("sc-no-lr", [W("Sc_d")])
    add("amo-lr-sc", [W("Amoadd_d"), W("Lr_d"), W("Sc_d"), W("Ld")])

    # Seeded-random sequences.
    rng = random.Random(20261222)
    pool = ["Ld", "Lw", "Lb", "Sd", "Sw", "Sb", "Amoadd_d",
            "Amoswap_w", "Lr_d", "Sc_d", "Lr_w", "Sc_w", "Fld",
            "Fsd", "Fence", "Fence_i", "Prefetch_r", "Cbo_clean",
            "Cbo_zero", "Sfence_vma"]
    for s in range(200):
        insts = []
        for _ in range(rng.randint(8, 16)):
            cls = rng.choice(pool)
            rs1 = rng.choice([5, 8, 9, 10])
            rs2 = rng.choice([7, 11, 12])
            rd = rng.choice([6, 13, 14, 0])
            imm = rng.choice([0, 8, 16, 24])
            if cls in ("Fence", "Fence_i", "Sfence_vma"):
                insts.append(W(cls))
            elif cls.startswith(("Amo", "Lr", "Sc")):
                insts.append(W(cls, rs1=rs1, rs2=rs2, rd=rd,
                               aq=rng.randint(0, 1),
                               rl=rng.randint(0, 1)))
            elif cls.startswith("Cbo") or cls.startswith("Prefetch"):
                insts.append(W(cls, rs1=rs1, imm=imm))
            else:
                insts.append(W(cls, rs1=rs1, rs2=rs2, rd=rd, imm=imm))
            if rng.random() < 0.08:
                csr = rng.choice([0x340, 0x140, 0x180])
                insts.append((enc_csr(csr, 7, rng.choice([1, 2, 3]), 6), 4))
        priv = rng.choice(["M", "S", "VS"])
        add(f"random-{s} priv={priv}", insts, priv=priv,
            x_over={8: RAM + 0x40, 9: RAM + 0x80, 10: RAM + 0xC0,
                    11: 0x0F0F0F0F0F0F0F0F, 12: 0x1234})
    return jobs

# ---------- CSR legality matrix + value differential ----------

def csr_jobs():
    jobs = []
    n = [0]

    def add(label, word, priv, state_over=None, x_over=None):
        n[0] += 1
        jobs.append(mk_job(f"c{n[0]}", label, [(word, 4)], priv=priv,
                           state_over=state_over, x_over=x_over))

    # Base: 4096 CSR x 5 priv x 3 access = 61,440 cells.
    for csr in range(4096):
        for priv in PRIVS:
            add(f"csr{csr:#x} read priv={priv}",
                enc_csr(csr, 0, 2, 6), priv)
            add(f"csr{csr:#x} write priv={priv}",
                enc_csr(csr, 7, 1, 0), priv)
            add(f"csr{csr:#x} readwrite priv={priv}",
                enc_csr(csr, 7, 1, 6), priv)
    return jobs


def csr_targeted_jobs():
    jobs = []
    n = [0]

    def add(label, word, priv, state_over=None):
        n[0] += 1
        jobs.append(mk_job(f"t{n[0]}", label, [(word, 4)], priv=priv,
                           state_over=state_over))

    tvm = {"mstatus": 0xA00000000 | (1 << 13) | (1 << 9) | (1 << 20)}
    vtvm = {"hstatus": 0x200000000 | (1 << 9) | (1 << 20)}
    for csr in range(4096):
        add(f"csr{csr:#x} TVM priv=S", enc_csr(csr, 7, 1, 6), "S", tvm)
        add(f"csr{csr:#x} VTVM priv=VS", enc_csr(csr, 7, 1, 6), "VS",
            vtvm)
    # FS=Off / VS=Off on FP + vector CSR ranges.
    fs0 = {"mstatus": 0xA00000000 | (1 << 9)}
    vs0 = {"mstatus": 0xA00000000 | (1 << 13)}
    for csr in list(range(0x000, 0x010)) + [0x7C0, 0x7C1, 0x7C2]:
        for priv in PRIVS:
            for name, over in (("FS=0", fs0), ("VS=0", vs0)):
                add(f"csr{csr:#x} {name} priv={priv}",
                    enc_csr(csr, 7, 1, 6), priv, over)
    # misa bits cleared: all-clear + per-letter on M/S readwrite.
    for name, misa in (("misa=I-only", (2 << 62) | (1 << 8)),
                       ("misa-F", MISA & ~(1 << 5)),
                       ("misa-D", MISA & ~(1 << 3)),
                       ("misa-H", MISA & ~(1 << 7)),
                       ("misa-S", MISA & ~(1 << 18)),
                       ("misa-U", MISA & ~(1 << 20)),
                       ("misa-V", MISA & ~(1 << 21)),
                       ("misa-A", MISA & ~(1 << 0)),
                       ("misa-C", MISA & ~(1 << 2)),
                       ("misa-B", MISA & ~(1 << 1)),
                       ("misa-M", MISA & ~(1 << 12))):
        for csr in range(4096):
            add(f"csr{csr:#x} {name} priv=M", enc_csr(csr, 7, 1, 6),
                "M", {"misa": misa})
    # mseccfg seed bits (USEED=8, SSEED=9) x seed CSR x priv/access.
    for mseccfg in (0, 1 << 8, 1 << 9, (1 << 8) | (1 << 9)):
        for priv in PRIVS:
            for f3, rd, rs1 in ((2, 6, 0), (1, 0, 7), (1, 6, 7)):
                add(f"seed mseccfg={mseccfg:#x} priv={priv} f3={f3}",
                    enc_csr(0x015, rs1, f3, rd), priv,
                    {"mseccfg": mseccfg})
    # Counteren gates: cycle/time/instret + hpmcounter CSRs.
    for name, over in (("mcounteren=0", {"mcounteren": 0}),
                       ("scounteren=0", {"scounteren": 0}),
                       ("hcounteren=0", {"hcounteren": 0}),
                       ("mcountinhibit=all",
                        {"mcountinhibit": 0xFFFFFFFF})):
        for csr in [0xC00, 0xC01, 0xC02] + list(range(0xC03, 0xC20)):
            for priv in PRIVS:
                add(f"csr{csr:#x} {name} priv={priv}",
                    enc_csr(csr, 0, 2, 6), priv, over)
    # Platform inputs: pending interrupts + guest external.
    for name, over in (
            ("platform_pending=MEI|SEI|MSIP|SSIP",
             {"platform_pending": (1 << 11) | (1 << 9) | (1 << 3)
              | (1 << 1)}),
            ("guest_external=1", {"guest_external": 0b10,
                                  "hgeie": 0b10}),
            ("guest_external+vgein",
             {"guest_external": 0b100,
              "hgeie": 0b100,
              "hstatus": 0x200000000 | (1 << 9) | (2 << 12)})):
        for csr in (0x344, 0x144, 0xE12, 0x200, 0x204, 0x244, 0x604):
            for priv in PRIVS:
                add(f"csr{csr:#x} {name} priv={priv}",
                    enc_csr(csr, 0, 2, 6), priv, over)
    return jobs


def csr_value_jobs(live_csrs):
    """Write-value differential for live CSRs (Ok in M readwrite)."""
    jobs = []
    n = [0]
    rng = random.Random(99)
    values = [0, (1 << 64) - 1] + [1 << k for k in (0, 7, 15, 31, 47, 63)] \
        + [rng.getrandbits(64) for _ in range(2)]
    for csr in live_csrs:
        for v in values:
            n[0] += 1
            jobs.append(mk_job(f"w{n[0]}",
                               f"csr{csr:#x} write {v:#x}",
                               [(enc_csr(csr, 7, 1, 6), 4)], priv="M",
                               x_over={7: v}))
    return jobs


# ---------- pyisa secondary ----------

def pyisa_gate(work):
    rows = []
    jobs_lines = []
    for cat in P2_CATS:
        path = os.path.join(REPO, "tests/isa_vectors/compute",
                            f"{cat}.jsonl")
        header = None
        for line in open(path):
            row = json.loads(line)
            if isinstance(row, dict):
                header = row
                continue
            rows.append((cat, header, row))
            ops = " ".join(row[4])
            jobs_lines.append(f"pyisa {cat} {row[0]} {row[2]} "
                              f"{row[3]} {ops}")
    jobs_path = os.path.join(work, "pyisa.jobs")
    out_path = os.path.join(work, "pyisa.phased.jsonl")
    with open(jobs_path, "w") as fh:
        fh.write("\n".join(jobs_lines) + "\n")
    env = dict(os.environ, NOVA_P2_PYISA_JOBS=jobs_path,
               NOVA_P2_PYISA_OUT=out_path)
    subprocess.run(["cargo", "test", "-q", "--test", "isa_p2_harness"],
                   cwd=REPO, env=env, check=True,
                   stdout=subprocess.DEVNULL)
    phased = [json.loads(l) for l in open(out_path)]
    assert len(phased) == len(rows), (len(phased), len(rows))
    counts = collections.Counter()
    examples = {}
    for (cat, header, row), ph in zip(rows, phased):
        cls, combo, ops, res = row[0], row[3], row[4], row[5]
        key = classify_pyisa(cat, cls, combo, ops, res, ph, header)
        counts[key] += 1
        counts[f"{cat}:{key.split(':')[0]}"] += 1
        examples.setdefault(key, (cat, cls, row, ph))
    return counts, examples, len(rows)


def classify_pyisa(cat, cls, combo, ops, res, ph, header):
    if combo != 0:
        return "classified:non_rv64_zcd_combo"
    if isinstance(res, dict):
        exc = res.get("exc")
        if exc == "BreakpointFault":
            return "agree" if ph["status"] == "fault" \
                and ph["cause"] == 3 else "genuine"
        return f"classified:pyisa_exc_{exc}"
    fields = dict(zip(header["results"], res))
    fault = int(fields.get("fault_detect", "0x0"), 16) != 0
    if ph["status"] == "decode_illegal":
        # Pyisa vector encodings randomize reserved fields (rd of
        # system forms, rs2 of LR, rd=x0 compressed sp forms);
        # Sail decode rejects them, pyisa compute ignores them.
        return "classified:pyisa_noncanonical_encoding"
    if ph["status"] in ("uncovered", "non_admitted"):
        return f"classified:phased_{ph['status']}"
    if cat in ("LSU_INT_LOAD", "LSU_FLOAT_LOAD", "LSU_INT_STORE",
               "LSU_FLOAT_STORE", "LSU_ATOMIC", "LSU_LR_SC"):
        eff = int(fields["eff_addr"], 16) & ((1 << 64) - 1)
        if ph["status"] == "ok" and int(ph["eff_addr"], 16) != eff:
            return "genuine:eff_addr"
        if fault and ph["status"] == "ok":
            # pyisa faults misaligned AMO/LR/SC and some EA forms
            # the Sail config allows (misaligned=None).
            return "classified:pyisa_fault_phased_ok"
        if ph["status"] == "fault" and not fault:
            if cat == "LSU_LR_SC":
                # LR/SC misaligned: Sail config AccessFault;
                # pyisa returns an effect.
                return "classified:lr_sc_misaligned_access_fault"
            return "classified:phased_fault_pyisa_ok"
        if "store_data" in fields and ph["status"] == "ok":
            sd = int(fields["store_data"], 16) & ((1 << 64) - 1)
            if int(ph["data"], 16) != sd:
                return "classified:store_data_truncation"
        return "agree"
    if cat == "CSR":
        if ph["status"] != "ok":
            # All pyisa CSR vectors use csr_num 0 (their fflags)
            # with encoding CSR field 0x000, unimplemented in
            # Sail (fflags is 0x001); phased illegal agrees
            # upstream execute.
            return "classified:pyisa_csr_numbering"
        if int(ph["dest"], 16) != int(fields["result_0"], 16):
            return "classified:csr_dest_masking"
        if int(ph["data"], 16) != int(fields["new_csr_val"], 16):
            return "classified:csr_new_val_masking"
        return "agree"
    if cat in ("SYSTEM_FENCE", "SYSTEM_FENCE_I"):
        return "agree" if (ph["status"] == "ok") == (not fault) \
            else "classified:fence_fault"
    if cat == "SYSTEM_PRIV":
        trap = int(fields.get("trap_detect", "0x0"), 16) != 0
        if cls in ("Hinval_gvma", "Hinval_vvma"):
            return "classified:hinval_pyisa_stub"
        if cls == "Mnret":
            return "classified:mnret_uncovered"
        if trap or fault:
            if ph["status"] == "fault":
                cause = int(fields.get("trap_cause", "0x0"), 16)
                return "agree" if ph["cause"] == cause \
                    else "classified:trap_cause"
            return "classified:pyisa_trap_phased_ok"
        if ph["status"] == "fault":
            if ph["cause"] in (3, 8, 9, 10, 11):
                return "classified:trap_cause_pyisa_no_exc"
            return "classified:phased_fault_pyisa_ok"
        if cls in ("Mret", "Sret"):
            npc = int(fields["new_npc"], 16) & ((1 << 64) - 1)
            if int(ph["dest"], 16) != npc:
                return "classified:xret_target_state"
        return "agree"
    return "genuine:unknown_cat"


# ---------- pillar-1a spot recheck ----------

def pillar1a(work, upstream_bin, config):
    """amo.b/amocas illegal in upstream under the P2 config (phased
    side covered by directed gate) + pruned-vs-upstream program
    differential when a pruned simulator is available."""
    lines = []
    # Directed gate already proves phased==upstream illegal; here we
    # additionally check the pruned tree builds a simulator that
    # agrees with upstream on the P0 program set, if artifacts exist.
    pruned_sim = os.environ.get("PRUNED_SIM", "")
    upstream_sim = os.environ.get("UPSTREAM_SIM", "")
    result = {"pruned_sim": pruned_sim or None,
              "upstream_sim": upstream_sim or None,
              "programs": 0, "agree": 0, "detail": []}
    if pruned_sim and upstream_sim and os.path.exists(pruned_sim) \
            and os.path.exists(upstream_sim):
        difftest = os.path.join(REPO, "sail/difftest")
        elf_dir = os.path.join(work, "pillar1a-elfs")
        out_dir = os.path.join(work, "pillar1a-out")
        os.makedirs(elf_dir, exist_ok=True)
        os.makedirs(out_dir, exist_ok=True)
        subprocess.run([sys.executable,
                        os.path.join(difftest, "gen.py"), elf_dir],
                       check=True)
        proc = subprocess.run(
            ["bash", os.path.join(difftest, "run.sh"), upstream_sim,
             pruned_sim, config, elf_dir, out_dir],
            capture_output=True, text=True)
        result["detail"] = (proc.stdout + proc.stderr).strip() \
            .splitlines()[-30:]
        result["returncode"] = proc.returncode
        elfs = [f for f in os.listdir(elf_dir) if f.endswith(".elf")]
        result["programs"] = len(elfs)
        result["agree"] = len(elfs) if proc.returncode == 0 else 0
    return result


# ---------- main ----------

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("gate", choices=["directed", "csr", "seq",
                                     "pyisa", "pillar1a", "all"])
    ap.add_argument("--work", default="/tmp/nova-p2-difftest")
    ap.add_argument("--report", default="")
    ap.add_argument("--upstream-bin", default="")
    args = ap.parse_args()
    os.makedirs(args.work, exist_ok=True)
    config = os.environ.get(
        "NOVA_CONFIG",
        os.path.join(REPO, "sail/config/nova_rv64_v128_e64.json"))
    upstream_bin = args.upstream_bin or os.path.join(args.work,
                                                     "drive_p2")
    if not os.path.exists(upstream_bin):
        subprocess.run([os.path.join(REPO,
                                     "tools/phased-difftest/build_p2.sh"),
                        upstream_bin], check=True)
    report = []
    summary = {}

    def run_gate(name, jobs):
        # Chunked: full final-state dumps are ~8KB/job, so a 61k
        # matrix must not be materialized at once.
        counts = collections.Counter()
        genuine = []
        retire_labels = set()
        insts = sum(len(j.insts) for j in jobs)
        for ci in range(0, len(jobs), 4096):
            chunk = jobs[ci:ci + 4096]
            up, ph = run_both(chunk, args.work, f"{name}_{ci // 4096}",
                              upstream_bin, config)
            c, g = compare_all(chunk, up, ph, show=0)
            counts.update(c)
            genuine.extend(g)
            labels = {j.id: j.label for j in chunk}
            for jid, row in up.items():
                if row["steps"] and row["steps"][0]["kind"] == "retire":
                    retire_labels.add(labels[jid])
        for jid, label, diffs in genuine[:25]:
            print(f"GENUINE {jid} {label}")
            for d in diffs[:6]:
                print(f"    {d}")
        if len(genuine) > 25:
            print(f"... and {len(genuine) - 25} more genuine")
        print(f"[{name}] jobs={len(jobs)} insts={insts} "
              f"agree={counts['agree']} "
              f"classified={counts['classified']} "
              f"genuine={counts['genuine']}")
        for k in sorted(counts):
            if k.startswith("note:"):
                print(f"    {k[5:]}: {counts[k]}")
        summary[name] = {"jobs": len(jobs), "insts": insts,
                         "counts": dict(counts),
                         "genuine_examples": [
                             {"id": g[0], "label": g[1],
                              "diffs": g[2][:6]} for g in genuine[:25]]}
        return counts, genuine, retire_labels

    if args.gate in ("directed", "all"):
        run_gate("directed", directed_jobs() + sv39_jobs())
    if args.gate in ("seq", "all"):
        run_gate("seq", seq_jobs())
    if args.gate in ("csr", "all"):
        _counts, _g, retire = run_gate("csr", csr_jobs())
        live = [csr for csr in range(4096)
                if f"csr{csr:#x} readwrite priv=M" in retire]
        print(f"[csr] live CSRs (M readwrite retire): {len(live)}")
        summary["csr_live"] = live
        run_gate("csr_targeted", csr_targeted_jobs())
        run_gate("csr_value", csr_value_jobs(live))
    if args.gate in ("pyisa", "all"):
        counts, examples, total = pyisa_gate(args.work)
        print(f"[pyisa] vectors={total}")
        for k in sorted(counts):
            if ":" not in k or k.startswith("classified") \
                    or k.startswith("genuine"):
                print(f"    {k}: {counts[k]}")
        summary["pyisa"] = {"vectors": total, "counts": dict(counts),
                            "examples": {
                                k: {"cat": v[0], "class": v[1],
                                    "row": v[2], "phased": v[3]}
                                for k, v in examples.items()}}
    if args.gate in ("pillar1a", "all"):
        res = pillar1a(args.work, upstream_bin, config)
        print(f"[pillar1a] {res}")
        summary["pillar1a"] = res
    with open(os.path.join(args.work, "summary.json"), "w") as fh:
        json.dump(summary, fh, indent=1, default=str)
    if args.report:
        write_report(args.report, summary)
    genuine_total = sum(v.get("counts", {}).get("genuine", 0)
                        for v in summary.values()
                        if isinstance(v, dict))
    return 1 if genuine_total else 0


def write_report(path, summary):
    lines = ["# Nova Sail P2 pillar-1b differential report",
             "",
             "Generated by `tools/phased-difftest/run_p2.py`. "
             "Phased compute + test-MMU replay vs original upstream "
             "Sail execute, same job protocol both sides; final "
             "architectural state compared exact.",
             ""]
    for name, v in summary.items():
        if not isinstance(v, dict) or "counts" not in v:
            continue
        c = v["counts"]
        lines.append(f"## {name}: {v.get('jobs', v.get('vectors', 0))} "
                     f"jobs/vectors, {v.get('insts', '-')} instructions")
        lines.append("")
        lines.append(f"- agree: {c.get('agree', 0)}")
        lines.append(f"- classified: {c.get('classified', 0)}")
        lines.append(f"- genuine: {c.get('genuine', 0)}")
        for k in sorted(c):
            if k.startswith("note:") or k.startswith("classified:") \
                    or k.startswith("genuine:"):
                lines.append(f"- {k}: {c[k]}")
        lines.append("")
    if "csr_live" in summary:
        lines.append(f"Live CSRs (M readwrite retire): "
                     f"{len(summary['csr_live'])}")
        lines.append("")
    if "pillar1a" in summary:
        lines.append(f"Pillar-1a: {summary['pillar1a']}")
        lines.append("")
    with open(path, "w") as fh:
        fh.write("\n".join(lines))


if __name__ == "__main__":
    sys.exit(main())
