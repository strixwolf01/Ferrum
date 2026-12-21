// SPDX-License-Identifier: GPL-2.0-or-later
#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]

//! Standalone `#![no_std]` Userspace Runtime for Ferrum (`WP-10`, `WP-10-DESIGN.md`).
//!
//! Zero dependency on `ferrum-kernel`. Defines the public `v1` syscall ABI independently
//! with compile-time layout assertions, a bounded 64 KiB static bump allocator, and
//! `SYSCALL` wrappers (`syscall0`–`syscall6`).

#[cfg(test)]
extern crate std;

pub mod diag_proto;

use core::sync::atomic::{AtomicUsize, Ordering};

pub const ABI_VERSION_1: u32 = 1;
pub const MAX_ABI_INLINE_PAYLOAD: usize = 128;
pub const MAX_DIAG_WRITE_LEN: usize = 512;

pub const SYS_ABI_INFO: u64 = 0;
pub const SYS_THREAD_EXIT: u64 = 1;
pub const SYS_PROC_EXIT: u64 = 2;
pub const SYS_HANDLE_CLOSE: u64 = 3;
pub const SYS_DIAG_WRITE: u64 = 4;
pub const SYS_IPC_SEND: u64 = 5;
pub const SYS_IPC_RECV: u64 = 6;
pub const SYS_IPC_POLL_COMPLETION: u64 = 7;
pub const SYS_IPC_WAIT: u64 = 8;
pub const SYS_IPC_CANCEL: u64 = 9;

pub const ABI_OK: u64 = 0;
pub const ERR_INVALID_ARG: u64 = 1;
pub const ERR_UNKNOWN_SYSCALL: u64 = 2;
pub const ERR_USER_COPY_FAULT: u64 = 3;
pub const ERR_PERM_DENIED: u64 = 4;
pub const ERR_DOMAIN_MISMATCH: u64 = 5;
pub const ERR_DOMAIN_CLOSING: u64 = 6;
pub const ERR_WOULD_BLOCK: u64 = 7;
pub const ERR_STALE_COMPLETION: u64 = 8;
pub const ERR_ALREADY_TERMINAL: u64 = 9;
pub const ERR_CAPACITY_EXCEEDED: u64 = 10;
pub const ERR_OVERFLOW: u64 = 11;
pub const ERR_QUIESCENCE_PENDING: u64 = 12;
pub const ERR_INTERNAL: u64 = 13;

pub const IPC_REQ_FLAG_HAS_CAP: u32 = 1 << 0;
pub const IPC_REQ_FLAG_HAS_DEADLINE: u32 = 1 << 1;
pub const IPC_POLL_FLAG_CONSUME: u64 = 1 << 0;

pub const WAIT_COND_CHANNEL_READABLE: u64 = 1;
pub const WAIT_COND_COMPLETION_READY: u64 = 2;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserAbiInfo {
    pub size: u32,
    pub version: u32,
    pub features: u64,
}
const _: () = assert!(core::mem::size_of::<UserAbiInfo>() == 16);
const _: () = assert!(core::mem::align_of::<UserAbiInfo>() == 8);
const _: () = assert!(core::mem::offset_of!(UserAbiInfo, features) == 8);

#[repr(C, align(16))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserBootInfo {
    pub size: u32,
    pub version: u32,
    pub abi_version: u32,
    pub flags: u32,
    pub diag_handle: u64,
    pub diag_cap: u64,
    pub ipc_ep_handle: u64,
    pub ipc_ep_cap: u64,
    pub heap_base: u64,
    pub reserved: u64,
}
const _: () = assert!(core::mem::size_of::<UserBootInfo>() == 64);
const _: () = assert!(core::mem::align_of::<UserBootInfo>() == 16);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, abi_version) == 8);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, diag_handle) == 16);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, diag_cap) == 24);

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserCompletionToken {
    pub size: u32,
    pub version: u32,
    pub token_lo: u64,
    pub token_hi: u64,
}
const _: () = assert!(core::mem::size_of::<UserCompletionToken>() == 24);
const _: () = assert!(core::mem::align_of::<UserCompletionToken>() == 8);

