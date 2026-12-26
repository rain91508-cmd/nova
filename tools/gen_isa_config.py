#!/usr/bin/env python3
"""Generate `src/isa/gen/isa_config.rs` from the canonical Sail JSON config.

Single source of truth for Nova's ISA configuration:
  - Input:  config/nova_rv64.sail.json (also consumed directly by upstream `sail_riscv_sim --config`)
  - Output: src/isa/gen/isa_config.rs  (`#[ratchet::cl_pure]` constants + `default_enables()`)

Usage:
  tools/gen_isa_config.py            # write src/isa/gen/isa_config.rs
  tools/gen_isa_config.py --check    # exit 0 if checked-in file is byte-identical, 1 otherwise
"""

import argparse
import json
import pathlib
import re
import sys


REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
DEFAULT_CONFIG = REPO_ROOT / "config" / "nova_rv64.sail.json"
PHASED_RS = REPO_ROOT / "src" / "isa" / "gen" / "phased.rs"
DEFAULT_OUT = REPO_ROOT / "src" / "isa" / "gen" / "isa_config.rs"


def parse_hex(val: str) -> int:
    return int(val.replace("_", ""), 0)


def parse_extset_fields(phased_path: pathlib.Path) -> list[str]:
    text = phased_path.read_text(encoding="utf-8")
    m = re.search(r"pub struct ExtSet\s*\{(.*?)\}", text, re.S)
    if not m:
        raise RuntimeError(f"Could not find `pub struct ExtSet` in {phased_path}")
    fields = re.findall(r"pub\s+([a-z0-9_]+)\s*:\s*bool", m.group(1))
    if not fields:
        raise RuntimeError(f"No bool fields found in ExtSet in {phased_path}")
    return fields


def compute_misa(cfg: dict) -> int:
    base = cfg["base"]
    xlen = int(base["xlen"])
    mxl = 2 if xlen == 64 else 1
    mxl_shift = 62 if xlen == 64 else 30
    exts = cfg.get("extensions", {})

    def ext_on(name: str) -> bool:
        v = exts.get(name)
        if not isinstance(v, dict):
            return False
        if "support_level" in v:
            return str(v.get("support_level", "Disabled")) != "Disabled"
        return bool(v.get("supported", False))

    misa = mxl << mxl_shift
    is_e = bool(base.get("E", False))
    misa |= 1 << (4 if is_e else 8)  # E or I
    letter_bits = {
        "A": 0,
        "B": 1,
        "C": 2,
        "D": 3,
        "F": 5,
        "H": 7,
        "M": 12,
        "S": 18,
        "U": 20,
        "V": 21,
    }
    for letter, bit in letter_bits.items():
        if ext_on(letter):
            misa |= 1 << bit
    return misa


def compute_misa_mutable_mask(cfg: dict) -> int:
    exts = cfg.get("extensions", {})
    letter_bits = {
        "A": 0, "B": 1, "C": 2, "D": 3, "F": 5,
        "H": 7, "M": 12, "S": 18, "U": 20, "V": 21,
    }
    mask = 0
    for letter, bit in letter_bits.items():
        v = exts.get(letter)
        if isinstance(v, dict) and bool(v.get("mutable_misa", False)):
            mask |= 1 << bit
    return mask


