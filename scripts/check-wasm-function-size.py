#!/usr/bin/env python3
"""Refuse a wasm module that holds a function too large for a JavaScript engine.

V8's baseline compiler records the state of every local at every branch, so
the memory it needs to compile one function grows with the product of the
function's locals and its code size. An unoptimized build that inlines a whole
family of kernels into one function can take more memory than the machine has,
which looks like a runner that dies while a small test runs. This check reads
the module itself, so it fails on any machine, and names the function.

Usage: check-wasm-function-size.py MODULE.wasm...
"""

from __future__ import annotations

import sys
from pathlib import Path

# The most locals times code bytes one function may have.
MAX_LOCALS_TIMES_BYTES = 10_000_000_000

CUSTOM, IMPORT, CODE = 0, 2, 10


class Reader:
    """A cursor over a module's bytes."""

    def __init__(self, data: bytes, at: int = 0) -> None:
        self.data = data
        self.at = at

    def byte(self) -> int:
        self.at += 1
        return self.data[self.at - 1]

    def leb(self) -> int:
        """One unsigned LEB128 integer."""
        value = shift = 0
        while True:
            b = self.byte()
            value |= (b & 0x7F) << shift
            shift += 7
            if b < 0x80:
                return value

    def name(self) -> str:
        n = self.leb()
        self.at += n
        return self.data[self.at - n : self.at].decode("utf-8", "replace")


def skip_limits(r: Reader) -> None:
    flags = r.byte()
    r.leb()
    if flags & 1:
        r.leb()


def imported_functions(r: Reader) -> int:
    """The number of functions an import section declares."""
    count = 0
    for _ in range(r.leb()):
        r.name()
        r.name()
        kind = r.byte()
        if kind == 0:  # function: type index
            r.leb()
            count += 1
        elif kind == 1:  # table: element type, limits
            r.byte()
            skip_limits(r)
        elif kind == 2:  # memory: limits
            skip_limits(r)
        elif kind == 3:  # global: value type, mutability
            r.byte()
            r.byte()
        else:
            raise ValueError(f"unsupported import kind {kind}")
    return count


def code_sizes(r: Reader) -> list[tuple[int, int]]:
    """Per function body of a code section, its locals and its bytes."""
    sizes = []
    for _ in range(r.leb()):
        size = r.leb()
        end = r.at + size
        n_locals = 0
        for _ in range(r.leb()):
            n_locals += r.leb()
            r.byte()
        sizes.append((n_locals, size))
        r.at = end
    return sizes


def function_names(r: Reader, end: int) -> dict[int, str]:
    """The function names of a `name` section whose contents start at `r`."""
    names = {}
    while r.at < end:
        kind = r.byte()
        size = r.leb()
        stop = r.at + size
        if kind == 1:
            for _ in range(r.leb()):
                index = r.leb()
                names[index] = r.name()
        r.at = stop
    return names


def functions(module: bytes) -> list[tuple[int, int, str]]:
    """Each defined function's locals, code bytes and name."""
    if module[:8] != b"\0asm\x01\0\0\0":
        raise ValueError("not a wasm module")
    r = Reader(module, 8)
    imported = 0
    sizes: list[tuple[int, int]] = []
    names: dict[int, str] = {}
    while r.at < len(module):
        section = r.byte()
        size = r.leb()
        end = r.at + size
        if section == IMPORT:
            imported = imported_functions(r)
        elif section == CODE:
            sizes = code_sizes(r)
        elif section == CUSTOM and r.name() == "name":
            names = function_names(r, end)
        r.at = end
    return [
        (n_locals, size, names.get(i, f"function {i}"))
        for i, (n_locals, size) in enumerate(sizes, start=imported)
    ]


def main(paths: list[str]) -> int:
    if not paths:
        print(__doc__, file=sys.stderr)
        return 2
    failed = False
    for path in paths:
        found = functions(Path(path).read_bytes())
        if not found:
            print(f"{path}: no functions found", file=sys.stderr)
            failed = True
            continue
        n_locals, size, name = max(found, key=lambda f: f[0] * f[1])
        print(f"{path}: largest function has {n_locals} locals, {size} bytes: {name}")
        for n_locals, size, name in found:
            if n_locals * size > MAX_LOCALS_TIMES_BYTES:
                print(
                    f"{path}: {name} has {n_locals} locals and {size} bytes of code; "
                    f"their product is over {MAX_LOCALS_TIMES_BYTES}. Keep the kernels "
                    "it calls out of line on wasm.",
                    file=sys.stderr,
                )
                failed = True
    return int(failed)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
