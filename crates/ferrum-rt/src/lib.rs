// SPDX-License-Identifier: GPL-2.0-or-later
#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]

//! Standalone `#![no_std]` Userspace Runtime for Ferrum (`WP-10`, `WP-10-DESIGN.md`).
//!
//! Zero dependency on `ferrum-kernel`. Re-exports the shared experimental `v1` wire ABI
//! from `ferrum-abi`, provides a bounded 64 KiB static bump allocator, and implements
//! `SYSCALL` wrappers (`syscall0`–`syscall6`).

#[cfg(test)]
extern crate std;

pub mod diag_proto;
pub mod shell;

use core::sync::atomic::{AtomicUsize, Ordering};

pub use ferrum_abi::syscall::{
    ABI_OK, ABI_VERSION_1, COMPLETION_OUTCOME_CANCELLED, COMPLETION_OUTCOME_COMPLETED,
    COMPLETION_OUTCOME_FAILED, COMPLETION_OUTCOME_PEER_LOST, COMPLETION_OUTCOME_PENDING,
    COMPLETION_OUTCOME_TIMED_OUT, ERR_ALREADY_TERMINAL, ERR_CAPACITY_EXCEEDED, ERR_DOMAIN_CLOSING,
    ERR_DOMAIN_MISMATCH, ERR_INTERNAL, ERR_INVALID_ARG, ERR_OVERFLOW, ERR_PERM_DENIED,
    ERR_QUIESCENCE_PENDING, ERR_STALE_COMPLETION, ERR_UNKNOWN_SYSCALL, ERR_USER_COPY_FAULT,
    ERR_WOULD_BLOCK, IPC_POLL_FLAG_CONSUME, IPC_RECV_FLAG_RETRY_PENDING, IPC_REQ_FLAG_HAS_CAP,
    IPC_REQ_FLAG_HAS_DEADLINE, IPC_REQ_SUPPORTED_FLAGS, IPC_SEND_FLAG_RETRIEVE_PENDING,
    IPC_TRANSFER_MODE_DERIVE, IPC_TRANSFER_MODE_MOVE, IPC_TRANSFER_MODE_NONE,
    MAX_ABI_INLINE_PAYLOAD, MAX_DIAG_WRITE_LEN, SYS_ABI_INFO, SYS_DIAG_WRITE, SYS_HANDLE_CLOSE,
    SYS_IPC_CANCEL, SYS_IPC_POLL_COMPLETION, SYS_IPC_RECV, SYS_IPC_SEND, SYS_IPC_WAIT,
    SYS_PROC_EXIT, SYS_THREAD_EXIT, SYSCALL_COUNT, UserAbiInfo, UserBootInfo,
    UserCompletionOutcome, UserCompletionToken, UserIpcRecvRes, UserIpcSendReq,
    WAIT_COND_COMPLETION, WAIT_COND_READABLE, WAIT_COND_WRITABLE, validate_boot_info,
    validate_completion_token, validate_ipc_send_req,
};

/// Bounded 64 KiB static bump allocator (no heap growth syscalls in WP-10).
pub const USER_BUMP_ARENA_BYTES: usize = 64 * 1024;

#[repr(align(16))]
struct BumpArena([u8; USER_BUMP_ARENA_BYTES]);

static mut BUMP_ARENA: BumpArena = BumpArena([0u8; USER_BUMP_ARENA_BYTES]);
static BUMP_OFFSET: AtomicUsize = AtomicUsize::new(0);

/// Allocates `size` bytes aligned to `align` (based on absolute address) from the
/// static 64 KiB `.bss` arena.
pub fn bump_alloc(size: usize, align: usize) -> Option<*mut u8> {
    if size == 0 || !align.is_power_of_two() {
        return None;
    }
    // SAFETY: Taking the base address of `BUMP_ARENA` without creating a reference.
    let base = unsafe { core::ptr::addr_of_mut!(BUMP_ARENA.0) as *mut u8 };
    let base_addr = base as usize;
    let mut cur = BUMP_OFFSET.load(Ordering::Relaxed);
    loop {
        let cur_addr = base_addr.checked_add(cur)?;
        let aligned_addr = cur_addr.checked_add(align - 1)? & !(align - 1);
        let offset = aligned_addr.checked_sub(base_addr)?;
        let next = offset.checked_add(size)?;
        if next > USER_BUMP_ARENA_BYTES {
            return None;
        }
        match BUMP_OFFSET.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Relaxed) {
            Ok(_) => {
                // SAFETY: Each successful CAS reserves a unique disjoint range inside `BUMP_ARENA`.
                return Some(unsafe { base.add(offset) });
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

/// Issues a raw x86_64 `SYSCALL` with 6 arguments and returns `(rax, rdx)`.
///
/// # Safety
/// Must execute in Ring 3 on a Ferrum Kernel with valid ABI `v1` pointer arguments
/// matching the syscall number `nr`.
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

/// Issues a raw x86_64 `SYSCALL` with 0 arguments.
///
/// # Safety
/// Same requirements as [`syscall6`].
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(always)]
pub unsafe fn syscall0(nr: u64) -> SysResult {
    // SAFETY: Forwarding to `syscall6` preserves caller's safety obligations.
    unsafe { syscall6(nr, 0, 0, 0, 0, 0, 0) }
}

/// Issues a raw x86_64 `SYSCALL` with 1 argument.
///
/// # Safety
/// Same requirements as [`syscall6`].
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(always)]
pub unsafe fn syscall1(nr: u64, a0: u64) -> SysResult {
    // SAFETY: Forwarding to `syscall6` preserves caller's safety obligations.
    unsafe { syscall6(nr, a0, 0, 0, 0, 0, 0) }
}

/// Issues a raw x86_64 `SYSCALL` with 2 arguments.
///
/// # Safety
/// Same requirements as [`syscall6`].
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(always)]
pub unsafe fn syscall2(nr: u64, a0: u64, a1: u64) -> SysResult {
    // SAFETY: Forwarding to `syscall6` preserves caller's safety obligations.
    unsafe { syscall6(nr, a0, a1, 0, 0, 0, 0) }
}

