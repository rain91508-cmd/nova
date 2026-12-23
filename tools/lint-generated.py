#!/usr/bin/env python3
"""Subset lint for the Sail-generated Rust and its hand-written seam.

Checked by default (repo-relative):
  src/isa/gen/phased.rs   backend output, inside #[ratchet::cl_pure]
  src/isa/runtime.rs      hand seam + exact-FP runtime (cl_pure mod)
                          + #[cfg(test)] host-FP oracle module
  src/isa/pure.rs         re-export seam

Why: the OCaml backend (tools/sail-rust/plugin/rust_backend.ml) lints
the Sail subset at generation time, but nothing checked the emitted
Rust itself. A backend change (or a hand edit, or runtime drift)
could silently introduce heap allocation, host floating point,
unchecked arithmetic, or ambient state into code that must stay
cl_pure-compatible: fixed-size values only, exact integer FP,
wrapping arithmetic spelled out, no I/O, no globals. This lint is
the emitted-code half of that contract. It is deliberately lexical
(no rustc, no deps): every rule below was calibrated against the
actual idioms in the tree at introduction, and anything outside
those idioms fails for human review rather than passing silently.

Rules (see RULES in code; --self-test plants one violation per
class in a temp tree and asserts each is caught):

  heap        Vec/String/Box/HashMap/.../format!/vec!/to_string/
              to_owned/.collect( -- no allocation, anywhere,
              including #[cfg(test)].
  host-fp     standalone f16/f32/f64/f128 type tokens, float
              literals, .to_bits/.from_bits/.is_nan/.sqrt( --
              exact-FP runtime is integer-only. Identifiers like
              riscv_f32_add are fine (not standalone tokens).
              Exempt: the #[cfg(test)] module in runtime.rs, whose
              host_rne_sanity test is a documented secondary oracle
              against host FP (primary: directed + SoftFloat
              differential). The exemption is span-scoped to that
              module, not file-wide.
  arith       bare + - * / % << >> and compound += -= *= /= %=
              <<= >>=, plus .pow(/.abs(/checked_/saturating_/
              overflowing_ idioms. The backend emits wrapping_*
              for every Sail arithmetic op (8k+ sites) and the
              hand runtime spells wrapping too; overflow-checks
              are on in both profiles, so a bare op is either a
              panic hazard or a semantics change vs Sail. Bitwise
              & | ^ ! and |= &= ^= cannot overflow and are free.
              Allowances, each observed in-tree:
                - unary minus on a numeric literal (-1 in the FP
                  runtime sign helpers); binary a-1 still flags.
                - literal << literal / literal >> literal
                  ((0u128) << 1 in gen; 1 << 30, 2 << 62 in the
                  misa helper): constant shifts, overflow would
                  be a compile/overflow-check failure, not wrap.
                - ::* glob imports (not arithmetic).
              Trait-bound `A + B`, deref `*x`, pointer types and
              nested-generic `>>` do not occur today and flag for
              review if they ever appear. Exempt: #[cfg(test)]
              module (host-FP oracle arithmetic, checked += 1).
  panic       panic! only in gen/phased.rs and only with an
              allowlisted literal message (PANIC_ALLOW below):
              backend match fallthrough, Sail internal_error /
              reserved_behavior, scattered-clause fallthrough,
              the seven P4-lite vector stubs, and the enumerated
              Sail-source panics. A new message = new failure mode
              = review. Non-literal panic args always flag.
              unreachable!/todo!/unimplemented! flag everywhere.
              assert!/assert_eq!/assert_ne!/debug_assert! allowed
              in gen (Sail assert lowering, 19 sites) and in
              #[cfg(test)]; flagged in runtime/pure proper.
  unsafe      unsafe / extern / static mut / thread_local! /
              lazy_static / OnceLock / Mutex / Atomic* -- no
              ambient or shared state, anywhere incl. tests.
  std-io      any std::/core::/alloc:: path (today: zero; the
              seam needs only crate:: paths), println!/eprintln!/
              print!/dbg!/write!/writeln!, env!/include*! macros
              (include could smuggle unchecked code). Anywhere.
  attr        #[allow(...)] args limited to the backend's known
              set (dead_code, naming, unused_*, clippy::all on
              the generated module); #[cfg(...)] only cfg(test).
              Stops #[allow(unsafe_code)]-style smuggling.
  structure   gen file carries the sail-rust header and
              #[ratchet::cl_pure]; runtime.rs carries
              #[ratchet::cl_pure] pub mod pure. Only checked for
              the canonical repo paths.

Usage:
  tools/lint-generated.py              # default file set
  tools/lint-generated.py PATH...      # explicit files (role by
                                       # path suffix, else generic
                                       # = strictest, no panic/assert)
  tools/lint-generated.py --self-test  # planted-violation tests

Exit: 0 pass, 1 violations, 2 usage/IO error. Stdlib only.
"""

