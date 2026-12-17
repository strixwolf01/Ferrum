#!/usr/bin/env python3
"""Validate the structural ELF and first-instruction IDT contract."""

from __future__ import annotations

import struct
import sys
from pathlib import Path

PT_LOAD = 1
PF_X = 1
PF_W = 2
KERNEL_MIN_VADDR = 0xFFFFFFFF80000000
IDT_ENTRY_COUNT = 256
IDT_ENTRY_SIZE = 16
IDT_SIZE = IDT_ENTRY_COUNT * IDT_ENTRY_SIZE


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
    e_shoff = struct.unpack_from("<Q", data, 40)[0]
    e_phentsize, e_phnum = struct.unpack_from("<HH", data, 54)
    e_shentsize, e_shnum = struct.unpack_from("<HH", data, 58)

    if e_phentsize < 56 or e_phnum == 0:
        fail("invalid or empty program-header table")
    if e_shentsize < 64 or e_shnum == 0:
        fail("invalid or empty section-header table")

    ph_end = e_phoff + e_phentsize * e_phnum
    sh_end = e_shoff + e_shentsize * e_shnum
    if ph_end > len(data) or sh_end > len(data):
        fail("ELF header table extends beyond the file")

    load_segments: list[tuple[int, int, int, int, int]] = []
    executable_entry_found = False

    for index in range(e_phnum):
        offset = e_phoff + index * e_phentsize
        p_type, p_flags, p_offset, p_vaddr, _p_paddr, p_filesz, p_memsz, p_align = (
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
        if p_offset + p_filesz > len(data):
            fail(f"PT_LOAD {index} file range extends beyond the ELF")

        end = p_vaddr + p_memsz
        if end < p_vaddr:
            fail(f"PT_LOAD {index} virtual range overflows")
        if p_flags & PF_X and p_vaddr <= e_entry < end:
            executable_entry_found = True

        load_segments.append((p_vaddr, end, p_flags, p_offset, p_filesz))

    if not load_segments:
        fail("no PT_LOAD segments found")
    if not executable_entry_found:
        fail("ELF entry point is not inside an executable PT_LOAD segment")
    if e_entry != KERNEL_MIN_VADDR:
        fail(f"entry must equal the initial-IDT fixed base 0x{KERNEL_MIN_VADDR:016x}")

    def file_offset_for_vaddr(address: int, size: int) -> tuple[int, int]:
        for start, end, flags, offset, file_size in load_segments:
            if start <= address and address + size <= end:
                relative = address - start
                if relative + size > file_size:
                    fail(f"virtual range 0x{address:x} is not file-backed")
                return offset + relative, flags
        fail(f"virtual range 0x{address:x} is not in a PT_LOAD segment")

    def read_symbol_table() -> dict[str, tuple[int, int]]:
        symbols: dict[str, tuple[int, int]] = {}
        for index in range(e_shnum):
            sh_offset = e_shoff + index * e_shentsize
            (
                _name, sh_type, _flags, _addr, offset, size, link, _info,
                _align, entsize,
            ) = struct.unpack_from("<IIQQQQIIQQ", data, sh_offset)
            if sh_type != 2:  # SHT_SYMTAB
                continue
            if entsize < 24 or link >= e_shnum:
                fail("malformed ELF symbol table")
            str_header = e_shoff + link * e_shentsize
            str_offset, str_size = struct.unpack_from("<QQ", data, str_header + 24)
            strings = data[str_offset : str_offset + str_size]
            if len(strings) != str_size or offset + size > len(data):
                fail("symbol or string table extends beyond the ELF")
            for pos in range(offset, offset + size, entsize):
                name_off, _info, _other, _shndx, value, sym_size = struct.unpack_from(
                    "<IBBHQQ", data, pos
                )
                if name_off >= len(strings):
                    continue
                end = strings.find(b"\0", name_off)
                if end < 0:
                    continue
                name = strings[name_off:end].decode("ascii", errors="ignore")
                if name:
                    symbols[name] = (value, sym_size)
        return symbols

    symbols = read_symbol_table()
    for required in ("_start", "ferrum_kernel_entry", "_early_exception_halt", "_early_idt", "_early_idtr", "_kernel_gdt", "_kernel_gdtr", "_kernel_tss", "__entry_stack_bottom", "__entry_stack_top", "__df_ist_bottom", "__df_ist_top", "__nmi_ist_bottom", "__nmi_ist_top", "__mc_ist_bottom", "__mc_ist_top"):
        if required not in symbols:
            fail(f"required symbol {required} is missing")

    start, start_size = symbols["_start"]
    rust_entry, rust_entry_size = symbols["ferrum_kernel_entry"]
    early_handler, _early_handler_size = symbols["_early_exception_halt"]
    idt_address, idt_symbol_size = symbols["_early_idt"]
    idtr_address, idtr_symbol_size = symbols["_early_idtr"]
    gdt_address, gdt_size = symbols["_kernel_gdt"]
    gdtr_address, gdtr_size = symbols["_kernel_gdtr"]
    tss_address, tss_size = symbols["_kernel_tss"]
    stack_bottom, stack_size = symbols["__entry_stack_bottom"]
    stack_top, _stack_top_size = symbols["__entry_stack_top"]
    ist_stacks = [
        (symbols["__df_ist_bottom"][0], symbols["__df_ist_bottom"][1], symbols["__df_ist_top"][0], "DF"),
        (symbols["__nmi_ist_bottom"][0], symbols["__nmi_ist_bottom"][1], symbols["__nmi_ist_top"][0], "NMI"),
        (symbols["__mc_ist_bottom"][0], symbols["__mc_ist_bottom"][1], symbols["__mc_ist_top"][0], "MC"),
    ]

    if start != KERNEL_MIN_VADDR or start != e_entry:
        fail("_start does not match the ELF entry and fixed higher-half base")
    if early_handler != KERNEL_MIN_VADDR + 0x1000:
        fail("early terminal exception handler does not match the fixed IDT target")
    if idt_symbol_size != IDT_SIZE:
        fail(f"initial IDT symbol must be exactly {IDT_SIZE} bytes")
    if idtr_symbol_size != 10:
        fail("initial IDTR pseudo-descriptor must be exactly 10 bytes")
    if gdt_size != 72 or gdtr_size != 10 or tss_size != 104:
        fail("Kernel GDT/GDTR/TSS sizes do not match the architectural layout")
    if stack_size != 262144 or stack_top - stack_bottom != 262144:
        fail("Kernel Entry Stack must be exactly 256 KiB")
    if stack_bottom & 0xFFF or stack_top & 0xFFF:
        fail("Kernel Entry Stack bounds must be page-aligned")
    stack_segment = next(
        (segment for segment in load_segments
         if segment[0] <= stack_bottom and stack_top <= segment[1]),
        None,
    )
    if stack_segment is None or not stack_segment[2] & PF_W or stack_segment[2] & PF_X:
        fail("Kernel Entry Stack must be inside a writable, non-executable PT_LOAD")
    for bottom, size, top, label in ist_stacks:
        if size != 16384 or top - bottom != 16384:
            fail(f"{label} IST stack must be exactly 16 KiB")
        if bottom & 0xFFF or top & 0xFFF:
            fail(f"{label} IST stack bounds must be page-aligned")
        segment = next(
            (entry for entry in load_segments if entry[0] <= bottom and top <= entry[1]),
            None,
        )
        if segment is None or not segment[2] & PF_W or segment[2] & PF_X:
            fail(f"{label} IST stack must be inside a writable, non-executable PT_LOAD")

    entry_offset, entry_flags = file_offset_for_vaddr(start, 3)
    if not entry_flags & PF_X:
        fail("entry instruction is not in an executable segment")
    if data[entry_offset : entry_offset + 3] != b"\x0f\x01\x1d":
        fail("first instruction at _start is not RIP-relative LIDT")

    if start_size < 13:
        fail("_start symbol size is unexpectedly small")
    start_full_offset, _ = file_offset_for_vaddr(start, start_size)
    start_bytes = data[start_full_offset : start_full_offset + start_size]
    # Expected tail of _start: `and rsp, -16` (48 83 e4 f0), `call rel32` (e8 ..),
    # followed by terminal halt loop `cli; hlt; jmp -2` (fa f4 eb fc).
    tail = start_bytes[-13:]
    if tail[:4] != b"\x48\x83\xe4\xf0" or tail[4] != 0xE8 or tail[9:13] != b"\xfa\xf4\xeb\xfc":
        fail("_start tail must align RSP, call ferrum_kernel_entry, and halt on unexpected return")
    rel32 = struct.unpack_from("<i", tail, 5)[0]
    call_next_vaddr = start + start_size - 4
    if call_next_vaddr + rel32 != rust_entry:
        fail("_start call target does not resolve to ferrum_kernel_entry")

    if rust_entry_size == 0 or rust_entry_size > 16:
        fail(f"ferrum_kernel_entry size ({rust_entry_size}) is unexpected for terminal entry")
    rust_offset, rust_flags = file_offset_for_vaddr(rust_entry, rust_entry_size)
    if not rust_flags & PF_X or rust_flags & PF_W:
        fail("ferrum_kernel_entry must reside in an executable, non-writable PT_LOAD")
    rust_bytes = data[rust_offset : rust_offset + rust_entry_size]
    if b"\xc3" in rust_bytes or rust_bytes[-4:] != b"\xfa\xf4\xeb\xfc":
        fail("ferrum_kernel_entry must be non-returning and end in cli; hlt; jmp")

    gdt_offset, gdt_flags = file_offset_for_vaddr(gdt_address, 72)
    if not gdt_flags & PF_W or gdt_flags & PF_X:
        fail("Kernel GDT storage must be writable and non-executable during setup")
    if file_offset_for_vaddr(gdtr_address, 10)[1] & (PF_W | PF_X):
        fail("Kernel GDTR pseudo-descriptor must be read-only and non-executable")
    gdt_values = struct.unpack_from("<9Q", data, gdt_offset)
    expected_gdt = (
        0x0000000000000000,
        0x00009A000000FFFF,
        0x000092000000FFFF,
        0x00CF9A000000FFFF,
        0x00CF92000000FFFF,
        0x00AF9A000000FFFF,
        0x00CF92000000FFFF,
        0x0000000000000000,
        0x0000000000000000,
    )
    if gdt_values != expected_gdt:
        fail("Kernel GDT fixed descriptors or TSS descriptor placeholder are invalid")
    gdtr_offset, _gdtr_flags = file_offset_for_vaddr(gdtr_address, 10)
    gdtr_limit, gdtr_base = struct.unpack_from("<HQ", data, gdtr_offset)
    if gdtr_limit != 71 or gdtr_base != gdt_address:
        fail("Kernel GDTR limit/base does not describe the complete GDT")
    tss_segment = next(
        (segment for segment in load_segments
         if segment[0] <= tss_address and tss_address + tss_size <= segment[1]),
        None,
    )
    if tss_segment is None or not tss_segment[2] & PF_W or tss_segment[2] & PF_X:
        fail("Kernel TSS must be inside a writable, non-executable PT_LOAD")

    idtr_offset, idtr_flags = file_offset_for_vaddr(idtr_address, 10)
    if idtr_flags & (PF_W | PF_X):
        fail("initial IDTR must reside in read-only, non-executable memory")
    idtr_limit, idtr_base = struct.unpack_from("<HQ", data, idtr_offset)
    if idtr_limit != IDT_SIZE - 1 or idtr_base != idt_address:
        fail("initial IDTR limit/base does not describe the complete initial IDT")

    idt_offset, idt_flags = file_offset_for_vaddr(idt_address, IDT_SIZE)
    if idt_flags & (PF_W | PF_X):
        fail("initial IDT must reside in read-only, non-executable memory")

    expected_gate = struct.pack(
        "<HHBBHI",
        0x1000,       # offset[15:0] for 0xffffffff80001000
        0x0028,       # Limine x86-64 long-mode code selector
        0x00,         # IST disabled until TSS is installed
        0x8E,         # Present, DPL 0, 64-bit interrupt gate
        0x8000,       # offset[31:16]
        0xFFFFFFFF,   # offset[63:32]
    ) + struct.pack("<I", 0)
    if len(expected_gate) != IDT_ENTRY_SIZE:
        fail("internal IDT gate validation size error")
    for vector in range(IDT_ENTRY_COUNT):
        actual = data[idt_offset + vector * IDT_ENTRY_SIZE :
                      idt_offset + (vector + 1) * IDT_ENTRY_SIZE]
        if actual != expected_gate:
            fail(f"initial IDT vector {vector} has an invalid gate")

    print(
        f"Kernel ELF OK: {path} "
        f"(entry=0x{e_entry:016x}, PT_LOAD={len(load_segments)}, "
        f"initial-IDT={IDT_ENTRY_COUNT} valid gates, first instruction=LIDT, "
        f"entry-stack={stack_size // 1024} KiB, "
        f"GDT=72 bytes, TSS={tss_size} bytes, IST=3x16 KiB)"
    )


if __name__ == "__main__":
    main()
