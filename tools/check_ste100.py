#!/usr/bin/env python3
"""Mechanical STE100 checker for a consolidated hardware spec set.

Encodes the mechanical part of the spec-write skill's self-check:
sentence length, semicolons, contractions, -ing forms, noun clusters,
paragraph length, banned provenance tokens, file names / markdown links
to spec files, prohibited terms, and (optionally) reference resolution
and dictionary both-ways audit.

The ASD-STE100 dictionary (Part 2) is not redistributable and is NOT
embedded here, in whole or in part. Coined terms are allowed through
the project dictionary (--dictionary): a term registered there is a
Technical Name / Technical Verb and is permitted exactly as registered,
including registered -ing nouns. Approved-meaning and synonym-rotation
judgments stay human; this script checks form, not meaning.

Usage:
    check_ste100.py [--dictionary PATH] [--max-words 25]
                    [--procedural-max 20] [--check-refs]
                    [--dictionary-audit] [--strict]
                    [--adr-pattern REGEX] [--short-name NAME=PATH]...
                    PATH...
    check_ste100.py --self-test

PATHs are markdown files or directories (recursive *.md). The
dictionary file itself, if passed as a PATH, is checked as prose too;
pass the spec files, not the dictionary, for a spec-set gate.

Exit: 0 clean, 1 violations, 2 usage / IO error.
Output: path:line: severity: rule: excerpt, one finding per line,
then a summary count line on stderr.

Severities. Errors fail the run: sentence-too-long,
procedural-too-long, semicolon, contraction, provenance,
prohibited-term, spec-file-name, broken-reference (known short name,
missing section). Warnings report but do not fail unless --strict:
ing-form, noun-cluster, paragraph-too-long, unknown-short-name,
dictionary-unused, dictionary-unregistered. Heuristic rules are
warnings by design; see LIMITS in the module docstring of each rule.

Notation exemption (spec-write: STE binds prose only). Before prose
checks, each line has removed: fenced code blocks, inline code spans
(replaced by one placeholder word), markdown link targets, and
parenthetical groups that contain formula characters (= < > <= >=
arrows, operators). Table cells: code spans are stripped the same way;
a cell whose remaining text has no sentence terminator and is mostly
digits/symbols is treated as a notation cell and skipped. Identifiers
(snake_case, camelCase, names with digits) count as one word each and
are never -ing or noun-cluster candidates.

Prohibition statement, defined precisely: the sentence (or table cell,
or list item) that contains the prohibited term also contains one of
the words: no, not, never, none, prohibited, prohibition, absent,
forbidden (case-insensitive, word boundary). Any other occurrence of
a registered prohibited term is an error, in code spans included,
because retired names are usually spelled as identifiers.
"""
import argparse
import os
import re
import sys
import tempfile
from collections import Counter, defaultdict

# ---------------------------------------------------------------- rules

IMPERATIVES = {
    "add", "check", "clear", "compute", "connect", "count", "define",
    "do", "drive", "enable", "give", "hold", "keep", "make", "move",
    "put", "read", "record", "register", "remove", "repeat", "replace",
    "reset", "select", "send", "set", "split", "start", "stop", "take",
    "test", "use", "verify", "wait", "write",
}
# -ing words that are plain nouns/adjectives/prepositions, not verb forms.
ING_ALLOW = {
    "during", "string", "ring", "thing", "something", "nothing",
    "everything", "anything", "morning", "ceiling", "king", "wing",
    "spring", "swing", "sting", "bring", "sing", "wiring", "timing",
    "spacing", "routing", "sizing", "naming", "meaning", "warning",
    "setting", "settings", "heading", "landing", "rounding",
}
PROHIBITION_WORDS = re.compile(
    r"\b(no|not|never|none|prohibited|prohibition|prohibitions|absent|"
    r"forbidden)\b", re.I)
CONTRACTION = re.compile(
    r"\b\w+n['\u2019]t\b|\b\w+['\u2019](re|ve|ll|d|m)\b|"
    r"\b(it|that|there|what|here)['\u2019]s\b", re.I)
