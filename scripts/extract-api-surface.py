#!/usr/bin/env python3
"""Mechanically extract the declared public surface of every EarthSciAST binding.

    python3 scripts/extract-api-surface.py            # print the raw surfaces

`scripts/gen-api-surface.py` builds the cross-binding manifest from this, and
`scripts/check-api-surface.py` compares a branch's surface with its base's. It
reads source text only, so it needs no binding installed (Go's walk needs the
`go` command).

Extraction points, one per binding, each the binding's single declaration of
"this is public":

  Julia       the `export` block of `pkg/EarthSciAST.jl/src/EarthSciAST.jl`
  TypeScript  the named re-exports of `pkg/earthsci-ast-ts/src/index.ts`
  Python      `__all__` of `pkg/earthsci-ast-py/src/earthsci_ast/__init__.py`
  Rust        the root `pub use` / `pub const` / `pub mod` of `pkg/earthsci-ast-rs/src/lib.rs`
  Go          package-level exported identifiers of `pkg/earthsci-ast-go/pkg/esm`
"""

from __future__ import annotations

import argparse
import ast
from collections import Counter
import json
import os
import re
import subprocess

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

BINDINGS = ("julia", "typescript", "python", "rust", "go")

# Every binding exports well over this many names.
MIN_NAMES = 100


def _strip_line_comments(text: str, marker: str) -> str:
    out = []
    for line in text.splitlines():
        i = line.find(marker)
        if i >= 0:
            line = line[:i]
        out.append(line)
    return "\n".join(out)


# --------------------------------------------------------------------------
# Julia — the `export` block
# --------------------------------------------------------------------------
def extract_julia(root: str = ROOT) -> list[str]:
    src = open(os.path.join(root, "pkg/EarthSciAST.jl/src/EarthSciAST.jl")).read()
    m = re.search(r"^export\b", src, re.M)
    if not m:
        raise SystemExit("EarthSciAST.jl: no `export` block found")
    lines = []
    for line in src[m.end() :].splitlines():
        s = line.strip()
        # The block runs until the next top-level construct (docstring / function / end).
        if s.startswith('"""') or s.startswith("function ") or s.startswith("end "):
            break
        lines.append(line)
    body = _strip_line_comments("\n".join(lines), "#")
    names = [n for n in re.split(r"[,\s]+", body) if n]
    bad = [n for n in names if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_!]*", n)]
    if bad:
        raise SystemExit(f"EarthSciAST.jl: unparsable export tokens {bad}")
    return sorted(set(names))


# --------------------------------------------------------------------------
# TypeScript — the named re-exports of index.ts
# --------------------------------------------------------------------------
def _extract_ts_index(path: str) -> dict:
    src = open(path).read()
    src = re.sub(r"/\*.*?\*/", "", src, flags=re.S)
    src = _strip_line_comments(src, "//")
    values: set[str] = set()
    types: set[str] = set()
    stars: set[str] = set()
    for m in re.finditer(r"export\s+(type\s+)?\{([^}]*)\}\s*from\s*'([^']+)'", src, re.S):
        default_bucket = types if m.group(1) else values
        for item in m.group(2).split(","):
            item = item.strip()
            if not item:
                continue
            bucket = default_bucket
            if item.startswith("type "):
                item, bucket = item[5:].strip(), types
            alias = re.match(r"\S+\s+as\s+(\S+)$", item)
            if alias:
                item = alias.group(1)
            bucket.add(item)
    for m in re.finditer(r"export\s+\*\s+from\s*'([^']+)'", src):
        stars.add(m.group(1))
    return {"values": sorted(values), "types": sorted(types), "star_reexports": sorted(stars)}


def extract_typescript(root: str = ROOT) -> dict:
    return _extract_ts_index(os.path.join(root, "pkg/earthsci-ast-ts/src/index.ts"))


# --------------------------------------------------------------------------
# Python — __all__
# --------------------------------------------------------------------------
def extract_python(root: str = ROOT) -> list[str]:
    # The conditional `__all__.extend([...])` tiers are literal lists too.
    src = open(os.path.join(root, "pkg/earthsci-ast-py/src/earthsci_ast/__init__.py")).read()
    names: set[str] = set()
    for node in ast.walk(ast.parse(src)):
        if isinstance(node, ast.Assign) and any(
            isinstance(t, ast.Name) and t.id == "__all__" for t in node.targets
        ):
            names.update(ast.literal_eval(node.value))
        elif (
            isinstance(node, ast.Call)
            and isinstance(node.func, ast.Attribute)
            and node.func.attr == "extend"
            and isinstance(node.func.value, ast.Name)
            and node.func.value.id == "__all__"
        ):
            names.update(ast.literal_eval(node.args[0]))
    return sorted(names)