import re
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
DEFAULT_FILES = [
    "src/isa/gen/phased.rs",
    "src/isa/runtime.rs",
    "src/isa/pure.rs",
]

# --- allowlists (every entry justified; see module docstring) -------

# panic! literal messages allowed in gen/phased.rs. Exact set plus
# two prefixes. Counts at introduction (2026-12, P4-lite tree):
#   non-exhaustive match            1287 backend match fallthrough;
#                                        most arms are already
#                                        wildcard-covered, this is
#                                        the defensive tail.
#   sail internal_error                5 Sail internal_error()
#   sail reserved_behavior             4 Sail reserved_behavior()
#   scattered clause fallthrough: *    4 is_CSR_accessible/read_CSR/
#                                        write_CSR/is_CSR_exception_
#                                        virtual with no clause hit
#   vector not implemented: *          7 P4-lite stubs (VEC_COMPUTE,
#                                        _GROUP, _EXTRACT, _LOAD,
#                                        _LOAD_RESULT, _STORE,
#                                        _CONFIG); retire as full
#                                        P4 lands each category.
#   Invalid privilege level            4 Sail-source panic
#   Unsupported xlen                   2 Sail-source panic
#   architecture(0b00) is invalid      1 Sail-source panic
#   Reserved mode in xtvec.            1 Sail-source panic
#   unexpected trigger config ...      4 Sail-source panics
#                                        (icount/itrigger/etrigger/
#                                        mcontrol6)
#   Unexpected AES r                   1 Sail-source panic
PANIC_ALLOW_EXACT = {
    "non-exhaustive match",
    "sail internal_error",
    "sail reserved_behavior",
    "Invalid privilege level",
    "Unsupported xlen",
    "architecture(0b00) is invalid",
    "Reserved mode in xtvec.",
    "unexpected trigger config found for icount",
    "unexpected trigger config found for itrigger",
    "unexpected trigger config found for etrigger",
    "unexpected trigger config found for mcontrol6",
    "Unexpected AES r",
}
PANIC_ALLOW_PREFIX = (
    "vector not implemented: ",
    "scattered clause fallthrough: ",
)

# #[allow(...)] arguments the backend/hand seam legitimately emit:
# dead_code + naming lints for Sail-derived names, unused_* for
# sliced-but-unreferenced bindings, clippy::all on the generated
# module only in practice. Anything else (unsafe_code, ...) flags.
ALLOW_ATTR_OK = {
    "dead_code", "non_snake_case", "non_camel_case_types",
    "non_upper_case_globals", "unused_variables", "unused_mut",
    "unused_braces", "unused_parens", "unreachable_patterns",
    "unreachable_code", "clippy::all",
}

