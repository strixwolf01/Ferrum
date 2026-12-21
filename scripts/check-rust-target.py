#!/usr/bin/env python3
"""Verify the pinned Rust compiler and x86_64-unknown-none feature contract."""

from __future__ import annotations

import subprocess
import sys

TARGET = "x86_64-unknown-none"
EXPECTED_RELEASE = "1.100.1"
EFFECTIVE_RUSTFLAGS = (
    "-C", "code-model=kernel",
    "-C", "relocation-model=static",
    "-C", "no-redzone=yes",
)
REQUIRED_CFG = {
    'target_arch="x86_64"',
    'target_os="none"',
    'target_pointer_width="64"',
}
# Rustc-recognized target features that must stay disabled for early Kernel code.
FORBIDDEN_FEATURES = {
    "sse",
    "sse2",
    "sse3",
    "ssse3",
    "sse4.1",
    "sse4.2",
    "avx",
    "avx2",
}
# LLVM codegen-only features on rustc 1.100.1 for x86_64-unknown-none: not
# reported by `rustc --print cfg` and not safely controllable via stable
# `-C target-feature=-mmx` (phased out per rust-lang/rust#162235).
UNVERIFIABLE_LLVM_FEATURES = {
    "mmx",
}


def run(*args: str) -> str:
    result = subprocess.run(args, check=True, text=True, capture_output=True)
    return result.stdout


def parse_target_features(output: str) -> tuple[set[str], set[str]]:
    rustc_features: set[str] = set()
    llvm_features: set[str] = set()
    current: set[str] | None = None
    for line in output.splitlines():
        if line.startswith("Features supported by rustc"):
            current = rustc_features
        elif line.startswith("Code-generation features supported by LLVM"):
            current = llvm_features
        elif current is not None and line.startswith("    "):
            name = line.strip().split()[0]
            if name:
                current.add(name)
    return rustc_features, llvm_features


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

    rustc_features, llvm_features = parse_target_features(
        run("rustc", "--print", "target-features", "--target", TARGET)
    )
    unknown_forbidden = FORBIDDEN_FEATURES - rustc_features
    if unknown_forbidden:
        raise SystemExit(
            f"{TARGET} does not expose forbidden features via rustc: "
            + ", ".join(sorted(unknown_forbidden))
        )

    # Check both default target cfg and the repository's effective Kernel flags.
    cfg_lines = set(
        run("rustc", "--print", "cfg", "--target", TARGET, *EFFECTIVE_RUSTFLAGS).splitlines()
    )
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

    # Report the exact limitation for LLVM-only features such as `mmx`.
    llvm_only_notes = []
    for feat in sorted(UNVERIFIABLE_LLVM_FEATURES):
        if feat in rustc_features:
            if feat in enabled_features:
                raise SystemExit(
                    f"early Kernel target unexpectedly enables newly exposed feature: {feat}"
                )
            llvm_only_notes.append(f"{feat} now exposed by rustc and disabled")
        elif feat in llvm_features:
            llvm_only_notes.append(
                f"{feat} is LLVM codegen-only (not verifiable via rustc --print cfg)"
            )
        else:
            llvm_only_notes.append(f"{feat} not listed by rustc or LLVM")

    print(
        f"Rust target OK: rustc {EXPECTED_RELEASE}, {TARGET}, "
        "64-bit x86_64, no SSE/AVX target features enabled "
        f"(limitation: {'; '.join(llvm_only_notes)})"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
