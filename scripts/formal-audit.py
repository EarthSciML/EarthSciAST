#!/usr/bin/env python3
"""Audit gate for the Lean spec model in `formal/` (see `formal/README.md`).

The model's value rests on three things a passing `lake build` does not show:
that every normative clause of the spec is accounted for, that every claim the
registry makes about a clause is backed by a theorem whose type IS the claim,
and that no proof leans on an escape hatch (`sorry`, `native_decide`, a new
axiom). This script checks those three things.

Subcommands:

  inventory   Every inventory clause cites a section that exists exactly once,
              its quote occurs exactly once in the cited file and lies inside
              that section, and every `MUST` in the spec is covered by some
              clause's quote. `--source F --lines A-B` restricts the coverage
              report to one chunk (for whoever is writing that chunk).
              A clause whose rule the spec now leaves to Lean names the
              definitions instead of a quote (`lean`, formal/README.md).
  references  Every link from the spec files to a Lean file names a documented
              declaration of that file. With `--lean`, the built model must
              also hold it, in that module.
  registry    Every property names inventory clauses that exist (or, for the
              document source formats, which the spec does not define, the
              `defined_by` file under formal/ that does) and carries the
              fields its status requires. With `--lean`, each proven or refuted
              property's theorem is elaborated against its stated type and its
              axioms are listed.
  tokens      No escape-hatch token appears in any `.lean` file outside a
              registered verified checker.
  notation    The operator list of the document notation table
              (formal/Esm/Document/Notation.lean) is the operator set of spec §4.2.
  fixtures    Every expected output the model owns is what the built `esm-lean`
              computes now: the document source formats, the canonical form and
              number spelling, the determinism goldens, the closed-function
              scenarios and the inline-test goldens whose reference is Lean
              (OWNED_TIERS). A model change that moves one fails here until the
              tier is regenerated, and a changed value needs the user's
              agreement (formal/README.md). Needs `lake build`.
  all         All of the above, with `--lean`.

Exit status is 0 only if every requested check passes.
"""

import argparse
import bisect
import json
import os
import re
import subprocess
import sys
import tempfile
from collections import namedtuple
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FORMAL = ROOT / "formal"
INVENTORY_DIR = FORMAL / "inventory"
REGISTRY = FORMAL / "properties.json"
# One file per spec area, so parallel work on different areas never edits the same file.
REGISTRY_DIR = FORMAL / "properties"
QUESTIONS = FORMAL / "QUESTIONS.md"

SPEC_FILES = ("esm-spec.md", "CONFORMANCE_SPEC.md")
CLASSES = ("semantic", "later", "out_of_scope")
AREAS = (
    "closed_functions",
    "units",
    "scalar",
    "canonical",
    "round_trip",
    "determinism",
    "semiring",
    "arrays",
    "rewrite",
    "reactions",
    "flatten",
    "coupling",
    "events",
    "solver",
    "simulation",
    "data_sources",
    "diagnostics",
    "schema",
    "conformance_harness",
    "precision",
    "api",
    "other",
)
STATUSES = ("open", "proven", "refuted", "question")
ALLOWED_AXIOMS = {"propext", "Classical.choice", "Quot.sound"}
# A clause id is a dotted, lower-case slug: `spec.4.2.minmax-arity`.
ID_RE = re.compile(r"^(spec|conf)\.[0-9a-z.]+\.[a-z0-9][a-z0-9-]*$")
HEADING_RE = re.compile(r"^#{1,6}\s+(\d+(?:\.\d+)*[a-z]?)\.?\s")
FORBIDDEN_TOKENS = {
    "sorry": re.compile(r"\bsorry\b"),
    "admit": re.compile(r"\badmit\b"),
    "native_decide": re.compile(r"\bnative_decide\b|decide\s+\+native"),
    "skipKernelTC": re.compile(r"skipKernelTC"),
    "axiom declaration": re.compile(r"^\s*(private\s+)?axiom\s", re.M),
}


