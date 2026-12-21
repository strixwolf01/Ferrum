#!/usr/bin/env python3
"""Verify the pinned Rust compiler and x86_64-unknown-none feature contract."""

from __future__ import annotations

from pathlib import Path
import subprocess
import sys
import tomllib

REPO_ROOT = Path(__file__).resolve().parent.parent
CARGO_CONFIG = REPO_ROOT / ".cargo" / "config.toml"
TARGET = "x86_64-unknown-none"
EXPECTED_RELEASE = "1.100.1"
EXPECTED_RUSTFLAGS = (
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
    "x87",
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


def validate_rustflags(rustflags: object) -> tuple[str, ...]:
    if not isinstance(rustflags, list) or not all(
        isinstance(flag, str) for flag in rustflags
    ):
        raise SystemExit(
            f"[target.{TARGET}].rustflags must be a list of strings in {CARGO_CONFIG}"
        )

    i = 0
    while i < len(rustflags):
        flag = rustflags[i]
        codegen_opt = None
        if flag == "-C" and i + 1 < len(rustflags):
            codegen_opt = rustflags[i + 1]
            i += 2
        elif flag.startswith("-C"):
            codegen_opt = flag[2:]
            i += 1
        else:
            i += 1
        if codegen_opt and (
            codegen_opt.startswith("target-cpu=")
            or codegen_opt.startswith("target-feature=")
        ):
            raise SystemExit(
                f"unexpected target override in [target.{TARGET}].rustflags: -C {codegen_opt}"
            )

    actual = tuple(rustflags)
    if actual != EXPECTED_RUSTFLAGS:
        raise SystemExit(
            f"[target.{TARGET}].rustflags drift in {CARGO_CONFIG}: "
            f"expected {list(EXPECTED_RUSTFLAGS)}, found {list(actual)}"
        )
    return actual


def load_cargo_rustflags(config_path: Path = CARGO_CONFIG) -> tuple[str, ...]:
    if not config_path.is_file():
        raise SystemExit(f"missing Cargo config: {config_path}")
    data = tomllib.loads(config_path.read_text(encoding="utf-8"))
    target_cfg = data.get("target", {}).get(TARGET)
    if not isinstance(target_cfg, dict) or "rustflags" not in target_cfg:
        raise SystemExit(
            f"missing [target.{TARGET}].rustflags in {config_path}"
        )
    return validate_rustflags(target_cfg["rustflags"])


def validate_cfg(cfg_lines: set[str]) -> set[str]:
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
    return enabled_features


def expect_failure(label: str, fn) -> None:
    try:
        fn()
    except SystemExit as exc:
        print(f"self-test OK ({label}): rejected with: {exc}")
        return
    raise SystemExit(f"self-test FAILED ({label}): expected validation failure")


def run_self_tests() -> int:
    expect_failure(
        "missing rustflags",
        lambda: validate_rustflags(None),
    )
    expect_failure(
        "drifted Kernel flag",
        lambda: validate_rustflags(
            ["-C", "code-model=small", "-C", "relocation-model=static", "-C", "no-redzone=yes"]
        ),
    )
    expect_failure(
        "target-cpu override",
        lambda: validate_rustflags([*EXPECTED_RUSTFLAGS, "-C", "target-cpu=x86-64-v2"]),
    )
    expect_failure(
        "target-feature override",
        lambda: validate_rustflags([*EXPECTED_RUSTFLAGS, "-Ctarget-feature=+x87"]),
    )
    sse_cfg = set(
        run("rustc", "--print", "cfg", "--target", TARGET, "-C", "target-feature=+sse").splitlines()
    )
    expect_failure(
        "rustc +sse enabled",
        lambda: validate_cfg(sse_cfg),
    )
    expect_failure(
        "cfg with x87 enabled",
        lambda: validate_cfg(REQUIRED_CFG | {'target_feature="x87"'}),
    )
    return 0


def main() -> int:
    if len(sys.argv) == 2 and sys.argv[1] == "--self-test":
        return run_self_tests()
    if len(sys.argv) > 1:
        raise SystemExit(f"unexpected arguments: {sys.argv[1:]}")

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

    effective_rustflags = load_cargo_rustflags()

    rustc_features, llvm_features = parse_target_features(
        run("rustc", "--print", "target-features", "--target", TARGET)
    )
    unknown_forbidden = FORBIDDEN_FEATURES - rustc_features
    if unknown_forbidden:
        raise SystemExit(
            f"{TARGET} does not expose forbidden features via rustc: "
            + ", ".join(sorted(unknown_forbidden))
        )

    # Check the target cfg using the actual [target.x86_64-unknown-none].rustflags
    # read and validated from .cargo/config.toml.
    cfg_lines = set(
        run("rustc", "--print", "cfg", "--target", TARGET, *effective_rustflags).splitlines()
    )
    enabled_features = validate_cfg(cfg_lines)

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
        "64-bit x86_64, no x87/SSE/AVX target features enabled "
        f"(limitation: {'; '.join(llvm_only_notes)})"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