#[repr(C, align(8))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserCompletionOutcome {
    pub size: u32,
    pub version: u32,
    pub outcome_code: u32,
    pub reserved: u32,
}
const _: () = assert!(core::mem::size_of::<UserCompletionOutcome>() == 16);
const _: () = assert!(core::mem::align_of::<UserCompletionOutcome>() == 8);

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserIpcSendReq {
    pub size: u32,
    pub version: u32,
    pub flags: u32,
    pub payload_len: u32,
    pub msg_tag: u64,
    pub request_cookie: u64,
    pub deadline_ns: u64,
    pub cap_handle: u64,
    pub cap_token: u64,
    pub transfer_mode: u32,
    pub reserved: u32,
    pub payload: [u8; MAX_ABI_INLINE_PAYLOAD],
}
const _: () = assert!(core::mem::size_of::<UserIpcSendReq>() == 192);
const _: () = assert!(core::mem::align_of::<UserIpcSendReq>() == 8);

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserIpcRecvRes {
    pub size: u32,
    pub version: u32,
    pub flags: u32,
    pub payload_len: u32,
    pub msg_tag: u64,
    pub accepted_seq: u64,
    pub transferred_handle: u64,
    pub transferred_cap: u64,
    pub reserved0: u64,
    pub reserved1: u64,
    pub payload: [u8; MAX_ABI_INLINE_PAYLOAD],
}
const _: () = assert!(core::mem::size_of::<UserIpcRecvRes>() == 192);
const _: () = assert!(core::mem::align_of::<UserIpcRecvRes>() == 8);

/// Bounded 64 KiB static bump allocator (no heap growth syscalls in WP-10).
pub const USER_BUMP_ARENA_BYTES: usize = 64 * 1024;

#[repr(align(16))]
struct BumpArena([u8; USER_BUMP_ARENA_BYTES]);

static mut BUMP_ARENA: BumpArena = BumpArena([0u8; USER_BUMP_ARENA_BYTES]);
static BUMP_OFFSET: AtomicUsize = AtomicUsize::new(0);

/// Allocates `size` bytes aligned to `align` from the static 64 KiB `.bss` arena.
pub fn bump_alloc(size: usize, align: usize) -> Option<*mut u8> {
    if size == 0 || !align.is_power_of_two() {
        return None;
    }
    let mut cur = BUMP_OFFSET.load(Ordering::Relaxed);
    loop {
        let aligned = cur.checked_add(align - 1)? & !(align - 1);
        let next = aligned.checked_add(size)?;
        if next > USER_BUMP_ARENA_BYTES {
            return None;
        }
        match BUMP_OFFSET.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Relaxed) {
            Ok(_) => {
                // SAFETY: Each successful CAS reserves a unique disjoint range in `BUMP_ARENA`.
                let base = unsafe { core::ptr::addr_of_mut!(BUMP_ARENA.0) as *mut u8 };
                return Some(unsafe { base.add(aligned) });
            }
            Err(observed) => cur = observed,
        }
    }
}

/// Raw syscall return `(value, error_code)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SysResult {
    pub value: u64,
    pub err: u64,
}

impl SysResult {
    pub const fn as_result(self) -> Result<u64, u64> {
        if self.err == ABI_OK {
            Ok(self.value)
        } else {
            Err(self.err)
        }
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(always)]
pub unsafe fn syscall6(nr: u64, a0: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64) -> SysResult {
    let value: u64;
    let err: u64;
    // SAFETY: Caller executes in Ring 3 with valid ABI arguments; `SYSCALL` clobbers `rcx`/`r11`.
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") nr => value,
            inlateout("rdi") a0 => _,
            inlateout("rsi") a1 => _,
            inlateout("rdx") a2 => err,
            inlateout("r10") a3 => _,
            inlateout("r8") a4 => _,
            inlateout("r9") a5 => _,
            out("rcx") _,
            out("r11") _,
            options(nostack),
        );
    }
    SysResult { value, err }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(always)]
pub unsafe fn syscall0(nr: u64) -> SysResult {
    unsafe { syscall6(nr, 0, 0, 0, 0, 0, 0) }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(always)]
pub unsafe fn syscall1(nr: u64, a0: u64) -> SysResult {
    unsafe { syscall6(nr, a0, 0, 0, 0, 0, 0) }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(always)]
pub unsafe fn syscall2(nr: u64, a0: u64, a1: u64) -> SysResult {
    unsafe { syscall6(nr, a0, a1, 0, 0, 0, 0) }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(always)]
