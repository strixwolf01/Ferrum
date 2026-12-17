#!/usr/bin/env python3
"""Validate relative Markdown links in repository documentation."""

from __future__ import annotations

import re
import sys
from pathlib import Path
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parents[1]
LINK = re.compile(r"!?(?:\[[^\]]*\])\(([^)]+)\)")
failures: list[str] = []

for markdown in sorted(ROOT.rglob("*.md")):
    if any(part in {".git", "target"} for part in markdown.parts):
        continue
    text = markdown.read_text(encoding="utf-8")
    for raw in LINK.findall(text):
        target = raw.strip().split()[0].strip("<>")
        if not target or target.startswith(("https://", "http://", "mailto:", "#")):
            continue
        target = unquote(target.split("#", 1)[0])
        if not target:
            continue
        candidate = (markdown.parent / target).resolve()
        if candidate.is_dir():
            candidate = candidate / "README.md"
        if not candidate.is_file():
            failures.append(f"{markdown.relative_to(ROOT)}: missing link target {target}")

if failures:
    print("\n".join(failures), file=sys.stderr)
    raise SystemExit(1)

print("Documentation links: OK")