class Report:
    def __init__(self):
        self.errors = []

    def error(self, msg):
        self.errors.append(msg)

    def done(self, title):
        if self.errors:
            print(f"{title}: {len(self.errors)} error(s)")
            for e in self.errors:
                print(f"  - {e}")
            return False
        print(f"{title}: ok")
        return True


class SpecText:
    """A spec file with whitespace-normalized search and section lookup.

    Spec prose is hard-wrapped, so a quote copied from it may break where the
    file does not. Searching the whitespace-collapsed text, and mapping hits back
    to raw offsets, makes a quote's line breaks irrelevant.
    """

    def __init__(self, path):
        self.path = path
        self.raw = path.read_text(encoding="utf-8")
        norm, index = [], []
        prev_space = False
        for i, ch in enumerate(self.raw):
            if ch.isspace():
                if prev_space:
                    continue
                norm.append(" ")
                prev_space = True
            else:
                norm.append(ch)
                prev_space = False
            index.append(i)
        self.norm = "".join(norm)
        self.norm_to_raw = index
        self.line_starts = [0] + [m.end() for m in re.finditer("\n", self.raw)]
        # Section headings, in order: (raw offset, number).
        self.headings = []
        for m in re.finditer(r"^.*$", self.raw, re.M):
            h = HEADING_RE.match(m.group(0))
            if h:
                self.headings.append((m.start(), h.group(1)))
        self.heading_offsets = [o for o, _ in self.headings]
        self.heading_counts = {}
        for _, num in self.headings:
            self.heading_counts[num] = self.heading_counts.get(num, 0) + 1

    def find(self, quote):
        """Raw (start, end) of every occurrence of `quote`."""
        q = re.sub(r"\s+", " ", quote.strip())
        hits, start = [], 0
        while q:
            k = self.norm.find(q, start)
            if k < 0:
                break
            hits.append((self.norm_to_raw[k], self.norm_to_raw[k + len(q) - 1] + 1))
            start = k + 1
        return hits

    def section_at(self, offset):
        k = bisect.bisect_right(self.heading_offsets, offset) - 1
        return self.headings[k][1] if k >= 0 else None

    def line_of(self, offset):
        return bisect.bisect_right(self.line_starts, offset)

    def must_offsets(self):
        return [m.start() for m in re.finditer(r"\bMUST\b", self.raw)]


def load_json(path, report):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as e:
        report.error(f"{path.relative_to(ROOT)}: {e}")
        return None


def load_inventory(report):
    clauses = []
    for path in sorted(INVENTORY_DIR.glob("*.json")):
        doc = load_json(path, report)
        if doc is None:
            continue
        source = doc.get("source")
        if source not in SPEC_FILES:
            report.error(f"{path.name}: source must be one of {SPEC_FILES}, got {source!r}")
            continue
        for c in doc.get("clauses", []):
            clauses.append((path.name, source, c))
    return clauses


