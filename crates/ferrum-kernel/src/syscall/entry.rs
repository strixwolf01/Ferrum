// SPDX-License-Identifier: GPL-2.0-or-later

//! Canonical 144-byte `SyscallFrame`, `RFLAGS` sanitization, and return-path selection
//! (`WP-10-DESIGN.md` §4.2–§4.3).

use crate::arch::x86_64::gdt_tss::{USER_CODE_SELECTOR, USER_DATA_SELECTOR};
use crate::vmm::USER_HALF_END;

/// Preserves only `CF(0), PF(2), AF(4), ZF(6), SF(7), OF(11)`; clears `DF(10)`.
pub const USER_RFLAGS_PRESERVE_MASK: u64 = 0x0000_0000_0000_08D5;
/// Forces `IF(9)` and architectural reserved bit `1`.
pub const USER_RFLAGS_FORCE_MASK: u64 = 0x0000_0000_0000_0202;

/// Canonical `RFLAGS` sanitization (`WP-10-DESIGN.md` §4.3).
pub const fn sanitize_user_rflags(rflags: u64) -> u64 {
    (rflags & USER_RFLAGS_PRESERVE_MASK) | USER_RFLAGS_FORCE_MASK
}

/// Canonical 144-byte (`18` `u64`s), 16-byte-aligned `SyscallFrame` built by `_syscall_entry`.
#[repr(C, align(16))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyscallFrame {
    pub r15: u64,         // +0
    pub r14: u64,         // +8
    pub r13: u64,         // +16
    pub r12: u64,         // +24
    pub rbp: u64,         // +32
    pub rbx: u64,         // +40
    pub r10: u64,         // +48
    pub r9: u64,          // +56
    pub r8: u64,          // +64
    pub rdi: u64,         // +72
    pub rsi: u64,         // +80
    pub rdx: u64,         // +88
    pub rax: u64,         // +96
    pub user_rip: u64,    // +104
    pub user_cs: u64,     // +112
    pub user_rflags: u64, // +120
    pub user_rsp: u64,    // +128
    pub user_ss: u64,     // +136
}

const _: () = assert!(core::mem::size_of::<SyscallFrame>() == 144);
const _: () = assert!(core::mem::align_of::<SyscallFrame>() == 16);
const _: () = assert!(core::mem::offset_of!(SyscallFrame, r15) == 0);
const _: () = assert!(core::mem::offset_of!(SyscallFrame, rbx) == 40);
const _: () = assert!(core::mem::offset_of!(SyscallFrame, r10) == 48);
const _: () = assert!(core::mem::offset_of!(SyscallFrame, rdi) == 72);
const _: () = assert!(core::mem::offset_of!(SyscallFrame, rsi) == 80);
const _: () = assert!(core::mem::offset_of!(SyscallFrame, rdx) == 88);
const _: () = assert!(core::mem::offset_of!(SyscallFrame, rax) == 96);
const _: () = assert!(core::mem::offset_of!(SyscallFrame, user_rip) == 104);
const _: () = assert!(core::mem::offset_of!(SyscallFrame, user_cs) == 112);
const _: () = assert!(core::mem::offset_of!(SyscallFrame, user_rflags) == 120);
const _: () = assert!(core::mem::offset_of!(SyscallFrame, user_rsp) == 128);
const _: () = assert!(core::mem::offset_of!(SyscallFrame, user_ss) == 136);

impl SyscallFrame {
    pub const fn zeroed() -> Self {
        Self {
            r15: 0,
            r14: 0,
            r13: 0,
            r12: 0,
            rbp: 0,
            rbx: 0,
            r10: 0,
            r9: 0,
            r8: 0,
            rdi: 0,
            rsi: 0,
            rdx: 0,
            rax: 0,
            user_rip: 0,
            user_cs: USER_CODE_SELECTOR as u64,
            user_rflags: USER_RFLAGS_FORCE_MASK,
            user_rsp: 0,
            user_ss: USER_DATA_SELECTOR as u64,
        }
    }
}

#[repr(u64)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReturnPath {
    Sysretq = 0,
    Iretq = 1,
    FatalTerminate = 2,
}

/// Validates user return state and selects `SYSRETQ`, `IRETQ` fallback, or fatal
/// Thread termination. Non-canonical or kernel-half `RIP`/`RSP` or bad selectors
/// NEVER take the `IRETQ` fallback (`WP-10-DESIGN.md` §4.3).
pub const fn classify_return_path(frame: &SyscallFrame, force_iretq: bool) -> ReturnPath {
    let max_user = USER_HALF_END - 1;
    if frame.user_rip > max_user || frame.user_rsp > max_user {
        return ReturnPath::FatalTerminate;
    }
    if frame.user_cs != (USER_CODE_SELECTOR as u64) || frame.user_ss != (USER_DATA_SELECTOR as u64)
    {
        return ReturnPath::FatalTerminate;
    }
    if force_iretq || frame.user_rflags != sanitize_user_rflags(frame.user_rflags) {
        return ReturnPath::Iretq;
    }
    ReturnPath::Sysretq
}
