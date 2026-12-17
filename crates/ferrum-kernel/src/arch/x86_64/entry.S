// SPDX-License-Identifier: GPL-2.0-or-later

.section .text.entry,"ax",@progbits
.global _start
.type _start,@function
_start:
    cli
.Lentry_halt:
    hlt
    jmp .Lentry_halt
.size _start, .-_start