def check_inventory(args):
    report = Report()
    texts = {name: SpecText(ROOT / name) for name in SPEC_FILES}
    clauses = load_inventory(report)
    seen_ids = {}
    covered = {name: [] for name in SPEC_FILES}
    anchors = question_anchors()
    known = []
    for fname, source, c in clauses:
        where = f"{fname}:{c.get('id', '?')}"
        cid = c.get("id")
        if not isinstance(cid, str) or not ID_RE.match(cid):
            report.error(f"{where}: id must match {ID_RE.pattern}")
        elif cid in seen_ids:
            report.error(f"{where}: duplicate id (also in {seen_ids[cid]})")
        else:
            seen_ids[cid] = fname
        cls = c.get("class")
        if cls not in CLASSES:
            report.error(f"{where}: class must be one of {CLASSES}")
        if c.get("area") not in AREAS:
            report.error(f"{where}: area must be one of {AREAS}")
        if cls in ("semantic", "later") and not isinstance(c.get("phase"), int):
            report.error(f"{where}: a {cls} clause needs an integer phase")
        if not c.get("note"):
            report.error(f"{where}: note is required")
        quote = c.get("quote", "")
        if ("quote" in c) == ("lean" in c):
            report.error(f"{where}: needs exactly one of quote and lean")
        if "lean" in c:
            cite_errors, span = check_lean_clause(texts[source], source, c), None
        else:
            if "MUST" not in quote:
                report.error(f"{where}: quote must contain the clause's MUST")
            cite_errors, span = check_citation(texts[source], source, c.get("section"), quote)
        if span:
            covered[source].append(span)
        # A citation that fails because the SPEC is defective is recorded as a
        # pending question, not fixed by bending the citation. It stays known
        # until the spec is fixed; then the stale marker itself fails, so the
        # question gets closed in the same change.
        blocker = c.get("blocked_by")
        if blocker:
            if blocker not in anchors:
                report.error(f"{where}: blocked_by {blocker!r} is not a QUESTIONS.md anchor")
            elif cite_errors:
                known.append(f"{where} ({blocker}): {cite_errors[0]}")
            else:
                report.error(
                    f"{where}: blocked_by {blocker} is stale — the citation now resolves; "
                    "remove blocked_by and record the ruling in QUESTIONS.md"
                )
        else:
            for e in cite_errors:
                report.error(f"{where}: {e}")

    for source, text in texts.items():
        if args.source and source != args.source:
            continue
        lo, hi = 1, float("inf")
        if args.lines:
            a, b = args.lines.split("-")
            lo, hi = int(a), int(b)
        spans = covered[source]
        missing = []
        for off in text.must_offsets():
            line = text.line_of(off)
            if not lo <= line <= hi:
                continue
            if not any(s <= off < e for s, e in spans):
                missing.append(line)
        if missing:
            shown = ", ".join(str(x) for x in missing[:40])
            more = f" (+{len(missing) - 40} more)" if len(missing) > 40 else ""
            report.error(
                f"{source}: {len(missing)} MUST(s) not covered by any clause, at lines {shown}{more}"
            )
    counts = {}
    for _, _, c in clauses:
        counts[c.get("class")] = counts.get(c.get("class"), 0) + 1
    print(f"inventory: {len(clauses)} clauses {counts}")
    for k in known:
        print(f"  known spec defect: {k}")
    return report.done("inventory")


def check_section(text, source, section):
    n = text.heading_counts.get(section, 0)
    if n == 1:
        return []
    return [
        f"section {section!r} has {n} headings in {source}; a citation must resolve to exactly one"
    ]


def check_lean_clause(text, source, clause):
    """Errors in a clause whose rule Lean defines: its section must name each definition."""
    section = clause.get("section")
    errors = check_section(text, source, section)
    names = clause["lean"]
    if not isinstance(names, list) or not names:
        errors.append("lean must be a non-empty list of declaration names")
        names = []
    named = {ref.name for ref in lean_references(text)[0] if ref.section == section}
    for name in names:
        if name not in named:
            errors.append(f"section {section} of {source} has no Lean reference to {name}")
    old = clause.get("replaced_quote", "")
    if not old:
        errors.append("a lean clause keeps the sentence it replaced in replaced_quote")
    elif text.find(old):
        errors.append("replaced_quote is still in the spec: quote it, or remove it there")
    return errors


def check_citation(text, source, section, quote):
    """Errors in one clause's citation, and the raw span its quote covers."""
    errors = check_section(text, source, section)
    hits = text.find(quote)
    if len(hits) != 1:
        errors.append(f"quote occurs {len(hits)} times in {source}; needs exactly 1")
        return errors, None
    start, end = hits[0]
    actual = text.section_at(start)
    if actual != section:
        errors.append(f"quote is in section {actual} (line {text.line_of(start)}), not {section}")
    return errors, (start, end)


