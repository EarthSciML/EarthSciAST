#!/usr/bin/env python3
"""Check compliance row IDs and conformance section numbers."""

from __future__ import annotations

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MATRIX = "ESM_COMPLIANCE_VALIDATION_MATRIX.md"
CONFORMANCE = "CONFORMANCE_SPEC.md"

ROW_ID = re.compile(r"^\|\s*([A-Z]+-\d{2}-(?:[A-Z]-)?\d{3}[a-z]?)\s*\|")
SECTION_NUMBER = re.compile(r"^#{2,6}\s+(\d+(?:\.\d+)*[a-z]?)(?:\.?\s|$)")


def identifiers(text: str, pattern: re.Pattern[str]) -> list[tuple[int, str]]:
    return [
        (line_number, match[1])
        for line_number, line in enumerate(text.splitlines(), 1)
        if (match := pattern.match(line))
    ]


def duplicates(entries: list[tuple[int, str]], name: str) -> list[str]:
    if not entries:
        return [f"{name}: no identifiers found"]
    seen = {}
    errors = []
    for line_number, identifier in entries:
        if identifier in seen:
            errors.append(
                f"{name}:{line_number}: duplicate {identifier} (first at line {seen[identifier]})"
            )
        else:
            seen[identifier] = line_number
    return errors


def section_order(section: str) -> tuple[tuple[int, ...], str]:
    numeric = section.rstrip("abcdefghijklmnopqrstuvwxyz")
    return tuple(map(int, numeric.split("."))), section[len(numeric) :]


def check_identifiers(matrix: str, conformance: str) -> list[str]:
    rows = identifiers(matrix, ROW_ID)
    sections = identifiers(conformance, SECTION_NUMBER)
    errors = duplicates(rows, MATRIX) + duplicates(sections, CONFORMANCE)
    for (_, previous), (line_number, current) in zip(sections, sections[1:]):
        if section_order(current) < section_order(previous):
            errors.append(f"{CONFORMANCE}:{line_number}: {current} follows {previous}")
    return errors


def main() -> int:
    errors = check_identifiers(
        (ROOT / MATRIX).read_text(encoding="utf-8"),
        (ROOT / CONFORMANCE).read_text(encoding="utf-8"),
    )
    if errors:
        print("\n".join(errors))
        return 1
    print("Compliance row IDs and conformance section numbers are unique and valid")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