PROVENANCE = [
    ("date", re.compile(r"\b(19|20)\d\d-\d\d-\d\d\b")),
    ("date", re.compile(
        r"\b(January|February|March|April|May|June|July|August|"
        r"September|October|November|December)\s+(19|20)\d\d\b")),
    ("ruling-tag", re.compile(r"\bRULED\b|\(RULED[^)]*\)")),
    ("option-letter", re.compile(
        r"\boption\s*\([a-d]\)|\([a-d]\)\s+(was|is)\s+"
        r"(chosen|ruled|selected|adopted)\b", re.I)),
    ("history", re.compile(
        r"\b(formerly|previously|as amended|change ?log|"
        r"used to be)\b", re.I)),
]
SPEC_FILENAME = re.compile(r"\b[\w./-]+\.md\b")
MD_LINK = re.compile(r"\[[^\]]*\]\([^)]*\)")
CODE_SPAN = re.compile(r"`[^`]*`")
FORMULA_PAREN = re.compile(r"\([^()]*[=<>\u2264\u2265\u2192\u00d7+*/^|&][^()]*\)")
REF = re.compile(r"\b([A-Z][A-Za-z0-9]*)\s*\u00a7\s*"
                 r"(\d+(?:\.\d+)*[a-z]?)\b")
BARE_REF = re.compile(r"(?<![\w\u00a7])\u00a7\s*(\d+(?:\.\d+)*[a-z]?)\b")
HEADING = re.compile(r"^#{1,6}\s+(.*)$")
SECTION_HEADING = re.compile(r"^#{1,6}\s+(\d+(?:\.\d+)*[a-z]?)\b")
WORD = re.compile(r"[A-Za-z][A-Za-z0-9]*(?:[-'][A-Za-z0-9]+)*|\d+(?:\.\d+)?")


class Finding:
    def __init__(self, path, line, severity, rule, excerpt):
        self.path, self.line = path, line
        self.severity, self.rule = severity, rule
        self.excerpt = " ".join(excerpt.split())[:110]

    def __str__(self):
        return (f"{self.path}:{self.line}: {self.severity}: "
                f"{self.rule}: {self.excerpt}")


# ------------------------------------------------------------ dictionary

class Dictionary:
    """Project dictionary: registered terms, prohibited terms, homes.

    Parses markdown tables. A table under a heading that contains
    'prohibit' registers prohibited terms (first cell, comma-separated
    entries allowed, backticks stripped). Every other table whose
    header first cell is 'Term' registers terms (first cell; bold and
    backticks stripped). Backticked identifiers inside a term cell are
    also registered as allowed forms. A term cell may hold several
    comma-separated names only in the prohibited table.
    """

    def __init__(self):
        self.terms = {}          # lower term -> original term
        self.term_words = set()  # every word of every registered term
        self.prohibited = {}     # lower name -> original name
        self.homes = set()       # home short names named in tables

    @classmethod
    def load(cls, path):
        d = cls()
        section = ""
        in_table = False
        with open(path, encoding="utf-8", errors="replace") as fh:
            for raw in fh:
                line = raw.rstrip("\n")
                m = HEADING.match(line)
                if m:
                    section = m.group(1).lower()
                    in_table = False
                    continue
                if not line.lstrip().startswith("|"):
                    in_table = False
                    continue
                cells = [c.strip() for c in
                         line.strip().strip("|").split("|")]
                if not cells or all(set(c) <= set("-: ") for c in cells):
                    continue
                if cells[0].lower() in ("term", "prohibited term"):
                    in_table = True
                    continue
                if not in_table:
                    continue
                first = cells[0]
                if "prohibit" in section:
                    for name in first.split(","):
                        name = name.strip().strip("`* ").strip()
                        if name:
                            d.prohibited[name.lower()] = name
                else:
                    for ident in CODE_SPAN.findall(first):
                        ident = ident.strip("`").strip()
                        if ident:
                            d.terms[ident.lower()] = ident
                    term = CODE_SPAN.sub("", first)
                    term = term.replace("**", "").strip(" `*")
                    if term:
                        d.terms[term.lower()] = term
                for cell in cells[1:]:
                    for home in re.findall(r"\b([A-Z][A-Za-z0-9]*)\s*\u00a7",
                                           cell):
                        d.homes.add(home)
                    if cell and " " not in cell and cell[0].isupper():
                        d.homes.add(cell)
        for term in d.terms:
            d.term_words.update(re.findall(r"[a-z]+", term))
        return d


# ------------------------------------------------------------ prose prep

