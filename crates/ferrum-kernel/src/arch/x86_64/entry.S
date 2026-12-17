// SPDX-License-Identifier: GPL-2.0-or-later

/*
 * The first instruction must install a valid IDT. Limine deliberately leaves
 * IDTR undefined at x86-64 entry, so no other instruction may precede LIDT.
 *
 * The early table points every vector at _start. _start is also the bounded,
 * Assembly-only terminal handler: an exception re-enters it, reloads the same
 * valid IDT, disables maskable interrupts, and halts without touching a stack
 * frame, GS, Rust, or ordinary diagnostics.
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

.Learly_halt:
    hlt
    jmp .Learly_halt
.size _start, .-_start

/*
 * _start is linker-asserted to be exactly 0xffffffff80000000. The gate offset
 * below therefore encodes that fixed canonical address:
 *   offset[15:0]  = 0x0000
 *   offset[31:16] = 0x8000
 *   offset[63:32] = 0xffffffff
 *
 * This avoids runtime construction or pre-LIDT instructions. The linker
 * assertion makes the address dependency an enforced image invariant.
 */
.section .rodata.idt,"a",@progbits
.balign 16
.global _early_idt
.type _early_idt,@object
_early_idt:
.rept 256
    .word 0x0000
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