/// Issues a raw x86_64 `SYSCALL` with 3 arguments.
///
/// # Safety
/// Same requirements as [`syscall6`].
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(always)]
pub unsafe fn syscall3(nr: u64, a0: u64, a1: u64, a2: u64) -> SysResult {
    // SAFETY: Forwarding to `syscall6` preserves caller's safety obligations.
    unsafe { syscall6(nr, a0, a1, a2, 0, 0, 0) }
}

/// Issues a raw x86_64 `SYSCALL` with 4 arguments.
///
/// # Safety
/// Same requirements as [`syscall6`].
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(always)]
pub unsafe fn syscall4(nr: u64, a0: u64, a1: u64, a2: u64, a3: u64) -> SysResult {
    // SAFETY: Forwarding to `syscall6` preserves caller's safety obligations.
    unsafe { syscall6(nr, a0, a1, a2, a3, 0, 0) }
}

/// Issues a raw x86_64 `SYSCALL` with 5 arguments.
///
/// # Safety
/// Same requirements as [`syscall6`].
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(always)]
pub unsafe fn syscall5(nr: u64, a0: u64, a1: u64, a2: u64, a3: u64, a4: u64) -> SysResult {
    // SAFETY: Forwarding to `syscall6` preserves caller's safety obligations.
    unsafe { syscall6(nr, a0, a1, a2, a3, a4, 0) }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn sys_abi_info(out: &mut UserAbiInfo) -> Result<(), u64> {
    // SAFETY: `out` is a valid writable `UserAbiInfo` for the duration of the syscall.
    unsafe { syscall1(SYS_ABI_INFO, out as *mut UserAbiInfo as u64) }
        .as_result()
        .map(|_| ())
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn sys_diag_write(handle: u64, cap: u64, bytes: &[u8]) -> Result<u64, u64> {
    // SAFETY: `bytes` is a valid readable slice for the duration of the syscall.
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
    // SAFETY: Scalar handle close takes no user pointers.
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
    // SAFETY: `req` is valid readable and `out_token` is valid writable during the syscall.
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
    // SAFETY: `out_res` is valid writable memory for the duration of the syscall.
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
    // SAFETY: `tok` is valid readable and `out_outcome` is valid writable during the syscall.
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
    // SAFETY: Caller passes valid wait condition scalars (or completion token pointer when `condition == 2`).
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
    // SAFETY: `tok` is valid readable memory for the duration of the syscall.
    unsafe { syscall1(SYS_IPC_CANCEL, tok as *const UserCompletionToken as u64) }
        .as_result()
        .map(|_| ())
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn sys_thread_exit(code: u64) -> ! {
    // SAFETY: Terminates the calling User Thread with scalar exit code.
    unsafe {
        let _ = syscall1(SYS_THREAD_EXIT, code);
    }
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn sys_proc_exit(code: u64) -> ! {
    // SAFETY: Terminates the calling User Process with scalar exit code.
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
        // Alignments > 16 must align on absolute address, not just arena offset.
        let c = bump_alloc(17, 32).unwrap();
        assert_eq!((c as usize) % 32, 0);
        let d = bump_alloc(64, 64).unwrap();
        assert_eq!((d as usize) % 64, 0);
        let e = bump_alloc(128, 4096).unwrap();
        assert_eq!((e as usize) % 4096, 0);
        assert!(bump_alloc(USER_BUMP_ARENA_BYTES + 1, 16).is_none());
        assert!(bump_alloc(USER_BUMP_ARENA_BYTES, 16).is_none());
        assert!(bump_alloc(0, 8).is_none());
        assert!(bump_alloc(8, 3).is_none());
    }
}