def strip_notation(text):
    """Remove notation from a prose fragment; code span = one word."""
    text = MD_LINK.sub(lambda m: m.group(0).split("]")[0].lstrip("["), text)
    text = CODE_SPAN.sub(" X ", text)
    text = FORMULA_PAREN.sub(" X ", text)
    return text


def split_sentences(text):
    """Split prose into sentences. Decimals and section refs survive:
    a terminator must be followed by space + capital/digit/quote or end.
    """
    text = " ".join(text.split())
    if not text:
        return []
    parts = re.split(r"(?<=[.!?])\s+(?=[A-Z0-9\"'(\u201c])", text)
    return [p.strip() for p in parts if p.strip()]


def words_of(sentence):
    return WORD.findall(sentence)


def is_identifier(word):
    return ("_" in word or any(c.isdigit() for c in word) or
            (any(c.islower() for c in word) and
             any(c.isupper() for c in word[1:])))


# --------------------------------------------------------------- checker

class Checker:
    def __init__(self, dictionary, max_words=25, procedural_max=20,
                 adr_pattern=r"\bADR-\d+\b"):
        self.d = dictionary or Dictionary()
        self.max_words = max_words
        self.procedural_max = procedural_max
        self.provenance = PROVENANCE + [
            ("adr-id", re.compile(adr_pattern))]
        self.findings = []

    def add(self, path, line, severity, rule, excerpt):
        self.findings.append(Finding(path, line, severity, rule, excerpt))

    # -- one sentence of prose (notation already stripped) --
    def check_sentence(self, path, line, sentence, raw_sentence):
        ws = words_of(sentence)
        if not ws:
            return
        first = ws[0].lower()
        if first in IMPERATIVES:
            if len(ws) > self.procedural_max:
                self.add(path, line, "error", "procedural-too-long",
                         f"{len(ws)} words: {sentence}")
        elif len(ws) > self.max_words:
            self.add(path, line, "error", "sentence-too-long",
                     f"{len(ws)} words: {sentence}")
        if ";" in sentence:
            self.add(path, line, "error", "semicolon", sentence)
        if CONTRACTION.search(sentence):
            self.add(path, line, "error", "contraction", sentence)
        for name, pat in self.provenance:
            if pat.search(raw_sentence):
                self.add(path, line, "error", f"provenance-{name}",
                         sentence)
        # -ing verb forms (heuristic warning; registered -ing nouns and
        # plain -ing nouns are allowed)
        # Progressive / gerund-verb contexts only: auxiliary + -ing,
        # preposition + -ing verb phrase, sentence-initial -ing.
        # Adjectival/noun -ing ("causing instruction", "the encoding")
        # is not reliably separable and is not flagged.
        for i, w in enumerate(ws):
            lw = w.lower()
            prev = ws[i - 1].lower() if i else ""
            verb_ctx = prev in ("is", "are", "was", "were", "be", "been",
                                "while", "by", "before", "after",
                                "without", "keeps", "keep") or i == 0
            if (verb_ctx and lw.endswith("ing") and len(lw) > 4 and
                    lw not in ING_ALLOW and lw not in self.d.term_words and
                    not is_identifier(w)):
                self.add(path, line, "warning", "ing-form",
                         f"{w}: {sentence}")
        # noun clusters: 4+ consecutive capitalized words that are not a
        # registered term (heuristic warning)
        run = []
        for w in ws + [""]:
            if w[:1].isupper() and not is_identifier(w) and len(w) > 1:
                run.append(w)
            else:
                if len(run) >= 4 and \
                        " ".join(run).lower() not in self.d.terms:
                    self.add(path, line, "warning", "noun-cluster",
                             " ".join(run) + f": {sentence}")
                run = []

    def check_prohibited(self, path, line, raw_text):
        """Prohibited terms: raw text (code spans included), sentence
        scope decides prohibition-statement allowance."""
        if not self.d.prohibited:
            return
        for sentence in split_sentences(raw_text) or [raw_text]:
            for low, name in self.d.prohibited.items():
                if re.search(r"(?<![\w])" + re.escape(name) + r"(?![\w])",
                             sentence):
                    if not PROHIBITION_WORDS.search(sentence):
                        self.add(path, line, "error", "prohibited-term",
                                 f"{name}: {sentence}")

    def check_fragment(self, path, line, raw):
        """A paragraph, list item, or table cell."""
        self.check_prohibited(path, line, raw)
        if MD_LINK.search(raw) or SPEC_FILENAME.search(
                CODE_SPAN.sub("", raw)):
            self.add(path, line, "error", "spec-file-name", raw)
        prose = strip_notation(raw)
        raw_sentences = split_sentences(raw)
        sentences = split_sentences(prose)
        for i, s in enumerate(sentences):
            raw_s = raw_sentences[i] if i < len(raw_sentences) else s
            self.check_sentence(path, line, s, raw_s)
        return len(sentences)

    def check_file(self, path):
        with open(path, encoding="utf-8", errors="replace") as fh:
            lines = fh.read().splitlines()
        in_fence = False
        para, para_line = [], 0

        def flush_para():
            if para and para[0] == "\x00contents":
                para.clear()
            if para:
                n = self.check_fragment(path, para_line, " ".join(para))
                if n > 6:
                    self.add(path, para_line, "warning",
                             "paragraph-too-long", f"{n} sentences")
                para.clear()

        for lineno, raw in enumerate(lines, 1):
            line = raw.rstrip()
            if line.lstrip().startswith("```"):
                flush_para()
                in_fence = not in_fence
                continue
            if in_fence:
                continue
            if not line.strip():
                flush_para()
                continue
            if HEADING.match(line):
                flush_para()
                self.check_prohibited(path, lineno, line)
                for name, pat in self.provenance:
                    if pat.search(line):
                        self.add(path, lineno, "error",
                                 f"provenance-{name}", line)
                continue
            if line.lstrip().startswith("|"):
                flush_para()
                cells = [c.strip() for c in
                         line.strip().strip("|").split("|")]
                if all(set(c) <= set("-: ") for c in cells):
                    continue
                for cell in cells:
                    prose = strip_notation(cell)
                    ws = words_of(prose)
                    # notation cell: no terminator, mostly non-words
                    if ws and not re.search(r"[.!?]", prose) and \
                            len(ws) <= 3:
                        self.check_prohibited(path, lineno, cell)
                        continue
                    self.check_fragment(path, lineno, cell)
                continue
            m = re.match(r"\s*(?:[-*+]|\d+[.)])\s+(.*)$", line)
            if m:
                flush_para()
                self.check_fragment(path, lineno, m.group(1))
                continue
            if line.lstrip().startswith("**Contents:**"):
                flush_para()
                para.append("\x00contents")
                continue
            if para and para[0] == "\x00contents":
                continue
            if not para:
                para_line = lineno
            para.append(line.strip())
        flush_para()


