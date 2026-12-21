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

use core::panic::PanicInfo;

use ferrum_rt::{
    ABI_VERSION_1, ERR_PERM_DENIED, ERR_UNKNOWN_SYSCALL, MAX_ABI_INLINE_PAYLOAD, SYS_ABI_INFO,
    SYS_DIAG_WRITE, UserAbiInfo, UserBootInfo, UserCompletionOutcome, UserCompletionToken,
    UserIpcRecvRes, UserIpcSendReq, bump_alloc, sys_abi_info, sys_diag_write, sys_handle_close,
    sys_ipc_cancel, sys_ipc_poll_completion, sys_ipc_recv, sys_ipc_send, sys_ipc_wait,
    sys_proc_exit, sys_thread_exit, syscall0, syscall1, syscall4,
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

    // Mode 0: full Ring 3 syscall/UserCopy/IPC integration test ending in `SYS_THREAD_EXIT(42)`.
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

    // 3. Verify `SYS_ABI_INFO` (pinned copy_to_user) and invalid output pointer containment.
    let mut info = UserAbiInfo {
        size: 16,
        version: ABI_VERSION_1,
        features: 0,
    };
    if sys_abi_info(&mut info).is_err() || info.version != ABI_VERSION_1 || info.size != 16 {
        sys_proc_exit(5);
    }
    if unsafe { syscall1(SYS_ABI_INFO, 0) }.as_result().is_ok() {
        sys_proc_exit(6);
    }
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

    // 5. Verify `SYS_IPC_WAIT` (cond=0 `Readable`) blocks on empty channel,
    //    resumes after `peer_dom` calls `send_async_waking`, and returns exact `Ok(1)`.
    if sys_ipc_wait(boot.ipc_ep_handle, boot.ipc_ep_cap, 0, 0x2222, 0) != Ok(1) {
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
    // Block on the pending Completion (`cond=2`). `peer_dom` receives `from-ring3` and wakes us!
    if sys_ipc_wait(
        boot.ipc_ep_handle,
        boot.ipc_ep_cap,
        2,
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
        2,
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
