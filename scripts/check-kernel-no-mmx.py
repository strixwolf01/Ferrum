#!/usr/bin/env python3
"""Static machine-code artifact audit for Ferrum ELFs (WP-13 Section 10).

Inspects every executable `PT_LOAD` (`PF_X`) segment in actual linked ELF
artifacts using a pinned disassembler (`llvm-objdump`), attributes decoded
instructions to exact `SHT_SYMTAB` symbol boundaries, and enforces an exact
`(binary, section, symbol_name, allowed_class)` allowlist with zero wildcards.
"""

from __future__ import annotations

import argparse
import re
import shutil
import struct
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent

# Pin supported disassembler major version (`llvm-objdump --version`).
# Can be overridden explicitly via `--expected-llvm-major` only by CI/caller.
DEFAULT_EXPECTED_LLVM_MAJOR = "23"

PF_X = 0x1
PT_LOAD = 1
SHT_SYMTAB = 2

# Exact allowlist tuples: (binary_name, section_name, demangled_symbol_name, allowed_class)
# Zero wildcards allowed.
ALLOWED_INSTRUCTIONS: tuple[tuple[str, str, str, str], ...] = (
    # Kernel debug & release: narrowly scoped Rust `core::arch::asm!` wrappers only.
    ("kernel", ".text", "ferrum_kernel::arch::x86_64::fpu::asm_fninit", "x87_init"),
    ("kernel", ".text", "ferrum_kernel::arch::x86_64::fpu::asm_ldmxcsr", "mxcsr"),
    ("kernel", ".text", "ferrum_kernel::arch::x86_64::fpu::asm_stmxcsr", "mxcsr"),
    ("kernel", ".text", "ferrum_kernel::arch::x86_64::fpu::asm_fxsave64", "fxsr"),
    ("kernel", ".text", "ferrum_kernel::arch::x86_64::fpu::asm_fxrstor64", "fxsr"),
    ("kernel", ".text", "ferrum_kernel::arch::x86_64::fpu::asm_xsave64", "xsave"),
    ("kernel", ".text", "ferrum_kernel::arch::x86_64::fpu::asm_xsaveopt64", "xsave"),
    ("kernel", ".text", "ferrum_kernel::arch::x86_64::fpu::asm_xrstor64", "xsave"),
    ("kernel", ".text", "ferrum_kernel::arch::x86_64::fpu::asm_xgetbv", "xcr"),
    ("kernel", ".text", "ferrum_kernel::arch::x86_64::fpu::asm_xsetbv", "xcr"),
    # Ring 3 integration test executable: intentional D1/T-Q05/T-Q06 test instructions.
    ("ring3-integration-test", ".text", "ring3_integration_test::ring3_start", "user_fpu_test"),
)

# `diag-service` intentionally has NO allowlist entries (100% integer/soft-float).

MMX_MNEMONICS = {"emms", "femms", "movntq", "maskmovq"}
X87_INIT_MNEMONICS = {"fninit"}
X87_ENV_MNEMONICS = {"fnstenv"}
X87_OTHER_PREFIXES = (
    "fld", "fst", "fadd", "fsub", "fmul", "fdiv", "fild", "fist",
    "fiadd", "fisub", "fimul", "fidiv", "ficom", "fbld", "fbstp",
    "fcmov", "fcom", "fucom", "fprem", "finit", "fnclex", "fclex",
    "fnstcw", "fnstsw", "fnsave", "frstor", "fwait",
)
X87_OTHER_EXACT = {
    "wait", "fxch", "fchs", "fabs", "frndint", "fscale", "fsqrt",
    "fsin", "fcos", "fsincos", "fptan", "fpatan", "f2xm1", "fyl2x", "fyl2xp1",
    "ffree", "ffreep", "fnop", "fdecstp", "fincstp", "ftst", "fxam", "fxtract",
    "fneni", "fndisi", "fnsetpm",
}
INSTRUCTION_PREFIXES = {
    "data16", "data32", "addr32", "rex", "rex64",
    "rep", "repe", "repz", "repne", "repnz", "lock",
    "cs", "ds", "es", "fs", "gs", "ss",
    "notrack", "bnd", "xacquire", "xrelease",
}
MXCSR_MNEMONICS = {"ldmxcsr", "stmxcsr", "vldmxcsr", "vstmxcsr"}
FXSR_MNEMONICS = {"fxsave", "fxsave64", "fxrstor", "fxrstor64"}
XSAVE_MNEMONICS = {
    "xsave", "xsave64", "xsaveopt", "xsaveopt64",
    "xsavec", "xsavec64", "xsaves", "xsaves64",
    "xrstor", "xrstor64", "xrstors", "xrstors64",
}
XCR_MNEMONICS = {"xgetbv", "xsetbv"}
AVX_ZERO_MNEMONICS = {"vzeroupper", "vzeroall"}
AMX_MNEMONICS = {
    "ldtilecfg", "sttilecfg", "tilerelease", "tilezero",
    "tileloadd", "tileloaddt1", "tilestored",
    "tdpbf16ps", "tdpbssd", "tdpbsud", "tdpbusd", "tdpbuud", "tdpfp16ps",
}