HEAP_RE = re.compile(
    r"\b(?:Vec|String|Box|HashMap|HashSet|BTreeMap|BTreeSet|"
    r"VecDeque|LinkedList|BinaryHeap|Rc|Arc|Weak|Cow)\b"
    r"|\b(?:format|vec)!"
    r"|\.(?:to_string|to_owned|into_owned|collect)\s*\("
)
HOST_FP_RE = re.compile(
    r"(?<![A-Za-z0-9_])f(?:16|32|64|128)(?![A-Za-z0-9_])"
    r"|(?<![A-Za-z0-9_.])\d+\.\d+(?:[eE][+-]?\d+)?(?![A-Za-z0-9_])"
    r"|(?<![A-Za-z0-9_.])\d+[eE][+-]?\d+(?![A-Za-z0-9_])"
    r"|\.(?:to_bits|from_bits|is_nan|is_infinite|sqrt)\s*\("
)
UNSAFE_RE = re.compile(
    r"\bunsafe\b|\bextern\b|\bstatic\s+mut\b|\bthread_local\s*!"
    r"|\blazy_static\b|\b(?:OnceLock|OnceCell|Mutex|RwLock)\b"
    r"|\bAtomic[A-Z][A-Za-z]*\b"
)
STD_IO_RE = re.compile(
    r"\b(?:std|core|alloc)::"
    r"|\b(?:println|eprintln|print|eprint|dbg|write|writeln|env|"
    r"option_env|include|include_str|include_bytes)!"
)
NONWRAPPING_RE = re.compile(
    r"\b(?:checked|saturating|overflowing)_[a-z]+\b"
    r"|\.(?:pow|abs)\s*\("
)
PANIC_RE = re.compile(r'\bpanic!\s*\(\s*(?:"((?:\\.|[^"\\])*)")?')
FORBIDDEN_MACRO_RE = re.compile(r"\b(?:unreachable|todo|unimplemented)!")
ASSERT_RE = re.compile(r"\b(?:assert|assert_eq|assert_ne|debug_assert)!")
ALLOW_ATTR_RE = re.compile(r"#\[allow\(([^)]*)\)\]")
CFG_ATTR_RE = re.compile(r"#\[cfg\(([^)]*)\)\]")
# literal << literal (optionally suffixed/parenthesised lhs handled
# by caller masking); constant shifts only.
LITERAL_SHIFT_RE = re.compile(
    r"(?<![A-Za-z0-9_.])(?:\d[A-Za-z0-9_]*|\(\s*\d[A-Za-z0-9_]*\s*\))"
    r"\s*(?:<<|>>)\s*\d"
)


def blank(span_text):
    """Blank out text preserving newlines (offsets stay valid)."""
    return "".join("\n" if c == "\n" else " " for c in span_text)


_COMMENT_OR_STRING_RE = re.compile(
    r"//[^\n]*"
    r'|r(#+)"(?:.|\n)*?"\1'
    r'|b?"(?:\\.|[^"\\])*"'
)
_STRING_OR_CHAR_RE = re.compile(
    r'r(#+)"(?:.|\n)*?"\1'
    r'|b?"(?:\\.|[^"\\])*"'
    r"|'(?:\\.|[^'\\])'"
)


def strip_comments(src):
    """Blank // comments; strings kept. /* */ via manual scan."""
    if "/*" in src:
        return _strip_comments_slow(src)
    return _COMMENT_OR_STRING_RE.sub(
        lambda m: blank(m.group()) if m.group().startswith("//")
        else m.group(), src)


def _strip_comments_slow(src):
    out, i, n = [], 0, len(src)
    while i < n:
        two = src[i:i + 2]
        if two == "//":
            j = src.find("\n", i)
            j = n if j < 0 else j
            out.append(blank(src[i:j])); i = j
        elif two == "/*":
            depth, j = 1, i + 2
            while j < n and depth:
                if src[j:j + 2] == "/*":
                    depth += 1; j += 2
                elif src[j:j + 2] == "*/":
                    depth -= 1; j += 2
                else:
                    j += 1
            out.append(blank(src[i:j])); i = j
        elif src[i] == '"':
            j = i + 1
            while j < n:
                if src[j] == "\\":
                    j += 2
                elif src[j] == '"':
                    j += 1; break
                else:
                    j += 1
            out.append(src[i:j]); i = j
        else:
            out.append(src[i]); i += 1
    return "".join(out)


def strip_literals(src):
    """Blank string/char literals (input already comment-free)."""
    return _STRING_OR_CHAR_RE.sub(lambda m: blank(m.group()), src)


def cfg_test_spans(bare):
    """Spans of #[cfg(test)] mod { ... } blocks (brace matched)."""
    spans = []
    for m in re.finditer(r"#\[cfg\(test\)\]\s*(?:pub\s+)?mod\s+\w+\s*\{", bare):
        depth, j = 1, m.end()
        while j < len(bare) and depth:
            if bare[j] == "{":
                depth += 1
            elif bare[j] == "}":
                depth -= 1
            j += 1
        spans.append((m.start(), j))
    return spans


