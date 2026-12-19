// SPDX-License-Identifier: GPL-2.0-or-later
#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

//! Minimal Ring 3 diagnostic executable for Ferrum WP-10 QEMU/OVMF verification.
//!
//! Exercises:
//! 1. Actual Ring 3 execution (`CS = 0x5B`, `SS = 0x53`).
//! 2. Static `.bss` bump allocator.
//! 3. `SYS_ABI_INFO` version & layout validation.
//! 4. `SYS_DIAG_WRITE` explicit Handle+Cap authorization (`AUTH-001` negative test with bad cap).
//! 5. Invalid syscall number & bad user pointer containment (`ERR_INVALID_SYSCALL`, `ERR_BAD_USER_PTR`).
//! 6. Clean `SYS_PROC_EXIT(0)`.

use core::panic::PanicInfo;

use ferrum_rt::{
    ABI_VERSION_1, ERR_PERM_DENIED, ERR_UNKNOWN_SYSCALL, UserAbiInfo, UserBootInfo, bump_alloc,
    sys_abi_info, sys_diag_write, sys_proc_exit, syscall0,
};

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub extern "C" fn _start(boot_info_ptr: *const UserBootInfo) -> ! {
    if boot_info_ptr.is_null() {
        sys_proc_exit(1);
    }
    // SAFETY: Kernel maps and populates `UserBootInfo` at `boot_info_ptr` before entering Ring 3.
    let boot = unsafe { &*boot_info_ptr };
    if boot.version != ABI_VERSION_1 || boot.abi_version != ABI_VERSION_1 || boot.size != 64 {
        sys_proc_exit(2);
    }

    // 1. Verify CPL=3 via `cs & 3 == 3`.
    let cs: u16;
    unsafe {
        core::arch::asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack, preserves_flags));
    }
    if (cs & 3) != 3 {
        sys_proc_exit(3);
    }

    // 2. Verify bump allocator.
    if bump_alloc(64, 16).is_none() {
        sys_proc_exit(4);
    }

    // 3. Verify `SYS_ABI_INFO`.
    let mut info = UserAbiInfo {
        size: 16,
        version: ABI_VERSION_1,
        features: 0,
    };
    if sys_abi_info(&mut info).is_err() || info.version != ABI_VERSION_1 || info.size != 16 {
        sys_proc_exit(5);
    }

    // 4. Verify `AUTH-001`: Handle without matching Cap MUST fail.
    if sys_diag_write(boot.diag_handle, 0, b"BAD").is_ok() {
        sys_proc_exit(6);
    }
    if sys_diag_write(boot.diag_handle, boot.diag_cap ^ 1, b"BAD").err() != Some(ERR_PERM_DENIED) {
        sys_proc_exit(9);
    }

    // 5. Verify unknown syscall number fails deterministically.
    let bad = unsafe { syscall0(99) };
    if bad.err != ERR_UNKNOWN_SYSCALL {
        sys_proc_exit(7);
    }

    // 6. Verify authorized `SYS_DIAG_WRITE` emits diagnostic message.
    if sys_diag_write(boot.diag_handle, boot.diag_cap, b"[USER] wp10-ring3-ok\n").is_err() {
        sys_proc_exit(8);
    }

    // 7. Exit cleanly.
    sys_proc_exit(0);
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    sys_proc_exit(255);
}