def load_registry(report):
    """`properties.json` (verified checkers) merged with every `properties/*.json`."""
    reg = {"properties": [], "verified_checkers": []}
    paths = ([REGISTRY] if REGISTRY.exists() else []) + sorted(REGISTRY_DIR.glob("*.json"))
    for path in paths:
        doc = load_json(path, report) or {}
        reg["properties"] += doc.get("properties", [])
        reg["verified_checkers"] += doc.get("verified_checkers", [])
    return reg


def question_anchors():
    if not QUESTIONS.exists():
        return set()
    return set(re.findall(r"^#{2,4}\s+(Q-[0-9]+)\b", QUESTIONS.read_text(encoding="utf-8"), re.M))


def check_registry(args):
    report = Report()
    clause_ids = {c.get("id") for _, _, c in load_inventory(Report())}
    reg = load_registry(report)
    anchors = question_anchors()
    seen = set()
    lean_checks = []
    for p in reg.get("properties", []):
        pid = p.get("id", "?")
        if pid in seen:
            report.error(f"{pid}: duplicate property id")
        seen.add(pid)
        for cid in p.get("clauses", []):
            if cid not in clause_ids:
                report.error(f"{pid}: cites unknown inventory clause {cid!r}")
        defined_by = p.get("defined_by")
        if defined_by is not None and not (
            isinstance(defined_by, str)
            and defined_by.startswith("formal/")
            and (ROOT / defined_by).is_file()
        ):
            report.error(f"{pid}: defined_by must name a file under formal/, got {defined_by!r}")
        if not p.get("clauses") and not defined_by:
            report.error(f"{pid}: must cite at least one inventory clause (or the defined_by file)")
        status = p.get("status")
        if status not in STATUSES:
            report.error(f"{pid}: status must be one of {STATUSES}")
            continue
        stmt = p.get("lean_statement", "")
        if status in ("proven", "refuted"):
            if not stmt:
                report.error(f"{pid}: a {status} property needs lean_statement")
            elif not re.search(r"[∀∃]|\bforall\b|\bexists\b", stmt) and not p.get("closed_ok"):
                report.error(
                    f"{pid}: lean_statement quantifies over nothing; a property about fixed "
                    "inputs is a test (set closed_ok with a reason if this is deliberate)"
                )
            if not p.get("theorem"):
                report.error(f"{pid}: a {status} property needs theorem")
            else:
                lean_checks.append((pid, status, stmt, p["theorem"]))
        if status == "refuted":
            repro = p.get("reproducer", "")
            if not repro or not ((ROOT / repro).exists() or repro.split("#")[-1] in anchors):
                report.error(
                    f"{pid}: a refuted property needs a reproducer: a path under the repo "
                    "or a QUESTIONS.md anchor (Q-n)"
                )
        if status == "question" and p.get("question") not in anchors:
            report.error(f"{pid}: question must name a QUESTIONS.md anchor (Q-n)")

    if args.lean and lean_checks:
        run_lean_checks(lean_checks, report)
    print(f"registry: {len(reg.get('properties', []))} properties")
    return report.done("registry")


def run_lean_file(name, lines):
    """Elaborate generated Lean source against the built model."""
    path = FORMAL / ".lake" / "audit" / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return subprocess.run(
        ["lake", "env", "lean", str(path)], cwd=FORMAL, capture_output=True, text=True
    )