def generate(cfg_path: pathlib.Path, phased_path: pathlib.Path) -> str:
    cfg = json.loads(cfg_path.read_text(encoding="utf-8"))
    fields = parse_extset_fields(phased_path)

    exts_raw = cfg.get("extensions", {})
    ext_map = {}
    for k, v in exts_raw.items():
        if isinstance(v, dict):
            if "support_level" in v:
                ext_map[k.lower()] = str(v.get("support_level", "Disabled")) != "Disabled"
            else:
                ext_map[k.lower()] = bool(v.get("supported", False))
        else:
            ext_map[k.lower()] = False

    v_cfg = exts_raw.get("V", {}) if isinstance(exts_raw.get("V"), dict) else {}
    vlen_exp = int(v_cfg.get("vlen_exp", 7))
    elen_exp = int(v_cfg.get("elen_exp", 6))
    vlen = 1 << vlen_exp
    elen = 1 << elen_exp
    if ext_map.get("v", False):
        ext_map["zve32x"] = True
        ext_map["zve32f"] = True
        ext_map["zve64x"] = elen >= 64
        ext_map["zve64f"] = elen >= 64
        ext_map["zve64d"] = elen >= 64
        for exp_b in range(5, 17):
            bits = 1 << exp_b
            if vlen >= bits:
                ext_map[f"zvl{bits}b"] = True

    base = cfg["base"]
    xlen = int(base["xlen"])
    misa_default = compute_misa(cfg)
    misa_mutable_mask = compute_misa_mutable_mask(cfg)
    marchid = int(cfg.get("platform", {}).get("archid", 0))
    pmp_count = int(cfg.get("memory", {}).get("pmp", {}).get("count", 0))
    medeleg_mask = parse_hex(base["medeleg"]["delegatable_bits"]["value"])
    mideleg_mask = parse_hex(base["mideleg"]["delegatable_bits"]["value"])
    mcounteren_mask = parse_hex(base.get("mcounteren_writable_bits", {}).get("value", "0xffffffff"))
    scounteren_mask = parse_hex(base.get("scounteren_writable_bits", {}).get("value", "0xffffffff"))
    priv_ver = str(base.get("privileged_isa_version", "Privileged_ISA_1_12"))
    vm_supported = bool(
        ext_map.get("s", False)
        and (
            ext_map.get("svbare", False)
            or ext_map.get("sv32", False)
            or ext_map.get("sv39", False)
            or ext_map.get("sv48", False)
            or ext_map.get("sv57", False)
        )
    )

    def cur_expr(f: str) -> str:
        # Handle dynamic rv_type / enable_zcd selectors consistently with phased_decode.sail
        if f == "zcd":
            return "enable_zcd" if ext_map.get("zcd", False) else "false"
        if f == "zcf":
            return "((rv_type == 0x00) && enable_zcd)" if ext_map.get("zcf", False) else "false"
        if f == "zcmp":
            return "(!enable_zcd)" if ext_map.get("zcmp", False) else "false"
        if f == "zcmt":
            return "(!enable_zcd)" if ext_map.get("zcmt", False) else "false"
        if f == "ss1p12":
            return "true" if ext_map.get("s", False) else "false"
        if f == "ss1p13":
            return "true" if (ext_map.get("s", False) and priv_ver >= "Privileged_ISA_1_13") else "false"
        if f == "ssu64xl":
            return "true" if (ext_map.get("s", False) and xlen == 64) else "false"
        return "true" if ext_map.get(f, False) else "false"

    def hs_expr(f: str) -> str:
        if f == "ss1p12":
            return "true" if ext_map.get("s", False) else "false"
        if f == "ss1p13":
            return "true" if (ext_map.get("s", False) and priv_ver >= "Privileged_ISA_1_13") else "false"
        if f == "ssu64xl":
            return "true" if (ext_map.get("s", False) and xlen == 64) else "false"
        return "true" if ext_map.get(f, False) else "false"

    cur_lines = [f"                {f}: {cur_expr(f)}," for f in fields]
    hs_lines = [f"                {f}: {hs_expr(f)}," for f in fields]

    rel_cfg = cfg_path.relative_to(REPO_ROOT)
    out = f"""// GENERATED FILE — DO NOT EDIT.
// Source: {rel_cfg}
// Generator: tools/gen_isa_config.py
// Check: tools/gen_isa_config.py --check

pub const XLEN: usize = {xlen};
pub const VLEN: usize = {vlen};
pub const ELEN: usize = {elen};
pub const MISA_DEFAULT: u64 = 0x{misa_default:016X};
pub const MISA_MUTABLE_MASK: u64 = 0x{misa_mutable_mask:016X};
pub const MARCHID: u64 = 0x{marchid:016X};
pub const PMP_COUNT: usize = {pmp_count};
pub const MEDELEG_MASK: u64 = 0x{medeleg_mask:016X};
pub const MIDELEG_MASK: u64 = 0x{mideleg_mask:016X};
pub const MCOUNTEREN_WRITABLE_BITS: u64 = 0x{mcounteren_mask:016X};
pub const SCOUNTEREN_WRITABLE_BITS: u64 = 0x{scounteren_mask:016X};

#[ratchet::cl_pure]
pub mod pure {{
    use crate::isa::gen::phased::pure::{{Enables, ExtSet}};

    /// Canonical `Enables` derived from `{rel_cfg}`.
    /// `rv_type`: 0 = RV32, 1 = RV64. `enable_zcd`: selects Zcd vs Zcmp/Zcmt.
    pub fn default_enables(rv_type: u8, enable_zcd: bool) -> Enables {{
        let _ = (rv_type, enable_zcd);
        Enables {{
            xlen: if rv_type == 0x00 {{ 32i128 }} else {{ {xlen}i128 }},
            sew: 64i128,
            vm: {"true" if vm_supported else "false"},
            cur: ExtSet {{
{chr(10).join(cur_lines)}
            }},
            hs: ExtSet {{
{chr(10).join(hs_lines)}
            }},
        }}
    }}
}}
"""
    return out


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--config", type=pathlib.Path, default=DEFAULT_CONFIG)
    ap.add_argument("--out", type=pathlib.Path, default=DEFAULT_OUT)
    ap.add_argument("--check", action="store_true")
    args = ap.parse_args()

    rendered = generate(args.config.resolve(), PHASED_RS)
    if args.check:
        if not args.out.exists():
            print(f"MISSING: {args.out}", file=sys.stderr)
            return 1
        existing = args.out.read_text(encoding="utf-8")
        if existing != rendered:
            print(f"DRIFT: {args.out} differs from {args.config}; run tools/gen_isa_config.py", file=sys.stderr)
            return 1
        print(f"OK: {args.out} matches {args.config}")
        return 0

    args.out.write_text(rendered, encoding="utf-8")
    print(f"Wrote {args.out} from {args.config}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