def role_of(path):
    p = str(path).replace("\\", "/")
    if p.endswith("src/isa/gen/phased.rs"):
        return "gen"
    if p.endswith("src/isa/runtime.rs"):
        return "runtime"
    if p.endswith("src/isa/pure.rs"):
        return "pure"
    return "generic"


class Lint:
    def __init__(self, path):
        self.path = path
        self.role = role_of(path)
        self.violations = []  # (line, rule, detail)
        self.stats = {}

    def add(self, src, pos, rule, detail):
        line = src.count("\n", 0, pos) + 1
        self.violations.append((line, rule, detail))

    def run(self):
        src = Path(self.path).read_text(encoding="utf-8")
        no_comments = strip_comments(src)
        bare = strip_literals(no_comments)
        test_spans = cfg_test_spans(bare)

        def in_test(pos):
            return any(a <= pos < b for a, b in test_spans)

        # heap / unsafe / std-io: everywhere, tests included.
        for rule, rx in (("heap", HEAP_RE), ("unsafe", UNSAFE_RE),
                         ("std-io", STD_IO_RE)):
            for m in rx.finditer(bare):
                self.add(src, m.start(), rule, m.group()[:60])

        # host FP + non-wrapping idioms: outside cfg(test).
        for rule, rx in (("host-fp", HOST_FP_RE),
                         ("arith", NONWRAPPING_RE)):
            for m in rx.finditer(bare):
                if not in_test(m.start()):
                    self.add(src, m.start(), rule, m.group()[:60])

        self.check_arith(src, bare, in_test)
        self.check_panics(src, no_comments, bare, in_test)
        self.check_attrs(src, bare)
        self.check_structure(src)
        return self.violations

    def check_arith(self, src, bare, in_test):
        # Mask allowed literal shifts so their << / >> don't flag.
        masked = list(bare)
        for m in LITERAL_SHIFT_RE.finditer(bare):
            for k in range(m.start(), m.end()):
                if masked[k] in "<>":
                    masked[k] = " "
        code = "".join(masked)
        for m in re.finditer(r"<<=|>>=|<<|>>|\+=|-=|\*=|/=|%=|[-+*/%]",
                             code):
            i, op = m.start(), m.group()
            if in_test(i):
                continue
            if op == "-" and code[i + 1:i + 2] == ">":
                continue  # -> return type
            if op == "*" and code[max(0, i - 2):i] == "::":
                continue  # glob import, not arithmetic
            if op == "-":
                # Unary minus on a numeric literal (-1, return -1):
                # previous token is not value-like (or is `return`)
                # and next non-space char is a digit. Binary a-1 /
                # a - 1 still flags.
                j = i - 1
                while j >= 0 and code[j] in " \t\n":
                    j -= 1
                k = i + 1
                while k < len(code) and code[k] in " \t":
                    k += 1
                prev = code[j] if j >= 0 else ""
                word = re.search(r"[A-Za-z_]+$", code[:j + 1])
                unary_ctx = (not (prev.isalnum() or prev in "_)]")
                             or (word and word.group() == "return"))
                if unary_ctx and k < len(code) and code[k].isdigit():
                    continue
            self.add(src, i, "arith",
                     f"bare {op} (use wrapping_* idiom)")

    def check_panics(self, src, no_comments, bare, in_test):
        allowed = 0
        for m in PANIC_RE.finditer(no_comments):
            msg = m.group(1)
            if (self.role == "gen" and msg is not None
                    and (msg in PANIC_ALLOW_EXACT
                         or msg.startswith(PANIC_ALLOW_PREFIX))):
                allowed += 1
                continue
            detail = (f"panic!({msg!r}) not in allowlist"
                      if msg is not None else
                      "panic! with non-literal argument")
            if self.role != "gen":
                detail += f" (panic! forbidden in {self.role})"
            self.add(src, m.start(), "panic", detail)
        self.stats["panic_allowlisted"] = allowed
        for m in FORBIDDEN_MACRO_RE.finditer(bare):
            self.add(src, m.start(), "panic", m.group())
        for m in ASSERT_RE.finditer(bare):
            if self.role == "gen" or in_test(m.start()):
                continue  # Sail assert lowering / test assertions
            self.add(src, m.start(), "panic",
                     f"{m.group()} outside gen/cfg(test)")

    def check_attrs(self, src, bare):
        for m in ALLOW_ATTR_RE.finditer(bare):
            for arg in m.group(1).split(","):
                arg = arg.strip()
                if arg and arg not in ALLOW_ATTR_OK:
                    self.add(src, m.start(), "attr",
                             f"#[allow({arg})] not in known set")
        for m in CFG_ATTR_RE.finditer(bare):
            if m.group(1).strip() != "test":
                self.add(src, m.start(), "attr",
                         f"#[cfg({m.group(1).strip()})] not cfg(test)")

    def check_structure(self, src):
        if self.role == "gen":
            if "Generated by sail-rust" not in src:
                self.violations.append(
                    (1, "structure", "missing sail-rust header"))
            if "#[ratchet::cl_pure]" not in src:
                self.violations.append(
                    (1, "structure", "missing #[ratchet::cl_pure]"))
        elif self.role == "runtime":
            if not re.search(r"#\[ratchet::cl_pure\]\s*pub mod pure", src):
                self.violations.append(
                    (1, "structure",
                     "missing #[ratchet::cl_pure] pub mod pure"))