MM_REG_RE = re.compile(r"%mm[0-7]\b")
SIMD_REG_RE = re.compile(r"%([xyz]mm[0-9]+|k[0-7])\b")
AMX_REG_RE = re.compile(r"%tmm[0-7]\b")
INSN_LINE_RE = re.compile(r"^\s*([0-9a-fA-F]+):\s+(?:[0-9a-fA-F]{2}\s+)+([a-zA-Z0-9_.<>()]+)(?:\s+(.*))?$")
SYM_HEADER_RE = re.compile(r"^[0-9a-fA-F]+\s+<(.+)>:$")
SEC_HEADER_RE = re.compile(r"^Disassembly of section ([^:]+):$")


@dataclass(frozen=True)
class ElfSegment:
    p_vaddr: int
    p_memsz: int
    p_filesz: int
    p_flags: int


@dataclass(frozen=True)
class ElfSymbol:
    name: str
    addr: int
    size: int


def validate_allowlist(entries: tuple[tuple[str, str, str, str], ...]) -> None:
    seen: set[tuple[str, str, str, str]] = set()
    valid_classes = {"x87_init", "mxcsr", "fxsr", "xsave", "xcr", "user_fpu_test"}
    for entry in entries:
        if not isinstance(entry, tuple) or len(entry) != 4:
            raise SystemExit(f"malformed allowlist entry: {entry!r}")
        binary, section, symbol, cls = entry
        for field in entry:
            if not isinstance(field, str) or not field or "*" in field or "?" in field:
                raise SystemExit(f"wildcard or empty field forbidden in allowlist: {entry!r}")
        if cls not in valid_classes:
            raise SystemExit(f"unknown allowed_class {cls!r} in allowlist: {entry!r}")
        if entry in seen:
            raise SystemExit(f"duplicate allowlist entry: {entry!r}")
        seen.add(entry)


def strip_prefixes(mnemonic: str, operands: str) -> tuple[str, str]:
    m = mnemonic.lower()
    ops = operands.strip()
    while m in INSTRUCTION_PREFIXES and ops:
        parts = ops.split(None, 1)
        m = parts[0].lower()
        ops = parts[1] if len(parts) > 1 else ""
    return m, ops


def classify_instruction(mnemonic: str, operands: str) -> str | None:
    m, ops_raw = strip_prefixes(mnemonic, operands)
    ops = ops_raw.lower()
    if m in ("(bad)", "<unknown>", ".byte") or "<unknown>" in ops:
        return "undecodable"
    if m in MMX_MNEMONICS or MM_REG_RE.search(ops):
        return "mmx"
    if m in X87_INIT_MNEMONICS:
        return "x87_init"
    if m in X87_ENV_MNEMONICS:
        return "x87_env"
    if m in X87_OTHER_EXACT or any(m.startswith(p) for p in X87_OTHER_PREFIXES):
        return "x87"
    if m in MXCSR_MNEMONICS:
        return "mxcsr"
    if m in FXSR_MNEMONICS:
        return "fxsr"
    if m in XSAVE_MNEMONICS:
        return "xsave"
    if m in XCR_MNEMONICS:
        return "xcr"
    if m in AVX_ZERO_MNEMONICS:
        return "avx_zero"
    if m in AMX_MNEMONICS or AMX_REG_RE.search(ops):
        return "amx"
    if SIMD_REG_RE.search(ops):
        return "simd"
    return None


def is_class_allowed(found_class: str, allowed_class: str) -> bool:
    if found_class == allowed_class:
        return True
    if allowed_class == "user_fpu_test" and found_class in {"simd", "mxcsr", "x87_env"}:
        return True
    return False


