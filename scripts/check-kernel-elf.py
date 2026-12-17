#!/usr/bin/env python3
"""Validate the structural ELF contract for the x86_64 Ferrum Kernel image."""

from __future__ import annotations

import struct
import sys
from pathlib import Path

PT_LOAD = 1
PF_X = 1
PF_W = 2
KERNEL_MIN_VADDR = 0xFFFFFFFF80000000


def fail(message: str) -> None:
    raise SystemExit(f"Kernel ELF validation failed: {message}")


def main() -> None:
    if len(sys.argv) != 2:
        fail("usage: check-kernel-elf.py PATH")

    path = Path(sys.argv[1])
    data = path.read_bytes()
    if len(data) < 64:
        fail("file is shorter than an ELF64 header")

    ident = data[:16]
    if ident[:4] != b"\x7fELF" or ident[4] != 2 or ident[5] != 1 or ident[6] != 1:
        fail("expected ELF64, little-endian, current-version image")

    e_type, e_machine = struct.unpack_from("<HH", data, 16)
    if e_type != 2:
        fail(f"expected ET_EXEC (2), got {e_type}")
    if e_machine != 62:
        fail(f"expected EM_X86_64 (62), got {e_machine}")

    e_entry = struct.unpack_from("<Q", data, 24)[0]
    e_phoff = struct.unpack_from("<Q", data, 32)[0]
    e_phentsize, e_phnum = struct.unpack_from("<HH", data, 54)

    if e_phentsize < 56 or e_phnum == 0:
        fail("invalid or empty program-header table")
    table_end = e_phoff + e_phentsize * e_phnum
    if table_end > len(data):
        fail("program-header table extends beyond the file")

    load_segments: list[tuple[int, int, int, int]] = []
    executable_entry_found = False

    for index in range(e_phnum):
        offset = e_phoff + index * e_phentsize
        p_type, p_flags, _p_offset, p_vaddr, _p_paddr, p_filesz, p_memsz, p_align = (
            struct.unpack_from("<IIQQQQQQ", data, offset)
        )
        if p_type != PT_LOAD:
            continue

        if p_filesz > p_memsz:
            fail(f"PT_LOAD {index} has p_filesz greater than p_memsz")
        if p_vaddr < KERNEL_MIN_VADDR:
            fail(f"PT_LOAD {index} is below the Limine higher-half minimum")
        if p_flags & PF_W and p_flags & PF_X:
            fail(f"PT_LOAD {index} is writable and executable")
        if p_align < 0x1000:
            fail(f"PT_LOAD {index} alignment is smaller than 4 KiB")

        end = p_vaddr + p_memsz
        if end < p_vaddr:
            fail(f"PT_LOAD {index} virtual range overflows")
        if p_flags & PF_X and p_vaddr <= e_entry < end:
            executable_entry_found = True

        load_segments.append((p_vaddr, end, p_flags, p_align))

    if not load_segments:
        fail("no PT_LOAD segments found")
    if not executable_entry_found:
        fail("ELF entry point is not inside an executable PT_LOAD segment")

    print(
        f"Kernel ELF OK: {path} "
        f"(entry=0x{e_entry:016x}, PT_LOAD={len(load_segments)})"
    )


if __name__ == "__main__":
    main()
