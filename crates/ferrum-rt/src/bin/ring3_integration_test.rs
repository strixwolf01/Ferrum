// SPDX-License-Identifier: GPL-2.0-or-later
#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

//! Standalone `#![no_std]` Ring 3 integration test executable for Ferrum WP-10.
//!
//! Dispatched by the Kernel via `load_and_spawn_user_process` + `Scheduler` in 3 modes
//! selected via `UserBootInfo.flags`:
//! - `flags == 0`: Full ABI/UserCopy/IPC integration test ending in `SYS_THREAD_EXIT(42)`
//!   (must return to Kernel/Scheduler WITHOUT halting the CPU).
//! - `flags == 1`: Deliberately executes `ud2` in Ring 3 (`#UD`, vector 6, `CS = 0x5B`)
//!   to prove User-mode exception isolation with Kernel continuation.
//! - `flags == 2`: Executes `SYS_PROC_EXIT(0)` to prove Process exit handoff back to Kernel.

#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
compile_error!("ring3-integration-test must be built for x86_64-unknown-none");

use core::panic::PanicInfo;

use ferrum_rt::{
    ABI_VERSION_1, ERR_PERM_DENIED, ERR_UNKNOWN_SYSCALL, MAX_ABI_INLINE_PAYLOAD, SYS_ABI_INFO,
    SYS_DIAG_WRITE, UserAbiInfo, UserBootInfo, UserCompletionOutcome, UserCompletionToken,
    UserIpcRecvRes, UserIpcSendReq, WAIT_COND_COMPLETION, WAIT_COND_READABLE, bump_alloc,
    sys_abi_info, sys_diag_write, sys_handle_close, sys_ipc_cancel, sys_ipc_poll_completion,
    sys_ipc_recv, sys_ipc_send, sys_ipc_wait, sys_proc_exit, sys_thread_exit, syscall0, syscall1,
    syscall4,
};

/// Ring 3 entry stub capturing the raw `RSP` delivered by `IRETQ` before jumping to Rust.
///
/// # Safety
/// Must be entered only by the Kernel `IRETQ` transition with `rdi` pointing to a valid
/// mapped `UserBootInfo` and `rsp % 16 == 8`.
#[unsafe(no_mangle)]
#[unsafe(naked)]
#[unsafe(link_section = ".text._start")]
pub unsafe extern "C" fn _start(_boot_info_ptr: *const UserBootInfo) -> ! {
    // D1: Capture the exact raw RSP delivered by IRETQ before any compiler prologue runs.
    // System V AMD64 ABI requires `RSP % 16 == 8` at entry to an `extern "C"` function.
    core::arch::naked_asm!(
        "mov rsi, rsp",
        "jmp {entry}",
        entry = sym ring3_start,
    );
}