def parse_elf64_exec_segments_and_symbols(elf_path: Path) -> tuple[list[ElfSegment], list[ElfSymbol], dict[int, str]]:
    if not elf_path.is_file():
        raise SystemExit(f"missing ELF artifact: {elf_path}")
    data = elf_path.read_bytes()
    if len(data) < 64 or data[:4] != b"\x7fELF" or data[4] != 2:
        raise SystemExit(f"not a valid ELF64 file: {elf_path}")

    e_phoff = struct.unpack_from("<Q", data, 32)[0]
    e_shoff = struct.unpack_from("<Q", data, 40)[0]
    e_phentsize, e_phnum, e_shentsize, e_shnum, e_shstrndx = struct.unpack_from("<HHHHH", data, 54)

    exec_segs: list[ElfSegment] = []
    for i in range(e_phnum):
        off = e_phoff + i * e_phentsize
        p_type, p_flags, _p_offset, p_vaddr, _p_paddr, p_filesz, p_memsz, _p_align = struct.unpack_from(
            "<IIQQQQQQ", data, off
        )
        if p_type == PT_LOAD and (p_flags & PF_X) != 0:
            exec_segs.append(ElfSegment(p_vaddr, p_memsz, p_filesz, p_flags))
    if not exec_segs:
        raise SystemExit(f"no executable PT_LOAD (PF_X) segments found in {elf_path}")

    shstr_off = struct.unpack_from("<Q", data, e_shoff + e_shstrndx * e_shentsize + 24)[0]
    shstr_size = struct.unpack_from("<Q", data, e_shoff + e_shstrndx * e_shentsize + 32)[0]
    shstrs = data[shstr_off : shstr_off + shstr_size]

    section_names: dict[int, str] = {}
    symbols: list[ElfSymbol] = []
    found_symtab = False
    for idx in range(e_shnum):
        sh_off = e_shoff + idx * e_shentsize
        sh_name, sh_type, _sh_flags, _sh_addr, offset, size, link, _info, _align, entsize = struct.unpack_from(
            "<IIQQQQIIQQ", data, sh_off
        )
        if sh_name < len(shstrs):
            end = shstrs.find(b"\0", sh_name)
            if end >= 0:
                section_names[idx] = shstrs[sh_name:end].decode("ascii", errors="ignore")
        if sh_type == SHT_SYMTAB:
            found_symtab = True
            str_off, str_size = struct.unpack_from("<QQ", data, e_shoff + link * e_shentsize + 24)
            strings = data[str_off : str_off + str_size]
            for pos in range(offset, offset + size, entsize):
                name_off, _info, _other, _shndx, value, sym_size = struct.unpack_from("<IBBHQQ", data, pos)
                if name_off < len(strings):
                    end = strings.find(b"\0", name_off)
                    if end >= 0:
                        name = strings[name_off:end].decode("ascii", errors="ignore")
                        if name and value != 0:
                            symbols.append(ElfSymbol(name=name, addr=value, size=sym_size))
    if not found_symtab:
        raise SystemExit(f"missing SHT_SYMTAB in {elf_path}; symbol-aware audit required")
    return exec_segs, symbols, section_names


def check_disassembler(objdump_bin: str, expected_major: str | None) -> str:
    resolved = shutil.which(objdump_bin)
    if not resolved:
        raise SystemExit(f"required disassembler not found: {objdump_bin}")
    res = subprocess.run([resolved, "--version"], check=True, text=True, capture_output=True)
    out = res.stdout.strip()
    m = re.search(r"LLVM version\s+(\d+\.\d+\.\d+)", out)
    if not m:
        raise SystemExit(f"unrecognized/unpinned llvm-objdump version output:\n{out}")
    ver = m.group(1)
    if expected_major and expected_major != "any":
        major = ver.split(".")[0]
        if major != expected_major:
            raise SystemExit(
                f"disassembler version mismatch: expected LLVM {expected_major}.x, found {ver}"
            )
    return ver


def normalize_sym(sym: str) -> str:
    # Strip LLVM ThinLTO clone suffixes such as " (.llvm.123456789)".
    return re.sub(r"\s+\(\.llvm\.\d+\)$", "", sym.strip())