# ------------------------------------------------------- refs and audit

def file_sections(path):
    secs = set()
    with open(path, encoding="utf-8", errors="replace") as fh:
        for line in fh:
            m = SECTION_HEADING.match(line)
            if m:
                secs.add(m.group(1))
    return secs


def short_name_map(paths, overrides):
    """Short name -> path. Sources, in order: --short-name overrides;
    title first token; parenthetical acronym in the title; filename
    stem parts. Ambiguous names are dropped (unknown, not guessed)."""
    cand = defaultdict(set)
    for path in paths:
        stem = os.path.basename(path)[:-3]
        if stem.endswith("_Spec"):
            stem = stem[:-len("_Spec")]
        if stem.endswith("_SubBlock"):
            stem = stem[:-len("_SubBlock")]
        # LSQv2_LoadUnit -> LoadUnit; BACv2_Block -> BACv2 (+Block,
        # dropped as ambiguous unless one file claims it);
        # LSQv2_Block -> Block and LSQv2
        parts = stem.split("_")
        names = {stem, parts[0], parts[-1]}
        if len(parts) > 1:
            names.add("_".join(parts[1:]))
        try:
            with open(path, encoding="utf-8", errors="replace") as fh:
                for line in fh:
                    if line.startswith("# "):
                        title = line[2:].strip()
                        names.add(title.split()[0].strip("`"))
                        m = re.search(r"\(([A-Za-z][A-Za-z0-9]*)\)", title)
                        if m:
                            names.add(m.group(1))
                        break
        except OSError:
            pass
        for n in names:
            if n and n[0].isupper():
                cand[n].add(path)
    result = {n: next(iter(ps)) for n, ps in cand.items() if len(ps) == 1}
    result.update(overrides)
    return result


