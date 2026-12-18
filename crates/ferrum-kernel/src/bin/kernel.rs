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
use core::sync::atomic::{AtomicBool, Ordering};

use ferrum_kernel::diag::buffer::{
    DIAG_BUFFER, EVENT_EXCEPTION, EVENT_PANIC, EVENT_STAGE, LEVEL_INFO, NMI_EMERGENCY,
};
use ferrum_kernel::diag::serial::{COM1_PORT, Com1, X86PortIo};
use ferrum_kernel::init_state::{INIT_STATE, InitState};

core::arch::global_asm!(include_str!("../arch/x86_64/entry.S"));
core::arch::global_asm!(include_str!("../arch/x86_64/exceptions.S"));

static SERIAL_READY: AtomicBool = AtomicBool::new(false);
static mut EARLY_COM1: Com1<X86PortIo> = Com1::new(X86PortIo, COM1_PORT);

fn terminal_halt() -> ! {
    loop {
        // SAFETY: Terminal halt with IF disabled; no higher subsystem is active.
        unsafe {
            core::arch::asm!("cli", "hlt", options(nomem, nostack));
        }
    }
}

fn emit_info(msg: &[u8]) {
    if let Some(rec) = DIAG_BUFFER.record_ordinary(LEVEL_INFO, EVENT_STAGE, msg)
        && SERIAL_READY.load(Ordering::Acquire)
    {
        // SAFETY: Single-core boot (`IF=0`), `EARLY_COM1` initialized before `SERIAL_READY`.
        unsafe {
            let _ = (*core::ptr::addr_of!(EARLY_COM1)).write_record(&rec);
        }
    }
}

fn emit_fatal_and_halt(event_id: u16, msg: &[u8]) -> ! {
    INIT_STATE.mark_failed();
    if let Some(rec) = DIAG_BUFFER.record_fatal(event_id, msg)
        && SERIAL_READY.load(Ordering::Acquire)
    {
        // SAFETY: Best-effort bounded polling; `DIAG_BUFFER` slot 63 already committed.
        unsafe {
            let _ = (*core::ptr::addr_of!(EARLY_COM1)).write_record(&rec);
        }
    }
    #[allow(unreachable_code)]
    terminal_halt();
}

#[unsafe(no_mangle)]
pub extern "C" fn ferrum_exception_fatal(
    frame: &ferrum_kernel::arch::x86_64::idt::ExceptionFrame,
) -> ! {
    let mut msg = *b"fatal exception vec=000 err=00000000";
    let v = (frame.vector & 0xff) as u8;
    msg[20] = b'0' + (v / 100);
    msg[21] = b'0' + ((v / 10) % 10);
    msg[22] = b'0' + (v % 10);
    let err = frame.error_code as u32;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for i in 0..8 {
        let nibble = ((err >> ((7 - i) * 4)) & 0xf) as usize;
        msg[28 + i] = HEX[nibble];
    }
    emit_fatal_and_halt(EVENT_EXCEPTION, &msg);
}

#[unsafe(no_mangle)]
pub extern "C" fn ferrum_nmi_emergency(
    frame: &ferrum_kernel::arch::x86_64::idt::ExceptionFrame,
) -> ! {
    // NMI-safe emergency slot only: no normal locks, no serial polling, no GS.
    let _ = NMI_EMERGENCY.record_nmi(frame.rip, frame.rsp);
    #[allow(unreachable_code)]
    terminal_halt();
}

/// Non-returning System V AMD64 Rust kernel entry called from `_start`.
#[unsafe(no_mangle)]
pub extern "C" fn ferrum_kernel_entry() -> ! {
    // SAFETY: Single-core boot (`IF=0`), initialize COM1 before publishing SERIAL_READY.
    unsafe {
        if (*core::ptr::addr_of_mut!(EARLY_COM1)).init() {
            SERIAL_READY.store(true, Ordering::Release);
        }
    }

    if INIT_STATE.advance(InitState::EntryStabilized).is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"entry stabilization state failed");
    }
    emit_info(b"EntryStabilized");

    if ferrum_kernel::boot::publish_from_limine_requests(None).is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"boot contract validation failed");
    }
    if INIT_STATE
        .advance(InitState::BootContractValidated)
        .is_err()
    {
        emit_fatal_and_halt(EVENT_STAGE, b"boot contract state failed");
    }
    emit_info(b"BootContractValidated");

    if ferrum_kernel::arch::x86_64::cpu::probe_and_validate_cpu().is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"cpu validation failed");
    }
    if ferrum_kernel::arch::x86_64::gdt_tss::validate_kernel_gdt_and_tss().is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"gdt/tss validation failed");
    }
    if ferrum_kernel::arch::x86_64::cpu_local::install_boot_gs(
        ferrum_kernel::arch::x86_64::gdt_tss::KERNEL_TSS_SELECTOR,
    )
    .is_err()
    {
        emit_fatal_and_halt(EVENT_STAGE, b"boot gs install failed");
    }
    if ferrum_kernel::arch::x86_64::idt::install_final_idt().is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"final idt install failed");
    }
    if INIT_STATE
        .advance(InitState::ArchitectureInitialized)
        .is_err()
    {
        emit_fatal_and_halt(EVENT_STAGE, b"arch init state failed");
    }
    emit_info(b"ArchitectureInitialized");

    if INIT_STATE.advance(InitState::ExceptionReady).is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"exception ready state failed");
    }
    emit_info(b"ExceptionReady");

    #[cfg(feature = "test-fault-ud2")]
    // SAFETY: Controlled QEMU test-only #UD injection after ExceptionReady.
    unsafe {
        core::arch::asm!("ud2", options(noreturn));
    }

    #[cfg(feature = "test-fault-gp")]
    // SAFETY: Controlled QEMU test-only #GP(0x1230) injection via invalid DS selector.
    unsafe {
        core::arch::asm!("mov ax, 0x1230", "mov ds, ax", options(noreturn));
    }

    #[cfg(feature = "test-fault-df")]
    // SAFETY: Controlled QEMU test-only #DF injection by setting unmapped RSP then ud2.
    unsafe {
        core::arch::asm!("mov rsp, 0", "ud2", options(noreturn));
    }

    #[allow(unreachable_code)]
    terminal_halt();
}

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    if let Some(loc) = info.location() {
        let mut msg = *b"kernel panic line=00000";
        let mut line = loc.line();
        for i in (18..23).rev() {
            msg[i] = b'0' + (line % 10) as u8;
            line /= 10;
        }
        emit_fatal_and_halt(EVENT_PANIC, &msg);
    }
    emit_fatal_and_halt(EVENT_PANIC, b"kernel panic");
}
