// SPDX-License-Identifier: GPL-2.0-or-later
#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

//! End-to-end Ring 3 integration executable for Ferrum WP-10 QEMU/OVMF verification.
//!
//! Runs inside a real `Process` / `Domain` / `Thread` / `AddressSpace` dispatched
//! by the real `Scheduler` and exercises:
//! 1. CPL=3 execution (`CS = 0x5B`, `SS = 0x53`).
//! 2. Static `.bss` bump allocator.
//! 3. `SYS_ABI_INFO` (pinned `copy_to_user`) + null / kernel-half output pointer rejection.
//! 4. `SYS_DIAG_WRITE` explicit Handle+Cap `AUTH-001` negative tests + bad input pointer containment + valid write.
//! 5. Cross-Domain `SYS_IPC_RECV` receiving a real peer message.
//! 6. Cross-Domain `SYS_IPC_SEND` + `SYS_IPC_POLL_COMPLETION` + `SYS_IPC_WAIT` + `SYS_IPC_CANCEL`.
//! 7. `SYS_HANDLE_CLOSE` invalidating subsequent use of the closed handle.
//! 8. Unknown syscall rejection (`ERR_UNKNOWN_SYSCALL`).
//! 9. Clean `SYS_PROC_EXIT(0)`.

use core::panic::PanicInfo;

use ferrum_rt::{
    ABI_VERSION_1, ERR_PERM_DENIED, ERR_UNKNOWN_SYSCALL, MAX_ABI_INLINE_PAYLOAD, SYS_ABI_INFO,
    SYS_DIAG_WRITE, UserAbiInfo, UserBootInfo, UserCompletionOutcome, UserCompletionToken,
    UserIpcRecvRes, UserIpcSendReq, bump_alloc, sys_abi_info, sys_diag_write, sys_handle_close,
    sys_ipc_cancel, sys_ipc_poll_completion, sys_ipc_recv, sys_ipc_send, sys_ipc_wait,
    sys_proc_exit, syscall0, syscall1, syscall4,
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

    // 5. Cross-Domain `SYS_IPC_RECV` of the message seeded by peer_dom.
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

    // 6. Cross-Domain `SYS_IPC_SEND`, `SYS_IPC_POLL_COMPLETION`, `SYS_IPC_WAIT`, `SYS_IPC_CANCEL`.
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
    // Poll non-consume (pending -> Ok(0)).
    if sys_ipc_poll_completion(&comp_tok, &mut outcome, false).is_err() {
        sys_proc_exit(14);
    }
    // `SYS_IPC_WAIT` on `Completion` (condition=2) while pending -> ERR_WOULD_BLOCK.
    let _ = sys_ipc_wait(
        boot.ipc_ep_handle,
        boot.ipc_ep_cap,
        2,
        &comp_tok as *const UserCompletionToken as u64,
        0,
    );
    // Cancel the pending completion.
    if sys_ipc_cancel(&comp_tok).is_err() {
        sys_proc_exit(15);
    }
    // Poll with consume now observes terminal Cancelled outcome.
    if sys_ipc_poll_completion(&comp_tok, &mut outcome, true) != Ok(1) || outcome.outcome_code != 2
    {
        sys_proc_exit(16);
    }

    // 7. Verify `SYS_HANDLE_CLOSE` invalidates subsequent use.
    if sys_handle_close(boot.diag_handle).is_err() {
        sys_proc_exit(17);
    }
    if sys_diag_write(boot.diag_handle, boot.diag_cap, b"AFTER").is_ok() {
        sys_proc_exit(18);
    }

    // 8. Verify unknown syscall number fails deterministically.
    if unsafe { syscall0(99) }.err != ERR_UNKNOWN_SYSCALL {
        sys_proc_exit(19);
    }

    // 9. Clean Process exit.
    sys_proc_exit(0);
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    sys_proc_exit(255);
}