def lint_paths(paths):
    total, reports = 0, []
    for p in paths:
        lint = Lint(p)
        try:
            violations = lint.run()
        except OSError as e:
            print(f"lint-generated: cannot read {p}: {e}", file=sys.stderr)
            return 2
        total += len(violations)
        reports.append((p, lint, violations))
    for p, lint, violations in reports:
        for line, rule, detail in violations[:100]:
            print(f"{p}:{line}: [{rule}] {detail}")
        if len(violations) > 100:
            print(f"{p}: ... and {len(violations) - 100} more")
    if total:
        print(f"lint-generated: FAIL ({total} violation(s))")
        return 1
    summary = ", ".join(
        f"{Path(p).name}({lint.role}"
        + (f", {lint.stats.get('panic_allowlisted', 0)} allowlisted "
           f"panic!" if lint.role == "gen" else "")
        + ")"
        for p, lint, _ in reports)
    print(f"lint-generated: PASS ({summary})")
    return 0


# --- self-test: one planted violation per class ---------------------

CLEAN_GEN = """// Generated by sail-rust plugin. Do not edit.
#[ratchet::cl_pure]
pub mod pure {
    pub fn f(a: u64) -> u64 { a.wrapping_add(1).wrapping_shl(2) }
    pub fn g() -> i128 { -1 }
    pub fn h() -> u64 { (0u128 << 1) as u64 }
    pub fn riscv_f32_add(a: u32) -> u32 { a }
    pub fn stub() { panic!("vector not implemented: VEC_COMPUTE") }
    pub fn m(x: u8) -> u8 { match x { 0 => 1, _ => panic!("non-exhaustive match") } }
    pub fn a(x: bool) { assert!(x); }
}
"""
CLEAN_RUNTIME = """#[ratchet::cl_pure]
pub mod pure {
    pub fn f(a: u64) -> u64 { a.wrapping_mul(3) }
}
#[cfg(test)]
mod tests {
    #[test]
    fn oracle() {
        let (fa, fb) = (f64::from_bits(1), f32::from_bits(2));
        assert_eq!((fa + fb as f64).to_bits(), 0);
        let mut checked = 0u32;
        checked += 1;
        assert!(checked > 0);
    }
}
"""