pub unsafe fn syscall3(nr: u64, a0: u64, a1: u64, a2: u64) -> SysResult {
    unsafe { syscall6(nr, a0, a1, a2, 0, 0, 0) }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(always)]
pub unsafe fn syscall4(nr: u64, a0: u64, a1: u64, a2: u64, a3: u64) -> SysResult {
    unsafe { syscall6(nr, a0, a1, a2, a3, 0, 0) }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(always)]
pub unsafe fn syscall5(nr: u64, a0: u64, a1: u64, a2: u64, a3: u64, a4: u64) -> SysResult {
    unsafe { syscall6(nr, a0, a1, a2, a3, a4, 0) }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn sys_abi_info(out: &mut UserAbiInfo) -> Result<(), u64> {
    unsafe { syscall1(SYS_ABI_INFO, out as *mut UserAbiInfo as u64) }
        .as_result()
        .map(|_| ())
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn sys_diag_write(handle: u64, cap: u64, bytes: &[u8]) -> Result<u64, u64> {
    unsafe {
        syscall4(
            SYS_DIAG_WRITE,
            handle,
            cap,
            bytes.as_ptr() as u64,
            bytes.len() as u64,
        )
    }
    .as_result()
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn sys_handle_close(handle: u64) -> Result<(), u64> {
    unsafe { syscall1(SYS_HANDLE_CLOSE, handle) }
        .as_result()
        .map(|_| ())
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn sys_ipc_send(
    ep_handle: u64,
    ep_cap: u64,
    req: &UserIpcSendReq,
    out_token: &mut UserCompletionToken,
) -> Result<(), u64> {
    unsafe {
        syscall4(
            SYS_IPC_SEND,
            ep_handle,
            ep_cap,
            req as *const UserIpcSendReq as u64,
            out_token as *mut UserCompletionToken as u64,
        )
    }
    .as_result()
    .map(|_| ())
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn sys_ipc_recv(ep_handle: u64, ep_cap: u64, out_res: &mut UserIpcRecvRes) -> Result<u64, u64> {
    unsafe {
        syscall3(
            SYS_IPC_RECV,
            ep_handle,
            ep_cap,
            out_res as *mut UserIpcRecvRes as u64,
        )
    }
    .as_result()
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn sys_ipc_poll_completion(
    tok: &UserCompletionToken,
    out_outcome: &mut UserCompletionOutcome,
    consume: bool,
) -> Result<u64, u64> {
    unsafe {
        syscall3(
            SYS_IPC_POLL_COMPLETION,
            tok as *const UserCompletionToken as u64,
            out_outcome as *mut UserCompletionOutcome as u64,
            if consume { IPC_POLL_FLAG_CONSUME } else { 0 },
        )
    }
    .as_result()
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn sys_ipc_wait(
    ep_handle: u64,
    ep_cap: u64,
    condition: u64,
    cookie_or_tok: u64,
    deadline_ns: u64,
) -> Result<u64, u64> {
    unsafe {
        syscall5(
            SYS_IPC_WAIT,
            ep_handle,
            ep_cap,
            condition,
            cookie_or_tok,
            deadline_ns,
        )
    }
    .as_result()
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn sys_ipc_cancel(tok: &UserCompletionToken) -> Result<(), u64> {
    unsafe { syscall1(SYS_IPC_CANCEL, tok as *const UserCompletionToken as u64) }
        .as_result()
        .map(|_| ())
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn sys_thread_exit(code: u64) -> ! {
    unsafe {
        let _ = syscall1(SYS_THREAD_EXIT, code);
    }
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn sys_proc_exit(code: u64) -> ! {
    unsafe {
        let _ = syscall1(SYS_PROC_EXIT, code);
    }
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bump_alloc_respects_alignment_and_bound() {
        let a = bump_alloc(12, 8).unwrap();
        assert_eq!((a as usize) % 8, 0);
        let b = bump_alloc(32, 16).unwrap();
        assert_eq!((b as usize) % 16, 0);
        assert!(bump_alloc(USER_BUMP_ARENA_BYTES + 1, 16).is_none());
        assert!(bump_alloc(0, 8).is_none());
        assert!(bump_alloc(8, 3).is_none());
    }
}
