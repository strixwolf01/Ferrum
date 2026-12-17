// SPDX-License-Identifier: GPL-2.0-or-later

/*
 * The first instruction must install a valid IDT. Limine deliberately leaves
 * IDTR undefined at x86-64 entry, so no other instruction may precede LIDT.
 *
 * The early table points every vector at a separate bounded Assembly-only
 * terminal handler. It never re-enters initialization, reads the exception
 * frame, touches GS, calls Rust, or uses ordinary diagnostics.
 */

.section .text.entry,"ax",@progbits
.global _start
.type _start,@function
_start:
    lidt [rip + _early_idtr]
    cli
    cld

    /* Switch without touching the bootloader-owned stack. */
    lea rsp, [rip + __entry_stack_top]
    and rsp, -16
    push 0x2
    popfq

    /* Build a zeroed 64-bit TSS before making its descriptor visible. */
    lea rdi, [rip + _kernel_tss]
    xor eax, eax
    mov ecx, 13
    rep stosq

    lea rax, [rip + __entry_stack_top]
    mov qword ptr [rip + _kernel_tss + 4], rax
    lea rax, [rip + __df_ist_top]
    mov qword ptr [rip + _kernel_tss + 36], rax
    lea rax, [rip + __nmi_ist_top]
    mov qword ptr [rip + _kernel_tss + 44], rax
    lea rax, [rip + __mc_ist_top]
    mov qword ptr [rip + _kernel_tss + 52], rax
    mov word ptr [rip + _kernel_tss + 102], 104

    /* Encode the 16-byte available-TSS descriptor at GDT selector 0x38. */
    lea rax, [rip + _kernel_tss]
    mov rdx, rax
    and rdx, 0xffff
    shl rdx, 16
    mov rcx, rax
    shr rcx, 16
    and rcx, 0xff
    shl rcx, 32
    or rdx, rcx
    mov rcx, rax
    shr rcx, 24
    and rcx, 0xff
    shl rcx, 56
    or rdx, rcx
    mov rcx, 0x0000890000000067
    or rdx, rcx
    mov qword ptr [rip + _kernel_gdt + 56], rdx
    mov rcx, rax
    shr rcx, 32
    mov qword ptr [rip + _kernel_gdt + 64], rcx

    /* Load the Kernel-owned GDT and reload CS through a far return. */
    lgdt [rip + _kernel_gdtr]
    push 0x28
    lea rax, [rip + .Lreload_cs]
    push rax
    retfq

.Lreload_cs:
    mov ax, 0x30
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov ax, 0x38
    ltr ax

    /* Ensure System V AMD64 16-byte RSP alignment immediately before `call`. */
    and rsp, -16
    call ferrum_kernel_entry

.Learly_halt:
    cli
    hlt
    jmp .Learly_halt
.size _start, .-_start

.section .text.early_exception,"ax",@progbits
.global _early_exception_halt
.type _early_exception_halt,@function
_early_exception_halt:
    cli
    cld
.Lexception_halt:
    hlt
    jmp .Lexception_halt
.size _early_exception_halt, .-_early_exception_halt

/*
 * The terminal handler is linker-asserted to be exactly
 * 0xffffffff80001000. The gate offset below encodes that fixed canonical
 * address. Keeping the handler on a separate page prevents an exception after
 * GDT/TSS activation from re-running the entry initialization sequence.
 */
.section .rodata.idt,"a",@progbits
.balign 16
.global _early_idt
.type _early_idt,@object
_early_idt:
.rept 256
    .word 0x1000
    .word 0x0028
    .byte 0x00
    .byte 0x8e
    .word 0x8000
    .long 0xffffffff
    .long 0x00000000
.endr
.size _early_idt, .-_early_idt

.balign 2
.global _early_idtr
.type _early_idtr,@object
_early_idtr:
    .word 4095
    .quad _early_idt
.size _early_idtr, .-_early_idtr

.section .bss.stack.entry,"aw",@nobits
.balign 4096
.global __entry_stack_bottom
.type __entry_stack_bottom,@object
__entry_stack_bottom:
    .zero 262144
.size __entry_stack_bottom, .-__entry_stack_bottom

.global __entry_stack_top
.type __entry_stack_top,@object
__entry_stack_top:
.size __entry_stack_top, 0

/* Kernel-owned GDT: Limine-compatible selector positions, plus a TSS slot. */
.section .data.gdt,"aw",@progbits
.balign 16
.global _kernel_gdt
.type _kernel_gdt,@object
_kernel_gdt:
    .quad 0x0000000000000000
    .quad 0x00009a000000ffff
    .quad 0x000092000000ffff
    .quad 0x00cf9a000000ffff
    .quad 0x00cf92000000ffff
    .quad 0x00af9a000000ffff
    .quad 0x00cf92000000ffff
    .quad 0x0000000000000000
    .quad 0x0000000000000000
.size _kernel_gdt, .-_kernel_gdt

.section .rodata.gdt,"a",@progbits
.balign 2
.global _kernel_gdtr
.type _kernel_gdtr,@object
_kernel_gdtr:
    .word 71
    .quad _kernel_gdt
.size _kernel_gdtr, .-_kernel_gdtr

.section .bss.tss,"aw",@nobits
.balign 16
.global _kernel_tss
.type _kernel_tss,@object
_kernel_tss:
    .zero 104
.size _kernel_tss, .-_kernel_tss

.section .bss.stack.ist_df,"aw",@nobits
.balign 4096
.global __df_ist_bottom
.type __df_ist_bottom,@object
__df_ist_bottom:
    .zero 16384
.size __df_ist_bottom, .-__df_ist_bottom
.global __df_ist_top
.type __df_ist_top,@object
__df_ist_top:
.size __df_ist_top, 0

.section .bss.stack.ist_nmi,"aw",@nobits
.balign 4096
.global __nmi_ist_bottom
.type __nmi_ist_bottom,@object
__nmi_ist_bottom:
    .zero 16384
.size __nmi_ist_bottom, .-__nmi_ist_bottom
.global __nmi_ist_top
.type __nmi_ist_top,@object
__nmi_ist_top:
.size __nmi_ist_top, 0

.section .bss.stack.ist_mc,"aw",@nobits
.balign 4096
.global __mc_ist_bottom
.type __mc_ist_bottom,@object
__mc_ist_bottom:
    .zero 16384
.size __mc_ist_bottom, .-__mc_ist_bottom
.global __mc_ist_top
.type __mc_ist_top,@object
__mc_ist_top:
.size __mc_ist_top, 0
