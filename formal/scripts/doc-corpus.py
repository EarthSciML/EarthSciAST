#!/usr/bin/env python3
"""Whole-corpus check of the document source formats, through the Lean model.

For every `.esm` file under `tests/` that is a JSON object (the robustness, security and
malformed-JSON fixtures that are not JSON at all are skipped and counted):

* the Markdown round trip: `esm-lean print-md` of the document's canonical form
  (`esm-lean canon`, the form the printers take), then `esm-lean parse-md` on the
  printed text, must give that canonical form again;
* the same for Typst (`print-typ`, `parse-typ`);
* with `--typst`: every printed `.typ` must compile, with the repository's `esm` Typst
  package (`typst/packages`, passed as `--package-path`);
* with `--katex`: every math piece of every printed `.md` must render in KaTeX
  (`katex-check.cjs`, which needs the `katex` npm package).

`esm-lean doc-round-trip` runs the five Lean commands in one process per document.
Exits non-zero on any failure, listing the first few of each kind.

Usage (from the repository root, after `lake build` in formal/):

    python3 formal/scripts/doc-corpus.py [--typst PATH] [--katex] [--jobs N] [--keep DIR]
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
BINARY = ROOT / "formal" / ".lake" / "build" / "bin" / "esm-lean"
PACKAGES = ROOT / "typst" / "packages"
KATEX_CHECK = Path(__file__).resolve().parent / "katex-check.cjs"


def corpus():
    """The JSON-object `.esm` files under tests/, and the count of those skipped.

    This is the corpus of the cross-binding gate too (scripts/run-document-format-gate.py
    imports it), so the Lean round trip and the gate always cover the same documents."""
    files, skipped = [], 0
    for f in sorted((ROOT / "tests").rglob("*.esm")):
        try:
            doc = json.loads(f.read_text(encoding="utf-8"))
        except (ValueError, UnicodeDecodeError):
            skipped += 1
            continue
        if isinstance(doc, dict):
            files.append(f)
        else:
            skipped += 1
    return files, skipped


def doc_id(src):
    """A corpus document's identity: its path under tests/, `/` as `__`, without `.esm`."""
    return src.relative_to(ROOT / "tests").as_posix().replace("/", "__")[: -len(".esm")]


def run(binary, mode, *paths):
    """One `esm-lean` call: (exit code, stdout bytes, stderr text). The output is kept as
    bytes: it is the reference text, compared byte for byte, so it is never decoded with
    the locale's encoding or put through newline translation."""
    p = subprocess.run([str(binary), mode, *map(str, paths)], capture_output=True)
    return p.returncode, p.stdout, p.stderr.decode("utf-8", "replace").strip()


def check_one(binary, src, out_dir, typst):
    """Return (failure pairs, whether Typst compiled successfully)."""
    stem = out_dir / doc_id(src)
    rc, stdout, err = run(binary, "doc-round-trip", src, stem)
    fails = []
    if rc != 0:
        fails.append(("round trip", f"{src}: {err}"))
    if typst and (rc == 0 or (rc == 1 and stdout == b"typst-round-trip-ok\n")):
        p = subprocess.run(
            [
                typst,
                "compile",
                "--package-path",
                str(PACKAGES),
                "-f",
                "pdf",
                f"{stem}.typ",
                os.devnull,
            ],
            capture_output=True,
            text=True,
        )
        if p.returncode != 0:
            fails.append(("typst compile", f"{src}: {p.stderr.strip()[:600]}"))
        return fails, p.returncode == 0
    return fails, False


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--binary", default=str(BINARY), help="the esm-lean executable")
    ap.add_argument("--typst", help="compile every printed .typ with this typst executable")
    ap.add_argument(
        "--katex", action="store_true", help="render every printed .md's math with KaTeX"
    )
    ap.add_argument("--jobs", type=int, default=os.cpu_count() or 1)
    ap.add_argument("--keep", help="write the printed files here (default: a temporary directory)")
    args = ap.parse_args()

    files, skipped = corpus()
    out_dir = Path(args.keep) if args.keep else Path(tempfile.mkdtemp(prefix="esm-doc-corpus-"))
    out_dir.mkdir(parents=True, exist_ok=True)
    try:
        def check(src):
            return check_one(args.binary, src, out_dir, args.typst)

        # Every document imports esm. Let one Typst process unpack its dependencies
        # before parallel compiles can race to populate a cold package cache.
        pending = iter(files)
        fails = []
        if args.typst:
            for src in pending:
                failures, compiled = check(src)
                fails.extend(failures)
                if compiled:
                    break
        with ThreadPoolExecutor(args.jobs) as pool:
            for failures, _ in pool.map(check, pending):
                fails.extend(failures)
        if args.katex:
            p = subprocess.run(
                ["node", str(KATEX_CHECK), str(out_dir)], capture_output=True, text=True
            )
            print(p.stdout.strip())
            if p.returncode != 0:
                fails.append(("katex", p.stderr.strip()[:4000]))
    finally:
        if not args.keep:
            shutil.rmtree(out_dir, ignore_errors=True)

    checks = "Markdown and Typst round trips" + (", Typst compile" if args.typst else "")
    print(
        f"{len(files)} documents ({skipped} files under tests/ are not JSON objects and are skipped): {checks}"
    )
    if not fails:
        print("all pass")
        return 0
    by_kind = {}
    for kind, msg in fails:
        by_kind.setdefault(kind, []).append(msg)
    for kind, msgs in sorted(by_kind.items()):
        print(f"\n{kind}: {len(msgs)} failure(s)")
        for m in msgs[:10]:
            print("  " + m)
    return 1


if __name__ == "__main__":
    sys.exit(main())
