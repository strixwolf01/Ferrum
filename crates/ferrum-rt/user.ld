/* SPDX-License-Identifier: GPL-2.0-or-later */
/* Static ET_EXEC linker script for Ferrum WP-10 Userspace Runtime. */

OUTPUT_FORMAT(elf64-x86-64)
OUTPUT_ARCH(i386:x86-64)
ENTRY(_start)

PHDRS {
    ro PT_LOAD FLAGS(4); /* R */
    rx PT_LOAD FLAGS(5); /* R | X */
    rw PT_LOAD FLAGS(6); /* R | W */
}

SECTIONS {
    . = 0x00400000;

    .rodata : ALIGN(4096) {
        *(.rodata .rodata.*)
    } :ro

    . = ALIGN(4096);
    .text : ALIGN(4096) {
        *(.text._start)
        *(.text .text.*)
    } :rx

    . = ALIGN(4096);
    .data : ALIGN(4096) {
        *(.data .data.*)
        *(.got .got.*)
    } :rw

    .bss : ALIGN(4096) {
        *(.bss .bss.*)
        *(COMMON)
    } :rw

    /DISCARD/ : {
        *(.eh_frame*)
        *(.note*)
        *(.comment*)
        *(.interp*)
        *(.dynamic*)
        *(.dynsym*)
        *(.dynstr*)
        *(.plt*)
        *(.tdata*)
        *(.tbss*)
    }
}
