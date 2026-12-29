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

# Keep the user-facing project status aligned with the authoritative WP-13 closure.
readme = (ROOT / "README.md").read_text(encoding="utf-8")
wp13 = (ROOT / "Documentation/changes/WP-13.md").read_text(encoding="utf-8")
required_status = (
    "WP-13 (CPU Capability Enablement) is implemented, owner-accepted, "
    "and formally closed on 2026-12-29"
)
if required_status not in readme:
    failures.append("README.md: WP-13 status does not match the accepted closure state")
if "**Status:** ACCEPTED / CLOSED" not in wp13 or "Owner acceptance:** 2026-12-29" not in wp13:
    failures.append("Documentation/changes/WP-13.md: authoritative closure markers are missing")

if failures:
    print("\n".join(failures), file=sys.stderr)
    raise SystemExit(1)

print("Documentation links and canonical WP-13 status: OK")
