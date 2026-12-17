// SPDX-License-Identifier: GPL-2.0-or-later
#![no_std]
#![no_main]

//! Freestanding x86_64 Kernel image.
//!
//! The entry stub is intentionally terminal until the WP-02 exception and
//! architecture initialization stages are implemented.

use core::panic::PanicInfo;

core::arch::global_asm!(include_str!("../arch/x86_64/entry.S"));

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    loop {
        // SAFETY: this is the terminal panic path for the freestanding image.
        unsafe {
            core::arch::asm!("cli", "hlt", options(nomem, nostack));
        }
    }
}
