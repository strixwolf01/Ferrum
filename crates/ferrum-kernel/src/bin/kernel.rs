// SPDX-License-Identifier: GPL-2.0-or-later
#![no_std]
#![no_main]

//! Freestanding x86_64 Kernel image.
//!
//! The entry stub is intentionally terminal until the WP-02 exception and
//! architecture initialization stages are implemented.

// The early Kernel must not execute instructions that require initialized
// floating-point or SIMD state. The pinned x86_64-unknown-none target is
// soft-float and disables these features; keep this compile-time guard so a
// future target-feature override cannot silently invalidate the entry path.
#[cfg(any(
    target_feature = "mmx",
    target_feature = "sse",
    target_feature = "sse2",
    target_feature = "sse3",
    target_feature = "ssse3",
    target_feature = "sse4.1",
    target_feature = "sse4.2",
    target_feature = "avx",
    target_feature = "avx2",
))]
compile_error!(
    "Ferrum early Kernel code must not enable MMX/SSE/AVX before FP/SIMD state initialization"
);

#[cfg(not(all(
    target_arch = "x86_64",
    target_pointer_width = "64",
    target_os = "none"
)))]
compile_error!("Ferrum Kernel image requires the x86_64-unknown-none target");

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU8, Ordering};

core::arch::global_asm!(include_str!("../arch/x86_64/entry.S"));
core::arch::global_asm!(include_str!("../arch/x86_64/exceptions.S"));

/// Monotonic WP-02 initialization states (WP02-37).
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum BootStage {
    EntryStabilized = 1,
    BootContractValidated = 2,
}

static BOOT_STAGE: AtomicU8 = AtomicU8::new(BootStage::EntryStabilized as u8);

fn terminal_halt() -> ! {
    loop {
        // SAFETY: Terminal halt with IF disabled; no higher subsystem is active.
        unsafe {
            core::arch::asm!("cli", "hlt", options(nomem, nostack));
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ferrum_exception_fatal(
    _frame: &ferrum_kernel::arch::x86_64::idt::ExceptionFrame,
) -> ! {
    terminal_halt();
}

#[unsafe(no_mangle)]
pub extern "C" fn ferrum_nmi_emergency(
    _frame: &ferrum_kernel::arch::x86_64::idt::ExceptionFrame,
) -> ! {
    terminal_halt();
}

/// Non-returning System V AMD64 Rust kernel entry called from `_start`.
#[unsafe(no_mangle)]
pub extern "C" fn ferrum_kernel_entry() -> ! {
    if ferrum_kernel::boot::publish_from_limine_requests(None).is_err() {
        terminal_halt();
    }
    BOOT_STAGE.store(BootStage::BootContractValidated as u8, Ordering::Release);

    if ferrum_kernel::arch::x86_64::cpu::probe_and_validate_cpu().is_err() {
        terminal_halt();
    }
    if ferrum_kernel::arch::x86_64::gdt_tss::validate_kernel_gdt_and_tss().is_err() {
        terminal_halt();
    }
    if ferrum_kernel::arch::x86_64::cpu_local::install_boot_gs(
        ferrum_kernel::arch::x86_64::gdt_tss::KERNEL_TSS_SELECTOR,
    )
    .is_err()
    {
        terminal_halt();
    }
    if ferrum_kernel::arch::x86_64::idt::install_final_idt().is_err() {
        terminal_halt();
    }
    terminal_halt();
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    terminal_halt();
}
