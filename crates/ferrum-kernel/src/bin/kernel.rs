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

core::arch::global_asm!(include_str!("../arch/x86_64/entry.S"));

/// Non-returning System V AMD64 Rust kernel entry called from `_start`.
#[unsafe(no_mangle)]
pub extern "C" fn ferrum_kernel_entry() -> ! {
    loop {
        // SAFETY: WP-02 Step 6 terminal entry; IF remains disabled and no
        // higher subsystem is initialized yet.
        unsafe {
            core::arch::asm!("cli", "hlt", options(nomem, nostack));
        }
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    loop {
        // SAFETY: this is the terminal panic path for the freestanding image.
        unsafe {
            core::arch::asm!("cli", "hlt", options(nomem, nostack));
        }
    }
}
