#!/usr/bin/env python3
"""Verify the pinned Rust compiler and x86_64-unknown-none feature contract."""

from __future__ import annotations

import os
from pathlib import Path
import shlex
import subprocess
import sys
import tomllib

REPO_ROOT = Path(__file__).resolve().parent.parent
CARGO_CONFIG = REPO_ROOT / ".cargo" / "config.toml"
TARGET = "x86_64-unknown-none"
TARGET_ENV_KEY = "CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS"
ENV_OVERRIDE_KEYS = (
    "CARGO_ENCODED_RUSTFLAGS",
    "RUSTFLAGS",
    TARGET_ENV_KEY,
    "CARGO_BUILD_RUSTFLAGS",
)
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
# Temporary crate-wide global target-feature restriction on the Kernel binary
# (not merely early-boot code). Lifting it requires isolated dispatch, runtime
# CPUID discovery, and initialized FP/SIMD architectural state.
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
    "avx512f",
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


def validate_rustflags(rustflags: object, source: str = str(CARGO_CONFIG)) -> tuple[str, ...]:
    if not isinstance(rustflags, list) or not all(
        isinstance(flag, str) for flag in rustflags
    ):
        raise SystemExit(
            f"[target.{TARGET}].rustflags must be a list of strings in {source}"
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
                f"unexpected target override in {source}: -C {codegen_opt}"
            )

    actual = tuple(rustflags)
    if actual != EXPECTED_RUSTFLAGS:
        raise SystemExit(
            f"rustflags drift in {source}: "
            f"expected {list(EXPECTED_RUSTFLAGS)}, found {list(actual)}"
        )
    return actual


def load_cargo_rustflags(config_path: Path = CARGO_CONFIG) -> tuple[str, ...]:
    if not config_path.is_file():
        raise SystemExit(f"missing Cargo config: {config_path}")
    data = tomllib.loads(config_path.read_text(encoding="utf-8"))
    build_cfg = data.get("build")
    if isinstance(build_cfg, dict) and "rustflags" in build_cfg:
        raise SystemExit(
            f"unexpected [build].rustflags in {config_path}; "
            "keep target flags solely in [target.x86_64-unknown-none].rustflags"
        )
    target_cfg = data.get("target", {}).get(TARGET)
    if not isinstance(target_cfg, dict) or "rustflags" not in target_cfg:
        raise SystemExit(
            f"missing [target.{TARGET}].rustflags in {config_path}"
        )
    return validate_rustflags(target_cfg["rustflags"], str(config_path))


def _parse_shlex_flags(var_name: str, raw: str) -> list[str]:
    if not raw.strip():
        raise SystemExit(
            f"{var_name} is set to an empty/whitespace string and overrides {CARGO_CONFIG}"
        )
    try:
        return shlex.split(raw)
    except ValueError as exc:
        raise SystemExit(f"malformed {var_name}: {exc}") from exc