def run_lean_checks(checks, report):
    """Elaborate each theorem against its registered type and list its axioms."""
    # A property about the adapter's own instance names an `Adapter.<Module>`
    # theorem; import that module too (`lake build` builds both libraries).
    adapters = sorted(
        {".".join(thm.split(".")[:2]) for *_, thm in checks if thm.startswith("Adapter.")}
    )
    lines = ["import Esm", *(f"import {module}" for module in adapters), ""]
    for pid, status, stmt, thm in checks:
        target = f"¬ ({stmt})" if status == "refuted" else f"({stmt})"
        lines.append(f"-- {pid}")
        lines.append(f"example : {target} := @{thm}")
        lines.append(f"#print axioms {thm}")
    proc = run_lean_file("Audit.lean", lines)
    out = proc.stdout + proc.stderr
    if proc.returncode != 0:
        report.error("theorem/statement mismatch or missing theorem:\n" + out.strip())
        return
    # `#print axioms` output carries no source position, so pair each line with
    # its check by order. Names may contain primes or «» escapes, hence the greedy
    # match up to the fixed suffix.
    found = re.findall(
        r"^'(.*)' (?:depends on axioms: \[(.*)\]|does not depend on any axioms)$", out, re.M
    )
    if len(found) != len(checks):
        report.error(
            f"expected {len(checks)} `#print axioms` results, got {len(found)}:\n" + out.strip()
        )
        return
    for (pid, _, _, thm), (name, axioms) in zip(checks, found):
        extra = {a.strip() for a in axioms.split(",") if a.strip()} - ALLOWED_AXIOMS
        if extra:
            report.error(f"{pid}: {thm} depends on non-standard axioms {sorted(extra)}")


_IDENT_CHAR = re.compile(r"[\w'.!?»]")
_CHAR_LITERAL = re.compile(r"'(\\[^']+|[^'\\])'")
_RAW_STRING_OPEN = re.compile(r'r(#*)"')


