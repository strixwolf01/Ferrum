// SPDX-License-Identifier: GPL-2.0-or-later

/*
 * Final 256-vector x86_64 exception stubs and frame normalization.
 *
 * Error-code vectors (8, 10, 11, 12, 13, 14, 17, 21, 29, 30) already have a
 * hardware error code on the stack; all other vectors push a synthetic 0.
 * Vector 2 (NMI) routes to `_nmi_entry` (IST2, no GS, no normal locks).
 */

.section .text.exceptions,"ax",@progbits

.macro ISR_NOERR vec
.balign 16
.global _isr_stub_\vec
.type _isr_stub_\vec,@function
_isr_stub_\vec:
    push 0
    push \vec
    jmp _exception_common
.size _isr_stub_\vec, .-_isr_stub_\vec
.endm

.macro ISR_ERR vec
.balign 16
.global _isr_stub_\vec
.type _isr_stub_\vec,@function
_isr_stub_\vec:
    push \vec
    jmp _exception_common
.size _isr_stub_\vec, .-_isr_stub_\vec
.endm

.macro ISR_IRQ vec
.balign 16
.global _isr_stub_\vec
.type _isr_stub_\vec,@function
_isr_stub_\vec:
    push 0
    push \vec
    jmp _irq_common
.size _isr_stub_\vec, .-_isr_stub_\vec
.endm

.balign 16
.global _isr_stub_2
.type _isr_stub_2,@function
_isr_stub_2:
    push 0
    push 2
    jmp _nmi_entry
.size _isr_stub_2, .-_isr_stub_2

ISR_NOERR 0
ISR_NOERR 1
ISR_NOERR 3
ISR_NOERR 4
ISR_NOERR 5
ISR_NOERR 6
ISR_NOERR 7
ISR_ERR   8
ISR_NOERR 9
ISR_ERR   10
ISR_ERR   11
ISR_ERR   12
ISR_ERR   13
ISR_ERR   14
ISR_NOERR 15
ISR_NOERR 16
ISR_ERR   17
ISR_NOERR 18
ISR_NOERR 19
ISR_NOERR 20
ISR_ERR   21
ISR_NOERR 22
ISR_NOERR 23
ISR_NOERR 24
ISR_NOERR 25
ISR_NOERR 26
ISR_NOERR 27
ISR_NOERR 28
ISR_ERR   29
ISR_ERR   30
ISR_NOERR 31

.irp lo, 0,1,2,3,4,5,6,7,8,9,a,b,c,d,e,f
ISR_IRQ 0x2\lo
.endr

.irp hi, 3,4,5,6,7,8,9,a,b,c,d,e,f
.irp lo, 0,1,2,3,4,5,6,7,8,9,a,b,c,d,e,f
ISR_NOERR 0x\hi\lo
.endr
.endr

.balign 16
_exception_common:
    cli
    cld
    push rax
    push rbx
    push rcx
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    /* Bit-63 IA32_GS_BASE check after saving RAX/RCX/RDX (WP-10-DESIGN §5). */
    xor r12d, r12d
    mov ecx, 0xC0000101
    rdmsr
    test edx, edx
    js 1f
    swapgs
    mov r12d, 1
1:
    mov rdi, rsp
    mov rbp, rsp
    and rsp, -16
    call ferrum_exception_dispatch
    test rax, rax
    jz .Lexc_halt
    mov rsp, rbp
    test r12d, r12d
    jz 2f
    swapgs
2:
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rbp
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rbx
    pop rax
    add rsp, 16
    iretq
.Lexc_halt:
    cli
    hlt
    jmp .Lexc_halt

.balign 16
_nmi_entry:
    cli
    cld
    push rax
    push rbx
    push rcx
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    /* Handle swapgs window safely without assuming Kernel GS is active. */
    mov ecx, 0xC0000101
    rdmsr
    test edx, edx
    js 1f
    swapgs
1:
    mov rdi, rsp
    and rsp, -16
    call ferrum_nmi_emergency
.Lnmi_halt:
    cli
    hlt
    jmp .Lnmi_halt

.balign 16
_irq_common:
    cld
    push rax
    push rbx
    push rcx
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    /* Bit-63 IA32_GS_BASE check; record did_swapgs in callee-saved r12. */
    xor r12d, r12d
    mov ecx, 0xC0000101
    rdmsr
    test edx, edx
    js 1f
    swapgs
    mov r12d, 1
1:
    mov rdi, rsp
    mov rbp, rsp
    and rsp, -16
    call ferrum_irq_dispatch
    mov rdi, rbp
    call ferrum_irq_maybe_preempt
    mov rsp, rbp
    test r12d, r12d
    jz 2f
    swapgs
2:
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rbp
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rbx
    pop rax
    add rsp, 16
    iretq

.section .rodata.idt_stubs,"a",@progbits
.balign 8
.global _isr_stub_table
.type _isr_stub_table,@object
_isr_stub_table:
.irp v, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    .quad _isr_stub_\v
.endr
.irp hi, 2,3,4,5,6,7,8,9,a,b,c,d,e,f
.irp lo, 0,1,2,3,4,5,6,7,8,9,a,b,c,d,e,f
    .quad _isr_stub_0x\hi\lo
.endr
.endr
.size _isr_stub_table, .-_isr_stub_table
