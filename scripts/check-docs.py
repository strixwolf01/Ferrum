#!/usr/bin/env python3
"""Validate relative Markdown links, active anchors, WP-index completeness, and canonical status."""

from __future__ import annotations

import re
import sys
from pathlib import Path
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parents[1]
LINK = re.compile(r"!?(?:\[[^\]]*\])\(([^)]+)\)")
HEADING = re.compile(r"^#{1,6}\s+(.+?)\s*$", re.MULTILINE)
failures: list[str] = []


def gfm_slug(heading: str) -> str:
    s = heading.strip().lower()
    s = re.sub(r"`([^`]*)`", r"\1", s)
    s = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", s)
    s = re.sub(r"[^\w\s-]", "", s)
    s = re.sub(r"\s", "-", s)
    return s


def doc_anchors(path: Path, cache: dict[Path, set[str]]) -> set[str]:
    if path not in cache:
        text = path.read_text(encoding="utf-8")
        # Strip fenced code blocks before scanning headings.
        stripped = re.sub(r"```.*?```", "", text, flags=re.DOTALL)
        slugs: set[str] = set()
        seen: dict[str, int] = {}
        for m in HEADING.finditer(stripped):
            base = gfm_slug(m.group(1))
            if not base:
                continue
            count = seen.get(base, 0)
            slugs.add(base if count == 0 else f"{base}-{count}")
            seen[base] = count + 1
        cache[path] = slugs
    return cache[path]


anchor_cache: dict[Path, set[str]] = {}

for markdown in sorted(ROOT.rglob("*.md")):
    if any(part in {".git", "target", ".agents"} for part in markdown.parts):
        continue
    rel = markdown.relative_to(ROOT)
    check_anchors = (
        "archive" not in rel.parts
        and "CONTRACTS" not in rel.parts
        and not rel.name.startswith("REVIEW-")
    )
    text = markdown.read_text(encoding="utf-8")
    for raw in LINK.findall(text):
        target = raw.strip().split()[0].strip("<>")
        if not target or target.startswith(("https://", "http://", "mailto:")):
            continue
        if target.startswith("#"):
            if check_anchors:
                frag = unquote(target[1:]).lower()
                if frag and frag not in doc_anchors(markdown, anchor_cache):
                    failures.append(f"{rel}: missing local anchor #{frag}")
            continue
        path_part, _, frag_part = target.partition("#")
        path_part = unquote(path_part)
        if not path_part:
            continue
        candidate = (markdown.parent / path_part).resolve()
        if candidate.is_dir():
            candidate = candidate / "README.md"
        if not candidate.is_file():
            failures.append(f"{rel}: missing link target {path_part}")
            continue
        if check_anchors and frag_part:
            # Skip anchor validation if targeting an archived/frozen/review doc.
            cand_rel = candidate.relative_to(ROOT)
            if (
                "archive" not in cand_rel.parts
                and "CONTRACTS" not in cand_rel.parts
                and not cand_rel.name.startswith("REVIEW-")
            ):
                frag = unquote(frag_part).lower()
                if frag and frag not in doc_anchors(candidate, anchor_cache):
                    failures.append(f"{rel}: missing anchor #{frag} in {cand_rel}")

# Ensure every WP-*.md record is indexed in Documentation/changes/README.md.
changes_dir = ROOT / "Documentation/changes"
changes_readme = (changes_dir / "README.md").read_text(encoding="utf-8")
for wp_file in sorted(changes_dir.glob("WP-*.md")):
    if f"]({wp_file.name})" not in changes_readme:
        failures.append(
            f"Documentation/changes/README.md: missing index entry for {wp_file.name}"
        )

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

print("Documentation links, active anchors, WP index, and canonical WP-13 status: OK")