extern "C" fn ring3_start(boot_info_ptr: *const UserBootInfo, entry_rsp: u64) -> ! {
    // D1: Verify raw IRETQ entry stack alignment strictly (`RSP % 16 == 8`).
    if (entry_rsp & 0xF) != 8 {
        sys_proc_exit(90);
    }
    if boot_info_ptr.is_null() {
        sys_proc_exit(1);
    }
    // SAFETY: Kernel maps and populates `UserBootInfo` at `boot_info_ptr` before entering Ring 3.
    let boot = unsafe { &*boot_info_ptr };
    if boot.version != ABI_VERSION_1 || boot.abi_version != ABI_VERSION_1 || boot.size != 64 {
        sys_proc_exit(2);
    }

    // Mode 1: deliberate Ring 3 `#UD` fault (must terminate ONLY this Thread).
    if boot.flags == 1 {
        // SAFETY: Intentionally triggers vector 6 (`#UD`) at CPL=3 for isolation testing.
        unsafe {
            core::arch::asm!("ud2", options(nostack, noreturn));
        }
    }

    // Mode 2: clean Process exit back to Kernel/Scheduler.
    if boot.flags == 2 {
        sys_proc_exit(0);
    }

    // Mode 3: WP-13 User Thread A — writes distinct XMM (and YMM upper 128 when AVX active)
    // pattern, blocks on IPC Readable, resumes after Thread B runs & syscalls, verifies pattern!
    if boot.flags == 3 || boot.flags == 4 {
        let is_a = boot.flags == 3;
        let pat_lo: u64 = if is_a {
            0xAAAA_5555_1234_5678
        } else {
            0xDEAD_BEEF_9988_7766
        };
        let pat_hi: u64 = if is_a {
            0x1111_2222_3333_4444
        } else {
            0xFEDC_BA98_7654_3210
        };
        let has_avx = boot.reserved != 0;
        #[repr(C, align(32))]
        struct VecBuf([u64; 4]);
        let src = VecBuf([pat_lo, pat_hi, pat_lo ^ 0xFFFF, pat_hi ^ 0xFFFF]);
        let mut dst = VecBuf([0u64; 4]);

        // SAFETY: `src` is 32-byte aligned on the stack; AVX path executes only when Kernel enabled YMM in XCR0.
        unsafe {
            // Load XMM0 (and YMM0 when AVX is enabled in XCR0 by Kernel).
            if has_avx {
                core::arch::asm!(
                    "vmovdqa ymm0, [{src}]",
                    src = in(reg) src.0.as_ptr(),
                    options(nostack),
                );
            } else {
                core::arch::asm!(
                    "movaps xmm0, [{src}]",
                    src = in(reg) src.0.as_ptr(),
                    options(nostack),
                );
            }
        }
        // Trigger SYSCALL round-trip and blocking context switch to the sibling User Thread!
        if sys_ipc_wait(
            boot.ipc_ep_handle,
            boot.ipc_ep_cap,
            WAIT_COND_READABLE,
            0x3333,
            0,
        ) != Ok(1)
        {
            sys_proc_exit(40);
        }
        // SAFETY: `dst` is 32-byte aligned writable stack buffer; AVX path matches `has_avx`.
        unsafe {
            if has_avx {
                core::arch::asm!(
                    "vmovdqa [{dst}], ymm0",
                    dst = in(reg) dst.0.as_mut_ptr(),
                    options(nostack),
                );
            } else {
                core::arch::asm!(
                    "movaps [{dst}], xmm0",
                    dst = in(reg) dst.0.as_mut_ptr(),
                    options(nostack),
                );
            }
        }
        if dst.0[0] != src.0[0] || dst.0[1] != src.0[1] {
            sys_proc_exit(41);
        }
        if has_avx && (dst.0[2] != src.0[2] || dst.0[3] != src.0[3]) {
            sys_proc_exit(42);
        }
        // T-Q09: Inspect x87 environment via FNSTENV after restore (no pending x87 exception).
        // 32-bit default operand size in 64-bit mode writes 28 bytes:
        //   +0..2: FCW (0x037F), +4..6: FSW (0), +8..10: FTW (0xFFFF),
        //   +12..16: FIP (0), +16..18: FCS (0), +18..20: FOP (0),
        //   +20..24: FDP (0), +24..26: FDS (0).
        #[repr(C, align(16))]
        struct X87Env([u8; 28]);
        let mut env = X87Env([0xFF; 28]);
        // SAFETY: `env` is a 16-byte aligned 28-byte writable stack buffer for `fnstenv`.
        unsafe {
            core::arch::asm!(
                "fnstenv [{env}]",
                env = in(reg) env.0.as_mut_ptr(),
                options(nostack),
            );
        }
        let fcw = u16::from_le_bytes([env.0[0], env.0[1]]);
        let fsw = u16::from_le_bytes([env.0[4], env.0[5]]);
        let fip = u32::from_le_bytes([env.0[12], env.0[13], env.0[14], env.0[15]]);
        let fcs_fop = u32::from_le_bytes([env.0[16], env.0[17], env.0[18], env.0[19]]);
        let fdp = u32::from_le_bytes([env.0[20], env.0[21], env.0[22], env.0[23]]);
        let fds = u16::from_le_bytes([env.0[24], env.0[25]]);
        if fcw != 0x037F || fsw != 0 || fip != 0 || fcs_fop != 0 || fdp != 0 || fds != 0 {
            sys_proc_exit(43);
        }
        sys_thread_exit(if is_a { 101 } else { 102 });
    }

    // Mode 5: T-Q06 Ring 3 FP exception check + D5 teardown containment.
    // On KVM/bare-metal silicon, `divss` with `MXCSR.ZM=0` raises `#XM` (vector 19).
    // On QEMU TCG (known emulation limit: sets sticky `MXCSR.ZE=1` -> `0x1D84` without
    // trapping `#XM`), verify `0x1D84` and execute `ud2` (`#UD`, vector 6) so real
    // `TerminateUser` + full Process/Domain D5 teardown are still verified end-to-end.
    if boot.flags == 5 {
        let mxcsr: u32 = 0x1D80; // unmask ZE (bit 9 = 0 => 0x1F80 & ~(1<<9))
        let one: u32 = 0x3F80_0000; // 1.0f32
        let zero: u32 = 0;
        let mut after_mxcsr: u32 = 0;
        // SAFETY: Operands point to live stack locals; intentionally unmasks ZE to exercise `#XM` / sticky flag path.
        unsafe {
            core::arch::asm!(
                "ldmxcsr [{mx}]",
                "movss xmm0, [{one}]",
                "movss xmm1, [{zero}]",
                "divss xmm0, xmm1",
                "stmxcsr [{out}]",
                mx = in(reg) &mxcsr,
                one = in(reg) &one,
                zero = in(reg) &zero,
                out = in(reg) &mut after_mxcsr,
                options(nostack),
            );
        }
        if after_mxcsr != 0x1D84 {
            sys_proc_exit(92);
        }
        // SAFETY: Intentionally raises `#UD` in Ring 3 under TCG fallback for fault-containment verification.
        unsafe {
            core::arch::asm!("ud2", options(nostack, noreturn));
        }
    }

    // Mode 0: full Ring 3 syscall/UserCopy/IPC integration test ending in `SYS_THREAD_EXIT(42)`.
    // 1. Verify CPL=3 via `cs & 3 == 3`.
    let cs: u16;
    // SAFETY: Reading CS is unprivileged and non-mutating.
    unsafe {
        core::arch::asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack, preserves_flags));
    }
    if (cs & 3) != 3 {
        sys_proc_exit(3);
    }

    // 2. Verify D1 aligned `movaps` stack operation (no `#GP(0)`) & bump allocator.
    #[repr(C, align(16))]
    struct Align16([u64; 2]);
    let aligned_in = Align16([0x1234_5678_9ABC_DEF0, 0x0FED_CBA9_8765_4321]);
    let mut aligned_out = Align16([0u64; 2]);
    // SAFETY: Both stack buffers are 16-byte aligned and live.
    unsafe {
        core::arch::asm!(
            "movaps xmm0, [{src}]",
            "movaps [{dst}], xmm0",
            src = in(reg) aligned_in.0.as_ptr(),
            dst = in(reg) aligned_out.0.as_mut_ptr(),
            options(nostack),
        );
    }
    if aligned_out.0 != aligned_in.0 {
        sys_proc_exit(91);
    }
    if bump_alloc(64, 16).is_none() {
        sys_proc_exit(4);
    }

    // 3. Verify `SYS_ABI_INFO` (pinned copy_to_user) and invalid output pointer containment.
    let mut info = UserAbiInfo {
        size: 16,
        version: ABI_VERSION_1,
        features: 0,
    };
    if sys_abi_info(&mut info).is_err() || info.version != ABI_VERSION_1 || info.size != 16 {
        sys_proc_exit(5);
    }
    // SAFETY: Intentionally passes NULL to verify Kernel rejects invalid user pointer.
    if unsafe { syscall1(SYS_ABI_INFO, 0) }.as_result().is_ok() {
        sys_proc_exit(6);
    }
    // SAFETY: Intentionally passes kernel-half address to verify Kernel rejects it.
    if unsafe { syscall1(SYS_ABI_INFO, 0xFFFF_8000_0000_0000) }
        .as_result()
        .is_ok()
    {
        sys_proc_exit(7);
    }

    // 4. Verify `AUTH-001` negative tests & invalid input pointer containment.
    if sys_diag_write(boot.diag_handle, 0, b"BAD").is_ok() {
        sys_proc_exit(8);
    }
    if sys_diag_write(boot.diag_handle, boot.diag_cap ^ 1, b"BAD").err() != Some(ERR_PERM_DENIED) {
        sys_proc_exit(9);
    }
    // SAFETY: Intentionally passes unmapped user address to verify fault-contained copy rejection.
    if unsafe {
        syscall4(
            SYS_DIAG_WRITE,
            boot.diag_handle,
            boot.diag_cap,
            0x0000_0000_DEAD_BEE0,
            4,
        )
    }
    .as_result()
    .is_ok()
    {
        sys_proc_exit(10);
    }
    if sys_diag_write(boot.diag_handle, boot.diag_cap, b"wp10-ring3-ok").is_err() {
        sys_proc_exit(11);
    }

    // 5. Verify `SYS_IPC_WAIT` (`WAIT_COND_READABLE`) blocks on empty channel,
    //    resumes after `peer_dom` calls `send_async_waking`, and returns exact `Ok(1)`.
    if sys_ipc_wait(
        boot.ipc_ep_handle,
        boot.ipc_ep_cap,
        WAIT_COND_READABLE,
        0x2222,
        0,
    ) != Ok(1)
    {
        sys_proc_exit(20);
    }
    if sys_diag_write(boot.diag_handle, boot.diag_cap, b"Wp10WaitResumed").is_err() {
        sys_proc_exit(22);
    }

    // 6. Cross-Domain `SYS_IPC_RECV` of the message seeded by peer_dom.
    let mut rx = UserIpcRecvRes {
        size: 192,
        version: ABI_VERSION_1,
        flags: 0,
        payload_len: 0,
        msg_tag: 0,
        accepted_seq: 0,
        transferred_handle: 0,
        transferred_cap: 0,
        reserved0: 0,
        reserved1: 0,
        payload: [0u8; MAX_ABI_INLINE_PAYLOAD],
    };
    if sys_ipc_recv(boot.ipc_ep_handle, boot.ipc_ep_cap, &mut rx).is_err()
        || rx.msg_tag != 0xCAFE
        || rx.payload_len != 15
        || &rx.payload[..15] != b"hello-from-peer"
    {
        sys_proc_exit(12);
    }

    // 7. Cross-Domain `SYS_IPC_SEND`, `SYS_IPC_POLL_COMPLETION`, `SYS_IPC_CANCEL`, `SYS_IPC_WAIT`.
    let mut req = UserIpcSendReq {
        size: 192,
        version: ABI_VERSION_1,
        flags: 0,
        payload_len: 10,
        msg_tag: 0xBEEF,
        request_cookie: 0x1122_3344,
        deadline_ns: 0,
        cap_handle: 0,
        cap_token: 0,
        transfer_mode: 0,
        reserved: 0,
        payload: [0u8; MAX_ABI_INLINE_PAYLOAD],
    };
    req.payload[..10].copy_from_slice(b"from-ring3");
    let mut comp_tok = UserCompletionToken {
        size: 24,
        version: ABI_VERSION_1,
        token_lo: 0,
        token_hi: 0,
    };
    if sys_ipc_send(boot.ipc_ep_handle, boot.ipc_ep_cap, &req, &mut comp_tok).is_err()
        || comp_tok.token_lo == 0
        || comp_tok.token_hi == 0
    {
        sys_proc_exit(13);
    }

    let mut outcome = UserCompletionOutcome {
        size: 16,
        version: ABI_VERSION_1,
        outcome_code: 0,
        reserved: 0,
    };
    if sys_ipc_poll_completion(&comp_tok, &mut outcome, false) != Ok(0) {
        sys_proc_exit(14);
    }
    // Block on the pending Completion (`WAIT_COND_COMPLETION`). `peer_dom` receives `from-ring3` and wakes us!
    if sys_ipc_wait(
        boot.ipc_ep_handle,
        boot.ipc_ep_cap,
        WAIT_COND_COMPLETION,
        &comp_tok as *const UserCompletionToken as u64,
        0,
    ) != Ok(1)
    {
        sys_proc_exit(21);
    }
    if sys_diag_write(boot.diag_handle, boot.diag_cap, b"Wp10CompWaitResumed").is_err() {
        sys_proc_exit(23);
    }
    // Poll with consume now observes terminal Completed outcome (code 1).
    if sys_ipc_poll_completion(&comp_tok, &mut outcome, true) != Ok(1) || outcome.outcome_code != 1
    {
        sys_proc_exit(16);
    }

    // Second send + explicit `SYS_IPC_CANCEL` -> immediate `ConditionReady` wait + Cancelled (code 2).
    let mut comp_tok2 = UserCompletionToken {
        size: 24,
        version: ABI_VERSION_1,
        token_lo: 0,
        token_hi: 0,
    };
    if sys_ipc_send(boot.ipc_ep_handle, boot.ipc_ep_cap, &req, &mut comp_tok2).is_err() {
        sys_proc_exit(24);
    }
    if sys_ipc_cancel(&comp_tok2).is_err() {
        sys_proc_exit(15);
    }
    if sys_ipc_wait(
        boot.ipc_ep_handle,
        boot.ipc_ep_cap,
        WAIT_COND_COMPLETION,
        &comp_tok2 as *const UserCompletionToken as u64,
        0,
    ) != Ok(1)
    {
        sys_proc_exit(25);
    }
    if sys_ipc_poll_completion(&comp_tok2, &mut outcome, true) != Ok(1) || outcome.outcome_code != 2
    {
        sys_proc_exit(26);
    }

    // 8. Verify `SYS_HANDLE_CLOSE` invalidates subsequent use.
    if sys_handle_close(boot.diag_handle).is_err() {
        sys_proc_exit(17);
    }
    if sys_diag_write(boot.diag_handle, boot.diag_cap, b"AFTER").is_ok() {
        sys_proc_exit(18);
    }

    // 9. Verify unknown syscall number fails deterministically.
    // SAFETY: Syscall 99 is unassigned and takes no user pointers.
    if unsafe { syscall0(99) }.err != ERR_UNKNOWN_SYSCALL {
        sys_proc_exit(19);
    }

    // 10. Exit ONLY this Thread with code 42 -> must hand back to Scheduler/Kernel!
    sys_thread_exit(42);
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    sys_proc_exit(255);
}
