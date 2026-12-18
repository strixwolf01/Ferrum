/* SPDX-License-Identifier: GPL-2.0-or-later */

OUTPUT_FORMAT(elf64-x86-64)
OUTPUT_ARCH(i386:x86-64)
ENTRY(_start)

PHDRS
{
    text   PT_LOAD FLAGS(5); /* Read + Execute */
    rodata PT_LOAD FLAGS(4); /* Read only */
    data   PT_LOAD FLAGS(6); /* Read + Write */
}

SECTIONS
{
    . = 0xffffffff80000000;
    __kernel_image_start = .;

    .text ALIGN(0x1000) :
    {
        __text_start = .;
        KEEP(*(.text.entry))
        . = ALIGN(0x1000);
        KEEP(*(.text.early_exception))
        *(.text .text.*)
        . = ALIGN(0x1000);
        __text_end = .;
    } :text

    .rodata ALIGN(0x1000) :
    {
        __rodata_start = .;
        *(.rodata .rodata.*)
        . = ALIGN(0x1000);
        __rodata_end = .;
    } :rodata

    /*
     * Limine request objects are writable protocol handoff storage: keep them
     * in the RW load segment so the bootloader can publish response pointers.
     */
    .requests ALIGN(0x1000) :
    {
        __data_start = .;
        KEEP(*(.requests_start_marker))
        KEEP(*(.requests))
        KEEP(*(.requests_end_marker))
    } :data

    .data ALIGN(0x1000) :
    {
        *(.data .data.*)
        *(.got .got.*)
    } :data

    .bss (NOLOAD) : ALIGN(0x1000)
    {
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(0x1000);
        __bss_end = .;
    } :data

    __kernel_image_end = .;

    ASSERT(_start == 0xffffffff80000000,
           "_start must remain at the fixed higher-half base used by the initial IDT")
    ASSERT(_early_exception_halt == 0xffffffff80001000,
           "early exception handler must remain at the fixed address encoded in the initial IDT")
    ASSERT(SIZEOF(.rodata) >= 4096,
           "initial IDT must be retained in read-only Kernel image memory")
    ASSERT((__entry_stack_bottom & 0xFFF) == 0,
           "Kernel Entry Stack bottom must be page-aligned")
    ASSERT((__entry_stack_top & 0xFFF) == 0,
           "Kernel Entry Stack top must be page-aligned")
    ASSERT((__entry_stack_top - __entry_stack_bottom) == 262144,
           "Kernel Entry Stack must reserve exactly 256 KiB")
    ASSERT((__df_ist_bottom & 0xFFF) == 0 && (__df_ist_top & 0xFFF) == 0,
           "Double Fault IST bounds must be page-aligned")
    ASSERT((__nmi_ist_bottom & 0xFFF) == 0 && (__nmi_ist_top & 0xFFF) == 0,
           "NMI IST bounds must be page-aligned")
    ASSERT((__mc_ist_bottom & 0xFFF) == 0 && (__mc_ist_top & 0xFFF) == 0,
           "Machine Check IST bounds must be page-aligned")
    ASSERT((__df_ist_top - __df_ist_bottom) == 16384,
           "Double Fault IST must reserve exactly 16 KiB")
    ASSERT((__nmi_ist_top - __nmi_ist_bottom) == 16384,
           "NMI IST must reserve exactly 16 KiB")
    ASSERT((__mc_ist_top - __mc_ist_bottom) == 16384,
           "Machine Check IST must reserve exactly 16 KiB")

    /DISCARD/ :
    {
        *(.eh_frame .eh_frame.*)
        *(.comment)
        *(.note .note.*)
        *(.interp)
        *(.dynamic)
        *(.dynsym)
        *(.dynstr)
        *(.gnu.hash)
        *(.hash)
    }
}
