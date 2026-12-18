// SPDX-License-Identifier: GPL-2.0-or-later

//! x86_64 kernel thread context switch and initial stack frame setup (`WP-08`, `AC-02`, `AC-06`).
//!
//! Preserves callee-saved registers (`rbx`, `rbp`, `r12`, `r13`, `r14`, `r15`) and `RFLAGS`
//! across cooperative yields, blocking switches, and interrupt-return preemptions.
//! Does not touch floating-point/SIMD state (Kernel target is soft-float).

/// Kernel thread entry signature executed after `ferrum_thread_trampoline` enables interrupts.
pub type KernelThreadEntry = fn(usize) -> i32;

/// Minimum kernel thread stack size (16 KiB, 16-byte aligned).
pub const MIN_THREAD_STACK_BYTES: usize = 16 * 1024;

/// Saved stack pointer for an inactive Kernel Thread.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedKernelContext {
    pub rsp: u64,
}

impl SavedKernelContext {
    pub const fn zero() -> Self {
        Self { rsp: 0 }
    }
}

/// Validates `[stack_bottom, stack_top)` for 16-byte alignment and minimum size,
/// then constructs an initial context-switch frame that enters `trampoline` with:
/// - `r12` = `entry as usize`
/// - `r13` = `arg`
/// - `r14` = `thread_idx`
/// - `r15` = `thread_gen`
/// - `rbp` = `0` (terminates frame unwind)
/// - `rbx` = `0`
/// - `rflags` = `0x002` (`IF=0` on entry; trampoline unlocks scheduler and enables `IF=1` safely)
pub fn init_kernel_thread_stack(
    stack_bottom: usize,
    stack_top: usize,
    trampoline: unsafe extern "C" fn() -> !,
    entry: usize,
    arg: usize,
    thread_idx: usize,
    thread_gen: usize,
) -> Option<SavedKernelContext> {
    if stack_top <= stack_bottom {
        return None;
    }
    let size = stack_top - stack_bottom;
    if size < MIN_THREAD_STACK_BYTES {
        return None;
    }
    if (stack_bottom & 0xF) != 0 || (stack_top & 0xF) != 0 {
        return None;
    }

    // `ferrum_context_switch` pops: rflags, r15, r14, r13, r12, rbp, rbx, then `ret`.
    // 8 u64 words = 64 bytes -> after `ret`, RSP == stack_top - 8, which satisfies
    // System V AMD64 `RSP % 16 == 8` at function entry of `trampoline`.
    let frame_base = stack_top - 8 * core::mem::size_of::<u64>();
    if frame_base < stack_bottom {
        return None;
    }

    // SAFETY: Caller guarantees `[stack_bottom, stack_top)` is valid writable Kernel stack memory.
    unsafe {
        let ptr = frame_base as *mut u64;
        *ptr.add(0) = 0x002; // rflags (IF=0, bit 1 always set)
        *ptr.add(1) = thread_gen as u64; // r15
        *ptr.add(2) = thread_idx as u64; // r14
        *ptr.add(3) = arg as u64; // r13
        *ptr.add(4) = entry as u64; // r12
        *ptr.add(5) = 0; // rbp
        *ptr.add(6) = 0; // rbx
        *ptr.add(7) = trampoline as *const () as usize as u64; // return address
    }

    Some(SavedKernelContext {
        rsp: frame_base as u64,
    })
}

/// Switches execution from `prev.rsp` to `next.rsp`.
///
/// # Safety
/// - Must be called on x86_64 with `IF=0` and no locks held by the caller.
/// - `prev` must point to a valid writable `SavedKernelContext`.
/// - `next.rsp` must point to a valid frame created by `ferrum_context_switch` or `init_kernel_thread_stack`.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[unsafe(naked)]
pub unsafe extern "C" fn ferrum_context_switch(_prev: *mut u64, _next_rsp: u64) {
    core::arch::naked_asm!(
        "push rbx",
        "push rbp",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "pushfq",
        "mov [rdi], rsp",
        "mov rsp, rsi",
        "popfq",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbp",
        "pop rbx",
        "ret",
    );
}