def audit_disassembly_text(
    binary_name: str,
    disasm: str,
    exec_segs: list[ElfSegment],
    allowlist: tuple[tuple[str, str, str, str], ...],
    allow_absent_allowlist: bool = False,
) -> list[str]:
    errors: list[str] = []
    relevant = {(sec, sym, cls): False for (b, sec, sym, cls) in allowlist if b == binary_name}
    in_exec_sec = False
    current_sec = ""
    current_sym = ""
    exec_insn_count = 0

    def addr_in_exec(addr: int) -> bool:
        return any(s.p_vaddr <= addr < s.p_vaddr + s.p_memsz for s in exec_segs)

    for line in disasm.splitlines():
        msec = SEC_HEADER_RE.match(line)
        if msec:
            current_sec = msec.group(1)
            in_exec_sec = False
            continue
        msym = SYM_HEADER_RE.match(line)
        if msym:
            current_sym = normalize_sym(msym.group(1))
            in_exec_sec = True
            continue
        minsn = INSN_LINE_RE.match(line)
        if not minsn:
            continue
        addr = int(minsn.group(1), 16)
        if not addr_in_exec(addr):
            continue
        exec_insn_count += 1
        if not in_exec_sec:
            errors.append(
                f"{binary_name} [{current_sec}] <NO_SYMBOL> @ 0x{addr:x}: "
                f"instruction outside symbol boundary: {line.strip()}"
            )
            continue
        mnemonic = minsn.group(2)
        operands = minsn.group(3) or ""
        cls = classify_instruction(mnemonic, operands)
        if cls is None:
            continue
        if cls == "undecodable":
            errors.append(
                f"{binary_name} [{current_sec}] <{current_sym}> @ 0x{addr:x}: undecodable bytes: {line.strip()}"
            )
            continue
        matched_key = None
        for key in relevant:
            sec, sym, allowed_cls = key
            if sec == current_sec and sym == current_sym and is_class_allowed(cls, allowed_cls):
                matched_key = key
                break
        if matched_key is None:
            errors.append(
                f"{binary_name} [{current_sec}] <{current_sym}> @ 0x{addr:x}: "
                f"forbidden {cls} instruction: {mnemonic} {operands}".rstrip()
            )
        else:
            relevant[matched_key] = True

    if any(s.p_filesz > 0 for s in exec_segs) and exec_insn_count == 0:
        errors.append(
            f"{binary_name}: no decoded instructions found in non-empty executable PT_LOAD segment"
        )
    if not allow_absent_allowlist:
        for (sec, sym, allowed_cls), used in relevant.items():
            if not used:
                errors.append(
                    f"{binary_name} [{sec}] <{sym}> ({allowed_cls}): stale or missing allowlist entry"
                )
    return errors


def audit_elf(
    elf_path: Path,
    objdump_bin: str,
    allowlist: tuple[tuple[str, str, str, str], ...],
    allow_absent_allowlist: bool = False,
) -> None:
    binary_name = elf_path.name
    exec_segs, _symbols, _sec_names = parse_elf64_exec_segments_and_symbols(elf_path)
    res = subprocess.run(
        [
            objdump_bin,
            "-d",
            "--demangle",
            "--triple=x86_64",
            "--x86-asm-syntax=att",
            "--disassemble-zeroes",
            str(elf_path),
        ],
        check=True,
        text=True,
        capture_output=True,
    )
    errors = audit_disassembly_text(
        binary_name,
        res.stdout,
        exec_segs,
        allowlist,
        allow_absent_allowlist=allow_absent_allowlist,
    )
    if errors:
        raise SystemExit(
            f"ARTIFACT AUDIT FAILED for {elf_path}:\n  - " + "\n  - ".join(errors)
        )
    used_count = sum(1 for (b, _, _, _) in allowlist if b == binary_name)
    print(f"Artifact audit OK: {elf_path} (PF_X={len(exec_segs)}, allowlist={used_count})")