# (name, role-path, planted line appended, expected rule)
PLANTED = [
    ("heap-vec", "src/isa/runtime.rs",
     "fn x() { let _v: Vec<u8> = Vec::new(); }", "heap"),
    ("heap-format", "src/isa/gen/phased.rs",
     "fn x() { let _s = format!(\"hi\"); }", "heap"),
    ("heap-to-string", "src/isa/pure.rs",
     "fn x(a: u8) { let _s = a.to_string(); }", "heap"),
    ("host-fp-type", "src/isa/runtime.rs",
     "fn x(a: f64) -> f64 { a }", "host-fp"),
    ("host-fp-literal", "src/isa/gen/phased.rs",
     "fn x() -> u64 { 1.5 as u64 }", "host-fp"),
    ("arith-plus", "src/isa/gen/phased.rs",
     "fn x(a: u64) -> u64 { a + 1 }", "arith"),
    ("arith-minus-binary", "src/isa/runtime.rs",
     "fn x(a: u64) -> u64 { a - 1 }", "arith"),
    ("arith-star", "src/isa/runtime.rs",
     "fn x(a: u64) -> u64 { a * 2 }", "arith"),
    ("arith-shl-var", "src/isa/gen/phased.rs",
     "fn x(a: u64, b: u32) -> u64 { a << b }", "arith"),
    ("arith-compound", "src/isa/runtime.rs",
     "fn x(a: u64) -> u64 { let mut a = a; a += 1; a }", "arith"),
    ("arith-saturating", "src/isa/gen/phased.rs",
     "fn x(a: u64) -> u64 { a.saturating_add(1) }", "arith"),
    ("panic-new-msg", "src/isa/gen/phased.rs",
     "fn x() { panic!(\"brand new failure\") }", "panic"),
    ("panic-runtime", "src/isa/runtime.rs",
     "fn x() { panic!(\"non-exhaustive match\") }", "panic"),
    ("panic-nonliteral", "src/isa/gen/phased.rs",
     "fn x(m: u8) { panic!(\"{}\", m) }", "panic"),
    ("unreachable", "src/isa/gen/phased.rs",
     "fn x() { unreachable!() }", "panic"),
    ("assert-runtime", "src/isa/runtime.rs",
     "fn x(a: bool) { assert!(a); }", "panic"),
    ("unsafe-block", "src/isa/runtime.rs",
     "fn x() { unsafe { } }", "unsafe"),
    ("static-mut", "src/isa/gen/phased.rs",
     "static mut X: u64 = 0;", "unsafe"),
    ("thread-local", "src/isa/runtime.rs",
     "thread_local! { static X: u64 = 0; }", "unsafe"),
    ("std-env", "src/isa/runtime.rs",
     "fn x() { let _ = std::env::var(\"HOME\"); }", "std-io"),
    ("std-fs", "src/isa/gen/phased.rs",
     "fn x() { let _ = std::fs::read(\"x\"); }", "std-io"),
    ("println", "src/isa/pure.rs",
     "fn x() { println!(\"hi\"); }", "std-io"),
    ("allow-unsafe", "src/isa/runtime.rs",
     "#[allow(unsafe_code)] fn x() {}", "attr"),
    ("cfg-not-test", "src/isa/gen/phased.rs",
     "#[cfg(feature = \"x\")] fn x() {}", "attr"),
    ("heap-in-test", "src/isa/runtime.rs",
     "#[cfg(test)] mod t2 { fn x() { let _v: Vec<u8> = Vec::new(); } }",
     "heap"),
]

BASES = {
    "src/isa/gen/phased.rs": CLEAN_GEN,
    "src/isa/runtime.rs": CLEAN_RUNTIME,
    "src/isa/pure.rs": "pub use crate::isa::runtime::pure::f;\n",
}


def self_test():
    failures = 0
    with tempfile.TemporaryDirectory(prefix="lint-generated-") as td:
        root = Path(td)
        # Clean bases must pass (allowances exercised).
        for rel, text in BASES.items():
            p = root / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(text)
            v = Lint(p).run()
            ok = not v
            print(f"self-test clean {rel}: {'ok' if ok else 'FAIL ' + str(v)}")
            failures += 0 if ok else 1
        # Each planted violation must be caught with its rule.
        for name, rel, planted, rule in PLANTED:
            p = root / rel
            p.write_text(BASES[rel] + planted + "\n")
            v = Lint(p).run()
            ok = any(r == rule for _, r, _ in v)
            print(f"self-test {name}: {'ok' if ok else 'FAIL ' + str(v)}")
            failures += 0 if ok else 1
    if failures:
        print(f"lint-generated --self-test: FAIL ({failures})")
        return 1
    print(f"lint-generated --self-test: PASS "
          f"({len(BASES)} clean, {len(PLANTED)} planted)")
    return 0


def main(argv):
    if argv == ["--self-test"]:
        return self_test()
    if argv and argv[0].startswith("-"):
        print(__doc__.split("Usage:")[1], file=sys.stderr)
        return 2
    paths = argv or [str(REPO / f) for f in DEFAULT_FILES]
    return lint_paths(paths)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