def check_refs(checker, paths, overrides):
    names = short_name_map(paths, overrides)
    sections = {p: file_sections(p) for p in paths}
    for path in paths:
        with open(path, encoding="utf-8", errors="replace") as fh:
            for lineno, line in enumerate(fh, 1):
                if line.lstrip().startswith("```"):
                    continue
                for name, sec in REF.findall(line):
                    if name in ("Section",):
                        continue
                    target = names.get(name)
                    if target is None:
                        checker.add(path, lineno, "warning",
                                    "unknown-short-name",
                                    f"{name} \u00a7{sec}")
                    elif sec not in sections[target]:
                        checker.add(path, lineno, "error",
                                    "broken-reference",
                                    f"{name} \u00a7{sec} not in "
                                    f"{os.path.basename(target)}")
                # bare refs: strip named refs first
                rest = REF.sub("", line)
                for sec in BARE_REF.findall(rest):
                    if sec in sections[path]:
                        continue
                    if any(sec in secs for secs in sections.values()):
                        # bare ref to a section another file owns:
                        # ambiguous form, not a proven break
                        checker.add(path, lineno, "warning",
                                    "ambiguous-reference",
                                    f"\u00a7{sec} not in this file")
                    else:
                        checker.add(path, lineno, "error",
                                    "broken-reference",
                                    f"\u00a7{sec} not in this file")


def dictionary_audit(checker, paths):
    corpus = ""
    for path in paths:
        with open(path, encoding="utf-8", errors="replace") as fh:
            corpus += fh.read() + "\n"
    low = corpus.lower()
    for term_low, term in sorted(checker.d.terms.items()):
        if not re.search(r"(?<![\w])" + re.escape(term_low) + r"(?![\w])",
                         low):
            checker.add("(dictionary)", 0, "warning",
                        "dictionary-unused", term)
    # used-but-unregistered: capitalized multiword sequences that are
    # neither registered terms nor short names / headings words
    seen = Counter()
    for path in paths:
        with open(path, encoding="utf-8", errors="replace") as fh:
            for line in fh:
                if HEADING.match(line) or line.lstrip().startswith("|"):
                    continue
                prose = strip_notation(line)
                for m in re.finditer(
                        r"\b(?:[A-Z][a-z]+(?:\s+[A-Z][a-z]+)+)\b", prose):
                    phrase = m.group(0)
                    if phrase.lower() not in checker.d.terms:
                        seen[phrase] += 1
    for phrase, n in sorted(seen.items()):
        checker.add("(corpus)", 0, "warning",
                    "dictionary-unregistered", f"{phrase} x{n}")


# -------------------------------------------------------------- self-test

SELFTEST_DICT = """# Project Dictionary

## Terms

| Term | Part of speech | Meaning | Homes |
|---|---|---|---|
| coalescing | noun | The merging of flows. | Block |
| fetch target | noun | A byte span. | Block |
| Widget | noun | The neighbour block. | Block |

## Prohibited terms

| Prohibited term | Prohibition home |
|---|---|
| `oldQueue` | Block §5 |
"""

SELFTEST_CLEAN = """# Block — Widget Block Specification

All statements in this file are requirements. The queue accepts one
fetch target each cycle. Coalescing merges the flows of one uop.
No `oldQueue` exists. The head moves at the retire edge (Block §0).

## 0. Concepts

The Widget sends one request. The queue holds the request.
"""

SELFTEST_DIRTY = """# Block — Widget Block Specification

## 0. Concepts

The queue accepts the request; the head does not move. It doesn't
retire. The block is processing the request while waiting for data.
This sentence carries far too many words for one descriptive
statement in a spec file and it keeps going past every limit that
the writing rules state for one sentence here. Use the old form
because the design was formerly different (RULED 2026-01-01).
See other_spec.md for the old rule. The `oldQueue` holds entries.
Set the mode bit and then set every other control bit in the same
register before the first request of the new epoch can issue here.
"""