def run_self_tests() -> int:
    segs = [ElfSegment(p_vaddr=0x1000, p_memsz=0x1000, p_filesz=0x1000, p_flags=PF_X)]

    def expect_err(label: str, fn) -> None:
        try:
            fn()
        except SystemExit as exc:
            print(f"self-test OK ({label}): rejected ({exc})")
            return
        raise SystemExit(f"self-test FAILED ({label}): expected failure")

    # 1. Valid baseline.
    ok_disasm = (
        "Disassembly of section .text:\n"
        "0000000000001000 <base_fn>:\n"
        "    1000: 48 89 f8    movq %rdi, %rax\n"
        "    1003: c3          retq\n"
    )
    assert audit_disassembly_text("kernel", ok_disasm, segs, ()) == []
    print("self-test OK (valid baseline): accepted")

    # 2. Expected allowlisted instruction.
    al = (("kernel", ".text", "asm_fninit", "x87_init"),)
    ok_al_disasm = (
        "Disassembly of section .text:\n"
        "0000000000001000 <asm_fninit>:\n"
        "    1000: db e3    fninit\n"
        "    1002: c3       retq\n"
    )
    assert audit_disassembly_text("kernel", ok_al_disasm, segs, al) == []
    print("self-test OK (allowlisted fninit): accepted")

    # 3. Unexpected MMX instruction.
    mmx_disasm = (
        "Disassembly of section .text:\n"
        "0000000000001000 <bad_mmx>:\n"
        "    1000: 0f 77    emms\n"
    )
    assert any("forbidden mmx" in e for e in audit_disassembly_text("kernel", mmx_disasm, segs, ()))
    print("self-test OK (unexpected MMX): rejected")

    # 4. Unexpected x87 instruction.
    x87_disasm = (
        "Disassembly of section .text:\n"
        "0000000000001000 <bad_x87>:\n"
        "    1000: db 07    fildl (%rdi)\n"
    )
    assert any("forbidden x87" in e for e in audit_disassembly_text("kernel", x87_disasm, segs, ()))
    print("self-test OK (unexpected x87 fildl): rejected")

    # 5. Unexpected XMM/YMM instruction.
    simd_disasm = (
        "Disassembly of section .text:\n"
        "0000000000001000 <bad_simd>:\n"
        "    1000: 0f 28 c1    movaps %xmm1, %xmm0\n"
    )
    assert any("forbidden simd" in e for e in audit_disassembly_text("kernel", simd_disasm, segs, ()))
    print("self-test OK (unexpected XMM): rejected")

    # 6. Undecodable bytes.
    bad_bytes = (
        "Disassembly of section .text:\n"
        "0000000000001000 <bad_dec>:\n"
        "    1000: 0f ff    (bad)\n"
    )
    assert any("undecodable" in e for e in audit_disassembly_text("kernel", bad_bytes, segs, ()))
    print("self-test OK (undecodable bytes): rejected")

    # 7. Missing artifact.
    with tempfile.TemporaryDirectory() as tmp:
        expect_err(
            "missing artifact",
            lambda: parse_elf64_exec_segments_and_symbols(Path(tmp) / "nope.elf"),
        )

    # 8. Malformed allowlist (wildcard).
    expect_err(
        "wildcard allowlist",
        lambda: validate_allowlist((("kernel", ".text", "asm_*", "xsave"),)),
    )

    # 9. Incorrect symbol boundary (allowed instruction leaks into neighbor symbol).
    wrong_sym = (
        "Disassembly of section .text:\n"
        "0000000000001000 <other_fn>:\n"
        "    1000: db e3    fninit\n"
    )
    errs = audit_disassembly_text("kernel", wrong_sym, segs, al)
    assert any("forbidden x87_init" in e for e in errs) and any("stale or missing" in e for e in errs)
    print("self-test OK (wrong symbol boundary + stale entry): rejected")

    # 10. Instruction inside PF_X before any <symbol>: header.
    no_sym = (
        "Disassembly of section .text:\n"
        "    1000: 90    nop\n"
    )
    assert any("outside symbol boundary" in e for e in audit_disassembly_text("kernel", no_sym, segs, ()))
    print("self-test OK (PF_X instruction before symbol header): rejected")

    # 11. Prefixed SIMD instruction and fiadd integer x87 instruction.
    prefixed_simd = (
        "Disassembly of section .text:\n"
        "0000000000001000 <bad_pfx>:\n"
        "    1000: 66 0f 28 c1    data16 movaps %xmm1, %xmm0\n"
        "    1004: da 07          fiaddl (%rdi)\n"
        "    1006: f0 48 01 07    lock addq %rax, (%rdi)\n"
    )
    pfx_errs = audit_disassembly_text("kernel", prefixed_simd, segs, ())
    assert any("forbidden simd" in e for e in pfx_errs)
    assert any("forbidden x87" in e for e in pfx_errs)
    assert not any("addq" in e for e in pfx_errs)
    print("self-test OK (prefixed SIMD + fiadd rejected, lock addq allowed): ok")

    # 12. Extended x87 (fsincos, ffreep), AVX zeroing, XSAVE/MXCSR, YMM/ZMM/k/tmm, and AMX.
    ext_disasm = (
        "Disassembly of section .text:\n"
        "0000000000001000 <bad_ext>:\n"
        "    1000: d9 fb             fsincos\n"
        "    1002: df c0             ffreep %st(0)\n"
        "    1004: c5 f8 77          vzeroupper\n"
        "    1007: c5 fc 77          vzeroall\n"
        "    100a: 0f ae 17          ldmxcsr (%rdi)\n"
        "    100d: 48 0f ae 37       xsaveopt64 (%rdi)\n"
        "    1011: c5 fc 28 c1       vmovaps %ymm1, %ymm0\n"
        "    1015: 62 f1 7c 48 28 c1 vmovaps %zmm1, %zmm0\n"
        "    101b: c5 f8 90 c1       kmovw %k1, %k0\n"
        "    101f: c4 e2 79 49 c0    tilezero %tmm0\n"
    )
    ext_errs = audit_disassembly_text("kernel", ext_disasm, segs, ())
    for needle in (
        "forbidden x87 instruction: fsincos",
        "forbidden x87 instruction: ffreep",
        "forbidden avx_zero instruction: vzeroupper",
        "forbidden avx_zero instruction: vzeroall",
        "forbidden mxcsr instruction: ldmxcsr",
        "forbidden xsave instruction: xsaveopt64",
        "forbidden simd instruction: vmovaps %ymm1, %ymm0",
        "forbidden simd instruction: vmovaps %zmm1, %zmm0",
        "forbidden simd instruction: kmovw %k1, %k0",
        "forbidden amx instruction: tilezero %tmm0",
    ):
        assert any(needle in e for e in ext_errs), f"missing {needle!r} in {ext_errs}"
    print("self-test OK (extended x87/avx_zero/mxcsr/xsave/ymm/zmm/k/amx): rejected")

    # 13. fnstenv forbidden in kernel but allowed in ring3-integration-test user_fpu_test.
    env_disasm = (
        "Disassembly of section .text:\n"
        "0000000000001000 <ring3_integration_test::ring3_start>:\n"
        "    1000: d9 37    fnstenv (%rdi)\n"
    )
    assert any(
        "forbidden x87_env" in e for e in audit_disassembly_text("kernel", env_disasm, segs, ())
    )
    r3_al = (("ring3-integration-test", ".text", "ring3_integration_test::ring3_start", "user_fpu_test"),)
    assert audit_disassembly_text("ring3-integration-test", env_disasm, segs, r3_al) == []
    print("self-test OK (fnstenv rejected in kernel, allowed in user_fpu_test): ok")

    # 14. Empty PF_X disassembly fails closed.
    empty_errs = audit_disassembly_text("kernel", "Disassembly of section .text:\n", segs, ())
    assert any("no decoded instructions" in e for e in empty_errs)
    print("self-test OK (empty PF_X disassembly): rejected")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="Audit linked Ferrum ELFs for unexpected MMX/FP/SIMD.")
    parser.add_argument("--objdump", default="llvm-objdump", help="Path/name of llvm-objdump.")
    parser.add_argument(
        "--expected-llvm-major",
        default=DEFAULT_EXPECTED_LLVM_MAJOR,
        help="Expected LLVM major version (e.g. '23', or 'any').",
    )
    parser.add_argument(
        "--allow-absent-allowlist",
        action="store_true",
        help="Permit allowlisted symbols that were GC'd in reduced test-feature builds.",
    )
    parser.add_argument("--self-test", action="store_true", help="Run fixture self-tests.")
    parser.add_argument("artifacts", nargs="*", help="ELF paths to audit.")
    args = parser.parse_args()

    validate_allowlist(ALLOWED_INSTRUCTIONS)
    if args.self_test:
        return run_self_tests()

    ver = check_disassembler(args.objdump, args.expected_llvm_major)
    print(f"Disassembler OK: {args.objdump} (LLVM {ver})")
    if not args.artifacts:
        raise SystemExit("no ELF artifacts specified")
    for art in args.artifacts:
        audit_elf(
            Path(art),
            args.objdump,
            ALLOWED_INSTRUCTIONS,
            allow_absent_allowlist=args.allow_absent_allowlist,
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