# --------------------------------------------------------------------------
# Rust — root re-exports. `cargo public-api` needs a nightly toolchain and is
# not installed in this repo's environment, so this is the vendored equivalent:
# the crate root is the only place `earthsci_ast::<name>` can come from, so
# parsing its `pub use` / `pub const` / `pub mod` is exact for the root path.
# --------------------------------------------------------------------------
def extract_rust(root: str = ROOT) -> dict:
    src = open(os.path.join(root, "pkg/earthsci-ast-rs/src/lib.rs")).read()
    src = re.sub(r"//[!/].*", "", src)
    src = _strip_line_comments(src, "//")
    reexports: dict[str, str] = {}
    for m in re.finditer(
        r"pub\s+use\s+([A-Za-z0-9_]+(?:::[A-Za-z0-9_]+)*)::\{([^}]*)\}\s*;", src, re.S
    ):
        for item in m.group(2).split(","):
            item = item.strip()
            if not item:
                continue
            item = re.sub(r"^\S+\s+as\s+(\S+)$", r"\1", item)
            reexports[item] = m.group(1)
    for m in re.finditer(r"pub\s+use\s+([A-Za-z0-9_]+)::([A-Za-z0-9_]+)\s*;", src):
        reexports[m.group(2)] = m.group(1)
    modules = sorted(re.findall(r"^\s*pub\s+mod\s+([A-Za-z0-9_]+)\s*;", src, re.M))
    consts = sorted(re.findall(r"pub\s+const\s+([A-Za-z0-9_]+)\s*:", src))
    return {
        "reexports": dict(sorted(reexports.items())),
        "modules": modules,
        "consts": consts,
    }


# --------------------------------------------------------------------------
# Go — package-level exported identifiers of package `esm`
# --------------------------------------------------------------------------
_GO_WALKER = r"""
package main

import (
	"encoding/json"
	"fmt"
	"go/ast"
	"go/parser"
	"go/token"
	"os"
	"sort"
	"strings"
)

type sym struct {
	Name string `json:"name"`
	Kind string `json:"kind"`
}

func main() {
	fset := token.NewFileSet()
	pkgs, err := parser.ParseDir(fset, os.Args[1], func(fi os.FileInfo) bool {
		return !strings.HasSuffix(fi.Name(), "_test.go")
	}, 0)
	if err != nil {
		panic(err)
	}
	var syms []sym
	for _, p := range pkgs {
		if strings.HasSuffix(p.Name, "_test") {
			continue
		}
		for _, f := range p.Files {
			for _, decl := range f.Decls {
				switch d := decl.(type) {
				case *ast.FuncDecl:
					if !d.Name.IsExported() || d.Recv != nil {
						continue // methods belong to their receiver type's entry
					}
					syms = append(syms, sym{d.Name.Name, "func"})
				case *ast.GenDecl:
					for _, spec := range d.Specs {
						switch s := spec.(type) {
						case *ast.TypeSpec:
							if s.Name.IsExported() {
								syms = append(syms, sym{s.Name.Name, "type"})
							}
						case *ast.ValueSpec:
							for _, n := range s.Names {
								if !n.IsExported() {
									continue
								}
								k := "var"
								if d.Tok == token.CONST {
									k = "const"
								}
								syms = append(syms, sym{n.Name, k})
							}
						}
					}
				}
			}
		}
	}
	sort.Slice(syms, func(i, j int) bool {
		if syms[i].Name == syms[j].Name {
			return syms[i].Kind < syms[j].Kind
		}
		return syms[i].Name < syms[j].Name
	})
	b, _ := json.Marshal(syms)
	fmt.Println(string(b))
}
"""


def extract_go(root: str = ROOT) -> list[dict]:
    import tempfile

    pkg = os.path.join(root, "pkg/earthsci-ast-go/pkg/esm")
    with tempfile.TemporaryDirectory() as tmp:
        open(os.path.join(tmp, "main.go"), "w").write(_GO_WALKER)
        open(os.path.join(tmp, "go.mod"), "w").write("module apiwalk\n\ngo 1.22\n")
        proc = subprocess.run(["go", "run", ".", pkg], cwd=tmp, capture_output=True, text=True)
    if proc.returncode != 0:
        raise SystemExit("go surface walk failed:\n" + proc.stderr[-3000:])
    return json.loads(proc.stdout)


def extract_all(root: str = ROOT) -> dict:
    surfaces = {
        "julia": extract_julia(root),
        "typescript": extract_typescript(root),
        "python": extract_python(root),
        "rust": extract_rust(root),
        "go": extract_go(root),
    }
    # An extractor that stops matching would make every later comparison pass.
    for binding, names in live_names(surfaces).items():
        if len(names) < MIN_NAMES:
            raise SystemExit(
                f"[{binding}] only {len(names)} exports found; is its extractor broken?"
            )
    return surfaces


def manifest_counts(symbols: list[dict]) -> dict:
    by_binding = dict.fromkeys(BINDINGS, 0)
    by_tier = Counter(symbol["tier"] for symbol in symbols)
    for symbol in symbols:
        for binding, spelling in symbol["bindings"].items():
            by_binding[binding] += 1 if isinstance(spelling, str) else len(spelling)
    return {
        "symbols": len(symbols),
        "by_binding": by_binding,
        "by_tier": dict(sorted(by_tier.items())),
    }


def live_names(surfaces: dict) -> dict[str, set[str]]:
    ts = surfaces["typescript"]
    rs = surfaces["rust"]
    return {
        "julia": set(surfaces["julia"]),
        "typescript": set(ts["values"]) | set(ts["types"]),
        "python": set(surfaces["python"]),
        "rust": set(rs["reexports"]) | set(rs["consts"]),
        "go": {s["name"] for s in surfaces["go"]},
    }


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--binding", choices=BINDINGS, help="print one binding only")
    args = ap.parse_args()
    surfaces = extract_all()
    print(
        json.dumps(surfaces[args.binding] if args.binding else surfaces, indent=1, sort_keys=True)
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
