#!/usr/bin/env python3
"""Verify the pinned Rust compiler and x86_64-unknown-none feature contract."""

from __future__ import annotations

import subprocess
import sys

TARGET = "x86_64-unknown-none"
EXPECTED_RELEASE = "1.100.1"
REQUIRED_CFG = {
    'target_arch="x86_64"',
    'target_os="none"',
    'target_pointer_width="64"',
}
FORBIDDEN_FEATURES = {
    "mmx",
    "sse",
    "sse2",
    "sse3",
    "ssse3",
    "sse4.1",
    "sse4.2",
    "avx",
    "avx2",
}


def run(*args: str) -> str:
    result = subprocess.run(args, check=True, text=True, capture_output=True)
    return result.stdout


def main() -> int:
    version = run("rustc", "--version", "--verbose")
    release = next(
        (line.removeprefix("release: ") for line in version.splitlines()
         if line.startswith("release: ")),
        None,
    )
    if release != EXPECTED_RELEASE:
        raise SystemExit(
            f"expected rustc {EXPECTED_RELEASE}, found {release or 'unknown'}"
        )

    cfg_lines = set(run("rustc", "--print", "cfg", "--target", TARGET).splitlines())
    missing = REQUIRED_CFG - cfg_lines
    if missing:
        raise SystemExit(f"{TARGET} is missing required cfg values: {sorted(missing)}")

    enabled_features = {
        line[len('target_feature="'):-1]
        for line in cfg_lines
        if line.startswith('target_feature="') and line.endswith('"')
    }
    unexpected = enabled_features & FORBIDDEN_FEATURES
    if unexpected:
        raise SystemExit(
            "early Kernel target unexpectedly enables FP/SIMD features: "
            + ", ".join(sorted(unexpected))
        )

    print(
        f"Rust target OK: rustc {EXPECTED_RELEASE}, {TARGET}, "
        "64-bit x86_64, no MMX/SSE/AVX target features"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