def strip_comments_and_strings(text):
    """Replace Lean comments and string/char literals with spaces, keeping newlines.

    A single left-to-right scan, so a `--` inside a string, or a `/-` inside a
    line comment, is not mistaken for a comment opener; block comments nest.
    """
    out = []
    i, n = 0, len(text)

    def blank(s):
        out.append("".join(c if c == "\n" else " " for c in s))

    while i < n:
        if text.startswith("--", i):
            j = text.find("\n", i)
            j = n if j < 0 else j
            blank(text[i:j])
            i = j
        elif text.startswith("/-", i):
            depth, j = 1, i + 2
            while j < n and depth:
                if text.startswith("/-", j):
                    depth, j = depth + 1, j + 2
                elif text.startswith("-/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            blank(text[i:j])
            i = j
        elif (m := _RAW_STRING_OPEN.match(text, i)) and not (i and _IDENT_CHAR.match(text[i - 1])):
            # A raw string `r"…"` / `r#"…"#` has no escapes; it ends at the first
            # `"` followed by as many `#` as opened it.
            close = '"' + m.group(1)
            j = text.find(close, m.end())
            j = n if j < 0 else j + len(close)
            blank(text[i:j])
            i = j
        elif text[i] == '"':
            j = i + 1
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            blank(text[i : j + 1])
            i = j + 1
        elif (
            text[i] == "'"
            and not (i and _IDENT_CHAR.match(text[i - 1]))
            and (m := _CHAR_LITERAL.match(text, i))
        ):
            # A prime after an identifier character (`h'`) is part of the name.
            blank(m.group(0))
            i = m.end()
        else:
            out.append(text[i])
            i += 1
    return "".join(out)


# A spec section hands its rules to Lean under this line, in bullets that open
# with links such as [`Esm.Units.table`](formal/Esm/Units/Registry.lean).
LEAN_MARKER = "**Normative definition (Lean).**"
LEAN_LINK_RE = re.compile(r"\[([^\]\n]*)\]\(([^)\s]*formal/[^)\s]*\.lean[^)\s]*)\)")
LEAN_BULLET_RE = re.compile(r"^- \[`[^`]+`\]\([^)\s]+\)(?:,\s+\[`[^`]+`\]\([^)\s]+\))*:\s", re.M)
LEAN_SCOPE_RE = re.compile(
    r"^(?:noncomputable )?(namespace|section|mutual|end)\b[ \t]*([^\s]*)", re.M
)
LEAN_DECL_RE = re.compile(
    r"^(?:@\[[^\]]*\]\s*)*((?:(?:private|protected|noncomputable|partial|unsafe)\s+)*)"
    r"(?:def|abbrev|theorem|lemma|structure|inductive|class|instance|opaque)\s+([^\s:({\[]+)",
    re.M,
)
LeanReference = namedtuple("LeanReference", "name path section line")


def lean_references(text):
    """Every Lean reference in one spec file, and the errors in how they are written."""
    refs, errors = [], []
    where = text.path.name
    bullets = [
        (
            m.start(),
            m.end() + len(re.split(r"\n(?=- |\s*\n|#)", text.raw[m.end() :], maxsplit=1)[0]),
        )
        for m in LEAN_BULLET_RE.finditer(text.raw)
    ]
    markers = {}
    for m in re.finditer(r"^" + re.escape(LEAN_MARKER), text.raw, re.M):
        markers.setdefault(text.section_at(m.start()), m.start())
    for m in LEAN_LINK_RE.finditer(text.raw):
        label, target = m.groups()
        line, section = text.line_of(m.start()), text.section_at(m.start())
        at = f"{where}:{line}"
        if not re.fullmatch(r"`[^`]+`", label):
            errors.append(f"{at}: the link to {target} must be labelled with a declaration name")
            continue
        if not re.fullmatch(r"formal/[\w/]+\.lean", target):
            errors.append(f"{at}: {target} must be a plain path formal/….lean, without an anchor")
            continue
        if markers.get(section, m.start()) >= m.start() or not any(
            a <= m.start() < b for a, b in bullets
        ):
            errors.append(f"{at}: {label} must be in a bullet under {LEAN_MARKER!r}")
        refs.append(LeanReference(label.strip("`"), target, section, line))
    for section, offset in markers.items():
        if not any(r.section == section for r in refs):
            errors.append(f"{where}:{text.line_of(offset)}: {LEAN_MARKER!r} names no definition")
    return refs, errors


def lean_declarations(source):
    """The public declarations of a Lean source text: full name -> has a doc comment."""
    # Stripping keeps every offset, so a position in `code` is one in `source`.
    code = strip_comments_and_strings(source)
    events = [(m.start(), "scope", m) for m in LEAN_SCOPE_RE.finditer(code)]
    events += [(m.start(), "decl", m) for m in LEAN_DECL_RE.finditer(code)]
    scopes, found = [], {}
    for start, kind, m in sorted(events, key=lambda e: e[0]):
        if kind == "scope":
            word, name = m.groups()
            if word != "end":
                scopes.append(name if word == "namespace" else "")
            elif scopes:
                scopes.pop()
            continue
        modifiers, name = m.groups()
        if "private" in modifiers.split():
            continue
        if name.startswith("_root_."):
            full = name.removeprefix("_root_.")
        else:
            full = ".".join([s for s in scopes if s] + [name])
        before = len(code[:start].rstrip())
        found[full] = source[before:start].rstrip().endswith("-/") and "/--" in source[before:start]
    return found


def check_references(args):
    report = Report()
    refs, declared = [], {}
    for name in SPEC_FILES:
        found, errors = lean_references(SpecText(ROOT / name))
        refs += [(name, ref) for ref in found]
        for e in errors:
            report.error(e)
    for spec, ref in refs:
        at = f"{spec}:{ref.line} (§{ref.section})"
        path = ROOT / ref.path
        if ref.path not in declared:
            declared[ref.path] = (
                lean_declarations(path.read_text(encoding="utf-8")) if path.is_file() else None
            )
        names = declared[ref.path]
        if names is None:
            report.error(f"{at}: no file {ref.path}")
        elif ref.name not in names:
            report.error(f"{at}: {ref.path} declares no public {ref.name}")
        elif not names[ref.name]:
            report.error(f"{at}: {ref.name} has no doc comment; a specification needs one")
    if args.lean and refs and not report.errors:
        run_lean_references(refs, report)
    print(f"references: {len(refs)} from the spec to Lean")
    return report.done("references")


def run_lean_references(refs, report):
    """Look each referenced declaration up in the built model."""
    wanted = sorted(
        {
            (ref.name, ref.path.removeprefix("formal/").removesuffix(".lean").replace("/", "."))
            for _, ref in refs
        }
    )
    imports = sorted({module for _, module in wanted})
    lines = ["import Lean", *(f"import {module}" for module in imports), ""]
    lines += ["open Lean in", "run_cmd do", "  let env ← getEnv"]
    for name, module in wanted:
        lines += [
            f"  unless (env.getModuleIdxFor? `{name}).map (env.header.moduleNames[·]!)"
            f" == some `{module} do",
            f'    logError "the built {module} has no {name}"',
            f"  if (← findDocString? env `{name}).isNone then",
            f'    logError "{name} has no doc comment"',
        ]
    proc = run_lean_file("References.lean", lines)
    if proc.returncode != 0:
        report.error("Lean references:\n" + (proc.stdout + proc.stderr).strip())


def check_tokens(args):
    report = Report()
    reg = load_registry(Report())
    allowed = {str(FORMAL / f) for f in reg.get("verified_checkers", [])}
    for path in sorted(FORMAL.rglob("*.lean")):
        if ".lake" in path.parts:
            continue
        text = path.read_text(encoding="utf-8")
        # Comments and string literals may mention a token; blank them out.
        code = strip_comments_and_strings(text)
        for name, rx in FORBIDDEN_TOKENS.items():
            if name == "native_decide" and str(path) in allowed:
                continue
            for m in rx.finditer(code):
                line = code.count("\n", 0, m.start()) + 1
                report.error(f"{path.relative_to(ROOT)}: {name} (near stripped line {line})")
    return report.done("tokens")


NOTATION = FORMAL / "Esm" / "Document" / "Notation.lean"
# Operators the notation table covers that no §4.2 `Op` table lists:
# `apply_expression_template` is defined in §9.6.4.
NOTATION_EXTRA_OPS = {"apply_operator"}


def spec_core_ops(report):
    """The operator names in the `Op` tables of spec §4.2, and its Elementary
    Functions list. The Removed-ops table is headed `Removed`, so it is skipped."""
    lines = (ROOT / "esm-spec.md").read_text(encoding="utf-8").split("\n")
    try:
        start = next(i for i, line in enumerate(lines) if line.startswith("### 4.2 "))
    except StopIteration:
        report.error("esm-spec.md: no `### 4.2 ` heading")
        return set()
    end = next((i for i in range(start + 1, len(lines)) if lines[i].startswith("### ")), len(lines))
    ops, in_op_table = set(), False
    for i in range(start, end):
        line = lines[i]
        if line.startswith("|"):
            first = line.strip().strip("|").split("|")[0].strip()
            if first == "Op":
                in_op_table = True
            elif in_op_table and not set(first) <= set("-: "):
                ops.update(re.findall(r"`([^`]+)`", first))
        else:
            in_op_table = False
        if line.startswith("#### Elementary Functions"):
            j = i + 1
            while j < end and not lines[j].strip():
                j += 1
            ops.update(re.findall(r"`([^`]+)`", lines[j]))
    if not ops:
        report.error("esm-spec.md §4.2: no operator found; did the table layout change?")
    return ops


def check_notation(args):
    """`coreOpNames` in Notation.lean is the §4.2 operator set, so the Lean theorem
    `coreOps_covers` (every name has a notation row) covers the spec."""
    report = Report()
    text = NOTATION.read_text(encoding="utf-8")
    m = re.search(r"def coreOpNames : List String := \[(.*?)\]", text, re.S)
    if not m:
        report.error(f"{NOTATION.relative_to(ROOT)}: no `def coreOpNames` list")
        return report.done("notation")
    lean = set(re.findall(r'"([^"]*)"', m.group(1)))
    spec = spec_core_ops(report) | NOTATION_EXTRA_OPS
    for op in sorted(spec - lean):
        report.error(
            f"spec §4.2 operator `{op}` is missing from coreOpNames (and needs a notation row)"
        )
    for op in sorted(lean - spec):
        report.error(f"coreOpNames has `{op}`, which no spec §4.2 operator table lists")
    return report.done("notation")


SCRIPTS = ROOT / "scripts"
ESM_LEAN = FORMAL / ".lake" / "build" / "bin" / "esm-lean"
INLINE_RUNNER = SCRIPTS / "run-inline-tests-conformance.py"
# Tier -> the command that recomputes its expected outputs with `esm-lean` and
# exits nonzero when a committed one differs.
OWNED_TIERS = {
    "document formats, canonical documents": (
        SCRIPTS / "gen-document-format-fixtures.py",
        "--check",
    ),
    "canonical expressions": (SCRIPTS / "run-canonical-lean.py",),
    "determinism": (SCRIPTS / "run-determinism-conformance.py", "--bindings", "lean"),
    "closed functions": (SCRIPTS / "run-closed-functions-lean.py", "--no-build"),
    **{
        tier: (
            INLINE_RUNNER,
            "--manifest",
            ROOT / "tests" / "conformance" / tier / "manifest.json",
            *("--bindings", "lean", "--compiler", "interpreter"),
        )
        for tier in (
            "interp_templates",
            "datetime_templates",
            "relational_templates",
            "geometry_templates",
        )
    },
}


def check_fixtures(args):
    """The expected outputs the model owns match what the built `esm-lean` computes."""
    report = Report()
    env = {
        **os.environ,
        "EARTHSCI_DETERMINISM_ADAPTER_LEAN": f"{ESM_LEAN} determinism",
        "EARTHSCI_INLINE_TESTS_ADAPTER_LEAN": f"{sys.executable} {SCRIPTS / 'run-lean-inline-tests.py'}",
    }

    def recompute(tier):
        command = OWNED_TIERS[tier]
        if command[0] == INLINE_RUNNER:
            command = (*command, "--output", Path(directory) / f"{tier}.json")
        return subprocess.run(
            [sys.executable, *map(str, command)], capture_output=True, text=True, env=env, cwd=ROOT
        )

    with tempfile.TemporaryDirectory() as directory, ThreadPoolExecutor() as pool:
        for tier, proc in zip(OWNED_TIERS, pool.map(recompute, OWNED_TIERS), strict=True):
            out = (proc.stdout + proc.stderr).strip()
            if proc.returncode:
                report.error(f"{tier}: the committed outputs are not what esm-lean gives:\n{out}")
            else:
                print(f"{tier}: {out.splitlines()[-1] if len(OWNED_TIERS[tier]) < 4 else 'OK'}")
    return report.done("fixtures")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    inv = sub.add_parser("inventory")
    inv.add_argument("--source", choices=SPEC_FILES)
    inv.add_argument("--lines", help="restrict MUST coverage to lines A-B of --source")
    reg = sub.add_parser("registry")
    reg.add_argument("--lean", action="store_true", help="elaborate theorems against statements")
    ref = sub.add_parser("references")
    ref.add_argument("--lean", action="store_true", help="also look each name up in the build")
    sub.add_parser("tokens")
    sub.add_parser("notation")
    sub.add_parser("fixtures")
    sub.add_parser("all")
    args = ap.parse_args()
    if args.cmd == "inventory":
        ok = check_inventory(args)
    elif args.cmd == "registry":
        ok = check_registry(args)
    elif args.cmd == "references":
        ok = check_references(args)
    elif args.cmd == "tokens":
        ok = check_tokens(args)
    elif args.cmd == "notation":
        ok = check_notation(args)
    elif args.cmd == "fixtures":
        ok = check_fixtures(args)
    else:
        args.source = args.lines = None
        args.lean = True
        ok = all(
            [
                check_tokens(args),
                check_notation(args),
                check_inventory(args),
                check_references(args),
                check_registry(args),
                check_fixtures(args),
            ]
        )
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
