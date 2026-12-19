// SPDX-License-Identifier: GPL-2.0-or-later

/*
 * WP-10 x86_64 SYSCALL/SYSRETQ/IRETQ boundary, fault-contained user-copy helper,
 * and initial Ring 3 thread entry trampoline (`WP-10-DESIGN.md` §4–§6, §10).
 *
 * CpuLocal offsets (verified by compile-time assertions in cpu_local.rs):
 *   +8  : magic (0x4645_5252_554d_4753)
 *   +16 : current_kernel_rsp
 *   +24 : user_rsp_scratch
 *   +32 : current_thread_slot (u32)
 *   +40 : user_copy_active (u64)
 *   +48 : user_copy_landing_rip (u64)
 *   +56 : user_copy_start (u64)
 *   +64 : user_copy_end (u64)
 */

.section .text.syscall,"ax",@progbits

.balign 16
.global _syscall_entry
.type _syscall_entry,@function
_syscall_entry:
    /* Hardware already set CS=0x28, SS=0x30, RCX=user_rip, R11=user_rflags, IF=0, DF=0. */
    swapgs
    mov gs:[24], rsp        /* save user_rsp */
    mov rsp, gs:[16]        /* switch to active Thread's Kernel stack */

    /* Build canonical 144-byte SyscallFrame (18 qwords). */
    push 0x53               /* +136 user_ss */
    push qword ptr gs:[24]  /* +128 user_rsp */
    push r11                /* +120 user_rflags (sanitized in Rust) */
    push 0x5B               /* +112 user_cs */
    push rcx                /* +104 user_rip */
    push rax                /* +96  rax */
    push rdx                /* +88  rdx */
    push rsi                /* +80  rsi */
    push rdi                /* +72  rdi */
    push r8                 /* +64  r8  */
    push r9                 /* +56  r9  */
    push r10                /* +48  r10 */
    push rbx                /* +40  rbx */
    push rbp                /* +32  rbp */
    push r12                /* +24  r12 */
    push r13                /* +16  r13 */
    push r14                /* +8   r14 */
    push r15                /* +0   r15 */

    /* Validate CpuLocal magic and active thread before ordinary Rust. */
    mov rax, 0x46455252554d4753
    cmp gs:[8], rax
    jne .Lsys_fatal
    cmp dword ptr gs:[32], 0xFFFFFFFF
    je .Lsys_fatal

    mov rdi, rsp
    mov rbp, rsp
    and rsp, -16
    call ferrum_syscall_dispatch
    mov rsp, rbp

    /* Return value in RAX: 0 = SYSRETQ, 1 = IRETQ, 2 = FatalTerminate */
    cmp rax, 0
    je .Lsys_sysretq
    cmp rax, 1
    je .Lsys_iretq
    jmp .Lsys_fatal_thread

.Lsys_sysretq:
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    add rsp, 40             /* skip r10, r9, r8, rdi, rsi (zeroed below) */
    pop rdx                 /* scalar return result */
    pop rax                 /* status code */
    pop rcx                 /* user_rip */
    add rsp, 8              /* skip user_cs */
    pop r11                 /* sanitized user_rflags */
    pop rsp                 /* user_rsp */
    xor rdi, rdi
    xor rsi, rsi
    xor r8, r8
    xor r9, r9
    xor r10, r10
    swapgs
    sysretq

.Lsys_iretq:
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    pop r10
    pop r9
    pop r8
    pop rdi
    pop rsi
    pop rdx
    pop rax
    /* Top of stack is now [user_rip, user_cs, user_rflags, user_rsp, user_ss]. */
    swapgs
    iretq

.Lsys_fatal_thread:
    mov rdi, rsp
    and rsp, -16
    call ferrum_user_return_fatal
.Lsys_fatal:
    cli
    hlt
    jmp .Lsys_fatal
.size _syscall_entry, .-_syscall_entry

/*
 * Fault-contained byte copy helper:
 *   extern "C" fn _user_copy_bytes(
 *       dst: *mut u8,       // rdi
 *       src: *const u8,     // rsi
 *       len: usize,         // rdx
 *       fault_start: u64,   // rcx
 *       fault_end: u64,     // r8
 *   ) -> u64;               // 0 = ok, 1 = contained #PF
 */
.balign 16
.global _user_copy_bytes
.type _user_copy_bytes,@function
_user_copy_bytes:
    mov gs:[56], rcx        /* user_copy_start */
    mov gs:[64], r8         /* user_copy_end */
    lea r9, [rip + .L_ucopy_fault]
    mov gs:[48], r9         /* user_copy_landing_rip */
    mov qword ptr gs:[40], 1 /* user_copy_active = 1 */
    xor r9d, r9d
.global _user_copy_insn_start
_user_copy_insn_start:
    cmp r9, rdx
    jae .L_ucopy_done
    mov al, byte ptr [rsi + r9]
    mov byte ptr [rdi + r9], al
    inc r9
    jmp _user_copy_insn_start
.global _user_copy_insn_end
_user_copy_insn_end:
.L_ucopy_done:
    mov qword ptr gs:[40], 0
    xor eax, eax
    ret
.L_ucopy_fault:
    mov qword ptr gs:[40], 0
    mov eax, 1
    ret
.size _user_copy_bytes, .-_user_copy_bytes

/*
 * Enters Ring 3 for the first time using a synthetic SyscallFrame at `rdi`.
 */
.balign 16
.global _user_thread_enter
.type _user_thread_enter,@function
_user_thread_enter:
    cli
    mov rsp, rdi
    jmp .Lsys_iretq
.size _user_thread_enter, .-_user_thread_enter