def resolve_effective_rustflags(
    config_rustflags: tuple[str, ...],
    env: dict[str, str] | os._Environ[str],
) -> tuple[str, ...]:
    present = [key for key in ENV_OVERRIDE_KEYS if key in env]
    if not present:
        return config_rustflags

    if "CARGO_BUILD_RUSTFLAGS" in env:
        raise SystemExit(
            "CARGO_BUILD_RUSTFLAGS is set; clear it so effective Kernel rustflags are unambiguous"
        )

    if "CARGO_ENCODED_RUSTFLAGS" in env:
        if len(present) > 1:
            raise SystemExit(
                f"conflicting Rust flag environment overrides: {', '.join(present)}"
            )
        raw = env["CARGO_ENCODED_RUSTFLAGS"]
        if not raw:
            raise SystemExit(
                f"CARGO_ENCODED_RUSTFLAGS is set to an empty string and overrides {CARGO_CONFIG}"
            )
        parts = raw.split("\x1f")
        if any(part == "" for part in parts):
            raise SystemExit("malformed CARGO_ENCODED_RUSTFLAGS: contains empty argument")
        return validate_rustflags(parts, "CARGO_ENCODED_RUSTFLAGS")

    if "RUSTFLAGS" in env:
        if TARGET_ENV_KEY in env:
            raise SystemExit(
                f"conflicting Rust flag environment overrides: RUSTFLAGS, {TARGET_ENV_KEY}"
            )
        parts = _parse_shlex_flags("RUSTFLAGS", env["RUSTFLAGS"])
        return validate_rustflags(parts, "RUSTFLAGS")

    # Verified empirically on cargo 1.100.1: CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS
    # appends to [target.x86_64-unknown-none].rustflags.
    extra = _parse_shlex_flags(TARGET_ENV_KEY, env[TARGET_ENV_KEY])
    combined = [*config_rustflags, *extra]
    return validate_rustflags(combined, f"{CARGO_CONFIG} + {TARGET_ENV_KEY}")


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
            "Kernel crate global target unexpectedly enables forbidden FP/SIMD features: "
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
    # Environment override cases
    expect_failure(
        "empty RUSTFLAGS",
        lambda: resolve_effective_rustflags(EXPECTED_RUSTFLAGS, {"RUSTFLAGS": ""}),
    )
    expect_failure(
        "malformed RUSTFLAGS",
        lambda: resolve_effective_rustflags(EXPECTED_RUSTFLAGS, {"RUSTFLAGS": '"unterminated'}),
    )
    expect_failure(
        "empty CARGO_ENCODED_RUSTFLAGS",
        lambda: resolve_effective_rustflags(EXPECTED_RUSTFLAGS, {"CARGO_ENCODED_RUSTFLAGS": ""}),
    )
    expect_failure(
        "malformed CARGO_ENCODED_RUSTFLAGS",
        lambda: resolve_effective_rustflags(
            EXPECTED_RUSTFLAGS, {"CARGO_ENCODED_RUSTFLAGS": "-C\x1f\x1fno-redzone=yes"}
        ),
    )
    expect_failure(
        "conflicting RUSTFLAGS and CARGO_ENCODED_RUSTFLAGS",
        lambda: resolve_effective_rustflags(
            EXPECTED_RUSTFLAGS,
            {"RUSTFLAGS": "-C code-model=kernel", "CARGO_ENCODED_RUSTFLAGS": "-C\x1fcode-model=kernel"},
        ),
    )
    expect_failure(
        "conflicting RUSTFLAGS and target env",
        lambda: resolve_effective_rustflags(
            EXPECTED_RUSTFLAGS,
            {
                "RUSTFLAGS": " ".join(EXPECTED_RUSTFLAGS),
                TARGET_ENV_KEY: "-C opt-level=1",
            },
        ),
    )
    expect_failure(
        "target env appending override",
        lambda: resolve_effective_rustflags(
            EXPECTED_RUSTFLAGS,
            {TARGET_ENV_KEY: "-C target-cpu=x86-64-v2"},
        ),
    )
    expect_failure(
        "empty target env",
        lambda: resolve_effective_rustflags(EXPECTED_RUSTFLAGS, {TARGET_ENV_KEY: "   "}),
    )
    expect_failure(
        "CARGO_BUILD_RUSTFLAGS set",
        lambda: resolve_effective_rustflags(
            EXPECTED_RUSTFLAGS, {"CARGO_BUILD_RUSTFLAGS": "-C opt-level=1"}
        ),
    )
    # Valid matching override cases
    assert resolve_effective_rustflags(
        EXPECTED_RUSTFLAGS, {"RUSTFLAGS": " ".join(EXPECTED_RUSTFLAGS)}
    ) == EXPECTED_RUSTFLAGS
    print("self-test OK (matching RUSTFLAGS): accepted")
    assert resolve_effective_rustflags(
        EXPECTED_RUSTFLAGS, {"CARGO_ENCODED_RUSTFLAGS": "\x1f".join(EXPECTED_RUSTFLAGS)}
    ) == EXPECTED_RUSTFLAGS
    print("self-test OK (matching CARGO_ENCODED_RUSTFLAGS): accepted")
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
    expect_failure(
        "cfg with avx512f enabled",
        lambda: validate_cfg(REQUIRED_CFG | {'target_feature="avx512f"'}),
    )
    expect_failure(
        "target-feature avx512f override",
        lambda: validate_rustflags([*EXPECTED_RUSTFLAGS, "-Ctarget-feature=+avx512f"]),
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

    config_rustflags = load_cargo_rustflags()
    effective_rustflags = resolve_effective_rustflags(config_rustflags, os.environ)

    rustc_features, llvm_features = parse_target_features(
        run("rustc", "--print", "target-features", "--target", TARGET)
    )
    unknown_forbidden = FORBIDDEN_FEATURES - rustc_features
    if unknown_forbidden:
        raise SystemExit(
            f"{TARGET} does not expose forbidden features via rustc: "
            + ", ".join(sorted(unknown_forbidden))
        )

    # Check the target cfg using the effective rustflags resolved from
    # .cargo/config.toml and validated against environment overrides.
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
                    f"Kernel crate global target unexpectedly enables newly exposed feature: {feat}"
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
        "64-bit x86_64, no global x87/SSE/AVX target features enabled "
        f"(limitation: {'; '.join(llvm_only_notes)})"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