def self_test():
    failures = []
    with tempfile.TemporaryDirectory() as td:
        dpath = os.path.join(td, "PROJECT_DICTIONARY.md")
        clean = os.path.join(td, "Block_Spec.md")
        dirty = os.path.join(td, "Dirty_Spec.md")
        for p, text in ((dpath, SELFTEST_DICT), (clean, SELFTEST_CLEAN),
                        (dirty, SELFTEST_DIRTY)):
            with open(p, "w", encoding="utf-8") as fh:
                fh.write(text)
        dictionary = Dictionary.load(dpath)
        if "coalescing" not in dictionary.terms:
            failures.append("dictionary: coalescing not registered")
        if "oldqueue" not in dictionary.prohibited:
            failures.append("dictionary: oldQueue not prohibited")

        c = Checker(dictionary)
        c.check_file(clean)
        check_refs(c, [clean], {})
        errors = [f for f in c.findings if f.severity == "error"]
        if errors:
            failures.append(f"clean fixture errors: "
                            f"{[str(e) for e in errors]}")

        c = Checker(dictionary)
        c.check_file(dirty)
        rules = {f.rule for f in c.findings}
        for want in ("semicolon", "contraction", "sentence-too-long",
                     "procedural-too-long", "provenance-history",
                     "provenance-ruling-tag", "provenance-date",
                     "spec-file-name", "prohibited-term", "ing-form"):
            if want not in rules:
                failures.append(f"dirty fixture: {want} not caught "
                                f"(got {sorted(rules)})")
        # registered -ing noun allowed; unregistered -ing flagged
        ing = [f for f in c.findings if f.rule == "ing-form"]
        if any("coalescing" in f.excerpt.lower() for f in ing):
            failures.append("registered -ing noun flagged")
    if failures:
        for f in failures:
            print(f"self-test FAIL: {f}")
        return 1
    print("self-test: PASS (clean fixture clean, planted violations "
          "caught, dictionary allowance and prohibition scope hold)")
    return 0


# ------------------------------------------------------------------- main

def collect_paths(args):
    paths = []
    for a in args:
        if os.path.isdir(a):
            for root, _dirs, files in os.walk(a):
                for f in sorted(files):
                    if f.endswith(".md"):
                        paths.append(os.path.join(root, f))
        elif os.path.isfile(a):
            paths.append(a)
        else:
            raise OSError(f"no such path: {a}")
    return paths


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--dictionary", metavar="PATH",
                    help="project dictionary markdown")
    ap.add_argument("--max-words", type=int, default=25)
    ap.add_argument("--procedural-max", type=int, default=20)
    ap.add_argument("--check-refs", action="store_true")
    ap.add_argument("--dictionary-audit", action="store_true")
    ap.add_argument("--strict", action="store_true",
                    help="warnings also fail")
    ap.add_argument("--adr-pattern", default=r"\bADR-\d+\b",
                    help="regex for banned ADR identifiers")
    ap.add_argument("--short-name", action="append", default=[],
                    metavar="NAME=PATH",
                    help="reference short name override (repeatable)")
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("paths", nargs="*")
    args = ap.parse_args(argv)

    if args.self_test:
        return self_test()
    if not args.paths:
        ap.print_usage(sys.stderr)
        return 2
    try:
        dictionary = (Dictionary.load(args.dictionary)
                      if args.dictionary else Dictionary())
        paths = collect_paths(args.paths)
        overrides = {}
        for item in args.short_name:
            name, _, p = item.partition("=")
            if not p:
                print(f"bad --short-name: {item}", file=sys.stderr)
                return 2
            overrides[name] = p
            if p not in paths:
                paths.append(p)
        checker = Checker(dictionary, args.max_words,
                          args.procedural_max, args.adr_pattern)
        for path in paths:
            checker.check_file(path)
        if args.check_refs:
            check_refs(checker, paths, overrides)
        if args.dictionary_audit:
            if not args.dictionary:
                print("--dictionary-audit needs --dictionary",
                      file=sys.stderr)
                return 2
            dictionary_audit(checker, paths)
    except OSError as e:
        print(f"error: {e}", file=sys.stderr)
        return 2

    for f in checker.findings:
        print(f)
    counts = Counter((f.severity, f.rule) for f in checker.findings)
    errors = sum(n for (sev, _), n in counts.items() if sev == "error")
    warnings = sum(n for (sev, _), n in counts.items()
                   if sev == "warning")
    for (sev, rule), n in sorted(counts.items()):
        print(f"{sev} {rule}: {n}", file=sys.stderr)
    print(f"check_ste100: {len(paths)} files, {errors} errors, "
          f"{warnings} warnings", file=sys.stderr)
    if errors or (args.strict and warnings):
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
